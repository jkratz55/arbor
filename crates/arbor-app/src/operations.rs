use crate::store::Store;
use anyhow::Result;
use arbor_domain::{Oid, RepoPath, Snapshot, patch::Patch};
use std::{path::PathBuf, sync::Arc, time::Instant};

#[derive(Debug)]
pub struct Plan {
    pub expected: Arc<Snapshot>,
    pub action: Action,
    pub reviewed_message: Option<Box<crate::message::Record>>,
    pub issued: Instant,
    pub cancel: crate::Cancellation,
}
impl Plan {
    pub fn new(expected: Arc<Snapshot>, action: Action) -> Self {
        Self {
            expected,
            action,
            reviewed_message: None,
            issued: Instant::now(),
            cancel: Default::default(),
        }
    }
}
#[derive(Debug)]
pub enum Action {
    Track {
        local: String,
        upstream: String,
        tip: Oid,
        checkout: bool,
    },
    RestoreTag(i64, String),
    RestoreStash {
        operation: i64,
        object: Oid,
    },
    PublishTag(String, Oid, String, String),
    Batch(Vec<Arc<Patch>>),
    Restore(i64),
    RemoveBackup(i64),
    PreserveCommit(UnrecordedRef, String),
    Rebase(arbor_domain::rebase::Series),
    Reference(ReferenceEdit),
    Amend {
        reviewed: Arc<Patch>,
        message: String,
    },
    Setting {
        global: bool,
        key: String,
        before: Option<String>,
        value: String,
    },
    Discard(Arc<Patch>),
    Integrate(Integration),
    Replace {
        plan: RemotePlan,
        review: Box<ReplacementReview>,
        personal_ref: String,
    },
    Transfer(RemotePlan),
    ResolveFile(
        Arc<arbor_domain::conflict::WholeConflict>,
        arbor_domain::conflict::WholeChoice,
    ),
    Resolve(Arc<arbor_domain::conflict::Conflict>, String),
    Tree(TreeAction),
    Stash(StashAction),
    Stage {
        patch: Arc<Patch>,
        selection: Vec<usize>,
    },
    /// Changes commits the complete index from the displayed snapshot.
    /// No limited preview may be implicitly accepted on this path.
    CommitIndex {
        message: String,
    },
    /// Review commits only after comparing the preview again.
    Commit {
        reviewed: Arc<Patch>,
        message: String,
    },
    Branch {
        name: String,
        start: Option<Oid>,
        switch: bool,
    },
    Switch {
        branch: String,
        tip: Oid,
    },
    Undo {
        operation: i64,
    },
}
impl Action {
    pub fn title(&self) -> &'static str {
        match self {
            Self::Track { checkout: true, .. } => "Checkout tracking branch",
            Self::Track {
                checkout: false, ..
            } => "Set upstream",
            Self::RestoreTag(..) => "Restore tag",
            Self::RestoreStash { .. } => "Restore stash",
            Self::Amend { .. } => "Amend",
            Self::Setting { .. } => "Update Git setting",
            Self::Discard(..) => "Discard changes",
            Self::Reference(op) => op.title(),
            Self::Rebase(..) => "Rebase",
            Self::Restore(..) => "Restore file",
            Self::PreserveCommit(..) => "Preserve recovery commit",
            Self::RemoveBackup(..) => "Remove backup",
            Self::Batch(..) => "Update selected index entries",
            Self::PublishTag(..) => "Publish tag",
            Self::Integrate(action) => action.title(),
            Self::Replace { .. } => "Replace remote tip",
            Self::Transfer(plan) => plan.kind.title(),
            Self::Resolve(..) | Self::ResolveFile(..) => "Resolve conflict",
            Self::Tree(op) => match op {
                TreeAction::Attach(..) | TreeAction::Create(..) => "Add worktree",
                TreeAction::Lock(_, true) => "Lock worktree",
                TreeAction::Lock(_, false) => "Unlock worktree",
                TreeAction::Remove(..) => "Remove worktree",
            },
            Self::Stash(op) => match op {
                StashAction::Save(..) => "Save stash",
                StashAction::Apply(..) => "Apply stash",
                StashAction::Drop(..) => "Drop stash",
            },
            Self::Stage { patch, .. } if matches!(&patch.comparison,arbor_domain::patch::Comparison::Change(c) if c.side==arbor_domain::Side::Staged) => {
                "Unstage changes"
            }
            Self::Stage { .. } => "Stage changes",
            Self::CommitIndex { .. } | Self::Commit { .. } => "Commit",
            Self::Branch { .. } => "Create branch",
            Self::Switch { .. } => "Switch branch",
            Self::Undo { .. } => "Undo commit",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteObservation {
    pub version: i64,
    pub checked: i64,
    /// A successful query may find no advertised ref.
    pub tip: Option<Oid>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicationCheck {
    pub operation: i64,
    pub sent: SentRef,
    pub remote: String,
    /// Only kept in memory during review. Activity stores a fingerprint.
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentRef {
    pub bound: bool,
    pub observation: Option<RemoteObservation>,
    pub remote: String,
    pub destination: String,
    pub previous: Option<Oid>,
    pub proposed: Oid,
}

#[derive(Clone, Debug)]
pub struct ActivityLog {
    /// The requesting checkout snapshot, only when independently re-read
    /// and confirmed. Never infer an operation's result from this value.
    pub checked: Option<Arc<Snapshot>>,
    pub entries: Vec<Entry>,
    pub reflog: Vec<(Oid, String)>,
    /// Git could not list it. An empty list alone means there are no entries.
    pub reflog_missing: bool,
    pub siblings: bool,
    pub undo_parent: Option<Oid>,
}
#[derive(Clone, Debug)]
pub struct Entry {
    /// The journal has no terminal receipt and exclusive reconciliation
    /// was unavailable. A writer may still be running in another process.
    pub unfinished: bool,
    pub dropped_stash: Option<Oid>,
    pub replay: Option<crate::replay::Replay>,
    pub sibling: bool,
    pub protections: Vec<(String, String)>,
    pub sent: Option<SentRef>,
    pub id: i64,
    pub title: String,
    pub phase: String,
    pub branch: Option<Vec<u8>>,
    pub before: Option<Oid>,
    pub after: Option<Oid>,
    pub created: i64,
    pub copies: Vec<(i64, RepoPath)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureMismatch {
    Missing,
    Unexpected,
}

/// An observed commit differs from the review. A stopped command can
/// leave a new HEAD. Keep the comparison ephemeral, never in Activity.
#[derive(Debug)]
pub struct CommitMismatch {
    pub confirmed_exit: bool,
    pub approved_tree: Oid,
    pub observed: Oid,
    pub different_parents: bool,
    pub different_branch: bool,
    pub different_tree: bool,
    pub different_author: bool,
    pub different_committer: bool,
    pub signature: Option<SignatureMismatch>,
    pub patch: Arc<Patch>,
}
impl CommitMismatch {
    pub fn explanation(&self) -> String {
        let fields = [
            (self.different_tree, "file contents or modes"),
            (self.different_parents, "commit parents"),
            (self.different_branch, "branch"),
            (self.different_author, "author"),
            (self.different_committer, "committer"),
        ]
        .into_iter()
        .filter_map(|(changed, field)| changed.then_some(field))
        .collect::<Vec<_>>();
        let mut details = Vec::new();
        if !fields.is_empty() {
            details.push(format!(
                "A hook or another tool may have changed the {}.",
                fields.join(", ")
            ));
        }
        match self.signature {
            Some(SignatureMismatch::Missing) => {
                details.push("The expected commit signature is missing.".into())
            }
            Some(SignatureMismatch::Unexpected) => {
                details.push("The commit has an unexpected signature.".into())
            }
            None => {}
        }
        details.join(" ")
    }

    pub fn title(&self) -> &'static str {
        if self.different_tree {
            "Committed contents differ from preview"
        } else if self.signature == Some(SignatureMismatch::Missing) {
            "Commit signature missing"
        } else {
            "Commit differs from review"
        }
    }
}
impl std::fmt::Display for CommitMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}. {} Inspect {} in History and check Activity before retrying.",
            self.title(),
            self.explanation(),
            self.observed.full()
        )
    }
}
impl std::error::Error for CommitMismatch {}

