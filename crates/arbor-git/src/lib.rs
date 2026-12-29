#![deny(unsafe_code)]
#![cfg(unix)]
mod aliases;
pub mod editor;
mod handoff;
mod history;
mod observation;
mod reads;
mod ref_review;
mod runner;
mod setup;
mod shallow;
mod special;
mod status;
mod trace;
mod writes;
use anyhow::{Context, Result, bail, ensure};
use arbor_app::{Answer, Cancellation, GitRead, Query};
use arbor_domain::{Checkout, FileIdentity, Snapshot};
pub use runner::Runner;
use std::{
    fs,
    io::Read,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::Arc,
};

pub fn identity(path: &Path) -> Result<FileIdentity> {
    let canonical = path.canonicalize().context("Cannot locate folder")?;
    let meta = canonical.metadata()?;
    ensure!(meta.is_dir(), "Expected a directory");
    Ok(FileIdentity {
        canonical,
        device: meta.dev(),
        inode: meta.ino(),
    })
}

fn pointer(file: &Path, prefix: &[u8]) -> Result<PathBuf> {
    let meta = fs::symlink_metadata(file)?;
    ensure!(
        meta.is_file() && meta.len() < 16384,
        "Invalid Git directory pointer"
    );
    let mut bytes = Vec::new();
    fs::File::open(file)?.take(16384).read_to_end(&mut bytes)?;
    let bytes = bytes
        .strip_prefix(prefix)
        .context("Invalid Git pointer prefix")?;
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    ensure!(
        !bytes.is_empty() && !bytes.contains(&0) && !bytes.contains(&b'\n'),
        "Invalid Git directory path"
    );
    Ok(file
        .parent()
        .context("Invalid pointer location")?
        .join(std::ffi::OsStr::from_bytes(bytes)))
}

/// Filesystem-only discovery. In particular, do not run Git, filters or hooks until approved.
pub fn inspect(path: &Path) -> Result<Checkout> {
    discover(&identity(path).context("Folder is missing or inaccessible")?)?
        .context("No Git repository found. Choose another folder or create a repository.")
}

// A dangling metadata link is still a directory entry. It must not select
// an ancestor or silently make a linked checkout look independent.
fn entry_present(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).context("Cannot inspect Git metadata"),
    }
}

// A partially present bare repository must not be treated as a new
// project or skipped on the way to an enclosing working tree.
fn bare_metadata(dir: &Path) -> Result<bool> {
    let head = entry_present(&dir.join("HEAD"))?;
    let objects = entry_present(&dir.join("objects"))?;
    if head {
        return Ok(objects || entry_present(&dir.join("refs"))?);
    }
    Ok(objects && entry_present(&dir.join("refs"))? && entry_present(&dir.join("config"))?)
}

fn discover(selected: &FileIdentity) -> Result<Option<Checkout>> {
    for candidate in selected.canonical.ancestors() {
        let dot = candidate.join(".git");
        let (git, bare) = if entry_present(&dot)? {
            (
                if dot.is_dir() {
                    dot
                } else {
                    pointer(&dot, b"gitdir: ")?
                },
                false,
            )
        } else if bare_metadata(candidate)? {
            ensure!(
                candidate.join("objects").is_dir() && candidate.join("refs").is_dir(),
                "Incomplete bare repository. Check the objects and refs directories."
            );
            (candidate.to_path_buf(), true)
        } else {
            continue;
        };
        let git_dir = identity(&git)?;
        ensure!(
            git_dir.canonical.join("HEAD").is_file(),
            "Git HEAD is unavailable"
        );
        let common_file = git_dir.canonical.join("commondir");
        let common = if entry_present(&common_file)? {
            identity(&pointer(&common_file, b"")?)?
        } else {
            git_dir.clone()
        };
        return Ok(Some(Checkout {
            root: identity(candidate)?,
            git_dir,
            common,
            bare,
        }));
    }
    Ok(None)
}

pub fn verify(repo: &Checkout) -> Result<()> {
    ensure!(
        &inspect(&repo.root.canonical)? == repo,
        "Repository identity changed. Reopen to verify trust."
    );
    Ok(())
}

/// Git leaves a format placeholder as it is, or prints nothing, for a commit
/// whose date it cannot represent.
fn date(value: &[u8]) -> String {
    if value.is_empty() || value.starts_with(b"%") {
        "Invalid date".into()
    } else {
        arbor_domain::display_bytes(value)
    }
}

