#![cfg(unix)]
// Exercise the production dispatcher and its background runtime from a
// synchronous event loop, just like two native windows.
use arbor_app::{
    Answer, Query, Service, Session, Slot,
    operations::{Action, Journal, Plan},
    store::Store,
};
use arbor_domain::{Side, Snapshot, patch::Comparison};
use arbor_fixtures::Fixture;
use arbor_git::{Runner, inspect};
use arbor_store::Database;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    sync::Arc,
    thread::sleep,
    time::{Duration, Instant},
};

fn wait<T>(mut poll: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = poll() {
            return value;
        }
        assert!(
            start.elapsed() < Duration::from_secs(12),
            "missing worker result"
        );
        sleep(Duration::from_millis(10))
    }
}
fn event(session: &mut Session, expected: Slot) -> anyhow::Result<Answer> {
    let (slot, answer) = wait(|| session.poll());
    assert_eq!(slot, expected);
    answer
}
fn status(session: &mut Session, repo: &Arc<arbor_domain::Checkout>) -> Arc<Snapshot> {
    session.request(Query::Status(repo.clone()));
    let Answer::Status(s) = event(session, Slot::Status).unwrap() else {
        panic!()
    };
    s
}

#[test]
fn linked_windows_read_cancel_and_revalidate_while_one_commit_is_running() {
    let f = Fixture::mixed("sha1");
    f.git(&["worktree", "add", "-b", "peer", "../peer/atlas", "main"]);
    let local = Arc::new(inspect(&f.root).unwrap());
    let peer = Arc::new(inspect(&f.home().join("peer/atlas")).unwrap());
    assert_eq!(
        peer.root.canonical.file_name(),
        local.root.canonical.file_name()
    );
    assert_eq!(peer.common, local.common);
    let hook = f.root.join(".git/hooks/pre-commit");
    fs::write(
        &hook,
        r#"#!/bin/sh
touch "$HOME/entered"
n=0
while [ ! -e "$HOME/release" ]; do
  sleep 0.05
  n=$((n+1))
  if [ "$n" -gt 300 ]; then exit 1; fi
done
"#,
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    let db = || Database::open(&f.home().join("state")).unwrap();
    let service = Service::new(Runner::isolated(f.home()).unwrap(), db()).unwrap();
    let mut first = service.session(1);
    let mut second = service.session(2);
    for (session, repo) in [(&mut first, &local), (&mut second, &peer)] {
        session.request(Query::Inspect(repo.root.canonical.clone()));
        let Answer::Opening(opened, _, lease, None) = event(session, Slot::Library).unwrap() else {
            panic!()
        };
        assert_eq!(opened, *repo);
        session.watch(opened, lease);
    }
    for (session, repo, text) in [
        (&mut first, &local, "draft A"),
        (&mut second, &peer, "draft B"),
    ] {
        // Use the same key to ensure checkout identity provides isolation.
        session.request(Query::Draft(
            repo.clone(),
            arbor_app::drafts::Request::Save(arbor_app::drafts::Save {
                branch: b"same".to_vec(),
                revision: 1,
                message: text.into(),
                base: Some("unborn".into()),
            }),
        ));
        assert!(
            matches!(event(session,Slot::Draft),Ok(Answer::Draft(item)) if item.message==text && item.revision==1 && item.base.as_deref()==Some("unborn"))
        );
    }
    let s = status(&mut first, &local);
    let p = status(&mut second, &peer);
    assert!(p.status.changes.is_empty());
    first.request(Query::Patch(
        local.clone(),
        Comparison::Staged,
        Default::default(),
    ));
    let Answer::Patch(reviewed) = event(&mut first, Slot::Detail).unwrap() else {
        panic!()
    };
    first.request(Query::Write(Plan::new(
        s,
        Action::Commit {
            message: "local change".into(),
            reviewed,
        },
    )));
    wait(|| f.home().join("entered").exists().then_some(()));
    assert!(first.pending(Slot::Write));
    // A second read is independent of the common repository writer.
    assert_eq!(status(&mut second, &peer), p);
    let add = |name: &str| {
        Query::Write(Plan::new(
            p.clone(),
            Action::Branch {
                name: name.into(),
                start: None,
                switch: false,
            },
        ))
    };
    second.request(add("canceled"));
    sleep(Duration::from_millis(75));
    assert!(second.poll().is_none());
    second.cancel(Slot::Write);
    let error = event(&mut second, Slot::Write).unwrap_err();
    assert!(error.to_string().contains("queued"), "{error}");
    assert!(second.poll().is_none());
    second.request(add("superseded"));
    sleep(Duration::from_millis(75));
    assert!(second.poll().is_none());
    fs::write(f.home().join("release"), b"").unwrap();
    assert!(
        matches!(event(&mut first,Slot::Write),Ok(Answer::Written(receipt)) if receipt.verified)
    );
    let err = event(&mut second, Slot::Write).unwrap_err();
    assert!(
        err.to_string().contains("references or index changed"),
        "{err}"
    );
    assert!(second.changed());
    let now = status(&mut second, &peer);
    assert_ne!(p.refs, now.refs);
    assert_eq!(p.index, now.index);
    assert_eq!(p.status, now.status);
    assert!(
        f.git(&["branch", "--list", "canceled", "superseded"])
            .is_empty()
    );
    let log = db().timeline(&peer, true).unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].phase, "Failed");
    assert_eq!(log[1].phase, "Applied");
    assert!(log[1].sibling);
    assert_eq!(db().draft(&peer, b"same", None).unwrap().1, "draft B");
    assert_eq!(db().draft(&local, b"same", None).unwrap().1, "draft A");
    // A new, explicitly reviewed command now succeeds.
    second.request(Query::Write(Plan::new(
        now,
        Action::Branch {
            name: "approved".into(),
            start: None,
            switch: false,
        },
    )));
    assert!(
        matches!(event(&mut second,Slot::Write),Ok(Answer::Written(receipt)) if receipt.verified)
    );
    assert!(first.changed());
    assert_eq!(
        f.git(&["rev-parse", "approved"]),
        f.git(&["rev-parse", "main"])
    );
}

#[test]
fn abandoned_checkout_and_late_patch_never_replace_newer_selection() {
    let first = Fixture::mixed("sha1");
    let other = Fixture::mixed("sha256");
    let a = Arc::new(inspect(&first.root).unwrap());
    let b = Arc::new(inspect(&other.root).unwrap());
    let shim = first.git_script(
        r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
case " $* " in
    *" diff "*" README.md "*)
      echo started >> "$HOME/slow"
      sleep 4
      ;;
esac
exec /usr/bin/git "$@"
"#,
    );
    let service = Service::new(
        Runner::new(shim, first.home().to_owned()).unwrap(),
        Database::open(&first.home().join("state")).unwrap(),
    )
    .unwrap();
    let mut session = service.session(1);
    let old = status(&mut session, &a);
    let command = |s: &Snapshot, path: &str| {
        let change = s
            .status
            .changes
            .iter()
            .find(|v| v.side == Side::Unstaged && v.path.bytes() == path.as_bytes())
            .unwrap();
        Query::Patch(
            s.repo.clone(),
            Comparison::Change(change.clone()),
            Default::default(),
        )
    };
    for n in [1, 2] {
        session.request(command(&old, "README.md"));
        wait(|| {
            (fs::read_to_string(first.home().join("slow"))
                .unwrap_or_default()
                .lines()
                .count()
                == n)
                .then_some(())
        });
        let s = if n == 2 {
            session.reset();
            status(&mut session, &b)
        } else {
            old.clone()
        };
        session.request(command(&s, "src/http/retry.rs"));
        let Answer::Patch(patch) = event(&mut session, Slot::Detail).unwrap() else {
            panic!()
        };
        assert!(patch.text().contains("+log = true"));
        assert!(!patch.text().contains("README.md"));
        sleep(Duration::from_millis(150));
        assert!(session.poll().is_none());
    }
}

