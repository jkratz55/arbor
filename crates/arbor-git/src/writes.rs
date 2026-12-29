use crate::{Runner, runner::MIB, verify};
use anyhow::{Context, Result, bail, ensure};
use arbor_app::{
    Cancellation,
    operations::{Action, Backup, CommitMismatch, GitWrite, Plan, Receipt},
    store::Store,
};
use arbor_domain::{
    Checkout, Head, Oid, Operation, RepoPath, Side, Snapshot,
    patch::{Comparison, Patch},
};
use std::{
    ffi::OsStr,
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
    sync::Arc,
};

pub(crate) fn disk(repo: &Checkout, path: &RepoPath) -> Result<[u8; 32]> {
    Ok(disk_info(repo, path)?.0)
}
pub(crate) fn disk_info(
    repo: &Checkout,
    path: &RepoPath,
) -> Result<([u8; 32], Option<arbor_domain::patch::FileInfo>)> {
    disk_scan(repo, path, &Cancellation::default())
}
/// Selecting a file must not hold an async worker while it is hashed, and a
/// later selection has to be able to abandon a large one.
pub(crate) async fn disk_scan_blocking(
    repo: &Checkout,
    path: &RepoPath,
    token: &Cancellation,
) -> Result<([u8; 32], Option<arbor_domain::patch::FileInfo>)> {
    let (repo, path, token) = (repo.clone(), path.clone(), token.clone());
    tokio::task::spawn_blocking(move || disk_scan(&repo, &path, &token)).await?
}
fn disk_scan(
    repo: &Checkout,
    path: &RepoPath,
    token: &Cancellation,
) -> Result<([u8; 32], Option<arbor_domain::patch::FileInfo>)> {
    let root = &repo.root.canonical;
    let file = root.join(OsStr::from_bytes(path.bytes()));
    let mut parent = root.clone();
    for part in file
        .parent()
        .context("Missing parent")?
        .strip_prefix(root)?
    {
        parent.push(part);
        match parent.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(([0; 32], None)),
            other => ensure!(
                other?.is_dir() && !parent.join(".git").try_exists()?,
                "Nested repository or symbolic directory"
            ),
        }
    }
    let meta = match file.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(([0; 32], None)),
        r => r?,
    };
    let mut hash = blake3::Hasher::new();
    hash.update(&meta.mode().to_le_bytes());
    if meta.is_symlink() {
        hash.update(file.read_link()?.as_os_str().as_bytes());
    } else {
        ensure!(
            meta.is_file(),
            "Only regular files and symlinks can be staged"
        );
        let mut file = fs::File::open(file)?;
        let mut chunk = vec![0; (meta.len() as usize).clamp(1, MIB)];
        loop {
            ensure!(!token.canceled(), "Canceled");
            match std::io::Read::read(&mut file, &mut chunk)? {
                0 => break,
                n => hash.update(&chunk[..n]),
            };
        }
    }
    let info = arbor_domain::patch::FileInfo::Worktree {
        bytes: meta.len(),
        permissions: meta.mode() & 0o7777,
        link: meta.is_symlink(),
    };
    Ok((*hash.finalize().as_bytes(), Some(info)))
}

/// An ignored file or an inaccessible parent can be invisible in a clean
/// status. Check the actual additions, including destinations of renames.
fn check_destinations<'a>(
    repo: &Arc<Checkout>,
    action: &'static str,
    token: &Cancellation,
    additions: impl IntoIterator<Item = &'a RepoPath>,
) -> Result<()> {
    let mut paths = Vec::new();
    let mut count = 0;
    for path in additions {
        ensure!(!token.canceled(), "Canceled");
        if !files::vacant(repo, path).unwrap_or(false) {
            count += 1;
            if paths.len() < 100 {
                paths.push(path.clone());
            }
        }
    }
    if count > 0 {
        return Err(arbor_app::operations::CheckoutObstruction {
            repo: repo.clone(),
            action,
            count,
            paths,
        }
        .into());
    }
    Ok(())
}

