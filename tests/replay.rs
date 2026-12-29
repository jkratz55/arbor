#![cfg(unix)]
use arbor_app::{
    Cancellation,
    operations::{Action, GitWrite, Journal, Plan},
};
use arbor_domain::rebase::Verb;
use arbor_fixtures::Fixture;
use arbor_git::{Runner, inspect};
use arbor_store::Database;
use std::{fs, sync::Arc};

#[tokio::test]
async fn reorders_combines_rewords_and_drops_through_real_editor() {
    let f = Fixture::new("sha1");
    f.write("base", "base\n");
    f.git(&["add", "-A"]);
    f.git(&["commit", "-m", "base"]);
    f.git(&["switch", "-c", "topic"]);
    for name in ["one", "two", "three", "four", "five", "six"] {
        f.write(name, name);
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", name]);
    }
    f.git(&["switch", "main"]);
    f.write("upstream", "upstream");
    f.git(&["add", "-A"]);
    f.git(&["commit", "-m", "advance"]);
    f.git(&["switch", "topic"]);
    let old = f.git(&["rev-parse", "HEAD"]);
    let binary = f.home().join("Arbor's Dev Build");
    fs::copy(env!("CARGO_BIN_EXE_arbor"), &binary).unwrap();
    let git = Runner::isolated(f.home()).unwrap().with_editor(binary);
    let db = Arc::new(Database::open(&f.home().join("store")).unwrap());
    let s = Arc::new(
        git.snapshot(
            Arc::new(inspect(&f.root).unwrap()),
            &Cancellation::default(),
        )
        .await
        .unwrap(),
    );
    let target = &s
        .refs
        .iter()
        .find(|r| r.name == b"refs/heads/main")
        .unwrap()
        .tip;
    let mut series = git
        .series(&s, target, &Cancellation::default())
        .await
        .unwrap();
    series.steps.swap(0, 1);
    series.steps[0].verb = Verb::Squash;
    assert!(series.validate().is_err());
    series.steps[0].verb = Verb::Reword;
    series.steps[0].message = Some("second first".into());
    series.steps[2].verb = Verb::Squash;
    series.steps[2].message = Some("combined".into());
    series.steps[3].verb = Verb::Fixup;
    series.steps[4].verb = Verb::Drop;
    let result = git
        .execute(Plan::new(s.clone(), Action::Rebase(series)), db.clone())
        .await
        .unwrap();
    let report = result.replay.unwrap();
    assert_eq!(
        report
            .rows
            .iter()
            .map(|r| r.original_position)
            .collect::<Vec<_>>(),
        [2, 1, 3, 4, 5, 6]
    );
    let hashes = String::from_utf8(f.git(&["rev-list", "--reverse", "main..HEAD"])).unwrap();
    let hashes = hashes.lines().collect::<Vec<_>>();
    for (row, position) in
        report
            .rows
            .iter()
            .zip([Some(0), Some(1), Some(1), Some(1), None, Some(2)])
    {
        assert_eq!(
            row.rewritten.as_ref().map(arbor_domain::Oid::full),
            position.map(|p| hashes[p])
        );
        assert!(!row.adapted);
    }
    drop(db);
    let reopened = Database::open(&f.home().join("store")).unwrap();
    assert_eq!(
        reopened.activity(&s.repo).unwrap()[0].replay.as_ref(),
        Some(&report)
    );
    assert!(reopened.pending_replay(&s.repo).unwrap().is_none());
    for file in fs::read_dir(f.home().join("store")).unwrap() {
        let bytes = fs::read(file.unwrap().path()).unwrap();
        assert!(
            !bytes
                .windows(b"second first".len())
                .any(|w| w == b"second first")
        );
    }
    assert_eq!(
        f.git(&["log", "--format=%s", "--reverse", "main..HEAD"]),
        b"second first\ncombined\nsix\n"
    );
    assert_eq!(
        f.git(&["rev-parse", &format!("refs/arbor/recovery/{}", result.id)]),
        old
    );
    assert_eq!(
        f.git(&["ls-files"]),
        b"base\nfour\none\nsix\nthree\ntwo\nupstream\n"
    );
}

