//! Audio analysis: turns mono samples into column heights.
//! No Windows code in here, so it is tested on its own (see examples/analysis_test.rs).

use std::f32::consts::{PI, TAU};

pub const MAX_COLS: usize = 96;
// Two windows on the same sound: the long one tells bass notes apart, the short one keeps the highs crisp.
const LONG: usize = 4096;
const SHORT: usize = 1024;
const RING: usize = 8192;
const LOW_HZ: f32 = 30.0;
const HIGH_HZ: f32 = 16000.0;
/// Column loudness is measured per this many hertz, whichever window it came from.
const REF_HZ: f32 = 23.4375;
/// From an empty bar to a full one.
const RANGE_DB: f32 = 38.0;
/// How much faster the gain rises when the whole row is over it.
const SPREAD: f32 = 200.0;

pub struct Analyzer {
    /// Column heights, 0 to 1.
    pub levels: [f32; MAX_COLS],
    /// How hard each column was just hit, 0 to 1. It leads the height, which has weight, and fades after it.
    pub hits: [f32; MAX_COLS],
    /// Centre frequency of each column.
    pub center_hz: [f32; MAX_COLS],
    cols: usize,
    rate: f32,
    write_pos: usize,
    peak_db: f32,
    ring: [f32; RING],
    twiddle: [(f32, f32); LONG / 2],
    long: Window<LONG>,
    short: Window<SHORT>,
    bins: [(f32, f32); LONG / 2],
    power: [f32; LONG / 2 + 1],
    edge: [f32; MAX_COLS + 1],
    tilt: [f32; MAX_COLS],
    /// How much of each column comes from the short window: none in the bass, all in the highs.
    crisp: [f32; MAX_COLS],
    /// The long window is only read up to this bin.
    long_bins: usize,
    /// Where each column is heading: jumps up with the sound, eases down after it.
    goal: [f32; MAX_COLS],
    velocity: [f32; MAX_COLS],
}

struct Window<const N: usize> {
    shape: [f32; N],
    /// Brings a full-scale sine to 1.
    scale: f32,
}

impl<const N: usize> Window<N> {
    /// Rises slowly and falls quickly, so the newest sound weighs most: the detail of a long window without its delay.
    fn new() -> Self {
        let peak = N as f32 * 0.8;
        let shape: [f32; N] = std::array::from_fn(|i| {
            let i = i as f32;
            let x = if i < peak { i / peak } else { (N as f32 - i) / (N as f32 - peak) };
            0.5 - 0.5 * (PI * x).cos()
        });
        Self { scale: (2.0 / shape.iter().sum::<f32>()).powi(2), shape }
    }
}

impl Analyzer {
    pub fn new(columns: usize, sample_rate: u32) -> Self {
        let rate = if sample_rate > 0 { sample_rate as f32 } else { 48000.0 };
        let mut a = Self {
            levels: [0.0; MAX_COLS],
            hits: [0.0; MAX_COLS],
            center_hz: [0.0; MAX_COLS],
            cols: 0,
            rate,
            write_pos: 0,
            peak_db: -40.0,
            ring: [0.0; RING],
            twiddle: std::array::from_fn(|k| {
                let angle = TAU * k as f32 / LONG as f32;
                (angle.cos(), -angle.sin())
            }),
            long: Window::new(),
            short: Window::new(),
            bins: [(0.0, 0.0); LONG / 2],
            power: [0.0; LONG / 2 + 1],
            edge: [0.0; MAX_COLS + 1],
            tilt: [0.0; MAX_COLS],
            crisp: [0.0; MAX_COLS],
            long_bins: 0,
            goal: [0.0; MAX_COLS],
            velocity: [0.0; MAX_COLS],
        };
        a.set_columns(columns);
        a
    }

    pub fn set_columns(&mut self, columns: usize) {
        self.cols = columns.clamp(1, MAX_COLS);
        let hz = |i: f32| LOW_HZ * (HIGH_HZ / LOW_HZ).powf(i / self.cols as f32);
        for i in 0..=self.cols {
            self.edge[i] = hz(i as f32);
        }
        for i in 0..self.cols {
            self.center_hz[i] = hz(i as f32 + 0.5);
            // lift the highs so they read as loud as the bass
            self.tilt[i] = 3.0 * (self.center_hz[i] / 1000.0).log2();
            // the short window takes over where a column is wide enough for it to see
            let width = (self.edge[i + 1] - self.edge[i]) * SHORT as f32 / self.rate;
            let x = ((width - 1.5) / 3.0).clamp(0.0, 1.0);
            self.crisp[i] = x * x * (3.0 - 2.0 * x);
        }
        let top = (0..self.cols).rfind(|&i| self.crisp[i] < 1.0).map_or(0.0, |i| self.edge[i + 1]);
        self.long_bins = ((top * LONG as f32 / self.rate) as usize + 3).min(LONG / 2);
        self.reset();
    }

