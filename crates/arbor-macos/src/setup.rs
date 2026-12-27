use super::*;
use arbor_app::SetupReview;
use arbor_domain::{display_bytes, endpoint::Address};
use std::os::unix::ffi::OsStrExt;

struct Form {
    area: Retained<NSView>,
    field: Retained<NSTextField>,
    hint: Retained<NSTextField>,
}

pub(super) const CHECK: &str = "Checking location";

impl Window {
    pub(super) fn choose_setup(&mut self, clone: bool) {
        let source = if clone {
            let Some(url) = prompt(
                "Clone repository",
                "Use a trusted HTTPS or SSH address without passwords or tokens. Git will use configured credential helpers or your SSH agent.",
                "https://host/owner/project.git",
                "Choose Location…",
            ) else {
                return;
            };
            Some(url.trim().to_owned())
        } else {
            None
        };
        let address = match source.as_deref().map(Address::parse).transpose() {
            Ok(parsed) => parsed,
            Err(error) => {
                ask("Check the repository address", error, &["OK"]);
                return;
            }
        };
        let existing = if clone {
            false
        } else {
            match ask(
                "Create repository",
                "Choose a project folder or create a new one. Existing files remain unstaged.",
                &["Cancel", "New Folder…", "Existing Folder…"],
            ) {
                1 => false,
                2 => true,
                _ => return,
            }
        };
        let folder = if existing {
            let panel = NSOpenPanel::openPanel(mt());
            panel.setCanChooseFiles(false);
            panel.setCanChooseDirectories(true);
            panel.setAllowsMultipleSelection(false);
            if panel.runModal() != 1 {
                return;
            }
            panel.URL()
        } else {
            let panel = NSSavePanel::savePanel(mt());
            panel.setTitle(Some(&ns(if clone {
                "Clone into a new folder"
            } else {
                "Create repository"
            })));
            panel.setNameFieldStringValue(&ns(address
                .as_ref()
                .map_or("New Repository", Address::suggested_folder)));
            panel.setMessage(Some(ns_string!("Choose a new folder outside any existing repository. You can review the location before continuing.")));
            panel.setPrompt(Some(ns_string!("Continue")));
            if panel.runModal() != 1 {
                return;
            }
            panel.URL()
        };
        let Some(path) = folder.and_then(|u| u.path()) else {
            return;
        };
        let destination = PathBuf::from(path.to_string());
        self.setup = Some((std::time::Instant::now(), CHECK, destination.clone()));
        self.session.request(Query::ReviewSetup {
            source,
            destination,
            existing,
        });
    }

    pub(super) fn confirm_setup(&mut self, review: SetupReview) {
        let panel = NSAlert::new(mt());
        let (title, message, verb) = if review.source.is_some() {
            (
                "Clone this repository?",
                "Git may run configured filters and hooks during checkout. Continue only if you trust the source.",
                "Clone",
            )
        } else if review.nonempty {
            (
                "Initialize this nonempty folder?",
                "Git will add repository metadata. Existing files will stay in place and remain unstaged.",
                "Create",
            )
        } else {
            (
                "Create this repository?",
                "Git will initialize an empty repository in the folder below.",
                "Create",
            )
        };
        let form = match preview(&review) {
            Ok(controls) => controls,
            Err(message) => {
                ask("Check the repository address", message, &["OK"]);
                return;
            }
        };
        panel.setMessageText(&ns(title));
        panel.setInformativeText(&ns(message));
        panel.setAccessoryView(Some(&form.area));
        panel.window().setInitialFirstResponder(Some(&form.field));
        panel.addButtonWithTitle(ns_string!("Cancel"));
        panel.addButtonWithTitle(&ns(verb));
        cancel_default(&panel);
        #[cfg(debug_assertions)]
        if self.setup_probe.is_some() && matches!(self.ticks, 15 | 17) {
            assert!(review.source.is_some() && form.field.stringValue().is_empty());
            self.check_open_panel(&panel, "setup-clone", 1, "Clone");
        } else if let Some(path) = &self.setup_probe {
            assert!(matches!(self.ticks, 1 | 2) && review.nonempty && review.source.is_none());
            assert_eq!(path, &review.destination);
            assert_eq!(form.field.stringValue().to_string(), "trunk");
            if self.ticks == 1 {
                probe::exercise_approval(&review);
            }
            if self.ticks == 2 {
                probe::type_initial_branch(form.field.clone());
            }
            self.check_open_panel(
                &panel,
                "open-create",
                usize::from(self.ticks == 2),
                "Create",
            );
        }
        let Some(branch) =
            modal_input::branch(&panel, &form.field, &form.hint, review.source.is_some())
        else {
            self.status.setStringValue(ns_string!("Setup canceled"));
            return;
        };
        #[cfg(debug_assertions)]
        if self.setup_probe.is_some() && matches!(self.ticks, 15 | 17) {
            assert!(branch.is_empty());
        } else if self.setup_probe.is_some() {
            assert_eq!(
                branch, "feature/start",
                "Branch changed during confirmation"
            );
        }
        self.setup = Some((std::time::Instant::now(), verb, review.destination.clone()));
        self.session.request(Query::Setup(review, branch));
    }

