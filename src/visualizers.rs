//! Real-time studio audio visualizers & Loudness/Phase metering strip for OpenSound:
//! 1. Live Spectrum + Wave (default) — subtle dual-channel timeline + 48-band real-time spectrum
//! 2. Live Digital Bars — 32-band live segmented LED block equalizer with falling peak-hold caps
//! 3. Live Oscilloscope — rising zero-crossing phase-locked stereo scope with crisp vector glow
//! 4. Stereo Vectorscope — live 45°-rotated M/S Lissajous goniometer with fading phosphor trail
//! 5. Spectrogram — live scrolling 96×48 log-frequency waterfall heatmap
//! 6. Peak History — live 60fps scrolling stereo L/R peak + RMS loudness history graph
//! 7. Stereo Balance — live 16-band frequency-dependent stereo width & L/R panning spectrum
//! 8. Classic Waveform — dual-channel filled timeline waveform
//! 9. Mirror Bars — mirrored timeline bars with lower reflection
//! 10. Neon Glow — smooth luminous spline contour timeline waveform
//! 11. Minimal Ribbon — thin continuous symmetric ribbon
//! Supports vertically stacking 1–4 visualizers alongside the full-height Loudness & Phase meter.

use crate::audio::{
    self, AudioEngine, PlaybackSnapshot, SpectrumLut, StereoBalanceBand, LIVE_PCM_LEN,
    LIVE_STEREO_LEN, SPECTRUM_BANDS, STEREO_BALANCE_BANDS,
};
use crate::config::{AppConfig, VisualizerColorPreset, VisualizerPosition, VisualizerPreset};
use crate::theme::{self, TahoeTheme};
use crate::waveform::{StereoPeak, WaveformData};
use egui::{
    self, Align2, Color32, ColorImage, CornerRadius, FontId, Id, Mesh, PointerButton, Pos2, Rect,
    RichText, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2,
};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

pub const SPECTROGRAM_COLS: usize = 96;
pub const DIGITAL_BARS_COUNT: usize = 32;
pub const PEAK_HISTORY_COLS: usize = 160;
const VECTORSCOPE_TRAIL_FRAMES: usize = 4;

/// Height of a single visualizer lane inside the unified multi-lane card (`1..=4` lanes).
pub fn stack_slot_height(count: usize) -> f32 {
    match count.clamp(1, 4) {
        1 => 118.0,
        2 => 88.0,
        3 => 72.0,
        _ => 62.0,
    }
}

/// Total vertical height of the unified multi-lane visualizer card (`1..=4` lanes, no gaps).
pub fn stack_total_height(count: usize) -> f32 {
    let c = count.clamp(1, 4);
    c as f32 * stack_slot_height(c)
}

#[inline]
fn lane_micro_label(preset: VisualizerPreset) -> &'static str {
    match preset {
        VisualizerPreset::LiveSpectrum => "Spectrum + Wave",
        VisualizerPreset::DigitalBars => "Digital Bars",
        VisualizerPreset::LiveOscilloscope => "Oscilloscope",
        VisualizerPreset::StereoVectorscope => "Vectorscope",
        VisualizerPreset::Spectrogram => "Spectrogram",
        VisualizerPreset::PeakHistory => "Peak History",
        VisualizerPreset::StereoBalance => "Stereo Balance",
        VisualizerPreset::ResonicClassic => "Waveform",
        VisualizerPreset::SoundCloudMirror => "Mirror Bars",
        VisualizerPreset::NeonGlow => "Neon Glow",
        VisualizerPreset::MinimalRibbon => "Minimal Ribbon",
    }
}

/// One column in the scrolling 60fps stereo Peak + RMS loudness history buffer.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PeakHistorySample {
    pub peak_l: f32,
    pub peak_r: f32,
    pub rms_l: f32,
    pub rms_r: f32,
}

#[inline]
fn clamp_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[derive(Default)]
struct CachedWaveformMesh {
    key: Option<(PathBuf, usize, i32, i32, bool)>,
    mesh: Mesh,
}

