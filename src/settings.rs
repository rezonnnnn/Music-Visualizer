//! The settings window: standard Windows controls, applied live.

use std::cell::Cell;
use std::ffi::c_void;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::Controls::Dialogs::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCWSTR, s, w};

use crate::analysis::MAX_COLS;
use crate::app::{self, APP};
use crate::config::{autostart_on, set_autostart};

const ID_COLOR: i32 = 10;
const ID_SWATCH: i32 = 11;
const ID_OPACITY: i32 = 12;
const ID_COLUMNS: i32 = 13;
const ID_FPS: i32 = 14;
const ID_HIDE_FS: i32 = 15;
const ID_ON_TOP: i32 = 16;
const ID_LOCK: i32 = 17;
const ID_RESET: i32 = 18;
const ID_CLOSE: i32 = 19;
const ID_AUTOSTART: i32 = 20;
/// A slider's number label has the slider's id plus this.
const ID_VALUE: i32 = 100;
const ID_NONE: i32 = -1;
/// Missing from the bindings: asks a slider for its position.
const TBM_GETPOS: u32 = WM_USER;

thread_local! {
    static WINDOW: Cell<Option<HWND>> = const { Cell::new(None) };
    static SWATCH: Cell<HBRUSH> = const { Cell::new(HBRUSH(std::ptr::null_mut())) };
    /// The colour picker's own slots, kept while the app runs.
    static CUSTOM_COLORS: Cell<[COLORREF; 16]> = const { Cell::new([COLORREF(0); 16]) };
    static FONT: Cell<HFONT> = const { Cell::new(HFONT(std::ptr::null_mut())) };
}

pub fn window() -> Option<HWND> {
    WINDOW.get()
}

fn scale(v: i32) -> i32 {
    (v * unsafe { GetDpiForSystem() } as i32 + 48) / 96
}

fn color_ref([r, g, b]: [u8; 3]) -> COLORREF {
    COLORREF(u32::from_le_bytes([r, g, b, 0]))
}

fn set_swatch(color: [u8; 3]) {
    unsafe {
        let old = SWATCH.replace(CreateSolidBrush(color_ref(color)));
        let _ = DeleteObject(old.into());
    }
}

fn check_state(on: bool) -> DLG_BUTTON_CHECK_STATE {
    if on { BST_CHECKED } else { BST_UNCHECKED }
}

/// Lock and start-up can change from the menu or a double-click while the window is open.
pub fn sync() {
    if let Some(h) = window() {
        unsafe {
            let _ = CheckDlgButton(h, ID_LOCK, check_state(APP.config.get().locked));
            let _ = CheckDlgButton(h, ID_AUTOSTART, check_state(autostart_on()));
        }
    }
}

struct Form(HWND);

impl Form {
    fn control(&self, class: PCWSTR, text: PCWSTR, style: u32, [x, y, w, h]: [i32; 4], id: i32) -> HWND {
        unsafe {
            let c = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                text,
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                scale(x),
                scale(y),
                scale(w),
                scale(h),
                Some(self.0),
                Some(HMENU(id as isize as *mut c_void)),
                Some(app::instance()),
                None,
            )
            .unwrap_or_default();
            SendMessageW(c, WM_SETFONT, Some(WPARAM(FONT.get().0 as usize)), Some(LPARAM(1)));
            c
        }
    }
    fn label(&self, text: PCWSTR, at: [i32; 4], id: i32) -> HWND {
        self.control(w!("STATIC"), text, 0, at, id)
    }
    fn button(&self, text: PCWSTR, at: [i32; 4], id: i32) {
        self.control(w!("BUTTON"), text, WS_TABSTOP.0, at, id);
    }
    fn check(&self, text: PCWSTR, x: i32, y: i32, id: i32, on: bool) {
        self.control(w!("BUTTON"), text, BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0, [x, y, 160, 22], id);
        let _ = unsafe { CheckDlgButton(self.0, id, check_state(on)) };
    }
    fn slider(&self, text: PCWSTR, y: i32, id: i32, (lo, hi): (i32, i32), value: i32) {
        self.label(text, [16, y + 4, 92, 20], ID_NONE);
        let style = TBS_HORZ | TBS_NOTICKS | WS_TABSTOP.0;
        let t = self.control(TRACKBAR_CLASSW, w!(""), style, [108, y, 186, 26], id);
        unsafe {
            SendMessageW(t, TBM_SETRANGE, Some(WPARAM(1)), Some(LPARAM((hi << 16 | lo) as isize)));
            SendMessageW(t, TBM_SETPOS, Some(WPARAM(1)), Some(LPARAM(value as isize)));
        }
        self.label(PCWSTR(HSTRING::from(value.to_string()).as_ptr()), [300, y + 4, 40, 20], ID_VALUE + id);
    }
}

