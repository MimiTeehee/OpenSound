//! Pure-Rust DSP automatic BPM & Musical Key detector (`symphonia` primary with `ffmpeg` fallback).
//!
//! - **BPM**: Decimated mono log-RMS onset strength envelope (`hop = 512`) → normalized
//!   autocorrelation comb across `60..=190` BPM with gentle octave prior + parabolic refinement.
//! - **Key**: Hann-windowed multi-octave Goertzel 12-pitch-class chromagram (`C2..B5`, A4 = 440 Hz)
//!   correlated via Pearson correlation against **Krumhansl-Schmuckler** major & minor key profiles.

use std::f64::consts::PI;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use symphonia::core::audio::{AudioBufferRef, Signal};
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnalysisResult {
    pub bpm: Option<u32>,
    pub key: Option<String>,
}

const MAJOR_NAMES: [&str; 12] = [
    "C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
];

const MINOR_NAMES: [&str; 12] = [
    "Cm", "C#m", "Dm", "Ebm", "Em", "Fm", "F#m", "Gm", "G#m", "Am", "Bbm", "Bm",
];

// Krumhansl-Schmuckler (1990) cognitive tonal hierarchy profiles
const KS_MAJOR: [f64; 12] = [
    6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
];
const KS_MINOR: [f64; 12] = [
    6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
];

/// Analyzes an audio file on disk (decodes up to 60s mono, skipping first 5s if track > 30s).
pub fn analyze_file(path: &Path) -> Result<AnalysisResult, String> {
    let (samples, sr) = decode_mono_window(path)?;
    if samples.len() < sr as usize {
        return Err("Audio track too short to analyze".to_string());
    }
    Ok(analyze_samples(&samples, sr))
}

/// Pure DSP entry point for analyzing mono PCM samples at `sample_rate`.
pub fn analyze_samples(samples: &[f32], sample_rate: u32) -> AnalysisResult {
    if samples.is_empty() || sample_rate < 8_000 {
        return AnalysisResult::default();
    }
    // Decimate to ~22050 Hz via boxcar averaging for fast & anti-aliased analysis
    let decim = (sample_rate / 22_050).max(1) as usize;
    let (mono, eff_sr) = if decim > 1 {
        let mut out = Vec::with_capacity(samples.len() / decim);
        let inv = 1.0 / decim as f32;
        for chunk in samples.chunks_exact(decim) {
            let sum: f32 = chunk.iter().sum();
            out.push(sum * inv);
        }
        (out, sample_rate as f64 / decim as f64)
    } else {
        (samples.to_vec(), sample_rate as f64)
    };

    let bpm = detect_bpm_internal(&mono, eff_sr);
    let key = detect_key_internal(&mono, eff_sr);
    AnalysisResult { bpm, key }
}

#[allow(dead_code)]
pub fn detect_bpm(samples: &[f32], sample_rate: u32) -> Option<u32> {
    if samples.is_empty() || sample_rate < 8_000 {
        return None;
    }
    let decim = (sample_rate / 22_050).max(1) as usize;
    if decim > 1 {
        let inv = 1.0 / decim as f32;
        let mono: Vec<f32> = samples
            .chunks_exact(decim)
            .map(|c| c.iter().sum::<f32>() * inv)
            .collect();
        detect_bpm_internal(&mono, sample_rate as f64 / decim as f64)
    } else {
        detect_bpm_internal(samples, sample_rate as f64)
    }
}

#[allow(dead_code)]
pub fn detect_key(samples: &[f32], sample_rate: u32) -> Option<String> {
    if samples.is_empty() || sample_rate < 8_000 {
        return None;
    }
    let decim = (sample_rate / 22_050).max(1) as usize;
    if decim > 1 {
        let inv = 1.0 / decim as f32;
        let mono: Vec<f32> = samples
            .chunks_exact(decim)
            .map(|c| c.iter().sum::<f32>() * inv)
            .collect();
        detect_key_internal(&mono, sample_rate as f64 / decim as f64)
    } else {
        detect_key_internal(samples, sample_rate as f64)
    }
}

