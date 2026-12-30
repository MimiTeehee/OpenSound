//! Progressive dual-channel stereo waveform peak builder with LRU cache.
//! Decodes via pure-Rust `symphonia` (with `ffmpeg` fallback) into a compact 1800-bucket
//! `(l_min, l_max, r_min, r_max)` envelope (~28 KB per track) for crisp Resonic-style
//! dual stereo waveform visualization and zero-lag click/drag seeking.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use symphonia::core::audio::{AudioBufferRef, Signal};
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub const WAVEFORM_BUCKETS: usize = 1600;

#[derive(Debug, Clone, Copy, Default)]
pub struct StereoPeak {
    pub l_min: f32,
    pub l_max: f32,
    pub r_min: f32,
    pub r_max: f32,
}

#[derive(Debug, Clone)]
pub struct WaveformData {
    #[allow(dead_code)]
    pub path: PathBuf,
    pub peaks: Vec<StereoPeak>,
    pub filled_buckets: usize,
    pub complete: bool,
}

pub struct WaveformCache {
    current: Arc<Mutex<Option<WaveformData>>>,
    cache: Arc<Mutex<(HashMap<PathBuf, WaveformData>, VecDeque<PathBuf>)>>,
    job_gen: Arc<AtomicU64>,
}

impl WaveformCache {
    pub fn new() -> Self {
        Self {
            current: Arc::new(Mutex::new(None)),
            cache: Arc::new(Mutex::new((HashMap::new(), VecDeque::new()))),
            job_gen: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn request(&self, path: &Path, ctx: &eframe::egui::Context) {
        if let Ok(c) = self.cache.lock() {
            if let Some(hit) = c.0.get(path) {
                if let Ok(mut cur) = self.current.lock() {
                    *cur = Some(hit.clone());
                }
                return;
            }
        }
        let gen = self.job_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let p = path.to_path_buf();
        if let Ok(mut cur) = self.current.lock() {
            *cur = Some(WaveformData {
                path: p.clone(),
                peaks: vec![StereoPeak::default(); WAVEFORM_BUCKETS],
                filled_buckets: 0,
                complete: false,
            });
        }
        let cur_arc = Arc::clone(&self.current);
        let cache_arc = Arc::clone(&self.cache);
        let gen_arc = Arc::clone(&self.job_gen);
        let ctx = ctx.clone();

        thread::Builder::new()
            .name("opensound-waveform".into())
            .spawn(move || {
                if compute_waveform_symphonia(&p, gen, &gen_arc, &cur_arc, &ctx).is_err() {
                    let _ = compute_waveform_ffmpeg(&p, gen, &gen_arc, &cur_arc, &ctx);
                }
                if gen_arc.load(Ordering::Acquire) == gen {
                    if let Ok(mut cur) = cur_arc.lock() {
                        if let Some(ref mut wf) = *cur {
                            wf.complete = true;
                            if let Ok(mut c) = cache_arc.lock() {
                                if !c.0.contains_key(&p) {
                                    c.1.push_back(p.clone());
                                    if c.1.len() > 64 {
                                        if let Some(old) = c.1.pop_front() {
                                            c.0.remove(&old);
                                        }
                                    }
                                }
                                c.0.insert(p, wf.clone());
                            }
                        }
                    }
                    ctx.request_repaint();
                }
            })
            .ok();
    }

    pub fn current(&self) -> Option<WaveformData> {
        self.current.lock().ok().and_then(|g| g.clone())
    }
}

fn compute_waveform_symphonia(
    path: &Path,
    gen: u64,
    gen_arc: &AtomicU64,
    cur_arc: &Mutex<Option<WaveformData>>,
    ctx: &eframe::egui::Context,
) -> Result<(), String> {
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
        .ok_or("no track")?
        .clone();
    let track_id = track.id;
    let total_frames = track.codec_params.n_frames.unwrap_or(0);
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| e.to_string())?;

    let mut peaks = vec![StereoPeak::default(); WAVEFORM_BUCKETS];
    let mut frame_cursor = 0u64;
    let mut last_bucket_pub = 0usize;

    // If total_frames is unknown (rare VBR/stream), accumulate dynamic blocks and resample at end
    let mut dyn_blocks: Vec<StereoPeak> = Vec::new();
    let mut dyn_acc = StereoPeak::default();
    let mut dyn_cnt = 0usize;
    const DYN_STRIDE: usize = 512;

    loop {
        if gen_arc.load(Ordering::Acquire) != gen {
            return Ok(());
        }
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
        let n = decoded.frames();
        if n == 0 {
            continue;
        }
        let chs = decoded.spec().channels.count();
        let mut update_sample = |l: f32, r: f32| {
            if total_frames > 0 {
                let b = ((frame_cursor as u128 * WAVEFORM_BUCKETS as u128)
                    / total_frames.max(1) as u128)
                    .min((WAVEFORM_BUCKETS - 1) as u128) as usize;
                let pk = &mut peaks[b];
                if l < pk.l_min { pk.l_min = l; }
                if l > pk.l_max { pk.l_max = l; }
                if r < pk.r_min { pk.r_min = r; }
                if r > pk.r_max { pk.r_max = r; }
            } else {
                if l < dyn_acc.l_min { dyn_acc.l_min = l; }
                if l > dyn_acc.l_max { dyn_acc.l_max = l; }
                if r < dyn_acc.r_min { dyn_acc.r_min = r; }
                if r > dyn_acc.r_max { dyn_acc.r_max = r; }
                dyn_cnt += 1;
                if dyn_cnt >= DYN_STRIDE {
                    dyn_blocks.push(dyn_acc);
                    dyn_acc = StereoPeak::default();
                    dyn_cnt = 0;
                }
            }
            frame_cursor += 1;
        };

        macro_rules! scan {
            ($b:expr, $scale:expr) => {{
                let l = $b.chan(0);
                let r = if chs >= 2 { $b.chan(1) } else { l };
                for i in 0..n {
                    update_sample(l[i] as f32 * $scale, r[i] as f32 * $scale);
                }
            }};
        }
        match &decoded {
            AudioBufferRef::F32(b) => scan!(b, 1.0f32),
            AudioBufferRef::F64(b) => scan!(b, 1.0f32),
            AudioBufferRef::S32(b) => scan!(b, 1.0 / 2147483648.0f32),
            AudioBufferRef::S24(b) => {
                let l = b.chan(0);
                let r = if chs >= 2 { b.chan(1) } else { l };
                for i in 0..n {
                    update_sample(l[i].inner() as f32 / 8388608.0, r[i].inner() as f32 / 8388608.0);
                }
            }
            AudioBufferRef::S16(b) => scan!(b, 1.0 / 32768.0f32),
            AudioBufferRef::S8(b) => scan!(b, 1.0 / 128.0f32),
            AudioBufferRef::U8(b) => {
                let l = b.chan(0);
                let r = if chs >= 2 { b.chan(1) } else { l };
                for i in 0..n {
                    update_sample((l[i] as f32 - 128.0) / 128.0, (r[i] as f32 - 128.0) / 128.0);
                }
            }
            AudioBufferRef::U16(b) => {
                let l = b.chan(0);
                let r = if chs >= 2 { b.chan(1) } else { l };
                for i in 0..n {
                    update_sample((l[i] as f32 - 32768.0) / 32768.0, (r[i] as f32 - 32768.0) / 32768.0);
                }
            }
            AudioBufferRef::U24(b) => {
                let l = b.chan(0);
                let r = if chs >= 2 { b.chan(1) } else { l };
                for i in 0..n {
                    update_sample((l[i].inner() as f32 - 8388608.0) / 8388608.0, (r[i].inner() as f32 - 8388608.0) / 8388608.0);
                }
            }
            AudioBufferRef::U32(b) => {
                let l = b.chan(0);
                let r = if chs >= 2 { b.chan(1) } else { l };
                for i in 0..n {
                    update_sample((l[i] as f32 - 2147483648.0) / 2147483648.0, (r[i] as f32 - 2147483648.0) / 2147483648.0);
                }
            }
        }

        if total_frames > 0 {
            let cur_b = ((frame_cursor as u128 * WAVEFORM_BUCKETS as u128)
                / total_frames.max(1) as u128) as usize;
            if cur_b >= last_bucket_pub + 48 {
                last_bucket_pub = cur_b;
                if let Ok(mut guard) = cur_arc.lock() {
                    if let Some(ref mut wf) = *guard {
                        wf.peaks.copy_from_slice(&peaks);
                        wf.filled_buckets = cur_b.min(WAVEFORM_BUCKETS);
                    }
                }
                ctx.request_repaint();
            }
        }
    }

    if total_frames == 0 {
        if dyn_cnt > 0 {
            dyn_blocks.push(dyn_acc);
        }
        resample_blocks_into(&dyn_blocks, &mut peaks);
    } else if frame_cursor > 0 && frame_cursor < total_frames {
        // MP3/VBR headers with large ID3 tags can overestimate `n_frames`.
        // Rescale filled buckets to span 0..100% so playhead position matches waveform peaks exactly.
        let used = ((frame_cursor as u128 * WAVEFORM_BUCKETS as u128) / total_frames as u128)
            .clamp(1, WAVEFORM_BUCKETS as u128) as usize;
        if used < WAVEFORM_BUCKETS - 8 {
            let filled = peaks[..used].to_vec();
            resample_blocks_into(&filled, &mut peaks);
        }
    }

    if gen_arc.load(Ordering::Acquire) == gen {
        if let Ok(mut guard) = cur_arc.lock() {
            if let Some(ref mut wf) = *guard {
                wf.peaks = peaks;
                wf.filled_buckets = WAVEFORM_BUCKETS;
            }
        }
    }
    Ok(())
}

fn compute_waveform_ffmpeg(
    path: &Path,
    gen: u64,
    gen_arc: &AtomicU64,
    cur_arc: &Mutex<Option<WaveformData>>,
    ctx: &eframe::egui::Context,
) -> Result<(), String> {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-i"])
        .arg(path)
        .args(["-f", "s16le", "-ac", "2", "-ar", "16000", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let mut buf = vec![0u8; 16_384];
    let mut blocks: Vec<StereoPeak> = Vec::new();
    let mut acc = StereoPeak::default();
    let mut cnt = 0usize;
    const STRIDE: usize = 256;

    loop {
        if gen_arc.load(Ordering::Acquire) != gen {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(());
        }
        let n = stdout.read(&mut buf).unwrap_or(0);
        if n == 0 {
            break;
        }
        for fr in buf[..(n - n % 4)].chunks_exact(4) {
            let l = i16::from_le_bytes([fr[0], fr[1]]) as f32 / 32768.0;
            let r = i16::from_le_bytes([fr[2], fr[3]]) as f32 / 32768.0;
            if l < acc.l_min { acc.l_min = l; }
            if l > acc.l_max { acc.l_max = l; }
            if r < acc.r_min { acc.r_min = r; }
            if r > acc.r_max { acc.r_max = r; }
            cnt += 1;
            if cnt >= STRIDE {
                blocks.push(acc);
                acc = StereoPeak::default();
                cnt = 0;
            }
        }
    }
    let _ = child.wait();
    if cnt > 0 {
        blocks.push(acc);
    }
    let mut peaks = vec![StereoPeak::default(); WAVEFORM_BUCKETS];
    resample_blocks_into(&blocks, &mut peaks);
    if gen_arc.load(Ordering::Acquire) == gen {
        if let Ok(mut guard) = cur_arc.lock() {
            if let Some(ref mut wf) = *guard {
                wf.peaks = peaks;
                wf.filled_buckets = WAVEFORM_BUCKETS;
            }
        }
        ctx.request_repaint();
    }
    Ok(())
}

fn resample_blocks_into(blocks: &[StereoPeak], dst: &mut [StereoPeak]) {
    if blocks.is_empty() || dst.is_empty() {
        return;
    }
    let n = dst.len();
    for (i, out) in dst.iter_mut().enumerate() {
        let start = (i * blocks.len()) / n;
        let end = (((i + 1) * blocks.len()) / n).max(start + 1).min(blocks.len());
        let mut pk = StereoPeak::default();
        for b in &blocks[start..end] {
            if b.l_min < pk.l_min { pk.l_min = b.l_min; }
            if b.l_max > pk.l_max { pk.l_max = b.l_max; }
            if b.r_min < pk.r_min { pk.r_min = b.r_min; }
            if b.r_max > pk.r_max { pk.r_max = b.r_max; }
        }
        *out = pk;
    }
}
