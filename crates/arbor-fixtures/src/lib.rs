#![forbid(unsafe_code)]
//! Disposable, isolated repositories. Never inherit a developer's Git overrides.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub mod scale;

pub struct Fixture {
    home: tempfile::TempDir,
    pub root: PathBuf,
}

impl Fixture {
    pub fn new(format: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("atlas");
        fs::create_dir(&root).unwrap();
        let fixture = Self { home, root };
        fixture.git(&["init", "-b", "main", &format!("--object-format={format}")]);
        fixture.git(&["config", "user.name", "Jamie Lee"]);
        fixture.git(&["config", "user.email", "jamie@example.invalid"]);
        fixture
    }
    pub fn home(&self) -> &Path {
        self.home.path()
    }
    /// Create a key and allowed-signers file in this fixture's private home.
    pub fn configure_ssh_signer(&self) {
        let home = self.home();
        let key = home.join("fixture signer");
        let signers = home.join("fixture principals");
        let status = std::process::Command::new("/usr/bin/ssh-keygen")
            .env_clear()
            .env("HOME", home)
            .current_dir(home)
            .args(["-q", "-t", "ed25519", "-C", "fixture", "-N", "", "-f"])
            .arg(&key)
            .status()
            .expect("Install OpenSSH to run the signed commit fixture");
        assert!(status.success());
        let public = fs::read_to_string(key.with_extension("pub")).unwrap();
        fs::write(&signers, format!("jamie@example.invalid {public}")).unwrap();
        for (name, value) in [
            ("gpg.format", "ssh"),
            ("user.signingKey", key.to_str().unwrap()),
            ("gpg.ssh.allowedSignersFile", signers.to_str().unwrap()),
            ("commit.gpgSign", "true"),
        ] {
            self.git(&["config", "--local", name, value]);
        }
    }

