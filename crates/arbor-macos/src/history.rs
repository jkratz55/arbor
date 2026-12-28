use super::*;
use arbor_domain::{Oid, patch::Comparison};
pub const FILE_HISTORY: isize = 61;
pub const BLAME: isize = 62;
pub const ENDPOINT: isize = 63;
pub const COMPARE: isize = 64;
pub const DETAILS: isize = 65;
pub const REVEAL: isize = 66;

impl Window {
    pub fn history_action(&mut self, tag: isize) {
        let Some(s) = &self.snapshot else { return };
        let pair = if tag == COMPARE {
            self.comparison_pair()
        } else {
            None
        };
        let id = pair
            .as_ref()
            .map(|(_, id)| id)
            .or_else(|| self.commit_target())
            .cloned();
        let Some(id) = id else { return };
        match tag {
            DETAILS => self.session.request(Query::Message(s.repo.clone(), id)),
            ENDPOINT => {
                self.status.setStringValue(&ns(&format!(
                    "Compare from {}. Select another commit and choose Compare.",
                    id.short()
                )));
                self.work.compare = Some(id)
            }
            COMPARE => {
                let Some((from, id)) =
                    pair.or_else(|| self.work.compare.clone().map(|from| (from, id)))
                else {
                    ask(
                        "Choose a starting commit",
                        "Select a commit and use Set Comparison Start.",
                        &["OK"],
                    );
                    return;
                };
                let choices = vec![
                    format!("{} → {}    Direct", from.short(), id.short()),
                    format!("{} → {}    Swap", id.short(), from.short()),
                    format!("Common ancestor → {}    Since fork", id.short()),
                ];
                let Some(which) = choose(
                    "Compare commits",
                    &format!("Start    {}\nEnd      {}", from.full(), id.full()),
                    &choices,
                    "Compare",
                ) else {
                    return;
                };
                let q = match which {
                    0 => Query::HistoryComparison(
                        s.repo.clone(),
                        Comparison::Commit {
                            target: id,
                            parent: Some(from),
                        },
                    ),
                    1 => Query::HistoryComparison(
                        s.repo.clone(),
                        Comparison::Commit {
                            target: from,
                            parent: Some(id),
                        },
                    ),
                    2 => Query::SinceFork(s.repo.clone(), from, id),
                    _ => return,
                };
                self.session.request(q)
            }
            REVEAL => self.reveal(id),
            FILE_HISTORY | BLAME => {
                if !self.work.history
                    && let Some(c) = &self.work.current
                {
                    self.load_trace(arbor_domain::history::Trace {
                        id,
                        path: c.original.clone().unwrap_or_else(|| c.path.clone()),
                        blame: tag == BLAME,
                        offset: 0,
                    })
                } else {
                    self.session
                        .request(Query::Files(s.repo.clone(), id, tag == BLAME))
                }
            }
            _ => {}
        }
    }
    pub fn reveal(&mut self, id: Oid) {
        let locate = self.panel.is_none() && self.work.history && !self.work.query.is_empty();
        self.remember();
        let left_panel = self.panel.is_some();
        if left_panel {
            self.start_panel();
            self.panel = None;
        }
        self.work.selected_commit = Some(id.clone());
        if !locate {
            self.work.scope = Scope::Pinned(id.clone());
        }
        self.work.history = true;
        self.work.review = false;
        self.work.query.clear();
        if let Some(s) = self.snapshot.clone() {
            self.show_changes(s);
            if locate {
                self.seek_history(Some(HistoryAnchor {
                    id,
                    inspected: None,
                    parent: 0,
                    origin: None,
                    several: Vec::new(),
                }));
            }
        }
        if left_panel {
            // A panel can stay open across changes it only marks as stale.
            self.refresh();
        }
    }
}