#[test]
fn live_checkout_blocks_removal_across_processes_and_releases_on_exit() {
    use arbor_app::operations::TreeAction;
    use arbor_app::store::{CheckoutUse, Local};
    use std::process::Command;
    const CHILD: &str = "ARBOR_DISPOSABLE_CHECKOUT_TEST";
    if let Some(root) = std::env::var_os(CHILD) {
        let home = std::path::PathBuf::from(root);
        assert_eq!(
            fs::read(home.join("lease-test")).unwrap(),
            b"temporary worktree"
        );
        let service = Service::new(
            Runner::isolated(&home).unwrap(),
            Database::open(&home.join("state")).unwrap(),
        )
        .unwrap();
        let mut peer = service.session(2);
        peer.request(Query::Inspect(home.join("second/atlas")));
        let Answer::Opening(opened, true, lease, selected) =
            event(&mut peer, Slot::Library).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            selected.as_ref().unwrap_or(&opened.root.canonical),
            &home.join("second/atlas")
        );
        peer.watch(opened.clone(), lease);
        assert!(status(&mut peer, &opened).status.changes.is_empty());
        fs::write(home.join("ready"), []).unwrap();
        wait(|| home.join("quit").exists().then_some(()));
        // Simulate losing the second process without Rust cleanup.
        std::process::exit(0);
    }
    let f = Fixture::mixed("sha1");
    f.git(&["worktree", "add", "-b", "peer", "../second/atlas", "main"]);
    fs::write(f.home().join("lease-test"), b"temporary worktree").unwrap();
    let local = Arc::new(inspect(&f.root).unwrap());
    let path = f.home().join("second/atlas");
    let peer = Arc::new(inspect(&path).unwrap());
    let db = || Database::open(&f.home().join("state")).unwrap();
    db().library(Local::Remember(peer.clone(), true)).unwrap();
    let service = Service::new(Runner::isolated(f.home()).unwrap(), db()).unwrap();
    let mut primary = service.session(1);
    let mut other = service.session(3);
    let remove = db().checkout_lease(&peer, CheckoutUse::Remove).unwrap();
    other.request(Query::Inspect(path.clone()));
    assert!(
        event(&mut other, Slot::Library)
            .unwrap_err()
            .to_string()
            .contains("being removed")
    );
    drop(remove);
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "live_checkout_blocks_removal_across_processes_and_releases_on_exit",
        ])
        .env(CHILD, f.home())
        .spawn()
        .unwrap();
    wait(|| {
        assert!(child.try_wait().unwrap().is_none(), "reader exited early");
        f.home().join("ready").exists().then_some(())
    });
    let s = status(&mut primary, &local);
    primary.request(Query::Trees(local.clone()));
    let Answer::Trees(rows) = event(&mut primary, Slot::Inventory).unwrap() else {
        panic!()
    };
    let target = rows
        .into_iter()
        .find(|r| r.path == peer.root.canonical)
        .unwrap();
    let request = || {
        Query::Write(Plan::new(
            s.clone(),
            Action::Tree(TreeAction::Remove(target.clone())),
        ))
    };
    primary.request(request());
    let blocked = event(&mut primary, Slot::Write);
    fs::write(f.home().join("quit"), []).unwrap();
    assert!(child.wait().unwrap().success());
    assert!(blocked.unwrap_err().to_string().contains("open in Arbor"));
    assert!(path.join("README.md").exists());
    // A second same-process session can open, then relinquish just this root.
    other.request(Query::Inspect(path.clone()));
    let Answer::Opening(opened, true, lease, selected) = event(&mut other, Slot::Library).unwrap()
    else {
        panic!()
    };
    assert_eq!(selected.as_ref().unwrap_or(&opened.root.canonical), &path);
    other.watch(opened, lease);
    primary.request(request());
    assert!(event(&mut primary, Slot::Write).is_err());
    other.reset();
    primary.request(request());
    let Answer::Written(receipt) = event(&mut primary, Slot::Write).unwrap() else {
        panic!()
    };
    assert!(receipt.verified && !path.exists());
    assert_eq!(f.git(&["rev-parse", "peer"]), f.git(&["rev-parse", "main"]));
    assert_eq!(status(&mut primary, &local).index, s.index);
}

#[test]
fn module_inspection_requires_its_own_trust_and_revalidates_the_parent() {
    use arbor_app::{ModuleState, store::Local};
    use arbor_domain::{Oid, RepoPath};
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        let relative = "vendor/core kit";
        let path = RepoPath::new(relative.as_bytes()).unwrap();
        f.write("file", "initial\n");
        f.git(&["add", "file"]);
        f.git(&["commit", "-m", "base"]);
        let old = Oid::parse(f.git(&["rev-parse", "HEAD"]).trim_ascii()).unwrap();
        let source = f.home().join("source");
        f.git(&["clone", f.root.to_str().unwrap(), source.to_str().unwrap()]);
        f.git(&["submodule", "add", source.to_str().unwrap(), relative]);
        f.git(&["commit", "-am", "include component"]);
        let nested = f.root.join(relative);
        let child = Arc::new(inspect(&nested).unwrap());
        f.git(&["-C", relative, "config", "user.name", "Test"]);
        f.git(&[
            "-C",
            relative,
            "config",
            "user.email",
            "test@example.invalid",
        ]);
        f.write("vendor/core kit/file", "second\n");
        f.git(&["-C", relative, "commit", "-am", "second"]);
        let second =
            Oid::parse(f.git(&["-C", relative, "rev-parse", "HEAD"]).trim_ascii()).unwrap();
        f.git(&["add", "--", relative]);
        f.git(&["-C", relative, "switch", "--detach", old.full()]);
        f.write("vendor/core kit/file", "changed\n");
        f.write("vendor/core kit/untracked", "private\n");
        let sentinel = f.home().join("nested-read");
        fs::write(
            child.git_dir.canonical.join("info/attributes"),
            "file filter=sentinel\n",
        )
        .unwrap();
        f.git(&[
            "-C",
            relative,
            "config",
            "filter.sentinel.clean",
            "touch \"$HOME/nested-read\" && cat",
        ]);
        f.git(&["config", "submodule.recurse", "true"]);
        let parent = Arc::new(inspect(&f.root).unwrap());
        let store = || Database::open(&f.home().join("state")).unwrap();
        let db = store();
        db.library(Local::Remember(parent.clone(), true)).unwrap();
        let service = Service::new(Runner::isolated(f.home()).unwrap(), store()).unwrap();
        let mut session = service.session(1);
        let s = status(&mut session, &parent);
        let link = &s.features.modules[&path];
        assert_eq!(link.previous.as_ref(), Some(&old));
        assert_eq!(link.index.as_ref(), Some(&second));
        assert!(link.moved);
        let read = |session: &mut Session, s: &Arc<Snapshot>| {
            session.request(Query::ModuleInfo(s.clone(), path.clone()));
            event(session, Slot::Inventory)
        };
        assert!(
            matches!(read(&mut session,&s).unwrap(), Answer::ModuleInfo(_,_,ModuleState::NeedsTrust(r)) if r == child)
        );
        assert!(!sentinel.exists());
        db.library(Local::Remember(child.clone(), true)).unwrap();
        let Answer::ModuleInfo(_, _, ModuleState::Ready(data)) = read(&mut session, &s).unwrap()
        else {
            panic!()
        };
        assert!(sentinel.exists());
        assert_eq!(data.status.head.as_ref().unwrap().oid(), Some(&old));
        assert_eq!(data.status.paths(), 2);
        assert!(data.status.changes.iter().any(|c| c.code == b'?'));
        let bookmark = db
            .library(Local::Bookmarks)
            .unwrap()
            .into_iter()
            .find(|b| b.path == child.root.canonical)
            .unwrap();
        db.library(Local::Privacy(arbor_app::store::PrivacyEdit::Revoke(
            bookmark,
        )))
        .unwrap();
        fs::rename(&sentinel, f.home().join("first-read")).unwrap();
        assert!(matches!(
            read(&mut session, &s).unwrap(),
            Answer::ModuleInfo(_, _, ModuleState::NeedsTrust(_))
        ));
        assert!(!sentinel.exists());
        f.git(&["rm", "--cached", "-f", "--", relative]);
        assert!(read(&mut session, &s).is_err());
        let deleted = status(&mut session, &parent);
        let removed = &deleted.features.modules[&path];
        assert_eq!(removed.previous.as_ref(), Some(&old));
        assert!(removed.index.is_none());
        assert!(
            deleted
                .status
                .changes
                .iter()
                .any(|c| c.path == path && c.side == Side::Staged && c.submodule)
        );
        assert!(!sentinel.exists());
    }
}

