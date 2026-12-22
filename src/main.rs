//! Music Visualizer: a tiny desktop widget that draws your speaker output as soft bars.
//! One thread, no network code. See README.md.
#![windows_subsystem = "windows"]

mod analysis;
mod app;
mod audio;
mod config;
mod engine;
mod gfx;
mod settings;

use std::time::Duration;

use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use app::APP;
use engine::Next;

fn main() {
    unsafe {
        let _only_copy = CreateMutexW(None, true, w!("MusicVisualizer.single"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // already running: ask that copy to open its settings
            if let Ok(other) = FindWindowW(app::CLASS, None) {
                let _ = PostMessageW(Some(other), app::WM_OPEN_SETTINGS, WPARAM(0), LPARAM(0));
            }
            return;
        }
        APP.load();
        if config::autostart_on() {
            config::set_autostart(true); // keeps the start-up entry pointing at this file if it was moved
        }
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if app::create_window().and_then(|_| engine::start()).is_err() {
            MessageBoxW(
                None,
                w!(
                    "Music Visualizer could not start its graphics.\nIt needs Direct3D 11, which every PC with Windows 10 or 11 should have."
                ),
                w!("Music Visualizer"),
                MB_ICONERROR,
            );
            std::process::exit(1);
        }
        app::tray_add();
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(foreground_changed),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        run();
        app::tray_remove();
        engine::stop();
    }
}

unsafe fn run() {
    unsafe {
        let access = TIMER_ALL_ACCESS.0;
        let timer = CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, access).ok();
        while APP.running.get() {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                // Tab and arrow keys in the settings window
                if settings::window().is_some_and(|h| IsDialogMessageW(h, &msg).as_bool()) {
                    continue;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            match engine::tick() {
                // asleep: 4 wake-ups a second
                Next::Sleep => {
                    MsgWaitForMultipleObjects(None, false, 250, QS_ALLINPUT);
                }
                // sleep out the rest of the frame, waking early for input
                Next::Frame(wait) if wait > Duration::from_millis(1) => match timer {
                    Some(timer) => {
                        let due = -(wait.as_nanos() as i64 / 100);
                        let _ = SetWaitableTimer(timer, &due, 0, None, None, false);
                        MsgWaitForMultipleObjects(Some(&[timer]), false, 300, QS_ALLINPUT);
                    }
                    None => {
                        MsgWaitForMultipleObjects(None, false, wait.as_millis() as u32, QS_ALLINPUT);
                    }
                },
                Next::Frame(_) => {}
            }
        }
    }
}

extern "system" fn foreground_changed(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    engine::on_foreground_change();
}
