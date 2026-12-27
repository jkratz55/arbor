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
                while i < h.lines.end && records[i].starts_with('+') {
                    i += 1
                }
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
                for n in 0..(split - start).max(i - split) {
                    let left = (start + n < split).then_some(start + n);
                    let right = (split + n < i).then_some(split + n);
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
