use super::*;
use crate::runner::MIB;
use arbor_domain::{Features, Oid, RepoPath, Status};
/// Filesystem-only lookup. Never fall back to the superproject or follow a
/// link through an intermediate component, even when the target is trusted.
pub(super) fn module_checkout(repo: &Checkout, path: &RepoPath) -> Result<Option<Checkout>> {
    verify(repo)?;
    let mut dir = repo.root.canonical.clone();
    for component in path.bytes().split(|b| *b == b'/') {
        dir.push(std::ffi::OsStr::from_bytes(component));
        let meta = match dir.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            value => value?,
        };
        ensure!(
            !meta.is_symlink(),
            "Submodule path contains a symbolic link. Inspect it outside Arbor."
        );
        if !meta.is_dir() {
            return Ok(None);
        }
    }
    let dot = dir.join(".git");
    match dot.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        entry => ensure!(
            !entry?.is_symlink(),
            "Submodule Git directory is a symbolic link. Inspect it outside Arbor."
        ),
    }
    ensure!(
        &inspect(dir.parent().context("Missing parent folder")?)? == repo,
        "Open the intermediate repository separately."
    );
    let child = inspect(&dir)?;
    ensure!(
        !child.bare && child.root.canonical == dir && child.common != repo.common,
        "Nested checkout identity changed. Review its location separately."
    );
    Ok(Some(child))
}

#[derive(Default)]
struct CheckoutPolicy {
    sparse: bool,
    partial: bool,
    autocrlf: bool,
    rules: Box<blake3::Hasher>,
    attributes: std::collections::BTreeMap<RepoPath, Box<blake3::Hasher>>,
    converted: std::collections::BTreeSet<RepoPath>,
    large_files: Vec<RepoPath>,
    lfs_available: bool,
}

impl CheckoutPolicy {
    fn rule(&mut self, path: &[u8]) -> Result<&mut blake3::Hasher> {
        let path = RepoPath::new(path).context("Invalid attribute path")?;
        Ok(self.attributes.entry(path).or_default())
    }
}

impl Runner {
    pub(super) async fn features(
        &self,
        repo: &Checkout,
        status: &Status,
        token: &Cancellation,
    ) -> Result<([u8; 32], Features)> {
        let mut f = Features {
            shallow: shallow::Boundaries::read(repo)?.revision,
            ..Default::default()
        };
        f.detect_directory_changes(status);
        let changed: std::collections::HashSet<_> = status
            .changes
            .iter()
            .flat_map(|c| c.affected_paths())
            .map(RepoPath::bytes)
            .collect();
        // Both readers use the same complete porcelain path set. Wait for both
        // to drain their children even when one reports a malformed stream.
        let (index, policy) = tokio::join!(
            self.index_features(repo, status, &changed, token, &mut f),
            self.checkout_policy(&repo.root.canonical, &changed, token),
        );
        let index = index?;
        let policy = policy?;
        f.sparse |= policy.sparse;
        f.partial = policy.partial;
        f.autocrlf = policy.autocrlf;
        f.conversion_rules = *policy.rules.finalize().as_bytes();
        f.converted = policy.converted;
        f.attributes = policy
            .attributes
            .into_iter()
            .map(|(path, rule)| (path, *rule.finalize().as_bytes()))
            .collect();
        f.large_files = policy.large_files;
        f.lfs_available = policy.lfs_available;
        Ok((index, f))
    }

    async fn index_features(
        &self,
        repo: &Checkout,
        status: &Status,
        changed: &std::collections::HashSet<&[u8]>,
        token: &Cancellation,
        f: &mut Features,
    ) -> Result<[u8; 32]> {
        let mut scan = IndexScan {
            names: crate::aliases::Names::new(status)?,
            ..Default::default()
        };
        if !repo.bare {
            self.stream_listing(&repo.root.canonical, token, &mut |bytes| {
                scan.feed(bytes, f, changed)
            })
            .await?;
        }
        std::mem::take(&mut scan.names).verify(repo, f, token)?;
        let index = scan.finish()?;
        for (path, link) in &status.links {
            ensure!(
                f.modules.get(path).and_then(|v| v.index.as_ref()) == link.index.as_ref(),
                "Submodule index changed. Refresh before inspecting it."
            );
            f.modules.insert(path.clone(), link.clone());
        }
        Ok(index)
    }

