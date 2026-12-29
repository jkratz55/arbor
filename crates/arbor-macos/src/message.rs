//! Message editors for operations which require a second, explicit review.
//! The sheet never holds a delegate borrow while the user edits.
use super::*;
use arbor_app::{
    Slot,
    message::{Record, Request, Target},
    operations::{Action, Integration, Plan, RemoteEvidence},
};
use arbor_domain::{Oid, patch::Patch};
use std::{
    rc::Rc,
    time::{Duration, Instant},
};

enum Purpose {
    Amend {
        original: String,
        patch: Arc<Patch>,
        /// What is known about the remotes, if there are any.
        evidence: Option<RemoteEvidence>,
    },
    Merge {
        incoming: Oid,
    },
    Continue,
}

pub(super) struct Edit {
    snapshot: Arc<Snapshot>,
    purpose: Purpose,
    record: Option<Record>,
    sheet: Option<Sheet>,
    dirty: Option<Instant>,
    failure: Option<String>,
    value: String,
}

struct Sheet {
    alert: Retained<NSAlert>,
    text: Retained<NSTextView>,
    status: Retained<NSTextField>,
    result: Rc<Cell<Option<isize>>>,
}

/// A paragraph to add below others. Empty if there is nowhere the commits
/// could have gone.
pub(super) fn remote_notice(evidence: Option<&RemoteEvidence>) -> String {
    evidence.map_or_else(String::new, |v| {
        format!("\n\n{}", v.notice(std::time::SystemTime::now()))
    })
}

impl Edit {
    fn show(&mut self, window: &NSWindow) {
        let rec = self.record.as_ref().unwrap();
        let panel = NSAlert::new(mt());
        let branch = arbor_domain::display_bytes(&rec.target.branch);
        let (title, info) = match &self.purpose {
            Purpose::Amend {
                original, evidence, ..
            } => (
                format!("Amend {} on {branch}", rec.target.tip.short()),
                format!(
                    "Current message · {}\nAll staged changes will be included. The original author will be preserved.{}",
                    original.lines().next().unwrap_or(""),
                    remote_notice(evidence.as_ref())
                ),
            ),
            Purpose::Merge { incoming } => (
                format!("Merge into {branch}"),
                format!(
                    "Current tip {}    ·    Incoming {}\nReview the forecast before creating a two-parent commit.",
                    rec.target.tip.short(),
                    incoming.short()
                ),
            ),
            Purpose::Continue => unreachable!(),
        };
        panel.setMessageText(&ns(&title));
        panel.setInformativeText(&ns(&info));
        let area = view(rect(0., 0., 590., 212.));
        let text = editor(
            &area,
            rect(0., 32., 590., 180.),
            FIXED,
            true,
            "Commit message",
        );
        text.setString(&ns(&self.value));
        let status = label(&area, "", rect(0., 4., 590., 20.), WIDE, 12., false);
        status.setTextColor(Some(&secondary_color()));
        panel.setAccessoryView(Some(&area));
        let close = panel.addButtonWithTitle(ns_string!("Close"));
        let review = panel.addButtonWithTitle(ns_string!("Review…"));
        review.setKeyEquivalent(ns_string!("\r"));
        review.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
        panel
            .addButtonWithTitle(ns_string!("Delete Draft…"))
            .setEnabled(rec.enabled);
        let result = Rc::new(Cell::new(None));
        let done = result.clone();
        let handler = block2::RcBlock::new(move |reply: isize| done.set(Some(reply)));
        panel.layout();
        close.setKeyEquivalent(ns_string!("\u{1b}"));
        close.setKeyEquivalentModifierMask(NSEventModifierFlags::empty());
        panel.window().setInitialFirstResponder(Some(&text));
        panel.beginSheetModalForWindow_completionHandler(window, Some(&handler));
        panel.window().makeFirstResponder(Some(&text));
        self.sheet = Some(Sheet {
            alert: panel,
            text,
            status,
            result,
        });
        self.update(false);
    }

