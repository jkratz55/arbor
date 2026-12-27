#![forbid(unsafe_code)]
//! Real system Git, real loopback protocols, synthetic credentials only.
//! Both servers live inside the test runtime and serve just one temporary repo.
use anyhow::{Context, Result, ensure};
use arbor_app::{
    Cancellation,
    operations::{Action, GitWrite, Journal, Plan, Transfer},
};
use arbor_domain::{Checkout, Oid};
use arbor_fixtures::Fixture;
use arbor_git::Runner;
use arbor_store::Database;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};

mod https;
mod ssh;

struct Lab {
    f: Fixture,
    git: Runner,
    db: Arc<Database>,
    backend: Backend,
}

#[derive(Clone)]
struct Backend {
    home: PathBuf,
    reads: Arc<AtomicUsize>,
    writes: Arc<AtomicUsize>,
    denied: Arc<AtomicBool>,
    redirect: Arc<AtomicBool>,
    redirect_push: Arc<AtomicBool>,
    followed: Arc<AtomicUsize>,
    lose_reply: Arc<AtomicBool>,
}

impl Backend {
    fn git(&self) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new("/usr/bin/git");
        cmd.env_clear()
            .current_dir(&self.home)
            .env("HOME", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C")
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        cmd
    }
    fn counts(&self) -> (usize, usize) {
        (self.reads.load(SeqCst), self.writes.load(SeqCst))
    }
}

