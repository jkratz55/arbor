use crate::{Runner, runner::MIB, verify};
use anyhow::{Context, Result, ensure};
use arbor_app::Cancellation;
use arbor_domain::{
    Checkout, Oid, Side, display_bytes,
    history::Reference,
    patch::{Comparison, DiffOptions, FileInfo, Files, Patch},
};
use std::{
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
};

fn args(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

impl Runner {
    pub async fn patch(
        &self,
        repo: &Checkout,
        comparison: Comparison,
        cancel: &Cancellation,
    ) -> Result<Patch> {
        self.display_patch(repo, comparison, DiffOptions::default(), cancel)
            .await
    }

    pub async fn display_patch(
        &self,
        repo: &Checkout,
        comparison: Comparison,
        options: DiffOptions,
        cancel: &Cancellation,
    ) -> Result<Patch> {
        verify(repo)?;
        ensure!(
            options == DiffOptions::default() || matches!(comparison, Comparison::Change(_)),
            "Only working copy diffs support display filters"
        );
        let identity = |c: &Comparison| match c {
            Comparison::Change(c) => {
                let path = repo.root.canonical.join(OsStr::from_bytes(c.path.bytes()));
                crate::observation::stamp(&path).ok()
            }
            _ => None,
        };
        let boundaries = if let Comparison::Commit {
            target,
            parent: None,
        }
        | Comparison::ReverseRoot(target) = &comparison
        {
            let boundaries = crate::shallow::Boundaries::read(repo)?;
            if boundaries.contains(target) {
                return Ok(Patch::unavailable(
                    comparison,
                    "Shallow boundary. The parent is outside this clone. Deepen the clone with Git and refresh History to see the changes.",
                ));
            }
            Some(boundaries)
        } else {
            None
        };
        // Read a large file once. Its change time cannot stay the same if
        // anything writes to it while the diff loads.
        let before = identity(&comparison);
        let stamp = match &comparison {
            Comparison::Change(c) => crate::writes::disk_scan_blocking(repo, &c.path, cancel)
                .await
                .ok(),
            _ => None,
        };
        ensure!(!cancel.canceled(), "Canceled");
        // A displayed hunk can become an index write. Its source and
        // the binary size fallback must agree with backup and verification.
        let stored;
        let reader = if matches!(comparison, Comparison::Change(_) | Comparison::Staged) {
            stored = self.stored_objects();
            &stored
        } else {
            self
        };
        let mut patch = reader.load_patch(repo, comparison, options, cancel).await?;
        if options != DiffOptions::default() {
            if options.ignore_space && patch.raw.is_empty() && patch.limitation.is_none() {
                patch.limitation = Some("No differences with whitespace ignored. Reset Diff Display to inspect all edits.".into());
            } else {
                patch.limitation.get_or_insert_with(|| {
                    "Use Reset Diff Display to enable staging individual lines or hunks.".into()
                });
            }
        }
        ensure!(
            before == identity(&patch.comparison),
            "File changed while loading. Refresh the diff."
        );
        if let Some(boundaries) = boundaries {
            boundaries.check()?;
        }
        patch.disk = stamp.map(|s| s.0);
        if let Comparison::Change(c) = &patch.comparison
            && !c.submodule
        {
            if c.side == Side::Unstaged && c.code != b'D' {
                patch.file = stamp.and_then(|s| s.1);
            } else if c.side != Side::Conflict && (patch.limitation.is_some() || c.code == b'D') {
                // For missing or limited content, measure the actual Git object.
                // Never substitute a disk file, including a recreated deletion.
                let head = c.side == Side::Staged && c.code == b'D';
                let mut key = OsString::from(if head { "HEAD:" } else { ":0:" });
                key.push(OsStr::from_bytes(c.path.bytes()));
                let args: [&OsStr; 3] = ["cat-file".as_ref(), "-s".as_ref(), key.as_ref()];
                if let Ok(out) = reader.read(&repo.root.canonical, &args, cancel).await
                    && let Ok(size) = std::str::from_utf8(out.trim_ascii())
                        .unwrap_or_default()
                        .parse::<u64>()
                {
                    patch.file = Some(if head {
                        FileInfo::Head(size)
                    } else {
                        FileInfo::Index(size)
                    });
                }
                ensure!(!cancel.canceled(), "Canceled");
            }
        }
        Ok(patch)
    }

    async fn load_patch(
        &self,
        repo: &Checkout,
        comparison: Comparison,
        options: DiffOptions,
        cancel: &Cancellation,
    ) -> Result<Patch> {
        let root = &repo.root.canonical;
        let mut cmd = args(&[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--full-index",
            "--no-renames",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            if options.expanded {
                "--unified=30"
            } else {
                "--unified=3"
            },
            "--inter-hunk-context=0",
            "--diff-algorithm=myers",
            "--ignore-submodules=dirty",
        ]);
        if options.ignore_space {
            cmd.push("--ignore-all-space".into())
        }
        let mut no_index = false;
        match &comparison {
            Comparison::Change(c) => {
                if c.side == Side::Conflict {
                    return Ok(Patch::unavailable(
                        comparison,
                        "Unresolved conflict. Resolve this path before committing.",
                    ));
                }
                if c.side == Side::Staged {
                    cmd.push("--cached".into())
                }
                let path = OsStr::from_bytes(c.path.bytes());
                if c.code == b'?' {
                    let entry = root.join(path);
                    let meta = entry.symlink_metadata()?;
                    if meta.file_type().is_symlink() {
                        let link = entry.read_link()?;
                        return Ok(Patch::unavailable(
                            comparison,
                            &format!(
                                "Symbolic link → {}",
                                display_bytes(link.as_os_str().as_bytes())
                            ),
                        ));
                    }
                    if !meta.is_file()
                        || meta.len() > 2 * MIB as u64
                        || !entry.canonicalize()?.starts_with(root)
                    {
                        return Ok(Patch::unavailable(
                            comparison,
                            "Unsupported or oversized untracked path.",
                        ));
                    }
                    if meta.len() == 0 {
                        return Ok(Patch::unavailable(comparison, "New empty file"));
                    }
                    cmd.extend(args(&["--no-index", "--", "/dev/null"]));
                    no_index = true;
                } else {
                    cmd.push("--".into());
                }
                for affected in c.affected_paths() {
                    // Outside the index, Git reads a lone dash as standard input.
                    cmd.push(match affected.bytes() {
                        b"-" if no_index => "./-".into(),
                        path => OsStr::from_bytes(path).to_owned(),
                    });
                }
            }
            Comparison::Staged => cmd.extend(args(&["--cached", "--"])),
            Comparison::ReverseRoot(target) => {
                cmd[0] = "diff-tree".into();
                cmd.extend(args(&[
                    "--root",
                    "-R",
                    "--no-commit-id",
                    "-r",
                    "-p",
                    target.full(),
                    "--",
                ]));
            }
            Comparison::Commit { target, parent } => {
                if let Some(p) = parent {
                    cmd.extend(args(&[p.full(), target.full(), "--"]))
                } else {
                    cmd[0] = "diff-tree".into();
                    cmd.extend(args(&[
                        "--root",
                        "--no-commit-id",
                        "-r",
                        "-p",
                        target.full(),
                        "--",
                    ]));
                }
            }
        }
        if !matches!(comparison, Comparison::Change(_)) {
            let mut files = Files::default();
            self.stream_patch(root, &cmd, cancel, &mut |bytes| {
                files.feed(bytes);
                Ok(())
            })
            .await?;
            return Ok(files.finish(comparison));
        }
        let out = self.run(root, &cmd, &[], cancel, 2 * MIB + 1, true).await;
        let out = match out {
            Err(e) if e.is::<crate::runner::Limit>() => {
                return Ok(Patch::unavailable(
                    comparison,
                    "Diff exceeds 2 MiB. Open externally to inspect the complete file.",
                ));
            }
            other => other?,
        };
        let bytes = if no_index && out.code == Some(1) {
            out.bytes
        } else {
            out.success()?
        };
        Ok(Patch::parse(comparison, bytes))
    }

    pub async fn refs(&self, repo: &Checkout, cancel: &Cancellation) -> Result<Vec<Reference>> {
        Ok(self.reference_state(repo, cancel).await?.0)
    }
    pub(super) async fn reference_state(
        &self,
        repo: &Checkout,
        cancel: &Cancellation,
    ) -> Result<(Vec<Reference>, Option<[u8; 32]>)> {
        verify(repo)?;
        let data = self
            .read(
                &repo.root.canonical,
                &[
                    "for-each-ref",
                    "--format=%(objectname)%00%(*objectname)%00%(refname)%00%(symref)",
                    "refs/heads",
                    "refs/remotes",
                    "refs/tags",
                    "refs/replace",
                ],
                cancel,
            )
            .await?;
        let mut refs = Vec::new();
        let mut replacements = None;
        for row in data.split(|b| *b == b'\n').filter(|r| !r.is_empty()) {
            let fields: Vec<_> = row.split(|b| *b == 0).collect();
            ensure!(fields.len() == 4, "Malformed Git reference");
            if fields[2].starts_with(b"refs/replace/") {
                replacements
                    .get_or_insert_with(blake3::Hasher::new)
                    .update(row)
                    .update(b"\n");
                continue;
            }
            if !fields[3].is_empty() {
                continue;
            }
            let oid = Oid::parse(if fields[1].is_empty() {
                fields[0]
            } else {
                fields[1]
            })
            .context("Invalid ref tip")?;
            refs.push(Reference {
                object: Oid::parse(fields[0]).context("Invalid object id")?,
                tip: oid,
                name: fields[2].to_owned(),
            })
        }
        Ok((refs, replacements.map(|h| *h.finalize().as_bytes())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inspect;
    use arbor_fixtures::Fixture;

    #[tokio::test]
    async fn real_diffs_and_history_on_both_formats() {
        for format in ["sha1", "sha256"] {
            let f = Fixture::mixed(format);
            let runner = Runner::isolated(f.home()).unwrap();
            let c = Cancellation::default();
            let repo = inspect(&f.root).unwrap();
            let (status, ..) = runner.status(&repo, &c).await.unwrap();
            for change in &status.changes {
                let patch = runner
                    .patch(&repo, Comparison::Change(change.clone()), &c)
                    .await
                    .unwrap();
                assert!(patch.limitation.is_none(), "{patch:?}");
                assert_eq!(patch.added, 1, "{patch:?}");
                if change.path.display().ends_with("retry.rs") {
                    assert_eq!(
                        patch.text().contains("+log = true"),
                        change.side == Side::Unstaged
                    );
                }
            }
            let refs = runner.refs(&repo, &c).await.unwrap();
            assert_eq!(refs.len(), 2);
            let tips = refs.into_iter().map(|r| r.tip).collect::<Vec<_>>();
            let log = runner.history(&repo, &tips, 0, &c).await.unwrap();
            assert_eq!(log.len(), 1);
            let matches=runner.search_page(&repo,&tips,0,r#"author:"Jamie Lee" retry since:2025-12-31 until:2026-01-01 path:src/http/retry.rs"#,&c).await.unwrap();
            assert_eq!(matches.commits, log);
            let absent = runner
                .search_page(&repo, &tips, 0, "path:*.rs", &c)
                .await
                .unwrap();
            assert!(absent.commits.is_empty());
            assert!(
                runner
                    .search_page(&repo, &tips, 0, "path:../", &c)
                    .await
                    .is_err()
            );
            assert_eq!(log[0].subject, "Initial retry policy");
            let patch = runner
                .patch(
                    &repo,
                    Comparison::Commit {
                        target: log[0].id.clone(),
                        parent: None,
                    },
                    &c,
                )
                .await
                .unwrap();
            assert_eq!(patch.added, 4);
            assert!(
                runner
                    .history(&repo, &tips, 1, &c)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }
}
