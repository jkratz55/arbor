//! All pages and jumps are pinned to the same snapshot, including on Back.
use super::*;
use arbor_domain::history::{CommitInfo, TRACE_PAGE, Trace, TracePage};

const PREVIOUS_PAGE: isize = 163;
pub const NEXT_PAGE: isize = 164;
pub const SWITCH_TRACE: isize = 165;
pub const TRACE_PARENT: isize = 166;

#[derive(Clone, PartialEq, Eq)]
pub struct TraceLocation {
    pub request: Trace,
    pub row: usize,
    list_y: i64,
    pub detail_y: i64,
}

impl Window {
    pub fn load_trace(&mut self, request: Trace) {
        if let Some(repo) = self.checkout.clone() {
            self.work.trace_restore = None;
            self.status
                .setStringValue(ns_string!("Loading file information…"));
            self.session.request(Query::Trace(repo, request))
        }
    }
    pub fn trace_rows(&mut self, page: TracePage) {
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let r = &page.request;
        let title = if r.blame { "Blame" } else { "File History" };
        if page.rows.is_empty() {
            self.status.setStringValue(&ns(if r.blame {
                "No lines at this commit."
            } else {
                "No file history found at this commit."
            }));
            return;
        }
        let saved = self.work.trace_restore.take().filter(|s| s.request == *r);
        let heading = format!("{title}    /    {}", r.path.display());
        let unit = if r.blame { "Lines" } else { "Commits" };
        let note = if r.blame {
            "Attribution at the selected commit"
        } else {
            "Git follows renames when it can detect them"
        };
        let summary = format!(
            "{unit} {}–{}     /     {}     /     {note}{}",
            r.offset + 1,
            r.offset + page.rows.len(),
            r.id.short(),
            if snapshot.features.shallow.is_some() {
                "    ·    Shallow history"
            } else {
                ""
            }
        );
        let rows = page
            .rows
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let date = item.time.map_or_else(|| "Invalid date".into(), timestamp);
                let date = date.split_whitespace().next().unwrap_or_default();
                Row::Record {
                    title: if r.blame {
                        format!("{:>4}     {}", r.offset + i + 1, item.text)
                    } else {
                        item.text.clone()
                    },
                    subtitle: format!("{date}    {}", item.author),
                    badge: item.id.short().to_owned(),
                    warning: false,
                }
            })
            .collect();
        let switch = if r.blame { "File History" } else { "Blame" };
        self.start_panel();
        let mut p = Panel::mount(
            &self.canvas(),
            Mode::Trace(page, vec![]),
            &heading,
            &summary,
            &[
                ("Previous Page", PREVIOUS_PAGE),
                ("Next Page", NEXT_PAGE),
                (switch, SWITCH_TRACE),
                ("Show Parent", TRACE_PARENT),
                ("Show in History", REVEAL),
            ],
        );
        p.list.rows(rows);
        p.list.select(saved.as_ref().map_or(0, |s| s.row));
        p.update(&snapshot);
        self.status = p.footer.clone();
        self.window.makeFirstResponder(Some(&p.list.table));
        if let Some(saved) = saved {
            p.list
                .table
                .scrollPoint(NSPoint::new(0., saved.list_y as f64));
            // Restore the detail offset after its pinned commit metadata arrives.
            self.work.trace_restore = Some(saved);
        }
        p.load_inventory(&mut self.session, &snapshot);
        self.panel = Some(p)
    }
    pub fn trace_command(&mut self, tag: isize) {
        let (Some(p), Some(s)) = (&mut self.panel, &self.snapshot) else {
            return;
        };
        p.update(s);
        let Mode::Trace(page, parents) = &p.mode else {
            return;
        };
        let Some(row) = page.rows.get(p.selected as usize) else {
            return;
        };
        if p.controls.iter().any(|b| b.tag() == tag && !b.isEnabled()) {
            return;
        }
        let mut request = page.request.clone();
        match tag {
            REVEAL => {
                let id = row.id.clone();
                return self.reveal(id);
            }
            TRACE_PARENT => {
                let index = if parents.len() > 1 {
                    let options = parents
                        .iter()
                        .enumerate()
                        .map(|(i, id)| format!("Parent {}    {}", i + 1, id.full()))
                        .collect::<Vec<_>>();
                    let Some(i) = choose(
                        "Choose a parent",
                        "Show this commit in History.",
                        &options,
                        "Show",
                    ) else {
                        return;
                    };
                    i
                } else {
                    0
                };
                if let Some(id) = parents.get(index).cloned() {
                    self.reveal(id)
                }
                return;
            }
            NEXT_PAGE if page.more => request.offset += TRACE_PAGE,
            PREVIOUS_PAGE if request.offset >= TRACE_PAGE => request.offset -= TRACE_PAGE,
            SWITCH_TRACE => {
                request.blame = !request.blame;
                request.offset = 0;
            }
            REFRESH => {}
            _ => return,
        }
        self.load_trace(request)
    }
}

