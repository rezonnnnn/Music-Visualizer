//! The widget window: where it sits, which layer it lives on, dragging, locking and the tray menu.

use std::cell::{Cell, OnceCell};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use crate::config::{Config, IniFile, autostart_on, set_autostart};
use crate::{engine, settings};

const WM_TRAY: u32 = WM_APP + 1;
/// Sent by a second launch: "open your settings window".
pub const WM_OPEN_SETTINGS: u32 = WM_APP + 2;
/// Used by the tests: behave as if the graphics device was lost.
const WM_REBUILD_GFX: u32 = WM_APP + 3;
/// Used by the tests: wParam 1 plays a built-in drum pattern, 0 stops it.
const WM_TEST_SIGNAL: u32 = WM_APP + 4;

pub const CLASS: PCWSTR = w!("MusicVisualizer");
const TITLE: PCWSTR = w!("Music Visualizer");

/// State shared between the frame loop and the window procedures. Windows calls those back in the middle of
/// other calls, so everything here is a `Cell`: read or replaced in one go, never held borrowed.
pub struct App {
    pub config: Cell<Config>,
    pub hwnd: Cell<HWND>,
    pub running: Cell<bool>,
    pub layout_dirty: Cell<bool>,
    pub window_dirty: Cell<bool>,
    pub gfx_lost: Cell<bool>,
    pub test_signal: Cell<bool>,
    /// The settings file as this app last read or wrote it.
    pub ini_stamp: Cell<Option<FILETIME>>,
    ini: OnceCell<IniFile>,
    placing: Cell<bool>,
    taskbar_created: Cell<u32>,
    tray_has_audio: Cell<bool>,
}

// SAFETY: the app has one thread. Window procedures, timers and the (out-of-context) event hook all run on it.
unsafe impl Sync for App {}

pub static APP: App = App {
    config: Cell::new(Config {
        color: [0; 3],
        opacity: 0,
        columns: 0,
        fps: 0,
        hide_on_fullscreen: false,
        on_top: false,
        locked: false,
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    }),
    hwnd: Cell::new(HWND(std::ptr::null_mut())),
    running: Cell::new(true),
    layout_dirty: Cell::new(true),
    window_dirty: Cell::new(false),
    gfx_lost: Cell::new(false),
    test_signal: Cell::new(false),
    ini_stamp: Cell::new(None),
    ini: OnceCell::new(),
    placing: Cell::new(false),
    taskbar_created: Cell::new(0),
    tray_has_audio: Cell::new(true),
};

impl App {
    fn ini(&self) -> &IniFile {
        self.ini.get_or_init(IniFile::locate)
    }
    pub fn load(&self) {
        self.config.set(self.ini().load());
        self.ini_stamp.set(self.ini().stamp());
    }
    pub fn save(&self) {
        self.ini().save(&self.config.get());
        self.ini_stamp.set(self.ini().stamp()); // our own write is not an outside edit
    }
    pub fn ini_edited(&self) -> bool {
        self.ini().stamp() != self.ini_stamp.get()
    }
    /// True when the widget belongs on the desktop, behind every other window.
    pub fn on_desktop(&self) -> bool {
        let c = self.config.get();
        c.locked && !c.on_top
    }
}

pub fn edit_config(change: impl FnOnce(&mut Config)) {
    let mut c = APP.config.get();
    change(&mut c);
    APP.config.set(c);
}

pub fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(None) }.unwrap_or_default().into()
}

pub fn icon(size: i32) -> HICON {
    let id = PCWSTR(std::ptr::without_provenance(1));
    let image = unsafe { LoadImageW(Some(instance()), id, IMAGE_ICON, size, size, LR_DEFAULTCOLOR) };
    HICON(image.unwrap_or_default().0)
}

pub fn dpi_scale() -> f32 {
    unsafe { GetDpiForWindow(APP.hwnd.get()) as f32 / 96.0 }
}

/// Menus and dialogs run their own message loop; a timer keeps the picture moving meanwhile.
pub fn keep_drawing<T>(modal: impl FnOnce() -> T) -> T {
    unsafe {
        SetTimer(Some(APP.hwnd.get()), 1, 16, None);
        let result = modal();
        let _ = KillTimer(Some(APP.hwnd.get()), 1);
        result
    }
}

