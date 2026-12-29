#![cfg(target_os = "macos")]
use arbor_app::store::{Bookmark, Local, PrivacyEdit, Store};
use arbor_app::{Answer, Query, Service, Session};
use arbor_domain::{Checkout, Snapshot, history::Scope};
use objc2::{
    DefinedClass, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, ProtocolObject},
    sel,
};
use objc2_app_kit::*;
use objc2_foundation::{
    MainThreadMarker, NSIndexSet, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRange,
    NSRect, NSSize, NSString, NSTimer, ns_string,
};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    sync::Arc,
};
mod accessibility;
mod actions;
#[cfg(debug_assertions)]
mod commit_probe;
mod composer;
mod diagnostics;
#[cfg(debug_assertions)]
pub mod view_probe;
use diagnostics::DIAGNOSTICS;
mod drafts;
mod file_action;
mod file_info;
mod file_preview;
mod file_sections;
mod message;
mod modal_input;
use actions::*;
mod inventory;
mod modules;
use inventory::*;
mod appearance_probe;
mod diff;
mod gutter;
mod hunks;
mod resolve;
use resolve::*;
mod change_review;
mod stash_apply;
mod sync;
use sync::*;
mod settings;
mod setup;
use settings::*;
mod focus;
mod handoff;
use focus::*;
mod history;
use handoff::*;
mod paths;
use paths::*;
#[cfg(feature = "ui-bench")]
mod instances;
#[cfg(feature = "ui-bench")]
mod study;
#[cfg(feature = "ui-bench")]
pub use study::study_probe;
#[cfg(feature = "ui-bench")]
mod measure;
#[cfg(feature = "ui-bench")]
pub use instances::instance_probe;
#[cfg(debug_assertions)]
mod receiver;
mod refresh;
#[cfg(feature = "ui-bench")]
pub use measure::measure;
#[cfg(debug_assertions)]
pub use receiver::{install_receiver, receiver_if_fixture};
mod trace;
use trace::*;
mod inspector;
use history::*;
use inspector::*;
mod ref_inspector;
mod references;
use references::*;
mod panel;
use panel::*;
mod replay;
mod replay_result;
use replay::*;
use replay_result::*;
mod publication;
mod recovery;
use recovery::*;
mod palette;
use palette::*;
mod missing_index;
mod navigation;
use navigation::*;
mod chrome;
mod library;
mod rows;
mod widgets;
use chrome::*;
mod workspace;
use rows::Row;
use widgets::*;
use workspace::*;

const RECENT: isize = 4;
const PIN: isize = 5;
const FORGET: isize = 6;
const REVOKE: isize = 7;
const INIT: isize = 8;
const CLONE: isize = 9;
const REVIEW_SETUP: isize = 195;
const CANCEL: isize = 28;
const NEW_WINDOW: isize = 60;
const MODULES: isize = 75;
const STAGE_VISIBLE: isize = 77;
const UNSTAGE_VISIBLE: isize = 78;
const TOGGLE_SPLIT: isize = 79;
const DIFF_FIND: isize = 93;
const WRAP: isize = 94;
const NEXT_HUNK: isize = 96;
const PREVIOUS_HUNK: isize = 97;
const WHITESPACE: isize = 80;
const EXPAND: isize = 151;
const IGNORE_SPACE: isize = 152;
const RESET_DIFF: isize = 153;
const DESCRIBE_LINE: isize = 194;
const COPY_LINES: isize = 81;
const OPEN: isize = 1;
const REFRESH: isize = 2;
const LIBRARY: isize = 3;

struct DelegateState {
    service: Service,
    ui: RefCell<Vec<Window>>,
    next: Cell<u64>,
    probe: bool,
    initial: RefCell<Vec<PathBuf>>,
    /// Folders opened from Finder while an alert held the windows.
    waiting: RefCell<Vec<PathBuf>>,
    probe_windows: RefCell<Vec<objc2::rc::Weak<NSWindow>>>,
}

define_class!(
    // SAFETY: NSObject has no extra subclass requirements. All UI state stays on the main thread.
    #[unsafe(super=NSObject)]
    #[thread_kind=MainThreadOnly]
    #[ivars=DelegateState]
    struct Delegate;
    unsafe impl NSObjectProtocol for Delegate {}
    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn launched(&self,_:&NSNotification){
            let initial=self.ivars().initial.take();
            let restoring=!self.ivars().probe && initial.is_empty();
            let paths=if restoring{library::saved_paths()}else{initial};
            if paths.is_empty(){self.new_window(None)}else{
                for path in paths{self.open_window(Some(path),restoring)}
            }
            // SAFETY: this selector takes one timer. The timer retains the delegate for its lifetime.
            unsafe{NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                0.033,self,sel!(tick:),None,true)};
            #[allow(deprecated)]
            NSApplication::sharedApplication(self.mtm()).activateIgnoringOtherApps(true);
        }
        #[unsafe(method(applicationDidBecomeActive:))]
        fn active(&self,_:&NSNotification){
            if !self.ivars().probe && let Ok(windows)=self.ivars().ui.try_borrow(){
                for w in windows.iter(){w.session.activated();}
            }
        }
        #[unsafe(method(application:openURLs:))]
        fn opened(&self,_:&NSApplication,urls:&objc2_foundation::NSArray<objc2_foundation::NSURL>){
            if !self.ivars().probe{
                for url in urls.iter().filter(|v|v.isFileURL()).take(8){
                    if let Some(path)=url.path(){
                        let path=PathBuf::from(path.to_string());
                        if self.ivars().next.get()==1{
                            let mut queue = self.ivars().initial.borrow_mut();
                            if queue.len()<8 && !queue.contains(&path){queue.push(path)}
                        }
                        else{self.new_window(Some(path))}
                    }
                }
            }
        }
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self,_:&NSApplication,visible:bool)->bool{
            self.reopen_windows(visible)
        }
        #[unsafe(method(applicationShouldTerminate:))]
        fn terminate(&self,_:&NSApplication)->NSApplicationTerminateReply{
            // Ask about edits only once nothing else keeps Arbor open.
            if let Ok(mut windows)=self.ivars().ui.try_borrow_mut() && windows.iter_mut().all(|w|w.finished(false)) && windows.iter_mut().all(Window::gives_up_edits){
                if !self.ivars().probe{library::remember_open(&windows)}
                NSApplicationTerminateReply::TerminateNow
            }else{NSApplicationTerminateReply::TerminateCancel}
        }
    }
    unsafe impl NSMenuItemValidation for Delegate{
        #[unsafe(method(validateMenuItem:))]
        fn validate(&self,item:&NSMenuItem)->bool{
            let key=self.command_window(item.tag());
            item.setToolTip(None);
            item.setState(0);
            item.tag()==0||self.ivars().ui.try_borrow().is_ok_and(|windows|
                (windows.is_empty() && from_empty_app(item.tag())) ||
                windows.iter().find(|w|Some(&w.window)==key.as_ref()).is_some_and(|w|{
                w.validate_item(item)
            }))
        }
    }
    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method_id(windowWillReturnFieldEditor:toObject:))]
        unsafe fn field_editor(&self,_:&NSWindow,client:Option<&AnyObject>)->Option<Retained<AnyObject>>{
            client.and_then(|c|c.downcast_ref::<composer::SummaryField>()).map(|field|field.ivars().clone().into())
        }
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self,sender:&NSWindow)->bool{
            self.ivars().ui.try_borrow_mut().is_ok_and(|mut windows|windows.iter_mut().find(|w|std::ptr::eq(&*w.window,sender)).is_none_or(|w|w.can_close(true)))
        }
        #[unsafe(method(windowWillClose:))]
        fn close(&self,note:&NSNotification){
            let Some(sender)=note.object()else{return};
            let Ok(mut windows)=self.ivars().ui.try_borrow_mut()else{return};
            windows.retain_mut(|w|{
                if !std::ptr::eq((&*w.window) as &AnyObject,&*sender){return true;}
                w.retire_checkout_editors();
                false
            });
            #[cfg(debug_assertions)]
            if windows.is_empty() && self.ivars().probe && drafts::fixture() {
                NSApplication::sharedApplication(mt()).stop(None);
                post_application_event(0,0,true);
            }
            // Keep the application and its File menu available after the
            // final window closes. Quit still runs the normal draft checks.
        }
    }
    impl Delegate{
        #[unsafe(method(tick:))]
        fn tick(&self,_:&NSTimer){
            self.pump(false);
            if self.ivars().probe{
                #[cfg(debug_assertions)]
                {
                    let layout=self.ivars().ui.try_borrow().ok().and_then(|ui|{
                        let w=ui.first()?;
                        (w.ticks==72 && !w.work.split).then(||w.work.comparison_mode.clone()).flatten()
                    });
                    if let Some(mode)=layout{
                        assert_eq!(mode.selectedSegment(),0);
                        assert!(mode.isEnabledForSegment(1));
                        assert_eq!(mode.action(),Some(sel!(invoke:)));
                        // SAFETY: exercise the native selector twice, including a re-selection.
                        unsafe {
                            assert!(mode.sendAction_to(mode.action(),None));
                            assert!(mode.window().is_some());
                            mode.setSelectedSegment(1);
                            assert!(mode.sendAction_to(mode.action(),None));
                        }
                        return;
                    }
                    let parent=self.ivars().ui.try_borrow().ok().and_then(|ui|ui.first()?.parent_probe_action());
                    if let Some(control)=parent{
                        control.selectItemAtIndex(2);
                        assert_eq!(control.action(),Some(sel!(invoke:)));
                        // SAFETY: the fixture's active NSPopUpButton is wired to invoke:.
                        unsafe{assert!(control.sendAction_to(control.action(),None));}
                        return;
                    }
                    let pref=self.next_settings_action();
                    if let Some(control)=pref{
                        // SAFETY: native test controls use the delegate's one-sender selector.
                        unsafe {
                            if control.downcast_ref::<NSSegmentedControl>().is_some(){
                                assert!(control.sendAction_to(Some(sel!(invoke:)),None));
                            }else{
                                control.performClick(None)
                            }
                        }
                        return
                    }
                    let action=self.ivars().ui.try_borrow().ok().and_then(|ui|ui.first()?.probe_button().or_else(||ui.first()?.hunk_button()).or_else(||ui.first()?.commit_probe_button()));
                    if let Some(button)=action{
                        // SAFETY: this is a fixture row button wired to invoke:.
                        unsafe{button.performClick(None)}
                        return
                    }
                }
                let stage=self.ivars().ui.try_borrow().ok().and_then(|ui|ui.first().map(|w|w.ticks));
                #[cfg(debug_assertions)]
                if stage==Some(151) && self.ivars().ui.borrow()[0].palette.is_some(){self.palette_probe()}
                if let Some(n @ 230..=270)=stage{self.cycle_probe(n);return}
                if stage==Some(135)&&self.ivars().ui.borrow().len()==1{
                    let path=self.ivars().ui.borrow()[0].checkout.as_ref().unwrap().root.canonical.clone();
                    self.new_window(Some(path));
                }
                if stage==Some(150){
                    // Opening the same checkout again shows this window and
                    // leaves no empty one behind.
                    let count=self.ivars().ui.borrow().len();
                    if count!=1||self.ivars().next.get()<3{eprintln!("Invalid duplicate window count {count}");std::process::exit(9)}
                    eprintln!("G3 window routing and close OK");
                }
                let button=self.ivars().ui.try_borrow().ok().and_then(|ui|ui.first().and_then(|w|{
                    if w.ticks==85 && !w.session.pending(arbor_app::Slot::Write){w.work.compose.buttons.get(1).cloned()}else{None}
                }));
                if let Some(button)=button{
                    // SAFETY: this is Arbor's Stage Hunk button with a known one-sender selector.
                    unsafe{button.performClick(None)}
                }
            }
        }
        #[unsafe(method(invoke:))]
        fn invoke(&self,sender:&AnyObject){
            let tag=sender.downcast_ref::<NSControl>().map(|c|c.tag())
                .or_else(||sender.downcast_ref::<NSMenuItem>().map(|c|c.tag()));
            let Some(tag)=tag else{return};
            if tag==TOGGLE_SPLIT && let Some(mode)=sender.downcast_ref::<NSSegmentedControl>() {
                if let Some(window)=mode.window()
                    && let Ok(mut windows)=self.ivars().ui.try_borrow_mut()
                    && let Some(w)=windows.iter_mut().find(|w|w.window==window)
                    && w.work.comparison_mode.as_deref().is_some_and(|v|std::ptr::eq(v,mode))
                {
                    let selected=mode.selectedSegment();
                    if matches!(selected,0|1) && mode.isEnabled() && mode.isEnabledForSegment(selected)
                        && w.allowed(tag) && (selected==1)!=w.work.split {
                        w.command(tag);
                    }else{
                        w.update_comparison_mode(mode.isEnabledForSegment(1));
                    }
                }
                return;
            }
            if tag==CHOOSE_PARENT {
                if let Some(control)=sender.downcast_ref::<NSPopUpButton>()
                    && let Some(window)=control.window()
                    && let Ok(mut windows)=self.ivars().ui.try_borrow_mut()
                    && let Some(w)=windows.iter_mut().find(|w|w.window==window)
                { w.choose_parent(control); }
                return;
            }
            if is_preference(tag) {
                if let Some(control)=sender.downcast_ref::<NSControl>()
                    && let Some(sheet)=control.window()
                    && let Ok(mut windows)=self.ivars().ui.try_borrow_mut()
                    && let Some(pos)=windows.iter().position(|w|w.preferences.as_ref().is_some_and(|p|p.window==sheet)){
                    windows[pos].siblings=windows.iter().filter_map(|w|w.checkout.as_ref().map(|repo|(repo.root.canonical.clone(),w.window.clone()))).collect();
                    windows[pos].preference_action(control);
                    windows[pos].siblings.clear();
                }
                return;
            }
            if matches!(tag,hunks::DISCLOSE|hunks::APPLY) {
                if let Some(button)=sender.downcast_ref::<NSButton>()
                    && let Some(window)=button.window()
                    && let Ok(mut windows)=self.ivars().ui.try_borrow_mut()
                    && let Some(w)=windows.iter_mut().find(|w| w.window==window)
                    && (!w.probe || w.hunk_fixture()) {
                    w.click_hunk(button);
                }
                return;
            }
            if matches!(tag, STAGE_VISIBLE | UNSTAGE_VISIBLE)
                && let Some(button)=sender.downcast_ref::<NSButton>()
            {
                if let Some(window)=button.window()
                    && let Ok(mut windows)=self.ivars().ui.try_borrow_mut()
                    && let Some(w)=windows.iter_mut().find(|w| w.window==window)
                    && !w.probe && w.section_button_current(button) && w.command_issue(tag).is_none()
                {
                    w.command(tag);
                }
                return;
            }
            if tag == file_action::ROW_ACTION {
                if let Some(button)=sender.downcast_ref::<NSButton>()
                    && let Some(window)=button.window()
                    && let Ok(mut windows)=self.ivars().ui.try_borrow_mut()
                    && let Some(w)=windows.iter_mut().find(|w| w.window==window)
                    && (!w.probe || w.row_fixture())
                {
                    w.activate_file_button(button);
                }
                return;
            }
            if self.ivars().probe && !matches!(tag,HUNK|NEW_WINDOW|NEW_TAB) && !is_palette_input(tag){
                #[cfg(debug_assertions)]
                if !matches!(tag,COMMIT|SHOW_COMMITTED) || !self.ivars().ui.try_borrow().is_ok_and(|ws|ws.first().is_some_and(Window::commit_fixture)){return}
                #[cfg(not(debug_assertions))]
                return
            }
            if tag==NEW_WINDOW{self.new_window(None);return}
            if tag==NEW_TAB{
                let old=self.command_window(NEW_TAB);
                self.new_window(None);
                let new=self.ivars().ui.try_borrow().ok().and_then(|ws|ws.last().map(|w|w.window.clone()));
                if let (Some(old), Some(new))=(old,new) && old!=new {
                    join_tab(&old,&new)
                }
                return;
            }
            if from_empty_app(tag) && self.ivars().ui.try_borrow().is_ok_and(|ui|ui.is_empty()) {
                self.new_window(None);
                if tag==LIBRARY{return}
            }
            let Some(window)=sender.downcast_ref::<NSControl>().and_then(|c|c.window()).or_else(||self.command_window(tag))else{return};
            if let Ok(mut windows)=self.ivars().ui.try_borrow_mut(){
                let Some(pos)=windows.iter().position(|w|w.window==window)else{return};
                if matches!(tag,REVOKE|FORGET) && let Some(bookmark)=windows[pos].files.as_ref().and_then(|list|windows[pos].bookmarks.get(list.table.selectedRow() as usize))
                    && windows.iter().any(|w|w.checkout.as_ref().is_some_and(|r|r.root.canonical==bookmark.path)){
                    ask("Repository in use","Close the repository window before removing its trust.",&["OK"]);return
                }
                if sender.downcast_ref::<NSMenuItem>().is_some() && windows[pos].command_issue(tag).is_some(){return}
                // A menu or button can fire between timer callbacks.
                windows[pos].siblings=windows.iter().filter_map(|w| w.checkout.as_ref()
                    .map(|repo|(repo.root.canonical.clone(),w.window.clone()))).collect();
                windows[pos].command(tag);
                windows[pos].siblings.clear();
            }
        }
    }
);
fn from_empty_app(tag: isize) -> bool {
    matches!(
        tag,
        NEW_WINDOW
            | NEW_TAB
            | OPEN
            | INIT
            | CLONE
            | LIBRARY
            | PREFERENCES
            | HELP
            | SHORTCUTS
            | DIAGNOSTICS
    )
}
fn join_tab(old: &NSWindow, new: &NSWindow) {
    if !old
        .tabbedWindows()
        .is_some_and(|tabs| tabs.containsObject(new))
    {
        old.addTabbedWindow_ordered(new, NSWindowOrderingMode::Above);
    }
    new.makeKeyAndOrderFront(None);
}

