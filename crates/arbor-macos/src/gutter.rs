//! Mark disjoint diff records without editing the displayed text or its UTF-16 offsets.
use super::*;
use arbor_domain::{
    Side,
    patch::{Comparison, Patch},
};
use std::{collections::BTreeSet, ops::Range};
use widgets::CodeView;

#[cfg(debug_assertions)]
mod copy_probe;

pub const CLEAR_MARKS: isize = 181;

#[derive(Default)]
pub(super) struct Gutter {
    pub anchor: Cell<Option<usize>>,
    pub(super) unified: Cell<bool>,
    map: RefCell<Option<arbor_domain::code_copy::CodeMap>>,
    #[cfg(debug_assertions)]
    test_board: RefCell<Option<Retained<NSPasteboard>>>,
    rows: RefCell<Vec<(Range<usize>, usize)>>,
    // None uses the native text selection. Some(empty) records an explicit
    // deselection, so Space twice never stages the caret's line by accident.
    notice: Cell<Option<MarkChange>>,
    marked: RefCell<Option<BTreeSet<usize>>>,
}

#[derive(Clone, Copy)]
pub(super) enum MarkChange {
    Toggle { added: bool, total: usize },
    Clear,
}

pub(super) fn take_notice(view: &NSTextView) -> Option<MarkChange> {
    state(view)?.notice.take()
}

fn state(view: &NSTextView) -> Option<&Gutter> {
    view.downcast_ref::<CodeView>().map(|code| code.ivars())
}

pub(super) fn install_copy(
    view: &NSTextView,
    patch: &Patch,
    rows: &[(Range<usize>, usize)],
    marks: bool,
    unified: bool,
) {
    if let Some(g) = state(view) {
        g.unified.set(unified);
        g.map.replace(
            (!patch.hunks.is_empty())
                .then(|| arbor_domain::code_copy::CodeMap::for_rows(patch, rows, marks)),
        );
    }
}

pub(super) fn ranges(view: &NSTextView) -> impl Iterator<Item = Range<usize>> {
    let selection = view.selectedRanges();
    (0..selection.count()).map(move |i| {
        // SAFETY: NSTextView selectedRanges only contains boxed NSRanges.
        let r = unsafe { selection.objectAtIndex(i).rangeValue() };
        r.location..r.location.saturating_add(r.length)
    })
}

pub(super) fn can_copy_lines(view: &NSTextView) -> bool {
    state(view).is_some_and(|g| {
        g.map
            .borrow()
            .as_ref()
            .is_some_and(|map| ranges(view).any(|r| map.has_lines(r)))
    })
}

/// False delegates ordinary Copy to NSTextView for non-patch content.
/// Never clear the clipboard on a header-only or gutter-only selection.
pub(super) fn copy(view: &NSTextView, whole: bool) -> bool {
    let Some(g) = state(view) else { return false };
    let value = {
        let map = g.map.borrow();
        let Some(map) = map.as_ref() else {
            return false;
        };
        map.selections(ranges(view), whole)
    };
    if !value.is_empty() {
        #[cfg(debug_assertions)]
        let board = g
            .test_board
            .borrow()
            .clone()
            .unwrap_or_else(NSPasteboard::generalPasteboard);
        #[cfg(not(debug_assertions))]
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        // SAFETY: the system plain string pasteboard type is immutable.
        board.setString_forType(&ns(&value), unsafe { NSPasteboardTypeString });
    }
    true
}

pub(super) fn selection_count(view: &NSTextView) -> usize {
    if let Some(n) = count(view) {
        return n;
    }
    let Some(g) = state(view) else { return 0 };
    arbor_domain::patch::selected_spans(&g.rows.borrow(), ranges(view))
        .iter()
        .map(|span| span.len())
        .sum()
}
pub fn available(view: &NSTextView) -> bool {
    state(view).is_some_and(|s| !s.rows.borrow().is_empty())
}

pub fn count(view: &NSTextView) -> Option<usize> {
    state(view)?.marked.borrow().as_ref().map(BTreeSet::len)
}

pub fn selected(view: &NSTextView) -> Option<Vec<usize>> {
    state(view)?
        .marked
        .borrow()
        .as_ref()
        .map(|s| s.iter().copied().collect())
}

