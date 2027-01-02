//! Liquid Glass modal overlays for OpenSound:
//! - Tag Editor (single & multi-file batch, dual-chunk WAV tags, cover art, online lookup, BPM & Key)
//! - Batch Rename (Find/Replace, Prefix/Suffix, Numbering, Case, Tag-to-Filename)
//! - Download & Convert Pane (`yt-dlp` / `spotDL` + FFmpeg converter)
//! - Preferences (Appearance, Playback, Convert, General)

use crate::analyzer::{self, AnalysisResult};
use crate::config::{
    AppConfig, DownloadFormat, PlaylistMode, ThemeMode, VisualizerColorPreset, VisualizerPosition,
    VisualizerPreset,
};
use crate::converter::{
    AudioBitrate, ChannelsOption, ConvertFormat, ConvertJobRequest, ConvertOptions,
    ConverterManager, SampleRateOption,
};
use crate::discord_rpc::RpcConnectionStatus;
use crate::downloader::{
    DownloadEngine, DownloadJobRequest, DownloadManager, InstallToolTarget, ToolInstaller,
    ToolStatus,
};
use crate::liquid_glass_gl::GlassDrawParams;
use crate::metadata_lookup::{self, LookupProvider, LookupSource, OnlineTrackMatch};
use crate::rename::{self, BulkRenameSpec, NumberingMode, RenameCaseMode, RenamePreviewItem};
use crate::sf_svg::SfSymbol;
use crate::tags::{self, TagPatch, TrackTags};
use crate::theme::{self, TahoeTheme};
use crate::tray;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Id, Layout, Margin, Order, Pos2, Rect,
    RichText, Stroke, TextureHandle, TextureOptions, Ui, Vec2,
};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Appearance,
    Playback,
    MediaStudio,
    Integrations,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudioTab {
    Download,
    Convert,
}

#[derive(Default)]
struct AsyncLookupState {
    searching: bool,
    results: Vec<OnlineTrackMatch>,
    error: Option<String>,
    cover_downloading: bool,
    downloaded_cover: Option<Vec<u8>>,
    cover_error: Option<String>,
    enriched_album: Option<String>,
}

#[derive(Default)]
struct AsyncAnalyzeState {
    running: bool,
    result: Option<Result<AnalysisResult, String>>,
}

pub struct TagEditorState {
    pub paths: Vec<PathBuf>,
    pub has_wav: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub track: String,
    pub disc: String,
    pub year: String,
    pub genre: String,
    pub bpm: String,
    pub key: String,
    pub comment: String,
    /// Tracks which fields the user actively touched in multi-file batch mode.
    pub touched: [bool; 11],
    pub mixed: [bool; 11],
    pub cover_bytes: Option<Vec<u8>>,
    pub cover_tex: Option<TextureHandle>,
    pub cover_changed: bool,
    /// Exact online artwork URL chosen via Tag Editor lookup (Genius / iTunes / Deezer)
    /// so Discord RPC displays it immediately without needing to re-query.
    pub applied_cover_url: Option<String>,
    pub error: Option<String>,

    // Online Lookup (defaults to Genius automatically when a Genius API token is configured)
    pub lookup_query: String,
    pub lookup_provider: LookupProvider,
    lookup_async: Arc<Mutex<AsyncLookupState>>,
    lookup_results: Vec<OnlineTrackMatch>,
    lookup_thumbs: Vec<Option<TextureHandle>>,
    lookup_error: Option<String>,
    lookup_expanded: bool,

    // Async BPM & Key DSP analyzer
    analyze_async: Arc<Mutex<AsyncAnalyzeState>>,
    analyze_status: Option<String>,
}

impl TagEditorState {
    pub fn open(items: &[(PathBuf, TrackTags)], genius_token: &str, ctx: &egui::Context) -> Self {
        let paths: Vec<PathBuf> = items.iter().map(|(p, _)| p.clone()).collect();
        let has_wav = paths.iter().any(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
        });

        let collect = |f: fn(&TrackTags) -> &str| -> (String, bool) {
            if items.is_empty() {
                return (String::new(), false);
            }
            let first = f(&items[0].1);
            if items.iter().all(|(_, t)| f(t) == first) {
                (first.to_string(), false)
            } else {
                (String::new(), true)
            }
        };

        let (title, m0) = collect(|t| &t.title);
        let (artist, m1) = collect(|t| &t.artist);
        let (album, m2) = collect(|t| &t.album);
        let (album_artist, m3) = collect(|t| &t.album_artist);
        let (track, m4) = collect(|t| &t.track);
        let (disc, m5) = collect(|t| &t.disc);
        let (year, m6) = collect(|t| &t.year);
        let (genre, m7) = collect(|t| &t.genre);
        let (bpm, m8) = collect(|t| &t.bpm);
        let (key, m9) = collect(|t| &t.key);
        let (comment, m10) = collect(|t| &t.comment);

        let cover_bytes = items.first().and_then(|(p, _)| tags::read_cover_art(p));
        let cover_tex = cover_bytes
            .as_deref()
            .and_then(|b| decode_cover_texture(ctx, "opensound_cover_preview", b, 256));

        let lookup_query = items
            .first()
            .map(|(p, t)| metadata_lookup::default_query_for_track(p, t))
            .unwrap_or_default();

        let is_single = items.len() == 1;
        Self {
            paths,
            has_wav,
            title,
            artist,
            album,
            album_artist,
            track,
            disc,
            year,
            genre,
            bpm,
            key,
            comment,
            touched: [is_single; 11],
            mixed: [m0, m1, m2, m3, m4, m5, m6, m7, m8, m9, m10],
            cover_bytes,
            cover_tex,
            cover_changed: false,
            applied_cover_url: None,
            error: None,
            lookup_query,
            lookup_provider: LookupProvider::default_for_token(genius_token),
            lookup_async: Arc::new(Mutex::new(AsyncLookupState::default())),
            lookup_results: Vec::new(),
            lookup_thumbs: Vec::new(),
            lookup_error: None,
            lookup_expanded: false,
            analyze_async: Arc::new(Mutex::new(AsyncAnalyzeState::default())),
            analyze_status: None,
        }
    }

    pub fn build_patch(&self) -> TagPatch {
        let single = self.paths.len() == 1;
        let pick = |idx: usize, val: &String| -> Option<String> {
            if single || self.touched[idx] {
                Some(val.clone())
            } else {
                None
            }
        };
        TagPatch {
            title: pick(0, &self.title),
            artist: pick(1, &self.artist),
            album: pick(2, &self.album),
            album_artist: pick(3, &self.album_artist),
            track: pick(4, &self.track),
            disc: pick(5, &self.disc),
            year: pick(6, &self.year),
            genre: pick(7, &self.genre),
            bpm: pick(8, &self.bpm),
            key: pick(9, &self.key),
            comment: pick(10, &self.comment),
            cover_art: if self.cover_changed {
                Some(self.cover_bytes.clone())
            } else {
                None
            },
        }
    }

    fn trigger_lookup(&mut self, genius_token: &str, ctx: &egui::Context) {
        let q = self.lookup_query.trim().to_string();
        if q.is_empty() {
            self.lookup_error = Some("Enter a song title or artist first.".into());
            return;
        }
        self.lookup_expanded = true;
        self.lookup_error = None;
        self.lookup_results.clear();
        self.lookup_thumbs.clear();

        let state = Arc::clone(&self.lookup_async);
        if let Ok(mut g) = state.lock() {
            g.searching = true;
            g.results.clear();
            g.error = None;
        }
        let tok = genius_token.to_string();
        let provider = self.lookup_provider;
        let ctx = ctx.clone();
        thread::Builder::new()
            .name("opensound-lookup".into())
            .spawn(move || {
                let res = metadata_lookup::search_with_provider(&q, provider, &tok);
                if let Ok(mut g) = state.lock() {
                    g.searching = false;
                    match res {
                        Ok(list) => {
                            if list.is_empty() {
                                g.error = Some(format!(
                                    "No matches found on {}.",
                                    if provider == LookupProvider::All {
                                        "Genius / iTunes / Deezer"
                                    } else {
                                        provider.label()
                                    }
                                ));
                            } else {
                                g.results = list;
                            }
                        }
                        Err(e) => g.error = Some(e),
                    }
                }
                ctx.request_repaint();
            })
            .ok();
    }

    fn apply_match(&mut self, m: &OnlineTrackMatch, genius_token: &str, ctx: &egui::Context) {
        if !m.title.is_empty() {
            self.title = m.title.clone();
            self.touched[0] = true;
        }
        if !m.artist.is_empty() {
            self.artist = m.artist.clone();
            self.touched[1] = true;
        }
        if !m.album.is_empty() {
            self.album = m.album.clone();
            self.touched[2] = true;
        }
        if !m.year.is_empty() {
            self.year = m.year.clone();
            self.touched[6] = true;
        }
        if !m.genre.is_empty() {
            self.genre = m.genre.clone();
            self.touched[7] = true;
        }
        if let Some(ref b) = m.bpm {
            self.bpm = b.clone();
            self.touched[8] = true;
        }
        // Remember exact Genius/iTunes/Deezer artwork URL for Discord RPC
        self.applied_cover_url = m
            .cover_url
            .as_deref()
            .filter(|u| metadata_lookup::is_valid_cover_url(u))
            .or_else(|| {
                m.thumb_url
                    .as_deref()
                    .filter(|u| metadata_lookup::is_valid_cover_url(u))
            })
            .map(str::to_string);
        // Immediately preview thumbnail while high-res 1000x1000 cover art downloads in background
        if let Some(ref tb) = m.thumb_bytes {
            self.cover_tex = decode_cover_texture(ctx, "opensound_cover_preview", tb, 256);
            self.cover_bytes = Some(tb.clone());
            self.cover_changed = true;
        }
        if let Some(url) = m.cover_url.clone() {
            let state = Arc::clone(&self.lookup_async);
            if let Ok(mut g) = state.lock() {
                g.cover_downloading = true;
                g.downloaded_cover = None;
                g.cover_error = None;
            }
            let ctx = ctx.clone();
            thread::Builder::new()
                .name("opensound-cover-dl".into())
                .spawn(move || {
                    let res = metadata_lookup::download_image_bytes(&url);
                    if let Ok(mut g) = state.lock() {
                        g.cover_downloading = false;
                        match res {
                            Ok(bytes) => g.downloaded_cover = Some(bytes),
                            Err(e) => g.cover_error = Some(e),
                        }
                    }
                    ctx.request_repaint();
                })
                .ok();
        }
        // Enrich Album name from Genius `/songs/{id}` when applying a Genius search match
        if m.source == LookupSource::Genius && m.album.is_empty() {
            if let Some(song_id) = m.song_id {
                let tok = genius_token.trim().to_string();
                if !tok.is_empty() {
                    let state = Arc::clone(&self.lookup_async);
                    let ctx = ctx.clone();
                    thread::Builder::new()
                        .name("opensound-genius-album".into())
                        .spawn(move || {
                            if let Some(album) = metadata_lookup::fetch_genius_song_album(song_id, &tok) {
                                if let Ok(mut g) = state.lock() {
                                    g.enriched_album = Some(album);
                                }
                                ctx.request_repaint();
                            }
                        })
                        .ok();
                }
            }
        }
    }

    fn trigger_bpm_key_detect(&mut self, ctx: &egui::Context) {
        let Some(path) = self.paths.first().cloned() else {
            return;
        };
        let state = Arc::clone(&self.analyze_async);
        if let Ok(mut g) = state.lock() {
            if g.running {
                return;
            }
            g.running = true;
            g.result = None;
        }
        self.analyze_status = Some("Analyzing BPM & Key…".into());
        let ctx = ctx.clone();
        thread::Builder::new()
            .name("opensound-dsp-analyze".into())
            .spawn(move || {
                let res = analyzer::analyze_file(&path);
                if let Ok(mut g) = state.lock() {
                    g.running = false;
                    g.result = Some(res);
                }
                ctx.request_repaint();
            })
            .ok();
    }

    fn poll_async(&mut self, ctx: &egui::Context) {
        if let Ok(mut g) = self.lookup_async.lock() {
            if !g.results.is_empty() {
                let list = std::mem::take(&mut g.results);
                self.lookup_thumbs = list
                    .iter()
                    .enumerate()
                    .map(|(i, m)| {
                        m.thumb_bytes.as_deref().and_then(|b| {
                            decode_cover_texture(ctx, &format!("lookup_thumb_{i}"), b, 64)
                        })
                    })
                    .collect();
                self.lookup_results = list;
            }
            if let Some(err) = g.error.take() {
                self.lookup_error = Some(err);
            }
            if let Some(bytes) = g.downloaded_cover.take() {
                self.cover_tex = decode_cover_texture(ctx, "opensound_cover_preview", &bytes, 256);
                self.cover_bytes = Some(bytes);
                self.cover_changed = true;
            }
            if let Some(err) = g.cover_error.take() {
                self.lookup_error = Some(format!("Cover download: {err}"));
            }
            if let Some(album) = g.enriched_album.take() {
                if !album.is_empty() {
                    self.album = album;
                    self.touched[2] = true;
                }
            }
        }

        if let Ok(mut g) = self.analyze_async.lock() {
            if let Some(res) = g.result.take() {
                match res {
                    Ok(ar) => {
                        let mut parts = Vec::new();
                        if let Some(b) = ar.bpm {
                            self.bpm = b.to_string();
                            self.touched[8] = true;
                            parts.push(format!("{b} BPM"));
                        }
                        if let Some(k) = ar.key {
                            self.key = k.clone();
                            self.touched[9] = true;
                            parts.push(k);
                        }
                        self.analyze_status = Some(if parts.is_empty() {
                            "Could not detect BPM/Key".into()
                        } else {
                            format!("Detected: {}", parts.join(" · "))
                        });
                    }
                    Err(e) => {
                        self.analyze_status = Some(format!("Analyze failed: {e}"));
                    }
                }
            }
        }
    }
}

pub struct BulkRenameModalState {
    pub items: Vec<(PathBuf, TrackTags)>,
    pub spec: BulkRenameSpec,
    pub error: Option<String>,
}

pub struct MediaStudioState {
    pub tab: StudioTab,
    // Downloader tab
    pub urls_input: String,
    pub engine: DownloadEngine,
    pub format: DownloadFormat,
    pub playlist_mode: PlaylistMode,
    pub output_dir: PathBuf,
    pub embed_metadata: bool,
    pub embed_thumbnail: bool,
    // Converter tab
    pub conv_files: Vec<PathBuf>,
    pub conv_opts: ConvertOptions,
    pub conv_same_dir: bool,
    pub conv_custom_dir: PathBuf,
}

