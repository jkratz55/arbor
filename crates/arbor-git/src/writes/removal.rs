//! A clean porcelain status can conceal data (e.g. line ending conversion,
//! ignored content and nested metadata). Require a byte-exact copy of the
//! branch tree. No checkout filter is used to prove removability.
use super::*;
use crate::observation::entry_stamp as stamp;
use rustix::fs::{self as unix, AtFlags, Dir, FileType, Mode, OFlags};
use std::{collections::BTreeMap, io::Read};

struct Blob {
    id: Oid,
    mode: u32,
    digest: blake3::Hash,
    size: u64,
}
type Files = BTreeMap<RepoPath, Blob>;

fn manifest(bytes: &[u8]) -> Result<Files> {
    let mut result = Files::new();
    for row in bytes.split_inclusive(|b| *b == 0) {
        let row = row.strip_suffix(&[0]).context("Incomplete branch tree")?;
        let tab = row
            .iter()
            .position(|b| *b == b'\t')
            .context("Missing tree path")?;
        let mut fields = row[..tab].split(|b| *b == b' ');
        let mode = match fields.next() {
            Some(b"100644") => 0o100644,
            Some(b"100755") => 0o100755,
            Some(b"120000") => 0o120000,
            _ => bail!("Remove submodules and special entries separately with Git."),
        };
        ensure!(
            fields.next() == Some(b"blob".as_slice()),
            "Expected a tracked file."
        );
        let id = Oid::parse(fields.next().unwrap_or_default())
            .context("Invalid object in branch tree")?;
        let path = RepoPath::new(&row[tab + 1..]).context("Invalid branch tree path")?;
        ensure!(
            fields.next().is_none()
                && result
                    .insert(
                        path,
                        Blob {
                            id,
                            mode,
                            digest: blake3::hash(&[]),
                            size: 0
                        }
                    )
                    .is_none(),
            "Ambiguous branch tree"
        );
    }
    Ok(result)
}

// ls-files -v --stage -z orders paths by their raw bytes. Require a
// normal stage-zero entry for every blob, with no suppressed paths.
fn verify_index(files: &Files, tracked: &[u8]) -> Result<()> {
    let mut rows = tracked.split_inclusive(|b| *b == 0);
    for (path, blob) in files {
        let row = rows.next().context(MISMATCH)?;
        let header = format!("H {:o} {} 0\t", blob.mode, blob.id.full());
        ensure!(
            row.strip_prefix(header.as_bytes())
                .and_then(|r| r.strip_suffix(&[0]))
                == Some(path.bytes()),
            MISMATCH
        );
    }
    ensure!(rows.next().is_none(), MISMATCH);
    Ok(())
}

/// Decode the length-prefixed output without buffering whole files. Both
/// object formats and arbitrary binary contents use the same framing.
struct Batch<'a> {
    items: std::collections::btree_map::ValuesMut<'a, RepoPath, Blob>,
    current: Option<&'a mut Blob>,
    remaining: u64,
    header: Vec<u8>,
    digest: blake3::Hasher,
}
impl<'a> Batch<'a> {
    fn new(files: &'a mut Files) -> Self {
        Self {
            items: files.values_mut(),
            current: None,
            remaining: 0,
            header: Vec::new(),
            digest: blake3::Hasher::new(),
        }
    }
    fn feed(&mut self, mut bytes: &[u8]) -> Result<()> {
        while !bytes.is_empty() {
            if self.remaining > 0 {
                let n = self.remaining.min(bytes.len() as u64) as usize;
                self.digest.update(&bytes[..n]);
                self.remaining -= n as u64;
                bytes = &bytes[n..];
            } else if let Some(blob) = self.current.take() {
                bytes = bytes
                    .strip_prefix(b"\n")
                    .context("Missing blob terminator")?;
                blob.digest = self.digest.finalize();
                self.digest.reset();
            } else {
                let n = bytes
                    .iter()
                    .position(|b| *b == b'\n')
                    .unwrap_or(bytes.len());
                ensure!(self.header.len() + n <= 100, "Invalid blob header");
                self.header.extend_from_slice(&bytes[..n]);
                if n == bytes.len() {
                    break;
                }
                let blob = self.items.next().context("Unexpected object")?;
                let mut fields = self.header.split(|b| *b == b' ');
                ensure!(
                    fields.next() == Some(blob.id.full().as_bytes())
                        && fields.next() == Some(b"blob".as_slice()),
                    "A required branch file is missing. Keep the checkout."
                );
                blob.size =
                    std::str::from_utf8(fields.next().context("Missing blob length")?)?.parse()?;
                ensure!(fields.next().is_none(), "Invalid object length");
                self.remaining = blob.size;
                self.current = Some(blob);
                self.header.clear();
                bytes = &bytes[n + 1..];
            }
        }
        Ok(())
    }
    fn finish(self) -> Result<()> {
        ensure!(
            self.items.len() == 0 && self.header.is_empty() && self.current.is_none(),
            "Incomplete branch data. Keep the checkout."
        );
        Ok(())
    }
}

