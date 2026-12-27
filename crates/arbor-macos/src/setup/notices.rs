use super::*;
use arbor_app::store::SetupNotice;

impl Window {
    pub(crate) fn show_setup_notices(&mut self, items: Vec<SetupNotice>, interactive: bool) {
        if let Some(button) = &self.setup_reminder {
            button.setHidden(items.is_empty());
            button.setTitle(&ns(&format!("Review Setup ({})…", items.len())));
        }
        if !interactive {
            return;
        }
        if items.is_empty() {
            ask(
                "No pending setup",
                "Arbor has no unfinished Create or Clone records to review.",
                &["OK"],
            );
            return;
        }
        let mut pos = 0;
        loop {
            let item = &items[pos];
            let action = if item.cloning { "Clone" } else { "Create" };
            let panel = NSAlert::new(mt());
            let heading = if item.active {
                format!("{action} may still be running")
            } else {
                format!("{action} needs review")
            };
            panel.setMessageText(&ns(&heading));
            let detail = if item.active {
                "Another process still holds this destination. Wait for it to finish, then reopen Review Setup. Avoid changing files in this folder."
            } else if item.cloning {
                "Arbor couldn’t confirm that Git finished. The transfer or checkout may be incomplete. Check the folder before opening or cloning again. Dismissing this reminder leaves all files in place."
            } else {
                "Arbor couldn’t confirm that Git finished. Check for a .git folder and any hidden .arbor-init-… folder before trying again. Dismissing this reminder leaves all files in place."
            };
            let hint = if item.preparation.is_some() {
                "Show in Finder checks both locations. If you moved the folder, use Check Folder."
            } else if item.directory.is_none() {
                "No folder identity was saved. Check the requested path manually."
            } else {
                "If you moved the folder, choose Check Folder to verify its new location."
            };
            panel.setInformativeText(&ns(&format!("{detail}\n\n{hint}")));
            let title = if items.len() == 1 {
                "Requested folder".to_owned()
            } else {
                format!("Requested folder   ·   {} of {}", pos + 1, items.len())
            };
            let mut paths = vec![(title.as_str(), item.destination.as_path())];
            if let Some(stage) = &item.preparation {
                paths.push(("Temporary folder during transfer", stage.as_path()));
            }
            let area = locations(&paths);
            panel.setAccessoryView(Some(&area));
            panel.addButtonWithTitle(ns_string!("Close"));
            let reveal = panel.addButtonWithTitle(ns_string!("Show in Finder"));
            reveal.setEnabled(item.directory.is_some() && item.destination.to_str().is_some());
            let locate = panel.addButtonWithTitle(ns_string!("Check Folder…"));
            locate.setEnabled(item.directory.is_some());
            let dismiss = panel.addButtonWithTitle(ns_string!("Dismiss Reminder"));
            dismiss.setEnabled(!item.active);
            if items.len() > 1 {
                panel.addButtonWithTitle(ns_string!("Next"));
            }
            cancel_default(&panel);
            #[cfg(debug_assertions)]
            if self.setup_probe.is_some() {
                assert_eq!(dismiss.isEnabled(), !item.active);
                let (index, button) = match (self.ticks, pos) {
                    (11, 0) => {
                        assert!(item.cloning && !item.active);
                        self.capture_alert("setup-interrupted", &panel);
                        (0, "Close")
                    }
                    (12, 0) => (4, "Next"),
                    (12, 1) => {
                        assert!(!item.cloning && !item.active);
                        (3, "Dismiss Reminder")
                    }
                    (13, 0) => {
                        assert!(item.cloning && !item.active);
                        assert!(locate.isEnabled());
                        (2, "Check Folder…")
                    }
                    (14, 0) => {
                        assert!(item.active && !dismiss.isEnabled());
                        self.capture_alert("setup-running", &panel);
                        (0, "Close")
                    }
                    _ => panic!("Unexpected setup review"),
                };
                recovery::probe_press(&panel, index, button);
            }
            match panel.runModal() {
                1001 if reveal.isEnabled() => {
                    self.session.request(Query::VerifySetup(
                        item.clone(),
                        item.destination.clone(),
                        true,
                    ));
                    return;
                }
                1003 if !item.active => {
                    self.session
                        .request(Query::SetupNotices(Some(item.clone()), false));
                    return;
                }
                1004 if items.len() > 1 => pos = (pos + 1) % items.len(),
                1002 if locate.isEnabled() => {
                    #[cfg(debug_assertions)]
                    if let Some(project) = &self.setup_probe {
                        let candidate = project.parent().unwrap().join("Moved checkout");
                        self.session
                            .request(Query::VerifySetup(item.clone(), candidate, false));
                        return;
                    }
                    let picker = NSOpenPanel::openPanel(mt());
                    picker.setCanChooseFiles(false);
                    picker.setCanChooseDirectories(true);
                    picker.setCanCreateDirectories(false);
                    picker.setAllowsMultipleSelection(false);
                    picker.setMessage(Some(ns_string!("Select the original setup folder in its current location. Arbor will check its identity without opening the repository.")));
                    picker.setPrompt(Some(ns_string!("Check Folder")));
                    if picker.runModal() == 1
                        && let Some(path) = picker.URL().and_then(|url| url.path())
                    {
                        self.session.request(Query::VerifySetup(
                            item.clone(),
                            PathBuf::from(path.to_string()),
                            false,
                        ));
                    }
                    return;
                }
                _ => return,
            }
        }
    }
}

