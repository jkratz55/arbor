//! Bind Git's live sequencer to the approved plan, including across restarts.
//! A checkpoint can authorize no command on its own. Git must still agree.
use super::*;
use arbor_app::{
    operations::Integration,
    replay::{Replay, ReplayRow, ReplayState},
};
use arbor_domain::rebase::{Series, Verb};
use std::collections::HashMap;

fn message_check(text: &[u8]) -> [u8; 32] {
    *blake3::hash(text.strip_suffix(b"\n").unwrap_or(text)).as_bytes()
}

/// The second value includes the device number, as earlier builds saved it.
/// That number changes when a drive reconnects, so never store it again.
fn paused_stamps(s: &Snapshot, approved: &Snapshot) -> Result<[[u8; 32]; 2]> {
    let device = s
        .repo
        .git_dir
        .canonical
        .join("rebase-merge")
        .symlink_metadata()?
        .dev()
        .to_le_bytes();
    Ok([
        paused_stamp(s, approved, &[])?,
        paused_stamp(s, approved, &device)?,
    ])
}

fn paused_stamp(s: &Snapshot, approved: &Snapshot, device: &[u8]) -> Result<[u8; 32]> {
    let dir = s.repo.git_dir.canonical.join("rebase-merge");
    let metadata = dir.symlink_metadata()?;
    ensure!(metadata.is_dir(), "Unsupported rebase metadata directory.");
    let mut digest = blake3::Hasher::new();
    digest.update(device).update(&metadata.ino().to_le_bytes());
    let tip = s
        .status
        .head
        .as_ref()
        .and_then(Head::oid)
        .context("Missing paused HEAD")?;
    digest.update(tip.full().as_bytes());
    // A new approval after restart must not change the original signing
    // policy. Bind only the digest, even if a key was given as a path.
    if let Some(settings) = approved.identity.as_ref().and_then(|i| i.signing_settings) {
        digest.update(b"signing\0").update(&settings);
    }
    // Intentionally exclude index and worktree. Conflict resolution edits both.
    for name in [
        "head-name",
        "orig-head",
        "onto",
        "git-rebase-todo",
        "done",
        "stopped-sha",
        "author-script",
        "gpg_sign_opt",
        "message",
        "msgnum",
        "end",
        "amend",
        "update-refs",
        "autostash",
        "current-fixups",
        "message-squash",
    ] {
        let path = dir.join(name);
        let meta = match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            other => other?,
        };
        ensure!(
            meta.is_file() && meta.len() < 8 * MIB as u64,
            "Unsupported rebase state file"
        );
        digest
            .update(name.as_bytes())
            .update(&meta.len().to_le_bytes())
            .update_reader(fs::File::open(path)?)?;
    }
    if let Some(id) = &s.sequence_commit {
        digest.update(id.full().as_bytes());
    }
    Ok(*digest.finalize().as_bytes())
}

struct Observed {
    oid: Oid,
    author: Vec<u8>,
    message: [u8; 32],
}

