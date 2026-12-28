use super::*;
use std::collections::BTreeMap;
type Index = BTreeMap<RepoPath, (u32, Oid)>;

/// Carry the checked listing and file identities through the final status
/// read. A second writer can start as soon as update-index drops its lock.
pub(super) struct Published {
    index: crate::observation::Stamp,
    paths: Vec<(RepoPath, Option<crate::observation::Stamp>)>,
}
impl Published {
    pub(super) fn capture<'a>(
        repo: &Checkout,
        paths: impl Iterator<Item = &'a RepoPath>,
    ) -> Result<Self> {
        use crate::observation::stamp;
        verify(repo)?;
        let index = stamp(&repo.git_dir.canonical.join("index"))?
            .context("The updated index is missing.")?;
        let mut files = Vec::new();
        for path in paths {
            let file = repo.root.canonical.join(OsStr::from_bytes(path.bytes()));
            files.push((path.clone(), stamp(&file)?));
        }
        Ok(Self {
            index,
            paths: files,
        })
    }

    pub(super) fn check(&self, before: &Snapshot, now: &Snapshot, digest: &[u8; 32]) -> Result<()> {
        use crate::observation::stamp;
        let repo = &before.repo;
        verify(repo)?;
        let dir = &repo.git_dir.canonical;
        ensure!(
            now.index == *digest
                && now.status.head == before.status.head
                && now.sequence == before.sequence
                && (now.operation == before.operation
                    || (before.operation == Operation::Unmerged
                        && now.operation == Operation::Idle))
                && stamp(&dir.join("index"))?.as_ref() == Some(&self.index)
                && stamp(&dir.join("index.lock"))?.is_none()
                && stamp(&dir.join("HEAD.lock"))?.is_none(),
            "The index or active Git operation changed during verification. Review all staged files."
        );
        for (path, original) in &self.paths {
            ensure!(
                stamp(&repo.root.canonical.join(OsStr::from_bytes(path.bytes())))? == *original,
                "A working file changed during verification. Check both the staged and working versions."
            );
        }
        Ok(())
    }
}

