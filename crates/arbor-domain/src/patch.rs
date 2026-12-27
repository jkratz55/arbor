use crate::Change;
use std::{ops::Range, sync::Arc};

/// The side being measured is explicit. A staged blob may be completely
/// different from the file at the same path on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileInfo {
    Worktree {
        bytes: u64,
        permissions: u32,
        link: bool,
    },
    Index(u64),
    Head(u64),
}

/// Display preferences never flow into the index writer.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DiffOptions {
    pub expanded: bool,
    pub ignore_space: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Comparison {
    Change(Change),
    Staged,
    /// Compare a true root to the empty tree, using Git's native reverse diff.
    ReverseRoot(crate::Oid),
    Commit {
        target: crate::Oid,
        parent: Option<crate::Oid>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    pub disk: Option<[u8; 32]>,
    pub file: Option<FileInfo>,
    pub has_cr: bool,
    pub comparison: Comparison,
    pub raw: Arc<[u8]>,
    pub hunks: Vec<Hunk>,
    pub added: usize,
    pub deleted: usize,
    pub limitation: Option<String>,
    /// Size declared by a standard v1 pointer at the start of the diff's new side.
    pub lfs_size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub lines: Range<usize>,
    pub old: usize,
    pub new: usize,
}

fn coordinate(token: &str, sign: char) -> Option<(usize, usize)> {
    let coordinate = token.strip_prefix(sign)?;
    if let Some((start, n)) = coordinate.split_once(',') {
        Some((start.parse().ok()?, n.parse().ok()?))
    } else {
        Some((coordinate.parse().ok()?, 1))
    }
}

fn pointer_size<'a>(records: impl Iterator<Item = &'a str>, side: char) -> Option<u64> {
    let mut content =
        records.filter_map(|line| line.strip_prefix(side).or_else(|| line.strip_prefix(' ')));
    if content.next()? != "version https://git-lfs.github.com/spec/v1" {
        return None;
    }
    let id = content.next()?.strip_prefix("oid sha256:")?;
    if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let size = content.next()?.strip_prefix("size ")?;
    if !size.bytes().all(|b| b.is_ascii_digit()) || content.next().is_some() {
        return None;
    }
    size.parse().ok()
}

