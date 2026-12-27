//! AppKit copy checks. Use a unique pasteboard, including for the copy: action.
use super::*;

pub(crate) fn select_ranges(view: &NSTextView, selections: &[NSRange]) {
    use objc2_foundation::{NSArray, NSValue};
    let units = view.string().length();
    let boxed = selections
        .iter()
        .map(|&r| {
            assert!(r.location + r.length <= units);
            // SAFETY: each input is an in-bounds UTF-16 range in this view.
            unsafe { NSValue::valueWithRange(r) }
        })
        .collect::<Vec<_>>();
    view.setSelectedRanges(&NSArray::from_retained_slice(&boxed));
    assert_eq!(view.selectedRanges().count(), selections.len());
}

struct Board(Retained<NSPasteboard>);
impl Board {
    fn new() -> Self {
        Self(NSPasteboard::pasteboardWithUniqueName())
    }
    fn attach(&self, view: &NSTextView) {
        let g = state(view).unwrap();
        assert!(g.map.borrow().is_some());
        g.test_board.replace(Some(self.0.clone()));
    }
    fn read(&self) -> String {
        // SAFETY: immutable public text type.
        self.0
            .stringForType(unsafe { NSPasteboardTypeString })
            .unwrap()
            .to_string()
    }
    fn copy(&self, view: &NSTextView, range: NSRange) -> String {
        self.attach(view);
        view.setSelectedRange(range);
        // SAFETY: CodeView implements copy: and writes to the private board above.
        unsafe { view.copy(None) };
        self.read()
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        self.0.clearContents();
    }
}

impl Window {
    pub(crate) fn check_copy(&self) {
        let board = Board::new();
        let v = self.detail.as_ref().unwrap();
        let original = NSTextInputClient::selectedRange(&**v);
        let i = v.string().rangeOfString(ns_string!("🛜"));
        assert_eq!(i.length, 2);
        assert_eq!(board.copy(v, i), "🛜");
        assert!(self.allowed(COPY_LINES));
        self.copy_code();
        assert_eq!(board.read(), "    connect(\"🛜\");\n");
        let n = board.0.changeCount();
        board.copy(v, NSRange::new(0, 2));
        assert_eq!(n, board.0.changeCount());
        assert!(!self.allowed(COPY_LINES));
        v.setSelectedRange(original);
        state(v).unwrap().test_board.take();

        let sample = Patch::parse(Comparison::Staged,
            "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n context\r\n-\tbefore\n+\t·→ 🦀after\n\\ No newline at end of file\n".as_bytes().to_vec());
        let host = view(rect(0., 0., 500., 300.));
        let left = patch_editor(&host, host.bounds(), FIXED, "Source");
        let right = patch_editor(&host, host.bounds(), FIXED, "Result");
        let mut doc = diff::Document::default();
        for marks in [false, true] {
            doc.whitespace = marks;
            doc.paint(&left, &sample);
            let unified = left.string().to_string();
            assert!(unified.contains("   1    1    context\r\n"));
            assert!(unified.contains("@@ -1,2 +1,2 @@"));
            assert_eq!(unified.contains("+→   ·→·🦀after"), marks);
            let all = |v: &NSTextView| board.copy(v, NSRange::new(0, v.string().length()));
            assert_eq!(all(&left), "context\r\n\tbefore\n\t·→ 🦀after");
            let i = left.string().rangeOfString(ns_string!("🦀after"));
            assert_eq!(i.length, 7);
            assert_eq!(board.copy(&left, i), "🦀after");
            doc.paint_split(&left, &right, &sample, marks, &hunks::Folds::default());
            let output = right.string().to_string();
            assert!(output.starts_with("@@ -1,2 +1,2 @@\n    1  context\r\n"));
            assert_eq!(output.contains("+   2  →   ·→·🦀after"), marks);
            assert_eq!(all(&left), "context\r\n\tbefore\n");
            assert_eq!(all(&right), "context\r\n\t·→ 🦀after");
            let i = right.string().rangeOfString(ns_string!("after"));
            assert_eq!(board.copy(&right, i), "after");
            assert!(copy(&right, true));
            assert_eq!(board.read(), "\t·→ 🦀after");
            right.setString(ns_string!("Loading…"));
            assert!(!can_copy_lines(&right) && !copy(&right, true));
            text_lines(&left, "Unavailable");
            assert!(!can_copy_lines(&left) && !copy(&left, true));
        }
        eprintln!(
            "Private pasteboard verified exact UTF-16 selections, whole lines, CRLF, tab marks, literal symbols, EOF and replacement notices."
        );
    }

