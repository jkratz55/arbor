use crate::{Change, Oid, Operation};

#[derive(Debug, PartialEq, Eq)]
pub struct Conflict {
    pub change: Change,
    pub stages: [Oid; 3],
    pub sources: [String; 3],
    pub disk: String,
    pub stamp: [u8; 32],
    pub proposal: Proposal,
    pub marker_size: usize,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Proposal {
    pub regions: Vec<Region>,
    pub suffix: String,
    /// Neither side ends in a newline, but Git needed one before its last
    /// marker. Drop it again from the finished text.
    pub trim_end: bool,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Region {
    pub prefix: String,
    pub left: String,
    pub base: String,
    pub right: String,
}
pub fn labels(op: Operation) -> (&'static str, &'static str) {
    match op {
        Operation::Merge => ("Current branch", "Incoming branch"),
        Operation::Rebase => ("New base and replayed commits", "Commit being replayed"),
        Operation::CherryPick => ("Current branch", "Picked change"),
        Operation::Revert => ("Current branch", "Inverse change"),
        _ => ("Index stage 2", "Index stage 3"),
    }
}
impl Proposal {
    /// One more than any run the inputs contain, so no line of a file can be
    /// mistaken for a marker.
    pub fn marker_size(sources: &[String]) -> usize {
        let mut longest = 0;
        for text in sources {
            let (mut last, mut run) = (0, 0);
            for b in text.bytes() {
                run = if b == last { run + 1 } else { 1 };
                last = b;
                if b"<|=>".contains(&b) {
                    longest = longest.max(run);
                }
            }
        }
        (longest + 1).max(15)
    }
    pub fn parse(text: &str, count: usize, size: usize) -> Option<Self> {
        let marker = |c: &str, label: &str| format!("{}{label}\n", c.repeat(size));
        let start = marker("<", " Arbor-left");
        let middle = marker("|", " Arbor-base");
        let split = marker("=", "");
        let end = marker(">", " Arbor-right");
        let runs = ["<", "|", "=", ">"].map(|c| c.repeat(size));
        let clean = |text: &str| !runs.iter().any(|run| text.contains(run));
        let mut regions = Vec::new();
        let mut remaining = text;
        for _ in 0..count {
            let (prefix, rest) = remaining.split_once(&start)?;
            let (left, rest) = rest.split_once(&middle)?;
            let (base, rest) = rest.split_once(&split)?;
            let (right, rest) = rest.split_once(&end)?;
            if ![prefix, left, base, right].into_iter().all(clean) {
                return None;
            }
            regions.push(Region {
                prefix: prefix.into(),
                left: left.into(),
                base: base.into(),
                right: right.into(),
            });
            remaining = rest;
        }
        if !clean(remaining) {
            return None;
        }
        Some(Self {
            regions,
            suffix: remaining.into(),
            trim_end: false,
        })
    }
    pub fn render(&self, choices: &[String]) -> Option<String> {
        if choices.len() != self.regions.len() {
            return None;
        }
        let mut result = String::new();
        for (part, choice) in self.regions.iter().zip(choices) {
            result.push_str(&part.prefix);
            result.push_str(choice)
        }
        result.push_str(&self.suffix);
        if self.trim_end && result.ends_with('\n') {
            result.pop();
        }
        Some(result)
    }
}

/// A choice is only a proposal until its current bytes have been accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Left,
    Right,
    Both,
    Reverse,
    Base,
}
impl Region {
    pub fn materialize(&self, choice: Choice) -> String {
        match choice {
            Choice::Left => self.left.clone(),
            Choice::Right => self.right.clone(),
            Choice::Base => self.base.clone(),
            Choice::Both => format!("{}{}", self.left, self.right),
            Choice::Reverse => format!("{}{}", self.right, self.left),
        }
    }
}

/// Keep independent edits from Git's merge even while navigating out of order.
#[derive(Debug)]
pub struct Decisions {
    texts: Vec<String>,
    accepted: Vec<bool>,
    current: usize,
}
impl Decisions {
    pub fn new(proposal: &Proposal) -> Self {
        Self {
            texts: proposal.regions.iter().map(|r| r.left.clone()).collect(),
            accepted: vec![false; proposal.regions.len()],
            current: 0,
        }
    }
    pub fn position(&self) -> usize {
        self.current
    }
    pub fn remaining(&self) -> usize {
        self.accepted.iter().filter(|v| !**v).count()
    }
    pub fn text(&self) -> Option<&str> {
        self.texts.get(self.current).map(String::as_str)
    }
    pub fn accepted(&self) -> bool {
        self.accepted.get(self.current).copied().unwrap_or(false)
    }
    pub fn change(&mut self, text: String) {
        if let Some(old) = self.texts.get_mut(self.current)
            && *old != text
        {
            *old = text;
            self.accepted[self.current] = false;
        }
    }
    pub fn move_by(&mut self, delta: isize) {
        if !self.texts.is_empty() {
            self.current =
                (self.current as isize + delta).rem_euclid(self.texts.len() as isize) as usize;
        }
    }
    pub fn accept(&mut self) {
        if let Some(choice) = self.accepted.get_mut(self.current) {
            *choice = true;
        }
        if self.remaining() > 0 {
            while self.accepted() {
                self.move_by(1)
            }
        }
    }
    pub fn draft(&self, p: &Proposal) -> Option<String> {
        p.render(&self.texts)
    }
    pub fn finish(&self, p: &Proposal) -> Option<String> {
        if self.remaining() != 0 {
            return None;
        }
        self.draft(p)
    }
}

/// A window on the merged result. Only the middle is a pending decision.
/// The context never crosses the next conflict or includes marker text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionContext {
    pub first_line: usize,
    pub before: String,
    pub after: String,
}
impl RegionContext {
    /// Revalidate both immutable slices even when an editor bypasses its
    /// normal keystroke callbacks (undo, services, accessibility or paste).
    pub fn extract<'a>(&self, displayed: &'a str) -> Option<&'a str> {
        displayed
            .strip_prefix(&self.before)?
            .strip_suffix(&self.after)
    }
    pub fn display(&self, value: &str) -> String {
        format!("{}{value}{}", self.before, self.after)
    }
}

