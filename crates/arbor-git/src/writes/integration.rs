use super::*;
use arbor_app::operations::{ChangeKind, ChangeReview, Integration, MergeReview};
/// Files that Abort and Skip leave to history. Status cannot see an edit that
/// a filter hides, so the exact ones carry what they looked like.
#[derive(Default)]
struct Unchanged {
    paths: std::collections::BTreeSet<RepoPath>,
    stamps: std::collections::BTreeMap<RepoPath, crate::observation::Stamp>,
}
/// None also if a parent folder is gone or became a file.
fn stamp(repo: &Checkout, path: &RepoPath) -> Option<crate::observation::Stamp> {
    let path = repo.root.canonical.join(OsStr::from_bytes(path.bytes()));
    path.symlink_metadata().ok().map(|m| (&m).into())
}
impl Transaction<'_> {
    /// Staged paths whose index and disk versions are the incoming commit's.
    /// History keeps those, so Abort and Skip need no copy of them, however
    /// large they are and whatever their type.
    async fn unchanged_incoming(&self, op: Operation) -> Result<Unchanged> {
        let s = &self.plan.expected;
        let mut paths = std::collections::BTreeSet::new();
        let source = match op {
            Operation::Merge => s.merge_parent.as_ref().map(|id| id.full().to_owned()),
            Operation::Revert => s
                .sequence_commit
                .as_ref()
                .map(|id| format!("{}^", id.full())),
            _ => s.sequence_commit.as_ref().map(|id| id.full().to_owned()),
        };
        let Some(source) = source else {
            return Ok(Unchanged::default());
        };
        // A reverted root commit has no parent. Protect every path then.
        let Ok(differs) = self
            .read(&[
                "diff-index",
                "--cached",
                "--name-only",
                "--no-renames",
                "-z",
                &source,
                "--",
            ])
            .await
        else {
            ensure!(!self.token.canceled(), "Canceled");
            return Ok(Unchanged::default());
        };
        for change in &s.status.changes {
            if change.side == Side::Staged {
                paths.insert(change.path.clone());
            }
        }
        for change in s.status.changes.iter().filter(|c| c.side != Side::Staged) {
            paths.remove(&change.path);
        }
        for name in differs.split(|b| *b == 0).filter(|name| !name.is_empty()) {
            if let Some(path) = RepoPath::new(name) {
                paths.remove(&path);
            }
        }
        paths.retain(|path| {
            !s.features.skipped.contains(path) && !s.features.assumed_changes.contains(path)
        });
        // A filter or line ending rule can store less than the file holds.
        // Status calls such a file unmodified. Compare its actual bytes.
        let converted: Vec<_> = paths
            .iter()
            .filter(|path| {
                let path: &RepoPath = path;
                (s.features.autocrlf || s.features.converted.contains(path))
                    // Git LFS keeps the full contents in its own store.
                    && !(s.features.lfs_available && s.features.large_files.contains(path))
                    && !self
                        .root()
                        .join(OsStr::from_bytes(path.bytes()))
                        .is_symlink()
            })
            .cloned()
            .collect();
        let mut stamps = std::collections::BTreeMap::new();
        for path in &converted {
            if let Some(seen) = stamp(&s.repo, path) {
                stamps.insert(path.clone(), seen);
            }
        }
        let exact = self.stored_exactly(&converted).await?;
        for path in converted {
            if !exact.contains(&path) || !stamps.contains_key(&path) {
                paths.remove(&path);
                stamps.remove(&path);
            }
        }
        Ok(Unchanged { paths, stamps })
    }

    /// The files whose bytes on disk are the staged object, unconverted.
    async fn stored_exactly(
        &self,
        paths: &[RepoPath],
    ) -> Result<std::collections::BTreeSet<RepoPath>> {
        let mut exact = std::collections::BTreeSet::new();
        // Both commands take one name per line.
        let paths: Vec<_> = paths
            .iter()
            .filter(|path| {
                !path
                    .bytes()
                    .iter()
                    .any(|b| matches!(b, b'\n' | b'\r' | b'"'))
            })
            .collect();
        if paths.is_empty() {
            return Ok(exact);
        }
        let lines = |prefix: &[u8]| -> Vec<u8> {
            paths
                .iter()
                .flat_map(|path| [prefix, path.bytes(), b"\n"].concat())
                .collect()
        };
        let run = |args: &'static [&'static str], input: Vec<u8>| async move {
            self.git
                .run(self.root(), args, &input, &self.token, 32 * MIB, true)
                .await?
                .success()
        };
        // On any failure keep a copy, as before.
        let (Ok(disk), Ok(index)) = (
            run(
                &["hash-object", "--no-filters", "--stdin-paths"],
                lines(b""),
            )
            .await,
            run(&["cat-file", "--batch-check=%(objectname)"], lines(b":0:")).await,
        ) else {
            ensure!(!self.token.canceled(), "Canceled");
            return Ok(exact);
        };
        let rows = |data: &[u8]| -> Vec<Option<Oid>> {
            data.split(|b| *b == b'\n').map(Oid::parse).collect()
        };
        let (disk, index) = (rows(&disk), rows(&index));
        if disk.len() == paths.len() + 1 && index.len() == disk.len() {
            for ((path, disk), index) in paths.into_iter().zip(disk).zip(index) {
                if disk.is_some() && disk == index {
                    exact.insert(path.clone());
                }
            }
        }
        Ok(exact)
    }

    pub(super) async fn integrate(&mut self, step: &Integration) -> Result<String> {
        let s = &self.plan.expected;
        let head = s.status.head.as_ref().context("Missing HEAD")?;
        let tip = head.oid().context("Initial commit required.")?;
        let op = s.operation;
        let mut originals = Vec::new();
        let mut untracked: Option<RepoPath> = None;
        let mut blockers: Vec<(RepoPath, RepoPath)> = Vec::new();
        let mut unchanged = std::collections::BTreeMap::new();
        let mut folders = Vec::new();
        let mut listed = Vec::new();
        let mut input = Vec::new();
        let mut destinations = super::rebase_paths::Destinations::default();
        let starting = matches!(step, Integration::Merge(..) | Integration::Apply(..));
        if starting {
            ensure!(
                op == Operation::Idle && matches!(head, Head::Attached(..)) && s.status.clean(),
                "Start from a clean, idle branch."
            );
        }
        if op == Operation::Merge && step == &Integration::Continue {
            ensure!(
                s.merge_parent.is_some() && s.prepared_message.is_some(),
                "Finish this multi-parent or custom-message merge with Git."
            );
        }
        let mut replay = if op == Operation::Rebase && !starting {
            self.resume_replay(step).await?
        } else {
            None
        };
        let mut args = match step {
            Integration::Merge(approved) => {
                let id = &approved.target;
                let message = &approved.message;
                let fresh = self.git.merge_review(s, id, message, &self.token).await?;
                ensure!(
                    &fresh == approved.as_ref(),
                    "The merge forecast, message or destination changed. Review the merge again."
                );
                vec![
                    "merge",
                    "--no-overwrite-ignore",
                    "--no-autostash",
                    "--no-edit",
                    "--no-ff",
                    "--no-log",
                    "--no-stat",
                    "-m",
                    message,
                    id.full(),
                ]
            }
            Integration::Apply(approved) => {
                let id = &approved.source.id;
                let fresh = self
                    .git
                    .change_review(s, approved.kind, id, &self.token)
                    .await?;
                ensure!(
                    &fresh == approved.as_ref(),
                    "The source, patch or destination changed. Review the change again."
                );
                ensure!(
                    approved.kind != ChangeKind::Revert || !fresh.forecast.unchanged(),
                    "This revert would leave the tree unchanged. No commit is needed."
                );
                vec![
                    match approved.kind {
                        ChangeKind::Pick => "cherry-pick",
                        ChangeKind::Revert => "revert",
                    },
                    "--no-edit",
                    id.full(),
                ]
            }
            Integration::Continue | Integration::Abort | Integration::Skip => {
                if let Some(progress) = &s.rebase_stop {
                    if let (Some(name), Some(old)) = (&progress.branch, &progress.original) {
                        let reference = [b"refs/heads/".as_slice(), name.as_slice()].concat();
                        ensure!(
                            s.refs.iter().any(|r| r.name == reference && &r.tip == old),
                            "The original branch moved during rebase. Inspect the branch in Git before continuing or aborting."
                        );
                    }
                    if step != &Integration::Abort
                        && let Some(reason) = progress.blocked
                    {
                        bail!("{reason}")
                    }
                }
                if step == &Integration::Skip {
                    ensure!(s.skip_allowed(), "No verified commit can be skipped.");
                }
                if step == &Integration::Continue {
                    ensure!(s.continue_allowed(), "{}", s.continue_issue());
                }
                let command = match op {
                    Operation::Merge => "merge",
                    Operation::CherryPick => "cherry-pick",
                    Operation::Revert => "revert",
                    Operation::Rebase => "rebase",
                    _ => bail!("There is no supported sequence to finish. Inspect Changes."),
                };
                let flag = match step {
                    Integration::Continue => {
                        ensure!(
                            !s.status.changes.iter().any(|c| c.side == Side::Conflict),
                            "Resolve all conflicts first."
                        );
                        "--continue"
                    }
                    Integration::Skip => {
                        ensure!(
                            matches!(op, Operation::Rebase | Operation::CherryPick),
                            "This sequence cannot skip."
                        );
                        "--skip"
                    }
                    _ => "--abort",
                };
                if op == Operation::Rebase {
                    destinations = Box::pin(self.paused_destinations(step, tip)).await?;
                }
                if flag != "--continue" {
                    ensure!(
                        !s.status
                            .changes
                            .iter()
                            .any(|c| c.side == Side::Unstaged || c.submodule),
                        "Protect unstaged or untracked changes outside Arbor before continuing."
                    );
                    // Git also restores the old name of a rename. Status omits
                    // an ignored file which took that name during the pause.
                    let paths: std::collections::BTreeSet<_> = s
                        .status
                        .changes
                        .iter()
                        .flat_map(arbor_domain::Change::affected_paths)
                        .collect();
                    // Names with no index entry. Any file there is untracked.
                    let vacated: std::collections::BTreeSet<_> = s
                        .status
                        .changes
                        .iter()
                        .filter(|c| c.side == Side::Staged)
                        .filter_map(|c| match c.code {
                            b'D' => Some(&c.path),
                            b'R' => c.original.as_ref(),
                            _ => None,
                        })
                        .collect();
                    let incoming = self.unchanged_incoming(op).await?;
                    // A file that took the name of a deleted folder. Status
                    // names it too, unless it is ignored.
                    let mut taken = std::collections::BTreeSet::new();
                    for path in &paths {
                        if let Some(name) = files::blocker(&s.repo, path)? {
                            blockers.push(((*path).clone(), name.clone()));
                            if !paths.contains(&name) || vacated.contains(&name) {
                                taken.insert(name);
                            }
                        }
                    }
                    for path in &taken {
                        let file = files::Regular::read(&s.repo, path).map_err(|error| {
                            anyhow::anyhow!(
                                "{} is in the way of a folder that Git restores, and could not be backed up. {error} Move it first.",
                                path.display()
                            )
                        })?;
                        self.protect_file(path, file.mode, &file.bytes)?;
                        untracked.get_or_insert_with(|| path.clone());
                        originals.push((path.clone(), Some(file.restore_check(s.index))));
                    }
                    for path in paths {
                        if taken.contains(path) {
                            continue;
                        }
                        if blockers.iter().any(|(name, _)| name == path) {
                            continue;
                        }
                        if vacated.contains(path) && files::is_folder(&s.repo, path) {
                            folders.push(path.clone());
                            continue;
                        }
                        // The incoming commit keeps this exact version.
                        if incoming.paths.contains(path) && !vacated.contains(path) {
                            continue;
                        }
                        let expected = if files::vacant(&s.repo, path)? {
                            None
                        } else {
                            let file = files::Regular::read(&s.repo, path).map_err(|error| {
                                anyhow::anyhow!(
                                    "Could not back up {} first. {error} Save it elsewhere, then use Git to finish this step.",
                                    path.display()
                                )
                            })?;
                            self.protect_file(path, file.mode, &file.bytes)?;
                            if vacated.contains(path) {
                                untracked.get_or_insert_with(|| path.clone());
                            }
                            Some(file.restore_check(s.index))
                        };
                        originals.push((path.clone(), expected));
                    }
                    for folder in &folders {
                        let args: [&OsStr; 4] = [
                            "ls-files".as_ref(),
                            "-z".as_ref(),
                            "--".as_ref(),
                            OsStr::from_bytes(folder.bytes()),
                        ];
                        for name in self.read(&args).await?.split(|b| *b == 0) {
                            if !name.is_empty() {
                                listed.push(RepoPath::new(name).context("Invalid index path.")?);
                            }
                        }
                    }
                    files::check_folders(&s.repo, step.title(), &self.token, &folders, &listed)?;
                    unchanged = incoming.stamps;
                }
                if step == &Integration::Continue && op != Operation::Rebase {
                    // Git strips every line that starts with its comment mark
                    // when it finishes by itself. This is the same commit, with
                    // the text that was approved.
                    let prepared = s.prepared_message.as_deref().unwrap_or_default();
                    input = arbor_app::message::prepared_text(prepared).into_bytes();
                    ensure!(!input.trim_ascii().is_empty(), "Enter a commit message.");
                    let mut commit = vec!["commit", "--quiet", "--cleanup=verbatim"];
                    if s.identity.as_ref().is_some_and(|i| i.signing_enabled()) {
                        commit.push("--gpg-sign");
                    }
                    commit.extend(["-F", "-"]);
                    commit
                } else {
                    vec![command, flag]
                }
            }
        };
        if starting && s.identity.as_ref().is_some_and(|i| i.signing_enabled()) {
            args.insert(1, "--gpg-sign");
        }
        if matches!(step, Integration::Merge(_)) {
            args.insert(1, self.message_cleanup().await?);
        }
        if starting {
            // A pick keeps the source message exactly, which is Git's default.
            if matches!(step, Integration::Apply(_)) {
                args.splice(0..0, ["-c", "commit.cleanup=verbatim"]);
            }
            args.splice(0..0, forecast::ALGORITHM);
        }
        let approved_tree = if step == &Integration::Continue
            && matches!(
                op,
                Operation::Merge | Operation::CherryPick | Operation::Revert
            ) {
            let prepared = Box::pin(self.prepare_tree()).await?;
            self.token.report_phase("Rechecking the resolution");
            Some(prepared)
        } else {
            None
        };
        let forecast = match step {
            Integration::Merge(review) => Some(&review.forecast),
            Integration::Apply(review) => Some(&review.forecast),
            _ => None,
        };
        // Git's --no-overwrite-ignore can still replace an ignored file
        // during a three-way merge. Recheck the exact forecast after the
        // recovery ref is written, even when status is still clean.
        let plan = self.plan;
        let check_paths = || {
            if let Some(forecast) = forecast {
                forecast::check_paths(
                    &s.repo,
                    plan.action.title(),
                    &plan.cancel,
                    &forecast.added,
                    &forecast.conflicts,
                    &[],
                )
            } else {
                destinations.check(plan)
            }
        };
        if starting {
            check_paths()?;
        }
        self.protect_tip(tip).await?;
        self.ready_checked(|| {
            check_paths()?;
            files::check_folders(&s.repo, step.title(), &plan.cancel, &folders, &listed)?;
            if let Some(tree) = &approved_tree {
                tree.check(&s.repo)?;
            }
            for (path, name) in &blockers {
                ensure!(
                    files::blocker(&s.repo, path)?.as_ref() == Some(name),
                    "{} changed during backup. Review it before trying again.",
                    name.display()
                );
            }
            for (path, seen) in &unchanged {
                ensure!(
                    stamp(&s.repo, path).as_ref() == Some(seen),
                    "{} changed during backup. Review it before trying again.",
                    path.display()
                );
            }
            for (path, expected) in &originals {
                let unchanged = match expected {
                    None => files::vacant(&s.repo, path)?,
                    Some(stamp) => files::Regular::read(&s.repo, path)
                        .is_ok_and(|current| &current.restore_check(s.index) == stamp),
                };
                ensure!(
                    unchanged,
                    "File changed during backup. Review {} before trying again.",
                    path.display()
                );
            }
            Ok(())
        })
        .await?;
        if approved_tree.is_some() {
            self.token.report_phase("Continuing the operation");
        }
        // Repeat the settings that started this rebase. They also decide how
        // Git treats messages of the picks still to come.
        let mut git = self.git.clone();
        let mut session = None;
        if let Some(plan) = &replay
            && step != &Integration::Abort
        {
            args.splice(0..0, super::rebase::MESSAGE_SETTINGS);
            if step == &Integration::Continue {
                let source = s
                    .sequence_commit
                    .as_ref()
                    .context("Missing stopped commit.")?;
                session = Some(self.replay_message(plan, source).await?);
                git.editor = session
                    .as_ref()
                    .map(|dir| (dir.path().to_owned(), s.repo.git_dir.canonical.clone()));
            }
        }
        let result = self.run_with(&git, &args, &input).await;
        drop(session);
        if approved_tree.is_some() {
            self.token.report_phase("Verifying the result");
        }
        let after = self.current().await?;
        // Starting or continuing can legitimately stop at a new conflict.
        // Aborting must end the sequence, even if the process reported success.
        if step == &Integration::Abort {
            if after.operation != Operation::Idle {
                let reason = result.as_ref().err().map_or_else(
                    || "Git did not clear the operation.".to_owned(),
                    |error| error.to_string(),
                );
                bail!(
                    "Abort did not finish. {:?} is still active. {reason} Inspect Changes and the saved copies before deciding how to proceed.",
                    after.operation
                );
            }
            ensure!(
                op != Operation::Merge || after.status.head == s.status.head,
                "Abort ended the merge but HEAD changed. Inspect History and the saved copies."
            );
            if let Some(stop) = s.rebase_stop.as_ref()
                && let (Some(branch), Some(tip)) = (&stop.branch, &stop.original)
            {
                ensure!(
                    matches!(&after.status.head,Some(Head::Attached(name,id)) if name==branch && id==tip),
                    "Abort ended the rebase without restoring the expected branch and tip. Inspect History and the saved copies."
                );
            }
        }
        if matches!(step, Integration::Abort | Integration::Skip)
            && matches!(op, Operation::CherryPick | Operation::Revert)
            && after.operation == Operation::Idle
        {
            ensure!(
                after.status.head == s.status.head,
                "The operation ended but the original destination changed. Check History before continuing."
            );
        }
        if step == &Integration::Skip
            && after.operation == op
            && after.sequence_commit == s.sequence_commit
            && after.sequence_step == s.sequence_step
            && after.status.head == s.status.head
        {
            bail!(
                "Skip did not advance. Check the stopped commit and saved copies before proceeding."
            );
        }
        if after.operation != Operation::Idle {
            if let Integration::Merge(approved) = step {
                ensure!(
                    after.operation == Operation::Merge
                        && after.merge_parent.as_ref() == Some(&approved.target)
                        && after.status.head == s.status.head,
                    "Git paused at an unexpected merge or destination. Inspect Changes and Activity before continuing."
                );
            }
            if let Integration::Apply(review) = step {
                let expected = match review.kind {
                    ChangeKind::Pick => Operation::CherryPick,
                    ChangeKind::Revert => Operation::Revert,
                };
                ensure!(
                    after.operation == expected
                        && after.sequence_commit.as_ref() == Some(&review.source.id)
                        && after.status.head == s.status.head,
                    "Git stopped at an unexpected operation or commit. Inspect Changes and Activity before continuing."
                );
            }
            if after.operation == Operation::Rebase
                && let Some(plan) = replay.take()
            {
                ensure!(
                    after.sequence_commit != s.sequence_commit
                        || after.sequence_step != s.sequence_step,
                    "Rebase is still stopped on the same step. Check the prepared message, staged content and signing tool."
                );
                self.pause_replay(plan, &after)?;
                return Ok("Rebase paused at the next step. Inspect Changes to continue.".into());
            }
            ensure!(
                after
                    .status
                    .changes
                    .iter()
                    .any(|c| c.side == Side::Conflict)
                    || starting,
                "Git paused. Review the sequencer state and signing settings before proceeding."
            );
            let message = format!("{:?} paused. Inspect Changes to continue.", after.operation);
            self.verified_pause = Some(Box::new(after));
            return Ok(message);
        }
        result?;
        if matches!(step, Integration::Abort | Integration::Skip) {
            // Re-check the observed idle HEAD during final journal reconciliation.
            self.verified_head = after.status.head.clone();
        }
        if let Some(plan) = replay {
            return self
                .finish_replay(plan, &after, step == &Integration::Abort)
                .await;
        }
        let id = after
            .status
            .head
            .as_ref()
            .and_then(Head::oid)
            .context("Missing result.")?;
        if starting
            || step == &Integration::Continue
                && matches!(
                    op,
                    Operation::Merge | Operation::CherryPick | Operation::Revert
                )
        {
            ensure!(
                matches!((head,&after.status.head),
                (Head::Attached(before,_),Some(Head::Attached(now,_))) if before == now)
                    || matches!(
                        (head, &after.status.head),
                        (Head::Detached(_), Some(Head::Detached(_)))
                    ),
                "The destination branch changed during integration. Check History before continuing."
            );
            let actual = self.commit_headers(id).await?;
            if let Some(tree) = approved_tree
                .as_ref()
                .map(|t| &t.id)
                .or_else(|| forecast.map(|f| &f.tree))
            {
                ensure!(
                    forecast.is_none_or(|f| f.conflicts.is_empty()),
                    "Git created a commit despite predicted conflicts. Inspect the result in History before continuing."
                );
                self.git
                    .check_original_objects(&s.repo, &self.token)
                    .await?;
                ensure!(
                    &actual.tree == tree,
                    "{}",
                    if forecast.is_some() {
                        "The resulting commit differs from the reviewed tree. Inspect History and Activity before retrying."
                    } else {
                        "The resulting commit differs from the approved staged tree. Inspect History before continuing."
                    }
                );
            }
            ensure!(
                actual.parents.first() == Some(tip),
                "Unexpected first parent. Check History."
            );
            let incoming = match step {
                Integration::Merge(review) => Some(&review.target),
                Integration::Continue if op == Operation::Merge => s.merge_parent.as_ref(),
                _ => None,
            };
            if let Some(target) = incoming {
                ensure!(
                    actual.parents.len() == 2 && actual.parents.get(1) == Some(target),
                    "Unexpected incoming parent."
                )
            } else {
                ensure!(
                    actual.parents.len() == 1,
                    "Unexpected extra parent. Check History."
                );
            }
            let expected = s.identity.as_ref().context("Missing identity.")?;
            let picked = match step {
                Integration::Apply(review) if review.kind == ChangeKind::Pick => {
                    Some(&review.source.id)
                }
                Integration::Continue if op == Operation::CherryPick => Some(
                    s.sequence_commit
                        .as_ref()
                        .context("Missing cherry-pick source. Inspect History.")?,
                ),
                _ => None,
            };
            let author = if let Some(source) = picked {
                self.commit_headers(source).await?.author
            } else {
                expected.author.clone()
            };
            ensure!(
                actual.author == author && actual.committer == expected.committer,
                "Unexpected author or committer after integration. Inspect {} in History.",
                id.full()
            );
            ensure!(
                actual.signed == expected.signing_enabled(),
                "The commit signature differs from review. Inspect {} in History before retrying.",
                id.full()
            );
            self.verified_head = after.status.head.clone();
        }
        let saved = untracked.map_or_else(String::new, |path| {
            format!(
                ". Git restored its version of {}. Your untracked file is in View → Recovery",
                path.display()
            )
        });
        Ok(format!(
            "{} finished at {}{saved}",
            step.title(),
            id.short()
        ))
    }
}

