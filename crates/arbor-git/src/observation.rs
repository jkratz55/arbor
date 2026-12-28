//! A porcelain result, semantic index, config and ref list come from separate
//! observations. Reject a mixed generation before it can authorize a write.
use super::*;
use arbor_domain::Head;

mod rules;
pub(super) use rules::nested;

// Descriptor-relative checks ignore access time. Our own reads can change it.
pub(crate) fn entry_stamp(stat: &rustix::fs::Stat) -> blake3::Hash {
    let mut h = blake3::Hasher::new();
    h.update(&stat.st_dev.to_le_bytes());
    h.update(&stat.st_ino.to_le_bytes());
    h.update(&stat.st_mode.to_le_bytes());
    h.update(&stat.st_size.to_le_bytes());
    h.update(&stat.st_mtime.to_le_bytes());
    h.update(&stat.st_mtime_nsec.to_le_bytes());
    h.update(&stat.st_ctime.to_le_bytes());
    h.update(&stat.st_ctime_nsec.to_le_bytes());
    h.finalize()
}

#[derive(PartialEq, Eq)]
pub(super) struct Stamp {
    dev: u64,
    ino: u64,
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}
impl From<&fs::Metadata> for Stamp {
    fn from(m: &fs::Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            len: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        }
    }
}
pub(super) fn stamp(path: &Path) -> Result<Option<Stamp>> {
    match path.symlink_metadata() {
        Ok(m) => Ok(Some(Stamp::from(&m))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).context("Cannot inspect repository state. Check permissions and refresh."),
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Observation {
    index_lock: Option<Stamp>,
    head_lock: Option<Stamp>,
    files: Vec<Option<Stamp>>,
}
impl Observation {
    pub(super) fn rule_files(repo: &Checkout) -> Result<[Option<Stamp>; 4]> {
        let root = &repo.root.canonical;
        let common = &repo.common.canonical;
        Ok([
            stamp(&root.join(".gitattributes"))?,
            stamp(&root.join(".gitignore"))?,
            stamp(&common.join("info/attributes"))?,
            stamp(&common.join("info/exclude"))?,
        ])
    }

    /// Git LFS initializes lfs.repositoryformatversion during its first add.
    /// Compare the effective conversion config in validate(), rather than
    /// rejecting every rewrite of the config file by the clean driver.
    pub(super) fn staging(
        s: &Snapshot,
        token: &Cancellation,
    ) -> Result<([Option<Stamp>; 4], blake3::Hash)> {
        verify(&s.repo)?;
        Ok((
            Self::rule_files(&s.repo)?,
            nested(&s.repo, &s.status, token)?,
        ))
    }

    /// The final stash-list read and copy verification can outlive a Git
    /// observation. No filter should be writing config during this interval.
    pub(super) fn stash(
        git: &Runner,
        s: &Snapshot,
        token: &Cancellation,
    ) -> Result<(Self, blake3::Hash)> {
        let mut paths = git.config_paths();
        paths.push(s.repo.common.canonical.join("refs/stash"));
        let observed = Self::capture(&s.repo, &paths)?;
        observed.unlocked()?;
        Ok((observed, nested(&s.repo, &s.status, token)?))
    }

    fn capture(repo: &Checkout, config: &[PathBuf]) -> Result<Self> {
        verify(repo)?;
        let dir = &repo.git_dir.canonical;
        let common = &repo.common.canonical;
        let mut files = vec![];
        for name in [
            "HEAD",
            "index",
            "config.worktree",
            "MERGE_HEAD",
            "MERGE_MSG",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "REBASE_HEAD",
            "BISECT_LOG",
            "sequencer",
            "rebase-merge",
            "rebase-apply",
        ] {
            files.push(stamp(&dir.join(name))?);
        }
        // A linked worktree has its own table for HEAD and paused operations.
        files.push(stamp(&dir.join("reftable/tables.list"))?);
        for name in ["config", "packed-refs", "shallow", "reftable/tables.list"] {
            files.push(stamp(&common.join(name))?);
        }
        // These files affect porcelain inventory and check-attr. An editor
        // can replace them while the index and policy readers are running.
        if !repo.bare {
            files.extend(Self::rule_files(repo)?);
        }
        for path in config {
            files.push(stamp(path)?);
        }
        Ok(Self {
            files,
            index_lock: stamp(&dir.join("index.lock"))?,
            head_lock: stamp(&dir.join("HEAD.lock"))?,
        })
    }
    fn unlocked(&self) -> Result<()> {
        ensure!(
            self.index_lock.is_none(),
            "index.lock exists. Leave it in place. Refresh after Git finishes."
        );
        ensure!(
            self.head_lock.is_none(),
            "HEAD.lock exists. Leave it in place. Refresh after Git finishes."
        );
        Ok(())
    }
}

fn coherent(snapshot: &Snapshot) -> bool {
    // Git may move a branch by replacing a loose ref without rewriting HEAD.
    // Use the fully resolved branch ID from the later enumeration as well.
    let tip = |branch: &[u8]| {
        snapshot
            .refs
            .iter()
            .find(|r| r.name.strip_prefix(b"refs/heads/") == Some(branch))
    };
    match snapshot.status.head.as_ref() {
        Some(Head::Attached(name, id)) => tip(name).is_some_and(|reference| &reference.tip == id),
        Some(Head::Unborn(name)) => tip(name).is_none(),
        Some(Head::Detached(_)) => true,
        None => snapshot.repo.bare,
    }
}

impl Runner {
    pub async fn snapshot(&self, repo: Arc<Checkout>, cancel: &Cancellation) -> Result<Snapshot> {
        let config = self.config_paths();
        for _ in 0..2 {
            ensure!(!cancel.canceled(), "Canceled");
            let before = Observation::capture(&repo, &config)?;
            before.unlocked()?;
            let collected = Box::pin(self.collect_snapshot(repo.clone(), cancel)).await;
            ensure!(!cancel.canceled(), "Canceled");
            let after = Observation::capture(&repo, &config)?;
            after.unlocked()?;
            if before == after {
                let (snapshot, rules, heads) = collected?;
                if rules == nested(&repo, &snapshot.status, cancel)?
                    && coherent(&snapshot)
                    && (repo.bare
                        || status::operation(&repo, &snapshot.status, &heads) == snapshot.operation)
                {
                    return Ok(snapshot);
                }
            }
        }
        bail!(
            "Repository changed during both refresh attempts. Wait for Git to finish and refresh again."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arbor_fixtures::Fixture;
    // Simulate an independent process after Git has finished writing its
    // porcelain stream but before the UI receives index and ref listings.
    async fn collect(script: &str) -> (Fixture, Result<Snapshot>) {
        let f = Fixture::mixed("sha1");
        let shim = f.git_script(format!(
            r#"#!/bin/sh
set -eu
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
for command in "$@"; do
    if [ "$command" = status ]; then
        /usr/bin/git "$@"
        echo status >> "$HOME/calls"
        {script}
        exit 0
    fi
done
exec /usr/bin/git "$@"
"#
        ));
        let runner = Runner::new(shim, f.home().to_owned()).unwrap();
        let result = runner
            .snapshot(
                Arc::new(inspect(&f.root).unwrap()),
                &Cancellation::default(),
            )
            .await;
        assert_eq!(
            fs::read(f.home().join("calls")).unwrap(),
            b"status\nstatus\n"
        );
        (f, result)
    }
    #[tokio::test]
    async fn index_and_symbolic_head_are_not_mixed_across_git_processes() {
        for command in [
            "/usr/bin/git add README.md",
            "/usr/bin/git switch --quiet -c observed",
            "id=$(/usr/bin/git commit-tree HEAD^{tree} -p HEAD -m moved); /usr/bin/git update-ref refs/heads/fix/retry-cap \"$id\"",
        ] {
            let (f, first) = collect(&format!(
                "if [ ! -f \"$HOME/once\" ]; then touch \"$HOME/once\"; {command}; fi"
            ))
            .await;
            let reconfirmed = Runner::isolated(f.home())
                .unwrap()
                .snapshot(
                    Arc::new(inspect(&f.root).unwrap()),
                    &Cancellation::default(),
                )
                .await
                .unwrap();
            assert_eq!(first.unwrap(), reconfirmed);
        }
    }
    #[tokio::test]
    async fn attributes_replaced_during_parallel_index_read_force_a_fresh_snapshot() {
        for (attributes, path) in [
            (".gitattributes", "README.md"),
            (".git/info/attributes", "README.md"),
            ("src/.gitattributes", "src/http/retry.rs"),
            ("src/http/.gitattributes", "src/http/retry.rs"),
        ] {
            let f = Fixture::mixed("sha1");
            fs::create_dir_all(f.root.join(".git/info")).unwrap();
            let shim = f.git_script(format!(
                r#"#!/bin/sh
set -eu
export GIT_CONFIG_NOSYSTEM=1
unset XDG_CONFIG_HOME
for command in "$@"; do
    case "$command" in
        check-attr)
            /usr/bin/git "$@"
            echo checked >> "$HOME/policies"
            exit 0
            ;;
        ls-files)
            # Hold the index listing until Git has returned its old policy.
            # A serial implementation would time out here.
            if [ ! -f "$HOME/replaced" ]; then
                remaining=200
                while [ ! -s "$HOME/policies" ]; do
                    [ "$remaining" -gt 0 ] || exit 81
                    sleep 0.02
                    remaining=$((remaining - 1))
                done
                echo '* ident' > {attributes}
                touch "$HOME/replaced"
            fi
            ;;
    esac
done
exec /usr/bin/git "$@"
"#
            ));
            let git = Runner::new(shim, f.home().to_owned()).unwrap();
            let repo = Arc::new(inspect(&f.root).unwrap());
            let snapshot = git
                .snapshot(repo.clone(), &Cancellation::default())
                .await
                .unwrap();
            assert_eq!(
                fs::read(f.home().join("policies")).unwrap(),
                b"checked\nchecked\n"
            );
            assert!(
                snapshot
                    .features
                    .converted
                    .contains(&arbor_domain::RepoPath::new(path.as_bytes()).unwrap())
            );
            let fresh = Runner::isolated(f.home())
                .unwrap()
                .snapshot(repo, &Cancellation::default())
                .await
                .unwrap();
            assert_eq!(snapshot, fresh);
        }
    }

    #[tokio::test]
    async fn second_index_turnover_stops_without_a_third_read() {
        let (_, result) = collect("/usr/bin/git update-index --force-write-index").await;
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("both refresh attempts")
        );
    }
}