fn detect_bpm_internal(mono: &[f32], sr: f64) -> Option<u32> {
    const WIN: usize = 1024;
    const HOP: usize = 512;
    if mono.len() < WIN * 4 {
        return None;
    }

    // 1. Compute Hann-windowed log-RMS energy envelope + 1-pole bass/transient emphasis
    let n_frames = (mono.len() - WIN) / HOP + 1;
    let mut hann = Vec::with_capacity(WIN);
    for i in 0..WIN {
        let w = 0.5 * (1.0 - (2.0 * PI * i as f64 / (WIN - 1) as f64).cos());
        hann.push(w as f32);
    }

    let mut log_energy = Vec::with_capacity(n_frames);
    let mut max_rms = 0.0f64;
    for f in 0..n_frames {
        let start = f * HOP;
        let mut sq = 0.0f64;
        for i in 0..WIN {
            let v = (mono[start + i] * hann[i]) as f64;
            sq += v * v;
        }
        let rms = (sq / WIN as f64).sqrt();
        if rms > max_rms {
            max_rms = rms;
        }
        log_energy.push(rms);
    }
    if max_rms < 1e-5 {
        return None; // Silence
    }

    // Normalize RMS and apply log compression for dynamic range invariance
    let inv_max = 1.0 / max_rms;
    for e in &mut log_energy {
        *e = (1.0 + 18.0 * (*e * inv_max)).ln();
    }

    // 2. Half-wave rectified first-order difference = onset strength function
    let mut raw_onset = vec![0.0f64; n_frames];
    for i in 1..n_frames {
        let d = log_energy[i] - log_energy[i - 1];
        raw_onset[i] = d.max(0.0);
    }

    // Subtract local moving average (±8 frames) so sustained loudness never biases autocorrelation
    let mut onset = vec![0.0f64; n_frames];
    const RADIUS: usize = 8;
    let mut onset_energy = 0.0f64;
    for i in 0..n_frames {
        let lo = i.saturating_sub(RADIUS);
        let hi = (i + RADIUS + 1).min(n_frames);
        let mean = raw_onset[lo..hi].iter().sum::<f64>() / (hi - lo) as f64;
        let v = (raw_onset[i] - mean * 0.85).max(0.0);
        onset[i] = v;
        onset_energy += v * v;
    }
    if onset_energy < 1e-7 {
        return None;
    }

    // 3. Normalized autocorrelation across lag range covering 60..=190 BPM (+ harmonic lags)
    let frame_rate = sr / HOP as f64;
    let min_lag = ((60.0 * frame_rate) / 190.0).floor().max(2.0) as usize;
    let max_lag = ((60.0 * frame_rate) / 60.0).ceil() as usize;
    if max_lag + 2 >= n_frames {
        return None;
    }

    let acf_len = (max_lag * 3 + 2).min(n_frames - 1);
    let mut acf = vec![0.0f64; acf_len + 1];
    for lag in min_lag..=acf_len {
        let count = n_frames - lag;
        if count < 8 {
            break;
        }
        let mut sum = 0.0f64;
        for i in 0..count {
            sum += onset[i] * onset[i + lag];
        }
        acf[lag] = sum / count as f64;
    }

    let mut best_lag = min_lag;
    let mut best_score = -1.0f64;
    for lag in min_lag..=max_lag {
        let mut comb = acf[lag];
        if lag * 2 <= acf_len {
            comb += 0.45 * acf[lag * 2];
        }
        if lag * 3 <= acf_len {
            comb += 0.20 * acf[lag * 3];
        }
        let bpm_est = (60.0 * frame_rate) / lag as f64;
        // Gentle perceptual octave prior centered at 120 BPM (prefers 120 over 60 subharmonic)
        let oct = (bpm_est / 120.0).log2();
        let prior = (-0.5 * (oct / 0.78).powi(2)).exp();
        let score = comb * prior;
        if score > best_score {
            best_score = score;
            best_lag = lag;
        }
    }

    if best_score <= 0.0 {
        return None;
    }

    // 4. Parabolic peak refinement around `best_lag` in raw `acf`
    let refined_lag = if best_lag > min_lag && best_lag + 1 <= max_lag {
        let y0 = acf[best_lag - 1];
        let y1 = acf[best_lag];
        let y2 = acf[best_lag + 1];
        let denom = y0 - 2.0 * y1 + y2;
        if denom.abs() > 1e-12 && y1 >= y0 && y1 >= y2 {
            let delta = (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5);
            best_lag as f64 + delta
        } else {
            best_lag as f64
        }
    } else {
        best_lag as f64
    };

    let mut bpm = (60.0 * frame_rate) / refined_lag;
    while bpm < 60.0 {
        bpm *= 2.0;
    }
    while bpm > 190.0 {
        bpm *= 0.5;
    }
    Some(bpm.round().clamp(60.0, 190.0) as u32)
}

