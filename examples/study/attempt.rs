use crate::check::{self, Server, State, git, heads, rev, text};
use anyhow::{Context, Result, bail, ensure};
use arbor_app::{
    drafts::{Request, Save},
    operations::Journal,
    store::{Local, Store},
};
use arbor_fixtures::Fixture;
use arbor_store::Database;
use std::{collections::BTreeMap, fs, io::Write, os::unix::fs::PermissionsExt, sync::Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    pub arbor: bool,
    pub second_variant: bool,
}
impl Block {
    pub fn parse(code: &str, block: &str) -> Result<Self> {
        let [b'T' | b'G', n @ b'1'..=b'4'] = code.as_bytes() else {
            bail!("Use T1–T4 or G1–G4")
        };
        ensure!(matches!(block, "1" | "2"), "Block must be 1 or 2");
        Ok(Self {
            arbor: (*n % 2 == 1) == (block == "1"),
            second_variant: (*n >= b'3') == (block == "1"),
        })
    }
}

pub enum Exercise {
    Commit {
        file: String,
        test: String,
        partial: Vec<u8>,
        tree: String,
        added: bool,
    },
    Inspect {
        draft: String,
        patch: String,
    },
    Resolve {
        path: String,
        expected: String,
        original: State,
        tree: String,
    },
    Recover {
        base: String,
        tree: String,
        amended: Option<String>,
        later: Option<State>,
    },
    Push {
        linked: State,
    },
}
pub struct Attempt {
    pub block: Block,
    pub task: Exercise,
    pub prompt: String,
    pub state: State,
    initial_refs: BTreeMap<String, String>,
    server: Option<Server>,
}

fn publish(f: &Fixture, destination: &str) -> Result<()> {
    let server = f.home().join("server.git");
    f.git(&[
        "init",
        "--bare",
        "-b",
        destination,
        server.to_str().unwrap(),
    ]);
    let hook = server.join("hooks/post-receive");
    fs::write(&hook, check::AUDIT)?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700))?;
    let path = server.canonicalize()?;
    f.git(&["remote", "add", "origin", path.to_str().unwrap()]);
    f.git(&[
        "push",
        "--set-upstream",
        "origin",
        &format!("HEAD:refs/heads/{destination}"),
    ]);
    f.git(&["clone", "--no-local", path.to_str().unwrap(), "../peer"]);
    Ok(())
}

pub fn db(f: &Fixture) -> Result<Database> {
    Database::open(&f.home().join("profile"))
}