mod listing;
mod private;
type Targets = std::collections::BTreeSet<RepoPath>;
impl Transaction<'_> {
    async fn blob(&self, oid: &Oid) -> Result<Vec<u8>> {
        self.read(&["cat-file", "blob", oid.full()]).await
    }
    pub(super) async fn check_filters(&self, path: &RepoPath, advice: &str) -> Result<()> {
        let raw = self
            .read(&[
                "check-attr".as_ref() as &OsStr,
                "-z".as_ref(),
                "filter".as_ref(),
                "working-tree-encoding".as_ref(),
                "text".as_ref(),
                "eol".as_ref(),
                "ident".as_ref(),
                "crlf".as_ref(),
                "--".as_ref(),
                OsStr::from_bytes(path.bytes()),
            ])
            .await?;
        let values = raw
            .split(|b| *b == 0)
            .skip(2)
            .step_by(3)
            .collect::<Vec<_>>();
        ensure!(
            !self.plan.expected.features.converted.contains(path)
                && values.len() == 6
                && values
                    .iter()
                    .all(|v| matches!(*v, b"unspecified" | b"unset")),
            "This path uses Git attributes. {advice}"
        );
        let cfg = self
            .git
            .run(
                self.root(),
                &["config", "--get", "core.autocrlf"],
                &[],
                &self.token,
                1024,
                true,
            )
            .await?;
        ensure!(
            cfg.code == Some(1) || cfg.success()?.trim_ascii() == b"false",
            "This path uses line ending conversion. {advice}"
        );
        Ok(())
    }
    pub(super) async fn stage(
        &mut self,
        patches: &[Arc<Patch>],
        selection: &[usize],
    ) -> Result<String> {
        let s = &self.plan.expected;
        let first = patches.first().context("Empty selection")?;
        let Comparison::Change(primary) = &first.comparison else {
            bail!("Choose a changed file.")
        };
        ensure!(
            selection.is_empty() || patches.len() == 1,
            "Select lines in a single file."
        );
        let token = self.token.clone();
        let observe = || crate::observation::Observation::staging(s, &token);
        let before_rules = observe()?;
        let mut approved = Targets::new();
        for patch in patches {
            let Comparison::Change(c) = &patch.comparison else {
                bail!("Select a file first.")
            };
            if let Some(reason) = s.features.stage_limit(c, !selection.is_empty()) {
                bail!("{reason}");
            }
            for path in c.affected_paths() {
                ensure!(
                    approved.insert(path.clone()),
                    "Duplicate or overlapping paths."
                );
            }
        }
        self.token.report_phase("Checking index entries");
        let before = self.index(self.git, &approved).await?;
        ensure!(
            before.full == s.index,
            "Index changed before preparation. Refresh and review again."
        );
        let mut paths = Vec::new();
        let mut stamps = Vec::new();
        let mut partial = None;
        let staged = primary.side == Side::Staged;
        for patch in patches {
            let Comparison::Change(c) = &patch.comparison else {
                bail!("Select a file first.")
            };
            ensure!(
                s.status.changes.contains(c) && c.side != Side::Conflict,
                "Unsupported change."
            );
            let fresh = self
                .git
                .patch(&s.repo, patch.comparison.clone(), &self.token)
                .await?;
            ensure!(
                patch.disk.is_some() && fresh == **patch,
                "File changed. Review the new diff."
            );
            ensure!(
                c.side == primary.side,
                "Choose staged or unstaged files separately."
            );
            for path in c.affected_paths() {
                let stamp = disk(&s.repo, path)?;
                ensure!(
                    path != &c.path || Some(stamp) == patch.disk,
                    "The file changed since preview."
                );
                stamps.push((path, stamp));
                paths.extend_from_slice(path.bytes());
                paths.push(0);
                if let Some((mode, oid)) = before.selected.get(path).cloned() {
                    ensure!(
                        matches!(mode, 0o100644 | 0o100755 | 0o120000),
                        "Unsupported file mode."
                    );
                    let at_risk = s
                        .status
                        .changes
                        .iter()
                        .any(|v| v.side == Side::Staged && v.path == *path);
                    if at_risk || !selection.is_empty() {
                        let data = self.blob(&oid).await?;
                        if at_risk {
                            let file = self.root().join(OsStr::from_bytes(path.bytes()));
                            let same = file.symlink_metadata().is_ok_and(|m| {
                                m.is_file()
                                    && m.len() == data.len() as u64
                                    && ((m.mode() & 0o111 != 0 && mode == 0o100755)
                                        || (m.mode() & 0o111 == 0 && mode == 0o100644))
                            }) && fs::read(file)? == data;
                            if !same {
                                self.protect_file(path, mode, &data)?;
                            }
                        }
                        if !selection.is_empty() {
                            self.check_filters(path, "Use a whole-file action.").await?;
                            ensure!(mode != 0o120000, "Cannot select lines in a symlink.");
                            let edit=patch.selected(&data,selection).context("Selection cannot be applied safely. Select a complete replacement or stage the file.")?;
                            self.run(
                                &["apply", "--cached", "--whitespace=nowarn", "--check", "-"],
                                &edit.forward,
                            )
                            .await?;
                            partial = Some((mode, edit));
                        }
                    }
                }
            }
        }
        ensure!(
            selection.is_empty() || partial.is_some(),
            "Partial action needs an ordinary tracked file."
        );
        let head = s.status.head.as_ref().and_then(Head::oid);
        let mut projection = if let Some((mode, edit)) = &partial {
            let prepared = self
                .project(&approved, &paths, None, Some(&edit.forward), before.others)
                .await?;
            let (actual, id) = prepared
                .get(&primary.path)
                .context("Missing prepared file.")?;
            ensure!(
                actual == mode && self.blob(id).await? == edit.desired,
                "Git prepared different lines. Refresh and review the selection."
            );
            prepared
        } else if staged && head.is_none() {
            // No tree to restore. Publish only mode-zero records for the selected entries.
            Index::new()
        } else {
            self.project(
                &approved,
                &paths,
                head.filter(|_| staged),
                None,
                before.others,
            )
            .await?
        };
        let mut input = Vec::new();
        let mut expected = Index::new();
        for (path, stamp) in &stamps {
            if !staged {
                ensure!(
                    projection.contains_key(*path) == (*stamp != [0; 32]),
                    "File appeared or disappeared during staging. Refresh first."
                );
            }
            if let Some((mode, id)) = projection.remove(*path) {
                ensure!(
                    matches!(mode, 0o100644 | 0o100755 | 0o120000),
                    "Unsupported staged mode."
                );
                input.extend_from_slice(format!("{mode:06o} {}\t", id.full()).as_bytes());
                expected.insert((*path).clone(), (mode, id));
            } else {
                let len = before
                    .width
                    .context("Cannot remove an entry from an empty index.")?;
                input.extend_from_slice(format!("0 {}\t", "0".repeat(len)).as_bytes());
            }
            input.extend_from_slice(path.bytes());
            input.push(0);
        }
        for (path, stamp) in &stamps {
            ensure!(
                disk(&s.repo, path)? == *stamp,
                "File changed during preparation. Review again."
            );
        }
        self.token.report_phase("Rechecking selected files");
        let guard = crate::runner::IndexGuard::capture(&s.repo)?;
        self.ready_checked(|| {
            for (path, stamp) in &stamps {
                ensure!(
                    disk(&s.repo, path)? == *stamp,
                    "File changed. Refresh first."
                )
            }
            ensure!(
                before_rules == observe()?,
                "Checkout or conversion rules changed while preparing the index. Review again."
            );
            Ok(())
        })
        .await?;
        self.token.report_phase("Updating the index");
        self.git.update_index(guard, &input, &self.token).await?;
        self.token.report_phase("Verifying the index");
        let published = Published::capture(&s.repo, approved.iter())?;
        let after = self.index(self.git, &approved).await?;
        ensure!(
            after.selected == expected,
            "Staged entries differ from the prepared result. Inspect the index."
        );
        if let Some((mode, edit)) = partial {
            let (new_mode, oid) = after
                .selected
                .get(&primary.path)
                .context("Missing index entry")?;
            ensure!(
                *new_mode == mode && self.blob(oid).await? == edit.desired,
                "Staged bytes differ from selection."
            );
        } else {
            let current = self.current().await?;
            ensure!(
                !current
                    .status
                    .changes
                    .iter()
                    .any(|v| v.side == primary.side && approved.contains(&v.path)),
                "Git did not apply the whole change."
            );
        }
        for (path, stamp) in stamps {
            ensure!(
                disk(&s.repo, path)? == stamp,
                "Disk changed during staging."
            );
        }
        ensure!(
            before.others == after.others,
            "Other index entries changed. Inspect all staged files."
        );
        self.published_index = Some((published, *after.full.as_bytes()));
        Ok(format!(
            "{} {}",
            if staged { "Unstaged" } else { "Staged" },
            if patches.len() == 1 {
                primary.path.display()
            } else {
                format!("{} files", patches.len())
            }
        ))
    }
}

