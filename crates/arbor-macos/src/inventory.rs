use super::*;
use arbor_app::operations::{Action, Stash, StashAction, Tree, TreeAction};
use arbor_domain::{Head, Oid, display_bytes, patch::Comparison};
use std::os::unix::ffi::OsStrExt;

pub const TREES: isize = 30;
pub const STASHES: isize = 31;
pub const SAVE_STASH: isize = 32;

enum Start {
    New(Option<Oid>),
    Existing(String, Oid),
}
fn tree_starts(s: &Snapshot, trees: &[Tree], selection: Option<&Oid>) -> Vec<(String, Start)> {
    let mut choices = Vec::new();
    let head = s.status.head.as_ref().and_then(Head::oid);
    if let Some(id) = head {
        choices.push((
            format!("New branch from HEAD    {}", id.short()),
            Start::New(Some(id.clone())),
        ));
    }
    if let Some(id) = selection
        && Some(id) != head
    {
        choices.push((
            format!("New branch from History selection    {}", id.short()),
            Start::New(Some(id.clone())),
        ));
    }
    choices.push(("New branch from a commit ID…".to_owned(), Start::New(None)));
    let occupied = trees
        .iter()
        .filter_map(|t| t.local_branch.as_deref())
        .collect::<std::collections::HashSet<_>>();
    for r in &s.refs {
        if let Some(bytes) = r.name.strip_prefix(b"refs/heads/")
            && let Ok(name) = std::str::from_utf8(bytes)
            && !occupied.contains(bytes)
        {
            choices.push((
                format!("Use {}    {}", display_bytes(bytes), r.tip.short()),
                Start::Existing(name.to_owned(), r.tip.clone()),
            ));
        }
    }
    choices
}

impl Window {
    #[cfg(debug_assertions)]
    pub(super) fn probe_tree_starts(&self, trees: &[Tree]) {
        let s = self.snapshot.as_ref().unwrap();
        let selected = trees[1].head.as_ref().unwrap();
        let choices = tree_starts(s, trees, Some(selected));
        assert!(matches!(&choices[1].1, Start::New(Some(id)) if id==selected));
        assert!(choices.iter().any(|(_, v)| matches!(v, Start::New(None))));
        assert!(
            choices
                .iter()
                .any(|(_, v)| matches!(v,Start::Existing(name,_) if name=="main"))
        );
        assert!(choices.iter().all(
            |(_, v)| !matches!(v,Start::Existing(name,_) if trees.iter().any(|t|t.local_branch.as_deref()==Some(name.as_bytes())))
        ));
        eprintln!(
            "Verified the worktree chooser includes the selected commit, manual ID and unused branches only."
        );
    }

