use super::*;
use arbor_app::Setting;
const KEYS: [&str; 5] = [
    "user.name",
    "user.email",
    "user.signingkey",
    "commit.gpgsign",
    "gpg.format",
];

impl Runner {
    pub(super) async fn scoped(
        &self,
        root: &Path,
        key: &str,
        global: bool,
        token: &Cancellation,
    ) -> Result<Option<String>> {
        let scope = if global { "--global" } else { "--local" };
        let result = self
            .run(
                root,
                &["config", scope, "-z", "--get-all", key],
                &[],
                token,
                65536,
                true,
            )
            .await?;
        if result.code == Some(1) {
            return Ok(None);
        }
        let data = result.success()?;
        let value = data.strip_suffix(&[0]).context("Invalid setting")?;
        ensure!(
            !value.contains(&0),
            "Multiple values in this scope. Edit using Git."
        );
        Ok(Some(std::str::from_utf8(value)?.to_owned()))
    }
    pub async fn settings(&self, repo: &Checkout, token: &Cancellation) -> Result<Vec<Setting>> {
        verify(repo)?;
        let root = &repo.root.canonical;
        let mut rows = Vec::new();
        for key in KEYS {
            let result = self
                .run(
                    root,
                    &[
                        "config",
                        "--show-origin",
                        "--show-scope",
                        "--null",
                        "--get",
                        key,
                    ],
                    &[],
                    token,
                    65536,
                    true,
                )
                .await?;
            let (effective, origin) = if result.code == Some(1) {
                ("Unset".into(), None)
            } else {
                let raw = result.success()?;
                let mut parts = raw
                    .strip_suffix(&[0])
                    .context("Incomplete Git setting")?
                    .split(|b| *b == 0);
                let mut next = || {
                    parts
                        .next()
                        .map(arbor_domain::display_bytes)
                        .context("Missing Git setting field")
                };
                let scope = next()?;
                let source = next()?;
                let value = next()?;
                ensure!(parts.next().is_none(), "Unexpected Git setting fields");
                (value, Some(format!("{scope} · {source}")))
            };
            rows.push(Setting {
                origin,
                key: key.into(),
                effective,
                global: self.scoped(root, key, true, token).await?,
                local: self.scoped(root, key, false, token).await?,
            })
        }
        Ok(rows)
    }
}
impl Transaction<'_> {
    pub(super) async fn setting(
        &mut self,
        global: bool,
        key: &str,
        before: &Option<String>,
        value: &str,
    ) -> Result<String> {
        ensure!(
            KEYS.contains(&key)
                && !value.trim().is_empty()
                && value.len() <= 1024
                && !value.chars().any(char::is_control),
            "Unsupported key or value."
        );
        match key {
            "commit.gpgsign" => ensure!(matches!(value, "true" | "false"), "Use true or false."),
            "gpg.format" => ensure!(
                matches!(value, "ssh" | "openpgp" | "x509"),
                "Use ssh, openpgp or x509."
            ),
            "user.email" | "user.name" => ensure!(
                !value.contains(['<', '>']),
                "Enter the value without angle brackets."
            ),
            _ => {}
        }
        self.ready().await?;
        ensure!(
            &self
                .git
                .scoped(self.root(), key, global, &self.token)
                .await?
                == before,
            "Configuration changed. Review the new value first."
        );
        let scope = if global { "--global" } else { "--local" };
        self.run(&["config", scope, "--", key, value], &[]).await?;
        ensure!(
            self.git
                .scoped(self.root(), key, global, &self.token)
                .await?
                .as_deref()
                == Some(value),
            "Configuration change needs inspection."
        );
        let effective = self.read(&["config", "--get", key]).await?;
        Ok(if effective.strip_suffix(b"\n") == Some(value.as_bytes()) {
            format!("Updated {key}")
        } else {
            format!("Saved {key}. A different scope overrides this value.")
        })
    }
    pub(super) async fn check_publication(&self, id: &Oid) -> Result<()> {
        let known = self
            .store
            .publication_candidates(&self.plan.expected.repo)?;
        // Check all linked checkouts and all retained operations, including uncertain pushes.
        for group in known.chunks(200) {
            let mut args = vec!["merge-base", "--independent"];
            args.push(id.full());
            for sent in group {
                ensure!(
                    sent != id,
                    "A previous push may have published this commit."
                );
                args.push(sent.full());
            }
            let independent = self.read(&args).await.context(
                "Cannot verify earlier push ancestry. Create a recovery branch instead.",
            )?;
            ensure!(
                independent
                    .split(|b| *b == b'\n')
                    .any(|line| line == id.full().as_bytes()),
                "An earlier push may include this commit."
            );
        }
        Ok(())
    }
    pub(super) async fn unpublished(&self, id: &Oid) -> Result<()> {
        self.git
            .rewrite_evidence(&self.plan.expected, id, &self.token)
            .await?;
        self.check_publication(id).await
    }
}

