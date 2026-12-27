//! An explicit, local copy with the exact text visible before approval.
use super::*;

pub(super) const DIAGNOSTICS: isize = 193;

impl Window {
    fn report(&self) -> String {
        let os = objc2_foundation::NSProcessInfo::processInfo().operatingSystemVersion();
        let status = if self.stale_banner.is_some() {
            "stale"
        } else if self.loading.is_some() {
            "loading"
        } else if self.snapshot.is_none() {
            "no snapshot"
        } else if self.session.watch_failed() {
            "polling fallback"
        } else {
            "snapshot available"
        };
        format!(
            "{}\nmacOS {}.{}.{}\nRepository state    {status}",
            self.session.diagnostics().report(),
            os.majorVersion,
            os.minorVersion,
            os.patchVersion
        )
    }

    pub(super) fn copy_diagnostics(&self) {
        let report = ns(&self.report());
        if self.probe {
            #[cfg(debug_assertions)]
            self.check_diagnostics(&report);
            return;
        }
        let (panel, _) = Self::report_panel(&report);
        if !confirm_copy(&panel, &report, NSPasteboard::generalPasteboard) {
            ask(
                "Couldn’t copy diagnostics",
                "Check clipboard access and try again.",
                &["OK"],
            );
        }
    }

    fn report_panel(report: &NSString) -> (Retained<NSAlert>, Retained<NSTextView>) {
        let panel = NSAlert::new(mt());
        panel.setMessageText(ns_string!("Copy diagnostics?"));
        panel.setInformativeText(ns_string!("Review the complete report for this window. Copy replaces your clipboard. Arbor sends nothing."));
        panel.addButtonWithTitle(ns_string!("Cancel"));
        panel.addButtonWithTitle(ns_string!("Copy"));
        let area = view(rect(0., 0., 452., 200.));
        let preview = editor(
            &area,
            area.bounds(),
            WIDE | TALL,
            false,
            "Diagnostics preview",
        );
        preview.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(13., 0.)));
        preview.setString(report);
        preview.scrollRangeToVisible(NSRange::new(0, 0));
        panel.setAccessoryView(Some(&area));
        setup::cancel_default(&panel);
        (panel, preview)
    }

    #[cfg(debug_assertions)]
    fn check_diagnostics(&self, report: &NSString) {
        let value = report.to_string();
        assert!(value.starts_with("Arbor diagnostics v1\n"));
        assert_eq!(value.lines().count(), 8);
        let capture = if self.stale_banner.is_some() {
            assert!(value.contains("Repository state    stale"));
            assert!(value.contains("Last failed request    status / "));
            "diagnostics-stale"
        } else {
            assert!(value.contains("Repository state    snapshot available"));
            "diagnostics"
        };
        assert!(!value.contains("unmeasured"));
        for secret in [
            "fix/retry-cap",
            "atlas",
            "Jamie",
            "example.invalid",
            "README",
            "Cap retry",
            "draft 🦀",
            "/Users/",
            "/private/",
        ] {
            assert!(!value.contains(secret));
        }
        let private = NSPasteboard::pasteboardWithUniqueName();
        assert!(copy_report(&private, ns_string!("keep")));
        for choice in 0..=1 {
            let (panel, preview) = Self::report_panel(report);
            assert!(!preview.isEditable());
            assert_eq!(&*preview.string(), report);
            self.check_open_panel(&panel, capture, choice, "Copy");
            let before = private.changeCount();
            assert!(confirm_copy(&panel, report, || {
                assert_eq!(choice, 1);
                private.clone()
            }));
            if choice == 0 {
                assert_eq!(private.changeCount(), before);
            }
            // SAFETY: This system constant is the plain text pasteboard type.
            let pasted = private
                .stringForType(unsafe { NSPasteboardTypeString })
                .unwrap();
            assert_eq!(
                &*pasted,
                if choice == 1 {
                    report
                } else {
                    ns_string!("keep")
                }
            );
        }
        private.clearContents();
        eprintln!("Diagnostics preview, cancel and exact copy to a private pasteboard OK.");
    }
}

fn confirm_copy(
    panel: &NSAlert,
    report: &NSString,
    board: impl FnOnce() -> Retained<NSPasteboard>,
) -> bool {
    panel.runModal() != 1001 || copy_report(&board(), report)
}

fn copy_report(board: &NSPasteboard, report: &NSString) -> bool {
    board.clearContents();
    // SAFETY: This system constant is the plain text pasteboard type.
    board.setString_forType(report, unsafe { NSPasteboardTypeString })
}