impl Window {
    pub fn history_probe(&mut self) {
        for slot in [
            arbor_app::Slot::History,
            arbor_app::Slot::Detail,
            arbor_app::Slot::CommitInfo,
        ] {
            if self.session.pending(slot) {
                return;
            }
        }
        let list = self.files.as_ref().unwrap();
        match self.ticks {
            501 => {
                assert_eq!(self.work.history_data.len(), 200);
                self.command(MORE);
            }
            502 => {
                assert_eq!(self.work.history_data.len(), 250);
                list.select(229);
                self.selection_changed();
            }
            503 => {
                assert_eq!(
                    self.work.selected_commit.as_ref(),
                    Some(&self.work.history_data[229].id)
                );
                self.capture("filtered-history");
                // Scroll away from the selected commit without changing it.
                list.table
                    .scrollPoint(NSPoint::new(0., list.table.rectOfRow(205).origin.y + 7.));
                assert!(self.window.makeFirstResponder(Some(&list.table)));
                self.command(REVEAL);
            }
            504 => {
                assert!(self.work.scope == Scope::All && self.work.query.is_empty());
                let i = list.table.selectedRow() as usize;
                assert!(i >= 200);
                assert_eq!(self.work.history_data[i].author, "Sam Rivera");
                self.selection_changed();
                self.command(BACK);
            }
            505 => {
                assert_eq!(self.work.query, "author:Sam");
                assert_eq!(list.table.selectedRow(), 229);
                let y = list.table.rectOfRow(205).origin.y + 7.;
                assert!(
                    (list.table.visibleRect().origin.y - y).abs() < 1.1,
                    "Restored history scroll {} expected {y}",
                    list.table.visibleRect().origin.y
                );
                assert!(std::ptr::eq(
                    &*self.window.firstResponder().unwrap(),
                    &*list.table as &NSResponder
                ));
                self.selection_changed();
                self.command(FORWARD)
            }
            506 => {
                assert!(self.work.query.is_empty() && list.table.selectedRow() >= 200);
                eprintln!(
                    "Verified deep filtered selection, reveal in full graph, Back and Forward past a page boundary."
                );
                self.stop_probe();
                return;
            }
            _ => unreachable!(),
        }
        self.ticks += 1;
    }
}

#[cfg(debug_assertions)]
impl Window {
    pub(super) fn parent_probe_action(&self) -> Option<Retained<NSPopUpButton>> {
        if self.ticks != 950
            || self.work.parent != 0
            || !std::env::args_os()
                .nth(1)
                .is_some_and(|s| s == "--history-probe")
        {
            return None;
        }
        self.work.inspector.as_ref()?.parent_picker()
    }

