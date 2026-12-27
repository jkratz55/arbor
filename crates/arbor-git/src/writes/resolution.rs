use super::files;
use super::*;
use arbor_domain::{
    Change,
    conflict::{Conflict, Proposal, Version, WholeChoice, WholeConflict},
};

pub(super) struct Saved {
    path: RepoPath,
    stamp: Option<crate::observation::Stamp>,
}

impl Runner {
    pub async fn whole_conflict(
        &self,
        s: &Snapshot,
        change: &Change,
        token: &Cancellation,
    ) -> Result<WholeConflict> {
        verify(&s.repo)?;
        ensure!(
            s.status.changes.contains(change)
                && change.side == Side::Conflict
                && !change.submodule
                && change.original.is_none(),
            "Choose an unresolved regular file."
        );
        let path = &change.path;
        let root = &s.repo.root.canonical;
        let name = OsStr::from_bytes(path.bytes());
        let stamp = disk(&s.repo, path)?;
        let file = root.join(name);
        let arbor_domain::Modes::Conflict(modes) = change.modes else {
            bail!("Missing stage modes.")
        };
        let data = match file.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            other => {
                let meta = other?;
                ensure!(
                    meta.is_file()
                        && meta.nlink() == 1
                        && meta.mode() & 0o7000 == 0
                        && meta.len() <= 8 * MIB as u64,
                    "Use an external tool for linked, special or oversized files."
                );
                let bytes = fs::read(&file)?;
                ensure!(bytes.len() <= 8 * MIB, "Working file changed.");
                Some((meta.mode(), bytes))
            }
        };
        let raw = self
            .read(
                root,
                &[
                    OsStr::new("ls-files"),
                    "-u".as_ref(),
                    "-z".as_ref(),
                    "--".as_ref(),
                    name,
                ],
                token,
            )
            .await?;
        let mut stages = [None, None, None];
        for row in raw.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let sep = row
                .iter()
                .position(|b| *b == b'\t')
                .context("Malformed stage")?;
            ensure!(&row[sep + 1..] == path.bytes(), "Multiple matching paths.");
            let mut parts = row[..sep].split(|b| *b == b' ');
            let bits = parts.next().context("Missing mode")?;
            let git_mode = match bits {
                b"100644" => 0o100644,
                b"100755" => 0o100755,
                _ => bail!("Use an external tool for type conflicts."),
            };
            let id = Oid::parse(parts.next().unwrap_or_default()).context("Invalid stage ID")?;
            let i = match parts.next() {
                Some(b"1") => 0,
                Some(b"2") => 1,
                Some(b"3") => 2,
                _ => bail!("Unexpected stage."),
            };
            ensure!(
                stages[i].is_none() && parts.next().is_none() && git_mode == modes[i],
                "Duplicate or malformed stage."
            );
            let bytes = self
                .run(
                    root,
                    &["--no-replace-objects", "cat-file", "blob", id.full()],
                    &[],
                    token,
                    8 * MIB,
                    true,
                )
                .await?
                .success()?;
            stages[i] = Some((id, bytes));
        }
        ensure!(
            stages.iter().flatten().count() >= 2
                && stages
                    .iter()
                    .enumerate()
                    .all(|(i, stage)| stage.is_some() == (modes[i] != 0)),
            "Ambiguous conflict. Inspect the file externally."
        );
        let attr = self
            .read(
                root,
                &[
                    OsStr::new("check-attr"),
                    "-z".as_ref(),
                    "merge".as_ref(),
                    "--".as_ref(),
                    name,
                ],
                token,
            )
            .await?;
        let external_only = !(attr.ends_with(b"\0unspecified\0")
            || attr.ends_with(b"\0text\0")
            || attr.ends_with(b"\0unset\0")
            || attr.ends_with(b"\0binary\0"));
        ensure!(disk(&s.repo, path)? == stamp, "Working file changed.");
        Ok(WholeConflict {
            stages,
            change: change.clone(),
            disk: data,
            stamp,
            external_only,
        })
    }
    pub async fn conflict(
        &self,
        s: &Snapshot,
        change: &Change,
        token: &Cancellation,
    ) -> Result<Conflict> {
        let file = self.whole_conflict(s, change, token).await?;
        self.text_conflict(s, &file, token).await
    }
    pub(crate) async fn text_conflict(
        &self,
        s: &Snapshot,
        file: &WholeConflict,
        token: &Cancellation,
    ) -> Result<Conflict> {
        let root = &s.repo.root.canonical;
        let change = &file.change;
        let stamp = file.stamp;
        let working = file
            .working()
            .context("Review the missing file separately.")?;
        ensure!(
            !file.external_only
                && working.bytes.len() <= 2 * MIB
                && matches!(change.modes,arbor_domain::Modes::Conflict([a,b,c,_]) if a==b && b==c && c==working.git_mode()),
            "Resolve the whole file."
        );
        let disk_text = std::str::from_utf8(working.bytes)?.to_owned();
        ensure!(!disk_text.contains(['\0', '\r']), "Unsupported encoding.");
        let mut sources = Vec::new();
        let mut ids = Vec::new();
        for entry in &file.stages {
            let (id, bytes) = entry.as_ref().context("Missing stage.")?;
            ensure!(bytes.len() <= 2 * MIB, "Oversized text stage.");
            let text = std::str::from_utf8(bytes)?;
            ensure!(
                !text.contains(['\r', '\0'])
                    && !text.contains("===============")
                    && !text.contains("Arbor-")
                    && (text.is_empty() || text.ends_with('\n')),
                "Unsupported markers or line endings."
            );
            sources.push(text.to_owned());
            ids.push(id.clone());
        }
        let stages: [Oid; 3] = ids
            .try_into()
            .map_err(|_| anyhow::anyhow!("Missing input."))?;
        let attr = self
            .read(
                root,
                &[
                    OsStr::new("check-attr"),
                    "-z".as_ref(),
                    "merge".as_ref(),
                    "--".as_ref(),
                    OsStr::from_bytes(change.path.bytes()),
                ],
                token,
            )
            .await?;
        ensure!(
            attr.ends_with(b"\0unspecified\0") || attr.ends_with(b"\0text\0"),
            "Whole-file merge required."
        );
        let output = self
            .run(
                root,
                &[
                    "merge-file",
                    "-p",
                    "--object-id",
                    "--diff3",
                    "--marker-size=15",
                    "-L",
                    "Arbor-left",
                    "-L",
                    "Arbor-base",
                    "-L",
                    "Arbor-right",
                    stages[1].full(),
                    stages[0].full(),
                    stages[2].full(),
                ],
                &[],
                token,
                2 * MIB,
                true,
            )
            .await?;
        let count = output
            .code
            .filter(|n| (0..127).contains(n))
            .context("Merge proposal unavailable.")? as usize;
        let proposal = Proposal::parse(std::str::from_utf8(&output.bytes)?, count)
            .context("Ambiguous conflict markers. Resolve externally.")?;
        Ok(Conflict {
            sources: sources
                .try_into()
                .map_err(|_| anyhow::anyhow!("Missing conflict input."))?,
            stages,
            change: change.clone(),
            disk: disk_text,
            stamp,
            proposal,
        })
    }
}
impl Transaction<'_> {
    pub(super) async fn resolve(&mut self, conflict: &Conflict, result: &str) -> Result<String> {
        let s = &self.plan.expected;
        let path = &conflict.change.path;
        ensure!(
            result.len() <= 2 * MIB && !result.contains(['\0', '\r']),
            "Unsupported result format."
        );
        self.check_filters(path).await?;
        ensure!(
            self.git.conflict(s, &conflict.change, &self.token).await? == *conflict,
            "Conflict or disk file changed. Reload before saving."
        );
        let dest = self.root().join(OsStr::from_bytes(path.bytes()));
        let mode = dest.symlink_metadata()?.mode();
        self.save_resolution(
            path,
            conflict.stamp,
            Some(Version {
                mode,
                bytes: conflict.disk.as_bytes(),
            }),
            Some(Version {
                mode,
                bytes: result.as_bytes(),
            }),
        )
        .await
    }
    pub(super) async fn resolve_file(
        &mut self,
        file: &WholeConflict,
        choice: WholeChoice,
    ) -> Result<String> {
        let path = &file.change.path;
        ensure!(
            match choice {
                WholeChoice::WorkingFile => file.working().is_some(),
                WholeChoice::KeepDeletion => file.working().is_none(),
                _ => !file.external_only,
            },
            "Use the configured merge tool for this file."
        );
        self.check_filters(path).await?;
        ensure!(
            self.git
                .whole_conflict(&self.plan.expected, &file.change, &self.token)
                .await?
                == *file,
            "Conflict inputs changed. Reload first."
        );
        self.save_resolution(path, file.stamp, file.working(), file.version(choice))
            .await
    }

    pub(super) async fn resolution_stop(
        &self,
        saved: &Saved,
        error: &anyhow::Error,
    ) -> arbor_app::operations::ResolutionStop {
        use arbor_app::operations::{ResolutionState, ResolutionStop};
        let path = OsStr::from_bytes(saved.path.bytes());
        let repo = &self.plan.expected.repo;
        // The working save and staging are separate writes. A command can
        // fail even after it removed the unmerged entries. Never infer
        // unresolved status from an exit code or a missing status snapshot.
        let unresolved = verify(repo).is_ok()
            && self
                .git
                .read(
                    self.root(),
                    &[
                        OsStr::new("ls-files"),
                        "--unmerged".as_ref(),
                        "-z".as_ref(),
                        "--".as_ref(),
                        path,
                    ],
                    &Cancellation::default(),
                )
                .await
                .is_ok_and(|rows| {
                    rows.ends_with(&[0])
                        && rows.split_inclusive(|b| *b == 0).all(|row| {
                            row.split_once(|b| *b == b'\t').is_some_and(|(_, name)| {
                                name.strip_suffix(&[0]) == Some(saved.path.bytes())
                            })
                        })
                });
        let state = if verify(repo).is_err()
            || !crate::observation::stamp(&self.root().join(path))
                .is_ok_and(|now| now == saved.stamp)
        {
            ResolutionState::DiskChanged
        } else if unresolved {
            ResolutionState::Unresolved
        } else {
            ResolutionState::Unconfirmed
        };
        ResolutionStop {
            state,
            id: self.id,
            reason: error.to_string(),
        }
    }

    /// Predict the exact complete listing by replacing the unmerged rows
    /// in place, including flags, stage zero and the NUL separator. Rows can
    /// split across reads. Never discard the selected path from verification.
    async fn resolved_index(
        &self,
        path: &RepoPath,
        replacement: Option<&[u8]>,
    ) -> Result<[u8; 32]> {
        let mut all = blake3::Hasher::new();
        let mut proposed = blake3::Hasher::new();
        let mut found = false;
        let mut row = Vec::new();
        self.git
            .stream_listing(self.root(), &self.token, &mut |bytes| {
                all.update(bytes);
                for chunk in bytes.split_inclusive(|b| *b == 0) {
                    ensure!(row.len() + chunk.len() <= MIB, "Oversized index record.");
                    row.extend_from_slice(chunk);
                    if row.last() == Some(&0) {
                        let tab = row
                            .iter()
                            .position(|b| *b == b'\t')
                            .context("Malformed index entry.")?;
                        if &row[tab + 1..row.len() - 1] != path.bytes() {
                            proposed.update(&row);
                        } else {
                            ensure!(
                                matches!(row[..tab].last(), Some(b'1'..=b'3')),
                                "The selected conflict changed."
                            );
                            if !found && let Some(record) = replacement {
                                proposed.update(record);
                            }
                            found = true;
                        }
                        row.clear();
                    }
                }
                Ok(())
            })
            .await?;
        ensure!(
            found && row.is_empty() && all.finalize().as_bytes() == &self.plan.expected.index,
            "Index changed. Inspect before continuing."
        );
        Ok(*proposed.finalize().as_bytes())
    }

    async fn save_resolution(
        &mut self,
        path: &RepoPath,
        stamp: [u8; 32],
        original: Option<Version<'_>>,
        result: Option<Version<'_>>,
    ) -> Result<String> {
        let dest = self.root().join(OsStr::from_bytes(path.bytes()));
        if let Some(old) = original {
            #[cfg(any(target_vendor = "apple", target_os = "linux"))]
            if original != result {
                ensure!(
                    files::plain_metadata(&dest),
                    "Extended attributes require external resolution. Edit the file externally, refresh and mark it resolved."
                );
            }
            self.protect_file(path, old.mode, old.bytes)?;
        } else if result.is_some() {
            ensure!(
                dest.parent().is_some_and(Path::is_dir),
                "Restore the parent folder externally and refresh."
            );
        }
        self.ready().await?;
        let repo = &self.plan.expected.repo;
        ensure!(
            disk(repo, path)? == stamp,
            "Disk changed. Reload before saving."
        );
        if original != result {
            files::replace_checked(repo, path, original, result)?;
        }
        let matches_disk = || files::matches_version(repo, path, result);
        let saved = Saved {
            path: path.clone(),
            stamp: crate::observation::stamp(&dest)?,
        };
        ensure!(
            matches_disk(),
            "Check the current conflict state. The working file changed during the save."
        );
        self.saved_resolution = Some(saved);
        // Never stage a replacement that arrived between review and Git's
        // index lock. Feed Git only the reviewed bytes and explicit mode.
        let mut resolved = None;
        let mut input = if let Some(v) = result {
            let raw = self.run(&["hash-object", "-w", "--stdin"], v.bytes).await?;
            let id = Oid::parse(raw.trim_ascii()).context("Invalid result object.")?;
            let mut record = format!("H {:06o} {} 0\t", v.git_mode(), id.full()).into_bytes();
            record.extend_from_slice(path.bytes());
            record.push(0);
            resolved = Some(record);
            format!("{:06o} {}\t", v.git_mode(), id.full()).into_bytes()
        } else {
            let size = match self
                .read(&["rev-parse", "--show-object-format"])
                .await?
                .trim_ascii()
            {
                b"sha1" => 40,
                b"sha256" => 64,
                _ => bail!("Unknown Git object format."),
            };
            format!("0 {}\t", "0".repeat(size)).into_bytes()
        };
        input.extend_from_slice(path.bytes());
        input.push(0);
        let guard = crate::runner::IndexGuard::capture(repo)?;
        let expected = self.resolved_index(path, resolved.as_deref()).await?;
        self.verify_backups(&self.token)
            .await
            .context("The private backup changed. Review the saved file on disk before staging.")?;
        ensure!(matches_disk(), "Disk changed before staging.");
        self.git
            .update_index(guard, &input, &self.token)
            .await
            .context("Git did not confirm the index update.")?;
        let published = stage::Published::capture(repo, std::iter::once(path))?;
        let row = self
            .read(&[
                OsStr::new("ls-files"),
                "--stage".as_ref(),
                "-z".as_ref(),
                "--".as_ref(),
                OsStr::from_bytes(path.bytes()),
            ])
            .await?;
        if let Some(result) = result {
            let tab = row
                .iter()
                .position(|b| *b == b'\t')
                .context("Missing resolved index entry.")?;
            let mut parts = row[..tab].split(|b| *b == b' ');
            let expected = if result.git_mode() == 0o100755 {
                b"100755"
            } else {
                b"100644"
            };
            ensure!(
                parts.next() == Some(&expected[..]),
                "Resolved mode changed. Inspect the index."
            );
            let id =
                Oid::parse(parts.next().unwrap_or_default()).context("Invalid resolved blob.")?;
            ensure!(
                parts.next() == Some(b"0".as_slice())
                    && parts.next().is_none()
                    && row[tab + 1..].strip_suffix(&[0]) == Some(path.bytes())
                    && self.read(&["cat-file", "blob", id.full()]).await? == result.bytes,
                "Index differs from the result. Inspect before continuing."
            );
        } else {
            ensure!(
                row.is_empty(),
                "The deletion was not staged. Inspect the file."
            )
        }
        let now = self.current().await?;
        published.check(&self.plan.expected, &now, &expected)?;
        ensure!(
            !now.status
                .changes
                .iter()
                .any(|c| c.path == *path && c.side == Side::Conflict)
                && matches_disk(),
            "Check the current conflict state."
        );
        self.published_index = Some((published, expected));
        Ok(format!(
            "Resolved {}. No sequence continued automatically.",
            path.display()
        ))
    }
}