impl Transaction<'_> {
    pub(super) fn start_replay(&self, series: &Series, source: &Series) -> Result<Replay> {
        let s = &self.plan.expected;
        let Some(Head::Attached(branch, tip)) = &s.status.head else {
            bail!("Rebase requires an attached branch.")
        };
        let mut rows = Vec::new();
        for step in &series.steps {
            let i = source
                .original
                .iter()
                .position(|id| *id == step.id)
                .context("Source commit changed.")?;
            let original = &source.steps[i];
            ensure!(
                step.subject == original.subject
                    && step.original_message == original.original_message,
                "The displayed commit changed. Reopen the plan."
            );
            let text = if matches!(step.verb, Verb::Squash | Verb::Reword) {
                step.message.as_ref().context("Missing rebase message")?
            } else {
                &original.original_message
            };
            rows.push(ReplayRow {
                original_position: i + 1,
                source: step.id.clone(),
                verb: step.verb,
                message_check: message_check(text.as_bytes()),
                skipped: false,
                adapted: false,
                rewritten: None,
            });
        }
        let plan = Replay {
            operation: self.id,
            branch: branch.clone(),
            original: tip.clone(),
            base: series.base.clone(),
            target: series.target.clone(),
            rows,
            state: ReplayState::Prepared,
        };
        self.store.save_replay(&s.repo, &plan)?;
        Ok(plan)
    }

    pub(super) fn pause_replay(&mut self, mut replay: Replay, s: &Snapshot) -> Result<()> {
        replay.state = ReplayState::Paused(paused_stamps(s, &self.plan.expected)?[0]);
        self.store.save_replay(&s.repo, &replay)?;
        self.replay = Some(replay);
        Ok(())
    }

    pub(super) async fn resume_replay(&self, step: &Integration) -> Result<Option<Replay>> {
        let s = &self.plan.expected;
        let Some(mut plan) = self.store.pending_replay(&s.repo)? else {
            return Ok(None);
        };
        let matches = paused_stamps(s, s).is_ok_and(|stamps| {
            stamps
                .into_iter()
                .any(|stamp| plan.state == ReplayState::Paused(stamp))
        });
        if !matches && step == &Integration::Abort {
            // Allow Git's normal abort of an externally edited rebase. Do not
            // attribute the outcome to a plan that no longer matches.
            return Ok(None);
        }
        ensure!(
            matches,
            "Rebase instructions, signing settings or the stopped commit changed since approval. Inspect Git's rebase state and finish externally or abort."
        );
        let dir = s.repo.git_dir.canonical.join("rebase-merge");
        let branch = [b"refs/heads/".as_slice(), plan.branch.as_slice()].concat();
        ensure!(
            crate::aliases::same(fs::read(dir.join("head-name"))?.trim_ascii(), &branch)
                && fs::read(dir.join("orig-head"))?.trim_ascii() == plan.original.full().as_bytes()
                && fs::read(dir.join("onto"))?.trim_ascii() == plan.target.full().as_bytes(),
            "The checked-out rebase no longer matches the original branch, tip and base."
        );
        let protection = format!("refs/arbor/recovery/{}", plan.operation);
        let saved = self.read(&["rev-parse", "--verify", &protection]).await?;
        ensure!(
            saved.trim_ascii() == plan.original.full().as_bytes(),
            "Original recovery tip has moved. Inspect Git and Recovery."
        );
        if step == &Integration::Abort {
            return Ok(Some(plan));
        }
        let first = plan
            .rows
            .iter()
            .find(|r| r.original_position == 1)
            .context("Missing initial commit.")?;
        self.check_publication(&first.source).await?;
        ensure!(
            s.features.shallow.is_none()
                && self
                    .read(&[
                        "for-each-ref",
                        "--contains",
                        first.source.full(),
                        "--format=%(refname)",
                        "refs/remotes",
                        "refs/tags"
                    ])
                    .await?
                    .is_empty(),
            "Publication evidence changed while the rebase was paused. Check tags and remote branches before continuing."
        );
        let lines = |name: &str| -> Result<Vec<String>> {
            let text = fs::read_to_string(dir.join(name))?;
            Ok(text
                .lines()
                .map(str::trim)
                .filter(|row| !row.is_empty() && !row.starts_with('#'))
                .map(str::to_owned)
                .collect())
        };
        let mut done = lines("done")?;
        let remaining = lines("git-rebase-todo")?;
        // Git lists a step once more for every attempt. The last one is still
        // to come if Git has put it back.
        done.dedup();
        let repeated = s.step_repeats();
        if repeated && done.last() == remaining.first() {
            done.pop();
        }
        let expected = plan
            .rows
            .iter()
            .map(|r| format!("{} {} Arbor", r.verb.opcode(), r.source.full()));
        ensure!(
            (repeated || !done.is_empty()) && done.iter().chain(&remaining).cloned().eq(expected),
            "The current Git instructions differ from the approved rebase. Inspect the sequence externally."
        );
        let current = &mut plan.rows[if repeated { done.len() } else { done.len() - 1 }];
        ensure!(
            s.sequence_commit.as_ref() == Some(&current.source),
            "Git stopped on an unexpected commit. Finish in Git or abort."
        );
        if step == &Integration::Skip {
            ensure!(
                current.verb == Verb::Pick,
                "Skip is only available on a stopped pick."
            );
            current.skipped = true;
            plan.groups().map_err(anyhow::Error::msg)?;
        }
        Ok(Some(plan))
    }

    /// The approved text of a stopped pick, byte for byte.
    pub(super) async fn replay_message(
        &self,
        plan: &Replay,
        source: &Oid,
    ) -> Result<tempfile::TempDir> {
        let row = plan
            .rows
            .iter()
            .find(|row| &row.source == source)
            .context("The stopped commit is not in the approved plan.")?;
        let raw = self
            .read(&[
                "log",
                "--no-show-signature",
                "--max-count=1",
                "-z",
                "--format=%B",
                source.full(),
            ])
            .await?;
        let message = std::str::from_utf8(raw.strip_suffix(&[0]).unwrap_or(&raw))
            .context("Use Git for non-UTF-8 messages.")?;
        ensure!(
            message_check(message.as_bytes()) == row.message_check,
            "The stopped commit's message differs from the approved plan. Finish in Git or abort."
        );
        crate::editor::prepare_message(source, message)
    }

    async fn observed(&self, base: &Oid, tip: &Oid) -> Result<Vec<Observed>> {
        if base == tip {
            return Ok(Vec::new());
        }
        let data = self
            .read(&[
                "log",
                "--reverse",
                "--topo-order",
                "--no-show-signature",
                "--max-count=101",
                "-z",
                "--format=%H%x00%P%x00%an%x00%ae%x00%at%x00%B",
                &format!("{}..{}", base.full(), tip.full()),
            ])
            .await?;
        let mut fields = data
            .strip_suffix(&[0])
            .context("Empty replay result")?
            .split(|b| *b == 0);
        let mut parent = base.clone();
        let mut out = Vec::new();
        while let Some(id) = fields.next() {
            let oid = Oid::parse(id).context("Malformed replay ID")?;
            ensure!(
                fields.next() == Some(parent.full().as_bytes()),
                "Unexpected parent in the rewritten series. Inspect History."
            );
            let mut author = Vec::new();
            for _ in 0..3 {
                author.extend_from_slice(fields.next().context("Incomplete replay metadata")?);
                author.push(0);
            }
            let message = message_check(fields.next().context("Missing replay message")?);
            parent = oid.clone();
            out.push(Observed {
                oid,
                author,
                message,
            });
        }
        ensure!(&parent == tip, "Unexpected final commit in replay.");
        Ok(out)
    }

    pub(super) async fn finish_replay(
        &mut self,
        mut plan: Replay,
        s: &Snapshot,
        aborted: bool,
    ) -> Result<String> {
        let Some(Head::Attached(branch, tip)) = &s.status.head else {
            bail!("Rebase ended without an attached branch. Inspect History.")
        };
        ensure!(
            branch == &plan.branch
                && s.operation == Operation::Idle
                // Notes or a merge tool's backup may have appeared meanwhile,
                // and Git never updates the folder of a submodule.
                && s.status.changes.iter().all(|c| {
                    c.side == Side::Unstaged
                        && if c.code == b'?' {
                            // Also one that was filled during the pause.
                            c.submodule || !aborted
                        } else {
                            c.submodule && c.modes.stays_module()
                        }
                }),
            "Branch or checkout differs after rebase. Inspect History and Changes."
        );
        let summary = if aborted {
            ensure!(
                tip == &plan.original,
                "Abort did not restore the expected original tip."
            );
            for row in &mut plan.rows {
                row.rewritten = None;
            }
            format!("Rebase aborted. Restored {}", tip.short())
        } else {
            let groups = plan.groups().map_err(anyhow::Error::msg)?;
            let before = self.observed(&plan.base, &plan.original).await?;
            let after = self.observed(&plan.target, tip).await?;
            ensure!(
                before.len() == plan.rows.len() && after.len() == groups.len(),
                "Replayed history length changed. Inspect History."
            );
            for row in &plan.rows {
                ensure!(
                    before
                        .get(row.original_position - 1)
                        .is_some_and(|v| v.oid == row.source),
                    "Original sequence changed."
                )
            }
            let mut ids = before
                .iter()
                .chain(&after)
                .map(|commit| commit.oid.clone())
                .collect::<Vec<_>>();
            ids.sort_unstable_by(|a, b| a.full().cmp(b.full()));
            ids.dedup();
            let changes = self.replay_changes(&ids, &plan).await?;
            // Every path starts as it was before the first original commit that
            // changed it. That one may be dropped, skipped or come later now.
            let mut versions = HashMap::new();
            for commit in &before {
                for (name, (from, _)) in changes.get(&commit.oid).into_iter().flatten() {
                    versions.entry(name.clone()).or_insert_with(|| from.clone());
                }
            }
            if let Some(delta) = changes.get(&plan.target) {
                for (name, (_, to)) in delta {
                    versions.insert(name.clone(), to.clone());
                }
            }

            // A dropped or skipped step has no result.
            for (index, row) in plan.rows.iter_mut().enumerate() {
                if !groups.iter().any(|group| group.members.contains(&index)) {
                    row.rewritten = None;
                }
            }
            let mut parent = &plan.target.clone();
            for (group, result) in groups.iter().zip(&after) {
                let source = &before[plan.rows[group.leader].original_position - 1];
                ensure!(
                    source.author == result.author
                        && plan.rows[group.message].message_check == result.message,
                    "Resulting author, order or commit message differs from the approved plan. Inspect History and Activity."
                );
                // Git may reuse an unchanged original. Only new objects
                // are required to carry the signature requested for replay.
                if self
                    .plan
                    .expected
                    .identity
                    .as_ref()
                    .is_some_and(|i| i.signing_enabled())
                    && !before.iter().any(|original| original.oid == result.oid)
                {
                    ensure!(
                        self.commit_headers(&result.oid).await?.signed,
                        "A rewritten commit is missing its expected signature. Inspect {} in History and check Activity.",
                        result.oid.full()
                    );
                }
                let sources = group.members.iter().map(|i| &plan.rows[*i].source);
                let adapted = match verify_paths(sources, &result.oid, &changes, &mut versions) {
                    // Nothing else may change what the user staged and approved.
                    Ok(adapted) => {
                        if let [only] = group.members.as_slice()
                            && let Some(approved) = &plan.rows[*only].rewritten
                        {
                            ensure!(
                                self.commit_headers(&result.oid).await?.tree == *approved,
                                "The commit made after a conflict differs from the staged files you approved. Inspect {} in History.",
                                result.oid.full()
                            );
                        }
                        adapted
                    }
                    // Git also follows renames, and a conflict can need edits
                    // in other files.
                    Err(error) => {
                        let steps: Vec<_> = group
                            .members
                            .iter()
                            .map(|i| {
                                let row = &plan.rows[*i];
                                let base = match row.original_position {
                                    1 => &plan.base,
                                    n => &before[n - 2].oid,
                                };
                                (base, &row.source, row.rewritten.as_ref())
                            })
                            .collect();
                        if !self
                            .replayed_as_expected(parent, &steps, &result.oid)
                            .await?
                        {
                            return Err(error);
                        }
                        for (name, (_, to)) in changes.get(&result.oid).into_iter().flatten() {
                            versions.insert(name.clone(), to.clone());
                        }
                        true
                    }
                };
                parent = &result.oid;
                for &index in &group.members {
                    plan.rows[index].adapted = adapted;
                    plan.rows[index].rewritten = Some(result.oid.clone());
                }
            }
            format!(
                "Rebased {} commits. {} → {}",
                groups.len(),
                plan.original.short(),
                tip.short()
            )
        };
        plan.state = ReplayState::Finished {
            operation: self.id,
            tip: tip.clone(),
            aborted,
        };
        self.store.save_replay(&s.repo, &plan)?;
        self.replay = Some(plan);
        Ok(summary)
    }

    /// Apply the original commits once more, away from the checkout, with the
    /// staged tree of every resolution the user approved. True if that gives
    /// the same tree.
    async fn replayed_as_expected(
        &self,
        parent: &Oid,
        steps: &[(&Oid, &Oid, Option<&Oid>)],
        result: &Oid,
    ) -> Result<bool> {
        let s = &self.plan.expected;
        let sandbox = super::forecast::Sandbox::new(self.git, &s.repo)?;
        let mut tree = parent.clone();
        for (base, source, approved) in steps {
            if let Some(approved) = approved {
                tree = (*approved).clone();
                continue;
            }
            let (next, conflicts) = sandbox
                .merge(self.root(), base, &tree, source, &self.token)
                .await?;
            if !conflicts.is_empty() {
                return Ok(false);
            }
            tree = next;
        }
        Ok(self.commit_headers(result).await?.tree == tree)
    }

    async fn replay_changes(&self, ids: &[Oid], plan: &Replay) -> Result<Changes> {
        let mut input = ids
            .iter()
            .map(|id| format!("{}\n", id.full()))
            .collect::<String>();
        // diff-tree --stdin treats a second ID as the explicit parent.
        if plan.target != plan.base {
            input.push_str(&format!("{} {}\n", plan.target.full(), plan.base.full()));
        }
        let raw = self
            .git
            .run(
                self.root(),
                &[
                    "diff-tree",
                    "--stdin",
                    "-r",
                    "--raw",
                    "--no-abbrev",
                    "--no-renames",
                    "--no-ext-diff",
                    "--ignore-submodules=none",
                    "-z",
                ],
                input.as_bytes(),
                &self.token,
                32 * MIB,
                true,
            )
            .await?
            .success()?;
        let mut result = Changes::new();
        let mut current = None;
        let mut fields = raw
            .strip_suffix(&[0])
            .unwrap_or(&raw)
            .split(|b| *b == 0)
            .filter(|b| !b.is_empty());
        while let Some(field) = fields.next() {
            if let Some(id) = Oid::parse(field) {
                ensure!(
                    ids.contains(&id) || id == plan.target,
                    "Unrecognized replay change set"
                );
                current = Some(id);
                continue;
            }
            let id = current.as_ref().context("Missing changeset ID")?;
            let path = fields.next().context("Missing replay path")?;
            let parts = field
                .strip_prefix(b":")
                .context("Invalid delta")?
                .split(|b| *b == b' ')
                .collect::<Vec<_>>();
            ensure!(
                parts.len() == 5 && !path.is_empty(),
                "Incomplete replay change"
            );
            let from = [parts[0], parts[2]].concat();
            let to = [parts[1], parts[3]].concat();
            result
                .entry(id.clone())
                .or_default()
                .insert(path.to_vec(), (from, to));
        }
        Ok(result)
    }
}