    #[cfg(debug_assertions)]
    pub(super) fn probe_clone_preview(&self) {
        let review = probe::clone_review();
        let Form { area, field, .. } = preview(&review).unwrap();
        assert!(field.stringValue().is_empty());
        field.setStringValue(ns_string!("release/candidate"));
        self.window.contentView().unwrap().addSubview(&area);
        self.capture_view("clone-preview", &area);
        area.removeFromSuperview();
        assert_eq!(field.stringValue().to_string(), "release/candidate");
        eprintln!(
            "Rendered SSH host, source, destination and optional branch without network access."
        );
    }
}

fn preview(review: &SetupReview) -> Result<Form, &'static str> {
    let source = review.source.as_deref().map(Address::parse).transpose()?;
    let area = view(rect(
        0.,
        0.,
        560.,
        if source.is_some() { 300. } else { 185. },
    ));
    fill(&area, &NSColor::windowBackgroundColor());
    if let Some(address) = source {
        let header = format!("{}    ·    {}", address.protocol, address.host);
        let text = label(&area, &header, rect(3., 266., 551., 25.), FIXED, 16., true);
        text.setTextColor(Some(&action_color()));
        text.setSelectable(true);
        text.setToolTip(Some(&ns(&header)));
        let url = editor(
            &area,
            rect(0., 196., 560., 65.),
            FIXED,
            false,
            "Repository address",
        );
        url.setBackgroundColor(&canvas_color());
        url.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(13., 0.)));
        url.setString(&ns(review.source.as_deref().unwrap()));
    }
    label(
        &area,
        "Local folder",
        rect(3., 157., 550., 23.),
        FIXED,
        14.,
        true,
    );
    let location = editor(
        &area,
        rect(0., 89., 560., 64.),
        FIXED,
        false,
        "Resolved location",
    );
    location.setBackgroundColor(&canvas_color());
    location.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(13., 0.)));
    location.setString(&ns(&display_bytes(
        review.destination.as_os_str().as_bytes(),
    )));
    let title = if source.is_some() {
        "Branch (optional)"
    } else {
        "Initial branch"
    };
    label(&area, title, rect(3., 48., 150., 24.), FIXED, 13., true);
    let branch = NSTextField::initWithFrame(NSTextField::alloc(mt()), rect(154., 45., 404., 28.));
    branch.setAutomaticTextCompletionEnabled(false);
    branch.setUsesSingleLineMode(true);
    if source.is_none() {
        if let Some(name) = &review.initial_branch
            && arbor_domain::branch::validate(name).is_ok()
        {
            branch.setStringValue(&ns(name));
        }
        branch.setPlaceholderString(Some(ns_string!("Branch name")));
    } else {
        branch.setPlaceholderString(Some(ns_string!("Remote default")));
    }
    branch.setAccessibilityLabel(Some(&ns(title)));
    area.addSubview(&branch);
    let note = if source.is_some() {
        "Leave blank to check out the remote’s default branch."
    } else {
        "Your first commit will go on this branch. Files will stay unstaged."
    };
    let hint = label(&area, note, rect(3., 5., 550., 23.), FIXED, 13., false);
    hint.setToolTip(Some(&ns(note)));
    hint.setTextColor(Some(&secondary_color()));
    Ok(Form {
        area,
        field: branch,
        hint,
    })
}

mod notices;
#[cfg(debug_assertions)]
mod probe;

use std::path::Path;
pub(super) fn path_text(path: &Path) -> String {
    display_bytes(path.as_os_str().as_bytes())
}

/// Give each location a separately selectable and scrollable value. A newline
/// or direction override in a path must never look like another labelled row.
fn locations(rows: &[(&str, &Path)]) -> Retained<NSView> {
    let height = rows.len() as f64 * 82.;
    let area = view(rect(0., 0., 544., height));
    fill(&area, &NSColor::windowBackgroundColor());
    for (i, (name, path)) in rows.iter().enumerate() {
        let y = height - (i + 1) as f64 * 82.;
        let heading = label(&area, name, rect(3., y + 58., 538., 22.), FIXED, 13., true);
        if i == 0 {
            heading.setTextColor(Some(&action_color()));
        }
        let field = editor(&area, rect(0., y + 5., 544., 52.), FIXED, false, name);
        field.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(12., 0.)));
        field.setBackgroundColor(&canvas_color());
        let value = ns(&path_text(path));
        field.setString(&value);
        field.setToolTip(Some(&value));
        field.scrollRangeToVisible(NSRange::new(0, 0));
    }
    area
}

