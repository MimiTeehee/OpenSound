//! Core `OpenSoundApp` UI & controller:
//! Resonic-inspired native music player styled 1:1 with OpenExplorer's `STYLE.md`
//! (macOS 26 Tahoe + WWDC25 Liquid Glass floating sidebar & footer pills, top seamless
//! breadcrumb address bar, Music | Convert first-class sidebar tabs, real-time studio
//! real-time audio visualizers & metering strip, Top/Bottom/Compact Playbar modes,
//! OpenExplorer 1:1 multi-cursor inline batch rename & rubber-band marquee selection,
//! native Win32 System Tray + Windows SMTC media controls, instant 0ms Preferences with
//! built-in FFmpeg/yt-dlp/spotDL installer & per-user Default Audio Player registration).

use crate::analyzer;
use crate::audio::{AudioEngine, PlaybackSnapshot};
use crate::config::{AppConfig, VisualizerPosition, VisualizerPreset};
use crate::converter::{
    AudioBitrate, ConvertFormat, ConvertJobRequest, ConvertOptions, ConverterManager,
};
use crate::discord_rpc::{DiscordRpcController, RpcConfig, RpcTrackState};
use crate::dnd;
use crate::downloader::{self, DownloadManager, ToolInstaller, ToolStatus};
use crate::glass::{self, DecodedWallpaper, DragHitZones};
use crate::inline_rename::{self, InlineEditField, InlineRenameOutcome, InlineRenameState};
use crate::liquid_glass_gl::{self, GlassDrawParams};
use crate::modals::{
    self, ActiveModal, BulkRenameModalState, MediaStudioState, ModalAction, SettingsModalState,
    SettingsTab, StudioPaneAction, StudioTab, TagEditorState,
};
use crate::rename::{self, BulkRenameSpec};
use crate::sf_svg::SfSymbol;
use crate::smtc::{SmtcCommand, SmtcController};
use crate::tags::{self, TagPatch, TrackTags};
use crate::theme::{self, TahoeTheme};
use crate::tray::{self, TrayAction, TrayController};
use crate::visualizers::{self, VisualizerState};
use crate::waveform::WaveformCache;
use chrono::{DateTime, Local};
use egui::{
    self, Align, Align2, Color32, CornerRadius, Event, FontId, Id, Key, LayerId, Layout, Margin,
    Order, PointerButton, Pos2, Rect, RichText, Stroke, StrokeKind, TextureHandle, TextureOptions,
    Ui, Vec2, ViewportCommand,
};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

#[derive(Debug, Clone)]
pub struct TrackEntry {
    pub path: PathBuf,
    pub file_name: String,
    pub size_bytes: u64,
    pub size_str: String,
    pub modified: Option<SystemTime>,
    pub modified_str: String,
    pub duration_secs: f64,
    pub dur_str: String,
    pub bpm_key_str: String,
    pub tags: TrackTags,
    pub probed: bool,
}

impl TrackEntry {
    #[inline]
    fn refresh_dur_str(&mut self) {
        self.dur_str = if self.duration_secs > 0.0 {
            format_duration_tenths(self.duration_secs)
        } else {
            "—".into()
        };
    }

    #[inline]
    fn refresh_bpm_key_str(&mut self) {
        self.bpm_key_str = format_bpm_key(&self.tags.bpm, &self.tags.key);
    }
}

#[derive(Debug, Clone)]
struct SubDirEntry {
    path: PathBuf,
    name: String,
    modified_str: String,
}