fn script(path: &Path, body: &str) -> Result<()> {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

impl Lab {
    fn new() -> Result<Self> {
        let f = Fixture::new("sha1");
        f.write("readme", "initial\n");
        f.git(&["add", "readme"]);
        f.git(&["commit", "-m", "initial"]);
        f.git(&["clone", "--bare", ".", "../project.git"]);
        let home = f.home().canonicalize()?;
        // Keep Runner's production protocol list, config, SSH socket forwarding
        // and non-interactive prompt policy. Omit machine-wide Git helpers.
        let wrapper = home.join("git-isolated");
        script(
            &wrapper,
            r#"export GIT_CONFIG_NOSYSTEM=1
for arg in "$@"; do
    if [ "$arg" = push ]; then echo push >> "$HOME/push-starts"; break; fi
done
exec /usr/bin/git "$@""#,
        )?;
        let git = Runner::new(wrapper, home.clone())?;
        let db = Arc::new(Database::open(&home.join("db"))?);
        Ok(Self {
            f,
            git,
            db,
            backend: Backend {
                home,
                reads: Default::default(),
                writes: Default::default(),
                denied: Default::default(),
                redirect: Default::default(),
                redirect_push: Default::default(),
                followed: Default::default(),
                lose_reply: Default::default(),
            },
        })
    }
    fn config(&self, key: &str, value: &str) {
        self.f.git(&["config", "--global", key, value]);
    }
    async fn clone_to(&self, url: &str, name: &str) -> Result<Arc<Checkout>> {
        Ok(Arc::new(
            self.git
                .setup(
                    &self.backend.home.join(name),
                    Some(url),
                    "main",
                    false,
                    &Cancellation::default(),
                )
                .await?,
        ))
    }
    async fn refused(&self, url: &str, name: &str, expected: &str) -> Result<()> {
        let before = self.backend.counts();
        let failure = self.clone_to(url, name).await.unwrap_err().to_string();
        self.check_redaction(&failure, url)?;
        ensure!(
            failure.contains(expected),
            "Expected {expected} for {name}, got {failure}"
        );
        ensure!(
            self.backend.counts() == before,
            "A denied clone reached the backend"
        );
        let folder = self.backend.home.join(name);
        ensure!(
            folder.is_dir() && !folder.join("readme").exists(),
            "Inspect partial destination"
        );
        println!("Checked {name} and retained destination");
        Ok(())
    }
    fn check_redaction(&self, text: &str, url: &str) -> Result<()> {
        ensure!(
            !text.contains(self.backend.home.to_str().unwrap()),
            "Unexpected local path in user-facing result"
        );
        Self::check_remote_data(text, url)
    }
    fn check_remote_data(text: &str, url: &str) -> Result<()> {
        for secret in [
            "local-only-fixture",
            "YXJib3I6bG9jYWwtb25seS1maXh0dXJl",
            "helper-output-sentinel",
            url,
            "127.0.0.1",
        ] {
            ensure!(
                !text.contains(secret),
                "Sensitive fixture text appeared in output"
            );
        }
        Ok(())
    }
    fn remote_tip(&self) -> Oid {
        Oid::parse(
            self.f
                .git(&["-C", "../project.git", "rev-parse", "refs/heads/main"])
                .trim_ascii(),
        )
        .unwrap()
    }
    async fn cycle(&self, url: &str) -> Result<()> {
        let repo = self.clone_to(url, "client").await?;
        ensure!(
            fs::read(repo.root.canonical.join("readme"))? == b"initial\n",
            "Clone bytes"
        );
        let first = self.remote_tip();
        let before = self.backend.counts();
        ensure!(before.0 > 0 && before.1 == 0, "Unexpected clone traffic");
        self.f.git(&[
            "-C",
            "../client",
            "-c",
            "user.name=Arbor",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "client change",
        ]);
        let token = Cancellation::default();
        let state = Arc::new(self.git.snapshot(repo.clone(), &token).await?);
        let tip = state
            .status
            .head
            .as_ref()
            .and_then(|h| h.oid())
            .unwrap()
            .clone();
        ensure!(tip != first, "Expected new commit");
        let plan = self
            .git
            .prepare(&state, Transfer::Push, "origin", &token)
            .await?;
        ensure!(
            plan.url == url && plan.target == "main" && plan.previous.as_ref() == Some(&first),
            "Push preview"
        );
        ensure!(
            self.backend.counts() == before,
            "Preview contacted the remote"
        );
        let receipt = self
            .git
            .execute(
                Plan::new(state.clone(), Action::Transfer(plan)),
                self.db.clone(),
            )
            .await?;
        ensure!(
            receipt.verified && self.remote_tip() == tip,
            "Server did not receive approved commit"
        );
        ensure!(
            self.backend.counts().1 == 1,
            "Expected precisely one receive-pack"
        );
        self.check_redaction(&receipt.summary, url)?;
        let observed = self
            .git
            .observe_push_ref(&state, "origin", url, "refs/heads/main", &token)
            .await?;
        ensure!(observed.as_ref() == Some(&tip), "Observed wrong ref");
        self.f.git(&["pull", "--ff-only", "../project.git", "main"]);
        self.f.write("readme", "peer change\n");
        self.f.git(&["commit", "-am", "peer"]);
        self.f.git(&["push", "../project.git", "main"]);
        let state = Arc::new(self.git.snapshot(repo.clone(), &token).await?);
        let plan = self
            .git
            .prepare(&state, Transfer::Fetch, "origin", &token)
            .await?;
        let receipt = self
            .git
            .execute(
                Plan::new(state.clone(), Action::Transfer(plan)),
                self.db.clone(),
            )
            .await?;
        let after = Arc::new(self.git.snapshot(repo.clone(), &token).await?);
        ensure!(
            receipt.verified
                && after.status.divergence == Some((0, 1))
                && after.index == state.index
                && after.status.head == state.status.head,
            "Fetch changed checkout"
        );
        let plan = self
            .git
            .prepare(&after, Transfer::Pull, "origin", &token)
            .await?;
        let receipt = self
            .git
            .execute(Plan::new(after, Action::Transfer(plan)), self.db.clone())
            .await?;
        ensure!(
            receipt.verified && fs::read(repo.root.canonical.join("readme"))? == b"peer change\n",
            "Fast-forward bytes"
        );
        let state = Arc::new(self.git.snapshot(repo.clone(), &token).await?);
        ensure!(
            state.status.head.as_ref().and_then(|h| h.oid()) == Some(&self.remote_tip()),
            "Pull changed HEAD incorrectly"
        );
        let plan = self
            .git
            .prepare(&state, Transfer::Fetch, "origin", &token)
            .await?;
        self.backend.denied.store(true, SeqCst);
        let before = self.backend.counts();
        let err = self
            .git
            .execute(
                Plan::new(state.clone(), Action::Transfer(plan)),
                self.db.clone(),
            )
            .await
            .unwrap_err();
        self.check_redaction(&err.to_string(), url)?;
        ensure!(
            err.to_string().to_lowercase().contains("authenticat"),
            "Denied fetch needs an actionable message: {err}"
        );
        ensure!(
            self.backend.counts() == before
                && self.git.snapshot(repo.clone(), &token).await? == *state,
            "Denied fetch changed state"
        );
        let log = self.db.activity(&repo)?;
        ensure!(log.len() == 4, "Expected four journal entries");
        self.check_redaction(&format!("{log:?}"), url)?;
        for entry in fs::read_dir(self.backend.home.join("db"))? {
            let path = entry?.path();
            if path.is_file() {
                // Checkout identities in SQLite intentionally include their canonical path.
                Self::check_remote_data(&String::from_utf8_lossy(&fs::read(&path)?), url)?;
            }
        }
        println!(
            "Verified clone, offline push preview, push, remote check, fetch, pull, denied fetch and private journal"
        );
        Ok(())
    }
}

// Spawn a clean process before creating a runtime. Do not change global
// environment variables in a multi-threaded Rust test.
#[test]
fn authenticated_transports() -> Result<()> {
    if std::env::var_os("ARBOR_LOOPBACK_CHILD").is_none() {
        let agent_home = Fixture::new("sha1");
        let socket = agent_home.home().canonicalize()?.join("agent.sock");
        let status = Command::new("/usr/bin/ssh-agent")
            .arg("-a")
            .arg(&socket)
            .arg(std::env::current_exe()?)
            .env_clear()
            .env("HOME", agent_home.home())
            .env("PATH", "/usr/bin:/bin")
            .env("TMPDIR", std::env::temp_dir())
            .env("ARBOR_LOOPBACK_CHILD", &socket)
            .args(["--exact", "authenticated_transports", "--nocapture"])
            .status()?;
        ensure!(status.success(), "Transport fixture failed");
        return Ok(());
    }
    ensure!(
        std::env::var_os("SSH_AUTH_SOCK") == std::env::var_os("ARBOR_LOOPBACK_CHILD"),
        "Missing isolated agent"
    );
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(4)
        .build()?;
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(60), async {
            https::check().await.context("HTTPS")?;
            ssh::check().await.context("SSH")?;
            Ok::<(), anyhow::Error>(())
        })
        .await?
    })
}
