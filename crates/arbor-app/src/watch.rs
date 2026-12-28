use crate::Cancellation;
use arbor_domain::Checkout;
use notify::{EventKind, RecursiveMode, Watcher};
use std::{
    ffi::OsStr,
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

/// Files which even a read-only git status creates or touches. Reacting to
/// them would start another read, which touches them again, forever. None of
/// them changes what Arbor shows without a ref or the index changing too.
fn noise(path: &Path, git_dirs: &[PathBuf]) -> bool {
    let Some(inside) = git_dirs.iter().find_map(|dir| path.strip_prefix(dir).ok()) else {
        return false;
    };
    let own = |name: &OsStr| {
        let name = name.as_encoded_bytes();
        matches!(
            name,
            b"objects" | b"lfs" | b"fsmonitor--daemon" | b"fsmonitor--daemon.ipc"
        ) || name.starts_with(b"sharedindex")
    };
    let Some(dir) = git_dirs.iter().find(|dir| path.starts_with(dir)) else {
        return false;
    };
    // Linked worktrees and submodules repeat the layout below their own name,
    // which may be any of these words. A submodule name can have several
    // parts, so its folder is the first one that holds a HEAD.
    let mut dir = dir.clone();
    let mut names = inside.components().map(|part| part.as_os_str());
    loop {
        let Some(name) = names.next() else {
            return false;
        };
        if name != "modules" && name != "worktrees" {
            return own(name);
        }
        dir.push(name);
        loop {
            let Some(part) = names.next() else {
                return false;
            };
            dir.push(part);
            if name == "worktrees" || dir.join("HEAD").is_file() {
                break;
            }
        }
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
    let private = [
        repo.common.canonical.clone(),
        repo.git_dir.canonical.clone(),
    ];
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
                    Ok(ref e)
                        if !e.paths.is_empty() && e.paths.iter().all(|p| noise(p, &private)) =>
                    {
                        return;
                    }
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
    fn only_files_that_reads_touch_are_ignored() {
        let root = std::env::temp_dir().join(format!("arbor-noise-{}", std::process::id()));
        let git = root.join(".git");
        for module in ["a/b", "third_party/objects", "a/b/modules/lfs"] {
            let dir = git.join("modules").join(module);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("HEAD"), "").unwrap();
        }
        let dirs = [git.clone(), git.clone()];
        let noise = |path: &str| noise(&root.join(path), &dirs);
        for path in [
            ".git/sharedindex.0a1b",
            ".git/sharedindex_Xy12",
            ".git/lfs/tmp",
            ".git/objects/0a/1b",
            ".git/fsmonitor--daemon/cookies/1-2",
            ".git/modules/a/b/lfs/tmp",
            ".git/modules/third_party/objects/objects/0a",
            ".git/modules/a/b/modules/lfs/lfs/tmp",
            ".git/worktrees/w/sharedindex.0a",
            ".git/worktrees/lfs/lfs/tmp",
        ] {
            assert!(noise(path), "{path}");
        }
        for path in [
            ".git",
            ".git/index",
            ".git/HEAD.lock",
            ".git/refs/heads/objects/one",
            ".git/modules/a/b/refs/heads/lfs/x",
            ".git/modules/a/b/index",
            ".git/modules/third_party/objects/HEAD",
            ".git/modules/a/b/modules/lfs/index",
            ".git/worktrees/lfs/index",
            ".git/worktrees/objects/HEAD",
            "objects/file",
            "lfs/tmp",
        ] {
            assert!(!noise(path), "{path}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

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