fn detect_key_internal(mono: &[f32], sr: f64) -> Option<String> {
    let win: usize = if sr > 26_000.0 { 8192 } else { 4096 };
    if mono.len() < win {
        return None;
    }

    let hann: Vec<f64> = (0..win)
        .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f64 / (win - 1) as f64).cos()))
        .collect();

    // Precompute Goertzel coefficients for MIDI notes C2 (36) through B5 (83), A4 = 440 Hz
    let mut bins: Vec<(usize, f64)> = Vec::with_capacity(48);
    let nyquist_guard = sr * 0.45;
    for midi in 36u32..=83u32 {
        let freq = 440.0 * 2.0f64.powf((midi as f64 - 69.0) / 12.0);
        if freq < nyquist_guard {
            let omega = 2.0 * PI * freq / sr;
            let coeff = 2.0 * omega.cos();
            let pc = (midi % 12) as usize;
            bins.push((pc, coeff));
        }
    }

    // Sample up to 96 evenly distributed frames across the analysis window for speed & accuracy
    let max_start = mono.len() - win;
    let total_possible = (max_start / (win / 2)).max(1) + 1;
    let n_eval = total_possible.min(96);
    let step = if n_eval <= 1 {
        0
    } else {
        max_start / (n_eval - 1)
    };

    let mut chroma = [0.0f64; 12];
    let mut frame_buf = vec![0.0f64; win];
    let mut total_energy = 0.0f64;

    for f in 0..n_eval {
        let start = (f * step).min(max_start);
        let mut frame_sq = 0.0f64;
        for i in 0..win {
            let v = mono[start + i] as f64 * hann[i];
            frame_buf[i] = v;
            frame_sq += v * v;
        }
        if frame_sq < 1e-8 {
            continue;
        }
        total_energy += frame_sq;

        for &(pc, coeff) in &bins {
            let mut s1 = 0.0f64;
            let mut s2 = 0.0f64;
            for &x in &frame_buf {
                let s0 = x + coeff * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            let power = (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0);
            chroma[pc] += power.sqrt();
        }
    }

    if total_energy < 1e-7 {
        return None;
    }

    let chroma_sum: f64 = chroma.iter().sum();
    if chroma_sum <= 1e-9 {
        return None;
    }
    for v in &mut chroma {
        *v /= chroma_sum;
    }

    let mut best_corr = f64::NEG_INFINITY;
    let mut best_label = "C";

    for tonic in 0..12 {
        let mut rotated = [0.0f64; 12];
        for i in 0..12 {
            rotated[i] = chroma[(tonic + i) % 12];
        }
        let corr_maj = pearson_12(&rotated, &KS_MAJOR);
        if corr_maj > best_corr {
            best_corr = corr_maj;
            best_label = MAJOR_NAMES[tonic];
        }
        let corr_min = pearson_12(&rotated, &KS_MINOR);
        if corr_min > best_corr {
            best_corr = corr_min;
            best_label = MINOR_NAMES[tonic];
        }
    }

    Some(best_label.to_string())
}