    fn update(&self, pending: bool) {
        let Some(sheet) = &self.sheet else { return };
        let record = self.record.as_ref().unwrap();
        let marked = NSTextInputClient::hasMarkedText(&*sheet.text);
        let valid = !self.value.contains('\0')
            && self
                .value
                .lines()
                .next()
                .is_some_and(|v| !v.trim().is_empty());
        let note = if self.failure.is_some() {
            "Save failed. Copy the message before closing or retrying."
        } else if !record.enabled {
            "Draft storage is off. Closing this editor loses your edits."
        } else if pending {
            "Saving draft…"
        } else if self.dirty.is_some() {
            "Edited · Saves automatically"
        } else if !record.message.is_empty() {
            "Saved locally · Close keeps this draft"
        } else {
            "Enter a summary on the first line and an optional description below."
        };
        if sheet.status.stringValue().to_string() != note {
            sheet.status.setStringValue(&ns(note));
        }
        let review = sheet.alert.buttons().objectAtIndex(1);
        if review.isEnabled() != (valid && !marked) {
            review.setEnabled(valid && !marked);
        }
        let delete = sheet.alert.buttons().objectAtIndex(2);
        if delete.isEnabled() != record.enabled {
            delete.setEnabled(record.enabled);
        }
    }
}

impl Window {
    pub(super) fn edit_amend(
        &mut self,
        s: Arc<Snapshot>,
        original: String,
        patch: Arc<Patch>,
        evidence: Option<RemoteEvidence>,
    ) {
        if !self.allowed(AMEND) || self.snapshot.as_ref() != Some(&s) {
            return;
        }
        if patch.limitation.is_some() {
            ask(
                "Cannot preview all changes",
                "Review this change externally first.",
                &["OK"],
            );
            return;
        }
        if !patch.raw.is_empty() {
            inspect_patch(&patch)
        }
        self.open_message(
            s,
            Purpose::Amend {
                original,
                patch,
                evidence,
            },
            None,
        );
    }

    pub(super) fn edit_merge(&mut self, s: Arc<Snapshot>, incoming: Oid) {
        if self.allowed(MERGE) {
            self.open_message(
                s,
                Purpose::Merge {
                    incoming: incoming.clone(),
                },
                Some(incoming),
            );
        }
    }

    pub(super) fn resume_merge(&mut self, s: Arc<Snapshot>) {
        let Some(parent) = s.merge_parent.clone() else {
            ask(
                "Incoming parent unavailable",
                "Review the merge and finish it in Git.",
                &["OK"],
            );
            return;
        };
        self.open_message(s, Purpose::Continue, Some(parent));
    }

    fn open_message(&mut self, snapshot: Arc<Snapshot>, purpose: Purpose, incoming: Option<Oid>) {
        if self.work.message.is_some()
            || self.session.pending(Slot::Library)
            || self.preferences.is_some()
            || self.session.pending(Slot::Write)
        {
            return;
        }
        let Some(target) = Target::new(&snapshot, incoming) else {
            // Drafts belong to a branch. Git keeps this message by itself.
            if matches!(purpose, Purpose::Continue) {
                self.confirm_continue(&snapshot, None);
            } else {
                ask(
                    "Switch to a branch first",
                    "This action creates a commit on a local branch. Create or switch to one, then try again.",
                    &["OK"],
                );
            }
            return;
        };
        self.work.merge_record = None;
        self.work.leave = None;
        self.session.request(Query::ReviewDraft(
            snapshot.repo.clone(),
            Request::Load(target),
        ));
        self.work.message = Some(Edit {
            snapshot,
            purpose,
            record: None,
            sheet: None,
            dirty: None,
            failure: None,
            value: String::new(),
        });
    }

    fn confirm_continue(&mut self, snapshot: &Snapshot, record: Option<Record>) {
        let detached = matches!(snapshot.status.head, Some(arbor_domain::Head::Detached(_)));
        if let Some(text) = &snapshot.prepared_message
            && confirm_text(
                "Complete merge",
                if detached {
                    "Git will commit the staged result with this message, subject to hooks. HEAD is detached, so create a branch afterward to keep the merge."
                } else {
                    "Git will commit the staged result with this message, subject to hooks."
                },
                &arbor_app::message::prepared_text(text),
                "Continue",
            )
        {
            self.submit_reviewed(Action::Integrate(Integration::Continue), record);
        }
    }

