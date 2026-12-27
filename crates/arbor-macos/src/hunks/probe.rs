//! Native SHA-256 fixture for per-hunk controls and the projected line map.
use super::*;

// Measure the insertion point via the native text input client, independently
// of the layout manager used by the production scroll restoration.
fn line_y(view: &NSTextView, offset: usize) -> f64 {
    // SAFETY: a valid character in the installed document and no optional range.
    let r = unsafe {
        NSTextInputClient::firstRectForCharacterRange_actualRange(
            view,
            NSRange::new(offset, 1),
            std::ptr::null_mut(),
        )
    };
    let at = view
        .window()
        .unwrap()
        .convertPointFromScreen(NSPoint::new(r.origin.x, r.origin.y + r.size.height));
    view.convertPoint_fromView(at, None).y
}

impl Window {
    pub(crate) fn check_hit_targets(&self) {
        self.window.displayIfNeeded();
        let content = self.window.contentView().unwrap();
        let mode = self.work.comparison_mode.as_ref().unwrap();
        let pane = &self.work.compose.layout.as_ref().unwrap().pane;
        let who = pane.viewWithTag(SETTINGS).unwrap();
        let label = who.accessibilityLabel().unwrap().to_string();
        assert!(label.contains("Commit signing") && label.contains("Committer"));
        for target in [&**mode as &NSView, &*who] {
            let size = target.bounds().size;
            let point =
                target.convertPoint_toView(NSPoint::new(size.width / 2., size.height / 2.), None);
            let hit = content.hitTest(point).unwrap();
            assert!(
                hit.isDescendantOf(target),
                "Missed composer or mode at {point:?}"
            );
        }
        let row = &self.work.headers.visible[&0];
        for button in [&row.disclosure, row.apply.as_ref().unwrap()] {
            let size = button.bounds().size;
            let point =
                button.convertPoint_toView(NSPoint::new(size.width / 2., size.height / 2.), None);
            let hit = content.hitTest(point).expect("Control center is visible");
            assert!(
                hit.isDescendantOf(button),
                "Missed header button at {point:?}"
            );
            assert!(button.isEnabled());
        }
        assert!(self.work.compose.buttons[1].isEnabled());
    }
    pub(crate) fn hunk_button(&self) -> Option<Retained<NSButton>> {
        if !self.hunk_fixture() {
            return None;
        }
        let rows = &self.work.headers.visible;
        match self.ticks {
            990 => Some(rows.get(&0)?.disclosure.clone()),
            994 | 997 => rows.get(&1)?.apply.clone(),
            _ => None,
        }
    }
    pub(crate) fn check_hunk_preview(&mut self, plan: Plan, text: &str) {
        assert!(matches!(self.ticks, 995 | 998));
        let Action::Stage { patch, selection } = &plan.action else {
            panic!()
        };
        assert_eq!(selection.len(), 2);
        assert!(selection.iter().all(|i| patch.hunks[1].lines.contains(i)));
        assert!(text.contains("🔌") && !text.contains("🛜"));
        assert!(text.contains("retry_with_backoff()"));
        assert_eq!(text.contains("log_response()"), self.ticks == 995);
        let view = self.detail.as_ref().unwrap();
        let before = NSTextInputClient::selectedRange(&**view);
        view.setSelectedRange(NSRange::new(0, 0));
        assert!(!self.current_excerpt(&plan));
        view.setSelectedRange(before);
        let filter = self.work.filter.as_ref().unwrap();
        filter.setStringValue(ns_string!("another path"));
        assert!(!self.current_excerpt(&plan));
        filter.setStringValue(ns_string!(""));
        assert!(self.current_excerpt(&plan));
        self.ticks += 1;
        self.session.request(Query::Write(plan));
    }
    pub(crate) fn hunk_probe(&mut self) {
        assert!(
            self.probe_start.elapsed().as_secs() < 25,
            "Hunk test timeout at {}",
            self.ticks
        );
        self.selection_changed();
        if self.snapshot.is_none()
            || [
                Slot::Write,
                Slot::Status,
                Slot::Draft,
                Slot::Detail,
                Slot::Inventory,
            ]
            .into_iter()
            .any(|s| self.session.pending(s))
        {
            return;
        }
        let Some(p) = self.work.patch.clone() else {
            return;
        };
        let view = self.detail.clone().unwrap();
        let state = &self.work.headers.visible;
        match self.ticks {
            989 => {
                assert_eq!(p.hunks.len(), 2);
                assert_eq!(state.len(), 2);
                self.check_hit_targets();
                self.check_copy();
                let stale = state[&1].apply.clone().unwrap();
                assert!(stale.isEnabled());
                self.window.makeFirstResponder(Some(&view));
                view.setSelectedRange(NSRange::new(self.work.document.hunks[1], 0));
                self.command(FOLD_HUNK);
                assert!(self.work.folds.contains(1));
                assert!(!self.allowed(HUNK));
                assert!(stale.window().is_none());
                self.click_hunk(&stale);
                assert!(!self.session.pending(Slot::Inventory));
                self.command(FOLD_HUNK);
                assert!(!self.work.folds.contains(1));
                self.capture("hunk-actions");
                self.ticks = 990;
            }
            990 | 994 | 997 => assert!(self.hunk_button().is_some_and(|b| b.isEnabled())),
            991 => {
                self.check_folded_copy();
                assert!(self.work.folds.contains(0));
                assert_eq!(self.work.document.changed.len(), 2);
                assert!(!view.string().to_string().contains("🛜"));
                assert!(!state[&0].apply.as_ref().unwrap().isEnabled());
                assert!(state[&1].apply.as_ref().unwrap().isEnabled());
                self.capture("hunk-folded");
                self.ticks = 992;
                self.command(TOGGLE_SPLIT);
            }
            992 => {
                self.check_folded_copy();
                assert!(self.work.folds.contains(0));
                assert!(state[&0].apply.is_none());
                let other = self.work.other.as_ref().unwrap();
                assert!(!other.string().to_string().contains("🛜"));
                assert!(other.string().to_string().contains("retry_with_backoff"));
                assert!(!self.allowed(HUNK));
                self.window.makeFirstResponder(Some(other));
                other.setSelectedRange(NSRange::new(0, 0));
                self.command(NEXT_SECTION);
                assert_eq!(self.focused_hunk(), Some(1));
                assert!(self.diff_side().unwrap().1);
                self.command(PREVIOUS_SECTION);
                assert_eq!(self.focused_hunk(), Some(0));
                self.command(FOLD_HUNK);
                assert!(!self.work.folds.contains(0) && self.diff_side().unwrap().1);
                self.command(FOLD_HUNK);
                assert!(self.work.folds.contains(0) && self.diff_side().unwrap().1);
                self.capture("hunk-split");
                self.ticks = 993;
                self.command(TOGGLE_SPLIT);
            }
            993 => {
                assert!(self.work.folds.contains(0));
                assert_eq!(self.focused_hunk(), Some(0));
                self.ticks = 994;
            }
            996 => {
                assert!(self.work.folds.closed.is_empty());
                let i = self
                    .work
                    .rows
                    .iter()
                    .position(|v| v.as_ref().is_some_and(|c| c.side == Side::Staged))
                    .unwrap();
                self.files.as_ref().unwrap().select(i);
                self.selection_changed();
                self.ticks = 997;
            }
            999 => {
                let i = self
                    .work
                    .rows
                    .iter()
                    .position(|v| {
                        v.as_ref()
                            .is_some_and(|c| c.path.bytes() == b"src/scroll.rs")
                    })
                    .unwrap();
                self.files.as_ref().unwrap().select(i);
                self.selection_changed();
                self.ticks = 1000;
            }
            1000 => {
                assert_eq!(p.hunks.len(), 300);
                self.check_distant_ranges(&view);
                // A drag crossing a fold must omit its hidden replacement,
                // even though the original Git records remain contiguous.
                view.setSelectedRange(NSRange::new(self.work.document.hunks[1], 0));
                self.command(FOLD_HUNK);
                assert!(self.work.folds.contains(1));
                view.setSelectedRange(NSRange::new(0, self.work.document.hunks[3]));
                let visible = self.selected_records(LINES);
                let expected = p
                    .changed_lines()
                    .into_iter()
                    .filter(|n| p.hunks[0].lines.contains(n) || p.hunks[2].lines.contains(n))
                    .collect::<Vec<_>>();
                assert_eq!(expected.len(), 4);
                assert_eq!(visible, expected);
                gutter::toggle(&view);
                assert_eq!(self.selected_records(LINES), expected);
                assert!(!self.allowed(FOLD_HUNK));
                self.command(gutter::CLEAR_MARKS);
                view.setSelectedRange(NSRange::new(self.work.document.hunks[1], 0));
                self.command(FOLD_HUNK);
                assert!(!self.work.folds.contains(1));
                let old = self.work.headers.visible[&0].disclosure.clone();
                let last = NSRange::new(self.work.document.hunks[299], 0);
                view.setSelectedRange(last);
                view.scrollRangeToVisible(last);
                self.window.displayIfNeeded();
                self.layout_hunks();
                assert!(old.window().is_none());
                assert!(self.work.headers.visible.len() < 20);
                let last = &self.work.headers.visible[&299];
                assert!(last.apply.as_ref().unwrap().isEnabled());
                assert!(
                    NSAccessibility::accessibilityLabel(&*last.disclosure)
                        .unwrap()
                        .to_string()
                        .contains("300 of 300")
                );
                self.command(FOLD_HUNK);
                assert!(self.work.folds.contains(299));
                assert_eq!(self.work.document.changed.len(), 598);
                self.command(FOLD_HUNK);
                assert_eq!(self.work.document.changed.len(), 600);
                assert_eq!(self.focused_hunk(), Some(299));
                self.ticks = 1001;
                self.command(WHITESPACE);
            }
            1001 => {
                assert!(!self.allowed(HUNK) && !self.allowed(LINES));
                assert!(state.values().any(|row| row.disclosure.isEnabled()));
                assert!(
                    state
                        .values()
                        .all(|row| !row.apply.as_ref().unwrap().isEnabled())
                );
                // Place a middle addition well inside a scrolled viewport.
                let n = view.string().rangeOfString(ns_string!("log_step_1505();"));
                assert!(n.length > 0);
                self.window.makeFirstResponder(Some(&view));
                view.setSelectedRange(NSRange::new(n.location, 0));
                view.scrollRangeToVisible(n);
                let y = line_y(&view, n.location);
                view.scrollPoint(NSPoint::new(0., y - 127.));
                assert!((y - view.visibleRect().origin.y - 127.).abs() < 1.);
                self.ticks = 1002;
                self.command(TOGGLE_SPLIT);
            }
            1002 | 1003 | 1005 => {
                self.window.displayIfNeeded();
                let (current, right) = self.diff_side().unwrap();
                assert_eq!(right, self.ticks != 1003);
                let n = current
                    .string()
                    .rangeOfString(ns_string!("log_step_1505();"));
                let at = NSTextInputClient::selectedRange(current).location;
                assert!(
                    n.length > 0
                        && current.string().lineRangeForRange(n).location
                            == current
                                .string()
                                .lineRangeForRange(NSRange::new(at, 0))
                                .location
                );
                let dy = line_y(current, at) - current.visibleRect().origin.y;
                assert!(
                    (dy - 127.).abs() < 1.1,
                    "Active line moved from 127 pt to {dy}"
                );
                if right {
                    assert!(
                        (view.visibleRect().origin.y - current.visibleRect().origin.y).abs() < 1.
                    );
                    self.capture("split-anchor");
                    if self.ticks == 1002 {
                        self.ticks = 1004;
                        self.command(REVIEW);
                    } else {
                        self.ticks = 1003;
                        self.command(TOGGLE_SPLIT);
                    }
                } else {
                    self.capture("unified-anchor");
                    eprintln!(
                        "Scrolled addition stayed at 127 pt in the right pane and after returning to unified."
                    );
                    self.ticks = 1006;
                    self.command(REVIEW);
                }
            }
            1004 | 1006 => {
                assert!(self.work.review);
                self.command(BACK);
                if self.ticks == 1006 {
                    assert!(self.session.pending(Slot::Detail));
                    self.command(FIND);
                }
                self.ticks += 1;
            }
            1007 => {
                assert!(self.work.filter.as_ref().unwrap().currentEditor().is_some());
                eprintln!(
                    "Restored the active Split pane and kept filter focus across a later patch reply."
                );
                self.stop_probe();
            }
            _ => panic!("Unexpected hunk test step {}", self.ticks),
        }
    }
}
