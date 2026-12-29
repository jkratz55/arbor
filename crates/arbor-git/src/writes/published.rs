//! What this copy knows about commits that others may already have. Amend and
//! Rebase refuse if a known remote branch or tag contains them. Anything less
//! certain becomes part of the warning.
use super::*;
use arbor_app::operations::{Doubt, RemoteEvidence};
use arbor_domain::display_bytes;

const HEADS: &str = "refs/heads/";

/// A name with at most one `*`, as the parts around it.
#[derive(Debug, PartialEq, Eq)]
struct Pattern(String, Option<String>);
impl Pattern {
    fn new(text: &str) -> Self {
        match text.split_once('*') {
            Some((before, after)) => Self(before.to_owned(), Some(after.to_owned())),
            None => Self(text.to_owned(), None),
        }
    }
    /// What `*` stands for in this name.
    fn part<'a>(&self, name: &'a str) -> Option<&'a str> {
        match &self.1 {
            Some(after) => name
                .strip_prefix(self.0.as_str())?
                .strip_suffix(after.as_str()),
            None => (self.0 == name).then_some(""),
        }
    }
    fn fill(&self, part: &str) -> String {
        match &self.1 {
            Some(after) => format!("{}{part}{after}", self.0),
            None => self.0.clone(),
        }
    }
}

/// Where one `remote.<name>.fetch` setting stores refs.
#[derive(Debug)]
struct Mapping {
    remote: String,
    source: Pattern,
    stored: Option<Pattern>,
    /// Leaves refs out instead.
    excludes: bool,
}

impl Mapping {
    fn read(remote: &str, value: &str) -> Self {
        let excludes = value.starts_with('^');
        let value = value.trim_start_matches(['+', '^']);
        let (source, stored) = value.split_once(':').unwrap_or((value, ""));
        let stored = if stored.is_empty() || excludes {
            None
        } else if stored.starts_with("refs/") {
            Some(Pattern::new(stored))
        } else if stored.contains('*') {
            // Git drops results without the full name of a folder.
            None
        } else if ["heads/", "tags/", "remotes/"]
            .iter()
            .any(|p| stored.starts_with(p))
        {
            // It completes one short name.
            Some(Pattern::new(&format!("refs/{stored}")))
        } else {
            Some(Pattern::new(&format!("{HEADS}{stored}")))
        };
        Self {
            remote: remote.to_owned(),
            source: Pattern::new(source),
            stored,
            excludes,
        }
    }
    fn covers(&self, name: &str) -> bool {
        self.stored.as_ref().is_some_and(|p| p.part(name).is_some())
    }
    /// The place to search. A mapping of everything proves nothing, since
    /// Arbor's own refs and other local ones are there too.
    fn place(&self) -> Option<&str> {
        let Pattern(before, after) = self.stored.as_ref()?;
        let place = match after {
            Some(after) if before == "refs/" && after.is_empty() => return None,
            Some(_) => &before[..=before.rfind('/')?],
            None => before,
        };
        (!place.starts_with(HEADS)).then_some(place)
    }
    /// Local branches prove nothing either. The one to rewrite is among them.
    fn shows(&self, name: &str) -> bool {
        self.place().is_some() && !name.starts_with(HEADS) && self.covers(name)
    }
    fn all_branches(&self) -> bool {
        let Pattern(before, after) = &self.source;
        after.as_deref() == Some("") && HEADS.starts_with(before) && self.place().is_some()
    }
    /// Where this remote's branch is stored, if fetched branches show there.
    fn target(&self, branch: &str) -> Option<String> {
        let part = self.source.part(branch)?;
        let name = self.stored.as_ref()?.fill(part);
        self.shows(&name).then_some(name)
    }
}

