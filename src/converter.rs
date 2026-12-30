//! Full FFmpeg Converter Frontend for OpenSound & Right-Click Quick Export.
//!
//! Supports converting any audio or video file (`.wav`, `.flac`, `.mp3`, `.mp4`, `.mkv`, `.mov`,
//! `.webm`, `.ogg`, `.opus`, `.m4a`, `.aiff`, etc.) into:
//! `MP3`, `WAV`, `FLAC`, `OPUS`, `M4A (AAC)`, `OGG (Vorbis)`, `AIFF`, `MP4 (H.264/AAC)`,
//! and `MP4 (Copy Video / AAC Audio)` — with live `-progress pipe:1` progress tracking,
//! loudness normalization (`-14 LUFS`), metadata/cover preservation, and cancellation.

use crate::tags;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvertFormat {
    Mp3,
    Wav,
    Flac,
    Opus,
    M4a,
    Ogg,
    Aiff,
    Mp4H264,
    Mp4CopyVideo,
}

impl ConvertFormat {
    pub const ALL: &'static [Self] = &[
        Self::Mp3,
        Self::Wav,
        Self::Flac,
        Self::Opus,
        Self::M4a,
        Self::Ogg,
        Self::Aiff,
        Self::Mp4H264,
        Self::Mp4CopyVideo,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Mp3 => "MP3 (LAME)",
            Self::Wav => "WAV (PCM 16-bit)",
            Self::Flac => "FLAC (Lossless)",
            Self::Opus => "OPUS",
            Self::M4a => "M4A (AAC)",
            Self::Ogg => "OGG (Vorbis)",
            Self::Aiff => "AIFF (Lossless)",
            Self::Mp4H264 => "MP4 (H.264 / AAC)",
            Self::Mp4CopyVideo => "MP4 (Copy Video / AAC)",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Wav => "wav",
            Self::Flac => "flac",
            Self::Opus => "opus",
            Self::M4a => "m4a",
            Self::Ogg => "ogg",
            Self::Aiff => "aiff",
            Self::Mp4H264 | Self::Mp4CopyVideo => "mp4",
        }
    }

    pub fn is_video_output(self) -> bool {
        matches!(self, Self::Mp4H264 | Self::Mp4CopyVideo)
    }

    pub fn uses_audio_bitrate(self) -> bool {
        matches!(
            self,
            Self::Mp3
                | Self::Opus
                | Self::M4a
                | Self::Ogg
                | Self::Mp4H264
                | Self::Mp4CopyVideo
        )
    }

    pub fn supports_embedded_cover(self) -> bool {
        matches!(self, Self::Mp3 | Self::Flac | Self::M4a)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioBitrate {
    K128,
    K192,
    K256,
    K320,
}

impl AudioBitrate {
    pub const ALL: &'static [Self] = &[Self::K128, Self::K192, Self::K256, Self::K320];

    pub fn label(self) -> &'static str {
        match self {
            Self::K128 => "128 kbps",
            Self::K192 => "192 kbps",
            Self::K256 => "256 kbps",
            Self::K320 => "320 kbps",
        }
    }

    pub fn ffmpeg_arg(self) -> &'static str {
        match self {
            Self::K128 => "128k",
            Self::K192 => "192k",
            Self::K256 => "256k",
            Self::K320 => "320k",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleRateOption {
    Original,
    Hz44100,
    Hz48000,
    Hz96000,
}

impl SampleRateOption {
    pub const ALL: &'static [Self] = &[
        Self::Original,
        Self::Hz44100,
        Self::Hz48000,
        Self::Hz96000,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::Hz44100 => "44100 Hz",
            Self::Hz48000 => "48000 Hz",
            Self::Hz96000 => "96000 Hz",
        }
    }

    pub fn ffmpeg_arg(self) -> Option<&'static str> {
        match self {
            Self::Original => None,
            Self::Hz44100 => Some("44100"),
            Self::Hz48000 => Some("48000"),
            Self::Hz96000 => Some("96000"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelsOption {
    Original,
    Stereo,
    Mono,
}

impl ChannelsOption {
    pub const ALL: &'static [Self] = &[Self::Original, Self::Stereo, Self::Mono];

    pub fn label(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::Stereo => "Stereo (2 ch)",
            Self::Mono => "Mono (1 ch)",
        }
    }

    pub fn ffmpeg_arg(self) -> Option<&'static str> {
        match self {
            Self::Original => None,
            Self::Stereo => Some("2"),
            Self::Mono => Some("1"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConvertOptions {
    pub format: ConvertFormat,
    pub bitrate: AudioBitrate,
    pub sample_rate: SampleRateOption,
    pub channels: ChannelsOption,
    pub loudnorm: bool,
    pub preserve_metadata: bool,
    /// `None` = save right next to the source file.
    pub output_dir: Option<PathBuf>,
}

impl Default for ConvertOptions {
    fn default() -> Self {
        Self {
            format: ConvertFormat::Mp3,
            bitrate: AudioBitrate::K320,
            sample_rate: SampleRateOption::Original,
            channels: ChannelsOption::Original,
            loudnorm: false,
            preserve_metadata: true,
            output_dir: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConvertJobRequest {
    pub input_path: PathBuf,
    pub options: ConvertOptions,
}

/// Computes a non-destructive output path for a conversion job.
/// If target path matches input path (e.g. MP3 -> MP3 in same folder), appends ` (converted)`.
pub fn compute_output_path(input: &Path, opts: &ConvertOptions) -> PathBuf {
    let dir = opts
        .output_dir
        .clone()
        .unwrap_or_else(|| input.parent().unwrap_or_else(|| Path::new(".")).to_path_buf());
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let ext = opts.format.extension();
    let candidate = dir.join(format!("{stem}.{ext}"));
    if candidate
        .to_string_lossy()
        .eq_ignore_ascii_case(&input.to_string_lossy())
    {
        dir.join(format!("{stem} (converted).{ext}"))
    } else {
        candidate
    }
}

/// Builds the complete `ffmpeg` argument list for converting `input` -> `output` with `opts`.
pub fn build_ffmpeg_args(input: &Path, output: &Path, opts: &ConvertOptions) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "warning".into(),
        "-nostats".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-i".into(),
        input.to_string_lossy().to_string(),
    ];

    let input_is_video = tags::is_video_file(input);

    if !opts.format.is_video_output() {
        // Strip video tracks when extracting audio from video containers, or when target container
        // doesn't accept attached cover picture streams cleanly.
        if input_is_video || !opts.preserve_metadata || !opts.format.supports_embedded_cover() {
            args.push("-vn".into());
        } else {
            // Preserve audio + any attached cover art stream cleanly
            args.extend(["-map".into(), "0:a:0".into(), "-map".into(), "0:v?".into(), "-c:v".into(), "copy".into()]);
        }
    }

    match opts.format {
        ConvertFormat::Mp3 => {
            args.extend([
                "-c:a".into(),
                "libmp3lame".into(),
                "-b:a".into(),
                opts.bitrate.ffmpeg_arg().into(),
                "-id3v2_version".into(),
                "3".into(),
            ]);
        }
        ConvertFormat::Wav => {
            args.extend(["-c:a".into(), "pcm_s16le".into()]);
        }
        ConvertFormat::Flac => {
            args.extend(["-c:a".into(), "flac".into(), "-compression_level".into(), "5".into()]);
        }
        ConvertFormat::Opus => {
            args.extend([
                "-c:a".into(),
                "libopus".into(),
                "-b:a".into(),
                opts.bitrate.ffmpeg_arg().into(),
            ]);
        }
        ConvertFormat::M4a => {
            args.extend([
                "-c:a".into(),
                "aac".into(),
                "-b:a".into(),
                opts.bitrate.ffmpeg_arg().into(),
                "-movflags".into(),
                "+faststart".into(),
            ]);
        }
        ConvertFormat::Ogg => {
            args.extend([
                "-c:a".into(),
                "libvorbis".into(),
                "-b:a".into(),
                opts.bitrate.ffmpeg_arg().into(),
            ]);
        }
        ConvertFormat::Aiff => {
            args.extend(["-c:a".into(), "pcm_s16be".into()]);
        }
        ConvertFormat::Mp4H264 => {
            args.extend([
                "-c:v".into(),
                "libx264".into(),
                "-preset".into(),
                "medium".into(),
                "-crf".into(),
                "20".into(),
                "-pix_fmt".into(),
                "yuv420p".into(),
                "-c:a".into(),
                "aac".into(),
                "-b:a".into(),
                opts.bitrate.ffmpeg_arg().into(),
                "-movflags".into(),
                "+faststart".into(),
            ]);
        }
        ConvertFormat::Mp4CopyVideo => {
            args.extend([
                "-c:v".into(),
                "copy".into(),
                "-c:a".into(),
                "aac".into(),
                "-b:a".into(),
                opts.bitrate.ffmpeg_arg().into(),
                "-movflags".into(),
                "+faststart".into(),
            ]);
        }
    }

    if let Some(sr) = opts.sample_rate.ffmpeg_arg() {
        args.extend(["-ar".into(), sr.into()]);
    }
    if let Some(ch) = opts.channels.ffmpeg_arg() {
        args.extend(["-ac".into(), ch.into()]);
    }
    if opts.loudnorm {
        args.extend(["-af".into(), "loudnorm=I=-14:TP=-1.5:LRA=11".into()]);
    }
    if opts.preserve_metadata {
        args.extend(["-map_metadata".into(), "0".into()]);
    } else {
        args.extend(["-map_metadata".into(), "-1".into()]);
    }

    args.push(output.to_string_lossy().to_string());
    args
}

/// Parses FFmpeg `-progress pipe:1` time markers (`out_time_us=...` or `out_time_ms=...`) into seconds.
pub fn parse_ffmpeg_out_time_secs(line: &str) -> Option<f64> {
    let trimmed = line.trim();
    if let Some(val) = trimmed.strip_prefix("out_time_us=") {
        let us: i64 = val.trim().parse().ok()?;
        return (us >= 0).then_some(us as f64 / 1_000_000.0);
    }
    if let Some(val) = trimmed.strip_prefix("out_time_ms=") {
        // FFmpeg quirk: `out_time_ms` is actually emitted in microseconds in modern builds
        let us: i64 = val.trim().parse().ok()?;
        return (us >= 0).then_some(us as f64 / 1_000_000.0);
    }
    None
}

fn probe_media_duration(path: &Path) -> f64 {
    let pr = tags::probe_file(path);
    if pr.duration_secs > 0.1 {
        return pr.duration_secs;
    }
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;

    let mut cmd = Command::new(crate::downloader::resolve_tool_bin("ffprobe", "ffprobe"));
    cmd.env("PATH", crate::downloader::path_env_with_bin_dir())
        .args([
        "-v",
        "error",
        "-show_entries",
        "format=duration",
        "-of",
        "default=noprint_wrappers=1:nokey=1",
    ])
    .arg(path)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    cmd.output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|&d| d.is_finite() && d > 0.0)
        .unwrap_or(0.0)
}

#[derive(Debug, Clone)]
pub struct ConvertUiSnapshot {
    pub active: bool,
    pub active_file: String,
    pub target_label: String,
    pub progress: f32,
    pub status_line: String,
    pub logs: Vec<String>,
    pub queued_count: usize,
    pub completed_gen: u64,
    pub last_completed_dir: Option<PathBuf>,
    pub last_completed_msg: Option<String>,
}

impl Default for ConvertUiSnapshot {
    fn default() -> Self {
        Self {
            active: false,
            active_file: String::new(),
            target_label: String::new(),
            progress: 0.0,
            status_line: String::new(),
            logs: Vec::new(),
            queued_count: 0,
            completed_gen: 0,
            last_completed_dir: None,
            last_completed_msg: None,
        }
    }
}

struct SharedConv {
    snap: Mutex<ConvertUiSnapshot>,
    queue: Mutex<Vec<ConvertJobRequest>>,
    cancel_flag: AtomicBool,
    active_child: Mutex<Option<Child>>,
    completed_gen: AtomicU64,
}

pub struct ConverterManager {
    shared: Arc<SharedConv>,
    ffmpeg_path: Arc<Mutex<String>>,
    worker_running: Arc<AtomicBool>,
}

impl ConverterManager {
    pub fn new(ffmpeg_path: String) -> Self {
        Self {
            shared: Arc::new(SharedConv {
                snap: Mutex::new(ConvertUiSnapshot::default()),
                queue: Mutex::new(Vec::new()),
                cancel_flag: AtomicBool::new(false),
                active_child: Mutex::new(None),
                completed_gen: AtomicU64::new(0),
            }),
            ffmpeg_path: Arc::new(Mutex::new(ffmpeg_path)),
            worker_running: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn update_ffmpeg_path(&self, path: String) {
        if let Ok(mut g) = self.ffmpeg_path.lock() {
            *g = path;
        }
    }

    pub fn enqueue(&self, jobs: Vec<ConvertJobRequest>, ctx: &eframe::egui::Context) {
        if jobs.is_empty() {
            return;
        }
        if let Ok(mut q) = self.shared.queue.lock() {
            q.extend(jobs);
            if let Ok(mut s) = self.shared.snap.lock() {
                s.queued_count = q.len();
            }
        }
        if self
            .worker_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            let shared = Arc::clone(&self.shared);
            let ff_arc = Arc::clone(&self.ffmpeg_path);
            let running = Arc::clone(&self.worker_running);
            let ctx = ctx.clone();
            thread::Builder::new()
                .name("opensound-converter".into())
                .spawn(move || {
                    run_convert_loop(shared, ff_arc, ctx);
                    running.store(false, Ordering::SeqCst);
                })
                .ok();
        }
    }

    pub fn cancel_current(&self) {
        self.shared.cancel_flag.store(true, Ordering::SeqCst);
        if let Ok(mut q) = self.shared.queue.lock() {
            q.clear();
        }
        if let Ok(mut ch) = self.shared.active_child.lock() {
            if let Some(ref mut c) = *ch {
                let _ = c.kill();
            }
        }
    }

    pub fn snapshot(&self) -> ConvertUiSnapshot {
        let mut s = self
            .shared
            .snap
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        s.completed_gen = self.shared.completed_gen.load(Ordering::Relaxed);
        s
    }
}

fn push_conv_log(shared: &SharedConv, line: String, progress: Option<f32>, ctx: &eframe::egui::Context) {
    if let Ok(mut s) = shared.snap.lock() {
        if !line.trim().is_empty() {
            s.status_line = line.clone();
            s.logs.push(line);
            if s.logs.len() > 200 {
                let excess = s.logs.len() - 200;
                s.logs.drain(..excess);
            }
        }
        if let Some(p) = progress {
            s.progress = p.clamp(0.0, 1.0);
        }
    }
    ctx.request_repaint();
}

fn run_convert_loop(
    shared: Arc<SharedConv>,
    ff_arc: Arc<Mutex<String>>,
    ctx: eframe::egui::Context,
) {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;

    loop {
        let next_job = {
            let Ok(mut q) = shared.queue.lock() else { break };
            if q.is_empty() {
                break;
            }
            let job = q.remove(0);
            if let Ok(mut s) = shared.snap.lock() {
                s.queued_count = q.len();
            }
            job
        };

        shared.cancel_flag.store(false, Ordering::SeqCst);
        let output_path = compute_output_path(&next_job.input_path, &next_job.options);
        if let Some(parent) = output_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let duration_secs = probe_media_duration(&next_job.input_path);
        let args = build_ffmpeg_args(&next_job.input_path, &output_path, &next_job.options);
        let ff_raw = ff_arc
            .lock()
            .ok()
            .map(|g| g.trim().to_string())
            .unwrap_or_default();
        let ff_bin = crate::downloader::resolve_tool_bin(&ff_raw, "ffmpeg");

        let in_name = next_job
            .input_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .to_string();
        let out_name = output_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("output")
            .to_string();

        if let Ok(mut s) = shared.snap.lock() {
            s.active = true;
            s.active_file = in_name.clone();
            s.target_label = next_job.options.format.label().to_string();
            s.progress = 0.02;
            s.status_line = format!("Converting {in_name} → {out_name}…");
            s.logs.push(format!("--- FFmpeg: {in_name} → {} ---", output_path.display()));
        }
        ctx.request_repaint();

        let mut cmd = Command::new(&ff_bin);
        cmd.env("PATH", crate::downloader::path_env_with_bin_dir())
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);

        match cmd.spawn() {
            Ok(mut child) => {
                let stdout = child.stdout.take();
                let stderr = child.stderr.take();
                if let Ok(mut g) = shared.active_child.lock() {
                    *g = Some(child);
                }

                let err_shared = Arc::clone(&shared);
                let err_ctx = ctx.clone();
                let err_handle = stderr.map(|se| {
                    thread::spawn(move || {
                        for line in BufReader::new(se).lines().map_while(Result::ok) {
                            if !line.trim().is_empty() {
                                push_conv_log(&err_shared, format!("[ffmpeg] {line}"), None, &err_ctx);
                            }
                        }
                    })
                });

                if let Some(so) = stdout {
                    for line in BufReader::new(so).lines().map_while(Result::ok) {
                        if let Some(cur_s) = parse_ffmpeg_out_time_secs(&line) {
                            let frac = if duration_secs > 0.1 {
                                (cur_s / duration_secs).clamp(0.02, 0.99) as f32
                            } else {
                                0.5
                            };
                            if let Ok(mut s) = shared.snap.lock() {
                                s.progress = frac;
                                s.status_line = format!(
                                    "Converting {in_name} → {out_name} ({:.0}%)",
                                    frac * 100.0
                                );
                            }
                            ctx.request_repaint();
                        } else if line.trim() == "progress=end" {
                            if let Ok(mut s) = shared.snap.lock() {
                                s.progress = 1.0;
                            }
                            ctx.request_repaint();
                        }
                    }
                }
                if let Some(h) = err_handle {
                    let _ = h.join();
                }

                let exit_ok = if let Ok(mut g) = shared.active_child.lock() {
                    if let Some(mut c) = g.take() {
                        c.wait().is_ok_and(|st| st.success())
                    } else {
                        false
                    }
                } else {
                    false
                };

                let cancelled = shared.cancel_flag.load(Ordering::SeqCst);
                if cancelled {
                    let _ = std::fs::remove_file(&output_path);
                    push_conv_log(&shared, "[FFmpeg] Conversion cancelled.".into(), Some(0.0), &ctx);
                } else if exit_ok {
                    if let Ok(mut s) = shared.snap.lock() {
                        s.last_completed_dir = output_path.parent().map(Path::to_path_buf);
                        s.last_completed_msg = Some(format!("Exported {out_name}"));
                    }
                    shared.completed_gen.fetch_add(1, Ordering::SeqCst);
                    push_conv_log(
                        &shared,
                        format!("[FFmpeg] Done → {}", output_path.display()),
                        Some(1.0),
                        &ctx,
                    );
                } else {
                    push_conv_log(
                        &shared,
                        format!("[FFmpeg] Failed converting {in_name} — check log."),
                        Some(0.0),
                        &ctx,
                    );
                }
            }
            Err(e) => {
                push_conv_log(
                    &shared,
                    format!("[FFmpeg] Could not launch '{ff_bin}': {e}"),
                    Some(0.0),
                    &ctx,
                );
            }
        }
    }

    if let Ok(mut s) = shared.snap.lock() {
        s.active = false;
        s.active_file.clear();
        s.queued_count = 0;
    }
    ctx.request_repaint();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_builder_converts_mp4_video_to_mp3_320k_with_vn() {
        let input = Path::new(r"C:\Videos\clip.mp4");
        let opts = ConvertOptions {
            format: ConvertFormat::Mp3,
            bitrate: AudioBitrate::K320,
            sample_rate: SampleRateOption::Hz44100,
            channels: ChannelsOption::Stereo,
            loudnorm: true,
            preserve_metadata: true,
            output_dir: None,
        };
        let output = compute_output_path(input, &opts);
        assert_eq!(output, PathBuf::from(r"C:\Videos\clip.mp3"));

        let args = build_ffmpeg_args(input, &output, &opts);
        assert!(args.contains(&"-vn".to_string()));
        assert!(args.contains(&"libmp3lame".to_string()));
        assert!(args.contains(&"320k".to_string()));
        assert!(args.contains(&"-progress".to_string()));
        assert!(args.contains(&"pipe:1".to_string()));
        assert!(args.iter().any(|a| a.starts_with("loudnorm=")));
        assert!(args.contains(&"44100".to_string()));
        assert!(args.contains(&"2".to_string()));
    }

    #[test]
    fn ffmpeg_builder_converts_wav_to_mp3_320k_and_avoids_same_path_overwrite() {
        let input = Path::new(r"C:\Beats\track.wav");
        let opts = ConvertOptions::default();
        let output = compute_output_path(input, &opts);
        assert_eq!(output, PathBuf::from(r"C:\Beats\track.mp3"));
        let args = build_ffmpeg_args(input, &output, &opts);
        assert!(args.contains(&"libmp3lame".to_string()));
        assert!(args.contains(&"320k".to_string()));

        // Same extension in same folder gets safe ` (converted)` suffix
        let same_in = Path::new(r"C:\Beats\song.mp3");
        let same_out = compute_output_path(same_in, &opts);
        assert_eq!(same_out, PathBuf::from(r"C:\Beats\song (converted).mp3"));
    }

    #[test]
    fn ffmpeg_progress_parser_reads_out_time_us() {
        assert!((parse_ffmpeg_out_time_secs("out_time_us=12500000").unwrap() - 12.5).abs() < 1e-6);
        assert!((parse_ffmpeg_out_time_secs("out_time_ms=3000000").unwrap() - 3.0).abs() < 1e-6);
        assert!(parse_ffmpeg_out_time_secs("bitrate=320kbits/s").is_none());
        assert!(ConvertUiSnapshot::default().status_line.is_empty());
    }
}
