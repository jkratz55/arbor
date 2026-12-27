#![cfg(unix)]
//! Opt-in large index exercise. Git writes real index entries and trees,
//! with one shared blob and no need to materialize the long files on disk.
use arbor_app::{
    Cancellation,
    operations::{Action, GitWrite, Journal, Plan},
};
use arbor_domain::{Side, patch::Comparison};
use arbor_fixtures::Fixture;
use arbor_git::{Runner, inspect};
use arbor_store::Database;
use std::{
    fs,
    io::{BufWriter, Write},
    process::Stdio,
    sync::Arc,
    time::Instant,
};

const ENTRIES: usize = 160_000;
fn large_checkout(format: &str) -> Fixture {
    let f = Fixture::new(format);
    f.write("work", "base\n");
    f.git(&["add", "work"]);
    let oid = String::from_utf8(f.git(&["rev-parse", ":work"])).unwrap();
    let prefix = format!("long/{0}/{0}/{0}/{0}/", "r".repeat(195));
    for mode in [true, false] {
        let args: &[&str] = if mode {
            &["update-index", "--index-version=2", "-z", "--index-info"]
        } else {
            &["update-index", "--assume-unchanged", "-z", "--stdin"]
        };
        let mut child = f
            .command()
            .args(args)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = BufWriter::with_capacity(128 * 1024, child.stdin.take().unwrap());
        for i in 0..ENTRIES {
            if mode {
                write!(input, "100644 {}\t", oid.trim()).unwrap();
            }
            write!(input, "{prefix}{i:06}.txt\0").unwrap();
        }
        input.flush().unwrap();
        drop(input);
        assert!(child.wait().unwrap().success());
    }
    f.git(&["commit", "-qm", "Long paths"]);
    f.write("work", "staged\n");
    f.git(&["add", "work"]);
    f.write("work", "disk\n");
    f
}

#[tokio::test]
#[ignore = "generates a real index larger than 128 MiB"]
async fn large_index_round_trip() {
    let format = std::env::var("ARBOR_INDEX_FORMAT").unwrap_or_else(|_| "sha1".into());
    assert!(matches!(format.as_str(), "sha1" | "sha256"));
    let f = large_checkout(&format);
    let index = f.root.join(".git/index");
    let len = fs::metadata(&index).unwrap().len();
    eprintln!("{format} entries {} index bytes {len}", ENTRIES + 1);
    assert!(len > 128 * 1024 * 1024);
    let base = f.git(&["rev-parse", "HEAD"]);
    let unchanged = f.git(&["rev-parse", "HEAD:long"]);
    let expected = f.git(&["write-tree"]);
    let git = Runner::isolated(f.home()).unwrap();
    let repo = Arc::new(inspect(&f.root).unwrap());
    let db = Arc::new(Database::open(&f.home().join("support")).unwrap());
    let read = Cancellation::default();
    let start = Instant::now();
    let state = Arc::new(git.snapshot(repo.clone(), &read).await.unwrap());
    eprintln!("snapshot {:?}", start.elapsed());
    assert_eq!(state.status.changes.len(), 2);
    let commit = || Action::CommitIndex {
        message: "Keep the staged version".into(),
    };
    // Stop a genuine write during preparation. Even a failure after the
    // first snapshot must not silently proceed to a commit or a lock.
    let attempt = Plan::new(state.clone(), commit());
    let stop = attempt.cancel.clone();
    let start = Instant::now();
    let monitor = async {
        loop {
            if let Some(p) = stop.progress()
                && p.phase == "Copying the index"
                && p.percent.is_some_and(|n| (1..100).contains(&n))
            {
                let when = Instant::now();
                stop.cancel();
                return (when, p.percent.unwrap());
            }
            assert!(start.elapsed().as_secs() < 30, "No live copy progress");
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    };
    let (result, (when, percent)) = tokio::join!(git.execute(attempt, db.clone()), monitor);
    eprintln!("cancel {percent}% to return {:?}", when.elapsed());
    assert!(result.is_err());
    assert_eq!(db.activity(&repo).unwrap()[0].phase, "Canceled");
    assert_eq!(base, f.git(&["rev-parse", "HEAD"]));
    assert_eq!(expected, f.git(&["write-tree"]));
    assert!(!index.with_extension("lock").exists());
    assert_eq!(fs::read(f.root.join("work")).unwrap(), b"disk\n");

    let start = Instant::now();
    let receipt = git
        .execute(Plan::new(state, commit()), db.clone())
        .await
        .unwrap();
    eprintln!("commit {:?}", start.elapsed());
    assert!(receipt.verified && receipt.committed.is_some());
    assert_eq!(expected, f.git(&["rev-parse", "HEAD^{tree}"]));
    assert_eq!(fs::read(f.root.join("work")).unwrap(), b"disk\n");
    for side in [Side::Unstaged, Side::Staged] {
        let state = Arc::new(git.snapshot(repo.clone(), &read).await.unwrap());
        let row = state
            .status
            .changes
            .iter()
            .find(|c| c.side == side && c.path.bytes() == b"work")
            .unwrap()
            .clone();
        let patch = Arc::new(
            git.patch(&repo, Comparison::Change(row), &read)
                .await
                .unwrap(),
        );
        let start = Instant::now();
        let receipt = git
            .execute(
                Plan::new(
                    state,
                    Action::Stage {
                        patch,
                        selection: vec![],
                    },
                ),
                db.clone(),
            )
            .await;
        let verb = if side == Side::Unstaged {
            "stage"
        } else {
            "unstage"
        };
        eprintln!("{verb} {:?}", start.elapsed());
        assert!(receipt.unwrap().verified);
        let wanted: &[u8] = if side == Side::Unstaged {
            b"disk\n"
        } else {
            b"staged\n"
        };
        assert_eq!(f.git(&["show", ":work"]), wanted);
        assert_eq!(fs::read(f.root.join("work")).unwrap(), b"disk\n");
        let tree = String::from_utf8(f.git(&["write-tree"])).unwrap();
        assert_eq!(
            unchanged,
            f.git(&["rev-parse", &format!("{}:long", tree.trim())])
        );
        assert!(!index.with_extension("lock").exists());
    }
    assert_eq!(base, f.git(&["rev-parse", "HEAD^"]));
    assert_eq!(expected, f.git(&["write-tree"]));
    assert_eq!(db.activity(&repo).unwrap().len(), 4);
}
