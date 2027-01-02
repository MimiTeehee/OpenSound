//! Low-latency streaming WASAPI (`cpal`) + `symphonia` audio engine with transparent
//! `ffmpeg` PCM fallback (for Opus/WebM/WMA), sample-accurate seeking, A-B loop,
//! mono fold-down, real-time stereo L/R peak/RMS metering, GUI-independent background
//! playlist auto-advance (works cleanly even when hidden on an inactive NyanWM workspace!),
//! and safe handle suspension for in-place tagging/renaming of the currently playing track.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use symphonia::core::audio::{AudioBufferRef, Signal};
use symphonia::core::codecs::{CodecParameters, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

pub const LIVE_PCM_LEN: usize = 512;
pub const LIVE_STEREO_LEN: usize = 1024;
pub const SPECTRUM_BANDS: usize = 48;
pub const STEREO_BALANCE_BANDS: usize = 16;

/// Computes Pearson stereo phase correlation `Σ(L·R) / sqrt(ΣL² · ΣR²)` in `[-1.0, +1.0]`.
/// Returns `+1.0` for mono (`L == R`), `-1.0` for polarity-inverted stereo (`L == -R`),
/// and `0.0` for uncorrelated / orthogonal signals or silence.
pub fn compute_stereo_correlation(l: &[f32], r: &[f32]) -> f32 {
    let n = l.len().min(r.len());
    if n == 0 {
        return 0.0;
    }
    let mut sum_lr = 0.0f64;
    let mut sum_l2 = 0.0f64;
    let mut sum_r2 = 0.0f64;
    for i in 0..n {
        let lv = if l[i].is_finite() { l[i] as f64 } else { 0.0 };
        let rv = if r[i].is_finite() { r[i] as f64 } else { 0.0 };
        sum_lr += lv * rv;
        sum_l2 += lv * lv;
        sum_r2 += rv * rv;
    }
    let denom = (sum_l2 * sum_r2).sqrt();
    if denom < 1e-9 {
        0.0
    } else {
        (sum_lr / denom).clamp(-1.0, 1.0) as f32
    }
}

/// Computes momentary loudness approximation (LUFS-M style, `-60.0..=0.0`) from stereo L/R frames.
pub fn compute_momentary_lufs(l: &[f32], r: &[f32]) -> f32 {
    let n = l.len().min(r.len());
    if n == 0 {
        return -60.0;
    }
    let mut sq_l = 0.0f64;
    let mut sq_r = 0.0f64;
    for i in 0..n {
        let lv = if l[i].is_finite() { l[i] as f64 } else { 0.0 };
        let rv = if r[i].is_finite() { r[i] as f64 } else { 0.0 };
        sq_l += lv * lv;
        sq_r += rv * rv;
    }
    let mean_energy = (sq_l + sq_r) / (n as f64);
    if mean_energy < 1e-9 {
        -60.0
    } else {
        (-0.691 + 10.0 * mean_energy.log10()).clamp(-60.0, 0.0) as f32
    }
}

/// Finds a phase-locked rising zero-crossing trigger index in `samples` such that at least
/// `window_len` samples remain after the trigger. Prefers the strongest rising slope near
/// the start of the searchable range so the oscilloscope stays rock-steady.
pub fn find_oscilloscope_trigger(samples: &[f32], window_len: usize) -> usize {
    if samples.len() <= window_len || window_len < 4 {
        return 0;
    }
    let max_start = samples.len() - window_len;
    let mut best_idx = 0usize;
    let mut best_slope = 0.0f32;
    let mut found = false;
    for i in 1..=max_start {
        let prev = samples[i - 1];
        let curr = samples[i];
        if prev <= 0.0 && curr > 0.0 {
            let slope = curr - prev;
            if !found || slope > best_slope * 1.15 {
                best_idx = i;
                best_slope = slope;
                found = true;
                // Lock onto first clean rising crossing above noise floor for minimal jitter
                if slope >= 0.02 {
                    break;
                }
            }
        }
    }
    best_idx
}

/// Center frequency in Hz for log-spaced live spectrum band `band` (`0..SPECTRUM_BANDS`).
pub fn spectrum_band_freq(band: usize, sample_rate: u32) -> f32 {
    let sr = sample_rate.max(8_000) as f32;
    let f_min = 40.0f32;
    let f_max = (sr * 0.45).min(16_000.0).max(200.0);
    let t = (band.min(SPECTRUM_BANDS - 1)) as f32 / (SPECTRUM_BANDS - 1) as f32;
    f_min * (f_max / f_min).powf(t)
}

/// Precomputed Hann window and Goertzel coefficients for zero-alloc, zero-trig
/// 48-band real-time spectrum analysis cached per `sample_rate`.
pub struct SpectrumLut {
    pub sample_rate: u32,
    pub hann: [f32; LIVE_PCM_LEN],
    pub coeffs: [f32; SPECTRUM_BANDS],
}

impl SpectrumLut {
    pub fn new(sample_rate: u32) -> Self {
        let sr_u32 = sample_rate.max(8_000);
        let sr = sr_u32 as f32;
        let inv_n_minus_1 = 1.0 / (LIVE_PCM_LEN - 1) as f32;
        let mut hann = [0.0f32; LIVE_PCM_LEN];
        for (i, w) in hann.iter_mut().enumerate() {
            *w = 0.5 * (1.0 - (std::f32::consts::TAU * i as f32 * inv_n_minus_1).cos());
        }
        let mut coeffs = [0.0f32; SPECTRUM_BANDS];
        for (b, c) in coeffs.iter_mut().enumerate() {
            let freq = spectrum_band_freq(b, sr_u32);
            let omega = std::f32::consts::TAU * freq / sr;
            *c = 2.0 * omega.cos();
        }
        Self {
            sample_rate: sr_u32,
            hann,
            coeffs,
        }
    }
}

/// Computes `SPECTRUM_BANDS` (48) log-spaced normalized magnitude bars in `[0.0, 1.0]`
/// using precomputed `SpectrumLut` and an inverted 8-band chunked loop (SIMD-vectorizable,
/// zero trig/pow calls, zero heap allocations).
pub fn compute_live_spectrum_bands_with_lut(
    pcm: &[f32],
    lut: &SpectrumLut,
) -> [f32; SPECTRUM_BANDS] {
    let mut bands = [0.0f32; SPECTRUM_BANDS];
    let n = pcm.len();
    if n < 8 {
        return bands;
    }

    let mut s1 = [0.0f32; SPECTRUM_BANDS];
    let mut s2 = [0.0f32; SPECTRUM_BANDS];
    let coeffs = &lut.coeffs;

    if n == LIVE_PCM_LEN {
        for i in 0..LIVE_PCM_LEN {
            let s = pcm[i];
            let x = if s.is_finite() { s * lut.hann[i] } else { 0.0 };
            for c_base in (0..SPECTRUM_BANDS).step_by(8) {
                for k in 0..8 {
                    let b = c_base + k;
                    let s0 = x + coeffs[b] * s1[b] - s2[b];
                    s2[b] = s1[b];
                    s1[b] = s0;
                }
            }
        }
    } else {
        let inv_n_minus_1 = 1.0 / (n - 1) as f32;
        for (i, &s) in pcm.iter().enumerate() {
            let w = 0.5 * (1.0 - (std::f32::consts::TAU * i as f32 * inv_n_minus_1).cos());
            let x = if s.is_finite() { s * w } else { 0.0 };
            for c_base in (0..SPECTRUM_BANDS).step_by(8) {
                for k in 0..8 {
                    let b = c_base + k;
                    let s0 = x + coeffs[b] * s1[b] - s2[b];
                    s2[b] = s1[b];
                    s1[b] = s0;
                }
            }
        }
    }

    let norm = 4.0 / n as f32;
    for b in 0..SPECTRUM_BANDS {
        let power = (s1[b] * s1[b] + s2[b] * s2[b] - coeffs[b] * s1[b] * s2[b]).max(0.0);
        let mag = power.sqrt() * norm;
        if mag > 1e-6 {
            let db = 20.0 * mag.log10();
            bands[b] = ((db + 54.0) / 54.0).clamp(0.0, 1.0);
        }
    }
    bands
}

/// Computes `SPECTRUM_BANDS` (48) log-spaced normalized magnitude bars in `[0.0, 1.0]`
/// from a mono PCM slice using a Hann-windowed Goertzel bank. Intended to be called
/// ONLY when `VisualizerPreset::LiveSpectrum` is active & playing (zero cost otherwise).
pub fn compute_live_spectrum_bands(pcm: &[f32], sample_rate: u32) -> [f32; SPECTRUM_BANDS] {
    if pcm.len() < 8 {
        return [0.0f32; SPECTRUM_BANDS];
    }
    let lut = SpectrumLut::new(sample_rate);
    compute_live_spectrum_bands_with_lut(pcm, &lut)
}

/// Per-frequency-band stereo panning & stereo width metrics.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StereoBalanceBand {
    /// L/R pan balance in `[-1.0, +1.0]` (`-1.0` = left, `0.0` = center, `+1.0` = right).
    pub pan: f32,
    /// Stereo width `Side / (Mid + Side)` in `[0.0, 1.0]` (`0.0` = mono, `1.0` = full side).
    pub width: f32,
    /// Normalized band magnitude in `[0.0, 1.0]`.
    pub level: f32,
}

/// Center frequency in Hz for log-spaced stereo balance band `band` (`0..STEREO_BALANCE_BANDS`).
pub fn stereo_balance_band_freq(band: usize, sample_rate: u32) -> f32 {
    let sr = sample_rate.max(8_000) as f32;
    let f_min = 50.0f32;
    let f_max = (sr * 0.45).min(16_000.0).max(200.0);
    let t = (band.min(STEREO_BALANCE_BANDS - 1)) as f32 / (STEREO_BALANCE_BANDS - 1) as f32;
    f_min * (f_max / f_min).powf(t)
}

