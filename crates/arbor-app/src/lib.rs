#![forbid(unsafe_code)]
//! Application ports and event ordering. No native objects may cross this boundary.
pub mod diagnostics;
pub mod drafts;
pub mod message;
pub mod operations;
mod progress;
pub use progress::ProgressAnnouncements;
pub mod replay;
use operations::{ActivityLog, GitWrite, Plan, Receipt};
mod scheduler;
pub mod store;
mod watch;
use anyhow::Result;
use arbor_domain::{Checkout, Route, Snapshot};
use arbor_domain::{
    Oid,
    patch::{Comparison, Patch},
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use store::{Bookmark, Local, Store};
use tokio::sync::{mpsc, watch as signal};

#[derive(Clone, Debug)]
pub struct Cancellation(
    signal::Sender<bool>,
    signal::Sender<Option<TransferProgress>>,
    signal::Sender<Option<Arc<TrackedPreview>>>,
);

/// A bounded, read-only sample. It has no index token and cannot produce a Plan.
#[derive(Debug)]
pub struct TrackedPreview {
    pub head: String,
    pub paths: usize,
    pub changes: Vec<arbor_domain::Change>,
    pub omitted: usize,
}

/// Completed records from a failed read. No checkout, revision or plan token.
/// Keep paths out of error strings, the journal and support diagnostics.
pub struct IncompleteStatus {
    pub changes: Vec<arbor_domain::Change>,
    pub total: usize,
}
impl std::fmt::Display for IncompleteStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Git status was incomplete or unsupported. Read {} entries. Refresh to retry.",
            self.total
        )
    }
}
impl std::fmt::Debug for IncompleteStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}
impl std::error::Error for IncompleteStatus {}

/// Workers only publish known stage names and bounded numeric progress.
/// Never carry arbitrary server output across the UI boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferProgress {
    pub phase: &'static str,
    /// None for local phases with no meaningful numeric measurement.
    pub percent: Option<u8>,
    pub amount: Option<TransferAmount>,
}

