use super::{Runner, verify};
use anyhow::{Context, Result, bail, ensure};
use arbor_app::Cancellation;
use arbor_domain::Modes;
use arbor_domain::{Change, Checkout, Head, Oid, Operation, RepoPath, Side, Status};
use std::os::unix::ffi::OsStrExt;

/// ls-files -v --stage cannot distinguish an empty staged file from
/// intent-to-add. Use the staged half of porcelain, collected in the same
/// observation. Sort raw paths so presentation order cannot revoke review.
/// Names cannot contain NUL. Include both endpoints for a staged rename.
pub(super) fn staged_paths(status: &Status) -> [u8; 32] {
    let mut staged: Vec<_> = status
        .changes
        .iter()
        .filter(|c| c.side == Side::Staged)
        .collect();
    staged.sort_unstable_by_key(|change| &change.path);
    let mut digest = blake3::Hasher::new();
    for change in staged {
        digest
            .update(&[change.code])
            .update(change.path.bytes())
            .update(&[0]);
        if let Some(original) = &change.original {
            digest.update(original.bytes());
        }
        digest.update(&[0]);
    }
    *digest.finalize().as_bytes()
}

fn path(bytes: &[u8]) -> Result<RepoPath> {
    RepoPath::new(bytes).context("Unsafe or missing path in Git status")
}
// Even with --untracked-files=all Git returns a directory record for an
// embedded repository. Keep its raw path and prohibit ordinary file actions.
fn untracked(name: &[u8]) -> Result<Change> {
    let directory = name.strip_suffix(b"/");
    Ok(Change {
        modes: Modes::Untracked,
        side: Side::Unstaged,
        code: b'?',
        path: path(directory.unwrap_or(name))?,
        original: None,
        submodule: directory.is_some(),
    })
}
fn count(bytes: &[u8]) -> Result<usize> {
    Ok(std::str::from_utf8(bytes)?.parse()?)
}

struct Tracked {
    name: RepoPath,
    codes: [u8; 2],
    submodule: bool,
    modes: [u32; 3],
}

/// Porcelain v2 -z. Keep one unfinished field across pipe reads. In
/// particular, the old path after a type 2 record has no record prefix.
#[derive(Default)]
struct Porcelain {
    status: Status,
    branch: Option<Vec<u8>>,
    oid: Option<Vec<u8>>,
    width: Option<usize>,
    pending: Vec<u8>,
    renamed: Option<Tracked>,
    stash_seen: bool,
}

impl Porcelain {
    fn feed(&mut self, bytes: &[u8]) -> Result<()> {
        for piece in bytes.split_inclusive(|b| *b == 0) {
            ensure!(
                self.pending.len() + piece.len() <= 1024 * 1024,
                "Oversized status record"
            );
            let Some(row) = piece.strip_suffix(&[0]) else {
                self.pending.extend_from_slice(piece);
                continue;
            };
            if self.pending.is_empty() {
                self.record(row)?;
            } else {
                let mut field = std::mem::take(&mut self.pending);
                field.extend_from_slice(row);
                self.record(&field)?;
                field.clear();
                self.pending = field;
            }
        }
        Ok(())
    }

    fn oid_width(&mut self, value: &[u8]) -> Result<()> {
        ensure!(
            matches!(value.len(), 40 | 64)
                && value.iter().all(u8::is_ascii_hexdigit)
                && *self.width.get_or_insert(value.len()) == value.len(),
            "Invalid object id in status"
        );
        Ok(())
    }

