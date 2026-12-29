use super::*;
use crate::setup::endpoint;
use arbor_app::operations::{
    PushReason, PushStop, RemotePlan, ReplacementReview, StaleTracking, TrackingProblem, Transfer,
    TransferCommit, replacement_issue,
};

fn mapping(remote: &str) -> String {
    format!("+refs/heads/*:refs/remotes/{remote}/*")
}
/// The server refused a push, or a hook here did, and nothing changed there.
#[derive(Debug)]
pub(super) struct NotSent(Option<String>);
impl std::fmt::Display for NotSent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Some(reason) => write!(
                f,
                "The push was refused: {reason}\nThe remote is unchanged. Fix the cause, then push again."
            ),
            None => f.write_str(
                "Git stopped this push before sending anything, usually because the pre-push hook refused it. The remote is unchanged. Run the hook in a terminal to see why, then push again.",
            ),
        }
    }
}
impl std::error::Error for NotSent {}

/// Branches which a disk that ignores letter case cannot store next to an
/// earlier one, either as the same file or as a file and a folder.
fn overlapping(names: &[&str]) -> Vec<(String, String)> {
    use std::collections::HashMap;
    let mut files: HashMap<Vec<u8>, &str> = HashMap::new();
    let mut folders: HashMap<Vec<u8>, &str> = HashMap::new();
    let mut skipped = Vec::new();
    for name in names {
        let mut key = Vec::new();
        crate::aliases::fold(name.as_bytes(), &mut key);
        let parents = || {
            let ends = key.iter().enumerate().filter(|(_, b)| **b == b'/');
            ends.map(|(end, _)| key[..end].to_vec())
        };
        let taken = files
            .get(&key)
            .or_else(|| folders.get(&key))
            .copied()
            .or_else(|| parents().find_map(|parent| files.get(&parent).copied()));
        if let Some(kept) = taken {
            skipped.push(((*name).to_owned(), kept.to_owned()));
            continue;
        }
        for parent in parents() {
            folders.entry(parent).or_insert(name);
        }
        files.insert(key, name);
    }
    skipped
}
impl Runner {
    pub(crate) async fn config(
        &self,
        root: &Path,
        key: &str,
        token: &Cancellation,
    ) -> Result<Option<String>> {
        let result = self
            .run(
                root,
                &["config", "-z", "--get-all", key],
                &[],
                token,
                65536,
                true,
            )
            .await?;
        if result.code == Some(1) {
            return Ok(None);
        }
        let raw = result.success()?;
        let value = raw
            .strip_suffix(&[0])
            .context("Invalid Git configuration.")?;
        ensure!(
            !value.contains(&0),
            "Multiple values for {key} are unsupported."
        );
        Ok(Some(std::str::from_utf8(value)?.to_owned()))
    }
    pub(crate) async fn transport_url(
        &self,
        s: &Snapshot,
        remote: &str,
        push: bool,
        token: &Cancellation,
    ) -> Result<String> {
        verify(&s.repo)?;
        ensure!(
            !remote.is_empty()
                && !remote.starts_with(['-', '.'])
                && remote
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b)),
            "Unsupported remote name."
        );
        let root = &s.repo.root.canonical;
        let url_args = if push {
            vec!["remote", "get-url", "--push", "--all", remote]
        } else {
            vec!["remote", "get-url", "--all", remote]
        };
        let bytes = self.read(root, &url_args, token).await?;
        let url =
            std::str::from_utf8(bytes.strip_suffix(b"\n").context("No remote URL")?)?.to_owned();
        ensure!(
            !url.contains('\n'),
            "Multiple remote endpoints require separate configuration."
        );
        endpoint(&url, self.isolated)?;
        let key = |name: &str| format!("remote.{remote}.{name}");
        let fetch = self.config(root, &key("fetch"), token).await?;
        ensure!(
            fetch.as_deref() == Some(&mapping(remote)),
            "Require a single heads-to-tracking refspec for this remote."
        );
        ensure!(
            self.config(root, &key("mirror"), token).await?.is_none()
                && self
                    .config(root, &key("uploadpack"), token)
                    .await?
                    .is_none()
                && self
                    .config(root, &key("receivepack"), token)
                    .await?
                    .is_none(),
            "Mirror or custom transport settings are unsupported."
        );
        let literal = if push {
            self.config(root, &key("pushurl"), token).await?
        } else {
            None
        };
        let literal = match literal {
            Some(v) => v,
            None => self
                .config(root, &key("url"), token)
                .await?
                .context("Missing URL.")?,
        };
        ensure!(
            literal == url,
            "URL rewriting is active. Configure an explicit endpoint."
        );
        if push {
            ensure!(
                self.config(root, "push.pushOption", token).await?.is_none(),
                "Configured push options require separate review."
            )
        }
        Ok(url)
    }
    pub async fn prepare(
        &self,
        s: &Snapshot,
        kind: Transfer,
        remote: &str,
        token: &Cancellation,
    ) -> Result<RemotePlan> {
        self.prepare_target(s, kind, remote, None, token).await
    }

    pub async fn prepare_target(
        &self,
        s: &Snapshot,
        kind: Transfer,
        remote: &str,
        destination: Option<&str>,
        token: &Cancellation,
    ) -> Result<RemotePlan> {
        if let Some(dest) = destination {
            ensure!(
                kind == Transfer::Publish
                    && !dest.is_empty()
                    && !dest.starts_with(['-', '/'])
                    && !dest.starts_with("refs/")
                    && !matches!(dest, "@" | "HEAD")
                    && !dest.chars().any(char::is_control),
                "Enter a short destination branch name such as topic/change."
            );
        }
        let root = &s.repo.root.canonical;
        let push = matches!(kind, Transfer::Push | Transfer::Publish | Transfer::Replace);
        let url = self.transport_url(s, remote, push, token).await?;
        let mut plan = RemotePlan {
            kind,
            remote: remote.into(),
            url,
            branch: String::new(),
            target: String::new(),
            previous: None,
            whole_history: false,
            truncated: false,
            commits: Vec::new(),
        };
        if kind == Transfer::Fetch {
            return Ok(plan);
        }
        let Some(Head::Attached(name, tip)) = &s.status.head else {
            bail!("Select a local branch with commits.")
        };
        let branch = std::str::from_utf8(name)?;
        plan.branch = branch.to_owned();
        let target = if kind == Transfer::Publish {
            ensure!(
                s.status.upstream.is_none(),
                "This branch already tracks a remote."
            );
            destination.unwrap_or(branch).to_owned()
        } else {
            let upstream = std::str::from_utf8(
                s.status
                    .upstream
                    .as_deref()
                    .context("Publish this branch first.")?,
            )?;
            upstream
                .strip_prefix(&format!("{remote}/"))
                .context("Choose the upstream remote.")?
                .to_owned()
        };
        self.read(
            root,
            &["check-ref-format", &format!("refs/heads/{target}")],
            token,
        )
        .await?;
        let previous = s
            .refs
            .iter()
            .find(|r| r.name == format!("refs/remotes/{remote}/{target}").as_bytes())
            .map(|r| r.tip.clone());
        if kind != Transfer::Publish {
            // Status displays a shortened upstream. Verify the actual remote
            // and its sole merge target before deriving a network destination.
            ensure!(
                self.config(root, &format!("branch.{branch}.remote"), token)
                    .await?
                    .as_deref()
                    == Some(remote)
                    && self
                        .config(root, &format!("branch.{branch}.merge"), token)
                        .await?
                        == Some(format!("refs/heads/{target}")),
                "The upstream mapping is ambiguous or changed. Inspect branch tracking first."
            );
        }
        let stopped = |reason| PushStop {
            repo: s.repo.clone(),
            source: tip.clone(),
            branch: branch.to_owned(),
            remote: remote.to_owned(),
            target: target.clone(),
            tracking: previous.clone(),
            reason,
        };
        if kind == Transfer::Push && previous.is_none() {
            return Err(stopped(PushReason::MissingTracking).into());
        }
        if kind == Transfer::Publish {
            let prefix = format!("refs/remotes/{remote}/");
            let inside =
                |a: &str, b: &str| a.strip_prefix(b).is_some_and(|rest| rest.starts_with('/'));
            for r in &s.refs {
                let Some(name) = std::str::from_utf8(&r.name)
                    .ok()
                    .and_then(|name| name.strip_prefix(&prefix))
                else {
                    continue;
                };
                let problem = if name == target {
                    TrackingProblem::SameName
                } else if inside(name, &target) || inside(&target, name) {
                    TrackingProblem::Overlaps(target.clone())
                } else {
                    continue;
                };
                return Err(StaleTracking {
                    repo: s.repo.clone(),
                    remote: remote.to_owned(),
                    branch: name.to_owned(),
                    tip: r.tip.clone(),
                    problem,
                }
                .into());
            }
        }
        ensure!(
            previous.is_none() == (kind == Transfer::Publish),
            "Unexpected tracking state. Fetch before continuing."
        );
        if push {
            let mut revisions = format!("{}\n", tip.full());
            if let Some(last) = &previous {
                if kind == Transfer::Replace {
                    if let Some(reason) = replacement_issue(s) {
                        bail!("{reason}");
                    }
                } else {
                    let test = self
                        .run(
                            root,
                            &[
                                "--no-replace-objects",
                                "merge-base",
                                "--is-ancestor",
                                last.full(),
                                tip.full(),
                            ],
                            &[],
                            token,
                            1024,
                            true,
                        )
                        .await?;
                    // Only exit 1 means a negative ancestry result.
                    // Missing objects and other Git errors stay distinct.
                    if test.code == Some(1) {
                        return Err(stopped(PushReason::NonFastForward).into());
                    }
                    test.success()?;
                }
                revisions.push_str(&format!("^{}\n", last.full()));
            } else {
                plan.whole_history = self.transport_url(s, remote, false, token).await? != plan.url;
                if !plan.whole_history {
                    // Only exclude the pinned direct tips of the chosen remote.
                    // --remotes would hide commits published to unrelated servers.
                    let prefix = format!("refs/remotes/{remote}/");
                    for r in s
                        .refs
                        .iter()
                        .filter(|r| r.name.starts_with(prefix.as_bytes()))
                    {
                        revisions.push_str(&format!("^{}\n", r.tip.full()));
                    }
                }
            }
            (plan.commits, plan.truncated) = self.transfer_log(s, &revisions, false, token).await?;
        } else {
            ensure!(
                s.status.clean(),
                "Commit or stash local changes before pulling."
            );
        }
        plan.previous = previous;
        plan.target = target;
        Ok(plan)
    }
}
impl Transaction<'_> {
    async fn observe_remote(&self, p: &RemotePlan) -> Result<Option<Oid>> {
        let dest = format!("refs/heads/{}", p.target);
        self.git
            .remote_id(self.root(), &p.url, &dest, &self.token)
            .await
    }
}
impl Runner {
    pub async fn observe_push_ref(
        &self,
        s: &Snapshot,
        remote: &str,
        url: &str,
        dest: &str,
        token: &Cancellation,
    ) -> Result<Option<Oid>> {
        ensure!(
            dest.starts_with("refs/heads/") || dest.starts_with("refs/tags/"),
            "Specify refs/heads/… or refs/tags/…"
        );
        let root = &s.repo.root.canonical;
        self.read(root, &["check-ref-format", dest], token)
            .await
            .context("Invalid ref name.")?;
        ensure!(
            self.transport_url(s, remote, true, token).await? == url,
            "Push URL changed. Review again."
        );
        let tip = self.remote_id(root, url, dest, token).await?;
        ensure!(
            self.transport_url(s, remote, true, token).await? == url,
            "Push URL changed during verification. Review again."
        );
        Ok(tip)
    }
    pub(super) async fn remote_id(
        &self,
        root: &Path,
        url: &str,
        dest: &str,
        token: &Cancellation,
    ) -> Result<Option<Oid>> {
        let data = self
            .read(root, &["ls-remote", "--refs", "--", url, dest], token)
            .await?;
        if data.is_empty() {
            return Ok(None);
        }
        let (id, name) = std::str::from_utf8(&data)?
            .trim_end_matches('\n')
            .split_once('\t')
            .context("Unexpected remote result")?;
        ensure!(name == dest, "Remote returned an unexpected reference.");
        Ok(Some(
            Oid::parse(id.as_bytes()).context("Invalid remote ID")?,
        ))
    }
}
impl Transaction<'_> {
    /// Push one ref. If Git was refused and the server still has what it had
    /// before, the outcome is known, and nothing needs to be verified later.
    async fn push_ref(
        &self,
        url: &str,
        args: &[&str],
        dest: &str,
        before: Option<&Oid>,
    ) -> Result<Vec<u8>> {
        let error = match self.send_to(url, args).await {
            Ok(report) => return Ok(report),
            Err(error) => error,
        };
        let Some(refused) = error.downcast_ref::<crate::runner::PushRefused>() else {
            return Err(error);
        };
        let now = self
            .git
            .remote_id(self.root(), url, dest, &self.token)
            .await;
        if now.is_ok_and(|now| now.as_ref() == before) {
            return Err(NotSent(refused.reason.clone()).into());
        }
        Err(error)
    }
    async fn send_to(&self, url: &str, args: &[&str]) -> Result<Vec<u8>> {
        verify(&self.plan.expected.repo)?;
        self.git
            .transfer_command(self.root(), url, args, &self.token)
            .await
    }
    /// An atomic fetch changes nothing when one name collides. Point at the
    /// tracking branch in the way, if this checkout really has it.
    fn blocked_fetch(&self, p: &RemotePlan, error: anyhow::Error) -> anyhow::Error {
        let s = &self.plan.expected;
        let prefix = format!("refs/remotes/{}/", p.remote);
        let Some(existing) = error
            .downcast_ref::<crate::runner::RefBlocked>()
            .map(|blocked| blocked.existing.clone())
        else {
            return error;
        };
        let known = s.refs.iter().find(|r| r.name == existing.as_bytes());
        match (existing.strip_prefix(&prefix), known) {
            (Some(branch), Some(reference)) => StaleTracking {
                repo: s.repo.clone(),
                remote: p.remote.clone(),
                branch: branch.to_owned(),
                tip: reference.tip.clone(),
                problem: TrackingProblem::StoppedFetch,
            }
            .into(),
            _ => error,
        }
    }
    async fn fetch(&self, p: &RemotePlan, without: &[(String, String)]) -> Result<()> {
        let map = mapping(&p.remote);
        let without: Vec<_> = without
            .iter()
            .map(|(name, _)| format!("^refs/heads/{name}"))
            .collect();
        let mut args = vec![
            "fetch",
            "--progress",
            "--atomic",
            "--no-tags",
            "--no-prune",
            "--no-recurse-submodules",
            "--refmap=",
            "--",
            &p.remote,
            &map,
        ];
        args.extend(without.iter().map(String::as_str));
        self.send_to(&p.url, &args).await.map(drop)
    }
    /// An atomic fetch fails as a whole if two server branches would be one
    /// file here. Pick the ones to leave out, each with the branch kept.
    async fn same_names(
        &self,
        p: &RemotePlan,
        error: &anyhow::Error,
    ) -> Option<Vec<(String, String)>> {
        use crate::runner::{RefBlocked, RefTaken};
        let s = &self.plan.expected;
        // Any other failure, such as a refused sign-in, must not contact the
        // server a second time. For these two it has already answered. Git
        // names packed and loose branches differently, so its text cannot tell
        // whether letter case is the cause. The list of branches can.
        if !(error.is::<RefBlocked>() || error.is::<RefTaken>())
            || self.token.canceled()
            || s.repo.common.canonical.join("reftable").is_dir()
        {
            return None;
        }
        let ignores_case = self
            .git
            .config(self.root(), "core.ignorecase", &self.token)
            .await
            .ok()
            .flatten()
            .is_some_and(|v| v.eq_ignore_ascii_case("true"));
        if !ignores_case {
            return None;
        }
        let listing = self
            .git
            .read(
                self.root(),
                &["ls-remote", "--heads", "--refs", "--", &p.url],
                &self.token,
            )
            .await
            .ok()?;
        let prefix = format!("refs/remotes/{}/", p.remote);
        let mut names: Vec<_> = listing
            .split(|b| *b == b'\n')
            .filter_map(|row| {
                let name = row.split(|b| *b == b'\t').nth(1)?;
                std::str::from_utf8(name.strip_prefix(b"refs/heads/")?).ok()
            })
            .collect();
        // Keep the upstream first, then what this checkout already tracks.
        let upstream = s
            .status
            .upstream
            .as_deref()
            .and_then(|name| std::str::from_utf8(name).ok())
            .and_then(|name| name.strip_prefix(&p.remote)?.strip_prefix('/'));
        names.sort_by_key(|name| {
            let full = format!("{prefix}{name}");
            let current =
                Some(*name) == upstream || (p.kind == Transfer::Pull && *name == p.target);
            (!current, !s.refs.iter().any(|r| r.name == full.as_bytes()))
        });
        let skipped = overlapping(&names);
        (!skipped.is_empty()).then_some(skipped)
    }
    /// Without any error Git can store a new branch in a folder that another
    /// one spelled differently. It then goes by a name the server lacks.
    async fn misfiled(
        &self,
        p: &RemotePlan,
        refs: &[arbor_domain::history::Reference],
    ) -> Result<String> {
        if !self.folds_refs().await? {
            return Ok(String::new());
        }
        // Git lists what it just fetched here, as the server spells it.
        let list = self.plan.expected.repo.git_dir.canonical.join("FETCH_HEAD");
        let Ok(list) = std::fs::read(list) else {
            return Ok(String::new());
        };
        let prefix = format!("refs/remotes/{}/", p.remote);
        let mut wrong = list.split(|b| *b == b'\n').filter_map(|row| {
            let row = row
                .split(|b| *b == b'\t')
                .nth(2)?
                .strip_prefix(b"branch '")?;
            let end = row.windows(5).position(|w| w == b"' of ")?;
            let full = [prefix.as_bytes(), &row[..end]].concat();
            if refs.iter().any(|r| r.name == full) {
                return None;
            }
            let stored = refs.iter().find(|r| crate::aliases::same(&r.name, &full))?;
            let shown = |name: &[u8]| arbor_domain::display_bytes(&name[prefix.len()..]);
            Some((shown(&full), shown(&stored.name)))
        });
        let Some((name, stored)) = wrong.next() else {
            return Ok(String::new());
        };
        let more = match wrong.count() {
            0 => String::new(),
            n => format!(" (and {n} more like it)"),
        };
        Ok(format!(
            ". This disk ignores letter case and lists {name} as {stored}{more}. Pull and Push cannot use it. Rename the branch on the server, or clone to a case-sensitive volume"
        ))
    }
    pub(super) async fn transfer(&mut self, p: &RemotePlan) -> Result<String> {
        let mut left_out = String::new();
        let summary = Box::pin(self.transfer_steps(p, &mut left_out)).await?;
        Ok(format!("{summary}{left_out}"))
    }
    async fn transfer_steps(&mut self, p: &RemotePlan, left_out: &mut String) -> Result<String> {
        let s = &self.plan.expected;
        ensure!(
            &self
                .git
                .prepare_target(
                    s,
                    p.kind,
                    &p.remote,
                    (p.kind == Transfer::Publish).then_some(p.target.as_str()),
                    &self.token
                )
                .await?
                == p,
            "Remote configuration changed. Review again."
        );
        if p.kind == Transfer::Pull {
            self.git.check_merge_options(s, &self.token).await?;
        }
        if matches!(p.kind, Transfer::Fetch | Transfer::Pull) {
            self.ready().await?;
            ensure!(
                self.git
                    .transport_url(s, &p.remote, false, &self.token)
                    .await?
                    == p.url,
                "Fetch URL changed. Review again."
            );
            match self.fetch(p, &[]).await {
                Ok(()) => {}
                Err(error) => match self.same_names(p, &error).await {
                    Some(skipped) => {
                        ensure!(
                            p.kind == Transfer::Fetch
                                || !skipped.iter().any(|(name, _)| *name == p.target),
                            "This disk ignores letter case, so it cannot track {} next to a branch with the same letters. Rename one on the server, or clone to a case-sensitive volume.",
                            p.target
                        );
                        self.fetch(p, &skipped)
                            .await
                            .map_err(|error| self.blocked_fetch(p, error))?;
                        if let Some((name, kept)) = skipped.first() {
                            let more = match skipped.len() {
                                1 => String::new(),
                                n => format!(" and {} more", n - 1),
                            };
                            *left_out = format!(
                                ". Left out {name}{more}. This disk ignores letter case and already tracks {kept}."
                            );
                        }
                    }
                    None => return Err(self.blocked_fetch(p, error)),
                },
            }
            let now = self.current().await?;
            ensure!(
                now.status.head == s.status.head && now.index == s.index,
                "Checkout changed during fetch."
            );
            left_out.push_str(&self.misfiled(p, &now.refs).await?);
            if p.kind == Transfer::Fetch {
                return Ok(format!("Fetched {}", p.remote));
            }
            let old = s
                .status
                .head
                .as_ref()
                .and_then(Head::oid)
                .context("Missing tip.")?;
            let target = now
                .refs
                .iter()
                .find(|r| r.name == format!("refs/remotes/{}/{}", p.remote, p.target).as_bytes())
                .context("Upstream unavailable.")?;
            let latest = self.observe_remote(p).await?;
            ensure!(
                latest.as_ref() == Some(&target.tip),
                "Upstream moved or is missing. Fetch again."
            );
            if old == &target.tip
                || self
                    .git
                    .run(
                        self.root(),
                        &["merge-base", "--is-ancestor", target.tip.full(), old.full()],
                        &[],
                        &self.token,
                        1024,
                        true,
                    )
                    .await?
                    .code
                    == Some(0)
            {
                return Ok("Already up to date".into());
            }
            if let Some((ahead, behind)) = now.status.divergence
                && ahead > 0
                && behind > 0
            {
                ensure!(
                    now.operation == Operation::Idle
                        && now.status.clean()
                        && now.status.upstream == s.status.upstream,
                    "Fetch completed. Checkout changed, so pull stopped."
                );
                self.diverged = Some(Arc::new(now));
                return Ok(format!(
                    "Fetched {} · {behind} incoming, {ahead} outgoing · branch unchanged",
                    p.remote
                ));
            }
            self.read(&["merge-base", "--is-ancestor", old.full(), target.tip.full()])
                .await
                .context("Fetched. Branches diverged. Inspect History before integrating.")?;
            self.git
                .check_blobs(&now, Some(old), &target.tip, &self.token)
                .await?;
            self.keep_modules(&target.tip).await?;
            self.protect_tip(old).await?;
            self.verify_backups(&self.token).await?;
            ensure!(
                now.operation == Operation::Idle
                    && now.status.clean()
                    && self.current().await? == now,
                "Checkout changed. Pull stopped after fetch."
            );
            self.run(
                &[
                    "merge",
                    "--no-overwrite-ignore",
                    "--ff-only",
                    "--no-autostash",
                    "--no-stat",
                    target.tip.full(),
                ],
                &[],
            )
            .await?;
            ensure!(
                self.current()
                    .await?
                    .status
                    .head
                    .as_ref()
                    .and_then(Head::oid)
                    == Some(&target.tip),
                "Inspect the resulting HEAD."
            );
            return Ok(format!("Fast-forwarded to {}", target.tip.short()));
        }
        let tip = s
            .status
            .head
            .as_ref()
            .and_then(Head::oid)
            .context("Missing local commit")?;
        if p.kind == Transfer::Publish {
            // The tracking branch would get another name than the server's.
            let tracking = format!("refs/remotes/{}/{}", p.remote, p.target);
            self.ensure_own_spelling(&tracking).await?;
        }
        let before = self.observe_remote(p).await?;
        if p.kind == Transfer::Push && before != p.previous {
            return Err(PushStop {
                repo: s.repo.clone(),
                source: tip.clone(),
                branch: p.branch.clone(),
                remote: p.remote.clone(),
                target: p.target.clone(),
                tracking: p.previous.clone(),
                reason: PushReason::RemoteChanged(before),
            }
            .into());
        }
        ensure!(
            before == p.previous,
            "Remote tip changed. Fetch and review the outgoing range."
        );
        self.ready().await?;
        let dest = format!("refs/heads/{}", p.target);
        let spec = format!("{}:{dest}", tip.full());
        let create = format!(
            "--force-with-lease={dest}:{}",
            p.previous.as_ref().map_or("", Oid::full)
        );
        let mut args = vec![
            "push",
            "--progress",
            "--porcelain",
            "--no-follow-tags",
            "--recurse-submodules=no",
        ];
        if matches!(p.kind, Transfer::Publish | Transfer::Replace) {
            args.push(&create)
        }
        // Credentials or server discovery may have taken a long time. Recheck
        // the named remote after observation and immediately before sending.
        ensure!(
            self.git
                .transport_url(s, &p.remote, true, &self.token)
                .await?
                == p.url,
            "Push URL changed during verification. Review the destination again."
        );
        args.extend(["--", &p.remote, &spec]);
        let output = self
            .push_ref(&p.url, &args, &dest, p.previous.as_ref())
            .await?;
        // The output of a pre-push hook comes along. The remote itself is asked
        // below, so only a result for another ref matters here.
        ensure!(
            crate::runner::push_results(&output)
                .all(|(_, refs, _)| refs.ends_with(format!(":{dest}").as_bytes())),
            "Git reported an update of another ref. Inspect the remote before you continue."
        );
        ensure!(
            self.observe_remote(p).await?.as_ref() == Some(tip),
            "Could not confirm the resulting remote tip."
        );
        if p.kind == Transfer::Publish {
            let fresh = self.current().await?;
            let tracking = format!("refs/remotes/{}/{}", p.remote, p.target);
            ensure!(
                fresh.status.head == s.status.head
                    && fresh.status.upstream.is_none()
                    && fresh
                        .refs
                        .iter()
                        .any(|entry| entry.name == tracking.as_bytes() && &entry.tip == tip)
                    && self
                        .git
                        .transport_url(&fresh, &p.remote, true, &self.token)
                        .await?
                        == p.url,
                "Published. Local branch or tracking changed. Inspect and set upstream separately."
            );
            self.run(
                &[
                    "branch",
                    &format!("--set-upstream-to={tracking}"),
                    "--",
                    &p.branch,
                ],
                &[],
            )
            .await
            .context("Published. Set upstream separately.")?;
            let after = self.current().await?;
            ensure!(
                after.status.head == s.status.head
                    && after.status.upstream.as_deref()
                        == Some(format!("{}/{}", p.remote, p.target).as_bytes()),
                "Published. Check the local tracking branch."
            );
        }
        Ok(format!(
            "{} {} to {}/{}",
            if p.kind == Transfer::Publish {
                "Published"
            } else {
                "Pushed"
            },
            tip.short(),
            p.remote,
            p.target
        ))
    }
}

