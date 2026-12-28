use crate::{Checkout, Runner, inspect};
use anyhow::{Context, Result, bail, ensure};
use arbor_app::{Cancellation, SetupReview};
use std::{fs, path::Path};
mod checkout;
mod clone;
mod create;

struct SetupJournal {
    store: std::sync::Arc<dyn arbor_app::store::Store>,
    notice: arbor_app::store::SetupNotice,
}

/// Restrict the initial transport surface. Never include an unvalidated URL in errors.
pub(crate) fn endpoint(url: &str, isolated: bool) -> Result<()> {
    if isolated {
        ensure!(
            Path::new(url).is_absolute(),
            "Fixtures only accept absolute local paths"
        );
        return Ok(());
    }
    arbor_domain::endpoint::Address::parse(url).map_err(anyhow::Error::msg)?;
    Ok(())
}

fn location(dest: &Path, existing: bool) -> Result<SetupReview> {
    ensure!(dest.is_absolute(), "Choose an absolute path.");
    let parent = crate::identity(dest.parent().context("Choose a parent directory")?)?;
    for ancestor in parent.canonical.ancestors() {
        ensure!(
            !crate::entry_present(&ancestor.join(".git"))? && !crate::bare_metadata(ancestor)?,
            "Choose a location outside another repository."
        );
    }
    let destination = parent
        .canonical
        .join(dest.file_name().context("Missing folder name")?);
    let (folder, nonempty) = if existing {
        ensure!(
            destination.symlink_metadata()?.is_dir(),
            "Choose an existing folder without symbolic links."
        );
        let folder = crate::identity(&destination)?;
        ensure!(
            folder.canonical == destination
                && !crate::entry_present(&destination.join(".git"))?
                && !crate::bare_metadata(&destination)?,
            "This folder already contains Git metadata."
        );
        (
            Some(folder),
            destination.read_dir()?.next().transpose()?.is_some(),
        )
    } else {
        ensure!(
            matches!(destination.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound),
            "Choose a new folder name. Existing files cannot be replaced."
        );
        (None, false)
    };
    Ok(SetupReview {
        parent,
        existing: folder,
        destination,
        nonempty,
        source: None,
        initial_branch: None,
    })
}

impl Runner {
    /// Resolve Git preferences, URL rewrites and destination identity without
    /// contacting a server or writing to the selected folder.
    pub async fn review_setup(
        &self,
        dest: &Path,
        source: Option<&str>,
        existing: bool,
        cancel: &Cancellation,
    ) -> Result<SetupReview> {
        ensure!(
            !existing || source.is_none(),
            "Choose a new folder for a clone."
        );
        if let Some(url) = source {
            endpoint(url, self.isolated)?;
        }
        self.version(cancel).await?;
        let mut review = location(dest, existing)?;
        let base = Path::new("/");
        if let Some(url) = source {
            let effective = self
                .read(base, &["ls-remote", "--get-url", "--", url], cancel)
                .await?;
            ensure!(
                effective.strip_suffix(b"\n") == Some(url.as_bytes()),
                "Git would rewrite this URL. Use the effective endpoint directly."
            );
            review.source = Some(url.to_owned());
        } else {
            review.initial_branch = Some(
                self.config(base, "init.defaultBranch", cancel)
                    .await?
                    .unwrap_or_else(|| "main".into()),
            );
        }
        ensure!(!cancel.canceled(), "Canceled");
        Ok(review)
    }
    pub async fn setup(
        &self,
        dest: &Path,
        source: Option<&str>,
        branch: &str,
        existing: bool,
        cancel: &Cancellation,
    ) -> Result<Checkout> {
        let review = self.review_setup(dest, source, existing, cancel).await?;
        self.setup_reviewed(review, branch, cancel).await
    }
    pub async fn setup_reviewed(
        &self,
        review: SetupReview,
        branch: &str,
        cancel: &Cancellation,
    ) -> Result<Checkout> {
        self.setup_inner(review, branch, cancel, None).await
    }

