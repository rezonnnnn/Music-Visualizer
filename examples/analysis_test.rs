//! Runs a WAV file through the analyzer the way the app does (10 ms audio packets, 60 frames a second)
//! and prints what it saw as one line of JSON. Driven by tests/run_tests.py.

#[path = "../src/analysis.rs"]
mod analysis;
use analysis::{Analyzer, MAX_COLS};

fn u32_at(d: &[u8], p: usize) -> usize {
    u32::from_le_bytes(d[p..p + 4].try_into().unwrap()) as usize
}

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: analysis_test file.wav [columns]");
    let columns: usize = args.next().map_or(48, |c| c.parse().expect("columns is a number"));
    let d = std::fs::read(&path).expect("cannot open the file");

    // minimal WAV reader: 16-bit PCM only
    let (mut chans, mut rate, mut pos, mut pcm) = (0, 0, 12, None);
    while pos + 8 <= d.len() {
        let len = u32_at(&d, pos + 4);
        match &d[pos..pos + 4] {
            b"fmt " => (chans, rate) = (d[pos + 10] as usize, u32_at(&d, pos + 12)),
            b"data" => {
                pcm = Some(&d[pos + 8..pos + 8 + len]);
                break;
            }
            _ => {}
        }
        pos += 8 + len + (len & 1);
    }
    let pcm = pcm.filter(|_| chans > 0).expect("not a 16-bit PCM wav");
    let mono: Vec<f32> = pcm
        .chunks_exact(2 * chans)
        .map(|f| f.as_chunks().0.iter().map(|s| i16::from_le_bytes(*s) as f32 / 32768.0).sum::<f32>() / chans as f32)
        .collect();

    let mut an = Analyzer::new(columns, rate as u32);
    let frame_every = rate as f64 / 60.0;
    let mut next_frame = frame_every;
    let mut prev = [0.0f32; MAX_COLS];
    // biggest change of any column in one frame; tallest column seen
    let (mut max_step, mut top, mut fed) = (0.0f32, 0.0f32, 0usize);
    // lowest point of each column over the last two seconds
    let mut floor = [1.0f32; MAX_COLS];
    // most columns at the very top at once, once the first two seconds have settled
    let mut crowd = 0;
    let (mut spent, mut frames) = (std::time::Duration::ZERO, 0u32);
    for packet in mono.chunks(rate / 100) {
        an.feed(packet.iter().copied());
        fed += packet.len();
        while fed as f64 >= next_frame {
            let t = std::time::Instant::now();
            an.frame(1.0 / 60.0, true);
            spent += t.elapsed();
            frames += 1;
            for (level, prev) in an.levels.iter().zip(&mut prev) {
                max_step = max_step.max((level - *prev).abs());
                top = top.max(*level);
                *prev = *level;
            }
            if fed > 2 * rate {
                crowd = crowd.max(an.levels.iter().filter(|v| **v > 0.95).count());
            }
            if mono.len() - fed < 2 * rate {
                for (floor, level) in floor.iter_mut().zip(&an.levels) {
                    *floor = floor.min(*level);
                }
            }
            next_frame += frame_every;
        }
    }
    let lv = &an.levels[..columns];
    let best = (0..columns).fold(0, |b, c| if lv[c] > lv[b] { c } else { b });
    let list = |v: &[f32]| v.iter().map(|v| format!("{v:.3}")).collect::<Vec<_>>().join(",");
    println!(
        "{{\"seconds\":{:.2},\"us_per_frame\":{:.1},\"peak_col\":{best},\"peak_hz\":{:.1},\"lv_max\":{:.3},\"lv_min\":{:.3},\"lv_top\":{top:.3},\"max_step\":{max_step:.3},\"crowd\":{crowd},\"lv\":[{}],\"floor\":[{}]}}",
        mono.len() as f64 / rate as f64,
        spent.as_secs_f64() * 1e6 / frames.max(1) as f64,
        an.center_hz[best],
        lv[best],
        lv.iter().copied().fold(1.0, f32::min),
        list(lv),
        list(&floor[..columns])
    );
}
