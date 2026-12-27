use super::*;
use arbor_app::Slot;
use arbor_domain::Side;

impl Window {
    pub(crate) fn discard_fixture(&self) -> bool {
        self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|arg| arg == "--discard-probe")
    }
    pub(super) fn inspect_discard(&mut self, alert: &NSAlert, area: &NSView, verb: &str) {
        let (name, index, title) = match self.ticks {
            871 => ("discard-review", 0, "Cancel"),
            873 => ("discard-review", 1, "Discard Edits"),
            877 => ("discard-readme", 1, "Discard Edits"),
            894 | 897 => ("discard-blocked", 1, "Discard Edits"),
            882 => ("discard-deleted", 1, "Restore File"),
            _ => unreachable!(),
        };
        if index == 1 {
            assert_eq!(verb, title);
        }
        alert.layout();
        self.capture_view(name, area);
        probe_press(alert, index, title);
        self.ticks += 1;
    }
    pub(super) fn inspect_copy(&mut self, alert: &NSAlert, area: &NSView, ready: bool) {
        assert!(matches!(self.ticks, 875 | 880));
        assert_eq!(ready, self.ticks == 875);
        assert_eq!(alert.buttons().count(), if ready { 4 } else { 3 });
        assert_eq!(
            alert.buttons().objectAtIndex(1).title().to_string(),
            "Save Copy…"
        );
        alert.layout();
        self.capture_view(
            if ready {
                "discard-restore"
            } else {
                "discard-stale"
            },
            area,
        );
        if ready {
            probe_press(alert, 3, "Restore File…");
        } else {
            probe_press(alert, 0, "Cancel");
        }
        self.ticks += 1;
    }
    pub(crate) fn discard_probe(&mut self) {
        assert!(
            self.probe_start.elapsed().as_secs() < 35,
            "Discard probe stalled at {}",
            self.ticks
        );
        self.selection_changed();
        if self.ticks < 870
            || [
                Slot::Status,
                Slot::Audit,
                Slot::Export,
                Slot::Write,
                Slot::Inventory,
                Slot::Detail,
                Slot::Draft,
            ]
            .iter()
            .any(|s| self.session.pending(*s))
        {
            return;
        }
        let Some(s) = &self.snapshot else { return };
        let exists = |name: &str| {
            s.status
                .changes
                .iter()
                .any(|c| c.side == Side::Unstaged && c.path.bytes() == name.as_bytes())
        };
        match self.ticks {
            870 | 872 | 876 | 881 | 893 | 896 => {
                let name = match self.ticks {
                    876 | 893 | 896 => "README.md",
                    881 => "tools/run.sh",
                    _ => "src/http/retry.rs",
                };
                if self.ticks == 876 {
                    assert!(exists("src/http/retry.rs"));
                }
                let row = self
                    .work
                    .rows
                    .iter()
                    .position(|r| {
                        r.as_ref().is_some_and(|c| {
                            c.side == Side::Unstaged && c.path.bytes() == name.as_bytes()
                        })
                    })
                    .unwrap();
                let list = self.files.as_ref().unwrap();
                if list.table.selectedRow() != row as isize {
                    list.select(row);
                    self.selection_changed();
                    return;
                }
                if self.ticks == 870 {
                    let Some(patch) = self.work.patch.as_ref() else {
                        return;
                    };
                    assert!(
                        patch.text().contains("delay = min(base * factor, cap)"),
                        "{}",
                        patch.text()
                    );
                    assert!(s.features.replacements.is_some());
                    assert!(
                        self.status
                            .stringValue()
                            .to_string()
                            .contains("stored objects")
                    );
                    self.capture("stored-index");
                }
                assert!(self.allowed(DISCARD), "Discard disabled for {name}");
                self.ticks += 1;
                self.command(DISCARD);
            }
            874 | 879 => {
                if self.ticks == 874 {
                    assert!(!exists("src/http/retry.rs"));
                    assert_eq!(
                        std::fs::read(s.repo.root.canonical.join("src/http/retry.rs")).unwrap(),
                        b"delay = min(base * factor, cap)\nlog = false\n"
                    );
                } else {
                    assert!(exists("README.md"));
                }
                self.ticks += 1;
                self.command(RECOVERY);
            }
            878 => {
                if std::fs::read(s.repo.root.canonical.join("README.md"))
                    .is_ok_and(|data| data == b"Later edit\n")
                {
                    self.ticks += 1;
                    self.refresh();
                }
            }
            883 => {
                assert!(!exists("tools/run.sh"));
                std::fs::write(s.repo.root.canonical.join(".git/check-recovery"), []).unwrap();
                self.ticks += 1;
            }
            884 if s.repo.root.canonical.join(".git/recovery-ready").exists() => {
                self.ticks += 1;
                self.command(RECOVERY);
            }
            886 | 888 | 890 => {
                assert_eq!(self.work.audit.len(), 3);
                self.ticks += 1;
                self.command(RECOVERY);
            }
            892 if s
                .refs
                .iter()
                .any(|r| r.name == b"refs/heads/recovery/previous-tip") =>
            {
                assert_eq!(self.work.audit.len(), 3);
                self.ticks += 1;
            }
            899 => {
                assert!(exists("README.md"));
                assert_eq!(
                    std::fs::read(s.repo.root.canonical.parent().unwrap().join("saved-edit"))
                        .unwrap(),
                    b"Later edit\n"
                );
                self.stop_probe();
            }
            _ => {}
        }
    }
}