#[inline]
fn push_mesh_rect(mesh: &mut Mesh, r: Rect, color: Color32) {
    let base = mesh.vertices.len() as u32;
    let uv = egui::epaint::WHITE_UV;
    mesh.vertices.push(egui::epaint::Vertex {
        pos: r.left_top(),
        uv,
        color,
    });
    mesh.vertices.push(egui::epaint::Vertex {
        pos: r.right_top(),
        uv,
        color,
    });
    mesh.vertices.push(egui::epaint::Vertex {
        pos: r.right_bottom(),
        uv,
        color,
    });
    mesh.vertices.push(egui::epaint::Vertex {
        pos: r.left_bottom(),
        uv,
        color,
    });
    mesh.indices
        .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

pub struct VisualizerState {
    // Smoothed live stereo VU peak-hold, RMS, correlation, LUFS-M
    pub meter_peak_hold_l: f32,
    pub meter_peak_hold_r: f32,
    pub meter_disp_l: f32,
    pub meter_disp_r: f32,
    pub meter_rms_l: f32,
    pub meter_rms_r: f32,
    pub corr_disp: f32,
    pub lufs_disp: f32,

    // 48-band real-time spectrum + cached Hann/Goertzel LUT
    pub spectrum_disp: [f32; SPECTRUM_BANDS],
    pub spectrum_peak: [f32; SPECTRUM_BANDS],
    spectrum_lut: SpectrumLut,

    // 32-band live segmented LED digital equalizer + falling peak-hold caps
    pub digital_bars_disp: [f32; DIGITAL_BARS_COUNT],
    pub digital_bars_peak: [f32; DIGITAL_BARS_COUNT],

    // Live stereo snapshot cached for Oscilloscope, Vectorscope & Stereo Balance
    pub live_l: [f32; LIVE_STEREO_LEN],
    pub live_r: [f32; LIVE_STEREO_LEN],
    pub live_sr: u32,

    // Fading multi-frame trail for Stereo Vectorscope (M/S normalized points, recycled Vecs)
    pub vector_trails: VecDeque<Vec<(f32, f32)>>,

    // Scrolling waterfall history for Spectrogram (96 columns × 48 bands) + cached GPU texture
    pub spectrogram_cols: VecDeque<[f32; SPECTRUM_BANDS]>,
    pub spectrogram_accum_dt: f64,
    spectrogram_tex: Option<TextureHandle>,
    spectrogram_tex_key: Option<(Color32, bool, bool)>,
    spectrogram_dirty: bool,
    spectrogram_img: ColorImage,

    // Cached static white waveform meshes per stack slot (painted twice via 2 clip rects)
    waveform_meshes: [CachedWaveformMesh; 4],

    // Live 60fps scrolling stereo L/R peak + RMS loudness history (160 columns)
    pub peak_history: VecDeque<PeakHistorySample>,
    pub peak_history_accum_dt: f64,

    // Smoothed 16-band frequency-dependent stereo pan/width/level
    pub stereo_balance: [StereoBalanceBand; STEREO_BALANCE_BANDS],
}

impl VisualizerState {
    pub fn new() -> Self {
        Self {
            meter_peak_hold_l: 0.0,
            meter_peak_hold_r: 0.0,
            meter_disp_l: 0.0,
            meter_disp_r: 0.0,
            meter_rms_l: 0.0,
            meter_rms_r: 0.0,
            corr_disp: 0.0,
            lufs_disp: -60.0,
            spectrum_disp: [0.0; SPECTRUM_BANDS],
            spectrum_peak: [0.0; SPECTRUM_BANDS],
            spectrum_lut: SpectrumLut::new(48_000),
            digital_bars_disp: [0.0; DIGITAL_BARS_COUNT],
            digital_bars_peak: [0.0; DIGITAL_BARS_COUNT],
            live_l: [0.0; LIVE_STEREO_LEN],
            live_r: [0.0; LIVE_STEREO_LEN],
            live_sr: 48_000,
            vector_trails: VecDeque::with_capacity(VECTORSCOPE_TRAIL_FRAMES + 1),
            spectrogram_cols: VecDeque::with_capacity(SPECTROGRAM_COLS + 1),
            spectrogram_accum_dt: 0.0,
            spectrogram_tex: None,
            spectrogram_tex_key: None,
            spectrogram_dirty: true,
            spectrogram_img: ColorImage::new(
                [SPECTROGRAM_COLS, SPECTRUM_BANDS],
                Color32::TRANSPARENT,
            ),
            waveform_meshes: std::array::from_fn(|_| CachedWaveformMesh::default()),
            peak_history: VecDeque::with_capacity(PEAK_HISTORY_COLS + 1),
            peak_history_accum_dt: 0.0,
            stereo_balance: [StereoBalanceBand::default(); STEREO_BALANCE_BANDS],
        }
    }

    /// Appends one sanitized stereo peak/RMS sample to the bounded `PEAK_HISTORY_COLS` ring buffer.
    pub fn push_peak_history(&mut self, sample: PeakHistorySample) {
        let s = PeakHistorySample {
            peak_l: clamp_unit(sample.peak_l),
            peak_r: clamp_unit(sample.peak_r),
            rms_l: clamp_unit(sample.rms_l),
            rms_r: clamp_unit(sample.rms_r),
        };
        self.peak_history.push_back(s);
        while self.peak_history.len() > PEAK_HISTORY_COLS {
            self.peak_history.pop_front();
        }
    }

    pub fn update(
        &mut self,
        ctx: &egui::Context,
        audio: &AudioEngine,
        snap: &PlaybackSnapshot,
        presets: &[VisualizerPreset],
        loudness_meter_on: bool,
        dt: f64,
    ) {
        let decay = (-dt as f32 * 8.5).exp();
        let hold_decay = (-dt as f32 * 1.4).exp();
        let rms_decay = (-dt as f32 * 5.0).exp();
        self.meter_disp_l = snap.meters.peak_l.max(self.meter_disp_l * decay);
        self.meter_disp_r = snap.meters.peak_r.max(self.meter_disp_r * decay);
        self.meter_rms_l = snap.meters.rms_l.max(self.meter_rms_l * rms_decay);
        self.meter_rms_r = snap.meters.rms_r.max(self.meter_rms_r * rms_decay);
        self.meter_peak_hold_l = snap.meters.peak_l.max(self.meter_peak_hold_l * hold_decay);
        self.meter_peak_hold_r = snap.meters.peak_r.max(self.meter_peak_hold_r * hold_decay);

        let has_vectorscope = presets.contains(&VisualizerPreset::StereoVectorscope);
        let has_spectrogram = presets.contains(&VisualizerPreset::Spectrogram);
        let has_digital_bars = presets.contains(&VisualizerPreset::DigitalBars);
        let has_peak_history = presets.contains(&VisualizerPreset::PeakHistory);
        let has_stereo_balance = presets.contains(&VisualizerPreset::StereoBalance);
        let need_spectrum = has_digital_bars
            || has_spectrogram
            || presets.contains(&VisualizerPreset::LiveSpectrum);
        let need_stereo = loudness_meter_on
            || has_vectorscope
            || has_stereo_balance
            || presets.contains(&VisualizerPreset::LiveOscilloscope);

        if need_stereo && snap.playing {
            let (l, r, sr) = audio.live_stereo_snapshot();
            self.live_l = l;
            self.live_r = r;
            self.live_sr = sr;
            let corr_win = audio::compute_stereo_correlation(&l, &r);
            let lufs_win = audio::compute_momentary_lufs(&l, &r);
            let corr = corr_win * 0.70 + snap.meters.correlation * 0.30;
            let lufs = lufs_win * 0.70 + snap.meters.lufs_m * 0.30;
            let alpha = (dt as f32 * 10.0).clamp(0.08, 0.45);
            self.corr_disp += (corr - self.corr_disp) * alpha;
            self.lufs_disp += (lufs - self.lufs_disp) * alpha;

            if has_vectorscope {
                let step = (LIVE_STEREO_LEN / 160).max(1);
                let inv_sq2 = std::f32::consts::FRAC_1_SQRT_2;
                let mut pts = if self.vector_trails.len() >= VECTORSCOPE_TRAIL_FRAMES {
                    self.vector_trails
                        .pop_front()
                        .unwrap_or_else(|| Vec::with_capacity(160))
                } else {
                    Vec::with_capacity(160)
                };
                pts.clear();
                for i in (0..LIVE_STEREO_LEN).step_by(step) {
                    let lv = l[i];
                    let rv = r[i];
                    let side = (rv - lv) * inv_sq2;
                    let mid = (lv + rv) * inv_sq2;
                    pts.push((side.clamp(-1.0, 1.0), mid.clamp(-1.0, 1.0)));
                }
                self.vector_trails.push_back(pts);
                while self.vector_trails.len() > VECTORSCOPE_TRAIL_FRAMES {
                    self.vector_trails.pop_front();
                }
            }

            if has_stereo_balance {
                let tail_start = LIVE_STEREO_LEN / 2;
                let fresh = audio::compute_stereo_balance_bands(
                    &l[tail_start..],
                    &r[tail_start..],
                    sr,
                );
                let lvl_decay = (-dt as f32 * 9.0).exp();
                let pan_alpha = (dt as f32 * 14.0).clamp(0.12, 0.55);
                for i in 0..STEREO_BALANCE_BANDS {
                    let prev = self.stereo_balance[i];
                    let nxt = fresh[i];
                    let level = if nxt.level > prev.level {
                        prev.level + (nxt.level - prev.level) * 0.65
                    } else {
                        (prev.level * lvl_decay).max(nxt.level)
                    };
                    let pan = if nxt.level > 0.02 {
                        prev.pan + (nxt.pan - prev.pan) * pan_alpha
                    } else {
                        prev.pan * (1.0 - pan_alpha * 0.5)
                    };
                    let width = if nxt.level > 0.02 {
                        prev.width + (nxt.width - prev.width) * pan_alpha
                    } else {
                        prev.width * lvl_decay
                    };
                    self.stereo_balance[i] = StereoBalanceBand {
                        pan: pan.clamp(-1.0, 1.0),
                        width: width.clamp(0.0, 1.0),
                        level: level.clamp(0.0, 1.0),
                    };
                }
            }
        } else if !snap.playing {
            let alpha = (dt as f32 * 6.0).clamp(0.05, 0.35);
            self.corr_disp *= 1.0 - alpha;
            self.lufs_disp += (-60.0 - self.lufs_disp) * alpha;
            if has_vectorscope && !self.vector_trails.is_empty() {
                self.vector_trails.pop_front();
            }
            if has_stereo_balance {
                let b_decay = (-dt as f32 * 8.0).exp();
                let mut settling = false;
                for slot in &mut self.stereo_balance {
                    slot.level *= b_decay;
                    slot.width *= b_decay;
                    slot.pan *= b_decay;
                    if slot.level < 0.004 {
                        *slot = StereoBalanceBand::default();
                    } else {
                        settling = true;
                    }
                }
                if settling {
                    ctx.request_repaint_after(std::time::Duration::from_millis(16));
                }
            }
        }

        if has_peak_history && snap.playing {
            self.peak_history_accum_dt += dt;
            if self.peak_history_accum_dt >= 0.0155 {
                self.peak_history_accum_dt =
                    (self.peak_history_accum_dt - (1.0 / 60.0)).clamp(0.0, 0.016);
                self.push_peak_history(PeakHistorySample {
                    peak_l: self.meter_disp_l,
                    peak_r: self.meter_disp_r,
                    rms_l: self.meter_rms_l,
                    rms_r: self.meter_rms_r,
                });
            }
        }

        // Compute 48-band real-time spectrum when LiveSpectrum, DigitalBars, or Spectrogram is active
        if need_spectrum {
            let spec_decay = (-dt as f32 * 9.5).exp();
            let spec_peak_decay = (-dt as f32 * 1.9).exp();
            let dig_peak_decay = (-dt as f32 * 1.65).exp();

            if snap.playing {
                let (pcm, sr) = if need_stereo {
                    let start = LIVE_STEREO_LEN - LIVE_PCM_LEN;
                    let mut mono = [0.0f32; LIVE_PCM_LEN];
                    for i in 0..LIVE_PCM_LEN {
                        mono[i] = (self.live_l[start + i] + self.live_r[start + i]) * 0.5;
                    }
                    (mono, self.live_sr)
                } else {
                    audio.live_pcm_snapshot()
                };
                if self.spectrum_lut.sample_rate != sr.max(8_000) {
                    self.spectrum_lut = SpectrumLut::new(sr);
                }
                let live = audio::compute_live_spectrum_bands_with_lut(&pcm, &self.spectrum_lut);
                for i in 0..SPECTRUM_BANDS {
                    let target = live[i];
                    let prev = self.spectrum_disp[i];
                    self.spectrum_disp[i] = if target > prev {
                        prev + (target - prev) * 0.65
                    } else {
                        (prev * spec_decay).max(target)
                    };
                    self.spectrum_peak[i] =
                        self.spectrum_disp[i].max(self.spectrum_peak[i] * spec_peak_decay);
                }

                if has_digital_bars {
                    for b in 0..DIGITAL_BARS_COUNT {
                        let f_idx = b as f32 * (SPECTRUM_BANDS - 1) as f32
                            / (DIGITAL_BARS_COUNT - 1) as f32;
                        let lo = (f_idx.floor() as usize).min(SPECTRUM_BANDS - 1);
                        let hi = (lo + 1).min(SPECTRUM_BANDS - 1);
                        let frac = f_idx - lo as f32;
                        let v = self.spectrum_disp[lo] * (1.0 - frac) + self.spectrum_disp[hi] * frac;
                        self.digital_bars_disp[b] = v.clamp(0.0, 1.0);
                        self.digital_bars_peak[b] =
                            v.max(self.digital_bars_peak[b] * dig_peak_decay);
                    }
                }

                if has_spectrogram {
                    self.spectrogram_accum_dt += dt;
                    if self.spectrogram_accum_dt >= 0.032 {
                        self.spectrogram_accum_dt = 0.0;
                        self.spectrogram_cols.push_back(self.spectrum_disp);
                        while self.spectrogram_cols.len() > SPECTROGRAM_COLS {
                            self.spectrogram_cols.pop_front();
                        }
                        self.spectrogram_dirty = true;
                    }
                }
            } else {
                let mut still_settling = false;
                for i in 0..SPECTRUM_BANDS {
                    self.spectrum_disp[i] *= spec_decay;
                    self.spectrum_peak[i] *= spec_peak_decay;
                    if self.spectrum_disp[i] < 0.004 {
                        self.spectrum_disp[i] = 0.0;
                    }
                    if self.spectrum_peak[i] < 0.004 {
                        self.spectrum_peak[i] = 0.0;
                    }
                    if self.spectrum_peak[i] > 0.0 {
                        still_settling = true;
                    }
                }
                if has_digital_bars {
                    for b in 0..DIGITAL_BARS_COUNT {
                        self.digital_bars_disp[b] *= spec_decay;
                        self.digital_bars_peak[b] *= dig_peak_decay;
                        if self.digital_bars_disp[b] < 0.004 {
                            self.digital_bars_disp[b] = 0.0;
                        }
                        if self.digital_bars_peak[b] < 0.004 {
                            self.digital_bars_peak[b] = 0.0;
                        }
                        if self.digital_bars_peak[b] > 0.0 {
                            still_settling = true;
                        }
                    }
                }
                if still_settling {
                    ctx.request_repaint_after(std::time::Duration::from_millis(16));
                }
            }
        }
    }
}

pub fn blend_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = t.clamp(0.0, 1.0);
    let mix = |u: u8, v: u8| -> u8 {
        (u as f32 * (1.0 - f) + v as f32 * f)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

pub fn color_luma(c: Color32) -> f32 {
    0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32
}

#[cfg(test)]
pub fn contrast_text_on(bg: Color32) -> Color32 {
    if color_luma(bg) > 168.0 {
        Color32::from_rgb(0x14, 0x14, 0x16)
    } else {
        Color32::WHITE
    }
}

/// Resolves `(played_color, unplayed_color, playhead_color)` harmoniously for BOTH Dark & Light mode.
pub fn resolve_visualizer_colors(cfg: &AppConfig, t: &TahoeTheme) -> (Color32, Color32, Color32) {
    let mut played = if cfg.visualizer_color == VisualizerColorPreset::Accent {
        t.waveform_played
    } else {
        let accent_rgb = [t.accent.r(), t.accent.g(), t.accent.b()];
        let [r, g, b] =
            cfg.visualizer_color
                .swatch_rgb(t.dark, accent_rgb, cfg.visualizer_custom_rgb);
        Color32::from_rgb(r, g, b)
    };
    if !t.dark && color_luma(played) > 192.0 {
        played = blend_color(played, Color32::from_rgb(0x1C, 0x1C, 0x1E), 0.24);
    }

    let unplayed = match cfg.visualizer_color {
        VisualizerColorPreset::Monochrome => {
            if t.dark {
                Color32::from_rgb(0x5E, 0x5E, 0x64)
            } else {
                Color32::from_rgb(0xA4, 0xA4, 0xAC)
            }
        }
        VisualizerColorPreset::Accent => t.waveform_fill,
        _ => blend_color(t.waveform_fill, played, if t.dark { 0.30 } else { 0.26 }),
    };

    let head = match cfg.visualizer_color {
        VisualizerColorPreset::Monochrome => {
            if t.dark {
                Color32::from_rgb(0xF5, 0xF5, 0xF7)
            } else {
                Color32::from_rgb(0x1C, 0x1C, 0x1E)
            }
        }
        VisualizerColorPreset::Accent => t.accent,
        _ => {
            if t.dark {
                blend_color(played, Color32::WHITE, 0.20)
            } else {
                blend_color(played, Color32::from_rgb(0x10, 0x10, 0x14), 0.14)
            }
        }
    };

    (played, unplayed, head)
}

pub struct VisualizerRenderOutcome {
    pub wf_rect: Rect,
    pub interacted: bool,
    pub seek_secs: Option<f64>,
    pub cfg_changed: bool,
}

#[inline]
fn is_live_only_preset(preset: VisualizerPreset) -> bool {
    matches!(
        preset,
        VisualizerPreset::DigitalBars
            | VisualizerPreset::LiveOscilloscope
            | VisualizerPreset::StereoVectorscope
            | VisualizerPreset::Spectrogram
            | VisualizerPreset::PeakHistory
            | VisualizerPreset::StereoBalance
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_visualizer_and_meter(
    ui: &mut Ui,
    cfg: &mut AppConfig,
    vis: &mut VisualizerState,
    wf_opt: Option<&WaveformData>,
    snap: &PlaybackSnapshot,
    t: &TahoeTheme,
    playbar_focused: bool,
    format_time: impl Fn(f64) -> String,
) -> VisualizerRenderOutcome {
    let mut out = VisualizerRenderOutcome {
        wf_rect: Rect::NOTHING,
        interacted: false,
        seek_secs: None,
        cfg_changed: false,
    };

    if cfg.visualizer_stack.is_empty() {
        cfg.visualizer_stack.push(cfg.visualizer_preset);
    }
    let slots: Vec<VisualizerPreset> = cfg.visualizer_stack.iter().copied().take(4).collect();
    let slot_count = slots.len().clamp(1, 4);
    let total_h = stack_total_height(slot_count);
    const PLAYBAR_H: f32 = 10.0;

    let pad_x = 10.0;
    let meter_w = if cfg.loudness_meter_strip { 64.0 } else { 32.0 };
    let gap = 6.0;
    let avail_w = (ui.available_width() - pad_x * 2.0).max(180.0);
    let wf_w = (avail_w - meter_w - gap).max(110.0);

    let (row_r, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), total_h), egui::Sense::hover());
    let stack_r = Rect::from_min_size(
        Pos2::new(row_r.left() + pad_x, row_r.top()),
        Vec2::new(wf_w, total_h),
    );
    let meter_r = Rect::from_min_size(
        Pos2::new(stack_r.right() + gap, row_r.top()),
        Vec2::new(meter_w, total_h),
    );
    out.wf_rect = stack_r;

    let stereo_split = cfg.visualizer_stereo_split;
    let (played_col, unplayed_col, head_col) = resolve_visualizer_colors(cfg, t);
    let play_frac = if snap.duration_secs > 0.0 {
        (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let guide_col = if t.dark {
        Color32::from_white_alpha(18)
    } else {
        Color32::from_black_alpha(18)
    };
    let lane_divider_col = if t.dark {
        Color32::from_white_alpha(22)
    } else {
        Color32::from_black_alpha(22)
    };
    let corner_r = 11.0;

    // 1. Paint ONE single unified Apple continuous squircle card wrapping ALL stacked lanes
    let any_scope_tint = t.dark
        && slots.iter().any(|&p| {
            matches!(
                p,
                VisualizerPreset::LiveOscilloscope
                    | VisualizerPreset::StereoVectorscope
                    | VisualizerPreset::Spectrogram
                    | VisualizerPreset::PeakHistory
                    | VisualizerPreset::StereoBalance
            )
        });
    let card_bg = if any_scope_tint {
        blend_color(t.waveform_bg, played_col, 0.035)
    } else {
        t.waveform_bg
    };
    theme::paint_squircle_filled(ui.painter(), stack_r, corner_r, card_bg);
    let border_col = if playbar_focused {
        t.accent.gamma_multiply(0.65)
    } else {
        t.border.gamma_multiply(0.72)
    };

    // Reserve dedicated edge-to-edge solid bottom playbar strip flush against both bottom corners,
    // pixel-snapped on Y so the filled and unplayed halves share exact integer top/bottom bounds!
    let lanes_bottom = (stack_r.bottom() - PLAYBAR_H).round().max(stack_r.top() + 24.0);
    let lane_h = (lanes_bottom - stack_r.top()) / slot_count as f32;
    let bar_r = Rect::from_min_max(Pos2::new(stack_r.left(), lanes_bottom), stack_r.max);

    let play_x = stack_r.left() + play_frac * stack_r.width();
    let mut hover_pos: Option<Pos2> = None;

    // 2. Render each stacked visualizer lane seamlessly inside the unified card above `bar_r`
    for (slot_idx, &preset) in slots.iter().enumerate() {
        let lane_top = stack_r.top() + slot_idx as f32 * lane_h;
        let lane_bot = if slot_idx + 1 == slot_count {
            lanes_bottom
        } else {
            lane_top + lane_h
        };
        let lane_r = Rect::from_min_max(
            Pos2::new(stack_r.left(), lane_top),
            Pos2::new(stack_r.right(), lane_bot),
        );

        // Delicate 1px horizontal internal divider hairline between stacked lanes
        if slot_idx > 0 {
            ui.painter().line_segment(
                [
                    Pos2::new(stack_r.left() + 6.0, lane_r.top()),
                    Pos2::new(stack_r.right() - 6.0, lane_r.top()),
                ],
                Stroke::new(1.0, lane_divider_col),
            );
        }

        let wf_resp = ui.interact(
            lane_r,
            Id::new(("os_waveform", slot_idx)),
            egui::Sense::click_and_drag(),
        );
        if wf_resp.hovered() {
            hover_pos = wf_resp.hover_pos();
        }
        if wf_resp.clicked() || wf_resp.dragged_by(PointerButton::Primary) {
            out.interacted = true;
            if snap.duration_secs > 0.0 {
                if let Some(pos) = wf_resp.interact_pointer_pos() {
                    let frac = ((pos.x - stack_r.left()) / stack_r.width().max(1.0))
                        .clamp(0.0, 1.0);
                    out.seek_secs = Some(frac as f64 * snap.duration_secs);
                }
            }
        }

        let pad_top = if slot_count >= 3 { 4.0 } else { 5.0 };
        let pad_bot = pad_top;
        let inner = Rect::from_min_max(
            Pos2::new(lane_r.left() + 4.0, lane_r.top() + pad_top),
            Pos2::new(
                lane_r.right() - 4.0,
                (lane_r.bottom() - pad_bot).max(lane_r.top() + pad_top + 8.0),
            ),
        );
        let mid_y = inner.center().y;
        let ch_h = inner.height() * 0.5;
        let l_center = inner.top() + ch_h * 0.5;
        let r_center = mid_y + ch_h * 0.5;

        // Background guide lines tailored per preset
        match preset {
            VisualizerPreset::LiveOscilloscope => {
                paint_oscilloscope_grid(ui.painter(), inner, played_col, t.dark, stereo_split);
            }
            VisualizerPreset::StereoVectorscope
            | VisualizerPreset::Spectrogram
            | VisualizerPreset::DigitalBars
            | VisualizerPreset::PeakHistory
            | VisualizerPreset::StereoBalance => {}
            VisualizerPreset::SoundCloudMirror => {
                let base_y = inner.top() + inner.height() * 0.66;
                ui.painter().line_segment(
                    [Pos2::new(inner.left(), base_y), Pos2::new(inner.right(), base_y)],
                    Stroke::new(1.0, guide_col),
                );
            }
            VisualizerPreset::LiveSpectrum => {
                ui.painter().line_segment(
                    [Pos2::new(inner.left(), mid_y), Pos2::new(inner.right(), mid_y)],
                    Stroke::new(0.6, guide_col),
                );
            }
            _ => {
                if stereo_split {
                    ui.painter().line_segment(
                        [Pos2::new(inner.left(), mid_y), Pos2::new(inner.right(), mid_y)],
                        Stroke::new(1.0, guide_col),
                    );
                    ui.painter().line_segment(
                        [Pos2::new(inner.left(), l_center), Pos2::new(inner.right(), l_center)],
                        Stroke::new(0.5, guide_col),
                    );
                    ui.painter().line_segment(
                        [Pos2::new(inner.left(), r_center), Pos2::new(inner.right(), r_center)],
                        Stroke::new(0.5, guide_col),
                    );
                } else {
                    ui.painter().line_segment(
                        [Pos2::new(inner.left(), mid_y), Pos2::new(inner.right(), mid_y)],
                        Stroke::new(0.75, guide_col),
                    );
                }
            }
        }

        // A-B Loop Region Shading inside timeline lanes
        if !is_live_only_preset(preset) {
            if let (Some(a), Some(b)) = (snap.loop_a, snap.loop_b) {
                if snap.duration_secs > 0.0 && b > a {
                    let x0 = stack_r.left() + (a / snap.duration_secs) as f32 * stack_r.width();
                    let x1 = stack_r.left() + (b / snap.duration_secs) as f32 * stack_r.width();
                    let ab_r = Rect::from_min_max(
                        Pos2::new(x0, lane_r.top() + 2.0),
                        Pos2::new(x1, lane_r.bottom() - 2.0),
                    );
                    ui.painter()
                        .rect_filled(ab_r, CornerRadius::ZERO, played_col.gamma_multiply(0.13));
                    ui.painter().line_segment(
                        [Pos2::new(x0, lane_r.top() + 2.0), Pos2::new(x0, lane_r.bottom() - 2.0)],
                        Stroke::new(1.5, played_col),
                    );
                    ui.painter().line_segment(
                        [Pos2::new(x1, lane_r.top() + 2.0), Pos2::new(x1, lane_r.bottom() - 2.0)],
                        Stroke::new(1.5, played_col),
                    );
                }
            }
        }

        let wf_painter = ui.painter().with_clip_rect(lane_r.shrink2(Vec2::new(2.0, 1.0)));

        // Active Visualizer Preset Rendering (NO per-lane duplicate scrub bars!)
        match preset {
            VisualizerPreset::DigitalBars => {
                paint_vis_live_digital_bars(
                    &wf_painter,
                    inner,
                    &vis.digital_bars_disp,
                    &vis.digital_bars_peak,
                    played_col,
                    t.dark,
                );
            }
            VisualizerPreset::LiveOscilloscope => {
                paint_vis_live_oscilloscope(
                    &wf_painter,
                    inner,
                    &vis.live_l,
                    &vis.live_r,
                    snap.playing,
                    played_col,
                    stereo_split,
                    t.dark,
                );
            }
            VisualizerPreset::StereoVectorscope => {
                paint_vis_stereo_vectorscope(
                    &wf_painter,
                    inner,
                    &vis.vector_trails,
                    played_col,
                    t.dark,
                );
            }
            VisualizerPreset::Spectrogram => {
                paint_vis_spectrogram(
                    &wf_painter,
                    inner,
                    vis,
                    played_col,
                    t.dark,
                    cfg.visualizer_color == VisualizerColorPreset::Monochrome,
                );
            }
            VisualizerPreset::PeakHistory => {
                paint_vis_peak_history(
                    &wf_painter,
                    inner,
                    &vis.peak_history,
                    played_col,
                    t.warning,
                    stereo_split,
                    t.dark,
                );
            }
            VisualizerPreset::StereoBalance => {
                paint_vis_stereo_balance(
                    &wf_painter,
                    inner,
                    &vis.stereo_balance,
                    played_col,
                    t.dark,
                );
            }
            VisualizerPreset::LiveSpectrum => {
                if let Some(wf) = wf_opt {
                    let filled = if wf.complete {
                        wf.peaks.len()
                    } else {
                        wf.filled_buckets.min(wf.peaks.len())
                    };
                    paint_vis_resonic_classic_cached(
                        &wf_painter,
                        inner,
                        &mut vis.waveform_meshes[slot_idx.min(3)],
                        &wf.path,
                        &wf.peaks,
                        filled,
                        play_x,
                        played_col.gamma_multiply(0.24),
                        unplayed_col.gamma_multiply(0.20),
                        stereo_split,
                    );
                }
                paint_vis_live_spectrum(
                    &wf_painter,
                    inner,
                    &vis.spectrum_disp,
                    &vis.spectrum_peak,
                    played_col,
                    t.dark,
                );
                if slot_idx == 0 && wf_opt.is_none() && !snap.playing {
                    wf_painter.text(
                        lane_r.center(),
                        Align2::CENTER_CENTER,
                        "Select a track or drop audio files",
                        FontId::proportional(12.5),
                        t.secondary.gamma_multiply(0.75),
                    );
                }
            }
            _ => {
                if let Some(wf) = wf_opt {
                    let filled = if wf.complete {
                        wf.peaks.len()
                    } else {
                        wf.filled_buckets.min(wf.peaks.len())
                    };
                    match preset {
                        VisualizerPreset::ResonicClassic => {
                            paint_vis_resonic_classic_cached(
                                &wf_painter,
                                inner,
                                &mut vis.waveform_meshes[slot_idx.min(3)],
                                &wf.path,
                                &wf.peaks,
                                filled,
                                play_x,
                                played_col,
                                unplayed_col,
                                stereo_split,
                            );
                        }
                        VisualizerPreset::SoundCloudMirror => {
                            paint_vis_soundcloud_mirror(
                                &wf_painter,
                                inner,
                                &wf.peaks,
                                filled,
                                play_x,
                                played_col,
                                unplayed_col,
                                stereo_split,
                            );
                        }
                        VisualizerPreset::NeonGlow => {
                            paint_vis_neon_glow(
                                &wf_painter,
                                inner,
                                &wf.peaks,
                                filled,
                                play_x,
                                played_col,
                                unplayed_col,
                                stereo_split,
                                t.dark,
                            );
                        }
                        VisualizerPreset::MinimalRibbon => {
                            paint_vis_minimal_ribbon(
                                &wf_painter,
                                inner,
                                &wf.peaks,
                                filled,
                                play_x,
                                played_col,
                                unplayed_col,
                                stereo_split,
                            );
                        }
                        _ => {}
                    }
                } else if slot_idx == 0 {
                    wf_painter.text(
                        lane_r.center(),
                        Align2::CENTER_CENTER,
                        "Select a track or drop audio files",
                        FontId::proportional(12.5),
                        t.secondary.gamma_multiply(0.75),
                    );
                }
            }
        }

        // Subtle studio rack micro-label at top-left of each lane ONLY when stacked (n > 1)
        if slot_count > 1 {
            wf_painter.text(
                Pos2::new(lane_r.left() + 8.0, lane_r.top() + 8.5),
                Align2::LEFT_CENTER,
                lane_micro_label(preset),
                FontId::proportional(9.5),
                t.secondary.gamma_multiply(0.65),
            );
        }

        // Right-Click Context Menu per Lane (GPU Liquid Glass: Style, Move Up/Down, Add Below, Remove)
        theme::glass_context_menu(&wf_resp, |ui| {
            ui.set_min_width(236.0);

            // 1. Style (changes this specific lane's preset)
            theme::glass_submenu(ui, "Style", |ui| {
                ui.set_min_width(210.0);
                for &p in VisualizerPreset::ALL {
                    let selected = preset == p;
                    let lbl = if selected {
                        format!("✓  {}", p.label())
                    } else {
                        format!("     {}", p.label())
                    };
                    if ui.selectable_label(selected, lbl).clicked() {
                        cfg.set_visualizer_slot(slot_idx, p);
                        out.cfg_changed = true;
                        ui.close_menu();
                    }
                }
            });

            // 2. Stack Visualizers (Add / Move Up / Move Down / Remove)
            ui.add_enabled_ui(cfg.visualizer_stack.len() < 4, |ui| {
                theme::glass_submenu(ui, "Add Visualizer Below +", |ui| {
                    ui.set_min_width(210.0);
                    for &p in VisualizerPreset::ALL {
                        if ui.button(p.label()).clicked() {
                            if cfg.add_visualizer_slot(p) {
                                out.cfg_changed = true;
                            }
                            ui.close_menu();
                        }
                    }
                });
            });

            if cfg.visualizer_stack.len() > 1 {
                if ui
                    .add_enabled(slot_idx > 0, egui::Button::new("Move Up"))
                    .clicked()
                {
                    if cfg.move_visualizer_slot(slot_idx, -1) {
                        out.cfg_changed = true;
                    }
                    ui.close_menu();
                }
                if ui
                    .add_enabled(
                        slot_idx + 1 < cfg.visualizer_stack.len(),
                        egui::Button::new("Move Down"),
                    )
                    .clicked()
                {
                    if cfg.move_visualizer_slot(slot_idx, 1) {
                        out.cfg_changed = true;
                    }
                    ui.close_menu();
                }
                if ui.button("Remove This Visualizer").clicked() {
                    if cfg.remove_visualizer_slot(slot_idx) {
                        out.cfg_changed = true;
                    }
                    ui.close_menu();
                }
            }

            ui.separator();
            ui.label(
                RichText::new("Position")
                    .size(11.0)
                    .strong()
                    .color(t.secondary),
            );
            ui.add_space(2.0);
            for &pos in VisualizerPosition::ALL {
                let selected = cfg.visualizer_position == pos;
                let lbl = if selected {
                    format!("✓  {}", pos.label())
                } else {
                    format!("     {}", pos.label())
                };
                if ui.selectable_label(selected, lbl).clicked() {
                    cfg.visualizer_position = pos;
                    out.cfg_changed = true;
                    ui.close_menu();
                }
            }

            ui.separator();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Color")
                        .size(11.0)
                        .strong()
                        .color(t.secondary),
                );
                ui.label(
                    RichText::new(format!("· {}", cfg.visualizer_color.label()))
                        .size(11.0)
                        .color(t.secondary.gamma_multiply(0.85)),
                );
            });
            ui.add_space(4.0);
            let accent_rgb = [t.accent.r(), t.accent.g(), t.accent.b()];
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                for &swatch in VisualizerColorPreset::SWATCHES {
                    let [r, g, b] =
                        swatch.swatch_rgb(t.dark, accent_rgb, cfg.visualizer_custom_rgb);
                    let col = Color32::from_rgb(r, g, b);
                    let active = cfg.visualizer_color == swatch;
                    let (sr, sresp) =
                        ui.allocate_exact_size(Vec2::splat(20.0), egui::Sense::click());
                    if active {
                        ui.painter()
                            .circle_stroke(sr.center(), 9.2, Stroke::new(2.0, t.text));
                    } else if sresp.hovered() {
                        ui.painter()
                            .circle_stroke(sr.center(), 9.2, Stroke::new(1.4, t.secondary));
                    }
                    ui.painter().circle_filled(sr.center(), 6.8, col);
                    if sresp.clicked() {
                        cfg.visualizer_color = swatch;
                        out.cfg_changed = true;
                    }
                    sresp.on_hover_text(swatch.label());
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let custom_active = cfg.visualizer_color == VisualizerColorPreset::Custom;
                ui.label(
                    RichText::new("Custom")
                        .size(12.0)
                        .color(if custom_active { t.text } else { t.secondary }),
                );
                if ui
                    .color_edit_button_srgb(&mut cfg.visualizer_custom_rgb)
                    .changed()
                {
                    cfg.visualizer_color = VisualizerColorPreset::Custom;
                    out.cfg_changed = true;
                }
            });

            ui.separator();
            if ui
                .checkbox(&mut cfg.visualizer_stereo_split, "Split Stereo (L / R)")
                .changed()
            {
                out.cfg_changed = true;
            }
            if ui
                .checkbox(&mut cfg.loudness_meter_strip, "Loudness & Phase")
                .changed()
            {
                out.cfg_changed = true;
            }
        });
    }

    // 3. Dedicated Solid Edge-to-Edge Square Bottom Playbar (interactive + touches both corners!)
    let bar_resp = ui
        .interact(bar_r, Id::new("os_playbar_strip"), egui::Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if bar_resp.hovered() {
        hover_pos = bar_resp.hover_pos();
    }
    if bar_resp.clicked() || bar_resp.dragged_by(PointerButton::Primary) {
        out.interacted = true;
        if snap.duration_secs > 0.0 {
            if let Some(pos) = bar_resp.interact_pointer_pos() {
                let frac = ((pos.x - stack_r.left()) / stack_r.width().max(1.0)).clamp(0.0, 1.0);
                out.seek_secs = Some(frac as f64 * snap.duration_secs);
            }
        }
    }

    let hover_frac = hover_pos.and_then(|pos| {
        if snap.duration_secs > 0.0 {
            Some(((pos.x - stack_r.left()) / stack_r.width().max(1.0)).clamp(0.0, 1.0))
        } else {
            None
        }
    });
    paint_solid_bottom_playbar(
        ui.painter(),
        stack_r,
        bar_r,
        corner_r,
        if snap.path.is_some() { play_frac } else { 0.0 },
        hover_frac,
        played_col,
        t.dark,
        lane_divider_col,
    );

    // 4. Continuous vertical playhead needle spanning timeline lanes down to the solid playbar
    if snap.path.is_some() {
        for (slot_idx, &preset) in slots.iter().enumerate() {
            if !is_live_only_preset(preset) {
                let y0 = if slot_idx == 0 {
                    stack_r.top() + 2.0
                } else {
                    stack_r.top() + slot_idx as f32 * lane_h
                };
                let y1 = if slot_idx + 1 == slot_count {
                    bar_r.top()
                } else {
                    stack_r.top() + (slot_idx + 1) as f32 * lane_h
                };
                ui.painter().line_segment(
                    [Pos2::new(play_x, y0), Pos2::new(play_x, y1)],
                    Stroke::new(1.8, head_col),
                );
            }
        }
    }

    // 5. ONE Single Top-Right Translucent Glass Timestamp Badge (NEVER duplicated at bottom!)
    let badge_left_x = {
        let time_str = format!(
            "{} / {}",
            format_time(snap.position_secs),
            format_time(snap.duration_secs)
        );
        let clock = if snap.path.is_some() && !snap.playing {
            format!("Paused · {time_str}")
        } else {
            time_str
        };
        let font = FontId::monospace(11.0);
        let g = ui.painter().layout_no_wrap(clock.clone(), font.clone(), t.text);
        let bw = (g.size().x + 16.0).min((stack_r.width() - 16.0).max(60.0));
        let badge_r = Rect::from_min_size(
            Pos2::new(stack_r.right() - bw - 6.0, stack_r.top() + 5.0),
            Vec2::new(bw, 20.0),
        );
        let badge_bg = if t.dark {
            Color32::from_rgba_unmultiplied(24, 24, 28, 178)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 196)
        };
        let badge_rim = if t.dark {
            Color32::from_white_alpha(32)
        } else {
            Color32::from_black_alpha(26)
        };
        ui.painter()
            .rect_filled(badge_r, CornerRadius::same(10), badge_bg);
        ui.painter().rect_stroke(
            badge_r.shrink(0.4),
            CornerRadius::same(10),
            Stroke::new(0.8, badge_rim),
            StrokeKind::Middle,
        );
        ui.painter()
            .text(badge_r.center(), Align2::CENTER_CENTER, clock, font, t.text);
        badge_r.left()
    };

    // Subtle hover-seek hairline + preview pill (ONLY while actively hovering; never overlaps badge)
    if let (Some(pos), Some(f)) = (hover_pos, hover_frac) {
        let ts = format_time(f as f64 * snap.duration_secs);
        ui.painter().line_segment(
            [
                Pos2::new(pos.x, stack_r.top() + 2.0),
                Pos2::new(pos.x, bar_r.top()),
            ],
            Stroke::new(1.0, t.text.gamma_multiply(0.32)),
        );
        let max_pill_x = (badge_left_x - 58.0).max(stack_r.left() + 6.0);
        let pill_x = (pos.x + 6.0).clamp(stack_r.left() + 6.0, max_pill_x);
        let pr = Rect::from_min_size(
            Pos2::new(pill_x, stack_r.top() + 6.0),
            Vec2::new(52.0, 18.0),
        );
        theme::paint_squircle_filled(
            ui.painter(),
            pr,
            5.0,
            t.surface.gamma_multiply(0.92),
        );
        ui.painter().text(
            pr.center(),
            Align2::CENTER_CENTER,
            ts,
            FontId::monospace(10.5),
            t.text,
        );
    }

    // 6. Crisp outer continuous-squircle border stroked LAST so it frames the solid playbar cleanly
    theme::paint_squircle_stroke(
        ui.painter(),
        stack_r,
        corner_r,
        Stroke::new(if playbar_focused { 1.25 } else { 1.0 }, border_col),
    );

    // 7. Right-Side Loudness & Phase Metering Panel (spans full unified card height!)
    paint_meter_strip(
        ui.painter(),
        meter_r,
        vis,
        played_col,
        cfg.loudness_meter_strip,
        t,
    );

    out
}