/// Coordinates for one raw Git record, shared by unified and split views.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineRole {
    Metadata,
    Hunk(usize),
    Addition(usize),
    Removal(usize),
    Context(usize, usize),
    NoNewline,
}
impl LineRole {
    pub fn description(self) -> String {
        match self {
            Self::Metadata => "File information".into(),
            Self::Hunk(i) => format!("Hunk {i}"),
            Self::Addition(i) => format!("Added, new line {i}"),
            Self::Removal(i) => format!("Removed, old line {i}"),
            Self::Context(a, b) => format!("Unchanged, old line {a}, new line {b}"),
            Self::NoNewline => "No newline at end of file".into(),
        }
    }
}
impl Patch {
    pub fn line_roles(&self) -> Vec<LineRole> {
        let mut roles = Vec::new();
        let mut hunks = self.hunks.iter().enumerate().peekable();
        let (mut end, mut old, mut new) = (0, 0, 0);
        for (i, line) in self.raw.split_inclusive(|b| *b == b'\n').enumerate() {
            roles.push(if hunks.peek().is_some_and(|(_, h)| h.lines.start == i) {
                let (ordinal, h) = hunks.next().unwrap();
                (end, old, new) = (h.lines.end, h.old, h.new);
                LineRole::Hunk(ordinal + 1)
            } else if i >= end {
                LineRole::Metadata
            } else {
                let role = match line[0] {
                    b'+' => LineRole::Addition(new),
                    b'-' => LineRole::Removal(old),
                    b' ' => LineRole::Context(old, new),
                    _ => LineRole::NoNewline,
                };
                if matches!(line[0], b' ' | b'-') {
                    old += 1;
                }
                if matches!(line[0], b' ' | b'+') {
                    new += 1;
                }
                role
            });
        }
        roles
    }
    pub fn unavailable(comparison: Comparison, reason: &str) -> Self {
        Self {
            disk: None,
            file: None,
            has_cr: false,
            comparison,
            raw: Arc::from([]),
            hunks: Vec::new(),
            added: 0,
            deleted: 0,
            limitation: Some(reason.into()),
            lfs_size: None,
        }
    }
    pub fn parse(comparison: Comparison, raw: Vec<u8>) -> Self {
        if raw.len() > 2 * 1024 * 1024 {
            return Self::unavailable(
                comparison,
                "Diff exceeds 2 MiB. Open externally to inspect the complete file.",
            );
        }
        let Ok(text) = std::str::from_utf8(&raw) else {
            return Self::unavailable(comparison, "Non-UTF-8 data. Inspect in an external editor.");
        };
        let mut hunks: Vec<Hunk> = Vec::new();
        let (mut added, mut deleted) = (0, 0);
        let mut reason = None;
        let mut remaining = (0, 0);
        // A C-locale Git marker can only annotate the immediately preceding
        // record at EOF on every side that record consumes.
        let mut can_mark = false;
        let mut terminal_hunk = false;
        for (i, line) in text.split_inclusive('\n').enumerate() {
            if i >= 20_000 || line.len() > 16384 {
                return Self::unavailable(
                    comparison,
                    "Preview exceeds 20,000 lines or contains a line over 16 KiB.",
                );
            }
            if line.starts_with('\\') {
                if !can_mark || line != "\\ No newline at end of file\n" {
                    return Self::unavailable(
                        comparison,
                        "Invalid end-of-file marker. Refresh the diff.",
                    );
                }
                can_mark = false;
                terminal_hunk = true;
                if let Some(h) = hunks.last_mut() {
                    h.lines.end = i + 1;
                }
                continue;
            }
            can_mark = false;
            if line.starts_with("diff --git ") && remaining == (0, 0) {
                terminal_hunk = false;
            }
            if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
                reason = Some("Binary file. Only whole-file operations are available.".into());
            }
            if line.starts_with("@@ ") {
                let mut parts = line.split_ascii_whitespace().skip(1);
                let coords = parts
                    .next()
                    .and_then(|s| coordinate(s, '-'))
                    .zip(parts.next().and_then(|s| coordinate(s, '+')));
                let Some(((old, a), (new, b))) = coords else {
                    return Self::unavailable(comparison, "Unsupported patch format.");
                };
                if remaining != (0, 0)
                    || terminal_hunk
                    || parts.next() != Some("@@")
                    || old.checked_add(a).is_none()
                    || new.checked_add(b).is_none()
                {
                    return Self::unavailable(comparison, "Invalid hunk header.");
                }
                remaining = (a, b);
                hunks.push(Hunk {
                    lines: i..i + 1,
                    old,
                    new,
                });
            } else if remaining != (0, 0) {
                let delta = match line.as_bytes()[0] {
                    b' ' => (1, 1),
                    b'+' => {
                        added += 1;
                        (0, 1)
                    }
                    b'-' => {
                        deleted += 1;
                        (1, 0)
                    }
                    _ => return Self::unavailable(comparison, "Invalid patch record."),
                };
                if !line.ends_with('\n') || remaining.0 < delta.0 || remaining.1 < delta.1 {
                    return Self::unavailable(comparison, "Invalid patch length.");
                }
                remaining.0 -= delta.0;
                remaining.1 -= delta.1;
                can_mark = (delta.0 == 0 || remaining.0 == 0) && (delta.1 == 0 || remaining.1 == 0);
                if let Some(h) = hunks.last_mut() {
                    h.lines.end = i + 1
                }
            }
        }
        if remaining != (0, 0) {
            return Self::unavailable(comparison, "Incomplete diff. Refresh before continuing.");
        }
        let mut lfs_size = None;
        if matches!(comparison, Comparison::Change(_))
            && let Some(first) = hunks.first()
        {
            let records = text
                .lines()
                .skip(first.lines.start + 1)
                .take(first.lines.len() - 1);
            if first.new == 1 {
                lfs_size = pointer_size(records.clone(), '+');
            }
            if lfs_size.is_some() || first.old == 1 && pointer_size(records, '-').is_some() {
                reason = Some("Git LFS pointer. Only whole-file operations are available.".into());
            }
        }
        Self {
            disk: None,
            file: None,
            has_cr: raw.contains(&b'\r'),
            comparison,
            lfs_size,
            raw: raw.into(),
            hunks,
            added,
            deleted,
            limitation: reason,
        }
    }
    pub fn text(&self) -> &str {
        if self.raw.is_empty() {
            return self
                .limitation
                .as_deref()
                .unwrap_or("No changes to display.");
        }
        std::str::from_utf8(&self.raw).unwrap_or("Non-UTF-8 data")
    }
}