    /// Drops every bar to nothing at once.
    pub fn reset(&mut self) {
        self.levels.fill(0.0);
        self.hits.fill(0.0);
        self.goal.fill(0.0);
        self.velocity.fill(0.0);
    }

    /// Takes audio as it arrives, in any chunk size.
    pub fn feed(&mut self, mono: impl IntoIterator<Item = f32>) {
        for s in mono {
            self.ring[self.write_pos % RING] = s;
            self.write_pos = self.write_pos.wrapping_add(1);
        }
    }

    /// Call once per displayed frame. `live` means audio arrived recently.
    pub fn frame(&mut self, dt: f32, live: bool) {
        let mut target = [0.0; MAX_COLS];
        if live {
            self.measure(dt, &mut target);
        }
        // The goal jumps up with the sound and eases down after it; the bar follows its goal on a critically
        // damped spring, so it never snaps, overshoots or trembles. Both are solved exactly, not stepped, so the
        // motion is the same at any frame rate.
        let fall = (-dt / 0.11).exp();
        let fade = (-dt / 0.14).exp();
        const W: f32 = 42.0;
        let settle = (-W * dt).exp();
        for c in 0..self.cols {
            let goal = target[c].max(target[c] + (self.goal[c] - target[c]) * fall);
            self.goal[c] = goal;
            self.hits[c] = (self.hits[c] * fade).max(((goal - self.levels[c]) * 2.0).clamp(0.0, 1.0));
            let away = self.levels[c] - goal;
            let push = (self.velocity[c] + W * away) * dt;
            self.levels[c] = goal + (away + push) * settle;
            self.velocity[c] = (self.velocity[c] - W * push) * settle;
            if goal < 1e-3 && self.levels[c] < 1e-3 {
                // at rest: exactly zero, so the picture stops changing
                (self.levels[c], self.velocity[c], self.goal[c]) = (0.0, 0.0, 0.0);
            }
            if self.hits[c] < 4e-3 {
                self.hits[c] = 0.0;
            }
        }
    }

    /// Fills `out` with the current loudness of each column, 0 to 1.
    fn measure(&mut self, dt: f32, out: &mut [f32; MAX_COLS]) {
        let (short_hz, long_hz) = (self.rate / SHORT as f32, self.rate / LONG as f32);
        let mut power = [0.0; MAX_COLS];
        spectrum(&self.short, &self.ring, self.write_pos, &self.twiddle, &mut self.bins, &mut self.power[..=SHORT / 2]);
        for c in (0..self.cols).filter(|&c| self.crisp[c] > 0.0) {
            let bins = &self.power[..=SHORT / 2];
            power[c] = self.crisp[c] * band(bins, self.edge[c] / short_hz, self.edge[c + 1] / short_hz, short_hz);
        }
        spectrum(
            &self.long,
            &self.ring,
            self.write_pos,
            &self.twiddle,
            &mut self.bins,
            &mut self.power[..self.long_bins],
        );
        for c in (0..self.cols).filter(|&c| self.crisp[c] < 1.0) {
            let bins = &self.power[..self.long_bins];
            power[c] += (1.0 - self.crisp[c]) * band(bins, self.edge[c] / long_hz, self.edge[c + 1] / long_hz, long_hz);
        }

        let mut loudest = -200.0f32;
        for c in 0..self.cols {
            out[c] = 10.0 * (power[c] + 1e-20).log10() + self.tilt[c];
            loudest = loudest.max(out[c]);
        }
        // Automatic gain: follow the loudest column, falling 6 dB a second, never below -60 dB. How fast it rises
        // depends on how many columns are over it. A drum hit is a few: it fills its own bars and leaves the others
        // where they are. Louder music is many: the gain follows at once instead of sending them all to the top.
        let over = out[..self.cols].iter().filter(|&&db| db > self.peak_db).count() as f32 / self.cols as f32;
        let rise = 1.0 - (-dt * (1.0 + SPREAD * over * over * over) / 0.15).exp();
        self.peak_db = if loudest > self.peak_db {
            self.peak_db + (loudest - self.peak_db) * rise
        } else {
            loudest.max(self.peak_db - 6.0 * dt)
        }
        .max(-60.0);
        for v in &mut out[..self.cols] {
            *v = soften(((*v - (self.peak_db - RANGE_DB)) / RANGE_DB).max(0.0));
        }
    }
}

