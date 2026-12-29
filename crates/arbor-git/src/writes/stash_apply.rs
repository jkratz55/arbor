//! Explicit stash review. Git's worktree merge uses the first parent as
//! the base even when it is not the merge base of HEAD and the stash.
use super::*;
use arbor_app::operations::{Stash, StashApply};
use std::collections::BTreeSet;

fn paths(raw: &[u8]) -> Result<Vec<RepoPath>> {
    raw.split_inclusive(|&b| b == 0)
        .map(|row| {
            RepoPath::new(row.strip_suffix(&[0]).context("Incomplete stash path")?)
                .context("Invalid stash path")
        })
        .collect()
}

pub(super) fn check_destinations(
    repo: &Arc<Checkout>,
    plan: &StashApply,
    token: &Cancellation,
) -> Result<()> {
    forecast::check_paths(
        repo,
        "Apply stash",
        token,
        &plan.added,
        &plan.conflicts,
        &plan.extras,
    )
}

impl Runner {
    pub async fn stash_apply_review(
        &self,
        s: &Snapshot,
        item: &Stash,
        token: &Cancellation,
    ) -> Result<StashApply> {
        verify(&s.repo)?;
        ensure!(
            !s.repo.bare && s.operation == Operation::Idle && s.status.clean(),
            "Save or commit current changes before applying a stash."
        );
        let head = s
            .status
            .head
            .as_ref()
            .and_then(Head::oid)
            .context("Applying requires a checked-out commit.")?;
        ensure!(
            self.stashes(&s.repo, token)
                .await?
                .iter()
                .any(|v| v.id == item.id && v.parents == item.parents),
            "The selected stash changed. Refresh Stashes."
        );
        let base = &item.parents[0];
        let index = &item.parents[1];
        let root = &s.repo.root.canonical;
        let sandbox = forecast::Sandbox::new(self, &s.repo)?;
        let (forecast, conflicts) = sandbox.merge(root, base, head, &item.id, token).await?;
        let preview = &sandbox.git;
        let mut added = Vec::new();
        let mut tracked = Vec::new();
        sandbox
            .changes(root, head, &forecast, token, |path, status| {
                if status == b'A' {
                    added.push(path.clone());
                } else if status == b'T' && s.features.modules.contains_key(&path) {
                    files::ensure_empty_module(&s.repo, &path)?;
                }
                tracked.push(path);
                Ok(())
            })
            .await?;
        let mut staged = Vec::new();
        sandbox
            .changes(root, base, index, token, |path, _| {
                staged.push(path);
                Ok(())
            })
            .await?;
        let extras = if let Some(parent) = item.parents.get(2) {
            paths(
                &preview
                    .read(
                        root,
                        &["ls-tree", "--name-only", "-r", "-z", parent.full(), "--"],
                        token,
                    )
                    .await?,
            )?
        } else {
            Vec::new()
        };
        let affected: BTreeSet<_> = tracked
            .iter()
            .chain(&staged)
            .chain(&extras)
            .chain(&conflicts)
            .map(RepoPath::bytes)
            .collect();
        let hidden = self.read(root, &["ls-files", "-v", "-z"], token).await?;
        for row in hidden.split_inclusive(|&b| b == 0) {
            ensure!(
                row.len() >= 4 && row[1] == b' ' && row.last() == Some(&0),
                "Incomplete index inventory."
            );
            let path = &row[2..row.len() - 1];
            ensure!(
                row[0] == b'H' || !affected.contains(path),
                "A stash path has special index flags. Check skip-worktree and assume-unchanged first."
            );
        }
        let mut review = StashApply {
            source: item.clone(),
            head: head.clone(),
            forecast,
            conflicts,
            tracked,
            staged,
            extras,
            added,
            projected_index: None,
        };
        check_destinations(&s.repo, &review, token)?;
        if review.conflicts.is_empty() && !review.staged.is_empty() {
            let patch = preview
                .read(
                    root,
                    &[
                        "diff",
                        "--binary",
                        "--full-index",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--no-renames",
                        "--ignore-submodules=none",
                        "--src-prefix=a/",
                        "--dst-prefix=b/",
                        base.full(),
                        index.full(),
                        "--",
                    ],
                    token,
                )
                .await?;
            // Materialize the candidate only in the private temporary index.
            // Git may apply the diff to a branch newer than the original base.
            preview
                .read(root, &["read-tree", head.full()], token)
                .await?;
            let check = preview
                .run(
                    root,
                    &["apply", "--cached", "--whitespace=nowarn", "-"],
                    &patch,
                    token,
                    MIB,
                    true,
                )
                .await?;
            if check.code == Some(0) {
                let listing = preview
                    .read(root, &["ls-files", "--stage", "-z"], token)
                    .await?;
                review.projected_index = Some(*blake3::hash(&listing).as_bytes());
            }
        }
        ensure!(!token.canceled(), "Canceled");
        Ok(review)
    }
}