fn breaks(s: &str) -> usize {
    s.bytes().filter(|b| *b == b'\n').count()
}

impl Decisions {
    pub fn context(&self, p: &Proposal) -> Option<RegionContext> {
        const LINES: usize = 4;
        const LIMIT: usize = 16 * 1024;
        if self.texts.len() != p.regions.len() {
            return None;
        }
        let preceding = &p.regions.get(self.current)?.prefix;
        let following = p
            .regions
            .get(self.current + 1)
            .map_or(&p.suffix, |r| &r.prefix);
        let mut start = preceding.len();
        for line in preceding.split_inclusive('\n').rev().take(LINES) {
            if preceding.len() - start + line.len() > LIMIT {
                break;
            }
            start -= line.len();
        }
        let mut end = 0;
        for line in following.split_inclusive('\n').take(LINES) {
            if end + line.len() > LIMIT {
                break;
            }
            end += line.len();
        }
        let earlier = p
            .regions
            .iter()
            .zip(&self.texts)
            .take(self.current)
            .map(|(part, text)| breaks(&part.prefix) + breaks(text))
            .sum::<usize>();
        Some(RegionContext {
            first_line: 1 + earlier + breaks(&preceding[..start]),
            before: preceding[start..].into(),
            after: following[..end].into(),
        })
    }
}

