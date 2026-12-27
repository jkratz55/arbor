//! Keep file I/O off the async runtime. The private directory is owned by
//! this job until it succeeds, even if its requesting future is dropped.
use super::*;
use crate::observation::{Stamp, stamp};
use rustix::fs::{Mode, OFlags, fstatvfs, open};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;

pub(super) async fn prepare(
    git: &Runner,
    repo: Arc<Checkout>,
    token: Cancellation,
) -> Result<PrivateIndex> {
    let git = git.clone();
    tokio::task::spawn_blocking(move || copy(git, &repo, &token))
        .await
        .context("The index preparation worker stopped.")?
}

fn copy(git: Runner, repo: &Checkout, token: &Cancellation) -> Result<PrivateIndex> {
    ensure!(!token.canceled(), "Canceled");
    verify(repo)?;
    let dir = tempfile::Builder::new()
        .prefix("arbor-index-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let path = dir.path().join("index");
    let source = repo.git_dir.canonical.join("index");
    let original = stamp(&source)?;
    if let Some(expected) = original.as_ref() {
        let file = fs::File::from(open(
            &source,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )?);
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && Stamp::from(&meta) == *expected,
            "Index changed before copying. Refresh first."
        );
        let mut output = fs::File::create_new(&path)?;
        let vfs = fstatvfs(&output).context("Cannot check free space for the temporary index.")?;
        space_for_copy(meta.len(), vfs.f_bavail, vfs.f_frsize)?;
        transfer(&file, &mut output, meta.len(), token)?;
        ensure!(
            Stamp::from(&file.metadata()?) == *expected
                && original == stamp(&source)?
                && output.metadata()?.len() == meta.len(),
            "Index changed while preparing. Refresh first."
        );
        // A newer timestamp can hide a same-tick edit from Git's racy
        // index check. A coarser timestamp is safe only if it is earlier.
        let boundary = meta.modified()?;
        output.set_modified(boundary)?;
        ensure!(
            output.metadata()?.modified()? <= boundary,
            "Cannot preserve index timestamps while preparing. Check temporary storage."
        );
    }
    ensure!(!token.canceled(), "Canceled");
    Ok(PrivateIndex {
        _directory: dir,
        runner: git.for_staging_index(path),
        source: original,
    })
}

fn space_for_copy(len: u64, blocks: u64, unit: u64) -> Result<()> {
    // Git can hold both the copied index and its rewritten lock file.
    // This estimate cannot reserve space. Still check every write below.
    ensure!(
        len <= blocks.saturating_mul(unit) / 2,
        "Insufficient temporary space for the Git index and its replacement. Free space and try again."
    );
    Ok(())
}

fn transfer(
    mut input: impl Read,
    mut out: impl Write,
    len: u64,
    token: &Cancellation,
) -> Result<()> {
    let mut buf = vec![0; len.min(256 * 1024) as usize];
    let mut done = 0;
    let mut percent = None;
    while done < len {
        ensure!(!token.canceled(), "Canceled");
        let n = (len - done).min(buf.len() as u64) as usize;
        input
            .read_exact(&mut buf[..n])
            .context("Cannot read the complete Git index. Refresh and check the checkout.")?;
        ensure!(!token.canceled(), "Canceled");
        out.write_all(&buf[..n])
            .context("Cannot write the temporary index. Check available disk space.")?;
        done += n as u64;
        let next = ((done as u128 * 100) / len as u128) as u8;
        if len >= 4 * MIB as u64 && percent != Some(next) {
            percent = Some(next);
            token.report(arbor_app::TransferProgress {
                phase: "Copying the index",
                percent,
                amount: Some(arbor_app::TransferAmount {
                    hundredths: ((done as u128 * 100) / MIB as u128) as u64,
                    unit: "MiB",
                }),
            });
        }
    }
    ensure!(!token.canceled(), "Canceled");
    out.flush()
        .context("Cannot finish the temporary index. Check available disk space.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_space_for_both_files_without_arithmetic_overflow() {
        assert!(space_for_copy(4096, 2, 4096).is_ok());
        assert!(space_for_copy(4097, 2, 4096).is_err());
        assert!(space_for_copy(1, 0, 4096).is_err());
        assert!(space_for_copy(u64::MAX, u64::MAX, 4096).is_err());
        assert!(space_for_copy(500 * MIB as u64, u64::MAX, 4096).is_ok());
    }

    #[test]
    fn short_reads_and_failed_writes_never_count_as_complete() {
        let token = Cancellation::default();
        assert!(transfer(b"ab".as_slice(), std::io::sink(), 3, &token).is_err());
        let mut short = [0; 2];
        assert!(transfer(b"abc".as_slice(), &mut short[..], 3, &token).is_err());
        let mut copied = Vec::new();
        transfer(b"abcd".as_slice(), &mut copied, 3, &token).unwrap();
        assert_eq!(copied, b"abc");
    }

    #[test]
    fn cancellation_during_a_read_stops_before_the_next_write() {
        struct CancelOnSecondRead(Cancellation, usize);
        impl Read for CancelOnSecondRead {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                self.1 += 1;
                if self.1 == 2 {
                    self.0.cancel();
                }
                out.fill(1);
                Ok(out.len())
            }
        }
        let token = Cancellation::default();
        let mut input = CancelOnSecondRead(token.clone(), 0);
        let mut out = Vec::new();
        let err = transfer(&mut input, &mut out, 8 * MIB as u64, &token).unwrap_err();
        assert!(err.to_string().contains("Canceled"));
        assert_eq!(out.len(), 256 * 1024);
        assert_eq!(input.1, 2);
        let progress = token.progress().unwrap();
        assert_eq!(progress.percent, Some(3));
        assert_eq!(progress.amount.unwrap().to_string(), "0.25 MiB");
    }
}
