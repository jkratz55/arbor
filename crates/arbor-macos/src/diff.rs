use super::*;
use arbor_domain::{
    patch::{Comparison, Patch},
    syntax::{Language, Token},
};
use objc2::{AnyThread, Message};
use objc2_foundation::NSMutableAttributedString;
use std::ops::Range;

#[derive(Clone, Copy, PartialEq)]
struct LineState {
    record: usize,
    marked: bool,
    total: Option<usize>,
}

/// UTF-16 selection coordinates for AppKit, pointing back to canonical Git records.
#[derive(Default)]
pub struct Document {
    pub whitespace: bool,
    pub lines: Vec<(Range<usize>, usize)>,
    pub(super) right_lines: Vec<(Range<usize>, usize)>,
    pub changed: Vec<Range<usize>>,
    pub files: Vec<(usize, Option<arbor_domain::RepoPath>)>,
    pub hunks: Vec<usize>,
    pub(super) right_hunks: Vec<usize>,
    pinned: Option<usize>,
    scroll_y: Option<f64>,
    caret: Option<usize>,
    roles: Vec<arbor_domain::patch::LineRole>,
    described: [Option<LineState>; 2],
    spoken: Option<(bool, Retained<NSString>)>,
}
// A navigation entry must never retain patch bytes or a native editor.
// This in-process fingerprint only gates scroll restoration. Write eligibility
// always comes from a newly loaded patch and the worker's checks.
fn fingerprint(bytes: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut hash = DefaultHasher::new();
    hash.write(bytes);
    hash.finish()
}
#[derive(Clone, PartialEq)]
pub struct Anchor {
    comparison: Comparison,
    fingerprint: u64,
    review_selection: Option<(arbor_domain::Side, arbor_domain::RepoPath)>,
    record: usize,
    right: bool,
    focused: bool,
    viewport_y: Option<f64>,
    kept: Option<Kept>,
}

/// What a refresh puts back when it redraws the same bytes the same way. The
/// caret counts as one selected line, so it must never move by itself.
#[derive(Clone, PartialEq)]
struct Kept {
    marks: Option<Vec<usize>>,
    /// UTF-16 selections of the first and second pane.
    selections: [Vec<Range<usize>>; 2],
    lengths: [usize; 2],
    /// Reading position along long lines.
    x: [f64; 2],
}

/// Document-space top of the given record in a TextKit 1 diff.
fn line_top(view: &NSTextView, offset: usize) -> Option<f64> {
    if offset >= view.string().length() {
        return None;
    }
    // SAFETY: CodeView owns this layout manager. Character and glyph
    // indices are checked, and the optional output range can be null.
    let layout = unsafe { view.layoutManager() }?;
    let glyph = layout.glyphIndexForCharacterAtIndex(offset);
    if glyph >= layout.numberOfGlyphs() {
        return None;
    }
    let line = unsafe {
        layout.lineFragmentRectForGlyphAtIndex_effectiveRange(glyph, std::ptr::null_mut())
    };
    Some(view.textContainerOrigin().y + line.origin.y)
}

/// TextKit may have sized the document only through the last requested
/// glyph. Lay out through the destination clip before AppKit clamps scrolling.
fn scroll_to(view: &NSTextView, y: f64) {
    let clip = view.visibleRect();
    // SAFETY: main-thread TextKit 1 objects owned by this diff.
    if let (Some(layout), Some(container)) = (unsafe { view.layoutManager() }, unsafe {
        view.textContainer()
    }) {
        layout.ensureLayoutForBoundingRect_inTextContainer(
            rect(0., y, clip.size.width, clip.size.height * 2.),
            &container,
        );
    }
    view.scrollPoint(NSPoint::new(clip.origin.x, y));
}