#[derive(Debug, Clone)]
enum ListRow {
    ParentDir(PathBuf),
    SubDir(usize), // index into self.subdirs
    Track(usize),  // index into self.tracks
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MainTab {
    Music,
    Convert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusRegion {
    Explorer,
    Playbar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilterFocusReq {
    None,
    SelectAll,
    CursorEnd,
}

/// Extracts printable non-space text typed without Ctrl/Alt modifiers for instant
/// OpenExplorer-style type-to-filter search (keeping `Space` free for Play/Pause and `/`
/// free to focus the filter box cleanly).
fn extract_type_to_filter_text(events: &[Event], mods: egui::Modifiers) -> String {
    if mods.command || mods.alt {
        return String::new();
    }
    let mut out = String::new();
    for ev in events {
        if let Event::Text(s) = ev {
            for ch in s.chars() {
                if !ch.is_control() && ch != '/' && !ch.is_whitespace() {
                    out.push(ch);
                }
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortCol {
    FileName,
    Size,
    Duration,
    Title,
    Artist,
    Album,
    Bpm,
    Modified,
}

struct Toast {
    msg: String,
    is_err: bool,
    until: Instant,
}

struct BgAnalyzeMsg {
    path: PathBuf,
    bpm: Option<u32>,
    key: Option<String>,
}

struct PendingDrag {
    origin: Pos2,
    paths: Vec<PathBuf>,
    label: String,
    started_at: Instant,
    dragging_internal: bool,
    threshold_px: f32,
}

/// Formats right-click / batch action labels cleanly: NEVER shows `(1)` for a single item!
/// Examples: `("Copy", 1) -> "Copy"`, `("Copy", 3) -> "Copy (3)"`.
pub fn format_count_label(base: &str, count: usize) -> String {
    if count > 1 {
        format!("{base} ({count})")
    } else {
        base.to_string()
    }
}

/// Safe toast width calculation (never panics even on ultra-narrow windows).
#[inline]
pub fn safe_toast_width(msg_len: usize, screen_width: f32) -> f32 {
    let max_w = (screen_width - 40.0).max(120.0);
    (msg_len as f32 * 7.0 + 32.0).clamp(120.0, max_w)
}

/// Safe effective sidebar width capped to 40% of window width (minimum 165px).
#[inline]
pub fn safe_sidebar_width(desired_w: f32, screen_width: f32) -> f32 {
    let max_allowed = (screen_width * 0.40).max(165.0);
    desired_w.clamp(165.0, 380.0).min(max_allowed)
}

/// Locates OpenExplorer executable in priority order.
pub fn find_open_explorer_exe(custom_exe: &str) -> Option<PathBuf> {
    let trimmed = custom_exe.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if p.is_file() {
            return Some(p);
        }
    }
    let fixed_candidates = [
        PathBuf::from(r"Z:\Projects\RustPilot\OpenExplorer.exe"),
        PathBuf::from(
            r"C:\Users\Mari\.gemini\antigravity\scratch\rustpilot\target\release\OpenExplorer.exe",
        ),
    ];
    for c in fixed_candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    if let Some(local) = dirs::data_local_dir() {
        let p = local.join("OpenExplorer").join("OpenExplorer.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let p = dir.join("OpenExplorer.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Reveals a file or opens a directory in OpenExplorer by default (falls back to `explorer.exe`).
pub fn reveal_in_open_explorer(path: &Path, custom_exe: &str) {
    if let Some(exe) = find_open_explorer_exe(custom_exe) {
        let mut cmd = std::process::Command::new(exe);
        if path.is_dir() {
            cmd.arg(path);
        } else {
            cmd.arg("--select").arg(path);
        }
        if cmd.spawn().is_ok() {
            return;
        }
    }
    let mut cmd = std::process::Command::new("explorer.exe");
    if path.is_dir() {
        cmd.arg(path);
    } else {
        cmd.arg(format!("/select,{}", path.display()));
    }
    let _ = cmd.spawn();
}

pub struct OpenSoundApp {
    cfg: AppConfig,
    cfg_dirty_at: Option<Instant>,
    theme: TahoeTheme,
    hwnd_raw: isize,
    window_revealed: bool,
    allow_close_now: bool,
    wallpaper_sig: Option<(String, u64)>,
    wallpaper_avg_srgb: Option<[f32; 3]>,
    last_wp_poll: Instant,
    wp_load_rx: Option<std::sync::mpsc::Receiver<Option<DecodedWallpaper>>>,
    wp_loading_sig: Option<(String, u64)>,

    // Core audio, visualizer, studio, tray & SMTC engines
    audio: Arc<AudioEngine>,
    waveform: WaveformCache,
    waveform_needs_reload: bool,
    vis: VisualizerState,
    downloader: DownloadManager,
    converter: ConverterManager,
    tool_status: Arc<Mutex<ToolStatus>>,
    tool_probing: Arc<AtomicBool>,
    tools_probed: bool,
    tool_installer: ToolInstaller,
    last_install_gen: u64,
    detected_open_explorer: Option<PathBuf>,
    last_dl_gen: u64,
    last_conv_gen: u64,
    last_synced_path: Option<PathBuf>,
    last_audio_err: Option<String>,
    last_frame_at: Instant,
    hidden_trimmed: bool,

    // Tray, Windows SMTC, Discord RPC & cached active track cover art
    tray: TrayController,
    tray_handler_installed: bool,
    smtc: SmtcController,
    discord_rpc: DiscordRpcController,
    active_rpc_tags_cache: Option<(PathBuf, TrackTags)>,
    cached_active_track_idx: Option<usize>,
    cached_tooltip_state: Option<(Option<PathBuf>, bool)>,
    cached_tray_tooltip: String,
    active_cover_path: Option<PathBuf>,
    active_cover_bytes: Option<Vec<u8>>,
    active_cover_tex: Option<TextureHandle>,

    // First-class sidebar tabs (`Music` | `Convert`) + focus region (`Explorer` | `Playbar`)
    active_tab: MainTab,
    focus_region: FocusRegion,
    effective_vis_pos: VisualizerPosition,
    auto_compact_active: bool,
    has_active_track: bool,
    studio_state: MediaStudioState,

    // Native Win32 OLE drag, internal drop targets, & OpenExplorer rubber-band marquee
    pending_drag: Option<PendingDrag>,
    drop_targets: Vec<(Rect, PathBuf, String)>,
    last_waveform_rect: Rect,
    main_pane_rect: Rect,
    list_viewport_rect: Rect,
    footer_pill_rects: Vec<Rect>,
    marquee_origin: Option<Pos2>,
    marquee_base_tracks: HashSet<usize>,
    marquee_base_folders: HashSet<PathBuf>,

    // Library / folder browser state
    cur_dir: PathBuf,
    dir_history: Vec<PathBuf>,
    dir_forward_history: Vec<PathBuf>,
    subdirs: Vec<SubDirEntry>,
    drives: Vec<PathBuf>,
    tracks: Vec<TrackEntry>,
    selected: HashSet<usize>,
    selected_folders: HashSet<PathBuf>,
    anchor_row: Option<usize>,
    focused_list_row: Option<usize>,
    sort_col: SortCol,
    sort_asc: bool,
    filter_text: String,
    last_playlist_filter: String,
    focus_filter_req: FilterFocusReq,
    cached_filtered_tracks: Vec<usize>,
    cached_filtered_subdirs: Vec<usize>,
    cached_visible_rows: Vec<ListRow>,
    cached_track_start_offset: usize,
    rows_cache_dirty: bool,

    // Breadcrumb / editable address bar
    address_editing: bool,
    address_edit_text: String,
    address_focus_req: bool,

    // Background metadata prober & BPM/Key batch analyzer
    probe_gen: Arc<AtomicU64>,
    probe_results: Arc<Mutex<Vec<(PathBuf, tags::ProbeResult)>>>,
    bg_analyze_results: Arc<Mutex<Vec<BgAnalyzeMsg>>>,
    bg_analyze_pending: Arc<AtomicU64>,

    // True multi-cursor inline F2 rename, modals, toasts, responsive sidebar
    inline_rename: Option<InlineRenameState>,
    last_visible_edit_fields: Vec<InlineEditField>,
    modal: ActiveModal,
    sf_fonts: crate::sf_fonts::SfFontInstaller,
    toast: Option<Toast>,
    resizing_sidebar: bool,
    bookmark_drag: Option<(usize, Pos2, bool)>,
    sidebar_narrow_override: bool,
    sidebar_drew_tl: bool,
}

impl OpenSoundApp {
    pub fn new(egui_ctx: &egui::Context, initial_arg: Option<PathBuf>) -> Self {
        let mut cfg = AppConfig::load();
        let theme = TahoeTheme::for_mode(cfg.theme_mode);
        theme::install_tahoe_fonts(egui_ctx, &cfg.ui_font);
        theme.apply_to_egui(egui_ctx);
        egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        egui_ctx.set_zoom_factor(cfg.ui_scale);

        let audio = Arc::new(AudioEngine::new());
        audio.set_volume(cfg.volume);
        audio.set_muted(cfg.muted);
        audio.set_mono(cfg.mono);
        audio.set_loop_track(cfg.loop_track);
        audio.set_auto_advance(cfg.auto_advance);
        audio.set_shuffle(cfg.shuffle);

        let (start_dir, auto_play_file) = match initial_arg {
            Some(p) if p.is_file() && tags::is_media_file(&p) => {
                let d = p
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| PathBuf::from("."));
                (d, Some(p))
            }
            Some(p) if p.is_dir() => (p, None),
            _ => {
                let d = cfg
                    .last_dir
                    .clone()
                    .filter(|p| p.is_dir())
                    .or_else(dirs::audio_dir)
                    .or_else(dirs::home_dir)
                    .unwrap_or_else(|| PathBuf::from(r"C:\"));
                (d, None)
            }
        };
        cfg.last_dir = Some(start_dir.clone());

        let downloader = DownloadManager::new(cfg.downloader.clone());
        let converter = ConverterManager::new(cfg.downloader.ffmpeg_path.clone());
        let studio_state = MediaStudioState::new(&cfg, &start_dir);
        let detected_oe = find_open_explorer_exe(&cfg.open_explorer_path);
        let discord_rpc = DiscordRpcController::new(RpcConfig {
            enabled: cfg.discord_rpc_enabled,
            client_id: cfg.discord_client_id.clone(),
            show_when_paused: cfg.discord_show_when_paused,
            fetch_cover_art: cfg.discord_fetch_cover_art,
            only_tagged_tracks: cfg.discord_only_tagged_tracks,
            genius_api_token: cfg.genius_api_token.clone(),
        });

        let initial_vis_pos = cfg.visualizer_position;
        let show_onboarding = false;
        let mut app = Self {
            cfg,
            cfg_dirty_at: None,
            theme,
            hwnd_raw: 0,
            window_revealed: false,
            allow_close_now: false,
            wallpaper_sig: None,
            wallpaper_avg_srgb: None,
            last_wp_poll: Instant::now() - Duration::from_secs(10),
            wp_load_rx: None,
            wp_loading_sig: None,
            audio,
            waveform: WaveformCache::new(),
            waveform_needs_reload: false,
            vis: VisualizerState::new(),
            downloader,
            converter,
            tool_status: Arc::new(Mutex::new(ToolStatus::default())),
            tool_probing: Arc::new(AtomicBool::new(false)),
            tools_probed: false,
            tool_installer: ToolInstaller::new(),
            last_install_gen: 0,
            detected_open_explorer: detected_oe,
            last_dl_gen: 0,
            last_conv_gen: 0,
            last_synced_path: None,
            last_audio_err: None,
            last_frame_at: Instant::now(),
            hidden_trimmed: false,
            tray: TrayController::new(),
            tray_handler_installed: false,
            smtc: SmtcController::new(),
            discord_rpc,
            active_rpc_tags_cache: None,
            cached_active_track_idx: None,
            cached_tooltip_state: None,
            cached_tray_tooltip: String::new(),
            active_cover_path: None,
            active_cover_bytes: None,
            active_cover_tex: None,
            active_tab: MainTab::Music,
            focus_region: FocusRegion::Explorer,
            effective_vis_pos: initial_vis_pos,
            auto_compact_active: false,
            has_active_track: false,
            studio_state,
            pending_drag: None,
            drop_targets: Vec::new(),
            last_waveform_rect: Rect::NOTHING,
            main_pane_rect: Rect::NOTHING,
            list_viewport_rect: Rect::NOTHING,
            footer_pill_rects: Vec::new(),
            marquee_origin: None,
            marquee_base_tracks: HashSet::new(),
            marquee_base_folders: HashSet::new(),
            cur_dir: start_dir.clone(),
            dir_history: Vec::new(),
            dir_forward_history: Vec::new(),
            subdirs: Vec::new(),
            drives: enumerate_drives(),
            tracks: Vec::new(),
            selected: HashSet::new(),
            selected_folders: HashSet::new(),
            anchor_row: None,
            focused_list_row: None,
            sort_col: SortCol::FileName,
            sort_asc: true,
            filter_text: String::new(),
            last_playlist_filter: String::new(),
            focus_filter_req: FilterFocusReq::None,
            cached_filtered_tracks: Vec::new(),
            cached_filtered_subdirs: Vec::new(),
            cached_visible_rows: Vec::new(),
            cached_track_start_offset: 0,
            rows_cache_dirty: true,
            address_editing: false,
            address_edit_text: String::new(),
            address_focus_req: false,
            probe_gen: Arc::new(AtomicU64::new(0)),
            probe_results: Arc::new(Mutex::new(Vec::new())),
            bg_analyze_results: Arc::new(Mutex::new(Vec::new())),
            bg_analyze_pending: Arc::new(AtomicU64::new(0)),
            inline_rename: None,
            last_visible_edit_fields: InlineEditField::ALL.to_vec(),
            modal: if show_onboarding {
                ActiveModal::Onboarding
            } else {
                ActiveModal::None
            },
            sf_fonts: crate::sf_fonts::SfFontInstaller::default(),
            toast: None,
            resizing_sidebar: false,
            bookmark_drag: None,
            sidebar_narrow_override: false,
            sidebar_drew_tl: false,
        };

        // Tool probing (`spotdl --version`, etc.) is deferred until user opens Convert or Preferences -> Convert.

        app.load_directory(start_dir, false, egui_ctx);
        if let Some(file) = auto_play_file {
            app.play_path(&file, egui_ctx);
        }
        app
    }

    fn ensure_tools_probed(&mut self, ctx: &egui::Context) {
        if !self.tools_probed {
            self.tools_probed = true;
            self.spawn_async_tool_probe(ctx);
        }
    }

    fn spawn_async_tool_probe(&self, ctx: &egui::Context) {
        if self
            .tool_probing
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let cfg = self.cfg.downloader.clone();
        let status_arc = Arc::clone(&self.tool_status);
        let probing_arc = Arc::clone(&self.tool_probing);
        let ctx = ctx.clone();
        thread::Builder::new()
            .name("opensound-tool-probe".into())
            .spawn(move || {
                let st = downloader::probe_tools(&cfg);
                if let Ok(mut g) = status_arc.lock() {
                    *g = st;
                }
                probing_arc.store(false, Ordering::SeqCst);
                ctx.request_repaint();
            })
            .ok();
    }

    fn current_tool_status(&self) -> ToolStatus {
        self.tool_status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    fn mark_cfg_dirty(&mut self) {
        self.cfg_dirty_at = Some(Instant::now());
    }

    fn flush_cfg_if_dirty(&mut self, force: bool) {
        if let Some(since) = self.cfg_dirty_at {
            if force || since.elapsed() >= Duration::from_millis(300) {
                self.cfg_dirty_at = None;
                self.cfg.save();
            }
        }
    }

    fn notify(&mut self, msg: impl Into<String>, is_err: bool) {
        self.toast = Some(Toast {
            msg: msg.into(),
            is_err,
            until: Instant::now() + Duration::from_secs(if is_err { 5 } else { 2 }),
        });
    }

    fn trim_memory_on_hide_to_tray(&mut self) {
        self.active_cover_tex = None;
        self.active_cover_bytes = None;
        self.active_cover_path = None;
        self.waveform.shrink();
        self.waveform_needs_reload = true;
        liquid_glass_gl::release_transient_gpu_memory();
        glass::trim_process_working_set();
    }

    fn request_close_or_tray(&mut self, ctx: &egui::Context) {
        if self.cfg.close_to_tray && self.hwnd_raw != 0 {
            self.tray.ensure_installed(self.hwnd_raw);
            tray::hide_window_to_tray(self.hwnd_raw);
            self.hidden_trimmed = true;
            self.trim_memory_on_hide_to_tray();
        } else {
            self.force_quit(ctx);
        }
    }

    fn force_quit(&mut self, ctx: &egui::Context) {
        self.allow_close_now = true;
        self.flush_cfg_if_dirty(true);
        self.discord_rpc.shutdown();
        self.tray.remove();
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    fn refresh_wallpaper_if_needed(&mut self, ctx: &egui::Context) {
        if !self.cfg.liquid_glass {
            return;
        }
        // Drain completed background wallpaper decode first.
        if let Some(rx) = self.wp_load_rx.take() {
            match rx.try_recv() {
                Ok(Some(wp)) => {
                    let wp: Arc<DecodedWallpaper> = Arc::new(wp);
                    self.wallpaper_sig = Some(wp.signature.clone());
                    self.wallpaper_avg_srgb = Some(wp.avg_srgb);
                    self.wp_loading_sig = None;
                    liquid_glass_gl::set_wallpaper(wp);
                }
                Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.wp_loading_sig = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.wp_load_rx = Some(rx);
                }
            }
        }
        let dirty = glass::take_wallpaper_dirty();
        if !dirty
            && self.last_wp_poll.elapsed() < Duration::from_secs(2)
            && self.wallpaper_sig.is_some()
        {
            return;
        }
        self.last_wp_poll = Instant::now();
        let Some(sig) = glass::current_wallpaper_signature() else {
            return;
        };
        if self.wallpaper_sig.as_ref() == Some(&sig)
            || self.wp_loading_sig.as_ref() == Some(&sig)
        {
            return;
        }
        self.wp_loading_sig = Some(sig.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        self.wp_load_rx = Some(rx);
        let ctx = ctx.clone();
        thread::Builder::new()
            .name("opensound-wallpaper-load".into())
            .spawn(move || {
                let res = glass::load_wallpaper_rgba(sig);
                let _ = tx.send(res);
                ctx.request_repaint();
            })
            .ok();
    }

    fn refresh_active_track_idx(&mut self, path: Option<&Path>) {
        self.cached_active_track_idx = path.and_then(|p| {
            let p_str = p.to_string_lossy();
            self.tracks
                .iter()
                .position(|tr| tr.path.to_string_lossy().eq_ignore_ascii_case(&p_str))
        });
    }

    fn update_tray_tooltip_cached(&mut self, path: Option<&Path>, playing: bool) {
        let state_matches = match self.cached_tooltip_state.as_ref() {
            Some((cp, cp_playing)) => {
                *cp_playing == playing
                    && match (cp.as_deref(), path) {
                        (Some(a), Some(b)) => a == b,
                        (None, None) => true,
                        _ => false,
                    }
            }
            None => false,
        };
        if !state_matches {
            self.cached_tray_tooltip = tray::format_tray_tooltip(path, playing);
            self.cached_tooltip_state = Some((path.map(Path::to_path_buf), playing));
            self.tray.update_tooltip(&self.cached_tray_tooltip);
        }
    }

    fn active_track_tags(&mut self, path: &Path) -> TrackTags {
        if let Some(idx) = self.cached_active_track_idx {
            if let Some(tr) = self.tracks.get(idx) {
                if tr.probed
                    && tr
                        .path
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&path.to_string_lossy())
                {
                    return tr.tags.clone();
                }
            }
        }
        if let Some(idx) = self.tracks.iter().position(|tr| {
            tr.probed
                && tr
                    .path
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&path.to_string_lossy())
        }) {
            self.cached_active_track_idx = Some(idx);
            return self.tracks[idx].tags.clone();
        }
        let cache_hit = self.active_rpc_tags_cache.as_ref().is_some_and(|(cp, _)| {
            cp.to_string_lossy()
                .eq_ignore_ascii_case(&path.to_string_lossy())
        });
        if !cache_hit {
            let probed = tags::probe_file(path).tags;
            self.active_rpc_tags_cache = Some((path.to_path_buf(), probed));
        }
        self.active_rpc_tags_cache
            .as_ref()
            .map(|(_, tg)| tg.clone())
            .unwrap_or_default()
    }

    fn refresh_active_cover(
        &mut self,
        path: Option<&Path>,
        ctx: &egui::Context,
        want_tex: bool,
    ) {
        let same = match (self.active_cover_path.as_deref(), path) {
            (Some(a), Some(b)) => a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()),
            (None, None) => true,
            _ => false,
        };
        if same {
            if !want_tex {
                self.active_cover_tex = None;
                return;
            }
            if self.active_cover_tex.is_some() || path.is_none() {
                return;
            }
            // Switched into Showcase/Hidden (or restored from tray) -> decode cover texture lazily.
            if let Some(bytes) = path.and_then(tags::read_cover_art) {
                self.active_cover_tex = decode_cover_texture(&bytes, ctx);
            }
            return;
        }
        self.active_cover_path = path.map(Path::to_path_buf);
        self.active_cover_bytes = path.and_then(tags::read_cover_art);
        self.active_cover_tex = if want_tex {
            self.active_cover_bytes
                .as_deref()
                .and_then(|bytes| decode_cover_texture(bytes, ctx))
        } else {
            None
        };
    }

    #[inline]
    fn invalidate_rows_cache(&mut self) {
        self.rows_cache_dirty = true;
    }

    fn ensure_rows_cache(&mut self) {
        if !self.rows_cache_dirty {
            return;
        }
        let q = self.filter_text.trim().to_ascii_lowercase();
        self.cached_filtered_tracks.clear();
        self.cached_filtered_subdirs.clear();
        if q.is_empty() {
            self.cached_filtered_tracks.extend(0..self.tracks.len());
            self.cached_filtered_subdirs.extend(0..self.subdirs.len());
        } else {
            for (i, t) in self.tracks.iter().enumerate() {
                if t.file_name.to_ascii_lowercase().contains(&q)
                    || t.tags.title.to_ascii_lowercase().contains(&q)
                    || t.tags.artist.to_ascii_lowercase().contains(&q)
                    || t.tags.album.to_ascii_lowercase().contains(&q)
                    || t.tags.bpm.to_ascii_lowercase().contains(&q)
                    || t.tags.key.to_ascii_lowercase().contains(&q)
                {
                    self.cached_filtered_tracks.push(i);
                }
            }
            for (i, d) in self.subdirs.iter().enumerate() {
                if d.name.to_ascii_lowercase().contains(&q) {
                    self.cached_filtered_subdirs.push(i);
                }
            }
        }
        self.cached_visible_rows.clear();
        self.cached_visible_rows.reserve(
            1 + self.cached_filtered_subdirs.len() + self.cached_filtered_tracks.len(),
        );
        if q.is_empty() {
            if let Some(par) = self.cur_dir.parent() {
                self.cached_visible_rows
                    .push(ListRow::ParentDir(par.to_path_buf()));
            }
        }
        for &s_idx in &self.cached_filtered_subdirs {
            self.cached_visible_rows.push(ListRow::SubDir(s_idx));
        }
        self.cached_track_start_offset = self.cached_visible_rows.len();
        for &t_idx in &self.cached_filtered_tracks {
            self.cached_visible_rows.push(ListRow::Track(t_idx));
        }
        self.rows_cache_dirty = false;
    }

    fn sync_audio_playlist(&mut self) {
        self.ensure_rows_cache();
        let list: Vec<PathBuf> = self
            .cached_filtered_tracks
            .iter()
            .filter_map(|&i| self.tracks.get(i))
            .map(|t| t.path.clone())
            .collect();
        let cur = self.audio.snapshot().path;
        self.audio.set_playlist(list, cur.as_deref());
    }

    fn load_directory(&mut self, dir: PathBuf, push_hist: bool, ctx: &egui::Context) {
        if !dir.is_dir() {
            return;
        }
        if push_hist && !downloader::same_dir_ci(&dir, &self.cur_dir) {
            self.dir_history.push(self.cur_dir.clone());
            if self.dir_history.len() > 64 {
                self.dir_history.remove(0);
            }
            self.dir_forward_history.clear();
        }
        self.cur_dir = dir.clone();
        self.cfg.last_dir = Some(dir.clone());
        self.mark_cfg_dirty();
        self.selected.clear();
        self.selected_folders.clear();
        self.anchor_row = None;
        self.focused_list_row = None;
        self.inline_rename = None;
        self.address_editing = false;
        self.pending_drag = None;
        self.marquee_origin = None;

        let hide_video = self.cfg.hide_video_files;
        let mut subdirs = Vec::new();
        let mut tracks = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for entry in rd.flatten() {
                let path = entry.path();
                let Ok(meta) = entry.metadata() else { continue };
                if meta.is_dir() {
                    let name = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Folder")
                        .to_string();
                    let modified_str = meta.modified().ok().map(format_system_time).unwrap_or_default();
                    subdirs.push(SubDirEntry {
                        path,
                        name,
                        modified_str,
                    });
                } else if meta.is_file() && tags::is_playable_in_list(&path, hide_video) {
                    let file_name = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_string();
                    let modified = meta.modified().ok();
                    let modified_str = modified.map(format_system_time).unwrap_or_default();
                    let size_bytes = meta.len();
                    tracks.push(TrackEntry {
                        path,
                        file_name,
                        size_bytes,
                        size_str: format_size(size_bytes),
                        modified,
                        modified_str,
                        duration_secs: 0.0,
                        dur_str: "—".into(),
                        bpm_key_str: "—".into(),
                        tags: TrackTags::default(),
                        probed: false,
                    });
                }
            }
        }
        subdirs.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        self.subdirs = subdirs;
        self.tracks = tracks;
        self.cached_active_track_idx = None;
        self.sort_tracks();
        self.invalidate_rows_cache();
        self.sync_audio_playlist();

        let gen = self.probe_gen.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut buf) = self.probe_results.lock() {
            buf.clear();
        }
        let paths: Vec<PathBuf> = self.tracks.iter().map(|t| t.path.clone()).collect();
        let gen_arc = Arc::clone(&self.probe_gen);
        let res_arc = Arc::clone(&self.probe_results);
        let ctx_clone = ctx.clone();
        thread::Builder::new()
            .name("opensound-probe".into())
            .spawn(move || {
                let mut batch = Vec::with_capacity(16);
                for p in paths {
                    if gen_arc.load(Ordering::Acquire) != gen {
                        return;
                    }
                    let pr = tags::probe_file(&p);
                    batch.push((p, pr));
                    if batch.len() >= 12 {
                        if let Ok(mut g) = res_arc.lock() {
                            g.append(&mut batch);
                        }
                        ctx_clone.request_repaint();
                    }
                }
                if !batch.is_empty() && gen_arc.load(Ordering::Acquire) == gen {
                    if let Ok(mut g) = res_arc.lock() {
                        g.append(&mut batch);
                    }
                    ctx_clone.request_repaint();
                }
            })
            .ok();

        self.sync_audio_playlist();
    }

    fn navigate_back(&mut self, ctx: &egui::Context) {
        if let Some(prev) = self.dir_history.pop() {
            self.dir_forward_history.push(self.cur_dir.clone());
            if self.dir_forward_history.len() > 64 {
                self.dir_forward_history.remove(0);
            }
            self.load_directory(prev, false, ctx);
        }
    }

    fn navigate_forward(&mut self, ctx: &egui::Context) {
        if let Some(next) = self.dir_forward_history.pop() {
            self.dir_history.push(self.cur_dir.clone());
            self.load_directory(next, false, ctx);
        }
    }

    fn drain_probe_results(&mut self) {
        let mut drained = Vec::new();
        if let Ok(mut g) = self.probe_results.lock() {
            if g.is_empty() {
                return;
            }
            std::mem::swap(&mut *g, &mut drained);
        }
        let filtering = !self.filter_text.trim().is_empty();
        for (path, pr) in drained {
            if let Some(tr) = self.tracks.iter_mut().find(|t| t.path == path) {
                tr.duration_secs = pr.duration_secs;
                tr.tags = pr.tags;
                tr.probed = true;
                tr.refresh_dur_str();
                tr.refresh_bpm_key_str();
            }
        }
        if filtering {
            self.invalidate_rows_cache();
        }
    }

    fn drain_bg_analyze_results(&mut self) {
        let mut drained = Vec::new();
        if let Ok(mut g) = self.bg_analyze_results.lock() {
            if g.is_empty() {
                return;
            }
            std::mem::swap(&mut *g, &mut drained);
        }
        let mut written = 0usize;
        let mut last_summary = String::new();
        for msg in drained {
            let mut patch = TagPatch::default();
            if let Some(b) = msg.bpm {
                patch.bpm = Some(b.to_string());
            }
            if let Some(ref k) = msg.key {
                patch.key = Some(k.clone());
            }
            if patch.bpm.is_none() && patch.key.is_none() {
                continue;
            }
            let targets = vec![msg.path.clone()];
            let suspended = self.audio.suspend_for_file_edit(&targets);
            let res = tags::write_tag_patch(&msg.path, &patch);
            if let Some((p, pos, wp)) = suspended {
                self.audio.resume_after_file_edit(p, pos, wp);
            }
            if res.is_ok() {
                written += 1;
                let pr = tags::probe_file(&msg.path);
                if let Some(tr) = self.tracks.iter_mut().find(|t| t.path == msg.path) {
                    tr.tags = pr.tags;
                    tr.probed = true;
                    tr.refresh_bpm_key_str();
                }
                if !self.filter_text.trim().is_empty() {
                    self.invalidate_rows_cache();
                }
                let mut parts = Vec::new();
                if let Some(b) = msg.bpm {
                    parts.push(format!("{b} BPM"));
                }
                if let Some(k) = msg.key {
                    parts.push(k);
                }
                last_summary = parts.join(" · ");
            }
        }
        if written == 1 && !last_summary.is_empty() {
            self.notify(format!("Detected & saved: {last_summary}"), false);
        } else if written > 1 {
            self.notify(format!("Detected & saved BPM/Key for {written} tracks."), false);
        }
    }

    fn spawn_bg_analyze(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        if paths.is_empty() {
            return;
        }
        let count = paths.len();
        self.bg_analyze_pending
            .fetch_add(count as u64, Ordering::SeqCst);
        self.notify(
            if count == 1 {
                "Analyzing BPM & Key…".to_string()
            } else {
                format!("Analyzing BPM & Key for {count} tracks…")
            },
            false,
        );
        let results_arc = Arc::clone(&self.bg_analyze_results);
        let pending_arc = Arc::clone(&self.bg_analyze_pending);
        let ctx = ctx.clone();
        thread::Builder::new()
            .name("opensound-batch-analyze".into())
            .spawn(move || {
                for p in paths {
                    if let Ok(ar) = analyzer::analyze_file(&p) {
                        if let Ok(mut g) = results_arc.lock() {
                            g.push(BgAnalyzeMsg {
                                path: p,
                                bpm: ar.bpm,
                                key: ar.key,
                            });
                        }
                    }
                    pending_arc.fetch_sub(1, Ordering::SeqCst);
                    ctx.request_repaint();
                }
            })
            .ok();
    }

    fn sort_tracks(&mut self) {
        let col = self.sort_col;
        let asc = self.sort_asc;
        self.tracks.sort_by(|a, b| {
            let ord = match col {
                SortCol::FileName => a
                    .file_name
                    .to_ascii_lowercase()
                    .cmp(&b.file_name.to_ascii_lowercase()),
                SortCol::Size => a.size_bytes.cmp(&b.size_bytes),
                SortCol::Duration => a
                    .duration_secs
                    .partial_cmp(&b.duration_secs)
                    .unwrap_or(std::cmp::Ordering::Equal),
                SortCol::Title => a
                    .tags
                    .title
                    .to_ascii_lowercase()
                    .cmp(&b.tags.title.to_ascii_lowercase()),
                SortCol::Artist => a
                    .tags
                    .artist
                    .to_ascii_lowercase()
                    .cmp(&b.tags.artist.to_ascii_lowercase()),
                SortCol::Album => a
                    .tags
                    .album
                    .to_ascii_lowercase()
                    .cmp(&b.tags.album.to_ascii_lowercase()),
                SortCol::Bpm => a
                    .tags
                    .bpm
                    .parse::<f32>()
                    .unwrap_or(0.0)
                    .partial_cmp(&b.tags.bpm.parse::<f32>().unwrap_or(0.0))
                    .unwrap_or(std::cmp::Ordering::Equal),
                SortCol::Modified => a.modified.cmp(&b.modified),
            };
            if asc { ord } else { ord.reverse() }
        });
        self.invalidate_rows_cache();
        let cur = self.last_synced_path.clone();
        self.refresh_active_track_idx(cur.as_deref());
    }

    fn play_path(&mut self, path: &Path, ctx: &egui::Context) {
        self.last_synced_path = Some(path.to_path_buf());
        self.refresh_active_track_idx(Some(path));
        self.audio.load_and_play(path.to_path_buf());
        self.waveform.request(path, ctx);
        self.sync_audio_playlist();
    }

    fn play_relative(&mut self, delta: isize, ctx: &egui::Context) {
        self.ensure_rows_cache();
        if self.cached_filtered_tracks.is_empty() {
            return;
        }
        self.sync_audio_playlist();
        self.audio.advance_relative(delta);
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    fn selected_items_or_playing(&self) -> Vec<(PathBuf, TrackTags)> {
        let mut indices: Vec<usize> = self.selected.iter().copied().collect();
        indices.sort_unstable();
        if !indices.is_empty() {
            return indices
                .into_iter()
                .filter_map(|i| self.tracks.get(i))
                .map(|t| (t.path.clone(), t.tags.clone()))
                .collect();
        }
        if let Some(p) = self.audio.snapshot().path {
            if let Some(t) = self.tracks.iter().find(|x| x.path == p) {
                return vec![(t.path.clone(), t.tags.clone())];
            }
            let pr = tags::probe_file(&p);
            return vec![(p, pr.tags)];
        }
        Vec::new()
    }

    fn selected_paths_sorted(&self) -> Vec<PathBuf> {
        let mut indices: Vec<usize> = self.selected.iter().copied().collect();
        indices.sort_unstable();
        indices
            .into_iter()
            .filter_map(|i| self.tracks.get(i))
            .map(|t| t.path.clone())
            .collect()
    }

    fn selected_action_paths(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        for sd in &self.subdirs {
            if self.selected_folders.contains(&sd.path) && sd.path.exists() {
                paths.push(sd.path.clone());
            }
        }
        paths.extend(self.selected_paths_sorted());
        paths
    }

    fn total_selected_count(&self) -> usize {
        self.selected.len() + self.selected_folders.len()
    }

    fn adjust_content_zoom(&mut self, next_zoom: f32) {
        let snapped = ((next_zoom.clamp(0.75, 1.60) / 0.05).round() * 0.05).clamp(0.75, 1.60);
        if (snapped - self.cfg.content_zoom).abs() > 0.001 {
            self.cfg.content_zoom = snapped;
            self.mark_cfg_dirty();
        }
        self.notify(format!("Zoom: {:.0}%", self.cfg.content_zoom * 100.0), false);
    }

    fn adjust_ui_scale(&mut self, next_scale: f32, ctx: &egui::Context) {
        let snapped = ((next_scale.clamp(0.75, 1.50) / 0.05).round() * 0.05).clamp(0.75, 1.50);
        if (snapped - self.cfg.ui_scale).abs() > 0.001 {
            self.cfg.ui_scale = snapped;
            ctx.set_zoom_factor(snapped);
            self.mark_cfg_dirty();
        }
        self.notify(format!("UI Scale: {:.0}%", self.cfg.ui_scale * 100.0), false);
    }

    fn copy_selected_files_to_clipboard(&mut self, is_cut: bool) {
        let paths = self.selected_action_paths();
        if paths.is_empty() {
            return;
        }
        let n = paths.len();
        if dnd::set_clipboard_files(&paths, is_cut) {
            let verb = if is_cut { "Cut" } else { "Copied" };
            let noun = if n == 1 { "item" } else { "items" };
            self.notify(format!("{verb} {n} {noun} to clipboard"), false);
        } else {
            self.notify("Clipboard busy — try again.", true);
        }
    }

    fn copy_selected_paths_text(&mut self, ctx: &egui::Context) {
        let mut paths = self.selected_action_paths();
        if paths.is_empty() {
            if let Some(p) = self.audio.snapshot().path {
                paths.push(p);
            } else {
                paths.push(self.cur_dir.clone());
            }
        }
        let joined = paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join("\r\n");
        if !dnd::set_clipboard_text(&joined) {
            ctx.copy_text(joined);
        }
        if paths.len() == 1 {
            self.notify("Copied path", false);
        } else {
            self.notify(format!("Copied {} paths", paths.len()), false);
        }
    }

    fn begin_pending_drag(&mut self, origin: Pos2, paths: Vec<PathBuf>, threshold_px: f32) {
        if paths.is_empty() {
            return;
        }
        let label = if paths.len() == 1 {
            paths[0]
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("File")
                .to_string()
        } else {
            format!("{} items", paths.len())
        };
        self.pending_drag = Some(PendingDrag {
            origin,
            paths,
            label,
            started_at: Instant::now(),
            dragging_internal: false,
            threshold_px,
        });
    }

    fn transfer_files_to_dir(
        &mut self,
        src_paths: &[PathBuf],
        dest_dir: &Path,
        is_copy: bool,
        ctx: &egui::Context,
    ) {
        if !dest_dir.is_dir() || src_paths.is_empty() {
            return;
        }
        let suspended = if !is_copy {
            self.audio.suspend_for_file_edit(src_paths)
        } else {
            None
        };

        let mut moved_map: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut ok_cnt = 0usize;
        let mut last_err: Option<String> = None;

        for src in src_paths {
            if !src.exists() {
                continue;
            }
            if !is_copy && !dnd::is_valid_internal_drop_dir(dest_dir, std::slice::from_ref(src)) {
                continue;
            }
            let dst = unique_dest_path(dest_dir, src);
            let res = if is_copy {
                copy_path_recursive(src, &dst)
            } else {
                match std::fs::rename(src, &dst) {
                    Ok(()) => Ok(()),
                    Err(_) => copy_path_recursive(src, &dst).and_then(|()| {
                        if src.is_dir() {
                            std::fs::remove_dir_all(src)
                        } else {
                            std::fs::remove_file(src)
                        }
                    }),
                }
            };
            match res {
                Ok(()) => {
                    ok_cnt += 1;
                    if !is_copy {
                        moved_map.push((src.clone(), dst));
                    }
                }
                Err(e) => last_err = Some(e.to_string()),
            }
        }

        if let Some((old_p, pos, was_playing)) = suspended {
            let resume_p = moved_map
                .iter()
                .find(|(o, _)| {
                    o.to_string_lossy()
                        .eq_ignore_ascii_case(&old_p.to_string_lossy())
                })
                .map(|(_, n)| n.clone())
                .unwrap_or(old_p);
            self.last_synced_path = Some(resume_p.clone());
            self.audio
                .resume_after_file_edit(resume_p.clone(), pos, was_playing);
            self.waveform.request(&resume_p, ctx);
        }

        if ok_cnt > 0 {
            if !is_copy || downloader::same_dir_ci(dest_dir, &self.cur_dir) {
                let d = self.cur_dir.clone();
                self.load_directory(d, false, ctx);
            }
            let dest_name = dest_dir
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| dest_dir.to_str().unwrap_or("folder"));
            let verb = if is_copy { "Copied" } else { "Moved" };
            let noun = if ok_cnt == 1 { "item" } else { "items" };
            self.notify(format!("{verb} {ok_cnt} {noun} → {dest_name}"), false);
        } else if let Some(e) = last_err {
            self.notify(format!("Transfer failed: {e}"), true);
        }
    }

    fn finish_and_render_drag_state(
        &mut self,
        ctx: &egui::Context,
        t: &TahoeTheme,
        snap: &PlaybackSnapshot,
    ) {
        if self.pending_drag.is_none() {
            return;
        }
        ctx.request_repaint();

        let (primary_down, ptr_pos, mods) = ctx.input(|i| {
            (
                i.pointer.primary_down(),
                i.pointer.latest_pos(),
                i.modifiers,
            )
        });

        if primary_down {
            if let Some(ref mut drag) = self.pending_drag {
                if !drag.dragging_internal {
                    let dist = ptr_pos
                        .map(|p| p.distance(drag.origin))
                        .unwrap_or(0.0);
                    if dist >= drag.threshold_px {
                        drag.dragging_internal = true;
                    }
                }
            }

            let is_dragging = self
                .pending_drag
                .as_ref()
                .is_some_and(|d| d.dragging_internal);
            if !is_dragging {
                return;
            }

            let drag_paths = self
                .pending_drag
                .as_ref()
                .map(|d| d.paths.clone())
                .unwrap_or_default();

            let hovered_target = ptr_pos.and_then(|pos| {
                self.drop_targets
                    .iter()
                    .find(|(rect, dir, _)| {
                        rect.contains(pos) && dnd::is_valid_internal_drop_dir(dir, &drag_paths)
                    })
                    .cloned()
            });

            let near_edge = dnd::is_cursor_near_or_outside_window(self.hwnd_raw)
                || ptr_pos
                    .map(|p| !ctx.screen_rect().shrink(10.0).contains(p))
                    .unwrap_or(true);

            // Launch native Win32 OLE drag as soon as cursor leaves window edge.
            // CRITICAL: Clear `self.pending_drag = None` BOTH before AND after `DoDragDrop`
            // because OLE swallows `WM_LBUTTONUP`!
            if near_edge && hovered_target.is_none() {
                let drag = self.pending_drag.take();
                self.pending_drag = None;
                if let Some(drag) = drag {
                    let count = drag.paths.len();
                    let outcome = dnd::start_external_file_drag(&drag.paths);
                    self.pending_drag = None;
                    if outcome.moved {
                        if let Some(ref playing) = snap.path {
                            if !playing.exists() {
                                self.audio.unload();
                            }
                        }
                        let dir = self.cur_dir.clone();
                        self.load_directory(dir, false, ctx);
                        self.notify(
                            format!(
                                "Moved {} {}",
                                count,
                                if count == 1 { "item" } else { "items" }
                            ),
                            false,
                        );
                    }
                }
                return;
            }

            if let Some((target_r, _, _)) = &hovered_target {
                let p = ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("os_drop_hi")));
                theme::paint_squircle_filled(&p, *target_r, 7.0, t.accent.gamma_multiply(0.18));
                theme::paint_squircle_stroke(&p, *target_r, 7.0, Stroke::new(1.5, t.accent));
            }

            if let (Some(pos), Some(drag)) = (ptr_pos, self.pending_drag.as_ref()) {
                let alpha = (drag.started_at.elapsed().as_secs_f32() * 10.0).clamp(0.45, 1.0);
                let is_copy = mods.command;
                let (verb, text) = if let Some((_, _, ref dest_name)) = hovered_target {
                    (
                        if is_copy { "Copy" } else { "Move" },
                        format!("{} → {}", drag.label, dest_name),
                    )
                } else {
                    ("Drag", format!("Dragging {}", drag.label))
                };

                egui::Area::new(Id::new("os_drag_badge"))
                    .order(Order::Tooltip)
                    .interactable(false)
                    .fixed_pos(pos + Vec2::new(14.0, 14.0))
                    .show(ctx, |ui| {
                        let font = FontId::proportional(12.0);
                        let g = ui
                            .painter()
                            .layout_no_wrap(text.clone(), font.clone(), t.text);
                        let badge_w = (g.size().x + 62.0).clamp(110.0, 320.0);
                        let (br, _) = ui.allocate_exact_size(
                            Vec2::new(badge_w, 28.0),
                            egui::Sense::hover(),
                        );
                        theme::paint_liquid_glass_panel(
                            ui.painter(),
                            br,
                            GlassDrawParams::pill(14.0, t.dark, 0.88 * alpha, t.surface),
                            t.accent.gamma_multiply(0.75 * alpha),
                            self.cfg.liquid_glass,
                        );
                        let pill_r = Rect::from_min_size(
                            Pos2::new(br.left() + 5.0, br.center().y - 9.0),
                            Vec2::new(38.0, 18.0),
                        );
                        theme::paint_squircle_filled(
                            ui.painter(),
                            pill_r,
                            9.0,
                            t.accent.gamma_multiply(alpha),
                        );
                        ui.painter().text(
                            pill_r.center(),
                            Align2::CENTER_CENTER,
                            verb,
                            FontId::proportional(10.5),
                            Color32::WHITE,
                        );
                        let txt_r = Rect::from_min_max(
                            Pos2::new(pill_r.right() + 7.0, br.top()),
                            Pos2::new(br.right() - 8.0, br.bottom()),
                        );
                        paint_clipped_text(
                            ui.painter(),
                            txt_r,
                            &text,
                            font,
                            t.text.gamma_multiply(alpha),
                            Align::Min,
                        );
                    });
            }
        } else if let Some(drag) = self.pending_drag.take() {
            if drag.dragging_internal {
                if let Some(pos) = ptr_pos {
                    let target = self
                        .drop_targets
                        .iter()
                        .find(|(rect, dir, _)| {
                            rect.contains(pos) && dnd::is_valid_internal_drop_dir(dir, &drag.paths)
                        })
                        .cloned();
                    if let Some((_, dest_dir, _)) = target {
                        self.transfer_files_to_dir(&drag.paths, &dest_dir, mods.command, ctx);
                    }
                }
            }
        }
    }

    fn open_tag_editor(&mut self, ctx: &egui::Context) {
        let items = self.selected_items_or_playing();
        if items.is_empty() {
            self.notify("Select one or more tracks to edit tags.", false);
            return;
        }
        self.modal = ActiveModal::TagEditor(TagEditorState::open(
            &items,
            &self.cfg.genius_api_token,
            ctx,
        ));
    }

    fn open_bulk_rename(&mut self) {
        let items = self.selected_items_or_playing();
        if items.is_empty() {
            self.notify("Select one or more tracks to pattern rename.", false);
            return;
        }
        self.modal = ActiveModal::BulkRename(BulkRenameModalState {
            items,
            spec: BulkRenameSpec::default(),
            error: None,
        });
    }

    fn switch_to_convert_tab(&mut self, tab: StudioTab, preload_convert: Vec<PathBuf>) {
        self.active_tab = MainTab::Convert;
        self.studio_state.tab = tab;
        if self.studio_state.output_dir.as_os_str().is_empty()
            || !self.studio_state.output_dir.is_dir()
        {
            self.studio_state.output_dir = self.cur_dir.clone();
        }
        for p in preload_convert {
            if !self.studio_state.conv_files.contains(&p) {
                self.studio_state.conv_files.push(p);
            }
        }
    }

    /// Instant 0ms Preferences open — uses cached async `tool_status` (NEVER blocks UI thread!).
    fn open_settings(&mut self, tab: SettingsTab) {
        self.modal = ActiveModal::Settings(SettingsModalState {
            tab,
            detected_open_explorer: self.detected_open_explorer.clone(),
            default_app_status: None,
        });
    }

    fn quick_export_paths(&mut self, paths: Vec<PathBuf>, fmt: ConvertFormat, ctx: &egui::Context) {
        if paths.is_empty() {
            return;
        }
        let opts = ConvertOptions {
            format: fmt,
            bitrate: AudioBitrate::K320,
            preserve_metadata: true,
            output_dir: None,
            ..Default::default()
        };
        let jobs: Vec<ConvertJobRequest> = paths
            .into_iter()
            .map(|input_path| ConvertJobRequest {
                input_path,
                options: opts.clone(),
            })
            .collect();
        let n = jobs.len();
        self.converter
            .update_ffmpeg_path(self.cfg.downloader.ffmpeg_path.clone());
        self.converter.enqueue(jobs, ctx);
        self.notify(
            format!("Exporting {n} file(s) as {}…", fmt.label()),
            false,
        );
    }

    /// Starts OpenExplorer-style multi-cursor inline rename & Tab multi-field tagging
    /// across ALL selected tracks & folders!
    fn start_inline_rename(&mut self) {
        let mut entries: Vec<(PathBuf, bool, TrackTags)> = Vec::new();
        for sd in &self.subdirs {
            if self.selected_folders.contains(&sd.path) {
                entries.push((sd.path.clone(), true, TrackTags::default()));
            }
        }
        let mut indices: Vec<usize> = self.selected.iter().copied().collect();
        indices.sort_unstable();
        for i in indices {
            if let Some(tr) = self.tracks.get(i) {
                entries.push((tr.path.clone(), false, tr.tags.clone()));
            }
        }
        if entries.is_empty() {
            return;
        }
        self.inline_rename = InlineRenameState::new_with_tags(entries);
    }

    fn commit_inline_rename(&mut self, ctx: &egui::Context) {
        let Some(state) = self.inline_rename.take() else {
            return;
        };
        let tag_commits = state.build_tag_commits();
        let preview = state.build_commit_preview();
        let has_renames = preview.iter().any(|p| p.changed);

        if tag_commits.is_empty() && !has_renames {
            return;
        }

        // Collect every affected path so the active audio handle is suspended/resumed safely ONCE
        let mut all_affected: Vec<PathBuf> = Vec::new();
        let mut push_unique = |p: &PathBuf| {
            if !all_affected.iter().any(|x| {
                x.to_string_lossy()
                    .eq_ignore_ascii_case(&p.to_string_lossy())
            }) {
                all_affected.push(p.clone());
            }
        };
        for (p, _) in &tag_commits {
            push_unique(p);
        }
        for item in preview.iter().filter(|p| p.changed) {
            push_unique(&item.old_path);
        }

        let suspended = self.audio.suspend_for_file_edit(&all_affected);

        // 1. Apply staged inline tag edits first (while files are still at original paths)
        let mut tags_ok = 0usize;
        let mut last_tag_err: Option<String> = None;
        for (p, patch) in &tag_commits {
            match tags::write_tag_patch(p, patch) {
                Ok(()) => {
                    tags_ok += 1;
                    self.active_rpc_tags_cache = None;
                }
                Err(e) => last_tag_err = Some(e),
            }
        }

        // 2. Apply staged filename renames atomically
        let mut renamed_ok = 0usize;
        let mut mapped: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut rename_err: Option<String> = None;
        if has_renames {
            match rename::execute_batch_rename(&preview) {
                Ok(m) => {
                    renamed_ok = m.len();
                    mapped = m;
                }
                Err(e) => rename_err = Some(e),
            }
        }

        // 3. Resume active audio cleanly on its final (possibly renamed) path
        if let Some((old_p, pos, was_playing)) = suspended {
            let new_p = mapped
                .iter()
                .find(|(o, _)| {
                    o.to_string_lossy()
                        .eq_ignore_ascii_case(&old_p.to_string_lossy())
                })
                .map(|(_, n)| n.clone())
                .unwrap_or(old_p);
            self.last_synced_path = Some(new_p.clone());
            self.audio
                .resume_after_file_edit(new_p.clone(), pos, was_playing);
            if renamed_ok > 0 {
                self.waveform.request(&new_p, ctx);
            }
        }

        if tags_ok > 0 {
            self.active_cover_path = None;
        }

        // 4. Refresh directory & re-select edited/renamed items cleanly
        let final_selection: Vec<PathBuf> = all_affected
            .iter()
            .map(|p| {
                mapped
                    .iter()
                    .find(|(o, _)| {
                        o.to_string_lossy()
                            .eq_ignore_ascii_case(&p.to_string_lossy())
                    })
                    .map(|(_, n)| n.clone())
                    .unwrap_or_else(|| p.clone())
            })
            .collect();

        if tags_ok > 0 || renamed_ok > 0 {
            let dir = self.cur_dir.clone();
            self.load_directory(dir, false, ctx);
            for np in &final_selection {
                if np.is_dir() {
                    self.selected_folders.insert(np.clone());
                } else if let Some(idx) = self.tracks.iter().position(|t| {
                    t.path
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&np.to_string_lossy())
                }) {
                    self.selected.insert(idx);
                }
            }
        }

        // 5. Crisp toast summary
        if let Some(err) = rename_err.or(last_tag_err) {
            self.notify(err, true);
        } else if tags_ok > 0 && renamed_ok > 0 {
            let msg = if tags_ok == renamed_ok {
                format!(
                    "Updated tags & renamed {} {}",
                    renamed_ok,
                    if renamed_ok == 1 { "track" } else { "tracks" }
                )
            } else {
                format!(
                    "Updated tags ({tags_ok}) & renamed {renamed_ok} {}",
                    if renamed_ok == 1 { "item" } else { "items" }
                )
            };
            self.notify(msg, false);
        } else if tags_ok > 0 {
            self.notify(
                format!(
                    "Saved tags to {} {}",
                    tags_ok,
                    if tags_ok == 1 { "track" } else { "tracks" }
                ),
                false,
            );
        } else if renamed_ok > 0 {
            self.notify(
                format!(
                    "Renamed {} {}",
                    renamed_ok,
                    if renamed_ok == 1 { "item" } else { "items" }
                ),
                false,
            );
        }
    }

    fn apply_rename_preview(&mut self, preview: &[rename::RenamePreviewItem], ctx: &egui::Context) {
        let affected: Vec<PathBuf> = preview
            .iter()
            .filter(|p| p.changed)
            .map(|p| p.old_path.clone())
            .collect();
        if affected.is_empty() {
            return;
        }
        let suspended = self.audio.suspend_for_file_edit(&affected);
        match rename::execute_batch_rename(preview) {
            Ok(mapped) => {
                let count = mapped.len();
                let new_paths: Vec<PathBuf> = mapped.iter().map(|(_, dst)| dst.clone()).collect();
                if let Some((old_p, pos, was_playing)) = suspended {
                    let new_p = mapped
                        .iter()
                        .find(|(o, _)| {
                            o.to_string_lossy()
                                .eq_ignore_ascii_case(&old_p.to_string_lossy())
                        })
                        .map(|(_, n)| n.clone())
                        .unwrap_or(old_p);
                    self.last_synced_path = Some(new_p.clone());
                    self.audio
                        .resume_after_file_edit(new_p.clone(), pos, was_playing);
                    self.waveform.request(&new_p, ctx);
                }
                let dir = self.cur_dir.clone();
                self.load_directory(dir, false, ctx);
                // Re-select newly renamed items cleanly!
                for np in &new_paths {
                    if np.is_dir() {
                        self.selected_folders.insert(np.clone());
                    } else if let Some(idx) = self.tracks.iter().position(|t| {
                        t.path
                            .to_string_lossy()
                            .eq_ignore_ascii_case(&np.to_string_lossy())
                    }) {
                        self.selected.insert(idx);
                    }
                }
                self.notify(
                    format!(
                        "Renamed {count} {}.",
                        if count == 1 { "item" } else { "items" }
                    ),
                    false,
                );
            }
            Err(e) => {
                if let Some((old_p, pos, was_playing)) = suspended {
                    self.audio.resume_after_file_edit(old_p, pos, was_playing);
                }
                self.notify(e, true);
            }
        }
    }

    fn apply_tag_patch(
        &mut self,
        paths: &[PathBuf],
        patch: &tags::TagPatch,
        cover_url: Option<&str>,
    ) {
        let suspended = self.audio.suspend_for_file_edit(paths);
        let mut ok_count = 0usize;
        let mut last_err = None;
        let mut saved_artist = String::new();
        let mut saved_title = String::new();
        for p in paths {
            match tags::write_tag_patch(p, patch) {
                Ok(()) => {
                    ok_count += 1;
                    self.active_rpc_tags_cache = None;
                    let pr = tags::probe_file(p);
                    if saved_title.is_empty() && !pr.tags.title.is_empty() {
                        saved_title = pr.tags.title.clone();
                    }
                    if saved_artist.is_empty() && !pr.tags.artist.is_empty() {
                        saved_artist = pr.tags.artist.clone();
                    }
                    if let Some(tr) = self.tracks.iter_mut().find(|t| &t.path == p) {
                        tr.tags = pr.tags;
                        tr.probed = true;
                        tr.refresh_bpm_key_str();
                    }
                    if !self.filter_text.trim().is_empty() {
                        self.invalidate_rows_cache();
                    }
                }
                Err(e) => last_err = Some(e),
            }
        }
        if ok_count > 0 {
            self.discord_rpc.remember_cover_url(
                paths,
                &saved_artist,
                &saved_title,
                cover_url,
                patch.cover_art.is_some(),
            );
        }
        if let Some((p, pos, was_playing)) = suspended {
            self.audio.resume_after_file_edit(p, pos, was_playing);
        }
        // Invalidate cover cache so SMTC & Compact Playbar refresh immediately
        self.active_cover_path = None;
        match last_err {
            Some(e) => self.notify(
                format!("Tagged {ok_count}/{}; error: {e}", paths.len()),
                true,
            ),
            None => self.notify(format!("Saved tags to {ok_count} track(s)."), false),
        }
    }

    fn has_text_input_focused(&self, ctx: &egui::Context) -> bool {
        if self.address_editing || self.inline_rename.is_some() {
            return true;
        }
        ctx.memory(|m| {
            m.has_focus(Id::new("os_filter_edit"))
                || m.has_focus(Id::new("os_addr_edit"))
                || m.has_focus(Id::new("studio_urls_input"))
                || m.has_focus(Id::new("studio_dl_dir"))
                || m.has_focus(Id::new("studio_conv_dir"))
        }) || (self.active_tab == MainTab::Convert && ctx.wants_keyboard_input())
    }
}

impl crate::d3d11_backend::D3d11App for OpenSoundApp {
    fn on_exit(&mut self) {
        self.flush_cfg_if_dirty(true);
        self.discord_rpc.shutdown();
        self.tray.remove();
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut crate::d3d11_backend::D3d11Frame<'_>) {
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_frame_at)
            .as_secs_f64()
            .clamp(0.0, 0.25);
        self.last_frame_at = now;

        // 0. STUCK-DRAG IMMUNITY GUARD: if primary mouse button is not down at top of frame,
        // unconditionally clear stale pending_drag & finalize marquee!
        if !ctx.input(|i| i.pointer.primary_down()) {
            if let Some(drag) = self.pending_drag.take() {
                if drag.dragging_internal {
                    if let Some(pos) = ctx.input(|i| i.pointer.latest_pos()) {
                        let mods = ctx.input(|i| i.modifiers);
                        let target = self
                            .drop_targets
                            .iter()
                            .find(|(rect, dir, _)| {
                                rect.contains(pos)
                                    && dnd::is_valid_internal_drop_dir(dir, &drag.paths)
                            })
                            .cloned();
                        if let Some((_, dest_dir, _)) = target {
                            self.transfer_files_to_dir(&drag.paths, &dest_dir, mods.command, ctx);
                        }
                    }
                }
            }
            if self.marquee_origin.is_some() {
                self.marquee_origin = None;
                self.marquee_base_tracks.clear();
                self.marquee_base_folders.clear();
            }
            if self.resizing_sidebar {
                self.resizing_sidebar = false;
                self.flush_cfg_if_dirty(true);
            }
        }

        // Intercept OS close request when Close-to-Tray is enabled (unless Ctrl+Q / tray Quit)
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close_now {
            if self.cfg.close_to_tray && self.hwnd_raw != 0 {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.tray.ensure_installed(self.hwnd_raw);
                tray::hide_window_to_tray(self.hwnd_raw);
                self.hidden_trimmed = true;
                self.trim_memory_on_hide_to_tray();
            }
        }

        // Flush debounced config saves after 300ms idle
        self.flush_cfg_if_dirty(false);

        // 1. One-time Win32 frameless chrome + NyanWM_NativeChrome + DWMWCP_ROUND + Tray + SMTC
        if self.hwnd_raw == 0 {
            let hwnd_opt = {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                frame
                    .window_handle()
                    .ok()
                    .and_then(|wh| match wh.as_raw() {
                        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
                        _ => None,
                    })
                    .or_else(glass::find_main_hwnd)
            };
            if let Some(h) = hwnd_opt {
                self.hwnd_raw = h;
                glass::enforce_frameless_window(h);
                glass::apply_liquid_glass(
                    h,
                    self.cfg.liquid_glass,
                    self.theme.dark,
                    self.cfg.glass_opacity,
                );
                if !self.tray_handler_installed {
                    self.tray_handler_installed = true;
                    let audio_for_tray = self.audio.control_handle();
                    let ctx_for_tray = ctx.clone();
                    tray::set_direct_action_handler(move |act| {
                        match act {
                            TrayAction::TogglePlay => audio_for_tray.toggle_play_pause(),
                            TrayAction::Next => audio_for_tray.next_track(),
                            TrayAction::Prev => audio_for_tray.prev_track(),
                            TrayAction::Restore | TrayAction::Quit => {}
                        }
                        ctx_for_tray.request_repaint();
                    });

                    let audio_for_smtc = self.audio.control_handle();
                    let ctx_for_smtc = ctx.clone();
                    self.smtc.init(h, move |cmd| {
                        match cmd {
                            SmtcCommand::Play => audio_for_smtc.play(),
                            SmtcCommand::Pause => audio_for_smtc.pause(),
                            SmtcCommand::Next => audio_for_smtc.next_track(),
                            SmtcCommand::Previous => audio_for_smtc.prev_track(),
                            SmtcCommand::Stop => audio_for_smtc.stop(),
                        }
                        ctx_for_smtc.request_repaint();
                    });
                }
                if !self.window_revealed {
                    self.window_revealed = true;
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                }
            }
        }
        if self.hwnd_raw != 0 {
            liquid_glass_gl::set_frame_geometry(glass::query_window_monitor_geometry(self.hwnd_raw));
            if self.cfg.close_to_tray {
                self.tray.ensure_installed(self.hwnd_raw);
            } else {
                self.tray.remove();
            }
        }

        // Drain queued tray & SMTC actions (handles Tray -> Quit cleanly!)
        for act in tray::drain_tray_actions() {
            match act {
                TrayAction::Quit => {
                    self.force_quit(ctx);
                    return;
                }
                TrayAction::Restore => {
                    tray::restore_window_from_tray(self.hwnd_raw);
                }
                TrayAction::TogglePlay | TrayAction::Next | TrayAction::Prev => {}
            }
        }
        let _ = self.smtc.drain_commands();

        // Visibility gate: when minimized or hidden in tray, keep lightweight track/SMTC/Discord/tray
        // sync running, skip vis.update() & all UI/GL work, and sleep at 500ms intervals.
        let win_visible = glass::is_window_visible_and_unminimized(self.hwnd_raw);
        if !win_visible {
            if !self.hidden_trimmed {
                self.hidden_trimmed = true;
                self.trim_memory_on_hide_to_tray();
            }
            let snap = self.audio.snapshot();
            if snap.path != self.last_synced_path {
                self.last_synced_path = snap.path.clone();
                self.waveform_needs_reload = true;
            }
            self.refresh_active_cover(snap.path.as_deref(), ctx, false);
            self.update_tray_tooltip_cached(snap.path.as_deref(), snap.playing);
            self.smtc
                .update_playback_status(snap.playing, snap.path.is_some());
            if let Some(ref p) = snap.path {
                let embedded_tags = self.active_track_tags(p);
                let has_proper = crate::discord_rpc::has_proper_tags(
                    &embedded_tags.title,
                    &embedded_tags.artist,
                );
                let display_title = if !embedded_tags.title.trim().is_empty() {
                    embedded_tags.title.trim().to_string()
                } else {
                    p.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("OpenSound")
                        .to_string()
                };
                self.smtc.update_metadata(
                    Some(p.as_path()),
                    &display_title,
                    &embedded_tags.artist,
                    &embedded_tags.album,
                    self.active_cover_bytes.as_deref(),
                );
                self.active_cover_bytes = None;
                self.discord_rpc.update_track(RpcTrackState {
                    path: Some(p.clone()),
                    title: display_title,
                    artist: embedded_tags.artist,
                    album: embedded_tags.album,
                    has_proper_tags: has_proper,
                    playing: snap.playing,
                    position_secs: snap.position_secs,
                    duration_secs: snap.duration_secs,
                });
            } else {
                self.active_cover_bytes = None;
                self.discord_rpc.update_track(RpcTrackState::default());
            }
            ctx.request_repaint_after(Duration::from_millis(500));
            return;
        }
        self.hidden_trimmed = false;

        // 2. React to live Windows / NyanWM Dark <-> Light theme changes AND guarantee
        // egui's style + Liquid Glass context menu style always stay 100% synced with `self.theme`!
        if glass::take_setting_changed() {
            let next_theme = TahoeTheme::for_mode(self.cfg.theme_mode);
            if next_theme.dark != self.theme.dark {
                self.theme = next_theme;
                self.theme.apply_to_egui(ctx);
                if self.hwnd_raw != 0 {
                    glass::apply_liquid_glass(
                        self.hwnd_raw,
                        self.cfg.liquid_glass,
                        self.theme.dark,
                        self.cfg.glass_opacity,
                    );
                }
            }
        }
        if ctx.style().visuals.dark_mode != self.theme.dark {
            self.theme.apply_to_egui(ctx);
        }
        theme::sync_glass_menu_style(ctx, &self.theme, self.cfg.liquid_glass, self.cfg.glass_opacity);
        self.refresh_wallpaper_if_needed(ctx);
        self.drain_probe_results();
        self.drain_bg_analyze_results();

        // Defer tool probing (`spotdl --version`, etc.) until Convert tab or Preferences -> Convert opens.
        if self.active_tab == MainTab::Convert
            || matches!(
                self.modal,
                ActiveModal::Settings(ref st) if st.tab == SettingsTab::MediaStudio
            )
        {
            self.ensure_tools_probed(ctx);
        }

        // Re-probe tools automatically when built-in installer finishes
        let inst_snap = self.tool_installer.snapshot();
        if inst_snap.completed_gen != self.last_install_gen {
            self.last_install_gen = inst_snap.completed_gen;
            self.tools_probed = true;
            self.spawn_async_tool_probe(ctx);
            self.notify("Tool installer finished — re-checking tools…", false);
        }

        if self.filter_text != self.last_playlist_filter {
            self.last_playlist_filter = self.filter_text.clone();
            self.invalidate_rows_cache();
            self.sync_audio_playlist();
        }

        // 3. Playback snapshot + sync UI, cover art, Tray tooltip & Windows SMTC!
        let snap = self.audio.snapshot();
        self.has_active_track = snap.path.is_some();
        if snap.last_error != self.last_audio_err {
            self.last_audio_err = snap.last_error.clone();
            if let Some(ref err) = self.last_audio_err {
                self.notify(format!("Playback error: {err}"), true);
            }
        }
        if snap.path != self.last_synced_path || self.waveform_needs_reload {
            self.last_synced_path = snap.path.clone();
            self.waveform_needs_reload = false;
            self.refresh_active_track_idx(snap.path.as_deref());
            if let Some(ref p) = snap.path {
                self.waveform.request(p, ctx);
                if let Some(idx) = self.cached_active_track_idx {
                    self.selected.clear();
                    self.selected_folders.clear();
                    self.selected.insert(idx);
                    self.anchor_row = Some(idx);
                }
            }
        }

        // Compute effective visualizer position BEFORE vis.update() and cover decode so both skip cleanly.
        {
            let screen_sz = ctx.screen_rect().size();
            let narrow = screen_sz.x < 680.0;
            let sb_open = if narrow {
                self.sidebar_narrow_override
            } else {
                self.cfg.sidebar_open
            };
            let sb_w = if sb_open {
                safe_sidebar_width(self.cfg.sidebar_width, screen_sz.x)
            } else {
                0.0
            };
            let est_pane_w = (screen_sz.x - sb_w).max(1.0);
            let (eff_pos, is_auto_compact) = compute_effective_visualizer_position(
                self.cfg.visualizer_position,
                self.cfg.visualizer_stack.len(),
                est_pane_w,
                screen_sz.y,
                self.auto_compact_active,
            );
            self.effective_vis_pos = eff_pos;
            self.auto_compact_active = is_auto_compact;
        }
        let want_cover_tex = self.active_tab == MainTab::Music
            && self.has_active_track
            && matches!(
                self.effective_vis_pos,
                VisualizerPosition::Showcase | VisualizerPosition::Hidden
            );
        self.refresh_active_cover(snap.path.as_deref(), ctx, want_cover_tex);

        // Update Tray tooltip & SMTC live metadata + status
        self.update_tray_tooltip_cached(snap.path.as_deref(), snap.playing);
        self.smtc
            .update_playback_status(snap.playing, snap.path.is_some());
        if let Some(ref p) = snap.path {
            let embedded_tags = self.active_track_tags(p);
            let has_proper =
                crate::discord_rpc::has_proper_tags(&embedded_tags.title, &embedded_tags.artist);
            let display_title = if !embedded_tags.title.trim().is_empty() {
                embedded_tags.title.trim().to_string()
            } else {
                p.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("OpenSound")
                    .to_string()
            };

            self.smtc.update_metadata(
                Some(p.as_path()),
                &display_title,
                &embedded_tags.artist,
                &embedded_tags.album,
                self.active_cover_bytes.as_deref(),
            );
            self.active_cover_bytes = None;
            self.discord_rpc.update_track(RpcTrackState {
                path: Some(p.clone()),
                title: display_title,
                artist: embedded_tags.artist,
                album: embedded_tags.album,
                has_proper_tags: has_proper,
                playing: snap.playing,
                position_secs: snap.position_secs,
                duration_secs: snap.duration_secs,
            });
        } else {
            self.active_cover_bytes = None;
            self.discord_rpc.update_track(RpcTrackState::default());
        }

        let live_vis_visible = self.active_tab == MainTab::Music
            && self.has_active_track
            && matches!(
                self.effective_vis_pos,
                VisualizerPosition::Top | VisualizerPosition::Bottom
            );

        if snap.playing {
            let pointer_on_playbar = self.last_waveform_rect.is_positive()
                && ctx.input(|i| {
                    i.pointer
                        .latest_pos()
                        .is_some_and(|p| self.last_waveform_rect.expand(6.0).contains(p))
                });
            let pace_ms = if self.active_tab == MainTab::Convert {
                500
            } else if live_vis_visible || pointer_on_playbar {
                16
            } else {
                100
            };
            ctx.request_repaint_after(Duration::from_millis(pace_ms));
        }

        // Update visualizer & Loudness/Phase metering DSP state only when a live visualizer is shown.
        if live_vis_visible {
            self.vis.update(
                ctx,
                &self.audio,
                &snap,
                &self.cfg.visualizer_stack,
                self.cfg.loudness_meter_strip,
                dt,
            );
        }

        // Check Media Studio Downloader & Converter completion notifications
        let dl_snap = self.downloader.snapshot();
        if dl_snap.completed_gen != self.last_dl_gen {
            self.last_dl_gen = dl_snap.completed_gen;
            if let Some(ref d) = dl_snap.last_completed_dir {
                if downloader::same_dir_ci(d, &self.cur_dir) {
                    let reload_dir = self.cur_dir.clone();
                    self.load_directory(reload_dir, false, ctx);
                }
            }
            self.notify("Download finished — library refreshed.", false);
        }

        let conv_snap = self.converter.snapshot();
        if conv_snap.completed_gen != self.last_conv_gen {
            self.last_conv_gen = conv_snap.completed_gen;
            if let Some(ref d) = conv_snap.last_completed_dir {
                if downloader::same_dir_ci(d, &self.cur_dir) {
                    let reload_dir = self.cur_dir.clone();
                    self.load_directory(reload_dir, false, ctx);
                }
            }
            let msg = conv_snap
                .last_completed_msg
                .clone()
                .unwrap_or_else(|| "Conversion finished!".into());
            self.notify(msg, false);
        }

        // 4. Drag-and-drop external audio/video files or folders
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if !dropped.is_empty() {
            let paths: Vec<PathBuf> = dropped.into_iter().filter_map(|f| f.path).collect();
            if self.active_tab == MainTab::Convert {
                let mut added = 0usize;
                for p in paths {
                    if p.is_file()
                        && tags::is_media_file(&p)
                        && !self.studio_state.conv_files.contains(&p)
                    {
                        self.studio_state.conv_files.push(p);
                        added += 1;
                    }
                }
                if added > 0 {
                    self.studio_state.tab = StudioTab::Convert;
                    self.notify(format!("Added {added} file(s) to Converter queue."), false);
                }
            } else if let Some(first) = paths.first() {
                if first.is_dir() {
                    self.load_directory(first.clone(), true, ctx);
                } else if first.is_file() && tags::is_media_file(first) {
                    if let Some(parent) = first.parent() {
                        if !downloader::same_dir_ci(parent, &self.cur_dir) {
                            self.load_directory(parent.to_path_buf(), true, ctx);
                        }
                    }
                    self.play_path(first, ctx);
                }
            }
        }

        // 5. Global & Focus-Aware Keyboard & Mouse Shortcuts
        let win_sc = glass::take_ctrl_shortcuts();
        let wndproc_hooked = glass::is_wndproc_hooked();
        let modal_open = !matches!(self.modal, ActiveModal::None);

        // Ctrl+Q always quits completely; Ctrl+W closes or hides to tray!
        let (egui_ctrl_w, egui_ctrl_q) = ctx.input(|i| {
            let c = i.modifiers.command && !i.modifiers.shift && !i.modifiers.alt;
            (c && i.key_pressed(Key::W), c && i.key_pressed(Key::Q))
        });
        if win_sc.quit_app || egui_ctrl_q {
            self.force_quit(ctx);
            return;
        }
        if !modal_open && self.inline_rename.is_none() && (win_sc.close_win || egui_ctrl_w) {
            self.request_close_or_tray(ctx);
            return;
        }

        // When multi-cursor inline rename / inline tagging is active, route ALL keyboard input directly to it!
        if !modal_open && self.inline_rename.is_some() {
            let outcome = if let Some(ref mut st) = self.inline_rename {
                st.handle_input(ctx, win_sc, wndproc_hooked, &self.last_visible_edit_fields)
            } else {
                InlineRenameOutcome::Continue
            };
            match outcome {
                InlineRenameOutcome::Cancel => self.inline_rename = None,
                InlineRenameOutcome::Commit => self.commit_inline_rename(ctx),
                InlineRenameOutcome::Continue => {}
            }
        } else if !modal_open {
            let text_focused = self.has_text_input_focused(ctx);

            // A. Mouse Back / Forward buttons (Extra1 / Extra2)
            let (mouse_back, mouse_fwd) = ctx.input(|i| {
                (
                    i.pointer.button_pressed(PointerButton::Extra1),
                    i.pointer.button_pressed(PointerButton::Extra2),
                )
            });
            if mouse_back && self.active_tab == MainTab::Music {
                self.navigate_back(ctx);
            } else if mouse_fwd && self.active_tab == MainTab::Music {
                self.navigate_forward(ctx);
            }

            // B. Ctrl + MouseWheel -> Content Zoom ONLY (File List); Ctrl+Alt -> Whole UI Scale
            let wheel_zoom = ctx.input(|i| {
                if !i.modifiers.command {
                    return None;
                }
                if let Some(pos) = i.pointer.hover_pos() {
                    if self.last_waveform_rect.contains(pos) {
                        return None;
                    }
                }
                let dy = i.raw_scroll_delta.y;
                if dy.abs() > 1.0 {
                    Some((if dy > 0.0 { 1.0f32 } else { -1.0f32 }, i.modifiers.alt))
                } else {
                    None
                }
            });
            if let Some((dir, is_ui_scale)) = wheel_zoom {
                if is_ui_scale {
                    self.adjust_ui_scale(self.cfg.ui_scale + dir * 0.05, ctx);
                } else {
                    self.adjust_content_zoom(self.cfg.content_zoom + dir * 0.05);
                }
            }

            // C. Global Navigation, Zoom & App Action Shortcuts
            let (
                czoom_in,
                czoom_out,
                czoom_reset,
                uiscale_in,
                uiscale_out,
                uiscale_reset,
                focus_addr,
                alt_left,
                alt_right,
                alt_up,
                alt_enter,
                refresh_dir,
                focus_filter_global,
                ctrl_t,
                ctrl_sh_r,
                ctrl_d,
                ctrl_e,
                ctrl_b,
                ctrl_comma,
                esc_key,
            ) = ctx.input(|i| {
                let c = i.modifiers.command;
                let s = i.modifiers.shift;
                let a = i.modifiers.alt;
                (
                    c && !a && (i.key_pressed(Key::Equals) || i.key_pressed(Key::Plus)),
                    c && !a && i.key_pressed(Key::Minus),
                    c && !a && i.key_pressed(Key::Num0),
                    c && a && (i.key_pressed(Key::Equals) || i.key_pressed(Key::Plus)),
                    c && a && i.key_pressed(Key::Minus),
                    c && a && i.key_pressed(Key::Num0),
                    (c && !s && !a && i.key_pressed(Key::L))
                        || (!c && !s && a && i.key_pressed(Key::D)),
                    !c && a && i.key_pressed(Key::ArrowLeft),
                    !c && a && i.key_pressed(Key::ArrowRight),
                    !c && a && i.key_pressed(Key::ArrowUp),
                    !c && a && i.key_pressed(Key::Enter),
                    (c && !s && !a && i.key_pressed(Key::R)) || i.key_pressed(Key::F5),
                    (c && !s && !a && i.key_pressed(Key::F)) || i.key_pressed(Key::F3),
                    c && !s && !a && i.key_pressed(Key::T),
                    c && s && !a && i.key_pressed(Key::R),
                    c && !s && !a && i.key_pressed(Key::D),
                    c && !s && !a && i.key_pressed(Key::E),
                    c && !s && !a && i.key_pressed(Key::B),
                    c && !a && i.key_pressed(Key::Comma),
                    i.key_pressed(Key::Escape),
                )
            });

            if czoom_in {
                self.adjust_content_zoom(self.cfg.content_zoom + 0.05);
            } else if czoom_out {
                self.adjust_content_zoom(self.cfg.content_zoom - 0.05);
            } else if czoom_reset {
                self.adjust_content_zoom(1.0);
            } else if uiscale_in {
                self.adjust_ui_scale(self.cfg.ui_scale + 0.05, ctx);
            } else if uiscale_out {
                self.adjust_ui_scale(self.cfg.ui_scale - 0.05, ctx);
            } else if uiscale_reset {
                self.adjust_ui_scale(1.0, ctx);
            } else if focus_addr {
                self.active_tab = MainTab::Music;
                self.focus_region = FocusRegion::Explorer;
                self.address_editing = true;
                self.address_edit_text = self.cur_dir.display().to_string();
                self.address_focus_req = true;
            } else if alt_left && self.active_tab == MainTab::Music {
                self.navigate_back(ctx);
            } else if alt_right && self.active_tab == MainTab::Music {
                self.navigate_forward(ctx);
            } else if alt_up && self.active_tab == MainTab::Music {
                if let Some(par) = self.cur_dir.parent().map(Path::to_path_buf) {
                    self.load_directory(par, true, ctx);
                }
            } else if refresh_dir && self.active_tab == MainTab::Music {
                let d = self.cur_dir.clone();
                self.load_directory(d, false, ctx);
                self.notify("Refreshed", false);
            } else if focus_filter_global {
                self.active_tab = MainTab::Music;
                self.address_editing = false;
                self.focus_filter_req = FilterFocusReq::SelectAll;
            } else if ctrl_t || alt_enter {
                self.open_tag_editor(ctx);
            } else if ctrl_sh_r {
                self.open_bulk_rename();
            } else if ctrl_d {
                self.switch_to_convert_tab(StudioTab::Download, Vec::new());
            } else if ctrl_e {
                let sel = self.selected_paths_sorted();
                self.switch_to_convert_tab(StudioTab::Convert, sel);
            } else if ctrl_b {
                let sw = ctx.screen_rect().width();
                if sw < 680.0 {
                    self.sidebar_narrow_override = !self.sidebar_narrow_override;
                } else {
                    self.cfg.sidebar_open = !self.cfg.sidebar_open;
                    self.mark_cfg_dirty();
                }
            } else if ctrl_comma {
                self.open_settings(SettingsTab::Appearance);
            } else if esc_key && !text_focused && self.active_tab == MainTab::Convert {
                self.active_tab = MainTab::Music;
            } else if esc_key
                && !text_focused
                && self.active_tab == MainTab::Music
                && !self.filter_text.is_empty()
            {
                self.filter_text.clear();
            } else if !text_focused && self.active_tab == MainTab::Music {
                // D. Non-Text-Focused Shortcuts (Clipboard, Ctrl+A, Focus-Aware Arrows, Transport)
                let (ev_copy, ev_cut) = if wndproc_hooked {
                    (false, false)
                } else {
                    ctx.input(|i| {
                        let mut cp = false;
                        let mut ct = false;
                        for ev in &i.events {
                            match ev {
                                Event::Copy => cp = true,
                                Event::Cut => ct = true,
                                _ => {}
                            }
                        }
                        (cp, ct)
                    })
                };
                let (
                    space,
                    up,
                    down,
                    enter,
                    left,
                    right,
                    shift_left,
                    shift_right,
                    backspace,
                    slash,
                    f2,
                    del,
                    egui_copy,
                    egui_cut,
                    egui_copy_path,
                    egui_sel_all,
                ) = ctx.input(|i| {
                    let c = i.modifiers.command;
                    let s = i.modifiers.shift;
                    let a = i.modifiers.alt;
                    (
                        !c && !a && i.key_pressed(Key::Space),
                        !c && !a && i.key_pressed(Key::ArrowUp),
                        !c && !a && i.key_pressed(Key::ArrowDown),
                        !c && !a && i.key_pressed(Key::Enter),
                        !c && !s && !a && i.key_pressed(Key::ArrowLeft),
                        !c && !s && !a && i.key_pressed(Key::ArrowRight),
                        !c && s && !a && i.key_pressed(Key::ArrowLeft),
                        !c && s && !a && i.key_pressed(Key::ArrowRight),
                        !c && !a && i.key_pressed(Key::Backspace),
                        !c && !a && i.key_pressed(Key::Slash),
                        !c && !a && i.key_pressed(Key::F2),
                        !c && !a && i.key_pressed(Key::Delete),
                        c && !s && !a && i.key_pressed(Key::C),
                        c && !s && !a && i.key_pressed(Key::X),
                        c && s && !a && i.key_pressed(Key::C),
                        c && !s && !a && i.key_pressed(Key::A),
                    )
                });

                if win_sc.copy_path || (!wndproc_hooked && egui_copy_path) {
                    self.copy_selected_paths_text(ctx);
                } else if win_sc.copy || (!wndproc_hooked && (ev_copy || egui_copy)) {
                    self.copy_selected_files_to_clipboard(false);
                } else if win_sc.cut || (!wndproc_hooked && (ev_cut || egui_cut)) {
                    self.copy_selected_files_to_clipboard(true);
                } else if win_sc.select_all || egui_sel_all {
                    // Select EVERY visible track (and visible folders) reliably!
                    self.ensure_rows_cache();
                    self.selected = self.cached_filtered_tracks.iter().copied().collect();
                    self.selected_folders.clear();
                    for &si in &self.cached_filtered_subdirs {
                        if let Some(sd) = self.subdirs.get(si) {
                            self.selected_folders.insert(sd.path.clone());
                        }
                    }
                    self.focus_region = FocusRegion::Explorer;
                } else if space {
                    if snap.path.is_some() {
                        self.audio.toggle_play_pause();
                    } else {
                        self.play_relative(0, ctx);
                    }
                } else if shift_left {
                    self.audio.seek((snap.position_secs - 5.0).max(0.0));
                } else if shift_right {
                    self.audio.seek(snap.position_secs + 5.0);
                } else if slash {
                    self.focus_filter_req = FilterFocusReq::SelectAll;
                } else if f2 {
                    self.start_inline_rename();
                } else if del {
                    let targets = self.selected_action_paths();
                    if !targets.is_empty() {
                        let _ = self.audio.suspend_for_file_edit(&targets);
                        let mut trashed = 0usize;
                        for p in &targets {
                            if trash::delete(p).is_ok() {
                                trashed += 1;
                            }
                        }
                        if trashed > 0 {
                            let d = self.cur_dir.clone();
                            self.load_directory(d, false, ctx);
                            self.notify(
                                format!(
                                    "Moved {trashed} {} to Recycle Bin.",
                                    if trashed == 1 { "item" } else { "items" }
                                ),
                                false,
                            );
                        }
                    }
                } else {
                    // Focus-aware arrow / enter / backspace controls!
                    match self.focus_region {
                        FocusRegion::Playbar => {
                            if left {
                                self.audio.seek((snap.position_secs - 5.0).max(0.0));
                            } else if right {
                                self.audio.seek(snap.position_secs + 5.0);
                            } else if up {
                                self.cfg.muted = false;
                                self.cfg.volume = (self.cfg.volume + 0.05).clamp(0.0, 1.0);
                                self.audio.set_muted(false);
                                self.audio.set_volume(self.cfg.volume);
                                self.mark_cfg_dirty();
                            } else if down {
                                self.cfg.volume = (self.cfg.volume - 0.05).clamp(0.0, 1.0);
                                self.audio.set_volume(self.cfg.volume);
                                self.mark_cfg_dirty();
                            }
                        }
                        FocusRegion::Explorer => {
                            if backspace || left {
                                if let Some(par) = self.cur_dir.parent().map(Path::to_path_buf) {
                                    self.load_directory(par, true, ctx);
                                } else {
                                    self.navigate_back(ctx);
                                }
                            } else if right {
                                // Navigate INTO selected folder if a folder row is selected
                                if let Some(folder) = self.selected_folders.iter().next().cloned() {
                                    if folder.is_dir() {
                                        self.load_directory(folder, true, ctx);
                                    }
                                }
                            } else if up || down {
                                self.ensure_rows_cache();
                                let rows = &self.cached_visible_rows;
                                if !rows.is_empty() {
                                    let cur = self.focused_list_row.or_else(|| {
                                        if let Some(f) = self.selected_folders.iter().next() {
                                            rows.iter().position(|r| match r {
                                                ListRow::ParentDir(p) => p == f,
                                                ListRow::SubDir(si) => self
                                                    .subdirs
                                                    .get(*si)
                                                    .is_some_and(|sd| &sd.path == f),
                                                _ => false,
                                            })
                                        } else if let Some(anc) = self.anchor_row {
                                            rows.iter()
                                                .position(|r| matches!(r, ListRow::Track(i) if *i == anc))
                                        } else {
                                            None
                                        }
                                    });
                                    let next = match cur {
                                        Some(p) if down => (p + 1).min(rows.len() - 1),
                                        Some(p) if up => p.saturating_sub(1),
                                        _ => 0,
                                    };
                                    self.focused_list_row = Some(next);
                                    self.selected.clear();
                                    self.selected_folders.clear();
                                    match &rows[next] {
                                        ListRow::ParentDir(p) => {
                                            self.selected_folders.insert(p.clone());
                                        }
                                        ListRow::SubDir(si) => {
                                            if let Some(sd) = self.subdirs.get(*si) {
                                                self.selected_folders.insert(sd.path.clone());
                                            }
                                        }
                                        ListRow::Track(ti) => {
                                            self.selected.insert(*ti);
                                            self.anchor_row = Some(*ti);
                                        }
                                    }
                                }
                            } else if enter {
                                if let Some(folder) = self.selected_folders.iter().next().cloned() {
                                    if folder.is_dir() {
                                        self.load_directory(folder, true, ctx);
                                    }
                                } else if let Some(idx) = self
                                    .anchor_row
                                    .or_else(|| self.selected.iter().next().copied())
                                {
                                    if let Some(tr) = self.tracks.get(idx) {
                                        let p = tr.path.clone();
                                        self.play_path(&p, ctx);
                                    }
                                }
                            }
                        }
                    }

                    // Instant OpenExplorer-style type-to-filter: typing any printable non-space
                    // character without Ctrl/Alt immediately starts filtering the track list!
                    if !up && !down && !left && !right && !enter && !backspace {
                        let typed = ctx
                            .input(|i| extract_type_to_filter_text(&i.events, i.modifiers));
                        if !typed.is_empty() {
                            self.filter_text.push_str(&typed);
                            self.focus_filter_req = FilterFocusReq::CursorEnd;
                        }
                    }
                }
            }
        }

        // 6. Collect native Win32 HTCAPTION drag zones for this frame
        let mut drag_zones = DragHitZones::default();
        let ppp = ctx.pixels_per_point();
        let to_phys = |r: Rect| -> [i32; 4] {
            [
                (r.left() * ppp).round() as i32,
                (r.top() * ppp).round() as i32,
                (r.right() * ppp).round() as i32,
                (r.bottom() * ppp).round() as i32,
            ]
        };

        let t = self.theme.clone();
        let canvas_bg = t.canvas_bg(self.cfg.liquid_glass, self.wallpaper_avg_srgb);
        let win_focused = ctx.input(|i| i.focused);

        if ctx.screen_rect().width() >= 680.0 {
            self.sidebar_narrow_override = false;
        }

        // 7. LEFT FLOATING LIQUID GLASS SIDEBAR (`STYLE.md` + Music | Convert 2-tab switcher)
        self.drop_targets.clear();
        self.sidebar_drew_tl = false;
        let studio_busy = dl_snap.active || conv_snap.active;
        self.render_sidebar(
            ctx,
            &t,
            canvas_bg,
            win_focused,
            studio_busy,
            &mut drag_zones,
            &to_phys,
        );

        // 8. MAIN CONTENT PANE
        let mut studio_action = StudioPaneAction::None;
        let central_resp = egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(canvas_bg).inner_margin(Margin::ZERO))
            .show(ctx, |ui| {
                self.main_pane_rect = ui.max_rect();
                if modal_open {
                    ui.disable();
                }

                match self.active_tab {
                    MainTab::Convert => {
                        if !self.sidebar_drew_tl {
                            self.render_collapsed_chrome_bar(
                                ui,
                                &t,
                                win_focused,
                                &mut drag_zones,
                                &to_phys,
                            );
                        }
                        let cur_dir_c = self.cur_dir.clone();
                        let sel_paths = self.selected_paths_sorted();
                        let tools = self.current_tool_status();
                        let probing = self.tool_probing.load(Ordering::Relaxed);
                        studio_action = modals::render_media_studio_pane(
                            ui,
                            &mut self.studio_state,
                            &cur_dir_c,
                            &sel_paths,
                            &mut self.cfg.downloader.saved_folders,
                            &self.downloader,
                            &self.converter,
                            &tools,
                            probing,
                            &self.tool_installer,
                            &t,
                            self.cfg.liquid_glass,
                            self.cfg.glass_opacity,
                            self.sidebar_drew_tl,
                        );
                    }

                    MainTab::Music => {
                        let pane_size = ui.max_rect().size();
                        let (eff_pos, is_auto_compact) = compute_effective_visualizer_position(
                            self.cfg.visualizer_position,
                            self.cfg.visualizer_stack.len(),
                            pane_size.x,
                            pane_size.y,
                            self.auto_compact_active,
                        );
                        self.effective_vis_pos = eff_pos;
                        self.auto_compact_active = is_auto_compact;

                        // A. Seamless Top Breadcrumb & Navigation Bar ALWAYS AT VERY TOP!
                        self.render_address_bar(
                            ui,
                            &t,
                            win_focused,
                            &mut drag_zones,
                            &to_phys,
                        );

                        if !self.has_active_track {
                            self.last_waveform_rect = Rect::NOTHING;
                            self.render_file_list(ui, &t, canvas_bg, &snap, 0.0);
                        } else {
                            match eff_pos {
                                VisualizerPosition::Top => {
                                    // B. Track Title Header (clock inside visualizer)
                                    self.render_track_header(ui, &t, &snap, &mut drag_zones, &to_phys);
                                    // C. Stacked Visualizers + Loudness & Phase Meter
                                    self.render_visualizer_block(ui, &t, &snap);
                                    // D. Clean Apple Liquid Glass Transport Bar
                                    self.render_transport_bar(ui, &t, &snap);
                                    // E. Responsive File List (extends to bottom behind floating pills!)
                                    self.render_file_list(ui, &t, canvas_bg, &snap, 0.0);
                                }
                                VisualizerPosition::Bottom => {
                                    // File List fills top; reserve `dock_h + 6.0` so CentralPanel's
                                    // default item_spacing.y NEVER pushes `dock_r` below `bottom - 8.0`!
                                    let stack_h = visualizers::stack_total_height(
                                        self.cfg.visualizer_stack.len(),
                                    );
                                    let single_row = (ui.available_width() - 20.0) >= 820.0;
                                    let transport_h = if single_row { 30.0 } else { 64.0 };
                                    let dock_h = 36.0 + 2.0 + stack_h + 7.0 + transport_h + 8.0;
                                    self.render_file_list(ui, &t, canvas_bg, &snap, dock_h + 6.0);

                                    let pane = self.main_pane_rect;
                                    let dock_top = (pane.bottom() - dock_h)
                                        .max(pane.top() + 80.0);
                                    let dock_r = Rect::from_min_max(
                                        Pos2::new(pane.left(), dock_top),
                                        pane.max,
                                    );
                                    ui.painter().rect_filled(dock_r, CornerRadius::ZERO, canvas_bg);
                                    ui.painter().line_segment(
                                        [
                                            Pos2::new(dock_r.left() + 10.0, dock_r.top()),
                                            Pos2::new(dock_r.right() - 10.0, dock_r.top()),
                                        ],
                                        Stroke::new(1.0, t.border.gamma_multiply(0.65)),
                                    );
                                    let mut dock_ui = ui.new_child(
                                        egui::UiBuilder::new()
                                            .max_rect(dock_r)
                                            .layout(Layout::top_down(Align::Min)),
                                    );
                                    dock_ui.spacing_mut().item_spacing.y = 0.0;
                                    self.render_track_header(
                                        &mut dock_ui,
                                        &t,
                                        &snap,
                                        &mut drag_zones,
                                        &to_phys,
                                    );
                                    self.render_visualizer_block(&mut dock_ui, &t, &snap);
                                    dock_ui.add_space(7.0);
                                    egui::Frame::new()
                                        .inner_margin(Margin {
                                            left: 10,
                                            right: 10,
                                            top: 0,
                                            bottom: 0,
                                        })
                                        .show(&mut dock_ui, |ui| {
                                            ui.spacing_mut().item_spacing.y = 0.0;
                                            self.render_transport_controls_inner(
                                                ui,
                                                &t,
                                                &snap,
                                                820.0,
                                                "main",
                                                Some(canvas_bg),
                                            );
                                        });
                                }
                                VisualizerPosition::Showcase => {
                                    // Big Cover Now-Playing Showcase above File List (non-compact!)
                                    self.render_big_cover_showcase(
                                        ui,
                                        &t,
                                        &snap,
                                        &mut drag_zones,
                                        &to_phys,
                                    );
                                    self.render_file_list(ui, &t, canvas_bg, &snap, 0.0);
                                }
                                VisualizerPosition::Hidden => {
                                    // Full-height File List + Compact Playbar aligned flush with sidebar!
                                    let playbar_reserve = 72.0;
                                    self.render_file_list(ui, &t, canvas_bg, &snap, playbar_reserve);
                                    self.render_compact_playbar(ui, &t, &snap);
                                }
                            }
                        }
                    }
                }
            });

        // Handle Convert tab actions
        match studio_action {
            StudioPaneAction::None => {}
            StudioPaneAction::BackToMusic => self.active_tab = MainTab::Music,
            StudioPaneAction::StartDownloads { jobs } => {
                self.downloader.update_config(self.cfg.downloader.clone());
                self.downloader.enqueue(jobs, ctx);
            }
            StudioPaneAction::StartConversions { jobs } => {
                self.converter
                    .update_ffmpeg_path(self.cfg.downloader.ffmpeg_path.clone());
                self.converter.enqueue(jobs, ctx);
            }
            StudioPaneAction::SavedFoldersChanged => {
                self.cfg.save();
            }
            StudioPaneAction::InstallTool(target) => {
                let st = self.current_tool_status();
                self.tool_installer.start_install(target, st, ctx);
            }
        }

        // 8a. Floating macOS Tahoe Liquid Glass Footer Corner Pills (over bottom of File List!)
        if self.active_tab == MainTab::Music && !modal_open {
            self.render_floating_footer_pills(ctx, &t);
        }

        // 8b. Process internal folder drops, floating macOS Tahoe drag badge, & native Win32 OLE drag!
        if modal_open {
            self.pending_drag = None;
            self.marquee_origin = None;
        } else {
            self.finish_and_render_drag_state(ctx, &t, &snap);
        }

        let _ = central_resp;

        // Push collected HTCAPTION drag rects to Win32 WndProc (empty when modal/drag/marquee/resize active!)
        if modal_open
            || self.pending_drag.is_some()
            || self.marquee_origin.is_some()
            || self.inline_rename.is_some()
            || self.resizing_sidebar
            || self.bookmark_drag.is_some()
        {
            glass::set_window_drag_hit_zones(DragHitZones::default());
        } else {
            glass::set_window_drag_hit_zones(drag_zones);
        }

        // 9. Active Modal Overlay (Liquid Glass)
        if self.sf_fonts.take_needs_reload() {
            theme::install_tahoe_fonts(ctx, &self.cfg.ui_font);
            self.notify("Installed Apple SF Pro fonts.", false);
        }
        if modal_open {
            if matches!(
                self.modal,
                ActiveModal::Settings(ref st) if st.tab == SettingsTab::Integrations
            ) {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
            let tools = self.current_tool_status();
            let probing = self.tool_probing.load(Ordering::Relaxed);
            let rpc_status = self.discord_rpc.status();
            let act = modals::render_active_modal(
                ctx,
                &mut self.modal,
                &mut self.cfg,
                &tools,
                probing,
                &self.tool_installer,
                &self.sf_fonts,
                &rpc_status,
                &t,
            );
            match act {
                ModalAction::None => {}
                ModalAction::Close => {
                    if matches!(self.modal, ActiveModal::Onboarding) {
                        self.cfg.onboarding_completed = true;
                        self.cfg.save();
                    }
                    self.modal = ActiveModal::None;
                }
                ModalAction::CompleteOnboarding => {
                    self.cfg.onboarding_completed = true;
                    self.cfg.save();
                    self.modal = ActiveModal::None;
                }
                ModalAction::OpenOnboarding => {
                    self.modal = ActiveModal::Onboarding;
                }
                ModalAction::StartSfProDownload => {
                    self.sf_fonts.start(ctx);
                }
                ModalAction::ReloadFonts => {
                    theme::install_tahoe_fonts(ctx, &self.cfg.ui_font);
                }
                ModalAction::SaveTags {
                    paths,
                    patch,
                    cover_url,
                } => {
                    self.modal = ActiveModal::None;
                    self.apply_tag_patch(&paths, &patch, cover_url.as_deref());
                }
                ModalAction::GuessTagsAll { paths } => {
                    self.modal = ActiveModal::None;
                    let suspended = self.audio.suspend_for_file_edit(&paths);
                    let mut ok = 0usize;
                    for p in &paths {
                        let patch = tags::guess_tags_from_filename(p);
                        if tags::write_tag_patch(p, &patch).is_ok() {
                            ok += 1;
                            self.active_rpc_tags_cache = None;
                            let pr = tags::probe_file(p);
                            if let Some(tr) = self.tracks.iter_mut().find(|x| &x.path == p) {
                                tr.tags = pr.tags;
                                tr.refresh_bpm_key_str();
                            }
                            if !self.filter_text.trim().is_empty() {
                                self.invalidate_rows_cache();
                            }
                        }
                    }
                    if let Some((p, pos, wp)) = suspended {
                        self.audio.resume_after_file_edit(p, pos, wp);
                    }
                    self.notify(format!("Guessed & saved tags for {ok} track(s)."), false);
                }
                ModalAction::ApplyBulkRename { preview } => {
                    self.modal = ActiveModal::None;
                    self.apply_rename_preview(&preview, ctx);
                }
                ModalAction::RecheckTools => self.spawn_async_tool_probe(ctx),
                ModalAction::InstallTool(target) => {
                    let st = self.current_tool_status();
                    self.tool_installer.start_install(target, st, ctx);
                }
                ModalAction::ConfigChanged {
                    theme_dirty,
                    scale_dirty,
                    reload_dir,
                    audio_dirty,
                } => {
                    self.downloader.update_config(self.cfg.downloader.clone());
                    self.converter
                        .update_ffmpeg_path(self.cfg.downloader.ffmpeg_path.clone());
                    self.discord_rpc.update_config(RpcConfig {
                        enabled: self.cfg.discord_rpc_enabled,
                        client_id: self.cfg.discord_client_id.clone(),
                        show_when_paused: self.cfg.discord_show_when_paused,
                        fetch_cover_art: self.cfg.discord_fetch_cover_art,
                        only_tagged_tracks: self.cfg.discord_only_tagged_tracks,
                        genius_api_token: self.cfg.genius_api_token.clone(),
                    });
                    self.detected_open_explorer =
                        find_open_explorer_exe(&self.cfg.open_explorer_path);
                    if let ActiveModal::Settings(ref mut st) = self.modal {
                        st.detected_open_explorer = self.detected_open_explorer.clone();
                    }
                    if audio_dirty {
                        self.audio.set_auto_advance(self.cfg.auto_advance);
                        self.audio.set_loop_track(self.cfg.loop_track);
                        self.audio.set_shuffle(self.cfg.shuffle);
                    }
                    if theme_dirty {
                        self.theme = TahoeTheme::for_mode(self.cfg.theme_mode);
                        self.theme.apply_to_egui(ctx);
                        theme::sync_glass_menu_style(
                            ctx,
                            &self.theme,
                            self.cfg.liquid_glass,
                            self.cfg.glass_opacity,
                        );
                        if self.hwnd_raw != 0 {
                            glass::apply_liquid_glass(
                                self.hwnd_raw,
                                self.cfg.liquid_glass,
                                self.theme.dark,
                                self.cfg.glass_opacity,
                            );
                        }
                        ctx.request_repaint();
                    }
                    if scale_dirty {
                        ctx.set_zoom_factor(self.cfg.ui_scale);
                    }
                    if reload_dir {
                        let d = self.cur_dir.clone();
                        self.load_directory(d, false, ctx);
                    }
                }
            }
        }

        // 10. Toast Notification Pill (safely positioned above floating footer pills)
        if let Some(ref toast) = self.toast {
            if Instant::now() > toast.until {
                self.toast = None;
            } else {
                let screen = ctx.screen_rect();
                egui::Area::new(Id::new("opensound_toast"))
                    .order(Order::Tooltip)
                    .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -54.0))
                    .show(ctx, |ui| {
                        let txt = &toast.msg;
                        let w = safe_toast_width(txt.len(), screen.width());
                        let (r, _) =
                            ui.allocate_exact_size(Vec2::new(w, 32.0), egui::Sense::hover());
                        theme::paint_liquid_glass_panel(
                            ui.painter(),
                            r,
                            GlassDrawParams::pill(16.0, t.dark, 0.86, t.surface),
                            if toast.is_err { t.warning } else { t.border },
                            self.cfg.liquid_glass,
                        );
                        paint_clipped_text(
                            ui.painter(),
                            r.shrink2(Vec2::new(12.0, 0.0)),
                            txt,
                            FontId::proportional(12.5),
                            if toast.is_err { t.warning } else { t.text },
                            Align::Center,
                        );
                    });
                ctx.request_repaint_after(Duration::from_millis(120));
            }
        }
    }
}

impl OpenSoundApp {
    #[allow(clippy::too_many_arguments)]
    fn render_sidebar(
        &mut self,
        ctx: &egui::Context,
        t: &TahoeTheme,
        canvas_bg: Color32,
        win_focused: bool,
        studio_busy: bool,
        drag_zones: &mut DragHitZones,
        to_phys: &impl Fn(Rect) -> [i32; 4],
    ) {
        let screen_w = ctx.screen_rect().width();
        let narrow = screen_w < 680.0;
        let sb_open = if narrow {
            self.sidebar_narrow_override
        } else {
            self.cfg.sidebar_open
        };

        let slide = ctx.animate_bool_with_time(Id::new("os_sb_slide"), sb_open, 0.20);
        if slide < 0.01 {
            return;
        }
        let ease = 1.0 - (1.0 - slide).powi(3);
        let eff_w = safe_sidebar_width(self.cfg.sidebar_width, screen_w);
        let cur_w = (eff_w * ease).max(1.0);
        let pull_dx = -(eff_w - cur_w);
        let glass_on = self.cfg.liquid_glass;
        let glass_op = self.cfg.glass_opacity;
        let (act_fill, act_fg, hov_fill) = t.sidebar_pill_colors();
        let mono_ic = t.sidebar_mono_icon();

        let mut nav_dir: Option<PathBuf> = None;
        let mut unpin_idx: Option<usize> = None;
        let mut bm_reorder: Option<(usize, usize)> = None;
        let mut open_in_oe: Option<PathBuf> = None;
        let mut close_clicked = false;
        let has_modal = !matches!(self.modal, ActiveModal::None);

        let panel_resp = egui::SidePanel::left("os_sidebar")
            .resizable(false)
            .show_separator_line(false)
            .exact_width(cur_w)
            .frame(
                egui::Frame::new()
                    .fill(if glass_on { canvas_bg } else { t.surface })
                    .inner_margin(Margin::ZERO),
            )
            .show(ctx, |ui| {
                let panel_r = ui.max_rect();
                ui.set_clip_rect(panel_r);
                if has_modal {
                    ui.disable();
                }

                let glass_r = Rect::from_min_max(
                    Pos2::new(panel_r.left() + pull_dx + 8.0, panel_r.top() + 8.0),
                    Pos2::new(
                        (panel_r.left() + pull_dx + eff_w - 6.0).max(panel_r.left() + 64.0),
                        (panel_r.bottom() - 8.0).max(panel_r.top() + 48.0),
                    ),
                );
                if glass_on {
                    liquid_glass_gl::paint_gpu_liquid_glass_panel(
                        ui.painter(),
                        glass_r,
                        GlassDrawParams::sidebar(14.0, t.dark, glass_op, t.surface),
                    );
                } else {
                    ui.painter().line_segment(
                        [
                            Pos2::new(panel_r.right() - 0.5, panel_r.top()),
                            Pos2::new(panel_r.right() - 0.5, panel_r.bottom()),
                        ],
                        Stroke::new(1.0, t.border),
                    );
                }

                // Register the entire floating sidebar region (safely inset 6px from outer
                // window edges so frameless resize borders stay active, stopping cleanly
                // before the right-edge sidebar width resize handle) as native Win32 HTCAPTION
                // window-drag surface — interactive buttons, rows & scrollbar are excluded below!
                let drag_r = Rect::from_min_max(
                    Pos2::new(panel_r.left() + 6.0, panel_r.top() + 6.0),
                    Pos2::new(
                        (glass_r.right() - 4.0).max(panel_r.left() + 6.0),
                        (panel_r.bottom() - 6.0).max(panel_r.top() + 6.0),
                    ),
                );
                if drag_r.is_positive() {
                    drag_zones.drag_rects.push(to_phys(drag_r));
                }

                let inner = Rect::from_min_max(
                    Pos2::new(glass_r.left() + 10.0, glass_r.top() + 8.0),
                    Pos2::new(
                        (glass_r.right() - 6.0).max(glass_r.left() + 60.0),
                        (glass_r.bottom() - 8.0).max(glass_r.top() + 40.0),
                    ),
                );
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(inner)
                        .layout(Layout::top_down(Align::Min)),
                );
                child.set_clip_rect(inner.intersect(panel_r));
                let ui = &mut child;

                // Header Row: Traffic Lights + Draggable Empty Gap + [◫] Sidebar Collapse
                ui.horizontal(|ui| {
                    ui.set_height(28.0);
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if sb_open {
                        ui.add_space(4.0);
                        self.sidebar_drew_tl = true;
                        let tl = theme::draw_macos_traffic_lights(
                            ui,
                            Id::new("sb_tl"),
                            t.dark,
                            win_focused,
                            28.0,
                        );
                        if tl.close_clicked {
                            close_clicked = true;
                        }
                        drag_zones.exclude_rects.push(to_phys(tl.rect.expand(2.0)));

                        let gap_w = (ui.available_width() - 30.0).max(0.0);
                        if gap_w > 0.0 {
                            ui.allocate_space(Vec2::new(gap_w, 28.0));
                        }
                        let (sb_r, sb_resp) =
                            ui.allocate_exact_size(Vec2::splat(28.0), egui::Sense::click());
                        drag_zones.exclude_rects.push(to_phys(sb_r));
                        if sb_resp.hovered() {
                            theme::paint_squircle_filled(ui.painter(), sb_r, 7.0, hov_fill);
                        }
                        theme::draw_sf(
                            ui.painter(),
                            SfSymbol::SidebarLeft,
                            sb_r,
                            17.0,
                            if sb_resp.hovered() { t.text } else { mono_ic },
                        );
                        if sb_resp.clicked() {
                            if narrow {
                                self.sidebar_narrow_override = false;
                            } else {
                                self.cfg.sidebar_open = false;
                                self.mark_cfg_dirty();
                            }
                        }
                    }
                });
                ui.add_space(8.0);

                // macOS Tahoe 2-Tab Segmented Liquid Glass Switcher: `Music` | `Convert`
                let seg_w = (ui.available_width() - 4.0).max(64.0);
                let active_tab_idx = match self.active_tab {
                    MainTab::Music => 0,
                    MainTab::Convert => 1,
                };
                let (seg_r, clicked_tab) = theme::draw_segmented_glass_tabs(
                    ui,
                    Id::new("sb_main_tabs"),
                    &[
                        (SfSymbol::MusicNote, "Music"),
                        (SfSymbol::ArrowDownCircle, "Convert"),
                    ],
                    active_tab_idx,
                    None,
                    seg_w,
                    30.0,
                    t,
                );
                drag_zones.exclude_rects.push(to_phys(seg_r));
                if let Some(idx) = clicked_tab {
                    self.active_tab = if idx == 0 {
                        MainTab::Music
                    } else {
                        MainTab::Convert
                    };
                }
                ui.add_space(10.0);

                // Scrollable sidebar body
                let sb_id = Id::new("os_sb_scroll");
                let mut scroll_excl_rects: Vec<Rect> = Vec::new();
                let sc = egui::ScrollArea::vertical()
                    .id_salt(sb_id)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        let row_w = (ui.available_width() - 16.0).max(96.0);

                        // Section: Libraries / Pinned Folders (with OpenExplorer 1:1 drag-to-reorder!)
                        let lib_hdr_resp = ui.label(
                            RichText::new("LIBRARIES")
                                .size(10.5)
                                .strong()
                                .color(t.secondary),
                        );
                        ui.add_space(2.0);

                        let mut bm_row_rects: Vec<(usize, Rect)> =
                            Vec::with_capacity(self.cfg.pinned_folders.len());
                        let bm_drag_active_before =
                            self.bookmark_drag.is_some_and(|(_, _, act)| act);

                        for (idx, p) in self.cfg.pinned_folders.iter().enumerate() {
                            let active = self.active_tab == MainTab::Music
                                && downloader::same_dir_ci(p, &self.cur_dir);
                            let name = p
                                .file_name()
                                .and_then(|s| s.to_str())
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| p.to_str().unwrap_or("Folder"));
                            let (r, resp) = ui.allocate_exact_size(
                                Vec2::new(row_w, 27.0),
                                egui::Sense::click(),
                            );
                            scroll_excl_rects.push(r);
                            bm_row_rects.push((idx, r));
                            self.drop_targets.push((r, p.clone(), name.to_string()));
                            if active {
                                theme::paint_squircle_filled(ui.painter(), r, 7.0, act_fill);
                            } else if resp.hovered() && !bm_drag_active_before {
                                theme::paint_squircle_filled(ui.painter(), r, 7.0, hov_fill);
                            }
                            if let Some((d_idx, _, true)) = self.bookmark_drag {
                                if d_idx == idx {
                                    ui.painter().rect_stroke(
                                        r.shrink(0.5),
                                        CornerRadius::same(7),
                                        Stroke::new(1.2, t.accent.gamma_multiply(0.85)),
                                        StrokeKind::Middle,
                                    );
                                }
                            }
                            let ic_r = Rect::from_min_size(
                                Pos2::new(r.left() + 8.0, r.center().y - 8.0),
                                Vec2::splat(16.0),
                            );
                            let sym = if name.to_ascii_lowercase().contains("beat")
                                || name.to_ascii_lowercase().contains("music")
                            {
                                SfSymbol::MusicNote
                            } else if name.to_ascii_lowercase().contains("download") {
                                SfSymbol::ArrowDownCircle
                            } else {
                                SfSymbol::Folder
                            };
                            theme::draw_sf(
                                ui.painter(),
                                sym,
                                ic_r,
                                15.5,
                                if active { act_fg } else { mono_ic },
                            );

                            let tr = Rect::from_min_max(
                                Pos2::new(ic_r.right() + 7.0, r.top()),
                                Pos2::new(r.right() - 6.0, r.bottom()),
                            );
                            paint_clipped_text(
                                ui.painter(),
                                tr,
                                name,
                                FontId::proportional(13.0),
                                if active { act_fg } else { t.text },
                                Align::Min,
                            );

                            // Arm pinned-folder drag-to-reorder on press inside row
                            if !has_modal
                                && !self.resizing_sidebar
                                && self.bookmark_drag.is_none()
                                && self.pending_drag.is_none()
                            {
                                if let Some(press_pos) = ctx.input(|i| {
                                    if i.pointer.primary_pressed() {
                                        i.pointer.interact_pos()
                                    } else {
                                        None
                                    }
                                }) {
                                    if r.contains(press_pos) {
                                        self.bookmark_drag = Some((idx, press_pos, false));
                                    }
                                }
                            }

                            if resp.clicked() && !bm_drag_active_before {
                                self.active_tab = MainTab::Music;
                                self.focus_region = FocusRegion::Explorer;
                                nav_dir = Some(p.clone());
                            }
                            theme::glass_context_menu(&resp, |ui| {
                                if ui.button("Open in OpenExplorer").clicked() {
                                    open_in_oe = Some(p.clone());
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button("Unpin Folder").clicked() {
                                    unpin_idx = Some(idx);
                                    ui.close_menu();
                                }
                            });
                        }

                        // Track & paint OpenExplorer-style pinned folder drag-to-reorder indicator
                        if let Some((from_idx, origin, ref mut active)) = self.bookmark_drag {
                            let (down, cur_pos) = ctx.input(|i| {
                                (
                                    i.pointer.primary_down(),
                                    i.pointer.interact_pos().or(i.pointer.hover_pos()),
                                )
                            });
                            if let Some(p) = cur_pos {
                                if !*active && p.distance(origin) >= 6.0 {
                                    *active = true;
                                }
                            }
                            if *active {
                                ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                                if let Some(p) = cur_pos {
                                    let mut target_slot = bm_row_rects.len();
                                    let mut line_y = bm_row_rects
                                        .last()
                                        .map(|(_, r)| r.bottom())
                                        .unwrap_or(lib_hdr_resp.rect.bottom());
                                    let mut line_x0 = lib_hdr_resp.rect.left() + 6.0;
                                    let mut line_x1 = lib_hdr_resp.rect.left() + row_w - 6.0;
                                    for (pos_i, &(_, r)) in bm_row_rects.iter().enumerate() {
                                        line_x0 = r.left() + 8.0;
                                        line_x1 = r.right() - 6.0;
                                        if p.y < r.center().y {
                                            target_slot = pos_i;
                                            line_y = r.top();
                                            break;
                                        }
                                    }
                                    if down {
                                        let pt = ui.painter();
                                        pt.line_segment(
                                            [Pos2::new(line_x0, line_y), Pos2::new(line_x1, line_y)],
                                            Stroke::new(2.0, t.accent),
                                        );
                                        pt.circle_filled(Pos2::new(line_x0, line_y), 3.0, t.accent);
                                    } else {
                                        let dst_idx = if target_slot < bm_row_rects.len() {
                                            bm_row_rects[target_slot].0
                                        } else {
                                            self.cfg.pinned_folders.len()
                                        };
                                        bm_reorder = Some((from_idx, dst_idx));
                                        self.bookmark_drag = None;
                                    }
                                } else if !down {
                                    self.bookmark_drag = None;
                                }
                            } else if !down {
                                self.bookmark_drag = None;
                            }
                        }

                        // Section: Subfolders (virtualized with ScrollArea::show_rows for large folders!)
                        if !self.subdirs.is_empty() {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new("SUBFOLDERS")
                                    .size(10.5)
                                    .strong()
                                    .color(t.secondary),
                            );
                            ui.add_space(2.0);
                            let sub_row_h = 25.0f32;
                            let sub_count = self.subdirs.len();
                            let sub_max_h = (sub_count as f32 * (sub_row_h + 2.0))
                                .min((panel_r.height() * 0.45).max(160.0));
                            egui::ScrollArea::vertical()
                                .id_salt("os_sb_subdirs_scroll")
                                .max_height(sub_max_h)
                                .scroll_bar_visibility(
                                    egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                                )
                                .auto_shrink([false, true])
                                .show_rows(ui, sub_row_h, sub_count, |ui, range| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    for sub_i in range {
                                        let sub = &self.subdirs[sub_i];
                                        let (r, resp) = ui.allocate_exact_size(
                                            Vec2::new(row_w, sub_row_h),
                                            egui::Sense::click(),
                                        );
                                        scroll_excl_rects.push(r);
                                        self.drop_targets
                                            .push((r, sub.path.clone(), sub.name.clone()));
                                        if resp.hovered() {
                                            theme::paint_squircle_filled(
                                                ui.painter(),
                                                r,
                                                6.5,
                                                hov_fill,
                                            );
                                        }
                                        let ic_r = Rect::from_min_size(
                                            Pos2::new(r.left() + 8.0, r.center().y - 7.5),
                                            Vec2::splat(15.0),
                                        );
                                        theme::draw_sf(
                                            ui.painter(),
                                            SfSymbol::Folder,
                                            ic_r,
                                            15.0,
                                            mono_ic.gamma_multiply(0.85),
                                        );
                                        let tr = Rect::from_min_max(
                                            Pos2::new(ic_r.right() + 7.0, r.top()),
                                            Pos2::new(r.right() - 6.0, r.bottom()),
                                        );
                                        paint_clipped_text(
                                            ui.painter(),
                                            tr,
                                            &sub.name,
                                            FontId::proportional(12.5),
                                            t.text,
                                            Align::Min,
                                        );
                                        if resp.clicked() {
                                            self.active_tab = MainTab::Music;
                                            self.focus_region = FocusRegion::Explorer;
                                            nav_dir = Some(sub.path.clone());
                                        }
                                        theme::glass_context_menu(&resp, |ui| {
                                            if ui.button("Pin to Libraries").clicked() {
                                                self.cfg.pin_folder(&sub.path);
                                                ui.close_menu();
                                            }
                                            if ui.button("Open in OpenExplorer").clicked() {
                                                open_in_oe = Some(sub.path.clone());
                                                ui.close_menu();
                                            }
                                        });
                                    }
                                });
                        }