    pub(super) fn boundary_probe(&mut self) {
        use arbor_app::Slot;
        assert!(
            self.probe_start.elapsed().as_secs() < 22,
            "History fixture timed out at {}",
            self.ticks
        );
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let home = snapshot.repo.root.canonical.parent().unwrap();
        let signal = |name: &str| std::fs::write(home.join(name), []).unwrap();
        if matches!(self.ticks, 944 | 948)
            || self.ticks == 945 && home.join("added").exists()
            || self.ticks == 964 && home.join("removed").exists()
        {
            self.check_for_changes();
        }
        if [
            Slot::History,
            Slot::Status,
            Slot::CommitInfo,
            Slot::Detail,
            Slot::Draft,
        ]
        .into_iter()
        .any(|s| self.session.pending(s))
        {
            return;
        }
        self.selection_changed();
        if self.work.search_at.is_some()
            || self.session.pending(Slot::History)
            || self.session.pending(Slot::Detail)
        {
            return;
        }
        let list = self.files.as_ref().unwrap();
        let data = &self.work.history_data;
        let select =
            |title: &str| list.select(data.iter().position(|c| c.subject == title).unwrap());
        let selected = || &data[list.table.selectedRow() as usize];
        let parent = || {
            self.work
                .inspector
                .as_ref()
                .unwrap()
                .parent
                .stringValue()
                .to_string()
        };
        let patch = || self.work.patch.as_ref().unwrap();
        match self.ticks {
            940 => self.command(HISTORY),
            941 => {
                assert_eq!(data.len(), 3);
                select("Start offline notes");
            }
            942 => {
                assert_eq!(parent(), "Root commit");
                assert_eq!(patch().added, 4);
                assert!(!self.allowed(PARENT));
                select("Add retry settings");
            }
            943 => {
                assert_eq!(parent(), "Shallow boundary");
                assert!(!self.allowed(PICK) && !self.allowed(REVERT));
                assert!(!self.allowed(PARENT));
                assert!(patch().raw.is_empty() && patch().text().contains("Shallow boundary"));
                assert!(
                    self.work
                        .inspector
                        .as_ref()
                        .unwrap()
                        .body
                        .string()
                        .to_string()
                        .contains("outside this clone")
                );
                self.capture("shallow");
                signal("deepen");
            }
            944 => {
                if data.len() != 4 {
                    return;
                }
                assert_eq!(selected().subject, "Add retry settings");
                assert!(parent().starts_with("Parent "));
                assert!(patch().text().contains("+Retries"));
                assert_eq!(patch().added, 1);
                self.capture("deepened");
                self.work
                    .filter
                    .as_ref()
                    .unwrap()
                    .setStringValue(ns_string!("since:2026-02-30"));
                self.ticks = 960;
                return;
            }
            960 => {
                assert!(
                    self.work.selected_commit.is_none() && data.is_empty() && self.work.finished
                );
                assert!(
                    self.detail
                        .as_ref()
                        .unwrap()
                        .string()
                        .to_string()
                        .contains("YYYY-MM-DD")
                );
                assert!(!self.work.more.as_ref().unwrap().isEnabled());
                self.work
                    .filter
                    .as_ref()
                    .unwrap()
                    .setStringValue(ns_string!(
                        "author:jamie@ \"exponential backoff\" since:2026-01-01"
                    ));
            }
            961 => {
                assert_eq!(data.len(), 1);
                assert_eq!(selected().subject, "Add retry settings");
                assert!(
                    self.work
                        .inspector
                        .as_ref()
                        .unwrap()
                        .body
                        .string()
                        .to_string()
                        .contains("exponential backoff")
                );
                self.capture("message-search");
                self.command(REVEAL);
            }
            962 => {
                assert!(self.work.query.is_empty());
                assert_eq!(selected().subject, "Add retry settings");
                signal("graph");
                self.ticks = 945;
                return;
            }
            945 => {
                if !snapshot
                    .refs
                    .iter()
                    .any(|r| r.name == b"refs/heads/history-248")
                {
                    return;
                }
                assert_eq!(selected().subject, "Add retry settings");
                if !self.work.finished {
                    self.command(MORE);
                }
            }
            946 => {
                assert_eq!(data.len(), 254);
                list.select(228);
            }
            947 => {
                assert_eq!(list.table.selectedRow(), 228);
                std::fs::write(home.join("anchored"), selected().id.full()).unwrap();
                signal("ref");
            }
            948 => {
                if !snapshot
                    .refs
                    .iter()
                    .any(|r| r.name == b"refs/tags/retained")
                {
                    return;
                }
                assert_eq!(
                    selected().id.full(),
                    std::fs::read_to_string(home.join("anchored")).unwrap()
                );
                assert_eq!(list.table.selectedRow(), 228);
                assert!(list.table.visibleRect().origin.y > 0.);
                select("Start offline notes");
                self.ticks = 963;
                return;
            }
            963 => {
                assert_eq!(selected().subject, "Start offline notes");
                signal("remove-notes");
            }
            964 => {
                if snapshot.refs.iter().any(|r| r.name == b"refs/heads/notes") {
                    return;
                }
                assert_eq!(list.table.selectedRow(), -1);
                assert!(
                    self.work.unavailable_commit.is_some()
                        && self.work.patch.is_none()
                        && self.work.selected_commit.is_none()
                );
                assert!(
                    !self.allowed(DETAILS) && !self.allowed(COPY_COMMIT) && !self.allowed(PARENT)
                );
                assert!(
                    self.detail
                        .as_ref()
                        .unwrap()
                        .string()
                        .to_string()
                        .contains("previous selection")
                );
                assert!(!self.work.inspector.as_ref().unwrap().files.isEnabled());
                assert!(!self.status.stringValue().to_string().contains("Locating"));
                self.capture("missing-commit");
                self.ticks = 948;
                let row = self
                    .work
                    .chrome
                    .indices
                    .iter()
                    .position(|i| {
                        i.is_some_and(|n| snapshot.refs[n].name == b"refs/heads/history-248")
                    })
                    .unwrap();
                self.work.refs.as_ref().unwrap().select(row);
                self.selection_changed();
            }
            949 => {
                assert_eq!(selected().subject, "Retry sample 248");
                assert_eq!(selected().parents.len(), 3);
                assert!(!self.allowed(PICK) && !self.allowed(REVERT));
                assert!(self.allowed(PARENT));
                assert_eq!(self.work.parent, 0);
                let inspector = self.work.inspector.as_ref().unwrap();
                let control = inspector.parent_picker().unwrap();
                assert!(control.isEnabled() && inspector.parent.isHidden());
                assert_eq!(control.numberOfItems(), 3);
                assert_eq!(control.indexOfSelectedItem(), 0);
                let info = inspector.body.string().to_string();
                for (i, oid) in selected().parents.iter().enumerate() {
                    let item = control.itemAtIndex(i as isize).unwrap();
                    assert!(item.title().to_string().contains(oid.short()));
                    assert!(item.toolTip().unwrap().to_string().contains(oid.full()));
                    assert!(info.contains(&format!(
                        "Parent {}    ·    Retry sample {}\n{}",
                        i + 1,
                        245 + i,
                        oid.full()
                    )));
                }
                inspector.body.setSelectedRange(NSRange::new(1, 4));
                // Delegate sends the actual pop-up action after releasing
                // the window borrow. Jump directly from parent one to three.
            }
            // A worker wakeup can deliver another pass before the timer
            // dispatches the control's action outside the delegate borrow.
            950 if self.work.parent == 0 => return,
            950..=953 => {
                let i = (self.ticks - 948) % 3;
                let inspector = self.work.inspector.as_ref().unwrap();
                let picker = inspector.parent_picker().unwrap();
                assert_eq!(picker.indexOfSelectedItem(), i as isize);
                assert_eq!(
                    NSTextInputClient::selectedRange(&*inspector.body),
                    NSRange::new(1, 4)
                );
                assert!(
                    picker
                        .toolTip()
                        .unwrap()
                        .to_string()
                        .contains(selected().parents[i].full())
                );
                assert_eq!(self.work.parent, i);
                assert_eq!(
                    patch().comparison,
                    Comparison::Commit {
                        target: selected().id.clone(),
                        parent: Some(selected().parents[i].clone())
                    }
                );
                if i == 1 {
                    self.capture("merge-parent");
                }
                if self.ticks == 953 {
                    let idx = self.work.parent;
                    let filter = self.work.filter.as_ref().unwrap().clone();
                    filter.setStringValue(ns_string!("changed"));
                    picker.selectItemAtIndex(1);
                    self.choose_parent(&picker);
                    assert_eq!(picker.indexOfSelectedItem(), idx as isize);
                    filter.setStringValue(&ns(&self.work.query));
                    let list = self.files.as_ref().unwrap();
                    // Simulate commands delivered before the next polling tick.
                    list.table.selectRowIndexes_byExtendingSelection(
                        &NSIndexSet::indexSetWithIndex(1),
                        true,
                    );
                    assert!(self.allowed(COMPARE) && self.comparison_pair().is_some());
                    assert!(!self.allowed(PICK) && !self.allowed(BRANCH) && !self.allowed(REVERT));
                    picker.selectItemAtIndex(0);
                    self.choose_parent(&picker);
                    assert_eq!(self.work.parent, idx);
                    assert!(!self.session.pending(Slot::Detail));
                    // SAFETY: an empty sender is accepted by the native table.
                    unsafe {
                        self.files.as_ref().unwrap().table.deselectAll(None);
                    }
                    assert!(!self.allowed(COMPARE) && self.commit_target().is_none());
                    self.selection_changed();
                    assert!(self.work.selected_commit.is_none() && self.work.patch.is_none());
                    assert!(!self.work.inspector.as_ref().unwrap().files.isEnabled());
                    assert!(picker.window().is_none());
                    assert!(
                        self.work
                            .inspector
                            .as_ref()
                            .unwrap()
                            .parent_picker()
                            .is_none()
                    );
                    self.choose_parent(&picker);
                    assert!(!self.session.pending(Slot::Detail));
                    self.open_scope(Scope::Named(b"refs/heads/history-wide".to_vec()), snapshot);
                    self.ticks = 954;
                    return;
                }
                self.command(PARENT);
            }
            954 => {
                assert_eq!(selected().subject, "Compare 44 parents");
                assert_eq!(selected().parents.len(), 44);
                let inspector = self.work.inspector.as_ref().unwrap();
                let picker = inspector.parent_picker().unwrap();
                assert_eq!(picker.numberOfItems(), 33);
                assert_eq!(self.work.parent, 0);
                assert!(
                    list.table.rectOfColumn(0).size.width
                        > list.table.visibleRect().size.width + 100.
                );
                self.window.displayIfNeeded();
                inspector.check_heading(&list.table);
                self.capture("history-wide");
                picker.selectItemAtIndex(32);
                self.choose_parent(&picker);
                assert!(picker.window().is_none());
            }
            955 => {
                assert_eq!(self.work.parent, 43);
                assert_eq!(
                    patch().comparison,
                    Comparison::Commit {
                        target: selected().id.clone(),
                        parent: Some(selected().parents[43].clone())
                    }
                );
                let picker = self
                    .work
                    .inspector
                    .as_ref()
                    .unwrap()
                    .parent_picker()
                    .unwrap();
                assert_eq!(picker.numberOfItems(), 13);
                assert_eq!(picker.indexOfSelectedItem(), 11);
                list.table
                    .scrollPoint(NSPoint::new(list.table.bounds().size.width, 0.));
            }
            956 => {
                assert!(list.table.visibleRect().origin.x >= 200.);
                self.window.displayIfNeeded();
                self.work
                    .inspector
                    .as_ref()
                    .unwrap()
                    .check_heading(&list.table);
                self.capture("history-wide-scrolled");
                self.command(PARENT);
            }
            957 => {
                assert_eq!(self.work.parent, 0);
                assert_eq!(
                    patch().comparison,
                    Comparison::Commit {
                        target: selected().id.clone(),
                        parent: Some(selected().parents[0].clone())
                    }
                );
                signal("verify");
                eprintln!(
                    "Verified root, shallow deepening, late-page selection, direct parent choice, keyboard cycling, stale menus and 44-parent scrolling."
                );
                self.stop_probe();
                return;
            }
            _ => unreachable!(),
        }
        self.ticks += 1;
    }
}
