//! A partial clone can lack file contents. Git deletes and rewrites files
//! before it notices, then stops with a half-applied checkout.
use super::*;
use std::collections::HashSet;

impl Runner {
    /// Check each file the change would write, before anything is written.
    /// Without `from`, check the entire tree, as for a new worktree.
    pub(super) async fn check_blobs(
        &self,
        s: &Snapshot,
        from: Option<&Oid>,
        to: &Oid,
        token: &Cancellation,
    ) -> Result<()> {
        if !s.features.partial {
            return Ok(());
        }
        let root = &s.repo.root.canonical;
        let needed = if let Some(from) = from {
            let raw = self
                .read(
                    root,
                    &[
                        "diff-tree",
                        "-r",
                        "-z",
                        "--raw",
                        "--no-abbrev",
                        "--no-renames",
                        "--diff-filter=d",
                        from.full(),
                        to.full(),
                    ],
                    token,
                )
                .await?;
            let mut fields = raw.split(|b| *b == 0);
            let mut needed = Vec::new();
            while let Some(record) = fields.next().filter(|r| !r.is_empty()) {
                let columns = record.split(|b| *b == b' ').collect::<Vec<_>>();
                let path = fields.next().context("Incomplete tree comparison.")?;
                ensure!(columns.len() == 5, "Malformed tree comparison.");
                needed.push((columns[1], columns[3], path));
            }
            self.missing(s, needed, token).await?
        } else {
            let raw = self
                .read(
                    root,
                    &["ls-tree", "-r", "-z", "--full-tree", to.full()],
                    token,
                )
                .await?;
            let mut needed = Vec::new();
            for row in raw.split(|b| *b == 0).filter(|r| !r.is_empty()) {
                let tab = row
                    .iter()
                    .position(|b| *b == b'\t')
                    .context("Malformed tree listing.")?;
                let columns = row[..tab].split(|b| *b == b' ').collect::<Vec<_>>();
                ensure!(columns.len() == 3, "Malformed tree listing.");
                needed.push((columns[0], columns[2], &row[tab + 1..]));
            }
            self.missing(s, needed, token).await?
        };
        if let Some((count, path)) = needed {
            let files = match count {
                1 => "1 file".to_owned(),
                n => format!("{n} files"),
            };
            bail!(
                "Git object unavailable. This partial clone never downloaded {files} needed for the result, including {}. Fetch the contents with Git, for example by switching to the branch in Terminal, then refresh.",
                arbor_domain::display_bytes(&path)
            );
        }
        Ok(())
    }

    /// Only the files one commit changes, against its first parent.
    pub(super) async fn check_commit_blobs(
        &self,
        s: &Snapshot,
        id: &Oid,
        token: &Cancellation,
    ) -> Result<()> {
        if !s.features.partial {
            return Ok(());
        }
        let parent = self
            .read(
                &s.repo.root.canonical,
                &["rev-parse", "--verify", &format!("{}^", id.full())],
                token,
            )
            .await?;
        let parent = Oid::parse(parent.trim_ascii()).context("Invalid parent.")?;
        self.check_blobs(s, Some(&parent), id, token).await
    }

    async fn missing(
        &self,
        s: &Snapshot,
        files: Vec<(&[u8], &[u8], &[u8])>,
        token: &Cancellation,
    ) -> Result<Option<(usize, Vec<u8>)>> {
        let root = &s.repo.root.canonical;
        let mut files = files
            .into_iter()
            .filter(|(mode, ..)| *mode != b"160000")
            .collect::<Vec<_>>();
        if s.features.sparse {
            // Git leaves excluded files alone, so their contents may be absent.
            let mut input = Vec::new();
            for (_, _, path) in &files {
                input.extend_from_slice(path);
                input.push(0);
            }
            let included = self
                .run(
                    root,
                    &["sparse-checkout", "check-rules", "-z"],
                    &input,
                    token,
                    32 * MIB,
                    true,
                )
                .await?
                .success()?;
            let included = included.split(|b| *b == 0).collect::<HashSet<_>>();
            files.retain(|(_, _, path)| included.contains(path));
        }
        let mut input = Vec::new();
        for (_, id, _) in &files {
            input.extend_from_slice(id);
            input.push(b'\n');
        }
        if input.is_empty() {
            return Ok(None);
        }
        let known = self
            .run(
                root,
                &["cat-file", "--batch-check=%(objectname)"],
                &input,
                token,
                32 * MIB,
                true,
            )
            .await?
            .success()?;
        let absent = known
            .split(|b| *b == b'\n')
            .filter_map(|row| row.strip_suffix(b" missing"))
            .collect::<HashSet<_>>();
        let mut absent = files.iter().filter(|(_, id, _)| absent.contains(id));
        let first = absent.next().map(|(_, _, path)| path.to_vec());
        Ok(first.map(|path| (1 + absent.count(), path)))
    }

    /// Git applies branch.<name>.mergeOptions before the reviewed arguments.
    /// A strategy, squash or no-commit there would change the approved result.
    pub(super) async fn check_merge_options(
        &self,
        s: &Snapshot,
        token: &Cancellation,
    ) -> Result<()> {
        let Some(Head::Attached(branch, _)) = &s.status.head else {
            return Ok(());
        };
        let key = [b"branch.", branch.as_slice(), b".mergeOptions"].concat();
        let args: [&OsStr; 3] = [
            "config".as_ref(),
            "--get-all".as_ref(),
            OsStr::from_bytes(&key),
        ];
        let found = self
            .run(&s.repo.root.canonical, &args, &[], token, 65536, true)
            .await?;
        match found.code {
            Some(1) => Ok(()),
            Some(0) => bail!(
                "{} has its own merge options in Git configuration, which would change the reviewed result. Merge with Git, or remove branch.<name>.mergeOptions and refresh.",
                arbor_domain::display_bytes(branch)
            ),
            _ => found.success().map(drop),
        }
    }
}