struct Transaction<'a> {
    git: &'a Runner,
    store: &'a dyn Store,
    plan: &'a Plan,
    id: i64,
    token: Cancellation,
    running: bool,
    backups: Vec<arbor_app::operations::ProtectedFile>,
    protected_refs: Vec<(String, Oid)>,
    saved_resolution: Option<resolution::Saved>,
    published_index: Option<(stage::Published, [u8; 32])>,
    pending_commit: Option<Arc<commit::Expected>>,
    verified_head: Option<Head>,
    verified_pause: Option<Box<Snapshot>>,
    diverged: Option<Arc<Snapshot>>,
    replay: Option<arbor_app::replay::Replay>,
}
impl GitWrite for Runner {
    async fn execute(&self, plan: Plan, store: Arc<dyn Store>) -> Result<Receipt> {
        ensure!(
            !plan.expected.repo.bare,
            "Bare repositories are read-only. Open a working checkout to make changes."
        );
        let (id, lease) = store.begin(&plan)?;
        let writer = self.for_write(lease);
        let mut tx = Transaction {
            git: &writer,
            store: &*store,
            plan: &plan,
            id,
            token: plan.cancel.clone(),
            running: false,
            backups: vec![],
            protected_refs: vec![],
            saved_resolution: None,
            published_index: None,
            pending_commit: None,
            verified_head: None,
            verified_pause: None,
            diverged: None,
            replay: None,
        };
        let mut result = Box::pin(tx.apply()).await;
        let cleanup_deferred = result.is_ok()
            && !tx.token.canceled()
            && plan.expected.operation == Operation::Idle
            // Unrecorded recovery is an inspection and preservation flow.
            // Leave all other evidence untouched, even if past its deadline.
            && !matches!(plan.action, Action::PreserveCommit(..))
            && tx.expire().await.is_err();
        let mut after = None;
        let mut phase = "Failed";
        let mut changed_tip = None;
        let mut displaced = None;
        if tx.running {
            store.phase(id, "Reconciling", None, false)?;
            // Observe with a fresh token even if the user stopped the original process.
            let current = writer
                .snapshot(plan.expected.repo.clone(), &Cancellation::default())
                .await;
            if let Ok(s) = &current {
                after = s.status.head.as_ref().and_then(Head::oid).cloned();
                if plan.cancel.canceled() {
                    displaced = displaced_edits(&plan, s);
                }
                if let Some(expected) = &tx.pending_commit
                    && result.as_ref().is_err_and(|e| !e.is::<CommitMismatch>())
                    && s.status.head != plan.expected.status.head
                {
                    // A fresh read may describe a peer's commit. Even an
                    // exact match is an observation, never proof of success.
                    let observed = match &s.status.head {
                        Some(Head::Attached(branch, id)) => Some((branch.as_slice(), id)),
                        Some(Head::Detached(id)) => Some((&[][..], id)),
                        _ => None,
                    };
                    let check = if let Some((branch, id)) = observed {
                        tx.compare_commit(expected, branch, id, &Cancellation::default(), false)
                            .await
                    } else {
                        Err(anyhow::anyhow!("No current commit"))
                    };
                    match check {
                        Err(error) if error.is::<CommitMismatch>() => result = Err(error),
                        other => {
                            let detail = if s.operation == Operation::MissingIndex {
                                Operation::MISSING_INDEX_REASON
                            } else if other.is_ok() {
                                "The observed tree matches the staged files you approved."
                            } else {
                                "Arbor could not verify the current commit."
                            };
                            changed_tip = Some(format!(
                                "HEAD changed. {detail} Another tool may have moved the branch.\n\nCheck History and Activity #{id} before trying again."
                            ));
                        }
                    }
                }
            }
            if result.is_ok()
                && let Err(error) = tx.verify_backups(&Cancellation::default()).await
            {
                result=Err(error.context("The operation ran, but its backup could not be verified. Check Recovery and Git before continuing."));
            }
            if result.is_ok()
                && let Some((published, digest)) = &tx.published_index
            {
                let check=current.as_ref().map_err(|_|anyhow::anyhow!("Could not confirm the final index. Refresh and inspect all staged files."))
                    .and_then(|now|published.check(&plan.expected,now,digest));
                if let Err(error) = check {
                    result = Err(error);
                }
            }
            let missing_index = current
                .as_ref()
                .is_ok_and(|s| s.operation == Operation::MissingIndex);
            phase = if missing_index {
                // The last observation cannot confirm a usable checkout.
                // In particular, this is not a resumable sequence.
                tx.diverged = None;
                "Uncertain"
            } else if let Some(stop) = tx.verified_pause.as_deref() {
                if result.is_ok() && current.as_ref().ok() == Some(stop) {
                    "Paused"
                } else {
                    "Uncertain"
                }
            } else if let Some(expected) = &tx.verified_head
                && !current.as_ref().is_ok_and(|s| {
                    s.status.head.as_ref() == Some(expected) && s.operation == Operation::Idle
                })
            {
                "Uncertain"
            } else if let Some(replay) = &tx.replay
                && let Some(expected) = replay.result()
                && !current.as_ref().is_ok_and(|now| {
                    now.status.head.as_ref()
                        == Some(&Head::Attached(replay.branch.clone(), expected.clone()))
                        && now.operation == Operation::Idle
                })
            {
                "Uncertain"
            } else if result.is_ok()
                && current
                    .as_ref()
                    .is_ok_and(|s| s.operation != Operation::Idle)
            {
                "Paused"
            } else if result.is_ok()
                && let Some(diverged) = &tx.diverged
            {
                if current.as_ref().ok() == Some(diverged.as_ref()) {
                    "Fetched"
                } else {
                    tx.diverged = None;
                    "Uncertain"
                }
            } else if result.is_ok() && current.is_ok() {
                "Applied"
            } else if result
                .as_ref()
                .is_err_and(|error| error.is::<transport::NotSent>())
            {
                "Failed"
            } else {
                "Uncertain"
            };
            if phase == "Uncertain"
                && let Ok(summary) = &mut result
            {
                let issue = if missing_index {
                    Operation::MISSING_INDEX_REASON
                } else {
                    "Arbor could not confirm the final repository state."
                };
                *summary = format!(
                    "{issue}\n\nThe operation may already have taken effect. Check Activity #{id} and History before retrying."
                );
            }
        }
        if plan.cancel.canceled() && result.is_err() {
            phase = if tx.running {
                "Interrupted"
            } else {
                "Canceled"
            };
        }
        store.phase(id, phase, after.as_ref(), true)?;
        if let Some(saved) = &tx.saved_resolution
            && let Err(error) = result.as_ref()
        {
            return Err(tx.resolution_stop(saved, error).await.into());
        }
        // A paused merge, a failed journal receipt or an ambiguous write must
        // retain the message. Never turn cleanup trouble into a Git retry.
        if phase == "Applied"
            && tx.verified_head.is_some()
            && let Some(record) = plan
                .reviewed_message
                .as_deref()
                .filter(|v| v.matches(&plan))
            && let Ok(summary) = &mut result
            && store
                .message(
                    &plan.expected.repo,
                    arbor_app::message::Request::Retire(record.clone()),
                )
                .is_err()
        {
            summary.push_str(
                " The saved draft could not be cleared. Do not repeat the Git operation.",
            );
        }
        if let Some(mut summary) = changed_tip {
            if let Some(warning) = &displaced {
                summary.push_str(&format!("\n\n{warning}"));
            }
            debug_assert!(matches!(phase, "Uncertain" | "Interrupted"));
            result = Ok(summary);
        } else if phase == "Interrupted"
            && !result.as_ref().is_err_and(|e| e.is::<CommitMismatch>())
        {
            let warning = displaced.map_or_else(String::new, |text| format!("\n\n{text}"));
            bail!(
                "Operation stopped. Local or remote changes may have been applied. Check Activity, refresh the checkout and use Verify Remote on the Activity entry before retrying a push.{warning}"
            )
        }
        match result {
            Ok(summary) => Ok(Receipt {
                paused: phase == "Paused",
                cleanup_deferred,
                committed: if phase == "Applied"
                    && (matches!(
                        plan.action,
                        Action::CommitIndex { .. }
                            | Action::Commit { .. }
                            | Action::Amend { .. }
                            | Action::Integrate(arbor_app::operations::Integration::Apply(_))
                    ) || (matches!(
                        plan.action,
                        Action::Integrate(arbor_app::operations::Integration::Continue)
                    ) && matches!(
                        plan.expected.operation,
                        Operation::CherryPick | Operation::Revert | Operation::Merge
                    ))) {
                    tx.verified_head.as_ref().and_then(Head::oid).cloned()
                } else {
                    None
                },
                observed_head: after.filter(|_| matches!(phase, "Uncertain" | "Interrupted")),
                id,
                action: plan.action.title(),
                summary,
                verified: matches!(phase, "Applied" | "Paused" | "Fetched"),
                diverged: tx.diverged,
                replay: tx.replay,
            }),
            Err(error)
                if error.is::<CommitMismatch>()
                    || error.is::<transport::NotSent>()
                    || error.is::<arbor_app::operations::StaleTracking>() =>
            {
                Err(error)
            }
            Err(error)
                if tx.running
                    && matches!(
                        &plan.action,
                        Action::Replace { .. }
                            | Action::PublishTag(..)
                            | Action::Transfer(arbor_app::operations::RemotePlan {
                                kind: arbor_app::operations::Transfer::Publish
                                    | arbor_app::operations::Transfer::Push,
                                ..
                            })
                    ) =>
            {
                bail!(
                    "{error}\nIn Activity select #{id} and choose Verify Remote before trying again."
                )
            }
            Err(error) if tx.running => {
                bail!("{error}\nCheck Activity and the current repository state before retrying.")
            }
            Err(error) => Err(error),
        }
    }
}