// ---------------------------------------------------------------- place and layer

fn work_area(monitor: HMONITOR) -> RECT {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetMonitorInfoW(monitor, &mut info) };
    info.rcWork
}

/// Bottom centre of the main screen, above the taskbar.
fn default_spot(c: &mut Config) {
    let area = work_area(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) });
    let s = unsafe { GetDpiForSystem() } as f32 / 96.0;
    let (w, h) = (area.right - area.left, area.bottom - area.top);
    c.w = ((760.0 * s) as i32).min(w);
    c.h = ((150.0 * s) as i32).min(h);
    c.x = area.left + (w - c.w) / 2;
    c.y = (area.bottom - c.h - (12.0 * s) as i32).max(area.top);
}

/// False when the saved spot is no longer on any screen (a monitor was unplugged or the layout changed).
fn on_screen(c: &Config) -> bool {
    let r = RECT { left: c.x, top: c.y, right: c.x + c.w, bottom: c.y + c.h };
    let monitor = unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONULL) };
    if monitor.is_invalid() {
        return false;
    }
    let a = work_area(monitor);
    r.right.min(a.right) - r.left.max(a.left) >= 48 && r.bottom.min(a.bottom) - r.top.max(a.top) >= 48
}

fn above(h: HWND) -> Option<HWND> {
    unsafe { GetWindow(h, GW_HWNDPREV) }.ok()
}

/// The desktop itself is a window (the one holding the icons). "Show desktop" (Win+D) works by raising it
/// above every other window, so a widget parked at the very bottom would be covered. Instead the locked
/// widget is kept directly above the desktop window, wherever that currently is.
fn desktop_host() -> Option<HWND> {
    unsafe {
        let holds_icons = |h: &HWND| FindWindowExW(Some(*h), None, w!("SHELLDLL_DefView"), None).is_ok();
        if let Some(h) = FindWindowW(w!("Progman"), None).ok().filter(holds_icons) {
            return Some(h);
        }
        let next = |after| FindWindowExW(None, after, w!("WorkerW"), None).ok();
        std::iter::successors(next(None), |h| next(Some(*h))).find(holds_icons)
    }
}

/// Something a person could see: not hidden, and not cloaked (which is how Windows hides suspended apps).
fn is_visible(h: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut cloaked).cast(), size_of::<u32>() as u32);
        IsWindowVisible(h).as_bool() && cloaked == 0
    }
}

/// The windows in front of `h`, nearest first.
fn in_front_of(h: HWND) -> impl Iterator<Item = HWND> {
    std::iter::successors(above(h), |h| above(*h))
}

/// True when nothing visible sits between the desktop and the widget.
pub fn on_desktop_layer() -> bool {
    let me = APP.hwnd.get();
    desktop_host().is_none_or(|host| in_front_of(host).find(|h| *h == me || is_visible(*h)) == Some(me))
}

/// Slots the widget in just above the desktop, beneath the nearest window in front of it. Windows refuses to
/// place it next to a window of a program running as administrator, and such programs keep invisible windows
/// down there, so this moves on to the next one until it is let in.
fn drop_to_desktop() {
    const LAYER_ONLY: SET_WINDOW_POS_FLAGS = SET_WINDOW_POS_FLAGS(SWP_NOMOVE.0 | SWP_NOSIZE.0 | SWP_NOACTIVATE.0);
    let me = APP.hwnd.get();
    let place = |after: HWND| unsafe { SetWindowPos(me, Some(after), 0, 0, 0, 0, LAYER_ONLY) }.is_ok();
    place(HWND_NOTOPMOST);
    match desktop_host() {
        Some(host) => {
            // listed first, because placing the widget changes the order being walked
            let neighbours: Vec<HWND> = in_front_of(host).filter(|h| *h != me).collect();
            let _ = neighbours.into_iter().any(place);
        }
        None => {
            place(HWND_BOTTOM);
        }
    }
}