/// Decode a header emitted by our explicit a/ and b/ prefixes with rename
/// detection off. Halves have equal byte lengths even when a path contains " b/".
pub fn header_path(header: &str) -> Option<crate::RepoPath> {
    let pair = header.strip_prefix("diff --git ")?.as_bytes();
    if pair.len() % 2 != 1 || pair[pair.len() / 2] != b' ' {
        return None;
    }
    let left = &pair[..pair.len() / 2];
    let right = &pair[pair.len() / 2 + 1..];
    if let (Some(a), Some(b)) = (left.strip_prefix(b"a/"), right.strip_prefix(b"b/")) {
        return (a == b).then(|| crate::RepoPath::new(a)).flatten();
    }
    let a = left.strip_prefix(b"\"a/")?.strip_suffix(b"\"")?;
    let b = right.strip_prefix(b"\"b/")?.strip_suffix(b"\"")?;
    if a != b {
        return None;
    }
    let mut bytes = Vec::with_capacity(a.len());
    let mut chars = a.iter().copied();
    while let Some(c) = chars.next() {
        if c != b'\\' {
            bytes.push(c);
            continue;
        }
        bytes.push(match chars.next()? {
            b'a' => 7,
            b'b' => 8,
            b't' => 9,
            b'n' => 10,
            b'v' => 11,
            b'f' => 12,
            b'r' => 13,
            c @ (b'\\' | b'"') => c,
            high @ b'0'..=b'3' => {
                let mut n = high - b'0';
                for _ in 0..2 {
                    let digit = chars.next()?.checked_sub(b'0')?;
                    if digit > 7 {
                        return None;
                    }
                    n = n * 8 + digit;
                }
                n
            }
            _ => return None,
        });
    }
    crate::RepoPath::new(&bytes)
}