#[derive(Debug)]
pub struct Receipt {
    /// Reconciliation found an operation still in progress.
    pub paused: bool,
    /// Expiring an older protection failed independently of the requested action.
    pub cleanup_deferred: bool,
    /// Exact post-commit object after both reconciliation reads, never a ref.
    pub committed: Option<Oid>,
    /// HEAD from reconciliation of an uncertain result. This can belong
    /// to another writer and never identifies a verified commit.
    pub observed_head: Option<Oid>,
    pub replay: Option<crate::replay::Replay>,
    pub id: i64,
    pub action: &'static str,
    pub summary: String,
    pub verified: bool,
    /// Fetch completed, but integrating would require an explicit second decision.
    pub diverged: Option<Arc<Snapshot>>,
}

/// A working file was saved but Arbor cannot confirm the staging step.
/// Never infer whether a retry is needed from the Git exit code alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionState {
    Unresolved,
    Unconfirmed,
    DiskChanged,
}
impl ResolutionState {
    pub fn summary(self) -> &'static str {
        match self {
            Self::Unresolved => "Saved on disk, still unresolved at last check.",
            Self::Unconfirmed => "Saved on disk. Check what Git staged before retrying.",
            Self::DiskChanged => {
                "The working file changed again. Inspect the current conflict state."
            }
        }
    }
}