impl MediaStudioState {
    pub fn new(cfg: &AppConfig, cur_dir: &Path) -> Self {
        let out_dir = cfg
            .downloader
            .default_output_dir
            .clone()
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| cur_dir.to_path_buf());
        Self {
            tab: StudioTab::Download,
            urls_input: String::new(),
            engine: DownloadEngine::Auto,
            format: cfg.downloader.default_format,
            playlist_mode: cfg.downloader.default_playlist_mode,
            output_dir: out_dir.clone(),
            embed_metadata: cfg.downloader.embed_metadata,
            embed_thumbnail: cfg.downloader.embed_thumbnail,
            conv_files: Vec::new(),
            conv_opts: ConvertOptions::default(),
            conv_same_dir: true,
            conv_custom_dir: out_dir,
        }
    }
}

pub enum StudioPaneAction {
    None,
    BackToMusic,
    StartDownloads { jobs: Vec<DownloadJobRequest> },
    StartConversions { jobs: Vec<ConvertJobRequest> },
    SavedFoldersChanged,
    InstallTool(InstallToolTarget),
}

pub struct SettingsModalState {
    pub tab: SettingsTab,
    pub detected_open_explorer: Option<PathBuf>,
    pub default_app_status: Option<(String, bool)>,
}

pub enum ActiveModal {
    None,
    Onboarding,
    TagEditor(TagEditorState),
    BulkRename(BulkRenameModalState),
    Settings(SettingsModalState),
}

pub enum ModalAction {
    None,
    Close,
    CompleteOnboarding,
    OpenOnboarding,
    StartSfProDownload,
    ReloadFonts,
    SaveTags {
        paths: Vec<PathBuf>,
        patch: TagPatch,
        cover_url: Option<String>,
    },
    GuessTagsAll { paths: Vec<PathBuf> },
    ApplyBulkRename { preview: Vec<RenamePreviewItem> },
    RecheckTools,
    InstallTool(InstallToolTarget),
    ConfigChanged {
        theme_dirty: bool,
        scale_dirty: bool,
        reload_dir: bool,
        audio_dirty: bool,
    },
}

fn decode_cover_texture(
    ctx: &egui::Context,
    name: &str,
    bytes: &[u8],
    max_side: u32,
) -> Option<TextureHandle> {
    let img = image::load_from_memory(bytes).ok()?;
    let thumb = img.thumbnail(max_side, max_side).to_rgba8();
    let size = [thumb.width() as usize, thumb.height() as usize];
    let cimg = egui::ColorImage::from_rgba_unmultiplied(size, thumb.as_raw());
    Some(ctx.load_texture(name, cimg, TextureOptions::LINEAR))
}

/// Native Win32 folder picker (`IFileOpenDialog` with `FOS_PICKFOLDERS`).
#[cfg(windows)]
pub fn pick_folder_dialog(title: &str, initial: Option<&Path>) -> Option<PathBuf> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName,
        FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> Option<PathBuf> {
            let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
            let opts = dlg.GetOptions().ok()?;
            dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)
                .ok()?;
            let t = HSTRING::from(title);
            let _ = dlg.SetTitle(PCWSTR(t.as_ptr()));
            if let Some(dir) = initial.filter(|d| d.is_dir()) {
                let ih = HSTRING::from(dir.to_string_lossy().as_ref());
                if let Ok(item) =
                    SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(ih.as_ptr()), None)
                {
                    let _ = dlg.SetFolder(&item);
                }
            }
            dlg.Show(None).ok()?;
            let item = dlg.GetResult().ok()?;
            let pw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let s = pw.to_string().ok();
            CoTaskMemFree(Some(pw.0 as *const std::ffi::c_void));
            s.map(PathBuf::from)
        })();
        if hr.is_ok() {
            CoUninitialize();
        }
        res
    }
}

#[cfg(not(windows))]
pub fn pick_folder_dialog(_title: &str, _initial: Option<&Path>) -> Option<PathBuf> {
    None
}

/// Native Win32 image file picker for album cover art.
#[cfg(windows)]
pub fn pick_image_dialog() -> Option<PathBuf> {
    use windows::core::{w, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH,
    };
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> Option<PathBuf> {
            let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
            let opts = dlg.GetOptions().ok()?;
            dlg.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST).ok()?;
            let _ = dlg.SetTitle(w!("Select Cover Art Image"));
            let specs = [COMDLG_FILTERSPEC {
                pszName: PCWSTR(w!("Images (*.png;*.jpg;*.jpeg;*.webp)").as_ptr()),
                pszSpec: PCWSTR(w!("*.png;*.jpg;*.jpeg;*.webp").as_ptr()),
            }];
            let _ = dlg.SetFileTypes(&specs);
            dlg.Show(None).ok()?;
            let item = dlg.GetResult().ok()?;
            let pw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let s = pw.to_string().ok();
            CoTaskMemFree(Some(pw.0 as *const std::ffi::c_void));
            s.map(PathBuf::from)
        })();
        if hr.is_ok() {
            CoUninitialize();
        }
        res
    }
}

#[cfg(not(windows))]
pub fn pick_image_dialog() -> Option<PathBuf> {
    None
}

/// Native Win32 executable picker (for custom OpenExplorer path in Preferences).
#[cfg(windows)]
pub fn pick_exe_dialog(title: &str) -> Option<PathBuf> {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH,
    };
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> Option<PathBuf> {
            let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
            let opts = dlg.GetOptions().ok()?;
            dlg.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST).ok()?;
            let t = HSTRING::from(title);
            let _ = dlg.SetTitle(PCWSTR(t.as_ptr()));
            let specs = [COMDLG_FILTERSPEC {
                pszName: PCWSTR(w!("Executables (*.exe)").as_ptr()),
                pszSpec: PCWSTR(w!("*.exe").as_ptr()),
            }];
            let _ = dlg.SetFileTypes(&specs);
            dlg.Show(None).ok()?;
            let item = dlg.GetResult().ok()?;
            let pw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let s = pw.to_string().ok();
            CoTaskMemFree(Some(pw.0 as *const std::ffi::c_void));
            s.map(PathBuf::from)
        })();
        if hr.is_ok() {
            CoUninitialize();
        }
        res
    }
}

#[cfg(not(windows))]
pub fn pick_exe_dialog(_title: &str) -> Option<PathBuf> {
    None
}

/// Native Win32 multi-file media picker (accepts all audio & video formats for the FFmpeg Converter).
#[cfg(windows)]
pub fn pick_media_files_dialog(initial: Option<&Path>) -> Vec<PathBuf> {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName,
        FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH,
    };
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> Vec<PathBuf> {
            let Ok(dlg): Result<IFileOpenDialog, _> =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)
            else {
                return Vec::new();
            };
            let Ok(opts) = dlg.GetOptions() else {
                return Vec::new();
            };
            if dlg
                .SetOptions(opts | FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST)
                .is_err()
            {
                return Vec::new();
            }
            let _ = dlg.SetTitle(w!("Select Audio or Video Files to Convert"));
            let specs = [
                COMDLG_FILTERSPEC {
                    pszName: PCWSTR(w!("Audio & Video (*.wav;*.flac;*.mp3;*.mp4;*.mkv;*.mov;*.webm;*.m4a;*.ogg;*.opus;*.aiff)").as_ptr()),
                    pszSpec: PCWSTR(w!("*.wav;*.flac;*.mp3;*.mp4;*.mkv;*.mov;*.webm;*.avi;*.m4a;*.aac;*.ogg;*.opus;*.aiff;*.aif;*.wma;*.alac").as_ptr()),
                },
                COMDLG_FILTERSPEC {
                    pszName: PCWSTR(w!("All Files (*.*)").as_ptr()),
                    pszSpec: PCWSTR(w!("*.*").as_ptr()),
                },
            ];
            let _ = dlg.SetFileTypes(&specs);
            if let Some(dir) = initial.filter(|d| d.is_dir()) {
                let ih = HSTRING::from(dir.to_string_lossy().as_ref());
                if let Ok(item) =
                    SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(ih.as_ptr()), None)
                {
                    let _ = dlg.SetFolder(&item);
                }
            }
            if dlg.Show(None).is_err() {
                return Vec::new();
            }
            let Ok(items) = dlg.GetResults() else {
                return Vec::new();
            };
            let count = items.GetCount().unwrap_or(0);
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count {
                if let Ok(it) = items.GetItemAt(i) {
                    if let Ok(pw) = it.GetDisplayName(SIGDN_FILESYSPATH) {
                        if let Ok(s) = pw.to_string() {
                            out.push(PathBuf::from(s));
                        }
                        CoTaskMemFree(Some(pw.0 as *const std::ffi::c_void));
                    }
                }
            }
            out
        })();
        if hr.is_ok() {
            CoUninitialize();
        }
        res
    }
}

#[cfg(not(windows))]
pub fn pick_media_files_dialog(_initial: Option<&Path>) -> Vec<PathBuf> {
    Vec::new()
}

/// Renders a Liquid Glass modal with both backdrop scrim and modal card at `Order::Middle`
/// (with `ctx.move_to_top` keeping the card strictly above the backdrop), so every `ComboBox`
/// dropdown and right-click `.context_menu(...)` popup at `Order::Foreground` floats cleanly
/// ON TOP of the modal with zero z-order occlusion!
#[allow(clippy::too_many_arguments)]
fn render_glass_modal(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    badge: Option<(&str, Color32)>,
    width: f32,
    height: f32,
    t: &TahoeTheme,
    glass_on: bool,
    glass_opacity: f32,
    body: impl FnOnce(&mut Ui, &mut bool),
) -> bool {
    let popup_open = ctx.memory(|m| m.any_popup_open());
    let mut close = !popup_open && ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let screen = ctx.screen_rect();
    let max_w = (screen.width() - 28.0).max(260.0);
    let max_h = (screen.height() - 28.0).max(220.0);
    let w = width.min(max_w);
    let h = height.min(max_h);
    let card_rect = Rect::from_center_size(screen.center(), Vec2::new(w, h));

    // Layer 1: Full-screen Modal Backdrop Scrim at `Order::Middle` (strictly blocks clicks/drags
    // behind the modal while staying underneath the card and underneath `Order::Foreground` popups).
    let scrim_alpha = if t.dark { 96 } else { 58 };
    egui::Area::new(Id::new(format!("{id}_backdrop")))
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(screen.size(), egui::Sense::click_and_drag());
            ui.painter()
                .rect_filled(r, CornerRadius::ZERO, Color32::from_black_alpha(scrim_alpha));
            if !popup_open
                && resp.clicked()
                && !resp.interact_pointer_pos().is_some_and(|p| card_rect.contains(p))
            {
                close = true;
            }
        });

    // Layer 2: Liquid Glass Card + Interactive Modal Content at `Order::Middle` (kept strictly
    // above the backdrop via `move_to_top`, leaving `Order::Foreground` free for ComboBox & context menus!)
    let content_area = egui::Area::new(Id::new(format!("{id}_content")))
        .order(Order::Middle)
        .fixed_pos(card_rect.min)
        .show(ctx, |ui| {
            theme::paint_liquid_glass_panel(
                ui.painter(),
                card_rect,
                GlassDrawParams::overlay(14.0, t.dark, glass_opacity, t.surface, true),
                t.border,
                glass_on,
            );
            ui.set_clip_rect(card_rect);
            let pad = if w < 460.0 { 12 } else { 18 };
            let pad_f = pad as f32;
            egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(Margin::same(pad))
                .show(ui, |ui| {
                    let inner_w = (w - pad_f * 2.0).max(220.0);
                    let inner_h = (h - pad_f * 2.0).max(180.0);
                    ui.set_min_size(Vec2::new(inner_w, inner_h));
                    ui.set_max_size(Vec2::new(inner_w, inner_h));

                    ui.horizontal(|ui| {
                        let show_badge = badge.is_some() && w >= 520.0;
                        let title_max = (inner_w - if show_badge { 230.0 } else { 44.0 }).max(100.0);
                        ui.add_sized(
                            Vec2::new(title_max, 24.0),
                            egui::Label::new(RichText::new(title).size(15.5).strong().color(t.text))
                                .truncate(),
                        );
                        if show_badge {
                            if let Some((b_txt, b_col)) = badge {
                                ui.add_space(4.0);
                                let bw = (b_txt.len() as f32 * 6.2 + 16.0).clamp(56.0, 210.0);
                                let (br, _) =
                                    ui.allocate_exact_size(Vec2::new(bw, 20.0), egui::Sense::hover());
                                theme::paint_squircle_filled(
                                    ui.painter(),
                                    br,
                                    10.0,
                                    b_col.gamma_multiply(0.20),
                                );
                                ui.painter().text(
                                    br.center(),
                                    egui::Align2::CENTER_CENTER,
                                    b_txt,
                                    egui::FontId::proportional(11.0),
                                    b_col,
                                );
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let (cr, cresp) =
                                ui.allocate_exact_size(Vec2::splat(24.0), egui::Sense::click());
                            if cresp.hovered() {
                                theme::paint_squircle_filled(ui.painter(), cr, 6.0, t.foreground);
                            }
                            theme::draw_sf(ui.painter(), SfSymbol::Xmark, cr, 14.0, t.secondary);
                            if cresp.clicked() {
                                close = true;
                            }
                        });
                    });

                    ui.add_space(6.0);
                    let sy = ui.cursor().top();
                    ui.painter().line_segment(
                        [
                            Pos2::new(card_rect.left() + pad_f, sy),
                            Pos2::new(card_rect.right() - pad_f, sy),
                        ],
                        Stroke::new(1.0, t.border.gamma_multiply(0.65)),
                    );
                    ui.add_space(8.0);

                    body(ui, &mut close);
                });
        });
    ctx.move_to_top(content_area.response.layer_id);

    close
}

fn primary_button(
    ui: &mut Ui,
    label: &str,
    t: &TahoeTheme,
    enabled: bool,
    glass_on: bool,
    glass_op: f32,
) -> egui::Response {
    let font = egui::FontId::proportional(12.0);
    let tw = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE)
        .size()
        .x;
    let w = (tw + 28.0).max(76.0);
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(w, 28.0),
        if enabled { egui::Sense::click() } else { egui::Sense::hover() },
    );
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if enabled {
        theme::paint_tahoe_glass_capsule(
            ui.painter(),
            rect,
            resp.hovered(),
            false,
            true,
            t,
            glass_on,
            glass_op,
        );
    } else {
        let rad = CornerRadius::same(14);
        ui.painter().rect_filled(
            rect,
            rad,
            if t.dark {
                Color32::from_white_alpha(14)
            } else {
                Color32::from_black_alpha(14)
            },
        );
    }
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        font,
        if enabled { Color32::WHITE } else { t.secondary },
    );
    resp
}