impl Window {
    pub(super) fn offer_creation(
        &mut self,
        requested: PathBuf,
        folder: arbor_domain::FileIdentity,
    ) {
        // Restoration and bookmark repair can never turn into initialization.
        let reason = "This folder no longer contains a Git repository.";
        if self.restoring.take().is_some() {
            self.status
                .setStringValue(ns_string!("A saved location is no longer a repository."));
            return;
        }
        if let Some(old) = self
            .opening_bookmark
            .take()
            .or_else(|| self.relocating.take())
        {
            self.missing_bookmark(old, reason);
            return;
        }
        let panel = NSAlert::new(mt());
        panel.setMessageText(ns_string!("No Git repository found"));
        panel.setInformativeText(ns_string!("You can create a repository here. Review the folder and initial branch before Git makes any changes."));
        let mut paths = vec![("Project folder", folder.canonical.as_path())];
        if requested != folder.canonical {
            paths.push(("Selected location", requested.as_path()));
        }
        let area = locations(&paths);
        panel.setAccessoryView(Some(&area));
        panel.addButtonWithTitle(ns_string!("Cancel"));
        panel.addButtonWithTitle(ns_string!("Review Creation…"));
        panel.addButtonWithTitle(ns_string!("Open Another Folder…"));
        cancel_default(&panel);
        #[cfg(debug_assertions)]
        if self.setup_probe.is_some() {
            assert!(self.ticks <= 2);
            self.check_open_panel(
                &panel,
                "open-folder",
                if self.ticks == 0 { 0 } else { 1 },
                "Review Creation…",
            );
        }
        match panel.runModal() {
            1001 => {
                self.setup = Some((std::time::Instant::now(), CHECK, folder.canonical.clone()));
                self.session.request(Query::ReviewFolder(requested, folder));
            }
            1002 => self.command(OPEN),
            _ => self
                .status
                .setStringValue(ns_string!("Folder left unchanged")),
        }
    }

    /// Trust belongs to an exact checkout identity. A saved decision never
    /// silently expands a selected subfolder or link into a different root.
    pub(super) fn confirm_open(
        &self,
        repo: &Checkout,
        trusted: bool,
        selected: Option<&Path>,
        relocated: Option<&Path>,
    ) -> Option<bool> {
        if self.probe {
            #[cfg(debug_assertions)]
            if self.setup_probe.is_none() {
                return Some(true);
            }
            #[cfg(not(debug_assertions))]
            return Some(true);
        }
        let known = trusted && relocated.is_none();
        if known && selected.is_none() {
            return Some(true);
        }
        let panel = NSAlert::new(mt());
        let mut paths = vec![(
            if repo.bare {
                "Bare repository"
            } else {
                "Repository root"
            },
            repo.root.canonical.as_path(),
        )];
        if let Some(path) = selected {
            paths.push(("Selected location", path));
        }
        if repo.git_dir != repo.common
            || !repo.bare && repo.git_dir.canonical != repo.root.canonical.join(".git")
        {
            paths.push(("Git directory", repo.git_dir.canonical.as_path()));
        }
        if repo.common != repo.git_dir {
            paths.push(("Shared Git data", repo.common.canonical.as_path()));
        }
        if let Some(old) = relocated {
            paths.push(("Previous bookmark", old));
        }
        let title = if known {
            "Open the resolved repository?"
        } else {
            "Trust this repository?"
        };
        panel.setMessageText(&ns(title));
        let mut lines = Vec::new();
        if selected.is_some() {
            lines.push("The selected location resolves to the repository shown below. Opening it gives Arbor access to the full repository.");
        }
        if repo.bare {
            lines.push("This bare repository opens in History. It has no working files.");
        }
        if relocated.is_some() {
            lines.push("Opening replaces the previous bookmark. Drafts and recovery copies stay with the old checkout identity.");
        }
        if !known {
            lines.push("Git settings, filters and hooks here can run programs on this Mac. Continue only if you trust this repository.");
        }
        panel.setInformativeText(&ns(&lines.join("\n\n")));
        let area = locations(&paths);
        panel.setAccessoryView(Some(&area));
        panel.addButtonWithTitle(ns_string!("Cancel"));
        if known {
            panel.addButtonWithTitle(ns_string!("Open Repository"));
        } else {
            panel.addButtonWithTitle(ns_string!("Trust Once"));
            panel.addButtonWithTitle(ns_string!("Trust This Checkout"));
        }
        cancel_default(&panel);
        #[cfg(debug_assertions)]
        if self.setup_probe.is_some() {
            self.check_trust_panel(&panel, repo, known, selected);
        }
        match panel.runModal() {
            1001 => Some(known),
            1002 if !known => Some(true),
            _ => {
                self.status.setStringValue(ns_string!("Open canceled"));
                None
            }
        }
    }
}

pub(super) fn cancel_default(panel: &NSAlert) {
    panel.layout();
    let cancel = panel.buttons().objectAtIndex(0);
    if let Some(cell) = cancel
        .cell()
        .and_then(|c| c.downcast::<NSButtonCell>().ok())
    {
        panel.window().setDefaultButtonCell(Some(&cell));
    }
}