#[derive(Debug)]
pub struct ResolutionStop {
    pub state: ResolutionState,
    pub id: i64,
    pub reason: String,
}
impl std::fmt::Display for ResolutionStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}\n\n{}\n\nReview Changes and Activity #{} before trying again.",
            self.state.summary(),
            self.reason,
            self.id
        )
    }
}
impl std::error::Error for ResolutionStop {}

/// A merge, pick, revert, stash apply or replay could replace a path missing from status.
/// Report this before invoking the Git command that changes the checkout.
#[derive(Debug)]
pub struct CheckoutObstruction {
    pub repo: Arc<arbor_domain::Checkout>,
    pub action: &'static str,
    pub count: usize,
    pub paths: Vec<RepoPath>,
}
impl std::fmt::Display for CheckoutObstruction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = self
            .paths
            .first()
            .map(RepoPath::display)
            .unwrap_or_default();
        write!(
            f,
            "{} stopped before changing the checkout. Git could overwrite {}. Check for ignored files or a blocked parent folder. Move local work somewhere safe, refresh Changes and try again.",
            self.action, path
        )
    }
}
impl std::error::Error for CheckoutObstruction {}

/// An in-memory escape hatch when storage refuses a file before the
/// primary write. Keep the exact rejected version out of logs and Activity.
#[derive(Clone)]
pub struct BackupStop {
    pub repo: Arc<arbor_domain::Checkout>,
    pub operation: i64,
    pub action: &'static str,
    pub path: RepoPath,
    pub staged: bool,
    pub data: Arc<[u8]>,
    pub reason: String,
}
impl std::fmt::Debug for BackupStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackupStop")
            .field("operation", &self.operation)
            .finish_non_exhaustive()
    }
}
impl std::fmt::Display for BackupStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}
impl std::error::Error for BackupStop {}

/// Expected bytes and metadata retained by the writer independently of
/// SQLite until reconciliation. Never serialize this into diagnostics.
#[derive(Debug)]
pub struct ProtectedFile {
    pub id: i64,
    pub path: RepoPath,
    pub mode: u32,
    pub checksum: [u8; 32],
}
pub struct Backup<'a> {
    pub operation: i64,
    pub path: &'a RepoPath,
    pub mode: u32,
    pub data: &'a [u8],
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyAccess {
    Ordinary,
    ExportOnly,
    Unavailable,
}

pub type RecoveryRefs = std::collections::BTreeMap<Vec<u8>, RecoveryTarget>;

#[derive(Debug, PartialEq, Eq)]
pub enum RecoveryTarget {
    Direct(Oid),
    Symbolic,
}
impl RecoveryTarget {
    pub fn direct(&self) -> Option<&Oid> {
        match self {
            Self::Direct(id) => Some(id),
            Self::Symbolic => None,
        }
    }
}

#[derive(Debug, Default)]
pub struct RecoveryAudit {
    pub notices: Vec<String>,
    pub unrecorded: Vec<UnrecordedRef>,
}

/// Advisory only. This name and object are from Git, with no matching
/// protection in the shared journal. Neither implies Arbor ownership.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnrecordedRef {
    pub name: String,
    pub object: Oid,
}

impl UnrecordedRef {
    pub fn recognized(name: &str) -> bool {
        let Some(id) = name.strip_prefix("refs/arbor/recovery/") else {
            return false;
        };
        let (id, suffix) = id
            .split_once('-')
            .map_or((id, None), |(id, n)| (id, Some(n)));
        let canonical = |n: &str| n.parse::<u64>().is_ok_and(|v| v.to_string() == n);
        id != "0" && canonical(id) && suffix.is_none_or(canonical)
    }
}

#[derive(Debug, Clone)]
pub struct Archive {
    pub access: CopyAccess,
    /// Made in a worktree that is gone, or before this repository was moved.
    pub elsewhere: bool,
    pub id: i64,
    pub operation: i64,
    pub label: String,
    pub locator: String,
    pub deadline: String,
    pub expired: bool,
    pub oid: Option<Oid>,
    pub path: Option<RepoPath>,
    pub mode: u32,
    pub expected: Option<Vec<u8>>,
}
#[derive(Debug)]
pub struct CopyReview {
    pub item: Archive,
    pub saved: Vec<u8>,
    /// Provided only when the latest observed file is eligible for in-place restore.
    pub current: Option<(u32, Vec<u8>)>,
}
#[derive(Debug)]
pub struct RepositoryBusy;
impl std::fmt::Display for RepositoryBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Another Arbor operation is using this repository. Git may still be running. Wait and refresh Activity → All Worktrees before trying again.")
    }
}
impl std::error::Error for RepositoryBusy {}