#[tokio::test]
async fn real_rebase_conflict_restart_and_abort() {
    use arbor_app::operations::Integration;
    use arbor_domain::Operation;
    for (abort, signed) in [(true, false), (false, false), (false, true)] {
        let f = Fixture::new("sha1");
        f.write("file", "base\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "base"]);
        f.git(&["switch", "-c", "topic"]);
        for name in ["first", "second"] {
            f.write("file", format!("{name}\n"));
            // Markdown headings and trailing spaces belong to the message.
            let message = format!("{name}\n\n## Notes\n#12 tracks this  \nlast line\n");
            f.git(&["commit", "--cleanup=verbatim", "-am", &message]);
        }
        f.git(&["config", "core.commentChar", ";"]);
        f.git(&["config", "commit.cleanup", "strip"]);
        f.git(&["switch", "main"]);
        f.write("file", "upstream\n");
        f.git(&["commit", "-am", "new base"]);
        f.git(&["switch", "topic"]);
        let old = f.git(&["rev-parse", "HEAD"]);
        let git = Runner::isolated(f.home())
            .unwrap()
            .with_editor(env!("CARGO_BIN_EXE_arbor").into());
        let db = Arc::new(Database::open(&f.home().join("store")).unwrap());
        let repo = Arc::new(inspect(&f.root).unwrap());
        let cancel = Cancellation::default();
        let snapshot = async || Arc::new(git.snapshot(repo.clone(), &cancel).await.unwrap());
        let s = snapshot().await;
        let target = s
            .refs
            .iter()
            .find(|r| r.name == b"refs/heads/main")
            .unwrap()
            .tip
            .clone();
        let series = git.series(&s, &target, &cancel).await.unwrap();
        f.git(&["config", "commit.gpgsign", "true"]);
        let stale = Plan::new(s.clone(), Action::Rebase(series.clone()));
        let refused = git.execute(stale, db.clone()).await.unwrap_err();
        assert!(refused.to_string().contains("signing"), "{refused:#}");
        assert_eq!(f.git(&["rev-parse", "HEAD"]), old);
        assert!(db.pending_replay(&repo).unwrap().is_none());
        assert!(f.git(&["for-each-ref", "refs/arbor"]).is_empty());
        f.git(&["config", "--unset", "commit.gpgsign"]);
        let s = if signed {
            f.configure_ssh_signer();
            snapshot().await
        } else {
            s
        };
        git.execute(Plan::new(s, Action::Rebase(series)), db.clone())
            .await
            .unwrap();
        drop(db);
        let db = Arc::new(Database::open(&f.home().join("store")).unwrap());
        assert!(db.pending_replay(&repo).unwrap().is_some());
        // A reopened Arbor is its own editor helper.
        let resumed = Runner::isolated(f.home())
            .unwrap()
            .with_editor(env!("CARGO_BIN_EXE_arbor").into());
        assert_eq!(snapshot().await.operation, Operation::Rebase);
        if abort {
            let paused = snapshot().await;
            f.git(&["config", "commit.gpgsign", "true"]);
            for step in [Integration::Continue, Integration::Skip] {
                let stale = Plan::new(paused.clone(), Action::Integrate(step));
                let refused = resumed.execute(stale, db.clone()).await.unwrap_err();
                assert!(refused.to_string().contains("signing"), "{refused:#}");
            }
            assert_eq!(snapshot().await.operation, Operation::Rebase);
            f.git(&["config", "--unset", "commit.gpgsign"]);
            f.git(&["tag", "publication", "topic"]);
            let err = resumed
                .execute(
                    Plan::new(snapshot().await, Action::Integrate(Integration::Skip)),
                    db.clone(),
                )
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains("Publication") || err.to_string().contains("tag"),
                "{err}"
            );
            assert_eq!(snapshot().await.operation, Operation::Rebase);
            resumed
                .execute(
                    Plan::new(snapshot().await, Action::Integrate(Integration::Abort)),
                    db.clone(),
                )
                .await
                .unwrap();
            assert_eq!(f.git(&["rev-parse", "HEAD"]), old);
        } else {
            for (i, body) in ["merged 1\n", "merged 2\n"].iter().enumerate() {
                let s = snapshot().await;
                let conflict = Arc::new(
                    resumed
                        .conflict(&s, &s.status.changes[0], &cancel)
                        .await
                        .unwrap(),
                );
                if i == 0 {
                    assert_eq!(conflict.proposal.regions[0].left, "upstream\n");
                    assert_eq!(conflict.proposal.regions[0].right, "first\n");
                }
                resumed
                    .execute(
                        Plan::new(s, Action::Resolve(conflict, body.to_string())),
                        db.clone(),
                    )
                    .await
                    .unwrap();
                if signed && i == 0 {
                    // Even a fresh snapshot after reopening cannot approve
                    // new settings on behalf of the saved replay.
                    f.git(&["config", "commit.gpgsign", "false"]);
                    let paused = snapshot().await;
                    let refused = resumed
                        .execute(
                            Plan::new(paused.clone(), Action::Integrate(Integration::Continue)),
                            db.clone(),
                        )
                        .await
                        .unwrap_err();
                    assert!(refused.to_string().contains("signing"), "{refused}");
                    assert_eq!(*snapshot().await, *paused);
                    f.git(&["config", "commit.gpgsign", "true"]);
                }
                resumed
                    .execute(
                        Plan::new(snapshot().await, Action::Integrate(Integration::Continue)),
                        db.clone(),
                    )
                    .await
                    .unwrap();
            }
            if signed {
                f.git(&["verify-commit", "HEAD"]);
                f.git(&["verify-commit", "HEAD^"]);
            }
            assert_eq!(f.git(&["show", "HEAD:file"]), b"merged 2\n");
            for (rev, name) in [("HEAD^", "first"), ("HEAD", "second")] {
                assert_eq!(
                    String::from_utf8(f.git(&["log", "-1", "--format=%B", rev]))
                        .unwrap()
                        .trim_end_matches('\n'),
                    format!("{name}\n\n## Notes\n#12 tracks this  \nlast line")
                );
            }
            assert_eq!(
                f.git(&["rev-parse", "HEAD~2"]).trim_ascii(),
                target.full().as_bytes()
            );
        }
        assert_eq!(snapshot().await.operation, Operation::Idle);
        assert!(db.pending_replay(&repo).unwrap().is_none());
        let log = db.activity(&repo).unwrap();
        let result = log[0].replay.as_ref().unwrap();
        let rejected = log.last().unwrap();
        assert_eq!(rejected.phase, "Failed");
        assert!(rejected.replay.is_none());
        let started = log
            .iter()
            .find(|entry| entry.id == result.operation)
            .unwrap();
        assert_ne!(rejected.id, started.id);
        assert_eq!(started.replay.as_ref(), Some(result));
        assert_eq!(
            result.result(),
            snapshot().await.status.head.as_ref().unwrap().oid()
        );
        assert!(
            result
                .rows
                .iter()
                .all(|r| r.adapted != abort && r.rewritten.is_some() != abort)
        );
    }
}