    // A literal driver named "unspecified" looks exactly like an absent
    // attribute in a named query. --all omits absent attributes.
    async fn explicit_filters(
        &self,
        root: &Path,
        input: &[u8],
        changed: &std::collections::HashSet<&[u8]>,
        policy: &mut CheckoutPolicy,
        token: &Cancellation,
    ) -> Result<()> {
        let attrs = self
            .run(
                root,
                &["check-attr", "--all", "-z", "--stdin"],
                input,
                token,
                32 * MIB,
                true,
            )
            .await?
            .success()?;
        ensure!(
            attrs.is_empty() || attrs.ends_with(&[0]),
            "Incomplete attribute list."
        );
        let mut fields = attrs
            .split_inclusive(|b| *b == 0)
            .map(|v| &v[..v.len() - 1]);
        while let Some(path) = fields.next() {
            ensure!(changed.contains(path), "Unexpected attribute path.");
            let name = fields.next().context("Missing attribute name.")?;
            let value = fields.next().context("Missing attribute value.")?;
            if name == b"filter" && value == b"unspecified" {
                policy.rule(path)?.update(b"explicit\0");
                policy
                    .converted
                    .insert(RepoPath::new(path).context("Invalid filter path")?);
            }
        }
        Ok(())
    }

    async fn checkout_policy(
        &self,
        root: &Path,
        changed: &std::collections::HashSet<&[u8]>,
        token: &Cancellation,
    ) -> Result<CheckoutPolicy> {
        let mut policy = CheckoutPolicy::default();
        let mut driver_unspecified = false;
        let mut driver_unset = false;
        let config = self
            .run(
                root,
                &[
                    "config",
                    "--null",
                    "--get-regexp",
                    "^(remote\\..*\\.promisor|extensions\\.partialclone|core\\.sparsecheckout|core\\.(autocrlf|eol|safecrlf|attributesfile)|filter\\..*\\.(clean|process|required|smudge))$",
                ],
                &[],
                token,
                65536,
                true,
            )
            .await?;
        if config.code != Some(1) {
            for entry in config
                .success()?
                .split(|b| *b == 0)
                .filter(|s| !s.is_empty())
            {
                let mut pair = entry.splitn(2, |b| *b == b'\n');
                let name = pair.next().unwrap_or_default();
                let value = pair.next();
                // Keep only a digest. Clean commands can contain private data.
                // Git normalizes section and key names, preserving subsections.
                if name.starts_with(b"filter.")
                    || (name.starts_with(b"core.")
                        && !name.eq_ignore_ascii_case(b"core.sparsecheckout"))
                {
                    policy.rules.update(b"config\0").update(entry).update(&[0]);
                    driver_unspecified |= name.starts_with(b"filter.unspecified.");
                    driver_unset |= name.starts_with(b"filter.unset.");
                    if !name.eq_ignore_ascii_case(b"core.autocrlf") {
                        continue;
                    }
                    // Match the writer's conservative policy. The final config
                    // value wins, including overrides in a local checkout.
                    policy.autocrlf = value.is_none_or(|v| v.trim_ascii() != b"false");
                    continue;
                }
                let enabled = value.is_none_or(|v| {
                    !matches!(
                        v.to_ascii_lowercase().as_slice(),
                        b"false" | b"off" | b"0" | b"no" | b""
                    )
                });
                if name.eq_ignore_ascii_case(b"core.sparsecheckout") {
                    policy.sparse |= enabled
                } else {
                    policy.partial |=
                        enabled || name.eq_ignore_ascii_case(b"extensions.partialclone")
                }
            }
        }
        if changed.is_empty() {
            return Ok(policy);
        }
        // Use bounded batches. Attribute records repeat each path six times,
        // and the number of untracked paths can dominate a large checkout.
        // Hash in raw path order across batches. The set used by the index
        // scanner is randomly ordered, even on an unchanged second read.
        let mut ordered: Vec<_> = changed.iter().copied().collect();
        ordered.sort_unstable();
        let mut remaining = ordered.into_iter().peekable();
        while remaining.peek().is_some() {
            let mut input = Vec::new();
            while input.len() < 1024 * 1024
                && let Some(path) = remaining.next()
            {
                input.extend_from_slice(path);
                input.push(0);
            }
            if driver_unspecified {
                self.explicit_filters(root, &input, changed, &mut policy, token)
                    .await?;
            }
            let attrs = self
                .run(
                    root,
                    &[
                        "check-attr",
                        "-z",
                        "--stdin",
                        "filter",
                        "working-tree-encoding",
                        "text",
                        "eol",
                        "ident",
                        "crlf",
                    ],
                    &input,
                    token,
                    32 * MIB,
                    true,
                )
                .await?
                .success()?;
            let mut fields = attrs
                .strip_suffix(&[0])
                .context("Incomplete attribute data")?
                .split(|b| *b == 0);
            for path in input.split_inclusive(|b| *b == 0) {
                let path = &path[..path.len() - 1];
                let mut converted = false;
                for name in [
                    "filter",
                    "working-tree-encoding",
                    "text",
                    "eol",
                    "ident",
                    "crlf",
                ] {
                    ensure!(
                        fields.next() == Some(path) && fields.next() == Some(name.as_bytes()),
                        "Invalid attribute result."
                    );
                    let value = fields.next().context("Missing attribute value")?;
                    if value != b"unspecified" {
                        policy
                            .rule(path)?
                            .update(name.as_bytes())
                            .update(&[0])
                            .update(value)
                            .update(&[0]);
                    }
                    if name == "filter" && value == b"lfs" {
                        policy
                            .large_files
                            .push(RepoPath::new(path).context("Invalid LFS path")?);
                    }
                    // With an "unset" driver, -filter and filter=unset are
                    // indistinguishable even in --all. Protect both.
                    converted |= !matches!(value, b"unspecified" | b"unset")
                        || (driver_unset && name == "filter" && value == b"unset");
                }
                if converted {
                    policy
                        .converted
                        .insert(RepoPath::new(path).context("Invalid attribute path")?);
                }
            }
            ensure!(fields.next().is_none(), "Unexpected attribute result.");
        }
        if !policy.large_files.is_empty() {
            policy.large_files.sort_unstable();
            // If a clean driver is absent or optional, Git can silently add
            // the raw binary to the index. Do not approve such configurations.
            if self.has_lfs() {
                let read = |key| async move {
                    let result = self
                        .run(root, &["config", "--get", key], &[], token, 65536, true)
                        .await?;
                    if result.code == Some(1) {
                        return Ok::<_, anyhow::Error>(Vec::new());
                    }
                    result.success()
                };
                let process = read("filter.lfs.process").await?;
                let supported = match process.trim_ascii() {
                    // Its clean side stores the contents all the same.
                    b"git-lfs filter-process" | b"git-lfs filter-process --skip" => true,
                    b"" => read("filter.lfs.clean").await?.trim_ascii() == b"git-lfs clean -- %f",
                    _ => false,
                };
                policy.lfs_available = supported
                    && matches!(
                        read("filter.lfs.required")
                            .await?
                            .trim_ascii()
                            .to_ascii_lowercase()
                            .as_slice(),
                        b"true" | b"yes" | b"on" | b"1"
                    );
            }
        }
        Ok(policy)
    }
}

