//! Git records absolute paths early in clone. Keep the public name out
//! of Git's reach until the child has returned. Never replace anything at
//! that name, including an empty directory created by another process.
use super::*;
use arbor_domain::FileIdentity;
use rustix::fs::{self as unix, Mode, OFlags};
use std::os::unix::fs::MetadataExt;

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
pub(super) fn publish(
    source: &fs::File,
    name: &std::ffi::OsStr,
    parent: &fs::File,
    destination: &std::ffi::OsStr,
) -> Result<()> {
    unix::renameat_with(
        source,
        name,
        parent,
        destination,
        unix::RenameFlags::NOREPLACE,
    )
    .context("The location is occupied or unavailable.")?;
    parent.sync_all()?;
    Ok(())
}

#[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
pub(super) fn publish(
    _: &fs::File,
    _: &std::ffi::OsStr,
    _: &fs::File,
    _: &std::ffi::OsStr,
) -> Result<()> {
    bail!("This platform cannot safely publish a clone.")
}

pub(super) fn private_directory(
    parent: &fs::File,
    base: &Path,
    prefix: &str,
) -> Result<tempfile::NamedTempFile<fs::File>> {
    Ok(tempfile::Builder::new()
        .prefix(prefix)
        .rand_bytes(16)
        .disable_cleanup(true)
        .make_in(base, |path| {
            let name = path.file_name().unwrap();
            unix::mkdirat(parent, name, Mode::RWXU)?;
            Ok(fs::File::from(unix::openat(
                parent,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?))
        })?)
}

impl Runner {
    pub(super) async fn clone_into_new_folder(
        &self,
        review: &SetupReview,
        url: &str,
        branch: &str,
        cancel: &Cancellation,
        journal: Option<&mut SetupJournal>,
    ) -> Result<Checkout> {
        ensure!(
            review.existing.is_none(),
            "Choose a new folder for a clone."
        );
        let parent = create::directory(&review.parent)?;
        let base = &review.parent.canonical;
        let dest = &review.destination;
        let target = dest.file_name().context("Missing destination name")?;
        let stage = private_directory(&parent, base, ".arbor-clone-")?;
        let name = stage.path().file_name().context("Missing clone folder")?;
        let m = stage.as_file().metadata()?;
        let prepared = FileIdentity {
            canonical: stage.path().into(),
            device: m.dev(),
            inode: m.ino(),
        };
        let unchanged = || {
            crate::identity(base).is_ok_and(|id| id == review.parent)
                && crate::identity(stage.path()).is_ok_and(|id| id == prepared)
        };
        ensure!(
            unchanged(),
            "The clone folder changed. Check the destination."
        );
        let result = async {
            Self::bind_destination(journal, &prepared, cancel).await?;
            ensure!(
                unchanged() && !crate::entry_present(dest)?,
                "The destination changed. Review the folder."
            );
            self.run_clone(prepared.clone(), url, branch, cancel).await
        }
        .await;
        // An interrupted checkout can contain valuable files. Keep the entire
        // directory together even on failure, and never clean it recursively.
        ensure!(
            unchanged(),
            "The clone folder moved. Inspect the original parent and its hidden {} folder.",
            name.to_string_lossy()
        );
        publish(&parent, name, &parent, target).with_context(|| {
            format!(
                "Could not install the clone without replacing files. No checkout was attempted. Inspect {} in the original parent. Check both locations before retrying.",
                name.to_string_lossy()
            )
        })?;
        let folder = FileIdentity {
            canonical: dest.clone(),
            ..prepared
        };
        ensure!(
            crate::identity(dest)? == folder,
            "The clone folder changed. Check both locations."
        );
        let (before, head) = result?;
        let repo = checkout_at(&folder)?;
        ensure!(
            (before.git_dir.device, before.git_dir.inode)
                == (repo.git_dir.device, repo.git_dir.inode),
            "Git metadata changed. Inspect the checkout before opening."
        );
        // Read again under the final path, where includeIf rules may differ.
        let directory = create::directory(&folder)?;
        let checkout = async {
            self.check_clone(&repo, &directory, url, branch, cancel)
                .await?;
            self.checkout_clone(&repo, &directory, head.as_ref(), cancel)
                .await?;
            self.check_clone(&repo, &directory, url, branch, cancel)
                .await
        }
        .await;
        if let Err(error) = checkout {
            if cancel.canceled() {
                bail!(
                    "Canceled after transfer. The checkout may be incomplete. Inspect the folder before retrying."
                );
            }
            bail!(
                "The transfer completed, but checkout failed. {error} Keep the folder and inspect it before cloning again."
            );
        }
        Ok(repo)
    }
}