    pub(crate) fn check_distant_ranges(&mut self, v: &NSTextView) {
        self.window.makeFirstResponder(Some(v));
        let board = Board::new();
        board.attach(v);
        let old = v.string().rangeOfString(ns_string!("step_5();"));
        let new = v.string().rangeOfString(ns_string!("log_step_2995();"));
        let records = self.work.patch.as_ref().unwrap().changed_lines();
        assert_eq!(records.len(), 600);
        select_ranges(v, &[old, new]);
        v.scrollRangeToVisible(new);
        self.window.displayIfNeeded();
        self.selection_changed();
        assert!(v.visibleRect().origin.y > v.visibleRect().size.height);
        assert_eq!(self.selected_records(LINES), [records[0], records[599]]);
        assert!(self.allowed(LINES) && !self.allowed(HUNK) && !self.allowed(hunks::FOLD_HUNK));
        assert_eq!(
            self.work.compose.buttons[2].title().to_string(),
            "Stage 2 Lines"
        );
        // SAFETY: CodeView routes copy: to the attached private pasteboard.
        unsafe { v.copy(None) };
        assert_eq!(board.read(), "step_5();\nlog_step_2995();");
        self.copy_code();
        assert_eq!(board.read(), "step_5();\nlog_step_2995();\n");

        // Derive the expected source directly from the fixture with three
        // context lines per side. Neither copy command should emit a header.
        let start = v.string().rangeOfString(ns_string!("step_2();"));
        let end = v.string().rangeOfString(ns_string!("step_2998();"));
        let full = NSRange::new(start.location, end.location + end.length - start.location);
        let mut expected = String::new();
        for n in 2..=2998 {
            if (2..=8).contains(&(n % 10)) {
                expected.push_str(&format!("step_{n}();\n"));
                if n % 10 == 5 {
                    expected.push_str(&format!("log_step_{n}();\n"));
                }
            }
        }
        assert_eq!(board.copy(v, full), expected.strip_suffix('\n').unwrap());
        self.copy_code();
        assert_eq!(board.read(), expected);
        assert_eq!(self.selected_records(LINES), records);
        state(v).unwrap().test_board.take();
        v.setSelectedRange(NSRange::new(0, 0));
        v.scrollPoint(NSPoint::new(0., 0.));
        self.window.displayIfNeeded();
        self.layout_hunks();
        eprintln!(
            "Verified disjoint endpoints and continuous selection across 300 hunks, 600 changes and 2400 source lines on both copy routes."
        );
    }

    pub(crate) fn check_folded_copy(&self) {
        let board = Board::new();
        let split = self.work.other.is_some();
        for (i, v) in self.detail.iter().chain(self.work.other.iter()).enumerate() {
            self.window.makeFirstResponder(Some(v));
            let original = NSTextInputClient::selectedRange(&**v);
            let result = board.copy(v, NSRange::new(0, v.string().length()));
            let mut expected = String::from("    step_9();\n    step_10();\n    step_11();\n");
            if i == 0 {
                expected.push_str("    retry();\n");
            }
            if !split || i == 1 {
                expected.push_str("    retry_with_backoff();\n");
            }
            expected.push_str("    step_13();\n    step_14();\n    step_15();\n");
            assert_eq!(result, expected);
            assert!(self.allowed(COPY_LINES));
            let n = board.0.changeCount();
            self.copy_code();
            assert!(board.0.changeCount() > n);
            assert_eq!(board.read(), expected);
            v.setSelectedRange(original);
            state(v).unwrap().test_board.take();
        }
        eprintln!(
            "Both copy routes omitted folded changes, paths, headers and prefixes. Split {split}."
        );
    }
}
