//! Private one-use editor. No command text is accepted from the client.
use crate::runner::MIB;
use anyhow::{Context, Result, bail, ensure};
use arbor_domain::{
    Oid,
    rebase::{Series, Verb},
};
use std::{
    fs,
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}
pub(crate) fn prepare(plan: &Series) -> Result<tempfile::TempDir> {
    plan.validate().map_err(anyhow::Error::msg)?;
    let session = tempfile::Builder::new()
        .prefix("arbor-editor-")
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()?;
    let mut plan_text = String::new();
    for original in &plan.original {
        plan_text.push_str(original.full());
        plan_text.push('\n')
    }
    plan_text.push('\n');
    for step in &plan.steps {
        plan_text.push_str(&format!(
            "{} {} Arbor\n",
            step.verb.opcode(),
            step.id.full()
        ));
        if matches!(step.verb, Verb::Reword | Verb::Squash) {
            let message = step.message.as_ref().context("Missing message")?;
            save(&session.path().join(step.id.full()), message.as_bytes())?;
        }
    }
    save(&session.path().join("plan"), plan_text.as_bytes())?;
    Ok(session)
}
/// Continue opens one message editor for the stopped pick. Git would strip its
/// own notes there, and with them any line of the message starting with #.
pub(crate) fn prepare_message(source: &Oid, message: &str) -> Result<tempfile::TempDir> {
    let session = tempfile::Builder::new()
        .prefix("arbor-editor-")
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()?;
    save(
        &session.path().join("continue"),
        format!("{}\n{message}", source.full()).as_bytes(),
    )?;
    Ok(session)
}
fn consume(file: &Path) -> Result<String> {
    let used = file.with_extension("used");
    ensure!(!used.try_exists()?, "Editor request already consumed.");
    let m = file.symlink_metadata()?;
    ensure!(
        m.is_file() && m.nlink() == 1 && m.len() < MIB as u64 && m.mode() & 0o077 == 0,
        "Invalid editor request."
    );
    fs::rename(file, &used)?;
    Ok(fs::read_to_string(used)?)
}
fn commands(todo: &str) -> impl Iterator<Item = &str> {
    todo.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
}
fn checked_todo(text: &str, plan: &str) -> Result<String> {
    let (original, new) = plan.split_once("\n\n").context("Invalid plan")?;
    let ids = original.lines().collect::<Vec<_>>();
    let resolve = |short: &str| -> Result<Oid> {
        ensure!(short.len() >= 4, "Invalid abbreviation");
        let mut hits = ids.iter().filter(|id| id.starts_with(short));
        let id = hits.next().context("Unexpected commit")?;
        ensure!(hits.next().is_none(), "Ambiguous abbreviation.");
        Oid::parse(id.as_bytes()).context("Invalid object ID")
    };
    let mut input = commands(text);
    for id in &ids {
        let mut fields = input
            .next()
            .context("Missing commit")?
            .split_ascii_whitespace();
        ensure!(
            fields.next() == Some("pick")
                && resolve(fields.next().unwrap_or_default())?.full() == *id,
            "Git generated an unexpected sequence."
        );
    }
    ensure!(input.next().is_none(), "Unexpected additional commands.");
    let mut seen = std::collections::HashSet::new();
    let mut live = false;
    for row in new.lines() {
        let fields = row.split_ascii_whitespace().collect::<Vec<_>>();
        ensure!(
            fields.len() == 3
                && fields[2] == "Arbor"
                && resolve(fields[1])?.full() == fields[1]
                && seen.insert(fields[1]),
            "Invalid approved item."
        );
        match fields[0] {
            "pick" | "reword" => live = true,
            "drop" => {}
            "squash" | "fixup" if live => {}
            _ => bail!("Invalid editor operation"),
        }
    }
    ensure!(live && seen.len() == ids.len(), "Incomplete plan");
    Ok(new.to_owned())
}
pub fn invoke(mode: &str, destination: &Path) -> Result<()> {
    let dir = PathBuf::from(std::env::var_os("ARBOR_SESSION").context("Missing session")?);
    let git = PathBuf::from(std::env::var_os("ARBOR_GIT_DIR").context("Missing gitdir")?);
    let meta = dir.symlink_metadata()?;
    ensure!(
        dir.is_absolute()
            && meta.is_dir()
            && meta.mode() & 0o077 == 0
            && dir
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("arbor-editor-")),
        "Invalid editor session."
    );
    let file = destination.symlink_metadata()?;
    ensure!(
        file.is_file() && file.nlink() == 1 && file.len() < 8 * MIB as u64,
        "Unexpected editor file."
    );
    let dest = destination.canonicalize()?;
    let seq = git.join("rebase-merge");
    ensure!(seq.canonicalize()? == seq, "Invalid rebase folder");
    let output = if mode == "--arbor-sequence" {
        ensure!(
            dest == seq.join("git-rebase-todo"),
            "Unexpected todo location."
        );
        let text = fs::read_to_string(&dest)?;
        checked_todo(&text, &consume(&dir.join("plan"))?)?
    } else if mode == "--arbor-message" && dir.join("continue").symlink_metadata().is_ok() {
        ensure!(
            dest == git.join("COMMIT_EDITMSG"),
            "Unexpected editor invocation."
        );
        let request = consume(&dir.join("continue"))?;
        let (source, message) = request
            .split_once('\n')
            .context("Invalid message request")?;
        let done = fs::read_to_string(seq.join("done"))?;
        let mut step = commands(&done)
            .last()
            .context("No stopped step")?
            .split_ascii_whitespace();
        ensure!(
            step.next() == Some("pick") && step.next() == Some(source),
            "Unexpected message request."
        );
        message.to_owned()
    } else {
        ensure!(
            mode == "--arbor-message"
                && dest == git.join("COMMIT_EDITMSG")
                && dir.join("plan.used").is_file(),
            "Unexpected editor invocation."
        );
        let done = fs::read_to_string(seq.join("done"))?;
        let finished = commands(&done).collect::<Vec<_>>();
        let request = fs::read_to_string(dir.join("plan.used"))?;
        let approved = request
            .split_once("\n\n")
            .context("Missing approved sequence")?
            .1
            .lines()
            .collect::<Vec<_>>();
        ensure!(approved.starts_with(&finished), "Unexpected editor step.");
        // Git opens one message editor at the end of a chain of squash/fixup instructions.
        let mut iter = finished.iter().rev();
        let mut row = iter.next().context("No matching step")?;
        if row.starts_with("fixup ") {
            row = iter
                .find(|line| !line.starts_with("fixup "))
                .context("Missing squash")?;
            ensure!(row.starts_with("squash "), "Unexpected fixup message.");
        }
        let mut parts = row.split_ascii_whitespace();
        ensure!(
            matches!(parts.next(), Some("reword" | "squash")),
            "Unexpected message request."
        );
        let id = Oid::parse(parts.next().unwrap_or_default().as_bytes())
            .context("Expected exact step ID")?;
        consume(&dir.join(id.full()))?
    };
    let mut replacement =
        tempfile::NamedTempFile::new_in(dest.parent().context("Missing directory")?)?;
    replacement.write_all(output.as_bytes())?;
    replacement.as_file().sync_all()?;
    replacement.persist(&dest)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_modified_or_extra_instructions() {
        let oid = "a".repeat(40);
        let plan = format!("{oid}\n\npick {oid} Arbor\n");
        assert!(checked_todo("pick aaaaaaa original\n", &plan).is_ok());
        for input in [
            "pick bbbbbbb x",
            "exec unwanted",
            "pick aaaaaaa x\nbreak",
            "pick aaaaaaa x\npick aaaaaaa x",
        ] {
            assert!(checked_todo(input, &plan).is_err())
        }
        assert!(checked_todo("pick aaaaaaa original", &plan.replace("pick", "exec")).is_err());
    }
}
