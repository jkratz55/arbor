use super::file_action::FileTarget;
use super::*;
use arbor_domain::{Side, history::Node};
use objc2::Message;

/// Native labels stay individually accessible even when the topology is drawn.
#[derive(Clone)]
pub enum Row {
    Title(String),
    Command {
        group: String,
        name: String,
        shortcut: String,
        issue: Option<&'static str>,
    },
    Group {
        title: String,
        toggle: Option<(isize, bool)>,
        action: Option<(isize, String)>,
    },
    Reference {
        title: String,
        icon: &'static str,
        checked: bool,
    },
    Record {
        title: String,
        subtitle: String,
        badge: String,
        warning: bool,
    },
    Path {
        code: char,
        side: Side,
        target: Option<FileTarget>,
        review: bool,
        path: String,
    },
    Commit {
        node: Option<Node>,
        ancestry: String,
        graph_width: f64,
        date: String,
        subject: String,
        labels: String,
        author: String,
        hash: String,
    },
}

#[derive(Default)]
pub struct State {
    pub(super) file_target: RefCell<Option<FileTarget>>,
    fields: RefCell<Vec<Retained<NSTextField>>>,
    node: RefCell<Option<Node>>,
    extras: RefCell<Vec<Retained<NSView>>>,
}
define_class!(
    // SAFETY: custom view with main-thread-only AppKit controls. No manual memory management.
    #[unsafe(super=NSView)]
    #[thread_kind=MainThreadOnly]
    #[ivars=State]
    pub struct RowView;
    unsafe impl NSObjectProtocol for RowView {}
    impl RowView{
        #[unsafe(method(drawRect:))]
        fn draw(&self,_:NSRect){
            let node=self.ivars().node.borrow();
            if let Some(n)=&*node{draw_node(n,self.bounds().size.height)}
        }
    }
);

fn draw_node(n: &Node, h: f64) {
    let x = |lane: usize| 12. + 18. * lane as f64;
    let color = |lane: usize| match lane % 4 {
        0 => action_color(),
        1 => adaptive(0x265dac, 0x94c6ff),
        2 => adaptive(0x7951ac, 0xc4adff),
        _ => NSColor::systemPurpleColor(),
    };
    let join = |from: usize, y: f64, to: usize, end: f64| {
        let path = NSBezierPath::bezierPath();
        path.setLineWidth(2.);
        path.moveToPoint(NSPoint::new(x(from), y));
        path.curveToPoint_controlPoint1_controlPoint2(
            NSPoint::new(x(to), end),
            NSPoint::new(x(from), (y + end) * 0.5),
            NSPoint::new(x(to), (y + end) * 0.5),
        );
        color(from.max(to)).setStroke();
        path.stroke();
    };
    for (i, target) in n.continuations.iter().enumerate() {
        if let Some(dest) = target {
            join(i, h, *dest, 0.)
        } else {
            join(i, h, i, h / 2.)
        }
    }
    for p in &n.parents {
        join(n.column, h / 2., *p, 0.)
    }
    {
        let circle =
            NSBezierPath::bezierPathWithOvalInRect(rect(x(n.column) - 5., h / 2. - 5., 10., 10.));
        color(n.column).setFill();
        circle.fill();
        if n.parents.len() > 1 {
            NSColor::controlBackgroundColor().setFill();
            NSBezierPath::bezierPathWithOvalInRect(rect(x(n.column) - 2.5, h / 2. - 2.5, 5., 5.))
                .fill()
        }
    }
}