impl Document {
    pub fn paint_split(
        &mut self,
        left: &NSTextView,
        right: &NSTextView,
        patch: &Patch,
        marks: bool,
        folds: &hunks::Folds,
    ) {
        *self = Self::default();
        left.setAccessibilityHelp(None);
        right.setAccessibilityHelp(None);
        let paired = patch.aligned();
        if paired.lines.is_empty() {
            text_lines(left, patch.text());
            text_lines(right, "");
            return;
        }
        let mut columns = [String::new(), String::new()];
        let mut styles = [Styles::default(), Styles::default()];
        let language = language(patch);
        let mut folded = false;
        let mut h = 0;
        let pairs = paired
            .before
            .split_inclusive('\n')
            .zip(paired.after.split_inclusive('\n'));
        let mut starts = [0usize; 2];
        for ((a, b), ids) in pairs.zip(paired.lines) {
            let header = patch
                .hunks
                .get(h)
                .is_some_and(|v| ids.0 == Some(v.lines.start));
            if header {
                folded = folds.contains(h);
                h += 1;
                self.hunks.push(starts[0]);
                self.right_hunks.push(starts[1]);
            } else if folded {
                continue;
            }
            let mut bodies = [None, None];
            for (side, (line, record)) in [(a, ids.0), (b, ids.1)].into_iter().enumerate() {
                let start = starts[side];
                let out = &mut columns[side];
                let before = out.len();
                let style = line.as_bytes()[0];
                let mut prefix = 0;
                if header {
                    if side == 0 {
                        out.push_str("    ");
                    }
                    out.extend(arbor_domain::visible::characters(
                        line.trim_end_matches('\n'),
                    ));
                    if folded {
                        out.push_str("   ·   Collapsed");
                    }
                    out.push('\n');
                } else if matches!(style, b'+' | b'-' | b' ')
                    && let Some(i) = line.find(|c: char| c.is_ascii_digit())
                    && let Some(n) = line[i..].find("  ")
                {
                    // The alignment formatter emits a sign, a decimal line
                    // number padded to at least four columns and two spaces.
                    prefix = i + n + 2;
                    out.push_str(&line[..prefix]);
                    bodies[side] = Some((out.len(), start + prefix));
                    let code = &line[prefix..];
                    if !marks && patch.raw.len() <= 256 * 1024 {
                        styles[side].highlight(
                            language,
                            code.trim_end_matches('\n'),
                            start + prefix,
                        );
                    }
                    append_code(out, code, marks);
                } else {
                    out.push_str(line);
                }
                let end = start + out[before..].encode_utf16().count();
                if let Some(record) = record {
                    let rows = if side == 0 {
                        &mut self.lines
                    } else {
                        &mut self.right_lines
                    };
                    rows.push((start..end, record));
                    styles[side]
                        .styles
                        .push((NSRange::new(start, end - start), style, prefix));
                }
                starts[side] = end;
            }
            if a.starts_with('-')
                && b.starts_with('+')
                && patch.raw.len() < 512 * 1024
                && let [Some((left, x)), Some((right, y))] = bodies
            {
                let spans = arbor_domain::alignment::changed_spans(
                    &columns[0][left..],
                    &columns[1][right..],
                );
                for (side, (prefix, len)) in spans.into_iter().enumerate() {
                    if len > 0 {
                        styles[side]
                            .emphasis
                            .push((NSRange::new([x, y][side] + prefix, len), b"-+"[side]));
                    }
                }
            }
        }
        for (side, style) in styles.into_iter().enumerate() {
            let editor = [left, right][side];
            let rows = if side == 0 {
                &self.lines
            } else {
                &self.right_lines
            };
            gutter::clear(editor, true);
            style.install(editor, &columns[side], starts[side], true, false);
            gutter::install_copy(editor, patch, rows, marks, false);
            editor.scrollRangeToVisible(NSRange::new(0, 0));
        }
    }