/// Git prints a rounded amount rather than an exact byte counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferAmount {
    pub hundredths: u64,
    pub unit: &'static str,
}
impl std::fmt::Display for TransferAmount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let whole = self.hundredths / 100;
        let fraction = self.hundredths % 100;
        if fraction == 0 {
            write!(f, "{whole} {}", self.unit)
        } else {
            write!(f, "{whole}.{fraction:02} {}", self.unit)
        }
    }
}
impl Default for Cancellation {
    fn default() -> Self {
        Self(
            signal::channel(false).0,
            signal::channel(None).0,
            signal::channel(None).0,
        )
    }
}
impl Cancellation {
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.0.same_channel(&other.0)
    }
    pub fn report_tracked(&self, status: &arbor_domain::Status) {
        if self.canceled() {
            return;
        }
        let changes = status.changes.iter().take(200).cloned().collect::<Vec<_>>();
        self.2.send_replace(Some(Arc::new(TrackedPreview {
            head: status.head.as_ref().map_or_else(String::new, |h| h.label()),
            paths: status.paths(),
            omitted: status.changes.len() - changes.len(),
            changes,
        })));
    }
    pub fn tracked(&self) -> Option<Arc<TrackedPreview>> {
        if self.canceled() {
            return None;
        }
        self.2.borrow().clone()
    }
    pub fn report(&self, progress: TransferProgress) {
        self.1.send_replace(Some(progress));
    }
    pub fn report_phase(&self, phase: &'static str) {
        self.report(TransferProgress {
            phase,
            percent: None,
            amount: None,
        });
    }
    pub fn progress(&self) -> Option<TransferProgress> {
        *self.1.borrow()
    }
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }
    pub fn canceled(&self) -> bool {
        *self.0.borrow()
    }
    pub async fn wait(&self) {
        let _ = self.0.subscribe().wait_for(|c| *c).await;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    Audit,
    Preferences,
    Privacy,
    Configuration,
    Inventory,
    Setup,
    SetupNotices,
    Draft,
    ReviewDraft,
    Write,
    Activity,
    Export,
    Version,
    Local,
    Library,
    Status,
    Detail,
    CommitInfo,
    History,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    window: u64,
    epoch: u64,
    slot: Slot,
    seq: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SetupReview {
    pub source: Option<String>,
    pub destination: PathBuf,
    pub parent: arbor_domain::FileIdentity,
    pub existing: Option<arbor_domain::FileIdentity>,
    pub nonempty: bool,
    pub initial_branch: Option<String>,
}

#[derive(Debug)]
pub enum ModuleState {
    Missing,
    NeedsTrust(Arc<Checkout>),
    Unavailable(Arc<Checkout>),
    Ready(Arc<Snapshot>),
}

#[derive(Debug)]
pub enum Query {
    InspectBranch(Arc<Snapshot>, String),
    InspectTag(Arc<Snapshot>, String),
    ModuleInfo(Arc<Snapshot>, arbor_domain::RepoPath),
    Audit(Arc<Checkout>),
    DraftPolicy(Option<bool>),
    ChangeReview(Arc<Snapshot>, operations::ChangeKind, Oid),
    MergeReview(Arc<Snapshot>, Oid, String),
    PublicationTarget(Arc<Snapshot>, i64, Box<operations::SentRef>),
    CheckPublication(Arc<Snapshot>, Box<operations::PublicationCheck>),
    VerifyHosts(Arc<Snapshot>),
    Observe(Arc<Snapshot>, String, String, String),
    PushHosts(Arc<Snapshot>, String, Oid),
    Excerpt(Plan),
    Batch(Arc<Snapshot>, Vec<arbor_domain::Change>),
    InspectProtection(Arc<Snapshot>, operations::UnrecordedRef),
    ReviewCopy(Arc<Snapshot>, i64),
    Archives(Arc<Checkout>, Option<bool>),
    Inspection(Arc<Snapshot>, operations::RemotePlan),
    Series(Arc<Snapshot>, Oid),
    RemoteList(Arc<Snapshot>),
    TestRemote(Arc<Snapshot>, operations::Remote, bool),
    OpenFile(Arc<Checkout>, arbor_domain::Change, PathBuf),
    Files(Arc<Checkout>, Oid, bool),
    FilterFiles(Arc<Vec<arbor_domain::RepoPath>>, String),
    Trace(Arc<Checkout>, arbor_domain::history::Trace),
    Message(Arc<Checkout>, Oid),
    CommitInfo(Arc<Checkout>, Oid),
    StoredCommit(Arc<Checkout>, Oid),
    StoredMessage(Arc<Checkout>, Oid),
    Settings(Arc<Snapshot>),
    Amend(Arc<Snapshot>),
    Remotes(Arc<Snapshot>, operations::Transfer),
    Prepare(Arc<Snapshot>, operations::Transfer, String, Option<String>),
    SinceFork(Arc<Checkout>, Oid, Oid),
    // Only explicit History requests may follow local replacement refs.
    HistoryComparison(Arc<Checkout>, Comparison),
    HistoryPatch(Arc<Checkout>, Comparison),
    Preview(Arc<Checkout>, Comparison),
    Conflict(Arc<Snapshot>, arbor_domain::Change),
    TreeInfo(Arc<Checkout>, operations::Tree),
    Trees(Arc<Checkout>),
    Stashes(Arc<Checkout>),
    StashPreview(Arc<Snapshot>, String, bool),
    ReviewStashApply(Arc<Snapshot>, operations::Stash, bool),
    ReviewSetup {
        destination: PathBuf,
        source: Option<String>,
        existing: bool,
    },
    ReviewFolder(PathBuf, arbor_domain::FileIdentity),
    Setup(SetupReview, String),
    SetupNotices(Option<store::SetupNotice>, bool),
    VerifySetup(store::SetupNotice, PathBuf, bool),
    Draft(Arc<Checkout>, drafts::Request),
    ReviewDraft(Arc<Checkout>, message::Request),
    Write(Plan),
    Activity(Arc<Snapshot>, bool),
    Export(Arc<Checkout>, i64, PathBuf),
    SaveBackup(Box<operations::BackupStop>, PathBuf),
    SaveResolution(Arc<Checkout>, PathBuf, String),
    Patch(Arc<Checkout>, Comparison, arbor_domain::patch::DiffOptions),
    History(Arc<Checkout>, Vec<Oid>, usize, String),
    Local(Local),
    Probe,
    Inspect(PathBuf),
    Status(Arc<Checkout>),
    /// A refresh the user asked for. Repeat scans that were given up earlier,
    /// and let Git save the file times it checks, unless a write is running.
    Rescan(Arc<Checkout>, bool),
}
impl Query {
    fn slot(&self) -> Slot {
        match self {
            Self::SinceFork(..)
            | Self::Preview(..)
            | Self::HistoryComparison(..)
            | Self::Conflict(..)
            | Self::Trees(..)
            | Self::Stashes(..)
            | Self::ReviewStashApply(..)
            | Self::StashPreview(..) => Slot::Inventory,
            Self::Settings(..) => Slot::Configuration,
            Self::Amend(..) => Slot::Inventory,
            Self::Remotes(..) | Self::Prepare(..) => Slot::Inventory,
            Self::OpenFile(..)
            | Self::FilterFiles(..)
            | Self::Files(..)
            | Self::Trace(..)
            | Self::Message(..)
            | Self::StoredMessage(..) => Slot::Inventory,
            Self::InspectBranch(..)
            | Self::InspectTag(..)
            | Self::ChangeReview(..)
            | Self::MergeReview(..)
            | Self::RemoteList(..)
            | Self::TestRemote(..) => Slot::Inventory,
            Self::Series(..) => Slot::Inventory,
            Self::Inspection(..) => Slot::Inventory,
            Self::InspectProtection(..) | Self::ReviewCopy(..) | Self::Archives(..) => {
                Slot::Inventory
            }
            Self::Audit(..) => Slot::Audit,
            Self::ModuleInfo(..) | Self::Batch(..) => Slot::Inventory,
            Self::Excerpt(..) => Slot::Inventory,
            Self::PublicationTarget(..) | Self::CheckPublication(..) => Slot::Inventory,
            Self::Observe(..) | Self::VerifyHosts(..) | Self::PushHosts(..) => Slot::Inventory,
            Self::DraftPolicy(..) => Slot::Preferences,
            Self::SetupNotices(..) | Self::VerifySetup(..) => Slot::SetupNotices,
            Self::Setup(..) | Self::ReviewSetup { .. } | Self::ReviewFolder(..) => Slot::Setup,
            Self::Draft(..) => Slot::Draft,
            Self::ReviewDraft(..) => Slot::ReviewDraft,
            Self::Write(..) => Slot::Write,
            Self::Activity(..) => Slot::Activity,
            Self::SaveBackup(..) | Self::SaveResolution(..) | Self::Export(..) => Slot::Export,
            Self::TreeInfo(..) | Self::HistoryPatch(..) | Self::Patch(..) => Slot::Detail,
            Self::History(..) => Slot::History,
            Self::CommitInfo(..) | Self::StoredCommit(..) => Slot::CommitInfo,
            Self::Probe => Slot::Version,
            Self::Local(Local::Privacy(_)) => Slot::Privacy,
            Self::Local(_) => Slot::Local,
            Self::Inspect(_) => Slot::Library,
            Self::Status(_) | Self::Rescan(..) => Slot::Status,
        }
    }
}

#[derive(Debug)]
pub enum Answer {
    BranchReview(Arc<Snapshot>, Box<operations::BranchReview>),
    TagReview(Arc<Snapshot>, Box<operations::TagReview>),
    ModuleInfo(Arc<Snapshot>, arbor_domain::RepoPath, ModuleState),
    SetupReview(SetupReview),
    SetupNotices(Vec<store::SetupNotice>, bool),
    SetupLocation(store::SetupNotice, PathBuf, bool),
    DraftPolicy(bool, bool),
    PublicationTarget(Box<operations::PublicationCheck>),
    RemoteTip(Option<Oid>),
    CheckedPublication(
        Box<operations::PublicationCheck>,
        operations::RemoteObservation,
    ),
    VerifyHosts(Arc<Snapshot>, Vec<(String, String)>),
    ChangeReview(Arc<Snapshot>, Arc<operations::ChangeReview>),
    MergeReview(Arc<Snapshot>, Arc<operations::MergeReview>),
    Observation(String),
    PushHosts(Arc<Snapshot>, String, Oid, Vec<(String, String)>),
    Excerpt(Plan, String),
    Batch(Arc<Snapshot>, Vec<Arc<Patch>>),
    CopyReview(Arc<Snapshot>, Box<operations::CopyReview>),
    Protection(Arc<Snapshot>, operations::UnrecordedRef, String),
    Archives(Vec<operations::Archive>, bool, operations::RecoveryAudit),
    Audit(Vec<String>),
    InspectedRemote(
        Arc<Snapshot>,
        operations::RemotePlan,
        operations::ReplacementReview,
    ),
    /// With what is known about the remotes, if there are any.
    Series(
        Arc<Snapshot>,
        arbor_domain::rebase::Series,
        Option<operations::RemoteEvidence>,
    ),
    /// With the names of remotes that Arbor cannot manage.
    RemoteList(Arc<Snapshot>, Vec<operations::Remote>, Vec<String>),
    OpenFile(Arc<Checkout>, arbor_domain::Change, PathBuf, PathBuf),
    Files(Oid, Vec<arbor_domain::RepoPath>, bool),
    FileMatches(String, Vec<usize>),
    Trace(arbor_domain::history::TracePage),
    Message(String, String),
    CommitInfo(arbor_domain::history::CommitInfo),
    Settings(Arc<Snapshot>, Vec<Setting>),
    /// With what is known about the remotes, if there are any.
    Amend(
        Arc<Snapshot>,
        String,
        Arc<Patch>,
        Option<operations::RemoteEvidence>,
    ),
    Remotes(Arc<Snapshot>, operations::Transfer, Vec<String>),
    Prepared(Arc<Snapshot>, operations::RemotePlan),
    Preview(Arc<Patch>),
    /// The last field explains why separate regions cannot be edited.
    WholeConflict(
        Arc<Snapshot>,
        Arc<arbor_domain::conflict::WholeConflict>,
        String,
    ),
    Conflict(Arc<Snapshot>, Arc<arbor_domain::conflict::Conflict>),
    TreeInfo(
        operations::Tree,
        Option<Arc<Snapshot>>,
        Option<&'static str>,
    ),
    Trees(Vec<operations::Tree>),
    Stashes(Vec<operations::Stash>),
    StashPreview(Arc<Snapshot>, operations::StashSave),
    ReviewedStashApply(Arc<Snapshot>, Arc<operations::StashApply>, bool),
    Draft(drafts::Save),
    ReviewDraft(message::Record),
    Written(Receipt),
    Activity(ActivityLog),
    Exported,
    Patch(Arc<Patch>),
    History(arbor_domain::history::Page, usize),
    Version(String),
    Inspected(Arc<Checkout>),
    Unversioned(PathBuf, arbor_domain::FileIdentity),
    /// Selected path is present when discovery resolved a different root.
    Opening(Arc<Checkout>, bool, operations::Lease, Option<PathBuf>),
    Bookmarks(Vec<Bookmark>),
    Privacy(Vec<Bookmark>),
    Status(Arc<Snapshot>),
}

#[derive(Clone, Debug)]
pub struct Setting {
    pub origin: Option<String>,
    pub key: String,
    pub effective: String,
    pub global: Option<String>,
    pub local: Option<String>,
}
pub trait GitRead: Send + Sync + 'static {
    fn recorded_setup(
        &self,
        review: SetupReview,
        branch: String,
        cancel: Cancellation,
        store: Arc<dyn Store>,
    ) -> impl Future<Output = Result<Checkout>> + Send;
    fn verify_checkout(&self, repo: &Checkout) -> Result<()>;
    fn restore_preview(&self, s: &Snapshot, record: &operations::Archive)
    -> Option<(u32, Vec<u8>)>;
    fn config_paths(&self) -> Vec<PathBuf> {
        Vec::new()
    }
    fn removal_issue(
        &self,
        s: &Snapshot,
        cancel: &Cancellation,
    ) -> impl Future<Output = Option<&'static str>> + Send;
    fn recovery_refs(
        &self,
        repo: &Checkout,
        cancel: &Cancellation,
    ) -> impl Future<Output = Result<operations::RecoveryRefs>> + Send;
    fn read(
        &self,
        query: Query,
        cancel: Cancellation,
    ) -> impl Future<Output = Result<Answer>> + Send;
    /// Let Git save the file times it checks, so the next status is quick.
    /// False if some are still unsaved.
    fn save_times(
        &self,
        _repo: &Checkout,
        _cancel: &Cancellation,
    ) -> impl Future<Output = bool> + Send {
        async { true }
    }
}