fn pearson_12(a: &[f64; 12], b: &[f64; 12]) -> f64 {
    let mean_a = a.iter().sum::<f64>() / 12.0;
    let mean_b = b.iter().sum::<f64>() / 12.0;
    let mut num = 0.0f64;
    let mut den_a = 0.0f64;
    let mut den_b = 0.0f64;
    for i in 0..12 {
        let da = a[i] - mean_a;
        let db = b[i] - mean_b;
        num += da * db;
        den_a += da * da;
        den_b += db * db;
    }
    let denom = (den_a * den_b).sqrt();
    if denom <= 1e-12 {
        0.0
    } else {
        num / denom
    }
}

/// Decodes up to 60 seconds of mono audio (skipping first 5s if track duration > 30s).
fn decode_mono_window(path: &Path) -> Result<(Vec<f32>, u32), String> {
    if let Ok(res) = decode_mono_symphonia(path) {
        if !res.0.is_empty() {
            return Ok(res);
        }
    }
    decode_mono_ffmpeg(path)
}

fn decode_mono_symphonia(path: &Path) -> Result<(Vec<f32>, u32), String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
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
    let track_id = track.id;
    let sr = track.codec_params.sample_rate.unwrap_or(44_100).max(8_000);

    let est_dur = match (track.codec_params.n_frames, track.codec_params.time_base) {
        (Some(f), Some(tb)) => {
            let t = tb.calc_time(f);
            t.seconds as f64 + t.frac
        }
        (Some(f), None) => f as f64 / sr as f64,
        _ => 0.0,
    };

    if est_dur > 30.0 {
        let _ = format.seek(
            SeekMode::Coarse,
            SeekTo::Time {
                time: Time::from(5.0),
                track_id: Some(track_id),
            },
        );
    }

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| e.to_string())?;

    let max_samples = (sr as usize) * 60;
    let mut mono = Vec::with_capacity((sr as usize * 30).min(max_samples));

    while mono.len() < max_samples {
        let pkt = match format.next_packet() {
            Ok(p) => p,
            Err(_) => break,
        };
        if pkt.track_id() != track_id {
            continue;
        }
        let Ok(decoded) = decoder.decode(&pkt) else {
            continue;
        };
        push_mono_samples(&decoded, &mut mono, max_samples);
    }
    Ok((mono, sr))
}

fn push_mono_samples(buf: &AudioBufferRef<'_>, dst: &mut Vec<f32>, limit: usize) {
    let chs = buf.spec().channels.count();
    let frames = buf.frames().min(limit.saturating_sub(dst.len()));
    if chs == 0 || frames == 0 {
        return;
    }

    macro_rules! mix {
        ($b:expr, $scale:expr) => {{
            let c0 = $b.chan(0);
            if chs >= 2 {
                let c1 = $b.chan(1);
                for i in 0..frames {
                    dst.push(((c0[i] as f32 + c1[i] as f32) * 0.5) * $scale);
                }
            } else {
                for i in 0..frames {
                    dst.push(c0[i] as f32 * $scale);
                }
            }
        }};
    }

    match buf {
        AudioBufferRef::F32(b) => mix!(b, 1.0f32),
        AudioBufferRef::F64(b) => mix!(b, 1.0f32),
        AudioBufferRef::S32(b) => mix!(b, 1.0 / 2147483648.0f32),
        AudioBufferRef::S24(b) => {
            let c0 = b.chan(0);
            if chs >= 2 {
                let c1 = b.chan(1);
                for i in 0..frames {
                    dst.push((c0[i].inner() as f32 + c1[i].inner() as f32) * 0.5 / 8388608.0);
                }
            } else {
                for i in 0..frames {
                    dst.push(c0[i].inner() as f32 / 8388608.0);
                }
            }
        }
        AudioBufferRef::S16(b) => mix!(b, 1.0 / 32768.0f32),
        AudioBufferRef::S8(b) => mix!(b, 1.0 / 128.0f32),
        AudioBufferRef::U8(b) => {
            let c0 = b.chan(0);
            for i in 0..frames {
                dst.push((c0[i] as f32 - 128.0) / 128.0);
            }
        }
        AudioBufferRef::U16(b) => {
            let c0 = b.chan(0);
            for i in 0..frames {
                dst.push((c0[i] as f32 - 32768.0) / 32768.0);
            }
        }
        AudioBufferRef::U24(b) => {
            let c0 = b.chan(0);
            for i in 0..frames {
                dst.push((c0[i].inner() as f32 - 8388608.0) / 8388608.0);
            }
        }
        AudioBufferRef::U32(b) => {
            let c0 = b.chan(0);
            for i in 0..frames {
                dst.push((c0[i] as f32 - 2147483648.0) / 2147483648.0);
            }
        }
    }
}

