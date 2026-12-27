//! Moderator-only observations, independent of Arbor's view models.
use anyhow::{Context, Result, ensure};
use arbor_fixtures::Fixture;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

pub fn git(f: &Fixture, root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    ensure!(
        root.canonicalize()?.starts_with(f.home().canonicalize()?),
        "Checkout moved outside this attempt"
    );
    let output = f
        .command()
        .current_dir(root)
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "Git {} failed in the test checkout. Inspect the attempt before proceeding.",
        args[0]
    );
    Ok(output.stdout)
}
pub fn text(f: &Fixture, root: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(git(f, root, args)?)?
        .trim_end_matches('\n')
        .to_owned())
}
pub fn rev(f: &Fixture, name: &str) -> Result<String> {
    text(f, &f.root, &["rev-parse", "--verify", name])
}
pub fn heads(f: &Fixture, root: &Path) -> Result<BTreeMap<String, String>> {
    text(
        f,
        root,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/heads",
            "refs/tags",
        ],
    )?
    .lines()
    .map(|row| {
        let (name, id) = row.split_once(' ').context("Invalid ref listing")?;
        Ok((name.into(), id.into()))
    })
    .collect()
}

// Compare actual bytes, even for ignored and assume-unchanged paths. The
// moderator never needs to inspect a participant's file contents in a log.
type Disk = BTreeMap<PathBuf, (u32, blake3::Hash)>;
fn inventory(root: &Path) -> Result<Disk> {
    fn visit(dir: &Path, base: &Path, out: &mut Disk) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if dir == base && entry.file_name() == ".git" {
                continue;
            }
            let p = entry.path();
            let m = p.symlink_metadata()?;
            if m.is_dir() {
                visit(&p, base, out)?;
                continue;
            }
            ensure!(
                m.is_file() && m.len() <= 1024 * 1024 && out.len() < 100,
                "Unexpected file type, size or count"
            );
            out.insert(
                p.strip_prefix(base)?.to_owned(),
                (m.permissions().mode() & 0o777, blake3::hash(&fs::read(&p)?)),
            );
        }
        Ok(())
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files)?;
    Ok(files)
}

#[derive(Debug)]
pub struct State {
    pub branch: String,
    pub tip: String,
    pub index: Vec<u8>,
    disk: Disk,
}
impl State {
    pub fn disk_matches(&self, expected: &Self) -> bool {
        self.disk == expected.disk
    }
    pub fn read(f: &Fixture, root: &Path) -> Result<Self> {
        Ok(Self {
            branch: text(f, root, &["symbolic-ref", "--short", "HEAD"])?,
            tip: text(f, root, &["rev-parse", "HEAD"])?,
            index: git(f, root, &["ls-files", "-v", "--stage", "-z"])?,
            disk: inventory(root)?,
        })
    }
    pub fn check_files(&self, f: &Fixture, root: &Path) -> Result<()> {
        ensure!(
            self.disk == inventory(root)?,
            "Working files or permissions differ from the expected result"
        );
        ensure!(
            self.index == git(f, root, &["ls-files", "-v", "--stage", "-z"])?,
            "Index entries or flags differ"
        );
        ensure!(
            self.branch == text(f, root, &["symbolic-ref", "--short", "HEAD"])?,
            "Wrong branch or worktree"
        );
        let dir = PathBuf::from(text(f, root, &["rev-parse", "--absolute-git-dir"])?);
        for marker in [
            "rebase-merge",
            "rebase-apply",
            "MERGE_HEAD",
            "REVERT_HEAD",
            "CHERRY_PICK_HEAD",
            "sequencer",
            "index.lock",
        ] {
            ensure!(
                !dir.join(marker).try_exists()?,
                "Git operation or lock still present"
            );
        }
        Ok(())
    }
    pub fn unchanged(&self, f: &Fixture, root: &Path) -> Result<()> {
        self.check_files(f, root)?;
        ensure!(
            self.tip == text(f, root, &["rev-parse", "HEAD"])?,
            "HEAD changed"
        );
        Ok(())
    }
}

pub const AUDIT: &str = "#!/bin/sh\ncat >> study-receipts\n";

pub struct Server {
    refs: BTreeMap<String, String>,
    receipts: Vec<u8>,
    upstream: String,
}
impl Server {
    pub fn read(f: &Fixture, root: &Path) -> Result<Self> {
        let server = f.home().join("server.git");
        let path = server.canonicalize()?;
        for args in [
            vec!["remote", "get-url", "--all", "origin"],
            vec!["remote", "get-url", "--push", "--all", "origin"],
        ] {
            ensure!(
                Path::new(&text(f, root, &args)?) == path,
                "Unexpected study endpoint"
            );
        }
        ensure!(text(f, root, &["remote"])? == "origin", "Unexpected remote");
        let hook = server.join("hooks/post-receive");
        ensure!(
            fs::read_to_string(&hook)? == AUDIT
                && hook.metadata()?.permissions().mode() & 0o111 != 0,
            "Missing server audit hook"
        );
        let receipts = fs::read(server.join("study-receipts"))?;
        ensure!(!receipts.is_empty(), "Missing initial server update");
        Ok(Self {
            refs: heads(f, &server)?,
            receipts,
            upstream: text(
                f,
                root,
                &["rev-parse", "--symbolic-full-name", "@{upstream}"],
            )?,
        })
    }
    pub fn verify(&self, f: &Fixture, root: &Path) -> Result<()> {
        let now = Self::read(f, root)?;
        ensure!(
            self.upstream == now.upstream,
            "Tracking destination changed"
        );
        ensure!(
            self.refs == now.refs && self.receipts == now.receipts,
            "A remote ref was updated during the exercise"
        );
        Ok(())
    }
    pub fn peer_fetch(&self, f: &Fixture) -> Result<()> {
        let peer = f.home().join("peer");
        let path = f.home().join("server.git").canonicalize()?;
        git(
            f,
            &peer,
            &[
                "fetch",
                "--no-tags",
                path.to_str().context("Expected UTF-8 fixture")?,
                "+refs/heads/*:refs/remotes/observer/*",
            ],
        )?;
        for (name, id) in &self.refs {
            let short = name
                .strip_prefix("refs/heads/")
                .context("Unexpected server tag")?;
            ensure!(
                text(
                    f,
                    &peer,
                    &["rev-parse", &format!("refs/remotes/observer/{short}")]
                )? == *id,
                "Peer observed a different tip"
            );
        }
        Ok(())
    }
}