    fn record(&mut self, row: &[u8]) -> Result<()> {
        if let Some(tracked) = self.renamed.take() {
            let old = path(row)?;
            self.push(tracked, Some(old));
            return Ok(());
        }
        if let Some(header) = row.strip_prefix(b"# ") {
            if let Some(v) = header.strip_prefix(b"branch.oid ") {
                ensure!(self.oid.is_none(), "Duplicate HEAD");
                if v != b"(initial)" {
                    self.oid_width(v)?;
                }
                self.oid = Some(v.to_vec())
            } else if let Some(v) = header.strip_prefix(b"branch.head ") {
                ensure!(
                    self.branch.is_none() && !v.is_empty() && v != b"(unknown)",
                    "Invalid branch header"
                );
                self.branch = Some(v.to_vec())
            } else if let Some(v) = header.strip_prefix(b"branch.upstream ") {
                ensure!(
                    self.status.upstream.is_none() && !v.is_empty(),
                    "Invalid upstream"
                );
                self.status.upstream = Some(v.to_vec())
            } else if let Some(v) = header.strip_prefix(b"stash ") {
                ensure!(!self.stash_seen, "Duplicate stash count");
                self.stash_seen = true;
                self.status.stashes = count(v)?
            } else if let Some(v) = header.strip_prefix(b"branch.ab ") {
                ensure!(
                    self.status.divergence.is_none(),
                    "Duplicate tracking counts"
                );
                let (a, b) =
                    std::str::from_utf8(v.strip_prefix(b"+").context("Invalid tracking counts")?)?
                        .split_once(" -")
                        .context("Invalid tracking counts")?;
                self.status.divergence = Some((a.parse()?, b.parse()?));
            }
            // Git allows extensions to the header set.
            return Ok(());
        }
        if let Some(name) = row.strip_prefix(b"? ") {
            self.status.changes.push(untracked(name)?);
            return Ok(());
        }
        if row.starts_with(b"! ") {
            return Ok(());
        }
        let fields = match row {
            [b'1', b' ', ..] => 9,
            [b'2', b' ', ..] => 10,
            [b'u', b' ', ..] => 11,
            _ => bail!("Unsupported Git status record"),
        };
        let parts: Vec<_> = row.splitn(fields, |b| *b == b' ').collect();
        ensure!(
            parts.len() == fields && parts[1].len() == 2,
            "Invalid Git record"
        );
        let submodule = match parts[2] {
            b"N..." => false,
            [b'S', b'.' | b'C', b'.' | b'M', b'.' | b'U'] => true,
            _ => bail!("Invalid submodule state"),
        };
        let first_id = if fields == 11 { 7 } else { 6 };
        let mut modes = [0; 4];
        for (i, mode) in parts[3..first_id].iter().enumerate() {
            ensure!(
                mode.len() == 6 && mode.iter().all(|b| matches!(b, b'0'..=b'7')),
                "Invalid Git mode"
            );
            modes[i] = u32::from_str_radix(std::str::from_utf8(mode)?, 8)?;
        }
        for id in &parts[first_id..if fields == 11 { 10 } else { 8 }] {
            self.oid_width(id)?;
        }
        let name = path(parts[fields - 1])?;
        let xy = parts[1];
        // Git can report N... when the gitlink was removed or replaced.
        let submodule = submodule || parts[3..first_id].contains(&b"160000".as_slice());
        if submodule {
            let conflict = fields == 11;
            let link = |column: usize| -> Result<_> {
                if conflict || parts[column] != b"160000" {
                    return Ok(None);
                }
                Ok(Some(
                    Oid::parse(parts[column + 3]).context("Invalid gitlink object")?,
                ))
            };
            self.status.links.insert(
                name.clone(),
                arbor_domain::Gitlink {
                    previous: link(3)?,
                    index: link(4)?,
                    moved: parts[2][1] == b'C',
                    conflict,
                },
            );
        }
        if fields == 11 {
            ensure!(
                matches!(xy, b"DD" | b"AU" | b"UD" | b"UA" | b"DU" | b"AA" | b"UU"),
                "Invalid unmerged status"
            );
            self.status.changes.push(Change {
                path: name,
                original: None,
                side: Side::Conflict,
                modes: Modes::Conflict(modes),
                code: b'U',
                submodule,
            });
            return Ok(());
        }
        ensure!(
            xy != b".." && xy.iter().all(|b| b".MADRTC".contains(b)),
            "Invalid change codes"
        );
        let tracked = Tracked {
            name,
            codes: [xy[0], xy[1]],
            submodule,
            modes: [modes[0], modes[1], modes[2]],
        };
        let renamed = xy.iter().find(|b| matches!(b, b'R' | b'C'));
        if fields == 10 {
            let (kind, score) = parts[8].split_first().context("Missing rename score")?;
            ensure!(
                renamed == Some(kind)
                    && score.iter().all(u8::is_ascii_digit)
                    && count(score)? <= 100,
                "Invalid rename score"
            );
            self.renamed = Some(tracked);
        } else {
            ensure!(renamed.is_none(), "Missing rename fields");
            self.push(tracked, None);
        }
        Ok(())
    }

