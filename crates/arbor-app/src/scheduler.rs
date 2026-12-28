//! Limits shared by all windows, including different checkouts of one repository.
//! The storage lease remains the interprocess authority for mutations.
use crate::{Cancellation, Query};
use anyhow::{Result, bail};
use arbor_domain::{Checkout, FileIdentity};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(crate) struct Repository {
    readers: Arc<Semaphore>,
    writer: Arc<Semaphore>,
    changes: AtomicU64,
    saving: Mutex<Saving>,
}
/// Saving file times in the background holds the writer permit. It must not
/// start while a write is queued, and any write ends it.
#[derive(Default)]
struct Saving {
    running: Option<Cancellation>,
    queued_writes: usize,
}
struct Queued<'a>(&'a Repository);
impl Drop for Queued<'_> {
    fn drop(&mut self) {
        self.0.saving().queued_writes -= 1;
    }
}
impl Repository {
    fn new() -> Self {
        Self {
            readers: Arc::new(Semaphore::new(2)),
            writer: Arc::new(Semaphore::new(1)),
            changes: AtomicU64::new(0),
            saving: Mutex::default(),
        }
    }
    fn saving(&self) -> std::sync::MutexGuard<'_, Saving> {
        self.saving.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub fn stop_saving(&self) {
        if let Some(running) = &self.saving().running {
            running.cancel();
        }
    }
    pub fn generation(&self) -> u64 {
        self.changes.load(Ordering::Acquire)
    }
    pub async fn write(self: &Arc<Self>, cancel: &Cancellation) -> Result<Writer> {
        self.saving().queued_writes += 1;
        let _queued = Queued(self);
        self.stop_saving();
        let permit = take(self.writer.clone(), cancel).await?;
        Ok(Writer {
            repo: self.clone(),
            _permit: permit,
        })
    }
}
pub(crate) struct Writer {
    repo: Arc<Repository>,
    _permit: OwnedSemaphorePermit,
}
impl Drop for Writer {
    fn drop(&mut self) {
        // Reconcile siblings even after an uncertain result, cancellation, or
        // loss of the originating window, independently of filesystem hints.
        self.repo.changes.fetch_add(1, Ordering::Release);
    }
}

pub(crate) struct SavingTimes {
    repo: Arc<Repository>,
    _permit: OwnedSemaphorePermit,
}
impl Drop for SavingTimes {
    fn drop(&mut self) {
        self.repo.saving().running = None;
    }
}

