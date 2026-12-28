//! A history selection can change while Git reads the patch. Only offer the
//! action while both the selection and the approved destination still match.
use super::*;
use arbor_app::operations::{
    Action, ChangeKind, ChangeReview, Integration, IntegrationForecast, MergeReview,
};

pub(super) fn metadata(area: &NSView, top: f64, fields: &[(&str, String)]) {
    for (i, (name, value)) in fields.iter().enumerate() {
        let y = top - i as f64 * 22.;
        label(area, name, rect(12., y, 136., 21.), TOP, 13., true);
        let field = label(
            area,
            value,
            rect(146., y, 581., 21.),
            TOP | WIDE,
            13.,
            false,
        );
        if matches!(i, 1 | 2) || *name == "Merge base" {
            field.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(13., 0.)))
        }
        field.setSelectable(true);
        field.setToolTip(Some(&ns(value)));
        field.setAccessibilityLabel(Some(&ns(name)));
    }
}

fn prediction(f: &IntegrationForecast) -> String {
    if let Some(first) = f.conflicts.first() {
        return match f.conflicts.len() {
            1 => format!("One predicted conflict    ·    {}", first.display()),
            n => format!(
                "{n} predicted conflicts    ·    {} and {} more",
                first.display(),
                n - 1
            ),
        };
    }
    let noun = if f.changed_paths == 1 {
        "path"
    } else {
        "paths"
    };
    format!(
        "No conflicts predicted    ·    {} changed {noun}    ·    Result tree {}",
        f.changed_paths,
        f.tree.short()
    )
}

fn forecast_label(area: &NSView, y: f64, f: &IntegrationForecast, title: &str) {
    let note = label(area, title, rect(12., y, 716., 22.), WIDE, 13., true);
    let text = if f.conflicts.is_empty() {
        note.setTextColor(Some(&action_color()));
        format!("Predicted tree {}", f.tree.full())
    } else {
        note.setTextColor(Some(&remove_color()));
        f.conflicts
            .iter()
            .take(20)
            .map(|p| p.display())
            .collect::<Vec<_>>()
            .join("\n")
    };
    note.setToolTip(Some(&ns(&text)));
    note.setAccessibilityHelp(Some(&ns(&text)));
    note.setSelectable(true);
}