/// Check only a user-approved push address and a recorded ref. A late reply
/// cannot overwrite a newer observation, even in another Arbor process.
pub async fn check_publication(
    git: &impl GitRead,
    store: Arc<dyn Store>,
    s: Arc<Snapshot>,
    check: &operations::PublicationCheck,
    cancel: Cancellation,
) -> Result<operations::RemoteObservation> {
    let repo = s.repo.clone();
    let approved = check.clone();
    let db = store.clone();
    let confirmed = tokio::task::spawn_blocking(move || {
        db.publication_check(
            &repo,
            approved.operation,
            &approved.sent,
            vec![(approved.remote, approved.url)],
        )
    })
    .await??;
    anyhow::ensure!(!cancel.canceled(), "Canceled verification.");
    let repo = s.repo.clone();
    let answer = git
        .read(
            Query::CheckPublication(s, Box::new(confirmed.clone())),
            cancel.clone(),
        )
        .await?;
    let Answer::RemoteTip(tip) = answer else {
        anyhow::bail!("Missing remote observation.")
    };
    anyhow::ensure!(!cancel.canceled(), "Canceled verification.");
    tokio::task::spawn_blocking(move || store.record_observation(&repo, &confirmed, tip)).await?
}

#[derive(Debug)]
pub struct Event {
    elapsed: std::time::Duration,
    pub key: Key,
    pub result: Result<Answer>,
}

