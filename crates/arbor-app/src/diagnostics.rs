//! Per-window diagnostics. Retain only typed measurements, never queries,
//! answers, names, subprocess output, or error messages.
use crate::{Answer, Slot};
use std::{io, time::Duration};

#[derive(Default)]
pub struct Diagnostics {
    git: Option<[u16; 3]>,
    status_ms: Option<u64>,
    failure: Option<(Slot, Failure, u64)>,
}

#[derive(Clone, Copy)]
enum Failure {
    Missing,
    Denied,
    Timeout,
    Io,
    Request,
}

impl Failure {
    fn classify(error: &anyhow::Error) -> Self {
        match error.downcast_ref::<io::Error>().map(io::Error::kind) {
            Some(io::ErrorKind::NotFound) => Self::Missing,
            Some(io::ErrorKind::PermissionDenied) => Self::Denied,
            Some(io::ErrorKind::TimedOut) => Self::Timeout,
            Some(_) => Self::Io,
            None => Self::Request,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Missing => "missing resource",
            Self::Denied => "permission denied",
            Self::Timeout => "timeout",
            Self::Io => "I/O",
            Self::Request => "request failed",
        }
    }
}

// Only three short decimal components may cross the process-output boundary.
// In particular, never include a vendor suffix or any unparsed fallback.
fn version(line: &str) -> Option<[u16; 3]> {
    let mut numbers = line
        .strip_prefix("git version ")?
        .split_ascii_whitespace()
        .next()?
        .split('.');
    let mut output = [0; 3];
    for number in &mut output {
        let p = numbers.next()?;
        if p.len() > 3 || !p.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        *number = p.parse().ok()?;
    }
    numbers.next().is_none().then_some(output)
}

fn operation(slot: Slot) -> &'static str {
    match slot {
        Slot::Audit => "recovery",
        Slot::Preferences => "preferences",
        Slot::Privacy => "privacy",
        Slot::Configuration => "configuration",
        Slot::Inventory => "inspection",
        Slot::Setup | Slot::SetupNotices => "setup",
        Slot::Draft => "draft",
        Slot::ReviewDraft => "review draft",
        Slot::Write => "write",
        Slot::Activity => "activity",
        Slot::Export => "export",
        Slot::Version => "Git check",
        Slot::Local => "local storage",
        Slot::Library => "library",
        Slot::Status => "status",
        Slot::Detail => "detail",
        Slot::CommitInfo => "commit",
        Slot::History => "history",
    }
}

impl Diagnostics {
    pub(super) fn record(
        &mut self,
        slot: Slot,
        elapsed: Duration,
        result: &anyhow::Result<Answer>,
    ) {
        let ms = elapsed.as_millis().min(u64::MAX as u128) as u64;
        match (slot, result) {
            (Slot::Version, Ok(Answer::Version(text))) => self.git = version(text),
            (Slot::Status, Ok(_)) => self.status_ms = Some(ms),
            (_, Err(error)) => {
                if slot == Slot::Version {
                    self.git = None;
                }
                self.failure = Some((slot, Failure::classify(error), ms));
            }
            _ => {}
        }
    }

    pub(super) fn reset(&mut self) {
        self.status_ms = None;
        self.failure = None;
    }

    pub fn report(&self) -> String {
        let git = self
            .git
            .map_or_else(|| "unavailable".into(), |[a, b, c]| format!("{a}.{b}.{c}"));
        let duration = self
            .status_ms
            .map_or_else(|| "unmeasured".into(), |ms| format!("{ms} ms"));
        let failure = self.failure.map_or_else(
            || "none recorded".into(),
            |(slot, kind, ms)| format!("{} / {} / {ms} ms", operation(slot), kind.label()),
        );
        let app = concat!(
            env!("CARGO_PKG_VERSION_MAJOR"),
            ".",
            env!("CARGO_PKG_VERSION_MINOR"),
            ".",
            env!("CARGO_PKG_VERSION_PATCH")
        );
        format!(
            "Arbor diagnostics v1\nArbor {app}\nArchitecture {}\nGit {git}\nLast successful status    {duration}\nLast failed request    {failure}",
            std::env::consts::ARCH
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_version_drops_vendor_and_rejects_non_numeric_input() {
        assert_eq!(
            version("git version 2.54.0 (Apple Git-999)\nsecret"),
            Some([2, 54, 0])
        );
        for text in [
            "git version 2.45",
            "git version 2.45.0-private",
            "git version 2.45.1234",
            "git version 2.45.0.1",
            "git version +2.45.0",
            "git version 2.45.０",
            "secret git version 2.45.0",
        ] {
            assert_eq!(version(text), None);
        }
    }

    #[test]
    fn diagnostic_report_never_formats_errors_or_command_output() {
        let mut d = Diagnostics::default();
        let duration = Duration::from_millis(37);
        let leak = "https://private:token@example.invalid /secret/path refs/heads/client\nsubject and source";
        d.record(
            Slot::Version,
            duration,
            &Ok(Answer::Version(format!("git version 2.54.0 {leak}"))),
        );
        d.record(Slot::Status, duration, &Err(anyhow::anyhow!("{leak}")));
        assert!(d.report().ends_with("status / request failed / 37 ms"));
        let error = io::Error::new(io::ErrorKind::PermissionDenied, leak);
        d.record(
            Slot::Write,
            duration,
            &Err(anyhow::Error::new(error).context(leak)),
        );
        assert_eq!(
            d.report().split_once("\nGit ").unwrap().1,
            "2.54.0\nLast successful status    unmeasured\nLast failed request    write / permission denied / 37 ms"
        );
        d.status_ms = Some(99);
        d.reset();
        assert!(d.report().ends_with(
            "Git 2.54.0\nLast successful status    unmeasured\nLast failed request    none recorded"
        ));
        d.record(Slot::Version, duration, &Err(anyhow::anyhow!("{leak}")));
        assert!(d.report().contains("Git unavailable\n"));
        assert!(!d.report().contains("private"));
    }
}
