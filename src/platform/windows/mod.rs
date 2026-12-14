//! Windows: one binary, one windowing system, and a selection that has to be
//! asked for rather than watched.
//!
//! Three facts shape everything below.
//!
//! **Selections.** Windows has no primary selection and no notion of a
//! selection published to the desktop: what is highlighted belongs to the
//! application that drew it, and stays there. So there is nothing to watch.
//! Text is *asked for* at the moment a gesture ends — over UI Automation where
//! the application answers, and over a synthetic Ctrl+C where it does not.
//! See [`capture`].
//!
//! **The pointer and the gesture.** Both are freely readable. A low-level hook
//! sees every mouse button and every key on the system, and `GetCursorPos`
//! answers at any time, from any thread, with no permission attached. That
//! makes the filtering in [`monitor`] exact, unlike the Wayland side where the
//! quiet after a selection is the only evidence there is.
//!
//! **The window.** A toplevel may place itself wherever it likes, so the
//! bubble simply goes to the cursor. The one thing that has to be asked for is
//! the promise never to take focus — `WS_EX_NOACTIVATE`, set in
//! [`mark_as_notification`] — without which clicking the bubble's copy button
//! would pull the foreground away from whatever is being read.

pub mod capture;
pub mod monitor;
pub mod ocr;
pub mod overlay;
pub mod shell;
pub mod speech;
pub mod still;

use std::sync::atomic::{AtomicIsize, Ordering};

use eframe::egui;

use ::windows::Win32::Foundation::{HWND, POINT, RECT};
use ::windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateRoundRectRgn, GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromPoint, SetWindowRgn,
};
use ::windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use ::windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use ::windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
use ::windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetClientRect, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW,
    GetWindowRect, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SetWindowLongPtrW, SetWindowPos, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

/// The bubble's window, once the toolkit has made one.
static BUBBLE: AtomicIsize = AtomicIsize::new(0);

fn bubble() -> Option<HWND> {
    match BUBBLE.load(Ordering::SeqCst) {
        0 => None,
        handle => Some(HWND(handle as *mut std::ffi::c_void)),
    }
}

/// Where the pointer is, in physical pixels on the virtual desktop.
///
/// Only the hotkey path asks: a selection's trigger carries its own anchor,
/// taken at the moment the gesture ended, and this is for the case where there
/// was no gesture to take one from.
pub fn cursor_position() -> Option<(f64, f64)> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) }.ok()?;
    Some((point.x as f64, point.y as f64))
}

/// How many of the toolkit's points one pixel is worth.
///
/// The two differ on any display that is not at 100%, and rather than
/// predicting the factor from a DPI — there are three of those on Windows and
/// they do not always agree — it is measured: the same monitor, described in
/// both units, is the whole conversion.
///
/// The monitor is the one the pointer is on; the points come from the one the
/// bubble is on. Those are the same monitor in every case but one, a layout
/// that mixes scalings, where the bubble can land off by the difference until
/// it has been shown once on the new display.
fn points_per_pixel(at: (f64, f64), monitor_points: Option<egui::Vec2>) -> f64 {
    let Some(points) = monitor_points else {
        return 1.0;
    };
    let Some(pixels) = monitor_size(at) else {
        return 1.0;
    };
    if pixels.0 <= 0.0 || points.x <= 0.0 {
        return 1.0;
    }
    f64::from(points.x) / pixels.0
}

/// The monitor containing a point, in physical pixels on the virtual desktop.
///
/// The whole rectangle rather than only its size, because where a monitor
/// *is* matters as much as how big it is once there is more than one of them:
/// a second display above or left of the primary has negative coordinates,
/// and an edge test against a bare width would put the bubble on the wrong
/// screen.
fn monitor_rect(at: (f64, f64)) -> Option<RECT> {
    let point = POINT {
        x: at.0 as i32,
        y: at.1 as i32,
    };
    let monitor: HMONITOR = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetMonitorInfoW(monitor, &mut info) }
        .as_bool()
        .then_some(info.rcMonitor)
}

