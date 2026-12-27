//! Visible hunk controls. AppKit positions use UTF-16 and Git writes always use
//! the original record numbers. Collapsing never edits a Patch.
use super::*;
use arbor_app::{
    Slot,
    operations::{Action, Plan},
};
use arbor_domain::{
    Side,
    patch::{Comparison, Patch},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ptr,
};

pub(super) const DISCLOSE: isize = 183;
pub(super) const APPLY: isize = 184;
pub(super) const FOLD_HUNK: isize = 185;

#[derive(Default)]
pub(super) struct Folds {
    source: Option<(Comparison, Arc<[u8]>)>,
    closed: BTreeSet<usize>,
}
impl Folds {
    fn reconcile(&mut self, p: &Patch) {
        if self
            .source
            .as_ref()
            .is_some_and(|(c, b)| *c != p.comparison || *b != p.raw)
        {
            *self = Self::default();
        }
    }
    fn toggle(&mut self, p: &Patch, index: usize) {
        self.reconcile(p);
        if !self.closed.remove(&index) {
            self.source = Some((p.comparison.clone(), p.raw.clone()));
            self.closed.insert(index);
        } else if self.closed.is_empty() {
            self.source = None;
        }
    }
    pub(super) fn contains(&self, i: usize) -> bool {
        self.closed.contains(&i)
    }
}
struct Controls {
    disclosure: Retained<NSButton>,
    apply: Option<Retained<NSButton>>,
}
impl Drop for Controls {
    fn drop(&mut self) {
        self.disclosure.removeFromSuperview();
        if let Some(b) = &self.apply {
            b.removeFromSuperview()
        }
    }
}
#[derive(Default)]
pub(super) struct Headers {
    visible: BTreeMap<usize, Controls>,
    bounds: Option<NSRect>,
    pub(super) pending: Option<isize>,
}
impl Headers {
    pub(super) fn clear(&mut self) {
        *self = Self::default()
    }
    fn target(&self, sender: &NSButton) -> Option<usize> {
        self.visible.iter().find_map(|(&i, row)| {
            (match sender.tag() {
                DISCLOSE => ptr::eq(&*row.disclosure, sender),
                APPLY => row.apply.as_deref().is_some_and(|b| ptr::eq(b, sender)),
                _ => false,
            })
            .then_some(i)
        })
    }
}
impl Window {
    pub(super) fn paint_patch(&mut self, patch: &Patch) {
        let Some(detail) = &self.detail else { return };
        let w = &mut self.work;
        w.headers.clear();
        w.folds.reconcile(patch);
        if let Some(other) = &w.other {
            w.document
                .paint_split(detail, other, patch, w.whitespace, &w.folds);
        } else {
            w.document.whitespace = w.whitespace && !w.history && !w.review;
            gutter::clear(detail, true);
            let changes =
                matches!(patch.comparison, Comparison::Change(_)) && !w.history && !w.review;
            w.document
                .paint_unified(detail, patch, changes.then_some(&w.folds));
            if w.options == Default::default() {
                gutter::install(detail, &w.document, patch, self.snapshot.as_deref());
            }
        }
        // TextKit preserves an end-of-document insertion point when replacing
        // Loading… with a real diff. Start at the displayed header, before
        // restoring an explicit navigation or fold anchor.
        if !w.history
            && !w.review
            && let Some(&start) = w.document.hunks.first()
        {
            detail.setSelectedRange(NSRange::new(start, 0));
            if let Some(other) = &w.other {
                other.setSelectedRange(NSRange::new(0, 0))
            }
        }
    }