fn paint_meter_strip(
    p: &egui::Painter,
    meter_r: Rect,
    vis: &VisualizerState,
    played_col: Color32,
    show_loudness_phase: bool,
    t: &TahoeTheme,
) {
    theme::paint_squircle_filled(p, meter_r, 9.0, t.waveform_bg);
    theme::paint_squircle_stroke(
        p,
        meter_r,
        9.0,
        Stroke::new(1.0, t.border.gamma_multiply(0.72)),
    );

    let bottom_extra = if show_loudness_phase { 32.0 } else { 0.0 };
    let bars_rect = Rect::from_min_max(
        Pos2::new(meter_r.left() + 6.0, meter_r.top() + 7.0),
        Pos2::new(
            meter_r.right() - 6.0,
            (meter_r.bottom() - 7.0 - bottom_extra).max(meter_r.top() + 24.0),
        ),
    );
    let gap = 4.0f32;
    let bar_w = ((bars_rect.width() - gap) * 0.5).clamp(5.0, 20.0);
    let total_bars_w = bar_w * 2.0 + gap;
    let start_x = bars_rect.center().x - total_bars_w * 0.5;

    for (ch, (lvl, rms, hold)) in [
        (vis.meter_disp_l, vis.meter_rms_l, vis.meter_peak_hold_l),
        (vis.meter_disp_r, vis.meter_rms_r, vis.meter_peak_hold_r),
    ]
    .into_iter()
    .enumerate()
    {
        let x = start_x + ch as f32 * (bar_w + gap);
        let track = Rect::from_min_size(
            Pos2::new(x, bars_rect.top()),
            Vec2::new(bar_w, bars_rect.height()),
        );
        p.rect_filled(track, CornerRadius::same(3), t.foreground.gamma_multiply(0.35));

        let nf = amp_to_db_norm(lvl);
        let rf = amp_to_db_norm(rms);
        let hf = amp_to_db_norm(hold);
        if nf > 0.01 {
            let fh = nf * track.height();
            let col = if nf > 0.92 {
                t.warning
            } else if nf > 0.76 {
                Color32::from_rgb(0xFF, 0xCC, 0x00)
            } else {
                played_col
            };
            let fill_r =
                Rect::from_min_max(Pos2::new(track.left(), track.bottom() - fh), track.max);
            p.rect_filled(fill_r, CornerRadius::same(3), col.gamma_multiply(0.55));
        }
        if rf > 0.01 {
            let rh = rf * track.height();
            let r_col = if rf > 0.88 { t.warning } else { played_col };
            let rms_r =
                Rect::from_min_max(Pos2::new(track.left(), track.bottom() - rh), track.max);
            p.rect_filled(rms_r, CornerRadius::same(3), r_col);
        }
        if hf > 0.02 {
            let hy = track.bottom() - hf * track.height();
            p.line_segment(
                [Pos2::new(track.left(), hy), Pos2::new(track.right(), hy)],
                Stroke::new(2.0, if hf > 0.92 { t.warning } else { t.text }),
            );
        }
    }

    if show_loudness_phase {
        // Stereo Phase Correlation bar (-1 · 0 · +1)
        let corr_y = bars_rect.bottom() + 8.0;
        let corr_r = Rect::from_min_max(
            Pos2::new(meter_r.left() + 6.0, corr_y),
            Pos2::new(meter_r.right() - 6.0, corr_y + 5.0),
        );
        p.rect_filled(corr_r, CornerRadius::same(2), t.foreground.gamma_multiply(0.45));
        let cx = corr_r.center().x;
        p.line_segment(
            [
                Pos2::new(cx, corr_r.top() - 1.5),
                Pos2::new(cx, corr_r.bottom() + 1.5),
            ],
            Stroke::new(1.0, t.secondary.gamma_multiply(0.65)),
        );
        let c_val = vis.corr_disp.clamp(-1.0, 1.0);
        let dot_x = cx + c_val * (corr_r.width() * 0.5 - 2.0);
        let corr_col = if c_val < -0.15 {
            t.warning
        } else if c_val < 0.25 {
            Color32::from_rgb(0xFF, 0xCC, 0x00)
        } else {
            played_col
        };
        let fill_x0 = cx.min(dot_x);
        let fill_x1 = cx.max(dot_x);
        if (fill_x1 - fill_x0) >= 1.0 {
            p.rect_filled(
                Rect::from_min_max(
                    Pos2::new(fill_x0, corr_r.top()),
                    Pos2::new(fill_x1, corr_r.bottom()),
                ),
                CornerRadius::same(2),
                corr_col.gamma_multiply(0.75),
            );
        }
        p.circle_filled(Pos2::new(dot_x, corr_r.center().y), 2.8, corr_col);

        // Momentary LUFS readout
        let lufs_lbl = if vis.lufs_disp <= -58.5 {
            "-∞ LU".to_string()
        } else {
            format!("{:.1} LU", vis.lufs_disp)
        };
        p.text(
            Pos2::new(meter_r.center().x, meter_r.bottom() - 8.5),
            Align2::CENTER_CENTER,
            lufs_lbl,
            FontId::monospace(9.0),
            t.secondary,
        );
    }
}

