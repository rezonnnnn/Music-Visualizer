//! One frame of work: housekeeping, audio in, bars out, and deciding when to sleep.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;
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
    /// Fades between 0 and 1.
    visibility: f32,
    last_frame: Instant,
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
        last_frame: now,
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
            self.last_frame = now;
            if !self.window_shown {
                self.window_shown = true;
                let _ = unsafe { ShowWindow(APP.hwnd.get(), SW_SHOWNOACTIVATE) };
                app::apply_window(); // the layer set while hidden does not always stick
            }
        }

        let dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        self.analyzer.frame(dt, self.audio.is_live());
        let fade = match (wanted, self.out_of_sight) {
            (true, _) => 0.1,
            (false, true) => 0.05,
            (false, false) => 0.6,
        };
        let goal = if wanted { 1.0 } else { 0.0 };
        self.visibility += (goal - self.visibility) * (dt / fade).min(1.0);
        if APP.gfx_lost.get() {
            return Next::Frame(Duration::from_millis(250));
        }
        if !wanted && self.visibility < 0.004 {
            // faded out: draw one empty frame, then stop drawing
            self.visibility = 0.0;
            self.draw(0.0);
            self.active = false;
            self.analyzer.reset();
            return Next::Sleep;
        }
        self.draw(self.visibility * config.opacity as f32 / 100.0);
        let frame = Duration::from_secs_f64(1.0 / config.fps as f64 - 0.0015);
        Next::Frame(frame.saturating_sub(now.elapsed()))
    }

    /// Once a second: settings file, audio device, whether anyone can see the widget, window layer, graphics.
    fn housekeeping(&mut self) {
        self.housekeeping_count += 1;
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

    fn draw(&mut self, alpha: f32) {
        let config = APP.config.get();
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let margin = (3.0 * self.dpi).floor();
        let bars = (h - 2.0 * margin).max(4.0);
        // Heights are snapped to whole pixels and opacity to 1/255, so an unchanged picture gives identical
        // constants and the frame is skipped.
        let mut c = Constants::default();
        for (out, level) in c.levels.0.iter_mut().zip(&self.analyzer.levels) {
            *out = (level * bars).round() / bars;
        }
        let [r, g, b] = config.color.map(|v| v as f32 / 255.0);
        c.accent = [r, g, b, (alpha.clamp(0.0, 1.0) * 255.0).round() / 255.0];
        c.dims = [w, h, margin, bars];
        c.grid = [config.columns as f32, self.dpi, 0.0, 0.0];
        if let Some(gfx) = &mut self.gfx
            && gfx.draw(&c).is_err()
        {
            APP.gfx_lost.set(true);
        }
    }
}

/// The shell's own answer to "is a fullscreen app, game or presentation in front?"
fn fullscreen_in_front() -> bool {
    let state = unsafe { SHQueryUserNotificationState() };
    state.is_ok_and(|s| matches!(s, QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE))
}
