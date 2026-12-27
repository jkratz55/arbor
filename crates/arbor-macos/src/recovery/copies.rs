use super::*;
use crate::file_preview::Pane;
use arbor_app::{Slot, operations::CopyReview};
use arbor_domain::{
    Checkout, Modes, Side,
    conflict::Version,
    patch::{Comparison, FileInfo},
};

impl Window {
    pub(crate) fn discard_ready(&self, s: &Snapshot) -> bool {
        let (Some(files), Some(patch), Some(change)) =
            (&self.files, &self.work.patch, &self.work.current)
        else {
            return false;
        };
        if self.work.review
            || self.work.history
            || self.session.pending(Slot::Detail)
            || self.work.options != Default::default()
            || files.table.numberOfSelectedRows() != 1
            || self
                .work
                .rows
                .get(files.table.selectedRow() as usize)
                .and_then(Option::as_ref)
                != Some(change)
            || !matches!(&patch.comparison,Comparison::Change(c) if change==c)
            || change.side != Side::Unstaged
            || change.original.is_some()
            || patch.limitation.is_some()
            || patch.disk.is_none()
            || s.features.stage_limit(change, false).is_some()
            || s.features.converted.contains(&change.path)
            || s.features.autocrlf
            || s.features.large_files.contains(&change.path)
            || !s.status.changes.contains(change)
        {
            return false;
        }
        matches!(
            change.modes,
            Modes::Pair {
                before: 0o100644 | 0o100755,
                ..
            }
        ) && match (change.code, patch.file) {
            (b'D', Some(FileInfo::Index(n))) => {
                n <= 32 * 1024 * 1024 && patch.disk == Some([0; 32])
            }
            (
                b'M',
                Some(FileInfo::Worktree {
                    link: false,
                    bytes,
                    permissions,
                }),
            ) => bytes <= 32 * 1024 * 1024 && permissions & 0o7000 == 0,
            _ => false,
        }
    }

