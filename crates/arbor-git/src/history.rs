//! Keep graph pages small. Git formats metadata without copying entire objects
//! into the UI. Only free-text searches request message bodies, in bounded batches.
use crate::{
    Runner,
    runner::{Limit, MIB},
    shallow::Boundaries,
    verify,
};
use anyhow::{Context, Result, ensure};
use arbor_app::Cancellation;
use arbor_domain::{
    Checkout, Oid, display_bytes,
    history::{Commit, Page, Search},
};
use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
};

pub(crate) mod order;

const CAP: usize = 8 * MIB;
struct Entry {
    commit: Commit,
    email: String,
    body: String,
}

impl Runner {
    pub async fn history(
        &self,
        repo: &Checkout,
        tips: &[Oid],
        skip: usize,
        cancel: &Cancellation,
    ) -> Result<Vec<Commit>> {
        Ok(self
            .search_page(repo, tips, skip, "", cancel)
            .await?
            .commits)
    }
    pub async fn search_page(
        &self,
        repo: &Checkout,
        tips: &[Oid],
        skip: usize,
        query: &str,
        cancel: &Cancellation,
    ) -> Result<Page> {
        ensure!(!cancel.canceled(), "Canceled");
        let search = Search::parse(query).map_err(anyhow::Error::msg)?;
        let mut limit = if query.is_empty() { 200 } else { 2000 };
        verify(repo)?;
        let boundaries = Boundaries::read(repo)?;
        let mut page = Page {
            shallow: boundaries.revision,
            commits: Vec::new(),
            next: skip,
            finished: true,
        };
        if tips.is_empty() {
            return Ok(page);
        }
        let mut input = Vec::new();
        for id in tips {
            input.extend(id.full().as_bytes());
            input.push(b'\n')
        }
        let mut labels = HashMap::<Oid, String>::new();
        if search.needs_body() {
            for r in self.refs(repo, cancel).await? {
                let entry = labels.entry(r.tip).or_default();
                if !entry.is_empty() {
                    entry.push_str(", ");
                }
                let name = r
                    .name
                    .splitn(3, |b| *b == b'/')
                    .nth(2)
                    .context("Unexpected reference name")?;
                entry.push_str(&display_bytes(name));
            }
        }
        let mut key = if query.is_empty() {
            order::Key::capture(repo, &input, skip, boundaries.revision)
        } else {
            None
        };
        let mut cached = key.as_ref().and_then(|key| self.history_order.get(key));
        // Retry the same cursor when either the graph or object batch hits
        // its byte limit. Only inspected records advance the caller's cursor.
        let rows = loop {
            ensure!(!cancel.canceled(), "Canceled");
            let mut options: Vec<OsString> =
                ["rev-list", "--abbrev=9", "--encoding=UTF-8", "--stdin"]
                    .into_iter()
                    .map(Into::into)
                    .collect();
            let source = if let Some(page) = &cached {
                // Supply exactly the ordered page. Even --skip=0 together
                // with a count can change Git's order for tied dates.
                options.push("--no-walk=unsorted".into());
                page.ids.as_slice()
            } else {
                options.push("--topo-order".into());
                options.push(format!("--max-count={limit}").into());
                options.push(format!("--skip={skip}").into());
                input.as_slice()
            };
            let fields = "%h%x00%an%x00%at%x00%s%x00%cs%x00%ae%x00%e%x00%aI%x00%cI%x00";
            if let Some(path) = &search.path {
                // --parents enables parent rewriting under path simplification.
                // Use the original %P so inspecting a match compares the real parent.
                options.push("--no-commit-header".into());
                options.push(format!("--format=commit %H %P%n{fields}").into());
                options.push("--full-history".into());
                options.push("--".into());
                options.push(OsStr::from_bytes(path.bytes()).to_owned());
            } else {
                options.push("--parents".into());
                options.push(format!("--format={fields}").into());
            }
            let read = async {
                let data = self
                    .run(&repo.root.canonical, &options, source, cancel, CAP, true)
                    .await?
                    .success()?;
                let mut rows = metadata(&data, &boundaries, limit)?;
                if search.needs_body() && !rows.is_empty() {
                    self.messages(repo, &mut rows, cancel).await?;
                }
                Ok::<_, anyhow::Error>(rows)
            }
            .await;
            ensure!(!cancel.canceled(), "Canceled");
            if let Some(hit) = cached.take() {
                boundaries.check()?;
                verify(repo)?;
                if let Ok(rows) = read
                    && hit.matches(&rows)
                {
                    key = None;
                    break rows;
                }
                // Retry failed or inconsistent reads using the original
                // tips and cursor before applying the byte-limit policy.
                self.history_order.remove(&hit);
                key = None;
                continue;
            }
            match read {
                Err(e) if e.is::<Limit>() => {
                    ensure!(
                        limit > 1,
                        "A commit exceeds the 8 MiB history limit. Narrow the search or inspect it with Git."
                    );
                    limit /= 2;
                }
                result => break result?,
            }
        };
        if rows.len() == 200
            && let Some(key) = key
            && key.eligible(self, cancel).await
        {
            boundaries.check()?;
            verify(repo)?;
            self.history_order.save(key, &rows);
        }
        ensure!(!cancel.canceled(), "Canceled");
        boundaries.check()?;
        let count = rows.len();
        for row in rows {
            page.next = page
                .next
                .checked_add(1)
                .context("History cursor overflow.")?;
            let names = labels.get(&row.commit.id).map_or("", String::as_str);
            if search.matches(&row.commit, &row.email, names, &row.body) {
                page.commits.push(row.commit);
                if page.commits.len() == 200 {
                    break;
                }
            }
        }
        page.finished = count < limit && page.next - skip == count;
        Ok(page)
    }