#[inline]
fn amp_to_db_norm(v: f32) -> f32 {
    if !v.is_finite() || v <= 0.002 {
        0.0
    } else {
        let db = 20.0 * v.log10();
        ((db + 48.0) / 48.0).clamp(0.0, 1.0)
    }
}

/// Paints the dedicated edge-to-edge solid bottom playbar flush against both bottom corners
/// of the visualizer card (`stack_r`). Uses pixel-snapped, mutually exclusive clip rects for
/// the filled and unplayed halves so there is zero 1px vertical step or alpha overlap, while
/// outer bottom corners hug the exact continuous squircle curvature and the progress edge is 90° square.
#[allow(clippy::too_many_arguments)]
fn paint_solid_bottom_playbar(
    p: &egui::Painter,
    stack_r: Rect,
    bar_r: Rect,
    corner_r: f32,
    play_frac: f32,
    hover_frac: Option<f32>,
    played_col: Color32,
    dark: bool,
    divider_col: Color32,
) {
    let inner_card_r = stack_r.shrink(0.5);
    let inner_corner_r = (corner_r - 0.5).max(0.0);
    let base_clip = p.clip_rect();
    let bar_top = bar_r.top().round();
    let snapped_bar = Rect::from_min_max(Pos2::new(bar_r.left(), bar_top), bar_r.max);

    let clamped_frac = play_frac.clamp(0.0, 1.0);
    let fill_x = if clamped_frac > 0.0005 {
        (snapped_bar.left() + snapped_bar.width() * clamped_frac)
            .round()
            .clamp(snapped_bar.left(), snapped_bar.right())
    } else {
        snapped_bar.left()
    };

    // 1. Solid opaque progress fill `[left .. fill_x]` with razor-sharp 90° square leading edge
    if fill_x > snapped_bar.left() {
        let fill_clip = Rect::from_min_max(
            snapped_bar.min,
            Pos2::new(fill_x, snapped_bar.bottom()),
        )
        .intersect(base_clip);
        if fill_clip.is_positive() {
            let solid_fill = Color32::from_rgb(played_col.r(), played_col.g(), played_col.b());
            let fill_p = p.with_clip_rect(fill_clip);
            theme::paint_squircle_filled(&fill_p, inner_card_r, inner_corner_r, solid_fill);
        }
    }

    // 2. Unplayed trough `[fill_x .. right]` — mutually exclusive with fill so top/bottom heights
    // match to 0.0px with zero double-blending!
    if fill_x < snapped_bar.right() {
        let track_col = if dark {
            Color32::from_rgb(0x38, 0x38, 0x3D)
        } else {
            Color32::from_rgb(0xD4, 0xD4, 0xDA)
        };
        let track_clip = Rect::from_min_max(
            Pos2::new(fill_x, snapped_bar.top()),
            snapped_bar.max,
        )
        .intersect(base_clip);
        if track_clip.is_positive() {
            let track_p = p.with_clip_rect(track_clip);
            theme::paint_squircle_filled(&track_p, inner_card_r, inner_corner_r, track_col);
        }
    }

    // 3. Subtle hover-seek ghost tint strictly over the unplayed range `[fill_x .. hx]`
    if let Some(hf) = hover_frac {
        let hx = (snapped_bar.left() + snapped_bar.width() * hf.clamp(0.0, 1.0))
            .round()
            .clamp(snapped_bar.left(), snapped_bar.right());
        if hx > fill_x {
            let hover_clip = Rect::from_min_max(
                Pos2::new(fill_x, snapped_bar.top()),
                Pos2::new(hx, snapped_bar.bottom()),
            )
            .intersect(base_clip);
            if hover_clip.is_positive() {
                let hover_col = Color32::from_rgba_unmultiplied(
                    played_col.r(),
                    played_col.g(),
                    played_col.b(),
                    if dark { 64 } else { 52 },
                );
                let hover_p = p.with_clip_rect(hover_clip);
                theme::paint_squircle_filled(&hover_p, inner_card_r, inner_corner_r, hover_col);
            }
        }
    }

    // 4. Crisp 1px separator hairline strictly ABOVE `bar_top` (`bar_top - 0.5`) so it NEVER
    // bleeds onto the top pixel row of either the solid fill or unplayed track!
    p.line_segment(
        [
            Pos2::new(stack_r.left() + 0.5, bar_top - 0.5),
            Pos2::new(stack_r.right() - 0.5, bar_top - 0.5),
        ],
        Stroke::new(1.0, divider_col),
    );
}

