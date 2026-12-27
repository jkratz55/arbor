//! Pane traversal supplements the system key-view loop. Keep text editing and
//! marked input in the responder chain, including the window's field editor.
use super::*;

pub const NEXT_PANE: isize = 172;
pub const PREVIOUS_PANE: isize = 173;
pub const PREVIOUS_SECTION: isize = 174;
pub const NEXT_SECTION: isize = 175;

/// Logical responders only. The window's field editor is reused between fields.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Pane {
    Refs,
    Rows,
    Filter(NSRange),
    Inspector,
    Before,
    After,
    Summary(i64, NSRange),
    Body(i64, NSRange),
}

fn owns_focus(v: &NSView, responder: &NSResponder) -> bool {
    std::ptr::eq(v as &NSResponder, responder)
        || v.downcast_ref::<NSControl>()
            .and_then(|c| c.currentEditor())
            .is_some_and(|e| std::ptr::eq(&*e as &NSResponder, responder))
}

impl Window {
    pub(super) fn active_pane(&self) -> Option<Pane> {
        let responder = self.window.firstResponder()?;
        let active = |v: &NSView| owns_focus(v, &responder);
        let w = &self.work;
        let range = || {
            responder
                .downcast_ref::<NSTextView>()
                .map(NSTextInputClient::selectedRange)
        };
        if w.filter.as_ref().is_some_and(|v| active(v)) {
            Some(Pane::Filter(range()?))
        } else if w.compose.subject.as_ref().is_some_and(|v| active(v)) {
            Some(Pane::Summary(w.compose.revision, range()?))
        } else if w.compose.body.as_ref().is_some_and(|v| active(v)) {
            Some(Pane::Body(w.compose.revision, range()?))
        } else if self.files.as_ref().is_some_and(|v| active(&v.table)) {
            Some(Pane::Rows)
        } else if w.refs.as_ref().is_some_and(|v| active(&v.table)) {
            Some(Pane::Refs)
        } else if w.inspector.as_ref().is_some_and(|v| active(&v.body)) {
            Some(Pane::Inspector)
        } else if self.detail.as_ref().is_some_and(|v| active(v)) {
            Some(Pane::Before)
        } else if w.other.as_ref().is_some_and(|v| active(v)) {
            Some(Pane::After)
        } else {
            None
        }
    }

    // Restore the responder now, never from a later asynchronous patch reply.
    pub(super) fn restore_pane(&self, pane: Option<Pane>) {
        let Some(pane) = pane else { return };
        let w = &self.work;
        let view: Option<&NSView> = match pane {
            Pane::Refs => w.refs.as_ref().map(|v| &*v.table as &NSView),
            Pane::Rows => None,
            Pane::Filter(_) => w.filter.as_deref().map(|v| v as &NSView),
            Pane::Inspector => w.inspector.as_ref().map(|v| &*v.body as &NSView),
            Pane::Before => self.detail.as_deref().map(|v| v as &NSView),
            Pane::After => w
                .other
                .as_deref()
                .or(self.detail.as_deref())
                .map(|v| v as &NSView),
            Pane::Summary(..) => w.compose.subject.as_deref().map(|v| v as &NSView),
            Pane::Body(..) => w.compose.body.as_deref().map(|v| v as &NSView),
        };
        let Some(target) = view
            .filter(|v| !v.isHiddenOrHasHiddenAncestor())
            .or_else(|| self.files.as_ref().map(|v| &*v.table as &NSView))
        else {
            return;
        };
        if !self.window.makeFirstResponder(Some(target)) {
            return;
        }
        let Some(editor) = self
            .window
            .firstResponder()
            .and_then(|v| v.downcast::<NSTextView>().ok())
        else {
            return;
        };
        let length = editor.string().length();
        let range = match pane {
            Pane::Filter(r) => r,
            Pane::Summary(rev, r) | Pane::Body(rev, r) if rev == w.compose.revision => r,
            Pane::Summary(..) | Pane::Body(..) => NSRange::new(length, 0),
            _ => return,
        };
        if range.location.saturating_add(range.length) <= length {
            editor.setSelectedRange(range);
            editor.scrollRangeToVisible(range);
        }
    }
}