impl RowView {
    pub fn make(table: &NSTableView, row: &Row, width: f64) -> (Retained<NSView>, bool) {
        let id = ns_string!("ArborRow");
        let h = if matches!(row, Row::Group { .. }) {
            36.
        } else {
            table.rowHeight()
        };
        // SAFETY: identifier belongs to this table. No external nib owner is required.
        let mut fresh = false;
        let cell = unsafe { table.makeViewWithIdentifier_owner(id, None) }
            .and_then(|v| v.downcast::<Self>().ok())
            .unwrap_or_else(|| {
                fresh = true;
                let this = Self::alloc(mt()).set_ivars(State::default());
                // SAFETY: NSView's designated initializer.
                let view: Retained<Self> =
                    unsafe { msg_send![super(this),initWithFrame:rect(0.,0.,width,h)] };
                view.setIdentifier(Some(id));
                for _ in 0..4 {
                    let field = label(&view, "", rect(0., 0., 10., 20.), FIXED, 14., false);
                    field.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
                    view.ivars().fields.borrow_mut().push(field);
                }
                view
            });
        cell.setFrameSize(NSSize::new(width, h));
        for v in cell.ivars().extras.borrow_mut().drain(..) {
            v.removeFromSuperview()
        }
        let extra = |v: &NSView| cell.ivars().extras.borrow_mut().push(v.retain());
        let fields = cell.ivars().fields.borrow();
        for field in fields.iter() {
            field.setAlignment(NSTextAlignment::Left);
            field.setAccessibilityLabel(None);
            field.setHidden(true)
        }
        let put = |i: usize,
                   text: &str,
                   frame: NSRect,
                   mask: Mask,
                   font: Retained<NSFont>,
                   color: Retained<NSColor>| {
            let field = &fields[i];
            field.setFrame(frame);
            field.setAutoresizingMask(mask);
            field.setTextColor(Some(&color));
            field.setFont(Some(&font));
            field.setStringValue(&ns(text));
            field.setToolTip(Some(&ns(text)));
            field.setHidden(false);
        };
        let main = adaptive(0x192b33, 0xe9f1f2);
        let dim = secondary_color();
        let font = NSFont::systemFontOfSize(14.);
        let center = h / 2. - 10.;
        cell.ivars().node.replace(None);
        cell.ivars().file_target.replace(None);
        match row {
            Row::Title(title) => put(
                0,
                title,
                rect(4., center, width - 8., 20.),
                WIDE,
                font,
                main,
            ),
            Row::Command {
                group,
                name,
                shortcut,
                issue,
            } => {
                let ink = if issue.is_some() { dim.clone() } else { main };
                put(
                    0,
                    group,
                    rect(7., center, 94., 20.),
                    FIXED,
                    NSFont::systemFontOfSize(12.),
                    dim.clone(),
                );
                put(
                    1,
                    name,
                    rect(106., center, width - 211., 20.),
                    WIDE,
                    font,
                    ink,
                );
                put(
                    2,
                    shortcut,
                    rect(width - 95., center, 88., 20.),
                    RIGHT,
                    NSFont::systemFontOfSize(13.),
                    dim,
                );
                fields[2].setAlignment(NSTextAlignment::Right);
                if let Some(why) = issue {
                    fields[1].setToolTip(Some(&ns(why)));
                    fields[1]
                        .setAccessibilityLabel(Some(&ns(&format!("{name}, unavailable. {why}"))));
                }
            }
            Row::Record {
                title,
                subtitle,
                badge,
                warning,
            } => {
                put(
                    0,
                    title,
                    rect(9., center + 10., (width - 117.).max(1.), 20.),
                    WIDE,
                    NSFont::systemFontOfSize_weight(14., 0.3),
                    main,
                );
                put(
                    1,
                    subtitle,
                    rect(9., center - 10., (width - 18.).max(1.), 19.),
                    WIDE,
                    NSFont::monospacedSystemFontOfSize_weight(11.5, 0.),
                    dim,
                );
                put(
                    2,
                    badge,
                    rect(width - 103., center + 9., 99., 19.),
                    RIGHT,
                    NSFont::systemFontOfSize_weight(12., 0.35),
                    if *warning {
                        remove_color()
                    } else {
                        action_color()
                    },
                );
                fields[2].setAlignment(NSTextAlignment::Right);
            }
            Row::Group {
                title,
                toggle,
                action,
            } => {
                let reserve = if action.is_some() {
                    if toggle.is_some() { 32. } else { 125. }
                } else {
                    0.
                };
                if let Some((tag, closed)) = toggle {
                    let b = button(
                        &cell,
                        &format!("  {title}"),
                        rect(0., 2., width - reserve, 32.),
                        WIDE,
                        *tag,
                    );
                    b.setBordered(false);
                    b.setAlignment(NSTextAlignment::Left);
                    b.setFont(Some(&NSFont::systemFontOfSize_weight(13., 0.35)));
                    b.setContentTintColor(Some(&dim));
                    b.setAccessibilityLabel(Some(&ns(&format!(
                        "{} {title}",
                        if *closed { "Expand" } else { "Collapse" }
                    ))));
                    symbol(
                        &b,
                        if *closed {
                            "chevron.right"
                        } else {
                            "chevron.down"
                        },
                    );
                    extra(&b);
                } else {
                    put(
                        0,
                        title,
                        rect(5., center, (width - reserve - 8.).max(20.), 20.),
                        WIDE,
                        NSFont::systemFontOfSize_weight(
                            if table.tag() == FILE { 12. } else { 13. },
                            0.35,
                        ),
                        main,
                    );
                }
                if let Some((tag, name)) = action {
                    let b = button(
                        &cell,
                        if name == "+" { "" } else { name },
                        rect(width - reserve, 2., reserve, 32.),
                        RIGHT,
                        *tag,
                    );
                    b.setBordered(false);
                    b.setFont(Some(&NSFont::systemFontOfSize_weight(
                        if table.tag() == FILE { 12. } else { 13. },
                        0.3,
                    )));
                    b.setContentTintColor(Some(&action_color()));
                    if table.tag() == FILE {
                        b.setAccessibilityLabel(Some(&ns(&format!("{name} · {title}"))));
                    }
                    if name == "+" {
                        let description = match *tag {
                            BRANCH => "New branch",
                            TAGS => "Manage tags",
                            _ => "Manage remotes",
                        };
                        symbol(&b, "plus");
                        b.setAccessibilityLabel(Some(&ns(description)));
                        b.setToolTip(Some(&ns(description)));
                    } else {
                        b.setAlignment(NSTextAlignment::Right)
                    }
                    extra(&b);
                }
            }
            Row::Reference {
                title,
                icon,
                checked,
            } => {
                let image = NSImageView::new(mt());
                image.setImage(
                    NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns(icon), None)
                        .as_deref(),
                );
                let color = if *checked { action_color() } else { dim };
                image.setContentTintColor(Some(&color));
                image.setAccessibilityElement(false);
                place(&cell, &image, rect(6., center, 18., 20.), FIXED);
                extra(&image);
                put(
                    0,
                    title,
                    rect(33., center, width - 58., 20.),
                    WIDE,
                    NSFont::systemFontOfSize_weight(14., if *checked { 0.3 } else { 0. }),
                    if *checked { action_color() } else { main },
                );
                if *checked {
                    put(
                        1,
                        "✓",
                        rect(width - 20., center, 20., 20.),
                        RIGHT,
                        font,
                        color,
                    );
                    fields[1].setAccessibilityLabel(Some(ns_string!("Current branch")));
                }
            }
            Row::Path {
                code,
                path,
                side,
                target,
                review,
            } => {
                let (action, group) = match side {
                    Side::Staged => ("Unstage", if *review { "Included" } else { "Staged" }),
                    Side::Unstaged => ("Stage", if *review { "Excluded" } else { "Unstaged" }),
                    Side::Conflict => ("Resolve…", "Conflict"),
                };
                let label_text = format!("{action} {path}");
                if let Some(target) = target {
                    cell.ivars().file_target.replace(Some(target.clone()));
                    let b = button(
                        &cell,
                        action,
                        rect(width - 75., center - 5., 74., 30.),
                        RIGHT,
                        file_action::ROW_ACTION,
                    );
                    b.setBordered(false);
                    b.setFont(Some(&NSFont::systemFontOfSize_weight(12., 0.3)));
                    b.setContentTintColor(Some(&action_color()));
                    b.setAlignment(NSTextAlignment::Right);
                    b.setAccessibilityLabel(Some(&ns(&label_text)));
                    b.setToolTip(Some(&ns(&label_text)));
                    extra(&b);
                } else {
                    put(
                        3,
                        group,
                        rect(width - 75., center, 74., 20.),
                        RIGHT,
                        NSFont::systemFontOfSize_weight(12., 0.2),
                        secondary_color(),
                    );
                    fields[3].setAlignment(NSTextAlignment::Right);
                }
                let (dir, name) = path
                    .rsplit_once('/')
                    .unwrap_or(("Repository root", path.as_str()));
                let color = match code {
                    'M' => adaptive(0x1759a3, 0x87c1ff),
                    'D' | 'U' => remove_color(),
                    '?' => adaptive(0x91510a, 0xffc677),
                    _ => insert_color(),
                };
                put(
                    0,
                    &code.to_string(),
                    rect(5., center, 20., 20.),
                    FIXED,
                    NSFont::monospacedSystemFontOfSize_weight(13., 0.4),
                    color,
                );
                let kind = match code {
                    'M' => "Modified",
                    'D' => "Deleted",
                    'U' => "Unmerged",
                    'A' if *side == Side::Unstaged => "Intent to add, excluded from commit",
                    'A' => "Added",
                    'R' => "Renamed",
                    'C' => "Copied",
                    'T' => "Type changed",
                    '?' => "Untracked",
                    _ => "File status",
                };
                let status = ns(&format!("{group}, {kind}"));
                fields[0].setAccessibilityLabel(Some(&status));
                fields[0].setToolTip(Some(&status));
                put(
                    1,
                    name,
                    rect(30., center + 9., (width - 110.).max(1.), 20.),
                    WIDE,
                    NSFont::systemFontOfSize_weight(14., 0.25),
                    main,
                );
                put(
                    2,
                    dir,
                    rect(30., center - 9., (width - 110.).max(1.), 20.),
                    WIDE,
                    NSFont::systemFontOfSize(12.),
                    dim,
                );
            }
            Row::Commit {
                node,
                ancestry,
                graph_width,
                date,
                subject,
                labels,
                author,
                hash,
            } => {
                cell.ivars().node.replace(node.clone());
                let [author_x, date_x, hash_x] = inspector::metadata_columns(width, hash.len());
                let mut left = *graph_width;
                if !labels.is_empty() {
                    let badge = label(&cell, labels, rect(0., 0., 10., 20.), FIXED, 12., true);
                    badge.sizeToFit();
                    let badge_width = (badge.frame().size.width + 18.)
                        .min(180.)
                        .min((author_x - left - 115.).max(60.));
                    let box_view = tint(
                        &cell,
                        rect(left, center - 2., badge_width, 24.),
                        FIXED,
                        &selected_color(),
                        6.,
                    );
                    badge.setFrame(rect(left + 6., center, badge_width - 12., 20.));
                    badge.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
                    badge.setTextColor(Some(&action_color()));
                    badge.setToolTip(Some(&ns(labels)));
                    cell.addSubview(&badge);
                    extra(&box_view);
                    extra(&badge);
                    left += badge_width + 10.;
                }
                put(
                    3,
                    date,
                    rect(date_x, center, 104., 20.),
                    RIGHT,
                    NSFont::systemFontOfSize(12.),
                    NSColor::secondaryLabelColor(),
                );
                put(
                    0,
                    subject,
                    rect(left, center, (author_x - left - 15.).max(20.), 20.),
                    WIDE,
                    font,
                    main,
                );
                put(
                    1,
                    author,
                    rect(author_x, center, 137., 20.),
                    RIGHT,
                    NSFont::systemFontOfSize(13.),
                    dim,
                );
                put(
                    2,
                    hash,
                    rect(hash_x, center, width - hash_x - 2., 20.),
                    RIGHT,
                    NSFont::monospacedSystemFontOfSize_weight(13., 0.),
                    NSColor::secondaryLabelColor(),
                );
                fields[2].setAccessibilityLabel(Some(&ns(&format!("Commit {hash}. {ancestry}"))));
            }
        }
        cell.setNeedsDisplay(true);
        drop(fields);
        (Retained::into_super(cell), fresh)
    }
}