impl Runner {
    pub(crate) async fn identity(
        &self,
        root: &Path,
        token: &Cancellation,
    ) -> Result<Option<arbor_domain::Identity>> {
        let ident = async |key: &str| -> Result<Option<String>> {
            let output = self
                .run(root, &["var", key], &[], token, 65536, true)
                .await?;
            if output.code != Some(0) {
                return Ok(None);
            }
            let Some(i) = output.bytes.iter().rposition(|b| *b == b'>') else {
                return Ok(None);
            };
            Ok(Some(arbor_domain::display_bytes(&output.bytes[..=i])))
        };
        let (author, committer, signing) = tokio::join!(
            ident("GIT_AUTHOR_IDENT"),
            ident("GIT_COMMITTER_IDENT"),
            self.run(
                root,
                &["config", "--bool", "--get", "commit.gpgsign"],
                &[],
                token,
                1024,
                true
            )
        );
        let signing = signing?;
        let (Some(author), Some(committer)) = (author?, committer?) else {
            return Ok(None);
        };
        if !matches!(signing.code, Some(0 | 1)) {
            return Ok(None);
        }
        let signing_settings = if signing.bytes.trim_ascii() == b"true" {
            // Bind both spellings of the OpenPGP program, all supported
            // signing formats, and the fallback SSH key command. Preserve
            // configuration order and boundaries across scopes and includes.
            const POLICY: &str = r"^(user\.signingkey|gpg\.(format|program|(openpgp|ssh|x509)\.program|ssh\.defaultkeycommand))$";
            let policy = self
                .run(
                    root,
                    &["config", "-z", "--get-regexp", POLICY],
                    &[],
                    token,
                    65536,
                    true,
                )
                .await?;
            match policy.code {
                Some(0) if policy.bytes.ends_with(&[0]) => {
                    Some(*blake3::hash(&policy.bytes).as_bytes())
                }
                Some(1) if policy.bytes.is_empty() => Some(*blake3::hash(&[]).as_bytes()),
                _ => return Ok(None),
            }
        } else {
            None
        };
        Ok(Some(arbor_domain::Identity {
            author,
            committer,
            signing_settings,
        }))
    }
}

impl Runner {
    pub(crate) async fn rewrite_evidence(
        &self,
        s: &Snapshot,
        id: &Oid,
        token: &Cancellation,
    ) -> Result<()> {
        let root = &s.repo.root.canonical;
        if let Some(problem) = arbor_app::operations::rewrite_branch_issue(s.status.head.as_ref()) {
            bail!("{problem}")
        }
        ensure!(
            self.read(
                root,
                &[
                    "for-each-ref",
                    "--contains",
                    id.full(),
                    "--format=%(refname)",
                    "refs/remotes",
                    "refs/tags"
                ],
                token
            )
            .await?
            .is_empty(),
            "This commit is reachable from a tag or remote tracking branch."
        );
        ensure!(
            self.read(root, &["rev-parse", "--is-shallow-repository"], token)
                .await?
                .trim_ascii()
                == b"false",
            "Cannot establish reachability in a shallow repository."
        );
        ensure!(
            self.read(root, &["remote"], token).await?.is_empty()
                || s.status.upstream.is_some()
                    && s.status.divergence.is_some_and(|(a, b)| a > 0 && b == 0),
            "Publication is unknown. Fetch and inspect tracking first."
        );
        Ok(())
    }
}
