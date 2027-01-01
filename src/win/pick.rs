//! Which window is under a point, for "Find a window's process". It is worked out from the windows' order and their
//! places, which Windows itself keeps: nothing here sends a message to another program's window, so the window of a
//! program that hangs is found as quickly as any other. That is the one people look for with a task manager.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAK, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWINDOWATTRIBUTE, DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateRectRgn, DeleteObject, GetMonitorInfoW, GetWindowRgn, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow, PtInRegion, RGN_ERROR,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetLayeredWindowAttributes, GetWindowLongPtrW,
    GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, SetPropW,
    WINDOW_EX_STYLE, WINDOW_STYLE, WS_CAPTION, WS_EX_LAYERED, WS_EX_TRANSPARENT,
};
use windows::core::{BOOL, PCWSTR, s, w};

/// A place on the screen in physical pixels, the right and bottom edges not included.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Area {
    pub fn contains(&self, (x, y): (i32, i32)) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }

    fn covers(&self, other: Area) -> bool {
        self.left <= other.left && self.top <= other.top && self.right >= other.right && self.bottom >= other.bottom
    }
}

impl From<RECT> for Area {
    fn from(r: RECT) -> Self {
        Self { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
    }
}

/// The window under a point: whose it is, and where its frame is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub pid: u32,
    pub frame: Area,
}

/// What decides whether a click at the point would land in a top-level window.
#[derive(Clone, Copy, Debug)]
struct Seen {
    pid: u32,
    frame: Area,
    /// Shown by its program and not minimized.
    shown: bool,
    /// Hidden by Windows: a suspended Store app, a window on another virtual desktop.
    cloaked: bool,
    /// Clicks go through it: an overlay drawn over the screen, or a window that is wholly transparent.
    click_through: bool,
    /// The program cut the window to a shape, and the point is outside it.
    cut_out: bool,
}

impl Seen {
    fn takes(&self, own: u32, at: (i32, i32)) -> bool {
        self.pid != own && self.shown && !self.cloaked && !self.click_through && !self.cut_out && self.frame.contains(at)
    }
}

/// The first of `windows`, given front to back, that a click at `at` would land in. HyperTask's own never count.
fn front<T>(windows: impl IntoIterator<Item = T>, look: impl Fn(&T) -> Seen, own: u32, at: (i32, i32)) -> Option<(T, Area)> {
    windows.into_iter().find_map(|w| {
        let seen = look(&w);
        seen.takes(own, at).then_some((w, seen.frame))
    })
}

/// The window at `at`, in physical pixels of the screen; `None` where there is none (no desktop window either).
pub fn window_at(at: (i32, i32)) -> Option<Found> {
    unsafe extern "system" fn each(hwnd: HWND, list: LPARAM) -> BOOL {
        unsafe { &mut *(list.0 as *mut Vec<HWND>) }.push(hwnd);
        true.into()
    }
    // front to back; a list taken at once, so windows changing places meanwhile cannot send the walk round in circles
    let mut all: Vec<HWND> = Vec::with_capacity(512);
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut all as *mut _ as isize));
    }
    let visible = all.into_iter().filter(|w| unsafe { IsWindowVisible(*w) }.as_bool());
    let (hwnd, frame) = front(visible, |w| look(*w, at), std::process::id(), at)?;
    Some(Found { pid: program_of(hwnd), frame })
}

fn look(hwnd: HWND, at: (i32, i32)) -> Seen {
    let ex = WINDOW_EX_STYLE(unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32);
    let mut outer = RECT::default();
    let placed = unsafe { GetWindowRect(hwnd, &mut outer) }.is_ok();
    // The frame the user sees: the window's own rectangle has an invisible edge around it to resize by.
    let frame = dwm(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, outer);
    Seen {
        pid: owner(hwnd),
        frame: frame.into(),
        shown: placed && !unsafe { IsIconic(hwnd) }.as_bool(),
        cloaked: dwm(hwnd, DWMWA_CLOAKED, 0u32) != 0,
        click_through: ex.contains(WS_EX_LAYERED) && (ex.contains(WS_EX_TRANSPARENT) || see_through(hwnd, frame)),
        cut_out: cut_out(hwnd, (at.0 - outer.left, at.1 - outer.top)),
    }
}