impl Runner {
    async fn commit_info(
        &self,
        repo: &Checkout,
        id: arbor_domain::Oid,
        cancel: &Cancellation,
    ) -> Result<arbor_domain::history::CommitInfo> {
        verify(repo)?;
        let boundaries = shallow::Boundaries::read(repo)?;
        let bytes = self
            .run(
                &repo.root.canonical,
                &[
                    "show",
                    "-s",
                    "--no-notes",
                    "--no-show-signature",
                    "--encoding=UTF-8",
                    "--format=%H%x00%P%x00%an <%ae>%x00%aI%x00%cn <%ce>%x00%cI%x00%B",
                    id.full(),
                    "--",
                ],
                &[],
                cancel,
                runner::MIB,
                true,
            )
            .await?
            .success()?;
        let mut parts = bytes.splitn(7, |b| *b == 0);
        ensure!(
            parts.next() == Some(id.full().as_bytes()),
            "Unexpected commit in inspector."
        );
        let mut next = || parts.next().context("Incomplete commit information");
        let parents = next()?
            .split(|b| *b == b' ')
            .filter(|field| !field.is_empty())
            .map(|field| arbor_domain::Oid::parse(field).context("Invalid parent ID"))
            .collect::<Result<Vec<_>>>()?;
        let author = arbor_domain::display_bytes(next()?);
        let authored = date(next()?);
        let committer = arbor_domain::display_bytes(next()?);
        let committed = date(next()?);
        let message = next()?
            .split(|b| *b == b'\n')
            .map(arbor_domain::display_bytes)
            .collect::<Vec<_>>()
            .join("\n")
            .trim_end_matches('\n')
            .to_owned();
        boundaries.check()?;
        Ok(arbor_domain::history::CommitInfo {
            shallow: boundaries.contains(&id),
            parents,
            id,
            author,
            authored,
            committer,
            committed,
            message,
        })
    }
}

