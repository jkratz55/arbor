use anyhow::{Context, Result, bail, ensure};
use arbor_app::{Cancellation, operations::Lease};
mod child_lease;
mod index_input;
#[cfg(test)]
mod termination;
pub(crate) use index_input::IndexGuard;
use index_input::Input;
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::Semaphore,
};

#[derive(Debug)]
pub(crate) struct Limit;
impl std::fmt::Display for Limit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Git output exceeded the safe limit. Narrow the selection.")
    }
}
impl std::error::Error for Limit {}

/// A read ran out of time. A caller may still have a useful partial view.
#[derive(Debug)]
pub(crate) struct Timeout;
impl std::fmt::Display for Timeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Git read timed out. Refresh to try again.")
    }
}
impl std::error::Error for Timeout {}

/// Git keeps a branch and a folder of branches from sharing a name. Carries
/// only the two ref names, which Git printed in a fixed local message.
#[derive(Debug)]
pub(crate) struct RefBlocked {
    pub existing: String,
}
impl RefBlocked {
    fn find(diagnostics: &str) -> Option<Self> {
        let (before, _) = diagnostics.split_once("' exists; cannot create 'refs/")?;
        let (_, existing) = before.rsplit_once('\'')?;
        existing.starts_with("refs/").then(|| Self {
            existing: existing.to_owned(),
        })
    }
}
impl std::fmt::Display for RefBlocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} blocks another ref with the same prefix.",
            arbor_domain::display_bytes(self.existing.as_bytes())
        )
    }
}
impl std::error::Error for RefBlocked {}

/// Another fetch holds the name, or this disk cannot tell two branches apart.
#[derive(Debug)]
pub(crate) struct RefTaken {
    /// The lock file of another process is there.
    pub busy: bool,
}
impl std::fmt::Display for RefTaken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.busy {
            "Git could not update a tracking branch. Another fetch may be running. Try again when it finishes."
        } else {
            "Git could not update a tracking branch. Another fetch may have changed it, or an older tracking branch has the same letters. Refresh and check the remote branches before trying again."
        })
    }
}
impl std::error::Error for RefTaken {}

/// Git had an answer from the server and ended by itself. The reason is the
/// server's or Git's own, from the machine-readable report.
#[derive(Debug)]
pub(crate) struct PushRefused {
    pub reason: Option<String>,
}
impl std::fmt::Display for PushRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Git could not send this update.")
    }
}
impl std::error::Error for PushRefused {}
/// The flag, `from:to` and summary of each result in a push report. A hook can
/// print there as well.
pub(crate) fn push_results(report: &[u8]) -> impl Iterator<Item = (u8, &[u8], &[u8])> {
    report.split(|b| *b == b'\n').filter_map(|row| {
        let mut fields = row.split(|b| *b == b'\t');
        let ([flag], refs, summary) = (fields.next()?, fields.next()?, fields.next()?) else {
            return None;
        };
        let (_, to) = refs.split_at_checked(refs.iter().position(|b| *b == b':')? + 1)?;
        (b" +-*!=".contains(flag) && to.starts_with(b"refs/") && fields.next().is_none())
            .then_some((*flag, refs, summary))
    })
}
impl PushRefused {
    fn find(report: &[u8]) -> Self {
        let reason = push_results(report)
            .find(|(flag, ..)| *flag == b'!')
            .map(|(.., text)| {
                let text = arbor_domain::display_bytes(text.trim_ascii());
                text.chars().take(160).collect()
            });
        Self { reason }
    }
}

/// Every read can be canceled. These only bound one nobody is watching.
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    pub local: Duration,
    /// Walks whose cost grows with the checkout or the whole history.
    pub scan: Duration,
    /// Long enough to answer a credential prompt or touch a hardware key.
    pub network: Duration,
}
impl Limits {
    fn of(self, words: &[impl AsRef<OsStr>]) -> Duration {
        let word = |i: usize| words.get(i).and_then(|w| w.as_ref().to_str());
        match word(0) {
            Some("ls-remote") if word(1) != Some("--get-url") => self.network,
            Some(
                "status" | "ls-files" | "log" | "rev-list" | "blame" | "merge-tree" | "diff"
                | "diff-tree" | "hash-object" | "checkout-index",
            ) => self.scan,
            _ => self.local,
        }
    }
}
pub(crate) const MIB: usize = 1024 * 1024;
/// How much of Git's standard error is kept.
pub(crate) const DIAGNOSTICS: usize = 64 * 1024;
const LAST_DIAGNOSTICS: usize = 8 * 1024;
pub(crate) struct Output {
    pub bytes: Vec<u8>,
    pub code: Option<i32>,
    pub diagnostics: Vec<u8>,
}
impl Output {
    pub fn success(self) -> Result<Vec<u8>> {
        if self.code != Some(0) {
            // Arbitrary diagnostics can contain credentials or hook output.
            let hint = String::from_utf8_lossy(&self.diagnostics);
            if let Some(blocked) = RefBlocked::find(&hint) {
                return Err(blocked.into());
            }
            if hint.contains("error: failed to push some refs to ") {
                return Err(PushRefused::find(&self.bytes).into());
            }
            let denied = hint.contains("Permission denied");
            if !denied
                && [
                    "cannot lock ref 'refs/remotes/",
                    "cannot update the ref 'refs/remotes/",
                    "couldn't set 'refs/remotes/",
                ]
                .iter()
                .any(|text| hint.contains(text))
            {
                let busy = hint.contains(".lock': File exists");
                return Err(RefTaken { busy }.into());
            }
            let cause = if hint.contains("dubious ownership") {
                "Repository ownership is unsafe. Check ownership before opening."
            } else if hint.contains("index.lock") {
                "Index locked. Wait for the other Git operation."
            } else if hint.contains("not a git repository") {
                "This folder is not a Git repository."
            } else if hint.contains("lazy fetching disabled")
                || hint.contains("from promisor remote")
                || hint.contains("could not read") && hint.contains("blob")
                || hint.contains("unable to read")
                || hint.contains("bad object")
                || hint.contains("missing blob")
                || hint.contains("unable to find")
            {
                "Git object unavailable. Check repository integrity and fetch missing objects explicitly for a partial clone."
            } else if hint.contains("filter-process")
                || hint.contains("clean filter")
                || hint.contains("smudge filter")
            {
                "Git filter failed. Check the required tool and its configuration."
            } else if ["301", "302", "303", "307", "308"].iter().any(|code| {
                hint.contains(&format!("returned error: {code}"))
                    || hint.contains(&format!("HTTP {code}"))
            }) || hint.contains("unable to update url base from redirection")
            {
                "HTTPS redirect refused. Check the repository’s canonical clone URL and review the destination before retrying."
            } else if hint.contains("SSL certificate")
                || hint.contains("server certificate verification failed")
                || hint.contains("server verification failed: certificate")
                || hint.contains("SSL peer certificate")
                || hint.contains("certificate verify failed")
                || hint.contains("certificate subject name")
                || hint.contains("certificate has expired")
            {
                "HTTPS certificate verification failed. Check the server address, system clock and trusted certificates with your administrator."
            } else if hint.contains("Host key verification failed")
                || hint.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
            {
                "SSH host identity could not be verified. Confirm the server fingerprint with its administrator before reconnecting."
            } else if hint.contains("Permission denied (publickey") {
                "SSH authentication failed. Check your SSH agent and the account’s repository access."
            } else if hint.contains("could not read Username")
                || hint.contains("could not read Password")
                || hint.contains("terminal prompts disabled")
            {
                "Credentials unavailable. Configure a Git credential helper and authorize this host before retrying."
            } else if hint.contains("Could not resolve host")
                || hint.contains("Could not resolve hostname")
            {
                "Host unavailable. Check the server address and network connection."
            } else if hint.contains("Permission denied") {
                "Access denied. Check permissions."
            } else if hint.contains("Authentication failed") {
                "Authentication failed. Check Git credentials."
            } else {
                "Git could not complete the operation."
            };
            bail!(
                "{} (exit {})",
                cause,
                self.code.map_or_else(|| "signal".into(), |c| c.to_string())
            )
        }
        Ok(self.bytes)
    }
}