#[tokio::test]
async fn changed_valid_todo_blocks_skip_after_reopen_then_records_exact_omission() {
    use arbor_app::operations::Integration;
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        f.write("file", "base\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "base"]);
        f.git(&["switch", "-c", "topic"]);
        f.write("file", "side\n");
        f.git(&["commit", "-am", "conflict"]);
        f.write("kept", "kept\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "keep"]);
        f.git(&["switch", "main"]);
        f.write("file", "upstream\n");
        f.git(&["commit", "-am", "other"]);
        f.git(&["switch", "topic"]);
        let git = Runner::isolated(f.home())
            .unwrap()
            .with_editor(env!("CARGO_BIN_EXE_arbor").into());
        let repo = Arc::new(inspect(&f.root).unwrap());
        let token = Cancellation::default();
        let snap = async || Arc::new(git.snapshot(repo.clone(), &token).await.unwrap());
        let s = snap().await;
        let target = s
            .refs
            .iter()
            .find(|r| r.name == b"refs/heads/main")
            .unwrap()
            .tip
            .clone();
        let series = git.series(&s, &target, &token).await.unwrap();
        let db = || Arc::new(Database::open(&f.home().join("store")).unwrap());
        let receipt = git
            .execute(Plan::new(s, Action::Rebase(series)), db())
            .await
            .unwrap();
        assert!(receipt.verified);
        let todo = f.root.join(".git/rebase-merge/git-rebase-todo");
        let original = fs::read_to_string(&todo).unwrap();
        assert!(original.starts_with("pick "));
        let index = f.git(&["ls-files", "--stage", "-z"]);
        let before = f.git(&["rev-parse", "HEAD"]);
        fs::write(&todo, original.replacen("pick ", "drop ", 1)).unwrap();
        let skip = || Action::Integrate(Integration::Skip);
        let error = git
            .execute(Plan::new(snap().await, skip()), db())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("changed since approval"),
            "{error}"
        );
        assert_eq!(index, f.git(&["ls-files", "--stage", "-z"]));
        assert_eq!(before, f.git(&["rev-parse", "HEAD"]));
        assert_eq!(db().activity(&repo).unwrap()[0].phase, "Failed");
        fs::write(&todo, original).unwrap();
        let result = git
            .execute(Plan::new(snap().await, skip()), db())
            .await
            .unwrap();
        assert!(result.verified);
        let replay = result.replay.unwrap();
        assert_eq!(replay.operation, receipt.id);
        assert!(replay.rows[0].skipped && replay.rows[0].rewritten.is_none());
        assert_eq!(replay.rows[1].rewritten.as_ref(), replay.result());
        assert_eq!(f.git(&["show", "HEAD:file"]), b"upstream\n");
        assert_eq!(f.git(&["show", "HEAD:kept"]), b"kept\n");
        assert_eq!(
            f.git(&["rev-parse", "HEAD^"]).trim_ascii(),
            target.full().as_bytes()
        );
    }
}

