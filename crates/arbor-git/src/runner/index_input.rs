//! Git takes the index lock before consuming --index-info. Keep every
//! record incomplete until it has read the first byte and the observed
//! index still matches. Git owns the lock, including cleanup and hooks.
use super::*;
use crate::observation::{Stamp, stamp};
use arbor_domain::Checkout;
use std::borrow::Cow;
use std::io::{PipeReader, Write};
use tokio::process::ChildStdin;

#[cfg(test)]
mod tests;

pub(crate) struct IndexGuard<'a> {
    repo: &'a Checkout,
    index: Option<Stamp>,
}

impl<'a> IndexGuard<'a> {
    /// Capture before comparing the full index against the approved snapshot.
    pub(crate) fn capture(repo: &'a Checkout) -> Result<Self> {
        crate::verify(repo)?;
        let index = stamp(&repo.git_dir.canonical.join("index"))?;
        Ok(Self { repo, index })
    }
    fn check(&self) -> Result<()> {
        crate::verify(self.repo)?;
        let dir = &self.repo.git_dir.canonical;
        ensure!(
            self.index == stamp(&dir.join("index"))?,
            "Index changed while Git was starting. Review the new staged files."
        );
        ensure!(
            dir.join("index.lock")
                .symlink_metadata()
                .is_ok_and(|lock| lock.is_file() && lock.len() == 0),
            "Cannot confirm Git’s index lock. Wait for other Git operations to finish and refresh."
        );
        Ok(())
    }
}

// POSIX guarantees indivisible writes of at least this size on a
// nonblocking pipe. Larger writes can stop halfway through a path.
// Git accepts a final unterminated path and can publish the wrong name.
const ATOMIC: usize = 512;

pub(super) struct Records<'a> {
    bytes: Cow<'a, [u8]>,
    // The first mode digit is sent before spawn. Each subsequent write
    // ends either inside an invalid record or after the *whole* batch.
    ends: Vec<usize>,
}

impl<'a> Records<'a> {
    fn new(raw: &'a [u8]) -> Result<Self> {
        ensure!(raw.ends_with(&[0]), "Incomplete index update.");
        let rows = raw.split_inclusive(|b| *b == 0);
        let quote = rows.clone().any(|row| row.len() > ATOMIC);
        let mut ends = vec![1];
        let mut encoded = Vec::new();
        let mut pos = 0;
        for row in rows {
            let row = &row[..row.len() - 1];
            let tab = row
                .iter()
                .position(|b| *b == b'\t')
                .context("Missing index path.")?;
            let (mode, id) = row[..tab]
                .split_once(|b| *b == b' ')
                .context("Missing index blob.")?;
            ensure!(
                matches!(id.len(), 40 | 64)
                    && match mode {
                        b"0" => id.iter().all(|b| *b == b'0'),
                        b"100644" | b"100755" | b"120000" => arbor_domain::Oid::parse(id).is_some(),
                        _ => false,
                    },
                "Invalid index record."
            );
            let path = &row[tab + 1..];
            ensure!(!path.is_empty(), "Missing index path.");
            if quote {
                // --index-info without -z accepts Git C-quoted paths.
                // Octal escapes preserve every byte, including line breaks,
                // backslashes and invalid UTF-8. A missing quote is fatal.
                encoded.extend_from_slice(&row[..=tab]);
                encoded.push(b'"');
                for chunk in path.chunks(100) {
                    for b in chunk {
                        encoded.extend_from_slice(&[
                            b'\\',
                            b'0' + (b >> 6),
                            b'0' + ((b >> 3) & 7),
                            b'0' + (b & 7),
                        ]);
                    }
                    ends.push(encoded.len());
                }
                encoded.extend_from_slice(b"\"\n");
            } else {
                // Deliver the NUL and the next mode digit together. At
                // EOF a bare digit makes Git reject even preceding rows.
                pos += row.len() + 1;
                if pos < raw.len() {
                    ends.push(pos + 1);
                }
            }
        }
        let bytes = if quote {
            Cow::Owned(encoded)
        } else {
            Cow::Borrowed(raw)
        };
        ends.push(bytes.len());
        ensure!(
            ends.windows(2)
                .all(|pair| (1..=ATOMIC).contains(&(pair[1] - pair[0]))),
            "Invalid index write boundary."
        );
        Ok(Self { bytes, ends })
    }