                        // Section: Drives
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new("DRIVES")
                                .size(10.5)
                                .strong()
                                .color(t.secondary),
                        );
                        ui.add_space(2.0);
                        for drv in &self.drives {
                            let lbl = drv.display().to_string();
                            let (r, resp) = ui.allocate_exact_size(
                                Vec2::new(row_w, 25.0),
                                egui::Sense::click(),
                            );
                            scroll_excl_rects.push(r);
                            self.drop_targets.push((r, drv.clone(), lbl.clone()));
                            if resp.hovered() {
                                theme::paint_squircle_filled(ui.painter(), r, 6.5, hov_fill);
                            }
                            let ic_r = Rect::from_min_size(
                                Pos2::new(r.left() + 8.0, r.center().y - 7.5),
                                Vec2::splat(15.0),
                            );
                            theme::draw_sf(
                                ui.painter(),
                                SfSymbol::InternalDrive,
                                ic_r,
                                15.0,
                                mono_ic.gamma_multiply(0.85),
                            );
                            ui.painter().text(
                                Pos2::new(ic_r.right() + 7.0, r.center().y),
                                Align2::LEFT_CENTER,
                                lbl,
                                FontId::proportional(12.5),
                                t.text,
                            );
                            if resp.clicked() {
                                self.active_tab = MainTab::Music;
                                self.focus_region = FocusRegion::Explorer;
                                nav_dir = Some(drv.clone());
                            }
                        }
                    });

                // Exclude ONLY visible portions of sidebar rows (keeps empty space below Drives draggable!)
                for rr in scroll_excl_rects {
                    let vis = rr.intersect(sc.inner_rect);
                    if vis.is_positive() {
                        drag_zones.exclude_rects.push(to_phys(vis));
                    }
                }
                // Exclude scrollbar hit strip ONLY when sidebar is actually scrollable
                if sc.content_size.y > sc.inner_rect.height() + 1.0 {
                    let sb_strip = Rect::from_min_max(
                        Pos2::new(
                            (sc.inner_rect.right() - 16.0).max(sc.inner_rect.left()),
                            sc.inner_rect.top(),
                        ),
                        sc.inner_rect.max,
                    );
                    drag_zones.exclude_rects.push(to_phys(sb_strip));
                }

                if !glass_on {
                    theme::paint_scroll_edge_fades(
                        ui.painter(),
                        sc.inner_rect,
                        t.surface,
                        sc.state.offset.y,
                        sc.content_size.y,
                    );
                }
                theme::paint_tahoe_scrollbar(
                    ui,
                    sc.inner_rect,
                    sc.content_size.y,
                    sc.state.offset.y,
                    sb_id,
                    true,
                );

                glass_r
            });

        // ── OpenExplorer 1:1 Smooth Sidebar Width Resize Handle (outside child clip!) ──
        let panel_r = panel_resp.response.rect;
        let glass_r = panel_resp.inner;
        let handle_r = Rect::from_min_max(
            Pos2::new(
                (glass_r.right() - 3.0).min(panel_r.right() - 5.0),
                panel_r.top() + 8.0,
            ),
            Pos2::new(panel_r.right() + 5.0, panel_r.bottom() - 8.0),
        );
        // CRITICAL: Exclude resize handle from Win32 HTCAPTION drag zones so OS never steals resize drags!
        drag_zones.exclude_rects.push(to_phys(handle_r));

        let (ptr_pos, prim_pressed, prim_down) = ctx.input(|i| {
            (
                i.pointer.interact_pos().or_else(|| i.pointer.hover_pos()),
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
            )
        });
        let over_edge = !has_modal
            && sb_open
            && self.bookmark_drag.is_none()
            && self.pending_drag.is_none()
            && ptr_pos.is_some_and(|p| handle_r.contains(p));
        if over_edge || self.resizing_sidebar {
            ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if over_edge && prim_pressed {
            self.resizing_sidebar = true;
        }
        if self.resizing_sidebar {
            if prim_down {
                if let Some(p) = ptr_pos {
                    let max_w = (screen_w * 0.40).clamp(165.0, 380.0);
                    self.cfg.sidebar_width = (p.x - panel_r.left()).clamp(165.0, max_w);
                    self.mark_cfg_dirty();
                }
            } else {
                self.resizing_sidebar = false;
                self.flush_cfg_if_dirty(true);
            }
        }
        let edge_active = ctx.animate_bool_with_time(
            Id::new("os_sb_edge_anim"),
            over_edge || self.resizing_sidebar,
            0.09,
        );
        if edge_active > 0.01 {
            let line_x = (glass_r.right() + 2.5).min(panel_r.right());
            let fg_painter = ctx.layer_painter(LayerId::new(
                Order::Foreground,
                Id::new("os_sb_divider_line"),
            ));
            fg_painter.line_segment(
                [
                    Pos2::new(line_x, glass_r.top() + 10.0),
                    Pos2::new(line_x, glass_r.bottom() - 10.0),
                ],
                Stroke::new(
                    1.5 + edge_active * 0.5,
                    t.accent.gamma_multiply(0.75 * edge_active),
                ),
            );
        }

        if close_clicked {
            self.request_close_or_tray(ctx);
            return;
        }
        if let Some((from_idx, dst_idx)) = bm_reorder {
            let len = self.cfg.pinned_folders.len();
            if from_idx < len {
                let target = if dst_idx > from_idx {
                    (dst_idx - 1).min(len - 1)
                } else {
                    dst_idx.min(len - 1)
                };
                if target != from_idx {
                    let item = self.cfg.pinned_folders.remove(from_idx);
                    self.cfg.pinned_folders.insert(target, item);
                    self.cfg.save();
                }
            }
        }
        if let Some(i) = unpin_idx {
            if i < self.cfg.pinned_folders.len() {
                self.cfg.pinned_folders.remove(i);
                self.mark_cfg_dirty();
            }
        }
        if let Some(p) = open_in_oe {
            reveal_in_open_explorer(&p, &self.cfg.open_explorer_path);
        }
        if let Some(d) = nav_dir {
            self.load_directory(d, true, ctx);
        }
    }

    fn render_collapsed_chrome_bar(
        &mut self,
        ui: &mut Ui,
        t: &TahoeTheme,
        win_focused: bool,
        drag_zones: &mut DragHitZones,
        to_phys: &impl Fn(Rect) -> [i32; 4],
    ) {
        let ctx = ui.ctx().clone();
        // Exact 0px alignment with sidebar floating glass header (`y=16..44`, center `30.0`).
        let (bar_r, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), egui::Sense::hover());
        drag_zones
            .drag_rects
            .push(to_phys(bar_r.shrink2(Vec2::new(0.0, 4.0))));
        let controls_r = Rect::from_min_max(
            Pos2::new(bar_r.left() + 10.0, bar_r.top() + 16.0),
            Pos2::new(
                (bar_r.right() - 10.0).max(bar_r.left() + 100.0),
                bar_r.top() + 44.0,
            ),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(controls_r)
                .layout(Layout::left_to_right(Align::Center)),
        );
        let tl = theme::draw_macos_traffic_lights(
            &mut child,
            Id::new("conv_tl"),
            t.dark,
            win_focused,
            28.0,
        );
        drag_zones.exclude_rects.push(to_phys(tl.rect.expand(2.0)));
        if tl.close_clicked {
            self.request_close_or_tray(&ctx);
        }
        child.add_space(6.0);
        let (sb_r, sb_resp) = child.allocate_exact_size(Vec2::splat(26.0), egui::Sense::click());
        drag_zones.exclude_rects.push(to_phys(sb_r));
        if sb_resp.hovered() {
            theme::paint_squircle_filled(child.painter(), sb_r, 6.5, t.foreground);
        }
        theme::draw_sf(child.painter(), SfSymbol::SidebarLeft, sb_r, 16.5, t.text);
        if sb_resp.clicked() {
            if ctx.screen_rect().width() < 680.0 {
                self.sidebar_narrow_override = true;
            } else {
                self.cfg.sidebar_open = true;
                self.mark_cfg_dirty();
            }
        }
    }

    /// Seamless macOS Tahoe Top Address & Navigation Bar — ALWAYS ABOVE the Track Title!
    /// Transparent/subtle on canvas (zero boxy gray rectangle!), borderless unless editing via Ctrl+L,
    /// hover pills on each breadcrumb segment, plus Back / Forward / Up + Pin Folder + Open Folder!
    fn render_address_bar(
        &mut self,
        ui: &mut Ui,
        t: &TahoeTheme,
        win_focused: bool,
        drag_zones: &mut DragHitZones,
        to_phys: &impl Fn(Rect) -> [i32; 4],
    ) {
        let ctx = ui.ctx().clone();
        let pad_x = 10.0;
        // Exact 0px vertical alignment with sidebar traffic lights & `[◫]` (`y=16..44`, center `30.0`).
        let bar_h = 46.0;
        let (outer_r, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), bar_h), egui::Sense::hover());
        drag_zones
            .drag_rects
            .push(to_phys(outer_r.shrink2(Vec2::new(0.0, 4.0))));

        let row_r = Rect::from_min_max(
            Pos2::new(outer_r.left() + pad_x, outer_r.top() + 18.0),
            Pos2::new(
                (outer_r.right() - pad_x).max(outer_r.left() + pad_x + 120.0),
                outer_r.top() + 42.0,
            ),
        );

        let mut nav_back = false;
        let mut nav_fwd = false;
        let mut nav_up = false;
        let mut nav_target: Option<PathBuf> = None;
        let mut close_clicked = false;
        let mut x = row_r.left();

        // When sidebar is collapsed, traffic lights + sidebar toggle live at top-left of this bar!
        if !self.sidebar_drew_tl {
            let controls_r = Rect::from_min_max(
                Pos2::new(x, outer_r.top() + 16.0),
                Pos2::new((x + 92.0).min(row_r.right()), outer_r.top() + 44.0),
            );
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(controls_r)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            let tl = theme::draw_macos_traffic_lights(
                &mut child,
                Id::new("top_addr_tl"),
                t.dark,
                win_focused,
                28.0,
            );
            if tl.close_clicked {
                close_clicked = true;
            }
            drag_zones.exclude_rects.push(to_phys(tl.rect.expand(2.0)));
            child.add_space(6.0);
            let (sb_r, sb_resp) =
                child.allocate_exact_size(Vec2::splat(26.0), egui::Sense::click());
            drag_zones.exclude_rects.push(to_phys(sb_r));
            if sb_resp.hovered() {
                theme::paint_squircle_filled(
                    child.painter(),
                    sb_r,
                    6.5,
                    t.foreground.gamma_multiply(0.65),
                );
            }
            theme::draw_sf(child.painter(), SfSymbol::SidebarLeft, sb_r, 16.0, t.text);
            if sb_resp.clicked() {
                if ctx.screen_rect().width() < 680.0 {
                    self.sidebar_narrow_override = true;
                } else {
                    self.cfg.sidebar_open = true;
                    self.mark_cfg_dirty();
                }
            }
            x = sb_r.right() + 8.0;
        }

        // 1. Back / Forward / Up crisp SF icons
        let btn_sz = 24.0;
        let nav_en_col = if t.dark {
            Color32::from_white_alpha(216)
        } else {
            Color32::from_black_alpha(200)
        };
        let nav_dis_col = if t.dark {
            Color32::from_white_alpha(86)
        } else {
            Color32::from_black_alpha(76)
        };
        let nav_specs = [
            (SfSymbol::ArrowLeft, "Back (Alt+Left)", !self.dir_history.is_empty(), 0),
            (
                SfSymbol::ArrowRight,
                "Forward (Alt+Right)",
                !self.dir_forward_history.is_empty(),
                1,
            ),
            (
                SfSymbol::ArrowUp,
                "Up One Level (Alt+Up)",
                self.cur_dir.parent().is_some(),
                2,
            ),
        ];
        for (sym, tip, enabled, which) in nav_specs {
            let br = Rect::from_min_size(Pos2::new(x, row_r.top()), Vec2::splat(btn_sz));
            let resp = ui.interact(br, Id::new(("addr_nav", which)), egui::Sense::click());
            drag_zones.exclude_rects.push(to_phys(br));
            if enabled && resp.hovered() {
                theme::paint_squircle_filled(
                    ui.painter(),
                    br,
                    6.5,
                    t.foreground.gamma_multiply(0.55),
                );
            }
            theme::draw_sf(
                ui.painter(),
                sym,
                br,
                14.5,
                if enabled { nav_en_col } else { nav_dis_col },
            );
            if enabled && resp.clicked() {
                self.focus_region = FocusRegion::Explorer;
                match which {
                    0 => nav_back = true,
                    1 => nav_fwd = true,
                    _ => nav_up = true,
                }
            }
            resp.on_hover_text(tip);
            x += btn_sz + 2.0;
        }

        // Right-side utility icons on the SAME top bar: Pin Current Folder + Open Folder…
        let right_tools_w = 54.0;
        let pin_r = Rect::from_min_size(
            Pos2::new(row_r.right() - right_tools_w, row_r.top()),
            Vec2::splat(btn_sz),
        );
        let open_r = Rect::from_min_size(
            Pos2::new(pin_r.right() + 4.0, row_r.top()),
            Vec2::splat(btn_sz),
        );
        let is_pinned = self
            .cfg
            .pinned_folders
            .iter()
            .any(|p| downloader::same_dir_ci(p, &self.cur_dir));
        let pin_resp = ui.interact(pin_r, Id::new("addr_pin_btn"), egui::Sense::click());
        drag_zones.exclude_rects.push(to_phys(pin_r));
        if pin_resp.hovered() {
            theme::paint_squircle_filled(
                ui.painter(),
                pin_r,
                6.5,
                t.foreground.gamma_multiply(0.55),
            );
        }
        theme::draw_sf(
            ui.painter(),
            if is_pinned {
                SfSymbol::BookmarkFill
            } else {
                SfSymbol::Bookmark
            },
            pin_r,
            14.5,
            if is_pinned { t.accent } else { nav_en_col },
        );
        if pin_resp.clicked() {
            if is_pinned {
                let cur = self.cur_dir.clone();
                self.cfg
                    .pinned_folders
                    .retain(|p| !downloader::same_dir_ci(p, &cur));
                self.mark_cfg_dirty();
                self.notify("Unpinned folder from sidebar.", false);
            } else {
                let cur = self.cur_dir.clone();
                self.cfg.pin_folder(&cur);
                self.notify("Pinned folder to sidebar.", false);
            }
        }
        pin_resp.on_hover_text(if is_pinned {
            "Unpin Current Folder"
        } else {
            "Pin Current Folder to Sidebar"
        });

        let open_resp = ui.interact(open_r, Id::new("addr_open_btn"), egui::Sense::click());
        drag_zones.exclude_rects.push(to_phys(open_r));
        if open_resp.hovered() {
            theme::paint_squircle_filled(
                ui.painter(),
                open_r,
                6.5,
                t.foreground.gamma_multiply(0.55),
            );
        }
        theme::draw_sf(ui.painter(), SfSymbol::Folder, open_r, 14.5, nav_en_col);
        if open_resp.clicked() {
            if let Some(p) =
                modals::pick_folder_dialog("Open Music Folder", Some(&self.cur_dir))
            {
                nav_target = Some(p);
            }
        }
        open_resp.on_hover_text("Open Folder…");

        // 2. Seamless Tahoe Breadcrumb Strip (completely transparent on canvas like OpenExplorer;
        // subtle surface + accent ring only while actively editing via Ctrl+L / click!)
        let pill_r = Rect::from_min_max(
            Pos2::new((x + 6.0).min(pin_r.left() - 32.0), row_r.top()),
            Pos2::new((pin_r.left() - 8.0).max(x + 32.0), row_r.bottom()),
        );
        drag_zones.exclude_rects.push(to_phys(pill_r));

        if self.address_editing {
            let edit_bg = if t.dark {
                Color32::from_rgba_premultiplied(36, 36, 40, 210)
            } else {
                Color32::from_rgba_premultiplied(255, 255, 255, 230)
            };
            theme::paint_squircle_filled(ui.painter(), pill_r, 7.5, edit_bg);
            theme::paint_squircle_stroke(
                ui.painter(),
                pill_r,
                7.5,
                Stroke::new(1.5, t.accent),
            );
        }

        if self.address_editing {
            let edit_r = pill_r.shrink2(Vec2::new(8.0, 2.0));
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(edit_r)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            let mut output = egui::TextEdit::singleline(&mut self.address_edit_text)
                .id(Id::new("os_addr_edit"))
                .frame(false)
                .font(FontId::proportional(12.5))
                .desired_width(edit_r.width())
                .show(&mut child);
            let eresp = output.response;
            theme::attach_text_edit_context_menu(&eresp, &mut self.address_edit_text, false);
            if self.address_focus_req {
                eresp.request_focus();
                let char_len = self.address_edit_text.chars().count();
                output.state.cursor.set_char_range(Some(
                    egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(char_len),
                    ),
                ));
                output.state.store(&ctx, eresp.id);
                self.address_focus_req = false;
            }
            let pressed_enter = child.input(|i| i.key_pressed(Key::Enter));
            let pressed_esc = child.input(|i| i.key_pressed(Key::Escape));
            if pressed_enter {
                let typed = self.address_edit_text.trim().trim_matches('"').to_string();
                let target = PathBuf::from(&typed);
                if target.is_dir() {
                    nav_target = Some(target);
                    self.address_editing = false;
                } else if target.is_file() && tags::is_media_file(&target) {
                    if let Some(par) = target.parent() {
                        self.load_directory(par.to_path_buf(), true, &ctx);
                    }
                    self.play_path(&target, &ctx);
                    self.address_editing = false;
                } else {
                    self.notify(format!("Folder not found: {typed}"), true);
                    self.address_editing = false;
                }
            } else if pressed_esc || (eresp.lost_focus() && !pressed_enter) {
                self.address_editing = false;
            }
        } else {
            let segs = build_path_segments(&self.cur_dir);
            let font = FontId::proportional(12.5);
            let sep_w = 13.0;
            let avail_w = (pill_r.width() - 14.0).max(40.0);

            let widths: Vec<f32> = segs
                .iter()
                .map(|(lbl, _)| {
                    ui.painter()
                        .layout_no_wrap(lbl.clone(), font.clone(), t.text)
                        .size()
                        .x
                        + 12.0
                })
                .collect();

            let mut start_idx = segs.len();
            let mut used = 0.0f32;
            let ellipsis_w = 24.0 + sep_w;
            for i in (0..segs.len()).rev() {
                let need = widths[i] + if start_idx < segs.len() { sep_w } else { 0.0 };
                let reserve = if i > 0 { ellipsis_w } else { 0.0 };
                if used + need + reserve <= avail_w || start_idx == segs.len() {
                    used += need;
                    start_idx = i;
                } else {
                    break;
                }
            }

            let bg_resp = ui.interact(pill_r, Id::new("os_addr_bg"), egui::Sense::click());
            let mut cx = pill_r.left() + 5.0;
            let mut seg_clicked = false;

            if start_idx > 0 {
                let el_r = Rect::from_min_size(
                    Pos2::new(cx, pill_r.top() + 1.5),
                    Vec2::new(22.0, pill_r.height() - 3.0),
                );
                let resp = ui.interact(el_r, Id::new("os_addr_el"), egui::Sense::click());
                if resp.hovered() {
                    theme::paint_squircle_filled(
                        ui.painter(),
                        el_r,
                        6.0,
                        t.foreground.gamma_multiply(0.70),
                    );
                }
                ui.painter().text(
                    el_r.center(),
                    Align2::CENTER_CENTER,
                    "…",
                    font.clone(),
                    t.secondary,
                );
                if resp.clicked() {
                    seg_clicked = true;
                    if start_idx >= 1 {
                        nav_target = Some(segs[start_idx - 1].1.clone());
                    }
                }
                cx = el_r.right();
                let ch_r = Rect::from_min_size(
                    Pos2::new(cx, pill_r.top()),
                    Vec2::new(sep_w, pill_r.height()),
                );
                theme::draw_sf(
                    ui.painter(),
                    SfSymbol::ChevronRight,
                    ch_r,
                    10.0,
                    t.secondary.gamma_multiply(0.70),
                );
                cx = ch_r.right();
            }

            for i in start_idx..segs.len() {
                let (ref lbl, ref full_p) = segs[i];
                let is_last = i + 1 == segs.len();
                let rem = (pill_r.right() - 5.0 - cx).max(20.0);
                let seg_w = widths[i].min(rem);
                let sr = Rect::from_min_size(
                    Pos2::new(cx, pill_r.top() + 1.5),
                    Vec2::new(seg_w, pill_r.height() - 3.0),
                );
                let resp = ui.interact(sr, Id::new(("os_addr_seg", i)), egui::Sense::click());
                if resp.hovered() {
                    theme::paint_squircle_filled(
                        ui.painter(),
                        sr,
                        6.0,
                        t.foreground.gamma_multiply(0.72),
                    );
                }
                paint_clipped_text(
                    ui.painter(),
                    sr.shrink2(Vec2::new(5.0, 0.0)),
                    lbl,
                    font.clone(),
                    if is_last || resp.hovered() {
                        t.text
                    } else {
                        t.secondary
                    },
                    Align::Min,
                );
                if resp.clicked() {
                    seg_clicked = true;
                    self.focus_region = FocusRegion::Explorer;
                    if !is_last {
                        nav_target = Some(full_p.clone());
                    } else {
                        self.address_editing = true;
                        self.address_edit_text = self.cur_dir.display().to_string();
                        self.address_focus_req = true;
                    }
                }
                cx = sr.right();
                if !is_last && cx + sep_w < pill_r.right() - 5.0 {
                    let ch_r = Rect::from_min_size(
                        Pos2::new(cx, pill_r.top()),
                        Vec2::new(sep_w, pill_r.height()),
                    );
                    theme::draw_sf(
                        ui.painter(),
                        SfSymbol::ChevronRight,
                        ch_r,
                        10.0,
                        t.secondary.gamma_multiply(0.70),
                    );
                    cx = ch_r.right();
                }
            }

            if bg_resp.clicked() && !seg_clicked {
                self.focus_region = FocusRegion::Explorer;
                self.address_editing = true;
                self.address_edit_text = self.cur_dir.display().to_string();
                self.address_focus_req = true;
            }
            bg_resp.on_hover_text("Click path or press Ctrl+L to type/paste a folder path");
        }

        if close_clicked {
            self.request_close_or_tray(&ctx);
            return;
        }
        if nav_back {
            self.navigate_back(&ctx);
        } else if nav_fwd {
            self.navigate_forward(&ctx);
        } else if nav_up {
            if let Some(par) = self.cur_dir.parent().map(Path::to_path_buf) {
                self.load_directory(par, true, &ctx);
            }
        } else if let Some(dest) = nav_target {
            self.load_directory(dest, true, &ctx);
        }
    }

    /// Clean Single-Line Track Title + Technical Readout (timestamp moved INSIDE the visualizer!).
    fn render_track_header(
        &mut self,
        ui: &mut Ui,
        t: &TahoeTheme,
        snap: &PlaybackSnapshot,
        drag_zones: &mut DragHitZones,
        to_phys: &impl Fn(Rect) -> [i32; 4],
    ) {
        let header_h = 36.0;
        let (hdr_r, resp) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), header_h), egui::Sense::click());
        if resp.clicked() {
            self.focus_region = FocusRegion::Playbar;
        }
        if self.effective_vis_pos == VisualizerPosition::Top {
            drag_zones
                .drag_rects
                .push(to_phys(hdr_r.shrink2(Vec2::new(0.0, 2.0))));
        }

        let left_x = hdr_r.left() + 12.0;
        let right_x = (hdr_r.right() - 12.0).max(left_x + 40.0);

        let (track_name, artist_album) = if let Some(ref p) = snap.path {
            let tg = self.active_track_tags(p);
            let title = if !tg.title.trim().is_empty() {
                tg.title.trim().to_string()
            } else {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("OpenSound")
                    .to_string()
            };
            let aa = match (tg.artist.trim().is_empty(), tg.album.trim().is_empty()) {
                (false, false) => format!("{} — {}", tg.artist.trim(), tg.album.trim()),
                (false, true) => tg.artist.trim().to_string(),
                _ => String::new(),
            };
            (title, aa)
        } else {
            (String::new(), String::new())
        };
        let tech_str = snap.tech.resonic_summary();
        let sub_str = match (artist_album.is_empty(), tech_str.is_empty()) {
            (false, false) => format!("{artist_album}  ·  {tech_str}"),
            (false, true) => artist_album,
            (true, false) => tech_str,
            (true, true) => self
                .cur_dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_else(|| self.cur_dir.to_str().unwrap_or(""))
                .to_string(),
        };

        let title_r = Rect::from_min_max(
            Pos2::new(left_x, hdr_r.top() + 2.0),
            Pos2::new(right_x, hdr_r.top() + 19.0),
        );
        let sub_r = Rect::from_min_max(
            Pos2::new(left_x, hdr_r.top() + 19.0),
            Pos2::new(right_x, hdr_r.bottom() - 1.0),
        );
        paint_clipped_text(
            ui.painter(),
            title_r,
            &track_name,
            FontId::proportional(13.0),
            t.text,
            Align::Min,
        );
        paint_clipped_text(
            ui.painter(),
            sub_r,
            &sub_str,
            FontId::proportional(11.0),
            t.secondary,
            Align::Min,
        );
    }

    fn render_visualizer_block(&mut self, ui: &mut Ui, t: &TahoeTheme, snap: &PlaybackSnapshot) {
        ui.add_space(2.0);
        let wf_opt = self.waveform.current();
        let outcome = visualizers::render_visualizer_and_meter(
            ui,
            &mut self.cfg,
            &mut self.vis,
            wf_opt.as_deref(),
            snap,
            t,
            self.focus_region == FocusRegion::Playbar,
            format_duration_tenths,
        );
        self.last_waveform_rect = outcome.wf_rect;
        if outcome.interacted {
            self.focus_region = FocusRegion::Playbar;
            ui.ctx().memory_mut(|m| {
                m.surrender_focus(Id::new("os_filter_edit"));
                m.surrender_focus(Id::new("os_addr_edit"));
            });
        }
        if let Some(secs) = outcome.seek_secs {
            self.audio.seek(secs);
        }
        if outcome.cfg_changed {
            self.mark_cfg_dirty();
        }
    }

    /// Decluttered, Authentic Apple macOS 26 Tahoe Liquid Glass Transport Bar:
    /// `[ |<  ▶  ■  >| ]`, `[ Auto | Loop | Shuffle ]` (+ optional `A-B` / `Mono` in Settings),
    /// sleek `Filter…` pill, linear Tahoe Volume Pill, and `[ Tag | ⚙ ]`.
    fn render_transport_bar(&mut self, ui: &mut Ui, t: &TahoeTheme, snap: &PlaybackSnapshot) {
        let canvas_bg = t.canvas_bg(self.cfg.liquid_glass, self.wallpaper_avg_srgb);
        ui.add_space(5.0);
        egui::Frame::new()
            .inner_margin(Margin::symmetric(10, 2))
            .show(ui, |ui| {
                self.render_transport_controls_inner(ui, t, snap, 820.0, "main", Some(canvas_bg));
            });
    }

    /// Reusable grouped macOS 26 Tahoe Liquid Glass transport strip shared cleanly by
    /// Top/Bottom visualizer modes and Big Cover Showcase mode.
    fn render_transport_controls_inner(
        &mut self,
        ui: &mut Ui,
        t: &TahoeTheme,
        snap: &PlaybackSnapshot,
        single_row_min_w: f32,
        id_salt: &str,
        solid_bg: Option<Color32>,
    ) {
        let ctx = ui.ctx().clone();
        let pane_w = ui.available_width();
        let single_row = pane_w >= single_row_min_w;

        let mut act_prev = false;
        let mut act_play_toggle = false;
        let mut act_stop = false;
        let mut act_next = false;
        let mut act_open_tag = false;
        let mut act_open_settings = false;
        let mut focused_playbar = false;

        let glass_on = self.cfg.liquid_glass;
        let glass_op = self.cfg.glass_opacity;
        let hov_chip = if t.dark {
            Color32::from_white_alpha(24)
        } else {
            Color32::from_black_alpha(16)
        };
        let sep_col = if t.dark {
            Color32::from_white_alpha(24)
        } else {
            Color32::from_black_alpha(20)
        };

        // Grouped Apple Liquid Glass Transport Capsule (`[ |<  ▶  ■  >| ]`) — matches footer pills 1:1!
        let paint_transport_buttons =
            |ui: &mut Ui,
             act_prev: &mut bool,
             act_play_toggle: &mut bool,
             act_stop: &mut bool,
             act_next: &mut bool,
             foc: &mut bool| {
                let pill_h = 30.0f32;
                let pill_w = 122.0f32;
                let (pr, _) = ui.allocate_exact_size(Vec2::new(pill_w, pill_h), egui::Sense::hover());
                let pill_params = match solid_bg {
                    Some(bg) => GlassDrawParams::pill_solid(pill_h * 0.5, t.dark, glass_op, t.surface, bg),
                    None => GlassDrawParams::pill(pill_h * 0.5, t.dark, glass_op, t.surface),
                };
                theme::paint_liquid_glass_panel(
                    ui.painter(),
                    pr,
                    pill_params,
                    t.border.gamma_multiply(0.80),
                    glass_on,
                );
                let mut g = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(pr.shrink2(Vec2::new(5.0, 2.0)))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                g.spacing_mut().item_spacing.x = 2.0;

                // Prev
                {
                    let (r, resp) = g.allocate_exact_size(Vec2::splat(26.0), egui::Sense::click());
                    if resp.hovered() {
                        g.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        g.painter().circle_filled(r.center(), 12.0, hov_chip);
                    }
                    theme::draw_sf(
                        g.painter(),
                        SfSymbol::BackwardEndFill,
                        r,
                        13.0,
                        if resp.hovered() { t.text } else { t.text.gamma_multiply(0.88) },
                    );
                    if resp.on_hover_text("Previous Track").clicked() {
                        *act_prev = true;
                        *foc = true;
                    }
                }

                // Play / Pause (clean circular Tahoe accent fill when playing, zero artifacts!)
                {
                    let (r, resp) = g.allocate_exact_size(Vec2::splat(26.0), egui::Sense::click());
                    if resp.hovered() {
                        g.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if snap.playing {
                        g.painter().circle_filled(
                            r.center(),
                            12.0,
                            if resp.hovered() { t.accent_hover } else { t.accent },
                        );
                    } else if resp.hovered() {
                        g.painter().circle_filled(r.center(), 12.0, hov_chip);
                    }
                    let play_sym = if snap.playing {
                        SfSymbol::PauseFill
                    } else {
                        SfSymbol::PlayFill
                    };
                    theme::draw_sf(
                        g.painter(),
                        play_sym,
                        r,
                        13.0,
                        if snap.playing {
                            Color32::WHITE
                        } else if resp.hovered() {
                            t.text
                        } else {
                            t.text.gamma_multiply(0.92)
                        },
                    );
                    if resp.on_hover_text("Play / Pause (Space)").clicked() {
                        *act_play_toggle = true;
                        *foc = true;
                    }
                }

                // Stop
                {
                    let (r, resp) = g.allocate_exact_size(Vec2::splat(26.0), egui::Sense::click());
                    if resp.hovered() {
                        g.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        g.painter().circle_filled(r.center(), 12.0, hov_chip);
                    }
                    let sq = Rect::from_center_size(r.center(), Vec2::splat(8.5));
                    theme::paint_squircle_filled(
                        g.painter(),
                        sq,
                        2.2,
                        if resp.hovered() { t.text } else { t.text.gamma_multiply(0.86) },
                    );
                    if resp.on_hover_text("Stop").clicked() {
                        *act_stop = true;
                        *foc = true;
                    }
                }

                // Next
                {
                    let (r, resp) = g.allocate_exact_size(Vec2::splat(26.0), egui::Sense::click());
                    if resp.hovered() {
                        g.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        g.painter().circle_filled(r.center(), 12.0, hov_chip);
                    }
                    let ic_r = Rect::from_center_size(r.center(), Vec2::splat(13.0));
                    crate::sf_svg::paint_sf_rotated(
                        g.painter(),
                        SfSymbol::BackwardEndFill,
                        ic_r,
                        if resp.hovered() { t.text } else { t.text.gamma_multiply(0.88) },
                        std::f32::consts::PI,
                    );
                    if resp.on_hover_text("Next Track").clicked() {
                        *act_next = true;
                        *foc = true;
                    }
                }
            };

        // Grouped Apple Liquid Glass Mode Capsule (`[ Loop  Shuffle ]`, plus opt-in `A-B` / `Mono`;
        // Auto-Advance stays enabled by default & configurable in Preferences → Playback!)
        let paint_mode_pills = |ui: &mut Ui, app: &mut Self| {
            let show_ab = app.cfg.show_ab_loop_button;
            let show_mono = app.cfg.show_mono_button;
            let ab_active = snap.loop_a.is_some();
            let ab_lbl = match (snap.loop_a, snap.loop_b) {
                (Some(_), Some(_)) => "A-B✓",
                (Some(_), None) => "A-…",
                _ => "A-B",
            };
            let mut segs: Vec<(&str, f32, bool, &str, u8)> = vec![
                ("Loop", 46.0, app.cfg.loop_track, "Loop Current Track", 1),
                (
                    "Shuffle",
                    56.0,
                    app.cfg.shuffle,
                    "Shuffle Queue (non-repeating across playlist, tray & media keys)",
                    4,
                ),
            ];
            if show_ab {
                segs.push((
                    ab_lbl,
                    44.0,
                    ab_active,
                    "A-B Loop (click to set A → set B → clear)",
                    2,
                ));
            }
            if show_mono {
                segs.push(("Mono", 46.0, app.cfg.mono, "Mono Sum Check", 3));
            }
            let pill_h = 30.0f32;
            let sum_w: f32 = segs.iter().map(|s| s.1).sum();
            let pill_w = sum_w + (segs.len().saturating_sub(1)) as f32 * 4.0 + 10.0;
            let (pr, _) = ui.allocate_exact_size(Vec2::new(pill_w, pill_h), egui::Sense::hover());
            let pill_params = match solid_bg {
                Some(bg) => GlassDrawParams::pill_solid(pill_h * 0.5, t.dark, glass_op, t.surface, bg),
                None => GlassDrawParams::pill(pill_h * 0.5, t.dark, glass_op, t.surface),
            };
            theme::paint_liquid_glass_panel(
                ui.painter(),
                pr,
                pill_params,
                t.border.gamma_multiply(0.80),
                glass_on,
            );

            let mut g = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(pr.shrink2(Vec2::new(5.0, 3.0)))
                    .layout(Layout::left_to_right(Align::Center)),
            );
            g.spacing_mut().item_spacing.x = 4.0;

            for (_idx, (lbl, seg_w, active, tip, code)) in segs.iter().enumerate() {
                let (sr, resp) =
                    g.allocate_exact_size(Vec2::new(*seg_w, 24.0), egui::Sense::click());
                if resp.hovered() {
                    g.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if *active {
                    let act_bg = if t.dark {
                        Color32::from_rgba_unmultiplied(
                            t.accent.r(),
                            t.accent.g(),
                            t.accent.b(),
                            if resp.hovered() { 82 } else { 62 },
                        )
                    } else {
                        Color32::from_rgba_unmultiplied(
                            t.accent.r(),
                            t.accent.g(),
                            t.accent.b(),
                            if resp.hovered() { 52 } else { 38 },
                        )
                    };
                    g.painter().rect_filled(sr, CornerRadius::same(12), act_bg);
                } else if resp.hovered() {
                    g.painter().rect_filled(sr, CornerRadius::same(12), hov_chip);
                }
                let txt_col = if *active {
                    if t.dark {
                        Color32::from_rgb(0x6C, 0xB8, 0xFF)
                    } else {
                        t.accent
                    }
                } else if resp.hovered() {
                    t.text
                } else {
                    t.secondary
                };
                g.painter().text(
                    sr.center(),
                    Align2::CENTER_CENTER,
                    *lbl,
                    FontId::proportional(11.5),
                    txt_col,
                );
                if resp.on_hover_text(*tip).clicked() {
                    match *code {
                        0 => {
                            app.cfg.auto_advance = !app.cfg.auto_advance;
                            app.audio.set_auto_advance(app.cfg.auto_advance);
                            app.mark_cfg_dirty();
                        }
                        1 => {
                            app.cfg.loop_track = !app.cfg.loop_track;
                            app.audio.set_loop_track(app.cfg.loop_track);
                            app.mark_cfg_dirty();
                        }
                        4 => {
                            app.cfg.shuffle = !app.cfg.shuffle;
                            app.audio.set_shuffle(app.cfg.shuffle);
                            app.mark_cfg_dirty();
                        }
                        2 => match (snap.loop_a, snap.loop_b) {
                            (None, _) => app.audio.set_loop_a(Some(snap.position_secs)),
                            (Some(a), None) if snap.position_secs > a + 0.1 => {
                                app.audio.set_loop_b(Some(snap.position_secs));
                            }
                            _ => app.audio.clear_ab_loop(),
                        },
                        _ => {
                            app.cfg.mono = !app.cfg.mono;
                            app.audio.set_mono(app.cfg.mono);
                            app.mark_cfg_dirty();
                        }
                    }
                }
            }
        };

        // Grouped right-side utility capsule (`[ Tag | Settings ]`) matching the footer pills 1:1!
        let paint_right_tools_pill = |ui: &mut Ui, act_tag: &mut bool, act_set: &mut bool| {
            let pill_h = 30.0f32;
            let pill_w = 64.0f32;
            let (pr, _) = ui.allocate_exact_size(Vec2::new(pill_w, pill_h), egui::Sense::hover());
            let pill_params = match solid_bg {
                Some(bg) => GlassDrawParams::pill_solid(pill_h * 0.5, t.dark, glass_op, t.surface, bg),
                None => GlassDrawParams::pill(pill_h * 0.5, t.dark, glass_op, t.surface),
            };
            theme::paint_liquid_glass_panel(
                ui.painter(),
                pr,
                pill_params,
                t.border.gamma_multiply(0.80),
                glass_on,
            );
            let mut g = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(pr.shrink2(Vec2::new(4.0, 2.0)))
                    .layout(Layout::left_to_right(Align::Center)),
            );
            g.spacing_mut().item_spacing.x = 4.0;
            let (tr, tresp) = g.allocate_exact_size(Vec2::splat(26.0), egui::Sense::click());
            if tresp.hovered() {
                g.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                g.painter().circle_filled(tr.center(), 12.0, hov_chip);
            }
            theme::draw_sf(
                g.painter(),
                SfSymbol::SliderHorizontal3,
                tr,
                13.5,
                if tresp.hovered() { t.text } else { t.text.gamma_multiply(0.88) },
            );
            if tresp.on_hover_text("Tag Editor & Online Cover Lookup (Ctrl+T)").clicked() {
                *act_tag = true;
            }

            let sep_x = tr.right() + 2.0;
            g.painter().line_segment(
                [Pos2::new(sep_x, pr.top() + 8.0), Pos2::new(sep_x, pr.bottom() - 8.0)],
                Stroke::new(1.0, sep_col),
            );

            let (sr, sresp) = g.allocate_exact_size(Vec2::splat(26.0), egui::Sense::click());
            if sresp.hovered() {
                g.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                g.painter().circle_filled(sr.center(), 12.0, hov_chip);
            }
            theme::draw_sf(
                g.painter(),
                SfSymbol::Gearshape,
                sr,
                14.0,
                if sresp.hovered() { t.text } else { t.text.gamma_multiply(0.88) },
            );
            if sresp.on_hover_text("Preferences (Ctrl+,)").clicked() {
                *act_set = true;
            }
        };

        let paint_filter_pill = |ui: &mut Ui, app: &mut Self, filter_w: f32| {
            let safe_w = filter_w.max(78.0);
            let (fr, _) =
                ui.allocate_exact_size(Vec2::new(safe_w, 30.0), egui::Sense::hover());
            let f_focused = ctx.memory(|m| m.has_focus(Id::new("os_filter_edit")));
            let pill_params = match solid_bg {
                Some(bg) => GlassDrawParams::pill_solid(15.0, t.dark, glass_op, t.surface, bg),
                None => GlassDrawParams::pill(15.0, t.dark, glass_op, t.surface),
            };
            theme::paint_liquid_glass_panel(
                ui.painter(),
                fr,
                pill_params,
                t.border.gamma_multiply(0.80),
                glass_on,
            );
            if f_focused {
                ui.painter().rect_stroke(
                    fr.shrink(0.75),
                    CornerRadius::same(14),
                    Stroke::new(1.4, t.accent),
                    StrokeKind::Middle,
                );
            }
            let mag_r = Rect::from_min_size(
                Pos2::new(fr.left() + 8.0, fr.center().y - 6.0),
                Vec2::splat(12.0),
            );
            theme::draw_sf(
                ui.painter(),
                SfSymbol::MagnifyingGlass,
                mag_r,
                12.0,
                t.secondary,
            );

            let clear_space = if app.filter_text.is_empty() { 8.0 } else { 22.0 };
            let edit_r = Rect::from_min_max(
                Pos2::new(mag_r.right() + 5.0, fr.top() + 3.0),
                Pos2::new(
                    (fr.right() - clear_space).max(mag_r.right() + 24.0),
                    fr.bottom() - 2.0,
                ),
            );
            let mut fchild = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(edit_r)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            let mut output = egui::TextEdit::singleline(&mut app.filter_text)
                .id(Id::new("os_filter_edit"))
                .frame(false)
                .desired_width(edit_r.width())
                .hint_text(RichText::new("Filter…").size(11.5).color(t.secondary))
                .show(&mut fchild);
            let resp = output.response;
            theme::attach_text_edit_context_menu(&resp, &mut app.filter_text, false);
            match app.focus_filter_req {
                FilterFocusReq::None => {}
                FilterFocusReq::SelectAll => {
                    resp.request_focus();
                    let char_len = app.filter_text.chars().count();
                    output.state.cursor.set_char_range(Some(
                        egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(char_len),
                        ),
                    ));
                    output.state.store(&ctx, resp.id);
                    app.focus_filter_req = FilterFocusReq::None;
                }
                FilterFocusReq::CursorEnd => {
                    resp.request_focus();
                    let char_len = app.filter_text.chars().count();
                    output.state.cursor.set_char_range(Some(
                        egui::text::CCursorRange::one(egui::text::CCursor::new(char_len)),
                    ));
                    output.state.store(&ctx, resp.id);
                    app.focus_filter_req = FilterFocusReq::None;
                }
            }
            if resp.has_focus() {
                let (esc, enter, down) = fchild.input(|i| {
                    (
                        i.key_pressed(Key::Escape),
                        i.key_pressed(Key::Enter),
                        i.key_pressed(Key::ArrowDown),
                    )
                });
                if esc {
                    app.filter_text.clear();
                    resp.surrender_focus();
                } else if enter || down {
                    resp.surrender_focus();
                    app.focus_region = FocusRegion::Explorer;
                    app.ensure_rows_cache();
                    if let Some(&first_idx) = app.cached_filtered_tracks.first() {
                        app.selected.clear();
                        app.selected_folders.clear();
                        app.selected.insert(first_idx);
                        app.anchor_row = Some(first_idx);
                        if enter {
                            if let Some(tr) = app.tracks.get(first_idx) {
                                let p = tr.path.clone();
                                app.play_path(&p, &ctx);
                            }
                        }
                    }
                }
            }
            if !app.filter_text.is_empty() {
                let clr_r = Rect::from_center_size(
                    Pos2::new(fr.right() - 12.0, fr.center().y),
                    Vec2::splat(15.0),
                );
                let clr_resp =
                    ui.interact(clr_r, Id::new("os_filter_clr"), egui::Sense::click());
                if clr_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                theme::draw_sf(
                    ui.painter(),
                    SfSymbol::Xmark,
                    clr_r,
                    9.5,
                    if clr_resp.hovered() {
                        t.text
                    } else {
                        t.secondary
                    },
                );
                if clr_resp.clicked() {
                    app.filter_text.clear();
                }
            }
        };

        if single_row {
            ui.horizontal(|ui| {
                ui.set_height(30.0);
                ui.spacing_mut().item_spacing.x = 5.0;

                paint_transport_buttons(
                    ui,
                    &mut act_prev,
                    &mut act_play_toggle,
                    &mut act_stop,
                    &mut act_next,
                    &mut focused_playbar,
                );
                ui.add_space(4.0);
                paint_mode_pills(ui, self);
                ui.add_space(6.0);

                let show_pct = pane_w >= single_row_min_w + 100.0;
                let vol_w = if show_pct { 150.0 } else { 108.0 };
                let right_reserve = vol_w + 76.0;
                let filter_w = (ui.available_width() - right_reserve).clamp(84.0, 240.0);
                paint_filter_pill(ui, self, filter_w);

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    paint_right_tools_pill(ui, &mut act_open_tag, &mut act_open_settings);

                    ui.add_space(2.0);
                    let vr = theme::draw_tahoe_volume_pill(
                        ui,
                        Id::new(("os_vol_pill_wide", id_salt)),
                        &mut self.cfg.volume,
                        &mut self.cfg.muted,
                        vol_w,
                        show_pct,
                        t,
                    );
                    if vr.volume_changed || vr.mute_toggled {
                        self.audio.set_volume(self.cfg.volume);
                        self.audio.set_muted(self.cfg.muted);
                        self.mark_cfg_dirty();
                        focused_playbar = true;
                    }
                    if vr.drag_stopped {
                        self.flush_cfg_if_dirty(true);
                    }
                });
            });
        } else {
            // Compact 2-row layout for narrow viewports
            ui.horizontal(|ui| {
                ui.set_height(30.0);
                ui.spacing_mut().item_spacing.x = 5.0;
                paint_transport_buttons(
                    ui,
                    &mut act_prev,
                    &mut act_play_toggle,
                    &mut act_stop,
                    &mut act_next,
                    &mut focused_playbar,
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    paint_right_tools_pill(ui, &mut act_open_tag, &mut act_open_settings);
                    let show_pct = pane_w >= 460.0;
                    let vol_w = (ui.available_width() - 8.0).clamp(80.0, 164.0);
                    let vr = theme::draw_tahoe_volume_pill(
                        ui,
                        Id::new(("os_vol_pill_compact", id_salt)),
                        &mut self.cfg.volume,
                        &mut self.cfg.muted,
                        vol_w,
                        show_pct,
                        t,
                    );
                    if vr.volume_changed || vr.mute_toggled {
                        self.audio.set_volume(self.cfg.volume);
                        self.audio.set_muted(self.cfg.muted);
                        self.mark_cfg_dirty();
                        focused_playbar = true;
                    }
                    if vr.drag_stopped {
                        self.flush_cfg_if_dirty(true);
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.set_height(30.0);
                ui.spacing_mut().item_spacing.x = 5.0;
                paint_mode_pills(ui, self);
                let filter_w = ui.available_width().max(78.0);
                paint_filter_pill(ui, self, filter_w);
            });
        }

        if focused_playbar {
            self.focus_region = FocusRegion::Playbar;
        }
        if act_prev {
            self.play_relative(-1, &ctx);
        }
        if act_play_toggle {
            if snap.path.is_some() {
                self.audio.toggle_play_pause();
            } else {
                self.play_relative(0, &ctx);
            }
        }
        if act_stop {
            self.audio.stop();
        }
        if act_next {
            self.play_relative(1, &ctx);
        }
        if act_open_tag {
            self.open_tag_editor(&ctx);
        }
        if act_open_settings {
            self.open_settings(SettingsTab::Appearance);
        }
    }

    /// Lush, spacious macOS 26 Tahoe Big Cover Now-Playing Showcase (non-compact!).
    /// Renders high-res Apple squircle cover art on the left, rich track title / artist / album /
    /// metadata chips / full-width sleek capsule scrubber with hover seek timestamp + timestamps /
    /// and grouped Liquid Glass transport controls on the right.
    fn render_big_cover_showcase(
        &mut self,
        ui: &mut Ui,
        t: &TahoeTheme,
        snap: &PlaybackSnapshot,
        drag_zones: &mut DragHitZones,
        to_phys: &impl Fn(Rect) -> [i32; 4],
    ) {
        let ctx = ui.ctx().clone();
        let pad_x = 10.0;
        let pane_w = (ui.available_width() - pad_x * 2.0).max(260.0);
        let wide_art = pane_w >= 680.0;
        let art_side = if wide_art { 168.0f32 } else { 128.0f32 };
        let right_col_w = (pane_w - 28.0 - art_side - 18.0).max(160.0);
        let two_row_transport = right_col_w < 610.0;
        let card_h = if two_row_transport { 216.0 } else { 196.0 };

        ui.add_space(2.0);
        let (slot_r, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), card_h + 6.0), egui::Sense::hover());
        let card_r = Rect::from_min_size(
            Pos2::new(slot_r.left() + pad_x, slot_r.top() + 2.0),
            Vec2::new(pane_w, card_h),
        );
        self.last_waveform_rect = card_r;
        drag_zones.exclude_rects.push(to_phys(card_r));

        // Translucent Tahoe Showcase card backdrop with crisp 1px specular rim
        let card_fill = if t.dark {
            Color32::from_rgba_unmultiplied(34, 34, 38, 172)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 198)
        };
        let card_border = if self.focus_region == FocusRegion::Playbar {
            t.accent.gamma_multiply(0.65)
        } else if t.dark {
            Color32::from_white_alpha(26)
        } else {
            Color32::from_black_alpha(20)
        };
        theme::paint_squircle_filled(ui.painter(), card_r, 16.0, card_fill);
        theme::paint_squircle_stroke(ui.painter(), card_r, 16.0, Stroke::new(1.0, card_border));

        let mut open_tags = false;
        let mut detect_bpm_target: Option<PathBuf> = None;

        // Background click focuses playbar; right-click opens layout & cover lookup menu
        let bg_resp = ui.interact(card_r, Id::new("os_big_cover_bg"), egui::Sense::click());
        if bg_resp.clicked() {
            self.focus_region = FocusRegion::Playbar;
        }
        let cur_path_opt = snap.path.clone();
        theme::glass_context_menu(&bg_resp, |ui| {
            ui.set_min_width(210.0);
            ui.label(
                RichText::new("Layout")
                    .size(11.0)
                    .strong()
                    .color(t.secondary),
            );
            for &pos in VisualizerPosition::ALL {
                let sel = self.cfg.visualizer_position == pos;
                let lbl = if sel {
                    format!("✓  {}", pos.label())
                } else {
                    format!("     {}", pos.label())
                };
                if ui.selectable_label(sel, lbl).clicked() {
                    self.cfg.visualizer_position = pos;
                    self.mark_cfg_dirty();
                    ui.close_menu();
                }
            }
            ui.separator();
            if ui.button("Lookup Cover / Edit Tags").clicked() {
                open_tags = true;
                ui.close_menu();
            }
            if let Some(ref p) = cur_path_opt {
                if ui.button("Detect BPM & Key").clicked() {
                    detect_bpm_target = Some(p.clone());
                    ui.close_menu();
                }
            }
        });

        let inner = card_r.shrink2(Vec2::new(14.0, 12.0));

        // 1. LEFT: Large Apple Continuous Squircle Cover Art with Ambient Shadow + Specular Rim
        let art_y = inner.center().y - art_side * 0.5;
        let art_r = Rect::from_min_size(Pos2::new(inner.left(), art_y), Vec2::splat(art_side));
        let art_rad = if wide_art { 15.0 } else { 12.0 };

        // Soft layered ambient shadow beneath cover art
        for (dy, expand, alpha) in [
            (6.0, 3.0, if t.dark { 48 } else { 22 }),
            (3.0, 1.0, if t.dark { 62 } else { 28 }),
            (1.0, 0.0, if t.dark { 44 } else { 18 }),
        ] {
            let sh_r = art_r.expand(expand).translate(Vec2::new(0.0, dy));
            theme::paint_squircle_filled(
                ui.painter(),
                sh_r,
                art_rad + expand * 0.5,
                Color32::from_black_alpha(alpha),
            );
        }

        let art_card_bg = if t.dark {
            Color32::from_rgba_unmultiplied(46, 46, 52, 210)
        } else {
            Color32::from_rgba_unmultiplied(234, 234, 240, 235)
        };
        theme::paint_squircle_filled(ui.painter(), art_r, art_rad, art_card_bg);

        if let Some(ref tex) = self.active_cover_tex {
            theme::paint_squircle_image(ui.painter(), art_r, art_rad, tex, Color32::WHITE);
        } else {
            theme::draw_sf(
                ui.painter(),
                SfSymbol::MusicNote,
                art_r,
                if wide_art { 56.0 } else { 42.0 },
                t.secondary.gamma_multiply(0.68),
            );
        }

        // Specular 1px rim around cover art
        let art_rim = if t.dark {
            Color32::from_white_alpha(48)
        } else {
            Color32::from_black_alpha(26)
        };
        theme::paint_squircle_stroke(ui.painter(), art_r, art_rad, Stroke::new(1.0, art_rim));

        let art_resp = ui.interact(art_r, Id::new("os_big_cover_art"), egui::Sense::click());
        if art_resp.hovered() {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            theme::paint_squircle_filled(
                ui.painter(),
                art_r,
                art_rad,
                if t.dark {
                    Color32::from_white_alpha(14)
                } else {
                    Color32::from_black_alpha(10)
                },
            );
        }
        let art_resp = art_resp.on_hover_text("Lookup Cover / Edit Tags (Ctrl+T)");
        if art_resp.clicked() {
            open_tags = true;
        }
        theme::glass_context_menu(&art_resp, |ui| {
            ui.set_min_width(200.0);
            if ui.button("Lookup Cover / Edit Tags").clicked() {
                open_tags = true;
                ui.close_menu();
            }
            if let Some(ref p) = cur_path_opt {
                if ui.button("Detect BPM & Key").clicked() {
                    detect_bpm_target = Some(p.clone());
                    ui.close_menu();
                }
            }
            ui.separator();
            for &pos in VisualizerPosition::ALL {
                let sel = self.cfg.visualizer_position == pos;
                let lbl = if sel {
                    format!("✓  {}", pos.label())
                } else {
                    format!("     {}", pos.label())
                };
                if ui.selectable_label(sel, lbl).clicked() {
                    self.cfg.visualizer_position = pos;
                    self.mark_cfg_dirty();
                    ui.close_menu();
                }
            }
        });

        // 2. RIGHT COLUMN: Title, Artist + Album, Metadata Chips, Full-Width Scrubber, Transport Bar
        let right_r = Rect::from_min_max(
            Pos2::new(art_r.right() + 18.0, inner.top()),
            inner.max,
        );

        let cur_tags = snap
            .path
            .as_deref()
            .map(|cp| self.active_track_tags(cp))
            .unwrap_or_default();

        let display_title = if !cur_tags.title.is_empty() {
            cur_tags.title.clone()
        } else {
            snap.path
                .as_ref()
                .and_then(|p| p.file_stem())
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string()
        };

        let mut cy = right_r.top() + 2.0;

        // Track Title (`20px`, crisp single-line ellipsized)
        let title_r = Rect::from_min_size(
            Pos2::new(right_r.left(), cy),
            Vec2::new(right_r.width(), 26.0),
        );
        paint_clipped_text(
            ui.painter(),
            title_r,
            &display_title,
            FontId::proportional(20.0),
            t.text,
            Align::Min,
        );
        cy += 27.0;

        // Artist (`14.5px`, accent/secondary) + ` · Album (Year)` if present
        let sub_r = Rect::from_min_size(
            Pos2::new(right_r.left(), cy),
            Vec2::new(right_r.width(), 20.0),
        );
        let artist_str = cur_tags.artist.trim();
        let album_part = {
            let alb = cur_tags.album.trim();
            let yr = cur_tags.year.trim();
            match (alb.is_empty(), yr.is_empty()) {
                (false, false) => format!("{alb} ({yr})"),
                (false, true) => alb.to_string(),
                (true, false) => yr.to_string(),
                (true, true) => String::new(),
            }
        };
        if !artist_str.is_empty() || !album_part.is_empty() {
            let mut sx = sub_r.left();
            if !artist_str.is_empty() {
                let art_font = FontId::proportional(14.5);
                let g = ui
                    .painter()
                    .layout_no_wrap(artist_str.to_string(), art_font.clone(), t.accent);
                let max_aw = if album_part.is_empty() {
                    sub_r.width()
                } else {
                    (sub_r.width() * 0.55).max(80.0).min(g.size().x + 2.0)
                };
                let ar_r = Rect::from_min_size(Pos2::new(sx, sub_r.top()), Vec2::new(max_aw, 20.0));
                paint_clipped_text(
                    ui.painter(),
                    ar_r,
                    artist_str,
                    art_font,
                    t.accent,
                    Align::Min,
                );
                sx = ar_r.right();
            }
            if !album_part.is_empty() && sx + 16.0 < sub_r.right() {
                let rest_str = if artist_str.is_empty() {
                    album_part
                } else {
                    format!("  ·  {album_part}")
                };
                let alb_r = Rect::from_min_max(Pos2::new(sx, sub_r.top()), sub_r.max);
                paint_clipped_text(
                    ui.painter(),
                    alb_r,
                    &rest_str,
                    FontId::proportional(14.0),
                    t.secondary,
                    Align::Min,
                );
            }
        } else {
            let fallback_sub = snap
                .path
                .as_ref()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .unwrap_or("Select a track or drop audio files");
            paint_clipped_text(
                ui.painter(),
                sub_r,
                fallback_sub,
                FontId::proportional(13.5),
                t.secondary,
                Align::Min,
            );
        }
        cy += 24.0;

        // Compact Metadata Chips (`BPM`, `Key`, `Genre`) + Technical Audio Readout
        let chips_r = Rect::from_min_size(
            Pos2::new(right_r.left(), cy),
            Vec2::new(right_r.width(), 20.0),
        );
        let mut cx_chip = chips_r.left();
        let chip_font = FontId::proportional(10.5);
        let chip_bg = if t.dark {
            Color32::from_white_alpha(20)
        } else {
            Color32::from_black_alpha(14)
        };
        let mut chip_texts: Vec<String> = Vec::with_capacity(3);
        if !cur_tags.bpm.trim().is_empty() {
            chip_texts.push(format!("{} BPM", cur_tags.bpm.trim()));
        }
        if !cur_tags.key.trim().is_empty() {
            chip_texts.push(cur_tags.key.trim().to_string());
        }
        if !cur_tags.genre.trim().is_empty() {
            chip_texts.push(cur_tags.genre.trim().to_string());
        }
        for label in &chip_texts {
            let g = ui
                .painter()
                .layout_no_wrap(label.clone(), chip_font.clone(), t.text);
            let cw = (g.size().x + 12.0).min((chips_r.right() - cx_chip).max(0.0));
            if cw < 24.0 {
                break;
            }
            let cr = Rect::from_min_size(Pos2::new(cx_chip, chips_r.top() + 1.0), Vec2::new(cw, 18.0));
            ui.painter().rect_filled(cr, CornerRadius::same(9), chip_bg);
            paint_clipped_text(
                ui.painter(),
                cr.shrink2(Vec2::new(5.0, 0.0)),
                label,
                chip_font.clone(),
                t.text.gamma_multiply(0.88),
                Align::Center,
            );
            cx_chip = cr.right() + 5.0;
        }
        let tech_str = snap.tech.resonic_summary();
        if !tech_str.is_empty() && cx_chip + 30.0 < chips_r.right() {
            let tech_r = Rect::from_min_max(
                Pos2::new(cx_chip + if chip_texts.is_empty() { 0.0 } else { 4.0 }, chips_r.top()),
                chips_r.max,
            );
            paint_clipped_text(
                ui.painter(),
                tech_r,
                &tech_str,
                FontId::proportional(11.0),
                t.secondary,
                Align::Min,
            );
        }
        cy += 26.0;

        // Full-Width Sleek Capsule Scrubber Bar (`7px` normal, `9px` hovered) + Elapsed/Total Timestamps
        let scrub_zone = Rect::from_min_size(
            Pos2::new(right_r.left(), cy),
            Vec2::new(right_r.width(), 30.0),
        );
        let scrub_resp = ui.interact(
            scrub_zone,
            Id::new("os_showcase_scrubber"),
            egui::Sense::click_and_drag(),
        );
        let scrub_hot = scrub_resp.hovered() || scrub_resp.dragged();
        if scrub_hot {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if (scrub_resp.clicked() || scrub_resp.dragged()) && snap.duration_secs > 0.0 {
            self.focus_region = FocusRegion::Playbar;
            if let Some(pos) = scrub_resp.interact_pointer_pos() {
                let f = ((pos.x - scrub_zone.left()) / scrub_zone.width().max(1.0)).clamp(0.0, 1.0);
                self.audio.seek(f as f64 * snap.duration_secs);
            }
        }

        let bar_h = if scrub_hot { 9.0 } else { 7.0 };
        let bar_cy = scrub_zone.top() + 8.0;
        let bar_r = Rect::from_min_max(
            Pos2::new(scrub_zone.left(), bar_cy - bar_h * 0.5),
            Pos2::new(scrub_zone.right(), bar_cy + bar_h * 0.5),
        );
        let bar_rad = CornerRadius::same((bar_h * 0.5).ceil() as u8);
        let (played_col, _, head_col) = visualizers::resolve_visualizer_colors(&self.cfg, t);
        let track_col = if t.dark {
            Color32::from_white_alpha(28)
        } else {
            Color32::from_black_alpha(22)
        };
        ui.painter().rect_filled(bar_r, bar_rad, track_col);

        let play_frac = if snap.duration_secs > 0.0 {
            (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        if play_frac > 0.001 {
            let fw = (bar_r.width() * play_frac).clamp(2.0, bar_r.width());
            let fill_r = Rect::from_min_size(bar_r.min, Vec2::new(fw, bar_h));
            ui.painter().rect_filled(fill_r, bar_rad, played_col);
        }
        if scrub_hot && snap.duration_secs > 0.0 {
            let knob_x = bar_r.left() + play_frac * bar_r.width();
            ui.painter()
                .circle_filled(Pos2::new(knob_x, bar_cy), bar_h * 0.72, head_col);
            if let Some(hpos) = scrub_resp.hover_pos() {
                let hf = ((hpos.x - bar_r.left()) / bar_r.width().max(1.0)).clamp(0.0, 1.0);
                let ts = format_duration_tenths(hf as f64 * snap.duration_secs);
                let tip_w = 50.0;
                let tip_x = (hpos.x - tip_w * 0.5)
                    .clamp(bar_r.left(), (bar_r.right() - tip_w).max(bar_r.left()));
                let tip_r = Rect::from_min_size(
                    Pos2::new(tip_x, bar_r.top() - 22.0),
                    Vec2::new(tip_w, 18.0),
                );
                theme::paint_squircle_filled(
                    ui.painter(),
                    tip_r,
                    5.0,
                    t.surface.gamma_multiply(0.95),
                );
                ui.painter().text(
                    tip_r.center(),
                    Align2::CENTER_CENTER,
                    ts,
                    FontId::monospace(10.0),
                    t.text,
                );
            }
        }

        // Crisp elapsed & total timestamps directly beneath left & right ends
        let ts_y = bar_r.bottom() + 9.0;
        ui.painter().text(
            Pos2::new(bar_r.left(), ts_y),
            Align2::LEFT_CENTER,
            format_duration_tenths(snap.position_secs),
            FontId::monospace(11.0),
            t.secondary,
        );
        ui.painter().text(
            Pos2::new(bar_r.right(), ts_y),
            Align2::RIGHT_CENTER,
            format_duration_tenths(snap.duration_secs),
            FontId::monospace(11.0),
            t.secondary,
        );

        // Grouped GPU Liquid Glass Transport Bar right underneath scrubber
        let transport_h = if two_row_transport { 66.0 } else { 32.0 };
        let transport_top = (right_r.bottom() - transport_h).max(scrub_zone.bottom() + 4.0);
        let transport_r = Rect::from_min_max(
            Pos2::new(right_r.left(), transport_top),
            right_r.max,
        );
        let mut tchild = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(transport_r)
                .layout(Layout::top_down(Align::Min)),
        );
        self.render_transport_controls_inner(&mut tchild, t, snap, 610.0, "showcase", None);

        if open_tags {
            self.open_tag_editor(&ctx);
        }
        if let Some(p) = detect_bpm_target {
            self.spawn_bg_analyze(vec![p], &ctx);
        }
    }

    /// Sleek macOS 26 Tahoe Liquid Glass Compact Floating Playbar Capsule (shown when Visualizer is Hidden!).
    /// Includes embedded cover art thumbnail, track title + tech subtitle, Prev/Play/Next,
    /// smooth capsule progress scrubber with inline `0:03 / 2:56`, Tahoe Volume Pill,
    /// and right-click context menu to switch back to Top / Bottom visualizer anytime!
    fn render_compact_playbar(&mut self, ui: &mut Ui, t: &TahoeTheme, snap: &PlaybackSnapshot) {
        let ctx = ui.ctx().clone();
        let card_r = compact_playbar_rect(self.main_pane_rect);
        self.last_waveform_rect = card_r;

        theme::paint_liquid_glass_panel(
            ui.painter(),
            card_r,
            GlassDrawParams::pill(16.0, t.dark, self.cfg.glass_opacity, t.surface),
            if self.focus_region == FocusRegion::Playbar {
                t.accent.gamma_multiply(0.75)
            } else {
                t.border
            },
            self.cfg.liquid_glass,
        );

        let bg_resp = ui.interact(card_r, Id::new("os_compact_playbar"), egui::Sense::click());
        if bg_resp.clicked() {
            self.focus_region = FocusRegion::Playbar;
        }
        theme::glass_context_menu(&bg_resp, |ui| {
            ui.set_min_width(220.0);
            ui.label(
                RichText::new("Visualizer Position")
                    .size(11.0)
                    .strong()
                    .color(t.secondary),
            );
            if self.auto_compact_active {
                ui.label(
                    RichText::new("Auto-compact (small window)")
                        .size(10.5)
                        .color(t.secondary.gamma_multiply(0.85)),
                );
            }
            for &pos in VisualizerPosition::ALL {
                let sel = self.cfg.visualizer_position == pos;
                let lbl = if sel {
                    format!("✓  {}", pos.label())
                } else {
                    format!("     {}", pos.label())
                };
                if ui.selectable_label(sel, lbl).clicked() {
                    self.cfg.visualizer_position = pos;
                    self.mark_cfg_dirty();
                    ui.close_menu();
                }
            }
            ui.separator();
            ui.label(
                RichText::new("Visualizer Style")
                    .size(11.0)
                    .strong()
                    .color(t.secondary),
            );
            for &p in VisualizerPreset::ALL {
                let sel = self.cfg.visualizer_stack.first() == Some(&p);
                let lbl = if sel {
                    format!("✓  {}", p.label())
                } else {
                    format!("     {}", p.label())
                };
                if ui.selectable_label(sel, lbl).clicked() {
                    self.cfg.set_primary_visualizer(p);
                    self.cfg.visualizer_position = VisualizerPosition::Top;
                    self.mark_cfg_dirty();
                    ui.close_menu();
                }
            }
        });

        let inner = card_r.shrink2(Vec2::new(10.0, 7.0));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
        );
        child.spacing_mut().item_spacing.x = if card_r.width() < 400.0 { 6.0 } else { 8.0 };

        // 1. Embedded cover art squircle thumbnail (collapses cleanly on ultra-narrow windows)
        if card_r.width() >= 360.0 {
            let (art_r, _) = child.allocate_exact_size(Vec2::splat(42.0), egui::Sense::hover());
            theme::paint_squircle_filled(
                child.painter(),
                art_r,
                9.0,
                if t.dark {
                    Color32::from_white_alpha(18)
                } else {
                    Color32::from_black_alpha(14)
                },
            );
            if let Some(ref tex) = self.active_cover_tex {
                theme::paint_squircle_image(
                    child.painter(),
                    art_r.shrink(0.5),
                    8.5,
                    tex,
                    Color32::WHITE,
                );
            } else {
                theme::draw_sf(
                    child.painter(),
                    SfSymbol::MusicNote,
                    art_r,
                    18.0,
                    t.secondary,
                );
            }
        }

        // 2. Track title + tech subtitle
        let min_title_w = if card_r.width() < 420.0 { 72.0 } else { 100.0 };
        let title_w = (card_r.width() * 0.24).clamp(min_title_w, 220.0);
        let (meta_r, _) =
            child.allocate_exact_size(Vec2::new(title_w, 40.0), egui::Sense::hover());
        let (track_name, sub) = if let Some(ref p) = snap.path {
            let tg = self.active_track_tags(p);
            let title = if !tg.title.trim().is_empty() {
                tg.title.trim().to_string()
            } else {
                p.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("OpenSound")
                    .to_string()
            };
            let tech = snap.tech.resonic_summary();
            let artist = tg.artist.trim();
            let s = match (artist.is_empty(), tech.is_empty()) {
                (false, false) => format!("{artist} · {tech}"),
                (false, true) => artist.to_string(),
                (true, false) => tech,
                (true, true) => String::new(),
            };
            (title, s)
        } else {
            (String::new(), String::new())
        };
        paint_clipped_text(
            child.painter(),
            Rect::from_min_max(meta_r.min, Pos2::new(meta_r.right(), meta_r.center().y)),
            &track_name,
            FontId::proportional(12.5),
            t.text,
            Align::Min,
        );
        paint_clipped_text(
            child.painter(),
            Rect::from_min_max(Pos2::new(meta_r.left(), meta_r.center().y), meta_r.max),
            &sub,
            FontId::proportional(10.5),
            t.secondary,
            Align::Min,
        );

        // 3. Prev / Play-Pause / Next glass controls
        let glass_on = self.cfg.liquid_glass;
        let glass_op = self.cfg.glass_opacity;
        if theme::draw_glass_icon_circle(
            &mut child,
            SfSymbol::BackwardEndFill,
            28.0,
            13.0,
            false,
            false,
            t,
            glass_on,
            glass_op,
        )
        .clicked()
        {
            self.focus_region = FocusRegion::Playbar;
            self.play_relative(-1, &ctx);
        }
        let play_sym = if snap.playing {
            SfSymbol::PauseFill
        } else {
            SfSymbol::PlayFill
        };
        if theme::draw_glass_icon_circle(
            &mut child,
            play_sym,
            30.0,
            14.0,
            snap.playing,
            snap.playing,
            t,
            glass_on,
            glass_op,
        )
        .clicked()
        {
            self.focus_region = FocusRegion::Playbar;
            if snap.path.is_some() {
                self.audio.toggle_play_pause();
            } else {
                self.play_relative(0, &ctx);
            }
        }
        {
            let (nr, nresp) = child.allocate_exact_size(Vec2::splat(28.0), egui::Sense::click());
            if nresp.hovered() {
                child.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            theme::paint_tahoe_glass_capsule(
                child.painter(),
                nr,
                nresp.hovered(),
                false,
                false,
                t,
                glass_on,
                glass_op,
            );
            crate::sf_svg::paint_sf_rotated(
                child.painter(),
                SfSymbol::BackwardEndFill,
                Rect::from_center_size(nr.center(), Vec2::splat(13.0)),
                t.text,
                std::f32::consts::PI,
            );
            if nresp.clicked() {
                self.focus_region = FocusRegion::Playbar;
                self.play_relative(1, &ctx);
            }
        }

        // 4. Smooth capsule progress scrubber with inline `0:03 / 2:56`
        let show_vol = card_r.width() >= 600.0;
        let vol_w = if card_r.width() >= 780.0 { 136.0 } else { 96.0 };
        let avail_scrub = (child.available_width() - if show_vol { vol_w + 14.0 } else { 4.0 }).max(0.0);
        if avail_scrub >= 34.0 {
            let (scrub_slot, scrub_resp) =
                child.allocate_exact_size(Vec2::new(avail_scrub, 34.0), egui::Sense::click_and_drag());
            let bar_r = Rect::from_min_max(
                Pos2::new(scrub_slot.left(), scrub_slot.center().y - 3.5),
                Pos2::new(scrub_slot.right(), scrub_slot.center().y + 3.5),
            );
            if (scrub_resp.clicked() || scrub_resp.dragged()) && snap.duration_secs > 0.0 {
                self.focus_region = FocusRegion::Playbar;
                if let Some(pos) = scrub_resp.interact_pointer_pos() {
                    let frac = ((pos.x - bar_r.left()) / bar_r.width().max(1.0)).clamp(0.0, 1.0);
                    self.audio.seek(frac as f64 * snap.duration_secs);
                }
            }
            let frac = if snap.duration_secs > 0.0 {
                (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            let (played_col, _, _) = visualizers::resolve_visualizer_colors(&self.cfg, t);
            child.painter().rect_filled(
                bar_r,
                CornerRadius::same(4),
                if t.dark {
                    Color32::from_white_alpha(24)
                } else {
                    Color32::from_black_alpha(22)
                },
            );
            if frac > 0.002 {
                let fw = (bar_r.width() * frac).max(6.0).min(bar_r.width());
                child.painter().rect_filled(
                    Rect::from_min_size(bar_r.min, Vec2::new(fw, bar_r.height())),
                    CornerRadius::same(4),
                    played_col,
                );
            }
            if avail_scrub >= 64.0 {
                // Inline compact timestamps below scrubber
                child.painter().text(
                    Pos2::new(bar_r.left(), bar_r.bottom() + 7.5),
                    Align2::LEFT_CENTER,
                    format_duration_short(snap.position_secs),
                    FontId::monospace(9.5),
                    t.secondary,
                );
                child.painter().text(
                    Pos2::new(bar_r.right(), bar_r.bottom() + 7.5),
                    Align2::RIGHT_CENTER,
                    format_duration_short(snap.duration_secs),
                    FontId::monospace(9.5),
                    t.secondary,
                );
            }
        }

        // 5. Right Tahoe Volume Pill
        if show_vol {
            let vr = theme::draw_tahoe_volume_pill(
                &mut child,
                Id::new("os_vol_pill_mini"),
                &mut self.cfg.volume,
                &mut self.cfg.muted,
                vol_w,
                card_r.width() >= 780.0,
                t,
            );
            if vr.volume_changed || vr.mute_toggled {
                self.audio.set_volume(self.cfg.volume);
                self.audio.set_muted(self.cfg.muted);
                self.mark_cfg_dirty();
            }
            if vr.drag_stopped {
                self.flush_cfg_if_dirty(true);
            }
        }
    }

    /// Responsive High-Density File List with:
    /// - Content Zoom (`cfg.content_zoom` scales row height `22..=44px`, fonts & icons ONLY!)
    /// - True OpenExplorer 1:1 Multi-Cursor Inline Batch Rename (`F2` / Right-Click -> Rename)
    /// - OpenExplorer Rubber-Band Selection Marquee (`draw_dashed_selection_rect`)
    /// - Fixed Folder single-click selection & zero stuck drags
    /// - Clean Right-Click menu (NO `(1)` suffix; keeps `"Detect BPM & Key"`)
    /// - `46px` bottom scroll edge fade + `46px` bottom spacer for floating glass footer pills!
    fn render_file_list(
        &mut self,
        ui: &mut Ui,
        t: &TahoeTheme,
        canvas_bg: Color32,
        snap: &PlaybackSnapshot,
        bottom_reserve_px: f32,
    ) {
        let ctx = ui.ctx().clone();
        self.ensure_rows_cache();
        let vis_tracks = std::mem::take(&mut self.cached_filtered_tracks);
        let rows = std::mem::take(&mut self.cached_visible_rows);
        let track_start_offset = self.cached_track_start_offset;
        let playing_path = snap.path.clone();

        let zoom = self.cfg.content_zoom.clamp(0.75, 1.60);
        let row_h = (25.0 * zoom).clamp(22.0, 44.0);
        let name_font_sz = (12.5 * zoom).clamp(10.5, 19.0);
        let meta_font_sz = (11.5 * zoom).clamp(9.5, 17.0);
        let icon_sz = (14.5 * zoom).clamp(12.0, 22.0);

        // Progressive responsive column widths
        let pad_x = 10.0;
        let total_w = (ui.available_width() - pad_x * 2.0 - 18.0).max(200.0);
        let show_size = total_w >= 480.0;
        let show_title_bpm = total_w >= 580.0;
        let show_artist = total_w >= 700.0;
        let show_modified = total_w >= 820.0;
        let show_album = total_w >= 980.0;

        let col_order = (34.0 * zoom.sqrt()).clamp(30.0, 44.0);
        let col_size = if show_size { 68.0 } else { 0.0 };
        let col_dur = 62.0;
        let editing_bpm_key = self.inline_rename.as_ref().is_some_and(|ir| {
            matches!(ir.active_field, InlineEditField::Bpm | InlineEditField::Key)
        });
        let col_bpm = if show_title_bpm {
            if editing_bpm_key { 108.0 } else { 78.0 }
        } else {
            0.0
        };
        let col_mod = if show_modified { 126.0 } else { 0.0 };
        let fixed_sum = col_order + col_size + col_dur + col_bpm + col_mod;
        let flex_w = (total_w - fixed_sum).max(100.0);

        // Track currently visible editable columns in exact Tab order (skipping hidden narrow columns!)
        let mut vis_edit_fields = vec![InlineEditField::FileName];
        if show_title_bpm {
            vis_edit_fields.push(InlineEditField::Title);
        }
        if show_artist {
            vis_edit_fields.push(InlineEditField::Artist);
        }
        if show_album {
            vis_edit_fields.push(InlineEditField::Album);
        }
        if show_title_bpm {
            vis_edit_fields.push(InlineEditField::Bpm);
            vis_edit_fields.push(InlineEditField::Key);
        }
        self.last_visible_edit_fields = vis_edit_fields;

        let (col_name, col_title, col_artist, col_album) =
            match (show_title_bpm, show_artist, show_album) {
                (true, true, true) => {
                    let n = (flex_w * 0.40).max(110.0);
                    let ti = (flex_w * 0.22).max(60.0);
                    let ar = (flex_w * 0.20).max(60.0);
                    let al = (flex_w - n - ti - ar).max(50.0);
                    (n, ti, ar, al)
                }
                (true, true, false) => {
                    let n = (flex_w * 0.48).max(110.0);
                    let ti = (flex_w * 0.27).max(60.0);
                    let ar = (flex_w - n - ti).max(60.0);
                    (n, ti, ar, 0.0)
                }
                (true, false, false) => {
                    let n = (flex_w * 0.64).max(100.0);
                    let ti = (flex_w - n).max(50.0);
                    (n, ti, 0.0, 0.0)
                }
                _ => (flex_w, 0.0, 0.0, 0.0),
            };

        // Column Header Strip
        ui.add_space(3.0);
        let (hdr_r, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), egui::Sense::hover());
        ui.painter().line_segment(
            [
                Pos2::new(hdr_r.left() + pad_x, hdr_r.bottom()),
                Pos2::new(hdr_r.right() - pad_x, hdr_r.bottom()),
            ],
            Stroke::new(1.0, t.border.gamma_multiply(0.70)),
        );

        let mut sort_clicked = None;
        {
            let mut x = hdr_r.left() + pad_x;
            let mut cols: Vec<(&str, f32, Option<SortCol>, Align)> = vec![
                ("#", col_order, None, Align::Center),
                ("File Name", col_name, Some(SortCol::FileName), Align::Min),
            ];
            if show_size {
                cols.push(("Size", col_size, Some(SortCol::Size), Align::Max));
            }
            cols.push(("Duration", col_dur, Some(SortCol::Duration), Align::Max));
            if show_title_bpm {
                cols.push(("Title", col_title, Some(SortCol::Title), Align::Min));
            }
            if show_artist {
                cols.push(("Artist", col_artist, Some(SortCol::Artist), Align::Min));
            }
            if show_album {
                cols.push(("Album", col_album, Some(SortCol::Album), Align::Min));
            }
            if show_title_bpm {
                cols.push(("BPM / Key", col_bpm, Some(SortCol::Bpm), Align::Max));
            }
            if show_modified {
                cols.push(("Modified", col_mod, Some(SortCol::Modified), Align::Max));
            }

            for (lbl, w, sc, align) in cols {
                let cr = Rect::from_min_size(Pos2::new(x, hdr_r.top()), Vec2::new(w, hdr_r.height()));
                let resp = ui.interact(cr, Id::new(("col_hdr", lbl)), egui::Sense::click());
                if resp.hovered() && sc.is_some() {
                    theme::paint_squircle_filled(
                        ui.painter(),
                        cr.shrink(1.0),
                        5.0,
                        t.foreground.gamma_multiply(0.45),
                    );
                }
                let text = if sc == Some(self.sort_col) {
                    format!("{lbl} {}", if self.sort_asc { "▲" } else { "▼" })
                } else {
                    lbl.to_string()
                };
                let inner_cr = match align {
                    Align::Max => {
                        Rect::from_min_max(cr.min, Pos2::new(cr.right() - 6.0, cr.bottom()))
                    }
                    Align::Center => cr,
                    Align::Min => {
                        let lpad = if lbl == "Title" { 10.0 } else { 5.0 };
                        Rect::from_min_max(Pos2::new(cr.left() + lpad, cr.top()), cr.max)
                    }
                };
                let active_inline_col = self.inline_rename.as_ref().is_some_and(|ir| match lbl {
                    "File Name" => ir.active_field == InlineEditField::FileName,
                    "Title" => ir.active_field == InlineEditField::Title,
                    "Artist" => ir.active_field == InlineEditField::Artist,
                    "Album" => ir.active_field == InlineEditField::Album,
                    "BPM / Key" => {
                        matches!(ir.active_field, InlineEditField::Bpm | InlineEditField::Key)
                    }
                    _ => false,
                });
                paint_clipped_text(
                    ui.painter(),
                    inner_cr,
                    &text,
                    FontId::proportional(11.5),
                    if active_inline_col {
                        t.accent
                    } else if sc == Some(self.sort_col) {
                        t.text
                    } else {
                        t.secondary
                    },
                    align,
                );
                if resp.clicked() {
                    sort_clicked = sc;
                }
                x += w;
            }
        }
        if let Some(sc) = sort_clicked {
            if self.sort_col == sc {
                self.sort_asc = !self.sort_asc;
            } else {
                self.sort_col = sc;
                self.sort_asc = true;
            }
            self.sort_tracks();
            self.sync_audio_playlist();
        }

        // Scrollable High-Density Virtualized Rows + 46px bottom spacer for floating glass footer pills!
        let min_list_h = if bottom_reserve_px > 0.0 { 28.0 } else { 80.0 };
        let list_h = (ui.available_height() - bottom_reserve_px).max(min_list_h);
        let sb_id = Id::new("os_tracks_scroll");
        let mut play_target: Option<PathBuf> = None;
        let mut nav_folder: Option<PathBuf> = None;
        let mut pin_folder: Option<PathBuf> = None;
        let mut open_tags = false;
        let mut open_ren = false;
        let mut trigger_inline_ren = false;
        let mut inline_clicked_item: Option<(usize, InlineEditField, Option<usize>)> = None;
        let mut commit_inline_outside = false;
        let mut reveal_path: Option<PathBuf> = None;
        let mut detect_bpm_paths: Option<Vec<PathBuf>> = None;
        let mut quick_export: Option<(Vec<PathBuf>, ConvertFormat)> = None;
        let mut open_converter_with: Option<Vec<PathBuf>> = None;
        let mut start_drag: Option<(Pos2, Vec<PathBuf>, f32)> = None;
        let mut row_drop_targets: Vec<(Rect, PathBuf, String)> = Vec::new();
        let mut ctx_copy_cut: Option<bool> = None;
        let mut ctx_copy_paths = false;
        let mut rendered_hit_rects: Vec<(Rect, Option<usize>, Option<PathBuf>)> = Vec::new();

        let modal_open = !matches!(self.modal, ActiveModal::None);
        let drag_active = !modal_open
            && self
                .pending_drag
                .as_ref()
                .is_some_and(|d| d.dragging_internal);
        let can_arm_drag = !modal_open
            && self.pending_drag.is_none()
            && self.marquee_origin.is_none()
            && self.inline_rename.is_none();
        let (primary_pressed, primary_down, ptr_pos, mods) = if modal_open {
            (false, false, None, egui::Modifiers::NONE)
        } else {
            ui.input(|i| {
                (
                    i.pointer.primary_pressed(),
                    i.pointer.primary_down(),
                    i.pointer.interact_pos().or(i.pointer.hover_pos()),
                    i.modifiers,
                )
            })
        };
        let inline_click_pos = if self.inline_rename.is_some() && primary_pressed {
            ptr_pos
        } else {
            None
        };
        let mut clicked_inside_inline_field = false;

        // Add 2 extra virtual rows (~48px) at bottom so final rows scroll cleanly above floating glass pills!
        let spacer_rows = ((48.0 / row_h).ceil() as usize).max(2);
        let total_virt_rows = rows.len() + spacer_rows;

        let sc = egui::ScrollArea::vertical()
            .id_salt(sb_id)
            .max_height(list_h)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .auto_shrink([false, false])
            .show_rows(ui, row_h, total_virt_rows, |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for row_num in range {
                    let row_w = total_w;
                    let (full_r, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), row_h),
                        egui::Sense::hover(),
                    );
                    if row_num >= rows.len() {
                        // Bottom spacer behind floating glass pills
                        continue;
                    }
                    let r = Rect::from_min_size(
                        Pos2::new(full_r.left() + pad_x, full_r.top()),
                        Vec2::new(row_w, row_h),
                    );

                    match &rows[row_num] {
                        // ---------------------------------------------------------
                        // Parent `..` Row
                        // ---------------------------------------------------------
                        ListRow::ParentDir(par_path) => {
                            row_drop_targets.push((r, par_path.clone(), "..".to_string()));
                            let is_sel = self.selected_folders.contains(par_path);
                            let resp =
                                ui.interact(r, Id::new("row_parent_dir"), egui::Sense::click());
                            if is_sel {
                                theme::paint_squircle_filled(
                                    ui.painter(),
                                    r.shrink2(Vec2::new(0.0, 0.5)),
                                    6.0,
                                    t.selection,
                                );
                            } else if resp.hovered() {
                                theme::paint_squircle_filled(
                                    ui.painter(),
                                    r.shrink2(Vec2::new(0.0, 0.5)),
                                    6.0,
                                    t.foreground.gamma_multiply(0.45),
                                );
                            }
                            let ic_r = Rect::from_center_size(
                                Pos2::new(r.left() + col_order * 0.5, r.center().y),
                                Vec2::splat(icon_sz),
                            );
                            theme::draw_sf(ui.painter(), SfSymbol::Folder, ic_r, icon_sz, t.secondary);
                            paint_clipped_text(
                                ui.painter(),
                                Rect::from_min_size(
                                    Pos2::new(r.left() + col_order + 4.0, r.top()),
                                    Vec2::new((col_name - 8.0).max(40.0), row_h),
                                ),
                                "..",
                                FontId::proportional(name_font_sz),
                                t.text,
                                Align::Min,
                            );
                            if show_size {
                                paint_clipped_text(
                                    ui.painter(),
                                    Rect::from_min_size(
                                        Pos2::new(r.left() + col_order + col_name, r.top()),
                                        Vec2::new(col_size - 6.0, row_h),
                                    ),
                                    "Parent",
                                    FontId::proportional(meta_font_sz),
                                    t.secondary,
                                    Align::Max,
                                );
                            }
                            if resp.double_clicked() {
                                self.focus_region = FocusRegion::Explorer;
                                nav_folder = Some(par_path.clone());
                            } else if resp.clicked() && !drag_active {
                                self.focus_region = FocusRegion::Explorer;
                                self.focused_list_row = Some(row_num);
                                self.selected.clear();
                                self.selected_folders.clear();
                                self.selected_folders.insert(par_path.clone());
                            }
                        }

                        // ---------------------------------------------------------
                        // Subfolder Row (Clean Single-Click Select + Multi-Cursor Rename + Drag >12px)
                        // ---------------------------------------------------------
                        ListRow::SubDir(s_idx) => {
                            let Some(sd) = self.subdirs.get(*s_idx) else { continue };
                            let sd_path = sd.path.clone();
                            let sd_name = sd.name.clone();
                            rendered_hit_rects.push((r, None, Some(sd_path.clone())));
                            row_drop_targets.push((r, sd_path.clone(), sd_name.clone()));
                            let is_sel = self.selected_folders.contains(&sd_path);
                            let resp = ui.interact(
                                r,
                                Id::new(("row_subdir", *s_idx)),
                                egui::Sense::click_and_drag(),
                            );
                            if is_sel {
                                theme::paint_squircle_filled(
                                    ui.painter(),
                                    r.shrink2(Vec2::new(0.0, 0.5)),
                                    6.0,
                                    t.selection,
                                );
                            } else if resp.hovered() {
                                theme::paint_squircle_filled(
                                    ui.painter(),
                                    r.shrink2(Vec2::new(0.0, 0.5)),
                                    6.0,
                                    t.foreground.gamma_multiply(0.45),
                                );
                            } else if row_num % 2 == 1 {
                                ui.painter().rect_filled(
                                    r,
                                    CornerRadius::same(4),
                                    t.alternating_row.gamma_multiply(0.55),
                                );
                            }

                            let mut x = r.left();
                            let ic_r = Rect::from_center_size(
                                Pos2::new(x + col_order * 0.5, r.center().y),
                                Vec2::splat(icon_sz),
                            );
                            theme::draw_sf(
                                ui.painter(),
                                SfSymbol::Folder,
                                ic_r,
                                icon_sz,
                                t.secondary,
                            );
                            x += col_order;

                            let name_r = Rect::from_min_size(
                                Pos2::new(x + 4.0, r.top()),
                                Vec2::new((col_name - 8.0).max(40.0), row_h),
                            );
                            let rename_idx = self
                                .inline_rename
                                .as_ref()
                                .and_then(|ir| ir.index_of_path(&sd_path));
                            if let (Some(ri), Some(ref ir)) = (rename_idx, self.inline_rename.as_ref()) {
                                let fn_field = InlineEditField::FileName;
                                if ir.active_field == fn_field {
                                    let clicked_cur = inline_rename::paint_inline_rename_field(
                                        ui.painter(),
                                        name_r,
                                        ir.items[ri].field(fn_field),
                                        fn_field.placeholder(),
                                        ir.is_item_active(ri),
                                        ir.last_edit_at,
                                        name_font_sz,
                                        t,
                                        inline_click_pos,
                                    );
                                    if let Some(cur) = clicked_cur {
                                        clicked_inside_inline_field = true;
                                        inline_clicked_item = Some((ri, fn_field, Some(cur)));
                                    }
                                } else {
                                    let staged = ir.items[ri].text(fn_field);
                                    let dirty = ir.items[ri].is_dirty(fn_field);
                                    paint_clipped_text(
                                        ui.painter(),
                                        name_r,
                                        if staged.is_empty() { &sd_name } else { staged },
                                        FontId::proportional(name_font_sz),
                                        if dirty { t.accent } else { t.text },
                                        Align::Min,
                                    );
                                    if let Some(pos) = inline_click_pos {
                                        if name_r.contains(pos) {
                                            clicked_inside_inline_field = true;
                                            inline_clicked_item = Some((ri, fn_field, None));
                                        }
                                    }
                                }
                            } else {
                                paint_clipped_text(
                                    ui.painter(),
                                    name_r,
                                    &sd_name,
                                    FontId::proportional(name_font_sz),
                                    t.text,
                                    Align::Min,
                                );
                            }
                            x += col_name;

                            if show_size {
                                paint_clipped_text(
                                    ui.painter(),
                                    Rect::from_min_size(
                                        Pos2::new(x, r.top()),
                                        Vec2::new(col_size - 6.0, row_h),
                                    ),
                                    "Folder",
                                    FontId::proportional(meta_font_sz),
                                    t.secondary,
                                    Align::Max,
                                );
                                x += col_size;
                            }
                            x += col_dur;
                            if show_title_bpm {
                                x += col_title;
                            }
                            if show_artist {
                                x += col_artist;
                            }
                            if show_album {
                                x += col_album;
                            }
                            if show_title_bpm {
                                x += col_bpm;
                            }
                            if show_modified {
                                paint_clipped_text(
                                    ui.painter(),
                                    Rect::from_min_size(
                                        Pos2::new(x, r.top()),
                                        Vec2::new(col_mod - 6.0, row_h),
                                    ),
                                    &sd.modified_str,
                                    FontId::proportional(meta_font_sz),
                                    t.secondary,
                                    Align::Max,
                                );
                            }

                            // Folder drag only activates after > 12px drag distance! Plain click cleanly selects!
                            if rename_idx.is_none() {
                                if can_arm_drag
                                    && start_drag.is_none()
                                    && primary_pressed
                                    && ptr_pos.is_some_and(|p| r.contains(p))
                                {
                                    if let Some(pos) = ptr_pos {
                                        let drag_paths = if is_sel {
                                            self.selected_action_paths()
                                        } else {
                                            vec![sd_path.clone()]
                                        };
                                        start_drag = Some((pos, drag_paths, 12.0));
                                    }
                                }

                                if resp.double_clicked() {
                                    self.focus_region = FocusRegion::Explorer;
                                    ctx.memory_mut(|m| {
                                        m.surrender_focus(Id::new("os_filter_edit"));
                                        m.surrender_focus(Id::new("os_addr_edit"));
                                    });
                                    nav_folder = Some(sd_path.clone());
                                } else if resp.clicked() && !drag_active {
                                    self.focus_region = FocusRegion::Explorer;
                                    ctx.memory_mut(|m| {
                                        m.surrender_focus(Id::new("os_filter_edit"));
                                        m.surrender_focus(Id::new("os_addr_edit"));
                                    });
                                    self.focused_list_row = Some(row_num);
                                    if mods.command {
                                        if !self.selected_folders.remove(&sd_path) {
                                            self.selected_folders.insert(sd_path.clone());
                                        }
                                    } else {
                                        self.selected.clear();
                                        self.selected_folders.clear();
                                        self.selected_folders.insert(sd_path.clone());
                                    }
                                }
                            }
                            theme::glass_context_menu(&resp, |ui| {
                                if !self.selected_folders.contains(&sd_path) {
                                    self.selected.clear();
                                    self.selected_folders.clear();
                                    self.selected_folders.insert(sd_path.clone());
                                }
                                let cnt = self.total_selected_count();
                                if ui.button("Open Folder").clicked() {
                                    nav_folder = Some(sd_path.clone());
                                    ui.close_menu();
                                }
                                if ui.button("Pin to Libraries").clicked() {
                                    pin_folder = Some(sd_path.clone());
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button(format_count_label("Copy", cnt)).clicked() {
                                    ctx_copy_cut = Some(false);
                                    ui.close_menu();
                                }
                                if ui.button(format_count_label("Cut", cnt)).clicked() {
                                    ctx_copy_cut = Some(true);
                                    ui.close_menu();
                                }
                                if ui.button("Copy Path").clicked() {
                                    ctx_copy_paths = true;
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button(format_count_label("Rename", cnt)).clicked() {
                                    trigger_inline_ren = true;
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button("Open in OpenExplorer").clicked() {
                                    reveal_path = Some(sd_path.clone());
                                    ui.close_menu();
                                }
                            });
                        }

                        // ---------------------------------------------------------
                        // Audio / Media Track Row
                        // ---------------------------------------------------------
                        ListRow::Track(idx_ref) => {
                            let idx = *idx_ref;
                            let track_num = row_num.saturating_sub(track_start_offset) + 1;
                            let Some(tr) = self.tracks.get(idx) else { continue };
                            let path_c = tr.path.clone();
                            rendered_hit_rects.push((r, Some(idx), None));

                            let is_playing_row = playing_path.as_deref() == Some(path_c.as_path());
                            let is_sel = self.selected.contains(&idx);
                            let resp = ui.interact(
                                r,
                                Id::new(("track_row", idx)),
                                egui::Sense::click_and_drag(),
                            );

                            if is_playing_row {
                                let fill = if t.dark {
                                    t.accent.gamma_multiply(0.30)
                                } else {
                                    t.accent.gamma_multiply(0.16)
                                };
                                theme::paint_squircle_filled(
                                    ui.painter(),
                                    r.shrink2(Vec2::new(0.0, 0.5)),
                                    6.0,
                                    fill,
                                );
                            } else if is_sel {
                                theme::paint_squircle_filled(
                                    ui.painter(),
                                    r.shrink2(Vec2::new(0.0, 0.5)),
                                    6.0,
                                    t.selection,
                                );
                            } else if resp.hovered() {
                                theme::paint_squircle_filled(
                                    ui.painter(),
                                    r.shrink2(Vec2::new(0.0, 0.5)),
                                    6.0,
                                    t.foreground.gamma_multiply(0.45),
                                );
                            } else if row_num % 2 == 1 {
                                ui.painter().rect_filled(
                                    r,
                                    CornerRadius::same(4),
                                    t.alternating_row.gamma_multiply(0.55),
                                );
                            }

                            let txt_col = if is_playing_row && !t.dark {
                                t.accent
                            } else {
                                t.text
                            };
                            let sub_col = if is_playing_row {
                                t.text.gamma_multiply(0.85)
                            } else {
                                t.secondary
                            };

                            let mut x = r.left();

                            if is_playing_row {
                                let ic_r = Rect::from_center_size(
                                    Pos2::new(x + col_order * 0.5, r.center().y),
                                    Vec2::splat(icon_sz),
                                );
                                let sym = if snap.playing {
                                    SfSymbol::SpeakerWave2
                                } else {
                                    SfSymbol::MusicNote
                                };
                                theme::draw_sf(ui.painter(), sym, ic_r, icon_sz * 0.92, t.accent);
                            } else {
                                ui.painter().text(
                                    Pos2::new(x + col_order * 0.5, r.center().y),
                                    Align2::CENTER_CENTER,
                                    format!("{track_num}"),
                                    FontId::proportional(meta_font_sz),
                                    sub_col,
                                );
                            }
                            x += col_order;

                            // Col 1: File Name OR Live Multi-Cursor Inline Edit Field (or staged accent preview!)
                            let name_r = Rect::from_min_size(
                                Pos2::new(x + 4.0, r.top()),
                                Vec2::new((col_name - 8.0).max(40.0), row_h),
                            );
                            let rename_idx = self
                                .inline_rename
                                .as_ref()
                                .and_then(|ir| ir.index_of_path(&path_c));
                            if let (Some(ri), Some(ref ir)) = (rename_idx, self.inline_rename.as_ref()) {
                                let f = InlineEditField::FileName;
                                if ir.active_field == f {
                                    let clicked_cur = inline_rename::paint_inline_rename_field(
                                        ui.painter(),
                                        name_r,
                                        ir.items[ri].field(f),
                                        f.placeholder(),
                                        ir.is_item_active(ri),
                                        ir.last_edit_at,
                                        name_font_sz,
                                        t,
                                        inline_click_pos,
                                    );
                                    if let Some(cur) = clicked_cur {
                                        clicked_inside_inline_field = true;
                                        inline_clicked_item = Some((ri, f, Some(cur)));
                                    }
                                } else {
                                    let staged = ir.items[ri].text(f);
                                    let dirty = ir.items[ri].is_dirty(f);
                                    paint_clipped_text(
                                        ui.painter(),
                                        name_r,
                                        staged,
                                        FontId::proportional(name_font_sz),
                                        if dirty { t.accent } else { txt_col },
                                        Align::Min,
                                    );
                                    if let Some(pos) = inline_click_pos {
                                        if name_r.contains(pos) {
                                            clicked_inside_inline_field = true;
                                            inline_clicked_item = Some((ri, f, None));
                                        }
                                    }
                                }
                            } else {
                                paint_clipped_text(
                                    ui.painter(),
                                    name_r,
                                    &tr.file_name,
                                    FontId::proportional(name_font_sz),
                                    txt_col,
                                    Align::Min,
                                );
                            }
                            x += col_name;

                            if show_size {
                                paint_clipped_text(
                                    ui.painter(),
                                    Rect::from_min_size(
                                        Pos2::new(x, r.top()),
                                        Vec2::new(col_size - 6.0, row_h),
                                    ),
                                    &tr.size_str,
                                    FontId::proportional(meta_font_sz),
                                    sub_col,
                                    Align::Max,
                                );
                                x += col_size;
                            }

                            paint_clipped_text(
                                ui.painter(),
                                Rect::from_min_size(
                                    Pos2::new(x, r.top()),
                                    Vec2::new(col_dur - 6.0, row_h),
                                ),
                                &tr.dur_str,
                                FontId::proportional(meta_font_sz),
                                sub_col,
                                Align::Max,
                            );
                            x += col_dur;

                            if show_title_bpm {
                                let cell_r = Rect::from_min_size(
                                    Pos2::new(x + 10.0, r.top()),
                                    Vec2::new((col_title - 14.0).max(20.0), row_h),
                                );
                                let f = InlineEditField::Title;
                                if let (Some(ri), Some(ref ir)) =
                                    (rename_idx, self.inline_rename.as_ref())
                                {
                                    if ir.active_field == f {
                                        let clicked_cur = inline_rename::paint_inline_rename_field(
                                            ui.painter(),
                                            cell_r,
                                            ir.items[ri].field(f),
                                            f.placeholder(),
                                            ir.is_item_active(ri),
                                            ir.last_edit_at,
                                            meta_font_sz + 0.5,
                                            t,
                                            inline_click_pos,
                                        );
                                        if let Some(cur) = clicked_cur {
                                            clicked_inside_inline_field = true;
                                            inline_clicked_item = Some((ri, f, Some(cur)));
                                        }
                                    } else {
                                        let staged = ir.items[ri].text(f);
                                        let dirty = ir.items[ri].is_dirty(f);
                                        let disp = if staged.is_empty() { "—" } else { staged };
                                        let col = if dirty {
                                            if staged.is_empty() {
                                                t.accent.gamma_multiply(0.65)
                                            } else {
                                                t.accent
                                            }
                                        } else if staged.is_empty() {
                                            t.disabled
                                        } else {
                                            txt_col
                                        };
                                        paint_clipped_text(
                                            ui.painter(),
                                            cell_r,
                                            disp,
                                            FontId::proportional(meta_font_sz + 0.5),
                                            col,
                                            Align::Min,
                                        );
                                        if let Some(pos) = inline_click_pos {
                                            if cell_r.contains(pos) {
                                                clicked_inside_inline_field = true;
                                                inline_clicked_item = Some((ri, f, None));
                                            }
                                        }
                                    }
                                } else {
                                    let title_s = if tr.tags.title.is_empty() {
                                        "—"
                                    } else {
                                        &tr.tags.title
                                    };
                                    paint_clipped_text(
                                        ui.painter(),
                                        cell_r,
                                        title_s,
                                        FontId::proportional(meta_font_sz + 0.5),
                                        if tr.tags.title.is_empty() {
                                            t.disabled
                                        } else {
                                            txt_col
                                        },
                                        Align::Min,
                                    );
                                }
                                x += col_title;
                            }

                            if show_artist {
                                let cell_r = Rect::from_min_size(
                                    Pos2::new(x + 5.0, r.top()),
                                    Vec2::new((col_artist - 8.0).max(20.0), row_h),
                                );
                                let f = InlineEditField::Artist;
                                if let (Some(ri), Some(ref ir)) =
                                    (rename_idx, self.inline_rename.as_ref())
                                {
                                    if ir.active_field == f {
                                        let clicked_cur = inline_rename::paint_inline_rename_field(
                                            ui.painter(),
                                            cell_r,
                                            ir.items[ri].field(f),
                                            f.placeholder(),
                                            ir.is_item_active(ri),
                                            ir.last_edit_at,
                                            meta_font_sz + 0.5,
                                            t,
                                            inline_click_pos,
                                        );
                                        if let Some(cur) = clicked_cur {
                                            clicked_inside_inline_field = true;
                                            inline_clicked_item = Some((ri, f, Some(cur)));
                                        }
                                    } else {
                                        let staged = ir.items[ri].text(f);
                                        let dirty = ir.items[ri].is_dirty(f);
                                        let disp = if staged.is_empty() { "—" } else { staged };
                                        let col = if dirty {
                                            if staged.is_empty() {
                                                t.accent.gamma_multiply(0.65)
                                            } else {
                                                t.accent
                                            }
                                        } else if staged.is_empty() {
                                            t.disabled
                                        } else {
                                            txt_col
                                        };
                                        paint_clipped_text(
                                            ui.painter(),
                                            cell_r,
                                            disp,
                                            FontId::proportional(meta_font_sz + 0.5),
                                            col,
                                            Align::Min,
                                        );
                                        if let Some(pos) = inline_click_pos {
                                            if cell_r.contains(pos) {
                                                clicked_inside_inline_field = true;
                                                inline_clicked_item = Some((ri, f, None));
                                            }
                                        }
                                    }
                                } else {
                                    let art_s = if tr.tags.artist.is_empty() {
                                        "—"
                                    } else {
                                        &tr.tags.artist
                                    };
                                    paint_clipped_text(
                                        ui.painter(),
                                        cell_r,
                                        art_s,
                                        FontId::proportional(meta_font_sz + 0.5),
                                        if tr.tags.artist.is_empty() {
                                            t.disabled
                                        } else {
                                            txt_col
                                        },
                                        Align::Min,
                                    );
                                }
                                x += col_artist;
                            }

                            if show_album {
                                let cell_r = Rect::from_min_size(
                                    Pos2::new(x + 5.0, r.top()),
                                    Vec2::new((col_album - 8.0).max(20.0), row_h),
                                );
                                let f = InlineEditField::Album;
                                if let (Some(ri), Some(ref ir)) =
                                    (rename_idx, self.inline_rename.as_ref())
                                {
                                    if ir.active_field == f {
                                        let clicked_cur = inline_rename::paint_inline_rename_field(
                                            ui.painter(),
                                            cell_r,
                                            ir.items[ri].field(f),
                                            f.placeholder(),
                                            ir.is_item_active(ri),
                                            ir.last_edit_at,
                                            meta_font_sz + 0.5,
                                            t,
                                            inline_click_pos,
                                        );
                                        if let Some(cur) = clicked_cur {
                                            clicked_inside_inline_field = true;
                                            inline_clicked_item = Some((ri, f, Some(cur)));
                                        }
                                    } else {
                                        let staged = ir.items[ri].text(f);
                                        let dirty = ir.items[ri].is_dirty(f);
                                        let disp = if staged.is_empty() { "—" } else { staged };
                                        let col = if dirty {
                                            if staged.is_empty() {
                                                t.accent.gamma_multiply(0.65)
                                            } else {
                                                t.accent
                                            }
                                        } else if staged.is_empty() {
                                            t.disabled
                                        } else {
                                            sub_col
                                        };
                                        paint_clipped_text(
                                            ui.painter(),
                                            cell_r,
                                            disp,
                                            FontId::proportional(meta_font_sz + 0.5),
                                            col,
                                            Align::Min,
                                        );
                                        if let Some(pos) = inline_click_pos {
                                            if cell_r.contains(pos) {
                                                clicked_inside_inline_field = true;
                                                inline_clicked_item = Some((ri, f, None));
                                            }
                                        }
                                    }
                                } else {
                                    let alb_s = if tr.tags.album.is_empty() {
                                        "—"
                                    } else {
                                        &tr.tags.album
                                    };
                                    paint_clipped_text(
                                        ui.painter(),
                                        cell_r,
                                        alb_s,
                                        FontId::proportional(meta_font_sz + 0.5),
                                        if tr.tags.album.is_empty() {
                                            t.disabled
                                        } else {
                                            sub_col
                                        },
                                        Align::Min,
                                    );
                                }
                                x += col_album;
                            }

                            if show_title_bpm {
                                let bk_r = Rect::from_min_size(
                                    Pos2::new(x + 2.0, r.top()),
                                    Vec2::new((col_bpm - 8.0).max(24.0), row_h),
                                );
                                if let (Some(ri), Some(ref ir)) =
                                    (rename_idx, self.inline_rename.as_ref())
                                {
                                    let half_w = ((bk_r.width() - 3.0) * 0.5).max(16.0);
                                    let bpm_r = Rect::from_min_size(
                                        bk_r.min,
                                        Vec2::new(half_w, row_h),
                                    );
                                    let key_r = Rect::from_min_max(
                                        Pos2::new(bpm_r.right() + 3.0, bk_r.top()),
                                        bk_r.max,
                                    );

                                    if matches!(
                                        ir.active_field,
                                        InlineEditField::Bpm | InlineEditField::Key
                                    ) {
                                        // Split cleanly into BPM (left) + Key (right) sub-boxes
                                        if ir.active_field == InlineEditField::Bpm {
                                            if let Some(cur) =
                                                inline_rename::paint_inline_rename_field(
                                                    ui.painter(),
                                                    bpm_r,
                                                    ir.items[ri].field(InlineEditField::Bpm),
                                                    InlineEditField::Bpm.placeholder(),
                                                    ir.is_item_active(ri),
                                                    ir.last_edit_at,
                                                    meta_font_sz,
                                                    t,
                                                    inline_click_pos,
                                                )
                                            {
                                                clicked_inside_inline_field = true;
                                                inline_clicked_item =
                                                    Some((ri, InlineEditField::Bpm, Some(cur)));
                                            }
                                            let key_txt = ir.items[ri].text(InlineEditField::Key);
                                            let key_dirty =
                                                ir.items[ri].is_dirty(InlineEditField::Key);
                                            paint_clipped_text(
                                                ui.painter(),
                                                key_r,
                                                if key_txt.is_empty() { "Key" } else { key_txt },
                                                FontId::proportional(meta_font_sz),
                                                if key_dirty {
                                                    t.accent
                                                } else if key_txt.is_empty() {
                                                    t.disabled
                                                } else {
                                                    sub_col
                                                },
                                                Align::Center,
                                            );
                                            if let Some(pos) = inline_click_pos {
                                                if key_r.contains(pos) {
                                                    clicked_inside_inline_field = true;
                                                    inline_clicked_item =
                                                        Some((ri, InlineEditField::Key, None));
                                                }
                                            }
                                        } else {
                                            let bpm_txt = ir.items[ri].text(InlineEditField::Bpm);
                                            let bpm_dirty =
                                                ir.items[ri].is_dirty(InlineEditField::Bpm);
                                            paint_clipped_text(
                                                ui.painter(),
                                                bpm_r,
                                                if bpm_txt.is_empty() { "BPM" } else { bpm_txt },
                                                FontId::proportional(meta_font_sz),
                                                if bpm_dirty {
                                                    t.accent
                                                } else if bpm_txt.is_empty() {
                                                    t.disabled
                                                } else {
                                                    sub_col
                                                },
                                                Align::Center,
                                            );
                                            if let Some(pos) = inline_click_pos {
                                                if bpm_r.contains(pos) {
                                                    clicked_inside_inline_field = true;
                                                    inline_clicked_item =
                                                        Some((ri, InlineEditField::Bpm, None));
                                                }
                                            }
                                            if let Some(cur) =
                                                inline_rename::paint_inline_rename_field(
                                                    ui.painter(),
                                                    key_r,
                                                    ir.items[ri].field(InlineEditField::Key),
                                                    InlineEditField::Key.placeholder(),
                                                    ir.is_item_active(ri),
                                                    ir.last_edit_at,
                                                    meta_font_sz,
                                                    t,
                                                    inline_click_pos,
                                                )
                                            {
                                                clicked_inside_inline_field = true;
                                                inline_clicked_item =
                                                    Some((ri, InlineEditField::Key, Some(cur)));
                                            }
                                        }
                                    } else {
                                        let staged_bpm = ir.items[ri].text(InlineEditField::Bpm);
                                        let staged_key = ir.items[ri].text(InlineEditField::Key);
                                        let any_dirty = ir.items[ri].is_dirty(InlineEditField::Bpm)
                                            || ir.items[ri].is_dirty(InlineEditField::Key);
                                        let bk = format_bpm_key(staged_bpm, staged_key);
                                        paint_clipped_text(
                                            ui.painter(),
                                            bk_r,
                                            &bk,
                                            FontId::proportional(meta_font_sz),
                                            if any_dirty {
                                                t.accent
                                            } else if bk == "—" {
                                                t.disabled
                                            } else {
                                                sub_col
                                            },
                                            Align::Max,
                                        );
                                        if let Some(pos) = inline_click_pos {
                                            if bk_r.contains(pos) {
                                                clicked_inside_inline_field = true;
                                                let target_f = if pos.x < bk_r.center().x {
                                                    InlineEditField::Bpm
                                                } else {
                                                    InlineEditField::Key
                                                };
                                                inline_clicked_item = Some((ri, target_f, None));
                                            }
                                        }
                                    }
                                } else {
                                    paint_clipped_text(
                                        ui.painter(),
                                        bk_r,
                                        &tr.bpm_key_str,
                                        FontId::proportional(meta_font_sz),
                                        if tr.bpm_key_str == "—" { t.disabled } else { sub_col },
                                        Align::Max,
                                    );
                                }
                                x += col_bpm;
                            }

                            if show_modified {
                                paint_clipped_text(
                                    ui.painter(),
                                    Rect::from_min_size(
                                        Pos2::new(x, r.top()),
                                        Vec2::new(col_mod - 6.0, row_h),
                                    ),
                                    &tr.modified_str,
                                    FontId::proportional(meta_font_sz),
                                    sub_col,
                                    Align::Max,
                                );
                            }

                            if rename_idx.is_none() {
                                // Strictly arm drag ONLY when pressed inside the track row rect!
                                if can_arm_drag
                                    && start_drag.is_none()
                                    && primary_pressed
                                    && ptr_pos.is_some_and(|p| r.contains(p))
                                {
                                    if let Some(pos) = ptr_pos {
                                        let drag_paths = if is_sel {
                                            self.selected_action_paths()
                                        } else {
                                            vec![path_c.clone()]
                                        };
                                        start_drag = Some((pos, drag_paths, 6.0));
                                    }
                                }
                                if resp.double_clicked() {
                                    self.focus_region = FocusRegion::Explorer;
                                    ctx.memory_mut(|m| {
                                        m.surrender_focus(Id::new("os_filter_edit"));
                                        m.surrender_focus(Id::new("os_addr_edit"));
                                    });
                                    play_target = Some(path_c.clone());
                                } else if resp.clicked() && !drag_active {
                                    self.focus_region = FocusRegion::Explorer;
                                    ctx.memory_mut(|m| {
                                        m.surrender_focus(Id::new("os_filter_edit"));
                                        m.surrender_focus(Id::new("os_addr_edit"));
                                    });
                                    self.focused_list_row = Some(row_num);
                                    if mods.shift {
                                        if let Some(anc) = self.anchor_row {
                                            if let (Some(p0), Some(p1)) = (
                                                vis_tracks.iter().position(|&v| v == anc),
                                                vis_tracks.iter().position(|&v| v == idx),
                                            ) {
                                                if !mods.command {
                                                    self.selected.clear();
                                                    self.selected_folders.clear();
                                                }
                                                for &v in &vis_tracks[p0.min(p1)..=p0.max(p1)] {
                                                    self.selected.insert(v);
                                                }
                                            }
                                        } else {
                                            self.selected.insert(idx);
                                            self.anchor_row = Some(idx);
                                        }
                                    } else if mods.command {
                                        if !self.selected.remove(&idx) {
                                            self.selected.insert(idx);
                                        }
                                        self.anchor_row = Some(idx);
                                    } else {
                                        self.selected.clear();
                                        self.selected_folders.clear();
                                        self.selected.insert(idx);
                                        self.anchor_row = Some(idx);
                                        if self.cfg.single_click_play {
                                            play_target = Some(path_c.clone());
                                        }
                                    }
                                }
                            }

                            // Track Context Menu — GPU Liquid Glass, zero shortcut clutter, zero `(1)` suffix!
                            theme::glass_context_menu(&resp, |ui| {
                                if !self.selected.contains(&idx) {
                                    self.selected.clear();
                                    self.selected_folders.clear();
                                    self.selected.insert(idx);
                                    self.anchor_row = Some(idx);
                                }
                                let sel_cnt = self.selected.len();
                                let all_cnt = self.total_selected_count();
                                let sel_vec = self.selected_paths_sorted();

                                if ui.button("Play").clicked() {
                                    play_target = Some(path_c.clone());
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button(format_count_label("Copy", all_cnt)).clicked() {
                                    ctx_copy_cut = Some(false);
                                    ui.close_menu();
                                }
                                if ui.button(format_count_label("Cut", all_cnt)).clicked() {
                                    ctx_copy_cut = Some(true);
                                    ui.close_menu();
                                }
                                if ui.button("Copy Path").clicked() {
                                    ctx_copy_paths = true;
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button(format_count_label("Edit Tags", sel_cnt)).clicked() {
                                    open_tags = true;
                                    ui.close_menu();
                                }
                                if ui
                                    .button(format_count_label("Detect BPM & Key", sel_cnt))
                                    .clicked()
                                {
                                    detect_bpm_paths = Some(sel_vec.clone());
                                    ui.close_menu();
                                }
                                if ui.button(format_count_label("Rename", all_cnt)).clicked() {
                                    trigger_inline_ren = true;
                                    ui.close_menu();
                                }
                                if ui
                                    .button(format_count_label("Pattern Batch Rename…", sel_cnt))
                                    .clicked()
                                {
                                    open_ren = true;
                                    ui.close_menu();
                                }
                                ui.separator();
                                theme::glass_submenu(
                                    ui,
                                    format_count_label("Convert / Export", sel_cnt),
                                    |ui| {
                                        for (lbl, fmt) in [
                                            ("Export as MP3 (320 kbps)", ConvertFormat::Mp3),
                                            ("Export as WAV (Lossless)", ConvertFormat::Wav),
                                            ("Export as FLAC (Lossless)", ConvertFormat::Flac),
                                            ("Export as M4A (AAC)", ConvertFormat::M4a),
                                            ("Export as OPUS", ConvertFormat::Opus),
                                        ] {
                                            if ui.button(lbl).clicked() {
                                                quick_export = Some((sel_vec.clone(), fmt));
                                                ui.close_menu();
                                            }
                                        }
                                        ui.separator();
                                        if ui.button("Open in Converter…").clicked() {
                                            open_converter_with = Some(sel_vec.clone());
                                            ui.close_menu();
                                        }
                                    },
                                );
                                ui.separator();
                                if ui.button("Reveal in OpenExplorer").clicked() {
                                    reveal_path = Some(path_c.clone());
                                    ui.close_menu();
                                }
                            });
                        }
                    }
                }
            });

        self.list_viewport_rect = sc.inner_rect;

        // Inline multi-field click handling (focus clicked item/column or commit when clicking outside!)
        if let Some((ri, field, cur_opt)) = inline_clicked_item {
            if let Some(ref mut st) = self.inline_rename {
                if st.active_field != field {
                    st.switch_to_field(field);
                }
                if let Some(cur) = cur_opt {
                    st.focused_single = Some(ri);
                    if let Some(it) = st.items.get_mut(ri) {
                        let b = it.field_mut(field);
                        b.cursor = cur.min(b.char_len());
                        b.anchor = b.cursor;
                    }
                }
                st.last_edit_at = Instant::now();
            }
        } else if self.inline_rename.is_some()
            && primary_pressed
            && !clicked_inside_inline_field
            && self
                .inline_rename
                .as_ref()
                .is_some_and(|st| st.started_at.elapsed() > Duration::from_millis(80))
        {
            commit_inline_outside = true;
        }

        // OpenExplorer Rubber-Band Selection Marquee on empty File List space or gutter margins!
        let has_sb = sc.content_size.y > sc.inner_rect.height() + 1.0;
        let marquee_bounds = Rect::from_min_max(
            sc.inner_rect.min,
            Pos2::new(
                (sc.inner_rect.right() - if has_sb { 21.0 } else { 2.0 })
                    .max(sc.inner_rect.left() + 8.0),
                sc.inner_rect.bottom(),
            ),
        );
        if self.inline_rename.is_none() && matches!(self.modal, ActiveModal::None) {
            if primary_pressed {
                if let Some(pos) = ptr_pos {
                    let in_list = marquee_bounds.contains(pos);
                    let in_footer_pill = self.footer_pill_rects.iter().any(|fr| fr.contains(pos));
                    let hit_any_row = rendered_hit_rects.iter().any(|(rr, _, _)| rr.contains(pos));
                    if in_list && !in_footer_pill && !hit_any_row {
                        self.focus_region = FocusRegion::Explorer;
                        ctx.memory_mut(|m| {
                            m.surrender_focus(Id::new("os_filter_edit"));
                            m.surrender_focus(Id::new("os_addr_edit"));
                        });
                        self.pending_drag = None;
                        self.marquee_origin = Some(pos);
                        if mods.command || mods.shift {
                            self.marquee_base_tracks = self.selected.clone();
                            self.marquee_base_folders = self.selected_folders.clone();
                        } else {
                            self.marquee_base_tracks.clear();
                            self.marquee_base_folders.clear();
                            self.selected.clear();
                            self.selected_folders.clear();
                        }
                    }
                }
            }

            if primary_down {
                if let (Some(origin), Some(curr)) = (self.marquee_origin, ptr_pos) {
                    if origin.distance(curr) > 5.0 {
                        let drag_rect = Rect::from_two_pos(origin, curr).intersect(marquee_bounds);
                        theme::draw_dashed_selection_rect(
                            ui.painter(),
                            drag_rect,
                            t.accent,
                        );
                        let mut next_tracks = self.marquee_base_tracks.clone();
                        let mut next_folders = self.marquee_base_folders.clone();
                        for (rr, tr_i, dir_p) in &rendered_hit_rects {
                            if rr.intersects(drag_rect) {
                                if let Some(ti) = tr_i {
                                    next_tracks.insert(*ti);
                                }
                                if let Some(dp) = dir_p {
                                    next_folders.insert(dp.clone());
                                }
                            }
                        }
                        self.selected = next_tracks;
                        self.selected_folders = next_folders;
                    }
                }
            }
        }

        // Smooth 22px top / 46px bottom scroll edge fades (so rows dissolve behind floating glass pills!)
        theme::paint_scroll_edge_fades_ex(
            ui.painter(),
            sc.inner_rect,
            canvas_bg,
            sc.state.offset.y,
            sc.content_size.y,
            22.0,
            46.0,
        );
        theme::paint_tahoe_scrollbar(
            ui,
            sc.inner_rect,
            sc.content_size.y,
            sc.state.offset.y,
            sb_id,
            false,
        );

        self.drop_targets.extend(row_drop_targets);
        // Put cached vectors back before post-loop actions (which may set rows_cache_dirty = true).
        if !self.rows_cache_dirty {
            self.cached_filtered_tracks = vis_tracks;
            self.cached_visible_rows = rows;
        }
        if let Some((origin, paths, threshold)) = start_drag {
            self.begin_pending_drag(origin, paths, threshold);
        }
        if let Some(is_cut) = ctx_copy_cut {
            self.copy_selected_files_to_clipboard(is_cut);
        }
        if ctx_copy_paths {
            self.copy_selected_paths_text(&ctx);
        }
        if commit_inline_outside {
            self.commit_inline_rename(&ctx);
        }
        if let Some(folder) = nav_folder {
            self.load_directory(folder, true, &ctx);
        }
        if let Some(folder) = pin_folder {
            self.cfg.pin_folder(&folder);
            self.notify("Pinned folder to sidebar.", false);
        }
        if let Some(p) = play_target {
            self.play_path(&p, &ctx);
        }
        if open_tags {
            self.open_tag_editor(&ctx);
        }
        if open_ren {
            self.open_bulk_rename();
        }
        if trigger_inline_ren {
            self.start_inline_rename();
        }
        if let Some(paths) = detect_bpm_paths {
            self.spawn_bg_analyze(paths, &ctx);
        }
        if let Some((paths, fmt)) = quick_export {
            self.quick_export_paths(paths, fmt, &ctx);
        }
        if let Some(paths) = open_converter_with {
            self.switch_to_convert_tab(StudioTab::Convert, paths);
        }
        if let Some(p) = reveal_path {
            reveal_in_open_explorer(&p, &self.cfg.open_explorer_path);
        }
    }

    /// OpenExplorer 1:1 Floating macOS 26 Tahoe Liquid Glass Corner Footer Pills (`STYLE.md` Section 7):
    /// - Height `32px`, inset `10px` from sides & `10px` from bottom of File List viewport, full capsule radius (`16px`).
    /// - Left pill: clean folder/track/selection counts (+ live BPM/Key analyzing indicator).
    /// - Right pill: NO `"1-Click Play"` text! Compact Content Zoom `%` (click to reset), Visualizer Position cycler, & Settings icon!
    fn render_floating_footer_pills(&mut self, ctx: &egui::Context, t: &TahoeTheme) {
        let base_r = if self.list_viewport_rect.is_positive() {
            self.list_viewport_rect
        } else if self.main_pane_rect.is_positive() {
            self.main_pane_rect
        } else {
            return;
        };
        if base_r.width() < 240.0 || base_r.height() < 64.0 {
            return;
        }

        let glass_on = self.cfg.liquid_glass;
        let glass_op = self.cfg.glass_opacity;
        let pill_h = 32.0f32;
        let side_inset = 10.0f32;
        // Align 0px flush with left sidebar bottom (`bottom - 8.0`) when no bottom player is shown!
        let show_bottom_player = self.has_active_track
            && matches!(
                self.effective_vis_pos,
                VisualizerPosition::Bottom | VisualizerPosition::Hidden
            );
        let bot_inset = if show_bottom_player { 10.0f32 } else { 8.0f32 };
        let base_r_bottom = if !show_bottom_player && self.main_pane_rect.is_positive() {
            self.main_pane_rect.bottom()
        } else {
            base_r.bottom()
        };
        let footer_y = base_r_bottom - pill_h - bot_inset;
        let area_pos = Pos2::new(base_r.left() + side_inset, footer_y);
        let area_w = (base_r.width() - side_inset * 2.0).max(160.0);

        let pending_ana = self.bg_analyze_pending.load(Ordering::Relaxed);
        let sel_cnt = self.total_selected_count();
        let left_text = if pending_ana > 0 {
            format!("Analyzing BPM/Key ({pending_ana} left)…")
        } else {
            let mut parts = Vec::new();
            if !self.subdirs.is_empty() {
                parts.push(format!(
                    "{} {}",
                    self.subdirs.len(),
                    if self.subdirs.len() == 1 {
                        "folder"
                    } else {
                        "folders"
                    }
                ));
            }
            parts.push(format!(
                "{} {}",
                self.tracks.len(),
                if self.tracks.len() == 1 {
                    "track"
                } else {
                    "tracks"
                }
            ));
            if sel_cnt > 0 {
                parts.push(format!("{sel_cnt} selected"));
            }
            parts.join("  ·  ")
        };

        let zoom_str = format!("{:.0}%", self.cfg.content_zoom * 100.0);
        let vis_pos_lbl = self.effective_vis_pos.short_label();
        let vis_pos_hover = if self.auto_compact_active {
            format!(
                "Auto-compact (small window · saved: {}) · Click to cycle layout",
                self.cfg.visualizer_position.label()
            )
        } else {
            "Cycle Visualizer Layout: Top → Bottom → Cover → Compact".to_string()
        };
        let mut reset_zoom = false;
        let mut cycle_vis_pos = false;
        let mut open_settings = false;
        self.footer_pill_rects.clear();
        let mut collected_pills: Vec<Rect> = Vec::with_capacity(2);

        egui::Area::new(Id::new("os_floating_footer_pills"))
            .order(Order::Middle)
            .constrain(false)
            .fixed_pos(area_pos)
            .show(ctx, |ui| {
                ui.set_width(area_w);
                ui.set_height(pill_h);
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let font = FontId::proportional(12.0);

                    // Measure right pill first so left pill shrinks cleanly on narrow panes
                    let right_pill_w = 158.0f32;
                    let left_g = ui
                        .painter()
                        .layout_no_wrap(left_text.clone(), font.clone(), t.text);
                    let max_left_w = (area_w - right_pill_w - 16.0).max(0.0);
                    let show_left = max_left_w >= 86.0;
                    let left_pill_w = (left_g.size().x + 28.0).clamp(86.0, max_left_w.max(86.0));

                    if show_left {
                        let (lr, _) = ui.allocate_exact_size(
                            Vec2::new(left_pill_w, pill_h),
                            egui::Sense::hover(),
                        );
                        collected_pills.push(lr);
                        theme::paint_liquid_glass_panel(
                            ui.painter(),
                            lr,
                            GlassDrawParams::pill(16.0, t.dark, glass_op, t.surface),
                            t.border.gamma_multiply(0.80),
                            glass_on,
                        );
                        paint_clipped_text(
                            ui.painter(),
                            lr.shrink2(Vec2::new(13.0, 0.0)),
                            &left_text,
                            font.clone(),
                            if pending_ana > 0 { t.accent } else { t.text.gamma_multiply(0.90) },
                            Align::Min,
                        );
                    }

                    // Optional centered floating Filter pill when player is hidden or in Compact Playbar mode
                    let show_hidden_filter = (!self.has_active_track
                        || self.effective_vis_pos == VisualizerPosition::Hidden)
                        && (!self.filter_text.is_empty()
                            || self.focus_filter_req != FilterFocusReq::None);
                    let mut filter_play_first: Option<PathBuf> = None;

                    if show_hidden_filter {
                        let avail_mid = (ui.available_width() - right_pill_w - 16.0).max(0.0);
                        if avail_mid >= 110.0 {
                            let fw = avail_mid.min(220.0);
                            let left_pad = ((avail_mid - fw) * 0.5 + 8.0).max(8.0);
                            ui.allocate_space(Vec2::new(left_pad, pill_h));
                            let (fr, _) = ui.allocate_exact_size(
                                Vec2::new(fw, pill_h),
                                egui::Sense::hover(),
                            );
                            collected_pills.push(fr);
                            let f_focused = ctx.memory(|m| m.has_focus(Id::new("os_filter_edit")));
                            theme::paint_liquid_glass_panel(
                                ui.painter(),
                                fr,
                                GlassDrawParams::pill(16.0, t.dark, glass_op, t.surface),
                                t.border.gamma_multiply(0.80),
                                glass_on,
                            );
                            if f_focused {
                                ui.painter().rect_stroke(
                                    fr.shrink(0.75),
                                    CornerRadius::same(15),
                                    Stroke::new(1.4, t.accent),
                                    StrokeKind::Middle,
                                );
                            }
                            let mag_r = Rect::from_min_size(
                                Pos2::new(fr.left() + 9.0, fr.center().y - 6.0),
                                Vec2::splat(12.0),
                            );
                            theme::draw_sf(
                                ui.painter(),
                                SfSymbol::MagnifyingGlass,
                                mag_r,
                                12.0,
                                t.secondary,
                            );
                            let clear_sp = if self.filter_text.is_empty() { 8.0 } else { 22.0 };
                            let edit_r = Rect::from_min_max(
                                Pos2::new(mag_r.right() + 5.0, fr.top() + 3.0),
                                Pos2::new(
                                    (fr.right() - clear_sp).max(mag_r.right() + 24.0),
                                    fr.bottom() - 2.0,
                                ),
                            );
                            let mut fchild = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(edit_r)
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            let mut output = egui::TextEdit::singleline(&mut self.filter_text)
                                .id(Id::new("os_filter_edit"))
                                .frame(false)
                                .desired_width(edit_r.width())
                                .hint_text(RichText::new("Filter…").size(11.5).color(t.secondary))
                                .show(&mut fchild);
                            let resp = output.response;
                            theme::attach_text_edit_context_menu(&resp, &mut self.filter_text, false);
                            match self.focus_filter_req {
                                FilterFocusReq::None => {}
                                FilterFocusReq::SelectAll => {
                                    resp.request_focus();
                                    let n = self.filter_text.chars().count();
                                    output.state.cursor.set_char_range(Some(
                                        egui::text::CCursorRange::two(
                                            egui::text::CCursor::new(0),
                                            egui::text::CCursor::new(n),
                                        ),
                                    ));
                                    output.state.store(ctx, resp.id);
                                    self.focus_filter_req = FilterFocusReq::None;
                                }
                                FilterFocusReq::CursorEnd => {
                                    resp.request_focus();
                                    let n = self.filter_text.chars().count();
                                    output.state.cursor.set_char_range(Some(
                                        egui::text::CCursorRange::one(
                                            egui::text::CCursor::new(n),
                                        ),
                                    ));
                                    output.state.store(ctx, resp.id);
                                    self.focus_filter_req = FilterFocusReq::None;
                                }
                            }
                            if resp.has_focus() {
                                let (esc, enter, down) = fchild.input(|i| {
                                    (
                                        i.key_pressed(Key::Escape),
                                        i.key_pressed(Key::Enter),
                                        i.key_pressed(Key::ArrowDown),
                                    )
                                });
                                if esc {
                                    self.filter_text.clear();
                                    resp.surrender_focus();
                                } else if enter || down {
                                    resp.surrender_focus();
                                    self.focus_region = FocusRegion::Explorer;
                                    self.ensure_rows_cache();
                                    if let Some(&first_idx) = self.cached_filtered_tracks.first() {
                                        self.selected.clear();
                                        self.selected_folders.clear();
                                        self.selected.insert(first_idx);
                                        self.anchor_row = Some(first_idx);
                                        if enter {
                                            if let Some(tr) = self.tracks.get(first_idx) {
                                                filter_play_first = Some(tr.path.clone());
                                            }
                                        }
                                    }
                                }
                            }
                            if !self.filter_text.is_empty() {
                                let clr_r = Rect::from_center_size(
                                    Pos2::new(fr.right() - 12.0, fr.center().y),
                                    Vec2::splat(15.0),
                                );
                                let clr_resp = ui.interact(
                                    clr_r,
                                    Id::new("os_filter_clr_hidden"),
                                    egui::Sense::click(),
                                );
                                if clr_resp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                theme::draw_sf(
                                    ui.painter(),
                                    SfSymbol::Xmark,
                                    clr_r,
                                    9.5,
                                    if clr_resp.hovered() { t.text } else { t.secondary },
                                );
                                if clr_resp.clicked() {
                                    self.filter_text.clear();
                                }
                            }
                        }
                    }

                    // Right-aligned Floating Glass Pill: Content Zoom % + Visualizer Position + Settings
                    let gap_w = (ui.available_width() - right_pill_w).max(0.0);
                    if gap_w > 0.0 {
                        ui.allocate_space(Vec2::new(gap_w, pill_h));
                    }
                    if let Some(p) = filter_play_first {
                        self.play_path(&p, ctx);
                    }
                    let (rr, _) = ui.allocate_exact_size(
                        Vec2::new(right_pill_w, pill_h),
                        egui::Sense::hover(),
                    );
                    collected_pills.push(rr);
                    theme::paint_liquid_glass_panel(
                        ui.painter(),
                        rr,
                        GlassDrawParams::pill(16.0, t.dark, glass_op, t.surface),
                        t.border.gamma_multiply(0.80),
                        glass_on,
                    );

                    let mut rchild = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rr.shrink2(Vec2::new(8.0, 3.0)))
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    rchild.spacing_mut().item_spacing.x = 4.0;

                    // Compact Zoom % chip (click resets to 100%)
                    let (zr, zresp) = rchild
                        .allocate_exact_size(Vec2::new(44.0, 24.0), egui::Sense::click());
                    if zresp.hovered() {
                        rchild.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        theme::paint_squircle_filled(
                            rchild.painter(),
                            zr,
                            11.0,
                            if t.dark {
                                Color32::from_white_alpha(22)
                            } else {
                                Color32::from_black_alpha(16)
                            },
                        );
                    }
                    rchild.painter().text(
                        zr.center(),
                        Align2::CENTER_CENTER,
                        &zoom_str,
                        FontId::proportional(11.5),
                        if (self.cfg.content_zoom - 1.0).abs() > 0.01 {
                            t.accent
                        } else {
                            t.text.gamma_multiply(0.88)
                        },
                    );
                    if zresp.clicked() {
                        reset_zoom = true;
                    }
                    zresp.on_hover_text("Content Zoom (Ctrl+Wheel / Ctrl+=/- · click to reset to 100%)");

                    // Subtle vertical hair divider
                    let sep_x = zr.right() + 2.0;
                    rchild.painter().line_segment(
                        [Pos2::new(sep_x, rr.top() + 8.0), Pos2::new(sep_x, rr.bottom() - 8.0)],
                        Stroke::new(
                            1.0,
                            if t.dark {
                                Color32::from_white_alpha(26)
                            } else {
                                Color32::from_black_alpha(22)
                            },
                        ),
                    );
                    rchild.add_space(2.0);

                    // Visualizer Position cycler (`Top` / `Bottom` / `Compact`)
                    let (vr, vresp) = rchild
                        .allocate_exact_size(Vec2::new(62.0, 24.0), egui::Sense::click());
                    if vresp.hovered() {
                        rchild.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        theme::paint_squircle_filled(
                            rchild.painter(),
                            vr,
                            11.0,
                            if t.dark {
                                Color32::from_white_alpha(22)
                            } else {
                                Color32::from_black_alpha(16)
                            },
                        );
                    }
                    rchild.painter().text(
                        vr.center(),
                        Align2::CENTER_CENTER,
                        vis_pos_lbl,
                        FontId::proportional(11.5),
                        t.text.gamma_multiply(0.88),
                    );
                    if vresp.clicked() {
                        cycle_vis_pos = true;
                    }
                    vresp.on_hover_text(vis_pos_hover);

                    // Settings gear icon trigger
                    let (sr, sresp) =
                        rchild.allocate_exact_size(Vec2::splat(24.0), egui::Sense::click());
                    if sresp.hovered() {
                        rchild.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        theme::paint_squircle_filled(
                            rchild.painter(),
                            sr,
                            12.0,
                            if t.dark {
                                Color32::from_white_alpha(22)
                            } else {
                                Color32::from_black_alpha(16)
                            },
                        );
                    }
                    theme::draw_sf(
                        rchild.painter(),
                        SfSymbol::Gearshape,
                        sr,
                        13.5,
                        if sresp.hovered() {
                            t.text
                        } else {
                            t.text.gamma_multiply(0.85)
                        },
                    );
                    if sresp.clicked() {
                        open_settings = true;
                    }
                    sresp.on_hover_text("Preferences (Ctrl+,)");
                });
            });

        self.footer_pill_rects = collected_pills;

        if reset_zoom {
            self.adjust_content_zoom(1.0);
        }
        if cycle_vis_pos {
            self.cfg.visualizer_position = self.cfg.visualizer_position.next();
            self.mark_cfg_dirty();
            let msg = if self.auto_compact_active
                && self.cfg.visualizer_position != VisualizerPosition::Hidden
            {
                format!(
                    "Layout: {} (auto-compact while window is small)",
                    self.cfg.visualizer_position.label()
                )
            } else {
                format!("Layout: {}", self.cfg.visualizer_position.label())
            };
            self.notify(msg, false);
        }
        if open_settings {
            self.open_settings(SettingsTab::Appearance);
        }
    }
}

