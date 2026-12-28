//! Only used when Git has not started a push. Once it may have run,
//! verification belongs to the original record in Activity.
use super::*;
use arbor_app::operations::{PushReason, PushStop, TrackingProblem};
use arbor_domain::Oid;

fn explanation(s: &Snapshot, stop: &PushStop) -> (&'static str, String) {
    match &stop.reason {
        PushReason::MissingTracking => (
            "Tracking branch unavailable",
            "The upstream is configured, but its local tracking ref is missing. Fetch to check the remote branches.".into(),
        ),
        PushReason::NonFastForward => {
            let title = match s.status.divergence {
                Some((0, behind)) if behind > 0 => "Your branch is behind",
                Some((ahead, behind)) if behind > 0 && ahead > 0 => "Branches have diverged",
                _ => "Fast-forward unavailable",
            };
            let subtitle = match s.status.divergence {
                Some((outgoing, incoming)) if incoming > 0 => format!(
                    "{incoming} incoming   ·   {outgoing} outgoing   ·   Based on local tracking information"
                ),
                _ => "Git could not establish a fast-forward from the tracking tip.".to_owned(),
            };
            (title, subtitle)
        }
        PushReason::RemoteChanged(Some(_)) => (
            "The remote branch moved",
            "The push address returned a different commit from the one you reviewed.".into(),
        ),
        PushReason::RemoteChanged(None) => (
            "Branch not advertised",
            "The push address did not list this branch. It may have been removed or hidden.".into(),
        ),
    }
}

fn details(s: &Snapshot, stop: &PushStop) -> Retained<NSView> {
    let (title, subtitle) = explanation(s, stop);
    let area = view(rect(0., 0., 740., 272.));
    fill(&area, &NSColor::windowBackgroundColor());
    label(&area, title, rect(4., 238., 732., 28.), FIXED, 18., true);
    label(
        &area,
        &subtitle,
        rect(4., 211., 732., 24.),
        FIXED,
        13.,
        false,
    )
    .setTextColor(Some(&secondary_color()));
    tint(&area, rect(0., 56., 740., 146.), FIXED, &bar_color(), 10.);
    field(&area, "Local branch", &stop.branch, 171., false);
    field(
        &area,
        "Destination",
        &format!("{}  ·  refs/heads/{}", stop.remote, stop.target),
        146.,
        false,
    );
    field(&area, "Local commit", stop.source.full(), 121., true);
    field(
        &area,
        "Tracking tip",
        stop.tracking.as_ref().map_or("Unavailable", Oid::full),
        96.,
        true,
    );
    let observed = match &stop.reason {
        PushReason::RemoteChanged(tip) => tip.as_ref().map_or("Not advertised", Oid::full),
        _ => "Not contacted",
    };
    field(&area, "Remote tip", observed, 71., true);
    let note = if stop.comparison().is_some() {
        "Compare shows the local commit → tracking tip using objects already on this Mac."
    } else {
        "Fetch uses the configured fetch address. It may differ from the push address."
    };
    label(&area, note, rect(4., 27., 732., 22.), FIXED, 13., true);
    label(
        &area,
        "Review Fetch shows the address first. Fetch leaves the current branch and working files unchanged.",
        rect(4., 3., 732., 22.),
        FIXED,
        13.,
        false,
    )
    .setTextColor(Some(&secondary_color()));
    area
}

impl Window {
    pub(crate) fn push_stopped(&mut self, stop: &PushStop) {
        self.status
            .setStringValue(ns_string!("Push stopped before sending an update."));
        let Some(s) = self
            .snapshot
            .clone()
            .filter(|s| stop.matches(s) && self.transfer_current(s, Transfer::Push))
        else {
            self.refresh();
            return;
        };
        let panel = NSAlert::new(mt());
        panel.setMessageText(ns_string!("Push stopped · No update sent"));
        let area = details(&s, stop);
        panel.setAccessoryView(Some(&area));
        panel.addButtonWithTitle(ns_string!("Cancel"));
        panel.addButtonWithTitle(ns_string!("Review Fetch…"));
        let comparison = stop.comparison();
        if comparison.is_some() {
            panel.addButtonWithTitle(ns_string!("Compare"));
        }
        #[cfg(debug_assertions)]
        if self.publish_fixture() {
            panel.layout();
            assert_eq!(
                panel.buttons().count(),
                if comparison.is_some() { 3 } else { 2 }
            );
            match self.ticks {
                785 => {
                    assert!(matches!(stop.reason, PushReason::RemoteChanged(Some(_))));
                    assert_eq!(stop.tracking.as_ref(), Some(&stop.source));
                    self.capture_view("push-moved", &area);
                    recovery::probe_confirm(&panel, "Review Fetch…");
                    self.ticks = 786;
                }
                794 => {
                    assert_eq!(stop.reason, PushReason::NonFastForward);
                    assert_eq!(s.status.divergence, Some((0, 1)));
                    self.capture_view("push-behind", &area);
                    recovery::probe_press(&panel, 2, "Compare");
                }
                796 => {
                    recovery::probe_press(&panel, 0, "Cancel");
                    self.ticks = 797;
                }
                _ => panic!("Unexpected push stop {}", self.ticks),
            }
        }
        let choice = panel.runModal();
        if !self.transfer_current(&s, Transfer::Push) {
            self.refresh();
            return;
        }
        match (choice, comparison) {
            (1001, _) => self.session.request(Query::Prepare(
                s,
                Transfer::Fetch,
                stop.remote.clone(),
                None,
            )),
            (1002, Some(diff)) => self.session.request(Query::Preview(s.repo.clone(), diff)),
            _ => self.refresh(),
        }
    }
}