impl GitRead for Runner {
    async fn save_times(&self, repo: &Checkout, cancel: &Cancellation) -> bool {
        let dir = &repo.git_dir.canonical;
        let index = || observation::stamp(&dir.join("index")).ok().flatten();
        let locked = || entry_present(&dir.join("index.lock")).unwrap_or(true);
        // Git saves nothing if someone else changed the index meanwhile. All
        // is saved once a run finds nothing left to write.
        for _ in 0..3 {
            let before = index();
            if before.is_none() || locked() || self.refresh_index(repo, cancel).await.is_err() {
                return false;
            }
            if index() == before {
                return !locked();
            }
        }
        false
    }
    async fn recorded_setup(
        &self,
        review: arbor_app::SetupReview,
        branch: String,
        cancel: Cancellation,
        store: Arc<dyn arbor_app::store::Store>,
    ) -> Result<Checkout> {
        self.setup_inner(review, &branch, &cancel, Some(store))
            .await
    }
    fn restore_preview(
        &self,
        s: &Snapshot,
        record: &arbor_app::operations::Archive,
    ) -> Option<(u32, Vec<u8>)> {
        writes::restore_preview(s, record)
    }
    fn verify_checkout(&self, repo: &Checkout) -> Result<()> {
        verify(repo)
    }
    fn config_paths(&self) -> Vec<PathBuf> {
        self.configuration_files()
    }
    async fn removal_issue(&self, s: &Snapshot, cancel: &Cancellation) -> Option<&'static str> {
        let Some(arbor_domain::Head::Attached(branch, tip)) = &s.status.head else {
            return None;
        };
        writes::removal::administration(self, &s.repo, branch, tip, cancel)
            .await
            .err()
            .map(|_| writes::removal::PRIVATE)
    }
    async fn recovery_refs(
        &self,
        repo: &Checkout,
        cancel: &Cancellation,
    ) -> Result<arbor_app::operations::RecoveryRefs> {
        use arbor_app::operations::RecoveryTarget;
        verify(repo)?;
        let rows = self
            .read(
                &repo.root.canonical,
                &[
                    "for-each-ref",
                    "--format=%(refname)%00%(objectname)%00%(symref)",
                    "refs/arbor/recovery/",
                ],
                cancel,
            )
            .await?;
        let mut refs = std::collections::BTreeMap::new();
        for row in rows.split(|&b| b == b'\n').filter(|r| !r.is_empty()) {
            let mut fields = row.split(|&b| b == 0);
            let name = fields.next().context("Missing protection name")?;
            let id = arbor_domain::Oid::parse(fields.next().context("Missing saved object")?)
                .context("Invalid saved object")?;
            let target = match fields.next().context("Incomplete recovery ref")? {
                [] => RecoveryTarget::Direct(id),
                _ => RecoveryTarget::Symbolic,
            };
            ensure!(
                fields.next().is_none()
                    && name.starts_with(b"refs/arbor/recovery/")
                    && refs.insert(name.to_vec(), target).is_none(),
                "Malformed or duplicate recovery ref"
            );
        }
        Ok(refs)
    }

    async fn read(&self, query: Query, cancel: Cancellation) -> Result<Answer> {
        // Keep the configured history graph, parent comparisons and file
        // traces together. Other queries can authorize writes, including
        // remote comparisons and replay previews. Use the writer's view.
        match &query {
            Query::History(..)
            | Query::CommitInfo(..)
            | Query::Message(..)
            | Query::Files(..)
            | Query::Trace(..)
            | Query::SinceFork(..)
            | Query::HistoryComparison(..)
            | Query::HistoryPatch(..) => Box::pin(self.answer(query, cancel)).await,
            _ => Box::pin(self.stored_objects().answer(query, cancel)).await,
        }
    }
}
impl Runner {
    async fn answer(&self, query: Query, cancel: Cancellation) -> Result<Answer> {
        match query {
            Query::InspectBranch(s, name) => {
                let review = self.branch_review(&s, &name, &cancel).await?;
                Ok(Answer::BranchReview(s, Box::new(review)))
            }
            Query::InspectProtection(s, source) => {
                let subject = self.protection_subject(&s.repo, &source, &cancel).await?;
                Ok(Answer::Protection(s, source, subject))
            }
            Query::InspectTag(s, name) => {
                let review = self.tag_review(&s, &name, &cancel).await?;
                Ok(Answer::TagReview(s, Box::new(review)))
            }
            Query::ChangeReview(s, kind, target) => {
                let review = self.change_review(&s, kind, &target, &cancel).await?;
                Ok(Answer::ChangeReview(s, Arc::new(review)))
            }
            Query::MergeReview(s, target, message) => {
                let info = self.merge_review(&s, &target, &message, &cancel).await?;
                Ok(Answer::MergeReview(s, Arc::new(info)))
            }
            Query::Observe(s, remote, url, dest) => {
                let tip = self
                    .observe_push_ref(&s, &remote, &url, &dest, &cancel)
                    .await?;
                let source = s.status.head.as_ref().and_then(arbor_domain::Head::oid);
                let matching = if tip.is_some() && tip.as_ref() == source {
                    "Matches the checked out commit."
                } else {
                    "Fetch and compare before deciding whether to retry."
                };
                let observed = tip
                    .as_ref()
                    .map_or("Not advertised by the remote", arbor_domain::Oid::full);
                Ok(Answer::Observation(format!(
                    "{url}\n{}\n{observed}\n\n{matching}\nThis manual lookup leaves Activity and tracking refs unchanged.",
                    arbor_domain::display_bytes(dest.as_bytes())
                )))
            }
            Query::CheckPublication(s, check) => {
                let tip = self
                    .observe_push_ref(
                        &s,
                        &check.remote,
                        &check.url,
                        &check.sent.destination,
                        &cancel,
                    )
                    .await?;
                Ok(Answer::RemoteTip(tip))
            }
            Query::VerifyHosts(s) => {
                // A different unsupported remote must not hide a valid receipt.
                verify(&s.repo)?;
                let names = self
                    .read(&s.repo.root.canonical, &["remote"], &cancel)
                    .await?;
                let mut hosts = vec![];
                for name in names.split(|b| *b == b'\n').filter(|name| !name.is_empty()) {
                    ensure!(!cancel.canceled(), "Canceled remote lookup.");
                    let Ok(name) = std::str::from_utf8(name) else {
                        continue;
                    };
                    let remote = name.to_owned();
                    if let Ok(url) = self.transport_url(&s, &remote, true, &cancel).await {
                        hosts.push((remote, url))
                    }
                }
                ensure!(
                    !hosts.is_empty(),
                    "No supported push endpoints. Check Remotes."
                );
                Ok(Answer::VerifyHosts(s, hosts))
            }
            Query::PushHosts(s, name, id) => {
                let mut hosts = vec![];
                let (list, _) = self.remote_list(&s.repo, &cancel).await?;
                for entry in list {
                    ensure!(!cancel.canceled(), "Canceled remote lookup.");
                    let remote = entry.name;
                    if let Ok(url) = self.transport_url(&s, &remote, true, &cancel).await {
                        hosts.push((remote, url))
                    }
                }
                ensure!(
                    !hosts.is_empty(),
                    "No supported push endpoints. Check Remotes."
                );
                Ok(Answer::PushHosts(s, name, id, hosts))
            }
            Query::Excerpt(plan) => {
                let arbor_app::operations::Action::Stage { patch, selection } = &plan.action else {
                    bail!("Expected staging")
                };
                let arbor_domain::patch::Comparison::Change(c) = &patch.comparison else {
                    bail!("Expected file")
                };
                let s = &plan.expected;
                ensure!(
                    self.snapshot(s.repo.clone(), &cancel).await? == **s,
                    "Refresh before continuing."
                );
                ensure!(
                    s.status.changes.contains(c),
                    "The file no longer matches this preview."
                );
                if let Some(reason) = s.features.stage_limit(c, true) {
                    bail!("{reason}")
                }
                let fresh = self
                    .patch(&s.repo, patch.comparison.clone(), &cancel)
                    .await?;
                ensure!(
                    fresh.disk.is_some() && fresh == **patch,
                    "File changed. Review the new diff."
                );
                let mut name = std::ffi::OsString::from(":0:");
                name.push(std::ffi::OsStr::from_bytes(c.path.bytes()));
                let args: [&std::ffi::OsStr; 3] =
                    ["cat-file".as_ref(), "blob".as_ref(), name.as_ref()];
                let source = self.read(&s.repo.root.canonical, &args, &cancel).await?;
                let change = patch
                    .selected(&source, selection)
                    .context("This selection cannot be staged safely.")?;
                Ok(Answer::Excerpt(plan, String::from_utf8(change.desired)?))
            }
            Query::ModuleInfo(s, path) => {
                use arbor_app::ModuleState;
                ensure!(
                    s.features.modules.contains_key(&path) && !s.repo.bare,
                    "Select an indexed submodule."
                );
                ensure!(
                    self.snapshot(s.repo.clone(), &cancel).await? == *s,
                    "Repository changed. Refresh the submodule list."
                );
                let state = special::module_checkout(&s.repo, &path)?
                    .map_or(ModuleState::Missing, |child| {
                        ModuleState::NeedsTrust(Arc::new(child))
                    });
                Ok(Answer::ModuleInfo(s, path, state))
            }
            Query::Batch(s, changes) => {
                ensure!(
                    (1..=100).contains(&changes.len()),
                    "Select 1 to 100 visible files using the filter."
                );
                let mut patches = vec![];
                let mut total = 0;
                for c in changes {
                    if let Some(reason) = s.features.stage_limit(&c, false) {
                        bail!("{} · {reason}", c.path.display());
                    }
                    let p = self
                        .patch(&s.repo, arbor_domain::patch::Comparison::Change(c), &cancel)
                        .await?;
                    total += p.raw.len();
                    ensure!(
                        total <= 16 * runner::MIB,
                        "Narrow the selection to keep previews under 16 MiB."
                    );
                    patches.push(Arc::new(p));
                }
                Ok(Answer::Batch(s, patches))
            }
            Query::ReviewCopy(..) | Query::Audit(..) | Query::Archives(..) => {
                bail!("Storage request sent to Git")
            }
            Query::Inspection(s, p) => {
                let review = self.inspect_replace(&s, &p, &cancel).await?;
                Ok(Answer::InspectedRemote(s, p, review))
            }
            Query::Series(s, id) => {
                let series = self.series(&s, &id, &cancel).await?;
                let evidence = self
                    .rewrite_evidence(&s, &series.original[0], &cancel)
                    .await?;
                Ok(Answer::Series(s, series, evidence))
            }
            Query::TestRemote(s, entry, push) => {
                let url = self.transport_url(&s, &entry.name, push, &cancel).await?;
                ensure!(
                    entry.url(push) == url,
                    "Address changed. Review the remote again."
                );
                let reply = self
                    .read(
                        &s.repo.root.canonical,
                        &["ls-remote", "--", &url, "HEAD"],
                        &cancel,
                    )
                    .await?;
                let state = if reply.is_empty() {
                    "No default tip advertised.".to_owned()
                } else {
                    let raw = reply
                        .strip_suffix(b"\tHEAD\n")
                        .context("Unexpected remote response.")?;
                    let id = arbor_domain::Oid::parse(raw).context("Invalid remote tip.")?;
                    format!("HEAD   {}", id.full())
                };
                Ok(Answer::Observation(format!(
                    "Connected to {url}\n{state}\n\nRead access checked. No refs updated. Push permissions are untested."
                )))
            }
            Query::RemoteList(s) => {
                let (list, unsupported) = self.remote_list(&s.repo, &cancel).await?;
                Ok(Answer::RemoteList(s, list, unsupported))
            }
            Query::OpenFile(repo, change, tool) => {
                let file = handoff::working_file(&repo, &change)?;
                Ok(Answer::OpenFile(repo, change, tool, file))
            }
            Query::Files(repo, id, blame) => {
                verify(&repo)?;
                let files = self
                    .read(
                        &repo.root.canonical,
                        &["ls-tree", "--name-only", "-r", "-z", id.full()],
                        &cancel,
                    )
                    .await?;
                let mut names = Vec::new();
                for raw in files.split_inclusive(|b| *b == 0) {
                    if names.len().is_multiple_of(256) && cancel.canceled() {
                        anyhow::bail!("Canceled path listing")
                    }
                    if names.len() >= 1_000_000 {
                        anyhow::bail!(
                            "Tree exceeds the one million path limit. Choose a file from Changes or use Git."
                        )
                    }
                    names.push(
                        arbor_domain::RepoPath::new(
                            raw.strip_suffix(&[0])
                                .ok_or_else(|| anyhow::anyhow!("Incomplete Git tree listing"))?,
                        )
                        .ok_or_else(|| {
                            anyhow::anyhow!("Unable to display one of the tree paths safely.")
                        })?,
                    );
                }
                Ok(Answer::Files(id, names, blame))
            }
            Query::CommitInfo(repo, id) | Query::StoredCommit(repo, id) => Ok(Answer::CommitInfo(
                self.commit_info(&repo, id, &cancel).await?,
            )),
            Query::Message(repo, id) | Query::StoredMessage(repo, id) => {
                verify(&repo)?;
                let bytes = self
                    .read(
                        &repo.root.canonical,
                        &[
                            "show",
                            "-s",
                            "--no-show-signature",
                            "--format=%H%n%an <%ae>%n%aI%n%n%B",
                            id.full(),
                        ],
                        &cancel,
                    )
                    .await?;
                let body = bytes
                    .split(|b| *b == b'\n')
                    .map(arbor_domain::display_bytes)
                    .collect::<Vec<_>>()
                    .join("\n");
                Ok(Answer::Message(format!("Commit {}", id.short()), body))
            }
            Query::Trace(repo, request) => {
                Ok(Answer::Trace(self.trace(&repo, request, &cancel).await?))
            }
            Query::Settings(s) => {
                let values = self.settings(&s.repo, &cancel).await?;
                Ok(Answer::Settings(s, values))
            }
            Query::Amend(s) => {
                verify(&s.repo)?;
                let id = s
                    .status
                    .head
                    .as_ref()
                    .and_then(arbor_domain::Head::oid)
                    .context("Make a commit first.")?;
                let evidence = self.rewrite_evidence(&s, id, &cancel).await?;
                let message = String::from_utf8(
                    self.read(
                        &s.repo.root.canonical,
                        &[
                            "show",
                            "--no-show-signature",
                            "-s",
                            "--format=%B",
                            id.full(),
                        ],
                        &cancel,
                    )
                    .await?,
                )?;
                let patch = self
                    .patch(&s.repo, arbor_domain::patch::Comparison::Staged, &cancel)
                    .await?;
                Ok(Answer::Amend(s, message, Arc::new(patch), evidence))
            }
            Query::Remotes(s, kind) => {
                verify(&s.repo)?;
                let names = self
                    .read(&s.repo.root.canonical, &["remote"], &cancel)
                    .await?;
                Ok(Answer::Remotes(
                    s,
                    kind,
                    std::str::from_utf8(&names)?
                        .lines()
                        .map(str::to_owned)
                        .collect(),
                ))
            }
            Query::Prepare(s, kind, name, target) => {
                let plan = self
                    .prepare_target(&s, kind, &name, target.as_deref(), &cancel)
                    .await?;
                Ok(Answer::Prepared(s, plan))
            }
            Query::SinceFork(repo, left, target) => {
                let base = self.fork_point(&repo, &left, &target, &cancel).await?;
                Ok(Answer::Preview(Arc::new(
                    self.patch(
                        &repo,
                        arbor_domain::patch::Comparison::Commit {
                            target,
                            parent: Some(base),
                        },
                        &cancel,
                    )
                    .await?,
                )))
            }
            Query::Preview(repo, cmp) | Query::HistoryComparison(repo, cmp) => Ok(Answer::Preview(
                Arc::new(self.patch(&repo, cmp, &cancel).await?),
            )),
            Query::Conflict(s, c) => {
                let file = self
                    .whole_conflict(&s, &c, &cancel)
                    .await
                    .with_context(|| {
                        format!(
                            "Resolve {} with an external tool and refresh Arbor.",
                            c.path.display()
                        )
                    })?;
                match self.text_conflict(&s, &file, &cancel).await {
                    Ok(conflict) => Ok(Answer::Conflict(s, Arc::new(conflict))),
                    Err(reason) if !cancel.canceled() => {
                        Ok(Answer::WholeConflict(s, Arc::new(file), reason.to_string()))
                    }
                    Err(e) => Err(e),
                }
            }
            Query::Trees(repo) => Ok(Answer::Trees(self.trees(&repo, &cancel).await?)),
            Query::ReviewStashApply(s, item, extras) => {
                let review = self.stash_apply_review(&s, &item, &cancel).await?;
                Ok(Answer::ReviewedStashApply(s, Arc::new(review), extras))
            }
            Query::StashPreview(s, msg, untracked) => {
                let preview = self
                    .stash_preview(s.clone(), msg, untracked, &cancel)
                    .await?;
                Ok(Answer::StashPreview(s, preview))
            }
            Query::Stashes(repo) => Ok(Answer::Stashes(self.stashes(&repo, &cancel).await?)),
            Query::ReviewFolder(requested, expected) => {
                ensure!(
                    identity(&requested)? == expected,
                    "The selected folder changed. Open it again."
                );
                let review = self
                    .review_setup(&expected.canonical, None, true, &cancel)
                    .await?;
                ensure!(
                    review.existing.as_ref() == Some(&expected)
                        && identity(&requested)? == expected,
                    "The selected folder changed. Open it again."
                );
                Ok(Answer::SetupReview(review))
            }
            Query::ReviewSetup {
                destination,
                source,
                existing,
            } => Ok(Answer::SetupReview(
                self.review_setup(&destination, source.as_deref(), existing, &cancel)
                    .await?,
            )),
            Query::Setup(review, branch) => Ok(Answer::Inspected(Arc::new(
                self.setup_reviewed(review, &branch, &cancel).await?,
            ))),
            Query::SetupNotices(..)
            | Query::VerifySetup(..)
            | Query::TreeInfo(..)
            | Query::SaveBackup(..)
            | Query::SaveResolution(..)
            | Query::FilterFiles(..)
            | Query::PublicationTarget(..)
            | Query::DraftPolicy(..)
            | Query::ReviewDraft(..)
            | Query::Draft(..)
            | Query::Local(_)
            | Query::Write(_)
            | Query::Export(..) => {
                bail!("Storage request sent to Git")
            }
            Query::HistoryPatch(repo, cmp) => Ok(Answer::Patch(Arc::new(
                self.patch(&repo, cmp, &cancel).await?,
            ))),
            Query::Patch(repo, cmp, options) => Ok(Answer::Patch(Arc::new(
                self.display_patch(&repo, cmp, options, &cancel).await?,
            ))),
            Query::History(repo, tips, skip, query) => Ok(Answer::History(
                self.search_page(&repo, &tips, skip, &query, &cancel)
                    .await?,
                skip,
            )),
            Query::Probe => Ok(Answer::Version(self.version(&cancel).await?)),
            Query::Inspect(path) => {
                let selected = identity(&path).context("Choose an accessible folder.")?;
                let Some(repo) = discover(&selected)? else {
                    return Ok(Answer::Unversioned(path, selected));
                };
                // Probe from / without loading configuration from the selected checkout.
                self.version(&cancel).await?;
                Ok(Answer::Inspected(Arc::new(repo)))
            }
            Query::Rescan(repo, refresh) => {
                self.untracked.forget(&repo);
                if refresh {
                    self.refresh_index(&repo, &cancel).await?;
                }
                Ok(Answer::Status(Arc::new(
                    self.snapshot(repo, &cancel).await?,
                )))
            }
            Query::Status(repo) => Ok(Answer::Status(Arc::new(
                self.snapshot(repo, &cancel).await?,
            ))),
            Query::Activity(s, siblings) => {
                let repo = &s.repo;
                verify(repo)?;
                let mut items = Vec::new();
                let mut reflog_missing = false;
                // Before the first commit there is no HEAD to look up.
                if s.status.head.as_ref().and_then(|h| h.oid()).is_some() {
                    let data = self
                        .read(
                            &repo.root.canonical,
                            &[
                                "reflog",
                                "show",
                                "--format=%H%x00%gs",
                                "-n",
                                "100",
                                "HEAD",
                                "--",
                            ],
                            &cancel,
                        )
                        .await;
                    ensure!(!cancel.canceled(), "Canceled");
                    reflog_missing = data.is_err();
                    for row in data.unwrap_or_default().split(|b| *b == b'\n') {
                        if let Some((oid, subject)) =
                            row.splitn(2, |b| *b == 0).collect::<Vec<_>>().split_first()
                            && let Some(oid) = arbor_domain::Oid::parse(oid)
                            && let Some(label) = subject.first()
                        {
                            let text = arbor_domain::display_bytes(label);
                            let lower = text.to_ascii_lowercase();
                            let hide = [
                                "//",
                                "authorization",
                                "password",
                                "token=",
                                "bearer ",
                                "secret=",
                                "access_key",
                                "git@",
                            ]
                            .iter()
                            .any(|part| lower.contains(part));
                            items.push((
                                oid,
                                if hide {
                                    "Reflog message hidden because it may contain credentials"
                                        .to_string()
                                } else {
                                    text
                                },
                            ));
                        }
                    }
                }
                let checked = self
                    .snapshot(repo.clone(), &cancel)
                    .await
                    .is_ok_and(|now| now == *s)
                    .then(|| s.clone());
                let undo_parent = if let Some(arbor_domain::Head::Attached(_, id)) = &s.status.head
                    && s.operation == arbor_domain::Operation::Idle
                    && !s.repo.bare
                    && s.status.upstream.is_none()
                    && !s.refs.iter().any(|r| r.name.starts_with(b"refs/remotes/"))
                    && s.status
                        .changes
                        .iter()
                        .all(|c| c.side == arbor_domain::Side::Unstaged)
                    && self
                        .read(&repo.root.canonical, &["remote"], &cancel)
                        .await
                        .is_ok_and(|v| v.is_empty())
                    && checked.is_some()
                {
                    self.read(
                        &repo.root.canonical,
                        &["show", "-s", "--format=%P", id.full()],
                        &cancel,
                    )
                    .await
                    .ok()
                    .and_then(|v| arbor_domain::Oid::parse(v.trim_ascii()))
                } else {
                    None
                };
                Ok(Answer::Activity(arbor_app::operations::ActivityLog {
                    checked,
                    entries: vec![],
                    reflog: items,
                    reflog_missing,
                    siblings,
                    undo_parent,
                }))
            }
        }
    }
}
/// On a disk that ignores letter case, HEAD can spell its branch differently
/// from the file that holds it, as after `git checkout MAIN`. Every other
/// check knows the branch by the name that Git lists.
pub(crate) fn stored_spelling(
    name: &mut Vec<u8>,
    tip: &arbor_domain::Oid,
    branches: &[(&[u8], &[u8])],
) {
    if branches
        .iter()
        .any(|(branch, _)| *branch == name.as_slice())
    {
        return;
    }
    let mut same = branches
        .iter()
        .filter(|(branch, _)| aliases::same(branch, name));
    if let (Some((branch, at)), None) = (same.next(), same.next())
        && *at == tip.full().as_bytes()
    {
        *name = branch.to_vec();
    }
}
/// Reads the upstream, NUL and `ahead 1, behind 2`, `gone` or nothing.
fn upstream_state(row: &[u8]) -> (Option<Vec<u8>>, Option<(u64, u64)>) {
    let Some(end) = row.iter().position(|b| *b == 0).filter(|end| *end > 0) else {
        return (None, None);
    };
    let track = std::str::from_utf8(&row[end + 1..]).unwrap_or_default();
    let count = |word: &str| {
        track
            .split(", ")
            .find_map(|part| part.strip_prefix(word)?.trim().parse().ok())
            .unwrap_or(0)
    };
    let divergence = (track != "gone").then(|| (count("ahead "), count("behind ")));
    (Some(row[..end].to_vec()), divergence)
}
fn branch_tips(refs: &[arbor_domain::history::Reference]) -> Vec<(&[u8], &[u8])> {
    refs.iter()
        .filter_map(|r| {
            let name = r.name.strip_prefix(b"refs/heads/")?;
            Some((name, r.tip.full().as_bytes()))
        })
        .collect()
}
/// Reads `HEAD@{seconds}`, NUL and the text of each entry, newest first.
fn committed_since(log: &[u8], stopped: u64) -> bool {
    let mut added = false;
    for row in log.split(|b| *b == b'\n') {
        let Some(end) = row.iter().position(|b| *b == 0) else {
            return false;
        };
        let (when, text) = (&row[..end], &row[end + 1..]);
        if !text.starts_with(b"commit") {
            // "git pull --rebase" writes its own name instead of rebase.
            return added
                && [&b"rebase"[..], b"pull"]
                    .iter()
                    .any(|w| text.starts_with(w));
        }
        let when = std::str::from_utf8(when)
            .ok()
            .and_then(|v| v.split_once("@{")?.1.strip_suffix('}')?.parse::<u64>().ok());
        // An earlier step may have been committed by hand as well.
        if when.is_none_or(|when| when <= stopped) {
            return added;
        }
        added |= !text.starts_with(b"commit (amend)");
    }
    false
}
impl Runner {
    /// After a copy, a restored backup or a mass touch, Git compares every
    /// file by content on each read until someone saves the new times. An
    /// ordinary git status does. It locks the index only after comparing the
    /// files, but then also compares the index with HEAD, so leave out the
    /// search for renames. Another Git may hold the lock.
    async fn refresh_index(&self, repo: &Checkout, cancel: &Cancellation) -> Result<()> {
        verify(repo)?;
        let dir = &repo.git_dir.canonical;
        if !repo.bare && dir.join("index").is_file() && !entry_present(&dir.join("index.lock"))? {
            let mut git = self.stored_objects();
            git.saves_times = true;
            let _ = git
                .run(
                    &repo.root.canonical,
                    &[
                        "status",
                        "--porcelain",
                        "--no-renames",
                        "--untracked-files=no",
                        "--ignore-submodules=all",
                        "-z",
                    ],
                    &[],
                    cancel,
                    64 * runner::MIB,
                    true,
                )
                .await;
        }
        ensure!(!cancel.canceled(), "Canceled");
        Ok(())
    }