const READ: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);
const MISMATCH: &str = "This checkout contains local, nested, filtered or special data that its branch cannot recreate. Keep the checkout and inspect it before removal.";

// Compare the entries observed before reading file contents with a second
// descriptor-relative pass after Git has rechecked branch occupancy. Atime
// is deliberately excluded because our own reads can update it.
/// Git's file watcher writes here whenever anybody looks at the worktree.
const WATCHER: [&[u8]; 2] = [b"fsmonitor--daemon", b"fsmonitor--daemon.ipc"];
#[derive(Default)]
pub(crate) struct Stamps(BTreeMap<Vec<u8>, blake3::Hash>);
impl Stamps {
    fn check_dir(
        &mut self,
        dir: &fs::File,
        prefix: &mut Vec<u8>,
        token: &Cancellation,
        admin: bool,
    ) -> Result<()> {
        let before = stamp(&unix::fstat(dir)?);
        for entry in Dir::read_from(dir)? {
            ensure!(!token.canceled(), "Canceled");
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let start = prefix.len();
            prefix.extend_from_slice(name.to_bytes());
            if admin && WATCHER.contains(&prefix.as_slice()) {
                prefix.truncate(start);
                continue;
            }
            let stat = unix::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
            ensure!(
                self.0.remove(prefix.as_slice()) == Some(stamp(&stat)),
                MISMATCH
            );
            if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
                let child = fs::File::from(unix::openat(
                    dir,
                    name,
                    READ | OFlags::DIRECTORY,
                    Mode::empty(),
                )?);
                ensure!(stamp(&unix::fstat(&child)?) == stamp(&stat), MISMATCH);
                prefix.push(b'/');
                self.check_dir(&child, prefix, token, admin)?;
            }
            prefix.truncate(start);
        }
        ensure!(stamp(&unix::fstat(dir)?) == before, MISMATCH);
        Ok(())
    }
    pub(super) async fn recheck(self, other: Checkout, token: Cancellation) -> Result<()> {
        self.recheck_at(other, token, false).await
    }
    pub(super) async fn recheck_at(
        mut self,
        other: Checkout,
        token: Cancellation,
        admin: bool,
    ) -> Result<()> {
        tokio::task::spawn_blocking(move || {
            verify(&other)?;
            let dir = fs::File::from(unix::open(
                if admin {
                    &other.git_dir.canonical
                } else {
                    &other.root.canonical
                },
                READ | OFlags::DIRECTORY,
                Mode::empty(),
            )?);
            ensure!(
                self.0.remove(&Vec::new()) == Some(stamp(&unix::fstat(&dir)?)),
                MISMATCH
            );
            self.check_dir(&dir, &mut Vec::new(), &token, admin)?;
            ensure!(self.0.is_empty(), MISMATCH);
            verify(&other)
        })
        .await?
    }
}

