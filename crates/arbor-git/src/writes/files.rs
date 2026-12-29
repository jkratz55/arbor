//! Single-file working tree writes. Keep a directory descriptor throughout
//! the swap, validation and cleanup so moving a parent cannot redirect them.
use super::*;
use arbor_domain::{FileIdentity, conflict::Version};
use rustix::fs::{self as unix, AtFlags, Mode, OFlags};
use std::{
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
};
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);
const DIRECTORY: OFlags = READ.union(OFlags::DIRECTORY);

fn parent<'a>(
    root: &FileIdentity,
    path: &'a RepoPath,
    create: bool,
) -> Result<(fs::File, &'a OsStr)> {
    let mut dir = fs::File::from(unix::open(&root.canonical, DIRECTORY, Mode::empty())?);
    let m = dir.metadata()?;
    ensure!(
        (m.dev(), m.ino()) == (root.device, root.inode),
        "Checkout moved. Reopen the repository."
    );
    let mut parts = path.bytes().split(|b| *b == b'/');
    let name = OsStr::from_bytes(parts.next_back().context("Missing file name.")?);
    for part in parts {
        let element = OsStr::from_bytes(part);
        let next = match unix::openat(&dir, element, DIRECTORY, Mode::empty()) {
            Err(rustix::io::Errno::NOENT) if create => {
                unix::mkdirat(&dir, element, Mode::from_raw_mode(0o700))?;
                dir.sync_all()?;
                unix::openat(&dir, element, DIRECTORY, Mode::empty())?
            }
            other => other?,
        };
        dir = fs::File::from(next);
        ensure!(
            matches!(
                unix::statat(&dir, ".git", AtFlags::SYMLINK_NOFOLLOW),
                Err(rustix::io::Errno::NOENT)
            ),
            "Nested repository detected. Inspect the file separately."
        );
    }
    Ok((dir, name))
}