/// Computes the active visualizer / player layout for the current Music pane dimensions.
///
/// - If the user explicitly chose `VisualizerPosition::Hidden` (Compact Playbar), this ALWAYS
///   stays `Hidden` regardless of how large the window grows.
/// - Otherwise (`Top`, `Bottom`, or `Showcase`), automatically falls back to `Hidden` (Compact
///   Playbar) whenever the pane is too narrow (`< 540px`) or too short to fit both the dense
///   visualizer/showcase and a usable track list, with `30px` hysteresis to prevent border flicker.
pub fn compute_effective_visualizer_position(
    preferred: VisualizerPosition,
    stack_len: usize,
    pane_w: f32,
    pane_h: f32,
    was_auto_compact: bool,
) -> (VisualizerPosition, bool) {
    if preferred == VisualizerPosition::Hidden {
        return (VisualizerPosition::Hidden, false);
    }

    const MIN_W_ENTER: f32 = 540.0;
    const HYSTERESIS: f32 = 30.0;
    const MIN_LIST_H: f32 = 240.0;

    let dense_player_h = match preferred {
        VisualizerPosition::Top | VisualizerPosition::Bottom => {
            let stack_h = visualizers::stack_total_height(stack_len.max(1));
            let transport_h = if (pane_w - 20.0) >= 820.0 { 30.0 } else { 64.0 };
            46.0 + 36.0 + stack_h + transport_h + 16.0
        }
        VisualizerPosition::Showcase => {
            let card_h = if pane_w < 840.0 { 216.0 } else { 196.0 };
            46.0 + card_h + 10.0
        }
        VisualizerPosition::Hidden => unreachable!(),
    };

    let min_h_enter = dense_player_h + MIN_LIST_H;
    let enter_compact = if was_auto_compact {
        pane_w < (MIN_W_ENTER + HYSTERESIS) || pane_h < (min_h_enter + HYSTERESIS)
    } else {
        pane_w < MIN_W_ENTER || pane_h < min_h_enter
    };

    if enter_compact {
        (VisualizerPosition::Hidden, true)
    } else {
        (preferred, false)
    }
}

