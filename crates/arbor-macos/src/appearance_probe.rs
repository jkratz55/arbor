//! Reuse one checkout and selected path across appearance and resize changes.
//! Only the disposable UI probe enters this sequence.
use super::*;
impl Window {
    pub(super) fn probe_content_size(&self, width: f64, height: f64) {
        assert!(self.probe);
        let size = NSSize::new(width, height);
        // AppKit may clamp a requested frame to the current visible screen.
        // Hold the minimum through asynchronous layout and capture. The
        // next fixture resets it without changing system display settings.
        self.window.setContentMinSize(size);
        if self.window.contentView().unwrap().bounds().size != size {
            self.window.setContentSize(size);
        }
    }
    pub fn appearance_probe(&mut self) {
        let i = self.ticks - 700;
        if i > 0 {
            self.selection_changed();
            if self.session.pending(arbor_app::Slot::Detail) {
                return;
            }
            let j = i - 1;
            let mode = if j % 2 == 0 { "light" } else { "dark" };
            let size = code_size();
            let area = self.window.contentView().unwrap().bounds().size;
            let expected =
                [(900., 600.), (1360., 800.), (1920., 1080.)][if j < 12 { j / 4 } else { 1 }];
            assert_eq!(
                (area.width, area.height),
                expected,
                "Capture actual fixture size"
            );
            let patch = self
                .work
                .patch
                .as_ref()
                .expect("Retain the loaded mixed path");
            assert!(patch.text().contains("+log = true"));
            let peek = self.detail.as_ref().unwrap();
            assert!(peek.string().to_string().contains("+log = true"));
            let subject = self.work.compose.subject.as_ref().unwrap();
            assert_eq!(
                subject.accessibilityLabel().unwrap().to_string(),
                "Commit summary"
            );
            assert!(self.work.compose.commit.as_ref().unwrap().frame().origin.y >= 0.);
            assert!(!self.work.chrome.mixed.as_ref().unwrap().isHidden());
            assert!(self.work.mark_hint.as_ref().unwrap().isHidden());
            let file = if j >= 12 {
                format!("contrast-{mode}")
            } else {
                format!("changes-{}-{size}-{mode}", area.width)
            };
            let description = self
                .work
                .compose
                .body
                .as_ref()
                .unwrap()
                .enclosingScrollView()
                .unwrap();
            assert_eq!(description.isHidden(), area.height < 680.);
            #[cfg(debug_assertions)]
            self.check_hit_targets();
            self.capture(&file);
            let mode = self.work.comparison_mode.as_ref().unwrap();
            assert_eq!(mode.selectedSegment(), 0);
            assert_eq!(mode.isEnabledForSegment(1), area.width >= 1360.);
            assert_eq!(self.allowed(TOGGLE_SPLIT), mode.isEnabledForSegment(1));
            let body = self.work.compose.body.as_ref().unwrap().clone();
            assert_eq!(body.string().length(), 0);
            assert_eq!(
                body.accessibilityPlaceholderValue().unwrap().to_string(),
                "Add a description…"
            );
            if j == 3 || j == 4 {
                self.command(composer::SHOW_BODY);
                assert!(!description.isHidden());
                let revision = self.work.compose.revision;
                // SAFETY: The marked string consists of two UTF-16 units. The
                // editor is empty, so the replacement inserts at its start.
                unsafe {
                    NSTextInputClient::setMarkedText_selectedRange_replacementRange(
                        &*body,
                        ns_string!("試験"),
                        NSRange::new(2, 0),
                        NSRange::new(0, 0),
                    );
                }
                assert!(self.composing_message() && !self.allowed(TOGGLE_SPLIT));
                self.save_message();
                self.command(TOGGLE_SPLIT);
                assert!(self.composing_message() && !self.work.split);
                assert_eq!(self.work.compose.revision, revision);
                assert!(self.work.compose.message.is_empty());
                NSTextInputClient::unmarkText(&*body);
                body.setString(ns_string!(""));
                let compose = &self.work.compose;
                let region = compose.layout.as_ref().unwrap();
                let start = description.frame().size.height;
                let paragraph=ns(&"Keep the retry delay below five seconds so offline clients can reconnect quickly. 🛜 ".repeat(4));
                body.setString(&paragraph);
                let emoji = paragraph.rangeOfString(ns_string!("🛜"));
                body.setSelectedRange(emoji);
                compose.layout_message();
                assert_eq!(NSTextInputClient::selectedRange(&*body), emoji);
                assert_eq!(
                    region.list.frame().origin.y,
                    (region.pane.bounds().size.height * 0.45).floor()
                );
                if j == 4 {
                    assert!(description.frame().size.height > start + 50.);
                }
                self.capture(if j == 3 {
                    "composer-compact"
                } else {
                    "composer-wrap"
                });
                body.setString(ns_string!(""));
                compose.layout_message();
                assert_eq!(description.frame().size.height, start);
                self.work.compose.expanded = false;
            }
        }
        if i == 14 {
            self.ticks = 30;
            self.window.setContentMinSize(NSSize::new(900., 600.));
            PROBE_SIZE.set(None);
            self.window.setAppearance(None);
            self.workspace_command(REVIEW);
            eprintln!(
                "G4 mixed path at 3 window sizes, 2 text sizes, both appearances and high contrast OK"
            );
            return;
        }
        let (width, height) =
            [(900., 600.), (1360., 800.), (1920., 1080.)][if i < 12 { i / 4 } else { 1 }];
        PROBE_SIZE.set(Some(if i % 4 < 2 && i < 12 { 14. } else { 18. }));
        // SAFETY: AppKit's immutable built-in constants. No system defaults are changed.
        let name = unsafe {
            match (i >= 12, i % 2 == 1) {
                (false, false) => NSAppearanceNameAqua,
                (false, true) => NSAppearanceNameDarkAqua,
                (true, false) => NSAppearanceNameAccessibilityHighContrastAqua,
                (true, true) => NSAppearanceNameAccessibilityHighContrastDarkAqua,
            }
        };
        let appearance = NSAppearance::appearanceNamed(name).unwrap();
        self.window.setAppearance(Some(&appearance));
        self.probe_content_size(width, height);
        self.ticks += 1;
        self.show_changes(self.snapshot.clone().unwrap());
        self.selection_changed();
    }
}
