//! One frame of work: housekeeping, audio in, bars out, and deciding when to sleep.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::analysis::Analyzer;
use crate::app::{self, APP};
use crate::audio::Audio;
use crate::gfx::{Constants, Gfx};

const HOUSEKEEPING: Duration = Duration::from_secs(1);

struct Engine {
    analyzer: Analyzer,
    audio: Audio,
    gfx: Option<Gfx>,
    /// Drawing right now, as opposed to asleep.
    active: bool,
    window_shown: bool,
    /// Nobody can see the widget: something fullscreen is in front, or a window covers it.
    out_of_sight: bool,
    /// How far the row has opened, 0 to 1.
    visibility: f32,
    pace: Pace,
    next_housekeeping: Instant,
    check_layer_until: Instant,
    housekeeping_count: u32,
    size: (u32, u32),
    dpi: f32,
}

thread_local! {
    static ENGINE: RefCell<Option<Box<Engine>>> = const { RefCell::new(None) };
}

/// What to do until the next call to `tick`.
pub enum Next {
    Frame(Duration),
    Sleep,
}

pub fn start() -> windows::core::Result<()> {
    let now = Instant::now();
    let mut e = Box::new(Engine {
        analyzer: Analyzer::new(APP.config.get().columns as usize, 48000),
        audio: Audio::new(),
        gfx: None,
        active: false,
        window_shown: false,
        out_of_sight: false,
        visibility: 0.0,
        pace: Pace::new(),
        next_housekeeping: now,
        check_layer_until: now,
        housekeeping_count: 0,
        size: (1, 1),
        dpi: 1.0,
    });
    e.layout();
    e.gfx = Some(Gfx::new(APP.hwnd.get(), e.size)?);
    ENGINE.set(Some(e));
    Ok(())
}

pub fn stop() {
    ENGINE.take();
}

/// Runs one frame. Windows can call back into the app while a frame is being worked on; such a nested call
/// has nothing to add and is skipped.
pub fn tick() -> Next {
    ENGINE.with(|e| match e.try_borrow_mut().as_deref_mut() {
        Ok(Some(e)) => e.tick(),
        _ => Next::Frame(Duration::from_millis(16)),
    })
}

/// The front window just changed, possibly through Win+D: look around now, and keep a close eye on the
/// widget's layer for the next second.
pub fn on_foreground_change() {
    ENGINE.with(|e| {
        if let Ok(Some(e)) = e.try_borrow_mut().as_deref_mut() {
            let now = Instant::now();
            e.next_housekeeping = now;
            e.check_layer_until = now + Duration::from_secs(1);
        }
    });
}

impl Engine {
    fn tick(&mut self) -> Next {
        let now = Instant::now();
        if now >= self.next_housekeeping {
            self.next_housekeeping = now + HOUSEKEEPING;
            self.housekeeping();
        }
        // woken early, by the mouse for one: the next frame keeps its place
        let changed = APP.window_dirty.get() || APP.layout_dirty.get();
        if self.active
            && !changed
            && let Some(wait) = self.pace.early(ticks())
        {
            return Next::Frame(wait);
        }
        if now < self.check_layer_until && APP.on_desktop() && !app::on_desktop_layer() {
            APP.window_dirty.set(true);
        }
        if APP.window_dirty.take() {
            app::apply_window();
        }
        if APP.layout_dirty.take() {
            self.analyzer.set_columns(APP.config.get().columns as usize);
            self.layout();
        }
        self.audio.read(&mut self.analyzer);
        if APP.test_signal.get() {
            self.audio.feed_test_signal(&mut self.analyzer);
        }

        // unlocked is always visible so it can be placed
        let config = APP.config.get();
        let wanted = !config.locked || (self.audio.is_playing() && !self.out_of_sight);
        if !self.active {
            if !wanted || APP.gfx_lost.get() {
                return Next::Sleep;
            }
            self.active = true;
            self.pace.restart();
            if !self.window_shown {
                self.window_shown = true;
                let _ = unsafe { ShowWindow(APP.hwnd.get(), SW_SHOWNOACTIVATE) };
                app::apply_window(); // the layer set while hidden does not always stick
            }
        }

        let dt = self.pace.frame(ticks(), config.fps);
        self.analyzer.frame(dt, self.audio.is_live());
        let change = match (wanted, self.out_of_sight) {
            (true, _) => dt / 0.45,
            (false, true) => -dt / 0.15,
            (false, false) => -dt / 0.9,
        };
        self.visibility = (self.visibility + change).clamp(0.0, 1.0);
        if APP.gfx_lost.get() {
            return Next::Frame(Duration::from_millis(250));
        }
        if !wanted && self.visibility == 0.0 {
            // closed: draw one empty frame, then stop drawing
            self.draw();
            self.active = false;
            self.analyzer.reset();
            return Next::Sleep;
        }
        self.draw();
        Next::Frame(self.pace.wait(ticks()))
    }