/// The size in physical pixels of the monitor containing a point.
fn monitor_size(at: (f64, f64)) -> Option<(f64, f64)> {
    let RECT {
        left,
        top,
        right,
        bottom,
    } = monitor_rect(at)?;
    Some(((right - left) as f64, (bottom - top) as f64))
}

/// Converts a pointer position into the toolkit's points.
pub fn to_points(at: (f64, f64), monitor_points: Option<egui::Vec2>) -> (f64, f64) {
    let scale = points_per_pixel(at, monitor_points);
    (at.0 * scale, at.1 * scale)
}

/// Whether the pointer is inside `rect`, which is in points.
///
/// Asked of the system rather than of egui because the bubble never takes
/// focus, and a window that is never activated is not reliably told the
/// pointer left it — egui's own pointer state can latch on the first crossing
/// and never clear, which would pause the selection monitor for good and stop
/// the bubble ever hiding itself. The question costs one syscall here, so
/// unlike the Linux side it needs no throttling.
pub fn pointer_over(rect: egui::Rect, monitor_points: Option<egui::Vec2>) -> Option<bool> {
    let at = cursor_position()?;
    let (x, y) = to_points(at, monitor_points);
    Some(rect.contains(egui::pos2(x as f32, y as f32)))
}

/// Reads text out of a rectangle the user draws on the screen.
///
/// The whole gesture, start to finish: the dimmed screen goes up, the user
/// drags, and what was under the rectangle comes back as text. `None` when
/// they cancelled, when the rectangle held nothing readable, or when no
/// recognition language is installed — all three are "nothing happened", and
/// none of them is worth a bubble saying so.
pub fn read_screen_region() -> Option<crate::platform::ScreenRead> {
    // Asked before the screen dims rather than after the rectangle is drawn.
    // A machine with no recognition language installed can never answer, and
    // dimming the desktop, taking the pointer and making the user draw a
    // rectangle before admitting that is a worse way to say nothing happened.
    crate::trace!("region    asked to read the screen");

    // Claude reads the picture itself, so a machine with no recognition
    // language can still be answered when it is set up.
    let picture_wanted = crate::picture::wanted();
    if !ocr::available() && !picture_wanted {
        crate::trace!(
            "ocr       no recognition language installed; installed: {:?}",
            ocr::languages()
        );
        return None;
    }

    let region = overlay::select_region()?;
    let picture = if picture_wanted {
        ocr::picture(region)
    } else {
        None
    };
    let text = ocr::recognize(region);
    let text = if picture.is_some() {
        text.unwrap_or_default()
    } else {
        text?
    };

    // Whitespace is what a rectangle drawn over a photograph comes back as.
    if text.trim().is_empty() && picture.is_none() {
        crate::trace!("ocr       nothing readable in the region");
        return None;
    }

    Some(crate::platform::ScreenRead {
        capture: crate::platform::Capture {
            text,
            via: crate::platform::CaptureSource::Ocr,
            context: None,
        },
        at: bubble_anchor(region),
        picture,
    })
}

/// Registers the callback for Ctrl+Shift+E.
pub fn on_screen_region_request(ask: impl Fn() + Send + 'static) {
    monitor::on_region_request(ask);
}

/// How far below the region the bubble sits, in physical pixels.
const REGION_GAP: f64 = 12.0;

/// How much room under the region counts as enough to put the bubble there,
/// in physical pixels.
///
/// The bubble's smallest useful height is 60 of the toolkit's points, and a
/// display at 200% makes that 120 pixels — so this is that worst case rather
/// than a measurement. Being wrong here is cosmetic: the bubble lands a
/// little high or a little low, never off the screen, because the toolkit
/// clamps it to the display in either case.
const REGION_MIN_ROOM: f64 = 120.0;