const SETTINGS_LABEL_W: f32 = 148.0;

fn settings_label(ui: &mut Ui, width: f32, text: &str, t: &TahoeTheme) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(width, 26.0), egui::Sense::hover());
    ui.painter().text(
        Pos2::new(r.left(), r.center().y),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(12.5),
        t.text,
    );
}

fn secondary_button(
    ui: &mut Ui,
    label: &str,
    t: &TahoeTheme,
    glass_on: bool,
    glass_op: f32,
) -> egui::Response {
    let font = egui::FontId::proportional(12.0);
    let tw = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), t.text)
        .size()
        .x;
    let w = (tw + 24.0).max(66.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    theme::paint_tahoe_glass_capsule(
        ui.painter(),
        rect,
        resp.hovered(),
        false,
        false,
        t,
        glass_on,
        glass_op,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        font,
        if resp.hovered() {
            t.text
        } else {
            t.text.gamma_multiply(0.90)
        },
    );
    resp
}

/// Vertically centered label matching `settings_label` for inline Download/Convert control rows.
fn inline_label(ui: &mut Ui, text: &str, height: f32, color: Color32) {
    let font = FontId::proportional(12.0);
    let w = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), color)
        .size()
        .x
        + 2.0;
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, height), egui::Sense::hover());
    ui.painter()
        .text(Pos2::new(r.left(), r.center().y), Align2::LEFT_CENTER, text, font, color);
}

/// Renders a crisp Tahoe pill toggle paired with a vertically centered label inside an inline row.
fn inline_pill_toggle(
    ui: &mut Ui,
    id: Id,
    value: &mut bool,
    label: &str,
    height: f32,
    t: &TahoeTheme,
) -> bool {
    let changed = theme::draw_pill_toggle(ui, id, value, t.accent, t.foreground).changed();
    let font = FontId::proportional(12.0);
    let tw = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), t.text)
        .size()
        .x
        + 2.0;
    let (lr, lresp) = ui.allocate_exact_size(Vec2::new(tw, height), egui::Sense::click());
    ui.painter().text(
        Pos2::new(lr.left(), lr.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        t.text,
    );
    if lresp.clicked() {
        *value = !*value;
        return true;
    }
    changed
}

/// Renders compact clickable chips for saved output folders, with one-click select and `×` remove.
fn render_saved_folder_chips(
    ui: &mut Ui,
    id_prefix: &str,
    saved_folders: &mut Vec<PathBuf>,
    active_dir: &mut PathBuf,
    t: &TahoeTheme,
    glass_on: bool,
    glass_op: f32,
) -> bool {
    if saved_folders.is_empty() {
        return false;
    }
    let mut changed = false;
    let mut remove_idx: Option<usize> = None;
    let mut pick_dir: Option<PathBuf> = None;
    ui.add_space(5.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);
        for (i, folder) in saved_folders.iter().enumerate() {
            let name = folder
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| folder.display().to_string());
            let is_active = crate::downloader::same_dir_ci(folder, active_dir);
            let font = FontId::proportional(11.5);
            let tw = ui
                .painter()
                .layout_no_wrap(name.clone(), font.clone(), t.text)
                .size()
                .x;
            let chip_w = (tw + 38.0).clamp(64.0, 190.0);
            let (chip_r, _) =
                ui.allocate_exact_size(Vec2::new(chip_w, 23.0), egui::Sense::hover());
            let pick_r = Rect::from_min_max(
                chip_r.min,
                Pos2::new((chip_r.right() - 20.0).max(chip_r.left() + 24.0), chip_r.bottom()),
            );
            let rm_r = Rect::from_min_max(
                Pos2::new(pick_r.right(), chip_r.top()),
                chip_r.max,
            );
            let pick_resp = ui.interact(
                pick_r,
                Id::new((id_prefix, "pick", i)),
                egui::Sense::click(),
            );
            let rm_resp = ui.interact(
                rm_r,
                Id::new((id_prefix, "rm", i)),
                egui::Sense::click(),
            );
            let hovered = pick_resp.hovered() || rm_resp.hovered();
            if hovered {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            theme::paint_tahoe_glass_capsule(
                ui.painter(),
                chip_r,
                hovered,
                is_active,
                false,
                t,
                glass_on,
                glass_op,
            );
            let fg = if is_active {
                Color32::WHITE
            } else {
                t.text.gamma_multiply(0.92)
            };
            ui.painter().text(
                Pos2::new(pick_r.left() + 10.0, chip_r.center().y),
                Align2::LEFT_CENTER,
                &name,
                font,
                fg,
            );
            ui.painter().text(
                rm_r.center(),
                Align2::CENTER_CENTER,
                "×",
                FontId::proportional(12.0),
                if rm_resp.hovered() {
                    if is_active {
                        Color32::WHITE
                    } else {
                        t.warning
                    }
                } else if is_active {
                    Color32::from_white_alpha(220)
                } else {
                    t.secondary
                },
            );
            if pick_resp.on_hover_text(folder.display().to_string()).clicked() {
                pick_dir = Some(folder.clone());
            }
            if rm_resp.on_hover_text("Remove saved folder").clicked() {
                remove_idx = Some(i);
            }
        }
    });
    if let Some(p) = pick_dir {
        *active_dir = p;
    }
    if let Some(idx) = remove_idx {
        if idx < saved_folders.len() {
            saved_folders.remove(idx);
            changed = true;
        }
    }
    changed
}