    async fn messages(
        &self,
        repo: &Checkout,
        rows: &mut [Entry],
        cancel: &Cancellation,
    ) -> Result<()> {
        let mut input = Vec::new();
        for row in rows.iter() {
            input.extend(row.commit.id.full().as_bytes());
            input.push(b'\n');
        }
        let legacy = rows
            .iter()
            .any(|r| !r.commit.encoding.eq_ignore_ascii_case("UTF-8"));
        // Batch returns original bytes. Delegate legacy transcoding to Git,
        // in request order, with the same byte budget as a raw batch.
        let args: &[&str] = if legacy {
            &[
                "log",
                "--no-walk=unsorted",
                "--no-color",
                "--no-notes",
                "--no-show-signature",
                "-z",
                "--encoding=UTF-8",
                "--format=%H%x00%B",
                "--stdin",
            ]
        } else {
            &["cat-file", "--batch"]
        };
        let data = self
            .run(&repo.root.canonical, args, &input, cancel, CAP, true)
            .await?
            .success()?;
        let mut rest = data.as_slice();
        for row in rows {
            let id = &row.commit.id;
            let msg = if legacy {
                ensure!(
                    take(&mut rest, 0)? == id.full().as_bytes(),
                    "Unexpected transcoded commit"
                );
                take(&mut rest, 0)?
            } else {
                batch_message(&mut rest, id)?
            };
            row.body = String::from_utf8_lossy(msg).into_owned();
        }
        ensure!(rest.is_empty(), "Unexpected trailing message data.");
        Ok(())
    }
}

fn take<'a>(data: &mut &'a [u8], separator: u8) -> Result<&'a [u8]> {
    let n = data
        .iter()
        .position(|b| *b == separator)
        .context("Incomplete history data.")?;
    let (field, tail) = data.split_at(n);
    *data = &tail[1..];
    Ok(field)
}

fn abbreviation(id: &Oid, raw: &[u8]) -> Result<usize> {
    ensure!(
        raw.len() >= 9 && id.full().as_bytes().starts_with(raw),
        "Invalid abbreviated commit ID."
    );
    Ok(raw.len())
}

