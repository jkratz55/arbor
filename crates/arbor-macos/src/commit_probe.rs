//! Real native control actions, with an independent Git writer in the fixture.
use super::*;
use arbor_app::Slot;
use arbor_domain::{Head, Side};

impl Window {
    pub fn commit_fixture(&self) -> bool {
        self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|a| a == "--commit-probe")
    }
    pub fn commit_probe_button(&self) -> Option<Retained<NSButton>> {
        if !self.commit_fixture() {
            return None;
        }
        match self.ticks {
            831 if !self.session.pending(Slot::Write) && self.work.committed.is_none() => {
                self.work.compose.commit.clone()
            }
            834 if !self.work.history => self
                .window
                .contentView()?
                .viewWithTag(SHOW_COMMITTED)?
                .downcast()
                .ok(),
            _ => None,
        }
    }
    pub fn commit_probe(&mut self) {
        assert!(
            self.probe_start.elapsed().as_secs() < 35,
            "Commit probe stalled at {}",
            self.ticks
        );
        self.selection_changed();
        if self.ticks < 830 {
            return;
        }
        if self.ticks == 831 && self.session.pending(Slot::Write) {
            assert!(!self.allowed(COMMIT));
            self.command(COMMIT);
            return;
        }
        if [
            Slot::Status,
            Slot::Inventory,
            Slot::Draft,
            Slot::Detail,
            Slot::Write,
            Slot::History,
            Slot::CommitInfo,
        ]
        .iter()
        .any(|slot| self.session.pending(*slot))
        {
            return;
        }
        let Some(s) = self.snapshot.as_ref() else {
            return;
        };
        let dir = &s.repo.git_dir.canonical;
        match self.ticks {
            830 => {
                let d = &self.work.compose;
                assert!(!self.allowed(COMMIT) && !self.allowed(SHOW_COMMITTED));
                let field = d.subject.as_ref().unwrap();
                field.setStringValue(ns_string!("Cap retry delays"));
                assert!(self.window.makeFirstResponder(Some(field)));
                assert!(self.allowed(COMMIT) && self.commit_key_context());
                self.sample_message(false);
                assert!(self.work.compose.commit.as_ref().unwrap().isEnabled());
                self.capture("composer-ready");
                let list = &self.files.as_ref().unwrap().table;
                assert!(self.window.makeFirstResponder(Some(list)));
                assert!(!self.commit_key_context());
                self.work
                    .filter
                    .as_ref()
                    .unwrap()
                    .setStringValue(ns_string!("README"));
                self.selection_changed();
                self.save_message();
                let b = self.work.compose.commit.as_ref().unwrap();
                assert!(b.isEnabled() && b.title().to_string().contains("fix/retry-cap"));
                assert_eq!(self.work.rows.iter().flatten().count(), 1);
                assert!(!self.work.review);
            }
            831 if self.work.committed.is_none() => return,
            831 => {
                let id = self.work.committed.as_ref().unwrap();
                assert!(!self.work.review && !self.work.history && self.allowed(SHOW_COMMITTED));
                assert_eq!(s.status.head.as_ref().and_then(Head::oid), Some(id));
                assert!(!self.allowed(COMMIT) && self.work.compose.message.is_empty());
                assert!(s.status.changes.iter().all(|c| c.side == Side::Unstaged));
                assert!(std::ptr::eq(
                    &*self.window.firstResponder().unwrap(),
                    &*self.files.as_ref().unwrap().table as &NSResponder
                ));
                assert!(self.status.stringValue().to_string().contains(id.short()));
                assert_eq!(
                    self.speech.sample.1,
                    format!(
                        "Commit complete. {}. Show in History is available.",
                        id.short()
                    )
                );
                self.capture("commit-success");
                std::fs::write(dir.join("advance"), "").unwrap();
            }
            832 => {
                if !dir.join("advanced").exists() {
                    return;
                }
                self.command(REFRESH);
            }
            833 => {
                assert_ne!(
                    s.status.head.as_ref().and_then(Head::oid),
                    self.work.committed.as_ref()
                );
                assert!(self.allowed(SHOW_COMMITTED));
            }
            834 if !self.work.history => return,
            834 => {
                assert!(self.work.history);
                assert_eq!(self.work.selected_commit, self.work.committed);
                assert!(
                    self.work
                        .title
                        .as_ref()
                        .unwrap()
                        .stringValue()
                        .to_string()
                        .contains("Cap retry delays")
                );
                self.capture("committed-history");
                self.command(BACK);
            }
            835 => {
                assert!(!self.work.history && !self.work.review);
                assert_eq!(self.work.query, "README");
                eprintln!(
                    "Direct Commit and Show in History buttons, filtered list, focus, exact ID after peer commit, Back passed."
                );
                let row = self
                    .work
                    .chrome
                    .indices
                    .iter()
                    .position(|index| index.is_some_and(|i| s.refs[i].name == b"refs/heads/main"))
                    .unwrap();
                self.work.refs.as_ref().unwrap().select(row);
                self.selection_changed();
            }
            836 => {
                assert_eq!(self.work.scope, Scope::Named(b"refs/heads/main".to_vec()));
                assert_eq!(self.work.history_data.len(), 1);
                assert!(self.work.last_ref > 0);
                std::fs::write(dir.join("move-main"), "").unwrap();
            }
            837 => {
                if !dir.join("moved-main").exists() {
                    return;
                }
                self.command(REFRESH);
            }
            838 => {
                assert_eq!(self.work.history_data.len(), 3);
                assert_eq!(self.work.history_data[0].subject, "Peer work");
                assert_eq!(
                    self.history_target().unwrap().subject,
                    "Initial retry policy"
                );
                self.capture("branch-history");
                std::fs::write(dir.join("rename-main"), "").unwrap();
            }
            839 => {
                if !dir.join("renamed-main").exists() {
                    return;
                }
                self.command(REFRESH);
            }
            840 => {
                assert_eq!(self.work.scope, Scope::Named(b"refs/heads/main".to_vec()));
                assert!(self.work.history_data.is_empty() && self.history_target().is_none());
                assert!(!self.allowed(COPY_COMMIT) && !self.allowed(PICK));
                assert_eq!(
                    self.work.title.as_ref().unwrap().stringValue().to_string(),
                    "Reference unavailable"
                );
                self.capture("missing-branch");
                self.open_scope(Scope::Current, s.clone());
            }
            841 => {
                assert_eq!(self.history_target().unwrap().subject, "Peer work");
                self.command(BACK);
            }
            842 => {
                assert_eq!(self.work.scope, Scope::Named(b"refs/heads/main".to_vec()));
                assert!(self.work.tips.is_empty() && self.history_target().is_none());
                self.command(FORWARD);
            }
            843 => {
                assert_eq!(self.work.scope, Scope::Current);
                assert_eq!(self.history_target().unwrap().subject, "Peer work");
                eprintln!(
                    "Verified named scope after branch advancement and rename, missing-ref action gating, Current HEAD, Back and Forward."
                );
                self.stop_probe();
                return;
            }
            _ => unreachable!(),
        }
        self.ticks += 1;
    }
}