// The main dispatch queue can process results while NSApplication still
// waits for its next event. Deliver a coalesced application event so AppKit
// can finish the turn and drain its pool even without mouse or key input.
const WORKER_EVENT: i16 = 0x4152;
const WORKER_TAG: isize = 0x41524252;
fn post_application_event(subtype: i16, tag: isize, urgent: bool) {
    let event = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.,0.),
        NSEventModifierFlags::empty(),
        0.,
        0,
        None,
        subtype,
        tag,
        0,
    );
    if let Some(event) = event {
        NSApplication::sharedApplication(mt()).postEvent_atStart(&event, urgent);
    }
}
fn wake_main_queue() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static QUEUED: AtomicBool = AtomicBool::new(false);
    if !QUEUED.swap(true, Ordering::AcqRel) {
        dispatch2::DispatchQueue::main().exec_async(|| {
            QUEUED.swap(false, Ordering::AcqRel);
            post_application_event(WORKER_EVENT, WORKER_TAG, false);
        });
    }
}

/// Only consume Arbor's private, windowless wakeup. The periodic timer
/// drains the same inbox if modal dispatch delays or skips local monitors.
fn worker_monitor(delegate: &Delegate) -> Option<Retained<AnyObject>> {
    use std::ptr::NonNull;
    let weak = objc2::rc::Weak::new(delegate);
    let callback = block2::RcBlock::new(move |raw: NonNull<NSEvent>| {
        // SAFETY: the local event monitor receives a valid, borrowed NSEvent
        // on AppKit's main thread. Access data1 only on application events.
        let event = unsafe { raw.as_ref() };
        if event.r#type() == NSEventType::ApplicationDefined
            && event.subtype().0 == WORKER_EVENT
            && event.data1() == WORKER_TAG
            && event.windowNumber() == 0
        {
            if let Some(delegate) = weak.load() {
                delegate.pump(true);
            }
            std::ptr::null_mut()
        } else {
            raw.as_ptr()
        }
    });
    // SAFETY: the copied block returns the original event or null to consume
    // it. Its weak target cannot keep any windows alive on application exit.
    unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(
            NSEventMask::ApplicationDefined,
            &callback,
        )
    }
}
impl Delegate {
    fn pump(&self, ready_only: bool) {
        let mut requested = vec![];
        let mut close = Vec::new();
        if self.ivars().ui.try_borrow_mut().is_ok() {
            requested = self.ivars().waiting.take();
        }
        if let Ok(mut windows) = self.ivars().ui.try_borrow_mut() {
            let mut open = Vec::new();
            for w in windows.iter() {
                if let Some(repo) = &w.checkout {
                    open.push((repo.root.canonical.clone(), w.window.clone()))
                }
            }
            for w in windows.iter_mut() {
                if ready_only && !w.session.has_events() {
                    continue;
                }
                #[cfg(feature = "ui-bench")]
                if ready_only && w.ticks == 900 {
                    measure::delivered();
                }
                w.siblings = open.clone();
                #[cfg(feature = "ui-bench")]
                let start = measure::Task::start();
                w.tick();
                if w.resume_leave() || std::mem::take(&mut w.duplicate) {
                    close.push(w.window.clone());
                }
                w.finish_navigation();
                #[cfg(feature = "ui-bench")]
                if w.ticks == 900 {
                    start.record()
                }
                open.retain(|(_, window)| window != &w.window);
                if let Some(repo) = &w.checkout {
                    open.push((repo.root.canonical.clone(), w.window.clone()))
                }
                w.siblings.clear();
                if let Some(path) = w.open_new.take() {
                    requested.push(path)
                }
            }
        }
        for window in close {
            window.performClose(None);
        }
        for path in requested {
            self.new_window(Some(path))
        }
    }
    fn command_window(&self, tag: isize) -> Option<Retained<NSWindow>> {
        let app = NSApplication::sharedApplication(mt());
        if let Some(key) = app.keyWindow() {
            return Some(key);
        }
        // A newly ordered window may be visible before application activation.
        // Never infer a repository target for a write or while a sheet is up.
        if (!from_empty_app(tag) && tag != PALETTE) || app.modalWindow().is_some() {
            return None;
        }
        let windows = self.ivars().ui.try_borrow().ok()?;
        let [only] = windows.as_slice() else {
            return None;
        };
        (only.window.isVisible() && only.window.attachedSheet().is_none())
            .then(|| only.window.clone())
    }
    fn reopen_windows(&self, visible: bool) -> bool {
        if visible {
            return true;
        }
        let Ok(windows) = self.ivars().ui.try_borrow() else {
            return true;
        };
        let last = windows.last().map(|w| w.window.clone());
        drop(windows);
        if let Some(window) = last {
            if window.isMiniaturized() {
                window.deminiaturize(None)
            }
            window.makeKeyAndOrderFront(None);
        } else {
            self.new_window(None);
        }
        false
    }
    fn cycle_probe(&self, n: usize) {
        let state = self.ivars();
        let mut windows = state.ui.borrow_mut();
        if n == 270 {
            let primary = &mut windows[0];
            if primary.checkout.is_some() {
                primary.library();
                return;
            }
            if primary.session.pending(arbor_app::Slot::Local)
                || primary.session.pending(arbor_app::Slot::Version)
            {
                return;
            }
            assert_eq!(primary.bookmarks.len(), 2);
            assert!(
                primary
                    .bookmarks
                    .iter()
                    .all(|b| b.trusted && b.last_head.is_some())
            );
            primary.capture("library-recents");
            let retained = state
                .probe_windows
                .borrow()
                .iter()
                .filter(|w| w.load().is_some())
                .count();
            eprintln!(
                "20 linked window cycles. {retained} closed windows retained at final sample."
            );
            primary.ticks = 271;
            let window = primary.window.clone();
            drop(windows);
            #[cfg(debug_assertions)]
            self.lifecycle_probe(&window);
            #[cfg(not(debug_assertions))]
            {
                let _ = window;
            }
            state.ui.borrow()[0].stop_probe();
        } else if n.is_multiple_of(2) {
            assert_eq!(windows.len(), 1);
            let path = windows[0]
                .checkout
                .as_ref()
                .unwrap()
                .root
                .canonical
                .parent()
                .unwrap()
                .join("atlas-review");
            windows[0].ticks += 1;
            drop(windows);
            self.open_window(Some(path), n != 230);
            state.ui.borrow_mut()[1].ticks = 600;
        } else {
            use arbor_app::Slot;
            let w = &windows[1];
            if [Slot::Status, Slot::Library, Slot::Local, Slot::Draft]
                .into_iter()
                .any(|slot| w.session.pending(slot))
            {
                return;
            }
            assert!(w.snapshot.as_ref().is_some_and(|s| s.status.clean()));
            assert!(w.persisted);
            let other = w.window.clone();
            if n == 233 {
                let parent = windows[0].window.clone();
                join_tab(&parent, &other);
                assert!(
                    parent
                        .tabbedWindows()
                        .is_some_and(|tabs| tabs.containsObject(&other))
                );
                eprintln!("G1 joined two independent checkouts in native tabs");
            }
            state
                .probe_windows
                .borrow_mut()
                .push(objc2::rc::Weak::new(&other));
            windows[0].ticks += 1;
            drop(windows);
            other.performClose(None);
            assert_eq!(state.ui.borrow().len(), 1);
            if n % 10 == 9 {
                eprintln!("Completed {} linked window cycles", (n - 229) / 2)
            }
        }
    }
    #[cfg(debug_assertions)]
    fn lifecycle_probe(&self, window: &NSWindow) {
        let app = NSApplication::sharedApplication(mt());
        let bar = app.mainMenu().unwrap();
        let group = |tag| {
            bar.itemArray()
                .iter()
                .filter_map(|i| i.submenu())
                .find(|m| m.itemWithTag(tag).is_some())
                .expect("menu belongs to main bar")
        };
        let file = group(NEW_WINDOW);
        let view = group(PALETTE);
        let commit = group(COMMIT);
        let enabled = |m: &NSMenu, tag| {
            m.update();
            m.itemWithTag(tag).unwrap().isEnabled()
        };
        let windows = || self.ivars().ui.borrow().len();
        window.performClose(None);
        assert_eq!(windows(), 0);
        for tag in [OPEN, NEW_TAB, NEW_WINDOW, INIT, CLONE, LIBRARY] {
            assert!(enabled(&file, tag), "File menu disabled command {tag}");
        }
        assert!(!enabled(&commit, COMMIT) && !enabled(&view, PALETTE));
        file.performActionForItemAtIndex(file.indexOfItemWithTag(NEW_WINDOW));
        assert_eq!(windows(), 1);
        let library = self.ivars().ui.borrow()[0].window.clone();
        assert!(enabled(&view, PALETTE) && !enabled(&commit, COMMIT));
        let key = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,NSPoint::new(0.,0.),NSEventModifierFlags::Command,
            0.,library.windowNumber(),None,ns_string!("t"),ns_string!("t"),false,17).unwrap();
        assert!(bar.performKeyEquivalent(&key));
        assert_eq!(windows(), 2);
        let tab = self.ivars().ui.borrow()[1].window.clone();
        assert!(library.tabbedWindows().unwrap().containsObject(&tab));
        tab.performClose(None);
        library.performClose(None);
        assert_eq!(windows(), 0);
        assert!(!self.applicationShouldHandleReopen_hasVisibleWindows(&app, false));
        assert_eq!(windows(), 1);
        assert!(self.applicationShouldHandleReopen_hasVisibleWindows(&app, true));
        assert_eq!(windows(), 1);
        // An alert holds the windows. A folder opened meanwhile must wait.
        let held = self.ivars().ui.borrow_mut();
        self.new_window(Some(PathBuf::from("/")));
        drop(held);
        assert_eq!((windows(), self.ivars().waiting.borrow().len()), (1, 1));
        self.pump(false);
        assert_eq!((windows(), self.ivars().waiting.borrow().len()), (2, 0));
        eprintln!(
            "Verified menu validation, closing all windows, New Window, Command-T, tab membership and the Dock reopen callback."
        );
    }

    fn new_window(&self, initial: Option<PathBuf>) {
        self.open_window(initial, false)
    }
    fn open_window(&self, initial: Option<PathBuf>, restoring: bool) {
        let state = self.ivars();
        let Ok(mut windows) = state.ui.try_borrow_mut() else {
            if let Some(path) = initial {
                let mut queue = state.waiting.borrow_mut();
                if queue.len() < 8 && !queue.contains(&path) {
                    queue.push(path)
                }
            }
            return;
        };
        let id = state.next.get();
        state.next.set(id + 1);
        let mut session = state.service.session(id);
        session.on_ready(wake_main_queue);
        let mut ui = Window::new(session, state.probe);
        ui.window.setDelegate(Some(ProtocolObject::from_ref(self)));
        if let Some(previous) = windows.last() {
            let frame = previous.window.frame();
            ui.window.cascadeTopLeftFromPoint(NSPoint::new(
                frame.origin.x + 25.,
                frame.origin.y + frame.size.height - 25.,
            ));
        }
        ui.window.makeKeyAndOrderFront(None);
        #[cfg(feature = "ui-bench")]
        if state.probe && measure::enabled() {
            ui.ticks = 900;
        }
        #[cfg(feature = "ui-bench")]
        if state.probe && instances::enabled() {
            ui.ticks = 946;
        }
        if state.probe && id == 1 && ui.ticks == 0 {
            ui.capture("library");
        }
        #[cfg(debug_assertions)]
        if state.probe && message::fixture() {
            ui.ticks = 1220;
        }
        #[cfg(debug_assertions)]
        if state.probe && drafts::fixture() {
            ui.ticks = 1200;
        }
        if let Some(path) = initial {
            #[cfg(debug_assertions)]
            if state.probe
                && std::env::args_os()
                    .nth(1)
                    .is_some_and(|s| s == "--open-probe")
            {
                ui.setup_probe = Some(path.clone());
            }
            if restoring {
                ui.restoring = Some(path.clone())
            }
            ui.opened_for = true;
            ui.session.request(Query::Inspect(path));
        }
        windows.push(ui)
    }
}