impl Window {
    pub(super) fn present_merge(&mut self, s: Arc<Snapshot>, review: Arc<MergeReview>) {
        use std::fmt::Write;
        let draft = self.work.merge_record.take();
        let current = |w: &Self| {
            w.allowed(MERGE)
                && w.snapshot.as_ref().is_some_and(|now| Arc::ptr_eq(now, &s))
                && s.status.head.as_ref() == Some(&review.destination)
        };
        if !current(self) {
            return;
        }
        let Some(tip) = review.destination.oid() else {
            return;
        };
        let branch = review.destination.label();
        let panel = NSAlert::new(mt());
        panel.setMessageText(&ns(&format!(
            "Merge {} into {branch}?",
            review.target.short()
        )));
        let policy = if tip == &review.base {
            "A fast-forward is possible. Merge will create a two-parent commit."
        } else {
            "The histories diverged. Git will create a two-parent commit or stop for resolution."
        };
        panel.setInformativeText(&ns(&format!(
            "{policy} Mirror pushes may export the local recovery ref."
        )));
        let area = view(rect(0., 0., 740., 383.));
        fill(&area, &NSColor::windowBackgroundColor());
        let heading = label(
            &area,
            &review.message,
            rect(12., 349., 716., 25.),
            TOP | WIDE,
            16.,
            true,
        );
        heading.setToolTip(Some(&ns(&review.message)));
        heading.setSelectable(true);
        metadata(
            &area,
            324.,
            &[
                ("Into branch", branch),
                ("Current tip", tip.full().to_owned()),
                ("Incoming", review.target.full().to_owned()),
                ("Merge base", review.base.full().to_owned()),
            ],
        );
        let f = &review.forecast;
        forecast_label(&area, 233., f, &prediction(f));
        let mut text = String::new();
        if review.message.contains('\n') {
            writeln!(text, "Merge message\n{}\n", review.message).unwrap();
        }
        for path in f.conflicts.iter().take(500) {
            writeln!(text, "Conflict     {}", path.display()).unwrap();
        }
        if f.conflicts.len() > 500 {
            writeln!(
                text,
                "Showing 500 of {} possible conflicts.",
                f.conflicts.len()
            )
            .unwrap();
        }
        if !text.is_empty() {
            text.push('\n');
        }
        for (path, both) in &review.sample {
            let group = if *both { "Both" } else { "Incoming" };
            writeln!(text, "{group:13}{}", path.display()).unwrap();
        }
        if review.incoming > review.sample.len() {
            writeln!(
                text,
                "Showing the first {} incoming paths.",
                review.sample.len()
            )
            .unwrap();
        }
        if text.is_empty() {
            text.push_str("No incoming file changes. The merge still joins both histories.");
        }
        let listing = editor(
            &area,
            rect(10., 40., 720., 185.),
            WIDE | TALL,
            false,
            "Predicted conflicts and incoming changes",
        );
        listing.setBackgroundColor(&canvas_color());
        listing.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(13., 0.)));
        listing.setString(&ns(&text));
        let noun = if review.incoming == 1 {
            "path"
        } else {
            "paths"
        };
        let footer = format!(
            "{} incoming {noun}    ·    {} edited on both sides    ·    Git checks again during the merge.",
            review.incoming, review.overlap
        );
        label(&area, &footer, rect(12., 7., 716., 22.), WIDE, 12., false)
            .setTextColor(Some(&secondary_color()));
        panel.setAccessoryView(Some(&area));
        panel.addButtonWithTitle(ns_string!("Cancel"));
        panel.addButtonWithTitle(ns_string!("Merge"));
        #[cfg(debug_assertions)]
        if self.pick_fixture() {
            assert!(matches!(self.ticks, 864..=868));
            assert_ne!(tip, &review.base);
            panel.layout();
            if self.ticks == 864 {
                assert_eq!(review.overlap, 1);
                assert_eq!(f.conflicts.len(), 1);
                assert!(text.contains("docs/retry.md") && text.contains("src/http/retry.rs"));
                self.capture_view("merge-conflicts", &area);
            } else {
                assert!(
                    f.conflicts.is_empty() && f.changed_paths == 1 && text.contains("release.txt")
                );
                self.capture_view("merge-forecast", &area);
            }
            if self.ticks < 866 {
                recovery::probe_press(&panel, 0, "Cancel");
            } else {
                assert_eq!(f.added.len(), 1);
                assert_eq!(f.added[0].bytes(), b"release.txt");
                if self.ticks == 866 {
                    // The ignored output arrives after the preview, before approval.
                    std::fs::write(
                        s.repo.root.canonical.join("release.txt"),
                        b"Private notes
",
                    )
                    .unwrap();
                }
                recovery::probe_confirm(&panel, "Merge");
            }
        }
        #[cfg(debug_assertions)]
        if self.probe && message::fixture() {
            assert!(matches!(self.ticks, 1230 | 1234));
            if self.ticks == 1230 {
                recovery::probe_press(&panel, 0, "Cancel")
            } else {
                recovery::probe_confirm(&panel, "Merge")
            }
        }
        if panel.runModal() == 1001 && current(self) {
            self.submit_reviewed(Action::Integrate(Integration::Merge(review)), draft);
        }
    }

    pub fn continue_change(&mut self, s: &Snapshot) {
        let (Some(source), Some(head), Some(prepared)) =
            (&s.sequence_commit, &s.status.head, &s.prepared_message)
        else {
            return;
        };
        let Some(tip) = head.oid() else { return };
        let verb = if s.operation == arbor_domain::Operation::CherryPick {
            "cherry-pick"
        } else {
            "revert"
        };
        let panel = NSAlert::new(mt());
        panel.setMessageText(&ns(&format!("Continue {verb} on {}?", head.label())));
        panel.setInformativeText(ns_string!("Git will commit the staged result using the message below, subject to hooks and signing. Remaining unstaged edits stay out of the commit."));
        let area = view(rect(0., 0., 740., 361.));
        fill(&area, &NSColor::windowBackgroundColor());
        label(
            &area,
            &format!("Continue {verb}"),
            rect(12., 326., 710., 25.),
            TOP | WIDE,
            16.,
            true,
        );
        metadata(
            &area,
            300.,
            &[
                ("Branch", head.label()),
                ("Source", source.full().to_owned()),
                ("Current tip", tip.full().to_owned()),
            ],
        );
        let mut paths = String::new();
        let mut n = 0;
        for change in s
            .status
            .changes
            .iter()
            .filter(|c| c.side == arbor_domain::Side::Staged)
        {
            n += 1;
            if let Some(old) = &change.original {
                paths.push_str(&format!("{} → ", old.display()));
            }
            paths.push_str(&change.path.display());
            paths.push('\n');
        }
        let prepared = arbor_app::message::prepared_text(prepared);
        let message = prepared
            .lines()
            .map(|line| arbor_domain::display_bytes(line.as_bytes()))
            .collect::<Vec<_>>()
            .join("\n");
        for (x, title, text) in [
            (10., format!("Staged changes    ·    {n}"), &paths),
            (375., "Prepared message".into(), &message),
        ] {
            let heading = label(&area, &title, rect(x + 2., 222., 350., 23.), TOP, 13., true);
            heading.setTextColor(Some(&action_color()));
            let body = editor(&area, rect(x, 10., 354., 208.), TALL, false, &title);
            body.setString(&ns(text));
            body.scrollRangeToVisible(NSRange::new(0, 0));
        }
        panel.setAccessoryView(Some(&area));
        panel.addButtonWithTitle(ns_string!("Cancel"));
        panel.addButtonWithTitle(ns_string!("Continue"));
        #[cfg(debug_assertions)]
        if self.pick_fixture() {
            assert_eq!(self.ticks, 862);
            assert!(message.contains("Document retries") && paths.contains("src/http/retry.rs"));
            panel.layout();
            self.capture_view("pick-continue", &area);
            recovery::probe_confirm(&panel, "Continue");
        }
        if panel.runModal() == 1001 && self.allowed(CONTINUE) && self.snapshot.as_deref() == Some(s)
        {
            self.submit(Action::Integrate(Integration::Continue))
        }
    }

    pub fn request_change_review(&mut self, tag: isize, snapshot: Arc<Snapshot>) {
        if !self.allowed(tag) {
            return;
        }
        let Some(source) = self.history_target() else {
            return;
        };
        let kind = if tag == PICK {
            ChangeKind::Pick
        } else {
            ChangeKind::Revert
        };
        self.session
            .request(Query::ChangeReview(snapshot, kind, source.id.clone()))
    }

    fn reviewing_change(&self, s: &Snapshot, review: &ChangeReview) -> bool {
        let action = if review.kind == ChangeKind::Pick {
            PICK
        } else {
            REVERT
        };
        self.snapshot.as_deref() == Some(s)
            && self.allowed(action)
            && s.status.head.as_ref() == Some(&review.destination)
            && self
                .history_target()
                .is_some_and(|c| c.id == review.source.id && c.parents == review.source.parents)
    }

    pub fn present_change(&mut self, s: Arc<Snapshot>, review: Arc<ChangeReview>) {
        if !self.reviewing_change(&s, &review) {
            return;
        }
        let Some(identity) = &s.identity else { return };
        let Some(tip) = review.destination.oid() else {
            return;
        };
        let branch = review.destination.label();
        let verb = review.kind.title();
        let pick = review.kind == ChangeKind::Pick;
        let source = &review.source;
        let patch = &review.patch;
        let panel = NSAlert::new(mt());
        panel.setMessageText(&ns(&format!("{verb} {} on {branch}?", source.id.short())));
        let f = &review.forecast;
        let no_revert = !pick && f.unchanged();
        let effect = if no_revert {
            "The inverse change would leave this branch unchanged. Arbor will not start a revert."
        } else if pick && f.unchanged() {
            "This change is empty here. Git can stop for an explicit Skip or Abort."
        } else if pick {
            "Git will apply the original changes as one new commit with the original author."
        } else {
            "Git will create a new commit with the inverse changes. Earlier commits stay in history."
        };
        if no_revert {
            panel.setInformativeText(&ns(effect));
        } else {
            let warning = if patch.limitation.is_some() {
                "Preview incomplete. Inspect all changes in Git first."
            } else {
                "Conflicts can pause the operation."
            };
            panel.setInformativeText(&ns(&format!(
                "{effect} {warning} Mirror pushes may export the local recovery ref."
            )));
        }
        let area = view(rect(0., 0., 740., 392.));
        fill(&area, &NSColor::windowBackgroundColor());
        let heading = source
            .message
            .lines()
            .next()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or("Untitled commit");
        let target = label(
            &area,
            &format!("{verb}   →   {branch}"),
            rect(459., 358., 268., 25.),
            TOP | RIGHT,
            13.,
            true,
        );
        target.setAlignment(NSTextAlignment::Right);
        target.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        target.setToolTip(Some(&ns(&branch)));
        target.setTextColor(Some(&action_color()));
        let title = label(
            &area,
            heading,
            rect(12., 358., 431., 25.),
            TOP | WIDE,
            16.,
            true,
        );
        title.setToolTip(Some(&ns(&source.message)));
        title.setSelectable(true);
        let signature = if identity.signing_enabled() {
            "Signing enabled"
        } else {
            "Signing off"
        };
        let fields = [
            ("Original author", source.author.clone()),
            ("Source", source.id.full().to_owned()),
            ("Destination", tip.full().to_owned()),
            (
                "Committer",
                format!("{}   ·   {signature}", identity.committer),
            ),
        ];
        metadata(&area, 333., &fields);
        let parent = source
            .parents
            .first()
            .map_or("Empty tree", arbor_domain::Oid::short);
        let summary = if pick {
            format!("Original patch    {parent} → {}", source.id.short())
        } else {
            format!("Inverse patch    {} → {parent}", source.id.short())
        };
        let banner = label(
            &area,
            &summary,
            rect(12., 235., 508., 23.),
            TOP | WIDE,
            13.,
            true,
        );
        banner.setTextColor(Some(&action_color()));
        let counts = label(
            &area,
            &if patch.limitation.is_some() {
                "Partial preview".to_string()
            } else {
                format!("+{}    −{}", patch.added, patch.deleted)
            },
            rect(524., 235., 198., 23.),
            TOP | RIGHT,
            13.,
            true,
        );
        counts.setAlignment(NSTextAlignment::Right);
        let editor = patch_editor(&area, rect(0., 31., 740., 199.), WIDE | TALL, &summary);
        diff::Document::default().paint(&editor, patch);
        let forecast = if no_revert {
            "No changes to revert    ·    The destination already matches the result.".to_string()
        } else if f.unchanged() {
            "Empty cherry-pick    ·    No file changes predicted.".to_string()
        } else {
            prediction(f)
        };
        forecast_label(&area, 5., f, &forecast);
        panel.setAccessoryView(Some(&area));
        if no_revert {
            panel.addButtonWithTitle(ns_string!("Close"));
        } else {
            panel.addButtonWithTitle(ns_string!("Cancel"));
            panel.addButtonWithTitle(&ns(verb));
        }
        #[cfg(debug_assertions)]
        if self.pick_fixture() {
            self.inspect_change(&review, &panel, &area);
        }
        if panel.runModal() == 1001 && !no_revert && self.reviewing_change(&s, &review) {
            self.submit(Action::Integrate(Integration::Apply(review)))
        }
    }
}

