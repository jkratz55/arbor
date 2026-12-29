use super::*;
use arbor_app::operations::{Action, Archive, CopyAccess, UnrecordedRef};
mod copies;
#[cfg(debug_assertions)]
mod probe;
pub const RECOVERY: isize = 76;
impl Window {
    pub fn restore_stash(&mut self, operation: i64, object: arbor_domain::Oid) {
        let alert = NSAlert::new(mt());
        alert.setMessageText(ns_string!("Restore this stash to the shared list?"));
        alert.setInformativeText(&ns(&format!(
            "Drop stash   ·   #{operation}\n{}\n\nThe original stash will appear first in all worktrees. Its saved index and any untracked files stay inside the stash. Your current files and staging area will stay as they are. The recovery ref keeps its original expiry.",
            object.full())));
        alert.addButtonWithTitle(ns_string!("Cancel"));
        alert.addButtonWithTitle(ns_string!("Restore Stash"));
        #[cfg(debug_assertions)]
        if self.probe && self.ticks == 554 {
            probe_confirm(&alert, "Restore Stash");
        }
        if alert.runModal() == 1001 {
            if self.panel.is_some() {
                self.end_panel();
            }
            self.submit(Action::RestoreStash { operation, object });
        }
    }

    pub(crate) fn review_protection(
        &mut self,
        s: Arc<Snapshot>,
        source: UnrecordedRef,
        subject: &str,
    ) {
        let current = |w: &Self| {
            w.snapshot.as_ref() == Some(&s)
                && w.checkout.as_ref() == Some(&s.repo)
                && w.stale_banner.is_none()
                && !w.session.pending(arbor_app::Slot::Write)
        };
        if !current(self) {
            self.status
                .setStringValue(ns_string!("Checkout changed. Refresh and reopen Recovery."));
            return;
        }
        let (panel, field) = prompt_panel(
            "Preserve this commit on a new branch?",
            "Arbor has no record of creating this shared ref. Check the commit before continuing. The original ref and notice will remain. Your branch, files and staging area stay as they are.",
            "recovery/previous-tip",
            "Create Branch",
        );
        let area = view(rect(0., 0., 660., 199.));
        fill(&area, &NSColor::windowBackgroundColor());
        for (key, value, y) in [
            ("Shared ref", source.name.as_str(), 166.),
            ("Commit", source.object.full(), 137.),
        ] {
            label(&area, key, rect(8., y, 92., 21.), TOP, 13., true)
                .setTextColor(Some(&secondary_color()));
            let text = label(
                &area,
                value,
                rect(103., y, 550., 21.),
                TOP | WIDE,
                13.,
                false,
            );
            text.setSelectable(true);
            text.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(13., 0.)));
            text.setAccessibilityLabel(Some(&ns(key)));
        }
        let summary = editor(
            &area,
            rect(8., 78., 644., 52.),
            WIDE | TALL,
            false,
            "Commit subject",
        );
        summary.setString(&ns(if subject.is_empty() {
            "(No subject)"
        } else {
            subject
        }));
        summary.setFont(Some(&NSFont::systemFontOfSize(14.)));
        summary.scrollRangeToVisible(NSRange::new(0, 0));
        label(
            &area,
            "New local branch",
            rect(8., 47., 630., 21.),
            WIDE,
            13.,
            true,
        );
        panel.setAccessoryView(None);
        field.setAccessibilityLabel(Some(ns_string!("New local branch")));
        place(&area, &field, rect(8., 10., 644., 30.), WIDE);
        panel.setAccessoryView(Some(&area));
        panel.window().setInitialFirstResponder(Some(&field));
        #[cfg(debug_assertions)]
        if self.discard_fixture() {
            assert!(matches!(self.ticks, 889 | 891));
            assert_eq!(source.name, "refs/arbor/recovery/73-0");
            assert_eq!(subject, "Initial retry policy");
            assert_eq!(panel.buttons().count(), 2);
            field.setStringValue(ns_string!("recovery/previous-tip"));
            panel.layout();
            if self.ticks == 889 {
                probe_press(&panel, 0, "Cancel");
            } else {
                self.capture_view("recovery-branch", &area);
                probe_confirm(&panel, "Create Branch");
            }
            self.ticks += 1;
        }
        if let Some(name) = modal_input::field(&panel, &field)
            && current(self)
        {
            self.submit(Action::PreserveCommit(source, name));
        }
    }

    pub fn recovery(
        &mut self,
        archives: Vec<Archive>,
        enabled: bool,
        notices: &[String],
        unrecorded: Vec<UnrecordedRef>,
    ) {
        let Some(repo) = self.checkout.clone() else {
            return;
        };
        let switch = if enabled {
            "Disable File Copies…"
        } else {
            "Enable File Copies…"
        };
        let mut names = archives
            .iter()
            .map(|e| {
                let access = match e.access {
                    CopyAccess::Ordinary => "",
                    CopyAccess::ExportOnly => "Export only · ",
                    CopyAccess::Unavailable => "Unavailable · ",
                };
                let origin = if e.elsewhere {
                    "Former location · "
                } else {
                    ""
                };
                format!(
                    "#{id}    {access}{origin}{}    {}    ·    {}",
                    e.label,
                    e.path
                        .as_ref()
                        .map_or_else(|| e.locator.clone(), |p| p.display()),
                    e.deadline,
                    id = e.id
                )
            })
            .collect::<Vec<_>>();
        names.extend(
            unrecorded
                .iter()
                .map(|item| format!("Unrecorded  ·  {}  ·  {}", item.name, item.object.short())),
        );
        names.push(switch.into());
        let (chooser, selection) = choice_panel(
            "Recovery",
            "Private, unencrypted file copies expire after 7 days. Recovery refs expire after 30 days and may be exported by mirror pushes. Cleanup runs after a successful write in this checkout when idle.",
            &names,
            "Inspect",
        );
        selection.setAccessibilityLabel(Some(ns_string!("Recovery item")));
        if !notices.is_empty() {
            chooser.setMessageText(ns_string!("Review recovery notices"));
            chooser.setInformativeText(ns_string!("Notices may include other worktrees. Inspect Activity and Git before retrying an interrupted operation. Automatic repair is disabled."));
            let area = view(rect(0., 0., 630., 274.));
            fill(&area, &NSColor::windowBackgroundColor());
            label(
                &area,
                "Recovery notices",
                rect(0., 249., 630., 22.),
                TOP | WIDE,
                14.,
                true,
            );
            let messages = editor(
                &area,
                rect(0., 66., 630., 178.),
                WIDE | TALL,
                false,
                "Recovery notices",
            );
            messages.setFont(Some(&NSFont::systemFontOfSize(13.)));
            messages.setString(&ns(&notices.join("\n\n")));
            label(
                &area,
                if unrecorded.is_empty() {
                    "This worktree"
                } else {
                    "This worktree and unrecorded shared refs"
                },
                rect(0., 34., 630., 21.),
                WIDE,
                13.,
                true,
            );
            chooser.setAccessoryView(None);
            place(&area, &selection, rect(0., 0., 630., 30.), WIDE);
            chooser.setAccessoryView(Some(&area));
            chooser.window().setInitialFirstResponder(Some(&selection));
            #[cfg(debug_assertions)]
            if self.discard_fixture() {
                assert!(matches!(self.ticks, 885 | 887 | 889 | 891));
                assert_eq!(selection.numberOfItems(), 4);
                assert_eq!(archives[0].access, CopyAccess::Unavailable);
                assert_eq!(archives[1].access, CopyAccess::ExportOnly);
                assert!(messages.string().to_string().contains("Cannot verify copy"));
                assert!(
                    messages
                        .string()
                        .to_string()
                        .contains("Interrupted removal")
                );
                selection.selectItemAtIndex(match self.ticks {
                    885 => 0,
                    887 => 1,
                    _ => 2,
                });
                chooser.layout();
                self.capture_view(
                    if self.ticks == 885 {
                        "recovery-damaged"
                    } else if self.ticks >= 889 {
                        "recovery-unrecorded"
                    } else {
                        "recovery-interrupted"
                    },
                    &area,
                );
                probe_confirm(&chooser, "Inspect");
            }
        }
        #[cfg(debug_assertions)]
        if self.discard_fixture() && notices.is_empty() {
            assert!(matches!(self.ticks, 875 | 880));
            let name = if self.ticks == 875 {
                "src/http/retry.rs"
            } else {
                "README.md"
            };
            assert_eq!(archives[0].path.as_ref().unwrap().display(), name);
            probe_confirm(&chooser, "Inspect");
        }
        if chooser.runModal() != 1001 {
            return;
        }
        let i = selection.indexOfSelectedItem() as usize;
        if let Some(item) = i
            .checked_sub(archives.len())
            .and_then(|n| unrecorded.get(n))
        {
            if let Some(s) = self.snapshot.clone().filter(|s| {
                s.repo == repo
                    && !s.repo.bare
                    && s.operation == arbor_domain::Operation::Idle
                    && self.stale_banner.is_none()
            }) {
                self.session
                    .request(Query::InspectProtection(s, item.clone()));
            } else {
                self.status.setStringValue(ns_string!(
                    "Reopen Recovery in an idle, refreshed working checkout."
                ));
            }
            return;
        }
        if i == archives.len() + unrecorded.len() {
            if ask(
                switch,
                "This preference applies across Arbor. Disabling backups blocks all actions requiring a new file copy. Existing recovery data keeps its expiry.",
                &["Cancel", "Change Setting"],
            ) == 1
            {
                self.session.request(Query::Archives(repo, Some(!enabled)))
            }
            return;
        }
        let Some(item) = archives.get(i) else { return };
        if item.access != CopyAccess::Ordinary {
            let review = NSAlert::new(mt());
            let export = item.access == CopyAccess::ExportOnly;
            review.setMessageText(&ns(&format!(
                "Copy #{} · {}",
                item.id,
                item.path
                    .as_ref()
                    .map_or_else(|| "Unknown path".into(), |p| p.display())
            )));
            review.setInformativeText(&ns(if export {
                "Cleanup was interrupted. Save the verified contents to a new location. Restore and removal are unavailable."
            } else {
                "This copy failed verification. Preserve the support folder and inspect the original file in Git before continuing."
            }));
            review.addButtonWithTitle(ns_string!("Close"));
            if export {
                review.addButtonWithTitle(ns_string!("Save Copy…"));
            }
            #[cfg(debug_assertions)]
            if self.discard_fixture() {
                assert_eq!(export, self.ticks == 887);
                assert_eq!(review.buttons().count(), if export { 2 } else { 1 });
                if export {
                    assert_eq!(
                        review.buttons().objectAtIndex(1).title().to_string(),
                        "Save Copy…"
                    );
                }
                probe_press(&review, 0, "Close");
                self.ticks += 1;
            }
            if review.runModal() == 1001 && export {
                self.export_copy(repo, item.id);
            }
            return;
        }
        if item.expected.is_some() && item.path.is_some() {
            if let Some(snapshot) = self.snapshot.clone() {
                self.session.request(Query::ReviewCopy(snapshot, item.id));
            }
            return;
        }
        let tag = item.label == "Delete tag" && item.oid.is_some();
        let stash = item.label == "Drop stash" && item.oid.is_some();
        let buttons = if stash {
            vec!["Cancel", "Restore Stash…", "Remove…"]
        } else if tag {
            vec!["Cancel", "Restore Tag…", "Remove…"]
        } else if item.oid.is_some() {
            vec!["Cancel", "Branch…", "Remove…"]
        } else {
            vec!["Cancel", "Save Copy…", "Remove…"]
        };
        let title = format!("{}   ·   #{}", item.label, item.operation);
        let detail = format!(
            "{}\nExpires {}\n{}",
            item.path
                .as_ref()
                .map_or_else(|| item.locator.clone(), |p| p.display()),
            item.deadline,
            item.oid.as_ref().map_or("", arbor_domain::Oid::full)
        );
        match ask(&title, &detail, &buttons) {
            1 if stash => self.restore_stash(item.operation, item.oid.clone().unwrap()),
            1 if tag => {
                if let Some(name) = prompt(
                    "Restore saved tag",
                    "Create a local tag with the exact saved object. Existing tags are never replaced.",
                    "Tag name",
                    "Restore",
                ) {
                    self.submit(Action::RestoreTag(item.id, name))
                }
            }
            1 => {
                if let Some(id) = &item.oid {
                    if let Some(name) = prompt(
                        "Create recovery branch",
                        "Create at the saved commit without switching. Tags and stashes can have additional data.",
                        "Branch name",
                        "Create",
                    ) {
                        self.submit(Action::Branch {
                            name,
                            start: Some(id.clone()),
                            switch: false,
                        })
                    }
                } else {
                    self.export_copy(repo, item.id);
                }
            }
            2 if ask(
                "Remove this protection?",
                "Removing the copy or ref early can make these contents unrecoverable.",
                &["Cancel", "Remove"],
            ) == 1 =>
            {
                self.submit(Action::RemoveBackup(item.id))
            }
            _ => {}
        }
    }
}

#[cfg(debug_assertions)]
pub(super) fn probe_confirm(alert: &NSAlert, title: &str) {
    probe_press(alert, 1, title);
}
#[cfg(debug_assertions)]
pub(super) fn probe_press(alert: &NSAlert, index: usize, title: &str) {
    use objc2_foundation::{NSArray, NSObjectNSDelayedPerforming};
    let confirm = alert.buttons().objectAtIndex(index);
    assert_eq!(confirm.title().to_string(), title);
    // SAFETY: the test schedules this alert's own one-argument
    // NSButton action, only during its modal loop. Never synthesize
    // input in a production window.
    unsafe {
        confirm.performSelector_withObject_afterDelay_inModes(
            sel!(performClick:),
            None,
            0.08,
            &NSArray::from_slice(&[NSModalPanelRunLoopMode]),
        );
    }
}
