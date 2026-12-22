//! Audio analysis: turns mono samples into column heights.
//! No Windows code in here, so it is tested on its own (see examples/analysis_test.rs).

use std::f32::consts::TAU;

pub const MAX_COLS: usize = 96;
const FFT_N: usize = 2048;
const FFT_BITS: u32 = FFT_N.trailing_zeros();
const RING: usize = 4096;
const LOW_HZ: f32 = 30.0;
const HIGH_HZ: f32 = 16000.0;

pub struct Analyzer {
    /// Column heights, 0 to 1.
    pub levels: [f32; MAX_COLS],
    /// Centre frequency of each column.
    pub center_hz: [f32; MAX_COLS],
    cols: usize,
    rate: f32,
    write_pos: usize,
    peak_db: f32,
    ring: [f32; RING],
    hann: [f32; FFT_N],
    twiddle: [(f32, f32); FFT_N / 2],
    bins: [(f32, f32); FFT_N],
    edge: [f32; MAX_COLS + 1],
    tilt: [f32; MAX_COLS],
    velocity: [f32; MAX_COLS],
}

impl Analyzer {
    pub fn new(columns: usize, sample_rate: u32) -> Self {
        let rate = if sample_rate > 0 { sample_rate as f32 } else { 48000.0 };
        let mut a = Self {
            levels: [0.0; MAX_COLS],
            center_hz: [0.0; MAX_COLS],
            cols: 0,
            rate,
            write_pos: 0,
            peak_db: -40.0,
            ring: [0.0; RING],
            hann: std::array::from_fn(|i| 0.5 - 0.5 * (TAU * i as f32 / (FFT_N - 1) as f32).cos()),
            twiddle: std::array::from_fn(|k| {
                let angle = TAU * k as f32 / FFT_N as f32;
                (angle.cos(), -angle.sin())
            }),
            bins: [(0.0, 0.0); FFT_N],
            edge: [0.0; MAX_COLS + 1],
            tilt: [0.0; MAX_COLS],
            velocity: [0.0; MAX_COLS],
        };
        a.set_columns(columns);
        a
    }

    pub fn set_columns(&mut self, columns: usize) {
        self.cols = columns.clamp(1, MAX_COLS);
        let hz = |i: f32| LOW_HZ * (HIGH_HZ / LOW_HZ).powf(i / self.cols as f32);
        for i in 0..=self.cols {
            self.edge[i] = hz(i as f32) * FFT_N as f32 / self.rate;
        }
        for i in 0..self.cols {
            self.center_hz[i] = hz(i as f32 + 0.5);
            // lift the highs so they read as loud as the bass
            self.tilt[i] = 3.0 * (self.center_hz[i] / 1000.0).log2();
        }
        self.reset();
    }

    /// Drops every bar to nothing at once.
    pub fn reset(&mut self) {
        self.levels.fill(0.0);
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
        // Each column glides to its target on a critically damped spring (quick up, slow down), so it never
        // snaps or overshoots. Stepped in 4 ms slices to stay stable at any frame rate.
        let dt = dt.min(0.1);
        let steps = (dt / 0.004) as u32 + 1;
        let h = dt / steps as f32;
        let bars = self.levels.iter_mut().zip(&mut self.velocity).zip(&target);
        for ((level, vel), &goal) in bars.take(self.cols) {
            for _ in 0..steps {
                let w = if goal > *level { 38.0 } else { 14.0 };
                *vel += (w * w * (goal - *level) - 2.0 * w * *vel) * h;
                *level += *vel * h;
                if !(0.0..=1.0).contains(level) {
                    *level = level.clamp(0.0, 1.0);
                    *vel = 0.0;
                }
            }
        }
    }

    /// Fills `out` with the current loudness of each column, 0 to 1.
    fn measure(&mut self, dt: f32, out: &mut [f32; MAX_COLS]) {
        let start = self.write_pos.wrapping_sub(FFT_N);
        for i in 0..FFT_N {
            let slot = i.reverse_bits() >> (usize::BITS - FFT_BITS);
            self.bins[slot] = (self.ring[start.wrapping_add(i) % RING] * self.hann[i], 0.0);
        }
        self.fft();

        let full_scale = (FFT_N as f32 / 4.0).powi(2); // a full-scale sine reads 0 dB
        let mut loudest = -200.0f32;
        for c in 0..self.cols {
            let (lo, hi) = (self.edge[c], self.edge[c + 1]);
            let power = if hi - lo < 1.0 {
                // narrower than one FFT bin: interpolate
                let mid = (lo + hi) * 0.5;
                let (k, f) = (mid as usize, mid.fract());
                self.power(k) * (1.0 - f) + self.power(k + 1) * f
            } else {
                let (k0, k1) = (lo as usize, (hi.ceil() as usize).min(FFT_N / 2));
                (k0..k1).map(|k| self.power(k)).sum::<f32>() / k1.saturating_sub(k0).max(1) as f32
            };
            out[c] = 10.0 * (power / full_scale + 1e-20).log10() + self.tilt[c];
            loudest = loudest.max(out[c]);
        }
        // automatic gain: follow the loudest column, fall 6 dB a second, never below -60 dB
        self.peak_db = loudest.max(self.peak_db - 6.0 * dt).max(-60.0);
        for v in &mut out[..self.cols] {
            *v = ((*v - (self.peak_db - 42.0)) / 42.0).clamp(0.0, 1.0);
        }
    }

    fn power(&self, k: usize) -> f32 {
        let (re, im) = self.bins[k];
        re * re + im * im
    }

    fn fft(&mut self) {
        let mut half = 1;
        while half < FFT_N {
            let stride = FFT_N / (half * 2);
            for block in self.bins.chunks_exact_mut(half * 2) {
                let (a, b) = block.split_at_mut(half);
                for ((a, b), &(wr, wi)) in a.iter_mut().zip(b).zip(self.twiddle.iter().step_by(stride)) {
                    let t = (b.0 * wr - b.1 * wi, b.0 * wi + b.1 * wr);
                    *b = (a.0 - t.0, a.1 - t.1);
                    *a = (a.0 + t.0, a.1 + t.1);
                }
            }
            half *= 2;
        }
    }
}
