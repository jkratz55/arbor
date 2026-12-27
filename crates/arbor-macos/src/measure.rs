//! Feature-gated, main-thread instrumentation for the isolated scale example.
//! displayIfNeeded measures work submitted to AppKit, not compositor latency.
use super::*;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

thread_local! {
    static RUN:RefCell<Option<Run>>=const{RefCell::new(None)};
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Open,
    Patch,
    Refresh,
    History,
    Scroll(isize),
    Reopen,
    Drain(u64),
    Done,
}
type EditorLifetime = (objc2::rc::Weak<NSTextView>, objc2::rc::Weak<NSTextStorage>);
#[derive(Default)]
struct Retired {
    tables: Vec<objc2::rc::Weak<NSTableView>>,
    editors: BTreeMap<&'static str, Vec<EditorLifetime>>,
    snapshots: Vec<std::sync::Weak<Snapshot>>,
}
impl Retired {
    /// Count previously retired text networks without keeping an editor or
    /// backing store alive across event deliveries. Addresses are opt-in for
    /// an allocation trace on the disposable benchmark only.
    fn observe(&self, round: usize, idle: u64, addresses: bool) {
        let mut views = 0;
        let mut stores = 0;
        let mut older = 0;
        let mut units = 0;
        for (kind, items) in &self.editors {
            for (index, (view, storage)) in items.iter().enumerate() {
                views += usize::from(view.load().is_some());
                if let Some(store) = storage.load() {
                    stores += 1;
                    older += usize::from(index + 1 < items.len());
                    units += store.length();
                    if addresses && idle == 1 {
                        eprintln!("STORE_ADDRESS {kind} {index} {:p}", &*store);
                    }
                }
            }
        }
        assert_eq!(
            units, 0,
            "retired text remained readable at round {round}, idle {idle}"
        );
        eprintln!(
            "RETIRED round={round} idle={idle} views={views} stores={stores} older={older} units={units}"
        );
    }

