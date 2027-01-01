//! In front of winit where Windows' messages for the window come in.
//!
//! Windows puts the screen together at a beat of its own, from the window as it is then and what was last drawn in it. It waits
//! for a new picture only where the window grows by three pixels or more. A smaller window shows at once, with the old picture
//! cut off at its lower and right edge, and what lies along there (the snow of `season`) is gone until the new one is in. So
//! while an edge is dragged
//! - a size is taken right after a beat, which leaves the most time for its picture until the next,
//! - and the picture for a smaller size is drawn before the window takes that size (see `coming`), where that helps (see
//!   `gpu_world::frames`).
//!
//! It also keeps frames in step with the screen where they are shown as they come. That wait comes after a frame, so the next
//! is drawn with where the mouse is then. And it hears when the screens go off (see `dark`), and when Windows is about to shut down
//! (see `loses`).

use std::cell::{Cell, RefCell};
use std::mem::{ManuallyDrop, transmute};
use std::ptr::{null, null_mut};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput};
use windows_sys::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_VISIBLE_FRAME_BORDER_THICKNESS, DwmFlush, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW, HMONITOR, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW,
    MonitorFromWindow,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows_sys::Win32::System::Power::{POWERBROADCAST_SETTING, RegisterPowerSettingNotification};
use windows_sys::Win32::System::SystemServices::GUID_SESSION_DISPLAY_STATUS;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DEVICE_NOTIFY_WINDOW_HANDLE, ENDSESSION_CRITICAL, GWLP_WNDPROC, GetWindowLongPtrW, GetWindowRect, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx,
    PBT_POWERSETTINGCHANGE, PostMessageW, QS_INPUT, QS_SENDMESSAGE, SWP_NOSIZE, SetWindowLongPtrW, WINDOWPOS, WM_CLOSE, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_PAINT,
    WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_SIZE, WM_WINDOWPOSCHANGING, WNDPROC,
};

/// Who took the window's messages before.
static BEFORE: AtomicIsize = AtomicIsize::new(0);
/// Whether each frame is to wait here for the screen.
static WAITS: AtomicBool = AtomicBool::new(false);
/// Whether a smaller size is drawn before the window takes it.
static AHEAD: AtomicBool = AtomicBool::new(false);
/// Whether the window is being resized or moved.
static MOVING: AtomicBool = AtomicBool::new(false);
/// Whether something would be lost if the app ended now.
static LOSES: AtomicBool = AtomicBool::new(false);
/// How many rows of pixels Windows' outline covers at the window's edges.
static OUTLINE: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// The size the window is about to take.
    static COMING: Cell<Option<[u32; 2]>> = const { Cell::new(None) };
    /// When the last beat was waited for.
    static BEAT: Cell<Option<Instant>> = const { Cell::new(None) };
    /// The screen of the last frame. (Not given back at the program's end: Windows has put its graphics library away by then,
    /// and that would be a crash.)
    static SCREEN: RefCell<ManuallyDrop<Option<Screen>>> = const { RefCell::new(ManuallyDrop::new(None)) };
    /// When the last wait for it was over.
    static LAST: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Whether the screens are off.
    static DARK: Cell<bool> = const { Cell::new(false) };
}

/// Whether the window is being resized or moved by hand.
pub fn moving() -> bool {
    MOVING.load(Relaxed)
}

/// How many rows of pixels at the window's lower edge show only for moments: Windows' outline lies over them, but while an
/// edge is dragged the window can be a step ahead of it.
pub fn uncovered() -> u32 {
    if moving() { OUTLINE.load(Relaxed) } else { 0 }
}

/// The size a frame drawn now is for, in pixels, where it is not the window's own: the smaller one it is about to take.
/// (A side that grows stays as it is: there is nothing to draw on past it yet.)
pub fn coming() -> Option<[u32; 2]> {
    COMING.get()
}

/// Whether the screens are off (they sleep): what only moves to be looked at stands still then. (Some screens drop out and come
/// back every few seconds as they sleep. A frame drawn in that very moment can end the program: winit asks for the size of the
/// window's screen, and does not take it that there is none.)
pub fn dark() -> bool {
    DARK.get()
}

