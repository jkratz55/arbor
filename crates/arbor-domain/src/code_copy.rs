//! Translate a rendered diff selection back to source text. No display text
//! is parsed, so an actual "·" or "→" in a file survives whitespace mode.
use crate::patch::{LineRole, Patch};
use std::{ops::Range, sync::Arc};

pub const TAB_MARK: &str = "→   ";

struct Row {
    display: Range<usize>,
    body: usize,
    source: Range<usize>,
    missing_lf: bool,
}

/// All coordinates belong to one immutable presentation of one side. Source
/// positions are bytes in Git's patch, display positions are UTF-16 units.
pub struct CodeMap {
    raw: Arc<[u8]>,
    rows: Vec<Row>,
    marks: bool,
}

fn width(c: char, marks: bool) -> usize {
    if marks && c == '\t' {
        TAB_MARK.encode_utf16().count()
    } else {
        c.len_utf16()
    }
}

impl CodeMap {
    pub fn for_rows(patch: &Patch, visible: &[(Range<usize>, usize)], marks: bool) -> Self {
        let roles = patch.line_roles();
        let mut next = visible.iter().peekable();
        let mut rows = Vec::with_capacity(visible.len());
        let mut offset = 0;
        for (i, text) in patch.text().split_inclusive('\n').enumerate() {
            let base = offset;
            offset += text.len();
            let Some((range, _)) = next.next_if(|(_, index)| *index == i) else {
                continue;
            };
            if !matches!(
                roles.get(i),
                Some(LineRole::Context(..) | LineRole::Addition(_) | LineRole::Removal(_))
            ) {
                continue;
            }
            let code = &text[1..];
            let missing_lf =
                roles.get(i + 1) == Some(&LineRole::NoNewline) || !code.ends_with('\n');
            let len = code.chars().map(|c| width(c, marks)).sum::<usize>()
                + usize::from(!code.ends_with('\n'));
            if range.len() < len {
                continue;
            }
            rows.push(Row {
                display: range.clone(),
                body: range.end - len,
                source: base + 1..offset - usize::from(missing_lf && code.ends_with('\n')),
                missing_lf,
            });
        }
        Self {
            raw: patch.raw.clone(),
            rows,
            marks,
        }
    }

    fn intersect(&self, selected: Range<usize>) -> &[Row] {
        let first = self
            .rows
            .partition_point(|r| r.display.end <= selected.start);
        let end = selected.end.max(selected.start.saturating_add(1));
        let count = self.rows[first..].partition_point(|r| r.display.start < end);
        &self.rows[first..first + count]
    }

    pub fn has_lines(&self, selected: Range<usize>) -> bool {
        !self.intersect(selected).is_empty()
    }

    /// Native selections arrive in document order. Two disjoint fragments
    /// can touch the same line. Whole-line copy includes that line only once.
    pub fn selections(&self, ranges: impl Iterator<Item = Range<usize>>, whole: bool) -> String {
        let mut output = String::new();
        let mut through = 0;
        for mut r in ranges {
            if whole {
                let rows = self.intersect(r);
                let Some(first) = rows.first() else { continue };
                let end = rows.last().unwrap().display.end;
                if end <= through {
                    continue;
                }
                r = first.display.start.max(through)..end;
            }
            let text = self.text(r.clone(), whole);
            if text.is_empty() {
                continue;
            }
            if !output.is_empty() && !output.ends_with('\n') {
                output.push('\n');
            }
            output.push_str(&text);
            through = r.end;
        }
        output
    }

