//! Activity observations are tied to a publication receipt, independent of HEAD.
use super::*;
use arbor_app::operations::{PublicationCheck, RemoteObservation, SentRef};
use arbor_domain::{
    Oid, display_bytes,
    patch::{Comparison, Patch},
};

fn outcome(sent: &SentRef, obs: &RemoteObservation) -> &'static str {
    match obs.tip.as_ref() {
        Some(id) if id == &sent.proposed => "The remote matches the proposed object.",
        Some(id) if Some(id) == sent.previous.as_ref() => {
            "The remote currently points to the earlier object."
        }
        Some(_) => "The remote points to a different object.",
        None => "The remote did not advertise this ref. It may be missing or hidden.",
    }
}

fn current(obs: &RemoteObservation) -> &str {
    obs.tip.as_ref().map_or("Not advertised", Oid::full)
}

pub(super) fn append_record(text: &mut String, sent: &SentRef) {
    text.push_str(&format!(
        "\n\nRemote    {}\nTarget    {}\nExpected  {}\nProposed  {}",
        display_bytes(sent.remote.as_bytes()),
        display_bytes(sent.destination.as_bytes()),
        sent.previous.as_ref().map_or("Absent", Oid::full),
        sent.proposed.full()
    ));
    if let Some(obs) = &sent.observation {
        text.push_str(&format!(
            "\n\nChecked   {}\nObserved  {}\n\n{}\nThe original outcome is unchanged.",
            timestamp(obs.checked),
            current(obs),
            outcome(sent, obs)
        ));
    } else if sent.bound {
        text.push_str("\n\nVerify Remote checks the proposed object against the recorded destination, even if HEAD has moved.");
    } else {
        text.push_str("\n\nThis older operation has no saved address fingerprint. Check the destination manually.");
    }
}

fn details(check: &PublicationCheck, obs: Option<&RemoteObservation>) -> Retained<NSView> {
    let area = view(rect(0., 0., 740., 183.));
    fill(&area, &NSColor::windowBackgroundColor());
    let mut fields = vec![
        (
            "Destination",
            display_bytes(check.sent.destination.as_bytes()),
        ),
        ("Proposed", check.sent.proposed.full().to_string()),
        (
            "Expected before",
            check
                .sent
                .previous
                .as_ref()
                .map_or("Absent", Oid::full)
                .to_owned(),
        ),
        ("Remote", display_bytes(check.remote.as_bytes())),
        ("Push URL", display_bytes(check.url.as_bytes())),
    ];
    if let Some(obs) = obs {
        fields.insert(2, ("Observed", current(obs).to_owned()));
        fields.push(("Checked", timestamp(obs.checked)));
    } else {
        fields.push(("Address check", "Matches the saved push address".into()));
    }
    change_review::metadata(&area, 151., &fields);
    area
}

impl Window {
    fn selected_publication(&self) -> Option<(i64, &SentRef)> {
        let p = self.panel.as_ref()?;
        let Mode::Journal(log, false) = &p.mode else {
            return None;
        };
        if p.stale || p.list.table.selectedRow() != p.selected {
            return None;
        }
        let entry = log.entries.get(p.selected as usize)?;
        Some((entry.id, entry.sent.as_ref()?))
    }

    pub(super) fn confirm_remote_check(&mut self, check: PublicationCheck) {
        if self.selected_publication() != Some((check.operation, &check.sent)) {
            return;
        }
        let panel = NSAlert::new(mt());
        panel.setMessageText(&ns(&format!("Verify operation #{}?", check.operation)));
        panel.setInformativeText(ns_string!("Read this ref from the original push address. Git may request credentials. Activity saves the observation. The check leaves branches, tracking refs and files unchanged."));
        let area = details(&check, None);
        panel.setAccessoryView(Some(&area));
        panel.addButtonWithTitle(ns_string!("Cancel"));
        panel.addButtonWithTitle(ns_string!("Check Remote"));
        #[cfg(debug_assertions)]
        if self.publish_fixture() {
            panel.layout();
            self.capture_view("verify-publication", &area);
            if self.ticks == 790 {
                recovery::probe_press(&panel, 0, "Cancel");
            } else {
                recovery::probe_confirm(&panel, "Check Remote");
            }
        }
        let ok = panel.runModal() == 1001;
        if self.selected_publication() != Some((check.operation, &check.sent)) {
            return;
        }
        if ok && let Some(s) = self.snapshot.clone() {
            self.status
                .setStringValue(ns_string!("Reading the recorded remote ref…"));
            self.session
                .request(Query::CheckPublication(s, Box::new(check)));
        } else {
            self.status
                .setStringValue(ns_string!("Check cancelled. No remote request sent."));
        }
    }