    fn record(&mut self, w: &Window) {
        for (kind, editor) in [
            ("changes", w.detail.as_deref().filter(|_| !w.work.history)),
            (
                "description",
                w.work.compose.body.as_deref().filter(|_| !w.work.history),
            ),
            ("history", w.detail.as_deref().filter(|_| w.work.history)),
            ("inspector", w.work.inspector.as_ref().map(|i| &*i.body)),
        ] {
            if let Some(v) = editor
                // SAFETY: every editor's text network is confined to the AppKit main thread.
                && let Some(storage) = unsafe { v.textStorage() }
            {
                self.editors
                    .entry(kind)
                    .or_default()
                    .push((objc2::rc::Weak::new(v), objc2::rc::Weak::new(&storage)));
            }
        }
        self.tables
            .push(objc2::rc::Weak::new(&w.files.as_ref().unwrap().table));
        self.snapshots
            .push(Arc::downgrade(w.snapshot.as_ref().unwrap()));
    }
}
// Darwin malloc/malloc.h. Diagnostics are confined to the opt-in example.
#[repr(C)]
#[derive(Default)]
struct Statistics {
    blocks_in_use: std::ffi::c_uint,
    size_in_use: usize,
    max_size_in_use: usize,
    size_allocated: usize,
}
unsafe extern "C" {
    fn clock_gettime_nsec_np(clock: std::ffi::c_uint) -> u64;
    fn malloc_zone_statistics(zone: *mut std::ffi::c_void, stats: *mut Statistics);
}
fn heap_sample() {
    let mut s = Statistics::default();
    // SAFETY: NULL asks Darwin to sum all zones in this process. The writable
    // output lives through the synchronous call and matches malloc_statistics_t.
    unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut s) }
    eprintln!(
        "Heap in use {} KiB, reserved {} KiB, blocks {}",
        s.size_in_use / 1024,
        s.size_allocated / 1024,
        s.blocks_in_use
    );
}
/// The test has no actual keyboard or pointer input and may run inactive.
/// Compare it with an explicitly user-initiated workload without changing
/// the shipping app's background policy or preventing system sleep.
struct Activity(Retained<ProtocolObject<dyn NSObjectProtocol>>);
impl Drop for Activity {
    fn drop(&mut self) {
        // SAFETY: the token comes from the matching beginActivity call once.
        unsafe { objc2_foundation::NSProcessInfo::processInfo().endActivity(&self.0) }
    }
}
struct Run {
    _activity: Option<Activity>,
    retired: Retired,
    preview_seen: bool,
    exercise: bool,
    canceled: bool,
    cycles: usize,
    wakeups: usize,
    drain: bool,
    observe: bool,
    trace_stores: bool,
    wake_idle: bool,
    paths: usize,
    round: usize,
    start: Instant,
    phase: Phase,
    edit: Box<dyn Fn(char)>,
    samples: BTreeMap<&'static str, Vec<Duration>>,
}
pub fn measure(cycles: usize, paths: usize, edit: impl Fn(char) + 'static) {
    let activity = std::env::args().any(|s| s == "--active").then(|| {
        let info = objc2_foundation::NSProcessInfo::processInfo();
        eprintln!("Using a user-initiated activity while the fixture is running.");
        Activity(info.beginActivityWithOptions_reason(
            objc2_foundation::NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
            ns_string!("Measuring user-triggered Git navigation in a test window"),
        ))
    });
    RUN.set(Some(Run {
        _activity: activity,
        cycles,
        wakeups: 0,
        drain: std::env::args().any(|s| s == "--drain"),
        observe: std::env::args().any(|s| {
            matches!(
                s.as_str(),
                "--observe-stores" | "--trace-stores" | "--wake-idle"
            )
        }),
        trace_stores: std::env::args().any(|s| s == "--trace-stores"),
        wake_idle: std::env::args().any(|s| s == "--wake-idle"),
        paths,
        round: 0,
        retired: Retired::default(),
        preview_seen: false,
        exercise: std::env::args().any(|s| s == "--exercise"),
        canceled: false,
        start: Instant::now(),
        phase: Phase::Open,
        edit: Box::new(edit),
        samples: BTreeMap::new(),
    }));
}
pub(super) fn delivered() {
    RUN.with_borrow_mut(|state| {
        if let Some(r) = state {
            r.wakeups += 1;
        }
    });
}
pub(super) fn enabled() -> bool {
    RUN.with_borrow(Option::is_some)
}
fn thread_cpu() -> Duration {
    // SAFETY: Darwin _time.h defines CLOCK_THREAD_CPUTIME_ID as 16.
    // This reads the calling thread's clock and uses no pointers.
    Duration::from_nanos(unsafe { clock_gettime_nsec_np(16) })
}
pub(super) struct Task(Instant, Duration);
impl Task {
    pub(super) fn start() -> Self {
        Self(Instant::now(), thread_cpu())
    }
    pub(super) fn describe(&self, event: impl std::fmt::Debug) {
        let wall = self.0.elapsed();
        if wall > Duration::from_millis(60) {
            let cpu = thread_cpu().saturating_sub(self.1);
            eprintln!(
                "Slow {event:?} wall={:.2} cpu={:.2} ms",
                wall.as_secs_f64() * 1000.,
                cpu.as_secs_f64() * 1000.
            );
        }
    }
    pub(super) fn record(&self) {
        let d = self.0.elapsed();
        let cpu = thread_cpu().saturating_sub(self.1);
        RUN.with_borrow_mut(|s| {
            if let Some(r) = s {
                r.samples.entry("tick").or_default().push(d);
                r.samples.entry("tick-cpu").or_default().push(cpu);
                self.describe("full callback");
            }
        });
    }
}
fn display(w: &Window) {
    let start = Task::start();
    w.window.contentView().unwrap().layoutSubtreeIfNeeded();
    w.window.displayIfNeeded();
    start.describe("layout and display");
}
impl Run {
    fn sample(&mut self, name: &'static str) {
        self.samples
            .entry(name)
            .or_default()
            .push(self.start.elapsed());
    }
    fn step(&mut self, w: &mut Window) {
        assert!(
            self.start.elapsed().as_secs() < 30,
            "Timed out in {:?} on round {}",
            self.phase,
            self.round
        );
        let expected = if self.round == 0 || !self.round.is_multiple_of(2) {
            'x'
        } else {
            'z'
        };
        match self.phase {
            Phase::Open => {
                if w.loading.is_some() && w.files.is_some() && !self.preview_seen {
                    assert!(
                        w.snapshot.is_none()
                            && w.allowed(CANCEL)
                            && !w.allowed(STAGE_VISIBLE)
                            && !w.allowed(COMMIT)
                    );
                    assert_eq!(w.files.as_ref().unwrap().table.numberOfRows(), 100);
                    display(w);
                    self.sample(if self.round == 0 {
                        "first-preview"
                    } else {
                        "warm-preview"
                    });
                    if self.round == 0 && std::env::args().any(|arg| arg == "--capture") {
                        w.capture("tracked-preview")
                    }
                    if self.exercise && self.round == 0 {
                        if !self.canceled {
                            let path = w.checkout.as_ref().unwrap().root.canonical.clone();
                            w.command(STAGE_VISIBLE);
                            assert!(!w.session.pending(arbor_app::Slot::Write));
                            w.command(CANCEL);
                            assert!(
                                w.checkout.is_none() && w.loading.is_none() && w.snapshot.is_none()
                            );
                            assert!(!w.session.pending(arbor_app::Slot::Status));
                            assert!(w.session.tracked_preview().is_none());
                            self.canceled = true;
                            w.session.request(Query::Inspect(path));
                            self.start = Instant::now();
                            return;
                        }
                        w.files.as_ref().unwrap().select(3);
                    }
                    self.preview_seen = true;
                }
                let Some(s) = w.snapshot.as_ref() else { return };
                assert_eq!(s.status.paths(), self.paths);
                if self.exercise && self.round == 0 {
                    assert!(self.canceled && self.preview_seen);
                    let list = w.files.as_ref().unwrap();
                    let path = &w.work.rows[list.table.selectedRow() as usize]
                        .as_ref()
                        .unwrap()
                        .path;
                    assert_eq!(path.bytes(), b"files/0000/000004.txt");
                    list.select(1);
                    eprintln!(
                        "Verified cancel, reopen, no bulk write and selected tracked preview path."
                    );
                }
                assert!(w.files.as_ref().unwrap().table.numberOfRows() > 0);
                display(w);
                self.sample(if self.round == 0 {
                    "first-status"
                } else {
                    "warm-status"
                });
                if self.cycles == 0 {
                    self.phase = Phase::Done;
                    return;
                }
                self.start = Instant::now();
                w.selection_changed();
                self.phase = Phase::Patch;
            }
            Phase::Patch => {
                let Some(p) = w.work.patch.as_ref() else {
                    return;
                };
                display(w);
                self.sample(if self.round == 0 {
                    "first-patch"
                } else {
                    "warm-patch"
                });
                assert!(p.text().contains(&expected.to_string().repeat(99)));
                if self.round == 0 {
                    self.phase = Phase::Reopen;
                    return;
                }
                let _ = w.session.changed();
                self.start = Instant::now();
                (self.edit)(if expected == 'x' { 'z' } else { 'x' });
                self.phase = Phase::Refresh;
            }
            Phase::Refresh => {
                let refresh = Task::start();
                w.check_for_changes();
                w.selection_changed();
                refresh.describe("refresh and selection");
                if !w.work.patch.as_ref().is_some_and(|p| {
                    p.text()
                        .contains(&if expected == 'x' { "z" } else { "x" }.repeat(99))
                }) {
                    return;
                }
                display(w);
                self.sample("external-save");
                self.start = Instant::now();
                if std::env::args().any(|arg| arg == "--drafts") {
                    let body = w.work.compose.body.as_ref().unwrap();
                    body.setString(&ns(&format!("Disposable description {}", self.round)));
                    w.save_message();
                }
                self.retired.record(w);
                let switch = Task::start();
                w.workspace_command(HISTORY);
                switch.describe("switch to history");
                assert!(w.session.pending(arbor_app::Slot::History));
                let key = Instant::now();
                w.command(FIND);
                display(w);
                assert!(w.work.filter.as_ref().unwrap().currentEditor().is_some());
                self.samples.entry("find").or_default().push(key.elapsed());
                self.phase = Phase::History;
            }
            Phase::History => {
                if w.work.history_data.is_empty() {
                    return;
                }
                assert_eq!(w.work.history_data.len(), 200);
                display(w);
                self.sample("history");
                let elapsed = *self.samples["history"].last().unwrap();
                let kind = if self.round == 1 {
                    "first-history"
                } else {
                    "warm-history"
                };
                self.samples.entry(kind).or_default().push(elapsed);
                self.phase = Phase::Scroll(0);
            }
            Phase::Scroll(i) => {
                self.start = Instant::now();
                let table = &w.files.as_ref().unwrap().table;
                table.scrollPoint(NSPoint::new(0., (i + 1) as f64 * 100.));
                display(w);
                self.sample("scroll");
                assert!(table.visibleRect().origin.y > 0.);
                self.phase = if i == 9 {
                    Phase::Reopen
                } else {
                    Phase::Scroll(i + 1)
                };
            }
            Phase::Reopen => {
                if self.observe {
                    self.retired.observe(self.round, 0, false);
                }
                heap_sample();
                eprintln!("CYCLE {}", self.round);
                if self.round == self.cycles {
                    if self.drain {
                        self.retired.record(w);
                        w.library();
                        display(w);
                        self.start = Instant::now();
                        self.phase = Phase::Drain(1);
                    } else {
                        self.phase = Phase::Done;
                    }
                    return;
                }
                let path = w.checkout.as_ref().unwrap().root.canonical.clone();
                self.retired.record(w);
                w.library();
                self.round += 1;
                self.preview_seen = false;
                self.start = Instant::now();
                w.session.request(Query::Inspect(path));
                self.phase = Phase::Open;
            }
            Phase::Drain(next) => {
                // Let the ordinary run loop release transient AppKit objects.
                // Optionally separate a quiet drain from a single application
                // event without sending any keyboard or pointer input.
                if self.start.elapsed().as_secs() >= next {
                    assert!(w.checkout.is_none() && w.snapshot.is_none());
                    if self.observe {
                        self.retired.observe(self.round, next, self.trace_stores);
                    }
                    heap_sample();
                    eprintln!("IDLE {next}");
                    if next == 5 && self.wake_idle {
                        eprintln!("Posting one windowless event at 5 seconds");
                        post_application_event(WORKER_EVENT, WORKER_TAG, false);
                    }
                    self.phase = match next {
                        1 => Phase::Drain(5),
                        5 => Phase::Drain(15),
                        _ => Phase::Done,
                    };
                }
            }
            Phase::Done => unreachable!(),
        }
    }
}
pub(super) fn advance(w: &mut Window) {
    RUN.with_borrow_mut(|state| {
        let Some(r) = state.as_mut() else { return };
        if matches!(r.phase, Phase::Done) {
            for (name, values) in &mut r.samples {
                values.sort();
                let n = values.len();
                let ms = |i: usize| values[i].as_secs_f64() * 1000.;
                eprintln!(
                    "{name} n={n} median={:.2} p95={:.2} max={:.2} ms",
                    ms(n / 2),
                    ms((95 * n).div_ceil(100) - 1),
                    ms(n - 1)
                );
            }
            eprintln!("Completed AppKit wakeups {}", r.wakeups);
            if r.cycles >= 2 {
                assert!(
                    r.wakeups > 0,
                    "Worker events were handled only by the fallback timer"
                );
            }
            let tables = r
                .retired
                .tables
                .iter()
                .filter(|t| t.load().is_some())
                .count();
            let snapshots = r
                .retired
                .snapshots
                .iter()
                .filter(|s| s.strong_count() > 0)
                .count();
            eprintln!(
                "Live tables {tables}, snapshots {snapshots} in {} recorded views",
                r.retired.tables.len()
            );
            for (kind, items) in &r.retired.editors {
                let views = items.iter().filter(|(v, _)| v.load().is_some()).count();
                let mut storage = 0;
                for (index, (_, weak)) in items.iter().enumerate() {
                    if let Some(store) = weak.load() {
                        if r.drain {
                            assert_eq!(store.length(), 0, "{kind} retained text after leaving");
                        }
                        storage += 1;
                        eprintln!(
                            "Retained {kind} sample {index}, UTF16 {}, managers {}",
                            store.length(),
                            store.layoutManagers().count()
                        );
                    }
                }
                eprintln!(
                    "Live {kind} editors {views}, storage {storage} in {} observations",
                    items.len()
                );
            }
            *state = None;
            w.stop_probe();
        } else {
            let start = Task::start();
            let before = r.phase;
            r.step(w);
            start.describe(before);
        }
    });
}
