#![forbid(unsafe_code)]
//! Git values and presentation state. No operating-system or framework dependencies.
pub mod branch;
pub mod conflict;
pub mod endpoint;
pub mod history;
mod modes;
pub use modes::Modes;
pub mod patch;
pub mod syntax;
pub mod visible;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Oid(String);

impl Oid {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if !matches!(bytes.len(), 40 | 64)
            || !bytes.iter().all(u8::is_ascii_hexdigit)
            || bytes.iter().all(|b| *b == b'0')
        {
            return None;
        }
        Some(Self(std::str::from_utf8(bytes).ok()?.to_ascii_lowercase()))
    }
    pub fn full(&self) -> &str {
        &self.0
    }
    pub fn short(&self) -> &str {
        &self.0[..9]
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RepoPath(Vec<u8>);

impl std::borrow::Borrow<[u8]> for RepoPath {
    fn borrow(&self) -> &[u8] {
        self.bytes()
    }
}

impl RepoPath {
    pub fn new(bytes: &[u8]) -> Option<Self> {
        if bytes.contains(&0)
            || bytes
                .split(|b| *b == b'/')
                .any(|p| p.is_empty() || p == b"." || p == b".." || p.eq_ignore_ascii_case(b".git"))
        {
            return None;
        }
        Some(Self(bytes.to_vec()))
    }
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
    pub fn display(&self) -> String {
        display_bytes(&self.0)
    }
}

/// UI-only. Never pass the returned representation back to Git.
pub fn display_bytes(bytes: &[u8]) -> String {
    let mut text = String::new();
    for chunk in bytes.utf8_chunks() {
        for ch in chunk.valid().chars() {
            if ch.is_control()
                || matches!(ch,'\\'|'\u{ad}'|'\u{61c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{3164}'|'\u{feff}'|'\u{ffa0}')
            {
                text.extend(ch.escape_default());
            } else {
                text.push(ch)
            }
        }
        for b in chunk.invalid() {
            text.push_str(&format!("\\x{b:02x}"))
        }
    }
    text
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Head {
    Unborn(Vec<u8>),
    Attached(Vec<u8>, Oid),
    Detached(Oid),
}
impl Head {
    pub fn label(&self) -> String {
        match self {
            Self::Attached(name, _) | Self::Unborn(name) => display_bytes(name),
            Self::Detached(id) => format!("Detached at {}", id.short()),
        }
    }
    pub fn oid(&self) -> Option<&Oid> {
        match self {
            Self::Unborn(_) => None,
            Self::Attached(_, id) | Self::Detached(id) => Some(id),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Unstaged,
    Staged,
    Conflict,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Change {
    pub modes: Modes,
    pub path: RepoPath,
    pub original: Option<RepoPath>,
    pub side: Side,
    pub code: u8,
    pub submodule: bool,
}

impl Change {
    /// A copy's source describes its provenance. Only an actual rename
    /// includes the old entry in the approved path set.
    pub fn affected_paths(&self) -> impl Iterator<Item = &RepoPath> {
        std::iter::once(&self.path).chain(self.original.as_ref().filter(|_| self.code == b'R'))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Gitlink {
    pub previous: Option<Oid>,
    pub index: Option<Oid>,
    pub moved: bool,
    pub conflict: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// Porcelain changes only. Deleted gitlinks do not appear in ls-files.
    pub links: std::collections::BTreeMap<RepoPath, Gitlink>,
    pub head: Option<Head>,
    pub upstream: Option<Vec<u8>>,
    pub divergence: Option<(u64, u64)>,
    pub stashes: usize,
    pub changes: Vec<Change>,
    /// Git could not list untracked files in time. Their absence proves
    /// nothing, so this checkout must never be treated as clean.
    pub untracked_unknown: bool,
}

/// Preserve a selection by raw path and side, then by the previous group order.
/// A status code change (for example a newly tracked file) does not change identity.
pub fn next_selection(
    before: &[Option<Change>],
    after: &[Option<Change>],
    current: Option<&Change>,
) -> Option<usize> {
    let old = current?;
    if let Some(i) = after.iter().position(|row| {
        row.as_ref()
            .is_some_and(|c| c.side == old.side && c.path == old.path)
    }) {
        return Some(i);
    }
    if let Some(index) = before.iter().position(|row| {
        row.as_ref()
            .is_some_and(|c| c.side == old.side && c.path == old.path)
    }) {
        let available = after
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                row.as_ref()
                    .filter(|c| c.side == old.side)
                    .map(|c| (&c.path, i))
            })
            .collect::<std::collections::HashMap<_, _>>();
        for c in before[index + 1..]
            .iter()
            .chain(before[..index].iter().rev())
            .flatten()
        {
            if c.side == old.side
                && let Some(&i) = available.get(&c.path)
            {
                return Some(i);
            }
        }
    }
    after
        .iter()
        .position(|row| row.as_ref().is_some_and(|c| c.path == old.path))
}

impl Status {
    pub const UNTRACKED_UNKNOWN: &'static str = "Arbor could not list the untracked files in this checkout. Only actions that leave working files alone are available. Exclude generated folders with .gitignore, then refresh.";
    /// No observed change, and nothing left unobserved.
    pub fn clean(&self) -> bool {
        self.changes.is_empty() && !self.untracked_unknown
    }
    pub fn paths(&self) -> usize {
        self.changes
            .iter()
            .map(|c| &c.path)
            .collect::<std::collections::HashSet<_>>()
            .len()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Operation {
    #[default]
    Idle,
    Merge,
    Rebase,
    CherryPick,
    Revert,
    Bisect,
    Apply,
    Unmerged,
    /// HEAD contains tracked paths but the checkout has no index. Git may
    /// report deletions without the user staging any changes.
    MissingIndex,
    Unknown,
}

impl Operation {
    pub const MISSING_INDEX_REASON: &'static str =
        "The Git index is missing. Preserve the checkout and inspect it before making changes.";
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    pub canonical: PathBuf,
    pub device: u64,
    pub inode: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Checkout {
    pub root: FileIdentity,
    pub git_dir: FileIdentity,
    pub common: FileIdentity,
    pub bare: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub rebase_stop: Option<rebase::Stop>,
    pub prepared_message: Option<String>,
    pub merge_parent: Option<Oid>,
    pub sequence_commit: Option<Oid>,
    pub sequence_step: Option<(usize, usize)>,
    pub identity: Option<Identity>,
    pub features: Features,
    pub sequence: [u8; 32],
    /// Complete ls-files listing, independent of HEAD. An intent-to-add
    /// entry can have the same listing as a fully staged empty blob.
    pub index: [u8; 32],
    /// Staged paths reported against HEAD, independent of working edits.
    /// Bind approval to both fingerprints and HEAD.
    pub staged_paths: [u8; 32],
    pub repo: Arc<Checkout>,
    pub status: Status,
    pub operation: Operation,
    pub refs: Vec<history::Reference>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub enum Route {
    #[default]
    Library,
    Changes,
    History,
    Worktrees,
    Activity,
    Review,
    Resolve,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_survives_status_changes_and_prefers_siblings_to_counterparts() {
        let row = |p: &[u8], side| {
            Some(Change {
                modes: Modes::REGULAR,
                path: RepoPath::new(p).unwrap(),
                side,
                code: b'M',
                original: None,
                submodule: false,
            })
        };
        let prior = [
            None,
            row(b"a", Side::Unstaged),
            row(b"b", Side::Unstaged),
            row(b"c", Side::Unstaged),
            None,
            row(b"b", Side::Staged),
        ];
        let current = prior[2].as_ref();
        let mut after = prior.clone();
        after[2].as_mut().unwrap().code = b'A';
        assert_eq!(next_selection(&prior, &after, current), Some(2));
        for (removed, expected) in [(2, Some(3)), (3, Some(1)), (1, Some(5)), (5, None)] {
            after[removed] = None;
            assert_eq!(next_selection(&prior, &after, current), expected);
        }
    }
    #[test]
    fn path_identity_is_not_lossy() {
        let p = RepoPath::new(b"dir/:(glob)*\n\xff").unwrap();
        assert_eq!(p.bytes(), b"dir/:(glob)*\n\xff");
        assert_eq!(p.display(), r"dir/:(glob)*\n\xff");
        assert_ne!(p.display(), display_bytes(br"dir/:(glob)*\n\xff"));
        for invalid in [
            "",
            ".",
            "/a",
            "../x",
            "x/../y",
            "a//b",
            "a\0b",
            "a/.Git/HEAD",
        ] {
            assert!(RepoPath::new(invalid.as_bytes()).is_none())
        }
    }
    #[test]
    fn reject_abbreviations_and_null_ids() {
        for n in [40, 64] {
            assert!(Oid::parse(&vec![b'a'; n]).is_some());
            assert!(Oid::parse(&vec![b'0'; n]).is_none());
        }
        assert!(Oid::parse(b"abc1234").is_none());
    }
}
pub mod selection;

pub mod rebase;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Features {
    /// History may display local replacements. Index previews and writes
    /// always operate on the stored object IDs.
    pub replacements: Option<[u8; 32]>,
    /// Distinct Git spellings which might overwrite the same checkout file.
    pub aliases: std::collections::BTreeSet<RepoPath>,
    /// File/directory transitions are side-specific. Edits on one side must
    /// not disable unrelated operations on the other side of the index.
    pub directory_changes: std::collections::HashSet<(Side, RepoPath)>,
    /// Digest of the shallow boundary file. Deepening can change this without moving HEAD.
    pub shallow: Option<[u8; 32]>,
    pub sparse: bool,
    /// First assume-unchanged entry, including those absent from status.
    /// Retain only one example for very large or core.ignoreStat checkouts.
    pub assumed: Option<RepoPath>,
    pub assumed_changes: std::collections::BTreeSet<RepoPath>,
    /// Changed index paths that Git marks skip-worktree, including rename sources.
    pub skipped: std::collections::BTreeSet<RepoPath>,
    pub partial: bool,
    pub modules: std::collections::BTreeMap<RepoPath, Gitlink>,
    pub large_files: Vec<RepoPath>,
    pub lfs_available: bool,
    pub autocrlf: bool,
    /// Opaque identity of conversion settings.
    /// Never copy filter commands or attribute values into approval records.
    pub conversion_rules: [u8; 32],
    /// The same for the attributes of each changed path that has any.
    pub attributes: std::collections::BTreeMap<RepoPath, [u8; 32]>,
    /// Changed paths with attributes that can transform a blob on add.
    pub converted: std::collections::BTreeSet<RepoPath>,
}
impl Features {
    /// Paths which only one side lists say nothing about a changed rule.
    pub fn same_attributes(&self, other: &Self) -> bool {
        self.attributes
            .iter()
            .all(|(path, rule)| other.attributes.get(path).is_none_or(|v| v == rule))
    }
    /// Only what a commit of the index depends on.
    pub fn staged(&self, status: &Status) -> Self {
        let keep: std::collections::BTreeSet<_> = status
            .changes
            .iter()
            .filter(|c| c.side == Side::Staged)
            .flat_map(Change::affected_paths)
            .collect();
        let mut only = self.clone();
        only.attributes.retain(|path, _| keep.contains(path));
        only.converted.retain(|path| keep.contains(path));
        only.large_files.retain(|path| keep.contains(path));
        only
    }
    pub const PATH_ALIAS: &'static str =
        "Two Git paths may name one file. Review case and Unicode spelling in Git.";
    pub const DIRECTORY_CHANGE: &'static str =
        "A file and directory share this path. Review the entire replacement in Git.";
    /// Literal pathspecs still include descendants. Find overlapping raw
    /// paths before filtering the list, including both ends of renames.
    pub fn detect_directory_changes(&mut self, status: &Status) {
        self.directory_changes.clear();
        for side in [Side::Unstaged, Side::Staged] {
            let paths: std::collections::HashMap<_, _> = status
                .changes
                .iter()
                .filter(|c| c.side == side)
                .flat_map(Change::affected_paths)
                .map(|path| (path.bytes(), path))
                .collect();
            for (&bytes, &child) in &paths {
                for (i, &ch) in bytes.iter().enumerate() {
                    if ch == b'/'
                        && let Some(&parent) = paths.get(&bytes[..i])
                    {
                        self.directory_changes.insert((side, parent.clone()));
                        self.directory_changes.insert((side, child.clone()));
                    }
                }
            }
        }
    }

    pub const ASSUMED: &'static str =
        "Git may hide edits. Back up local files, clear assume-unchanged in Git and refresh.";
    /// Saving resets the checkout, including paths missing from the preview.
    pub fn stash_save_limit(&self) -> Option<&'static str> {
        if self.assumed.is_some() {
            Some(Self::ASSUMED)
        } else if !self.skipped.is_empty() {
            Some("Include changed skip-worktree paths in the checkout with Git before stashing.")
        } else if !self.aliases.is_empty() {
            Some(Self::PATH_ALIAS)
        } else {
            None
        }
    }

    pub fn stage_limit(&self, change: &Change, partial: bool) -> Option<&'static str> {
        if change.affected_paths().any(|p| self.aliases.contains(p)) {
            return Some(Self::PATH_ALIAS);
        }
        if change.submodule {
            return Some(if change.code == b'?' {
                "Nested repository. Open and trust its folder separately."
            } else {
                "Inspect submodule pointers via Repository → Submodules."
            });
        }
        if partial && let Some(reason) = change.modes.partial_limit() {
            return Some(reason);
        }
        for path in change.affected_paths() {
            if !self.directory_changes.is_empty()
                && self
                    .directory_changes
                    .contains(&(change.side, path.clone()))
            {
                return Some(Self::DIRECTORY_CHANGE);
            }
            if self.assumed_changes.contains(path) {
                return Some(Self::ASSUMED);
            }
            if self.skipped.contains(path) {
                return Some(
                    "Skip-worktree path. Include it in the checkout with Git before editing.",
                );
            }
            if self.large_files.contains(path) {
                if partial {
                    return Some("Git LFS requires a whole-file action.");
                }
                if !self.lfs_available && change.side != Side::Staged {
                    return Some(
                        "Install Git LFS and enable its standard required clean filter first.",
                    );
                }
            }
            if partial && self.converted.contains(path) {
                return Some("Git attributes. Whole file only.");
            }
        }
        if partial && self.autocrlf {
            return Some("Line ending conversion. Whole file only.");
        }
        None
    }

    pub fn summary(&self) -> String {
        let mut flags = vec![];
        if self.assumed.is_some() {
            flags.push("Assume-unchanged · Save Stash disabled")
        }
        if self.replacements.is_some() {
            flags.push("Local replacements · Changes and writes use stored objects")
        }
        if !self.aliases.is_empty() {
            flags.push("Ambiguous file names")
        }
        if self.shallow.is_some() {
            flags.push("Shallow history")
        }
        if self.partial {
            flags.push("Partial clone · offline objects only")
        }
        if self.sparse {
            flags.push("Sparse checkout")
        }
        if !self.modules.is_empty() {
            flags.push("Submodules")
        }
        if !self.large_files.is_empty() {
            flags.push(if self.lfs_available {
                "LFS"
            } else {
                "Git LFS unavailable"
            })
        }
        flags.join(" · ")
    }
}
pub mod alignment;
pub mod code_copy;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub author: String,
    pub committer: String,
    /// Present only when Git signs commits. Changes invalidate prior approval.
    /// The adapter supplies a digest, never the key or command text.
    pub signing_settings: Option<[u8; 32]>,
}
impl Identity {
    pub fn signing_enabled(&self) -> bool {
        self.signing_settings.is_some()
    }
}