    /// Whether someone committed the step at which this rebase stopped. Git
    /// drops a step that was undone in any other way, so believe only its own
    /// record of a new commit since the stop, right after the rebase's last
    /// move of HEAD. Skip has the same result, so doubt costs nothing.
    async fn step_committed(&self, repo: &Checkout, cancel: &Cancellation) -> bool {
        let stop = repo.git_dir.canonical.join("rebase-merge/stopped-sha");
        let Some(stopped) = stop.symlink_metadata().ok().and_then(|m| {
            m.modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
        }) else {
            return false;
        };
        let args = [
            "reflog",
            "show",
            "--no-show-signature",
            "--date=unix",
            "--format=%gd%x00%gs",
            "-n",
            "100",
            "HEAD",
            "--",
        ];
        let Ok(log) = self.read(&repo.root.canonical, &args, cancel).await else {
            return false;
        };
        committed_since(&log, stopped.as_secs())
    }

    async fn collect_snapshot(
        &self,
        repo: Arc<Checkout>,
        cancel: &Cancellation,
    ) -> Result<(Snapshot, blake3::Hash, status::Heads)> {
        verify(&repo)?;
        let (status, operation, heads) = self.status(&repo, cancel).await?;
        let rules = observation::nested(&repo, &status, cancel)?;
        let stored = self.stored_objects();
        // The runner limits background children and reserves foreground
        // capacity. Keep ref resolution last to catch loose branch movement.
        let (features, identity) = tokio::join!(stored.features(&repo, &status, cancel), async {
            if repo.bare {
                Ok(None)
            } else {
                self.identity(&repo.root.canonical, cancel).await
            }
        });
        let (index, mut features) = features?;
        let identity = identity?;
        for name in ["rebase-merge", "rebase-apply", "sequencer"] {
            let dir = repo.git_dir.canonical.join(name);
            if dir.try_exists()? {
                ensure!(
                    dir.symlink_metadata()?.is_dir(),
                    "Unexpected Git operation metadata. Review this checkout externally."
                );
            }
        }
        let mut prepared_message = None;
        let mut merge_parent = None;
        let mut sequence_commit = None;
        let mut progress = [None, None];
        let mut hash = blake3::Hasher::new();
        for name in [
            "MERGE_HEAD",
            "MERGE_MSG",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "REBASE_HEAD",
            "sequencer/todo",
            "rebase-merge/git-rebase-todo",
            "rebase-merge/stopped-sha",
            "rebase-merge/orig-head",
            "rebase-apply/orig-head",
            "rebase-apply/onto",
            "rebase-apply/head-name",
            "rebase-apply/autostash",
            "rebase-merge/onto",
            "rebase-merge/head-name",
            "rebase-merge/message",
            "rebase-merge/author-script",
            "rebase-merge/gpg_sign_opt",
            "rebase-merge/update-refs",
            "rebase-merge/autostash",
            "rebase-merge/amend",
            "rebase-merge/message-squash",
            "rebase-merge/current-fixups",
            "rebase-merge/msgnum",
            "rebase-merge/end",
            "rebase-merge/done",
        ] {
            let file = repo.git_dir.canonical.join(name);
            if file.try_exists()? {
                let meta = file.symlink_metadata()?;
                ensure!(
                    meta.is_file() && meta.len() < 8 * 1024 * 1024,
                    "Unsupported Git sequence metadata"
                );
                if meta.len() <= 128
                    && matches!(name, "REBASE_HEAD" | "CHERRY_PICK_HEAD" | "REVERT_HEAD")
                {
                    let valid = matches!(
                        (operation, name),
                        (arbor_domain::Operation::Rebase, "REBASE_HEAD")
                            | (arbor_domain::Operation::CherryPick, "CHERRY_PICK_HEAD")
                            | (arbor_domain::Operation::Revert, "REVERT_HEAD")
                    );
                    if valid {
                        sequence_commit = arbor_domain::Oid::parse(fs::read(&file)?.trim_ascii());
                    }
                }
                if meta.len() <= 24 && matches!(name, "rebase-merge/msgnum" | "rebase-merge/end") {
                    progress[usize::from(name.ends_with("/end"))] =
                        fs::read_to_string(&file)?.trim().parse::<usize>().ok();
                }
                if name == "MERGE_HEAD" && meta.len() <= 128 {
                    merge_parent = arbor_domain::Oid::parse(fs::read(&file)?.trim_ascii());
                }
                if name == "MERGE_MSG" && meta.len() <= 65536 {
                    prepared_message = String::from_utf8(fs::read(&file)?).ok();
                }
                hash.update(name.as_bytes())
                    .update(&meta.len().to_le_bytes())
                    .update_reader(fs::File::open(file)?)?;
            }
        }
        for (name, id) in &heads {
            hash.update(name.as_bytes()).update(id.full().as_bytes());
            if matches!(
                (operation, *name),
                (arbor_domain::Operation::Rebase, "REBASE_HEAD")
                    | (arbor_domain::Operation::CherryPick, "CHERRY_PICK_HEAD")
                    | (arbor_domain::Operation::Revert, "REVERT_HEAD")
            ) {
                sequence_commit = Some(id.clone());
            }
        }
        // Merging an annotated tag records the tag itself. The merge commit
        // names the commit behind it.
        if let Some(id) = &merge_parent {
            let commit = stored
                .read(
                    &repo.root.canonical,
                    &[
                        "rev-parse",
                        "--verify",
                        "--end-of-options",
                        &format!("{}^{{commit}}", id.full()),
                    ],
                    cancel,
                )
                .await;
            ensure!(!cancel.canceled(), "Canceled");
            merge_parent = commit
                .ok()
                .and_then(|id| arbor_domain::Oid::parse(id.trim_ascii()));
        }
        let rebase_stop = if operation == arbor_domain::Operation::Rebase {
            let mut stop = status::rebase_stop(&repo, sequence_commit.as_ref())?;
            stop.unfinished |= stop.blocked.is_none() && !self.step_committed(&repo, cancel).await;
            Some(stop)
        } else {
            None
        };
        let (refs, replacements) = stored.reference_state(&repo, cancel).await?;
        let mut status = status;
        if let Some(arbor_domain::Head::Attached(name, tip)) = &mut status.head {
            let spelled = name.clone();
            stored_spelling(name, tip, &branch_tips(&refs));
            // Git looked for settings under the name in HEAD.
            if spelled != *name && status.upstream.is_none() {
                let full = [b"refs/heads/", name.as_slice()].concat();
                let args: [&std::ffi::OsStr; 3] = [
                    "for-each-ref".as_ref(),
                    "--format=%(upstream:lstrip=2)%00%(upstream:track,nobracket)".as_ref(),
                    std::ffi::OsStr::from_bytes(&full),
                ];
                let row = self.read(&repo.root.canonical, &args, cancel).await?;
                (status.upstream, status.divergence) = upstream_state(row.trim_ascii_end());
            }
        }
        let mut rebase_stop = rebase_stop;
        if let Some(stop) = &mut rebase_stop
            && let (Some(name), Some(tip)) = (&mut stop.branch, &stop.original)
        {
            stored_spelling(name, tip, &branch_tips(&refs));
        }
        features.replacements = replacements;
        Ok((
            Snapshot {
                rebase_stop,
                sequence_commit,
                sequence_step: progress[0]
                    .zip(progress[1])
                    .filter(|(i, n)| *i > 0 && i <= n),
                prepared_message,
                merge_parent,
                identity,
                features,
                sequence: *hash.finalize().as_bytes(),
                refs,
                repo,
                staged_paths: status::staged_paths(&status),
                status,
                operation,
                index,
            },
            rules,
            heads,
        ))
    }
}
