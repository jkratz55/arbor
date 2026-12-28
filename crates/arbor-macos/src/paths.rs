//! Search all names in one pinned Git tree. Only materialize a page of
//! AppKit labels. Original byte paths remain authoritative through filtering.
use super::*;
use arbor_domain::{Oid, RepoPath, history::Trace};

const PAGE: usize = 200;
const EARLIER: isize = 167;
pub const LATER: isize = 168;
pub const INSPECT_FILE: isize = 169;

pub struct FilePicker {
    id: Oid,
    blame: bool,
    files: Arc<Vec<RepoPath>>,
    pub filter: Retained<NSSearchField>,
    query: String,
    matches: Vec<usize>,
    offset: usize,
    pending: bool,
}
impl FilePicker {
    fn selected(&self, row: isize) -> Option<&RepoPath> {
        let row = usize::try_from(row).ok()?;
        if row >= PAGE || self.pending {
            return None;
        }
        self.files.get(*self.matches.get(self.offset + row)?)
    }
}
impl Window {
    pub fn history_files(&mut self, id: Oid, files: Vec<RepoPath>, blame: bool) {
        let Some(s) = self.snapshot.clone() else {
            return;
        };
        self.start_panel();
        let filter = NSSearchField::new(mt());
        filter.setSendsWholeSearchString(true);
        filter.setTag(INSPECT_FILE);
        // SAFETY: invoke: expects an NSControl sender. Typing is observed
        // independently, so only submit the action for a whole query.
        unsafe { filter.setAction(Some(sel!(invoke:))) };
        filter.setPlaceholderString(Some(ns_string!("Filter paths")));
        filter.setAccessibilityLabel(Some(ns_string!("Filter paths at this commit")));
        let count = files.len();
        let summary = format!(
            "{}    /    {count} files    /    {}",
            id.short(),
            if blame { "Blame" } else { "File History" }
        );
        let picker = FilePicker {
            id,
            blame,
            files: Arc::new(files),
            filter: filter.clone(),
            query: String::new(),
            matches: (0..count).collect(),
            offset: 0,
            pending: false,
        };
        let mut p = Panel::mount(
            &self.canvas(),
            Mode::Paths(picker),
            "Choose a file",
            &summary,
            &[
                ("Previous Page", EARLIER),
                ("Next Page", LATER),
                (
                    if blame {
                        "Show Blame"
                    } else {
                        "Show File History"
                    },
                    INSPECT_FILE,
                ),
            ],
        );
        p.list.table.setTag(INSPECT_FILE);
        // SAFETY: the application's invoke: action accepts the sending table.
        unsafe { p.list.table.setDoubleAction(Some(sel!(invoke:))) }
        p.list.table.setRowHeight(42.);
        p.path_page();
        p.update(&s);
        self.status = p.footer.clone();
        self.panel = Some(p);
        self.window.makeFirstResponder(Some(&filter));
    }
    pub fn path_command(&mut self, tag: isize) {
        let (Some(p), Some(s)) = (&mut self.panel, &self.snapshot) else {
            return;
        };
        p.filter_paths(&mut self.session);
        let Mode::Paths(data) = &mut p.mode else {
            return;
        };
        if tag == FIND {
            self.window.makeFirstResponder(Some(&data.filter));
            return;
        }
        if data.pending || self.session.pending(arbor_app::Slot::Inventory) {
            return;
        }
        match tag {
            EARLIER if data.offset >= PAGE => data.offset -= PAGE,
            LATER if data.offset + PAGE < data.matches.len() => data.offset += PAGE,
            INSPECT_FILE => {
                let Some(path) = data.selected(p.list.table.selectedRow()).cloned() else {
                    return;
                };
                let request = Trace {
                    id: data.id.clone(),
                    path,
                    offset: 0,
                    blame: data.blame,
                };
                self.load_trace(request);
                return;
            }
            _ => return,
        }
        p.path_page();
        p.update(s);
        self.window.makeFirstResponder(Some(&p.list.table));
    }
}

impl Panel {
    /// A failed refresh canceled whatever this panel was loading.
    pub fn reload(&mut self, session: &mut Session) {
        self.selected = -2;
        if let Mode::Paths(data) = &self.mode
            && data.pending
        {
            session.request(Query::FilterFiles(data.files.clone(), data.query.clone()));
        }
    }
    pub fn filter_paths(&mut self, session: &mut Session) {
        let Mode::Paths(data) = &mut self.mode else {
            return;
        };
        let query = data.filter.stringValue().to_string();
        if query == data.query {
            return;
        }
        data.query = query.clone();
        data.pending = true;
        data.offset = 0;
        data.matches.clear();
        for b in &self.controls {
            b.setEnabled(false)
        }
        self.list.rows(vec![]);
        self.selected = -2;
        session.request(Query::FilterFiles(data.files.clone(), query));
    }
    pub fn filtered_paths(&mut self, query: String, matched: Vec<usize>) {
        let Mode::Paths(data) = &mut self.mode else {
            return;
        };
        if query != data.query || query != data.filter.stringValue().to_string() {
            return;
        }
        data.matches = matched;
        data.pending = false;
        self.path_page();
    }
    fn path_page(&mut self) {
        let Mode::Paths(data) = &self.mode else {
            return;
        };
        let entries = data
            .matches
            .iter()
            .skip(data.offset)
            .take(PAGE)
            .map(|i| Row::Title(data.files[*i].display()))
            .collect();
        self.list.rows(entries);
        self.list.select(0);
        self.selected = -2;
    }
    pub fn path_selection(&mut self) {
        let Mode::Paths(data) = &self.mode else {
            return;
        };
        self.controls[0].setEnabled(data.offset > 0);
        self.controls[1].setEnabled(data.offset + PAGE < data.matches.len());
        let selected = data.selected(self.selected);
        self.controls[2].setEnabled(selected.is_some());
        let end = (data.offset + PAGE).min(data.matches.len());
        let range = if data.pending {
            "Searching all paths…".into()
        } else if end == 0 {
            "No matches".into()
        } else {
            format!(
                "Files {}–{} of {}",
                data.offset + 1,
                end,
                data.matches.len()
            )
        };
        self.footer.setStringValue(&ns(&range));
        self.heading
            .setStringValue(&ns(&if let Some(path) = selected {
                path.display()
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_string()
            } else {
                range
            }));
        self.info.setStringValue(&ns(&if self.stale {
            format!("Checkout changed. Still showing {}.", data.id.short())
        } else {
            format!("Snapshot    {}", data.id.short())
        }));
        self.detail.setString(&ns(&selected.map_or_else(
            || {
                if data.pending {
                    "".into()
                } else {
                    "Try a different part of the path.".into()
                }
            },
            |path| format!("{}\n\n{}", path.display(), data.id.full()),
        )));
        self.detail.scrollRangeToVisible(NSRange::new(0, 0));
    }
}