    pub(super) async fn setup_inner(
        &self,
        review: SetupReview,
        branch: &str,
        cancel: &Cancellation,
        store: Option<std::sync::Arc<dyn arbor_app::store::Store>>,
    ) -> Result<Checkout> {
        let source = review.source.as_deref();
        let existing = review.existing.is_some();
        let base = Path::new("/");
        let branch = if branch.is_empty() {
            review.initial_branch.as_deref().unwrap_or_default()
        } else {
            branch
        };
        if !branch.is_empty() {
            arbor_domain::branch::validate(branch).map_err(anyhow::Error::msg)?;
            self.read(
                base,
                &["check-ref-format", &format!("refs/heads/{branch}")],
                cancel,
            )
            .await
            .context("Invalid branch name")?;
        }
        let fresh = self
            .review_setup(&review.destination, source, existing, cancel)
            .await?;
        ensure!(
            fresh == review,
            "The folder, its contents or Git preferences changed. Review the destination again."
        );
        ensure!(
            source.is_some() || !branch.is_empty(),
            "Choose an initial branch."
        );
        ensure!(!cancel.canceled(), "Canceled");
        let Some(store) = store else {
            return self.setup_destination(&review, branch, cancel, None).await;
        };
        let data = store.clone();
        let destination = review.destination.clone();
        let cloning = source.is_some();
        let (notice, lease) =
            tokio::task::spawn_blocking(move || data.begin_setup(destination, cloning)).await??;
        // The child inherits the destination lock. A crash while Git is live
        // must not turn a running clone into an actionable stale reminder.
        let mut journal = SetupJournal { store, notice };
        let result = self
            .for_write(lease)
            .setup_destination(&review, branch, cancel, Some(&mut journal))
            .await;
        match result {
            Ok(repo) => {
                tokio::task::spawn_blocking(move || journal.store.dismiss_setup(&journal.notice))
                    .await??;
                Ok(repo)
            }
            Err(error) => {
                bail!("{error}\n\nChoose File → Review Setup to check this folder later.")
            }
        }
    }

    async fn setup_destination(
        &self,
        review: &SetupReview,
        branch: &str,
        cancel: &Cancellation,
        journal: Option<&mut SetupJournal>,
    ) -> Result<Checkout> {
        let dest = review.destination.clone();
        let source = review.source.as_deref();
        let existing = review.existing.is_some();
        ensure!(!cancel.canceled(), "Canceled");
        // Waiting for a durable reminder may have allowed another change.
        let checked = location(&dest, existing)?;
        ensure!(
            checked.parent == review.parent
                && checked.existing == review.existing
                && checked.nonempty == review.nonempty,
            "The destination changed. Review it again."
        );
        if let Some(url) = source {
            return self
                .clone_into_new_folder(review, url, branch, cancel, journal)
                .await;
        }
        if !existing {
            use rustix::fs::{Mode, mkdirat};
            let directory = create::directory(&review.parent)?;
            mkdirat(
                &directory,
                dest.file_name().context("Missing destination name")?,
                Mode::RWXU,
            )?;
        }
        let folder = crate::identity(&dest)?;
        ensure!(
            folder.canonical == dest
                && review
                    .existing
                    .as_ref()
                    .is_none_or(|expected| expected == &folder)
                && crate::identity(&review.parent.canonical)? == review.parent,
            "The destination changed. Check the folder before continuing."
        );
        Self::bind_destination(journal, &folder, cancel).await?;
        self.create_empty(&folder, review, branch, cancel).await
    }

    async fn bind_destination(
        journal: Option<&mut SetupJournal>,
        folder: &arbor_domain::FileIdentity,
        cancel: &Cancellation,
    ) -> Result<()> {
        if let Some(journal) = journal {
            // Fail closed before starting Git, including on a full support volume.
            let data = journal.store.clone();
            let previous = journal.notice.clone();
            let target = folder.clone();
            journal.notice =
                tokio::task::spawn_blocking(move || data.bind_setup(&previous, &target)).await??;
            ensure!(!cancel.canceled(), "Canceled");
        }
        Ok(())
    }

    async fn run_clone(
        &self,
        folder: arbor_domain::FileIdentity,
        url: &str,
        branch: &str,
        cancel: &Cancellation,
    ) -> Result<(Checkout, Option<arbor_domain::Oid>)> {
        let dest = &folder.canonical;
        let mut args = vec![
            "clone",
            "--progress",
            "--no-recurse-submodules",
            "--no-checkout",
            // Later checks and Push expect this name, whatever the user's
            // clone.defaultRemoteName says.
            "--origin",
            "origin",
        ];
        if !branch.is_empty() {
            args.extend(["--branch", branch]);
        }
        // Start inside the pinned private folder. Git can resolve absolute
        // paths after launch, so the requested path stays out of the command.
        args.extend(["--", url, "."]);
        let directory = create::directory(&folder)?;
        let output = self.setup_command(&directory, &args, cancel).await;
        if let Err(e) = output.and_then(|out| out.success()) {
            let state = if dest.join(".git").exists() {
                "A repository is present. Inspect the checkout before retrying."
            } else {
                "Inspect the destination before retrying."
            };
            if cancel.canceled() {
                bail!("Canceled the clone. {state}")
            }
            bail!("{e}\n{state}")
        }
        cancel.report_phase("Checking transfer");
        let repo = checkout_at(&folder)?;
        self.check_clone(&repo, &directory, url, branch, cancel)
            .await?;
        let head = self.clone_head(&directory, cancel).await?;
        Ok((repo, head))
    }