// Hash exactly the raw NUL-delimited listing, including ordinary records.
// Only retain a partial record across reads. A split must never change the
// fingerprint or the interpretation of sparse paths and gitlinks.
#[derive(Default)]
struct IndexScan {
    names: crate::aliases::Names,
    digest: blake3::Hasher,
    pending: Vec<u8>,
}
impl IndexScan {
    fn feed(
        &mut self,
        bytes: &[u8],
        f: &mut Features,
        changed: &std::collections::HashSet<&[u8]>,
    ) -> Result<()> {
        self.digest.update(bytes);
        for chunk in bytes.split_inclusive(|b| *b == 0) {
            ensure!(
                self.pending.len() + chunk.len() <= MIB,
                "Index path is too large to inspect"
            );
            self.pending.extend_from_slice(chunk);
            if chunk.last() != Some(&0) {
                continue;
            }
            let row = &self.pending[..self.pending.len() - 1];
            ensure!(
                row.len() >= 10 && row[1] == b' ',
                "Malformed Git index record"
            );
            let sep = row
                .iter()
                .position(|b| *b == b'\t')
                .context("Invalid index record")?;
            self.names.consider(&row[sep + 1..], false)?;
            // ls-files -v lowercases the tag for assume-unchanged, even
            // for a path which is also marked skip-worktree.
            if row[0].is_ascii_lowercase() {
                let path = &row[sep + 1..];
                if f.assumed.is_none() || changed.contains(path) {
                    let name = RepoPath::new(path).context("Invalid assume-unchanged path")?;
                    if f.assumed.is_none() {
                        f.assumed = Some(name.clone());
                    }
                    if changed.contains(path) {
                        f.assumed_changes.insert(name);
                    }
                }
            }
            if row.starts_with(b"S ") || row.starts_with(b"s ") {
                f.sparse = true;
                let path = &row[sep + 1..];
                if changed.contains(path) {
                    f.skipped
                        .insert(RepoPath::new(path).context("Unsafe skip-worktree path")?);
                }
            }
            if row.get(2..9) == Some(b"160000 ") {
                let n = sep;
                ensure!(n > 9, "Malformed gitlink header");
                ensure!(
                    f.modules.len() < 100_000,
                    "Too many submodules for this checkout"
                );
                let mut fields = row[9..n].split(|b| *b == b' ');
                let oid =
                    Oid::parse(fields.next().unwrap_or_default()).context("Missing gitlink id")?;
                let conflict = match fields.next() {
                    Some(b"0") => false,
                    Some(b"1" | b"2" | b"3") => true,
                    _ => bail!("Malformed gitlink stage"),
                };
                ensure!(fields.next().is_none(), "Malformed gitlink fields");
                let path = RepoPath::new(&row[n + 1..]).context("Malformed gitlink path")?;
                let index = (!conflict).then_some(oid);
                f.modules.insert(
                    path,
                    arbor_domain::Gitlink {
                        previous: index.clone(),
                        index,
                        conflict,
                        moved: false,
                    },
                );
            }

            self.pending.clear();
        }
        Ok(())
    }
    fn finish(self) -> Result<[u8; 32]> {
        ensure!(self.pending.is_empty(), "Incomplete Git index listing");
        Ok(*self.digest.finalize().as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_discovery_rejects_links_ancestors_and_parent_identity() {
        use std::os::unix::fs::symlink;
        let f = arbor_fixtures::Fixture::new("sha1");
        let repo = inspect(&f.root).unwrap();
        let lookup = |name: &str| module_checkout(&repo, &RepoPath::new(name.as_bytes()).unwrap());
        fs::create_dir_all(f.root.join("vendor/empty")).unwrap();
        assert!(lookup("vendor/empty").unwrap().is_none());
        symlink(f.home(), f.root.join("redirect")).unwrap();
        assert!(lookup("redirect/atlas").is_err());
        symlink(f.root.join(".git"), f.root.join("vendor/empty/.git")).unwrap();
        assert!(lookup("vendor/empty").is_err());
        f.write("vendor/shared/.git", "gitdir: ../../.git\n");
        assert!(lookup("vendor/shared").is_err());
        f.git(&["init", "vendor/intermediate"]);
        f.git(&["init", "vendor/intermediate/deeper"]);
        assert!(lookup("vendor/intermediate/deeper").is_err());
    }

    #[test]
    fn every_split_of_index_preserves_raw_digest_sparse_and_gitlinks() {
        for width in [40, 64] {
            let id = "a".repeat(width);
            let mut rows=format!("H 100644 {id} 0\tnormal\0s 100644 {id} 0\tsparse\tfile\0S 100644 {id} 0\tclean\0H 160000 {id} 0\tmodule\nname").into_bytes();
            rows.extend_from_slice(b"\xff\0");
            let wanted = [b"sparse\tfile".as_slice()].into_iter().collect();
            for i in 0..=rows.len() {
                let mut scan = IndexScan::default();
                let mut f = Features::default();
                scan.feed(&rows[..i], &mut f, &wanted).unwrap();
                scan.feed(&rows[i..], &mut f, &wanted).unwrap();
                assert_eq!(scan.finish().unwrap(), *blake3::hash(&rows).as_bytes());
                assert!(f.sparse);
                assert_eq!(f.assumed.as_ref().unwrap().bytes(), b"sparse\tfile");
                assert_eq!(f.assumed_changes, f.skipped);
                assert_eq!(f.skipped.len(), 1);
                assert!(f.skipped.contains(&RepoPath::new(b"sparse\tfile").unwrap()));
                assert_eq!(f.modules.len(), 1);
                assert_eq!(
                    f.modules.first_key_value().unwrap().0.bytes(),
                    b"module\nname\xff"
                );
                assert_eq!(
                    f.modules
                        .first_key_value()
                        .unwrap()
                        .1
                        .index
                        .as_ref()
                        .unwrap()
                        .full(),
                    id
                );
            }
        }
    }

    #[test]
    fn stream_is_bounded_and_rejects_incomplete_or_unsupported_records() {
        let mut f = Features::default();
        let mut scan = IndexScan::default();
        let changed = Default::default();
        let record = format!("H 100644 {} 0\tfile\0", "a".repeat(40));
        let chunk = record.repeat(256);
        for _ in 0..2700 {
            scan.feed(chunk.as_bytes(), &mut f, &changed).unwrap()
        }
        assert!(scan.pending.capacity() < 1024);
        scan.feed(b"H 100", &mut f, &changed).unwrap();
        assert!(scan.finish().is_err());
        for raw in [
            b"\0".as_slice(),
            b"H 160000 \tname\0",
            b"H 160000 bad 0\tname\0",
            &vec![0x20; MIB + 1],
        ] {
            assert!(IndexScan::default().feed(raw, &mut f, &changed).is_err());
        }
    }
}
