//! Watches for the gestures that finish a text selection.
//!
//! A `CGEventTap` on its own run-loop thread sees mouse and key events
//! system-wide. Rather than polling the focused element (expensive, and it
//! fires mid-drag), the tap waits for the moment a selection is *completed*:
//! a mouse-up that ended a drag or a multi-click, or a key-up from a
//! shift-navigation.
//!
//! The gesture filter matters more than it looks. Capture can fall back to
//! synthesizing Cmd+C, so triggering on every mouse-up would fire a copy on
//! every single click anywhere in the OS. Only drags past a few points and
//! double/triple clicks get through.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

use core_foundation::base::TCFType;
use core_foundation::mach_port::CFMachPortRef;
use core_foundation::runloop::CFRunLoop;
use core_foundation_sys::runloop::kCFRunLoopCommonModes;
use core_graphics::event::{
    CGEventFlags, CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventType, CallbackResult, EventField,
};

use crate::config::TriggerKey;
use crate::platform::Trigger;
use crate::platform::capture;

/// Minimum drag distance, in points, before a mouse-up counts as a selection
/// rather than a click.
const DRAG_THRESHOLD: f64 = 6.0;

/// Keys that extend a selection when Shift is held.
const NAVIGATION_KEYS: [i64; 8] = [
    123, // left
    124, // right
    125, // down
    126, // up
    115, // home
    119, // end
    116, // page up
    121, // page down
];
const KEYCODE_A: i64 = 0;
/// `kVK_Escape`, from `HIToolbox/Events.h`.
const KEYCODE_ESCAPE: i64 = 53;

/// How often to re-ask whether Accessibility has been granted, while it has
/// not. Idle in every sense — one TCC lookup on a thread that has nothing
/// else to do until the answer changes.
const TRUST_POLL: std::time::Duration = std::time::Duration::from_millis(500);

// The tap's own port, so its callback can switch it back on. Only ever
// touched from the monitor thread, which is where both the tap and the
// callback live.
thread_local! {
    static TAP_PORT: Cell<CFMachPortRef> = const { Cell::new(std::ptr::null_mut()) };
}

unsafe extern "C" {
    fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
}

/// Set while the pointer is inside the bubble, so interacting with our own
/// window never kicks off another capture of the app behind it.
static PAUSED: AtomicBool = AtomicBool::new(false);

/// No second source here: on macOS the clipboard is a way of *reading* a
/// selection, not a way of noticing one, and that is already what
/// `clipboard_fallback` controls.
pub fn set_watch_clipboard(_watch: bool) {}

pub fn set_paused(paused: bool) {
    PAUSED.store(paused, Ordering::Relaxed);
}

/// Which key has to be held for a selection to be worth a bubble.
///
/// An atomic because the tap callback reads it, and that callback must not
/// touch the config mutex — macOS switches off a tap whose callback blocks.
static TRIGGER_KEY: AtomicU8 = AtomicU8::new(0);

fn encode(key: TriggerKey) -> u8 {
    match key {
        TriggerKey::Always => 0,
        TriggerKey::Shift => 1,
        TriggerKey::Ctrl => 2,
        TriggerKey::Alt => 3,
        TriggerKey::Super => 4,
    }
}

pub fn set_trigger_key(key: TriggerKey) {
    TRIGGER_KEY.store(encode(key), Ordering::Relaxed);
}

fn trigger_key() -> TriggerKey {
    match TRIGGER_KEY.load(Ordering::Relaxed) {
        1 => TriggerKey::Shift,
        2 => TriggerKey::Ctrl,
        3 => TriggerKey::Alt,
        4 => TriggerKey::Super,
        _ => TriggerKey::Always,
    }
}

/// Never blocked here, so there is nothing to explain.
pub fn trigger_key_blocked() -> Option<String> {
    None
}

