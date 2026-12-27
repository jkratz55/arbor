//! Exercise the real target/action route with isolated Git config and store.
use super::*;
impl Delegate {
    pub(crate) fn next_settings_action(&self) -> Option<Retained<NSControl>> {
        let mut ui = self.ivars().ui.try_borrow_mut().ok()?;
        let first = ui.first()?;
        if !first.settings_fixture() {
            return None;
        }
        if first.ticks == 949 && ui.len() == 1 {
            let active = first.window.clone();
            drop(ui);
            self.new_window(None);
            active.makeKeyAndOrderFront(None);
            return None;
        }
        if matches!(first.ticks, 954 | 955) {
            let peer = ui.get(1).unwrap();
            if peer.session.pending(Slot::Local)
                || peer.session.library_changed()
                || first.pref_busy()
            {
                assert!(
                    first.probe_start.elapsed().as_secs() < 25,
                    "Waiting for library invalidation"
                );
                return None;
            }
            let list = peer.files.as_ref().unwrap();
            if first.ticks == 954 {
                let i = peer
                    .bookmarks
                    .iter()
                    .position(|b| b.path.ends_with("saved"))
                    .unwrap();
                list.select(i);
                assert_eq!(list.table.selectedRow(), i as isize);
            } else {
                assert_eq!(peer.bookmarks.len(), 2);
                assert_eq!(list.table.selectedRow(), -1);
                eprintln!("Verified cleared library selection in a second native window.");
            }
        }
        ui.first_mut()?.settings_probe()
    }
}
#[cfg(debug_assertions)]
impl Window {
    pub(crate) fn settings_fixture(&self) -> bool {
        self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|v| v == "--settings-probe")
    }
    pub(crate) fn settings_probe(&mut self) -> Option<Retained<NSControl>> {
        if !self.settings_fixture() {
            return None;
        }
        assert!(
            self.probe_start.elapsed().as_secs() < 25,
            "Settings stalled at {}",
            self.ticks
        );
        if self.snapshot.is_none()
            || self.pref_busy()
            || [Slot::Local, Slot::Status, Slot::Detail, Slot::Draft]
                .iter()
                .any(|s| self.session.pending(*s))
        {
            return None;
        }
        if self.ticks == 949 {
            assert!(self.work.patch.is_some());
            self.window.setContentSize(NSSize::new(900., 600.));
            self.command(PREFERENCES);
            assert!(self.preferences.is_some());
            self.ticks = 950;
            return None;
        }
        if self.ticks == 956 || self.ticks == 958 {
            if self.window.attachedSheet().is_some() {
                return None;
            }
            assert!(self.preferences.is_none());
            if self.ticks == 956 {
                self.command(SETTINGS);
                self.ticks = 957;
            } else {
                assert!(self.work.patch.is_some());
                PROBE_SIZE.set(None);
                eprintln!(
                    "Settings sheet verified in a compact window, including all sections, checkout scope and both entry points."
                );
                self.ticks = 959;
                self.stop_probe();
            }
            return None;
        }
        if self.ticks == 959 {
            return None;
        }
        let sheet = self.preferences.as_ref().unwrap();
        if self.window.attachedSheet().as_ref() != Some(&sheet.window) || !sheet.window.isVisible()
        {
            return None;
        }
        assert!(!self.allowed(COMMIT));
        let record = |name: &str| {
            sheet.window.displayIfNeeded();
            self.capture_view(name, &sheet.window.contentView().unwrap());
        };
        let tag = match self.ticks {
            950 => {
                assert_eq!(sheet.page, GENERAL);
                record("settings-general");
                SIZE
            }
            951 => {
                assert_eq!(code_size(), 18.);
                GIT
            }
            952 | 957 => {
                assert_eq!(sheet.page, GIT);
                let (s, rows) = sheet.git.as_ref().unwrap();
                assert_eq!(self.snapshot.as_ref(), Some(s));
                assert_eq!(rows.len(), 5);
                assert_eq!(rows[0].effective, "Jamie Lee");
                assert_eq!(rows[0].global.as_deref(), Some("Default Name"));
                assert_eq!(rows[4].effective, "ssh");
                assert!(rows[4].origin.as_deref().unwrap().starts_with("global ·"));
                assert!(sheet.version.starts_with("git version"));
                if self.ticks == 952 {
                    record("settings-git");
                    TOOLS
                } else {
                    DONE
                }
            }
            953 => {
                assert_eq!(sheet.page, TOOLS);
                record("settings-tools");
                PRIVACY
            }
            954 => {
                assert_eq!(sheet.page, PRIVACY);
                assert_eq!(sheet.drafts, Some(true));
                assert_eq!(sheet.rows.as_ref().unwrap().len(), 3);
                assert_eq!(self.closed_rows(true).len(), 1);
                assert_eq!(self.closed_rows(false).len(), 2);
                record("settings-privacy");
                CLEAR
            }
            955 => {
                // SAFETY: Dark Aqua is an AppKit appearance constant. Only
                // this disposable sheet receives the override.
                let dark =
                    NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).unwrap();
                sheet.window.setAppearance(Some(&dark));
                record("settings-privacy-dark");
                assert_eq!(sheet.rows.as_ref().unwrap().len(), 2);
                assert!(self.closed_rows(true).is_empty());
                assert_eq!(self.closed_rows(false).len(), 1);
                DONE
            }
            _ => panic!("Unexpected settings probe stage {}", self.ticks),
        };
        let control = sheet
            .controls
            .iter()
            .find(|c| c.tag() == tag)
            .unwrap()
            .clone();
        assert!(control.isEnabled());
        if tag == SIZE {
            control
                .downcast_ref::<NSSegmentedControl>()
                .unwrap()
                .setSelectedSegment(3);
        }
        self.ticks += 1;
        Some(control)
    }
}
