use crate::patch::Patch;
use std::fmt::Write;
#[derive(Default)]
pub struct Columns {
    pub before: String,
    pub after: String,
    pub lines: Vec<(Option<usize>, Option<usize>)>,
}
impl Patch {
    pub fn aligned(&self) -> Columns {
        let mut output = Columns::default();
        let records = self.text().split_terminator('\n').collect::<Vec<_>>();
        for h in &self.hunks {
            let mut i = h.lines.start;
            let _ = writeln!(output.before, "{}", records[i]);
            let _ = writeln!(output.after, "{}", records[i]);
            output.lines.push((Some(i), Some(i)));
            let (mut old, mut new) = (h.old, h.new);
            i += 1;
            while i < h.lines.end {
                let start = i;
                while i < h.lines.end && records[i].starts_with('-') {
                    i += 1
                }
                let split = i;
                // Git's note about a missing final newline follows its line.
                let mut note = |removed: bool| {
                    (removed && i < h.lines.end && records[i].starts_with('\\')).then(|| {
                        i += 1;
                        i - 1
                    })
                };
                let old_note = note(split > start);
                let first = i;
                while i < h.lines.end && records[i].starts_with('+') {
                    i += 1
                }
                let last = i;
                let new_note = (last > first && i < h.lines.end && records[i].starts_with('\\'))
                    .then(|| {
                        i += 1;
                        i - 1
                    });
                if i == start {
                    let line = records[i];
                    if let Some(body) = line.strip_prefix(' ') {
                        let _ = writeln!(output.before, " {old:>4}  {body}");
                        let _ = writeln!(output.after, " {new:>4}  {body}");
                        old += 1;
                        new += 1;
                    } else {
                        let _ = writeln!(output.before, "{line}");
                        let _ = writeln!(output.after, "{line}");
                    }
                    output.lines.push((Some(i), Some(i)));
                    i += 1;
                    continue;
                }
                for n in 0..(split - start).max(last - first) {
                    let left = (start + n < split).then_some(start + n);
                    let right = (first + n < last).then_some(first + n);
                    if let Some(idx) = left {
                        let _ = writeln!(output.before, "-{old:>4}  {}", &records[idx][1..]);
                        old += 1
                    } else {
                        output.before.push('\n')
                    }
                    if let Some(idx) = right {
                        let _ = writeln!(output.after, "+{new:>4}  {}", &records[idx][1..]);
                        new += 1
                    } else {
                        output.after.push('\n')
                    }
                    output.lines.push((left, right));
                }
                if old_note.is_some() || new_note.is_some() {
                    for (column, note) in [
                        (&mut output.before, old_note),
                        (&mut output.after, new_note),
                    ] {
                        let _ = writeln!(column, "{}", note.map_or("", |idx| records[idx]));
                    }
                    output.lines.push((old_note, new_note));
                }
            }
        }
        output
    }
}
/// Find the different spans in a replacement, respecting Unicode scalar boundaries.
/// Returned coordinates are UTF-16 for native text storage, never Git offsets.
pub fn changed_spans(a: &str, b: &str) -> [(usize, usize); 2] {
    let mut bytes = 0;
    let mut prefix = 0;
    for (l, r) in a.chars().zip(b.chars()) {
        if l != r {
            break;
        }
        bytes += l.len_utf8();
        prefix += l.len_utf16();
    }
    let (a, b) = (&a[bytes..], &b[bytes..]);
    let suffix = a
        .chars()
        .rev()
        .zip(b.chars().rev())
        .take_while(|(x, y)| x == y)
        .map(|(c, _)| c.len_utf16())
        .sum::<usize>();
    [
        (prefix, a.encode_utf16().count() - suffix),
        (prefix, b.encode_utf16().count() - suffix),
    ]
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_replacements_do_not_split_surrogates() {
        assert_eq!(changed_spans("🐝one💡", "🐝two💡"), [(2, 3), (2, 3)]);
        assert_eq!(changed_spans("🐝x", "🐝🚀x"), [(2, 0), (2, 2)]);
        assert_eq!(changed_spans("aaa", "aaaa"), [(3, 0), (3, 1)]);
    }
    #[test]
    fn a_missing_final_newline_is_shown_only_on_its_own_side() {
        let note = "\\ No newline at end of file";
        let split = |hunk: String| {
            let p = Patch::parse(crate::patch::Comparison::Staged, hunk.into_bytes());
            let columns = p.aligned();
            let rows = |text: &str| text.lines().skip(1).map(str::to_owned).collect::<Vec<_>>();
            (rows(&columns.before), rows(&columns.after), columns.lines)
        };
        let (before, after, lines) = split(format!("@@ -1 +1 @@\n-last\n+last\n{note}\n"));
        assert_eq!(before, ["-   1  last", ""]);
        assert_eq!(after, ["+   1  last", note]);
        assert_eq!(lines[1..], [(Some(1), Some(2)), (None, Some(3))]);
        let (before, after, _) = split(format!("@@ -1 +1 @@\n-last\n{note}\n+last\n"));
        assert_eq!(before, ["-   1  last", note]);
        assert_eq!(after, ["+   1  last", ""]);
        // An edit to a last line which never had one stays paired.
        let (before, after, lines) = split(format!("@@ -1 +1 @@\n-old\n{note}\n+new\n{note}\n"));
        assert_eq!(before, ["-   1  old", note]);
        assert_eq!(after, ["+   1  new", note]);
        assert_eq!(lines[1..], [(Some(1), Some(3)), (Some(2), Some(4))]);
    }
    #[test]
    fn replacements_pad_the_shorter_side() {
        let p = Patch::parse(
            crate::patch::Comparison::Staged,
            b"@@ -1,2 +1,3 @@\n-before\n+after\n+another\n same\n".to_vec(),
        );
        let columns = p.aligned();
        assert_eq!(
            columns.lines,
            [
                (Some(0), Some(0)),
                (Some(1), Some(2)),
                (None, Some(3)),
                (Some(4), Some(4))
            ]
        );
        assert_eq!(
            columns.before.lines().count(),
            columns.after.lines().count()
        );
    }
}
