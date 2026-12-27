//! Local reference reviews stay pinned to the checkout that provided them.
use super::*;
use arbor_app::operations::{Action, BranchReview, ReferenceEdit, TagReview};
use arbor_domain::{Head, display_bytes};
use change_review::metadata;

fn review_panel(
    title: &str,
    description: &str,
    height: f64,
) -> (Retained<NSAlert>, Retained<NSView>) {
    let panel = NSAlert::new(mt());
    panel.setMessageText(&ns(title));
    panel.setInformativeText(&ns(description));
    let area = view(rect(0., 0., 740., height));
    fill(&area, &NSColor::windowBackgroundColor());
    panel.setAccessoryView(Some(&area));
    panel.addButtonWithTitle(ns_string!("Cancel"));
    (panel, area)
}

fn option(panel: &NSAlert, title: &str, issue: Option<&str>) {
    let item = panel.addButtonWithTitle(&ns(title));
    if let Some(reason) = issue {
        item.setEnabled(false);
        item.setToolTip(Some(&ns(reason)));
        item.setAccessibilityHelp(Some(&ns(reason)));
    }
}

impl Window {
    pub fn branch_inspector(&mut self, s: Arc<Snapshot>, b: Box<BranchReview>) {
        if !self.review_current(&s, BRANCHES) {
            return;
        }
        let name = display_bytes(b.name.as_bytes());
        let (panel, area) = review_panel(
            "Local branch",
            "Rename preserves the tracking settings. Deletion keeps the tip in a recovery ref that mirror pushes may export. Neither action changes the remote.",
            246.,
        );
        let base = b.base.as_ref();
        let upstream = b.upstream.as_deref().map(display_bytes).unwrap_or_else(|| {
            if b.tracking_missing {
                "Unavailable"
            } else {
                "None"
            }
            .to_string()
        });
        let tracking = if b.tracking_missing {
            "Missing upstream"
        } else if b.upstream.is_none() {
            "No upstream"
        } else if b.merged_upstream {
            "Contains this tip"
        } else {
            "Does not contain this tip"
        };
        let owner = b
            .owner
            .as_ref()
            .map(|path| display_bytes(path.as_os_str().as_encoded_bytes()))
            .unwrap_or_else(|| "Not checked out".into());
        metadata(
            &area,
            214.,
            &[
                ("Branch", name.clone()),
                ("Tip", b.tip.full().to_string()),
                (
                    "Current HEAD",
                    base.and_then(Head::oid)
                        .map_or("No commit", |id| id.full())
                        .into(),
                ),
                (
                    "Compare with",
                    base.map_or_else(|| "Unavailable".into(), Head::label),
                ),
                (
                    "Merge status",
                    if b.merged {
                        "Merged into current HEAD"
                    } else {
                        "Not merged into current HEAD"
                    }
                    .into(),
                ),
                ("Worktree", owner),
                ("Upstream", upstream),
                (
                    "Upstream tip",
                    b.upstream_tip.as_ref().map_or("—", |id| id.full()).into(),
                ),
                ("Last known state", tracking.into()),
            ],
        );
        let why = b.delete_issue();
        let note = label(
            &area,
            why.unwrap_or("This branch can be deleted locally."),
            rect(12., 7., 716., 24.),
            WIDE,
            13.,
            true,
        );
        if why.is_none() {
            note.setTextColor(Some(&secondary_color()));
        }
        option(&panel, "Rename…", b.rename_issue());
        option(&panel, "Delete Branch", why);
        #[cfg(debug_assertions)]
        if self.ref_fixture() {
            panel.layout();
            let buttons = panel.buttons();
            let occupied = self.ticks == 801;
            assert_eq!(buttons.objectAtIndex(1).isEnabled(), !occupied);
            assert_eq!(buttons.objectAtIndex(2).isEnabled(), !occupied);
            if occupied {
                assert!(b.owner.as_ref().unwrap().ends_with("atlas-docs"));
                self.capture_view("branch-occupied", &area);
                recovery::probe_press(&panel, 0, "Cancel");
            } else {
                assert_eq!(self.ticks, 802);
                assert_eq!(b.upstream_tip.as_ref(), Some(&b.tip));
                self.capture_view("branch-delete", &area);
                recovery::probe_press(&panel, 2, "Delete Branch");
            }
        }
        let choice = panel.runModal();
        if !self.review_current(&s, BRANCHES) {
            return;
        }
        let edit = match choice {
            1001 if b.rename_issue().is_none() => {
                let Some(new) = prompt("Rename local branch", &name, "New name", "Rename") else {
                    return;
                };
                if !self.review_current(&s, BRANCHES) {
                    return;
                }
                ReferenceEdit::Rename(b, new)
            }
            1002 if b.delete_issue().is_none() => ReferenceEdit::Delete(b),
            _ => return,
        };
        self.submit(Action::Reference(edit))
    }