/// Renders the full-pane Download | Convert view directly inside the main window pane.
#[allow(clippy::too_many_arguments)]
pub fn render_media_studio_pane(
    ui: &mut Ui,
    ms: &mut MediaStudioState,
    cur_dir: &Path,
    selected_paths: &[PathBuf],
    saved_folders: &mut Vec<PathBuf>,
    downloader: &DownloadManager,
    converter: &ConverterManager,
    tool_status: &ToolStatus,
    tool_probing: bool,
    tool_installer: &ToolInstaller,
    t: &TahoeTheme,
    glass_on: bool,
    glass_op: f32,
    sidebar_open: bool,
) -> StudioPaneAction {
    let mut action = StudioPaneAction::None;
    let dl_snap = downloader.snapshot();
    let cv_snap = converter.snapshot();
    let inst_snap = tool_installer.snapshot();

    // Exact 0px top-bar alignment with sidebar floating glass header (`glass_r.top=8 + pad=8 = 16`, row h=28 -> center=30).
    let top_margin = if sidebar_open { 16 } else { 4 };
    egui::Frame::new()
        .inner_margin(Margin {
            left: 16,
            right: 16,
            top: top_margin,
            bottom: 14,
        })
        .show(ui, |ui| {
            // Top bar: Segmented `Download | Convert` switcher on left, clean `Music` pill on right
            ui.horizontal(|ui| {
                ui.set_height(28.0);

                let active_sub = match ms.tab {
                    StudioTab::Download => 0,
                    StudioTab::Convert => 1,
                };
                let (_, clicked_sub) = theme::draw_segmented_glass_tabs(
                    ui,
                    Id::new("studio_subtabs"),
                    &[
                        (SfSymbol::ArrowDownCircle, "Download"),
                        (SfSymbol::ArrowTrianglehead2Clockwise, "Convert"),
                    ],
                    active_sub,
                    None,
                    220.0,
                    28.0,
                    t,
                );
                if let Some(i) = clicked_sub {
                    ms.tab = if i == 0 {
                        StudioTab::Download
                    } else {
                        StudioTab::Convert
                    };
                }

                if dl_snap.active {
                    ui.add_space(10.0);
                    inline_label(
                        ui,
                        &format!("{} {}", dl_snap.active_engine, dl_snap.progress_badge()),
                        28.0,
                        t.success,
                    );
                } else if cv_snap.active {
                    ui.add_space(10.0);
                    inline_label(
                        ui,
                        &format!("FFmpeg {:.0}%", cv_snap.progress * 100.0),
                        28.0,
                        t.success,
                    );
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::draw_glass_capsule_button(
                        ui,
                        Id::new("studio_back_music"),
                        Some(SfSymbol::MusicNote),
                        "Music",
                        26.0,
                        false,
                        false,
                        t,
                        glass_on,
                        glass_op,
                    )
                    .clicked()
                    {
                        action = StudioPaneAction::BackToMusic;
                    }
                });
            });

            // Missing-Tools Banner (hidden during initial background probe so installed tools never flash red!)
            if (tool_status.any_missing() && !tool_probing) || inst_snap.active {
                ui.add_space(10.0);
                let mut missing = Vec::with_capacity(3);
                if !tool_status.ffmpeg_ok {
                    missing.push("FFmpeg");
                }
                if !tool_status.ytdlp_ok {
                    missing.push("yt-dlp");
                }
                if !tool_status.spotdl_ok {
                    missing.push("spotDL");
                }
                let banner_txt = if inst_snap.active && !inst_snap.status_line.is_empty() {
                    inst_snap.status_line.clone()
                } else if let Some(ref err) = inst_snap.last_error {
                    err.clone()
                } else {
                    format!("Missing: {}", missing.join(", "))
                };
                let banner_col = if inst_snap.active {
                    t.accent
                } else {
                    t.warning
                };

                egui::Frame::new()
                    .fill(banner_col.gamma_multiply(0.08))
                    .corner_radius(CornerRadius::same(12))
                    .stroke(Stroke::new(1.0, banner_col.gamma_multiply(0.32)))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.set_height(28.0);
                            let txt_max = (ui.available_width() - 108.0).max(100.0);
                            let (txt_r, _) = ui.allocate_exact_size(
                                Vec2::new(txt_max, 24.0),
                                egui::Sense::hover(),
                            );
                            let galley = ui.painter().layout(
                                banner_txt.clone(),
                                FontId::proportional(12.0),
                                t.text,
                                txt_max,
                            );
                            ui.painter()
                                .with_clip_rect(txt_r.intersect(ui.painter().clip_rect()))
                                .galley(
                                    Pos2::new(txt_r.left(), txt_r.center().y - galley.size().y * 0.5),
                                    galley,
                                    t.text,
                                );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let btn_lbl = if inst_snap.active { "Installing…" } else { "Install" };
                                if primary_button(
                                    ui,
                                    btn_lbl,
                                    t,
                                    !inst_snap.active,
                                    glass_on,
                                    glass_op,
                                )
                                .clicked()
                                    && !inst_snap.active
                                {
                                    action =
                                        StudioPaneAction::InstallTool(InstallToolTarget::AllMissing);
                                }
                            });
                        });
                        if inst_snap.active {
                            ui.add_space(6.0);
                            paint_progress_bar(ui, inst_snap.progress, t);
                        }
                    });
            }

            ui.add_space(12.0);

            // Body occupies everything above the pinned 44px bottom-right action footer bar!
            let footer_h = 44.0;
            let body_h = (ui.available_height() - footer_h).max(120.0);
            let body_w = ui.available_width();

            ui.allocate_ui_with_layout(
                Vec2::new(body_w, body_h),
                Layout::top_down(Align::Min),
                |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt(("studio_body_scroll", ms.tab as u8))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());

                            match ms.tab {
                                // -------------------------------------------------------------
                                // SUB-TAB 1: DOWNLOADER (yt-dlp / spotDL)
                                // -------------------------------------------------------------
                                StudioTab::Download => {
                                    ui.label(RichText::new("URLs").size(12.0).color(t.secondary));
                                    ui.add_space(4.0);
                                    let urls_resp = ui.add_sized(
                                        Vec2::new(ui.available_width(), 96.0),
                                        egui::TextEdit::multiline(&mut ms.urls_input)
                                            .id(Id::new("studio_urls_input"))
                                            .hint_text("https://..."),
                                    );
                                    theme::attach_text_edit_context_menu(&urls_resp, &mut ms.urls_input, false);
                                    ui.add_space(12.0);

                                    // Perfectly inline Engine / Format / Playlist row
                                    let wide_opts = ui.available_width() >= 520.0;
                                    if wide_opts {
                                        ui.horizontal(|ui| {
                                            ui.set_height(26.0);
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            inline_label(ui, "Engine", 26.0, t.secondary);
                                            egui::ComboBox::from_id_salt("dl_eng_cb")
                                                .selected_text(ms.engine.label())
                                                .show_ui(ui, |ui| {
                                                    for e in DownloadEngine::ALL {
                                                        ui.selectable_value(&mut ms.engine, *e, e.label());
                                                    }
                                                });
                                            ui.add_space(12.0);
                                            inline_label(ui, "Format", 26.0, t.secondary);
                                            egui::ComboBox::from_id_salt("dl_fmt_cb")
                                                .selected_text(ms.format.label())
                                                .show_ui(ui, |ui| {
                                                    for f in DownloadFormat::ALL {
                                                        ui.selectable_value(&mut ms.format, *f, f.label());
                                                    }
                                                });
                                            ui.add_space(12.0);
                                            inline_label(ui, "Playlist", 26.0, t.secondary);
                                            egui::ComboBox::from_id_salt("dl_pl_cb")
                                                .selected_text(ms.playlist_mode.label())
                                                .show_ui(ui, |ui| {
                                                    for pm in PlaylistMode::ALL {
                                                        ui.selectable_value(&mut ms.playlist_mode, *pm, pm.label());
                                                    }
                                                });
                                        });
                                    } else {
                                        ui.horizontal(|ui| {
                                            ui.set_height(26.0);
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            inline_label(ui, "Engine", 26.0, t.secondary);
                                            egui::ComboBox::from_id_salt("dl_eng_cb")
                                                .selected_text(ms.engine.label())
                                                .show_ui(ui, |ui| {
                                                    for e in DownloadEngine::ALL {
                                                        ui.selectable_value(&mut ms.engine, *e, e.label());
                                                    }
                                                });
                                            ui.add_space(8.0);
                                            inline_label(ui, "Format", 26.0, t.secondary);
                                            egui::ComboBox::from_id_salt("dl_fmt_cb")
                                                .selected_text(ms.format.label())
                                                .show_ui(ui, |ui| {
                                                    for f in DownloadFormat::ALL {
                                                        ui.selectable_value(&mut ms.format, *f, f.label());
                                                    }
                                                });
                                        });
                                        ui.add_space(6.0);
                                        ui.horizontal(|ui| {
                                            ui.set_height(26.0);
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            inline_label(ui, "Playlist", 26.0, t.secondary);
                                            egui::ComboBox::from_id_salt("dl_pl_cb")
                                                .selected_text(ms.playlist_mode.label())
                                                .show_ui(ui, |ui| {
                                                    for pm in PlaylistMode::ALL {
                                                        ui.selectable_value(&mut ms.playlist_mode, *pm, pm.label());
                                                    }
                                                });
                                        });
                                    }
                                    ui.add_space(10.0);

                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        inline_pill_toggle(ui, Id::new("dl_embed_meta"), &mut ms.embed_metadata, "Embed Metadata", 26.0, t);
                                        ui.add_space(10.0);
                                        inline_pill_toggle(ui, Id::new("dl_embed_cover"), &mut ms.embed_thumbnail, "Embed Cover Art", 26.0, t);
                                    });
                                    ui.add_space(10.0);

                                    // Folder row + Save preset toggle + Current + Browse…
                                    let is_saved = saved_folders
                                        .iter()
                                        .any(|p| crate::downloader::same_dir_ci(p, &ms.output_dir));
                                    ui.horizontal(|ui| {
                                        ui.set_height(28.0);
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        inline_label(ui, "Folder", 28.0, t.secondary);
                                        let mut dir_str = ms.output_dir.display().to_string();
                                        let btn_reserve = 200.0;
                                        let edit_w = (ui.available_width() - btn_reserve).max(110.0);
                                        let dl_dir_resp = ui.add_sized(
                                            Vec2::new(edit_w, 26.0),
                                            egui::TextEdit::singleline(&mut dir_str)
                                                .id(Id::new("studio_dl_dir")),
                                        );
                                        if dl_dir_resp.changed()
                                            || theme::attach_text_edit_context_menu(&dl_dir_resp, &mut dir_str, false)
                                        {
                                            ms.output_dir = PathBuf::from(dir_str);
                                        }
                                        let save_resp = theme::draw_glass_icon_circle(
                                            ui,
                                            if is_saved { SfSymbol::BookmarkFill } else { SfSymbol::Bookmark },
                                            26.0,
                                            13.0,
                                            is_saved,
                                            false,
                                            t,
                                            glass_on,
                                            glass_op,
                                        )
                                        .on_hover_text(if is_saved {
                                            "Remove folder from presets"
                                        } else {
                                            "Save folder preset"
                                        });
                                        if save_resp.clicked() {
                                            crate::config::toggle_saved_folder_in_vec(
                                                saved_folders,
                                                &ms.output_dir,
                                            );
                                            action = StudioPaneAction::SavedFoldersChanged;
                                        }
                                        if secondary_button(ui, "Current", t, glass_on, glass_op).clicked() {
                                            ms.output_dir = cur_dir.to_path_buf();
                                        }
                                        if secondary_button(ui, "Browse…", t, glass_on, glass_op).clicked() {
                                            if let Some(p) =
                                                pick_folder_dialog("Select Download Folder", Some(&ms.output_dir))
                                            {
                                                ms.output_dir = p;
                                            }
                                        }
                                    });
                                    if render_saved_folder_chips(
                                        ui,
                                        "dl_saved",
                                        saved_folders,
                                        &mut ms.output_dir,
                                        t,
                                        glass_on,
                                        glass_op,
                                    ) {
                                        action = StudioPaneAction::SavedFoldersChanged;
                                    }

                                    // Clean progress + single status line ONLY (zero log console clutter!)
                                    let status_txt = if let Some((c, tot)) = dl_snap.playlist_item {
                                        format!("Item {c}/{tot} · {}", dl_snap.status_line)
                                    } else {
                                        dl_snap.status_line.clone()
                                    };
                                    if dl_snap.active || !status_txt.trim().is_empty() {
                                        ui.add_space(16.0);
                                        paint_progress_bar(ui, dl_snap.progress, t);
                                        if !status_txt.trim().is_empty() {
                                            ui.add_space(6.0);
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(status_txt).size(12.0).color(t.secondary),
                                                )
                                                .truncate(),
                                            );
                                        }
                                    }
                                }

                                // -------------------------------------------------------------
                                // SUB-TAB 2: FFMPEG CONVERTER
                                // -------------------------------------------------------------
                                StudioTab::Convert => {
                                    ui.horizontal(|ui| {
                                        ui.set_height(28.0);
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        if secondary_button(ui, "Add Files…", t, glass_on, glass_op).clicked() {
                                            let picked = pick_media_files_dialog(Some(cur_dir));
                                            for p in picked {
                                                if !ms.conv_files.contains(&p) {
                                                    ms.conv_files.push(p);
                                                }
                                            }
                                        }
                                        if !selected_paths.is_empty() {
                                            let add_lbl = if selected_paths.len() > 1 {
                                                format!("Add Selected ({})", selected_paths.len())
                                            } else {
                                                "Add Selected".to_string()
                                            };
                                            if secondary_button(ui, &add_lbl, t, glass_on, glass_op).clicked() {
                                                for p in selected_paths {
                                                    if !ms.conv_files.contains(p) {
                                                        ms.conv_files.push(p.clone());
                                                    }
                                                }
                                            }
                                        }
                                        if !ms.conv_files.is_empty()
                                            && secondary_button(ui, "Clear", t, glass_on, glass_op).clicked()
                                        {
                                            ms.conv_files.clear();
                                        }
                                    });
                                    ui.add_space(8.0);

                                    // Drop-target queue container
                                    egui::Frame::new()
                                        .fill(t.background.gamma_multiply(0.75))
                                        .corner_radius(CornerRadius::same(10))
                                        .stroke(Stroke::new(1.0, t.border))
                                        .inner_margin(Margin::same(8))
                                        .show(ui, |ui| {
                                            egui::ScrollArea::vertical()
                                                .id_salt("conv_files_scroll")
                                                .max_height(132.0)
                                                .show(ui, |ui| {
                                                    ui.set_min_width(ui.available_width());
                                                    if ms.conv_files.is_empty() {
                                                        ui.add_space(22.0);
                                                        ui.vertical_centered(|ui| {
                                                            ui.label(
                                                                RichText::new("Drop files here")
                                                                    .size(12.0)
                                                                    .color(t.secondary),
                                                            );
                                                        });
                                                        ui.add_space(22.0);
                                                    } else {
                                                        let mut rm_idx = None;
                                                        for (i, p) in ms.conv_files.iter().enumerate() {
                                                            ui.horizontal(|ui| {
                                                                let name = p
                                                                    .file_name()
                                                                    .and_then(|s| s.to_str())
                                                                    .unwrap_or("file");
                                                                let ext = p
                                                                    .extension()
                                                                    .and_then(|s| s.to_str())
                                                                    .unwrap_or("")
                                                                    .to_ascii_uppercase();
                                                                let lbl_w = (ui.available_width() - 32.0).max(120.0);
                                                                ui.add_sized(
                                                                    Vec2::new(lbl_w, 20.0),
                                                                    egui::Label::new(
                                                                        RichText::new(format!("[{ext}] {name}"))
                                                                            .size(12.0)
                                                                            .color(t.text),
                                                                    )
                                                                    .truncate(),
                                                                );
                                                                if ui.small_button("×").clicked() {
                                                                    rm_idx = Some(i);
                                                                }
                                                            });
                                                        }
                                                        if let Some(i) = rm_idx {
                                                            ms.conv_files.remove(i);
                                                        }
                                                    }
                                                });
                                        });
                                    ui.add_space(12.0);

                                    // Perfectly inline Target / Bitrate / Rate / Channels controls
                                    let wide_conv = ui.available_width() >= 660.0;
                                    if wide_conv {
                                        ui.horizontal(|ui| {
                                            ui.set_height(26.0);
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            inline_label(ui, "Format", 26.0, t.secondary);
                                            egui::ComboBox::from_id_salt("conv_fmt_cb")
                                                .selected_text(ms.conv_opts.format.label())
                                                .show_ui(ui, |ui| {
                                                    for f in ConvertFormat::ALL {
                                                        ui.selectable_value(&mut ms.conv_opts.format, *f, f.label());
                                                    }
                                                });
                                            if ms.conv_opts.format.uses_audio_bitrate() {
                                                ui.add_space(10.0);
                                                inline_label(ui, "Bitrate", 26.0, t.secondary);
                                                egui::ComboBox::from_id_salt("conv_br_cb")
                                                    .selected_text(ms.conv_opts.bitrate.label())
                                                    .show_ui(ui, |ui| {
                                                        for b in AudioBitrate::ALL {
                                                            ui.selectable_value(
                                                                &mut ms.conv_opts.bitrate,
                                                                *b,
                                                                b.label(),
                                                            );
                                                        }
                                                    });
                                            }
                                            ui.add_space(10.0);
                                            inline_label(ui, "Rate", 26.0, t.secondary);
                                            egui::ComboBox::from_id_salt("conv_sr_cb")
                                                .selected_text(ms.conv_opts.sample_rate.label())
                                                .show_ui(ui, |ui| {
                                                    for sr in SampleRateOption::ALL {
                                                        ui.selectable_value(
                                                            &mut ms.conv_opts.sample_rate,
                                                            *sr,
                                                            sr.label(),
                                                        );
                                                    }
                                                });
                                            ui.add_space(10.0);
                                            inline_label(ui, "Channels", 26.0, t.secondary);
                                            egui::ComboBox::from_id_salt("conv_ch_cb")
                                                .selected_text(ms.conv_opts.channels.label())
                                                .show_ui(ui, |ui| {
                                                    for ch in ChannelsOption::ALL {
                                                        ui.selectable_value(
                                                            &mut ms.conv_opts.channels,
                                                            *ch,
                                                            ch.label(),
                                                        );
                                                    }
                                                });
                                        });
                                    } else {
                                        ui.horizontal(|ui| {
                                            ui.set_height(26.0);
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            inline_label(ui, "Format", 26.0, t.secondary);
                                            egui::ComboBox::from_id_salt("conv_fmt_cb")
                                                .selected_text(ms.conv_opts.format.label())
                                                .show_ui(ui, |ui| {
                                                    for f in ConvertFormat::ALL {
                                                        ui.selectable_value(&mut ms.conv_opts.format, *f, f.label());
                                                    }
                                                });
                                            if ms.conv_opts.format.uses_audio_bitrate() {
                                                ui.add_space(8.0);
                                                inline_label(ui, "Bitrate", 26.0, t.secondary);
                                                egui::ComboBox::from_id_salt("conv_br_cb")
                                                    .selected_text(ms.conv_opts.bitrate.label())
                                                    .show_ui(ui, |ui| {
                                                        for b in AudioBitrate::ALL {
                                                            ui.selectable_value(
                                                                &mut ms.conv_opts.bitrate,
                                                                *b,
                                                                b.label(),
                                                            );
                                                        }
                                                    });
                                            }
                                        });
                                        ui.add_space(6.0);
                                        ui.horizontal(|ui| {
                                            ui.set_height(26.0);
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            inline_label(ui, "Rate", 26.0, t.secondary);
                                            egui::ComboBox::from_id_salt("conv_sr_cb")
                                                .selected_text(ms.conv_opts.sample_rate.label())
                                                .show_ui(ui, |ui| {
                                                    for sr in SampleRateOption::ALL {
                                                        ui.selectable_value(
                                                            &mut ms.conv_opts.sample_rate,
                                                            *sr,
                                                            sr.label(),
                                                        );
                                                    }
                                                });
                                            ui.add_space(8.0);
                                            inline_label(ui, "Channels", 26.0, t.secondary);
                                            egui::ComboBox::from_id_salt("conv_ch_cb")
                                                .selected_text(ms.conv_opts.channels.label())
                                                .show_ui(ui, |ui| {
                                                    for ch in ChannelsOption::ALL {
                                                        ui.selectable_value(
                                                            &mut ms.conv_opts.channels,
                                                            *ch,
                                                            ch.label(),
                                                        );
                                                    }
                                                });
                                        });
                                    }
                                    ui.add_space(10.0);

                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        inline_pill_toggle(ui, Id::new("conv_loudnorm"), &mut ms.conv_opts.loudnorm, "Normalize (-14 LUFS)", 26.0, t);
                                        ui.add_space(10.0);
                                        inline_pill_toggle(ui, Id::new("conv_keep_meta"), &mut ms.conv_opts.preserve_metadata, "Keep Metadata", 26.0, t);
                                    });
                                    ui.add_space(10.0);

                                    ui.horizontal(|ui| {
                                        ui.set_height(28.0);
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        inline_pill_toggle(ui, Id::new("conv_same_dir"), &mut ms.conv_same_dir, "Same folder as source", 28.0, t);
                                    });
                                    if !ms.conv_same_dir {
                                        ui.add_space(8.0);
                                        let is_saved = saved_folders
                                            .iter()
                                            .any(|p| crate::downloader::same_dir_ci(p, &ms.conv_custom_dir));
                                        ui.horizontal(|ui| {
                                            ui.set_height(28.0);
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            inline_label(ui, "Folder", 28.0, t.secondary);
                                            let mut ds = ms.conv_custom_dir.display().to_string();
                                            let edit_w = (ui.available_width() - 200.0).max(110.0);
                                            let conv_dir_resp = ui.add_sized(
                                                Vec2::new(edit_w, 26.0),
                                                egui::TextEdit::singleline(&mut ds)
                                                    .id(Id::new("studio_conv_dir")),
                                            );
                                            if conv_dir_resp.changed()
                                                || theme::attach_text_edit_context_menu(&conv_dir_resp, &mut ds, false)
                                            {
                                                ms.conv_custom_dir = PathBuf::from(ds);
                                            }
                                            let save_resp = theme::draw_glass_icon_circle(
                                                ui,
                                                if is_saved { SfSymbol::BookmarkFill } else { SfSymbol::Bookmark },
                                                26.0,
                                                13.0,
                                                is_saved,
                                                false,
                                                t,
                                                glass_on,
                                                glass_op,
                                            )
                                            .on_hover_text(if is_saved {
                                                "Remove folder from presets"
                                            } else {
                                                "Save folder preset"
                                            });
                                            if save_resp.clicked() {
                                                crate::config::toggle_saved_folder_in_vec(
                                                    saved_folders,
                                                    &ms.conv_custom_dir,
                                                );
                                                action = StudioPaneAction::SavedFoldersChanged;
                                            }
                                            if secondary_button(ui, "Current", t, glass_on, glass_op).clicked() {
                                                ms.conv_custom_dir = cur_dir.to_path_buf();
                                            }
                                            if secondary_button(ui, "Browse…", t, glass_on, glass_op).clicked() {
                                                if let Some(p) = pick_folder_dialog(
                                                    "Select Output Folder",
                                                    Some(&ms.conv_custom_dir),
                                                ) {
                                                    ms.conv_custom_dir = p;
                                                }
                                            }
                                        });
                                        if render_saved_folder_chips(
                                            ui,
                                            "conv_saved",
                                            saved_folders,
                                            &mut ms.conv_custom_dir,
                                            t,
                                            glass_on,
                                            glass_op,
                                        ) {
                                            action = StudioPaneAction::SavedFoldersChanged;
                                        }
                                    }

                                    // Clean progress + single status line ONLY (zero log console clutter!)
                                    if cv_snap.active || !cv_snap.status_line.trim().is_empty() {
                                        ui.add_space(16.0);
                                        paint_progress_bar(ui, cv_snap.progress, t);
                                        if !cv_snap.status_line.trim().is_empty() {
                                            ui.add_space(6.0);
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&cv_snap.status_line)
                                                        .size(12.0)
                                                        .color(t.secondary),
                                                )
                                                .truncate(),
                                            );
                                        }
                                    }
                                    ui.add_space(6.0);
                                }
                            }
                        });
                },
            );

            // Pinned bottom-right footer bar (NEVER floats in the middle of the window!)
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.set_height(32.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    match ms.tab {
                        StudioTab::Download => {
                            let urls: Vec<String> = ms
                                .urls_input
                                .lines()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .collect();
                            if primary_button(
                                ui,
                                "Download",
                                t,
                                !urls.is_empty(),
                                glass_on,
                                glass_op,
                            )
                            .clicked()
                                && !urls.is_empty()
                            {
                                let jobs = urls
                                    .into_iter()
                                    .map(|url| DownloadJobRequest {
                                        url,
                                        engine: ms.engine,
                                        format: ms.format,
                                        playlist_mode: ms.playlist_mode,
                                        output_dir: ms.output_dir.clone(),
                                        embed_metadata: ms.embed_metadata,
                                        embed_thumbnail: ms.embed_thumbnail,
                                    })
                                    .collect();
                                ms.urls_input.clear();
                                action = StudioPaneAction::StartDownloads { jobs };
                            }
                            if dl_snap.active
                                && secondary_button(ui, "Cancel", t, glass_on, glass_op).clicked()
                            {
                                downloader.cancel_current();
                            }
                        }
                        StudioTab::Convert => {
                            let can_go = !ms.conv_files.is_empty();
                            let lbl = if ms.conv_files.len() > 1 {
                                format!("Convert ({})", ms.conv_files.len())
                            } else {
                                "Convert".to_string()
                            };
                            if primary_button(ui, &lbl, t, can_go, glass_on, glass_op).clicked()
                                && can_go
                            {
                                let mut opts = ms.conv_opts.clone();
                                opts.output_dir = if ms.conv_same_dir {
                                    None
                                } else {
                                    Some(ms.conv_custom_dir.clone())
                                };
                                let jobs = ms
                                    .conv_files
                                    .iter()
                                    .map(|p| ConvertJobRequest {
                                        input_path: p.clone(),
                                        options: opts.clone(),
                                    })
                                    .collect();
                                action = StudioPaneAction::StartConversions { jobs };
                            }
                            if cv_snap.active
                                && secondary_button(ui, "Cancel", t, glass_on, glass_op).clicked()
                            {
                                converter.cancel_current();
                            }
                        }
                    }
                });
            });
        });

    action
}