    async fn check_clone(
        &self,
        repo: &Checkout,
        directory: &fs::File,
        url: &str,
        branch: &str,
        cancel: &Cancellation,
    ) -> Result<()> {
        let origin = self
            .setup_command(directory, &["remote", "get-url", "--all", "origin"], cancel)
            .await?
            .success()?;
        ensure!(
            origin.strip_suffix(b"\n") == Some(url.as_bytes()),
            "Clone finished with an unexpected origin. Inspect it before opening."
        );
        self.check_setup_branch(repo, directory, branch, cancel)
            .await
    }

    async fn check_setup_branch(
        &self,
        repo: &Checkout,
        directory: &fs::File,
        branch: &str,
        cancel: &Cancellation,
    ) -> Result<()> {
        if !branch.is_empty() {
            // A reftable checkout has a placeholder HEAD file. Ask Git for
            // the literal symbolic target, without following nested aliases.
            let head = self
                .setup_command(
                    directory,
                    &["symbolic-ref", "--quiet", "--no-recurse", "HEAD"],
                    cancel,
                )
                .await?
                .success()
                .context(
                    "Cannot verify the requested branch. Inspect the checkout before continuing.",
                )?;
            ensure!(
                head == format!("refs/heads/{branch}\n").as_bytes(),
                "The checkout is present but HEAD does not match the requested branch. Inspect it before continuing."
            );
        }
        crate::verify(repo)
    }
}

fn checkout_at(folder: &arbor_domain::FileIdentity) -> Result<Checkout> {
    let repo = inspect(&folder.canonical)?;
    ensure!(
        &repo.root == folder
            && !repo.bare
            && repo.git_dir.canonical == folder.canonical.join(".git")
            && repo.git_dir == repo.common,
        "Unexpected checkout location. Inspect the destination before continuing."
    );
    Ok(repo)
}