/// Open each component relative to its parent descriptor. Never walk a link
/// or inspect an untracked subtree. Include dotfiles and empty directories.
fn walk(
    dir: &fs::File,
    prefix: &mut Vec<u8>,
    expected: &mut Files,
    stamps: &mut Stamps,
    block: &mut [u8],
    token: &Cancellation,
    depth: usize,
) -> Result<usize> {
    ensure!(depth < 256, "Worktree is too deep to verify safely.");
    let mut seen = 0;
    for entry in Dir::read_from(dir)? {
        ensure!(!token.canceled(), "Canceled");
        let entry = entry?;
        let name = entry.file_name();
        let bytes = name.to_bytes();
        if matches!(bytes, b"." | b"..") {
            continue;
        }
        let stat = unix::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let kind = FileType::from_raw_mode(stat.st_mode);
        let start = prefix.len();
        prefix.extend_from_slice(bytes);
        ensure!(
            stamps.0.insert(prefix.clone(), stamp(&stat)).is_none(),
            MISMATCH
        );
        if depth == 0 && bytes == b".git" {
            ensure!(
                kind == FileType::RegularFile,
                "Invalid linked checkout pointer."
            );
            prefix.truncate(start);
            continue;
        }
        let path = RepoPath::new(prefix).context(MISMATCH)?;
        match kind {
            FileType::Directory => {
                prefix.push(b'/');
                // RepoPath ordering compares literal bytes. A child of this
                // directory must occur before the next unrelated prefix.
                let mut first_child = prefix.clone();
                first_child.push(1);
                let lower = RepoPath::new(&first_child).context(MISMATCH)?;
                ensure!(
                    expected
                        .range(lower..)
                        .next()
                        .is_some_and(|(p, _)| p.bytes().starts_with(prefix.as_slice())),
                    MISMATCH
                );
                let child = fs::File::from(unix::openat(
                    dir,
                    name,
                    READ | OFlags::DIRECTORY,
                    Mode::empty(),
                )?);
                ensure!(child.metadata()?.dev() == dir.metadata()?.dev(), MISMATCH);
                seen += walk(&child, prefix, expected, stamps, block, token, depth + 1)?;
            }
            FileType::Symlink => {
                let blob = expected.remove(&path).context(MISMATCH)?;
                ensure!(
                    blob.mode == 0o120000
                        && blake3::hash(unix::readlinkat(dir, name, Vec::new())?.as_bytes())
                            == blob.digest,
                    MISMATCH
                );
                seen += 1;
            }
            FileType::RegularFile => {
                let blob = expected.remove(&path).context(MISMATCH)?;
                let mut file = fs::File::from(unix::openat(dir, name, READ, Mode::empty())?);
                let meta = file.metadata()?;
                let mode = if meta.mode() & 0o100 != 0 {
                    0o100755
                } else {
                    0o100644
                };
                ensure!(
                    meta.is_file() && blob.mode == mode && blob.size == meta.len(),
                    MISMATCH
                );
                let mut hash = blake3::Hasher::new();
                loop {
                    ensure!(!token.canceled(), "Canceled");
                    let n = file.read(block)?;
                    if n == 0 {
                        break;
                    }
                    hash.update(&block[..n]);
                }
                ensure!(hash.finalize() == blob.digest, MISMATCH);
                seen += 1;
            }
            _ => bail!(MISMATCH),
        }
        prefix.truncate(start);
    }
    Ok(seen)
}

pub(crate) const PRIVATE: &str =
    "Removal blocked. Inspect this worktree’s private Git files, locks and saved commit message.";