/// Whether `flags` carry the key the user chose. Always true when they chose
/// none.
fn satisfies(key: TriggerKey, flags: CGEventFlags) -> bool {
    let wanted = match key {
        TriggerKey::Always => return true,
        TriggerKey::Shift => CGEventFlags::CGEventFlagShift,
        TriggerKey::Ctrl => CGEventFlags::CGEventFlagControl,
        TriggerKey::Alt => CGEventFlags::CGEventFlagAlternate,
        TriggerKey::Super => CGEventFlags::CGEventFlagCommand,
    };
    flags.contains(wanted)
}

/// The callback for the read-the-screen key, and the drag that drew the last
/// rectangle.
///
/// `screencapture` never says which rectangle the user drew, so the tap
/// watches the drag that drew it — recorded ahead of the pause gate, because
/// while the crosshair is up the tap is paused and that is precisely the drag
/// the bubble has to keep clear of. In global display points, `(x, y, width,
/// height)`.
static ON_REGION: OnceLock<Mutex<Box<dyn Fn() + Send>>> = OnceLock::new();
static ON_PAGE: OnceLock<Mutex<Box<dyn Fn() + Send>>> = OnceLock::new();
static DRAG_FROM: Mutex<Option<(f64, f64)>> = Mutex::new(None);
static LAST_DRAG: Mutex<Option<(f64, f64, f64, f64)>> = Mutex::new(None);

/// Registers the callback for Cmd+Shift+E.
///
/// Best effort and silent if called twice: the tap is installed once for the
/// life of the process, and a second registration would be a bug rather than
/// something to recover from.
pub fn on_region_request(ask: impl Fn() + Send + 'static) {
    let _ = ON_REGION.set(Mutex::new(Box::new(ask)));
}

/// Registers the callback for Cmd+Shift+F, the whole-screen translation.
pub fn on_page_request(ask: impl Fn() + Send + 'static) {
    let _ = ON_PAGE.set(Mutex::new(Box::new(ask)));
}

/// The rectangle of the last completed drag, forgotten once read.
pub fn take_last_drag() -> Option<(f64, f64, f64, f64)> {
    LAST_DRAG.lock().unwrap().take()
}

/// Throws away any drag recorded so far, so a read cannot be handed one left
/// over from before it started.
pub fn forget_last_drag() {
    *LAST_DRAG.lock().unwrap() = None;
}

/// Whether this key-up is the read-the-screen combination.
///
/// Cmd+Shift+E, beside the system's own Cmd+Shift+4 and Cmd+Shift+5. It could
/// not be Shift+E alone: that is how a capital E is typed, and claiming it
/// would put a crosshair up in every application that ever saw one. The tap
/// only listens, so the keystroke still reaches whatever has focus.
fn is_region_key(keycode: i64, flags: CGEventFlags) -> bool {
    /// `kVK_ANSI_E`, from `HIToolbox/Events.h`.
    const KEYCODE_E: i64 = 0x0E;
    keycode == KEYCODE_E
        && flags.contains(CGEventFlags::CGEventFlagShift)
        && flags.contains(CGEventFlags::CGEventFlagCommand)
}

/// Whether this key-up is the translate-the-whole-screen combination,
/// Cmd+Shift+F — beside the region's Cmd+Shift+E, and listen-only the same
/// way, so the keystroke still reaches whatever has focus.
fn is_page_key(keycode: i64, flags: CGEventFlags) -> bool {
    /// `kVK_ANSI_F`, from `HIToolbox/Events.h`.
    const KEYCODE_F: i64 = 0x03;
    keycode == KEYCODE_F
        && flags.contains(CGEventFlags::CGEventFlagShift)
        && flags.contains(CGEventFlags::CGEventFlagCommand)
}

/// Starts the tap on a dedicated thread and returns immediately.
///
/// Returns an error only if the tap could not be created, which in practice
/// means Accessibility permission has not been granted yet.
pub fn spawn(on_trigger: impl Fn(Trigger) + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("selection-monitor".into())
        .spawn(move || run(on_trigger))
        .map(|_| ())
}

