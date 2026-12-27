use super::*;
use arbor_domain::{Operation, Side};

pub(super) struct Controls {
    pub(super) files: List,
    pub(super) files_title: Retained<NSTextField>,
    pub(super) operation: Retained<NSTextField>,
    pub(super) external: Retained<NSButton>,
    pub(super) commands: Vec<Retained<NSButton>>,
    pub(super) inputs: [Retained<NSTextView>; 2],
    pub(super) result: Retained<NSTextView>,
    pub(super) choices: Vec<Retained<NSButton>>,
    pub(super) progress: Retained<NSTextField>,
    pub(super) save: Retained<NSButton>,
    pub(super) status: Retained<NSTextField>,
}

fn split(parent: &NSView, frame: NSRect, vertical: bool) -> [Retained<NSView>; 2] {
    let s = NSSplitView::initWithFrame(NSSplitView::alloc(mt()), frame);
    s.setVertical(vertical);
    s.setDividerStyle(NSSplitViewDividerStyle::Thin);
    place(parent, &s, frame, WIDE | TALL);
    let (w, h) = (frame.size.width, frame.size.height);
    let (a, b) = if vertical {
        ((w - 1.) / 2., h)
    } else {
        (w, (h - 1.) / 2.)
    };
    let first = view(rect(0., 0., a, b));
    let second = view(rect(w - a, h - b, a, b));
    s.addSubview(&first);
    s.addSubview(&second);
    [first, second]
}

fn source(
    pane: &NSView,
    title: &str,
    id: &str,
    action: &str,
    tag: isize,
    buttons: &mut Vec<Retained<NSButton>>,
) -> Retained<NSTextView> {
    let size = pane.bounds().size;
    let (w, h) = (size.width, size.height);
    label(
        pane,
        title,
        rect(16., h - 28., w - 135., 20.),
        TOP | WIDE,
        13.,
        true,
    );
    label(
        pane,
        id,
        rect(16., h - 47., w - 126., 19.),
        TOP | WIDE,
        12.,
        false,
    )
    .setTextColor(Some(&NSColor::secondaryLabelColor()));
    buttons.push(button(
        pane,
        action,
        rect(w - 117., h - 43., 108., 32.),
        RIGHT | TOP,
        tag,
    ));
    code::mount(pane, rect(0., 0., w, h - 54.), false, title)
}

