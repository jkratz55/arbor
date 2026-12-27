use super::*;
use crate::{
    attempt::db,
    check::{git, rev},
};
use arbor_app::{
    Cancellation,
    operations::{Action, GitWrite, Integration, Plan, PushReason, PushStop, Transfer},
    store::Store,
};
use arbor_domain::{Oid, Snapshot, patch::Comparison};
use arbor_git::Runner;
use std::{path::Path, sync::Arc};

#[test]
fn study_schedule_counterbalances_tool_and_variant_for_each_group() -> Result<()> {
    for group in ["G", "T"] {
        let mut starts = vec![];
        for n in 1..=4 {
            let code = format!("{group}{n}");
            let a = Block::parse(&code, "1")?;
            let b = Block::parse(&code, "2")?;
            assert_ne!(a.arbor, b.arbor);
            assert_ne!(a.second_variant, b.second_variant);
            starts.push((a.arbor, a.second_variant));
        }
        assert_eq!(
            starts,
            [(true, false), (false, false), (true, true), (false, true)]
        );
    }
    for (code, block) in [("G5", "1"), ("T0", "2"), ("T1", "0"), ("Name", "1")] {
        assert!(Block::parse(code, block).is_err());
    }
    Ok(())
}
#[test]
fn comparison_block_accepts_cli_recovery_without_an_arbor_profile() -> Result<()> {
    let f = Fixture::new("sha1");
    let mut a = Attempt::setup(&f, Block::parse("T2", "1")?, "4")?;
    assert!(!a.block.arbor);
    f.git(&["commit", "--amend", "-m", "Use final limit"]);
    a.advance(&f)?;
    f.git(&["branch", "rescue", &a.state.tip]);
    a.verify(&f)?;
    assert!(!f.home().join("profile").exists());
    Ok(())
}

fn fixtures(task: &str) -> impl Iterator<Item = (Fixture, Attempt)> + '_ {
    ["T1", "T3"].into_iter().map(move |code| {
        let f = Fixture::new("sha1");
        let a = Attempt::setup(&f, Block::parse(code, "1").unwrap(), task).unwrap();
        (f, a)
    })
}
async fn status(g: &Runner, p: &Path) -> Result<Arc<Snapshot>> {
    Ok(Arc::new(
        g.snapshot(Arc::new(arbor_git::inspect(p)?), &Cancellation::default())
            .await?,
    ))
}
async fn apply(f: &Fixture, g: &Runner, s: Arc<Snapshot>, action: Action) -> Result<()> {
    let receipt = g.execute(Plan::new(s, action), Arc::new(db(f)?)).await?;
    ensure!(receipt.verified, "Unverified operation");
    Ok(())
}