    pub fn tag_inspector(&mut self, s: Arc<Snapshot>, tag: TagReview) {
        if !self.review_current(&s, TAGS) {
            return;
        }
        let annotated = tag.annotation.is_some();
        let title = if annotated {
            "Annotated tag"
        } else {
            "Lightweight tag"
        };
        let (panel, area) = review_panel(
            title,
            "Publish requires separate confirmation. Delete Tag removes only the local tag. A recovery ref keeps the exact object and may be exported by mirror pushes.",
            if annotated { 344. } else { 110. },
        );
        let mut fields = vec![
            ("Tag", display_bytes(tag.name.as_bytes())),
            ("Object", tag.object.full().into()),
            ("Target", tag.target.full().into()),
            ("Target type", tag.kind.clone()),
        ];
        if let Some(message) = &tag.annotation {
            fields.extend([
                ("Recorded name", tag.embedded_name.clone()),
                ("Tagger", tag.tagger.clone()),
                ("Created", tag.created.clone()),
            ]);
            label(
                &area,
                "Annotation",
                rect(12., 151., 160., 23.),
                TOP,
                13.,
                true,
            );
            let note = label(
                &area,
                "Signature verification unavailable",
                rect(146., 151., 525., 23.),
                TOP,
                13.,
                false,
            );
            note.setTextColor(Some(&secondary_color()));
            let body = editor(
                &area,
                rect(10., 9., 720., 136.),
                TALL | WIDE,
                false,
                "Tag annotation",
            );
            body.setString(&ns(message));
            body.scrollRangeToVisible(NSRange::new(0, 0));
        }
        metadata(&area, if annotated { 313. } else { 80. }, &fields);
        let commit = tag.kind == "commit";
        option(
            &panel,
            "View Target",
            (!commit).then_some("Only commit targets have a commit message."),
        );
        option(&panel, "Publish…", None);
        option(&panel, "Delete Tag", None);
        #[cfg(debug_assertions)]
        if self.ref_fixture() {
            assert_eq!(self.ticks, 803);
            assert!(
                tag.annotation
                    .as_ref()
                    .unwrap()
                    .contains("Expose the initial delay")
            );
            assert_ne!(tag.object, tag.target);
            panel.layout();
            self.capture_view("tag-annotation", &area);
            recovery::probe_press(&panel, 3, "Delete Tag");
        }
        let choice = panel.runModal();
        if !self.review_current(&s, TAGS) {
            return;
        }
        match choice {
            1001 if commit => self
                .session
                .request(Query::StoredMessage(s.repo.clone(), tag.target)),
            1002 => self
                .session
                .request(Query::PushHosts(s, tag.name, tag.object)),
            1003 => self.submit(Action::Reference(ReferenceEdit::Untag(
                tag.name, tag.object,
            ))),
            _ => {}
        }
    }
}

#[cfg(debug_assertions)]
impl Window {
    pub fn ref_fixture(&self) -> bool {
        self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|s| s == "--ref-probe")
    }
    pub fn ref_probe(&mut self) {
        assert!(
            self.probe_start.elapsed().as_secs() < 25,
            "Reference probe stalled at {}",
            self.ticks
        );
        use arbor_app::Slot;
        self.selection_changed();
        if self.ticks < 800
            || [
                Slot::Inventory,
                Slot::Status,
                Slot::Write,
                Slot::Detail,
                Slot::Draft,
            ]
            .iter()
            .any(|slot| self.session.pending(*slot))
        {
            return;
        }
        let Some(s) = self.snapshot.clone() else {
            return;
        };
        match self.ticks {
            800 => self
                .session
                .request(Query::InspectBranch(s, "ops/docs".into())),
            801 => self
                .session
                .request(Query::InspectBranch(s, "feature/retry".into())),
            802 => {
                assert!(!s.refs.iter().any(|r| r.name == b"refs/heads/feature/retry"));
                self.session.request(Query::InspectTag(s, "v1.2.0".into()));
            }
            803 => {
                assert!(!s.refs.iter().any(|r| r.name == b"refs/tags/v1.2.0"));
                self.stop_probe();
            }
            _ => return,
        }
        self.ticks += 1;
    }
}