/// How far inside the region the bubble sits when it has to go on top of it.
const REGION_INSET: f64 = 16.0;

/// Where the bubble goes for a region that was just read.
///
/// Outside it, underneath, so the rectangle the user drew stays visible next
/// to the translation of it — which is the whole point when what was read is
/// a picture and they want to compare the two.
///
/// A region tall enough to leave no room underneath is one that fills the
/// screen, and there is nowhere outside it left to go. Then the bubble goes
/// *on* it, inset from the corner so it sits inside rather than straddling
/// the edge. Covering part of what was read is the lesser loss: the reading
/// has already happened.
fn bubble_anchor(region: ocr::Region) -> Option<(f64, f64)> {
    let below = (
        f64::from(region.x),
        f64::from(region.y) + f64::from(region.height) + REGION_GAP,
    );

    let Some(monitor) = monitor_rect((f64::from(region.x), f64::from(region.y))) else {
        return Some(below);
    };

    if below.1 + REGION_MIN_ROOM <= f64::from(monitor.bottom) {
        return Some(below);
    }

    crate::trace!("bubble    no room under the region; placing it on top");
    Some((
        f64::from(region.x) + REGION_INSET,
        f64::from(region.y) + REGION_INSET,
    ))
}

/// The screen, photographed for translating all of it.
pub struct PageShot {
    frame: ocr::Frame,
    /// Where the photograph's top-left corner is on the virtual desktop, so
    /// the still goes back exactly where it was taken from.
    at: (i32, i32),
    /// How many of the photograph's pixels make one of the toolkit's points:
    /// 2 on a display at 200%. Only the note along the bottom needs it, which
    /// has to come out the same size to the eye on every display.
    scale: f32,
}

/// Photographs the screen the pointer is on, for translating all of it.
///
/// One screen rather than the whole virtual desktop, which is what the Linux
/// side does too and for the better of two reasons: a translation of the
/// monitor you are not looking at is no use, and three 4K displays side by
/// side are wider than the recognition engine will accept a picture being.
///
/// Separate from reading it so the bubble that says "working" can come up in
/// between: taken afterwards, the bubble would be in the photograph, and then
/// painted over by its own translation.
pub fn capture_page() -> Option<PageShot> {
    crate::trace!("page      asked to translate the screen");
    if !ocr::page_readable() {
        crate::trace!(
            "ocr       no recognition language installed and no Vision key; installed: {:?}",
            ocr::languages()
        );
        return None;
    }

    let at = cursor_position().unwrap_or((0.0, 0.0));
    let RECT {
        left,
        top,
        right,
        bottom,
    } = monitor_rect(at)?;
    let region = ocr::Region {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    };
    let frame = ocr::grab_frame(region)?;
    crate::trace!(
        "page      photographed {}x{} at ({left}, {top})",
        frame.width,
        frame.height
    );
    Some(PageShot {
        frame,
        at: (left, top),
        scale: monitor_scale(at),
    })
}

/// Every paragraph on the photographed screen, and where it is.
/// The photograph, ready for Claude to read; see [`crate::picture`].
pub fn page_picture(shot: &PageShot) -> Option<Vec<u8>> {
    crate::picture::encode(shot.frame.width, shot.frame.height, &shot.frame.bgrx)
}

pub fn read_page(shot: &PageShot) -> Vec<crate::page::Block> {
    let lines = ocr::recognize_lines(&shot.frame, f64::from(shot.scale)).unwrap_or_default();
    let pixels = crate::page::Pixels {
        width: shot.frame.width,
        height: shot.frame.height,
        bgrx: &shot.frame.bgrx,
    };
    if crate::trace::enabled() {
        for line in &lines {
            crate::trace!("page      read {:?} {:?}", line.rect, line.text);
        }
    }
    let fonts = crate::page::fonts();
    // A line the reader handed back as two halves is put back together
    // first; see [`crate::page::join_split_lines`].
    let lines = crate::page::join_split_lines(lines)
        .into_iter()
        .map(|line| pixels.tighten(line))
        .filter(|line| pixels.replaceable(fonts, line))
        .collect();
    crate::page::paragraphs(lines, |rect| pixels.column_edge(rect))
}