/// Safe while untracked files are unknown. Everything else could overwrite
/// one, or relies on a clean checkout that was never established.
fn leaves_files_alone(action: &Action, operation: Operation) -> bool {
    use arbor_app::operations::{Integration, Transfer};
    match action {
        Action::CommitIndex { .. }
        | Action::Commit { .. }
        | Action::Amend { .. }
        | Action::Stage { .. }
        | Action::Batch(_)
        | Action::Setting { .. }
        | Action::Reference(_)
        | Action::PublishTag(..)
        | Action::RestoreTag(..)
        | Action::RestoreStash { .. }
        | Action::PreserveCommit(..)
        | Action::RemoveBackup(_)
        | Action::Undo { .. }
        | Action::Replace { .. }
        | Action::Branch { switch: false, .. }
        | Action::Track {
            checkout: false, ..
        } => true,
        // Only the conflicted path, whose stages and bytes are checked.
        Action::Resolve(..) | Action::ResolveFile(..) => true,
        // Commits the index. A rebase goes on to replay other commits.
        Action::Integrate(Integration::Continue) => operation != Operation::Rebase,
        Action::Transfer(plan) => plan.kind != Transfer::Pull,
        _ => false,
    }
}

const HOOK_FAILED: &str = ". The post-checkout hook reported a failure. Check what it does.";

/// Git reports a file it could not replace, and then still exits normally.
/// If a filter filled the kept part of its output, nobody can tell.
fn unwritten(diagnostics: &[u8]) -> bool {
    diagnostics.len() >= crate::runner::DIAGNOSTICS
        || diagnostics.split(|b| *b == b'\n').any(|line| {
            line.strip_prefix(b"error: ").is_some_and(|text| {
                [
                    &b"unable to unlink "[..],
                    b"unable to create ",
                    b"unable to write ",
                    b"unable to stat ",
                    b"unable to read ",
                    b"cannot create ",
                    b"failed to open file ",
                    b"failed to read ",
                ]
                .iter()
                .any(|start| text.starts_with(start))
                    || text.ends_with(b" was not filtered properly")
            })
        })
}

