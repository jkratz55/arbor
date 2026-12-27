//! A checkout without its index cannot supply a meaningful Changes list.
//! Keep repository navigation and History, but retire every file action.
use super::*;

impl Window {
    pub(super) fn show_missing_index(&mut self, v: &NSView, s: Arc<Snapshot>, frame: NSRect) {
        self.files = None;
        self.detail = None;
        let w = &mut self.work;
        w.chrome.split = None;
        w.chrome.mixed = None;
        w.current = None;
        w.rows = Default::default();
        w.filter = None;
        w.other = None;
        w.title = None;
        w.subtitle = None;
        w.stats = None;
        w.inspector = None;
        w.more = None;
        w.mark_hint = None;
        w.file_info = None;
        w.file_issue = None;
        w.comparison_mode = None;
        w.batch = None;
        w.anchor = None;
        w.document = Default::default();

        let main = view(frame);
        if let Some(outer) = &w.chrome.outer {
            outer.addSubview(&main);
            if !self.probe {
                outer.setAutosaveName(Some(ns_string!("Arbor.Sidebar")));
            }
            outer.adjustSubviews();
        } else {
            place(v, &main, frame, WIDE | TALL);
        }
        fill(&main, &canvas_color());
        let size = main.bounds().size;
        let center = TOP | RIGHT | Mask::ViewMaxXMargin | Mask::ViewMaxYMargin;
        let bounds = rect(
            ((size.width - 550.) / 2.).round(),
            ((size.height - 356.) / 2.).round(),
            550.,
            356.,
        );
        let body = view(bounds);
        place(&main, &body, bounds, center);
        let amber = adaptive(0x975305, 0xffc66b);
        tint(
            &body,
            rect(4., 296., 56., 56.),
            FIXED,
            &amber.colorWithAlphaComponent(0.11),
            14.,
        );
        if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            ns_string!("exclamationmark.triangle"),
            None,
        ) {
            let icon = NSImageView::imageViewWithImage(&image, mt());
            icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            icon.setContentTintColor(Some(&amber));
            place(&body, &icon, rect(16., 309., 32., 32.), FIXED);
        }
        label(
            &body,
            "Git index is missing",
            rect(76., 318., 470., 34.),
            FIXED,
            24.,
            true,
        );
        label(
            &body,
            "Arbor paused changes to protect this checkout.",
            rect(76., 294., 470., 22.),
            FIXED,
            15.,
            false,
        )
        .setTextColor(Some(&secondary_color()));
        for (text, y, bold) in [
            (
                "Git can report every tracked file as deleted when the index is missing.",
                246.,
                false,
            ),
            (
                "Preserve this folder and its Git metadata before attempting repairs.",
                223.,
                false,
            ),
            ("Existing checkout", 174., true),
            (
                "Restore this checkout’s index from backup, then refresh. Rebuilding",
                150.,
                false,
            ),
            (
                "from HEAD can lose changes that were only in the index.",
                129.,
                false,
            ),
            ("Interrupted clone", 87., true),
            (
                "Review Setup for details. Retry the clone in a new folder.",
                63.,
                false,
            ),
        ] {
            let line = label(&body, text, rect(2., y, 546., 23.), FIXED, 15., bold);
            if !bold && y < 200. {
                line.setTextColor(Some(&secondary_color()));
            }
        }
        for (name, icon, x, width, tag) in [
            ("Show in Finder", "folder", 0., 151., SHOW_FOLDER),
            (
                "Review Setup…",
                "list.bullet.rectangle",
                158.,
                154.,
                REVIEW_SETUP,
            ),
            ("Refresh", "arrow.clockwise", 434., 114., REFRESH),
        ] {
            let b = button(&body, name, rect(x, 1., width, 36.), FIXED, tag);
            symbol(&b, icon);
            if tag == REFRESH {
                b.setContentTintColor(Some(&action_color()));
            }
        }
        self.status = label(
            v,
            "",
            rect(20., 5., v.bounds().size.width - 230., 22.),
            WIDE,
            13.,
            false,
        );
        self.status.setTextColor(Some(&secondary_color()));
        self.snapshot = Some(s);
        self.status_summary();
    }
}