    fn active_diff(&self) -> bool {
        let Some(p) = &self.work.patch else {
            return false;
        };
        let Comparison::Change(c) = &p.comparison else {
            return false;
        };
        !self.work.history
            && !self.work.review
            && self.snapshot.is_some()
            && self.stale_banner.is_none()
            && self.loading.is_none()
            && self.panel.is_none()
            && self.resolver.is_none()
            && self.palette.is_none()
            && !self.composing()
            && ![
                Slot::Write,
                Slot::Library,
                Slot::Detail,
                Slot::Status,
                Slot::Inventory,
                Slot::Setup,
            ]
            .into_iter()
            .any(|s| self.session.pending(s))
            && self.work.current.as_ref() == Some(c)
            && self
                .files
                .as_ref()
                .and_then(|f| self.work.rows.get(f.table.selectedRow() as usize))
                .and_then(|v| v.as_ref())
                == Some(c)
            && self
                .work
                .filter
                .as_ref()
                .is_some_and(|v| v.stringValue().to_string() == self.work.query)
    }
    pub(super) fn partial_ready(&self) -> bool {
        self.active_diff()
            && self.work.other.is_none()
            && !self.work.whitespace
            && self.work.options == Default::default()
            && self.work.patch.as_ref().is_some_and(|p| {
                p.disk.is_some() && !p.has_cr && p.limitation.is_none() && !p.hunks.is_empty()
            })
            && self.work.current.as_ref().is_some_and(|c| {
                c.code == b'M'
                    && c.original.is_none()
                    && c.side != Side::Conflict
                    && self.snapshot.as_ref().is_some_and(|s| {
                        !s.repo.bare
                            && s.operation == arbor_domain::Operation::Idle
                            && s.features.stage_limit(c, true).is_none()
                    })
            })
    }
    pub(super) fn selected_records(&self, tag: isize) -> Vec<usize> {
        if !self.partial_ready() {
            return vec![];
        }
        let Some(view) = &self.detail else {
            return vec![];
        };
        let range = if tag == HUNK {
            let Some(i) = self.focused_hunk() else {
                return vec![];
            };
            if self.work.folds.contains(i) {
                return vec![];
            }
            Some(self.work.patch.as_ref().unwrap().hunks[i].lines.clone())
        } else {
            None
        };
        gutter::records(view, range)
    }

