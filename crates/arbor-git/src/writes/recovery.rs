use super::*;
use arbor_app::operations::{Archive, UnrecordedRef};
use arbor_domain::conflict::Version;
use files::Regular;
impl Runner {
    pub(crate) async fn protection_subject(
        &self,
        repo: &Checkout,
        source: &UnrecordedRef,
        token: &Cancellation,
    ) -> Result<String> {
        verify(repo)?;
        ensure!(
            UnrecordedRef::recognized(&source.name),
            "Unrecognized recovery ref."
        );
        let format =
            "--format=%(refname)%00%(objectname)%00%(symref)%00%(objecttype)%00%(subject)%00";
        let row = self
            .read(
                &repo.root.canonical,
                &["--no-replace-objects", "for-each-ref", format, &source.name],
                token,
            )
            .await?;
        let expected = format!("{}\0{}\0\0commit\0", source.name, source.object.full());
        let subject = row
            .strip_prefix(expected.as_bytes())
            .and_then(|r| r.strip_suffix(b"\0\n"))
            .filter(|r| !r.contains(&0))
            .context(
                "This ref changed or does not point directly to a commit. Inspect it in Git.",
            )?;
        Ok(arbor_domain::display_bytes(subject))
    }
}
impl Transaction<'_> {
    pub(super) async fn preserve(&mut self, source: &UnrecordedRef, name: &str) -> Result<String> {
        let s = &self.plan.expected;
        let repo = &s.repo;
        self.valid_name(name).await?;
        let target = format!("refs/heads/{name}");
        self.ensure_free_ref(&target).await?;
        ensure!(
            !self.store.recorded_ref(repo, &source.name)?,
            "This ref is already recorded. Reopen Recovery."
        );
        ensure!(
            !self
                .git
                .branch_config(repo, name, false, &self.token)
                .await?
                .1,
            "This branch name has existing settings. Choose another name."
        );
        ensure!(
            !self
                .git
                .trees(repo, &self.token)
                .await?
                .iter()
                .any(|tree| tree.local_branch.as_deref() == Some(name.as_bytes())),
            "That branch name is in use by a worktree."
        );
        self.git
            .protection_subject(repo, source, &self.token)
            .await?;
        self.ready().await?;
        // The source is never adopted or mutated. Lock it together with
        // the create-only destination so a late move fails the transaction.
        let object = source.object.full();
        let transaction = format!(
            "verify {} {object}\ncreate {target} {object}\n",
            source.name
        );
        self.run(
            &["update-ref", "--no-deref", "--stdin"],
            transaction.as_bytes(),
        )
        .await?;
        let now = self.current().await?;
        self.git
            .protection_subject(repo, source, &self.token)
            .await?;
        let created = self
            .read(&[
                "for-each-ref",
                "--format=%(refname)%00%(objectname)%00%(symref)",
                &target,
            ])
            .await?;
        ensure!(
            created == format!("{target}\0{object}\0\n").as_bytes()
                && now.status == s.status
                && now.index == s.index
                && now.features == s.features
                && now.operation == s.operation
                && now
                    .refs
                    .iter()
                    .any(|r| r.name == target.as_bytes() && r.object == source.object),
            "Recovery branch or checkout changed. Inspect Activity and Git before retrying."
        );
        Ok(format!(
            "Created {name} at {}. The original ref remains unrecorded.",
            source.object.short()
        ))
    }

    async fn purge(&self, archive: &Archive) -> Result<()> {
        if let Some(id) = &archive.oid {
            let name = &archive.locator;
            let prefix = format!("refs/arbor/recovery/{}", archive.operation);
            ensure!(
                *name == prefix
                    || name
                        .strip_prefix(&(prefix + "-"))
                        .is_some_and(|s| s.parse::<u64>().is_ok()),
                "Unrecognized protection name."
            );
            // Git accepts a symbolic ref in a no-deref deletion if its
            // target happens to have the expected object. Check kind too.
            let record = self
                .read(&[
                    "for-each-ref",
                    "--format=%(refname)%00%(objectname)%00%(symref)",
                    name,
                ])
                .await?;
            ensure!(
                record == format!("{name}\0{}\0\n", id.full()).as_bytes(),
                "Recovery ref changed. Review the protection in Git before removing it."
            );
            self.run(&["update-ref", "--no-deref", "-d", name, id.full()], &[])
                .await?;
        }
        self.store.remove_copy(&self.plan.expected.repo, archive)
    }
    pub(super) async fn expire(&self) -> Result<()> {
        let repo = &self.plan.expected.repo;
        let entries = self.store.archives(repo)?;
        if entries.iter().any(|r| r.expired) && self.current().await?.operation == Operation::Idle {
            for row in entries.iter().filter(|e| e.expired) {
                self.purge(row).await?;
            }
        }
        Ok(())
    }
    pub(super) async fn remove(&mut self, id: i64) -> Result<String> {
        let record = self
            .store
            .archives(&self.plan.expected.repo)?
            .into_iter()
            .find(|e| e.id == id)
            .context("Protection is no longer available.")?;
        ensure!(
            record.access == arbor_app::operations::CopyAccess::Ordinary,
            "Cleanup was interrupted or the file is missing. Check Recovery before continuing."
        );
        self.ready().await?;
        self.purge(&record).await?;
        Ok("Removed selected protection".into())
    }
    pub(super) async fn restore(&mut self, id: i64) -> Result<String> {
        let s = &self.plan.expected;
        let record = self
            .store
            .archives(&s.repo)?
            .into_iter()
            .find(|e| e.id == id)
            .context("Backup unavailable.")?;
        let path = record.path.as_ref().context("Missing recovery path")?;
        let data = self.store.read_copy(&s.repo, id)?;
        let new = Version {
            mode: record.mode,
            bytes: &data,
        };
        restore_target(s, &record)?;
        self.ready().await?;
        let old = restore_target(s, &record)?;
        files::replace_checked(&s.repo, path, Some(old.version()), Some(new))?;
        self.verify_file_write(path, new).await?;
        Ok(format!(
            "Restored {}. Staged changes are unchanged.",
            path.display()
        ))
    }

    async fn verify_file_write(&self, path: &RepoPath, new: Version<'_>) -> Result<Regular> {
        let s = &self.plan.expected;
        let after = self.current().await?;
        let actual = Regular::read(&s.repo, path)?;
        ensure!(
            after.index == s.index
                && after.status.head == s.status.head
                && after.operation == Operation::Idle
                && actual.version() == new,
            "File, HEAD or index changed. Inspect the result before continuing."
        );
        Ok(actual)
    }
    pub(super) async fn discard(&mut self, patch: &Patch) -> Result<String> {
        let s = &self.plan.expected;
        let Comparison::Change(change) = &patch.comparison else {
            bail!("Choose a file.")
        };
        ensure!(
            change.side == Side::Unstaged
                && matches!(change.code, b'M' | b'D')
                && !change.submodule
                && change.original.is_none()
                && s.status.changes.contains(change),
            "Only tracked regular modifications or deletions can be discarded."
        );
        let path = &change.path;
        ensure!(
            !s.features.skipped.contains(path),
            "Include this skip-worktree path with Git before discarding."
        );
        let name = OsStr::from_bytes(path.bytes());
        self.check_filters(path).await?;
        let args: [&OsStr; 5] = [
            "ls-files".as_ref(),
            "--stage".as_ref(),
            "-z".as_ref(),
            "--".as_ref(),
            name,
        ];
        let raw = self.read(&args).await?;
        let fresh = self
            .git
            .patch(&s.repo, patch.comparison.clone(), &self.token)
            .await?;
        ensure!(
            fresh == *patch && fresh.disk.is_some() && fresh.limitation.is_none(),
            "Preview unavailable or changed. Reload before discarding."
        );

        let tab = raw
            .iter()
            .position(|b| *b == b'\t')
            .context("Malformed index record.")?;
        let mut fields = raw[..tab].split(|b| *b == b' ');
        let mode = match fields.next() {
            Some(b"100644") => 0o100644,
            Some(b"100755") => 0o100755,
            _ => bail!("Expected a regular index file."),
        };
        let id = Oid::parse(fields.next().unwrap_or_default()).context("Invalid index object.")?;
        ensure!(
            fields.next() == Some(b"0".as_slice())
                && fields.next().is_none()
                && raw[tab + 1..].strip_suffix(&[0]) == Some(path.bytes()),
            "Review a single tracked path."
        );
        let staged = self.read(&["cat-file", "blob", id.full()]).await?;
        let old = if change.code == b'D' {
            ensure!(
                patch.disk == Some([0; 32]),
                "A file appeared. Reload before restoring."
            );
            None
        } else {
            let existing = Regular::read(&s.repo, path)?;
            ensure!(
                Some(existing.digest()) == patch.disk,
                "Working file changed. Review again."
            );
            Some(existing)
        };
        let copy = old
            .as_ref()
            .map(|file| self.protect_file(path, file.mode, &file.bytes))
            .transpose()?;
        // Isolate Git's writes. It can never overwrite a newly saved file
        // while materializing the stage-zero blob. Filtered paths are refused.
        let scratch = tempfile::Builder::new()
            .prefix("arbor-discard-")
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir()?;
        let cmd: [&OsStr; 6] = [
            "--work-tree".as_ref(),
            scratch.path().as_os_str(),
            "restore".as_ref(),
            "--worktree".as_ref(),
            "--".as_ref(),
            name,
        ];
        self.run(&cmd, &[]).await?;
        let candidate = scratch.path().join(name);
        let meta = candidate.symlink_metadata()?;
        ensure!(
            meta.is_file()
                && meta.nlink() == 1
                && meta.len() == staged.len() as u64
                && fs::read(&candidate)? == staged,
            "Git produced different contents. The working file was left alone."
        );
        self.check_filters(path).await?;
        self.ready().await?;
        ensure!(
            Some(disk(&s.repo, path)?) == patch.disk,
            "Working file changed. Inspect the file before discarding."
        );
        if let Some(old) = &old {
            ensure!(
                old.restore_check(s.index) == Regular::read(&s.repo, path)?.restore_check(s.index),
                "Working file replaced. Inspect it before discarding."
            );
        }
        let new = Version {
            mode: Version::disk_mode(old.as_ref().map(|f| f.mode), mode),
            bytes: &staged,
        };
        files::replace_checked(&s.repo, path, old.as_ref().map(Regular::version), Some(new))?;
        let actual = self.verify_file_write(path, new).await?;
        if let Some(id) = copy {
            self.store
                .record_restore(id, &actual.restore_check(s.index))?;
        }
        Ok(format!(
            "Restored {} from the index. Staged changes are unchanged.",
            path.display()
        ))
    }
}

pub(in crate::writes) fn restore_target(s: &Snapshot, record: &Archive) -> Result<Regular> {
    verify(&s.repo)?;
    let path = record.path.as_ref().context("Missing recovery path")?;
    let stale = "The file or index changed since discard. Use Save Copy.";
    ensure!(
        record.label == "Discard changes"
            && s.operation == Operation::Idle
            && !record.expired
            && (record.mode & !0o777) == 0o100000
            && !s.features.aliases.contains(path)
            && !s.features.skipped.contains(path),
        "{stale}"
    );
    let current = Regular::read(&s.repo, path).context(stale)?;
    ensure!(
        record.expected.as_ref() == Some(&current.restore_check(s.index)),
        "{stale}"
    );
    Ok(current)
}