/// The working file can be absent independently of any of the three Git stages.
/// A present zero-length blob always has a mode and is never a deletion.
#[derive(Debug, PartialEq, Eq)]
pub struct WholeConflict {
    pub change: Change,
    pub stages: [Option<(Oid, Vec<u8>)>; 3],
    pub disk: Option<(u32, Vec<u8>)>,
    pub stamp: [u8; 32],
    pub external_only: bool,
    /// From the conflict-marker-size attribute.
    pub marker_size: usize,
}

/// Look at bytes, since a file in a legacy encoding can keep Git's markers.
pub fn has_markers(text: &[u8], size: usize) -> bool {
    text.split(|b| *b == b'\n').any(|line| {
        line.first().is_some_and(|first| {
            b"<|=>".contains(first) && line.len() >= size && line[..size].iter().all(|b| b == first)
        })
    })
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version<'a> {
    /// Full regular file mode including POSIX permissions.
    pub mode: u32,
    pub bytes: &'a [u8],
}
impl Version<'_> {
    pub fn disk_mode(original: Option<u32>, git_mode: u32) -> u32 {
        // Preserve existing access. When restoring a missing file, grant only
        // the owner access. Git tracks just the owner's execute bit.
        let mut mode = original.unwrap_or(0o100600);
        if git_mode == 0o100755 && mode & 0o100 == 0 {
            mode |= 0o100 | ((mode & 0o044) >> 2);
        } else if git_mode == 0o100644 && mode & 0o100 != 0 {
            mode &= !0o111;
        }
        mode
    }
    pub fn git_mode(self) -> u32 {
        if self.mode & 0o100 != 0 {
            0o100755
        } else {
            0o100644
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WholeChoice {
    Left,
    Right,
    WorkingFile,
    KeepDeletion,
}
impl WholeConflict {
    pub fn working(&self) -> Option<Version<'_>> {
        self.disk
            .as_ref()
            .map(|(mode, bytes)| Version { mode: *mode, bytes })
    }
    pub fn version(&self, choice: WholeChoice) -> Option<Version<'_>> {
        let i = match choice {
            WholeChoice::Left => 1,
            WholeChoice::Right => 2,
            WholeChoice::WorkingFile => return self.working(),
            WholeChoice::KeepDeletion => return None,
        };
        let (_, data) = self.stages[i].as_ref()?;
        let crate::Modes::Conflict(modes) = self.change.modes else {
            unreachable!("verified conflict modes")
        };
        let mode = Version::disk_mode(self.working().map(|v| v.mode), modes[i]);
        Some(Version { mode, bytes: data })
    }
    pub fn contents(&self, choice: WholeChoice) -> Option<&[u8]> {
        self.version(choice).map(|v| v.bytes)
    }
}

#[cfg(test)]
mod decisions_tests {
    use super::*;
    #[test]
    fn markers_adapt_to_file_contents_and_are_found_in_any_encoding() {
        let banner = format!("{}\nArbor-left\n", "=".repeat(40));
        let size = Proposal::marker_size(&[banner.clone(), "<<<".into()]);
        assert_eq!(size, 41);
        assert_eq!(Proposal::marker_size(&["a = b\n".into()]), 15);
        let m = |c: &str| c.repeat(size);
        let text = format!(
            "{banner}{} Arbor-left\na\n{} Arbor-base\nb\n{}\nc\n{} Arbor-right\n",
            m("<"),
            m("|"),
            m("="),
            m(">")
        );
        let mut p = Proposal::parse(&text, 1, size).unwrap();
        assert_eq!(p.regions[0].prefix, banner);
        assert_eq!(p.render(&["a\n".into()]).unwrap(), format!("{banner}a\n"));
        p.trim_end = true;
        assert_eq!(p.render(&["a\n".into()]).unwrap(), format!("{banner}a"));
        assert!(has_markers(b"caf\xe9\n<<<<<<< HEAD\n", 7));
        assert!(has_markers(b"=======\r\n", 7) && !has_markers(b"======\n x =======", 7));
        assert!(has_markers(b"<<< HEAD\n", 3) && !has_markers(b"<<<<<<< HEAD\n", 9));
    }

