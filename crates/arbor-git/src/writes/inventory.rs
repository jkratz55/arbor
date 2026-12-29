use super::*;
use crate::inspect;
use arbor_app::operations::{Stash, StashAction, StashSave, Tree, TreeAction};
use arbor_domain::display_bytes;
use std::path::PathBuf;

fn same_entry(left: &Stash, right: &Stash) -> bool {
    left.id == right.id
        && left.parents == right.parents
        && left.created == right.created
        && left.summary == right.summary
}
impl Runner {
    pub async fn stash_preview(
        &self,
        s: Arc<Snapshot>,
        message: String,
        untracked: bool,
        token: &Cancellation,
    ) -> Result<StashSave> {
        let token = token.clone();
        tokio::task::spawn_blocking(move || {
            use std::{collections::BTreeMap, fmt::Write};
            verify(&s.repo)?;
            ensure!(
                s.operation == Operation::Idle
                    && s.status.head.as_ref().and_then(Head::oid).is_some(),
                "Finish the current operation and make a first commit before stashing."
            );
            ensure!(
                !message.trim().is_empty() && !message.contains('\0') && message.len() <= 4096,
                "Enter a stash description of up to 4096 bytes."
            );
            if let Some(reason) = s.features.stash_save_limit() {
                bail!("{reason}");
            }
            let mut groups = BTreeMap::new();
            for change in &s.status.changes {
                ensure!(!token.canceled(), "Canceled");
                ensure!(!change.submodule, "Handle submodules separately.");
                // Git restores HEAD after saving. A replacement at the old
                // name can be ignored, excluded or grouped with a deletion.
                // Never let the reset overwrite it or add it to a stash.
                if change.side == Side::Staged {
                    let old = match change.code {
                        b'D' => Some(&change.path),
                        b'R' => change.original.as_ref(),
                        _ => None,
                    };
                    if let Some(old) = old {
                        ensure!(files::vacant(&s.repo, old).unwrap_or(false),
                            "Git would restore {} over a local path. Check for ignored or untracked files there and move them before stashing.", old.display());
                    }
                }
                if change.code == b'?' && !untracked {
                    continue;
                }
                let entry = groups.entry(&change.path).or_insert_with(Vec::new);
                entry.push(change);
            }
            ensure!(!groups.is_empty(), "No changes in this scope.");
            let mut hash = blake3::Hasher::new();
            let mut listing = String::new();
            let paths = groups.len();
            let mut copies = Vec::new();
            for (path, changes) in groups {
                ensure!(!token.canceled(), "Canceled");
                hash.update(&(path.bytes().len() as u64).to_le_bytes());
                hash.update(path.bytes());
                let (stamp, info) = disk_info(&s.repo, path)?;
                hash.update(&stamp);
                let protect = (s.features.autocrlf || s.features.converted.contains(path))
                    && matches!(info, Some(arbor_domain::patch::FileInfo::Worktree { link: false, .. }));
                if protect {
                    copies.push((path.clone(), stamp));
                }
                let scope = if changes[0].code == b'?' {
                    "Untracked"
                } else if changes.len() > 1 {
                    "Staged + edited"
                } else if changes[0].side == Side::Staged {
                    "Staged"
                } else {
                    "Unstaged"
                };
                let prior = changes
                    .iter()
                    .find_map(|c| c.original.as_ref())
                    .map(|p| format!("{} → ", p.display()))
                    .unwrap_or_default();
                let protection = if protect { "    ·    Recovery copy" } else { "" };
                writeln!(&mut listing, "{scope:<17} {prior}{}{protection}", path.display())?;
                ensure!(
                    listing.len() <= 2 * MIB,
                    "Too many paths for a safe preview. Reduce the number of changes first."
                );
            }
            verify(&s.repo)?;
            Ok(StashSave {
                message,
                untracked,
                paths,
                listing,
                copies,
                fingerprint: *hash.finalize().as_bytes(),
            })
        })
        .await?
    }

