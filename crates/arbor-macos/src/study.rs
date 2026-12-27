//! Native setup checks for the moderator console, never enabled by the app.
use super::*;
use arbor_app::Slot;

thread_local! {
    static TASK: Cell<Option<u8>> = const { Cell::new(None) };
}
pub(super) fn checking_lines() -> bool {
    TASK.get() == Some(1)
}
pub fn study_probe(task: u8) {
    assert!((1..=5).contains(&task));
    assert_eq!(TASK.replace(Some(task)), None);
}
impl Window {
    fn finish_study_probe(&mut self) {
        self.ticks = 1309;
        self.stop_probe();
    }
    pub(super) fn study_excerpt(&mut self, text: &str) -> bool {
        if TASK.get() != Some(1) || !self.probe || self.ticks != 1302 {
            return false;
        }
        assert!(
            matches!(
                text,
                "delay = min(base * factor, cap)\nlog = false\n"
                    | "timeout = min(base * scale, maximum)\ntrace = false\n"
            ),
            "{text:?}"
        );
        self.finish_study_probe();
        true
    }
    pub(super) fn study_tick(&mut self) -> bool {
        let Some(task) = TASK.get() else { return false };
        assert!(
            self.probe && self.probe_start.elapsed().as_secs() < 20,
            "Study task {task} timed out at {}",
            self.ticks
        );
        if self.ticks == 1309
            || self.snapshot.is_none()
            || [
                Slot::Status,
                Slot::Audit,
                Slot::Activity,
                Slot::Detail,
                Slot::Draft,
                Slot::Inventory,
                Slot::Write,
            ]
            .iter()
            .any(|s| self.session.pending(*s))
        {
            return true;
        }
        if self.panel.is_some() {
            self.panel_tick();
        } else if self.resolver.is_none() {
            self.selection_changed();
        }
        if self.session.pending(Slot::Detail) || self.session.pending(Slot::Inventory) {
            return true;
        }
        let s = self.snapshot.as_ref().unwrap();
        match (task, self.ticks) {
            (1, 1302) => return true,
            (1, 1301) => {
                let view = self.detail.clone().unwrap();
                let rows = &self.work.document.changed;
                assert_eq!(rows.len(), 4);
                assert!(self.window.makeFirstResponder(Some(&view)));
                for i in [0, 2] {
                    view.setSelectedRange(NSRange::new(rows[i].start, 0));
                    gutter::toggle(&view);
                }
                self.selection_changed();
                assert!(self.allowed(LINES));
                self.capture("study");
                self.ticks = 1302;
                self.command(LINES);
                return true;
            }
            (1, _) => {
                let row = self
                    .work
                    .rows
                    .iter()
                    .position(|c| {
                        c.as_ref()
                            .is_some_and(|c| c.path.bytes().starts_with(b"src/http/"))
                    })
                    .unwrap();
                self.files.as_ref().unwrap().select(row);
                self.selection_changed();
                self.ticks = 1301;
                return true;
            }
            (2, _) => {
                assert!(
                    self.work
                        .compose
                        .subject
                        .as_ref()
                        .unwrap()
                        .stringValue()
                        .to_string()
                        .starts_with("Document the ")
                );
                assert!(
                    s.status
                        .upstream
                        .as_deref()
                        .is_some_and(|v| v.starts_with(b"origin/review/"))
                );
                assert!(s.status.changes.is_empty());
            }
            (3, 1301) => {
                assert!(self.resolver.is_some());
            }
            (3, _) => {
                assert_eq!(s.operation, arbor_domain::Operation::Rebase);
                assert!(self.allowed(ABORT));
                assert!(
                    self.allowed(RESOLVE),
                    "current {:?}, patch {}",
                    self.work.current,
                    self.work.patch.is_some()
                );
                self.ticks = 1301;
                self.command(RESOLVE);
                return true;
            }
            (4, _) => {
                assert!(self.allowed(AMEND));
                assert_eq!(s.status.divergence, Some((1, 0)));
                assert!(
                    s.status
                        .changes
                        .iter()
                        .any(|c| c.side == arbor_domain::Side::Staged)
                );
            }
            (5, 1301) => {
                let panel::Mode::Worktrees(trees) = &self.panel.as_ref().unwrap().mode else {
                    panic!("Missing worktrees")
                };
                assert_eq!(trees.len(), 2);
                assert!(trees.iter().any(|t| t.path.ends_with("linked")));
                self.finish_study_probe();
                return true;
            }
            (5, _) => {
                self.capture("study");
                self.ticks = 1301;
                self.command(TREES);
                return true;
            }
            _ => unreachable!(),
        }
        self.capture("study");
        self.finish_study_probe();
        true
    }
}