fn unique_dest_path(dest_dir: &Path, src: &Path) -> PathBuf {
    let fname = src
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("item"));
    let base_dst = dest_dir.join(&fname);
    if !base_dst.exists() {
        return base_dst;
    }
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("item");
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    for n in 2..10_000 {
        let cand = dest_dir.join(format!("{stem} ({n}){ext}"));
        if !cand.exists() {
            return cand;
        }
    }
    base_dst
}

fn copy_path_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            let child_src = entry.path();
            let child_dst = dst.join(entry.file_name());
            copy_path_recursive(&child_src, &child_dst)?;
        }
        Ok(())
    } else {
        std::fs::copy(src, dst)?;
        Ok(())
    }
}

fn build_path_segments(path: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut acc = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => {
                acc.push(p.as_os_str());
                let lbl = p
                    .as_os_str()
                    .to_string_lossy()
                    .trim_end_matches('\\')
                    .to_string();
                let mut target = acc.clone();
                target.push("\\");
                out.push((lbl, target));
            }
            Component::RootDir => {
                acc.push(comp.as_os_str());
                if out.is_empty() {
                    out.push(("/".to_string(), acc.clone()));
                }
            }
            Component::Normal(s) => {
                acc.push(s);
                out.push((s.to_string_lossy().to_string(), acc.clone()));
            }
            _ => {}
        }
    }
    if out.is_empty() {
        out.push((path.display().to_string(), path.to_path_buf()));
    }
    out
}