type Changes = HashMap<Oid, HashMap<Vec<u8>, (Vec<u8>, Vec<u8>)>>;

/// A path that a commit finds as its original did must end up with the exact
/// blob and mode. Another base, another order or an explicit resolution may
/// legitimately change them.
/// A new path outside this group always requires manual inspection.
fn verify_paths<'a>(
    sources: impl Iterator<Item = &'a Oid>,
    result: &Oid,
    changes: &Changes,
    versions: &mut HashMap<Vec<u8>, Vec<u8>>,
) -> Result<bool> {
    let mut expected = HashMap::new();
    let mut adapted = false;
    for source in sources {
        if let Some(paths) = changes.get(source) {
            for (path, (before, after)) in paths {
                let value = expected.entry(path).or_insert((before, before, false));
                value.2 |= value.1 != before;
                value.1 = after;
            }
        }
    }
    let actual = changes.get(result);
    if let Some(paths) = actual {
        ensure!(
            paths.keys().all(|p| expected.contains_key(p)),
            "Rewritten commit changes an additional path. Inspect History."
        );
    }
    for (path, (old, new, discontinuous)) in expected {
        let delta = actual.and_then(|m| m.get(path));
        let start = versions.get(path).unwrap_or(old);
        let finish = if let Some((from, to)) = delta {
            ensure!(
                start == from,
                "Unexpected replay path base. Inspect History."
            );
            to
        } else {
            start
        };
        if discontinuous || start != old {
            adapted = true;
        } else {
            ensure!(
                finish == new,
                "A replayed change was lost or modified on an unchanged base. Inspect History."
            );
        }
        versions.insert(path.clone(), finish.clone());
    }
    Ok(adapted)
}