    pub fn paint(&mut self, editor: &NSTextView, patch: &Patch) {
        self.paint_unified(editor, patch, None)
    }
    pub(super) fn paint_unified(
        &mut self,
        editor: &NSTextView,
        patch: &Patch,
        folds: Option<&hunks::Folds>,
    ) {
        *self = Self {
            whitespace: self.whitespace,
            ..Default::default()
        };
        editor.setAccessibilityHelp(None);
        if patch.raw.is_empty() {
            text_lines(editor, patch.text());
            return;
        }
        let mut paired = std::collections::HashMap::new();
        if patch.raw.len() < 512 * 1024 && !self.whitespace {
            let records = patch.text().split_terminator('\n').collect::<Vec<_>>();
            for (left, right) in patch.aligned().lines {
                if let (Some(i), Some(j)) = (left, right)
                    && i != j
                    && records[i].starts_with('-')
                {
                    let [a, b] =
                        arbor_domain::alignment::changed_spans(&records[i][1..], &records[j][1..]);
                    paired.insert(i, a);
                    paired.insert(j, b);
                }
            }
        }
        let mut render = Styles::default();
        let mut language = language(patch);
        let mut output = String::new();
        let mut offset = 0usize;
        let mut hunks = patch.hunks.iter().peekable();
        let mut folded = false;
        let (mut end, mut old, mut new) = (0, 0, 0);
        let single = matches!(patch.comparison, Comparison::Change(_));
        let hidden = if single || !patch.hidden {
            Default::default()
        } else {
            files_with_hidden_characters(patch)
        };
        for (idx, line) in patch.text().split_terminator('\n').enumerate() {
            let mut style = b' ';
            let start = offset;
            let mut gutter_width = 0;
            let before = output.len();
            if hunks.peek().is_some_and(|h| h.lines.start == idx) {
                let h = hunks.next().unwrap();
                (end, old, new) = (h.lines.end, h.old, h.new);
                folded = folds.is_some_and(|f| f.contains(self.hunks.len()));
                self.hunks.push(start);
                style = b'@';
                if folds.is_some() {
                    output.push_str("    ")
                }
                output.extend(arbor_domain::visible::characters(line));
                if folded {
                    output.push_str("   ·   Collapsed");
                }
            } else if idx < end {
                if folded {
                    continue;
                }
                style = line.as_bytes().first().copied().unwrap_or(b' ');
                if style == b'\\' {
                    output.push_str(&format!("             {line}"))
                } else {
                    let left = if style == b'+' {
                        String::new()
                    } else {
                        old += 1;
                        (old - 1).to_string()
                    };
                    let right = if style == b'-' {
                        String::new()
                    } else {
                        new += 1;
                        (new - 1).to_string()
                    };
                    let gutter = format!("{left:>4} {right:>4}   ");
                    if let Some(&(prefix, len)) = paired.get(&idx)
                        && len > 0
                    {
                        render
                            .emphasis
                            .push((NSRange::new(start + gutter.len() + 1 + prefix, len), style));
                    }
                    gutter_width = gutter.len();
                    let code = &line[1..];
                    if patch.raw.len() <= 256 * 1024 && !self.whitespace {
                        render.highlight(language, code, start + gutter_width + 1);
                    }
                    output.push_str(&gutter);
                    output.push(style as char);
                    append_code(&mut output, code, self.whitespace);
                }
            } else if line.starts_with("diff --git ") {
                if single {
                    continue;
                }
                style = b'#';
                if let Some(path) = arbor_domain::patch::header_path(line) {
                    language = Language::from_path(path.bytes());
                    output.push_str(&format!("  {}", path.display()));
                    if hidden.contains(&idx) {
                        output.push_str("   ·   Hidden characters marked");
                    }
                    self.files.push((start, Some(path)));
                } else {
                    language = None;
                    self.files.push((start, None));
                    output.push_str(line)
                }
            } else if line.starts_with("index ")
                || line.starts_with("--- ")
                || line.starts_with("+++ ")
            {
                continue;
            } else {
                output.push_str(line)
            }
            output.push('\n');
            offset += output[before..].encode_utf16().count();
            if matches!(style, b'+' | b'-') {
                self.changed.push(start..offset);
            }
            self.lines.push((start..offset, idx));
            render
                .styles
                .push((NSRange::new(start, offset - start), style, gutter_width));
        }
        if output.is_empty() {
            text_lines(editor, patch.text());
            return;
        }
        render.install(editor, &output, offset, false, folds.is_some());
        gutter::install_copy(editor, patch, &self.lines, self.whitespace, true);
        editor.scrollRangeToVisible(NSRange::new(0, 0));
    }
}

