//! Materialize only at the public path so gitdir includes, filters and
//! checkout hooks see the approved repository. Never force a checkout.
use super::*;
use arbor_domain::Oid;
use rustix::fs::{self as unix, AtFlags};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};

impl Runner {
    pub(super) async fn clone_head(
        &self,
        root: &fs::File,
        cancel: &Cancellation,
    ) -> Result<Option<Oid>> {
        let out = self
            .setup_command(
                root,
                &["rev-parse", "--quiet", "--verify", "HEAD^{commit}"],
                cancel,
            )
            .await?;
        if out.code == Some(1) {
            let refs = self
                .setup_command(
                    root,
                    &["for-each-ref", "--count=1", "--format=%(objectname)"],
                    cancel,
                )
                .await?
                .success()?;
            ensure!(
                refs.is_empty(),
                "The remote did not select a usable default branch. Inspect the transferred history."
            );
            let sym = self
                .setup_command(
                    root,
                    &["symbolic-ref", "--quiet", "--no-recurse", "HEAD"],
                    cancel,
                )
                .await?
                .success()?;
            ensure!(
                sym.starts_with(b"refs/heads/"),
                "Cannot confirm the empty repository’s branch."
            );
            return Ok(None);
        }
        let bytes = out.success()?;
        Ok(Some(
            Oid::parse(bytes.trim_ascii_end()).context("Cannot verify the transferred commit.")?,
        ))
    }

    async fn checkout_root(
        &self,
        repo: &Checkout,
        root: &fs::File,
        head: Option<&Oid>,
        cancel: &Cancellation,
    ) -> Result<()> {
        crate::verify(repo)?;
        // Git discovery can ignore a core.worktree supplied by a conditional
        // global include even though config and child tools see its value.
        let setting = self
            .setup_command(
                root,
                &["config", "--path", "--get", "core.worktree"],
                cancel,
            )
            .await?;
        if setting.code != Some(1) {
            let value = setting.success()?;
            let path = value
                .strip_suffix(b"\n")
                .context("Invalid working folder preference.")?;
            let candidate = repo
                .git_dir
                .canonical
                .join(std::ffi::OsStr::from_bytes(path));
            ensure!(
                crate::identity(&candidate).is_ok_and(|id| id == repo.root),
                "Git specifies a different working folder. Check the Git configuration."
            );
        }
        let location = self
            .setup_command(root, &["rev-parse", "--show-toplevel"], cancel)
            .await?
            .success()?;
        ensure!(
            location.strip_suffix(b"\n") == Some(repo.root.canonical.as_os_str().as_bytes()),
            "Git selected a different working folder. Check the Git configuration."
        );
        ensure!(
            self.clone_head(root, cancel).await?.as_ref() == head,
            "The transferred commit changed. Inspect HEAD."
        );
        crate::verify(repo)
    }

    pub(super) async fn checkout_clone(
        &self,
        repo: &Checkout,
        root: &fs::File,
        head: Option<&Oid>,
        cancel: &Cancellation,
    ) -> Result<()> {
        self.checkout_root(repo, root, head, cancel).await?;
        for file in repo.root.canonical.read_dir()? {
            ensure!(
                file?.file_name() == ".git",
                "Files appeared in the destination. Inspect them before continuing."
            );
        }
        let git = &repo.git_dir.canonical;
        let fresh = || -> Result<()> {
            crate::verify(repo)?;
            ensure!(
                !crate::entry_present(&git.join("index"))?
                    && !crate::entry_present(&git.join("index.lock"))?,
                "Another process started updating the index. Inspect the checkout."
            );
            Ok(())
        };
        fresh()?;
        let Some(oid) = head else { return Ok(()) };
        cancel.report_phase("Checking out files");
        let metadata = create::directory(&repo.git_dir)?;
        let stage = clone::private_directory(&metadata, git, ".arbor-index-")?;
        let name = stage.path().file_name().context("Missing temporary name")?;
        let index = stage.path().join("index");
        let pinned = stage.as_file().metadata()?;
        let check_stage = || -> Result<()> {
            fresh()?;
            let actual = crate::identity(stage.path())?;
            ensure!(
                actual.canonical == stage.path()
                    && actual.device == pinned.dev()
                    && actual.inode == pinned.ino(),
                "The temporary index directory changed."
            );
            Ok(())
        };
        check_stage()?;
        let writer = self.for_staging_index(index.clone());
        writer
            .setup_command(root, &["read-tree", oid.full()], cancel)
            .await?
            .success()?;
        check_stage()?;
        // Ordinary checkout can overwrite a later file created during a
        // smudge filter. checkout-index without --force refuses that file.
        let out = writer
            .setup_command(root, &["checkout-index", "--all", "--index"], cancel)
            .await?;
        if out.code != Some(0)
            && out
                .diagnostics
                .windows(b"smudge filter".len())
                .any(|w| w == b"smudge filter")
        {
            bail!("Check the configured file filter and its installation.");
        }
        out.success().context(
            "Git could not write all files. Inspect existing files and configured filters.",
        )?;
        cancel.report_phase("Verifying checkout");
        check_stage()?;
        writer.compare_clone_index(root, oid, cancel).await?;
        self.checkout_root(repo, root, head, cancel).await?;
        check_stage()?;
        let ready = index.symlink_metadata()?;
        ensure!(
            ready.is_file() && ready.nlink() == 1 && !cancel.canceled(),
            "Cannot install the prepared index."
        );
        clone::publish(
            stage.as_file(),
            "index".as_ref(),
            &metadata,
            "index".as_ref(),
        )?;
        let _ = unix::unlinkat(&metadata, name, AtFlags::REMOVEDIR);
        let current = git.join("index").symlink_metadata()?;
        ensure!(
            (current.dev(), current.ino()) == (ready.dev(), ready.ino()),
            "The installed index changed."
        );
        // Staging-index commands suppress hooks. Run the usual clone events
        // once, against the installed index, using Git's own hook resolver.
        self.checkout_root(repo, root, head, cancel).await?;
        cancel.report_phase("Running checkout hooks");
        let zero = "0".repeat(oid.full().len());
        for args in [
            vec![
                "hook",
                "run",
                "--ignore-missing",
                "post-index-change",
                "--",
                "1",
                "0",
            ],
            vec![
                "hook",
                "run",
                "--ignore-missing",
                "post-checkout",
                "--",
                &zero,
                oid.full(),
                "1",
            ],
        ] {
            self.setup_command(root, &args, cancel).await?.success().with_context(|| {
                format!("Git created a local checkout and index but the {} hook failed. Inspect the files and hook.", args[3])
            })?;
            self.checkout_root(repo, root, head, cancel).await?;
            self.compare_clone_index(root, oid, cancel).await?;
        }
        Ok(())
    }

    async fn compare_clone_index(
        &self,
        root: &fs::File,
        oid: &Oid,
        cancel: &Cancellation,
    ) -> Result<()> {
        self.setup_command(
            root,
            &[
                "diff-index",
                "--cached",
                "--quiet",
                "--no-ext-diff",
                "--ignore-submodules=none",
                oid.full(),
                "--",
            ],
            cancel,
        )
        .await?
        .success()
        .context("Cannot confirm that the index matches the transferred commit.")?;
        Ok(())
    }
}