/// Says whether something would be lost if the app ended now. Windows then waits with shutting down.
pub fn loses(something: bool) {
    LOSES.store(something, Relaxed);
}

/// Comes in front of what takes the window's messages now. `waits`: whether each frame is to wait here for the screen.
/// `ahead`: whether a smaller size is drawn before the window takes it.
pub fn start(window: &impl HasWindowHandle, waits: bool, ahead: bool) {
    let Ok(RawWindowHandle::Win32(w)) = window.window_handle().map(|h| h.as_raw()) else { return };
    let window = w.hwnd.get() as HWND;
    WAITS.store(waits, Relaxed);
    AHEAD.store(ahead, Relaxed);
    // SAFETY: the app's own window, on its own thread; `messages` is a function of the program, there until its end.
    unsafe {
        let before = GetWindowLongPtrW(window, GWLP_WNDPROC) as isize;
        let ours = messages as *const () as isize;
        if before != 0 && before != ours {
            BEFORE.store(before, Relaxed);
            SetWindowLongPtrW(window, GWLP_WNDPROC, ours as _);
            // (Windows says at once whether the screens are on, and then each time that changes.)
            RegisterPowerSettingNotification(window, &GUID_SESSION_DISPLAY_STATUS, DEVICE_NOTIFY_WINDOW_HANDLE);
        }
    }
}

unsafe extern "system" fn messages(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: a message to the window, for the one who would have got it (0 is nobody: see `start`).
    let pass = |message, w, l| unsafe { CallWindowProcW(transmute::<isize, WNDPROC>(BEFORE.load(Relaxed)), window, message, w, l) };
    // Windows is about to shut down, or the user to sign out: what is not saved is asked about first, as when the window is closed.
    // (Meanwhile Windows says what it waits for, and can be told to go on all the same. A shutdown that cannot wait is let be.)
    if message == WM_QUERYENDSESSION && LOSES.load(Relaxed) && l as u32 & ENDSESSION_CRITICAL == 0 {
        // SAFETY: a message to the app's own window.
        unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
        return 0;
    }
    let result = pass(message, w, l);
    match message {
        WM_ENTERSIZEMOVE => {
            let mut outline = 0u32;
            // SAFETY: a question about the app's own window, with room for the answer. (Only Windows 11 draws one, and knows it.)
            let known = unsafe { DwmGetWindowAttribute(window, DWMWA_VISIBLE_FRAME_BORDER_THICKNESS as u32, (&raw mut outline).cast(), 4) } == 0;
            OUTLINE.store(if known { outline } else { 0 }, Relaxed);
            MOVING.store(true, Relaxed);
        }
        WM_EXITSIZEMOVE => MOVING.store(false, Relaxed),
        WM_WINDOWPOSCHANGING if moving() => {
            let mut now = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            // SAFETY: this message brings where the window is about to go; and a question about where it is.
            let next = unsafe {
                GetWindowRect(window, &mut now);
                &*(l as *const WINDOWPOS)
            };
            let (wider, higher) = (next.cx - (now.right - now.left), next.cy - (now.bottom - now.top));
            if next.flags & SWP_NOSIZE == 0 && (wider, higher) != (0, 0) {
                // (Not where one has just been waited for, after the size before.)
                if BEAT.get().is_none_or(|b| b.elapsed() > Duration::from_millis(1)) {
                    beat();
                }
                if AHEAD.load(Relaxed) && (wider < 0 || higher < 0) {
                    // (The window has no frame of its own: its size is that of what is drawn.)
                    COMING.set(Some([next.cx.min(now.right - now.left).max(1) as u32, next.cy.min(now.bottom - now.top).max(1) as u32]));
                    pass(WM_PAINT, 0, 0);
                    COMING.set(None);
                }
            }
        }
        // (The frame for a new size has been drawn. The mouse is looked at next, so not before the beat.)
        WM_SIZE if moving() => beat(),
        // (Every other frame is drawn in this.)
        WM_PAINT if WAITS.load(Relaxed) => wait(window),
        WM_POWERBROADCAST if w == PBT_POWERSETTINGCHANGE as usize => {
            // SAFETY: a setting comes with this message: the only one asked for, a number that is 0 where the screens are off.
            let dark = unsafe { &*(l as *const POWERBROADCAST_SETTING) }.Data[0] == 0;
            if DARK.replace(dark) && !dark {
                // (Drawn again, and with that what stood still goes on.)
                // SAFETY: the app's own window.
                unsafe { InvalidateRect(window, null(), 0) };
            }
        }
        _ => {}
    }
    result
}

