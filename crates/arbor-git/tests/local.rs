#![cfg(unix)]
mod support;
use arbor_app::{
    Cancellation,
    operations::{Action, ChangeKind, GitWrite, Integration, Journal, Plan, Receipt},
};
use arbor_domain::{
    Checkout, Operation, Side, Snapshot,
    patch::{Comparison, Patch},
};
use arbor_fixtures::Fixture;
use arbor_git::{Runner, inspect};
use arbor_store::Database;
use std::{fs, os::unix::fs::PermissionsExt, sync::Arc};

struct Test {
    f: Fixture,
    git: Runner,
    db: Arc<Database>,
    repo: Arc<Checkout>,
}
impl Test {
    fn new(f: Fixture) -> Self {
        let git = Runner::isolated(f.home()).unwrap();
        let db = Arc::new(Database::open(&f.home().join("store")).unwrap());
        let repo = Arc::new(inspect(&f.root).unwrap());
        Self { git, db, repo, f }
    }
    async fn snapshot(&self) -> Arc<Snapshot> {
        Arc::new(
            self.git
                .snapshot(self.repo.clone(), &Cancellation::default())
                .await
                .unwrap(),
        )
    }
    async fn patch(&self, path: &str, side: Side) -> Arc<Patch> {
        let state = self.snapshot().await;
        let change = state
            .status
            .changes
            .iter()
            .find(|c| c.path.bytes() == path.as_bytes() && c.side == side)
            .unwrap()
            .clone();
        Arc::new(
            self.git
                .patch(
                    &self.repo,
                    Comparison::Change(change),
                    &Cancellation::default(),
                )
                .await
                .unwrap(),
        )
    }
    async fn branch(&self, name: &str) -> Box<arbor_app::operations::BranchReview> {
        Box::new(
            self.git
                .branch_review(
                    self.snapshot().await.as_ref(),
                    name,
                    &Cancellation::default(),
                )
                .await
                .unwrap(),
        )
    }
    async fn merge(&self, id: &arbor_domain::Oid, message: &str) -> Action {
        let review = self
            .git
            .merge_review(
                self.snapshot().await.as_ref(),
                id,
                message,
                &Cancellation::default(),
            )
            .await
            .unwrap();
        Action::Integrate(Integration::Merge(Arc::new(review)))
    }
    async fn change(&self, kind: ChangeKind, id: &arbor_domain::Oid) -> Action {
        let review = self
            .git
            .change_review(
                self.snapshot().await.as_ref(),
                kind,
                id,
                &Cancellation::default(),
            )
            .await
            .unwrap();
        Action::Integrate(Integration::Apply(Arc::new(review)))
    }
    async fn execute(&self, action: Action) -> anyhow::Result<Receipt> {
        self.git
            .execute(Plan::new(self.snapshot().await, action), self.db.clone())
            .await
    }
    async fn preview(&self, message: &str, untracked: bool) -> arbor_app::operations::StashSave {
        self.git
            .stash_preview(
                self.snapshot().await,
                message.into(),
                untracked,
                &Cancellation::default(),
            )
            .await
            .unwrap()
    }
    async fn file(&self, path: &str, side: Side) {
        self.execute(Action::Stage {
            patch: self.patch(path, side).await,
            selection: vec![],
        })
        .await
        .unwrap();
    }
}
async fn staged(git: &Runner, repo: &Checkout) -> Arc<Patch> {
    Arc::new(
        git.patch(repo, Comparison::Staged, &Cancellation::default())
            .await
            .unwrap(),
    )
}
async fn approve(git: &Runner, repo: &Checkout) -> Action {
    Action::Commit {
        reviewed: staged(git, repo).await,
        message: "Cap delays\n\nCheck retry limits.".into(),
    }
}
#[tokio::test]
async fn bare_history_rejects_mutation_before_creating_an_activity_entry() {
    for format in ["sha1", "sha256"] {
        let mut t = Test::new(Fixture::mixed(format));
        let path = t.f.home().join("archive.git");
        t.f.git(&[
            "clone",
            "--bare",
            t.f.root.to_str().unwrap(),
            path.to_str().unwrap(),
        ]);
        t.repo = Arc::new(inspect(&path).unwrap());
        assert!(t.repo.bare && !t.snapshot().await.refs.is_empty());
        let before = fs::read(path.join("config")).unwrap();
        let result = t
            .execute(Action::Setting {
                global: false,
                key: "user.name".into(),
                before: None,
                value: "Test".into(),
            })
            .await;
        assert_eq!(fs::read(path.join("config")).unwrap(), before);
        assert!(t.db.activity(&t.repo).unwrap().is_empty());
        assert!(result.unwrap_err().to_string().contains("read-only"));
    }
}

#[tokio::test]
async fn lease_interruption_recovery_and_unique_staged_blob() {
    let t = Test::new(Fixture::mixed("sha1"));
    let plan = Plan::new(t.snapshot().await, approve(&t.git, &t.repo).await);
    let (_, lock) = t.db.begin(&plan).unwrap();
    assert!(t.db.begin(&plan).is_err());
    assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Validating");
    // Concurrent Git children can transiently hold an inherited descriptor until exec.
    drop(lock);
    for _ in 0..50 {
        if t.db.activity(&t.repo).unwrap()[0].phase == "Interrupted" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Interrupted");
    let path = "src/http/retry.rs";
    let old = t.f.git(&["show", &format!(":{path}")]);
    t.file(path, Side::Unstaged).await;
    let rows = t.db.activity(&t.repo).unwrap();
    assert_eq!(rows[1].phase, "Interrupted");
    assert_eq!(rows[0].phase, "Applied");
    let copy = rows[0].copies[0].0;
    let dest = t.f.home().join("saved");
    t.db.save_copy(&t.repo, copy, dest.clone()).unwrap();
    assert_eq!(fs::read(&dest).unwrap(), old);
    assert!(t.db.save_copy(&t.repo, copy, dest).is_err());
    t.file(path, Side::Staged).await;
    assert_eq!(
        t.f.git(&["show", &format!(":{path}")]),
        t.f.git(&["show", &format!("HEAD:{path}")])
    );
}
#[tokio::test]
async fn literal_unborn_stage_and_initial_commit() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        let path = ":(glob)*\n";
        t.f.write(path, "first\n");
        t.f.write("second", "unrelated");
        t.file(path, Side::Unstaged).await;
        assert_eq!(t.f.git(&["ls-files", "-z"]), format!("{path}\0").as_bytes());
        t.file(path, Side::Staged).await;
        assert!(t.f.git(&["ls-files", "-z"]).is_empty());
        t.file(path, Side::Unstaged).await;
        let r = t.execute(approve(&t.git, &t.repo).await).await.unwrap();
        assert!(t.execute(Action::Undo { operation: r.id }).await.is_err());
        assert_eq!(
            t.f.git(&["ls-tree", "--name-only", "-z", "HEAD"]),
            format!("{path}\0").as_bytes()
        );
    }
}
#[tokio::test]
async fn stale_staging_and_commit_guard() {
    let t = Test::new(Fixture::mixed("sha1"));
    let patch = t.patch("README.md", Side::Unstaged).await;
    t.f.write("README.md", "Different\n");
    assert!(
        t.execute(Action::Stage {
            patch,
            selection: vec![]
        })
        .await
        .is_err()
    );
    let plan = Plan::new(t.snapshot().await, approve(&t.git, &t.repo).await);
    t.f.write("tests/retry_test.rs", "replacement\n");
    t.f.git(&["add", "tests/retry_test.rs"]);
    assert!(t.git.execute(plan, t.db.clone()).await.is_err());
    assert_eq!(t.f.git(&["rev-list", "--count", "HEAD"]), b"1\n");
}
#[tokio::test]
async fn commit_undo_and_recovery_leave_disk_and_index() {
    let t = Test::new(Fixture::mixed("sha256"));
    let old = t.snapshot().await;
    let plan = Plan::new(old.clone(), approve(&t.git, &t.repo).await);
    t.f.write("README.md", "Updated disk");
    let result = t.git.execute(plan, t.db.clone()).await.unwrap();
    let committed = t.snapshot().await;
    assert_eq!(t.f.git(&["show", "HEAD:README.md"]), b"Atlas\n");
    assert_eq!(committed.index, old.index);
    t.execute(Action::Undo {
        operation: result.id,
    })
    .await
    .unwrap();
    let now = t.snapshot().await;
    assert_eq!(now.status, old.status);
    assert_eq!(now.index, old.index);
    assert_eq!(
        fs::read(t.f.root.join("README.md")).unwrap(),
        b"Updated disk"
    );
    let start = committed.status.head.as_ref().unwrap().oid().cloned();
    t.execute(Action::Branch {
        name: "rescue".into(),
        start,
        switch: false,
    })
    .await
    .unwrap();
    assert_eq!(t.snapshot().await.status, old.status);
    assert!(
        t.execute(Action::Switch {
            branch: "main".into(),
            tip: old.refs[0].tip.clone()
        })
        .await
        .is_err()
    );
}
#[tokio::test]
async fn hooks_may_reject_or_change_content() {
    let t = Test::new(Fixture::mixed("sha1"));
    let hook = ".git/hooks/pre-commit";
    t.f.write(hook, "#!/bin/sh\nexit 1\n");
    fs::set_permissions(t.f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(t.execute(approve(&t.git, &t.repo).await).await.is_err());
    t.f.write(hook, "#!/bin/sh\ngit add README.md\n");
    let error = t.execute(approve(&t.git, &t.repo).await).await.unwrap_err();
    assert!(error.to_string().contains("differ from preview"), "{error}");
    let observed = error
        .downcast_ref::<arbor_app::operations::CommitMismatch>()
        .unwrap();
    assert!(observed.different_tree && !observed.different_branch && !observed.different_parents);
    assert_eq!(
        observed.observed.full().as_bytes(),
        t.f.git(&["rev-parse", "HEAD"]).trim_ascii()
    );
    let delta = observed.patch.text();
    assert!(
        delta.contains("+Atlas draft") && delta.contains("README.md"),
        "{delta}"
    );
    assert!(!delta.contains("tests/retry_test.rs") && !delta.contains("src/http/retry.rs"));
    assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Uncertain");
}
#[tokio::test]
async fn subset_roundtrip_both_directions() {
    for side in [Side::Unstaged, Side::Staged] {
        for mask in 1..=7 {
            let t = Test::new(Fixture::new("sha1"));
            let name = "a b\t.txt";
            t.f.write(name, "one\nold\nend\n");
            t.f.git(&["add", "-A"]);
            t.f.git(&["commit", "-m", "base"]);
            let bytes = "one\nnew\nextra\nend\n";
            t.f.write(name, bytes);
            if side == Side::Staged {
                t.f.git(&["add", "-A"]);
            }
            let patch = t.patch(name, side).await;
            let selection = patch
                .changed_lines()
                .into_iter()
                .enumerate()
                .filter_map(|(i, v)| (mask & (1 << i) != 0).then_some(v))
                .collect();
            t.execute(Action::Stage { patch, selection }).await.unwrap();
            let take = if side == Side::Staged { 7 - mask } else { mask };
            let expected = format!(
                "one\n{}{}{}end\n",
                if take & 1 == 0 { "old\n" } else { "" },
                if take & 2 != 0 { "new\n" } else { "" },
                if take & 4 != 0 { "extra\n" } else { "" }
            );
            assert_eq!(
                t.f.git(&["show", &format!(":{name}")]),
                expected.as_bytes(),
                "{side:?} {mask}"
            );
            assert_eq!(fs::read(t.f.root.join(name)).unwrap(), bytes.as_bytes());
        }
    }
}

#[tokio::test]
async fn linked_worktree_lock_trust_and_ignored_files() {
    use arbor_app::operations::TreeAction::*;
    use arbor_app::store::{Local, Store};
    let t = Test::new(Fixture::mixed("sha1"));
    let path = t.repo.root.canonical.parent().unwrap().join("linked repo");
    let start = t
        .snapshot()
        .await
        .status
        .head
        .as_ref()
        .unwrap()
        .oid()
        .unwrap()
        .clone();
    let add = Action::Tree(Create(path.clone(), "wip".into(), start));
    t.execute(add).await.unwrap();
    let git = &t.git;
    let tree = git
        .trees(&t.repo, &Cancellation::default())
        .await
        .unwrap()
        .remove(1);
    let sibling = Arc::new(inspect(&path).unwrap());
    assert_eq!(tree.path, path);
    assert!(t.db.activity(&sibling).unwrap().is_empty());
    let shared = t.db.timeline(&sibling, true).unwrap();
    assert_eq!(shared.len(), 1);
    assert!(shared[0].sibling);
    assert!(!t.db.timeline(&t.repo, true).unwrap()[0].sibling);
    let a = Plan::new(t.snapshot().await, approve(&t.git, &t.repo).await);
    let b = Plan::new(
        Arc::new(
            git.snapshot(sibling.clone(), &Cancellation::default())
                .await
                .unwrap(),
        ),
        approve(git, &sibling).await,
    );
    let (_, lock) = t.db.begin(&a).unwrap();
    assert!(t.db.begin(&b).is_err());
    // Concurrent Git children can transiently hold an inherited descriptor until exec.
    drop(lock);
    for _ in 0..50 {
        if t.db.activity(&t.repo).unwrap()[0].phase == "Interrupted" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    t.execute(Action::Tree(Lock(tree.clone(), true)))
        .await
        .unwrap();
    assert!(t.execute(Action::Tree(Remove(tree.clone()))).await.is_err());
    let locked = git
        .trees(&t.repo, &Cancellation::default())
        .await
        .unwrap()
        .remove(1);
    t.execute(Action::Tree(Lock(locked, false))).await.unwrap();
    assert!(t.execute(Action::Tree(Remove(tree.clone()))).await.is_err());
    t.db.library(Local::Remember(sibling.clone(), true))
        .unwrap();
    fs::write(t.repo.common.canonical.join("info/exclude"), "local.env\n").unwrap();
    fs::write(path.join("local.env"), "not tracked").unwrap();
    assert!(t.execute(Action::Tree(Remove(tree.clone()))).await.is_err());
    fs::remove_file(path.join("local.env")).unwrap();
    t.execute(Action::Tree(Remove(tree))).await.unwrap();
    assert!(!path.exists());
    let tip = a
        .expected
        .status
        .head
        .as_ref()
        .unwrap()
        .oid()
        .unwrap()
        .clone();
    t.execute(Action::Tree(Attach(
        path.clone(),
        "wip".into(),
        tip.clone(),
    )))
    .await
    .unwrap();
    let other = path.with_file_name("occupied");
    assert!(
        t.execute(Action::Tree(Attach(other.clone(), "wip".into(), tip)))
            .await
            .is_err()
    );
    assert!(!other.exists());
    assert_eq!(t.snapshot().await.status, a.expected.status);
}
#[tokio::test]
async fn preserve_stash_apply_by_id_and_deny_stale_drop() {
    use arbor_app::operations::StashAction::*;
    let t = Test::new(Fixture::mixed("sha1"));
    let before = t.snapshot().await;
    t.execute(Action::Stash(Save(t.preview("first", true).await)))
        .await
        .unwrap();
    let list = t
        .git
        .stashes(&t.repo, &Cancellation::default())
        .await
        .unwrap();
    assert_eq!(list[0].parents.len(), 3);
    t.f.write("README.md", "other");
    t.f.git(&["stash", "push", "-m", "second"]);
    assert!(
        t.execute(Action::Stash(Drop(list[0].clone())))
            .await
            .is_err()
    );
    t.execute(Action::Stash(Apply(
        Arc::new(
            t.git
                .stash_apply_review(
                    t.snapshot().await.as_ref(),
                    &list[0],
                    &Cancellation::default(),
                )
                .await
                .unwrap(),
        ),
        true,
    )))
    .await
    .unwrap();
    let now = t.snapshot().await;
    assert_eq!(before.index, now.index);
    assert_eq!(before.status.changes, now.status.changes);
    assert_eq!(now.status.stashes, 2);
    let fresh = t
        .git
        .stashes(&t.repo, &Cancellation::default())
        .await
        .unwrap();
    t.execute(Action::Stash(Drop(fresh[1].clone())))
        .await
        .unwrap();
    assert_eq!(t.snapshot().await.status.stashes, 1);
}
#[tokio::test]
async fn conflict_preserves_independent_edits_and_external_changes() {
    let f = Fixture::new("sha1");
    let path = "merge.txt";
    for (branch, first, middle, last) in [
        ("base", "a", "b", "c"),
        ("topic", "LEFT", "LEFT", "c"),
        ("main", "a", "RIGHT", "RIGHT"),
    ] {
        if branch == "topic" {
            f.git(&["switch", "-c", "topic"]);
        }
        if branch == "main" {
            f.git(&["switch", "main"]);
        }
        f.write(
            path,
            format!("{first}\n1\n2\n3\n4\n{middle}\n5\n6\n7\n8\n{last}\n"),
        );
        f.git(&["add", path]);
        f.git(&["commit", "-m", branch]);
    }
    use arbor_app::operations::Integration;
    let t = Test::new(f);
    let tip = t
        .snapshot()
        .await
        .refs
        .iter()
        .find(|r| r.name == b"refs/heads/topic")
        .unwrap()
        .tip
        .clone();
    t.execute(t.merge(&tip, "Merge topic").await).await.unwrap();
    assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Paused");
    let s = t.snapshot().await;
    let c = &s.status.changes[0];
    let data = Arc::new(
        t.git
            .conflict(&s, c, &Cancellation::default())
            .await
            .unwrap(),
    );
    let result = data.proposal.render(&["BOTH\n".into()]).unwrap();
    assert!(result.starts_with("LEFT\n") && result.ends_with("RIGHT\n"));
    t.f.write(path, "manual\n");
    assert!(
        t.execute(Action::Resolve(data.clone(), result.clone()))
            .await
            .is_err()
    );
    assert_eq!(fs::read(t.f.root.join(path)).unwrap(), b"manual\n");
    let data = Arc::new(
        t.git
            .conflict(&s, c, &Cancellation::default())
            .await
            .unwrap(),
    );
    t.execute(Action::Resolve(data, result.clone()))
        .await
        .unwrap();
    assert_eq!(t.f.git(&["show", ":merge.txt"]), result.as_bytes());
    assert!(t.f.git(&["ls-files", "-u"]).is_empty());
    assert_eq!(t.snapshot().await.operation, arbor_domain::Operation::Merge);
    assert_eq!(t.db.activity(&t.repo).unwrap()[0].copies.len(), 1);
    let resumed = Test::new(t.f);
    resumed
        .execute(Action::Integrate(Integration::Continue))
        .await
        .unwrap();
    assert_eq!(
        resumed.snapshot().await.operation,
        arbor_domain::Operation::Idle
    );
    assert_eq!(
        resumed.f.git(&["rev-parse", "HEAD^2"]).trim_ascii(),
        tip.full().as_bytes()
    );
    assert_eq!(
        resumed.f.git(&["show", "HEAD:merge.txt"]),
        result.as_bytes()
    );
}

#[tokio::test]
async fn publish_push_fetch_and_pull_on_isolated_remote() {
    use arbor_app::operations::Transfer::*;
    let t = Test::new(Fixture::mixed("sha1"));
    let remote = t.f.home().join("remote.git");
    let url = remote.to_str().unwrap();
    t.f.git(&["init", "--bare", url]);
    t.f.git(&["remote", "add", "origin", url]);
    t.f.git(&["add", "-A"]);
    t.f.git(&["commit", "-m", "mixed"]);
    let cancel = Cancellation::default();
    let prepare = async |kind| {
        let s = t.snapshot().await;
        t.git.prepare(&s, kind, "origin", &cancel).await
    };
    let publish = prepare(Publish).await.unwrap();
    let dest = "refs/heads/fix/retry-cap";
    let current = t.snapshot().await;
    assert!(
        t.git
            .observe_push_ref(&current, "origin", url, dest, &cancel)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        t.git
            .observe_push_ref(&current, "origin", url, "refs/heads/*", &cancel)
            .await
            .is_err()
    );
    assert!(
        t.git
            .observe_push_ref(&current, "origin", "/wrong", dest, &cancel)
            .await
            .is_err()
    );
    t.execute(Action::Transfer(publish)).await.unwrap();
    assert!(prepare(Publish).await.is_err());
    assert_eq!(
        t.git
            .observe_push_ref(&current, "origin", url, dest, &cancel)
            .await
            .unwrap()
            .as_ref(),
        current.status.head.as_ref().unwrap().oid()
    );
    t.f.write("README.md", "updated");
    t.f.git(&["commit", "-am", "update"]);
    let push = prepare(Push).await.unwrap();
    assert!(push.commits.iter().any(|c| c.subject == "update"));
    t.execute(Action::Transfer(push)).await.unwrap();
    let peer = t.f.home().join("peer");
    let peer = peer.to_str().unwrap();
    t.f.git(&["clone", "-b", "fix/retry-cap", url, peer]);
    t.f.git(&[
        "-C",
        peer,
        "-c",
        "user.name=Peer",
        "-c",
        "user.email=peer@example.invalid",
        "commit",
        "--allow-empty",
        "-m",
        "peer changed",
    ]);
    t.f.git(&["-C", peer, "push"]);
    let stale = prepare(Push).await.unwrap();
    assert!(t.execute(Action::Transfer(stale)).await.is_err());
    t.execute(Action::Transfer(prepare(Fetch).await.unwrap()))
        .await
        .unwrap();
    assert_eq!(t.snapshot().await.status.divergence, Some((0, 1)));
    t.execute(Action::Transfer(prepare(Pull).await.unwrap()))
        .await
        .unwrap();
    assert_eq!(t.snapshot().await.status.divergence, Some((0, 0)));
    t.f.git(&["remote", "set-url", "--add", "--push", "origin", url]);
    t.f.git(&["remote", "set-url", "--add", "--push", "origin", url]);
    assert!(prepare(Push).await.is_err());
}

#[tokio::test]
async fn amend_protects_tip_and_discard_protects_disk() {
    let t = Test::new(Fixture::mixed("sha1"));
    let path = "src/http/retry.rs";
    let disk = fs::read(t.f.root.join(path)).unwrap();
    let patch = t.patch(path, Side::Unstaged).await;
    let s = t.snapshot().await;
    t.execute(Action::Discard(patch)).await.unwrap();
    assert_eq!(t.snapshot().await.index, s.index);
    assert_eq!(
        fs::read(t.f.root.join(path)).unwrap(),
        t.f.git(&["show", &format!(":{path}")])
    );
    let out = t.f.home().join("copy");
    t.db.save_copy(
        &t.repo,
        t.db.activity(&t.repo).unwrap()[0].copies[0].0,
        out.clone(),
    )
    .unwrap();
    assert_eq!(fs::read(out).unwrap(), disk);
    t.execute(approve(&t.git, &t.repo).await).await.unwrap();
    let tip = t.f.git(&["rev-parse", "HEAD"]);
    let tree = t.f.git(&["rev-parse", "HEAD^{tree}"]);
    let r = t
        .execute(Action::Amend {
            reviewed: staged(&t.git, &t.repo).await,
            message: "New message".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        t.f.git(&["rev-parse", &format!("refs/arbor/recovery/{}", r.id)]),
        tip
    );
    assert_eq!(t.f.git(&["rev-parse", "HEAD^{tree}"]), tree);
    t.f.git(&["tag", "published"]);
    assert!(
        t.execute(Action::Amend {
            reviewed: staged(&t.git, &t.repo).await,
            message: "blocked".into()
        })
        .await
        .is_err()
    );
}
#[tokio::test]
async fn settings_scope_and_draft_revision() {
    use arbor_app::store::Store;
    let t = Test::new(Fixture::mixed("sha1"));
    let settings = t
        .git
        .settings(&t.repo, &Cancellation::default())
        .await
        .unwrap();
    let row = &settings[0];
    assert_eq!(row.local.as_deref(), Some("Jamie Lee"));
    assert_eq!(row.effective, "Jamie Lee");
    assert!(row.origin.as_deref().unwrap().starts_with("local · file:"));
    let update = || Action::Setting {
        global: false,
        key: row.key.clone(),
        before: row.local.clone(),
        value: "Alex Lee".into(),
    };
    t.execute(update()).await.unwrap();
    assert!(t.execute(update()).await.is_err());
    assert_eq!(t.f.git(&["config", "user.name"]), b"Alex Lee\n");
    t.db.draft(&t.repo, b"main", Some((4, "draft".into())))
        .unwrap();
    t.db.draft(&t.repo, b"main", Some((2, "stale".into())))
        .unwrap();
    assert_eq!(t.db.draft(&t.repo, b"main", None).unwrap().1, "draft");
    assert_eq!(t.db.draft(&t.repo, b"topic", None).unwrap().1, "");
    assert!(!t.db.draft_policy(Some(false)).unwrap());
    t.db.draft(&t.repo, b"main", Some((5, "should stay private".into())))
        .unwrap();
    assert!(t.db.draft_policy(Some(true)).unwrap());
    assert_eq!(
        t.db.draft(&t.repo, b"main", None).unwrap(),
        (0, String::new())
    );
}
#[tokio::test]
async fn trace_rename_and_attribution() {
    use arbor_domain::RepoPath;
    let t = Test::new(Fixture::mixed("sha1"));
    t.f.git(&["commit", "-m", "add coverage"]);
    t.f.git(&["mv", "tests/retry_test.rs", "tests/moved.rs"]);
    t.f.git(&["commit", "-m", "move"]);
    let state = t.snapshot().await;
    let id = state.status.head.as_ref().unwrap().oid().unwrap();
    let p = RepoPath::new(b"tests/moved.rs").unwrap();
    let c = Cancellation::default();
    let request = |blame| arbor_domain::history::Trace {
        id: id.clone(),
        path: p.clone(),
        blame,
        offset: 0,
    };
    let rows = t.git.trace(&t.repo, request(false), &c).await.unwrap();
    assert!(rows.rows.len() >= 2);
    assert!(rows.rows[0].text.contains("move"));
    let lines = t.git.trace(&t.repo, request(true), &c).await.unwrap();
    assert_eq!(lines.rows.len(), 2);
    assert!(lines.rows[0].author.contains("Jamie Lee"));
    assert!(lines.rows[0].time.is_some_and(|time| time > 0));
}
#[tokio::test]
async fn tag_object_and_reference_operations() {
    use arbor_app::operations::ReferenceEdit::*;
    let t = Test::new(Fixture::mixed("sha1"));
    let id = t
        .snapshot()
        .await
        .status
        .head
        .as_ref()
        .unwrap()
        .oid()
        .unwrap()
        .clone();
    t.execute(Action::Reference(Tag(
        "version".into(),
        id.clone(),
        Some("test".into()),
    )))
    .await
    .unwrap();
    let obj = t
        .snapshot()
        .await
        .refs
        .iter()
        .find(|r| r.name == b"refs/tags/version")
        .unwrap()
        .object
        .clone();
    assert_ne!(obj, id);
    let drop = t
        .execute(Action::Reference(Untag("version".into(), obj.clone())))
        .await
        .unwrap();
    assert_eq!(
        t.f.git(&["rev-parse", &format!("refs/arbor/recovery/{}", drop.id)])
            .trim_ascii(),
        obj.full().as_bytes()
    );
    let archive =
        t.db.archives(&t.repo)
            .unwrap()
            .into_iter()
            .find(|e| e.operation == drop.id)
            .unwrap();
    t.execute(Action::RestoreTag(archive.id, "version".into()))
        .await
        .unwrap();
    assert_eq!(
        t.f.git(&["rev-parse", "refs/tags/version"]).trim_ascii(),
        obj.full().as_bytes()
    );
    assert!(
        t.execute(Action::RestoreTag(archive.id, "version".into()))
            .await
            .is_err()
    );
    t.execute(Action::Branch {
        name: "copy".into(),
        start: None,
        switch: false,
    })
    .await
    .unwrap();
    t.execute(Action::Reference(Rename(
        t.branch("copy").await,
        "renamed".into(),
    )))
    .await
    .unwrap();
    t.execute(Action::Reference(Delete(t.branch("renamed").await)))
        .await
        .unwrap();
    let url = t.f.home().join("source").display().to_string();
    t.execute(Action::Reference(RemoteAdd("origin".into(), url.clone())))
        .await
        .unwrap();
    let mut entry = arbor_app::operations::Remote {
        name: "origin".into(),
        fetch: url,
        push: None,
    };
    t.execute(Action::Reference(RemoteRename(entry.clone(), "up".into())))
        .await
        .unwrap();
    entry.name = "up".into();
    t.execute(Action::Reference(RemoteRemove(entry)))
        .await
        .unwrap();
    assert!(t.f.git(&["remote"]).is_empty());
}
#[tokio::test]
async fn pick_then_revert_preserves_history() {
    let f = Fixture::mixed("sha1");
    f.git(&["add", "-A"]);
    f.git(&["commit", "-m", "retry"]);
    f.git(&["switch", "main"]);
    let t = Test::new(f);
    let id = t
        .snapshot()
        .await
        .refs
        .iter()
        .find(|r| r.name.ends_with(b"retry-cap"))
        .unwrap()
        .tip
        .clone();
    let tree = t.f.git(&["rev-parse", "HEAD^{tree}"]);
    t.execute(t.change(ChangeKind::Pick, &id).await)
        .await
        .unwrap();
    let picked = t
        .snapshot()
        .await
        .status
        .head
        .as_ref()
        .unwrap()
        .oid()
        .unwrap()
        .clone();
    t.execute(t.change(ChangeKind::Revert, &picked).await)
        .await
        .unwrap();
    assert_eq!(t.f.git(&["rev-parse", "HEAD^{tree}"]), tree);
    assert_eq!(t.f.git(&["rev-list", "--count", "HEAD"]), b"3\n");
}
#[tokio::test]
async fn replacement_uses_exact_observation_and_changes_only_one_branch() {
    use arbor_app::operations::Transfer;
    let t = Test::new(Fixture::mixed("sha1"));
    let remote = t.f.home().join("remote.git");
    let url = remote.to_str().unwrap();
    t.f.git(&["init", "--bare", "-b", "main", url]);
    t.f.git(&["remote", "add", "origin", url]);
    t.f.git(&["push", "-u", "origin", "main", "fix/retry-cap"]);
    let peer = t.f.home().join("peer");
    let peer = peer.to_str().unwrap();
    t.f.git(&["clone", "-b", "fix/retry-cap", url, peer]);
    let advance = || {
        t.f.git(&[
            "-C",
            peer,
            "-c",
            "user.name=Peer",
            "-c",
            "user.email=peer@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "peer changed",
        ]);
        t.f.git(&["-C", peer, "push"]);
    };
    let cancel = Cancellation::default();
    let dest = "refs/heads/fix/retry-cap";
    let initial = t.f.git(&["--git-dir", url, "rev-parse", "main"]);
    t.execute(approve(&t.git, &t.repo).await).await.unwrap();
    advance();
    t.f.git(&["fetch"]);
    let s = t.snapshot().await;
    let p = t
        .git
        .prepare(&s, Transfer::Replace, "origin", &cancel)
        .await
        .unwrap();
    let review = Box::new(t.git.inspect_replace(&s, &p, &cancel).await.unwrap());
    assert!(review.displaced.iter().any(|c| c.subject == "peer changed"));
    assert_eq!(review.default_ref, "refs/heads/main");
    assert!(t.execute(Action::Transfer(p.clone())).await.is_err());
    advance();
    assert!(
        t.execute(Action::Replace {
            plan: p.clone(),
            review: review.clone(),
            personal_ref: dest.into()
        })
        .await
        .is_err()
    );
    t.f.git(&["fetch"]);
    assert!(
        t.execute(Action::Replace {
            plan: p.clone(),
            review: review.clone(),
            personal_ref: dest.into()
        })
        .await
        .is_err()
    );
    let s = t.snapshot().await;
    let p = t
        .git
        .prepare(&s, Transfer::Replace, "origin", &cancel)
        .await
        .unwrap();
    let review = Box::new(t.git.inspect_replace(&s, &p, &cancel).await.unwrap());
    t.f.git(&[
        "--git-dir",
        url,
        "symbolic-ref",
        "HEAD",
        "refs/heads/fix/retry-cap",
    ]);
    assert!(
        t.execute(Action::Replace {
            plan: p.clone(),
            review: review.clone(),
            personal_ref: dest.into()
        })
        .await
        .is_err()
    );
    t.f.git(&["--git-dir", url, "symbolic-ref", "HEAD", "refs/heads/main"]);
    let mut stale = review.clone();
    stale.displaced.clear();
    assert!(
        t.execute(Action::Replace {
            plan: p.clone(),
            review: stale,
            personal_ref: dest.into()
        })
        .await
        .is_err()
    );
    assert_eq!(
        t.f.git(&["--git-dir", url, "rev-parse", dest]).trim_ascii(),
        p.previous.as_ref().unwrap().full().as_bytes()
    );
    t.execute(Action::Replace {
        plan: p,
        review,
        personal_ref: dest.into(),
    })
    .await
    .unwrap();
    assert_eq!(initial, t.f.git(&["--git-dir", url, "rev-parse", "main"]));
    assert_eq!(
        t.f.git(&["rev-parse", "HEAD"]),
        t.f.git(&["--git-dir", url, "rev-parse", dest])
    );
}

#[tokio::test]
async fn special_files_stay_offline_and_block_unsafe_staging() {
    let f = Fixture::mixed("sha1");
    f.write(".gitattributes", "*.asset filter=lfs diff=lfs -text\n");
    f.write(
        "image.asset",
        "version https://git-lfs.github.com/spec/v1\noid sha256:12345\nsize 1200\n",
    );
    let id = f.git(&["rev-parse", "HEAD"]);
    f.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{},vendor", std::str::from_utf8(&id).unwrap().trim()),
    ]);
    f.git(&["config", "remote.private.promisor", "true"]);
    let t = Test::new(f);
    let s = t.snapshot().await;
    assert!(s.features.partial);
    assert_eq!(
        s.features.modules.first_key_value().unwrap().0.display(),
        "vendor"
    );
    assert!(!s.features.lfs_available);
    assert_eq!(s.features.large_files[0].display(), "image.asset");
    let patch = t.patch("image.asset", Side::Unstaged).await;
    assert!(
        t.execute(Action::Stage {
            patch,
            selection: vec![]
        })
        .await
        .is_err()
    );
}

#[tokio::test]
async fn restore_and_explicit_copy_policy() {
    let t = Test::new(Fixture::mixed("sha1"));
    let patch = t.patch("README.md", Side::Unstaged).await;
    t.db.allow_copies(Some(false)).unwrap();
    assert!(t.execute(Action::Discard(patch.clone())).await.is_err());
    assert_eq!(
        fs::read(t.f.root.join("README.md")).unwrap(),
        b"Atlas draft\n"
    );
    t.db.allow_copies(Some(true)).unwrap();
    t.execute(Action::Discard(patch)).await.unwrap();
    let row = &t.db.archives(&t.repo).unwrap()[0];
    t.f.write("README.md", "external");
    assert!(t.execute(Action::Restore(row.id)).await.is_err());
    assert_eq!(fs::read(t.f.root.join("README.md")).unwrap(), b"external");
    // Even replacing the file with byte-identical contents must not
    // revive an approval after a later edit. Save Copy remains available.
    t.f.write("README.md", "Atlas\n");
    assert!(t.execute(Action::Restore(row.id)).await.is_err());
    let out = t.f.home().join("save-copy");
    t.db.save_copy(&t.repo, row.id, out.clone()).unwrap();
    assert_eq!(fs::read(&out).unwrap(), b"Atlas draft\n");
    assert_eq!(fs::read(t.f.root.join("README.md")).unwrap(), b"Atlas\n");
    t.execute(Action::RemoveBackup(row.id)).await.unwrap();
    assert!(t.db.archives(&t.repo).unwrap().is_empty());
}

#[tokio::test]
async fn explicit_batch_never_stages_hidden_changes() {
    let t = Test::new(Fixture::mixed("sha1"));
    let old = t.f.git(&["show", ":src/http/retry.rs"]);
    let a = t.patch("README.md", Side::Unstaged).await;
    let b = t.patch("fixtures/trace.json", Side::Unstaged).await;
    t.execute(Action::Batch(vec![a, b])).await.unwrap();
    assert_eq!(old, t.f.git(&["show", ":src/http/retry.rs"]));
    assert_eq!(t.f.git(&["show", ":fixtures/trace.json"]), b"{}\n");
    let a = t.patch("README.md", Side::Staged).await;
    let b = t.patch("fixtures/trace.json", Side::Staged).await;
    t.execute(Action::Batch(vec![a, b])).await.unwrap();
    assert_eq!(old, t.f.git(&["show", ":src/http/retry.rs"]));
    assert_eq!(t.snapshot().await.status.changes.len(), 5);
    assert!(t.execute(Action::Batch(vec![])).await.is_err());
}
#[tokio::test]
async fn expiration_only_deletes_owned_recovery_objects() {
    let t = Test::new(Fixture::mixed("sha1"));
    t.file("src/http/retry.rs", Side::Unstaged).await;
    let id = t.db.archives(&t.repo).unwrap()[0].id;
    let db = rusqlite::Connection::open(t.f.home().join("store/Arbor.sqlite")).unwrap();
    db.execute("UPDATE recovery SET expires=0 WHERE id=?", [id])
        .unwrap();
    t.execute(approve(&t.git, &t.repo).await).await.unwrap();
    assert!(t.db.archives(&t.repo).unwrap().is_empty());
    let amend = t
        .execute(Action::Amend {
            reviewed: staged(&t.git, &t.repo).await,
            message: "edit".into(),
        })
        .await
        .unwrap();
    let protection = format!("refs/arbor/recovery/{}", amend.id);
    t.f.git(&["update-ref", &protection, "HEAD"]);
    db.execute("UPDATE recovery SET expires=0", []).unwrap();
    t.execute(Action::Branch {
        name: "new-topic".into(),
        start: None,
        switch: false,
    })
    .await
    .unwrap();
    assert_eq!(
        t.f.git(&["rev-parse", &protection]),
        t.f.git(&["rev-parse", "HEAD"])
    );
}
#[tokio::test]
async fn publishing_tag_preserves_annotated_object_and_refuses_existing() {
    let t = Test::new(Fixture::mixed("sha1"));
    let path = t.f.home().join("tags.git");
    let url = path.to_str().unwrap();
    t.f.git(&["init", "--bare", url]);
    t.f.git(&["remote", "add", "origin", url]);
    t.f.git(&["tag", "-a", "v1", "-m", "release notes"]);
    t.f.git(&["tag", "local-only"]);
    let state = t.snapshot().await;
    let obj = state
        .refs
        .iter()
        .find(|r| r.name == b"refs/tags/v1")
        .unwrap()
        .object
        .clone();
    let action = || Action::PublishTag("v1".into(), obj.clone(), "origin".into(), url.into());
    t.execute(action()).await.unwrap();
    assert!(t.execute(action()).await.is_err());
    assert_eq!(
        t.f.git(&["--git-dir", url, "show-ref"]),
        format!("{} refs/tags/v1\n", obj.full()).as_bytes()
    );
}

#[tokio::test]
async fn canceled_hook_reconciles_and_releases_lease() {
    let t = Test::new(Fixture::mixed("sha1"));
    let hook = ".git/hooks/pre-commit";
    t.f.write(hook, "#!/bin/sh\ntouch .git/running\nsleep 30\n");
    fs::set_permissions(t.f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
    let before = t.snapshot().await;
    let plan = Plan::new(before.clone(), approve(&t.git, &t.repo).await);
    let token = plan.cancel.clone();
    let stop = async {
        for _ in 0..500 {
            if t.f.root.join(".git/running").exists() {
                token.cancel();
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("hook did not start")
    };
    let (response, ()) = tokio::join!(t.git.execute(plan, t.db.clone()), stop);
    assert!(
        response
            .unwrap_err()
            .to_string()
            .contains("Operation stopped")
    );
    let after = t.snapshot().await;
    assert_eq!(before.status.head, after.status.head);
    let entry = &t.db.activity(&t.repo).unwrap()[0];
    assert_eq!(entry.phase, "Interrupted");
    assert_eq!(entry.after, entry.before);
    let plan = Plan::new(after, approve(&t.git, &t.repo).await);
    plan.cancel.cancel();
    assert!(t.git.execute(plan, t.db.clone()).await.is_err());
    assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Canceled");
}

#[tokio::test]
async fn tracking_checkout_and_local_switch_preserve_ignored_collisions() {
    let t = Test::new(Fixture::new("sha1"));
    t.f.write(".gitignore", "secret\n");
    t.f.git(&["add", ".gitignore"]);
    t.f.git(&["commit", "-m", "base"]);
    t.f.git(&["switch", "-c", "topic"]);
    t.f.write("secret", "tracked");
    t.f.git(&["add", "-f", "secret"]);
    t.f.git(&["commit", "-m", "incoming"]);
    t.f.git(&[
        "remote",
        "add",
        "origin",
        t.f.home().join("offline.git").to_str().unwrap(),
    ]);
    t.f.git(&["update-ref", "refs/remotes/origin/topic", "HEAD"]);
    let tip = t
        .snapshot()
        .await
        .status
        .head
        .clone()
        .unwrap()
        .oid()
        .unwrap()
        .clone();
    t.f.git(&["switch", "main"]);
    t.f.write("secret", "private");
    let track = |checkout| Action::Track {
        checkout,
        local: if checkout { "new-local" } else { "main" }.into(),
        upstream: "origin/topic".into(),
        tip: tip.clone(),
    };
    assert!(
        t.execute(Action::Switch {
            branch: "topic".into(),
            tip: tip.clone()
        })
        .await
        .is_err()
    );
    assert!(t.execute(track(true)).await.is_err());
    assert_eq!(fs::read(t.f.root.join("secret")).unwrap(), b"private");
    fs::rename(t.f.root.join("secret"), t.f.home().join("preserved")).unwrap();
    t.execute(track(false)).await.unwrap();
    assert_eq!(
        t.snapshot().await.status.head.as_ref().unwrap().label(),
        "main"
    );
    t.execute(track(true)).await.unwrap();
    assert_eq!(fs::read(t.f.root.join("secret")).unwrap(), b"tracked");
}

#[tokio::test]
async fn offline_daily_cycle_restart_resolution_and_second_push() {
    use arbor_app::operations::{Integration, Transfer};
    use arbor_domain::Operation;
    let t = Test::new(Fixture::new("sha1"));
    let remote = t.f.home().join("server.git");
    let peer = t.f.home().join("second client");
    let url = remote.to_str().unwrap();
    let other = peer.to_str().unwrap();
    t.f.git(&["init", "--bare", "-b", "main", url]);
    t.f.git(&["remote", "add", "origin", url]);
    t.f.write("value.txt", "start\n");
    t.file("value.txt", Side::Unstaged).await;
    t.execute(approve(&t.git, &t.repo).await).await.unwrap();
    let token = Cancellation::default();
    let base = t
        .snapshot()
        .await
        .status
        .head
        .clone()
        .unwrap()
        .oid()
        .unwrap()
        .clone();
    let publish = t
        .git
        .prepare(&*t.snapshot().await, Transfer::Publish, "origin", &token)
        .await
        .unwrap();
    t.execute(Action::Transfer(publish)).await.unwrap();
    t.f.git(&["clone", url, other]);
    fs::write(peer.join("value.txt"), "theirs\n").unwrap();
    t.f.git(&[
        "-C",
        other,
        "-c",
        "user.name=Peer",
        "-c",
        "user.email=peer@example.invalid",
        "commit",
        "-am",
        "Peer",
    ]);
    t.f.git(&["-C", other, "push"]);
    t.f.write("value.txt", "ours\n");
    t.file("value.txt", Side::Unstaged).await;
    t.execute(approve(&t.git, &t.repo).await).await.unwrap();
    let local = t.snapshot().await;
    let left = local.status.head.as_ref().unwrap().oid().unwrap();
    let stale = t
        .git
        .prepare(&local, Transfer::Push, "origin", &token)
        .await
        .unwrap();
    assert!(t.execute(Action::Transfer(stale)).await.is_err());
    let fetch = t
        .git
        .prepare(&local, Transfer::Fetch, "origin", &token)
        .await
        .unwrap();
    t.execute(Action::Transfer(fetch)).await.unwrap();
    let current = t.snapshot().await;
    assert!(
        t.git
            .prepare(&current, Transfer::Push, "origin", &token)
            .await
            .is_err()
    );
    let right = &current
        .refs
        .iter()
        .find(|r| r.name == b"refs/remotes/origin/main")
        .unwrap()
        .tip;
    assert_eq!(
        t.git
            .fork_point(&t.repo, left, right, &token)
            .await
            .unwrap(),
        base
    );
    let forecast = t
        .git
        .merge_review(&current, right, "Integrate peer", &token)
        .await
        .unwrap();
    assert_eq!(forecast.overlap, 1);
    assert_eq!(forecast.forecast.conflicts.len(), 1);
    assert_eq!(forecast.forecast.conflicts[0].bytes(), b"value.txt");
    t.execute(Action::Integrate(Integration::Merge(Arc::new(forecast))))
        .await
        .unwrap();
    assert_eq!(t.snapshot().await.operation, Operation::Merge);
    let t = Test::new(t.f);
    let s = t.snapshot().await;
    assert_eq!(s.operation, Operation::Merge);
    let file = t
        .git
        .conflict(&s, &s.status.changes[0], &token)
        .await
        .unwrap();
    assert_eq!(file.proposal.regions[0].left, "ours\n");
    assert_eq!(file.proposal.regions[0].right, "theirs\n");
    let result = file.proposal.render(&["ours and theirs\n".into()]).unwrap();
    t.execute(Action::Resolve(Arc::new(file), result))
        .await
        .unwrap();
    t.execute(Action::Integrate(Integration::Continue))
        .await
        .unwrap();
    assert_eq!(
        t.f.git(&["show", "-s", "--format=%P", "HEAD"]).trim_ascii(),
        format!("{} {}", left.full(), right.full()).as_bytes()
    );
    let push = t
        .git
        .prepare(&*t.snapshot().await, Transfer::Push, "origin", &token)
        .await
        .unwrap();
    t.execute(Action::Transfer(push)).await.unwrap();
    t.f.git(&["-C", other, "pull", "--ff-only"]);
    assert_eq!(
        fs::read(peer.join("value.txt")).unwrap(),
        b"ours and theirs\n"
    );
    assert_eq!(t.snapshot().await.status.divergence, Some((0, 0)));
}

#[tokio::test]
async fn changed_signing_configuration_expires_approval_before_signer_or_hook() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        t.f.git(&["config", "commit.gpgsign", "true"]);
        t.f.git(&["config", "user.signingkey", "initial@example.invalid"]);
        let program = t.f.home().join("fixture-signer");
        let marker = t.f.home().join("fixture-signer.called");
        fs::write(&program, "#!/bin/sh\n: > \"$0.called\"\nexit 1\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        t.f.git(&["config", "gpg.program", program.to_str().unwrap()]);
        let hook = ".git/hooks/pre-commit";
        t.f.write(hook, "#!/bin/sh\n: > .git/hook-called\n");
        fs::set_permissions(t.f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
        let head = t.f.git(&["rev-parse", "HEAD"]);
        let index = t.f.git(&["ls-files", "-s", "-z"]);
        for (i, (name, value)) in [
            ("user.signingkey", "private-key-label"),
            ("gpg.program", "/usr/bin/false"),
            ("gpg.openpgp.program", "/bin/false"),
            ("gpg.format", "ssh"),
            ("gpg.ssh.program", "/usr/bin/false"),
            ("gpg.ssh.defaultKeyCommand", "private-key-command"),
            ("gpg.format", "x509"),
            ("gpg.x509.program", "/usr/bin/false"),
        ]
        .into_iter()
        .enumerate()
        {
            let snapshot = t.snapshot().await;
            assert!(snapshot.identity.as_ref().unwrap().signing_enabled());
            let action = if i % 2 == 0 {
                approve(&t.git, &t.repo).await
            } else {
                Action::CommitIndex {
                    message: "reviewed".into(),
                }
            };
            let plan = Plan::new(snapshot, action);
            t.f.git(&["config", name, value]);
            let err = t.git.execute(plan, t.db.clone()).await.unwrap_err();
            assert!(!marker.exists(), "stale {name} approval reached the signer");
            assert!(
                !t.f.root.join(".git/hook-called").exists(),
                "stale {name} approval reached a hook"
            );
            assert!(format!("{err:#}").contains("signing"), "{err:#}");
            assert!(!format!("{err:#}").contains("private-key"));
            assert_eq!(head, t.f.git(&["rev-parse", "HEAD"]));
            assert_eq!(index, t.f.git(&["ls-files", "-s", "-z"]));
        }
    }
}

#[tokio::test]
async fn failed_signer_preserves_index_and_does_not_retry_unsigned() {
    let t = Test::new(Fixture::mixed("sha1"));
    t.f.git(&["config", "commit.gpgsign", "true"]);
    t.f.git(&["config", "gpg.program", "/usr/bin/false"]);
    let before = t.snapshot().await;
    assert!(before.identity.as_ref().unwrap().signing_enabled());
    assert!(t.execute(approve(&t.git, &t.repo).await).await.is_err());
    let after = t.snapshot().await;
    assert_eq!(before.index, after.index);
    assert_eq!(before.status, after.status);
    assert_eq!(t.f.git(&["config", "--get", "commit.gpgsign"]), b"true\n");
}

#[tokio::test]
async fn lost_push_acknowledgment_is_verified_without_replaying() {
    use arbor_app::operations::Transfer;
    let t = Test::new(Fixture::mixed("sha1"));
    let remote = t.f.home().join("server.git");
    let url = remote.to_str().unwrap();
    t.f.git(&["init", "--bare", url]);
    t.f.git(&["remote", "add", "origin", url]);
    let hook = remote.join("hooks/post-receive");
    fs::write(&hook, b"#!/bin/sh\necho accepted >> accepted\nsleep 30\n").unwrap();
    fs::set_permissions(hook, fs::Permissions::from_mode(0o700)).unwrap();
    let state = t.snapshot().await;
    let remote_plan = t
        .git
        .prepare(
            &state,
            Transfer::Publish,
            "origin",
            &Cancellation::default(),
        )
        .await
        .unwrap();
    let retry = remote_plan.clone();
    let plan = Plan::new(state.clone(), Action::Transfer(remote_plan));
    let token = plan.cancel.clone();
    let interrupt = async {
        for _ in 0..800 {
            // The shell creates the file before it writes the line.
            if fs::read(remote.join("accepted")).is_ok_and(|v| v == b"accepted\n") {
                token.cancel();
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("post-receive did not start")
    };
    let (response, ()) = tokio::join!(t.git.execute(plan, t.db.clone()), interrupt);
    assert!(response.is_err());
    let t = Test::new(t.f);
    assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Interrupted");
    let again = Plan::new(t.snapshot().await, Action::Transfer(retry));
    assert!(
        t.db.begin(&again).is_err(),
        "Unverified push was allowed to start again"
    );
    let activity = t.db.activity(&t.repo).unwrap();
    let sent = activity[0].sent.as_ref().unwrap();
    assert_eq!(sent.destination, "refs/heads/fix/retry-cap");
    assert_eq!(sent.remote, "origin");
    assert!(sent.previous.is_none());
    assert_eq!(
        t.db.publication_candidates(&t.repo)
            .unwrap()
            .into_iter()
            .map(|(tip, _)| tip)
            .collect::<Vec<_>>(),
        vec![sent.proposed.clone()]
    );
    let check =
        t.db.publication_check(
            &t.repo,
            activity[0].id,
            sent,
            vec![("origin".into(), url.into())],
        )
        .unwrap();
    t.f.git(&["commit", "-am", "New work after publication"]);
    let now = t.snapshot().await;
    assert_ne!(now.status.head, state.status.head);
    let observed = arbor_app::check_publication(
        &t.git,
        t.db.clone(),
        now.clone(),
        &check,
        Cancellation::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        observed.tip.as_ref(),
        state.status.head.as_ref().unwrap().oid()
    );
    assert!(t.db.record_observation(&t.repo, &check, None).is_err());
    let saved = t.db.activity(&t.repo).unwrap();
    assert_eq!(
        saved[0].sent.as_ref().unwrap().observation.as_ref(),
        Some(&observed)
    );
    assert_eq!(saved[0].phase, "Interrupted");
    assert_eq!(fs::read(remote.join("accepted")).unwrap(), b"accepted\n");
    assert!(t.snapshot().await.status.upstream.is_none());
}

#[tokio::test]
async fn clean_index_alias_blocks_only_the_shared_file_and_case_renames_stay_selectable() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        t.f.git(&["config", "core.ignorecase", "false"]);
        t.f.write("notes", "base\n");
        t.f.write("extra", "original\n");
        t.f.git(&["add", "-A"]);
        t.f.git(&["commit", "-m", "Base"]);
        // A two-step rename works on insensitive and sensitive filesystems.
        t.f.git(&["mv", "notes", "intermediate"]);
        t.f.git(&["mv", "intermediate", "NOTES"]);
        assert!(t.snapshot().await.features.aliases.is_empty());
        t.file("NOTES", Side::Staged).await;
        assert_eq!(t.f.git(&["show", ":notes"]), b"base\n");
        if !t.f.root.join("notes").exists() {
            fs::hard_link(t.f.root.join("NOTES"), t.f.root.join("notes")).unwrap();
        }
        let blob = String::from_utf8(t.f.git(&["rev-parse", ":notes"])).unwrap();
        t.f.git(&[
            "update-index",
            "--add",
            "--cacheinfo",
            "100644",
            blob.trim(),
            "NOTES",
        ]);
        t.f.git(&["commit", "-m", "Two entries"]);
        t.f.git(&["update-index", "--assume-unchanged", "NOTES"]);
        t.f.write("notes", "changed through either spelling\n");
        t.f.write("extra", "independent change\n");
        let s = t.snapshot().await;
        assert!(!s.status.changes.iter().any(|c| c.path.bytes() == b"NOTES"));
        assert!(s.features.aliases.contains(b"notes".as_slice()));
        let patch = t.patch("notes", Side::Unstaged).await;
        assert!(t.execute(Action::Discard(patch)).await.is_err());
        assert!(
            t.git
                .stash_preview(s, "Ambiguous".into(), false, &Cancellation::default())
                .await
                .is_err()
        );
        t.file("extra", Side::Unstaged).await;
        assert_eq!(t.f.git(&["show", ":extra"]), b"independent change\n");
        assert_eq!(t.f.git(&["show", ":NOTES"]), b"base\n");
        assert_eq!(
            fs::read(t.f.root.join("NOTES")).unwrap(),
            b"changed through either spelling\n"
        );
    }
}

#[tokio::test]
async fn case_and_unicode_variants_preserve_git_path_bytes() {
    for format in ["sha1", "sha256"] {
        for (first, second) in [("cafe\u{301}", "café"), ("ReadMe", "README")] {
            let t = Test::new(Fixture::new(format));
            t.f.git(&["config", "core.precomposeunicode", "false"]);
            t.f.write(first, "base\n");
            let alias = t.f.root.join(second).exists();
            if !alias {
                t.f.write(second, "other base\n");
            }
            t.f.git(&["add", "-A"]);
            t.f.git(&["commit", "-m", "Both spellings if supported"]);
            t.f.write(first, "first edit\n");
            if !alias {
                t.f.write(second, "other edit\n");
            } else if first.is_ascii() {
                t.f.git(&["config", "core.ignorecase", "false"]);
                fs::rename(t.f.root.join(first), t.f.root.join(second)).unwrap();
            } else {
                t.f.git(&["config", "core.precomposeunicode", "true"]);
            }
            let s = t.snapshot().await;
            let changes = &s.status.changes;
            assert_eq!(changes.len(), 2, "{changes:?}");
            let at = |path: &str| {
                changes
                    .iter()
                    .find(|c| c.path.bytes() == path.as_bytes())
                    .unwrap()
            };
            assert_eq!(at(first).code, b'M');
            assert_eq!(at(second).code, if alias { b'?' } else { b'M' });
            let patch = t.patch(first, Side::Unstaged).await;
            assert!(
                patch.text().contains("-base") && patch.text().contains("+first edit"),
                "Wrong preview for {first:?} {:?}",
                patch.text()
            );
            let other = t.patch(second, Side::Unstaged).await;
            let before = t.f.git(&["ls-files", "--stage", "-z"]);
            if alias {
                for c in changes {
                    assert!(s.features.stage_limit(c, false).is_some(), "{c:?}");
                }
                for action in [
                    Action::Stage {
                        patch: other,
                        selection: vec![],
                    },
                    Action::Stage {
                        patch: patch.clone(),
                        selection: vec![],
                    },
                    Action::Discard(patch),
                ] {
                    assert!(t.execute(action).await.is_err());
                    assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), before);
                    assert_eq!(fs::read(t.f.root.join(second)).unwrap(), b"first edit\n");
                }
            } else {
                assert!(other.text().contains("+other edit"));
                t.file(first, Side::Unstaged).await;
                assert_eq!(t.f.git(&["show", &format!(":{first}")]), b"first edit\n");
                assert_eq!(t.f.git(&["show", &format!(":{second}")]), b"other base\n");
                t.file(first, Side::Staged).await;
                assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), before);
                assert_eq!(fs::read(t.f.root.join(second)).unwrap(), b"other edit\n");
            }
        }
    }
}

#[tokio::test]
async fn staging_preserves_the_index_racy_timestamp_boundary() {
    use std::time::{Duration, UNIX_EPOCH};
    // Model a filesystem that records a write and the next same-size
    // edit in one timestamp tick, without relying on machine speed.
    let tick = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        t.f.git(&["config", "core.trustctime", "false"]);
        t.f.git(&["config", "core.checkstat", "minimal"]);
        let touch = |name: &str| {
            fs::File::options()
                .write(true)
                .open(t.f.root.join(name))
                .unwrap()
                .set_modified(tick)
                .unwrap();
        };
        t.f.write("same", "one\r\n");
        touch("same");
        t.f.git(&["add", "same"]);
        t.f.git(&["commit", "-m", "Original"]);
        touch(".git/index");
        t.f.write("same", "two\r\n");
        touch("same");
        let patch = t.patch("same", Side::Unstaged).await;
        let result = t
            .execute(Action::Stage {
                patch,
                selection: vec![],
            })
            .await;
        assert_eq!(t.f.git(&["show", ":same"]), b"two\r\n", "{result:?}");
        result.unwrap();
        assert_eq!(fs::read(t.f.root.join("same")).unwrap(), b"two\r\n");
        t.file("same", Side::Staged).await;
        assert_eq!(t.f.git(&["show", ":same"]), b"one\r\n");
        assert_eq!(fs::read(t.f.root.join("same")).unwrap(), b"two\r\n");
    }
}

#[tokio::test]
async fn no_newline_unicode_and_converted_endings_preserve_disk() {
    let t = Test::new(Fixture::new("sha1"));
    let path = "🚀 demo.txt";
    t.f.write(path, "unchanged\nold🐝");
    t.f.write("crlf", "one\r\n");
    t.f.git(&["add", "-A"]);
    t.f.git(&["commit", "-m", "known bytes"]);
    let next = "unchanged\nnew💡";
    t.f.write(path, next);
    for side in [Side::Unstaged, Side::Staged] {
        let p = t.patch(path, side).await;
        let selection = p.changed_lines();
        assert_eq!(selection.len(), 2);
        t.execute(Action::Stage {
            patch: p,
            selection,
        })
        .await
        .unwrap();
        assert_eq!(fs::read(t.f.root.join(path)).unwrap(), next.as_bytes());
        let expected = if side == Side::Unstaged {
            next
        } else {
            "unchanged\nold🐝"
        };
        assert_eq!(t.f.git(&["show", &format!(":{path}")]), expected.as_bytes());
    }
    t.f.write("crlf", "two\r\n");
    let patch = t.patch("crlf", Side::Unstaged).await;
    let selection = patch.changed_lines();
    assert!(!selection.is_empty());
    assert!(t.execute(Action::Stage { patch, selection }).await.is_err());
    assert_eq!(t.f.git(&["show", ":crlf"]), b"one\r\n");
    t.file("crlf", Side::Unstaged).await;
    assert_eq!(t.f.git(&["show", ":crlf"]), b"two\r\n");
}

#[tokio::test]
async fn link_target_change_cannot_be_previewed_as_regular_text() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        let link = t.f.root.join("link");
        std::os::unix::fs::symlink("initial", &link).unwrap();
        t.f.git(&["add", "link"]);
        t.f.git(&["commit", "-m", "Record link"]);
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("another", &link).unwrap();
        let p = t.patch("link", Side::Unstaged).await;
        let lines = p.changed_lines();
        assert_eq!(lines.len(), 2);
        assert!(
            p.selected(b"initial", &lines).is_none(),
            "Partial preview accepted a symbolic link"
        );
        assert!(
            t.execute(Action::Stage {
                patch: p,
                selection: lines
            })
            .await
            .is_err()
        );
        assert_eq!(t.f.git(&["show", ":link"]), b"initial");
        t.file("link", Side::Unstaged).await;
        assert_eq!(t.f.git(&["show", ":link"]), b"another");
        assert!(t.f.git(&["ls-files", "-s", "link"]).starts_with(b"120000 "));
        assert_eq!(
            fs::read_link(link).unwrap(),
            std::path::Path::new("another")
        );
    }
}

#[tokio::test]
async fn stage_symlink_as_link_only_and_handle_binary_and_executable_mode() {
    let t = Test::new(Fixture::new("sha1"));
    let outside = t.f.home().join("outside");
    fs::write(&outside, "private sentinel").unwrap();
    std::os::unix::fs::symlink(&outside, t.f.root.join("sym")).unwrap();
    let preview = t.patch("sym", Side::Unstaged).await;
    assert!(preview.limitation.is_some() && !preview.text().contains("private sentinel"));
    t.file("sym", Side::Unstaged).await;
    assert_eq!(
        t.f.git(&["show", ":sym"]),
        outside.as_os_str().as_encoded_bytes()
    );
    t.f.write("bin", b"\x01\0\x02");
    let binary = t.patch("bin", Side::Unstaged).await;
    assert!(binary.limitation.is_some());
    t.file("bin", Side::Unstaged).await;
    t.f.write("run", "echo ok\n");
    t.file("run", Side::Unstaged).await;
    t.execute(approve(&t.git, &t.repo).await).await.unwrap();
    fs::set_permissions(t.f.root.join("run"), fs::Permissions::from_mode(0o755)).unwrap();
    t.file("run", Side::Unstaged).await;
    assert!(t.f.git(&["ls-files", "-s", "run"]).starts_with(b"100755 "));
    assert_eq!(fs::read(outside).unwrap(), b"private sentinel");
}

#[tokio::test]
async fn stash_forecast_is_private_pinned_and_separates_index_restoration() {
    use arbor_app::operations::StashAction;
    let token = Cancellation::default();
    for format in ["sha1", "sha256"] {
        for restore in [false, true] {
            let t = Test::new(Fixture::mixed(format));
            t.f.git(&["config", "stash.index", "true"]);
            t.f.git(&["stash", "push", "-u", "-m", "saved"]);
            let item = t.git.stashes(&t.repo, &token).await.unwrap().remove(0);
            let first = t
                .git
                .stash_apply_review(t.snapshot().await.as_ref(), &item, &token)
                .await
                .unwrap();
            // The new tip modifies an unrelated file. Even a clean forecast
            // must be reviewed at the new destination.
            t.f.write("unrelated", "peer change\n");
            t.f.git(&["add", "unrelated"]);
            t.f.git(&["commit", "-m", "Peer"]);
            let before = t.snapshot().await;
            assert!(
                t.execute(Action::Stash(StashAction::Apply(Arc::new(first), restore)))
                    .await
                    .is_err()
            );
            assert_eq!(*before, *t.snapshot().await);
            let live = t.f.root.join(".git/index");
            let index = fs::read(&live).unwrap();
            let objects = t.f.git(&["count-objects", "-v"]);
            let refs = t.f.git(&["show-ref"]);
            let review = t
                .git
                .stash_apply_review(&before, &item, &token)
                .await
                .unwrap();
            assert_eq!(objects, t.f.git(&["count-objects", "-v"]));
            assert_eq!(index, fs::read(&live).unwrap());
            assert_eq!(refs, t.f.git(&["show-ref"]));
            assert!(
                !t.f.command()
                    .args(["cat-file", "-e", review.forecast.full()])
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
            assert_eq!(
                (
                    review.tracked.len(),
                    review.staged.len(),
                    review.extras.len()
                ),
                (3, 2, 1)
            );
            assert!(review.projected_index.is_some() && review.conflicts.is_empty());
            let projected = review.projected_index;
            let receipt = t
                .execute(Action::Stash(StashAction::Apply(Arc::new(review), restore)))
                .await
                .unwrap();
            assert!(receipt.verified);
            if restore {
                assert_eq!(
                    t.f.git(&["show", ":src/http/retry.rs"]),
                    b"delay = min(base * factor, cap)\nlog = false\n"
                );
                assert_eq!(
                    Some(*blake3::hash(&t.f.git(&["ls-files", "--stage", "-z"])).as_bytes()),
                    projected
                );
            } else {
                assert!(t.f.git(&["diff", "--cached", "--name-only"]).is_empty());
            }
            assert_eq!(
                fs::read(t.f.root.join("src/http/retry.rs")).unwrap(),
                b"delay = min(base * factor, cap)\nlog = true\n"
            );
            assert_eq!(
                fs::read(t.f.root.join("fixtures/trace.json")).unwrap(),
                b"{}\n"
            );
            assert_eq!(t.f.git(&["show", ":unrelated"]), b"peer change\n");
            assert_eq!(t.f.git(&["config", "--get", "stash.index"]), b"true\n");
            assert_eq!(t.git.stashes(&t.repo, &token).await.unwrap(), vec![item]);
        }
    }
}

#[tokio::test]
async fn stash_review_handles_hidden_paths_and_index_only_conflicts() {
    use arbor_app::operations::StashAction;
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        let token = Cancellation::default();
        let name = "notes\tfor\nreview";
        t.f.write(name, "one\n");
        t.f.write("other", "work\n");
        t.f.git(&["add", "-A"]);
        t.f.git(&["commit", "-m", "Base"]);
        t.f.write(name, "staged\n");
        t.f.git(&["add", name]);
        t.f.write(name, "one\n");
        t.f.write("other", "saved\n");
        t.f.git(&["stash", "push"]);
        let item = t.git.stashes(&t.repo, &token).await.unwrap().remove(0);
        t.f.write(name, "upstream\n");
        t.f.git(&["commit", "-am", "Changed staged path"]);
        t.f.git(&["update-index", "--assume-unchanged", "other"]);
        t.f.write("other", "personal\n");
        assert!(t.snapshot().await.status.changes.is_empty());
        assert!(
            t.git
                .stash_apply_review(t.snapshot().await.as_ref(), &item, &token)
                .await
                .is_err()
        );
        assert_eq!(fs::read(t.f.root.join("other")).unwrap(), b"personal\n");
        t.f.write("other", "work\n");
        t.f.git(&["update-index", "--no-assume-unchanged", "other"]);
        let review = Arc::new(
            t.git
                .stash_apply_review(t.snapshot().await.as_ref(), &item, &token)
                .await
                .unwrap(),
        );
        assert_eq!(review.staged[0].bytes(), name.as_bytes());
        assert!(review.conflicts.is_empty() && review.projected_index.is_none());
        assert!(
            t.execute(Action::Stash(StashAction::Apply(review.clone(), true)))
                .await
                .is_err()
        );
        assert!(t.snapshot().await.status.changes.is_empty());
        t.execute(Action::Stash(StashAction::Apply(review, false)))
            .await
            .unwrap();
        assert_eq!(fs::read(t.f.root.join(name)).unwrap(), b"upstream\n");
        assert_eq!(fs::read(t.f.root.join("other")).unwrap(), b"saved\n");
    }
}

#[tokio::test]
async fn ignored_stash_destination_must_be_caught_before_any_edits() {
    use arbor_app::operations::StashAction;
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        t.f.write("tracked", "base\n");
        t.f.git(&["add", "tracked"]);
        t.f.git(&["commit", "-m", "Initial"]);
        t.f.write("tracked", "saved\n");
        t.f.write("extra", "saved extra\n");
        t.f.git(&["stash", "push", "-u", "-m", "both kinds"]);
        let stash = t
            .git
            .stashes(&t.repo, &Cancellation::default())
            .await
            .unwrap()
            .remove(0);
        t.f.write(".git/info/exclude", "extra\n");
        let review = t
            .git
            .stash_apply_review(
                t.snapshot().await.as_ref(),
                &stash,
                &Cancellation::default(),
            )
            .await
            .unwrap();
        assert_eq!(review.extras[0].bytes(), b"extra");
        t.f.write("extra", "private\n");
        assert!(t.snapshot().await.status.changes.is_empty());
        let index = t.f.git(&["ls-files", "--stage", "-z"]);
        assert!(
            t.git
                .stash_apply_review(
                    t.snapshot().await.as_ref(),
                    &stash,
                    &Cancellation::default()
                )
                .await
                .unwrap_err()
                .to_string()
                .contains("extra")
        );
        let result = t
            .execute(Action::Stash(StashAction::Apply(Arc::new(review), false)))
            .await;
        assert_eq!(
            fs::read(t.f.root.join("tracked")).unwrap(),
            b"base\n",
            "{result:?}"
        );
        assert_eq!(fs::read(t.f.root.join("extra")).unwrap(), b"private\n");
        assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), index);
        assert!(result.is_err());
    }
}

#[tokio::test]
async fn stash_conflict_reopens_without_sequence_and_preserves_source() {
    use arbor_app::operations::{Integration, StashAction};
    use arbor_domain::Operation;
    let t = Test::new(Fixture::new("sha1"));
    let token = Cancellation::default();
    t.f.write("prefs", "base\n");
    t.f.git(&["add", "prefs"]);
    t.f.git(&["commit", "-m", "base"]);
    t.f.write("prefs", "user\n");
    let preview = t
        .git
        .stash_preview(t.snapshot().await, "stash".into(), false, &token)
        .await
        .unwrap();
    t.execute(Action::Stash(StashAction::Save(preview)))
        .await
        .unwrap();
    let stash = t.git.stashes(&t.repo, &token).await.unwrap().remove(0);
    t.f.write("prefs", "head\n");
    t.f.git(&["commit", "-am", "external"]);
    let review = t
        .git
        .stash_apply_review(t.snapshot().await.as_ref(), &stash, &token)
        .await
        .unwrap();
    assert_eq!(review.conflicts.len(), 1);
    assert_eq!(review.conflicts[0].bytes(), b"prefs");
    assert!(review.projected_index.is_none());
    t.execute(Action::Stash(StashAction::Apply(Arc::new(review), false)))
        .await
        .unwrap();
    let t = Test::new(t.f);
    let s = t.snapshot().await;
    assert_eq!(s.operation, Operation::Unmerged);
    assert!(
        t.execute(Action::Integrate(Integration::Continue))
            .await
            .is_err()
    );
    let conflict = t
        .git
        .conflict(&s, &s.status.changes[0], &token)
        .await
        .unwrap();
    assert_eq!(conflict.proposal.regions[0].right, "user\n");
    t.execute(Action::Resolve(Arc::new(conflict), "combined\n".into()))
        .await
        .unwrap();
    let now = t.snapshot().await;
    assert_eq!(now.operation, Operation::Idle);
    assert_eq!(now.status.head, s.status.head);
    assert_eq!(t.f.git(&["show", ":prefs"]), b"combined\n");
    assert_eq!(t.git.stashes(&t.repo, &token).await.unwrap(), vec![stash]);
}

#[tokio::test]
async fn empty_pick_needs_explicit_skip_and_retains_original_tip() {
    use arbor_app::operations::Integration;
    use arbor_domain::Operation;
    let t = Test::new(Fixture::new("sha1"));
    t.f.git(&["commit", "--allow-empty", "-m", "base"]);
    t.f.git(&["switch", "-c", "topic"]);
    t.f.git(&["commit", "--allow-empty", "-m", "intentional"]);
    let empty = t
        .snapshot()
        .await
        .status
        .head
        .as_ref()
        .unwrap()
        .oid()
        .unwrap()
        .clone();
    t.f.git(&["switch", "main"]);
    let before = t.snapshot().await;
    t.execute(t.change(ChangeKind::Pick, &empty).await)
        .await
        .unwrap();
    assert_eq!(t.snapshot().await.operation, Operation::CherryPick);
    assert!(!t.snapshot().await.continue_allowed() && t.snapshot().await.skip_allowed());
    let t = Test::new(t.f);
    t.execute(Action::Integrate(Integration::Skip))
        .await
        .unwrap();
    let after = t.snapshot().await;
    assert_eq!(after.operation, Operation::Idle);
    assert_eq!(after.status, before.status);
    assert_eq!(after.index, before.index);
}

#[tokio::test]
async fn whole_file_binary_delete_modify_add_add_and_external_outcomes() {
    use arbor_domain::conflict::WholeChoice::*;
    let f = Fixture::new("sha256");
    let binary = "file[*].bin";
    for path in [binary, "empty", "remove", "driver"] {
        f.write(path, "original\n")
    }
    f.write(".gitattributes", "driver merge=manual\n");
    f.git(&["add", "-A"]);
    f.git(&["commit", "-m", "base"]);
    f.git(&["switch", "-c", "topic"]);
    f.write(binary, b"incoming\0\xff");
    f.write("driver", "theirs\n");
    f.write("new", "first\n");
    f.git(&["rm", "empty", "remove"]);
    f.git(&["add", "-A"]);
    f.git(&["commit", "-m", "incoming"]);
    f.git(&["switch", "main"]);
    f.write(binary, b"ours\0\xfe");
    f.write("remove", "changed\n");
    f.write("empty", "");
    f.write("driver", "ours\n");
    f.write("new", "second\n");
    f.git(&["add", "-A"]);
    f.git(&["commit", "-m", "local"]);
    let out = f.command().args(["merge", "topic"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let t = Test::new(f);
    let cancel = Cancellation::default();
    assert_eq!(
        t.snapshot()
            .await
            .status
            .changes
            .iter()
            .filter(|c| c.side == Side::Conflict)
            .count(),
        5
    );
    for (path, choice, expected) in [
        (binary, Right, Some(&b"incoming\0\xff"[..])),
        ("remove", Right, None),
        ("empty", Left, Some(&b""[..])),
        ("new", Right, Some(&b"first\n"[..])),
        ("driver", WorkingFile, Some(&b"already resolved\n"[..])),
    ] {
        if path == "driver" {
            t.f.write(path, "already resolved\n")
        }
        let s = t.snapshot().await;
        let c = s
            .status
            .changes
            .iter()
            .find(|c| c.side == Side::Conflict && c.path.bytes() == path.as_bytes())
            .unwrap();
        assert!(t.git.conflict(&s, c, &cancel).await.is_err());
        let mut data = Arc::new(t.git.whole_conflict(&s, c, &cancel).await.unwrap());
        assert_eq!(data.contents(choice), expected);
        if path == binary {
            t.f.write(path, b"manual\0changes");
            assert!(t.execute(Action::ResolveFile(data, choice)).await.is_err());
            assert_eq!(fs::read(t.f.root.join(path)).unwrap(), b"manual\0changes");
            data = Arc::new(t.git.whole_conflict(&s, c, &cancel).await.unwrap());
        }
        if path == "driver" {
            assert!(data.external_only);
            assert!(
                t.execute(Action::ResolveFile(data.clone(), Right))
                    .await
                    .is_err()
            );
        }
        let receipt = t
            .execute(Action::ResolveFile(data.clone(), choice))
            .await
            .unwrap();
        assert!(receipt.verified);
        let entries = t.db.activity(&t.repo).unwrap();
        let row = entries.iter().find(|e| e.id == receipt.id).unwrap();
        assert_eq!(
            t.db.read_copy(&t.repo, row.copies[0].0).unwrap(),
            data.working().unwrap().bytes
        );
        match expected {
            None => {
                assert!(!t.f.root.join(path).exists());
                assert!(t.f.git(&["ls-files", "--", path]).is_empty())
            }
            Some(bytes) => {
                assert_eq!(fs::read(t.f.root.join(path)).unwrap(), bytes);
                assert_eq!(t.f.git(&["show", &format!(":{path}")]), bytes)
            }
        }
    }
    assert!(t.f.git(&["ls-files", "-u"]).is_empty());
    assert_eq!(t.snapshot().await.operation, arbor_domain::Operation::Merge);
}

#[tokio::test]
async fn saved_resolution_survives_index_lock_and_restart() {
    let t = Test::new(Fixture::conflicting());
    let s = t.snapshot().await;
    let path = "src/http/retry.rs";
    let token = Cancellation::default();
    let conflict = Arc::new(
        t.git
            .conflict(&s, &s.status.changes[0], &token)
            .await
            .unwrap(),
    );
    let lock = t.repo.git_dir.canonical.join("index.lock");
    let result = "manually merged\n";
    let request = || Plan::new(s.clone(), Action::Resolve(conflict.clone(), result.into()));
    fs::write(&lock, b"external lock").unwrap();
    let err = t.git.execute(request(), t.db.clone()).await.unwrap_err();
    assert!(err.to_string().contains("index.lock"), "{err}");
    assert_eq!(
        fs::read_to_string(t.f.root.join(path)).unwrap(),
        conflict.disk
    );
    assert_eq!(fs::read(&lock).unwrap(), b"external lock");
    fs::remove_file(&lock).unwrap();
    // Place the lock *after* the approval and atomic save, immediately
    // before the real index write, to test the second independent failure.
    let shim = t.f.git_script(
        r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
for arg in "$@"; do
    if [ "$arg" = update-index ]; then printf 'external lock' > .git/index.lock; break; fi
done
exec /usr/bin/git "$@"
"#,
    );
    let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
    let err = runner.execute(request(), t.db.clone()).await.unwrap_err();
    assert!(
        err.to_string().contains("Saved on disk, still unresolved"),
        "{err}"
    );
    assert_eq!(fs::read_to_string(t.f.root.join(path)).unwrap(), result);
    assert_eq!(fs::read(&lock).unwrap(), b"external lock");
    fs::remove_file(lock).unwrap();
    let t = Test::new(t.f);
    let state = t.snapshot().await;
    assert_eq!(state.status.changes[0].side, Side::Conflict);
    assert_eq!(state.index, s.index);
    let log = t.db.activity(&t.repo).unwrap();
    assert_eq!(log[0].phase, "Uncertain");
    assert_eq!(log[0].protections[0].0, path);
    assert_eq!(
        t.db.read_copy(&t.repo, log[0].copies[0].0).unwrap(),
        conflict.disk.as_bytes()
    );
    let again = t
        .git
        .conflict(&state, &state.status.changes[0], &token)
        .await
        .unwrap();
    assert_eq!(again.disk, result);
    assert!(
        t.execute(Action::Resolve(Arc::new(again), result.into()))
            .await
            .unwrap()
            .verified
    );
    assert!(t.f.git(&["ls-files", "-u"]).is_empty());
    assert_eq!(t.f.git(&["show", ":src/http/retry.rs"]), result.as_bytes());
}

#[tokio::test]
async fn planner_preserves_message_bodies_blocks_published_ranges_and_scrubs_reflog() {
    use arbor_app::{Answer, GitRead, Query};
    let t = Test::new(Fixture::linear());
    let s = t.snapshot().await;
    let target = s
        .refs
        .iter()
        .find(|r| r.name == b"refs/heads/main")
        .unwrap()
        .tip
        .clone();
    let Answer::Series(_, series, _) = t
        .git
        .read(
            Query::Series(s.clone(), target.clone()),
            Cancellation::default(),
        )
        .await
        .unwrap()
    else {
        panic!("Missing series")
    };
    assert_eq!(series.steps.len(), 4);
    assert_eq!(
        series.steps[0].original_message,
        "Cap retry delay\n\nPart of the retry policy update.\n"
    );
    t.f.git(&["tag", "published", series.original[0].full()]);
    let denied = t
        .git
        .read(
            Query::Series(t.snapshot().await, target),
            Cancellation::default(),
        )
        .await
        .unwrap_err();
    assert!(denied.to_string().contains("tag or remote"));
    let id = series.original.last().unwrap().full();
    t.f.git(&[
        "update-ref",
        "-m",
        "clone from https://name:example.invalid@host.invalid/path",
        "HEAD",
        id,
    ]);
    let Answer::Activity(log) = t
        .git
        .read(
            Query::Activity(t.snapshot().await, false),
            Cancellation::default(),
        )
        .await
        .unwrap()
    else {
        panic!("Missing log")
    };
    assert!(
        log.reflog
            .iter()
            .all(|(_, text)| !text.contains("example.invalid"))
    );
    assert!(log.reflog.iter().any(|(_, text)| text.contains("hidden")));
}

#[tokio::test]
async fn diverged_pull_only_fetches_and_returns_verified_tips_for_review() {
    use arbor_app::operations::Transfer::{Publish, Pull, Push};
    let t = Test::new(Fixture::linear());
    let remote = t.f.home().join("origin.git");
    let url = remote.to_str().unwrap();
    t.f.git(&["init", "--bare", url]);
    t.f.git(&["remote", "add", "origin", url]);
    let cancel = Cancellation::default();
    let prepare = async |kind| {
        t.git
            .prepare(&*t.snapshot().await, kind, "origin", &cancel)
            .await
    };
    t.execute(Action::Transfer(prepare(Publish).await.unwrap()))
        .await
        .unwrap();
    let peer = t.f.home().join("peer");
    let peer = peer.to_str().unwrap();
    t.f.git(&["clone", "-b", "demo/plan", url, peer]);
    for msg in ["first", "second"] {
        t.f.git(&[
            "-C",
            peer,
            "-c",
            "user.name=Peer",
            "-c",
            "user.email=peer@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            msg,
        ]);
    }
    t.f.git(&["-C", peer, "push"]);
    t.f.write("local", "mine");
    t.f.git(&["add", "local"]);
    t.f.git(&["commit", "-m", "local"]);
    let before = t.snapshot().await;
    let r = t
        .execute(Action::Transfer(prepare(Pull).await.unwrap()))
        .await
        .unwrap();
    assert!(r.verified);
    let after = r.diverged.unwrap();
    assert_eq!(after, t.snapshot().await);
    assert_eq!(after.status.divergence, Some((1, 2)));
    assert_eq!(after.status.head, before.status.head);
    assert_eq!(after.index, before.index);
    assert!(after.status.changes.is_empty());
    assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Fetched");
    let err = prepare(Push).await.unwrap_err();
    let stop = err
        .downcast_ref::<arbor_app::operations::PushStop>()
        .unwrap();
    assert_eq!(
        stop.reason,
        arbor_app::operations::PushReason::NonFastForward
    );
    assert!(stop.matches(&after) && !stop.matches(&before));
    assert_eq!(
        stop.comparison(),
        Some(Comparison::Commit {
            parent: Some(commit_id(&t, "HEAD")),
            target: commit_id(&t, "origin/demo/plan")
        })
    );
    assert_eq!(
        t.f.git(&["rev-parse", "origin/demo/plan"]),
        t.f.git(&["-C", peer, "rev-parse", "HEAD"])
    );
}

#[tokio::test]
async fn sparse_index_blocks_skipped_changes_but_allows_included_paths() {
    let f = Fixture::new("sha1");
    f.write("client/a", "one\n");
    f.write("server/b", "two\n");
    f.git(&["add", "-A"]);
    f.git(&["commit", "-m", "base"]);
    f.git(&["sparse-checkout", "set", "--cone", "client"]);
    let t = Test::new(f);
    assert!(!t.f.root.join("server/b").exists());
    assert!(t.snapshot().await.features.sparse);
    t.f.write("client/a", "included\n");
    t.file("client/a", Side::Unstaged).await;
    let changed = t.f.git(&["rev-parse", ":client/a"]);
    t.f.git(&[
        "update-index",
        "--cacheinfo",
        &format!(
            "100644,{},server/b",
            std::str::from_utf8(&changed).unwrap().trim()
        ),
    ]);
    t.f.git(&["update-index", "--skip-worktree", "server/b"]);
    let before = t.snapshot().await;
    assert_eq!(
        before.features.skipped.iter().next().unwrap().display(),
        "server/b"
    );
    let patch = t.patch("server/b", Side::Staged).await;
    let err = t
        .execute(Action::Stage {
            patch,
            selection: vec![],
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Skip-worktree"), "{err}");
    assert_eq!(before.index, t.snapshot().await.index);
    assert!(!t.f.root.join("server/b").exists());
    t.f.git(&["sparse-checkout", "disable"]);
    assert!(!t.snapshot().await.features.sparse);
}

#[tokio::test]
async fn real_partial_clone_missing_blob_stays_missing_during_inspection() {
    let mut f = Fixture::new("sha1");
    f.write("secret", "absent content\n");
    f.git(&["add", "secret"]);
    f.git(&["commit", "-m", "base"]);
    f.git(&["config", "uploadpack.allowFilter", "true"]);
    let dest = f.home().join("partial");
    f.git(&[
        "clone",
        "--filter=blob:none",
        "--no-checkout",
        &format!("file://{}", f.root.display()),
        dest.to_str().unwrap(),
    ]);
    f.root = dest;
    let t = Test::new(f);
    let missing = || {
        t.f.git(&[
            "--no-lazy-fetch",
            "rev-list",
            "--objects",
            "--missing=print",
            "HEAD",
        ])
    };
    let before = missing();
    assert!(before.contains(&b'?'));
    let helper = t.f.home().join("fixture-upload");
    fs::write(
        &helper,
        b"#!/bin/sh\necho contacted >> \"$HOME/contact\"\nexec /usr/bin/git upload-pack \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    t.f.git(&[
        "config",
        "remote.origin.uploadpack",
        helper.to_str().unwrap(),
    ]);
    let state = t.snapshot().await;
    assert!(state.features.partial);
    let id = state.status.head.as_ref().unwrap().oid().unwrap().clone();
    let err = t
        .git
        .patch(
            &t.repo,
            Comparison::Commit {
                target: id,
                parent: None,
            },
            &Cancellation::default(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("object unavailable"), "{err}");
    assert_eq!(missing(), before);
    let contact = t.f.home().join("contact");
    assert!(!contact.exists(), "Inspection contacted the promisor");
    // A positive control proves the fixture detects an actual transfer.
    t.f.git(&["fetch", "origin", "main"]);
    assert!(contact.exists(), "Fixture missed an explicit fetch");
}

#[tokio::test]
async fn uninitialized_submodule_stays_absent_and_never_stages_as_a_directory() {
    let f = Fixture::new("sha1");
    f.write("root", "first");
    f.git(&["add", "root"]);
    f.git(&["commit", "-m", "base"]);
    let source = f.home().join("source");
    f.git(&["clone", f.root.to_str().unwrap(), source.to_str().unwrap()]);
    f.git(&[
        "submodule",
        "add",
        source.to_str().unwrap(),
        "vendor/component",
    ]);
    f.git(&["commit", "-am", "add module"]);
    f.git(&["submodule", "deinit", "-f", "--", "vendor/component"]);
    f.git(&["config", "submodule.recurse", "true"]);
    f.git(&[
        "update-index",
        "--cacheinfo",
        "160000,1111111111111111111111111111111111111111,vendor/component",
    ]);
    let t = Test::new(f);
    let state = t.snapshot().await;
    assert_eq!(
        state
            .features
            .modules
            .first_key_value()
            .unwrap()
            .1
            .index
            .as_ref()
            .unwrap()
            .short(),
        "111111111"
    );
    let p = t.patch("vendor/component", Side::Staged).await;
    assert!(
        p.text().contains("+Subproject commit 111111111"),
        "{}",
        p.text()
    );
    assert!(
        t.execute(Action::Stage {
            patch: p,
            selection: vec![]
        })
        .await
        .is_err()
    );
    assert_eq!(t.snapshot().await.index, state.index);
    assert!(!t.f.root.join("vendor/component/.git").exists());
}

#[tokio::test]
async fn canonical_lfs_pointer_is_recognized_without_tools_or_promisor_flags() {
    let f = Fixture::new("sha256");
    let pointer = |b: &str, size| {
        format!(
            "version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize {size}\n",
            b.repeat(64)
        )
    };
    f.git(&["config", "remote.inactive.promisor", "false"]);
    f.write(".gitattributes", "*.asset filter=lfs -text\n");
    f.write("image.asset", pointer("a", 4000));
    f.git(&["add", "-A"]);
    f.git(&["commit", "-m", "first"]);
    f.write("image.asset", pointer("b", 5924));
    let t = Test::new(f);
    let s = t.snapshot().await;
    assert!(!s.features.partial && !s.features.lfs_available);
    let patch = t.patch("image.asset", Side::Unstaged).await;
    assert_eq!(patch.lfs_size, Some(5924));
    assert!(patch.limitation.is_some());
    let lines = patch.changed_lines();
    assert!(
        patch
            .selected(&t.f.git(&["show", ":image.asset"]), &lines)
            .is_none()
    );
    let err = t
        .execute(Action::Stage {
            patch,
            selection: vec![],
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Install Git LFS"));
    assert_eq!(s.index, t.snapshot().await.index);
    t.f.write("image.asset", pointer("z", 1));
    let invalid = t.patch("image.asset", Side::Unstaged).await;
    assert_eq!(invalid.lfs_size, None);
    assert!(invalid.limitation.is_some());
}

#[tokio::test]
async fn review_headers_map_to_literal_paths_including_quoted_names() {
    use arbor_domain::patch::header_path;
    let f = Fixture::new("sha1");
    let paths = [
        "a b/test b/file",
        "two\nrows",
        "café",
        "left\tright",
        "a\"b",
        "back\\slash",
    ];
    for path in paths {
        f.write(path, "data\n");
    }
    f.git(&["add", "-A"]);
    let t = Test::new(f);
    for setting in ["true", "false"] {
        t.f.git(&["config", "core.quotePath", setting]);
        let patch = t
            .git
            .patch(&t.repo, Comparison::Staged, &Cancellation::default())
            .await
            .unwrap();
        let found: Vec<_> = patch.text().lines().filter_map(header_path).collect();
        assert_eq!(found.len(), paths.len(), "{}", patch.text());
        for p in paths {
            assert!(found.iter().any(|path| path.bytes() == p.as_bytes()));
        }
    }
}

#[tokio::test]
async fn every_multi_hunk_subset_preserves_unselected_lines_and_disk() {
    // Bits name edit records in canonical order. The oracle does not read Git output.
    let content = |bits: u8| {
        let mut out = String::new();
        for (n, group) in [
            &[(0, false, "old α"), (1, true, "new 🚲"), (2, true, "extra")][..],
            &[(3, false, "--- removed"), (4, true, "+++ replacement")],
            &[(5, false, "last"), (6, true, "updated")],
        ]
        .iter()
        .enumerate()
        {
            if n > 0 {
                for i in 0..10 {
                    out.push_str(&format!("bridge {n}.{i}\n"));
                }
            }
            for &(bit, plus, line) in *group {
                if (bits & (1 << bit) != 0) == plus {
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
        out
    };
    let path = "file with space\t.β";
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        t.f.write(path, content(0));
        t.f.git(&["add", "-A"]);
        t.f.git(&["commit", "-m", "original"]);
        t.f.write(path, content(127));
        for side in [Side::Unstaged, Side::Staged] {
            let reverse = side == Side::Staged;
            if reverse {
                t.f.git(&["add", "-A"]);
            }
            let index = t.f.git(&["show", &format!(":{path}")]);
            let id = t.f.git(&["rev-parse", &format!(":{path}")]);
            let oid = std::str::from_utf8(&id).unwrap().trim();
            let patch = t.patch(path, side).await;
            assert_eq!(patch.hunks.len(), 3);
            let changed = patch.changed_lines();
            assert_eq!(changed.len(), 7);
            for mask in 1..=127u8 {
                let selection = changed
                    .iter()
                    .enumerate()
                    .filter_map(|(n, i)| (mask & (1 << n) != 0).then_some(*i))
                    .collect::<Vec<_>>();
                let edit = patch.selected(&index, &selection).unwrap();
                let expected = content(if reverse { mask ^ 127 } else { mask });
                assert_eq!(
                    edit.desired,
                    expected.as_bytes(),
                    "{format} {side:?} {mask}"
                );
                if matches!(mask, 1 | 43 | 90 | 127) {
                    t.execute(Action::Stage {
                        patch: patch.clone(),
                        selection,
                    })
                    .await
                    .unwrap();
                    assert_eq!(t.f.git(&["show", &format!(":{path}")]), edit.desired);
                    assert_eq!(
                        fs::read(t.f.root.join(path)).unwrap(),
                        content(127).as_bytes()
                    );
                    t.f.git(&[
                        "update-index",
                        "--cacheinfo",
                        &format!("100644,{oid},{path}"),
                    ]);
                }
            }
            assert!(patch.selected(&index, &[0]).is_none());
        }
    }
}

#[tokio::test]
async fn remote_endpoints_are_independent_explicit_and_revalidated() {
    use arbor_app::{
        Answer, GitRead, Query,
        operations::{ReferenceEdit::*, Transfer},
    };
    let t = Test::new(Fixture::linear());
    let url = |name: &str| t.f.home().join(name).display().to_string();
    let fetch = url("fetch.git");
    let push = url("publish.git");
    let next = url("other.git");
    for u in [&fetch, &push, &next] {
        t.f.git(&["init", "--bare", u]);
    }
    let edit = async |op| t.execute(Action::Reference(op)).await;
    let token = Cancellation::default();
    let one = async || {
        t.git
            .remote_list(&t.repo, &token)
            .await
            .unwrap()
            .0
            .pop()
            .unwrap()
    };
    edit(RemoteAdd("origin".into(), fetch.clone()))
        .await
        .unwrap();
    let initial = one().await;
    assert!(initial.push.is_none());
    edit(RemotePush(initial.clone(), Some(push.clone())))
        .await
        .unwrap();
    assert!(
        edit(RemoteSet(initial.clone(), next.clone()))
            .await
            .is_err()
    );
    assert!(edit(RemoteRemove(initial.clone())).await.is_err());
    let separate = one().await;
    assert_eq!(separate.fetch, fetch);
    assert_eq!(separate.push.as_ref(), Some(&push));
    let state = t.snapshot().await;
    let plan = t
        .git
        .prepare(&state, Transfer::Publish, "origin", &token)
        .await
        .unwrap();
    assert_eq!(plan.url, push);
    let observed = GitRead::read(
        &t.git,
        Query::TestRemote(state.clone(), separate.clone(), true),
        Cancellation::default(),
    )
    .await
    .unwrap();
    assert!(matches!(observed,Answer::Observation(report) if report.contains(&push)));
    assert_eq!(state, t.snapshot().await);
    edit(RemoteRename(separate, "upstream".into()))
        .await
        .unwrap();
    let renamed = one().await;
    assert_eq!(renamed.name, "upstream");
    assert_eq!(renamed.push.as_ref(), Some(&push));
    edit(RemoteSet(renamed, next.clone())).await.unwrap();
    let changed = one().await;
    assert_eq!(changed.fetch, next);
    assert_eq!(changed.push.as_ref(), Some(&push));
    edit(RemotePush(changed, None)).await.unwrap();
    let inherited = one().await;
    assert!(inherited.push.is_none());
    assert_eq!(
        t.f.git(&["remote", "get-url", "--push", "upstream"]),
        format!("{next}\n").as_bytes()
    );
    t.f.git(&["remote", "set-url", "--add", "--push", "upstream", &push]);
    t.f.git(&["remote", "set-url", "--add", "--push", "upstream", &fetch]);
    assert!(edit(RemotePush(inherited, Some(next))).await.is_err());
    for u in [&fetch, &push] {
        assert!(t.f.git(&["--git-dir", u, "for-each-ref"]).is_empty());
    }
}

#[tokio::test]
async fn inspector_pins_identity_timestamp_and_full_message_to_selected_oid() {
    use arbor_app::{Answer, GitRead, Query};
    let t = Test::new(Fixture::linear());
    t.f.git(&[
        "commit",
        "--allow-empty",
        "--author",
        "Guest Author <guest@example.invalid>",
        "-m",
        "New subject",
        "-m",
        "Body line 1\nBody line 2 🚲",
    ]);
    let snapshot = t.snapshot().await;
    let id = snapshot
        .status
        .head
        .as_ref()
        .unwrap()
        .oid()
        .unwrap()
        .clone();
    t.f.git(&["commit", "--allow-empty", "-m", "Newer commit"]);
    let Answer::CommitInfo(details) = GitRead::read(
        &t.git,
        Query::CommitInfo(t.repo.clone(), id.clone()),
        Cancellation::default(),
    )
    .await
    .unwrap() else {
        panic!("missing detail")
    };
    assert_eq!(details.id, id);
    assert_eq!(details.author, "Guest Author <guest@example.invalid>");
    assert!(details.committer.starts_with("Jamie Lee"));
    assert!(matches!(
        details.authored.as_str(),
        "2026-01-01T00:00:00+00:00" | "2026-01-01T00:00:00Z"
    ));
    assert_eq!(
        details.message,
        "New subject\n\nBody line 1\nBody line 2 🚲"
    );
}

#[tokio::test]
async fn transformed_diffs_are_inspection_only_and_leave_review_canonical() {
    use arbor_domain::patch::DiffOptions;
    let t = Test::new(Fixture::new("sha1"));
    let original = (0..50).map(|i| format!("line {i}\n")).collect::<String>();
    t.f.write("text", &original);
    t.f.git(&["add", "-A"]);
    t.f.git(&["commit", "-m", "base"]);
    t.f.write("text", original.replace("line 25", "line     25"));
    let canonical = t.patch("text", Side::Unstaged).await;
    assert!(!canonical.text().contains("line 40"));
    let c = Cancellation::default();
    for options in [
        DiffOptions {
            expanded: true,
            ignore_space: false,
        },
        DiffOptions {
            expanded: false,
            ignore_space: true,
        },
    ] {
        let display = t
            .git
            .display_patch(&t.repo, canonical.comparison.clone(), options, &c)
            .await
            .unwrap();
        assert_eq!(display.disk, canonical.disk);
        assert!(display.limitation.is_some());
        assert!(
            display
                .selected(original.as_bytes(), &display.changed_lines())
                .is_none()
        );
        if options.expanded {
            assert!(display.text().contains("line 40"))
        } else {
            assert!(display.raw.is_empty());
            assert!(display.text().contains("ignored"))
        }
        assert!(
            t.git
                .display_patch(&t.repo, Comparison::Staged, options, &c)
                .await
                .is_err()
        );
    }
    assert_eq!(canonical, t.patch("text", Side::Unstaged).await);
    assert_eq!(t.f.git(&["show", ":text"]), original.as_bytes());
}

#[tokio::test]
async fn configured_ssh_signer_signs_the_reviewed_tree_with_a_disposable_key() {
    let t = Test::new(Fixture::mixed("sha1"));
    t.f.configure_ssh_signer();
    let before = t.snapshot().await;
    assert!(before.identity.as_ref().unwrap().signing_enabled());
    let tree = t.f.git(&["write-tree"]);
    let parent = t.f.git(&["rev-parse", "HEAD"]);
    let plan = Plan::new(before, approve(&t.git, &t.repo).await);
    t.f.git(&["config", "color.ui", "false"]);
    t.git.execute(plan, t.db.clone()).await.unwrap();
    t.f.git(&["verify-commit", "HEAD"]);
    assert_eq!(tree, t.f.git(&["rev-parse", "HEAD^{tree}"]));
    assert_eq!(parent, t.f.git(&["rev-parse", "HEAD^"]));
    assert_eq!(
        t.f.git(&["log", "-1", "--format=%G? %GS"]),
        b"G jamie@example.invalid\n"
    );
    assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Applied");
}

#[tokio::test]
async fn audit_reopens_after_process_exit_without_adopting_or_replaying_protections() {
    use arbor_app::{GitRead, operations::Backup};
    use arbor_domain::RepoPath;

    // Re-enter this exact test in a separate process. Exit without dropping
    // database handles or releasing the writer lease in Rust.
    const ROOT: &str = "ARBOR_TEST_AUDIT_HOME";
    if let Some(root) = std::env::var_os(ROOT) {
        let home = std::path::PathBuf::from(root);
        assert_eq!(
            fs::read(home.join("arbor-test-instance")).unwrap(),
            b"disposable audit fixture"
        );
        let db = Database::open(&home.join("store")).unwrap();
        let repo = Arc::new(inspect(&home.join("atlas")).unwrap());
        let runner = Runner::isolated(&home).unwrap();
        let snapshot = runner
            .snapshot(repo.clone(), &Cancellation::default())
            .await
            .unwrap();
        let head = snapshot
            .status
            .head
            .as_ref()
            .unwrap()
            .oid()
            .unwrap()
            .clone();
        let plan = Plan::new(Arc::new(snapshot), approve(&runner, &repo).await);
        let (id, _guard) = db.begin(&plan).unwrap();
        assert_eq!(id, 1);
        let phase = std::env::var("ARBOR_TEST_PHASE").unwrap();
        db.phase(id, &phase, None, false).unwrap();
        if phase != "Validating" {
            let name = "refs/arbor/recovery/1";
            let result = std::process::Command::new("/usr/bin/git")
                .env_clear()
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("HOME", &home)
                .current_dir(home.join("atlas"))
                .args(["update-ref", name, head.full(), ""])
                .status()
                .unwrap();
            assert!(result.success());
            if phase == "Protecting" {
                let file = format!("copy-1-{}", "a".repeat(64));
                fs::write(home.join("store").join(file), b"incomplete").unwrap();
            } else {
                db.record_ref(id, name, &head).unwrap();
                db.protect(
                    &repo,
                    Backup {
                        operation: id,
                        path: &RepoPath::new(b"saved").unwrap(),
                        mode: 0o100644,
                        data: b"previous",
                    },
                )
                .unwrap();
            }
        }
        std::process::exit(73);
    }
    for phase in ["Validating", "Protecting", "Running", "Reconciling"] {
        let f = Fixture::mixed("sha1");
        let before = f.git(&["rev-parse", "HEAD"]);
        let index = f.git(&["ls-files", "--stage", "-z"]);
        fs::write(
            f.home().join("arbor-test-instance"),
            b"disposable audit fixture",
        )
        .unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "audit_reopens_after_process_exit_without_adopting_or_replaying_protections",
                "--nocapture",
            ])
            .env(ROOT, f.home())
            .env("ARBOR_TEST_PHASE", phase)
            .output()
            .unwrap();
        assert_eq!(
            child.status.code(),
            Some(73),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        let t = Test::new(f);
        let audit = || async {
            let observed = t
                .git
                .recovery_refs(&t.repo, &Cancellation::default())
                .await
                .unwrap();
            t.db.audit(&t.repo, observed).unwrap().notices
        };
        let warnings = audit().await;
        assert!(
            warnings
                .iter()
                .any(|n| n.contains("Interrupted operation #1"))
        );
        assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Interrupted");
        assert_eq!(before, t.f.git(&["rev-parse", "HEAD"]));
        assert_eq!(index, t.f.git(&["ls-files", "--stage", "-z"]));
        if phase == "Protecting" {
            assert_eq!(warnings.len(), 3);
            assert_eq!(audit().await.len(), 2);
            assert!(t.db.archives(&t.repo).unwrap().is_empty());
            assert_eq!(before, t.f.git(&["rev-parse", "refs/arbor/recovery/1"]));
        } else {
            assert_eq!(warnings.len(), 1);
            assert!(audit().await.is_empty());
            if phase != "Validating" {
                let saved = t.db.archives(&t.repo).unwrap();
                let copy = saved.iter().find(|a| a.path.is_some()).unwrap();
                assert_eq!(t.db.read_copy(&t.repo, copy.id).unwrap(), b"previous");
                fs::write(t.f.home().join("store").join(&copy.locator), b"short").unwrap();
                t.f.git(&["update-ref", "-d", "refs/arbor/recovery/1"]);
                assert_eq!(audit().await.len(), 2);
                assert!(t.db.read_copy(&t.repo, copy.id).is_err());
            }
        }
        let (_, guard) =
            t.db.begin(&Plan::new(
                t.snapshot().await,
                approve(&t.git, &t.repo).await,
            ))
            .unwrap();
        assert!(t.db.audit(&t.repo, Default::default()).is_err());
        assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Validating");
        drop(guard);
    }
}

#[tokio::test]
async fn publish_as_an_explicit_remote_branch_tracks_only_after_verified_creation() {
    use arbor_app::operations::Transfer;
    let t = Test::new(Fixture::mixed("sha1"));
    let dest = t.f.home().join("shared.git");
    let url = dest.to_str().unwrap();
    t.f.git(&["init", "--bare", url]);
    t.f.git(&["remote", "add", "origin", url]);
    let state = t.snapshot().await;
    let cancel = Cancellation::default();
    let prepare = async |name: &str| {
        t.git
            .prepare_target(&state, Transfer::Publish, "origin", Some(name), &cancel)
            .await
    };
    for bad in [
        "-option",
        "refs/heads/other",
        "HEAD",
        "bad..name",
        "one:two",
        "/abs",
        "",
    ] {
        assert!(prepare(bad).await.is_err());
    }
    let plan = prepare("shared/preview").await.unwrap();
    assert!(plan.previous.is_none());
    assert_eq!(plan.target, "shared/preview");
    let tip = t.f.git(&["rev-parse", "HEAD"]);
    let local = t.f.git(&["symbolic-ref", "HEAD"]);
    t.f.git(&["push", "origin", "HEAD:refs/heads/shared/preview"]);
    t.f.git(&["update-ref", "-d", "refs/remotes/origin/shared/preview"]);
    assert!(t.execute(Action::Transfer(plan)).await.is_err());
    assert!(t.snapshot().await.status.upstream.is_none());
    let plan = prepare("shared/verified").await.unwrap();
    t.execute(Action::Transfer(plan)).await.unwrap();
    assert_eq!(
        tip,
        t.f.git(&["rev-parse", "refs/remotes/origin/shared/verified"])
    );
    assert_eq!(local, t.f.git(&["symbolic-ref", "HEAD"]));
    let after = t.snapshot().await;
    assert_eq!(
        after.status.upstream.clone().unwrap_or_default(),
        b"origin/shared/verified"
    );
    let list = String::from_utf8(t.f.git(&["ls-remote", "--heads", "origin"])).unwrap();
    assert_eq!(list.lines().count(), 2);
    assert!(list.contains("refs/heads/shared/verified"));
}

#[tokio::test]
async fn external_sequence_fails_closed_on_pending_editor_or_moved_original_branch() {
    use arbor_app::operations::Integration;
    let t = Test::new(Fixture::conflicting());
    let s = t.snapshot().await;
    assert!(s.skip_allowed() && !s.continue_allowed());
    let todo = t
        .repo
        .git_dir
        .canonical
        .join("rebase-merge/git-rebase-todo");
    let initial = fs::read(&todo).unwrap();
    let stop = s.rebase_stop.as_ref().unwrap();
    let current = stop.original.as_ref().unwrap().full();
    fs::write(&todo, format!("reword {current} new instruction\n")).unwrap();
    let changed = t.snapshot().await;
    assert!(changed.rebase_stop.as_ref().unwrap().blocked.is_some());
    assert!(!changed.skip_allowed() && !changed.continue_allowed());
    assert!(
        t.execute(Action::Integrate(Integration::Skip))
            .await
            .is_err()
    );
    fs::write(&todo, initial).unwrap();
    t.f.git(&["update-ref", "refs/heads/fix/retry-cap", "main", current]);
    for step in [Integration::Abort, Integration::Skip] {
        let err = t.execute(Action::Integrate(step)).await.unwrap_err();
        assert!(err.to_string().contains("original branch moved"), "{err}");
    }
    let after = t.snapshot().await;
    assert_eq!(s.status, after.status);
    assert_eq!(s.index, after.index);
    assert_eq!(s.operation, after.operation);
    assert_eq!(
        t.f.git(&["rev-parse", "main"]),
        t.f.git(&["rev-parse", "fix/retry-cap"])
    );
}

#[tokio::test]
async fn attribution_pages_keep_literal_path_snapshot_and_line_numbers() {
    use arbor_domain::{
        RepoPath,
        history::{TRACE_PAGE, Trace},
    };
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        let path = ":(glob) odd [ab].txt";
        let content = (1..=601).map(|i| format!("line {i}\n")).collect::<String>();
        t.f.write(path, content);
        t.f.git(&["add", "-A"]);
        t.f.git(&["commit", "-m", "Add literal path"]);
        let token = Cancellation::default();
        let s = t.snapshot().await;
        let id = s.status.head.as_ref().unwrap().oid().unwrap().clone();
        t.f.write(path, "replaced\n");
        t.f.git(&["commit", "-am", "Replace contents"]);
        for offset in [0, TRACE_PAGE, TRACE_PAGE * 2, TRACE_PAGE * 3] {
            let query = Trace {
                path: RepoPath::new(path.as_bytes()).unwrap(),
                id: id.clone(),
                blame: true,
                offset,
            };
            let page = t.git.trace(&t.repo, query, &token).await.unwrap();
            assert_eq!(page.rows.len(), TRACE_PAGE.min(601 - offset));
            assert_eq!(page.more, offset + TRACE_PAGE < 601);
            for (i, row) in page.rows.iter().enumerate() {
                let n = i + offset + 1;
                assert_eq!(row.original_line, Some(n));
                assert!(row.boundary);
                assert_eq!(row.id, id);
                assert_eq!(row.text, format!("line {n}"));
            }
        }
    }
}

#[tokio::test]
async fn history_uses_git_abbreviations_in_graph_and_filtered_pages() {
    use arbor_domain::history::graph_digits;
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        t.f.write("notes", "initial\n");
        t.f.git(&["add", "notes"]);
        t.f.git(&["commit", "-m", "Seed notes"]);
        t.f.write("notes", "later\n");
        t.f.git(&["commit", "-am", "Extend notes"]);
        t.f.git(&["config", "core.abbrev", "18"]);
        let tip = commit_id(&t, "HEAD");
        let token = Cancellation::default();
        for query in ["", "path:notes", "author:jamie notes"] {
            let page = t
                .git
                .search_page(&t.repo, std::slice::from_ref(&tip), 0, query, &token)
                .await
                .unwrap();
            assert_eq!(page.commits.len(), 2);
            for commit in &page.commits {
                let expected = t.f.git(&["rev-parse", "--short=9", commit.id.full()]);
                assert_eq!(commit.abbreviation_len, expected.trim_ascii().len());
                assert!(
                    commit
                        .id
                        .full()
                        .as_bytes()
                        .starts_with(expected.trim_ascii())
                );
            }
            let mut displayed = page.commits;
            displayed[0].abbreviation_len = 17;
            assert_eq!(graph_digits(&displayed), 17);
            let same = displayed[0].clone();
            displayed.push(same);
            assert_eq!(graph_digits(&displayed), 17);
            // Synthetic display records stand in for pages received at
            // different times. No abbreviated ID is used to address Git.
            displayed[0].id = arbor_domain::Oid::parse(&[b'1'; 40]).unwrap();
            displayed[1].id =
                arbor_domain::Oid::parse(format!("{}2", "1".repeat(39)).as_bytes()).unwrap();
            assert_eq!(graph_digits(&displayed), 40);
        }
    }
}

#[tokio::test]
async fn graph_edges_cross_pages_and_multiple_bases_require_explicit_comparison() {
    use arbor_domain::{
        Oid, RepoPath,
        history::{Lanes, Trace},
    };
    let f = Fixture::linear();
    f.add_graph();
    f.git(&[
        "tag",
        "-a",
        "milestone",
        "-m",
        "History sample",
        "history-248",
    ]);
    let t = Test::new(f);
    let token = Cancellation::default();
    let id = |name: &str| Oid::parse(t.f.git(&["rev-parse", name]).trim_ascii()).unwrap();
    let tip = id("history-248");
    let expected =
        String::from_utf8(t.f.git(&["rev-list", "--parents", "--topo-order", "history-248"]))
            .unwrap();
    let mut lanes = Lanes::default();
    let mut rows = vec![];
    let mut crossings = 0;
    for offset in [0, 200] {
        let page = t
            .git
            .search_page(&t.repo, std::slice::from_ref(&tip), offset, "", &token)
            .await
            .unwrap();
        assert_eq!(page.finished, offset > 0);
        for item in page.commits {
            let before = lanes.0.clone();
            let node = lanes.advance(&item.id, &item.parents);
            for (old, new) in node.continuations.iter().enumerate() {
                if let Some(to) = new {
                    assert_eq!(before[old], lanes.0[*to]);
                } else {
                    assert_eq!(before[old], item.id);
                }
            }
            for (p, at) in item.parents.iter().zip(node.parents) {
                assert_eq!(p, &lanes.0[at]);
            }
            rows.push(
                std::iter::once(&item.id)
                    .chain(&item.parents)
                    .map(Oid::full)
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        if offset == 0 {
            crossings = lanes.0.len();
        }
    }
    assert!(crossings >= 2 && lanes.0.is_empty());
    assert_eq!(rows.len(), 248);
    assert_eq!(rows.join("\n"), expected.trim_end());
    assert_eq!(rows[0].split_whitespace().count(), 4);
    for (a, b, reason) in [
        ("history-249", "history-250", "Ambiguous"),
        ("main", "history-248", "No common"),
    ] {
        let err = t
            .git
            .fork_point(&t.repo, &id(a), &id(b), &token)
            .await
            .unwrap_err();
        assert!(err.to_string().contains(reason), "{err}");
    }
    let linear = id("history-248^1");
    let mut files = vec![];
    for offset in [0, 200] {
        let q = Trace {
            id: linear.clone(),
            path: RepoPath::new(b"after.txt").unwrap(),
            blame: false,
            offset,
        };
        let page = t.git.trace(&t.repo, q, &token).await.unwrap();
        assert_eq!(page.more, offset == 0);
        files.extend(page.rows.into_iter().map(|row| row.id));
    }
    assert_eq!(files.len(), 245);
    assert_eq!(files[200], id("history-248^1~200"));
    assert_eq!(files.last(), Some(&id("history-248^1~244")));
}

#[tokio::test]
async fn stale_review_cannot_approve_a_newer_index_even_with_a_fresh_snapshot() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let stale = staged(&t.git, &t.repo).await;
        let before = t.f.git(&["rev-parse", "HEAD"]);
        t.f.git(&["add", "README.md"]);
        let new = t.f.git(&["ls-files", "-s", "-z"]);
        for action in [
            Action::Commit {
                message: "Commit".into(),
                reviewed: stale.clone(),
            },
            Action::Amend {
                message: "Amend".into(),
                reviewed: stale,
            },
        ] {
            let err = t.execute(action).await.unwrap_err();
            assert!(err.to_string().contains("preview changed"), "{err}");
        }
        let err = t
            .execute(Action::Commit {
                message: "  \n\nOnly body".into(),
                reviewed: staged(&t.git, &t.repo).await,
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Enter a commit message"), "{err}");
        assert_eq!(t.f.git(&["rev-parse", "HEAD"]), before);
        assert_eq!(t.f.git(&["ls-files", "-s", "-z"]), new);
        assert!(t.f.git(&["for-each-ref", "refs/arbor"]).is_empty());
    }
}

// The interrupted process can exit before its Git wrapper does. Wait for
// ownership to pass to Recovery without preemptively updating Activity.
async fn audit_after_exit(
    db: &Database,
    git: &Runner,
    repo: &Checkout,
) -> arbor_app::operations::RecoveryAudit {
    use arbor_app::GitRead;
    use std::time::Duration;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let refs = git
                .recovery_refs(repo, &Cancellation::default())
                .await
                .unwrap();
            match db.audit(repo, refs) {
                Ok(audit) => return audit,
                Err(error) if error.is::<arbor_app::operations::RepositoryBusy>() => {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
                Err(error) => panic!("Recovery failed: {error:#}"),
            }
        }
    })
    .await
    .expect("writer never released the checkout")
}

#[tokio::test]
async fn abrupt_exit_after_real_git_commit_preserves_exact_tree_and_draft() {
    use arbor_app::store::Store;
    const HOME: &str = "ARBOR_COMMIT_EXIT_FIXTURE";
    if let Some(dir) = std::env::var_os(HOME) {
        let home = std::path::PathBuf::from(dir);
        assert_eq!(
            fs::read(home.join("fixture")).unwrap(),
            b"disposable commit receipt test"
        );
        let repo = Arc::new(inspect(&home.join("atlas")).unwrap());
        let db = Arc::new(Database::open(&home.join("db")).unwrap());
        db.draft(&repo, b"main", Some((1, "Pending confirmation".into())))
            .unwrap();
        let git = Runner::new(Fixture::launcher(), home.clone()).unwrap();
        let snapshot = git
            .snapshot(repo.clone(), &Cancellation::default())
            .await
            .unwrap();
        let plan = Plan::new(Arc::new(snapshot), approve(&git, &repo).await);
        // The wrapper has waited for Git's success. Terminate before the
        // command channel can return that success to the journal writer.
        support::exit_during_write(git.execute(plan, db), &home.join("committed"), 76).await
    }
    for format in ["sha1", "sha256"] {
        let f = Fixture::mixed(format);
        let tree = f.git(&["write-tree"]);
        let parent = f.git(&["rev-parse", "HEAD"]);
        let disk = fs::read(f.root.join("src/http/retry.rs")).unwrap();
        fs::write(f.home().join("fixture"), b"disposable commit receipt test").unwrap();
        f.git_script(
            br#"#!/bin/sh
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
/usr/bin/git "$@" || exit $?
for arg in "$@"; do
    if [ "$arg" = commit ]; then
        : > "$HOME/committed"
        sleep 0.4
        break
    fi
done
"#,
        );
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "abrupt_exit_after_real_git_commit_preserves_exact_tree_and_draft",
                "--nocapture",
            ])
            .env(HOME, f.home())
            .output()
            .unwrap();
        assert_eq!(
            child.status.code(),
            Some(76),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        let repo = inspect(&f.root).unwrap();
        let runner = Runner::isolated(f.home()).unwrap();
        for attempt in 0..2 {
            let db = Database::open(&f.home().join("db")).unwrap();
            let warnings = audit_after_exit(&db, &runner, &repo).await.notices;
            assert_eq!(
                warnings.iter().any(|w| w.contains("Interrupted operation")),
                attempt == 0
            );
            let entries = db.activity(&repo).unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].phase, "Interrupted");
            assert_eq!(
                db.draft(&repo, b"main", None).unwrap().1,
                "Pending confirmation"
            );
            assert_eq!(f.git(&["rev-parse", "HEAD^"]), parent);
            assert_eq!(f.git(&["rev-parse", "HEAD^{tree}"]), tree);
            assert_eq!(f.git(&["write-tree"]), tree);
            assert_eq!(fs::read(f.root.join("src/http/retry.rs")).unwrap(), disk);
        }
    }
}

#[tokio::test]
async fn removal_refuses_bytes_hidden_by_clean_filters_and_nested_metadata() {
    use arbor_app::{
        operations::TreeAction::Remove,
        store::{Local, Store},
    };
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        f.write("src/data", "saved\n");
        f.write(".gitattributes", "src/data text eol=lf\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "base"]);
        f.git(&["worktree", "add", "-b", "sibling", "../peer", "main"]);
        let t = Test::new(f);
        let item = t
            .git
            .trees(&t.repo, &Cancellation::default())
            .await
            .unwrap()
            .remove(1);
        let path = &item.path;
        let sibling = Arc::new(inspect(path).unwrap());
        t.db.library(Local::Remember(sibling, true)).unwrap();
        let clean = || {
            assert_eq!(
                t.f.git(&[
                    "-C",
                    path.to_str().unwrap(),
                    "status",
                    "--porcelain=v2",
                    "--ignored",
                    "--untracked-files=all",
                    "-z"
                ]),
                Vec::<u8>::new()
            )
        };
        fs::write(path.join("src/data"), b"saved\r\n").unwrap();
        t.f.git(&[
            "-C",
            path.to_str().unwrap(),
            "add",
            "--renormalize",
            "src/data",
        ]);
        clean();
        let action = || Action::Tree(Remove(item.clone()));
        assert!(
            t.execute(action()).await.is_err(),
            "checkout with different on-disk bytes was removed"
        );
        assert_eq!(fs::read(path.join("src/data")).unwrap(), b"saved\r\n");
        fs::write(path.join("src/data"), b"saved\n").unwrap();
        t.f.git(&[
            "-C",
            path.to_str().unwrap(),
            "add",
            "--renormalize",
            "src/data",
        ]);
        let nested = path.join("src/.git");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("local"), "private").unwrap();
        clean();
        assert!(t.execute(action()).await.is_err());
        assert_eq!(fs::read(nested.join("local")).unwrap(), b"private");
        fs::remove_file(nested.join("local")).unwrap();
        fs::remove_dir(nested).unwrap();
        t.execute(action()).await.unwrap();
        assert!(!path.exists());
        assert_eq!(
            t.f.git(&["rev-parse", "refs/heads/sibling"]),
            t.f.git(&["rev-parse", "HEAD"])
        );
    }
}

#[tokio::test]
async fn restore_dropped_stash_after_restart_keeps_all_parents_and_does_not_apply() {
    use arbor_app::operations::StashAction::*;
    for format in ["sha1", "sha256"] {
        let mut t = Test::new(Fixture::mixed(format));
        let initial = t.snapshot().await;
        let index = t.f.git(&["write-tree"]);
        let trace = fs::read(t.f.root.join("fixtures/trace.json")).unwrap();
        t.execute(Action::Stash(Save(
            t.preview("keep all versions", true).await,
        )))
        .await
        .unwrap();
        let token = Cancellation::default();
        let original = t.git.stashes(&t.repo, &token).await.unwrap().remove(0);
        assert_eq!(original.parents.len(), 3);
        let op = t
            .execute(Action::Stash(Drop(original.clone())))
            .await
            .unwrap()
            .id;
        assert!(t.git.stashes(&t.repo, &token).await.unwrap().is_empty());
        if format == "sha256" {
            t.f.write("README.md", "new unrelated edit\n");
            t.f.git(&["stash", "push", "-m", "later"]);
        }
        t.db = Arc::new(Database::open(&t.f.home().join("store")).unwrap());
        let entry =
            t.db.activity(&t.repo)
                .unwrap()
                .into_iter()
                .find(|e| e.id == op)
                .unwrap();
        let saved = entry.dropped_stash.unwrap();
        assert_eq!(saved, original.id);
        let before = t.git.stashes(&t.repo, &token).await.unwrap();
        let restore = || Action::RestoreStash {
            operation: op,
            object: saved.clone(),
        };
        // Prove this is a reflog-only recovery even with unrelated changes.
        t.f.write("local.txt", "new file\n");
        t.f.git(&["add", "local.txt"]);
        t.f.write("local.txt", "newer file\n");
        let dirty = t.snapshot().await;
        let local_tree = t.f.git(&["write-tree"]);
        let receipt = t.execute(restore()).await.unwrap();
        assert!(receipt.verified);
        let now = t.snapshot().await;
        assert_eq!(now.index, dirty.index);
        assert_eq!(now.status.head, dirty.status.head);
        assert_eq!(now.status.changes, dirty.status.changes);
        assert_eq!(t.f.git(&["write-tree"]), local_tree);
        assert_eq!(
            fs::read(t.f.root.join("local.txt")).unwrap(),
            b"newer file\n"
        );
        assert!(!t.f.root.join("fixtures/trace.json").exists());
        let after = t.git.stashes(&t.repo, &token).await.unwrap();
        assert_eq!(after[0].id, original.id);
        assert_eq!(after[0].parents, original.parents);
        assert_eq!(after.len(), before.len() + 1);
        for (a, b) in after[1..].iter().zip(&before) {
            assert_eq!(a.id, b.id);
        }
        assert!(t.execute(restore()).await.is_err());
        assert_eq!(t.git.stashes(&t.repo, &token).await.unwrap(), after);
        t.f.git(&["stash", "push", "-m", "local edits"]);
        t.execute(Action::Stash(Apply(
            Arc::new(
                t.git
                    .stash_apply_review(
                        t.snapshot().await.as_ref(),
                        &after[0],
                        &Cancellation::default(),
                    )
                    .await
                    .unwrap(),
            ),
            true,
        )))
        .await
        .unwrap();
        assert_eq!(t.f.git(&["write-tree"]), index);
        assert_eq!(t.snapshot().await.status.changes, initial.status.changes);
        assert_eq!(
            fs::read(t.f.root.join("fixtures/trace.json")).unwrap(),
            trace
        );
        assert_eq!(
            t.f.git(&["rev-parse", &format!("refs/arbor/recovery/{op}")]),
            format!("{}\n", saved.full()).as_bytes()
        );
    }
}

#[tokio::test]
async fn restore_stash_refuses_wrong_protection_and_indirect_target() {
    use arbor_app::operations::StashAction::*;
    let t = Test::new(Fixture::mixed("sha1"));
    t.execute(Action::Stash(Save(t.preview("save", true).await)))
        .await
        .unwrap();
    let item = t
        .git
        .stashes(&t.repo, &Cancellation::default())
        .await
        .unwrap()
        .remove(0);
    let op = t
        .execute(Action::Stash(Drop(item.clone())))
        .await
        .unwrap()
        .id;
    let name = format!("refs/arbor/recovery/{op}");
    let old = t.f.git(&["rev-parse", "HEAD"]);
    let restore = || Action::RestoreStash {
        operation: op,
        object: item.id.clone(),
    };
    t.f.git(&["symbolic-ref", "refs/stash", "refs/heads/fix/retry-cap"]);
    assert!(t.execute(restore()).await.is_err());
    assert_eq!(t.f.git(&["rev-parse", "HEAD"]), old);
    t.f.git(&["symbolic-ref", "--delete", "refs/stash"]);
    t.f.git(&["update-ref", &name, "HEAD"]);
    assert!(t.execute(restore()).await.is_err());
    t.f.git(&["update-ref", "-d", &name]);
    assert!(t.execute(restore()).await.is_err());
    assert_eq!(t.f.git(&["rev-parse", "HEAD"]), old);
    assert!(t.f.git(&["stash", "list"]).is_empty());
}

#[tokio::test]
async fn removal_preserves_link_target_and_refuses_changed_lock_or_missing_checkout() {
    use arbor_app::{
        operations::TreeAction::{Lock, Remove},
        store::{Local, Store},
    };
    let f = Fixture::new("sha256");
    let outside = f.home().join("outside");
    fs::write(&outside, "keep").unwrap();
    std::os::unix::fs::symlink(&outside, f.root.join("pointer")).unwrap();
    f.write("nested/empty", "");
    f.write("nested/run\n\ttool", "#!/bin/sh\n");
    fs::set_permissions(
        f.root.join("nested/run\n\ttool"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    fs::write(f.root.join("binary"), vec![0; 200_000]).unwrap();
    f.git(&["add", "-A"]);
    f.git(&["commit", "-m", "files"]);
    f.git(&["worktree", "add", "-b", "other", "../other", "main"]);
    f.git(&["worktree", "lock", "--reason", "drive\tone", "../other"]);
    let t = Test::new(f);
    let token = Cancellation::default();
    let tree = || async { t.git.trees(&t.repo, &token).await.unwrap().remove(1) };
    let first = tree().await;
    assert_eq!(first.lock_reason.as_deref(), Some("drive\\tone"));
    t.db.library(Local::Remember(
        Arc::new(inspect(&first.path).unwrap()),
        true,
    ))
    .unwrap();
    t.f.git(&["worktree", "unlock", "../other"]);
    t.f.git(&["worktree", "lock", "--reason", "drive two", "../other"]);
    assert!(t.execute(Action::Tree(Lock(first, false))).await.is_err());
    let locked = tree().await;
    assert_eq!(locked.lock_reason.as_deref(), Some("drive two"));
    t.execute(Action::Tree(Lock(locked, false))).await.unwrap();
    let item = tree().await;
    let offline = t.f.home().join("offline");
    fs::rename(&item.path, &offline).unwrap();
    let unavailable = tree().await;
    assert!(unavailable.prunable && unavailable.prune_reason.is_some());
    assert!(t.execute(Action::Tree(Remove(item.clone()))).await.is_err());
    assert!(t.execute(Action::Tree(Remove(unavailable))).await.is_err());
    fs::rename(offline, &item.path).unwrap();
    let path = item.path.clone();
    t.execute(Action::Tree(Remove(item))).await.unwrap();
    assert!(!path.exists());
    assert_eq!(fs::read(outside).unwrap(), b"keep");
}

#[tokio::test]
async fn stash_save_requires_preview_of_current_files_and_preserves_excluded_paths() {
    use arbor_app::operations::StashAction::Save;
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let all = t.preview("all", true).await;
        assert_eq!(all.paths, 4);
        assert!(all.listing.contains("Untracked") && all.listing.contains("fixtures/trace.json"));
        assert!(all.listing.contains("Staged + edited"));
        assert_eq!(all.listing.matches("src/http/retry.rs").count(), 1);
        let before = t.snapshot().await;
        let index = t.f.git(&["write-tree"]);
        t.f.write("fixtures/trace.json", "[]\n");
        assert_eq!(before.status, t.snapshot().await.status);
        let result = t
            .git
            .execute(Plan::new(before, Action::Stash(Save(all))), t.db.clone())
            .await;
        assert!(result.is_err());
        assert_eq!(t.f.git(&["write-tree"]), index);
        assert_eq!(t.f.git(&["stash", "list"]), b"");
        let tracked = t.preview("tracked", false).await;
        assert_eq!(tracked.paths, 3);
        assert!(!tracked.listing.contains("fixtures"));
        t.f.write("README.md", "later!\n");
        assert!(t.execute(Action::Stash(Save(tracked))).await.is_err());
        assert_eq!(t.f.git(&["stash", "list"]), b"");
        let tracked = t.preview("tracked", false).await;
        t.execute(Action::Stash(Save(tracked))).await.unwrap();
        assert_eq!(t.f.git(&["show", "refs/stash:README.md"]), b"later!\n");
        assert_eq!(t.f.git(&["rev-parse", "refs/stash^2^{tree}"]), index);
        assert_eq!(
            fs::read(t.f.root.join("fixtures/trace.json")).unwrap(),
            b"[]\n"
        );
        let only = t.preview("remaining", true).await;
        assert_eq!(only.paths, 1);
        t.execute(Action::Stash(Save(only))).await.unwrap();
        assert_eq!(
            t.f.git(&["show", "refs/stash^3:fixtures/trace.json"]),
            b"[]\n"
        );
        assert!(t.snapshot().await.status.changes.is_empty());
    }
}
#[tokio::test]
async fn stash_save_refuses_an_indirect_stash_ref() {
    use arbor_app::operations::StashAction::Save;
    let t = Test::new(Fixture::mixed("sha1"));
    t.f.git(&["symbolic-ref", "refs/stash", "refs/heads/main"]);
    let before = t.f.git(&["rev-parse", "main"]);
    let tree = t.f.git(&["write-tree"]);
    let preview = t.preview("leave intact", true).await;
    assert!(t.execute(Action::Stash(Save(preview))).await.is_err());
    assert_eq!(before, t.f.git(&["rev-parse", "main"]));
    assert_eq!(tree, t.f.git(&["write-tree"]));
    assert_eq!(
        fs::read(t.f.root.join("README.md")).unwrap(),
        b"Atlas draft\n"
    );
    assert_eq!(
        t.f.git(&["symbolic-ref", "refs/stash"]),
        b"refs/heads/main\n"
    );
}

#[tokio::test]
async fn worktree_starts_at_exact_historical_commit_and_rejects_noncommits() {
    use arbor_app::operations::TreeAction::Create;
    use arbor_domain::Oid;
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        f.write("file", "first");
        f.git(&["add", "file"]);
        f.git(&["commit", "-m", "one"]);
        f.git(&["tag", "-a", "release", "-m", "annotated"]);
        f.write("file", "second");
        f.git(&["commit", "-am", "two"]);
        f.write("file", "third");
        let t = Test::new(f);
        let path = t.repo.root.canonical.parent().unwrap().join("old checkout");
        let action = |id| Action::Tree(Create(path.clone(), "inspect/one".into(), id));
        let rev = |name| Oid::parse(t.f.git(&["rev-parse", name]).trim_ascii()).unwrap();
        let commit = rev("HEAD^");
        let mut invalid = vec![
            rev("release"),
            rev("HEAD:file"),
            rev("HEAD^{tree}"),
            Oid::parse("1".repeat(commit.full().len()).as_bytes()).unwrap(),
        ];
        if format == "sha256" {
            invalid.push(Oid::parse(&commit.full().as_bytes()[..40]).unwrap());
        }
        let before = t.f.git(&["show-ref"]);
        let tree = t.f.git(&["write-tree"]);
        for id in invalid {
            assert!(t.execute(action(id)).await.is_err());
            assert!(!path.exists());
            assert_eq!(before, t.f.git(&["show-ref"]));
        }
        t.execute(action(commit.clone())).await.unwrap();
        assert_eq!(rev("refs/heads/inspect/one"), commit);
        assert_eq!(fs::read(path.join("file")).unwrap(), b"first");
        assert_eq!(fs::read(t.f.root.join("file")).unwrap(), b"third");
        assert_eq!(tree, t.f.git(&["write-tree"]));
        assert_eq!(
            t.f.git(&["-C", path.to_str().unwrap(), "symbolic-ref", "HEAD"]),
            b"refs/heads/inspect/one\n"
        );
    }
}

fn lfs_fixture(binary: &std::path::Path) -> Test {
    let f = Fixture::new("sha1");
    let dir = f.home().join("tools");
    fs::create_dir(&dir).unwrap();
    std::os::unix::fs::symlink(binary, dir.join("git-lfs")).unwrap();
    f.write(
        ".gitattributes",
        "*.asset filter=lfs diff=lfs merge=lfs -text\n",
    );
    f.git(&["add", ".gitattributes"]);
    f.git(&["commit", "-m", "Set up LFS"]);
    f.git(&["config", "filter.lfs.process", "git-lfs filter-process"]);
    f.git(&["config", "filter.lfs.clean", "git-lfs clean -- %f"]);
    f.git(&["config", "filter.lfs.smudge", "git-lfs smudge -- %f"]);
    f.git(&["config", "filter.lfs.required", "true"]);
    let git = Runner::isolated_with_tools(f.home(), &dir).unwrap();
    Test {
        git,
        ..Test::new(f)
    }
}

#[tokio::test]
async fn optional_or_failed_lfs_filter_cannot_stage_raw_content() {
    let t = lfs_fixture(std::path::Path::new("/usr/bin/false"));
    t.f.git(&["config", "--unset", "filter.lfs.process"]);
    t.f.write("demo.asset", b"binary\0asset".repeat(210000));
    let old = t.snapshot().await;
    assert!(old.features.lfs_available);
    let patch = t.patch("demo.asset", Side::Unstaged).await;
    for (key, value, available) in [
        ("filter.lfs.required", "true", true),
        ("filter.lfs.required", "false", false),
        ("filter.lfs.process", "cat", false),
        ("filter.lfs.required", "true", false),
    ] {
        t.f.git(&["config", key, value]);
        let s = t.snapshot().await;
        assert_eq!(s.features.lfs_available, available);
        let error = t
            .execute(Action::Stage {
                patch: patch.clone(),
                selection: vec![],
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(if available {
                "filter failed"
            } else {
                "Install Git LFS"
            }),
            "{error}"
        );
        assert_eq!(old.index, t.snapshot().await.index);
    }
}

#[tokio::test]
#[ignore = "set ARBOR_TEST_LFS to the absolute path of a trusted git-lfs binary"]
async fn installed_lfs_whole_file_round_trip_and_offline_switch() {
    let binary = std::path::PathBuf::from(std::env::var_os("ARBOR_TEST_LFS").unwrap());
    assert!(binary.is_absolute() && binary.is_file());
    let t = lfs_fixture(&binary);
    let path = "render 01.asset";
    let base = t.snapshot().await;
    let payload = b"materialized\0binary\n".repeat(160000);
    t.f.write(path, &payload);
    let s = t.snapshot().await;
    assert!(s.features.lfs_available);
    assert!(s.features.stage_limit(&s.status.changes[0], true).is_some());
    assert!(
        t.execute(Action::Stage {
            patch: t.patch(path, Side::Unstaged).await,
            selection: vec![0]
        })
        .await
        .is_err()
    );
    assert_eq!(t.snapshot().await.index, base.index);
    t.file(path, Side::Unstaged).await;
    let pointer = t.f.git(&["show", &format!(":{path}")]);
    let expected = std::process::Command::new(&binary)
        .env_clear()
        .env("HOME", t.f.home())
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(&t.f.root)
        .args(["pointer", &format!("--file={path}")])
        .output()
        .unwrap();
    assert!(expected.status.success());
    assert_eq!(pointer, expected.stdout);
    let id = std::str::from_utf8(&pointer)
        .unwrap()
        .lines()
        .nth(1)
        .unwrap()
        .strip_prefix("oid sha256:")
        .unwrap();
    let object =
        t.f.root
            .join(format!(".git/lfs/objects/{}/{}/{id}", &id[..2], &id[2..4]));
    assert_eq!(fs::read(&object).unwrap(), payload);
    assert_eq!(
        t.patch(path, Side::Staged).await.lfs_size,
        Some(payload.len() as u64)
    );
    t.file(path, Side::Staged).await;
    assert_eq!(base.index, t.snapshot().await.index);
    assert_eq!(fs::read(t.f.root.join(path)).unwrap(), payload);
    t.file(path, Side::Unstaged).await;
    t.execute(approve(&t.git, &t.repo).await).await.unwrap();
    assert_eq!(t.f.git(&["show", &format!("HEAD:{path}")]), pointer);
    assert!(t.snapshot().await.status.changes.is_empty());
    // The only possible transfer source is a nonexistent local directory.
    let current = t
        .snapshot()
        .await
        .status
        .head
        .as_ref()
        .unwrap()
        .oid()
        .unwrap()
        .clone();
    let old = base.status.head.as_ref().unwrap().oid().unwrap().clone();
    t.f.git(&["branch", "before", old.full()]);
    t.execute(Action::Switch {
        branch: "before".into(),
        tip: old,
    })
    .await
    .unwrap();
    fs::rename(&object, t.f.home().join("saved")).unwrap();
    t.f.git(&[
        "config",
        "lfs.url",
        &format!("file://{}/absent", t.f.home().display()),
    ]);
    t.execute(Action::Switch {
        branch: "main".into(),
        tip: current,
    })
    .await
    .unwrap();
    assert_eq!(fs::read(t.f.root.join(path)).unwrap(), pointer);
    assert!(!object.exists());
}

#[tokio::test]
async fn unmerged_gitlinks_do_not_invent_a_stage_zero_or_modify_the_checkout() {
    use std::{io::Write, process::Stdio};
    let f = Fixture::new("sha256");
    f.write("hello", "base");
    f.git(&["add", "hello"]);
    f.git(&["commit", "-m", "Base"]);
    let path = "vendor/mixed";
    let mut update = f
        .command()
        .args(["update-index", "--index-info"])
        .stderr(Stdio::piped())
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = update.stdin.take().unwrap();
    for stage in 1..=3 {
        writeln!(
            input,
            "160000 {} {stage}\t{path}",
            stage.to_string().repeat(64)
        )
        .unwrap();
    }
    drop(input);
    let result = update.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let t = Test::new(f);
    let index = t.f.git(&["ls-files", "--unmerged", "-z"]);
    let s = t.snapshot().await;
    let link = &s.features.modules[&arbor_domain::RepoPath::new(path.as_bytes()).unwrap()];
    assert_eq!(s.features.modules.len(), 1);
    assert!(link.conflict && link.index.is_none() && link.previous.is_none());
    let c = &s.status.changes[0];
    assert!(c.side == Side::Conflict && c.submodule && s.features.stage_limit(c, false).is_some());
    assert_eq!(t.f.git(&["ls-files", "--unmerged", "-z"]), index);
    assert!(!t.f.root.join(path).exists());
}

#[tokio::test]
async fn failed_abort_preserves_rename_conflict_and_requires_explicit_retry() {
    use arbor_app::operations::Integration::Abort;
    use arbor_domain::Operation;
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        let base = "original name";
        let main = "ours [v1]";
        let topic = "theirs [v2]";
        let data = b"one shared document\n";
        f.write(base, data);
        f.git(&["add", base]);
        f.git(&["commit", "-m", "base"]);
        f.git(&["switch", "-c", "topic"]);
        f.git(&["mv", base, topic]);
        f.git(&["commit", "-m", "topic rename"]);
        f.git(&["switch", "main"]);
        f.git(&["mv", base, main]);
        f.git(&["commit", "-m", "main rename"]);
        let head = f.git(&["rev-parse", "HEAD"]);
        assert_eq!(
            f.command()
                .args(["merge", "topic"])
                .output()
                .unwrap()
                .status
                .code(),
            Some(1)
        );
        let t = Test::new(f);
        let before = t.snapshot().await;
        let stages = t.f.git(&["ls-files", "-u", "-z"]);
        let parent = t.f.git(&["rev-parse", "MERGE_HEAD"]);
        assert_eq!(before.operation, Operation::Merge);
        assert!(!before.continue_allowed() && !before.skip_allowed());
        assert_eq!(before.status.changes.len(), 3);
        for change in &before.status.changes {
            assert_eq!(change.side, Side::Conflict);
            assert!(
                t.git
                    .whole_conflict(&before, change, &Cancellation::default())
                    .await
                    .is_err()
            );
        }
        // Competing Git acquires the lock only after approval and releases
        // it before reconciliation. Also check a no-op returning success.
        let shim = t.f.git_script(
            r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
for arg in "$@"; do
    if [ "$arg" = --abort ]; then
        echo attempt >> "$HOME/attempts"
        if [ -f "$HOME/released" ]; then exit 0; fi
        printf 'other writer' > .git/index.lock
        /usr/bin/git "$@"
        rc=$?
        mv .git/index.lock "$HOME/released"
        exit "$rc"
    fi
done
exec /usr/bin/git "$@"
"#,
        );
        let git = Runner::new(shim, t.f.home().to_owned()).unwrap();
        for attempt in 1..=2 {
            let error = git
                .execute(
                    Plan::new(t.snapshot().await, Action::Integrate(Abort)),
                    t.db.clone(),
                )
                .await
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("Abort") && error.contains("Merge") && error.contains("Activity"),
                "{error}"
            );
            if attempt == 1 {
                assert!(error.contains("Index locked"), "{error}");
            }
            assert_eq!(
                fs::read(t.f.home().join("released")).unwrap(),
                b"other writer"
            );
            assert_eq!(
                fs::read(t.f.home().join("attempts")).unwrap(),
                b"attempt\n".repeat(attempt)
            );
            assert_eq!(t.f.git(&["ls-files", "-u", "-z"]), stages);
            assert_eq!(t.f.git(&["rev-parse", "HEAD"]), head);
            assert_eq!(t.f.git(&["rev-parse", "MERGE_HEAD"]), parent);
            let row = &t.db.activity(&t.repo).unwrap()[0];
            assert_eq!(row.phase, "Uncertain");
            assert_eq!(row.copies.len(), 2);
            for (id, path) in &row.copies {
                assert!(path.bytes() == main.as_bytes() || path.bytes() == topic.as_bytes());
                assert_eq!(t.db.read_copy(&t.repo, *id).unwrap(), data);
            }
            for name in [main, topic] {
                assert_eq!(fs::read(t.f.root.join(name)).unwrap(), data);
            }
        }
        let reopened = Test::new(t.f);
        assert_eq!(reopened.snapshot().await.operation, Operation::Merge);
        assert!(
            reopened
                .execute(Action::Integrate(Abort))
                .await
                .unwrap()
                .verified
        );
        assert_eq!(reopened.snapshot().await.operation, Operation::Idle);
        assert_eq!(reopened.f.git(&["rev-parse", "HEAD"]), head);
        assert!(reopened.f.git(&["status", "--porcelain"]).is_empty());
        assert_eq!(fs::read(reopened.f.root.join(main)).unwrap(), data);
        assert!(!reopened.f.root.join(topic).exists());
    }
}

#[tokio::test]
async fn skip_cannot_confirm_unchanged_pick_or_parse_literal_markers_as_regions() {
    use arbor_app::operations::Integration::Skip;
    use arbor_domain::Operation;
    let f = Fixture::new("sha256");
    let file = "example.txt";
    let prefix = "<<<<<<< example\nleft\n=======\nright\n>>>>>>> example\n1\n2\n3\n4\n";
    for (branch, value) in [
        ("base", "original"),
        ("topic", "incoming"),
        ("main", "ours"),
    ] {
        match branch {
            "topic" => {
                f.git(&["switch", "-c", branch]);
            }
            "main" => {
                f.git(&["switch", branch]);
            }
            _ => {}
        }
        f.write(file, format!("{prefix}{value}\n"));
        f.git(&["add", file]);
        f.git(&["commit", "-m", branch]);
    }
    let head = f.git(&["rev-parse", "HEAD"]);
    let result = f.command().args(["cherry-pick", "topic"]).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    let t = Test::new(f);
    let before = t.snapshot().await;
    assert_eq!(before.operation, Operation::CherryPick);
    assert!(before.skip_allowed() && !before.continue_allowed());
    let input = t
        .git
        .conflict(&before, &before.status.changes[0], &Cancellation::default())
        .await
        .unwrap();
    assert_eq!(
        input.proposal.render(&["resolved\n".to_owned()]).unwrap(),
        format!("{prefix}resolved\n")
    );
    let disk = fs::read(t.f.root.join(file)).unwrap();
    let stages = t.f.git(&["ls-files", "-u", "-z"]);
    let shim = t.f.git_script(
        r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
for arg in "$@"; do
    if [ "$arg" = --skip ]; then exit 1; fi
done
exec /usr/bin/git "$@"
"#,
    );
    let git = Runner::new(shim, t.f.home().to_owned()).unwrap();
    let error = git
        .execute(
            Plan::new(before.clone(), Action::Integrate(Skip)),
            t.db.clone(),
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("Skip did not advance"),
        "{error}"
    );
    assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Uncertain");
    assert_eq!(t.snapshot().await.sequence_commit, before.sequence_commit);
    assert_eq!(fs::read(t.f.root.join(file)).unwrap(), disk);
    assert_eq!(t.f.git(&["ls-files", "-u", "-z"]), stages);
    let reopened = Test::new(t.f);
    assert!(
        reopened
            .execute(Action::Integrate(Skip))
            .await
            .unwrap()
            .verified
    );
    assert_eq!(reopened.f.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(reopened.snapshot().await.operation, Operation::Idle);
    assert_eq!(
        fs::read_to_string(reopened.f.root.join(file)).unwrap(),
        format!("{prefix}ours\n")
    );
}

#[tokio::test]
async fn unresolved_symlinks_do_not_expose_the_target_or_start_an_abort() {
    use arbor_app::operations::Integration::Abort;
    let f = Fixture::new("sha1");
    let path = f.root.join("link");
    let target = f.home().join("private");
    fs::write(&target, b"private data").unwrap();
    for (branch, name) in [
        ("base", "../previous"),
        ("topic", "../incoming"),
        ("main", "../private"),
    ] {
        if branch != "base" {
            if branch == "topic" {
                f.git(&["switch", "-c", branch]);
            } else {
                f.git(&["switch", branch]);
            }
            fs::remove_file(&path).unwrap();
        }
        std::os::unix::fs::symlink(name, &path).unwrap();
        f.git(&["add", "link"]);
        f.git(&["commit", "-m", branch]);
    }
    assert_eq!(
        f.command()
            .args(["merge", "topic"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(1)
    );
    let t = Test::new(f);
    let before = t.snapshot().await;
    let change = &before.status.changes[0];
    assert_eq!(change.side, Side::Conflict);
    assert!(!before.continue_allowed());
    let stages = t.f.git(&["ls-files", "-u", "-z"]);
    assert!(
        t.git
            .whole_conflict(&before, change, &Cancellation::default())
            .await
            .is_err()
    );
    assert!(t.execute(Action::Integrate(Abort)).await.is_err());
    let record = &t.db.activity(&t.repo).unwrap()[0];
    assert_eq!(record.phase, "Failed");
    assert!(record.copies.is_empty());
    assert_eq!(t.f.git(&["ls-files", "-u", "-z"]), stages);
    assert_eq!(
        fs::read_link(path).unwrap(),
        std::path::Path::new("../private")
    );
    assert_eq!(fs::read(target).unwrap(), b"private data");
}

#[tokio::test]
async fn shallow_history_distinguishes_root_and_refreshes_after_deepening() {
    use arbor_app::{Answer, GitRead, Query};
    use arbor_domain::{Oid, history::Trace};
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::shallow(format));
        let c = Cancellation::default();
        let resolve = |name: &str| Oid::parse(t.f.git(&["rev-parse", name]).trim_ascii()).unwrap();
        let tip = resolve("HEAD");
        let stop = resolve("HEAD^");
        let root = resolve("notes");
        let refs = vec![tip.clone(), root.clone()];
        let old = t.snapshot().await;
        assert!(old.features.shallow.is_some());
        let page = t.git.search_page(&t.repo, &refs, 0, "", &c).await.unwrap();
        assert_eq!(page.shallow, old.features.shallow);
        assert_eq!(page.commits.len(), 3);
        let compare = |id: &Oid| Comparison::Commit {
            target: id.clone(),
            parent: None,
        };
        for id in [&stop, &root] {
            let entry = page.commits.iter().find(|e| &e.id == id).unwrap();
            assert!(entry.parents.is_empty());
            assert_eq!(entry.shallow, id == &stop);
            let Answer::CommitInfo(info) = GitRead::read(
                &t.git,
                Query::CommitInfo(t.repo.clone(), id.clone()),
                c.clone(),
            )
            .await
            .unwrap() else {
                panic!("no metadata")
            };
            assert_eq!(info.shallow, entry.shallow);
            assert_eq!(info.parents, entry.parents);
        }
        let patch = t.git.patch(&t.repo, compare(&stop), &c).await.unwrap();
        assert!(patch.text().contains("Shallow boundary") && patch.raw.is_empty());
        assert_eq!(
            t.git
                .patch(&t.repo, compare(&root), &c)
                .await
                .unwrap()
                .added,
            4
        );
        let filtered = t
            .git
            .search_page(&t.repo, &refs, 0, "path:README.md retry", &c)
            .await
            .unwrap();
        assert_eq!(filtered.commits.len(), 1);
        assert!(filtered.commits[0].shallow);
        let pair = Comparison::Commit {
            target: tip.clone(),
            parent: Some(stop.clone()),
        };
        assert_eq!(t.git.patch(&t.repo, pair, &c).await.unwrap().added, 1);
        let trace = Trace {
            id: tip.clone(),
            path: arbor_domain::RepoPath::new(b"README.md").unwrap(),
            blame: true,
            offset: 0,
        };
        let blame = t.git.trace(&t.repo, trace, &c).await.unwrap();
        assert_eq!(blame.rows[0].id, stop);
        assert!(blame.rows[0].boundary);
        t.f.git(&["worktree", "add", "--detach", "../linked", "HEAD"]);
        let linked = inspect(&t.f.home().join("linked")).unwrap();
        assert_eq!(linked.common, t.repo.common);
        assert_eq!(
            t.git.history(&linked, &refs, 0, &c).await.unwrap(),
            page.commits
        );
        let identity = t.f.git(&["symbolic-ref", "HEAD"]);
        t.f.git(&["fetch", "--deepen=1", "origin", "main"]);
        let deeper = t.snapshot().await;
        assert!(deeper.features.shallow.is_some());
        assert_ne!(deeper.features.shallow, old.features.shallow);
        assert_eq!(deeper.status.head, old.status.head);
        let page = t.git.search_page(&t.repo, &refs, 0, "", &c).await.unwrap();
        assert_eq!(page.shallow, deeper.features.shallow);
        assert_eq!(page.commits.len(), 4);
        let previous = page.commits.iter().find(|v| v.id == stop).unwrap();
        assert!(!previous.shallow);
        assert_eq!(previous.parents, [resolve("HEAD^^")]);
        let patch = t
            .git
            .patch(
                &t.repo,
                Comparison::Commit {
                    target: stop,
                    parent: Some(previous.parents[0].clone()),
                },
                &c,
            )
            .await
            .unwrap();
        assert_eq!(patch.added, 1);
        assert!(patch.text().contains("+Retries"));
        t.f.git(&["fetch", "--unshallow", "origin", "main"]);
        let complete = t.git.search_page(&linked, &refs, 0, "", &c).await.unwrap();
        assert_eq!(complete.shallow, None);
        assert_eq!(complete.commits.len(), 5);
        assert!(complete.commits.iter().all(|v| !v.shallow));
        assert_eq!(t.f.git(&["symbolic-ref", "HEAD"]), identity);
        assert_eq!(resolve("HEAD"), tip);
    }
}

#[tokio::test]
async fn search_combines_body_author_day_literal_path_and_ambiguous_prefix() {
    use arbor_domain::Oid;
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        let path = ":(glob)docs [1].md";
        f.write(path, "one\n");
        f.git(&["add", "-A"]);
        let result = f
            .command()
            .env("GIT_COMMITTER_DATE", "2024-02-29T23:30:00-0800")
            .args([
                "commit",
                "--author",
                "Guest Writer <guide@example.invalid>",
                "-m",
                "Read me",
                "-m",
                "Historical detail\nMatch the literal [À+]*. 🚲\nEnd.",
            ])
            .output()
            .unwrap();
        assert!(result.status.success());
        let first = Oid::parse(f.git(&["rev-parse", "HEAD"]).trim_ascii()).unwrap();
        f.write("README.md", "different\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "Local subject"]);
        let parent = Oid::parse(f.git(&["rev-parse", "HEAD"]).trim_ascii()).unwrap();
        f.write(path, "updated\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "Update notes"]);
        let last = Oid::parse(f.git(&["rev-parse", "HEAD"]).trim_ascii()).unwrap();
        let t = Test::new(f);
        let c = Cancellation::default();
        let ids = std::slice::from_ref(&last);
        let query = format!(
            r#"author:GUIDE@EXAMPLE since:2024-02-29 until:2024-02-29 path:"{path}" id:{} "[à+]*. 🚲" detail"#,
            first.short().to_uppercase()
        );
        let page = t
            .git
            .search_page(&t.repo, ids, 0, &query, &c)
            .await
            .unwrap();
        assert_eq!(page.commits.len(), 1);
        assert_eq!(page.commits[0].id, first);
        assert_eq!(page.commits[0].date, "2024-02-29");
        assert_eq!(page.commits[0].subject, "Read me");
        for q in [
            "detail since:2024-03-01",
            "detail until:2024-02-28",
            "detail path:README.md",
            "detail [x+]*.",
        ] {
            assert!(
                t.git
                    .search_page(&t.repo, ids, 0, q, &c)
                    .await
                    .unwrap()
                    .commits
                    .is_empty()
            );
        }
        let by_path = t
            .git
            .search_page(&t.repo, ids, 0, &format!(r#"path:"{path}""#), &c)
            .await
            .unwrap();
        assert_eq!(by_path.commits.len(), 2);
        assert_eq!(by_path.commits[0].parents, [parent]);
        t.f.add_graph();
        let tips = t
            .git
            .refs(&t.repo, &c)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.tip)
            .collect::<Vec<_>>();
        let all = t.git.history(&t.repo, &tips, 0, &c).await.unwrap();
        // Pick a real collision rather than relying on Git's chosen IDs.
        let mut buckets = std::collections::BTreeMap::<&str, usize>::new();
        for commit in &all {
            *buckets.entry(&commit.id.full()[..1]).or_default() += 1;
        }
        let (&prefix, _) = buckets.iter().max_by_key(|p| p.1).unwrap();
        let prefix = prefix.chars().next().unwrap();
        let mut full = all;
        full.extend(t.git.history(&t.repo, &tips, 200, &c).await.unwrap());
        let expected = full
            .into_iter()
            .filter(|item| item.id.full().starts_with(prefix))
            .collect::<Vec<_>>();
        assert!(expected.len() > 1);
        let matches = t
            .git
            .search_page(&t.repo, &tips, 0, &format!("id:{prefix}"), &c)
            .await
            .unwrap();
        assert_eq!(matches.commits, expected);
        assert_eq!(
            t.f.git(&["rev-parse", "HEAD"]).trim_ascii(),
            last.full().as_bytes()
        );
    }
}

#[tokio::test]
async fn large_message_search_shrinks_the_page_and_resumes_at_the_first_unread_commit() {
    let f = Fixture::new("sha1");
    let path = f.home().join("message");
    let body = "A".repeat(512 * 1024);
    for n in 0..17 {
        fs::write(&path, format!("Record {n}\n\n{body}\nneedle {n}\n")).unwrap();
        f.git(&["commit", "--allow-empty", "-F", path.to_str().unwrap()]);
    }
    let tip = arbor_domain::Oid::parse(f.git(&["rev-parse", "HEAD"]).trim_ascii()).unwrap();
    let t = Test::new(f);
    let c = Cancellation::default();
    let tips = std::slice::from_ref(&tip);
    let expected = t.git.history(&t.repo, tips, 0, &c).await.unwrap();
    assert_eq!(expected.len(), 17);
    let mut actual = vec![];
    let mut cursor = 0;
    loop {
        let page = t
            .git
            .search_page(&t.repo, tips, cursor, "needle", &c)
            .await
            .unwrap();
        if cursor == 0 {
            assert!(!page.finished && page.next < 17);
        }
        actual.extend(page.commits);
        if page.finished {
            break;
        }
        assert!(page.next > cursor);
        cursor = page.next;
    }
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn legacy_body_search_keeps_tip_order_zones_and_excludes_private_refs() {
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        let message = f.home().join("latin");
        fs::write(&message, b"r\xe9sum\xe9\n\nna\xefve caf\xe9\n").unwrap();
        f.git(&[
            "-c",
            "i18n.commitEncoding=ISO-8859-1",
            "commit",
            "--allow-empty",
            "-F",
            message.to_str().unwrap(),
        ]);
        let legacy = arbor_domain::Oid::parse(f.git(&["rev-parse", "HEAD"]).trim_ascii()).unwrap();
        f.git(&["tag", "-a", "release-sample", "-m", "annotation"]);
        f.git(&["update-ref", "refs/arbor/protect/hidden-sample", "HEAD"]);
        f.git(&["commit", "--allow-empty", "-m", "UTF-8", "-m", "other café"]);
        let head = arbor_domain::Oid::parse(f.git(&["rev-parse", "HEAD"]).trim_ascii()).unwrap();
        let tips = [head.clone(), legacy.clone(), head.clone()];
        let t = Test::new(f);
        let c = Cancellation::default();
        let search = |q: &'static str| t.git.search_page(&t.repo, &tips, 0, q, &c);
        let result = search("CAFÉ").await.unwrap().commits;
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].id, head);
        assert_eq!(result[1].id, legacy);
        assert_eq!(result[1].encoding, "ISO-8859-1");
        assert_eq!(result[1].subject, "résumé");
        assert_eq!(
            search("release-sample naïve").await.unwrap().commits,
            [result[1].clone()]
        );
        assert!(search("hidden-sample").await.unwrap().commits.is_empty());
        let times = t.f.git(&["show", "-s", "--format=%aI %cI", "HEAD^"]);
        assert_eq!(
            format!("{} {}", result[1].authored, result[1].committed).as_bytes(),
            times.trim_ascii()
        );
    }
}

#[tokio::test]
async fn mode_and_size_follow_the_selected_side_even_when_disk_is_different() {
    use arbor_domain::{Modes, patch::FileInfo};
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        t.f.git(&["config", "core.filemode", "true"]);
        let script = t.f.root.join("build");
        let mode = |m| fs::set_permissions(&script, fs::Permissions::from_mode(m)).unwrap();
        t.f.write("build", "initial\n");
        mode(0o644);
        t.f.write("pic", b"a\0");
        t.f.write("removed", b"old\0");
        t.f.git(&["add", "."]);
        t.f.git(&["commit", "-m", "Initial"]);
        t.f.write("build", "ready\n");
        mode(0o755);
        t.f.write("pic", b"test\0");
        fs::remove_file(t.f.root.join("removed")).unwrap();
        t.f.git(&["add", "-A"]);
        t.f.write("removed", "different");
        t.f.write("pic", b"test\0other");
        t.f.write("build", "edited\n");
        mode(0o644);
        for (side, before, after) in [
            (Side::Staged, 0o100644, 0o100755),
            (Side::Unstaged, 0o100755, 0o100644),
        ] {
            let p = t.patch("build", side).await;
            let Comparison::Change(c) = &p.comparison else {
                unreachable!()
            };
            assert_eq!(c.modes, Modes::Pair { before, after });
            assert!(!p.changed_lines().is_empty());
            let selection = p.changed_lines();
            assert!(
                t.execute(Action::Stage {
                    patch: p,
                    selection
                })
                .await
                .is_err()
            );
        }
        assert_eq!(
            t.patch("pic", Side::Staged).await.file,
            Some(FileInfo::Index(5))
        );
        assert!(matches!(
            t.patch("pic", Side::Unstaged).await.file,
            Some(FileInfo::Worktree {
                bytes: 10,
                link: false,
                ..
            })
        ));
        assert_eq!(
            t.patch("removed", Side::Staged).await.file,
            Some(FileInfo::Head(4))
        );
        assert_eq!(t.f.git(&["show", ":build"]), b"ready\n");
        t.file("build", Side::Staged).await;
        assert_eq!(fs::read(&script).unwrap(), b"edited\n");
        assert!(
            t.f.git(&["ls-files", "-s", "build"])
                .starts_with(b"100644 ")
        );
        mode(0o755);
        t.file("build", Side::Unstaged).await;
        t.f.write("build", "updated\n");
        let p = t.patch("build", Side::Unstaged).await;
        let selection = p.changed_lines();
        assert!(!selection.is_empty());
        t.execute(Action::Stage {
            patch: p,
            selection,
        })
        .await
        .unwrap();
        assert!(
            t.f.git(&["ls-files", "-s", "build"])
                .starts_with(b"100755 ")
        );
        assert_eq!(t.f.git(&["show", ":build"]), b"updated\n");
    }
}

#[tokio::test]
async fn stale_and_converted_files_are_rejected_before_line_confirmation() {
    use arbor_app::{GitRead, Query};
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        t.f.write("read me", "original\n");
        t.f.git(&["add", "."]);
        t.f.git(&["commit", "-m", "Initial"]);
        t.f.write("read me", "first\n");
        let p = t.patch("read me", Side::Unstaged).await;
        let query = |s: Arc<Snapshot>, p: Arc<Patch>| {
            Query::Excerpt(Plan::new(
                s,
                Action::Stage {
                    selection: p.changed_lines(),
                    patch: p,
                },
            ))
        };
        let s = t.snapshot().await;
        let read = |q| t.git.read(q, Cancellation::default());
        read(query(s.clone(), p.clone())).await.unwrap();
        t.f.write("read me", "second\n");
        assert_eq!(*s, *t.snapshot().await);
        assert!(read(query(s, p)).await.is_err());
        t.f.write("read me", "second\r\n");
        assert!(t.patch("read me", Side::Unstaged).await.has_cr);
        t.f.write("read me", "next\n");
        for attr in [true, false] {
            if attr {
                t.f.write(".gitattributes", "* text eol=lf\n");
            } else {
                fs::remove_file(t.f.root.join(".gitattributes")).unwrap();
                t.f.git(&["config", "core.autocrlf", "input"]);
            }
            let s = t.snapshot().await;
            let p = t.patch("read me", Side::Unstaged).await;
            let Comparison::Change(c) = &p.comparison else {
                unreachable!()
            };
            assert_eq!(s.features.converted.contains(&c.path), attr);
            assert_eq!(s.features.autocrlf, !attr);
            assert!(s.features.stage_limit(c, true).is_some());
            assert!(s.features.stage_limit(c, false).is_none());
            assert!(read(query(s, p)).await.is_err());
            assert_eq!(t.f.git(&["show", ":read me"]), b"original\n");
        }
        t.file("read me", Side::Unstaged).await;
        assert_eq!(t.f.git(&["show", ":read me"]), b"next\n");
    }
}

#[tokio::test]
async fn copies_are_destination_only_but_renames_include_both_paths() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        t.f.git(&["config", "status.renames", "copies"]);
        t.f.git(&["config", "diff.renames", "copies"]);
        let old = "source";
        let new = ":(glob)*\n";
        t.f.write(old, "initial\n");
        t.f.git(&["add", "."]);
        t.f.git(&["commit", "-m", "Base"]);
        t.f.write(old, "independent source edit\n");
        t.f.write(new, "initial\n");
        t.f.git(&["add", "."]);
        t.f.write(old, "local source\n");
        t.f.write(new, "different copy\n");
        let src = t.f.git(&["ls-files", "--stage", old]);
        let copy = t.patch(new, Side::Staged).await;
        let Comparison::Change(c) = &copy.comparison else {
            unreachable!()
        };
        assert_eq!(c.code, b'C');
        assert_eq!(c.original.as_ref().unwrap().bytes(), old.as_bytes());
        assert!(copy.text().contains("+initial"));
        assert!(!copy.text().contains("independent source edit"));
        t.file(new, Side::Staged).await;
        assert_eq!(src, t.f.git(&["ls-files", "--stage", old]));
        assert_eq!(t.f.git(&["ls-files", "-z"]), b"source\0");
        assert_eq!(fs::read(t.f.root.join(old)).unwrap(), b"local source\n");
        assert_eq!(fs::read(t.f.root.join(new)).unwrap(), b"different copy\n");
        assert_eq!(t.db.activity(&t.repo).unwrap()[0].copies.len(), 1);
        fs::remove_file(t.f.root.join(old)).unwrap();
        t.f.write(new, "initial\n");
        t.f.git(&["add", "-A"]);
        let rename = t.patch(new, Side::Staged).await;
        let Comparison::Change(c) = &rename.comparison else {
            unreachable!()
        };
        assert_eq!(c.code, b'R');
        assert!(rename.text().contains("-initial") && rename.text().contains("+initial"));
        t.file(new, Side::Staged).await;
        assert_eq!(t.f.git(&["ls-files", "-z"]), b"source\0");
        assert_eq!(t.f.git(&["show", ":source"]), b"initial\n");
        assert!(!t.f.root.join(old).exists());
        assert_eq!(fs::read(t.f.root.join(new)).unwrap(), b"initial\n");
    }
}

#[tokio::test]
async fn settings_respect_global_overrides_and_preserve_literal_sources() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        t.f.git(&["config", "--global", "user.name", "Global Name"]);
        t.f.git(&["config", "--global", "gpg.format", "ssh"]);
        t.f.git(&["config", "user.signingkey", "test\tline\nkey\\name"]);
        let token = Cancellation::default();
        let rows = t.git.settings(&t.repo, &token).await.unwrap();
        let name = rows.iter().find(|row| row.key == "user.name").unwrap();
        assert_eq!(name.effective, "Jamie Lee");
        assert_eq!(name.global.as_deref(), Some("Global Name"));
        let format = rows.iter().find(|row| row.key == "gpg.format").unwrap();
        assert!(
            format
                .origin
                .as_ref()
                .unwrap()
                .starts_with("global · file:")
        );
        assert_eq!(format.effective, "ssh");
        let signing = rows
            .iter()
            .find(|row| row.key == "user.signingkey")
            .unwrap();
        assert_eq!(signing.effective, r"test\tline\nkey\\name");
        assert_eq!(signing.local.as_deref(), Some("test\tline\nkey\\name"));
        assert!(
            rows.iter()
                .find(|row| row.key == "commit.gpgsign")
                .unwrap()
                .origin
                .is_none()
        );
        let update = || Action::Setting {
            global: true,
            key: name.key.clone(),
            before: name.global.clone(),
            value: "New global".into(),
        };
        t.f.git(&["config", "--global", "user.name", "Concurrent"]);
        assert!(t.execute(update()).await.is_err());
        assert_eq!(
            t.f.git(&["config", "--global", "user.name"]),
            b"Concurrent\n"
        );
        t.f.git(&["config", "--global", "user.name", "Global Name"]);
        t.execute(update()).await.unwrap();
        assert_eq!(
            t.f.git(&["config", "--global", "user.name"]),
            b"New global\n"
        );
        assert_eq!(t.f.git(&["config", "user.name"]), b"Jamie Lee\n");
        t.f.git(&["config", "--global", "--add", "user.name", "Extra value"]);
        assert!(t.git.settings(&t.repo, &token).await.is_err());
    }
}

fn deletion_conflict(format: &str) -> Test {
    let f = Fixture::new(format);
    f.write("report", "base\n");
    f.write("other", "unchanged\n");
    f.git(&["add", "-A"]);
    f.git(&["commit", "-m", "base"]);
    f.git(&["switch", "-c", "incoming"]);
    f.git(&["rm", "report"]);
    f.git(&["commit", "-m", "remove report"]);
    f.git(&["switch", "main"]);
    f.write("report", "manual work\n");
    f.git(&["commit", "-am", "update report"]);
    assert_eq!(
        f.command()
            .args(["merge", "incoming"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(1)
    );
    f.write("other", "independent work\n");
    f.git(&["add", "other"]);
    Test::new(f)
}

#[tokio::test]
async fn deletion_saved_before_index_failure_is_resolvable_after_restart() {
    use arbor_domain::conflict::WholeChoice;
    for format in ["sha1", "sha256"] {
        let t = deletion_conflict(format);
        let s = t.snapshot().await;
        let change = s
            .status
            .changes
            .iter()
            .find(|c| c.side == Side::Conflict)
            .unwrap();
        let file = Arc::new(
            t.git
                .whole_conflict(&s, change, &Cancellation::default())
                .await
                .unwrap(),
        );
        let lock = t.repo.git_dir.canonical.join("index.lock");
        let original = t.f.git(&["ls-files", "--stage", "-z"]);
        let unrelated = t.f.git(&["ls-files", "--stage", "-z", "other"]);
        let shim = t.f.git_script(
            r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
for arg in "$@"; do
    case "$arg" in add|update-index) printf 'other writer' > .git/index.lock; break;; esac
done
exec /usr/bin/git "$@"
"#,
        );
        let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
        let err = runner
            .execute(
                Plan::new(s.clone(), Action::ResolveFile(file, WholeChoice::Right)),
                t.db.clone(),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("still unresolved"), "{err}");
        assert_eq!(fs::read(&lock).unwrap(), b"other writer");
        assert!(!t.f.root.join("report").exists());
        fs::remove_file(lock).unwrap();
        let t = Test::new(t.f);
        assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), original);
        let log = t.db.activity(&t.repo).unwrap();
        assert_eq!(log[0].phase, "Uncertain");
        assert_eq!(
            t.db.read_copy(&t.repo, log[0].copies[0].0).unwrap(),
            b"manual work\n"
        );
        let now = t.snapshot().await;
        let change = now
            .status
            .changes
            .iter()
            .find(|c| c.side == Side::Conflict)
            .unwrap();
        let file = Arc::new(
            t.git
                .whole_conflict(&now, change, &Cancellation::default())
                .await
                .expect("cannot review deletion after restart"),
        );
        assert_eq!(file.contents(WholeChoice::WorkingFile), None);
        assert_eq!(
            file.contents(WholeChoice::Left),
            Some(&b"manual work\n"[..])
        );
        assert_eq!(file.contents(WholeChoice::Right), None);
        let receipt = t
            .execute(Action::ResolveFile(file, WholeChoice::Right))
            .await
            .unwrap();
        assert!(receipt.verified);
        assert!(!t.f.root.join("report").exists());
        assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), unrelated);
        assert_eq!(t.db.activity(&t.repo).unwrap()[0].copies.len(), 0);
        let end = t.snapshot().await;
        assert_eq!(end.operation, arbor_domain::Operation::Merge);
        assert_eq!(end.status.head, s.status.head);
    }
}

async fn reviewed_report(t: &Test) -> Arc<arbor_domain::conflict::WholeConflict> {
    let s = t.snapshot().await;
    let c = s
        .status
        .changes
        .iter()
        .find(|c| c.side == Side::Conflict && c.path.bytes() == b"report")
        .unwrap();
    let cancel = Cancellation::default();
    assert!(t.git.conflict(&s, c, &cancel).await.is_err());
    Arc::new(t.git.whole_conflict(&s, c, &cancel).await.unwrap())
}

#[tokio::test]
async fn restore_absent_conflict_requires_fresh_approval_and_never_overwrites_an_arrival() {
    use arbor_domain::conflict::WholeChoice::*;
    for format in ["sha1", "sha256"] {
        let t = deletion_conflict(format);
        let dest = t.f.root.join("report");
        let index = t.snapshot().await.index;
        assert!(
            t.execute(Action::ResolveFile(reviewed_report(&t).await, KeepDeletion))
                .await
                .is_err()
        );
        fs::remove_file(&dest).unwrap();
        let file = reviewed_report(&t).await;
        assert!(
            t.execute(Action::ResolveFile(file.clone(), WorkingFile))
                .await
                .is_err()
        );
        t.f.write("report", "freshly saved\n");
        assert!(t.execute(Action::ResolveFile(file, Left)).await.is_err());
        assert_eq!(t.snapshot().await.index, index);
        assert_eq!(fs::read(&dest).unwrap(), b"freshly saved\n");
        fs::remove_file(&dest).unwrap();
        let file = reviewed_report(&t).await;
        assert_eq!(file.version(Left).unwrap().mode, 0o100600);
        assert!(
            t.execute(Action::ResolveFile(file, Left))
                .await
                .unwrap()
                .verified
        );
        assert_eq!(fs::read(&dest).unwrap(), b"manual work\n");
        assert_eq!(dest.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert!(
            t.f.git(&["ls-files", "--stage", "report"])
                .starts_with(b"100644 ")
        );
        assert_eq!(t.f.git(&["show", ":report"]), b"manual work\n");
    }
}

#[tokio::test]
async fn conflict_with_different_executable_bits_stages_the_selected_mode_and_bytes() {
    use arbor_domain::conflict::WholeChoice::*;
    for (format, choice) in [("sha1", Left), ("sha256", Right)] {
        let f = Fixture::new(format);
        f.git(&["config", "core.filemode", "true"]);
        f.write("report", "original\n");
        f.git(&["add", "report"]);
        f.git(&["commit", "-m", "base"]);
        f.git(&["switch", "-c", "topic"]);
        f.write("report", "topic\n");
        let dest = f.root.join("report");
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o755)).unwrap();
        f.git(&["commit", "-am", "executable"]);
        f.git(&["switch", "main"]);
        f.write("report", "main\n");
        f.git(&["commit", "-am", "local"]);
        assert_eq!(
            f.command()
                .args(["merge", "topic"])
                .output()
                .unwrap()
                .status
                .code(),
            Some(1)
        );
        let t = Test::new(f);
        fs::set_permissions(
            &dest,
            fs::Permissions::from_mode(if choice == Left { 0o750 } else { 0o640 }),
        )
        .unwrap();
        let data = reviewed_report(&t).await;
        assert_eq!(data.version(Left).unwrap().mode, 0o100640);
        assert_eq!(data.version(Right).unwrap().mode, 0o100750);
        let expected = data.version(choice).unwrap();
        assert!(
            t.execute(Action::ResolveFile(data.clone(), choice))
                .await
                .unwrap()
                .verified
        );
        assert_eq!(dest.metadata().unwrap().permissions().mode(), expected.mode);
        assert_eq!(fs::read(&dest).unwrap(), expected.bytes);
        assert_eq!(t.f.git(&["show", ":report"]), expected.bytes);
        assert!(
            t.f.git(&["ls-files", "--stage", "report"])
                .starts_with(format!("{:o} ", expected.git_mode()).as_bytes())
        );
    }
}

#[tokio::test]
async fn conflict_index_races_do_not_stage_unreviewed_bytes_or_report_success() {
    use arbor_domain::conflict::WholeChoice::*;
    for (format, choice, other) in [
        ("sha1", KeepDeletion, false),
        ("sha256", Left, false),
        ("sha256", Left, true),
    ] {
        let t = deletion_conflict(format);
        let dest = t.f.root.join("report");
        fs::remove_file(&dest).unwrap();
        let file = reviewed_report(&t).await;
        let write = if other {
            "printf competing > other; /usr/bin/git add other </dev/null"
        } else {
            "printf competing > report"
        };
        let shim = t.f.git_script(format!(
            r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
for arg in "$@"; do
    if [ "$arg" = update-index ]; then {write}; break; fi
done
exec /usr/bin/git "$@"
"#
        ));
        let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
        let s = t.snapshot().await;
        let error = runner
            .execute(
                Plan::new(s.clone(), Action::ResolveFile(file, choice)),
                t.db.clone(),
            )
            .await
            .unwrap_err();
        assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Uncertain");
        if other {
            assert!(
                error
                    .to_string()
                    .contains("Saved on disk, still unresolved"),
                "{error}"
            );
            assert_eq!(t.f.git(&["show", ":other"]), b"competing");
            assert_eq!(t.f.git(&["show", ":2:report"]), b"manual work\n");
            assert_eq!(fs::read(&dest).unwrap(), b"manual work\n");
            assert!(!t.repo.git_dir.canonical.join("index.lock").exists());
        } else {
            assert!(
                error.to_string().contains("current conflict state"),
                "{error}"
            );
            assert_eq!(fs::read(&dest).unwrap(), b"competing");
            assert_eq!(t.f.git(&["show", ":other"]), b"independent work\n");
        }
        if other {
            assert!(!t.f.git(&["ls-files", "-u", "report"]).is_empty());
        } else if choice == Left {
            assert_eq!(t.f.git(&["show", ":report"]), b"manual work\n");
        } else {
            assert!(t.f.git(&["ls-files", "--stage", "report"]).is_empty());
        }
        assert_eq!(t.snapshot().await.status.head, s.status.head);
    }
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
#[tokio::test]
async fn conflict_preserves_extended_attributes_and_allows_external_mark_resolved() {
    use arbor_domain::conflict::WholeChoice::*;
    use rustix::fs::{XattrFlags, lgetxattr, lsetxattr};
    let t = deletion_conflict("sha256");
    let dest = t.f.root.join("report");
    let attr = "user.arbor.test";
    let index = t.snapshot().await.index;
    let approval = reviewed_report(&t).await;
    lsetxattr(&dest, attr, b"private metadata", XattrFlags::CREATE).unwrap();
    let error = t
        .execute(Action::ResolveFile(approval, Right))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Extended attributes"), "{error}");
    assert_eq!(t.snapshot().await.index, index);
    assert_eq!(fs::read(&dest).unwrap(), b"manual work\n");
    t.f.write("report", "external result\n");
    assert!(
        t.execute(Action::ResolveFile(reviewed_report(&t).await, WorkingFile))
            .await
            .unwrap()
            .verified
    );
    assert_eq!(t.f.git(&["show", ":report"]), b"external result\n");
    let mut buf = [0u8; 64];
    let n = lgetxattr(&dest, attr, &mut buf[..]).unwrap();
    assert_eq!(&buf[..n], b"private metadata");
}

#[tokio::test]
async fn abrupt_exit_on_either_side_of_conflict_index_write_preserves_review_and_never_replays() {
    use arbor_domain::conflict::WholeChoice;
    const HOME: &str = "ARBOR_RESOLUTION_EXIT_FIXTURE";
    if let Some(home) = std::env::var_os(HOME) {
        let home = std::path::PathBuf::from(home);
        assert_eq!(
            fs::read(home.join("fixture")).unwrap(),
            b"disposable resolution exit test"
        );
        let repo = Arc::new(inspect(&home.join("atlas")).unwrap());
        let db = Arc::new(Database::open(&home.join("store")).unwrap());
        let git = Runner::new(Fixture::launcher(), home.clone()).unwrap();
        let cancel = Cancellation::default();
        let s = Arc::new(git.snapshot(repo, &cancel).await.unwrap());
        let change = s
            .status
            .changes
            .iter()
            .find(|c| c.side == Side::Conflict && c.path.bytes() == b"report")
            .unwrap();
        let file = Arc::new(git.whole_conflict(&s, change, &cancel).await.unwrap());
        let plan = Plan::new(s, Action::ResolveFile(file, WholeChoice::Right));
        support::exit_during_write(git.execute(plan, db), &home.join("exit-point"), 78).await
    }
    for format in ["sha1", "sha256"] {
        for committed in [false, true] {
            let Test { f, .. } = deletion_conflict(format);
            let before = f.git(&["ls-files", "--stage", "-z"]);
            let other = f.git(&["ls-files", "--stage", "-z", "other"]);
            let head = f.git(&["rev-parse", "HEAD", "MERGE_HEAD"]);
            fs::write(f.home().join("fixture"), b"disposable resolution exit test").unwrap();
            if committed {
                fs::write(f.home().join("apply"), b"yes").unwrap();
            }
            // Force process exit between the disk save and staging, or
            // after real Git has staged the change but before its receipt.
            // The pre-write wrapper must never perform a delayed index write.
            f.git_script(
                br#"#!/bin/sh
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
for arg in "$@"; do
    if [ "$arg" = update-index ]; then
        if [ -f "$HOME/apply" ]; then /usr/bin/git "$@" || exit $?; fi
        : > "$HOME/exit-point"
        sleep 0.4
        exit 1
    fi
done
exec /usr/bin/git "$@"
"#,
            );
            let child=std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact","abrupt_exit_on_either_side_of_conflict_index_write_preserves_review_and_never_replays","--nocapture"])
                .env(HOME,f.home()).output().unwrap();
            assert_eq!(
                child.status.code(),
                Some(78),
                "{}",
                String::from_utf8_lossy(&child.stderr)
            );
            let repo = inspect(&f.root).unwrap();
            let git = Runner::isolated(f.home()).unwrap();
            for attempt in 0..2 {
                let db = Database::open(&f.home().join("store")).unwrap();
                let warnings = audit_after_exit(&db, &git, &repo).await.notices;
                assert_eq!(
                    warnings.iter().any(|s| s.contains("Interrupted operation")),
                    attempt == 0
                );
                let log = db.activity(&repo).unwrap();
                assert_eq!(log.len(), 1);
                assert_eq!(log[0].phase, "Interrupted");
                assert_eq!(log[0].copies.len(), 1);
                assert_eq!(
                    db.read_copy(&repo, log[0].copies[0].0).unwrap(),
                    b"manual work\n"
                );
                assert_eq!(f.git(&["rev-parse", "HEAD", "MERGE_HEAD"]), head);
                assert!(!f.root.join("report").exists());
                assert_eq!(
                    &f.git(&["ls-files", "--stage", "-z"]),
                    if committed { &other } else { &before }
                );
            }
            let t = Test::new(f);
            if !committed {
                let file = reviewed_report(&t).await;
                assert!(
                    t.execute(Action::ResolveFile(file, WholeChoice::KeepDeletion))
                        .await
                        .unwrap()
                        .verified
                );
            }
            assert_eq!(
                t.db.activity(&t.repo).unwrap().len(),
                if committed { 1 } else { 2 }
            );
            assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), other);
            assert_eq!(t.snapshot().await.operation, arbor_domain::Operation::Merge);
        }
    }
}

#[tokio::test]
async fn discard_preserves_edits_made_after_the_backup() {
    for format in ["sha1", "sha256"] {
        for deleted in [false, true] {
            let t = Test::new(Fixture::mixed(format));
            let path = "src/http/retry.rs";
            let dest = t.f.root.join(path);
            let original = fs::read(&dest).unwrap();
            if deleted {
                fs::remove_file(&dest).unwrap();
            }
            let s = t.snapshot().await;
            let index = t.f.git(&["ls-files", "--stage", "-z"]);
            let patch = t.patch(path, Side::Unstaged).await;
            let shim = t.f.git_script(
                r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
case " $* " in
    # The rules for this path are read again once the backup is safe.
    *" check-attr "*" -- src/http/retry.rs ")
        if [ -f "$HOME/rules-read" ]; then
            printf 'fresh edit from another program\n' > "$HOME/atlas/src/http/retry.rs"
            : > "$HOME/writer-ran"
        fi
        : > "$HOME/rules-read" ;;
esac
exec /usr/bin/git "$@"
"#,
            );
            let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
            let result = runner
                .execute(Plan::new(s, Action::Discard(patch)), t.db.clone())
                .await;
            assert!(t.f.home().join("writer-ran").exists());
            assert_eq!(
                fs::read_to_string(&dest).unwrap(),
                "fresh edit from another program\n",
                "{format} deleted={deleted}"
            );
            assert!(result.is_err());
            assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), index);
            let log = t.db.activity(&t.repo).unwrap();
            assert_eq!(log[0].copies.len(), usize::from(!deleted));
            if !deleted {
                assert_eq!(
                    t.db.read_copy(&t.repo, log[0].copies[0].0).unwrap(),
                    original
                );
                assert!(t.db.archives(&t.repo).unwrap()[0].expected.is_none());
            }
        }
    }
}

#[tokio::test]
async fn removed_recovery_item_cannot_target_a_newer_copy_after_restart() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        t.execute(Action::Discard(t.patch("README.md", Side::Unstaged).await))
            .await
            .unwrap();
        let retired = t.db.archives(&t.repo).unwrap()[0].id;
        t.execute(Action::RemoveBackup(retired)).await.unwrap();
        let t = Test::new(t.f);
        let path = "src/http/retry.rs";
        let original = fs::read(t.f.root.join(path)).unwrap();
        t.execute(Action::Discard(t.patch(path, Side::Unstaged).await))
            .await
            .unwrap();
        let staged = fs::read(t.f.root.join(path)).unwrap();
        let active = t.db.archives(&t.repo).unwrap()[0].id;
        let out = t.f.home().join("wrong-copy");
        assert!(
            t.db.save_copy(&t.repo, retired, out.clone()).is_err(),
            "Retired #{retired} exported #{active}"
        );
        assert!(!out.exists());
        assert!(t.execute(Action::Restore(retired)).await.is_err());
        assert_eq!(fs::read(t.f.root.join(path)).unwrap(), staged);
        assert!(t.execute(Action::RemoveBackup(retired)).await.is_err());
        assert!(active > retired);
        assert_eq!(t.db.read_copy(&t.repo, active).unwrap(), original);
    }
}

#[tokio::test]
async fn mixed_discard_and_restore_preserve_the_exact_index_modes_and_literal_path() {
    use arbor_app::GitRead;
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        let path = "tools/-[:]*\nrun.sh";
        let dest = f.root.join(path);
        f.git(&["config", "core.filemode", "true"]);
        f.write(path, "base\n");
        f.write("tools/other", "unrelated\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "base"]);
        f.write(path, "staged\n");
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o750)).unwrap();
        f.git(&["add", "-A"]);
        f.write(path, "working\n");
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o640)).unwrap();
        let index = f.git(&["ls-files", "--stage", "-z"]);
        let t = Test::new(f);
        assert!(
            t.execute(Action::Discard(t.patch(path, Side::Unstaged).await))
                .await
                .unwrap()
                .verified
        );
        assert_eq!(fs::read(&dest).unwrap(), b"staged\n");
        assert_eq!(dest.metadata().unwrap().permissions().mode() & 0o777, 0o750);
        assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), index);
        let t = Test::new(t.f);
        let record = &t.db.archives(&t.repo).unwrap()[0];
        assert_eq!(record.path.as_ref().unwrap().bytes(), path.as_bytes());
        assert_eq!(
            t.git.restore_preview(&*t.snapshot().await, record),
            Some((0o100750, b"staged\n".to_vec()))
        );
        assert!(
            t.execute(Action::Restore(record.id))
                .await
                .unwrap()
                .verified
        );
        assert_eq!(fs::read(&dest).unwrap(), b"working\n");
        assert_eq!(dest.metadata().unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), index);
        assert_eq!(
            fs::read(t.f.root.join("tools/other")).unwrap(),
            b"unrelated\n"
        );
        assert!(
            t.git
                .restore_preview(&*t.snapshot().await, record)
                .is_none()
        );
        assert!(t.execute(Action::Restore(record.id)).await.is_err());
    }
}

#[tokio::test]
async fn discard_of_deletion_restores_owner_only_files_and_missing_parents_without_a_fake_copy() {
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        let path = "tools/private/run.sh";
        let dest = f.root.join(path);
        f.git(&["config", "core.filemode", "true"]);
        f.write(path, "base\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "base"]);
        f.write(path, "staged\n");
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o755)).unwrap();
        f.git(&["add", "-A"]);
        fs::remove_file(&dest).unwrap();
        fs::remove_dir(dest.parent().unwrap()).unwrap();
        fs::remove_dir(f.root.join("tools")).unwrap();
        let index = f.git(&["ls-files", "--stage", "-z"]);
        let t = Test::new(f);
        let patch = t.patch(path, Side::Unstaged).await;
        assert!(t.execute(Action::Discard(patch)).await.unwrap().verified);
        assert_eq!(fs::read(&dest).unwrap(), b"staged\n");
        assert_eq!(dest.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(
            dest.parent()
                .unwrap()
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), index);
        assert!(t.db.archives(&t.repo).unwrap().is_empty());
    }
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
#[tokio::test]
async fn discard_and_restore_preserve_unrecorded_attributes_and_refuse_unrelated_staging() {
    use arbor_app::GitRead;
    use rustix::fs::{XattrFlags, lremovexattr, lsetxattr};
    let t = Test::new(Fixture::mixed("sha256"));
    let dest = t.f.root.join("README.md");
    let patch = t.patch("README.md", Side::Unstaged).await;
    let attr = "user.arbor.test";
    lsetxattr(&dest, attr, b"extra", XattrFlags::CREATE).unwrap();
    assert!(t.execute(Action::Discard(patch.clone())).await.is_err());
    assert_eq!(fs::read(&dest).unwrap(), b"Atlas draft\n");
    lremovexattr(&dest, attr).unwrap();
    t.execute(Action::Discard(patch)).await.unwrap();
    let record = &t.db.archives(&t.repo).unwrap()[0];
    let unchanged = t.snapshot().await;
    assert!(t.git.restore_preview(&unchanged, record).is_some());
    t.f.git(&["add", "fixtures/trace.json"]);
    assert!(
        t.git
            .restore_preview(&*t.snapshot().await, record)
            .is_none()
    );
    assert!(t.execute(Action::Restore(record.id)).await.is_err());
    t.f.git(&["restore", "--staged", "--", "fixtures/trace.json"]);
    assert_eq!(t.snapshot().await.index, unchanged.index);
    lsetxattr(&dest, attr, b"extra", XattrFlags::CREATE).unwrap();
    assert!(t.git.restore_preview(&unchanged, record).is_none());
    assert!(t.execute(Action::Restore(record.id)).await.is_err());
    assert_eq!(fs::read(&dest).unwrap(), b"Atlas\n");
    assert_eq!(
        t.db.read_copy(&t.repo, record.id).unwrap(),
        b"Atlas draft\n"
    );
    lremovexattr(&dest, attr).unwrap();
}

fn direct_commit() -> Action {
    Action::CommitIndex {
        message: "Cap retry delays\n\nIndex only".into(),
    }
}

#[tokio::test]
async fn direct_commit_uses_full_displayed_index_once_and_returns_exact_id() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let approved = t.snapshot().await;
        let before = t.f.git(&["rev-parse", "HEAD"]);
        let tree = t.f.git(&["write-tree"]);
        t.f.write("src/http/retry.rs", "next edit\n");
        let run = || {
            t.git
                .execute(Plan::new(approved.clone(), direct_commit()), t.db.clone())
        };
        let receipt = run().await.unwrap();
        assert!(receipt.verified);
        let id = receipt.committed.unwrap();
        assert_eq!(
            t.f.git(&["rev-parse", "HEAD"]).trim_ascii(),
            id.full().as_bytes()
        );
        assert!(run().await.is_err());
        assert_eq!(t.f.git(&["rev-parse", "HEAD^"]), before);
        assert_eq!(t.f.git(&["rev-parse", "HEAD^{tree}"]), tree);
        assert_eq!(
            fs::read(t.f.root.join("src/http/retry.rs")).unwrap(),
            b"next edit\n"
        );
        assert!(
            t.execute(direct_commit())
                .await
                .unwrap_err()
                .to_string()
                .contains("Stage changes")
        );
    }
}

#[tokio::test]
async fn direct_commit_rejects_replaced_index_identity_and_detached_head() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let before = t.f.git(&["rev-parse", "HEAD"]);
        let approved = t.snapshot().await;
        t.f.git(&["add", "src/http/retry.rs"]);
        let err = t
            .git
            .execute(Plan::new(approved, direct_commit()), t.db.clone())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("index changed"), "{err}");
        let approved = t.snapshot().await;
        t.f.git(&["config", "user.name", "New Identity"]);
        let err = t
            .git
            .execute(Plan::new(approved, direct_commit()), t.db.clone())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("identity"), "{err}");
        t.f.git(&["switch", "--detach", "HEAD"]);
        let err = t.execute(direct_commit()).await.unwrap_err();
        assert!(err.to_string().contains("Create a branch"), "{err}");
        assert_eq!(t.f.git(&["rev-parse", "HEAD"]), before);
    }
}

#[tokio::test]
async fn direct_commit_requires_review_for_limited_staged_contents() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let before = t.f.git(&["rev-parse", "HEAD"]);
        t.f.write("blob", "ab\0cd");
        t.f.git(&["add", "blob"]);
        let tree = t.f.git(&["write-tree"]);
        let err = t.execute(direct_commit()).await.unwrap_err();
        assert!(err.to_string().contains("Review Staged"), "{err}");
        assert_eq!(t.f.git(&["rev-parse", "HEAD"]), before);
        let receipt = t.execute(approve(&t.git, &t.repo).await).await.unwrap();
        assert!(receipt.verified && receipt.committed.is_some());
        assert_eq!(t.f.git(&["rev-parse", "HEAD^{tree}"]), tree);
    }
}

#[tokio::test]
async fn root_revert_and_pick_use_empty_tree_without_losing_other_history() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        t.f.write("welcome", "Welcome\n");
        t.f.git(&["add", "welcome"]);
        t.f.git(&["commit", "-m", "Create welcome"]);
        let root = t
            .snapshot()
            .await
            .status
            .head
            .as_ref()
            .unwrap()
            .oid()
            .unwrap()
            .clone();
        t.f.write("keep", "Retain\n");
        t.f.git(&["add", "keep"]);
        t.f.git(&["commit", "-m", "Keep this"]);
        let before = t.f.git(&["rev-parse", "HEAD^{tree}"]);
        t.execute(t.change(ChangeKind::Revert, &root).await)
            .await
            .unwrap();
        assert!(!t.f.root.join("welcome").exists());
        assert_eq!(t.f.git(&["show", "HEAD:keep"]), b"Retain\n");
        t.execute(t.change(ChangeKind::Pick, &root).await)
            .await
            .unwrap();
        assert_eq!(t.f.git(&["rev-parse", "HEAD^{tree}"]), before);
        assert_eq!(t.f.git(&["rev-list", "--count", "HEAD"]), b"4\n");
    }
}

fn commit_id(t: &Test, rev: &str) -> arbor_domain::Oid {
    arbor_domain::Oid::parse(t.f.git(&["rev-parse", rev]).trim_ascii()).unwrap()
}

#[tokio::test]
async fn change_review_excludes_shallow_boundaries_merges_and_replacements() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::shallow(format));
        let s = t.snapshot().await;
        let token = Cancellation::default();
        let boundary = commit_id(&t, "HEAD^");
        let bytes = t.f.git(&[
            "commit-tree",
            "HEAD^{tree}",
            "-p",
            "HEAD",
            "-p",
            "notes",
            "-m",
            "merge",
        ]);
        let merge = arbor_domain::Oid::parse(bytes.trim_ascii()).unwrap();
        let root = commit_id(&t, "notes");
        for kind in [ChangeKind::Pick, ChangeKind::Revert] {
            for (id, why) in [(&boundary, "shallow"), (&merge, "mainline")] {
                let err = t.git.change_review(&s, kind, id, &token).await.unwrap_err();
                assert!(err.to_string().contains(why), "{err}");
            }
            let real = t.git.change_review(&s, kind, &root, &token).await.unwrap();
            assert!(real.source.parents.is_empty() && !real.source.shallow);
            assert!(real.patch.limitation.is_none());
            let text = real.patch.text();
            if kind == ChangeKind::Pick {
                assert!(
                    text.contains("+Atlas") && text.contains("new file mode"),
                    "{text}"
                );
            } else {
                assert!(
                    text.contains("-Atlas") && text.contains("deleted file mode"),
                    "{text}"
                );
            }
        }
        let action = t.change(ChangeKind::Revert, &root).await;
        t.f.git(&["replace", "notes", "HEAD"]);
        let err = t.execute(action).await.unwrap_err();
        assert!(err.to_string().contains("replacement objects"), "{err}");
        assert!(t.f.git(&["for-each-ref", "refs/arbor"]).is_empty());
        assert_eq!(s.status.head, t.snapshot().await.status.head);
    }
}

#[tokio::test]
async fn pick_revalidates_exact_patch_identity_and_branch_before_protecting() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        t.f.git(&["add", "-A"]);
        t.f.git(&["commit", "-m", "topic"]);
        let src = commit_id(&t, "HEAD");
        t.f.git(&["switch", "main"]);
        let s = t.snapshot().await;
        let token = Cancellation::default();
        let review = t
            .git
            .change_review(&s, ChangeKind::Pick, &src, &token)
            .await
            .unwrap();
        let inverse = t
            .git
            .change_review(&s, ChangeKind::Revert, &src, &token)
            .await
            .unwrap();
        let mut changed = review.clone();
        changed.patch = inverse.patch;
        let err = t
            .execute(Action::Integrate(Integration::Apply(Arc::new(changed))))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("patch or destination"), "{err}");
        let action = || Action::Integrate(Integration::Apply(Arc::new(review.clone())));
        t.f.git(&["config", "user.name", "Other User"]);
        let err = t
            .git
            .execute(Plan::new(s.clone(), action()), t.db.clone())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("identity"), "{err}");
        t.f.git(&["switch", "-c", "other"]);
        let err = t.execute(action()).await.unwrap_err();
        assert!(err.to_string().contains("patch or destination"), "{err}");
        assert!(t.f.git(&["for-each-ref", "refs/arbor"]).is_empty());
        assert_eq!(commit_id(&t, "HEAD"), commit_id(&t, "main"));
        t.f.git(&["switch", "--detach", "HEAD"]);
        let detached = t.snapshot().await;
        assert!(
            t.git
                .change_review(&detached, ChangeKind::Pick, &src, &token)
                .await
                .is_err()
        );
    }
}

fn change_conflict(format: &str, kind: ChangeKind) -> (Test, arbor_domain::Oid) {
    let t = Test::new(Fixture::new(format));
    t.f.write("limits", "base\n");
    t.f.git(&["add", "limits"]);
    t.f.git(&["commit", "-m", "Default limits"]);
    t.f.git(&["switch", "-c", "other"]);
    t.f.write("limits", "topic\n");
    t.f.git(&[
        "commit",
        "-am",
        "Topic limits",
        "--author=Casey Park <casey@example.invalid>",
    ]);
    let source = commit_id(&t, "HEAD");
    if kind == ChangeKind::Pick {
        t.f.git(&["switch", "main"]);
    }
    t.f.write("limits", "local\n");
    t.f.git(&["commit", "-am", "Local changes"]);
    (t, source)
}

#[tokio::test]
async fn pick_and_revert_reopen_paused_resolve_then_continue_with_expected_parent() {
    use arbor_domain::{Operation, conflict::labels};
    for format in ["sha1", "sha256"] {
        for kind in [ChangeKind::Pick, ChangeKind::Revert] {
            let (t, source) = change_conflict(format, kind);
            let original = commit_id(&t, "HEAD");
            let receipt = t.execute(t.change(kind, &source).await).await.unwrap();
            assert!(receipt.verified && receipt.committed.is_none());
            assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Paused");
            let t = Test::new(t.f);
            let s = t.snapshot().await;
            let pick = kind == ChangeKind::Pick;
            assert_eq!(
                s.operation,
                if pick {
                    Operation::CherryPick
                } else {
                    Operation::Revert
                }
            );
            assert_eq!(s.sequence_commit, Some(source.clone()));
            assert!(!s.continue_allowed());
            assert_eq!(s.skip_allowed(), pick);
            assert_eq!(
                labels(s.operation).1,
                if pick {
                    "Picked change"
                } else {
                    "Inverse change"
                }
            );
            let c = t
                .git
                .conflict(&s, &s.status.changes[0], &Cancellation::default())
                .await
                .unwrap();
            assert_eq!(c.sources[1], "local\n");
            assert_eq!(c.sources[2], if pick { "topic\n" } else { "base\n" });
            assert_eq!(c.sources[0], if pick { "base\n" } else { "topic\n" });
            t.execute(Action::Resolve(Arc::new(c), "decided\n".into()))
                .await
                .unwrap();
            assert!(t.snapshot().await.continue_allowed());
            let tree = t.f.git(&["write-tree"]);
            let result = t
                .execute(Action::Integrate(Integration::Continue))
                .await
                .unwrap();
            assert!(result.verified);
            assert_eq!(commit_id(&t, "HEAD^"), original);
            assert_eq!(t.f.git(&["rev-parse", "HEAD^{tree}"]), tree);
            assert_eq!(t.f.git(&["show", "HEAD:limits"]), b"decided\n");
            assert_eq!(t.snapshot().await.operation, Operation::Idle);
            assert_eq!(
                t.f.git(&["log", "-1", "--format=%an"]),
                if pick {
                    b"Casey Park\n".as_slice()
                } else {
                    b"Jamie Lee\n".as_slice()
                }
            );
        }
    }
}

#[tokio::test]
async fn external_multi_pick_does_not_authorize_remaining_commits() {
    use arbor_domain::Operation;
    for format in ["sha1", "sha256"] {
        let (t, source) = change_conflict(format, ChangeKind::Pick);
        let next = t.f.git(&[
            "commit-tree",
            "other^{tree}",
            "-p",
            "other",
            "-m",
            "Another operation",
        ]);
        let next = std::str::from_utf8(next.trim_ascii()).unwrap();
        let start =
            t.f.command()
                .args(["cherry-pick", source.full(), next])
                .output()
                .unwrap();
        assert_eq!(start.status.code(), Some(1));
        assert!(t.repo.git_dir.canonical.join("sequencer/todo").is_file());
        let state = t.snapshot().await;
        assert_eq!(state.operation, Operation::Unknown);
        assert!(!state.continue_allowed() && !state.skip_allowed());
        let stages = t.f.git(&["ls-files", "-u", "-z"]);
        for step in [Integration::Skip, Integration::Continue, Integration::Abort] {
            assert!(t.execute(Action::Integrate(step)).await.is_err());
        }
        assert_eq!(t.f.git(&["ls-files", "-u", "-z"]), stages);
        assert_eq!(state.sequence, t.snapshot().await.sequence);
    }
}

#[tokio::test]
async fn private_forecasts_combine_both_sides_and_bind_automatic_results() {
    for format in ["sha1", "sha256"] {
        for merge in [false, true] {
            let t = Test::new(Fixture::new(format));
            let path = "rule[*]\nfile";
            let rules = |a, b| format!("{a}\n1\n2\n3\n4\n5\n6\n{b}\n");
            t.f.write(path, rules("base", "base"));
            t.f.git(&["add", "-A"]);
            t.f.git(&["commit", "-m", "seed"]);
            t.f.git(&["switch", "-c", "topic"]);
            t.f.write(path, rules("left", "base"));
            t.f.git(&["commit", "-am", "left"]);
            let source = commit_id(&t, "HEAD");
            t.f.git(&["switch", "main"]);
            t.f.write(path, rules("base", "right"));
            t.f.git(&["commit", "-am", "right"]);
            let head = commit_id(&t, "HEAD");
            let token = Cancellation::default();
            let s = t.snapshot().await;
            let inventory = || {
                t.f.git(&[
                    "cat-file",
                    "--batch-all-objects",
                    "--batch-check=%(objectname)",
                ])
            };
            let index = || fs::read(t.f.root.join(".git/index")).unwrap();
            let disk = || fs::read(t.f.root.join(path)).unwrap();
            let before = (inventory(), index(), disk());
            let pick = t
                .git
                .change_review(&s, ChangeKind::Pick, &source, &token)
                .await
                .unwrap();
            let join = t
                .git
                .merge_review(&s, &source, "Merge topic", &token)
                .await
                .unwrap();
            assert_eq!(join.overlap, 1);
            assert_eq!(join.sample[0].0.bytes(), path.as_bytes());
            assert_eq!(join.forecast, pick.forecast);
            let forecast = join.forecast.clone();
            assert!(forecast.conflicts.is_empty());
            assert_eq!(forecast.changed_paths, 1);
            // Both sides edited one file. The combined tree and blob must
            // disappear with the isolated forecast, until actual approval.
            assert_eq!((inventory(), index(), disk()), before);
            assert!(
                !String::from_utf8(before.0)
                    .unwrap()
                    .contains(forecast.tree.full())
            );
            let action = if merge {
                Integration::Merge(Arc::new(join))
            } else {
                Integration::Apply(Arc::new(pick))
            };
            let mut stale = action.clone();
            match &mut stale {
                Integration::Merge(v) => Arc::make_mut(v).forecast.tree = head.clone(),
                Integration::Apply(v) => Arc::make_mut(v).forecast.tree = head.clone(),
                _ => unreachable!(),
            }
            let err = t.execute(Action::Integrate(stale)).await.unwrap_err();
            assert!(err.to_string().contains("destination changed"), "{err}");
            assert_eq!(commit_id(&t, "HEAD"), head);
            assert!(t.f.git(&["for-each-ref", "refs/arbor"]).is_empty());
            assert_eq!(disk(), before.2);
            let receipt = t.execute(Action::Integrate(action)).await.unwrap();
            assert!(receipt.verified);
            assert_eq!(commit_id(&t, "HEAD^{tree}"), forecast.tree);
            assert_eq!(commit_id(&t, "HEAD^"), head);
            if merge {
                assert_eq!(commit_id(&t, "HEAD^2"), source);
            }
            assert_eq!(disk(), rules("left", "right").as_bytes());
        }
    }
}

#[tokio::test]
async fn integration_forecasts_include_gitlinks_hidden_by_diff_preferences() {
    let t = Test::new(Fixture::new("sha256"));
    t.f.write("hello", "base\n");
    t.f.git(&["add", "hello"]);
    t.f.git(&["commit", "-m", "seed"]);
    let seed = commit_id(&t, "HEAD");
    t.f.git(&["switch", "-c", "topic"]);
    t.f.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        "160000",
        seed.full(),
        "vendor/library",
    ]);
    t.f.git(&["commit", "-m", "Track library"]);
    fs::create_dir_all(t.f.root.join("vendor/library")).unwrap();
    let tip = commit_id(&t, "HEAD");
    t.f.git(&["config", "diff.ignoreSubmodules", "all"]);
    let token = Cancellation::default();
    let topic = t.snapshot().await;
    let revert = t
        .git
        .change_review(&topic, ChangeKind::Revert, &tip, &token)
        .await
        .unwrap();
    assert_eq!(revert.forecast.changed_paths, 1);
    assert_eq!(revert.forecast.tree, commit_id(&t, "main^{tree}"));
    t.f.git(&["switch", "main"]);
    let main = t.snapshot().await;
    let plan = t
        .git
        .merge_review(&main, &tip, "Link vendor", &token)
        .await
        .unwrap();
    assert_eq!(plan.incoming, 1);
    assert_eq!(plan.forecast.changed_paths, 1);
    assert_eq!(plan.sample[0].0.bytes(), b"vendor/library");
    assert!(!t.f.root.join("vendor/library").exists());
}

#[tokio::test]
async fn empty_revert_stops_before_git_and_fast_forward_merge_preserves_both_parents() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        t.f.write("rule", "base\n");
        t.f.git(&["add", "-A"]);
        t.f.git(&["commit", "-m", "seed"]);
        let head = commit_id(&t, "HEAD");
        t.f.git(&["switch", "-c", "topic"]);
        t.f.write("rule", "incoming\n");
        t.f.git(&["commit", "-am", "incoming"]);
        let source = commit_id(&t, "HEAD");
        t.f.git(&["switch", "main"]);
        let before = t.snapshot().await;
        let token = Cancellation::default();
        let inverse = t
            .git
            .change_review(&before, ChangeKind::Revert, &source, &token)
            .await
            .unwrap();
        assert!(inverse.forecast.unchanged());
        assert!(!inverse.patch.raw.is_empty());
        let err = t
            .execute(Action::Integrate(Integration::Apply(Arc::new(inverse))))
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("leave the tree unchanged"),
            "{err}"
        );
        assert!(t.f.git(&["for-each-ref", "refs/arbor"]).is_empty());
        let after = t.snapshot().await;
        assert_eq!(after.operation, arbor_domain::Operation::Idle);
        assert_eq!(after.status, before.status);
        assert_eq!(after.index, before.index);
        let join = t
            .git
            .merge_review(&after, &source, "Join topic", &token)
            .await
            .unwrap();
        assert_eq!(join.base, head);
        assert_eq!(join.forecast.tree, commit_id(&t, "topic^{tree}"));
        t.f.git(&["config", "commit.gpgsign", "true"]);
        let stale = Plan::new(
            after,
            Action::Integrate(Integration::Merge(Arc::new(join.clone()))),
        );
        let refused = t.git.execute(stale, t.db.clone()).await.unwrap_err();
        assert!(refused.to_string().contains("signing"), "{refused:#}");
        assert_eq!(commit_id(&t, "HEAD"), head);
        assert!(t.f.git(&["for-each-ref", "refs/arbor"]).is_empty());
        t.f.git(&["config", "--unset", "commit.gpgsign"]);
        let receipt = t
            .execute(Action::Integrate(Integration::Merge(Arc::new(join))))
            .await
            .unwrap();
        assert!(receipt.verified);
        assert_eq!(commit_id(&t, "HEAD^"), head);
        assert_eq!(commit_id(&t, "HEAD^2"), source);
        assert_eq!(t.f.git(&["show", "HEAD:rule"]), b"incoming\n");
        let now = t.snapshot().await;
        let err = t
            .git
            .merge_review(&now, &source, "Repeat", &token)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("already includes"), "{err}");
    }
}

#[tokio::test]
async fn automatic_integrations_reject_post_commit_tree_substitution() {
    for format in ["sha1", "sha256"] {
        for verb in ["pick", "revert", "merge"] {
            let t = Test::new(Fixture::new(format));
            t.f.write("file", "base\n");
            t.f.git(&["add", "file"]);
            t.f.git(&["commit", "-m", "base"]);
            t.f.git(&["switch", "-c", "topic"]);
            t.f.write("file", "topic\n");
            t.f.git(&["commit", "-am", "topic"]);
            let source = commit_id(&t, "HEAD");
            if verb != "revert" {
                t.f.git(&["switch", "main"]);
            }
            let destination = commit_id(&t, "HEAD");
            // A real hook runs after Git created the approved commit. Keep the
            // parent list, identities and message, but introduce another path.
            let hook = if verb == "merge" {
                ".git/hooks/post-merge"
            } else {
                ".git/hooks/post-commit"
            };
            t.f.write(
                hook,
                r#"#!/bin/sh
set -e
printf 'injected\n' > extra
git add extra
tree=$(git write-tree)
set --
for parent in $(git log -1 --format=%P); do set -- "$@" -p "$parent"; done
other=$(git log -1 --format=%B | git commit-tree "$tree" "$@")
git update-ref HEAD "$other" HEAD
"#,
            );
            fs::set_permissions(t.f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
            let action = match verb {
                "pick" => t.change(ChangeKind::Pick, &source).await,
                "revert" => t.change(ChangeKind::Revert, &source).await,
                _ => t.merge(&source, "Merge topic").await,
            };
            let result = t.execute(action).await;
            assert!(
                t.f.root.join("extra").exists(),
                "{verb} {format}: {result:?}"
            );
            assert_eq!(t.f.git(&["show", "HEAD:extra"]), b"injected\n");
            assert_eq!(commit_id(&t, "HEAD^"), destination);
            if verb == "merge" {
                assert_eq!(commit_id(&t, "HEAD^2"), source);
            }
            let error = result
                .expect_err("A matching parent and author do not prove the reviewed contents");
            assert!(
                error.to_string().contains("reviewed tree"),
                "{format} {verb} {error}"
            );
            assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Uncertain");
            assert!(
                String::from_utf8(t.f.git(&[
                    "for-each-ref",
                    "--format=%(objectname)",
                    "refs/arbor"
                ]))
                .unwrap()
                .contains(destination.full())
            );
        }
    }
}

#[tokio::test]
async fn pick_continue_rejects_other_contents_after_a_successful_exit() {
    let (t, source) = change_conflict("sha256", ChangeKind::Pick);
    t.execute(t.change(ChangeKind::Pick, &source).await)
        .await
        .unwrap();
    let paused = t.snapshot().await;
    let c = t
        .git
        .conflict(&paused, &paused.status.changes[0], &Cancellation::default())
        .await
        .unwrap();
    t.execute(Action::Resolve(Arc::new(c), "reviewed\n".into()))
        .await
        .unwrap();
    let approved = t.snapshot().await;
    let shim = t.f.git_script(
        r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
for arg in "$@"; do
    if [ "$arg" = commit ]; then
        printf 'external change\n' > limits
        /usr/bin/git add limits || exit 1
    fi
done
exec /usr/bin/git "$@"
"#,
    );
    let git = Runner::new(shim, t.f.home().to_owned()).unwrap();
    let res = git
        .execute(
            Plan::new(approved, Action::Integrate(Integration::Continue)),
            t.db.clone(),
        )
        .await;
    assert_eq!(t.f.git(&["show", "HEAD:limits"]), b"external change\n");
    assert!(res.unwrap_err().to_string().contains("staged tree"));
    assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Uncertain");
}

/// A literal pathspec can still recursively select descendants in the
/// index or HEAD. Refuse before Git can drop a hidden staged version.
#[tokio::test]
async fn staging_a_replacement_file_preserves_the_index_directory() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        let parent = ":(glob)docs\narea";
        let child = format!("{parent}/notes");
        t.f.write(&child, "original notes\n");
        t.f.write("other", "kept\n");
        t.f.git(&["add", "-A"]);
        t.f.git(&["commit", "-m", "Base directory"]);
        t.f.write(&child, "only staged copy\n");
        t.f.git(&["add", "-A"]);
        fs::remove_file(t.f.root.join(&child)).unwrap();
        fs::remove_dir(t.f.root.join(parent)).unwrap();
        t.f.write(parent, "new flat file\n");
        t.f.write("other", "unrelated working edit\n");
        let before = t.f.git(&["ls-files", "--stage", "-z"]);
        let replacement = t.patch(parent, Side::Unstaged).await;
        let other = t.patch("other", Side::Unstaged).await;
        for action in [
            Action::Stage {
                patch: replacement.clone(),
                selection: vec![],
            },
            Action::Batch(vec![other, replacement]),
        ] {
            let result = t.execute(action).await;
            assert_eq!(
                before,
                t.f.git(&["ls-files", "--stage", "-z"]),
                "staging replaced a hidden descendant"
            );
            assert!(result.unwrap_err().to_string().contains("directory"));
            assert_eq!(
                t.f.git(&["show", &format!(":{child}")]),
                b"only staged copy\n"
            );
            assert_eq!(fs::read(t.f.root.join(parent)).unwrap(), b"new flat file\n");
        }
    }
}

#[tokio::test]
async fn unstaging_a_replacement_file_cannot_restore_unselected_descendants() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        t.f.write("old/notes", "old notes\n");
        t.f.write("old/more", "more notes\n");
        t.f.git(&["add", "-A"]);
        t.f.git(&["commit", "-m", "Base directory"]);
        fs::remove_file(t.f.root.join("old/notes")).unwrap();
        fs::remove_file(t.f.root.join("old/more")).unwrap();
        fs::remove_dir(t.f.root.join("old")).unwrap();
        t.f.write("old", "replacement content\n");
        t.f.git(&["add", "-A"]);
        let before = t.f.git(&["ls-files", "--stage", "-z"]);
        let result = t
            .execute(Action::Stage {
                patch: t.patch("old", Side::Staged).await,
                selection: vec![],
            })
            .await;
        assert_eq!(
            before,
            t.f.git(&["ls-files", "--stage", "-z"]),
            "unstage unexpectedly restored files under old/"
        );
        assert!(result.unwrap_err().to_string().contains("directory"));
        assert_eq!(
            fs::read(t.f.root.join("old")).unwrap(),
            b"replacement content\n"
        );
    }
}

#[tokio::test]
async fn a_late_directory_or_file_swap_never_stages_the_new_contents() {
    for format in ["sha1", "sha256"] {
        for swap in [
            "mv README.md ../reviewed && mkdir README.md && printf 'do not stage' > README.md/secret",
            "printf 'do not stage' > README.md",
            "mv README.md ../reviewed && printf 'do not stage' > README.md && touch ../transient",
        ] {
            let t = Test::new(Fixture::mixed(format));
            let before = t.f.git(&["ls-files", "--stage", "-z"]);
            let patch = t.patch("README.md", Side::Unstaged).await;
            let shim = t.f.git_script(format!(
                r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
for arg in "$@"; do
    if [ "$arg" = add ]; then
        {swap} || exit 44
        : > "$HOME/swapped"
        if [ -f "$HOME/transient" ]; then
            /usr/bin/git "$@" || exit 45
            mv ../reviewed README.md
            exit $?
        fi
        break
    fi
done
exec /usr/bin/git "$@"
"#
            ));
            let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
            let result = runner
                .execute(
                    Plan::new(
                        t.snapshot().await,
                        Action::Stage {
                            patch,
                            selection: vec![],
                        },
                    ),
                    t.db.clone(),
                )
                .await;
            assert!(t.f.home().join("swapped").exists());
            assert!(result.is_err());
            assert_eq!(
                t.f.git(&["ls-files", "--stage", "-z"]),
                before,
                "new contents reached the live index despite the error"
            );
            let path = if t.f.root.join("README.md").is_dir() {
                "README.md/secret"
            } else {
                "README.md"
            };
            let expected: &[u8] = if t.f.home().join("transient").exists() {
                b"Atlas draft\n"
            } else {
                b"do not stage"
            };
            assert_eq!(fs::read(t.f.root.join(path)).unwrap(), expected);
        }
    }
}

#[tokio::test]
async fn staging_with_split_index_in_linked_checkout_uses_one_live_hook() {
    for format in ["sha1", "sha256"] {
        let f = Fixture::mixed(format);
        let owner = f.git(&["ls-files", "-s", "-z"]);
        f.git(&["worktree", "add", "-b", "second", "../other", "HEAD"]);
        let mut t = Test::new(f);
        let root = t.f.home().join("other");
        t.repo = Arc::new(inspect(&root).unwrap());
        let hook = t.repo.common.canonical.join("hooks/post-index-change");
        t.f.git(&["-C", "../other", "update-index", "--split-index"]);
        fs::write(
            &hook,
            b"#!/bin/sh\nprintf 'hook\\n' >> \"$HOME/hook-calls\"\n",
        )
        .unwrap();
        fs::set_permissions(hook, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(root.join("README.md"), "in second checkout\n").unwrap();
        t.file("README.md", Side::Unstaged).await;
        assert_eq!(
            t.f.git(&["-C", "../other", "show", ":README.md"]),
            b"in second checkout\n"
        );
        assert_eq!(fs::read(t.f.home().join("hook-calls")).unwrap(), b"hook\n");
        t.file("README.md", Side::Staged).await;
        assert_eq!(
            fs::read(t.f.home().join("hook-calls")).unwrap(),
            b"hook\nhook\n"
        );
        assert_eq!(
            t.f.git(&["-C", "../other", "show", ":README.md"]),
            b"Atlas\n"
        );
        assert_eq!(t.f.git(&["ls-files", "-s", "-z"]), owner);
        t.file("README.md", Side::Unstaged).await;
        let committed = t.execute(direct_commit()).await.unwrap();
        assert!(committed.verified && committed.committed.is_some());
        assert_eq!(
            t.f.git(&["-C", "../other", "show", "HEAD:README.md"]),
            b"in second checkout\n"
        );
        assert_eq!(t.f.git(&["ls-files", "-s", "-z"]), owner);
    }
}

#[tokio::test]
async fn stage_checks_entries_that_porcelain_does_not_list() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        t.f.write("bundle/hidden", "private\n");
        t.f.write("bundle-other", "similar name\n");
        t.f.git(&["add", "-A"]);
        t.f.git(&["commit", "-m", "Contents"]);
        t.f.git(&["update-index", "--assume-unchanged", "bundle/hidden"]);
        fs::remove_file(t.f.root.join("bundle/hidden")).unwrap();
        fs::remove_dir(t.f.root.join("bundle")).unwrap();
        t.f.write("bundle", "one flat file\n");
        t.f.write("bundle-other", "a separate edit\n");
        let s = t.snapshot().await;
        assert!(
            !s.status
                .changes
                .iter()
                .any(|c| c.path.bytes() == b"bundle/hidden")
        );
        let before = t.f.git(&["ls-files", "-v", "-s", "-z"]);
        let result = t
            .execute(Action::Stage {
                patch: t.patch("bundle", Side::Unstaged).await,
                selection: vec![],
            })
            .await;
        assert!(result.unwrap_err().to_string().contains("directory"));
        assert_eq!(before, t.f.git(&["ls-files", "-v", "-s", "-z"]));
        t.file("bundle-other", Side::Unstaged).await;
        assert_eq!(t.f.git(&["show", ":bundle/hidden"]), b"private\n");
        assert_eq!(t.f.git(&["show", ":bundle-other"]), b"a separate edit\n");
    }
}

#[tokio::test]
async fn branch_review_tracks_settings_and_the_owning_checkout() {
    use arbor_app::operations::ReferenceEdit::*;
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let current = "fix/retry-cap";
        let before = t.branch(current).await;
        assert!(before.current() && before.delete_issue().is_some());
        t.f.git(&["branch", "--set-upstream-to=main", current]);
        let rename = |b| Action::Reference(Rename(b, "topic.next".into()));
        assert!(t.execute(rename(before)).await.is_err());
        t.f.git(&[
            "config",
            "branch.fix/retry-cap.description",
            "Release\nnotes",
        ]);
        t.f.git(&["config", "branch.topic.next.description", "Reserved"]);
        assert!(t.execute(rename(t.branch(current).await)).await.is_err());
        t.f.git(&["config", "--unset", "branch.topic.next.description"]);
        let reviewed = t.branch(current).await;
        assert_eq!(reviewed.owner.as_ref(), Some(&t.repo.root.canonical));
        assert_eq!(reviewed.upstream.as_deref(), Some(&b"refs/heads/main"[..]));
        t.execute(rename(reviewed)).await.unwrap();
        let result = t.branch("topic.next").await;
        assert!(result.current() && result.merged_upstream);
        assert_eq!(
            t.f.git(&["rev-parse", "--symbolic-full-name", "@{upstream}"]),
            b"refs/heads/main\n"
        );
        assert_eq!(
            t.f.git(&["config", "branch.topic.next.description"]),
            b"Release\nnotes\n"
        );
        t.f.git(&["branch", "detached"]);
        t.f.git(&["worktree", "add", "--detach", "../detached", "HEAD"]);
        assert!(t.branch("detached").await.owner.is_none());
        let free = t.branch("main").await;
        assert!(free.delete_issue().is_none());
        t.f.git(&["worktree", "add", "../docs", "main"]);
        assert!(t.execute(Action::Reference(Delete(free))).await.is_err());
        let held = t.branch("main").await;
        assert_eq!(
            held.owner,
            Some(t.f.root.join("../docs").canonicalize().unwrap())
        );
        assert!(held.rename_issue().is_some() && held.delete_issue().is_some());
        assert!(
            t.execute(Action::Reference(Rename(held, "other".into())))
                .await
                .is_err()
        );
        assert_eq!(t.f.git(&["branch", "--show-current"]), b"topic.next\n");
    }
}

#[tokio::test]
async fn branch_review_requires_both_merge_checks_and_a_resolvable_upstream() {
    use arbor_app::operations::ReferenceEdit::Delete;
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        t.f.git(&["commit", "-am", "Advance"]);
        t.f.git(&["branch", "--track", "topic", "main"]);
        t.f.git(&["branch", "-f", "topic", "HEAD"]);
        let topic = t.branch("topic").await;
        assert!(topic.merged && !topic.merged_upstream && !topic.tracking_missing);
        assert!(t.execute(Action::Reference(Delete(topic))).await.is_err());
        t.f.git(&["branch", "-d", "main"]);
        let gone = t.branch("topic").await;
        assert!(gone.tracking_missing && gone.delete_issue().is_some());
        assert!(t.execute(Action::Reference(Delete(gone))).await.is_err());
        t.f.git(&["branch", "--unset-upstream", "topic"]);
        t.f.git(&["branch", "main", "HEAD^"]);
        t.f.git(&["switch", "main"]);
        let ahead = t.branch("topic").await;
        assert!(!ahead.merged && ahead.delete_issue().is_some());
        assert!(t.execute(Action::Reference(Delete(ahead))).await.is_err());
        assert_eq!(
            t.f.git(&["rev-parse", "topic"]),
            t.f.git(&["rev-parse", "fix/retry-cap"])
        );
    }
}

#[tokio::test]
async fn tag_review_distinguishes_object_and_target_without_reading_target_text() {
    use arbor_app::operations::ReferenceEdit::Tag;
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let tip = t.branch("main").await.tip;
        let message = "Café v1\n\n# Keep this line\n🦀\n";
        t.execute(Action::Reference(Tag(
            "release".into(),
            tip.clone(),
            Some(message.into()),
        )))
        .await
        .unwrap();
        t.f.git(&["tag", "data", "HEAD:README.md"]);
        t.f.git(&["tag", "simple"]);
        let snapshot = t.snapshot().await;
        let token = Cancellation::default();
        let inspect = |name| t.git.tag_review(&snapshot, name, &token);
        let tag = inspect("release").await.unwrap();
        assert_ne!(tag.object, tip);
        assert_eq!(tag.target, tip);
        assert_eq!(tag.kind, "commit");
        assert_eq!(tag.embedded_name, "release");
        assert_eq!(tag.annotation.as_deref(), Some(message));
        assert!(tag.tagger.contains("Jamie Lee") && !tag.created.is_empty());
        let data = inspect("data").await.unwrap();
        assert_eq!(data.kind, "blob");
        assert!(data.annotation.is_none() && data.tagger.is_empty());
        let simple = inspect("simple").await.unwrap();
        assert!(simple.annotation.is_none() && simple.object == tip && simple.target == tip);
        t.f.git(&["tag", "-f", "release"]);
        assert!(inspect("release").await.is_err());
        t.f.git(&["symbolic-ref", "refs/tags/reserved", "refs/heads/future"]);
        assert!(
            t.execute(Action::Reference(Tag("reserved".into(), tip.clone(), None)))
                .await
                .is_err()
        );
        assert_eq!(
            t.f.git(&["symbolic-ref", "refs/tags/reserved"]),
            b"refs/heads/future\n"
        );
        t.f.git(&["config", "tag.gpgSign", "true"]);
        let err = t
            .execute(Action::Reference(Tag("light".into(), tip, None)))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Signing"), "{err}");
    }
}

#[tokio::test]
async fn tag_review_late_symbolic_redirect_cannot_delete_main() {
    use arbor_app::operations::ReferenceEdit::Untag;
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let tip = t.branch("main").await.tip;
        t.f.git(&["tag", "alias", "main"]);
        let shim = t.f.git_script(
            r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
for arg in "$@"; do
    if [ "$arg" = -d ]; then
        /usr/bin/git symbolic-ref refs/tags/alias refs/heads/main || exit 44
        : > "$HOME/swapped"
        break
    fi
done
exec /usr/bin/git "$@"
"#,
        );
        let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
        let _ = runner
            .execute(
                Plan::new(
                    t.snapshot().await,
                    Action::Reference(Untag("alias".into(), tip.clone())),
                ),
                t.db.clone(),
            )
            .await;
        assert!(t.f.home().join("swapped").exists());
        assert_eq!(
            t.f.git(&["rev-parse", "refs/heads/main"]).trim_ascii(),
            tip.full().as_bytes()
        );
    }
}

#[tokio::test]
async fn publish_preview_never_uses_another_servers_tips() {
    use arbor_app::operations::Transfer;
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        for name in ["public", "private"] {
            let path = t.f.home().join(format!("{name}.git"));
            let url = path.to_str().unwrap();
            t.f.git(&["init", "--bare", &format!("--object-format={format}"), url]);
            t.f.git(&["remote", "add", name, url]);
        }
        t.f.git(&["push", "public", "main"]);
        t.f.git(&["commit", "-m", "Review internal retry settings"]);
        t.f.git(&["push", "private", "HEAD:refs/heads/internal"]);
        let published = t.f.git(&["rev-parse", "refs/remotes/private/internal"]);
        let token = Cancellation::default();
        let preview = async |remote: &str| {
            t.git
                .prepare(
                    t.snapshot().await.as_ref(),
                    Transfer::Publish,
                    remote,
                    &token,
                )
                .await
                .unwrap()
        };
        let public = preview("public").await;
        assert!(
            public
                .commits
                .iter()
                .any(|c| c.subject == "Review internal retry settings"),
            "{public:?}"
        );
        assert!(!public.whole_history && !public.truncated);
        assert!(
            !public
                .commits
                .iter()
                .any(|c| c.subject == "Initial retry policy")
        );
        let private = preview("private").await;
        assert!(private.commits.is_empty(), "{private:?}");
        let second = t.f.home().join("second.git");
        t.f.git(&[
            "init",
            "--bare",
            &format!("--object-format={format}"),
            second.to_str().unwrap(),
        ]);
        t.f.git(&[
            "remote",
            "set-url",
            "--push",
            "private",
            second.to_str().unwrap(),
        ]);
        let split = preview("private").await;
        assert!(split.whole_history);
        assert!(
            split
                .commits
                .iter()
                .any(|c| c.subject == "Review internal retry settings")
                && split
                    .commits
                    .iter()
                    .any(|c| c.subject == "Initial retry policy"),
            "{split:?}"
        );
        assert!(t.execute(Action::Transfer(private)).await.is_err());
        assert!(
            t.f.git(&["--git-dir", second.to_str().unwrap(), "for-each-ref"])
                .is_empty()
        );
        t.execute(Action::Transfer(public)).await.unwrap();
        assert_eq!(
            t.f.git(&[
                "--git-dir",
                t.f.home().join("public.git").to_str().unwrap(),
                "rev-parse",
                "fix/retry-cap"
            ]),
            published
        );
    }
}

#[tokio::test]
async fn outgoing_preview_uses_real_history_despite_local_replacements() {
    use arbor_app::operations::Transfer;
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let path = t.f.home().join("preview.git");
        let url = path.to_str().unwrap();
        t.f.git(&["init", "--bare", &format!("--object-format={format}"), url]);
        t.f.git(&["remote", "add", "origin", url]);
        t.f.git(&["commit", "-m", "Include diagnostics"]);
        t.f.git(&["replace", "HEAD", "main"]);
        let p = t
            .git
            .prepare(
                t.snapshot().await.as_ref(),
                Transfer::Publish,
                "origin",
                &Cancellation::default(),
            )
            .await
            .unwrap();
        assert!(
            p.commits.iter().any(|c| c.subject == "Include diagnostics")
                && p.commits
                    .iter()
                    .any(|c| c.subject == "Initial retry policy"),
            "{p:?}"
        );
        assert_eq!(p.commits.len(), 2);
    }
}

#[tokio::test]
async fn publish_marks_the_boundary_but_replacement_never_truncates_displaced_history() {
    use arbor_app::operations::Transfer;
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        t.f.add_graph();
        t.f.git(&["commit", "-am", "Current work"]);
        t.f.git(&["switch", "history-248"]);
        let path = t.f.home().join("preview.git");
        let url = path.to_str().unwrap();
        t.f.git(&[
            "init",
            "--bare",
            &format!("--object-format={format}"),
            "-b",
            "main",
            url,
        ]);
        t.f.git(&["remote", "add", "origin", url]);
        let token = Cancellation::default();
        let s = t.snapshot().await;
        let pub_plan = t
            .git
            .prepare(&s, Transfer::Publish, "origin", &token)
            .await
            .unwrap();
        assert!(pub_plan.truncated && !pub_plan.whole_history);
        assert_eq!(pub_plan.commits.len(), 50);
        for (row, id) in pub_plan
            .commits
            .iter()
            .zip(t.f.git(&["rev-list", "-50", "HEAD"]).split(|&b| b == b'\n'))
        {
            assert_eq!(row.id.full().as_bytes(), id);
        }
        t.f.git(&["switch", "fix/retry-cap"]);
        t.f.git(&[
            "push",
            "origin",
            "main",
            "history-248^1~145:refs/heads/fix/retry-cap",
        ]);
        t.f.git(&["branch", "--set-upstream-to=origin/fix/retry-cap"]);
        let s = t.snapshot().await;
        let plan = t
            .git
            .prepare(&s, Transfer::Replace, "origin", &token)
            .await
            .unwrap();
        let review = t.git.inspect_replace(&s, &plan, &token).await.unwrap();
        assert_eq!(review.displaced.len(), 100);
        assert_eq!(review.displaced[0].subject, "Retry sample 100");
        assert_eq!(review.displaced[99].subject, "Retry sample 1");
        t.f.git(&[
            "push",
            "origin",
            "history-248^1~144:refs/heads/fix/retry-cap",
        ]);
        let s = t.snapshot().await;
        let plan = t
            .git
            .prepare(&s, Transfer::Replace, "origin", &token)
            .await
            .unwrap();
        let err = t.git.inspect_replace(&s, &plan, &token).await.unwrap_err();
        assert!(err.to_string().contains("100 displaced"), "{err}");
    }
}

#[tokio::test]
async fn remote_approval_blocks_ambiguous_tracking_protected_topics_and_extra_updates() {
    use arbor_app::operations::{Transfer, replacement_issue};
    let t = Test::new(Fixture::mixed("sha256"));
    let path = t.f.home().join("preview.git");
    let url = path.to_str().unwrap();
    t.f.git(&[
        "init",
        "--bare",
        "--object-format=sha256",
        "-b",
        "main",
        url,
    ]);
    t.f.git(&["remote", "add", "origin", url]);
    t.f.git(&["push", "-u", "origin", "main", "fix/retry-cap"]);
    let token = Cancellation::default();
    let prepare = async |kind| {
        t.git
            .prepare(t.snapshot().await.as_ref(), kind, "origin", &token)
            .await
    };
    for key in ["remote.origin.mirror", "push.pushOption"] {
        t.f.git(&["config", key, "true"]);
        assert!(prepare(Transfer::Push).await.is_err());
        t.f.git(&["config", "--unset", key]);
    }
    t.f.git(&[
        "config",
        "--add",
        "branch.fix/retry-cap.merge",
        "refs/heads/main",
    ]);
    assert!(prepare(Transfer::Push).await.is_err());
    t.f.git(&[
        "config",
        "--unset",
        "branch.fix/retry-cap.merge",
        "refs/heads/main",
    ]);
    t.f.git(&["commit", "-am", "Deliver only the selected branch"]);
    t.f.git(&["tag", "-a", "private", "-m", "local tag"]);
    t.f.git(&["config", "push.followTags", "true"]);
    t.f.git(&["config", "remote.origin.push", "HEAD:refs/heads/extra"]);
    let plan = prepare(Transfer::Push).await.unwrap();
    t.execute(Action::Transfer(plan)).await.unwrap();
    assert_eq!(
        t.f.git(&["--git-dir", url, "for-each-ref", "--format=%(refname)"]),
        b"refs/heads/fix/retry-cap\nrefs/heads/main\n"
    );
    let mut state = (*t.snapshot().await).clone();
    assert_eq!(replacement_issue(&state), None);
    state.features.shallow = Some([1; 32]);
    assert!(replacement_issue(&state).unwrap().contains("shallow"));
    t.f.git(&["switch", "-c", "ReLeAsE/candidate"]);
    t.f.git(&["push", "-u", "origin", "ReLeAsE/candidate"]);
    let protected = t.snapshot().await;
    assert!(replacement_issue(&protected).unwrap().contains("protected"));
    assert!(prepare(Transfer::Replace).await.is_err());
}

#[tokio::test]
async fn recovery_cleanup_preserves_replaced_copy_after_restart() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        t.execute(Action::Discard(t.patch("README.md", Side::Unstaged).await))
            .await
            .unwrap();
        let row = t.db.archives(&t.repo).unwrap().remove(0);
        let dir = t.f.home().join("store");
        let saved = dir.join(&row.locator);
        let original = fs::read(&saved).unwrap();
        let other = vec![b'x'; original.len()];
        assert_ne!(original, other);
        fs::write(&saved, &other).unwrap();
        rusqlite::Connection::open(dir.join("Arbor.sqlite"))
            .unwrap()
            .execute("UPDATE recovery SET expires=0 WHERE id=?", [row.id])
            .unwrap();
        let t = Test::new(t.f);
        let index = t.f.git(&["ls-files", "--stage", "-z"]);
        let head = t.f.git(&["rev-parse", "HEAD"]);
        let action = Action::Branch {
            name: "retry".into(),
            start: None,
            switch: false,
        };
        let receipt = t.execute(action).await.unwrap();
        assert!(receipt.verified && receipt.cleanup_deferred);
        assert!(
            saved.exists(),
            "Expiry deleted a different file with the same size"
        );
        assert!(t.execute(Action::RemoveBackup(row.id)).await.is_err());
        assert_eq!(fs::read(&saved).unwrap(), other);
        assert!(t.db.read_copy(&t.repo, row.id).is_err());
        assert_eq!(t.db.archives(&t.repo).unwrap().len(), 1);
        assert_eq!(t.f.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), index);
        assert_eq!(t.f.git(&["rev-parse", "retry"]), head);
        fs::write(&saved, &original).unwrap();
        t.execute(Action::RemoveBackup(row.id)).await.unwrap();
        assert!(!saved.exists());
    }
}

#[tokio::test]
async fn recovery_cleanup_refuses_indirect_protection_at_identical_object() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let before = t.f.git(&["rev-parse", "HEAD"]);
        t.f.git(&["branch", "preserved"]);
        let amend = t
            .execute(Action::Amend {
                reviewed: staged(&t.git, &t.repo).await,
                message: "Amended".into(),
            })
            .await
            .unwrap();
        let row = t.db.archives(&t.repo).unwrap().remove(0);
        assert_eq!(row.operation, amend.id);
        let name = &row.locator;
        t.f.git(&["symbolic-ref", name, "refs/heads/preserved"]);
        assert_eq!(t.f.git(&["rev-parse", name]), before);
        use arbor_app::GitRead;
        t.f.git(&["update-ref", "refs/arbor/recovery/500", "HEAD"]);
        let pending = Plan::new(t.snapshot().await, Action::RemoveBackup(row.id));
        let (_, guard) = t.db.begin(&pending).unwrap();
        drop(guard);
        let refs = t
            .git
            .recovery_refs(&t.repo, &Cancellation::default())
            .await
            .unwrap();
        let audit = t.db.audit(&t.repo, refs).unwrap();
        assert_eq!(audit.unrecorded.len(), 1);
        assert_eq!(audit.unrecorded[0].name, "refs/arbor/recovery/500");
        assert!(
            audit
                .notices
                .iter()
                .any(|line| line.contains("is symbolic"))
        );
        assert!(
            audit
                .notices
                .iter()
                .any(|line| line.contains("Interrupted operation"))
        );
        assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Interrupted");
        assert!(
            t.execute(Action::RemoveBackup(row.id)).await.is_err(),
            "Removal accepted a symbolic replacement"
        );
        assert_eq!(t.f.git(&["symbolic-ref", name]), b"refs/heads/preserved\n");
        assert_eq!(t.f.git(&["rev-parse", "preserved"]), before);
        assert_eq!(t.db.archives(&t.repo).unwrap().len(), 1);
        t.f.git(&["update-ref", "--no-deref", name, "preserved"]);
        t.execute(Action::RemoveBackup(row.id)).await.unwrap();
        assert!(t.db.archives(&t.repo).unwrap().is_empty());
        assert_eq!(t.f.git(&["rev-parse", "preserved"]), before);
    }
}

#[tokio::test]
async fn recovery_cleanup_checks_file_identity_and_refuses_linked_or_redirected_data() {
    use std::os::unix::fs::symlink;
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        t.file("src/http/retry.rs", Side::Unstaged).await;
        let record = t.db.archives(&t.repo).unwrap().remove(0);
        let dir = t.f.home().join("store");
        let path = dir.join(&record.locator);
        let other = dir.join("separate");
        let contents = fs::read(&path).unwrap();
        fs::rename(&path, &other).unwrap();
        for hard in [true, false] {
            if hard {
                fs::hard_link(&other, &path).unwrap();
            } else {
                symlink(&other, &path).unwrap();
            }
            assert!(t.db.read_copy(&t.repo, record.id).is_err());
            assert!(t.execute(Action::RemoveBackup(record.id)).await.is_err());
            assert_eq!(fs::read(&other).unwrap(), contents);
            assert_eq!(path.symlink_metadata().unwrap().is_symlink(), !hard);
            fs::remove_file(&path).unwrap();
        }
        fs::rename(&other, &path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(t.db.read_copy(&t.repo, record.id).is_err());
        assert!(t.execute(Action::RemoveBackup(record.id)).await.is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let parked = dir.join(format!("{}.removing", record.locator));
        fs::write(&parked, b"unrelated").unwrap();
        assert!(t.execute(Action::RemoveBackup(record.id)).await.is_err());
        assert_eq!(fs::read(&parked).unwrap(), b"unrelated");
        assert_eq!(fs::read(&path).unwrap(), contents);
        fs::remove_file(parked).unwrap();
        assert_eq!(t.db.read_copy(&t.repo, record.id).unwrap(), contents);
        t.execute(Action::RemoveBackup(record.id)).await.unwrap();
        assert!(!path.exists());
    }
}

#[tokio::test]
async fn recovery_cleanup_interrupted_after_rename_allows_verified_export_only() {
    const CHILD: &str = "ARBOR_TEST_EXPIRY_EXIT";
    if let Some(root) = std::env::var_os(CHILD) {
        let home = std::path::PathBuf::from(root);
        assert_eq!(
            fs::read(home.join("marker")).unwrap(),
            b"disposable cleanup test"
        );
        let dir = home.join("store");
        let repo = Arc::new(inspect(&home.join("atlas")).unwrap());
        let db = Arc::new(Database::open(&dir).unwrap());
        let archive = db.archives(&repo).unwrap().remove(0);
        let git = Runner::isolated(&home).unwrap();
        let s = git.snapshot(repo, &Cancellation::default()).await.unwrap();
        let plan = Plan::new(Arc::new(s), Action::RemoveBackup(archive.id));
        let (id, _lease) = db.begin(&plan).unwrap();
        db.phase(id, "Running", None, false).unwrap();
        // Model death between the no-replace rename and unlink, while
        // SQLite still owns an uncommitted DELETE under the writer lock.
        let sql = rusqlite::Connection::open(dir.join("Arbor.sqlite")).unwrap();
        sql.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert_eq!(
            sql.execute("DELETE FROM recovery WHERE id=?", [archive.id])
                .unwrap(),
            1
        );
        fs::rename(
            dir.join(&archive.locator),
            dir.join(format!("{}.removing", archive.locator)),
        )
        .unwrap();
        std::process::exit(74);
    }
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let original = fs::read(t.f.root.join("README.md")).unwrap();
        t.execute(Action::Discard(t.patch("README.md", Side::Unstaged).await))
            .await
            .unwrap();
        let row = t.db.archives(&t.repo).unwrap().remove(0);
        let head = t.f.git(&["rev-parse", "HEAD"]);
        let index = t.f.git(&["ls-files", "--stage", "-z"]);
        let f = t.f;
        drop(t.db);
        fs::write(f.home().join("marker"), b"disposable cleanup test").unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "recovery_cleanup_interrupted_after_rename_allows_verified_export_only",
                "--nocapture",
            ])
            .env(CHILD, f.home())
            .output()
            .unwrap();
        assert_eq!(
            child.status.code(),
            Some(74),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        let parked = f
            .home()
            .join("store")
            .join(format!("{}.removing", row.locator));
        let dir = f.home().join("store");
        for pass in 0..2 {
            let db = Database::open(&dir).unwrap();
            let warnings = db.audit(&t.repo, Default::default()).unwrap().notices;
            assert!(warnings.iter().any(|s| s.contains("Interrupted removal")));
            let entries = db.activity(&t.repo).unwrap();
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[0].phase, "Interrupted");
            let record = db.archives(&t.repo).unwrap().remove(0);
            assert_eq!(record.id, row.id);
            assert!(record.expected.is_none());
            let out = f.home().join(format!("export-{pass}"));
            db.save_copy(&t.repo, record.id, out.clone()).unwrap();
            assert_eq!(fs::read(out).unwrap(), original);
            assert_eq!(fs::read(&parked).unwrap(), original);
            assert!(!dir.join(&row.locator).exists());
        }
        let t = Test::new(f);
        assert!(t.execute(Action::Restore(row.id)).await.is_err());
        assert!(t.execute(Action::RemoveBackup(row.id)).await.is_err());
        assert_eq!(t.f.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), index);
        assert_eq!(fs::read(t.f.root.join("README.md")).unwrap(), b"Atlas\n");
        fs::write(&parked, vec![b'!'; original.len()]).unwrap();
        assert!(t.db.read_copy(&t.repo, row.id).is_err());
    }
}

#[tokio::test]
async fn merge_draft_survives_pause_and_reopen_then_retires_after_verified_continue() {
    use arbor_app::{
        message::{Request, Target},
        store::Store,
    };
    for format in ["sha1", "sha256"] {
        let (t, source) = change_conflict(format, ChangeKind::Pick);
        let start = t.snapshot().await;
        let key = Target::new(&start, Some(source.clone())).unwrap();
        let mut record = t.db.message(&t.repo, Request::Load(key.clone())).unwrap();
        record.message = "Integrate changes\n\nPreserve both values".into();
        let saved = t.db.message(&t.repo, Request::Save(record)).unwrap();
        let mut plan = Plan::new(start, t.merge(&source, &saved.message).await);
        plan.reviewed_message = Some(Box::new(saved.clone()));
        assert!(t.git.execute(plan, t.db.clone()).await.unwrap().verified);
        let t = Test::new(t.f);
        assert_eq!(
            t.db.message(&t.repo, Request::Load(key.clone())).unwrap(),
            saved
        );
        assert_eq!(t.snapshot().await.operation, arbor_domain::Operation::Merge);
        t.f.write("limits", "both\n");
        t.f.git(&["add", "limits"]);
        let snapshot = t.snapshot().await;
        let mut plan = Plan::new(snapshot, Action::Integrate(Integration::Continue));
        assert!(saved.matches(&plan), "{:?}", plan.expected.prepared_message);
        plan.reviewed_message = Some(Box::new(saved.clone()));
        let receipt = t.git.execute(plan, t.db.clone()).await.unwrap();
        assert!(receipt.verified && receipt.committed.is_some());
        assert_eq!(commit_id(&t, "HEAD^"), key.tip);
        assert_eq!(commit_id(&t, "HEAD^2"), source);
        assert!(
            t.db.message(&t.repo, Request::Load(key))
                .unwrap()
                .message
                .is_empty()
        );
        assert!(
            t.f.git(&["show", "-s", "--format=%B"])
                .starts_with(saved.message.as_bytes())
        );
    }
}

#[tokio::test]
async fn amend_retains_failed_and_superseded_drafts_and_retires_only_verified_revision() {
    use arbor_app::{
        message::{Request, Target},
        store::Store,
    };
    for format in ["sha1", "sha256"] {
        for newer in [false, true] {
            let t = Test::new(Fixture::mixed(format));
            t.f.git(&[
                "commit",
                "-m",
                "Add tests",
                "--author=Casey Park <casey@example.invalid>",
            ]);
            let state = t.snapshot().await;
            let key = Target::new(&state, None).unwrap();
            let load = || t.db.message(&t.repo, Request::Load(key.clone())).unwrap();
            let mut draft = load();
            draft.message = "Describe limits\n\nBody 🔖".into();
            let submitted = t.db.message(&t.repo, Request::Save(draft)).unwrap();
            let tree = commit_id(&t, "HEAD^{tree}");
            let parent = commit_id(&t, "HEAD^");
            let patch = staged(&t.git, &t.repo).await;
            let make = || {
                let mut plan = Plan::new(
                    state.clone(),
                    Action::Amend {
                        message: submitted.message.clone(),
                        reviewed: patch.clone(),
                    },
                );
                plan.reviewed_message = Some(Box::new(submitted.clone()));
                plan
            };
            let hook = ".git/hooks/pre-commit";
            t.f.write(hook, "#!/bin/sh\nexit 1\n");
            fs::set_permissions(t.f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
            assert!(t.git.execute(make(), t.db.clone()).await.is_err());
            assert_eq!(load(), submitted);
            t.f.write(hook, "#!/bin/sh\nexit 0\n");
            let mut next = submitted.clone();
            if newer {
                next.message = "Newer revision".into();
                next = t.db.message(&t.repo, Request::Save(next)).unwrap();
            }
            let receipt = t.git.execute(make(), t.db.clone()).await.unwrap();
            assert!(receipt.verified && receipt.committed.is_some());
            assert_eq!(commit_id(&t, "HEAD^{tree}"), tree);
            assert_eq!(commit_id(&t, "HEAD^"), parent);
            assert_eq!(
                commit_id(&t, &format!("refs/arbor/recovery/{}", receipt.id)),
                key.tip
            );
            assert_eq!(t.f.git(&["show", "-s", "--format=%an"]), b"Casey Park\n");
            if newer {
                assert_eq!(load(), next)
            } else {
                assert!(load().message.is_empty())
            }
        }
    }
}

#[tokio::test]
async fn failed_receipt_and_failed_draft_retirement_never_resubmit_an_amend() {
    use arbor_app::{
        message::{Request, Target},
        store::Store,
    };
    for lost_receipt in [true, false] {
        let t = Test::new(Fixture::mixed("sha256"));
        t.f.git(&["commit", "-m", "First draft"]);
        let state = t.snapshot().await;
        let key = Target::new(&state, None).unwrap();
        let load = || t.db.message(&t.repo, Request::Load(key.clone())).unwrap();
        let mut draft = load();
        draft.message = "Replace once".into();
        let saved = t.db.message(&t.repo, Request::Save(draft)).unwrap();
        let mut plan = Plan::new(
            state,
            Action::Amend {
                message: saved.message.clone(),
                reviewed: staged(&t.git, &t.repo).await,
            },
        );
        plan.reviewed_message = Some(Box::new(saved.clone()));
        let peer = rusqlite::Connection::open(t.f.home().join("store/Arbor.sqlite")).unwrap();
        let trigger = if lost_receipt {
            "CREATE TRIGGER reject_result BEFORE UPDATE ON operations WHEN NEW.phase='Applied' BEGIN SELECT RAISE(ABORT,'interrupted receipt'); END;"
        } else {
            "CREATE TRIGGER reject_clear BEFORE UPDATE ON drafts WHEN NEW.message='' BEGIN SELECT RAISE(ABORT,'full disk'); END;"
        };
        peer.execute_batch(trigger).unwrap();
        let outcome = t.git.execute(plan, t.db.clone()).await;
        if lost_receipt {
            assert!(outcome.is_err());
        } else {
            let receipt = outcome.unwrap();
            assert!(receipt.verified && receipt.summary.contains("could not be cleared"));
        }
        assert_eq!(load(), saved);
        assert_eq!(t.f.git(&["log", "-1", "--format=%s"]), b"Replace once\n");
        assert_eq!(
            t.f.git(&["reflog", "--format=%gs"])
                .split(|&b| b == b'\n')
                .filter(|v| v.starts_with(b"commit (amend):"))
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn push_stop_distinguishes_missing_tracking_from_missing_advertisement() {
    use arbor_app::operations::{PushReason, PushStop, Transfer};
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let path = t.f.home().join("public.git");
        let url = path.to_str().unwrap();
        t.f.git(&[
            "init",
            "--bare",
            "-b",
            "main",
            &format!("--object-format={format}"),
            url,
        ]);
        t.f.git(&["remote", "add", "origin", url]);
        t.f.git(&["push", "-u", "origin", "HEAD:refs/heads/public/retry"]);
        let s = t.snapshot().await;
        let token = Cancellation::default();
        let plan = t
            .git
            .prepare(&s, Transfer::Push, "origin", &token)
            .await
            .unwrap();
        assert_eq!(plan.target, "public/retry");
        let hook = t.f.root.join(".git/hooks/pre-push");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\ntouch \"$HOME/push-started\"\nexit 1\n").unwrap();
        fs::set_permissions(hook, fs::Permissions::from_mode(0o755)).unwrap();
        t.f.git(&[
            "--git-dir",
            url,
            "update-ref",
            "-d",
            "refs/heads/public/retry",
        ]);
        let err = t.execute(Action::Transfer(plan)).await.unwrap_err();
        let absent = err.downcast_ref::<PushStop>().unwrap();
        assert_eq!(absent.reason, PushReason::RemoteChanged(None));
        assert!(absent.matches(&s) && absent.comparison().is_none());
        assert!(!err.to_string().contains(url));
        assert!(!t.f.home().join("push-started").exists());
        assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Failed");
        assert_eq!(s, t.snapshot().await);
        t.f.git(&["update-ref", "-d", "refs/remotes/origin/public/retry"]);
        let changed = t.snapshot().await;
        assert!(!absent.matches(&changed));
        let err = t
            .git
            .prepare(&changed, Transfer::Push, "origin", &token)
            .await
            .unwrap_err();
        let missing = err.downcast_ref::<PushStop>().unwrap();
        assert_eq!(missing.reason, PushReason::MissingTracking);
        assert!(missing.matches(&changed) && !missing.matches(&s));
        assert_eq!(missing.tracking, None);
        assert!(missing.comparison().is_none());
        let mut unrelated = changed.as_ref().clone();
        unrelated.status.upstream = Some(b"origin/other".to_vec());
        assert!(!missing.matches(&unrelated));
        unrelated.status = changed.status.clone();
        unrelated.status.head = Some(arbor_domain::Head::Detached(missing.source.clone()));
        assert!(!missing.matches(&unrelated));
        assert_eq!(t.db.activity(&t.repo).unwrap().len(), 1);
        assert_eq!(s.index, changed.index);
    }
}

#[tokio::test]
async fn push_stop_uses_observed_tip_before_sending_and_rejects_other_git_failures() {
    use arbor_app::operations::{PushReason, PushStop, Transfer};
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let path = t.f.home().join("public.git");
        let url = path.to_str().unwrap();
        t.f.git(&[
            "init",
            "--bare",
            "-b",
            "main",
            &format!("--object-format={format}"),
            url,
        ]);
        t.f.git(&["remote", "add", "origin", url]);
        t.f.git(&["push", "-u", "origin", "HEAD:refs/heads/shared"]);
        let s = t.snapshot().await;
        let token = Cancellation::default();
        let plan = t
            .git
            .prepare(&s, Transfer::Push, "origin", &token)
            .await
            .unwrap();
        let peer =
            t.f.git(&["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "peer"]);
        let id = arbor_domain::Oid::parse(peer.trim_ascii()).unwrap();
        // Newer Git also moves origin/shared when this checkout pushes to the URL
        // of origin. Let the server fetch the commit, as if someone else sent it.
        let from = t.f.root.to_str().unwrap();
        let shared = format!("{}:refs/heads/shared", id.full());
        t.f.git(&["--git-dir", url, "fetch", from, &shared]);
        let err = t.execute(Action::Transfer(plan)).await.unwrap_err();
        let stop = err.downcast_ref::<PushStop>().unwrap();
        assert_eq!(stop.reason, PushReason::RemoteChanged(Some(id.clone())));
        assert!(stop.matches(&s) && stop.comparison().is_none());
        assert_eq!(stop.tracking, Some(commit_id(&t, "HEAD")));
        assert_eq!(s, t.snapshot().await);
        assert_eq!(t.f.git(&["--git-dir", url, "rev-parse", "shared"]), peer);
        t.f.git(&["fetch", "origin"]);
        let updated = t.snapshot().await;
        let err = t
            .git
            .prepare(&updated, Transfer::Push, "origin", &token)
            .await
            .unwrap_err();
        let behind = err.downcast_ref::<PushStop>().unwrap();
        assert_eq!(behind.reason, PushReason::NonFastForward);
        assert_eq!(updated.status.divergence, Some((0, 1)));
        assert!(behind.matches(&updated) && !stop.matches(&updated));
        assert_eq!(
            behind.comparison(),
            Some(Comparison::Commit {
                parent: Some(commit_id(&t, "HEAD")),
                target: id
            })
        );
        // Use an otherwise valid snapshot with a missing object to exercise
        // merge-base exit 128. It must not offer comparison as if behind.
        let mut missing = updated.as_ref().clone();
        let tracking = missing
            .refs
            .iter_mut()
            .find(|r| r.name == b"refs/remotes/origin/shared")
            .unwrap();
        tracking.tip =
            arbor_domain::Oid::parse("a".repeat(tracking.tip.full().len()).as_bytes()).unwrap();
        let error = t
            .git
            .prepare(&missing, Transfer::Push, "origin", &token)
            .await
            .unwrap_err();
        assert!(!error.is::<PushStop>());
        assert!(!behind.matches(&missing));
    }
}

#[tokio::test]
async fn interrupted_amend_can_preserve_only_the_reviewed_recovery_commit() {
    use arbor_app::{Answer, GitRead, Query};
    const ROOT: &str = "ARBOR_EXIT_DURING_PROTECTION";
    if let Some(path) = std::env::var_os(ROOT) {
        let home = std::path::PathBuf::from(path);
        assert_eq!(
            fs::read(home.join("marker")).unwrap(),
            b"isolated protection test"
        );
        let git = Runner::new(Fixture::launcher(), home.clone()).unwrap();
        let repo = Arc::new(inspect(&home.join("atlas")).unwrap());
        let store = Arc::new(Database::open(&home.join("store")).unwrap());
        let snapshot = git
            .snapshot(repo.clone(), &Cancellation::default())
            .await
            .unwrap();
        let plan = Plan::new(
            Arc::new(snapshot),
            Action::Amend {
                reviewed: staged(&git, &repo).await,
                message: "Must never land".into(),
            },
        );
        support::exit_during_write(git.execute(plan, store), &home.join("protected"), 79).await
    }
    for format in ["sha1", "sha256"] {
        let f = Fixture::mixed(format);
        f.git(&["commit", "-m", "Earlier tip"]);
        let prior = f.git(&["rev-parse", "HEAD"]);
        fs::write(f.home().join("marker"), b"isolated protection test").unwrap();
        f.git_script(
            br#"#!/bin/sh
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
/usr/bin/git "$@" || exit $?
case " $* " in
    *" update-ref "*" --stdin "*)
        : > "$HOME/protected"
        sleep 0.5 ;;
esac
"#,
        );
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "interrupted_amend_can_preserve_only_the_reviewed_recovery_commit",
                "--nocapture",
            ])
            .env(ROOT, f.home())
            .output()
            .unwrap();
        assert_eq!(
            child.status.code(),
            Some(79),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        assert_eq!(prior, f.git(&["rev-parse", "HEAD"]));
        f.git(&["commit", "--allow-empty", "-m", "Independent work"]);
        f.git(&["add", "README.md"]);
        let t = Test::new(f);
        let audit = || audit_after_exit(&t.db, &t.git, &t.repo);
        let first = audit().await;
        assert_eq!(first.unrecorded.len(), 1);
        assert_eq!(first.notices.len(), 2);
        let source = first.unrecorded[0].clone();
        assert_eq!(source.object.full().as_bytes(), prior.trim_ascii());
        let log = t.db.activity(&t.repo).unwrap();
        assert_eq!((&*log[0].phase, &*log[0].title), ("Interrupted", "Amend"));
        let inspect = || async {
            t.git
                .read(
                    Query::InspectProtection(t.snapshot().await, source.clone()),
                    Cancellation::default(),
                )
                .await
        };
        let Answer::Protection(_, shown, subject) = inspect().await.unwrap() else {
            panic!()
        };
        assert_eq!(shown, source);
        assert_eq!(subject, "Earlier tip");
        let create = |name: &str| Action::PreserveCommit(source.clone(), name.into());
        let head = t.f.git(&["rev-parse", "HEAD"]);
        let index = t.f.git(&["ls-files", "--stage", "-z"]);
        let disk = fs::read(t.f.root.join("src/http/retry.rs")).unwrap();
        assert!(t.execute(create("main")).await.is_err());
        t.f.git(&["config", "branch.stale.remote", "origin"]);
        assert!(t.execute(create("stale")).await.is_err());
        let name = "rescue/before";
        let target = "refs/heads/rescue/before";
        // Move the source after Arbor's final read, inside the Git launcher.
        let shim = t.f.git_script(
            br#"#!/bin/sh
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
for arg in "$@"; do
    if [ "$arg" = update-ref ]; then
        /usr/bin/git update-ref refs/arbor/recovery/1 HEAD || exit 1
        break
    fi
done
exec /usr/bin/git "$@"
"#,
        );
        let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
        assert!(
            runner
                .execute(Plan::new(t.snapshot().await, create(name)), t.db.clone())
                .await
                .is_err()
        );
        assert_eq!(t.f.git(&["rev-parse", &source.name]), head);
        assert!(t.f.git(&["for-each-ref", target]).is_empty());
        assert!(inspect().await.is_err());
        assert!(t.execute(create(name)).await.is_err());
        t.f.git(&["update-ref", &source.name, source.object.full()]);
        let receipt = t.execute(create(name)).await.unwrap();
        assert!(receipt.verified);
        assert_eq!(t.f.git(&["rev-parse", target]), prior);
        assert_eq!(t.f.git(&["rev-parse", &source.name]), prior);
        assert_eq!(t.f.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), index);
        assert_eq!(fs::read(t.f.root.join("src/http/retry.rs")).unwrap(), disk);
        assert!(t.db.archives(&t.repo).unwrap().is_empty());
        assert_eq!(audit().await.unrecorded, vec![source.clone()]);
        assert!(t.execute(create(name)).await.is_err());
        assert_eq!(
            t.db.activity(&t.repo).unwrap().last().unwrap().phase,
            "Interrupted"
        );
    }
}

#[tokio::test]
async fn preserve_requires_unrecorded_direct_commit_and_unused_branch_across_worktrees() {
    use arbor_app::{GitRead, Query, operations::UnrecordedRef};
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let token = Cancellation::default();
        let head = commit_id(&t, "HEAD");
        let branch = "refs/heads/rescue";
        let make = |name: &str, object: &arbor_domain::Oid| UnrecordedRef {
            name: name.into(),
            object: object.clone(),
        };
        let name = "refs/arbor/recovery/512-0";
        let source = make(name, &head);
        let invalid = "refs/arbor/recovery/unrelated";
        t.f.git(&["update-ref", invalid, "HEAD"]);
        let observed = t.git.recovery_refs(&t.repo, &token).await.unwrap();
        let audit = t.db.audit(&t.repo, observed).unwrap();
        assert!(audit.unrecorded.is_empty());
        assert_eq!(audit.notices.len(), 1);
        t.f.git(&["symbolic-ref", name, "refs/heads/main"]);
        let observed = t.git.recovery_refs(&t.repo, &token).await.unwrap();
        let audit = t.db.audit(&t.repo, observed).unwrap();
        assert_eq!(audit.notices.len(), 2);
        assert!(
            audit
                .notices
                .iter()
                .any(|line| line.contains("symbolic ref"))
        );
        assert!(audit.unrecorded.is_empty());
        for entry in [
            source.clone(),
            make(invalid, &head),
            make("refs/heads/main", &head),
        ] {
            assert!(
                t.git
                    .read(
                        Query::InspectProtection(t.snapshot().await, entry.clone()),
                        token.clone()
                    )
                    .await
                    .is_err()
            );
            assert!(
                t.execute(Action::PreserveCommit(entry, "rescue".into()))
                    .await
                    .is_err()
            );
        }
        t.f.git(&["tag", "-a", "v1", "-m", "tag"]);
        for rev in ["refs/tags/v1", "HEAD^{tree}", "HEAD:README.md"] {
            let object = commit_id(&t, rev);
            t.f.git(&["update-ref", "--no-deref", name, object.full()]);
            let entry = make(name, &object);
            assert!(
                t.git
                    .read(
                        Query::InspectProtection(t.snapshot().await, entry.clone()),
                        token.clone()
                    )
                    .await
                    .is_err()
            );
            assert!(
                t.execute(Action::PreserveCommit(entry, "rescue".into()))
                    .await
                    .is_err()
            );
        }
        t.f.git(&["update-ref", name, "HEAD"]);
        let peer = t.f.home().join("sibling");
        t.f.git(&[
            "worktree",
            "add",
            "--detach",
            peer.to_str().unwrap(),
            "HEAD",
        ]);
        let sibling = Arc::new(inspect(&peer).unwrap());
        assert!(
            t.f.command()
                .current_dir(&peer)
                .args(["symbolic-ref", "HEAD", branch])
                .output()
                .unwrap()
                .status
                .success()
        );
        let preserve = |name: &str| Action::PreserveCommit(source.clone(), name.into());
        let error = t.execute(preserve("rescue")).await.unwrap_err();
        assert!(error.to_string().contains("worktree"), "{error}");
        assert!(t.f.git(&["for-each-ref", branch]).is_empty());
        let plan = Plan::new(
            Arc::new(t.git.snapshot(sibling.clone(), &token).await.unwrap()),
            preserve("other"),
        );
        let (operation, guard) = t.db.begin(&plan).unwrap();
        t.db.record_ref(operation, name, &head).unwrap();
        t.db.phase(operation, "Interrupted", None, true).unwrap();
        drop(guard);
        assert!(t.db.archives(&t.repo).unwrap().is_empty());
        assert_eq!(t.db.archives(&sibling).unwrap().len(), 1);
        let observed = t.git.recovery_refs(&t.repo, &token).await.unwrap();
        assert!(t.db.audit(&t.repo, observed).unwrap().unrecorded.is_empty());
        assert!(
            t.execute(preserve("other"))
                .await
                .unwrap_err()
                .to_string()
                .contains("already recorded")
        );
        assert!(t.f.git(&["for-each-ref", "refs/heads/other"]).is_empty());
        assert_eq!(commit_id(&t, name), head);
        assert_eq!(commit_id(&t, "main"), head);
    }
}

#[tokio::test]
async fn damaged_private_backup_stops_discard_and_staging_before_the_live_write() {
    for format in ["sha1", "sha256"] {
        for which in ["discard", "stage"] {
            let t = Test::new(Fixture::mixed(format));
            let path = if which == "discard" {
                "README.md"
            } else {
                "src/http/retry.rs"
            };
            let disk = fs::read(t.f.root.join(path)).unwrap();
            let index = t.f.git(&["ls-files", "--stage", "-z"]);
            let patch = t.patch(path, Side::Unstaged).await;
            let action = if which == "discard" {
                Action::Discard(patch)
            } else {
                Action::Stage {
                    patch,
                    selection: vec![],
                }
            };
            fs::write(t.f.home().join("scenario"), which).unwrap();
            let shim = t.f.git_script(
                br#"#!/bin/sh
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
if [ ! -e "$HOME/changed" ]; then
    for copy in "$HOME"/store/copy-*; do
        [ -f "$copy" ] || continue
        case "$(cat "$HOME/scenario") $*" in
            discard*|stage*)
                printf 'X' | dd of="$copy" conv=notrunc 2>/dev/null || exit 1
                : > "$HOME/changed"
                ;;
        esac
    done
fi
exec /usr/bin/git "$@"
"#,
            );
            let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
            let result = runner
                .execute(Plan::new(t.snapshot().await, action), t.db.clone())
                .await;
            assert!(t.f.home().join("changed").exists());
            assert_eq!(
                fs::read(t.f.root.join(path)).unwrap(),
                disk,
                "{format} {which}"
            );
            assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), index);
            let error = result.unwrap_err();
            assert!(error.to_string().contains("backup"), "{error:#}");
            let copy = t.db.archives(&t.repo).unwrap().remove(0);
            assert!(t.db.read_copy(&t.repo, copy.id).is_err());
            assert!(copy.expected.is_none());
            assert_ne!(t.db.activity(&t.repo).unwrap()[0].phase, "Applied");
        }
    }
}

#[tokio::test]
async fn changed_support_directory_cannot_receive_private_backup_data() {
    for which in ["public", "symlink", "other", "inside"] {
        let t = Test::new(Fixture::mixed("sha1"));
        let store = t.f.home().join("store");
        let displaced = t.f.home().join("original");
        let destination = if which == "inside" {
            t.f.root.join(".git/data")
        } else {
            store.clone()
        };
        let db = if which == "inside" {
            Arc::new(Database::open(&destination).unwrap())
        } else {
            if which == "public" {
                fs::set_permissions(&store, fs::Permissions::from_mode(0o755)).unwrap();
            } else {
                fs::rename(&store, &displaced).unwrap();
                if which == "symlink" {
                    std::os::unix::fs::symlink(&displaced, &store).unwrap();
                } else {
                    fs::create_dir(&store).unwrap();
                    fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
                }
            }
            t.db.clone()
        };
        let path = "README.md";
        let before = fs::read(t.f.root.join(path)).unwrap();
        let plan = Plan::new(
            t.snapshot().await,
            Action::Discard(t.patch(path, Side::Unstaged).await),
        );
        let result = t.git.execute(plan, db).await;
        assert!(result.is_err(), "{which} allowed a discard");
        assert_eq!(fs::read(t.f.root.join(path)).unwrap(), before);
        for dir in [&destination, &displaced] {
            if dir.is_dir() {
                assert!(
                    !fs::read_dir(dir)
                        .unwrap()
                        .flatten()
                        .any(|f| f.file_name().to_string_lossy().starts_with("copy-")),
                    "{which} exposed a copy"
                );
            }
        }
    }
}

#[tokio::test]
async fn late_conflict_edits_survive_abort_and_skip_preparation() {
    for step in [Integration::Abort, Integration::Skip] {
        let t = Test::new(Fixture::conflicting());
        let path = "src/http/retry.rs";
        let old = fs::read(t.f.root.join(path)).unwrap();
        let stages = t.f.git(&["ls-files", "--stage", "-z"]);
        let before = t.snapshot().await;
        let shim = t.f.git_script(
            br#"#!/bin/sh
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
for arg in "$@"; do
    if [ "$arg" = update-ref ]; then
        printf 'My newer resolution\n' > "$HOME/atlas/src/http/retry.rs"
    fi
    if [ "$arg" = --abort ] || [ "$arg" = --skip ]; then
        : > "$HOME/ran"
    fi
done
exec /usr/bin/git "$@"
"#,
        );
        let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
        let outcome = runner
            .execute(
                Plan::new(before.clone(), Action::Integrate(step)),
                t.db.clone(),
            )
            .await;
        assert_eq!(
            fs::read(t.f.root.join(path)).unwrap(),
            b"My newer resolution\n"
        );
        assert!(!t.f.home().join("ran").exists());
        let error = outcome.unwrap_err();
        assert!(error.to_string().contains("changed"), "{error:#}");
        assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), stages);
        let after = t.snapshot().await;
        assert_eq!(before.status.head, after.status.head);
        assert_eq!(before.operation, after.operation);
        let log = t.db.activity(&t.repo).unwrap();
        assert_eq!(t.db.read_copy(&t.repo, log[0].copies[0].0).unwrap(), old);
    }
}

#[tokio::test]
async fn lost_backup_receipt_and_post_write_damage_have_different_outcomes() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let before = t.f.git(&["ls-files", "--stage", "-z"]);
        let path = "src/http/retry.rs";
        let disk = fs::read(t.f.root.join(path)).unwrap();
        let index = t.f.git(&["show", &format!(":{path}")]);
        let sql = rusqlite::Connection::open(t.f.home().join("store/Arbor.sqlite")).unwrap();
        sql.execute_batch(
            "CREATE TRIGGER refuse_copy BEFORE INSERT ON recovery BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
        let action = || async {
            Action::Stage {
                patch: t.patch(path, Side::Unstaged).await,
                selection: vec![],
            }
        };
        let error = t.execute(action().await).await.unwrap_err();
        assert!(
            error.to_string().contains("record the private backup"),
            "{error:#}"
        );
        assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), before);
        assert!(t.db.archives(&t.repo).unwrap().is_empty());
        assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Failed");
        let store = t.f.home().join("store");
        let reopened = Database::open(&store).unwrap();
        let audit = reopened.audit(&t.repo, Default::default()).unwrap();
        assert!(audit.notices.iter().any(|s| s.contains("Unrecorded file")));
        let orphan = fs::read_dir(&store)
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with("copy-1-"))
            .unwrap()
            .path();
        assert_eq!(fs::read(&orphan).unwrap(), index);
        let stop = error
            .downcast_ref::<arbor_app::operations::BackupStop>()
            .unwrap();
        assert!(stop.staged);
        assert_eq!(stop.path.bytes(), path.as_bytes());
        assert_ne!(stop.data.as_ref(), disk);
        assert!(!format!("{stop:?}").contains(path));
        sql.execute_batch("DROP TRIGGER refuse_copy").unwrap();
        let shim = t.f.git_script(
            br#"#!/bin/sh
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
/usr/bin/git "$@" || exit $?
for arg in "$@"; do
    if [ "$arg" = update-index ]; then
        for copy in "$HOME"/store/copy-2-*; do
            [ -f "$copy" ] || continue
            mv "$copy" "$copy.removing" || exit 1
        done
    fi
done
"#,
        );
        let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
        let error = runner
            .execute(Plan::new(t.snapshot().await, action().await), t.db.clone())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("operation ran"), "{error:#}");
        let log = reopened.activity(&t.repo).unwrap();
        assert_eq!(log[0].phase, "Uncertain");
        assert_eq!(t.f.git(&["show", &format!(":{path}")]), disk);
        assert_eq!(fs::read(t.f.root.join(path)).unwrap(), disk);
        assert_eq!(fs::read(&orphan).unwrap(), index);
        use arbor_app::store::Store;
        let out = t.f.home().join("earlier");
        for dest in [
            t.f.root.join("private"),
            store.join("private"),
            t.repo.git_dir.canonical.join("private"),
        ] {
            assert!(
                reopened
                    .export_bytes(&stop.repo, dest.clone(), &stop.data)
                    .is_err()
            );
            assert!(!dest.exists());
        }
        reopened
            .export_bytes(&stop.repo, out.clone(), &stop.data)
            .unwrap();
        assert!(
            reopened
                .export_bytes(&stop.repo, out.clone(), b"second")
                .is_err()
        );
        assert_eq!(fs::read(out).unwrap(), index);
        assert_eq!(
            reopened.read_copy(&t.repo, log[0].copies[0].0).unwrap(),
            index
        );
    }
}

#[tokio::test]
async fn amend_requires_a_recorded_direct_protection_before_and_after_git() {
    for format in ["sha1", "sha256"] {
        for fault in ["missing receipt", "symbolic", "moved", "after"] {
            let t = Test::new(Fixture::mixed(format));
            t.f.git(&["commit", "-m", "Current tip"]);
            let head = commit_id(&t, "HEAD");
            let index = t.f.git(&["ls-files", "--stage", "-z"]);
            if fault == "missing receipt" {
                let db = rusqlite::Connection::open(t.f.home().join("store/Arbor.sqlite")).unwrap();
                db.execute_batch("CREATE TRIGGER ignore_ref BEFORE INSERT ON recovery BEGIN SELECT RAISE(IGNORE); END;").unwrap();
            }
            fs::write(t.f.home().join("fault"), fault).unwrap();
            let shim = t.f.git_script(
                br#"#!/bin/sh
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
/usr/bin/git "$@" || exit $?
ref=refs/arbor/recovery/1
fault=$(cat "$HOME/fault")
for arg in "$@"; do
    case "$arg:$fault" in
        update-ref:symbolic) /usr/bin/git symbolic-ref "$ref" refs/heads/fix/retry-cap || exit 1 ;;
        update-ref:moved) /usr/bin/git update-ref "$ref" HEAD^ || exit 1 ;;
        --amend:after) /usr/bin/git update-ref "$ref" HEAD || exit 1 ;;
    esac
    if [ "$arg" = --amend ]; then : > "$HOME/committed"; fi
done
"#,
            );
            let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
            let action = Action::Amend {
                reviewed: staged(&t.git, &t.repo).await,
                message: "Rewritten".into(),
            };
            let result = runner
                .execute(Plan::new(t.snapshot().await, action), t.db.clone())
                .await;
            assert!(result.is_err(), "{format} {fault}");
            assert_eq!(t.f.home().join("committed").exists(), fault == "after");
            assert_eq!(commit_id(&t, "HEAD") == head, fault != "after");
            let log = t.db.activity(&t.repo).unwrap();
            assert_eq!(log.len(), 1);
            assert_eq!(
                log[0].phase,
                if fault == "after" {
                    "Uncertain"
                } else {
                    "Failed"
                }
            );
            assert_eq!(log[0].protections.is_empty(), fault == "missing receipt");
            assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), index);
        }
    }
}

#[tokio::test]
async fn removal_protects_private_worktree_metadata_and_uncommitted_messages() {
    use arbor_app::{
        operations::TreeAction::Remove,
        store::{Local, Store},
    };
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        f.write("file", "saved\n");
        f.git(&["add", "file"]);
        f.git(&["commit", "-m", "base"]);
        f.git(&["worktree", "add", "-b", "side", "../side", "main"]);
        f.git(&[
            "-C",
            "../side",
            "commit",
            "--allow-empty",
            "-m",
            "side message",
        ]);
        let t = Test::new(f);
        let item = t
            .git
            .trees(&t.repo, &Cancellation::default())
            .await
            .unwrap()
            .remove(1);
        let other = Arc::new(inspect(&item.path).unwrap());
        let admin = &other.git_dir.canonical;
        t.db.library(Local::Remember(other.clone(), true)).unwrap();
        let action = || Action::Tree(Remove(item.clone()));
        for file in [
            "draft",
            "config.worktree",
            "refs/worktree/keep",
            "logs/other",
            "COMMIT_EDITMSG",
        ] {
            let path = admin.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "# private content\n").unwrap();
            assert!(t.execute(action()).await.is_err(), "removed {file}");
            assert_eq!(fs::read(&path).unwrap(), b"# private content\n");
            fs::remove_file(&path).unwrap();
            if file.starts_with("refs/") {
                fs::remove_dir(path.parent().unwrap()).unwrap();
            }
        }
        std::os::unix::fs::symlink("missing", admin.join("HEAD.lock")).unwrap();
        assert!(t.execute(action()).await.is_err());
        fs::remove_file(admin.join("HEAD.lock")).unwrap();
        fs::write(admin.join("COMMIT_EDITMSG"), "side message\n").unwrap();
        t.execute(action()).await.unwrap();
        assert!(!admin.exists() && !item.path.exists());
    }
}

#[tokio::test]
async fn removal_rechecks_private_files_and_index_after_reading_branch_blobs() {
    use arbor_app::{
        operations::TreeAction::Remove,
        store::{Local, Store},
    };
    for change in ["index", "draft"] {
        let f = Fixture::new("sha1");
        f.write("file", "saved\n");
        f.git(&["add", "file"]);
        f.git(&["commit", "-m", "base"]);
        f.git(&["worktree", "add", "-b", "side", "../side", "main"]);
        let t = Test::new(f);
        let item = t
            .git
            .trees(&t.repo, &Cancellation::default())
            .await
            .unwrap()
            .remove(1);
        let other = Arc::new(inspect(&item.path).unwrap());
        let admin = &other.git_dir.canonical;
        t.db.library(Local::Remember(other.clone(), true)).unwrap();
        let expected = if change == "index" {
            fs::read(admin.join("index")).unwrap()
        } else {
            b"retain".to_vec()
        };
        fs::write(t.f.home().join("pending"), &expected).unwrap();
        let shim = t.f.git_script(format!(
            r#"#!/bin/sh
set -eu
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
for arg in "$@"; do
    case "$arg" in
        --batch) mv "$HOME/pending" "$HOME/atlas/.git/worktrees/side/{change}" ;;
        remove) touch "$HOME/unsafe"; exit 2 ;;
    esac
done
exec /usr/bin/git "$@"
"#
        ));
        let git = Runner::new(shim, t.f.home().to_owned()).unwrap();
        let err = git
            .execute(
                Plan::new(t.snapshot().await, Action::Tree(Remove(item.clone()))),
                t.db.clone(),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("private Git"), "{err}");
        assert!(!t.f.home().join("pending").exists() && !t.f.home().join("unsafe").exists());
        assert_eq!(fs::read(admin.join(change)).unwrap(), expected);
        assert!(item.path.exists());
    }
}

fn replaced_index(format: &str, packed: bool) -> Test {
    let f = Fixture::new(format);
    f.write("draft", "original\n");
    f.git(&["add", "draft"]);
    f.git(&["commit", "-m", "base"]);
    f.write("draft", "staged only\n");
    f.git(&["add", "draft"]);
    f.write("draft", "working only\n");
    let t = Test::new(f);
    let staged = commit_id(&t, ":draft");
    let original = commit_id(&t, "HEAD:draft");
    t.f.git(&["replace", staged.full(), original.full()]);
    if packed {
        t.f.git(&["pack-refs", "--all"]);
    }
    assert_eq!(t.f.git(&["cat-file", "blob", staged.full()]), b"original\n");
    t
}

#[tokio::test]
async fn replacement_blobs_cannot_substitute_for_index_backups() {
    for format in ["sha1", "sha256"] {
        for side in [Side::Staged, Side::Unstaged] {
            let t = replaced_index(format, side == Side::Unstaged);
            t.file("draft", side).await;
            let row = &t.db.archives(&t.repo).unwrap()[0];
            assert_eq!(t.db.read_copy(&t.repo, row.id).unwrap(), b"staged only\n");
            assert_eq!(fs::read(t.f.root.join("draft")).unwrap(), b"working only\n");
            let expected = if side == Side::Staged {
                b"original\n".as_slice()
            } else {
                b"working only\n"
            };
            assert_eq!(
                t.f.git(&["--no-replace-objects", "show", ":draft"]),
                expected
            );
        }
    }
}

#[tokio::test]
async fn discard_reads_actual_index_even_with_a_local_blob_replacement() {
    for format in ["sha1", "sha256"] {
        let t = replaced_index(format, true);
        let index = t.f.git(&["ls-files", "--stage", "-z"]);
        let patch = t.patch("draft", Side::Unstaged).await;
        t.execute(Action::Discard(patch.clone())).await.unwrap();
        assert_eq!(fs::read(t.f.root.join("draft")).unwrap(), b"staged only\n");
        assert!(patch.text().contains("-staged only"), "{}", patch.text());
        assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), index);
        let row = &t.db.archives(&t.repo).unwrap()[0];
        assert_eq!(t.db.read_copy(&t.repo, row.id).unwrap(), b"working only\n");
        t.execute(Action::Restore(row.id)).await.unwrap();
        assert_eq!(fs::read(t.f.root.join("draft")).unwrap(), b"working only\n");
    }
}

#[tokio::test]
async fn replacement_view_never_hides_real_index_changes_from_review_or_commit() {
    for format in ["sha1", "sha256"] {
        let t = replaced_index(format, true);
        let tree = t.f.git(&["write-tree"]);
        let tree = std::str::from_utf8(&tree).unwrap().trim();
        let masked =
            t.f.git(&["commit-tree", tree, "-m", "mask staged difference"]);
        let masked = std::str::from_utf8(&masked).unwrap().trim();
        t.f.git(&["replace", "HEAD", masked]);
        let parent = commit_id(&t, "HEAD");
        assert!(t.f.git(&["diff", "--cached"]).is_empty());
        let s = t.snapshot().await;
        assert!(
            s.features.replacements.is_some() && s.features.summary().contains("stored objects")
        );
        assert!(s.refs.iter().all(|r| !r.name.starts_with(b"refs/replace/")));
        assert!(s.status.changes.iter().any(|c| c.side == Side::Staged));
        let review = staged(&t.git, &t.repo).await;
        assert!(review.text().contains("-original") && review.text().contains("+staged only"));
        let receipt = t
            .execute(Action::Commit {
                reviewed: review,
                message: "exact index".into(),
            })
            .await
            .unwrap();
        assert!(receipt.verified);
        assert_eq!(commit_id(&t, "HEAD^"), parent);
        assert_eq!(commit_id(&t, "HEAD^{tree}").full(), tree);
        assert_eq!(
            t.f.git(&["--no-replace-objects", "show", "HEAD:draft"]),
            b"staged only\n"
        );
        assert_eq!(t.f.git(&["show", "HEAD:draft"]), b"original\n");
        assert_eq!(fs::read(t.f.root.join("draft")).unwrap(), b"working only\n");
    }
}

#[tokio::test]
async fn line_approval_and_conflict_sides_use_real_index_objects() {
    use arbor_app::{Answer, GitRead, Query};
    use arbor_domain::conflict::WholeChoice::Left;
    for format in ["sha1", "sha256"] {
        let t = replaced_index(format, false);
        let patch = t.patch("draft", Side::Unstaged).await;
        let plan = Plan::new(
            t.snapshot().await,
            Action::Stage {
                selection: patch.changed_lines(),
                patch,
            },
        );
        let Answer::Excerpt(approved, bytes) = t
            .git
            .read(Query::Excerpt(plan), Cancellation::default())
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(bytes, "working only\n");
        t.git.execute(approved, t.db.clone()).await.unwrap();
        assert_eq!(
            t.f.git(&["--no-replace-objects", "show", ":draft"]),
            bytes.as_bytes()
        );
        let row = &t.db.archives(&t.repo).unwrap()[0];
        assert_eq!(t.db.read_copy(&t.repo, row.id).unwrap(), b"staged only\n");

        let t = deletion_conflict(format);
        t.f.git(&["replace", ":2:report", ":1:report"]);
        assert_eq!(t.f.git(&["show", ":2:report"]), b"base\n");
        let file = reviewed_report(&t).await;
        assert_eq!(file.contents(Left), Some(b"manual work\n".as_slice()));
        t.execute(Action::ResolveFile(file, Left)).await.unwrap();
        assert_eq!(
            t.f.git(&["--no-replace-objects", "show", ":report"]),
            b"manual work\n"
        );
    }
}

#[tokio::test]
async fn history_follows_replacements_but_write_reviews_use_recorded_objects_and_invalidate_on_turnover()
 {
    use arbor_app::{Answer, GitRead, Query};
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        f.write("data", "published\n");
        f.git(&["add", "data"]);
        f.git(&["commit", "-m", "recorded"]);
        // Amend is not offered on a protected branch.
        f.git(&["switch", "-c", "topic"]);
        f.write("data", "private\n");
        f.git(&["add", "data"]);
        let t = Test::new(f);
        let original = commit_id(&t, "HEAD");
        let tree = t.f.git(&["write-tree"]);
        let substitute = |message: &str| {
            let bytes = t.f.git(&[
                "commit-tree",
                std::str::from_utf8(&tree).unwrap().trim(),
                "-m",
                message,
            ]);
            t.f.git(&[
                "replace",
                "-f",
                original.full(),
                std::str::from_utf8(&bytes).unwrap().trim(),
            ]);
        };
        substitute("alternate");
        t.f.git(&["pack-refs", "--all"]);
        let state = t.snapshot().await;
        let read = |q| t.git.read(q, Cancellation::default());
        let repo = t.repo.clone();
        let diff = Comparison::Commit {
            target: original.clone(),
            parent: None,
        };
        for history in [true, false] {
            let q = if history {
                Query::CommitInfo(repo.clone(), original.clone())
            } else {
                Query::StoredCommit(repo.clone(), original.clone())
            };
            let Answer::CommitInfo(detail) = read(q).await.unwrap() else {
                panic!()
            };
            assert_eq!(
                detail.message.trim(),
                if history { "alternate" } else { "recorded" }
            );
            let q = if history {
                Query::HistoryComparison(repo.clone(), diff.clone())
            } else {
                Query::Preview(repo.clone(), diff.clone())
            };
            let Answer::Preview(preview) = read(q).await.unwrap() else {
                panic!()
            };
            let q = if history {
                Query::HistoryPatch(repo.clone(), diff.clone())
            } else {
                Query::Patch(repo.clone(), diff.clone(), Default::default())
            };
            let Answer::Patch(patch) = read(q).await.unwrap() else {
                panic!()
            };
            assert_eq!(preview, patch);
            assert!(
                patch
                    .text()
                    .contains(if history { "+private" } else { "+published" }),
                "{}",
                patch.text()
            );
        }
        let Answer::Amend(_, message, patch, _) = read(Query::Amend(state.clone())).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(message.trim(), "recorded");
        assert!(patch.text().contains("-published") && patch.text().contains("+private"));
        let plan = Plan::new(
            state.clone(),
            Action::Commit {
                reviewed: patch,
                message: "approved".into(),
            },
        );
        substitute("different");
        let current = t.snapshot().await;
        assert_eq!(state.index, current.index);
        assert_eq!(state.refs, current.refs);
        assert_ne!(state.features.replacements, current.features.replacements);
        assert!(t.git.execute(plan, t.db.clone()).await.is_err());
        assert_eq!(commit_id(&t, "HEAD"), original);
        assert_eq!(
            t.f.git(&["--no-replace-objects", "show", ":data"]),
            b"private\n"
        );
    }
}

#[tokio::test]
async fn staging_preserves_external_index_version_arriving_as_git_starts() {
    for format in ["sha1", "sha256"] {
        for lines in [false, true] {
            let t = Test::new(Fixture::mixed(format));
            let patch = t.patch("README.md", Side::Unstaged).await;
            let s = t.snapshot().await;
            let shim = t.f.git_script(
                r#"#!/bin/sh
set -eu
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
for arg in "$@"; do
    if test "$arg" = update-index; then
        other=$(printf 'staged by second client\n' | /usr/bin/git hash-object -w --stdin)
        /usr/bin/git update-index --add --cacheinfo "100644,$other,README.md"
        /usr/bin/git show :README.md > "$HOME/observed"
        break
    fi
done
exec /usr/bin/git "$@"
"#,
            );
            let git = Runner::new(shim, t.f.home().to_owned()).unwrap();
            let result = git
                .execute(
                    Plan::new(
                        s,
                        Action::Stage {
                            selection: if lines {
                                patch.changed_lines()
                            } else {
                                Vec::new()
                            },
                            patch,
                        },
                    ),
                    t.db.clone(),
                )
                .await;
            let other = fs::read(t.f.home().join("observed")).unwrap();
            assert_eq!(other, b"staged by second client\n");
            let index = t.f.git(&["show", ":README.md"]);
            assert_eq!(
                index,
                other,
                "result {result:?}, live index {}",
                String::from_utf8_lossy(&index)
            );
            let error = result.unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("Index changed while Git was starting"),
                "{error}"
            );
            assert_eq!(
                fs::read(t.f.root.join("README.md")).unwrap(),
                b"Atlas draft\n"
            );
            assert!(!t.repo.git_dir.canonical.join("index.lock").exists());
        }
    }
}

#[tokio::test]
async fn unborn_unstage_refuses_a_late_replacement_of_the_only_index_copy() {
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        f.write("draft", "first\n");
        f.git(&["add", "draft"]);
        f.write("draft", "on disk\n");
        let t = Test::new(f);
        let s = t.snapshot().await;
        let patch = t.patch("draft", Side::Staged).await;
        let shim = t.f.git_script(
            r#"#!/bin/sh
set -eu
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
for arg in "$@"; do
    if test "$arg" = update-index; then
        other=$(printf 'second\n' | /usr/bin/git hash-object -w --stdin)
        /usr/bin/git update-index --add --cacheinfo "100644,$other,draft"
        break
    fi
done
exec /usr/bin/git "$@"
"#,
        );
        let git = Runner::new(shim, t.f.home().to_owned()).unwrap();
        let err = git
            .execute(
                Plan::new(
                    s,
                    Action::Stage {
                        patch,
                        selection: vec![],
                    },
                ),
                t.db.clone(),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Index changed"), "{err}");
        assert_eq!(t.f.git(&["show", ":draft"]), b"second\n");
        assert_eq!(fs::read(t.f.root.join("draft")).unwrap(), b"on disk\n");
        let archive = &t.db.archives(&t.repo).unwrap()[0];
        assert_eq!(t.db.read_copy(&t.repo, archive.id).unwrap(), b"first\n");
        assert!(!t.repo.git_dir.canonical.join("index.lock").exists());
    }
}

#[tokio::test]
async fn index_input_stops_on_early_exit_or_an_unlocked_reader() {
    use tokio::time::{Duration, timeout};
    for probe in ["exit 1", "cat > \"$HOME/input\"; exit 0"] {
        let t = Test::new(Fixture::mixed("sha1"));
        let before = t.f.git(&["ls-files", "--stage", "-z"]);
        let patch = t.patch("README.md", Side::Unstaged).await;
        let shim = t.f.git_script(format!(
            r#"#!/bin/sh
set -eu
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
for arg in "$@"; do
    if test "$arg" = update-index; then
        {probe}
    fi
done
exec /usr/bin/git "$@"
"#
        ));
        let git = Runner::new(shim, t.f.home().to_owned()).unwrap();
        let plan = Plan::new(
            t.snapshot().await,
            Action::Stage {
                patch,
                selection: vec![],
            },
        );
        timeout(Duration::from_secs(10), git.execute(plan, t.db.clone()))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(before, t.f.git(&["ls-files", "--stage", "-z"]));
        if probe.starts_with("cat") {
            assert_eq!(fs::read(t.f.home().join("input")).unwrap(), b"1");
        }
        assert!(!t.repo.git_dir.canonical.join("index.lock").exists());
    }
}

#[tokio::test]
async fn git_command_future_sizes_stay_bounded_for_nested_requests() {
    use arbor_app::{GitRead, Query};
    let t = Test::new(Fixture::mixed("sha1"));
    let patch = t.patch("README.md", Side::Unstaged).await;
    let s = t.snapshot().await;
    let plan = Plan::new(
        s,
        Action::Stage {
            patch,
            selection: Vec::new(),
        },
    );
    let token = Cancellation::default();
    let sizes = [
        std::mem::size_of_val(&t.git.snapshot(t.repo.clone(), &token)),
        std::mem::size_of_val(&t.git.read(Query::Status(t.repo.clone()), token.clone())),
        std::mem::size_of_val(&t.git.execute(plan, t.db.clone())),
    ];
    eprintln!("snapshot, read and execute future sizes in bytes {sizes:?}");
    assert!(sizes.into_iter().all(|bytes| bytes < 8 * 1024));
}

#[tokio::test]
async fn hundred_file_batches_round_trip_long_literal_paths_and_preserve_excluded_entries() {
    use arbor_app::{Answer, GitRead, Query};
    for (format, len) in [("sha1", 110), ("sha256", 180)] {
        let f = Fixture::new(format);
        f.write("excluded", "index only\n");
        f.git(&["add", "excluded"]);
        f.write("excluded", "disk only\n");
        let before = f.git(&["ls-files", "--stage", "-z"]);
        let folder = format!("{0}/{0}/{0}", "d".repeat(len));
        let paths = (0..100)
            .map(|i| format!("{folder}/-{i:03} [?]*\\\"\t\n文"))
            .collect::<Vec<_>>();
        for (i, path) in paths.iter().enumerate() {
            f.write(path, format!("contents {i}\n"));
        }
        let alt = f.home().join("approved");
        fs::copy(f.root.join(".git/index"), &alt).unwrap();
        assert!(
            f.command()
                .env("GIT_INDEX_FILE", &alt)
                .args(["--literal-pathspecs", "add", "--"])
                .args(&paths)
                .output()
                .unwrap()
                .status
                .success()
        );
        let expected = f
            .command()
            .env("GIT_INDEX_FILE", &alt)
            .args(["ls-files", "--stage", "-z"])
            .output()
            .unwrap();
        assert!(expected.status.success());
        assert_eq!(expected.stdout.split_inclusive(|b| *b == 0).count(), 101);
        let t = Test::new(f);
        let read = |q| t.git.read(q, Cancellation::default());
        for side in [Side::Unstaged, Side::Staged] {
            let s = t.snapshot().await;
            let mut selected = s
                .status
                .changes
                .iter()
                .filter(|change| change.side == side)
                .cloned()
                .collect::<Vec<_>>();
            assert_eq!(selected.len(), 101);
            let refused = read(Query::Batch(s.clone(), selected.clone()))
                .await
                .unwrap_err();
            assert!(refused.to_string().contains("100 visible files"));
            selected.retain(|change| change.path.bytes() != b"excluded");
            let Answer::Batch(snapshot, patches) = read(Query::Batch(s, selected)).await.unwrap()
            else {
                panic!()
            };
            assert_eq!(patches.len(), 100);
            let receipt = t
                .git
                .execute(Plan::new(snapshot, Action::Batch(patches)), t.db.clone())
                .await
                .unwrap();
            assert!(receipt.verified);
            assert_eq!(
                &t.f.git(&["ls-files", "--stage", "-z"]),
                if side == Side::Staged {
                    &before
                } else {
                    &expected.stdout
                }
            );
            assert!(!t.repo.git_dir.canonical.join("index.lock").exists());
            assert_eq!(fs::read(t.f.root.join("excluded")).unwrap(), b"disk only\n");
        }
        for (i, path) in paths.iter().enumerate() {
            assert_eq!(
                fs::read_to_string(t.f.root.join(path)).unwrap(),
                format!("contents {i}\n")
            );
        }
    }
}
#[tokio::test]
async fn stash_must_not_overwrite_an_edit_hidden_from_status() {
    use arbor_app::operations::StashAction::Save;
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        f.write("private", "committed\n");
        f.write("shown", "committed\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "base"]);
        f.write("shown", "visible edits\n");
        let t = Test::new(f);
        let original = t.snapshot().await;
        let stale = t.preview("only visible", false).await;
        let fresh = t.preview("only visible", true).await;
        t.f.git(&["update-index", "--assume-unchanged", "private"]);
        t.f.write("private", "local edits\n");
        let state = t.snapshot().await;
        assert_eq!(state.status, original.status);
        assert_ne!(state.index, original.index);
        assert_eq!(state.status.changes.len(), 1);
        assert_eq!(state.status.changes[0].path.bytes(), b"shown");
        assert_eq!(state.features.assumed.as_ref().unwrap().bytes(), b"private");
        assert!(state.features.assumed_changes.is_empty());
        let index = t.f.git(&["ls-files", "-v", "--stage", "-z"]);
        for include in [false, true] {
            let err = t
                .git
                .stash_preview(
                    state.clone(),
                    "blocked".into(),
                    include,
                    &Cancellation::default(),
                )
                .await
                .unwrap_err();
            assert!(err.to_string().contains("assume-unchanged"), "{err}");
        }
        assert!(
            t.git
                .execute(
                    Plan::new(original, Action::Stash(Save(stale))),
                    t.db.clone()
                )
                .await
                .is_err()
        );
        let err = t.execute(Action::Stash(Save(fresh))).await.unwrap_err();
        assert!(err.to_string().contains("assume-unchanged"), "{err}");
        assert_eq!(t.f.git(&["stash", "list"]), b"");
        assert_eq!(t.f.git(&["ls-files", "-v", "--stage", "-z"]), index);
        assert_eq!(
            fs::read(t.f.root.join("private")).unwrap(),
            b"local edits\n"
        );
        assert_eq!(
            fs::read(t.f.root.join("shown")).unwrap(),
            b"visible edits\n"
        );
        // Unrelated staging still works. Once Git can see every edit,
        // the stash must include both files.
        t.file("shown", Side::Unstaged).await;
        t.f.git(&["update-index", "--no-assume-unchanged", "private"]);
        let all = t.preview("both visible", false).await;
        assert_eq!(all.paths, 2);
        t.execute(Action::Stash(Save(all))).await.unwrap();
        assert_eq!(t.f.git(&["show", "refs/stash:private"]), b"local edits\n");
        assert_eq!(t.f.git(&["show", "refs/stash^2:shown"]), b"visible edits\n");
    }
}

#[tokio::test]
async fn staged_paths_with_assume_unchanged_or_skip_worktree_keep_their_flags() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let f = Fixture::new("sha256");
        f.write("hidden", "base\n");
        f.git(&["add", "hidden"]);
        f.git(&["commit", "-m", "first"]);
        f.write("hidden", "staged\n");
        f.git(&["add", "hidden"]);
        f.git(&["update-index", flag, "hidden"]);
        f.write("hidden", "working\n");
        let t = Test::new(f);
        let state = t.snapshot().await;
        assert!(state.features.stash_save_limit().is_some());
        let index = t.f.git(&["ls-files", "--stage", "-v", "-z"]);
        let patch = t.patch("hidden", Side::Staged).await;
        let err = t
            .execute(Action::Stage {
                patch,
                selection: vec![],
            })
            .await
            .unwrap_err();
        assert!(
            err.to_string().to_ascii_lowercase().contains(&flag[2..]),
            "{err}"
        );
        assert!(
            t.git
                .stash_preview(state, "unsafe".into(), false, &Cancellation::default())
                .await
                .is_err()
        );
        assert_eq!(index, t.f.git(&["ls-files", "--stage", "-v", "-z"]));
        assert_eq!(fs::read(t.f.root.join("hidden")).unwrap(), b"working\n");
        assert_eq!(t.f.git(&["stash", "list"]), b"");
    }
}

#[tokio::test]
async fn stash_rechecks_ignored_and_untracked_occupants_of_removed_paths() {
    use arbor_app::operations::StashAction::Save;
    for rename in [false, true] {
        let f = Fixture::new(if rename { "sha256" } else { "sha1" });
        f.write("settings", "public\n");
        f.git(&["add", "settings"]);
        f.git(&["commit", "-m", "base"]);
        if rename {
            f.git(&["mv", "settings", "defaults"]);
        } else {
            f.git(&["rm", "settings"]);
        }
        f.write(".git/info/exclude", "settings\n");
        let t = Test::new(f);
        let initial = t.snapshot().await;
        assert_eq!(
            initial.status.changes[0].code,
            if rename { b'R' } else { b'D' }
        );
        let before = t.preview("move", false).await;
        let index = t.f.git(&["ls-files", "--stage", "-z"]);
        t.f.write("settings", "private replacement\n");
        assert_eq!(initial.status, t.snapshot().await.status);
        let err = t
            .git
            .execute(
                Plan::new(initial, Action::Stash(Save(before))),
                t.db.clone(),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("restore settings"), "{err}");
        for ignored in [true, false] {
            if !ignored {
                t.f.write(".git/info/exclude", "");
            }
            for include in [true, false] {
                let err = t
                    .git
                    .stash_preview(
                        t.snapshot().await,
                        "move".into(),
                        include,
                        &Cancellation::default(),
                    )
                    .await
                    .unwrap_err();
                assert!(err.to_string().contains("restore settings"), "{err}");
            }
        }
        assert_eq!(index, t.f.git(&["ls-files", "--stage", "-z"]));
        assert_eq!(
            fs::read(t.f.root.join("settings")).unwrap(),
            b"private replacement\n"
        );
        assert_eq!(t.f.git(&["stash", "list"]), b"");
        fs::rename(t.f.root.join("settings"), t.f.home().join("safe")).unwrap();
        t.execute(Action::Stash(Save(t.preview("move", false).await)))
            .await
            .unwrap();
        assert_eq!(fs::read(t.f.root.join("settings")).unwrap(), b"public\n");
        assert_eq!(
            fs::read(t.f.home().join("safe")).unwrap(),
            b"private replacement\n"
        );
    }
}

#[tokio::test]
async fn stash_protects_original_bytes_before_clean_conversion_or_declines() {
    use arbor_app::operations::StashAction::Save;
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        f.write("tracked", "base\n");
        f.git(&["add", "tracked"]);
        f.git(&["commit", "-m", "base"]);
        f.write(
            ".git/info/attributes",
            "tracked filter=example\nnew crlf=input\n",
        );
        f.git(&["config", "filter.example.clean", "sed s/private/public/g"]);
        f.write("tracked", "private edits\n");
        f.write("new", "CRLF\r\n");
        let t = Test::new(f);
        let brief = t.preview("tracked", false).await;
        assert_eq!(brief.copies.len(), 1);
        assert_eq!(brief.copies[0].0.bytes(), b"tracked");
        t.db.allow_copies(Some(false)).unwrap();
        assert!(t.execute(Action::Stash(Save(brief))).await.is_err());
        assert_eq!(t.f.git(&["stash", "list"]), b"");
        assert_eq!(
            fs::read(t.f.root.join("tracked")).unwrap(),
            b"private edits\n"
        );
        t.db.allow_copies(Some(true)).unwrap();
        let all = t.preview("all", true).await;
        assert_eq!(all.listing.matches("Recovery copy").count(), 2);
        t.execute(Action::Stash(Save(all))).await.unwrap();
        assert_eq!(t.f.git(&["show", "refs/stash:tracked"]), b"public edits\n");
        assert_eq!(t.f.git(&["show", "refs/stash^3:new"]), b"CRLF\n");
        let db = Database::open(&t.f.home().join("store")).unwrap();
        let copies = db.archives(&t.repo).unwrap();
        assert_eq!(copies.len(), 2);
        for (path, bytes) in [
            ("tracked", b"private edits\n".as_slice()),
            ("new", b"CRLF\r\n"),
        ] {
            let copy = copies
                .iter()
                .find(|c| c.path.as_ref().unwrap().bytes() == path.as_bytes())
                .unwrap();
            assert_eq!(db.read_copy(&t.repo, copy.id).unwrap(), bytes);
        }
    }
}

#[tokio::test]
async fn stash_rechecks_files_and_index_after_the_last_git_inspection() {
    use arbor_app::operations::StashAction::Save;
    for change in ["assume", "disk", "ignored", "attr", "new"] {
        let f = Fixture::new("sha256");
        f.write("hidden", "recorded\n");
        f.write("shown", "recorded\n");
        f.write("settings", "defaults\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "first"]);
        f.git(&["mv", "settings", "defaults"]);
        f.write(".git/info/exclude", "settings\n");
        f.write("shown", "original change\n");
        let t = Test::new(f);
        let s = t.snapshot().await;
        let preview = t.preview("preserve", true).await;
        let index = t.f.git(&["ls-files", "--stage", "-z"]);
        fs::write(t.f.home().join("change"), change).unwrap();
        let shim = t.f.git_script(
            r#"#!/bin/sh
set -eu
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
case " $* " in
    *" stash list "*)
        if test -f "$HOME/first"; then
            case "$(cat "$HOME/change")" in
                assume)
                    /usr/bin/git update-index --assume-unchanged hidden
                    printf 'unlisted\n' >hidden ;;
                disk) printf 'another change\n' >shown ;;
                ignored) printf 'ignored notes\n' >settings ;;
                new) printf 'not approved\n' >untracked ;;
                attr) printf 'shown text eol=lf\n' >.git/info/attributes ;;
            esac
            touch "$HOME/injected"
        else
            touch "$HOME/first"
        fi ;;
    *" stash push "*) touch "$HOME/started" ;;
esac
exec /usr/bin/git "$@"
"#,
        );
        let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
        let result = runner
            .execute(Plan::new(s, Action::Stash(Save(preview))), t.db.clone())
            .await;
        assert!(t.f.home().join("injected").exists());
        assert!(!t.f.home().join("started").exists(), "{change}: {result:?}");
        assert!(result.is_err());
        assert_eq!(t.f.git(&["stash", "list"]), b"");
        assert_eq!(index, t.f.git(&["ls-files", "--stage", "-z"]));
        let read = |path| fs::read_to_string(t.f.root.join(path)).unwrap();
        assert_eq!(
            read("shown"),
            if change == "disk" {
                "another change\n"
            } else {
                "original change\n"
            }
        );
        assert_eq!(
            read("hidden"),
            if change == "assume" {
                "unlisted\n"
            } else {
                "recorded\n"
            }
        );
        if change == "new" {
            assert_eq!(read("untracked"), "not approved\n");
        }
        if change == "ignored" {
            assert_eq!(read("settings"), "ignored notes\n");
        }
    }
}

#[tokio::test]
async fn mixed_replacements_keep_each_selected_pair_in_its_original_position() {
    use arbor_app::{Answer, GitRead, Query};
    let file = "src/http/retry.rs";
    for format in ["sha1", "sha256"] {
        for side in [Side::Unstaged, Side::Staged] {
            for pair in [0, 1] {
                let t = Test::new(Fixture::mixed(format));
                let cap_only = t.f.git(&["write-tree"]);
                let original = t.f.git(&["show", "HEAD:src/http/retry.rs"]);
                let disk = fs::read(t.f.root.join(file)).unwrap();
                if side == Side::Unstaged {
                    t.f.git(&["restore", "--staged", "--", file]);
                } else {
                    t.f.git(&["add", "--", file]);
                }
                let s = t.snapshot().await;
                let patch = t.patch(file, side).await;
                let lines = patch.changed_lines();
                assert_eq!(lines.len(), 4);
                let selection = vec![lines[pair + 2], lines[pair]];
                let plan = Plan::new(s, Action::Stage { patch, selection });
                let Answer::Excerpt(plan, shown) = t
                    .git
                    .read(Query::Excerpt(plan), Cancellation::default())
                    .await
                    .unwrap()
                else {
                    panic!()
                };
                let cap = (pair == 0) == (side == Side::Unstaged);
                let expected = if cap {
                    "delay = min(base * factor, cap)\nlog = false\n"
                } else {
                    "delay = base * factor\nlog = true\n"
                };
                assert_eq!(shown, expected, "{format} {side:?} pair {pair}");
                t.git.execute(plan, t.db.clone()).await.unwrap();
                assert_eq!(
                    t.f.git(&["show", ":src/http/retry.rs"]),
                    expected.as_bytes()
                );
                if cap {
                    assert_eq!(t.f.git(&["write-tree"]), cap_only);
                }
                assert_eq!(fs::read(t.f.root.join(file)).unwrap(), disk);
                assert_eq!(t.f.git(&["show", "HEAD:src/http/retry.rs"]), original);
            }
        }
    }
}

fn paused_with_future_addition(format: &str) -> Test {
    external_rebase(format, "--merge", false)
}

fn external_rebase(format: &str, option: &str, transient: bool) -> Test {
    let f = Fixture::new(format);
    f.write(".gitignore", "cache\nother\n");
    f.write("policy", "original\n");
    f.write("stable", "original\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "Base"]);
    f.git(&["switch", "-c", "topic"]);
    f.write("policy", "topic\n");
    f.git(&["commit", "-am", "Conflicting policy"]);
    f.write("cache/output", "topic data\n");
    f.git(&["add", "-f", "cache/output"]);
    f.git(&["commit", "-m", "Track generated artifact"]);
    if transient {
        f.git(&["mv", "cache/output", "cache/moved"]);
        f.git(&["commit", "-m", "Move generated artifact"]);
    }
    f.git(&["switch", "main"]);
    f.write("policy", "main\n");
    f.git(&["commit", "-am", "Upstream policy"]);
    f.git(&["switch", "topic"]);
    if option == "--autostash" {
        f.write("stable", "autostashed\n");
    }
    assert_eq!(
        f.command()
            .args(["rebase", option, "main"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(1)
    );
    assert!(!f.root.join("cache/output").exists());
    Test::new(f)
}

#[tokio::test]
async fn rebase_preserves_ignored_output_created_during_a_pause() {
    for format in ["sha1", "sha256"] {
        for step in [Integration::Continue, Integration::Skip, Integration::Abort] {
            let t = paused_with_future_addition(format);
            if step == Integration::Continue {
                t.f.write("policy", "combined\n");
                t.f.git(&["add", "policy"]);
            }
            t.f.write("cache/output", "local data\n");
            let before = t.snapshot().await;
            let result = t.execute(Action::Integrate(step.clone())).await;
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains("cache/output") && error.contains("ignored"),
                "{error}"
            );
            let current = t.snapshot().await;
            assert_eq!(current.operation, arbor_domain::Operation::Rebase);
            assert_eq!(current.sequence, before.sequence);
            assert_eq!(current.status, before.status);
            assert_eq!(current.index, before.index);
            assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Failed");
            assert_eq!(
                fs::read(t.f.root.join("cache/output")).unwrap(),
                b"local data\n"
            );
            assert!(t.f.git(&["for-each-ref", "refs/arbor/recovery"]).is_empty());

            // Keep unrelated ignored files, including a sibling of the destination.
            fs::rename(t.f.root.join("cache/output"), t.f.root.join("cache/saved")).unwrap();
            t.f.write("other/unrelated", "unrelated\n");
            let done = t.execute(Action::Integrate(step.clone())).await.unwrap();
            assert!(done.verified && !done.paused);
            assert_eq!(t.snapshot().await.operation, arbor_domain::Operation::Idle);
            assert_eq!(
                fs::read(t.f.root.join("cache/output")).unwrap(),
                b"topic data\n"
            );
            assert_eq!(
                fs::read(t.f.root.join("cache/saved")).unwrap(),
                b"local data\n"
            );
            assert_eq!(
                fs::read(t.f.root.join("other/unrelated")).unwrap(),
                b"unrelated\n"
            );
            let expected = match step {
                Integration::Continue => "combined\n",
                Integration::Skip => "main\n",
                Integration::Abort => "topic\n",
                _ => unreachable!(),
            };
            assert_eq!(
                fs::read_to_string(t.f.root.join("policy")).unwrap(),
                expected
            );
        }
    }
}

#[tokio::test]
async fn rebase_rechecks_future_destinations_after_protecting_the_tip() {
    for format in ["sha1", "sha256"] {
        for step in [Integration::Continue, Integration::Skip, Integration::Abort] {
            let t = paused_with_future_addition(format);
            if step == Integration::Continue {
                t.f.write("policy", "merged\n");
                t.f.git(&["add", "policy"]);
            }
            let before = t.snapshot().await;
            let shim = t.f.git_script(
                br#"#!/bin/sh
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
for arg in "$@"; do
    case "$arg" in
        update-ref)
            mkdir -p "$HOME/atlas/cache"
            printf 'new build\n' > "$HOME/atlas/cache/output"
            ;;
        --abort|--continue|--skip)
            : > "$HOME/ran"
            ;;
    esac
done
exec /usr/bin/git "$@"
"#,
            );
            let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
            let error = runner
                .execute(
                    Plan::new(before.clone(), Action::Integrate(step)),
                    t.db.clone(),
                )
                .await
                .unwrap_err();
            assert!(error.to_string().contains("cache/output"), "{error:#}");
            assert!(!t.f.home().join("ran").exists());
            assert_eq!(
                fs::read(t.f.root.join("cache/output")).unwrap(),
                b"new build\n"
            );
            let current = t.snapshot().await;
            assert_eq!(current.sequence, before.sequence);
            assert_eq!(current.index, before.index);
            assert_eq!(current.status, before.status);
            assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Failed");
        }
    }
}

#[tokio::test]
async fn rebase_refuses_symlink_parents_directories_and_hidden_index_edits() {
    for format in ["sha1", "sha256"] {
        let t = paused_with_future_addition(format);
        let outside = t.f.home().join("external");
        fs::create_dir(&outside).unwrap();
        let link = t.f.root.join("cache");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let abort = || Action::Integrate(Integration::Abort);
        assert!(
            t.execute(abort())
                .await
                .unwrap_err()
                .to_string()
                .contains("cache/output")
        );
        assert!(link.is_symlink());
        assert!(!outside.join("output").exists());
        fs::rename(&link, t.f.home().join("link")).unwrap();
        t.f.write("cache/output/keep", "only copy");
        assert!(
            t.execute(abort())
                .await
                .unwrap_err()
                .to_string()
                .contains("cache/output")
        );
        assert_eq!(fs::read(link.join("output/keep")).unwrap(), b"only copy");
        fs::rename(&link, t.f.home().join("folder")).unwrap();
        for (flag, undo, reason) in [
            (
                "--assume-unchanged",
                "--no-assume-unchanged",
                "assume-unchanged",
            ),
            ("--skip-worktree", "--no-skip-worktree", "sparse"),
        ] {
            t.f.git(&["update-index", flag, "stable"]);
            t.f.write("stable", "unreported edit\n");
            let err = t.execute(abort()).await.unwrap_err();
            assert!(err.to_string().contains(reason), "{err:#}");
            assert_eq!(
                fs::read(t.f.root.join("stable")).unwrap(),
                b"unreported edit\n"
            );
            t.f.write("stable", "original\n");
            t.f.git(&["update-index", undo, "stable"]);
        }
        assert_eq!(
            t.snapshot().await.operation,
            arbor_domain::Operation::Rebase
        );
        t.execute(abort()).await.unwrap();
    }
}

#[tokio::test]
async fn rebase_checks_intermediate_trees_and_both_ends_of_a_rename() {
    for format in ["sha1", "sha256"] {
        let t = external_rebase(format, "--merge", true);
        t.f.write("cache/output", "first");
        t.f.write("cache/moved", "second");
        let skip = || Action::Integrate(Integration::Skip);
        let err = t.execute(skip()).await.unwrap_err();
        let stop = err
            .downcast_ref::<arbor_app::operations::CheckoutObstruction>()
            .unwrap();
        assert_eq!(stop.action, "Skip");
        assert_eq!(stop.count, 2);
        assert_eq!(stop.paths[0].bytes(), b"cache/moved");
        assert_eq!(stop.paths[1].bytes(), b"cache/output");
        fs::rename(t.f.root.join("cache/moved"), t.f.home().join("saved")).unwrap();
        let error = t.execute(skip()).await.unwrap_err();
        assert!(error.to_string().contains("cache/output"), "{error}");
        // Abort goes straight to the original tip. It must not check
        // paths that only existed in an intermediate pick.
        t.execute(Action::Integrate(Integration::Abort))
            .await
            .unwrap();
        assert_eq!(fs::read(t.f.root.join("cache/output")).unwrap(), b"first");
        assert_eq!(fs::read(t.f.home().join("saved")).unwrap(), b"second");
        assert_eq!(
            fs::read(t.f.root.join("cache/moved")).unwrap(),
            b"topic data\n"
        );
    }
}

#[tokio::test]
async fn rebase_abort_checks_apply_backend_and_leaves_autostash_to_git() {
    for format in ["sha1", "sha256"] {
        let abort = || Action::Integrate(Integration::Abort);
        let t = external_rebase(format, "--apply", false);
        let before = t.snapshot().await;
        assert!(!before.continue_allowed() && !before.skip_allowed());
        t.f.write("cache/output", "private");
        let err = t.execute(abort()).await.unwrap_err();
        assert!(err.to_string().contains("cache/output"), "{err:#}");
        assert_eq!(fs::read(t.f.root.join("cache/output")).unwrap(), b"private");
        fs::rename(t.f.root.join("cache/output"), t.f.home().join("local")).unwrap();
        t.execute(abort()).await.unwrap();
        assert_eq!(
            t.f.git(&["rev-parse", "HEAD"]),
            t.f.git(&["rev-parse", "topic"])
        );
        assert_eq!(fs::read(t.f.home().join("local")).unwrap(), b"private");

        let t = external_rebase(format, "--autostash", false);
        let path = t.repo.git_dir.canonical.join("rebase-merge/autostash");
        let saved = fs::read(&path).unwrap();
        let err = t.execute(abort()).await.unwrap_err();
        assert!(err.to_string().contains("automatic stash"), "{err}");
        assert_eq!(fs::read(path).unwrap(), saved);
        assert_eq!(
            t.snapshot().await.operation,
            arbor_domain::Operation::Rebase
        );
        assert!(t.f.git(&["for-each-ref", "refs/arbor/recovery"]).is_empty());
    }
}

fn nested_conversion(format: &str) -> Test {
    let f = Fixture::new(format);
    f.write("src/lib/note", "base\n");
    f.git(&["add", "-A"]);
    f.git(&["commit", "-m", "start"]);
    f.write(".git/info/exclude", ".gitattributes\n");
    f.git(&["config", "filter.keep.clean", "cat"]);
    f.git(&["config", "filter.replace.clean", "sed s/private/public/g"]);
    f.write("src/lib/note", "private edits\n");
    Test::new(f)
}

#[tokio::test]
async fn nested_conversion_appearing_after_the_last_attribute_read_stops_stash() {
    use arbor_app::operations::StashAction::Save;
    for format in ["sha1", "sha256"] {
        let t = nested_conversion(format);
        let s = t.snapshot().await;
        let preview = t.preview("hold", false).await;
        assert!(preview.copies.is_empty());
        let index = t.f.git(&["ls-files", "--stage", "-z"]);
        let shim = t.f.git_script(
            r#"#!/bin/sh
set -eu
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
case " $* " in
    *" stash list "*)
        if test -f "$HOME/once"; then touch "$HOME/final"; fi
        touch "$HOME/once" ;;
    *" check-attr "*)
        /usr/bin/git "$@"
        if test -f "$HOME/final" && ! test -f "$HOME/injected"; then
            printf 'lib/note filter=replace\n' >src/.gitattributes
            touch "$HOME/injected"
        fi
        exit 0 ;;
    *" stash push "*) touch "$HOME/started" ;;
esac
exec /usr/bin/git "$@"
"#,
        );
        let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
        let result = runner
            .execute(Plan::new(s, Action::Stash(Save(preview))), t.db.clone())
            .await;
        assert!(t.f.home().join("injected").exists());
        if t.f.home().join("started").exists() {
            panic!(
                "stash started, disk = {:?}, stash = {:?}, copies = {}, result = {result:?}",
                fs::read_to_string(t.f.root.join("src/lib/note")).unwrap(),
                String::from_utf8(t.f.git(&["show", "refs/stash:src/lib/note"])).unwrap(),
                t.db.archives(&t.repo).unwrap().len()
            );
        }
        assert!(result.is_err());
        assert_eq!(t.f.git(&["stash", "list"]), b"");
        assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), index);
        assert_eq!(
            fs::read(t.f.root.join("src/lib/note")).unwrap(),
            b"private edits\n"
        );
        let revised = t.preview("hold", false).await;
        assert_eq!(revised.copies.len(), 1);
        t.execute(Action::Stash(Save(revised))).await.unwrap();
        assert_eq!(
            t.f.git(&["show", "refs/stash:src/lib/note"]),
            b"public edits\n"
        );
        let copy = t.db.archives(&t.repo).unwrap().pop().unwrap();
        assert_eq!(
            t.db.read_copy(&t.repo, copy.id).unwrap(),
            b"private edits\n"
        );
    }
}

#[tokio::test]
async fn nested_conversion_switch_during_private_add_keeps_live_index_intact() {
    for format in ["sha1", "sha256"] {
        let t = nested_conversion(format);
        t.f.write("src/lib/.gitattributes", "note filter=keep\n");
        let s = t.snapshot().await;
        let patch = t.patch("src/lib/note", Side::Unstaged).await;
        assert!(patch.text().contains("private edits"));
        let index = t.f.git(&["ls-files", "--stage", "-z"]);
        let shim = t.f.git_script(
            r#"#!/bin/sh
set -eu
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
case " $* " in
    *" add -A "*)
        printf 'note filter=replace\n' >src/lib/.gitattributes
        touch "$HOME/injected" ;;
    *" update-index "*) touch "$HOME/started" ;;
esac
exec /usr/bin/git "$@"
"#,
        );
        let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
        let action = Action::Stage {
            patch,
            selection: vec![],
        };
        let result = runner.execute(Plan::new(s, action), t.db.clone()).await;
        assert!(t.f.home().join("injected").exists());
        assert!(
            !t.f.home().join("started").exists(),
            "{result:?}, staged = {:?}",
            String::from_utf8(t.f.git(&["show", ":src/lib/note"])).unwrap()
        );
        assert!(result.is_err());
        assert_eq!(t.f.git(&["ls-files", "--stage", "-z"]), index);
        assert_eq!(
            fs::read(t.f.root.join("src/lib/note")).unwrap(),
            b"private edits\n"
        );
        t.file("src/lib/note", Side::Unstaged).await;
        assert_eq!(t.f.git(&["show", ":src/lib/note"]), b"public edits\n");
    }
}

#[tokio::test]
async fn reviewed_conversion_identity_includes_effective_values_and_filter_definitions() {
    use arbor_app::operations::StashAction::Save;
    for change in ["driver", "definition", "autocrlf", "eol"] {
        let t = nested_conversion("sha256");
        let attrs = "src/lib/.gitattributes";
        t.f.write(attrs, "note filter=keep\n");
        if change == "autocrlf" {
            t.f.git(&["config", "core.autocrlf", "input"]);
        }
        if change == "eol" {
            t.f.write(attrs, "note text eol=lf\n");
        }
        let s = t.snapshot().await;
        let preview = t.preview("hold", false).await;
        assert_eq!(preview.copies.len(), 1);
        match change {
            "driver" => t.f.write(attrs, "note filter=replace\n"),
            "definition" => {
                t.f.git(&["config", "filter.keep.clean", "sed s/private/public/g"]);
            }
            "autocrlf" => {
                t.f.git(&["config", "core.autocrlf", "true"]);
            }
            _ => t.f.write(attrs, "note text eol=crlf\n"),
        }
        let next = t.snapshot().await;
        assert_eq!(s.status, next.status);
        assert_eq!(s.features.converted, next.features.converted);
        assert_eq!(s.features.autocrlf, next.features.autocrlf);
        let result = t
            .git
            .execute(Plan::new(s, Action::Stash(Save(preview))), t.db.clone())
            .await;
        assert!(result.is_err(), "approved a stale {change}: {result:?}");
        assert_eq!(t.f.git(&["stash", "list"]), b"");
        assert!(t.db.archives(&t.repo).unwrap().is_empty());
        assert_eq!(
            fs::read(t.f.root.join("src/lib/note")).unwrap(),
            b"private edits\n"
        );
    }
}

#[tokio::test]
async fn conversion_filters_named_like_attribute_states_require_recovery() {
    use arbor_app::operations::StashAction::Save;
    let t = nested_conversion("sha1");
    t.f.write("src/second", "private draft\n");
    t.f.write("src/unfiltered", "unchanged rule\n");
    for driver in ["unset", "unspecified"] {
        t.f.git(&[
            "config",
            &format!("filter.{driver}.clean"),
            "sed s/private/public/g",
        ]);
    }
    t.f.write(
        "src/.gitattributes",
        "lib/note filter=unset\nsecond filter=unspecified\n",
    );
    let preview = t.preview("all", true).await;
    assert_eq!(
        preview
            .copies
            .iter()
            .map(|(p, _)| p.display())
            .collect::<Vec<_>>(),
        ["src/lib/note", "src/second"]
    );
    let s = t.snapshot().await;
    let change = s
        .status
        .changes
        .iter()
        .find(|c| c.path.bytes() == b"src/lib/note")
        .unwrap();
    assert!(s.features.stage_limit(change, true).is_some());
    t.execute(Action::Stash(Save(preview))).await.unwrap();
    assert_eq!(
        t.f.git(&["show", "refs/stash:src/lib/note"]),
        b"public edits\n"
    );
    assert_eq!(
        t.f.git(&["show", "refs/stash^3:src/second"]),
        b"public draft\n"
    );
    let copies = t.db.archives(&t.repo).unwrap();
    for (path, original) in [
        ("src/lib/note", "private edits\n"),
        ("src/second", "private draft\n"),
    ] {
        let entry = copies
            .iter()
            .find(|c| c.path.as_ref().unwrap().bytes() == path.as_bytes())
            .unwrap();
        assert_eq!(
            t.db.read_copy(&t.repo, entry.id).unwrap(),
            original.as_bytes()
        );
    }
}

#[tokio::test]
async fn same_tree_commit_substitution_cannot_clear_signing_or_change_identity() {
    for format in ["sha1", "sha256"] {
        for field in ["signature", "author", "committer"] {
            let t = Test::new(Fixture::mixed(format));
            let signed = field == "signature";
            if signed {
                t.f.configure_ssh_signer();
            }
            let hook = ".git/hooks/post-commit";
            t.f.write(hook, format!(r#"#!/bin/sh
set -eu
old=$(git rev-parse HEAD)
echo "$old" >>"$HOME/committed"
case {field} in
    author) export GIT_AUTHOR_NAME='Other Author' ;;
    committer) export GIT_COMMITTER_EMAIL='different@example.invalid' ;;
esac
new=$(printf 'Same tree\n\ngpgsig -----BEGIN SSH SIGNATURE-----\ngpgsig-sha256 -----BEGIN SSH SIGNATURE-----\n' |
      git -c commit.gpgSign=false commit-tree "HEAD^{{tree}}" -p "HEAD^")
git update-ref HEAD "$new" "$old"
"#));
            fs::set_permissions(t.f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
            let tree = t.f.git(&["write-tree"]);
            let parent = t.f.git(&["rev-parse", "HEAD"]);
            let action = if signed {
                approve(&t.git, &t.repo).await
            } else {
                direct_commit()
            };
            let result = t.execute(action).await;
            let actual = commit_id(&t, "HEAD");
            let original = fs::read_to_string(t.f.home().join("committed")).unwrap();
            assert_eq!(original.lines().count(), 1);
            assert_ne!(original.trim(), actual.full());
            assert_eq!(tree, t.f.git(&["rev-parse", "HEAD^{tree}"]));
            assert_eq!(parent, t.f.git(&["rev-parse", "HEAD^"]));
            if signed {
                t.f.git(&["verify-commit", original.trim()]);
                assert!(
                    !t.f.command()
                        .args(["verify-commit", "HEAD"])
                        .output()
                        .unwrap()
                        .status
                        .success()
                );
            }
            let error = result.unwrap_err();
            let observed = error
                .downcast_ref::<arbor_app::operations::CommitMismatch>()
                .unwrap();
            assert!(
                !observed.different_tree
                    && !observed.different_parents
                    && !observed.different_branch
            );
            assert_eq!(observed.observed, actual);
            assert!(error.to_string().contains(field), "{error}");
            let activity = t.db.activity(&t.repo).unwrap();
            assert_eq!(activity[0].phase, "Uncertain");
            assert_eq!(activity[0].after.as_ref(), Some(&actual));
        }
    }
}

#[tokio::test]
async fn signed_commit_honors_approval_when_config_changes_at_git_launch() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        t.f.configure_ssh_signer();
        let shim = t.f.git_script(
            r#"#!/bin/sh
set -eu
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
case " $* " in
    *" commit "*" -F -"*)
        /usr/bin/git config commit.gpgSign false
        echo attempt >>"$HOME/attempts" ;;
esac
exec /usr/bin/git "$@"
"#,
        );
        let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
        let tree = t.f.git(&["write-tree"]);
        let receipt = runner
            .execute(Plan::new(t.snapshot().await, direct_commit()), t.db.clone())
            .await
            .unwrap();
        assert_eq!(fs::read(t.f.home().join("attempts")).unwrap(), b"attempt\n");
        assert_eq!(receipt.committed, Some(commit_id(&t, "HEAD")));
        assert_eq!(tree, t.f.git(&["rev-parse", "HEAD^{tree}"]));
        t.f.git(&["verify-commit", "HEAD"]);
    }
}

#[tokio::test]
async fn signed_initial_commit_and_amend_preserve_the_reviewed_author() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        t.f.git(&["switch", "-c", "topic"]);
        t.f.configure_ssh_signer();
        t.f.write("note", "initial\n");
        t.f.git(&["add", "note"]);
        let tree = t.f.git(&["write-tree"]);
        let first = t.execute(direct_commit()).await.unwrap();
        let original = first.committed.unwrap();
        t.f.git(&["verify-commit", original.full()]);
        assert_eq!(t.f.git(&["show", "-s", "--format=%P"]), b"\n");
        t.f.git(&["config", "user.name", "Different Committer"]);
        let amend = Action::Amend {
            message: "Revised subject".into(),
            reviewed: staged(&t.git, &t.repo).await,
        };
        let next = t.execute(amend).await.unwrap();
        assert_eq!(next.committed, Some(commit_id(&t, "HEAD")));
        t.f.git(&["verify-commit", "HEAD"]);
        assert_eq!(t.f.git(&["rev-parse", "HEAD^{tree}"]), tree);
        assert_eq!(
            t.f.git(&["show", "-s", "--format=%an / %cn"]),
            b"Jamie Lee / Different Committer\n"
        );
        assert_eq!(
            commit_id(&t, &format!("refs/arbor/recovery/{}", next.id)),
            original
        );
    }
}

#[tokio::test]
async fn signed_integrations_reject_unsigned_substitutions_even_with_matching_parents() {
    for format in ["sha1", "sha256"] {
        for verb in ["pick", "revert", "merge"] {
            let f = Fixture::mixed(format);
            f.git(&["add", "-A"]);
            f.git(&["commit", "-m", "Update policy"]);
            let t = Test::new(f);
            let source = commit_id(&t, "HEAD");
            if verb != "revert" {
                t.f.git(&["switch", "main"]);
            }
            t.f.configure_ssh_signer();
            let hook = if verb == "merge" {
                ".git/hooks/post-merge"
            } else {
                ".git/hooks/post-commit"
            };
            t.f.write(hook,r#"#!/bin/sh
set -eu
old=$(git rev-parse HEAD)
echo "$old" >>"$HOME/signed"
set --
for p in $(git show -s --format=%P HEAD); do set -- "$@" -p "$p"; done
new=$(git show -s --format=format:%B HEAD | git -c commit.gpgSign=false commit-tree 'HEAD^{tree}' "$@")
git update-ref HEAD "$new" "$old"
"#);
            fs::set_permissions(t.f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
            let action = match verb {
                "pick" => t.change(ChangeKind::Pick, &source).await,
                "revert" => t.change(ChangeKind::Revert, &source).await,
                _ => t.merge(&source, "Merge policy").await,
            };
            let result = t.execute(action).await;
            let signed = fs::read_to_string(t.f.home().join("signed")).unwrap();
            assert_eq!(signed.lines().count(), 1);
            t.f.git(&["verify-commit", signed.trim()]);
            let details = |id| {
                t.f.git(&["show", "-s", "--format=%T %P %an %ae %cn %ce %B", id])
            };
            assert_eq!(details(signed.trim()), details("HEAD"));
            assert!(
                !t.f.command()
                    .args(["verify-commit", "HEAD"])
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
            assert!(
                result.unwrap_err().to_string().contains("signature"),
                "{verb}"
            );
            assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Uncertain");
        }
    }
}

#[tokio::test]
async fn signed_conflict_continuations_preserve_author_and_stage_tree() {
    for verb in ["pick", "revert", "merge"] {
        let kind = if verb == "revert" {
            ChangeKind::Revert
        } else {
            ChangeKind::Pick
        };
        let (t, source) = change_conflict("sha256", kind);
        t.f.configure_ssh_signer();
        let action = if verb == "merge" {
            t.merge(&source, "Merge signed change").await
        } else {
            t.change(kind, &source).await
        };
        assert!(t.execute(action).await.unwrap().paused);
        let t = Test::new(t.f);
        t.f.write("limits", "resolution\n");
        t.f.git(&["add", "limits"]);
        let tree = t.f.git(&["write-tree"]);
        let receipt = t
            .execute(Action::Integrate(Integration::Continue))
            .await
            .unwrap();
        assert_eq!(receipt.committed, Some(commit_id(&t, "HEAD")));
        t.f.git(&["verify-commit", "HEAD"]);
        assert_eq!(tree, t.f.git(&["rev-parse", "HEAD^{tree}"]));
        let expected = if verb == "pick" {
            "Casey Park"
        } else {
            "Jamie Lee"
        };
        assert_eq!(
            t.f.git(&["log", "-1", "--format=%an %cn"]),
            format!("{expected} Jamie Lee\n").as_bytes()
        );
    }
}

#[tokio::test]
async fn inferred_system_identity_cannot_approve_a_commit() {
    for format in ["sha1", "sha256"] {
        for missing in ["user.name", "user.email"] {
            let t = Test::new(Fixture::mixed(format));
            let tip = t.f.git(&["rev-parse", "HEAD"]);
            let tree = t.f.git(&["write-tree"]);
            t.f.git(&["config", "--unset", missing]);
            // Even if Git is willing to guess, no personal machine or account
            // details should appear in the composer or a new commit.
            t.f.git(&["config", "user.useConfigOnly", "false"]);
            assert!(
                t.snapshot().await.identity.is_none(),
                "Git inferred the missing field"
            );
            assert!(t.execute(direct_commit()).await.is_err());
            assert_eq!(t.f.git(&["rev-parse", "HEAD"]), tip);
            assert_eq!(t.f.git(&["write-tree"]), tree);
            let value = if missing == "user.name" {
                "Configured Author"
            } else {
                "configured@example.invalid"
            };
            t.f.git(&["config", "--global", missing, value]);
            t.f.git(&["config", "committer.name", "Configured Committer"]);
            let id = t.snapshot().await.identity.clone().unwrap();
            assert!(id.author.contains(value));
            assert!(id.committer.starts_with("Configured Committer <"));
            assert!(t.execute(direct_commit()).await.unwrap().verified);
            assert_eq!(
                t.f.git(&["show", "-s", "--format=%an <%ae>%n%cn <%ce>", "HEAD"]),
                format!("{}\n{}\n", id.author, id.committer).as_bytes()
            );
        }
    }
}

#[tokio::test]
async fn late_identity_removal_never_publishes_a_guessed_address() {
    let t = Test::new(Fixture::mixed("sha256"));
    let git = Runner::new(
        t.f.git_script(
            r#"set -eu
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
case " $* " in
    *" commit "*" -F -"* )
        /usr/bin/git config --unset user.email
        echo attempted > "$HOME/attempt" ;;
esac
exec /usr/bin/git "$@"
"#,
        ),
        t.f.home().into(),
    )
    .unwrap();
    let tip = t.f.git(&["rev-parse", "HEAD"]);
    let tree = t.f.git(&["write-tree"]);
    let result = git
        .execute(Plan::new(t.snapshot().await, direct_commit()), t.db.clone())
        .await;
    assert!(t.f.home().join("attempt").is_file());
    assert!(result.is_err());
    assert_eq!(t.f.git(&["rev-parse", "HEAD"]), tip);
    assert_eq!(t.f.git(&["write-tree"]), tree);
}

#[tokio::test]
async fn missing_index_cannot_commit_apparent_deletions_or_restage_the_checkout() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let head = t.f.git(&["rev-parse", "HEAD"]);
        let path = t.repo.git_dir.canonical.join("index");
        let preserved = t.f.home().join("original-index");
        fs::rename(&path, &preserved).unwrap();
        let disk = fs::read(t.f.root.join("README.md")).unwrap();
        let view = t.snapshot().await;
        assert!(
            view.status
                .changes
                .iter()
                .any(|file| file.side == Side::Staged && file.code == b'D')
        );
        let result = t.execute(direct_commit()).await;
        assert!(
            result.is_err(),
            "Arbor committed a tree without the tracked files"
        );
        assert_eq!(view.operation, Operation::MissingIndex);
        assert!(
            result
                .err()
                .unwrap()
                .to_string()
                .contains("index is missing")
        );
        let patch = t.patch("README.md", Side::Unstaged).await;
        for action in [
            Action::Stage {
                patch,
                selection: vec![],
            },
            approve(&t.git, &t.repo).await,
        ] {
            let err = t.execute(action).await.expect_err("refuse missing index");
            assert!(err.to_string().contains("index is missing"), "{err:#}");
        }
        assert_eq!(head, t.f.git(&["rev-parse", "HEAD"]));
        assert!(!path.exists() && !path.with_extension("lock").exists());
        assert_eq!(fs::read(t.f.root.join("README.md")).unwrap(), disk);
        fs::rename(preserved, path).unwrap();
        assert_eq!(t.snapshot().await.operation, Operation::Idle);
    }
}

#[tokio::test]
async fn missing_index_and_intentional_empty_index_have_the_same_entries() {
    let t = Test::new(Fixture::new("sha1"));
    assert_eq!(t.snapshot().await.operation, Operation::Idle);
    t.f.write("last", "content");
    t.f.git(&["add", "last"]);
    t.f.git(&["commit", "-m", "base"]);
    t.f.git(&["rm", "--cached", "--", "last"]);
    let allowed = t.snapshot().await;
    assert_eq!(allowed.operation, Operation::Idle);
    let index = t.repo.git_dir.canonical.join("index");
    let saved = t.f.home().join("saved");
    fs::rename(&index, &saved).unwrap();
    let gone = t.snapshot().await;
    assert_eq!(gone.index, allowed.index);
    assert_eq!(gone.operation, Operation::MissingIndex);
    let error = t
        .git
        .execute(Plan::new(allowed, direct_commit()), t.db.clone())
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("index is missing"), "{error:#}");
    fs::rename(&saved, &index).unwrap();
    t.execute(direct_commit()).await.unwrap();
    assert!(t.f.git(&["ls-tree", "HEAD"]).is_empty());
    fs::rename(index, saved).unwrap();
    assert_eq!(t.snapshot().await.operation, Operation::Idle);
    assert_eq!(fs::read(t.f.root.join("last")).unwrap(), b"content");
}

#[tokio::test]
async fn missing_index_in_a_linked_checkout_is_independent_of_the_main_index() {
    let t = Test::new(Fixture::mixed("sha1"));
    let other = t.f.home().join("secondary");
    t.f.git(&[
        "worktree",
        "add",
        "--detach",
        "--no-checkout",
        other.to_str().unwrap(),
        "HEAD",
    ]);
    let repo = Arc::new(inspect(&other).unwrap());
    let token = Cancellation::default();
    let snap = t.git.snapshot(repo.clone(), &token).await.unwrap();
    assert_eq!(snap.operation, Operation::MissingIndex);
    assert_eq!(t.snapshot().await.operation, Operation::Idle);
    let index = repo.git_dir.canonical.join("index");
    std::os::unix::fs::symlink(t.repo.git_dir.canonical.join("index"), index).unwrap();
    let err = t.git.snapshot(repo, &token).await.err().unwrap();
    assert!(err.to_string().contains("regular file"), "{err:#}");
}

#[tokio::test]
async fn intent_to_add_becoming_an_empty_file_invalidates_commit_approval() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let name = "previously absent\n--literal";
        let hook = ".git/hooks/pre-commit";
        t.f.write(hook, "#!/bin/sh\necho ran >> \"$HOME/ran\"\n");
        fs::set_permissions(t.f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
        t.f.write(name, "");
        t.f.git(&["add", "-N", "--", name]);
        let approved = t.snapshot().await;
        let reviewed = approve(&t.git, &t.repo).await;
        let listing = t.f.git(&["ls-files", "-v", "--stage", "-z"]);
        let before = t.f.git(&["rev-parse", "HEAD"]);
        let tree = t.f.git(&["write-tree"]);
        t.f.git(&["add", "--", name]);
        assert_eq!(listing, t.f.git(&["ls-files", "-v", "--stage", "-z"]));
        assert_ne!(tree, t.f.git(&["write-tree"]));
        let current = t.snapshot().await;
        assert_eq!(approved.index, current.index);
        assert_ne!(approved.staged_paths, current.staged_paths);
        let full = t.f.git(&["write-tree"]);
        for action in [direct_commit(), reviewed] {
            let err = t
                .git
                .execute(Plan::new(approved.clone(), action), t.db.clone())
                .await
                .unwrap_err();
            assert!(err.to_string().contains("index changed"), "{err}");
        }
        assert_eq!(before, t.f.git(&["rev-parse", "HEAD"]));
        assert_eq!(full, t.f.git(&["write-tree"]));
        assert!(!t.f.home().join("ran").exists());
        let reviewed = approve(&t.git, &t.repo).await;
        t.f.git(&["rm", "--cached", "--", name]);
        t.f.git(&["add", "-N", "--", name]);
        assert_eq!(listing, t.f.git(&["ls-files", "-v", "--stage", "-z"]));
        assert_eq!(tree, t.f.git(&["write-tree"]));
        for action in [direct_commit(), reviewed] {
            let err = t
                .git
                .execute(Plan::new(current.clone(), action), t.db.clone())
                .await
                .unwrap_err();
            assert!(err.to_string().contains("index changed"), "{err}");
        }
        assert_eq!(before, t.f.git(&["rev-parse", "HEAD"]));
        assert!(!t.f.home().join("ran").exists());
        let fresh = t.snapshot().await;
        let action = approve(&t.git, &t.repo).await;
        t.f.write(name, "disk edit only\n");
        assert_eq!(fresh.staged_paths, t.snapshot().await.staged_paths);
        let receipt = t
            .git
            .execute(Plan::new(fresh, action), t.db.clone())
            .await
            .unwrap();
        assert!(receipt.verified);
        assert_eq!(tree, t.f.git(&["rev-parse", "HEAD^{tree}"]));
        assert_eq!(fs::read(t.f.home().join("ran")).unwrap(), b"ran\n");
        assert_eq!(fs::read(t.f.root.join(name)).unwrap(), b"disk edit only\n");
    }
}

#[tokio::test]
async fn intent_to_add_empty_file_can_be_staged_and_committed_explicitly() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        t.f.write("empty", "");
        t.f.git(&["add", "-N", "--", "empty"]);
        let old = t.snapshot().await;
        assert!(old.status.changes.iter().all(|c| c.side == Side::Unstaged));
        assert!(t.execute(direct_commit()).await.is_err());
        t.file("empty", Side::Unstaged).await;
        let pending = t.snapshot().await;
        assert_eq!(old.index, pending.index);
        assert_ne!(old.staged_paths, pending.staged_paths);
        let receipt = t.execute(approve(&t.git, &t.repo).await).await.unwrap();
        assert!(receipt.verified);
        assert_eq!(t.f.git(&["ls-tree", "--name-only", "HEAD"]), b"empty\n");
        assert!(t.f.git(&["show", "HEAD:empty"]).is_empty());
    }
}

#[tokio::test]
async fn transient_index_during_tree_capture_cannot_authorize_hook_additions() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let head = t.f.git(&["rev-parse", "HEAD"]);
        let listing = t.f.git(&["ls-files", "-v", "--stage", "-z"]);
        let hook = ".git/hooks/pre-commit";
        t.f.write(
            hook,
            "#!/bin/sh\necho invoked > \"$HOME/ran\"\ngit add README.md\n",
        );
        fs::set_permissions(t.f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
        // An external stager briefly includes README while Arbor captures
        // the proposed tree. It unstages before the final semantic check.
        let shim = t.f.git_script(
            r#"#!/bin/sh
set -eu
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
for arg in "$@"; do
    if test "$arg" = write-tree; then
        (unset GIT_INDEX_FILE; /usr/bin/git add README.md)
        /usr/bin/git "$@"
        (unset GIT_INDEX_FILE; /usr/bin/git restore --staged README.md)
        echo restored > "$HOME/restored"
        exit 0
    fi
done
exec /usr/bin/git "$@"
"#,
        );
        let git = Runner::new(shim, t.f.home().to_owned()).unwrap();
        let action = approve(&t.git, &t.repo).await;
        let result = git
            .execute(Plan::new(t.snapshot().await, action), t.db.clone())
            .await;
        assert!(t.f.home().join("restored").exists());
        let err = result
            .expect_err("A transient index supplied the accepted tree for an unapproved hook edit");
        assert!(err.to_string().contains("Index changed"), "{err:#}");
        assert!(!t.f.home().join("ran").exists());
        assert_eq!(head, t.f.git(&["rev-parse", "HEAD"]));
        assert_eq!(listing, t.f.git(&["ls-files", "-v", "--stage", "-z"]));
        assert_eq!(
            fs::read(t.f.root.join("README.md")).unwrap(),
            b"Atlas draft\n"
        );
    }
}

#[tokio::test]
async fn prepared_tree_checks_the_live_index_after_final_validation() {
    let t = Test::new(Fixture::mixed("sha256"));
    let before = t.f.git(&["rev-parse", "HEAD"]);
    let shim = t.f.git_script(
        r#"#!/bin/sh
set -eu
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
for arg in "$@"; do
    case "$arg" in
        write-tree)
            test -n "$GIT_INDEX_FILE"
            /usr/bin/git "$@"
            echo ready > "$HOME/tree-ready"
            exit 0 ;;
        status)
            if test -f "$HOME/tree-ready" && ! test -e "$HOME/replaced"; then
                cp .git/index .git/identical
                mv .git/identical .git/index
                echo done > "$HOME/replaced"
            fi ;;
    esac
done
exec /usr/bin/git "$@"
"#,
    );
    let git = Runner::new(shim, t.f.home().to_owned()).unwrap();
    let err = git
        .execute(Plan::new(t.snapshot().await, direct_commit()), t.db.clone())
        .await
        .unwrap_err();
    assert!(t.f.home().join("replaced").is_file(), "{err:#}");
    assert!(err.to_string().contains("Index changed"), "{err:#}");
    assert_eq!(before, t.f.git(&["rev-parse", "HEAD"]));
    assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Failed");
}

#[tokio::test]
async fn post_commit_index_loss_preserves_observed_tip_without_success_or_retry() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let hook = ".git/hooks/post-commit";
        t.f.write(hook, "#!/bin/sh\nmv .git/index \"$HOME/removed-index\"\n");
        fs::set_permissions(t.f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
        let before = t.f.git(&["rev-parse", "HEAD"]);
        let tree = t.f.git(&["write-tree"]);
        let result = t.execute(direct_commit()).await.unwrap();
        let tip = commit_id(&t, "HEAD");
        assert!(!result.verified && !result.paused && result.committed.is_none());
        assert!(
            result.summary.contains("index is missing")
                && result.observed_head.as_ref() == Some(&tip),
            "{}",
            result.summary
        );
        let entry = &t.db.activity(&t.repo).unwrap()[0];
        assert_eq!(entry.phase, "Uncertain");
        assert_eq!(entry.after.as_ref(), Some(&tip));
        assert_eq!(before, t.f.git(&["rev-parse", "HEAD^"]));
        assert_eq!(tree, t.f.git(&["rev-parse", "HEAD^{tree}"]));
        assert_eq!(t.snapshot().await.operation, Operation::MissingIndex);
        assert!(t.execute(direct_commit()).await.is_err());
        assert_eq!(tip, commit_id(&t, "HEAD"));
        assert!(!t.repo.git_dir.canonical.join("index").exists());
        assert!(t.f.home().join("removed-index").is_file());
    }
}

// Deliver Git's real listing to Arbor, but change the live index before
// the reader exits. The next status and full listing both see the new entry.
fn after_index_listing(t: &Test, edit: &str) -> Runner {
    let script = t.f.git_script(format!(
        r#"set -e
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
if [ -z "$GIT_INDEX_FILE" ]; then
    case " $* " in
        *" update-index "*)
            /usr/bin/git "$@"
            echo wrote >> "$HOME/updates"
            exit 0 ;;
        *" ls-files "*)
            if [ -f "$HOME/updates" ] && [ ! -f "$HOME/intervened" ]; then
                /usr/bin/git "$@"
                {edit}
                echo changed > "$HOME/intervened"
                exit 0
            fi ;;
    esac
fi
exec /usr/bin/git "$@"
"#
    ));
    Runner::new(script, t.f.home().to_owned()).unwrap()
}

fn assert_uncertain(t: &Test, result: anyhow::Result<Receipt>) {
    assert_eq!(
        fs::read(t.f.home().join("intervened")).unwrap(),
        b"changed\n"
    );
    assert_eq!(fs::read(t.f.home().join("updates")).unwrap(), b"wrote\n");
    let log = t.db.activity(&t.repo).unwrap();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].phase, "Uncertain", "{result:?}");
    assert!(!result.is_ok_and(|r| r.verified || r.paused || r.committed.is_some()));
}

#[tokio::test]
async fn late_resolution_index_replacement_is_never_verified() {
    use arbor_domain::conflict::WholeChoice;
    for format in ["sha1", "sha256"] {
        for deletion in [false, true] {
            let t = deletion_conflict(format);
            let runner = after_index_listing(
                &t,
                r#"id=$(printf competing | /usr/bin/git hash-object -w --stdin)
                /usr/bin/git update-index --add --cacheinfo "100644,$id,report""#,
            );
            let head = t.f.git(&["rev-parse", "HEAD", "MERGE_HEAD"]);
            let file = reviewed_report(&t).await;
            let choice = if deletion {
                WholeChoice::Right
            } else {
                WholeChoice::Left
            };
            let result = runner
                .execute(
                    Plan::new(t.snapshot().await, Action::ResolveFile(file, choice)),
                    t.db.clone(),
                )
                .await;
            assert_eq!(t.f.git(&["show", ":report"]), b"competing");
            assert_eq!(t.f.git(&["show", ":other"]), b"independent work\n");
            assert_eq!(t.f.root.join("report").exists(), !deletion);
            assert_eq!(t.f.git(&["rev-parse", "HEAD", "MERGE_HEAD"]), head);
            assert_uncertain(&t, result);
        }
    }
}

#[tokio::test]
async fn late_staging_index_replacement_is_never_verified() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let runner = after_index_listing(&t, "/usr/bin/git add -- fixtures/trace.json");
        let patch = t.patch("README.md", Side::Unstaged).await;
        let plan = Plan::new(
            t.snapshot().await,
            Action::Stage {
                patch,
                selection: vec![],
            },
        );
        let result = runner.execute(plan, t.db.clone()).await;
        assert_eq!(t.f.git(&["show", ":README.md"]), b"Atlas draft\n");
        assert_eq!(t.f.git(&["show", ":fixtures/trace.json"]), b"{}\n");
        assert_uncertain(&t, result);
    }
}

#[tokio::test]
async fn interrupted_resolution_reports_only_observed_state() {
    let path = "src/http/retry.rs";
    for committed in [true, false] {
        let t = Test::new(Fixture::conflicting());
        let s = t.snapshot().await;
        let conflict = Arc::new(
            t.git
                .conflict(&s, &s.status.changes[0], &Cancellation::default())
                .await
                .unwrap(),
        );
        let shim = t.f.git_script(format!(
            r#"set -e
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
case " $* " in
    *" {verb} "*)
        if [ -f "$HOME/fail" ]; then
            echo attempt >> "$HOME/attempts"
            {do_write}
            exit 73
        fi ;;
esac
exec /usr/bin/git "$@"
"#,
            verb = if committed {
                "update-index"
            } else {
                "add --force --sparse"
            },
            do_write = if committed {
                "/usr/bin/git \"$@\""
            } else {
                ":"
            }
        ));
        let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
        fs::write(t.f.home().join("fail"), []).unwrap();
        let result = "manual result\n";
        let error = runner
            .execute(
                Plan::new(s, Action::Resolve(conflict.clone(), result.into())),
                t.db.clone(),
            )
            .await
            .unwrap_err();
        assert_eq!(fs::read(t.f.home().join("attempts")).unwrap(), b"attempt\n");
        assert_eq!(fs::read_to_string(t.f.root.join(path)).unwrap(), result);
        assert_eq!(
            t.f.git(&["ls-files", "-u", "--", path]).is_empty(),
            committed
        );
        let log = t.db.activity(&t.repo).unwrap();
        assert_eq!(log[0].phase, "Uncertain");
        assert_eq!(
            t.db.read_copy(&t.repo, log[0].copies[0].0).unwrap(),
            conflict.disk.as_bytes()
        );
        let stop = error
            .downcast_ref::<arbor_app::operations::ResolutionStop>()
            .expect("structured resolution warning");
        assert_eq!(stop.id, log[0].id);
        assert_eq!(
            stop.state,
            if committed {
                arbor_app::operations::ResolutionState::Unconfirmed
            } else {
                arbor_app::operations::ResolutionState::Unresolved
            }
        );
        if committed {
            assert_eq!(t.f.git(&["show", ":src/http/retry.rs"]), result.as_bytes());
            assert!(
                !error.to_string().contains("still unresolved")
                    && error.to_string().contains("staged"),
                "{error}"
            );
        } else {
            assert!(
                error
                    .to_string()
                    .contains("Saved on disk, still unresolved"),
                "{error}"
            );
        }
    }
}

#[tokio::test]
async fn late_unstage_index_replacement_invalidates_identical_listing() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        let runner = after_index_listing(
            &t,
            r#"
                /usr/bin/git ls-files -v --stage -z > "$HOME/approved"
                cp .git/index .git/other-index
                mv .git/other-index .git/index"#,
        );
        let work = fs::read(t.f.root.join("tests/retry_test.rs")).unwrap();
        let patch = t.patch("tests/retry_test.rs", Side::Staged).await;
        let plan = Plan::new(
            t.snapshot().await,
            Action::Stage {
                patch,
                selection: vec![],
            },
        );
        let result = runner.execute(plan, t.db.clone()).await;
        assert_eq!(
            fs::read(t.f.home().join("approved")).unwrap(),
            t.f.git(&["ls-files", "-v", "--stage", "-z"])
        );
        assert_eq!(
            fs::read(t.f.root.join("tests/retry_test.rs")).unwrap(),
            work
        );
        assert_eq!(
            t.f.git(&["show", ":tests/retry_test.rs"]),
            t.f.git(&["show", "HEAD:tests/retry_test.rs"])
        );
        assert_uncertain(&t, result);
    }
}

#[tokio::test]
async fn late_resolution_index_flag_is_checked_even_before_first_read() {
    for format in ["sha1", "sha256"] {
        let t = deletion_conflict(format);
        let shim = t.f.git_script(
            r#"set -e
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
case " $* " in
    *" update-index "*)
        /usr/bin/git "$@"
        echo wrote >> "$HOME/updates"
        /usr/bin/git update-index --assume-unchanged report
        echo changed > "$HOME/intervened"
        exit 0 ;;
esac
exec /usr/bin/git "$@"
"#,
        );
        let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
        let file = reviewed_report(&t).await;
        let state = t.snapshot().await;
        let action = Action::ResolveFile(file, arbor_domain::conflict::WholeChoice::Left);
        let result = runner.execute(Plan::new(state, action), t.db.clone()).await;
        assert_eq!(t.f.git(&["show", ":report"]), b"manual work\n");
        assert_eq!(t.f.git(&["ls-files", "-v", "--", "report"]), b"h report\n");
        assert_eq!(fs::read(t.f.root.join("report")).unwrap(), b"manual work\n");
        assert_uncertain(&t, result);
    }
}

fn integration_addition(format: &str, revert: bool) -> Test {
    let f = Fixture::new(format);
    f.write(".gitignore", "cache/\n");
    f.write("note", "original\n");
    if revert {
        f.write("cache/report", "from Git\n");
        f.git(&["add", "-f", "cache/report"]);
    }
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "Base"]);
    if revert {
        f.git(&["rm", "cache/report"]);
        f.git(&["commit", "-m", "Remove report"]);
        f.git(&["branch", "topic"]);
    } else {
        f.git(&["switch", "-c", "topic"]);
        f.write("cache/report", "from Git\n");
        f.git(&["add", "-f", "cache/report"]);
        f.git(&["commit", "-m", "Track report"]);
        f.git(&["switch", "main"]);
    }
    f.write("note", "main\n");
    f.git(&["commit", "-am", "Independent change"]);
    Test::new(f)
}

async fn addition_action(t: &Test, kind: Option<ChangeKind>) -> Action {
    let target = commit_id(t, "topic");
    match kind {
        Some(kind) => t.change(kind, &target).await,
        None => t.merge(&target, "Merge incoming report").await,
    }
}

#[tokio::test]
async fn integration_additions_protect_ignored_work_and_allow_unrelated_files() {
    for format in ["sha1", "sha256"] {
        for kind in [None, Some(ChangeKind::Pick), Some(ChangeKind::Revert)] {
            let t = integration_addition(format, kind == Some(ChangeKind::Revert));
            t.f.write("cache/report", "unpublished\n");
            let action = addition_action(&t, kind).await;
            let before = t.snapshot().await;
            let result = t.execute(action).await;
            let path = t.f.root.join("cache/report");
            assert_eq!(
                fs::read(&path).unwrap(),
                b"unpublished\n",
                "{kind:?} {result:?}"
            );
            let err = result.unwrap_err();
            assert!(err.to_string().contains("cache/report"), "{err:#}");
            let now = t.snapshot().await;
            assert_eq!(before.status, now.status);
            assert_eq!(before.index, now.index);
            assert!(t.f.git(&["for-each-ref", "refs/arbor/recovery"]).is_empty());
            assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Failed");
            let safe = t.f.root.join("cache/saved");
            fs::rename(&path, &safe).unwrap();
            let receipt = t.execute(addition_action(&t, kind).await).await.unwrap();
            assert!(receipt.verified && !receipt.paused);
            assert_eq!(fs::read(safe).unwrap(), b"unpublished\n");
            assert_eq!(fs::read(path).unwrap(), b"from Git\n");
            assert_eq!(t.f.git(&["show", "HEAD:cache/report"]), b"from Git\n");
        }
    }
}

async fn arrival_during_protection(kind: Option<ChangeKind>) {
    for format in ["sha1", "sha256"] {
        let t = integration_addition(format, kind == Some(ChangeKind::Revert));
        let action = addition_action(&t, kind).await;
        let before = t.snapshot().await;
        let shim = t.f.git_script(
            br#"#!/bin/sh
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
for arg in "$@"; do
    case "$arg" in
        update-ref)
            mkdir -p "$HOME/atlas/cache"
            printf 'arrived\n' > "$HOME/atlas/cache/report"
            ;;
        merge|cherry-pick|revert)
            : > "$HOME/ran"
            ;;
    esac
done
exec /usr/bin/git "$@"
"#,
        );
        let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
        let result = runner
            .execute(Plan::new(before.clone(), action), t.db.clone())
            .await;
        assert_eq!(
            fs::read(t.f.root.join("cache/report")).unwrap(),
            b"arrived\n",
            "{kind:?} {result:?}"
        );
        let error = result.unwrap_err();
        assert!(error.to_string().contains("cache/report"), "{error:#}");
        assert!(!t.f.home().join("ran").exists());
        let now = t.snapshot().await;
        assert_eq!(before.status, now.status);
        assert_eq!(before.index, now.index);
        let entries = t.db.activity(&t.repo).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].phase, "Failed");
        assert_eq!(entries[0].protections.len(), 1);
    }
}

#[tokio::test]
async fn integration_additions_recheck_merge() {
    arrival_during_protection(None).await;
}
#[tokio::test]
async fn integration_additions_recheck_cherry_pick() {
    arrival_during_protection(Some(ChangeKind::Pick)).await;
}
#[tokio::test]
async fn integration_additions_recheck_revert() {
    arrival_during_protection(Some(ChangeKind::Revert)).await;
}

#[tokio::test]
async fn integration_additions_check_conflict_names_chosen_by_git() {
    for format in ["sha1", "sha256"] {
        use std::os::unix::ffi::OsStrExt;
        let f = Fixture::new(format);
        f.write(".gitignore", "reports/item~*\n");
        f.git(&["add", "."]);
        f.git(&["commit", "-m", "Base"]);
        f.git(&["switch", "-c", "topic"]);
        f.write("reports/item", "from topic\n");
        f.git(&["add", "."]);
        f.git(&["commit", "-m", "Incoming"]);
        f.git(&["switch", "main"]);
        f.write("reports/item/other", "main\n");
        f.git(&["add", "."]);
        f.git(&["commit", "-m", "Directory"]);
        // Learn the real conflict name from Git in a disposable second checkout.
        f.git(&["worktree", "add", "--detach", "../sample", "HEAD"]);
        let trial = f
            .command()
            .args(["-C", "../sample", "cherry-pick", "topic"])
            .output()
            .unwrap();
        assert_eq!(trial.status.code(), Some(1));
        let parent = f.home().join("sample/reports");
        let alt = fs::read_dir(&parent)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .find(|n| n.as_bytes().starts_with(b"item~"))
            .unwrap();
        let file = format!("reports/{}", alt.to_str().unwrap());
        let t = Test::new(f);
        t.f.write(&file, "my report\n");
        let action = addition_action(&t, Some(ChangeKind::Pick)).await;
        let before = t.snapshot().await;
        let result = t.execute(action).await;
        assert_eq!(
            fs::read(t.f.root.join(&file)).unwrap(),
            b"my report\n",
            "{result:?}"
        );
        let err = result.unwrap_err();
        assert!(err.to_string().contains(&file), "{err:#}");
        let now = t.snapshot().await;
        assert_eq!(before.index, now.index);
        assert_eq!(before.status, now.status);
        assert_eq!(now.operation, Operation::Idle);
        fs::rename(t.f.root.join(&file), t.f.home().join("saved")).unwrap();
        t.f.write("reports/item~elsewhere", "same stem\n");
        let err = t
            .execute(addition_action(&t, Some(ChangeKind::Pick)).await)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("reports/item~elsewhere"));
        fs::rename(
            t.f.root.join("reports/item~elsewhere"),
            t.f.home().join("note"),
        )
        .unwrap();
        let retry = t
            .execute(addition_action(&t, Some(ChangeKind::Pick)).await)
            .await
            .unwrap();
        assert!(retry.paused);
        assert_eq!(fs::read(t.f.root.join(&file)).unwrap(), b"from topic\n");
    }
}

#[tokio::test]
async fn integration_additions_refuse_special_occupants_and_nested_checkouts() {
    use std::os::unix::fs::symlink;
    for what in ["link", "parent", "folder", "nested"] {
        let t = integration_addition("sha256", false);
        t.f.write(".git/info/exclude", "/cache\n");
        let cache = t.f.root.join("cache");
        let dest = cache.join("report");
        let outside = t.f.home().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("safe"), b"saved\n").unwrap();
        match what {
            "parent" => symlink(&outside, &cache).unwrap(),
            "folder" => t.f.write("cache/report/note", "folder\n"),
            "nested" => t.f.write("cache/.git/HEAD", "ref: refs/heads/main\n"),
            _ => {
                fs::create_dir_all(&cache).unwrap();
                symlink(outside.join("safe"), &dest).unwrap();
            }
        }
        let before = t.snapshot().await;
        assert!(before.status.changes.is_empty());
        let result = t
            .execute(addition_action(&t, None).await)
            .await
            .unwrap_err();
        let stop = result
            .downcast_ref::<arbor_app::operations::CheckoutObstruction>()
            .unwrap_or_else(|| panic!("{what}: {result:#}"));
        assert_eq!(stop.count, 1);
        assert_eq!(stop.paths[0].bytes(), b"cache/report");
        assert_eq!(fs::read(outside.join("safe")).unwrap(), b"saved\n");
        assert!(!outside.join("report").exists());
        match what {
            "parent" => assert_eq!(fs::read_link(&cache).unwrap(), outside),
            "folder" => assert_eq!(fs::read(dest.join("note")).unwrap(), b"folder\n"),
            "nested" => assert!(!dest.exists()),
            _ => assert_eq!(fs::read_link(&dest).unwrap(), outside.join("safe")),
        }
        assert_eq!(before.index, t.snapshot().await.index);
        assert!(t.f.git(&["for-each-ref", "refs/arbor/recovery"]).is_empty());
    }
}

#[tokio::test]
async fn integration_additions_pin_raw_rename_destinations_and_conflicted_merges() {
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        f.write(".gitignore", "local/\n");
        f.write("policy", "original\n");
        f.write("source", "tracked\n");
        f.git(&["add", "."]);
        f.git(&["commit", "-m", "Base"]);
        f.git(&["switch", "-c", "topic"]);
        f.write("policy", "incoming\n");
        let name = "local/résumé\titem\nreport";
        fs::create_dir(f.root.join("local")).unwrap();
        f.git(&["mv", "source", name]);
        f.git(&["commit", "-am", "Move report and update policy"]);
        f.git(&["switch", "main"]);
        f.write("policy", "main\n");
        f.git(&["commit", "-am", "Update local policy"]);
        f.write(name, "ignored\n");
        let t = Test::new(f);
        let Action::Integrate(Integration::Merge(mut plan)) = addition_action(&t, None).await
        else {
            panic!()
        };
        assert_eq!(plan.forecast.added.len(), 1);
        assert_eq!(plan.forecast.added[0].bytes(), name.as_bytes());
        assert_eq!(plan.forecast.conflicts[0].bytes(), b"policy");
        let err = t
            .execute(Action::Integrate(Integration::Merge(plan.clone())))
            .await
            .unwrap_err();
        let stop = err
            .downcast_ref::<arbor_app::operations::CheckoutObstruction>()
            .unwrap();
        assert_eq!(stop.paths, plan.forecast.added);
        assert!(!stop.to_string().contains('\n'));
        assert_eq!(fs::read(t.f.root.join(name)).unwrap(), b"ignored\n");
        assert_eq!(fs::read(t.f.root.join("source")).unwrap(), b"tracked\n");
        assert_eq!(fs::read(t.f.root.join("policy")).unwrap(), b"main\n");
        assert_eq!(t.snapshot().await.operation, Operation::Idle);
        Arc::make_mut(&mut plan).forecast.added.clear();
        let err = t
            .execute(Action::Integrate(Integration::Merge(plan)))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("forecast"), "{err:#}");
        assert!(t.f.git(&["for-each-ref", "refs/arbor/recovery"]).is_empty());
    }
}

#[tokio::test]
async fn integration_additions_check_actual_stash_conflict_name() {
    use arbor_app::operations::StashAction;
    use std::os::unix::ffi::OsStrExt;
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        f.write(".gitignore", "reports/item~*\n");
        f.git(&["add", "."]);
        f.git(&["commit", "-m", "Base"]);
        f.write("reports/item", "saved report\n");
        f.git(&["add", "."]);
        f.git(&["stash", "push", "-m", "Save report"]);
        f.write("reports/item/other", "main\n");
        f.git(&["add", "."]);
        f.git(&["commit", "-m", "Directory"]);
        f.git(&["worktree", "add", "--detach", "../sample", "HEAD"]);
        let trial = f
            .command()
            .args(["-C", "../sample", "stash", "apply"])
            .output()
            .unwrap();
        assert_eq!(trial.status.code(), Some(1));
        let name = fs::read_dir(f.home().join("sample/reports"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .find(|n| n.as_bytes().starts_with(b"item~"))
            .unwrap();
        let file = format!("reports/{}", name.to_str().unwrap());
        let t = Test::new(f);
        let token = Cancellation::default();
        let original = t.git.stashes(&t.repo, &token).await.unwrap();
        let before = t.snapshot().await;
        let review = t
            .git
            .stash_apply_review(&before, &original[0], &token)
            .await
            .unwrap();
        assert!(!review.conflicts.is_empty());
        t.f.write(&file, "private report\n");
        let result = t
            .execute(Action::Stash(StashAction::Apply(Arc::new(review), false)))
            .await;
        assert_eq!(
            fs::read(t.f.root.join(&file)).unwrap(),
            b"private report\n",
            "{result:?}"
        );
        assert!(result.unwrap_err().to_string().contains(&file));
        let now = t.snapshot().await;
        assert_eq!(before.index, now.index);
        assert_eq!(before.status, now.status);
        assert_eq!(now.operation, Operation::Idle);
        assert_eq!(original, t.git.stashes(&t.repo, &token).await.unwrap());
    }
}

#[tokio::test]
async fn integration_additions_late_stash_collision_is_a_refusal() {
    use arbor_app::operations::StashAction;
    let t = Test::new(Fixture::new("sha256"));
    t.f.write(".gitignore", "private\n");
    t.f.git(&["add", "."]);
    t.f.git(&["commit", "-m", "Base"]);
    t.f.write("private", "stored\n");
    t.f.git(&["add", "-f", "private"]);
    t.f.git(&["stash", "push", "-m", "Add private"]);
    let before = t.snapshot().await;
    let token = Cancellation::default();
    let original = t.git.stashes(&t.repo, &token).await.unwrap();
    let review = t
        .git
        .stash_apply_review(&before, &original[0], &token)
        .await
        .unwrap();
    let shim = t.f.git_script(
        br#"#!/bin/sh
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
case " $* " in
    *" stash list "*)
        echo list >> "$HOME/checks"
        if [ "$(wc -l < "$HOME/checks")" -eq 3 ]; then
            printf 'private\n' > "$HOME/atlas/private"
        fi ;;
    *" stash apply "*) touch "$HOME/started" ;;
esac
exec /usr/bin/git "$@"
"#,
    );
    let runner = Runner::new(shim, t.f.home().to_owned()).unwrap();
    let action = Action::Stash(StashAction::Apply(Arc::new(review), false));
    let err = runner
        .execute(Plan::new(before.clone(), action), t.db.clone())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("private"), "{err:#}");
    assert!(!t.f.home().join("started").exists());
    assert_eq!(fs::read(t.f.root.join("private")).unwrap(), b"private\n");
    assert_eq!(before.index, t.snapshot().await.index);
    assert_eq!(original, t.git.stashes(&t.repo, &token).await.unwrap());
    assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Failed");
}

fn install_hook(f: &Fixture, name: &str, script: &str) {
    let hook = format!(".git/hooks/{name}");
    f.write(&hook, script);
    fs::set_permissions(f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
}

#[tokio::test]
async fn commit_hooks_select_files_with_ordinary_pathspecs() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::mixed(format));
        install_hook(
            &t.f,
            "pre-commit",
            r#"#!/bin/sh
printf '%s' "${GIT_LITERAL_PATHSPECS-unset}" > "$HOME/literal"
test -z "$(git diff --cached --name-only -- '*.rs')"
"#,
        );
        let before = t.snapshot().await;
        let action = approve(&t.git, &t.repo).await;
        assert!(t.execute(action).await.is_err(), "the guard did not run");
        assert_eq!(fs::read(t.f.home().join("literal")).unwrap(), b"unset");
        let after = t.snapshot().await;
        assert_eq!(before.status, after.status);
        assert_eq!(before.index, after.index);
    }
}

#[tokio::test]
async fn commit_hook_stash_keeps_the_reviewed_index_and_unstaged_edits() {
    let t = Test::new(Fixture::new("sha1"));
    for name in ["staged", "edited"] {
        t.f.write(name, "base\n");
    }
    t.f.git(&["add", "."]);
    t.f.git(&["commit", "-m", "Base"]);
    t.f.write("staged", "reviewed\n");
    t.f.git(&["add", "staged"]);
    t.f.write("edited", "local\n");
    install_hook(
        &t.f,
        "pre-commit",
        "#!/bin/sh\nset -e\ngit stash push -q --keep-index\ngit stash pop -q\n",
    );
    let tree = t.f.git(&["write-tree"]);
    let action = approve(&t.git, &t.repo).await;
    let receipt = t.execute(action).await.unwrap();
    assert!(receipt.verified, "{}", receipt.summary);
    assert_eq!(t.f.git(&["rev-parse", "HEAD^{tree}"]), tree);
    assert!(t.f.git(&["stash", "list"]).is_empty());
    assert_eq!(fs::read(t.f.root.join("edited")).unwrap(), b"local\n");
}

#[tokio::test]
async fn stopped_commit_lets_a_hook_restore_edits_and_reports_any_left_aside() {
    for restores in [true, false] {
        let t = Test::new(Fixture::mixed("sha1"));
        // The hook reports on stderr first. A closed pipe would end it there.
        install_hook(
            &t.f,
            "pre-commit",
            &format!(
                r#"#!/bin/sh
git diff > "$HOME/aside"
git checkout -q -- .
restore() {{
    sleep 0.4
    echo 'Restoring unstaged edits' >&2
    {} && git apply "$HOME/aside"
    exit 1
}}
trap restore INT
touch "$HOME/running"
while :; do sleep 0.05; done
"#,
                restores
            ),
        );
        let before = t.snapshot().await;
        let plan = Plan::new(before.clone(), approve(&t.git, &t.repo).await);
        let token = plan.cancel.clone();
        let running = t.f.home().join("running");
        let stop = async {
            for _ in 0..500 {
                if running.exists() {
                    token.cancel();
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            panic!("hook did not start")
        };
        let (response, ()) = tokio::join!(t.git.execute(plan, t.db.clone()), stop);
        let error = response.unwrap_err().to_string();
        assert!(error.contains("Operation stopped"), "{error}");
        assert_eq!(error.contains("no longer shows"), !restores, "{error}");
        let after = t.snapshot().await;
        assert_eq!(before.status.head, after.status.head);
        assert_eq!(before.index, after.index);
        assert_eq!(before.status == after.status, restores);
        let text: &[u8] = if restores {
            b"Atlas draft\n"
        } else {
            b"Atlas\n"
        };
        assert_eq!(fs::read(t.f.root.join("README.md")).unwrap(), text);
        assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Interrupted");
    }
}

#[tokio::test]
async fn merge_refuses_before_git_can_reset_any_assume_unchanged_edit() {
    for format in ["sha1", "sha256"] {
        let t = Test::new(Fixture::new(format));
        for name in ["one.yml", "two.yml", "other"] {
            t.f.write(name, "base\n");
        }
        t.f.git(&["add", "."]);
        t.f.git(&["commit", "-m", "Base"]);
        t.f.git(&["switch", "-c", "topic"]);
        t.f.write("one.yml", "incoming\n");
        t.f.git(&["commit", "-am", "Incoming"]);
        t.f.git(&["switch", "main"]);
        t.f.write("other", "main\n");
        t.f.git(&["commit", "-am", "Main"]);
        let state = t.snapshot().await;
        let topic = state.refs.iter().find(|r| r.name == b"refs/heads/topic");
        let topic = topic.unwrap().tip.clone();
        let approved = t.merge(&topic, "Merge topic").await;
        t.f.git(&["update-index", "--assume-unchanged", "one.yml", "two.yml"]);
        for name in ["one.yml", "two.yml"] {
            t.f.write(name, "local\n");
        }
        let before = t.snapshot().await;
        assert!(before.status.changes.is_empty());
        let review = t
            .git
            .merge_review(&before, &topic, "Merge topic", &Cancellation::default())
            .await;
        assert!(review.unwrap_err().to_string().contains("may hide edits"));
        // An earlier approval cannot bypass the check either.
        assert!(t.execute(approved).await.is_err());
        for name in ["one.yml", "two.yml"] {
            assert_eq!(fs::read(t.f.root.join(name)).unwrap(), b"local\n");
        }
        let after = t.snapshot().await;
        assert_eq!(before.status, after.status);
        assert_eq!(before.index, after.index);
        assert_eq!(after.operation, Operation::Idle);
        assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Failed");
    }
}

#[tokio::test]
async fn abort_and_skip_save_an_ignored_file_at_the_old_name_of_a_rename() {
    for (verb, step) in [
        ("merge", Integration::Abort),
        ("cherry-pick", Integration::Abort),
        ("cherry-pick", Integration::Skip),
        ("revert", Integration::Abort),
    ] {
        let t = Test::new(Fixture::new("sha1"));
        let tracked = "a tracked line\n".repeat(20);
        let rename = |from: &str, to: &str, ignore: &str, other: &str| {
            t.f.git(&["mv", from, to]);
            t.f.write(".gitignore", ignore);
            t.f.write("other", other);
            t.f.git(&["add", "."]);
        };
        t.f.write("config.json", &tracked);
        t.f.write(".gitignore", "");
        t.f.write("other", "base\n");
        t.f.git(&["add", "."]);
        t.f.git(&["commit", "-m", "Base"]);
        if verb == "revert" {
            // Undoing this commit moves the file away from its current name.
            t.f.git(&["mv", "config.json", "example.json"]);
            t.f.write(".gitignore", "config.json\n");
            t.f.git(&["add", "."]);
            t.f.git(&["commit", "-m", "Start"]);
            rename("example.json", "config.json", "", "changed\n");
            t.f.git(&["commit", "-m", "Rename"]);
            t.f.write("other", "later\n");
            t.f.git(&["commit", "-am", "Later"]);
        } else {
            t.f.git(&["switch", "-c", "topic"]);
            rename("config.json", "example.json", "config.json\n", "topic\n");
            t.f.git(&["commit", "-m", "Rename"]);
            t.f.git(&["switch", "main"]);
            t.f.write("other", "main\n");
            t.f.git(&["commit", "-am", "Main"]);
        }
        let source = if verb == "revert" { "HEAD~1" } else { "topic" };
        let started = t.f.command().args([verb, source]).output().unwrap();
        assert!(!started.status.success());
        assert!(!t.f.root.join("config.json").exists(), "{verb}");
        t.f.write("config.json", "private\n");
        let paused = t.snapshot().await;
        assert!(paused.operation != Operation::Idle);
        assert!(
            paused
                .status
                .changes
                .iter()
                .all(|c| c.path.bytes() != b"config.json"),
            "status must hide the ignored file"
        );
        let receipt = t.execute(Action::Integrate(step.clone())).await.unwrap();
        assert!(
            receipt.summary.contains("config.json"),
            "{}",
            receipt.summary
        );
        assert_eq!(
            fs::read(t.f.root.join("config.json")).unwrap(),
            tracked.as_bytes()
        );
        let saved = t.db.archives(&t.repo).unwrap();
        let copy = saved
            .iter()
            .find(|a| a.path.as_ref().is_some_and(|p| p.bytes() == b"config.json"))
            .unwrap_or_else(|| panic!("{verb} {step:?} kept no copy"));
        assert_eq!(t.db.read_copy(&t.repo, copy.id).unwrap(), b"private\n");
    }
}

fn tip(s: &Snapshot, name: &str) -> arbor_domain::Oid {
    let found = s.refs.iter().find(|r| r.name == name.as_bytes());
    found
        .unwrap_or_else(|| panic!("missing {name}"))
        .tip
        .clone()
}

#[tokio::test]
async fn branch_merge_options_cannot_change_a_reviewed_merge_or_pull() {
    use arbor_app::operations::Transfer;
    let t = Test::new(Fixture::new("sha1"));
    t.f.write("base", "base\n");
    t.f.git(&["add", "."]);
    t.f.git(&["commit", "-m", "Base"]);
    let server = t.f.home().join("server.git");
    let url = server.to_str().unwrap();
    t.f.git(&["init", "--bare", "-b", "main", url]);
    t.f.git(&["remote", "add", "origin", url]);
    t.f.git(&["push", "-u", "origin", "main"]);
    t.f.git(&["switch", "-c", "topic"]);
    t.f.write("incoming", "work\n");
    t.f.git(&["add", "."]);
    t.f.git(&["commit", "-m", "Incoming"]);
    t.f.git(&["push", "origin", "topic:main"]);
    t.f.git(&["switch", "main"]);
    t.f.git(&["update-ref", "refs/remotes/origin/main", "main"]);
    let c = Cancellation::default();
    let state = t.snapshot().await;
    let approved = t.merge(&tip(&state, "refs/heads/topic"), "Merge").await;
    let pull = t.git.prepare(&state, Transfer::Pull, "origin", &c).await;
    let pull = pull.unwrap();
    t.f.git(&["config", "branch.main.mergeOptions", "-s ours"]);
    let head = t.f.git(&["rev-parse", "HEAD"]);
    for action in [approved, Action::Transfer(pull)] {
        let error = t.execute(action).await.unwrap_err().to_string();
        assert!(error.contains("merge options"), "{error}");
        assert_eq!(t.f.git(&["rev-parse", "HEAD"]), head);
        assert!(t.snapshot().await.status.clean());
    }
    t.f.git(&["config", "--unset", "branch.main.mergeOptions"]);
    let action = t.merge(&tip(&state, "refs/heads/topic"), "Merge").await;
    assert!(t.execute(action).await.unwrap().verified);
    assert!(t.f.root.join("incoming").exists());
}

#[tokio::test]
async fn partial_clone_refuses_before_a_missing_file_can_half_apply_a_checkout() {
    let source = Fixture::new("sha1");
    for name in ["keep", "gone", "area/changed"] {
        source.write(name, name);
    }
    source.git(&["add", "."]);
    source.git(&["commit", "-m", "Base"]);
    source.git(&["switch", "-c", "other"]);
    source.git(&["rm", "gone"]);
    source.write("area/changed", "never downloaded\n");
    source.git(&["commit", "-am", "Other"]);
    source.git(&["switch", "main"]);
    source.git(&["config", "uploadpack.allowFilter", "true"]);
    for sparse in [false, true] {
        let f = Fixture::new("sha1");
        let address = format!("file://{}", source.root.display());
        fs::remove_dir_all(&f.root).unwrap();
        let mut args = vec!["-C", f.home().to_str().unwrap(), "clone"];
        args.extend(["--filter=blob:none", "--no-local"]);
        if sparse {
            args.push("--sparse");
        }
        args.extend([address.as_str(), f.root.to_str().unwrap()]);
        let clone = std::process::Command::new("/usr/bin/git")
            .args(&args)
            .env("HOME", f.home())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(clone.status.success(), "{clone:?}");
        let t = Test::new(f);
        t.f.git(&["config", "user.name", "Test"]);
        t.f.git(&["config", "user.email", "test@example.invalid"]);
        t.f.git(&["branch", "other", "origin/other"]);
        let state = t.snapshot().await;
        assert!(state.features.partial);
        assert_eq!(state.features.sparse, sparse);
        let target = tip(&state, "refs/heads/other");
        let switch = Action::Switch {
            branch: "other".into(),
            tip: target.clone(),
        };
        let result = t.execute(switch).await;
        if sparse {
            // The missing file is outside this checkout, so Git never needs it.
            assert!(result.unwrap().verified);
            assert!(!t.f.root.join("area").exists());
            continue;
        }
        let error = result.unwrap_err().to_string();
        assert!(error.contains("area/changed"), "{error}");
        let review = t
            .git
            .merge_review(&state, &target, "Merge", &Cancellation::default())
            .await;
        assert!(review.unwrap_err().to_string().contains("area/changed"));
        let path = t.f.home().canonicalize().unwrap().join("peer");
        let create = Action::Tree(arbor_app::operations::TreeAction::Create(
            path.clone(),
            "peer".into(),
            target,
        ));
        assert!(t.execute(create).await.is_err());
        assert!(!path.exists());
        let after = t.snapshot().await;
        assert_eq!(state.status, after.status);
        assert_eq!(state.refs, after.refs);
        assert!(t.f.root.join("gone").exists());
    }
}

#[tokio::test]
async fn pruned_push_blocks_only_commits_that_could_have_been_in_it() {
    use arbor_app::operations::Transfer;
    let t = Test::new(Fixture::new("sha1"));
    t.f.write("file", "base\n");
    t.f.git(&["add", "."]);
    t.f.git(&["commit", "-m", "Base"]);
    t.f.git(&["switch", "-c", "topic"]);
    t.f.write("file", "old work\n");
    t.f.git(&["commit", "-am", "Before the push"]);
    let old = t.f.git(&["rev-parse", "HEAD"]);
    t.f.git(&["switch", "-c", "pushed"]);
    t.f.write("file", "pushed\n");
    t.f.git(&["commit", "-am", "Pushed"]);
    let server = t.f.home().join("server.git");
    let url = server.to_str().unwrap();
    t.f.git(&["init", "--bare", url]);
    t.f.git(&["remote", "add", "origin", url]);
    t.f.git(&["push", "origin", "main"]);
    let state = t.snapshot().await;
    let c = Cancellation::default();
    let plan = t.git.prepare(&state, Transfer::Publish, "origin", &c).await;
    t.execute(Action::Transfer(plan.unwrap())).await.unwrap();
    // The server merged and deleted the branch, and Git pruned the commit.
    t.f.git(&["switch", "topic"]);
    t.f.git(&["branch", "-D", "pushed"]);
    t.f.git(&["branch", "--set-upstream-to=origin/main"]);
    t.f.git(&["update-ref", "-d", "refs/remotes/origin/pushed"]);
    let sent = state.status.head.as_ref().unwrap().oid().unwrap().full();
    let object = format!(".git/objects/{}/{}", &sent[..2], &sent[2..]);
    fs::remove_file(t.f.root.join(object)).unwrap();
    let amend = async || {
        t.f.write("file", "amended\n");
        t.f.git(&["add", "."]);
        Action::Amend {
            reviewed: staged(&t.git, &t.repo).await,
            message: "Amended".into(),
        }
    };
    let error = t.execute(amend().await).await.unwrap_err().to_string();
    assert!(error.contains("removed the pushed object"), "{error}");
    assert_eq!(t.f.git(&["rev-parse", "HEAD"]), old);
    // This commit is newer than the push, so the push cannot contain it.
    let later = "2099-01-01T00:00:00Z";
    let commit =
        t.f.command()
            .args(["commit", "-am", "After the push"])
            .env("GIT_AUTHOR_DATE", later)
            .env("GIT_COMMITTER_DATE", later)
            .output()
            .unwrap();
    assert!(commit.status.success());
    t.f.write("file", "again\n");
    let action = amend().await;
    // Amending an identical tree is fine. Only publication is under test.
    assert!(t.execute(action).await.unwrap().verified);
}

#[tokio::test]
async fn stale_tracking_branch_is_named_and_deleted_only_when_the_server_agrees() {
    use arbor_app::operations::{ReferenceEdit, StaleTracking, TrackingProblem, Transfer};
    let t = Test::new(Fixture::new("sha1"));
    t.f.write("file", "base\n");
    t.f.git(&["add", "."]);
    t.f.git(&["commit", "-m", "Base"]);
    let server = t.f.home().join("server.git");
    let url = server.to_str().unwrap();
    let remote = |args: &[&str]| t.f.git(&[&["--git-dir", url], args].concat());
    t.f.git(&["init", "--bare", "-b", "main", url]);
    t.f.git(&["remote", "add", "origin", url]);
    t.f.git(&["push", "-u", "origin", "main", "main:topic"]);
    let c = Cancellation::default();
    let state = t.snapshot().await;
    let untrack = |branch: &str, tip: &arbor_domain::Oid| {
        Action::Reference(ReferenceEdit::Untrack {
            remote: "origin".into(),
            branch: branch.into(),
            tip: tip.clone(),
        })
    };
    let base = tip(&state, "refs/remotes/origin/topic");
    let error = t.execute(untrack("topic", &base)).await.unwrap_err();
    assert!(error.to_string().contains("still has this branch"));
    remote(&["update-ref", "-d", "refs/heads/topic"]);
    remote(&["update-ref", "refs/heads/topic/sub", base.full()]);
    remote(&["update-ref", "refs/heads/unrelated", base.full()]);
    let fetch = async || {
        let s = t.snapshot().await;
        let plan = t.git.prepare(&s, Transfer::Fetch, "origin", &c).await;
        t.execute(Action::Transfer(plan.unwrap())).await
    };
    let error = fetch().await.unwrap_err();
    let stale = error.downcast_ref::<StaleTracking>().unwrap();
    assert_eq!((stale.branch.as_str(), &stale.tip), ("topic", &base));
    assert_eq!(stale.problem, TrackingProblem::StoppedFetch);
    assert!(
        t.execute(untrack("topic", &stale.tip))
            .await
            .unwrap()
            .verified
    );
    let saved =
        t.f.git(&["for-each-ref", "--format=%(objectname)", "refs/arbor"]);
    assert_eq!(saved.trim_ascii(), base.full().as_bytes());
    assert!(fetch().await.unwrap().verified);
    let names = String::from_utf8(t.f.git(&["branch", "-r"])).unwrap();
    assert!(names.contains("origin/topic/sub") && names.contains("origin/unrelated"));
    // Publish reports the same situation instead of suggesting a Fetch that
    // never removes the ref.
    t.f.git(&["switch", "-c", "gone"]);
    t.f.git(&["update-ref", "refs/remotes/origin/gone", "HEAD"]);
    let s = t.snapshot().await;
    let error = t.git.prepare(&s, Transfer::Publish, "origin", &c).await;
    let error = error.unwrap_err();
    let stale = error.downcast_ref::<StaleTracking>().unwrap();
    assert_eq!(stale.problem, TrackingProblem::SameName);
    assert_eq!(stale.branch, "gone");
    t.execute(untrack("gone", &stale.tip)).await.unwrap();
    let s = t.snapshot().await;
    let plan = t.git.prepare(&s, Transfer::Publish, "origin", &c).await;
    t.execute(Action::Transfer(plan.unwrap())).await.unwrap();
}

#[tokio::test]
async fn hook_background_job_neither_delays_the_receipt_nor_is_killed() {
    let t = Test::new(Fixture::mixed("sha1"));
    install_hook(
        &t.f,
        "post-commit",
        "#!/bin/sh\n(sleep 6; echo late; touch \"$HOME/finished\") &\n",
    );
    let action = approve(&t.git, &t.repo).await;
    let start = std::time::Instant::now();
    assert!(t.execute(action).await.unwrap().verified);
    assert!(start.elapsed().as_secs() < 6, "waited for a background job");
    let finished = t.f.home().join("finished");
    assert!(!finished.exists());
    for _ in 0..1500 {
        if finished.exists() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("closing the pipe stopped the background job");
}

#[tokio::test]
async fn unusable_author_dates_keep_history_blame_and_details_readable() {
    use arbor_domain::{RepoPath, history::Trace};
    let t = Test::new(Fixture::new("sha1"));
    t.f.write("file", "line\n");
    t.f.git(&["add", "."]);
    t.f.git(&["commit", "-m", "Base"]);
    let tree = String::from_utf8(t.f.git(&["rev-parse", "HEAD^{tree}"])).unwrap();
    let mut parent = String::from_utf8(t.f.git(&["rev-parse", "HEAD"])).unwrap();
    for author in ["A <a@b> ", "A <a@b> 99999999999999999999 +0000"] {
        let raw = format!(
            "tree {tree}parent {parent}author {author}\ncommitter A <a@b> 1700000000 +0000\n\nOdd date\n"
        );
        t.f.write(".git/raw-commit", raw);
        let path = t.f.root.join(".git/raw-commit");
        parent = String::from_utf8(t.f.git(&[
            "hash-object",
            "--literally",
            "-w",
            "-t",
            "commit",
            path.to_str().unwrap(),
        ]))
        .unwrap();
    }
    t.f.git(&["update-ref", "refs/heads/main", parent.trim()]);
    let c = Cancellation::default();
    let s = t.snapshot().await;
    let head = s.status.head.as_ref().unwrap().oid().unwrap().clone();
    let page = t
        .git
        .history(&t.repo, std::slice::from_ref(&head), 0, &c)
        .await
        .unwrap();
    assert_eq!(page.len(), 3);
    assert_eq!(page[1].authored, "Invalid date");
    for blame in [false, true] {
        let request = Trace {
            id: head.clone(),
            path: RepoPath::new(b"file").unwrap(),
            blame,
            offset: 0,
        };
        assert_eq!(
            t.git.trace(&t.repo, request, &c).await.unwrap().rows.len(),
            1
        );
    }
}

#[tokio::test]
async fn diff_preferences_cannot_drop_headers_or_blank_context() {
    let t = Test::new(Fixture::new("sha1"));
    let child = Fixture::new("sha1");
    child.write("inner", "one\n");
    child.git(&["add", "."]);
    child.git(&["commit", "-m", "Inner"]);
    let source = child.root.to_str().unwrap();
    t.f.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        source,
        "sub",
    ]);
    t.f.write("file", "one\n\nthree\n");
    t.f.git(&["add", "."]);
    t.f.git(&["commit", "-m", "Base"]);
    t.f.git(&[
        "-C",
        "sub",
        "-c",
        "user.name=T",
        "-c",
        "user.email=t@example.invalid",
        "commit",
        "--allow-empty",
        "-m",
        "Next",
    ]);
    t.f.write("file", "one\n\nfour\n");
    t.f.git(&["add", "."]);
    let expected = staged(&t.git, &t.repo).await;
    assert!(expected.limitation.is_none(), "{:?}", expected.limitation);
    assert!(expected.text().contains("diff --git a/sub b/sub"));
    t.f.git(&["config", "diff.suppressBlankEmpty", "true"]);
    for value in ["log", "diff"] {
        t.f.git(&["config", "diff.submodule", value]);
        assert_eq!(staged(&t.git, &t.repo).await, expected);
        let patch = t.patch("file", Side::Staged).await;
        assert!(patch.limitation.is_none() && patch.hunks.len() == 1);
    }
}

#[tokio::test]
async fn review_shows_ordinary_files_next_to_a_legacy_encoding() {
    let t = Test::new(Fixture::mixed("sha1"));
    t.f.write("legacy.txt", b"caf\xe9\n");
    t.f.git(&["add", "legacy.txt"]);
    let review = staged(&t.git, &t.repo).await;
    let text = review.text();
    assert!(text.contains("+test capped_delay") && text.contains("legacy.txt"));
    assert!(text.contains("Not shown · Not UTF-8 text"));
    assert!(review.limitation.is_some());
    // The unseen file still needs an explicit look at the review.
    let blind = Action::CommitIndex {
        message: "Blind".into(),
    };
    let error = t.execute(blind).await.unwrap_err().to_string();
    assert!(error.contains("Review Staged"), "{error}");
    let action = approve(&t.git, &t.repo).await;
    assert!(t.execute(action).await.unwrap().verified);
    let s = t.snapshot().await;
    let target = s.status.head.as_ref().unwrap().oid().unwrap().clone();
    let parent = Some(tip(&s, "refs/heads/main"));
    let comparison = Comparison::Commit { target, parent };
    let c = Cancellation::default();
    let shown = t.git.patch(&t.repo, comparison, &c).await.unwrap();
    assert!(shown.text().contains("+test capped_delay"));
}

fn conflict_in(attributes: &str, base: &str, ours: &str, theirs: &str) -> Fixture {
    let f = Fixture::new("sha1");
    f.write(".gitattributes", attributes);
    f.write("file", base);
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "Base"]);
    f.git(&["switch", "-c", "topic"]);
    f.write("file", theirs);
    f.git(&["commit", "-am", "Theirs"]);
    f.git(&["switch", "main"]);
    f.write("file", ours);
    f.git(&["commit", "-am", "Ours"]);
    let merge = f.command().args(["merge", "topic"]).output().unwrap();
    assert_eq!(merge.status.code(), Some(1));
    f
}

async fn conflict_of(t: &Test) -> (Arc<Snapshot>, arbor_domain::Change) {
    let s = t.snapshot().await;
    let found = s.status.changes.iter().find(|c| c.side == Side::Conflict);
    let change = found.unwrap().clone();
    (s, change)
}

#[tokio::test]
async fn line_ending_rules_allow_saving_and_stage_what_git_would() {
    use arbor_domain::conflict::WholeChoice;
    let c = Cancellation::default();
    for (attributes, autocrlf) in [("* text=auto\n", None), ("", Some("input"))] {
        for whole in [false, true] {
            let f = conflict_in(attributes, "a\nb\nc\n", "a\nours\nc\n", "a\ntheirs\nc\n");
            if let Some(value) = autocrlf {
                f.git(&["config", "core.autocrlf", value]);
            }
            let t = Test::new(f);
            let (s, change) = conflict_of(&t).await;
            let action = if whole {
                // Another editor saved Windows line endings.
                t.f.write("file", "a\r\nmerged\r\nc\r\n");
                let (s, change) = conflict_of(&t).await;
                let file = t.git.whole_conflict(&s, &change, &c).await.unwrap();
                Action::ResolveFile(Arc::new(file), WholeChoice::WorkingFile)
            } else {
                let data = t.git.conflict(&s, &change, &c).await.unwrap();
                // An unrelated file appears after the editor loaded.
                t.f.write("build.log", "output\n");
                Action::Resolve(Arc::new(data), "a\nmerged\nc\n".into())
            };
            let receipt = if whole {
                t.execute(action).await
            } else {
                t.git.execute(Plan::new(s, action), t.db.clone()).await
            };
            assert!(receipt.unwrap().verified);
            assert_eq!(t.f.git(&["show", ":file"]), b"a\nmerged\nc\n");
            assert!(t.f.git(&["ls-files", "-u"]).is_empty());
        }
    }
    // A filter could run a program or change anything. Say so up front.
    let f = conflict_in("file filter=custom\n", "a\n", "b\n", "c\n");
    let t = Test::new(f);
    let (s, change) = conflict_of(&t).await;
    let error = t.git.whole_conflict(&s, &change, &c).await.unwrap_err();
    assert!(error.to_string().contains("Git filter"), "{error}");
}

#[tokio::test]
async fn region_editing_handles_banners_and_open_endings_and_explains_refusals() {
    let c = Cancellation::default();
    let banner = "=".repeat(40);
    let side = |body: &str| format!("{banner}\nArbor-left\n{body}");
    let t = Test::new(conflict_in("", &side("x"), &side("ours"), &side("theirs")));
    let (s, change) = conflict_of(&t).await;
    let data = t.git.conflict(&s, &change, &c).await.unwrap();
    assert_eq!(data.proposal.regions.len(), 1);
    let both = data.proposal.render(&["ours\ntheirs\n".into()]).unwrap();
    assert_eq!(both, side("ours\ntheirs"));
    t.execute(Action::Resolve(Arc::new(data), both.clone()))
        .await
        .unwrap();
    assert_eq!(t.f.git(&["show", ":file"]), both.as_bytes());
    for (base, ours, theirs, reason) in [
        ("x\n", "ours", "theirs\n", "Only one version ends"),
        ("x\r\n", "ours\r\n", "theirs\r\n", "carriage returns"),
    ] {
        let t = Test::new(conflict_in("", base, ours, theirs));
        let (s, change) = conflict_of(&t).await;
        let error = t.git.conflict(&s, &change, &c).await.unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
        use arbor_app::{Answer, GitRead, Query};
        let answer = t.git.read(Query::Conflict(s, change), c.clone()).await;
        let Answer::WholeConflict(_, _, shown) = answer.unwrap() else {
            panic!("expected whole-file choices")
        };
        assert!(shown.contains(reason));
    }
}

#[tokio::test]
async fn resolving_keeps_crlf_exactly_when_git_add_would() {
    use arbor_domain::conflict::WholeChoice;
    let c = Cancellation::default();
    for (attributes, autocrlf) in [
        ("", Some("input")),
        ("", Some("true")),
        ("* text=auto\n", None),
        ("* text\n", None),
    ] {
        for choice in [WholeChoice::WorkingFile, WholeChoice::Right] {
            let side = |body: &str| format!("a\r\n{body}\r\nc\r\n");
            let f = conflict_in("", &side("b"), &side("ours"), &side("theirs"));
            if !attributes.is_empty() {
                f.write(".git/info/attributes", attributes);
            }
            if let Some(value) = autocrlf {
                f.git(&["config", "core.autocrlf", value]);
            }
            f.write("file", side("merged"));
            // An ignored name is still the tracked, conflicted file.
            f.write(".git/info/exclude", "file\n");
            let t = Test::new(f);
            let (s, change) = conflict_of(&t).await;
            let file = t.git.whole_conflict(&s, &change, &c).await.unwrap();
            let action = Action::ResolveFile(Arc::new(file), choice);
            assert!(t.execute(action).await.unwrap().verified);
            let stored = t.f.git(&["show", ":file"]);
            t.f.git(&["update-index", "--unresolve", "file"]);
            t.f.git(&["add", "-f", "file"]);
            assert_eq!(stored, t.f.git(&["show", ":file"]));
            // Only an explicit text rule normalizes a file stored with CRLF.
            assert_eq!(stored.contains(&b'\r'), attributes != "* text\n");
        }
    }
}

#[tokio::test]
async fn abort_restores_a_file_that_became_a_folder_unless_the_folder_has_other_files() {
    for renamed in [true, false] {
        let t = Test::new(Fixture::new("sha1"));
        let tracked = "a tracked line\n".repeat(20);
        t.f.write("tool", &tracked);
        t.f.write("other", "base\n");
        t.f.write(".gitignore", "*.log\n");
        t.f.git(&["add", "."]);
        t.f.git(&["commit", "-m", "Base"]);
        t.f.git(&["switch", "-c", "topic"]);
        t.f.git(&["rm", "tool"]);
        let body = if renamed { &tracked } else { "unrelated\n" };
        t.f.write("tool/cafe\u{301}/main", body);
        t.f.write("other", "topic\n");
        t.f.git(&["add", "."]);
        t.f.git(&["commit", "-m", "Folder"]);
        t.f.git(&["switch", "main"]);
        t.f.write("other", "main\n");
        t.f.git(&["commit", "-am", "Main"]);
        let merge = t.f.command().args(["merge", "topic"]).output().unwrap();
        assert!(!merge.status.success());
        t.f.write("tool/cache.log", "private\n");
        let abort = || Action::Integrate(Integration::Abort);
        let error = t.execute(abort()).await.unwrap_err();
        let stop = error
            .downcast_ref::<arbor_app::operations::CheckoutObstruction>()
            .unwrap();
        assert_eq!(stop.paths[0].bytes(), b"tool/cache.log");
        assert_eq!(t.snapshot().await.operation, Operation::Merge);
        fs::remove_file(t.f.root.join("tool/cache.log")).unwrap();
        assert!(t.execute(abort()).await.unwrap().verified);
        assert_eq!(fs::read(t.f.root.join("tool")).unwrap(), tracked.as_bytes());
    }
}

#[tokio::test]
async fn continue_commits_the_approved_message_for_merge_pick_and_revert() {
    let c = Cancellation::default();
    let body = "Approved\n\n## Notes\n#12 tracks this  \nlast line";
    for (verb, cleanup) in [
        ("merge", None),
        ("cherry-pick", Some("strip")),
        ("revert", Some("scissors")),
    ] {
        let t = Test::new(Fixture::new("sha1"));
        t.f.write("file", "base\n");
        t.f.git(&["add", "."]);
        t.f.git(&["commit", "-m", "Base"]);
        t.f.git(&["switch", "-c", "topic"]);
        t.f.write("file", "topic\n");
        let author = "Other Person <other@example.invalid>";
        t.f.git(&[
            "commit",
            "--cleanup=verbatim",
            "-am",
            body,
            "--author",
            author,
        ]);
        if verb == "revert" {
            t.f.write("file", "later\n");
            t.f.git(&["commit", "-am", "Later"]);
        } else {
            t.f.git(&["switch", "main"]);
            t.f.write("file", "main\n");
            t.f.git(&["commit", "-am", "Main"]);
        }
        if let Some(value) = cleanup {
            t.f.git(&["config", "commit.cleanup", value]);
        }
        let args = match verb {
            "merge" => vec!["merge", "-m", body, "topic"],
            "revert" => vec!["revert", "--no-edit", "HEAD~1"],
            _ => vec![verb, "topic"],
        };
        assert!(!t.f.command().args(args).output().unwrap().status.success());
        let (s, change) = conflict_of(&t).await;
        let data = Arc::new(t.git.conflict(&s, &change, &c).await.unwrap());
        t.execute(Action::Resolve(data, "resolved\n".into()))
            .await
            .unwrap();
        let shown = t.snapshot().await.prepared_message.clone().unwrap();
        assert!(shown.contains("Conflicts:"));
        let receipt = t.execute(Action::Integrate(Integration::Continue)).await;
        assert!(receipt.unwrap().verified, "{verb}");
        let message = String::from_utf8(t.f.git(&["log", "-1", "--format=%B"])).unwrap();
        assert_eq!(
            message.trim_end(),
            arbor_app::message::prepared_text(&shown).trim_end()
        );
        assert!(!message.contains("Conflicts:"));
        if verb != "revert" {
            assert_eq!(message.trim_end(), body);
        }
        let name = t.f.git(&["log", "-1", "--format=%an"]);
        assert_eq!(name.starts_with(b"Other"), verb == "cherry-pick");
        assert_eq!(t.snapshot().await.operation, Operation::Idle);
    }
}

#[tokio::test]
async fn publish_stops_first_when_a_tracking_branch_shares_part_of_the_name() {
    use arbor_app::operations::{StaleTracking, TrackingProblem, Transfer};
    let t = Test::new(Fixture::mixed("sha1"));
    let server = t.f.home().join("server.git");
    let url = server.to_str().unwrap();
    t.f.git(&["init", "--bare", url]);
    t.f.git(&["remote", "add", "origin", url]);
    let c = Cancellation::default();
    for (tracked, target) in [("topic", "topic/sub"), ("topic/sub", "topic")] {
        let name = format!("refs/remotes/origin/{tracked}");
        t.f.git(&["update-ref", &name, "HEAD"]);
        // A shared prefix alone is an ordinary, different branch.
        t.f.git(&["update-ref", "refs/remotes/origin/topical", "HEAD"]);
        let s = t.snapshot().await;
        let plan = t
            .git
            .prepare_target(&s, Transfer::Publish, "origin", Some(target), &c)
            .await;
        let error = plan.unwrap_err();
        let stale = error.downcast_ref::<StaleTracking>().unwrap();
        assert_eq!(stale.branch, tracked);
        assert_eq!(stale.problem, TrackingProblem::Overlaps(target.into()));
        t.f.git(&["update-ref", "-d", &name]);
    }
    let s = t.snapshot().await;
    t.git
        .prepare_target(&s, Transfer::Publish, "origin", Some("topic"), &c)
        .await
        .unwrap();
}

#[tokio::test]
async fn unknown_untracked_files_still_allow_resolving_and_finishing_a_merge() {
    let c = Cancellation::default();
    let f = conflict_in("", "a\n", "ours\n", "theirs\n");
    // Fail the listing the way an oversized one does, without the wait.
    let shim = f.git_script(
        r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
case " $* " in
    *" --untracked-files=all "*)
        yes "? $(printf '%0900d' 0)" | tr '\n' '\000' | head -c 34000000
        exit 0 ;;
esac
exec /usr/bin/git "$@"
"#,
    );
    let mut t = Test::new(f);
    t.git = Runner::new(shim, t.f.home().to_owned()).unwrap();
    let (s, change) = conflict_of(&t).await;
    assert!(s.status.untracked_unknown && !s.skip_allowed());
    let error = t.execute(Action::Integrate(Integration::Abort)).await;
    assert!(error.unwrap_err().to_string().contains("untracked files"));
    let data = Arc::new(t.git.conflict(&s, &change, &c).await.unwrap());
    t.execute(Action::Resolve(data, "both\n".into()))
        .await
        .unwrap();
    let finish = Action::Integrate(Integration::Continue);
    assert!(t.execute(finish).await.unwrap().verified);
    assert_eq!(t.f.git(&["show", "HEAD:file"]), b"both\n");
}

/// Fails after the checkout itself is complete, like a broken setup script.
fn failing_checkout_hook(f: &Fixture) {
    let hook = f.root.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\necho made > from-hook\nexit 3\n").unwrap();
    fs::set_permissions(hook, fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn a_failing_checkout_hook_does_not_hide_a_finished_switch() {
    use arbor_app::operations::TreeAction;
    let t = Test::new(Fixture::new("sha1"));
    t.f.write("file", "base\n");
    t.f.write(".gitignore", "/from-hook\n");
    t.f.git(&["add", "."]);
    t.f.git(&["commit", "-m", "Base"]);
    t.f.git(&["branch", "other"]);
    let tip = commit_id(&t, "HEAD");
    t.f.git(&["update-ref", "refs/remotes/origin/remote", tip.full()]);
    t.f.git(&["config", "remote.origin.url", "/nowhere"]);
    t.f.git(&[
        "config",
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    ]);
    failing_checkout_hook(&t.f);
    let tree = t.f.home().canonicalize().unwrap().join("tree");
    for action in [
        Action::Switch {
            branch: "other".into(),
            tip: tip.clone(),
        },
        Action::Branch {
            name: "fresh".into(),
            start: None,
            switch: true,
        },
        Action::Track {
            local: "remote".into(),
            upstream: "origin/remote".into(),
            tip: tip.clone(),
            checkout: true,
        },
        Action::Tree(TreeAction::Create(tree.clone(), "wt".into(), tip.clone())),
    ] {
        let receipt = t.execute(action).await.unwrap();
        assert!(receipt.verified, "{}", receipt.summary);
        assert!(receipt.summary.contains("post-checkout hook reported"));
    }
    assert!(tree.join("file").is_file());
    // Files that differ from the branch are never reported as a success.
    let hook = t.f.root.join(".git/hooks/post-checkout");
    fs::write(&hook, "#!/bin/sh\necho changed > file\nexit 1\n").unwrap();
    let switch = Action::Switch {
        branch: "other".into(),
        tip,
    };
    let error = t.execute(switch).await.unwrap_err().to_string();
    assert!(error.contains("some files differ"), "{error}");
}

#[tokio::test]
async fn real_merges_use_the_same_algorithm_as_their_forecast() {
    let c = Cancellation::default();
    let lines = |text: &str| text.chars().map(|c| format!("{c}\n")).collect::<String>();
    for kind in ["merge", "pick", "stash"] {
        let t = Test::new(Fixture::new("sha1"));
        t.f.write("file", lines("aaaba"));
        t.f.git(&["add", "."]);
        t.f.git(&["commit", "-m", "Base"]);
        t.f.git(&["switch", "-c", "topic"]);
        t.f.write("file", lines("}aaaabba"));
        if kind == "stash" {
            t.f.git(&["stash"]);
        } else {
            t.f.git(&["commit", "-am", "Topic"]);
        }
        t.f.git(&["switch", "main"]);
        t.f.write("file", lines("aa{ba"));
        t.f.git(&["commit", "-am", "Main"]);
        t.f.git(&["config", "diff.algorithm", "myers"]);
        let s = t.snapshot().await;
        let action = match kind {
            "stash" => {
                let item = t.git.stashes(&t.repo, &c).await.unwrap().remove(0);
                let review = t.git.stash_apply_review(&s, &item, &c).await.unwrap();
                assert!(review.conflicts.is_empty());
                Action::Stash(arbor_app::operations::StashAction::Apply(
                    Arc::new(review),
                    false,
                ))
            }
            "merge" => {
                let topic = commit_id(&t, "topic");
                let review = t.git.merge_review(&s, &topic, "Merge", &c).await.unwrap();
                assert!(review.forecast.conflicts.is_empty());
                Action::Integrate(Integration::Merge(Arc::new(review)))
            }
            _ => {
                let topic = commit_id(&t, "topic");
                let kind = arbor_app::operations::ChangeKind::Pick;
                let review = t.git.change_review(&s, kind, &topic, &c).await.unwrap();
                assert!(review.forecast.conflicts.is_empty());
                Action::Integrate(Integration::Apply(Arc::new(review)))
            }
        };
        let receipt = t.execute(action).await.unwrap();
        assert!(receipt.verified && !receipt.paused, "{kind}");
        assert_eq!(t.snapshot().await.operation, Operation::Idle);
    }
}

#[tokio::test]
async fn messages_keep_their_text_and_encoding_despite_git_preferences() {
    let c = Cancellation::default();
    let text = "Résumé 文字\n\n# Heading\n#12 stays";
    for (cleanup, encoding) in [("strip", "ISO-8859-1"), ("scissors", "SHIFT-JIS")] {
        let t = Test::new(Fixture::new("sha1"));
        t.f.write("file", "base\n");
        t.f.git(&["add", "."]);
        t.f.git(&["config", "commit.cleanup", cleanup]);
        t.f.git(&["config", "i18n.commitEncoding", encoding]);
        let check = |t: &Test, what: &str| {
            let raw = t.f.git(&["cat-file", "commit", "HEAD"]);
            let raw = String::from_utf8(raw).expect("UTF-8 message");
            let (head, body) = raw.split_once("\n\n").unwrap();
            assert!(!head.contains("encoding"), "{what}: {head}");
            assert_eq!(body.trim_end(), text, "{what} with {cleanup}");
        };
        let reviewed = staged(&t.git, &t.repo).await;
        let message = text.to_owned();
        t.execute(Action::Commit { message, reviewed })
            .await
            .unwrap();
        check(&t, "commit");
        t.f.git(&["switch", "-c", "topic"]);
        t.f.write("other", "topic\n");
        t.f.git(&["add", "."]);
        let message = text.to_owned();
        let reviewed = staged(&t.git, &t.repo).await;
        t.execute(Action::Commit { message, reviewed })
            .await
            .unwrap();
        t.f.git(&["switch", "main"]);
        t.f.git(&["commit", "--allow-empty", "-m", "Main"]);
        let topic = commit_id(&t, "topic");
        let s = t.snapshot().await;
        let kind = arbor_app::operations::ChangeKind::Pick;
        let review = t.git.change_review(&s, kind, &topic, &c).await.unwrap();
        t.execute(Action::Integrate(Integration::Apply(Arc::new(review))))
            .await
            .unwrap();
        check(&t, "pick");
        t.f.git(&["reset", "--hard", "HEAD^"]);
        let s = t.snapshot().await;
        let review = t.git.merge_review(&s, &topic, text, &c).await.unwrap();
        t.execute(Action::Integrate(Integration::Merge(Arc::new(review))))
            .await
            .unwrap();
        check(&t, "merge");
    }
}

#[tokio::test]
async fn hooks_read_files_as_utf8_and_have_no_terminal() {
    let t = Test::new(Fixture::mixed("sha1"));
    let hook = t.f.root.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        "#!/bin/sh\nlocale charmap > \"$HOME/charmap\"\nif (: < /dev/tty) 2>/dev/null; then echo tty > \"$HOME/tty\"; fi\n",
    )
    .unwrap();
    fs::set_permissions(hook, fs::Permissions::from_mode(0o755)).unwrap();
    let message = "Check the hook".to_owned();
    let reviewed = staged(&t.git, &t.repo).await;
    t.execute(Action::Commit { message, reviewed })
        .await
        .unwrap();
    let charmap = fs::read_to_string(t.f.home().join("charmap")).unwrap();
    assert_eq!(charmap.trim(), "UTF-8");
    assert!(!t.f.home().join("tty").exists());
}

#[tokio::test]
async fn renaming_a_remote_stops_when_old_tracking_branches_use_the_new_name() {
    use arbor_app::operations::ReferenceEdit;
    let c = Cancellation::default();
    let t = Test::new(Fixture::mixed("sha1"));
    t.f.git(&["remote", "add", "origin", "/nowhere"]);
    t.f.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    t.f.git(&["update-ref", "refs/remotes/upstream/main", "HEAD"]);
    let remote = t.git.remote_list(&t.repo, &c).await.unwrap().0.remove(0);
    let rename =
        |name: &str| Action::Reference(ReferenceEdit::RemoteRename(remote.clone(), name.into()));
    let error = t.execute(rename("upstream")).await.unwrap_err().to_string();
    assert!(error.contains("upstream/main"), "{error}");
    assert_eq!(t.f.git(&["remote"]), b"origin\n");
    assert!(t.execute(rename("other")).await.unwrap().verified);
}

#[tokio::test]
async fn removing_a_remote_protects_every_tracking_branch_in_one_step() {
    use arbor_app::operations::ReferenceEdit;
    let c = Cancellation::default();
    let mut t = Test::new(Fixture::mixed("sha1"));
    t.f.git(&[
        "remote",
        "add",
        "origin",
        "https://example.invalid/repo.git",
    ]);
    for i in 0..40 {
        t.f.git(&["update-ref", &format!("refs/remotes/origin/b{i}"), "HEAD"]);
    }
    let shim = t.f.git_script(
        r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
case " $* " in *" update-ref "*) echo x >> "$HOME/updates" ;; esac
exec /usr/bin/git "$@"
"#,
    );
    t.git = Runner::new(shim, t.f.home().to_owned()).unwrap();
    let remote = t.git.remote_list(&t.repo, &c).await.unwrap().0.remove(0);
    let remove = Action::Reference(ReferenceEdit::RemoteRemove(remote));
    assert!(t.execute(remove).await.unwrap().verified);
    assert_eq!(fs::read(t.f.home().join("updates")).unwrap(), b"x\n");
    assert_eq!(t.db.archives(&t.repo).unwrap().len(), 40);
    let kept = t.f.git(&["for-each-ref", "refs/arbor/recovery"]);
    assert_eq!(kept.split(|b| *b == b'\n').count(), 41);
}

#[tokio::test]
async fn discard_runs_no_hook_and_keeps_the_access_list() {
    let t = Test::new(Fixture::mixed("sha1"));
    failing_checkout_hook(&t.f);
    let file = t.f.root.join("src/http/retry.rs");
    let access = |path: &std::path::Path| {
        let out = std::process::Command::new("/bin/ls")
            .arg("-le")
            .arg(path)
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        text.lines().skip(1).map(str::to_owned).collect::<Vec<_>>()
    };
    if cfg!(target_os = "macos") {
        let status = std::process::Command::new("/bin/chmod")
            .args(["+a", "everyone deny execute"])
            .arg(&file)
            .status();
        assert!(status.unwrap().success());
        assert_eq!(access(&file).len(), 1);
    }
    let before = if cfg!(target_os = "macos") {
        access(&file)
    } else {
        vec![]
    };
    let index = fs::read(t.f.root.join(".git/index")).unwrap();
    let patch = t.patch("src/http/retry.rs", Side::Unstaged).await;
    let bytes = t.f.git(&["show", ":src/http/retry.rs"]);
    assert!(t.execute(Action::Discard(patch)).await.unwrap().verified);
    assert_eq!(fs::read(&file).unwrap(), bytes);
    assert_eq!(fs::read(t.f.root.join(".git/index")).unwrap(), index);
    assert!(!t.f.root.join("from-hook").exists());
    if cfg!(target_os = "macos") {
        assert_eq!(access(&file), before);
    }
}

#[tokio::test]
async fn an_untracked_file_named_dash_and_blame_of_an_empty_file_can_be_read() {
    use arbor_domain::history::Trace;
    let c = Cancellation::default();
    let t = Test::new(Fixture::new("sha1"));
    t.f.write("empty", "");
    t.f.git(&["add", "."]);
    t.f.git(&["commit", "-m", "Base"]);
    t.f.write("-", "content\n");
    let s = t.snapshot().await;
    let change = s.status.changes[0].clone();
    let patch = t.git.patch(&t.repo, Comparison::Change(change), &c).await;
    let patch = patch.unwrap();
    assert!(patch.limitation.is_none());
    assert_eq!(patch.added, 1);
    let request = |path: &str| Trace {
        id: commit_id(&t, "HEAD"),
        path: arbor_domain::RepoPath::new(path.as_bytes()).unwrap(),
        blame: true,
        offset: 0,
    };
    let page = t.git.trace(&t.repo, request("empty"), &c).await.unwrap();
    assert!(page.rows.is_empty() && !page.more);
    assert!(t.git.trace(&t.repo, request("missing"), &c).await.is_err());
}

#[tokio::test]
async fn an_unreadable_reflog_is_not_shown_as_empty() {
    use arbor_app::{Answer, GitRead, Query};
    let mut t = Test::new(Fixture::mixed("sha1"));
    async fn ask(t: &Test, s: Arc<arbor_domain::Snapshot>) -> anyhow::Result<Answer> {
        let query = Query::Activity(s, false);
        t.git.read(query, Cancellation::default()).await
    }
    let s = t.snapshot().await;
    let Answer::Activity(log) = ask(&t, s.clone()).await.unwrap() else {
        panic!()
    };
    assert!(!log.reflog.is_empty() && !log.reflog_missing);
    let shim = t.f.git_script(
        r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
case " $* " in *" reflog "*) exit 128 ;; esac
exec /usr/bin/git "$@"
"#,
    );
    t.git = Runner::new(shim, t.f.home().to_owned()).unwrap();
    let Answer::Activity(log) = ask(&t, s).await.unwrap() else {
        panic!()
    };
    assert!(log.reflog.is_empty() && log.reflog_missing);
    let t = Test::new(Fixture::new("sha1"));
    let s = t.snapshot().await;
    let Answer::Activity(log) = ask(&t, s).await.unwrap() else {
        panic!()
    };
    assert!(log.reflog.is_empty() && !log.reflog_missing);
}

fn plain(files: &[(&str, &str)]) -> Fixture {
    let f = Fixture::new("sha1");
    for (name, body) in files {
        f.write(name, body);
    }
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "Base"]);
    f
}

async fn finish_text(t: &Test, text: &str) -> anyhow::Result<Receipt> {
    let c = Cancellation::default();
    let (s, change) = conflict_of(t).await;
    let data = Arc::new(t.git.conflict(&s, &change, &c).await.unwrap());
    t.execute(Action::Resolve(data, text.into())).await.unwrap();
    t.execute(Action::Integrate(Integration::Continue)).await
}

/// git merge v1.0 writes the tag object into MERGE_HEAD.
#[tokio::test]
async fn continue_a_merge_of_an_annotated_tag() {
    let f = plain(&[("file", "base\n")]);
    f.git(&["switch", "-c", "topic"]);
    f.write("file", "topic\n");
    f.git(&["commit", "-am", "Topic"]);
    f.git(&["tag", "-a", "v1.0", "-m", "Release"]);
    f.git(&["switch", "main"]);
    f.write("file", "main\n");
    f.git(&["commit", "-am", "Main"]);
    let merge = f.command().args(["merge", "v1.0"]).output().unwrap();
    assert_eq!(merge.status.code(), Some(1));
    let t = Test::new(f);
    let receipt = finish_text(&t, "both\n").await;
    assert!(receipt.unwrap().verified);
}

/// The reverse of a file that became a folder.
#[tokio::test]
async fn abort_a_merge_which_turned_a_folder_into_a_file() {
    let f = plain(&[("tool/main", "tracked\n"), ("other", "base\n")]);
    f.git(&["switch", "-c", "topic"]);
    f.git(&["rm", "-r", "tool"]);
    f.write("tool", "now a file\n");
    f.write("other", "topic\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "File"]);
    f.git(&["switch", "main"]);
    f.write("other", "main\n");
    f.git(&["commit", "-am", "Main"]);
    let merge = f.command().args(["merge", "topic"]).output().unwrap();
    assert_eq!(merge.status.code(), Some(1));
    let t = Test::new(f);
    let result = t.execute(Action::Integrate(Integration::Abort)).await;
    assert!(result.unwrap().verified);
}

fn legacy_commit(f: &Fixture, file: &str, body: &str) {
    f.write(file, body);
    f.git(&["add", "."]);
    let msg = f.home().join("legacy-message");
    fs::write(&msg, b"caf\xe9 change\n").unwrap();
    use std::os::unix::ffi::OsStrExt;
    let out = f
        .command()
        .args(["-c", "i18n.commitEncoding=ISO-8859-1", "commit", "-F"])
        .arg(&msg)
        .env(
            "GIT_AUTHOR_NAME",
            std::ffi::OsStr::from_bytes(b"Jos\xe9 Exemplo"),
        )
        .env("GIT_AUTHOR_EMAIL", "jose@example.invalid")
        .output()
        .unwrap();
    assert!(out.status.success());
}

#[tokio::test]
async fn pick_a_commit_with_a_legacy_author_name() {
    let f = plain(&[("file", "base\n")]);
    f.git(&["switch", "-c", "topic"]);
    legacy_commit(&f, "new", "topic\n");
    let id = String::from_utf8(f.git(&["rev-parse", "HEAD"])).unwrap();
    f.git(&["switch", "main"]);
    f.write("other", "main\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "Main"]);
    let t = Test::new(f);
    let id = arbor_domain::Oid::parse(id.trim().as_bytes()).unwrap();
    let result = t.execute(t.change(ChangeKind::Pick, &id).await).await;
    assert!(result.unwrap().verified);
}

#[tokio::test]
async fn amend_a_commit_with_a_legacy_author_name() {
    let f = plain(&[("file", "base\n")]);
    f.git(&["switch", "-c", "topic"]);
    legacy_commit(&f, "new", "topic\n");
    let t = Test::new(f);
    let result = t
        .execute(Action::Amend {
            reviewed: staged(&t.git, &t.repo).await,
            message: "edited".into(),
        })
        .await;
    assert!(result.unwrap().verified);
}

fn reftable(f: Fixture) -> Fixture {
    // Older versions convert only a repository without reflogs.
    fs::remove_dir_all(f.root.join(".git/logs")).unwrap();
    f.git(&["refs", "migrate", "--ref-format=reftable"]);
    f
}

#[tokio::test]
async fn reftable_pick_conflict_is_recognized() {
    let f = plain(&[("file", "base\n")]);
    f.git(&["switch", "-c", "topic"]);
    f.write("file", "topic\n");
    f.git(&[
        "commit",
        "-am",
        "Topic",
        "--author=Casey Park <casey@example.invalid>",
    ]);
    let id = String::from_utf8(f.git(&["rev-parse", "HEAD"])).unwrap();
    f.git(&["switch", "main"]);
    f.write("file", "main\n");
    f.git(&["commit", "-am", "Main"]);
    let t = Test::new(reftable(f));
    let id = arbor_domain::Oid::parse(id.trim().as_bytes()).unwrap();
    let paused = t.execute(t.change(ChangeKind::Pick, &id).await).await;
    assert!(paused.unwrap().paused);
    assert_eq!(t.snapshot().await.operation, Operation::CherryPick);
    let finished = finish_text(&t, "both\n").await.unwrap();
    assert!(finished.verified);
    assert_eq!(t.snapshot().await.operation, Operation::Idle);
}

#[tokio::test]
async fn resolution_ignores_modes_git_ignores() {
    use arbor_domain::conflict::WholeChoice;
    let c = Cancellation::default();
    let f = conflict_in("", "base\n", "ours\n", "theirs\n");
    f.git(&["config", "core.fileMode", "false"]);
    // Every file on an exFAT or SMB volume looks like this.
    fs::set_permissions(f.root.join("file"), fs::Permissions::from_mode(0o755)).unwrap();
    f.write("file", "merged\n");
    let t = Test::new(f);
    let (s, change) = conflict_of(&t).await;
    let file = Arc::new(t.git.whole_conflict(&s, &change, &c).await.unwrap());
    t.execute(Action::ResolveFile(file, WholeChoice::WorkingFile))
        .await
        .unwrap();
    let row = t.f.git(&["ls-files", "--stage", "file"]);
    t.f.git(&["update-index", "--unresolve", "file"]);
    t.f.git(&["add", "file"]);
    assert!(row.starts_with(b"100644 "));
}

#[tokio::test]
async fn switch_that_could_not_write_every_file_is_not_a_success() {
    let f = plain(&[("locked/file", "main\n"), ("top", "main\n")]);
    f.git(&["switch", "-c", "topic"]);
    f.write("locked/file", "topic\n");
    f.write("top", "topic\n");
    f.git(&["commit", "-am", "Topic"]);
    f.git(&["switch", "main"]);
    let t = Test::new(f);
    let dir = t.f.root.join("locked");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    let action = Action::Switch {
        branch: "topic".into(),
        tip: commit_id(&t, "topic"),
    };
    let result = t.execute(action).await;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(result.is_err());
}

#[tokio::test]
async fn merge_message_is_the_approved_text_despite_merge_log() {
    for conflict in [false, true] {
        let f = plain(&[("file", "base\n")]);
        f.git(&["switch", "-c", "topic"]);
        f.write(if conflict { "file" } else { "new" }, "topic\n");
        f.git(&["add", "."]);
        f.git(&["commit", "-m", "Topic work"]);
        f.git(&["switch", "main"]);
        f.write("file", "main\n");
        f.git(&["commit", "-am", "Main"]);
        f.git(&["config", "merge.log", "true"]);
        let t = Test::new(f);
        let id = commit_id(&t, "topic");
        let r = t
            .execute(t.merge(&id, "Approved text").await)
            .await
            .unwrap();
        assert_eq!(r.paused, conflict);
        if conflict {
            finish_text(&t, "both\n").await.unwrap();
        }
        let message = String::from_utf8(t.f.git(&["log", "-1", "--format=%B"])).unwrap();
        assert_eq!(message.trim_end(), "Approved text", "conflict {conflict}");
    }
}

/// Stand in for the message editor in the real binary.
fn planned(f: Fixture) -> Test {
    let helper = f.home().join("editor.sh");
    fs::write(
        &helper,
        r#"#!/bin/sh
case "$1" in
--arbor-sequence)
    sed '1,/^$/d' "$ARBOR_SESSION/plan" > "$2"
    mv "$ARBOR_SESSION/plan" "$ARBOR_SESSION/plan.used" ;;
--arbor-message) sed 1d "$ARBOR_SESSION/continue" > "$2" ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
    let mut t = Test::new(f);
    t.git = Runner::isolated(t.f.home()).unwrap().with_editor(helper);
    t
}

async fn paused_plan(reftable_refs: bool) -> Test {
    let f = Fixture::linear();
    f.git(&["switch", "main"]);
    f.write("retry.rs", "different\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "Conflict"]);
    f.git(&["switch", "demo/plan"]);
    let t = planned(if reftable_refs { reftable(f) } else { f });
    let c = Cancellation::default();
    let s = t.snapshot().await;
    let series = t.git.series(&s, &commit_id(&t, "main"), &c).await.unwrap();
    let r = t.execute(Action::Rebase(series)).await.unwrap();
    assert!(r.paused, "{}", r.summary);
    t
}

#[tokio::test]
async fn reftable_rebase_pause_can_continue() {
    let t = paused_plan(true).await;
    let c = Cancellation::default();
    let (s, change) = conflict_of(&t).await;
    let file = Arc::new(t.git.whole_conflict(&s, &change, &c).await.unwrap());
    t.execute(Action::ResolveFile(
        file,
        arbor_domain::conflict::WholeChoice::Right,
    ))
    .await
    .unwrap();
    let r = t.execute(Action::Integrate(Integration::Continue)).await;
    assert!(r.unwrap().verified);
}

/// The incoming branch brings one more, unrelated path without a conflict.
fn conflict_with_clean_addition(add: impl FnOnce(&Fixture)) -> Test {
    let f = plain(&[("file", "base\n")]);
    f.git(&["switch", "-c", "topic"]);
    f.write("file", "topic\n");
    add(&f);
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "Topic"]);
    f.git(&["switch", "main"]);
    f.write("file", "main\n");
    f.git(&["commit", "-am", "Main"]);
    let merge = f.command().args(["merge", "topic"]).output().unwrap();
    assert_eq!(merge.status.code(), Some(1));
    Test::new(f)
}

#[tokio::test]
async fn abort_when_the_merge_added_a_symlink() {
    let t = conflict_with_clean_addition(|f| {
        std::os::unix::fs::symlink("file", f.root.join("link")).unwrap()
    });
    let r = t.execute(Action::Integrate(Integration::Abort)).await;
    assert!(r.unwrap().verified);
}

#[tokio::test]
async fn abort_when_the_merge_added_a_large_file() {
    let t = conflict_with_clean_addition(|f| f.write("asset", vec![7u8; 33 * 1024 * 1024]));
    let r = t.execute(Action::Integrate(Integration::Abort)).await;
    assert!(r.unwrap().verified);
}

#[tokio::test]
async fn a_signed_tag_has_a_readable_signature() {
    use arbor_app::operations::ReferenceEdit;
    let t = Test::new(plain(&[("file", "base\n")]));
    t.f.configure_ssh_signer();
    t.f.git(&["config", "tag.gpgSign", "true"]);
    let id = commit_id(&t, "HEAD");
    let tag = ReferenceEdit::Tag("v1".into(), id, Some("Release notes".into()));
    assert!(t.execute(Action::Reference(tag)).await.unwrap().verified);
    let check = t.f.command().args(["verify-tag", "v1"]).output().unwrap();
    assert!(check.status.success());
}

#[tokio::test]
async fn a_rebase_step_with_nothing_staged_is_skipped_not_continued() {
    let t = paused_plan(false).await;
    let c = Cancellation::default();
    let (s, change) = conflict_of(&t).await;
    let file = Arc::new(t.git.whole_conflict(&s, &change, &c).await.unwrap());
    t.execute(Action::ResolveFile(
        file,
        arbor_domain::conflict::WholeChoice::Left,
    ))
    .await
    .unwrap();
    assert!(!t.snapshot().await.continue_allowed());
    let error = t.execute(Action::Integrate(Integration::Continue)).await;
    assert!(error.unwrap_err().to_string().contains("Choose Skip"));
    let r = t.execute(Action::Integrate(Integration::Skip)).await;
    assert!(r.unwrap().verified);
}

#[tokio::test]
async fn abort_still_copies_an_edit_that_no_commit_has() {
    let t = conflict_with_clean_addition(|f| f.write("clean", "incoming\n"));
    t.f.write("clean", "edited and staged during the pause\n");
    t.f.git(&["add", "clean"]);
    let r = t.execute(Action::Integrate(Integration::Abort)).await;
    assert!(r.unwrap().verified);
    let saved = t.db.archives(&t.repo).unwrap();
    assert!(
        saved
            .iter()
            .any(|a| a.path.as_ref().is_some_and(|p| p.bytes() == b"clean"))
    );
    // An unedited incoming file is still in history and needs no copy.
    let t = conflict_with_clean_addition(|f| f.write("clean", "incoming\n"));
    t.execute(Action::Integrate(Integration::Abort))
        .await
        .unwrap();
    let saved = t.db.archives(&t.repo).unwrap();
    assert!(
        saved
            .iter()
            .all(|a| a.path.as_ref().is_none_or(|p| p.bytes() != b"clean"))
    );
}

#[tokio::test]
async fn fetch_leaves_out_branches_this_disk_cannot_tell_apart() {
    use arbor_app::operations::Transfer;
    let f = plain(&[("file", "base\n")]);
    if !f.root.join("FILE").exists() {
        return;
    }
    let server = f.home().join("server.git");
    let url = server.to_str().unwrap();
    f.git(&["init", "--bare", "--ref-format=reftable", url]);
    f.git(&["remote", "add", "origin", url]);
    f.git(&[
        "push",
        url,
        "main:main",
        "main:Feature/x",
        "main:feature/x",
        "main:Main/y",
    ]);
    let t = Test::new(f);
    let c = Cancellation::default();
    for _ in 0..2 {
        let s = t.snapshot().await;
        let plan = t
            .git
            .prepare(&s, Transfer::Fetch, "origin", &c)
            .await
            .unwrap();
        let r = t.execute(Action::Transfer(plan)).await.unwrap();
        assert!(r.verified);
        assert!(r.summary.contains("ignores letter case"), "{}", r.summary);
        let refs =
            t.f.git(&["for-each-ref", "--format=%(refname)", "refs/remotes"]);
        assert_eq!(refs.split(|b| *b == b'\n').count(), 3, "{refs:?}");
    }
}

#[tokio::test]
async fn an_unrelated_edit_does_not_revoke_a_commit_through_its_attributes() {
    let f = plain(&[
        (".gitattributes", "* text=auto\n"),
        ("one", "1\n"),
        ("two", "2\n"),
    ]);
    f.write("one", "staged\n");
    f.git(&["add", "one"]);
    let t = Test::new(f);
    let s = t.snapshot().await;
    t.f.write("two", "a build wrote this\n");
    t.f.write("three", "and this\n");
    let message = "Commit one".to_owned();
    let plan = Plan::new(s, Action::CommitIndex { message });
    let r = t.git.execute(plan, t.db.clone()).await.unwrap();
    assert!(r.verified);
    // A changed rule for the staged file still needs another review.
    t.f.write("one", "again\n");
    t.f.git(&["add", "one"]);
    let s = t.snapshot().await;
    t.f.write(".gitattributes", "* text=auto\none -text\n");
    let message = "Not yet".to_owned();
    let plan = Plan::new(s, Action::CommitIndex { message });
    assert!(t.git.execute(plan, t.db.clone()).await.is_err());
}

#[tokio::test]
async fn a_commit_that_lists_more_files_than_the_output_limit_is_confirmed() {
    let f = plain(&[("file", "base\n")]);
    let blob = String::from_utf8(f.git(&["rev-parse", "HEAD:file"])).unwrap();
    let long = "a-long-folder-name/".repeat(8);
    let mut input = String::new();
    for i in 0..16_000 {
        input.push_str(&format!("100644 {}\t{long}{i}\n", blob.trim()));
    }
    let list = f.home().join("index-info");
    fs::write(&list, input).unwrap();
    let load = f
        .command()
        .args(["update-index", "--index-info"])
        .stdin(fs::File::open(&list).unwrap())
        .status();
    assert!(load.unwrap().success());
    // Keep Git's own summary, which is what used to exceed the limit.
    let shim = f.git_script(
        r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
case " $* " in *" commit --quiet "*)
    for arg do
        shift
        [ "$arg" = --quiet ] || set -- "$@" "$arg"
    done ;;
esac
exec /usr/bin/git "$@"
"#,
    );
    let mut t = Test::new(f);
    t.git = Runner::new(shim, t.f.home().to_owned()).unwrap();
    let message = "Import".to_owned();
    let reviewed = staged(&t.git, &t.repo).await;
    let r = t
        .execute(Action::Commit { message, reviewed })
        .await
        .unwrap();
    assert!(r.verified, "{}", r.summary);
}

#[tokio::test]
async fn a_folder_named_head_does_not_hide_the_reflog() {
    use arbor_app::{Answer, GitRead, Query};
    let t = Test::new(plain(&[("head/file", "base\n")]));
    let s = t.snapshot().await;
    let query = Query::Activity(s, false);
    let answer = t.git.read(query, Cancellation::default()).await.unwrap();
    let Answer::Activity(log) = answer else {
        panic!()
    };
    assert!(log.reflog.len() == 1 && !log.reflog_missing);
}

#[tokio::test]
async fn an_explicit_refresh_saves_the_file_times_git_checked() {
    use arbor_app::{GitRead, Query};
    let t = Test::new(plain(&[("file", "base\n"), ("edited", "base\n")]));
    t.f.write("edited", "changed\n");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(5000);
    let file = fs::File::options()
        .write(true)
        .open(t.f.root.join("file"))
        .unwrap();
    file.set_modified(old).unwrap();
    let index = || fs::read(t.f.root.join(".git/index")).unwrap();
    let before = index();
    for (refresh, changes) in [(false, false), (true, true)] {
        let query = Query::Rescan(t.repo.clone(), refresh);
        t.git.read(query, Cancellation::default()).await.unwrap();
        assert_eq!(index() != before, changes);
    }
    let s = t.snapshot().await;
    assert_eq!(s.status.changes.len(), 1);
    // Another Git holds the lock. The refresh still answers.
    fs::write(t.f.root.join(".git/index.lock"), "").unwrap();
    let query = Query::Rescan(t.repo.clone(), true);
    assert!(t.git.read(query, Cancellation::default()).await.is_err());
    fs::remove_file(t.f.root.join(".git/index.lock")).unwrap();
}

/// An ignored file stands where a deleted folder was. Git's abort replaces it.
#[tokio::test]
async fn abort_keeps_an_ignored_file_in_place_of_a_folder() {
    for (op, autocrlf) in [
        ("merge", "false"),
        ("merge", "input"),
        ("cherry-pick", "input"),
    ] {
        let f = plain(&[("dir/old", "tracked\n"), ("file", "base\n")]);
        f.git(&["switch", "-c", "topic"]);
        f.git(&["rm", "-r", "dir"]);
        f.write("file", "topic\n");
        f.git(&["commit", "-am", "Topic"]);
        f.git(&["switch", "main"]);
        f.write("file", "main\n");
        f.git(&["commit", "-am", "Main"]);
        let run = f.command().args([op, "topic"]).output().unwrap();
        assert_eq!(run.status.code(), Some(1));
        f.git(&["config", "core.autocrlf", autocrlf]);
        f.write(".git/info/exclude", "/dir\n");
        f.write("dir", "the only copy\n");
        let t = Test::new(f);
        let r = t.execute(Action::Integrate(Integration::Abort)).await;
        let saved: Vec<_> =
            t.db.archives(&t.repo)
                .unwrap()
                .iter()
                .filter_map(|a| a.path.as_ref().map(|p| p.display()))
                .collect();
        assert!(r.unwrap().summary.contains("Your untracked file"), "{op}");
        assert!(saved.iter().any(|p| p == "dir"), "{op}");
        assert!(t.f.root.join("dir/old").is_file(), "{op}");
    }
}

async fn switch_to_topic(f: Fixture) -> anyhow::Result<Receipt> {
    let t = Test::new(f);
    let tip = commit_id(&t, "topic");
    let r = t
        .execute(Action::Switch {
            branch: "topic".into(),
            tip,
        })
        .await;
    if let Ok(r) = &r {
        assert!(r.verified && r.summary.contains("already lists changes"));
    }
    r
}

/// The branch stores CRLF although its attributes ask for LF. Every fresh
/// checkout of it shows the file as modified.
#[tokio::test]
async fn switch_to_a_branch_with_unnormalized_line_endings() {
    let f = plain(&[("file", "base\n")]);
    f.git(&["switch", "-c", "topic"]);
    f.write("legacy.txt", "one\r\ntwo\r\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "CRLF"]);
    f.write(".gitattributes", "*.txt text\n");
    f.git(&["add", ".gitattributes"]);
    f.git(&["commit", "-m", "Attributes"]);
    f.git(&["switch", "-f", "main"]);
    let r = switch_to_topic(f).await;
    assert!(r.is_ok_and(|r| r.verified));
}

/// The same with a filter whose file was committed without it (Git LFS).
#[tokio::test]
async fn switch_to_a_branch_with_a_file_stored_without_its_filter() {
    let f = plain(&[("file", "base\n")]);
    f.git(&["config", "filter.big.clean", "sed s/raw/pointer/"]);
    f.git(&["switch", "-c", "topic"]);
    f.write("asset.big", "raw\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "Asset"]);
    f.write(".gitattributes", "*.big filter=big\n");
    f.git(&["add", ".gitattributes"]);
    f.git(&["commit", "-m", "Attributes"]);
    f.git(&["switch", "-f", "main"]);
    let r = switch_to_topic(f).await;
    assert!(r.is_ok_and(|r| r.verified));
}

/// A post-checkout hook that writes a tracked file and succeeds.
#[tokio::test]
async fn switch_with_a_hook_that_updates_a_tracked_file() {
    let f = plain(&[("file", "base\n"), ("version", "none\n")]);
    f.git(&["switch", "-c", "topic"]);
    f.write("file", "topic\n");
    f.git(&["commit", "-am", "Topic"]);
    f.git(&["switch", "main"]);
    let hook = f.root.join(".git/hooks/post-checkout");
    fs::write(&hook, "#!/bin/sh\ngit rev-parse HEAD > version\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let r = switch_to_topic(f).await;
    assert!(r.is_ok_and(|r| r.verified));
}

/// Names which differ only by case, as in the Linux sources.
#[tokio::test]
async fn switch_to_a_branch_with_names_that_share_one_file() {
    let f = plain(&[("file", "base\n")]);
    if !f.root.join("FILE").exists() {
        return;
    }
    f.git(&["switch", "-c", "topic"]);
    let one = String::from_utf8(f.git(&["rev-parse", "HEAD:file"])).unwrap();
    f.write("x", "other\n");
    let two = String::from_utf8(f.git(&["hash-object", "-w", "x"])).unwrap();
    fs::remove_file(f.root.join("x")).unwrap();
    for (name, id) in [("mark.h", &one), ("MARK.h", &two)] {
        f.git(&[
            "-c",
            "core.ignorecase=false",
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{},{name}", id.trim()),
        ]);
    }
    f.git(&["commit", "-m", "Both"]);
    f.git(&["reset", "--hard"]);
    f.git(&["switch", "-f", "main"]);
    f.git(&["clean", "-fd"]);
    let r = switch_to_topic(f).await;
    assert!(r.is_ok_and(|r| r.verified));
}

/// How often does one failing fetch contact the server? Nothing leaves the
/// machine: the wrapper answers both commands itself.
#[tokio::test]
async fn a_failed_fetch_contacts_the_server_once() {
    use arbor_app::operations::Transfer;
    let f = plain(&[("file", "base\n")]);
    f.git(&[
        "remote",
        "add",
        "origin",
        "https://example.invalid/team/app.git",
    ]);
    let shim = f.git_script(
        r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
case " $* " in
    *" ls-remote --get-url "*) ;;
    *" fetch "*|*" ls-remote "*)
        echo "$*" >> "$HOME/contacts"
        echo "fatal: Authentication failed for 'https://example.invalid/team/app.git/'" >&2
        exit 128 ;;
esac
exec /usr/bin/git "$@"
"#,
    );
    let mut t = Test::new(f);
    t.git = Runner::new(shim, t.f.home().to_owned()).unwrap();
    let s = t.snapshot().await;
    let plan = t
        .git
        .prepare(&s, Transfer::Fetch, "origin", &Cancellation::default())
        .await
        .unwrap();
    assert!(t.execute(Action::Transfer(plan)).await.is_err());
    let contacts = fs::read_to_string(t.f.home().join("contacts")).unwrap_or_default();
    assert_eq!(contacts.lines().count(), 1);
}

#[tokio::test]
async fn abort_refuses_when_a_link_took_the_name_of_a_folder() {
    let f = plain(&[("dir/old", "tracked\n"), ("file", "base\n")]);
    f.git(&["switch", "-c", "topic"]);
    f.git(&["rm", "-r", "dir"]);
    f.write("file", "topic\n");
    f.git(&["commit", "-am", "Topic"]);
    f.git(&["switch", "main"]);
    f.write("file", "main\n");
    f.git(&["commit", "-am", "Main"]);
    assert!(
        !f.command()
            .args(["merge", "topic"])
            .output()
            .unwrap()
            .status
            .success()
    );
    f.write(".git/info/exclude", "/dir\n");
    std::os::unix::fs::symlink("elsewhere", f.root.join("dir")).unwrap();
    let t = Test::new(f);
    let error = t.execute(Action::Integrate(Integration::Abort)).await;
    assert!(error.unwrap_err().to_string().contains("dir is in the way"));
    assert!(t.f.root.join("dir").is_symlink());
    assert_eq!(t.snapshot().await.operation, Operation::Merge);
}

#[tokio::test]
async fn abort_copies_what_a_conversion_leaves_out_but_not_exact_files() {
    for (attributes, body, copied) in [
        ("*.nb filter=strip\n", "code\noutput six hours\n", true),
        ("*.nb text eol=lf\n", "code\r\n", true),
        ("*.nb text eol=lf\n", "code\n", false),
        ("* text=auto\n", "code\n", false),
    ] {
        let f = plain(&[(".gitattributes", attributes), ("file", "base\n")]);
        f.git(&["config", "filter.strip.clean", "sed /^output/d"]);
        f.git(&["switch", "-c", "topic"]);
        f.write("work.nb", "code\n");
        // Larger than any copy Arbor keeps, and stored as it is.
        let large = fs::File::create(f.root.join("large.bin")).unwrap();
        large.set_len(33 * 1024 * 1024).unwrap();
        f.write("file", "topic\n");
        f.git(&["add", "."]);
        f.git(&["commit", "-m", "Topic"]);
        f.git(&["switch", "main"]);
        f.write("file", "main\n");
        f.git(&["commit", "-am", "Main"]);
        assert!(
            !f.command()
                .args(["merge", "topic"])
                .output()
                .unwrap()
                .status
                .success()
        );
        f.write("work.nb", body);
        f.git(&["add", "work.nb"]);
        let t = Test::new(f);
        let r = t.execute(Action::Integrate(Integration::Abort)).await;
        assert!(r.unwrap().verified, "{attributes}");
        assert!(!t.f.root.join("work.nb").exists());
        let saved = t.db.archives(&t.repo).unwrap();
        let copy = saved
            .iter()
            .find(|a| a.path.as_ref().is_some_and(|p| p.bytes() == b"work.nb"));
        assert_eq!(copy.is_some(), copied, "{attributes} {body:?}");
        if let Some(copy) = copy {
            let bytes = t.db.read_copy(&t.repo, copy.id).unwrap();
            assert_eq!(bytes, body.as_bytes());
        }
    }
}

/// Fixtures commit at a fixed date. This one tells the time.
fn commit_now(f: &Fixture, args: &[&str]) {
    let mut commit = f.command();
    commit.env_remove("GIT_COMMITTER_DATE").args(args);
    assert!(commit.output().unwrap().status.success());
}
/// A commit made within the second of the stop proves nothing.
fn stopped_earlier(f: &Fixture) {
    fs::File::options()
        .write(true)
        .open(f.root.join(".git/rebase-merge/stopped-sha"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(5))
        .unwrap();
}

#[tokio::test]
async fn a_rebase_goes_on_after_a_step_was_committed_or_put_back() {
    // Resolved and committed in a terminal.
    let f = plain(&[("file", "base\n")]);
    f.git(&["switch", "-c", "topic"]);
    f.write("file", "topic\n");
    f.git(&["commit", "-am", "One"]);
    f.write("two", "2\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "Two"]);
    f.git(&["switch", "main"]);
    f.write("file", "main\n");
    f.git(&["commit", "-am", "Main"]);
    f.git(&["switch", "topic"]);
    assert!(
        !f.command()
            .args(["rebase", "main"])
            .output()
            .unwrap()
            .status
            .success()
    );
    f.write("file", "both\n");
    f.git(&["add", "file"]);
    commit_now(&f, &["commit", "-m", "One, resolved"]);
    stopped_earlier(&f);
    let committed = Test::new(f);

    // Put back because a file was in the way, which is gone now.
    let f = plain(&[("file", "base\n")]);
    f.git(&["switch", "-c", "topic"]);
    f.write("one", "1\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "One"]);
    f.write("blocked", "2\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "Two"]);
    f.git(&["switch", "main"]);
    f.write("file", "main\n");
    f.git(&["commit", "-am", "Main"]);
    f.git(&["switch", "topic"]);
    let hook = f.root.join(".git/hooks/post-commit");
    fs::write(&hook, "#!/bin/sh\necho mine > blocked\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        !f.command()
            .args(["rebase", "main"])
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::remove_file(&hook).unwrap();
    fs::remove_file(f.root.join("blocked")).unwrap();
    let put_back = Test::new(f);

    for (t, titles) in [
        (committed, "Two\nOne, resolved\nMain\nBase\n"),
        (put_back, "Two\nOne\nMain\nBase\n"),
    ] {
        assert!(t.snapshot().await.continue_allowed());
        let r = t.execute(Action::Integrate(Integration::Continue)).await;
        assert!(r.unwrap().verified);
        let log = t.f.git(&["log", "--format=%s", "topic"]);
        assert_eq!(String::from_utf8(log).unwrap(), titles);
    }
}

/// Git words this collision differently for loose and packed branches, and for
/// a branch in the way of a folder or the reverse.
#[tokio::test]
async fn fetch_leaves_out_a_folder_that_differs_by_case_from_a_branch() {
    use arbor_app::operations::Transfer;
    for packed in [false, true] {
        for (tracked, new) in [("feature", "Feature/login"), ("Feature/login", "feature")] {
            let f = plain(&[("file", "base\n")]);
            if !f.root.join("FILE").exists() {
                return;
            }
            let server = f.home().join("server.git");
            let url = server.to_str().unwrap();
            f.git(&["init", "--bare", "--ref-format=reftable", url]);
            f.git(&["remote", "add", "origin", url]);
            f.git(&["push", url, "main:main", &format!("main:{tracked}")]);
            f.git(&["fetch", "origin"]);
            if packed {
                f.git(&["pack-refs", "--all"]);
            }
            f.git(&["push", url, &format!("main:{new}"), "main:other"]);
            let t = Test::new(f);
            let s = t.snapshot().await;
            let c = Cancellation::default();
            let plan = t.git.prepare(&s, Transfer::Fetch, "origin", &c).await;
            let r = t.execute(Action::Transfer(plan.unwrap())).await.unwrap();
            let left_out = format!("Left out {new}.");
            assert!(r.verified && r.summary.contains(&left_out), "{}", r.summary);
            let refs = t.f.git(&[
                "for-each-ref",
                "--format=%(refname:lstrip=3)",
                "refs/remotes",
            ]);
            let refs = String::from_utf8(refs).unwrap();
            let mut names: Vec<_> = refs.lines().collect();
            names.sort_unstable();
            let mut expected = vec![tracked, "main", "other"];
            expected.sort_unstable();
            assert_eq!(names, expected, "packed: {packed}");
        }
    }
}

#[tokio::test]
async fn abort_stops_when_a_hidden_edit_appears_while_it_makes_copies() {
    let f = plain(&[
        (".gitattributes", "*.nb filter=strip\n"),
        ("file", "base\n"),
    ]);
    f.git(&["config", "filter.strip.clean", "sed /^output/d"]);
    f.git(&["switch", "-c", "topic"]);
    f.write("work.nb", "code\n");
    f.write("file", "topic\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "Topic"]);
    f.git(&["switch", "main"]);
    f.write("file", "main\n");
    f.git(&["commit", "-am", "Main"]);
    let merge = f.command().args(["merge", "topic"]).output().unwrap();
    assert!(!merge.status.success());
    // Runs when Arbor protects the branch tip, after it chose what to copy.
    let hook = f.root.join(".git/hooks/reference-transaction");
    let script = "#!/bin/sh\n[ -e .late ] && exit\n: > .late\necho 'output late' >> work.nb\ngit add work.nb\n";
    fs::write(&hook, script).unwrap();
    f.write(".git/info/exclude", ".late\n");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let t = Test::new(f);
    let r = t.execute(Action::Integrate(Integration::Abort)).await;
    let error = r.unwrap_err().to_string();
    assert!(error.contains("work.nb changed during backup"), "{error}");
    let left = fs::read_to_string(t.f.root.join("work.nb")).unwrap();
    assert_eq!(left, "code\noutput late\n");
}

#[tokio::test]
async fn continue_does_not_drop_a_step_after_a_hard_reset() {
    let f = plain(&[("file", "base\n")]);
    f.git(&["switch", "-c", "topic"]);
    f.write("file", "topic\n");
    f.git(&["commit", "-am", "One"]);
    f.write("two", "2\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "Two"]);
    f.git(&["switch", "main"]);
    f.write("file", "main\n");
    f.git(&["commit", "-am", "Main"]);
    f.git(&["switch", "topic"]);
    let rebase = f.command().args(["rebase", "main"]).output().unwrap();
    assert!(!rebase.status.success());
    f.git(&["reset", "--hard"]);
    let t = Test::new(f);
    let s = t.snapshot().await;
    assert!(!s.continue_allowed() && s.skip_allowed());
    assert!(s.continue_issue().contains("leave it out"));
    // Redone and staged, it is an ordinary step again.
    t.f.write("file", "both\n");
    t.f.git(&["add", "file"]);
    let r = t.execute(Action::Integrate(Integration::Continue)).await;
    assert!(r.unwrap().verified);
    let log = t.f.git(&["log", "--format=%s", "topic"]);
    assert_eq!(String::from_utf8(log).unwrap(), "Two\nOne\nMain\nBase\n");
}

/// Nothing is staged and Git holds no message in any of these, but only a new
/// commit since the stop means that the step is done.
#[tokio::test]
async fn continue_needs_proof_that_the_stopped_step_was_committed() {
    let run = |f: &Fixture, args: &[&str], works: bool| {
        let out = f.command().args(args).output().unwrap();
        assert_eq!(out.status.success(), works, "{args:?}");
    };
    for case in [
        "pull",
        "pull.rebase",
        "back",
        "amend",
        "no reflog",
        "expired",
        "second stop",
    ] {
        let f = plain(&[("file", "base\n"), ("other", "base\n")]);
        f.git(&["switch", "-c", "topic"]);
        f.write("zero", "0\n");
        f.git(&["add", "."]);
        f.git(&["commit", "-m", "Zero"]);
        f.write("file", "topic\n");
        f.git(&["commit", "-am", "One"]);
        f.write("other", "topic\n");
        f.git(&["commit", "-am", "Two"]);
        f.git(&["switch", "main"]);
        f.write("file", "main\n");
        f.write("other", "main\n");
        f.git(&["commit", "-am", "Main"]);
        f.git(&["switch", "topic"]);
        if case == "no reflog" {
            f.git(&["config", "core.logAllRefUpdates", "false"]);
            fs::remove_file(f.root.join(".git/logs/HEAD")).unwrap();
        }
        if case.starts_with("pull") {
            let server = f.home().join("server.git");
            let url = server.to_str().unwrap();
            f.git(&["init", "--bare", url]);
            f.git(&["push", url, "main"]);
            if case == "pull" {
                run(&f, &["pull", "--rebase", url, "main"], false);
            } else {
                f.git(&["config", "pull.rebase", "true"]);
                run(&f, &["pull", url, "main"], false);
            }
        } else {
            run(&f, &["rebase", "main"], false);
        }
        if case == "second stop" {
            // One was committed by hand. Two then stopped, and was undone.
            f.write("file", "both\n");
            commit_now(&f, &["commit", "-am", "One, resolved"]);
            let mut next = f.command();
            next.env("GIT_EDITOR", "true");
            next.args(["rebase", "--continue"]);
            assert!(!next.output().unwrap().status.success());
        } else {
            stopped_earlier(&f);
        }
        match case {
            "back" => run(&f, &["reset", "--hard", "HEAD~1"], true),
            "expired" => run(&f, &["reflog", "expire", "--expire=now", "--all"], true),
            _ => {}
        }
        run(&f, &["reset", "--hard"], true);
        if case == "amend" {
            commit_now(&f, &["commit", "--amend", "-m", "Zero, reworded"]);
        }
        let t = Test::new(f);
        let s = t.snapshot().await;
        assert_eq!(s.operation, Operation::Rebase, "{case}");
        assert!(!s.continue_allowed() && s.skip_allowed(), "{case}");
    }
}

/// Neither a deleted file nor a conversion is a reason for a copy.
#[tokio::test]
async fn abort_and_skip_leave_converted_files_to_history() {
    for (attributes, deletes, skip) in [
        ("* text=auto\n", true, false),
        ("* text=auto\n", true, true),
        ("*.csv text eol=crlf\n", false, false),
        ("*.csv working-tree-encoding=UTF-16LE\n", true, true),
    ] {
        let f = plain(&[
            (".gitattributes", attributes),
            ("file", "base\n"),
            ("gone", "bye\n"),
        ]);
        f.git(&["switch", "-c", "topic"]);
        f.write("file", "topic\n");
        // Larger than any copy Arbor keeps.
        let body = if attributes.contains("UTF-16") {
            "a\0,\0b\0\r\0\n\0".repeat(3_400_000)
        } else {
            "a,b,c,d,e,f,g\r\n".repeat(2_400_000)
        };
        fs::write(f.root.join("data.csv"), &body).unwrap();
        for i in 0..20 {
            f.write(
                &format!("rows/{i}.csv"),
                if body.contains('\0') { "" } else { "a\r\n" },
            );
        }
        if deletes {
            fs::remove_file(f.root.join("gone")).unwrap();
        }
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "Topic"]);
        f.git(&["switch", "main"]);
        f.write("file", "main\n");
        f.git(&["commit", "-am", "Main"]);
        let start = if skip { "cherry-pick" } else { "merge" };
        let out = f.command().args([start, "topic"]).output().unwrap();
        assert!(!out.status.success());
        let t = Test::new(f);
        let step = if skip {
            Integration::Skip
        } else {
            Integration::Abort
        };
        let r = t.execute(Action::Integrate(step)).await;
        assert!(r.unwrap().verified, "{attributes}");
        assert!(!t.f.root.join("data.csv").exists());
        let saved = t.db.archives(&t.repo).unwrap();
        let copies: Vec<_> = saved.iter().filter_map(|a| a.path.as_ref()).collect();
        assert_eq!(copies.len(), 1, "{attributes} {copies:?}");
        assert_eq!(copies[0].bytes(), b"file");
    }
}

/// An edit with the converted form of another text is still an edit.
#[tokio::test]
async fn abort_copies_an_edit_beside_a_conversion() {
    let t = conflict_with_clean_addition(|f| {
        f.write(".gitattributes", "clean text eol=crlf\n");
        f.write("clean", "one\r\ntwo\r\n");
    });
    // Git stores the same bytes for mixed line endings.
    t.f.write("clean", "one\r\ntwo\n");
    t.f.git(&["add", "clean"]);
    let r = t.execute(Action::Integrate(Integration::Abort)).await;
    assert!(r.unwrap().verified);
    let saved = t.db.archives(&t.repo).unwrap();
    let copy = saved
        .iter()
        .find(|a| a.path.as_ref().is_some_and(|p| p.bytes() == b"clean"))
        .unwrap();
    let bytes = t.db.read_copy(&t.repo, copy.id).unwrap();
    assert_eq!(bytes, b"one\r\ntwo\n");
}

/// The incoming file or link differs from the deleted folder by letter case.
#[tokio::test]
async fn abort_when_the_merge_replaced_a_folder_by_another_letter_case() {
    for link in [false, true] {
        let f = plain(&[("Lib/a", "a\n"), ("file", "base\n")]);
        if !f.root.join("FILE").exists() {
            return;
        }
        f.git(&["switch", "-c", "topic"]);
        f.git(&["rm", "-r", "Lib"]);
        if link {
            std::os::unix::fs::symlink("file", f.root.join("lib")).unwrap();
        } else {
            f.write("lib", "incoming\n");
        }
        f.write("file", "topic\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "Topic"]);
        f.git(&["switch", "main"]);
        f.write("file", "main\n");
        f.git(&["commit", "-am", "Main"]);
        let merge = f.command().args(["merge", "topic"]).output().unwrap();
        assert!(!merge.status.success());
        let t = Test::new(f);
        let r = t
            .execute(Action::Integrate(Integration::Abort))
            .await
            .unwrap();
        assert!(
            r.verified && !r.summary.contains("Recovery"),
            "{}",
            r.summary
        );
        assert_eq!(fs::read(t.f.root.join("Lib/a")).unwrap(), b"a\n");
    }
}

#[tokio::test]
async fn a_fetch_says_why_a_tracking_branch_was_not_updated() {
    use arbor_app::operations::Transfer;
    for (denied, reason) in [
        (true, "Access denied"),
        (false, "Another fetch may be running"),
    ] {
        let f = plain(&[("file", "base\n")]);
        let server = f.home().join("server.git");
        let url = server.to_str().unwrap();
        f.git(&["init", "--bare", url]);
        f.git(&["remote", "add", "origin", url]);
        f.git(&["push", "origin", "main:team/a"]);
        f.git(&["commit", "--allow-empty", "-m", "Next"]);
        f.git(&["push", url, "main:team/a"]);
        f.git(&["update-ref", "refs/remotes/origin/team/a", "main~1"]);
        let folder = f.root.join(".git/refs/remotes/origin/team");
        if denied {
            fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        } else {
            fs::write(folder.join("a.lock"), "").unwrap();
        }
        let t = Test::new(f);
        let s = t.snapshot().await;
        let c = Cancellation::default();
        let plan = t.git.prepare(&s, Transfer::Fetch, "origin", &c).await;
        let r = t.execute(Action::Transfer(plan.unwrap())).await;
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        let error = r.unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
    }
}

/// With several checkout workers Git words a failed file differently.
#[tokio::test]
async fn switch_reports_a_file_that_a_parallel_checkout_could_not_write() {
    let f = plain(&[("file", "base\n")]);
    f.git(&["switch", "-c", "topic"]);
    for i in 0..8 {
        f.write(&format!("dir/{i}"), format!("{i}\n"));
    }
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "Files"]);
    f.git(&["switch", "main"]);
    f.git(&["config", "checkout.workers", "2"]);
    f.git(&["config", "checkout.thresholdForParallelism", "0"]);
    fs::create_dir(f.root.join("dir")).unwrap();
    fs::set_permissions(f.root.join("dir"), fs::Permissions::from_mode(0o555)).unwrap();
    let t = Test::new(f);
    let tip = commit_id(&t, "topic");
    let branch = "topic".into();
    let r = t.execute(Action::Switch { branch, tip }).await;
    fs::set_permissions(t.f.root.join("dir"), fs::Permissions::from_mode(0o755)).unwrap();
    let error = r.unwrap_err().to_string();
    assert!(error.contains("some files differ"), "{error}");
}

fn expire_all(t: &Test) {
    let db = rusqlite::Connection::open(t.f.home().join("store/Arbor.sqlite")).unwrap();
    db.execute("UPDATE recovery SET expires=unixepoch()-1000", [])
        .unwrap();
}
fn copies_on_disk(t: &Test) -> usize {
    let store = fs::read_dir(t.f.home().join("store")).unwrap();
    let names = store.map(|entry| entry.unwrap().file_name());
    names
        .filter(|name| name.to_string_lossy().starts_with("copy-"))
        .count()
}

/// Nobody can open that worktree again. Its copies must still expire, and
/// must not hide while they fill the space the repository shares.
#[tokio::test]
async fn recovery_copies_outlive_a_removed_worktree_only_until_they_expire() {
    use arbor_app::operations::TreeAction::Remove;
    let f = plain(&[("file", "saved\n")]);
    for name in ["side", "kept"] {
        f.git(&["worktree", "add", "-b", name, &format!("../{name}"), "main"]);
    }
    let t = Test::new(f);
    let c = Cancellation::default();
    let trees = t.git.trees(&t.repo, &c).await.unwrap();
    let mut removed = None;
    for name in ["side", "kept"] {
        let tree = trees.iter().find(|tree| tree.path.ends_with(name)).unwrap();
        let repo = Arc::new(inspect(&tree.path).unwrap());
        fs::write(tree.path.join("file"), format!("edited in {name}\n")).unwrap();
        let s = Arc::new(t.git.snapshot(repo.clone(), &c).await.unwrap());
        let change = Comparison::Change(s.status.changes[0].clone());
        let patch = Arc::new(t.git.patch(&repo, change, &c).await.unwrap());
        let discard = Plan::new(s, Action::Discard(patch));
        t.git.execute(discard, t.db.clone()).await.unwrap();
        assert_eq!(t.db.archives(&repo).unwrap().len(), 1);
        if name == "side" {
            use arbor_app::store::{Local, Store};
            t.db.library(Local::Remember(repo.clone(), true)).unwrap();
            removed = Some(tree.clone());
        }
    }
    assert!(t.db.archives(&t.repo).unwrap().is_empty());
    let trees = t.git.trees(&t.repo, &c).await.unwrap();
    let path = removed.unwrap().path;
    let tree = trees.into_iter().find(|tree| tree.path == path).unwrap();
    t.execute(Action::Tree(Remove(tree))).await.unwrap();
    let left = t.db.archives(&t.repo).unwrap();
    assert!(left.len() == 1 && left[0].elsewhere && left[0].expected.is_none());
    let bytes = t.db.read_copy(&t.repo, left[0].id).unwrap();
    assert_eq!(bytes, b"edited in side\n");
    assert_eq!(copies_on_disk(&t), 2);
    expire_all(&t);
    t.f.write("file", "more\n");
    t.file("file", Side::Unstaged).await;
    t.execute(approve(&t.git, &t.repo).await).await.unwrap();
    // The other worktree still exists and looks after its own.
    assert_eq!(copies_on_disk(&t), 1);
    assert!(t.db.archives(&t.repo).unwrap().iter().all(|a| !a.elsewhere));
}

/// Git can note the new place relative to its own folder.
#[tokio::test]
async fn recovery_copies_follow_a_worktree_that_git_moved() {
    for relative in ["false", "true"] {
        let f = plain(&[("file", "saved\n")]);
        f.git(&["config", "worktree.useRelativePaths", relative]);
        f.git(&["worktree", "add", "-b", "side", "../side", "main"]);
        let t = Test::new(f);
        let c = Cancellation::default();
        let side = t.f.home().join("side");
        let repo = Arc::new(inspect(&side).unwrap());
        fs::write(side.join("file"), "edited\n").unwrap();
        let s = Arc::new(t.git.snapshot(repo.clone(), &c).await.unwrap());
        let change = Comparison::Change(s.status.changes[0].clone());
        let patch = Arc::new(t.git.patch(&repo, change, &c).await.unwrap());
        let discard = Plan::new(s, Action::Discard(patch));
        t.git.execute(discard, t.db.clone()).await.unwrap();
        t.f.git(&["worktree", "move", "../side", "../moved"]);
        let moved = inspect(&t.f.home().join("moved")).unwrap();
        let left = t.db.archives(&moved).unwrap();
        assert!(left.len() == 1 && left[0].elsewhere, "{relative}");
    }
}

#[tokio::test]
async fn recovery_copies_follow_a_moved_repository() {
    for how in ["renamed", "linked", "letters"] {
        let mut t = Test::new(plain(&[("file", "saved\n")]));
        t.f.write("file", "edited\n");
        let patch = t.patch("file", Side::Unstaged).await;
        t.execute(Action::Discard(patch)).await.unwrap();
        let old = t.f.root.clone();
        let name = old.file_name().unwrap().to_str().unwrap().to_uppercase();
        let moved = old.with_file_name(if how == "letters" { &name } else { "renamed" });
        fs::rename(&old, &moved).unwrap();
        if how == "linked" {
            std::os::unix::fs::symlink(&moved, &old).unwrap();
        }
        t.f.root = moved.clone();
        t.repo = Arc::new(inspect(&moved).unwrap());
        let left = t.db.archives(&t.repo).unwrap();
        assert!(left.len() == 1 && left[0].elsewhere, "{how}");
        let action = Action::RemoveBackup(left[0].id);
        t.execute(action).await.unwrap();
        assert_eq!(copies_on_disk(&t), 0, "{how}");
    }
}

/// Git keeps files of its own in these worktrees.
#[tokio::test]
async fn an_untouched_worktree_can_be_removed_with_reftable_or_fsmonitor() {
    use arbor_app::operations::TreeAction::{Create, Remove};
    use arbor_app::store::{Local, Store};
    for watched in [false, true] {
        let f = plain(&[("file", "base\n")]);
        let f = if watched { f } else { reftable(f) };
        if watched {
            f.git(&["config", "core.fsmonitor", "true"]);
        }
        let t = Test::new(f);
        let c = Cancellation::default();
        let path = t.f.home().canonicalize().unwrap().join("tree");
        let create = Create(path.clone(), "side".into(), commit_id(&t, "main"));
        t.execute(Action::Tree(create)).await.unwrap();
        let other = Arc::new(inspect(&path).unwrap());
        t.db.library(Local::Remember(other.clone(), true)).unwrap();
        // Looking at it starts the file watcher.
        t.git.snapshot(other, &c).await.unwrap();
        let trees = t.git.trees(&t.repo, &c).await.unwrap();
        let tree = trees.into_iter().find(|tree| tree.path == path).unwrap();
        let r = t.execute(Action::Tree(Remove(tree))).await;
        let stop = ["fsmonitor--daemon", "stop"];
        let _ = t.f.command().args(stop).output();
        r.unwrap();
        assert!(!path.exists(), "watched: {watched}");
    }
}

/// Git finds a branch by any spelling here, but stores only one of them.
#[tokio::test]
async fn names_that_differ_only_by_letter_case_never_share_a_file() {
    use arbor_app::operations::ReferenceEdit;
    let f = plain(&[("file", "base\n")]);
    if !f.root.join("FILE").exists() {
        return;
    }
    f.git(&["branch", "feature/a"]);
    f.git(&["branch", "topic"]);
    f.git(&["update-ref", "refs/remotes/origin/Feature/b", "main"]);
    let mapping = "+refs/heads/*:refs/remotes/origin/*";
    f.git(&["config", "remote.origin.fetch", mapping]);
    f.git(&["pack-refs", "--all"]);
    let t = Test::new(f);
    let tip = commit_id(&t, "main");
    let create = |name: &str, switch| Action::Branch {
        name: name.into(),
        start: None,
        switch,
    };
    let topic = t.branch("topic").await;
    for action in [
        create("Topic", false),
        create("Feature/b", true),
        Action::Reference(ReferenceEdit::Rename(topic, "FEATURE/c".into())),
        Action::Track {
            local: "Feature/b".into(),
            upstream: "origin/Feature/b".into(),
            tip: tip.clone(),
            checkout: true,
        },
    ] {
        let error = t.execute(action).await.unwrap_err().to_string();
        assert!(error.contains("ignores letter case"), "{error}");
    }
    let topic = t.branch("topic").await;
    let respell = ReferenceEdit::Rename(topic, "TOPIC".into());
    let error = t.execute(Action::Reference(respell)).await.unwrap_err();
    assert!(error.to_string().contains("another name first"), "{error}");
    use arbor_app::operations::TreeAction;
    let place = t.f.home().canonicalize().unwrap().join("tree");
    let tree = TreeAction::Create(place.clone(), "Topic".into(), tip.clone());
    let error = t.execute(Action::Tree(tree)).await.unwrap_err();
    assert!(error.to_string().contains("ignores letter case"), "{error}");
    t.execute(create("feature/b", true)).await.unwrap();
    // Checked out elsewhere, in other letters.
    t.f.git(&["update-ref", "refs/heads/used", "main"]);
    t.f.git(&["worktree", "add", place.to_str().unwrap(), "USED"]);
    let trees = t.git.trees(&t.repo, &Cancellation::default()).await;
    assert_eq!(trees.unwrap()[1].branch, "used");
    let switch = Action::Switch {
        branch: "used".into(),
        tip: tip.clone(),
    };
    let error = t.execute(switch).await.unwrap_err();
    assert!(error.to_string().contains("already checked out"), "{error}");
    // Someone else's pair. Git would change both.
    t.f.git(&["update-ref", "refs/heads/Topic", "main"]);
    let topic = t.branch("topic").await;
    for action in [
        Action::Reference(ReferenceEdit::Delete(topic)),
        Action::Switch {
            branch: "topic".into(),
            tip,
        },
    ] {
        let error = t.execute(action).await.unwrap_err().to_string();
        assert!(error.contains("only by letter case"), "{error}");
    }
    // Git accepts this and keeps the spelling in HEAD.
    t.f.git(&["update-ref", "refs/heads/plain", "main"]);
    t.f.git(&["checkout", "PLAIN"]);
    let s = t.snapshot().await;
    assert_eq!(s.status.head.as_ref().unwrap().label(), "plain");
}

#[tokio::test]
async fn a_fetch_names_a_branch_that_was_stored_under_another_spelling() {
    use arbor_app::operations::Transfer;
    let f = plain(&[("file", "base\n")]);
    if !f.root.join("FILE").exists() {
        return;
    }
    let server = f.home().join("server.git");
    let url = server.to_str().unwrap();
    f.git(&["init", "--bare", "--ref-format=reftable", url]);
    f.git(&["remote", "add", "origin", url]);
    f.git(&["push", url, "main:main", "main:feature/a"]);
    f.git(&["fetch", "origin"]);
    let t = Test::new(f);
    for named in [false, true] {
        if named {
            t.f.git(&["push", url, "main:Feature/b"]);
        }
        let s = t.snapshot().await;
        let c = Cancellation::default();
        let plan = t.git.prepare(&s, Transfer::Fetch, "origin", &c).await;
        let r = t.execute(Action::Transfer(plan.unwrap())).await.unwrap();
        let text = "lists Feature/b as feature/b";
        assert_eq!(r.summary.contains(text), named, "{}", r.summary);
    }
}

/// Git puts a step back on its list if the signer refuses.
#[tokio::test]
async fn a_rebase_goes_on_after_a_signature_was_refused() {
    let f = plain(&[("file", "base\n")]);
    f.configure_ssh_signer();
    let signer = f.home().join("sign.sh");
    // The first step is signed, every later one is refused.
    let script = "#!/bin/sh\nif [ -e \"$HOME/deny\" ]; then\n[ -e \"$HOME/once\" ] && exit 1\n: > \"$HOME/once\"\nfi\nexec /usr/bin/ssh-keygen \"$@\"\n";
    fs::write(&signer, script).unwrap();
    fs::set_permissions(&signer, fs::Permissions::from_mode(0o755)).unwrap();
    f.git(&["config", "gpg.ssh.program", signer.to_str().unwrap()]);
    f.git(&["switch", "-c", "topic"]);
    for name in ["one", "two", "three"] {
        f.write(name, name);
        f.git(&["add", "."]);
        f.git(&["commit", "-m", name]);
    }
    f.git(&["switch", "main"]);
    f.write("file", "main\n");
    f.git(&["commit", "-am", "Main"]);
    f.git(&["switch", "topic"]);
    fs::write(f.home().join("deny"), "").unwrap();
    let t = planned(f);
    let c = Cancellation::default();
    let s = t.snapshot().await;
    let series = t.git.series(&s, &commit_id(&t, "main"), &c).await.unwrap();
    let r = t.execute(Action::Rebase(series)).await.unwrap();
    assert!(r.paused && r.summary.contains("signing"), "{}", r.summary);
    let s = t.snapshot().await;
    // Newer Git keeps this step instead of putting it back on the list.
    assert!(s.continue_allowed() && s.skip_allowed() != s.step_repeats());
    if s.step_repeats() {
        // Git would apply its own commit again, without these.
        t.f.write("extra", "mine\n");
        t.f.git(&["add", "extra"]);
        let r = t.execute(Action::Integrate(Integration::Continue)).await;
        let error = r.unwrap_err().to_string();
        assert!(error.contains("leave your changes out"), "{error}");
        assert!(t.f.root.join("extra").exists());
        t.f.git(&["rm", "--quiet", "--force", "extra"]);
    }
    // Refused twice more, then allowed.
    for _ in 0..2 {
        let r = t.execute(Action::Integrate(Integration::Continue)).await;
        let text = r.map_or_else(|error| error.to_string(), |r| r.summary);
        assert!(text.contains("still") && text.contains("signing"), "{text}");
        assert!(t.snapshot().await.continue_allowed());
    }
    fs::remove_file(t.f.home().join("deny")).unwrap();
    let r = t.execute(Action::Integrate(Integration::Continue)).await;
    assert!(r.unwrap().verified);
    let log = t.f.git(&["log", "--format=%s", "topic"]);
    assert_eq!(
        String::from_utf8(log).unwrap(),
        "three\ntwo\none\nMain\nBase\n"
    );
}

/// Git 2.54 lists the step again for every attempt, also after it is done.
#[tokio::test]
async fn a_conflict_after_a_repeated_step_can_be_continued() {
    let f = plain(&[("file", "base\n")]);
    f.configure_ssh_signer();
    let signer = f.home().join("sign.sh");
    let script = "#!/bin/sh\n[ -e \"$HOME/deny\" ] && exit 1\nexec /usr/bin/ssh-keygen \"$@\"\n";
    fs::write(&signer, script).unwrap();
    fs::set_permissions(&signer, fs::Permissions::from_mode(0o755)).unwrap();
    f.git(&["config", "gpg.ssh.program", signer.to_str().unwrap()]);
    f.git(&["switch", "-c", "topic"]);
    f.write("one", "1\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "One"]);
    f.write("file", "topic\n");
    f.git(&["commit", "-am", "Two"]);
    f.git(&["switch", "main"]);
    f.write("file", "main\n");
    f.git(&["commit", "-am", "Main"]);
    f.git(&["switch", "topic"]);
    fs::write(f.home().join("deny"), "").unwrap();
    let t = planned(f);
    let c = Cancellation::default();
    let s = t.snapshot().await;
    let series = t.git.series(&s, &commit_id(&t, "main"), &c).await.unwrap();
    assert!(t.execute(Action::Rebase(series)).await.unwrap().paused);
    fs::remove_file(t.f.home().join("deny")).unwrap();
    let r = t.execute(Action::Integrate(Integration::Continue)).await;
    assert!(r.unwrap().paused);
    t.f.write("file", "both\n");
    t.f.git(&["add", "file"]);
    let r = t.execute(Action::Integrate(Integration::Continue)).await;
    assert!(r.unwrap().verified);
    let log = t.f.git(&["log", "--format=%s", "topic"]);
    assert_eq!(String::from_utf8(log).unwrap(), "Two\nOne\nMain\nBase\n");
}

#[tokio::test]
async fn a_rebase_of_a_branch_that_head_spells_differently_can_be_aborted() {
    let f = plain(&[("file", "base\n")]);
    if !f.root.join("FILE").exists() {
        return;
    }
    f.git(&["switch", "-c", "topic"]);
    f.write("file", "topic\n");
    f.git(&["commit", "-am", "One"]);
    f.git(&["switch", "main"]);
    f.write("file", "main\n");
    f.git(&["commit", "-am", "Main"]);
    f.git(&["checkout", "TOPIC"]);
    let t = planned(f);
    let c = Cancellation::default();
    let s = t.snapshot().await;
    let series = t.git.series(&s, &commit_id(&t, "main"), &c).await.unwrap();
    assert!(t.execute(Action::Rebase(series)).await.unwrap().paused);
    let r = t.execute(Action::Integrate(Integration::Abort)).await;
    assert!(r.unwrap().verified);
    let head = t.snapshot().await.status.head.clone();
    assert_eq!(head.unwrap().label(), "topic");
    t.f.git(&["checkout", "TOPIC"]);
    let topic = t.branch("topic").await;
    let edit = arbor_app::operations::ReferenceEdit::Rename(topic, "other".into());
    let error = t.execute(Action::Reference(edit)).await.unwrap_err();
    assert!(error.to_string().contains("other letters"), "{error}");
}

/// The server still has what it had. Nothing is left to verify.
#[tokio::test]
async fn a_refused_push_can_be_repeated() {
    use arbor_app::operations::Transfer;
    let f = plain(&[("file", "base\n")]);
    let server = f.home().join("server.git");
    let url = server.to_str().unwrap();
    f.git(&["init", "--bare", url]);
    f.git(&["remote", "add", "origin", url]);
    f.git(&["push", "-u", "origin", "main"]);
    f.git(&["commit", "--allow-empty", "-m", "Next"]);
    let hooks = [
        (f.root.join(".git/hooks/pre-push"), "pre-push hook"),
        (
            server.join("hooks/pre-receive"),
            "pre-receive hook declined",
        ),
    ];
    let t = Test::new(f);
    let push = async || {
        let s = t.snapshot().await;
        let c = Cancellation::default();
        let plan = t.git.prepare(&s, Transfer::Push, "origin", &c).await;
        t.execute(Action::Transfer(plan.unwrap())).await
    };
    for (hook, reason) in hooks {
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        let error = push().await.unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
        assert!(!error.contains("Verify Remote"), "{error}");
        assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Failed");
        fs::remove_file(&hook).unwrap();
    }
    assert!(push().await.unwrap().verified);
}

#[tokio::test]
async fn a_publish_stops_before_the_tracking_branch_gets_another_name() {
    use arbor_app::operations::Transfer;
    let f = plain(&[("file", "base\n")]);
    if !f.root.join("FILE").exists() {
        return;
    }
    let server = f.home().join("server.git");
    let url = server.to_str().unwrap();
    f.git(&["init", "--bare", url]);
    f.git(&["remote", "add", "origin", url]);
    f.git(&["push", url, "main:Feature/b"]);
    f.git(&["fetch", "origin"]);
    f.git(&["switch", "-c", "feature/x"]);
    let t = Test::new(f);
    let s = t.snapshot().await;
    let c = Cancellation::default();
    let plan = t.git.prepare(&s, Transfer::Publish, "origin", &c).await;
    let r = t.execute(Action::Transfer(plan.unwrap())).await;
    let error = r.unwrap_err().to_string();
    assert!(error.contains("origin/Feature already exists"), "{error}");
    let sent = t.f.git(&["ls-remote", "origin", "refs/heads/feature/x"]);
    assert!(sent.is_empty());
}

#[tokio::test]
async fn an_unusual_remote_does_not_hide_the_others() {
    use arbor_app::operations::{ReferenceEdit, Remote};
    let f = plain(&[("file", "base\n")]);
    let server = f.home().join("server.git");
    let url = server.to_str().unwrap();
    f.git(&["init", "--bare", url]);
    f.git(&["remote", "add", "origin", url]);
    f.git(&["remote", "add", "backup", "../elsewhere.git"]);
    f.git(&["remote", "add", "team/fork", url]);
    let t = Test::new(f);
    let c = Cancellation::default();
    let (list, others) = t.git.remote_list(&t.repo, &c).await.unwrap();
    assert!(list.len() == 1 && list[0].name == "origin");
    let s = t.snapshot().await;
    let id = commit_id(&t, "main");
    let query = arbor_app::Query::PushHosts(s, "v1".into(), id);
    let hosts = arbor_app::GitRead::read(&t.git, query, c.clone()).await;
    let Ok(arbor_app::Answer::PushHosts(.., hosts)) = hosts else {
        panic!("no destinations for a tag")
    };
    assert_eq!(hosts, [("origin".to_owned(), url.to_owned())]);
    assert_eq!(others, ["backup", "team/fork"]);
    let origin = Remote {
        name: "origin".into(),
        fetch: url.into(),
        push: None,
    };
    for edit in [
        ReferenceEdit::RemoteAdd("third".into(), url.into()),
        ReferenceEdit::RemoteRename(origin, "server".into()),
    ] {
        t.execute(Action::Reference(edit)).await.unwrap();
    }
    let (list, others) = t.git.remote_list(&t.repo, &c).await.unwrap();
    assert_eq!((list.len(), others.len()), (2, 2));
}

#[tokio::test]
async fn leaving_a_detached_head_keeps_commits_that_no_branch_has() {
    for (held, new) in [(false, false), (false, true), (true, false)] {
        let f = plain(&[("file", "base\n")]);
        f.git(&["checkout", "--detach"]);
        f.git(&["commit", "--allow-empty", "-m", "Only here"]);
        if held {
            f.git(&["tag", "kept"]);
        }
        let t = Test::new(f);
        let left = commit_id(&t, "HEAD");
        let tip = commit_id(&t, "main");
        let action = if new {
            Action::Branch {
                name: "other".into(),
                start: Some(tip),
                switch: true,
            }
        } else {
            Action::Switch {
                branch: "main".into(),
                tip,
            }
        };
        let r = t.execute(action).await.unwrap();
        assert_eq!(r.summary.contains(left.short()), !held, "{}", r.summary);
        let kept = t.db.archives(&t.repo).unwrap();
        assert_eq!(kept.iter().any(|a| a.oid.as_ref() == Some(&left)), !held);
    }
}

/// Each commit changes its own line. Another order or a gap is no surprise.
#[tokio::test]
async fn a_rebase_can_reorder_drop_and_skip_commits_of_one_file() {
    use arbor_domain::rebase::Verb;
    let text = |v: [&str; 3]| {
        let gap = "1\n2\n3\n4\n5\n";
        format!("{}\n{gap}{}\n{gap}{}\n", v[0], v[1], v[2])
    };
    for (case, onto, titles) in [
        ("reorder", "main~1", "Three\nOne\nTwo\nBase\n"),
        ("reorder", "main", "Three\nOne\nTwo\nMain\nBase\n"),
        ("drop", "main~1", "Three\nTwo\nBase\n"),
        ("drop", "main", "Three\nTwo\nMain\nBase\n"),
        ("skip", "main", "Three\nTwo\nMain\nBase\n"),
    ] {
        let base = text(["a", "b", "c"]);
        let f = plain(&[("file", &base), ("other", "base\n")]);
        f.git(&["switch", "-c", "topic"]);
        if case == "skip" {
            f.write("other", "topic\n");
        }
        for (title, lines) in [
            ("One", ["A", "b", "c"]),
            ("Two", ["A", "B", "c"]),
            ("Three", ["A", "B", "C"]),
        ] {
            f.write("file", text(lines));
            f.git(&["commit", "-am", title]);
        }
        f.git(&["switch", "main"]);
        f.write("other", "main\n");
        f.git(&["commit", "-am", "Main"]);
        f.git(&["switch", "topic"]);
        let t = planned(f);
        let c = Cancellation::default();
        let s = t.snapshot().await;
        let mut series = t.git.series(&s, &commit_id(&t, onto), &c).await.unwrap();
        match case {
            "reorder" => series.steps.swap(0, 1),
            "drop" => series.steps[0].verb = Verb::Drop,
            _ => {}
        }
        let mut r = t.execute(Action::Rebase(series)).await.unwrap();
        if case == "skip" {
            assert!(r.paused);
            r = t
                .execute(Action::Integrate(Integration::Skip))
                .await
                .unwrap();
        }
        assert!(r.verified && !r.paused, "{case} {onto}");
        assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Applied");
        let log = t.f.git(&["log", "--format=%s", "topic"]);
        assert_eq!(String::from_utf8(log).unwrap(), titles, "{case} {onto}");
        let first = if case == "reorder" { "A" } else { "a" };
        let file = fs::read_to_string(t.f.root.join("file")).unwrap();
        assert_eq!(file, text([first, "B", "C"]));
    }
}

#[tokio::test]
async fn a_rebase_is_confirmed_beside_a_new_untracked_file() {
    let t = paused_plan(false).await;
    let c = Cancellation::default();
    let (s, change) = conflict_of(&t).await;
    let file = Arc::new(t.git.whole_conflict(&s, &change, &c).await.unwrap());
    let choice = arbor_domain::conflict::WholeChoice::Right;
    t.execute(Action::ResolveFile(file, choice)).await.unwrap();
    t.f.write("retry.rs.orig", "left by a merge tool\n");
    let r = t.execute(Action::Integrate(Integration::Continue)).await;
    assert!(r.unwrap().verified);
    assert!(t.f.root.join("retry.rs.orig").exists());
}

/// As after `git checkout MAIN`. Git looks for settings under that name.
#[tokio::test]
async fn a_branch_that_head_spells_differently_keeps_its_upstream() {
    use arbor_app::operations::Transfer;
    let f = plain(&[("file", "base\n")]);
    if !f.root.join("FILE").exists() {
        return;
    }
    let server = f.home().join("server.git");
    let url = server.to_str().unwrap();
    f.git(&["init", "--bare", "-b", "main", url]);
    f.git(&["remote", "add", "origin", url]);
    f.git(&["push", "-u", "origin", "main"]);
    f.git(&["switch", "-c", "other"]);
    f.git(&["checkout", "MAIN"]);
    f.git(&["commit", "--allow-empty", "-m", "Next"]);
    let t = Test::new(f);
    let s = t.snapshot().await;
    assert_eq!(s.status.upstream.as_deref(), Some(&b"origin/main"[..]));
    assert_eq!(s.status.divergence, Some((1, 0)));
    let c = Cancellation::default();
    let plan = t.git.prepare(&s, Transfer::Push, "origin", &c).await;
    let r = t.execute(Action::Transfer(plan.unwrap())).await;
    assert!(r.unwrap().verified);
}

#[tokio::test]
async fn remotes_that_differ_only_by_letter_case_are_refused() {
    use arbor_app::operations::{ReferenceEdit, Remote};
    let f = plain(&[("file", "base\n")]);
    if !f.root.join("FILE").exists() {
        return;
    }
    let server = f.home().join("server.git");
    let url = server.to_str().unwrap();
    f.git(&["init", "--bare", url]);
    f.git(&["remote", "add", "origin", url]);
    for fetched in [false, true] {
        if fetched {
            f.git(&["push", "origin", "main"]);
        }
        let origin = Remote {
            name: "origin".into(),
            fetch: url.into(),
            push: None,
        };
        let repo = Arc::new(inspect(&f.root).unwrap());
        let git = Runner::isolated(f.home()).unwrap();
        let db = Arc::new(Database::open(&f.home().join("store")).unwrap());
        for edit in [
            ReferenceEdit::RemoteAdd("Origin".into(), url.into()),
            ReferenceEdit::RemoteRename(origin, "Origin".into()),
        ] {
            let c = Cancellation::default();
            let s = Arc::new(git.snapshot(repo.clone(), &c).await.unwrap());
            let plan = Plan::new(s, Action::Reference(edit));
            let error = git.execute(plan, db.clone()).await.unwrap_err();
            assert!(error.to_string().contains("ignores letter case"), "{error}");
        }
        assert_eq!(f.git(&["remote"]), b"origin\n");
    }
}

/// Git carries an edit over to the new name. A resolution can need more files
/// than the conflicting one.
#[tokio::test]
async fn a_rebase_is_confirmed_across_renames_and_wider_resolutions() {
    let body = "1\n2\n3\n4\n5\n6\n7\n8\n";
    for case in [
        "base renames",
        "topic renames",
        "swapped",
        "folded",
        "resolved",
    ] {
        let f = plain(&[("src/a.rs", body), ("other", "base\n")]);
        f.git(&["switch", "-c", "topic"]);
        let edited = body.replace("2\n", "two\n");
        match case {
            "topic renames" => {
                f.git(&["mv", "src/a.rs", "src/b.rs"]);
                f.git(&["commit", "-m", "Move"]);
            }
            "swapped" => {
                f.git(&["mv", "src/a.rs", "src/b.rs"]);
                f.git(&["commit", "-m", "Move"]);
                f.write("src/b.rs", &edited);
                f.git(&["commit", "-am", "Edit"]);
            }
            _ => {
                f.write("src/a.rs", &edited);
                f.git(&["commit", "-am", "Edit"]);
                f.write("src/a.rs", edited.replace("7\n", "seven\n"));
                f.git(&["commit", "-am", "More"]);
            }
        }
        f.git(&["switch", "main"]);
        match case {
            "base renames" | "folded" => {
                f.git(&["mv", "src/a.rs", "src/new.rs"]);
            }
            "topic renames" => f.write("src/a.rs", body.replace("8\n", "eight\n")),
            "resolved" => f.write("src/a.rs", body.replace("2\n", "zwei\n")),
            _ => f.write("other", "main\n"),
        }
        f.git(&["commit", "-am", "Main"]);
        f.git(&["switch", "topic"]);
        let t = planned(f);
        let c = Cancellation::default();
        let s = t.snapshot().await;
        let mut series = t.git.series(&s, &commit_id(&t, "main"), &c).await.unwrap();
        match case {
            "swapped" => series.steps.swap(0, 1),
            "folded" => series.steps[1].verb = arbor_domain::rebase::Verb::Fixup,
            _ => {}
        }
        let mut r = t.execute(Action::Rebase(series)).await.unwrap();
        if case == "resolved" {
            assert!(r.paused);
            t.f.write("src/a.rs", &edited);
            t.f.write("src/helper.rs", "needed by the resolution\n");
            t.f.git(&["add", "src"]);
            r = t
                .execute(Action::Integrate(Integration::Continue))
                .await
                .unwrap();
        }
        assert!(r.verified && !r.paused, "{case}: {}", r.summary);
        assert_eq!(t.db.activity(&t.repo).unwrap()[0].phase, "Applied");
    }
}

/// The user approved one tree for each resolution. That has to outlast another
/// pause, and nothing may change the commit afterwards.
#[tokio::test]
async fn a_rebase_compares_each_resolution_with_the_files_that_were_approved() {
    for tampered in [false, true] {
        let f = plain(&[("one", "base\n"), ("two", "base\n")]);
        f.git(&["switch", "-c", "topic"]);
        for name in ["one", "two"] {
            f.write(name, "topic\n");
            f.git(&["commit", "-am", name]);
        }
        f.git(&["switch", "main"]);
        f.write("one", "main\n");
        f.write("two", "main\n");
        f.git(&["commit", "-am", "Main"]);
        f.git(&["switch", "topic"]);
        let t = planned(f);
        let c = Cancellation::default();
        let s = t.snapshot().await;
        let series = t.git.series(&s, &commit_id(&t, "main"), &c).await.unwrap();
        assert!(t.execute(Action::Rebase(series)).await.unwrap().paused);
        // Another file than Git expects, so only the approval explains it.
        t.f.write("one", "both\n");
        t.f.write("helper", "needed by one\n");
        t.f.git(&["add", "one", "helper"]);
        let r = t.execute(Action::Integrate(Integration::Continue)).await;
        assert!(r.unwrap().paused);
        if tampered {
            // Runs once Git has finished, and keeps message and author.
            let hook = t.f.root.join(".git/hooks/post-rewrite");
            fs::create_dir_all(hook.parent().unwrap()).unwrap();
            let script = "#!/bin/sh\nrm \"$0\"\necho hook > two\ngit add two\ngit commit --quiet --amend --no-edit\n";
            fs::write(&hook, script).unwrap();
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }
        t.f.write("two", "both\n");
        t.f.git(&["add", "two"]);
        let r = t.execute(Action::Integrate(Integration::Continue)).await;
        if tampered {
            let error = r.unwrap_err().to_string();
            assert!(error.contains("differs from the staged files"), "{error}");
        } else {
            assert!(r.unwrap().verified);
            let log = t.db.activity(&t.repo).unwrap();
            let rows = &log[0].replay.as_ref().unwrap().rows;
            let commits: Vec<_> = rows.iter().map(|row| row.rewritten.clone()).collect();
            let expected = ["HEAD~1", "HEAD"].map(|rev| Some(commit_id(&t, rev)));
            assert_eq!(commits, expected);
        }
    }
}

/// Git moves only the recorded commit. The folder follows with a separate
/// command, so it always looks changed after such a step.
#[tokio::test]
async fn a_moved_submodule_blocks_neither_abort_nor_a_finished_rebase() {
    for (step, conflict) in [("rebase", false), ("rebase", true), ("merge", true)] {
        let f = plain(&[("file", "base\n")]);
        let library = f.home().join("library");
        let path = library.to_str().unwrap();
        f.git(&["init", "-b", "main", path]);
        let commit = |title: &str| {
            let name = "user.name=Library";
            let mail = "user.email=library@example.invalid";
            let args = ["-C", path, "-c", name, "-c", mail, "commit"];
            f.git(&[&args[..], &["--allow-empty", "-m", title]].concat());
        };
        commit("First");
        let allow = ["-c", "protocol.file.allow=always"];
        f.git(&[&allow[..], &["submodule", "add", path, "lib"]].concat());
        f.git(&["commit", "-m", "Add library"]);
        f.git(&["switch", "-c", "topic"]);
        f.write("topic", "1\n");
        f.write("file", if conflict { "topic\n" } else { "base\n" });
        f.git(&["add", "."]);
        f.git(&["commit", "-m", "Topic"]);
        f.git(&["switch", "main"]);
        commit("Second");
        let lib = f.root.join("lib");
        let lib = lib.to_str().unwrap();
        let first = f.git(&["-C", lib, "rev-parse", "HEAD"]);
        let first = String::from_utf8(first).unwrap();
        f.git(
            &[
                &["-C", lib],
                &allow[..],
                &["pull", "--quiet", "origin", "main"],
            ]
            .concat(),
        );
        f.write("file", if conflict { "main\n" } else { "base\n" });
        f.git(&["commit", "-am", "Move library"]);
        f.git(&["switch", "topic"]);
        f.git(&["-C", lib, "checkout", "--quiet", first.trim()]);
        let t = planned(f);
        let c = Cancellation::default();
        let main = commit_id(&t, "main");
        let start = if step == "rebase" {
            let s = t.snapshot().await;
            Action::Rebase(t.git.series(&s, &main, &c).await.unwrap())
        } else {
            t.merge(&main, "Merge main").await
        };
        let r = t.execute(start).await.unwrap();
        assert_eq!(r.paused, conflict, "{}", r.summary);
        if conflict {
            t.f.write("file", "both\n");
            t.f.git(&["add", "file"]);
            let r = t.execute(Action::Integrate(Integration::Abort)).await;
            assert!(r.unwrap().verified, "{step}");
        }
        let log = t.f.git(&["log", "-1", "--format=%s"]);
        assert_eq!(log, b"Topic\n");
        let phase = t.db.activity(&t.repo).unwrap()[0].phase.clone();
        assert_eq!(phase, "Applied");
    }
}

/// Git passes on what a pre-push hook prints.
#[tokio::test]
async fn a_push_is_judged_by_its_result_not_by_the_output_of_a_hook() {
    use arbor_app::operations::Transfer;
    let f = plain(&[("file", "base\n")]);
    let server = f.home().join("server.git");
    let url = server.to_str().unwrap();
    f.git(&["init", "--bare", url]);
    f.git(&["remote", "add", "origin", url]);
    let hook = f.root.join(".git/hooks/pre-push");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let t = Test::new(f);
    for (kind, script, reason) in [
        (Transfer::Publish, "printf 'M\\tfile\\n \\tnoise\\n'", None),
        (Transfer::Push, "head -c 3000000 /dev/zero", None),
        (
            Transfer::Push,
            "head -c 200000 /dev/zero >&2; exit 1",
            Some("pre-push hook"),
        ),
    ] {
        fs::write(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        t.f.git(&["commit", "--allow-empty", "-m", "Next"]);
        let s = t.snapshot().await;
        let c = Cancellation::default();
        let plan = t.git.prepare(&s, kind, "origin", &c).await.unwrap();
        let r = t.execute(Action::Transfer(plan)).await;
        match reason {
            None => assert!(r.unwrap().verified, "{script}"),
            Some(reason) => {
                let error = r.unwrap_err().to_string();
                assert!(error.contains(reason), "{error}");
            }
        }
    }
}

/// Refused, but the branch on the server is not what it was. That needs a look.
#[tokio::test]
async fn a_refused_push_stays_uncertain_if_the_remote_changed_meanwhile() {
    use arbor_app::operations::Transfer;
    let f = plain(&[("file", "base\n")]);
    let server = f.home().join("server.git");
    let url = server.to_str().unwrap();
    f.git(&["init", "--bare", url]);
    f.git(&["remote", "add", "origin", url]);
    f.git(&["push", "-u", "origin", "main"]);
    f.git(&["push", url, "main:refs/heads/other"]);
    f.git(&["commit", "--allow-empty", "-m", "Next"]);
    let hook = f.root.join(".git/hooks/pre-push");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let script = format!(
        "#!/bin/sh\nunset GIT_DIR\ncd '{url}' || exit 1\nnew=$(git -c user.name=Peer -c user.email=peer@example.invalid commit-tree -p main -m Peer 'main^{{tree}}')\ngit update-ref refs/heads/main \"$new\"\nexit 1\n"
    );
    fs::write(&hook, script).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let t = Test::new(f);
    let s = t.snapshot().await;
    let c = Cancellation::default();
    let plan = t.git.prepare(&s, Transfer::Push, "origin", &c).await;
    let r = t.execute(Action::Transfer(plan.unwrap())).await;
    let error = r.unwrap_err().to_string();
    assert!(error.contains("Verify Remote"), "{error}");
    let phase = t.db.activity(&t.repo).unwrap()[0].phase.clone();
    assert_eq!(phase, "Uncertain");
}

#[tokio::test]
async fn worktrees_follow_the_letter_case_rules_for_branches() {
    use arbor_app::operations::TreeAction::{Attach, Remove};
    use arbor_app::store::{Local, Store};
    let f = plain(&[("file", "base\n")]);
    if !f.root.join("FILE").exists() {
        return;
    }
    f.git(&["branch", "used"]);
    let t = Test::new(f);
    let c = Cancellation::default();
    let home = t.f.home().canonicalize().unwrap();
    // HEAD of that worktree keeps the other spelling.
    let path = home.join("tree");
    t.f.git(&["worktree", "add", path.to_str().unwrap(), "USED"]);
    let other = Arc::new(inspect(&path).unwrap());
    t.db.library(Local::Remember(other, true)).unwrap();
    let trees = t.git.trees(&t.repo, &c).await.unwrap();
    let tree = trees.into_iter().find(|tree| tree.path == path).unwrap();
    let r = t.execute(Action::Tree(Remove(tree))).await;
    assert!(r.unwrap().verified && !path.exists());
    // Someone else's pair of branches.
    t.f.git(&["branch", "topic"]);
    t.f.git(&["pack-refs", "--all"]);
    t.f.git(&["update-ref", "refs/heads/Topic", "main"]);
    let tip = commit_id(&t, "main");
    let attach = Attach(home.join("second"), "topic".into(), tip);
    let error = t.execute(Action::Tree(attach)).await.unwrap_err();
    assert!(error.to_string().contains("only by letter case"), "{error}");
}

#[tokio::test]
async fn checking_out_a_remote_branch_keeps_a_detached_commit() {
    let f = plain(&[("file", "base\n")]);
    f.git(&["update-ref", "refs/remotes/origin/work", "main"]);
    let mapping = "+refs/heads/*:refs/remotes/origin/*";
    f.git(&["config", "remote.origin.fetch", mapping]);
    f.git(&[
        "config",
        "remote.origin.url",
        "https://example.invalid/work.git",
    ]);
    f.git(&["checkout", "--detach"]);
    f.git(&["commit", "--allow-empty", "-m", "Only here"]);
    let t = Test::new(f);
    let left = commit_id(&t, "HEAD");
    let track = Action::Track {
        local: "work".into(),
        upstream: "origin/work".into(),
        tip: commit_id(&t, "main"),
        checkout: true,
    };
    let r = t.execute(track).await.unwrap();
    assert!(r.summary.contains(left.short()), "{}", r.summary);
    let kept = t.db.archives(&t.repo).unwrap();
    assert!(kept.iter().any(|a| a.oid.as_ref() == Some(&left)));
}

/// `lib` is a submodule on main and an ordinary file on topic, or the reverse.
/// Git deletes the folder of a submodule to put a file there.
fn module_and_file(module_on_main: bool) -> Fixture {
    let f = plain(&[("file", "base\n")]);
    let library = f.home().join("library");
    let path = library.to_str().unwrap();
    f.git(&["init", "-b", "main", path]);
    let user = ["-c", "user.name=Library", "-c"];
    let mail = "user.email=library@example.invalid";
    let args = [&["-C", path], &user[..], &[mail, "commit"]].concat();
    f.git(&[&args[..], &["--allow-empty", "-m", "First"]].concat());
    let allow = ["-c", "protocol.file.allow=always", "submodule"];
    let add = |place: &str| {
        f.git(&["switch", place]);
        f.git(&[&allow[..], &["add", path, "lib"]].concat());
        f.write("file", format!("{place}\n"));
        f.git(&["add", "."]);
        f.git(&["commit", "-m", "Module"]);
    };
    f.git(&["branch", "topic"]);
    let (module, file) = if module_on_main {
        ("main", "topic")
    } else {
        ("topic", "main")
    };
    add(module);
    fs::remove_dir_all(f.root.join("lib")).unwrap();
    f.git(&["switch", "--force", file]);
    let _ = fs::remove_dir_all(f.root.join("lib"));
    f.write("lib", "plain\n");
    f.write("file", format!("{file}\n"));
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "File"]);
    f
}
fn fill_module(f: &Fixture) {
    let allow = ["-c", "protocol.file.allow=always", "submodule"];
    f.git(&[&allow[..], &["update", "--init", "--quiet"]].concat());
    f.write("lib/mine", "only here\n");
}

#[tokio::test]
async fn nothing_replaces_the_folder_of_a_filled_submodule() {
    for step in ["switch", "branch", "merge", "pick", "rebase"] {
        let f = module_and_file(true);
        // Arbor does not rebase main itself.
        f.git(&["switch", "-c", "work", "main"]);
        fill_module(&f);
        let t = planned(f);
        let topic = commit_id(&t, "topic");
        let c = Cancellation::default();
        let error = match step {
            "switch" => {
                let branch = "topic".into();
                t.execute(Action::Switch { branch, tip: topic }).await
            }
            "branch" => {
                let name = "new".into();
                let start = Some(topic);
                let switch = true;
                t.execute(Action::Branch {
                    name,
                    start,
                    switch,
                })
                .await
            }
            "merge" => t.execute(t.merge(&topic, "Merge").await).await,
            "pick" => t.execute(t.change(ChangeKind::Pick, &topic).await).await,
            _ => {
                let s = t.snapshot().await;
                let series = t.git.series(&s, &topic, &c).await.unwrap();
                t.execute(Action::Rebase(series)).await
            }
        };
        let kept = fs::read_to_string(t.f.root.join("lib/mine"));
        assert_eq!(kept.unwrap(), "only here\n", "{step}");
        // A conflict leaves the folder in place. Everything else is refused.
        if let Err(error) = error {
            assert!(
                error.to_string().contains("is a submodule"),
                "{step}: {error}"
            );
        } else {
            assert_ne!(t.snapshot().await.operation, Operation::Idle, "{step}");
        }
    }
}

#[tokio::test]
async fn abort_keeps_work_where_a_submodule_and_a_file_trade_places() {
    for step in ["merge", "cherry-pick", "rebase"] {
        // The incoming commit brings the submodule. The user fills it.
        let f = module_and_file(true);
        f.git(&["switch", "topic"]);
        let out = f.command().args([step, "main"]).output().unwrap();
        assert!(!out.status.success());
        let _ = fs::remove_file(f.root.join("lib"));
        let library = f.home().join("library");
        fs::create_dir_all(f.root.join("lib")).unwrap();
        let from = library.to_str().unwrap();
        let _ = f.command().args(["clone", from, "lib"]).output().unwrap();
        f.write("lib/mine", "only here\n");
        f.write("file", "both\n");
        f.git(&["add", "file"]);
        let t = Test::new(f);
        let r = t.execute(Action::Integrate(Integration::Abort)).await;
        let kept = fs::read_to_string(t.f.root.join("lib/mine"));
        assert_eq!(kept.unwrap(), "only here\n", "{step}: {:?}", r.err());

        // The incoming commit brings the file. The user edits it.
        let f = module_and_file(false);
        f.git(&["switch", "topic"]);
        let _ = fs::remove_dir_all(f.root.join("lib"));
        fs::create_dir(f.root.join("lib")).unwrap();
        let out = f.command().args([step, "main"]).output().unwrap();
        assert!(!out.status.success());
        let place = f.root.join("lib");
        if place.is_dir() {
            continue;
        }
        fs::write(&place, "edited during the pause\n").unwrap();
        f.write("file", "both\n");
        f.git(&["add", "file", "lib"]);
        let t = Test::new(f);
        let r = t.execute(Action::Integrate(Integration::Abort)).await;
        let saved = t.db.archives(&t.repo).unwrap();
        let copied = saved.iter().any(|a| {
            a.path.as_ref().is_some_and(|p| p.bytes() == b"lib")
                && t.db.read_copy(&t.repo, a.id).unwrap() == b"edited during the pause\n"
        });
        let there = fs::read(&place).is_ok_and(|v| v == b"edited during the pause\n");
        assert!(copied || there, "{step}: {:?}", r.map(|r| r.summary));
    }
}

/// Git accepts the folder of a submodule that a step adds, and a conflict in
/// the pointer alone changes no file.
#[tokio::test]
async fn abort_works_beside_a_new_submodule_and_a_conflict_in_its_pointer() {
    let f = plain(&[("file", "base\n")]);
    let library = f.home().join("library");
    let path = library.to_str().unwrap();
    f.git(&["init", "-b", "main", path]);
    let commit = |f: &Fixture, at: &str, title: &str| {
        let who = ["-c", "user.name=Library", "-c"];
        let mail = "user.email=library@example.invalid";
        let args = [&["-C", at], &who[..], &[mail, "commit"]].concat();
        f.git(&[&args[..], &["--allow-empty", "--quiet", "-m", title]].concat());
    };
    commit(&f, path, "First");
    f.git(&["switch", "-c", "topic"]);
    f.write("file", "topic\n");
    f.git(&["commit", "-am", "One"]);
    let allow = ["-c", "protocol.file.allow=always", "submodule"];
    f.git(&[&allow[..], &["add", path, "lib"]].concat());
    f.git(&["commit", "-m", "Two adds the module"]);
    f.git(&["switch", "main"]);
    f.write("file", "main\n");
    f.git(&["commit", "-am", "Main"]);
    f.git(&["switch", "topic"]);
    f.write("lib/mine", "only here\n");
    let out = f.command().args(["rebase", "main"]).output().unwrap();
    assert!(!out.status.success() && f.root.join("lib/mine").exists());
    f.write("file", "both\n");
    f.git(&["add", "file"]);
    let t = Test::new(f);
    let r = t.execute(Action::Integrate(Integration::Abort)).await;
    if let Err(error) = &r {
        // An untracked folder still has to be put aside by the user.
        assert!(error.to_string().contains("untracked"), "{error}");
        t.f.git(&["rebase", "--abort"]);
    }
    assert!(t.f.root.join("lib/mine").exists());

    // Both sides move the pointer to unrelated commits.
    let lib = t.f.root.join("lib");
    let lib = lib.to_str().unwrap();
    t.f.git(&["reset", "--hard", "--quiet"]);
    t.f.git(&["-C", lib, "checkout", "--quiet", "--detach"]);
    t.f.git(&["switch", "-c", "other"]);
    for branch in ["topic", "other"] {
        t.f.git(&["switch", branch]);
        t.f.git(&["-C", lib, "checkout", "--quiet", "main"]);
        t.f.git(&["-C", lib, "checkout", "--quiet", "--detach"]);
        commit(&t.f, lib, branch);
        t.f.git(&["commit", "-am", "Move the module"]);
    }
    let out = t.f.command().args(["merge", "topic"]).output().unwrap();
    assert!(!out.status.success());
    let r = t.execute(Action::Integrate(Integration::Abort)).await;
    assert!(r.unwrap().verified);
    assert!(t.f.root.join("lib/mine").exists());
}

fn library(f: &Fixture) -> String {
    let path = f.home().join("library").to_str().unwrap().to_owned();
    f.git(&["init", "-b", "main", &path]);
    library_commit(f, &path, "First");
    path
}
fn library_commit(f: &Fixture, at: &str, title: &str) {
    let name = "user.name=Library";
    let mail = "user.email=library@example.invalid";
    f.git(&[
        "-C",
        at,
        "-c",
        name,
        "-c",
        mail,
        "commit",
        "--allow-empty",
        "--quiet",
        "-m",
        title,
    ]);
}
fn submodule(f: &Fixture, args: &[&str]) {
    let allow = ["-c", "protocol.file.allow=always", "submodule", "--quiet"];
    f.git(&[&allow[..], args].concat());
}

/// Git removes the submodule along with the folder above it, or because its
/// name has other letters.
#[tokio::test]
async fn a_switch_keeps_a_submodule_below_a_folder_that_becomes_a_file() {
    for (place, file) in [
        ("vendor/lib", "vendor"),
        ("lib", "LIB"),
        ("vendor/lib", "VENDOR"),
    ] {
        let f = plain(&[("file", "base\n")]);
        if file != file.to_lowercase() && !f.root.join("FILE").exists() {
            continue;
        }
        f.git(&["switch", "-c", "topic"]);
        f.write(file, "plain\n");
        f.git(&["add", "."]);
        f.git(&["commit", "-m", "File"]);
        f.git(&["switch", "main"]);
        let url = library(&f);
        submodule(&f, &["add", &url, place]);
        f.git(&["commit", "-m", "Module"]);
        f.write(&format!("{place}/mine"), "only here\n");
        let t = Test::new(f);
        let tip = commit_id(&t, "topic");
        let branch = "topic".into();
        let error = t.execute(Action::Switch { branch, tip }).await.unwrap_err();
        assert!(error.to_string().contains("is a submodule"), "{error}");
        assert!(t.f.root.join(place).join("mine").exists(), "{file}");
    }
}

/// The conflict names only the submodule. A later commit puts a file there.
#[tokio::test]
async fn skip_keeps_a_submodule_that_a_later_step_replaces() {
    let f = plain(&[("file", "base\n")]);
    let url = library(&f);
    submodule(&f, &["add", &url, "lib"]);
    f.git(&["commit", "-m", "Module"]);
    let lib = f.root.join("lib").to_str().unwrap().to_owned();
    f.git(&["-C", &lib, "checkout", "--quiet", "--detach"]);
    f.git(&["branch", "topic"]);
    for branch in ["main", "topic"] {
        f.git(&["switch", branch]);
        f.git(&["-C", &lib, "checkout", "--quiet", "main"]);
        f.git(&["-C", &lib, "checkout", "--quiet", "--detach"]);
        library_commit(&f, &lib, branch);
        f.git(&["commit", "-am", branch]);
    }
    f.git(&["rm", "--quiet", "--force", "lib"]);
    f.write("lib", "plain\n");
    f.git(&["add", "lib"]);
    f.git(&["commit", "-m", "File"]);
    let rebase = f.command().args(["rebase", "main"]).output().unwrap();
    assert!(!rebase.status.success());
    let _ = fs::remove_file(f.root.join("lib"));
    f.write("lib/mine", "only here\n");
    let t = Test::new(f);
    let r = t.execute(Action::Integrate(Integration::Skip)).await;
    assert!(r.unwrap_err().to_string().contains("is a submodule"));
    assert!(t.f.root.join("lib/mine").exists());
}

#[tokio::test]
async fn abort_works_after_a_submodule_was_moved_or_filled_during_the_pause() {
    // The incoming commit moves the submodule. Its old folder is left.
    let f = plain(&[("file", "base\n")]);
    let url = library(&f);
    submodule(&f, &["add", &url, "lib"]);
    f.git(&["commit", "-m", "Module"]);
    f.git(&["switch", "-c", "topic"]);
    fs::create_dir(f.root.join("libs")).unwrap();
    f.git(&["mv", "lib", "libs/lib"]);
    f.write("file", "topic\n");
    f.git(&["commit", "-am", "Move"]);
    f.git(&["switch", "main"]);
    submodule(&f, &["update", "--init"]);
    let _ = fs::remove_dir_all(f.root.join("libs"));
    f.write("file", "main\n");
    f.git(&["commit", "-am", "Main"]);
    let t = Test::new(f);
    let topic = commit_id(&t, "topic");
    let merge = t.merge(&topic, "Merge").await;
    assert!(t.execute(merge).await.unwrap().paused);
    let r = t.execute(Action::Integrate(Integration::Abort)).await;
    assert!(r.unwrap().verified);

    // The new base adds the submodule. The user fills it to build.
    let f = plain(&[("file", "base\n")]);
    let url = library(&f);
    f.git(&["switch", "-c", "topic"]);
    f.write("file", "topic\n");
    f.git(&["commit", "-am", "Topic"]);
    f.git(&["switch", "main"]);
    submodule(&f, &["add", &url, "lib"]);
    f.write("file", "main\n");
    f.git(&["commit", "-am", "Module"]);
    f.git(&["switch", "topic"]);
    fs::remove_dir_all(f.root.join("lib")).unwrap();
    let t = planned(f);
    let c = Cancellation::default();
    let s = t.snapshot().await;
    let series = t.git.series(&s, &commit_id(&t, "main"), &c).await.unwrap();
    assert!(t.execute(Action::Rebase(series)).await.unwrap().paused);
    submodule(&t.f, &["update", "--init"]);
    let r = t.execute(Action::Integrate(Integration::Abort)).await;
    assert!(r.unwrap().verified);
    assert!(t.f.root.join("lib/.git").exists());
}

/// A repository whose `main` is on a server, on a new branch with two commits.
fn unpublished_topic() -> (Fixture, String) {
    let f = plain(&[("file", "base\n")]);
    let url = f.home().join("server.git").to_str().unwrap().to_owned();
    f.git(&["init", "--bare", "-b", "main", &url]);
    f.git(&["remote", "add", "origin", &url]);
    f.git(&["push", "origin", "main"]);
    f.git(&["switch", "--no-track", "-c", "topic"]);
    for name in ["one", "two"] {
        f.write(name, name);
        f.git(&["add", name]);
        f.git(&["commit", "-m", name]);
    }
    (f, url)
}

async fn rewrite_evidence(
    t: &Test,
) -> Result<Option<arbor_app::operations::RemoteEvidence>, String> {
    use arbor_app::{Answer, GitRead, Query};
    let s = t.snapshot().await;
    let base = arbor_domain::Oid::parse(t.f.git(&["rev-parse", "main"]).trim_ascii()).unwrap();
    let read = |q| t.git.read(q, Cancellation::default());
    let amend = match read(Query::Amend(s.clone())).await {
        Ok(Answer::Amend(.., evidence)) => Ok(evidence),
        Ok(_) => panic!("Wrong answer"),
        Err(e) => Err(e.to_string()),
    };
    let rebase = match read(Query::Series(s, base)).await {
        Ok(Answer::Series(.., evidence)) => Ok(evidence),
        Ok(_) => panic!("Wrong answer"),
        Err(e) => Err(e.to_string()),
    };
    assert_eq!(amend, rebase);
    amend
}

#[tokio::test]
async fn commits_unknown_to_every_remote_can_be_rewritten_without_an_upstream() {
    let (f, _) = unpublished_topic();
    let t = Test::new(f);
    // Neither a push nor an empty list shows when the remote was last read.
    let list = t.f.root.join(".git/FETCH_HEAD");
    fs::write(&list, "").unwrap();
    let evidence = rewrite_evidence(&t).await.unwrap().unwrap();
    assert_eq!(evidence.fetched, None);
    assert!(evidence.doubt.is_none() && !evidence.several_remotes && !evidence.untracked);
    t.f.git(&["fetch", "origin"]);
    let evidence = rewrite_evidence(&t).await.unwrap().unwrap();
    let written = fs::metadata(&list).unwrap().modified().unwrap();
    assert_eq!(evidence.fetched, Some(written));
    assert!(!evidence.one_branch);

    let r = t
        .execute(Action::Amend {
            reviewed: staged(&t.git, &t.repo).await,
            message: "Amended".into(),
        })
        .await
        .unwrap();
    assert!(r.verified);
}

#[tokio::test]
async fn commits_that_a_remote_is_known_to_have_are_never_rewritten() {
    use arbor_app::operations::Doubt;
    let (f, url) = unpublished_topic();
    f.git(&["push", "-u", "origin", "topic"]);
    let t = Test::new(f);
    let tip = String::from_utf8(t.f.git(&["rev-parse", "HEAD"])).unwrap();
    let tip = tip.trim().to_owned();
    let refused = async |t: &Test| {
        let error = rewrite_evidence(t).await.unwrap_err();
        assert!(error.contains("tag or remote"), "{error}");
        let amend = Action::Amend {
            reviewed: staged(&t.git, &t.repo).await,
            message: "Amended".into(),
        };
        t.execute(amend).await.unwrap_err();
        assert_eq!(t.f.git(&["rev-parse", "HEAD"]).trim_ascii(), tip.as_bytes());
    };
    refused(&t).await;
    // The upstream does not have to be the branch that contains them.
    t.f.git(&["branch", "--unset-upstream"]);
    refused(&t).await;
    t.f.git(&["branch", "--set-upstream-to=origin/main"]);
    refused(&t).await;

    // Only the settings still say that the branch was published.
    t.f.git(&["branch", "--set-upstream-to=origin/topic"]);
    t.f.git(&["update-ref", "-d", "refs/remotes/origin/topic"]);
    let evidence = rewrite_evidence(&t).await.unwrap().unwrap();
    let follows = Doubt::Follows {
        branch: "topic".into(),
        remote: Some("origin".into()),
    };
    assert_eq!(evidence.doubt, Some(follows));

    // Scheduled maintenance and custom mappings store branches elsewhere.
    t.f.git(&["update-ref", "refs/prefetch/remotes/origin/topic", &tip]);
    refused(&t).await;
    t.f.git(&["update-ref", "-d", "refs/prefetch/remotes/origin/topic"]);
    t.f.git(&["update-ref", "refs/review/origin/7", &tip]);
    assert!(rewrite_evidence(&t).await.is_ok());
    let mapping = "+refs/pull/*/head:refs/review/origin/*";
    t.f.git(&["config", "--add", "remote.origin.fetch", mapping]);
    refused(&t).await;
    t.f.git(&["update-ref", "-d", "refs/review/origin/7"]);
    t.f.git(&[
        "config",
        "--add",
        "remote.origin.fetch",
        "^refs/heads/private",
    ]);
    t.f.git(&["remote", "add", "backup", &url]);
    let evidence = rewrite_evidence(&t).await.unwrap().unwrap();
    assert!(evidence.several_remotes);
}

/// The settings that these commands leave behind say too little for a tracking
/// branch, so Arbor must not claim that nothing was published.
#[tokio::test]
async fn branches_without_a_visible_remote_copy_are_not_called_unpublished() {
    use arbor_app::operations::Doubt;
    let (f, url) = unpublished_topic();
    // As in a clone made with --single-branch.
    let only_main = "+refs/heads/main:refs/remotes/origin/main";
    f.git(&["config", "remote.origin.fetch", only_main]);
    let t = Test::new(f);
    t.f.git(&["fetch", "origin"]);
    let evidence = async || rewrite_evidence(&t).await.unwrap().unwrap();
    assert!(evidence().await.untracked && evidence().await.doubt.is_none());
    t.f.git(&["push", "-u", "origin", "topic"]);
    t.f.git(&["update-ref", "-d", "refs/remotes/origin/topic"]);
    let follows = |branch: &str, remote: Option<&str>| {
        Some(Doubt::Follows {
            branch: branch.into(),
            remote: remote.map(Into::into),
        })
    };
    assert_eq!(evidence().await.doubt, follows("topic", Some("origin")));
    // A clone made with --bare has no mapping at all.
    t.f.git(&["config", "--unset-all", "remote.origin.fetch"]);
    assert!(evidence().await.untracked);

    // As after checking out somebody's pull request. Never show an address,
    // since it can contain a password.
    let usual = "+refs/heads/*:refs/remotes/origin/*";
    t.f.git(&["config", "remote.origin.fetch", usual]);
    t.f.git(&[
        "config",
        "branch.topic.remote",
        "https://a:b@host.invalid/x",
    ]);
    t.f.git(&["config", "branch.topic.merge", "refs/pull/7/head"]);
    assert_eq!(evidence().await.doubt, follows("refs/pull/7/head", None));
    // A local branch is no sign of a push, even if it was deleted.
    t.f.git(&["config", "branch.topic.remote", "."]);
    t.f.git(&["config", "branch.topic.merge", "refs/heads/parent"]);
    assert_eq!(evidence().await.doubt, None);
    t.f.git(&["config", "--remove-section", "branch.topic"]);

    // These mappings make a fetched branch look like a local one. They used to
    // block every branch, since each contains its own commits.
    for (mapping, own) in [
        ("+refs/heads/*:refs/heads/*", true),
        ("+refs/*:refs/*", true),
        ("+refs/pull/*/head:refs/heads/pr-*", false),
    ] {
        t.f.git(&["remote", "add", "backup", &url]);
        t.f.git(&["config", "remote.backup.fetch", mapping]);
        let expected = own.then_some(Doubt::Stored);
        assert_eq!(evidence().await.doubt, expected, "{mapping}");
        t.f.git(&["remote", "remove", "backup"]);
    }
}

#[tokio::test]
async fn fetched_commits_and_replaced_tracking_branches_count_as_evidence() {
    use arbor_app::operations::Doubt;
    let (f, url) = unpublished_topic();
    f.git(&["push", "origin", "topic:refs/pull/7/head"]);
    let t = Test::new(f);
    // Only FETCH_HEAD knows this one.
    t.f.git(&["fetch", "origin", "refs/pull/7/head"]);
    let error = rewrite_evidence(&t).await.unwrap_err();
    assert!(error.contains("last fetch found this commit"), "{error}");
    // The branches of this repository are not evidence, and this fetch says
    // nothing about the remote.
    t.f.git(&["fetch", ".", "topic:copy"]);
    let evidence = async || rewrite_evidence(&t).await.unwrap().unwrap();
    assert!(evidence().await.fetched.is_none());
    t.f.git(&["push", "origin", "main:other"]);
    t.f.git(&["fetch", "origin", "main"]);
    assert!(evidence().await.one_branch);
    t.f.git(&["fetch", "origin"]);
    assert!(evidence().await.fetched.is_some() && !evidence().await.one_branch);

    // After this the server no longer has them, but others may.
    t.f.git(&["push", "origin", "topic"]);
    t.f.git(&["fetch", "origin"]);
    assert!(rewrite_evidence(&t).await.is_err());
    t.f.git(&["push", "-f", &url, "main:topic"]);
    t.f.git(&["fetch", "origin"]);
    let replaced = Some(Doubt::Replaced(Some("origin/topic".into())));
    assert_eq!(evidence().await.doubt, replaced);
    // A push updates the tracking branch, but not the list of the last fetch.
    t.f.git(&["push", "origin", "topic"]);
    t.f.git(&["fetch", "origin"]);
    t.f.git(&["push", "-f", "origin", "main:topic"]);
    assert_eq!(evidence().await.doubt, replaced);
}

/// A fork's `main` has the same name as the branch tracked from the origin.
#[tokio::test]
async fn commits_fetched_from_a_fork_are_not_rewritten() {
    let (f, _) = unpublished_topic();
    let fork = f.home().join("fork.git").to_str().unwrap().to_owned();
    f.git(&["init", "--bare", "-b", "main", &fork]);
    f.git(&["push", &fork, "topic:main", "topic:patch-1"]);
    f.git(&["push", "origin", "main:feature/patch-1"]);
    let t = Test::new(f);
    let refused = async || {
        let error = rewrite_evidence(&t).await.unwrap_err();
        assert!(error.contains("last fetch found this commit"), "{error}");
    };
    for branch in ["main", "patch-1"] {
        t.f.git(&["fetch", &fork, branch]);
        refused().await;
    }
    // Another worktree can have fetched it.
    let side = t.f.home().join("side");
    let side = side.to_str().unwrap();
    t.f.git(&["worktree", "add", "--detach", side, "main"]);
    t.f.git(&["fetch", "origin"]);
    assert!(rewrite_evidence(&t).await.is_ok());
    t.f.git(&["-C", side, "fetch", &fork, "main"]);
    refused().await;
    // These are this repository.
    let root = t.f.root.to_str().unwrap();
    for own in [
        root,
        side,
        &format!("{root}/.git"),
        &format!("file://{root}"),
    ] {
        t.f.git(&["-C", side, "fetch", own, "topic"]);
        assert!(rewrite_evidence(&t).await.is_ok(), "{own}");
    }
}

#[tokio::test]
async fn evidence_does_not_depend_on_names_places_or_clocks() {
    use arbor_app::operations::Doubt;
    let (f, url) = unpublished_topic();
    f.git(&["push", "origin", "main:topic", "topic:me/other"]);
    f.git(&["push", "-f", &url, "main:me/other"]);
    f.git(&["fetch", "origin"]);
    let t = Test::new(f);
    let evidence = async || rewrite_evidence(&t).await.unwrap().unwrap();
    let other = Some(Doubt::Replaced(Some("origin/me/other".into())));
    assert_eq!(evidence().await.doubt, other);

    // Git keeps settings for an address after a partial fetch from it. It can
    // contain a password.
    let secret = "https://name:secret@host.invalid/x";
    t.f.git(&["config", &format!("remote.{secret}.promisor"), "true"]);
    t.f.git(&["update-ref", "-d", "refs/remotes/origin/me/other"]);
    t.f.git(&["config", "branch.topic.remote", secret]);
    t.f.git(&["config", "branch.topic.merge", "refs/heads/topic"]);
    let found = evidence().await;
    let follows = Doubt::Follows {
        branch: "topic".into(),
        remote: None,
    };
    assert_eq!(found.doubt, Some(follows));
    assert!(!found.several_remotes && !found.untracked);
    t.f.git(&["config", "--remove-section", "branch.topic"]);

    // This mapping stores its refs beside all others.
    let mapping = "+refs/pull/*/head:refs/pr-*";
    t.f.git(&["config", "--add", "remote.origin.fetch", mapping]);
    t.f.git(&["update-ref", "refs/pr-7", "topic"]);
    let error = rewrite_evidence(&t).await.unwrap_err();
    assert!(error.contains("refs/pr-7"), "{error}");
    t.f.git(&["update-ref", "-d", "refs/pr-7"]);
    assert!(rewrite_evidence(&t).await.is_ok());

    // The clock of the computer that added to them was years behind.
    let later =
        t.f.command()
            .args(["commit-tree", "topic^{tree}", "-p", "topic", "-m", "Later"])
            .env("GIT_COMMITTER_DATE", "2001-01-01T00:00:00Z")
            .output()
            .unwrap();
    let later = String::from_utf8(later.stdout).unwrap();
    t.f.git(&["update-ref", "refs/remotes/origin/later", later.trim()]);
    let error = rewrite_evidence(&t).await.unwrap_err();
    assert!(error.contains("refs/remotes/origin/later"), "{error}");
}

/// A clone writes no reflog for its tracking branches.
#[tokio::test]
async fn a_forced_push_after_a_clone_is_noticed() {
    use arbor_app::operations::Doubt;
    let (f, url) = unpublished_topic();
    f.git(&["push", "origin", "topic"]);
    let copy = f.home().join("copy");
    f.git(&["clone", &url, copy.to_str().unwrap()]);
    fs::rename(&f.root, f.home().join("first")).unwrap();
    fs::rename(&copy, &f.root).unwrap();
    f.git(&["config", "user.name", "Test"]);
    f.git(&["config", "user.email", "test@example.invalid"]);
    f.git(&["switch", "topic"]);
    let t = Test::new(f);
    assert!(rewrite_evidence(&t).await.is_err());
    for forced in ["main", "main^{tree}"] {
        let tip = if forced == "main" {
            "main".to_owned()
        } else {
            let id =
                t.f.git(&["commit-tree", forced, "-p", "main", "-m", "Again"]);
            String::from_utf8(id).unwrap().trim().to_owned()
        };
        t.f.git(&["push", "-f", &url, &format!("{tip}:refs/heads/topic")]);
        t.f.git(&["fetch", "origin"]);
        let evidence = rewrite_evidence(&t).await.unwrap().unwrap();
        let replaced = Doubt::Replaced(Some("origin/topic".into()));
        assert_eq!(evidence.doubt, Some(replaced));
    }
    // Git follows such a link. Arbor says that it does not know.
    let logs = t.f.root.join(".git/logs/refs/remotes/origin");
    let moved = t.f.home().join("logs");
    fs::rename(&logs, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &logs).unwrap();
    let evidence = rewrite_evidence(&t).await.unwrap().unwrap();
    assert_eq!(evidence.doubt, Some(Doubt::Unknown));
}

/// A fetch from an address does not move the tracking branch.
#[tokio::test]
async fn commits_fetched_by_address_raise_a_doubt() {
    use arbor_app::operations::Doubt;
    let (f, url) = unpublished_topic();
    f.git(&["push", "origin", "main:topic"]);
    // Newer versions of Git also update the tracking branch after a push to
    // the address of a remote. Use another spelling, as from another copy.
    f.git(&["push", &format!("file://{url}"), "topic"]);
    let t = Test::new(f);
    assert_eq!(rewrite_evidence(&t).await.unwrap().unwrap().doubt, None);
    t.f.git(&["fetch", &url, "topic", "main"]);
    let evidence = rewrite_evidence(&t).await.unwrap().unwrap();
    assert_eq!(evidence.doubt, Some(Doubt::Listed));
}
