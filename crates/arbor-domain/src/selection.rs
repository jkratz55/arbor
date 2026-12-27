//! Rebuild the exact target bytes from canonical Git records. AppKit text is never used as input.
use crate::{
    Side,
    patch::{Comparison, Patch},
};
use std::collections::BTreeSet;

pub struct Selection {
    pub desired: Vec<u8>,
    pub forward: Vec<u8>,
}
fn quoted(prefix: u8, path: &[u8]) -> String {
    let mut text = format!("\"{}/", prefix as char);
    for b in path {
        text.push_str(&format!("\\{b:03o}"))
    }
    text.push('"');
    text
}
/// Git groups deletions before additions. When every mark in an
/// equal-length replacement is a full pair, apply those pairs in the
/// positions shown by Split. A one-sided mark still means the exact
/// insertion or deletion in canonical Git order.
fn selected_order(
    records: &[&[u8]],
    lines: std::ops::Range<usize>,
    marks: &BTreeSet<usize>,
) -> Vec<usize> {
    let mut order = Vec::with_capacity(lines.len());
    let mut removed = Vec::new();
    let mut added = Vec::new();
    let flush = |order: &mut Vec<usize>, removed: &mut Vec<usize>, added: &mut Vec<usize>| {
        if removed.len() == added.len()
            && removed.len() > 1
            && removed
                .iter()
                .zip(added.iter())
                .all(|(old, new)| marks.contains(old) == marks.contains(new))
        {
            order.extend(
                removed
                    .drain(..)
                    .zip(added.drain(..))
                    .flat_map(|(old, new)| [old, new]),
            );
        } else {
            order.append(removed);
            order.append(added);
        }
    };
    for line in lines {
        match records[line].first() {
            Some(b'-') => removed.push(line),
            Some(b'+') => added.push(line),
            Some(b'\\') => {} // The raw record still owns its final newline marker.
            _ => {
                flush(&mut order, &mut removed, &mut added);
                order.push(line);
            }
        }
    }
    flush(&mut order, &mut removed, &mut added);
    order
}

impl Patch {
    pub fn changed_lines(&self) -> Vec<usize> {
        let lines = self
            .text()
            .as_bytes()
            .split_inclusive(|b| *b == b'\n')
            .collect::<Vec<_>>();
        self.hunks
            .iter()
            .flat_map(|h| h.lines.clone().skip(1))
            .filter(|i| matches!(lines[*i].first(), Some(b'+' | b'-')))
            .collect()
    }
    pub fn selected(&self, index: &[u8], lines: &[usize]) -> Option<Selection> {
        let Comparison::Change(c) = &self.comparison else {
            return None;
        };
        if c.modes.partial_limit().is_some()
            || c.code != b'M'
            || c.submodule
            || c.original.is_some()
            || c.side == Side::Conflict
            || self.limitation.is_some()
            || lines.is_empty()
            || index.len() > 2 * 1024 * 1024
            || std::str::from_utf8(index).is_err()
            || index.contains(&0)
            || index.contains(&b'\r')
            || self.raw.contains(&b'\r')
            || self
                .text()
                .lines()
                .any(|l| l.starts_with("old mode ") || l.starts_with("new mode "))
        {
            return None;
        }
        let mut chosen = lines.iter().copied().collect::<BTreeSet<_>>();
        let src = index.split_inclusive(|b| *b == b'\n').collect::<Vec<_>>();
        let records = self
            .raw
            .split_inclusive(|b| *b == b'\n')
            .collect::<Vec<_>>();
        let reverse = c.side == Side::Staged;
        let mut script = Vec::<(u8, &[u8])>::new();
        let mut offset = 0usize;
        for h in &self.hunks {
            let start = if reverse { h.new } else { h.old };
            let range = src.get(offset..start.saturating_sub(1))?;
            script.extend(range.iter().map(|s| (b' ', *s)));
            offset += range.len();
            records.get(h.lines.clone())?;
            for i in selected_order(&records, h.lines.start + 1..h.lines.end, &chosen) {
                let (sign, mut bytes) = records.get(i)?.split_first()?;
                if records
                    .get(i + 1)
                    .is_some_and(|s| s.starts_with(b"\\ No newline"))
                {
                    bytes = bytes.strip_suffix(b"\n")?;
                }
                let sign = match (sign, reverse) {
                    (b'+', true) => b'-',
                    (b'-', true) => b'+',
                    _ => *sign,
                };
                if sign != b'+' {
                    if *src.get(offset)? != bytes {
                        return None;
                    }
                    offset += 1;
                }
                match sign {
                    b' ' => script.push((sign, bytes)),
                    b'+' | b'-' if chosen.remove(&i) => script.push((sign, bytes)),
                    b'-' => script.push((b' ', bytes)),
                    b'+' => {}
                    _ => return None,
                }
            }
        }
        if !chosen.is_empty() {
            return None;
        }
        script.extend(src.get(offset..)?.iter().map(|s| (b' ', *s)));
        let mut desired = Vec::new();
        let mut count = 0usize;
        for &(sign, line) in &script {
            if sign != b'-' {
                if !desired.is_empty() && !desired.ends_with(b"\n") {
                    return None;
                }
                desired.extend_from_slice(line);
                count += 1;
            }
        }
        if desired == index {
            return None;
        }
        let a = quoted(b'a', c.path.bytes());
        let b = quoted(b'b', c.path.bytes());
        let mut forward = format!(
            "diff --git {a} {b}\n--- {a}\n+++ {b}\n@@ -{},{} +{},{} @@\n",
            usize::from(!src.is_empty()),
            src.len(),
            usize::from(count > 0),
            count
        )
        .into_bytes();
        // Full context pins every source line. Normalize each replacement to deletions then additions.
        let mut pos = 0;
        while pos < script.len() {
            let end = if script[pos].0 == b' ' {
                pos + 1
            } else {
                script[pos..]
                    .iter()
                    .position(|r| r.0 == b' ')
                    .map_or(script.len(), |n| pos + n)
            };
            for sign in *b" -+" {
                for &(_, line) in script[pos..end].iter().filter(|r| r.0 == sign) {
                    forward.push(sign);
                    forward.extend_from_slice(line);
                    if !line.ends_with(b"\n") {
                        forward.extend_from_slice(b"\n\\ No newline at end of file\n")
                    }
                }
            }
            pos = end;
        }
        Some(Selection { desired, forward })
    }
}