/// Advisory lock for a repository or a checkout. Normally unlock explicitly
/// so unrelated, short-lived fork duplicates cannot delay the next operation.
#[derive(Debug)]
pub struct Lease {
    file: std::fs::File,
    abandoned: std::sync::atomic::AtomicBool,
}
impl Lease {
    fn new(file: std::fs::File) -> Self {
        Self {
            file,
            abandoned: false.into(),
        }
    }
    pub fn shared(file: std::fs::File) -> Result<Self> {
        file.try_lock_shared()?;
        Ok(Self::new(file))
    }
    pub fn acquire(file: std::fs::File) -> Result<Self> {
        file.try_lock()?;
        Ok(Self::new(file))
    }
    /// Use only if a spawned writer could still be running. The OS must
    /// keep the lock until the last inherited descriptor is closed.
    pub fn release_on_last_close(&self) {
        self.abandoned
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
#[cfg(unix)]
impl std::os::fd::AsFd for Lease {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.file.as_fd()
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if !*self.abandoned.get_mut() {
            let _ = self.file.unlock();
        }
    }
}

pub trait Journal {
    fn save_replay(
        &self,
        repo: &arbor_domain::Checkout,
        replay: &crate::replay::Replay,
    ) -> Result<()>;
    fn pending_replay(
        &self,
        repo: &arbor_domain::Checkout,
    ) -> Result<Option<crate::replay::Replay>>;
    /// Reconcile only bookkeeping while holding the common repository writer
    /// lease. The inventory is advisory. Never adopt, replay or delete a mismatch.
    fn audit(&self, repo: &arbor_domain::Checkout, refs: RecoveryRefs) -> Result<RecoveryAudit>;
    fn recorded_ref(&self, repo: &arbor_domain::Checkout, name: &str) -> Result<bool>;
    fn publication_check(
        &self,
        repo: &arbor_domain::Checkout,
        id: i64,
        sent: &SentRef,
        hosts: Vec<(String, String)>,
    ) -> Result<PublicationCheck>;
    fn record_observation(
        &self,
        repo: &arbor_domain::Checkout,
        check: &PublicationCheck,
        tip: Option<Oid>,
    ) -> Result<RemoteObservation>;
    /// Every tip that may have reached a server, with its latest attempt.
    fn publication_candidates(&self, repo: &arbor_domain::Checkout) -> Result<Vec<(Oid, i64)>>;
    fn archives(&self, repo: &arbor_domain::Checkout) -> Result<Vec<Archive>>;
    fn allow_copies(&self, update: Option<bool>) -> Result<bool>;
    fn remove_copy(&self, repo: &arbor_domain::Checkout, archive: &Archive) -> Result<()>;
    fn read_copy(&self, repo: &arbor_domain::Checkout, id: i64) -> Result<Vec<u8>>;
    fn record_restore(&self, id: i64, expected: &[u8]) -> Result<()>;
    /// Owned, nonblocking inter-process lease held through reconciliation.
    fn begin(&self, plan: &Plan) -> Result<(i64, Lease)>;
    fn phase(&self, id: i64, phase: &str, after: Option<&Oid>, done: bool) -> Result<()>;
    fn record_ref(&self, id: i64, name: &str, oid: &Oid) -> Result<()> {
        self.record_refs(id, &[(name.to_owned(), oid.clone())])
    }
    /// All or none of them.
    fn record_refs(&self, id: i64, refs: &[(String, Oid)]) -> Result<()>;
    fn protect(&self, repo: &arbor_domain::Checkout, backup: Backup<'_>) -> Result<ProtectedFile>;
    fn verify_backups(
        &self,
        repo: &arbor_domain::Checkout,
        operation: i64,
        files: &[ProtectedFile],
        refs: &[(String, Oid)],
    ) -> Result<()>;
    fn save_copy(&self, repo: &arbor_domain::Checkout, copy: i64, out: PathBuf) -> Result<()>;
    fn activity(&self, repo: &arbor_domain::Checkout) -> Result<Vec<Entry>> {
        self.timeline(repo, false)
    }
    fn timeline(&self, repo: &arbor_domain::Checkout, siblings: bool) -> Result<Vec<Entry>>;
}
pub trait GitWrite: Send + Sync + 'static {
    fn execute(
        &self,
        plan: Plan,
        store: Arc<dyn Store>,
    ) -> impl Future<Output = Result<Receipt>> + Send;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tree {
    pub path: PathBuf,
    pub head: Option<Oid>,
    /// A detached checkout has no local branch, even if a branch named
    /// "detached" exists. Only use the formatted label for presentation.
    pub local_branch: Option<Vec<u8>>,
    pub branch: String,
    pub locked: bool,
    pub lock_reason: Option<String>,
    pub prunable: bool,
    pub prune_reason: Option<String>,
    pub primary: bool,
}
#[derive(Debug)]
pub enum TreeAction {
    Attach(PathBuf, String, Oid),
    Create(PathBuf, String, Oid),
    Lock(Tree, bool),
    Remove(Tree),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stash {
    pub created: i64,
    pub id: Oid,
    pub index: usize,
    pub summary: String,
    pub parents: Vec<Oid>,
}
#[derive(Debug, PartialEq, Eq)]
pub struct StashSave {
    pub message: String,
    pub untracked: bool,
    pub paths: usize,
    pub listing: String,
    /// Working bytes which Git attributes may transform. Pin their
    /// digests so the local recovery copies match the reviewed files.
    pub copies: Vec<(RepoPath, [u8; 32])>,
    pub fingerprint: [u8; 32],
}
/// Pinned result of an explicit review. The forecast tree is an identity
/// only. It may live in temporary object storage and must never be checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashApply {
    pub source: Stash,
    pub head: Oid,
    pub forecast: Oid,
    pub added: Vec<RepoPath>,
    pub conflicts: Vec<RepoPath>,
    pub tracked: Vec<RepoPath>,
    pub staged: Vec<RepoPath>,
    pub extras: Vec<RepoPath>,
    /// Digest of the exact projected stage listing when restore is available.
    pub projected_index: Option<[u8; 32]>,
}
#[derive(Debug)]
pub enum StashAction {
    Save(StashSave),
    Apply(Arc<StashApply>, bool),
    Drop(Stash),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    Replace,
    Fetch,
    Push,
    Publish,
    Pull,
}
impl Transfer {
    pub fn title(self) -> &'static str {
        match self {
            Self::Fetch => "Fetch",
            Self::Replace => "Replace Remote Tip",
            Self::Push => "Push",
            Self::Publish => "Publish",
            Self::Pull => "Pull",
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePlan {
    pub kind: Transfer,
    pub remote: String,
    pub url: String,
    pub branch: String,
    pub target: String,
    pub previous: Option<Oid>,
    /// Separate fetch and push endpoints make tracking refs unsuitable
    /// for estimating what the publication endpoint already has.
    pub whole_history: bool,
    pub truncated: bool,
    pub commits: Vec<TransferCommit>,
}

/// Normal Push stopped before sending an update. This is never used to
/// represent an uncertain outcome once the push process could have run.
#[derive(Debug, PartialEq, Eq)]
pub enum PushReason {
    MissingTracking,
    NonFastForward,
    RemoteChanged(Option<Oid>),
}

#[derive(Debug)]
pub struct PushStop {
    pub repo: Arc<arbor_domain::Checkout>,
    pub source: Oid,
    pub branch: String,
    pub remote: String,
    pub target: String,
    pub tracking: Option<Oid>,
    pub reason: PushReason,
}

impl PushStop {
    pub fn matches(&self, snapshot: &Snapshot) -> bool {
        let upstream = format!("{}/{}", self.remote, self.target);
        let name = format!("refs/remotes/{upstream}");
        self.repo == snapshot.repo
            && matches!(&snapshot.status.head,Some(arbor_domain::Head::Attached(branch,tip))
                if branch==self.branch.as_bytes() && tip==&self.source)
            && snapshot.status.upstream.as_deref() == Some(upstream.as_bytes())
            && snapshot
                .refs
                .iter()
                .find(|r| r.name == name.as_bytes())
                .map(|r| &r.tip)
                == self.tracking.as_ref()
    }

    pub fn comparison(&self) -> Option<arbor_domain::patch::Comparison> {
        if self.reason != PushReason::NonFastForward {
            return None;
        }
        Some(arbor_domain::patch::Comparison::Commit {
            parent: Some(self.source.clone()),
            target: self.tracking.clone()?,
        })
    }
}

impl std::fmt::Display for PushStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self.reason {
            PushReason::MissingTracking => {
                "No local tracking tip. Fetch and review the branch before pushing."
            }
            PushReason::NonFastForward => {
                "Push would not fast-forward the tracking branch. Fetch and compare the tips."
            }
            PushReason::RemoteChanged(_) => {
                "Remote tip changed. Fetch and review the outgoing range."
            }
        })
    }
}
impl std::error::Error for PushStop {}

/// A local tracking branch may have outlived its branch on the server. Git
/// then refuses names that collide with it, and Publish cannot start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleTracking {
    pub repo: Arc<arbor_domain::Checkout>,
    pub remote: String,
    pub branch: String,
    pub tip: Oid,
    pub problem: TrackingProblem,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackingProblem {
    /// Git refused to create another tracking branch beside this one.
    StoppedFetch,
    /// The name to publish is already tracked.
    SameName,
    /// The name to publish is a folder of this branch, or the reverse.
    Overlaps(String),
}
impl std::fmt::Display for StaleTracking {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = arbor_domain::display_bytes(self.branch.as_bytes());
        let remote = &self.remote;
        if let TrackingProblem::Overlaps(target) = &self.problem {
            let target = arbor_domain::display_bytes(target.as_bytes());
            write!(
                f,
                "Nothing was published. Git cannot track {remote}/{target} beside {remote}/{name}. If {name} still exists on the server, choose another name. If it was deleted there, delete the tracking branch and publish again."
            )
        } else if self.problem == TrackingProblem::StoppedFetch {
            write!(
                f,
                "Nothing was fetched. The local tracking branch {remote}/{name} blocks a new branch on {remote}. If {name} no longer exists there, delete the tracking branch and fetch again."
            )
        } else {
            write!(
                f,
                "{remote}/{name} already has a local tracking branch. Fetch if the server still has it. If it was deleted there, delete the tracking branch and publish again."
            )
        }
    }
}
impl std::error::Error for StaleTracking {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferCommit {
    pub id: Oid,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacementReview {
    pub default_ref: String,
    pub displaced: Vec<TransferCommit>,
}

pub fn rewrite_branch_issue(head: Option<&arbor_domain::Head>) -> Option<&'static str> {
    let Some(arbor_domain::Head::Attached(name, _)) = head else {
        return Some("An attached local branch with a commit is required.");
    };
    let Ok(name) = std::str::from_utf8(name) else {
        return Some("Use a UTF-8 branch name before rewriting history.");
    };
    let name = name.to_ascii_lowercase();
    (matches!(
        name.as_str(),
        "main" | "master" | "release" | "develop" | "production"
    ) || name.starts_with("release/"))
    .then_some("This branch is protected.")
}

/// A sign that commits were published, although no known remote branch or tag
/// contains them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Doubt {
    /// Settings say which branch on which remote this one follows, but it has
    /// no tracking branch. The remote is unnamed if it is only an address.
    Follows {
        branch: String,
        remote: Option<String>,
    },
    /// A fetch would store a remote branch under this branch's own name.
    Stored,
    /// A tracking branch contained the commits before it moved elsewhere.
    Replaced(Option<String>),
    /// A fetch found the commits on a remote without moving its tracking branch.
    Listed,
    /// Earlier positions of the tracking branches could not be read.
    Unknown,
}
/// What this copy knows about the remotes when none of their branches or tags
/// contains the commits about to be rewritten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEvidence {
    pub doubt: Option<Doubt>,
    /// End of the last fetch that read branches of a configured remote.
    pub fetched: Option<std::time::SystemTime>,
    /// That fetch read one branch of several.
    pub one_branch: bool,
    pub several_remotes: bool,
    /// Some remote has branches that are not visible here.
    pub untracked: bool,
}
impl RemoteEvidence {
    pub fn notice(&self, now: std::time::SystemTime) -> String {
        const HOUR: u64 = 60 * 60;
        // A time in the future says nothing about the age.
        let age = self
            .fetched
            .and_then(|at| now.duration_since(at).ok())
            .map(|age| age.as_secs());
        let plural = |n: u64, unit| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
        let mut last = match age {
            None => "Arbor cannot tell when this copy was last fetched.".to_owned(),
            Some(s) => format!(
                "The last fetch was {}.",
                match s {
                    0..60 => "just now".to_owned(),
                    60..HOUR => plural(s / 60, "minute"),
                    HOUR..172_800 => plural(s / HOUR, "hour"),
                    _ => plural(s / (24 * HOUR), "day"),
                }
            ),
        };
        if age.is_some() {
            last.push_str(match (self.one_branch, self.several_remotes) {
                (true, _) => " It listed only one branch.",
                (_, true) => " It may not have covered every remote.",
                _ => "",
            });
        }
        if let Some(doubt) = &self.doubt {
            let reason = match doubt {
                Doubt::Follows { branch, remote } => format!(
                    "This branch follows {branch} on {}, but has no tracking branch here. These commits may already have been published.",
                    remote.as_deref().unwrap_or("another repository")
                ),
                Doubt::Stored => "A fetch setting stores remote branches under this branch’s name. These commits may already have been published.".to_owned(),
                Doubt::Replaced(name) => format!(
                    "{} contained these commits before it was replaced, so others may already have them.",
                    name.as_deref().unwrap_or("A remote branch")
                ),
                Doubt::Listed => "A recent fetch listed these commits on a remote, so others may already have them.".to_owned(),
                Doubt::Unknown => "Arbor could not check whether a remote branch contained these commits before.".to_owned(),
            };
            return format!("{reason} {last}");
        }
        if self.untracked {
            return format!(
                "This copy does not track every remote branch, so these commits may have been published without a sign of it here. {last}"
            );
        }
        if !self.several_remotes && !self.one_branch && age.is_some_and(|s| s < HOUR) {
            return format!("No known remote branch or tag contains these commits. {last}");
        }
        format!(
            "Remote information may be old. {last} Fetch first if these commits may have been pushed from elsewhere."
        )
    }
}