#[test]
fn ready_signal_follows_delivery_and_keeps_epoch_checks() {
    let f = Fixture::new("sha1");
    let service = Service::new(
        Runner::isolated(f.home()).unwrap(),
        Database::open(&f.home().join("state")).unwrap(),
    )
    .unwrap();
    let mut window = service.session(42);
    let other = service.session(43);
    let (send, recv) = std::sync::mpsc::channel();
    window.on_ready(move || {
        let _ = send.send(std::thread::current().id());
    });
    for stale in [true, false] {
        window.request(Query::Probe);
        let worker = recv
            .recv_timeout(Duration::from_secs(10))
            .expect("missing worker notification");
        assert_ne!(worker, std::thread::current().id());
        assert!(window.has_events());
        assert!(!other.has_events());
        if stale {
            window.invalidate(Slot::Version);
            assert!(window.poll().is_none());
        } else {
            assert!(matches!(
                window.poll(),
                Some((Slot::Version, Ok(Answer::Version(_))))
            ));
        }
        assert!(!window.has_events());
        assert_eq!(
            window.diagnostics().report().contains("Git unavailable"),
            stale
        );
        assert!(other.diagnostics().report().contains("Git unavailable"));
    }
    let path = f.root.join("not-a-secret-token");
    window.request(Query::Inspect(path));
    assert!(event(&mut window, Slot::Library).is_err());
    let report = window.diagnostics().report();
    assert!(report.contains("Last failed request    library / "));
    assert!(!report.contains("secret-token"));
    window.reset();
    assert!(window.diagnostics().report().contains("none recorded"));
}

#[test]
fn library_refresh_follows_committed_changes_and_keeps_privacy_previews_independent() {
    use arbor_app::store::{Local, PrivacyEdit};
    let f = Fixture::new("sha1");
    let repo = Arc::new(inspect(&f.root).unwrap());
    let service = Service::new(
        Runner::isolated(f.home()).unwrap(),
        Database::open(&f.home().join("library")).unwrap(),
    )
    .unwrap();
    let mut origin = service.session(21);
    let mut other = service.session(22);
    let list = |session: &mut Session| {
        session.request(Query::Local(Local::Bookmarks));
        let Answer::Bookmarks(rows) = event(session, Slot::Local).unwrap() else {
            panic!()
        };
        rows
    };
    assert!(list(&mut other).is_empty());
    origin.request(Query::Local(Local::Remember(repo.clone(), true)));
    event(&mut origin, Slot::Local).unwrap();
    assert!(other.library_changed());
    let rows = list(&mut other);
    assert_eq!(rows.len(), 1);
    assert!(!other.library_changed());
    origin.request(Query::Local(Local::Privacy(PrivacyEdit::Inspect)));
    let Answer::Privacy(saved) = event(&mut origin, Slot::Privacy).unwrap() else {
        panic!()
    };
    assert_eq!(saved, rows);
    assert!(!other.library_changed());
    other.request(Query::Local(Local::TogglePin(repo.root.canonical.clone())));
    event(&mut other, Slot::Local).unwrap();
    assert!(list(&mut other)[0].pinned);
    origin.request(Query::Local(Local::Privacy(PrivacyEdit::ClearRecents(
        saved,
    ))));
    assert!(event(&mut origin, Slot::Privacy).is_err());
    assert!(!other.library_changed());
    let pin = list(&mut origin).remove(0);
    origin.request(Query::Local(Local::Privacy(PrivacyEdit::Revoke(pin))));
    event(&mut origin, Slot::Privacy).unwrap();
    assert!(other.library_changed());
    let kept = list(&mut other).remove(0);
    assert!(!kept.trusted && kept.pinned);
    origin.request(Query::Local(Local::Privacy(PrivacyEdit::Forget(kept))));
    wait(|| other.library_changed().then_some(()));
    drop(origin);
    assert!(list(&mut other).is_empty());
}