/// Things needed only once, and only if the window is ever opened.
fn prepare() {
    if !FONT.get().is_invalid() {
        return;
    }
    unsafe {
        // the slider control lives in comctl32
        type Init = unsafe extern "system" fn(*const INITCOMMONCONTROLSEX) -> BOOL;
        if let Ok(lib) = LoadLibraryW(w!("comctl32.dll"))
            && let Some(f) = GetProcAddress(lib, s!("InitCommonControlsEx"))
        {
            let init: Init = std::mem::transmute(f);
            let what =
                INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_BAR_CLASSES };
            let _ = init(&what);
        }
        let mut metrics = NONCLIENTMETRICSW { cbSize: size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
        let _ = SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            metrics.cbSize,
            Some((&raw mut metrics).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        FONT.set(CreateFontIndirectW(&metrics.lfMessageFont));
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: app::instance(),
            lpszClassName: w!("MusicVisualizerSettings"),
            hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as usize as *mut c_void),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: app::icon(GetSystemMetrics(SM_CXICON)),
            hIconSm: app::icon(GetSystemMetrics(SM_CXSMICON)),
            ..Default::default()
        });
    }
}

pub fn open() {
    unsafe {
        if let Some(h) = window() {
            let _ = ShowWindow(h, SW_RESTORE);
            let _ = SetForegroundWindow(h);
            return;
        }
        prepare();
        let config = APP.config.get();
        set_swatch(config.color);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT { left: 0, top: 0, right: scale(356), bottom: scale(318) };
        let _ = AdjustWindowRect(&mut r, style, false);
        let Ok(h) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("MusicVisualizerSettings"),
            w!("Music Visualizer settings"),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            r.right - r.left,
            r.bottom - r.top,
            None,
            None,
            Some(app::instance()),
            None,
        ) else {
            return;
        };
        WINDOW.set(Some(h));
        let f = Form(h);
        f.label(w!("Colour"), [16, 18, 92, 20], ID_NONE);
        // bordered: the default colour is close to the window's own
        f.control(w!("STATIC"), w!(""), WS_BORDER.0, [112, 15, 60, 24], ID_SWATCH);
        f.button(w!("Choose..."), [182, 14, 90, 26], ID_COLOR);
        f.slider(w!("Opacity %"), 54, ID_OPACITY, (10, 100), config.opacity);
        f.slider(w!("Columns"), 86, ID_COLUMNS, (8, MAX_COLS as i32), config.columns);
        f.slider(w!("Frames / sec"), 118, ID_FPS, (15, 60), config.fps);
        f.check(w!("Lock position"), 16, 158, ID_LOCK, config.locked);
        f.check(w!("Always on top"), 184, 158, ID_ON_TOP, config.on_top);
        f.check(w!("Start with Windows"), 16, 184, ID_AUTOSTART, autostart_on());
        f.check(w!("Hide on fullscreen"), 184, 184, ID_HIDE_FS, config.hide_on_fullscreen);
        f.button(w!("Reset position"), [16, 226, 130, 28], ID_RESET);
        f.button(w!("Close"), [250, 226, 90, 28], ID_CLOSE);
        let note = HSTRING::from(concat!(
            "Version ",
            env!("CARGO_PKG_VERSION"),
            ". Sound is analysed on this PC only. Nothing is recorded or sent anywhere."
        ));
        let note = f.label(PCWSTR(note.as_ptr()), [16, 272, 324, 36], ID_NONE);
        let _ = EnableWindow(note, false); // greyed: it is a footnote
        let _ = ShowWindow(h, SW_SHOW);
        let _ = SetForegroundWindow(h);
    }
}