/// Header records of files whose shown lines contain marked characters.
fn files_with_hidden_characters(patch: &Patch) -> std::collections::HashSet<usize> {
    let mut found = std::collections::HashSet::new();
    let mut header = 0;
    let mut hunks = patch.hunks.iter().peekable();
    let mut end = 0;
    for (i, line) in patch.text().split_terminator('\n').enumerate() {
        if hunks.next_if(|h| h.lines.start == i).is_some_and(|h| {
            end = h.lines.end;
            true
        }) {
            continue;
        }
        if i >= end && line.starts_with("diff --git ") {
            header = i;
        } else if i < end && arbor_domain::visible::has_hidden(line.get(1..).unwrap_or_default()) {
            found.insert(header);
        }
    }
    found
}

fn append_code(out: &mut String, text: &str, marks: bool) {
    for c in arbor_domain::visible::characters(text) {
        match c {
            ' ' if marks => out.push('·'),
            '\t' if marks => out.push_str(arbor_domain::code_copy::TAB_MARK),
            _ => out.push(c),
        }
    }
}

fn language(patch: &Patch) -> Option<Language> {
    match &patch.comparison {
        Comparison::Change(c) => Language::from_path(c.path.bytes()),
        _ => None,
    }
}

#[derive(Default)]
struct Styles {
    styles: Vec<(NSRange, u8, usize)>,
    syntax: Vec<(NSRange, Token)>,
    emphasis: Vec<(NSRange, u8)>,
}

impl Styles {
    fn highlight(&mut self, language: Option<Language>, code: &str, start: usize) {
        let Some(lang) = language else { return };
        let available = 4096 - self.syntax.len();
        if available > 0 {
            self.syntax.extend(
                arbor_domain::syntax::spans(lang, code)
                    .into_iter()
                    .take(available)
                    .map(|span| {
                        (
                            NSRange::new(start + span.utf16_start, span.utf16_len),
                            span.token,
                        )
                    }),
            );
        }
    }