#[derive(Clone)]
pub struct Runner {
    executable: PathBuf,
    tool_path: std::ffi::OsString,
    pub(crate) editor: Option<(PathBuf, PathBuf)>,
    helper: Option<PathBuf>,
    // History reads use Git's configured view. Checkout operations and
    // recovery must follow the actual IDs in the index and stored commits.
    stored_objects: bool,
    staging_index: Option<PathBuf>,
    forecast_objects: Option<(PathBuf, PathBuf)>,
    home: PathBuf,
    pub(crate) history_order: Arc<crate::history::order::Cache>,
    pub(crate) limits: Limits,
    /// Checkouts whose untracked files could not be listed in time.
    pub(crate) untracked: Arc<crate::status::Skipped>,
    slots: Arc<Semaphore>,
    writers: Arc<Semaphore>,
    background: Arc<Semaphore>,
    leases: Vec<Arc<Lease>>,
    pub(crate) isolated: bool,
    /// Let a read save the file times it checked, like git status by itself.
    /// That can take as long as reading every file, so it has no time limit
    /// and leaves the places for ordinary reads alone. It can be canceled.
    pub(crate) saves_times: bool,
}

fn split_progress(row: &[u8], marker: u8) -> Option<(&[u8], &[u8])> {
    let index = row.iter().position(|b| *b == marker)?;
    Some((&row[..index], &row[index + 1..]))
}

// Accept only Git's numeric transfer counter and units. A remote phase
// or arbitrary helper output cannot supply text for the status strip.
fn transfer_amount(rest: &[u8]) -> Option<arbor_app::TransferAmount> {
    let (_, amount) = split_progress(rest, b',')?;
    let (number, tail) = split_progress(amount.trim_ascii_start(), b' ')?;
    let unit = ["bytes", "KiB", "MiB", "GiB", "TiB"]
        .into_iter()
        .find(|u| {
            tail.strip_prefix(u.as_bytes())
                .is_some_and(|after| after.is_empty() || matches!(after.first(), Some(b' ' | b',')))
        })?;
    let (whole, part) = split_progress(number, b'.').unwrap_or((number, b""));
    if !(1..=8).contains(&whole.len()) || !whole.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let fraction = match part {
        [] if !number.contains(&b'.') => 0,
        [a, b] if a.is_ascii_digit() && b.is_ascii_digit() => (a - b'0') * 10 + (b - b'0'),
        _ => return None,
    };
    let n = std::str::from_utf8(whole).ok()?.parse::<u64>().ok()?;
    Some(arbor_app::TransferAmount {
        hundredths: n * 100 + u64::from(fraction),
        unit,
    })
}

#[derive(Default)]
struct ProgressReader {
    prefix: Vec<u8>,
}

impl ProgressReader {
    fn update(&mut self, bytes: &[u8], token: &Cancellation) {
        for chunk in bytes.split_inclusive(|b| matches!(b, b'\r' | b'\n')) {
            let n = chunk.len().min(96 - self.prefix.len());
            self.prefix.extend_from_slice(&chunk[..n]);
            if !matches!(chunk.last(), Some(b'\r' | b'\n')) {
                continue;
            }
            let row = self
                .prefix
                .strip_prefix(b"remote: ")
                .unwrap_or(&self.prefix);
            if let Some((stage, rest)) = split_progress(row, b':')
                && let Some((percent, _)) = split_progress(rest.trim_ascii(), b'%')
                && !percent.is_empty()
                && percent.len() <= 3
                && percent.iter().all(u8::is_ascii_digit)
                && let Some(phase) = [
                    "Counting objects",
                    "Compressing objects",
                    "Receiving objects",
                    "Resolving deltas",
                    "Writing objects",
                    "Updating files",
                    "Checking out files",
                    "Filtering content",
                ]
                .into_iter()
                .find(|name| name.as_bytes() == stage)
                && let Ok(percent @ 0..=100) = std::str::from_utf8(percent)
                    .unwrap_or_default()
                    .parse::<u8>()
            {
                let amount = if matches!(phase, "Receiving objects" | "Writing objects")
                    && !self.prefix.starts_with(b"remote: ")
                {
                    transfer_amount(rest)
                } else {
                    None
                };
                token.report(arbor_app::TransferProgress {
                    phase,
                    percent: Some(percent),
                    amount,
                });
            }
            self.prefix.clear();
        }
    }
}