    pub(super) fn got_message(&mut self, record: Record) {
        let Some(mut edit) = self.work.message.take() else {
            return;
        };
        if edit.record.is_none() {
            if self.snapshot.as_ref() != Some(&edit.snapshot) || self.stale_banner.is_some() {
                self.status
                    .setStringValue(ns_string!("Repository changed. Open the message again."));
                return;
            }
            if matches!(edit.purpose, Purpose::Continue) {
                self.confirm_continue(&edit.snapshot, Some(record));
                return;
            }
            edit.value = if !record.message.is_empty() {
                record.message.clone()
            } else if let Some((_, text)) = self
                .work
                .unsent
                .take()
                .filter(|(target, _)| *target == record.target)
            {
                text
            } else if let Purpose::Amend { original, .. } = &edit.purpose {
                original.trim_end().to_owned()
            } else {
                String::new()
            };
            edit.record = Some(record);
            edit.show(&self.window);
        } else {
            edit.record = Some(record);
        }
        self.work.message = Some(edit);
    }

    pub(super) fn message_failed(&mut self, reason: String) {
        let Some(edit) = self.work.message.as_mut() else {
            return;
        };
        if edit.sheet.is_none() {
            self.work.message = None;
            ask("Couldn’t load the saved message", &reason, &["OK"]);
            return;
        }
        edit.failure = Some(reason);
        edit.dirty = None;
    }

