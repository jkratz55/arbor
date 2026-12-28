//! Describe the selected comparison using the same snapshot as the diff.
//! Never fetch filesystem attributes from the main thread.
use super::*;
use arbor_domain::{
    Modes, Side,
    patch::{Comparison, FileInfo, Patch},
};

impl workspace::Workspace {
    pub(super) fn clear_patch(&mut self) {
        self.patch = None;
        if let Some(field) = &self.file_info {
            field.setStringValue(ns_string!(""));
            field.setToolTip(None);
        }
    }
}

pub(super) fn description(s: &Snapshot, p: &Patch) -> String {
    let Comparison::Change(c) = &p.comparison else {
        return String::new();
    };
    let mut label = c.modes.label();
    if c.side == Side::Unstaged
        && c.code == b'A'
        && let Modes::Pair { after, .. } = c.modes
    {
        label = format!("Intent to add · Excluded from commit · {after:06o}");
    }
    if c.code == b'C' {
        label = format!("Copy · {label} · Destination only");
    }
    if let Some(info) = p.file {
        let (bytes, location) = match info {
            FileInfo::Worktree {
                bytes,
                permissions,
                link,
            } => {
                if c.modes == Modes::Untracked {
                    if link {
                        label.push_str(" · Symbolic link");
                    } else {
                        label.push_str(&format!(" · {permissions:04o} on disk"));
                    }
                }
                (
                    bytes,
                    if link {
                        "in link target path"
                    } else {
                        "on disk"
                    },
                )
            }
            FileInfo::Index(n) => (n, "in index"),
            FileInfo::Head(n) => (n, "in HEAD"),
        };
        label.push_str(&format!(
            "    ·    {bytes} {} {location}",
            if bytes == 1 { "byte" } else { "bytes" }
        ));
    }
    if p.hidden {
        label.push_str("    ·    Hidden characters marked");
    }
    if c.side != Side::Conflict && !c.submodule {
        let hint = if let Some(reason) = s.features.stage_limit(c, false) {
            // The full explanation already occupies the path subtitle.
            Some(
                if matches!(
                    reason,
                    arbor_domain::Features::DIRECTORY_CHANGE | arbor_domain::Features::PATH_ALIAS
                ) {
                    "Read only"
                } else {
                    reason
                },
            )
        } else if p.disk.is_none() {
            Some("Refresh before staging.")
        } else if p.has_cr {
            Some("Carriage returns. Whole file only.")
        } else if p
            .limitation
            .as_deref()
            .is_some_and(|reason| reason.starts_with("Binary file."))
        {
            Some("Binary. Whole file only.")
        } else if c.modes.partial_limit().is_some() || c.code != b'M' || c.original.is_some() {
            Some("Whole file only.")
        } else {
            s.features
                .stage_limit(c, true)
                .or_else(|| p.limitation.as_deref().filter(|_| !p.raw.is_empty()))
        };
        if let Some(text) = hint {
            label.push_str("    ·    ");
            label.push_str(text);
        }
    }
    label
}