impl Runner {
    async fn check_original_objects(&self, repo: &Checkout, token: &Cancellation) -> Result<()> {
        // A replacement object or graft can change the meaning of a commit ID,
        // including turning a merge or boundary into an apparent root.
        ensure!(
            !repo.common.canonical.join("info/grafts").try_exists()?
                && self
                    .read(
                        &repo.root.canonical,
                        &[
                            "for-each-ref",
                            "--count=1",
                            "--format=%(refname)",
                            "refs/replace"
                        ],
                        token
                    )
                    .await?
                    .is_empty(),
            "Inspect grafts and replacement objects in Git before applying this commit."
        );
        Ok(())
    }

    pub async fn change_review(
        &self,
        s: &Snapshot,
        kind: ChangeKind,
        target: &Oid,
        token: &Cancellation,
    ) -> Result<ChangeReview> {
        verify(&s.repo)?;
        let Some(destination @ Head::Attached(..)) = &s.status.head else {
            bail!("Choose an existing local branch first.")
        };
        ensure!(
            !s.repo.bare && s.operation == Operation::Idle && s.status.clean(),
            "Start from a clean, idle branch."
        );
        ensure!(
            s.identity.is_some(),
            "Check the author, committer and signing configuration in Git Settings."
        );
        self.check_original_objects(&s.repo, token).await?;
        let source = self.commit_info(&s.repo, target.clone(), token).await?;
        ensure!(
            !source.shallow,
            "The parent is outside this shallow clone. Deepen the clone and refresh History."
        );
        ensure!(
            source.parents.len() <= 1,
            "Choose a non-merge commit. A merge needs an explicit mainline parent."
        );
        let comparison = match (kind, source.parents.first()) {
            (ChangeKind::Pick, parent) => Comparison::Commit {
                target: target.clone(),
                parent: parent.cloned(),
            },
            (ChangeKind::Revert, Some(parent)) => Comparison::Commit {
                target: parent.clone(),
                parent: Some(target.clone()),
            },
            (ChangeKind::Revert, None) => Comparison::ReverseRoot(target.clone()),
        };
        let patch = self.patch(&s.repo, comparison, token).await?;
        // A revert swaps the base and incoming trees. Git's built-in empty
        // tree represents the parent of a true root in either object format.
        let empty;
        let parent = if let Some(parent) = source.parents.first() {
            parent
        } else {
            let raw = self
                .read(
                    &s.repo.root.canonical,
                    &["hash-object", "-t", "tree", "--stdin"],
                    token,
                )
                .await?;
            empty = Oid::parse(raw.trim_ascii()).context("Missing empty tree.")?;
            &empty
        };
        let (base, incoming) = match kind {
            ChangeKind::Pick => (parent, target),
            ChangeKind::Revert => (target, parent),
        };
        self.check_blobs(s, Some(base), incoming, token).await?;
        let forecast = self
            .integration_forecast(
                &s.repo,
                base,
                destination.oid().context("Missing destination.")?,
                incoming,
                token,
            )
            .await?;
        Ok(ChangeReview {
            forecast,
            kind,
            source,
            destination: destination.clone(),
            patch,
        })
    }
    pub async fn merge_review(
        &self,
        s: &Snapshot,
        target: &Oid,
        message: &str,
        token: &Cancellation,
    ) -> Result<MergeReview> {
        verify(&s.repo)?;
        self.check_original_objects(&s.repo, token).await?;
        let Some(destination @ Head::Attached(_, tip)) = &s.status.head else {
            bail!("Select a local branch first.")
        };
        ensure!(
            !message.trim().is_empty() && !message.contains('\0'),
            "Enter a merge message."
        );
        ensure!(
            !s.repo.bare && s.operation == Operation::Idle && s.status.clean(),
            "A clean working tree is required."
        );
        // Git refuses to overwrite one hidden edit, then resets every flagged
        // file as it backs out. Checking only the incoming paths is too narrow.
        ensure!(
            s.features.assumed.is_none(),
            "{}",
            arbor_domain::Features::ASSUMED
        );
        self.check_merge_options(s, token).await?;
        let base = self.fork_point(&s.repo, tip, target, token).await?;
        ensure!(
            &base != target,
            "This branch already includes the incoming commit."
        );
        let root = &s.repo.root.canonical;
        let paths = async |id: &Oid| -> Result<std::collections::BTreeSet<RepoPath>> {
            let raw = self
                .read(
                    root,
                    &[
                        "diff",
                        "--name-only",
                        "--no-renames",
                        "--ignore-submodules=none",
                        "--no-ext-diff",
                        "--no-textconv",
                        "-z",
                        base.full(),
                        id.full(),
                        "--",
                    ],
                    token,
                )
                .await?;
            raw.split(|b| *b == 0)
                .filter(|r| !r.is_empty())
                .map(|r| RepoPath::new(r).context("Invalid merge path"))
                .collect()
        };
        let (ours, theirs) = tokio::join!(paths(tip), paths(target));
        let (ours, theirs) = (ours?, theirs?);
        self.check_blobs(s, Some(&base), target, token).await?;
        let forecast = self
            .integration_forecast(&s.repo, &base, tip, target, token)
            .await?;
        Ok(MergeReview {
            destination: destination.clone(),
            target: target.clone(),
            base,
            message: message.to_owned(),
            forecast,
            incoming: theirs.len(),
            overlap: ours.intersection(&theirs).count(),
            sample: theirs
                .into_iter()
                .take(500)
                .map(|p| {
                    let both = ours.contains(&p);
                    (p, both)
                })
                .collect(),
        })
    }
}
