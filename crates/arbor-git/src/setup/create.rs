//! Prepare a repository without giving git-init an opportunity to reinitialize
//! a checkout that appeared after approval. Publish only the metadata.
use super::*;
use arbor_domain::FileIdentity;
use rustix::fs::{self as unix, AtFlags, Mode, OFlags};
use std::os::unix::fs::MetadataExt;

const DIR: OFlags = OFlags::DIRECTORY
    .union(OFlags::RDONLY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(super) fn directory(folder: &FileIdentity) -> Result<fs::File> {
    let file = fs::File::from(unix::open(&folder.canonical, DIR, Mode::empty())?);
    let m = file.metadata()?;
    ensure!(
        (m.dev(), m.ino()) == (folder.device, folder.inode),
        "The folder changed. Review the destination again."
    );
    Ok(file)
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
fn publish(stage: &fs::File, destination: &fs::File) -> Result<()> {
    unix::renameat_with(
        stage,
        ".git",
        destination,
        ".git",
        unix::RenameFlags::NOREPLACE,
    )
    .context("Cannot install Git metadata without replacing existing files.")?;
    Ok(())
}

#[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
fn publish(_: &fs::File, _: &fs::File) -> Result<()> {
    bail!("This platform cannot safely install Git metadata.")
}

impl Runner {
    async fn check_empty_repo(
        &self,
        repo: &Checkout,
        directory: &fs::File,
        branch: &str,
        cancel: &Cancellation,
    ) -> Result<()> {
        let branch_ref = format!("refs/heads/{branch}");
        let exists = self
            .setup_command(directory, &["show-ref", "--exists", &branch_ref], cancel)
            .await?;
        ensure!(
            exists.code == Some(2) && !crate::entry_present(&repo.git_dir.canonical.join("index"))?,
            "Expected an unborn branch and no index. Inspect the repository before continuing."
        );
        self.check_setup_branch(repo, directory, branch, cancel)
            .await
    }

    pub(super) async fn create_empty(
        &self,
        folder: &FileIdentity,
        review: &SetupReview,
        branch: &str,
        cancel: &Cancellation,
    ) -> Result<Checkout> {
        let dest = &folder.canonical;
        let parent = directory(folder)?;
        // Bind creation to the reviewed directory. An interrupted operation
        // may leave files here. Never recursively remove them by pathname.
        let stage = tempfile::Builder::new()
            .prefix(".arbor-init-")
            .rand_bytes(16)
            .disable_cleanup(true)
            .make_in(dest, |path| {
                let name = path.file_name().unwrap();
                unix::mkdirat(&parent, name, Mode::RWXU)?;
                Ok(fs::File::from(unix::openat(
                    &parent,
                    name,
                    DIR,
                    Mode::empty(),
                )?))
            })?;
        let name = stage
            .path()
            .file_name()
            .context("Missing temporary folder name.")?;
        let m = stage.as_file().metadata()?;
        let prepared = FileIdentity {
            canonical: stage.path().to_owned(),
            device: m.dev(),
            inode: m.ino(),
        };
        let result = async {
            ensure!(
                crate::identity(stage.path())? == prepared,
                "The preparation folder changed."
            );
            self.setup_command(stage.as_file(), &["init", "-b", branch, "--", "."], cancel)
                .await?
                .success()?;
            let repo = checkout_at(&prepared)?;
            self.check_empty_repo(&repo, stage.as_file(), branch, cancel)
                .await?;
            let now = location(dest, true)?;
            ensure!(
                now.existing.as_ref() == Some(folder) && now.parent == review.parent,
                "The destination changed during setup."
            );
            if !review.nonempty {
                for entry in dest.read_dir()? {
                    ensure!(
                        entry?.file_name() == name,
                        "Files appeared in the empty destination."
                    );
                }
            }
            for entry in stage.path().read_dir()? {
                ensure!(
                    entry?.file_name() == ".git",
                    "Unexpected working files during setup."
                );
            }
            crate::verify(&repo)?;
            ensure!(!cancel.canceled(), "Canceled");
            publish(stage.as_file(), &parent)?;
            parent.sync_all()?;
            Ok::<_, anyhow::Error>(repo.git_dir)
        }
        .await;
        // A replacement or non-empty directory belongs to the user now.
        if crate::identity(stage.path()).is_ok_and(|id| id == prepared) {
            let _ = unix::unlinkat(&parent, name, AtFlags::REMOVEDIR);
        }
        let old = result.map_err(|e| {
            anyhow::anyhow!(
                "{e} Inspect the destination and any remaining {} folder before retrying.",
                name.to_string_lossy()
            )
        })?;
        let repo = checkout_at(folder)?;
        ensure!(
            (repo.git_dir.device, repo.git_dir.inode) == (old.device, old.inode),
            "Git metadata changed during setup. Inspect the folder before opening."
        );
        self.check_empty_repo(&repo, &parent, branch, cancel)
            .await?;
        Ok(repo)
    }
}