impl Window {
    pub(crate) fn show_setup_location(&mut self, item: SetupNotice, path: PathBuf, reveal: bool) {
        if reveal {
            if !path.to_str().is_some_and(|p| {
                NSWorkspace::sharedWorkspace()
                    .selectFile_inFileViewerRootedAtPath(Some(&ns(p)), ns_string!(""))
            }) {
                ask(
                    "Cannot show the folder",
                    "The location may have moved or be unavailable. The reminder is still saved.",
                    &["OK"],
                );
            }
            return;
        }
        let panel = NSAlert::new(mt());
        panel.setMessageText(ns_string!("Folder matches the setup record"));
        panel.setInformativeText(if item.active {
            ns_string!("Git may still be writing files here. Wait for it to finish, then reopen Review Setup.")
        } else {
            ns_string!("The device and folder identifiers match. Check the contents before dismissing the reminder. This check leaves files and trust settings unchanged.")
        });
        let mut paths = vec![("Checked folder", path.as_path())];
        if item.destination != path {
            paths.push(("Requested folder", item.destination.as_path()));
        }
        let area = locations(&paths);
        panel.setAccessoryView(Some(&area));
        panel.addButtonWithTitle(ns_string!("Close"));
        panel
            .addButtonWithTitle(ns_string!("Show in Finder"))
            .setEnabled(path.to_str().is_some());
        panel
            .addButtonWithTitle(ns_string!("Dismiss Reminder"))
            .setEnabled(!item.active);
        cancel_default(&panel);
        #[cfg(debug_assertions)]
        if self.setup_probe.is_some() {
            assert!(
                path.ends_with("Moved checkout")
                    && item.destination.ends_with("Pending checkout")
                    && !item.active
            );
            self.capture_alert("setup-moved", &panel);
            recovery::probe_press(&panel, 2, "Dismiss Reminder");
        }
        match panel.runModal() {
            1001 => self.session.request(Query::VerifySetup(item, path, true)),
            1002 if !item.active => self.session.request(Query::SetupNotices(Some(item), false)),
            _ => (),
        }
    }

    pub(crate) fn stopped_setup(&mut self, path: &Path, problem: &str) {
        let panel = NSAlert::new(mt());
        panel.setMessageText(ns_string!("Check the destination"));
        panel.setInformativeText(&ns(problem));
        let area = locations(&[("Requested folder", path)]);
        panel.setAccessoryView(Some(&area));
        panel.addButtonWithTitle(ns_string!("OK"));
        panel.addButtonWithTitle(ns_string!("Review Setup…"));
        cancel_default(&panel);
        #[cfg(debug_assertions)]
        if self.setup_probe.is_some() {
            assert!(matches!(self.ticks, 16 | 18));
            assert!(
                problem.contains("Canceled") && !problem.contains("private-marker"),
                "{problem}"
            );
            if self.ticks == 18 {
                assert!(problem.contains("after transfer"));
                self.capture_alert("setup-checkout-stopped", &panel);
            } else {
                self.capture_alert("setup-stopped", &panel);
            }
            recovery::probe_press(&panel, 0, "OK");
        }
        if panel.runModal() == 1001 {
            self.session.request(Query::SetupNotices(None, true));
        }
    }

    pub(crate) fn clear_setup_progress(&self) {
        if let Some(stop) = &self.setup_stop {
            stop.setHidden(true);
        }
        if let Some((title, bar)) = &self.setup_progress {
            title.setStringValue(ns_string!("Choose a local Git repository to begin."));
            // SAFETY: nil sender. This indicator belongs to the main window.
            unsafe { bar.stopAnimation(None) };
            bar.setIndeterminate(false);
            bar.setHidden(true);
        }
    }

    pub(crate) fn show_setup_progress(&self) {
        use arbor_app::Slot;
        let library = self.checkout.is_none();
        let reading = self.setup.is_some();
        let slot = if reading { Slot::Setup } else { Slot::Write };
        let progress = self.session.progress(slot);
        let stage = progress.map(|p| {
            let amount = p.amount.map(|s| format!("   ·   {s}")).unwrap_or_default();
            match p.percent {
                Some(percent) => format!("{}   ·   {percent}%{amount}", p.phase),
                None => p.phase.to_owned(),
            }
        });
        if let Some((when, verb, _)) = &self.setup {
            let elapsed = when.elapsed().as_secs();
            if library && let Some((title, bar)) = &self.setup_progress {
                let message = stage.as_deref().unwrap_or(verb);
                title.setStringValue(&ns(message));
                bar.setHidden(progress.is_none());
                if let Some(p) = progress {
                    if let Some(percent) = p.percent {
                        if bar.isIndeterminate() {
                            // SAFETY: nil sender on the main thread.
                            unsafe { bar.stopAnimation(None) };
                            bar.setIndeterminate(false);
                        }
                        bar.setDoubleValue(f64::from(percent));
                    } else if !bar.isIndeterminate() {
                        bar.setIndeterminate(true);
                        // SAFETY: nil sender on the main thread.
                        unsafe { bar.startAnimation(None) };
                    }
                }
                if let Some(stop) = &self.setup_stop {
                    stop.setHidden(false);
                }
                self.status
                    .setStringValue(&ns(&format!("{verb}   ·   {elapsed} s   ·   ⌘. to stop")));
            } else {
                self.status.setStringValue(&ns(&format!(
                    "{verb}   ·   {}   ·   {elapsed} s   ·   ⌘. to stop",
                    stage.as_deref().unwrap_or("In progress")
                )));
            }
        } else if let Some(stage) = stage {
            self.status
                .setStringValue(&ns(&format!("{stage}   ·   ⌘. to stop")));
        }
    }
}
