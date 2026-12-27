use super::*;
use arbor_app::{
    Answer, GitRead, Query,
    operations::{Action, GitWrite, Journal, Plan},
};
use arbor_fixtures::Fixture;
use arbor_store::Database;
use std::{cell::Cell, fs, process::Command as Process};

tokio::task_local! {
    static EXIT_AFTER: Cell<usize>;
}

// End just this child process inside the real write future. Dropping the
// runner first would kill Git instead of letting it see EOF on its pipe.
pub(super) fn after_write() {
    let _ = EXIT_AFTER.try_with(|remaining| {
        if remaining.get() == 1 {
            std::process::exit(86);
        }
        remaining.set(remaining.get() - 1);
    });
}

fn setup(format: &str) -> Fixture {
    let f = Fixture::new(format);
    for name in ["first", "report", "report.old", "delete"] {
        f.write(name, "initial\n");
    }
    f.git(&["add", "-A"]);
    f.git(&["commit", "-m", "base"]);
    f.write("report", "independent staging\n");
    f.git(&["add", "report"]);
    f.write("report", "independent disk\n");
    f.write("first", "first update\n");
    f.write("report.old", "second update\n");
    f
}

fn submit(mut git: Process, input: &[u8]) -> bool {
    let mut child = git
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap().status.success()
}

#[test]
fn every_intermediate_index_frame_rejects_eof_and_preserves_unrelated_staging() {
    for format in ["sha1", "sha256"] {
        for size in [ATOMIC, ATOMIC + 1] {
            let f = setup(format);
            let blob = |path| {
                String::from_utf8(f.git(&["hash-object", "-w", path]))
                    .unwrap()
                    .trim()
                    .to_owned()
            };
            let first = blob("first");
            let next = blob("report.old");
            let header = format!("100644 {first}\t");
            let mut raw = header.as_bytes().to_vec();
            let mut path = format!("{0}/{0}/-\t\n\\\"[]", "d".repeat(145)).into_bytes();
            path.push(0xff);
            path.resize(size - header.len() - 1, b'x');
            raw.extend(&path);
            raw.push(0);
            assert_eq!(raw.len(), size);
            raw.extend_from_slice(format!("100644 {first}\tfirst\0").as_bytes());
            raw.extend_from_slice(format!("0 {}\tdelete\0", "0".repeat(first.len())).as_bytes());
            raw.extend_from_slice(format!("100644 {next}\treport.old\0").as_bytes());

            // Independent full NUL-delimited update is the oracle, even for
            // long paths that require quoting on the live pipe.
            let index = f.root.join(".git/index");
            let baseline = fs::read(&index).unwrap();
            let alternate = f.home().join("alternate");
            fs::copy(&index, &alternate).unwrap();
            let mut reference = f.command();
            reference.env("GIT_INDEX_FILE", &alternate).args([
                "update-index",
                "-z",
                "--index-info",
            ]);
            assert!(submit(reference, &raw));
            let expected = f
                .command()
                .env("GIT_INDEX_FILE", &alternate)
                .args(["ls-files", "--stage", "-v", "-z"])
                .output()
                .unwrap();
            assert!(expected.status.success());
            assert!(expected.stdout.windows(path.len()).any(|w| w == path));
            let records = Records::new(&raw).unwrap();
            assert_eq!(records.args().contains(&"-z"), size == ATOMIC);
            let mut sent = vec![records.bytes[0]];
            for frame in records.frames() {
                assert!((1..=ATOMIC).contains(&frame.len()));
                let mut cmd = f.command();
                cmd.args(records.args());
                assert!(
                    !submit(cmd, &sent),
                    "Git accepted EOF at {} for {format}, size {size}",
                    sent.len()
                );
                assert_eq!(fs::read(&index).unwrap(), baseline);
                assert!(!index.with_extension("lock").exists());
                sent.extend_from_slice(frame);
            }
            let mut git = f.command();
            git.args(records.args());
            assert!(submit(git, &sent));
            assert_eq!(f.git(&["ls-files", "--stage", "-v", "-z"]), expected.stdout);
            assert_eq!(f.git(&["show", ":report"]), b"independent staging\n");
            assert_eq!(
                fs::read(f.root.join("report")).unwrap(),
                b"independent disk\n"
            );
        }
    }
}