#[tokio::test]
async fn unexpected_hook_commit_prevents_a_verified_replay() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::linear();
    let path = f.root.join(".git/hooks/post-rewrite");
    fs::write(
        &path,
        b"#!/bin/sh\nif [ \"$1\" = rebase ]; then git commit --allow-empty -qm additional; fi\n",
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let git = Runner::isolated(f.home())
        .unwrap()
        .with_editor(env!("CARGO_BIN_EXE_arbor").into());
    let repo = Arc::new(inspect(&f.root).unwrap());
    let token = Cancellation::default();
    let s = Arc::new(git.snapshot(repo.clone(), &token).await.unwrap());
    let target = s
        .refs
        .iter()
        .find(|r| r.name == b"refs/heads/main")
        .unwrap()
        .tip
        .clone();
    let series = git.series(&s, &target, &token).await.unwrap();
    let before = series.original.last().unwrap().clone();
    let db = Arc::new(Database::open(&f.home().join("store")).unwrap());
    let error = git
        .execute(Plan::new(s, Action::Rebase(series)), db.clone())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("length changed"), "{error}");
    assert_eq!(f.git(&["log", "-1", "--format=%s"]), b"additional\n");
    let log = db.activity(&repo).unwrap();
    assert_eq!(log[0].phase, "Uncertain");
    assert!(log[0].replay.as_ref().unwrap().result().is_none());
    assert_eq!(
        f.git(&["rev-parse", "refs/arbor/recovery/1"]).trim_ascii(),
        before.full().as_bytes()
    );
}

#[tokio::test]
async fn last_squash_message_wins_and_original_can_be_branched_after_reopening() {
    let f = Fixture::linear();
    let git = Runner::isolated(f.home())
        .unwrap()
        .with_editor(env!("CARGO_BIN_EXE_arbor").into());
    let repo = Arc::new(inspect(&f.root).unwrap());
    let cancel = Cancellation::default();
    let snap = async || Arc::new(git.snapshot(repo.clone(), &cancel).await.unwrap());
    let s = snap().await;
    let target = &s
        .refs
        .iter()
        .find(|r| r.name == b"refs/heads/main")
        .unwrap()
        .tip;
    let mut series = git.series(&s, target, &cancel).await.unwrap();
    for (i, msg) in [
        (1, "First combined"),
        (2, "Final combined\n\nKeep this body."),
    ] {
        series.steps[i].verb = Verb::Squash;
        series.steps[i].message = Some(msg.into());
    }
    series.steps[3].verb = Verb::Fixup;
    let original = series.original.last().unwrap().clone();
    let db = || Arc::new(Database::open(&f.home().join("store")).unwrap());
    let result = git
        .execute(Plan::new(s, Action::Rebase(series)), db())
        .await
        .unwrap();
    assert!(result.verified);
    let after = snap().await;
    let store = db();
    let activity = store.activity(&repo).unwrap();
    let saved = activity[0].replay.as_ref().unwrap();
    assert_eq!(saved.original, original);
    assert!(saved.rows.iter().all(|row| row.rewritten.is_some()
        && row.rewritten.as_ref() == saved.result()
        && !row.adapted));
    assert_eq!(
        f.git(&["log", "--format=%B", "main..HEAD"]).trim_ascii(),
        b"Final combined\n\nKeep this body."
    );
    let recovered = git
        .execute(
            Plan::new(
                after.clone(),
                Action::Branch {
                    name: "saved".into(),
                    start: Some(saved.original.clone()),
                    switch: false,
                },
            ),
            store,
        )
        .await
        .unwrap();
    assert!(recovered.verified);
    assert_eq!(
        f.git(&["rev-parse", "saved"]).trim_ascii(),
        original.full().as_bytes()
    );
    let final_state = snap().await;
    assert_eq!(final_state.status, after.status);
    assert_eq!(final_state.index, after.index);
    assert_eq!(
        f.git(&["show", "saved:logging.rs"]),
        b"Trace failed requests"
    );
}