/// Return only visible changed records. Folded content never participates in
/// a drag that crosses a collapsed header. Hunk bounds use raw record indices.
pub(super) fn records(view: &NSTextView, hunk: Option<Range<usize>>) -> Vec<usize> {
    let Some(gutter) = state(view) else {
        return vec![];
    };
    let rows = gutter.rows.borrow();
    if let Some(h) = hunk {
        let first = rows.partition_point(|(_, i)| *i < h.start);
        let last = rows.partition_point(|(_, i)| *i < h.end);
        return rows[first..last].iter().map(|(_, i)| *i).collect();
    }
    if let Some(marked) = selected(view) {
        return marked;
    }
    arbor_domain::patch::selected_spans(&rows, ranges(view))
        .into_iter()
        .flatten()
        .map(|i| rows[i].1)
        .collect()
}
pub fn marked(view: &NSTextView, record: usize) -> bool {
    state(view).is_some_and(|s| {
        s.marked
            .borrow()
            .as_ref()
            .is_some_and(|marks| marks.contains(&record))
    })
}

pub fn install(
    view: &NSTextView,
    doc: &diff::Document,
    patch: &Patch,
    snapshot: Option<&Snapshot>,
) {
    let Some(gutter) = state(view) else { return };
    let Comparison::Change(c) = &patch.comparison else {
        return;
    };
    if c.code != b'M'
        || c.original.is_some()
        || c.side == Side::Conflict
        || patch.disk.is_none()
        || patch.has_cr
        || patch.limitation.is_some()
        || doc.whitespace
        || doc.changed.is_empty()
        || snapshot.is_none_or(|s| {
            s.operation != arbor_domain::Operation::Idle
                || s.features.stage_limit(c, true).is_some()
        })
    {
        return;
    }
    // Use the raw record number attached by the renderer. Never parse the gutter.
    let mut changed = doc.changed.iter().peekable();
    let mut rows = gutter.rows.borrow_mut();
    for (range, record) in &doc.lines {
        if changed.next_if_eq(&range).is_some() {
            rows.push((range.clone(), *record));
        }
    }
    if rows.len() != doc.changed.len() {
        rows.clear();
    }
}

fn layout_manager(view: &NSTextView) -> Option<Retained<NSLayoutManager>> {
    // SAFETY: only called for our main-thread CodeView using TextKit 1.
    unsafe { view.layoutManager() }
}

fn highlight(layout: &NSLayoutManager, length: usize, range: &Range<usize>, on: bool) {
    // Only the first nine ASCII columns of a canonical unified change.
    if range.len() < 10 || range.end > length {
        return;
    }
    let gutter = NSRange::new(range.start, 9);
    // SAFETY: our CodeView owns a main-thread NSLayoutManager network.
    // The temporary color and numeric underline use AppKit's attribute types.
    unsafe {
        if on {
            layout.addTemporaryAttribute_value_forCharacterRange(
                NSBackgroundColorAttributeName,
                &NSColor::selectedTextBackgroundColor(),
                gutter,
            );
            layout.addTemporaryAttribute_value_forCharacterRange(
                NSForegroundColorAttributeName,
                &NSColor::selectedTextColor(),
                gutter,
            );
            layout.addTemporaryAttribute_value_forCharacterRange(
                NSUnderlineStyleAttributeName,
                &objc2_foundation::NSNumber::new_i32(1),
                gutter,
            );
        } else {
            for key in [
                NSBackgroundColorAttributeName,
                NSForegroundColorAttributeName,
                NSUnderlineStyleAttributeName,
            ] {
                layout.removeTemporaryAttribute_forCharacterRange(key, gutter);
            }
        }
    }
}

pub fn clear(view: &NSTextView, reset: bool) {
    let Some(gutter) = state(view) else { return };
    if reset {
        gutter.notice.set(None);
    } else if gutter.marked.borrow().is_some() {
        gutter.notice.set(Some(MarkChange::Clear));
    }
    if let Some(marked) = gutter.marked.take()
        && let Some(layout) = layout_manager(view)
    {
        let length = view.string().length();
        for (range, raw) in gutter.rows.borrow().iter() {
            if marked.contains(raw) {
                highlight(&layout, length, range, false);
            }
        }
    }
    if reset {
        gutter.map.take();
        gutter.unified.set(false);
        gutter.rows.borrow_mut().clear();
        gutter.anchor.set(None);
    }
}