    pub(super) fn poll_message(&mut self) {
        let Some(edit) = self.work.message.as_mut() else {
            return;
        };
        let Some(sheet) = edit.sheet.as_ref() else {
            return;
        };
        let result = sheet.result.get();
        if result.is_none() && NSTextInputClient::hasMarkedText(&*sheet.text) {
            edit.update(self.session.pending(Slot::ReviewDraft));
            return;
        }
        let text = sheet.text.string().to_string();
        if text != edit.value {
            edit.value = text;
            edit.dirty = Some(Instant::now());
            edit.failure = None;
        }
        let pending = self.session.pending(Slot::ReviewDraft);
        edit.update(pending);
        if pending {
            return;
        }
        let record = edit.record.as_ref().unwrap();
        if result == Some(1002) {
            let confirm = NSAlert::new(mt());
            confirm.setMessageText(ns_string!("Delete this draft?"));
            confirm.setInformativeText(ns_string!("Only this message for the selected commits will be removed. Your files and the ordinary commit draft will stay unchanged."));
            confirm.addButtonWithTitle(ns_string!("Cancel"));
            confirm.addButtonWithTitle(ns_string!("Delete Draft"));
            setup::cancel_default(&confirm);
            #[cfg(debug_assertions)]
            if self.probe && fixture() {
                assert_eq!(self.ticks, 1237);
                recovery::probe_confirm(&confirm, "Delete Draft");
            }
            if confirm.runModal() != 1001 {
                edit.show(&self.window);
                return;
            }
            edit.value.clear();
            sheet.text.setString(ns_string!(""));
            sheet.result.set(Some(1000));
            edit.failure = None;
            edit.dirty = Some(Instant::now());
        }
        if let Some(error) = &edit.failure {
            if result.is_none() {
                return;
            }
            let panel = resolve::confirmation(
                "Couldn’t save the draft",
                &format!(
                    "{error}\n\nCopy the message below or return to the editor. No Git command was submitted."
                ),
                &edit.value,
                "Retry Save",
            );
            panel.addButtonWithTitle(ns_string!("Discard Unsaved Edits…"));
            setup::cancel_default(&panel);
            #[cfg(debug_assertions)]
            if self.probe && fixture() {
                assert_eq!(self.ticks, 1222);
                assert!(!self.session.pending(Slot::Write));
                recovery::probe_press(&panel, 0, "Cancel");
            }
            let answer = panel.runModal();
            if answer == 1002
                && ask(
                    "Discard unsaved message edits?",
                    "An earlier version may remain on disk.",
                    &["Cancel", "Discard Edits"],
                ) == 1
            {
                self.work.message = None;
                return;
            }
            if answer != 1001 {
                edit.show(&self.window);
                return;
            }
            edit.failure = None;
            edit.dirty = Some(Instant::now());
            // Retrying the save cannot carry a prior destructive confirmation.
            sheet.result.set(Some(1000));
        }
        let review = sheet.result.get() == Some(1001);
        if record.enabled
            && (edit.dirty.is_some() || review && record.message != edit.value)
            && (result.is_some()
                || edit
                    .dirty
                    .is_some_and(|t| t.elapsed() >= Duration::from_millis(300)))
        {
            let mut row = record.clone();
            row.message = edit.value.clone();
            edit.dirty = None;
            self.session.request(Query::ReviewDraft(
                edit.snapshot.repo.clone(),
                Request::Save(row),
            ));
            return;
        }
        if result.is_none() {
            return;
        }
        let edit = self.work.message.take().unwrap();
        if !review
            || edit
                .value
                .lines()
                .next()
                .is_none_or(|s| s.trim().is_empty())
        {
            return;
        }
        // The review can still be refused or canceled. Without drafts nothing
        // else would hold this text.
        if let Some(record) = edit.record.as_ref().filter(|record| !record.enabled) {
            self.work.unsent = Some((record.target.clone(), edit.value.clone()));
        }
        if self.snapshot.as_ref() != Some(&edit.snapshot)
            || self.stale_banner.is_some()
            || self.session.pending(Slot::Write)
        {
            self.status.setStringValue(ns_string!(
                "Repository changed. Open the message again to review current changes."
            ));
            return;
        }
        match edit.purpose {
            Purpose::Amend {
                patch, evidence, ..
            } => {
                let notice = remote_notice(evidence.as_ref());
                let id = edit.record.as_ref().unwrap().target.tip.full();
                let alert = resolve::confirmation(
                    "Replace this local commit?",
                    &format!(
                        "Outgoing commit {id}\nAll staged changes will be included. History will change. A recovery ref is visible to Git and mirror pushes.{notice}"
                    ),
                    &edit.value,
                    "Amend",
                );
                setup::cancel_default(&alert);
                #[cfg(debug_assertions)]
                if self.probe && fixture() {
                    let info = alert.informativeText().to_string();
                    assert!(info.contains("Remote information may be old."));
                    assert!(matches!(self.ticks, 1224 | 1226));
                    if self.ticks == 1224 {
                        self.check_open_panel(&alert, "amend-review", 0, "Cancel")
                    } else {
                        recovery::probe_confirm(&alert, "Amend")
                    }
                }
                if alert.runModal() == 1001 && self.allowed(AMEND) {
                    self.submit_reviewed(
                        Action::Amend {
                            message: edit.value,
                            reviewed: patch,
                        },
                        edit.record,
                    );
                }
            }
            Purpose::Merge { incoming } => {
                self.work.merge_record = edit.record;
                self.session.request(Query::MergeReview(
                    self.snapshot.clone().unwrap(),
                    incoming,
                    edit.value,
                ));
            }
            Purpose::Continue => unreachable!(),
        }
    }

    pub(super) fn submit_reviewed(&mut self, action: Action, record: Option<Record>) {
        if let Some(s) = self.snapshot.clone()
            && !self.session.pending(Slot::Write)
        {
            let mut plan = Plan::new(s, action);
            self.status
                .setStringValue(&ns(&format!("{}…", plan.action.title())));
            plan.reviewed_message = record.filter(|v| v.matches(&plan)).map(Box::new);
            self.session.request(Query::Write(plan));
        }
    }
}

#[cfg(debug_assertions)]
pub(super) fn fixture() -> bool {
    std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--message-probe")
}
#[cfg(debug_assertions)]
mod probe;