#[test]
fn helper_consumes_once_and_refuses_unexpected_destinations_and_steps() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::linear();
    let git = f.root.join(".git").canonicalize().unwrap();
    let seq = git.join("rebase-merge");
    let dir = f.home().join("arbor-editor-test");
    fs::create_dir(&seq).unwrap();
    fs::create_dir(&dir).unwrap();
    let private = |p: &std::path::Path, mode| {
        fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap()
    };
    private(&dir, 0o700);
    let id = String::from_utf8(f.git(&["rev-parse", "HEAD"]))
        .unwrap()
        .trim()
        .to_string();
    let row = format!("reword {id} Arbor\n");
    fs::write(dir.join("plan"), format!("{id}\n\n{row}")).unwrap();
    private(&dir.join("plan"), 0o600);
    fs::write(dir.join(&id), "Approved").unwrap();
    private(&dir.join(&id), 0o600);
    let todo = seq.join("git-rebase-todo");
    let message = git.join("COMMIT_EDITMSG");
    fs::write(&message, "Before").unwrap();
    fs::write(&todo, format!("pick {id} previous\n")).unwrap();
    let request = |mode: &str, path: &std::path::Path| {
        std::process::Command::new(env!("CARGO_BIN_EXE_arbor"))
            .env_clear()
            .env("ARBOR_SESSION", &dir)
            .env("ARBOR_GIT_DIR", &git)
            .arg(mode)
            .arg(path)
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(!request("--arbor-sequence", &message));
    assert!(!request("--arbor-message", &message));
    assert!(request("--arbor-sequence", &todo));
    assert!(!request("--arbor-sequence", &todo));
    assert_eq!(fs::read_to_string(&todo).unwrap(), row);
    fs::write(seq.join("done"), format!("pick {id} Arbor\n")).unwrap();
    assert!(!request("--arbor-message", &message));
    assert_eq!(fs::read_to_string(&message).unwrap(), "Before");
    fs::write(seq.join("done"), row).unwrap();
    let extra = git.join("extra");
    fs::hard_link(&message, &extra).unwrap();
    assert!(!request("--arbor-message", &message));
    fs::remove_file(extra).unwrap();
    assert!(request("--arbor-message", &message));
    fs::write(&message, "Subsequent edit").unwrap();
    assert!(!request("--arbor-message", &message));
    assert_eq!(fs::read_to_string(message).unwrap(), "Subsequent edit");
}

#[tokio::test]
async fn rebase_stops_if_an_ignored_build_appears_during_tip_protection() {
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        f.write(".gitignore", "/build/\n");
        f.git(&["add", ".gitignore"]);
        f.git(&["commit", "-m", "Base"]);
        f.git(&["switch", "-c", "topic"]);
        f.write("topic", "keep");
        f.git(&["add", "topic"]);
        f.git(&["commit", "-m", "Topic"]);
        f.git(&["switch", "main"]);
        f.write("build/output", "main");
        f.git(&["add", "-f", "build/output"]);
        f.git(&["commit", "-m", "Track output"]);
        f.git(&["switch", "topic"]);
        let repo = Arc::new(inspect(&f.root).unwrap());
        let token = Cancellation::default();
        let git = Runner::isolated(f.home())
            .unwrap()
            .with_editor(env!("CARGO_BIN_EXE_arbor").into());
        let db = Arc::new(Database::open(&f.home().join("store")).unwrap());
        let s = Arc::new(git.snapshot(repo.clone(), &token).await.unwrap());
        let target = &s
            .refs
            .iter()
            .find(|r| r.name == b"refs/heads/main")
            .unwrap()
            .tip;
        let series = git.series(&s, target, &token).await.unwrap();
        let shim = f.git_script(
            br#"#!/bin/sh
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
for arg in "$@"; do
    case "$arg" in
        update-ref)
            mkdir -p "$HOME/atlas/build"
            printf local > "$HOME/atlas/build/output"
            ;;
        rebase) : > "$HOME/ran" ;;
    esac