pub fn key(view: &NSTextView, event: &NSEvent) -> bool {
    if view.isEditable()
        || event.modifierFlags().intersects(
            NSEventModifierFlags::Shift
                | NSEventModifierFlags::Option
                | NSEventModifierFlags::Command
                | NSEventModifierFlags::Control,
        )
    {
        return false;
    }
    let Some(gutter) = state(view) else {
        return false;
    };
    if event.keyCode() == 53 && count(view).is_some() {
        clear(view, false);
        return true;
    }
    if event.keyCode() != 49 || gutter.rows.borrow().is_empty() {
        return false;
    }
    if event.isARepeat() {
        return true;
    }
    toggle(view);
    true
}

/// Put back marks on the same records of an identical patch.
pub(super) fn restore(view: &NSTextView, records: &[usize]) {
    let (Some(gutter), Some(layout)) = (state(view), layout_manager(view)) else {
        return;
    };
    let length = view.string().length();
    let mut marks = BTreeSet::new();
    for (range, id) in gutter.rows.borrow().iter() {
        if records.contains(id) {
            marks.insert(*id);
            highlight(&layout, length, range, true);
        }
    }
    if marks.len() == records.len() {
        gutter.marked.replace(Some(marks));
    }
}

pub fn toggle(view: &NSTextView) {
    let Some(gutter) = state(view) else { return };
    let rows = gutter.rows.borrow();
    let spans = arbor_domain::patch::selected_spans(&rows, ranges(view));
    let Some(first) = spans.first() else { return };
    let start = rows[first.start].0.start;
    let Some(layout) = layout_manager(view) else {
        return;
    };
    let length = view.string().length();
    let targets = || spans.iter().flat_map(|span| &rows[span.clone()]);
    let mut set = gutter.marked.borrow_mut();
    let marks = set.get_or_insert_with(BTreeSet::new);
    let add = targets().any(|(_, id)| !marks.contains(id));
    for (range, id) in targets() {
        let changed = if add {
            marks.insert(*id)
        } else {
            marks.remove(id)
        };
        if changed {
            highlight(&layout, length, range, add);
        }
    }
    // The window drains this on its next selection update. Rapid key
    // presses before that update need only one announcement of the total.
    gutter.notice.set(Some(MarkChange::Toggle {
        added: add,
        total: marks.len(),
    }));
    drop(set);
    drop(rows);
    if view.selectedRanges().count() > 1 || NSTextInputClient::selectedRange(view).length > 0 {
        view.setSelectedRange(NSRange::new(start, 0));
    }
}

