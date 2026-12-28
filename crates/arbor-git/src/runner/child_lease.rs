//! Carry the advisory lock through a writer's exec. If Arbor dies in a
//! commit hook, a second instance must still see the repository as busy.
//! No database, backup, or checkout contents are passed to the child.
use arbor_app::operations::Lease;
use rustix::io::{FdFlags, fcntl_dupfd_cloexec, fcntl_setfd};
use std::sync::Arc;
use tokio::process::Command;

/// Start setup inside the open folder even if a process moved it while
/// the command was waiting for a child slot. No descriptor escapes exec.
pub(super) fn enter_directory(command: &mut Command, dir: &std::fs::File) -> std::io::Result<()> {
    let fd = fcntl_dupfd_cloexec(dir, 3)?;
    // SAFETY: the duplicate is owned by the closure. fchdir is async-signal-safe,
    // and mapping errno here needs no allocation or synchronization.
    #[expect(unsafe_code, reason = "Only change the child’s working directory")]
    unsafe {
        command.pre_exec(move || rustix::process::fchdir(&fd).map_err(Into::into));
    }
    Ok(())
}

pub(super) fn install(command: &mut Command, leases: &[Arc<Lease>]) -> std::io::Result<()> {
    for lease in leases {
        // Duplicate before fork and outside stdin, stdout and stderr. Never
        // clear CLOEXEC in Arbor, even transiently during concurrent spawns.
        let fd = fcntl_dupfd_cloexec(lease.as_ref(), 3)?;
        // SAFETY: the closure owns the duplicate for the command lifetime.
        // Between fork and exec it only calls async-signal-safe fcntl and
        // maps an errno to an OS error. No locks, allocation, logging, or
        // destructor runs in the child. Failure prevents Git from starting.
        #[expect(unsafe_code, reason = "Only the forked writer may inherit the lock")]
        unsafe {
            command.pre_exec(move || fcntl_setfd(&fd, FdFlags::empty()).map_err(Into::into));
        }
    }
    Ok(())
}

/// Lead a new session, and so a new process group. Without a terminal, a hook
/// fails at once instead of waiting for input nobody can see.
pub(super) fn own_session(command: &mut Command) {
    // SAFETY: runs only in the forked child. setsid is async-signal-safe and
    // mapping errno needs no allocation or synchronization.
    #[expect(unsafe_code, reason = "Only change the child’s session")]
    unsafe {
        command.pre_exec(|| rustix::process::setsid().map(drop).map_err(Into::into));
    }
}

/// A launcher such as nohup leaves SIGINT ignored, and exec preserves that. A
/// hook could then neither see nor trap the first request to stop a write.
pub(super) fn accept_interrupt(command: &mut Command) {
    use nix::sys::signal::{SigHandler, Signal, signal};
    // SAFETY: runs only in the forked child. signal is async-signal-safe and
    // restores a default action, with no handler, allocation or locking.
    #[expect(unsafe_code, reason = "Only change the child’s signal disposition")]
    unsafe {
        command.pre_exec(|| {
            signal(Signal::SIGINT, SigHandler::SigDfl)
                .map(drop)
                .map_err(Into::into)
        });
    }
}

/// Dropping a write future can abandon a live process before wait returns.
/// An explicit unlock would also release the child's inherited lock.
pub(super) struct InFlight<'a>(pub(super) &'a [Arc<Lease>]);

impl InFlight<'_> {
    pub(super) fn reaped(&mut self) {
        self.0 = &[];
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        for lease in self.0 {
            lease.release_on_last_close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::File, process::Stdio, time::Duration};

    #[tokio::test]
    async fn abandoned_wait_retains_only_the_writers_locks_until_last_close() {
        let dir = tempfile::tempdir().unwrap();
        let open = |name: &str| {
            File::options()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(dir.path().join(name))
                .unwrap()
        };
        let lease = |name| Arc::new(Lease::acquire(open(name)).unwrap());
        let locks = [lease("common"), lease("removal")];
        let unrelated = lease("other");
        let mut command = Command::new("/bin/cat");
        command
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .kill_on_drop(true);
        install(&mut command, &locks).unwrap();
        let mut child = command.spawn().unwrap();
        drop(command);
        drop(InFlight(&locks));
        drop(locks);
        // Even a concurrently open lock deferred to last close must not
        // escape into this writer when it belongs to a different operation.
        unrelated.release_on_last_close();
        drop(unrelated);
        let wait_free = |name: &'static str| async move {
            tokio::time::timeout(Duration::from_secs(3), async {
                while Lease::acquire(open(name)).is_err() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        };
        wait_free("other").await;
        assert!(child.try_wait().unwrap().is_none());
        for name in ["common", "removal"] {
            assert!(Lease::acquire(open(name)).is_err());
        }
        drop(child.stdin.take());
        assert!(child.wait().await.unwrap().success());
        wait_free("common").await;
        wait_free("removal").await;
    }
}