    pub(super) fn remote_observation(&mut self, check: PublicationCheck, obs: RemoteObservation) {
        let show = self.selected_publication() == Some((check.operation, &check.sent));
        let (Some(p), Some(s)) = (&mut self.panel, self.snapshot.clone()) else {
            return;
        };
        let Mode::Journal(log, false) = &mut p.mode else {
            return;
        };
        let Some(sent) = log
            .entries
            .iter_mut()
            .find(|e| e.id == check.operation)
            .and_then(|e| e.sent.as_mut())
        else {
            return;
        };
        if sent != &check.sent {
            return;
        }
        sent.observation = Some(obs.clone());
        if !show {
            return;
        }
        p.selected = -2;
        p.update(&s);
        let panel = NSAlert::new(mt());
        panel.setMessageText(&ns(outcome(&check.sent, &obs)));
        let compare = check.sent.destination.starts_with("refs/heads/")
            && obs
                .tip
                .as_ref()
                .is_some_and(|id| id != &check.sent.proposed);
        let message = if compare {
            "Compare the proposed commit with the observed commit using local objects. Fetch first if the new commit is unavailable. This check cannot establish who changed the remote."
        } else {
            "This check describes the remote at the time shown. It cannot establish who changed it. Arbor has not retried the operation."
        };
        panel.setInformativeText(&ns(message));
        let area = details(&check, Some(&obs));
        panel.setAccessoryView(Some(&area));
        panel.addButtonWithTitle(ns_string!("Close"));
        if compare {
            panel.addButtonWithTitle(ns_string!("Compare"));
        }
        #[cfg(debug_assertions)]
        if self.publish_fixture() {
            assert!(compare && obs.version == 1);
            panel.layout();
            self.capture_view("remote-moved", &area);
            recovery::probe_confirm(&panel, "Compare");
        }
        if panel.runModal() == 1001
            && compare
            && let Some(target) = obs.tip
        {
            self.session.request(Query::Preview(
                s.repo.clone(),
                Comparison::Commit {
                    target,
                    parent: Some(check.sent.proposed),
                },
            ));
        }
    }

    pub(super) fn publication_comparison(&mut self, patch: &Patch) {
        let Some((_, sent)) = self.selected_publication() else {
            return;
        };
        let Some(target) = sent.observation.as_ref().and_then(|o| o.tip.as_ref()) else {
            return;
        };
        if !matches!(&patch.comparison,Comparison::Commit{target:t,parent:Some(p)} if t==target && p==&sent.proposed)
        {
            return;
        }
        let panel = NSAlert::new(mt());
        panel.setMessageText(ns_string!("Proposed commit → observed remote commit"));
        panel.setInformativeText(&ns(&format!(
            "{} → {}",
            sent.proposed.short(),
            target.short()
        )));
        let area = view(rect(0., 0., 740., 360.));
        let text = patch_editor(
            &area,
            area.bounds(),
            WIDE | TALL,
            "Changes since the proposed update",
        );
        diff::Document::default().paint(&text, patch);
        panel.setAccessoryView(Some(&area));
        panel.addButtonWithTitle(ns_string!("Close"));
        #[cfg(debug_assertions)]
        if self.publish_fixture() {
            assert!(patch.text().contains("delay = base"));
            panel.layout();
            self.capture_view("remote-comparison", &area);
            recovery::probe_press(&panel, 0, "Close");
            self.ticks = 792;
        }
        panel.runModal();
    }
}