    /// Ordinary Copy keeps the exact substring. Copy Code Lines expands even
    /// an insertion point to its record. Never put a synthetic EOF newline
    /// on the clipboard, except as a separator between two copied fragments.
    pub fn text(&self, selected: Range<usize>, whole_lines: bool) -> String {
        let mut value = String::new();
        if !whole_lines && selected.is_empty() {
            return value;
        }
        let mut separate = false;
        for row in self.intersect(selected.clone()) {
            if !whole_lines && selected.end <= row.body {
                continue;
            }
            let Ok(code) = std::str::from_utf8(&self.raw[row.source.clone()]) else {
                continue;
            };
            let before = value.len();
            if separate {
                value.push('\n');
            }
            if whole_lines || selected.start <= row.body && selected.end >= row.display.end {
                value.push_str(code);
            } else {
                let mut position = row.body;
                for c in code.chars() {
                    if position >= selected.end {
                        break;
                    }
                    position += width(c, self.marks);
                    if position > selected.start {
                        value.push(c);
                    }
                }
            }
            if value.len() == before + usize::from(separate) {
                value.truncate(before);
            } else {
                separate = row.missing_lf;
            }
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patch::Comparison;

    fn patch(text: &str) -> Patch {
        let p = Patch::parse(Comparison::Staged, text.as_bytes().to_vec());
        assert!(p.limitation.is_none());
        p
    }

    #[test]
    fn copy_uses_visible_records_without_metadata_padding_or_folded_rows() {
        let p = patch(
            "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-first\n+hidden\n@@ -9,2 +9,3 @@\n same\n-old\n+new\n+more\n",
        );
        let left = CodeMap::for_rows(
            &p,
            &[
                (0..15, 0),
                (15..23, 1),
                (23..40, 3),
                (40..55, 6),
                (55..67, 7),
                (67..78, 8),
            ],
            false,
        );
        let right = CodeMap::for_rows(
            &p,
            &[
                (0..15, 3),
                (15..30, 6),
                (30..42, 7),
                (42..53, 9),
                (53..65, 10),
            ],
            false,
        );
        assert_eq!(left.text(0..79, false), "same\nold\n");
        assert_eq!(right.text(0..65, false), "same\nnew\nmore\n");
        assert_eq!(left.text(0..55, true), "");
        assert_eq!(left.text(78..78, true), "");
        assert_eq!(left.text(67..67, true), "old\n");
        assert_eq!(left.text(62..67, true), "same\n");
        assert_eq!(left.text(67..74, false), "");
        assert_eq!(left.text(64..75, false), "me\no");
    }

    #[test]
    fn copy_restores_tabs_literal_symbols_and_scalar_boundaries() {
        let p = patch("@@ -0,0 +1 @@\n+\t·→ 🦀abc\r\n");
        // Four columns of rendered tab, three literal characters, one
        // surrogate pair, three ASCII characters and CRLF after a 13-unit prefix.
        let map = CodeMap::for_rows(&p, &[(0..27, 1)], true);
        assert_eq!(map.text(0..27, false), "\t·→ 🦀abc\r\n");
        assert_eq!(map.text(14..16, false), "\t");
        assert_eq!(map.text(17..20, false), "·→ ");
        assert_eq!(map.text(20..21, false), "🦀");
        assert_eq!(map.text(21..23, false), "🦀a");
        assert_eq!(map.text(22..25, false), "abc");
        assert_eq!(map.text(25..27, false), "\r\n");
        assert_eq!(map.text(0..0, false), "");
        assert_eq!(map.text(22..22, true), "\t·→ 🦀abc\r\n");
    }

    #[test]
    fn disjoint_ranges_deduplicate_only_whole_lines() {
        let p = patch("@@ -0,0 +1,3 @@\n+abc\n+def\n+ghi\n");
        let map = CodeMap::for_rows(&p, &[(0..17, 1), (17..34, 2), (34..51, 3)], false);
        let parts = [13..14, 15..16, 48..50];
        assert_eq!(map.selections(parts.clone().into_iter(), false), "a\nc\nhi");
        assert_eq!(map.selections(parts.into_iter(), true), "abc\nghi\n");
        assert_eq!(
            map.selections([13..14, 15..31, 32..49].into_iter(), true),
            "abc\ndef\nghi\n"
        );
    }

    #[test]
    fn copy_preserves_eof_without_joining_adjacent_versions() {
        let p = patch(
            "@@ -1 +1 @@\n-old\n\\ No newline at end of file\n+new\n\\ No newline at end of file\n",
        );
        let map = CodeMap::for_rows(
            &p,
            &[
                (0..13, 0),
                (13..30, 1),
                (30..60, 2),
                (60..77, 3),
                (77..107, 4),
            ],
            false,
        );
        assert_eq!(map.text(13..30, false), "old");
        assert_eq!(map.text(60..77, true), "new");
        assert_eq!(map.text(0..107, false), "old\nnew");
        assert_eq!(map.text(26..74, false), "old\nn");
        assert_eq!(map.text(29..30, false), "");
        assert_eq!(map.text(30..60, true), "");
        assert_eq!(map.text(77..107, false), "");
        let last = patch("@@ -1 +1 @@\n context\n\\ No newline at end of file\n");
        assert_eq!(
            CodeMap::for_rows(&last, &[(0..21, 1)], false).text(0..21, false),
            "context"
        );
    }
}
