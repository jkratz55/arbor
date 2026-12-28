//! A read-only inspector. The child must pass its own opening and trust flow.
use super::*;
use arbor_app::{ModuleState, Slot};
use arbor_domain::{Gitlink, Head, Oid, RepoPath, Side};

fn badge(link: &Gitlink) -> &'static str {
    if link.conflict {
        "Conflict"
    } else if link.index.is_none() {
        "Removed"
    } else if link.previous.is_none() {
        "Added"
    } else if link.previous != link.index {
        "Staged"
    } else if link.moved {
        "Moved"
    } else {
        "Recorded"
    }
}
impl Window {
    pub(super) fn modules(&mut self) {
        let Some(s) = self.snapshot.clone() else {
            return;
        };
        if self.session.pending(Slot::Write) || s.features.modules.is_empty() {
            return;
        }
        self.start_panel();
        let paths = s.features.modules.keys().cloned().collect();
        let rows = s
            .features
            .modules
            .iter()
            .map(|(path, link)| rows::Row::Record {
                title: path.display(),
                subtitle: if link.conflict {
                    "Resolve outside Arbor".into()
                } else {
                    format!(
                        "{}  →  {}",
                        link.previous.as_ref().map_or("—", Oid::short),
                        link.index.as_ref().map_or("—", Oid::short)
                    )
                },
                badge: badge(link).into(),
                warning: link.conflict || link.moved,
            })
            .collect();
        let p = Panel::mount(
            &self.canvas(),
            Mode::Modules {
                parent: s.clone(),
                paths,
                open: None,
            },
            "Submodules",
            &format!(
                "{} paths    /    HEAD → Index    /    Each checkout has its own trust settings",
                s.features.modules.len()
            ),
            &[("Refresh", REFRESH), ("Open Window", OPEN_TREE)],
        );
        p.list.rows(rows);
        p.list.select(0);
        self.status = p.footer.clone();
        self.window.makeFirstResponder(Some(&p.list.table));
        self.panel = Some(p);
    }
    #[cfg(debug_assertions)]
    pub(super) fn module_probe(&mut self) {
        assert!(
            self.probe_start.elapsed().as_secs() < 20,
            "Submodule probe timed out at {}",
            self.ticks
        );
        if self.snapshot.is_none() {
            return;
        }
        if self.panel.is_some() {
            self.panel_tick();
        }
        if [Slot::Status, Slot::Inventory, Slot::Detail, Slot::Draft]
            .iter()
            .any(|s| self.session.pending(*s))
        {
            return;
        }
        let Some(p) = self.panel.as_ref() else {
            self.command(MODULES);
            return;
        };
        let text = p.detail.string().to_string();
        match self.ticks {
            0 => {
                assert!(
                    text.contains("1 modified") && text.contains("1 untracked"),
                    "{text}"
                );
                assert!(p.controls[1].isEnabled());
                self.capture("submodules");
                p.list.select(1);
            }
            1 => {
                assert!(
                    text.contains("Trust this checkout") && p.controls[1].isEnabled(),
                    "{text}"
                );
                self.capture("submodule-trust");
                p.list.select(2);
            }
            _ => {
                assert!(
                    text.contains("Initialize") && !p.controls[1].isEnabled(),
                    "{text}"
                );
                self.capture("submodule-missing");
                eprintln!(
                    "Submodule IDs, staged pointer, dirty trusted checkout, separate trust and inactive checkout verified."
                );
                self.stop_probe();
            }
        }
        self.ticks += 1;
    }
}

impl Panel {
    pub(super) fn module_info(
        &mut self,
        snapshot: &Arc<Snapshot>,
        path: &RepoPath,
        state: ModuleState,
    ) {
        let Mode::Modules {
            paths,
            parent,
            open,
        } = &mut self.mode
        else {
            return;
        };
        if self.stale
            || !Arc::ptr_eq(parent, snapshot)
            || paths.get(self.selected as usize) != Some(path)
        {
            return;
        }
        let link = &snapshot.features.modules[path];
        let change = if link.conflict {
            "Resolve the gitlink conflict outside Arbor."
        } else if link.moved {
            "Nested HEAD differs from the index."
        } else if link.index != link.previous {
            "Staged change to the recorded commit."
        } else {
            "The recorded commit is unchanged."
        };
        self.info.setStringValue(&ns(change));
        let id = |v: &Option<Oid>| {
            v.as_ref()
                .map_or_else(|| "No gitlink".to_owned(), |v| v.full().to_owned())
        };
        let mut detail = if link.conflict {
            "Unmerged gitlink\nThere is no single index commit yet.".to_owned()
        } else {
            format!(
                "Parent HEAD\n{}\n\nParent index\n{}",
                id(&link.previous),
                id(&link.index)
            )
        };
        detail.push_str("\n\nNested checkout\n");
        *open = match state {
            ModuleState::Missing => {
                detail.push_str("No initialized checkout at this path.\nInitialize it with Git outside Arbor if needed, then refresh.");
                None
            }
            ModuleState::Unavailable(repo) => {
                detail
                    .push_str("Could not verify changes. Open the checkout to inspect its status.");
                Some(repo.root.canonical.clone())
            }
            ModuleState::NeedsTrust(repo) => {
                detail.push_str("Changes unknown. Trust this checkout in its own window to inspect the working tree.");
                Some(repo.root.canonical.clone())
            }
            ModuleState::Ready(data) => {
                let head = data.status.head.as_ref();
                let tip = head.and_then(Head::oid);
                let changes = &data.status.changes;
                let count = |side| {
                    changes
                        .iter()
                        .filter(|c| c.side == side && c.code != b'?')
                        .count()
                };
                let unknown = if data.status.untracked_unknown {
                    "unknown".to_owned()
                } else {
                    changes
                        .iter()
                        .filter(|c| c.code == b'?')
                        .count()
                        .to_string()
                };
                let label = if tip.is_some() && tip == link.index.as_ref() {
                    "Matches index"
                } else if tip.is_some() {
                    "Differs from index"
                } else {
                    "No commit"
                };
                detail.push_str(&format!("{}    ·    {label}\n{}\n\nWorking tree\n{} staged    ·    {} modified    ·    {unknown} untracked    ·    {} conflicts",
                    head.map(Head::label).unwrap_or_default(),tip.map_or("—",Oid::full),
                    count(Side::Staged),count(Side::Unstaged),count(Side::Conflict)));
                if data.operation != arbor_domain::Operation::Idle {
                    detail.push_str(&format!("\nOperation    {:?}", data.operation));
                }
                if !changes.is_empty() {
                    detail.push_str("\n\nChanged paths");
                    for c in changes.iter().take(40) {
                        let kind = match c.side {
                            Side::Staged => "staged",
                            Side::Conflict => "conflict",
                            _ if c.code == b'?' => "untracked",
                            _ => "unstaged",
                        };
                        detail.push_str(&format!("\n{kind:<12}{}", c.path.display()));
                    }
                    if changes.len() > 40 {
                        detail.push_str("\nOpen the checkout to see all changes.");
                    }
                }
                Some(data.repo.root.canonical.clone())
            }
        };
        self.controls[1].setEnabled(open.is_some());
        self.detail.setString(&ns(&detail));
        self.detail.scrollRangeToVisible(NSRange::new(0, 0));
        self.footer.setStringValue(ns_string!("Read-only inspection. Refresh to check nested changes. Further submodules are excluded."));
    }
}
