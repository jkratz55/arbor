use super::*;
use crate::setup::endpoint;
use arbor_app::operations::{ReferenceEdit, Remote};
fn remote_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['.', '-'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
impl Runner {
    /// The remotes Arbor can manage, and the names of all others. One with an
    /// unusual name or address must not hide the rest.
    pub async fn remote_list(
        &self,
        repo: &Checkout,
        token: &Cancellation,
    ) -> Result<(Vec<Remote>, Vec<String>)> {
        verify(repo)?;
        let root = &repo.root.canonical;
        let names = self.read(root, &["remote"], token).await?;
        let mut rows = vec![];
        let mut unsupported = vec![];
        for name in names.split(|b| *b == b'\n').filter(|name| !name.is_empty()) {
            match self.managed_remote(root, name, token).await {
                Ok(remote) => rows.push(remote),
                Err(_) if !token.canceled() => {
                    unsupported.push(arbor_domain::display_bytes(name));
                }
                Err(error) => return Err(error),
            }
        }
        Ok((rows, unsupported))
    }
    async fn managed_remote(
        &self,
        root: &Path,
        name: &[u8],
        token: &Cancellation,
    ) -> Result<Remote> {
        let name = std::str::from_utf8(name)?;
        ensure!(remote_name(name), "Unsupported remote name");
        let url = self
            .config(root, &format!("remote.{name}.url"), token)
            .await?
            .context("Missing remote URL")?;
        endpoint(&url, self.isolated)?;
        let push = self
            .config(root, &format!("remote.{name}.pushurl"), token)
            .await?;
        if let Some(value) = &push {
            endpoint(value, self.isolated)?;
        }
        Ok(Remote {
            name: name.into(),
            fetch: url,
            push,
        })
    }
}
impl Transaction<'_> {
    /// Whether refs whose names differ only by letter case share a file.
    pub(super) async fn folds_refs(&self) -> Result<bool> {
        let common = &self.plan.expected.repo.common.canonical;
        Ok(!common.join("reftable").is_dir()
            && self
                .git
                .config(self.root(), "core.ignorecase", &self.token)
                .await?
                .is_some_and(|v| v.eq_ignore_ascii_case("true")))
    }
    /// Git would store this ref under the name of another one, and lose it or
    /// move the other one later.
    pub(super) async fn ensure_own_spelling(&self, full: &str) -> Result<()> {
        let refs = &self.plan.expected.refs;
        if refs.iter().any(|r| r.name == full.as_bytes()) {
            return Ok(());
        }
        let taken = refs
            .iter()
            .find_map(|r| crate::aliases::respelled(full.as_bytes(), &r.name));
        if let Some(taken) = taken
            && self.folds_refs().await?
        {
            let short = |name: &[u8]| {
                let name = ["refs/heads/", "refs/tags/", "refs/remotes/"]
                    .iter()
                    .find_map(|kind| name.strip_prefix(kind.as_bytes()))
                    .unwrap_or(name);
                arbor_domain::display_bytes(name)
            };
            bail!(
                "This disk ignores letter case, and {} already exists. Use the same letters, or choose another name.",
                short(taken)
            );
        }
        Ok(())
    }
    /// Two branches with the same letters, made elsewhere. Any change to one
    /// can reach the other here.
    pub(super) async fn ensure_distinct(&self, branch: &str) -> Result<()> {
        let full = format!("refs/heads/{branch}");
        let twin =
            self.plan.expected.refs.iter().find(|r| {
                r.name != full.as_bytes() && crate::aliases::same(&r.name, full.as_bytes())
            });
        if let Some(twin) = twin
            && self.folds_refs().await?
        {
            bail!(
                "{} differs from {branch} only by letter case, and this disk cannot tell them apart. Create a branch with another name at each commit first, then remove both with Git.",
                arbor_domain::display_bytes(&twin.name[b"refs/heads/".len()..])
            );
        }
        Ok(())
    }
    /// Two remotes whose names differ only by letter case would share their
    /// tracking branches here.
    async fn ensure_own_remote(&self, name: &str) -> Result<()> {
        self.ensure_own_spelling(&format!("refs/remotes/{name}/HEAD"))
            .await?;
        let (list, others) = self
            .git
            .remote_list(&self.plan.expected.repo, &self.token)
            .await?;
        let twin = list
            .iter()
            .map(|remote| &remote.name)
            .chain(&others)
            .find(|other| {
                *other != name && crate::aliases::same(other.as_bytes(), name.as_bytes())
            });
        if let Some(twin) = twin
            && self.folds_refs().await?
        {
            bail!(
                "This disk ignores letter case, and the remote {twin} already exists. Choose another name."
            );
        }
        Ok(())
    }
    pub(super) async fn ensure_free_ref(&self, full: &str) -> Result<()> {
        self.ensure_own_spelling(full).await?;
        let indirect = self
            .git
            .run(
                self.root(),
                &["symbolic-ref", "-q", full],
                &[],
                &self.token,
                65536,
                true,
            )
            .await?;
        ensure!(
            indirect.code == Some(1)
                && !self
                    .plan
                    .expected
                    .refs
                    .iter()
                    .any(|r| r.name == full.as_bytes()),
            "That reference name is already in use."
        );
        Ok(())
    }
    pub(super) async fn reference(&mut self, op: &ReferenceEdit) -> Result<String> {
        use ReferenceEdit::*;
        let s = &self.plan.expected;
        let has = |name: &str, id: &Oid| {
            s.refs
                .iter()
                .any(|r| r.name == name.as_bytes() && r.object == *id)
        };
        match op {
            Rename(approved, _) | Delete(approved) => {
                let name = &approved.name;
                self.valid_name(name).await?;
                ensure!(
                    self.git.branch_review(s, name, &self.token).await? == **approved,
                    "Branch, tracking or worktree changed. Inspect the branch again."
                );
                self.ensure_distinct(name).await?;
                let old = format!("refs/heads/{name}");
                if let Rename(_, new) = op {
                    if let Some(reason) = approved.rename_issue() {
                        bail!("{reason}");
                    }
                    self.valid_name(new).await?;
                    // Git moves HEAD along only if it has the same letters. It
                    // would point at a branch that no longer exists.
                    if let Some(owner) = &approved.owner {
                        let args = ["symbolic-ref", "-q", "HEAD"];
                        let head = self.git.read(owner, &args, &self.token).await?;
                        ensure!(
                            head.trim_ascii_end() == old.as_bytes(),
                            "HEAD spells {name} with other letters, so Git cannot rename it safely. Run git checkout {name} there first."
                        );
                    }
                    ensure!(
                        name == new
                            || !crate::aliases::same(name.as_bytes(), new.as_bytes())
                            || !self.folds_refs().await?,
                        "This disk ignores letter case. To change only the letters of {name}, rename it to another name first, then to {new}."
                    );
                    let new_ref = format!("refs/heads/{new}");
                    self.ensure_free_ref(&new_ref).await?;
                    ensure!(
                        !self
                            .git
                            .branch_config(&s.repo, new, false, &self.token)
                            .await?
                            .1,
                        "The new name already has branch settings. Choose another name."
                    );
                    self.ready().await?;
                    ensure!(
                        self.git.branch_review(s, name, &self.token).await? == **approved,
                        "Branch changed. Review again."
                    );
                    self.run(&["branch", "-m", name, new], &[]).await?;
                    let after = self.current().await?;
                    let renamed = self.git.branch_review(&after, new, &self.token).await?;
                    let expected = if approved.current() {
                        Some(Head::Attached(
                            new.as_bytes().to_vec(),
                            approved.tip.clone(),
                        ))
                    } else {
                        approved.base.clone()
                    };
                    ensure!(
                        after.status.head == expected
                            && after.index == s.index
                            && !after.refs.iter().any(|r| r.name == old.as_bytes())
                            && renamed.tip == approved.tip
                            && renamed.config == approved.config
                            && renamed.upstream == approved.upstream
                            && renamed.upstream_tip == approved.upstream_tip
                            && renamed.owner == approved.owner
                            && !renamed.inherited,
                        "Verify the renamed branch, worktree and upstream in Git."
                    );
                    self.verified_head = expected;
                } else {
                    if let Some(reason) = approved.delete_issue() {
                        bail!("{reason}");
                    }
                    self.protect_tip(&approved.tip).await?;
                    self.ready().await?;
                    ensure!(
                        self.git.branch_review(s, name, &self.token).await? == **approved,
                        "Branch changed. Review again."
                    );
                    self.run(&["branch", "-d", name], &[]).await?;
                    let after = self.current().await?;
                    ensure!(
                        after.status.head == approved.base
                            && after.index == s.index
                            && !after.refs.iter().any(|r| r.name == old.as_bytes()),
                        "Verify the deleted branch and checkout in Git."
                    );
                    self.verified_head = approved.base.clone();
                }
            }
            Tag(name, id, message) => {
                ensure!(!name.starts_with('-'), "Invalid tag");
                let full = format!("refs/tags/{name}");
                self.read(&["check-ref-format", &full]).await?;
                self.ensure_free_ref(&full).await?;
                ensure!(
                    self.read(&["--no-replace-objects", "cat-file", "-t", id.full()])
                        .await?
                        == b"commit\n",
                    "Choose a commit as the tag target."
                );
                if let Some(text) = message {
                    ensure!(
                        !text.trim().is_empty() && !text.contains('\0') && text.len() <= 512 * 1024,
                        "Enter an annotation of up to 512 KiB."
                    );
                } else {
                    let sign = self
                        .git
                        .run(
                            self.root(),
                            &["config", "--bool", "--get", "tag.gpgSign"],
                            &[],
                            &self.token,
                            1024,
                            true,
                        )
                        .await?;
                    ensure!(
                        sign.code == Some(1) || sign.success()?.trim_ascii() == b"false",
                        "Signing is enabled for tags. Choose an annotated tag."
                    );
                }
                self.ready().await?;
                if let Some(message) = message {
                    // Git appends a signature directly to the last line.
                    let mut message = message.clone();
                    if !message.ends_with('\n') {
                        message.push('\n');
                    }
                    self.run(
                        &[
                            "tag",
                            "-a",
                            "--cleanup=verbatim",
                            "-F",
                            "-",
                            name,
                            id.full(),
                        ],
                        message.as_bytes(),
                    )
                    .await?;
                    let signing = self
                        .git
                        .run(
                            self.root(),
                            &["config", "--type=bool", "--get", "tag.gpgSign"],
                            &[],
                            &self.token,
                            1024,
                            true,
                        )
                        .await?;
                    if signing.code == Some(0) && signing.bytes.trim_ascii() == b"true" {
                        let stored = self.read(&["cat-file", "tag", &full]).await?;
                        ensure!(
                            stored
                                .split(|b| *b == b'\n')
                                .any(|line| line.starts_with(b"-----BEGIN ")),
                            "Git created the tag without a readable signature. Check the signing settings, then delete the tag and try again."
                        );
                    }
                } else {
                    self.run(&["tag", name, id.full()], &[]).await?;
                }
                let after = self.current().await?;
                ensure!(
                    after.refs.iter().any(|r| r.name == full.as_bytes()
                        && r.tip == *id
                        && (r.object != *id) == message.is_some()),
                    "Tag type or target differs from the review. Inspect it in Git."
                );
            }
            Untag(name, id) => {
                let full = format!("refs/tags/{name}");
                ensure!(has(&full, id), "Tag changed");
                self.protect_tip(id).await?;
                self.ready().await?;
                self.run(&["update-ref", "--no-deref", "-d", &full, id.full()], &[])
                    .await?;
                ensure!(
                    !self
                        .current()
                        .await?
                        .refs
                        .iter()
                        .any(|r| r.name == full.as_bytes()),
                    "Verify the deleted tag in Git."
                );
            }
            Untrack {
                remote,
                branch,
                tip,
            } => {
                let full = format!("refs/remotes/{remote}/{branch}");
                ensure!(
                    has(&full, tip),
                    "The tracking branch changed. Fetch and review again."
                );
                let url = self
                    .git
                    .transport_url(s, remote, false, &self.token)
                    .await?;
                let served = format!("refs/heads/{branch}");
                ensure!(
                    self.git
                        .remote_id(self.root(), &url, &served, &self.token)
                        .await?
                        .is_none(),
                    "{remote} still has this branch. Fetch to update the tracking branch instead."
                );
                self.protect_tip(tip).await?;
                self.ready().await?;
                self.run(&["update-ref", "--no-deref", "-d", &full, tip.full()], &[])
                    .await?;
                ensure!(
                    !self
                        .current()
                        .await?
                        .refs
                        .iter()
                        .any(|r| r.name == full.as_bytes()),
                    "Verify the deleted tracking branch in Git."
                );
            }
            RemoteAdd(name, url) => {
                ensure!(remote_name(name), "Invalid remote name.");
                endpoint(url, self.git.isolated)?;
                self.ensure_own_remote(name).await?;
                self.ready().await?;
                self.run(&["remote", "add", name, url], &[]).await?;
                ensure!(
                    self.git
                        .remote_list(&s.repo, &self.token)
                        .await?
                        .0
                        .contains(&Remote {
                            name: name.clone(),
                            fetch: url.clone(),
                            push: None
                        }),
                    "Verify the new remote in Git."
                );
            }
            RemoteRename(previous, _)
            | RemoteSet(previous, _)
            | RemotePush(previous, _)
            | RemoteRemove(previous) => {
                let name = &previous.name;
                let mut desired = previous.clone();
                match op {
                    RemoteSet(_, new) => {
                        endpoint(new, self.git.isolated)?;
                        desired.fetch.clone_from(new)
                    }
                    RemoteRename(_, new) => {
                        ensure!(
                            remote_name(new) && new != name,
                            "Enter a different, valid remote name."
                        );
                        self.ensure_own_remote(new).await?;
                        // Git would rename the remote, then stop halfway.
                        let prefix = format!("refs/remotes/{new}/");
                        if let Some(old) = s
                            .refs
                            .iter()
                            .find(|r| r.name.starts_with(prefix.as_bytes()))
                        {
                            bail!(
                                "Tracking branches from an earlier remote named {new} remain, such as {}. Delete them or choose another name.",
                                arbor_domain::display_bytes(&old.name[b"refs/remotes/".len()..])
                            );
                        }
                        desired.name.clone_from(new)
                    }
                    RemotePush(_, new) => {
                        if let Some(url) = new {
                            endpoint(url, self.git.isolated)?;
                        }
                        desired.push.clone_from(new)
                    }
                    RemoteRemove(_) => {}
                    _ => unreachable!(),
                }
                ensure!(
                    matches!(op, RemoteRemove(_)) || desired != *previous,
                    "No address change."
                );
                ensure!(
                    self.git
                        .remote_list(&s.repo, &self.token)
                        .await?
                        .0
                        .contains(previous),
                    "Remote configuration changed. Review again."
                );
                let expected = format!("+refs/heads/*:refs/remotes/{name}/*");
                ensure!(
                    self.git
                        .config(self.root(), &format!("remote.{name}.fetch"), &self.token)
                        .await?
                        .as_ref()
                        == Some(&expected),
                    "Custom refspecs require manual review."
                );
                for (key, expected) in [
                    ("url", Some(previous.fetch.as_str())),
                    ("pushurl", previous.push.as_deref()),
                    ("fetch", Some(expected.as_str())),
                ] {
                    let value = self
                        .git
                        .scoped(
                            self.root(),
                            &format!("remote.{name}.{key}"),
                            false,
                            &self.token,
                        )
                        .await?;
                    ensure!(
                        value.as_deref() == expected,
                        "Manage inherited remote configuration in Git."
                    );
                }
                if matches!(op, RemoteRemove(..)) {
                    let prefix = format!("refs/remotes/{name}/");
                    let copies = s
                        .refs
                        .iter()
                        .filter(|r| r.name.starts_with(prefix.as_bytes()))
                        .enumerate()
                        .map(|(i, r)| {
                            let name = format!("refs/arbor/recovery/{}-{i}", self.id);
                            (name, r.object.clone())
                        })
                        .collect();
                    self.protect_refs(copies).await?;
                }
                self.ready().await?;
                let (before, others) = self.git.remote_list(&s.repo, &self.token).await?;
                ensure!(
                    before.contains(previous),
                    "Remote configuration changed. Review again."
                );
                match op {
                    RemoteSet(_, new) => {
                        self.run(&["remote", "set-url", name, new], &[]).await?;
                    }
                    RemotePush(_, Some(new)) => {
                        self.run(&["remote", "set-url", "--push", name, new], &[])
                            .await?;
                    }
                    RemotePush(_, None) => {
                        let old = previous.push.as_ref().context("No separate push URL.")?;
                        self.run(
                            &[
                                "config",
                                "--local",
                                "--fixed-value",
                                "--unset",
                                &format!("remote.{name}.pushurl"),
                                old,
                            ],
                            &[],
                        )
                        .await?;
                    }
                    RemoteRename(_, new) => {
                        self.run(&["remote", "rename", name, new], &[]).await?;
                    }
                    RemoteRemove(_) => {
                        self.run(&["remote", "remove", name], &[]).await?;
                    }
                    _ => unreachable!(),
                }
                let (after, now) = self.git.remote_list(&s.repo, &self.token).await?;
                let removed = matches!(op, RemoteRemove(_));
                ensure!(
                    others == now
                        && before
                            .iter()
                            .filter(|v| *v != previous)
                            .all(|v| after.contains(v))
                        && after.len() + usize::from(removed) == before.len()
                        && !after.contains(previous)
                        && (removed || after.contains(&desired)),
                    "Remote configuration differs from the preview. Check Git configuration."
                );
            }
        }
        Ok(format!("{} completed", op.title()))
    }
}

