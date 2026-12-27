//! Direct URL handoff. No shell commands, Git staging or automatic continuation.
use super::*;
use arbor_domain::{Change, Side};
use objc2_foundation::{NSArray, NSBundle, NSError, NSURL, NSUserDefaults};
use std::{
    path::Path,
    sync::atomic::{AtomicU8, Ordering},
};

pub const EDIT_FILE: isize = 170;
pub const MERGE_FILE: isize = 171;

fn key(merge: bool) -> &'static NSString {
    if merge {
        ns_string!("ArborMergeApplication")
    } else {
        ns_string!("ArborEditorApplication")
    }
}
fn tool(merge: bool) -> Option<PathBuf> {
    let url = NSUserDefaults::standardUserDefaults().URLForKey(key(merge))?;
    url.isFileURL()
        .then(|| url.path().map(|p| PathBuf::from(p.to_string())))?
}
pub(super) fn tool_name(merge: bool) -> Option<String> {
    let path = tool(merge)?;
    Some(path.file_stem()?.to_str()?.to_owned())
}
fn tool_summary(merge: bool) -> String {
    let label = if merge {
        "Merge application"
    } else {
        "External editor"
    };
    let name = tool_name(merge);
    format!(
        "{label}    ·    {}",
        name.as_deref().unwrap_or("No application selected")
    )
}
fn file_url(path: &Path) -> Option<Retained<NSURL>> {
    if !path.is_absolute() {
        return None;
    }
    let url = NSURL::fileURLWithPath(&ns(path.to_str()?));
    (Path::new(&url.path()?.to_string()) == path).then_some(url)
}
fn application(path: &Path, repo: Option<&Checkout>) -> Option<Retained<NSURL>> {
    if path.extension()? != "app" || path.canonicalize().ok()? != path || !path.is_dir() {
        return None;
    }
    if let Some(s) = repo
        && [&s.root, &s.git_dir, &s.common]
            .iter()
            .any(|dir| path.starts_with(&dir.canonical))
    {
        return None;
    }
    let url = file_url(path)?;
    let bundle = NSBundle::bundleWithURL(&url)?;
    let id = bundle.bundleIdentifier()?;
    if id.to_string() == "dev.arbor.git" {
        return None;
    }
    let binary = PathBuf::from(bundle.executableURL()?.path()?.to_string())
        .canonicalize()
        .ok()?;
    if !binary.starts_with(path) || !binary.is_file() {
        return None;
    }
    Some(url)
}
fn choose_app(repo: Option<&Checkout>, merge: bool) -> Option<PathBuf> {
    let panel = NSOpenPanel::openPanel(mt());
    panel.setTitle(Some(ns_string!("Choose a trusted Mac application")));
    panel.setMessage(Some(ns_string!(
        "Arbor will send one working file. Choose an application that can edit a file in place."
    )));
    panel.setCanChooseDirectories(false);
    panel.setCanChooseFiles(true);
    panel.setTreatsFilePackagesAsDirectories(false);
    panel.setAllowsMultipleSelection(false);
    panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(ns_string!("/Applications"))));
    #[allow(deprecated)]
    panel.setAllowedFileTypes(Some(&NSArray::from_slice(&[ns_string!("app")])));
    if panel.runModal() != 1 {
        return None;
    }
    let path = PathBuf::from(panel.URL()?.path()?.to_string())
        .canonicalize()
        .ok()?;
    let Some(url) = application(&path, repo) else {
        invalid_application();
        return None;
    };
    NSUserDefaults::standardUserDefaults().setURL_forKey(Some(&url), key(merge));
    Some(path)
}
fn invalid_application() {
    ask(
        "Choose another application",
        "Select an installed application outside this repository in Arbor Settings.",
        &["OK"],
    );
}
impl Window {
    pub fn handoff_probe(&self) -> bool {
        cfg!(debug_assertions)
            && self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|s| s == "--handoff-probe")
    }
    pub fn configure_tool(&self, merge: bool) {
        if let Some(path) = tool(merge) {
            match ask(
                &tool_summary(merge),
                &path.display().to_string(),
                &["Cancel", "Change…", "Forget"],
            ) {
                1 => {}
                2 => {
                    NSUserDefaults::standardUserDefaults().removeObjectForKey(key(merge));
                    return;
                }
                _ => return,
            }
        }
        choose_app(self.checkout.as_deref(), merge);
    }
    fn disk_selection(&self) -> Option<Change> {
        if let Some(r) = &self.resolver {
            return (!r.stale).then(|| r.change());
        }
        if self.work.history || self.work.review || self.work.patch.is_none() {
            return None;
        }
        let table = &self.files.as_ref()?.table;
        if table.numberOfSelectedRows() != 1 {
            return None;
        }
        let c = self.work.rows.get(table.selectedRow() as usize)?.as_ref()?;
        (Some(c) == self.work.current.as_ref()).then(|| c.clone())
    }
    pub fn can_handoff(&self, tag: isize) -> bool {
        self.opening_file.is_none()
            && !self.session.pending(arbor_app::Slot::Inventory)
            && !self.session.pending(arbor_app::Slot::Export)
            && self.disk_selection().is_some_and(|c| {
                !c.submodule && c.code != b'D' && (tag == MERGE_FILE) == (c.side == Side::Conflict)
            })
    }
    pub fn request_handoff(&mut self, tag: isize) {
        if !self.allowed(tag) || self.probe {
            return;
        }
        let (Some(repo), Some(change)) = (self.checkout.clone(), self.disk_selection()) else {
            return;
        };
        let merge = tag == MERGE_FILE;
        let Some(app) = tool(merge).or_else(|| choose_app(Some(&repo), merge)) else {
            return;
        };
        let warning = if merge {
            "The app receives the current file on disk. Unsaved resolver edits stay in Arbor. Inspect the result before marking it resolved."
        } else {
            "The app receives the current file on disk, including any unstaged edits. Saving there leaves staging to you."
        };
        if ask(
            "Open the working file?",
            &format!(
                "{}\n{}\n\n{}\n\n{warning}",
                change.path.display(),
                arbor_domain::display_bytes(repo.root.canonical.as_os_str().as_encoded_bytes()),
                arbor_domain::display_bytes(app.as_os_str().as_encoded_bytes())
            ),
            &["Cancel", "Open File"],
        ) == 1
        {
            self.session.request(Query::OpenFile(repo, change, app));
        }
    }
    pub fn open_working_file(
        &mut self,
        repo: Arc<Checkout>,
        change: Change,
        app: PathBuf,
        file: PathBuf,
    ) {
        if self.checkout.as_ref() != Some(&repo)
            || self.stale_banner.is_some()
            || self.panel.is_some()
            || self.disk_selection().as_ref() != Some(&change)
            || self.session.pending(arbor_app::Slot::Write)
        {
            return;
        }
        let Some(tool_url) = application(&app, Some(&repo)) else {
            invalid_application();
            return;
        };
        let Some(url) = file_url(&file) else {
            ask(
                "Unable to open file",
                "This path cannot be represented as a local file URL.",
                &["OK"],
            );
            return;
        };
        let urls = NSArray::from_retained_slice(&[url]);
        let config = NSWorkspaceOpenConfiguration::configuration();
        config.setAddsToRecentItems(false);
        // Only the disposable receiver probe can submit the request.
        // No probe changes the user's choice of editor.
        if self.probe {
            assert_eq!(file, repo.root.canonical.join("README.md"));
            assert!(!config.addsToRecentItems());
            assert_eq!(urls.count(), 1);
            assert_eq!(self.ticks, 544);
            if !self.handoff_probe() {
                self.ticks = 545;
                eprintln!("Validated single local file and application URLs. No external launch.");
                return;
            }
            assert_eq!(
                app,
                repo.root
                    .canonical
                    .parent()
                    .unwrap()
                    .join("Arbor Fixture Receiver.app")
            );
        }
        let outcome = Arc::new(AtomicU8::new(0));
        self.opening_file = Some(outcome.clone());
        let block = block2::RcBlock::new(
            move |running: *mut NSRunningApplication, error: *mut NSError| {
                outcome.store(
                    if !error.is_null() || running.is_null() {
                        2
                    } else {
                        1
                    },
                    Ordering::Release,
                )
            },
        );
        NSWorkspace::sharedWorkspace()
            .openURLs_withApplicationAtURL_configuration_completionHandler(
                &urls,
                &tool_url,
                &config,
                Some(&block),
            );
    }
    pub fn check_handoff(&mut self) {
        if let Some(result) = &self.opening_file {
            let state = result.load(Ordering::Acquire);
            if state != 0 {
                self.opening_file = None;
                if state == 2 {
                    assert!(
                        !self.probe,
                        "NSWorkspace could not launch the fixture receiver"
                    );
                    ask(
                        "The application could not open the file",
                        "Check file access or choose another application in Arbor Settings.",
                        &["OK"],
                    );
                }
            }
        }
    }
}