    pub fn inventory(&mut self, tag: isize) {
        let Some(s) = &self.snapshot else { return };
        match tag {
            TREES => self.session.request(Query::Trees(s.repo.clone())),
            STASHES => self.session.request(Query::Stashes(s.repo.clone())),
            SAVE_STASH => {
                let unknown = s
                    .status
                    .untracked_unknown
                    .then_some(arbor_domain::Status::UNTRACKED_UNKNOWN);
                if let Some(issue) = unknown.or_else(|| s.features.stash_save_limit()) {
                    self.status.setStringValue(&ns(issue));
                    return;
                }
                if let Some(msg) = prompt(
                    "Save changes in a stash",
                    "Tracked changes, including the index, will be saved and removed from disk. Review affected paths before saving.",
                    "Stash description",
                    "Continue…",
                ) {
                    let untracked = s.status.changes.iter().filter(|c| c.code == b'?').count();
                    let tracked = s.status.paths().saturating_sub(untracked);
                    let include = if untracked == 0 {
                        false
                    } else if tracked == 0 {
                        true
                    } else {
                        match ask(
                            "Which changes should go in the stash?",
                            &format!(
                                "Choose a scope to preview the affected paths. This checkout has {tracked} tracked and {untracked} untracked changes."
                            ),
                            &["Cancel", "Tracked Only…", "Include Untracked…"],
                        ) {
                            1 => false,
                            2 => true,
                            _ => return,
                        }
                    };
                    self.session
                        .request(Query::StashPreview(s.clone(), msg, include))
                }
            }
            _ => {}
        }
    }
    pub fn review_stash(&mut self, s: Arc<Snapshot>, preview: arbor_app::operations::StashSave) {
        if self.snapshot.as_ref() != Some(&s) || self.session.pending(arbor_app::Slot::Write) {
            self.status
                .setStringValue(ns_string!("Changes updated. Preview the stash again."));
            return;
        }
        let alert = NSAlert::new(mt());
        let branch = s
            .status
            .head
            .as_ref()
            .map(|h| h.label())
            .unwrap_or_default();
        alert.setMessageText(&ns(&format!("Save a stash on {branch}?")));
        let mut explanation = String::from(
            "Git will save the listed changes and return those paths to HEAD. The stash will be visible in all worktrees.",
        );
        let protect = !preview.copies.is_empty();
        if protect {
            explanation.push_str(" Before Git converts the marked files, Arbor will save their original contents in local Recovery. These plaintext copies may contain secrets.");
        }
        alert.setInformativeText(&ns(&explanation));
        let area = view(rect(0., 0., 588., 300.));
        fill(&area, &NSColor::windowBackgroundColor());
        let title = label(
            &area,
            &preview.message,
            rect(4., 266., 580., 26.),
            FIXED,
            16.,
            true,
        );
        title.setSelectable(true);
        title.setToolTip(Some(&ns(&preview.message)));
        let count = if preview.paths == 1 {
            "1 path".to_owned()
        } else {
            format!("{} paths", preview.paths)
        };
        let scope = if preview.untracked {
            "Tracked and untracked"
        } else {
            "Tracked only"
        };
        label(
            &area,
            &format!("{count}    ·    {scope}"),
            rect(4., 237., 580., 23.),
            FIXED,
            13.,
            true,
        )
        .setTextColor(Some(&secondary_color()));
        let inset = if protect { 24. } else { 0. };
        let changes = editor(
            &area,
            rect(0., 39. + inset, 588., 188. - inset),
            FIXED,
            false,
            "Paths to stash",
        );
        changes.setBackgroundColor(&canvas_color());
        changes.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(13., 0.)));
        changes.setString(&ns(&preview.listing));
        let note = if preview.untracked {
            "Ignored files stay in this checkout."
        } else {
            "Untracked and ignored files stay in this checkout."
        };
        if protect {
            label(
                &area,
                "Recovery copies are stored locally in plaintext and expire after 7 days.",
                rect(4., 30., 580., 24.),
                FIXED,
                13.,
                true,
            );
        }
        label(&area, note, rect(4., 6., 580., 24.), FIXED, 13., false)
            .setTextColor(Some(&secondary_color()));
        alert.addButtonWithTitle(ns_string!("Cancel"));
        alert.addButtonWithTitle(ns_string!("Save Stash"));
        #[cfg(debug_assertions)]
        if self.probe && self.ticks == 557 {
            assert!(
                preview.listing.contains("README.md")
                    && preview.listing.contains("notes/request.txt")
                    && preview.listing.contains("Recovery copy")
                    && preview.copies.len() == 1
                    && alert.informativeText().to_string().contains("plaintext")
            );
            self.window.contentView().unwrap().addSubview(&area);
            self.capture_view("stash-preview", &area);
            area.removeFromSuperview();
            super::recovery::probe_confirm(&alert, "Save Stash");
        }
        alert.setAccessoryView(Some(&area));
        if alert.runModal() == 1001 {
            self.submit(Action::Stash(StashAction::Save(preview)))
        }
    }

    fn add_tree(&mut self, trees: &[Tree]) {
        let Some(s) = self.snapshot.as_ref() else {
            return;
        };
        let choices = tree_starts(s, trees, self.work.selected_commit.as_ref());
        let options = choices
            .iter()
            .map(|(title, _)| title.clone())
            .collect::<Vec<_>>();
        let Some(n) = choose(
            "New worktree",
            "Choose a starting commit for a new branch or attach an unused local branch.",
            &options,
            "Continue",
        ) else {
            return;
        };
        let Some((_, start)) = choices.into_iter().nth(n) else {
            return;
        };
        let (name, id, attach) = match start {
            Start::Existing(name, id) => (name, id, true),
            Start::New(start) => {
                let id = match start {
                    Some(id) => id,
                    None => {
                        let Some(text) = prompt(
                            "Start from a commit",
                            "Paste a full commit ID from this repository. Branch names, tag objects and abbreviated IDs are unavailable here.",
                            "Full commit ID",
                            "Continue",
                        ) else {
                            return;
                        };
                        let Some(id) = Oid::parse(text.trim().as_bytes()) else {
                            ask(
                                "Check the commit ID",
                                "Copy the complete 40 or 64 hexadecimal digits from History.",
                                &["OK"],
                            );
                            return;
                        };
                        id
                    }
                };
                let Some(name) = prompt(
                    "Name the new branch",
                    &format!(
                        "The new worktree will start at this commit.\n\n{}",
                        id.full()
                    ),
                    "Branch name",
                    "Choose Folder…",
                ) else {
                    return;
                };
                (name, id, false)
            }
        };
        let panel = NSSavePanel::savePanel(mt());
        let verb = if attach { "Attach" } else { "Create" };
        panel.setMessage(Some(&ns(&format!(
            "{verb} branch {} at {}. Choose a new folder outside existing repositories.",
            display_bytes(name.as_bytes()),
            id.full()
        ))));
        panel.setPrompt(Some(ns_string!("Create Worktree")));
        if panel.runModal() == 1
            && let Some(path) = panel.URL().and_then(|url| url.path())
        {
            let path = PathBuf::from(path.to_string());
            self.submit(Action::Tree(if attach {
                TreeAction::Attach(path, name, id)
            } else {
                TreeAction::Create(path, name, id)
            }));
        }
    }

    pub fn trees(&mut self, trees: Vec<Tree>) {
        let Some(s) = self.snapshot.clone() else {
            return;
        };
        if self.session.pending(arbor_app::Slot::Write) {
            return;
        }
        self.start_panel();
        let rows = trees
            .iter()
            .map(|t| rows::Row::Record {
                title: t.branch.clone(),
                subtitle: tree_path(t),
                badge: if t.prunable {
                    "Missing"
                } else if t.path == s.repo.root.canonical {
                    "Current"
                } else if t.locked {
                    "Locked"
                } else if t.primary {
                    "Primary"
                } else {
                    "Linked"
                }
                .into(),
                warning: t.prunable,
            })
            .collect();
        let summary = format!(
            "{} worktrees    /    Shared branches and stashes    /    Separate files, index and drafts",
            trees.len()
        );
        let p = Panel::mount(
            &self.canvas(),
            Mode::Worktrees(trees),
            "Worktrees",
            &summary,
            &[
                ("Open Window", OPEN_TREE),
                ("Refresh", REFRESH),
                ("Lock…", LOCK_TREE),
                ("Remove…", REMOVE_TREE),
                ("New Worktree…", ADD_TREE),
            ],
        );
        p.list.rows(rows);
        p.list.select(0);
        self.status = p.footer.clone();
        self.window.makeFirstResponder(Some(&p.list.table));
        self.panel = Some(p);
    }
    pub fn stashes(&mut self, items: Vec<Stash>) {
        if self.session.pending(arbor_app::Slot::Write) || self.snapshot.is_none() {
            return;
        }
        self.start_panel();
        let rows = items
            .iter()
            .map(|t| rows::Row::Record {
                title: t.summary.clone(),
                subtitle: format!("{}   ·   {}", t.id.short(), timestamp(t.created)),
                badge: format!("stash@{{{}}}", t.index),
                warning: false,
            })
            .collect();
        let summary = format!(
            "{} saved changes    /    Shared by all worktrees    /    Applying keeps the original stash",
            items.len()
        );
        let p = Panel::mount(
            &self.canvas(),
            Mode::Stashes(items, false),
            "Stashes",
            &summary,
            &[
                ("Tracked Files", TRACKED),
                ("Untracked Files", UNTRACKED),
                ("Drop…", DROP_STASH),
                ("Review Apply…", APPLY_STASH),
                ("New Stash…", SAVE_STASH),
            ],
        );
        p.list.rows(rows);
        p.list.select(0);
        self.status = p.footer.clone();
        self.window.makeFirstResponder(Some(&p.list.table));
        self.panel = Some(p);
    }
    pub fn inventory_panel_command(&mut self, tag: isize) {
        let (Some(p), Some(s)) = (&mut self.panel, &self.snapshot) else {
            return;
        };
        let previous = p.selected;
        p.update(s);
        if previous != p.selected {
            p.load_inventory(&mut self.session, s)
        }
        if matches!(p.mode, Mode::Modules { .. }) {
            if tag == REFRESH {
                if p.stale {
                    self.end_panel();
                    self.refresh();
                } else {
                    p.selected = -2;
                    p.update(s);
                    p.load_inventory(&mut self.session, s);
                }
            } else if tag == OPEN_TREE
                && p.controls[1].isEnabled()
                && let Mode::Modules { open, .. } = &p.mode
            {
                self.open_new = open.clone();
            }
            return;
        }
        if tag == REFRESH {
            let route = if matches!(p.mode, Mode::Worktrees(..)) {
                TREES
            } else {
                STASHES
            };
            if p.stale {
                self.end_panel();
                self.refresh()
            } else {
                self.inventory(route)
            }
            return;
        }
        if p.controls
            .iter()
            .find(|b| b.tag() == tag)
            .is_none_or(|b| !b.isEnabled())
        {
            return;
        }
        let i = p.selected as usize;
        match &mut p.mode {
            Mode::Worktrees(trees) => {
                if tag == ADD_TREE {
                    let trees = trees.clone();
                    self.end_panel();
                    self.add_tree(&trees);
                    return;
                }
                let Some(tree) = trees.get(i).cloned() else {
                    return;
                };
                match tag {
                    OPEN_TREE => self.open_new = Some(tree.path),
                    LOCK_TREE => {
                        let verb = if tree.locked { "Unlock" } else { "Lock" };
                        if ask(
                            &format!("{verb} this worktree?"),
                            &format!(
                                "{}{}",
                                tree_path(&tree),
                                tree.lock_reason
                                    .as_ref()
                                    .map_or(String::new(), |reason| format!(
                                        "\n\nLock reason\n{reason}"
                                    ))
                            ),
                            &["Cancel", verb],
                        ) == 1
                        {
                            self.end_panel();
                            let lock = !tree.locked;
                            self.submit(Action::Tree(TreeAction::Lock(tree, lock)))
                        }
                    }
                    REMOVE_TREE => {
                        if self.siblings.iter().any(|(open, _)| open == &tree.path) {
                            ask(
                                "Worktree in use",
                                "Close its window before removing this checkout.",
                                &["OK"],
                            );
                            return;
                        }
                        let name = tree_path(&tree);
                        if let Some(typed) = prompt(
                            "Remove this checkout?",
                            &format!(
                                "Type the full path to remove this folder and its private Git directory, including its HEAD reflog. The branch will remain. Open windows, extra files and differences from the stored file bytes, including converted line endings, block removal.\n\n{name}"
                            ),
                            "Full path",
                            "Remove Worktree",
                        ) {
                            if typed != name {
                                ask("Path did not match", "No worktree was removed.", &["OK"]);
                                return;
                            }
                            self.end_panel();
                            self.submit(Action::Tree(TreeAction::Remove(tree)))
                        }
                    }
                    _ => {}
                }
            }
            Mode::Stashes(items, other) => {
                if tag == SAVE_STASH {
                    self.end_panel();
                    self.inventory(SAVE_STASH);
                    return;
                }
                let Some(stash) = items.get(i).cloned() else {
                    return;
                };
                match tag {
                    TRACKED | UNTRACKED => {
                        *other = tag == UNTRACKED;
                        p.inventory_selection(s);
                        p.load_inventory(&mut self.session, s);
                    }
                    APPLY_STASH => {
                        if p.stale || self.session.pending(arbor_app::Slot::Inventory) {
                            return;
                        }
                        self.status.setStringValue(ns_string!(
                            "Checking conflicts, saved index and file destinations…"
                        ));
                        self.session
                            .request(Query::ReviewStashApply(s.clone(), stash, *other));
                    }
                    DROP_STASH
                        if ask(
                            "Drop this stash?",
                            &format!(
                                "{}\n{}\n\nThis affects all worktrees. Use Restore Stash in Activity to recover the entry within 30 days. Mirror pushes may export it.",
                                stash.summary,
                                stash.id.full()
                            ),
                            &["Cancel", "Drop"],
                        ) == 1 =>
                    {
                        self.end_panel();
                        self.submit(Action::Stash(StashAction::Drop(stash)))
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

pub(super) const OPEN_TREE: isize = 130;
const ADD_TREE: isize = 131;
const LOCK_TREE: isize = 132;
const REMOVE_TREE: isize = 133;
const TRACKED: isize = 134;
pub const UNTRACKED: isize = 135;
const DROP_STASH: isize = 136;
pub(super) const APPLY_STASH: isize = 137;

fn tree_path(t: &Tree) -> String {
    arbor_domain::display_bytes(t.path.as_os_str().as_bytes())
}
fn comparison(stash: &Stash, other: bool) -> Comparison {
    if other && stash.parents.len() == 3 {
        Comparison::Commit {
            target: stash.parents[2].clone(),
            parent: None,
        }
    } else {
        Comparison::Commit {
            target: stash.id.clone(),
            parent: Some(stash.parents[0].clone()),
        }
    }
}

impl Panel {
    pub fn inventory_selection(&mut self, s: &Snapshot) {
        let i = self.selected as usize;
        // Every action here changes files, or could remove some unseen.
        let unknown = s
            .status
            .untracked_unknown
            .then_some(arbor_domain::Status::UNTRACKED_UNKNOWN);
        let ready = s.operation == arbor_domain::Operation::Idle
            && !s.repo.bare
            && !self.stale
            && unknown.is_none();
        self.detail.setString(ns_string!(""));
        for button in &self.controls {
            button.setEnabled(false)
        }
        match &mut self.mode {
            Mode::Modules { paths, open, .. } => {
                *open = None;
                self.controls[0].setEnabled(true);
                self.heading
                    .setStringValue(&ns(&paths.get(i).map(|p| p.display()).unwrap_or_default()));
                self.info
                    .setStringValue(ns_string!("Checking checkout identity…"));
                self.footer.setStringValue(ns_string!(
                    "Arbor never initializes or updates a submodule here."
                ));
            }
            Mode::Worktrees(trees) => {
                self.controls[1].setEnabled(true);
                self.controls[4].setEnabled(
                    ready
                        && s.status
                            .head
                            .as_ref()
                            .and_then(arbor_domain::Head::oid)
                            .is_some(),
                );
                let Some(tree) = trees.get(i) else { return };
                let current = tree.path == s.repo.root.canonical;
                self.heading.setStringValue(&ns(&tree.branch));
                let state = if current {
                    "Current"
                } else if tree.primary {
                    "Primary"
                } else {
                    "Linked"
                };
                self.info.setStringValue(&ns(&format!(
                    "{state}    ·    {}    ·    {}",
                    if tree.locked { "Locked" } else { "Unlocked" },
                    tree.head
                        .as_ref()
                        .map_or("Unborn", arbor_domain::Oid::short)
                )));
                self.detail
                    .setString(&ns(&format!("{}\n\nInspecting worktree…", tree_path(tree))));
                self.controls[0].setEnabled(!current && !tree.prunable);
                self.controls[2].setEnabled(ready && !tree.primary && !tree.prunable);
                self.controls[2].setTitle(&ns(if tree.locked { "Unlock…" } else { "Lock…" }));
                self.footer.setStringValue(&ns(unknown.unwrap_or(
                    "Open each linked checkout separately to review trust. Counts are snapshots.",
                )));
            }
            Mode::Stashes(items, other) => {
                let issue = unknown.or_else(|| s.features.stash_save_limit());
                self.controls[4]
                    .setEnabled(ready && !s.status.changes.is_empty() && issue.is_none());
                self.controls[4].setToolTip(issue.map(ns).as_deref());
                let warning = s.features.assumed.as_ref().map(|path| format!(
                    "Save Stash disabled    ·    Assume-unchanged on {}    ·    Check git ls-files -v for other hidden paths.",
                    path.display()
                ));
                if let Some(message) = warning.as_deref().or(issue) {
                    self.footer.setStringValue(&ns(message));
                    self.footer.setToolTip(Some(&ns(message)));
                } else {
                    self.footer.setToolTip(None);
                }
                let Some(item) = items.get(i) else {
                    self.heading.setStringValue(ns_string!("No stashes"));
                    if let Some(reason) = issue {
                        self.info.setStringValue(&ns(reason));
                        return;
                    }
                    self.info.setStringValue(ns_string!(
                        "Save local changes here before switching tasks."
                    ));
                    self.footer.setStringValue(ns_string!(
                        "A stash can include tracked and untracked files."
                    ));
                    return;
                };
                *other &= item.parents.len() == 3;
                self.heading.setStringValue(&ns(&item.summary));
                self.info.setStringValue(&ns(&format!(
                    "Base {}    /    {}    /    {}",
                    item.parents[0].short(),
                    item.id.short(),
                    if *other {
                        "Untracked files"
                    } else {
                        "Tracked files"
                    }
                )));
                self.detail.setString(ns_string!("Loading stash diff…"));
                self.controls[0].setEnabled(*other);
                self.controls[1].setEnabled(!*other && item.parents.len() == 3);
                let unique = items.iter().filter(|other| other.id == item.id).count() == 1;
                self.controls[2].setEnabled(ready && unique);
                if issue.is_some() {
                    return;
                }
                self.footer.setStringValue(&ns(if !unique {"This saved object appears more than once. Drop is disabled to protect both entries."} else if !s.status.changes.is_empty(){"Applying requires a clean checkout. Save or commit the current changes first."}else if item.parents.len()==3{"Review Apply checks tracked conflicts and untracked destinations before you choose how to apply."}else{"Review Apply checks for conflicts and whether the saved index can be restored."}));
            }
            _ => {}
        }
        if self.stale {
            self.footer.setStringValue(ns_string!(
                "Repository changed. Refresh the checkout before making changes."
            ))
        }
    }
    pub fn load_inventory(&self, session: &mut Session, s: &Snapshot) {
        let i = self.selected as usize;
        match &self.mode {
            Mode::Trace(page, _) => {
                if let Some(row) = page.rows.get(i) {
                    session.request(Query::CommitInfo(s.repo.clone(), row.id.clone()))
                }
            }
            Mode::Results(..) => self.request_result(session, s),
            Mode::Modules { parent, paths, .. } if !self.stale => {
                if let Some(path) = paths.get(i) {
                    session.request(Query::ModuleInfo(parent.clone(), path.clone()))
                }
            }
            Mode::Worktrees(trees) => {
                if let Some(tree) = trees.get(i) {
                    session.request(Query::TreeInfo(s.repo.clone(), tree.clone()))
                }
            }
            Mode::Stashes(items, other) => {
                session.invalidate(arbor_app::Slot::Inventory);
                if let Some(item) = items.get(i) {
                    session.request(Query::Patch(
                        s.repo.clone(),
                        comparison(item, *other),
                        Default::default(),
                    ))
                }
            }
            _ => {}
        }
    }
    pub fn tree_info(&self, tree: &Tree, info: Option<&Snapshot>, open: bool, issue: Option<&str>) {
        let Mode::Worktrees(trees) = &self.mode else {
            return;
        };
        if trees.get(self.selected as usize) != Some(tree) {
            return;
        }
        let status=match info{
            None=>"Status unknown. Open and trust this checkout to see its files, or check the folder if unavailable.".to_owned(),
            Some(s)=>{
                let staged=s.status.changes.iter().filter(|c|c.side==arbor_domain::Side::Staged).count();
                let conflicts=s.status.changes.iter().filter(|c|c.side==arbor_domain::Side::Conflict).count();
                let clean=s.status.clean()&&s.operation==arbor_domain::Operation::Idle;
                self.controls[3].setEnabled(self.controls[2].isEnabled()&&!self.stale&&!open&&clean&&issue.is_none()&&!tree.locked&&self.controls[0].isEnabled()&&matches!(s.status.head,Some(arbor_domain::Head::Attached(..))));
                let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
                format!("{}{} changed paths    ·    {staged} staged    ·    {conflicts} conflicts\nOperation    {:?}\nObserved     {}",if s.status.untracked_unknown {"At least "} else {""},s.status.paths(),s.operation,timestamp(now as i64))
            }
        };
        let note = if let Some(reason) = &tree.lock_reason {
            format!("\n\nLock reason\n{reason}")
        } else if let Some(reason) = &tree.prune_reason {
            format!("\n\nUnavailable checkout\n{reason}")
        } else {
            String::new()
        };
        if open {
            self.footer.setStringValue(ns_string!(
                "Close this checkout’s other window before removal. Refresh after closing it."
            ));
        } else if let Some(reason) = issue {
            self.footer.setStringValue(&ns(reason));
        } else if self.controls[3].isEnabled() {
            self.footer.setStringValue(ns_string!(
                "Removal checks the files, index and private Git directory. The branch remains."
            ));
        }
        self.detail.setString(&ns(&format!(
            "Checkout\n{}\n\nHEAD\n{}{note}\n\n{status}",
            tree_path(tree),
            tree.head.as_ref().map_or("—", arbor_domain::Oid::full)
        )));
    }
    pub fn stash_patch(&self, patch: &arbor_domain::patch::Patch, s: &Snapshot) {
        let Mode::Stashes(items, other) = &self.mode else {
            return;
        };
        if !items
            .get(self.selected as usize)
            .is_some_and(|item| comparison(item, *other) == patch.comparison)
        {
            return;
        }
        diff::Document::default().paint(&self.detail, patch);
        self.controls[3].setEnabled(
            s.operation == arbor_domain::Operation::Idle
                && !s.repo.bare
                && s.status.clean()
                && s.status.head.as_ref().and_then(Head::oid).is_some()
                && !self.stale,
        );
    }
}
