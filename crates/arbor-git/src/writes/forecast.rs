//! Use Git's own three-way merge with a private index and temporary
//! object directory. Only an explicit trusted review or its writer uses this.
use super::*;
use arbor_app::operations::IntegrationForecast;
use std::os::unix::fs::PermissionsExt;

pub(super) struct Sandbox {
    pub(super) git: Runner,
    _directory: tempfile::TempDir,
}

fn paths(raw: &[u8]) -> Result<impl Iterator<Item = Result<RepoPath>> + '_> {
    ensure!(
        raw.is_empty() || raw.ends_with(&[0]),
        "Incomplete forecast path list."
    );
    Ok(raw
        .split_inclusive(|&b| b == 0)
        .map(|row| RepoPath::new(&row[..row.len() - 1]).context("Invalid forecast path.")))
}

impl Sandbox {
    pub(super) fn new(git: &Runner, repo: &Checkout) -> Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix("arbor-forecast-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let git = git.for_forecast(
            directory.path().to_owned(),
            repo.common.canonical.join("objects"),
        );
        Ok(Self {
            git,
            _directory: directory,
        })
    }

    /// Disable rename detection so a newly occupied name always appears
    /// as an addition. Git emits alternating status and raw path records.
    pub(super) async fn changes(
        &self,
        root: &Path,
        from: &Oid,
        to: &Oid,
        token: &Cancellation,
        mut visit: impl FnMut(RepoPath, u8) -> Result<()>,
    ) -> Result<()> {
        let delta = self
            .git
            .read(
                root,
                &[
                    "diff",
                    "--name-status",
                    "--no-renames",
                    "--ignore-submodules=none",
                    "--no-ext-diff",
                    "--no-textconv",
                    "-z",
                    from.full(),
                    to.full(),
                    "--",
                ],
                token,
            )
            .await?;
        let mut rows = delta.split_inclusive(|&b| b == 0);
        while let Some(status) = rows.next() {
            ensure!(!token.canceled(), "Canceled");
            ensure!(
                matches!(status, b"A\0" | b"M\0" | b"D\0" | b"T\0"),
                "Unknown forecast change."
            );
            let path = rows
                .next()
                .and_then(|row| row.strip_suffix(&[0]))
                .and_then(RepoPath::new)
                .context("Incomplete or invalid forecast path.")?;
            visit(path, status[0])?;
        }
        Ok(())
    }

    pub(super) async fn merge(
        &self,
        root: &Path,
        base: &Oid,
        head: &Oid,
        incoming: &Oid,
        token: &Cancellation,
    ) -> Result<(Oid, Vec<RepoPath>)> {
        let merge = self
            .git
            .run(
                root,
                &[
                    "merge-tree",
                    "--write-tree",
                    "--name-only",
                    "--no-messages",
                    "-z",
                    &format!("--merge-base={}", base.full()),
                    head.full(),
                    incoming.full(),
                ],
                &[],
                token,
                8 * MIB,
                true,
            )
            .await?;
        if !matches!(merge.code, Some(0 | 1)) {
            merge.success()?;
            bail!("Cannot prepare a three-way forecast.");
        }
        let boundary = merge
            .bytes
            .iter()
            .position(|&b| b == 0)
            .context("Incomplete merge forecast.")?;
        let tree = Oid::parse(&merge.bytes[..boundary]).context("Invalid forecast tree.")?;
        let conflicts = paths(&merge.bytes[boundary + 1..])?.collect::<Result<Vec<_>>>()?;
        ensure!(
            tree.full().len() == head.full().len()
                && conflicts.is_empty() == (merge.code == Some(0)),
            "Incomplete merge result or conflict list."
        );
        Ok((tree, conflicts))
    }
}

/// Forecasts always use this algorithm. Merges otherwise follow the user's
/// diff preference, and can then conflict where the forecast was clean.
pub(super) const ALGORITHM: [&str; 2] = ["-c", "diff.algorithm=histogram"];

/// A stash may also restore a third tree of previously untracked files.
pub(super) fn check_paths(
    repo: &Arc<Checkout>,
    action: &'static str,
    token: &Cancellation,
    added: &[RepoPath],
    conflicts: &[RepoPath],
    extras: &[RepoPath],
) -> Result<()> {
    check_destinations(repo, action, token, added.iter().chain(extras))?;
    if added.is_empty() || !conflicts.iter().any(|p| p.bytes().contains(&b'~')) {
        return Ok(());
    }
    let added: std::collections::BTreeSet<_> = added.iter().collect();
    let mut remaining = 100_000;
    for path in conflicts {
        if added.contains(path)
            && let Some(occupied) = files::conflict_sibling(repo, path, &mut remaining, token)?
        {
            return Err(arbor_app::operations::CheckoutObstruction {
                repo: repo.clone(),
                action,
                count: 1,
                paths: vec![occupied],
            }
            .into());
        }
    }
    Ok(())
}

impl Runner {
    pub(super) async fn integration_forecast(
        &self,
        repo: &Checkout,
        base: &Oid,
        head: &Oid,
        incoming: &Oid,
        token: &Cancellation,
    ) -> Result<IntegrationForecast> {
        let root = &repo.root.canonical;
        let sandbox = Sandbox::new(self, repo)?;
        let (tree, conflicts) = sandbox.merge(root, base, head, incoming, token).await?;
        let mut added = Vec::new();
        let mut retyped = Vec::new();
        let mut changed_paths = 0;
        sandbox
            .changes(root, head, &tree, token, |path, status| {
                changed_paths += 1;
                if status == b'T' {
                    retyped.push(path);
                } else if status == b'A' {
                    ensure!(
                        added.len() < 100_000,
                        "Too many new paths to check safely. Review this operation with Git."
                    );
                    added.push(path);
                }
                Ok(())
            })
            .await?;
        Ok(IntegrationForecast {
            tree,
            added,
            retyped,
            conflicts,
            changed_paths,
        })
    }
}