fn sample_peak_range(peaks: &[StereoPeak], start: usize, end: usize) -> StereoPeak {
    let mut acc = StereoPeak::default();
    let s = start.min(peaks.len().saturating_sub(1));
    let e = end.max(s + 1).min(peaks.len());
    for pk in &peaks[s..e] {
        if pk.l_min < acc.l_min {
            acc.l_min = pk.l_min;
        }
        if pk.l_max > acc.l_max {
            acc.l_max = pk.l_max;
        }
        if pk.r_min < acc.r_min {
            acc.r_min = pk.r_min;
        }
        if pk.r_max > acc.r_max {
            acc.r_max = pk.r_max;
        }
    }
    acc
}

/// 32-band LIVE segmented LED/digital stacked block equalizer with smooth falling peak-hold caps.
fn paint_vis_live_digital_bars(
    p: &egui::Painter,
    inner: Rect,
    disp: &[f32; DIGITAL_BARS_COUNT],
    peak: &[f32; DIGITAL_BARS_COUNT],
    played_col: Color32,
    dark: bool,
) {
    let area = Rect::from_min_max(
        Pos2::new(inner.left() + 3.0, inner.top() + 2.0),
        Pos2::new(inner.right() - 3.0, inner.bottom() - 7.0),
    );
    if !area.is_positive() {
        return;
    }

    let gap_x = 3.0f32;
    let bar_w = ((area.width() - gap_x * (DIGITAL_BARS_COUNT as f32 - 1.0))
        / DIGITAL_BARS_COUNT as f32)
        .max(2.5);
    let pitch_x = bar_w + gap_x;

    let seg_h = if area.height() < 56.0 { 2.8 } else { 3.5 };
    let seg_gap = 1.6f32;
    let seg_pitch = seg_h + seg_gap;
    let max_segs = ((area.height() / seg_pitch).floor() as usize).clamp(4, 32);

    let unlit_col = if dark {
        Color32::from_white_alpha(10)
    } else {
        Color32::from_black_alpha(11)
    };
    let mid_col = played_col.gamma_multiply(0.90);
    let hi_col = blend_color(played_col, Color32::WHITE, if dark { 0.30 } else { 0.14 });
    let cap_col = blend_color(played_col, Color32::WHITE, if dark { 0.58 } else { 0.06 });

    let mut mesh = Mesh::default();
    let est_quads = DIGITAL_BARS_COUNT * max_segs;
    mesh.vertices.reserve(est_quads * 4);
    mesh.indices.reserve(est_quads * 6);

    for b in 0..DIGITAL_BARS_COUNT {
        let x = area.left() + b as f32 * pitch_x;
        let v = disp[b].clamp(0.0, 1.0);
        let pk = peak[b].clamp(0.0, 1.0);
        let lit_segs = ((v * max_segs as f32).round() as usize).min(max_segs);
        let pk_seg = if pk > 0.025 {
            Some(
                ((pk * max_segs as f32).round() as usize)
                    .saturating_sub(1)
                    .min(max_segs - 1),
            )
        } else {
            None
        };

        for s in 0..max_segs {
            let y_bot = area.bottom() - s as f32 * seg_pitch;
            let y_top = (y_bot - seg_h).max(area.top());
            if y_top >= y_bot {
                break;
            }
            let r = Rect::from_min_max(Pos2::new(x, y_top), Pos2::new(x + bar_w, y_bot));
            let col = if pk_seg == Some(s) {
                cap_col
            } else if s < lit_segs {
                let frac = s as f32 / max_segs.max(1) as f32;
                if frac > 0.72 { hi_col } else { mid_col }
            } else {
                unlit_col
            };
            push_mesh_rect(&mut mesh, r, col);
        }
    }
    if !mesh.indices.is_empty() {
        p.add(Shape::mesh(mesh));
    }

    if area.height() >= 60.0 {
        let lbl_col = played_col.gamma_multiply(0.45);
        p.text(
            Pos2::new(area.left() + 4.0, area.top() + 17.0),
            Align2::LEFT_CENTER,
            "40 Hz",
            FontId::monospace(8.5),
            lbl_col,
        );
        p.text(
            Pos2::new(area.center().x, area.top() + 5.0),
            Align2::CENTER_CENTER,
            "1 kHz",
            FontId::monospace(8.5),
            lbl_col,
        );
    }
}

/// Live 60fps scrolling stereo L/R peak + RMS loudness history graph (160 columns right-to-left).
fn paint_vis_peak_history(
    p: &egui::Painter,
    inner: Rect,
    history: &VecDeque<PeakHistorySample>,
    played_col: Color32,
    warn_col: Color32,
    stereo_split: bool,
    dark: bool,
) {
    let area = Rect::from_min_max(
        Pos2::new(inner.left() + 2.0, inner.top() + 1.0),
        Pos2::new(inner.right() - 2.0, inner.bottom() - 6.0),
    );
    if !area.is_positive() {
        return;
    }

    let grid_col = played_col.gamma_multiply(if dark { 0.14 } else { 0.16 });
    let lbl_col = played_col.gamma_multiply(0.55);
    let col_w = area.width() / PEAK_HISTORY_COLS as f32;
    let offset = PEAK_HISTORY_COLS.saturating_sub(history.len());
    let crest_col = blend_color(played_col, Color32::WHITE, if dark { 0.42 } else { 0.12 });

    if stereo_split {
        let mid_y = area.center().y;
        let half_h = (area.height() * 0.5 - 1.0).max(6.0);
        p.line_segment(
            [Pos2::new(area.left(), mid_y), Pos2::new(area.right(), mid_y)],
            Stroke::new(0.8, grid_col.gamma_multiply(1.4)),
        );
        // -12 dB reference guides in L and R lanes
        let ref_off = 0.75 * half_h;
        p.line_segment(
            [
                Pos2::new(area.left(), mid_y - ref_off),
                Pos2::new(area.right(), mid_y - ref_off),
            ],
            Stroke::new(0.5, grid_col),
        );
        p.line_segment(
            [
                Pos2::new(area.left(), mid_y + ref_off),
                Pos2::new(area.right(), mid_y + ref_off),
            ],
            Stroke::new(0.5, grid_col),
        );

        let mut mesh = Mesh::default();
        mesh.vertices.reserve(history.len() * 16);
        mesh.indices.reserve(history.len() * 24);
        let mut l_crest = Vec::with_capacity(history.len());
        let mut r_crest = Vec::with_capacity(history.len());
        for (i, s) in history.iter().enumerate() {
            let x0 = area.left() + (offset + i) as f32 * col_w;
            let x1 = (x0 + col_w + 0.35).min(area.right());
            let xc = (x0 + x1) * 0.5;

            let pl = amp_to_db_norm(s.peak_l);
            let rl = amp_to_db_norm(s.rms_l);
            let pr = amp_to_db_norm(s.peak_r);
            let rr = amp_to_db_norm(s.rms_r);

            let ly_pk = mid_y - pl * half_h;
            let ry_pk = mid_y + pr * half_h;
            l_crest.push(Pos2::new(xc, ly_pk));
            r_crest.push(Pos2::new(xc, ry_pk));

            if pl > 0.01 {
                let c = if pl > 0.94 { warn_col } else { played_col };
                push_mesh_rect(
                    &mut mesh,
                    Rect::from_min_max(Pos2::new(x0, ly_pk), Pos2::new(x1, mid_y)),
                    c.gamma_multiply(0.32),
                );
            }
            if rl > 0.01 {
                push_mesh_rect(
                    &mut mesh,
                    Rect::from_min_max(
                        Pos2::new(x0, mid_y - rl * half_h),
                        Pos2::new(x1, mid_y),
                    ),
                    played_col.gamma_multiply(0.84),
                );
            }
            if pr > 0.01 {
                let c = if pr > 0.94 { warn_col } else { played_col };
                push_mesh_rect(
                    &mut mesh,
                    Rect::from_min_max(Pos2::new(x0, mid_y), Pos2::new(x1, ry_pk)),
                    c.gamma_multiply(0.30),
                );
            }
            if rr > 0.01 {
                push_mesh_rect(
                    &mut mesh,
                    Rect::from_min_max(
                        Pos2::new(x0, mid_y),
                        Pos2::new(x1, mid_y + rr * half_h),
                    ),
                    played_col.gamma_multiply(0.76),
                );
            }
        }
        if !mesh.indices.is_empty() {
            p.add(Shape::mesh(mesh));
        }
        if l_crest.len() >= 2 {
            p.add(Shape::line(l_crest, Stroke::new(1.15, crest_col)));
            p.add(Shape::line(
                r_crest,
                Stroke::new(1.15, crest_col.gamma_multiply(0.85)),
            ));
        }

        p.text(
            Pos2::new(area.left() + 4.0, area.top() + 6.0),
            Align2::LEFT_CENTER,
            "L",
            FontId::monospace(8.5),
            lbl_col,
        );
        p.text(
            Pos2::new(area.left() + 4.0, area.bottom() - 6.0),
            Align2::LEFT_CENTER,
            "R",
            FontId::monospace(8.5),
            lbl_col,
        );
    } else {
        // Full-height bottom-up mastering peak + RMS history
        for (db, lbl) in [(-6.0f32, "-6"), (-12.0, "-12"), (-24.0, "-24")] {
            let norm = ((db + 48.0) / 48.0).clamp(0.0, 1.0);
            let y = area.bottom() - norm * area.height();
            p.line_segment(
                [Pos2::new(area.left(), y), Pos2::new(area.right(), y)],
                Stroke::new(0.55, grid_col),
            );
            if area.height() >= 64.0 {
                p.text(
                    Pos2::new(area.left() + 4.0, y - 5.0),
                    Align2::LEFT_CENTER,
                    lbl,
                    FontId::monospace(8.0),
                    lbl_col,
                );
            }
        }

        let mut mesh = Mesh::default();
        mesh.vertices.reserve(history.len() * 8);
        mesh.indices.reserve(history.len() * 12);
        let mut crest = Vec::with_capacity(history.len());
        for (i, s) in history.iter().enumerate() {
            let x0 = area.left() + (offset + i) as f32 * col_w;
            let x1 = (x0 + col_w + 0.35).min(area.right());
            let pk = amp_to_db_norm(s.peak_l.max(s.peak_r));
            let rms = amp_to_db_norm(s.rms_l.max(s.rms_r));
            let y_pk = area.bottom() - pk * area.height();
            crest.push(Pos2::new((x0 + x1) * 0.5, y_pk));

            if pk > 0.01 {
                let c = if pk > 0.94 { warn_col } else { played_col };
                push_mesh_rect(
                    &mut mesh,
                    Rect::from_min_max(Pos2::new(x0, y_pk), Pos2::new(x1, area.bottom())),
                    c.gamma_multiply(0.32),
                );
            }
            if rms > 0.01 {
                push_mesh_rect(
                    &mut mesh,
                    Rect::from_min_max(
                        Pos2::new(x0, area.bottom() - rms * area.height()),
                        Pos2::new(x1, area.bottom()),
                    ),
                    played_col.gamma_multiply(0.84),
                );
            }
        }
        if !mesh.indices.is_empty() {
            p.add(Shape::mesh(mesh));
        }
        if crest.len() >= 2 {
            p.add(Shape::line(crest, Stroke::new(1.2, crest_col)));
        }
    }
}

