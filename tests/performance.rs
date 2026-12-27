#![cfg(unix)]
//! Reproducible offline reader measurements. Run explicitly with --release --ignored --nocapture.
use arbor_app::Cancellation;
use arbor_domain::{Side, patch::Comparison};
use arbor_fixtures::scale::sample;
use arbor_git::{Runner, inspect};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

fn report(label: &str, mut values: Vec<Duration>) {
    values.sort();
    let n = values.len();
    println!(
        "{label} n={n} median={:.1}ms p95={:.1}ms",
        values[n / 2].as_secs_f64() * 1000.,
        values[(95 * n).div_ceil(100) - 1].as_secs_f64() * 1000.
    );
}
#[tokio::test]
#[ignore = "generates 50k or 250k commits using Git fast-import"]
async fn scaled_reader() {
    let stress = std::env::var_os("ARBOR_STRESS").is_some();
    let f = sample(stress);
    let repo = Arc::new(inspect(&f.root).unwrap());
    let git = Runner::isolated(f.home()).unwrap();
    let c = Cancellation::default();
    let snapshot = git.snapshot(repo.clone(), &c).await.unwrap();
    assert_eq!(snapshot.status.paths(), if stress { 20100 } else { 100 });
    assert_eq!(snapshot.refs.len(), if stress { 2000 } else { 200 });
    let original = f.git(&["ls-files", "-v", "--stage", "-z"]);
    assert_eq!(snapshot.index, *blake3::hash(&original).as_bytes());
    drop(original);
    if stress {
        let preview = c.tracked().expect("Tracked inventory before full status");
        assert_eq!((preview.paths, preview.omitted), (100, 0));
        assert_eq!(&snapshot.status.changes[..100], preview.changes);
        assert!(
            snapshot.status.changes[100..]
                .iter()
                .all(|c| c.code == b'?')
        );
    } else {
        assert!(c.tracked().is_none());
    }
    let tips = snapshot
        .refs
        .iter()
        .map(|r| r.tip.clone())
        .collect::<Vec<_>>();
    let patch = async |i: usize| {
        git.patch(
            &repo,
            Comparison::Change(snapshot.status.changes[i].clone()),
            &c,
        )
        .await
        .unwrap()
    };
    assert_eq!(snapshot.status.changes[0].side, Side::Unstaged);
    assert!(patch(1).await.limitation.is_some());
    let older = if stress {
        "Change 247500"
    } else {
        "Change 47500"
    };
    let query = format!("author:Jamie \"{older}\" path:progress");
    let page = git.search_page(&repo, &tips, 0, &query, &c).await.unwrap();
    assert!(page.commits.is_empty() && !page.finished && page.next == 2000);
    let next = git
        .search_page(&repo, &tips, page.next, &query, &c)
        .await
        .unwrap();
    assert_eq!(next.commits.len(), 1);
    assert_eq!(next.commits[0].subject, older);
    if std::env::var_os("ARBOR_PROFILE_HISTORY").is_some() {
        profile_history(&f, &tips);
    }
    let t = Instant::now();
    let first = git.history(&repo, &tips, 0, &c).await.unwrap();
    report("First history 200", vec![t.elapsed()]);
    assert_eq!(first.len(), 200);
    let mut status = vec![];
    let mut history = vec![];
    let mut detail = vec![];
    let mut cli = vec![];
    for _ in 0..if stress { 5 } else { 30 } {
        let t = Instant::now();
        f.git(&[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--show-stash",
            "--untracked-files=all",
            "--ignore-submodules=dirty",
        ]);
        cli.push(t.elapsed());
        let t = Instant::now();
        git.snapshot(repo.clone(), &c).await.unwrap();
        status.push(t.elapsed());
        let t = Instant::now();
        assert_eq!(git.history(&repo, &tips, 0, &c).await.unwrap(), first);
        history.push(t.elapsed());
        let t = Instant::now();
        assert!(patch(0).await.added == 1024);
        detail.push(t.elapsed());
    }
    report("Git CLI status", cli);
    report("Arbor snapshot", status);
    report("Repeat history 200", history);
    report("100 KiB diff", detail)
}

/// Isolate the cost of topological ordering from reading metadata and
/// abbreviations. All Git comparisons use the same ordered tips.
fn profile_history(f: &arbor_fixtures::Fixture, tips: &[arbor_domain::Oid]) {
    use std::{io::Write, process::Stdio};
    let revs = tips
        .iter()
        .map(|v| format!("{}\n", v.full()))
        .collect::<String>();
    let read = |input: &str, walk: bool, format: bool| {
        let mut command = f.command();
        command.args([
            "rev-list",
            "--parents",
            "--encoding=UTF-8",
            "--abbrev=9",
            "--stdin",
        ]);
        if walk {
            command.args(["--topo-order", "--max-count=200"]);
        } else {
            command.arg("--no-walk=unsorted");
        }
        if format {
            command.arg("--format=%h%x00%an%x00%at%x00%s%x00%cs%x00%ae%x00%e%x00%aI%x00%cI%x00");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        out.stdout
    };
    let mut graph = vec![];
    let mut full = vec![];
    let mut known = vec![];
    for _ in 0..5 {
        let start = Instant::now();
        let header = read(&revs, true, false);
        graph.push(start.elapsed());
        let ordered = std::str::from_utf8(&header)
            .unwrap()
            .lines()
            .map(|line| format!("{}\n", line.split_whitespace().next().unwrap()))
            .collect::<String>();
        assert_eq!(ordered.lines().count(), 200);
        let start = Instant::now();
        let original = read(&revs, true, true);
        full.push(start.elapsed());
        let start = Instant::now();
        let refreshed = read(&ordered, false, true);
        known.push(start.elapsed());
        assert!(
            original == refreshed,
            "Git page mismatch at {:?}",
            original.iter().zip(&refreshed).position(|(a, b)| a != b)
        );
    }
    report("Git CLI order and parents", graph);
    report("Git CLI order, parents and metadata", full);
    report("Git CLI known order with parents and metadata", known);
}