    pub(crate) fn confirm_discard(&mut self, s: &Snapshot) {
        if !self.allowed(DISCARD) || !self.discard_ready(s) {
            return;
        }
        let Some(patch) = self.work.patch.clone() else {
            return;
        };
        let Comparison::Change(change) = &patch.comparison else {
            return;
        };
        let Modes::Pair { before, .. } = change.modes else {
            return;
        };
        let (title, verb, detail, permissions) = match patch.file {
            Some(FileInfo::Index(n)) => (
                "Restore deleted file",
                "Restore File",
                format!(
                    "Restore {n} bytes from the index. Arbor will recreate missing folders privately and stop if another file appears. There is no working file to back up."
                ),
                None,
            ),
            Some(FileInfo::Worktree {
                bytes, permissions, ..
            }) => (
                "Discard unstaged edits",
                "Discard Edits",
                format!(
                    "Replace the working file with the index version. Arbor will keep a private plaintext copy of the current {bytes} bytes in Recovery for 7 days."
                ),
                Some(permissions),
            ),
            _ => return,
        };
        let panel = NSAlert::new(mt());
        let path = change.path.display();
        panel.setMessageText(&ns(&format!("{title}   ·   {path}")));
        panel.setInformativeText(&ns(&format!(
            "{detail} Staged changes will stay as they are."
        )));
        let area = view(rect(0., 0., 710., 318.));
        fill(&area, &NSColor::windowBackgroundColor());
        label(&area, &path, rect(12., 287., 686., 24.), TOP, 15., true)
            .setToolTip(Some(&ns(&path)));
        let disk_mode = Version::disk_mode(permissions, before) & 0o777;
        let text = format!(
            "Index → working file   ·   +{}   −{}     |     Git {before:06o}   ·   After restore {disk_mode:04o}",
            patch.added, patch.deleted
        );
        label(&area, &text, rect(12., 261., 686., 22.), TOP, 12., false)
            .setTextColor(Some(&NSColor::secondaryLabelColor()));
        let diff = patch_editor(&area, rect(10., 48., 690., 209.), FIXED, "Unstaged changes");
        diff::Document::default().paint(&diff, &patch);
        let note = if permissions.is_some() {
            "Recovery   ·   Private file copy for 7 days"
        } else {
            "Restore   ·   Create only if the path is still missing"
        };
        label(&area, note, rect(12., 12., 680., 23.), FIXED, 13., true);
        panel.setAccessoryView(Some(&area));
        panel.addButtonWithTitle(ns_string!("Cancel"));
        panel.addButtonWithTitle(&ns(verb));
        #[cfg(debug_assertions)]
        if self.discard_fixture() {
            self.inspect_discard(&panel, &area, verb);
        }
        if panel.runModal() == 1001
            && self.allowed(DISCARD)
            && self.snapshot.as_deref() == Some(s)
            && self.work.patch.as_ref() == Some(&patch)
        {
            self.submit(Action::Discard(patch));
        }
    }
    pub(crate) fn backup_stopped(&mut self, stop: &arbor_app::operations::BackupStop) {
        if self.checkout.as_ref() != Some(&stop.repo) {
            return;
        }
        self.resolver_backup_stopped();
        let panel = NSAlert::new(mt());
        panel.setMessageText(ns_string!("Couldn’t create the private backup"));
        panel.setInformativeText(&ns(&stop.reason));
        let area = view(rect(0., 0., 564., 172.));
        fill(&area, &NSColor::windowBackgroundColor());
        label(
            &area,
            &format!("{} stopped    ·    #{}", stop.action, stop.operation),
            rect(8., 141., 548., 21.),
            TOP | WIDE,
            14.,
            true,
        );
        let version = if stop.staged {
            "Staged version"
        } else {
            "Working file"
        };
        let text = editor(
            &area,
            rect(8., 75., 548., 56.),
            WIDE | TALL,
            false,
            "File offered for export",
        );
        text.setFont(Some(&NSFont::systemFontOfSize(13.)));
        text.setString(&ns(&format!(
            "{}\n{version}    ·    {} bytes",
            stop.path.display(),
            stop.data.len()
        )));
        text.scrollRangeToVisible(NSRange::new(0, 0));
        for (y, line) in [
            (
                46.,
                "Save these bytes to a new file outside the checkout. They may contain secrets.",
            ),
            (
                21.,
                "Saving a copy won’t retry the operation or enable automatic backups.",
            ),
        ] {
            label(&area, line, rect(8., y, 548., 21.), WIDE, 13., false);
        }
        panel.setAccessoryView(Some(&area));
        panel.addButtonWithTitle(ns_string!("Cancel"));
        panel.addButtonWithTitle(ns_string!("Save Copy…"));
        #[cfg(debug_assertions)]
        if self.discard_fixture() {
            assert!(matches!(self.ticks, 895 | 898));
            assert_eq!(stop.data.as_ref(), b"Later edit\n");
            assert!(!stop.staged);
            assert!(stop.reason.contains("Enable file backups"));
            assert_eq!(panel.buttons().count(), 2);
            panel.layout();
            if self.ticks == 895 {
                probe_press(&panel, 0, "Cancel");
            } else {
                self.capture_view("backup-stopped", &area);
                probe_confirm(&panel, "Save Copy…");
            }
            self.ticks += 1;
        }
        self.status
            .setStringValue(ns_string!("Backup unavailable. Operation stopped."));
        if panel.runModal() == 1001 {
            #[cfg(debug_assertions)]
            if self.discard_fixture() {
                let dest = stop
                    .repo
                    .root
                    .canonical
                    .parent()
                    .unwrap()
                    .join("saved-edit");
                assert!(!dest.exists());
                self.session
                    .request(Query::SaveBackup(Box::new(stop.clone()), dest));
                return;
            }
            let save = NSSavePanel::savePanel(mt());
            save.setNameFieldStringValue(ns_string!("Saved copy"));
            if save.runModal() == 1
                && let Some(path) = save.URL().and_then(|u| u.path())
            {
                self.session.request(Query::SaveBackup(
                    Box::new(stop.clone()),
                    PathBuf::from(path.to_string()),
                ));
            }
        }
        if self.resolver.is_none() {
            self.refresh();
        }
    }

