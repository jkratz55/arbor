#![cfg(unix)]
use arbor_app::Cancellation;
use arbor_domain::{Checkout, Oid, history::Commit};
use arbor_fixtures::Fixture;
use arbor_git::{Runner, inspect};
use std::{fs, io::Write, process::Stdio};

struct Sample {
    f: Fixture,
    repo: Checkout,
    git: Runner,
}

impl Sample {
    fn new(format: &str) -> Self {
        let f = Fixture::new(format);
        let mut child = f
            .command()
            .args(["fast-import", "--quiet"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stream = child.stdin.take().unwrap();
        // Two tips with tied, non-monotonic dates, then merges from side to main.
        let mut other = 0;
        for i in 1..=460 {
            let side = i % 5 == 0;
            let branch = if side { "side" } else { "main" };
            let subject = format!("Change {i}");
            writeln!(stream,"commit refs/heads/{branch}\nmark :{i}\ncommitter Ada <ada@example.invalid> {} +0000\ndata {}\n{subject}",1_600_000_000+i%7,subject.len()).unwrap();
            if side {
                if other == 0 {
                    writeln!(stream, "from :1").unwrap();
                }
                other = i;
            } else if i % 31 == 0 && other != 0 {
                writeln!(stream, "merge :{other}").unwrap();
            }
            writeln!(stream).unwrap();
        }
        writeln!(stream, "done").unwrap();
        drop(stream);
        assert!(child.wait().unwrap().success());
        f.git(&["pack-refs", "--all"]);
        let repo = inspect(&f.root).unwrap();
        let shim = f.git_script(
            r#"
for arg; do
    case "$arg" in
        --topo-order) printf T >> "$HOME/walks" ;;
        --no-walk=unsorted)
          printf R >> "$HOME/walks"
          if test -f "$HOME/pause"; then
            /usr/bin/git "$@" > "$HOME/data" || exit 1
            touch "$HOME/ready"
            while test -f "$HOME/pause"; do sleep 0.03; done
            exec cat "$HOME/data"
          fi
          if test -f "$HOME/fail"; then exit 1; fi
          if test -f "$HOME/reorder"; then
            sort | /usr/bin/git "$@"
            exit $?
          fi
          ;;
    esac
done
exec /usr/bin/git "$@"
"#,
        );
        let git = Runner::new(shim, f.home().to_owned()).unwrap();
        Self { f, repo, git }
    }
    fn id(&self, rev: &str) -> Oid {
        Oid::parse(self.f.git(&["rev-parse", rev]).trim_ascii()).unwrap()
    }
    fn walks(&self, expected: &str) {
        let log = self.f.home().join("walks");
        assert_eq!(fs::read_to_string(&log).unwrap(), expected);
        fs::write(log, "").unwrap();
    }
    async fn page(&self, tips: &[Oid], skip: usize) -> Vec<Commit> {
        let result = self
            .git
            .clone()
            .search_page(&self.repo, tips, skip, "", &Cancellation::default())
            .await
            .unwrap();
        let offset = format!("--skip={skip}");
        let mut args = vec![
            "rev-list",
            "--topo-order",
            "--parents",
            "--max-count=200",
            &offset,
        ];
        args.extend(tips.iter().map(Oid::full));
        let expected = self.f.git(&args);
        let mut actual = Vec::<u8>::new();
        for commit in &result.commits {
            write!(actual, "{}", commit.id.full()).unwrap();
            for parent in &commit.parents {
                write!(actual, " {}", parent.full()).unwrap();
            }
            writeln!(actual).unwrap();
        }
        assert_eq!(
            String::from_utf8(actual).unwrap(),
            String::from_utf8(expected).unwrap()
        );
        assert_eq!(result.next, skip + result.commits.len());
        assert_eq!(result.finished, result.commits.len() < 200);
        result.commits
    }
}

#[tokio::test]
async fn history_order_matches_git_across_pages_scopes_and_concurrent_reads() {
    for format in ["sha1", "sha256"] {
        let s = Sample::new(format);
        let tips = [s.id("main"), s.id("side"), s.id("main")];
        let first = s.page(&tips, 0).await;
        let second = s.page(&tips, 200).await;
        let (a, b) = tokio::join!(s.page(&tips, 0), s.page(&tips, 200));
        assert_eq!(a, first);
        assert_eq!(b, second);
        s.walks("TTRR");
        s.page(&tips, 400).await;
        s.page(&tips, 400).await;
        s.page(&[tips[1].clone(), tips[0].clone(), tips[0].clone()], 0)
            .await;
        s.page(&[s.id("main~1"), s.id("side"), s.id("main~1")], 0)
            .await;
        s.git
            .search_page(&s.repo, &tips, 0, "author:Ada", &Cancellation::default())
            .await
            .unwrap();
        s.walks("TTTTT");
        let token = Cancellation::default();
        token.cancel();
        assert!(s.git.history(&s.repo, &tips, 0, &token).await.is_err());
        s.walks("");
    }
}