pub struct Requests {
    window: u64,
    epoch: u64,
    next: u64,
    current: HashMap<Slot, (u64, Cancellation)>,
}

impl Requests {
    pub fn new(window: u64) -> Self {
        Self {
            window,
            epoch: 0,
            next: 0,
            current: HashMap::new(),
        }
    }
    pub fn reset(&mut self) {
        self.epoch += 1;
        for (_, (_, token)) in self.current.drain() {
            token.cancel()
        }
    }
    fn begin(&mut self, slot: Slot) -> (Key, Cancellation) {
        self.next += 1;
        let key = Key {
            window: self.window,
            epoch: self.epoch,
            slot,
            seq: self.next,
        };
        let token = Cancellation::default();
        if let Some((_, previous)) = self.current.insert(slot, (key.seq, token.clone())) {
            previous.cancel()
        }
        (key, token)
    }
    pub fn accept(&mut self, key: Key) -> bool {
        if key.window != self.window
            || key.epoch != self.epoch
            || !self
                .current
                .get(&key.slot)
                .is_some_and(|(n, _)| *n == key.seq)
        {
            return false;
        }
        self.current.remove(&key.slot);
        true
    }
}
impl Drop for Requests {
    fn drop(&mut self) {
        self.reset()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Open,
    Library,
    Refresh,
    Changes,
    History,
    Worktrees,
    Activity,
    Review,
    Commit,
}
pub struct Descriptor {
    pub command: Command,
    pub title: &'static str,
    pub key: &'static str,
}
impl Command {
    pub fn disabled(self, route: Route) -> Option<&'static str> {
        match self {
            Self::Open | Self::Library => None,
            _ if route == Route::Library => Some("Open a repository first"),
            _ => None,
        }
    }
}
pub fn commands() -> Vec<Descriptor> {
    use Command::*;
    [
        (Open, "Open Repository…", "o"),
        (Library, "Repositories", "O"),
        (Refresh, "Refresh", "r"),
        (Changes, "Changes", "1"),
        (History, "History", "2"),
        (Worktrees, "Worktrees", "3"),
        (Activity, "Activity", "4"),
        (Review, "Review Staged", "R"),
        (Commit, "Commit", "\r"),
    ]
    .into_iter()
    .map(|(command, title, key)| Descriptor {
        command,
        title,
        key,
    })
    .collect()
}

const SLOW_STATUS: std::time::Duration = std::time::Duration::from_secs(2);

/// One runtime for all windows. Each session has its own bounded UI inbox.
#[derive(Clone)]
struct Delivery {
    tx: mpsc::Sender<Event>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}
