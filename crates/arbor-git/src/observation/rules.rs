//! Observe only the rule files that can affect changed paths. Read metadata
//! relative to directory descriptors so a tracked directory replaced with a
//! link cannot redirect a lookup outside the checkout.
use super::*;
use arbor_domain::Status;
use rustix::{
    fs::{self as unix, AtFlags, Mode, OFlags},
    io::Errno,
};
use std::collections::BTreeSet;
use std::ffi::OsStr;

const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::DIRECTORY);

pub(crate) fn nested(
    repo: &Checkout,
    status: &Status,
    token: &Cancellation,
) -> Result<blake3::Hash> {
    let mut parents = BTreeSet::new();
    for change in &status.changes {
        ensure!(!token.canceled(), "Canceled");
        for path in change.affected_paths() {
            if let Some(end) = path.bytes().iter().rposition(|&b| b == b'/') {
                parents.insert(&path.bytes()[..end]);
            }
        }
    }
    let mut hash = blake3::Hasher::new();
    if parents.is_empty() {
        return Ok(hash.finalize());
    }
    let root = unix::open(&repo.root.canonical, DIR, Mode::empty())?;
    let root = fs::File::from(root);
    let meta = root.metadata()?;
    ensure!(
        meta.dev() == repo.root.device && meta.ino() == repo.root.inode,
        "Checkout moved. Reopen the repository."
    );
    for parent in parents {
        hash.update(&(parent.len() as u64).to_le_bytes())
            .update(parent);
        let mut previous = None;
        for part in parent.split(|&b| b == b'/') {
            ensure!(!token.canceled(), "Canceled");
            let base = previous.as_ref().unwrap_or(&root);
            let dir = match unix::openat(base, OsStr::from_bytes(part), DIR, Mode::empty()) {
                Ok(fd) => fs::File::from(fd),
                // A deletion or a directory-to-file change can leave no
                // directory here. Git can still use rules from the index.
                Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => {
                    hash.update(b"missing");
                    break;
                }
                Err(e) => return Err(e).context("Cannot inspect checkout rules."),
            };
            match unix::statat(&dir, ".git", AtFlags::SYMLINK_NOFOLLOW) {
                Ok(_) => {
                    hash.update(b"repository");
                    break;
                }
                Err(Errno::NOENT) => {}
                Err(e) => return Err(e.into()),
            }
            let meta = unix::fstat(&dir)?;
            hash.update(b"directory")
                .update(&meta.st_dev.to_le_bytes())
                .update(&meta.st_ino.to_le_bytes());
            for name in [".gitattributes", ".gitignore"] {
                match unix::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(stat) => hash.update(b"+").update(entry_stamp(&stat).as_bytes()),
                    Err(Errno::NOENT) => hash.update(b"-"),
                    Err(e) => return Err(e.into()),
                };
            }
            previous = Some(dir);
        }
    }
    Ok(hash.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[tokio::test]
    async fn rule_walk_tracks_ancestors_without_crossing_links_or_nested_repositories() {
        let f = arbor_fixtures::Fixture::mixed("sha256");
        let git = Runner::isolated(f.home()).unwrap();
        let repo = inspect(&f.root).unwrap();
        let token = Cancellation::default();
        let (status, ..) = git.status(&repo, &token).await.unwrap();
        let observe = || nested(&repo, &status, &token).unwrap();
        let original = observe();
        f.write("src/.gitignore", "ignored\n");
        let ignored = observe();
        assert_ne!(ignored, original);
        f.write("src/http/.gitattributes", "* ident\n");
        let attributed = observe();
        assert_ne!(attributed, ignored);
        f.write("src/http/unrelated", "other edit\n");
        assert_eq!(observe(), attributed);
        let outside = f.home().join("elsewhere");
        let inner = f.root.join("src/http");
        fs::rename(&inner, &outside).unwrap();
        let missing = observe();
        assert_ne!(missing, attributed);
        symlink(&outside, &inner).unwrap();
        assert_eq!(observe(), missing);
        fs::write(outside.join(".gitattributes"), "* text\n").unwrap();
        assert_eq!(observe(), missing);
        fs::remove_file(&inner).unwrap();
        fs::rename(&outside, &inner).unwrap();
        f.write("src/.git", "gitdir: elsewhere\n");
        let boundary = observe();
        f.write("src/http/.gitattributes", "* filter=replace\n");
        assert_eq!(observe(), boundary);
        token.cancel();
        assert!(nested(&repo, &status, &token).is_err());
    }
}