fn format_bpm_key(bpm: &str, key: &str) -> String {
    let b = bpm.trim();
    let k = key.trim();
    match (b.is_empty(), k.is_empty()) {
        (true, true) => "—".to_string(),
        (false, true) => b.to_string(),
        (true, false) => k.to_string(),
        (false, false) => format!("{b} · {k}"),
    }
}

fn decode_cover_texture(bytes: &[u8], ctx: &egui::Context) -> Option<TextureHandle> {
    let img = image::load_from_memory(bytes).ok()?;
    let thumb = img.thumbnail(512, 512).to_rgba8();
    let size = [thumb.width() as usize, thumb.height() as usize];
    let cimg = egui::ColorImage::from_rgba_unmultiplied(size, thumb.as_raw());
    Some(ctx.load_texture("opensound_active_cover", cimg, TextureOptions::LINEAR))
}

fn paint_clipped_text(
    p: &egui::Painter,
    rect: Rect,
    text: &str,
    font: FontId,
    color: Color32,
    align: Align,
) {
    if !rect.is_positive() {
        return;
    }
    let mut job = egui::text::LayoutJob::single_section(
        text.to_string(),
        egui::text::TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    job.wrap = egui::text::TextWrapping {
        max_width: rect.width(),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = p.layout_job(job);
    let x = match align {
        Align::Max => (rect.right() - galley.size().x).max(rect.left()),
        Align::Center => rect.center().x - galley.size().x * 0.5,
        Align::Min => rect.left(),
    };
    p.with_clip_rect(rect).galley(
        Pos2::new(x, rect.center().y - galley.size().y * 0.5),
        galley,
        Color32::TRANSPARENT,
    );
}

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_duration_tenths(secs: f64) -> String {
    let total_tenths = (secs.max(0.0) * 10.0).round() as u64;
    let tenths = total_tenths % 10;
    let total_s = total_tenths / 10;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{tenths}")
    } else {
        format!("{m}:{s:02}.{tenths}")
    }
}

fn format_duration_short(secs: f64) -> String {
    let total_s = secs.max(0.0).round() as u64;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn format_system_time(st: SystemTime) -> String {
    let dt: DateTime<Local> = st.into();
    dt.format("%m/%d/%Y %I:%M %p").to_string()
}

fn enumerate_drives() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetLogicalDrives() -> u32;
        }
        let mask = unsafe { GetLogicalDrives() };
        let mut out = Vec::new();
        for i in 0..26u32 {
            if (mask & (1 << i)) != 0 {
                let letter = (b'A' + i as u8) as char;
                out.push(PathBuf::from(format!("{letter}:\\")));
            }
        }
        out
    }
    #[cfg(not(windows))]
    {
        let mut out = Vec::new();
        for letter in b'A'..=b'Z' {
            let p = PathBuf::from(format!("{}:\\", letter as char));
            if p.exists() {
                out.push(p);
            }
        }
        out
    }
}