/// One line of FETCH_HEAD.
struct Fetched<'a> {
    id: Oid,
    branch: Option<&'a [u8]>,
    from: &'a [u8],
}
fn fetched_rows(list: &[u8]) -> Vec<Fetched<'_>> {
    list.split(|b| *b == b'\n')
        .filter_map(|row| {
            let mut fields = row.splitn(3, |b| *b == b'\t');
            let id = Oid::parse(fields.next()?)?;
            let what = fields.nth(1)?;
            // The default branch is listed by its address alone.
            let (name, from) = match what.windows(5).position(|w| w == b"' of ") {
                Some(end) => (&what[..end], &what[end + 5..]),
                None => (&b""[..], what),
            };
            Some(Fetched {
                id,
                branch: name.strip_prefix(b"branch '"),
                from,
            })
        })
        .collect()
}

/// Git leaves out the user name and these endings when it lists an address.
fn address<'a>(url: &'a [u8]) -> &'a [u8] {
    let start = url
        .windows(3)
        .position(|w| w == b"://")
        .map_or(0, |at| at + 3);
    let host = url[start..]
        .iter()
        .position(|b| *b == b'/')
        .map_or(url.len(), |at| start + at);
    let from = url[start..host]
        .iter()
        .rposition(|b| *b == b'@')
        .map_or(start, |at| start + at + 1);
    let bare = |mut rest: &'a [u8]| {
        while let Some(shorter) = rest.strip_suffix(b"/") {
            rest = shorter;
        }
        rest
    };
    let rest = bare(&url[from..]);
    bare(rest.strip_suffix(b".git").unwrap_or(rest))
}
/// Fetching from this repository, or from one of its worktrees, shows nothing.
fn is_own(s: &Snapshot, from: &[u8]) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let from = from.strip_prefix(b"file://").unwrap_or(from);
    if from == b"." {
        return true;
    }
    let common = &s.repo.common.canonical;
    let base = s
        .repo
        .root
        .canonical
        .join(std::ffi::OsStr::from_bytes(from));
    // Git shortens the address of a repository in `work/.git` or `work.git`.
    let mut bare = base.as_os_str().to_owned();
    bare.push(".git");
    [base.clone(), base.join(".git"), bare.into()]
        .iter()
        .any(|path| {
            if path.canonicalize().is_ok_and(|p| p == *common) {
                return true;
            }
            // A linked worktree has a small file that names its folder.
            std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() < 8192)
                && std::fs::read(path).is_ok_and(|text| {
                    text.strip_prefix(b"gitdir: ").is_some_and(|dir| {
                        Path::new(std::ffi::OsStr::from_bytes(dir.trim_ascii_end()))
                            .canonicalize()
                            .is_ok_and(|dir| dir.starts_with(common))
                    })
                })
        })
}

/// The IDs before and after each entry of the reflogs in this folder.
fn read_positions(top: &Path, token: &Cancellation) -> Result<Vec<(String, Oid)>> {
    const MOST: u64 = 256 * MIB as u64;
    let mut total = 0;
    let mut found = Vec::new();
    let mut folders = vec![top.to_owned()];
    while let Some(folder) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            entries => entries?,
        };
        for entry in entries {
            ensure!(!token.canceled(), "Canceled reading reflogs.");
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                folders.push(entry.path());
                continue;
            }
            if !kind.is_file() {
                // Git follows a link to a folder, but not one to a file.
                ensure!(!entry.path().is_dir(), "A reflog folder is a link.");
                continue;
            }
            total += entry.metadata()?.len();
            ensure!(total <= MOST, "The reflogs are too large.");
            let path = entry.path();
            let name = path.strip_prefix(top)?.to_string_lossy().into_owned();
            for row in std::fs::read(&path)?.split(|b| *b == b'\n') {
                for id in row.splitn(3, |b| *b == b' ').take(2) {
                    // The entry that creates a ref has zeros for the old ID.
                    if let Some(id) = Oid::parse(id).filter(|_| id.iter().any(|b| *b != b'0')) {
                        found.push((name.clone(), id));
                    }
                }
            }
        }
    }
    Ok(found)
}

/// A remote as Git knows it.
struct Known {
    name: String,
    address: Vec<u8>,
}