    /// Once a second: settings file, audio device, whether anyone can see the widget, window layer, graphics.
    fn housekeeping(&mut self) {
        self.housekeeping_count += 1;
        self.pace.follow_display();
        if APP.ini_edited() {
            APP.load();
            APP.window_dirty.set(true);
        }
        if let Some(rate) = self.audio.refresh(self.housekeeping_count % 2 == 1) {
            // a different device can run at a different rate
            self.analyzer = Analyzer::new(APP.config.get().columns as usize, rate);
        }
        app::tray_audio(self.audio.is_open());
        self.out_of_sight = (APP.config.get().hide_on_fullscreen && fullscreen_in_front())
            || (APP.on_desktop() && self.window_shown && app::is_covered());
        if self.window_shown {
            // Windows can drop or refuse the on-top layer (seen right after start-up): put it back if it is wrong
            let is_top = app::ex_style().contains(WS_EX_TOPMOST);
            if is_top == APP.on_desktop() || (APP.on_desktop() && !app::on_desktop_layer()) {
                APP.window_dirty.set(true);
            }
        }
        if APP.gfx_lost.get() {
            self.gfx = None; // the old one has to let go of the window first
            self.gfx = Gfx::new(APP.hwnd.get(), self.size).ok();
            APP.gfx_lost.set(self.gfx.is_none()); // on failure this retries next second
        }
    }

    fn layout(&mut self) {
        let mut r = RECT::default();
        let _ = unsafe { GetClientRect(APP.hwnd.get(), &mut r) };
        self.size = (r.right.max(1) as u32, r.bottom.max(1) as u32);
        self.dpi = app::dpi_scale();
        if let Some(gfx) = &mut self.gfx
            && gfx.resize(self.size).is_err()
        {
            APP.gfx_lost.set(true);
        }
    }

    fn draw(&mut self) {
        let config = APP.config.get();
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let margin = (3.0 * self.dpi).floor();
        let tallest = (h - 2.0 * margin).max(4.0);
        let cols = config.columns as f32;
        // Whole-pixel columns and bars: every bar gets the same edges. Narrow columns would lose too much width
        // to rounding, so they stay as they are.
        let (pitch, bar) = (w / cols, (w / cols * 0.42).max(2.0 * self.dpi));
        let (pitch, bar) = if pitch >= 12.0 { (pitch.floor(), bar.round()) } else { (pitch, bar) };
        let mut left = ((w - pitch * cols) / 2.0).floor();
        if pitch >= 12.0 && (pitch - bar) % 2.0 != 0.0 {
            // the middle of a column falls between two pixels: move the whole row by half a one
            left += 0.5;
        }

        // Heights go in eighths of a pixel, brightness and opacity in steps too small to see, so that an unchanged
        // picture gives identical constants and the frame is skipped.
        let mut c = Constants::default();
        let sound = self.analyzer.levels.iter().zip(&self.analyzer.hits);
        for (out, (level, hit)) in c.bars.0.iter_mut().zip(sound).take(config.columns as usize) {
            let height = (level * tallest * 8.0).round() / 8.0;
            // light has no weight: a hit brightens its bar at once, and the bar rises into it
            let top = 0.5 + 0.34 * level + 0.16 * hit;
            *out = [height.max(bar), (top * 255.0).round() / 255.0];
        }
        let [r, g, b] = config.color.map(|v| v as f32 / 255.0);
        c.accent = [r, g, b, config.opacity as f32 / 100.0];
        c.grid = [left, pitch, bar / 2.0, margin + tallest];
        c.state = [cols, self.visibility, 0.0, 0.0];
        if let Some(gfx) = &mut self.gfx
            && gfx.draw(&c).is_err()
        {
            APP.gfx_lost.set(true);
        }
    }
}

