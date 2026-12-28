use super::*;
use arbor_app::Slot;

pub(super) enum Leave {
    Close,
    Library,
    Opening(Box<Answer>),
}

impl actions::Compose {
    pub(super) fn moved(&self) -> Option<(&str, &str)> {
        let (old, current) = (self.base.as_deref()?, self.head.as_deref()?);
        (!self.message.is_empty() && old != current).then_some((old, current))
    }
}

impl Window {
    pub(super) fn review_draft(&self) -> bool {
        let d = &self.work.compose;
        let Some((before, current)) = d.moved() else {
            return true;
        };
        let branch = arbor_domain::display_bytes(&d.branch);
        let panel = resolve::confirmation(
            "Use an earlier draft?",
            &format!(
                "The tip of {branch} changed after this draft was started. Review the message and all staged changes before committing.\n\nDraft started at {before}\nCurrent tip {current}"
            ),
            &d.message,
            "Commit All Staged",
        );
        setup::cancel_default(&panel);
        #[cfg(debug_assertions)]
        if self.probe && fixture() {
            self.check_open_panel(&panel, "draft-moved", 0, "Cancel");
        }
        panel.runModal() == 1001
    }

    pub(super) fn dispatch_draft(&mut self) {
        if !self.session.pending(Slot::Draft)
            && let Some(repo) = &self.checkout
            && let Some(next) = self.work.drafts.begin()
        {
            self.session.request(Query::Draft(repo.clone(), next));
        }
    }

    pub(super) fn request_library(&mut self) {
        self.save_message();
        // This may resume here once a draft is saved. Ask only then.
        if !self.wait_for_draft(Some(Leave::Library)) && self.leaves_plan() {
            self.library();
            self.session.request(Query::Probe);
        }
    }

    pub(super) fn wait_for_draft(&mut self, intent: Option<Leave>) -> bool {
        if self.composing() {
            self.status
                .setStringValue(ns_string!("Finish entering text before leaving."));
            return true;
        }
        if self.work.drafts.failed().is_some() {
            self.draft_problem();
            self.dispatch_draft();
            return true;
        }
        if self.work.drafts.unsaved() || self.session.pending(Slot::Write) {
            let message = if intent.is_none() {
                "Saving commit draft… Quit again after it finishes."
            } else if self.session.pending(Slot::Write) {
                "Waiting for Git…"
            } else {
                "Saving commit draft…"
            };
            self.status.setStringValue(&ns(message));
            self.work.leave = intent;
            return true;
        }
        false
    }

    /// Ask AppKit to close outside the delegate's mutable borrow.
    pub(super) fn resume_leave(&mut self) -> bool {
        if self.work.leave.is_none()
            || self.work.drafts.unsaved()
            || self.session.pending(Slot::Write)
        {
            return false;
        }
        if self.composing() {
            self.work.leave = None;
            return false;
        }
        match self.work.leave.take() {
            Some(Leave::Opening(answer)) => self.handle(*answer),
            Some(Leave::Library) => self.command(LIBRARY),
            Some(Leave::Close) => return true,
            None => {}
        }
        false
    }

    /// Ask once. Later attempts in the background only leave a note, unless
    /// the user is waiting to leave.
    pub(super) fn draft_failed(&mut self) {
        if self.work.drafts.quiet() && self.work.leave.is_none() {
            self.status.setStringValue(ns_string!(
                "Draft still unsaved. Arbor will try again as you type."
            ));
        } else {
            self.draft_problem();
        }
    }

    pub(super) fn draft_problem(&mut self) {
        self.work.leave = None;
        let Some(save) = self.work.drafts.failed() else {
            return;
        };
        let branch = match save.branch.strip_prefix(b"\0") {
            Some(oid) => format!("detached commit {}", arbor_domain::display_bytes(oid)),
            None => arbor_domain::display_bytes(&save.branch),
        };
        let panel = NSAlert::new(mt());
        let info = if save.message.is_empty() {
            "The previous draft may still be on disk. Retry to clear it."
        } else {
            "The message stays in this window. Copy it below or retry the save. An earlier version may still be on disk."
        };
        panel.setMessageText(ns_string!("Couldn’t save commit draft"));
        panel.setInformativeText(&ns(&format!("For {branch}\n\n{info}")));
        if !save.message.is_empty() {
            let area = view(rect(0., 0., 410., 118.));
            let preview = editor(&area, area.bounds(), FIXED, false, "Unsaved commit message");
            preview.setString(&ns(&save.message));
            panel.setAccessoryView(Some(&area));
        }
        for label in ["Keep Editing", "Retry Save", "Discard Unsaved Changes…"] {
            panel.addButtonWithTitle(&ns(label));
        }
        setup::cancel_default(&panel);
        #[cfg(debug_assertions)]
        if self.probe && fixture() {
            if self.ticks == 1201 {
                self.capture_alert("draft-unsaved", &panel);
                recovery::probe_press(&panel, 0, "Keep Editing");
            } else {
                assert_eq!(self.ticks, 1202);
                recovery::probe_press(&panel, 1, "Retry Save");
            }
        }
        match panel.runModal() {
            1001 => {
                self.work.drafts.retry();
                self.status
                    .setStringValue(ns_string!("Retrying draft save…"));
            }
            1002 if ask(
                "Discard unsaved draft changes?",
                &format!(
                    "Only the unsaved commit message change for {branch} will be lost. Files and staging will stay unchanged."
                ),
                &["Cancel", "Discard Draft Changes"],
            ) == 1 =>
            {
                if let Some(item) = self.work.drafts.discard_failed()
                    && self.work.compose.branch == item.branch
                    && self.work.compose.revision == item.revision
                {
                    let d = &mut self.work.compose;
                    d.message.clear();
                    d.base = None;
                    d.revision = 0;
                    d.restore();
                    self.work.drafts.load(item.branch);
                }
                self.status
                    .setStringValue(ns_string!("Discarded unsaved draft changes."));
            }
            _ => self.status.setStringValue(ns_string!(
                "Draft unsaved. Arbor will try again as you type."
            )),
        }
    }
}