/// Live 16-band frequency-dependent stereo width & L/R panning spectrum
/// (horizontal L↔R stereo spread bars stacked vertically from Sub at bottom to Air at top).
fn paint_vis_stereo_balance(
    p: &egui::Painter,
    inner: Rect,
    bands: &[StereoBalanceBand; STEREO_BALANCE_BANDS],
    played_col: Color32,
    dark: bool,
) {
    let area = Rect::from_min_max(
        Pos2::new(inner.left() + 2.0, inner.top() + 2.0),
        Pos2::new(inner.right() - 2.0, inner.bottom() - 6.0),
    );
    if !area.is_positive() {
        return;
    }

    let label_pad = 30.0f32;
    let plot = Rect::from_min_max(
        Pos2::new((area.left() + label_pad).min(area.center().x), area.top()),
        Pos2::new((area.right() - 18.0).max(area.center().x + 20.0), area.bottom()),
    );
    let cx = plot.center().x;
    let half_w = (plot.width() * 0.5).max(16.0);

    let grid_col = played_col.gamma_multiply(if dark { 0.14 } else { 0.16 });
    let major_col = played_col.gamma_multiply(if dark { 0.28 } else { 0.30 });
    let lbl_col = played_col.gamma_multiply(0.55);

    // Vertical pan grid: -100% (L), -50%, Center (C), +50%, +100% (R)
    for &frac in &[-1.0f32, -0.5, 0.0, 0.5, 1.0] {
        let x = cx + frac * (half_w - 2.0);
        p.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(
                if frac == 0.0 { 1.0 } else { 0.55 },
                if frac == 0.0 { major_col } else { grid_col },
            ),
        );
    }

    let row_h = plot.height() / STEREO_BALANCE_BANDS as f32;
    let bar_h = (row_h - 1.1).clamp(1.5, 5.2);
    let core_col = blend_color(played_col, Color32::WHITE, if dark { 0.45 } else { 0.12 });
    let track_col = if dark {
        Color32::from_white_alpha(8)
    } else {
        Color32::from_black_alpha(9)
    };

    for (b, band) in bands.iter().enumerate() {
        let cy = plot.bottom() - (b as f32 + 0.5) * row_h;
        let y0 = cy - bar_h * 0.5;
        let y1 = cy + bar_h * 0.5;

        // Subtle horizontal lane baseline
        p.rect_filled(
            Rect::from_min_max(Pos2::new(plot.left(), y0), Pos2::new(plot.right(), y1)),
            CornerRadius::same(1),
            track_col,
        );

        if band.level < 0.015 {
            continue;
        }

        let pan_x = cx + band.pan.clamp(-1.0, 1.0) * (half_w - 4.0);
        let spread = (band.width * half_w * 0.72 + 2.5) * (0.28 + 0.72 * band.level);
        let x_lo = (pan_x - spread).max(plot.left());
        let x_hi = (pan_x + spread).min(plot.right());

        // Outer translucent stereo spread bar
        p.rect_filled(
            Rect::from_min_max(Pos2::new(x_lo, y0), Pos2::new(x_hi, y1)),
            CornerRadius::same(2),
            played_col.gamma_multiply((0.26 + 0.64 * band.level).clamp(0.18, 0.92)),
        );

        // Crisp bright pan center marker
        let dot_half = (bar_h * 0.65).clamp(1.5, 3.2);
        p.rect_filled(
            Rect::from_min_max(
                Pos2::new((pan_x - dot_half).max(plot.left()), y0),
                Pos2::new((pan_x + dot_half).min(plot.right()), y1),
            ),
            CornerRadius::same(2),
            core_col.gamma_multiply((0.45 + 0.55 * band.level).clamp(0.35, 1.0)),
        );
    }

    // Frequency region labels along left edge (Sub -> Bass -> Mid -> Air)
    let font = FontId::monospace(8.0);
    if area.height() >= 76.0 {
        for (lbl, frac) in [("Air", 0.08f32), ("Mid", 0.42), ("Bass", 0.72), ("Sub", 0.93)] {
            p.text(
                Pos2::new(area.left() + 2.0, plot.top() + plot.height() * frac),
                Align2::LEFT_CENTER,
                lbl,
                font.clone(),
                lbl_col,
            );
        }
    } else {
        p.text(
            Pos2::new(area.left() + 2.0, plot.top() + 6.0),
            Align2::LEFT_CENTER,
            "Air",
            font.clone(),
            lbl_col,
        );
        p.text(
            Pos2::new(area.left() + 2.0, plot.bottom() - 6.0),
            Align2::LEFT_CENTER,
            "Sub",
            font.clone(),
            lbl_col,
        );
    }

    // L / R edge indicators
    p.text(
        Pos2::new(plot.left() + 4.0, plot.top() + 6.0),
        Align2::LEFT_CENTER,
        "L",
        font.clone(),
        lbl_col,
    );
    p.text(
        Pos2::new(plot.right() - 4.0, plot.top() + 6.0),
        Align2::RIGHT_CENTER,
        "R",
        font,
        lbl_col,
    );
}

fn paint_vis_live_oscilloscope(
    p: &egui::Painter,
    inner: Rect,
    live_l: &[f32; LIVE_STEREO_LEN],
    live_r: &[f32; LIVE_STEREO_LEN],
    playing: bool,
    played_col: Color32,
    stereo_split: bool,
    dark: bool,
) {
    let scope_r = Rect::from_min_max(inner.min, Pos2::new(inner.right(), inner.bottom() - 6.0));
    let window = 512usize;
    let mut mono = [0.0f32; LIVE_STEREO_LEN];
    for i in 0..LIVE_STEREO_LEN {
        mono[i] = (live_l[i] + live_r[i]) * 0.5;
    }
    let trig = if playing {
        audio::find_oscilloscope_trigger(&mono, window)
    } else {
        0
    };
    let draw_trace = |samples: &[f32], center_y: f32, amp: f32, col: Color32| {
        let mut pts = Vec::with_capacity(window);
        let step_x = scope_r.width() / (window - 1) as f32;
        for i in 0..window {
            let v = if playing {
                samples[(trig + i).min(LIVE_STEREO_LEN - 1)].clamp(-1.0, 1.0)
            } else {
                0.0
            };
            pts.push(Pos2::new(
                scope_r.left() + i as f32 * step_x,
                center_y - v * amp,
            ));
        }
        if pts.len() >= 2 {
            let hot = blend_color(col, Color32::WHITE, if dark { 0.45 } else { 0.12 });
            p.add(Shape::line(
                pts.clone(),
                Stroke::new(5.2, col.gamma_multiply(if dark { 0.16 } else { 0.12 })),
            ));
            p.add(Shape::line(
                pts.clone(),
                Stroke::new(2.4, col.gamma_multiply(if dark { 0.40 } else { 0.28 })),
            ));
            p.add(Shape::line(pts, Stroke::new(1.3, hot)));
        }
    };

    if stereo_split {
        let half_h = scope_r.height() * 0.5;
        let amp = (half_h * 0.44).max(5.0);
        draw_trace(live_l, scope_r.top() + half_h * 0.5, amp, played_col);
        draw_trace(
            live_r,
            scope_r.top() + half_h * 1.5,
            amp,
            played_col.gamma_multiply(0.86),
        );
    } else {
        let amp = (scope_r.height() * 0.44).max(8.0);
        draw_trace(&mono, scope_r.center().y, amp, played_col);
    }
}

fn paint_vis_stereo_vectorscope(
    p: &egui::Painter,
    inner: Rect,
    trails: &VecDeque<Vec<(f32, f32)>>,
    played_col: Color32,
    dark: bool,
) {
    let area = Rect::from_min_max(inner.min, Pos2::new(inner.right(), inner.bottom() - 6.0));
    let side = (area.height() * 0.90).min(area.width() * 0.48).max(32.0);
    let r = side * 0.5;
    let c = area.center();

    let grid_col = played_col.gamma_multiply(if dark { 0.20 } else { 0.22 });
    let diag_col = played_col.gamma_multiply(if dark { 0.30 } else { 0.32 });

    let top = Pos2::new(c.x, c.y - r);
    let right = Pos2::new(c.x + r, c.y);
    let bottom = Pos2::new(c.x, c.y + r);
    let left = Pos2::new(c.x - r, c.y);
    p.add(Shape::closed_line(
        vec![top, right, bottom, left],
        Stroke::new(0.9, grid_col),
    ));
    p.circle_stroke(c, r * 0.55, Stroke::new(0.6, grid_col.gamma_multiply(0.65)));
    p.line_segment([top, bottom], Stroke::new(0.8, diag_col));
    p.line_segment([left, right], Stroke::new(0.8, grid_col));

    let d45 = r * 0.76;
    let lbl_col = played_col.gamma_multiply(0.65);
    if area.height() >= 68.0 {
        p.text(
            Pos2::new(c.x, top.y - 3.0),
            Align2::CENTER_BOTTOM,
            "+M",
            FontId::monospace(8.5),
            lbl_col,
        );
    }
    p.text(
        Pos2::new(c.x - d45 - 8.0, c.y - d45 * 0.45),
        Align2::CENTER_CENTER,
        "L",
        FontId::monospace(9.0),
        lbl_col,
    );
    p.text(
        Pos2::new(c.x + d45 + 8.0, c.y - d45 * 0.45),
        Align2::CENTER_CENTER,
        "R",
        FontId::monospace(9.0),
        lbl_col,
    );

    let total = trails.len().max(1);
    let hot = blend_color(played_col, Color32::WHITE, if dark { 0.45 } else { 0.10 });
    for (ti, frame) in trails.iter().enumerate() {
        let age_t = (ti + 1) as f32 / total as f32;
        let alpha = age_t * age_t;
        let pts: Vec<Pos2> = frame
            .iter()
            .map(|&(sx, my)| Pos2::new(c.x + sx * r * 0.92, c.y - my * r * 0.92))
            .collect();
        if pts.len() >= 2 {
            if ti + 1 == total {
                p.add(Shape::line(
                    pts.clone(),
                    Stroke::new(3.0, played_col.gamma_multiply(0.28)),
                ));
                p.add(Shape::line(pts, Stroke::new(1.2, hot)));
            } else {
                p.add(Shape::line(
                    pts,
                    Stroke::new(1.0, played_col.gamma_multiply(0.32 * alpha)),
                ));
            }
        }
    }
}