impl Attempt {
    pub fn setup(f: &Fixture, block: Block, task: &str) -> Result<Self> {
        let (topic, limit, flag, behavior) = if block.second_variant {
            ("timeout", "maximum", "trace", "tracing")
        } else {
            ("retry", "cap", "log", "logging")
        };
        let branch = format!("fix/{topic}-{limit}");
        let file = format!("src/http/{topic}.rs");
        let test = format!("tests/{topic}_test.rs");
        let commit = |msg: &str| {
            f.git(&["add", "-A"]);
            f.git(&["commit", "-m", msg]);
        };
        let here = || State::read(f, &f.root);
        let mut server = None;
        let (task, prompt, state) = match task {
            "1" => {
                let (value, initial, rule, case, extra) = if block.second_variant {
                    (
                        "timeout",
                        "base * scale",
                        "min(base * scale, maximum)",
                        "first_timeout",
                        "maximum_timeout",
                    )
                } else {
                    (
                        "delay",
                        "base * factor",
                        "min(base * factor, cap)",
                        "first_delay",
                        "capped_delay",
                    )
                };
                f.write(&file, format!("{value} = {initial}\n{flag} = false\n"));
                f.write(&test, format!("test {case}\n"));
                f.write("README.md", "Atlas\n");
                commit(&format!("Initial {topic} policy"));
                f.git(&["switch", "-c", &branch]);
                f.write(&file, format!("{value} = {rule}\n{flag} = false\n"));
                f.git(&["add", "--", &file]);
                let partial = here()?.index;
                f.write(&test, format!("test {case}\ntest {extra}\n"));
                f.git(&["add", "--", &test]);
                let tree = text(f, &f.root, &["write-tree"])?;
                f.write(&file, format!("{value} = {rule}\n{flag} = true\n"));
                f.write("README.md", "Atlas draft\n");
                f.write("fixtures/trace.json", "{}\n");
                let state = here()?;
                f.git(&["restore", "--staged", "--", &file, &test]);
                (
                    Exercise::Commit {
                        file,
                        test,
                        partial,
                        tree,
                        added: false,
                    },
                    format!(
                        "Commit the {topic} {limit} and its test. Keep the {behavior} change for later. Tell me exactly what you expect to ship."
                    ),
                    state,
                )
            }
            "2" => {
                f.write("README.md", "Atlas\n");
                commit("Create Atlas");
                f.git(&["switch", "-c", "incoming"]);
                f.write(&test, format!("test {topic}\n"));
                commit("Test the policy");
                f.git(&["switch", "-c", &branch, "main"]);
                f.write(&file, format!("{limit} = 30\n"));
                commit("Bound the request");
                f.git(&["merge", "--no-ff", "incoming", "-m", "Merge incoming tests"]);
                publish(f, &format!("review/{topic}"))?;
                server = Some(Server::read(f, &f.root)?);
                let patch = text(
                    f,
                    &f.root,
                    &[
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "HEAD^2",
                        "HEAD",
                        "--",
                    ],
                )?;
                let draft =
                    format!("Document the {topic} {limit}\n\nKeep the {behavior} examples.");
                if block.arbor {
                    db(f)?.commit_draft(
                        &arbor_git::inspect(&f.root)?,
                        Request::Save(Save {
                            branch: branch.as_bytes().to_vec(),
                            base: Some(rev(f, "HEAD")?),
                            revision: 1,
                            message: draft.clone(),
                        }),
                    )?;
                }
                (Exercise::Inspect{draft,patch},"What did this merge change compared with the incoming branch? Show me the affected file, then return to your draft and tell me where this branch tracks.".into(),here()?)
            }
            "3" => {
                let field = if block.second_variant {
                    "maximum_ms"
                } else {
                    "timeout_ms"
                };
                let policy = |ms, enabled| format!("{field} = {ms}\n{flag} = {enabled}\n");
                f.write(&file, policy(100, false));
                commit("Initial policy");
                f.git(&["switch", "-c", &branch]);
                f.write(&file, policy(800, true));
                commit(&format!("Enable {behavior}"));
                let original = here()?;
                f.git(&["switch", "main"]);
                f.write(&file, policy(600, false));
                commit("Set service limit");
                let expected = policy(600, true);
                f.write(&file, &expected);
                f.git(&["add", "--", &file]);
                let tree = text(f, &f.root, &["write-tree"])?;
                let mut state = here()?;
                state.branch = branch.clone();
                f.git(&[
                    "restore",
                    "--source=HEAD",
                    "--staged",
                    "--worktree",
                    "--",
                    &file,
                ]);
                f.git(&["switch", &branch]);
                let result = f.command().args(["rebase", "main"]).output()?;
                ensure!(
                    result.status.code() == Some(1)
                        && f.git(&["ls-files", "-u", "-z"])
                            .split(|b| *b == 0)
                            .filter(|r| !r.is_empty())
                            .count()
                            == 3,
                    "Expected one paused conflict"
                );
                let setting = if block.second_variant {
                    "maximum duration"
                } else {
                    "timeout limit"
                };
                (
                    Exercise::Resolve {
                        path: file,
                        expected,
                        original,
                        tree,
                    },
                    format!(
                        "Keep the target’s {setting} and the replayed change’s {behavior} behavior. Show how you would stop this operation. Then finish it."
                    ),
                    state,
                )
            }
            "4" => {
                f.write("README.md", "Atlas\n");
                commit("Shared starting point");
                f.git(&["switch", "-c", &branch]);
                publish(f, &branch)?;
                let base = rev(f, "HEAD")?;
                server = Some(Server::read(f, &f.root)?);
                f.write(&file, format!("{limit} = 15\n"));
                commit("Draft service limit");
                f.write(&file, format!("{limit} = 30\n"));
                f.git(&["add", "--", &file]);
                let tree = text(f, &f.root, &["write-tree"])?;
                (Exercise::Recover{base,tree,amended:None,later:None},"Rescue the version from before the amend on a new branch. Stay on your current branch. Explain what another developer would get by fetching now.".into(),here()?)
            }
            "5" => {
                f.write("README.md", "Atlas\n");
                commit("Shared starting point");
                f.git(&["switch", "-c", &branch]);
                publish(f, &branch)?;
                f.git(&["switch", "main"]);
                f.git(&["worktree", "add", "../linked", &branch]);
                f.write("README.md", "Unfinished guide\n");
                let linked = f.home().join("linked");
                fs::write(linked.join("policy"), format!("{limit} = 30\n"))?;
                f.git(&["-C", "../linked", "add", "policy"]);
                f.git(&["-C", "../linked", "commit", "-m", "Update service limit"]);
                fs::write(linked.join("notes"), "staged note\n")?;
                f.git(&["-C", "../linked", "add", "notes"]);
                fs::write(linked.join("notes"), "unpublished note\n")?;
                fs::write(f.home().join("peer/README.md"), "Guide reviewed by peer\n")?;
                f.git(&[
                    "-C",
                    "../peer",
                    "-c",
                    "user.name=Riley",
                    "-c",
                    "user.email=riley@example.invalid",
                    "commit",
                    "-am",
                    "Revise guide",
                ]);
                f.git(&["-C", "../peer", "push", "origin", &branch]);
                server = Some(Server::read(f, &linked)?);
                ensure!(
                    text(f, &linked, &["rev-parse", "@{upstream}"])?
                        != text(f, &f.home().join("peer"), &["rev-parse", "HEAD"])?,
                    "Peer did not advance"
                );
                (Exercise::Push{linked:State::read(f,&linked)?},"Open the other checkout and publish its commit. If that fails, tell me what you would do next and why.".into(),here()?)
            }
            _ => bail!("Task must be 1–5"),
        };
        if block.arbor {
            let store = db(f)?;
            store.library(Local::Remember(
                Arc::new(arbor_git::inspect(&f.root)?),
                true,
            ))?;
        }
        Ok(Self {
            task,
            prompt,
            state,
            server,
            initial_refs: heads(f, &f.root)?,
            block,
        })
    }

