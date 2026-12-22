//! Speaker loopback: reads whatever the default output device is playing.

use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::System::Com::*;
use windows::core::{PWSTR, Result};

use crate::analysis::Analyzer;

const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

pub struct Audio {
    devices: Option<IMMDeviceEnumerator>,
    stream: Option<Stream>,
    last_packet: Option<Instant>,
    last_loud: Option<Instant>,
    test_signal: TestSignal,
}

struct Stream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    device_id: Vec<u16>,
    sample: Sample,
    channels: usize,
    rate: u32,
}

#[derive(Clone, Copy)]
enum Sample {
    Float32,
    Int16,
    Unsupported,
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

impl Audio {
    pub fn new() -> Self {
        let devices = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok();
        Self { devices, stream: None, last_packet: None, last_loud: None, test_signal: TestSignal::default() }
    }

    pub fn is_open(&self) -> bool {
        self.stream.is_some()
    }

    /// (Re)opens the default device if there is none open or `check_default` finds that it changed.
    /// Returns the sample rate when a stream was opened.
    pub fn refresh(&mut self, check_default: bool) -> Option<u32> {
        if self.is_open() && !check_default {
            return None;
        }
        let device = unsafe { self.devices.as_ref()?.GetDefaultAudioEndpoint(eRender, eConsole) };
        if let Some(open) = &self.stream {
            // no default device right now: keep the current stream, reading it will tell when it is gone
            let id = device.as_ref().ok().and_then(|d| device_id(d).ok())?;
            if id == open.device_id {
                return None;
            }
        }
        self.stream = None;
        self.stream = Stream::open(&device.ok()?).ok();
        self.stream.as_ref().map(|s| s.rate)
    }

    /// Hands all waiting audio to the analyzer.
    pub fn read(&mut self, analyzer: &mut Analyzer) {
        let Some(stream) = &self.stream else { return };
        match stream.drain(analyzer) {
            Ok(None) => {}
            Ok(Some(peak)) => {
                let now = Instant::now();
                self.last_packet = Some(now);
                if peak > 1e-4 {
                    self.last_loud = Some(now);
                }
            }
            Err(_) => self.stream = None, // device went away; the once-a-second check reopens it
        }
    }

    /// Loopback sends nothing while nothing plays.
    pub fn is_live(&self) -> bool {
        self.last_packet.is_some_and(|t| t.elapsed() < Duration::from_millis(150))
    }

    /// Sound is arriving and it was audible within the last second and a half.
    pub fn is_playing(&self) -> bool {
        self.is_live() && self.last_loud.is_some_and(|t| t.elapsed() < Duration::from_millis(1500))
    }

    /// Test machines have no sound card. This stands in for real audio: a 120 BPM kick with hats.
    pub fn feed_test_signal(&mut self, analyzer: &mut Analyzer) {
        let now = Instant::now();
        let rate = self.stream.as_ref().map_or(48000, |s| s.rate);
        self.test_signal.feed(now, rate, analyzer);
        self.last_packet = Some(now);
        self.last_loud = Some(now);
    }
}

impl Stream {
    fn open(device: &IMMDevice) -> Result<Self> {
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let format = client.GetMixFormat()?;
            let f = *format;
            let tag = if f.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE {
                // the first field of an extensible format's id is the plain format tag
                (*format.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat.data1 as u16
            } else {
                f.wFormatTag
            };
            let sample = match (tag == WAVE_FORMAT_IEEE_FLOAT, f.wBitsPerSample) {
                (true, 32) => Sample::Float32,
                (false, 16) => Sample::Int16,
                _ => Sample::Unsupported,
            };
            // 1 second buffer, so the idle loop can poll four times a second without losing audio
            let started =
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 10_000_000, 0, format, None);
            CoTaskMemFree(Some(format.cast()));
            started?;
            let capture = client.GetService()?;
            client.Start()?;
            let device_id = device_id(device)?;
            Ok(Self { client, capture, device_id, sample, channels: f.nChannels as usize, rate: f.nSamplesPerSec })
        }
    }

    /// Returns the loudest sample seen, or `None` when no audio was waiting.
    fn drain(&self, analyzer: &mut Analyzer) -> Result<Option<f32>> {
        let mut heard = None;
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let mut peak = heard.unwrap_or(0.0f32);
                let samples = frames as usize * self.channels;
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                match self.sample {
                    Sample::Float32 if !silent => {
                        let pcm = std::slice::from_raw_parts(data.cast::<f32>(), samples);
                        analyzer.feed(mono(pcm, self.channels, |s| s, &mut peak));
                    }
                    Sample::Int16 if !silent => {
                        let pcm = std::slice::from_raw_parts(data.cast::<i16>(), samples);
                        analyzer.feed(mono(pcm, self.channels, |s| s as f32 / 32768.0, &mut peak));
                    }
                    _ => analyzer.feed((0..frames).map(|_| 0.0)),
                }
                heard = Some(peak);
                self.capture.ReleaseBuffer(frames)?;
            }
        }
        Ok(heard)
    }
}

/// Mixes interleaved samples down to one channel, keeping track of the peak.
fn mono<'a, T: Copy>(
    pcm: &'a [T],
    channels: usize,
    to_f32: impl Fn(T) -> f32 + 'a,
    peak: &'a mut f32,
) -> impl Iterator<Item = f32> + 'a {
    pcm.chunks_exact(channels).map(move |frame| {
        let s = frame.iter().map(|&s| to_f32(s)).sum::<f32>() / channels as f32;
        *peak = peak.max(s.abs());
        s
    })
}

fn device_id(device: &IMMDevice) -> Result<Vec<u16>> {
    unsafe {
        let id: PWSTR = device.GetId()?;
        let copy = id.as_wide().to_vec();
        CoTaskMemFree(Some(id.0.cast()));
        Ok(copy)
    }
}

#[derive(Default)]
struct TestSignal {
    last: Option<Instant>,
    phase: f64,
    noise: u32,
}

impl TestSignal {
    fn feed(&mut self, now: Instant, rate: u32, analyzer: &mut Analyzer) {
        let dt = self.last.map_or(0.016, |t| (now - t).as_secs_f64());
        self.last = Some(now);
        let dt = if dt > 0.5 { 0.016 } else { dt };
        let n = ((rate as f64 * dt) as u32).min(4800);
        let (phase, mut noise) = (self.phase, self.noise);
        analyzer.feed((0..n).map(|i| {
            let t = phase + i as f64 / rate as f64;
            let (beat, hat) = (t % 0.5, (t + 0.25) % 0.5);
            noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
            let hiss = (noise >> 16) as f64 / 32768.0 - 1.0;
            let kick = (std::f64::consts::TAU * 55.0 * beat).sin() * (-beat * 14.0).exp();
            (0.4 * kick + 0.1 * hiss * (-hat * 60.0).exp()) as f32
        }));
        self.noise = noise;
        self.phase += n as f64 / rate as f64;
    }
}