pub fn ex_style() -> WINDOW_EX_STYLE {
    WINDOW_EX_STYLE(unsafe { GetWindowLongPtrW(APP.hwnd.get(), GWL_EXSTYLE) } as u32)
}

/// True when a single ordinary window hides the whole widget, so drawing it would be wasted work.
/// Overlays do not count. A translucent GPU-drawn window does: it looks the same from here as any browser.
pub fn is_covered() -> bool {
    let me = APP.hwnd.get();
    let host = desktop_host();
    let mut mine = RECT::default();
    unsafe {
        let _ = GetWindowRect(me, &mut mine);
        in_front_of(me).any(|h| {
            // Win+D raises the desktop over the widget for a moment: that is not a window covering it
            if Some(h) == host || !is_visible(h) || IsIconic(h).as_bool() {
                return false;
            }
            let style = WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
            if (style & (WS_EX_LAYERED | WS_EX_TRANSPARENT)).0 != 0 {
                return false;
            }
            let mut r = RECT::default();
            let framed =
                DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut r).cast(), size_of::<RECT>() as u32);
            framed.is_ok()
                && r.left <= mine.left
                && r.top <= mine.top
                && r.right >= mine.right
                && r.bottom >= mine.bottom
        })
    }
}

/// Applies position, size, layer and lock state to the window.
pub fn apply_window() {
    let hwnd = APP.hwnd.get();
    let mut c = APP.config.get();
    if c.w <= 0 || c.h <= 0 || !on_screen(&c) {
        default_spot(&mut c);
        APP.config.set(c);
    }
    // locked: clicks pass through and it never takes focus. unlocked: it can be dragged and resized.
    let click_through = WS_EX_TRANSPARENT | WS_EX_NOACTIVATE;
    let ex = if c.locked { ex_style() | click_through } else { ex_style() & !click_through };
    APP.placing.set(true);
    unsafe {
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex.0 as isize);
        // while unlocked it floats on top so it can be found and placed; locked, it drops to the desktop
        let flags = SWP_NOACTIVATE | SWP_FRAMECHANGED;
        if APP.on_desktop() {
            let _ = SetWindowPos(hwnd, None, c.x, c.y, c.w, c.h, flags | SWP_NOZORDER);
            drop_to_desktop();
        } else {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), c.x, c.y, c.w, c.h, flags);
        }
    }
    APP.placing.set(false);
    APP.layout_dirty.set(true);
}

pub fn set_locked(locked: bool) {
    edit_config(|c| c.locked = locked);
    apply_window();
    APP.save();
    settings::sync();
}

// ---------------------------------------------------------------- tray icon and menu

fn tray(action: NOTIFY_ICON_MESSAGE) {
    let tip = if APP.tray_has_audio.get() { "Music Visualizer" } else { "Music Visualizer - no audio device found" };
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: APP.hwnd.get(),
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon(unsafe { GetSystemMetrics(SM_CXSMICON) }),
        ..Default::default()
    };
    for (to, from) in data.szTip.iter_mut().zip(tip.encode_utf16()) {
        *to = from;
    }
    unsafe {
        let _ = Shell_NotifyIconW(action, &data);
        let _ = DestroyIcon(data.hIcon); // the shell keeps its own copy
    }
}

pub fn tray_add() {
    tray(NIM_ADD);
}
pub fn tray_remove() {
    tray(NIM_DELETE);
}
pub fn tray_audio(found: bool) {
    if APP.tray_has_audio.replace(found) != found {
        tray(NIM_MODIFY);
    }
}

fn show_menu(h: HWND) {
    const QUIT: i32 = 1;
    const SETTINGS: i32 = 2;
    const LOCK: i32 = 3;
    const AUTOSTART: i32 = 4;
    let tick = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
    let picked = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, tick(APP.config.get().locked), LOCK as usize, w!("Lock position"));
        let _ = AppendMenuW(menu, MF_STRING, SETTINGS as usize, w!("Settings..."));
        let _ = AppendMenuW(menu, tick(autostart_on()), AUTOSTART as usize, w!("Start with Windows"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, QUIT as usize, w!("Quit"));
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = SetForegroundWindow(h);
        let picked = keep_drawing(|| TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, p.x, p.y, None, h, None));
        let _ = DestroyMenu(menu);
        picked.0
    };
    match picked {
        QUIT => APP.running.set(false),
        SETTINGS => settings::open(),
        LOCK => set_locked(!APP.config.get().locked),
        AUTOSTART => {
            set_autostart(!autostart_on());
            settings::sync();
        }
        _ => {}
    }
}