    fn install(self, editor: &NSTextView, output: &str, offset: usize, split: bool, headers: bool) {
        let Self {
            styles,
            syntax,
            emphasis,
        } = self;
        let value = NSMutableAttributedString::initWithString(
            NSMutableAttributedString::alloc(),
            &ns(output),
        );
        let paragraph = NSMutableParagraphStyle::new();
        if split {
            paragraph.setMinimumLineHeight(code_size() + 10.);
            paragraph.setMaximumLineHeight(code_size() + 10.);
        } else {
            paragraph.setMinimumLineHeight(code_size() + 11.);
        }
        paragraph.setHeadIndent(code_size() * 7.2);
        code_rows(&paragraph, if split { 7 } else { 13 });
        let all = NSRange::new(0, offset);
        let font = NSFont::monospacedSystemFontOfSize_weight(code_size(), 0.);
        let small = NSFont::monospacedSystemFontOfSize_weight(code_size() - 2., 0.);
        let heading = NSFont::systemFontOfSize_weight(15., 0.35);
        let strip = NSMutableParagraphStyle::new();
        strip.setMinimumLineHeight(code_size() + 14.);
        strip.setHeadIndent(32.);
        strip.setTailIndent(-114.);
        code_rows(&strip, 0);
        let raise = objc2_foundation::NSNumber::new_i32(5);
        let text = NSColor::textColor();
        let muted = NSColor::secondaryLabelColor();
        let green = insert_color();
        let red = remove_color();

        let plus = adaptive(0xe5f6ea, 0x203b32);
        let minus = adaptive(0xffeceb, 0x402c31);
        let meta = adaptive(0xf2f5f6, 0x292e34);
        // SAFETY: all ranges correspond to whole UTF-16 records in this immutable string.
        // Each attribute value matches its documented AppKit key type. The native
        // text storage is used only in this main-thread callback.
        unsafe {
            value.beginEditing();
            value.addAttribute_value_range(NSFontAttributeName, &font, all);
            value.addAttribute_value_range(NSParagraphStyleAttributeName, &paragraph, all);
            value.addAttribute_value_range(NSForegroundColorAttributeName, &text, all);
            for (range, style, gutter_width) in styles {
                let bg = match style {
                    b'+' => Some(&plus),
                    b'-' => Some(&minus),
                    b'@' | b'#' => Some(&meta),
                    _ => None,
                };
                if let Some(bg) = bg {
                    value.addAttribute_value_range(NSBackgroundColorAttributeName, bg, range)
                }
                match style {
                    b'#' => value.addAttribute_value_range(NSFontAttributeName, &heading, range),
                    b'@' => {
                        if headers {
                            value.addAttribute_value_range(
                                NSBaselineOffsetAttributeName,
                                &raise,
                                range,
                            );
                            value.addAttribute_value_range(
                                NSParagraphStyleAttributeName,
                                &strip,
                                range,
                            );
                        }
                        value.addAttribute_value_range(NSFontAttributeName, &small, range);
                        value.addAttribute_value_range(
                            NSForegroundColorAttributeName,
                            &muted,
                            range,
                        );
                    }
                    _ if gutter_width > 0 && range.length > gutter_width => {
                        let gutter = NSRange::new(range.location, gutter_width);
                        value.addAttribute_value_range(
                            NSForegroundColorAttributeName,
                            &muted,
                            gutter,
                        );
                        if style == b'+' || style == b'-' {
                            let color = if style == b'+' { &green } else { &red };
                            value.addAttribute_value_range(
                                NSForegroundColorAttributeName,
                                color,
                                NSRange::new(
                                    range.location + if split { 0 } else { gutter_width },
                                    1,
                                ),
                            );
                        }
                    }
                    _ => {}
                }
            }
            let keyword = adaptive(0x613785, 0xdcbaff);
            let literal = adaptive(0x763d19, 0xfac79b);
            let number = adaptive(0x454594, 0xbabbff);
            let call = adaptive(0x124f8e, 0x90cbff);
            for (range, token) in syntax {
                let color = match token {
                    Token::Comment => &muted,
                    Token::Keyword => &keyword,
                    Token::Literal => &literal,
                    Token::Number => &number,
                    Token::Call => &call,
                };
                value.addAttribute_value_range(NSForegroundColorAttributeName, color, range);
            }
            let strong_add = adaptive(0xbce9cb, 0x255441);
            let strong_remove = adaptive(0xffcdcb, 0x5b3037);
            for (range, style) in emphasis {
                let tint = if style == b'+' {
                    &strong_add
                } else {
                    &strong_remove
                };
                value.addAttribute_value_range(NSBackgroundColorAttributeName, tint, range)
            }
            value.endEditing();
            if let Some(storage) = editor.textStorage() {
                storage.setAttributedString(&value)
            }
        }
    }
}

impl Window {
    pub(super) fn diff_side(&self) -> Option<(&NSTextView, bool)> {
        let left = self.detail.as_deref()?;
        if let Some(right) = self.work.other.as_deref()
            && self
                .window
                .firstResponder()
                .is_some_and(|r| std::ptr::eq(&*r as &AnyObject, right as &AnyObject))
        {
            Some((right, true))
        } else {
            Some((left, false))
        }
    }

    // A missing record is meaningful. Split alignment padding and the
    // trailing empty paragraph must never inherit the previous line's role.
    fn focused_line(&self) -> Option<(&NSTextView, bool, usize, Option<usize>)> {
        self.work.patch.as_ref()?;
        let (editor, right) = self.diff_side()?;
        let responder = self.window.firstResponder()?;
        if !std::ptr::eq(&*responder as &AnyObject, editor as &AnyObject) {
            return None;
        }
        let offset = NSTextInputClient::selectedRange(editor).location;
        let doc = &self.work.document;
        let lines = if right { &doc.right_lines } else { &doc.lines };
        let raw = lines
            .get(lines.partition_point(|(r, _)| r.end <= offset))
            .filter(|(range, _)| range.contains(&offset))
            .map(|(_, i)| *i);
        Some((editor, right, offset, raw))
    }