#[tokio::test]
async fn process_exit_during_index_input_is_reconciled_without_replay() {
    const HOME: &str = "ARBOR_INDEX_EXIT_FIXTURE";
    const POS: &str = "ARBOR_INDEX_EXIT_FRAME";
    const MARKER: &[u8] = b"isolated interrupted staging";
    if let Some(home) = std::env::var_os(HOME) {
        let home = PathBuf::from(home);
        assert_eq!(fs::read(home.join("marker")).unwrap(), MARKER);
        let after = std::env::var(POS).unwrap().parse::<usize>().unwrap();
        let repo = Arc::new(crate::inspect(&home.join("atlas")).unwrap());
        let db = Arc::new(Database::open(&home.join("store")).unwrap());
        let git = Runner::isolated(&home).unwrap();
        let token = Cancellation::default();
        let s = Arc::new(git.snapshot(repo, &token).await.unwrap());
        let changes = s
            .status
            .changes
            .iter()
            .filter(|c| c.side == arbor_domain::Side::Unstaged && c.path.bytes() != b"report")
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(changes.len(), 3);
        let Answer::Batch(s, patches) = GitRead::read(&git, Query::Batch(s, changes), token)
            .await
            .unwrap()
        else {
            panic!()
        };
        let write = git.execute(Plan::new(s, Action::Batch(patches)), db);
        let result = EXIT_AFTER.scope(Cell::new(after), write).await;
        panic!("Git never reached the requested boundary: {result:?}");
    }
    for format in ["sha1", "sha256"] {
        for (long, after) in [(false, 1), (false, 2), (false, 3), (true, 4)] {
            let f = setup(format);
            let path = if long {
                format!("{0}/{0}/{0}/last", "d".repeat(170))
            } else {
                "last".to_owned()
            };
            f.write(&path, "last update\n");
            fs::write(f.home().join("marker"), MARKER).unwrap();
            let parent = f.git(&["rev-parse", "HEAD"]);
            let before = f.git(&["ls-files", "-v", "--stage", "-z"]);
            let child=Process::new(std::env::current_exe().unwrap())
                .args(["--exact","runner::index_input::tests::process_exit_during_index_input_is_reconciled_without_replay","--nocapture"])
                .env(HOME,f.home()).env(POS,after.to_string()).output().unwrap();
            assert_eq!(
                child.status.code(),
                Some(86),
                "{}",
                String::from_utf8_lossy(&child.stderr)
            );
            let repo = crate::inspect(&f.root).unwrap();
            let db = Database::open(&f.home().join("store")).unwrap();
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let rows = db.activity(&repo).unwrap();
                    assert_eq!(rows.len(), 1);
                    if rows[0].phase == "Interrupted" {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert!(!f.root.join(".git/index.lock").exists());
            let saved = f.git(&["ls-files", "-v", "--stage", "-z"]);
            if !long && after == 3 {
                for name in ["first", "report.old", "last"] {
                    assert_eq!(
                        f.git(&["show", &format!(":{name}")]),
                        fs::read(f.root.join(name)).unwrap()
                    );
                }
            } else {
                assert_eq!(saved, before);
            }
            assert_eq!(f.git(&["show", ":report"]), b"independent staging\n");
            assert_eq!(f.git(&["rev-parse", "HEAD"]), parent);
            drop(db);
            let reopened = Database::open(&f.home().join("store")).unwrap();
            assert_eq!(reopened.activity(&repo).unwrap()[0].phase, "Interrupted");
            assert_eq!(f.git(&["ls-files", "-v", "--stage", "-z"]), saved);
        }
    }
}