/// Keeps frames in step with the display. A frame has to stay up for a whole number of screen refreshes; a plain
/// 60 fps timer on a 144 Hz screen holds one for two refreshes and the next for three, which looks like stutter.
struct Pace {
    ticks_per_second: f64,
    /// One screen refresh, in ticks.
    refresh: f64,
    /// Some moment the screen refreshed.
    refreshed_at: f64,
    /// Refreshes each frame stays up for, and the refreshes per wanted frame it was chosen for.
    held: f64,
    chosen_for: f64,
    /// The moment the last frame stood for, and when the next one is due.
    last: f64,
    due: f64,
    fresh: bool,
}

/// Analysing and drawing a frame takes about this long.
const WORK: f64 = 0.001;

fn ticks() -> f64 {
    let mut t = 0;
    let _ = unsafe { QueryPerformanceCounter(&mut t) };
    t as f64
}

impl Pace {
    fn new() -> Self {
        let mut f = 0;
        let _ = unsafe { QueryPerformanceFrequency(&mut f) };
        let ticks_per_second = f.max(1) as f64;
        let refresh = ticks_per_second / 60.0;
        let mut pace = Self {
            ticks_per_second,
            refresh,
            refreshed_at: 0.0,
            held: 1.0,
            chosen_for: 0.0,
            last: 0.0,
            due: 0.0,
            fresh: true,
        };
        pace.follow_display();
        pace
    }

    /// Asks the compositor when it refreshes. Its clock drifts from ours, so this is asked once a second.
    fn follow_display(&mut self) {
        let mut info = DWM_TIMING_INFO { cbSize: size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
        if unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut info) }.is_ok() {
            let refresh = info.qpcRefreshPeriod as f64;
            if (24.0..1000.0).contains(&(self.ticks_per_second / refresh)) {
                (self.refresh, self.refreshed_at) = (refresh, info.qpcVBlank as f64);
            }
        }
    }

    fn restart(&mut self) {
        self.fresh = true;
    }

    /// Time left if the next frame is not due yet.
    fn early(&self, now: f64) -> Option<Duration> {
        let left = (self.due - now) / self.ticks_per_second;
        (!self.fresh && left > 0.0005).then(|| Duration::from_secs_f64(left))
    }

    /// Starts a frame, plans the next one, and returns the seconds of motion this frame stands for.
    fn frame(&mut self, now: f64, fps: i32) -> f32 {
        // Whole refreshes per frame, leaning towards the smoother choice. The measured refresh wavers a little, so
        // only a real change of screen or setting counts; 60 fps on some screens would flip between two rates.
        let refreshes = self.ticks_per_second / self.refresh / fps as f64;
        if (refreshes / self.chosen_for - 1.0).abs() > 0.01 {
            self.chosen_for = refreshes;
            self.held = (refreshes - 0.1).round().max(1.0);
        }
        let step = self.held * self.refresh;
        let slot = if self.fresh || self.early(now).is_some() {
            // the first frame, or one drawn ahead of time for a changed setting: start counting from here
            now
        } else {
            // on time, or late by whole frames, which are skipped
            self.due + ((now - self.due) / step).floor().max(0.0) * step
        };
        let motion = if self.fresh { step } else { slot - self.last };
        self.fresh = false;
        self.last = slot;
        // Aim to finish halfway between two refreshes, or 4 ms ahead on a slow screen, so that a frame running a
        // little early or late still makes its refresh.
        let lead = (self.refresh / 2.0).min(0.004 * self.ticks_per_second) + WORK * self.ticks_per_second;
        let n = ((slot + step + lead - self.refreshed_at) / self.refresh).round();
        self.due = self.refreshed_at + n * self.refresh - lead;
        (motion / self.ticks_per_second).clamp(0.0, 0.1) as f32
    }

    fn wait(&self, now: f64) -> Duration {
        Duration::from_secs_f64(((self.due - now) / self.ticks_per_second).max(0.0))
    }
}