impl Controls {
    pub(super) fn mount(canvas: &NSView, s: &Snapshot, data: &Conflict) -> Self {
        let size = canvas.bounds().size;
        let (w, h) = (size.width, size.height);
        fill(canvas, &NSColor::windowBackgroundColor());
        let rail = 198.;
        let pane = view(rect(rail, 0., w - rail, h));
        place(canvas, &pane, pane.frame(), WIDE | TALL);
        let w = w - rail;
        let back = button(
            canvas,
            " Changes",
            rect(85., h - 46., 108., 32.),
            TOP,
            CHANGES,
        );
        symbol(&back, "chevron.backward");
        let name = s
            .repo
            .root
            .canonical
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let head = s
            .status
            .head
            .as_ref()
            .map_or_else(String::new, |h| h.label());
        label(
            &pane,
            &format!("{name}     /     {head}"),
            rect(18., h - 43., w - 488., 25.),
            TOP | WIDE,
            14.,
            true,
        );
        let external = button(
            &pane,
            "Open in Merge App…",
            rect(w - 461., h - 46., 161., 32.),
            TOP | RIGHT,
            MERGE_FILE,
        );
        external.setToolTip(Some(ns_string!(
            "Open the file on disk. Your draft stays in Arbor."
        )));
        let mut commands = vec![
            back,
            button(
                &pane,
                "Common Base",
                rect(w - 296., h - 46., 133., 32.),
                TOP | RIGHT,
                SHOW_BASE,
            ),
            button(
                &pane,
                "Current File",
                rect(w - 155., h - 46., 139., 32.),
                TOP | RIGHT,
                SHOW_DISK,
            ),
        ];
        let paths = s
            .status
            .changes
            .iter()
            .filter(|c| c.side == Side::Conflict)
            .collect::<Vec<_>>();
        let files_title = label(
            canvas,
            &format!("Unresolved files   {}", paths.len()),
            rect(17., h - 99., rail - 24., 23.),
            TOP,
            13.,
            true,
        );
        let files = List::new(
            canvas,
            rect(4., 179., rail - 8., h - 288.),
            TALL,
            "Unresolved paths",
        );
        files.load(paths.iter().map(|c| c.path.display()).collect());
        if let Some(i) = paths.iter().position(|c| **c == data.change) {
            files.select(i)
        }
        let open = button(
            canvas,
            "Open Selected",
            rect(10., 140., rail - 20., 32.),
            FIXED,
            OPEN_CONFLICT,
        );
        open.setEnabled(false);
        commands.push(open);
        commands.extend([
            button(
                canvas,
                "Show in Finder",
                rect(10., 102., rail - 20., 32.),
                FIXED,
                REVEAL_PATH,
            ),
            button(
                canvas,
                "Reload…",
                rect(10., 59., rail - 20., 32.),
                FIXED,
                REFRESH,
            ),
            button(
                canvas,
                "Save Draft As…",
                rect(10., 17., rail - 20., 32.),
                FIXED,
                EXPORT_DRAFT,
            ),
        ]);

        let banner = view(rect(0., h - 102., w, 44.));
        place(&pane, &banner, banner.frame(), WIDE | TOP);
        fill(
            &banner,
            &NSColor::systemOrangeColor().colorWithAlphaComponent(0.14),
        );
        let operation = match s.operation {
            Operation::Rebase => "Rebase paused",
            Operation::Merge => "Merge paused",
            Operation::CherryPick => "Cherry-pick paused",
            Operation::Revert => "Revert paused",
            _ => "Unmerged changes",
        };
        let step = s
            .sequence_step
            .map_or_else(String::new, |(i, n)| format!("     /     Step {i} of {n}"));
        let count = paths.len();
        let plural = if count == 1 { "" } else { "s" };
        let operation = label(
            &banner,
            &format!("{operation}{step}     /     {count} unresolved file{plural}"),
            rect(18., 10., w - 235., 22.),
            WIDE,
            13.,
            true,
        );
        if matches!(s.operation, Operation::Rebase | Operation::CherryPick) {
            let skip = button(&banner, "Skip…", rect(w - 188., 6., 82., 32.), RIGHT, SKIP);
            skip.setEnabled(s.skip_allowed());
            if !s.skip_allowed() {
                skip.setToolTip(Some(ns_string!(
                    "Choose Git → Inspect Active Operation to review this stop."
                )));
            }
            commands.push(skip);
        }
        if matches!(
            s.operation,
            Operation::Rebase | Operation::CherryPick | Operation::Merge | Operation::Revert
        ) {
            commands.push(button(
                &banner,
                "Abort…",
                rect(w - 104., 6., 94., 32.),
                RIGHT,
                ABORT,
            ));
        }
        label(
            &pane,
            &data.change.path.display(),
            rect(18., h - 143., w - 252., 26.),
            WIDE | TOP,
            16.,
            true,
        );
        let mut choices = vec![
            button(
                &pane,
                "Previous",
                rect(w - 224., h - 145., 110., 32.),
                TOP | RIGHT,
                PREVIOUS,
            ),
            button(
                &pane,
                "Next",
                rect(w - 112., h - 145., 102., 32.),
                TOP | RIGHT,
                NEXT,
            ),
        ];
        let [top, bottom] = split(&pane, rect(0., 62., w, h - 218.), false);
        let [a, b] = split(&top, top.bounds(), true);
        let (left, right) = labels(s.operation);
        let commit = s.status.head.as_ref().and_then(|h| h.oid());
        let other = match s.operation {
            Operation::Merge => s.merge_parent.as_ref(),
            Operation::CherryPick | Operation::Rebase => s.sequence_commit.as_ref(),
            _ => None,
        };
        let id = |i: usize, v: Option<&arbor_domain::Oid>| {
            v.map_or_else(
                || format!("Blob {}", data.stages[i].short()),
                |oid| format!("Commit {}", oid.short()),
            )
        };
        let inputs = [
            source(
                &a,
                left,
                &id(1, commit),
                "Use Left",
                TAKE_LEFT,
                &mut choices,
            ),
            source(
                &b,
                right,
                &id(2, other),
                "Use Right",
                TAKE_RIGHT,
                &mut choices,
            ),
        ];

        let y = bottom.bounds().size.height;
        let progress = label(
            &bottom,
            "",
            rect(16., y - 36., w - 405., 23.),
            TOP | WIDE,
            13.,
            true,
        );
        choices.push(button(
            &bottom,
            "Left + Right",
            rect(w - 393., y - 41., 113., 32.),
            RIGHT | TOP,
            BOTH,
        ));
        choices.push(button(
            &bottom,
            "Right + Left",
            rect(w - 279., y - 41., 113., 32.),
            RIGHT | TOP,
            REVERSE,
        ));
        let accept = button(
            &bottom,
            "Accept Region",
            rect(w - 165., y - 41., 154., 32.),
            RIGHT | TOP,
            ACCEPT_REGION,
        );
        accept.setContentTintColor(Some(&accent()));
        choices.push(accept);
        let result = code::mount(&bottom, rect(0., 0., w, y - 50.), true, "Editable result");
        result.setUsesFindBar(true);
        result.setAutomaticSpellingCorrectionEnabled(false);
        result.setAutomaticTextReplacementEnabled(false);
        let status = label(&pane, "", rect(16., 19., w - 196., 22.), WIDE, 12., false);
        status.setTextColor(Some(&NSColor::secondaryLabelColor()));
        let save = button(
            &pane,
            "Save and Stage…",
            rect(w - 171., 14., 158., 34.),
            RIGHT,
            SAVE_RESULT,
        );
        save.setEnabled(false);
        Self {
            files,
            files_title,
            operation,
            commands,
            external,
            inputs,
            result,
            choices,
            progress,
            save,
            status,
        }
    }
}

