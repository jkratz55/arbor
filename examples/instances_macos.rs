//! Two native processes sharing a state directory. No repository arguments.
#[cfg(all(target_os = "macos", feature = "ui-bench"))]
fn main() {
    use arbor_app::operations::Journal;
    use arbor_fixtures::Fixture;
    use std::{
        env, fs,
        io::Write,
        os::unix::fs::PermissionsExt,
        process::{Child, Command, Stdio},
        thread::sleep,
        time::{Duration, Instant},
    };
    assert_eq!(env::args_os().count(), 1);
    if let Some(role) = env::var_os("ARBOR_INSTANCE_CHILD") {
        let peer = match role.to_str() {
            Some("peer") => true,
            Some("owner") => false,
            _ => panic!("Unknown role"),
        };
        let home = env::current_dir().unwrap();
        assert_eq!(
            home.parent().unwrap(),
            env::temp_dir().canonicalize().unwrap()
        );
        assert!(
            home.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".tmp")
        );
        let mut ticket = String::new();
        std::io::stdin().read_line(&mut ticket).unwrap();
        let launch = home.join(if peer { "peer.start" } else { "owner.start" });
        assert!(ticket.len() >= 32 && fs::read_to_string(&launch).unwrap() == ticket);
        fs::remove_file(launch).unwrap();
        let checkout = home.join(if peer { "linked" } else { "atlas" });
        assert_eq!(checkout.canonicalize().unwrap(), checkout);
        assert_eq!(
            arbor_git::inspect(&checkout).unwrap().common.canonical,
            home.join("atlas/.git")
        );
        arbor_macos::instance_probe(peer);
        arbor_macos::run(
            arbor_git::Runner::isolated(&home).unwrap(),
            arbor_store::Database::open(&home.join("data")).unwrap(),
            Some(checkout),
            true,
        );
        return;
    }
    struct Process(Child);
    impl Drop for Process {
        fn drop(&mut self) {
            if let Ok(None) = self.0.try_wait() {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }
    for format in ["sha1", "sha256"] {
        let f = Fixture::mixed(format);
        f.git(&["worktree", "add", "-b", "peer", "../linked", "main"]);
        let expected = f.git(&["write-tree"]);
        let start = f.git(&["rev-parse", "HEAD"]);
        let hook = ".git/hooks/pre-commit";
        f.write(
            hook,
            r#"#!/bin/sh
echo invoked >> "$HOME/entered"
n=0
while [ ! -e "$HOME/release" ]; do
  sleep 0.05
  n=$((n+1))
  if [ "$n" -gt 450 ]; then exit 1; fi
done
"#,
        );
        fs::set_permissions(f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
        let launch = |role: &str| {
            let mut secret = [0u8; 24];
            std::io::Read::read_exact(&mut fs::File::open("/dev/urandom").unwrap(), &mut secret)
                .unwrap();
            let ticket = format!("{secret:x?}\n");
            fs::write(f.home().join(format!("{role}.start")), &ticket).unwrap();
            let mut process = Process(
                Command::new(env::current_exe().unwrap())
                    .stdin(Stdio::piped())
                    .current_dir(f.home())
                    .env("ARBOR_INSTANCE_CHILD", role)
                    .env("HOME", f.home())
                    .env("CFFIXED_USER_HOME", f.home())
                    .spawn()
                    .unwrap(),
            );
            process
                .0
                .stdin
                .take()
                .unwrap()
                .write_all(ticket.as_bytes())
                .unwrap();
            process
        };
        let started = Instant::now();
        let wait = || {
            assert!(
                started.elapsed() < Duration::from_secs(35),
                "Native processes timed out"
            );
            sleep(Duration::from_millis(25));
        };
        let mut owner = launch("owner");
        while !f.home().join("entered").is_file() {
            assert!(owner.0.try_wait().unwrap().is_none());
            wait()
        }
        fs::create_dir(f.home().join("target")).unwrap();
        let mut peer = launch("peer");
        let db = arbor_store::Database::open(&f.home().join("data")).unwrap();
        let repo = arbor_git::inspect(&f.root).unwrap();
        while !f.home().join("refused").is_file() {
            assert!(owner.0.try_wait().unwrap().is_none());
            assert!(peer.0.try_wait().unwrap().is_none());
            wait()
        }
        let during = db.timeline(&repo, true).unwrap();
        assert_eq!(during.len(), 1);
        assert_eq!(during[0].title, "Commit");
        assert!(during[0].unfinished && during[0].phase == "Running");
        let capture = f.home().join("target/activity-running.png");
        assert!(capture.is_file());
        if format == "sha256" {
            fs::copy(
                capture,
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("target/activity-running.png"),
            )
            .unwrap();
        }
        assert_eq!(f.git(&["rev-parse", "HEAD"]), start);
        assert!(
            f.git(&["branch", "--list", "blocked", "accepted"])
                .is_empty()
        );
        fs::write(f.home().join("release"), b"").unwrap();
        for process in [&mut owner, &mut peer] {
            loop {
                if let Some(status) = process.0.try_wait().unwrap() {
                    assert!(status.success(), "{status}");
                    break;
                }
                wait()
            }
        }
        if format == "sha256" {
            fs::copy(
                f.home().join("target/activity-finished.png"),
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("target/activity-finished.png"),
            )
            .unwrap();
        }
        assert_eq!(fs::read(f.home().join("entered")).unwrap(), b"invoked\n");
        assert_eq!(f.git(&["rev-parse", "HEAD^{tree}"]), expected);
        assert_eq!(f.git(&["rev-parse", "HEAD^"]), start);
        assert!(f.git(&["branch", "--list", "blocked"]).is_empty());
        assert_eq!(f.git(&["rev-parse", "accepted"]), start);
        let entries = db.timeline(&repo, true).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(
            entries
                .iter()
                .all(|e| !e.unfinished && e.phase == "Applied")
        );
        assert_eq!(entries[1].id, during[0].id);
        assert!(!entries[1].sibling && entries[0].sibling);
        assert_eq!(entries[0].title, "Create branch");
        println!(
            "{format} passed. Owner {} and peer {} verified two receipts and no replay.",
            owner.0.id(),
            peer.0.id()
        );
    }
}

#[cfg(not(all(target_os = "macos", feature = "ui-bench")))]
fn main() {
    eprintln!("Requires macOS and --features ui-bench");
    std::process::exit(2);
}