type Consumer<'a> = &'a mut (dyn FnMut(&[u8]) -> Result<()> + Send);
enum WorkingDirectory<'a> {
    Absolute(&'a Path),
    Setup(&'a std::fs::File),
}

enum Destination<'a> {
    Buffered(usize),
    /// Standard error. Git says why it failed at the end, perhaps after a long
    /// log of a hook, so the last part is kept as well.
    Diagnostics,
    // Named fetch and push commands need the effective URL separately.
    Transfer(usize, &'a str),
    Streaming(usize, Consumer<'a>),
}

/// Git exports --literal-pathspecs to every descendant. A hook which selects
/// files with a pattern would then match nothing and pass, and Git's own stash
/// cleanup fails after its reset. Limit it to commands which receive raw
/// repository paths from Arbor, never to one that runs a commit or push hook.
fn takes_paths(verb: Option<&str>) -> bool {
    matches!(
        verb,
        Some(
            "add"
                | "blame"
                | "diff"
                | "diff-tree"
                | "log"
                | "ls-files"
                | "ls-tree"
                | "restore"
                | "rev-list"
        )
    )
}

/// The command and its own arguments, after any options for Git itself.
fn subcommand<T: AsRef<OsStr>>(args: &[T]) -> &[T] {
    let mut start = 0;
    while let Some(word) = args.get(start) {
        match word.as_ref().to_str() {
            Some("-c" | "--work-tree") => start += 2,
            Some(option) if option.starts_with('-') => start += 1,
            _ => break,
        }
    }
    args.get(start..).unwrap_or_default()
}

/// Interrupt like Ctrl-C first. Hook managers restore edits they set aside
/// on SIGINT, often after Git itself has exited, and may ignore SIGTERM.
const STOP: [(Signal, Duration); 2] = [
    (Signal::SIGINT, Duration::from_secs(5)),
    (Signal::SIGTERM, Duration::from_secs(2)),
];

/// Wait for the whole process group, not just Git. Keep draining both pipes
/// while it winds down, since a closed one can kill a hook as it reports.
async fn stop_writer(
    io: &mut (impl Future + Unpin),
    mut finished: bool,
    group: Pid,
    steps: [(Signal, Duration); 2],
) {
    for (signal, grace) in steps {
        let _ = killpg(group, signal);
        let quiet = tokio::time::timeout(grace, async {
            if !finished {
                let _ = (&mut *io).await;
                finished = true;
            }
            // An error means no process remains that a signal could reach.
            while killpg(group, None).is_ok() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        if quiet.is_ok() {
            return;
        }
    }
    let _ = killpg(group, Signal::SIGKILL);
}

/// Once Git has exited, only a process it left behind can hold a pipe open.
/// Everything Git wrote is already buffered, so stop after a short silence.
async fn abandoned(mut exited: tokio::sync::watch::Receiver<Option<tokio::time::Instant>>) {
    const SILENCE: Duration = Duration::from_millis(250);
    const TOTAL: Duration = Duration::from_secs(2);
    let when = exited
        .wait_for(Option::is_some)
        .await
        .ok()
        .and_then(|value| *value);
    let Some(when) = when else {
        return std::future::pending().await;
    };
    let silence = tokio::time::Instant::now() + SILENCE;
    tokio::time::sleep_until(silence.min(when + TOTAL)).await;
}

async fn drain(
    mut reader: impl AsyncRead + Unpin + Send + 'static,
    mut output: Destination<'_>,
    token: Option<&Cancellation>,
    exited: tokio::sync::watch::Receiver<Option<tokio::time::Instant>>,
) -> std::io::Result<(Vec<u8>, bool)> {
    let mut buf = vec![0; 16384];
    let mut bytes = Vec::new();
    let mut progress = ProgressReader::default();
    let mut truncated = false;
    let mut remaining = match output {
        Destination::Buffered(n) | Destination::Transfer(n, _) | Destination::Streaming(n, _) => n,
        Destination::Diagnostics => DIAGNOSTICS - LAST_DIAGNOSTICS,
    };
    let mut last = Vec::new();
    loop {
        let n = tokio::select! { biased;
            n = reader.read(&mut buf) => n?,
            _ = abandoned(exited.clone()) => {
                // Closing the pipe could kill a hook's background job.
                tokio::spawn(async move {
                    let _ = tokio::io::copy(&mut reader, &mut tokio::io::sink()).await;
                });
                break;
            }
        };
        if n == 0 {
            break;
        }
        if let Some(token) = token {
            progress.update(&buf[..n], token)
        }
        let take = n.min(remaining);
        remaining -= take;
        match &mut output {
            Destination::Buffered(_) | Destination::Transfer(..) => {
                bytes.extend_from_slice(&buf[..take])
            }
            Destination::Diagnostics => {
                bytes.extend_from_slice(&buf[..take]);
                last.extend_from_slice(&buf[take..n]);
                let extra = last.len().saturating_sub(LAST_DIAGNOSTICS);
                last.drain(..extra);
            }
            Destination::Streaming(_, consumer) if take > 0 => {
                consumer(&buf[..take]).map_err(std::io::Error::other)?
            }
            Destination::Streaming(..) => {}
        }
        truncated |= take != n;
    }
    bytes.append(&mut last);
    Ok((bytes, truncated))
}

impl Runner {
    pub fn new(executable: PathBuf, home: PathBuf) -> Result<Self> {
        ensure!(
            executable.is_absolute() && home.is_absolute(),
            "Git and home paths must be absolute"
        );
        Ok(Self {
            executable,
            tool_path: "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin".into(),
            editor: None,
            helper: None,
            stored_objects: false,
            staging_index: None,
            forecast_objects: None,
            home,
            history_order: Arc::default(),
            limits: Limits {
                local: Duration::from_secs(15),
                scan: Duration::from_secs(60),
                network: Duration::from_secs(300),
            },
            untracked: Arc::default(),
            slots: Arc::new(Semaphore::new(4)),
            writers: Arc::new(Semaphore::new(8)),
            background: Arc::new(Semaphore::new(3)),
            leases: Vec::new(),
            isolated: false,
            saves_times: false,
        })
    }
    pub(crate) fn for_forecast(&self, temporary: PathBuf, original: PathBuf) -> Self {
        Self {
            forecast_objects: Some((temporary, original)),
            ..self.clone()
        }
    }
    pub(crate) fn for_staging_index(&self, path: PathBuf) -> Self {
        Self {
            staging_index: Some(path),
            ..self.clone()
        }
    }
    pub(crate) fn stored_objects(&self) -> Self {
        Self {
            stored_objects: true,
            ..self.clone()
        }
    }
    pub(crate) fn for_write(&self, lease: Lease) -> Self {
        let mut writer = self.stored_objects();
        writer.leases.push(Arc::new(lease));
        writer
    }
    pub fn with_editor(mut self, path: PathBuf) -> Self {
        self.helper = Some(path);
        self
    }
    pub(crate) fn configuration_files(&self) -> Vec<PathBuf> {
        let xdg = (!self.isolated)
            .then(|| std::env::var_os("XDG_CONFIG_HOME"))
            .flatten()
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| self.home.join(".config"));
        let mut paths = vec![self.home.join(".gitconfig"), xdg.join("git/config")];
        if !self.isolated {
            paths.push("/etc/gitconfig".into());
        }
        paths
    }
    pub fn system() -> Result<Self> {
        Self::new(
            "/usr/bin/git".into(),
            std::env::var_os("HOME")
                .context("Home folder unavailable")?
                .into(),
        )
    }
    pub fn isolated(home: &Path) -> Result<Self> {
        let mut r = Self::new("/usr/bin/git".into(), home.to_owned())?;
        r.isolated = true;
        Ok(r)
    }
    /// Only disposable test repositories may add an explicit test tool directory.
    pub fn isolated_with_tools(home: &Path, tools: &Path) -> Result<Self> {
        ensure!(tools.is_absolute(), "Expected an absolute tools directory");
        let mut runner = Self::isolated(home)?;
        runner.tool_path = std::env::join_paths([tools, Path::new("/usr/bin"), Path::new("/bin")])?;
        Ok(runner)
    }
    pub(crate) fn has_lfs(&self) -> bool {
        use std::os::unix::fs::PermissionsExt;
        std::env::split_paths(&self.tool_path).any(|dir| {
            dir.join("git-lfs")
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    }
    pub(crate) async fn read(
        &self,
        root: &Path,
        args: &[impl AsRef<OsStr>],
        token: &Cancellation,
    ) -> Result<Vec<u8>> {
        self.run(root, args, &[], token, 32 * MIB, true)
            .await?
            .success()
    }
    pub(crate) async fn run(
        &self,
        root: &Path,
        args: &[impl AsRef<OsStr>],
        input: &[u8],
        token: &Cancellation,
        limit: usize,
        read_only: bool,
    ) -> Result<Output> {
        self.run_to(
            root,
            args,
            Input::Bytes(input),
            token,
            Destination::Buffered(limit),
            read_only,
        )
        .await
    }
    pub(crate) async fn transfer_command(
        &self,
        root: &Path,
        url: &str,
        args: &[&str],
        token: &Cancellation,
    ) -> Result<Vec<u8>> {
        self.run_to(
            root,
            args,
            Input::Bytes(&[]),
            token,
            Destination::Transfer(2 * MIB, url),
            false,
        )
        .await?
        .success()
    }

    pub(super) async fn stream_status(
        &self,
        root: &Path,
        args: &[&str],
        token: &Cancellation,
        consumer: Consumer<'_>,
    ) -> Result<()> {
        self.run_to(
            root,
            args,
            Input::Bytes(&[]),
            token,
            Destination::Streaming(32 * MIB, consumer),
            true,
        )
        .await?
        .success()?;
        Ok(())
    }
    /// The consumer keeps a bounded preview. Discard the rest as it arrives.
    pub(super) async fn stream_patch(
        &self,
        root: &Path,
        args: &[impl AsRef<OsStr>],
        token: &Cancellation,
        consumer: Consumer<'_>,
    ) -> Result<()> {
        self.run_to(
            root,
            args,
            Input::Bytes(&[]),
            token,
            Destination::Streaming(usize::MAX, consumer),
            true,
        )
        .await?
        .success()?;
        Ok(())
    }
    /// Only used with a bounded, verified list of object IDs. The consumer
    /// rejects extra objects and retains one digest per entry, independent
    /// of blob size. Keep the read deadline and cancellation active.
    pub(super) async fn stream_blobs(
        &self,
        root: &Path,
        input: &[u8],
        token: &Cancellation,
        consumer: Consumer<'_>,
    ) -> Result<()> {
        self.run_to(
            root,
            &["--no-replace-objects", "cat-file", "--batch"],
            Input::Bytes(input),
            token,
            Destination::Streaming(usize::MAX, consumer),
            true,
        )
        .await?
        .success()?;
        Ok(())
    }
    pub(super) async fn stream_listing(
        &self,
        root: &Path,
        token: &Cancellation,
        consumer: Consumer<'_>,
    ) -> Result<()> {
        // The output budget bounds work, independent of the working set.
        self.run_to(
            root,
            &["ls-files", "-v", "--stage", "-z"],
            Input::Bytes(&[]),
            token,
            Destination::Streaming(256 * MIB, consumer),
            true,
        )
        .await?
        .success()?;
        Ok(())
    }
    async fn run_to(
        &self,
        root: &Path,
        args: &[impl AsRef<OsStr>],
        input: Input<'_>,
        token: &Cancellation,
        output: Destination<'_>,
        read_only: bool,
    ) -> Result<Output> {
        // Keep pipe readers, cancellation, timers and input state out
        // of every nested caller's stack frame in unoptimized builds.
        Box::pin(self.run_process(
            WorkingDirectory::Absolute(root),
            args,
            input,
            token,
            output,
            read_only,
        ))
        .await
    }
    pub(super) async fn setup_command(
        &self,
        directory: &std::fs::File,
        args: &[&str],
        cancel: &Cancellation,
    ) -> Result<Output> {
        let read_only = match args {
            ["init" | "clone", .., "."] => false,
            [
                "symbolic-ref" | "show-ref" | "remote" | "rev-parse" | "for-each-ref"
                | "diff-index",
                ..,
            ]
            | ["config", "--path", "--get", "core.worktree"] => true,
            ["read-tree", _] | ["checkout-index", "--all", "--index"]
                if self.staging_index.is_some() =>
            {
                false
            }
            [
                "hook",
                "run",
                "--ignore-missing",
                "post-index-change",
                "--",
                "1",
                "0",
            ]
            | [
                "hook",
                "run",
                "--ignore-missing",
                "post-checkout",
                "--",
                _,
                _,
                "1",
            ] => false,
            _ => bail!("Unexpected setup command."),
        };
        Box::pin(self.run_process(
            WorkingDirectory::Setup(directory),
            args,
            Input::Bytes(&[]),
            cancel,
            Destination::Buffered(MIB),
            read_only,
        ))
        .await
    }

    pub(super) async fn setup_listing(
        &self,
        directory: &std::fs::File,
        cancel: &Cancellation,
        consumer: Consumer<'_>,
    ) -> Result<()> {
        Box::pin(self.run_process(
            WorkingDirectory::Setup(directory),
            &["ls-files", "-z"],
            Input::Bytes(&[]),
            cancel,
            Destination::Streaming(256 * MIB, consumer),
            true,
        ))
        .await?
        .success()?;
        Ok(())
    }

    async fn run_process(
        &self,
        root: WorkingDirectory<'_>,
        args: &[impl AsRef<OsStr>],
        input: Input<'_>,
        token: &Cancellation,
        output: Destination<'_>,
        read_only: bool,
    ) -> Result<Output> {
        // A read can fan out to several Git helpers. Preserve a fourth
        // child slot for a foreground transaction, including revalidation.
        let _background = if read_only && !self.saves_times && self.leases.is_empty() {
            Some(tokio::select! {biased;
                _=token.wait()=>bail!("Canceled"),
                permit=self.background.acquire()=>permit?,
            })
        } else {
            None
        };
        // A fetch or a hook can run for minutes. Never let those hold back
        // status and diffs in other windows.
        let slots = if read_only && !self.saves_times {
            &self.slots
        } else {
            &self.writers
        };
        let _slot = tokio::select! { biased;
            _=token.wait()=>bail!("Canceled"),
            permit=slots.acquire()=>permit?,
        };
        let mut cmd = Command::new(&self.executable);
        match root {
            WorkingDirectory::Absolute(path) => {
                ensure!(path.is_absolute(), "Expected an absolute working directory");
                cmd.current_dir(path);
            }
            WorkingDirectory::Setup(dir) => child_lease::enter_directory(&mut cmd, dir)?,
        }
        cmd.env_clear()
            .env("HOME", &self.home)
            .env("PATH", &self.tool_path)
            // Git's protocol allowlist does not constrain git-lfs's own HTTP client.
            // A checkout must not download assets as a side effect of switching refs.
            .env("GIT_LFS_SKIP_SMUDGE", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", "false")
            .env("GIT_SEQUENCE_EDITOR", "false")
            // Git 2.45.0 can bulk-prefetch missing blobs while diffing,
            // even with --no-lazy-fetch. Local commands get no transport.
            .env("GIT_ALLOW_PROTOCOL", "")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if read_only {
            // Keep the plain spawn path here. macOS can kill a forked child
            // before exec while another thread first uses a system library.
            cmd.env("LC_ALL", "C").process_group(0);
        } else {
            // Hooks inherit this. Ruby and others read files as ASCII in the C
            // locale. Git's own messages stay in English for diagnostics.
            let utf8 = if cfg!(target_os = "macos") {
                "en_US.UTF-8"
            } else {
                "C.UTF-8"
            };
            cmd.env("LC_MESSAGES", "C").env("LC_CTYPE", utf8);
            child_lease::own_session(&mut cmd);
        }
        // Apply to the whole process, including checkout helpers. A
        // replacement can appear even after the last snapshot check.
        if self.stored_objects {
            cmd.env("GIT_NO_REPLACE_OBJECTS", "1");
        }
        if let Some((temporary, original)) = &self.forecast_objects {
            ensure!(
                read_only
                    && temporary.is_absolute()
                    && original.is_absolute()
                    && matches!(
                        args.first().and_then(|v| v.as_ref().to_str()),
                        Some(
                            "merge-tree" | "diff" | "apply" | "ls-tree" | "ls-files" | "read-tree"
                        )
                    ),
                "Invalid forecast command."
            );
            // Git accepts C-quoted alternate object paths. Escape separators,
            // double quotes, arbitrary bytes and newlines, including on Unix.
            let mut quoted = String::from("\"");
            use std::fmt::Write;
            for b in original.as_os_str().as_encoded_bytes() {
                write!(quoted, "\\{b:03o}")?;
            }
            quoted.push('"');
            cmd.env("GIT_INDEX_FILE", temporary.join("forecast-index"))
                .env("GIT_OBJECT_DIRECTORY", temporary)
                .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", quoted)
                .env("GIT_NO_REPLACE_OBJECTS", "1")
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "core.splitIndex=false",
                ]);
        }
        if let Some(path) = &self.staging_index {
            let command = args.first().and_then(|v| v.as_ref().to_str());
            let allowed = match root {
                WorkingDirectory::Setup(_) => {
                    matches!(
                        command,
                        Some("read-tree" | "checkout-index" | "diff-index" | "ls-files")
                    )
                }
                WorkingDirectory::Absolute(_) => matches!(
                    command,
                    Some("add" | "restore" | "ls-files" | "diff" | "apply" | "write-tree")
                ),
            };
            ensure!(
                path.is_absolute() && allowed,
                "Invalid temporary index operation."
            );
            // Keep the real post-index-change hook for the live update only.
            cmd.env("GIT_INDEX_FILE", path).args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.splitIndex=false",
            ]);
        }
        let words = subcommand(args);
        let verb = words.first().and_then(|arg| arg.as_ref().to_str());
        if words.get(1).is_some_and(|arg| arg.as_ref() == "--continue")
            && matches!(verb, Some("merge" | "revert" | "cherry-pick" | "rebase"))
        {
            cmd.env("GIT_EDITOR", "true");
        }
        if let Some((session, git)) = &self.editor {
            let exe = match &self.helper {
                Some(p) => p.canonicalize()?,
                None => std::env::current_exe()?.canonicalize()?,
            };
            let quoted = exe
                .to_str()
                .context("Editor path must be Unicode")?
                .replace('\'', "'\"'\"'");
            cmd.env(
                "GIT_SEQUENCE_EDITOR",
                format!("'{quoted}' --arbor-sequence"),
            )
            .env("GIT_EDITOR", format!("'{quoted}' --arbor-message"))
            .env("ARBOR_SESSION", session)
            .env("ARBOR_GIT_DIR", git);
        }
        if self.isolated {
            cmd.env("GIT_CONFIG_NOSYSTEM", "1");
        } else {
            for key in [
                "SSH_AUTH_SOCK",
                "USER",
                "LOGNAME",
                "TMPDIR",
                "XDG_CONFIG_HOME",
            ] {
                if let Some(value) = std::env::var_os(key) {
                    cmd.env(key, value);
                }
            }
        }
        if takes_paths(verb) {
            cmd.arg("--literal-pathspecs");
        }
        cmd.args([
            "--no-pager",
            "--no-lazy-fetch",
            "-c",
            "color.ui=false",
            "-c",
            "submodule.recurse=false",
        ]);
        // Some hosts let Git guess an identity from the account and hostname.
        if matches!(root, WorkingDirectory::Setup(_))
            && matches!(
                verb,
                Some("read-tree" | "checkout-index" | "diff-index" | "ls-files" | "hook")
            )
        {
            // Keep materialization relative to the pinned checkout. Never
            // follow a late core.worktree preference outside the approved root.
            cmd.env("GIT_DIR", ".git")
                .env("GIT_WORK_TREE", ".")
                .env("GIT_NO_REPLACE_OBJECTS", "1");
        }
        // Require configured values for both preview and execution, including
        // when a config file disappears between approval and process launch.
        // Apply only to this command. Never rewrite the user's preferences.
        if matches!(
            verb,
            Some(
                "var" | "commit" | "merge" | "rebase" | "cherry-pick" | "revert" | "tag" | "stash"
            )
        ) {
            cmd.args(["-c", "user.useConfigOnly=true"]);
        }
        // Every message Arbor passes in or reads back is UTF-8. A legacy
        // preference would only store those bytes under the wrong name.
        cmd.args([
            "-c",
            "i18n.commitEncoding=UTF-8",
            "-c",
            "i18n.logOutputEncoding=UTF-8",
        ]);
        // A preference for submodule logs drops file headers, and its diff
        // form runs commands configured by the nested repository.
        if matches!(verb, Some("diff" | "diff-tree")) {
            cmd.args([
                "-c",
                "diff.submodule=short",
                "-c",
                "diff.suppressBlankEmpty=false",
            ]);
        }
        // Apple's Git can compose command-line strings even with literal
        // pathspecs. These bytes already came from Git, including old trees
        // created with a different precomposeUnicode setting. Keep the
        // user's setting for discovery, directory enumeration and checkout.
        #[cfg(target_os = "macos")]
        if matches!(
            verb,
            Some(
                "diff"
                    | "diff-tree"
                    | "log"
                    | "blame"
                    | "ls-files"
                    | "ls-tree"
                    | "cat-file"
                    | "check-attr"
            )
        ) && args
            .iter()
            .any(|arg| !arg.as_ref().as_encoded_bytes().is_ascii())
        {
            cmd.args(["-c", "core.precomposeUnicode=false"]);
        }
        if verb == Some("stash") && words.get(1).is_some_and(|v| v.as_ref() == "list") {
            cmd.env("GIT_NO_REPLACE_OBJECTS", "1");
        }
        if verb == Some("stash") && words.get(1).is_some_and(|v| v.as_ref() == "apply") {
            // Do not implicitly restore the index through a Git preference.
            cmd.args(["-c", "stash.index=false"])
                .env("GIT_NO_REPLACE_OBJECTS", "1");
        }
        let endpoint = match verb {
            Some("clone" | "ls-remote") => Some(
                args.windows(2)
                    .find(|pair| pair[0].as_ref() == "--")
                    .and_then(|pair| pair[1].as_ref().to_str())
                    .context("Missing explicit remote address.")?,
            ),
            Some("fetch" | "push") => {
                let Destination::Transfer(_, url) = &output else {
                    bail!("Review the remote address before starting the transfer.");
                };
                Some(*url)
            }
            _ => None,
        };
        if let Some(url) = endpoint {
            crate::setup::endpoint(url, self.isolated)?;
            let https = url.starts_with("https://");
            if !https {
                // ssh would otherwise ask on the terminal that started Arbor,
                // and wait there out of sight. Agents and the keychain still
                // work. Git itself would use this program for HTTPS sign-in.
                cmd.env("SSH_ASKPASS", "/usr/bin/false")
                    .env("SSH_ASKPASS_REQUIRE", "force");
            }
            let resolve_only = verb == Some("ls-remote")
                && words.get(1).is_some_and(|arg| arg.as_ref() == "--get-url");
            if !resolve_only {
                cmd.env(
                    "GIT_ALLOW_PROTOCOL",
                    if self.isolated {
                        "file"
                    } else if https {
                        "https"
                    } else {
                        "ssh"
                    },
                );
            }
            if https {
                // Git ordinarily follows an initial HTTP redirect. Scope the
                // command-line policy to the reviewed URL as well, so a more
                // specific repository config cannot override the policy.
                for policy in ["followRedirects=false", "sslVerify=true"] {
                    cmd.arg("-c").arg(format!("http.{policy}"));
                    cmd.arg("-c").arg(format!("http.{url}.{policy}"));
                }
            }
        }
        if read_only && !self.saves_times {
            cmd.arg("--no-optional-locks");
        }
        cmd.args(args);
        let leases = if read_only { &[][..] } else { &self.leases[..] };
        child_lease::install(&mut cmd, leases)?;
        if !read_only {
            child_lease::accept_interrupt(&mut cmd);
        }
        ensure!(!token.canceled(), "Canceled");
        let pipe = input.prepare(&mut cmd)?;
        let mut child = cmd
            .spawn()
            .context("Could not start Git. Check /usr/bin/git and the Command Line Tools.")?;
        let mut writer = child_lease::InFlight(leases);
        let group = Pid::from_raw(child.id().context("Missing Git process")? as i32);
        drop(cmd);
        let (probe, stdin) = match pipe {
            Some((reader, stdin)) => (Some(reader), stdin),
            None => (None, child.stdin.take().context("Git stdin unavailable")?),
        };
        let stdout = child.stdout.take().context("Git stdout unavailable")?;
        let stderr = child.stderr.take().context("Git stderr unavailable")?;
        let progress = matches!(verb, Some("clone" | "fetch" | "push")).then_some(token);
        let mut io = Box::pin(async {
            let exited = tokio::sync::Notify::new();
            let (done, finished) = tokio::sync::watch::channel(None);
            let send = input.send(stdin, probe, &exited);
            let wait = async {
                #[cfg(test)]
                termination::stop_at_marker(&mut child, verb).await;
                let status = child.wait().await;
                exited.notify_one();
                done.send_replace(Some(tokio::time::Instant::now()));
                status
            };
            tokio::try_join!(
                send,
                drain(stdout, output, None, finished.clone()),
                drain(stderr, Destination::Diagnostics, progress, finished.clone()),
                wait
            )
        });
        let outcome = tokio::select! {
            output=&mut io=>Some(output),
            _=token.wait()=>None,
            _=tokio::time::sleep(self.limits.of(words)),if read_only && !self.saves_times=>None,
        };
        if let Some(Ok((refused, (bytes, truncated), (diagnostics, _), status))) = outcome {
            writer.reaped();
            // Git explains why it stopped reading. Only a claimed success
            // without all of the input needs our own error.
            if let Some(error) = refused
                && (status.success() || !error.is::<index_input::Unread>())
            {
                return Err(error);
            }
            // A large commit or merge lists every file. The rest of that list
            // is not needed, and the repository has already changed.
            ensure!(!truncated || (!read_only && status.success()), Limit);
            return Ok(Output {
                bytes,
                diagnostics,
                code: status.code(),
            });
        }
        // This command owns a fresh process group, including spawned helpers.
        if read_only {
            let _ = killpg(group, Signal::SIGTERM);
            tokio::time::sleep(Duration::from_millis(80)).await;
            let _ = killpg(group, Signal::SIGKILL);
        } else {
            stop_writer(&mut io, outcome.is_some(), group, STOP).await;
        }
        drop(io);
        if child.wait().await.is_ok() {
            writer.reaped();
        }
        if let Some(Err(e)) = outcome {
            return Err(e.into());
        }
        if token.canceled() {
            bail!("Canceled")
        }
        Err(Timeout.into())
    }

    pub async fn version(&self, token: &Cancellation) -> Result<String> {
        let out = self.read(Path::new("/"), &["--version"], token).await?;
        let version = String::from_utf8(out)?.trim().to_string();
        let nums: Vec<_> = version
            .split_whitespace()
            .nth(2)
            .unwrap_or_default()
            .split('.')
            .take(2)
            .filter_map(|n| n.parse::<u32>().ok())
            .collect();
        ensure!(
            nums.as_slice() >= [2, 45].as_slice(),
            "Arbor requires Git 2.45 or newer at /usr/bin/git."
        );
        Ok(version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arbor_fixtures::Fixture;
    use std::fs;
    fn fake(f: &Fixture, script: &str) -> Runner {
        Runner::new(f.git_script(script), f.home().to_owned()).unwrap()
    }
    #[tokio::test]
    async fn slow_writes_leave_room_for_reads() {
        let f = Fixture::new("sha1");
        let r = fake(&f, "case \" $* \" in *\" commit \"*) sleep 3 ;; esac");
        let token = Cancellation::default();
        let write = || r.run(&f.root, &["commit"], &[], &token, MIB, false);
        let read = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let start = std::time::Instant::now();
            r.read(&f.root, &["rev-parse"], &token).await.unwrap();
            start.elapsed()
        };
        let (.., waited) = tokio::join!(write(), write(), write(), write(), read);
        assert!(waited < Duration::from_secs(2), "{waited:?}");
    }

    #[tokio::test]
    async fn an_early_exit_keeps_gits_own_reason() {
        let f = Fixture::new("sha1");
        let token = Cancellation::default();
        // More than a pipe holds, so the write is cut short.
        let input = vec![b'x'; 4 * MIB];
        let run = async |script: &str| {
            fake(&f, script)
                .run(&f.root, &["apply", "-"], &input, &token, MIB, false)
                .await
        };
        let out = run("#!/bin/sh\necho 'fatal: index.lock' >&2\nexit 128\n")
            .await
            .unwrap();
        assert_eq!(out.code, Some(128));
        let reason = out.success().unwrap_err().to_string();
        assert!(reason.contains("Index locked"), "{reason}");
        // Success without reading everything is still refused.
        let Err(error) = run("#!/bin/sh\nexit 0\n").await else {
            panic!("accepted unread input")
        };
        assert!(error.to_string().contains("before reading all"));
    }

    #[tokio::test]
    async fn version_and_discovery_never_execute_in_untrusted_checkout() {
        use arbor_app::{GitRead, Query};
        let f = Fixture::new("sha1");
        let git = fake(
            &f,
            r#"test "$PWD" = / || exit 13
echo 'git version 2.44.9'"#,
        );
        let probe = || Query::Inspect(f.root.clone());
        let err = GitRead::read(&git, probe(), Cancellation::default())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("2.45"), "{err:#}");
        let git = fake(
            &f,
            r#"test "$PWD" = / || exit 13
echo 'git version 2.45.0'"#,
        );
        GitRead::read(&git, probe(), Cancellation::default())
            .await
            .unwrap();
        let plain = f.home().join("plain");
        std::fs::create_dir(&plain).unwrap();
        let marker = f.home().join("invoked");
        let sentinel = fake(&f, r#"touch "$HOME/invoked"; exit 13"#);
        let result = GitRead::read(&sentinel, Query::Inspect(plain), Cancellation::default()).await;
        assert!(matches!(result, Ok(arbor_app::Answer::Unversioned(..))));
        assert!(!marker.exists());
        let missing = Runner::new(f.home().join("missing"), f.home().to_owned()).unwrap();
        assert!(missing.version(&Cancellation::default()).await.is_err());
    }

    #[tokio::test]
    async fn local_commands_deny_transports_and_network_commands_admit_only_reviewed_scheme() {
        let f = Fixture::new("sha1");
        let runner = fake(&f, r#"printf '%s' "${GIT_ALLOW_PROTOCOL-unset}""#);
        let cancel = Cancellation::default();
        for args in [
            vec!["status", "--porcelain=v2"],
            vec!["diff", "--no-ext-diff"],
            vec!["commit", "-F", "-"],
            vec![
                "ls-remote",
                "--get-url",
                "--",
                "https://example.invalid/team/project",
            ],
        ] {
            let result = runner
                .run(&f.root, &args, &[], &cancel, 128, false)
                .await
                .unwrap()
                .success()
                .unwrap();
            assert!(
                result.is_empty(),
                "Unexpected protocol access for {}",
                args[0]
            );
        }
        for (url, expected) in [
            ("https://example.invalid/team/project", "https"),
            ("git@example.invalid:team/project", "ssh"),
            ("ssh://git@example.invalid/team/project", "ssh"),
        ] {
            let read = runner
                .read(
                    &f.root,
                    &["ls-remote", "--refs", "--", url, "HEAD"],
                    &cancel,
                )
                .await
                .unwrap();
            assert_eq!(read, expected.as_bytes());
            for verb in ["fetch", "push"] {
                let args = [verb, "--", "origin"];
                assert!(
                    runner
                        .run(&f.root, &args, &[], &cancel, 128, false)
                        .await
                        .is_err()
                );
                let sent = runner
                    .transfer_command(&f.root, url, &args, &cancel)
                    .await
                    .unwrap();
                assert_eq!(sent, expected.as_bytes());
            }
        }
    }

    #[tokio::test]
    async fn drains_both_pipes_and_limits_output() {
        let f = Fixture::new("sha1");
        let r = fake(&f, "head -c 200000 /dev/zero >&2\nhead -c 200000 /dev/zero");
        let out = r
            .run(
                &f.root,
                &["ignored"],
                &[],
                &Cancellation::default(),
                MIB,
                true,
            )
            .await
            .unwrap();
        assert_eq!(out.bytes.len(), 200000);
        assert_eq!(out.diagnostics.len(), 65536);
        assert!(
            r.run(&f.root, &["x"], &[], &Cancellation::default(), 10, true)
                .await
                .is_err()
        );
    }
    #[test]
    fn progress_keeps_only_recognized_phases_and_percentages() {
        let c = Cancellation::default();
        let mut stream = ProgressReader::default();
        stream.update(b"Receiving objects:   7", &c);
        assert_eq!(c.progress(), None);
        stream.update(b"5% (3/4)\r", &c);
        assert_eq!(c.progress().unwrap().percent, Some(75));
        stream.update(b"remote: Error: secret 100%\nWriting objects: 130%\r", &c);
        assert_eq!(c.progress().unwrap().phase, "Receiving objects");
        stream.update(&vec![b'x'; 100_000], &c);
        assert_eq!(stream.prefix.len(), 96);
        stream.update(b"\rremote: Counting objects:  17% (3/17), done.\n", &c);
        assert_eq!(
            c.progress(),
            Some(arbor_app::TransferProgress {
                phase: "Counting objects",
                percent: Some(17),
                amount: None,
            })
        );
    }

    #[test]
    fn progress_extracts_only_bounded_local_amounts_across_fragments() {
        let c = Cancellation::default();
        let mut parser = ProgressReader::default();
        for byte in b"Receiving objects:  48% (48/100), 7.42 MiB | 11.92 MiB/s\r" {
            parser.update(&[*byte], &c);
        }
        assert_eq!(
            c.progress().unwrap().amount.unwrap().to_string(),
            "7.42 MiB"
        );
        parser.update(
            b"Writing objects: 100% (2/2), 600 bytes | 4.2 KiB/s, done.\n",
            &c,
        );
        assert_eq!(
            c.progress().unwrap().amount.unwrap().to_string(),
            "600 bytes"
        );
        for invalid in [
            "33.42 private",
            "-4 MiB",
            "1234567890123456789 GiB",
            "1.5 MiB",
            "2 MiBtoken",
            "2.02.1 MiB",
        ] {
            parser.update(
                format!("Receiving objects: 10% (1/10), {invalid}\r").as_bytes(),
                &c,
            );
            assert_eq!(c.progress().unwrap().amount, None);
        }
        parser.update(b"remote: Receiving objects: 42% (42/100), 6.53 GiB\r", &c);
        assert_eq!(c.progress().unwrap().amount, None);
    }

    #[tokio::test]
    async fn simulated_clone_reports_progress_and_keeps_interrupted_destination() {
        let f = Fixture::new("sha1");
        let runner = fake(
            &f,
            r#"
case " $* " in
    *" clone "*)
        for dest do :; done
        echo 'keep' > "$dest/partial"
        printf 'Receiving objects:  48%% (48/100)\r' >&2
        sleep 20
        exit 1
        ;;
    *) exec /usr/bin/git "$@" ;;
esac"#,
        );
        let cancel = Cancellation::default();
        let dest = f.home().join("unfinished checkout");
        let clone = runner.setup(
            &dest,
            Some("https://example.invalid/org/test.git"),
            "",
            false,
            &cancel,
        );
        let interrupt = async {
            for _ in 0..250 {
                if cancel.progress().is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            cancel.cancel();
        };
        let (result, ()) = tokio::join!(clone, interrupt);
        assert_eq!(cancel.progress().unwrap().percent, Some(48));
        assert!(result.unwrap_err().to_string().contains("Canceled"));
        assert_eq!(fs::read(dest.join("partial")).unwrap(), b"keep\n");
    }

    #[tokio::test]
    async fn changing_push_url_during_server_observation_prevents_publication() {
        use arbor_app::operations::{Action, GitWrite, Plan, Transfer};
        let f = Fixture::linear();
        let mut git = fake(
            &f,
            r#"
case " $* " in
    *" ls-remote --refs "*)
        /usr/bin/git "$@" || exit 1
        /usr/bin/git config remote.origin.pushurl "$HOME/second.git"
        ;;
    *) exec /usr/bin/git "$@" ;;
esac"#,
        );
        git.isolated = true;
        let first = f.home().join("first.git");
        let second = f.home().join("second.git");
        for path in [&first, &second] {
            f.git(&["init", "--bare", path.to_str().unwrap()]);
        }
        f.git(&["remote", "add", "origin", first.to_str().unwrap()]);
        let c = Cancellation::default();
        let repo = Arc::new(crate::inspect(&f.root).unwrap());
        let state = Arc::new(git.snapshot(repo, &c).await.unwrap());
        let plan = git
            .prepare(&state, Transfer::Publish, "origin", &c)
            .await
            .unwrap();
        let store = Arc::new(arbor_store::Database::open(&f.home().join("store")).unwrap());
        let error = git
            .execute(Plan::new(state, Action::Transfer(plan)), store)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Push URL changed"), "{error}");
        for path in [&first, &second] {
            assert!(
                f.git(&["--git-dir", path.to_str().unwrap(), "for-each-ref"])
                    .is_empty()
            );
        }
    }

    #[test]
    fn authentication_errors_are_actionable_and_redacted() {
        for (sample, hint) in [
            ("Permission denied (publickey).", "SSH agent"),
            ("Host key verification failed.", "fingerprint"),
            (
                "server verification failed: certificate signer not trusted.",
                "trusted certificates",
            ),
            (
                "SSL certificate problem: self signed certificate",
                "HTTPS certificate",
            ),
            (
                "server certificate verification failed.",
                "trusted certificates",
            ),
            (
                "SSL peer certificate or SSH remote key was not OK",
                "certificate",
            ),
            (
                "could not read Username: terminal prompts disabled",
                "credential helper",
            ),
            ("Authentication failed for", "Git credentials"),
            ("The requested URL returned error: 302", "redirect"),
            ("RPC failed; HTTP 308", "redirect"),
        ] {
            let output = Output {
                code: Some(128),
                bytes: vec![],
                diagnostics: format!("{sample} https://user:secret@host/path\nprivate-message")
                    .into_bytes(),
            };
            let text = output.success().unwrap_err().to_string();
            assert!(text.contains(hint), "{text}");
            assert!(!text.contains("secret") && !text.contains("private-message"));
        }
    }

    #[test]
    fn literal_pathspecs_never_reach_a_command_that_runs_hooks() {
        let verb = |args: &'static [&str]| subcommand(args).first().copied();
        for args in [
            &["add", "-A", "--pathspec-from-file=-"][..],
            &["restore", "--staged", "--pathspec-from-file=-"],
            &[
                "--work-tree",
                "/tmp/add",
                "restore",
                "--worktree",
                "--",
                "x",
            ],
            &["--no-replace-objects", "ls-tree", "-rz", "HEAD"],
            &["ls-files", "-u", "-z", "--", "x"],
            &["rev-list", "--stdin", "--", "x"],
        ] {
            assert!(takes_paths(verb(args)), "{args:?}");
        }
        for args in [
            &["-c", "core.commentChar=#", "rebase", "-i", "add"][..],
            &["commit", "-F", "-"],
            &["merge", "--no-ff", "-m", "add", "topic"],
            &["cherry-pick", "--continue"],
            &["revert", "--no-edit", "HEAD"],
            &["push", "--", "origin", "main"],
            &["switch", "diff"],
            &["worktree", "add", "--", "../peer", "main"],
            &["remote", "add", "origin", "url"],
            &["stash", "push"],
            &["update-index", "-z", "--index-info"],
            &["update-ref", "refs/heads/log", "HEAD"],
            &["hook", "run", "post-checkout"],
            &[],
        ] {
            assert!(!takes_paths(verb(args)), "{args:?}");
        }
    }

    #[tokio::test]
    async fn stopping_a_writer_escalates_only_after_each_grace_period() {
        use std::os::unix::process::ExitStatusExt;
        let ms = Duration::from_millis;
        // Only a step that must run out gets a short limit. Others return
        // early, so a busy machine cannot turn a clean exit into a kill.
        let long = Duration::from_secs(30);
        for (trap, signal, interrupt, terminate) in [
            ("trap 'sleep 0.2; exit 0' INT", None, long, long),
            ("trap '' INT; trap 'exit 0' TERM", None, ms(200), long),
            ("trap '' INT TERM", Some(9), ms(200), ms(200)),
        ] {
            let mut command = Command::new("/bin/sh");
            command
                .args([
                    "-c",
                    &format!("{trap}; echo ready; while :; do sleep 0.02; done"),
                ])
                .stdout(Stdio::piped())
                .process_group(0)
                .kill_on_drop(true);
            child_lease::accept_interrupt(&mut command);
            let mut child = command.spawn().unwrap();
            let group = Pid::from_raw(child.id().unwrap() as i32);
            let mut stdout = child.stdout.take().unwrap();
            assert_eq!(stdout.read(&mut [0; 16]).await.unwrap(), 6);
            let mut io = Box::pin(child.wait());
            stop_writer(
                &mut io,
                false,
                group,
                [(Signal::SIGINT, interrupt), (Signal::SIGTERM, terminate)],
            )
            .await;
            drop(io);
            assert_eq!(child.wait().await.unwrap().signal(), signal, "{trap}");
        }
    }

    #[test]
    fn network_lookups_and_history_walks_outlast_an_ordinary_read() {
        let limits = Runner::new("/git".into(), "/home".into()).unwrap().limits;
        let of = |args: &'static [&str]| limits.of(subcommand(args));
        assert_eq!(of(&["ls-remote", "--refs", "--", "url"]), limits.network);
        assert_eq!(of(&["ls-remote", "--get-url", "--", "url"]), limits.local);
        assert_eq!(of(&["--no-replace-objects", "log", "-z"]), limits.scan);
        assert_eq!(of(&["status", "--porcelain=v2"]), limits.scan);
        assert_eq!(of(&["config", "--get", "log"]), limits.local);
        assert!(limits.network > limits.scan && limits.scan > limits.local);
    }

    #[tokio::test]
    async fn cancellation_reaps_process_group() {
        let f = Fixture::new("sha1");
        let r = fake(&f, "sleep 20 &\nwait");
        let token = Cancellation::default();
        let cancel = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            token.cancel()
        };
        let read = r.read(&f.root, &["x"], &token);
        let (result, ()) = tokio::join!(tokio::time::timeout(Duration::from_secs(3), read), cancel);
        assert!(result.unwrap().is_err());
    }
}