#[tokio::test]
async fn history_order_rejects_failed_and_reordered_reads_and_retries_the_same_cursor() {
    let s = Sample::new("sha256");
    let tips = [s.id("main"), s.id("side")];
    for fault in ["fail", "reorder"] {
        let first = s.page(&tips, 200).await;
        let file = s.f.home().join(fault);
        fs::write(&file, "").unwrap();
        assert_eq!(s.page(&tips, 200).await, first);
        fs::remove_file(file).unwrap();
        s.walks("TRT");
    }
}

#[tokio::test]
async fn history_order_bypasses_changed_shallow_grafts_and_packed_replacements() {
    for format in ["sha1", "sha256"] {
        let s = Sample::new(format);
        let tips = [s.id("main")];
        let first = s.page(&tips, 0).await;
        assert_eq!(s.page(&tips, 0).await, first);
        s.walks("TR");
        let dir = &s.repo.common.canonical;
        let shallow = dir.join("shallow");
        fs::write(&shallow, format!("{}\n", tips[0].full())).unwrap();
        let boundary = s.page(&tips, 0).await;
        assert!(boundary.len() == 1 && boundary[0].shallow);
        fs::remove_file(shallow).unwrap();
        let grafts = dir.join("info/grafts");
        fs::write(&grafts, format!("{}\n", tips[0].full())).unwrap();
        assert_eq!(s.page(&tips, 0).await.len(), 1);
        fs::remove_file(grafts).unwrap();
        s.walks("TT");
        s.f.git(&["replace", "main", "main~5"]);
        assert_ne!(s.page(&tips, 0).await, first);
        s.f.git(&["pack-refs", "--all"]);
        let loose = dir.join("refs/replace");
        if loose.exists() {
            fs::remove_dir(loose).unwrap();
        }
        for _ in 0..2 {
            let replaced = s.page(&tips, 0).await;
            assert_eq!(replaced.len(), 200);
            assert_ne!(replaced, first);
        }
        s.walks("TTT");
    }
}

#[tokio::test]
async fn history_order_evicts_old_pages_and_invalidates_on_object_turnover() {
    let s = Sample::new("sha1");
    let tips = [s.id("main")];
    for skip in 0..32 {
        s.page(&tips, skip).await;
    }
    s.walks(&"T".repeat(32));
    for skip in [0, 32, 0, 1] {
        s.page(&tips, skip).await;
    }
    s.walks("RTRT");
    s.f.git(&[
        "-c",
        "maintenance.auto=false",
        "commit",
        "--allow-empty",
        "-m",
        "New tip",
    ]);
    s.page(&tips, 0).await;
    s.page(&tips, 0).await;
    s.walks("TR");
    s.f.git(&["commit-graph", "write", "--reachable"]);
    for _ in 0..2 {
        s.page(&tips, 0).await;
    }
    s.walks("TT");
}

#[tokio::test]
async fn history_order_checks_for_cancel_and_replacement_after_git_returns() {
    use tokio::time::{Duration, sleep, timeout};
    for cancel in [true, false] {
        let s = Sample::new("sha1");
        let tips = [s.id("main")];
        let before = s.page(&tips, 0).await;
        let token = Cancellation::default();
        let pause = s.f.home().join("pause");
        fs::write(&pause, "").unwrap();
        let pending = s.git.history(&s.repo, &tips, 0, &token);
        let race = async {
            while !s.f.home().join("ready").exists() {
                sleep(Duration::from_millis(10)).await;
            }
            if cancel {
                token.cancel();
            } else {
                s.f.git(&["replace", "main", "main~5"]);
                fs::remove_file(&pause).unwrap();
            }
        };
        let (result, ()) = timeout(Duration::from_secs(10), async {
            tokio::join!(pending, race)
        })
        .await
        .unwrap();
        if cancel {
            assert!(result.is_err());
            s.walks("TR");
        } else {
            let after = result.unwrap();
            assert_ne!(after, before);
            s.walks("TRT");
            assert_eq!(s.page(&tips, 0).await, after);
        }
    }
}
