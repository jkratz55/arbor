use super::{Head, Oid};

/// A ref name is a live scope. A link to a specific commit is immutable.
/// Resolve against each snapshot, including snapshots loaded by Back/Forward.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    #[default]
    All,
    Current,
    Named(Vec<u8>),
    Pinned(Oid),
}
impl Scope {
    pub fn tips(&self, head: Option<&Head>, refs: &[Reference]) -> Vec<Oid> {
        let current = head.and_then(Head::oid);
        match self {
            Self::All => {
                let mut ids: Vec<_> = refs
                    .iter()
                    .map(|r| &r.tip)
                    .chain(current)
                    .cloned()
                    .collect();
                ids.sort_unstable_by(|a, b| a.full().cmp(b.full()));
                ids.dedup();
                ids
            }
            Self::Current => current.into_iter().cloned().collect(),
            Self::Named(name) => refs
                .iter()
                .find(|r| r.name == *name)
                .map(|r| r.tip.clone())
                .into_iter()
                .collect(),
            Self::Pinned(id) => vec![id.clone()],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    pub object: Oid,
    pub name: Vec<u8>,
    pub tip: Oid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitInfo {
    pub shallow: bool,
    pub parents: Vec<Oid>,
    pub id: Oid,
    pub author: String,
    pub authored: String,
    pub committer: String,
    pub committed: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    /// Length of Git's unambiguous %h when this history page was read.
    /// Always use id, never this abbreviation, to identify an object.
    pub abbreviation_len: usize,
    pub shallow: bool,
    pub id: Oid,
    pub parents: Vec<Oid>,
    pub author: String,
    pub time: i64,
    pub date: String,
    pub subject: String,
    pub authored: String,
    pub committed: String,
    pub encoding: String,
}
/// Use a consistent width across rows. Git already checks objects outside
/// this page. Compare the displayed set too, since separate reads may span
/// repository changes and pages may contain duplicate tips.
pub fn graph_digits(commits: &[Commit]) -> usize {
    let mut ids = commits.iter().map(|c| c.id.full()).collect::<Vec<_>>();
    ids.sort_unstable();
    ids.dedup();
    let requested = commits
        .iter()
        .map(|c| c.abbreviation_len)
        .max()
        .unwrap_or(9);
    ids.windows(2)
        .map(|pair| {
            1 + pair[0]
                .bytes()
                .zip(pair[1].bytes())
                .take_while(|(a, b)| a == b)
                .count()
        })
        .max()
        .unwrap_or(9)
        .max(requested)
        .clamp(9, 64)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lanes(pub Vec<Oid>);
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub column: usize,
    /// For each column before the row, its new location if it continues downward.
    pub continuations: Vec<Option<usize>>,
    pub parents: Vec<usize>,
}
impl Lanes {
    pub fn advance(&mut self, id: &Oid, parents: &[Oid]) -> Node {
        let before = self.0.len();
        let column = self.0.iter().position(|o| o == id).unwrap_or(before);
        if column < before {
            self.0.remove(column);
        }
        let mut insert = column;
        for parent in parents {
            if !self.0.contains(parent) {
                self.0.insert(insert, parent.clone());
                insert += 1
            }
        }
        // Existing lanes retain their order. Only lanes to the right of the
        // removed commit shift, once for removal and once per inserted parent.
        let continuations = (0..before)
            .map(|i| match i.cmp(&column) {
                std::cmp::Ordering::Less => Some(i),
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some(i - 1 + (insert - column)),
            })
            .collect();
        let locate = |id: &Oid| self.0.iter().position(|o| o == id);
        Node {
            column,
            continuations,
            parents: parents.iter().filter_map(locate).collect(),
        }
    }
}
/// A page cursor counts visited records, including records rejected by the search.
#[derive(Debug)]
pub struct Page {
    pub shallow: Option<[u8; 32]>,
    pub commits: Vec<Commit>,
    pub next: usize,
    pub finished: bool,
}
#[derive(Debug)]
enum Term {
    Text(String),
    Author(String),
    Id(String),
}

#[derive(Debug, Default)]
pub struct Search {
    pub path: Option<crate::RepoPath>,
    terms: Vec<Term>,
    since: Option<String>,
    until: Option<String>,
}

// The UI and Git's %cs both use an ISO calendar day in the committer's zone.
// Validate calendar dates before comparing their canonical representations.
fn valid_day(day: &str) -> bool {
    let bytes = day.as_bytes();
    if bytes.len() != 10
        || !bytes.iter().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
    {
        return false;
    }
    let year = day[..4].parse::<u32>().unwrap();
    let month = day[5..7].parse::<u32>().unwrap();
    let date = day[8..].parse::<u32>().unwrap();
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let max = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    year > 0 && date > 0 && date <= max
}

impl Search {
    pub fn parse(query: &str) -> Result<Self, &'static str> {
        let mut search = Self::default();
        let mut word = String::new();
        let mut quoted = false;
        let mut literal = false;
        let mut iter = query.chars().chain(std::iter::once(' ')).peekable();
        while let Some(ch) = iter.next() {
            if ch == '\\' && iter.peek() == Some(&'"') {
                word.push(iter.next().unwrap());
                continue;
            }
            if ch == '"' {
                literal |= word.is_empty();
                quoted = !quoted;
                continue;
            }
            if quoted || !ch.is_whitespace() {
                word.push(ch);
                continue;
            }
            let field = if literal { None } else { word.split_once(':') };
            match field {
                Some(("path", path)) => {
                    if search.path.is_some() {
                        return Err("Use one path per search.");
                    }
                    search.path = Some(
                        crate::RepoPath::new(path.as_bytes())
                            .ok_or("Use a path relative to the repository root.")?,
                    );
                }
                Some(("author", author)) => {
                    if author.trim().is_empty() {
                        return Err("Enter an author name or email address.");
                    }
                    search.terms.push(Term::Author(author.to_lowercase()));
                }
                Some(("id", id)) => {
                    if id.is_empty()
                        || id.len() > 64
                        || !id.as_bytes().iter().all(u8::is_ascii_hexdigit)
                    {
                        return Err("Enter a hexadecimal commit ID or prefix.");
                    }
                    search.terms.push(Term::Id(id.to_ascii_lowercase()));
                }
                Some((name @ ("since" | "until"), day)) => {
                    if !valid_day(day) {
                        return Err("Use a valid date in YYYY-MM-DD format.");
                    }
                    if name == "since" && search.since.as_deref().is_none_or(|old| old < day) {
                        search.since = Some(day.into());
                    }
                    if name == "until" && search.until.as_deref().is_none_or(|old| old > day) {
                        search.until = Some(day.into());
                    }
                }
                _ if !word.is_empty() => search.terms.push(Term::Text(word.to_lowercase())),
                _ => {}
            }
            word.clear();
            literal = false;
        }
        if quoted {
            return Err("Close the quoted search term.");
        }
        if let (Some(a), Some(b)) = (&search.since, &search.until)
            && a > b
        {
            return Err("The start date must be on or before the end date.");
        }
        Ok(search)
    }
    pub fn needs_body(&self) -> bool {
        self.terms.iter().any(|t| matches!(t, Term::Text(_)))
    }
    /// Body and email are transient. The graph retains only the summary.
    pub fn matches(&self, c: &Commit, email: &str, labels: &str, body: &str) -> bool {
        if self.since.as_ref().is_some_and(|d| c.date < *d)
            || self.until.as_ref().is_some_and(|d| c.date > *d)
        {
            return false;
        }
        let mut identity = None;
        let mut message = None;
        self.terms.iter().all(|term| match term {
            Term::Id(id) => c.id.full().starts_with(id),
            Term::Author(name) => identity
                .get_or_insert_with(|| format!("{} <{}>", c.author, email).to_lowercase())
                .contains(name),
            Term::Text(text) => {
                c.subject.to_lowercase().contains(text)
                    || c.author.to_lowercase().contains(text)
                    || labels.to_lowercase().contains(text)
                    || c.date.contains(text)
                    || c.id.full().starts_with(text)
                    || message
                        .get_or_insert_with(|| body.to_lowercase())
                        .contains(text)
            }
        })
    }
}

pub const TRACE_PAGE: usize = 200;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trace {
    pub id: Oid,
    pub path: super::RepoPath,
    pub blame: bool,
    pub offset: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attribution {
    pub id: Oid,
    pub author: String,
    /// Absent when Git cannot read the author date.
    pub time: Option<i64>,
    pub text: String,
    pub original_line: Option<usize>,
    pub boundary: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TracePage {
    pub request: Trace,
    pub rows: Vec<Attribution>,
    pub more: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scope_follows_exact_names_but_commit_links_stay_pinned() {
        let a = Oid::parse(&b"ab".repeat(20)).unwrap();
        let b = Oid::parse(&b"cd".repeat(20)).unwrap();
        let tag = Oid::parse(&b"ef".repeat(20)).unwrap();
        let mut refs = vec![
            Reference {
                object: a.clone(),
                name: b"refs/heads/topic".to_vec(),
                tip: a.clone(),
            },
            Reference {
                object: tag,
                name: b"refs/tags/topic".to_vec(),
                tip: a.clone(),
            },
            Reference {
                object: a.clone(),
                name: b"refs/heads/topic\xff".to_vec(),
                tip: a.clone(),
            },
        ];
        let branch = Scope::Named(refs[0].name.clone());
        let label = Scope::Named(refs[1].name.clone());
        let pin = Scope::Pinned(a.clone());
        let head = Head::Detached(b.clone());
        assert_eq!(Scope::All.tips(None, &refs), std::slice::from_ref(&a));
        assert_eq!(Scope::All.tips(Some(&head), &refs), [a.clone(), b.clone()]);
        assert_eq!(branch.tips(None, &refs), std::slice::from_ref(&a));
        refs[0].tip = b.clone();
        assert_eq!(branch.tips(None, &refs), std::slice::from_ref(&b));
        assert_eq!(label.tips(None, &refs), std::slice::from_ref(&a));
        refs.remove(0);
        assert!(branch.tips(Some(&head), &refs).is_empty());
        assert_eq!(Scope::Current.tips(Some(&head), &refs), [b]);
        assert!(
            Scope::Current
                .tips(Some(&Head::Unborn(b"main".to_vec())), &refs)
                .is_empty()
        );
        assert_eq!(pin.tips(Some(&head), &[]), [a]);
    }
    #[test]
    fn search_rejects_invalid_dates_and_preserves_literal_fields_and_paths() {
        for query in [
            "since:1900-02-29",
            "until:2023-02-29",
            "until:2025-04-31",
            "since:2025-01-01 until:2024-12-31",
            "until:2025-07-00",
            "since:2022-0é-1",
            "since:",
            "author:",
            "id:xyz",
            "path:a path:b",
            r#"author:"Jamie"#,
        ] {
            assert!(Search::parse(query).is_err(), "{query}");
        }
        let search = Search::parse(
            r#"author:"Jamie Lee" since:2000-02-29 until:2024-02-29 id:AB path:"Notes [1].md""#,
        )
        .unwrap();
        assert_eq!(search.path.as_ref().unwrap().bytes(), b"Notes [1].md");
        assert!(!search.needs_body());
        let item = Commit {
            abbreviation_len: 9,
            id: Oid::parse(&b"ab".repeat(20)).unwrap(),
            parents: vec![],
            shallow: false,
            author: "Jamie Lee".into(),
            time: 0,
            date: "2024-02-29".into(),
            subject: "Sample".into(),
            authored: String::new(),
            committed: String::new(),
            encoding: "UTF-8".into(),
        };
        assert!(search.matches(&item, "", "", ""));
        let quoted = Search::parse(r#""id:xyz" "quotes \"here\"""#).unwrap();
        assert!(quoted.needs_body());
        assert!(quoted.matches(&item, "", "", "id:xyz QUOTES \"here\""));
        assert!(!quoted.matches(&item, "", "", "id:xyz"));
    }

    #[test]
    fn wide_graph_preserves_each_parent_and_continuing_edge() {
        let id = |i| Oid::parse(format!("{i:040x}").as_bytes()).unwrap();
        let mut lanes = Lanes::default();
        let tips = (1..=24).map(id).collect::<Vec<_>>();
        lanes.advance(&id(99), &tips);
        for idx in (0..24).step_by(2) {
            let before = lanes.0.clone();
            let parents = [tips[idx + 1].clone(), id(100 + idx), id(199)];
            let next = lanes.advance(&tips[idx], &parents);
            assert_eq!(before[next.column], tips[idx]);
            for (i, column) in next.continuations.iter().enumerate() {
                if i == next.column {
                    assert!(column.is_none())
                } else {
                    assert_eq!(lanes.0[column.unwrap()], before[i]);
                }
            }
            assert_eq!(
                next.parents
                    .iter()
                    .map(|i| lanes.0[*i].clone())
                    .collect::<Vec<_>>(),
                parents
            );
        }
    }
    #[test]
    fn page_boundary_retains_shared_parents() {
        let [a, b, c, d, e] =
            [1, 2, 3, 4, 5].map(|n| Oid::parse(format!("{n:040x}").as_bytes()).unwrap());
        let mut lanes = Lanes::default();
        assert_eq!(
            lanes
                .advance(&a, &[b.clone(), c.clone(), d.clone()])
                .parents,
            [0, 1, 2]
        );
        lanes.advance(&b, std::slice::from_ref(&e));
        let mut next = lanes.clone();
        let node = next.advance(&c, std::slice::from_ref(&e));
        assert_eq!(node.parents, [0]);
        assert_eq!(node.continuations, [Some(0), None, Some(1)]);
        next.advance(&d, std::slice::from_ref(&e));
        assert_eq!(next.0, std::slice::from_ref(&e));
        next.advance(&e, &[]);
        assert!(next.0.is_empty());
    }
}
