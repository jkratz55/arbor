//! Stop only the Git child owned by this test, at an observed boundary.
//! Keep Arbor itself alive to exercise reconciliation and the durable journal.
use super::*;
use arbor_app::operations::{Action, CommitMismatch, GitWrite, Journal, Plan};
use arbor_domain::{Side, patch::Comparison};
use arbor_fixtures::Fixture;
use arbor_store::Database;
use std::{fs, os::unix::fs::PermissionsExt};

tokio::task_local! {
    static STOP: (&'static str, PathBuf);
}

pub(super) fn hold_index() -> bool {
    STOP.try_with(|(verb, marker)| {
        if *verb != "update-index" {
            return false;
        }
        fs::write(marker, []).unwrap();
        true
    })
    .unwrap_or(false)
}

pub(super) async fn stop_at_marker(child: &mut tokio::process::Child, verb: Option<&str>) {
    let Ok((target, marker)) = STOP.try_with(Clone::clone) else {
        return;
    };
    if verb != Some(target) {
        return;
    }
    for _ in 0..800 {
        if marker.exists() {
            child.kill().await.unwrap();
            fs::write(marker.with_extension("stopped"), []).unwrap();
            return;
        }
        if child.try_wait().unwrap().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("Git exited early or failed to reach {target} marker");
}

fn install_pause(f: &Fixture) {
    let hook = ".git/hooks/post-commit";
    f.write(
        hook,
        r#"#!/bin/sh
echo invoked >> "$HOME/invocations"
echo private-hook-output >&2
: > "$HOME/published"
i=0
while [ "$i" -lt 500 ] && [ ! -f "$HOME/published.stopped" ]; do
    i=$((i+1))
    sleep 0.02
done
"#,
    );
    fs::set_permissions(f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
}

async fn late_stop(extra: bool, cancel: bool) {
    for format in ["sha1", "sha256"] {
        let f = Fixture::mixed(format);
        let home = f.home();
        let repo = Arc::new(crate::inspect(&f.root).unwrap());
        let db = Arc::new(Database::open(&home.join("store")).unwrap());
        let git = Runner::isolated(home).unwrap();
        let token = Cancellation::default();
        let parent = f.git(&["rev-parse", "HEAD"]);
        let tree = f.git(&["write-tree"]);
        let disk = fs::read(f.root.join("src/http/retry.rs")).unwrap();
        if extra {
            let hook = ".git/hooks/pre-commit";
            f.write(hook, "#!/bin/sh\nexec git add -- README.md\n");
            fs::set_permissions(f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
        }
        install_pause(&f);
        let state = Arc::new(git.snapshot(repo.clone(), &token).await.unwrap());
        let plan = Plan::new(
            state,
            Action::CommitIndex {
                message: "Publish exactly once".into(),
            },
        );
        let stop = plan.cancel.clone();
        let operation = git.execute(plan, db.clone());
        let marker = home.join("published");
        let result = if cancel {
            let interrupt = async {
                for _ in 0..800 {
                    if marker.is_file() {
                        stop.cancel();
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                panic!("post-commit hook did not run");
            };
            tokio::join!(operation, interrupt).0
        } else {
            let result = STOP.scope(("commit", marker.clone()), operation).await;
            assert!(marker.with_extension("stopped").is_file());
            result
        };
        drop(db);
        let id = f.git(&["rev-parse", "HEAD"]);
        assert_ne!(id, parent);
        assert_eq!(parent, f.git(&["rev-parse", "HEAD^"]));
        assert_eq!(extra, tree != f.git(&["rev-parse", "HEAD^{tree}"]));
        assert_eq!(f.git(&["write-tree"]), f.git(&["rev-parse", "HEAD^{tree}"]));
        assert_eq!(disk, fs::read(f.root.join("src/http/retry.rs")).unwrap());
        for _ in 0..2 {
            let db = Database::open(&home.join("store")).unwrap();
            let entries = db.activity(&repo).unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(
                entries[0].phase,
                if cancel { "Interrupted" } else { "Uncertain" }
            );
            assert_eq!(
                entries[0].after.as_ref().unwrap().full().as_bytes(),
                id.trim_ascii()
            );
            assert_eq!(fs::read(home.join("invocations")).unwrap(), b"invoked\n");
        }
        if extra {
            let error = result.unwrap_err();
            let changed = error
                .downcast_ref::<CommitMismatch>()
                .unwrap_or_else(|| panic!("Missing actual diff after HEAD changed: {error}"));
            assert!(
                !changed.confirmed_exit
                    && changed.different_tree
                    && changed.patch.text().contains("+Atlas draft")
            );
            assert_eq!(changed.observed.full().as_bytes(), id.trim_ascii());
            assert_eq!(changed.approved_tree.full().as_bytes(), tree.trim_ascii());
            assert!(!error.to_string().contains("private-hook-output"));
        } else {
            let receipt =
                result.unwrap_or_else(|error| panic!("HEAD advanced but received: {error}"));
            assert!(!receipt.verified && !receipt.paused && receipt.committed.is_none());
            assert_eq!(
                receipt.observed_head.unwrap().full().as_bytes(),
                id.trim_ascii()
            );
            assert!(
                receipt.summary.contains("HEAD changed")
                    && !receipt.summary.contains("private-hook-output"),
                "{}",
                receipt.summary
            );
        }
    }
}

#[tokio::test]
async fn killed_git_after_commit_shows_observed_head() {
    late_stop(false, false).await
}
#[tokio::test]
async fn killed_git_after_hook_changes_tree_shows_difference() {
    late_stop(true, false).await
}
#[tokio::test]
async fn canceled_after_commit_checks_both_trees() {
    late_stop(false, true).await;
    late_stop(true, true).await;
}

#[tokio::test]
async fn killed_initial_commit_and_amend_retain_observation_and_protection() {
    use arbor_app::{
        message::{Request, Target},
        store::Store,
    };
    for format in ["sha1", "sha256"] {
        for amend in [false, true] {
            let f = if amend {
                let f = Fixture::mixed(format);
                f.git(&[
                    "commit",
                    "-m",
                    "Original",
                    "--author=Casey Park <casey@example.invalid>",
                ]);
                f
            } else {
                let f = Fixture::new(format);
                f.write("README", "first version");
                f.git(&["add", "README"]);
                f
            };
            let store = f.home().join("store");
            let db = Arc::new(Database::open(&store).unwrap());
            let repo = Arc::new(crate::inspect(&f.root).unwrap());
            let git = Runner::isolated(f.home()).unwrap();
            let token = Cancellation::default();
            let tree = f.git(&["write-tree"]);
            let parent = amend.then(|| f.git(&["rev-parse", "HEAD^"]));
            install_pause(&f);
            let state = Arc::new(git.snapshot(repo.clone(), &token).await.unwrap());
            let reviewed = Arc::new(git.patch(&repo, Comparison::Staged, &token).await.unwrap());
            let message = "Keep the approved message".to_owned();
            let mut plan = Plan::new(
                state.clone(),
                if amend {
                    Action::Amend {
                        message: message.clone(),
                        reviewed,
                    }
                } else {
                    Action::Commit {
                        message: message.clone(),
                        reviewed,
                    }
                },
            );
            if amend {
                let target = Target::new(&state, None).unwrap();
                let mut record = db.message(&repo, Request::Load(target)).unwrap();
                record.message = message;
                plan.reviewed_message =
                    Some(Box::new(db.message(&repo, Request::Save(record)).unwrap()));
            }
            let submitted = plan.reviewed_message.clone();
            let receipt = STOP
                .scope(
                    ("commit", f.home().join("published")),
                    git.execute(plan, db.clone()),
                )
                .await
                .unwrap();
            assert!(f.home().join("published.stopped").exists());
            assert!(!receipt.verified && !receipt.paused && receipt.committed.is_none());
            assert!(
                receipt.summary.contains("matches the staged files"),
                "{}",
                receipt.summary
            );
            let observed = f.git(&["rev-parse", "HEAD"]);
            assert_eq!(
                receipt.observed_head.unwrap().full().as_bytes(),
                observed.trim_ascii()
            );
            assert_eq!(tree, f.git(&["rev-parse", "HEAD^{tree}"]));
            assert_eq!(
                parent.unwrap_or_default().trim_ascii(),
                f.git(&["show", "-s", "--format=%P"]).trim_ascii()
            );
            assert_eq!(
                f.git(&["show", "-s", "--format=%s"]),
                b"Keep the approved message
"
            );
            drop(db);
            let reopened = Database::open(&store).unwrap();
            let entries = reopened.activity(&repo).unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].phase, "Uncertain");
            if let Some(record) = submitted {
                let target = Target::new(&state, None).unwrap();
                let recovery = format!("refs/arbor/recovery/{}", receipt.id);
                assert_eq!(
                    target.tip.full().as_bytes(),
                    f.git(&["rev-parse", &recovery]).trim_ascii()
                );
                assert_eq!(
                    f.git(&["show", "-s", "--format=%an"]),
                    b"Casey Park
"
                );
                assert_eq!(
                    reopened.message(&repo, Request::Load(target)).unwrap(),
                    *record
                );
            } else {
                assert!(entries[0].before.is_none());
            }
        }
    }
}

#[tokio::test]
async fn killed_update_index_keeps_old_index_and_git_lock() {
    for format in ["sha1", "sha256"] {
        let f = Fixture::mixed(format);
        let repo = Arc::new(crate::inspect(&f.root).unwrap());
        let db = Arc::new(Database::open(&f.home().join("store")).unwrap());
        let git = Runner::isolated(f.home()).unwrap();
        let token = Cancellation::default();
        let before = Arc::new(git.snapshot(repo.clone(), &token).await.unwrap());
        let row = before
            .status
            .changes
            .iter()
            .find(|c| c.side == Side::Unstaged && c.path.bytes() == b"README.md")
            .unwrap();
        let patch = git
            .patch(&repo, Comparison::Change(row.clone()), &token)
            .await
            .unwrap();
        let disk = fs::read(f.root.join("README.md")).unwrap();
        let original = f.git(&["ls-files", "-v", "--stage", "-z"]);
        let marker = f.home().join("held");
        let lock = repo.git_dir.canonical.join("index.lock");
        let plan = Plan::new(
            before,
            Action::Stage {
                patch: Arc::new(patch),
                selection: vec![],
            },
        );
        let result = STOP
            .scope(
                ("update-index", marker.clone()),
                git.execute(plan, db.clone()),
            )
            .await;
        assert!(marker.with_extension("stopped").is_file(), "{result:?}");
        assert!(result.is_err());
        drop(db);
        let old_lock = crate::observation::stamp(&lock).unwrap();
        let held = fs::symlink_metadata(&lock).unwrap();
        assert!(held.is_file());
        for _ in 0..2 {
            let db = Database::open(&f.home().join("store")).unwrap();
            let entries = db.activity(&repo).unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].phase, "Uncertain");
            assert!(entries[0].after.is_none());
            assert!(
                git.snapshot(repo.clone(), &token)
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("index.lock")
            );
            assert_eq!(fs::read(f.root.join("README.md")).unwrap(), disk);
            assert_eq!(f.git(&["ls-files", "-v", "--stage", "-z"]), original);
            assert!(crate::observation::stamp(&lock).unwrap() == old_lock);
        }
        // The test owner knows that the process has been reaped. Arbor
        // never owns this Git lock and must leave it exactly where it is.
        fs::rename(lock, f.home().join("retained-lock")).unwrap();
        let state = git.snapshot(repo.clone(), &token).await.unwrap();
        assert_eq!(state.index, *blake3::hash(&original).as_bytes());
    }
}