fn menus(app: &NSApplication) {
    let bar = NSMenu::new(mt());
    for (name, items) in [
        (
            "Arbor",
            vec![
                ("About Arbor", "", sel!(orderFrontStandardAboutPanel:), 0),
                ("Settings…", ",", sel!(invoke:), PREFERENCES),
                ("Git Settings…", "", sel!(invoke:), SETTINGS),
                ("Hide Arbor", "h", sel!(hide:), 0),
                ("Quit Arbor", "q", sel!(terminate:), 0),
            ],
        ),
        (
            "File",
            vec![
                ("New Window", "", sel!(invoke:), NEW_WINDOW),
                ("New Tab", "t", sel!(invoke:), NEW_TAB),
                ("Open Repository…", "o", sel!(invoke:), OPEN),
                ("Create Repository…", "n", sel!(invoke:), INIT),
                ("Clone Repository…", "N", sel!(invoke:), CLONE),
                ("Review Setup…", "", sel!(invoke:), REVIEW_SETUP),
                ("Stop Operation…", ".", sel!(invoke:), CANCEL),
                ("Repositories", "O", sel!(invoke:), LIBRARY),
                ("Close", "w", sel!(performClose:), 0),
            ],
        ),
        (
            "Edit",
            vec![
                ("Undo", "z", sel!(undo:), 0),
                ("Redo", "Z", sel!(redo:), 0),
                ("Cut", "x", sel!(cut:), 0),
                ("Copy Code Lines", "C", sel!(invoke:), COPY_LINES),
                ("Copy", "c", sel!(copy:), 0),
                ("Paste", "v", sel!(paste:), 0),
                ("Select All", "a", sel!(selectAll:), 0),
            ],
        ),
        (
            "View",
            vec![
                ("Show or Hide Sidebar", "", sel!(invoke:), SIDEBAR),
                ("Increase Primary Pane", "]", sel!(invoke:), WIDER),
                ("Decrease Primary Pane", "[", sel!(invoke:), NARROWER),
                ("Reset Divider", "", sel!(invoke:), RESET_DIVIDER),
                ("Widen Sidebar", "=", sel!(invoke:), SIDEBAR_WIDER),
                ("Narrow Sidebar", "-", sel!(invoke:), SIDEBAR_NARROWER),
                ("Reset Sidebar Width", "", sel!(invoke:), SIDEBAR_RESET),
                ("Toggle Split Comparison", "", sel!(invoke:), TOGGLE_SPLIT),
                ("Describe Diff Line", "i", sel!(invoke:), DESCRIBE_LINE),
                ("Find in Diff…", "F", sel!(invoke:), DIFF_FIND),
                ("Next Hunk", "j", sel!(invoke:), NEXT_HUNK),
                ("Previous Hunk", "J", sel!(invoke:), PREVIOUS_HUNK),
                (
                    "Collapse or Expand Hunk",
                    "l",
                    sel!(invoke:),
                    hunks::FOLD_HUNK,
                ),
                ("Toggle Line Wrapping", "", sel!(invoke:), WRAP),
                ("Show or Hide Whitespace", "", sel!(invoke:), WHITESPACE),
                ("Toggle 30 Lines of Context", "", sel!(invoke:), EXPAND),
                ("Toggle Ignore Whitespace", "", sel!(invoke:), IGNORE_SPACE),
                ("Reset Diff Display", "", sel!(invoke:), RESET_DIFF),
                ("Command Palette…", "k", sel!(invoke:), PALETTE),
                ("Command Palette…", "P", sel!(invoke:), PALETTE),
                ("Focus Next Pane", "\u{f709}", sel!(invoke:), NEXT_PANE),
                (
                    "Focus Previous Pane",
                    "\u{f709}",
                    sel!(invoke:),
                    PREVIOUS_PANE,
                ),
                (
                    "Next Hunk or Conflict",
                    "\u{f701}",
                    sel!(invoke:),
                    NEXT_SECTION,
                ),
                (
                    "Previous Hunk or Conflict",
                    "\u{f700}",
                    sel!(invoke:),
                    PREVIOUS_SECTION,
                ),
                ("Back", "[", sel!(invoke:), BACK),
                ("Forward", "]", sel!(invoke:), FORWARD),
                ("Find…", "f", sel!(invoke:), FIND),
                ("Show Other Side", "", sel!(invoke:), OTHER_SIDE),
                ("Show in Finder", "", sel!(invoke:), SHOW_FOLDER),
                ("Open Working File in Editor…", "", sel!(invoke:), EDIT_FILE),
                ("Open Conflict in Merge App…", "", sel!(invoke:), MERGE_FILE),
                ("Changes", "1", sel!(invoke:), CHANGES),
                ("History", "2", sel!(invoke:), HISTORY),
                ("History Scope…", "", sel!(invoke:), SCOPE_HISTORY),
                (
                    "Show or Hide Remote Labels",
                    "",
                    sel!(invoke:),
                    HIDE_REMOTE_LABELS,
                ),
                ("Copy Commit ID", "", sel!(invoke:), COPY_COMMIT),
                ("Worktrees…", "3", sel!(invoke:), TREES),
                ("Stashes…", "5", sel!(invoke:), STASHES),
                ("Save Stash…", "S", sel!(invoke:), SAVE_STASH),
                ("Recovery…", "", sel!(invoke:), RECOVERY),
                ("Activity…", "4", sel!(invoke:), ACTIVITY),
                ("Review Staged", "R", sel!(invoke:), REVIEW),
                (
                    "Show Last Commit in History",
                    "",
                    sel!(invoke:),
                    SHOW_COMMITTED,
                ),
                (
                    "Edit Commit Description",
                    "",
                    sel!(invoke:),
                    composer::SHOW_BODY,
                ),
            ],
        ),
        (
            "Repository",
            vec![
                ("Refresh", "r", sel!(invoke:), REFRESH),
                ("Submodules…", "", sel!(invoke:), MODULES),
                ("Tags…", "", sel!(invoke:), TAGS),
                ("Remotes…", "", sel!(invoke:), REMOTES),
            ],
        ),
        (
            "Branch",
            vec![
                ("Branches…", "", sel!(invoke:), BRANCHES),
                ("Create Branch…", "b", sel!(invoke:), BRANCH),
                ("Switch Branch…", "B", sel!(invoke:), SWITCH),
                ("Check Out Remote Branch…", "", sel!(invoke:), TRACK),
                ("Set Upstream…", "", sel!(invoke:), UPSTREAM),
            ],
        ),
        (
            "Commit",
            vec![
                ("Stage Visible Files…", "", sel!(invoke:), STAGE_VISIBLE),
                ("Unstage Visible Files…", "", sel!(invoke:), UNSTAGE_VISIBLE),
                ("Stage or Unstage File…", "s", sel!(invoke:), FILE),
                ("Stage or Unstage Hunk…", "H", sel!(invoke:), HUNK),
                ("Stage or Unstage Lines…", "L", sel!(invoke:), LINES),
                ("Commit", "\r", sel!(invoke:), COMMIT),
                ("Amend Last Commit…", "", sel!(invoke:), AMEND),
                ("Discard File Edits…", "", sel!(invoke:), DISCARD),
                ("Undo Last Commit…", "", sel!(invoke:), UNDO_COMMIT),
            ],
        ),
        (
            "Git",
            vec![
                ("Fetch…", "", sel!(invoke:), FETCH),
                ("Pull Fast-Forward Only…", "", sel!(invoke:), PULL),
                ("Publish Branch…", "", sel!(invoke:), PUBLISH),
                ("Advanced · Replace Remote Tip…", "", sel!(invoke:), REPLACE),
                ("Push…", "", sel!(invoke:), PUSH),
                ("Verify Remote Ref…", "", sel!(invoke:), VERIFY_REMOTE),
                ("Rebase…", "", sel!(invoke:), REBASE),
                ("Move Rebase Step Up", "\u{f700}", sel!(invoke:), MOVE_UP),
                (
                    "Move Rebase Step Down",
                    "\u{f701}",
                    sel!(invoke:),
                    MOVE_DOWN,
                ),
                ("Edit Rebase Step…", "e", sel!(invoke:), EDIT_STEP),
                ("Merge…", "", sel!(invoke:), MERGE),
                ("Cherry-pick Selected…", "", sel!(invoke:), PICK),
                ("Revert Selected…", "", sel!(invoke:), REVERT),
                ("Resolve Selected…", "", sel!(invoke:), RESOLVE),
                ("Conflict Editor", "", sel!(invoke:), RESOLUTION_MENU),
                (
                    "Inspect Active Operation…",
                    "",
                    sel!(invoke:),
                    OPERATION_INFO,
                ),
                ("Continue…", "", sel!(invoke:), CONTINUE),
                ("Skip…", "", sel!(invoke:), SKIP),
                ("Abort…", "", sel!(invoke:), ABORT),
            ],
        ),
        (
            "History",
            vec![
                ("Commit Details…", "i", sel!(invoke:), DETAILS),
                ("Next Merge Parent", "I", sel!(invoke:), PARENT),
                ("File History…", "", sel!(invoke:), FILE_HISTORY),
                ("Blame…", "", sel!(invoke:), BLAME),
                ("Set Comparison Start", "", sel!(invoke:), ENDPOINT),
                ("Compare to Selected…", "", sel!(invoke:), COMPARE),
                ("Reveal in Graph", "", sel!(invoke:), REVEAL),
            ],
        ),
        (
            "Window",
            vec![
                ("Minimize", "m", sel!(performMiniaturize:), 0),
                ("Zoom", "", sel!(performZoom:), 0),
            ],
        ),
        (
            "Help",
            vec![
                ("Arbor Help", "?", sel!(invoke:), HELP),
                ("Keyboard Shortcuts", "", sel!(invoke:), SHORTCUTS),
                ("Copy Diagnostics…", "", sel!(invoke:), DIAGNOSTICS),
            ],
        ),
    ] {
        let parent = NSMenuItem::new(mt());
        bar.addItem(&parent);
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mt()), &ns(name));
        parent.setSubmenu(Some(&menu));
        match name {
            "Help" => app.setHelpMenu(Some(&menu)),
            "Window" => app.setWindowsMenu(Some(&menu)),
            _ => {}
        }
        for (name, key, selector, tag) in items {
            // SAFETY: AppKit actions with a single sender, dispatched through the responder chain.
            let item = unsafe {
                menu.addItemWithTitle_action_keyEquivalent(
                    &ns(name),
                    (tag != RESOLUTION_MENU).then_some(selector),
                    &ns(key),
                )
            };
            item.setTag(tag);
            match tag {
                RESOLUTION_MENU => {
                    install_menu(&item);
                }
                PALETTE if key == "P" => {
                    item.setHidden(true);
                    item.setAllowsKeyEquivalentWhenHidden(true)
                }
                NEXT_PANE => item.setKeyEquivalentModifierMask(NSEventModifierFlags::empty()),
                PREVIOUS_PANE => item.setKeyEquivalentModifierMask(NSEventModifierFlags::Shift),
                NEXT_SECTION | PREVIOUS_SECTION => {
                    item.setKeyEquivalentModifierMask(NSEventModifierFlags::Option)
                }
                _ => {}
            }
            if matches!(
                tag,
                DESCRIBE_LINE
                    | MOVE_UP
                    | MOVE_DOWN
                    | EDIT_STEP
                    | NARROWER
                    | WIDER
                    | SIDEBAR_NARROWER
                    | SIDEBAR_WIDER
            ) {
                item.setKeyEquivalentModifierMask(
                    NSEventModifierFlags::Command | NSEventModifierFlags::Option,
                )
            }
        }
    }
    app.setMainMenu(Some(&bar));
}

pub fn startup_error(problem: &str) {
    let app = NSApplication::sharedApplication(mt());
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    ask(
        "Arbor could not open its local data",
        &format!(
            "{problem}\n\nQuit other copies and check ~/Library/Application Support/Arbor. Preserve this folder before recovery or upgrade."
        ),
        &["Quit"],
    );
}

pub fn run(
    git: impl arbor_app::GitRead + arbor_app::operations::GitWrite,
    store: impl Store,
    initial: Option<PathBuf>,
    probe: bool,
) {
    let app = NSApplication::sharedApplication(mt());
    let this = Delegate::alloc(mt()).set_ivars(DelegateState {
        service: Service::new(git, store).expect("Start runtime"),
        ui: RefCell::new(Vec::new()),
        next: Cell::new(1),
        probe,
        initial: RefCell::new(initial.into_iter().collect()),
        waiting: RefCell::new(Vec::new()),
        probe_windows: RefCell::new(vec![]),
    });
    // SAFETY: NSObject's designated initializer. Keep the delegate alive across app.run().
    let delegate: Retained<Delegate> = unsafe { msg_send![super(this), init] };
    let monitor = worker_monitor(&delegate);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    if !probe {
        apply_appearance()
    }
    menus(&app);
    app.run();
    if let Some(token) = monitor {
        // SAFETY: the matching local monitor token is removed exactly once.
        unsafe { NSEvent::removeMonitor(&token) }
    }
}