    pub(super) fn export_copy(&mut self, repo: Arc<Checkout>, id: i64) {
        let panel = NSSavePanel::savePanel(mt());
        if panel.runModal() == 1
            && let Some(path) = panel.URL().and_then(|u| u.path())
        {
            self.session
                .request(Query::Export(repo, id, PathBuf::from(path.to_string())))
        }
    }
    pub(crate) fn review_copy(&mut self, s: Arc<Snapshot>, preview: CopyReview) {
        if self.checkout.as_ref() != Some(&s.repo) || self.session.pending(Slot::Write) {
            return;
        }
        let CopyReview {
            item,
            saved,
            current,
        } = preview;
        let Some(path) = &item.path else { return };
        let current = current
            .as_ref()
            .filter(|_| self.snapshot.as_ref() == Some(&s) && self.stale_banner.is_none());
        let panel = NSAlert::new(mt());
        panel.setMessageText(&ns(&format!("Recovery   ·   {}", path.display())));
        let help = if current.is_some() {
            "Restore File replaces only the working file. Staged changes stay as they are. Save Copy writes to a new location."
        } else {
            "Arbor could not verify an unchanged file and index. Use Save Copy to keep this version at a new location."
        };
        panel.setInformativeText(&ns(&format!(
            "{}   ·   #{}   ·   Expires {}\n{help}",
            item.label, item.operation, item.deadline
        )));
        let area = view(rect(0., 0., 740., 300.));
        fill(&area, &NSColor::windowBackgroundColor());
        if let Some((mode, bytes)) = current {
            Pane::disk(
                "Current working file",
                Some(Version { mode: *mode, bytes }),
                "",
            )
            .draw(&area, rect(10., 10., 354., 286.));
        } else {
            let status = view(rect(10., 10., 354., 286.));
            area.addSubview(&status);
            label(
                &status,
                "In-place restore unavailable",
                rect(2., 261., 350., 21.),
                TOP,
                13.,
                true,
            );
            label(
                &status,
                "Your working file will stay untouched.",
                rect(2., 241., 350., 20.),
                TOP,
                12.,
                false,
            )
            .setTextColor(Some(&NSColor::secondaryLabelColor()));
            let hint = editor(
                &status,
                rect(0., 0., 354., 236.),
                FIXED,
                false,
                "Why Restore File is unavailable",
            );
            hint.setString(ns_string!("A newer edit, replacement file or change to staging can make this copy unsafe to restore here.\n\nSave a separate copy to compare the versions."));
        }
        Pane::disk(
            "Saved before discard",
            Some(Version {
                mode: item.mode,
                bytes: &saved,
            }),
            "",
        )
        .draw(&area, rect(376., 10., 354., 286.));
        panel.setAccessoryView(Some(&area));
        for b in ["Cancel", "Save Copy…", "Remove…"] {
            panel.addButtonWithTitle(&ns(b));
        }
        if current.is_some() {
            panel.addButtonWithTitle(ns_string!("Restore File…"));
        }
        #[cfg(debug_assertions)]
        if self.discard_fixture() {
            self.inspect_copy(&panel, &area, current.is_some());
        }
        match panel.runModal() {
            1001 => self.export_copy(s.repo.clone(), item.id),
            1002 if ask(
                "Remove this protection?",
                "Removing this file copy early can make these contents unrecoverable.",
                &["Cancel", "Remove"],
            ) == 1 =>
            {
                self.submit(Action::RemoveBackup(item.id));
            }
            1003 if current.is_some() => {
                let alert = NSAlert::new(mt());
                alert.setMessageText(&ns(&format!("Restore {}?", path.display())));
                alert.setInformativeText(ns_string!("Arbor will verify the working file and index again before replacing the file with its saved copy."));
                alert.addButtonWithTitle(ns_string!("Cancel"));
                alert.addButtonWithTitle(ns_string!("Restore File"));
                #[cfg(debug_assertions)]
                if self.discard_fixture() && self.ticks == 876 {
                    probe_confirm(&alert, "Restore File");
                }
                if alert.runModal() == 1001 && self.snapshot.as_ref() == Some(&s) {
                    self.submit(Action::Restore(item.id))
                }
            }
            _ => {}
        }
    }
}
