//! Git deletes the folder of a submodule, with all the work in it, if a file
//! or link takes its place or that of a folder above it. On a disk that
//! ignores letter case, a name in other letters is enough.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// A path of the tree that Git is about to write, where it differs in kind
/// from the index.
pub(super) struct Entry {
    /// `D` if the index lacks it, `T` for another kind, `U` for a conflict.
    pub(super) status: u8,
    pub(super) module: bool,
    pub(super) path: RepoPath,
}

/// Submodules whose folder would not survive these entries.
pub(super) fn at_risk(
    modules: &BTreeSet<RepoPath>,
    ignores_case: bool,
    entries: &[Entry],
) -> BTreeSet<RepoPath> {
    let key = |path: &[u8]| {
        let mut key = Vec::new();
        if ignores_case {
            crate::aliases::fold(path, &mut key);
        } else {
            key.extend_from_slice(path);
        }
        key
    };
    let above = |path: &[u8]| -> Vec<Vec<u8>> {
        let ends = path.iter().enumerate().filter(|(_, b)| **b == b'/');
        ends.map(|(end, _)| path[..end].to_vec()).collect()
    };
    let mut places: BTreeMap<Vec<u8>, Vec<&RepoPath>> = BTreeMap::new();
    let mut folders: BTreeMap<Vec<u8>, &RepoPath> = BTreeMap::new();
    for module in modules {
        let own = key(module.bytes());
        for place in above(&own) {
            places.entry(place).or_default().push(module);
        }
        places.entry(own.clone()).or_default().push(module);
        folders.insert(own, module);
    }
    let mut result = BTreeSet::new();
    for entry in entries.iter().filter(|entry| !entry.module) {
        let path = key(entry.path.bytes());
        let hit = places.get(&path).into_iter().flatten().copied();
        let inside = above(&path);
        let inside = inside
            .iter()
            .filter_map(|place| folders.get(place).copied());
        result.extend(hit.chain(inside).cloned());
    }
    result
}

impl Transaction<'_> {
    /// Every submodule in the index or the status, also one in conflict or one
    /// whose folder is untracked at the moment.
    pub(super) fn module_paths(&self) -> BTreeSet<RepoPath> {
        let s = &self.plan.expected;
        let changed = s.status.changes.iter().filter(|c| c.submodule);
        s.features
            .modules
            .keys()
            .chain(changed.flat_map(arbor_domain::Change::affected_paths))
            .filter_map(|path| {
                let path = path.bytes();
                RepoPath::new(path.strip_suffix(b"/").unwrap_or(path))
            })
            .collect()
    }
    pub(super) async fn disk_ignores_case(&self) -> Result<bool> {
        let value = self
            .git
            .config(self.root(), "core.ignorecase", &self.token)
            .await?;
        Ok(value.is_some_and(|v| v.eq_ignore_ascii_case("true")))
    }

    /// Compare a tree with the index. Also returns how much Git listed.
    pub(super) async fn differing_kinds(&self, target: &Oid) -> Result<(Vec<Entry>, usize)> {
        // D is a path without an index entry. Disable rename detection so that
        // both ends of a rename remain visible.
        let raw = self
            .read(&[
                "diff",
                "--cached",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=none",
                "--raw",
                "--diff-filter=DTU",
                "-z",
                target.full(),
                "--",
            ])
            .await?;
        let mut entries = Vec::new();
        let mut conflicts = BTreeSet::new();
        let mut fields = raw.split_inclusive(|b| *b == 0);
        while let Some(entry) = fields.next() {
            let path = fields
                .next()
                .and_then(|path| path.strip_suffix(&[0]))
                .and_then(RepoPath::new)
                .context("Incomplete comparison with the index.")?;
            match entry {
                [.., b' ', b'U', 0] => {
                    conflicts.insert(path);
                }
                [.., b' ', status @ (b'D' | b'T'), 0] => entries.push(Entry {
                    status: *status,
                    module: entry.starts_with(b":160000 "),
                    path,
                }),
                _ => bail!("Unknown difference from the index."),
            }
        }
        // Git leaves out what the tree has for a path in conflict. Only the
        // folders of submodules need to know.
        if self.module_paths().is_empty() {
            conflicts.clear();
        }
        let conflicts: Vec<_> = conflicts.into_iter().collect();
        for group in conflicts.chunks(500) {
            let mut args: Vec<&OsStr> = ["ls-tree", "-z", target.full(), "--"]
                .map(AsRef::as_ref)
                .to_vec();
            args.extend(group.iter().map(|path| OsStr::from_bytes(path.bytes())));
            for row in self.read(&args).await?.split(|b| *b == 0) {
                let Some(end) = row.iter().position(|b| *b == b'\t') else {
                    continue;
                };
                entries.push(Entry {
                    status: b'U',
                    module: row.starts_with(b"160000 "),
                    path: RepoPath::new(&row[end + 1..]).context("Invalid tree entry.")?,
                });
            }
        }
        Ok((entries, raw.len()))
    }

    /// Before Git replaces the checked-out files with those of another commit.
    pub(super) async fn keep_modules(&self, target: &Oid) -> Result<()> {
        let repo = &self.plan.expected.repo;
        let mut filled = self.module_paths();
        filled.retain(|path| files::ensure_empty_module(repo, path).is_err());
        if filled.is_empty() {
            return Ok(());
        }
        let (entries, _) = self.differing_kinds(target).await?;
        for path in at_risk(&filled, self.disk_ignores_case().await?, &entries) {
            files::ensure_empty_module(repo, &path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_at_risk_from_its_own_name_those_above_and_files_inside() {
        let path = |name: &str| RepoPath::new(name.as_bytes()).unwrap();
        let modules = BTreeSet::from([path("vendor/lib"), path("other")]);
        let risk = |name: &str, module, ignores_case| {
            let entry = Entry {
                status: b'D',
                module,
                path: path(name),
            };
            at_risk(&modules, ignores_case, &[entry])
        };
        let lib = BTreeSet::from([path("vendor/lib")]);
        for name in ["vendor", "vendor/lib", "vendor/lib/file"] {
            assert_eq!(risk(name, false, false), lib, "{name}");
        }
        assert_eq!(risk("VENDOR", false, true), lib);
        for (name, module, ignores_case) in [
            ("VENDOR", false, false),
            ("vendor/lib", true, false),
            ("vendor/library", false, true),
            ("vend", false, true),
        ] {
            assert!(risk(name, module, ignores_case).is_empty(), "{name}");
        }
    }
}