struct Window {
    preferences: Option<Preferences>,
    navigation: Option<refresh::Navigation>,
    loading: Option<refresh::Loading>,
    opening_at: Option<std::time::Instant>,
    opening_file: Option<Arc<std::sync::atomic::AtomicU8>>,
    persisted: bool,
    speech: accessibility::Speech,
    stale_banner: Option<Retained<NSView>>,
    /// Controls disabled below the banner, with their button color.
    frozen: Vec<(Retained<NSControl>, Option<Retained<NSColor>>)>,
    frozen_status: Option<Retained<NSString>>,
    restoring: Option<PathBuf>,
    opening_bookmark: Option<PathBuf>,
    relocating: Option<PathBuf>,
    setup: Option<(std::time::Instant, &'static str, PathBuf)>,
    #[cfg(debug_assertions)]
    setup_probe: Option<PathBuf>,
    drop_zone: Option<Retained<library::DropZone>>,
    library_buttons: Vec<Retained<NSButton>>,
    setup_reminder: Option<Retained<NSButton>>,
    setup_stop: Option<Retained<NSButton>>,
    setup_progress: Option<(Retained<NSTextField>, Retained<NSProgressIndicator>)>,
    palette: Option<Palette>,
    resolver: Option<Resolver>,
    panel: Option<Panel>,
    siblings: Vec<(PathBuf, Retained<NSWindow>)>,
    open_new: Option<PathBuf>,
    /// Opened for a checkout that another window already shows.
    opened_for: bool,
    duplicate: bool,
    work: Workspace,
    window: Retained<NSWindow>,
    session: Session,
    checkout: Option<Arc<Checkout>>,
    snapshot: Option<Arc<Snapshot>>,
    status: Retained<NSTextField>,
    bookmarks: Vec<Bookmark>,
    files: Option<List>,
    detail: Option<Retained<NSTextView>>,
    selected: isize,
    probe: bool,
    ticks: usize,
    probe_start: std::time::Instant,
}
impl Window {
    fn new(session: Session, probe: bool) -> Self {
        // SAFETY: Rust owns the window. Closing must not release the same reference twice.
        let window = unsafe {
            let w = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mt()),
                rect(0., 0., 1360., 800.),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable
                    | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                false,
            );
            w.setReleasedWhenClosed(false);
            w
        };
        window.setContentMinSize(NSSize::new(900., 600.));
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.center();
        if !probe {
            window.setFrameAutosaveName(ns_string!("Arbor.Repository"));
        }
        let mut ui = Self {
            preferences: None,
            navigation: None,
            setup: None,
            #[cfg(debug_assertions)]
            setup_probe: None,
            loading: None,
            opening_at: None,
            opening_file: None,
            persisted: false,
            speech: Default::default(),
            stale_banner: None,
            frozen: Vec::new(),
            frozen_status: None,
            restoring: None,
            opening_bookmark: None,
            relocating: None,
            drop_zone: None,
            library_buttons: vec![],
            setup_reminder: None,
            setup_stop: None,
            setup_progress: None,
            palette: None,
            resolver: None,
            panel: None,
            siblings: vec![],
            open_new: None,
            opened_for: false,
            duplicate: false,
            work: Workspace::default(),
            window,
            session,
            checkout: None,
            snapshot: None,
            status: NSTextField::new(mt()),
            bookmarks: Vec::new(),
            files: None,
            detail: None,
            selected: -1,
            probe,
            ticks: 0,
            probe_start: std::time::Instant::now(),
        };
        ui.library();
        ui
    }
    fn can_close(&mut self, defer: bool) -> bool {
        self.finished(defer) && self.gives_up_edits()
    }
    fn gives_up_edits(&mut self) -> bool {
        self.leaves_plan() && self.resolver.as_mut().is_none_or(Resolver::can_leave)
    }
    /// Nothing is running and nothing waits to be saved.
    fn finished(&mut self, defer: bool) -> bool {
        if self.work.message.is_some() {
            self.status
                .setStringValue(ns_string!("Close the message editor before leaving."));
            return false;
        }
        use arbor_app::Slot;
        self.save_message();
        if [
            Slot::Setup,
            Slot::Write,
            Slot::Export,
            Slot::Preferences,
            Slot::Privacy,
        ]
        .into_iter()
        .any(|slot| self.session.pending(slot))
        {
            self.status.setStringValue(ns_string!(
                "Wait for the current operation to finish before closing."
            ));
            return false;
        }
        !self.wait_for_draft(defer.then_some(drafts::Leave::Close))
    }
    fn retire_checkout_editors(&mut self) {
        self.work.compose.retire_fields();
        self.release_diff();
    }
    fn release_diff(&self) {
        if let Some(inspector) = self.work.inspector.as_ref() {
            inspector.body.setString(ns_string!(""));
        }
        for text in self.detail.iter().chain(self.work.other.iter()) {
            if !text.isEditable() {
                text.setIncrementalSearchingEnabled(false);
                text.setUsesFindBar(false);
                text.setString(ns_string!(""));
            }
        }
    }
    fn canvas(&self) -> Retained<NSView> {
        self.window.makeFirstResponder(None);
        self.release_diff();
        let v = view(self.window.frame());
        self.window.setContentView(Some(&v));
        v
    }
    fn library(&mut self) {
        self.speech = Default::default();
        self.navigation = None;
        self.retire_checkout_editors();
        self.loading = None;
        self.opening_at = None;
        self.stale_banner = None;
        self.panel = None;
        self.dismiss();
        self.session.reset();
        self.work = Workspace::default();
        self.checkout = None;
        self.persisted = false;
        self.restoring = None;
        self.relocating = None;
        self.opening_bookmark = None;
        self.bookmarks.clear();
        self.session.request(Query::Local(Local::Bookmarks));
        self.session.request(Query::Probe);
        self.snapshot = None;
        self.files = None;
        self.detail = None;
        self.window.setTitle(ns_string!("Arbor"));
        let v = self.canvas();
        let size = v.bounds().size;
        let h = size.height;
        fill(&v, &NSColor::textBackgroundColor());
        let rail = view(rect(0., 0., 334., h));
        place(&v, &rail, rail.frame(), TALL);
        fill(&rail, &NSColor::windowBackgroundColor());
        library::logo(&rail, h);
        label(
            &rail,
            "Arbor",
            rect(46., h - 224., 245., 55.),
            TOP,
            44.,
            true,
        );
        label(
            &rail,
            "Git for your Mac",
            rect(48., h - 258., 245., 30.),
            TOP,
            19.,
            false,
        )
        .setTextColor(Some(&NSColor::secondaryLabelColor()));
        let open = button(
            &rail,
            " Open Repository…",
            rect(39., h - 354., 255., 46.),
            TOP,
            OPEN,
        );
        open.setControlSize(NSControlSize::Large);
        open.setBezelColor(Some(&accent()));
        symbol(&open, "folder");
        for (tag, y, title) in [
            (INIT, 400., "Create Repository…"),
            (CLONE, 444., "Clone Repository…"),
        ] {
            button(&rail, title, rect(39., h - y, 255., 40.), TOP, tag);
        }
        let notice = button(
            &v,
            "Review Setup…",
            rect(size.width - 247., h - 116., 205., 34.),
            TOP | RIGHT,
            REVIEW_SETUP,
        );
        notice.setHidden(true);
        notice.setToolTip(Some(ns_string!(
            "Inspect an interrupted Create or Clone without running Git."
        )));
        symbol(&notice, "exclamationmark.triangle");
        self.setup_reminder = Some(notice);
        let stop = button(
            &rail,
            "Stop Operation",
            rect(39., 66., 255., 34.),
            FIXED,
            CANCEL,
        );
        stop.setHidden(true);
        stop.setToolTip(Some(ns_string!(
            "Stop the current operation (⌘.). Keep any files already written."
        )));
        self.setup_stop = Some(stop);
        self.status = label(
            &rail,
            "Looking for Git…",
            rect(30., 30., 280., 25.),
            FIXED,
            13.,
            false,
        );
        label(
            &v,
            "Repositories",
            rect(386., h - 117., 345., 40.),
            TOP,
            26.,
            true,
        );
        let introduction = label(
            &v,
            "Choose a local Git repository to begin.",
            rect(387., h - 179., size.width - 430., 30.),
            TOP | WIDE,
            16.,
            false,
        );
        introduction.setTextColor(Some(&NSColor::secondaryLabelColor()));
        let progress = NSProgressIndicator::new(mt());
        progress.setIndeterminate(false);
        progress.setMaxValue(100.);
        progress.setHidden(true);
        progress.setAccessibilityLabel(Some(ns_string!("Current Git transfer phase")));
        place(
            &v,
            &progress,
            rect(387., h - 188., size.width - 430., 10.),
            TOP | WIDE,
        );
        self.setup_progress = Some((introduction, progress));
        let list = List::new(
            &v,
            rect(374., 95., size.width - 410., h - 285.),
            WIDE | TALL,
            "Recent repositories",
        );
        list.table.setRowHeight(52.);
        // SAFETY: invoke: handles NSControl including NSTableView.
        unsafe { list.table.setDoubleAction(Some(sel!(invoke:))) };
        list.table.setTag(RECENT);
        self.files = Some(list);
        self.drop_zone = Some(library::DropZone::new(&v));
        self.library_buttons.clear();
        for (i, (tag, title)) in [
            (RECENT, "Open"),
            (PIN, "Toggle Pin"),
            (REVOKE, "Revoke Trust"),
            (FORGET, "Forget…"),
        ]
        .into_iter()
        .enumerate()
        {
            let b = button(
                &v,
                title,
                rect(378. + i as f64 * 113., 42., 110., 34.),
                FIXED,
                tag,
            );
            b.setHidden(true);
            self.library_buttons.push(b);
        }
    }
    fn command(&mut self, tag: isize) {
        self.work.leave = None;
        self.work.held = None;
        self.work.repeated = 0;
        if self.work.message.is_some() {
            return;
        }
        if self.preferences.is_some() || self.session.pending(arbor_app::Slot::Privacy) {
            return;
        }
        if self.palette.is_some() && !matches!(tag, NEXT_PANE | PREVIOUS_PANE) {
            self.palette_action(tag);
            return;
        }
        if tag == DIAGNOSTICS && !self.composing() {
            self.copy_diagnostics();
            return;
        }
        if matches!(tag, HELP | SHORTCUTS) {
            self.show_help(tag);
            return;
        }
        if (tag != CANCEL && self.composing_message())
            || (self.composing()
                && matches!(tag, COMMIT | REVIEW | BACK | FORWARD | PALETTE | DISMISS))
        {
            return;
        }
        if self.loading.is_some() {
            if matches!(tag, CANCEL | LIBRARY | DISMISS) {
                self.request_library();
            }
            return;
        }
        if matches!(tag, STAGE_VISIBLE | UNSTAGE_VISIBLE)
            && self.session.tracked_preview().is_some()
        {
            return;
        }
        if self.stale_banner.is_some() {
            match tag {
                REFRESH => {
                    self.begin_navigation();
                    self.rescan()
                }
                LIBRARY => {
                    self.request_library();
                }
                _ => {}
            }
            return;
        }
        if self.session.pending(arbor_app::Slot::Library)
            && matches!(
                tag,
                RECENT | OPEN | INIT | CLONE | REVOKE | FORGET | AMEND | MERGE
            )
        {
            return;
        }
        if (NEXT_PANE..=NEXT_SECTION).contains(&tag) {
            self.focus_command(tag);
            return;
        }
        if self.panel.is_some() && tag != CANCEL {
            self.panel_command(tag);
            return;
        }
        if matches!(tag, EDIT_FILE | MERGE_FILE) {
            self.request_handoff(tag);
            return;
        }
        if tag == OPERATION_INFO {
            if self.resolver.as_ref().is_some_and(|r| !r.permits(tag)) {
                return;
            }
            self.operation_info();
            return;
        }
        if self.resolver.is_some() && tag != CANCEL {
            self.resolver_command(tag);
            return;
        }
        if (PALETTE..=OTHER_SIDE).contains(&tag) {
            self.navigate(tag);
            return;
        }
        self.dismiss();
        if tag == CANCEL {
            if self.session.pending(arbor_app::Slot::Write) {
                if ask(
                    "Stop this Git operation?",
                    "Git or a helper may have already changed files, refs or the remote. Wait for verification and inspect Activity before trying again.",
                    &["Keep Running", "Stop Operation"],
                ) == 1
                {
                    self.status
                        .setStringValue(ns_string!("Stopping Git and checking the repository…"));
                    self.session.cancel(arbor_app::Slot::Write);
                }
            } else {
                self.session.cancel(arbor_app::Slot::Setup);
            }
            return;
        }
        if self.session.pending(arbor_app::Slot::Write)
            || self.session.pending(arbor_app::Slot::Setup)
        {
            return;
        }
        self.save_message();
        match tag {
            REVIEW_SETUP if self.allowed(tag) => {
                self.session.request(Query::SetupNotices(None, true))
            }
            INIT | CLONE => self.choose_setup(tag == CLONE),
            OPEN => {
                let panel = NSOpenPanel::openPanel(mt());
                panel.setCanChooseDirectories(true);
                panel.setCanChooseFiles(false);
                panel.setAllowsMultipleSelection(false);
                panel.setPrompt(Some(ns_string!("Open Repository")));
                if panel.runModal() == 1
                    && let Some(path) = panel.URL().and_then(|url| url.path())
                {
                    self.session
                        .request(Query::Inspect(PathBuf::from(path.to_string())));
                }
            }
            RECENT | PIN | REVOKE | FORGET if self.checkout.is_none() => {
                let Some(list) = &self.files else { return };
                let Some(bookmark) = self.bookmarks.get(list.table.selectedRow() as usize) else {
                    return;
                };
                let path = bookmark.path.clone();
                let action = match tag {
                    RECENT => {
                        self.opening_bookmark = Some(path.clone());
                        Query::Inspect(path)
                    }
                    PIN => Query::Local(Local::TogglePin(path)),
                    REVOKE if bookmark.trusted => {
                        Query::Local(Local::Privacy(PrivacyEdit::Revoke(bookmark.clone())))
                    }
                    REVOKE => return,
                    _ if ask(
                        "Forget this repository?",
                        "Only the bookmark and stored trust will be removed. Files remain in place.",
                        &["Cancel", "Forget"],
                    ) == 1 =>
                    {
                        Query::Local(Local::Privacy(PrivacyEdit::Forget(bookmark.clone())))
                    }
                    _ => return,
                };
                self.session.request(action);
            }
            PREFERENCES => self.open_preferences(false),
            REFRESH => self.rescan(),
            LIBRARY => {
                self.request_library();
            }
            SIDEBAR..=TAG_REFS | WIDER..=RESET_DIVIDER | SIDEBAR_WIDER..=SIDEBAR_RESET => {
                self.chrome_command(tag)
            }
            TOGGLE_SPLIT | WHITESPACE | EXPAND | IGNORE_SPACE | RESET_DIFF => {
                if let Some(s) = self.snapshot.clone()
                    && !self.work.history
                    && !self.work.review
                {
                    self.capture_anchor();
                    match tag {
                        TOGGLE_SPLIT => self.work.split = !self.work.split,
                        WHITESPACE => self.work.whitespace = !self.work.whitespace,
                        EXPAND => self.work.options.expanded = !self.work.options.expanded,
                        IGNORE_SPACE => {
                            self.work.options.ignore_space = !self.work.options.ignore_space
                        }
                        _ => {
                            self.work.split = false;
                            self.work.options = Default::default();
                            self.work.whitespace = false;
                            self.work.horizontal = false;
                        }
                    }
                    self.show_changes(s)
                }
            }
            NEXT_HUNK | PREVIOUS_HUNK => self.jump_hunk(tag == NEXT_HUNK),
            hunks::FOLD_HUNK => {
                if let Some(index) = self.focused_hunk() {
                    self.fold_hunk(index);
                }
            }
            DIFF_FIND => {
                if let Some(text) = &self.detail {
                    let target = self
                        .work
                        .other
                        .as_ref()
                        .filter(|v| {
                            self.window.firstResponder().is_some_and(|r| {
                                std::ptr::eq(&*r as &AnyObject, &***v as &AnyObject)
                            })
                        })
                        .unwrap_or(text);
                    self.window.makeFirstResponder(Some(target));
                    let item = NSMenuItem::new(mt());
                    item.setTag(NSTextFinderAction::ShowFindInterface.0);
                    // SAFETY: NSMenuItem responds to tag and identifies the standard Find command.
                    unsafe { target.performFindPanelAction(Some(&item)) }
                }
            }
            WRAP => {
                if let Some(s) = self.snapshot.clone()
                    && self.work.other.is_none()
                {
                    self.capture_anchor();
                    self.work.horizontal = !self.work.horizontal;
                    self.show_changes(s)
                }
            }
            composer::SHOW_BODY => {
                self.work.compose.expanded = true;
                self.work.compose.layout_message();
                if let Some(body) = &self.work.compose.body {
                    self.window.makeFirstResponder(Some(body));
                }
            }
            gutter::CLEAR_MARKS => {
                if let Some(detail) = &self.detail {
                    gutter::clear(detail, false);
                }
                self.selection_changed();
            }
            DESCRIBE_LINE => self.read_diff_line(),
            COPY_LINES => self.copy_code(),
            SETTINGS..=DISCARD => self.settings_command(tag),
            SHOW_COMMITTED if self.allowed(SHOW_COMMITTED) => {
                if let Some(id) = self.work.committed.clone() {
                    self.reveal(id);
                }
            }
            FILE_HISTORY..=REVEAL => self.history_action(tag),
            BRANCHES..=REMOTES => self.ref_command(tag),
            COPY_COMMIT => self.copy_commit(),
            SCOPE_HISTORY => self.choose_scope(),
            HIDE_REMOTE_LABELS => {
                self.work.hide_remote_labels = !self.work.hide_remote_labels;
                self.filter_history()
            }
            REBASE => self.rebase_target(),
            RECOVERY => {
                if let Some(repo) = &self.checkout {
                    self.session.request(Query::Archives(repo.clone(), None))
                }
            }
            STAGE_VISIBLE if self.work.review => {}
            STAGE_VISIBLE | UNSTAGE_VISIBLE => {
                if self
                    .work
                    .filter
                    .as_ref()
                    .is_some_and(|f| f.stringValue().to_string() != self.work.query)
                {
                    self.selection_changed();
                    self.status.setStringValue(ns_string!(
                        "The filter changed. Review the visible files before staging."
                    ));
                    return;
                }
                if let Some(s) = &self.snapshot
                    && !self.work.history
                {
                    if let Some(issue) = self.visible_issue(s, tag) {
                        self.work.file_issue = Some(issue);
                        self.status.setStringValue(&ns(issue));
                        return;
                    }
                    let side = if tag == STAGE_VISIBLE {
                        arbor_domain::Side::Unstaged
                    } else {
                        arbor_domain::Side::Staged
                    };
                    let changes = self
                        .work
                        .rows
                        .iter()
                        .flatten()
                        .filter(|c| c.side == side)
                        .cloned()
                        .collect::<Vec<_>>();
                    self.request_batch(s.clone(), changes);
                }
            }
            MODULES => self.modules(),
            VERIFY_REMOTE | REPLACE | FETCH..=SKIP => self.sync_command(tag),
            RESOLVE => self.resolve_selected(),
            TREES..=SAVE_STASH => self.inventory(tag),
            TRACK | UPSTREAM | FILE..=UNDO_COMMIT => self.action(tag),
            _ => self.workspace_command(tag),
        }
    }
    fn refresh(&mut self) {
        if let Some(repo) = &self.checkout {
            self.status.setStringValue(ns_string!("Refreshing…"));
            self.session.request(Query::Status(repo.clone()));
        }
    }
    /// Only for the Refresh command itself.
    fn rescan(&mut self) {
        if let Some(repo) = &self.checkout {
            self.status.setStringValue(ns_string!("Refreshing…"));
            self.session.request(Query::Rescan(repo.clone(), true));
        }
    }
    fn handle(&mut self, answer: Answer) {
        if let Answer::ReviewDraft(record) = answer {
            self.got_message(record);
            return;
        }
        if self.work.message.is_some() && matches!(answer, Answer::Opening(..)) {
            return;
        }
        if matches!(answer, Answer::Opening(..)) && self.checkout.is_some() {
            self.save_message();
            if self.work.drafts.unsaved()
                || self.composing()
                || self.session.pending(arbor_app::Slot::Write)
            {
                self.wait_for_draft(Some(drafts::Leave::Opening(Box::new(answer))));
                return;
            }
        }
        if let Answer::OpenFile(repo, change, app, file) = answer {
            self.open_working_file(repo, change, app, file);
            return;
        }
        if let Answer::Status(snapshot) = &answer {
            self.announce_index(snapshot);
        }
        if matches!(answer, Answer::Status(..))
            && let Some(banner) = self.stale_banner.take()
        {
            if self.panel.is_some() && self.snapshot.is_some() {
                // A short lock or a busy moment must not cost an edited plan.
                // The comparison below still marks it stale if Git changed.
                banner.removeFromSuperview();
                self.thaw();
            } else {
                self.panel = None;
                self.snapshot = None;
            }
        }
        if let Some(p) = &mut self.panel {
            match answer {
                Answer::Status(now) => {
                    if let Some(siblings) = p.refreshing_activity {
                        self.snapshot = Some(now.clone());
                        self.session.request(Query::Activity(now, siblings));
                        return;
                    }
                    if self.snapshot.as_ref() != Some(&now) {
                        p.stale = true;
                        p.note = None;
                        p.selected = -2;
                        if let Some(s) = &self.snapshot {
                            // The rows still name what they did. Load the
                            // selected one again after its details are reset.
                            p.update(s);
                            p.load_inventory(&mut self.session, s);
                        }
                    } else if let Some(note) = p.note.take() {
                        p.footer.setStringValue(&note);
                    }
                }
                Answer::PublicationTarget(check) => self.confirm_remote_check(*check),
                Answer::CheckedPublication(check, observation) => {
                    self.remote_observation(*check, observation)
                }
                Answer::Preview(patch) if matches!(p.mode, Mode::Journal(..)) => {
                    self.publication_comparison(&patch)
                }
                Answer::Activity(log) if matches!(p.mode, Mode::Journal(..)) => self.activity(log),
                Answer::CommitInfo(info) if matches!(p.mode, Mode::Trace(..)) => {
                    p.trace_info(&info);
                    if let Some(position) = self.work.trace_restore.take()
                        && p.selected == position.row as isize
                    {
                        p.detail
                            .scrollPoint(NSPoint::new(0., position.detail_y as f64))
                    }
                }
                Answer::FileMatches(query, matched) => p.filtered_paths(query, matched),
                Answer::Trace(page) if matches!(p.mode, Mode::Trace(..) | Mode::Paths(..)) => {
                    self.trace_rows(page)
                }
                Answer::CommitInfo(info) => p.result_info(&info),
                Answer::Patch(patch) if matches!(p.mode, Mode::Results(..)) => {
                    if let Some((target, parent)) = p.result_pair()
                        && patch.comparison
                            == (arbor_domain::patch::Comparison::Commit {
                                target,
                                parent: Some(parent),
                            })
                    {
                        diff::Document::default().paint(&p.detail, &patch);
                    }
                }
                Answer::ModuleInfo(parent, path, state) => p.module_info(&parent, &path, state),
                Answer::TreeInfo(tree, info, issue) => {
                    let open = self
                        .siblings
                        .iter()
                        .any(|(path, w)| *path == tree.path && *w != self.window);
                    p.tree_info(&tree, info.as_deref(), open, issue)
                }
                Answer::Patch(patch) => {
                    if let Some(s) = &self.snapshot {
                        p.stash_patch(&patch, s)
                    }
                }
                Answer::ReviewedStashApply(s, review, other) => {
                    self.confirm_stash_apply(s, review, other)
                }
                Answer::Stashes(data) if matches!(p.mode, Mode::Stashes(..)) => self.stashes(data),
                Answer::Trees(data) if matches!(p.mode, Mode::Worktrees(..)) => self.trees(data),
                Answer::Exported => self
                    .status
                    .setStringValue(ns_string!("Saved recovery copy.")),
                Answer::Draft(saved) => self.load_message(saved),
                _ => {}
            }
            return;
        }
        if self.resolver.is_some() {
            match answer {
                Answer::Status(now) => {
                    if let Some(r) = &mut self.resolver {
                        if r.still_applies(&now) {
                            self.session.request(Query::Conflict(now, r.change()));
                        } else {
                            r.outdated();
                        }
                    }
                }
                Answer::WholeConflict(..) => {
                    if let Some(r) = &mut self.resolver {
                        r.outdated();
                    }
                }
                Answer::Conflict(s, data) => self.resolve_dialog(s, data),
                Answer::Written(receipt) if receipt.verified => {
                    self.resolver = None;
                    self.session.invalidate(arbor_app::Slot::Inventory);
                    if let Some(s) = self.snapshot.clone() {
                        self.show_changes(s);
                    }
                    self.written(receipt);
                }
                Answer::Written(receipt) => {
                    self.resolver_error(arbor_app::Slot::Write, &receipt.summary);
                }
                Answer::Exported => self.status.setStringValue(ns_string!(
                    "Copy saved outside the repository. No changes staged."
                )),
                Answer::Draft(saved) => self.load_message(saved),
                _ => {}
            }
            return;
        }
        let Some(answer) = self.hold_review(answer) else {
            return;
        };
        match answer {
            Answer::OpenFile(..) | Answer::FileMatches(..) => {}
            Answer::Files(id, names, b) => self.history_files(id, names, b),
            Answer::Trace(page) => self.trace_rows(page),
            Answer::Message(title, body) => {
                inspect_text(&title, "", &body, None);
            }
            Answer::BranchReview(s, review) => self.branch_inspector(s, review),
            Answer::TagReview(s, review) => self.tag_inspector(s, *review),
            Answer::RemoteList(s, rows, others) => self.remote_editor(s, rows, &others),
            Answer::Series(s, mut series, _) if self.probe && self.ticks == 460 => {
                assert_eq!(s.status.head.as_ref().unwrap().label(), "demo/plan");
                assert_eq!(series.steps.len(), 4);
                series.steps[1].verb = arbor_domain::rebase::Verb::Fixup;
                series.steps[2].verb = arbor_domain::rebase::Verb::Reword;
                series.steps[2].message = Some("Check retries at the timeout boundary".into());
                series.steps[3].verb = arbor_domain::rebase::Verb::Drop;
                self.ticks = 461;
                self.session
                    .request(Query::Write(arbor_app::operations::Plan::new(
                        s,
                        arbor_app::operations::Action::Rebase(series),
                    )))
            }
            Answer::Series(s, series, evidence) => self.rebase_editor(s, series, evidence),
            Answer::Audit(notices) => {
                if !notices.is_empty() {
                    self.work.audit = notices;
                    self.status_summary();
                }
            }
            Answer::CopyReview(s, review) => self.review_copy(s, *review),
            Answer::Protection(s, source, subject) => self.review_protection(s, source, &subject),
            Answer::Archives(rows, enabled, audit) => {
                let mut notices = audit.notices;
                notices.extend(self.work.audit.drain(..).filter(|n| {
                    n.starts_with("Interrupted operation #") || n.starts_with("Cleanup deferred")
                }));
                notices.sort();
                notices.dedup();
                self.work.audit = notices
                    .iter()
                    .filter(|n| {
                        !n.starts_with("Interrupted operation #")
                            && !n.starts_with("Cleanup deferred")
                    })
                    .cloned()
                    .collect();
                self.status_summary();
                self.recovery(rows, enabled, &notices, audit.unrecorded)
            }
            Answer::Excerpt(plan, text) => {
                if !self.current_excerpt(&plan) {
                    self.status.setStringValue(ns_string!(
                        "Selection changed. Review the current diff and try again."
                    ));
                    return;
                }
                #[cfg(feature = "ui-bench")]
                if self.study_excerpt(&text) {
                    return;
                }
                #[cfg(debug_assertions)]
                if self.hunk_fixture() {
                    self.check_hunk_preview(plan, &text);
                    return;
                }
                #[cfg(debug_assertions)]
                if self.line_fixture() {
                    assert!(matches!(self.ticks, 932 | 935 | 938 | 941 | 945));
                    let finish = if self.ticks == 935 {
                        ""
                    } else {
                        "    finish();\n"
                    };
                    assert_eq!(
                        text,
                        if self.ticks == 941 {
                            "fn main() {\n    connect(); // 🔌\n    request();\n}\n".to_owned()
                        } else {
                            format!(
                                "fn main() {{\n    prepare();\n    connect(); // 🔌\n    request();\n{finish}}}\n"
                            )
                        }
                    );
                    self.ticks += 1;
                }
                let arbor_app::operations::Action::Stage { patch, selection } = &plan.action else {
                    return;
                };
                let arbor_domain::patch::Comparison::Change(c) = &patch.comparison else {
                    return;
                };
                let verb = if c.side == arbor_domain::Side::Staged {
                    "Unstage"
                } else {
                    "Stage"
                };
                let unit = if selection.len() == 1 {
                    "line"
                } else {
                    "lines"
                };
                let title = format!("{verb} {} {unit} in {}?", selection.len(), c.path.display());
                let panel = resolve::code_confirmation(
                    &title,
                    "Resulting index file. The working file stays unchanged. Unique staged contents will be protected in private plaintext storage.",
                    &text,
                    "Apply Selection",
                );
                #[cfg(debug_assertions)]
                if self.line_fixture() {
                    panel.layout();
                    if self.ticks == 942 || self.ticks == 946 {
                        self.capture_alert(
                            if self.ticks == 942 {
                                "range-unstage-preview"
                            } else {
                                "range-preview"
                            },
                            &panel,
                        );
                    }
                    recovery::probe_confirm(&panel, "Apply Selection");
                }
                if panel.runModal() == 1001 {
                    if self.current_excerpt(&plan) {
                        self.session.request(Query::Write(plan));
                    } else {
                        self.status.setStringValue(ns_string!(
                            "Selection changed. Review the current diff and try again."
                        ));
                    }
                }
            }
            Answer::Batch(s, patches) => {
                use arbor_app::operations::{Action, Plan};
                use arbor_domain::patch::Comparison;
                let Some(target) = self.work.batch.take() else {
                    return;
                };
                if !target.matches(self, &s, &patches) {
                    self.status.setStringValue(ns_string!(
                        "The list or selection changed. Review the current files and retry."
                    ));
                    return;
                }
                let mut title = "Stage";
                let mut paths = String::new();
                for patch in &patches {
                    if let Comparison::Change(c) = &patch.comparison {
                        if c.side == arbor_domain::Side::Staged {
                            title = "Unstage"
                        }
                        let old = c
                            .original
                            .as_ref()
                            .map(|p| {
                                if c.code == b'C' {
                                    format!("Copy from {} → ", p.display())
                                } else {
                                    format!("{} → ", p.display())
                                }
                            })
                            .unwrap_or_default();
                        paths.push_str(&format!(
                            "{}    {old}{}\n    {}\n",
                            c.code as char,
                            c.path.display(),
                            file_info::description(&s, patch)
                        ));
                    }
                }
                if let [single] = patches.as_slice() {
                    paths.push('\n');
                    paths.push_str(single.text());
                }
                #[cfg(debug_assertions)]
                if self.row_fixture() {
                    assert_eq!(patches.len(), 1);
                    match self.ticks {
                        981 => {
                            assert_eq!(title, "Stage");
                            assert!(
                                paths.contains("src/http/retry.rs")
                                    && paths.contains("+log = true")
                            );
                        }
                        984 => {
                            assert_eq!(title, "Unstage");
                            assert!(
                                paths.contains("tests/retry_test.rs")
                                    && paths.contains("+test capped_delay")
                            );
                        }
                        _ => panic!("unexpected whole-file preview"),
                    }
                    self.ticks += 1;
                    self.session
                        .request(Query::Write(Plan::new(s, Action::Batch(patches))));
                    return;
                }
                let count = patches.len();
                let unit = if count == 1 { "file" } else { "files" };
                if resolve::confirm_code(
                    &format!("{title} {count} visible {unit}?"),
                    "Whole files include all whitespace changes. ? means newly tracked. Review for secrets. Arbor saves unique outgoing staged bytes in private plaintext storage.",
                    &paths,
                    title,
                ) && target.matches(self, &s, &patches)
                {
                    self.session
                        .request(Query::Write(Plan::new(s, Action::Batch(patches))));
                }
            }
            Answer::ChangeReview(s, review) => self.present_change(s, review),
            Answer::MergeReview(s, review) => self.present_merge(s, review),
            Answer::PublicationTarget(..)
            | Answer::CheckedPublication(..)
            | Answer::RemoteTip(..) => {}
            Answer::Observation(report) => {
                self.status_summary();
                ask("Remote observation", &report, &["OK"]);
            }
            Answer::VerifyHosts(s, hosts) => self.verify_remote(s, hosts),
            Answer::PushHosts(s, name, id, hosts) => {
                let names = hosts
                    .iter()
                    .map(|(r, u)| format!("{r}    {u}"))
                    .collect::<Vec<_>>();
                if let Some(i) = choose(
                    "Publish tag",
                    "Choose a single destination.",
                    &names,
                    "Review…",
                ) && let Some((remote, url)) = hosts.get(i)
                    && ask(
                        "Create this remote tag?",
                        &format!(
                            "{url}\nrefs/tags/{name}\n{}\nOnly an absent tag can be created. There is no remote undo.",
                            id.full()
                        ),
                        &["Cancel", "Publish"],
                    ) == 1
                {
                    self.session
                        .request(Query::Write(arbor_app::operations::Plan::new(
                            s,
                            arbor_app::operations::Action::PublishTag(
                                name,
                                id,
                                remote.clone(),
                                url.clone(),
                            ),
                        )))
                }
            }
            Answer::DraftPolicy(enabled, updated) => self.got_drafts(enabled, updated),
            Answer::Privacy(rows) => self.got_privacy(rows),
            Answer::Settings(s, rows) => self.got_settings(s, rows),
            Answer::Amend(s, msg, patch, evidence) => self.edit_amend(s, msg, patch, evidence),
            Answer::ReviewDraft(_) => unreachable!("handled independently of the current view"),
            Answer::Remotes(s, kind, names) => self.remote_choices(s, kind, names),
            Answer::InspectedRemote(s, p, review) => self.approve_replace(s, p, review),
            Answer::Prepared(s, p) => self.approve_network(s, p),
            Answer::Preview(patch) => {
                #[cfg(debug_assertions)]
                if self.publish_fixture() {
                    self.check_tracking_comparison(&patch);
                    return;
                }
                inspect_patch(&patch)
            }
            Answer::WholeConflict(s, file, reason) => self.resolve_file(s, file, &reason),
            Answer::Conflict(s, data) => self.resolve_dialog(s, data),
            Answer::TreeInfo(..) | Answer::ModuleInfo(..) | Answer::ReviewedStashApply(..) => {}
            Answer::Trees(data) => self.trees(data),
            Answer::Stashes(data) => self.stashes(data),
            Answer::StashPreview(s, preview) => self.review_stash(s, preview),
            Answer::Draft(saved) => self.load_message(saved),
            Answer::Written(receipt) => self.written(receipt),
            Answer::Activity(log) => self.activity(log),
            Answer::Exported => self
                .status
                .setStringValue(ns_string!("Saved recovery copy")),
            Answer::Version(version) => self.got_version(version),
            Answer::Bookmarks(rows) => {
                if self.checkout.is_none() && !self.session.pending(arbor_app::Slot::SetupNotices) {
                    self.session.request(Query::SetupNotices(None, false));
                }
                if let Some(zone) = &self.drop_zone {
                    zone.setHidden(!rows.is_empty())
                }
                for b in &self.library_buttons {
                    b.setHidden(rows.is_empty())
                }
                if self.checkout.is_none()
                    && let Some(list) = &self.files
                {
                    let selected = usize::try_from(list.table.selectedRow())
                        .ok()
                        .and_then(|i| self.bookmarks.get(i));
                    let position = selected.and_then(|b| {
                        rows.iter()
                            .position(|r| r.path == b.path && r.identity == b.identity)
                    });
                    list.rows(
                        rows.iter()
                            .map(|r| {
                                use std::os::unix::ffi::OsStrExt;
                                let folder = arbor_domain::display_bytes(
                                    r.path.file_name().unwrap_or_default().as_bytes(),
                                );
                                let parent = arbor_domain::display_bytes(
                                    r.path.parent().unwrap_or(&r.path).as_os_str().as_bytes(),
                                );
                                rows::Row::Record {
                                    title: format!(
                                        "{}{}     ·     {}",
                                        if r.pinned { "★  " } else { "" },
                                        folder,
                                        r.last_head.as_deref().unwrap_or("Last branch unknown")
                                    ),
                                    subtitle: format!("{}    ·    {}", timestamp(r.opened), parent),
                                    badge: if r.trusted { "Trusted" } else { "Ask to trust" }
                                        .into(),
                                    warning: false,
                                }
                            })
                            .collect(),
                    );
                    if let Some(i) = position {
                        list.select(i)
                    } else if selected.is_none() {
                        list.select(0)
                    } else {
                        list.table
                            .selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSet(), false);
                    }
                }
                self.bookmarks = rows;
                self.remember_branch();
            }
            Answer::SetupNotices(notices, interactive) => {
                self.show_setup_notices(notices, interactive)
            }
            Answer::SetupLocation(item, path, reveal) => {
                self.show_setup_location(item, path, reveal)
            }
            Answer::SetupReview(review) => self.confirm_setup(review),
            Answer::Inspected(_) => unreachable!("unleased checkout"),
            Answer::Unversioned(requested, folder) => self.offer_creation(requested, folder),
            Answer::Opening(repo, trusted, lease, selected) => {
                let opened_for = std::mem::take(&mut self.opened_for);
                let explicit = self.restoring.is_none();
                let relocated = self.relocating.take();
                if let Some(path) = self.restoring.take()
                    && (!trusted || repo.root.canonical != path)
                {
                    self.status
                        .setStringValue(ns_string!("Open manually to confirm trust."));
                    return;
                }
                if let Some(path) = self.opening_bookmark.take()
                    && repo.root.canonical != path
                {
                    self.missing_bookmark(
                        path,
                        "The folder now resolves to a different repository.",
                    );
                    return;
                }
                if relocated.is_some()
                    && self.bookmarks.iter().any(|b| b.path == repo.root.canonical)
                {
                    ask(
                        "Already bookmarked",
                        "Open the existing bookmark. Forget the old one separately.",
                        &["OK"],
                    );
                    return;
                }
                if let Some((_, other)) = self
                    .siblings
                    .iter()
                    .find(|(root, w)| *root == repo.root.canonical && w != &self.window)
                {
                    // Leave no empty window behind the one that has it.
                    self.duplicate = opened_for && self.checkout.is_none();
                    other.makeKeyAndOrderFront(None);
                    self.status
                        .setStringValue(ns_string!("Already open in another window"));
                    return;
                }
                if let Some(persisted) =
                    self.confirm_open(&repo, trusted, selected.as_deref(), relocated.as_deref())
                {
                    self.retire_checkout_editors();
                    self.session.reset();
                    self.persisted = persisted;
                    let action = if let Some(old) = relocated {
                        Local::Relocate(old, repo.clone(), self.persisted)
                    } else {
                        Local::Remember(repo.clone(), self.persisted)
                    };
                    self.session.request(Query::Local(action));
                    self.session.watch(repo.clone(), lease);
                    self.work = Workspace::default();
                    self.snapshot = None;
                    self.drop_zone = None;
                    self.library_buttons.clear();
                    self.session.request(Query::Audit(repo.clone()));
                    self.checkout = Some(repo);
                    if explicit {
                        self.begin_navigation();
                    }
                    self.opening_at = Some(std::time::Instant::now());
                    self.refresh();
                }
            }
            Answer::History(data, skip) => self.history_page(data, skip),
            Answer::CommitInfo(data) => self.commit_info(&data),
            Answer::Patch(patch) => {
                // Saving the file changes only what is on disk. The staged diff
                // on screen, its marks and its position are still right.
                if let Some(shown) = &mut self.work.patch
                    && **shown != *patch
                    && shown.comparison == patch.comparison
                    && shown.raw == patch.raw
                    && shown.limitation == patch.limitation
                {
                    *shown = patch.clone();
                    if let (Some(label), Some(s)) = (&self.work.file_info, &self.snapshot) {
                        let info = ns(&file_info::description(s, &patch));
                        label.setStringValue(&info);
                        label.setToolTip(Some(&info));
                    }
                }
                if let Some(detail) = &self.detail {
                    if self.work.patch.as_ref() != Some(&patch) {
                        if self
                            .work
                            .patch
                            .as_ref()
                            .is_some_and(|p| p.comparison == patch.comparison)
                        {
                            self.status.setStringValue(ns_string!(
                                "File changed outside Arbor. Review the new diff."
                            ));
                            detail.setSelectedRange(NSRange::new(0, 0));
                        }
                        if let Some(label) = &self.work.subtitle {
                            label.setStringValue(&ns(&self.work.subtitle_text));
                        }
                        if let Some(bytes) = patch.lfs_size
                            && let Some(label) = &self.work.subtitle
                            && let arbor_domain::patch::Comparison::Change(c) = &patch.comparison
                        {
                            let hint = self
                                .snapshot
                                .as_ref()
                                .and_then(|s| s.features.stage_limit(c, false))
                                .unwrap_or("Whole file only");
                            label.setStringValue(&ns(&format!(
                                "LFS pointer · {bytes} bytes declared · {hint}"
                            )));
                        }
                        if let Some(inspector) = &self.work.inspector {
                            let files = patch
                                .text()
                                .lines()
                                .filter(|line| line.starts_with("diff --git "))
                                .count();
                            let stats = if patch.limitation.is_some() {
                                "Limited preview".to_owned()
                            } else {
                                format!(
                                    "{files} {}     +{}    −{}",
                                    if files == 1 { "file" } else { "files" },
                                    patch.added,
                                    patch.deleted
                                )
                            };
                            inspector.stats.setStringValue(&ns(&stats));
                        }
                        if let Some(label) = &self.work.stats {
                            label.setStringValue(&ns(&format!(
                                "+{}    −{}",
                                patch.added, patch.deleted
                            )))
                        }
                        if let (Some(label), Some(s)) = (&self.work.file_info, &self.snapshot) {
                            let info = ns(&file_info::description(s, &patch));
                            label.setStringValue(&info);
                            label.setToolTip(Some(&info));
                        }
                        self.paint_patch(&patch);
                    }
                    if self.restore_anchor(&patch) && self.work.review {
                        // The selected row and the portion being read can differ.
                        // Skip the initial row jump only for this restored patch.
                        self.selected = self.files.as_ref().map_or(-1, |f| f.table.selectedRow());
                    }
                    if self.work.review
                        && patch.comparison == arbor_domain::patch::Comparison::Staged
                    {
                        self.work.review_required = false;
                    }
                    self.work.patch = Some(patch);
                    self.layout_hunks();
                }
            }
            Answer::Status(snapshot) => {
                self.finish_preview();
                #[cfg(debug_assertions)]
                if self.ticks == 0
                    && self.probe
                    && std::env::args_os()
                        .nth(1)
                        .is_some_and(|arg| arg == "--history-probe")
                {
                    self.ticks = 940;
                }
                #[cfg(debug_assertions)]
                if self.ticks == 0 && self.settings_fixture() {
                    self.ticks = 949;
                }
                #[cfg(debug_assertions)]
                if self.ticks == 0 && self.publish_fixture() {
                    self.ticks = 780;
                }
                #[cfg(debug_assertions)]
                if self.ticks == 0 && self.ref_fixture() {
                    self.ticks = 800;
                }
                #[cfg(debug_assertions)]
                if self.ticks == 0 && self.pick_fixture() {
                    self.ticks = 850;
                }
                #[cfg(debug_assertions)]
                if self.ticks == 0 && self.commit_fixture() {
                    self.ticks = 830;
                }
                #[cfg(debug_assertions)]
                if self.ticks == 0 && self.discard_fixture() {
                    self.ticks = 870;
                }
                #[cfg(debug_assertions)]
                if self.ticks == 0 && self.whole_fixture() {
                    self.ticks = 920;
                }
                #[cfg(debug_assertions)]
                if self.ticks == 0 && self.mode_fixture() {
                    self.ticks = 960;
                }
                #[cfg(debug_assertions)]
                if self.ticks == 0 && self.hunk_fixture() {
                    self.ticks = 989;
                }
                #[cfg(debug_assertions)]
                if self.ticks == 0
                    && self.probe
                    && std::env::args_os()
                        .nth(1)
                        .is_some_and(|v| v == "--section-probe")
                {
                    self.ticks = 1100;
                }
                #[cfg(debug_assertions)]
                if self.ticks == 0 && self.row_fixture() {
                    self.ticks = 978;
                }
                #[cfg(debug_assertions)]
                if self.ticks == 0 && self.line_fixture() {
                    self.ticks = 930;
                }
                if self.ticks == 0 && self.observation_fixture() {
                    self.ticks = 530;
                }
                if self.probe
                    && self.ticks == 0
                    && std::env::args_os()
                        .nth(1)
                        .is_some_and(|m| m == "--review-probe")
                {
                    self.ticks = 520;
                }
                if self.probe
                    && self.ticks == 0
                    && snapshot
                        .status
                        .head
                        .as_ref()
                        .is_some_and(|h| h.label() == "demo/hook")
                {
                    self.ticks = 510;
                }
                if self.probe
                    && self.ticks == 0
                    && snapshot
                        .status
                        .head
                        .as_ref()
                        .is_some_and(|h| h.label() == "demo/plan")
                {
                    self.ticks = 400
                }
                if self.probe
                    && self.ticks == 0
                    && snapshot
                        .status
                        .changes
                        .iter()
                        .any(|c| c.side == arbor_domain::Side::Conflict)
                {
                    self.ticks = 300
                }
                if self.snapshot.as_ref() == Some(&snapshot) {
                    self.status_summary();
                    if let Some(patch) = &self.work.patch
                        && !self.work.history
                    {
                        self.session.request(Query::Patch(
                            snapshot.repo.clone(),
                            patch.comparison.clone(),
                            if self.work.review {
                                Default::default()
                            } else {
                                self.work.options
                            },
                        ))
                    } else if self.work.patch.is_none()
                        && self.panel.is_none()
                        && !self.session.pending(arbor_app::Slot::Detail)
                    {
                        // The last attempt failed. Its cause may be gone.
                        if self.work.review {
                            self.show_changes(snapshot);
                        } else {
                            self.selected = -1;
                        }
                    }
                } else {
                    if self.work.review
                        && let Some(old) = self.snapshot.as_ref()
                        && let Some(reason) = ReviewBasis::capture(old).change(&snapshot)
                    {
                        self.work.review_required = true;
                        self.work.review = false;
                        self.work.compose.notice = Some((std::time::Instant::now(), reason.into()));
                    }
                    self.show_update(snapshot);
                }
                self.remember_branch();
                if let Some(plan) = self.work.completed_replay.take() {
                    self.replay_result(plan);
                }
                if let Some(answer) = self.work.held.take() {
                    self.handle(*answer);
                }
            }
        }
    }
    fn capture(&self, name: &str) {
        if !self.probe {
            return;
        }
        let view = self.window.contentView().unwrap();
        self.capture_view(name, &view);
    }
    fn capture_alert(&self, name: &str, panel: &NSAlert) {
        // The system normally composites the translucent window backdrop.
        // Supply a neutral layer only for the offscreen content capture.
        let content = panel.window().contentView().unwrap();
        let bg = NSBox::new(mt());
        bg.setBoxType(NSBoxType::Custom);
        bg.setBorderWidth(0.);
        bg.setFillColor(&NSColor::windowBackgroundColor());
        bg.setFrame(content.bounds());
        content.addSubview_positioned_relativeTo(&bg, NSWindowOrderingMode::Below, None);
        self.capture_view(name, &content);
        bg.removeFromSuperview();
    }
    fn capture_view(&self, name: &str, view: &NSView) {
        if !self.probe {
            return;
        }
        Self::capture_content(name, view);
    }
    fn capture_content(name: &str, view: &NSView) {
        view.layoutSubtreeIfNeeded();
        view.display();
        let image = view
            .bitmapImageRepForCachingDisplayInRect(view.bounds())
            .unwrap();
        view.cacheDisplayInRect_toBitmapImageRep(view.bounds(), &image);
        // SAFETY: the PNG encoder accepts an empty properties dictionary.
        let data = unsafe {
            image.representationUsingType_properties(
                NSBitmapImageFileType::PNG,
                &objc2_foundation::NSDictionary::new(),
            )
        }
        .unwrap();
        std::fs::write(format!("target/{name}.png"), data.to_vec()).unwrap();
    }
    fn stop_probe(&self) {
        let app = NSApplication::sharedApplication(mt());
        app.stop(None);
        post_application_event(0, 0, true);
    }
    fn tick(&mut self) {
        self.check_handoff();
        if self.checkout.is_none()
            && self.preferences.is_none()
            && self.loading.is_none()
            && self.session.library_changed()
            && ![
                arbor_app::Slot::Local,
                arbor_app::Slot::Privacy,
                arbor_app::Slot::Library,
                arbor_app::Slot::Setup,
            ]
            .iter()
            .any(|slot| self.session.pending(*slot))
        {
            self.session.request(Query::Local(Local::Bookmarks));
        }
        if !self.probe
            && self.preferences.is_none()
            && self.resolver.is_none()
            && self.panel.is_none()
            && !self.session.pending(arbor_app::Slot::Setup)
            && !self.session.pending(arbor_app::Slot::Library)
            && !self.session.pending(arbor_app::Slot::Privacy)
            && let Some(zone) = &self.drop_zone
            && let Some(path) = zone.take()
        {
            self.session.request(Query::Inspect(path))
        }
        self.sample_message(false);
        self.fetch_age();
        self.show_setup_progress();
        // A completed status refresh can replace every field. Keep results in
        // the session queue until the input method accepts or cancels its text.
        if self.composing() {
            return;
        }
        while let Some((slot, event)) = self.session.poll() {
            if matches!(slot, arbor_app::Slot::Setup | arbor_app::Slot::Write) {
                self.transfer_ended();
                if slot == arbor_app::Slot::Setup
                    && event.is_ok()
                    && self
                        .setup
                        .as_ref()
                        .is_some_and(|(_, stage, _)| *stage != setup::CHECK)
                {
                    self.announce("Repository setup complete.");
                }
            }
            if slot == arbor_app::Slot::Library
                && let Err(e) = &event
            {
                self.relocating = None;
                if self.restoring.take().is_some() {
                    self.status
                        .setStringValue(ns_string!("A saved location is unavailable."));
                    continue;
                }
                if let Some(old) = self.opening_bookmark.take() {
                    self.missing_bookmark(old, &e.to_string());
                    continue;
                }
            }
            if slot == arbor_app::Slot::Setup {
                self.clear_setup_progress();
            }
            if slot == arbor_app::Slot::SetupNotices
                && let Err(e) = &event
            {
                self.status
                    .setStringValue(ns_string!("Check repository setup"));
                ask("Cannot review setup", &e.to_string(), &["OK"]);
                continue;
            }
            if slot == arbor_app::Slot::Setup
                && let Some((_, stage, path)) = self.setup.take()
                && let Err(e) = &event
            {
                if stage == setup::CHECK {
                    self.status.setStringValue(ns_string!("Setup stopped"));
                    if e.to_string() != "Canceled" {
                        ask("Check the repository details", &e.to_string(), &["OK"]);
                    }
                    continue;
                }
                self.status.setStringValue(ns_string!("Check destination"));
                self.stopped_setup(&path, &e.to_string());
                continue;
            }
            match event {
                Ok(answer) => {
                    #[cfg(feature = "ui-bench")]
                    let start = measure::Task::start();
                    self.handle(answer);
                    #[cfg(feature = "ui-bench")]
                    start.describe(slot);
                }
                Err(e) => {
                    if matches!(slot, arbor_app::Slot::Status | arbor_app::Slot::Activity)
                        && let Some(p) = &mut self.panel
                        && p.refreshing_activity.take().is_some()
                    {
                        // Keep the old record visible, with writes disabled.
                        p.stale = true;
                        p.selected = -2;
                        p.controls[0].setEnabled(true);
                        p.controls[1].setEnabled(matches!(p.mode, Mode::Journal(_, false)));
                    }
                    if slot == arbor_app::Slot::Inventory {
                        self.work.merge_record = None;
                    }
                    if slot == arbor_app::Slot::ReviewDraft {
                        self.message_failed(e.to_string());
                        continue;
                    }
                    if slot == arbor_app::Slot::Draft && self.work.drafts.fail() {
                        self.draft_failed();
                        self.dispatch_draft();
                        continue;
                    }
                    if self.preference_error(slot, &e.to_string()) {
                        continue;
                    }
                    if slot == arbor_app::Slot::Status
                        && self.resolver.is_none()
                        && (!self.probe
                            || self.observation_fixture()
                            || (1001..2000).contains(&self.ticks))
                    {
                        self.status_failed(&e);
                        continue;
                    }
                    if matches!(slot, arbor_app::Slot::Inventory | arbor_app::Slot::Write)
                        && let Some(stop) = e.downcast_ref::<arbor_app::operations::PushStop>()
                    {
                        self.push_stopped(stop);
                        continue;
                    }
                    if matches!(slot, arbor_app::Slot::Inventory | arbor_app::Slot::Write)
                        && let Some(stale) =
                            e.downcast_ref::<arbor_app::operations::StaleTracking>()
                    {
                        self.tracking_stopped(stale);
                        continue;
                    }
                    if matches!(slot, arbor_app::Slot::Inventory | arbor_app::Slot::Write)
                        && let Some(stop) =
                            e.downcast_ref::<arbor_app::operations::CheckoutObstruction>()
                    {
                        self.checkout_stopped(stop);
                        continue;
                    }
                    if slot == arbor_app::Slot::Write
                        && let Some(stop) = e.downcast_ref::<arbor_app::operations::BackupStop>()
                    {
                        self.backup_stopped(stop);
                        continue;
                    }
                    if slot == arbor_app::Slot::Write
                        && let Some(stop) =
                            e.downcast_ref::<arbor_app::operations::ResolutionStop>()
                    {
                        self.resolution_stopped(stop);
                        continue;
                    }
                    if slot == arbor_app::Slot::Write
                        && let Some(mismatch) =
                            e.downcast_ref::<arbor_app::operations::CommitMismatch>()
                    {
                        self.save_message();
                        self.require_new_review();
                        let alert = commit_mismatch(mismatch);
                        if self.probe {
                            assert_eq!(self.ticks, 512);
                            alert.layout();
                            if std::env::args_os()
                                .nth(1)
                                .is_some_and(|s| s == "--signature-probe")
                            {
                                assert!(
                                    !mismatch.different_tree
                                        && !mismatch.different_parents
                                        && !mismatch.different_branch
                                );
                                assert!(
                                    !mismatch.different_author && !mismatch.different_committer
                                );
                                assert_eq!(
                                    mismatch.signature,
                                    Some(arbor_app::operations::SignatureMismatch::Missing)
                                );
                                assert!(
                                    alert
                                        .informativeText()
                                        .to_string()
                                        .contains("expected commit signature is missing")
                                );
                                self.capture_alert("signature-missing", &alert);
                            } else {
                                assert!(mismatch.patch.text().contains("+Atlas draft"));
                                if mismatch.confirmed_exit {
                                    self.capture_view(
                                        "commit-mismatch",
                                        &alert.accessoryView().unwrap(),
                                    );
                                } else {
                                    assert!(
                                        alert
                                            .informativeText()
                                            .to_string()
                                            .contains("HEAD changed without a confirmed result")
                                    );
                                    self.capture_alert("commit-unconfirmed-diff", &alert);
                                }
                            }
                            self.ticks = 513;
                        } else {
                            alert.runModal();
                        }
                        self.work.review = false;
                        self.snapshot = None;
                        self.refresh();
                        continue;
                    }
                    #[cfg(feature = "ui-bench")]
                    if self.expected_contention(slot, &e) {
                        continue;
                    }
                    if self.probe && self.ticks == 523 && slot == arbor_app::Slot::Write {
                        assert!(
                            e.to_string().contains("Git did not confirm the commit"),
                            "{e}"
                        );
                        self.ticks = 524;
                        self.refresh();
                        continue;
                    }
                    if slot == arbor_app::Slot::History && self.work.history && !self.probe {
                        self.status.setStringValue(&ns(&format!(
                            "History stopped after {} commits. {e}",
                            self.work.cursor
                        )));
                        if self.work.history_data.is_empty() {
                            self.work
                                .title
                                .as_ref()
                                .unwrap()
                                .setStringValue(ns_string!("History unavailable"));
                            text_lines(self.detail.as_ref().unwrap(), &e.to_string());
                        }
                        if let Some(more) = &self.work.more {
                            more.setEnabled(true);
                        }
                        continue;
                    }
                    if self.probe {
                        eprintln!("probe error: {e}");
                        std::process::exit(1)
                    }
                    if slot == arbor_app::Slot::Inventory
                        && let Some(p) = &mut self.panel
                        && matches!(p.mode, Mode::Modules { .. })
                    {
                        p.info.setStringValue(ns_string!("Submodule unavailable"));
                        p.detail.setString(&ns(&e.to_string()));
                        p.footer.setStringValue(ns_string!(
                            "Review this path outside Arbor or return to Changes and refresh."
                        ));
                        p.controls[1].setEnabled(false);
                        continue;
                    }
                    if self.resolver_error(slot, &e.to_string()) {
                        continue;
                    }
                    if slot == arbor_app::Slot::Detail
                        && let Some(p) = &self.panel
                        && matches!(p.mode, Mode::Results(..))
                    {
                        p.detail.setString(ns_string!("This patch is unavailable. The saved object may have expired or been removed. Check History and Recovery."));
                        continue;
                    }
                    if slot == arbor_app::Slot::Detail
                        && self.panel.is_none()
                        && self.work.patch.is_none()
                        && let Some(detail) = &self.detail
                        && detail.string().to_string() == "Loading…"
                    {
                        text_lines(
                            detail,
                            &format!(
                                "Could not load this diff.\n\n{e}\n\nArbor tries again on each refresh."
                            ),
                        );
                        continue;
                    }
                    if slot == arbor_app::Slot::CommitInfo {
                        if let Some(p) = &self.panel
                            && matches!(p.mode, Mode::Trace(..))
                        {
                            p.footer.setStringValue(ns_string!(
                                "Commit details unavailable. The object may be missing."
                            ));
                        } else if let Some(inspector) = &self.work.inspector {
                            inspector.body.setString(ns_string!(
                                "Commit information unavailable. Inspect the commit with Git."
                            ));
                        }
                        continue;
                    }
                    self.status
                        .setStringValue(ns_string!("Unable to complete request"));
                    ask("Arbor", &e.to_string(), &["OK"]);
                    if slot == arbor_app::Slot::Write {
                        self.refresh()
                    }
                }
            }
        }
        self.transfer_progress();
        self.poll_message();
        self.update_preview();
        #[cfg(debug_assertions)]
        if self.probe && message::fixture() {
            self.message_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.probe && drafts::fixture() {
            self.draft_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.setup_probe.is_some() {
            self.open_probe();
            return;
        }
        #[cfg(feature = "ui-bench")]
        if self.study_tick() || self.instance_tick() {
            return;
        }
        #[cfg(debug_assertions)]
        if self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|arg| arg == "--history-probe")
        {
            self.boundary_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.settings_fixture() {
            self.selection_changed();
            return;
        }
        #[cfg(debug_assertions)]
        if self.publish_fixture() {
            self.publish_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.ref_fixture() {
            self.ref_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.pick_fixture() {
            self.pick_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.commit_fixture() {
            self.commit_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.discard_fixture() {
            self.discard_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.whole_fixture() {
            self.whole_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.mode_fixture() {
            self.mode_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.hunk_fixture() {
            self.hunk_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|v| v == "--section-probe")
        {
            self.section_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.row_fixture() {
            self.row_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.line_fixture() {
            self.line_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|arg| arg == "--module-probe")
        {
            self.module_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|arg| arg == "--slow-probe")
        {
            self.slow_open_probe();
            return;
        }
        #[cfg(debug_assertions)]
        if self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|v| v == "--stash-probe")
        {
            self.stash_probe();
            return;
        }
        #[cfg(feature = "ui-bench")]
        if self.probe && self.ticks == 900 {
            measure::advance(self);
            return;
        }
        if self.loading.is_some() {
            return;
        }
        if self.ticks != 0 && self.observation_fixture() {
            self.refresh_probe();
            return;
        }
        if self.stale_banner.is_some() && !self.probe {
            self.check_for_changes();
            return;
        }
        if self.probe && (self.ticks == 600 || (230..=270).contains(&self.ticks)) {
            return;
        }
        if self.panel.is_some() {
            self.panel_tick();
            if self.probe {
                self.probe_panel()
            }
            return;
        }
        if self.probe && self.ticks >= 700 {
            self.appearance_probe();
            return;
        }
        if self.probe && (520..=526).contains(&self.ticks) {
            self.review_probe();
            return;
        }
        if self.probe && (510..=514).contains(&self.ticks) {
            self.hook_probe();
            return;
        }
        if self.probe && self.ticks >= 400 {
            if self.ticks == 400 {
                self.window.makeFirstResponder(
                    self.work
                        .compose
                        .subject
                        .as_deref()
                        .map(|v| v as &NSResponder),
                );
                self.ticks = 450;
            } else if self.ticks == 450 {
                let f = self.work.compose.subject.as_ref().unwrap();
                let editor = f.currentEditor().unwrap();
                let field = editor
                    .downcast_ref::<composer::SummaryEditor>()
                    .expect("Dedicated summary field editor");
                assert!(field.paste_multiline("Résumé 🦀\r\n\r\nNew body\nSecond line"));
                self.ticks = 451;
            } else if self.ticks == 451 {
                let f = self.work.compose.subject.as_ref().unwrap();
                assert_eq!(f.stringValue().to_string(), "Résumé 🦀");
                assert_eq!(
                    self.work
                        .compose
                        .body
                        .as_ref()
                        .unwrap()
                        .string()
                        .to_string(),
                    "New body\nSecond line"
                );
                f.currentEditor().unwrap().undoManager().unwrap().undo();
                self.ticks = 452;
            } else if self.ticks == 452 {
                assert!(
                    self.work
                        .compose
                        .subject
                        .as_ref()
                        .unwrap()
                        .stringValue()
                        .is_empty()
                );
                assert!(self.work.compose.body.as_ref().unwrap().string().is_empty());
                eprintln!("Native multiline paste with Unicode, CRLF and single undo OK.");
                let s = self.snapshot.clone().unwrap();
                let target = s
                    .refs
                    .iter()
                    .find(|r| r.name == b"refs/heads/main")
                    .unwrap()
                    .tip
                    .clone();
                self.ticks = 401;
                self.session.request(Query::Series(s, target));
            } else if self.ticks == 415 {
                self.ticks = 416;
                self.window.setContentSize(NSSize::new(1360., 800.));
                self.inventory(TREES)
            } else if self.ticks == 427 {
                self.ticks = 428;
                self.inventory(STASHES)
            } else if self.ticks == 435 {
                let s = self.snapshot.clone().unwrap();
                let target = s
                    .refs
                    .iter()
                    .find(|r| r.name == b"refs/heads/main")
                    .unwrap()
                    .tip
                    .clone();
                self.ticks = 460;
                self.session.request(Query::Series(s, target));
            } else if (501..=506).contains(&self.ticks) {
                self.history_probe();
            } else if matches!(self.ticks, 494 | 497) {
                if self.session.pending(arbor_app::Slot::History)
                    || self.session.pending(arbor_app::Slot::Inventory)
                {
                    return;
                }
                assert!(self.work.history);
                assert_eq!(
                    self.work.scope,
                    Scope::Pinned(self.work.selected_commit.clone().unwrap())
                );
                self.ticks += 1;
                self.command(BACK)
            } else if self.ticks >= 460 {
                assert!(
                    [
                        arbor_app::Slot::Activity,
                        arbor_app::Slot::Inventory,
                        arbor_app::Slot::Write,
                        arbor_app::Slot::Status
                    ]
                    .iter()
                    .any(|slot| self.session.pending(*slot)),
                    "Result inspector failed to appear"
                );
            } else if !self.session.pending(arbor_app::Slot::Inventory) {
                panic!("Planner failed to appear")
            }
            return;
        }
        if self.probe && (213..222).contains(&self.ticks) {
            assert!(self.session.pending(arbor_app::Slot::Activity));
            return;
        }
        if self.probe && self.ticks >= 300 {
            self.probe_resolution();
            return;
        }
        if self.resolver.is_some() {
            self.palette_tick();
            self.resolver_tick();
            return;
        }
        if !self.probe
            && let Some(snapshot) = self.snapshot.clone()
            && !self.session.pending(arbor_app::Slot::Write)
            && ((self.window.frame().size.width < 1150.) != self.work.narrow
                || self.layout_changed())
        {
            self.capture_anchor();
            self.show_changes(snapshot);
        }
        if self.palette_tick() {
            return;
        }
        let (Some(files), Some(_detail), Some(snapshot)) =
            (&self.files, &self.detail, &self.snapshot)
        else {
            return;
        };
        if self.probe {
            if self.session.pending(arbor_app::Slot::Write) {
                return;
            }
            #[cfg(debug_assertions)]
            if self.ticks == 72 && !self.work.split {
                // A worker wake may precede the timer's native selector action.
                return;
            }
            self.ticks += 1;
            match self.ticks {
                4 => files.select(99_999),
                9 => files.select(50_000),
                14 => {
                    let (layouts, alloc) = files.counts();
                    eprintln!(
                        "G0 rows={} selected={} layouts={layouts} allocated={alloc} changed={}",
                        files.table.numberOfRows(),
                        files.table.selectedRow(),
                        snapshot.status.paths()
                    );
                    if files.table.selectedRow() != 50_000
                        || alloc == 0
                        || alloc > 200
                        || snapshot.status.paths() != 4
                    {
                        std::process::exit(2)
                    }
                    self.workspace_command(CHANGES);
                }
                16 => files.select(2),
                19 => {
                    assert!(
                        self.work
                            .chrome
                            .mixed
                            .as_ref()
                            .is_some_and(|b| !b.isHidden())
                    );
                    self.command(LOCAL_REFS);
                    assert!(self.work.chrome.folded[0]);
                    self.command(LOCAL_REFS);
                    self.command(SIDEBAR_WIDER);
                    assert_eq!(
                        self.work
                            .chrome
                            .outer
                            .as_ref()
                            .unwrap()
                            .subviews()
                            .objectAtIndex(0)
                            .frame()
                            .size
                            .width,
                        223.
                    );
                    self.command(SIDEBAR_RESET);
                    self.command(NARROWER);
                    assert_eq!(
                        self.work
                            .chrome
                            .split
                            .as_ref()
                            .unwrap()
                            .subviews()
                            .objectAtIndex(0)
                            .frame()
                            .size
                            .width,
                        297.
                    );
                    self.command(RESET_DIVIDER);
                    self.command(EXPAND);
                }
                24 => {
                    assert!(
                        self.work
                            .patch
                            .as_ref()
                            .is_some_and(|p| p.limitation.is_some())
                    );
                    assert!(!self.allowed(HUNK));
                    self.command(RESET_DIFF);
                }
                30 => {
                    self.capture("changes");
                    if self.work.patch.is_none() {
                        eprintln!("No live diff");
                        std::process::exit(3)
                    }
                    self.ticks = 700;
                    self.appearance_probe();
                }
                44 => {
                    self.capture("review");
                    if self.work.patch.as_ref().is_none_or(|p| p.added != 2) {
                        eprintln!("Review failed");
                        std::process::exit(4)
                    }
                    let doc = &self.work.document;
                    assert_eq!(doc.files.len(), 2);
                    assert_eq!(doc.hunks.len(), 2);
                    assert!(
                        self.work
                            .title
                            .as_ref()
                            .unwrap()
                            .stringValue()
                            .to_string()
                            .contains("src/http/retry.rs")
                    );
                    let [first, last] = [doc.hunks[0], doc.hunks[1]];
                    self.command(NEXT_HUNK);
                    self.command(NEXT_HUNK);
                    assert_eq!(
                        NSTextInputClient::selectedRange(&**self.detail.as_ref().unwrap()).location,
                        last
                    );
                    self.pin_review_path();
                    assert!(
                        self.work
                            .title
                            .as_ref()
                            .unwrap()
                            .stringValue()
                            .to_string()
                            .contains("tests/retry_test.rs")
                    );
                    self.command(DESCRIBE_LINE);
                    #[cfg(debug_assertions)]
                    assert!(
                        self.speech
                            .sample
                            .1
                            .starts_with("Staged review, tests/retry_test.rs. Hunk"),
                        "{}",
                        self.speech.sample.1
                    );
                    self.command(PREVIOUS_HUNK);
                    self.command(DESCRIBE_LINE);
                    #[cfg(debug_assertions)]
                    assert!(
                        self.speech
                            .sample
                            .1
                            .starts_with("Staged review, src/http/retry.rs. Hunk"),
                        "{}",
                        self.speech.sample.1
                    );
                    assert_eq!(
                        NSTextInputClient::selectedRange(&**self.detail.as_ref().unwrap()).location,
                        first
                    );
                    use arbor_domain::patch::{Comparison, Patch};
                    let mut long = String::new();
                    for path in ["first", "second"] {
                        long.push_str(&format!("diff --git a/{path} b/{path}\n@@ -0,0 +1,80 @@\n"));
                        long.push_str(&"+line\n".repeat(80));
                    }
                    let sample = Patch::parse(Comparison::Staged, long.into_bytes());
                    let editor = self.detail.clone().unwrap();
                    self.work.document.paint(&editor, &sample);
                    editor.setSelectedRange(NSRange::new(0, 0));
                    self.pin_review_path();
                    editor.scrollRangeToVisible(NSRange::new(editor.string().length() - 2, 1));
                    self.pin_review_path();
                    assert!(
                        self.work
                            .title
                            .as_ref()
                            .unwrap()
                            .stringValue()
                            .to_string()
                            .ends_with("second")
                    );
                    editor.scrollRangeToVisible(NSRange::new(0, 0));
                    self.pin_review_path();
                    assert!(
                        self.work
                            .title
                            .as_ref()
                            .unwrap()
                            .stringValue()
                            .to_string()
                            .ends_with("first")
                    );
                    eprintln!("G1 pinned review header, scrolling and hunk navigation OK");
                    self.workspace_command(HISTORY);
                }
                66 => {
                    self.capture("history");
                    if self.work.patch.as_ref().is_none_or(|p| p.added != 4) {
                        eprintln!("History failed");
                        std::process::exit(5)
                    }
                    eprintln!("G1 changes, review, history OK");
                    self.workspace_command(CHANGES);
                }
                67 => files.select(2),
                72 => {
                    let patch = self.work.patch.as_ref().unwrap();
                    let row = patch
                        .text()
                        .lines()
                        .position(|line| line == "+log = true")
                        .unwrap();
                    let offset = self
                        .work
                        .document
                        .lines
                        .iter()
                        .find(|(_, i)| *i == row)
                        .unwrap()
                        .0
                        .start;
                    let editor = self.detail.as_ref().unwrap();
                    self.window.makeFirstResponder(Some(editor));
                    editor.setSelectedRange(NSRange::new(offset, 0));
                    #[cfg(not(debug_assertions))]
                    self.command(TOGGLE_SPLIT);
                }
                77 => {
                    assert_eq!(
                        self.work
                            .comparison_mode
                            .as_ref()
                            .unwrap()
                            .selectedSegment(),
                        1
                    );
                    self.capture("split");
                    if self
                        .work
                        .other
                        .as_ref()
                        .is_none_or(|t| !t.string().to_string().contains("log = true"))
                    {
                        eprintln!("Split view failed");
                        std::process::exit(11)
                    }
                    assert!(self.work.anchor.is_none());
                    self.describe_diff_line();
                    assert_eq!(
                        self.work
                            .other
                            .as_ref()
                            .unwrap()
                            .accessibilityHelp()
                            .unwrap()
                            .to_string(),
                        "Unstaged, after, src/http/retry.rs. Added, new line 2."
                    );
                    self.command(TOGGLE_SPLIT)
                }
                83 => {
                    self.describe_diff_line();
                    let editor = self.detail.as_ref().unwrap();
                    let offset = NSTextInputClient::selectedRange(&**editor).location;
                    let raw = self
                        .work
                        .document
                        .lines
                        .iter()
                        .find(|(r, _)| r.contains(&offset))
                        .unwrap()
                        .1;
                    assert_eq!(
                        self.work.patch.as_ref().unwrap().text().lines().nth(raw),
                        Some("+log = true")
                    );
                    assert_eq!(
                        editor.accessibilityHelp().unwrap().to_string(),
                        "Unstaged, src/http/retry.rs. Added, new line 2."
                    );
                    eprintln!(
                        "G1 accessible change descriptions, native context, divider, grouped refs and round-trip diff focus OK"
                    );
                }
                110 => {
                    if snapshot.status.changes.iter().any(|c| {
                        c.side == arbor_domain::Side::Unstaged
                            && c.path.display().ends_with("/retry.rs")
                    }) {
                        eprintln!("Stage Hunk button did not stage the selected change");
                        std::process::exit(6)
                    }
                    self.work
                        .compose
                        .subject
                        .as_ref()
                        .unwrap()
                        .setStringValue(ns_string!("Cap retry delays"));
                    self.command(REVIEW);
                }
                125 => {
                    self.capture("commit");
                    if !self.work.review || self.work.compose.message.trim() != "Cap retry delays" {
                        std::process::exit(7)
                    }
                    self.command(COMMIT);
                }
                151 => {
                    self.command(PALETTE);
                    self.capture("palette");
                    #[cfg(not(debug_assertions))]
                    self.command(DISMISS)
                }
                156 => {
                    if snapshot
                        .status
                        .changes
                        .iter()
                        .any(|c| c.side == arbor_domain::Side::Staged)
                        || !self.work.compose.message.is_empty()
                    {
                        eprintln!("G2 commit failed");
                        std::process::exit(8)
                    }
                    eprintln!("G2 native hunk action, draft, staged review and commit OK");
                    self.work.split = true;
                    self.window.setContentSize(NSSize::new(900., 600.));
                    self.show_changes(snapshot.clone());
                }
                159 => {
                    assert!(self.work.split && self.work.other.is_none());
                    let mode = self.work.comparison_mode.as_ref().unwrap();
                    assert_eq!(mode.selectedSegment(), 0);
                    assert!(!mode.isEnabledForSegment(1));
                    assert!(
                        mode.accessibilityHelp()
                            .unwrap()
                            .to_string()
                            .contains("resumes")
                    );
                    self.window.setContentSize(NSSize::new(1100., 600.));
                    assert!(self.layout_changed());
                    self.show_changes(snapshot.clone());
                    assert!(self.work.other.is_some());
                    assert_eq!(
                        self.work
                            .comparison_mode
                            .as_ref()
                            .unwrap()
                            .selectedSegment(),
                        1
                    );
                    self.window.setContentSize(NSSize::new(900., 600.));
                    self.command(RESET_DIFF);
                }
                166 => {
                    self.capture("compact");
                    // SAFETY: public immutable appearance name, no change to system settings.
                    self.window.setAppearance(
                        NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua })
                            .as_deref(),
                    );
                    self.show_changes(snapshot.clone());
                }
                176 => {
                    self.capture("compact-dark");
                    self.window.setContentSize(NSSize::new(1360., 800.));
                    self.workspace_command(HISTORY)
                }
                191 => {
                    self.capture("history-dark");
                    self.probe_publish_preview();
                    #[cfg(debug_assertions)]
                    self.probe_clone_preview();
                    assert!(
                        self.work
                            .inspector
                            .as_ref()
                            .unwrap()
                            .body
                            .string()
                            .to_string()
                            .contains("Author")
                    );
                    assert_eq!(files.table.selectedRow(), 1);
                    files.table.selectRowIndexes_byExtendingSelection(
                        &NSIndexSet::indexSetWithIndex(0),
                        true,
                    );
                    assert_eq!(
                        self.comparison_pair().unwrap(),
                        (
                            self.work.history_data[1].id.clone(),
                            self.work.history_data[0].id.clone()
                        )
                    );
                    self.probe_content_size(1920., 1080.);
                    self.workspace_command(CHANGES)
                }
                204 => {
                    assert_eq!(
                        self.window.contentView().unwrap().bounds().size,
                        NSSize::new(1920., 1080.)
                    );
                    self.capture("wide-dark");
                    // SAFETY: public immutable appearance name.
                    self.window.setAppearance(
                        NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }).as_deref(),
                    );
                }
                213 => {
                    self.capture("wide");
                    self.window.setContentMinSize(NSSize::new(900., 600.));
                    eprintln!("Native compact, reference and wide captures complete");
                    self.window.setContentSize(NSSize::new(1360., 800.));
                    self.command(ACTIVITY)
                }
                226 => {
                    eprintln!("Activity, undo eligibility and separate reflog OK.");
                    self.ticks = 230
                }
                _ if self.ticks >= 15 => self.selection_changed(),
                _ => {}
            }
            return;
        }
        self.check_for_changes();
        self.selection_changed();
    }
}