/// A hook may add files of its own.
fn tracked_clean(s: &Snapshot) -> bool {
    s.status.changes.iter().all(|c| c.code == b'?')
}

/// Committing never touches unstaged edits, but a hook can set them aside and
/// be stopped before restoring them. Report that instead of a clean checkout.
fn displaced_edits(plan: &Plan, now: &Snapshot) -> Option<String> {
    if !matches!(
        plan.action,
        Action::CommitIndex { .. } | Action::Commit { .. } | Action::Amend { .. }
    ) {
        return None;
    }
    let unstaged = |s: &Snapshot| -> std::collections::BTreeSet<RepoPath> {
        s.status
            .changes
            .iter()
            .filter(|c| c.side == Side::Unstaged)
            .map(|c| c.path.clone())
            .collect()
    };
    let missing = &unstaged(&plan.expected) - &unstaged(now);
    let first = missing.first()?.display();
    let others = match missing.len() {
        1 => String::new(),
        n => format!(" and {} more", n - 1),
    };
    Some(format!(
        "{first}{others} no longer shows its unstaged edits. A commit hook may have set them aside. Check the hook's saved copy and git stash list before editing again."
    ))
}

impl Transaction<'_> {
    fn root(&self) -> &Path {
        &self.plan.expected.repo.root.canonical
    }
    async fn read(&self, args: &[impl AsRef<OsStr>]) -> Result<Vec<u8>> {
        self.git.read(self.root(), args, &self.token).await
    }
    async fn current(&self) -> Result<Snapshot> {
        self.git
            .snapshot(self.plan.expected.repo.clone(), &self.token)
            .await
    }
    async fn validate(&self) -> Result<()> {
        let s = &self.plan.expected;
        ensure!(
            s.operation != Operation::MissingIndex,
            "{}",
            Operation::MISSING_INDEX_REASON
        );
        ensure!(
            !s.repo.bare
                && match self.plan.action {
                    Action::Resolve(..) | Action::ResolveFile(..) => s.resolution_allowed(),
                    Action::Integrate(..) =>
                        s.operation == Operation::Idle || s.resolution_allowed(),
                    _ => s.operation == Operation::Idle,
                },
            "Finish the current Git operation before making changes."
        );
        ensure!(
            self.plan.issued.elapsed().as_secs() < 300,
            "Approval expired. Review again."
        );
        ensure!(
            !s.status.untracked_unknown || leaves_files_alone(&self.plan.action, s.operation),
            "{}",
            arbor_domain::Status::UNTRACKED_UNKNOWN
        );
        let now = self.current().await?;
        ensure!(
            now.operation != Operation::MissingIndex,
            "{}",
            Operation::MISSING_INDEX_REASON
        );
        // Resolving one file does not depend on edits elsewhere. It checks its
        // own attributes, and the exact bytes Git would stage, before saving.
        let resolving = match &self.plan.action {
            Action::Resolve(c, _) => Some(&c.change.path),
            Action::ResolveFile(c, _) => Some(&c.change.path),
            _ => None,
        };
        ensure!(
            resolving.is_some()
                || (now.features.conversion_rules == s.features.conversion_rules
                    && s.features.same_attributes(&now.features)),
            "Git file conversion rules changed. Refresh and review again."
        );
        // Committing uses only the index. An edit to another file, or a new
        // one, must not revoke the approval through its own attributes.
        let committing = matches!(
            self.plan.action,
            Action::CommitIndex { .. } | Action::Commit { .. }
        );
        ensure!(
            now.status.head == s.status.head
                && now.index == s.index
                && now.staged_paths == s.staged_paths
                && match resolving {
                    Some(path) =>
                        now.features.aliases.contains(path) == s.features.aliases.contains(path),
                    None if committing => {
                        now.features.staged(&now.status) == s.features.staged(&s.status)
                    }
                    None => now.features == s.features,
                }
                && now.operation == s.operation
                && now.sequence == s.sequence
                && now.rebase_stop == s.rebase_stop
                && now.refs == s.refs,
            "HEAD, references or index changed. Refresh and review again."
        );
        use arbor_app::operations::Integration;
        // Merge uses --no-ff. Skipping a paused step can also create a
        // commit as Git resumes the sequence. Abort must remain available.
        let can_commit = match &self.plan.action {
            Action::CommitIndex { .. }
            | Action::Commit { .. }
            | Action::Amend { .. }
            | Action::Rebase(_)
            | Action::Integrate(Integration::Apply(_) | Integration::Merge(_)) => true,
            Action::Integrate(Integration::Continue | Integration::Skip) => matches!(
                s.operation,
                Operation::Merge | Operation::CherryPick | Operation::Revert | Operation::Rebase
            ),
            _ => false,
        };
        if can_commit {
            ensure!(
                s.identity.is_some() && s.identity == now.identity,
                "The commit identity or signing settings changed or are unavailable. Check Git Settings and review again."
            );
        }
        if let Some(path) = resolving {
            let entries = |s: &Snapshot| -> Vec<_> {
                s.status
                    .changes
                    .iter()
                    .filter(|c| &c.path == path)
                    .cloned()
                    .collect()
            };
            ensure!(
                entries(&now) == entries(s),
                "This conflict changed. Reload it before saving."
            );
        } else if !committing {
            ensure!(
                now.status == s.status,
                "Working copy changed. Refresh and review again."
            );
        }
        Ok(())
    }
    async fn run(&self, args: &[impl AsRef<OsStr>], input: &[u8]) -> Result<Vec<u8>> {
        self.run_with(self.git, args, input).await
    }
    async fn run_with(
        &self,
        git: &Runner,
        args: &[impl AsRef<OsStr>],
        input: &[u8],
    ) -> Result<Vec<u8>> {
        verify(&self.plan.expected.repo)?;
        git.run(self.root(), args, input, &self.token, 2 * MIB, false)
            .await?
            .success()
    }
    /// Commits made on a detached HEAD belong to no branch. Leaving them would
    /// hide them from everything but the reflog.
    async fn keep_detached(&mut self) -> Result<String> {
        let Some(Head::Detached(tip)) = &self.plan.expected.status.head else {
            return Ok(String::new());
        };
        // Asking which refs contain it would walk the history once per ref.
        let own = self
            .read(&[
                "rev-list",
                "--max-count=1",
                tip.full(),
                "--not",
                "--branches",
                "--remotes",
                "--tags",
            ])
            .await;
        ensure!(!self.token.canceled(), "Canceled");
        if own.is_ok_and(|own| own.is_empty()) {
            return Ok(String::new());
        }
        self.protect_tip(tip).await?;
        Ok(format!(
            ". No branch holds {}, which you left. Find it in View → Recovery",
            tip.short()
        ))
    }
    /// Git reports a failing post-checkout hook like a failed switch, although
    /// the checkout is complete. Look at the result before reporting either.
    async fn switch(&self, args: &[&str], expected: &Head) -> Result<String> {
        verify(&self.plan.expected.repo)?;
        let output = self
            .git
            .run(self.root(), args, &[], &self.token, 2 * MIB, false)
            .await?;
        let unwritten = unwritten(&output.diagnostics);
        let problem = match output.success() {
            Err(error) if self.token.canceled() => return Err(error),
            result => result.err(),
        };
        let now = match self.current().await {
            Ok(now) => now,
            Err(error) => return Err(problem.unwrap_or(error)),
        };
        if now.status.head.as_ref() != Some(expected) || now.operation != Operation::Idle {
            return Err(problem.unwrap_or_else(|| anyhow::anyhow!("Switch could not be verified.")));
        }
        // Git moves HEAD and exits normally even if it could not replace a
        // file. The old contents would then look like edits to this branch.
        let left = now
            .status
            .changes
            .iter()
            .find(|c| c.code != b'?' && !c.submodule)
            .map(|c| c.path.display());
        if let Some(left) = left {
            ensure!(
                !unwritten && problem.is_none(),
                "Git switched to {}, but some files differ from that branch, such as {left}. They may still hold the previous version. Review them in Changes before you commit.",
                expected.label()
            );
            // Every file was written. A branch can store a file differently
            // from its own rules, and a hook can edit files.
            return Ok(format!(
                ". Git already lists changes there, such as {left}. Conversion rules or a hook can cause this."
            ));
        }
        Ok(problem.map_or_else(String::new, |_| HOOK_FAILED.to_owned()))
    }
    async fn clean_checkout(&self, repo: &Checkout) -> bool {
        !self.token.canceled()
            && self
                .git
                .snapshot(Arc::new(repo.clone()), &self.token)
                .await
                .is_ok_and(|now| now.operation == Operation::Idle && tracked_clean(&now))
    }
    /// Keep the approved text. Only `strip` and an edited message drop lines
    /// that start with a comment mark, and nobody edits this one again.
    async fn message_cleanup(&self) -> Result<&'static str> {
        let value = self
            .git
            .config(self.root(), "commit.cleanup", &self.token)
            .await?;
        Ok(match value.as_deref() {
            Some("verbatim") => "--cleanup=verbatim",
            _ => "--cleanup=whitespace",
        })
    }
    fn protect_file(&mut self, path: &RepoPath, mode: u32, data: &[u8]) -> Result<i64> {
        let proof = self
            .store
            .protect(
                &self.plan.expected.repo,
                Backup {
                    operation: self.id,
                    path,
                    mode,
                    data,
                },
            )
            .map_err(|error| {
                if data.len() > 32 * MIB {
                    return error;
                }
                anyhow::Error::new(arbor_app::operations::BackupStop {
                    repo: self.plan.expected.repo.clone(),
                    operation: self.id,
                    action: self.plan.action.title(),
                    path: path.clone(),
                    staged: matches!(self.plan.action, Action::Stage { .. } | Action::Batch(..)),
                    data: Arc::from(data),
                    reason: error.to_string(),
                })
            })?;
        let id = proof.id;
        self.backups.push(proof);
        Ok(id)
    }
    async fn verify_backups(&self, token: &Cancellation) -> Result<()> {
        use arbor_app::GitRead;
        let repo = &self.plan.expected.repo;
        if !self.protected_refs.is_empty() {
            let actual = self
                .git
                .recovery_refs(repo, token)
                .await
                .context("Cannot check the recovery refs. Inspect Recovery.")?;
            for (name, object) in &self.protected_refs {
                ensure!(
                    actual.get(name.as_bytes()).and_then(|item| item.direct()) == Some(object),
                    "The recovery ref changed or is missing. Check Recovery before continuing."
                );
            }
        }
        if !self.backups.is_empty() || !self.protected_refs.is_empty() {
            self.store
                .verify_backups(repo, self.id, &self.backups, &self.protected_refs)
                .context(
                    "Cannot verify the backup. Check Recovery and save your changes separately.",
                )?;
        }
        Ok(())
    }
    async fn ready(&mut self) -> Result<()> {
        self.ready_checked(|| Ok(())).await
    }
    /// Run the last disk check after observing Git and validating backups.
    /// A mismatch here is still a refusal, not a started mutation.
    async fn ready_checked(&mut self, check: impl FnOnce() -> Result<()>) -> Result<()> {
        self.validate().await?;
        self.verify_backups(&self.token).await?;
        check()?;
        self.mark_running()
    }
    fn mark_running(&mut self) -> Result<()> {
        self.store.phase(self.id, "Running", None, false)?;
        self.running = true;
        Ok(())
    }
    async fn apply(&mut self) -> Result<String> {
        self.validate().await?;
        let s = &self.plan.expected;
        let ambiguous = match &self.plan.action {
            Action::Resolve(c, _) => s.features.aliases.contains(&c.change.path),
            Action::ResolveFile(c, _) => s.features.aliases.contains(&c.change.path),
            Action::Discard(p) => {
                matches!(&p.comparison, Comparison::Change(c) if s.features.aliases.contains(&c.path))
            }
            Action::Stash(
                arbor_app::operations::StashAction::Save(_)
                | arbor_app::operations::StashAction::Apply(..),
            ) => !s.features.aliases.is_empty(),
            _ => false,
        };
        ensure!(!ambiguous, "{}", arbor_domain::Features::PATH_ALIAS);
        let head = s.status.head.as_ref().context("Missing HEAD")?;
        let tip = head.oid();
        self.store.phase(self.id, "Protecting", None, false)?;
        match &self.plan.action {
            Action::Reference(op) => self.reference(op).await,
            Action::Track {
                local,
                upstream,
                tip,
                checkout,
            } => self.track(local, upstream, tip, *checkout).await,
            Action::RestoreStash { operation, object } => {
                self.restore_stash(*operation, object).await
            }
            Action::RestoreTag(id, name) => self.restore_tag(*id, name).await,
            Action::Rebase(series) => self.rebase(series).await,
            Action::Restore(id) => self.restore(*id).await,
            Action::PreserveCommit(source, name) => self.preserve(source, name).await,
            Action::RemoveBackup(id) => self.remove(*id).await,
            Action::PublishTag(name, id, remote, url) => {
                self.publish_tag(name, id, remote, url).await
            }
            Action::Integrate(step) => self.integrate(step).await,
            Action::Transfer(plan) => {
                ensure!(
                    plan.kind != arbor_app::operations::Transfer::Replace,
                    "Separate approval required."
                );
                self.transfer(plan).await
            }
            Action::Replace {
                plan,
                review,
                personal_ref,
            } => {
                ensure!(
                    plan.kind == arbor_app::operations::Transfer::Replace
                        && *personal_ref == format!("refs/heads/{}", plan.target),
                    "The personal destination was not explicitly approved."
                );
                ensure!(
                    self.git.inspect_replace(s, plan, &self.token).await? == **review,
                    "Remote default or displaced commits changed. Inspect again."
                );
                self.transfer(plan).await
            }
            Action::ResolveFile(conflict, choice) => self.resolve_file(conflict, *choice).await,
            Action::Resolve(conflict, result) => self.resolve(conflict, result).await,
            Action::Tree(op) => self.tree_action(op).await,
            Action::Stash(op) => self.stash_action(op).await,
            Action::Stage { patch, selection } => {
                self.stage(std::slice::from_ref(patch), selection).await
            }
            Action::Batch(patches) => self.stage(patches, &[]).await,
            Action::Setting {
                global,
                key,
                before,
                value,
            } => self.setting(*global, key, before, value).await,
            Action::Discard(patch) => self.discard(patch).await,
            Action::CommitIndex { message }
            | Action::Commit { message, .. }
            | Action::Amend { message, .. } => {
                let amend = matches!(self.plan.action, Action::Amend { .. });
                ensure!(
                    !matches!(head, Head::Detached(_)),
                    "Create a branch before committing."
                );
                ensure!(
                    message
                        .lines()
                        .next()
                        .is_some_and(|line| !line.trim().is_empty())
                        && !message.contains('\0'),
                    "Enter a commit message."
                );
                ensure!(
                    amend || s.status.changes.iter().any(|c| c.side == Side::Staged),
                    "Stage changes before committing."
                );
                let staged = self
                    .git
                    .patch(&s.repo, Comparison::Staged, &self.token)
                    .await?;
                match &self.plan.action {
                    Action::CommitIndex { .. } => ensure!(
                        staged.limitation.is_none(),
                        "Some staged contents are unavailable. Open Review Staged and inspect the affected files before committing."
                    ),
                    Action::Commit { reviewed, .. } | Action::Amend { reviewed, .. } => ensure!(
                        reviewed.comparison == Comparison::Staged
                            && (!amend || reviewed.limitation.is_none())
                            && &staged == reviewed.as_ref(),
                        "The staged preview changed. Review the current index before committing."
                    ),
                    _ => unreachable!(),
                }
                if !amend {
                    let delta = self
                        .git
                        .run(
                            self.root(),
                            &[
                                "diff",
                                "--cached",
                                "--quiet",
                                "--exit-code",
                                "--no-ext-diff",
                                "--no-textconv",
                                "--ignore-submodules=none",
                                "--",
                            ],
                            &[],
                            &self.token,
                            1024,
                            true,
                        )
                        .await?;
                    ensure!(
                        delta.code == Some(1),
                        "No staged delta could be verified. Refresh and review again."
                    );
                }
                for key in ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"] {
                    self.read(&["var", key])
                        .await
                        .context("Set your Git user.name and user.email before committing.")?;
                }
                let identity = s.identity.as_ref().context("Missing commit identity.")?;
                let (parents, author) = if amend {
                    let old = tip.context("No commit to amend.")?;
                    self.unpublished(old).await?;
                    let original = self.commit_headers(old).await?;
                    self.protect_tip(old).await?;
                    (original.parents, original.author)
                } else {
                    (tip.cloned().into_iter().collect(), identity.author.clone())
                };
                let cleanup = self.message_cleanup().await?;
                let prepared = Box::pin(self.prepare_tree()).await?;
                self.token.report_phase("Rechecking the commit");
                self.ready_checked(|| prepared.check(&s.repo)).await?;
                let expected = Arc::new(commit::Expected {
                    tree: prepared.id,
                    parents,
                    author,
                });
                let mut args = vec!["commit", "--quiet", cleanup];
                if amend {
                    args.push("--amend");
                }
                if identity.signing_enabled() {
                    // An approved signature must not silently disappear if
                    // commit.gpgSign changes while Git is starting.
                    args.push("--gpg-sign");
                }
                args.extend(["-F", "-"]);
                self.token.report_phase("Running Git commit");
                // A nonzero exit (or Stop) can come after the ref update.
                // Keep the exact approval for independent reconciliation.
                self.pending_commit = Some(expected.clone());
                self.run(&args, message.as_bytes()).await.context(
                    "Git did not confirm the commit. Check hooks, signing and identity settings.",
                )?;
                self.token.report_phase("Verifying the commit");
                let now = self.current().await?;
                let Some(Head::Attached(branch, id)) = &now.status.head else {
                    bail!("HEAD is no longer attached")
                };
                self.compare_commit(&expected, branch, id, &self.token, true)
                    .await?;
                self.pending_commit = None;
                self.verified_head = now.status.head.clone();
                Ok(format!("Committed {} on {}", id.short(), head.label()))
            }
            Action::Branch {
                name,
                start,
                switch,
            } => {
                self.valid_name(name).await?;
                let start = start
                    .as_ref()
                    .or(tip)
                    .context("Make an initial commit before creating a branch.")?;
                self.read(&["cat-file", "-e", &format!("{}^{{commit}}", start.full())])
                    .await?;
                ensure!(
                    !s.refs
                        .iter()
                        .any(|r| r.name == format!("refs/heads/{name}").as_bytes()),
                    "That branch already exists."
                );
                self.ensure_own_spelling(&format!("refs/heads/{name}"))
                    .await?;
                if *switch {
                    ensure!(
                        s.status.clean(),
                        "Commit or stash changes before switching."
                    )
                }
                if *switch && let Some(tip) = tip {
                    self.git
                        .check_blobs(s, Some(tip), start, &self.token)
                        .await?;
                    self.keep_modules(start).await?;
                }
                let kept = if *switch && tip != Some(start) {
                    self.keep_detached().await?
                } else {
                    String::new()
                };
                self.ready().await?;
                let mut note = String::new();
                if *switch {
                    let expected = Head::Attached(name.as_bytes().to_vec(), start.clone());
                    note = self
                        .switch(
                            &[
                                "switch",
                                "--no-overwrite-ignore",
                                "--no-recurse-submodules",
                                "-c",
                                name,
                                start.full(),
                            ],
                            &expected,
                        )
                        .await?;
                } else {
                    self.run(&["branch", "--no-track", name, start.full()], &[])
                        .await?;
                }
                let now = self.current().await?;
                ensure!(
                    now.refs
                        .iter()
                        .any(|r| r.name == format!("refs/heads/{name}").as_bytes()
                            && r.tip == *start),
                    "Branch could not be verified."
                );
                if *switch {
                    ensure!(
                        now.status.head
                            == Some(Head::Attached(name.as_bytes().to_vec(), start.clone())),
                        "Switch could not be verified."
                    )
                } else {
                    ensure!(
                        now.status == s.status
                            && now.index == s.index
                            && now.features == s.features,
                        "Checkout changed during branch creation."
                    )
                }
                Ok(format!("Created {name} at {}{note}{kept}", start.short()))
            }
            Action::Switch { branch, tip } => {
                self.valid_name(branch).await?;
                ensure!(
                    s.status.clean(),
                    "Commit or stash changes before switching."
                );
                ensure!(
                    s.refs
                        .iter()
                        .any(|r| r.name == format!("refs/heads/{branch}").as_bytes()
                            && r.tip == *tip),
                    "Local branch changed."
                );
                let trees = self
                    .read(&["worktree", "list", "--porcelain", "-z"])
                    .await?;
                self.ensure_distinct(branch).await?;
                let full = format!("branch refs/heads/{branch}");
                let mut used = false;
                for row in trees.split(|b| *b == 0) {
                    used |= row == full.as_bytes()
                        || crate::aliases::same(row, full.as_bytes()) && self.folds_refs().await?;
                }
                ensure!(!used, "Branch is already checked out.");
                let current = head.oid();
                self.git.check_blobs(s, current, tip, &self.token).await?;
                self.keep_modules(tip).await?;
                let kept = self.keep_detached().await?;
                self.ready().await?;
                let expected = Head::Attached(branch.as_bytes().to_vec(), tip.clone());
                let note = self
                    .switch(
                        &[
                            "switch",
                            "--no-overwrite-ignore",
                            "--no-recurse-submodules",
                            "--no-guess",
                            branch,
                        ],
                        &expected,
                    )
                    .await?;
                ensure!(
                    self.current().await?.status.head
                        == Some(Head::Attached(branch.as_bytes().to_vec(), tip.clone())),
                    "Switch could not be verified."
                );
                Ok(format!("Switched to {branch}{note}{kept}"))
            }
            Action::Undo { operation } => {
                let Head::Attached(branch, id) = head else {
                    bail!("Undo requires a local branch.")
                };
                let log = self.store.activity(&s.repo)?;
                let entry = log
                    .iter()
                    .find(|r| r.id < self.id)
                    .context("No previous operation.")?;
                ensure!(
                    entry.id == *operation
                        && entry.title == "Commit"
                        && entry.phase == "Applied"
                        && entry.after.as_ref() == Some(id)
                        && entry.branch.as_ref() == Some(branch),
                    "Only the latest verified Arbor commit can be undone."
                );
                let parent = entry
                    .before
                    .as_ref()
                    .context("Initial commits cannot be undone.")?;
                ensure!(
                    s.status.changes.iter().all(|c| c.side == Side::Unstaged),
                    "Unstage changes first."
                );
                ensure!(
                    self.read(&["remote"]).await?.is_empty()
                        && s.status.upstream.is_none()
                        && !s.refs.iter().any(|r| r.name.starts_with(b"refs/remotes/")),
                    "Cannot verify publication. Create a recovery branch instead."
                );
                ensure!(
                    self.read(&["show", "-s", "--format=%P", id.full()])
                        .await?
                        .trim_ascii()
                        == parent.full().as_bytes(),
                    "Parent changed or is ambiguous."
                );
                self.check_publication(id).await?;
                let name = format!("refs/heads/{}", std::str::from_utf8(branch)?);
                self.protect_tip(id).await?;
                self.ready().await?;
                self.run(
                    &[
                        "update-ref",
                        "-m",
                        "Arbor undo",
                        &name,
                        parent.full(),
                        id.full(),
                    ],
                    &[],
                )
                .await?;
                let now = self.current().await?;
                ensure!(
                    now.status.head == Some(Head::Attached(branch.clone(), parent.clone()))
                        && s.index == now.index,
                    "Undo needs inspection."
                );
                Ok(format!("Undid {}. Changes are staged.", id.short()))
            }
        }
    }
    async fn valid_name(&self, name: &str) -> Result<()> {
        ensure!(
            !name.starts_with('-') && !name.is_empty() && !name.contains('\0'),
            "Invalid branch name."
        );
        let valid = self
            .read(&["check-ref-format", "--branch", name])
            .await
            .context("Invalid branch name.")?;
        ensure!(
            valid.strip_suffix(b"\n") == Some(name.as_bytes()),
            "Use a literal branch name."
        );
        Ok(())
    }
}
pub(super) fn restore_preview(
    s: &Snapshot,
    record: &arbor_app::operations::Archive,
) -> Option<(u32, Vec<u8>)> {
    let file = recovery::restore_target(s, record).ok()?;
    Some((file.mode, file.bytes))
}
mod commit;
mod files;
pub(crate) use files::entry_identity;
mod forecast;
mod integration;
mod inventory;
mod modules;
mod objects;
mod published;
mod rebase;
mod rebase_paths;
mod recovery;
mod references;
pub(crate) mod removal;
mod replay_check;
mod resolution;
mod settings;
mod stage;
mod stash_apply;
mod transport;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_new_selection_abandons_hashing_the_previous_file() {
        let f = arbor_fixtures::Fixture::mixed("sha1");
        let repo = crate::inspect(&f.root).unwrap();
        let path = RepoPath::new(b"README.md").unwrap();
        let token = Cancellation::default();
        let read = disk_scan_blocking(&repo, &path, &token).await.unwrap();
        assert_eq!(read, disk_info(&repo, &path).unwrap());
        token.cancel();
        assert!(disk_scan_blocking(&repo, &path, &token).await.is_err());
    }
}