/// Paints the translations over the photograph and shows it in place of the
/// screen until a key or a click puts it away. Blocks until then.
pub fn show_page(shot: PageShot, updates: std::sync::mpsc::Receiver<crate::platform::PageUpdate>) {
    let PageShot { frame, at, scale } = shot;
    let paint = move |translated: &[(crate::page::Block, String)], note: &str| {
        let mut copy = ocr::Frame {
            width: frame.width,
            height: frame.height,
            bgrx: frame.bgrx.clone(),
        };
        let fonts = crate::page::fonts();
        let mut canvas = crate::page::Canvas {
            width: copy.width,
            height: copy.height,
            bgrx: &mut copy.bgrx,
        };
        let started = std::time::Instant::now();
        canvas.draw_page(fonts, translated);
        crate::trace!("page      painted {} in {:?}", translated.len(), started.elapsed());
        canvas.note(fonts, note, scale);
        copy
    };
    crate::platform::run_page(
        updates,
        paint,
        |first| still::show(first, at),
        still::replace,
        still::close,
    );
}

/// How many physical pixels make one of the toolkit's points on the display a
/// point is on. 1.0 when Windows will not say.
fn monitor_scale(at: (f64, f64)) -> f32 {
    let point = POINT {
        x: at.0 as i32,
        y: at.1 as i32,
    };
    // SAFETY: both calls take a copy of the point and write into locals;
    // `MonitorFromPoint` always answers with a monitor, given
    // `MONITOR_DEFAULTTONEAREST`.
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let (mut x, mut y) = (0u32, 0u32);
        match GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) {
            Ok(()) if x > 0 => x as f32 / 96.0,
            _ => 1.0,
        }
    }
}

/// Registers the callback for Ctrl+Shift+F.
pub fn on_screen_page_request(ask: impl Fn() + Send + 'static) {
    monitor::on_page_request(ask);
}

/// What the screen reader on this machine can and cannot read.
///
/// Windows said nothing about this until now, and it is the one place Windows
/// is meaningfully poorer than macOS: recognition languages arrive as separate
/// optional features, a fresh install often has only the one it was installed
/// in, and the engine asked for a language it has no pack for does not refuse
/// — it guesses, confidently and wrongly. Somebody reading a Turkish page on
/// an English install therefore saw most of it come back untranslated with
/// nothing said about why. The window can now say it.
pub fn screen_reading(source_lang: &str) -> Option<crate::platform::ScreenReading> {
    let languages = ocr::languages();
    Some(crate::platform::ScreenReading {
        // The pack for the language being read, when there is not one. The
        // name rather than the code, because this is read by a person.
        missing_pack: match ocr::source_language_installed() {
            Some(false) => {
                let base = source_lang.split('-').next().unwrap_or(source_lang);
                crate::config::LANGUAGES
                    .iter()
                    .find(|(code, _)| *code == base)
                    .map(|(_, name)| *name)
            }
            _ => None,
        },
        languages,
        // Nothing is ever fetched here: the reader is part of Windows.
        builtin: crate::platform::BuiltinReader::Ready,
        install: None,
        // Both keys are read by a hook in this process, and a registered
        // hotkey behind it; there is no session that swallows them.
        key_heard: true,
    })
}

/// The zoom that makes the app's text match the rest of the desktop.
///
/// `None`: Windows tells the toolkit the scaling of the display the window is
/// on, per monitor and as it changes, and the toolkit already applies it.
/// There is no second opinion here to reconcile, as there is under XWayland.
pub fn preferred_zoom(_native_pixels_per_point: f32) -> Option<f32> {
    None
}

