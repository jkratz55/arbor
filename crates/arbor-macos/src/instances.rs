//! AppKit side of the linked-process fixture. Enabled only by the example.
use super::*;
use arbor_app::{
    Slot,
    operations::{Action, Plan},
};
use arbor_domain::patch::Comparison;

thread_local! {
    static PEER:Cell<Option<bool>>=const{Cell::new(None)};
}
pub(super) fn enabled() -> bool {
    PEER.get().is_some()
}
pub fn instance_probe(peer: bool) {
    assert_eq!(PEER.replace(Some(peer)), None);
}
impl Window {
    pub(super) fn expected_contention(&mut self, slot: Slot, error: &anyhow::Error) -> bool {
        if !self.probe || PEER.get() != Some(true) || self.ticks != 951 || slot != Slot::Write {
            return false;
        }
        assert!(error.is::<arbor_app::operations::RepositoryBusy>());
        // A burst of app activations should schedule one refresh, even while
        // the process owning the common-directory writer is still in Git.
        for _ in 0..32 {
            self.session.activated();
        }
        assert!(self.session.changed());
        assert!(!self.session.changed());
        self.refresh();
        assert!(self.session.pending(Slot::Status));
        self.ticks = 950;
        true
    }
    pub(super) fn instance_tick(&mut self) -> bool {
        let Some(peer) = PEER.get() else { return false };
        assert!(
            self.probe && self.probe_start.elapsed().as_secs() < 30,
            "Timeout at {}",
            self.ticks
        );
        if self.ticks == 955 {
            return true;
        }
        if self.ticks == 952 {
            self.check_for_changes();
        }
        if self.snapshot.is_none()
            || [
                Slot::Status,
                Slot::Audit,
                Slot::Activity,
                Slot::Detail,
                Slot::Draft,
                Slot::Write,
            ]
            .iter()
            .any(|s| self.session.pending(*s))
        {
            return true;
        }
        let s = self.snapshot.clone().unwrap();
        let branch = |name: &str| {
            Query::Write(Plan::new(
                s.clone(),
                Action::Branch {
                    name: name.into(),
                    start: None,
                    switch: false,
                },
            ))
        };
        let tip = |name: &[u8]| s.refs.iter().find(|r| r.name == name).map(|r| &r.tip);
        let local = s.status.head.as_ref().unwrap().oid().unwrap();
        match (peer, self.ticks) {
            (false, 946) => {
                self.work
                    .compose
                    .subject
                    .as_ref()
                    .unwrap()
                    .setStringValue(ns_string!("Cap the retry delay"));
                self.save_message();
                self.command(REVIEW);
                self.ticks = 947;
            }
            (false, 947) => {
                assert_eq!(
                    self.work.patch.as_ref().unwrap().comparison,
                    Comparison::Staged
                );
                self.command(COMMIT);
                assert!(self.session.pending(Slot::Write));
                self.ticks = 948;
            }
            (false, 948) => {
                assert!(!self.work.review);
                assert_ne!(tip(b"refs/heads/main"), Some(local));
                assert!(
                    s.status
                        .changes
                        .iter()
                        .all(|c| c.side != arbor_domain::Side::Staged)
                );
                std::fs::write("finished", b"").unwrap();
                self.ticks = 955;
                self.stop_probe();
            }
            (true, 946) => {
                assert!(!self.session.watch_failed());
                assert!(s.status.changes.is_empty());
                assert_eq!(tip(b"refs/heads/fix/retry-cap"), Some(local));
                assert!(
                    self.work
                        .audit
                        .iter()
                        .any(|w| w.contains("Activity → All Worktrees"))
                );
                self.session.request(Query::Activity(s.clone(), true));
                self.ticks = 949;
            }
            (true, 949) => {
                let p = self.panel.as_ref().unwrap();
                let Mode::Journal(log, false) = &p.mode else {
                    panic!("Expected Activity")
                };
                assert_eq!(log.entries.len(), 1);
                assert!(log.entries[0].unfinished && log.entries[0].sibling);
                assert_eq!(log.entries[0].phase, "Running");
                assert!(p.footer.stringValue().to_string().contains("⌘R"));
                assert!(
                    p.detail
                        .string()
                        .to_string()
                        .contains("Waiting for an outcome")
                );
                assert!(p.controls[2..].iter().all(|button| !button.isEnabled()));
                self.capture("activity-running");
                self.end_panel();
                self.session.request(branch("blocked"));
                self.ticks = 951;
            }
            (true, 950) => {
                assert_eq!(tip(b"refs/heads/fix/retry-cap"), Some(local));
                assert_eq!(tip(b"refs/heads/blocked"), None);
                self.session.request(Query::Activity(s.clone(), true));
                self.ticks = 954;
            }
            (true, 954) => {
                assert!(self.panel.as_ref().is_some_and(|p| !p.stale));
                std::fs::write("refused", b"").unwrap();
                self.ticks = 952;
            }
            (true, 951) => panic!("Competing write succeeded"),
            (true, 952) => {
                if !self.panel.as_ref().unwrap().stale || !std::path::Path::new("finished").exists()
                {
                    return true;
                }
                self.command(REFRESH);
                assert!(self.session.pending(Slot::Status));
                let p = self.panel.as_ref().unwrap();
                assert!(p.controls.iter().all(|b| !b.isEnabled()));
                self.ticks = 956;
            }
            (true, 956) => {
                let p = self.panel.as_ref().expect("Refresh left Activity");
                let Mode::Journal(log, false) = &p.mode else {
                    panic!("Lost journal")
                };
                assert!(log.siblings && !p.stale);
                assert_eq!(p.selected, 0);
                assert_eq!(log.entries.len(), 1);
                let entry = &log.entries[0];
                assert!(entry.sibling && !entry.unfinished);
                assert_eq!(entry.phase, "Applied");
                let other = tip(b"refs/heads/fix/retry-cap").unwrap();
                assert_ne!(other, local);
                assert_eq!(entry.after.as_ref(), Some(other));
                assert_eq!(tip(b"refs/heads/blocked"), None);
                self.capture("activity-finished");
                self.end_panel();
                self.session.request(branch("accepted"));
                self.ticks = 953;
            }
            (true, 953) => {
                assert_eq!(tip(b"refs/heads/accepted"), Some(local));
                self.ticks = 955;
                self.stop_probe();
            }
            _ => panic!("Unexpected lifecycle state {}", self.ticks),
        }
        true
    }
}