impl Runner {
    async fn transfer_log(
        &self,
        s: &Snapshot,
        revisions: &str,
        displaced: bool,
        token: &Cancellation,
    ) -> Result<(Vec<TransferCommit>, bool)> {
        ensure!(
            !s.repo.common.canonical.join("info/grafts").try_exists()?,
            "Local grafts change the displayed ancestry. Inspect the outgoing history in Git."
        );
        let limit = if displaced { 100 } else { 50 };
        let data = self
            .run(
                &s.repo.root.canonical,
                &[
                    "--no-replace-objects",
                    "log",
                    "--no-show-signature",
                    "--no-color",
                    "--no-notes",
                    "--no-decorate",
                    "--no-patch",
                    "--encoding=UTF-8",
                    "-z",
                    "--format=%H%x00%s",
                    "-n",
                    &(limit + 1).to_string(),
                    "--stdin",
                ],
                revisions.as_bytes(),
                token,
                2 * MIB,
                true,
            )
            .await?
            .success()?;
        if data.is_empty() {
            return Ok((Vec::new(), false));
        }
        let fields = data
            .strip_suffix(&[0])
            .context("Incomplete transfer history.")?
            .split(|b| *b == 0)
            .collect::<Vec<_>>();
        let (pairs, rest) = fields.as_chunks::<2>();
        ensure!(
            rest.is_empty() && pairs.len() <= limit + 1,
            "Invalid transfer history."
        );
        let rows = pairs
            .iter()
            .take(limit)
            .map(|[raw, subject]| {
                let id = Oid::parse(raw).context("Invalid transfer commit.")?;
                Ok(TransferCommit {
                    id,
                    subject: arbor_domain::display_bytes(subject),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok((rows, pairs.len() > limit))
    }

    pub async fn inspect_replace(
        &self,
        s: &Snapshot,
        p: &RemotePlan,
        token: &Cancellation,
    ) -> Result<ReplacementReview> {
        ensure!(
            p.kind == Transfer::Replace && &self.prepare(s, p.kind, &p.remote, token).await? == p,
            "Destination changed."
        );
        let tip = s
            .status
            .head
            .as_ref()
            .and_then(Head::oid)
            .context("Missing tip")?;
        let observed = p.previous.as_ref().context("Unknown remote branch.")?;
        let dest = format!("refs/heads/{}", p.target);
        let root = &s.repo.root.canonical;
        let data = self
            .read(
                root,
                &["ls-remote", "--symref", "--", &p.url, "HEAD", &dest],
                token,
            )
            .await?;
        let text = std::str::from_utf8(&data)?;
        let default = text
            .lines()
            .find_map(|r| r.strip_prefix("ref: ")?.strip_suffix("\tHEAD"))
            .context("Unknown remote default. Replacement disabled.")?;
        ensure!(
            default.starts_with("refs/heads/") && default != dest,
            "Cannot replace the default branch."
        );
        ensure!(
            text.lines()
                .any(|r| r == format!("{}\t{dest}", observed.full())),
            "Tracking ref is stale. Fetch and compare again."
        );
        let revisions = format!("{}\n^{}\n", observed.full(), tip.full());
        let (displaced, more) = self.transfer_log(s, &revisions, true, token).await?;
        ensure!(
            !displaced.is_empty() && !more,
            "Expected 1 to 100 displaced commits. Use normal Push when possible."
        );
        Ok(ReplacementReview {
            default_ref: default.to_owned(),
            displaced,
        })
    }
}

impl Transaction<'_> {
    pub(super) async fn publish_tag(
        &mut self,
        name: &str,
        id: &Oid,
        remote: &str,
        url: &str,
    ) -> Result<String> {
        let s = &self.plan.expected;
        let full = format!("refs/tags/{name}");
        ensure!(
            s.refs
                .iter()
                .any(|r| r.name == full.as_bytes() && r.object == *id),
            "Tag object changed."
        );
        ensure!(
            self.git.transport_url(s, remote, true, &self.token).await? == url,
            "Push URL changed."
        );
        let query = ["ls-remote", "--refs", "--", url, &full];
        ensure!(
            self.read(&query).await?.is_empty(),
            "Tag already exists at destination."
        );
        self.ready().await?;
        ensure!(
            self.git.transport_url(s, remote, true, &self.token).await? == url,
            "Tag destination changed during verification. Review again."
        );
        self.push_ref(
            url,
            &[
                "push",
                "--progress",
                "--porcelain",
                "--no-follow-tags",
                "--recurse-submodules=no",
                &format!("--force-with-lease={full}:"),
                "--",
                remote,
                &format!("{}:{full}", id.full()),
            ],
            &full,
            None,
        )
        .await?;
        ensure!(
            self.read(&query).await? == format!("{}\t{full}\n", id.full()).as_bytes(),
            "Could not confirm the resulting remote tag."
        );
        Ok(format!("Published {name} to {remote}"))
    }
}