    fn push(&mut self, tracked: Tracked, old: Option<RepoPath>) {
        let Tracked {
            name,
            codes,
            submodule,
            modes,
        } = tracked;
        for (i, (code, side)) in codes
            .into_iter()
            .zip([Side::Staged, Side::Unstaged])
            .enumerate()
        {
            if code != b'.' {
                self.status.changes.push(Change {
                    side,
                    code,
                    path: name.clone(),
                    modes: Modes::Pair {
                        before: modes[i],
                        after: modes[i + 1],
                    },
                    original: old.clone().filter(|_| matches!(code, b'R' | b'C')),
                    submodule,
                });
            }
        }
    }

    fn incomplete(&self) -> anyhow::Error {
        arbor_app::IncompleteStatus {
            total: self.status.changes.len(),
            changes: self.status.changes.iter().take(200).cloned().collect(),
        }
        .into()
    }

    fn finish(mut self) -> Result<Status> {
        if !self.pending.is_empty() || self.renamed.is_some() {
            return Err(self.incomplete());
        }
        let branch = self.branch.take().ok_or_else(|| self.incomplete())?;
        let oid = self.oid.take().ok_or_else(|| self.incomplete())?;
        self.status.head = Some(if oid == b"(initial)" {
            if branch == b"(detached)" {
                return Err(self.incomplete());
            }
            Head::Unborn(branch)
        } else {
            let id = Oid::parse(&oid).ok_or_else(|| self.incomplete())?;
            if branch == b"(detached)" {
                Head::Detached(id)
            } else {
                Head::Attached(branch, id)
            }
        });
        Ok(self.status)
    }
}