/// An attribute DWM keeps about a window, or `otherwise`.
fn dwm<T>(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE, otherwise: T) -> T
where
    T: Copy,
{
    let mut value = otherwise;
    let read = unsafe { DwmGetWindowAttribute(hwnd, attribute, (&raw mut value).cast::<c_void>(), size_of::<T>() as u32) };
    if read.is_ok() { value } else { otherwise }
}

/// A layered window that lets the user see through all of it, or nearly: its whole opacity is 0, or it draws its own
/// opacity (`UpdateLayeredWindow`: then Windows has none to tell) and lies over a whole monitor without a title bar, as
/// the overlays of recorders and games do. Which of its pixels are clear cannot be asked for.
fn see_through(hwnd: HWND, frame: RECT) -> bool {
    let (mut key, mut alpha, mut flags) = (COLORREF::default(), 255u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS::default());
    let read = unsafe { GetLayeredWindowAttributes(hwnd, Some(&mut key), Some(&mut alpha), Some(&mut flags)) };
    if read.is_ok() {
        return flags.contains(LWA_ALPHA) && alpha == 0;
    }
    let style = WINDOW_STYLE(unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32);
    let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let known = unsafe { GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut monitor) }.as_bool();
    !style.contains(WS_CAPTION) && known && Area::from(frame).covers(monitor.rcMonitor.into())
}

/// The window has a shape of its own (`SetWindowRgn`) and `at`, counted from the window's corner, is not in it.
fn cut_out(hwnd: HWND, at: (i32, i32)) -> bool {
    unsafe {
        let shape = CreateRectRgn(0, 0, 0, 0);
        let outside = GetWindowRgn(hwnd, shape) != RGN_ERROR && !PtInRegion(shape, at.0, at.1).as_bool();
        let _ = DeleteObject(shape.into());
        outside
    }
}

fn owner(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

/// The process whose window this is to the user, which is not always the one that made it.
fn program_of(hwnd: HWND) -> u32 {
    let mut name = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut name) }.max(0) as usize;
    match String::from_utf16_lossy(&name[..n]).as_str() {
        // A Store app is drawn inside a frame of ApplicationFrameHost; the window in it is the app's own.
        "ApplicationFrameWindow" => {
            let inner = unsafe { FindWindowExW(Some(hwnd), None, w!("Windows.UI.Core.CoreWindow"), PCWSTR::null()) };
            inner.map_or_else(|_| owner(hwnd), owner)
        }
        // Over a window that has not answered for 5 s Windows puts a picture of it, "(Not Responding)", which is
        // dwm.exe's. The hung window is the one meant.
        "Ghost" => hung_behind(hwnd).map_or_else(|| owner(hwnd), owner),
        _ => owner(hwnd),
    }
}

/// The hung window a "Ghost" window stands for. user32 exports the lookup by name but no header declares it, so it is
/// asked for at run time and may be missing.
fn hung_behind(ghost: HWND) -> Option<HWND> {
    type Lookup = unsafe extern "system" fn(HWND) -> HWND;
    static LOOKUP: OnceLock<Option<Lookup>> = OnceLock::new();
    let lookup = (*LOOKUP.get_or_init(|| unsafe {
        let user32 = GetModuleHandleW(w!("user32.dll")).ok()?;
        let found = GetProcAddress(user32, s!("HungWindowFromGhostWindow"))?;
        // SAFETY: the export takes a window and returns one, as it has since Windows Vista.
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, Lookup>(found))
    }))?;
    Some(unsafe { lookup(ghost) }).filter(|w| !w.is_invalid())
}

/// Where the top left corner of a window's content is on the screen.
pub fn content_origin(hwnd: isize) -> (i32, i32) {
    let mut p = POINT::default();
    let _ = unsafe { ClientToScreen(HWND(hwnd as _), &mut p) };
    (p.x, p.y)
}

/// Tells the taskbar that a window as large as the monitor is not a full-screen program. It has to be known before the
/// window is shown.
pub fn keep_taskbar(hwnd: isize) {
    if let Err(e) = unsafe { SetPropW(HWND(hwnd as _), w!("NonRudeHWND"), Some(HANDLE(1 as _))) } {
        log::debug!("the taskbar may step back while a window is picked: {e}");
    }
}

