//! Verify every entry, but keep only the rows requested by the user.
//! The opaque fingerprint includes raw byte paths, flags and NUL boundaries.
//! Retaining a second entire index during each comparison can exhaust memory.
use super::*;
use std::ops::Bound::{Included, Unbounded};

pub(super) struct Listing {
    pub(super) selected: Index,
    pub(super) others: blake3::Hash,
    pub(super) full: blake3::Hash,
    pub(super) width: Option<usize>,
}

#[derive(Default)]
struct Scan {
    pending: Vec<u8>,
    previous: Vec<u8>,
    width: Option<usize>,
    selected: Index,
    others: blake3::Hasher,
    full: blake3::Hasher,
}

impl Scan {
    fn feed(&mut self, bytes: &[u8], targets: &Targets) -> Result<()> {
        self.full.update(bytes);
        for part in bytes.split_inclusive(|b| *b == 0) {
            ensure!(
                self.pending.len() + part.len() <= MIB,
                "Index record is too large to verify."
            );
            self.pending.extend_from_slice(part);
            if part.last() != Some(&0) {
                continue;
            }
            let raw = &self.pending[..self.pending.len() - 1];
            let (header, name) = raw
                .split_once(|b| *b == b'\t')
                .context("Missing index path.")?;
            let mut fields = header.split(|b| *b == b' ');
            let tag = fields.next().context("Missing index flags.")?;
            let mode = fields.next().context("Missing index mode.")?;
            let oid = fields
                .next()
                .and_then(Oid::parse)
                .context("Invalid index ID.")?;
            ensure!(
                fields.next() == Some(b"0".as_slice()) && fields.next().is_none(),
                "Resolve conflicts before staging."
            );
            ensure!(
                matches!(tag, b"H" | b"h" | b"S" | b"s")
                    && mode.len() == 6
                    && mode.iter().all(|b| matches!(b, b'0'..=b'7'))
                    && *self.width.get_or_insert(oid.full().len()) == oid.full().len(),
                "Unsupported index record."
            );
            let mode = u32::from_str_radix(std::str::from_utf8(mode)?, 8)?;
            let path = RepoPath::new(name).context("Unsafe index path.")?;
            ensure!(
                self.previous.as_slice() < name,
                "Duplicate or unordered index entries."
            );
            self.previous.clear();
            self.previous.extend_from_slice(name);
            // Check both file/directory directions, even when porcelain
            // omits an assumed or sparse path. Use a '/' boundary so
            // 'file-other' cannot hide 'file/child' in sorted order.
            self.previous.push(b'/');
            let prefix = self.previous.as_slice();
            let child = targets
                .range::<[u8], _>((Included(prefix), Unbounded))
                .next()
                .is_some_and(|p| p.bytes().starts_with(prefix));
            self.previous.pop();
            let parent = name
                .iter()
                .enumerate()
                .any(|(i, &b)| b == b'/' && targets.contains(&name[..i]));
            ensure!(
                !child && !parent,
                "{}",
                arbor_domain::Features::DIRECTORY_CHANGE
            );
            if targets.contains(name) {
                ensure!(
                    tag == b"H",
                    "The selected index path has hidden changes. Inspect its flags in Git."
                );
                self.selected.insert(path, (mode, oid));
            } else {
                self.others.update(&self.pending);
            }
            self.pending.clear();
        }
        Ok(())
    }
    fn finish(self) -> Result<Listing> {
        ensure!(self.pending.is_empty(), "Incomplete index record.");
        Ok(Listing {
            selected: self.selected,
            others: self.others.finalize(),
            full: self.full.finalize(),
            width: self.width,
        })
    }
}

impl Transaction<'_> {
    pub(super) async fn index(&self, reader: &Runner, targets: &Targets) -> Result<Listing> {
        let mut scan = Box::<Scan>::default();
        reader
            .stream_listing(self.root(), &self.token, &mut |bytes| {
                scan.feed(bytes, targets)
            })
            .await?;
        scan.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selected(paths: &[&[u8]]) -> Targets {
        paths.iter().map(|p| RepoPath::new(p).unwrap()).collect()
    }
    fn record(tag: u8, width: usize, path: &[u8]) -> Vec<u8> {
        let mut row = format!("{} 100644 {} 0\t", tag as char, "a".repeat(width)).into_bytes();
        row.extend_from_slice(path);
        row.push(0);
        row
    }

    #[test]
    fn index_partitions_survive_every_input_split() {
        for width in [40, 64] {
            let target = b"b/in\tn\n\xff".as_slice();
            let paths = selected(&[target, b"z"]);
            let a = record(b'h', width, b"a");
            let b = record(b'H', width, target);
            let c = record(b'S', width, b"c");
            let raw = [a.as_slice(), &b, &c].concat();
            let others = blake3::hash(&[a, c].concat());
            for i in 0..=raw.len() {
                let mut scan = Scan::default();
                scan.feed(&raw[..i], &paths).unwrap();
                scan.feed(&raw[i..], &paths).unwrap();
                let found = scan.finish().unwrap();
                assert_eq!(found.others, others);
                assert_eq!(found.full, blake3::hash(&raw));
                assert_eq!(found.width, Some(width));
                assert_eq!(found.selected.len(), 1);
                assert_eq!(found.selected[target].0, 0o100644);
                assert_eq!(found.selected[target].1.full(), "a".repeat(width));
            }
        }
    }

    #[test]
    fn unrelated_flags_and_nonliteral_path_collisions_are_visible() {
        let paths = selected(&[b"foo-other", b"foo/child"]);
        let inspect = |targets: &Targets, name: &[u8], tag| -> Result<Listing> {
            let mut scan = Scan::default();
            scan.feed(&record(tag, 40, name), targets)?;
            scan.finish()
        };
        assert!(inspect(&paths, b"foo", b'h').is_err());
        assert!(inspect(&paths, b"foo/child/hidden", b'S').is_err());
        assert!(inspect(&paths, b"foo/child", b'h').is_err());
        assert!(inspect(&paths, b"foo/child", b'S').is_err());
        let ordinary = inspect(&paths, b"foo/children", b'H').unwrap();
        let flagged = inspect(&paths, b"foo/children", b'h').unwrap();
        assert_ne!(ordinary.others, flagged.others);
        assert!(ordinary.selected.is_empty());
    }

    #[test]
    fn reject_incomplete_or_ambiguous_entries_even_outside_targets() {
        let targets = selected(&[b"file"]);
        let a = record(b'H', 40, b"a");
        let b = record(b'H', 40, b"b");
        let mut conflict = a.clone();
        conflict[50] = b'2';
        for invalid in [
            a[..a.len() - 1].to_vec(),
            [a.clone(), a.clone()].concat(),
            [b, a.clone()].concat(),
            [a, record(b'H', 64, b"b")].concat(),
            record(b'H', 40, b"foo/../b"),
            record(b'?', 40, b"name"),
            conflict,
            vec![b'x'; MIB + 1],
        ] {
            let mut scan = Scan::default();
            assert!(
                scan.feed(&invalid, &targets)
                    .and_then(|_| scan.finish())
                    .is_err()
            );
        }
    }
}