#[cfg(debug_assertions)]
impl Window {
    pub(super) fn mode_fixture(&self) -> bool {
        self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|s| s == "--mode-probe")
    }
    pub(super) fn mode_probe(&mut self) {
        use Side::{Staged, Unstaged};
        use arbor_app::Slot;
        assert!(
            self.probe_start.elapsed().as_secs() < 30,
            "Mode probe timed out at {}",
            self.ticks
        );
        self.selection_changed();
        if self.ticks < 960
            || self.snapshot.is_none()
            || [
                Slot::Status,
                Slot::Draft,
                Slot::Detail,
                Slot::Write,
                Slot::Inventory,
            ]
            .iter()
            .any(|s| self.session.pending(*s))
        {
            return;
        }
        let cases = [
            (
                "scripts/build.sh",
                Staged,
                "100644 → 100755 · Executable",
                false,
            ),
            (
                "scripts/build.sh",
                Unstaged,
                "100755 → 100644 · Regular file",
                false,
            ),
            ("assets/icon.bin", Staged, "9 bytes in index", false),
            ("assets/icon.bin", Unstaged, "14 bytes on disk", false),
            ("current", Unstaged, "Symbolic link 120000", false),
            ("notes.txt", Unstaged, "Carriage returns", false),
            ("README.md", Unstaged, "Git attributes", false),
            ("scripts/setup.sh", Unstaged, "0755 on disk", false),
            ("scripts/test.sh", Unstaged, "Executable 100755", true),
            ("scripts/local.sh", Staged, "Destination only", false),
            ("reports", Unstaged, "Read only", false),
            ("zebra.txt", Unstaged, "Read only", false),
        ];
        let n = self.ticks - 960;
        if n > cases.len() {
            return;
        }
        if n > 0 {
            let (name, side, needle, partial) = cases[n - 1];
            let c = self.work.current.as_ref().unwrap();
            assert_eq!((c.path.bytes(), c.side), (name.as_bytes(), side));
            assert!(
                matches!(&self.work.patch.as_ref().unwrap().comparison,Comparison::Change(change) if change==c)
            );
            let field = self.work.file_info.as_ref().unwrap();
            let text = field.stringValue().to_string();
            assert!(text.contains(needle), "{name} {text}");
            assert_eq!(text, field.toolTip().unwrap().to_string());
            if name == "zebra.txt" {
                let issue = arbor_domain::Features::PATH_ALIAS;
                assert!(
                    !self
                        .status
                        .stringValue()
                        .to_string()
                        .contains(arbor_domain::Features::DIRECTORY_CHANGE)
                );
                assert_eq!(self.work.subtitle_text, issue);
                for action in [FILE, DISCARD, SAVE_STASH, HUNK, LINES] {
                    assert_eq!(self.command_issue(action), Some(issue), "{action}");
                }
                assert!(!file_action::FileTarget::available(
                    self.snapshot.as_ref().unwrap(),
                    c
                ));
                assert!(
                    self.work
                        .patch
                        .as_ref()
                        .unwrap()
                        .text()
                        .contains("+zebra crossing")
                );
                self.window.displayIfNeeded();
                self.capture("path-alias");
                eprintln!("Ambiguous Git names show a real diff and disable file changes.");
            } else if name == "reports" {
                assert!(!self.allowed(FILE) && !self.allowed(STAGE_VISIBLE));
                assert!(!file_action::FileTarget::available(
                    self.snapshot.as_ref().unwrap(),
                    c
                ));
                assert_eq!(
                    self.command_issue(FILE),
                    Some(arbor_domain::Features::DIRECTORY_CHANGE)
                );
                assert_eq!(self.command_issue(STAGE_VISIBLE), self.command_issue(FILE));
                assert_eq!(
                    self.work.subtitle_text,
                    arbor_domain::Features::DIRECTORY_CHANGE
                );
                self.window.displayIfNeeded();
                self.capture("directory-change");
                self.command(FILE);
                self.command(STAGE_VISIBLE);
                assert!(
                    !self.session.pending(Slot::Inventory) && !self.session.pending(Slot::Write)
                );
                eprintln!(
                    "Directory replacement disabled in the file list, command search and batch staging."
                );
            } else {
                assert_eq!(text.contains("Whole file only"), !partial, "{name} {text}");
                assert_eq!(self.partial_ready(), partial, "{name}");
                assert_eq!(
                    gutter::available(self.detail.as_ref().unwrap()),
                    partial,
                    "{name}"
                );
                assert!(self.allowed(FILE), "{name}");
                if !partial {
                    assert!(!self.allowed(HUNK) && !self.allowed(LINES));
                }
                if c.code == b'C' {
                    let text = self.work.patch.as_ref().unwrap().text();
                    assert!(text.contains("+cargo build") && !text.contains("--release"));
                    assert!(file_action::FileTarget::available(
                        self.snapshot.as_ref().unwrap(),
                        c
                    ));
                    self.window.displayIfNeeded();
                    self.capture("mode-copy");
                }
            }
            if n == 1 || n == 3 {
                self.window.displayIfNeeded();
                self.capture(if n == 1 { "mode-change" } else { "mode-binary" });
            }
        }
        self.ticks += 1;
        if n == cases.len() {
            eprintln!(
                "Verified both mode directions, binary sides, copy, link, CRLF, attributes, empty and stable executables."
            );
            self.stop_probe();
            return;
        }
        let (name, side, ..) = cases[n];
        let i = self
            .work
            .rows
            .iter()
            .position(|row| {
                row.as_ref()
                    .is_some_and(|c| c.path.bytes() == name.as_bytes() && c.side == side)
            })
            .unwrap();
        self.files.as_ref().unwrap().select(i);
        self.selection_changed();
        if self.session.pending(Slot::Detail) {
            let field = self.work.file_info.as_ref().unwrap();
            assert!(field.toolTip().is_none() && field.stringValue().is_empty());
        }
    }
}
