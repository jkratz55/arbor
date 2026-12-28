use super::*;
use arbor_domain::{Oid, display_bytes};
use std::ffi::OsStr;
impl Runner {
    pub async fn fork_point(
        &self,
        repo: &Checkout,
        left: &Oid,
        right: &Oid,
        cancel: &Cancellation,
    ) -> Result<Oid> {
        verify(repo)?;
        let data=self.read(&repo.root.canonical,&["merge-base","--all",left.full(),right.full()],cancel).await.context("No common ancestor available. Check for shallow history or use a direct comparison.")?;
        Oid::parse(data.trim_ascii()).context(
            "Ambiguous merge base. Choose direct comparison or a specific starting commit.",
        )
    }
    async fn empty_blob(&self, repo: &Checkout, request: &Trace, cancel: &Cancellation) -> bool {
        let mut name = format!("{}:", request.id.full()).into_bytes();
        name.extend_from_slice(request.path.bytes());
        let args: [&OsStr; 3] = ["cat-file".as_ref(), "-s".as_ref(), OsStr::from_bytes(&name)];
        self.read(&repo.root.canonical, &args, cancel)
            .await
            .is_ok_and(|size| size == b"0\n")
    }
    pub async fn trace(
        &self,
        repo: &Checkout,
        request: Trace,
        cancel: &Cancellation,
    ) -> Result<TracePage> {
        verify(repo)?;
        ensure!(
            request.offset <= (i32::MAX as usize - TRACE_PAGE - 1),
            "History offset too large."
        );
        let range = format!("{},+{}", request.offset + 1, TRACE_PAGE + 1);
        // Git can skip rename detection for entries suppressed by --skip.
        // Walk from the same pinned tip and discard the prefix after --follow.
        let count = format!("--max-count={}", request.offset + TRACE_PAGE + 1);
        let mut args = if request.blame {
            vec!["blame", "--line-porcelain", "--no-textconv", "-L", &range]
        } else {
            vec![
                "log",
                "--follow",
                "--no-show-signature",
                "--no-notes",
                &count,
                "--format=%H%x00%at%x00%an%x00%s",
            ]
        };
        args.extend([request.id.full(), "--"]);
        let mut cmd = args.iter().map(OsStr::new).collect::<Vec<_>>();
        cmd.push(OsStr::from_bytes(request.path.bytes()));
        let data = match self.read(&repo.root.canonical, &cmd, cancel).await {
            // Git refuses any line range in an empty file.
            Err(_) if request.blame && self.empty_blob(repo, &request, cancel).await => Vec::new(),
            result => result?,
        };
        let mut rows = if request.blame {
            parse_blame(&data, request.offset)?
        } else {
            data.split(|b| *b == b'\n')
                .filter(|r| !r.is_empty())
                .skip(request.offset)
                .map(|row| {
                    let mut fields = row.splitn(4, |b| *b == 0);
                    let mut next = || fields.next().context("Missing file history field");
                    Ok(Attribution {
                        id: Oid::parse(next()?).context("Invalid history ID")?,
                        time: number(next()?).ok(),
                        author: limited(next()?),
                        text: limited(next()?),
                        original_line: None,
                        boundary: false,
                    })
                })
                .collect::<Result<Vec<_>>>()?
        };
        let more = rows.len() > TRACE_PAGE;
        rows.truncate(TRACE_PAGE);
        Ok(TracePage {
            request,
            rows,
            more,
        })
    }
}
use arbor_domain::history::{Attribution, TRACE_PAGE, Trace, TracePage};

fn number(value: &[u8]) -> Result<i64> {
    Ok(std::str::from_utf8(value)?.parse()?)
}
fn limited(bytes: &[u8]) -> String {
    if bytes.len() > 16384 {
        format!("{} … [preview truncated]", display_bytes(&bytes[..16384]))
    } else {
        display_bytes(bytes)
    }
}
fn parse_blame(data: &[u8], offset: usize) -> Result<Vec<Attribution>> {
    let mut lines = data.split(|b| *b == b'\n').filter(|row| !row.is_empty());
    let mut records = Vec::new();
    while let Some(header) = lines.next() {
        ensure!(records.len() <= TRACE_PAGE, "Unexpected attribution count.");
        let mut fields = header.split(|b| *b == b' ');
        let id = Oid::parse(fields.next().unwrap_or_default()).context("Invalid blame ID")?;
        let source = usize::try_from(number(fields.next().context("Missing source line")?)?)?;
        let line = usize::try_from(number(fields.next().context("Missing final line")?)?)?;
        ensure!(
            source > 0 && line == offset + records.len() + 1,
            "Unexpected line order in blame."
        );
        let mut author = None;
        let mut time = None;
        let mut boundary = false;
        let text = loop {
            let field = lines.next().context("Truncated attribution")?;
            if let Some(text) = field.strip_prefix(b"\t") {
                break limited(text);
            }
            if let Some(name) = field.strip_prefix(b"author ") {
                author = Some(limited(name))
            }
            if let Some(date) = field.strip_prefix(b"author-time ") {
                time = number(date).ok()
            }
            boundary |= field == b"boundary";
        };
        records.push(Attribution {
            id,
            author: author.context("Missing blame author")?,
            time,
            text,
            original_line: Some(source),
            boundary,
        });
    }
    Ok(records)
}
