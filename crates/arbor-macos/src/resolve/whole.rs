use super::*;
use arbor_domain::conflict::{WholeChoice, WholeConflict};

use crate::file_preview::Pane;
fn review(
    path: &str,
    description: &str,
    verb: &str,
    old: Pane<'_>,
    new: Pane<'_>,
) -> Retained<NSAlert> {
    let panel = NSAlert::new(mt());
    panel.setMessageText(&ns(&format!("{verb}   ·   {path}")));
    let protection = match (old.bytes, new.bytes) {
        (None, None) => "Arbor will stage the deletion. There is no working file to back up.",
        (None, Some(_)) => {
            "The restored file will be private to you. Arbor will stop if another file appears."
        }
        _ => "Check for manual edits. Arbor keeps a private plaintext backup of the working file.",
    };
    panel.setInformativeText(&ns(&format!(
        "{description}\n{protection} Git will remain paused."
    )));
    let area = view(rect(0., 0., 740., 312.));
    fill(&area, &NSColor::windowBackgroundColor());
    old.draw(&area, rect(10., 10., 354., 298.));
    new.draw(&area, rect(376., 10., 354., 298.));
    panel.setAccessoryView(Some(&area));
    panel.addButtonWithTitle(ns_string!("Cancel"));
    panel.addButtonWithTitle(&ns(verb));
    panel
}

pub(super) fn confirm(path: &str, old: &[u8], new: &[u8]) -> bool {
    let verb = if old == new {
        "Mark Resolved"
    } else {
        "Save and Stage"
    };
    review(
        path,
        "Review the entire resolved file.",
        verb,
        Pane {
            title: "Working file when opened",
            bytes: Some(old),
            detail: format!("{} bytes", old.len()),
            absent: "",
        },
        Pane {
            title: "Result to stage",
            bytes: Some(new),
            detail: format!("{} bytes", new.len()),
            absent: "",
        },
    )
    .runModal()
        == 1001
}

impl Window {
    fn choose_file(
        &self,
        s: &Snapshot,
        file: &WholeConflict,
        reason: &str,
    ) -> Option<(WholeChoice, String)> {
        let (a, b) = labels(s.operation);
        let path = file.change.path.display();
        let mut options = vec![match file.working() {
            None => (WholeChoice::KeepDeletion, "Keep deletion".into()),
            Some(v) => (
                WholeChoice::WorkingFile,
                format!(
                    "Keep working file   ·   {} bytes   ·   {:04o} on disk",
                    v.bytes.len(),
                    v.mode & 0o777
                ),
            ),
        }];
        let panel = NSAlert::new(mt());
        panel.setMessageText(&ns(&format!("Resolve {path}")));
        let help = if file.external_only {
            "Resolve externally, refresh Arbor and review the result on disk."
        } else {
            "Separate regions cannot be edited here. One complete version replaces the other, including its edits elsewhere in the file. To combine them, cancel and use View → Open Conflict in Merge App."
        };
        panel.setInformativeText(&ns(&format!("{reason} {help}")));
        let area = view(rect(0., 0., 780., 332.));
        fill(&area, &NSColor::windowBackgroundColor());
        let arbor_domain::Modes::Conflict(modes) = file.change.modes else {
            return None;
        };
        for (i, title) in ["Base", a, b].into_iter().enumerate() {
            let stage = file.stages[i].as_ref();
            let detail = stage.map_or_else(
                || {
                    if i == 0 {
                        "No common file".into()
                    } else {
                        "Deleted".into()
                    }
                },
                |(id, bytes)| {
                    format!(
                        "{}  ·  {:06o}  ·  {} bytes",
                        id.short(),
                        modes[i],
                        bytes.len()
                    )
                },
            );
            Pane {
                title,
                detail: detail.clone(),
                bytes: stage.map(|(_, b)| b.as_slice()),
                absent: if i == 0 {
                    "No base version"
                } else {
                    "File deleted on this side"
                },
            }
            .draw(&area, rect(10. + 257. * i as f64, 56., 246., 272.));
            if i != 0 && !file.external_only {
                options.push((
                    if i == 1 {
                        WholeChoice::Left
                    } else {
                        WholeChoice::Right
                    },
                    format!("{title}   ·   {detail}"),
                ));
            }
        }
        label(
            &area,
            "Resolution",
            rect(12., 15., 90., 22.),
            FIXED,
            13.,
            true,
        );
        let frame = rect(100., 11., 670., 31.);
        let field =
            NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mt()), frame, false);
        field.setAccessibilityLabel(Some(ns_string!("Resolution")));
        for (_, name) in &options {
            field.addItemWithTitle(&ns(name))
        }
        area.addSubview(&field);
        panel.setAccessoryView(Some(&area));
        panel.addButtonWithTitle(ns_string!("Cancel"));
        panel.addButtonWithTitle(ns_string!("Review…"));
        #[cfg(debug_assertions)]
        if self.whole_fixture() {
            assert!(file.working().is_none());
            assert_eq!(options.len(), 3);
            if self.ticks == 925 {
                field.selectItemAtIndex(1);
                panel.layout();
                self.capture_view("whole-versions", &area);
            } else {
                assert!(matches!(self.ticks, 921 | 923));
            }
            recovery::probe_confirm(&panel, "Review…");
        }
        if panel.runModal() != 1001 {
            return None;
        }
        options
            .into_iter()
            .nth(field.indexOfSelectedItem() as usize)
    }

    pub fn resolve_file(&mut self, s: Arc<Snapshot>, file: Arc<WholeConflict>, reason: &str) {
        if self.snapshot.as_ref() != Some(&s)
            || !self.conflict_selected(&file.change)
            || self.session.pending(Slot::Write)
        {
            return;
        }
        let path = file.change.path.display();
        let Some((choice, description)) = self.choose_file(&s, &file, reason) else {
            return;
        };
        let candidate = file.version(choice);
        if let Some(v) = candidate
            && !v.bytes.contains(&0)
            && !markers_ok(v.bytes, file.marker_size)
        {
            return;
        }
        let old = file.working();
        let verb = match (old, candidate) {
            (None, None) => "Stage Deletion",
            (Some(_), None) => "Delete and Stage",
            (None, Some(_)) => "Restore and Stage",
            _ if old == candidate => "Mark Resolved",
            _ => "Save and Stage",
        };
        let panel = review(
            &path,
            &description,
            verb,
            Pane::disk("Working file when opened", old, "No file on disk"),
            Pane::disk("Result to stage", candidate, "Remove from the index"),
        );
        #[cfg(debug_assertions)]
        if self.whole_fixture() {
            let (name, button, title) = match self.ticks {
                921 => ("whole-deletion", 0, "Cancel"),
                923 => ("whole-deletion", 1, "Stage Deletion"),
                925 => ("whole-restore", 1, "Restore and Stage"),
                _ => unreachable!(),
            };
            panel.layout();
            self.capture_view(name, &panel.accessoryView().unwrap());
            recovery::probe_press(&panel, button, title);
            self.ticks += 1;
        }
        if panel.runModal() == 1001 {
            self.session.request(Query::Write(Plan::new(
                s,
                Action::ResolveFile(file, choice),
            )))
        }
    }
}