/// Commits which name a paused operation. The reftable format keeps these as
/// refs, not as files. Empty for the ordinary format.
pub(super) type Heads = Vec<(&'static str, Oid)>;

pub(super) fn operation(repo: &Checkout, status: &Status, heads: &Heads) -> Operation {
    // With no index Git compares a populated HEAD to the empty tree. An
    // intentional removal of the last tracked path still has an index file.
    // Only use the checkout-specific index, including in linked worktrees.
    if !repo.bare
        && status.head.as_ref().and_then(Head::oid).is_some()
        && status
            .changes
            .iter()
            .any(|c| c.side == Side::Staged && c.code == b'D')
        && !repo
            .git_dir
            .canonical
            .join("index")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
    {
        return Operation::MissingIndex;
    }
    let exists = |name: &str| {
        repo.git_dir.canonical.join(name).exists() || heads.iter().any(|(head, _)| *head == name)
    };
    // A range started outside Arbor can leave CHERRY_PICK_HEAD or
    // REVERT_HEAD for just the current item. Continue, Skip or Abort there
    // would also act on other commits that were never reviewed here.
    if exists("sequencer")
        || (exists("rebase-merge") && exists("rebase-apply"))
        || exists("index.lock")
        || [
            exists("MERGE_HEAD"),
            exists("CHERRY_PICK_HEAD"),
            exists("REVERT_HEAD"),
        ]
        .into_iter()
        .filter(|active| *active)
        .count()
            > 1
    {
        Operation::Unknown
    } else if exists("rebase-merge") || exists("rebase-apply/rebasing") {
        Operation::Rebase
    } else if exists("rebase-apply") {
        Operation::Apply
    } else if exists("MERGE_HEAD") {
        Operation::Merge
    } else if exists("CHERRY_PICK_HEAD") {
        Operation::CherryPick
    } else if exists("REVERT_HEAD") {
        Operation::Revert
    } else if exists("BISECT_LOG") {
        Operation::Bisect
    } else if status.changes.iter().any(|c| c.side == Side::Conflict) {
        Operation::Unmerged
    } else {
        Operation::Idle
    }
}

/// Remember a checkout whose untracked walk was too large. Each write reads
/// several snapshots, and none should repeat a scan that just ran out.
#[derive(Default)]
pub(crate) struct Skipped(std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, GivenUp>>);
struct GivenUp {
    when: std::time::Instant,
    /// A new ignore rule may be exactly what makes the next scan finish.
    rules: Option<[Option<crate::observation::Stamp>; 4]>,
}
impl Skipped {
    const RETRY: std::time::Duration = std::time::Duration::from_secs(600);
    fn remember(&self, repo: &Checkout) {
        let given_up = GivenUp {
            when: std::time::Instant::now(),
            rules: crate::observation::Observation::rule_files(repo).ok(),
        };
        let mut paths = self.0.lock().unwrap_or_else(|p| p.into_inner());
        paths.insert(repo.git_dir.canonical.clone(), given_up);
    }
    pub(super) fn forget(&self, repo: &Checkout) {
        let mut paths = self.0.lock().unwrap_or_else(|p| p.into_inner());
        paths.remove(&repo.git_dir.canonical);
    }
    fn contains(&self, repo: &Checkout) -> bool {
        let mut paths = self.0.lock().unwrap_or_else(|p| p.into_inner());
        paths.retain(|_, scan| scan.when.elapsed() < Self::RETRY);
        paths.get(&repo.git_dir.canonical).is_some_and(|scan| {
            scan.rules == crate::observation::Observation::rule_files(repo).ok()
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Untracked {
    Together,
    Separately,
    Omitted,
}

impl Runner {
    pub async fn status(
        &self,
        repo: &Checkout,
        token: &Cancellation,
    ) -> Result<(Status, Operation, Heads)> {
        verify(repo)?;
        let root = &repo.root.canonical;
        let check = self
            .read(root, &["rev-parse", "--absolute-git-dir"], token)
            .await?;
        ensure!(
            check.strip_suffix(b"\n") == Some(repo.git_dir.canonical.as_os_str().as_bytes()),
            "Git directory changed. Please reopen."
        );
        if repo.bare {
            return Ok((Status::default(), Operation::Idle, Vec::new()));
        }
        let check = self
            .read(root, &["rev-parse", "--show-toplevel"], token)
            .await?;
        ensure!(
            check.strip_suffix(b"\n") == Some(root.as_os_str().as_bytes()),
            "Git uses a different working directory. Open its root directly."
        );
        // Large ordinary indices can be accompanied by a costly untracked
        // walk. Never present a partial status as a command snapshot.
        let split = match repo.git_dir.canonical.join("index").symlink_metadata() {
            Ok(m) => {
                ensure!(
                    m.is_file(),
                    "Git index is not a regular file. Check this checkout outside Arbor."
                );
                m.len() >= 4 * 1024 * 1024
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e).context("Cannot inspect the Git index."),
        };
        let reader = self.stored_objects();
        let scan = if self.untracked.contains(repo) {
            Untracked::Omitted
        } else if split {
            Untracked::Separately
        } else {
            Untracked::Together
        };
        match reader.read_status(repo, token, scan).await {
            // The tracked half is cheap and still useful. Say what is missing.
            Err(e)
                if scan != Untracked::Omitted
                    && !token.canceled()
                    && (e.is::<crate::runner::Timeout>() || e.is::<crate::runner::Limit>()) =>
            {
                self.untracked.remember(repo);
                reader.read_status(repo, token, Untracked::Omitted).await
            }
            result => result,
        }
    }
    async fn read_status(
        &self,
        repo: &Checkout,
        token: &Cancellation,
        scan: Untracked,
    ) -> Result<(Status, Operation, Heads)> {
        let root = &repo.root.canonical;
        let mut parser = Porcelain::default();
        let mut failed = false;
        let response = self
            .stream_status(
                root,
                &[
                    "status",
                    "--porcelain=v2",
                    "-z",
                    "--branch",
                    "--show-stash",
                    if scan == Untracked::Together {
                        "--untracked-files=all"
                    } else {
                        "--untracked-files=no"
                    },
                    "--ignore-submodules=dirty",
                ],
                token,
                &mut |chunk| {
                    // Drain even on malformed output, so the child and its
                    // diagnostics always finish without a blocked pipe.
                    if !failed && parser.feed(chunk).is_err() {
                        failed = true;
                    }
                    Ok(())
                },
            )
            .await;
        if failed {
            return Err(parser.incomplete());
        }
        response?;
        let mut status = parser.finish()?;
        status.untracked_unknown = scan == Untracked::Omitted;
        if scan == Untracked::Separately {
            token.report_tracked(&status);
            let others = self
                .read(
                    root,
                    &["ls-files", "--others", "--exclude-standard", "-z"],
                    token,
                )
                .await?;
            for row in others.split_inclusive(|b| *b == 0) {
                let name = row
                    .strip_suffix(&[0])
                    .context("Incomplete untracked listing")?;
                status.changes.push(untracked(name)?);
            }
        }
        let heads = self.stored_heads(repo, token).await?;
        let operation = operation(repo, &status, &heads);
        Ok((status, operation, heads))
    }
    async fn stored_heads(&self, repo: &Checkout, token: &Cancellation) -> Result<Heads> {
        const NAMES: [&str; 3] = ["CHERRY_PICK_HEAD", "REVERT_HEAD", "REBASE_HEAD"];
        if !repo.common.canonical.join("reftable").is_dir() {
            return Ok(Vec::new());
        }
        let input = NAMES.map(|name| format!("{name}\n")).concat();
        let found = self
            .run(
                &repo.root.canonical,
                &["cat-file", "--batch-check=%(objectname)"],
                input.as_bytes(),
                token,
                4096,
                true,
            )
            .await?
            .success()?;
        let rows: Vec<_> = found.split(|b| *b == b'\n').collect();
        ensure!(rows.len() == NAMES.len() + 1, "Unexpected operation state.");
        Ok(NAMES
            .into_iter()
            .zip(rows)
            .filter_map(|(name, row)| Some((name, Oid::parse(row)?)))
            .collect())
    }
}

/// Parse only known verbs and literal IDs. Subjects, shell text and arbitrary
/// instructions are excluded from the handoff summary.
pub(super) fn rebase_stop(
    repo: &Checkout,
    stopped: Option<&Oid>,
) -> Result<arbor_domain::rebase::Stop> {
    use std::fs;
    let merge = repo.git_dir.canonical.join("rebase-merge");
    let dir = if merge.try_exists()? {
        merge
    } else {
        repo.git_dir.canonical.join("rebase-apply")
    };
    let read = |name: &str| -> Result<Option<Vec<u8>>> {
        let path = dir.join(name);
        match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            other => {
                let m = other?;
                ensure!(
                    m.is_file() && m.len() < 8 * 1024 * 1024,
                    "Unsupported Git sequence metadata"
                );
                Ok(Some(fs::read(path)?))
            }
        }
    };
    let original = read("orig-head")?.and_then(|v| Oid::parse(v.trim_ascii()));
    let onto = read("onto")?.and_then(|v| Oid::parse(v.trim_ascii()));
    let branch =
        read("head-name")?.and_then(|v| v.trim_ascii().strip_prefix(b"refs/heads/").map(Vec::from));
    let commands = |data: Vec<u8>| {
        let mut rows: Vec<_> = data
            .split(|b| *b == b'\n')
            .map(<[u8]>::trim_ascii)
            .filter(|v| !v.is_empty() && !v.starts_with(b"#"))
            .collect();
        // A step that Git tried several times is listed as often.
        rows.dedup();
        rows.into_iter()
            .take(101)
            .map(|row| {
                let mut fields = row
                    .split(|b| b.is_ascii_whitespace())
                    .filter(|f| !f.is_empty());
                let verb = match fields.next() {
                    Some(b"pick") => "pick",
                    Some(b"drop") => "drop",
                    Some(b"fixup") => "fixup",
                    Some(b"reword") => "reword",
                    Some(b"squash") => "squash",
                    Some(b"edit") => "edit",
                    _ => "custom instruction",
                };
                (verb.to_owned(), fields.next().and_then(Oid::parse))
            })
            .collect::<Vec<_>>()
    };
    let done = read("done")?.map(commands);
    let todo = read("git-rebase-todo")?.map(commands);
    let last = done.as_ref().and_then(|v| v.last());
    let blocked = if branch.is_none()
        || original.is_none()
        || onto.is_none()
        || stopped.is_none()
        || last.is_none()
        || todo.is_none()
    {
        Some(
            "Git has no complete, identifiable replay step. Inspect status and finish this rebase with Git.",
        )
    } else if done.as_ref().is_some_and(|v| v.len() > 100)
        || todo.as_ref().is_some_and(|v| v.len() > 100)
    {
        Some("The sequence exceeds the 100-step preview limit. Review the entire plan in Git.")
    } else if last.is_none_or(|(verb, oid)| verb != "pick" || oid.as_ref() != stopped)
        || todo.as_ref().is_some_and(|rows| {
            rows.iter()
                .any(|(verb, id)| !matches!(verb.as_str(), "pick" | "drop") || id.is_none())
        })
    {
        Some(
            "The stopped or remaining instructions require a message editor or custom action. Review the todo and finish in Git.",
        )
    } else if [
        "update-refs",
        "autostash",
        "amend",
        "message-squash",
        "current-fixups",
    ]
    .iter()
    .any(|f| dir.join(f).exists())
    {
        Some(
            "Git recorded additional replay actions. Inspect the sequence and complete it externally.",
        )
    } else {
        None
    };
    Ok(arbor_domain::rebase::Stop {
        branch,
        original,
        onto,
        current: last.map(|(verb, _)| verb.clone()),
        remaining: todo.unwrap_or_default(),
        unfinished: repo.git_dir.canonical.join("MERGE_MSG").exists(),
        blocked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inspect;
    use arbor_fixtures::Fixture;

    #[tokio::test]
    async fn mixed_and_linked() {
        for format in ["sha1", "sha256"] {
            let f = Fixture::mixed(format);
            let runner = Runner::isolated(f.home()).unwrap();
            let c = Cancellation::default();
            let repo = inspect(&f.root.join("src/http")).unwrap();
            let (status, op, _) = runner.status(&repo, &c).await.unwrap();
            assert_eq!(op, Operation::Idle);
            assert_eq!(status.paths(), 4);
            assert_eq!(status.changes.len(), 5);
            assert_eq!(
                status
                    .changes
                    .iter()
                    .filter(|ch| ch.side == Side::Staged)
                    .count(),
                2
            );
            assert_eq!(status.head.unwrap().label(), "fix/retry-cap");
            let sibling = f.home().join("sibling");
            f.git(&["worktree", "add", sibling.to_str().unwrap(), "main"]);
            let linked = inspect(&sibling).unwrap();
            assert_eq!(repo.common, linked.common);
            assert_ne!(repo.git_dir, linked.git_dir);
            assert!(
                runner
                    .status(&linked, &c)
                    .await
                    .unwrap()
                    .0
                    .changes
                    .is_empty()
            );
        }
    }
    #[tokio::test]
    async fn unborn_and_odd_names() {
        let f = Fixture::new("sha1");
        #[cfg(target_os = "macos")]
        let odd = std::ffi::OsStr::from_bytes(b":(glob) *\n");
        #[cfg(not(target_os = "macos"))]
        let odd = std::ffi::OsStr::from_bytes(b":(glob) *\n\xff");
        std::fs::write(f.root.join(odd), "hi").unwrap();
        let repo = inspect(&f.root).unwrap();
        let (status, ..) = Runner::isolated(f.home())
            .unwrap()
            .status(&repo, &Cancellation::default())
            .await
            .unwrap();
        assert!(matches!(status.head, Some(Head::Unborn(_))));
        assert_eq!(status.changes[0].path.bytes(), odd.as_bytes());
    }
    #[tokio::test]
    async fn split_listing_matches_porcelain_and_preserves_mixed_sides() {
        for format in ["sha1", "sha256"] {
            let f = Fixture::mixed(format);
            f.write(".gitignore", "private/\n");
            f.write("private/excluded", "hidden");
            f.write("odd\n filename", "test");
            f.write("src/other name", "test");
            f.git(&["mv", "README.md", "new readme"]);
            let repo = inspect(&f.root).unwrap();
            let git = Runner::isolated(f.home()).unwrap();
            let token = Cancellation::default();
            let all = git
                .read_status(&repo, &token, Untracked::Together)
                .await
                .unwrap();
            assert!(token.tracked().is_none());
            let separate = git
                .read_status(&repo, &token, Untracked::Separately)
                .await
                .unwrap();
            assert_eq!(all, separate);
            let preview = token.tracked().unwrap();
            assert!(preview.changes.iter().all(|c| c.code != b'?'));
            assert_eq!(preview.omitted, 0);
            assert!(preview.paths < separate.0.paths());
            assert!(
                separate
                    .0
                    .changes
                    .iter()
                    .any(|c| c.path.bytes() == b"odd\n filename")
            );
            assert!(
                !separate
                    .0
                    .changes
                    .iter()
                    .any(|c| c.path.bytes().starts_with(b"private/"))
            );
            token.cancel();
            assert!(token.tracked().is_none());
        }
    }
    #[tokio::test]
    async fn slow_untracked_walk_keeps_tracked_changes_and_is_not_repeated() {
        let f = Fixture::mixed("sha1");
        let shim = f.git_script(
            r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
case " $* " in
    *" --untracked-files=all "*)
        echo walk >> "$HOME/walks"
        [ -f "$HOME/fast" ] || exec sleep 20 ;;
esac
exec /usr/bin/git "$@"
"#,
        );
        let mut git = Runner::new(shim, f.home().to_owned()).unwrap();
        // Keep every other scan comfortable on a busy machine.
        git.limits.scan = std::time::Duration::from_secs(3);
        let repo = inspect(&f.root).unwrap();
        for _ in 0..2 {
            let (status, ..) = git.status(&repo, &Cancellation::default()).await.unwrap();
            assert!(status.untracked_unknown && !status.clean());
            assert_eq!(status.changes.len(), 4);
            assert!(status.changes.iter().all(|c| c.code != b'?'));
        }
        let walks = || std::fs::read(f.home().join("walks")).unwrap();
        assert_eq!(walks(), b"walk\n");
        // A new ignore rule, or an explicit refresh, tries again at once.
        f.write(".gitignore", "/generated/\n");
        let token = Cancellation::default();
        assert!(git.status(&repo, &token).await.unwrap().0.untracked_unknown);
        assert_eq!(walks(), b"walk\nwalk\n");
        git.untracked.forget(&repo);
        std::fs::write(f.home().join("fast"), []).unwrap();
        assert!(!git.status(&repo, &token).await.unwrap().0.untracked_unknown);
        assert_eq!(walks(), b"walk\nwalk\nwalk\n");
    }

    /// Every later read would be as slow, so this one must be able to finish.
    #[tokio::test]
    async fn a_refresh_may_take_longer_than_a_read() {
        use arbor_app::{GitRead, Query};
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new("sha1");
        let filter = f.home().join("clean.sh");
        let script = "#!/bin/sh\n[ -e \"$HOME/slow\" ] && sleep 0.5\ncat\n";
        std::fs::write(&filter, script).unwrap();
        std::fs::set_permissions(&filter, std::fs::Permissions::from_mode(0o755)).unwrap();
        f.git(&["config", "filter.big.clean", filter.to_str().unwrap()]);
        f.write(".gitattributes", "*.big filter=big\n");
        for i in 0..8 {
            f.write(&format!("{i}.big"), format!("contents {i}\n"));
        }
        f.git(&["add", "."]);
        f.git(&["commit", "-m", "Base"]);
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(5000);
        for i in 0..8 {
            let file = std::fs::File::options()
                .write(true)
                .open(f.root.join(format!("{i}.big")));
            file.unwrap().set_modified(old).unwrap();
        }
        std::fs::write(f.home().join("slow"), []).unwrap();
        let mut git = Runner::isolated(f.home()).unwrap();
        git.limits.scan = std::time::Duration::from_secs(2);
        let repo = std::sync::Arc::new(inspect(&f.root).unwrap());
        let read = |query| GitRead::read(&git, query, Cancellation::default());
        assert!(read(Query::Status(repo.clone())).await.is_err());
        read(Query::Rescan(repo.clone(), true)).await.unwrap();
        read(Query::Status(repo)).await.unwrap();
    }

    #[test]
    fn porcelain_fragments_match_git_at_every_byte_boundary() {
        for format in ["sha1", "sha256"] {
            let f = Fixture::mixed(format);
            f.git(&["mv", "README.md", "? new name\n🙂"]);
            let bytes = f.git(&[
                "status",
                "--porcelain=v2",
                "--branch",
                "--untracked-files=all",
                "-z",
            ]);
            let mut reference = Porcelain::default();
            reference.feed(&bytes).unwrap();
            let actual = reference.finish().unwrap();
            assert_eq!(actual.paths(), 4);
            assert!(actual.changes.iter().any(|c| {
                c.original
                    .as_ref()
                    .is_some_and(|old| old.bytes() == b"README.md")
            }));
            for cut in 0..=bytes.len() {
                let mut parser = Porcelain::default();
                parser.feed(&bytes[..cut]).unwrap();
                parser.feed(&bytes[cut..]).unwrap();
                assert_eq!(parser.finish().unwrap(), actual);
            }
            let mut parser = Porcelain::default();
            for chunk in bytes.chunks(1) {
                parser.feed(chunk).unwrap();
            }
            assert_eq!(parser.finish().unwrap(), actual);
        }
    }

    #[test]
    fn invalid_status_retains_only_complete_records_without_diagnostic_paths() {
        let id = "1".repeat(40);
        let fields = format!("N... 100644 100644 100644 {id} {id}");
        for record in [
            format!("1 MZ {fields} path\0"),
            format!("2 R. {fields} R100 path\0"),
            format!("2 R. {fields} R101 path\0old\0"),
            format!("2 R. {fields} R100 path\0ol"),
            format!("1 R. {fields} name\0"),
            format!("1 M. {} name\0", fields.replace("N...", "S.XX")),
            format!("1 .M {} name\0", fields.replace(&id, "xyz")),
            format!("u M. N... 100644 100644 100644 100644 {id} {id} {id} name\0"),
            "# branch.oid (initial)\0".into(),
            "z unsupported\0".into(),
            "? tail".into(),
        ] {
            let mut parser = Porcelain::default();
            parser
                .feed(b"# branch.oid (initial)\0# branch.head main\0")
                .unwrap();
            for i in 0..205 {
                parser.feed(format!("? private-{i}\0").as_bytes()).unwrap();
            }
            let error = if parser.feed(record.as_bytes()).is_err() {
                parser.incomplete()
            } else {
                parser.finish().unwrap_err()
            };
            let incomplete = error.downcast_ref::<arbor_app::IncompleteStatus>().unwrap();
            assert_eq!(incomplete.total, 205);
            assert_eq!(incomplete.changes.len(), 200);
            assert!(!format!("{error:?} {error}").contains("private"));
        }
    }

    #[test]
    fn truncated_input_fails_closed() {
        for data in [
            b"# branch.oid (initial)\0# branch.head main\0? x".as_slice(),
            b"1 M.\0",
            b"z \0",
        ] {
            let mut reader = Porcelain::default();
            assert!(reader.feed(data).and_then(|()| reader.finish()).is_err())
        }
    }
}