    pub(super) fn has_diff_line(&self) -> bool {
        matches!(self.focused_line(), Some((_, _, _, Some(_))))
    }

    pub(super) fn read_diff_line(&mut self) {
        if !self.allowed(DESCRIBE_LINE) {
            return;
        }
        self.describe_diff_line();
        if let Some((view, right)) = self.diff_side()
            && let Some(help) = view.accessibilityHelp()
        {
            self.status.setStringValue(&help);
            self.announce(&help.to_string());
            self.work.document.spoken = Some((right, help));
        }
    }

    fn retire_line_status(&mut self) {
        if let Some((_, text)) = self.work.document.spoken.take()
            && self.status.stringValue() == text
        {
            self.status_summary();
        }
    }

    /// Update queryable help quietly. Only explicit commands post speech.
    pub fn describe_diff_line(&mut self) {
        let Some((editor, right, offset, raw)) = self.focused_line() else {
            self.retire_line_status();
            return;
        };
        let editor = editor.retain();
        let next = raw.map(|record| LineState {
            record,
            marked: gutter::marked(&editor, record),
            total: gutter::count(&editor),
        });
        if self.work.document.spoken.as_ref().is_some_and(|(side, _)| {
            *side != right || self.work.document.described[usize::from(right)] != next
        }) {
            self.retire_line_status();
        }
        let doc = &mut self.work.document;
        let last = &mut doc.described[usize::from(right)];
        if *last == next {
            return;
        }
        *last = next;
        let Some(line) = next else {
            editor.setAccessibilityHelp(None);
            return;
        };
        let Some(patch) = &self.work.patch else {
            return;
        };
        if doc.roles.is_empty() {
            doc.roles = patch.line_roles();
        }
        let description = doc.roles.get(line.record).map(|role| {
            let (side, path) = match &patch.comparison {
                Comparison::Change(c) => (
                    match c.side {
                        arbor_domain::Side::Staged => "Staged",
                        arbor_domain::Side::Unstaged => "Unstaged",
                        arbor_domain::Side::Conflict => "Conflict",
                    },
                    Some(&c.path),
                ),
                comparison => {
                    let index = doc.files.partition_point(|(start, _)| *start <= offset);
                    let path = index.checked_sub(1).and_then(|i| doc.files[i].1.as_ref());
                    (
                        if matches!(comparison, Comparison::Staged) {
                            "Staged review"
                        } else {
                            "History"
                        },
                        path,
                    )
                }
            };
            let column = if self.work.other.is_none() {
                ""
            } else if right {
                ", after"
            } else {
                ", before"
            };
            let file = path
                .map(|p| format!(", {}", p.display()))
                .unwrap_or_default();
            let mut help = format!("{side}{column}{file}. {}.", role.description());
            if let Some(n) = line.total {
                if matches!(
                    role,
                    arbor_domain::patch::LineRole::Addition(_)
                        | arbor_domain::patch::LineRole::Removal(_)
                ) {
                    help.push_str(if line.marked {
                        " Marked."
                    } else {
                        " Unmarked."
                    });
                }
                help.push_str(&format!(" {n} marked in total."));
            }
            ns(&help)
        });
        editor.setAccessibilityHelp(description.as_deref());
    }

    fn review_selection(&self) -> Option<(arbor_domain::Side, arbor_domain::RepoPath)> {
        if !self.work.review {
            return None;
        }
        let row = self.files.as_ref()?.table.selectedRow();
        let c = self.work.rows.get(row as usize)?.as_ref()?;
        Some((c.side, c.path.clone()))
    }

    pub fn capture_anchor(&mut self) {
        self.work.anchor = self.kept_anchor(true);
    }