#[cfg(debug_assertions)]
impl Window {
    pub(crate) fn whole_fixture(&self) -> bool {
        self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|s| s == "--whole-probe")
    }
    pub(crate) fn whole_probe(&mut self) {
        assert!(
            self.probe_start.elapsed().as_secs() < 30,
            "Whole-file probe stalled at {}",
            self.ticks
        );
        self.selection_changed();
        if !matches!(self.ticks, 920 | 922 | 924 | 926)
            || [
                Slot::Status,
                Slot::Write,
                Slot::Draft,
                Slot::Detail,
                Slot::Inventory,
            ]
            .iter()
            .any(|s| self.session.pending(*s))
        {
            return;
        }
        let Some(s) = &self.snapshot else { return };
        assert_eq!(s.operation, arbor_domain::Operation::Merge);
        let count = s
            .status
            .changes
            .iter()
            .filter(|c| c.side == Side::Conflict)
            .count();
        if self.ticks == 926 {
            assert_eq!(count, 0);
            self.ticks += 1;
            self.stop_probe();
            return;
        }
        let name = if self.ticks == 924 {
            "run.sh"
        } else {
            "obsolete.md"
        };
        assert_eq!(count, if self.ticks == 924 { 1 } else { 2 });
        let i = self
            .work
            .rows
            .iter()
            .position(|row| {
                row.as_ref()
                    .is_some_and(|c| c.side == Side::Conflict && c.path.bytes() == name.as_bytes())
            })
            .unwrap();
        if self.ticks == 920 {
            let other = self
                .work
                .rows
                .iter()
                .position(|r| r.as_ref().is_some_and(|v| v.path.bytes() == b"run.sh"))
                .unwrap();
            self.files.as_ref().unwrap().select(other);
            self.selection_changed();
            assert_eq!(self.work.current.as_ref().unwrap().path.bytes(), b"run.sh");
            self.window.displayIfNeeded();
            let button = self.probe_file_control(i, name);
            self.ticks += 1;
            self.activate_file_button(&button);
            assert!(self.session.pending(Slot::Inventory));
            let clicked = self.work.current.as_ref().unwrap();
            assert_eq!(clicked.path.bytes(), name.as_bytes());
            assert!(self.conflict_selected(clicked));
            self.files.as_ref().unwrap().select(other);
            assert!(!self.conflict_selected(clicked));
            self.files.as_ref().unwrap().select(i);
            eprintln!(
                "Unselected Resolve targets the clicked file. A different native selection invalidates its preview."
            );
            return;
        }
        self.files.as_ref().unwrap().select(i);
        self.selection_changed();
        if self.session.pending(Slot::Detail) {
            return;
        }
        assert_eq!(
            self.work.current.as_ref().unwrap().path.bytes(),
            name.as_bytes()
        );
        self.ticks += 1;
        self.resolve_selected();
    }
}
