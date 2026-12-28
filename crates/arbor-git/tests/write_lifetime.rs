#![cfg(unix)]
//! A Git process may outlive the instance that started it. Observe the
//! actual journal and filesystem from an independent instance during that gap.
mod support;
use arbor_app::{
    Cancellation, GitRead,
    operations::{Action, GitWrite, Journal, Plan, TreeAction},
    store::{CheckoutUse, Local, Store},
};
use arbor_domain::patch::Comparison;
use arbor_fixtures::Fixture;
use arbor_git::{Runner, inspect};
use arbor_store::Database;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, sync::Arc, time::Duration};

const CHILD: &str = "ARBOR_CHILD_WRITER_FIXTURE";
const PAUSE: &str = r#"
: > "$HOME/started"
i=0
while [ -d "$HOME" ] && [ ! -f "$HOME/release" ]; do
    i=$((i+1))
    if [ "$i" -ge 800 ]; then exit 99; fi
    sleep 0.02
done
test -f "$HOME/release" || exit 98
: > "$HOME/continued"
"#;

async fn owner(home: &Path, removing: bool) {
    assert_eq!(
        fs::read(home.join("marker")).unwrap(),
        b"isolated write lifetime test"
    );
    let repo = Arc::new(inspect(&home.join("atlas")).unwrap());
    let db = Arc::new(Database::open(&home.join("store")).unwrap());
    let git = if removing {
        Runner::new(Fixture::launcher(), home.to_owned()).unwrap()
    } else {
        Runner::isolated(home).unwrap()
    };
    let token = Cancellation::default();
    let snapshot = Arc::new(git.snapshot(repo.clone(), &token).await.unwrap());
    let action = if removing {
        let tree = git.trees(&repo, &token).await.unwrap().remove(1);
        db.library(Local::Remember(
            Arc::new(inspect(&tree.path).unwrap()),
            true,
        ))
        .unwrap();
        Action::Tree(TreeAction::Remove(tree))
    } else {
        Action::Commit {
            message: "Exactly once".into(),
            reviewed: Arc::new(git.patch(&repo, Comparison::Staged, &token).await.unwrap()),
        }
    };
    support::exit_during_write(
        git.execute(Plan::new(snapshot, action), db),
        &home.join("started"),
        85,
    )
    .await
}

#[derive(Clone, Copy, PartialEq)]
enum Pause {
    // Before stdin has necessarily been consumed. Either outcome must
    // preserve the reviewed index and the subsequent working edit.
    BeforeMessage,
    // After Git has the entire reviewed message, before changing HEAD.
    BeforeCommit,
    RejectCommit,
    Remove,
}