// Git deletes $GIT_COMMON_DIR/worktrees/<id> recursively, even when
// status reports a clean checkout. Only visit the known layout. In
// particular, never descend into custom refs or follow a link.
fn admin_dir(
    dir: &fs::File,
    prefix: &[u8],
    stamps: &mut Stamps,
    message: &mut Option<Vec<u8>>,
) -> Result<()> {
    let before = unix::fstat(dir)?;
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let path = [prefix, name.to_bytes()].concat();
        let stat = unix::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
        ensure!(
            before.st_dev == stat.st_dev && stamps.0.insert(path.clone(), stamp(&stat)).is_none(),
            PRIVATE
        );
        let kind = FileType::from_raw_mode(stat.st_mode);
        match path.as_slice() {
            b"refs" | b"logs" | b"logs/refs" => {
                ensure!(kind == FileType::Directory, PRIVATE);
                let child = fs::File::from(unix::openat(
                    dir,
                    name,
                    READ | OFlags::DIRECTORY,
                    Mode::empty(),
                )?);
                ensure!(stamp(&unix::fstat(&child)?) == stamp(&stat), PRIVATE);
                admin_dir(&child, &[path.as_slice(), b"/"].concat(), stamps, message)?;
            }
            b"HEAD" | b"commondir" | b"gitdir" | b"index" | b"logs/HEAD" | b"FETCH_HEAD"
            | b"ORIG_HEAD" | b"COMMIT_EDITMSG" => {
                ensure!(kind == FileType::RegularFile && stat.st_nlink == 1, PRIVATE);
                if matches!(path.as_slice(), b"ORIG_HEAD" | b"COMMIT_EDITMSG") {
                    let file = fs::File::from(unix::openat(dir, name, READ, Mode::empty())?);
                    ensure!(stamp(&unix::fstat(&file)?) == stamp(&stat), PRIVATE);
                    let mut body = Vec::new();
                    file.take(MIB as u64 + 1).read_to_end(&mut body)?;
                    ensure!(body.len() <= MIB, PRIVATE);
                    if path == b"ORIG_HEAD" {
                        ensure!(Oid::parse(body.trim_ascii_end()).is_some(), PRIVATE);
                    } else {
                        *message = Some(body);
                    }
                }
            }
            // Reftable keeps HEAD and its log here. Git checks for other refs.
            b"reftable" => {
                ensure!(kind == FileType::Directory, PRIVATE);
                let flags = READ | OFlags::DIRECTORY;
                let tables = fs::File::from(unix::openat(dir, name, flags, Mode::empty())?);
                for table in Dir::read_from(&tables)? {
                    let table = table?;
                    let name = table.file_name();
                    if matches!(name.to_bytes(), b"." | b"..") {
                        continue;
                    }
                    let stat = unix::statat(&tables, name, AtFlags::SYMLINK_NOFOLLOW)?;
                    ensure!(
                        FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
                            && (name.to_bytes() == b"tables.list"
                                || name.to_bytes().ends_with(b".ref")),
                        PRIVATE
                    );
                    let path = [path.as_slice(), b"/", name.to_bytes()].concat();
                    stamps.0.insert(path, stamp(&stat));
                }
            }
            // A placeholder for tools that expect loose refs.
            b"refs/heads" => {
                ensure!(
                    kind == FileType::RegularFile && stamps.0.contains_key(b"refs".as_slice()),
                    PRIVATE
                );
            }
            // The watcher ends once the worktree is gone.
            b"fsmonitor--daemon" => {
                ensure!(kind == FileType::Directory, PRIVATE);
                stamps.0.remove(&path);
            }
            b"fsmonitor--daemon.ipc" => {
                ensure!(kind == FileType::Socket, PRIVATE);
                stamps.0.remove(&path);
            }
            _ => bail!(PRIVATE),
        }
    }
    ensure!(stamp(&unix::fstat(dir)?) == stamp(&before), PRIVATE);
    Ok(())
}