#[test]
fn interrupted_tag_check_survives_a_rename_and_never_uses_the_checked_out_commit() {
    for format in ["sha1", "sha256"] {
        let f = Fixture::mixed(format);
        let server = f.home().join("server.git");
        let url = server.to_str().unwrap();
        f.git(&["init", "--bare", &format!("--object-format={format}"), url]);
        f.git(&["remote", "add", "origin", url]);
        f.git(&["tag", "-a", "release", "-m", "Publish the annotated object"]);
        let repo = Arc::new(inspect(&f.root).unwrap());
        let db = || Database::open(&f.home().join("state")).unwrap();
        let run = || Service::new(Runner::isolated(f.home()).unwrap(), db()).unwrap();
        let (id, original, tag) = {
            let service = run();
            let mut window = service.session(1);
            let s = status(&mut window, &repo);
            let object = s
                .refs
                .iter()
                .find(|r| r.name == b"refs/tags/release")
                .unwrap()
                .object
                .clone();
            let plan = Plan::new(
                s.clone(),
                Action::PublishTag(
                    "release".into(),
                    object.clone(),
                    "origin".into(),
                    url.into(),
                ),
            );
            let journal = db();
            let (id, _lease) = journal.begin(&plan).unwrap();
            journal.phase(id, "Running", None, false).unwrap();
            // End the connection after an actual receive, before writing the outcome.
            f.git(&["push", "origin", "refs/tags/release:refs/tags/release"]);
            (id, s, object)
        };
        f.git(&["commit", "-am", "Change HEAD"]);
        f.git(&["remote", "rename", "origin", "archive"]);
        let elsewhere = f.home().join("different.git");
        f.git(&[
            "init",
            "--bare",
            &format!("--object-format={format}"),
            elsewhere.to_str().unwrap(),
        ]);
        f.git(&["remote", "add", "origin", elsewhere.to_str().unwrap()]);
        f.git(&["remote", "add", "unsupported", "unknown::address"]);
        let service = run();
        let mut window = service.session(2);
        let now = status(&mut window, &repo);
        assert_ne!(now.status.head, original.status.head);
        let again = Plan::new(
            now.clone(),
            Action::PublishTag("release".into(), tag.clone(), "archive".into(), url.into()),
        );
        assert!(db().begin(&again).is_err());
        window.request(Query::Activity(now.clone(), false));
        let Answer::Activity(log) = event(&mut window, Slot::Activity).unwrap() else {
            panic!()
        };
        assert_eq!(log.entries.len(), 1);
        assert_eq!(log.entries[0].phase, "Interrupted");
        let sent = log.entries[0].sent.clone().unwrap();
        assert_eq!(sent.proposed, tag);
        let lookup = |window: &mut Session| {
            window.request(Query::PublicationTarget(
                now.clone(),
                id,
                Box::new(sent.clone()),
            ));
            let Answer::PublicationTarget(check) = event(window, Slot::Inventory).unwrap() else {
                panic!()
            };
            check
        };
        let check = lookup(&mut window);
        assert_eq!(check.remote, "archive");
        assert_eq!(check.url, url);
        let mut forged = check.clone();
        forged.sent.destination = "refs/heads/main".into();
        window.request(Query::CheckPublication(now.clone(), forged));
        assert!(event(&mut window, Slot::Inventory).is_err());
        f.git(&[
            "remote",
            "set-url",
            "--push",
            "archive",
            elsewhere.to_str().unwrap(),
        ]);
        window.request(Query::CheckPublication(now.clone(), check.clone()));
        assert!(event(&mut window, Slot::Inventory).is_err());
        window.request(Query::PublicationTarget(
            now.clone(),
            id,
            Box::new(sent.clone()),
        ));
        assert!(event(&mut window, Slot::Inventory).is_err());
        assert!(
            db().activity(&repo).unwrap()[0]
                .sent
                .as_ref()
                .unwrap()
                .observation
                .is_none()
        );
        assert!(db().begin(&again).is_err());
        f.git(&["remote", "set-url", "--push", "archive", url]);
        let check = lookup(&mut window);
        window.request(Query::CheckPublication(now.clone(), check.clone()));
        let Answer::CheckedPublication(_, observed) = event(&mut window, Slot::Inventory).unwrap()
        else {
            panic!()
        };
        assert_eq!(observed.tip.as_ref(), Some(&tag));
        assert_eq!(observed.version, 1);
        window.request(Query::CheckPublication(now.clone(), check));
        assert!(event(&mut window, Slot::Inventory).is_err());
        let reopened = db();
        let log = reopened.activity(&repo).unwrap();
        assert_eq!(log[0].phase, "Interrupted");
        assert_eq!(
            log[0].sent.as_ref().unwrap().observation.as_ref(),
            Some(&observed)
        );
        assert_eq!(
            f.git(&["--git-dir", url, "rev-parse", "refs/tags/release"])
                .trim_ascii(),
            tag.full().as_bytes()
        );
        assert_eq!(*status(&mut window, &repo), *now);
        // The protocol cannot distinguish an absent ref from a hidden one.
        f.git(&[
            "--git-dir",
            url,
            "config",
            "uploadpack.hideRefs",
            "refs/tags/release",
        ]);
        window.request(Query::PublicationTarget(
            now.clone(),
            id,
            Box::new(log[0].sent.clone().unwrap()),
        ));
        let Answer::PublicationTarget(latest) = event(&mut window, Slot::Inventory).unwrap() else {
            panic!()
        };
        window.request(Query::CheckPublication(now.clone(), latest));
        let Answer::CheckedPublication(_, hidden) = event(&mut window, Slot::Inventory).unwrap()
        else {
            panic!()
        };
        assert!(hidden.tip.is_none() && hidden.version == 2);
        assert_eq!(
            db().activity(&repo).unwrap()[0]
                .sent
                .as_ref()
                .unwrap()
                .observation
                .as_ref(),
            Some(&hidden)
        );
        assert_eq!(
            f.git(&["--git-dir", url, "rev-parse", "refs/tags/release"])
                .trim_ascii(),
            tag.full().as_bytes()
        );
        let (next, _lease) = reopened.begin(&again).unwrap();
        reopened.phase(next, "Canceled", None, true).unwrap();
        assert!(
            f.git(&["--git-dir", elsewhere.to_str().unwrap(), "for-each-ref"])
                .is_empty()
        );
        for path in fs::read_dir(f.home().join("state")).unwrap() {
            let path = path.unwrap().path();
            if path.is_file() {
                let bytes = fs::read(path).unwrap();
                assert!(!bytes.windows(url.len()).any(|p| p == url.as_bytes()));
            }
        }
    }
}