fn pick_color(owner: HWND) {
    type Choose = unsafe extern "system" fn(*mut CHOOSECOLORW) -> BOOL;
    let mut custom = CUSTOM_COLORS.get();
    unsafe {
        let Ok(lib) = LoadLibraryW(w!("comdlg32.dll")) else { return };
        let Some(f) = GetProcAddress(lib, s!("ChooseColorW")) else { return };
        let choose: Choose = std::mem::transmute(f);
        let mut cc = CHOOSECOLORW {
            lStructSize: size_of::<CHOOSECOLORW>() as u32,
            hwndOwner: owner,
            lpCustColors: custom.as_mut_ptr(),
            Flags: CC_FULLOPEN | CC_RGBINIT,
            rgbResult: color_ref(APP.config.get().color),
            ..Default::default()
        };
        let ok = app::keep_drawing(|| choose(&mut cc).as_bool());
        CUSTOM_COLORS.set(custom);
        if !ok || window().is_none() {
            return;
        }
        let [r, g, b, _] = cc.rgbResult.0.to_le_bytes();
        app::edit_config(|c| c.color = [r, g, b]);
        set_swatch([r, g, b]);
        if let Ok(swatch) = GetDlgItem(Some(owner), ID_SWATCH) {
            let _ = InvalidateRect(Some(swatch), None, true);
        }
    }
    APP.save();
}

extern "system" fn window_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CTLCOLORSTATIC if GetDlgCtrlID(HWND(lp.0 as *mut c_void)) == ID_SWATCH => {
                return LRESULT(SWATCH.get().0 as isize);
            }
            // sliders apply live and save when released
            WM_HSCROLL => {
                let slider = HWND(lp.0 as *mut c_void);
                let id = GetDlgCtrlID(slider);
                let value = SendMessageW(slider, TBM_GETPOS, None, None).0 as i32;
                match id {
                    ID_OPACITY => app::edit_config(|c| c.opacity = value),
                    ID_COLUMNS => app::edit_config(|c| c.columns = value),
                    ID_FPS => app::edit_config(|c| c.fps = value),
                    _ => return DefWindowProcW(h, msg, wp, lp),
                }
                let _ = SetDlgItemTextW(h, ID_VALUE + id, &HSTRING::from(value.to_string()));
                APP.layout_dirty.set(true);
                if wp.0 as u32 & 0xFFFF != TB_THUMBTRACK {
                    APP.save();
                }
            }
            WM_COMMAND => {
                let id = (wp.0 & 0xFFFF) as i32;
                let on = IsDlgButtonChecked(h, id) == BST_CHECKED.0;
                match id {
                    ID_COLOR => pick_color(h),
                    ID_LOCK => app::set_locked(on),
                    ID_AUTOSTART => {
                        set_autostart(on);
                        sync();
                    }
                    ID_HIDE_FS => {
                        app::edit_config(|c| c.hide_on_fullscreen = on);
                        APP.save();
                    }
                    ID_ON_TOP => {
                        app::edit_config(|c| c.on_top = on);
                        app::apply_window();
                        APP.save();
                    }
                    ID_RESET => {
                        app::edit_config(|c| c.w = 0);
                        app::apply_window();
                        APP.save();
                    }
                    // Esc closes too
                    _ if id == ID_CLOSE || id == IDCANCEL.0 => {
                        let _ = DestroyWindow(h);
                    }
                    _ => {}
                }
            }
            WM_CLOSE => {
                let _ = DestroyWindow(h);
            }
            WM_DESTROY => WINDOW.set(None),
            _ => return DefWindowProcW(h, msg, wp, lp),
        }
    }
    LRESULT(0)
}