pub(crate) async fn administration(
    git: &Runner,
    other: &Checkout,
    branch: &[u8],
    tip: &Oid,
    token: &Cancellation,
) -> Result<Stamps> {
    let repo = other.clone();
    let tables = other.common.canonical.join("reftable").is_dir();
    let head = if tables {
        let now = git
            .read(&other.root.canonical, &["symbolic-ref", "HEAD"], token)
            .await?;
        let private = [
            "for-each-ref",
            "--count=1",
            "--format=%(refname)",
            "refs/worktree",
            "refs/bisect",
            "refs/rewritten",
        ];
        ensure!(
            now.trim_ascii_end() == [b"refs/heads/".as_slice(), branch].concat()
                && git
                    .read(&other.root.canonical, &private, token)
                    .await?
                    .is_empty(),
            PRIVATE
        );
        b"ref: refs/heads/.invalid\n".to_vec()
    } else {
        [b"ref: refs/heads/".as_slice(), branch, b"\n"].concat()
    };
    let (stamps, message) = tokio::task::spawn_blocking(move || -> Result<_> {
        verify(&repo)?;
        let admin = &repo.git_dir.canonical;
        ensure!(
            admin.parent() == Some(repo.common.canonical.join("worktrees").as_path()),
            PRIVATE
        );
        let dir = fs::File::from(unix::open(admin, READ | OFlags::DIRECTORY, Mode::empty())?);
        let meta = dir.metadata()?;
        ensure!(
            meta.dev() == repo.git_dir.device && meta.ino() == repo.git_dir.inode,
            PRIVATE
        );
        let mut stamps = Stamps::default();
        stamps.0.insert(Vec::new(), stamp(&unix::fstat(&dir)?));
        let mut message = None;
        admin_dir(&dir, b"", &mut stamps, &mut message)?;
        for file in ["HEAD", "commondir", "gitdir", "index"] {
            ensure!(stamps.0.contains_key(file.as_bytes()), PRIVATE);
        }
        let file = fs::File::from(unix::openat(&dir, "HEAD", READ, Mode::empty())?);
        let mut contents = Vec::new();
        file.take(head.len() as u64 + 1)
            .read_to_end(&mut contents)?;
        ensure!(
            // HEAD can spell the branch differently. The caller has checked
            // which one it is.
            crate::aliases::same(&contents, &head)
                && crate::pointer(&admin.join("gitdir"), b"")?.canonicalize()?
                    == repo.root.canonical.join(".git"),
            PRIVATE
        );
        Ok((stamps, message))
    })
    .await??;
    // A failed commit can leave the only copy of a message here.
    if let Some(message) = message {
        let commit = git
            .read(
                &other.root.canonical,
                &["--no-replace-objects", "cat-file", "commit", tip.full()],
                token,
            )
            .await?;
        let start = commit
            .windows(2)
            .position(|w| w == b"\n\n")
            .context(PRIVATE)?
            + 2;
        ensure!(message == commit[start..], PRIVATE);
    }
    Ok(stamps)
}