/// Keeps one of HyperTask's own windows out of sight for as long as it lives. The window is not hidden or minimized:
/// it keeps its place, its button on the taskbar and its state, and is back at once, without an animation.
pub struct Cloak(isize);

impl Cloak {
    pub fn new(hwnd: isize) -> Self {
        set_cloaked(hwnd, true);
        Self(hwnd)
    }
}

impl Drop for Cloak {
    fn drop(&mut self) {
        set_cloaked(self.0, false);
    }
}

fn set_cloaked(hwnd: isize, on: bool) {
    let on = BOOL::from(on);
    let set = unsafe { DwmSetWindowAttribute(HWND(hwnd as _), DWMWA_CLOAK, (&raw const on).cast(), size_of::<BOOL>() as u32) };
    if let Err(e) = set {
        log::debug!("could not cloak the window: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: u32 = 1;

    fn window(pid: u32, left: i32, top: i32, right: i32, bottom: i32) -> Seen {
        let frame = Area { left, top, right, bottom };
        Seen { pid, frame, shown: true, cloaked: false, click_through: false, cut_out: false }
    }

    fn pid_at(windows: &[Seen], at: (i32, i32)) -> Option<u32> {
        front(windows, |w| **w, OWN, at).map(|(w, _)| w.pid)
    }

    #[test]
    fn the_window_in_front_is_found_and_the_one_behind_it_beside_it() {
        // front to back; the desktop covers everything and comes last
        let all = [window(10, 100, 100, 500, 400), window(20, 300, 200, 900, 700), window(30, -1920, 0, 1920, 1080)];
        assert_eq!(pid_at(&all, (350, 250)), Some(10), "both are there: the front one");
        assert_eq!(pid_at(&all, (600, 250)), Some(20));
        assert_eq!(pid_at(&all, (-5, 5)), Some(30), "a monitor left of the first has negative places");
        assert_eq!(pid_at(&all, (3000, 5)), None);
    }

    #[test]
    fn the_right_and_bottom_edges_belong_to_the_next_window() {
        let all = [window(10, 0, 0, 100, 100), window(20, 100, 0, 200, 100)];
        assert_eq!(pid_at(&all, (99, 99)), Some(10));
        assert_eq!(pid_at(&all, (100, 50)), Some(20));
        assert_eq!(pid_at(&all, (50, 100)), None);
    }

    #[test]
    fn windows_a_click_would_not_land_in_are_passed_over() {
        let front = window(10, 0, 0, 100, 100);
        let behind = window(20, 0, 0, 100, 100);
        for skipped in [
            Seen { shown: false, ..front },
            Seen { cloaked: true, ..front },
            Seen { click_through: true, ..front },
            Seen { cut_out: true, ..front },
            Seen { pid: OWN, ..front },
        ] {
            assert_eq!(pid_at(&[skipped, behind], (50, 50)), Some(20), "{skipped:?}");
        }
    }

    #[test]
    fn a_window_covers_a_monitor_only_when_it_reaches_all_its_edges() {
        let monitor = Area { left: -1920, top: -200, right: 0, bottom: 880 };
        assert!(monitor.covers(monitor));
        assert!(Area { left: -1928, top: -208, right: 8, bottom: 888 }.covers(monitor), "a maximized window reaches past it");
        assert!(!Area { bottom: 840, ..monitor }.covers(monitor), "the taskbar is left free");
    }

    #[test]
    fn windows_behind_the_answer_are_not_asked_about() {
        let all = [window(10, 0, 0, 100, 100), window(20, 0, 0, 100, 100)];
        let asked = std::cell::Cell::new(0);
        let count = |w: &&Seen| {
            asked.set(asked.get() + 1);
            **w
        };
        assert!(front(&all, count, OWN, (50, 50)).is_some());
        assert_eq!(asked.get(), 1);
    }

    #[test]
    fn a_look_at_the_real_windows_never_finds_our_own() {
        if let Some(found) = window_at((10, 10)) {
            assert_ne!(found.pid, std::process::id());
            assert!(found.frame.contains((10, 10)));
        }
    }

    #[test]
    fn windows_still_has_the_lookup_for_hung_windows() {
        // not a ghost, so no window behind it; what is checked is that asking does not fail
        assert_eq!(hung_behind(HWND::default()), None);
    }
}
