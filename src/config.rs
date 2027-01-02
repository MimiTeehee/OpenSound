//! Persisted configuration for OpenSound (`%APPDATA%\OpenSound\config.json`).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    Auto,
    Dark,
    Light,
}

impl Default for ThemeMode {
    fn default() -> Self {
        Self::Auto
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadFormat {
    Mp3,
    Wav,
    Flac,
    Opus,
    M4a,
    Ogg,
    Mp4,
}

impl Default for DownloadFormat {
    fn default() -> Self {
        Self::Mp3
    }
}

impl DownloadFormat {
    pub const ALL: &'static [Self] = &[
        Self::Mp3,
        Self::Wav,
        Self::Flac,
        Self::Opus,
        Self::M4a,
        Self::Ogg,
        Self::Mp4,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Mp3 => "MP3 (320k)",
            Self::Wav => "WAV (Lossless)",
            Self::Flac => "FLAC (Lossless)",
            Self::Opus => "OPUS",
            Self::M4a => "M4A (AAC)",
            Self::Ogg => "OGG (Vorbis)",
            Self::Mp4 => "MP4 (Video)",
        }
    }

    pub fn ytdlp_arg(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Wav => "wav",
            Self::Flac => "flac",
            Self::Opus => "opus",
            Self::M4a => "m4a",
            Self::Ogg => "vorbis",
            Self::Mp4 => "mp4",
        }
    }

    pub fn spotdl_arg(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Wav => "wav",
            Self::Flac => "flac",
            Self::Opus => "opus",
            Self::M4a => "m4a",
            Self::Ogg => "ogg",
            Self::Mp4 => "mp3",
        }
    }

    pub fn is_video(self) -> bool {
        matches!(self, Self::Mp4)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaylistMode {
    Auto,
    Playlist,
    SingleTrack,
}

impl Default for PlaylistMode {
    fn default() -> Self {
        Self::Auto
    }
}

impl PlaylistMode {
    pub const ALL: &'static [Self] = &[Self::Auto, Self::Playlist, Self::SingleTrack];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Playlist => "Playlist",
            Self::SingleTrack => "Single Track",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloaderConfig {
    pub default_format: DownloadFormat,
    pub default_playlist_mode: PlaylistMode,
    pub embed_metadata: bool,
    pub embed_thumbnail: bool,
    pub default_output_dir: Option<PathBuf>,
    #[serde(default)]
    pub saved_folders: Vec<PathBuf>,
    pub ytdlp_path: String,
    pub spotdl_path: String,
    pub ffmpeg_path: String,
}

impl Default for DownloaderConfig {
    fn default() -> Self {
        Self {
            default_format: DownloadFormat::Mp3,
            default_playlist_mode: PlaylistMode::Auto,
            embed_metadata: true,
            embed_thumbnail: true,
            default_output_dir: None,
            saved_folders: Vec::new(),
            ytdlp_path: "yt-dlp".to_string(),
            spotdl_path: "spotdl".to_string(),
            ffmpeg_path: "ffmpeg".to_string(),
        }
    }
}

/// Helper to toggle a folder path in a saved-folders list (case-insensitive).
/// Returns `true` if added, `false` if removed.
pub fn toggle_saved_folder_in_vec(saved_folders: &mut Vec<PathBuf>, dir: &Path) -> bool {
    let key = dir.to_string_lossy();
    let norm = key.trim_end_matches(['\\', '/']);
    if norm.is_empty() {
        return false;
    }
    if let Some(pos) = saved_folders.iter().position(|p| {
        p.to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .eq_ignore_ascii_case(norm)
    }) {
        saved_folders.remove(pos);
        false
    } else {
        saved_folders.push(dir.to_path_buf());
        true
    }
}

#[cfg(test)]
impl DownloaderConfig {
    /// Toggles `dir` in `saved_folders` (case-insensitive). Returns `true` if added, `false` if removed.
    pub fn toggle_saved_folder(&mut self, dir: &Path) -> bool {
        toggle_saved_folder_in_vec(&mut self.saved_folders, dir)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VisualizerPreset {
    LiveSpectrum,
    DigitalBars,
    #[serde(alias = "RetroOscilloscope")]
    LiveOscilloscope,
    StereoVectorscope,
    Spectrogram,
    PeakHistory,
    StereoBalance,
    ResonicClassic,
    SoundCloudMirror,
    NeonGlow,
    MinimalRibbon,
}

impl Default for VisualizerPreset {
    fn default() -> Self {
        Self::LiveSpectrum
    }
}

impl VisualizerPreset {
    pub const ALL: &'static [Self] = &[
        Self::LiveSpectrum,
        Self::DigitalBars,
        Self::LiveOscilloscope,
        Self::StereoVectorscope,
        Self::Spectrogram,
        Self::PeakHistory,
        Self::StereoBalance,
        Self::ResonicClassic,
        Self::SoundCloudMirror,
        Self::NeonGlow,
        Self::MinimalRibbon,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::LiveSpectrum => "Live Spectrum + Wave",
            Self::DigitalBars => "Live Digital Bars",
            Self::LiveOscilloscope => "Live Oscilloscope",
            Self::StereoVectorscope => "Stereo Vectorscope",
            Self::Spectrogram => "Spectrogram",
            Self::PeakHistory => "Peak History",
            Self::StereoBalance => "Stereo Balance",
            Self::ResonicClassic => "Classic Waveform",
            Self::SoundCloudMirror => "Mirror Bars",
            Self::NeonGlow => "Neon Glow",
            Self::MinimalRibbon => "Minimal Ribbon",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VisualizerPosition {
    Top,
    Bottom,
    Showcase,
    Hidden,
}

impl Default for VisualizerPosition {
    fn default() -> Self {
        Self::Top
    }
}

impl VisualizerPosition {
    pub const ALL: &'static [Self] = &[Self::Top, Self::Bottom, Self::Showcase, Self::Hidden];

    pub fn label(self) -> &'static str {
        match self {
            Self::Top => "Top",
            Self::Bottom => "Bottom",
            Self::Showcase => "Big Cover",
            Self::Hidden => "Compact Playbar",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Top => "Top",
            Self::Bottom => "Bottom",
            Self::Showcase => "Cover",
            Self::Hidden => "Compact",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Showcase,
            Self::Showcase => Self::Hidden,
            Self::Hidden => Self::Top,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VisualizerColorPreset {
    Monochrome,
    Accent,
    TahoeBlue,
    AppleOrange,
    Emerald,
    RosePink,
    ElectricViolet,
    AmberGold,
    MintCyan,
    Custom,
}

impl Default for VisualizerColorPreset {
    fn default() -> Self {
        Self::Monochrome
    }
}

impl VisualizerColorPreset {
    /// All built-in swatch presets (excluding `Custom`, which uses the interactive RGB picker).
    pub const SWATCHES: &'static [Self] = &[
        Self::Monochrome,
        Self::Accent,
        Self::TahoeBlue,
        Self::AppleOrange,
        Self::Emerald,
        Self::RosePink,
        Self::ElectricViolet,
        Self::AmberGold,
        Self::MintCyan,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Monochrome => "Monochrome",
            Self::Accent => "System Accent",
            Self::TahoeBlue => "Tahoe Blue",
            Self::AppleOrange => "Apple Orange",
            Self::Emerald => "Emerald",
            Self::RosePink => "Rose Pink",
            Self::ElectricViolet => "Electric Violet",
            Self::AmberGold => "Amber Gold",
            Self::MintCyan => "Mint Cyan",
            Self::Custom => "Custom",
        }
    }

    pub fn swatch_rgb(self, dark: bool, accent_rgb: [u8; 3], custom_rgb: [u8; 3]) -> [u8; 3] {
        match self {
            Self::Monochrome => {
                if dark {
                    [0xE5, 0xE5, 0xEA]
                } else {
                    [0x3A, 0x3A, 0x3C]
                }
            }
            Self::Accent => accent_rgb,
            Self::TahoeBlue => [0x0A, 0x84, 0xFF],
            Self::AppleOrange => [0xFF, 0x6B, 0x35],
            Self::Emerald => [0x30, 0xD1, 0x58],
            Self::RosePink => [0xFF, 0x37, 0x5F],
            Self::ElectricViolet => [0xBF, 0x5A, 0xF2],
            Self::AmberGold => [0xFF, 0xD6, 0x0A],
            Self::MintCyan => [0x64, 0xD2, 0xFF],
            Self::Custom => custom_rgb,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub theme_mode: ThemeMode,
    pub liquid_glass: bool,
    pub glass_opacity: f32,
    pub ui_scale: f32,
    #[serde(default)]
    pub ui_font: String,
    pub content_zoom: f32,
    pub volume: f32,
    pub muted: bool,
    pub auto_advance: bool,
    pub loop_track: bool,
    pub shuffle: bool,
    pub mono: bool,
    pub show_ab_loop_button: bool,
    pub show_mono_button: bool,
    pub single_click_play: bool,
    pub hide_video_files: bool,
    pub close_to_tray: bool,
    #[serde(default)]
    pub onboarding_completed: bool,
    pub sidebar_open: bool,
    pub sidebar_width: f32,
    pub visualizer_preset: VisualizerPreset,
    #[serde(default = "Vec::new")]
    pub visualizer_stack: Vec<VisualizerPreset>,
    pub visualizer_position: VisualizerPosition,
    pub visualizer_color: VisualizerColorPreset,
    pub visualizer_custom_rgb: [u8; 3],
    pub visualizer_stereo_split: bool,
    #[serde(alias = "minimeters_strip")]
    pub loudness_meter_strip: bool,
    pub last_dir: Option<PathBuf>,
    pub pinned_folders: Vec<PathBuf>,
    pub open_explorer_path: String,
    pub genius_api_token: String,
    pub discord_rpc_enabled: bool,
    pub discord_client_id: String,
    pub discord_show_when_paused: bool,
    pub discord_fetch_cover_art: bool,
    pub discord_only_tagged_tracks: bool,
    pub downloader: DownloaderConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        let mut pinned = Vec::new();
        if let Some(music) = dirs::audio_dir() {
            if music.is_dir() {
                pinned.push(music);
            }
        }
        if let Some(dl) = dirs::download_dir() {
            if dl.is_dir() && !pinned.contains(&dl) {
                pinned.push(dl);
            }
        }
        if let Some(desktop) = dirs::desktop_dir() {
            let beats = desktop.join("Me").join("Beats");
            if beats.is_dir() && !pinned.contains(&beats) {
                pinned.push(beats);
            }
            if desktop.is_dir() && !pinned.contains(&desktop) {
                pinned.push(desktop);
            }
        }
        let last_dir = pinned.first().cloned().or_else(dirs::home_dir);
        Self {
            theme_mode: ThemeMode::Auto,
            liquid_glass: true,
            glass_opacity: 0.62,
            ui_scale: 1.0,
            ui_font: String::new(),
            content_zoom: 1.0,
            volume: 0.80,
            muted: false,
            auto_advance: true,
            loop_track: false,
            shuffle: false,
            mono: false,
            show_ab_loop_button: false,
            show_mono_button: false,
            single_click_play: true,
            hide_video_files: true,
            close_to_tray: false,
            onboarding_completed: false,
            sidebar_open: true,
            sidebar_width: 232.0,
            visualizer_preset: VisualizerPreset::LiveSpectrum,
            visualizer_stack: vec![VisualizerPreset::LiveSpectrum],
            visualizer_position: VisualizerPosition::Top,
            visualizer_color: VisualizerColorPreset::Monochrome,
            visualizer_custom_rgb: [0x0A, 0x84, 0xFF],
            visualizer_stereo_split: true,
            loudness_meter_strip: true,
            last_dir,
            pinned_folders: pinned,
            open_explorer_path: String::new(),
            genius_api_token: String::new(),
            discord_rpc_enabled: true,
            discord_client_id: String::new(),
            discord_show_when_paused: true,
            discord_fetch_cover_art: true,
            discord_only_tagged_tracks: true,
            downloader: DownloaderConfig::default(),
        }
    }
}

pub fn app_data_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("OpenSound")
}

pub fn config_file_path() -> PathBuf {
    app_data_dir().join("config.json")
}

impl AppConfig {
    pub fn load() -> Self {
        let path = config_file_path();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(mut cfg) = serde_json::from_str::<Self>(&raw) {
                cfg.sanitize();
                return cfg;
            }
        }
        Self::default()
    }

    pub fn sanitize(&mut self) {
        self.glass_opacity = self.glass_opacity.clamp(0.20, 1.00);
        self.ui_scale =
            ((self.ui_scale.clamp(0.75, 1.50) / 0.05).round() * 0.05).clamp(0.75, 1.50);
        self.content_zoom =
            ((self.content_zoom.clamp(0.75, 1.60) / 0.05).round() * 0.05).clamp(0.75, 1.60);
        self.volume = self.volume.clamp(0.0, 1.0);
        self.sidebar_width = self.sidebar_width.clamp(165.0, 420.0);
        if self.visualizer_stack.is_empty() {
            self.visualizer_stack.push(self.visualizer_preset);
        }
        if self.visualizer_stack.len() > 4 {
            self.visualizer_stack.truncate(4);
        }
        self.visualizer_preset = self.visualizer_stack[0];
    }

    pub fn set_primary_visualizer(&mut self, preset: VisualizerPreset) {
        if self.visualizer_stack.is_empty() {
            self.visualizer_stack.push(preset);
        } else {
            self.visualizer_stack[0] = preset;
        }
        self.visualizer_preset = preset;
    }

    pub fn set_visualizer_slot(&mut self, idx: usize, preset: VisualizerPreset) {
        if self.visualizer_stack.is_empty() {
            self.visualizer_stack.push(preset);
        } else if idx < self.visualizer_stack.len() {
            self.visualizer_stack[idx] = preset;
        }
        self.visualizer_preset = self.visualizer_stack[0];
    }

    pub fn add_visualizer_slot(&mut self, preset: VisualizerPreset) -> bool {
        if self.visualizer_stack.is_empty() {
            self.visualizer_stack.push(self.visualizer_preset);
        }
        if self.visualizer_stack.len() >= 4 {
            return false;
        }
        self.visualizer_stack.push(preset);
        self.visualizer_preset = self.visualizer_stack[0];
        true
    }

    pub fn remove_visualizer_slot(&mut self, idx: usize) -> bool {
        if self.visualizer_stack.len() <= 1 || idx >= self.visualizer_stack.len() {
            return false;
        }
        self.visualizer_stack.remove(idx);
        self.visualizer_preset = self.visualizer_stack[0];
        true
    }

    pub fn move_visualizer_slot(&mut self, idx: usize, delta: isize) -> bool {
        let len = self.visualizer_stack.len();
        if len <= 1 || idx >= len {
            return false;
        }
        let target = idx as isize + delta;
        if target < 0 || target >= len as isize {
            return false;
        }
        self.visualizer_stack.swap(idx, target as usize);
        self.visualizer_preset = self.visualizer_stack[0];
        true
    }

    pub fn save(&self) {
        let dir = app_data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let mut normalized = self.clone();
        normalized.sanitize();
        if let Ok(json) = serde_json::to_string_pretty(&normalized) {
            let _ = std::fs::write(config_file_path(), json);
        }
    }

    pub fn pin_folder(&mut self, dir: &Path) {
        if !dir.is_dir() {
            return;
        }
        if !self
            .pinned_folders
            .iter()
            .any(|p| p.to_string_lossy().eq_ignore_ascii_case(&dir.to_string_lossy()))
        {
            self.pinned_folders.push(dir.to_path_buf());
            self.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_folders_toggle_is_case_insensitive() {
        let mut dc = DownloaderConfig::default();
        assert!(dc.toggle_saved_folder(Path::new(r"C:\Music\Beats")));
        assert_eq!(dc.saved_folders.len(), 1);
        assert!(!dc.toggle_saved_folder(Path::new(r"c:\music\beats\")));
        assert!(dc.saved_folders.is_empty());
    }

    #[test]
    fn default_config_matches_tahoe_defaults() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.visualizer_preset, VisualizerPreset::LiveSpectrum);
        assert_eq!(cfg.visualizer_stack, vec![VisualizerPreset::LiveSpectrum]);
        assert_eq!(cfg.visualizer_color, VisualizerColorPreset::Monochrome);
        assert_eq!(cfg.visualizer_position, VisualizerPosition::Top);
        assert!(!cfg.show_ab_loop_button);
        assert!(!cfg.show_mono_button);
        assert!(!cfg.shuffle);
        assert!((cfg.content_zoom - 1.0).abs() < 1e-6);
        assert!(cfg.loudness_meter_strip);
        assert!(!cfg.close_to_tray);
        assert!(cfg.discord_rpc_enabled);
        assert!(cfg.discord_show_when_paused);
        assert!(cfg.discord_fetch_cover_art);
        assert!(cfg.discord_only_tagged_tracks);
        assert!(cfg.discord_client_id.is_empty());
    }

    #[test]
    fn legacy_config_with_removed_lastfm_key_and_retro_osc_deserializes_cleanly() {
        let legacy_json = r#"{
            "theme_mode": "Dark",
            "volume": 0.65,
            "sidebar_width": 240.0,
            "visualizer_preset": "RetroOscilloscope",
            "minimeters_strip": false,
            "lastfm": {
                "enabled": true,
                "api_key": "abc",
                "username": "mari"
            }
        }"#;
        let mut cfg: AppConfig =
            serde_json::from_str(legacy_json).expect("legacy config must deserialize");
        cfg.sanitize();
        assert_eq!(cfg.theme_mode, ThemeMode::Dark);
        assert!((cfg.volume - 0.65).abs() < 1e-6);
        assert!(cfg.single_click_play);
        assert!(cfg.hide_video_files);
        assert_eq!(cfg.visualizer_preset, VisualizerPreset::LiveOscilloscope);
        assert_eq!(cfg.visualizer_stack, vec![VisualizerPreset::LiveOscilloscope]);
        assert_eq!(cfg.visualizer_color, VisualizerColorPreset::Monochrome);
        assert_eq!(cfg.visualizer_position, VisualizerPosition::Top);
        assert!(!cfg.show_ab_loop_button);
        assert!(!cfg.show_mono_button);
        assert!(!cfg.shuffle);
        assert!((cfg.content_zoom - 1.0).abs() < 1e-6);
        assert!(cfg.visualizer_stereo_split);
        assert!(!cfg.loudness_meter_strip);
    }

    #[test]
    fn visualizer_stack_serialization_migration_and_clamping() {
        // 1. Over-limit stack (>4) clamps to 4 and syncs visualizer_preset to slot 0
        let over_json = r#"{
            "visualizer_preset": "LiveSpectrum",
            "visualizer_stack": ["PeakHistory", "StereoBalance", "DigitalBars", "Spectrogram", "NeonGlow"]
        }"#;
        let mut over: AppConfig = serde_json::from_str(over_json).expect("deserialize over stack");
        over.sanitize();
        assert_eq!(over.visualizer_stack.len(), 4);
        assert_eq!(
            over.visualizer_stack,
            vec![
                VisualizerPreset::PeakHistory,
                VisualizerPreset::StereoBalance,
                VisualizerPreset::DigitalBars,
                VisualizerPreset::Spectrogram,
            ]
        );
        assert_eq!(over.visualizer_preset, VisualizerPreset::PeakHistory);

        // 2. Empty stack migrates from visualizer_preset
        let empty_json = r#"{
            "visualizer_preset": "StereoBalance",
            "visualizer_stack": []
        }"#;
        let mut empty: AppConfig = serde_json::from_str(empty_json).expect("deserialize empty stack");
        empty.sanitize();
        assert_eq!(empty.visualizer_stack, vec![VisualizerPreset::StereoBalance]);
        assert_eq!(empty.visualizer_preset, VisualizerPreset::StereoBalance);

        // 3. Round-trip multi-slot stack & slot mutation helpers
        let mut cfg = AppConfig::default();
        assert!(cfg.add_visualizer_slot(VisualizerPreset::PeakHistory));
        assert!(cfg.add_visualizer_slot(VisualizerPreset::StereoBalance));
        assert!(cfg.add_visualizer_slot(VisualizerPreset::DigitalBars));
        assert!(!cfg.add_visualizer_slot(VisualizerPreset::Spectrogram)); // clamped at 4
        assert_eq!(cfg.visualizer_stack.len(), 4);
        assert!(cfg.move_visualizer_slot(1, -1));
        assert_eq!(cfg.visualizer_stack[0], VisualizerPreset::PeakHistory);
        assert_eq!(cfg.visualizer_preset, VisualizerPreset::PeakHistory);
        assert!(cfg.remove_visualizer_slot(3));
        assert_eq!(cfg.visualizer_stack.len(), 3);

        let json = serde_json::to_string(&cfg).expect("serialize stack");
        let mut parsed: AppConfig = serde_json::from_str(&json).expect("deserialize stack");
        parsed.sanitize();
        assert_eq!(parsed.visualizer_stack, cfg.visualizer_stack);
        assert_eq!(parsed.visualizer_preset, cfg.visualizer_preset);
    }

    #[test]
    fn visualizer_preset_color_and_position_round_trip() {
        for &preset in VisualizerPreset::ALL {
            let mut cfg = AppConfig::default();
            cfg.set_primary_visualizer(preset);
            cfg.visualizer_position = VisualizerPosition::Bottom;
            cfg.visualizer_color = VisualizerColorPreset::Custom;
            cfg.visualizer_custom_rgb = [0xDE, 0xAD, 0x42];
            cfg.visualizer_stereo_split = false;

            let json = serde_json::to_string(&cfg).expect("serialize config");
            let mut parsed: AppConfig = serde_json::from_str(&json).expect("deserialize config");
            parsed.sanitize();
            assert_eq!(parsed.visualizer_preset, preset);
            assert_eq!(parsed.visualizer_stack, vec![preset]);
            assert_eq!(parsed.visualizer_position, VisualizerPosition::Bottom);
            assert_eq!(parsed.visualizer_color, VisualizerColorPreset::Custom);
            assert_eq!(parsed.visualizer_custom_rgb, [0xDE, 0xAD, 0x42]);
            assert!(!parsed.visualizer_stereo_split);
        }

        for &swatch in VisualizerColorPreset::SWATCHES {
            let mut cfg = AppConfig::default();
            cfg.visualizer_color = swatch;
            let json = serde_json::to_string(&cfg).expect("serialize swatch");
            let parsed: AppConfig = serde_json::from_str(&json).expect("deserialize swatch");
            assert_eq!(parsed.visualizer_color, swatch);
            assert!(!swatch.label().is_empty());
            let _ = swatch.swatch_rgb(true, [10, 132, 255], [1, 2, 3]);
            let _ = swatch.swatch_rgb(false, [0, 122, 255], [1, 2, 3]);
        }
    }

    #[test]
    fn visualizer_position_showcase_serialization_and_cycling() {
        assert_eq!(
            VisualizerPosition::ALL,
            &[
                VisualizerPosition::Top,
                VisualizerPosition::Bottom,
                VisualizerPosition::Showcase,
                VisualizerPosition::Hidden,
            ]
        );
        assert_eq!(VisualizerPosition::Showcase.short_label(), "Cover");
        assert_eq!(VisualizerPosition::Showcase.label(), "Big Cover");

        let mut pos = VisualizerPosition::Top;
        pos = pos.next();
        assert_eq!(pos, VisualizerPosition::Bottom);
        pos = pos.next();
        assert_eq!(pos, VisualizerPosition::Showcase);
        pos = pos.next();
        assert_eq!(pos, VisualizerPosition::Hidden);
        pos = pos.next();
        assert_eq!(pos, VisualizerPosition::Top);

        let mut cfg = AppConfig::default();
        cfg.visualizer_position = VisualizerPosition::Showcase;
        cfg.shuffle = true;
        let json = serde_json::to_string(&cfg).expect("serialize showcase config");
        let parsed: AppConfig = serde_json::from_str(&json).expect("deserialize showcase config");
        assert_eq!(parsed.visualizer_position, VisualizerPosition::Showcase);
        assert!(parsed.shuffle);
    }
}