done
exec /usr/bin/git "$@"
"#,
        );
        let runner = Runner::new(shim, f.home().to_owned())
            .unwrap()
            .with_editor(env!("CARGO_BIN_EXE_arbor").into());
        let error = runner
            .execute(
                Plan::new(s.clone(), Action::Rebase(series.clone())),
                db.clone(),
            )
            .await
            .unwrap_err();
        let stop = error
            .downcast_ref::<arbor_app::operations::CheckoutObstruction>()
            .unwrap();
        assert_eq!(stop.action, "Rebase");
        assert_eq!(stop.paths[0].bytes(), b"build/output");
        assert!(!f.home().join("ran").exists());
        assert_eq!(fs::read(f.root.join("build/output")).unwrap(), b"local");
        let current = Arc::new(git.snapshot(repo.clone(), &token).await.unwrap());
        assert_eq!(current.operation, arbor_domain::Operation::Idle);
        assert_eq!(current.status, s.status);
        assert_eq!(current.index, s.index);
        assert!(db.pending_replay(&repo).unwrap().is_none());
        fs::rename(f.root.join("build/output"), f.home().join("saved")).unwrap();
        let result = git
            .execute(Plan::new(current, Action::Rebase(series)), db)
            .await
            .unwrap();
        assert!(result.verified && result.replay.is_some());
        assert_eq!(fs::read(f.root.join("build/output")).unwrap(), b"main");
        assert_eq!(fs::read(f.home().join("saved")).unwrap(), b"local");
    }
}