async fn exercise(pause: Pause, name: &str) {
    let removing = pause == Pause::Remove;
    if let Some(home) = std::env::var_os(CHILD) {
        owner(Path::new(&home), removing).await;
        unreachable!()
    }
    for format in ["sha1", "sha256"] {
        let f = Fixture::mixed(format);
        f.git(&["worktree", "add", "-b", "linked", "../peer", "main"]);
        let parent = f.git(&["rev-parse", "HEAD"]);
        let tree = f.git(&["write-tree"]);
        fs::write(f.home().join("marker"), b"isolated write lifetime test").unwrap();
        if removing {
            // Pause exactly at launch. Never remove a checkout in a delayed child.
            f.git_script(format!(
                r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
for arg in "$@"; do
    if [ "$arg" = remove ]; then
        {PAUSE}
        exit 1
    fi
done
exec /usr/bin/git "$@"
"#
            ));
        } else {
            let (hook, check, status) = match pause {
                Pause::BeforeCommit => (
                    ".git/hooks/commit-msg",
                    r#"test "$(cat "$1")" = "Exactly once" || exit 97"#,
                    0,
                ),
                Pause::BeforeMessage => (".git/hooks/pre-commit", "", 0),
                Pause::RejectCommit => (".git/hooks/pre-commit", "", 42),
                Pause::Remove => unreachable!(),
            };
            f.write(
                hook,
                format!("#!/bin/sh\n{check}\n{PAUSE}\nexit {status}\n"),
            );
            fs::set_permissions(f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
        }
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env(CHILD, f.home())
            .output()
            .unwrap();
        assert_eq!(
            child.status.code(),
            Some(85),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        let repo = inspect(&f.root).unwrap();
        let sibling = Arc::new(inspect(&f.home().join("peer")).unwrap());
        let db = Arc::new(Database::open(&f.home().join("store")).unwrap());
        let git = Runner::isolated(f.home()).unwrap();
        let token = Cancellation::default();
        // Independent reads remain available. A fresh write in the other
        // worktree must stop before inserting its own journal record.
        let state = git.snapshot(sibling.clone(), &token).await.unwrap();
        let during = db.timeline(&sibling, true).unwrap();
        let audit = db.audit(&repo, git.recovery_refs(&repo, &token).await.unwrap());
        let can_open = db.checkout_lease(&sibling, CheckoutUse::Open).is_ok();
        let branch = || Action::Branch {
            name: "after".into(),
            start: None,
            switch: false,
        };
        let result = git
            .execute(Plan::new(Arc::new(state), branch()), db.clone())
            .await;
        let during_second = db.activity(&repo).unwrap();
        f.write("src/http/retry.rs", "A newer working edit\n");
        fs::write(f.home().join("release"), []).unwrap();

        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if db.activity(&repo).unwrap()[0].phase == "Interrupted" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the last child should release the lock");
        assert_eq!(during.len(), 1);
        assert!(during[0].sibling);
        assert_eq!(during[0].phase, "Running", "Git was still in flight");
        assert!(during[0].unfinished);
        assert!(f.home().join("continued").exists());
        assert!(audit.is_err_and(|e| e.is::<arbor_app::operations::RepositoryBusy>()));
        assert_eq!(can_open, !removing);
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("Another Arbor operation")
        );
        assert_eq!(during_second[0].phase, "Running");
        assert!(db.checkout_lease(&sibling, CheckoutUse::Open).is_ok());
        let after = db.timeline(&sibling, true).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].phase, "Interrupted");
        assert!(!after[0].unfinished);
        assert!(after[0].after.is_none());
        assert!(f.git(&["for-each-ref", "refs/heads/after"]).is_empty());
        let head = f.git(&["rev-parse", "HEAD"]);
        match pause {
            Pause::BeforeCommit => assert_ne!(head, parent, "approved message was not committed"),
            Pause::RejectCommit | Pause::Remove => assert_eq!(head, parent),
            Pause::BeforeMessage => {}
        }
        assert!(sibling.root.canonical.exists());
        assert_eq!(
            after[0].before.as_ref().unwrap().full().as_bytes(),
            parent.trim_ascii()
        );
        if head != parent {
            assert_eq!(f.git(&["rev-parse", "HEAD^"]), parent);
            assert_eq!(f.git(&["rev-parse", "HEAD^{tree}"]), tree);
            assert_eq!(f.git(&["log", "-1", "--format=%s"]), b"Exactly once\n");
        }
        assert_eq!(f.git(&["write-tree"]), tree);
        assert_eq!(
            fs::read(f.root.join("src/http/retry.rs")).unwrap(),
            b"A newer working edit\n"
        );
        let fresh = git.snapshot(sibling.clone(), &token).await.unwrap();
        let next = git
            .execute(Plan::new(Arc::new(fresh), branch()), db.clone())
            .await
            .unwrap();
        assert!(next.verified);
        let log = db.timeline(&sibling, true).unwrap();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].phase, "Applied");
        assert_eq!(log[1].phase, "Interrupted");
        assert_eq!(f.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(f.git(&["write-tree"]), tree);
    }
}

#[tokio::test]
async fn live_commit_outlasts_owner() {
    exercise(Pause::BeforeCommit, "live_commit_outlasts_owner").await;
}

#[tokio::test]
async fn pre_commit_outlasts_owner_before_message_delivery() {
    exercise(
        Pause::BeforeMessage,
        "pre_commit_outlasts_owner_before_message_delivery",
    )
    .await;
}

#[tokio::test]
async fn rejecting_hook_outlasts_owner() {
    exercise(Pause::RejectCommit, "rejecting_hook_outlasts_owner").await;
}

#[tokio::test]
async fn live_worktree_removal_outlasts_owner() {
    exercise(Pause::Remove, "live_worktree_removal_outlasts_owner").await;
}

#[tokio::test]
async fn nonempty_writer_lock_is_never_passed_to_git_or_classified_as_contention() {
    let f = Fixture::mixed("sha256");
    let repo = Arc::new(inspect(&f.root).unwrap());
    let dir = f.home().join("store");
    let db = Arc::new(Database::open(&dir).unwrap());
    // Reading Activity creates the shared lock. Its name is private to the store.
    assert!(db.activity(&repo).unwrap().is_empty());
    let mut locks = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "lock"));
    let path = locks.next().unwrap();
    assert!(locks.next().is_none());
    fs::write(&path, b"unrelated file").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let git = Runner::isolated(f.home()).unwrap();
    let state = git
        .snapshot(repo.clone(), &Cancellation::default())
        .await
        .unwrap();
    let plan = Plan::new(
        Arc::new(state),
        Action::Branch {
            name: "refused".into(),
            start: None,
            switch: false,
        },
    );
    let error = git.execute(plan, db.clone()).await.unwrap_err();
    assert!(!error.is::<arbor_app::operations::RepositoryBusy>());
    assert!(error.to_string().contains("Unsafe Arbor lock file"));
    assert!(db.activity(&repo).unwrap().is_empty());
    assert!(f.git(&["for-each-ref", "refs/heads/refused"]).is_empty());
    assert_eq!(fs::read(&path).unwrap(), b"unrelated file");
}