    pub(super) fn diff_position(&self, restore_focus: bool) -> Option<Anchor> {
        let (editor, right) = self.diff_side()?;
        let patch = self.work.patch.as_ref()?;
        let focused = self
            .window
            .firstResponder()
            .is_some_and(|r| std::ptr::eq(&*r as &AnyObject, editor as &AnyObject));
        let doc = &self.work.document;
        let lines = if right { &doc.right_lines } else { &doc.lines };
        let visible = editor.visibleRect();
        let index = |y| editor.characterIndexForInsertionAtPoint(NSPoint::new(19., y));
        let top = index(visible.origin.y + 4.);
        let caret = NSTextInputClient::selectedRange(editor).location;
        let here =
            if focused && caret >= top && caret <= index(visible.origin.y + visible.size.height) {
                caret
            } else {
                top
            };
        lines
            .iter()
            .find(|(r, _)| r.end > here)
            .or(lines.last())
            .map(|(range, record)| Anchor {
                viewport_y: line_top(editor, range.start).map(|y| y - visible.origin.y),
                comparison: patch.comparison.clone(),
                fingerprint: fingerprint(&patch.raw),
                review_selection: self.review_selection(),
                record: *record,
                right,
                focused: focused && restore_focus,
                kept: None,
            })
    }

    /// The reading position and selections, for the same view after a refresh.
    pub(super) fn refresh_anchor(&self) -> Option<Anchor> {
        self.kept_anchor(false)
    }
    fn kept_anchor(&self, restore_focus: bool) -> Option<Anchor> {
        let mut anchor = self.diff_position(restore_focus)?;
        let panes = [self.detail.as_deref(), self.work.other.as_deref()];
        let mut kept = Kept {
            marks: panes[0].and_then(gutter::selected),
            selections: [Vec::new(), Vec::new()],
            lengths: [0; 2],
            x: [0.; 2],
        };
        for (i, pane) in panes.into_iter().enumerate() {
            if let Some(view) = pane {
                kept.selections[i] = gutter::ranges(view).collect();
                kept.lengths[i] = view.string().length();
                kept.x[i] = view.visibleRect().origin.x;
            }
        }
        anchor.kept = Some(kept);
        Some(anchor)
    }

    /// False if the same diff is now laid out differently.
    fn restore_kept(&self, kept: &Kept) -> bool {
        let panes = [self.detail.as_deref(), self.work.other.as_deref()];
        if panes.map(|pane| pane.map_or(0, |v| v.string().length())) != kept.lengths {
            return false;
        }
        for (i, pane) in panes.into_iter().enumerate() {
            let Some(view) = pane else {
                continue;
            };
            let ranges = kept.selections[i]
                .iter()
                .map(|r| {
                    let range = NSRange::new(r.start, r.len());
                    // SAFETY: only wraps a plain range that this same text of
                    // unchanged length reported earlier.
                    unsafe { objc2_foundation::NSValue::valueWithRange(range) }
                })
                .collect::<Vec<_>>();
            if !ranges.is_empty() {
                view.setSelectedRanges(&objc2_foundation::NSArray::from_retained_slice(&ranges));
            }
        }
        if let (Some(marks), Some(view)) = (&kept.marks, panes[0]) {
            gutter::restore(view, marks);
        }
        true
    }