// ---------------------------------------------------------------- window

pub fn create_window() -> windows::core::Result<()> {
    unsafe {
        RegisterClassW(&WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(window_proc),
            hInstance: instance(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_SIZEALL)?,
            ..Default::default()
        });
        APP.taskbar_created.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        // no taskbar button; drawn by the compositor, so the window itself has no bitmap
        let mut ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TOOLWINDOW;
        if !APP.on_desktop() {
            ex |= WS_EX_TOPMOST; // set from birth: Windows can refuse it later to an app that is not in front
        }
        let hwnd = CreateWindowExW(ex, CLASS, TITLE, WS_POPUP, 0, 0, 100, 100, None, None, Some(instance()), None)?;
        APP.hwnd.set(hwnd);
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
    }
    apply_window();
    Ok(())
}

/// Unlocked, the whole widget is a drag handle and its edges resize.
fn hit_test(h: HWND, lp: LPARAM) -> u32 {
    if APP.config.get().locked {
        return HTTRANSPARENT as u32;
    }
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(h, &mut r) };
    let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
    let b = (8.0 * dpi_scale()) as i32;
    let (left, right) = (x < r.left + b, x >= r.right - b);
    let (top, bottom) = (y < r.top + b, y >= r.bottom - b);
    match (left, right, top, bottom) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, ..) => HTLEFT,
        (_, true, ..) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (_, _, _, true) => HTBOTTOM,
        _ => HTCAPTION,
    }
}

extern "system" fn window_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            if matches!(lp.0 as u32, WM_RBUTTONUP | WM_LBUTTONUP) {
                show_menu(h);
            }
        }
        WM_OPEN_SETTINGS => settings::open(),
        WM_REBUILD_GFX => APP.gfx_lost.set(true),
        WM_TEST_SIGNAL => APP.test_signal.set(wp.0 != 0),
        WM_NCHITTEST => return LRESULT(hit_test(h, lp) as i32 as isize),
        WM_NCLBUTTONDBLCLK => set_locked(true),
        WM_NCRBUTTONUP => show_menu(h),
        WM_GETMINMAXINFO => {
            let s = dpi_scale();
            // SAFETY: for this message lParam points at a MINMAXINFO that Windows reads back
            let info = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
            info.ptMinTrackSize = POINT { x: (240.0 * s) as i32, y: (70.0 * s) as i32 };
        }
        // keep drawing while being dragged
        WM_ENTERSIZEMOVE => {
            unsafe { SetTimer(Some(h), 1, 16, None) };
        }
        WM_EXITSIZEMOVE => {
            let mut r = RECT::default();
            unsafe {
                let _ = KillTimer(Some(h), 1);
                let _ = GetWindowRect(h, &mut r);
            }
            edit_config(|c| (c.x, c.y, c.w, c.h) = (r.left, r.top, r.right - r.left, r.bottom - r.top));
            APP.save();
        }
        WM_TIMER => {
            engine::tick();
        }
        WM_SIZE | WM_DPICHANGED => APP.layout_dirty.set(true),
        // screens changed: make sure it is still on one
        WM_DISPLAYCHANGE => APP.window_dirty.set(true),
        WM_DESTROY => APP.running.set(false),
        // Explorer restarted: put the icon back
        _ if msg != 0 && msg == APP.taskbar_created.get() => tray_add(),
        _ => {
            if msg == WM_WINDOWPOSCHANGING && APP.on_desktop() && !APP.placing.get() {
                // SAFETY: for this message lParam points at a WINDOWPOS that Windows reads back
                let p = unsafe { &mut *(lp.0 as *mut WINDOWPOS) };
                p.flags |= SWP_NOZORDER; // nothing else gets to raise it
            }
            return unsafe { DefWindowProcW(h, msg, wp, lp) };
        }
    }
    LRESULT(0)
}