impl Delivery {
    async fn send(&self, event: Event) {
        if self.tx.send(event).await.is_ok()
            && let Some(wake) = &self.wake
        {
            wake();
        }
    }
}
type Dispatch = Arc<dyn Fn(Query, Key, Cancellation, Delivery) + Send + Sync>;
pub struct Service {
    library_revision: Arc<AtomicU64>,
    runtime: Option<tokio::runtime::Runtime>,
    scheduler: Arc<scheduler::Scheduler>,
    config: Vec<PathBuf>,
    dispatch: Dispatch,
}
impl Service {
    pub fn new(git: impl GitRead + GitWrite, store: impl Store) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .enable_all()
            .build()?;
        let handle = runtime.handle().clone();
        let config = git.config_paths();
        let scheduler = Arc::new(scheduler::Scheduler::new());
        let policy = scheduler.clone();
        let library_revision = Arc::new(AtomicU64::new(0));
        let revision = library_revision.clone();
        let git = Arc::new(git);
        let store: Arc<dyn Store> = Arc::new(store);
        let dispatch = Arc::new(move |query, key: Key, cancel: Cancellation, tx: Delivery| {
            let start = std::time::Instant::now();
            let git = git.clone();
            let store = store.clone();
            let policy = policy.clone();
            let revision = revision.clone();
            handle.spawn(async move {
                    let stop=cancel.clone();
                    let slow=match &query {
                        Query::Status(repo)=>Some((repo.clone(),git.clone(),policy.clone())),
                        _=>None,
                    };
                    // Waiting for a turn says nothing about this checkout.
                    let admitted=Arc::new(std::sync::OnceLock::new());
                    let began=admitted.clone();
                    // A panic must still produce an answer. Without one the
                    // window waits forever and can neither close nor quit.
                    let task=tokio::spawn(async move {
                        let cancel=stop;
                        let _read=policy.admit(&query,&cancel).await?;
                        let _=began.set(std::time::Instant::now());
                        if let Query::FilterFiles(paths, query) = query {
                            let stop=cancel.clone();
                            return tokio::task::spawn_blocking(move || {
                                let mut matches=Vec::new();
                                let needle=query.to_lowercase();
                                for (i,path) in paths.iter().enumerate() {
                                    if i%256==0 && stop.canceled(){anyhow::bail!("Canceled file search")}
                                    if needle.is_empty() || path.display().to_lowercase().contains(&needle){matches.push(i)}
                                }
                                Ok(Answer::FileMatches(query,matches))
                            }).await?;
                        }
                        if let Query::VerifySetup(item,path,reveal)=query {
                            return tokio::task::spawn_blocking(move || {
                                let location=match store.verify_setup(&item,&path) {
                                    Err(e) if reveal && path==item.destination => {
                                        let Some(stage)=item.preparation.as_ref() else {return Err(e)};
                                        store.verify_setup(&item,stage).map_err(|_|e)?
                                    }
                                    result=>result?,
                                };
                                Ok(Answer::SetupLocation(item,location,reveal))
                            }).await?;
                        }
                        if let Query::SetupNotices(dismiss,interactive) = query {
                            return tokio::task::spawn_blocking(move || {
                                if let Some(item)=dismiss {
                                    store.dismiss_setup(&item)?;
                                    revision.fetch_add(1,Ordering::Release);
                                }
                                Ok(Answer::SetupNotices(store.setup_notices()?,interactive))
                            }).await?;
                        }
                        if let Query::DraftPolicy(change) = query {
                            return tokio::task::spawn_blocking(move || {
                                Ok(Answer::DraftPolicy(
                                    store.draft_policy(change)?,
                                    change.is_some(),
                                ))
                            })
                            .await?;
                        }
                        if let Query::ReviewDraft(repo,request)=query {
                            let record=tokio::task::spawn_blocking(move ||store.message(&repo,request)).await??;
                            return Ok(Answer::ReviewDraft(record));
                        }
                        if let Query::Draft(repo, request) = query {
                            let saved = tokio::task::spawn_blocking(move || {
                                store.commit_draft(&repo, request)
                            })
                            .await??;
                            return Ok(Answer::Draft(saved));
                        }
                        if let Query::Write(mut plan) = query {
                            let group=policy.group(&plan.expected.repo.common);
                            let _writer=group.write(&cancel).await?;
                            plan.cancel = cancel.clone();
                            return Ok(Answer::Written(git.execute(plan, store).await?));
                        }
                        if let Query::Audit(repo) | Query::Archives(repo,_) = &query {
                            let observed=git.recovery_refs(repo,&cancel).await;
                            let cancel=cancel.clone();
                            if cancel.canceled() {anyhow::bail!("Canceled audit")}
                            let repo=repo.clone();
                            return tokio::task::spawn_blocking(move || {
                                // This independent observation can race external clients.
                                // Warnings are advisory, never authority for a repair.
                                let mut audit=observed.and_then(|refs|store.audit(&repo,refs)).unwrap_or_else(|error| {
                                    let message = if error.is::<operations::RepositoryBusy>() {
                                        "Git may still be running in another process. Check Activity → All Worktrees. Retry Recovery when the operation finishes."
                                    } else {
                                        "Could not check every protection. Retry Recovery when the checkout is idle."
                                    };
                                    operations::RecoveryAudit { notices: vec![message.into()], ..Default::default() }
                                });
                                if let Query::Archives(_,update)=query {
                                    let mut items=store.archives(&repo)?;
                                    // Explicit Recovery checks this checkout's saved contents on
                                    // the blocking worker. Ordinary startup only checks metadata.
                                    for item in &mut items {
                                        if cancel.canceled() {anyhow::bail!("Canceled recovery review.")}
                                        if let Some(path)=&item.path && item.oid.is_none()
                                            && store.read_copy(&repo,item.id).is_err() {
                                            item.access=operations::CopyAccess::Unavailable;
                                            item.expected=None;
                                            audit.notices.push(format!("Cannot verify copy #{} · {}\nPreserve the support folder. Arbor will refuse to restore or remove this file while it fails verification.",item.id,path.display()));
                                        }
                                    }
                                    Ok(Answer::Archives(items,store.allow_copies(update)?,audit))
                                } else {
                                    Ok(Answer::Audit(audit.notices))
                                }
                            }).await?;
                        }
                        if let Query::ReviewCopy(snapshot,id)=query{
                            let fresh=matches!(git.read(Query::Status(snapshot.repo.clone()),cancel.clone()).await,
                                 Ok(Answer::Status(s)) if s.index==snapshot.index && s.operation==snapshot.operation && s.status.head==snapshot.status.head);
                            if cancel.canceled(){anyhow::bail!("Cancelled recovery review.")}
                            return tokio::task::spawn_blocking(move||{
                                git.verify_checkout(&snapshot.repo)?;
                                let item=store.archives(&snapshot.repo)?.into_iter().find(|r|r.id==id && r.path.is_some() && r.oid.is_none()).ok_or_else(||anyhow::anyhow!("File copy unavailable. Reopen Recovery."))?;
                                let saved=store.read_copy(&snapshot.repo,id)?;
                                let current=if fresh{git.restore_preview(&snapshot,&item)}else{None};
                                Ok(Answer::CopyReview(snapshot,Box::new(operations::CopyReview{item,saved,current})))
                            }).await?;
                        }
                        if let Query::SaveBackup(stop,path)=query {
                            tokio::task::spawn_blocking(move||store.export_bytes(&stop.repo,path,&stop.data)).await??;
                            return Ok(Answer::Exported);
                        }
                        if let Query::SaveResolution(repo, path, text) = query {
                            tokio::task::spawn_blocking(move || {
                                store.export_draft(&repo, path, &text)
                            })
                            .await??;
                            return Ok(Answer::Exported);
                        }
                        if let Query::Export(repo, id, path) = query {
                            tokio::task::spawn_blocking(move || store.save_copy(&repo, id, path))
                                .await??;
                            return Ok(Answer::Exported);
                        }
                        if let Query::TreeInfo(current, tree) = query {
                            // Inspect the filesystem identity before allowing any repository Git command.
                            if !tree.prunable
                                && let Ok(Answer::Inspected(repo)) = git
                                    .read(Query::Inspect(tree.path.clone()), cancel.clone())
                                    .await
                                && repo.root.canonical == tree.path
                                && repo.common == current.common
                                && !repo.bare
                                && let Some(_reading) = {
                                    let check = repo.clone();
                                    let same = repo == current;
                                    tokio::task::spawn_blocking(move || -> Result<_> {
                                        if !same && !store.trusted(&check)? {return Ok(None);}
                                        Ok(store.checkout_lease(&check,store::CheckoutUse::Open).ok())
                                    }).await??
                                }
                                && let Ok(Answer::Status(data)) =
                                    git.read(Query::Status(repo), cancel.clone()).await
                                && data.status.head.as_ref().is_some_and(|head| {
                                    head.oid() == tree.head.as_ref() && match head {
                                        arbor_domain::Head::Detached(_) => tree.branch == "detached",
                                        _ => head.label() == tree.branch,
                                    }
                                })
                            {
                                let issue=if !tree.primary && !tree.locked && current!=data.repo && data.operation==arbor_domain::Operation::Idle && data.status.clean() {
                                    git.removal_issue(&data,&cancel).await
                                } else {None};
                                return Ok(Answer::TreeInfo(tree, Some(data),issue));
                            }
                            return Ok(Answer::TreeInfo(tree, None,None));
                        }
                        if let Query::PublicationTarget(s,id,sent) = query {
                            let Answer::VerifyHosts(_,hosts)=git.read(Query::VerifyHosts(s.clone()),cancel.clone()).await? else{
                                anyhow::bail!("Missing push endpoints.")
                            };
                            let check=tokio::task::spawn_blocking(move ||store.publication_check(&s.repo,id,&sent,hosts)).await??;
                            return Ok(Answer::PublicationTarget(Box::new(check)))
                        }
                        if let Query::CheckPublication(s,check) = query {
                            let observed=check_publication(&*git,store,s,&check,cancel.clone()).await?;
                            return Ok(Answer::CheckedPublication(check,observed))
                        }
                        if let Query::Activity(ref s, siblings) = query {
                            let r = s.repo.clone();
                            let (entries, unpublished) =
                                tokio::task::spawn_blocking(move || -> Result<_> {
                                    Ok((
                                        store.timeline(&r, siblings)?,
                                        store
                                            .publication_candidates(&r)
                                            .is_ok_and(|v| v.is_empty()),
                                    ))
                                })
                                .await??;
                            if let Answer::Activity(mut log) =
                                git.read(query, cancel.clone()).await?
                            {
                                log.entries = entries;
                                if !unpublished {
                                    log.undo_parent = None
                                }
                                return Ok(Answer::Activity(log));
                            }
                            anyhow::bail!("Invalid activity response")
                        }
                        if let Query::Local(action) = query {
                            let privacy=matches!(action,Local::Privacy(_));
                            let editing=!matches!(action, Local::Bookmarks | Local::Privacy(store::PrivacyEdit::Inspect));
                            let rows = tokio::task::spawn_blocking(move || store.library(action))
                                .await??;
                            // Even a closed or superseded originating window may
                            // have completed a mutation. Publish only after commit.
                            if editing {revision.fetch_add(1,Ordering::Release);}
                            return Ok(if privacy { Answer::Privacy(rows) }else{ Answer::Bookmarks(rows) });
                        }
                        let requested = match &query {
                            Query::Inspect(path) => Some(path.clone()),
                            _ => None,
                        };
                        let answer = if let Query::Setup(review,branch)=query {
                            let result=git.recorded_setup(review,branch,cancel.clone(),store.clone()).await;
                            revision.fetch_add(1,Ordering::Release);
                            Answer::Inspected(Arc::new(result?))
                        } else {
                            let (query,_idle)=policy.settle(query);
                            git.read(query, cancel.clone()).await?
                        };
                        if let Answer::Unversioned(path, folder)=answer {
                            return tokio::task::spawn_blocking(move|| {
                                store.check_setup(&folder)?;
                                Ok(Answer::Unversioned(path,folder))
                            }).await?;
                        }
                        if let Answer::ModuleInfo(parent, path, ModuleState::NeedsTrust(repo)) = answer {
                            // Never inherit parent trust. Release its reader before
                            // queueing for a nested read so three inspectors cannot deadlock.
                            drop(_read);
                            let nested=Query::Status(repo.clone());
                            let _child=policy.admit(&nested,&cancel).await?;
                            let check=repo.clone();
                            let lease=tokio::task::spawn_blocking(move || -> Result<_> {
                                let lease=store.checkout_lease(&check, store::CheckoutUse::Open)?;
                                git.verify_checkout(&check)?;
                                Ok(store.trusted(&check)?.then_some((lease,git)))
                            }).await??;
                            let state=if let Some((_lease,reader))=lease {
                                match reader.read(nested,cancel.clone()).await {
                                    Ok(Answer::Status(s)) if s.repo==repo => ModuleState::Ready(s),
                                    _ => ModuleState::Unavailable(repo),
                                }
                            } else { ModuleState::NeedsTrust(repo) };
                            return Ok(Answer::ModuleInfo(parent,path,state));
                        }
                        if let Answer::Inspected(repo) = answer {
                            return tokio::task::spawn_blocking(move || {
                                // A removal could have completed after inspection.
                                // Check physical identity again under the open lease.
                                let lease=store.checkout_lease(&repo,store::CheckoutUse::Open)?;
                                git.verify_checkout(&repo)?;
                                let trusted=store.trusted(&repo)?;
                                let selected=requested.filter(|path| *path!=repo.root.canonical);
                                Ok(Answer::Opening(repo,trusted,lease,selected))
                            }).await?;
                        }
                        Ok(answer)
                    });
                    let result=task.await.unwrap_or_else(|_|Err(anyhow::anyhow!(
                        "Arbor hit an internal error and stopped this task. Check Activity before you repeat a change."
                    )));
                    let slow=slow.filter(|_|result.is_ok()
                        && admitted.get().is_some_and(|at|at.elapsed()>=SLOW_STATUS))
                        // From here on a closed window or a write ends it.
                        .map(|(repo,git,policy)|{
                            let job=policy.plan_saving(&repo,&cancel);
                            (repo,git,policy,job)
                        });
                    if !cancel.canceled() || matches!(key.slot, Slot::Setup | Slot::Write) {
                        tx.send(Event { key, result, elapsed:start.elapsed() }).await;
                    }
                    // Every later read would be as slow. Save the file times
                    // Git just checked, once, after the answer is on screen.
                    // Any write to this repository and a closed window end it.
                    if !cancel.canceled()
                        && let Some((repo,git,policy,job))=slow
                        && let Some(_saving)=policy.save_times(&repo,job).await
                    {
                        let done=git.save_times(&repo,&cancel).await;
                        if !cancel.canceled() {policy.saved_times(&repo.git_dir,done);}
                    }
                });
        });
        Ok(Self {
            runtime: Some(runtime),
            library_revision,
            scheduler,
            config,
            dispatch,
        })
    }
    pub fn session(&self, window: u64) -> Session {
        let (tx, rx) = mpsc::channel(32);
        Session {
            diagnostics: diagnostics::Diagnostics::default(),
            handle: self.runtime.as_ref().unwrap().handle().clone(),
            watch: None,
            checkout_lease: None,
            scheduler: self.scheduler.clone(),
            config: self.config.clone(),
            group: None,
            revision: std::sync::atomic::AtomicU64::new(0),
            rest: Default::default(),
            library_revision: self.library_revision.clone(),
            seen_library: self.library_revision.load(Ordering::Acquire),
            requests: Requests::new(window),
            dispatch: self.dispatch.clone(),
            delivery: Delivery { tx, wake: None },
            rx,
        }
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(std::time::Duration::from_secs(2))
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop_saving();
    }
}
pub struct Session {
    diagnostics: diagnostics::Diagnostics,
    library_revision: Arc<AtomicU64>,
    seen_library: u64,
    handle: tokio::runtime::Handle,
    watch: Option<watch::Subscription>,
    checkout_lease: Option<operations::Lease>,
    scheduler: Arc<scheduler::Scheduler>,
    config: Vec<PathBuf>,
    group: Option<Arc<scheduler::Repository>>,
    revision: std::sync::atomic::AtomicU64,
    /// No automatic refresh before this.
    rest: std::cell::Cell<Option<std::time::Instant>>,
    requests: Requests,
    dispatch: Dispatch,
    delivery: Delivery,
    rx: mpsc::Receiver<Event>,
}
impl Session {
    /// Register before dispatching. The worker only signals that the bounded
    /// inbox has data. The owning event loop still validates every key in poll.
    pub fn on_ready(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        self.delivery.wake = Some(Arc::new(wake));
    }
    pub fn has_events(&self) -> bool {
        !self.rx.is_empty()
    }
    pub fn watch(&mut self, repo: Arc<Checkout>, lease: operations::Lease) {
        self.checkout_lease = Some(lease);
        let group = self.scheduler.group(&repo.common);
        *self.revision.get_mut() = group.generation();
        self.group = Some(group);
        self.watch = Some(watch::Subscription::start(
            &self.handle,
            repo,
            self.config.clone(),
        ));
    }
    pub fn activated(&self) {
        // Someone is looking now.
        self.rest.set(None);
        if let Some(watch) = &self.watch {
            watch.hint();
        }
    }
    pub fn changed(&self) -> bool {
        if self.pending(Slot::Write) || self.pending(Slot::Status) {
            return false;
        }
        // Leave a large repository idle at least twice as long as it takes to
        // read, however often its files change. The change is not forgotten.
        if self
            .rest
            .get()
            .is_some_and(|until| std::time::Instant::now() < until)
        {
            return false;
        }
        let shared = self.group.as_ref().is_some_and(|g| {
            let current = g.generation();
            self.revision
                .swap(current, std::sync::atomic::Ordering::Relaxed)
                != current
        });
        self.watch
            .as_ref()
            .is_some_and(watch::Subscription::take_dirty)
            || shared
    }
    pub fn tracked_preview(&self) -> Option<Arc<TrackedPreview>> {
        self.requests.current.get(&Slot::Status)?.1.tracked()
    }
    pub fn watch_failed(&self) -> bool {
        self.watch.as_ref().is_some_and(watch::Subscription::failed)
    }
    pub fn pending(&self, slot: Slot) -> bool {
        self.requests.current.contains_key(&slot)
    }
    pub fn progress(&self, slot: Slot) -> Option<TransferProgress> {
        let (_, token) = self.requests.current.get(&slot)?;
        if token.canceled() {
            None
        } else {
            token.progress()
        }
    }
    pub fn cancel(&self, slot: Slot) {
        if let Some((_, token)) = self.requests.current.get(&slot) {
            token.cancel()
        }
    }
    pub fn invalidate(&mut self, slot: Slot) {
        if let Some((_, token)) = self.requests.current.remove(&slot) {
            token.cancel();
            if slot == Slot::Status {
                // This read already consumed the change that started it.
                self.activated();
            }
        }
    }
    fn stop_saving(&self) {
        if let Some(group) = &self.group {
            group.stop_saving();
        }
    }
    pub fn reset(&mut self) {
        self.watch = None;
        self.checkout_lease = None;
        self.stop_saving();
        self.group = None;
        self.diagnostics.reset();
        self.requests.reset()
    }
    pub fn library_changed(&self) -> bool {
        self.library_revision.load(Ordering::Acquire) != self.seen_library
    }
    pub fn request(&mut self, q: Query) {
        // Capture before reading. A concurrent change must schedule another
        // observation even when its completion beats the list response.
        if matches!(q, Query::Local(Local::Bookmarks)) {
            self.seen_library = self.library_revision.load(Ordering::Acquire);
        }
        if self.pending(Slot::Write) && matches!(q.slot(), Slot::Write | Slot::Status) {
            if q.slot() == Slot::Status {
                self.activated();
            }
            return;
        }
        if q.slot() == Slot::Write {
            for slot in [
                Slot::Status,
                Slot::Detail,
                Slot::CommitInfo,
                Slot::Inventory,
                Slot::Activity,
            ] {
                // A search goes on. It reads commits that no write changes, and
                // nothing would start it again if the write fails.
                self.invalidate(slot);
            }
        } else if q.slot() == Slot::Status {
            if let Some(group) = &self.group {
                *self.revision.get_mut() = group.generation();
            }
            if let Some(watch) = &self.watch {
                watch.take_dirty();
            }
        }
        let (key, token) = self.requests.begin(q.slot());
        (self.dispatch)(q, key, token, self.delivery.clone());
    }
    pub fn diagnostics(&self) -> &diagnostics::Diagnostics {
        &self.diagnostics
    }
    pub fn poll(&mut self) -> Option<(Slot, Result<Answer>)> {
        while let Ok(event) = self.rx.try_recv() {
            if self.requests.accept(event.key) {
                self.diagnostics
                    .record(event.key.slot, event.elapsed, &event.result);
                if event.key.slot == Slot::Status {
                    let pause = (event.elapsed * 2).min(std::time::Duration::from_secs(10));
                    self.rest.set(Some(std::time::Instant::now() + pause));
                }
                return Some((event.key.slot, event.result));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrong_window_stale_and_duplicate_requests_cannot_land() {
        let mut r = Requests::new(3);
        let (old, c) = r.begin(Slot::Detail);
        let (fresh, _) = r.begin(Slot::Detail);
        assert!(c.canceled());
        assert!(!r.accept(old));
        assert!(!r.accept(Key { window: 1, ..fresh }));
        assert!(r.accept(fresh));
        assert!(!r.accept(fresh));
        let (other, c) = r.begin(Slot::History);
        r.reset();
        assert!(c.canceled());
        assert!(!r.accept(other));
    }
    #[tokio::test]
    async fn cancel_before_subscription_is_sticky() {
        let c = Cancellation::default();
        c.cancel();
        tokio::time::timeout(std::time::Duration::from_millis(100), c.wait())
            .await
            .unwrap()
    }
}
