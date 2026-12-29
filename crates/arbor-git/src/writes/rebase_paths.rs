//! Rebase can overwrite ignored files when resetting to the original
//! branch or replaying *any* remaining pick, even after a long pause.
use super::*;
use arbor_app::operations::Integration;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Destinations {
    /// Git writes these. Nothing may be there.
    files: BTreeSet<RepoPath>,
    /// Submodules it adds. It accepts a folder and leaves its contents alone.
    modules: BTreeSet<RepoPath>,
    /// Submodules whose folder makes way for something else.
    replaced: BTreeSet<RepoPath>,
}

impl Destinations {
    pub(super) fn adds_module(&self, path: &[u8]) -> bool {
        RepoPath::new(path).is_some_and(|path| self.modules.contains(&path))
    }
    pub(super) fn check(&self, plan: &Plan) -> Result<()> {
        let repo = &plan.expected.repo;
        for path in &self.replaced {
            files::ensure_empty_module(repo, path)?;
        }
        let blocked = self
            .modules
            .iter()
            .filter(|p| !files::module_place(repo, p));
        check_destinations(
            repo,
            plan.action.title(),
            &plan.cancel,
            self.files.iter().chain(blocked),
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

        // Check intermediate trees as well as the final tip. A later deletion
        // cannot rescue a displaced file.
        let modules = self.module_paths();
        let ignores_case = !modules.is_empty() && self.disk_ignores_case().await?;
        let mut paths = Destinations::default();
        let mut seen = BTreeSet::new();
        let mut total = 0;
        for id in targets {
            if !seen.insert(id.full()) {
                continue;
            }
            let (entries, listed) = self.differing_kinds(id).await?;
            total += listed;
            ensure!(
                total <= 32 * MIB,
                "Too many paths to check safely. Review this rebase with Git."
            );
            let risk = super::modules::at_risk(&modules, ignores_case, &entries);
            paths.replaced.extend(risk);
            for entry in entries.into_iter().filter(|entry| entry.status == b'D') {
                if entry.module {
                    paths.modules.insert(entry.path);
                } else {
                    paths.files.insert(entry.path);
                }
                ensure!(
                    paths.files.len() <= 100_000,
                    "Too many destinations to check safely. Review this rebase with Git."
                );
            }
        }
        paths.check(self.plan)?;
        Ok(paths)
    }
}