/// The shell's own answer to "is a fullscreen app, game or presentation in front?"
fn fullscreen_in_front() -> bool {
    let state = unsafe { SHQueryUserNotificationState() };
    state.is_ok_and(|s| matches!(s, QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: f64 = 1e7;

    fn pace(hz: f64) -> Pace {
        Pace {
            ticks_per_second: SECOND,
            refresh: SECOND / hz,
            refreshed_at: 0.0,
            held: 1.0,
            chosen_for: 0.0,
            last: 0.0,
            due: 0.0,
            fresh: true,
        }
    }

    #[test]
    fn frames_forced_by_a_dragged_slider_do_not_hold_up_the_next_one() {
        for (hz, fps) in [(60.0, 60), (60.0, 15), (144.0, 60)] {
            let mut p = pace(hz);
            let (mut now, mut motion) = (SECOND, 0.0);
            for _ in 0..1000 {
                motion += p.frame(now, fps) as f64;
                now += SECOND / 500.0;
            }
            assert!(p.wait(now).as_secs_f64() < 1.6 / fps as f64, "{hz} Hz, {fps} fps: waits {:?}", p.wait(now));
            assert!((motion - 2.0).abs() < 0.1, "{hz} Hz, {fps} fps: 2 seconds moved the bars by {motion}");
        }
    }

    #[test]
    fn the_frame_rate_depends_only_on_the_screen_and_the_setting() {
        let screens = [24.0, 30.0, 38.0, 50.0, 59.94, 75.0, 90.0, 100.0, 120.0, 143.8, 165.0, 240.0, 360.0];
        for from in screens {
            for hz in screens {
                for fps in 15..=60 {
                    let mut fresh = pace(hz);
                    fresh.frame(SECOND, fps);
                    // arrives from another screen and another setting, on a refresh rate that wavers
                    let mut p = pace(from);
                    p.frame(SECOND, 75 - fps);
                    let (start, mut motion, mut held) = (p.due, 0.0, 0.0);
                    let on_edge = ((hz / fps as f64 - 0.1).fract() - 0.5).abs() < 0.05;
                    for i in 0..60 {
                        p.refresh = SECOND / hz * if i % 2 == 0 { 1.002 } else { 0.998 };
                        motion += p.frame(p.due, fps) as f64;
                        // right between two rates either will do, as long as it stays
                        held = if i < 2 { p.held } else { held };
                        assert_eq!(p.held, held, "{from} to {hz} Hz, {fps} fps");
                        assert!(i == 0 || on_edge || held == fresh.held, "{from} to {hz} Hz, {fps} fps");
                    }
                    let real = (p.last - start) / SECOND;
                    assert!(real > 0.0 && motion >= real, "{from} to {hz} Hz, {fps} fps: {motion} s in {real} s");
                }
            }
        }
        let mut p = pace(30.0);
        p.frame(SECOND, 60);
        assert_eq!(p.held, 1.0, "a screen slower than the setting gets a frame every refresh");
    }
}