fn metadata(mut data: &[u8], boundaries: &Boundaries, limit: usize) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    while !data.is_empty() {
        ensure!(
            entries.len() < limit,
            "Unexpected number of history records."
        );
        let header = take(&mut data, b'\n')?
            .strip_prefix(b"commit ")
            .context("Expected commit header.")?;
        let mut parts = header.split(|b| *b == b' ');
        let id = Oid::parse(parts.next().unwrap_or_default()).context("Invalid commit")?;
        let parents = parts
            .filter(|s| !s.is_empty())
            .map(|s| Oid::parse(s).context("Invalid parent"))
            .collect::<Result<_>>()?;
        let mut next = || take(&mut data, 0);
        let abbreviation_len = abbreviation(&id, next()?)?;
        let author = display_bytes(next()?);
        // Some imported commits have no usable author date. Git then prints
        // nothing, or digits that no clock can represent.
        let time = std::str::from_utf8(next()?)?.parse().unwrap_or(0);
        let subject = display_bytes(next()?);
        let date = crate::date(next()?);
        let email = String::from_utf8_lossy(next()?).into_owned();
        let mut encoding = display_bytes(next()?);
        if encoding.is_empty() {
            encoding = "UTF-8".into()
        }
        let authored = crate::date(next()?);
        let committed = crate::date(next()?);
        data = data
            .strip_prefix(b"\n")
            .context("Malformed history record.")?;
        let commit = Commit {
            abbreviation_len,
            shallow: boundaries.contains(&id),
            id,
            parents,
            author,
            time,
            subject,
            date,
            encoding,
            authored,
            committed,
        };
        entries.push(Entry {
            commit,
            email,
            body: String::new(),
        });
    }
    Ok(entries)
}

fn batch_message<'a>(data: &mut &'a [u8], id: &Oid) -> Result<&'a [u8]> {
    let header = take(data, b'\n')?;
    let size = header
        .strip_prefix(id.full().as_bytes())
        .and_then(|s| s.strip_prefix(b" commit "))
        .context("Missing or unexpected commit in Git batch.")?;
    ensure!(
        size.iter().all(u8::is_ascii_digit),
        "Invalid Git object size."
    );
    let len = std::str::from_utf8(size)?.parse::<usize>()?;
    let (object, tail) = data
        .split_at_checked(len)
        .context("Truncated commit in Git batch.")?;
    *data = tail
        .strip_prefix(b"\n")
        .context("Missing Git object separator.")?;
    let end = object
        .windows(2)
        .position(|s| s == b"\n\n")
        .context("Missing Git commit header.")?;
    Ok(&object[end + 2..])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn abbreviations_must_be_a_git_prefix_of_the_full_commit() {
        for len in [40, 64] {
            let text = "abcde12345".repeat(7);
            let id = Oid::parse(&text.as_bytes()[..len]).unwrap();
            for width in [9, 10, 14, len] {
                assert_eq!(abbreviation(&id, &text.as_bytes()[..width]).unwrap(), width);
            }
            for bad in [&b""[..], b"abcde123", b"abcde123f", text.as_bytes()] {
                assert!(abbreviation(&id, bad).is_err());
            }
        }
    }

    #[test]
    fn batch_is_framed_by_size_and_expected_object_identity() {
        let hash = "1".repeat(40);
        let id = Oid::parse(hash.as_bytes()).unwrap();
        let message = format!("line\n\0\n{hash} missing\n\n");
        let object = format!("tree {hash}\n\n{message}");
        let frame = format!("{hash} commit {}\n{object}\n", object.len());
        let joined = frame.repeat(2);
        let mut rest = joined.as_bytes();
        for _ in 0..2 {
            assert_eq!(batch_message(&mut rest, &id).unwrap(), message.as_bytes());
        }
        assert!(rest.is_empty());
        for invalid in [
            format!("{hash} missing\n"),
            frame.replace(" commit ", " blob "),
            frame.replacen('1', "2", 1),
            frame.replace(" commit ", " commit -"),
            frame[..frame.len() - 1].into(),
            frame[..frame.len() - 2].into(),
            format!("{hash} commit 18446744073709551615\n"),
            format!("{hash} commit 1\nx\n"),
        ] {
            assert!(batch_message(&mut invalid.as_bytes(), &id).is_err());
        }
    }
}