#[cfg(test)]
mod publication_tests;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_credentials_options_and_remote_helpers() {
        for url in [
            "-u",
            "ext::foo",
            "https://user:secret@host/path",
            "git@-o:repo",
            "file:///private",
            "ssh://git@host:bad/foo",
            "https://host/p?q=secret",
            "https://host/\n",
        ] {
            assert!(endpoint(url, false).is_err())
        }
        for url in [
            "https://host/user/project.git",
            "git@host:org/project.git",
            "ssh://git@host:2222/a.git",
        ] {
            endpoint(url, false).unwrap()
        }
    }
    #[tokio::test]
    async fn checkout_failure_preserves_the_clone_and_its_commit() {
        use std::os::unix::fs::PermissionsExt;
        for format in ["sha1", "sha256"] {
            let f = arbor_fixtures::Fixture::mixed(format);
            let template = f.home().join("template");
            fs::create_dir_all(template.join("hooks")).unwrap();
            let hook = template.join("hooks/post-checkout");
            fs::write(&hook, b"#!/bin/sh\necho private-hook-marker >&2\nexit 1\n").unwrap();
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
            f.git(&[
                "config",
                "--global",
                "init.templateDir",
                template.to_str().unwrap(),
            ]);
            let git = Runner::isolated(f.home()).unwrap();
            let token = Cancellation::default();
            let path = f.home().join("review");
            let error = git
                .setup(&path, Some(f.root.to_str().unwrap()), "main", false, &token)
                .await
                .unwrap_err()
                .to_string();
            assert_eq!(
                f.git(&["-C", path.to_str().unwrap(), "rev-parse", "HEAD"]),
                f.git(&["rev-parse", "main"])
            );
            assert_eq!(fs::read(path.join("README.md")).unwrap(), b"Atlas\n");
            assert!(!error.contains("private-hook-marker"));
            assert!(
                error.contains("local checkout and index") && error.contains("post-checkout hook"),
                "{error}"
            );
            assert!(
                git.setup(&path, Some(f.root.to_str().unwrap()), "main", false, &token)
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn failed_smudge_reports_completed_transfer_without_retrying_checkout() {
        let f = arbor_fixtures::Fixture::new("sha256");
        f.write(".gitattributes", "data filter=broken\n");
        f.write("data", "original\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "base"]);
        f.git(&[
            "config",
            "--global",
            "filter.broken.smudge",
            "echo private-filter-marker >&2; exit 1",
        ]);
        f.git(&["config", "--global", "filter.broken.required", "true"]);
        let git = Runner::isolated(f.home()).unwrap();
        let dest = f.home().join("incomplete");
        let error = git
            .setup(
                &dest,
                Some(f.root.to_str().unwrap()),
                "main",
                false,
                &Cancellation::default(),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("transfer completed")
                && error.contains("checkout failed")
                && error.contains("file filter"),
            "{error}"
        );
        assert!(!error.contains("private-filter-marker"));
        assert_eq!(
            f.git(&["-C", dest.to_str().unwrap(), "show", "HEAD:data"]),
            b"original\n"
        );
        assert!(!dest.join(".git/index").exists());
    }

    #[tokio::test]
    async fn setup_review_is_read_only_and_rechecks_resolved_parent_and_url() {
        use arbor_app::{Answer, GitRead, Query};
        let f = arbor_fixtures::Fixture::mixed("sha1");
        let git = Runner::isolated(f.home()).unwrap();
        let token = Cancellation::default();
        let parent = f.home().join("projects");
        fs::create_dir(&parent).unwrap();
        let alias = f.home().join("alias");
        std::os::unix::fs::symlink(&parent, &alias).unwrap();
        let review = || async {
            let answer = GitRead::read(
                &git,
                Query::ReviewSetup {
                    destination: alias.join("target"),
                    source: Some(f.root.to_str().unwrap().into()),
                    existing: false,
                },
                token.clone(),
            )
            .await
            .unwrap();
            let Answer::SetupReview(review) = answer else {
                panic!()
            };
            assert_eq!(
                review.destination,
                parent.canonicalize().unwrap().join("target")
            );
            assert!(!review.destination.exists());
            review
        };
        let first = review().await;
        let old = f.home().join("moved");
        fs::rename(&parent, &old).unwrap();
        fs::create_dir(&parent).unwrap();
        assert!(
            GitRead::read(&git, Query::Setup(first, "main".into()), token.clone())
                .await
                .is_err()
        );
        assert!(!parent.join("target").exists() && !old.join("target").exists());
        let second = review().await;
        let key = format!("url.{}.insteadOf", old.display());
        f.git(&["config", "--global", &key, f.root.to_str().unwrap()]);
        let err = git
            .setup_reviewed(second, "main", &token)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("rewrite"), "{err}");
        assert!(!parent.join("target").exists());
        f.git(&["config", "--global", "--unset", &key]);
        let third = review().await;
        fs::write(parent.join("target"), "external").unwrap();
        assert!(git.setup_reviewed(third, "main", &token).await.is_err());
        assert_eq!(fs::read(parent.join("target")).unwrap(), b"external");
    }

    #[tokio::test]
    async fn existing_folder_setup_rejects_new_files_replacement_and_branch_change() {
        let f = arbor_fixtures::Fixture::new("sha1");
        let git = Runner::isolated(f.home()).unwrap();
        let token = Cancellation::default();
        let dest = f.home().join("project");
        fs::create_dir(&dest).unwrap();
        let review = || git.review_setup(&dest, None, true, &token);
        let empty = review().await.unwrap();
        assert!(!empty.nonempty);
        fs::write(dest.join("file"), "one").unwrap();
        assert!(git.setup_reviewed(empty, "", &token).await.is_err());
        assert!(!dest.join(".git").exists());
        let nonempty = review().await.unwrap();
        assert!(nonempty.nonempty);
        fs::rename(&dest, f.home().join("backup")).unwrap();
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("file"), "two").unwrap();
        assert!(git.setup_reviewed(nonempty, "", &token).await.is_err());
        let initial = review().await.unwrap();
        f.git(&["config", "--global", "init.defaultBranch", "changed"]);
        assert!(git.setup_reviewed(initial, "", &token).await.is_err());
        assert!(!dest.join(".git").exists());
        let final_review = review().await.unwrap();
        assert_eq!(final_review.initial_branch.as_deref(), Some("changed"));
        git.setup_reviewed(final_review, "", &token).await.unwrap();
        assert_eq!(
            fs::read(dest.join(".git/HEAD")).unwrap(),
            b"ref: refs/heads/changed\n"
        );
        assert_eq!(fs::read(dest.join("file")).unwrap(), b"two");
        assert_eq!(f.git(&["-C", dest.to_str().unwrap(), "ls-files"]), b"");
    }

    #[tokio::test]
    async fn setup_preserves_approved_names_and_checks_defaults_without_writing_on_rejection() {
        use arbor_domain::{Head, branch::validate};
        let token = Cancellation::default();
        for format in ["sha1", "sha256"] {
            let f = arbor_fixtures::Fixture::new(format);
            let git = Runner::isolated(f.home()).unwrap();
            f.git(&["config", "--global", "init.defaultBranch", "trunk"]);
            f.git(&["config", "--global", "init.defaultObjectFormat", format]);
            let fresh = f.home().join("New Atlas");
            let review = git.review_setup(&fresh, None, false, &token).await.unwrap();
            assert_eq!(review.initial_branch.as_deref(), Some("trunk"));
            let name = "release/試験-🚀";
            for sample in [
                "@",
                "feature/fix./topic",
                "feat/test--branch",
                "topic/-draft",
                name,
                "foo.lock",
                "dev/.base",
                "a//b",
                "a@{1}",
                "test:topic",
                "a/b.",
                "a b",
                "a..b",
            ] {
                let checked = f
                    .command()
                    .args(["check-ref-format", &format!("refs/heads/{sample}")])
                    .output()
                    .unwrap();
                assert_eq!(
                    validate(sample).is_ok(),
                    checked.status.success(),
                    "{sample}"
                );
            }
            for invalid in [
                "HEAD",
                "-bad",
                "feature/retry cap",
                "topic\nbad",
                "test.lock",
                "a\0b",
            ] {
                assert!(
                    git.setup(&fresh, None, invalid, false, &token)
                        .await
                        .is_err()
                );
                assert!(!fresh.exists());
            }
            let created = git.setup_reviewed(review, name, &token).await.unwrap();
            let symbolic = format!("ref: refs/heads/{name}\n");
            assert_eq!(
                fs::read(created.git_dir.canonical.join("HEAD")).unwrap(),
                symbolic.as_bytes()
            );
            assert_eq!(
                git.status(&created, &token).await.unwrap().0.head,
                Some(Head::Unborn(name.as_bytes().to_vec()))
            );
            f.write("file", "source\n");
            f.git(&["add", "file"]);
            f.git(&["commit", "-m", "Base"]);
            f.git(&["branch", name]);
            for (folder, requested, expected) in [("Default", "", "main"), ("Named", name, name)] {
                let dest = f.home().join(folder);
                let review = git
                    .review_setup(&dest, Some(f.root.to_str().unwrap()), false, &token)
                    .await
                    .unwrap();
                let repo = git.setup_reviewed(review, requested, &token).await.unwrap();
                assert_eq!(
                    fs::read(repo.git_dir.canonical.join("HEAD")).unwrap(),
                    format!("ref: refs/heads/{expected}\n").as_bytes()
                );
                assert_eq!(fs::read(dest.join("file")).unwrap(), b"source\n");
            }
        }
    }

    #[tokio::test]
    async fn setup_fresh_and_clone() {
        let f = arbor_fixtures::Fixture::mixed("sha1");
        let git = Runner::isolated(f.home()).unwrap();
        let cancel = Cancellation::default();
        let fresh = f.home().join("brand new");
        git.setup(&fresh, None, "", false, &cancel).await.unwrap();
        assert!(git.setup(&fresh, None, "", false, &cancel).await.is_err());
        assert!(
            git.setup(&f.root.join("nested"), None, "", false, &cancel)
                .await
                .is_err()
        );
        let existing = f.home().join("my project");
        fs::create_dir(&existing).unwrap();
        fs::write(existing.join("notes"), "private").unwrap();
        assert!(
            git.setup(&existing, None, "..", true, &cancel)
                .await
                .is_err()
        );
        let created = git
            .setup(&existing, None, "trunk", true, &cancel)
            .await
            .unwrap();
        assert!(
            git.setup(&existing, None, "main", true, &cancel)
                .await
                .is_err()
        );
        let (status, ..) = git.status(&created, &cancel).await.unwrap();
        assert_eq!(
            status.head,
            Some(arbor_domain::Head::Unborn(b"trunk".to_vec()))
        );
        assert_eq!(status.changes.len(), 1);
        assert_eq!(status.changes[0].code, b'?');
        assert_eq!(fs::read(existing.join("notes")).unwrap(), b"private");
        let cloned = git
            .setup(
                &f.home().join("copy"),
                Some(f.root.to_str().unwrap()),
                "main",
                false,
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(
            fs::read(cloned.root.canonical.join("README.md")).unwrap(),
            b"Atlas\n"
        );
    }
}