/// Git may append a different label in a live merge than in merge-tree.
/// Check every existing suffix under that stem. Using statat with the
/// forecast spelling delegates case and Unicode matching to the volume.
pub(super) fn conflict_sibling(
    repo: &Checkout,
    path: &RepoPath,
    remaining: &mut usize,
    token: &Cancellation,
) -> Result<Option<RepoPath>> {
    let base = path.bytes().rsplit(|&b| b == b'/').next().unwrap();
    let Some(split) = base.iter().position(|&b| b == b'~') else {
        return Ok(None);
    };
    let dir = match parent(&repo.root, path, false) {
        Ok((dir, _)) => dir,
        Err(e) if e.downcast_ref::<rustix::io::Errno>() == Some(&rustix::io::Errno::NOENT) => {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    for entry in unix::Dir::read_from(&dir)? {
        ensure!(!token.canceled(), "Canceled");
        *remaining = remaining
            .checked_sub(1)
            .context("Too many entries to verify conflict paths. Inspect the checkout in Git.")?;
        let entry = entry?;
        let bytes = entry.file_name().to_bytes();
        let Some(i) = bytes.iter().position(|&b| b == b'~') else {
            continue;
        };
        let name = [&base[..split], &bytes[i..]].concat();
        match unix::statat(&dir, OsStr::from_bytes(&name), AtFlags::SYMLINK_NOFOLLOW) {
            Err(rustix::io::Errno::NOENT) => continue,
            Ok(_) => {
                let folder = &path.bytes()[..path.bytes().len() - base.len()];
                return RepoPath::new(&[folder, &name].concat())
                    .map(Some)
                    .context("Invalid conflict destination.");
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(None)
}

pub(super) fn is_folder(repo: &Checkout, path: &RepoPath) -> bool {
    repo.root
        .canonical
        .join(OsStr::from_bytes(path.bytes()))
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir())
}

/// Git may store a name composed that the disk returns decomposed.
fn composed(path: &RepoPath) -> Vec<u8> {
    use unicode_normalization::UnicodeNormalization;
    match std::str::from_utf8(path.bytes()) {
        Ok(text) => text.nfc().collect::<String>().into_bytes(),
        Err(_) => path.bytes().to_vec(),
    }
}

/// Backing out turns these folders into files again, and Git deletes ignored
/// contents without asking. Stop if one holds anything the index does not.
pub(super) fn check_folders(
    repo: &Arc<Checkout>,
    action: &'static str,
    token: &Cancellation,
    folders: &[RepoPath],
    listed: &[RepoPath],
) -> Result<()> {
    let listed: std::collections::HashSet<_> = listed.iter().map(composed).collect();
    let mut extra = Vec::new();
    let mut count = 0;
    let mut remaining = 100_000;
    let mut pending = folders.to_vec();
    while let Some(folder) = pending.pop() {
        let path = repo.root.canonical.join(OsStr::from_bytes(folder.bytes()));
        for entry in fs::read_dir(path)? {
            ensure!(!token.canceled(), "Canceled");
            remaining = i32::checked_sub(remaining, 1)
                .filter(|left| *left > 0)
                .context("Too many files to check safely. Finish this operation with Git.")?;
            let entry = entry?;
            let name = [folder.bytes(), b"/", entry.file_name().as_bytes()].concat();
            let child = RepoPath::new(&name)
                .context("A nested repository is in the way. Move it aside and try again.")?;
            if entry.file_type()?.is_dir() {
                pending.push(child);
            } else if !listed.contains(&composed(&child)) {
                count += 1;
                if extra.len() < 100 {
                    extra.push(child);
                }
            }
        }
    }
    if count > 0 {
        return Err(arbor_app::operations::CheckoutObstruction {
            repo: repo.clone(),
            action,
            count,
            paths: extra,
        }
        .into());
    }
    Ok(())
}

pub(super) fn vacant(repo: &Checkout, path: &RepoPath) -> Result<bool> {
    match entry_identity(repo, path) {
        Ok(id) => Ok(id.is_none()),
        Err(e) if e.downcast_ref::<rustix::io::Errno>() == Some(&rustix::io::Errno::NOENT) => {
            Ok(true)
        }
        Err(e) => Err(e),
    }
}

/// The file or link that now stands where a parent folder of `path` was. The
/// path itself is then gone, but Git replaces whatever took its folder's name.
pub(super) fn blocker(repo: &Checkout, path: &RepoPath) -> Result<Option<RepoPath>> {
    let bytes = path.bytes();
    for (end, _) in bytes.iter().enumerate().filter(|(_, b)| **b == b'/') {
        let parent = &bytes[..end];
        match repo
            .root
            .canonical
            .join(OsStr::from_bytes(parent))
            .symlink_metadata()
        {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(Some(RepoPath::new(parent).context("Invalid parent path.")?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(None)
}

/// Git deletes the folder of a submodule, with all the work in it, if a file
/// or link takes its place. An empty one holds nothing.
pub(super) fn ensure_empty_module(repo: &Checkout, path: &RepoPath) -> Result<()> {
    let folder = repo.root.canonical.join(OsStr::from_bytes(path.bytes()));
    let filled = match folder.symlink_metadata() {
        Ok(meta) if meta.is_dir() => fs::read_dir(&folder)?.next().is_some(),
        Ok(_) => false,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };
    ensure!(
        !filled,
        "{} is a submodule with files in its folder. Git would put other files in its place and could delete the work in it. Run git submodule deinit on it, or move the folder away, then try again.",
        path.display()
    );
    Ok(())
}
/// Whether Git leaves what is there alone when this path stays a submodule.
pub(super) fn module_place(repo: &Checkout, path: &RepoPath) -> bool {
    let folder = repo.root.canonical.join(OsStr::from_bytes(path.bytes()));
    match folder.symlink_metadata() {
        Ok(meta) => meta.is_dir(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

pub(crate) fn entry_identity(repo: &Checkout, path: &RepoPath) -> Result<Option<(unix::Dev, u64)>> {
    let (dir, name) = parent(&repo.root, path, false)?;
    match unix::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(m) => Ok(Some((m.st_dev, m.st_ino))),
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(super) struct Regular {
    pub(super) mode: u32,
    pub(super) bytes: Vec<u8>,
    identity: blake3::Hash,
}
impl Regular {
    pub(super) fn version(&self) -> Version<'_> {
        Version {
            mode: self.mode,
            bytes: &self.bytes,
        }
    }
    pub(super) fn digest(&self) -> [u8; 32] {
        let mut h = blake3::Hasher::new();
        h.update(&self.mode.to_le_bytes());
        h.update(&self.bytes);
        *h.finalize().as_bytes()
    }
    pub(super) fn restore_check(&self, index: [u8; 32]) -> Vec<u8> {
        [index, self.digest(), *self.identity.as_bytes()].concat()
    }
    pub(super) fn read(repo: &Checkout, path: &RepoPath) -> Result<Self> {
        let (dir, name) = parent(&repo.root, path, false)?;
        read_at(&dir, name)
    }
}

/// A read-only comparison may include metadata we would refuse to replace.
pub(super) fn matches_version(
    repo: &Checkout,
    path: &RepoPath,
    expected: Option<Version<'_>>,
) -> bool {
    let Some(expected) = expected else {
        return vacant(repo, path).unwrap_or(false);
    };
    let Ok((dir, name)) = parent(&repo.root, path, false) else {
        return false;
    };
    read_regular(&dir, name, false).is_ok_and(|file| file.version() == expected)
}
fn read_at(dir: &fs::File, name: &OsStr) -> Result<Regular> {
    read_regular(dir, name, true)
}
fn read_regular(dir: &fs::File, name: &OsStr, _replacing: bool) -> Result<Regular> {
    let file = fs::File::from(unix::openat(dir, name, READ, Mode::empty())?);
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file()
            && metadata.nlink() == 1
            && metadata.mode() & 0o7000 == 0
            && metadata.len() <= 32 * MIB as u64,
        "Only a single regular file up to 32 MiB can be protected."
    );
    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    if _replacing {
        let mut names = [0u8; 256];
        let attrs = unix::flistxattr(&file, &mut names[..]);
        ensure!(
            plain(attrs, &names),
            "This file has extended attributes. Save a separate copy and review externally."
        );
    }
    let identity = crate::observation::entry_stamp(&unix::fstat(&file)?);
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(32 * MIB as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == metadata.len()
            && identity
                == crate::observation::entry_stamp(&unix::statat(
                    dir,
                    name,
                    AtFlags::SYMLINK_NOFOLLOW
                )?),
        "File changed while reading. Review again."
    );
    Ok(Regular {
        mode: metadata.mode(),
        bytes,
        identity,
    })
}

/// The recovery store protects data and mode only. Never throw away a
/// resource fork, Finder information, quarantine marker or Linux file ACL.
#[cfg(any(target_vendor = "apple", target_os = "linux"))]
pub(super) fn plain_metadata(path: &Path) -> bool {
    let mut names = [0u8; 256];
    let attrs = unix::llistxattr(path, &mut names[..]);
    plain(attrs, &names)
}
#[cfg(any(target_vendor = "apple", target_os = "linux"))]
fn plain(attrs: rustix::io::Result<usize>, _names: &[u8]) -> bool {
    match attrs {
        Ok(0) | Err(rustix::io::Errno::NOTSUP) => true,
        // macOS can attach its own provenance stamp to every new file,
        // including the temporary file. Leave that stamp to the OS.
        #[cfg(target_os = "macos")]
        Ok(n) => &_names[..n] == b"com.apple.provenance\0",
        _ => false,
    }
}

pub(super) fn replace_checked(
    repo: &Checkout,
    path: &RepoPath,
    old: Option<Version<'_>>,
    new: Option<Version<'_>>,
) -> Result<()> {
    verify(repo)?;
    exchange(&repo.root, path, old, new)
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
fn exchange(
    root: &FileIdentity,
    path: &RepoPath,
    old: Option<Version<'_>>,
    new: Option<Version<'_>>,
) -> Result<()> {
    use unix::RenameFlags;
    ensure!(
        old.is_some() || new.is_some(),
        "Missing file and replacement."
    );
    let (dir, name) = parent(root, path, old.is_none())?;
    let dest = root.canonical.join(OsStr::from_bytes(path.bytes()));
    let folder = dest.parent().context("Missing destination folder.")?;
    // Generate a fresh relative name. Never use absolute path cleanup on
    // errors, and never unlink another writer's bytes after an exchange.
    let mut temp = tempfile::Builder::new();
    temp.prefix(".arbor-save-")
        .rand_bytes(16)
        .disable_cleanup(true);
    let tmp = temp.make_in(folder, |p| {
        if new.is_none() {
            return Ok(None);
        }
        let flags =
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        unix::openat(
            &dir,
            p.file_name().unwrap(),
            flags,
            Mode::from_raw_mode(0o600),
        )
        .map(|fd| Some(fs::File::from(fd)))
        .map_err(std::io::Error::from)
    })?;
    let tmp_name = tmp.path().file_name().context("Missing temporary name.")?;
    if let Some(v) = new {
        let mut file = tmp.as_file().as_ref().context("Missing replacement.")?;
        let mut write = || -> Result<()> {
            file.write_all(v.bytes)?;
            file.set_permissions(fs::Permissions::from_mode(v.mode & 0o777))?;
            file.sync_all()?;
            let id = unix::fstat(file)?;
            let prepared = unix::statat(&dir, tmp_name, AtFlags::SYMLINK_NOFOLLOW)?;
            ensure!(
                id.st_ino == prepared.st_ino
                    && id.st_dev == prepared.st_dev
                    && prepared.st_nlink == 1,
                "Temporary file changed."
            );
            let flags = if old.is_some() {
                RenameFlags::EXCHANGE
            } else {
                RenameFlags::NOREPLACE
            };
            unix::renameat_with(&dir, tmp_name, &dir, name, flags)?;
            Ok(())
        };
        if let Err(e) = write() {
            if let (Ok(ours), Ok(found)) = (
                unix::fstat(file),
                unix::statat(&dir, tmp_name, AtFlags::SYMLINK_NOFOLLOW),
            ) && ours.st_ino == found.st_ino
                && ours.st_dev == found.st_dev
            {
                let _ = unix::unlinkat(&dir, tmp_name, AtFlags::empty());
            }
            return Err(e)
                .context("Could not replace the file safely. Inspect it before retrying.");
        }
    } else {
        unix::renameat_with(&dir, name, &dir, tmp_name, RenameFlags::NOREPLACE)?;
    }
    if let Some(old) = old {
        ensure!(
            read_at(&dir, tmp_name).is_ok_and(|f| f.version() == old),
            "Concurrent edit preserved at {}. Inspect both versions before continuing.",
            tmp.path().display()
        );
        if let Some(file) = new.and(tmp.as_file().as_ref()) {
            keep_access(&dir, tmp_name, file).with_context(|| {
                format!(
                    "Could not keep the file's access control list. The previous file is saved at {}.",
                    tmp.path().display()
                )
            })?;
        }
        unix::unlinkat(&dir, tmp_name, AtFlags::empty())?;
    }
    dir.sync_all()?;
    Ok(())
}

/// macOS lists access control entries nowhere among extended attributes. Copy
/// them after the exchange, since they can forbid moving or deleting a file.
#[cfg(target_vendor = "apple")]
fn keep_access(dir: &fs::File, previous: &OsStr, file: &fs::File) -> Result<()> {
    let old = fs::File::from(unix::openat(dir, previous, READ, Mode::empty())?);
    let state = unix::copyfile_state_alloc()?;
    // SAFETY: the state was just allocated, is used for one copy between two
    // open descriptors, and is freed exactly once afterwards.
    #[expect(unsafe_code, reason = "Only copy the access control list")]
    let copied = unsafe {
        let copied = unix::fcopyfile(&old, file, state, unix::CopyfileFlags::ACL);
        let _ = unix::copyfile_state_free(state);
        copied
    };
    match copied {
        Ok(()) | Err(rustix::io::Errno::NOTSUP) => Ok(()),
        Err(e) => Err(e.into()),
    }
}
#[cfg(target_os = "linux")]
fn keep_access(_: &fs::File, _: &OsStr, _: &fs::File) -> Result<()> {
    // POSIX lists are extended attributes there, and such files are refused.
    Ok(())
}

#[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
fn exchange(
    _: &FileIdentity,
    _: &RepoPath,
    _: Option<Version<'_>>,
    _: Option<Version<'_>>,
) -> Result<()> {
    bail!("Safe file exchange is unavailable on this platform.")
}

#[cfg(all(test, any(target_vendor = "apple", target_os = "linux")))]
mod tests {
    use super::*;
    #[test]
    fn preserves_displaced_concurrent_writes_on_replace_and_delete() {
        for result in [Some(b"candidate".as_slice()), None] {
            let dir = tempfile::tempdir().unwrap();
            let root = crate::identity(dir.path()).unwrap();
            let sample = RepoPath::new(b"sample").unwrap();
            let dest = dir.path().join("sample");
            fs::write(&dest, b"changed while saving").unwrap();
            let mode = dest.metadata().unwrap().mode();
            let candidate = result.map(|bytes| Version { mode, bytes });
            if candidate.is_some() {
                assert!(exchange(&root, &sample, None, candidate).is_err());
                assert_eq!(fs::read(&dest).unwrap(), b"changed while saving");
            }
            assert!(
                exchange(
                    &root,
                    &sample,
                    Some(Version {
                        mode,
                        bytes: b"before"
                    }),
                    candidate
                )
                .is_err()
            );
            assert_eq!(fs::read(&dest).ok().as_deref(), result);
            let displaced = fs::read_dir(dir.path())
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| p != &dest)
                .unwrap();
            assert_eq!(fs::read(displaced).unwrap(), b"changed while saving");
        }
    }
}