    #[test]
    fn context_preserves_independent_lines_and_tracks_edited_line_numbers() {
        let part = |before: &str| Region {
            prefix: before.into(),
            left: "a\n".into(),
            base: "".into(),
            right: "b\n".into(),
        };
        let proposal = Proposal {
            regions: vec![
                part("₿\n🦀\n二\nold\nnew\n"),
                part("bridge\none\ntwo\nthree\nfour\n"),
            ],
            suffix: "tail\nlast".into(),
            trim_end: false,
        };
        let mut d = Decisions::new(&proposal);
        let c = d.context(&proposal).unwrap();
        assert_eq!(c.first_line, 2);
        assert_eq!(c.before, "🦀\n二\nold\nnew\n");
        assert_eq!(c.after, "bridge\none\ntwo\nthree\n");
        for value in ["", "a\nbridge\n", "manual🦀", "multi\nline\n\n"] {
            assert_eq!(c.extract(&c.display(value)), Some(value));
        }
        assert!(
            c.extract(&c.display("choice\n").replace("old", "replaced"))
                .is_none()
        );
        assert!(
            c.extract(&c.display("choice\n").replace("bridge", ""))
                .is_none()
        );
        d.change("first\nrevised\n".into());
        d.accept();
        let c = d.context(&proposal).unwrap();
        assert_eq!(c.first_line, 9);
        assert_eq!(c.before, "one\ntwo\nthree\nfour\n");
        assert_eq!(c.after, "tail\nlast");
        d.change(String::new());
        d.accept();
        assert_eq!(
            d.finish(&proposal).unwrap(),
            "₿\n🦀\n二\nold\nnew\nfirst\nrevised\nbridge\none\ntwo\nthree\nfour\ntail\nlast"
        );
    }

    #[test]
    fn context_skips_huge_lines_without_splitting_unicode_or_losing_bytes() {
        let big = "🦀".repeat(6000);
        let proposal = Proposal {
            regions: vec![Region {
                prefix: format!("{big}\nshort\n"),
                left: "".into(),
                right: "new\n".into(),
                base: "x\n".into(),
            }],
            suffix: format!("last\n{big}"),
            trim_end: false,
        };
        let mut d = Decisions::new(&proposal);
        let c = d.context(&proposal).unwrap();
        assert_eq!(c.first_line, 2);
        assert_eq!(c.display(""), "short\nlast\n");
        assert_eq!(c.extract("short\nlast\n"), Some(""));
        d.accept();
        assert_eq!(
            d.finish(&proposal).unwrap(),
            format!("{big}\nshort\nlast\n{big}")
        );
    }

    #[test]
    fn independent_decisions_require_reapproval_after_edits() {
        let part = |n| Region {
            prefix: format!("common {n}\n"),
            base: "base\n".into(),
            left: "left\n".into(),
            right: "right\n".into(),
        };
        let p = Proposal {
            regions: vec![part(1), part(2), part(3)],
            suffix: "end\n".into(),
            trim_end: false,
        };
        let mut d = Decisions::new(&p);
        assert!(d.finish(&p).is_none());
        d.change("manual\n".into());
        d.move_by(-1);
        assert_eq!(d.position(), 2);
        d.change(p.regions[2].materialize(Choice::Reverse));
        d.accept();
        assert_eq!(d.text(), Some("manual\n"));
        d.accept();
        d.change(p.regions[1].materialize(Choice::Both));
        d.accept();
        assert_eq!(
            d.finish(&p).unwrap(),
            "common 1\nmanual\ncommon 2\nleft\nright\ncommon 3\nright\nleft\nend\n"
        );
        d.move_by(-1);
        d.change("revised\n".into());
        assert_eq!(d.remaining(), 1);
        assert!(d.finish(&p).is_none());
        d.accept();
        assert!(d.finish(&p).unwrap().contains("revised\n"));
    }
}