fn paint_vis_spectrogram(
    p: &egui::Painter,
    inner: Rect,
    vis: &mut VisualizerState,
    played_col: Color32,
    dark: bool,
    monochrome: bool,
) {
    let area = inner;
    let tex_key = (played_col, dark, monochrome);
    let needs_upload =
        vis.spectrogram_tex.is_none() || vis.spectrogram_tex_key != Some(tex_key) || vis.spectrogram_dirty;

    if needs_upload {
        let offset = SPECTROGRAM_COLS.saturating_sub(vis.spectrogram_cols.len());
        let hot_col = if monochrome {
            if dark {
                Color32::WHITE
            } else {
                Color32::from_rgb(0x14, 0x14, 0x18)
            }
        } else {
            blend_color(played_col, Color32::WHITE, if dark { 0.52 } else { 0.12 })
        };

        vis.spectrogram_img.pixels.fill(Color32::TRANSPARENT);
        for (ci, col_bands) in vis.spectrogram_cols.iter().enumerate() {
            let col_x = offset + ci;
            if col_x >= SPECTROGRAM_COLS {
                break;
            }
            for (bi, &mag) in col_bands.iter().enumerate() {
                if mag < 0.04 {
                    continue;
                }
                let row_y = SPECTRUM_BANDS - 1 - bi;
                let c = if mag > 0.72 {
                    blend_color(played_col, hot_col, (mag - 0.72) / 0.28)
                } else {
                    played_col.gamma_multiply((mag * 1.15).clamp(0.08, 0.95))
                };
                vis.spectrogram_img.pixels[row_y * SPECTROGRAM_COLS + col_x] = c;
            }
        }

        if let Some(ref mut tex) = vis.spectrogram_tex {
            tex.set(vis.spectrogram_img.clone(), TextureOptions::NEAREST);
        } else {
            vis.spectrogram_tex = Some(p.ctx().load_texture(
                "os_spectrogram_96x48",
                vis.spectrogram_img.clone(),
                TextureOptions::NEAREST,
            ));
        }
        vis.spectrogram_tex_key = Some(tex_key);
        vis.spectrogram_dirty = false;
    }

    if let Some(ref tex) = vis.spectrogram_tex {
        p.image(
            tex.id(),
            area,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    }

    let lbl_col = played_col.gamma_multiply(0.55);
    p.text(
        Pos2::new(area.left() + 5.0, area.top() + 21.0),
        Align2::LEFT_CENTER,
        "16 kHz",
        FontId::monospace(8.5),
        lbl_col,
    );
    p.text(
        Pos2::new(area.left() + 5.0, area.bottom() - 7.0),
        Align2::LEFT_CENTER,
        "40 Hz",
        FontId::monospace(8.5),
        lbl_col,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_vis_resonic_classic_cached(
    p: &egui::Painter,
    inner: Rect,
    cache: &mut CachedWaveformMesh,
    wf_path: &Path,
    peaks: &[StereoPeak],
    filled: usize,
    play_x: f32,
    played_col: Color32,
    unplayed_col: Color32,
    stereo_split: bool,
) {
    let w_q = (inner.width() * 4.0).round() as i32;
    let h_q = (inner.height() * 4.0).round() as i32;
    let need_rebuild = match cache.key.as_ref() {
        Some((cp, cf, cw, ch, cs)) => {
            cp != wf_path || *cf != filled || *cw != w_q || *ch != h_q || *cs != stereo_split
        }
        None => true,
    };

    if need_rebuild {
        cache.mesh.vertices.clear();
        cache.mesh.indices.clear();

        let cols = (inner.width().round() as usize).clamp(48, 1800);
        let n_peaks = peaks.len().max(1);
        let step_x = inner.width() / cols as f32;
        let half_w = step_x.max(1.0) * 0.5;
        let h = inner.height();
        let mid_y = h * 0.5;
        let ch_h = h * 0.5;
        let l_center = ch_h * 0.5;
        let r_center = mid_y + ch_h * 0.5;
        let amp_split = (ch_h * 0.46).max(4.0);
        let amp_mono = (h * 0.46).max(8.0);

        let est_bars = cols * if stereo_split { 2 } else { 1 };
        cache.mesh.vertices.reserve(est_bars * 4);
        cache.mesh.indices.reserve(est_bars * 6);

        for c in 0..cols {
            let p_idx = (c * n_peaks) / cols;
            if p_idx >= filled {
                break;
            }
            let pk = peaks[p_idx];
            let x = c as f32 * step_x;
            let x0 = x - half_w;
            let x1 = x + half_w;

            if stereo_split {
                let ly0 = (l_center - pk.l_max.abs().min(1.0) * amp_split).min(l_center - 0.5);
                let ly1 = (l_center + pk.l_min.abs().min(1.0) * amp_split).max(l_center + 0.5);
                push_mesh_rect(
                    &mut cache.mesh,
                    Rect::from_min_max(Pos2::new(x0, ly0), Pos2::new(x1, ly1)),
                    Color32::WHITE,
                );
                let ry0 = (r_center - pk.r_max.abs().min(1.0) * amp_split).min(r_center - 0.5);
                let ry1 = (r_center + pk.r_min.abs().min(1.0) * amp_split).max(r_center + 0.5);
                push_mesh_rect(
                    &mut cache.mesh,
                    Rect::from_min_max(Pos2::new(x0, ry0), Pos2::new(x1, ry1)),
                    Color32::WHITE,
                );
            } else {
                let up = pk.l_max.abs().max(pk.r_max.abs()).min(1.0);
                let dn = pk.l_min.abs().max(pk.r_min.abs()).min(1.0);
                let y0 = (mid_y - up * amp_mono).min(mid_y - 0.6);
                let y1 = (mid_y + dn * amp_mono).max(mid_y + 0.6);
                push_mesh_rect(
                    &mut cache.mesh,
                    Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1)),
                    Color32::WHITE,
                );
            }
        }
        cache.key = Some((wf_path.to_path_buf(), filled, w_q, h_q, stereo_split));
    }

    if cache.mesh.indices.is_empty() {
        return;
    }

    let origin = inner.min.to_vec2();
    let base_clip = p.clip_rect();
    let split_x = play_x.clamp(inner.left(), inner.right());

    // Paint cached white waveform mesh twice using 2 mutually exclusive clip rects
    if split_x > inner.left() {
        let clip_l = Rect::from_min_max(inner.min, Pos2::new(split_x, inner.bottom()))
            .intersect(base_clip);
        if clip_l.is_positive() {
            let mut m = cache.mesh.clone();
            for v in &mut m.vertices {
                v.pos += origin;
                v.color = played_col;
            }
            p.with_clip_rect(clip_l).add(Shape::mesh(m));
        }
    }
    if split_x < inner.right() {
        let clip_r = Rect::from_min_max(Pos2::new(split_x, inner.top()), inner.max)
            .intersect(base_clip);
        if clip_r.is_positive() {
            let mut m = cache.mesh.clone();
            for v in &mut m.vertices {
                v.pos += origin;
                v.color = unplayed_col;
            }
            p.with_clip_rect(clip_r).add(Shape::mesh(m));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_vis_soundcloud_mirror(
    p: &egui::Painter,
    inner: Rect,
    peaks: &[StereoPeak],
    filled: usize,
    play_x: f32,
    played_col: Color32,
    unplayed_col: Color32,
    stereo_split: bool,
) {
    let pitch = 4.0f32;
    let bar_w = 2.6f32;
    let n_bars = ((inner.width() / pitch).floor() as usize).clamp(16, 480);
    let n_peaks = peaks.len().max(1);
    let base_y = inner.top() + inner.height() * 0.66;
    let up_max = (base_y - inner.top() - 2.0).max(6.0);
    let dn_max = (inner.bottom() - base_y - 2.0).max(4.0);

    for b in 0..n_bars {
        let p0 = (b * n_peaks) / n_bars;
        let p1 = (((b + 1) * n_peaks) / n_bars).max(p0 + 1);
        if p0 >= filled {
            break;
        }
        let pk = sample_peak_range(peaks, p0, p1.min(filled));
        let x = inner.left() + b as f32 * pitch;
        let col = if x + bar_w * 0.5 <= play_x {
            played_col
        } else {
            unplayed_col
        };

        let l_amp = pk.l_max.abs().max(pk.l_min.abs()).min(1.0);
        let r_amp = pk.r_max.abs().max(pk.r_min.abs()).min(1.0);
        let (up_a, dn_a) = if stereo_split {
            (l_amp, r_amp)
        } else {
            let m = l_amp.max(r_amp);
            (m, m)
        };

        let uh = (up_a * up_max).max(1.5);
        let dh = (dn_a * dn_max).max(1.2);
        let up_r = Rect::from_min_max(
            Pos2::new(x, base_y - 1.0 - uh),
            Pos2::new(x + bar_w, base_y - 1.0),
        );
        let dn_r = Rect::from_min_max(
            Pos2::new(x, base_y + 1.0),
            Pos2::new(x + bar_w, base_y + 1.0 + dh),
        );
        p.rect_filled(
            up_r,
            CornerRadius {
                nw: 1,
                ne: 1,
                sw: 0,
                se: 0,
            },
            col,
        );
        p.rect_filled(
            dn_r,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: 1,
                se: 1,
            },
            col.gamma_multiply(0.38),
        );
    }
}

fn build_smoothed_envelope(
    peaks: &[StereoPeak],
    filled: usize,
    n_pts: usize,
    extract: impl Fn(StereoPeak) -> (f32, f32),
) -> Vec<(f32, f32)> {
    let n_peaks = peaks.len().max(1);
    let mut raw = Vec::with_capacity(n_pts);
    for i in 0..n_pts {
        let p0 = (i * n_peaks) / n_pts;
        let p1 = (((i + 1) * n_peaks) / n_pts).max(p0 + 1);
        if p0 >= filled {
            break;
        }
        let pk = sample_peak_range(peaks, p0, p1.min(filled));
        raw.push(extract(pk));
    }
    if raw.len() < 3 {
        return raw;
    }
    let mut smoothed = Vec::with_capacity(raw.len());
    for i in 0..raw.len() {
        let prev = raw[i.saturating_sub(1)];
        let cur = raw[i];
        let next = raw[(i + 1).min(raw.len() - 1)];
        smoothed.push((
            prev.0 * 0.25 + cur.0 * 0.50 + next.0 * 0.25,
            prev.1 * 0.25 + cur.1 * 0.50 + next.1 * 0.25,
        ));
    }
    smoothed
}

fn split_polyline_at_x(pts: &[Pos2], split_x: f32) -> (Vec<Pos2>, Vec<Pos2>) {
    let mut left = Vec::new();
    let mut right = Vec::new();
    for i in 0..pts.len() {
        let cur = pts[i];
        if cur.x <= split_x {
            left.push(cur);
            if i + 1 < pts.len() && pts[i + 1].x > split_x {
                let nxt = pts[i + 1];
                let t = ((split_x - cur.x) / (nxt.x - cur.x).max(1e-4)).clamp(0.0, 1.0);
                let cross = Pos2::new(split_x, cur.y + (nxt.y - cur.y) * t);
                left.push(cross);
                right.push(cross);
            }
        } else {
            right.push(cur);
        }
    }
    (left, right)
}

#[allow(clippy::too_many_arguments)]
fn paint_neon_channel(
    p: &egui::Painter,
    inner: Rect,
    env: &[(f32, f32)],
    n_pts: usize,
    center_y: f32,
    amp_scale: f32,
    play_x: f32,
    played_col: Color32,
    unplayed_col: Color32,
    dark: bool,
) {
    if env.len() < 2 {
        return;
    }
    let step_x = inner.width() / (n_pts.saturating_sub(1)).max(1) as f32;
    let mut top_pts = Vec::with_capacity(env.len());
    let mut bot_pts = Vec::with_capacity(env.len());

    for (i, &(up, dn)) in env.iter().enumerate() {
        let x = inner.left() + i as f32 * step_x;
        let y0 = center_y - up.min(1.0) * amp_scale;
        let y1 = center_y + dn.min(1.0) * amp_scale;
        top_pts.push(Pos2::new(x, y0));
        bot_pts.push(Pos2::new(x, y1));

        let fill_col = if x <= play_x {
            played_col.gamma_multiply(if dark { 0.18 } else { 0.15 })
        } else {
            unplayed_col.gamma_multiply(0.10)
        };
        p.line_segment(
            [Pos2::new(x, y0), Pos2::new(x, y1)],
            Stroke::new((step_x + 0.6).max(1.2), fill_col),
        );
    }

    let core_col = blend_color(played_col, Color32::WHITE, if dark { 0.44 } else { 0.10 });
    for curve in [&top_pts, &bot_pts] {
        let (played_seg, unplayed_seg) = split_polyline_at_x(curve, play_x);
        if unplayed_seg.len() >= 2 {
            p.add(Shape::line(
                unplayed_seg.clone(),
                Stroke::new(2.6, unplayed_col.gamma_multiply(0.22)),
            ));
            p.add(Shape::line(
                unplayed_seg,
                Stroke::new(1.1, unplayed_col.gamma_multiply(0.85)),
            ));
        }
        if played_seg.len() >= 2 {
            p.add(Shape::line(
                played_seg.clone(),
                Stroke::new(6.5, played_col.gamma_multiply(if dark { 0.16 } else { 0.13 })),
            ));
            p.add(Shape::line(
                played_seg.clone(),
                Stroke::new(3.0, played_col.gamma_multiply(if dark { 0.38 } else { 0.28 })),
            ));
            p.add(Shape::line(played_seg, Stroke::new(1.35, core_col)));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_vis_neon_glow(
    p: &egui::Painter,
    inner: Rect,
    peaks: &[StereoPeak],
    filled: usize,
    play_x: f32,
    played_col: Color32,
    unplayed_col: Color32,
    stereo_split: bool,
    dark: bool,
) {
    let n_pts = ((inner.width() / 3.5).round() as usize).clamp(48, 260);
    let mid_y = inner.center().y;
    if stereo_split {
        let ch_h = inner.height() * 0.5;
        let l_env =
            build_smoothed_envelope(peaks, filled, n_pts, |pk| (pk.l_max.abs(), pk.l_min.abs()));
        let r_env =
            build_smoothed_envelope(peaks, filled, n_pts, |pk| (pk.r_max.abs(), pk.r_min.abs()));
        paint_neon_channel(
            p,
            inner,
            &l_env,
            n_pts,
            inner.top() + ch_h * 0.5,
            (ch_h * 0.45).max(4.0),
            play_x,
            played_col,
            unplayed_col,
            dark,
        );
        paint_neon_channel(
            p,
            inner,
            &r_env,
            n_pts,
            mid_y + ch_h * 0.5,
            (ch_h * 0.45).max(4.0),
            play_x,
            played_col,
            unplayed_col,
            dark,
        );
    } else {
        let env = build_smoothed_envelope(peaks, filled, n_pts, |pk| {
            (
                pk.l_max.abs().max(pk.r_max.abs()),
                pk.l_min.abs().max(pk.r_min.abs()),
            )
        });
        paint_neon_channel(
            p,
            inner,
            &env,
            n_pts,
            mid_y,
            (inner.height() * 0.45).max(8.0),
            play_x,
            played_col,
            unplayed_col,
            dark,
        );
    }
}

fn paint_oscilloscope_grid(
    p: &egui::Painter,
    inner: Rect,
    tint: Color32,
    dark: bool,
    stereo_split: bool,
) {
    let grid_col = tint.gamma_multiply(if dark { 0.14 } else { 0.16 });
    let major_col = tint.gamma_multiply(if dark { 0.24 } else { 0.25 });

    for i in 1..8 {
        let x = inner.left() + inner.width() * (i as f32 / 8.0);
        p.line_segment(
            [Pos2::new(x, inner.top()), Pos2::new(x, inner.bottom())],
            Stroke::new(0.6, if i == 4 { major_col } else { grid_col }),
        );
    }
    for j in 1..4 {
        let y = inner.top() + inner.height() * (j as f32 / 4.0);
        p.line_segment(
            [Pos2::new(inner.left(), y), Pos2::new(inner.right(), y)],
            Stroke::new(0.6, if j == 2 { major_col } else { grid_col }),
        );
    }
    let mid_y = inner.center().y;
    for t in 1..32 {
        let x = inner.left() + inner.width() * (t as f32 / 32.0);
        p.line_segment(
            [Pos2::new(x, mid_y - 2.0), Pos2::new(x, mid_y + 2.0)],
            Stroke::new(0.6, major_col),
        );
    }
    if stereo_split {
        let tag_col = tint.gamma_multiply(0.55);
        p.text(
            Pos2::new(inner.left() + 5.0, inner.top() + 8.0),
            Align2::LEFT_CENTER,
            "L",
            FontId::monospace(9.0),
            tag_col,
        );
        p.text(
            Pos2::new(inner.left() + 5.0, mid_y + 8.0),
            Align2::LEFT_CENTER,
            "R",
            FontId::monospace(9.0),
            tag_col,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_ribbon_channel(
    p: &egui::Painter,
    inner: Rect,
    env: &[(f32, f32)],
    n_pts: usize,
    center_y: f32,
    amp_scale: f32,
    play_x: f32,
    played_col: Color32,
    unplayed_col: Color32,
) {
    if env.len() < 2 {
        return;
    }
    let step_x = inner.width() / (n_pts.saturating_sub(1)).max(1) as f32;
    let mut top_pts = Vec::with_capacity(env.len());
    let mut bot_pts = Vec::with_capacity(env.len());

    for (i, &(up, dn)) in env.iter().enumerate() {
        let x = inner.left() + i as f32 * step_x;
        let sym = ((up + dn) * 0.5).min(1.0);
        let half = (sym * amp_scale).max(0.8);
        let y0 = center_y - half;
        let y1 = center_y + half;
        top_pts.push(Pos2::new(x, y0));
        bot_pts.push(Pos2::new(x, y1));

        let fill = if x <= play_x {
            played_col.gamma_multiply(0.24)
        } else {
            unplayed_col.gamma_multiply(0.14)
        };
        p.line_segment(
            [Pos2::new(x, y0), Pos2::new(x, y1)],
            Stroke::new((step_x + 0.5).max(1.2), fill),
        );
    }

    for curve in [&top_pts, &bot_pts] {
        let (played_seg, unplayed_seg) = split_polyline_at_x(curve, play_x);
        if unplayed_seg.len() >= 2 {
            p.add(Shape::line(
                unplayed_seg,
                Stroke::new(1.1, unplayed_col.gamma_multiply(0.75)),
            ));
        }
        if played_seg.len() >= 2 {
            p.add(Shape::line(played_seg, Stroke::new(1.35, played_col)));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_vis_minimal_ribbon(
    p: &egui::Painter,
    inner: Rect,
    peaks: &[StereoPeak],
    filled: usize,
    play_x: f32,
    played_col: Color32,
    unplayed_col: Color32,
    stereo_split: bool,
) {
    let n_pts = ((inner.width() / 4.0).round() as usize).clamp(40, 220);
    let mid_y = inner.center().y;
    if stereo_split {
        let ch_h = inner.height() * 0.5;
        let l_env =
            build_smoothed_envelope(peaks, filled, n_pts, |pk| (pk.l_max.abs(), pk.l_min.abs()));
        let r_env =
            build_smoothed_envelope(peaks, filled, n_pts, |pk| (pk.r_max.abs(), pk.r_min.abs()));
        paint_ribbon_channel(
            p,
            inner,
            &l_env,
            n_pts,
            inner.top() + ch_h * 0.5,
            (ch_h * 0.42).max(4.0),
            play_x,
            played_col,
            unplayed_col,
        );
        paint_ribbon_channel(
            p,
            inner,
            &r_env,
            n_pts,
            mid_y + ch_h * 0.5,
            (ch_h * 0.42).max(4.0),
            play_x,
            played_col,
            unplayed_col,
        );
    } else {
        let env = build_smoothed_envelope(peaks, filled, n_pts, |pk| {
            (
                pk.l_max.abs().max(pk.r_max.abs()),
                pk.l_min.abs().max(pk.r_min.abs()),
            )
        });
        paint_ribbon_channel(
            p,
            inner,
            &env,
            n_pts,
            mid_y,
            (inner.height() * 0.40).max(8.0),
            play_x,
            played_col,
            unplayed_col,
        );
    }
}

fn paint_vis_live_spectrum(
    p: &egui::Painter,
    inner: Rect,
    disp: &[f32; SPECTRUM_BANDS],
    peak: &[f32; SPECTRUM_BANDS],
    played_col: Color32,
    dark: bool,
) {
    let pad_x = 3.0f32;
    let usable_w = (inner.width() - pad_x * 2.0).max(48.0);
    let gap = 2.0f32;
    let bar_w =
        ((usable_w - gap * (SPECTRUM_BANDS as f32 - 1.0)) / SPECTRUM_BANDS as f32).max(1.8);
    let pitch = bar_w + gap;
    let top_reserve = if inner.height() < 76.0 { 6.0 } else { 18.0 };
    let max_h = (inner.height() - top_reserve).max(14.0);
    let bottom_y = inner.bottom() - 2.0;

    let body_col = played_col.gamma_multiply(0.84);
    let top_col = blend_color(played_col, Color32::WHITE, if dark { 0.34 } else { 0.16 });
    let cap_col = blend_color(played_col, Color32::WHITE, if dark { 0.55 } else { 0.08 });

    for i in 0..SPECTRUM_BANDS {
        let x = inner.left() + pad_x + i as f32 * pitch;
        let v = disp[i].clamp(0.0, 1.0);
        let pk = peak[i].clamp(0.0, 1.0);

        if v > 0.008 {
            let bh = (v * max_h).max(2.0);
            let bar_r =
                Rect::from_min_max(Pos2::new(x, bottom_y - bh), Pos2::new(x + bar_w, bottom_y));
            p.rect_filled(
                bar_r,
                CornerRadius {
                    nw: 2,
                    ne: 2,
                    sw: 1,
                    se: 1,
                },
                body_col,
            );
            let hi_h = (bh * 0.28).clamp(2.0, 10.0).min(bh);
            let hi_r = Rect::from_min_max(
                Pos2::new(x, bar_r.top()),
                Pos2::new(x + bar_w, bar_r.top() + hi_h),
            );
            p.rect_filled(
                hi_r,
                CornerRadius {
                    nw: 2,
                    ne: 2,
                    sw: 0,
                    se: 0,
                },
                top_col,
            );
        } else {
            let tick_r = Rect::from_min_max(
                Pos2::new(x, bottom_y - 1.5),
                Pos2::new(x + bar_w, bottom_y),
            );
            p.rect_filled(tick_r, CornerRadius::same(1), played_col.gamma_multiply(0.22));
        }

        if pk > 0.025 {
            let py = (bottom_y - pk * max_h - 2.5).max(inner.top() + 1.0);
            let cap_r = Rect::from_min_max(Pos2::new(x, py), Pos2::new(x + bar_w, py + 2.0));
            p.rect_filled(cap_r, CornerRadius::same(1), cap_col);
        }
    }

    if inner.height() >= 90.0 {
        let lbl_col = played_col.gamma_multiply(0.48);
        p.text(
            Pos2::new(inner.left() + 5.0, inner.top() + 18.0),
            Align2::LEFT_CENTER,
            "40 Hz",
            FontId::monospace(9.0),
            lbl_col,
        );
        p.text(
            Pos2::new(inner.center().x, inner.top() + 7.0),
            Align2::CENTER_CENTER,
            "1 kHz",
            FontId::monospace(9.0),
            lbl_col,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_heights_match_layout_spec() {
        assert!((stack_total_height(0) - 118.0).abs() < 1e-4);
        assert!((stack_total_height(1) - 118.0).abs() < 1e-4);
        assert!((stack_total_height(2) - 176.0).abs() < 1e-4);
        assert!((stack_total_height(3) - 216.0).abs() < 1e-4);
        assert!((stack_total_height(4) - 248.0).abs() < 1e-4);
        assert!((stack_total_height(9) - 248.0).abs() < 1e-4);
    }

    #[test]
    fn peak_history_ring_buffer_clamps_values_and_enforces_capacity() {
        let mut vis = VisualizerState::new();
        for i in 0..(PEAK_HISTORY_COLS + 45) {
            vis.push_peak_history(PeakHistorySample {
                peak_l: if i == 0 { f32::NAN } else { (i as f32) * 0.02 },
                peak_r: -0.5,
                rms_l: 1.75,
                rms_r: 0.42,
            });
        }
        assert_eq!(vis.peak_history.len(), PEAK_HISTORY_COLS);
        for s in &vis.peak_history {
            assert!((0.0..=1.0).contains(&s.peak_l));
            assert!((0.0..=1.0).contains(&s.peak_r));
            assert!((0.0..=1.0).contains(&s.rms_l));
            assert!((0.0..=1.0).contains(&s.rms_r));
        }
        let back = vis.peak_history.back().unwrap();
        assert!((back.peak_l - 1.0).abs() < 1e-6);
        assert!((back.peak_r - 0.0).abs() < 1e-6);
        assert!((back.rms_l - 1.0).abs() < 1e-6);
        assert!((back.rms_r - 0.42).abs() < 1e-6);
    }

    #[test]
    fn zero_brand_mentions_in_ui_sources() {
        let forbidden = ["mini", "meters"].concat();
        for (name, src) in [
            ("visualizers.rs", include_str!("visualizers.rs")),
            ("modals.rs", include_str!("modals.rs")),
            ("app.rs", include_str!("app.rs")),
        ] {
            let lc = src.to_ascii_lowercase();
            assert!(
                !lc.contains(&forbidden),
                "unexpected forbidden brand string in {name}"
            );
        }
    }
}