fn run(on_trigger: impl Fn(Trigger) + Send + 'static) {
    // Where the current drag started, and what the pasteboard looked like then.
    // `None` between gestures.
    // The flags are part of it because the key is often released in the same
    // moment the button comes up, and the press is when the user's intent was
    // unambiguous.
    let press: Mutex<Option<((f64, f64), isize, CGEventFlags)>> = Mutex::new(None);

    let callback = move |_proxy: _,
                         event_type: CGEventType,
                         event: &core_graphics::event::CGEvent| {
        // macOS switches off a tap whose callback took too long, and then
        // simply stops delivering events — no error, no further callbacks
        // beyond this one notification. Catching it and switching the tap back
        // on is the difference between a hiccup and selection detection being
        // dead for the rest of the session.
        if matches!(
            event_type,
            CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput
        ) {
            crate::trace!("tap disabled by system ({event_type:?}) — re-enabling");
            TAP_PORT.with(|port| {
                let port = port.get();
                if !port.is_null() {
                    unsafe { CGEventTapEnable(port, true) };
                }
            });
            return CallbackResult::Keep;
        }

        // Never react to the Cmd+C we post ourselves, or the gesture would
        // feed itself.
        if capture::is_synthesizing() || capture::is_marked_synthetic(event) {
            return CallbackResult::Keep;
        }
        // Recorded before the pause gate: while the crosshair is up the
        // tap is paused, and that drag is the one the bubble needs.
        match event_type {
            CGEventType::LeftMouseDown => {
                let p = event.location();
                *DRAG_FROM.lock().unwrap() = Some((p.x, p.y));
            }
            CGEventType::LeftMouseUp => {
                if let Some((x0, y0)) = *DRAG_FROM.lock().unwrap() {
                    let p = event.location();
                    *LAST_DRAG.lock().unwrap() =
                        Some((x0.min(p.x), y0.min(p.y), (p.x - x0).abs(), (p.y - y0).abs()));
                }
            }
            _ => {}
        }

        // A translated screen is put away by the first key or click, whatever
        // it is — the same promise the picture makes along its bottom. Checked
        // ahead of everything else, and before the pause gate, so the very
        // press meant to dismiss it is the one that does. When no screen is up
        // this is a lock and a `None`, costing nothing.
        if matches!(
            event_type,
            CGEventType::KeyUp | CGEventType::LeftMouseDown
        ) {
            super::page::note_input();
        }

        // Esc puts the bubble away. Ahead of the pause too: the pointer
        // resting on the bubble is the likeliest moment to want it gone.
        if matches!(event_type, CGEventType::KeyUp)
            && event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) == KEYCODE_ESCAPE
        {
            crate::platform::escape_pressed();
            return CallbackResult::Keep;
        }

        if PAUSED.load(Ordering::Relaxed) {
            crate::trace!("event ignored: pointer is over the bubble");
            return CallbackResult::Keep;
        }

        match event_type {
            CGEventType::LeftMouseDown => {
                let p = event.location();
                crate::trace!("mouse-down at ({:.0}, {:.0})", p.x, p.y);
                // Sampled here because a copy-on-select interface writes the
                // pasteboard at mouse-up; by the time the capture runs there is
                // no longer a "before" to compare against.
                *press.lock().unwrap() = Some((
                    (p.x, p.y),
                    capture::pasteboard_change_count(),
                    event.get_flags(),
                ));
            }
            CGEventType::LeftMouseUp => {
                let p = event.location();
                let pressed = press.lock().unwrap().take();
                let dragged = pressed
                    .map(|((x, y), _, _)| {
                        ((p.x - x).powi(2) + (p.y - y).powi(2)).sqrt() > DRAG_THRESHOLD
                    })
                    .unwrap_or(false);
                // Click state 2 is a double-click (word), 3 a triple-click
                // (paragraph); both select without any drag.
                let multi_click =
                    event.get_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE) >= 2;

                crate::trace!(
                    "mouse-up  drag={} multi_click={} -> {}",
                    if dragged { "yes" } else { "no " },
                    multi_click,
                    if dragged || multi_click {
                        "TRIGGER"
                    } else {
                        "ignored"
                    },
                );
                // Either end of the gesture counts: the key may be taken
                // before the button goes down or let go before it comes up,
                // and both are the same request.
                let key = trigger_key();
                let keyed = satisfies(key, event.get_flags())
                    || pressed.is_some_and(|(_, _, flags)| satisfies(key, flags));
                if !keyed {
                    crate::trace!("mouse-up  {} was not held -> ignored", key.label());
                } else if dragged || multi_click {
                    on_trigger(Trigger {
                        at: Some((p.x, p.y)),
                        clipboard_before: pressed.map(|(_, count, _)| count),
                        on_text: true,
                    });
                }
            }
            CGEventType::KeyUp => {
                let flags = event.get_flags();
                let keycode = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE);
                // Asked for outright, so it is checked before the trigger
                // key and before the selection gestures: it has nothing to
                // do with whatever happens to be selected.
                if is_region_key(keycode, flags) {
                    crate::trace!("key-up    keycode={keycode} -> read the screen");
                    if let Some(ask) = ON_REGION.get() {
                        ask.lock().unwrap()();
                    }
                    return CallbackResult::Keep;
                }
                if is_page_key(keycode, flags) {
                    crate::trace!("key-up    keycode={keycode} -> translate the screen");
                    if let Some(ask) = ON_PAGE.get() {
                        ask.lock().unwrap()();
                    }
                    return CallbackResult::Keep;
                }
                let shift_select = flags.contains(CGEventFlags::CGEventFlagShift)
                    && NAVIGATION_KEYS.contains(&keycode);
                let select_all =
                    flags.contains(CGEventFlags::CGEventFlagCommand) && keycode == KEYCODE_A;

                if (shift_select || select_all) && satisfies(trigger_key(), flags) {
                    crate::trace!("key-up    keycode={keycode} -> TRIGGER");
                    let p = event.location();
                    on_trigger(Trigger {
                        at: Some((p.x, p.y)),
                        clipboard_before: None,
                        on_text: true,
                    });
                }
            }
            _ => {}
        }

        CallbackResult::Keep
    };

    // The tap cannot be created until this binary is ticked in Accessibility,
    // and that tick can arrive at any time — from the system's own dialog, or
    // minutes later from the button in the window. Waiting for it here is what
    // makes the permission take effect where it is granted instead of on the
    // next launch, which is the step people miss: they turn it on, nothing
    // happens, and they conclude the app is broken.
    if !capture::trusted() {
        crate::trace!("waiting for Accessibility permission before installing the tap");
        while !capture::trusted() {
            std::thread::sleep(TRUST_POLL);
        }
        crate::trace!("Accessibility granted");
    }

    crate::trace!("installing event tap...");
    // Built by hand rather than with `with_enabled`, which keeps the tap to
    // itself: the callback needs the port to re-enable the tap above.
    //
    // SAFETY: `new_unchecked` requires the callback to run only on the thread
    // the tap is installed on, and the tap to outlive its use. Both hold — the
    // run loop below is this thread's, and `tap` owns the callback until this
    // function returns, which only happens once that run loop stops.
    let tap = unsafe {
        CGEventTap::new_unchecked(
            CGEventTapLocation::Session,
            CGEventTapPlacement::HeadInsertEventTap,
            // Listen-only: we never modify or swallow the user's events, which
            // also means a slow callback can never stall their typing.
            CGEventTapOptions::ListenOnly,
            vec![
                CGEventType::LeftMouseDown,
                CGEventType::LeftMouseUp,
                CGEventType::KeyUp,
            ],
            callback,
        )
    };

    let Ok(tap) = tap else {
        eprintln!("bubbleTranslate: could not install the event tap.");
        return;
    };

    let Ok(source) = tap.mach_port().create_runloop_source(0) else {
        eprintln!("bubbleTranslate: could not attach the event tap to the run loop.");
        return;
    };
    CFRunLoop::get_current().add_source(&source, unsafe { kCFRunLoopCommonModes });
    TAP_PORT.with(|port| port.set(tap.mach_port().as_concrete_TypeRef()));
    tap.enable();
    crate::trace!("event tap installed");
    CFRunLoop::run_current();
}
