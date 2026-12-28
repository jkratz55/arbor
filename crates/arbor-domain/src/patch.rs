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
    /// A changed or context line has characters that hide or reorder code.
    pub hidden: bool,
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
            hidden: false,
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
        if raw.len() > PREVIEW_BYTES {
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
        let mut hidden = false;
        for (i, line) in text.split_inclusive('\n').enumerate() {
            if i >= PREVIEW_LINES || line.len() > PREVIEW_WIDTH {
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
                hidden |= crate::visible::has_hidden(&line[1..]);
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
            hidden,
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

const PREVIEW_BYTES: usize = 2 * 1024 * 1024;
const PREVIEW_LINES: usize = 20_000;
const PREVIEW_WIDTH: usize = 16384;

/// Build a preview of many files from Git's output as it arrives. A file that
/// cannot be shown keeps its header and object IDs, and the others stay whole.
/// Memory stays within the preview budget however large the comparison is.
#[derive(Default)]
pub struct Files {
    out: Vec<u8>,
    lines: usize,
    record: Vec<u8>,
    oversized: bool,
    /// Where the current file's first hunk starts, in bytes and lines.
    body: Option<(usize, usize)>,
    skipping: bool,
    count: usize,
    limited: usize,
    omitted: usize,
    reason: Option<&'static str>,
}

impl Files {
    const HEADER: &'static [u8] = b"diff --git ";

    pub fn feed(&mut self, bytes: &[u8]) {
        for piece in bytes.split_inclusive(|b| *b == b'\n') {
            let room = (PREVIEW_WIDTH + 1).saturating_sub(self.record.len());
            self.record
                .extend_from_slice(&piece[..piece.len().min(room)]);
            self.oversized |= piece.len() > room || self.record.len() > PREVIEW_WIDTH;
            if piece.ends_with(b"\n") {
                self.line();
            }
        }
    }

    fn line(&mut self) {
        let line = std::mem::take(&mut self.record);
        let oversized = std::mem::take(&mut self.oversized);
        if line.starts_with(Self::HEADER) {
            self.count += 1;
            self.body = None;
            // Leave room for this header, one notice and the final summary.
            self.skipping = self.lines + 16 > PREVIEW_LINES
                || self.out.len() + 2 * PREVIEW_WIDTH > PREVIEW_BYTES;
            if self.skipping {
                self.omitted += 1;
                return;
            }
        }
        if self.skipping {
            return;
        }
        if self.body.is_none() && line.starts_with(b"@@ ") {
            self.body = Some((self.out.len(), self.lines));
        }
        let problem = if oversized {
            Some("Line over 16 KiB")
        } else if self.body.is_some() && std::str::from_utf8(&line).is_err() {
            Some("Not UTF-8 text")
        } else if self.lines + 8 > PREVIEW_LINES
            || self.out.len() + line.len() + PREVIEW_WIDTH > PREVIEW_BYTES
        {
            Some("Too large for this preview")
        } else {
            None
        };
        if let Some(reason) = problem {
            if let Some((bytes, lines)) = self.body {
                self.out.truncate(bytes);
                self.lines = lines;
            }
            self.push(format!("Not shown · {reason}. Inspect this file separately.\n").as_bytes());
            self.limit(reason);
            self.skipping = true;
            return;
        }
        if self.body.is_none() && line.starts_with(b"Binary files ") {
            self.limit("Binary file");
        }
        // Git quotes unusual paths unless core.quotePath is off.
        self.push(String::from_utf8_lossy(&line).as_bytes());
    }

    fn push(&mut self, line: &[u8]) {
        self.out.extend_from_slice(line);
        self.lines += 1;
    }

    fn limit(&mut self, reason: &'static str) {
        self.limited += 1;
        self.reason.get_or_insert(reason);
    }

    pub fn finish(mut self, comparison: Comparison) -> Patch {
        if !self.record.is_empty() {
            return Patch::unavailable(comparison, "Incomplete diff. Refresh before continuing.");
        }
        if self.omitted > 0 {
            let more = self.omitted;
            self.push(
                format!(
                    "Not shown · {more} more {}. Inspect them in Git.\n",
                    if more == 1 { "file" } else { "files" }
                )
                .as_bytes(),
            );
        }
        let missing = self.limited + self.omitted;
        let mut patch = Patch::parse(comparison, self.out);
        if missing > 0 && (patch.limitation.is_none() || !patch.raw.is_empty()) {
            patch.limitation = Some(match (self.count, self.reason) {
                (1, Some(reason)) => format!("{reason}. This file cannot be previewed here."),
                (count, _) => format!("{missing} of {count} files cannot be previewed here."),
            });
        }
        patch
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
    fn one_unusual_file_never_hides_the_others() {
        let file = |name: &str, body: &[u8]| {
            let mut raw = format!(
                "diff --git a/{name} b/{name}\nindex {}..{} 100644\n--- a/{name}\n+++ b/{name}\n@@ -1 +1,2 @@\n same\n+",
                "a".repeat(40),
                "b".repeat(40)
            )
            .into_bytes();
            raw.extend_from_slice(body);
            raw.push(b'\n');
            raw
        };
        let wide = vec![b'x'; PREVIEW_WIDTH];
        for (bad, reason) in [
            (&b"caf\xe9"[..], "Not UTF-8 text"),
            (&wide[..], "Line over 16 KiB"),
        ] {
            let parts = [file("a", b"first"), file("bad", bad), file("z", b"last")];
            let raw = parts.concat();
            for size in [1, 7, raw.len()] {
                let mut files = Files::default();
                raw.chunks(size).for_each(|chunk| files.feed(chunk));
                let patch = files.finish(Comparison::Staged);
                let text = patch.text();
                assert!(text.contains("+first\n") && text.contains("+last\n"));
                assert!(text.contains(&format!("Not shown · {reason}")));
                assert!(text.contains("diff --git a/bad b/bad\nindex aaaa"));
                assert_eq!((patch.hunks.len(), patch.added), (2, 2));
                assert_eq!(
                    patch.limitation.as_deref(),
                    Some("1 of 3 files cannot be previewed here.")
                );
            }
        }
        // Different contents stay distinguishable by their object IDs.
        let mut files = Files::default();
        files.feed(&[file("a", b"first"), file("z", b"last")].concat());
        let whole = files.finish(Comparison::Staged);
        assert!(whole.limitation.is_none());
        assert_eq!(
            &*whole.raw,
            [file("a", b"first"), file("z", b"last")].concat()
        );
    }

    #[test]
    fn many_or_huge_files_stay_within_the_preview_budget() {
        let mut files = Files::default();
        for i in 0..30_000 {
            files.feed(
                format!("diff --git a/{i} b/{i}\n--- a/{i}\n+++ b/{i}\n@@ -0,0 +1 @@\n+x\n")
                    .as_bytes(),
            );
        }
        let patch = files.finish(Comparison::Staged);
        assert!(patch.hunks.len() > 3_000, "{:?}", patch.limitation);
        assert!(patch.text().contains("more files. Inspect them in Git."));
        assert!(patch.limitation.unwrap().contains("of 30000 files"));
        let mut files = Files::default();
        files.feed(b"diff --git a/big b/big\n--- a/big\n+++ b/big\n@@ -0,0 +1,900000 @@\n");
        for _ in 0..900_000 {
            files.feed(b"+line\n");
        }
        files.feed(b"diff --git a/s b/s\n--- a/s\n+++ b/s\n@@ -0,0 +1 @@\n+small\n");
        assert!(files.out.capacity() < 2 * PREVIEW_BYTES);
        let patch = files.finish(Comparison::Staged);
        assert!(patch.text().contains("Not shown · Too large") && patch.text().contains("+small"));
        assert_eq!(patch.hunks.len(), 1);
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
