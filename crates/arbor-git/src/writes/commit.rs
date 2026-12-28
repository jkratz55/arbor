//! Inspect the stored object. Porcelain and formatted log output can rewrite
//! identities and parents. Signature verification and signer trust are
//! separate from checking whether Git recorded the requested signature.
use super::*;

pub(super) struct Expected {
    pub tree: Oid,
    pub parents: Vec<Oid>,
    pub author: String,
}

pub(super) struct CommitHeaders {
    pub tree: Oid,
    pub parents: Vec<Oid>,
    pub author: String,
    pub committer: String,
    pub signed: bool,
}

impl Transaction<'_> {
    pub(super) async fn commit_headers(&self, id: &Oid) -> Result<CommitHeaders> {
        self.headers_with_token(id, &self.token).await
    }

    pub(super) async fn compare_commit(
        &self,
        expected: &Expected,
        branch: &[u8],
        id: &Oid,
        token: &Cancellation,
        confirmed_exit: bool,
    ) -> Result<()> {
        let s = &self.plan.expected;
        let head = s.status.head.as_ref().context("Missing HEAD")?;
        let identity = s.identity.as_ref().context("Missing identity")?;
        let Expected {
            tree,
            parents,
            author,
        } = expected;
        verify(&s.repo)?;
        let actual = self.headers_with_token(id, token).await?;
        let branch_before = match head {
            Head::Unborn(name) | Head::Attached(name, _) => name,
            Head::Detached(_) => bail!("HEAD detached during confirmation."),
        };
        let different_tree = &actual.tree != tree;
        let different_parents = &actual.parents != parents;
        let different_branch = branch_before != branch;
        let different_author = &actual.author != author;
        let different_committer = actual.committer != identity.committer;
        use arbor_app::operations::SignatureMismatch;
        let signature = match (identity.signing_enabled(), actual.signed) {
            (true, false) => Some(SignatureMismatch::Missing),
            (false, true) => Some(SignatureMismatch::Unexpected),
            _ => None,
        };
        if different_tree
            || different_parents
            || different_branch
            || different_author
            || different_committer
            || signature.is_some()
        {
            // Compare the exact two immutable objects. The working copy
            // and index may already have changed again in a hook.
            let pair = Comparison::Commit {
                target: id.clone(),
                parent: Some(tree.clone()),
            };
            let patch = if different_tree {
                self.git.patch(&s.repo, pair.clone(), token).await.unwrap_or_else(|_| {
                    Patch::unavailable(pair, "The committed diff could not be loaded. Inspect this commit in History.")
                })
            } else {
                Patch::unavailable(
                    pair,
                    "The file contents and modes match. Check the commit details in History.",
                )
            };
            return Err(CommitMismatch {
                approved_tree: tree.clone(),
                confirmed_exit,
                observed: id.clone(),
                different_parents,
                different_branch,
                different_tree,
                different_author,
                different_committer,
                signature,
                patch: Arc::new(patch),
            }
            .into());
        }
        Ok(())
    }

    async fn headers_with_token(&self, id: &Oid, token: &Cancellation) -> Result<CommitHeaders> {
        let raw = self
            .git
            .read(
                self.root(),
                &["--no-replace-objects", "cat-file", "commit", id.full()],
                token,
            )
            .await?;
        let mut headers = parse(&raw, id)
            .context("Could not confirm the stored commit. Inspect History before retrying.")?;
        // Git rewrites names as UTF-8 when it copies an older commit. Compare
        // them in one encoding, not byte for byte.
        let end = raw
            .windows(2)
            .position(|w| w == b"\n\n")
            .unwrap_or(raw.len());
        if raw[..end]
            .split(|b| *b == b'\n')
            .any(|line| line.starts_with(b"encoding "))
        {
            let names = self
                .git
                .read(
                    self.root(),
                    &[
                        "--no-replace-objects",
                        "log",
                        "--no-show-signature",
                        "--max-count=1",
                        "--encoding=UTF-8",
                        "--format=%an <%ae>%x00%cn <%ce>",
                        id.full(),
                        "--",
                    ],
                    token,
                )
                .await?;
            let mut names = names.trim_ascii_end().split(|b| *b == 0);
            if let (Some(author), Some(committer)) = (names.next(), names.next()) {
                headers.author = arbor_domain::display_bytes(author);
                headers.committer = arbor_domain::display_bytes(committer);
            }
        }
        Ok(headers)
    }
}

