//! A shallow boundary has no parents in Git's traversal, just like a root.
//! Inspect the common directory (also for linked worktrees) before interpreting it.
use crate::{
    observation::{Stamp, stamp},
    runner::MIB,
};
use anyhow::{Context, Result, ensure};
use arbor_domain::{Checkout, Oid};
use rustix::fs::{Mode, OFlags, open};
use std::{collections::HashSet, fs::File, io::Read, path::PathBuf};

pub(super) struct Boundaries {
    path: PathBuf,
    before: Option<Stamp>,
    ids: HashSet<Oid>,
    pub revision: Option<[u8; 32]>,
}

impl Boundaries {
    pub fn read(repo: &Checkout) -> Result<Self> {
        let path = repo.common.canonical.join("shallow");
        let before = stamp(&path)?;
        let mut ids = HashSet::new();
        let mut revision = None;
        if before.is_some() {
            let file = File::from(
                open(
                    &path,
                    OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
                    Mode::empty(),
                )
                .context("Cannot safely read shallow history. Check the repository and refresh.")?,
            );
            const CAP: usize = 8 * MIB;
            let meta = file.metadata()?;
            ensure!(
                meta.is_file() && meta.len() <= CAP as u64,
                "Unsupported shallow history metadata."
            );
            let mut data = Vec::new();
            file.take((CAP + 1) as u64).read_to_end(&mut data)?;
            ensure!(
                data.len() <= CAP && data.len() as u64 == meta.len(),
                "Shallow history changed while reading. Refresh."
            );
            for line in data.split(|b| *b == b'\n').filter(|v| !v.is_empty()) {
                let id = Oid::parse(line.strip_suffix(b"\r").unwrap_or(line))
                    .context("Invalid shallow boundary. Check the repository and refresh.")?;
                ids.insert(id);
            }
            revision = Some(*blake3::hash(&data).as_bytes());
        }
        let result = Self {
            path,
            before,
            ids,
            revision,
        };
        result.check()?;
        Ok(result)
    }
    pub fn contains(&self, id: &Oid) -> bool {
        self.ids.contains(id)
    }
    pub fn check(&self) -> Result<()> {
        ensure!(
            stamp(&self.path)? == self.before,
            "Shallow history changed while reading. Refresh History."
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_replaced_malformed_oversized_and_linked_boundary_files() {
        let f = arbor_fixtures::Fixture::new("sha1");
        let repo = crate::inspect(&f.root).unwrap();
        let path = repo.common.canonical.join("shallow");
        let empty = Boundaries::read(&repo).unwrap();
        let id = "a".repeat(40);
        std::fs::write(&path, format!("{id}\n")).unwrap();
        assert!(empty.check().is_err());
        let old = Boundaries::read(&repo).unwrap();
        assert!(old.contains(&Oid::parse(id.as_bytes()).unwrap()));
        let temp = repo.common.canonical.join("new-frontier");
        std::fs::write(&temp, format!("{}\n", "b".repeat(40))).unwrap();
        std::fs::rename(temp, &path).unwrap();
        assert!(old.check().is_err());
        assert_ne!(old.revision, Boundaries::read(&repo).unwrap().revision);
        std::fs::write(&path, b"not an object\n").unwrap();
        assert!(Boundaries::read(&repo).is_err());
        File::create(&path)
            .unwrap()
            .set_len((8 * MIB + 1) as u64)
            .unwrap();
        assert!(Boundaries::read(&repo).is_err());
        let target = f.home().join("elsewhere");
        std::fs::rename(&path, &target).unwrap();
        std::fs::write(&target, id).unwrap();
        std::os::unix::fs::symlink(target, &path).unwrap();
        assert!(Boundaries::read(&repo).is_err());
    }
}