/// Project UTF-16 text selections onto the visible, ordered change rows.
/// Each output range indexes the supplied slice, never the raw Git patch.
/// A caret touches its own line. A range ending at column zero excludes
/// the following line. Multiple fragments of a line count only once.
pub fn selected_spans(
    changed: &[(Range<usize>, usize)],
    selections: impl IntoIterator<Item = Range<usize>>,
) -> Vec<Range<usize>> {
    let mut spans: Vec<_> = selections
        .into_iter()
        .filter_map(|s| {
            if s.end < s.start {
                return None;
            }
            let end = s.end.max(s.start.saturating_add(1));
            let first = changed.partition_point(|(r, _)| r.end <= s.start);
            let last = changed.partition_point(|(r, _)| r.start < end);
            (first < last).then_some(first..last)
        })
        .collect();
    spans.sort_unstable_by_key(|span| span.start);
    spans.dedup_by(|next, prior| {
        if next.start > prior.end {
            return false;
        }
        prior.end = prior.end.max(next.end);
        true
    });
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disjoint_ranges_omit_gaps_and_deduplicate_changed_records() {
        let rows = [(10..22, 3), (22..40, 4), (55..69, 8), (96..110, 22)];
        let spans = selected_spans(&rows, [100..103, 10..15, 19..20, 42..49, 16..22]);
        assert_eq!(spans, [0..1, 3..4]);
        assert_eq!(
            selected_spans(&rows, [0..15, 13..41, 25..55, 103..104]),
            [0..2, 3..4]
        );
        let selected = selected_spans(&rows, [12..30, 56..57, 40..80])
            .into_iter()
            .flatten()
            .map(|i| rows[i].1)
            .collect::<Vec<_>>();
        assert_eq!(selected, [3, 4, 8]);
    }

    #[test]
    fn carets_and_exclusive_edges_match_the_visible_rows() {
        let rows = [(10..22, 3), (22..40, 4), (55..69, 8), (96..110, 22)];
        let selected = |start, end| {
            selected_spans(&rows, std::iter::once(start..end))
                .into_iter()
                .flatten()
                .map(|i| rows[i].1)
                .collect::<Vec<_>>()
        };
        assert_eq!(selected(22, 22), [4]);
        assert_eq!(selected(10, 22), [3]);
        assert_eq!(selected(39, 55), [4]);
        for point in [0, 9, 40, 69, 110, usize::MAX] {
            assert!(selected(point, point).is_empty());
        }
        assert!(selected(40, 55).is_empty());
        assert!(selected(26, 12).is_empty());
    }

    #[test]
    fn line_descriptions_reset_at_each_hunk_and_skip_markers() {
        use LineRole::*;
        let raw = "--- a/f\n+++ b/f\n@@ -10,2 +11,3 @@\n-old\n+new\n+🙂\n same\n@@ -21 +23 @@\n--- x\n\\ No newline at end of file\n+++ y\n";
        let p = Patch::parse(Comparison::Staged, raw.as_bytes().to_vec());
        assert_eq!(
            p.line_roles(),
            [
                Metadata,
                Metadata,
                Hunk(1),
                Removal(10),
                Addition(11),
                Addition(12),
                Context(11, 13),
                Hunk(2),
                Removal(21),
                NoNewline,
                Addition(23)
            ]
        );
    }
    #[test]
    fn oversized_coordinates_cannot_overflow_line_numbers() {
        let raw = format!("@@ -{} +1 @@\n-a\n+b\n", usize::MAX);
        let p = Patch::parse(Comparison::Staged, raw.into_bytes());
        assert!(p.limitation.is_some() && p.line_roles().is_empty());
    }
    #[test]
    fn misplaced_or_truncated_eof_records_require_a_refresh() {
        let marker = "\\ No newline at end of file\n";
        for invalid in [
            format!("{marker}@@ -1 +1 @@\n-a\n+b\n"),
            format!("@@ -1 +1 @@\n{marker}-a\n+b\n"),
            format!("@@ -1 +1 @@\n-a\n+b\n{marker}{marker}"),
            format!("@@ -1,2 +1 @@\n-a\n{marker}-b\n+c\n"),
            format!("@@ -1 +1,2 @@\n-a\n+b\n{marker}+c\n"),
            format!("@@ -1 +1 @@\n-a\n+b\n{marker}@@ -3 +3 @@\n-c\n+d\n"),
            "@@ -1 +1 @@\n-a\n+b\n\\ No newline fake\n".into(),
            "@@ -1 +1 @@\n-a\n+b".into(),
        ] {
            let p = Patch::parse(Comparison::Staged, invalid.into_bytes());
            assert!(p.limitation.is_some() && p.hunks.is_empty());
        }
        let file = format!("diff --git a/x b/x\n@@ -1 +1 @@\n-x\n{marker}+y\n{marker}");
        let p = Patch::parse(Comparison::Staged, file.repeat(2).into_bytes());
        assert!(p.limitation.is_none() && p.hunks.len() == 2);
    }
    #[test]
    fn plus_headers_and_no_final_newline() {
        let raw=b"--- a/f\n+++ b/f\n@@ -1 +1 @@\n--- header\n\\ No newline at end of file\n+++ body\n\\ No newline at end of file\n";
        let patch = Patch::parse(Comparison::Staged, raw.to_vec());
        assert_eq!(patch.hunks[0].lines, 2..7);
        assert_eq!((patch.added, patch.deleted), (1, 1));
        assert_eq!(&*patch.raw, raw);
        assert!(
            Patch::parse(Comparison::Staged, b"@@ -1 +1 @@\n-a\n".to_vec())
                .limitation
                .is_some()
        );
    }
}