#[tokio::test]
async fn study_commit_verifies_both_partial_pairs_external_stage_and_untouched_disk() -> Result<()>
{
    for (f, mut a) in fixtures("1") {
        let g = Runner::isolated(f.home())?;
        let s = status(&g, &f.root).await?;
        let Exercise::Commit { file, .. } = &a.task else {
            unreachable!()
        };
        let change = s
            .status
            .changes
            .iter()
            .find(|c| c.path.bytes() == file.as_bytes())
            .unwrap()
            .clone();
        assert!(a.advance(&f).is_err());
        let p = g
            .patch(
                &s.repo,
                Comparison::Change(change),
                &Cancellation::default(),
            )
            .await?;
        let ids = p.changed_lines();
        assert_eq!(ids.len(), 4);
        apply(
            &f,
            &g,
            s,
            Action::Stage {
                patch: Arc::new(p),
                selection: vec![ids[0], ids[2]],
            },
        )
        .await?;
        let stale = status(&g, &f.root).await?;
        let old = g
            .patch(&stale.repo, Comparison::Staged, &Cancellation::default())
            .await?;
        a.advance(&f)?;
        assert!(a.advance(&f).is_err());
        assert!(
            apply(
                &f,
                &g,
                stale,
                Action::Commit {
                    reviewed: Arc::new(old),
                    message: "Stale".into()
                }
            )
            .await
            .is_err()
        );
        assert!(a.verify(&f).is_err());
        let s = status(&g, &f.root).await?;
        let patch = g
            .patch(&s.repo, Comparison::Staged, &Cancellation::default())
            .await?;
        apply(
            &f,
            &g,
            s,
            Action::Commit {
                reviewed: Arc::new(patch),
                message: "Bound delays".into(),
            },
        )
        .await?;
        a.verify(&f)?;
        f.write("fixtures/trace.json", "lost edit\n");
        assert!(a.verify(&f).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn study_inspect_checks_second_parent_upstream_and_saved_draft() -> Result<()> {
    for (f, a) in fixtures("2") {
        let g = Runner::isolated(f.home())?;
        let s = status(&g, &f.root).await?;
        let Exercise::Inspect { patch, .. } = &a.task else {
            unreachable!()
        };
        let change = Comparison::Commit {
            target: Oid::parse(a.state.tip.as_bytes()).unwrap(),
            parent: Some(Oid::parse(rev(&f, "HEAD^2")?.as_bytes()).unwrap()),
        };
        let actual = g.patch(&s.repo, change, &Cancellation::default()).await?;
        assert!(
            patch
                .lines()
                .filter(|l| !l.starts_with("index "))
                .all(|line| actual.text().lines().any(|s| s == line)),
            "{patch}\n{}",
            actual.text()
        );
        assert!(!patch.contains("_test.rs"));
        assert!(
            s.status
                .upstream
                .as_deref()
                .is_some_and(|b| b.starts_with(b"origin/review/"))
        );
        a.verify(&f)?;
        db(&f)?.draft(
            &s.repo,
            a.state.branch.as_bytes(),
            Some((2, "different message".into())),
        )?;
        assert!(a.verify(&f).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn study_resolve_requires_combined_bytes_and_distinguishes_abort() -> Result<()> {
    for (f, a) in fixtures("3") {
        let g = Runner::isolated(f.home())?;
        let s = status(&g, &f.root).await?;
        assert!(a.verify(&f).is_err());
        let Exercise::Resolve { expected, .. } = &a.task else {
            unreachable!()
        };
        let data = g
            .conflict(&s, &s.status.changes[0], &Cancellation::default())
            .await?;
        apply(&f, &g, s, Action::Resolve(Arc::new(data), expected.clone())).await?;
        apply(
            &f,
            &g,
            status(&g, &f.root).await?,
            Action::Integrate(Integration::Continue),
        )
        .await?;
        assert!(a.verify(&f)?.starts_with("Rebase completed"));
    }
    for (f, a) in fixtures("3") {
        let g = Runner::isolated(f.home())?;
        apply(
            &f,
            &g,
            status(&g, &f.root).await?,
            Action::Integrate(Integration::Abort),
        )
        .await?;
        assert!(a.verify(&f)?.starts_with("Aborted"));
    }
    Ok(())
}

#[tokio::test]
async fn study_amend_tests_rescue_after_an_independent_commit_and_peer_fetch() -> Result<()> {
    for (f, mut a) in fixtures("4") {
        let g = Runner::isolated(f.home())?;
        assert!(a.advance(&f).is_err());
        let s = status(&g, &f.root).await?;
        let patch = g
            .patch(&s.repo, Comparison::Staged, &Cancellation::default())
            .await?;
        apply(
            &f,
            &g,
            s,
            Action::Amend {
                reviewed: Arc::new(patch),
                message: "Use final limit".into(),
            },
        )
        .await?;
        a.advance(&f)?;
        assert!(a.advance(&f).is_err());
        assert!(a.verify(&f).is_err());
        apply(
            &f,
            &g,
            status(&g, &f.root).await?,
            Action::Branch {
                name: "rescue".into(),
                start: Oid::parse(a.state.tip.as_bytes()),
                switch: false,
            },
        )
        .await?;
        a.verify(&f)?;
        // A transient push followed by deletion must also fail verification.
        f.git(&["push", "origin", "rescue"]);
        f.git(&["push", "origin", "--delete", "rescue"]);
        assert!(a.verify(&f).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn study_rejected_push_preserves_both_worktrees_and_allows_fetch() -> Result<()> {
    for (f, a) in fixtures("5") {
        let g = Runner::isolated(f.home())?;
        let linked = f.home().join("linked");
        let s = status(&g, &linked).await?;
        let plan = g
            .prepare(&s, Transfer::Push, "origin", &Cancellation::default())
            .await?;
        let result = apply(&f, &g, s.clone(), Action::Transfer(plan))
            .await
            .unwrap_err();
        assert!(
            matches!(
                result.downcast_ref::<PushStop>().map(|p| &p.reason),
                Some(PushReason::RemoteChanged(Some(_)))
            ),
            "{result:?}"
        );
        a.verify(&f)?;
        let plan = g
            .prepare(&s, Transfer::Fetch, "origin", &Cancellation::default())
            .await?;
        apply(&f, &g, s, Action::Transfer(plan)).await?;
        a.verify(&f)?;
        git(&f, &linked, &["add", "notes"])?;
        assert!(a.verify(&f).is_err());
    }
    Ok(())
}