    /// Give each test its own script data but always exec the immutable
    /// launcher. Git's argv and the per-fixture HOME remain unchanged.
    pub fn git_script(&self, script: impl AsRef<[u8]>) -> PathBuf {
        fs::write(self.home().join(".arbor-fixture-command"), script).unwrap();
        Self::launcher()
    }
    pub fn launcher() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixture-git.sh")
    }
    pub fn command(&self) -> Command {
        let mut cmd = Command::new("/usr/bin/git");
        cmd.current_dir(&self.root)
            .env_clear()
            .env("HOME", self.home())
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
            .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
            .env("LC_ALL", "C");
        cmd
    }
    pub fn git(&self, args: &[&str]) -> Vec<u8> {
        let out = self.command().args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }
    pub fn write(&self, path: &str, bytes: impl AsRef<[u8]>) {
        let file = self.root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, bytes).unwrap();
    }
    /// The two oldest revisions are deliberately outside the clone. A
    /// separate local root checks that boundary labels are per commit.
    pub fn shallow(format: &str) -> Self {
        let mut f = Self::new(format);
        for (subject, text) in [
            ("Start Atlas", "Atlas\n"),
            ("Document workspace", "Atlas\nWorkspace\n"),
            ("Add retry settings", "Atlas\nWorkspace\nRetries\n"),
            (
                "Describe timeout behavior",
                "Atlas\nWorkspace\nRetries\nTimeouts\n",
            ),
        ] {
            f.write("README.md", text);
            f.git(&["add", "README.md"]);
            if subject == "Add retry settings" {
                f.git(&[
                    "commit",
                    "-m",
                    subject,
                    "-m",
                    "Use exponential backoff for transient network failures.",
                ]);
            } else {
                f.git(&["commit", "-m", subject]);
            }
        }
        let dest = f.home().join("client");
        f.git(&[
            "clone",
            "--no-local",
            "--depth=2",
            "--",
            f.root.to_str().unwrap(),
            dest.to_str().unwrap(),
        ]);
        f.root = dest;
        f.git(&["config", "user.name", "Jamie Lee"]);
        f.git(&["config", "user.email", "jamie@example.invalid"]);
        let independent = f.git(&["commit-tree", "HEAD^{tree}", "-m", "Start offline notes"]);
        f.git(&[
            "update-ref",
            "refs/heads/notes",
            std::str::from_utf8(independent.trim_ascii()).unwrap(),
        ]);
        f
    }
    pub fn linear() -> Self {
        let f = Self::new("sha1");
        f.write("base", "original\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "Initial version"]);
        f.git(&["switch", "-c", "demo/plan"]);
        for (path, subject) in [
            ("retry.rs", "Cap retry delay"),
            ("logging.rs", "Trace failed requests"),
            ("tests.rs", "Cover timeout boundaries"),
            ("README.md", "Document client options"),
        ] {
            f.write(path, subject);
            f.git(&["add", "-A"]);
            f.git(&[
                "commit",
                "-m",
                subject,
                "-m",
                "Part of the retry policy update.",
            ]);
        }
        f.git(&["switch", "main"]);
        f.write("client.rs", "client\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "Update main"]);
        f.git(&["switch", "demo/plan"]);
        f
    }
    pub fn conflicting() -> Self {
        Self::rebase_conflict(false)
    }
    pub fn rebase_conflict(future_output: bool) -> Self {
        let f = Self::new("sha1");
        let policy = |retries, timeout| {
            format!(
                "const MAX_DELAY: u64 = 30_000;\nconst BASE_DELAY: u64 = 250;\nconst MAX_RETRIES: u64 = {retries};\n\npub struct RetryPolicy {{\n    pub enabled: bool,\n    pub timeout_ms: u64,\n}}\n\nimpl Default for RetryPolicy {{\n    fn default() -> Self {{\n        Self {{\n            enabled: true,\n            timeout_ms: {timeout},\n        }}\n    }}\n}}\n"
            )
        };
        let file = "src/http/retry.rs";
        f.write(file, policy(4, 100));
        f.git(&["add", file]);
        f.git(&["commit", "-m", "Initial retry policy"]);
        f.git(&["switch", "-c", "fix/retry-cap"]);
        f.write(file, policy(8, 800));
        f.git(&["commit", "-am", "Raise retry limit"]);
        if future_output {
            f.write(".git/info/exclude", "/build/\n");
            f.write("build/retry.json", "tracked retry policy\n");
            f.git(&["add", "-f", "build/retry.json"]);
            f.git(&["commit", "-m", "Track retry policy"]);
        }
        f.git(&["switch", "main"]);
        f.write(file, policy(6, 600));
        f.git(&["commit", "-am", "Change defaults"]);
        f.git(&["switch", "fix/retry-cap"]);
        let out = f.command().args(["rebase", "main"]).output().unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(!f.git(&["ls-files", "-u"]).is_empty());
        if future_output {
            f.write("build/retry.json", "local build output\n");
        }
        f
    }
    pub fn mixed(format: &str) -> Self {
        let f = Self::new(format);
        f.write("src/http/retry.rs", "delay = base * factor\nlog = false\n");
        f.write("tests/retry_test.rs", "test first_delay\n");
        f.write("README.md", "Atlas\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "Initial retry policy"]);
        f.git(&["switch", "-c", "fix/retry-cap"]);
        f.write(
            "src/http/retry.rs",
            "delay = min(base * factor, cap)\nlog = false\n",
        );
        f.write(
            "tests/retry_test.rs",
            "test first_delay\ntest capped_delay\n",
        );
        f.git(&["add", "-A"]);
        f.write(
            "src/http/retry.rs",
            "delay = min(base * factor, cap)\nlog = true\n",
        );
        f.write("README.md", "Atlas draft\n");
        f.write("fixtures/trace.json", "{}\n");
        f
    }
    pub fn persist(self) -> PathBuf {
        let _ = self.home.keep();
        self.root
    }
}

impl Fixture {
    /// An independent graph with equal timestamps, a renamed file, a long
    /// branch, a three-parent merge and two incomparable merge bases.
    pub fn add_graph(&self) {
        use std::{io::Write, process::Stdio};
        let mut child = self
            .command()
            .args(["fast-import", "--quiet"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stream = child.stdin.take().unwrap();
        let mut append = |n: usize, parents: &[usize]| {
            let label = format!("Retry sample {n}");
            writeln!(stream,"commit refs/heads/history-{n}\nmark :{n}\nauthor Sam Rivera <sam@example.invalid> 1600000000 +0000\ncommitter Jamie Lee <jamie@example.invalid> 1600000000 +0000\ndata {}\n{label}",label.len()).unwrap();
            for (i, p) in parents.iter().enumerate() {
                writeln!(stream, "{} :{p}", if i == 0 { "from" } else { "merge" }).unwrap()
            }
            if n == 220 {
                writeln!(stream, "R before.txt after.txt").unwrap()
            } else {
                let path = if n > 220 { "after.txt" } else { "before.txt" };
                writeln!(
                    stream,
                    "M 100644 inline {path}\ndata {}\n{label}",
                    label.len()
                )
                .unwrap();
            }
            writeln!(stream).unwrap();
        };
        append(1, &[]);
        for n in 2..=245 {
            append(n, &[n - 1]);
        }
        append(246, &[1]);
        append(247, &[1]);
        append(248, &[245, 246, 247]);
        append(249, &[247, 246]);
        append(250, &[246, 247]);
        for n in 1..=247 {
            writeln!(stream, "reset refs/heads/history-{n}\n").unwrap();
        }
        writeln!(stream, "done").unwrap();
        drop(stream);
        assert!(child.wait().unwrap().success());
    }
}