impl Window {
    pub fn composing(&self) -> bool {
        self.window.firstResponder().is_some_and(|r| {
            r.downcast_ref::<NSTextView>()
                .is_some_and(NSTextInputClient::hasMarkedText)
        })
    }
    fn panes(&self) -> Vec<&NSView> {
        let mut panes: Vec<&NSView> = Vec::new();
        if let Some(p) = &self.palette {
            panes.extend(p.focus_targets());
        } else if let Some(p) = &self.panel {
            if let Mode::Paths(data) = &p.mode {
                panes.push(&data.filter)
            }
            panes.push(&p.list.table);
            panes.push(&p.detail);
        } else if let Some(r) = &self.resolver {
            panes.extend(r.focus_targets());
        } else {
            if let Some(refs) = &self.work.refs {
                panes.push(&refs.table)
            }
            if let Some(list) = &self.files {
                panes.push(&list.table)
            }
            if let Some(inspector) = &self.work.inspector {
                panes.push(&inspector.body)
            }
            if let Some(text) = &self.detail {
                panes.push(text)
            }
            if let Some(text) = &self.work.other {
                panes.push(text)
            }
            if let Some(field) = &self.work.compose.subject {
                panes.push(field)
            }
            if let Some(body) = &self.work.compose.body {
                panes.push(body)
            }
        }
        panes.retain(|v| {
            v.window().as_ref() == Some(&self.window)
                && !v.isHiddenOrHasHiddenAncestor()
                && v.acceptsFirstResponder()
        });
        panes
    }
    pub fn focus_allowed(&self, tag: isize) -> bool {
        if self.composing() {
            return false;
        }
        match tag {
            PREVIOUS_PANE | NEXT_PANE => self.panes().len() > 1,
            PREVIOUS_SECTION | NEXT_SECTION => {
                if self.panel.is_some()
                    || self.palette.is_some()
                    || self.window.firstResponder().is_some_and(|v| {
                        v.downcast_ref::<NSTextView>()
                            .is_some_and(NSTextView::isEditable)
                    })
                {
                    return false;
                }
                if let Some(r) = &self.resolver {
                    return !r.stale;
                }
                self.work.patch.is_some() && !self.work.document.hunks.is_empty()
            }
            _ => false,
        }
    }
    pub fn focus_command(&mut self, tag: isize) {
        if !self.allowed(tag) {
            return;
        }
        if matches!(tag, PREVIOUS_SECTION | NEXT_SECTION) {
            if self.resolver.is_some() {
                self.resolver_command(if tag == PREVIOUS_SECTION {
                    PREVIOUS
                } else {
                    NEXT
                })
            } else {
                self.jump_hunk(tag == NEXT_SECTION)
            }
            return;
        }
        let panes = self.panes();
        let Some(current) = self.window.firstResponder() else {
            return;
        };
        let found = panes.iter().position(|v| owns_focus(v, &current));
        let n = panes.len();
        let next = if tag == NEXT_PANE {
            found.map_or(0, |i| (i + 1) % n)
        } else {
            found.map_or(n - 1, |i| (i + n - 1) % n)
        };
        self.window.makeFirstResponder(Some(panes[next]));
    }
}

impl Window {
    pub fn verify_focus(&mut self) {
        let table = self.files.as_ref().unwrap().table.clone();
        let diff = self.detail.as_ref().unwrap().clone();
        let subject = self.work.compose.subject.clone().unwrap();
        assert!(self.window.makeFirstResponder(Some(&table)));
        assert!(self.allowed(NEXT_PANE));
        self.command(NEXT_PANE);
        assert!(std::ptr::eq(
            &*self.window.firstResponder().unwrap(),
            &*diff as &NSResponder
        ));
        self.command(PREVIOUS_PANE);
        assert!(std::ptr::eq(
            &*self.window.firstResponder().unwrap(),
            &*table as &NSResponder
        ));
        assert!(self.window.makeFirstResponder(Some(&subject)));
        let editor = subject.currentEditor().unwrap();
        let input = editor.downcast_ref::<NSTextView>().unwrap();
        assert!(!self.allowed(NEXT_SECTION));
        // SAFETY: an NSString is valid marked text, with the selection at its
        // two-code-unit end and a zero-width replacement at the start.
        unsafe {
            NSTextInputClient::setMarkedText_selectedRange_replacementRange(
                input,
                ns_string!("試験"),
                NSRange::new(2, 0),
                NSRange::new(0, 0),
            )
        }
        assert!(self.composing() && !self.allowed(NEXT_PANE) && !self.allowed(COMMIT));
        let revision = self.work.compose.revision;
        self.save_message();
        assert_eq!(self.work.compose.revision, revision);
        self.command(NEXT_PANE);
        assert!(self.composing());
        NSTextInputClient::unmarkText(input);
        input.setString(ns_string!(""));
        self.command(PREVIOUS_PANE);
        assert!(std::ptr::eq(
            &*self.window.firstResponder().unwrap(),
            &*diff as &NSResponder
        ));
        self.window.makeFirstResponder(Some(&table));
        eprintln!(
            "Verified file list, diff and composer pane traversal, including marked text protection."
        );
    }
}