#[cfg(debug_assertions)]
impl Window {
    pub fn pick_fixture(&self) -> bool {
        self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|s| s == "--pick-probe")
    }
    fn inspect_change(&self, review: &ChangeReview, panel: &NSAlert, area: &NSView) {
        let text = review.patch.text();
        assert_eq!(review.source.author, "Casey Park <casey@example.invalid>");
        assert_eq!(review.destination.label(), "main");
        assert_eq!(review.source.id.full().len(), 64);
        if self.ticks == 870 {
            assert_eq!(review.kind, ChangeKind::Revert);
            assert!(review.forecast.unchanged());
            assert_eq!(panel.buttons().count(), 1);
            panel.layout();
            self.capture_view("revert-unchanged", area);
            recovery::probe_press(panel, 0, "Close");
            return;
        }
        if self.ticks == 860 {
            assert!(
                review
                    .forecast
                    .conflicts
                    .iter()
                    .any(|p| p.bytes() == b"src/http/retry.rs")
            );
        } else {
            assert!(review.forecast.conflicts.is_empty() && !review.forecast.unchanged());
        }
        let (name, index) = match self.ticks {
            854 | 855 => {
                assert_eq!(review.kind, ChangeKind::Pick);
                assert!(text.contains("+delay = min") && text.contains("-delay = base"));
                ("cherry-pick", usize::from(self.ticks == 855))
            }
            856 => {
                assert_eq!(review.kind, ChangeKind::Revert);
                assert!(text.contains("-delay = min") && text.contains("+delay = base"));
                ("revert", 1)
            }
            860 => {
                assert!(text.contains("+delay = bounded_retry"));
                ("pick-conflicting", 1)
            }
            _ => panic!("A stale selection must not present a review"),
        };
        panel.layout();
        self.capture_view(name, area);
        recovery::probe_press(
            panel,
            index,
            if index == 0 {
                "Cancel"
            } else {
                review.kind.title()
            },
        );
    }
    fn request_fixture_merge(&mut self, s: Arc<Snapshot>) {
        let (branch, message) = if self.ticks == 863 {
            (
                "release/alternate",
                "Merge alternate retry policy into main",
            )
        } else {
            ("release/notes", "Merge release notes into main")
        };
        let name = format!("refs/heads/{branch}");
        let target = s
            .refs
            .iter()
            .find(|r| r.name == name.as_bytes())
            .unwrap()
            .tip
            .clone();
        assert!(self.allowed(MERGE) && !s.repo.root.canonical.join("release.txt").exists());
        self.session
            .request(Query::MergeReview(s, target, message.into()));
    }
    pub fn pick_probe(&mut self) {
        use arbor_app::Slot;
        assert!(
            self.probe_start.elapsed().as_secs() < 35,
            "Pick probe stalled at {}",
            self.ticks
        );
        if self.resolver.is_none() {
            self.selection_changed();
        }
        if self.ticks < 850
            || [
                Slot::History,
                Slot::Detail,
                Slot::CommitInfo,
                Slot::Status,
                Slot::Inventory,
                Slot::Write,
                Slot::Draft,
            ]
            .iter()
            .any(|s| self.session.pending(*s))
        {
            return;
        }
        let Some(s) = self.snapshot.clone() else {
            return;
        };
        let list = &self.files.as_ref().unwrap().table;
        match self.ticks {
            850 => self.open_scope(Scope::Named(b"refs/heads/fix/retry-cap".to_vec()), s),
            851 => {
                assert_eq!(self.work.history_data.len(), 3);
                assert!(self.allowed(PICK) && self.allowed(REVERT));
                self.command(PICK);
                self.files.as_ref().unwrap().select(1);
            }
            852 => {
                assert_eq!(list.selectedRow(), 1);
                assert_eq!(self.history_target().unwrap().subject, "Cap retry delays");
                assert!(self.work.committed.is_none());
            }
            853 | 854 => {
                assert!(self.work.committed.is_none());
                assert_eq!(s.status.head.as_ref().unwrap().label(), "main");
                self.command(PICK);
            }
            855 => {
                assert_eq!(self.work.scope, Scope::Current);
                let current = self.history_target().unwrap();
                assert_eq!(Some(&current.id), self.work.committed.as_ref());
                assert_eq!(current.subject, "Cap retry delays");
                self.command(REVERT);
            }
            856 => {
                let current = self.history_target().unwrap();
                assert!(current.subject.starts_with("Revert"));
                assert_eq!(Some(&current.id), self.work.committed.as_ref());
                self.command(BACK);
            }
            857 => {
                assert_eq!(self.history_target().unwrap().subject, "Cap retry delays");
                self.command(REVERT);
                self.ticks = 870;
                return;
            }
            870 => {
                self.command(BACK);
                self.ticks = 858;
                return;
            }
            858 => {
                assert_eq!(
                    self.work.scope,
                    Scope::Named(b"refs/heads/fix/retry-cap".to_vec())
                );
                assert_eq!(self.history_target().unwrap().subject, "Cap retry delays");
                eprintln!(
                    "Verified selection changes, Cancel, native Cherry-pick, Revert, exact result navigation and Back."
                );
                self.files.as_ref().unwrap().select(0);
            }
            859 => {
                assert_eq!(self.history_target().unwrap().subject, "Document retries");
                self.command(PICK);
            }
            860 => {
                assert!(!self.work.history && !self.allowed(CONTINUE));
                assert_eq!(s.operation, arbor_domain::Operation::CherryPick);
                assert!(self.allowed(RESOLVE));
                self.command(RESOLVE);
            }
            861 => self.resolve_pick_probe(),
            862 => {
                assert_eq!(s.operation, arbor_domain::Operation::CherryPick);
                assert!(self.allowed(CONTINUE));
                self.command(CONTINUE);
            }
            863 => {
                assert_eq!(s.operation, arbor_domain::Operation::Idle);
                assert!(s.status.changes.is_empty());
                assert_eq!(
                    self.work.committed.as_ref(),
                    s.status.head.as_ref().and_then(arbor_domain::Head::oid)
                );
                self.request_fixture_merge(s);
            }
            864 | 865 => self.request_fixture_merge(s),
            866 => {
                assert_eq!(s.operation, arbor_domain::Operation::Idle);
                let file = s.repo.root.canonical.join("release.txt");
                assert_eq!(
                    std::fs::read(&file).unwrap(),
                    b"Private notes
"
                );
                std::fs::rename(
                    file,
                    s.repo.root.canonical.parent().unwrap().join("saved-notes"),
                )
                .unwrap();
                self.refresh();
            }
            867 => self.request_fixture_merge(s),
            868 => {
                assert_eq!(s.operation, arbor_domain::Operation::Idle);
                assert!(
                    s.status.changes.is_empty()
                        && s.repo.root.canonical.join("release.txt").is_file()
                );
                self.stop_probe();
                return;
            }
            _ => unreachable!(),
        }
        self.ticks += 1;
    }
}