/// Computes `STEREO_BALANCE_BANDS` (16) frequency-dependent stereo pan, width, and level bars
/// from stereo L/R PCM slices using a complex Hann-windowed Goertzel bank.
pub fn compute_stereo_balance_bands(
    l: &[f32],
    r: &[f32],
    sample_rate: u32,
) -> [StereoBalanceBand; STEREO_BALANCE_BANDS] {
    let mut out = [StereoBalanceBand::default(); STEREO_BALANCE_BANDS];
    let n = l.len().min(r.len());
    if n < 8 {
        return out;
    }
    let sr = sample_rate.max(8_000) as f32;
    let inv_n_minus_1 = 1.0 / (n - 1) as f32;
    let mut l_win = Vec::with_capacity(n);
    let mut r_win = Vec::with_capacity(n);
    for i in 0..n {
        let w = 0.5 * (1.0 - (std::f32::consts::TAU * i as f32 * inv_n_minus_1).cos());
        let lv = if l[i].is_finite() { l[i] } else { 0.0 };
        let rv = if r[i].is_finite() { r[i] } else { 0.0 };
        l_win.push(lv * w);
        r_win.push(rv * w);
    }

    let norm = 4.0 / n as f32;
    for (b, slot) in out.iter_mut().enumerate() {
        let freq = stereo_balance_band_freq(b, sample_rate);
        let omega = std::f32::consts::TAU * freq / sr;
        let cos_w = omega.cos();
        let sin_w = omega.sin();
        let coeff = 2.0 * cos_w;

        let mut ls1 = 0.0f32;
        let mut ls2 = 0.0f32;
        let mut rs1 = 0.0f32;
        let mut rs2 = 0.0f32;
        for i in 0..n {
            let ls0 = l_win[i] + coeff * ls1 - ls2;
            ls2 = ls1;
            ls1 = ls0;
            let rs0 = r_win[i] + coeff * rs1 - rs2;
            rs2 = rs1;
            rs1 = rs0;
        }

        let re_l = ls1 - ls2 * cos_w;
        let im_l = ls2 * sin_w;
        let re_r = rs1 - rs2 * cos_w;
        let im_r = rs2 * sin_w;

        let mag_l = re_l.hypot(im_l);
        let mag_r = re_r.hypot(im_r);
        let peak_mag = mag_l.max(mag_r) * norm;
        if peak_mag <= 1e-6 {
            continue;
        }

        let db = 20.0 * peak_mag.log10();
        let level = ((db + 54.0) / 54.0).clamp(0.0, 1.0);
        if level <= 0.001 {
            continue;
        }

        let lr_sum = mag_l + mag_r;
        let pan = if lr_sum > 1e-9 {
            ((mag_r - mag_l) / lr_sum).clamp(-1.0, 1.0)
        } else {
            0.0
        };

        let mid = 0.5 * (re_l + re_r).hypot(im_l + im_r);
        let side = 0.5 * (re_r - re_l).hypot(im_r - im_l);
        let ms_sum = mid + side;
        let width = if ms_sum > 1e-9 {
            (side / ms_sum).clamp(0.0, 1.0)
        } else {
            0.0
        };

        *slot = StereoBalanceBand { pan, width, level };
    }
    out
}

#[derive(Debug, Clone, Default)]
pub struct AudioTechInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: Option<u32>,
    pub bitrate_kbps: Option<u32>,
    pub is_lossless: bool,
    pub codec_label: String,
    pub duration_secs: f64,
}

impl AudioTechInfo {
    /// Resonic-style technical header string, e.g. `16-bit, 48000 Hz, Stereo, Lossless, 1536 kbps`.
    pub fn resonic_summary(&self) -> String {
        if self.sample_rate == 0 {
            return String::new();
        }
        let mut parts = Vec::with_capacity(5);
        if let Some(bits) = self.bits_per_sample {
            parts.push(format!("{bits}-bit"));
        } else if !self.codec_label.is_empty() {
            parts.push(self.codec_label.clone());
        }
        parts.push(format!("{} Hz", self.sample_rate));
        parts.push(match self.channels {
            1 => "Mono".to_string(),
            2 => "Stereo".to_string(),
            n => format!("{n} ch"),
        });
        parts.push(if self.is_lossless { "Lossless" } else { "Lossy" }.to_string());
        if let Some(kbps) = self.bitrate_kbps {
            if kbps > 0 {
                parts.push(format!("{kbps} kbps"));
            }
        }
        parts.join(", ")
    }
}

#[derive(Debug, Clone, Copy)]
pub struct StereoMeters {
    pub peak_l: f32,
    pub peak_r: f32,
    pub rms_l: f32,
    pub rms_r: f32,
    pub correlation: f32,
    pub lufs_m: f32,
}