#[test]
fn interrupted_commit_stays_visible_without_attributing_later_changes() {
    for format in ["sha1", "sha256"] {
        let f = Fixture::mixed(format);
        f.git(&["worktree", "add", "-b", "peer", "../peer", "main"]);
        let repo = Arc::new(inspect(&f.root).unwrap());
        let sibling = Arc::new(inspect(&f.home().join("peer")).unwrap());
        let dir = f.home().join("state");
        let db = Database::open(&dir).unwrap();
        let service = Service::new(
            Runner::isolated(f.home()).unwrap(),
            Database::open(&dir).unwrap(),
        )
        .unwrap();
        let mut window = service.session(1);
        let before = status(&mut window, &repo);
        let plan = Plan::new(
            before.clone(),
            Action::CommitIndex {
                message: "Never sent".into(),
            },
        );
        let (id, lease) = db.begin(&plan).unwrap();
        db.phase(id, "Running", None, false).unwrap();
        drop(lease);
        let sql = rusqlite::Connection::open(dir.join("Arbor.sqlite")).unwrap();
        sql.execute("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i < 505)
             INSERT INTO operations(checkout,shared,action,phase,finished)
             SELECT checkout,shared,'Stage changes','Applied',unixepoch() FROM operations,n WHERE id=?",[id]).unwrap();
        drop(sql);
        f.git(&["commit", "-m", "Unrelated external commit"]);
        let tip = f.git(&["rev-parse", "HEAD"]);
        let index = f.git(&["ls-files", "-s", "-z"]);
        let inspect = |session: &mut Session, s: Arc<Snapshot>, all| {
            session.request(Query::Activity(s, all));
            let Answer::Activity(log) = event(session, Slot::Activity).unwrap() else {
                panic!()
            };
            log
        };
        let log = inspect(&mut window, before.clone(), false);
        assert!(log.checked.is_none() && log.undo_parent.is_none());
        let now = status(&mut window, &repo);
        assert_ne!(now.status.head, before.status.head);
        let log = inspect(&mut window, now.clone(), false);
        assert_eq!(log.checked, Some(now));
        assert_eq!(log.entries.len(), 501);
        let row = log.entries.last().unwrap();
        assert_eq!((row.id, row.phase.as_str()), (id, "Interrupted"));
        assert_eq!(
            row.before.as_ref(),
            before.status.head.as_ref().unwrap().oid()
        );
        assert!(row.after.is_none() && !row.sibling);
        let other = status(&mut window, &sibling);
        assert!(
            inspect(&mut window, other.clone(), false)
                .entries
                .is_empty()
        );
        let peers = inspect(&mut window, other, true);
        assert!(peers.entries.last().unwrap().sibling);
        assert!(peers.entries.last().unwrap().after.is_none());
        assert_eq!(f.git(&["rev-parse", "HEAD"]), tip);
        assert_eq!(f.git(&["ls-files", "-s", "-z"]), index);
    }
}

#[test]
fn broken_git_metadata_never_opens_a_parent_or_offers_setup() {
    use std::os::unix::fs::symlink;
    let f = Fixture::mixed("sha1");
    let child = f.root.join("independent");
    fs::create_dir_all(child.join("src")).unwrap();
    symlink("missing-pointer", child.join(".git")).unwrap();
    assert!(
        inspect(&child.join("src")).is_err(),
        "A broken .git link selected the outer checkout"
    );
    let archive = f.root.join("damaged.git");
    fs::create_dir_all(archive.join("objects")).unwrap();
    fs::write(archive.join("HEAD"), b"ref: refs/heads/main\n").unwrap();
    assert!(
        inspect(&archive).is_err(),
        "Incomplete bare metadata selected the outer checkout"
    );
    symlink("missing-common", f.root.join(".git/commondir")).unwrap();
    assert!(
        inspect(&f.root).is_err(),
        "A dangling commondir was ignored"
    );
    let service = Service::new(
        Runner::isolated(f.home()).unwrap(),
        Database::open(&f.home().join("state")).unwrap(),
    )
    .unwrap();
    let mut session = service.session(1);
    for bad in [
        archive,
        child,
        f.root.clone(),
        f.home().join("absent"),
        f.root.join("README.md"),
    ] {
        session.request(Query::Inspect(bad));
        assert!(event(&mut session, Slot::Library).is_err());
    }
}

#[test]
fn ordinary_folder_review_binds_selection_and_leaves_files_unstaged() {
    use arbor_app::store::Local;
    use std::os::unix::fs::symlink;
    let f = Fixture::new("sha1");
    f.git(&["config", "--global", "init.defaultBranch", "trunk"]);
    let original = f.home().join("New project");
    let alias = f.home().join("Alias");
    fs::create_dir(&original).unwrap();
    fs::write(original.join("notes.txt"), b"existing\n").unwrap();
    symlink(&original, &alias).unwrap();
    let db = || Database::open(&f.home().join("state")).unwrap();
    let service = Service::new(Runner::isolated(f.home()).unwrap(), db()).unwrap();
    let mut session = service.session(11);
    let selected = |s: &mut Session| {
        s.request(Query::Inspect(alias.clone()));
        let Answer::Unversioned(path, folder) = event(s, Slot::Library).unwrap() else {
            panic!()
        };
        assert_eq!(path, alias);
        assert_eq!(folder.canonical, original.canonicalize().unwrap());
        Query::ReviewFolder(path, folder)
    };
    // Dismissing the offer runs no initializer or bookmark update.
    drop(selected(&mut session));
    assert!(!original.join(".git").exists());
    assert!(db().library(Local::Bookmarks).unwrap().is_empty());
    // Retarget the alias after selection but before asking for review.
    let query = selected(&mut session);
    let saved = f.home().join("saved-link");
    fs::rename(&alias, &saved).unwrap();
    symlink(&f.root, &alias).unwrap();
    session.request(query);
    assert!(event(&mut session, Slot::Setup).is_err());
    fs::rename(&saved, &alias).unwrap();
    let review = |s: &mut Session| {
        let q = selected(s);
        s.request(q);
        let Answer::SetupReview(review) = event(s, Slot::Setup).unwrap() else {
            panic!()
        };
        assert!(review.nonempty && review.existing.is_some());
        assert_eq!(review.initial_branch.as_deref(), Some("trunk"));
        assert!(!original.join(".git").exists());
        review
    };
    let first = review(&mut session);
    let moved = f.home().join("moved");
    fs::rename(&original, &moved).unwrap();
    fs::create_dir(&original).unwrap();
    fs::write(original.join("notes.txt"), b"replacement\n").unwrap();
    session.request(Query::Setup(first, String::new()));
    assert!(event(&mut session, Slot::Setup).is_err());
    assert!(!original.join(".git").exists() && !moved.join(".git").exists());
    let second = review(&mut session);
    session.request(Query::Setup(second, String::new()));
    let Answer::Opening(repo, false, _lease, None) = event(&mut session, Slot::Setup).unwrap()
    else {
        panic!()
    };
    assert_eq!(repo.root.canonical, original.canonicalize().unwrap());
    assert_eq!(
        fs::read(original.join("notes.txt")).unwrap(),
        b"replacement\n"
    );
    assert_eq!(fs::read(moved.join("notes.txt")).unwrap(), b"existing\n");
    let path = original.to_str().unwrap();
    assert_eq!(
        f.git(&["-C", path, "symbolic-ref", "HEAD"]),
        b"refs/heads/trunk\n"
    );
    assert!(f.git(&["-C", path, "ls-files", "--stage"]).is_empty());
    assert!(db().library(Local::Bookmarks).unwrap().is_empty());
}

#[test]
fn discovery_keeps_the_selected_location_even_for_a_trusted_checkout() {
    use arbor_app::store::Local;
    let f = Fixture::mixed("sha256");
    let db = Database::open(&f.home().join("state")).unwrap();
    let repo = Arc::new(inspect(&f.root).unwrap());
    db.library(Local::Remember(repo.clone(), true)).unwrap();
    let alias = f.home().join("via link");
    std::os::unix::fs::symlink(&f.root, &alias).unwrap();
    let service = Service::new(Runner::isolated(f.home()).unwrap(), db).unwrap();
    let mut session = service.session(1);
    for path in [alias, f.root.join("src/http"), repo.root.canonical.clone()] {
        session.request(Query::Inspect(path.clone()));
        let Answer::Opening(found, true, _lease, selected) =
            event(&mut session, Slot::Library).unwrap()
        else {
            panic!()
        };
        assert_eq!(found, repo);
        assert_eq!(selected, (path != repo.root.canonical).then_some(path));
    }
}

#[test]
fn interrupted_clone_is_reviewable_across_process_exit_without_retry() {
    use std::path::PathBuf;
    const CHILD: &str = "ARBOR_TEST_SETUP_EXIT";
    if let Some(home) = std::env::var_os(CHILD) {
        let home = PathBuf::from(home);
        assert_eq!(
            fs::read(home.join("marker")).unwrap(),
            b"isolated setup owner"
        );
        let service = Service::new(
            Runner::new(Fixture::launcher(), home.clone()).unwrap(),
            Database::open(&home.join("state")).unwrap(),
        )
        .unwrap();
        let mut s = service.session(31);
        s.request(Query::ReviewSetup {
            destination: home.join("Destination"),
            source: Some("https://host.invalid/private/account-secret.git".into()),
            existing: false,
        });
        let Answer::SetupReview(review) = event(&mut s, Slot::Setup).unwrap() else {
            panic!()
        };
        s.request(Query::Setup(review, "private-branch".into()));
        wait(|| home.join("paused").is_file().then_some(()));
        std::process::exit(85);
    }
    let f = Fixture::new("sha1");
    fs::write(f.home().join("marker"), "isolated setup owner").unwrap();
    f.git_script(
        r#"set -eu
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
case " $* " in
    *" clone --progress "*)
        /usr/bin/git init -q -b main -- .
        echo retained >notes
        echo clone >>"$HOME/attempts"
        echo wait >"$HOME/paused"
        i=0
        while [ ! -f "$HOME/release" ] && [ "$i" -lt 300 ]; do
            sleep .05
            i=$((i+1))
        done
        echo kept >later
        exit 1 ;;
esac
exec /usr/bin/git "$@"
"#,
    );
    let owner = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "interrupted_clone_is_reviewable_across_process_exit_without_retry",
            "--nocapture",
        ])
        .env(CHILD, f.home())
        .output()
        .unwrap();
    assert_eq!(
        owner.status.code(),
        Some(85),
        "{}",
        String::from_utf8_lossy(&owner.stderr)
    );
    let dest = f.home().join("Destination");
    let db = || Database::open(&f.home().join("state")).unwrap();
    let service = Service::new(Runner::isolated(f.home()).unwrap(), db()).unwrap();
    let mut peer = service.session(32);
    let storage = db();
    let active = storage.setup_notices().unwrap().remove(0);
    assert!(active.active && active.cloning);
    assert_eq!(
        active.destination,
        f.home().canonicalize().unwrap().join("Destination")
    );
    assert!(!dest.exists());
    let stage = active.preparation.clone().unwrap();
    peer.request(Query::VerifySetup(
        active.clone(),
        active.destination.clone(),
        true,
    ));
    assert!(
        matches!(event(&mut peer,Slot::SetupNotices).unwrap(),Answer::SetupLocation(_,path,true) if path==stage)
    );
    peer.request(Query::Inspect(stage.clone()));
    let premature_open = event(&mut peer, Slot::Library);
    assert!(storage.dismiss_setup(&active).is_err());
    assert!(
        storage
            .begin_setup(active.destination.clone(), false)
            .is_err()
    );
    let sqlite = rusqlite::Connection::open(f.home().join("state/Arbor.sqlite")).unwrap();
    let persisted: Vec<u8> = sqlite
        .query_row(
            "SELECT value FROM settings WHERE key GLOB 'setup/v1/*'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!String::from_utf8_lossy(&persisted).contains("account-secret"));
    assert!(!String::from_utf8_lossy(&persisted).contains("private-branch"));
    let original = dest.clone();
    let dest = f.home().join("Moved");
    fs::rename(&stage, &dest).unwrap();
    fs::create_dir(&original).unwrap();
    fs::write(original.join("notes"), b"unrelated").unwrap();
    peer.request(Query::Inspect(dest.clone()));
    let moved_open = event(&mut peer, Slot::Library);
    fs::write(f.home().join("release"), "finish").unwrap();
    wait(|| dest.join("later").is_file().then_some(()));
    assert!(
        moved_open.is_err(),
        "offered the active checkout for trust after a rename"
    );
    assert_eq!(fs::read(original.join("notes")).unwrap(), b"unrelated");
    assert!(!original.join("later").exists());
    assert!(
        premature_open.is_err(),
        "allowed opening the unfinished destination"
    );
    wait(|| (!storage.setup_notices().unwrap()[0].active).then_some(()));
    peer.request(Query::SetupNotices(None, true));
    let Answer::SetupNotices(notices, true) = event(&mut peer, Slot::SetupNotices).unwrap() else {
        panic!()
    };
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].attempt, active.attempt);
    assert!(!notices[0].active);
    assert!(notices[0].directory.is_some());
    peer.request(Query::VerifySetup(
        notices[0].clone(),
        original.clone(),
        true,
    ));
    assert!(
        event(&mut peer, Slot::SetupNotices)
            .unwrap_err()
            .to_string()
            .contains("different folder")
    );
    peer.request(Query::VerifySetup(notices[0].clone(), dest.clone(), false));
    let Answer::SetupLocation(found, path, false) = event(&mut peer, Slot::SetupNotices).unwrap()
    else {
        panic!()
    };
    assert_eq!(path, dest.canonicalize().unwrap());
    assert_eq!(found, notices[0]);
    peer.request(Query::Inspect(original.clone()));
    assert!(event(&mut peer, Slot::Library).is_err());
    assert!(db().begin_setup(path.clone(), false).is_err());
    assert!(db().begin_setup(path.join("another"), false).is_err());
    peer.request(Query::Inspect(dest.clone()));
    assert!(event(&mut peer, Slot::Library).is_err());
    peer.request(Query::SetupNotices(Some(notices[0].clone()), false));
    let Answer::SetupNotices(empty, false) = event(&mut peer, Slot::SetupNotices).unwrap() else {
        panic!()
    };
    assert!(empty.is_empty() && db().setup_notices().unwrap().is_empty());
    peer.request(Query::VerifySetup(found, path, true));
    assert!(event(&mut peer, Slot::SetupNotices).is_err());
    peer.request(Query::Inspect(dest.clone()));
    assert!(matches!(
        event(&mut peer, Slot::Library).unwrap(),
        Answer::Opening(_, false, _, _)
    ));
    assert_eq!(fs::read(dest.join("later")).unwrap(), b"kept\n");
    assert_eq!(fs::read(dest.join("notes")).unwrap(), b"retained\n");
    assert_eq!(fs::read(f.home().join("attempts")).unwrap(), b"clone\n");
}