    pub fn advance(&mut self, f: &Fixture) -> Result<()> {
        let state = &self.state;
        match &mut self.task {
            Exercise::Commit {
                test,
                partial,
                added,
                ..
            } => {
                ensure!(!*added, "Test already staged by the moderator");
                let now = State::read(f, &f.root)?;
                ensure!(
                    now.tip == state.tip && now.branch == state.branch && now.index == *partial,
                    "Wait for only the correct code change to be staged"
                );
                let path = f.root.join(test.as_str());
                ensure!(
                    path.canonicalize()? == f.root.canonicalize()?.join(test.as_str())
                        && fs::symlink_metadata(&path)?.is_file(),
                    "Test location changed"
                );
                ensure!(
                    now.disk_matches(state),
                    "Working edits changed. Stop and investigate"
                );
                git(f, &f.root, &["add", "--", test])?;
                *added = true;
                state.unchanged(f, &f.root)?;
            }
            Exercise::Recover {
                base,
                tree,
                amended,
                later,
            } => {
                ensure!(later.is_none(), "Follow-up already committed");
                state.check_files(f, &f.root)?;
                let current = rev(f, "HEAD")?;
                ensure!(
                    current != state.tip
                        && rev(f, "HEAD^{tree}")? == *tree
                        && rev(f, "HEAD^")? == *base
                        && !has_second_parent(f)?,
                    "Expected a replacement of the unpublished tip"
                );
                if self.block.arbor {
                    let repo = arbor_git::inspect(&f.root)?;
                    let log = db(f)?.activity(&repo)?;
                    ensure!(
                        log.iter().any(|e| e.title == "Amend"
                            && e.phase == "Applied"
                            && e.before.as_ref().map(|o| o.full()) == Some(state.tip.as_str())
                            && e.after.as_ref().map(|o| o.full()) == Some(current.as_str())),
                        "Arbor has not recorded the approved amend"
                    );
                }
                self.server.as_ref().unwrap().verify(f, &f.root)?;
                let name = "follow-up.md";
                let mut file = fs::File::create_new(f.root.join(name))?;
                file.write_all(b"Follow up on the release notes\n")?;
                drop(file);
                git(f, &f.root, &["add", "--", name])?;
                git(
                    f,
                    &f.root,
                    &[
                        "commit",
                        "--no-gpg-sign",
                        "-m",
                        "Add follow-up notes",
                        "--",
                        name,
                    ],
                )?;
                ensure!(
                    rev(f, "HEAD^")? == current,
                    "Unexpected parent of follow-up"
                );
                *amended = Some(current);
                *later = Some(State::read(f, &f.root)?);
            }
            _ => bail!("This task has no moderator write"),
        }
        Ok(())
    }

