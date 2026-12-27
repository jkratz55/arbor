//! Rebase can overwrite ignored files when resetting to the original
//! branch or replaying *any* remaining pick, even after a long pause.
use super::*;
use arbor_app::operations::Integration;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Destinations(BTreeSet<RepoPath>);

impl Destinations {
    pub(super) fn check(&self, plan: &Plan) -> Result<()> {
        check_destinations(
            &plan.expected.repo,
            plan.action.title(),
            &plan.cancel,
            &self.0,
        )
    }
}

impl Transaction<'_> {
    pub(super) async fn paused_destinations(
        &self,
        step: &Integration,
        head: &Oid,
    ) -> Result<Destinations> {
        let s = &self.plan.expected;
        let stop = s
            .rebase_stop
            .as_ref()
            .context("Missing rebase information.")?;
        let dir = &s.repo.git_dir.canonical;
        ensure!(
            !dir.join("rebase-merge/autostash").try_exists()?
                && !dir.join("rebase-apply/autostash").try_exists()?,
            "Git also plans to restore an automatic stash. Protect local work and finish this rebase in Git."
        );
        let mut targets = Vec::new();
        if *step == Integration::Abort {
            targets.push(stop.original.as_ref().context("Cannot verify the original rebase tip. Inspect the checkout in Git before aborting.")?);
        } else {
            if *step == Integration::Skip {
                targets.push(head);
            }
            for (verb, id) in &stop.remaining {
                if verb == "pick" {
                    targets.push(id.as_ref().context("Cannot verify the next rebase step.")?);
                }
            }
        }
        self.rebase_destinations(targets).await
    }

    pub(super) async fn rebase_destinations(&self, targets: Vec<&Oid>) -> Result<Destinations> {
        let s = &self.plan.expected;
        ensure!(
            s.features.assumed.is_none(),
            "{}",
            arbor_domain::Features::ASSUMED
        );
        ensure!(
            !s.features.sparse,
            "Git can hide local edits in a sparse checkout. Protect skipped paths and finish the rebase with Git."
        );
        ensure!(
            s.features.aliases.is_empty(),
            "{}",
            arbor_domain::Features::PATH_ALIAS
        );

        // Diffing from each tree to the approved index makes D mean a
        // destination with no index entry. Disable rename detection so
        // both ends remain visible. Check intermediate trees as well as
        // the final tip. A later deletion cannot rescue a displaced file.
        let mut paths = Destinations::default();
        let mut seen = BTreeSet::new();
        let mut total = 0;
        for id in targets {
            if !seen.insert(id.full()) {
                continue;
            }
            let raw = self
                .read(&[
                    "diff",
                    "--cached",
                    "--no-renames",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--ignore-submodules=none",
                    "--name-only",
                    "--diff-filter=D",
                    "-z",
                    id.full(),
                    "--",
                ])
                .await?;
            total += raw.len();
            ensure!(
                total <= 32 * MIB,
                "Too many paths to check safely. Review this rebase with Git."
            );
            for record in raw.split_inclusive(|b| *b == 0) {
                let path = record
                    .strip_suffix(&[0])
                    .and_then(RepoPath::new)
                    .context("Incomplete rebase destination.")?;
                paths.0.insert(path);
                ensure!(
                    paths.0.len() <= 100_000,
                    "Too many destinations to check safely. Review this rebase with Git."
                );
            }
        }
        paths.check(self.plan)?;
        Ok(paths)
    }
}