fn identity(line: &[u8]) -> Result<String> {
    // Match the byte-preserving display used for Git's var output. Dates
    // need not match the instant when Arbor loaded the preview.
    let end = line
        .iter()
        .rposition(|&b| b == b'>')
        .context("Missing email.")?;
    ensure!(
        line[..end].contains(&b'<') && line.get(end + 1) == Some(&b' '),
        "Invalid commit identity."
    );
    Ok(arbor_domain::display_bytes(&line[..=end]))
}

fn parse(raw: &[u8], id: &Oid) -> Result<CommitHeaders> {
    let boundary = raw
        .windows(2)
        .position(|w| w == b"\n\n")
        .context("Missing header boundary.")?;
    let mut lines = raw[..boundary].split(|b| *b == b'\n');
    let object = |v: &[u8]| {
        Oid::parse(v)
            .filter(|oid| oid.full().len() == id.full().len())
            .context("Invalid commit link.")
    };
    let tree = object(
        lines
            .next()
            .and_then(|v| v.strip_prefix(b"tree "))
            .context("Missing tree.")?,
    )?;
    let mut parents = Vec::new();
    let mut author = None;
    let mut committer = None;
    let mut signed = false;
    // Transitional repositories can carry both signatures. Only count
    // the header for the object format whose ID we actually observed.
    let signature: &[u8] = if id.full().len() == 64 {
        b"gpgsig-sha256 "
    } else {
        b"gpgsig "
    };
    for line in lines {
        if line.starts_with(b" ") {
            // Multiline headers include signatures and embedded merge tags.
            continue;
        }
        if let Some(v) = line.strip_prefix(b"parent ") {
            parents.push(object(v)?);
        } else if let Some(v) = line.strip_prefix(b"author ") {
            ensure!(author.is_none(), "Duplicate author.");
            author = Some(identity(v)?);
        } else if let Some(v) = line.strip_prefix(b"committer ") {
            ensure!(committer.is_none(), "Duplicate committer.");
            committer = Some(identity(v)?);
        } else if let Some(v) = line.strip_prefix(signature) {
            ensure!(
                !signed && !v.trim_ascii().is_empty(),
                "Ambiguous signature header."
            );
            signed = true;
        } else {
            ensure!(!line.starts_with(b"tree "), "Duplicate tree.");
        }
    }
    Ok(CommitHeaders {
        tree,
        parents,
        author: author.context("Missing author.")?,
        committer: committer.context("Missing committer.")?,
        signed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_native_top_level_signature_header_counts() {
        for (len, native, other) in [
            (40, "gpgsig", "gpgsig-sha256"),
            (64, "gpgsig-sha256", "gpgsig"),
        ] {
            let hex = "a".repeat(len);
            let id = Oid::parse(hex.as_bytes()).unwrap();
            let sample = |extra: &str| {
                parse(format!(
                "tree {hex}\nparent {hex}\nauthor J <j@example.invalid> 1 +0000\ncommitter K <k@example.invalid> 1 +0000\nmergetag object {hex}\n {native} embedded\n{other} alternate{extra}\n\n{native} body\n"
            ).as_bytes(), &id)
            };
            assert!(!sample("").unwrap().signed);
            assert!(
                sample(&format!("\n{native} header\n continuation"))
                    .unwrap()
                    .signed
            );
            assert!(sample(&format!("\n{native} one\n{native} two")).is_err());
            assert!(sample(&format!("\n{native} ")).is_err());
            assert!(sample("\nauthor Other <o@example.invalid> 1 +0000").is_err());
        }
    }
}