impl Runner {
    /// All values of a setting, with invalid text replaced.
    async fn values(&self, root: &Path, key: &str, token: &Cancellation) -> Result<Vec<String>> {
        let args = ["config", "-z", "--get-all", key];
        let found = self.run(root, &args, &[], token, MIB, true).await?;
        if found.code == Some(1) {
            return Ok(Vec::new());
        }
        Ok(found
            .success()?
            .split(|b| *b == 0)
            .filter(|v| !v.is_empty())
            .map(|v| String::from_utf8_lossy(v).into_owned())
            .collect())
    }
    async fn fetch_mappings(&self, root: &Path, token: &Cancellation) -> Result<Vec<Mapping>> {
        let args = ["config", "-z", "--get-regexp", r"^remote\..*\.fetch$"];
        let found = self.run(root, &args, &[], token, MIB, true).await?;
        if found.code == Some(1) {
            return Ok(Vec::new());
        }
        let found = found.success()?;
        Ok(found
            .split(|b| *b == 0)
            .filter_map(|entry| {
                let entry = String::from_utf8_lossy(entry);
                let (key, value) = entry.split_once('\n')?;
                let remote = key.strip_prefix("remote.")?.strip_suffix(".fetch")?;
                Some(Mapping::read(remote, value))
            })
            .collect())
    }
    /// True if any of these commits, or tags of commits, has `id` in its
    /// history. Objects that Git has removed since are left out.
    async fn within(
        &self,
        root: &Path,
        id: &Oid,
        tips: impl Iterator<Item = &Oid>,
        token: &Cancellation,
    ) -> Result<bool> {
        let tips = tips
            .map(Oid::full)
            .collect::<std::collections::BTreeSet<_>>();
        if tips.is_empty() {
            return Ok(false);
        }
        let mut input = String::new();
        for tip in tips {
            input.push_str(&format!("{tip}^{{commit}}\n"));
        }
        let args = ["cat-file", "--batch-check=%(objectname) %(objecttype)"];
        let found = self
            .run(root, &args, input.as_bytes(), token, 256 * MIB, true)
            .await?
            .success()?;
        let commits = found
            .split(|b| *b == b'\n')
            .filter_map(|row| std::str::from_utf8(row.strip_suffix(b" commit")?).ok())
            .collect::<std::collections::BTreeSet<_>>();
        let commits = commits.into_iter().collect::<Vec<_>>();
        // Git compares the commit with all others at once, as if they were
        // merged. This stays exact when a computer's clock was wrong.
        // Half of what macOS accepts as arguments, with room for pointers.
        for group in commits.chunks(500_000 / (id.full().len() + 9)) {
            let mut args = vec!["merge-base", id.full()];
            args.extend(group);
            let base = self.run(root, &args, &[], token, 1024, true).await?;
            if base.code == Some(1) && base.bytes.is_empty() {
                continue;
            }
            if base.success()?.trim_ascii() == id.full().as_bytes() {
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// Whether one of these commits has `id` in its history, and which one if
    /// it is easy to tell.
    async fn holder(
        &self,
        root: &Path,
        id: &Oid,
        mut named: &[(String, Oid)],
        token: &Cancellation,
    ) -> Result<(bool, Option<String>)> {
        let all = named.iter().map(|(_, tip)| tip);
        if !self.within(root, id, all, token).await? {
            return Ok((false, None));
        }
        // This is much faster, but can miss one if a clock was wrong.
        let quick = async |some: &[(String, Oid)]| -> Result<bool> {
            let mut input = format!("{}\n", id.full());
            for (_, tip) in some {
                input.push_str(&format!("^{}\n", tip.full()));
            }
            let args = ["rev-list", "-n1", "--ignore-missing", "--stdin"];
            let left = self
                .run(root, &args, input.as_bytes(), token, 1024, true)
                .await?;
            Ok(left.success()?.trim_ascii().is_empty())
        };
        while named.len() > 1 {
            let (first, rest) = named.split_at(named.len() / 2);
            named = if quick(first).await? { first } else { rest };
        }
        let [(name, tip)] = named else {
            return Ok((true, None));
        };
        let sure = self.within(root, id, std::iter::once(tip), token).await?;
        Ok((true, sure.then(|| name.clone())))
    }
    /// All earlier positions of the tracking branches, with their names. A
    /// clone leaves no entry for them. Only the old ID in the next one shows
    /// where a branch was, and `rev-list -g` prints new IDs only.
    async fn earlier_positions(
        &self,
        s: &Snapshot,
        token: &Cancellation,
    ) -> Result<Vec<(String, Oid)>> {
        let common = s.repo.common.canonical.clone();
        if common.join("reftable").is_dir() {
            // Here a clone does leave an entry.
            let root = &s.repo.root.canonical;
            let args = ["rev-list", "-g", "--remotes", "--"];
            let log = self.run(root, &args, &[], token, 256 * MIB, true).await?;
            return Ok(log
                .success()?
                .split(|b| *b == b'\n')
                .filter_map(|id| Some((String::new(), Oid::parse(id)?)))
                .collect());
        }
        let token = token.clone();
        tokio::task::spawn_blocking(move || {
            read_positions(&common.join("logs/refs/remotes"), &token)
        })
        .await?
    }
    /// Every worktree has its own list, but they share the tracking branches.
    /// Git empties a list when a fetch begins, so an empty one belongs to a
    /// fetch that failed.
    fn fetch_lists(s: &Snapshot) -> Vec<(Vec<u8>, std::time::SystemTime)> {
        let common = &s.repo.common.canonical;
        let mut dirs = vec![s.repo.git_dir.canonical.clone(), common.clone()];
        if let Ok(linked) = std::fs::read_dir(common.join("worktrees")) {
            dirs.extend(linked.flatten().map(|entry| entry.path()));
        }
        dirs.sort();
        dirs.dedup();
        dirs.into_iter()
            .filter_map(|dir| {
                let path = dir.join("FETCH_HEAD");
                let info = std::fs::metadata(&path).ok()?;
                if !info.is_file() || info.len() == 0 || info.len() > 64 * MIB as u64 {
                    return None;
                }
                Some((std::fs::read(path).ok()?, info.modified().ok()?))
            })
            .collect()
    }
    async fn known_remotes(&self, root: &Path, token: &Cancellation) -> Result<Vec<Known>> {
        let listed = self.read(root, &["remote", "-v"], token).await?;
        let mut known = Vec::new();
        // Every remote has a second row for pushes.
        for row in listed.split(|b| *b == b'\n') {
            let Some(tab) = row.iter().position(|b| *b == b'\t') else {
                continue;
            };
            let (name, rest) = (&row[..tab], &row[tab + 1..]);
            let Some(end) = rest.windows(8).rposition(|w| w == b" (fetch)") else {
                continue;
            };
            if &rest[..end] != name {
                known.push(Known {
                    name: String::from_utf8_lossy(name).into_owned(),
                    address: address(&rest[..end]).to_vec(),
                });
            }
        }
        // Some remotes have no address. Leave out addresses themselves: a
        // partial fetch from one keeps settings under it, and Git then lists
        // it like a remote.
        let all = self.read(root, &["remote"], token).await?;
        for name in all.split(|b| *b == b'\n').filter(|n| !n.is_empty()) {
            let name = String::from_utf8_lossy(name).into_owned();
            if !name.contains(':')
                && !name.contains('/')
                && !known.iter().any(|k: &Known| k.name == name)
            {
                known.push(Known {
                    name,
                    address: Vec::new(),
                });
            }
        }
        Ok(known)
    }

    /// Why this commit counts as published.
    pub(super) async fn published(
        &self,
        s: &Snapshot,
        id: &Oid,
        token: &Cancellation,
    ) -> Result<Option<String>> {
        let root = &s.repo.root.canonical;
        let mappings = self.fetch_mappings(root, token).await?;
        let remotes = self.known_remotes(root, token).await?;
        self.published_with(s, id, &mappings, &remotes, token).await
    }
    async fn published_with(
        &self,
        s: &Snapshot,
        id: &Oid,
        mappings: &[Mapping],
        remotes: &[Known],
        token: &Cancellation,
    ) -> Result<Option<String>> {
        let root = &s.repo.root.canonical;
        // Scheduled maintenance fetches into `prefetch`. The last three are
        // where code hosts keep proposed changes.
        const KNOWN: [&str; 6] = [
            "refs/remotes/",
            "refs/tags/",
            "refs/prefetch/",
            "refs/pull/",
            "refs/merge-requests/",
            "refs/changes/",
        ];
        let mut args = vec!["for-each-ref", "--format=%(objectname) %(refname)"];
        args.extend(KNOWN);
        args.extend(mappings.iter().filter_map(Mapping::place));
        let found = self
            .run(root, &args, &[], token, 256 * MIB, true)
            .await?
            .success()?;
        // The search covers whole folders.
        let named = found
            .split(|b| *b == b'\n')
            .filter_map(|row| {
                let space = row.iter().position(|b| *b == b' ')?;
                let name = String::from_utf8_lossy(&row[space + 1..]);
                (KNOWN.iter().any(|p| name.starts_with(p))
                    || mappings.iter().any(|m| m.shows(&name)))
                .then_some((name.into_owned(), Oid::parse(&row[..space])?))
            })
            .collect::<Vec<_>>();
        let (found, name) = self.holder(root, id, &named, token).await?;
        if found {
            let name = name.map(|name| format!(", {}", display_bytes(name.as_bytes())));
            return Ok(Some(format!(
                "This commit is reachable from a tag or remote tracking branch{}.",
                name.unwrap_or_default()
            )));
        }
        let stored = named
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<std::collections::HashSet<_>>();
        for (list, _) in Self::fetch_lists(s) {
            // A push updates a tracking branch, but not this list. Ask it only
            // about what has no tracking branch.
            let rows = fetched_rows(&list);
            let mut own = std::collections::HashMap::new();
            let tips = rows
                .iter()
                .filter(|row| {
                    let from = address(row.from);
                    let tracked = row.branch.is_some_and(|branch| {
                        let branch = format!("{HEADS}{}", String::from_utf8_lossy(branch));
                        remotes.iter().any(|remote| {
                            remote.address == from
                                && mappings.iter().any(|m| {
                                    m.remote == remote.name
                                        && m.target(&branch)
                                            .is_some_and(|name| stored.contains(name.as_str()))
                                })
                        })
                    });
                    !tracked && !*own.entry(row.from).or_insert_with(|| is_own(s, row.from))
                })
                .map(|row| &row.id);
            if self.within(root, id, tips, token).await? {
                return Ok(Some(
                    "The last fetch found this commit in another repository. Fetch again if it was removed there.".to_owned(),
                ));
            }
        }
        Ok(None)
    }

    /// Signs that the commits were published although no known remote branch
    /// contains them now.
    async fn doubt(
        &self,
        s: &Snapshot,
        id: &Oid,
        mappings: &[Mapping],
        remotes: &[Known],
        token: &Cancellation,
    ) -> Result<Option<Doubt>> {
        let root = &s.repo.root.canonical;
        let Some(Head::Attached(branch, _)) = &s.status.head else {
            return Ok(None);
        };
        // No current tracking branch contains the commit. That was checked.
        let current = s
            .refs
            .iter()
            .filter(|r| r.name.starts_with(b"refs/remotes/"))
            .map(|r| r.tip.full())
            .collect::<std::collections::HashSet<_>>();
        let replaced = async {
            let mut earlier = self.earlier_positions(s, token).await?;
            // Name a branch rather than the remote's HEAD, which moves with it.
            earlier.sort_by_key(|(name, _)| name.ends_with("/HEAD"));
            let mut seen = std::collections::HashSet::new();
            earlier.retain(|(_, id)| {
                !current.contains(id.full()) && seen.insert(id.full().to_owned())
            });
            self.holder(root, id, &earlier, token).await
        };
        match replaced.await {
            Ok((false, _)) => {}
            Ok((true, name)) => {
                let name = name.filter(|name| !name.is_empty());
                let name = name.map(|name| display_bytes(name.as_bytes()));
                return Ok(Some(Doubt::Replaced(name)));
            }
            Err(error) if token.canceled() => return Err(error),
            Err(_) => return Ok(Some(Doubt::Unknown)),
        }
        // A fetch from an address does not move the tracking branch.
        for (list, _) in Self::fetch_lists(s) {
            let rows = fetched_rows(&list);
            let mut own = std::collections::HashMap::new();
            let tips = rows
                .iter()
                .filter(|row| !current.contains(row.id.full()))
                .filter(|row| !*own.entry(row.from).or_insert_with(|| is_own(s, row.from)))
                .map(|row| &row.id);
            if self.within(root, id, tips, token).await? {
                return Ok(Some(Doubt::Listed));
            }
        }
        let branch = std::str::from_utf8(branch)?;
        if s.status.divergence.is_none() {
            let key = |what| format!("branch.{branch}.{what}");
            let remote = self.values(root, &key("remote"), token).await?.pop();
            let merge = self.values(root, &key("merge"), token).await?.pop();
            if let (Some(remote), Some(merge)) = (remote, merge)
                && remote != "."
            {
                let name = merge.strip_prefix(HEADS).unwrap_or(&merge);
                return Ok(Some(Doubt::Follows {
                    // No branch has a colon in its name, but an address does.
                    branch: if name.contains(':') {
                        "a branch".into()
                    } else {
                        display_bytes(name.as_bytes())
                    },
                    // An address could contain a password.
                    remote: (remotes.iter().any(|known| known.name == remote)
                        && !remote.contains([':', '@']))
                    .then(|| display_bytes(remote.as_bytes())),
                }));
            }
        }
        let own = format!("{HEADS}{branch}");
        Ok(mappings
            .iter()
            .any(|m| m.covers(&own))
            .then_some(Doubt::Stored))
    }

    /// Refuses if anything known here shows that the commit was published. The
    /// answer is empty if there is nowhere it could have gone.
    pub(crate) async fn rewrite_evidence(
        &self,
        s: &Snapshot,
        id: &Oid,
        token: &Cancellation,
    ) -> Result<Option<RemoteEvidence>> {
        let root = &s.repo.root.canonical;
        if let Some(problem) = arbor_app::operations::rewrite_branch_issue(s.status.head.as_ref()) {
            bail!("{problem}")
        }
        let mappings = self.fetch_mappings(root, token).await?;
        let remotes = self.known_remotes(root, token).await?;
        if let Some(reason) = self
            .published_with(s, id, &mappings, &remotes, token)
            .await?
        {
            bail!("{reason}")
        }
        ensure!(
            self.read(root, &["rev-parse", "--is-shallow-repository"], token)
                .await?
                .trim_ascii()
                == b"false",
            "Cannot establish reachability in a shallow repository."
        );
        let doubt = self.doubt(s, id, &mappings, &remotes, token).await?;
        if remotes.is_empty() && doubt.is_none() {
            return Ok(None);
        }
        let mut last = None;
        for (list, when) in Self::fetch_lists(s) {
            let rows = fetched_rows(&list);
            let sources = rows
                .iter()
                .filter(|row| row.branch.is_some())
                .filter_map(|row| {
                    let from = address(row.from);
                    remotes.iter().find(|remote| remote.address == from)
                })
                .collect::<Vec<_>>();
            let Some(first) = sources.first() else {
                continue;
            };
            if last.is_none_or(|(at, _)| at < when) {
                let own = |m: &&Mapping| m.remote == first.name;
                let tracked = s.refs.iter().filter(|r| {
                    let name = String::from_utf8_lossy(&r.name);
                    !name.ends_with("/HEAD") && mappings.iter().filter(own).any(|m| m.shows(&name))
                });
                last = Some((when, sources.len() == 1 && tracked.count() > 1));
            }
        }
        Ok(Some(RemoteEvidence {
            doubt,
            fetched: last.map(|(at, _)| at),
            one_branch: last.is_some_and(|(_, one)| one),
            several_remotes: remotes.len() > 1,
            untracked: remotes.iter().any(|remote| {
                let own = || mappings.iter().filter(|m| m.remote == remote.name);
                own().any(|m| m.excludes) || !own().any(Mapping::all_branches)
            }),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mappings_say_where_a_remote_is_visible() {
        let read = |value| Mapping::read("origin", value);
        for value in ["+refs/heads/*:refs/remotes/origin/*", "refs/*:refs/copy/*"] {
            assert!(read(value).all_branches(), "{value}");
        }
        let usual = read("+refs/heads/*:refs/remotes/origin/*");
        assert_eq!(usual.place(), Some("refs/remotes/origin/"));
        let target = |m: &Mapping, name| m.target(name).unwrap_or_default();
        assert_eq!(target(&usual, "refs/heads/a/b"), "refs/remotes/origin/a/b");
        assert_eq!(usual.target("refs/pull/7/head"), None);
        let pulls = read("+refs/pull/*/head:refs/pr-*");
        assert_eq!(pulls.place(), Some("refs/"));
        assert!(pulls.shows("refs/pr-7") && !pulls.shows("refs/arbor/x"));
        assert_eq!(target(&pulls, "refs/pull/7/head"), "refs/pr-7");
        assert!(!pulls.all_branches());
        // Nothing here tells a fetched branch from a local one.
        for (value, own) in [
            ("+refs/heads/*:refs/heads/*", true),
            ("+refs/*:refs/*", true),
            ("+refs/pull/*/head:refs/heads/pr-*", false),
            ("main:topic", true),
            ("main:other", false),
        ] {
            let mapping = read(value);
            assert!(
                mapping.place().is_none() && !mapping.all_branches(),
                "{value}"
            );
            assert_eq!(mapping.target("refs/heads/topic"), None, "{value}");
            assert_eq!(mapping.covers("refs/heads/topic"), own, "{value}");
        }
        for value in [
            "^refs/heads/private",
            "refs/heads/main",
            "main:",
            "+refs/heads/*:mirror-*",
        ] {
            let mapping = read(value);
            assert!(
                mapping.stored.is_none() && !mapping.all_branches(),
                "{value}"
            );
            assert_eq!(mapping.excludes, value.starts_with('^'));
        }
        assert_eq!(read("v1:tags/v1").place(), Some("refs/tags/v1"));
    }

    #[test]
    fn addresses_match_the_way_git_lists_them() {
        for (configured, listed) in [
            (
                "https://name:word@host.invalid/a@b.git",
                "https://host.invalid/a@b",
            ),
            ("git@host.invalid:team/a.git", "host.invalid:team/a"),
            ("/srv/a@b.git/", "/srv/a@b"),
            ("../a", "../a"),
            ("/srv/work/.git", "/srv/work/"),
        ] {
            assert_eq!(address(configured.as_bytes()), address(listed.as_bytes()));
        }
        assert_ne!(
            address(b"https://host.invalid/a"),
            address(b"https://host.invalid/b")
        );
    }

    #[test]
    fn fetched_rows_keep_names_and_sources() {
        let id = "1".repeat(40);
        let list = format!(
            "{id}\tnot-for-merge\tbranch 'it's' of host.invalid:a\n{id}\t\t'refs/pull/7/head' of .\n{id}\t\t/srv/a\nbroken\n"
        );
        let rows = fetched_rows(list.as_bytes());
        let rows = rows.iter().map(|r| (r.branch, r.from)).collect::<Vec<_>>();
        assert_eq!(
            rows,
            [
                (Some(&b"it's"[..]), &b"host.invalid:a"[..]),
                (None, b"."),
                (None, b"/srv/a")
            ]
        );
    }
}