#[test]
fn setup_requires_durable_intent_and_protects_the_unfinished_folder() {
    let f = Fixture::new("sha1");
    let dir = f.home().join("state");
    let db = || Database::open(&dir).unwrap();
    let service = Service::new(Runner::isolated(f.home()).unwrap(), db()).unwrap();
    let mut s = service.session(76);
    let dest = f.home().canonicalize().unwrap().join("New project");
    let review = |s: &mut Session| {
        s.request(Query::ReviewSetup {
            destination: dest.clone(),
            source: None,
            existing: false,
        });
        let Answer::SetupReview(review) = event(s, Slot::Setup).unwrap() else {
            panic!()
        };
        review
    };
    let approved = review(&mut s);
    let sqlite = rusqlite::Connection::open(dir.join("Arbor.sqlite")).unwrap();
    sqlite.execute_batch("CREATE TRIGGER setup_fault BEFORE INSERT ON settings WHEN NEW.key GLOB 'setup/v1/*' BEGIN SELECT RAISE(ABORT, 'no space'); END;").unwrap();
    s.request(Query::Setup(approved, "main".into()));
    assert!(event(&mut s, Slot::Setup).is_err());
    assert!(!dest.exists());
    assert!(db().setup_notices().unwrap().is_empty());
    sqlite.execute_batch("DROP TRIGGER setup_fault;").unwrap();
    let approved = review(&mut s);
    s.request(Query::Setup(approved, "main".into()));
    assert!(matches!(
        event(&mut s, Slot::Setup).unwrap(),
        Answer::Opening(_, false, _, _)
    ));
    assert!(db().setup_notices().unwrap().is_empty());

    let project = f.home().canonicalize().unwrap().join("existing");
    let prepared = project.join(".arbor-init-test");
    fs::create_dir_all(&prepared).unwrap();
    f.git(&["init", "-b", "topic", "--", prepared.to_str().unwrap()]);
    fs::write(project.join("notes"), b"preserved").unwrap();
    let (reminder, lease) = db().begin_setup(project.clone(), false).unwrap();
    drop(lease);
    for path in [&project, &prepared] {
        s.request(Query::Inspect(path.clone()));
        let error = event(&mut s, Slot::Library).unwrap_err();
        assert!(error.to_string().contains("Review Setup"));
    }
    db().dismiss_setup(&reminder).unwrap();
    assert!(!project.join(".git").exists());
    assert_eq!(fs::read(project.join("notes")).unwrap(), b"preserved");
    assert!(prepared.join(".git/HEAD").is_file());
    s.request(Query::Inspect(project));
    assert!(matches!(
        event(&mut s, Slot::Library).unwrap(),
        Answer::Unversioned(..)
    ));
}

#[test]
fn setup_stops_before_git_if_recording_directory_fails() {
    let f = Fixture::new("sha1");
    let dir = f.home().join("state");
    let db = || Database::open(&dir).unwrap();
    let service = Service::new(Runner::isolated(f.home()).unwrap(), db()).unwrap();
    let mut session = service.session(49);
    let dest = f.home().canonicalize().unwrap().join("New checkout");
    let sqlite = rusqlite::Connection::open(dir.join("Arbor.sqlite")).unwrap();
    sqlite.execute_batch("CREATE TRIGGER fail_identity BEFORE INSERT ON settings WHEN NEW.key GLOB 'setup-directory/v1/*' BEGIN SELECT RAISE(ABORT, 'no space'); END;").unwrap();
    for source in [None, Some(f.root.to_str().unwrap().to_owned())] {
        session.request(Query::ReviewSetup {
            destination: dest.clone(),
            source,
            existing: false,
        });
        let Answer::SetupReview(review) = event(&mut session, Slot::Setup).unwrap() else {
            panic!()
        };
        session.request(Query::Setup(review, String::new()));
        let err = event(&mut session, Slot::Setup).unwrap_err();
        assert!(err.to_string().contains("no space"), "{err}");
        assert_eq!(dest.read_dir().unwrap().count(), 0);
        let reminder = db().setup_notices().unwrap().remove(0);
        assert!(reminder.directory.is_none() && !reminder.active);
        assert!(db().verify_setup(&reminder, &dest).is_err());
        db().dismiss_setup(&reminder).unwrap();
        fs::remove_dir(&dest).unwrap();
    }
}