/// Local prerequisites only. The verified remote default and exact current
/// object ID are separate, online checks for this one operation.
pub fn replacement_issue(s: &arbor_domain::Snapshot) -> Option<&'static str> {
    if s.features.shallow.is_some() {
        return Some("Complete the shallow history before reviewing displaced commits.");
    }
    let Some(arbor_domain::Head::Attached(local, _)) = &s.status.head else {
        return Some("Switch to a local topic branch first.");
    };
    let Some((remote, branch)) = s
        .status
        .upstream
        .as_deref()
        .and_then(|name| std::str::from_utf8(name).ok())
        .and_then(|u| u.split_once('/'))
    else {
        return Some("Set an upstream on a remote first.");
    };
    let Some((namespace, _)) = branch.split_once('/') else {
        return Some("Only a personal topic branch such as user/change can be replaced.");
    };
    if arbor_domain::display_bytes(branch.as_bytes()) != branch {
        return Some("Use Git to inspect a branch name with invisible characters.");
    }
    if local != branch.as_bytes()
        || remote.is_empty()
        || matches!(
            namespace.to_ascii_lowercase().as_str(),
            "main"
                | "master"
                | "production"
                | "release"
                | "releases"
                | "develop"
                | "stable"
                | "trunk"
        )
    {
        return Some(
            "Replacement requires matching personal topic names outside protected namespaces.",
        );
    }
    let name = format!("refs/remotes/{remote}/{branch}");
    if !s.refs.iter().any(|r| r.name == name.as_bytes()) {
        return Some("Fetch the upstream tip before inspecting replacement.");
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Pick,
    Revert,
}
impl ChangeKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::Pick => "Cherry-pick",
            Self::Revert => "Revert",
        }
    }
}