pub(crate) struct Scheduler {
    groups: Mutex<HashMap<FileIdentity, Weak<Repository>>>,
    slow: Mutex<HashMap<FileIdentity, std::time::Instant>>,
    global: Arc<Semaphore>,
}
impl Scheduler {
    pub fn new() -> Self {
        Self {
            groups: Mutex::new(HashMap::new()),
            slow: Mutex::new(HashMap::new()),
            global: Arc::new(Semaphore::new(3)),
        }
    }
    /// Saving file times rewrites the index. Do that only while no write of
    /// ours is reviewing or replacing it, and keep others out meanwhile.
    pub fn settle(&self, query: Query) -> (Query, Option<OwnedSemaphorePermit>) {
        let Query::Rescan(repo, true) = query else {
            return (query, None);
        };
        let idle = self
            .group(&repo.common)
            .writer
            .clone()
            .try_acquire_owned()
            .ok();
        (Query::Rescan(repo, idle.is_some()), idle)
    }
    /// Start saving file times after a slow status, unless that finished in
    /// the last ten minutes or a write is running or waiting.
    pub fn save_times(&self, repo: &Checkout, cancel: &Cancellation) -> Option<SavingTimes> {
        {
            let mut slow = self.slow.lock().unwrap_or_else(|p| p.into_inner());
            slow.retain(|_, at| at.elapsed().as_secs() < 600);
            if slow.contains_key(&repo.git_dir) {
                return None;
            }
        }
        let group = self.group(&repo.common);
        let mut saving = group.saving();
        if saving.queued_writes > 0 {
            return None;
        }
        let permit = group.writer.clone().try_acquire_owned().ok()?;
        saving.running = Some(cancel.clone());
        drop(saving);
        Some(SavingTimes {
            repo: group,
            _permit: permit,
        })
    }
    pub fn saved_times(&self, git_dir: &FileIdentity) {
        let mut slow = self.slow.lock().unwrap_or_else(|p| p.into_inner());
        slow.insert(git_dir.clone(), std::time::Instant::now());
    }
    pub fn group(&self, common: &FileIdentity) -> Arc<Repository> {
        let mut groups = self
            .groups
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(group) = groups.get(common).and_then(Weak::upgrade) {
            return group;
        }
        groups.retain(|_, v| v.strong_count() != 0);
        let group = Arc::new(Repository::new());
        groups.insert(common.clone(), Arc::downgrade(&group));
        group
    }
    async fn read(&self, common: &FileIdentity, cancel: &Cancellation) -> Result<Reader> {
        let group = self.group(common);
        let local = take(group.readers.clone(), cancel).await?;
        let global = take(self.global.clone(), cancel).await?;
        Ok(Reader {
            _local: local,
            _global: global,
            _repo: group,
        })
    }
    pub async fn admit(&self, query: &Query, cancel: &Cancellation) -> Result<Option<Reader>> {
        use Query::*;
        let repo = match query {
            Status(r)
            | Rescan(r, _)
            | OpenFile(r, ..)
            | Files(r, ..)
            | Trace(r, ..)
            | Message(r, ..)
            | CommitInfo(r, ..)
            | StoredCommit(r, ..)
            | StoredMessage(r, ..)
            | HistoryPatch(r, ..)
            | HistoryComparison(r, ..)
            | SinceFork(r, ..)
            | Preview(r, ..)
            | TreeInfo(r, ..)
            | Trees(r)
            | Stashes(r)
            | Patch(r, ..)
            | History(r, ..)
            | Audit(r)
            | Archives(r, ..) => r,
            Activity(s, ..)
            | InspectProtection(s, ..)
            | ReviewCopy(s, ..)
            | ReviewStashApply(s, ..)
            | StashPreview(s, ..)
            | InspectBranch(s, ..)
            | InspectTag(s, ..)
            | ChangeReview(s, ..)
            | MergeReview(s, ..)
            | PublicationTarget(s, ..)
            | CheckPublication(s, ..)
            | VerifyHosts(s)
            | Observe(s, ..)
            | PushHosts(s, ..)
            | ModuleInfo(s, ..)
            | Batch(s, ..)
            | Inspection(s, ..)
            | Series(s, ..)
            | RemoteList(s)
            | TestRemote(s, ..)
            | Settings(s)
            | Amend(s)
            | Remotes(s, ..)
            | Prepare(s, ..)
            | Conflict(s, ..) => &s.repo,
            Excerpt(plan) => &plan.expected.repo,
            // Bookkeeping, setup, discovery and writes don't compete for
            // read slots. The Git adapter separately caps the child count.
            FilterFiles(..)
            | Local(..)
            | Write(..)
            | Inspect(..)
            | Probe
            | ReviewDraft(..)
            | Draft(..)
            | DraftPolicy(..)
            | SetupNotices(..)
            | VerifySetup(..)
            | Setup(..)
            | ReviewSetup { .. }
            | ReviewFolder(..)
            | SaveBackup(..)
            | SaveResolution(..)
            | Export(..) => return Ok(None),
        };
        self.read(&repo.common, cancel).await.map(Some)
    }
}
pub(crate) struct Reader {
    _local: OwnedSemaphorePermit,
    _global: OwnedSemaphorePermit,
    _repo: Arc<Repository>,
}
async fn take(permit: Arc<Semaphore>, cancel: &Cancellation) -> Result<OwnedSemaphorePermit> {
    tokio::select! {
        biased;
        _=cancel.wait()=>bail!("Canceled while queued."),
        p=permit.acquire_owned()=>Ok(p?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::time::timeout;
    fn id(i: u64) -> FileIdentity {
        FileIdentity {
            device: 1,
            inode: i,
            canonical: format!("/test/{i}").into(),
        }
    }

    #[tokio::test]
    async fn readers_share_checkout_limits_and_reserve_capacity_for_a_writer() {
        let s = Scheduler::new();
        let c = Cancellation::default();
        let a = id(1);
        let first = s.read(&a, &c).await.unwrap();
        let second = s.read(&a, &c).await.unwrap();
        let wait = Duration::from_millis(15);
        assert!(timeout(wait, s.read(&a, &c)).await.is_err());
        let third = s.read(&id(2), &c).await.unwrap();
        assert!(timeout(wait, s.read(&id(3), &c)).await.is_err());
        let writer = timeout(wait, s.group(&a).write(&c)).await.unwrap().unwrap();
        drop((writer, first, second, third));
        assert_eq!(s.global.available_permits(), 3);
        let one = s.read(&a, &c).await.unwrap();
        assert_eq!(one._repo.readers.available_permits(), 1);
    }
    #[tokio::test]
    async fn saving_file_times_yields_to_every_write_and_is_repeated_until_done() {
        let s = Scheduler::new();
        let repo = Checkout {
            root: id(1),
            git_dir: id(2),
            common: id(3),
            bare: false,
        };
        let c = Cancellation::default();
        let token = Cancellation::default();
        let saving = s.save_times(&repo, &token).unwrap();
        assert!(s.save_times(&repo, &c).is_none());
        let group = s.group(&repo.common);
        let write = tokio::spawn(async move { group.write(&Cancellation::default()).await });
        timeout(Duration::from_secs(5), token.wait()).await.unwrap();
        drop(saving);
        let writer = write.await.unwrap().unwrap();
        assert!(s.save_times(&repo, &c).is_none());
        drop(writer);
        // It was cut short, so it may try again. Once finished it rests.
        drop(s.save_times(&repo, &c).unwrap());
        s.saved_times(&repo.git_dir);
        assert!(s.save_times(&repo, &c).is_none());
        assert!(!c.canceled());
    }
    #[tokio::test]
    async fn queued_cancel_has_no_side_effect_and_siblings_receive_final_generation() {
        let s = Scheduler::new();
        let c = Cancellation::default();
        let a = s.group(&id(1));
        let sibling = s.group(&id(1));
        let other = s.group(&id(2));
        let writer = a.write(&c).await.unwrap();
        let queued = Cancellation::default();
        let (result, ()) = tokio::join!(sibling.write(&queued), async {
            tokio::task::yield_now().await;
            queued.cancel()
        });
        assert!(result.is_err());
        assert_eq!(sibling.generation(), 0);
        let parallel = other.write(&c).await.unwrap();
        drop(writer);
        assert_eq!(sibling.generation(), 1);
        assert_eq!(other.generation(), 0);
        let next = sibling.write(&c).await.unwrap();
        drop((parallel, next));
        assert_eq!(a.generation(), 2);
    }
}
