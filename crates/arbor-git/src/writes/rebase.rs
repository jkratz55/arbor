use super::*;
use arbor_domain::rebase::{Series, Step, Verb};

/// Keep every message exactly as approved, including lines that start with #.
pub(super) const MESSAGE_SETTINGS: [&str; 10] = [
    "-c",
    "rebase.abbreviateCommands=false",
    "-c",
    "rebase.instructionFormat=%s",
    "-c",
    "core.commentChar=#",
    "-c",
    "rebase.autoSquash=false",
    "-c",
    "commit.cleanup=verbatim",
];
impl Runner {
    pub async fn series(&self, s: &Snapshot, target: &Oid, token: &Cancellation) -> Result<Series> {
        verify(&s.repo)?;
        let root = &s.repo.root.canonical;
        let Some(Head::Attached(_, tip)) = &s.status.head else {
            bail!("Select an attached topic branch.")
        };
        ensure!(
            s.operation == Operation::Idle && s.status.clean(),
            "Rebase requires a clean checkout."
        );
        let data = self
            .read(
                root,
                &["merge-base", "--all", tip.full(), target.full()],
                token,
            )
            .await?;
        let base = Oid::parse(data.trim_ascii()).context("A unique merge base is required.")?;
        let range = format!("{}..{}", base.full(), tip.full());
        let rows = self
            .read(
                root,
                &[
                    "log",
                    "--no-show-signature",
                    "--max-count=101",
                    "--reverse",
                    "--topo-order",
                    "-z",
                    "--format=%H%x00%P%x00%s%x00%B",
                    &range,
                ],
                token,
            )
            .await?;
        let mut original = vec![];
        let mut steps = vec![];
        let mut parts = rows
            .strip_suffix(&[0])
            .context("Select a nonempty linear topic.")?
            .split(|b| *b == 0)
            .peekable();
        while parts.peek().is_some() {
            let id = Oid::parse(parts.next().unwrap_or_default()).context("Invalid commit")?;
            let parent = Oid::parse(parts.next().unwrap_or_default())
                .context("Only a linear series can be edited.")?;
            ensure!(
                &parent == original.last().unwrap_or(&base),
                "Nonlinear history or more than 100 commits."
            );
            let subject = arbor_domain::display_bytes(parts.next().unwrap_or_default());
            let message = parts.next().context("Missing message.")?;
            ensure!(message.len() <= 65536, "Commit message too large to edit.");
            let original_message = std::str::from_utf8(message)
                .context("Use Git for non-UTF-8 messages.")?
                .to_owned();
            original.push(id.clone());
            steps.push(Step {
                id,
                subject,
                original_message,
                verb: Verb::Pick,
                message: None,
            });
        }
        ensure!(
            !original.is_empty() && original.len() <= 100 && original.last() == Some(tip),
            "Select a base with 1 to 100 topic commits."
        );
        Ok(Series {
            base,
            target: target.clone(),
            original,
            steps,
        })
    }
}
impl Transaction<'_> {
    pub(super) async fn rebase(&mut self, series: &Series) -> Result<String> {
        let s = &self.plan.expected;
        series.validate().map_err(anyhow::Error::msg)?;
        let source = self.git.series(s, &series.target, &self.token).await?;
        ensure!(
            source.original == series.original && source.base == series.base,
            "Source history changed."
        );
        self.unpublished(&series.original[0]).await?;
        let tip = series.original.last().context("Empty range")?;
        ensure!(
            self.read(&[
                "ls-files",
                "-o",
                "-i",
                "--exclude-standard",
                "--directory",
                "--no-empty-directory",
                "-z"
            ])
            .await?
            .is_empty(),
            "Move ignored files aside before rewriting."
        );
        // A build can start after the ignored-file scan and before Git runs.
        let destinations = Box::pin(
            self.rebase_destinations(
                std::iter::once(&series.target)
                    .chain(
                        series
                            .steps
                            .iter()
                            .filter(|row| row.verb != Verb::Drop)
                            .map(|row| &row.id),
                    )
                    .collect(),
            ),
        )
        .await?;
        let replay = self.start_replay(series, &source)?;
        self.git
            .check_blobs(s, Some(tip), &series.target, &self.token)
            .await?;
        for id in &series.original {
            self.git.check_commit_blobs(s, id, &self.token).await?;
        }
        let session = crate::editor::prepare(series)?;
        let mut child = self.git.clone();
        child.editor = Some((session.path().to_owned(), s.repo.git_dir.canonical.clone()));
        self.protect_tip(tip).await?;
        let plan = self.plan;
        self.ready_checked(|| destinations.check(plan)).await?;
        let mut args = MESSAGE_SETTINGS.to_vec();
        args.extend([
            "rebase",
            "-i",
            "--no-autostash",
            "--no-update-refs",
            "--no-rebase-merges",
            "--reapply-cherry-picks",
            "--empty=stop",
        ]);
        if s.identity.as_ref().is_some_and(|i| i.signing_enabled()) {
            args.push("--gpg-sign");
        }
        args.extend(["--onto", series.target.full(), series.base.full()]);
        let outcome = child
            .run(self.root(), &args, &[], &self.token, MIB, false)
            .await?
            .success();
        let after = self.current().await?;
        if after.operation == Operation::Rebase {
            self.pause_replay(replay, &after)?;
            return Ok(if after.continue_allowed() {
                // Nothing conflicts, so something else stopped the commit.
                "Rebase paused. Git could not make this commit. Check signing and files in its way, then choose Continue to try it again."
            } else {
                "Rebase paused. Inspect the stopped commit and any conflicts."
            }
            .into());
        }
        outcome.context("Rebase failed. Verify the generated todo and Git editor settings.")?;
        ensure!(
            session.path().join("plan.used").is_file(),
            "Git did not consume the approved plan."
        );
        self.finish_replay(replay, &after, false).await
    }
}