#[cfg(debug_assertions)]
pub(super) fn fixture() -> bool {
    std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--draft-probe")
}

#[cfg(debug_assertions)]
impl Window {
    pub(super) fn draft_probe(&mut self) {
        self.selection_changed();
        if self.snapshot.is_none()
            || [
                Slot::Status,
                Slot::Draft,
                Slot::Write,
                Slot::Detail,
                Slot::Inventory,
            ]
            .into_iter()
            .any(|s| self.session.pending(s))
        {
            return;
        }
        let repo = self.checkout.as_ref().unwrap();
        let home = repo.root.canonical.parent().unwrap().to_owned();
        let d = &self.work.compose;
        match self.ticks {
            1200 => {
                assert_eq!(d.branch, b"fix/retry-cap");
                let subject = d.subject.clone().unwrap();
                let body = d.body.clone().unwrap();
                assert!(self.window.makeFirstResponder(Some(&subject)));
                let editor = subject.currentEditor().unwrap();
                assert!(
                    editor
                        .downcast_ref::<composer::SummaryEditor>()
                        .unwrap()
                        .paste_multiline("Cap retry delay\n\nKeep the limit configurable 🔖")
                );
                self.show_changes(self.snapshot.clone().unwrap());
                assert!(
                    subject.stringValue().is_empty()
                        && editor.string().is_empty()
                        && body.string().is_empty()
                );
                let fresh = &self.work.compose;
                assert_eq!(
                    fresh.subject.as_ref().unwrap().stringValue().to_string(),
                    "Cap retry delay"
                );
                assert_eq!(
                    fresh.body.as_ref().unwrap().string().to_string(),
                    "Keep the limit configurable 🔖"
                );
                eprintln!(
                    "Retired subject, field editor and body cleared. Replacement restored the Unicode draft."
                );
                self.command(LIBRARY);
                assert!(self.work.leave.is_some() && self.session.pending(Slot::Draft));
            }
            1201 => {
                assert!(self.work.leave.is_none());
                assert_eq!(
                    self.work.drafts.failed().unwrap().message,
                    "Cap retry delay\n\nKeep the limit configurable 🔖"
                );
                assert_eq!(
                    d.body.as_ref().unwrap().string().to_string(),
                    "Keep the limit configurable 🔖"
                );
                std::fs::write(home.join("repair"), []).unwrap();
            }
            1202 => {
                if !home.join("repaired").exists() {
                    return;
                }
                assert!(!self.can_close(true));
                assert!(self.work.leave.is_none() && self.session.pending(Slot::Draft));
            }
            1203 => {
                assert!(!self.work.drafts.unsaved());
                self.command(COMMIT);
                assert!(self.session.pending(Slot::Write));
                assert!(!self.can_close(true));
                assert!(self.work.leave.is_none());
            }
            1204 => {
                assert!(self.work.committed.is_some() && d.message.is_empty());
                d.subject
                    .as_ref()
                    .unwrap()
                    .setStringValue(ns_string!("Before close"));
                assert!(!self.can_close(true));
                assert!(matches!(self.work.leave, Some(Leave::Close)));
                self.work
                    .compose
                    .subject
                    .as_ref()
                    .unwrap()
                    .setStringValue(ns_string!("After close"));
                self.save_message();
                assert!(self.work.leave.is_none());
                std::fs::write(home.join("switch"), []).unwrap();
            }
            1205 | 1207 => {
                if !home
                    .join(if self.ticks == 1205 {
                        "second"
                    } else {
                        "first"
                    })
                    .exists()
                {
                    return;
                }
                self.refresh();
            }
            1206 => {
                assert_eq!(d.branch, b"docs/save");
                assert!(d.message.is_empty());
                d.subject
                    .as_ref()
                    .unwrap()
                    .setStringValue(ns_string!("Second branch"));
                d.body
                    .as_ref()
                    .unwrap()
                    .setString(ns_string!("Separate description"));
                std::fs::write(home.join("back"), []).unwrap();
            }
            1208 => {
                assert_eq!(d.branch, b"fix/retry-cap");
                assert!(d.moved().is_some());
                assert!(self.allowed(COMMIT));
                self.command(COMMIT);
                assert!(!self.session.pending(Slot::Write));
                let d = &self.work.compose;
                assert_eq!(d.message, "After close\n\n");
                assert_eq!(
                    d.subject.as_ref().unwrap().stringValue().to_string(),
                    "After close"
                );
                d.subject
                    .as_ref()
                    .unwrap()
                    .setStringValue(ns_string!("Final 🔖"));
                d.body
                    .as_ref()
                    .unwrap()
                    .setString(ns_string!("Draft on close"));
                assert!(!self.can_close(true));
                assert!(matches!(self.work.leave, Some(Leave::Close)));
            }
            _ => return,
        }
        self.ticks += 1;
    }
}