impl Transaction<'_> {
    pub(super) async fn exact_checkout(
        &self,
        other: &Checkout,
        tip: &Oid,
        tracked: &[u8],
    ) -> Result<Stamps> {
        let mut expected = manifest(
            &self
                .read(&[
                    "--no-replace-objects",
                    "ls-tree",
                    "-rz",
                    "--full-tree",
                    tip.full(),
                ])
                .await?,
        )?;
        verify_index(&expected, tracked)?;
        let mut input = Vec::new();
        for blob in expected.values() {
            input.extend_from_slice(blob.id.full().as_bytes());
            input.push(b'\n');
        }
        if !input.is_empty() {
            let mut stream = Batch::new(&mut expected);
            self.git
                .stream_blobs(self.root(), &input, &self.token, &mut |chunk| {
                    stream.feed(chunk)
                })
                .await?;
            stream.finish()?;
        }
        let other = other.clone();
        let token = self.token.clone();
        tokio::task::spawn_blocking(move || {
            verify(&other)?;
            let root = fs::File::from(unix::open(
                &other.root.canonical,
                READ | OFlags::DIRECTORY,
                Mode::empty(),
            )?);
            let meta = root.metadata()?;
            let mut stamps = Stamps::default();
            stamps.0.insert(Vec::new(), stamp(&unix::fstat(&root)?));
            ensure!(
                meta.dev() == other.root.device && meta.ino() == other.root.inode,
                MISMATCH
            );
            ensure!(
                {
                    let count = expected.len();
                    walk(
                        &root,
                        &mut Vec::new(),
                        &mut expected,
                        &mut stamps,
                        &mut vec![0; 65536],
                        &token,
                        0,
                    )? == count
                        && expected.is_empty()
                },
                MISMATCH
            );
            verify(&other)?;
            Ok(stamps)
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removal_requires_an_exact_stage_zero_index_in_raw_path_order() {
        for len in [40, 64] {
            let id = "a".repeat(len);
            let tree = manifest(format!("100755 blob {id}\ta\tb\n\0").as_bytes()).unwrap();
            let row = format!("H 100755 {id} 0\ta\tb\n\0");
            verify_index(&tree, row.as_bytes()).unwrap();
            for invalid in [
                String::new(),
                row.repeat(2),
                row.replace("H ", "h "),
                row.replace("H ", "S "),
                row.replace("755", "644"),
                row.replace(&id, &"b".repeat(len)),
                row.replace(" 0\t", " 3\t"),
                row.replace('\n', ""),
                row.replace('\0', ""),
            ] {
                assert!(verify_index(&tree, invalid.as_bytes()).is_err());
            }
        }
    }
    #[tokio::test]
    async fn recheck_catches_a_late_edit_or_new_file_before_removal() {
        let f = arbor_fixtures::Fixture::new("sha1");
        f.write("dir/file", "saved");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "base"]);
        f.git(&["worktree", "add", "-b", "peer", "../peer", "main"]);
        let other = crate::inspect(&f.root.parent().unwrap().join("peer")).unwrap();
        let token = Cancellation::default();
        let scan = || {
            let dir = fs::File::open(&other.root.canonical).unwrap();
            let mut stamps = Stamps::default();
            stamps
                .0
                .insert(Vec::new(), stamp(&unix::fstat(&dir).unwrap()));
            let mut files = manifest(&f.git(&["ls-tree", "-rz", "HEAD"])).unwrap();
            let file = files.values_mut().next().unwrap();
            file.size = 5;
            file.digest = blake3::hash(b"saved");
            walk(
                &dir,
                &mut Vec::new(),
                &mut files,
                &mut stamps,
                &mut [0; 2],
                &token,
                0,
            )
            .unwrap();
            stamps
        };
        scan().recheck(other.clone(), token.clone()).await.unwrap();
        let before = scan();
        let file = other.root.canonical.join("dir/file");
        fs::write(&file, "changed").unwrap();
        assert!(before.recheck(other.clone(), token.clone()).await.is_err());
        fs::write(&file, "saved").unwrap();
        let before = scan();
        fs::write(other.root.canonical.join("dir/.private"), "keep").unwrap();
        assert!(before.recheck(other.clone(), token.clone()).await.is_err());
    }

    #[test]
    fn branch_blobs_are_binary_safe_at_every_chunk_boundary() {
        for width in [40, 64] {
            let a = "a".repeat(width);
            let b = "b".repeat(width);
            let entries = format!("100644 blob {b}\tz\0");
            let tree = format!("{entries}100755 blob {a}\tdir/x\n\t\0");
            let stream = format!("{a} blob 0\n\n{b} blob 5\n\0a\n\nb\n");
            for split in 0..=stream.len() {
                let mut files = manifest(tree.as_bytes()).unwrap();
                let mut batch = Batch::new(&mut files);
                batch.feed(&stream.as_bytes()[..split]).unwrap();
                batch.feed(&stream.as_bytes()[split..]).unwrap();
                batch.finish().unwrap();
                let mut files = files.values();
                assert_eq!(files.next().unwrap().digest, blake3::hash(b""));
                let second = files.next().unwrap();
                assert_eq!(second.size, 5);
                assert_eq!(second.digest, blake3::hash(b"\0a\n\nb"));
            }
        }
    }
    #[test]
    fn ambiguous_missing_or_incomplete_branch_data_stops_removal() {
        let id = "a".repeat(40);
        let tree = format!("100644 blob {id}\tx\0");
        assert!(manifest(tree.repeat(2).as_bytes()).is_err());
        assert!(manifest(tree.trim_end_matches('\0').as_bytes()).is_err());
        for bad in [
            format!("{id} missing\n"),
            format!("{} blob 0\n\n", "b".repeat(40)),
            format!("{id} tree 0\n\n"),
            format!("{id} blob 3\nab"),
            format!("{id} blob 3\nabc"),
            format!("{id} blob 3\nabc!"),
            format!("{id} blob 0\n\n{id} blob 0\n\n"),
            format!("{id} blob {}\n", "9".repeat(128)),
            String::new(),
        ] {
            let mut files = manifest(tree.as_bytes()).unwrap();
            let mut batch = Batch::new(&mut files);
            assert!(
                batch
                    .feed(bad.as_bytes())
                    .and_then(|_| batch.finish())
                    .is_err()
            );
        }
    }
}