/// Show context only when the region can be located unambiguously in this stage.
pub(super) fn paint(editor: &NSTextView, source: &str, region: Option<&str>, tint: code::Mark) {
    editor.setAccessibilityHelp(None);
    let Some(text) = region else {
        code::present(editor, source, 1, None);
        return;
    };
    if text.is_empty() {
        code::present(editor, "", 0, None);
        editor.setAccessibilityHelp(Some(ns_string!("No lines on this side.")));
        return;
    }
    // Search again from the first line itself to catch overlapping repeats.
    let pattern = format!("\n{text}");
    let start = if source.starts_with(text) {
        Some(0)
    } else {
        source.find(&pattern).map(|i| i + 1)
    };
    let Some(i) = start.filter(|&i| !source[i..].contains(&pattern)) else {
        // Repeated text cannot be assigned a reliable source line number.
        code::present(
            editor,
            text,
            0,
            Some((NSRange::new(0, text.encode_utf16().count()), tint)),
        );
        return;
    };
    let start = source[..i]
        .match_indices('\n')
        .rev()
        .nth(4)
        .map_or(0, |(n, _)| n + 1);
    let end = i + text.len();
    let stop = source[end..]
        .match_indices('\n')
        .nth(4)
        .map_or(source.len(), |(n, _)| end + n + 1);
    let line = source[..start].lines().count() + 1;
    let highlight = NSRange::new(
        source[start..i].encode_utf16().count(),
        text.encode_utf16().count(),
    );
    code::present(editor, &source[start..stop], line, Some((highlight, tint)));
}
