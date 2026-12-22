//! Settings: a plain settings.ini, plus the "Start with Windows" registry entry.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_SUCCESS, FILETIME};
use windows::Win32::Storage::FileSystem::{GetFileAttributesExW, GetFileExInfoStandard, WIN32_FILE_ATTRIBUTE_DATA};
use windows::Win32::System::Registry::*;
use windows::Win32::System::WindowsProgramming::{GetPrivateProfileStringW, WritePrivateProfileStringW};
use windows::core::{HSTRING, PCWSTR, w};

use crate::analysis::MAX_COLS;

const DEFAULT_INI: &str = "; Music Visualizer settings. Use the Settings window (tray icon), or edit this file:\r\n\
    ; changes apply within a second of saving.\r\n\
    [visualizer]\r\n\
    color=ECF0F5\r\n\
    opacity=100\r\n\
    columns=32\r\n\
    fps=60\r\n\
    hide_on_fullscreen=1\r\n\
    always_on_top=0\r\n\
    locked=0\r\n";

#[derive(Clone, Copy, Default)]
pub struct Config {
    /// Red, green, blue.
    pub color: [u8; 3],
    pub opacity: i32,
    pub columns: i32,
    pub fps: i32,
    pub hide_on_fullscreen: bool,
    pub on_top: bool,
    pub locked: bool,
    // Window rectangle in pixels; w <= 0 means "pick a default spot".
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

pub struct IniFile {
    path: PathBuf,
    wide: HSTRING,
}

impl IniFile {
    /// Portable if a settings.ini sits next to the .exe; otherwise settings live in the user's AppData
    /// folder, which is always writable (a Program Files folder is not).
    pub fn locate() -> Self {
        let exe = std::env::current_exe().unwrap_or_default();
        let mut path = exe.parent().unwrap_or(Path::new("")).join("settings.ini");
        if !path.exists()
            && let Some(appdata) = std::env::var_os("APPDATA")
        {
            let dir = Path::new(&appdata).join("MusicVisualizer");
            let _ = std::fs::create_dir_all(&dir);
            path = dir.join("settings.ini");
        }
        let wide = HSTRING::from(path.as_path());
        Self { path, wide }
    }

    /// When the file last changed. Differs from the last known value after an outside edit.
    /// Asked every second, so it uses the one call that does not open the file.
    pub fn stamp(&self) -> Option<FILETIME> {
        let mut d = WIN32_FILE_ATTRIBUTE_DATA::default();
        unsafe { GetFileAttributesExW(&self.wide, GetFileExInfoStandard, (&raw mut d).cast()) }.ok()?;
        Some(d.ftLastWriteTime)
    }

    pub fn load(&self) -> Config {
        if !self.path.exists() {
            let _ = std::fs::write(&self.path, DEFAULT_INI);
        }
        let int = |key, default: i32, lo, hi| self.get(key).map_or(default, |v| leading_int(&v)).clamp(lo, hi);
        let color = self.get(w!("color")).unwrap_or_default();
        let color = leading_hex(&color).unwrap_or(0xECF0F5);
        let [_, r, g, b] = color.to_be_bytes();
        Config {
            color: [r, g, b],
            opacity: int(w!("opacity"), 100, 10, 100),
            columns: int(w!("columns"), 32, 8, MAX_COLS as i32),
            fps: int(w!("fps"), 60, 15, 60),
            hide_on_fullscreen: int(w!("hide_on_fullscreen"), 1, 0, 1) != 0,
            on_top: int(w!("always_on_top"), 0, 0, 1) != 0,
            locked: int(w!("locked"), 0, 0, 1) != 0,
            x: int(w!("x"), 0, -32000, 32000),
            y: int(w!("y"), 0, -32000, 32000),
            w: int(w!("w"), 0, 0, 16000),
            h: int(w!("h"), 0, 0, 16000),
        }
    }

    pub fn save(&self, c: &Config) {
        let [r, g, b] = c.color;
        self.put(w!("color"), &format!("{r:02X}{g:02X}{b:02X}"));
        for (key, value) in [
            (w!("opacity"), c.opacity),
            (w!("columns"), c.columns),
            (w!("fps"), c.fps),
            (w!("hide_on_fullscreen"), c.hide_on_fullscreen as i32),
            (w!("always_on_top"), c.on_top as i32),
            (w!("locked"), c.locked as i32),
            (w!("x"), c.x),
            (w!("y"), c.y),
            (w!("w"), c.w),
            (w!("h"), c.h),
        ] {
            self.put(key, &value.to_string());
        }
    }

    // Windows' own ini functions: they keep the user's comments and any lines this version does not know.
    fn get(&self, key: PCWSTR) -> Option<String> {
        let mut buf = [0u16; 64];
        let n = unsafe { GetPrivateProfileStringW(w!("visualizer"), key, w!(""), Some(&mut buf), &self.wide) };
        (n > 0).then(|| String::from_utf16_lossy(&buf[..n as usize]).trim().to_owned())
    }

    fn put(&self, key: PCWSTR, value: &str) {
        let _ = unsafe { WritePrivateProfileStringW(w!("visualizer"), key, &HSTRING::from(value), &self.wide) };
    }
}

// People write notes after a value ("columns=48 ; for the TV", "opacity=80%"), so only its start is read.
fn leading_int(v: &str) -> i32 {
    let digits = v.strip_prefix('-').unwrap_or(v);
    let end = v.len() - digits.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    v[..end].parse().unwrap_or(0)
}

fn leading_hex(v: &str) -> Option<u32> {
    let v = v.trim_start_matches('#');
    let end = v.len() - v.trim_start_matches(|c: char| c.is_ascii_hexdigit()).len();
    u32::from_str_radix(&v[..end], 16).ok()
}

// "Start with Windows" is the standard per-user Run entry; the registry is the single source of truth for it.
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_NAME: PCWSTR = w!("MusicVisualizer");

pub fn autostart_on() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, RRF_RT_REG_SZ, None, None, None) == ERROR_SUCCESS }
}

pub fn set_autostart(on: bool) {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_SET_VALUE, &mut key) != ERROR_SUCCESS {
            return;
        }
        if on {
            if let Ok(exe) = std::env::current_exe() {
                let command = format!("\"{}\"\0", exe.display());
                let bytes: Vec<u8> = command.encode_utf16().flat_map(u16::to_le_bytes).collect();
                let _ = RegSetValueExW(key, RUN_NAME, None, REG_SZ, Some(&bytes));
            }
        } else {
            let _ = RegDeleteValueW(key, RUN_NAME);
        }
        let _ = RegCloseKey(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_after_a_number_are_ignored() {
        for (text, want) in [("48", 48), ("48 ; my note", 48), ("80%", 80), ("-1200 # left", -1200), ("x", 0), ("-", 0)]
        {
            assert_eq!(leading_int(text), want, "{text}");
        }
    }

    #[test]
    fn notes_after_a_colour_are_ignored() {
        for (text, want) in
            [("FF0000", Some(0xFF0000)), ("#39ff14 ; green", Some(0x39FF14)), ("", None), ("; red", None)]
        {
            assert_eq!(leading_hex(text), want, "{text}");
        }
    }
}