    pub async fn trees(&self, repo: &Checkout, token: &Cancellation) -> Result<Vec<Tree>> {
        verify(repo)?;
        let bytes = self
            .read(
                &repo.root.canonical,
                &["worktree", "list", "--porcelain", "-z"],
                token,
            )
            .await?;
        ensure!(bytes.ends_with(b"\0\0"), "Incomplete worktree list.");
        let mut result = Vec::new();
        let mut fields = bytes.split(|b| *b == 0);
        while let Some(row) = fields.next() {
            if row.is_empty() {
                continue;
            }
            let path = PathBuf::from(OsStr::from_bytes(
                row.strip_prefix(b"worktree ")
                    .context("Invalid worktree path")?,
            ));
            ensure!(path.is_absolute(), "Relative worktree path");
            let mut item = Tree {
                path,
                head: None,
                local_branch: None,
                branch: String::new(),
                locked: false,
                lock_reason: None,
                prunable: false,
                prune_reason: None,
                primary: result.is_empty(),
            };
            for field in fields.by_ref().take_while(|r| !r.is_empty()) {
                if let Some(id) = field.strip_prefix(b"HEAD ") {
                    item.head = Oid::parse(id)
                } else if let Some(name) = field.strip_prefix(b"branch refs/heads/") {
                    item.local_branch = Some(name.to_vec());
                    item.branch = display_bytes(name)
                } else if field == b"detached" || field == b"bare" {
                    item.branch = display_bytes(field)
                } else if field == b"locked" || field.starts_with(b"locked ") {
                    ensure!(!item.locked, "Duplicate worktree lock.");
                    item.locked = true;
                    item.lock_reason = field.strip_prefix(b"locked ").map(display_bytes);
                } else if field == b"prunable" || field.starts_with(b"prunable ") {
                    ensure!(!item.prunable, "Duplicate worktree removal hint.");
                    item.prunable = true;
                    item.prune_reason = field.strip_prefix(b"prunable ").map(display_bytes);
                } else {
                    bail!("Unknown worktree state")
                }
            }
            result.push(item)
        }
        // A worktree can spell its branch differently from the file that holds
        // it, on a disk that ignores letter case.
        let branches = self
            .read(
                &repo.root.canonical,
                &[
                    "for-each-ref",
                    "--format=%(refname:lstrip=2)%00%(objectname)",
                    "refs/heads/",
                ],
                token,
            )
            .await?;
        let branches: Vec<_> = branches
            .split(|b| *b == b'\n')
            .filter_map(|row| {
                let end = row.iter().position(|b| *b == 0)?;
                Some((&row[..end], &row[end + 1..]))
            })
            .collect();
        for item in &mut result {
            if let (Some(name), Some(tip)) = (&mut item.local_branch, &item.head) {
                crate::stored_spelling(name, tip, &branches);
                item.branch = display_bytes(name);
            }
        }
        Ok(result)
    }
    pub async fn stashes(&self, repo: &Checkout, token: &Cancellation) -> Result<Vec<Stash>> {
        verify(repo)?;
        let bytes = self
            .read(
                &repo.root.canonical,
                &["stash", "list", "-z", "--format=%H%x00%P%x00%gs%x00%ct"],
                token,
            )
            .await?;
        if bytes.is_empty() {
            return Ok(vec![]);
        }
        let fields = bytes
            .strip_suffix(&[0])
            .context("Incomplete stash list")?
            .split(|b| *b == 0)
            .collect::<Vec<_>>();
        ensure!(fields.len().is_multiple_of(4), "Invalid stash list");
        fields
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let parents = row[1]
                    .split(|b| *b == b' ')
                    .map(|oid| Oid::parse(oid).context("Invalid stash parent"))
                    .collect::<Result<Vec<_>>>()?;
                ensure!(
                    (2..=3).contains(&parents.len()),
                    "Unsupported stash parent count"
                );
                Ok(Stash {
                    created: std::str::from_utf8(row[3])?.parse()?,
                    index,
                    id: Oid::parse(row[0]).context("Invalid stash")?,
                    parents,
                    summary: display_bytes(row[2]),
                })
            })
            .collect()
    }
}
impl Transaction<'_> {
    pub(super) async fn protect_tip(&mut self, tip: &Oid) -> Result<()> {
        self.protect_ref(format!("refs/arbor/recovery/{}", self.id), tip)
            .await
    }
    pub(super) async fn protect_ref(&mut self, protection: String, tip: &Oid) -> Result<()> {
        self.protect_refs(vec![(protection, tip.clone())]).await
    }
    /// Create every ref in one step. Fails without any if one already exists.
    pub(super) async fn protect_refs(&mut self, refs: Vec<(String, Oid)>) -> Result<()> {
        if refs.is_empty() {
            return Ok(());
        }
        let mut input = Vec::new();
        for (name, tip) in &refs {
            input.extend_from_slice(format!("create {name}\0{}\0", tip.full()).as_bytes());
        }
        self.run(&["update-ref", "--no-deref", "-z", "--stdin"], &input)
            .await?;
        self.store.record_refs(self.id, &refs)?;
        self.protected_refs.extend(refs);
        Ok(())
    }
    pub(super) async fn tree_action(&mut self, op: &TreeAction) -> Result<String> {
        let s = &self.plan.expected;
        let repo = &s.repo;
        let list = self.git.trees(repo, &self.token).await?;
        match op {
            TreeAction::Create(path, name, id) | TreeAction::Attach(path, name, id) => {
                self.valid_name(name).await?;
                ensure!(
                    path.is_absolute()
                        && matches!(path.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound),
                    "Choose a new folder."
                );
                let parent = path
                    .parent()
                    .context("Missing worktree parent")?
                    .canonicalize()?;
                ensure!(
                    parent == path.parent().unwrap()
                        && parent.is_dir()
                        && list.iter().all(|item| !path.starts_with(&item.path))
                        && inspect(&parent).is_err(),
                    "Choose a location outside a repository, without symlinks."
                );
                let branch = format!("refs/heads/{name}");
                // A 40-digit ID can be an abbreviation in a SHA-256 repository.
                // Require the literal full ID of a commit before creating any refs.
                let commit = self
                    .read(&[
                        "--no-replace-objects",
                        "rev-parse",
                        "--verify",
                        "--end-of-options",
                        &format!("{}^{{commit}}", id.full()),
                    ])
                    .await
                    .context("Choose a commit available in this repository.")?;
                ensure!(
                    Oid::parse(commit.trim_ascii()).as_ref() == Some(id),
                    "Choose the complete commit ID. Tags and abbreviated IDs cannot be used."
                );
                self.git.check_blobs(s, None, id, &self.token).await?;
                let ran = if matches!(op, TreeAction::Attach(..)) {
                    ensure!(
                        s.refs
                            .iter()
                            .any(|r| r.name == branch.as_bytes() && r.tip == *id)
                            && !list
                                .iter()
                                .any(|tree| tree.local_branch.as_deref() == Some(name.as_bytes())),
                        "The selected branch changed or is already in use."
                    );
                    self.ensure_distinct(name).await?;
                    self.ready().await?;
                    let args: [&OsStr; 6] = [
                        "--no-replace-objects".as_ref(),
                        "worktree".as_ref(),
                        "add".as_ref(),
                        "--".as_ref(),
                        path.as_ref(),
                        name.as_ref(),
                    ];
                    self.run(&args, &[]).await
                } else {
                    ensure!(
                        !s.refs.iter().any(|r| r.name == branch.as_bytes()),
                        "Choose an unused branch name."
                    );
                    self.ensure_own_spelling(&branch).await?;
                    self.ready().await?;
                    let args: [&OsStr; 9] = [
                        "--no-replace-objects".as_ref(),
                        "worktree".as_ref(),
                        "add".as_ref(),
                        "--no-track".as_ref(),
                        "-b".as_ref(),
                        name.as_ref(),
                        "--".as_ref(),
                        path.as_ref(),
                        id.full().as_ref(),
                    ];
                    self.run(&args, &[]).await
                };
                // A failing post-checkout hook also makes Git report failure.
                let failed = ran.is_err();
                let new = match inspect(path) {
                    Ok(new) if !failed || self.clean_checkout(&new).await => new,
                    result => {
                        ran?;
                        result?
                    }
                };
                ensure!(
                    new.common == repo.common
                        && new.git_dir != repo.git_dir
                        && self
                            .git
                            .trees(repo, &self.token)
                            .await?
                            .iter()
                            .any(|t| t.path == *path
                                && t.local_branch.as_deref() == Some(name.as_bytes())
                                && t.head.as_ref() == Some(id)),
                    "Cannot verify new worktree."
                );
                Ok(format!(
                    "Added worktree for {name}{}",
                    if failed { HOOK_FAILED } else { "" }
                ))
            }
            TreeAction::Lock(item, lock) => {
                ensure!(
                    list.contains(item) && !item.primary && !item.prunable && item.locked != *lock,
                    "Worktree state changed."
                );
                self.ready().await?;
                ensure!(
                    self.git.trees(repo, &self.token).await?.contains(item),
                    "Worktree or lock reason changed. Refresh before continuing."
                );
                let verb = if *lock { "lock" } else { "unlock" };
                let args: [&OsStr; 4] = [
                    "worktree".as_ref(),
                    verb.as_ref(),
                    "--".as_ref(),
                    item.path.as_ref(),
                ];
                self.run(&args, &[]).await?;
                ensure!(
                    self.git
                        .trees(repo, &self.token)
                        .await?
                        .iter()
                        .any(|t| t.path == item.path && t.locked == *lock),
                    "Cannot verify worktree lock."
                );
                Ok(if *lock {
                    "Worktree locked"
                } else {
                    "Worktree unlocked"
                }
                .into())
            }
            TreeAction::Remove(item) => {
                ensure!(
                    list.contains(item)
                        && !item.primary
                        && !item.prunable
                        && !item.locked
                        && item.path != repo.root.canonical,
                    "Cannot remove a current, primary, locked, missing or changed worktree."
                );
                let other = inspect(&item.path)?;
                ensure!(
                    other.root.canonical == item.path
                        && other.common == repo.common
                        && other.git_dir != repo.git_dir
                        && self.store.trusted(&other)?,
                    "Open and persist trust for this worktree first."
                );
                let closed = self
                    .store
                    .checkout_lease(&other, arbor_app::store::CheckoutUse::Remove)?;
                verify(&other)?;
                let admin = removal::administration(
                    self.git,
                    &other,
                    item.local_branch
                        .as_deref()
                        .context("A branch is required.")?,
                    item.head.as_ref().context("Missing branch tip.")?,
                    &self.token,
                )
                .await
                .context(removal::PRIVATE)?;
                let sibling = self
                    .git
                    .snapshot(Arc::new(other.clone()), &self.token)
                    .await?;
                ensure!(
                    sibling.operation == Operation::Idle
                        && sibling.status.clean()
                        && matches!(&sibling.status.head,Some(Head::Attached(_,id)) if Some(id)==item.head.as_ref()),
                    "Worktree must be clean, idle and on the selected branch."
                );
                let Some(Head::Attached(branch, tip)) = &sibling.status.head else {
                    bail!("A branch is required.")
                };
                ensure!(
                    item.local_branch.as_ref() == Some(branch),
                    "The selected branch changed."
                );
                verify(&other)?;
                ensure!(
                    sibling.features.modules.is_empty(),
                    "A nested repository prevents removal. Inspect it separately."
                );
                let extra = self
                    .git
                    .read(
                        &item.path,
                        &[
                            "status",
                            "--porcelain=v2",
                            "--ignore-submodules=dirty",
                            "--ignored",
                            "--untracked-files=all",
                            "-z",
                        ],
                        &self.token,
                    )
                    .await?;
                let tracked = self
                    .git
                    .read(
                        &item.path,
                        &["ls-files", "--stage", "-v", "-z"],
                        &self.token,
                    )
                    .await?;
                ensure!(
                    extra.is_empty(),
                    "Ignored, untracked, nested or special files prevent removal."
                );
                self.validate().await?;
                ensure!(
                    self.store.trusted(&other)?
                        && self.git.trees(repo, &self.token).await?.contains(item)
                        && self
                            .git
                            .snapshot(Arc::new(other.clone()), &self.token)
                            .await?
                            == sibling,
                    "The selected worktree changed. Refresh and review before removal."
                );
                let stamps = self.exact_checkout(&other, tip, &tracked).await?;
                ensure!(
                    self.git.trees(repo, &self.token).await?.contains(item)
                        && self.store.trusted(&other)?,
                    "Worktree changed or busy. Refresh before removing it."
                );
                stamps.recheck(other.clone(), self.token.clone()).await?;
                admin
                    .recheck_at(other.clone(), self.token.clone(), true)
                    .await
                    .context(removal::PRIVATE)?;
                self.store.phase(self.id, "Running", None, false)?;
                self.running = true;
                let args: [&OsStr; 4] = [
                    "worktree".as_ref(),
                    "remove".as_ref(),
                    "--".as_ref(),
                    item.path.as_ref(),
                ];
                // A removal must also exclude attempts to reopen its target
                // if the owner exits before Git finishes.
                let remover = self.git.for_write(closed);
                self.run_with(&remover, &args, &[]).await?;
                ensure!(
                    matches!(item.path.symlink_metadata(), Err(e) if e.kind()==std::io::ErrorKind::NotFound)
                        && matches!(other.git_dir.canonical.symlink_metadata(), Err(e) if e.kind()==std::io::ErrorKind::NotFound)
                        && self.current().await?.refs.iter().any(|r| r
                            .name
                            .strip_prefix(b"refs/heads/")
                            == Some(branch.as_slice())
                            && &r.tip == tip)
                        && !self
                            .git
                            .trees(repo, &self.token)
                            .await?
                            .iter()
                            .any(|t| t.path == item.path),
                    "Worktree removal needs inspection."
                );
                Ok("Removed worktree. Its branch remains.".into())
            }
        }
    }
    async fn direct_stash_ref(&self) -> Result<()> {
        let result = self
            .git
            .run(
                self.root(),
                &["symbolic-ref", "-q", "refs/stash"],
                &[],
                &self.token,
                4096,
                true,
            )
            .await?;
        ensure!(
            result.code == Some(1),
            "The stash reference is indirect or unavailable. Inspect it with Git."
        );
        Ok(())
    }

    pub(super) async fn restore_stash(&mut self, operation: i64, object: &Oid) -> Result<String> {
        use arbor_app::GitRead;
        let s = &self.plan.expected;
        let repo = &s.repo;
        let protection = format!("refs/arbor/recovery/{operation}");
        ensure!(
            self.store
                .archives(repo)?
                .iter()
                .any(|a| a.operation == operation
                    && a.label == "Drop stash"
                    && a.locator == protection
                    && a.oid.as_ref() == Some(object)),
            "No matching stash protection in this checkout. Refresh Recovery."
        );
        ensure!(
            self.git
                .recovery_refs(repo, &self.token)
                .await?
                .get(protection.as_bytes())
                .and_then(|item| item.direct())
                == Some(object),
            "The protected stash has moved or expired. Inspect Recovery."
        );
        let shape = self
            .read(&[
                "--no-replace-objects",
                "show",
                "--no-patch",
                "--no-show-signature",
                "--format=%H %P",
                object.full(),
            ])
            .await?;
        let ids = shape.trim_ascii().split(|b| *b == b' ').collect::<Vec<_>>();
        ensure!(
            matches!(ids.len(), 3 | 4)
                && ids[0] == object.full().as_bytes()
                && ids.iter().all(|v| Oid::parse(v).is_some()),
            "Unsupported stash object."
        );
        self.direct_stash_ref().await?;
        let before = self.git.stashes(repo, &self.token).await?;
        ensure!(
            !before.iter().any(|s| &s.id == object),
            "This stash is already in the list. Open Stashes to inspect it."
        );
        let previous = before.first().map_or_else(
            || "0".repeat(object.full().len()),
            |s| s.id.full().to_owned(),
        );
        // Verify the protection and prepend only if the observed tip still
        // matches. Reuse the saved commit, including its index and third parent.
        let update = format!(
            "verify {protection} {}\nupdate refs/stash {} {previous}\n",
            object.full(),
            object.full()
        );
        self.ready().await?;
        self.direct_stash_ref().await?;
        ensure!(
            self.git.stashes(repo, &self.token).await? == before,
            "The stash list changed. Refresh before restoring."
        );
        self.run(
            &[
                "update-ref",
                "--no-deref",
                "--create-reflog",
                "-m",
                &format!("Recovered stash from Arbor operation #{operation}"),
                "--stdin",
            ],
            update.as_bytes(),
        )
        .await?;
        let after = self.git.stashes(repo, &self.token).await?;
        let now = self.current().await?;
        ensure!(
            after.len() == before.len() + 1
                && &after[0].id == object
                && after[1..]
                    .iter()
                    .zip(&before)
                    .all(|(a, b)| same_entry(a, b))
                && now.status.head == s.status.head
                && now.index == s.index
                && now.status.changes == s.status.changes
                && self
                    .git
                    .recovery_refs(repo, &self.token)
                    .await?
                    .get(protection.as_bytes())
                    .and_then(|item| item.direct())
                    == Some(object),
            "Inspect Stashes and Recovery before trying again. Restoration could not be verified."
        );
        Ok(format!(
            "Restored {} to Stashes. Working files were left in place.",
            object.short()
        ))
    }

    pub(super) async fn stash_action(&mut self, op: &StashAction) -> Result<String> {
        let s = &self.plan.expected;
        let repo = &s.repo;
        let list = self.git.stashes(repo, &self.token).await?;
        match op {
            StashAction::Save(preview) => {
                self.direct_stash_ref().await?;
                self.validate().await?;
                let latest = self
                    .git
                    .stash_preview(
                        s.clone(),
                        preview.message.clone(),
                        preview.untracked,
                        &self.token,
                    )
                    .await?;
                ensure!(
                    latest == *preview,
                    "Files changed since the stash preview. Review the changes again."
                );
                for (path, stamp) in &latest.copies {
                    let file = files::Regular::read(repo, path)
                        .with_context(|| format!("Cannot protect {} before Git converts it. Save a separate copy and check Recovery.", path.display()))?;
                    ensure!(
                        file.digest() == *stamp,
                        "File changed before backup. Preview the stash again."
                    );
                    self.protect_file(path, file.mode, &file.bytes)?;
                }
                use crate::observation::Observation;
                let observed = Observation::stash(self.git, s, &self.token)?;
                self.direct_stash_ref().await?;
                ensure!(
                    self.git.stashes(repo, &self.token).await? == list,
                    "The stash list changed. Review again."
                );
                self.validate().await?;
                self.verify_backups(&self.token).await?;
                let mut args = vec!["stash", "push", "-m", &preview.message];
                if preview.untracked {
                    args.push("--include-untracked")
                }
                // Recheck the actual files after the potentially slow copy,
                // reference and status checks. Status omits ignored paths.
                let current = self
                    .git
                    .stash_preview(
                        s.clone(),
                        preview.message.clone(),
                        preview.untracked,
                        &self.token,
                    )
                    .await?;
                ensure!(
                    current == latest,
                    "Files changed while preparing the stash. Review the changes again."
                );
                ensure!(
                    observed == Observation::stash(self.git, s, &self.token)?,
                    "Checkout changed while preparing the stash. Refresh and review again."
                );
                self.mark_running()?;
                self.run(&args, &[]).await?;
                let after = self.git.stashes(repo, &self.token).await?;
                let now = self.current().await?;
                ensure!(
                    after.len() == list.len() + 1
                        && after[1..].iter().zip(&list).all(|(a, b)| same_entry(a, b))
                        && after[0].parents.first() == s.status.head.as_ref().and_then(Head::oid)
                        && (after[0].parents.len() == 3) == preview.untracked
                        && now.status.head == s.status.head
                        && now.status.changes.iter().eq(s
                            .status
                            .changes
                            .iter()
                            .filter(|c| !preview.untracked && c.code == b'?')),
                    "Stash outcome needs inspection."
                );
                Ok(format!("Saved stash {}", after[0].id.short()))
            }
            StashAction::Apply(review, index) => {
                let item = &review.source;
                ensure!(
                    !*index || review.projected_index.is_some(),
                    "The saved index cannot be restored on this checkout."
                );
                ensure!(
                    self.git.stash_apply_review(s, item, &self.token).await? == **review,
                    "The stash forecast changed. Review again."
                );
                // The final stash lookup and filesystem checks can still
                // refuse safely. Mark the write only once both succeed.
                self.validate().await?;
                self.verify_backups(&self.token).await?;
                ensure!(
                    self.git
                        .stashes(repo, &self.token)
                        .await?
                        .iter()
                        .any(|v| v.id == item.id && v.parents == item.parents),
                    "The selected stash disappeared. Refresh Stashes."
                );
                super::stash_apply::check_destinations(repo, review, &self.token)?;
                self.mark_running()?;
                let mut args = super::forecast::ALGORITHM.to_vec();
                args.extend(["stash", "apply"]);
                if *index {
                    args.push("--index")
                }
                args.push(item.id.full());
                let result = self.run(&args, &[]).await;
                let after = self.current().await?;
                ensure!(
                    self.git
                        .stashes(repo, &self.token)
                        .await?
                        .iter()
                        .any(|v| v.id == item.id),
                    "Stash list changed during apply."
                );
                ensure!(
                    after.status.head == s.status.head,
                    "HEAD changed during stash application. Check Changes and Stashes."
                );
                if after.operation == Operation::Unmerged {
                    self.verified_pause = Some(Box::new(after));
                    return Ok(format!(
                        "Stash {} retained. Resolve conflicts in Changes.",
                        item.id.short()
                    ));
                }
                result?;
                ensure!(
                    after.operation == Operation::Idle,
                    "Check the current operation and the retained stash."
                );
                if *index {
                    let listing = self.read(&["ls-files", "--stage", "-z"]).await?;
                    ensure!(
                        Some(*blake3::hash(&listing).as_bytes()) == review.projected_index,
                        "The index differs from the stash preview. Inspect the staged changes and the retained stash."
                    );
                }
                self.verified_head = after.status.head;
                Ok(format!(
                    "Applied changes and kept stash {}",
                    item.id.short()
                ))
            }
            StashAction::Drop(item) => {
                self.direct_stash_ref().await?;
                ensure!(
                    list.get(item.index) == Some(item)
                        && list.iter().filter(|s| s.id == item.id).count() == 1,
                    "Stash moved or has duplicates. Refresh first."
                );
                self.protect_tip(&item.id).await?;
                self.ready().await?;
                self.direct_stash_ref().await?;
                ensure!(
                    self.git.stashes(repo, &self.token).await? == list,
                    "Stash list changed."
                );
                self.run(
                    &["stash", "drop", &format!("stash@{{{}}}", item.index)],
                    &[],
                )
                .await?;
                let after = self.git.stashes(repo, &self.token).await?;
                ensure!(
                    after.len() + 1 == list.len()
                        && after
                            .iter()
                            .zip(list.iter().filter(|s| s.index != item.index))
                            .all(|(a, b)| same_entry(a, b)),
                    "The stash list differs from the expected result. Inspect Stashes and Recovery."
                );
                Ok(format!(
                    "Removed stash {} with recovery ref",
                    item.id.short()
                ))
            }
        }
    }
}