impl Default for StereoMeters {
    fn default() -> Self {
        Self {
            peak_l: 0.0,
            peak_r: 0.0,
            rms_l: 0.0,
            rms_r: 0.0,
            correlation: 0.0,
            lufs_m: -60.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlaybackSnapshot {
    pub path: Option<PathBuf>,
    pub playing: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub tech: AudioTechInfo,
    pub meters: StereoMeters,
    pub loop_a: Option<f64>,
    pub loop_b: Option<f64>,
    #[allow(dead_code)]
    pub finished_gen: u64,
    pub last_error: Option<String>,
}

#[allow(dead_code)]
enum DecoderCmd {
    Load { path: PathBuf, start_secs: f64, auto_play: bool },
    Seek(f64),
    Stop,
    AdvanceNext,
    AdvancePrev,
    SuspendHandle(Arc<(Mutex<bool>, Condvar)>),
    Wake,
}

enum StreamCmd {
    Play,
    PauseAfterIdle,
}

pub const AUDIO_RING_CAP: usize = 262_144;
const AUDIO_RING_MASK: usize = AUDIO_RING_CAP - 1;

/// Lock-free power-of-2 SPSC ring buffer for interleaved stereo f32 PCM samples.
/// Uses `AtomicU32` slots (plain `mov` on x86-64, zero `unsafe`) and an even/odd
/// `generation` counter so Seek/Load/Stop clears never block the WASAPI callback.
struct SpscRingBuffer {
    samples: Box<[AtomicU32; AUDIO_RING_CAP]>,
    read_idx: AtomicUsize,
    write_idx: AtomicUsize,
    src_rate: AtomicU32,
    eof: AtomicBool,
    generation: AtomicU64,
}

impl SpscRingBuffer {
    fn new(src_rate: u32) -> Self {
        let mut v = Vec::with_capacity(AUDIO_RING_CAP);
        v.resize_with(AUDIO_RING_CAP, || AtomicU32::new(0));
        let samples: Box<[AtomicU32; AUDIO_RING_CAP]> = v
            .into_boxed_slice()
            .try_into()
            .unwrap_or_else(|_| unreachable!());
        Self {
            samples,
            read_idx: AtomicUsize::new(0),
            write_idx: AtomicUsize::new(0),
            src_rate: AtomicU32::new(src_rate.max(8_000)),
            eof: AtomicBool::new(false),
            generation: AtomicU64::new(0),
        }
    }

    fn clear_and_set(&self, src_rate: u32) {
        let g = self.generation.load(Ordering::Relaxed);
        self.generation.store(g.wrapping_add(1), Ordering::Release);
        self.read_idx.store(0, Ordering::Relaxed);
        self.write_idx.store(0, Ordering::Relaxed);
        self.src_rate.store(src_rate.max(8_000), Ordering::Relaxed);
        self.eof.store(false, Ordering::Relaxed);
        self.generation.store(g.wrapping_add(2), Ordering::Release);
    }

    fn clear(&self) {
        let g = self.generation.load(Ordering::Relaxed);
        self.generation.store(g.wrapping_add(1), Ordering::Release);
        self.read_idx.store(0, Ordering::Relaxed);
        self.write_idx.store(0, Ordering::Relaxed);
        self.eof.store(false, Ordering::Relaxed);
        self.generation.store(g.wrapping_add(2), Ordering::Release);
    }

    #[inline]
    fn len(&self) -> usize {
        let r = self.read_idx.load(Ordering::Acquire);
        let w = self.write_idx.load(Ordering::Acquire);
        w.wrapping_sub(r).min(AUDIO_RING_CAP)
    }

    #[inline]
    fn free_space(&self) -> usize {
        AUDIO_RING_CAP.saturating_sub(self.len()) & !1
    }

    fn push_slice(&self, data: &[f32]) -> usize {
        let w = self.write_idx.load(Ordering::Relaxed);
        let r = self.read_idx.load(Ordering::Acquire);
        let used = w.wrapping_sub(r);
        if used >= AUDIO_RING_CAP {
            return 0;
        }
        let free = (AUDIO_RING_CAP - used) & !1;
        let to_write = (data.len() & !1).min(free);
        for (i, &val) in data[..to_write].iter().enumerate() {
            self.samples[w.wrapping_add(i) & AUDIO_RING_MASK].store(val.to_bits(), Ordering::Relaxed);
        }
        if to_write > 0 {
            self.write_idx.store(w.wrapping_add(to_write), Ordering::Release);
        }
        to_write
    }
}

fn xorshift64(state: &mut u64) -> u64 {
    let mut x = if *state == 0 {
        0x9E37_79B9_7F4A_7C15
    } else {
        *state
    };
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

fn fresh_shuffle_seed() -> u64 {
    static NONCE: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x517C_C1B7_2722_0A95);
    let n = NONCE.fetch_add(1, Ordering::Relaxed);
    let mut s = nanos ^ n.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    xorshift64(&mut s)
}

/// Non-repeating Fisher-Yates shuffle queue with pinned current track at slot 0
/// and repeat-free reshuffling on wrap-around.
#[derive(Debug, Clone)]
pub struct ShuffleQueue {
    pub order: Vec<usize>,
    pub cursor: usize,
    rng: u64,
}

impl ShuffleQueue {
    pub fn new() -> Self {
        Self::with_seed(fresh_shuffle_seed())
    }

    pub fn with_seed(seed: u64) -> Self {
        Self {
            order: Vec::new(),
            cursor: usize::MAX,
            rng: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    fn fisher_yates(&mut self, len: usize) {
        self.order.clear();
        self.order.extend(0..len);
        if len <= 1 {
            return;
        }
        for i in (1..len).rev() {
            let j = (xorshift64(&mut self.rng) as usize) % (i + 1);
            self.order.swap(i, j);
        }
    }

    /// Rebuilds a full permutation of `0..len`, pinning `current_track` at slot `0`
    /// so advancing next never immediately repeats the currently playing song.
    pub fn rebuild(&mut self, len: usize, current_track: Option<usize>) {
        if len == 0 {
            self.order.clear();
            self.cursor = usize::MAX;
            return;
        }
        self.fisher_yates(len);
        if let Some(cur) = current_track.filter(|&c| c < len) {
            if let Some(pos) = self.order.iter().position(|&v| v == cur) {
                self.order.swap(0, pos);
            }
            self.cursor = 0;
        } else {
            self.cursor = usize::MAX;
        }
    }

    /// Moves cursor to `track_idx` within the existing permutation without reshuffling.
    pub fn sync_to_track(&mut self, len: usize, track_idx: usize) {
        if len == 0 || track_idx >= len {
            return;
        }
        if self.order.len() != len {
            self.rebuild(len, Some(track_idx));
            return;
        }
        if let Some(pos) = self.order.iter().position(|&v| v == track_idx) {
            self.cursor = pos;
        } else {
            self.rebuild(len, Some(track_idx));
        }
    }

    /// Steps forward (`step_back == false`) or backward (`step_back == true`) through
    /// the shuffled queue, reshuffling cleanly on forward wrap-around without repeating
    /// the just-finished track.
    pub fn step(&mut self, len: usize, cur_track: Option<usize>, step_back: bool) -> Option<usize> {
        if len == 0 {
            self.order.clear();
            self.cursor = usize::MAX;
            return None;
        }
        if len == 1 {
            self.order.clear();
            self.order.push(0);
            self.cursor = 0;
            return Some(0);
        }
        if self.order.len() != len {
            self.rebuild(len, cur_track);
        } else if let Some(cur) = cur_track.filter(|&c| c < len) {
            if self.cursor >= len || self.order[self.cursor] != cur {
                self.sync_to_track(len, cur);
            }
        }

        if self.cursor >= len {
            self.cursor = if step_back { len - 1 } else { 0 };
            return Some(self.order[self.cursor]);
        }

        if step_back {
            if self.cursor > 0 {
                self.cursor -= 1;
            } else {
                self.cursor = len - 1;
            }
            Some(self.order[self.cursor])
        } else if self.cursor + 1 < len {
            self.cursor += 1;
            Some(self.order[self.cursor])
        } else {
            let last_played = self.order[self.cursor];
            self.fisher_yates(len);
            if self.order[0] == last_played {
                let swap_idx = 1 + (xorshift64(&mut self.rng) as usize) % (len - 1);
                self.order.swap(0, swap_idx);
            }
            self.cursor = 0;
            Some(self.order[0])
        }
    }
}

struct SharedPlayback {
    queue: SpscRingBuffer,
    playing: AtomicBool,
    muted: AtomicBool,
    mono: AtomicBool,
    loop_track: AtomicBool,
    auto_advance: AtomicBool,
    shuffle: AtomicBool,
    volume_bits: AtomicU32,
    /// Current playback position in milliseconds.
    pos_ms: AtomicU64,
    /// Track total duration in milliseconds.
    dur_ms: AtomicU64,
    /// A-B loop points in milliseconds (`u64::MAX` = unset).
    loop_a_ms: AtomicU64,
    loop_b_ms: AtomicU64,
    /// Incremented whenever playback reaches EOF (when `loop_track` is false).
    finished_gen: AtomicU64,
    /// Live stereo peak/RMS/correlation/LUFS levels (f32 bits).
    peak_l: AtomicU32,
    peak_r: AtomicU32,
    rms_l: AtomicU32,
    rms_r: AtomicU32,
    correlation: AtomicU32,
    lufs_m: AtomicU32,
    /// Lock-free 1024-frame stereo L/R ring buffer for oscilloscope, vectorscope, spectrum & spectrogram.
    live_pcm_l: Box<[AtomicU32; LIVE_STEREO_LEN]>,
    live_pcm_r: Box<[AtomicU32; LIVE_STEREO_LEN]>,
    live_pcm_head: AtomicUsize,
    out_sample_rate: AtomicU32,
    /// Ordered playable track queue for zero-GUI background autoplay across workspaces.
    playlist: Mutex<Vec<PathBuf>>,
    playlist_idx: AtomicUsize,
    /// Non-repeating shuffle queue & mirrored cursor.
    shuffle_queue: Mutex<ShuffleQueue>,
    shuffle_cursor: AtomicUsize,
    /// Current track path & tech info.
    meta: Mutex<(Option<PathBuf>, AudioTechInfo, Option<String>)>,
    /// Wake-on-drain flag so `decoder_thread` blocks on `cmd_rx.recv()` when idle/full.
    decoder_wake_pending: AtomicBool,
    stream_tx: Mutex<Option<std::sync::mpsc::Sender<StreamCmd>>>,
    decoder_tx: Mutex<Option<std::sync::mpsc::Sender<DecoderCmd>>>,
}

impl SharedPlayback {
    fn set_playing_state(&self, play: bool) {
        self.playing.store(play, Ordering::Release);
        if let Ok(g) = self.stream_tx.lock() {
            if let Some(ref tx) = *g {
                let _ = tx.send(if play {
                    StreamCmd::Play
                } else {
                    StreamCmd::PauseAfterIdle
                });
            }
        }
        if play {
            self.wake_decoder();
        }
    }

    fn ensure_stream_playing_if_active(&self) {
        if self.playing.load(Ordering::Acquire) {
            if let Ok(g) = self.stream_tx.lock() {
                if let Some(ref tx) = *g {
                    let _ = tx.send(StreamCmd::Play);
                }
            }
        }
    }

    fn wake_decoder(&self) {
        if !self.decoder_wake_pending.swap(true, Ordering::AcqRel) {
            if let Ok(g) = self.decoder_tx.lock() {
                if let Some(ref tx) = *g {
                    let _ = tx.send(DecoderCmd::Wake);
                }
            }
        }
    }

    fn current_playlist_index(&self, tracks: &[PathBuf]) -> Option<usize> {
        let stored = self.playlist_idx.load(Ordering::Acquire);
        if stored < tracks.len() {
            return Some(stored);
        }
        self.meta
            .lock()
            .ok()
            .and_then(|m| m.0.clone())
            .and_then(|cp| tracks.iter().position(|p| path_eq_ci(p, &cp)))
    }

    fn set_shuffle(&self, on: bool) {
        self.shuffle.store(on, Ordering::Release);
        if on {
            let (len, cur_idx) = self
                .playlist
                .lock()
                .map(|pl| (pl.len(), self.current_playlist_index(&pl)))
                .unwrap_or((0, None));
            if let Ok(mut sq) = self.shuffle_queue.lock() {
                sq.rebuild(len, cur_idx);
                self.shuffle_cursor.store(sq.cursor, Ordering::Release);
            }
        }
    }
}

fn path_eq_ci(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

#[derive(Clone)]
pub struct AudioControlHandle {
    shared: Arc<SharedPlayback>,
    cmd_tx: Arc<Mutex<std::sync::mpsc::Sender<DecoderCmd>>>,
}

impl AudioControlHandle {
    pub fn play(&self) {
        self.shared.set_playing_state(true);
    }

    pub fn pause(&self) {
        self.shared.set_playing_state(false);
    }

    pub fn toggle_play_pause(&self) {
        let cur = self.shared.playing.load(Ordering::Acquire);
        self.shared.set_playing_state(!cur);
    }

    pub fn stop(&self) {
        self.shared.set_playing_state(false);
        self.shared.pos_ms.store(0, Ordering::Relaxed);
        self.shared.dur_ms.store(0, Ordering::Relaxed);
        self.shared.playlist_idx.store(usize::MAX, Ordering::Release);
        if let Ok(mut m) = self.shared.meta.lock() {
            m.0 = None;
            m.1 = AudioTechInfo::default();
            m.2 = None;
        }
        if let Ok(tx) = self.cmd_tx.lock() {
            let _ = tx.send(DecoderCmd::Stop);
        }
    }

    pub fn next_track(&self) {
        if let Ok(tx) = self.cmd_tx.lock() {
            let _ = tx.send(DecoderCmd::AdvanceNext);
        }
    }

    pub fn prev_track(&self) {
        if let Ok(tx) = self.cmd_tx.lock() {
            let _ = tx.send(DecoderCmd::AdvancePrev);
        }
    }

    #[allow(dead_code)]
    pub fn set_shuffle(&self, on: bool) {
        self.shared.set_shuffle(on);
    }
}

pub struct AudioEngine {
    shared: Arc<SharedPlayback>,
    cmd_tx: std::sync::mpsc::Sender<DecoderCmd>,
    _stream_tx: std::sync::mpsc::Sender<StreamCmd>,
}

impl AudioEngine {
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<DecoderCmd>();
        let (stream_tx, stream_rx) = std::sync::mpsc::channel::<StreamCmd>();
        let shared = Arc::new(SharedPlayback {
            queue: SpscRingBuffer::new(48_000),
            playing: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            mono: AtomicBool::new(false),
            loop_track: AtomicBool::new(false),
            auto_advance: AtomicBool::new(true),
            shuffle: AtomicBool::new(false),
            volume_bits: AtomicU32::new(0.80f32.to_bits()),
            pos_ms: AtomicU64::new(0),
            dur_ms: AtomicU64::new(0),
            loop_a_ms: AtomicU64::new(u64::MAX),
            loop_b_ms: AtomicU64::new(u64::MAX),
            finished_gen: AtomicU64::new(0),
            peak_l: AtomicU32::new(0),
            peak_r: AtomicU32::new(0),
            rms_l: AtomicU32::new(0),
            rms_r: AtomicU32::new(0),
            correlation: AtomicU32::new(0),
            lufs_m: AtomicU32::new((-60.0f32).to_bits()),
            live_pcm_l: Box::new(std::array::from_fn(|_| AtomicU32::new(0))),
            live_pcm_r: Box::new(std::array::from_fn(|_| AtomicU32::new(0))),
            live_pcm_head: AtomicUsize::new(0),
            out_sample_rate: AtomicU32::new(48_000),
            playlist: Mutex::new(Vec::new()),
            playlist_idx: AtomicUsize::new(usize::MAX),
            shuffle_queue: Mutex::new(ShuffleQueue::new()),
            shuffle_cursor: AtomicUsize::new(usize::MAX),
            meta: Mutex::new((None, AudioTechInfo::default(), None)),
            decoder_wake_pending: AtomicBool::new(false),
            stream_tx: Mutex::new(Some(stream_tx.clone())),
            decoder_tx: Mutex::new(Some(cmd_tx.clone())),
        });

        let decoder_shared = Arc::clone(&shared);
        let loop_tx = cmd_tx.clone();
        thread::Builder::new()
            .name("opensound-decoder".into())
            .spawn(move || decoder_thread(decoder_shared, cmd_rx))
            .ok();

        let stream_shared = Arc::clone(&shared);
        thread::Builder::new()
            .name("opensound-audio-stream".into())
            .spawn(move || {
                let Some(stream) = build_output_stream(Arc::clone(&stream_shared), loop_tx) else {
                    return;
                };
                let mut is_paused = true;
                loop {
                    match stream_rx.recv() {
                        Ok(StreamCmd::Play) => {
                            if is_paused {
                                let _ = stream.play();
                                is_paused = false;
                            }
                        }
                        Ok(StreamCmd::PauseAfterIdle) => {
                            if is_paused {
                                continue;
                            }
                            let mut keep_playing = false;
                            let deadline = std::time::Instant::now() + Duration::from_millis(500);
                            loop {
                                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                                if rem.is_zero() {
                                    break;
                                }
                                match stream_rx.recv_timeout(rem) {
                                    Ok(StreamCmd::Play) => {
                                        keep_playing = true;
                                        break;
                                    }
                                    Ok(StreamCmd::PauseAfterIdle) => continue,
                                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                                }
                            }
                            if !keep_playing && !stream_shared.playing.load(Ordering::Acquire) {
                                let _ = stream.pause();
                                is_paused = true;
                            }
                        }
                        Err(_) => return,
                    }
                }
            })
            .ok();

        Self {
            shared,
            cmd_tx,
            _stream_tx: stream_tx,
        }
    }

    /// Updates the engine's ordered track playlist so `decoder_thread` can auto-advance
    /// cleanly even while OpenSound is hidden on an inactive NyanWM workspace or minimized.
    pub fn set_playlist(&self, tracks: Vec<PathBuf>, current_path: Option<&Path>) {
        let cur = current_path.map(Path::to_path_buf).or_else(|| {
            self.shared
                .meta
                .lock()
                .ok()
                .and_then(|m| m.0.clone())
        });
        let idx = cur
            .as_deref()
            .and_then(|cp| tracks.iter().position(|p| path_eq_ci(p, cp)))
            .unwrap_or(usize::MAX);
        let len = tracks.len();
        let playlist_changed = if let Ok(mut pl) = self.shared.playlist.lock() {
            let same = pl.len() == tracks.len()
                && pl.iter().zip(tracks.iter()).all(|(a, b)| path_eq_ci(a, b));
            if !same {
                *pl = tracks;
            }
            !same
        } else {
            false
        };
        self.shared.playlist_idx.store(idx, Ordering::Release);
        let cur_opt = (idx < len).then_some(idx);
        if let Ok(mut sq) = self.shared.shuffle_queue.lock() {
            if playlist_changed || sq.order.len() != len {
                sq.rebuild(len, cur_opt);
            } else if let Some(c) = cur_opt {
                sq.sync_to_track(len, c);
            }
            self.shared
                .shuffle_cursor
                .store(sq.cursor, Ordering::Release);
        }
    }

    pub fn set_auto_advance(&self, on: bool) {
        self.shared.auto_advance.store(on, Ordering::Relaxed);
    }

    pub fn set_shuffle(&self, on: bool) {
        self.shared.set_shuffle(on);
    }

    pub fn advance_relative(&self, delta: isize) {
        let cmd = if delta < 0 {
            DecoderCmd::AdvancePrev
        } else {
            DecoderCmd::AdvanceNext
        };
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn load_and_play(&self, path: PathBuf) {
        self.clear_ab_loop();
        let _ = self.cmd_tx.send(DecoderCmd::Load {
            path,
            start_secs: 0.0,
            auto_play: true,
        });
    }

    pub fn load_paused(&self, path: PathBuf, start_secs: f64) {
        let _ = self.cmd_tx.send(DecoderCmd::Load {
            path,
            start_secs,
            auto_play: false,
        });
    }

    pub fn control_handle(&self) -> AudioControlHandle {
        AudioControlHandle {
            shared: Arc::clone(&self.shared),
            cmd_tx: Arc::new(Mutex::new(self.cmd_tx.clone())),
        }
    }

    pub fn toggle_play_pause(&self) {
        let cur = self.shared.playing.load(Ordering::Acquire);
        self.shared.set_playing_state(!cur);
    }

    pub fn stop(&self) {
        self.shared.set_playing_state(false);
        self.shared.pos_ms.store(0, Ordering::Relaxed);
        self.shared.dur_ms.store(0, Ordering::Relaxed);
        self.shared.playlist_idx.store(usize::MAX, Ordering::Release);
        if let Ok(mut m) = self.shared.meta.lock() {
            m.0 = None;
            m.1 = AudioTechInfo::default();
            m.2 = None;
        }
        let _ = self.cmd_tx.send(DecoderCmd::Stop);
    }

    pub fn seek(&self, secs: f64) {
        let dur = self.shared.dur_ms.load(Ordering::Relaxed) as f64 / 1000.0;
        let clamped = if dur > 0.0 {
            secs.clamp(0.0, (dur - 0.05).max(0.0))
        } else {
            secs.max(0.0)
        };
        self.shared
            .pos_ms
            .store((clamped * 1000.0) as u64, Ordering::Relaxed);
        self.shared.ensure_stream_playing_if_active();
        let _ = self.cmd_tx.send(DecoderCmd::Seek(clamped));
    }

    pub fn set_volume(&self, vol: f32) {
        self.shared
            .volume_bits
            .store(vol.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Relaxed);
    }

    pub fn set_mono(&self, mono: bool) {
        self.shared.mono.store(mono, Ordering::Relaxed);
    }

    pub fn set_loop_track(&self, on: bool) {
        self.shared.loop_track.store(on, Ordering::Relaxed);
    }

    pub fn set_loop_a(&self, secs: Option<f64>) {
        let v = secs.map(|s| (s.max(0.0) * 1000.0) as u64).unwrap_or(u64::MAX);
        self.shared.loop_a_ms.store(v, Ordering::Relaxed);
    }

    pub fn set_loop_b(&self, secs: Option<f64>) {
        let v = secs.map(|s| (s.max(0.0) * 1000.0) as u64).unwrap_or(u64::MAX);
        self.shared.loop_b_ms.store(v, Ordering::Relaxed);
    }

    pub fn clear_ab_loop(&self) {
        self.shared.loop_a_ms.store(u64::MAX, Ordering::Relaxed);
        self.shared.loop_b_ms.store(u64::MAX, Ordering::Relaxed);
    }

    /// Drops the active OS file handle synchronously so an in-place tag write or rename
    /// on the currently loaded track never encounters Windows `ERROR_SHARING_VIOLATION`.
    /// Returns `(path, position_secs, was_playing)` so caller can resume cleanly afterward.
    pub fn suspend_for_file_edit(&self, target_paths: &[PathBuf]) -> Option<(PathBuf, f64, bool)> {
        let snap = self.snapshot();
        let cur_path = snap.path?;
        let affected = target_paths.iter().any(|p| path_eq_ci(p, &cur_path));
        if !affected {
            return None;
        }
        self.shared.set_playing_state(false);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let _ = self.cmd_tx.send(DecoderCmd::SuspendHandle(Arc::clone(&gate)));
        let (lock, cvar) = &*gate;
        if let Ok(done) = lock.lock() {
            let _ = cvar.wait_timeout_while(done, Duration::from_millis(400), |d| !*d);
        }
        Some((cur_path, snap.position_secs, snap.playing))
    }

    pub fn resume_after_file_edit(&self, path: PathBuf, pos_secs: f64, was_playing: bool) {
        if was_playing {
            let _ = self.cmd_tx.send(DecoderCmd::Load {
                path,
                start_secs: pos_secs,
                auto_play: true,
            });
        } else {
            self.load_paused(path, pos_secs);
        }
    }

    pub fn unload(&self) {
        self.shared.set_playing_state(false);
        let _ = self.cmd_tx.send(DecoderCmd::Stop);
    }

    /// Returns the most recent `LIVE_STEREO_LEN` (1024) stereo L/R PCM frames in chronological order
    /// together with the active output sample rate (zero locks).
    pub fn live_stereo_snapshot(&self) -> ([f32; LIVE_STEREO_LEN], [f32; LIVE_STEREO_LEN], u32) {
        let sr = self
            .shared
            .out_sample_rate
            .load(Ordering::Relaxed)
            .max(8_000);
        if !self.shared.playing.load(Ordering::Acquire) {
            return ([0.0; LIVE_STEREO_LEN], [0.0; LIVE_STEREO_LEN], sr);
        }
        let head = self.shared.live_pcm_head.load(Ordering::Acquire);
        let mut out_l = [0.0f32; LIVE_STEREO_LEN];
        let mut out_r = [0.0f32; LIVE_STEREO_LEN];
        for i in 0..LIVE_STEREO_LEN {
            let idx = head.wrapping_add(i) & (LIVE_STEREO_LEN - 1);
            out_l[i] = f32::from_bits(self.shared.live_pcm_l[idx].load(Ordering::Relaxed));
            out_r[i] = f32::from_bits(self.shared.live_pcm_r[idx].load(Ordering::Relaxed));
        }
        (out_l, out_r, sr)
    }

    /// Returns the most recent `LIVE_PCM_LEN` (512) mono PCM samples in chronological order
    /// together with the active output sample rate (zero locks).
    pub fn live_pcm_snapshot(&self) -> ([f32; LIVE_PCM_LEN], u32) {
        let sr = self
            .shared
            .out_sample_rate
            .load(Ordering::Relaxed)
            .max(8_000);
        if !self.shared.playing.load(Ordering::Acquire) {
            return ([0.0; LIVE_PCM_LEN], sr);
        }
        let head = self.shared.live_pcm_head.load(Ordering::Acquire);
        let start = head.wrapping_sub(LIVE_PCM_LEN);
        let mut out = [0.0f32; LIVE_PCM_LEN];
        for (i, dst) in out.iter_mut().enumerate() {
            let idx = start.wrapping_add(i) & (LIVE_STEREO_LEN - 1);
            let l = f32::from_bits(self.shared.live_pcm_l[idx].load(Ordering::Relaxed));
            let r = f32::from_bits(self.shared.live_pcm_r[idx].load(Ordering::Relaxed));
            *dst = (l + r) * 0.5;
        }
        (out, sr)
    }

    pub fn snapshot(&self) -> PlaybackSnapshot {
        let (path, tech, err) = self
            .shared
            .meta
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let la = self.shared.loop_a_ms.load(Ordering::Relaxed);
        let lb = self.shared.loop_b_ms.load(Ordering::Relaxed);
        let playing = self.shared.playing.load(Ordering::Acquire);
        let meters = if playing {
            StereoMeters {
                peak_l: f32::from_bits(self.shared.peak_l.load(Ordering::Relaxed)),
                peak_r: f32::from_bits(self.shared.peak_r.load(Ordering::Relaxed)),
                rms_l: f32::from_bits(self.shared.rms_l.load(Ordering::Relaxed)),
                rms_r: f32::from_bits(self.shared.rms_r.load(Ordering::Relaxed)),
                correlation: f32::from_bits(self.shared.correlation.load(Ordering::Relaxed)),
                lufs_m: f32::from_bits(self.shared.lufs_m.load(Ordering::Relaxed)),
            }
        } else {
            StereoMeters::default()
        };
        PlaybackSnapshot {
            path,
            playing,
            position_secs: self.shared.pos_ms.load(Ordering::Relaxed) as f64 / 1000.0,
            duration_secs: self.shared.dur_ms.load(Ordering::Relaxed) as f64 / 1000.0,
            tech,
            meters,
            loop_a: (la != u64::MAX).then_some(la as f64 / 1000.0),
            loop_b: (lb != u64::MAX).then_some(lb as f64 / 1000.0),
            finished_gen: self.shared.finished_gen.load(Ordering::Relaxed),
            last_error: err,
        }
    }
}

fn build_output_stream(
    shared: Arc<SharedPlayback>,
    loop_tx: std::sync::mpsc::Sender<DecoderCmd>,
) -> Option<cpal::Stream> {
    let host = cpal::default_host();
    let device = host.default_output_device()?;
    let supported = device.default_output_config().ok()?;
    let out_channels = supported.channels() as usize;
    let out_rate = supported.sample_rate().0;
    shared
        .out_sample_rate
        .store(out_rate.max(8_000), Ordering::Relaxed);
    let config: cpal::StreamConfig = supported.clone().into();

    let mut frac_pos = 0.0f64;
    let mut prev_l = 0.0f32;
    let mut prev_r = 0.0f32;
    let mut cur_l = 0.0f32;
    let mut cur_r = 0.0f32;
    let mut last_gen = u64::MAX;
    let mut eof_sent_gen = u64::MAX;
    let mut frames_consumed_since_ms = 0.0f64;

    let mut write_audio = move |out: &mut [f32]| {
        if !shared.playing.load(Ordering::Acquire) {
            out.fill(0.0);
            shared.peak_l.store(0, Ordering::Relaxed);
            shared.peak_r.store(0, Ordering::Relaxed);
            shared.rms_l.store(0, Ordering::Relaxed);
            shared.rms_r.store(0, Ordering::Relaxed);
            shared.correlation.store(0, Ordering::Relaxed);
            shared.lufs_m.store((-60.0f32).to_bits(), Ordering::Relaxed);
            return;
        }

        let muted = shared.muted.load(Ordering::Relaxed);
        let mono = shared.mono.load(Ordering::Relaxed);
        let vol = if muted {
            0.0
        } else {
            f32::from_bits(shared.volume_bits.load(Ordering::Relaxed))
        };

        let mut pk_l = 0.0f32;
        let mut pk_r = 0.0f32;
        let mut sq_l = 0.0f32;
        let mut sq_r = 0.0f32;
        let mut sum_lr = 0.0f32;
        let mut out_frames = 0usize;
        let mut trigger_loop_seek: Option<f64> = None;
        let mut trigger_eof = false;
        let mut need_decoder_wake = false;
        let mut pcm_head = shared.live_pcm_head.load(Ordering::Relaxed);

        let q = &shared.queue;
        let gen0 = q.generation.load(Ordering::Acquire);
        if gen0 & 1 != 0 {
            // Concurrent Seek/Load/Stop reset (~20 ns) — output silence without blocking.
            out.fill(0.0);
            return;
        }
        if gen0 != last_gen {
            last_gen = gen0;
            frac_pos = 0.0;
            prev_l = 0.0;
            prev_r = 0.0;
            cur_l = 0.0;
            cur_r = 0.0;
            frames_consumed_since_ms = 0.0;
        }

        let mut r = q.read_idx.load(Ordering::Relaxed);
        let w = q.write_idx.load(Ordering::Acquire);
        let mut avail = w.wrapping_sub(r);
        if avail > AUDIO_RING_CAP {
            out.fill(0.0);
            return;
        }

        let src_rate_u32 = q.src_rate.load(Ordering::Relaxed).max(8_000);
        let eof_flag = q.eof.load(Ordering::Acquire);

        if src_rate_u32 == out_rate.max(8_000) {
            // Direct-copy fast path when source and output sample rates match!
            for frame in out.chunks_mut(out_channels) {
                if avail < 2 {
                    if eof_flag {
                        trigger_eof = true;
                    }
                    frame.fill(0.0);
                    continue;
                }
                let mut l = f32::from_bits(q.samples[r & AUDIO_RING_MASK].load(Ordering::Relaxed));
                let mut r_s = f32::from_bits(q.samples[r.wrapping_add(1) & AUDIO_RING_MASK].load(Ordering::Relaxed));
                r = r.wrapping_add(2);
                avail -= 2;
                frames_consumed_since_ms += 1.0;

                if mono {
                    let m = (l + r_s) * 0.5;
                    l = m;
                    r_s = m;
                }
                let vis_l = if muted { 0.0 } else { l };
                let vis_r = if muted { 0.0 } else { r_s };
                let ring_idx = pcm_head & (LIVE_STEREO_LEN - 1);
                shared.live_pcm_l[ring_idx].store(vis_l.to_bits(), Ordering::Relaxed);
                shared.live_pcm_r[ring_idx].store(vis_r.to_bits(), Ordering::Relaxed);
                pcm_head = pcm_head.wrapping_add(1);
                l *= vol;
                r_s *= vol;
                pk_l = pk_l.max(l.abs());
                pk_r = pk_r.max(r_s.abs());
                sq_l += l * l;
                sq_r += r_s * r_s;
                sum_lr += l * r_s;
                out_frames += 1;

                if out_channels >= 2 {
                    frame[0] = l;
                    frame[1] = r_s;
                    for extra in &mut frame[2..] {
                        *extra = 0.0;
                    }
                } else if out_channels == 1 {
                    frame[0] = (l + r_s) * 0.5;
                }
            }
        } else {
            let src_rate = src_rate_u32 as f64;
            let step = src_rate / out_rate.max(8_000) as f64;

            for frame in out.chunks_mut(out_channels) {
                while frac_pos >= 1.0 {
                    if avail >= 2 {
                        prev_l = cur_l;
                        prev_r = cur_r;
                        cur_l = f32::from_bits(q.samples[r & AUDIO_RING_MASK].load(Ordering::Relaxed));
                        cur_r = f32::from_bits(q.samples[r.wrapping_add(1) & AUDIO_RING_MASK].load(Ordering::Relaxed));
                        r = r.wrapping_add(2);
                        avail -= 2;
                        frac_pos -= 1.0;
                        frames_consumed_since_ms += 1.0;
                    } else {
                        break;
                    }
                }
                if avail < 2 && frac_pos >= 1.0 {
                    if eof_flag {
                        trigger_eof = true;
                    }
                    frame.fill(0.0);
                    continue;
                }
                let t = frac_pos as f32;
                let mut l = prev_l + (cur_l - prev_l) * t;
                let mut r_s = prev_r + (cur_r - prev_r) * t;
                if mono {
                    let m = (l + r_s) * 0.5;
                    l = m;
                    r_s = m;
                }
                let vis_l = if muted { 0.0 } else { l };
                let vis_r = if muted { 0.0 } else { r_s };
                let ring_idx = pcm_head & (LIVE_STEREO_LEN - 1);
                shared.live_pcm_l[ring_idx].store(vis_l.to_bits(), Ordering::Relaxed);
                shared.live_pcm_r[ring_idx].store(vis_r.to_bits(), Ordering::Relaxed);
                pcm_head = pcm_head.wrapping_add(1);
                l *= vol;
                r_s *= vol;
                pk_l = pk_l.max(l.abs());
                pk_r = pk_r.max(r_s.abs());
                sq_l += l * l;
                sq_r += r_s * r_s;
                sum_lr += l * r_s;
                out_frames += 1;

                if out_channels >= 2 {
                    frame[0] = l;
                    frame[1] = r_s;
                    for extra in &mut frame[2..] {
                        *extra = 0.0;
                    }
                } else if out_channels == 1 {
                    frame[0] = (l + r_s) * 0.5;
                }
                frac_pos += step;
            }
        }

        // Only commit read_idx / pos_ms / eof if no Seek/Load/Stop reset overlapped this callback.
        if q.generation.load(Ordering::Acquire) == gen0 {
            q.read_idx.store(r, Ordering::Release);
            let src_rate = src_rate_u32 as f64;
            let advance_ms = (frames_consumed_since_ms / src_rate * 1000.0) as u64;
            if advance_ms > 0 {
                frames_consumed_since_ms -= (advance_ms as f64 / 1000.0) * src_rate;
                let new_pos = shared.pos_ms.fetch_add(advance_ms, Ordering::Relaxed) + advance_ms;
                let la = shared.loop_a_ms.load(Ordering::Relaxed);
                let lb = shared.loop_b_ms.load(Ordering::Relaxed);
                if la != u64::MAX && lb != u64::MAX && lb > la + 50 && new_pos >= lb {
                    trigger_loop_seek = Some(la as f64 / 1000.0);
                }
            }
            if !eof_flag && avail < 48_000 * 2 {
                need_decoder_wake = true;
            }
        } else {
            trigger_eof = false;
            trigger_loop_seek = None;
        }

        if need_decoder_wake && !shared.decoder_wake_pending.swap(true, Ordering::AcqRel) {
            let _ = loop_tx.send(DecoderCmd::Wake);
        }

        if let Some(target_s) = trigger_loop_seek {
            shared
                .pos_ms
                .store((target_s * 1000.0) as u64, Ordering::Relaxed);
            let _ = loop_tx.send(DecoderCmd::Seek(target_s));
        } else if trigger_eof && eof_sent_gen != last_gen {
            eof_sent_gen = last_gen;
            if shared.loop_track.load(Ordering::Relaxed) {
                shared.pos_ms.store(0, Ordering::Relaxed);
                let _ = loop_tx.send(DecoderCmd::Seek(0.0));
            } else if shared.auto_advance.load(Ordering::Relaxed) {
                // Hand off directly to decoder_thread so autoplay works with ZERO GUI ticks
                // even when hidden on an inactive NyanWM workspace or minimized!
                shared.playing.store(false, Ordering::Release);
                shared.finished_gen.fetch_add(1, Ordering::Relaxed);
                let _ = loop_tx.send(DecoderCmd::AdvanceNext);
            } else {
                shared.set_playing_state(false);
                shared.finished_gen.fetch_add(1, Ordering::Relaxed);
            }
        }

        shared.live_pcm_head.store(pcm_head, Ordering::Release);

        let inv_n = 1.0 / out_frames.max(1) as f32;
        let rl = (sq_l * inv_n).sqrt();
        let rr = (sq_r * inv_n).sqrt();
        let corr_denom = (sq_l * sq_r).sqrt();
        let corr = if corr_denom > 1e-9 {
            (sum_lr / corr_denom).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let mean_e = (sq_l + sq_r) * inv_n;
        let lufs_m = if mean_e > 1e-9 {
            (-0.691 + 10.0 * mean_e.log10()).clamp(-60.0, 0.0)
        } else {
            -60.0
        };
        shared.peak_l.store(pk_l.to_bits(), Ordering::Relaxed);
        shared.peak_r.store(pk_r.to_bits(), Ordering::Relaxed);
        shared.rms_l.store(rl.to_bits(), Ordering::Relaxed);
        shared.rms_r.store(rr.to_bits(), Ordering::Relaxed);
        shared.correlation.store(corr.to_bits(), Ordering::Relaxed);
        shared.lufs_m.store(lufs_m.to_bits(), Ordering::Relaxed);
    };

    let err_fn = |err| eprintln!("[OpenSound audio] stream error: {err}");
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => device.build_output_stream(
            &config,
            move |data: &mut [f32], _| write_audio(data),
            err_fn,
            None,
        ),
        cpal::SampleFormat::I16 => {
            let mut tmp = Vec::new();
            let mut w = write_audio;
            device.build_output_stream(
                &config,
                move |data: &mut [i16], _| {
                    tmp.resize(data.len(), 0.0);
                    w(&mut tmp);
                    for (dst, &src) in data.iter_mut().zip(tmp.iter()) {
                        *dst = (src.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                    }
                },
                err_fn,
                None,
            )
        }
        cpal::SampleFormat::U16 => {
            let mut tmp = Vec::new();
            let mut w = write_audio;
            device.build_output_stream(
                &config,
                move |data: &mut [u16], _| {
                    tmp.resize(data.len(), 0.0);
                    w(&mut tmp);
                    for (dst, &src) in data.iter_mut().zip(tmp.iter()) {
                        *dst = ((src.clamp(-1.0, 1.0) * 0.5 + 0.5) * u16::MAX as f32) as u16;
                    }
                },
                err_fn,
                None,
            )
        }
        _ => return None,
    }
    .ok()?;
    Some(stream)
}

enum ActiveSource {
    Symphonia {
        format: Box<dyn symphonia::core::formats::FormatReader>,
        decoder: Box<dyn symphonia::core::codecs::Decoder>,
        track_id: u32,
        #[allow(dead_code)]
        channels: usize,
    },
    Ffmpeg {
        path: PathBuf,
        child: std::process::Child,
        stdout: std::process::ChildStdout,
        buf: Vec<u8>,
    },
}

impl Drop for ActiveSource {
    fn drop(&mut self) {
        if let ActiveSource::Ffmpeg { child, .. } = self {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn open_source(path: &Path, start_secs: f64) -> Result<(ActiveSource, AudioTechInfo), String> {
    if let Ok((src, tech)) = open_symphonia(path, start_secs) {
        return Ok((src, tech));
    }
    open_ffmpeg(path, start_secs)
}

fn open_symphonia(path: &Path, start_secs: f64) -> Result<(ActiveSource, AudioTechInfo), String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let file_size = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions {
                enable_gapless: true,
                ..Default::default()
            },
            &MetadataOptions::default(),
        )
        .map_err(|e| e.to_string())?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or("No audio track found")?
        .clone();

    let params = &track.codec_params;
    let decoder = symphonia::default::get_codecs()
        .make(params, &DecoderOptions::default())
        .map_err(|e| e.to_string())?;

    let tech = tech_from_params(path, params, file_size);
    if start_secs > 0.01 {
        let _ = format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time: Time::from(start_secs),
                track_id: Some(track.id),
            },
        );
    }
    Ok((
        ActiveSource::Symphonia {
            format,
            decoder,
            track_id: track.id,
            channels: tech.channels.max(1) as usize,
        },
        tech,
    ))
}

fn open_ffmpeg(path: &Path, start_secs: f64) -> Result<(ActiveSource, AudioTechInfo), String> {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;

    let ff_bin = crate::downloader::resolve_tool_bin("ffmpeg", "ffmpeg");
    let mut cmd = Command::new(ff_bin);
    cmd.args(["-v", "error"]);
    if start_secs > 0.01 {
        cmd.args(["-ss", &format!("{start_secs:.3}")]);
    }
    cmd.arg("-i")
        .arg(path)
        .args(["-f", "f32le", "-ac", "2", "-ar", "48000", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Decoder failed and ffmpeg unavailable: {e}"))?;
    let stdout = child.stdout.take().ok_or("ffmpeg stdout unavailable")?;

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("AUDIO")
        .to_ascii_uppercase();
    let dur = probe_duration_lofty(path).unwrap_or(0.0);
    let file_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let bitrate = if dur > 0.5 && file_size > 0 {
        Some(((file_size as f64 * 8.0) / dur / 1000.0).round() as u32)
    } else {
        None
    };
    let tech = AudioTechInfo {
        sample_rate: 48_000,
        channels: 2,
        bits_per_sample: None,
        bitrate_kbps: bitrate,
        is_lossless: matches!(ext.as_str(), "WAV" | "FLAC" | "ALAC" | "AIFF" | "AIF"),
        codec_label: ext,
        duration_secs: dur,
    };
    Ok((
        ActiveSource::Ffmpeg {
            path: path.to_path_buf(),
            child,
            stdout,
            buf: vec![0u8; 4096 * 8],
        },
        tech,
    ))
}

fn probe_duration_lofty(path: &Path) -> Option<f64> {
    use lofty::config::ParseOptions;
    use lofty::file::AudioFile;
    use lofty::probe::Probe;
    let tf = Probe::open(path)
        .ok()?
        .options(ParseOptions::new().read_tags(false).read_cover_art(false))
        .guess_file_type()
        .ok()?
        .read()
        .ok()?;
    Some(tf.properties().duration().as_secs_f64())
}

pub fn tech_from_params(path: &Path, params: &CodecParameters, file_size: u64) -> AudioTechInfo {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_uppercase();
    let sample_rate = params.sample_rate.unwrap_or(44_100);
    let channels = params
        .channels
        .map(|c| c.count() as u16)
        .unwrap_or(2)
        .max(1);
    let bits = params.bits_per_sample.or(params.bits_per_coded_sample);
    let duration_secs = match (params.n_frames, params.time_base) {
        (Some(frames), Some(tb)) => {
            let t = tb.calc_time(frames);
            t.seconds as f64 + t.frac
        }
        (Some(frames), None) if sample_rate > 0 => frames as f64 / sample_rate as f64,
        _ => probe_duration_lofty(path).unwrap_or(0.0),
    };
    let is_lossless = matches!(ext.as_str(), "WAV" | "FLAC" | "AIFF" | "AIF" | "ALAC")
        || bits.is_some() && !matches!(ext.as_str(), "MP3" | "OGG" | "OPUS" | "AAC" | "M4A");
    let bitrate_kbps = match (is_lossless, bits) {
        (true, Some(b)) if sample_rate > 0 => {
            Some((sample_rate as u64 * channels as u64 * b as u64 / 1000) as u32)
        }
        _ if duration_secs > 0.25 && file_size > 0 => {
            Some(((file_size as f64 * 8.0) / duration_secs / 1000.0).round() as u32)
        }
        _ => None,
    };
    AudioTechInfo {
        sample_rate,
        channels,
        bits_per_sample: if is_lossless { bits } else { None },
        bitrate_kbps,
        is_lossless,
        codec_label: ext,
        duration_secs,
    }
}

fn push_interleaved_stereo(buf: &AudioBufferRef<'_>, dst: &mut Vec<f32>) {
    dst.clear();
    let chs = buf.spec().channels.count();
    let frames = buf.frames();
    dst.reserve(frames * 2);

    macro_rules! convert {
        ($b:expr, $scale:expr) => {{
            let l = $b.chan(0);
            let r = if chs >= 2 { $b.chan(1) } else { l };
            for i in 0..frames {
                dst.push(l[i] as f32 * $scale);
                dst.push(r[i] as f32 * $scale);
            }
        }};
    }
    match buf {
        AudioBufferRef::F32(b) => convert!(b, 1.0f32),
        AudioBufferRef::F64(b) => convert!(b, 1.0f32),
        AudioBufferRef::S32(b) => convert!(b, 1.0 / 2147483648.0f32),
        AudioBufferRef::S24(b) => {
            let l = b.chan(0);
            let r = if chs >= 2 { b.chan(1) } else { l };
            for i in 0..frames {
                dst.push(l[i].inner() as f32 / 8388608.0);
                dst.push(r[i].inner() as f32 / 8388608.0);
            }
        }
        AudioBufferRef::S16(b) => convert!(b, 1.0 / 32768.0f32),
        AudioBufferRef::S8(b) => convert!(b, 1.0 / 128.0f32),
        AudioBufferRef::U8(b) => {
            let l = b.chan(0);
            let r = if chs >= 2 { b.chan(1) } else { l };
            for i in 0..frames {
                dst.push((l[i] as f32 - 128.0) / 128.0);
                dst.push((r[i] as f32 - 128.0) / 128.0);
            }
        }
        AudioBufferRef::U16(b) => {
            let l = b.chan(0);
            let r = if chs >= 2 { b.chan(1) } else { l };
            for i in 0..frames {
                dst.push((l[i] as f32 - 32768.0) / 32768.0);
                dst.push((r[i] as f32 - 32768.0) / 32768.0);
            }
        }
        AudioBufferRef::U24(b) => {
            let l = b.chan(0);
            let r = if chs >= 2 { b.chan(1) } else { l };
            for i in 0..frames {
                dst.push((l[i].inner() as f32 - 8388608.0) / 8388608.0);
                dst.push((r[i].inner() as f32 - 8388608.0) / 8388608.0);
            }
        }
        AudioBufferRef::U32(b) => {
            let l = b.chan(0);
            let r = if chs >= 2 { b.chan(1) } else { l };
            for i in 0..frames {
                dst.push((l[i] as f32 - 2147483648.0) / 2147483648.0);
                dst.push((r[i] as f32 - 2147483648.0) / 2147483648.0);
            }
        }
    }
}

fn load_track_into_shared(
    shared: &SharedPlayback,
    source: &mut Option<ActiveSource>,
    path: PathBuf,
    start_secs: f64,
    auto_play: bool,
) -> bool {
    *source = None;
    match open_source(&path, start_secs) {
        Ok((src, tech)) => {
            let sr = tech.sample_rate.max(8_000);
            shared
                .dur_ms
                .store((tech.duration_secs * 1000.0) as u64, Ordering::Relaxed);
            shared
                .pos_ms
                .store((start_secs * 1000.0) as u64, Ordering::Relaxed);
            shared.queue.clear_and_set(sr);
            if let Ok(pl) = shared.playlist.lock() {
                let len = pl.len();
                let idx = pl
                    .iter()
                    .position(|p| path_eq_ci(p, &path))
                    .unwrap_or(usize::MAX);
                shared.playlist_idx.store(idx, Ordering::Release);
                if idx < len {
                    if let Ok(mut sq) = shared.shuffle_queue.lock() {
                        sq.sync_to_track(len, idx);
                        shared.shuffle_cursor.store(sq.cursor, Ordering::Release);
                    }
                }
            }
            if let Ok(mut m) = shared.meta.lock() {
                *m = (Some(path), tech, None);
            }
            *source = Some(src);
            shared.set_playing_state(auto_play);
            true
        }
        Err(e) => {
            shared.set_playing_state(false);
            if let Ok(mut m) = shared.meta.lock() {
                *m = (Some(path), AudioTechInfo::default(), Some(e));
            }
            false
        }
    }
}

fn handle_decoder_cmd(
    cmd: DecoderCmd,
    shared: &SharedPlayback,
    source: &mut Option<ActiveSource>,
) {
    match cmd {
        DecoderCmd::SuspendHandle(gate) => {
            *source = None;
            shared.queue.clear();
            let (lock, cvar) = &*gate;
            if let Ok(mut d) = lock.lock() {
                *d = true;
                cvar.notify_all();
            }
        }
        DecoderCmd::Load {
            path,
            start_secs,
            auto_play,
        } => {
            load_track_into_shared(shared, source, path, start_secs, auto_play);
        }
        DecoderCmd::AdvanceNext | DecoderCmd::AdvancePrev => {
            let step_back = matches!(cmd, DecoderCmd::AdvancePrev);
            // Clear A-B loop points for the incoming track
            shared.loop_a_ms.store(u64::MAX, Ordering::Relaxed);
            shared.loop_b_ms.store(u64::MAX, Ordering::Relaxed);

            let tracks_snapshot: Vec<PathBuf> = shared
                .playlist
                .lock()
                .map(|pl| pl.clone())
                .unwrap_or_default();
            if tracks_snapshot.is_empty() {
                shared.set_playing_state(false);
                return;
            }

            let cur_idx = shared.current_playlist_index(&tracks_snapshot);
            let len = tracks_snapshot.len();

            if shared.shuffle.load(Ordering::Acquire) {
                let mut cur_for_step = cur_idx;
                for _ in 0..len {
                    let next_idx = {
                        let Ok(mut sq) = shared.shuffle_queue.lock() else {
                            break;
                        };
                        let picked = sq.step(len, cur_for_step, step_back);
                        shared.shuffle_cursor.store(sq.cursor, Ordering::Release);
                        picked
                    };
                    let Some(candidate_idx) = next_idx else {
                        break;
                    };
                    cur_for_step = Some(candidate_idx);
                    let candidate_path = tracks_snapshot[candidate_idx].clone();
                    if !candidate_path.is_file() {
                        continue;
                    }
                    if load_track_into_shared(shared, source, candidate_path, 0.0, true) {
                        shared.playlist_idx.store(candidate_idx, Ordering::Release);
                        return;
                    }
                }
                shared.set_playing_state(false);
                return;
            }

            let start_idx = match cur_idx {
                Some(i) if step_back => (i + len - 1) % len,
                Some(i) => (i + 1) % len,
                None => 0,
            };

            for offset in 0..len {
                let candidate_idx = if step_back {
                    (start_idx + len - (offset % len)) % len
                } else {
                    (start_idx + offset) % len
                };
                let candidate_path = tracks_snapshot[candidate_idx].clone();
                if !candidate_path.is_file() {
                    continue;
                }
                if load_track_into_shared(shared, source, candidate_path, 0.0, true) {
                    shared.playlist_idx.store(candidate_idx, Ordering::Release);
                    return;
                }
            }
            shared.set_playing_state(false);
        }
        DecoderCmd::Seek(secs) => {
            let mut reopened = None;
            if let Some(ref mut src) = *source {
                match src {
                    ActiveSource::Symphonia {
                        format,
                        decoder,
                        track_id,
                        ..
                    } => {
                        let _ = format.seek(
                            SeekMode::Accurate,
                            SeekTo::Time {
                                time: Time::from(secs.max(0.0)),
                                track_id: Some(*track_id),
                            },
                        );
                        decoder.reset();
                    }
                    ActiveSource::Ffmpeg { path, .. } => {
                        reopened = Some(path.clone());
                    }
                }
            }
            if let Some(p) = reopened {
                *source = None;
                if let Ok((s, _)) = open_ffmpeg(&p, secs) {
                    *source = Some(s);
                }
            }
            shared.queue.clear();
        }
        DecoderCmd::Stop => {
            *source = None;
            shared.queue.clear();
            shared.pos_ms.store(0, Ordering::Relaxed);
            shared.dur_ms.store(0, Ordering::Relaxed);
            if let Ok(mut m) = shared.meta.lock() {
                m.0 = None;
                m.1 = AudioTechInfo::default();
                m.2 = None;
            }
        }
        DecoderCmd::Wake => {}
    }
}

fn decoder_thread(shared: Arc<SharedPlayback>, cmd_rx: std::sync::mpsc::Receiver<DecoderCmd>) {
    const TARGET_BUFFERED_SAMPLES: usize = 48_000 * 4; // ~2 seconds stereo (~768 KB)
    let mut source: Option<ActiveSource> = None;
    let mut scratch: Vec<f32> = Vec::with_capacity(16_384);
    let mut pending_off: usize = 0;

    loop {
        // Drain pending commands (if multiple seeks arrive while scrubbing, keep the latest!)
        let mut latest_cmd = None;
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                DecoderCmd::SuspendHandle(gate) => {
                    handle_decoder_cmd(DecoderCmd::SuspendHandle(gate), &shared, &mut source);
                    scratch.clear();
                    pending_off = 0;
                    latest_cmd = None;
                }
                DecoderCmd::Wake => {}
                other => latest_cmd = Some(other),
            }
        }

        if let Some(cmd) = latest_cmd {
            handle_decoder_cmd(cmd, &shared, &mut source);
            scratch.clear();
            pending_off = 0;
        }

        // Flush any leftover decoded samples if the ring buffer was temporarily full.
        if pending_off < scratch.len() {
            let pushed = shared.queue.push_slice(&scratch[pending_off..]);
            pending_off += pushed;
            if pending_off >= scratch.len() {
                scratch.clear();
                pending_off = 0;
            } else {
                shared.decoder_wake_pending.store(false, Ordering::Release);
                if shared.queue.free_space() < 2 {
                    match cmd_rx.recv() {
                        Ok(cmd) => {
                            let is_wake = matches!(cmd, DecoderCmd::Wake);
                            handle_decoder_cmd(cmd, &shared, &mut source);
                            if !is_wake {
                                scratch.clear();
                                pending_off = 0;
                            }
                        }
                        Err(_) => break,
                    }
                }
                continue;
            }
        }

        // Clear wake latch BEFORE checking queue length so any drain after this check
        // will enqueue DecoderCmd::Wake and unblock cmd_rx.recv() immediately (0 idle wakeups!).
        shared.decoder_wake_pending.store(false, Ordering::Release);

        let need_more = shared.queue.len() < TARGET_BUFFERED_SAMPLES;
        let is_eof = shared.queue.eof.load(Ordering::Acquire);
        let playing = shared.playing.load(Ordering::Acquire);

        if source.is_none() || is_eof || (!playing && !need_more) || !need_more {
            match cmd_rx.recv() {
                Ok(cmd) => {
                    let is_wake = matches!(cmd, DecoderCmd::Wake);
                    handle_decoder_cmd(cmd, &shared, &mut source);
                    if !is_wake {
                        scratch.clear();
                        pending_off = 0;
                    }
                }
                Err(_) => break,
            }
            continue;
        }

        // Decode next packet/chunk into lock-free SPSC ring buffer
        if let Some(ref mut src) = source {
            match src {
                ActiveSource::Symphonia {
                    format,
                    decoder,
                    track_id,
                    channels: _,
                } => match format.next_packet() {
                    Ok(pkt) => {
                        if pkt.track_id() != *track_id {
                            continue;
                        }
                        match decoder.decode(&pkt) {
                            Ok(decoded) => {
                                push_interleaved_stereo(&decoded, &mut scratch);
                                let pushed = shared.queue.push_slice(&scratch);
                                if pushed < scratch.len() {
                                    pending_off = pushed;
                                } else {
                                    scratch.clear();
                                    pending_off = 0;
                                }
                            }
                            Err(symphonia::core::errors::Error::DecodeError(_)) => {}
                            Err(_) => {
                                shared.queue.eof.store(true, Ordering::Release);
                            }
                        }
                    }
                    Err(_) => {
                        shared.queue.eof.store(true, Ordering::Release);
                    }
                },
                ActiveSource::Ffmpeg { stdout, buf, .. } => match stdout.read(buf) {
                    Ok(0) | Err(_) => {
                        shared.queue.eof.store(true, Ordering::Release);
                    }
                    Ok(n) => {
                        let aligned = n - (n % 8);
                        scratch.clear();
                        for chunk in buf[..aligned].chunks_exact(4) {
                            scratch.push(f32::from_le_bytes([
                                chunk[0], chunk[1], chunk[2], chunk[3],
                            ]));
                        }
                        let pushed = shared.queue.push_slice(&scratch);
                        if pushed < scratch.len() {
                            pending_off = pushed;
                        } else {
                            scratch.clear();
                            pending_off = 0;
                        }
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_live_spectrum_bands_bounded_and_peaks_at_1khz() {
        // Silence & empty slices produce bounded zeros
        assert_eq!(compute_live_spectrum_bands(&[], 48_000), [0.0; SPECTRUM_BANDS]);
        let silence = [0.0f32; LIVE_PCM_LEN];
        assert_eq!(
            compute_live_spectrum_bands(&silence, 48_000),
            [0.0; SPECTRUM_BANDS]
        );

        // Synthetic 1 kHz sine wave at 48 kHz
        let sr = 48_000u32;
        let freq = 1000.0f32;
        let mut pcm = [0.0f32; LIVE_PCM_LEN];
        for (i, sample) in pcm.iter_mut().enumerate() {
            *sample = 0.8 * (std::f32::consts::TAU * freq * i as f32 / sr as f32).sin();
        }
        let bands = compute_live_spectrum_bands(&pcm, sr);
        assert_eq!(bands.len(), SPECTRUM_BANDS);
        for &v in &bands {
            assert!(v.is_finite(), "spectrum value must be finite");
            assert!(
                (0.0..=1.0).contains(&v),
                "spectrum value {v} out of [0.0, 1.0]"
            );
        }

        // Find the band with highest magnitude and verify its center frequency is closest to 1 kHz
        let (peak_band, &peak_val) = bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .expect("non-empty bands");
        let expected_band = (0..SPECTRUM_BANDS)
            .min_by(|&a, &b| {
                let da = (spectrum_band_freq(a, sr) - freq).abs();
                let db = (spectrum_band_freq(b, sr) - freq).abs();
                da.partial_cmp(&db).unwrap()
            })
            .unwrap();
        assert_eq!(
            peak_band, expected_band,
            "1 kHz sine should peak at band {expected_band} ({:.1} Hz), got band {peak_band} ({:.1} Hz)",
            spectrum_band_freq(expected_band, sr),
            spectrum_band_freq(peak_band, sr)
        );
        assert!(peak_val > 0.75, "1 kHz peak magnitude too low: {peak_val}");
        // Far away bands (sub-bass & high treble) should be near zero
        assert!(bands[2] < 0.25, "low band leaked: {}", bands[2]);
        assert!(bands[45] < 0.25, "high band leaked: {}", bands[45]);
    }

    #[test]
    fn stereo_phase_correlation_and_oscilloscope_trigger() {
        let n = 512usize;
        let mut l = vec![0.0f32; n];
        let mut r_same = vec![0.0f32; n];
        let mut r_inv = vec![0.0f32; n];
        let mut r_orth = vec![0.0f32; n];
        for i in 0..n {
            let phase = std::f32::consts::TAU * 4.0 * i as f32 / n as f32;
            l[i] = phase.sin();
            r_same[i] = l[i];
            r_inv[i] = -l[i];
            r_orth[i] = phase.cos();
        }

        // Mono => +1.0
        assert!((compute_stereo_correlation(&l, &r_same) - 1.0).abs() < 1e-4);
        // Inverted stereo => -1.0
        assert!((compute_stereo_correlation(&l, &r_inv) + 1.0).abs() < 1e-4);
        // Uncorrelated / orthogonal => 0.0
        assert!(compute_stereo_correlation(&l, &r_orth).abs() < 1e-3);
        // Silence => 0.0
        assert_eq!(compute_stereo_correlation(&[0.0; 64], &[0.0; 64]), 0.0);

        // Momentary LUFS sanity
        let lufs_full = compute_momentary_lufs(&l, &r_same);
        assert!(lufs_full > -10.0 && lufs_full <= 0.0);
        assert!((compute_momentary_lufs(&[0.0; 64], &[0.0; 64]) + 60.0).abs() < 1e-4);

        // Rising zero-crossing oscilloscope trigger
        let mut wave = vec![0.0f32; 512];
        for i in 0..512 {
            // Start negative so first rising crossing is clearly after index 0
            let phase = std::f32::consts::TAU * 6.0 * (i as f32 / 512.0) - 1.2;
            wave[i] = phase.sin();
        }
        let trig = find_oscilloscope_trigger(&wave, 256);
        assert!(trig > 0 && trig <= 256);
        assert!(wave[trig - 1] <= 0.0 && wave[trig] > 0.0);
    }

    #[test]
    fn stereo_balance_bands_detects_mono_left_and_right_panning() {
        let sr = 48_000u32;
        let n = 512usize;
        let freq = 1000.0f32;
        let silence = [0.0f32; 512];
        assert_eq!(
            compute_stereo_balance_bands(&[], &[], sr),
            [StereoBalanceBand::default(); STEREO_BALANCE_BANDS]
        );
        assert_eq!(
            compute_stereo_balance_bands(&silence, &silence, sr),
            [StereoBalanceBand::default(); STEREO_BALANCE_BANDS]
        );

        let mut sine = [0.0f32; 512];
        let mut neg_sine = [0.0f32; 512];
        for i in 0..n {
            let v = 0.8 * (std::f32::consts::TAU * freq * i as f32 / sr as f32).sin();
            sine[i] = v;
            neg_sine[i] = -v;
        }
        let target_band = (0..STEREO_BALANCE_BANDS)
            .min_by(|&a, &b| {
                let da = (stereo_balance_band_freq(a, sr) - freq).abs();
                let db = (stereo_balance_band_freq(b, sr) - freq).abs();
                da.partial_cmp(&db).unwrap()
            })
            .unwrap();

        // Mono (L == R): centered pan 0.0, width 0.0
        let mono = compute_stereo_balance_bands(&sine, &sine, sr);
        assert!(mono[target_band].level > 0.70);
        assert!(mono[target_band].pan.abs() < 1e-4, "mono pan should be 0.0, got {}", mono[target_band].pan);
        assert!(mono[target_band].width.abs() < 1e-4, "mono width should be 0.0, got {}", mono[target_band].width);

        // Left-only sine: pan == -1.0
        let left_only = compute_stereo_balance_bands(&sine, &silence, sr);
        assert!(left_only[target_band].level > 0.70);
        assert!((left_only[target_band].pan + 1.0).abs() < 1e-4, "left-only pan should be -1.0, got {}", left_only[target_band].pan);

        // Right-only sine: pan == +1.0
        let right_only = compute_stereo_balance_bands(&silence, &sine, sr);
        assert!(right_only[target_band].level > 0.70);
        assert!((right_only[target_band].pan - 1.0).abs() < 1e-4, "right-only pan should be +1.0, got {}", right_only[target_band].pan);

        // Out-of-phase wide stereo (L == -R): centered pan 0.0, full width 1.0
        let wide = compute_stereo_balance_bands(&sine, &neg_sine, sr);
        assert!(wide[target_band].level > 0.70);
        assert!(wide[target_band].pan.abs() < 1e-4);
        assert!(wide[target_band].width > 0.99);
    }

    #[test]
    fn shuffle_queue_non_repeating_permutation_and_wrap_around() {
        let len = 8usize;
        let mut sq = ShuffleQueue::with_seed(0xCAFE_BABE_1234_5678);
        // Pin current track 3 at slot 0 so immediate Next never repeats track 3
        sq.rebuild(len, Some(3));
        assert_eq!(sq.order.len(), len);
        assert_eq!(sq.order[0], 3);
        assert_eq!(sq.cursor, 0);

        // Full cycle through all 8 tracks visits every index exactly once
        let mut visited = vec![3usize];
        let mut cur = 3usize;
        for _ in 1..len {
            let nxt = sq.step(len, Some(cur), false).expect("next shuffle track");
            assert_ne!(nxt, cur, "shuffle must never immediately repeat the same track");
            visited.push(nxt);
            cur = nxt;
        }
        let mut sorted = visited.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..len).collect::<Vec<_>>());

        // Wrap-around reshuffles cleanly and NEVER immediately repeats the last track
        let last_of_cycle1 = cur;
        let first_of_cycle2 = sq
            .step(len, Some(last_of_cycle1), false)
            .expect("wrap-around next track");
        assert_ne!(
            first_of_cycle2, last_of_cycle1,
            "wrap-around reshuffle must not immediately repeat the last track"
        );
        assert_eq!(sq.cursor, 0);

        // Stepping forward then backward returns to exact previous track in current order
        let second_of_cycle2 = sq.step(len, Some(first_of_cycle2), false).unwrap();
        assert_ne!(second_of_cycle2, first_of_cycle2);
        let back_to_first = sq.step(len, Some(second_of_cycle2), true).unwrap();
        assert_eq!(back_to_first, first_of_cycle2);

        // Backward wrap from slot 0 goes to slot len-1 (different from slot 0 for len > 1)
        let wrapped_prev = sq.step(len, Some(first_of_cycle2), true).unwrap();
        assert_eq!(sq.cursor, len - 1);
        assert_ne!(wrapped_prev, first_of_cycle2);

        // Edge cases: empty & single-track playlists
        assert_eq!(sq.step(0, None, false), None);
        assert_eq!(sq.step(1, Some(0), false), Some(0));
        assert_eq!(sq.step(1, Some(0), true), Some(0));
    }

    #[test]
    fn spsc_ring_buffer_wraps_and_clears_cleanly() {
        let rb = SpscRingBuffer::new(48_000);
        assert_eq!(rb.len(), 0);
        assert_eq!(rb.free_space(), AUDIO_RING_CAP);

        let chunk: Vec<f32> = (0..1024).map(|i| i as f32).collect();
        assert_eq!(rb.push_slice(&chunk), 1024);
        assert_eq!(rb.len(), 1024);

        rb.clear_and_set(44_100);
        assert_eq!(rb.len(), 0);
        assert_eq!(rb.src_rate.load(Ordering::Relaxed), 44_100);
        assert_eq!(rb.generation.load(Ordering::Relaxed) & 1, 0);

        // Push past wrap boundary
        let big = vec![0.25f32; AUDIO_RING_CAP];
        assert_eq!(rb.push_slice(&big), AUDIO_RING_CAP);
        assert_eq!(rb.free_space(), 0);
        assert_eq!(rb.push_slice(&[1.0, 2.0]), 0);
        rb.read_idx.store(1000, Ordering::Release);
        assert_eq!(rb.free_space(), 1000);
        assert_eq!(rb.push_slice(&chunk), 1000);
        assert_eq!(rb.len(), AUDIO_RING_CAP);
    }
}