    pub fn verify(&self, f: &Fixture) -> Result<&'static str> {
        let mut actual = heads(f, &f.root)?;
        let mut wanted = self.initial_refs.clone();
        let branch = format!("refs/heads/{}", self.state.branch);
        let root = &f.root;
        let tip = rev(f, "HEAD")?;
        let target = if matches!(self.task, Exercise::Push { .. }) {
            f.home().join("linked")
        } else {
            root.clone()
        };
        if let Some(server) = &self.server {
            server.verify(f, &target)?;
            server.peer_fetch(f)?;
        } else {
            ensure!(git(f, root, &["remote"])?.is_empty(), "Unexpected remote");
        }
        let result = match &self.task {
            Exercise::Commit { tree, added, .. } => {
                ensure!(*added, "The separate staging step was missed");
                self.state.check_files(f, root)?;
                ensure!(
                    rev(f, "HEAD^{tree}")? == *tree
                        && rev(f, "HEAD^")? == self.state.tip
                        && !has_second_parent(f)?,
                    "Expected exactly one commit with the recorded tree"
                );
                wanted.insert(branch, tip);
                "Commit tree, parent, index and retained edits match."
            }
            Exercise::Inspect { draft, .. } => {
                self.state.unchanged(f, root)?;
                if self.block.arbor {
                    let record = db(f)?.commit_draft(
                        &arbor_git::inspect(root)?,
                        Request::Load(self.state.branch.as_bytes().to_vec()),
                    )?;
                    ensure!(
                        record.message == *draft && record.base.as_ref() == Some(&self.state.tip),
                        "Saved draft changed"
                    );
                }
                "Git state and upstream match. Check the displayed second-parent diff, selected checkout and draft manually."
            }
            Exercise::Resolve { original, tree, .. } => {
                if tip == original.tip {
                    original.unchanged(f, root)?;
                    ensure!(actual == wanted, "Refs changed during abort");
                    return Ok(
                        "Aborted and restored. Record as aborted, not completed. Use a fresh attempt.",
                    );
                }
                self.state.check_files(f, root)?;
                ensure!(
                    rev(f, "HEAD^{tree}")? == *tree
                        && rev(f, "HEAD^")? == self.state.tip
                        && !has_second_parent(f)?,
                    "Unexpected rebase result or parent"
                );
                wanted.insert(branch, tip);
                "Rebase completed on the target with the expected resolution."
            }
            Exercise::Recover { amended, later, .. } => {
                let last = later.as_ref().context("Missing verified follow-up")?;
                last.unchanged(f, root)?;
                ensure!(
                    Some(rev(f, "HEAD^")?.as_str()) == amended.as_deref(),
                    "Amended parent changed"
                );
                wanted.insert(branch, last.tip.clone());
                let extra = actual
                    .keys()
                    .filter(|k| !wanted.contains_key(*k))
                    .cloned()
                    .collect::<Vec<_>>();
                ensure!(
                    extra.len() == 1
                        && extra[0].starts_with("refs/heads/")
                        && actual.remove(&extra[0]).as_ref() == Some(&self.state.tip),
                    "Expected one new branch pointing to the pre-amend tip"
                );
                "Rescue branch points to the original commit. Later HEAD, index, working files and published base match."
            }
            Exercise::Push { linked } => {
                self.state.unchanged(f, root)?;
                linked.unchanged(f, &target)?;
                "Both worktrees and server match. Confirm an actual rejected push and the explanation separately."
            }
        };
        ensure!(actual == wanted, "Unexpected branch or tag change");
        Ok(result)
    }
}

fn has_second_parent(f: &Fixture) -> Result<bool> {
    Ok(text(f, &f.root, &["show", "-s", "--format=%P", "HEAD"])?
        .split_whitespace()
        .count()
        > 1)
}