impl Transaction<'_> {
    pub(super) async fn restore_tag(&mut self, id: i64, name: &str) -> Result<String> {
        let s = &self.plan.expected;
        let archive = self
            .store
            .archives(&s.repo)?
            .into_iter()
            .find(|e| e.id == id && e.label == "Delete tag")
            .context("Tag backup unavailable.")?;
        let oid = archive.oid.context("Missing tag object.")?;
        ensure!(
            !name.starts_with('-') && archive.locator.starts_with("refs/arbor/recovery/"),
            "Invalid tag or protection."
        );
        let full = format!("refs/tags/{name}");
        self.read(&["check-ref-format", &full]).await?;
        self.ensure_free_ref(&full).await?;
        ensure!(
            self.read(&["show-ref", "--verify", "--hash", &archive.locator])
                .await?
                .trim_ascii()
                == oid.full().as_bytes(),
            "The protected tag has changed."
        );
        self.ready().await?;
        self.run(
            &[
                "update-ref",
                "--no-deref",
                &full,
                oid.full(),
                &"0".repeat(oid.full().len()),
            ],
            &[],
        )
        .await?;
        ensure!(
            self.current()
                .await?
                .refs
                .iter()
                .any(|r| r.name == full.as_bytes() && r.object == oid),
            "Verify the restored tag."
        );
        Ok(format!("Restored {name} at {}", oid.short()))
    }
    pub(super) async fn track(
        &mut self,
        local: &str,
        upstream: &str,
        tip: &Oid,
        checkout: bool,
    ) -> Result<String> {
        let s = &self.plan.expected;
        self.valid_name(local).await?;
        let (remote, target) = upstream
            .split_once('/')
            .context("Choose a remote branch.")?;
        let remote_ref = format!("refs/remotes/{upstream}");
        ensure!(
            remote_name(remote)
                && s.refs
                    .iter()
                    .any(|r| r.name == remote_ref.as_bytes() && &r.tip == tip),
            "Tracking ref changed. Fetch and review again."
        );
        let configured = self
            .git
            .config(self.root(), &format!("remote.{remote}.fetch"), &self.token)
            .await?;
        ensure!(
            configured == Some(format!("+refs/heads/*:refs/remotes/{remote}/*")),
            "Unsupported remote mapping."
        );
        let mut note = String::new();
        if checkout {
            ensure!(
                s.status.clean()
                    && !s
                        .refs
                        .iter()
                        .any(|r| r.name == format!("refs/heads/{local}").as_bytes()),
                "Choose a new local name and clean checkout."
            );
            self.ensure_own_spelling(&format!("refs/heads/{local}"))
                .await?;
            let current = s.status.head.as_ref().and_then(Head::oid);
            self.git.check_blobs(s, current, tip, &self.token).await?;
            self.keep_modules(tip).await?;
            let kept = self.keep_detached().await?;
            self.ready().await?;
            let head = Head::Attached(local.as_bytes().to_owned(), tip.clone());
            note = self
                .switch(
                    &[
                        "switch",
                        "--no-overwrite-ignore",
                        "--no-recurse-submodules",
                        "--track=direct",
                        "-c",
                        local,
                        &remote_ref,
                    ],
                    &head,
                )
                .await?;
            note.push_str(&kept);
        } else {
            ensure!(
                matches!(&s.status.head,Some(Head::Attached(name,_)) if name==local.as_bytes())
                    && s.status.upstream.is_none(),
                "Choose a branch without an upstream."
            );
            self.ready().await?;
            self.run(
                &["branch", &format!("--set-upstream-to={remote_ref}"), local],
                &[],
            )
            .await?;
        }
        let after = self.current().await?;
        let expected = if checkout {
            Some(Head::Attached(local.as_bytes().to_owned(), tip.clone()))
        } else {
            s.status.head.clone()
        };
        ensure!(
            after.status.head == expected
                && after.status.upstream.as_deref() == Some(upstream.as_bytes())
                && self
                    .git
                    .config(self.root(), &format!("branch.{local}.merge"), &self.token)
                    .await?
                    == Some(format!("refs/heads/{target}"))
                && self
                    .git
                    .config(self.root(), &format!("branch.{local}.remote"), &self.token)
                    .await?
                    .as_deref()
                    == Some(remote),
            "Verify the branch and tracking configuration."
        );
        Ok(format!("{local} tracks {upstream}{note}"))
    }
}