/// Louder than full height is possible for a moment, while the gain catches up. Easing into the top keeps bars of
/// different loudness at different heights there instead of flattening them all against it.
fn soften(x: f32) -> f32 {
    const KNEE: f32 = 0.18;
    let over = (x - (1.0 - KNEE)).clamp(0.0, 2.0 * KNEE);
    x.min(1.0 - KNEE) + over - over * over / (4.0 * KNEE)
}

/// Mean power between two bin positions, in units that do not depend on `bin_hz`, the width of a bin.
fn band(power: &[f32], lo: f32, hi: f32, bin_hz: f32) -> f32 {
    let last = power.len() - 1;
    if lo + 0.5 >= last as f32 {
        // above what this sample rate can carry
        return 0.0;
    }
    let width = hi - lo;
    if width < 1.0 {
        // narrower than one bin: interpolate
        let mid = ((lo + hi) * 0.5).min(last as f32 - 1.0);
        let (k, f) = (mid as usize, mid.fract());
        return power[k] * (1.0 - f) + power[k + 1] * f;
    }
    // whole bins inside the band, and the parts of the ones it cuts through; bin k covers k - 0.5 to k + 0.5
    let (lo, hi) = (lo + 0.5, (hi + 0.5).min(last as f32));
    let (a, b) = (lo as usize, hi as usize);
    let mut sum = -power[a] * lo.fract() + power[b] * hi.fract();
    sum += power[a..b].iter().sum::<f32>();
    sum.max(0.0) / (width * bin_hz / REF_HZ).max(1.0)
}

/// Power spectrum of the newest N samples. The samples are real, so they are packed in pairs into a transform of
/// half the size and unpicked afterwards, as far as `power` reaches.
fn spectrum<const N: usize>(
    window: &Window<N>,
    ring: &[f32; RING],
    end: usize,
    twiddle: &[(f32, f32); LONG / 2],
    bins: &mut [(f32, f32); LONG / 2],
    power: &mut [f32],
) {
    let half = N / 2;
    let bins = &mut bins[..half];
    let start = end.wrapping_sub(N);
    let shift = usize::BITS - half.trailing_zeros();
    for (i, w) in window.shape.as_chunks::<2>().0.iter().enumerate() {
        let at = start.wrapping_add(2 * i);
        bins[i.reverse_bits() >> shift] = (ring[at % RING] * w[0], ring[at.wrapping_add(1) % RING] * w[1]);
    }
    let mut span = 1;
    while span < half {
        let stride = LONG / (span * 2);
        for block in bins.chunks_exact_mut(span * 2) {
            let (a, b) = block.split_at_mut(span);
            for ((a, b), &(wr, wi)) in a.iter_mut().zip(b).zip(twiddle.iter().step_by(stride)) {
                let t = (b.0 * wr - b.1 * wi, b.0 * wi + b.1 * wr);
                *b = (a.0 - t.0, a.1 - t.1);
                *a = (a.0 + t.0, a.1 + t.1);
            }
        }
        span *= 2;
    }
    for (k, out) in power.iter_mut().enumerate().take(half) {
        let (z, y) = (bins[k], bins[(half - k) % half]);
        let even = ((z.0 + y.0) * 0.5, (z.1 - y.1) * 0.5);
        let odd = ((z.1 + y.1) * 0.5, (y.0 - z.0) * 0.5);
        let (wr, wi) = twiddle[k * (LONG / N)];
        let re = even.0 + odd.0 * wr - odd.1 * wi;
        let im = even.1 + odd.0 * wi + odd.1 * wr;
        *out = (re * re + im * im) * window.scale;
    }
    if let Some(nyquist) = power.get_mut(half) {
        *nyquist = 0.0;
    }
}