/// Waits for the next time Windows puts the screen together.
fn beat() {
    type Clock = unsafe extern "system" fn(u32, *const HANDLE, u32) -> u32;
    /// (Only Windows 11 has it, so it is looked for as the app runs.)
    static CLOCK: LazyLock<Option<Clock>> = LazyLock::new(|| {
        // SAFETY: Windows' own library out of Windows' own folder, and a function that is of this type by its name.
        unsafe {
            let library = LoadLibraryExW(windows_sys::w!("dcomp.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            GetProcAddress(library, windows_sys::s!("DCompositionWaitForCompositorClock")).map(|f| transmute::<unsafe extern "system" fn() -> isize, Clock>(f))
        }
    });
    match *CLOCK {
        // SAFETY: a wait with nothing else to wait for, and for no longer than 50 ms.
        Some(clock) => _ = unsafe { clock(0, null(), 50) },
        // SAFETY: a wait that is given nothing.
        None => _ = unsafe { DwmFlush() },
    }
    BEAT.set(Some(Instant::now()));
}

/// The screen the window is on.
struct Screen {
    monitor: HMONITOR,
    /// How long it shows a picture.
    each: Duration,
    /// What to wait for. Without it (another computer's screen, one just switched) the time is slept.
    output: Option<IDXGIOutput>,
    looked: Instant,
}

impl Screen {
    fn of(monitor: HMONITOR) -> Self {
        // SAFETY: documented calls that fill in what they are given, its size set as they ask.
        let rate = unsafe {
            let (mut info, mut mode): (MONITORINFOEXW, DEVMODEW) = std::mem::zeroed();
            (info.monitorInfo.cbSize, mode.dmSize) = (size_of::<MONITORINFOEXW>() as u32, size_of::<DEVMODEW>() as u16);
            let named = GetMonitorInfoW(monitor, (&raw mut info).cast()) != 0;
            if named && EnumDisplaySettingsW(info.szDevice.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) != 0 { mode.dmDisplayFrequency } else { 0 }
        };
        // SAFETY: documented calls, each with what the one before gave.
        let output = unsafe {
            CreateDXGIFactory1::<IDXGIFactory1>().ok().and_then(|f| {
                let cards = (0..).map_while(|i| f.EnumAdapters1(i).ok());
                let mut outputs = cards.flat_map(|c| (0..).map_while(move |i| c.EnumOutputs(i).ok()));
                outputs.find(|o| o.GetDesc().is_ok_and(|d| d.Monitor.0 == monitor))
            })
        };
        // (0 and 1 are said where it is not known.)
        let rate = if rate > 1 { rate.min(1000) } else { 60 };
        Screen { monitor, each: Duration::from_secs(1) / rate, output, looked: Instant::now() }
    }
}

/// After a frame: until the screen is done with the picture it shows. Not at all after one that took as long as that by
/// itself (nor after the first since a pause), and while the window is moved only until the mouse moves on.
fn wait(window: HWND) {
    SCREEN.with(|s| {
        let Ok(mut screen) = s.try_borrow_mut() else { return };
        // SAFETY: a question about the app's own window.
        let monitor = unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) };
        if screen.as_ref().is_none_or(|s| s.monitor != monitor || (s.output.is_none() && s.looked.elapsed().as_secs() >= 5)) {
            **screen = Some(Screen::of(monitor));
        }
        let Some(screen) = screen.as_mut() else { return };
        let now = Instant::now();
        let left = LAST.get().map_or(Duration::ZERO, |last| (last + screen.each).saturating_duration_since(now));
        if left >= Duration::from_millis(1) {
            if moving() {
                // SAFETY: a wait for time or for messages, with nothing else to wait for.
                unsafe { MsgWaitForMultipleObjectsEx(0, null(), left.as_millis() as u32, QS_INPUT | QS_SENDMESSAGE, MWMO_INPUTAVAILABLE) };
            } else {
                // SAFETY: a wait for the output's next picture.
                let waited = screen.output.as_ref().is_some_and(|o| unsafe { o.WaitForVBlank() }.is_ok());
                if !waited {
                    (screen.output, screen.looked) = (None, now);
                }
                // (A screen that is off does not wait.)
                if now.elapsed() < Duration::from_millis(1) {
                    std::thread::sleep(left.saturating_sub(now.elapsed()));
                }
            }
        }
        LAST.set(Some(Instant::now()));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;
    use raw_window_handle::{HandleError, Win32WindowHandle, WindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, MSG, PM_REMOVE, PeekMessageW, SendMessageW, WS_POPUP};

    struct Window(HWND);

    impl HasWindowHandle for Window {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let handle = Win32WindowHandle::new(std::num::NonZeroIsize::new(self.0 as isize).ok_or(HandleError::Unavailable)?);
            // SAFETY: the window is there as long as the test asks for it.
            Ok(unsafe { WindowHandle::borrow_raw(handle.into()) })
        }
    }

    /// Windows tells the window when the screens go off and come on, and nothing moves without end in between.
    #[test]
    fn a_window_hears_of_the_screens() {
        let ctx = egui::Context::default();
        let frame = || ctx.run(Default::default(), |ctx| crate::motion::go_on(ctx, Duration::from_millis(50)));
        // (egui asks for its first frames itself.)
        (0..3).for_each(|_| drop(frame()));
        // SAFETY: a window of Windows' own kind that is never shown, and the message Windows sends, with what comes with it.
        unsafe {
            let window = CreateWindowExW(0, windows_sys::w!("STATIC"), null(), WS_POPUP, 0, 0, 10, 10, null_mut(), null_mut(), null_mut(), null());
            start(&Window(window), false, false);
            // (Off is 0, on 1, and dimmed 2.)
            let after = [1, 0, 0, 2, 0, 1].map(|screens| {
                let setting = POWERBROADCAST_SETTING { PowerSetting: GUID_SESSION_DISPLAY_STATUS, DataLength: 4, Data: [screens] };
                SendMessageW(window, WM_POWERBROADCAST, PBT_POWERSETTINGCHANGE as usize, &raw const setting as isize);
                (dark(), frame().viewport_output[&egui::ViewportId::ROOT].repaint_delay < Duration::MAX)
            });
            let (on, off) = ((false, true), (true, false));
            assert_eq!(after, [on, off, off, on, off, on]);
            DestroyWindow(window);
        }
    }

    /// Windows asks before it shuts down. While something would be lost it is told to wait, and the window is asked to close.
    #[test]
    fn a_shutdown_waits_for_what_is_not_saved() {
        // SAFETY: as above, and a look at that window's own messages.
        unsafe {
            let window = CreateWindowExW(0, windows_sys::w!("STATIC"), null(), WS_POPUP, 0, 0, 10, 10, null_mut(), null_mut(), null_mut(), null());
            start(&Window(window), false, false);
            let after = [(false, 0), (true, 0), (true, ENDSESSION_CRITICAL), (false, 0)].map(|(something, how)| {
                loses(something);
                let goes_on = SendMessageW(window, WM_QUERYENDSESSION, 0, how as isize) != 0;
                let mut message: MSG = std::mem::zeroed();
                (goes_on, PeekMessageW(&mut message, window, WM_CLOSE, WM_CLOSE, PM_REMOVE) != 0)
            });
            assert_eq!(after, [(true, false), (false, true), (true, false), (true, false)]);
            DestroyWindow(window);
        }
    }
}