    pub(super) fn current_excerpt(&self, plan: &Plan) -> bool {
        let Action::Stage { patch, selection } = &plan.action else {
            return false;
        };
        self.partial_ready()
            && !selection.is_empty()
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| Arc::ptr_eq(s, &plan.expected))
            && self
                .work
                .patch
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(p, patch))
            && self
                .work
                .headers
                .pending
                .is_some_and(|tag| self.selected_records(tag) == *selection)
    }

    pub(super) fn focused_hunk(&self) -> Option<usize> {
        if !self.active_diff() {
            return None;
        }
        let (view, right) = self.diff_side()?;
        if gutter::count(view).is_some() {
            return None;
        }
        let p = self.work.patch.as_ref()?;
        // TextKit may leave the insertion point just beyond the final newline
        // after loading a file. A sole hunk still has an unambiguous target.
        if p.hunks.len() == 1 {
            return Some(0);
        }
        let doc = &self.work.document;
        let lines = if right { &doc.right_lines } else { &doc.lines };
        let hunk_at = |offset| {
            let (range, record) = lines.get(lines.partition_point(|(r, _)| r.end <= offset))?;
            if !range.contains(&offset) {
                return None;
            }
            let i = p.hunks.partition_point(|h| h.lines.end <= *record);
            p.hunks.get(i)?.lines.contains(record).then_some(i)
        };
        // A selection spanning multiple hunks has no single implicit
        // target. The explicit action on a particular header still works.
        let mut selected = gutter::ranges(view);
        let first = selected.next()?;
        let target = hunk_at(first.start)?;
        let last = selected.last().unwrap_or(first);
        (hunk_at(last.start.max(last.end.saturating_sub(1))) == Some(target)).then_some(target)
    }

    pub(super) fn fold_hunk(&mut self, i: usize) {
        let (Some(p), Some(view)) = (self.work.patch.clone(), self.detail.clone()) else {
            return;
        };
        if i >= p.hunks.len() || !self.active_diff() || gutter::count(&view).is_some() {
            return;
        }
        let right = self.diff_side().is_some_and(|(_, right)| right);
        let previous = self
            .work
            .headers
            .visible
            .get(&i)
            .map(|row| row.disclosure.frame().origin.y - view.visibleRect().origin.y);
        self.work.folds.toggle(&p, i);
        self.paint_patch(&p);
        let cursor = NSRange::new(self.work.document.hunks[i], 0);
        if right && let Some(other) = &self.work.other {
            self.window.makeFirstResponder(Some(other));
            other.setSelectedRange(NSRange::new(self.work.document.right_hunks[i], 0));
        } else {
            self.window.makeFirstResponder(Some(&view));
        }
        view.setSelectedRange(cursor);
        view.scrollRangeToVisible(cursor);
        self.layout_hunks();
        if let Some(y) = previous
            && let Some(row) = self.work.headers.visible.get(&i)
        {
            view.scrollPoint(NSPoint::new(
                0.,
                (row.disclosure.frame().origin.y - y).max(0.),
            ));
        }
        if let Some(other) = &self.work.other {
            self.work.sync_y = view.visibleRect().origin.y;
            other.scrollPoint(NSPoint::new(other.visibleRect().origin.x, self.work.sync_y));
        }
        let verb = if self.work.folds.contains(i) {
            "Collapsed"
        } else {
            "Expanded"
        };
        self.status
            .setStringValue(&ns(&format!("{verb} hunk {} of {}", i + 1, p.hunks.len())));
        self.selection_changed();
    }

    pub(super) fn click_hunk(&mut self, b: &NSButton) {
        let Some(view) = self.detail.clone() else {
            return;
        };
        let Some(i) = self.work.headers.target(b) else {
            return;
        };
        if !b.isEnabled()
            || b.window().as_deref() != Some(&self.window)
            || !view.subviews().containsObject(b)
            || !self.active_diff()
            || gutter::count(&view).is_some()
        {
            return;
        }
        if b.tag() == DISCLOSE {
            self.fold_hunk(i);
            #[cfg(debug_assertions)]
            if self.hunk_fixture() {
                assert_eq!(self.ticks, 990);
                self.ticks = 991;
            }
        } else if self.partial_ready() && !self.work.folds.contains(i) {
            self.window.makeFirstResponder(Some(&view));
            view.setSelectedRange(NSRange::new(self.work.document.hunks[i], 0));
            if self.focused_hunk() == Some(i) {
                self.command(HUNK);
                #[cfg(debug_assertions)]
                if self.hunk_fixture() {
                    assert!(
                        matches!(self.ticks, 994 | 997) && self.session.pending(Slot::Inventory)
                    );
                    self.ticks += 1;
                }
            }
        }
    }

    pub(super) fn layout_hunks(&mut self) {
        let (Some(p), Some(view)) = (&self.work.patch, &self.detail) else {
            return;
        };
        let Comparison::Change(c) = &p.comparison else {
            return;
        };
        if p.hunks.is_empty()
            || self.work.history
            || self.work.review
            || self.work.document.hunks.len() != p.hunks.len()
        {
            return;
        }
        let active = self.active_diff() && gutter::count(view).is_none();
        let write = active && self.partial_ready();
        let headers = &mut self.work.headers;
        let bounds = view.visibleRect();
        if headers.bounds != Some(bounds) {
            headers.bounds = Some(bounds);
            let offsets = &self.work.document.hunks;
            let origin = view.textContainerOrigin();
            // SAFETY: the text container, storage and layout manager belong to this
            // main-thread TextKit 1 view. Optional output range pointers are null.
            let (Some(layout), Some(container), Some(storage)) = (
                unsafe { view.layoutManager() },
                unsafe { view.textContainer() },
                unsafe { view.textStorage() },
            ) else {
                return;
            };
            // Keep a viewport above and below the clip. Cost scales with visible
            // headers rather than the total hunk count, even without line wrapping.
            let clip = rect(
                0.,
                bounds.origin.y - origin.y - bounds.size.height,
                view.bounds().size.width.max(1.),
                bounds.size.height * 3.,
            );
            let glyphs = layout.glyphRangeForBoundingRect_inTextContainer(clip, &container);
            let range = unsafe {
                layout.characterRangeForGlyphRange_actualGlyphRange(glyphs, ptr::null_mut())
            };
            let first = offsets
                .partition_point(|&n| n < range.location)
                .saturating_sub(1);
            let last =
                offsets.partition_point(|&n| n < range.location.saturating_add(range.length));
            headers.visible.retain(|i, _| (first..last).contains(i));
            for (i, &offset) in offsets.iter().enumerate().take(last).skip(first) {
                if offset >= storage.length() {
                    continue;
                }
                let glyph = layout.glyphIndexForCharacterAtIndex(offset);
                if glyph >= layout.numberOfGlyphs() {
                    continue;
                }
                let line = unsafe {
                    layout.lineFragmentRectForGlyphAtIndex_effectiveRange(glyph, ptr::null_mut())
                };
                let y = (origin.y + line.origin.y + (line.size.height - 22.) / 2.).round();
                let mut x = (bounds.size.width - 121.).max(42.);
                if self.work.horizontal && self.work.other.is_none() {
                    // A horizontally scrollable text container can be wider than
                    // its viewport. Place the action after a long header.
                    let used = unsafe {
                        layout.lineFragmentUsedRectForGlyphAtIndex_effectiveRange(
                            glyph,
                            ptr::null_mut(),
                        )
                    };
                    x = x.max(origin.x + used.origin.x + used.size.width + 4.);
                }
                let row = headers.visible.entry(i).or_insert_with(|| {
                    let closed = self.work.folds.contains(i);
                    let name = format!(
                        "hunk {} of {} in {}",
                        i + 1,
                        p.hunks.len(),
                        c.path.display()
                    );
                    let disclosure = button(view, "", rect(14., y, 24., 22.), FIXED, DISCLOSE);
                    disclosure.setBordered(false);
                    symbol(
                        &disclosure,
                        if closed {
                            "chevron.right"
                        } else {
                            "chevron.down"
                        },
                    );
                    disclosure.setImagePosition(NSCellImagePosition::ImageOnly);
                    let label = ns(&format!(
                        "{} {name}",
                        if closed { "Expand" } else { "Collapse" }
                    ));
                    disclosure.setAccessibilityLabel(Some(&label));
                    disclosure.setToolTip(Some(&label));
                    let apply = self.work.other.is_none().then(|| {
                        let verb = if c.side == Side::Staged {
                            "Unstage"
                        } else {
                            "Stage"
                        };
                        let b = button(
                            view,
                            &format!("{verb} Hunk"),
                            rect(x, y, 104., 22.),
                            FIXED,
                            APPLY,
                        );
                        b.setControlSize(NSControlSize::Small);
                        b.setFont(Some(&NSFont::systemFontOfSize_weight(12., 0.2)));
                        let label = ns(&format!("{verb} {name}"));
                        b.setAccessibilityLabel(Some(&label));
                        b.setToolTip(Some(&label));
                        b
                    });
                    Controls { disclosure, apply }
                });
                row.disclosure.setFrameOrigin(NSPoint::new(14., y));
                if let Some(b) = &row.apply {
                    b.setFrameOrigin(NSPoint::new(x, y))
                }
            }
        }
        for (&i, row) in &headers.visible {
            row.disclosure.setEnabled(active);
            if let Some(b) = &row.apply {
                b.setEnabled(write && !self.work.folds.contains(i));
            }
        }
    }
    pub(super) fn hunk_fixture(&self) -> bool {
        cfg!(debug_assertions)
            && self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|v| v == "--hunk-probe")
    }
}

#[cfg(debug_assertions)]
mod probe;
