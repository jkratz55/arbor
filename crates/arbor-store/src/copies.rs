//! A recovery path by itself is never permission to read or remove a file.
use super::*;
use arbor_app::operations::Archive;
use rustix::fs::{self as unix, AtFlags, Mode, OFlags};
use std::io::Read;

const MAX: u64 = 32 * 1024 * 1024;
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);
const CHANGED: &str =
    "Recovery file changed. Inspect the private support folder before continuing.";

pub(super) fn name(operation: i64, path: &[u8]) -> String {
    format!("copy-{operation}-{}", blake3::hash(path).to_hex())
}

pub(super) struct Saved {
    dir: fs::File,
    name: String,
    size: u64,
    checksum: [u8; 32],
}

impl Saved {
    pub(super) fn load(
        dir: &fs::File,
        db: &Connection,
        owners: &[Vec<u8>],
        id: i64,
        removal: Option<&Archive>,
    ) -> Result<Self> {
        let (owner, operation, locator, path, size, checksum): (Vec<u8>,i64,String,Vec<u8>,i64,[u8;32]) = db.query_row(
            "SELECT checkout,operation,locator,path,size,checksum FROM recovery r JOIN operations o ON r.operation=o.id
             WHERE r.id=? AND kind='file'",
            params![id],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)),
        )?;
        ensure!(
            owners.contains(&owner),
            "This copy belongs to another checkout."
        );
        let size = u64::try_from(size)?;
        ensure!(
            size <= MAX
                && locator == name(operation, &path)
                && removal.is_none_or(|a| a.operation == operation
                    && a.locator == locator
                    && a.path.as_ref().is_some_and(|p| p.bytes() == path)),
            "Invalid recovery record."
        );
        Ok(Self {
            dir: dir.try_clone()?,
            name: locator,
            size,
            checksum,
        })
    }

    fn parked(&self) -> String {
        format!("{}.removing", self.name)
    }

    fn absent(&self, name: &str) -> bool {
        matches!(
            unix::statat(&self.dir, name, AtFlags::SYMLINK_NOFOLLOW),
            Err(rustix::io::Errno::NOENT)
        )
    }

    fn verify(&self, name: &str) -> Result<(fs::File, Vec<u8>)> {
        let file =
            fs::File::from(unix::openat(&self.dir, name, READ, Mode::empty()).context(CHANGED)?);
        let meta = file.metadata()?;
        ensure!(
            meta.is_file()
                && meta.nlink() == 1
                && meta.mode() & 0o7777 == 0o600
                && meta.len() == self.size,
            "{CHANGED}"
        );
        let mut bytes = Vec::with_capacity(self.size as usize);
        (&file).take(self.size + 1).read_to_end(&mut bytes)?;
        let current = unix::statat(&self.dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let opened = unix::fstat(&file)?;
        ensure!(
            bytes.len() as u64 == self.size
                && blake3::hash(&bytes).as_bytes() == &self.checksum
                && current.st_dev == opened.st_dev
                && current.st_ino == opened.st_ino
                && opened.st_nlink == 1
                && opened.st_size == self.size as i64
                && opened.st_mode & 0o7777 == 0o600,
            "{CHANGED}"
        );
        Ok((file, bytes))
    }

    pub(super) fn verify_live(&self) -> Result<()> {
        ensure!(self.absent(&self.parked()), "{CHANGED}");
        self.verify(&self.name)?;
        Ok(())
    }

    pub(super) fn read(&self) -> Result<Vec<u8>> {
        // After a crash between rename and unlink, allow a verified export.
        // Never automatically retry the interrupted removal.
        let parked = self.parked();
        let source = if self.absent(&self.name) {
            &parked
        } else {
            ensure!(self.absent(&parked), "{CHANGED}");
            &self.name
        };
        Ok(self.verify(source)?.1)
    }

    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    pub(super) fn remove(&self) -> Result<()> {
        // Keep the verified descriptor open across rename, then check the
        // moved entry again. A replacement racing the move is preserved.
        let (original, _) = self.verify(&self.name)?;
        let parked = self.parked();
        unix::renameat_with(
            &self.dir,
            self.name.as_str(),
            &self.dir,
            parked.as_str(),
            unix::RenameFlags::NOREPLACE,
        )
        .context(CHANGED)?;
        let (moved, _) = self.verify(&parked)?;
        let a = original.metadata()?;
        let b = moved.metadata()?;
        ensure!(
            a.dev() == b.dev() && a.ino() == b.ino() && self.absent(&self.name),
            "{CHANGED}"
        );
        unix::unlinkat(&self.dir, parked.as_str(), AtFlags::empty())?;
        self.dir.sync_all()?;
        Ok(())
    }

    #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
    pub(super) fn remove(&self) -> Result<()> {
        anyhow::bail!("Safe recovery file removal is unavailable on this platform.")
    }
}