fn decode_mono_ffmpeg(path: &Path) -> Result<(Vec<f32>, u32), String> {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-i"])
        .arg(path)
        .args(["-t", "60", "-f", "f32le", "-ac", "1", "-ar", "22050", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("ffmpeg fallback failed: {e}"))?;
    let mut stdout = child.stdout.take().ok_or("ffmpeg stdout unavailable")?;
    let mut raw = Vec::new();
    let _ = stdout.read_to_end(&mut raw);
    let _ = child.wait();

    let aligned = raw.len() - (raw.len() % 4);
    let mut mono = Vec::with_capacity(aligned / 4);
    for ch in raw[..aligned].chunks_exact(4) {
        mono.push(f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]));
    }
    Ok((mono, 22_050))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Synthesizes a 120 BPM C-major chord pulse signal (C4 + E4 + G4 + C3 bass) at 22050 Hz
    /// and verifies both BPM (120 ± 1) and Musical Key (`"C"`).
    #[test]
    fn dsp_analyzer_detects_120_bpm_and_c_major_from_synthesized_signal() {
        let sr = 22_050u32;
        let duration_secs = 16usize;
        let total = sr as usize * duration_secs;
        let beat_period = 0.5f64; // 120 BPM = 2 beats/sec -> 0.5s period

        // C-major notes: C3 (130.81), C4 (261.63), E4 (329.63), G4 (392.00)
        let freqs = [130.8128f64, 261.6256, 329.6276, 391.9954];
        let mut samples = Vec::with_capacity(total);
        for n in 0..total {
            let t = n as f64 / sr as f64;
            let phase_in_beat = t % beat_period;
            // Percussive exponential decay envelope every 0.5s (120 BPM)
            let env = (-phase_in_beat * 14.0).exp();
            let mut chord = 0.0f64;
            for (k, &f) in freqs.iter().enumerate() {
                let w = if k == 0 { 0.45 } else { 0.25 };
                chord += w * (2.0 * PI * f * t).sin();
            }
            samples.push((chord * (0.12 + 0.88 * env)) as f32);
        }

        let res = analyze_samples(&samples, sr);
        let bpm = res.bpm.expect("BPM should be detected");
        assert!(
            (119..=121).contains(&bpm),
            "Expected ~120 BPM, detected {bpm}"
        );
        assert_eq!(detect_bpm(&samples, sr), Some(bpm));
        assert_eq!(res.key.as_deref(), Some("C"), "Expected C major key");
    }

    #[test]
    fn dsp_analyzer_detects_a_minor_key() {
        let sr = 22_050u32;
        let total = sr as usize * 8;
        // A minor triad + bass: A2 (110), A3 (220), C4 (261.63), E4 (329.63)
        let freqs = [110.0f64, 220.0, 261.6256, 329.6276];
        let mut samples = Vec::with_capacity(total);
        for n in 0..total {
            let t = n as f64 / sr as f64;
            let mut s = 0.0f64;
            for &f in &freqs {
                s += 0.22 * (2.0 * PI * f * t).sin();
            }
            samples.push(s as f32);
        }
        let key = detect_key(&samples, sr);
        assert_eq!(key.as_deref(), Some("Am"), "Expected A minor key");
    }
}