fn compact_playbar_rect(pane: Rect) -> Rect {
    let pad_x = 10.0;
    let bar_h = 58.0;
    let card_bottom = pane.bottom() - 8.0;
    let card_top = (card_bottom - bar_h).max(pane.top() + 80.0);
    Rect::from_min_max(
        Pos2::new(pane.left() + pad_x, card_top),
        Pos2::new((pane.right() - pad_x).max(pane.left() + 240.0), card_bottom),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::VisualizerColorPreset;

    #[test]
    fn right_click_label_formatter_omits_one_and_shows_multi_count() {
        assert_eq!(format_count_label("Copy", 0), "Copy");
        assert_eq!(format_count_label("Copy", 1), "Copy");
        assert_eq!(format_count_label("Detect BPM & Key", 1), "Detect BPM & Key");
        assert_eq!(format_count_label("Rename", 1), "Rename");
        assert_eq!(format_count_label("Copy", 3), "Copy (3)");
        assert_eq!(format_count_label("Edit Tags", 4), "Edit Tags (4)");
        assert_eq!(
            format_count_label("Detect BPM & Key", 5),
            "Detect BPM & Key (5)"
        );
    }

    #[test]
    fn responsive_narrow_window_clamps_never_panic() {
        for sw in [0.0f32, 80.0, 140.0, 360.0, 420.0, 680.0, 1920.0, 2560.0] {
            let tw = safe_toast_width(64, sw);
            assert!(tw.is_finite() && tw >= 120.0);
            let sbw = safe_sidebar_width(240.0, sw);
            assert!(sbw.is_finite() && sbw >= 165.0);
            if sw >= 420.0 {
                assert!(
                    sbw <= sw * 0.40 + 1.0,
                    "Sidebar width {sbw} exceeded 40% of screen width {sw}"
                );
            }
        }
    }

    #[test]
    fn path_segments_split_windows_paths_cleanly() {
        let segs = build_path_segments(Path::new(r"C:\Users\Mari\Desktop\Beats"));
        let labels: Vec<&str> = segs.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, vec!["C:", "Users", "Mari", "Desktop", "Beats"]);
        assert_eq!(segs[0].1, PathBuf::from(r"C:\"));
        assert_eq!(segs[4].1, PathBuf::from(r"C:\Users\Mari\Desktop\Beats"));
    }

    #[test]
    fn visualizer_color_resolution_eliminates_orange_and_preserves_contrast() {
        let dark = TahoeTheme::dark();
        let light = TahoeTheme::light();
        let mut cfg = AppConfig::default();

        // System Accent must use Tahoe Blue, NOT hardcoded orange!
        cfg.visualizer_color = VisualizerColorPreset::Accent;
        let (_, _, head_dark) = visualizers::resolve_visualizer_colors(&cfg, &dark);
        let (_, _, head_light) = visualizers::resolve_visualizer_colors(&cfg, &light);
        assert_eq!(head_dark, dark.accent);
        assert_eq!(head_light, light.accent);

        // Monochrome must use crisp white in dark mode and deep graphite in light mode!
        cfg.visualizer_color = VisualizerColorPreset::Monochrome;
        let (_, _, mono_dark) = visualizers::resolve_visualizer_colors(&cfg, &dark);
        let (_, _, mono_light) = visualizers::resolve_visualizer_colors(&cfg, &light);
        assert!(visualizers::color_luma(mono_dark) > 220.0);
        assert!(visualizers::color_luma(mono_light) < 50.0);

        // All swatches & custom RGB maintain crisp label contrast
        cfg.visualizer_custom_rgb = [0xFF, 0xEA, 0x00];
        for theme in [&dark, &light] {
            for &swatch in VisualizerColorPreset::SWATCHES
                .iter()
                .chain(std::iter::once(&VisualizerColorPreset::Custom))
            {
                cfg.visualizer_color = swatch;
                let (played, unplayed, head) = visualizers::resolve_visualizer_colors(&cfg, theme);
                assert_eq!(played.a(), 255);
                assert_eq!(unplayed.a(), 255);
                assert_eq!(head.a(), 255);
                let fg = visualizers::contrast_text_on(head);
                let diff = (visualizers::color_luma(fg) - visualizers::color_luma(head)).abs();
                assert!(
                    diff >= 60.0,
                    "Playhead tag contrast too low ({diff}) for {swatch:?} (dark={})",
                    theme.dark
                );
            }
        }
    }

    #[test]
    fn type_to_filter_extracts_printable_chars_and_preserves_space_slash_and_modifiers() {
        let none = egui::Modifiers::NONE;
        assert_eq!(
            extract_type_to_filter_text(&[Event::Text("a".into())], none),
            "a"
        );
        assert_eq!(
            extract_type_to_filter_text(&[Event::Text("Ace140".into())], none),
            "Ace140"
        );
        // Space must stay reserved for Play/Pause; slash focuses without typing '/'
        assert_eq!(
            extract_type_to_filter_text(&[Event::Text(" ".into())], none),
            ""
        );
        assert_eq!(
            extract_type_to_filter_text(&[Event::Text("/".into())], none),
            ""
        );
        assert_eq!(
            extract_type_to_filter_text(&[Event::Text("\n\t\x1b".into())], none),
            ""
        );
        // Ctrl / Alt combos must NEVER trigger type-to-filter
        let ctrl = egui::Modifiers {
            command: true,
            ctrl: true,
            ..Default::default()
        };
        let alt = egui::Modifiers {
            alt: true,
            ..Default::default()
        };
        assert_eq!(
            extract_type_to_filter_text(&[Event::Text("f".into())], ctrl),
            ""
        );
        assert_eq!(
            extract_type_to_filter_text(&[Event::Text("d".into())], alt),
            ""
        );
    }

    #[test]
    fn responsive_visualizer_auto_compacts_when_small_and_respects_manual_compact() {
        // 1. User explicitly chose Compact (`Hidden`): NEVER restores dense UI even when huge!
        assert_eq!(
            compute_effective_visualizer_position(VisualizerPosition::Hidden, 2, 1920.0, 1080.0, false),
            (VisualizerPosition::Hidden, false)
        );
        assert_eq!(
            compute_effective_visualizer_position(VisualizerPosition::Hidden, 1, 2560.0, 1440.0, true),
            (VisualizerPosition::Hidden, false)
        );

        // 2. Large pane preserves preferred dense layout (Top / Bottom / Showcase)
        assert_eq!(
            compute_effective_visualizer_position(VisualizerPosition::Bottom, 2, 935.0, 1016.0, false),
            (VisualizerPosition::Bottom, false)
        );
        assert_eq!(
            compute_effective_visualizer_position(VisualizerPosition::Showcase, 1, 900.0, 720.0, false),
            (VisualizerPosition::Showcase, false)
        );

        // 3. Narrow window (< 540px pane width) auto-compacts; hysteresis holds until >= 570px
        assert_eq!(
            compute_effective_visualizer_position(VisualizerPosition::Top, 1, 500.0, 900.0, false),
            (VisualizerPosition::Hidden, true)
        );
        assert_eq!(
            compute_effective_visualizer_position(VisualizerPosition::Top, 1, 555.0, 900.0, true),
            (VisualizerPosition::Hidden, true)
        );
        assert_eq!(
            compute_effective_visualizer_position(VisualizerPosition::Top, 1, 580.0, 900.0, true),
            (VisualizerPosition::Top, false)
        );

        // 4. Short window auto-compacts (adapts to stacked visualizer count!) and restores when tall again
        //    2 stacked visualizers need ~538px (wide) -> 500px quarter-tile auto-compacts, 580px restores
        assert_eq!(
            compute_effective_visualizer_position(VisualizerPosition::Bottom, 2, 900.0, 500.0, false),
            (VisualizerPosition::Hidden, true)
        );
        assert_eq!(
            compute_effective_visualizer_position(VisualizerPosition::Bottom, 2, 900.0, 580.0, true),
            (VisualizerPosition::Bottom, false)
        );
        //    Showcase auto-compacts when short and restores when enlarged
        assert_eq!(
            compute_effective_visualizer_position(VisualizerPosition::Showcase, 1, 900.0, 450.0, false),
            (VisualizerPosition::Hidden, true)
        );
        assert_eq!(
            compute_effective_visualizer_position(VisualizerPosition::Showcase, 1, 900.0, 530.0, true),
            (VisualizerPosition::Showcase, false)
        );
    }

    #[test]
    fn compact_playbar_rect_aligns_bottom_flush_with_sidebar() {
        let pane = Rect::from_min_max(Pos2::new(220.0, 0.0), Pos2::new(1240.0, 780.0));
        let card = compact_playbar_rect(pane);
        assert!((card.bottom() - (pane.bottom() - 8.0)).abs() < 1e-4);
        assert!((card.height() - 58.0).abs() < 1e-4);
        assert!((card.left() - (pane.left() + 10.0)).abs() < 1e-4);
        assert!((card.right() - (pane.right() - 10.0)).abs() < 1e-4);

        // Short pane keeps bottom pinned without collapsing negative height
        let short = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(400.0, 180.0));
        let sc = compact_playbar_rect(short);
        assert!((sc.bottom() - (short.bottom() - 8.0)).abs() < 1e-4);
        assert!(sc.height() > 50.0);
    }
}