#[test]
fn moved_create_guards_nested_repositories_and_survives_incomplete_dismissal() {
    let f = Fixture::new("sha1");
    let dir = f.home().join("state");
    let db = || Database::open(&dir).unwrap();
    let parent = f.home().canonicalize().unwrap();
    let original = parent.join("Project");
    let moved = parent.join("Relocated");
    fs::create_dir_all(original.join(".arbor-init-partial")).unwrap();
    let (unbound, guard) = db().begin_setup(original.clone(), false).unwrap();
    let item = db()
        .bind_setup(&unbound, &arbor_git::identity(&original).unwrap())
        .unwrap();
    fs::rename(&original, &moved).unwrap();
    let inner = moved.join(".arbor-init-partial");
    f.git(&["init", "-b", "topic", "--", inner.to_str().unwrap()]);
    let alias = parent.join("Alias");
    std::os::unix::fs::symlink(&moved, &alias).unwrap();
    assert_eq!(db().verify_setup(&item, &alias).unwrap(), moved);
    assert!(db().dismiss_setup(&item).is_err());
    drop(guard);
    assert!(db().dismiss_setup(&unbound).is_err());
    let sqlite = rusqlite::Connection::open(dir.join("Arbor.sqlite")).unwrap();
    sqlite.execute_batch("CREATE TRIGGER fail_clear BEFORE DELETE ON settings WHEN OLD.key GLOB 'setup/v1/*' BEGIN SELECT RAISE(ABORT, 'no space'); END;").unwrap();
    assert!(db().dismiss_setup(&item).is_err());
    assert_eq!(db().setup_notices().unwrap(), std::slice::from_ref(&item));
    let service = Service::new(Runner::isolated(f.home()).unwrap(), db()).unwrap();
    let mut peer = service.session(55);
    for path in [&inner, &moved, &alias] {
        peer.request(Query::Inspect(path.clone()));
        let err = event(&mut peer, Slot::Library).unwrap_err();
        assert!(err.to_string().contains("Review Setup"), "{err}");
    }
    sqlite.execute_batch("DROP TRIGGER fail_clear;").unwrap();
    db().dismiss_setup(&item).unwrap();
    let remaining: i64 = sqlite
        .query_row(
            "SELECT count(*) FROM settings WHERE key GLOB 'setup*'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(remaining, 0);
    assert!(inner.join(".git/HEAD").is_file());
    assert!(!original.exists());
}

#[test]
fn recorded_clone_publishes_the_requested_root_before_trust() {
    let f = Fixture::mixed("sha256");
    let db = || Database::open(&f.home().join("state")).unwrap();
    let service = Service::new(Runner::isolated(f.home()).unwrap(), db()).unwrap();
    let mut session = service.session(76);
    let parent = f.home().canonicalize().unwrap().join("Clones");
    fs::create_dir(&parent).unwrap();
    let destination = parent.join("My Checkout");
    session.request(Query::ReviewSetup {
        destination: destination.clone(),
        source: Some(f.root.to_str().unwrap().into()),
        existing: false,
    });
    let Answer::SetupReview(review) = event(&mut session, Slot::Setup).unwrap() else {
        panic!()
    };
    session.request(Query::Setup(review, "main".into()));
    let Answer::Opening(repo, false, _, None) = event(&mut session, Slot::Setup).unwrap() else {
        panic!()
    };
    assert_eq!(repo.root.canonical, destination);
    assert_eq!(fs::read(destination.join("README.md")).unwrap(), b"Atlas\n");
    assert_eq!(parent.read_dir().unwrap().count(), 1);
    assert!(db().setup_notices().unwrap().is_empty());
}

/// Behaves like Git until asked to write.
struct Broken(Runner);
impl arbor_app::GitRead for Broken {
    async fn recorded_setup(
        &self,
        review: arbor_app::SetupReview,
        branch: String,
        cancel: arbor_app::Cancellation,
        store: Arc<dyn Store>,
    ) -> anyhow::Result<arbor_domain::Checkout> {
        self.0.recorded_setup(review, branch, cancel, store).await
    }
    fn verify_checkout(&self, repo: &arbor_domain::Checkout) -> anyhow::Result<()> {
        self.0.verify_checkout(repo)
    }
    fn restore_preview(
        &self,
        s: &Snapshot,
        record: &arbor_app::operations::Archive,
    ) -> Option<(u32, Vec<u8>)> {
        self.0.restore_preview(s, record)
    }
    async fn removal_issue(
        &self,
        s: &Snapshot,
        cancel: &arbor_app::Cancellation,
    ) -> Option<&'static str> {
        self.0.removal_issue(s, cancel).await
    }
    async fn recovery_refs(
        &self,
        repo: &arbor_domain::Checkout,
        cancel: &arbor_app::Cancellation,
    ) -> anyhow::Result<arbor_app::operations::RecoveryRefs> {
        self.0.recovery_refs(repo, cancel).await
    }
    async fn read(&self, query: Query, cancel: arbor_app::Cancellation) -> anyhow::Result<Answer> {
        self.0.read(query, cancel).await
    }
}
impl arbor_app::operations::GitWrite for Broken {
    async fn execute(
        &self,
        _: Plan,
        _: Arc<dyn Store>,
    ) -> anyhow::Result<arbor_app::operations::Receipt> {
        panic!("Expected by this test")
    }
}

#[test]
fn a_crashed_write_still_answers_and_frees_the_window() {
    let f = Fixture::mixed("sha1");
    let repo = Arc::new(inspect(&f.root).unwrap());
    let git = Broken(Runner::isolated(f.home()).unwrap());
    let store = Database::open(&f.home().join("store")).unwrap();
    let service = Service::new(git, store).unwrap();
    let mut session = service.session(1);
    let s = status(&mut session, &repo);
    let message = "Never lands".to_owned();
    let plan = Plan::new(s, Action::CommitIndex { message });
    session.request(Query::Write(plan));
    let error = event(&mut session, Slot::Write).unwrap_err();
    assert!(error.to_string().contains("internal error"), "{error}");
    assert!(!session.pending(Slot::Write));
    // The repository is not left locked for the next request.
    status(&mut session, &repo);
}

#[test]
fn reads_that_touch_git_files_do_not_start_another_refresh() {
    let f = Fixture::mixed("sha1");
    f.git(&["config", "core.splitIndex", "true"]);
    f.git(&["update-index", "--split-index"]);
    let store = Database::open(&f.home().join("store")).unwrap();
    let service = Service::new(Runner::isolated(f.home()).unwrap(), store).unwrap();
    let mut session = service.session(1);
    session.request(Query::Inspect(f.root.clone()));
    let (_, answer) = wait(|| session.poll());
    let Answer::Opening(repo, _, lease, _) = answer.unwrap() else {
        panic!()
    };
    session.watch(repo.clone(), lease);
    let mut count = |time: Duration| {
        let start = Instant::now();
        let mut refreshes = 0;
        while start.elapsed() < time {
            if session.changed() {
                session.request(Query::Status(repo.clone()));
            }
            if let Some((slot, answer)) = session.poll() {
                assert_eq!(slot, Slot::Status);
                answer.unwrap();
                refreshes += 1;
            }
            sleep(Duration::from_millis(10));
        }
        refreshes
    };
    count(Duration::from_secs(2));
    assert_eq!(count(Duration::from_secs(3)), 0);
    // Real changes still arrive, in the checkout and in Git's own files.
    f.write("README.md", "edited elsewhere\n");
    assert!(count(Duration::from_secs(2)) > 0);
    f.git(&["branch", "made-elsewhere"]);
    assert!(count(Duration::from_secs(2)) > 0);
}

fn opened(service: &Service, root: &std::path::Path) -> (Session, Arc<arbor_domain::Checkout>) {
    let mut session = service.session(1);
    session.request(Query::Inspect(root.to_owned()));
    let (_, answer) = wait(|| session.poll());
    let Answer::Opening(repo, _, lease, _) = answer.unwrap() else {
        panic!()
    };
    session.watch(repo.clone(), lease);
    (session, repo)
}