    pub fn restore_anchor(&mut self, patch: &Patch) -> bool {
        let Some(anchor) = self.work.anchor.take() else {
            return false;
        };
        if anchor.comparison != patch.comparison
            || anchor.review_selection != self.review_selection()
            || anchor.fingerprint != fingerprint(&patch.raw)
        {
            return false;
        }
        let kept = anchor.kept.as_ref().filter(|kept| self.restore_kept(kept));
        let doc = &self.work.document;
        for right in [anchor.right, !anchor.right] {
            let (editor, lines) = if right {
                (&self.work.other, &doc.right_lines)
            } else {
                (&self.detail, &doc.lines)
            };
            if let Some(editor) = editor
                && let Some((range, _)) = lines.iter().find(|(_, i)| *i == anchor.record)
            {
                if anchor.focused {
                    self.window.makeFirstResponder(Some(editor));
                }
                let cursor = NSRange::new(range.start, 0);
                if kept.is_none() {
                    editor.setSelectedRange(cursor);
                }
                editor.scrollRangeToVisible(cursor);
                // Materialize the target before measuring it. Row heights and
                // the number of displayed rows differ across presentations.
                if let Some(dy) = anchor.viewport_y
                    && let Some(y) = line_top(editor, range.start)
                {
                    let clip = editor.visibleRect();
                    let dy = dy.clamp(-code_size(), (clip.size.height - code_size() - 12.).max(0.));
                    scroll_to(editor, (y - dy).max(0.));
                }
                self.work.sync_y = editor.visibleRect().origin.y;
                if let (Some(left), Some(after)) = (&self.detail, &self.work.other) {
                    let peer = if right { left } else { after };
                    scroll_to(peer, self.work.sync_y);
                }
                for (i, pane) in [&self.detail, &self.work.other].into_iter().enumerate() {
                    if let (Some(kept), Some(view)) = (kept, pane) {
                        let y = view.visibleRect().origin.y;
                        view.scrollPoint(NSPoint::new(kept.x[i], y));
                    }
                }
                return true;
            }
        }
        false
    }

    pub fn jump_hunk(&self, forward: bool) {
        let Some((detail, right)) = self.diff_side() else {
            return;
        };
        let offsets = if right {
            &self.work.document.right_hunks
        } else {
            &self.work.document.hunks
        };
        if offsets.is_empty() {
            return;
        }
        let here = NSTextInputClient::selectedRange(detail).location;
        let next = if forward {
            offsets.partition_point(|&n| n <= here) % offsets.len()
        } else {
            (offsets.partition_point(|&n| n < here) + offsets.len() - 1) % offsets.len()
        };
        let cursor = NSRange::new(offsets[next], 0);
        self.window.makeFirstResponder(Some(detail));
        detail.setSelectedRange(cursor);
        detail.scrollRangeToVisible(cursor);
        self.status
            .setStringValue(&ns(&format!("Hunk {} of {}", next + 1, offsets.len())));
    }

    pub fn pin_review_path(&mut self) {
        if !self.work.review || self.work.patch.is_none() {
            return;
        }
        let (Some(label), Some(editor)) = (&self.work.title, &self.detail) else {
            return;
        };
        let doc = &mut self.work.document;
        let top = editor.visibleRect().origin.y;
        let caret = NSTextInputClient::selectedRange(&**editor).location;
        // A diff that has just loaded may show a kept place far from its caret.
        let shows = |offset: usize| {
            let at = |y| editor.characterIndexForInsertionAtPoint(NSPoint::new(19., y));
            (at(top + 3.)..=at(top + editor.visibleRect().size.height)).contains(&offset)
        };
        let moved = doc.caret.map_or_else(|| shows(caret), |old| old != caret);
        if doc.files.is_empty() || (!moved && doc.scroll_y == Some(top)) {
            return;
        }
        doc.scroll_y = Some(top);
        doc.caret = Some(caret);
        let offset = if moved {
            caret
        } else if top <= 10. {
            0
        } else {
            editor.characterIndexForInsertionAtPoint(NSPoint::new(19., top + 3.))
        };
        let row = doc
            .files
            .partition_point(|(n, _)| *n <= offset)
            .saturating_sub(1);
        if doc.pinned != Some(row) {
            let name = doc.files[row]
                .1
                .as_ref()
                .map_or_else(|| String::from("File information"), |path| path.display());
            label.setStringValue(&ns(&format!("Review staged    ·    {name}")));
            label.setToolTip(Some(&ns(&name)));
            doc.pinned = Some(row);
        }
    }

    pub fn copy_code(&self) {
        if self.allowed(COPY_LINES)
            && let Some((view, _)) = self.diff_side()
        {
            gutter::copy(view, true);
        }
    }
}