/// The tree ID is a postcondition for an automatic commit. Conflict marker
/// blobs belong to the private forecast and cannot authorize a resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrationForecast {
    pub tree: Oid,
    /// New working paths relative to the current HEAD, including rename targets.
    pub added: Vec<RepoPath>,
    /// Paths that become another kind of entry, such as a file for a submodule.
    pub retyped: Vec<RepoPath>,
    pub conflicts: Vec<RepoPath>,
    pub changed_paths: usize,
}
impl IntegrationForecast {
    pub fn unchanged(&self) -> bool {
        self.conflicts.is_empty() && self.changed_paths == 0
    }
}

/// Pin the preview to the exact message, branch and incoming history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeReview {
    pub destination: arbor_domain::Head,
    pub target: Oid,
    pub base: Oid,
    pub message: String,
    pub forecast: IntegrationForecast,
    pub incoming: usize,
    pub overlap: usize,
    pub sample: Vec<(RepoPath, bool)>,
}

/// Approval binds the source, direction, exact destination and canonical diff.
/// Do not persist source messages, identities or patch contents in Activity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeReview {
    pub kind: ChangeKind,
    pub source: arbor_domain::history::CommitInfo,
    pub destination: arbor_domain::Head,
    pub forecast: IntegrationForecast,
    pub patch: Patch,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Integration {
    Merge(Arc<MergeReview>),
    Apply(Arc<ChangeReview>),
    Continue,
    Abort,
    Skip,
}
impl Integration {
    pub fn title(&self) -> &'static str {
        match self {
            Self::Merge(..) => "Merge",
            Self::Apply(review) => review.kind.title(),
            Self::Continue => "Continue",
            Self::Abort => "Abort",
            Self::Skip => "Skip",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub fetch: String,
    /// None means that pushes follow the fetch address.
    pub push: Option<String>,
}
impl Remote {
    pub fn url(&self, push: bool) -> &str {
        if push {
            self.push.as_deref().unwrap_or(&self.fetch)
        } else {
            &self.fetch
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchReview {
    pub name: String,
    pub tip: Oid,
    pub base: Option<arbor_domain::Head>,
    pub owner: Option<PathBuf>,
    pub merged: bool,
    pub upstream: Option<Vec<u8>>,
    pub upstream_tip: Option<Oid>,
    pub merged_upstream: bool,
    /// Effective per-branch config, without storing URLs or arbitrary values.
    pub config: [u8; 32],
    pub inherited: bool,
    pub tracking_missing: bool,
}
impl BranchReview {
    pub fn current(&self) -> bool {
        matches!(&self.base,Some(arbor_domain::Head::Attached(name,_)) if name==self.name.as_bytes())
    }
    pub fn rename_issue(&self) -> Option<&'static str> {
        if self.owner.is_some() && !self.current() {
            Some("This branch is checked out in another worktree.")
        } else if self.inherited {
            Some("Manage inherited branch configuration in Git.")
        } else {
            None
        }
    }
    pub fn delete_issue(&self) -> Option<&'static str> {
        if self.current() {
            return Some("Switch to another branch before deleting this one.");
        }
        if let Some(why) = self.rename_issue() {
            return Some(why);
        }
        if !matches!(self.base, Some(arbor_domain::Head::Attached(..))) {
            return Some("Switch to a local branch with a commit before deleting.");
        }
        if !self.merged {
            return Some("The current branch does not contain this tip.");
        }
        if self.tracking_missing {
            return Some("Fetch or repair the missing upstream before deleting.");
        }
        if !self.merged_upstream {
            return Some("The upstream does not contain this tip.");
        }
        None
    }
}
#[derive(Debug, PartialEq, Eq)]
pub struct TagReview {
    pub name: String,
    pub object: Oid,
    pub target: Oid,
    pub kind: String,
    pub embedded_name: String,
    pub tagger: String,
    pub created: String,
    pub annotation: Option<String>,
}

#[derive(Debug)]
pub enum ReferenceEdit {
    Rename(Box<BranchReview>, String),
    Delete(Box<BranchReview>),
    Tag(String, Oid, Option<String>),
    Untag(String, Oid),
    /// Local only. The worker first confirms that the server lacks the branch.
    Untrack {
        remote: String,
        branch: String,
        tip: Oid,
    },
    RemoteAdd(String, String),
    RemoteRename(Remote, String),
    RemoteSet(Remote, String),
    RemotePush(Remote, Option<String>),
    RemoteRemove(Remote),
}
impl ReferenceEdit {
    pub fn title(&self) -> &'static str {
        match self {
            Self::Rename(..) => "Rename branch",
            Self::Delete(..) => "Delete branch",
            Self::Tag(..) => "Create tag",
            Self::Untag(..) => "Delete tag",
            Self::Untrack { .. } => "Delete tracking branch",
            Self::RemoteAdd(..) => "Add remote",
            Self::RemoteRename(..) => "Rename remote",
            Self::RemoteSet(..) => "Edit fetch URL",
            Self::RemotePush(..) => "Edit push URL",
            Self::RemoteRemove(..) => "Remove remote",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn the_notice_warns_when_remote_information_may_be_old() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000_000);
        let known = |age: Option<u64>| RemoteEvidence {
            doubt: None,
            fetched: age.map(|s| now - Duration::from_secs(s)),
            one_branch: false,
            several_remotes: false,
            untracked: false,
        };
        let warns =
            |e: &RemoteEvidence| e.notice(now).starts_with("Remote information may be old.");
        for (age, text) in [
            (0, "just now"),
            (60, "1 minute ago"),
            (3599, "59 minutes ago"),
            (3600, "1 hour ago"),
            (172_799, "47 hours ago"),
            (172_800, "2 days ago"),
        ] {
            let evidence = known(Some(age));
            assert!(evidence.notice(now).contains(&format!("was {text}.")));
            assert_eq!(warns(&evidence), age >= 3600);
        }
        assert!(warns(&known(None)));
        // One recent fetch says nothing about the other remotes.
        let several = RemoteEvidence {
            several_remotes: true,
            ..known(Some(0))
        };
        assert!(warns(&several) && several.notice(now).contains("every remote"));
        let ahead_of_clock = RemoteEvidence {
            fetched: Some(now + Duration::from_secs(5)),
            ..known(None)
        };
        assert!(ahead_of_clock.notice(now).contains("cannot tell"));
        let partial = RemoteEvidence {
            one_branch: true,
            ..known(Some(0))
        };
        assert!(warns(&partial) && partial.notice(now).contains("only one branch"));
        // However recent the fetch, these never say that all is well.
        let unseen = RemoteEvidence {
            untracked: true,
            ..known(Some(0))
        };
        assert!(unseen.notice(now).contains("does not track every"));
        for (doubt, text) in [
            (Doubt::Stored, "may already have been published"),
            (Doubt::Replaced(None), "A remote branch contained"),
            (Doubt::Listed, "listed these commits on a remote"),
            (Doubt::Unknown, "could not check"),
            (
                Doubt::Replaced(Some("origin/topic".into())),
                "origin/topic contained",
            ),
            (
                Doubt::Follows {
                    branch: "topic".into(),
                    remote: None,
                },
                "follows topic on another repository",
            ),
        ] {
            let evidence = RemoteEvidence {
                doubt: Some(doubt),
                ..known(Some(0))
            };
            assert!(evidence.notice(now).contains(text));
        }
    }
}