impl Window {
    pub(super) fn line_fixture(&self) -> bool {
        cfg!(debug_assertions)
            && self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|arg| arg == "--line-probe")
    }
    #[cfg(debug_assertions)]
    pub(super) fn line_probe(&mut self) {
        use arbor_app::Slot;
        assert!(
            self.probe_start.elapsed().as_secs() < 40,
            "Line probe stalled at {}",
            self.ticks
        );
        if self.snapshot.is_none()
            || [
                Slot::Status,
                Slot::Detail,
                Slot::Write,
                Slot::Draft,
                Slot::Inventory,
            ]
            .iter()
            .any(|s| self.session.pending(*s))
        {
            return;
        }
        if self.ticks == 930 {
            let row = self
                .work
                .rows
                .iter()
                .position(|c| c.as_ref().is_some_and(|c| c.side == Side::Unstaged))
                .unwrap();
            self.files.as_ref().unwrap().select(row);
            self.selection_changed();
            self.ticks = 931;
            return;
        }
        self.selection_changed();
        if self.work.patch.is_none() {
            return;
        }
        let view = self.detail.clone().unwrap();
        let key = |code, repeat| {
            let text = if code == 49 {
                ns_string!(" ")
            } else {
                ns_string!("\u{1b}")
            };
            let event=NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                NSEventType::KeyDown,NSPoint::new(0.,0.), NSEventModifierFlags::empty(),0.,view.window().unwrap().windowNumber(),None,text,text,repeat,code).unwrap();
            view.keyDown(&event);
        };
        // A refresh of the checkout must not change what Stage Lines acts on.
        if self.ticks == 931 && self.work.anchor.is_none() && !self.work.probed_refresh {
            self.work.probed_refresh = true;
            assert!(self.window.makeFirstResponder(Some(&view)));
            let pair =
                ["prepare();", "finish();"].map(|text| view.string().rangeOfString(&ns(text)));
            copy_probe::select_ranges(&view, &pair);
            assert_eq!(self.selected_records(LINES).len(), 2);
            let state = self.snapshot.clone().unwrap();
            self.show_update(state);
            assert!(self.work.anchor.is_some() && self.work.patch.is_none());
            return;
        }
        if self.ticks == 931 {
            assert_eq!(self.selected_records(LINES).len(), 2);
            assert!(self.window.makeFirstResponder(Some(&view)));
            let rows = self.work.document.changed.clone();
            assert_eq!(rows.len(), 3);
            let caret = |i: usize| view.setSelectedRange(NSRange::new(rows[i].start, 0));
            let click = |i: usize, flags| {
                // SAFETY: the supplied UTF-16 range belongs to the rendered view. AppKit
                // accepts a null optional output pointer for the actual range.
                let rect = unsafe {
                    NSTextInputClient::firstRectForCharacterRange_actualRange(
                        &*view,
                        NSRange::new(rows[i].start, 1),
                        std::ptr::null_mut(),
                    )
                };
                let win = view.window().unwrap();
                let at = win.convertPointFromScreen(NSPoint::new(
                    rect.origin.x,
                    rect.origin.y + rect.size.height / 2.,
                ));
                let local = view.convertPoint_fromView(at, None);
                assert!(local.x >= 0. && local.x < 40.);
                assert_eq!(view.characterIndexForInsertionAtPoint(local), rows[i].start);
                let event=NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                    NSEventType::LeftMouseDown,at,flags,0.,win.windowNumber(),None,1,1,1.).unwrap();
                view.mouseDown(&event);
            };
            let pair = [
                view.string().rangeOfString(ns_string!("prepare();")),
                view.string().rangeOfString(ns_string!("finish();")),
            ];
            copy_probe::select_ranges(&view, &pair);
            self.selection_changed();
            eprintln!(
                "Native ranges {}, Stage records {:?}, button {}",
                view.selectedRanges().count(),
                self.selected_records(LINES),
                self.work.compose.buttons[2].title()
            );
            assert_eq!(self.selected_records(LINES).len(), 2);
            assert_eq!(
                self.work.compose.buttons[2].title().to_string(),
                "Stage 2 Lines"
            );
            let exact = self.selected_records(LINES);
            self.capture("range-selection");
            // Two separate pieces of the first line, an unchanged line,
            // and a second change. Only two source records should toggle.
            let fragments = [
                NSRange::new(pair[0].location, 2),
                NSRange::new(pair[0].location + 4, 2),
                view.string().rangeOfString(ns_string!("connect();")),
                pair[1],
            ];
            copy_probe::select_ranges(&view, &fragments);
            assert_eq!(self.selected_records(LINES), exact);
            key(49, false);
            self.selection_changed();
            assert_eq!(view.selectedRanges().count(), 1);
            assert_eq!(selected(&view), Some(exact.clone()));
            assert_eq!(self.speech.sample.1, "Marked. 2 lines marked for staging.");
            copy_probe::select_ranges(&view, &fragments);
            key(49, false);
            self.selection_changed();
            assert_eq!(count(&view), Some(0));
            assert!(!self.allowed(LINES));
            key(53, false);
            let all = NSRange::new(rows[0].start, rows[2].end - rows[0].start);
            click(0, NSEventModifierFlags::empty());
            assert_eq!(
                NSTextInputClient::selectedRange(&*view),
                NSRange::new(rows[0].start, rows[0].len())
            );
            click(2, NSEventModifierFlags::Shift);
            assert_eq!(NSTextInputClient::selectedRange(&*view), all);
            click(2, NSEventModifierFlags::empty());
            click(0, NSEventModifierFlags::Shift);
            assert_eq!(NSTextInputClient::selectedRange(&*view), all);
            click(0, NSEventModifierFlags::Command);
            click(2, NSEventModifierFlags::Command);
            let by_mouse = selected(&view).unwrap();
            assert_eq!(by_mouse.len(), 2);
            key(53, false);
            view.setSelectedRange(NSRange::new(0, 0));
            key(49, false);
            assert_eq!(count(&view), None);
            self.selection_changed();
            assert!(self.speech.sample.1.starts_with("Marks cleared."));
            view.setSelectedRange(NSRange::new(view.string().length(), 0));
            self.selection_changed();
            assert!(!self.allowed(DESCRIBE_LINE));
            assert!(view.accessibilityHelp().is_none());
            caret(0);
            let initial = self.speech.sample.0;
            self.selection_changed();
            assert_eq!(self.speech.sample.0, initial);
            assert!(self.allowed(DESCRIBE_LINE));
            self.check_description_palette();
            assert_eq!(
                self.speech.sample.1,
                "Unstaged, src/lib.rs. Added, new line 2."
            );
            assert_eq!(self.speech.sample.0, initial + 1);
            assert_eq!(self.status.stringValue().to_string(), self.speech.sample.1);
            assert_eq!(
                NSTextInputClient::selectedRange(&*view),
                NSRange::new(rows[0].start, 0)
            );
            key(49, false);
            self.selection_changed();
            assert!(
                !self
                    .status
                    .stringValue()
                    .to_string()
                    .contains("Added, new line 2")
            );
            assert_eq!(self.speech.sample.1, "Marked. 1 line marked for staging.");
            key(49, true);
            self.selection_changed();
            assert_eq!(self.speech.sample.0, initial + 2);
            assert_eq!(count(&view), Some(1));
            key(49, false);
            self.selection_changed();
            assert!(
                self.speech
                    .sample
                    .1
                    .starts_with("Unmarked. No lines marked.")
            );
            assert_eq!(count(&view), Some(0));
            assert!(!self.allowed(LINES) && !self.work.compose.buttons[2].isEnabled());
            view.setSelectedRange(NSRange::new(rows[0].start, rows[2].end - rows[0].start));
            key(49, false);
            assert_eq!(count(&view), Some(3));
            key(53, false);
            assert_eq!(count(&view), None);
            caret(0);
            key(49, false);
            self.command(CLEAR_MARKS);
            assert_eq!(count(&view), None);
            key(49, false);
            caret(2);
            key(49, false);
            self.selection_changed();
            assert!(
                view.accessibilityHelp()
                    .unwrap()
                    .to_string()
                    .contains("Marked")
            );
            caret(1);
            self.selection_changed();
            assert_eq!(count(&view), Some(2));
            assert!(!self.allowed(HUNK) && self.allowed(LINES));
            assert_eq!(
                self.work.compose.buttons[1].title().to_string(),
                "Clear Marks"
            );
            assert_eq!(
                self.work.compose.buttons[2].title().to_string(),
                "Stage 2 Lines"
            );
            assert_eq!(selected(&view), Some(by_mouse));
            let hint = self.work.mark_hint.as_ref().unwrap();
            assert!(!hint.isHidden() && hint.stringValue().to_string().contains("Esc"));
            assert!(self.work.chrome.mixed.as_ref().unwrap().isHidden());
            assert_eq!(self.speech.sample.1, "Marked. 2 lines marked for staging.");
            self.command(DESCRIBE_LINE);
            assert_eq!(
                self.speech.sample.1,
                "Unstaged, src/lib.rs. Added, new line 4. Unmarked. 2 marked in total."
            );
            self.capture("line-description");
            assert!(
                self.window
                    .makeFirstResponder(Some(&self.files.as_ref().unwrap().table))
            );
            assert!(!self.allowed(DESCRIBE_LINE));
            assert!(self.window.makeFirstResponder(Some(&view)));
            self.status_summary();
            self.capture("marked-lines");
            self.ticks = 932;
            self.command(LINES);
        } else if self.ticks == 933
            && self
                .work
                .rows
                .iter()
                .flatten()
                .any(|c| c.side == Side::Staged)
        {
            assert_eq!(count(&view), None);
            let row = self
                .work
                .rows
                .iter()
                .position(|c| c.as_ref().is_some_and(|c| c.side == Side::Staged))
                .unwrap();
            self.files.as_ref().unwrap().select(row);
            self.selection_changed();
            self.ticks = 934;
        } else if matches!(self.ticks, 934 | 937) {
            if self.ticks == 934 {
                assert_eq!(
                    self.speech.sample.1,
                    "Stage changes complete. 1 file staged."
                );
            } else {
                assert_eq!(
                    self.speech.sample.1,
                    "Unstage changes complete. 1 file staged."
                );
            }
            let rows = &self.work.document.changed;
            assert_eq!(rows.len(), 2);
            assert_eq!(count(&view), None);
            view.setSelectedRange(NSRange::new(rows[1].start, 0));
            key(49, false);
            view.setSelectedRange(NSRange::new(rows[0].start, 0));
            self.selection_changed();
            assert_eq!(count(&view), Some(1));
            assert_eq!(
                self.speech.sample.1,
                if self.ticks == 934 {
                    "Marked. 1 line marked for unstaging."
                } else {
                    "Marked. 1 line marked for staging."
                }
            );
            assert!(self.work.mark_hint.as_ref().unwrap().isHidden());
            assert!(!self.work.chrome.mixed.as_ref().unwrap().isHidden());
            assert_eq!(
                self.work.compose.buttons[2].title().to_string(),
                if self.ticks == 934 {
                    "Unstage 1 Line"
                } else {
                    "Stage 1 Line"
                }
            );
            self.ticks += 1;
            self.command(LINES);
        } else if self.ticks == 936 {
            let row = self
                .work
                .rows
                .iter()
                .position(|c| c.as_ref().is_some_and(|c| c.side == Side::Unstaged))
                .unwrap();
            self.files.as_ref().unwrap().select(row);
            self.selection_changed();
            self.ticks = 937;
        } else if self.ticks == 939 {
            assert_eq!(
                self.speech.sample.1,
                "Stage changes complete. 1 file staged."
            );
            eprintln!(
                "Line descriptions, mark feedback, command gating and verified index counts OK"
            );
            assert_eq!(count(&view), None);
            let i = self
                .work
                .rows
                .iter()
                .position(|c| c.as_ref().is_some_and(|v| v.side == Side::Staged))
                .unwrap();
            self.files.as_ref().unwrap().select(i);
            self.selection_changed();
            self.ticks = 940;
        } else if matches!(self.ticks, 940 | 943 | 944) {
            let unstage = self.ticks == 940;
            let stale = self.ticks == 943;
            if self.ticks == 944 {
                assert!(
                    self.status
                        .stringValue()
                        .to_string()
                        .starts_with("Selection changed."),
                    "{}",
                    self.status.stringValue()
                );
            }
            let prepare = view.string().rangeOfString(ns_string!("prepare();"));
            let finish = view.string().rangeOfString(ns_string!("finish();"));
            self.window.makeFirstResponder(Some(&view));
            copy_probe::select_ranges(&view, &[prepare, finish]);
            self.selection_changed();
            assert_eq!(count(&view), None);
            assert_eq!(self.selected_records(LINES).len(), 2);
            assert_eq!(
                self.work.compose.buttons[2].title().to_string(),
                if unstage {
                    "Unstage 2 Lines"
                } else {
                    "Stage 2 Lines"
                }
            );
            assert!(self.allowed(LINES) && self.work.compose.buttons[2].isEnabled());
            if unstage {
                self.capture("range-unstage");
            }
            self.ticks += 1;
            self.command(LINES);
            assert!(self.session.pending(Slot::Inventory));
            if stale {
                // Keep the primary selection unchanged. Only the second
                // range has moved before the preview reaches AppKit.
                let debug = view.string().rangeOfString(ns_string!("debug();"));
                copy_probe::select_ranges(&view, &[prepare, debug]);
            }
        } else if self.ticks == 942 {
            assert!(
                self.work
                    .rows
                    .iter()
                    .flatten()
                    .all(|v| v.side == Side::Unstaged)
            );
            self.ticks = 943;
        } else if self.ticks == 946 {
            assert_eq!(
                self.speech.sample.1,
                "Stage changes complete. 1 file staged."
            );
            eprintln!(
                "Disjoint selection, duplicate fragments, context, Space, stale second range and both index directions verified."
            );
            self.stop_probe();
        }
    }
}