#[tokio::test]
async fn signed_replay_checks_each_rewritten_commit_before_finishing() {
    use std::os::unix::fs::PermissionsExt;
    for substitute in [false, true] {
        let f = Fixture::linear();
        f.configure_ssh_signer();
        if substitute {
            let hook = ".git/hooks/post-rewrite";
            f.write(hook, r#"#!/bin/sh
set -eu
test "$1" = rebase || exit 0
old=$(git rev-parse HEAD)
echo "$old" >.git/original-signed
export GIT_AUTHOR_DATE="$(git show -s --format=%aI HEAD)"
new=$(git show -s --format=format:%B HEAD | git -c commit.gpgSign=false commit-tree 'HEAD^{tree}' -p 'HEAD^')
git update-ref HEAD "$new" "$old"
"#);
            fs::set_permissions(f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
        }
        let git = Runner::isolated(f.home())
            .unwrap()
            .with_editor(env!("CARGO_BIN_EXE_arbor").into());
        let repo = Arc::new(inspect(&f.root).unwrap());
        let token = Cancellation::default();
        let s = Arc::new(git.snapshot(repo.clone(), &token).await.unwrap());
        let target = s
            .refs
            .iter()
            .find(|r| r.name == b"refs/heads/main")
            .unwrap()
            .tip
            .clone();
        let series = git.series(&s, &target, &token).await.unwrap();
        let db = Arc::new(Database::open(&f.home().join("store")).unwrap());
        let result = git
            .execute(Plan::new(s, Action::Rebase(series)), db.clone())
            .await;
        if substitute {
            let signed = fs::read_to_string(f.root.join(".git/original-signed")).unwrap();
            f.git(&["verify-commit", signed.trim()]);
            assert!(
                !f.command()
                    .args(["verify-commit", "HEAD"])
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
            let error = result.unwrap_err();
            assert!(error.to_string().contains("signature"), "{error}");
            let log = db.activity(&repo).unwrap();
            assert_eq!(log[0].phase, "Uncertain");
            assert!(log[0].replay.as_ref().unwrap().result().is_none());
        } else {
            assert!(result.unwrap().verified);
            let rewritten = String::from_utf8(f.git(&["rev-list", "main..HEAD"])).unwrap();
            assert_eq!(rewritten.lines().count(), 4);
            for id in rewritten.lines() {
                f.git(&["verify-commit", id]);
            }
        }
    }
}

/// Before this, Plan Rebase was offered after such a Pull but always refused.
#[tokio::test]
async fn unpublished_commits_are_replayed_without_an_upstream_and_after_it_diverged() {
    use arbor_app::{Answer, GitRead, Query};
    for diverged in [false, true] {
        let f = Fixture::new("sha1");
        f.write("base", "base\n");
        f.git(&["add", "."]);
        f.git(&["commit", "-m", "base"]);
        f.git(&["switch", "-c", "theirs"]);
        f.git(&["commit", "--allow-empty", "-m", "theirs"]);
        let server = f.home().join("server.git");
        let url = server.to_str().unwrap();
        f.git(&["init", "--bare", url]);
        f.git(&["remote", "add", "origin", url]);
        f.git(&["push", "origin", "theirs"]);
        f.git(&["switch", "-c", "topic", "main"]);
        for name in ["one", "two"] {
            f.write(name, name);
            f.git(&["add", "."]);
            f.git(&["commit", "-m", name]);
        }
        if diverged {
            f.git(&["branch", "--set-upstream-to=origin/theirs"]);
        }
        let binary = env!("CARGO_BIN_EXE_arbor").into();
        let git = Runner::isolated(f.home()).unwrap().with_editor(binary);
        let db = Arc::new(Database::open(&f.home().join("store")).unwrap());
        let repo = Arc::new(inspect(&f.root).unwrap());
        let cancel = Cancellation::default();
        let s = Arc::new(git.snapshot(repo.clone(), &cancel).await.unwrap());
        assert_eq!(s.status.divergence, diverged.then_some((2, 1)));
        let theirs = f.git(&["rev-parse", "origin/theirs"]);
        let target = arbor_domain::Oid::parse(theirs.trim_ascii()).unwrap();
        let query = Query::Series(s.clone(), target);
        let Answer::Series(_, mut series, evidence) =
            git.read(query, cancel.clone()).await.unwrap()
        else {
            panic!("Missing series")
        };
        assert_eq!(evidence.unwrap().doubt, None);
        series.steps.swap(0, 1);
        let plan = Plan::new(s, Action::Rebase(series));
        assert!(git.execute(plan, db).await.unwrap().verified);
        assert_eq!(
            f.git(&["log", "--format=%s", "origin/theirs.."]),
            b"one\ntwo\n"
        );
        assert_eq!(f.git(&["rev-parse", "HEAD~2"]), theirs);
        let after = git.snapshot(repo, &cancel).await.unwrap();
        assert_eq!(after.status.divergence, diverged.then_some((2, 0)));
    }
}

/// Every place that shows a commit was published counts during a pause too.
#[tokio::test]
async fn continue_stops_if_scheduled_maintenance_finds_the_commits_on_a_remote() {
    use arbor_app::operations::Integration;
    let f = Fixture::new("sha1");
    f.write("file", "base\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "base"]);
    f.git(&["switch", "-c", "topic"]);
    f.write("file", "topic\n");
    f.git(&["commit", "-am", "topic"]);
    f.git(&["switch", "main"]);
    f.write("file", "main\n");
    f.git(&["commit", "-am", "main"]);
    f.git(&["switch", "topic"]);
    let binary = env!("CARGO_BIN_EXE_arbor").into();
    let git = Runner::isolated(f.home()).unwrap().with_editor(binary);
    let db = Arc::new(Database::open(&f.home().join("store")).unwrap());
    let repo = Arc::new(inspect(&f.root).unwrap());
    let cancel = Cancellation::default();
    let state = async || Arc::new(git.snapshot(repo.clone(), &cancel).await.unwrap());
    let s = state().await;
    let main = f.git(&["rev-parse", "main"]);
    let main = arbor_domain::Oid::parse(main.trim_ascii()).unwrap();
    let series = git.series(&s, &main, &cancel).await.unwrap();
    let plan = Plan::new(s, Action::Rebase(series));
    git.execute(plan, db.clone()).await.unwrap();
    f.write("file", "both\n");
    f.git(&["add", "."]);
    let copy = "refs/prefetch/remotes/origin/topic";
    f.git(&["update-ref", copy, "topic"]);
    let resume = async || {
        let plan = Plan::new(state().await, Action::Integrate(Integration::Continue));
        git.execute(plan, db.clone()).await
    };
    let error = resume().await.unwrap_err().to_string();
    assert!(error.contains("Publication evidence changed"), "{error}");
    f.git(&["update-ref", "-d", copy]);
    assert!(resume().await.unwrap().verified);
}