define_class!(
    // SAFETY: AppKit owns selection, focus, navigation and accessibility. Only
    // the background drawing differs from NSTableRowView.
    #[unsafe(super=NSTableRowView)]
    #[thread_kind=MainThreadOnly]
    #[ivars=()]
    struct SelectionRow;
    unsafe impl NSObjectProtocol for SelectionRow {}
    impl SelectionRow{
        // Custom pale selection needs the normal text palette even in a
        // focused table. AppKit otherwise resolves labelColor as white.
        #[unsafe(method(interiorBackgroundStyle))]
        fn contrast(&self)->NSBackgroundStyle{NSBackgroundStyle::Normal}
        #[unsafe(method(drawSelectionInRect:))]
        fn highlight(&self,_dirty:NSRect){
            let frame=self.bounds();
            selected_color().setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(frame,7.,7.).fill();
            action_color().setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect(0.,4.,3.,frame.size.height-8.),1.5,1.5).fill()
        }
    }
);
pub fn selection_row(table: &NSTableView) -> Retained<NSTableRowView> {
    let id = ns_string!("ArborSelectionRow");
    // SAFETY: our private identifier is only used for SelectionRow instances.
    if let Some(view) = unsafe { table.makeViewWithIdentifier_owner(id, None) }
        .and_then(|v| v.downcast::<NSTableRowView>().ok())
    {
        return view;
    }
    let this = SelectionRow::alloc(mt()).set_ivars(());
    // SAFETY: the subclass has no additional ivars beyond its unit marker.
    let row: Retained<SelectionRow> =
        unsafe { msg_send![super(this),initWithFrame:rect(0.,0.,1.,table.rowHeight())] };
    row.setIdentifier(Some(id));
    Retained::into_super(row)
}