impl Window {
    /// Deleting a tracking branch is local, but it needs the server's answer.
    /// The worker asks for it again and refuses if the branch still exists.
    pub(crate) fn tracking_stopped(&mut self, stale: &arbor_app::operations::StaleTracking) {
        if self.checkout.as_ref() != Some(&stale.repo) {
            return;
        }
        self.status
            .setStringValue(ns_string!("Check a local tracking branch."));
        let name = arbor_domain::display_bytes(stale.branch.as_bytes());
        let choice = ask(
            match stale.problem {
                TrackingProblem::StoppedFetch => "Fetch stopped · Nothing changed",
                TrackingProblem::SameName => "This remote branch is already tracked",
                TrackingProblem::Overlaps(_) => "Another tracking branch is in the way",
            },
            &format!(
                "{stale}\n\nArbor first contacts {} to confirm that {name} is gone. It keeps the old commit in View → Recovery for 30 days. The server is not changed.",
                stale.remote
            ),
            &["Cancel", "Delete Tracking Branch"],
        );
        if choice == 1 {
            self.submit(Action::Reference(
                arbor_app::operations::ReferenceEdit::Untrack {
                    remote: stale.remote.clone(),
                    branch: stale.branch.clone(),
                    tip: stale.tip.clone(),
                },
            ));
        } else {
            self.refresh();
        }
    }

    /// A preflight refusal has no automatic retry. Keep unsaved edits in
    /// the conflict editor available for export until the user reloads.
    pub(crate) fn checkout_stopped(&mut self, stop: &arbor_app::operations::CheckoutObstruction) {
        if self.checkout.as_ref() != Some(&stop.repo) {
            return;
        }
        self.resolver_backup_stopped();
        let panel = NSAlert::new(mt());
        let title = format!("{} stopped before changing the checkout", stop.action);
        self.status.setStringValue(&ns(&title));
        panel.setMessageText(&ns(&title));
        let area = view(rect(0., 0., 590., 222.));
        fill(&area, &NSColor::windowBackgroundColor());
        let heading = match stop.count {
            1 => "Check this path before trying again".to_owned(),
            n if n > stop.paths.len() => {
                format!("Showing {} of {n} blocked paths", stop.paths.len())
            }
            n => format!("Check {n} paths before trying again"),
        };
        label(&area, &heading, rect(4., 192., 582., 25.), FIXED, 16., true);
        label(
            &area,
            "Git may replace ignored files. A parent folder may also be inaccessible.",
            rect(4., 165., 582., 22.),
            FIXED,
            13.,
            false,
        )
        .setTextColor(Some(&secondary_color()));
        let list = editor(
            &area,
            rect(4., 69., 582., 88.),
            FIXED,
            false,
            "Blocked paths relative to the checkout",
        );
        list.setString(&ns(&stop
            .paths
            .iter()
            .map(|p| p.display())
            .collect::<Vec<_>>()
            .join("\n")));
        label(
            &area,
            "Pause builds and save any local work outside this checkout.",
            rect(4., 36., 582., 23.),
            FIXED,
            13.,
            true,
        );
        label(
            &area,
            "Check tracked paths in Git. Move local files aside, refresh Changes and retry.",
            rect(4., 10., 582., 22.),
            FIXED,
            13.,
            false,
        );
        panel.setAccessoryView(Some(&area));
        panel.addButtonWithTitle(ns_string!("Close"));
        #[cfg(debug_assertions)]
        if self.probe {
            assert_eq!(stop.count, 1);
            panel.layout();
            if self.pick_fixture() {
                assert_eq!(self.ticks, 866);
                assert_eq!(stop.action, "Merge");
                assert_eq!(list.string().to_string(), "release.txt");
                self.capture_alert("merge-blocked", &panel);
            } else {
                assert_eq!(self.ticks, 332);
                assert_eq!(stop.action, "Continue");
                assert_eq!(list.string().to_string(), "build/retry.json");
                self.capture_view("rebase-blocked", &area);
            }
            recovery::probe_press(&panel, 0, "Close");
        }
        panel.runModal();
        if self.resolver.is_none() {
            self.refresh();
        }
    }
}
