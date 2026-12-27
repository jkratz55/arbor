//! Per-row actions address the rendered projection, never the selection.
//! A cell can be reused, or removed by a filter while a click is tracking.
use super::*;
use arbor_app::Slot;
use arbor_domain::{Change, Operation, Side};

pub(super) const ROW_ACTION: isize = 182;
#[derive(Clone)]
pub struct FileTarget {
    rows: std::rc::Weak<Vec<Option<Change>>>,
    index: usize,
}
impl FileTarget {
    pub fn available(s: &Snapshot, c: &Change) -> bool {
        !s.repo.bare
            && !c.submodule
            && match c.side {
                Side::Conflict => s.resolution_allowed() && !s.features.aliases.contains(&c.path),
                Side::Unstaged | Side::Staged => {
                    s.operation == Operation::Idle && s.features.stage_limit(c, false).is_none()
                }
            }
    }
    pub fn new(rows: &FileRows, index: usize) -> Self {
        Self {
            rows: std::rc::Rc::downgrade(rows),
            index,
        }
    }
}

/// Bind an asynchronous preview to the exact list and selection that
/// initiated it. A row button can intentionally target an unselected path.
pub(super) struct BatchTarget {
    rows: std::rc::Weak<Vec<Option<Change>>>,
    selection: Retained<NSIndexSet>,
    changes: Vec<Change>,
}
impl BatchTarget {
    pub(super) fn matches(
        &self,
        w: &Window,
        s: &Arc<Snapshot>,
        patches: &[Arc<arbor_domain::patch::Patch>],
    ) -> bool {
        !w.work.history && w.panel.is_none() && w.resolver.is_none()
            && w.stale_banner.is_none() && w.loading.is_none()
            && w.snapshot.as_ref().is_some_and(|now| Arc::ptr_eq(s,now))
            && !w.session.pending(Slot::Status) && !w.session.pending(Slot::Write)
            && self.rows.ptr_eq(&std::rc::Rc::downgrade(&w.work.rows))
            && w.files.as_ref().is_some_and(|l| l.table.selectedRowIndexes()==self.selection)
            && w.file_filter_current()
            && self.changes.len()==patches.len()
            && self.changes.iter().zip(patches).all(|(c,p)|matches!(&p.comparison,arbor_domain::patch::Comparison::Change(actual) if c==actual))
    }
}
impl Window {
    pub(super) fn visible_issue(&self, s: &Snapshot, tag: isize) -> Option<&'static str> {
        if !self.file_filter_current() {
            return Some("Wait for the filter to update.");
        }
        let stage = tag == STAGE_VISIBLE;
        let side = if stage { Side::Unstaged } else { Side::Staged };
        let mut count = 0;
        for c in self.work.rows.iter().flatten().filter(|c| c.side == side) {
            count += 1;
            if count > 100 {
                return Some("Narrow the list to at most 100 files.");
            }
            if let Some(reason) = s.features.stage_limit(c, false) {
                return Some(reason);
            }
        }
        if count == 0 {
            return Some(if stage {
                "Show unstaged files in Changes first."
            } else {
                "Show staged files in Changes or Review first."
            });
        }
        None
    }

    pub(super) fn file_filter_current(&self) -> bool {
        self.work
            .filter
            .as_ref()
            .is_none_or(|v| v.stringValue().to_string() == self.work.query)
    }

    pub(super) fn request_batch(&mut self, s: Arc<Snapshot>, changes: Vec<Change>) {
        let Some(list) = &self.files else { return };
        if !self.file_filter_current() || self.work.history || self.session.pending(Slot::Status) {
            self.status
                .setStringValue(ns_string!("Check the current file list and try again."));
            return;
        }
        if !(1..=100).contains(&changes.len()) {
            self.status.setStringValue(ns_string!(
                "Select 1 to 100 files or narrow the list with the filter."
            ));
            return;
        }
        if let Some(reason) = changes
            .iter()
            .find_map(|c| s.features.stage_limit(c, false))
        {
            self.work.file_issue = Some(reason);
            self.status.setStringValue(&ns(reason));
            return;
        }
        self.work.batch = Some(BatchTarget {
            rows: std::rc::Rc::downgrade(&self.work.rows),
            selection: list.table.selectedRowIndexes(),
            changes: changes.clone(),
        });
        self.session.request(Query::Batch(s, changes))
    }

    fn file_button_change(&self, button: &NSButton) -> Option<Change> {
        if !button.isEnabled()
            || button.tag() != ROW_ACTION
            || button.window().as_deref() != Some(&self.window)
            || self.work.review
            || self.work.history
            || self.panel.is_some()
            || self.resolver.is_some()
            || self.palette.is_some()
            || self.loading.is_some()
            || self.stale_banner.is_some()
            || self.session.tracked_preview().is_some()
            || self.composing()
            || [
                Slot::Write,
                Slot::Setup,
                Slot::Library,
                Slot::Status,
                Slot::Inventory,
            ]
            .into_iter()
            .any(|slot| self.session.pending(slot))
            || self.work.filter.as_ref()?.stringValue().to_string() != self.work.query
        {
            return None;
        }
        let table = &self.files.as_ref()?.table;
        let row = usize::try_from(table.rowForView(button)).ok()?;
        let cell = table
            .viewAtColumn_row_makeIfNecessary(0, row as isize, false)?
            .downcast::<rows::RowView>()
            .ok()?;
        if !cell.subviews().containsObject(button) {
            return None;
        }
        let binding = cell.ivars().file_target.borrow();
        let target = binding.as_ref()?;
        if row != target.index || !std::rc::Rc::ptr_eq(&target.rows.upgrade()?, &self.work.rows) {
            return None;
        }
        let c = self.work.rows.get(row)?.as_ref()?;
        let s = self.snapshot.as_ref()?;
        FileTarget::available(s, c).then(|| c.clone())
    }

    pub(super) fn activate_file_button(&mut self, button: &NSButton) {
        let Some(c) = self.file_button_change(button) else {
            self.status.setStringValue(ns_string!(
                "File action unavailable. Check the current list and retry."
            ));
            return;
        };
        let s = self.snapshot.clone().expect("checked file action");
        self.save_message();
        #[cfg(debug_assertions)]
        if self.row_fixture() {
            assert!(matches!(self.ticks, 980 | 983));
            self.ticks += 1;
        }
        if c.side == Side::Conflict {
            // The resolver belongs to the clicked row. Select it before
            // queuing the read, even if the previous row had the same side.
            let Some(files) = &self.files else { return };
            let Ok(index) = usize::try_from(files.table.rowForView(button)) else {
                return;
            };
            files.select(index);
            self.selection_changed();
            if self.conflict_selected(&c) {
                self.resolve_selected();
            }
        } else {
            self.request_batch(s, vec![c])
        }
    }

    pub(super) fn row_fixture(&self) -> bool {
        cfg!(debug_assertions)
            && self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|v| v == "--row-probe")
    }

    #[cfg(debug_assertions)]
    pub(super) fn probe_button(&self) -> Option<Retained<NSButton>> {
        if !self.row_fixture() || !matches!(self.ticks, 980 | 983) {
            return None;
        }
        let (side, path) = if self.ticks == 980 {
            (Side::Unstaged, "src/http/retry.rs")
        } else {
            (Side::Staged, "tests/retry_test.rs")
        };
        let idx = self
            .work
            .rows
            .iter()
            .position(|v| {
                v.as_ref()
                    .is_some_and(|c| c.side == side && c.path.bytes() == path.as_bytes())
            })
            .unwrap();
        assert_ne!(self.files.as_ref()?.table.selectedRow(), idx as isize);
        Some(self.probe_file_control(idx, path))
    }

    #[cfg(debug_assertions)]
    pub(super) fn probe_file_control(&self, idx: usize, path: &str) -> Retained<NSButton> {
        let table = &self.files.as_ref().unwrap().table;
        let view = table
            .viewAtColumn_row_makeIfNecessary(0, idx as isize, true)
            .unwrap();
        let button = view
            .subviews()
            .iter()
            .find_map(|v| {
                v.downcast::<NSButton>()
                    .ok()
                    .filter(|b| b.tag() == ROW_ACTION)
            })
            .expect("missing row button");
        assert!(
            NSAccessibility::accessibilityLabel(&*button)
                .unwrap()
                .to_string()
                .ends_with(path)
        );
        button
    }

    #[cfg(debug_assertions)]
    pub(super) fn row_probe(&mut self) {
        assert!(
            self.probe_start.elapsed().as_secs() < 30,
            "Row action timed out in stage {}",
            self.ticks
        );
        self.selection_changed();
        if self.snapshot.is_none()
            || [
                Slot::Status,
                Slot::Draft,
                Slot::Write,
                Slot::Detail,
                Slot::Inventory,
            ]
            .iter()
            .any(|slot| self.session.pending(*slot))
        {
            return;
        }
        match self.ticks {
            978 => {
                self.ticks = 980;
                self.window.displayIfNeeded();
                let stale = self.probe_button().unwrap();
                let c = self.file_button_change(&stale).unwrap();
                assert_eq!(c.side, Side::Unstaged);
                let filter = self.work.filter.clone().unwrap();
                filter.setStringValue(ns_string!("README"));
                assert!(self.file_button_change(&stale).is_none());
                self.selection_changed();
                assert!(self.file_button_change(&stale).is_none());
                assert!(!self.session.pending(Slot::Inventory));
                filter.setStringValue(ns_string!(""));
                self.selection_changed();
                self.ticks = 975;
            }
            975 => {
                let list = self.files.as_ref().unwrap();
                list.select(1);
                list.table
                    .selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(2), true);
                self.command(FILE);
                assert!(self.session.pending(Slot::Inventory));
                self.files.as_ref().unwrap().select(1);
                self.ticks = 976;
            }
            976 => {
                assert!(self.work.batch.is_none() && !self.session.pending(Slot::Write));
                let field = self.work.filter.clone().unwrap();
                field.setStringValue(ns_string!("README"));
                self.selection_changed();
                self.command(STAGE_VISIBLE);
                assert!(self.session.pending(Slot::Inventory));
                field.setStringValue(ns_string!(""));
                self.selection_changed();
                self.ticks = 977;
            }
            977 => {
                assert!(self.work.batch.is_none() && !self.session.pending(Slot::Write));
                eprintln!(
                    "Rejected delayed previews after narrowing selection and widening a filter that still included the requested file."
                );
                self.ticks = 979;
            }
            979 | 982 => {
                self.window.displayIfNeeded();
                self.files.as_ref().unwrap().select(1);
                if self.ticks == 979 {
                    self.capture("row-actions");
                }
                self.ticks += 1;
            }
            980 | 983 => {}
            985 => {
                let s = self.snapshot.as_ref().unwrap();
                assert_eq!(
                    s.status
                        .changes
                        .iter()
                        .filter(|c| c.side == Side::Staged)
                        .count(),
                    1
                );
                assert!(
                    s.status
                        .changes
                        .iter()
                        .any(|c| c.side == Side::Staged && c.path.bytes() == b"src/http/retry.rs")
                );
                self.capture("row-updated");
                eprintln!(
                    "Verified exact row, detached and filtered sender refusal, mixed stage and independent unstage."
                );
                self.command(ACTIVITY);
                self.ticks = 986;
            }
            986 if self.session.pending(Slot::Activity) => {}
            986 => {
                let p = self.panel.as_ref().unwrap();
                let panel::Mode::Journal(log, false) = &p.mode else {
                    panic!()
                };
                let i = log
                    .entries
                    .iter()
                    .position(|e| {
                        e.phase == "Interrupted" && e.title == "Update selected index entries"
                    })
                    .unwrap();
                p.list.select(i);
                self.ticks = 987;
            }
            987 => {
                self.panel_tick();
                let p = self.panel.as_ref().unwrap();
                assert!(
                    p.detail
                        .string()
                        .to_string()
                        .contains("1 staged    ·    3 unstaged"),
                    "{}",
                    p.detail.string()
                );
                assert!(
                    p.footer
                        .stringValue()
                        .to_string()
                        .contains("has not retried")
                );
                assert!(p.controls[4].isEnabled() && p.controls[4].tag() == CHANGES);
                self.capture("index-interrupted");
                self.command(CHANGES);
                assert!(self.panel.is_none() && !self.work.history);
                self.ticks = 988;
            }
            988 => {
                assert!(self.files.is_some() && !self.session.pending(Slot::Write));
                self.stop_probe();
            }
            stage => panic!("Incomplete row action at {stage}"),
        }
    }
}