impl Panel {
    pub fn trace_location(&self) -> Option<TraceLocation> {
        let Mode::Trace(page, _) = &self.mode else {
            return None;
        };
        Some(TraceLocation {
            request: page.request.clone(),
            row: self.list.table.selectedRow().max(0) as usize,
            list_y: self.list.table.visibleRect().origin.y.round() as i64,
            detail_y: self.detail.visibleRect().origin.y.round() as i64,
        })
    }
    pub fn trace_selection(&mut self, s: &Snapshot) {
        let Mode::Trace(page, parents) = &mut self.mode else {
            return;
        };
        parents.clear();
        self.controls[0].setEnabled(page.request.offset >= TRACE_PAGE);
        self.controls[1].setEnabled(page.more);
        self.controls[3].setEnabled(false);
        self.controls[4].setEnabled(false);
        let Some(item) = page.rows.get(self.selected as usize) else {
            self.heading.setStringValue(ns_string!("Select a row"));
            self.info.setStringValue(ns_string!(""));
            self.detail.setString(ns_string!(""));
            return;
        };
        self.controls[4].setEnabled(true);
        let position = if let Some(line) = item.original_line {
            format!(
                "Line {}    ·    Source line {line}",
                page.request.offset + self.selected as usize + 1
            )
        } else {
            format!(
                "Commit {}",
                page.request.offset + self.selected as usize + 1
            )
        };
        self.heading
            .setStringValue(&ns(&format!("{position}    /    {}", item.id.short())));
        self.info.setStringValue(&ns(&format!(
            "{}    ·    {}",
            item.author,
            item.time.map_or_else(|| "Invalid date".into(), timestamp)
        )));
        self.detail.setString(&ns(&format!(
            "{}\n\n{}\n\nLoading commit…",
            item.text,
            item.id.full()
        )));
        self.footer.setStringValue(&ns(if self.stale {
            "Checkout changed. Inspecting the original snapshot."
        } else if s.features.shallow.is_some() {
            "Shallow repository. Earlier history may be missing."
        } else if item.boundary {
            "History boundary. This may be the root commit."
        } else {
            "Show in History opens the selected commit. Use Back to return here."
        }));
    }
    pub fn trace_info(&mut self, info: &CommitInfo) {
        let Mode::Trace(page, parents) = &mut self.mode else {
            return;
        };
        let Some(item) = page
            .rows
            .get(self.selected as usize)
            .filter(|row| row.id == info.id)
        else {
            return;
        };
        parents.clone_from(&info.parents);
        self.controls[3].setEnabled(!parents.is_empty());
        self.controls[3].setTitle(&ns(if parents.len() > 1 {
            "Show Parent…"
        } else {
            "Show Parent"
        }));
        let line = if page.request.blame {
            format!("{}\n\n", item.text)
        } else {
            String::new()
        };
        let lineage = if info.shallow {
            "Unavailable at shallow boundary".into()
        } else if parents.is_empty() {
            "None visible".into()
        } else {
            parents
                .iter()
                .map(|p| p.full())
                .collect::<Vec<_>>()
                .join("\n          ")
        };
        self.detail.setString(&ns(&format!("{line}{}\n\nCommit    {}\nAuthor    {}\nDate      {}\nParents   {}\n\nSnapshot  {}\nPath      {}",info.message,info.id.full(),info.author,info.authored,lineage,page.request.id.full(),page.request.path.display())));
        self.detail.scrollRangeToVisible(NSRange::new(0, 0));
    }
}
