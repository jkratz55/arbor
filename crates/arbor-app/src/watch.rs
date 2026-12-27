use crate::Cancellation;
use arbor_domain::Checkout;
use notify::{EventKind, RecursiveMode, Watcher};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};
use tokio::time::{Instant, MissedTickBehavior};

/// Never create or tear down FSEvents on the native event loop.
pub struct Subscription {
    cancel: Cancellation,
    dirty: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
}
impl Drop for Subscription {
    fn drop(&mut self) {
        self.cancel.cancel()
    }
}
impl Subscription {
    pub fn start(
        handle: &tokio::runtime::Handle,
        repo: Arc<Checkout>,
        config: Vec<PathBuf>,
    ) -> Self {
        let cancel = Cancellation::default();
        let dirty = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        handle.spawn(run(
            repo,
            config,
            cancel.clone(),
            dirty.clone(),
            failed.clone(),
        ));
        Self {
            cancel,
            dirty,
            failed,
        }
    }
    pub fn hint(&self) {
        self.dirty.store(true, Ordering::Release)
    }
    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
}

const QUIET: Duration = Duration::from_millis(150);
const MAX_BURST: Duration = Duration::from_secs(1);
const FALLBACK: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Burst {
    limit: Option<Instant>,
    due: Option<Instant>,
}
impl Burst {
    fn push(&mut self, now: Instant) {
        let limit = *self.limit.get_or_insert(now + MAX_BURST);
        self.due = Some(limit.min(now + QUIET));
    }
}

// Watch only known config files outside the working copy. Polling their
// metadata handles absent files and atomic rename without watching $HOME.
#[derive(PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    change: (i64, i64),
}
fn config_stamp(path: &Path) -> Option<Stamp> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let m = path.metadata().ok()?;
    Some(Stamp {
        size: m.len(),
        modified: m.modified().ok(),
        #[cfg(unix)]
        inode: m.ino(),
        #[cfg(unix)]
        change: (m.ctime(), m.ctime_nsec()),
    })
}
async fn sample(paths: &[PathBuf]) -> Vec<Option<Stamp>> {
    let files = paths.to_vec();
    tokio::task::spawn_blocking(move || files.iter().map(|p| config_stamp(p)).collect())
        .await
        .unwrap_or_default()
}

async fn run(
    repo: Arc<Checkout>,
    config: Vec<PathBuf>,
    cancel: Cancellation,
    dirty: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
) {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let degraded = failed.clone();
    let watcher = tokio::task::spawn_blocking(move || -> notify::Result<_> {
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                match event {
                    Err(_) => degraded.store(true, Ordering::Release),
                    Ok(ref e) if e.need_rescan() => {}
                    Ok(notify::Event {
                        kind: EventKind::Access(_),
                        ..
                    }) => return,
                    Ok(_) => {}
                }
                // A saturated inbox already has a full rescan pending.
                let _ = tx.try_send(());
            })?;
        let root = &repo.root.canonical;
        watcher.watch(root, RecursiveMode::Recursive)?;
        if !repo.common.canonical.starts_with(root) {
            watcher.watch(&repo.common.canonical, RecursiveMode::Recursive)?;
        }
        if !repo.git_dir.canonical.starts_with(root)
            && !repo.git_dir.canonical.starts_with(&repo.common.canonical)
        {
            watcher.watch(&repo.git_dir.canonical, RecursiveMode::Recursive)?;
        }
        Ok(watcher)
    })
    .await;
    let mut connected = matches!(watcher, Ok(Ok(_)));
    if !connected {
        failed.store(true, Ordering::Release);
    }
    let mut settings = sample(&config).await;
    // Close the gap between the initial status request and watcher registration.
    dirty.store(true, Ordering::Release);
    let mut burst = Burst::default();
    let mut poll = tokio::time::interval(FALLBACK);
    let mut check = tokio::time::interval(Duration::from_secs(2));
    for t in [&mut poll, &mut check] {
        t.set_missed_tick_behavior(MissedTickBehavior::Skip);
        t.tick().await;
    }
    loop {
        tokio::select! {
            biased;
            _=cancel.wait()=>break,
            _=tokio::time::sleep_until(burst.due.unwrap_or_else(Instant::now)),if burst.due.is_some()=>{
                burst=Burst::default();
                dirty.store(true,Ordering::Release);
            }
            _=poll.tick()=>{
                if failed.load(Ordering::Acquire){dirty.store(true,Ordering::Release)}
            }
            _=check.tick(),if !config.is_empty()=>{
                let next=sample(&config).await;
                if next!=settings{settings=next;dirty.store(true,Ordering::Release)}
            }
            event=rx.recv(),if connected=>{
                if event.is_none(){
                    connected=false;
                    failed.store(true,Ordering::Release);
                    dirty.store(true,Ordering::Release);
                }else{burst.push(Instant::now());}
            }
        }
    }
    let _ = tokio::task::spawn_blocking(move || drop(watcher)).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quiet_delay_has_a_hard_deadline_under_continuous_events() {
        let now = Instant::now();
        let mut burst = Burst::default();
        burst.push(now);
        assert_eq!(burst.due, Some(now + QUIET));
        for n in 1..=99 {
            burst.push(now + Duration::from_millis(n * 10));
            assert_eq!(
                burst.due,
                Some(now + Duration::from_millis((n * 10 + 150).min(1000)))
            );
        }
    }
}