    fn args(&self) -> &'static [&'static str] {
        match &self.bytes {
            Cow::Borrowed(_) => &["update-index", "-z", "--index-info"],
            Cow::Owned(_) => &["update-index", "--index-info"],
        }
    }

    fn frames(&self) -> impl Iterator<Item = &[u8]> {
        self.ends
            .windows(2)
            .map(|pair| &self.bytes[pair[0]..pair[1]])
    }
}

/// Git exited or closed its input early. Its own diagnostic says more.
#[derive(Debug)]
pub(super) struct Unread;
impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Git stopped before reading all of its input.")
    }
}
impl std::error::Error for Unread {}

pub(super) enum Input<'a> {
    Bytes(&'a [u8]),
    Index(&'a Records<'a>, IndexGuard<'a>),
}

impl Input<'_> {
    pub(super) fn prepare(&self, cmd: &mut Command) -> Result<Option<(PipeReader, ChildStdin)>> {
        let Self::Index(records, _) = self else {
            return Ok(None);
        };
        // A mode digit alone cannot be interpreted as a valid index
        // record even if the app exits and Git sees an immediate EOF.
        let (reader, mut writer) = std::io::pipe()?;
        writer.write_all(&records.bytes[..1])?;
        ensure!(
            rustix::io::ioctl_fionread(&reader)? == 1,
            "Cannot check Git input on this system."
        );
        let stdin = std::process::ChildStdin::from(std::os::fd::OwnedFd::from(writer));
        cmd.stdin(reader.try_clone()?);
        Ok(Some((reader, ChildStdin::from_std(stdin)?)))
    }

    pub(super) async fn send(
        self,
        stdin: ChildStdin,
        probe: Option<PipeReader>,
        exited: &tokio::sync::Notify,
    ) -> std::io::Result<Option<anyhow::Error>> {
        match self.write(stdin, probe, exited).await {
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(Some(Unread.into())),
            result => result,
        }
    }

    async fn write(
        self,
        mut stdin: ChildStdin,
        probe: Option<PipeReader>,
        exited: &tokio::sync::Notify,
    ) -> std::io::Result<Option<anyhow::Error>> {
        match self {
            Self::Bytes(data) => stdin.write_all(data).await?,
            Self::Index(records, guard) => {
                let reader =
                    probe.ok_or_else(|| std::io::Error::other("Missing index input pipe."))?;
                let drained = async {
                    while rustix::io::ioctl_fionread(&reader)? != 0 {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    std::io::Result::Ok(())
                };
                tokio::select! {
                    result=drained=>result?,
                    _=exited.notified()=>return Ok(Some(Unread.into())),
                    _=tokio::time::sleep(Duration::from_secs(15))=>return Err(std::io::ErrorKind::TimedOut.into()),
                }
                drop(reader);
                if let Err(error) = guard.check() {
                    // Close stdin and let Git discard its own incomplete
                    // transaction. Report our diagnostic after reaping it.
                    return Ok(Some(error));
                }
                #[cfg(test)]
                if super::termination::hold_index() {
                    exited.notified().await;
                    return Ok(None);
                }
                for frame in records.frames() {
                    // ChildStdin is a nonblocking Unix pipe. Never turn a
                    // frame into multiple independently accepted writes.
                    if stdin.write(frame).await? != frame.len() {
                        return Err(std::io::Error::other("Incomplete index pipe write."));
                    }
                    #[cfg(test)]
                    tests::after_write();
                }
            }
        }
        Ok(None)
    }
}

impl Runner {
    pub(crate) async fn update_index(
        &self,
        guard: IndexGuard<'_>,
        input: &[u8],
        token: &Cancellation,
    ) -> Result<()> {
        let repo = guard.repo;
        let records = Records::new(input)?;
        self.run_to(
            &repo.root.canonical,
            records.args(),
            Input::Index(&records, guard),
            token,
            Destination::Buffered(2 * MIB),
            false,
        )
        .await?
        .success()?;
        Ok(())
    }
}