/// Declares the bubble a window that is never activated and never listed.
///
/// `WS_EX_NOACTIVATE` is the one that matters: without it, clicking the
/// bubble's copy button takes the foreground away from the application being
/// read, which on a text field means losing the selection the user is still
/// working with. `WS_EX_TOOLWINDOW` keeps it out of Alt-Tab, where a
/// borderless 320-pixel popup has no business appearing.
///
/// Best effort by nature; what it costs when it fails is a focus steal, not a
/// broken translator.
pub fn mark_as_notification(window: isize) {
    BUBBLE.store(window, Ordering::SeqCst);
    shell::remember_bubble(window);

    let window = HWND(window as *mut std::ffi::c_void);
    unsafe {
        let style = GetWindowLongPtrW(window, GWL_EXSTYLE);
        let wanted = style | (WS_EX_NOACTIVATE.0 as isize) | (WS_EX_TOOLWINDOW.0 as isize);
        if style != wanted {
            SetWindowLongPtrW(window, GWL_EXSTYLE, wanted);
            // An extended style is only read at certain moments; this is what
            // makes Windows notice one that changed after the fact.
            let _ = SetWindowPos(
                window,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
    crate::trace!("bubble marked no-activate");
}

/// The corner radius the bubble's card is drawn with, in points. The window
/// underneath is cut to the same curve, so the two edges are one edge.
const BUBBLE_RADIUS: i32 = 10;

/// The size the window was last cut to, so the cut is made once per size
/// rather than once per frame.
static SHAPED: AtomicIsize = AtomicIsize::new(0);

/// Where the bubble's contents start inside its window, in device pixels.
///
/// Zero on a window with no frame. The bubble's window has one — see
/// [`shape_bubble`] — so this is the title bar and the border that the frame
/// puts between the window's own top-left corner and the first pixel the app
/// gets to paint.
fn frame_inset(window: HWND) -> (i32, i32) {
    let mut outer = RECT::default();
    if unsafe { GetWindowRect(window, &mut outer) }.is_err() {
        return (0, 0);
    }
    let mut origin = POINT::default();
    if !unsafe { ClientToScreen(window, &mut origin) }.as_bool() {
        return (0, 0);
    }
    (origin.x - outer.left, origin.y - outer.top)
}

/// How far the bubble's window has to be placed above and left of where the
/// bubble itself should appear, in the toolkit's points.
///
/// The toolkit positions the *window*; what the user sees is the client area
/// inside it, which on Windows starts a title bar further down. Subtracting
/// this puts the visible bubble where the cursor is rather than a frame's
/// width away from it.
pub fn frame_offset() -> (f32, f32) {
    let Some(window) = bubble() else {
        return (0.0, 0.0);
    };
    let (x, y) = frame_inset(window);
    let dpi = unsafe { GetDpiForWindow(window) };
    let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
    (x as f32 / scale, y as f32 / scale)
}

/// Cuts the bubble's window down to the card drawn inside it.
///
/// Two things at once, and they are the same cut.
///
/// The card is a rounded rectangle painted on a square window, so without a
/// curve here the corners outside it are still the window, still opaque, and
/// still drawn — four little square ears where the desktop should be.
/// Transparency is the usual answer and it is not available here; see
/// [`crate::ui::TRANSPARENT_BUBBLE`].
///
/// And the window has a title bar, which is not something a bubble should
/// ever show. It has one because a window *without* one is, on this system,
/// liable never to be painted at all: the toolkit builds a borderless window
/// by keeping the frame and telling Windows the frame has no size, and where
/// the graphics stack does not follow that — a virtual machine, a remote
/// session, a driver that claims more than it does — what reaches the screen
/// is a black rectangle. That is what 0.2.7 shipped. So the bubble's window
/// is an ordinary framed one, which is always painted, and the frame is cut
/// away here instead of never being asked for.
///
/// Called every frame the bubble is on screen, because the bubble resizes to
/// fit whatever was translated; it costs a rectangle comparison on the frames
/// where nothing changed.
pub fn shape_bubble() {
    let Some(window) = bubble() else {
        return;
    };
    let mut client = RECT::default();
    if unsafe { GetClientRect(window, &mut client) }.is_err() {
        return;
    }
    let width = client.right - client.left;
    let height = client.bottom - client.top;
    if width <= 0 || height <= 0 {
        return;
    }
    let (inset_x, inset_y) = frame_inset(window);

    // Both sizes in one word: two edges have to match, and comparing them
    // together is what makes this a single atomic read on a quiet frame.
    let shape = ((width as isize) << 32) | (height as isize & 0xffff_ffff);
    if SHAPED.swap(shape, Ordering::Relaxed) == shape {
        return;
    }

    let dpi = unsafe { GetDpiForWindow(window) };
    let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
    // The region is measured in whole device pixels, relative to the window
    // rather than to the client area inside it, and its right and bottom
    // edges are exclusive — hence the inset on two sides and the extra pixel
    // on the other two.
    let diameter = (BUBBLE_RADIUS as f32 * scale * 2.0).round() as i32;
    let region = unsafe {
        CreateRoundRectRgn(
            inset_x,
            inset_y,
            inset_x + width + 1,
            inset_y + height + 1,
            diameter,
            diameter,
        )
    };
    if region.is_invalid() {
        return;
    }
    // The window takes ownership of the region here, so it must not be
    // deleted; the next call replaces it, and Windows frees the old one.
    unsafe { SetWindowRgn(window, Some(region), true) };
}

/// Keeps the bubble on the desktop the user is actually looking at.
///
/// Windows pins a window to the virtual desktop it was created on, and hiding
/// and showing it again does not change that. Since the bubble is created once
/// and shown many times, a user who switches desktops would otherwise see the
/// translator keep working, the trace keep saying it produced a bubble, and
/// nothing appear — because the bubble is sitting on the desktop the app
/// started on.
///
/// There is no public "show on all desktops" flag, so the bubble is moved
/// instead, to wherever the foreground window is. That window is by definition
/// on the desktop in front of the user.
///
/// Returns false only while the answer is "not yet", so the caller retries;
/// true once the bubble is where it belongs or once there is nothing left to
/// try.
pub fn keep_on_all_workspaces() -> bool {
    let Some(bubble) = bubble() else {
        return false;
    };
    let Some(manager) = virtual_desktops() else {
        return true;
    };
    unsafe {
        match manager.IsWindowOnCurrentVirtualDesktop(bubble) {
            Ok(on_current) if on_current.as_bool() => return true,
            Err(err) => {
                crate::trace!("virtual desktop: cannot say where the bubble is ({err})");
                return true;
            }
            _ => {}
        }

        // The foreground window is on the desktop in front of the user, which
        // is the only way to name that desktop through the public interface.
        let foreground = GetForegroundWindow();
        let Ok(desktop) = manager.GetWindowDesktopId(foreground) else {
            return true;
        };
        match manager.MoveWindowToDesktop(bubble, &desktop) {
            Ok(()) => crate::trace!("bubble moved to the current virtual desktop"),
            Err(err) => crate::trace!("virtual desktop: could not move the bubble ({err})"),
        }
    }
    true
}

/// The virtual desktop manager, built once per thread and kept.
fn virtual_desktops() -> Option<IVirtualDesktopManager> {
    thread_local! {
        static MANAGER: Option<IVirtualDesktopManager> = unsafe {
            // Apartment-threaded to match the toolkit, which has already
            // initialised this thread for drag and drop; the status is ignored
            // because "already initialised" is the expected answer and is not
            // a failure.
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL).ok()
        };
    }
    MANAGER.with(|manager| manager.clone())
}