struct PrivateIndex {
    _directory: tempfile::TempDir,
    runner: Runner,
    source: Option<crate::observation::Stamp>,
}

pub(super) struct PreparedTree {
    pub(super) id: Oid,
    source: Option<crate::observation::Stamp>,
}

impl PreparedTree {
    pub(super) fn check(&self, repo: &Checkout) -> Result<()> {
        verify(repo)?;
        let dir = &repo.git_dir.canonical;
        ensure!(
            self.source == crate::observation::stamp(&dir.join("index"))?
                && crate::observation::stamp(&dir.join("index.lock"))?.is_none(),
            "Index changed while preparing the commit. Review staged files again."
        );
        Ok(())
    }
}

impl Transaction<'_> {
    async fn private_index(&self) -> Result<PrivateIndex> {
        let repo = &self.plan.expected.repo;
        verify(repo)?;
        self.token.report_phase("Preparing the index");
        let raw = self
            .read(&["rev-parse", "--path-format=absolute", "--git-path", "index"])
            .await?;
        let source = Path::new(OsStr::from_bytes(
            raw.strip_suffix(b"\n").context("Missing index path.")?,
        ));
        ensure!(
            source == repo.git_dir.canonical.join("index"),
            "Checkout index location changed. Reopen the repository."
        );
        private::prepare(self.git, repo.clone(), self.token.clone()).await
    }

    /// Let Git convert the saved file against a private copy of this index. It
    /// keeps CRLF when the current version already has it, which a plain
    /// hash-object cannot know.
    pub(super) async fn staged_blob(&self, path: &RepoPath) -> Result<(u32, Oid)> {
        let private = self.private_index().await?;
        let name = OsStr::from_bytes(path.bytes());
        let add: [&OsStr; 5] = [
            "add".as_ref(),
            "--force".as_ref(),
            "--sparse".as_ref(),
            "--".as_ref(),
            name,
        ];
        self.run_with(&private.runner, &add, &[]).await?;
        let list: [&OsStr; 5] = [
            "ls-files".as_ref(),
            "--stage".as_ref(),
            "-z".as_ref(),
            "--".as_ref(),
            name,
        ];
        let row = private.runner.read(self.root(), &list, &self.token).await?;
        let entry = row
            .strip_suffix([&b"\t"[..], path.bytes(), &[0]].concat().as_slice())
            .context("Git did not prepare exactly this file.")?;
        let mut fields = entry.split(|b| *b == b' ');
        let mode = match fields.next() {
            Some(b"100644") => 0o100644,
            Some(b"100755") => 0o100755,
            _ => bail!("Git did not prepare a regular file."),
        };
        let id = Oid::parse(fields.next().unwrap_or_default()).context("Invalid prepared file.")?;
        ensure!(
            fields.next() == Some(b"0".as_slice()) && fields.next().is_none(),
            "Git did not resolve this file in the prepared index."
        );
        Ok((mode, id))
    }

    /// write-tree may refresh the cache-tree extension. Use the private
    /// copy so a live index rewrite cannot be confused with our own. Check
    /// the source again after the final semantic validation, before Running.
    pub(super) async fn prepare_tree(&self) -> Result<PreparedTree> {
        let scratch = self.private_index().await?;
        self.token.report_phase("Preparing the commit tree");
        let tree = self.run_with(&scratch.runner, &["write-tree"], &[]).await?;
        let id = Oid::parse(tree.trim_ascii()).context("Could not confirm the staged tree.")?;
        let prepared = PreparedTree {
            id,
            source: scratch.source,
        };
        prepared.check(&self.plan.expected.repo)?;
        Ok(prepared)
    }

    // A literal pathspec can expand to a directory *inside* Git, after the
    // last disk check. Let Git perform its normal add/restore, including clean
    // filters, or apply the verified line patch on a private index. Only
    // the reviewed IDs and explicit removal records go live.
    async fn project(
        &self,
        approved: &Targets,
        paths: &[u8],
        restore: Option<&Oid>,
        patch: Option<&[u8]>,
        unchanged: blake3::Hash,
    ) -> Result<Index> {
        let private = self.private_index().await?;
        self.token.report_phase("Preparing selected files");
        let scratch = &private.runner;
        if let Some(bytes) = patch {
            scratch
                .run(
                    self.root(),
                    &["apply", "--cached", "--whitespace=nowarn", "-"],
                    bytes,
                    &self.token,
                    2 * MIB,
                    false,
                )
                .await?
                .success()?;
            return self.prepared_entries(scratch, approved, unchanged).await;
        }
        let mut args = if let Some(id) = restore {
            vec![
                "restore".to_owned(),
                "--staged".to_owned(),
                format!("--source={}", id.full()),
            ]
        } else {
            vec!["add".to_owned(), "-A".to_owned()]
        };
        args.extend([
            "--pathspec-from-file=-".to_owned(),
            "--pathspec-file-nul".to_owned(),
        ]);
        scratch
            .run(self.root(), &args, paths, &self.token, 2 * MIB, false)
            .await?
            .success()?;
        // A producer can put the original bytes back before the second
        // disk stamp. Compare Git's prepared version with the working file
        // (or pinned HEAD on unstage), including any clean filters.
        let mut pending = paths.split_inclusive(|&b| b == 0).peekable();
        while pending.peek().is_some() {
            let mut check: Vec<&OsStr> = vec![
                "diff".as_ref(),
                "--quiet".as_ref(),
                "--no-ext-diff".as_ref(),
                "--no-textconv".as_ref(),
                "--no-renames".as_ref(),
            ];
            if let Some(head) = restore {
                check.extend([OsStr::new("--cached"), OsStr::new(head.full())]);
            }
            check.push(OsStr::new("--"));
            let mut bytes = 0;
            while bytes < 32768
                && let Some(name) = pending.next()
            {
                check.push(OsStr::from_bytes(&name[..name.len() - 1]));
                bytes += name.len() + 1;
            }
            let outcome = scratch
                .run(self.root(), &check, &[], &self.token, MIB, true)
                .await?;
            ensure!(
                outcome.code != Some(1),
                "Prepared contents differ from the approved files. Refresh before staging."
            );
            outcome.success()?;
        }
        self.prepared_entries(scratch, approved, unchanged).await
    }
    async fn prepared_entries(
        &self,
        scratch: &Runner,
        approved: &Targets,
        unchanged: blake3::Hash,
    ) -> Result<Index> {
        self.token.report_phase("Verifying prepared entries");
        let projected = self.index(scratch, approved).await?;
        ensure!(
            projected.others == unchanged,
            "Git would change other index entries. Refresh and review the affected paths."
        );
        Ok(projected.selected)
    }
}