/// Checking one file takes three seconds while `slow` exists, and its saved
/// file time is wrong, as after a restored backup.
fn slow_checkout() -> Fixture {
    let f = Fixture::new("sha1");
    let filter = f.home().join("clean.sh");
    fs::write(
        &filter,
        "#!/bin/sh\ncd \"${0%/*}\"\nif [ -e slow ]; then\n: > busy\nsleep 3\nrm -f busy\nfi\ncat\n",
    )
    .unwrap();
    fs::set_permissions(&filter, fs::Permissions::from_mode(0o755)).unwrap();
    f.git(&["config", "filter.big.clean", filter.to_str().unwrap()]);
    f.write(".gitattributes", "*.big filter=big\n");
    f.write("asset.big", "contents\n");
    f.write("note", "one\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "Base"]);
    fs::File::options()
        .write(true)
        .open(f.root.join("asset.big"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(5000))
        .unwrap();
    fs::write(f.home().join("slow"), "").unwrap();
    f
}

/// Someone commits in a terminal while Arbor is open and looks idle.
#[test]
fn a_slow_status_does_not_lock_the_index_for_others() {
    let f = slow_checkout();
    let store = Database::open(&f.home().join("store")).unwrap();
    let service = Service::new(Runner::isolated(f.home()).unwrap(), store).unwrap();
    let (mut session, repo) = opened(&service, &f.root);
    status(&mut session, &repo);
    f.write("note", "two\n");
    sleep(Duration::from_millis(500));
    assert!(!session.pending(Slot::Status));
    let add = f.command().args(["add", "note"]).output().unwrap();
    session.request(Query::Status(repo.clone()));
    event(&mut session, Slot::Status).unwrap();
    assert!(add.status.success(), "git add failed");
}

/// A linked worktree in a folder called lfs. Git names its metadata the same.
#[test]
fn a_worktree_with_a_reserved_name_still_refreshes() {
    for name in ["ordinary", "lfs", "objects"] {
        let f = Fixture::mixed("sha1");
        let path = f.home().join("trees").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        f.git(&[
            "worktree",
            "add",
            "-b",
            "peer",
            path.to_str().unwrap(),
            "main",
        ]);
        let store = Database::open(&f.home().join("store")).unwrap();
        let service = Service::new(Runner::isolated(f.home()).unwrap(), store).unwrap();
        fs::write(path.join("README.md"), "edited\n").unwrap();
        let (mut session, repo) = opened(&service, &path);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if session.changed() {
                session.request(Query::Status(repo.clone()));
            }
            let _ = session.poll();
            sleep(Duration::from_millis(20));
        }
        f.git(&["-C", path.to_str().unwrap(), "add", "README.md"]);
        let start = Instant::now();
        let mut noticed = false;
        while start.elapsed() < Duration::from_secs(5) && !noticed {
            noticed = session.changed();
            sleep(Duration::from_millis(20));
        }
        assert!(noticed, "{name}: git add went unnoticed");
    }
}

/// Saving file times after a slow status holds off writes. Each one ends it.
#[test]
fn a_write_from_any_window_ends_the_hidden_refresh() {
    let f = slow_checkout();
    let store = Database::open(&f.home().join("store")).unwrap();
    let service = Service::new(Runner::isolated(f.home()).unwrap(), store).unwrap();
    let (mut first, repo) = opened(&service, &f.root);
    let (mut second, _) = opened(&service, &f.root);
    let s = status(&mut first, &repo);
    // Status has ended, so this is the refresh that nobody asked for.
    started(&f);
    fs::remove_file(f.home().join("slow")).unwrap();
    let start = Instant::now();
    let branch = Action::Branch {
        name: "quick".into(),
        start: None,
        switch: false,
    };
    second.request(Query::Write(Plan::new(s, branch)));
    event(&mut second, Slot::Write).unwrap();
    let took = start.elapsed();
    assert!(took < Duration::from_millis(1800), "{took:?}");
}

fn started(f: &Fixture) {
    let start = Instant::now();
    while !f.home().join("busy").exists() {
        assert!(start.elapsed() < Duration::from_secs(8), "never started");
        sleep(Duration::from_millis(10));
    }
}

/// Git leaves an index alone that changed while it compared the files.
#[test]
fn a_hidden_refresh_is_repeated_if_the_index_changed_meanwhile() {
    let f = slow_checkout();
    let store = Database::open(&f.home().join("store")).unwrap();
    let service = Service::new(Runner::isolated(f.home()).unwrap(), store).unwrap();
    let (mut session, repo) = opened(&service, &f.root);
    status(&mut session, &repo);
    started(&f);
    f.write("note", "two\n");
    f.git(&["add", "note"]);
    // Two more comparisons of three seconds, then nothing is left to save.
    let start = Instant::now();
    loop {
        let index = fs::read(f.root.join(".git/index")).unwrap();
        sleep(Duration::from_secs(4));
        if index == fs::read(f.root.join(".git/index")).unwrap() && !f.home().join("busy").exists()
        {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(20));
    }
    let start = Instant::now();
    status(&mut session, &repo);
    let took = start.elapsed();
    assert!(took < Duration::from_secs(2), "{took:?}");
}

/// Hidden work in some windows must not hold up what others show.
#[test]
fn hidden_refreshes_leave_other_windows_alone() {
    let slow: Vec<_> = (0..3).map(|_| slow_checkout()).collect();
    let quick = Fixture::mixed("sha1");
    let store = Database::open(&quick.home().join("store")).unwrap();
    let service = Service::new(Runner::isolated(quick.home()).unwrap(), store).unwrap();
    let mut windows: Vec<_> = slow.iter().map(|f| opened(&service, &f.root)).collect();
    let (mut other, repo) = opened(&service, &quick.root);
    for (session, repo) in &mut windows {
        session.request(Query::Status(repo.clone()));
    }
    for (session, _) in &mut windows {
        event(session, Slot::Status).unwrap();
    }
    let start = Instant::now();
    while !slow.iter().any(|f| f.home().join("busy").exists()) {
        assert!(start.elapsed() < Duration::from_secs(5), "never started");
        sleep(Duration::from_millis(10));
    }
    let start = Instant::now();
    status(&mut other, &repo);
    let took = start.elapsed();
    assert!(took < Duration::from_millis(1500), "{took:?}");
}

/// One checkout waits for its turn when its window closes.
#[test]
fn a_closed_window_ends_a_hidden_refresh_that_has_not_started() {
    let slow: Vec<_> = (0..2).map(|_| slow_checkout()).collect();
    let store = Database::open(&slow[0].home().join("store")).unwrap();
    let service = Service::new(Runner::isolated(slow[0].home()).unwrap(), store).unwrap();
    let mut windows: Vec<_> = slow.iter().map(|f| opened(&service, &f.root)).collect();
    for (session, repo) in &mut windows {
        session.request(Query::Status(repo.clone()));
    }
    for (session, _) in &mut windows {
        event(session, Slot::Status).unwrap();
    }
    let busy = |i: usize| slow[i].home().join("busy").exists();
    let start = Instant::now();
    while !busy(0) && !busy(1) {
        assert!(start.elapsed() < Duration::from_secs(5), "never started");
        sleep(Duration::from_millis(10));
    }
    let waiting = usize::from(busy(0));
    let index = || fs::read(slow[waiting].root.join(".git/index")).unwrap();
    let before = index();
    drop(windows.remove(waiting));
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        assert!(!busy(waiting), "read a closed checkout");
        sleep(Duration::from_millis(20));
    }
    assert!(index() == before);
}

/// Nothing would start the search again if the write failed.
#[test]
fn a_search_goes_on_when_a_write_starts() {
    let f = Fixture::linear();
    let store = Database::open(&f.home().join("store")).unwrap();
    let service = Service::new(Runner::isolated(f.home()).unwrap(), store).unwrap();
    let (mut session, repo) = opened(&service, &f.root);
    let s = status(&mut session, &repo);
    let tips = s.status.head.iter().filter_map(|h| h.oid().cloned());
    session.request(Query::History(repo, tips.collect(), 0, String::new()));
    let branch = Action::Branch {
        name: "beside-a-search".into(),
        start: None,
        switch: false,
    };
    session.request(Query::Write(Plan::new(s, branch)));
    assert!(session.pending(Slot::History) && session.pending(Slot::Write));
    let mut answered = Vec::new();
    while answered.len() < 2 {
        let (slot, answer) = wait(|| session.poll());
        assert!(answer.is_ok());
        answered.push(slot);
    }
    assert!(answered.contains(&Slot::History) && answered.contains(&Slot::Write));
}
