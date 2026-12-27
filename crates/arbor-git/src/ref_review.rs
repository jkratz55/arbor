//! Read facts for the exact local ref that the user chose. No network
//! contact, signature verification helpers or arbitrary target contents.
use super::*;
use arbor_app::operations::{BranchReview, TagReview};
use arbor_domain::{Head, Oid, display_bytes, history::Reference};
use runner::MIB;

fn selected<'a>(s: &'a Snapshot, full: &str) -> Result<&'a Reference> {
    s.refs
        .iter()
        .find(|r| r.name == full.as_bytes())
        .context("The reference is unavailable. Refresh and select it again.")
}

impl Runner {
    async fn contains_tip(
        &self,
        repo: &Checkout,
        tip: &Oid,
        base: &Oid,
        token: &Cancellation,
    ) -> Result<bool> {
        let result = self
            .run(
                &repo.root.canonical,
                &[
                    "--no-replace-objects",
                    "merge-base",
                    "--is-ancestor",
                    tip.full(),
                    base.full(),
                ],
                &[],
                token,
                1024,
                true,
            )
            .await?;
        if result.code == Some(1) {
            return Ok(false);
        }
        result.success()?;
        Ok(true)
    }

    // A local rename moves the branch section of the repository config.
    // Values from includes or other scopes would stay under the old name.
    pub(crate) async fn branch_config(
        &self,
        repo: &Checkout,
        name: &str,
        local: bool,
        token: &Cancellation,
    ) -> Result<([u8; 32], bool, bool)> {
        let mut args = vec!["config"];
        if local {
            args.push("--local");
        }
        args.extend(["-z", "--get-regexp", r"^branch\."]);
        let out = self
            .run(&repo.root.canonical, &args, &[], token, 2 * MIB, true)
            .await?;
        let mut digest = blake3::Hasher::new();
        let mut present = false;
        let mut tracking = false;
        if out.code != Some(1) {
            let bytes = out.success()?;
            for line in bytes.split(|&b| b == 0).filter(|line| !line.is_empty()) {
                let key = line.split(|&b| b == b'\n').next().unwrap_or_default();
                let Some(section) = key.strip_prefix(b"branch.") else {
                    continue;
                };
                let Some(dot) = section.iter().rposition(|&b| b == b'.') else {
                    continue;
                };
                if &section[..dot] != name.as_bytes() {
                    continue;
                }
                present = true;
                tracking |= matches!(&section[dot + 1..], b"merge" | b"remote");
                digest.update(&line[b"branch.".len() + dot..]);
                digest.update(&[0]);
            }
        }
        Ok((*digest.finalize().as_bytes(), present, tracking))
    }

    pub async fn branch_review(
        &self,
        s: &Snapshot,
        name: &str,
        token: &Cancellation,
    ) -> Result<BranchReview> {
        let repo = &s.repo;
        verify(repo)?;
        let full = format!("refs/heads/{name}");
        let reference = selected(s, &full)?;
        let data = self
            .read(
                &repo.root.canonical,
                &[
                    "for-each-ref",
                    "--format=%(refname)%00%(objectname)%00%(symref)%00%(upstream)",
                    &full,
                ],
                token,
            )
            .await?;
        let fields: Vec<_> = data
            .strip_suffix(b"\n")
            .unwrap_or_default()
            .split(|&b| b == 0)
            .collect();
        ensure!(
            fields.len() == 4
                && fields[0] == full.as_bytes()
                && fields[1] == reference.object.full().as_bytes()
                && reference.object == reference.tip
                && fields[2].is_empty(),
            "Branch changed. Refresh and review it again."
        );
        let upstream = (!fields[3].is_empty()).then(|| fields[3].to_vec());
        let upstream_tip = upstream
            .as_ref()
            .and_then(|u| s.refs.iter().find(|r| r.name == *u))
            .map(|r| r.tip.clone());
        let (config, _, tracking) = self.branch_config(repo, name, false, token).await?;
        let inherited = config != self.branch_config(repo, name, true, token).await?.0;
        let trees = self.trees(repo, token).await?;
        let mut owners = trees
            .iter()
            .filter(|t| t.local_branch.as_deref() == Some(name.as_bytes()));
        let owner = owners.next().map(|t| t.path.clone());
        ensure!(
            owners.next().is_none(),
            "Branch appears in multiple worktrees. Inspect it in Git."
        );
        let current =
            matches!(&s.status.head,Some(Head::Attached(branch,_)) if branch==name.as_bytes());
        ensure!(
            current == (owner.as_ref() == Some(&repo.root.canonical)),
            "The checked out branch changed. Refresh first."
        );
        let merged = match s.status.head.as_ref().and_then(Head::oid) {
            Some(base) => self.contains_tip(repo, &reference.tip, base, token).await?,
            None => false,
        };
        let merged_upstream = match &upstream_tip {
            Some(base) => self.contains_tip(repo, &reference.tip, base, token).await?,
            None => !tracking,
        };
        Ok(BranchReview {
            name: name.into(),
            tip: reference.tip.clone(),
            base: s.status.head.clone(),
            owner,
            merged,
            tracking_missing: tracking && upstream_tip.is_none(),
            upstream,
            upstream_tip,
            merged_upstream,
            config,
            inherited,
        })
    }

    pub async fn tag_review(
        &self,
        s: &Snapshot,
        name: &str,
        token: &Cancellation,
    ) -> Result<TagReview> {
        let repo = &s.repo;
        verify(repo)?;
        let full = format!("refs/tags/{name}");
        let r = selected(s, &full)?;
        // Read only the selected tag. The contents atom on a lightweight
        // ref would disclose the target's message rather than an annotation.
        let annotated = r.object != r.tip;
        let format = if annotated {
            "--format=%(refname)%00%(symref)%00%(objectname)%00%(*objectname)%00%(*objecttype)%00%(tag)%00%(taggername)%00%(taggeremail)%00%(taggerdate:iso-strict)%00%(contents)"
        } else {
            "--format=%(refname)%00%(symref)%00%(objectname)%00%(objectname)%00%(objecttype)"
        };
        let raw = self
            .run(
                &repo.root.canonical,
                &["--no-replace-objects", "for-each-ref", format, &full],
                &[],
                token,
                MIB,
                true,
            )
            .await?
            .success()?;
        let fields: Vec<_> = raw
            .strip_suffix(b"\n")
            .context("Tag unavailable. Refresh and try again.")?
            .splitn(10, |&b| b == 0)
            .collect();
        ensure!(
            fields.len() == if annotated { 10 } else { 5 }
                && fields[0] == full.as_bytes()
                && fields[1].is_empty()
                && fields[2] == r.object.full().as_bytes()
                && fields[3] == r.tip.full().as_bytes(),
            "Tag changed. Refresh and review it again."
        );
        let kind = std::str::from_utf8(fields[4])?;
        ensure!(
            matches!(kind, "commit" | "tree" | "tag" | "blob"),
            "Unsupported tag target."
        );
        let field = |i: usize| {
            fields
                .get(i)
                .copied()
                .map_or_else(String::new, display_bytes)
        };
        let annotation = annotated.then(|| {
            fields[9]
                .split(|&b| b == b'\n')
                .map(display_bytes)
                .collect::<Vec<_>>()
                .join("\n")
        });
        Ok(TagReview {
            name: name.into(),
            object: r.object.clone(),
            target: r.tip.clone(),
            kind: kind.into(),
            embedded_name: field(5),
            tagger: format!("{} {}", field(6), field(7)).trim().to_owned(),
            created: field(8),
            annotation,
        })
    }
}
