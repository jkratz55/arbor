//! Approve one source and one checkout only after Git returns a forecast.
use super::*;
use arbor_app::{
    Slot,
    operations::{Action, StashAction, StashApply},
};

fn details(s: &Snapshot, report: &StashApply) -> Retained<NSView> {
    use std::fmt::Write;
    let area = view(rect(0., 0., 740., 340.));
    fill(&area, &NSColor::windowBackgroundColor());
    let heading = label(
        &area,
        &report.source.summary,
        rect(12., 306., 716., 25.),
        TOP | WIDE,
        16.,
        true,
    );
    heading.setToolTip(Some(&ns(&report.source.summary)));
    heading.setSelectable(true);
    change_review::metadata(
        &area,
        281.,
        &[
            (
                "Destination",
                s.status
                    .head
                    .as_ref()
                    .map_or_else(String::new, |h| h.label()),
            ),
            ("Current tip", report.head.full().into()),
            ("Saved stash", report.source.id.full().into()),
        ],
    );
    let count = report.conflicts.len();
    let forecast = match count {
        0 => "No tracked conflicts predicted".to_owned(),
        1 => "1 tracked conflict predicted".to_owned(),
        n => format!("{n} tracked conflicts predicted"),
    };
    label(
        &area,
        &forecast,
        rect(12., 206., 708., 23.),
        TOP | WIDE,
        14.,
        true,
    );
    let mut text = String::new();
    let mut rows = 0;
    // The same path can have distinct staged and working versions.
    for (kind, group) in [
        ("Conflict", &report.conflicts),
        ("Untracked", &report.extras),
        ("Saved index", &report.staged),
        ("Working file", &report.tracked),
    ] {
        for path in group.iter().take(500 - rows) {
            writeln!(text, "{kind:14}{}", path.display()).unwrap();
            rows += 1;
        }
    }
    let total = count + report.tracked.len() + report.extras.len() + report.staged.len();
    if rows < total {
        write!(text, "Showing the first {rows} of {total} entries.").unwrap();
    }
    if rows == 0 {
        text.push_str("No file changes predicted.");
    }
    let listing = editor(
        &area,
        rect(10., 43., 720., 153.),
        WIDE | TALL,
        false,
        "Stash changes and predicted conflicts",
    );
    listing.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(13., 0.)));
    listing.setBackgroundColor(&canvas_color());
    listing.setString(&ns(&text));
    let index = if report.staged.is_empty() {
        "This stash contains no staged changes."
    } else if report.projected_index.is_some() {
        "Restore Index Too also recreates the saved staging selection."
    } else {
        "The saved staging selection cannot be restored here. Apply without it or cancel."
    };
    label(&area, index, rect(12., 8., 716., 24.), WIDE, 13., false)
        .setTextColor(Some(&secondary_color()));
    area
}

impl Window {
    fn matches_stash_apply(&self, s: &Arc<Snapshot>, report: &StashApply, extras: bool) -> bool {
        self.panel.as_ref().is_some_and(|p| {
            let Mode::Stashes(items, other) = &p.mode else {
                return false;
            };
            !p.stale
                && p.selected == p.list.table.selectedRow()
                && *other == extras
                && items.get(p.selected as usize) == Some(&report.source)
        }) && self
            .snapshot
            .as_ref()
            .is_some_and(|now| Arc::ptr_eq(now, s))
            && !self.session.pending(Slot::Write)
    }
    pub(super) fn confirm_stash_apply(
        &mut self,
        s: Arc<Snapshot>,
        report: Arc<StashApply>,
        extras: bool,
    ) {
        if !self.matches_stash_apply(&s, &report, extras) {
            return;
        }
        let alert = NSAlert::new(mt());
        let conflicts = !report.conflicts.is_empty();
        let apply = if conflicts {
            "Apply with Conflicts"
        } else {
            "Apply"
        };
        alert.setMessageText(ns_string!("Apply this stash?"));
        alert.setInformativeText(if conflicts {
            ns_string!("Git may leave unresolved files. Resolve them in Changes. The original stash will remain available.")
        }else{
            ns_string!("Git will apply the saved changes and keep the stash. The forecast is an estimate. Conflicts can still occur.")
        });
        let area = details(&s, &report);
        alert.setAccessoryView(Some(&area));
        alert.addButtonWithTitle(ns_string!("Cancel"));
        alert.addButtonWithTitle(&ns(apply));
        if report.projected_index.is_some() {
            alert.addButtonWithTitle(ns_string!("Restore Index Too"));
        }
        #[cfg(debug_assertions)]
        if self.probe {
            alert.layout();
            match self.ticks {
                560 => {
                    assert!(conflicts && report.projected_index.is_none());
                    assert!(report.conflicts.iter().any(|p| p.bytes() == b"README.md"));
                    self.capture_view("stash-conflicts", &area);
                    recovery::probe_press(&alert, 0, "Cancel");
                }
                562 => {
                    assert!(!conflicts && report.projected_index.is_some());
                    assert_eq!(report.extras[0].bytes(), b"notes/request.txt");
                    self.capture_view("stash-apply", &area);
                    recovery::probe_press(&alert, 2, "Restore Index Too");
                }
                _ => panic!("Unexpected stash approval at {}", self.ticks),
            }
        }
        let choice = alert.runModal();
        if !self.matches_stash_apply(&s, &report, extras) {
            return;
        }
        if choice == 1001 || (choice == 1002 && report.projected_index.is_some()) {
            self.end_panel();
            self.submit(Action::Stash(StashAction::Apply(report, choice == 1002)));
        } else {
            self.status.setStringValue(ns_string!(
                "Cancelled. The stash and checkout are unchanged."
            ));
        }
    }
}
