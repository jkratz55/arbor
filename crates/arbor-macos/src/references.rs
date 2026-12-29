use super::*;
use arbor_app::operations::{Action, Plan, ReferenceEdit};
use arbor_domain::display_bytes;
pub const BRANCHES: isize = 70;
pub const TAGS: isize = 71;
pub const REMOTES: isize = 72;

impl Window {
    pub fn ref_command(&mut self, tag: isize) {
        use ReferenceEdit::*;
        let Some(s) = self.snapshot.clone() else {
            return;
        };
        if tag == REMOTES {
            self.session.request(Query::RemoteList(s));
            return;
        }
        let tags = tag == TAGS;
        let prefix = if tags { "refs/tags/" } else { "refs/heads/" };
        let refs = s
            .refs
            .iter()
            .filter_map(|r| {
                Some((
                    std::str::from_utf8(r.name.strip_prefix(prefix.as_bytes())?)
                        .ok()?
                        .to_owned(),
                    r,
                ))
            })
            .collect::<Vec<_>>();
        let mut rows = refs
            .iter()
            .map(|(name, r)| {
                format!(
                    "{}    {}    {}",
                    display_bytes(name.as_bytes()),
                    r.object.short(),
                    if r.object != r.tip { "Annotated" } else { "" }
                )
            })
            .collect::<Vec<_>>();
        if tags {
            rows.push("＋   Create Tag…".into())
        }
        let Some(i) = choose(
            if tags { "Tags" } else { "Local branches" },
            "Review a local reference. Publishing a tag requires separate confirmation.",
            &rows,
            "Inspect",
        ) else {
            return;
        };
        let op = if tags && i == refs.len() {
            let Some(id) = self.commit_target().cloned() else {
                ask(
                    "No tag target",
                    "Choose a single commit in History or create the first commit before tagging.",
                    &["OK"],
                );
                return;
            };
            let Some(name) = prompt(
                "Create tag",
                &format!("Target {}", id.full()),
                "Tag name",
                "Continue",
            ) else {
                return;
            };
            let msg = match ask(
                &display_bytes(name.as_bytes()),
                "Choose a local tag type.",
                &["Cancel", "Lightweight", "Annotated…"],
            ) {
                1 => None,
                2 => {
                    let Some(text) = inspect_text(
                        "Annotation",
                        "Enter the message for this tag.",
                        "",
                        Some("Create"),
                    ) else {
                        return;
                    };
                    Some(text)
                }
                _ => return,
            };
            Tag(name, id, msg)
        } else {
            let Some((name, _)) = refs.get(i) else { return };
            self.session.request(if tags {
                Query::InspectTag(s.clone(), name.clone())
            } else {
                Query::InspectBranch(s.clone(), name.clone())
            });
            return;
        };
        if self.review_current(&s, tag) {
            self.submit(Action::Reference(op))
        }
    }
    pub fn remote_editor(
        &mut self,
        s: Arc<Snapshot>,
        list: Vec<arbor_app::operations::Remote>,
        others: &[String],
    ) {
        use ReferenceEdit::*;
        let mut choices = list
            .iter()
            .map(|r| format!("{}    {}", r.name, r.fetch))
            .collect::<Vec<_>>();
        choices.push("＋   Add Remote…".into());
        let Some(i) = choose(
            "Remotes",
            &if others.is_empty() {
                "Adding or editing an address does not contact the server.".to_owned()
            } else {
                format!(
                    "Adding or editing an address does not contact the server.\n\nManage these with Git, since Arbor does not support their name or address: {}",
                    others.join(", ")
                )
            },
            &choices,
            "Continue",
        ) else {
            return;
        };
        let op = if i == list.len() {
            let Some(name) = prompt(
                "Add remote",
                "Enter a unique local name.",
                "origin",
                "Continue",
            ) else {
                return;
            };
            let Some(url) = prompt("Add remote", &name, "HTTPS or SSH URL", "Add") else {
                return;
            };
            RemoteAdd(name, url)
        } else {
            let Some(remote) = list.get(i).cloned() else {
                return;
            };
            let name = &remote.name;
            let prefix = format!("refs/remotes/{name}/");
            let refs = s
                .refs
                .iter()
                .filter(|r| r.name.starts_with(prefix.as_bytes()))
                .map(|r| {
                    format!(
                        "{}   {}",
                        arbor_domain::display_bytes(&r.name),
                        r.tip.short()
                    )
                })
                .collect::<Vec<_>>();
            let push = remote.push.as_deref().unwrap_or("Same as fetch");
            let addresses = format!("Fetch   {}\nPush    {push}", remote.fetch);
            let mut actions = vec![
                "Edit fetch URL".to_owned(),
                "Set separate push URL".into(),
                "Rename remote".into(),
                "Remove remote".into(),
                "Test fetch address".into(),
                "Test push address".into(),
            ];
            if remote.push.is_some() {
                actions.push("Use fetch address for pushes".into());
            }
            let Some(action) = choose(name, &addresses, &actions, "Review…") else {
                return;
            };
            match action {
                0 | 1 => {
                    let (title, note) = if action == 1 {
                        (
                            "Set push URL",
                            "The fetch URL stays unchanged. Use a push address for the same repository.",
                        )
                    } else if remote.push.is_none() {
                        (
                            "Set fetch URL",
                            "Both fetch and push will use this address.",
                        )
                    } else {
                        ("Set fetch URL", "The separate push URL stays unchanged.")
                    };
                    let Some(new) = prompt(
                        title,
                        &format!("{addresses}\n\n{note}"),
                        "New HTTPS or SSH URL",
                        "Save",
                    ) else {
                        return;
                    };
                    if action == 1 {
                        RemotePush(remote, Some(new))
                    } else {
                        RemoteSet(remote, new)
                    }
                }
                2 | 3 => {
                    let (title, verb) = if action == 2 {
                        ("Rename remote", "Continue")
                    } else {
                        ("Remove remote", "Remove")
                    };
                    let description = format!(
                        "{addresses}\n\n{} tracking references affected. Removal keeps local recovery refs visible to mirror pushes. The remote server stays unchanged.",
                        refs.len()
                    );
                    if !confirm_text(title, &description, &refs.join("\n"), verb) {
                        return;
                    }
                    if action == 2 {
                        let Some(new) = prompt("Rename remote", name, "New name", "Rename") else {
                            return;
                        };
                        RemoteRename(remote, new)
                    } else {
                        RemoteRemove(remote)
                    }
                }
                4 | 5 => {
                    let push = action == 5;
                    let description = format!(
                        "Read the default tip from {} with your Git credentials. This checks read access only. No refs will change.",
                        remote.url(push)
                    );
                    if ask("Test connection?", &description, &["Cancel", "Connect"]) == 1 {
                        self.status.setStringValue(ns_string!("Checking remote…"));
                        self.session.request(Query::TestRemote(s, remote, push))
                    }
                    return;
                }
                6 if ask(
                    "Use fetch address for pushes?",
                    &format!(
                        "{addresses}\n\nRemove the separate push URL. Future pushes will use the fetch URL."
                    ),
                    &["Cancel", "Use Fetch Address"],
                ) == 1 =>
                {
                    RemotePush(remote, None)
                }
                _ => return,
            }
        };
        self.session
            .request(Query::Write(Plan::new(s, Action::Reference(op))))
    }
}
