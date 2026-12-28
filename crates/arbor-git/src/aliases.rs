//! Candidate keys are never sent to Git or used for filesystem lookup.
//! Compare actual entries before blocking independent edits on sensitive volumes.
use super::*;
use arbor_domain::{Features, RepoPath, Status};
use std::collections::{BTreeSet, HashMap};
use unicode_normalization::UnicodeNormalization;

#[derive(Default)]
pub(super) struct Names {
    changed: HashMap<Vec<u8>, RepoPath>,
    candidates: HashMap<Vec<u8>, BTreeSet<RepoPath>>,
    key: Vec<u8>,
    count: usize,
}

/// Equal for names which a case-insensitive macOS volume cannot tell apart.
pub(super) fn fold(path: &[u8], key: &mut Vec<u8>) {
    key.clear();
    if path.is_ascii() {
        key.extend_from_slice(path);
        key.make_ascii_lowercase();
        return;
    }
    for chunk in path.utf8_chunks() {
        for c in chunk.valid().nfd().flat_map(char::to_lowercase) {
            key.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        }
        key.extend_from_slice(chunk.invalid());
    }
}

impl Names {
    pub(super) fn new(status: &Status) -> Result<Self> {
        let mut names = Self::default();
        for c in &status.changes {
            // A rename source is historical and normally absent from the
            // current index. Including it here would block case-only renames.
            names.consider(c.path.bytes(), true)?;
        }
        Ok(names)
    }
    pub(super) fn consider(&mut self, path: &[u8], changed: bool) -> Result<()> {
        if !changed && self.changed.is_empty() {
            return Ok(());
        }
        fold(path, &mut self.key);
        if let Some(first) = self.changed.get(&self.key) {
            if first.bytes() != path {
                let group = self.candidates.entry(self.key.clone()).or_default();
                group.insert(first.clone());
                if group.insert(RepoPath::new(path).context("Invalid index name.")?) {
                    self.count += 1;
                    ensure!(
                        self.count <= 8192,
                        "Too many similar file names to check safely."
                    );
                }
            }
        } else if changed {
            self.changed.insert(
                self.key.clone(),
                RepoPath::new(path).context("Invalid changed name.")?,
            );
        }
        Ok(())
    }
    pub(super) fn verify(
        self,
        repo: &Checkout,
        f: &mut Features,
        token: &Cancellation,
    ) -> Result<()> {
        for group in self.candidates.into_values() {
            let mut seen = BTreeSet::new();
            for name in &group {
                ensure!(!token.canceled(), "Canceled");
                if let Ok(id) = crate::writes::entry_identity(repo, name)
                    && seen.insert(id)
                {
                    continue;
                }
                // Includes unavailable lookups and two missing files which
                // might recreate the same name. Do not guess on a failed stat.
                f.aliases.extend(group);
                break;
            }
        }
        Ok(())
    }
}