#[allow(clippy::too_many_arguments)]
pub fn render_active_modal(
    ctx: &egui::Context,
    modal: &mut ActiveModal,
    cfg: &mut AppConfig,
    tool_status: &ToolStatus,
    tool_probing: bool,
    tool_installer: &ToolInstaller,
    sf_fonts: &crate::sf_fonts::SfFontInstaller,
    rpc_status: &RpcConnectionStatus,
    t: &TahoeTheme,
) -> ModalAction {
    let mut action = ModalAction::None;
    let glass_on = cfg.liquid_glass;
    let glass_op = cfg.glass_opacity;

    match modal {
        ActiveModal::None => {}

        ActiveModal::Onboarding => {
            let sf_snap = sf_fonts.snapshot();
            let sf_installed = crate::sf_fonts::is_sf_pro_installed();
            if sf_snap.running {
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
            }
            let close = render_glass_modal(
                ctx,
                "onboarding",
                "Welcome to OpenSound",
                None,
                540.0,
                380.0,
                t,
                glass_on,
                glass_op,
                |ui, close_flag| {
                    ui.label(
                        RichText::new("Quick optional setup for Apple-style typography and media tools.")
                            .size(12.5)
                            .color(t.secondary),
                    );
                    ui.add_space(12.0);

                    // Apple SF Pro Fonts card
                    let card_r_fill = t.foreground.gamma_multiply(0.32);
                    egui::Frame::new()
                        .fill(card_r_fill)
                        .stroke(Stroke::new(1.0, t.border))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(14, 12))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Apple SF Pro Fonts").strong().color(t.text));
                                ui.add_space(6.0);
                                let badge_txt = if sf_installed { "Installed" } else { "Not installed" };
                                let badge_col = if sf_installed { t.success } else { t.warning };
                                ui.label(RichText::new(badge_txt).size(11.5).color(badge_col));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let btn_lbl = if sf_snap.running {
                                        "Downloading…"
                                    } else if sf_installed {
                                        "Reinstall SF Pro"
                                    } else {
                                        "Download SF Pro"
                                    };
                                    if primary_button(
                                        ui,
                                        btn_lbl,
                                        t,
                                        !sf_snap.running,
                                        glass_on,
                                        glass_op,
                                    )
                                    .clicked()
                                    {
                                        action = ModalAction::StartSfProDownload;
                                    }
                                });
                            });
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new("Downloads core SF Pro fonts directly from")
                                        .size(11.5)
                                        .color(t.secondary),
                                );
                                let link = ui.add(
                                    egui::Label::new(
                                        RichText::new("barracudagouda/San-Francisco-Pro-Fonts ↗")
                                            .size(11.5)
                                            .color(t.accent)
                                            .underline(),
                                    )
                                    .sense(egui::Sense::click()),
                                );
                                if link.hovered() {
                                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                if link.clicked() {
                                    let _ = open::that(crate::sf_fonts::SF_PRO_REPO_URL);
                                }
                            });
                            if sf_snap.running {
                                ui.add_space(8.0);
                                let total = sf_snap.total.max(1) as f32;
                                let frac = (sf_snap.done as f32 / total).clamp(0.0, 1.0);
                                paint_progress_bar(ui, frac, t);
                                ui.add_space(3.0);
                                ui.label(
                                    RichText::new(format!(
                                        "Downloading ({}/{}): {}",
                                        (sf_snap.done + 1).min(sf_snap.total),
                                        sf_snap.total,
                                        sf_snap.current_file
                                    ))
                                    .size(11.0)
                                    .color(t.secondary),
                                );
                            } else if let Some((ref msg, is_err)) = sf_snap.status {
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(msg)
                                        .size(11.5)
                                        .color(if is_err { t.warning } else { t.success }),
                                );
                            }
                        });

                    ui.add_space(12.0);

                    // Media tools quick status summary
                    let ok_count = [
                        tool_status.ytdlp_ok,
                        tool_status.spotdl_ok,
                        tool_status.ffmpeg_ok,
                    ]
                    .into_iter()
                    .filter(|&b| b)
                    .count();
                    let tools_msg = if ok_count == 3 {
                        "Media tools: yt-dlp, spotDL, and FFmpeg are all ready.".to_string()
                    } else {
                        format!(
                            "Media tools: {ok_count}/3 detected (you can install missing tools anytime in the Convert tab)."
                        )
                    };
                    ui.label(
                        RichText::new(tools_msg)
                            .size(11.5)
                            .color(if ok_count == 3 { t.success } else { t.secondary }),
                    );

                    ui.with_layout(Layout::bottom_up(Align::RIGHT), |ui| {
                        if primary_button(ui, "Get Started", t, true, glass_on, glass_op).clicked() {
                            action = ModalAction::CompleteOnboarding;
                            *close_flag = true;
                        }
                    });
                },
            );
            if close && matches!(action, ModalAction::None) {
                action = ModalAction::CompleteOnboarding;
            }
        }

        // =====================================================================
        // 1. TAG EDITOR MODAL (WAV Dual-Tag + Online Lookup + Auto BPM & Key)
        // =====================================================================
        ActiveModal::TagEditor(st) => {
            st.poll_async(ctx);
            let is_searching = st.lookup_async.lock().map(|g| g.searching).unwrap_or(false);
            let is_cover_dl = st.lookup_async.lock().map(|g| g.cover_downloading).unwrap_or(false);
            let is_analyzing = st.analyze_async.lock().map(|g| g.running).unwrap_or(false);

            let count = st.paths.len();
            let title = if count == 1 {
                format!(
                    "Tag Editor — {}",
                    st.paths[0].file_name().and_then(|s| s.to_str()).unwrap_or("")
                )
            } else {
                format!("Batch Tag Editor ({count} Tracks)")
            };
            let badge = if st.has_wav {
                Some(("WAV Dual-Tag (ID3v2 + RIFF INFO)", t.accent))
            } else {
                None
            };

            let modal_h = if st.lookup_expanded { 640.0 } else { 540.0 };
            let close = render_glass_modal(
                ctx,
                "tag_editor",
                &title,
                badge,
                730.0,
                modal_h,
                t,
                glass_on,
                glass_op,
                |ui, close_flag| {
                    let single = st.paths.len() == 1;
                    let scroll_h = (ui.available_height() - 42.0).max(160.0);

                    egui::ScrollArea::vertical()
                        .id_salt("tag_editor_scroll")
                        .max_height(scroll_h)
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());

                            // Online Lookup Strip (Genius / iTunes / Deezer)
                            egui::Frame::new()
                                .fill(t.background.gamma_multiply(0.55))
                                .corner_radius(CornerRadius::same(9))
                                .stroke(Stroke::new(1.0, t.border.gamma_multiply(0.8)))
                                .inner_margin(Margin::symmetric(10, 7))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        egui::ComboBox::from_id_salt("tag_lookup_provider")
                                            .width(80.0)
                                            .selected_text(st.lookup_provider.label())
                                            .show_ui(ui, |ui| {
                                                for &prov in LookupProvider::ALL {
                                                    ui.selectable_value(
                                                        &mut st.lookup_provider,
                                                        prov,
                                                        prov.label(),
                                                    );
                                                }
                                            });
                                        let hint = match st.lookup_provider {
                                            LookupProvider::Genius => "Search Genius…",
                                            LookupProvider::ITunes => "Search iTunes…",
                                            LookupProvider::Deezer => "Search Deezer…",
                                            LookupProvider::All => "Search Genius / iTunes / Deezer…",
                                        };
                                        let q_w = (ui.available_width() - 96.0).max(120.0);
                                        let q_resp = ui.add_sized(
                                            Vec2::new(q_w, 24.0),
                                            egui::TextEdit::singleline(&mut st.lookup_query)
                                                .hint_text(hint),
                                        );
                                        theme::attach_text_edit_context_menu(
                                            &q_resp,
                                            &mut st.lookup_query,
                                            false,
                                        );
                                        let enter_q = q_resp.lost_focus()
                                            && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                        let lbl = if is_searching { "Searching…" } else { "Search" };
                                        if (secondary_button(ui, lbl, t, glass_on, glass_op).clicked() || enter_q)
                                            && !is_searching
                                        {
                                            st.trigger_lookup(&cfg.genius_api_token, ctx);
                                        }
                                    });

                                    if let Some(ref err) = st.lookup_error {
                                        ui.add_space(4.0);
                                        ui.label(RichText::new(err).size(11.5).color(t.warning));
                                    }
                                    if is_cover_dl {
                                        ui.add_space(3.0);
                                        ui.label(
                                            RichText::new("Downloading high-res cover art…")
                                                .size(11.5)
                                                .color(t.accent),
                                        );
                                    }

                                    if !st.lookup_results.is_empty() {
                                        ui.add_space(6.0);
                                        let mut apply_idx: Option<usize> = None;
                                        egui::ScrollArea::vertical()
                                            .id_salt("tag_lookup_results")
                                            .max_height(136.0)
                                            .show(ui, |ui| {
                                                ui.set_min_width(ui.available_width());
                                                for (i, m) in st.lookup_results.iter().enumerate() {
                                                    ui.horizontal(|ui| {
                                                        let (th_r, _) = ui.allocate_exact_size(
                                                            Vec2::splat(34.0),
                                                            egui::Sense::hover(),
                                                        );
                                                        theme::paint_squircle_filled(
                                                            ui.painter(),
                                                            th_r,
                                                            6.0,
                                                            t.surface,
                                                        );
                                                        if let Some(Some(tex)) = st.lookup_thumbs.get(i) {
                                                            ui.painter().image(
                                                                tex.id(),
                                                                th_r.shrink(1.0),
                                                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                                                Color32::WHITE,
                                                            );
                                                        } else {
                                                            theme::draw_sf(
                                                                ui.painter(),
                                                                SfSymbol::MusicNote,
                                                                th_r,
                                                                16.0,
                                                                t.secondary,
                                                            );
                                                        }

                                                        // Source pill badge
                                                        let src_col = match m.source {
                                                            LookupSource::Genius => Color32::from_rgb(0xFF, 0xD6, 0x0A),
                                                            LookupSource::ITunes => t.accent,
                                                            LookupSource::Deezer => Color32::from_rgb(0xBF, 0x5A, 0xF2),
                                                        };
                                                        let (sb_r, _) = ui.allocate_exact_size(
                                                            Vec2::new(52.0, 18.0),
                                                            egui::Sense::hover(),
                                                        );
                                                        theme::paint_squircle_filled(
                                                            ui.painter(),
                                                            sb_r,
                                                            6.0,
                                                            src_col.gamma_multiply(0.18),
                                                        );
                                                        ui.painter().text(
                                                            sb_r.center(),
                                                            egui::Align2::CENTER_CENTER,
                                                            m.source.label(),
                                                            egui::FontId::proportional(10.5),
                                                            src_col,
                                                        );

                                                        let info_w = (ui.available_width() - 68.0).max(100.0);
                                                        ui.vertical(|ui| {
                                                            ui.set_max_width(info_w);
                                                            ui.spacing_mut().item_spacing.y = 0.0;
                                                            ui.add(
                                                                egui::Label::new(
                                                                    RichText::new(format!("{} — {}", m.title, m.artist))
                                                                        .size(12.0)
                                                                        .strong()
                                                                        .color(t.text),
                                                                )
                                                                .truncate(),
                                                            );
                                                            let mut meta_parts = Vec::new();
                                                            if !m.album.is_empty() {
                                                                meta_parts.push(m.album.as_str());
                                                            }
                                                            if !m.year.is_empty() {
                                                                meta_parts.push(m.year.as_str());
                                                            }
                                                            if !m.genre.is_empty() {
                                                                meta_parts.push(m.genre.as_str());
                                                            }
                                                            let sub_line = meta_parts.join(" · ");
                                                            if !sub_line.is_empty() {
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        RichText::new(sub_line)
                                                                            .size(10.5)
                                                                            .color(t.secondary),
                                                                    )
                                                                    .truncate(),
                                                                );
                                                            }
                                                        });

                                                        ui.with_layout(
                                                            Layout::right_to_left(Align::Center),
                                                            |ui| {
                                                                if ui.small_button("Apply").clicked() {
                                                                    apply_idx = Some(i);
                                                                }
                                                            },
                                                        );
                                                    });
                                                    ui.add_space(3.0);
                                                }
                                            });
                                        if let Some(i) = apply_idx {
                                            if let Some(m) = st.lookup_results.get(i).cloned() {
                                                st.apply_match(&m, &cfg.genius_api_token, ctx);
                                            }
                                        }
                                    }
                                });

                            ui.add_space(10.0);

                            // Main Tag Editor Columns
                            ui.horizontal_top(|ui| {
                                // Left column: Cover Art + Quick Actions
                                ui.vertical(|ui| {
                                    ui.set_width(136.0);
                                    let (art_r, _) =
                                        ui.allocate_exact_size(Vec2::splat(124.0), egui::Sense::hover());
                                    theme::paint_squircle_filled(
                                        ui.painter(),
                                        art_r,
                                        12.0,
                                        t.background.gamma_multiply(0.85),
                                    );
                                    theme::paint_squircle_stroke(
                                        ui.painter(),
                                        art_r,
                                        12.0,
                                        Stroke::new(1.0, t.border),
                                    );
                                    if let Some(ref tex) = st.cover_tex {
                                        ui.painter().image(
                                            tex.id(),
                                            art_r.shrink(2.0),
                                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                            Color32::WHITE,
                                        );
                                    } else {
                                        theme::draw_sf(
                                            ui.painter(),
                                            SfSymbol::MusicNote,
                                            art_r,
                                            40.0,
                                            t.secondary.gamma_multiply(0.55),
                                        );
                                    }
                                    ui.add_space(8.0);
                                    if secondary_button(ui, "Choose Art…", t, glass_on, glass_op).clicked() {
                                        if let Some(img_path) = pick_image_dialog() {
                                            if let Ok(bytes) = std::fs::read(&img_path) {
                                                st.cover_tex = decode_cover_texture(
                                                    ctx,
                                                    "opensound_cover_preview",
                                                    &bytes,
                                                    256,
                                                );
                                                st.cover_bytes = Some(bytes);
                                                st.cover_changed = true;
                                                st.applied_cover_url = None;
                                            }
                                        }
                                    }
                                    ui.add_space(4.0);
                                    if st.cover_bytes.is_some()
                                        && secondary_button(ui, "Remove Art", t, glass_on, glass_op).clicked()
                                    {
                                        st.cover_bytes = None;
                                        st.cover_tex = None;
                                        st.cover_changed = true;
                                        st.applied_cover_url = None;
                                    }
                                    ui.add_space(8.0);
                                    let detect_lbl = if is_analyzing {
                                        "Analyzing…"
                                    } else {
                                        "Detect BPM & Key"
                                    };
                                    if secondary_button(ui, detect_lbl, t, glass_on, glass_op).clicked()
                                        && !is_analyzing
                                    {
                                        st.trigger_bpm_key_detect(ctx);
                                    }
                                    if let Some(ref msg) = st.analyze_status {
                                        ui.add_space(3.0);
                                        ui.label(
                                            RichText::new(msg)
                                                .size(11.0)
                                                .color(if msg.starts_with("Detected") {
                                                    t.success
                                                } else {
                                                    t.secondary
                                                }),
                                        );
                                    }
                                    ui.add_space(6.0);
                                    if secondary_button(ui, "Guess from Name", t, glass_on, glass_op).clicked() {
                                        if single {
                                            let g = tags::guess_tags_from_filename(&st.paths[0]);
                                            if let Some(v) = g.title { st.title = v; st.touched[0] = true; }
                                            if let Some(v) = g.artist { st.artist = v; st.touched[1] = true; }
                                            if let Some(v) = g.track { st.track = v; st.touched[4] = true; }
                                            if let Some(v) = g.genre { st.genre = v; st.touched[7] = true; }
                                        } else {
                                            action = ModalAction::GuessTagsAll {
                                                paths: st.paths.clone(),
                                            };
                                            *close_flag = true;
                                        }
                                    }
                                });

                                ui.add_space(12.0);

                                // Right column: Tag fields
                                ui.vertical(|ui| {
                                    let field_w = (ui.available_width() - 92.0).max(140.0);
                                    let mixed = st.mixed;
                                    let row = |ui: &mut Ui,
                                               touched: &mut [bool; 11],
                                               label: &str,
                                               idx: usize,
                                               val: &mut String| {
                                        ui.horizontal(|ui| {
                                            ui.add_sized(
                                                Vec2::new(82.0, 24.0),
                                                egui::Label::new(
                                                    RichText::new(label).size(12.5).color(t.secondary),
                                                ),
                                            );
                                            let hint = if !single && mixed[idx] && !touched[idx] {
                                                "<keep existing>"
                                            } else {
                                                ""
                                            };
                                            let resp = ui.add_sized(
                                                Vec2::new(field_w, 24.0),
                                                egui::TextEdit::singleline(val).hint_text(hint),
                                            );
                                            if resp.changed()
                                                || theme::attach_text_edit_context_menu(&resp, val, false)
                                            {
                                                touched[idx] = true;
                                            }
                                        });
                                        ui.add_space(4.0);
                                    };

                                    row(ui, &mut st.touched, "Title", 0, &mut st.title);
                                    row(ui, &mut st.touched, "Artist", 1, &mut st.artist);
                                    row(ui, &mut st.touched, "Album", 2, &mut st.album);
                                    row(ui, &mut st.touched, "Album Artist", 3, &mut st.album_artist);
                                    ui.horizontal(|ui| {
                                        let half = ((field_w - 58.0) * 0.5).max(58.0);
                                        ui.add_sized(Vec2::new(82.0, 24.0), egui::Label::new(RichText::new("Track #").size(12.5).color(t.secondary)));
                                        let tr_r = ui.add_sized(Vec2::new(half, 24.0), egui::TextEdit::singleline(&mut st.track).hint_text(if !single && st.mixed[4] && !st.touched[4] { "<keep>" } else { "e.g. 1/12" }));
                                        if tr_r.changed() || theme::attach_text_edit_context_menu(&tr_r, &mut st.track, false) {
                                            st.touched[4] = true;
                                        }
                                        ui.add_sized(Vec2::new(50.0, 24.0), egui::Label::new(RichText::new("Year").size(12.5).color(t.secondary)));
                                        let yr_r = ui.add_sized(Vec2::new(half, 24.0), egui::TextEdit::singleline(&mut st.year).hint_text(if !single && st.mixed[6] && !st.touched[6] { "<keep>" } else { "2026" }));
                                        if yr_r.changed() || theme::attach_text_edit_context_menu(&yr_r, &mut st.year, false) {
                                            st.touched[6] = true;
                                        }
                                    });
                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        let half = ((field_w - 58.0) * 0.5).max(58.0);
                                        ui.add_sized(Vec2::new(82.0, 24.0), egui::Label::new(RichText::new("BPM").size(12.5).color(t.secondary)));
                                        let bpm_r = ui.add_sized(Vec2::new(half, 24.0), egui::TextEdit::singleline(&mut st.bpm).hint_text(if !single && st.mixed[8] && !st.touched[8] { "<keep>" } else { "140" }));
                                        if bpm_r.changed() || theme::attach_text_edit_context_menu(&bpm_r, &mut st.bpm, false) {
                                            st.touched[8] = true;
                                        }
                                        ui.add_sized(Vec2::new(50.0, 24.0), egui::Label::new(RichText::new("Key").size(12.5).color(t.secondary)));
                                        let key_r = ui.add_sized(Vec2::new(half, 24.0), egui::TextEdit::singleline(&mut st.key).hint_text(if !single && st.mixed[9] && !st.touched[9] { "<keep>" } else { "Fm" }));
                                        if key_r.changed() || theme::attach_text_edit_context_menu(&key_r, &mut st.key, false) {
                                            st.touched[9] = true;
                                        }
                                    });
                                    ui.add_space(4.0);
                                    row(ui, &mut st.touched, "Genre", 7, &mut st.genre);
                                    row(ui, &mut st.touched, "Disc #", 5, &mut st.disc);
                                    row(ui, &mut st.touched, "Comment", 10, &mut st.comment);
                                });
                            });

                            if let Some(ref err) = st.error {
                                ui.add_space(6.0);
                                ui.label(RichText::new(err).color(t.warning).size(12.0));
                            }
                        });

                    ui.with_layout(Layout::bottom_up(Align::RIGHT), |ui| {
                        ui.horizontal(|ui| {
                            if primary_button(ui, "Save Tags", t, true, glass_on, glass_op).clicked()
                                || ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter))
                            {
                                action = ModalAction::SaveTags {
                                    paths: st.paths.clone(),
                                    patch: st.build_patch(),
                                    cover_url: st.applied_cover_url.clone(),
                                };
                                *close_flag = true;
                            }
                            ui.add_space(8.0);
                            if secondary_button(ui, "Cancel", t, glass_on, glass_op).clicked() {
                                *close_flag = true;
                            }
                        });
                    });
                },
            );
            if close && matches!(action, ModalAction::None) {
                action = ModalAction::Close;
            }
        }

        // =====================================================================
        // 2. BATCH RENAME MODAL (OpenExplorer-style + Tag-to-Filename templates)
        // =====================================================================
        ActiveModal::BulkRename(br) => {
            let preview = rename::compute_preview(&br.items, &br.spec);
            let changed_cnt = preview.iter().filter(|p| p.changed).count();
            let has_conflicts = preview.iter().any(|p| p.conflict.is_some());
            let title = format!("Batch Rename ({} files)", br.items.len());
            let badge_txt = format!("{changed_cnt} changed");
            let badge = Some((badge_txt.as_str(), if has_conflicts { t.warning } else { t.accent }));

            let close = render_glass_modal(
                ctx,
                "bulk_rename",
                &title,
                badge,
                740.0,
                560.0,
                t,
                glass_on,
                glass_op,
                |ui, close_flag| {
                    ui.horizontal_wrapped(|ui| {
                        ui.add_sized(Vec2::new(66.0, 24.0), egui::Label::new(RichText::new("Find").color(t.secondary)));
                        let r1 = ui.add_sized(Vec2::new(160.0, 24.0), egui::TextEdit::singleline(&mut br.spec.find).hint_text("e.g. (BEAT) "));
                        theme::attach_text_edit_context_menu(&r1, &mut br.spec.find, false);
                        ui.add_sized(Vec2::new(56.0, 24.0), egui::Label::new(RichText::new("Replace").color(t.secondary)));
                        let r2 = ui.add_sized(Vec2::new(160.0, 24.0), egui::TextEdit::singleline(&mut br.spec.replace));
                        theme::attach_text_edit_context_menu(&r2, &mut br.spec.replace, false);
                        ui.checkbox(&mut br.spec.case_sensitive, "Match case");
                    });
                    ui.add_space(5.0);

                    ui.horizontal_wrapped(|ui| {
                        ui.add_sized(Vec2::new(66.0, 24.0), egui::Label::new(RichText::new("Prefix").color(t.secondary)));
                        let r3 = ui.add_sized(Vec2::new(120.0, 24.0), egui::TextEdit::singleline(&mut br.spec.prefix));
                        theme::attach_text_edit_context_menu(&r3, &mut br.spec.prefix, false);
                        ui.add_sized(Vec2::new(44.0, 24.0), egui::Label::new(RichText::new("Suffix").color(t.secondary)));
                        let r4 = ui.add_sized(Vec2::new(120.0, 24.0), egui::TextEdit::singleline(&mut br.spec.suffix));
                        theme::attach_text_edit_context_menu(&r4, &mut br.spec.suffix, false);
                        egui::ComboBox::from_id_salt("ren_case_cb")
                            .selected_text(br.spec.case_mode.label())
                            .show_ui(ui, |ui| {
                                for m in RenameCaseMode::ALL {
                                    ui.selectable_value(&mut br.spec.case_mode, *m, m.label());
                                }
                            });
                    });
                    ui.add_space(5.0);

                    ui.horizontal_wrapped(|ui| {
                        ui.add_sized(Vec2::new(66.0, 24.0), egui::Label::new(RichText::new("Number").color(t.secondary)));
                        egui::ComboBox::from_id_salt("ren_num_cb")
                            .selected_text(br.spec.numbering.label())
                            .show_ui(ui, |ui| {
                                for m in NumberingMode::ALL {
                                    ui.selectable_value(&mut br.spec.numbering, *m, m.label());
                                }
                            });
                        if br.spec.numbering != NumberingMode::Off {
                            ui.label(RichText::new("Start:").color(t.secondary));
                            ui.add(egui::DragValue::new(&mut br.spec.number_start).range(0..=9999));
                            ui.label(RichText::new("Digits:").color(t.secondary));
                            ui.add(egui::DragValue::new(&mut br.spec.number_digits).range(1..=4));
                            ui.label(RichText::new("Sep:").color(t.secondary));
                            ui.add_sized(Vec2::new(46.0, 24.0), egui::TextEdit::singleline(&mut br.spec.number_sep));
                        }
                    });
                    ui.add_space(5.0);

                    ui.horizontal_wrapped(|ui| {
                        ui.add_sized(Vec2::new(66.0, 24.0), egui::Label::new(RichText::new("From Tags").color(t.secondary)));
                        let r_tpl = ui.add_sized(
                            Vec2::new(220.0, 24.0),
                            egui::TextEdit::singleline(&mut br.spec.tag_template)
                                .hint_text("%artist% - %title%  (optional)"),
                        );
                        theme::attach_text_edit_context_menu(&r_tpl, &mut br.spec.tag_template, false);
                        for (lbl, tpl) in [
                            ("Artist - Title", "%artist% - %title%"),
                            ("# - Title", "%track% - %title%"),
                            ("BPM", "%bpm%bpm - %title%"),
                        ] {
                            if ui.small_button(lbl).clicked() {
                                br.spec.tag_template = tpl.to_string();
                            }
                        }
                        if !br.spec.tag_template.is_empty() && ui.small_button("Clear").clicked() {
                            br.spec.tag_template.clear();
                        }
                    });
                    ui.add_space(8.0);

                    ui.label(RichText::new("Preview").size(12.5).strong().color(t.secondary));
                    ui.add_space(4.0);
                    let list_h = (ui.available_height() - 48.0).max(90.0);
                    egui::Frame::new()
                        .fill(t.background.gamma_multiply(0.75))
                        .corner_radius(CornerRadius::same(8))
                        .stroke(Stroke::new(1.0, t.border))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("bulk_ren_preview_scroll")
                                .max_height(list_h)
                                .show(ui, |ui| {
                                    let old_col_w = (ui.available_width() * 0.44).clamp(110.0, 280.0);
                                    ui.set_min_width(ui.available_width());
                                    for item in &preview {
                                        ui.horizontal(|ui| {
                                            ui.add_sized(
                                                Vec2::new(old_col_w, 20.0),
                                                egui::Label::new(
                                                    RichText::new(&item.old_name)
                                                        .size(12.0)
                                                        .color(t.secondary),
                                                )
                                                .truncate(),
                                            );
                                            ui.label(RichText::new("→").color(t.secondary));
                                            let col = if item.conflict.is_some() {
                                                t.warning
                                            } else if item.changed {
                                                t.accent
                                            } else {
                                                t.text
                                            };
                                            let lbl = match &item.conflict {
                                                Some(c) => format!("{}  [{}]", item.new_name, c),
                                                None => item.new_name.clone(),
                                            };
                                            ui.add(
                                                egui::Label::new(RichText::new(lbl).size(12.0).color(col))
                                                    .truncate(),
                                            );
                                        });
                                    }
                                });
                        });

                    if let Some(ref e) = br.error {
                        ui.label(RichText::new(e).color(t.warning).size(12.0));
                    }

                    ui.with_layout(Layout::bottom_up(Align::RIGHT), |ui| {
                        ui.horizontal(|ui| {
                            let can_apply = changed_cnt > 0 && !has_conflicts;
                            if primary_button(ui, "Apply Rename", t, can_apply, glass_on, glass_op).clicked() && can_apply
                            {
                                action = ModalAction::ApplyBulkRename { preview };
                                *close_flag = true;
                            }
                            ui.add_space(8.0);
                            if secondary_button(ui, "Cancel", t, glass_on, glass_op).clicked() {
                                *close_flag = true;
                            }
                        });
                    });
                },
            );
            if close && matches!(action, ModalAction::None) {
                action = ModalAction::Close;
            }
        }

        // =====================================================================
        // 3. PREFERENCES MODAL (Instant 0ms open — async tool status!)
        // =====================================================================
        ActiveModal::Settings(st) => {
            let mut theme_dirty = false;
            let mut scale_dirty = false;
            let mut reload_dir = false;
            let mut audio_dirty = false;
            let mut cfg_dirty = false;
            let inst_snap = tool_installer.snapshot();

            let close = render_glass_modal(
                ctx,
                "settings_modal",
                "Preferences",
                None,
                700.0,
                540.0,
                t,
                glass_on,
                glass_op,
                |ui, close_flag| {
                    ui.horizontal(|ui| {
                        ui.set_height(30.0);
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for (tab, lbl) in [
                            (SettingsTab::Appearance, "Appearance"),
                            (SettingsTab::Playback, "Playback"),
                            (SettingsTab::MediaStudio, "Convert"),
                            (SettingsTab::Integrations, "General"),
                        ] {
                            let active = st.tab == tab;
                            if theme::draw_glass_capsule_button(
                                ui,
                                Id::new(("set_tab", lbl)),
                                None,
                                lbl,
                                28.0,
                                false,
                                active,
                                t,
                                glass_on,
                                glass_op,
                            )
                            .clicked()
                            {
                                st.tab = tab;
                            }
                        }
                    });
                    ui.add_space(12.0);

                    let scroll_h = (ui.available_height() - 44.0).max(160.0);
                    egui::ScrollArea::vertical()
                        .id_salt("settings_scroll")
                        .max_height(scroll_h)
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            match st.tab {
                                SettingsTab::Appearance => {
                                    ui.add_space(12.0);
                                    ui.separator();
                                    ui.add_space(8.0);
                                    let sf_snap = sf_fonts.snapshot();
                                    let sf_installed = crate::sf_fonts::is_sf_pro_installed();
                                    if sf_snap.running {
                                        ctx.request_repaint_after(std::time::Duration::from_millis(120));
                                    }
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        settings_label(ui, SETTINGS_LABEL_W, "SF Pro Fonts", t);
                                        let btn_lbl = if sf_snap.running {
                                            "Downloading…"
                                        } else if sf_installed {
                                            "Reinstall SF Pro"
                                        } else {
                                            "Download SF Pro"
                                        };
                                        if secondary_button(ui, btn_lbl, t, glass_on, glass_op)
                                            .clicked()
                                            && !sf_snap.running
                                        {
                                            action = ModalAction::StartSfProDownload;
                                        }
                                        if secondary_button(ui, "Onboarding…", t, glass_on, glass_op)
                                            .clicked()
                                        {
                                            action = ModalAction::OpenOnboarding;
                                        }
                                        let link = ui.add(
                                            egui::Label::new(
                                                RichText::new("Repo ↗")
                                                    .size(11.5)
                                                    .color(t.accent)
                                                    .underline(),
                                            )
                                            .sense(egui::Sense::click()),
                                        );
                                        if link.hovered() {
                                            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                        if link.clicked() {
                                            let _ = open::that(crate::sf_fonts::SF_PRO_REPO_URL);
                                        }
                                    });
                                    if sf_snap.running {
                                        ui.add_space(4.0);
                                        let total = sf_snap.total.max(1) as f32;
                                        paint_progress_bar(ui, (sf_snap.done as f32 / total).clamp(0.0, 1.0), t);
                                        ui.label(
                                            RichText::new(format!(
                                                "Downloading ({}/{}): {}",
                                                (sf_snap.done + 1).min(sf_snap.total),
                                                sf_snap.total,
                                                sf_snap.current_file
                                            ))
                                            .size(11.0)
                                            .color(t.secondary),
                                        );
                                    } else if let Some((ref msg, is_err)) = sf_snap.status {
                                        ui.add_space(3.0);
                                        ui.label(
                                            RichText::new(msg)
                                                .size(11.0)
                                                .color(if is_err { t.warning } else { t.success }),
                                        );
                                    }
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        settings_label(ui, SETTINGS_LABEL_W, "UI Font", t);
                                        let cur_label = if cfg.ui_font.trim().is_empty() {
                                            "Auto (System)".to_string()
                                        } else {
                                            cfg.ui_font.clone()
                                        };
                                        egui::ComboBox::from_id_salt("set_ui_font_combo")
                                            .width(210.0)
                                            .selected_text(cur_label)
                                            .show_ui(ui, |ui| {
                                                let is_auto = cfg.ui_font.trim().is_empty();
                                                if ui
                                                    .selectable_label(is_auto, "Auto (System)")
                                                    .clicked()
                                                    && !is_auto
                                                {
                                                    cfg.ui_font.clear();
                                                    cfg_dirty = true;
                                                    action = ModalAction::ReloadFonts;
                                                }
                                                for fname in theme::list_installed_system_fonts() {
                                                    let is_sel =
                                                        cfg.ui_font.eq_ignore_ascii_case(fname);
                                                    if ui.selectable_label(is_sel, fname).clicked()
                                                        && !is_sel
                                                    {
                                                        cfg.ui_font = fname.clone();
                                                        cfg_dirty = true;
                                                        action = ModalAction::ReloadFonts;
                                                    }
                                                }
                                            });
                                        if !cfg.ui_font.trim().is_empty()
                                            && secondary_button(ui, "Reset", t, glass_on, glass_op)
                                                .clicked()
                                        {
                                            cfg.ui_font.clear();
                                            cfg_dirty = true;
                                            action = ModalAction::ReloadFonts;
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        settings_label(ui, SETTINGS_LABEL_W, "Theme", t);
                                        for (m, lbl) in [
                                            (ThemeMode::Auto, "Auto"),
                                            (ThemeMode::Dark, "Dark"),
                                            (ThemeMode::Light, "Light"),
                                        ] {
                                            if theme::draw_glass_capsule_button(
                                                ui,
                                                Id::new(("set_theme", lbl)),
                                                None,
                                                lbl,
                                                25.0,
                                                cfg.theme_mode == m,
                                                false,
                                                t,
                                                glass_on,
                                                glass_op,
                                            )
                                            .clicked()
                                            {
                                                cfg.theme_mode = m;
                                                theme_dirty = true;
                                                cfg_dirty = true;
                                            }
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Liquid Glass", t);
                                        if theme::draw_pill_toggle(ui, Id::new("set_lg"), &mut cfg.liquid_glass, t.accent, t.foreground).changed() {
                                            theme_dirty = true;
                                            cfg_dirty = true;
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Glass Opacity", t);
                                        if theme::draw_tahoe_slider(ui, &mut cfg.glass_opacity, 0.20..=1.00, 190.0, t.accent, t.foreground).changed() {
                                            theme_dirty = true;
                                            cfg_dirty = true;
                                        }
                                        ui.label(
                                            RichText::new(format!("{:.0}%", cfg.glass_opacity * 100.0))
                                                .size(12.0)
                                                .color(t.secondary),
                                        );
                                    });
                                    ui.add_space(8.0);

                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        settings_label(ui, SETTINGS_LABEL_W, "UI Scale", t);
                                        if theme::draw_glass_capsule_button(
                                            ui,
                                            Id::new("set_scale_minus"),
                                            None,
                                            "−",
                                            25.0,
                                            false,
                                            false,
                                            t,
                                            glass_on,
                                            glass_op,
                                        )
                                        .clicked()
                                        {
                                            let next = ((cfg.ui_scale - 0.05) / 0.05).round() * 0.05;
                                            cfg.ui_scale = next.clamp(0.75, 1.50);
                                            scale_dirty = true;
                                            cfg_dirty = true;
                                        }
                                        for (pct, val) in [
                                            ("75%", 0.75f32),
                                            ("85%", 0.85),
                                            ("100%", 1.00),
                                            ("115%", 1.15),
                                            ("125%", 1.25),
                                            ("150%", 1.50),
                                        ] {
                                            let is_cur = (cfg.ui_scale - val).abs() < 0.015;
                                            if theme::draw_glass_capsule_button(
                                                ui,
                                                Id::new(("set_scale_preset", pct)),
                                                None,
                                                pct,
                                                25.0,
                                                is_cur,
                                                false,
                                                t,
                                                glass_on,
                                                glass_op,
                                            )
                                            .clicked()
                                            {
                                                cfg.ui_scale = val;
                                                scale_dirty = true;
                                                cfg_dirty = true;
                                            }
                                        }
                                        if theme::draw_glass_capsule_button(
                                            ui,
                                            Id::new("set_scale_plus"),
                                            None,
                                            "+",
                                            25.0,
                                            false,
                                            false,
                                            t,
                                            glass_on,
                                            glass_op,
                                        )
                                        .clicked()
                                        {
                                            let next = ((cfg.ui_scale + 0.05) / 0.05).round() * 0.05;
                                            cfg.ui_scale = next.clamp(0.75, 1.50);
                                            scale_dirty = true;
                                            cfg_dirty = true;
                                        }
                                    });

                                    ui.add_space(12.0);
                                    ui.separator();
                                    ui.add_space(8.0);
                                    ui.label(RichText::new("Visualizer").strong().color(t.text));
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        settings_label(ui, SETTINGS_LABEL_W, "Position", t);
                                        for &pos in VisualizerPosition::ALL {
                                            if theme::draw_glass_capsule_button(
                                                ui,
                                                Id::new(("set_vis_pos", pos.short_label())),
                                                None,
                                                pos.short_label(),
                                                25.0,
                                                cfg.visualizer_position == pos,
                                                false,
                                                t,
                                                glass_on,
                                                glass_op,
                                            )
                                            .clicked()
                                            {
                                                cfg.visualizer_position = pos;
                                                cfg_dirty = true;
                                            }
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Style", t);
                                        let mut cur_primary = cfg
                                            .visualizer_stack
                                            .first()
                                            .copied()
                                            .unwrap_or(cfg.visualizer_preset);
                                        egui::ComboBox::from_id_salt("set_vis_preset")
                                            .width(190.0)
                                            .selected_text(cur_primary.label())
                                            .show_ui(ui, |ui| {
                                                for &preset in VisualizerPreset::ALL {
                                                    if ui
                                                        .selectable_value(
                                                            &mut cur_primary,
                                                            preset,
                                                            preset.label(),
                                                        )
                                                        .changed()
                                                    {
                                                        cfg.set_primary_visualizer(cur_primary);
                                                        cfg_dirty = true;
                                                    }
                                                }
                                            });
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        settings_label(ui, SETTINGS_LABEL_W, "Color", t);
                                        let accent_rgb = [t.accent.r(), t.accent.g(), t.accent.b()];
                                        for &swatch in VisualizerColorPreset::SWATCHES {
                                            let [r, g, b] = swatch.swatch_rgb(
                                                t.dark,
                                                accent_rgb,
                                                cfg.visualizer_custom_rgb,
                                            );
                                            let col = Color32::from_rgb(r, g, b);
                                            let active = cfg.visualizer_color == swatch;
                                            let (sr, sresp) = ui.allocate_exact_size(
                                                Vec2::splat(22.0),
                                                egui::Sense::click(),
                                            );
                                            if active {
                                                ui.painter().circle_stroke(
                                                    sr.center(),
                                                    10.0,
                                                    Stroke::new(2.0, t.text),
                                                );
                                            } else if sresp.hovered() {
                                                ui.painter().circle_stroke(
                                                    sr.center(),
                                                    10.0,
                                                    Stroke::new(1.5, t.secondary),
                                                );
                                            }
                                            ui.painter().circle_filled(sr.center(), 7.5, col);
                                            if sresp.clicked() {
                                                cfg.visualizer_color = swatch;
                                                cfg_dirty = true;
                                            }
                                            sresp.on_hover_text(swatch.label());
                                        }
                                        ui.add_space(4.0);
                                        let custom_active =
                                            cfg.visualizer_color == VisualizerColorPreset::Custom;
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
                                            cfg_dirty = true;
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Split Stereo (L / R)", t);
                                        if theme::draw_pill_toggle(
                                            ui,
                                            Id::new("set_vis_stereo"),
                                            &mut cfg.visualizer_stereo_split,
                                            t.accent,
                                            t.foreground,
                                        )
                                        .changed()
                                        {
                                            cfg_dirty = true;
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Loudness & Phase", t);
                                        if theme::draw_pill_toggle(
                                            ui,
                                            Id::new("set_loudness_strip"),
                                            &mut cfg.loudness_meter_strip,
                                            t.accent,
                                            t.foreground,
                                        )
                                        .changed()
                                        {
                                            cfg_dirty = true;
                                        }
                                    });
                                }

                                SettingsTab::Playback => {
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "1-Click Play", t);
                                        if theme::draw_pill_toggle(ui, Id::new("set_1click"), &mut cfg.single_click_play, t.accent, t.foreground).changed() {
                                            cfg_dirty = true;
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Auto-Advance", t);
                                        if theme::draw_pill_toggle(ui, Id::new("set_auto"), &mut cfg.auto_advance, t.accent, t.foreground).changed() {
                                            audio_dirty = true;
                                            cfg_dirty = true;
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Loop Track", t);
                                        if theme::draw_pill_toggle(ui, Id::new("set_loop"), &mut cfg.loop_track, t.accent, t.foreground).changed() {
                                            audio_dirty = true;
                                            cfg_dirty = true;
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Shuffle", t);
                                        if theme::draw_pill_toggle(ui, Id::new("set_shuffle"), &mut cfg.shuffle, t.accent, t.foreground).changed() {
                                            audio_dirty = true;
                                            cfg_dirty = true;
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Hide Video Files", t);
                                        if theme::draw_pill_toggle(ui, Id::new("set_hidevid"), &mut cfg.hide_video_files, t.accent, t.foreground).changed() {
                                            reload_dir = true;
                                            cfg_dirty = true;
                                        }
                                    });
                                    ui.add_space(12.0);
                                    ui.separator();
                                    ui.add_space(8.0);
                                    ui.label(RichText::new("Transport Bar").strong().color(t.text));
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "A-B Loop Button", t);
                                        if theme::draw_pill_toggle(ui, Id::new("set_show_ab"), &mut cfg.show_ab_loop_button, t.accent, t.foreground).changed() {
                                            cfg_dirty = true;
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Mono Button", t);
                                        if theme::draw_pill_toggle(ui, Id::new("set_show_mono"), &mut cfg.show_mono_button, t.accent, t.foreground).changed() {
                                            cfg_dirty = true;
                                        }
                                    });
                                }

                                SettingsTab::MediaStudio => {
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Default Format", t);
                                        egui::ComboBox::from_id_salt("set_dl_fmt")
                                            .width(190.0)
                                            .selected_text(cfg.downloader.default_format.label())
                                            .show_ui(ui, |ui| {
                                                for f in DownloadFormat::ALL {
                                                    if ui.selectable_value(&mut cfg.downloader.default_format, *f, f.label()).changed() {
                                                        cfg_dirty = true;
                                                    }
                                                }
                                            });
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Playlist Mode", t);
                                        egui::ComboBox::from_id_salt("set_pl_mode")
                                            .width(190.0)
                                            .selected_text(cfg.downloader.default_playlist_mode.label())
                                            .show_ui(ui, |ui| {
                                                for pm in PlaylistMode::ALL {
                                                    if ui.selectable_value(&mut cfg.downloader.default_playlist_mode, *pm, pm.label()).changed() {
                                                        cfg_dirty = true;
                                                    }
                                                }
                                            });
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Embed Metadata", t);
                                        if theme::draw_pill_toggle(
                                            ui,
                                            Id::new("set_embed_meta"),
                                            &mut cfg.downloader.embed_metadata,
                                            t.accent,
                                            t.foreground,
                                        )
                                        .changed()
                                        {
                                            cfg_dirty = true;
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Embed Cover Art", t);
                                        if theme::draw_pill_toggle(
                                            ui,
                                            Id::new("set_embed_thumb"),
                                            &mut cfg.downloader.embed_thumbnail,
                                            t.accent,
                                            t.foreground,
                                        )
                                        .changed()
                                        {
                                            cfg_dirty = true;
                                        }
                                    });

                                    ui.add_space(12.0);
                                    ui.separator();
                                    ui.add_space(8.0);
                                    ui.label(RichText::new("CLI Tools").strong().color(t.text));
                                    ui.add_space(8.0);

                                    for (lbl, path_ref, ok, target) in [
                                        ("yt-dlp", &mut cfg.downloader.ytdlp_path, tool_status.ytdlp_ok, InstallToolTarget::YtDlp),
                                        ("spotDL", &mut cfg.downloader.spotdl_path, tool_status.spotdl_ok, InstallToolTarget::SpotDl),
                                        ("FFmpeg", &mut cfg.downloader.ffmpeg_path, tool_status.ffmpeg_ok, InstallToolTarget::Ffmpeg),
                                    ] {
                                        ui.horizontal(|ui| {
                                            ui.set_height(28.0);
                                            ui.spacing_mut().item_spacing.x = 8.0;
                                            settings_label(ui, SETTINGS_LABEL_W, lbl, t);
                                            let tool_r = ui.add_sized(
                                                Vec2::new(220.0, 24.0),
                                                egui::TextEdit::singleline(path_ref),
                                            );
                                            if tool_r.changed()
                                                || theme::attach_text_edit_context_menu(&tool_r, path_ref, false)
                                            {
                                                cfg_dirty = true;
                                            }
                                            let (st_r, _) = ui.allocate_exact_size(
                                                Vec2::new(54.0, 24.0),
                                                egui::Sense::hover(),
                                            );
                                            ui.painter().text(
                                                Pos2::new(st_r.left(), st_r.center().y),
                                                Align2::LEFT_CENTER,
                                                if ok { "OK" } else { "Missing" },
                                                FontId::proportional(12.0),
                                                if ok { t.success } else { t.warning },
                                            );
                                            if !ok
                                                && !inst_snap.active
                                                && secondary_button(ui, "Install", t, glass_on, glass_op).clicked()
                                            {
                                                action = ModalAction::InstallTool(target);
                                            }
                                        });
                                        ui.add_space(6.0);
                                    }

                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(28.0);
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        settings_label(ui, SETTINGS_LABEL_W, "", t);
                                        if tool_status.any_missing()
                                            && primary_button(
                                                ui,
                                                if inst_snap.active { "Installing…" } else { "Install Missing" },
                                                t,
                                                !inst_snap.active,
                                                glass_on,
                                                glass_op,
                                            )
                                            .clicked()
                                            && !inst_snap.active
                                        {
                                            action = ModalAction::InstallTool(InstallToolTarget::AllMissing);
                                        }
                                        let chk_lbl = if tool_probing { "Checking…" } else { "Re-check" };
                                        if secondary_button(ui, chk_lbl, t, glass_on, glass_op).clicked() && !tool_probing {
                                            action = ModalAction::RecheckTools;
                                        }
                                    });
                                    if !inst_snap.status_line.is_empty() {
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            ui.add_space(SETTINGS_LABEL_W + 8.0);
                                            ui.label(
                                                RichText::new(&inst_snap.status_line)
                                                    .size(11.5)
                                                    .color(if inst_snap.active { t.accent } else { t.secondary }),
                                            );
                                        });
                                    }
                                }

                                SettingsTab::Integrations => {
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Close to Tray", t);
                                        if theme::draw_pill_toggle(ui, Id::new("set_close_tray"), &mut cfg.close_to_tray, t.accent, t.foreground).changed() {
                                            cfg_dirty = true;
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(28.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Default Audio Player", t);
                                        if primary_button(ui, "Set as Default", t, true, glass_on, glass_op).clicked() {
                                            match tray::register_as_default_audio_player() {
                                                Ok(msg) => st.default_app_status = Some((msg, false)),
                                                Err(err) => st.default_app_status = Some((err, true)),
                                            }
                                        }
                                    });
                                    if let Some((ref msg, is_err)) = st.default_app_status {
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            ui.add_space(SETTINGS_LABEL_W + 8.0);
                                            ui.label(
                                                RichText::new(msg)
                                                    .size(11.5)
                                                    .color(if is_err { t.warning } else { t.success }),
                                            );
                                        });
                                    }

                                    ui.add_space(12.0);
                                    ui.separator();
                                    ui.add_space(8.0);
                                    ui.label(RichText::new("Discord Rich Presence").strong().color(t.text));
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        settings_label(ui, SETTINGS_LABEL_W, "Discord RPC", t);
                                        if theme::draw_pill_toggle(
                                            ui,
                                            Id::new("set_discord_rpc"),
                                            &mut cfg.discord_rpc_enabled,
                                            t.accent,
                                            t.foreground,
                                        )
                                        .changed()
                                        {
                                            cfg_dirty = true;
                                        }
                                        let (dot_col, status_col) = match rpc_status {
                                            RpcConnectionStatus::Connected { .. } => {
                                                (t.success, t.success)
                                            }
                                            RpcConnectionStatus::Error(_) => (t.warning, t.warning),
                                            _ => (t.secondary.gamma_multiply(0.7), t.secondary),
                                        };
                                        let (dr, _) = ui.allocate_exact_size(
                                            Vec2::splat(8.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().circle_filled(dr.center(), 3.5, dot_col);
                                        ui.label(
                                            RichText::new(rpc_status.label())
                                                .size(11.5)
                                                .color(status_col),
                                        );
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Only Tagged Songs", t);
                                        if theme::draw_pill_toggle(
                                            ui,
                                            Id::new("set_discord_tagged"),
                                            &mut cfg.discord_only_tagged_tracks,
                                            t.accent,
                                            t.foreground,
                                        )
                                        .changed()
                                        {
                                            cfg_dirty = true;
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Show When Paused", t);
                                        if theme::draw_pill_toggle(
                                            ui,
                                            Id::new("set_discord_paused"),
                                            &mut cfg.discord_show_when_paused,
                                            t.accent,
                                            t.foreground,
                                        )
                                        .changed()
                                        {
                                            cfg_dirty = true;
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(26.0);
                                        settings_label(ui, SETTINGS_LABEL_W, "Online Cover Art", t);
                                        if theme::draw_pill_toggle(
                                            ui,
                                            Id::new("set_discord_cover"),
                                            &mut cfg.discord_fetch_cover_art,
                                            t.accent,
                                            t.foreground,
                                        )
                                        .changed()
                                        {
                                            cfg_dirty = true;
                                        }
                                    });

                                    ui.add_space(12.0);
                                    ui.separator();
                                    ui.add_space(8.0);
                                    ui.label(RichText::new("OpenExplorer").strong().color(t.text));
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(28.0);
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        settings_label(ui, SETTINGS_LABEL_W, "Executable", t);
                                        let edit_w = (ui.available_width() - 96.0).max(160.0);
                                        let oe_r = ui.add_sized(
                                            Vec2::new(edit_w, 24.0),
                                            egui::TextEdit::singleline(&mut cfg.open_explorer_path)
                                                .hint_text("Auto-detect"),
                                        );
                                        if oe_r.changed()
                                            || theme::attach_text_edit_context_menu(
                                                &oe_r,
                                                &mut cfg.open_explorer_path,
                                                false,
                                            )
                                        {
                                            cfg_dirty = true;
                                        }
                                        if secondary_button(ui, "Browse…", t, glass_on, glass_op).clicked() {
                                            if let Some(p) = pick_exe_dialog("Select OpenExplorer Executable") {
                                                cfg.open_explorer_path = p.display().to_string();
                                                cfg_dirty = true;
                                            }
                                        }
                                    });
                                    if let Some(ref p) = st.detected_open_explorer {
                                        ui.add_space(3.0);
                                        ui.horizontal(|ui| {
                                            ui.add_space(SETTINGS_LABEL_W + 8.0);
                                            ui.label(
                                                RichText::new(format!("Detected: {}", p.display()))
                                                    .size(11.0)
                                                    .color(t.success),
                                            );
                                        });
                                    }

                                    ui.add_space(12.0);
                                    ui.separator();
                                    ui.add_space(8.0);
                                    ui.label(RichText::new("Genius Lookup").strong().color(t.text));
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.set_height(28.0);
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        settings_label(ui, SETTINGS_LABEL_W, "API Token", t);
                                        let edit_w = (ui.available_width() - 120.0).max(160.0);
                                        let gn_r = ui.add_sized(
                                            Vec2::new(edit_w, 24.0),
                                            egui::TextEdit::singleline(&mut cfg.genius_api_token)
                                                .password(true)
                                                .hint_text("Optional"),
                                        );
                                        if gn_r.changed()
                                            || theme::attach_text_edit_context_menu(
                                                &gn_r,
                                                &mut cfg.genius_api_token,
                                                true,
                                            )
                                        {
                                            cfg_dirty = true;
                                        }
                                        if secondary_button(ui, "Get Token ↗", t, glass_on, glass_op).clicked() {
                                            let _ = open::that("https://genius.com/api-clients");
                                        }
                                    });
                                }
                            }
                        });

                    ui.with_layout(Layout::bottom_up(Align::RIGHT), |ui| {
                        if primary_button(ui, "Done", t, true, glass_on, glass_op).clicked() {
                            *close_flag = true;
                        }
                    });
                },
            );

            if cfg_dirty && matches!(action, ModalAction::None) {
                cfg.save();
                action = ModalAction::ConfigChanged {
                    theme_dirty,
                    scale_dirty,
                    reload_dir,
                    audio_dirty,
                };
            }
            if close && matches!(action, ModalAction::None) {
                action = ModalAction::Close;
            }
        }
    }

    action
}

fn paint_progress_bar(ui: &mut Ui, progress: f32, t: &TahoeTheme) {
    let (bar_r, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 8.0), egui::Sense::hover());
    theme::paint_squircle_filled(ui.painter(), bar_r, 4.0, t.foreground.gamma_multiply(0.55));
    if progress > 0.005 {
        let fill_w = (bar_r.width() * progress.clamp(0.0, 1.0))
            .max(8.0)
            .min(bar_r.width());
        let fill_r = Rect::from_min_size(bar_r.min, Vec2::new(fill_w, bar_r.height()));
        theme::paint_squircle_filled(
            ui.painter(),
            fill_r,
            4.0,
            if progress >= 0.999 { t.success } else { t.accent },
        );
    }
}
