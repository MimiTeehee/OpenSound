//! OpenExplorer `STYLE.md` macOS 26 Tahoe Design System:
//! exact Dark & Light color tokens, Apple SF Pro font loader, Apple HIG continuous
//! squircles, OS-DPI-locked macOS traffic lights, thick borderless Tahoe scrollbars
//! matching OpenExplorer's `paint_fpilot_scrollbar`, scroll edge fades, macOS Tahoe
//! thick capsule pill volume slider (matching YASB `MacVolume.qml`), pill toggles,
//! and Liquid Glass helpers.

use crate::config::ThemeMode;
use crate::liquid_glass_gl::{self, GlassDrawParams};
use crate::sf_svg::{paint_sf, SfSymbol};
use egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Painter, Pos2,
    Rect, Shape, Stroke, StrokeKind, Vec2,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct TahoeTheme {
    pub dark: bool,
    pub background: Color32,
    pub surface: Color32,
    pub alternating_row: Color32,
    pub foreground: Color32,
    pub selection: Color32,
    pub border: Color32,
    pub disabled: Color32,
    pub text: Color32,
    pub secondary: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub warning: Color32,
    pub success: Color32,
    pub waveform_fill: Color32,
    pub waveform_played: Color32,
    pub waveform_bg: Color32,
}

impl TahoeTheme {
    pub fn dark() -> Self {
        Self {
            dark: true,
            background: Color32::from_rgb(0x1E, 0x1E, 0x1E),
            surface: Color32::from_rgb(0x2C, 0x2C, 0x2E),
            alternating_row: Color32::from_rgb(0x24, 0x24, 0x26),
            foreground: Color32::from_rgb(0x3A, 0x3A, 0x3C),
            selection: Color32::from_rgb(0x3A, 0x3A, 0x3C),
            border: Color32::from_rgb(0x3A, 0x3A, 0x3C),
            disabled: Color32::from_rgb(0x52, 0x52, 0x58),
            text: Color32::from_rgb(0xF5, 0xF5, 0xF7),
            secondary: Color32::from_rgb(0x98, 0x98, 0x9D),
            accent: Color32::from_rgb(0x0A, 0x84, 0xFF),
            accent_hover: Color32::from_rgb(0x40, 0x9C, 0xFF),
            warning: Color32::from_rgb(0xFF, 0x45, 0x3A),
            success: Color32::from_rgb(0x30, 0xD1, 0x58),
            waveform_fill: Color32::from_rgb(0x6E, 0x7A, 0x8A),
            waveform_played: Color32::from_rgb(0x0A, 0x84, 0xFF),
            waveform_bg: Color32::from_rgb(0x16, 0x16, 0x18),
        }
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            background: Color32::from_rgb(0xF5, 0xF5, 0xF7),
            surface: Color32::from_rgb(0xE8, 0xE8, 0xED),
            alternating_row: Color32::from_rgb(0xEE, 0xEE, 0xF2),
            foreground: Color32::from_rgb(0xDC, 0xDC, 0xE2),
            selection: Color32::from_rgb(0xDC, 0xDC, 0xE2),
            border: Color32::from_rgb(0xD2, 0xD2, 0xD7),
            disabled: Color32::from_rgb(0xAE, 0xAE, 0xB4),
            text: Color32::from_rgb(0x1D, 0x1D, 0x1F),
            secondary: Color32::from_rgb(0x63, 0x63, 0x68),
            accent: Color32::from_rgb(0x00, 0x7A, 0xFF),
            accent_hover: Color32::from_rgb(0x33, 0x95, 0xFF),
            warning: Color32::from_rgb(0xFF, 0x3B, 0x30),
            success: Color32::from_rgb(0x28, 0xB8, 0x4C),
            waveform_fill: Color32::from_rgb(0x7B, 0x89, 0x9A),
            waveform_played: Color32::from_rgb(0x00, 0x7A, 0xFF),
            waveform_bg: Color32::from_rgb(0xEA, 0xEC, 0xF0),
        }
    }

    pub fn for_mode(mode: ThemeMode) -> Self {
        let dark = match mode {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::Auto => !is_windows_light_mode(),
        };
        if dark {
            Self::dark()
        } else {
            Self::light()
        }
    }

    /// Subtle ambient wallpaper tint (`5.5%` dark / `4.5%` light) per `STYLE.md`.
    pub fn canvas_bg(&self, liquid_glass: bool, wp_avg: Option<[f32; 3]>) -> Color32 {
        if !liquid_glass {
            return self.background;
        }
        let Some([wr, wg, wb]) = wp_avg else {
            return self.background;
        };
        let amt = if self.dark { 0.055 } else { 0.045 };
        let mix = |c: u8, w: f32| -> u8 {
            ((c as f32) * (1.0 - amt) + (w * 255.0) * amt)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Color32::from_rgb(
            mix(self.background.r(), wr),
            mix(self.background.g(), wg),
            mix(self.background.b(), wb),
        )
    }

    /// `(active_fill, active_fg, hover_fill)` for sidebar pills over Liquid Glass (`STYLE.md`).
    pub fn sidebar_pill_colors(&self) -> (Color32, Color32, Color32) {
        let a = self.accent;
        if self.dark {
            (
                Color32::from_rgba_unmultiplied(a.r(), a.g(), a.b(), 218),
                Color32::WHITE,
                Color32::from_rgba_unmultiplied(255, 255, 255, 20),
            )
        } else {
            (
                Color32::from_rgba_unmultiplied(a.r(), a.g(), a.b(), 38),
                Color32::from_rgb(a.r().saturating_sub(8), a.g().saturating_sub(12), a.b()),
                Color32::from_rgba_unmultiplied(0, 0, 0, 15),
            )
        }
    }

    pub fn sidebar_mono_icon(&self) -> Color32 {
        if self.dark {
            Color32::from_white_alpha(228)
        } else {
            Color32::from_black_alpha(208)
        }
    }

    pub fn apply_to_egui(&self, ctx: &egui::Context) {
        // Explicitly pin egui's active Theme slot (Dark vs Light) so eframe's System theme
        // preference never silently flips popups/menus back to the opposite OS theme when the
        // user manually switches Dark <-> Light in Preferences!
        ctx.set_theme(if self.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });

        let mut visuals = if self.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        let rad = CornerRadius::same(6);
        visuals.panel_fill = self.background;
        visuals.window_fill = self.surface;
        visuals.window_stroke = Stroke::new(1.0, self.border);
        visuals.window_corner_radius = CornerRadius::same(10);
        visuals.menu_corner_radius = CornerRadius::same(11);
        visuals.extreme_bg_color = self.waveform_bg;
        visuals.faint_bg_color = self.alternating_row;
        visuals.popup_shadow = egui::Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: Color32::from_black_alpha(if self.dark { 115 } else { 42 }),
        };

        visuals.widgets.noninteractive.bg_fill = self.surface;
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, self.text);
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.border);

        visuals.widgets.inactive.bg_fill = self.surface;
        visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, self.text);
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, self.border.gamma_multiply(0.55));
        visuals.widgets.inactive.corner_radius = rad;

        visuals.widgets.hovered.bg_fill = self.foreground;
        visuals.widgets.hovered.weak_bg_fill = self.foreground;
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, self.text);
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, self.border);
        visuals.widgets.hovered.corner_radius = rad;

        visuals.widgets.open.bg_fill = self.foreground;
        visuals.widgets.open.weak_bg_fill = self.foreground;
        visuals.widgets.open.fg_stroke = Stroke::new(1.0, self.text);
        visuals.widgets.open.bg_stroke = Stroke::new(1.0, self.border);
        visuals.widgets.open.corner_radius = rad;

        visuals.widgets.active.bg_fill = self.selection;
        visuals.widgets.active.fg_stroke = Stroke::new(1.0, self.text);
        visuals.widgets.active.bg_stroke = Stroke::new(1.0, self.accent);
        visuals.widgets.active.corner_radius = rad;

        visuals.selection.bg_fill = self.accent.gamma_multiply(0.32);
        visuals.selection.stroke = Stroke::new(1.5, self.accent);
        visuals.text_cursor.stroke = Stroke::new(1.8, self.accent);
        visuals.text_cursor.blink = true;
        visuals.warn_fg_color = self.warning;
        visuals.error_fg_color = self.warning;

        // Write into BOTH dark_style and light_style so no stale opposite-theme popup or
        // menu frame can ever linger across manual or OS theme transitions.
        ctx.all_styles_mut(|style| {
            style.visuals = visuals.clone();
            style.spacing.item_spacing = Vec2::new(6.0, 4.0);
            style.spacing.button_padding = Vec2::new(8.0, 4.0);
            style.animation_time = 0.09;
        });
    }
}

/// Reads Windows `AppsUseLightTheme` registry value so `ThemeMode::Auto` stays synced with Windows/NyanWM.
#[cfg(windows)]
pub fn is_windows_light_mode() -> bool {
    use windows::core::w;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
        REG_VALUE_TYPE,
    };
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut val: u32 = 0;
        let mut ty = REG_VALUE_TYPE(0);
        let mut sz = std::mem::size_of::<u32>() as u32;
        let ok = RegQueryValueExW(
            hkey,
            w!("AppsUseLightTheme"),
            None,
            Some(&mut ty),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut sz),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        ok && ty == REG_DWORD && val != 0
    }
}

#[cfg(not(windows))]
pub fn is_windows_light_mode() -> bool {
    false
}

/// Font search directories (user fonts first, then Windows system fonts).
pub fn system_font_dirs() -> Vec<PathBuf> {
    let mut dirs_to_check = Vec::new();
    if let Some(local) = dirs::data_local_dir() {
        dirs_to_check.push(local.join("Microsoft").join("Windows").join("Fonts"));
    }
    let win_fonts = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("Fonts");
    dirs_to_check.push(win_fonts);
    dirs_to_check
}

#[inline]
fn is_valid_font_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 12
        && matches!(
            &bytes[..4],
            [0x00, 0x01, 0x00, 0x00] | b"OTTO" | b"true" | b"ttcf"
        )
}

/// Zero-copy read-only memory-mapped font loader (`MapViewOfFile` -> `&'static [u8]`).
pub fn mmap_font_file(path: &std::path::Path) -> Option<&'static [u8]> {
    #[cfg(windows)]
    {
        use std::collections::HashMap;
        use std::ffi::c_void;
        use std::os::windows::ffi::OsStrExt;
        use std::sync::{Mutex, OnceLock};

        const GENERIC_READ: u32 = 0x8000_0000;
        const FILE_SHARE_READ: u32 = 0x0000_0001;
        const FILE_SHARE_WRITE: u32 = 0x0000_0002;
        const FILE_SHARE_DELETE: u32 = 0x0000_0004;
        const OPEN_EXISTING: u32 = 3;
        const PAGE_READONLY: u32 = 0x02;
        const FILE_MAP_READ: u32 = 0x04;
        const MAX_FONT_BYTES: i64 = 64 * 1024 * 1024;

        #[link(name = "kernel32")]
        extern "system" {
            fn CreateFileW(
                lp_file_name: *const u16,
                dw_desired_access: u32,
                dw_share_mode: u32,
                lp_security_attributes: *const c_void,
                dw_creation_disposition: u32,
                dw_flags_and_attributes: u32,
                h_template_file: isize,
            ) -> isize;
            fn GetFileSizeEx(h_file: isize, lp_file_size: *mut i64) -> i32;
            fn CreateFileMappingW(
                h_file: isize,
                lp_attributes: *const c_void,
                fl_protect: u32,
                dw_max_size_high: u32,
                dw_max_size_low: u32,
                lp_name: *const u16,
            ) -> isize;
            fn MapViewOfFile(
                h_file_mapping_object: isize,
                dw_desired_access: u32,
                dw_file_offset_high: u32,
                dw_file_offset_low: u32,
                dw_number_of_bytes_to_map: usize,
            ) -> *mut c_void;
            fn UnmapViewOfFile(lp_base_address: *const c_void) -> i32;
            fn CloseHandle(h_object: isize) -> i32;
        }

        static CACHE: OnceLock<Mutex<HashMap<String, &'static [u8]>>> = OnceLock::new();
        let key = path.to_string_lossy().to_ascii_lowercase();
        let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(guard) = cache.lock() {
            if let Some(&slice) = guard.get(&key) {
                return Some(slice);
            }
        }

        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let slice = unsafe {
            let hfile = CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                0,
            );
            if hfile == -1 || hfile == 0 {
                return None;
            }
            let mut size: i64 = 0;
            if GetFileSizeEx(hfile, &mut size) == 0 || !(12..=MAX_FONT_BYTES).contains(&size) {
                CloseHandle(hfile);
                return None;
            }
            let hmap = CreateFileMappingW(
                hfile,
                std::ptr::null(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            );
            CloseHandle(hfile);
            if hmap == 0 {
                return None;
            }
            let ptr = MapViewOfFile(hmap, FILE_MAP_READ, 0, 0, 0);
            CloseHandle(hmap);
            if ptr.is_null() {
                return None;
            }
            let raw = std::slice::from_raw_parts(ptr as *const u8, size as usize);
            if !is_valid_font_magic(raw) {
                UnmapViewOfFile(ptr);
                return None;
            }
            raw
        };

        if let Ok(mut guard) = cache.lock() {
            guard.insert(key, slice);
        }
        Some(slice)
    }
    #[cfg(not(windows))]
    {
        use std::collections::HashMap;
        use std::sync::{Mutex, OnceLock};
        static CACHE: OnceLock<Mutex<HashMap<String, &'static [u8]>>> = OnceLock::new();
        let key = path.to_string_lossy().to_ascii_lowercase();
        let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(guard) = cache.lock() {
            if let Some(&slice) = guard.get(&key) {
                return Some(slice);
            }
        }
        let bytes = std::fs::read(path).ok()?;
        if !is_valid_font_magic(&bytes) {
            return None;
        }
        let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
        if let Ok(mut guard) = cache.lock() {
            guard.insert(key, leaked);
        }
        Some(leaked)
    }
}

/// Enumerates installed `.ttf`, `.otf`, and `.ttc` filenames sorted case-insensitively.
pub fn list_installed_system_fonts() -> &'static [String] {
    use std::collections::HashSet;
    use std::sync::OnceLock;
    static FONTS: OnceLock<Vec<String>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for dir in system_font_dirs() {
            if let Ok(rd) = std::fs::read_dir(dir) {
                for entry in rd.flatten() {
                    let path = entry.path();
                    if !path.is_file() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let lower = name.to_ascii_lowercase();
                    if !(lower.ends_with(".ttf") || lower.ends_with(".otf") || lower.ends_with(".ttc")) {
                        continue;
                    }
                    if seen.insert(lower) {
                        out.push(name);
                    }
                }
            }
        }
        out.sort_by_key(|a| a.to_ascii_lowercase());
        out
    })
}

fn resolve_primary_font(font_name: &str, dirs_to_check: &[PathBuf]) -> Option<(String, &'static [u8])> {
    let target_lower = font_name.trim().to_ascii_lowercase();
    if target_lower.is_empty() {
        for name in [
            "SF-Pro-Text-Regular.otf",
            "SF-Pro.ttf",
            "SF-Pro-Rounded-Regular.otf",
            "SF-Pro-Display-Regular.otf",
            "segoeui.ttf",
        ] {
            for dir in dirs_to_check {
                if let Some(slice) = mmap_font_file(&dir.join(name)) {
                    return Some((name.to_string(), slice));
                }
            }
        }
        return None;
    }

    // Pass 1: exact case-insensitive filename match
    for dir in dirs_to_check {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.to_ascii_lowercase() == target_lower {
                    if let Some(slice) = mmap_font_file(&entry.path()) {
                        return Some((name, slice));
                    }
                }
            }
        }
    }

    // Pass 2: stem match
    let stem = std::path::Path::new(&target_lower)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or(target_lower);
    for dir in dirs_to_check {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let lower = name.to_ascii_lowercase();
                if lower.starts_with(&stem)
                    && (lower.ends_with(".ttf") || lower.ends_with(".otf"))
                    && (lower.contains("regular") || !lower.contains("italic"))
                {
                    if let Some(slice) = mmap_font_file(&entry.path()) {
                        return Some((name, slice));
                    }
                }
            }
        }
    }

    // Pass 3: fallback to Segoe UI
    for dir in dirs_to_check {
        if let Some(slice) = mmap_font_file(&dir.join("segoeui.ttf")) {
            return Some(("segoeui.ttf".to_string(), slice));
        }
    }
    None
}

/// Installs the user-selected font (or Auto: SF Pro if installed, else Segoe UI) using
/// zero-copy read-only memory mapping with a lean Windows fallback chain.
pub fn install_tahoe_fonts(ctx: &egui::Context, font_name: &str) {
    let mut fonts = FontDefinitions::default();
    let mut chain: Vec<String> = Vec::new();
    let dirs_to_check = system_font_dirs();

    let primary = resolve_primary_font(font_name, &dirs_to_check);
    let mut primary_name = None;
    if let Some((name, slice)) = primary {
        fonts
            .font_data
            .insert("ui_primary".to_owned(), std::sync::Arc::new(FontData::from_static(slice)));
        chain.push("ui_primary".to_owned());
        primary_name = Some(name);
    }

    let find_mapped = |fname: &str| -> Option<&'static [u8]> {
        dirs_to_check
            .iter()
            .find_map(|dir| mmap_font_file(&dir.join(fname)))
    };

    let primary_is_segoe = primary_name
        .as_deref()
        .is_some_and(|n| n.eq_ignore_ascii_case("segoeui.ttf"));
    if !primary_is_segoe {
        if let Some(slice) = find_mapped("segoeui.ttf") {
            fonts
                .font_data
                .insert("win_segoeui".to_owned(), std::sync::Arc::new(FontData::from_static(slice)));
            chain.push("win_segoeui".to_owned());
        }
    }

    if let Some(slice) = find_mapped("hiragino-sans-gb.otf") {
        fonts
            .font_data
            .insert("win_hiragino".to_owned(), std::sync::Arc::new(FontData::from_static(slice)));
        chain.push("win_hiragino".to_owned());
    } else if let Some(slice) = find_mapped("YuGothM.ttc") {
        fonts
            .font_data
            .insert("win_yugoth".to_owned(), std::sync::Arc::new(FontData::from_static(slice)));
        chain.push("win_yugoth".to_owned());
    }

    if let Some(slice) = find_mapped("seguisym.ttf") {
        fonts
            .font_data
            .insert("win_seguisym".to_owned(), std::sync::Arc::new(FontData::from_static(slice)));
        chain.push("win_seguisym".to_owned());
    }

    if !chain.is_empty() {
        let prop = fonts.families.entry(FontFamily::Proportional).or_default();
        for (i, k) in chain.iter().enumerate() {
            prop.insert(i, k.clone());
        }
        let mono = fonts.families.entry(FontFamily::Monospace).or_default();
        for k in &chain {
            mono.push(k.clone());
        }
        ctx.set_fonts(fonts);
    }
}

// ---------------------------------------------------------------------------
// Apple Continuous-Curvature Squircles (`STYLE.md` Section 4)
// ---------------------------------------------------------------------------

pub fn squircle_points(rect: Rect, radius: f32) -> Vec<Pos2> {
    if !rect.is_positive() {
        return Vec::new();
    }
    let hw = rect.width() * 0.5;
    let hh = rect.height() * 0.5;
    let r = radius.min(hw).min(hh).max(0.0);
    if r < 0.75 {
        return vec![
            rect.left_top(),
            rect.right_top(),
            rect.right_bottom(),
            rect.left_bottom(),
        ];
    }
    let rx = (r * 1.24).min(hw);
    let ry = (r * 1.24).min(hh);
    const UNIT_SQUIRCLE_10: [(f32, f32); 11] = [
        (1.00000000, 0.00000000),
        (0.99462836, 0.44638517),
        (0.97841813, 0.60014087),
        (0.95106255, 0.70939790),
        (0.91197217, 0.79370716),
        (0.86011931, 0.86011931),
        (0.79370716, 0.91197217),
        (0.70939790, 0.95106255),
        (0.60014087, 0.97841813),
        (0.44638517, 0.99462836),
        (0.00000000, 1.00000000),
    ];
    let mut pts = Vec::with_capacity(UNIT_SQUIRCLE_10.len() * 4);
    let push_corner = |pts: &mut Vec<Pos2>, cx: f32, cy: f32, sx: f32, sy: f32, reverse: bool| {
        if reverse {
            for &(ux, uy) in UNIT_SQUIRCLE_10.iter().rev() {
                pts.push(Pos2::new(cx + sx * rx * ux, cy + sy * ry * uy));
            }
        } else {
            for &(ux, uy) in &UNIT_SQUIRCLE_10 {
                pts.push(Pos2::new(cx + sx * rx * ux, cy + sy * ry * uy));
            }
        }
    };
    push_corner(&mut pts, rect.right() - rx, rect.top() + ry, 1.0, -1.0, true);
    push_corner(&mut pts, rect.right() - rx, rect.bottom() - ry, 1.0, 1.0, false);
    push_corner(&mut pts, rect.left() + rx, rect.bottom() - ry, -1.0, 1.0, true);
    push_corner(&mut pts, rect.left() + rx, rect.top() + ry, -1.0, -1.0, false);
    pts
}

pub fn paint_squircle_filled(p: &Painter, rect: Rect, radius: f32, fill: Color32) {
    if fill == Color32::TRANSPARENT || !rect.is_positive() {
        return;
    }
    let pts = squircle_points(rect, radius);
    if pts.len() >= 3 {
        p.add(Shape::convex_polygon(pts, fill, Stroke::NONE));
    }
}

/// Paints a texture clipped cleanly to an Apple HIG continuous-curvature squircle
/// with center-crop (`aspect-fill`) UV mapping so rectangular covers never stretch.
pub fn paint_squircle_image(
    p: &Painter,
    rect: Rect,
    radius: f32,
    tex: &egui::TextureHandle,
    tint: Color32,
) {
    if !rect.is_positive() {
        return;
    }
    let pts = squircle_points(rect, radius);
    if pts.len() < 3 {
        return;
    }
    let tex_sz = tex.size_vec2();
    let tex_aspect = if tex_sz.y > 0.0 {
        tex_sz.x / tex_sz.y
    } else {
        1.0
    };
    let rect_aspect = rect.width() / rect.height().max(1.0);
    let (u0, u1, v0, v1) = if tex_aspect > rect_aspect {
        let keep = (rect_aspect / tex_aspect).clamp(0.05, 1.0);
        let pad = (1.0 - keep) * 0.5;
        (pad, 1.0 - pad, 0.0, 1.0)
    } else if tex_aspect < rect_aspect {
        let keep = (tex_aspect / rect_aspect).clamp(0.05, 1.0);
        let pad = (1.0 - keep) * 0.5;
        (0.0, 1.0, pad, 1.0 - pad)
    } else {
        (0.0, 1.0, 0.0, 1.0)
    };

    let mut mesh = egui::Mesh::with_texture(tex.id());
    let inv_w = 1.0 / rect.width().max(1.0);
    let inv_h = 1.0 / rect.height().max(1.0);
    mesh.vertices.push(egui::epaint::Vertex {
        pos: rect.center(),
        uv: Pos2::new((u0 + u1) * 0.5, (v0 + v1) * 0.5),
        color: tint,
    });
    for &pt in &pts {
        let nx = ((pt.x - rect.left()) * inv_w).clamp(0.0, 1.0);
        let ny = ((pt.y - rect.top()) * inv_h).clamp(0.0, 1.0);
        mesh.vertices.push(egui::epaint::Vertex {
            pos: pt,
            uv: Pos2::new(u0 + nx * (u1 - u0), v0 + ny * (v1 - v0)),
            color: tint,
        });
    }
    let n = pts.len() as u32;
    for i in 0..n {
        let next = if i + 1 < n { i + 1 } else { 0 };
        mesh.add_triangle(0, 1 + i, 1 + next);
    }
    p.add(Shape::mesh(mesh));
}

pub fn paint_squircle_stroke(p: &Painter, rect: Rect, radius: f32, stroke: Stroke) {
    if stroke.width <= 0.0 || stroke.color == Color32::TRANSPARENT || !rect.is_positive() {
        return;
    }
    let pts = squircle_points(
        rect.shrink(stroke.width * 0.5),
        (radius - stroke.width * 0.5).max(0.0),
    );
    if pts.len() >= 3 {
        p.add(Shape::closed_line(pts, stroke));
    }
}

/// Safe inset computation for specular top highlight (guaranteed never to panic even at tiny widths).
#[inline]
pub fn safe_glass_top_inset(rect_width: f32, radius: f32) -> f32 {
    let max_in = (rect_width * 0.35).max(1.0);
    (radius * 0.65).clamp(max_in.min(4.0), max_in)
}

pub fn paint_liquid_glass_panel(
    p: &Painter,
    rect: Rect,
    params: GlassDrawParams,
    border_fallback: Color32,
    glass_enabled: bool,
) {
    if !rect.is_positive() {
        return;
    }
    if glass_enabled {
        liquid_glass_gl::paint_gpu_liquid_glass_panel(p, rect, params);
    } else {
        if params.elevated {
            let (far_a, near_a) = if params.is_dark { (64, 48) } else { (24, 16) };
            paint_squircle_filled(
                p,
                rect.translate(Vec2::new(0.0, 8.0)).expand(4.0),
                params.radius + 4.0,
                Color32::from_black_alpha(far_a),
            );
            paint_squircle_filled(
                p,
                rect.translate(Vec2::new(0.0, 3.0)).expand(1.0),
                params.radius + 1.0,
                Color32::from_black_alpha(near_a),
            );
        }
        paint_squircle_filled(p, rect, params.radius, params.tint);
        paint_squircle_stroke(p, rect, params.radius, Stroke::new(1.0, border_fallback));
        if rect.height() >= 48.0 {
            let top_hi = if params.is_dark {
                Color32::from_white_alpha(22)
            } else {
                Color32::from_white_alpha(80)
            };
            let inset = safe_glass_top_inset(rect.width(), params.radius);
            if rect.right() - inset > rect.left() + inset {
                p.line_segment(
                    [
                        Pos2::new(rect.left() + inset, rect.top() + 0.8),
                        Pos2::new(rect.right() - inset, rect.top() + 0.8),
                    ],
                    Stroke::new(1.0, top_hi),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// OS-DPI-Locked macOS Tahoe Traffic Lights (`STYLE.md` Section 7)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct TrafficLightsOutput {
    pub rect: Rect,
    pub close_clicked: bool,
}

pub fn draw_macos_traffic_lights(
    ui: &mut egui::Ui,
    id: egui::Id,
    is_dark: bool,
    window_focused: bool,
    row_height: f32,
) -> TrafficLightsOutput {
    let inv_z = 1.0 / ui.ctx().zoom_factor().max(0.5);
    let radius = 5.4 * inv_z;
    let spacing = 18.5 * inv_z;
    let cluster_w = 50.0 * inv_z;

    let h = row_height.max(16.0 * inv_z);
    let (_, alloc_rect) = ui.allocate_space(Vec2::new(cluster_w, h));
    let cy = alloc_rect.center().y;
    let cx0 = alloc_rect.left() + 6.5 * inv_z;
    let centers = [
        Pos2::new(cx0, cy),
        Pos2::new(cx0 + spacing, cy),
        Pos2::new(cx0 + spacing * 2.0, cy),
    ];

    let hit_size = Vec2::new(14.0 * inv_z, 15.0 * inv_z);
    let close_rect = Rect::from_center_size(centers[0], hit_size);
    let min_rect = Rect::from_center_size(centers[1], hit_size);
    let max_rect = Rect::from_center_size(centers[2], hit_size);
    let cluster_rect = close_rect.union(max_rect);

    let cluster_resp = ui.interact(cluster_rect, id.with("cluster"), egui::Sense::hover());
    let close_resp = ui.interact(close_rect, id.with("close"), egui::Sense::click());
    let min_resp = ui.interact(min_rect, id.with("min"), egui::Sense::click());
    let max_resp = ui.interact(max_rect, id.with("max"), egui::Sense::click());

    let ctx = ui.ctx();
    let ptr_in = |r: Rect| {
        ctx.input(|i| i.pointer.has_pointer() && i.pointer.hover_pos().is_some_and(|p| r.contains(p)))
    };
    let close_hov = ptr_in(close_rect) && close_resp.hovered();
    let min_hov = ptr_in(min_rect) && min_resp.hovered();
    let max_hov = ptr_in(max_rect) && max_resp.hovered();
    let cluster_hov = close_hov || min_hov || max_hov || (ptr_in(cluster_rect) && cluster_resp.hovered());

    let dot_hov = [close_hov, min_hov, max_hov];
    let hov_t = [
        ctx.animate_bool_with_time(id.with("h0"), dot_hov[0], 0.08),
        ctx.animate_bool_with_time(id.with("h1"), dot_hov[1], 0.08),
        ctx.animate_bool_with_time(id.with("h2"), dot_hov[2], 0.08),
    ];
    let show_colors = window_focused || cluster_hov;
    let color_t = ctx.animate_bool_with_time(id.with("fc"), show_colors, 0.10);

    let (inact_fill, inact_glyph) = if is_dark {
        (
            Color32::from_rgba_premultiplied(64, 64, 68, 185),
            Color32::from_rgba_unmultiplied(186, 186, 192, 168),
        )
    } else {
        (
            Color32::from_black_alpha(38),
            Color32::from_rgba_unmultiplied(84, 84, 90, 152),
        )
    };
    let glyph_alpha: u8 = if is_dark { 184 } else { 173 };

    let lerp_c = |a: Color32, b: Color32, t: f32| {
        let t = t.clamp(0.0, 1.0);
        let m = |u: u8, v: u8| (u as f32 + (v as f32 - u as f32) * t).round().clamp(0.0, 255.0) as u8;
        Color32::from_rgba_premultiplied(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()), m(a.a(), b.a()))
    };

    let specs = [
        (centers[0], Color32::from_rgb(0xFF, 0x5F, 0x57), Color32::from_rgba_unmultiplied(0x4D, 0x00, 0x00, glyph_alpha), close_resp.is_pointer_button_down_on()),
        (centers[1], Color32::from_rgb(0xFE, 0xBC, 0x2E), Color32::from_rgba_unmultiplied(0x7A, 0x43, 0x00, glyph_alpha), min_resp.is_pointer_button_down_on()),
        (centers[2], Color32::from_rgb(0x28, 0xC8, 0x40), Color32::from_rgba_unmultiplied(0x00, 0x52, 0x0E, glyph_alpha), max_resp.is_pointer_button_down_on()),
    ];

    let p = ui.painter();
    for (idx, (center, act_fill, act_glyph, pressed)) in specs.into_iter().enumerate() {
        let mut fill = lerp_c(inact_fill, act_fill, color_t);
        if pressed {
            fill = Color32::from_rgba_premultiplied(
                (fill.r() as f32 * 0.84) as u8,
                (fill.g() as f32 * 0.84) as u8,
                (fill.b() as f32 * 0.84) as u8,
                fill.a(),
            );
        }
        p.circle_filled(center, radius, fill);
        if !is_dark && color_t > 0.01 {
            let rw = 0.5 * inv_z;
            p.circle_stroke(center, radius - rw * 0.5, Stroke::new(rw, Color32::from_black_alpha(26).gamma_multiply(color_t)));
        }
        if hov_t[idx] > 0.01 {
            let gcol = lerp_c(inact_glyph, act_glyph, color_t).gamma_multiply(hov_t[idx]);
            match idx {
                0 => {
                    let d = 2.15 * inv_z;
                    let st = Stroke::new(1.05 * inv_z, gcol);
                    p.line_segment([Pos2::new(center.x - d, center.y - d), Pos2::new(center.x + d, center.y + d)], st);
                    p.line_segment([Pos2::new(center.x + d, center.y - d), Pos2::new(center.x - d, center.y + d)], st);
                }
                1 => {
                    let w = 2.55 * inv_z;
                    p.line_segment([Pos2::new(center.x - w, center.y), Pos2::new(center.x + w, center.y)], Stroke::new(1.10 * inv_z, gcol));
                }
                _ => {
                    let d = 2.35 * inv_z;
                    let st = Stroke::new(1.05 * inv_z, gcol);
                    p.line_segment([Pos2::new(center.x - d, center.y), Pos2::new(center.x + d, center.y)], st);
                    p.line_segment([Pos2::new(center.x, center.y - d), Pos2::new(center.x, center.y + d)], st);
                }
            }
        }
    }

    let close_clicked = close_resp.clicked();
    if min_resp.clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
    } else if max_resp.clicked() {
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
    }

    TrafficLightsOutput {
        rect: cluster_rect,
        close_clicked,
    }
}

// ---------------------------------------------------------------------------
// Thick Borderless macOS Tahoe Capsule Scrollbar + Edge Fades (OpenExplorer 1:1)
// ---------------------------------------------------------------------------

/// Safe scrollbar thumb height computation (never panics even when `track_h < 38.0`).
#[inline]
pub fn safe_scrollbar_thumb_h(view_h: f32, content_h: f32, track_h: f32) -> f32 {
    let th = track_h.max(1.0);
    let raw = (view_h / content_h.max(1.0)) * th;
    raw.clamp(th.min(38.0), th)
}

/// Thick borderless macOS Tahoe capsule scrollbar matching OpenExplorer's `paint_fpilot_scrollbar`:
/// - Sidebar (`is_sidebar == true`): `10.0px -> 12.5px` on hover/drag, dims to 52% when idle, wakes on hover/scroll.
/// - Main File List (`is_sidebar == false`): `12.0px -> 14.5px` on hover/drag, zero outline borders, smooth hover rail.
pub fn paint_tahoe_scrollbar(
    ui: &mut egui::Ui,
    viewport_rect: Rect,
    content_h: f32,
    offset_y: f32,
    scroll_id: egui::Id,
    is_sidebar: bool,
) {
    let view_h = viewport_rect.height();
    let max_scroll = (content_h - view_h).max(0.0);
    if max_scroll <= 1.0 || view_h < 24.0 {
        return;
    }

    let ctx = ui.ctx().clone();
    let is_dark = ui.visuals().dark_mode;

    // Track last scroll activity per scroll_id so sidebar auto-dim wakes smoothly on wheel/scroll!
    let prev_off_key = scroll_id.with("sb_prev_off");
    let last_act_key = scroll_id.with("sb_last_act");
    let prev_off = ctx.data(|d| d.get_temp::<f32>(prev_off_key)).unwrap_or(offset_y);
    let mut last_scroll: Option<Instant> = ctx.data(|d| d.get_temp::<Instant>(last_act_key));
    if (offset_y - prev_off).abs() > 0.25 {
        let now = Instant::now();
        last_scroll = Some(now);
        ctx.data_mut(|d| {
            d.insert_temp(prev_off_key, offset_y);
            d.insert_temp(last_act_key, now);
        });
    }
    let elapsed = last_scroll
        .map(|ls| ls.elapsed().as_secs_f32())
        .unwrap_or(10.0);

    let bar_w = if is_sidebar { 18.0f32 } else { 21.0f32 };
    let pad_y = 6.0f32;
    let bar_rect = Rect::from_min_max(
        Pos2::new(viewport_rect.right() - bar_w, viewport_rect.top()),
        viewport_rect.max,
    );
    let track_top = bar_rect.top() + pad_y;
    let track_bot = (bar_rect.bottom() - pad_y).max(track_top + 12.0);
    let track_h = (track_bot - track_top).max(12.0);
    let thumb_h = safe_scrollbar_thumb_h(view_h, content_h, track_h);
    let avail = (track_h - thumb_h).max(1.0);
    let frac = (offset_y / max_scroll).clamp(0.0, 1.0);
    let thumb_y = track_top + frac * avail;

    let track_hit = Rect::from_min_max(
        Pos2::new(bar_rect.left(), track_top),
        Pos2::new(bar_rect.right(), track_bot),
    );
    let track_resp = ui.interact(
        track_hit,
        scroll_id.with("sb_track"),
        egui::Sense::click_and_drag(),
    );
    let grab_key = scroll_id.with("sb_grab");
    let thumb_hit = Rect::from_min_max(
        Pos2::new(bar_rect.left(), thumb_y),
        Pos2::new(bar_rect.right(), thumb_y + thumb_h),
    );

    if track_resp.drag_started() {
        if let Some(pos) = track_resp.interact_pointer_pos() {
            let off = if thumb_hit.contains(pos) {
                pos.y - thumb_y
            } else {
                thumb_h * 0.5
            };
            ctx.data_mut(|d| d.insert_temp(grab_key, off));
        }
    }
    let mut next_y = None;
    if track_resp.dragged() {
        if let Some(pos) = track_resp.interact_pointer_pos() {
            let off = ctx
                .data(|d| d.get_temp::<f32>(grab_key))
                .unwrap_or(thumb_h * 0.5);
            next_y = Some(((pos.y - track_top - off) / avail).clamp(0.0, 1.0) * max_scroll);
        }
    } else if track_resp.clicked() {
        if let Some(pos) = track_resp.interact_pointer_pos() {
            if !thumb_hit.contains(pos) {
                next_y =
                    Some(((pos.y - track_top - thumb_h * 0.5) / avail).clamp(0.0, 1.0) * max_scroll);
            }
        }
    }
    if let Some(ny) = next_y {
        if let Some(mut st) = egui::scroll_area::State::load(&ctx, scroll_id) {
            st.offset.y = ny;
            st.store(&ctx, scroll_id);
        }
        ctx.data_mut(|d| {
            d.insert_temp(prev_off_key, ny);
            d.insert_temp(last_act_key, Instant::now());
        });
    }

    let is_drag = track_resp.dragged();
    let is_hot = track_resp.hovered() || is_drag;
    let scrolling_recently = elapsed < 0.85;

    let vis_alpha = if is_sidebar {
        let hold = 0.75f32;
        let fade = 0.28f32;
        let resting = 0.52f32;
        if is_hot || elapsed < hold {
            if !is_hot {
                ctx.request_repaint_after(Duration::from_millis(32));
            }
            1.0
        } else if elapsed < hold + fade {
            ctx.request_repaint();
            resting + (1.0 - resting) * (1.0 - ((elapsed - hold) / fade))
        } else {
            resting
        }
    } else {
        if scrolling_recently {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        1.0
    };

    if vis_alpha <= 0.01 {
        return;
    }

    let hot_t = ctx.animate_bool_with_time(scroll_id.with("sb_hot"), is_hot, 0.11);
    let active_t = ctx.animate_bool_with_time(
        scroll_id.with("sb_act"),
        is_hot || scrolling_recently,
        0.16,
    );
    let drag_t = ctx.animate_bool_with_time(scroll_id.with("sb_drag"), is_drag, 0.08);

    // Subtle Tahoe track rail fades in gently on hover/drag only
    if hot_t > 0.02 {
        let rail_w = if is_sidebar { 14.5 } else { 17.0 };
        let rail_r = Rect::from_min_max(
            Pos2::new(bar_rect.right() - rail_w - 2.0, track_top - 2.0),
            Pos2::new(bar_rect.right() - 2.0, track_bot + 2.0),
        );
        let ra = (14.0 * hot_t * vis_alpha) as u8;
        ui.painter().rect_filled(
            rail_r,
            CornerRadius::same(9),
            if is_dark {
                Color32::from_white_alpha(ra)
            } else {
                Color32::from_black_alpha(ra)
            },
        );
    }

    // Chunky borderless macOS Tahoe capsule pill:
    // Sidebar: 10.0px -> 12.5px; Main File List: 12.0px -> 14.5px
    let base_w = if is_sidebar { 10.0 } else { 12.0 };
    let grow_w = 2.5f32;
    let thumb_w = base_w + hot_t * grow_w;
    let right_inset = if is_sidebar {
        3.0 - hot_t * 0.5
    } else {
        3.5 - hot_t * 0.75
    };
    let thumb_r = Rect::from_min_size(
        Pos2::new(bar_rect.right() - right_inset - thumb_w, thumb_y),
        Vec2::new(thumb_w, thumb_h),
    );
    let pill_rad = CornerRadius::same((thumb_w * 0.5).ceil() as u8);
    let fill = if is_dark {
        let a = ((84.0 + active_t * 16.0 + hot_t * 42.0 + drag_t * 44.0) * vis_alpha)
            .clamp(0.0, 195.0) as u8;
        Color32::from_rgba_unmultiplied(212, 216, 224, a)
    } else {
        let a = ((78.0 + active_t * 20.0 + hot_t * 40.0 + drag_t * 42.0) * vis_alpha)
            .clamp(0.0, 185.0) as u8;
        let sh = (72.0 - hot_t * 14.0 - drag_t * 16.0).clamp(36.0, 76.0) as u8;
        Color32::from_rgba_unmultiplied(sh, sh, sh.saturating_add(6), a)
    };
    ui.painter().rect_filled(thumb_r, pill_rad, fill);
}

/// Smooth GPU-interpolated scroll edge fades matching OpenExplorer (`ui_icons.rs`).
pub fn paint_scroll_edge_fades(
    p: &Painter,
    viewport_rect: Rect,
    bg_color: Color32,
    offset_y: f32,
    content_h: f32,
) {
    paint_scroll_edge_fades_ex(p, viewport_rect, bg_color, offset_y, content_h, 22.0, 22.0);
}

pub fn paint_scroll_edge_fades_ex(
    p: &Painter,
    viewport_rect: Rect,
    bg_color: Color32,
    offset_y: f32,
    content_h: f32,
    top_fade_px: f32,
    bot_fade_px: f32,
) {
    let max_scroll = (content_h - viewport_rect.height()).max(0.0);
    if max_scroll <= 1.0 || viewport_rect.height() < 40.0 || bg_color.a() < 250 {
        return;
    }
    let top_h = top_fade_px.min(viewport_rect.height() * 0.25);
    let bot_h = bot_fade_px.min(viewport_rect.height() * 0.30);
    const CLIP_BLEED: f32 = 6.0;
    const SIDE_BLEED: f32 = 4.0;
    let solid_bg = Color32::from_rgb(bg_color.r(), bg_color.g(), bg_color.b());
    let clear = Color32::TRANSPARENT;
    let x0 = viewport_rect.left() - SIDE_BLEED;
    let x1 = viewport_rect.right() + SIDE_BLEED;

    if offset_y > 1.5 && top_h > 1.0 {
        let strength = (offset_y / 24.0).clamp(0.0, 1.0);
        let top_col = solid_bg.gamma_multiply(strength);
        let cap_r = Rect::from_min_max(
            Pos2::new(x0, viewport_rect.top() - CLIP_BLEED),
            Pos2::new(x1, viewport_rect.top()),
        );
        p.rect_filled(cap_r, CornerRadius::ZERO, top_col);
        let r = Rect::from_min_max(
            Pos2::new(x0, viewport_rect.top()),
            Pos2::new(x1, viewport_rect.top() + top_h),
        );
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(r.left_top(), top_col);
        mesh.colored_vertex(r.right_top(), top_col);
        mesh.colored_vertex(r.right_bottom(), clear);
        mesh.colored_vertex(r.left_bottom(), clear);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        p.add(Shape::mesh(mesh));
    }

    let remaining = max_scroll - offset_y;
    if remaining > 1.5 && bot_h > 1.0 {
        let strength = (remaining / 24.0).clamp(0.0, 1.0);
        let bot_col = solid_bg.gamma_multiply(strength);
        let r = Rect::from_min_max(
            Pos2::new(x0, viewport_rect.bottom() - bot_h),
            Pos2::new(x1, viewport_rect.bottom()),
        );
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(r.left_top(), clear);
        mesh.colored_vertex(r.right_top(), clear);
        mesh.colored_vertex(r.right_bottom(), bot_col);
        mesh.colored_vertex(r.left_bottom(), bot_col);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        p.add(Shape::mesh(mesh));
        let cap_r = Rect::from_min_max(
            Pos2::new(x0, viewport_rect.bottom()),
            Pos2::new(x1, viewport_rect.bottom() + CLIP_BLEED),
        );
        p.rect_filled(cap_r, CornerRadius::ZERO, bot_col);
    }
}

// ---------------------------------------------------------------------------
// macOS Tahoe Thick White Capsule Volume Pill (matching YASB `MacVolume.qml`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub struct VolumePillResult {
    pub volume_changed: bool,
    pub mute_toggled: bool,
    pub drag_stopped: bool,
}

/// Draws a crisp, bold, properly proportioned filled macOS vector speaker glyph optically centered
/// inside `cap_rect` with dynamic sound wave arcs:
/// - `muted`: solid cone + clean diagonal slash
/// - `0%`: solid cone, 0 waves
/// - `< 35%`: 1 wave
/// - `< 70%`: 2 waves
/// - `>= 70%`: 3 waves
pub fn draw_vector_speaker_glyph(
    p: &Painter,
    center: Pos2,
    vol_frac: f32,
    muted: bool,
    color: Color32,
) {
    // Optically center the whole glyph (cone slightly left when waves are shown)
    let waves: usize = if muted || vol_frac <= 0.004 {
        0
    } else if vol_frac < 0.35 {
        1
    } else if vol_frac < 0.70 {
        2
    } else {
        3
    };
    let shift_x = match waves {
        0 if !muted => 0.8,
        0 => 0.2,
        1 => -0.6,
        2 => -1.3,
        _ => -2.0,
    };
    let cx = center.x + shift_x;
    let cy = center.y;

    // 1. Solid filled speaker cone body (rounded rectangular base + angled trapezoid horn)
    let base_r = Rect::from_min_max(
        Pos2::new(cx - 5.2, cy - 2.2),
        Pos2::new(cx - 2.3, cy + 2.2),
    );
    p.rect_filled(base_r, CornerRadius::same(1), color);

    let cone_pts = vec![
        Pos2::new(cx - 3.0, cy - 2.2),
        Pos2::new(cx + 0.5, cy - 5.0),
        Pos2::new(cx + 1.1, cy - 4.7),
        Pos2::new(cx + 1.1, cy + 4.7),
        Pos2::new(cx + 0.5, cy + 5.0),
        Pos2::new(cx - 3.0, cy + 2.2),
    ];
    p.add(Shape::convex_polygon(cone_pts, color, Stroke::NONE));

    // 2. Dynamic crisp sound wave arcs or diagonal mute slash
    if muted {
        let sx0 = cx - 5.4;
        let sy0 = cy - 5.2;
        let sx1 = cx + 5.2;
        let sy1 = cy + 5.2;
        p.line_segment([Pos2::new(sx0, sy0), Pos2::new(sx1, sy1)], Stroke::new(1.7, color));
    } else if waves > 0 {
        let origin = Pos2::new(cx + 0.6, cy);
        let radii = [2.7f32, 4.7f32, 6.7f32];
        let max_angles = [0.68f32, 0.78f32, 0.86f32];
        for w in 0..waves {
            let rad = radii[w];
            let half_a = max_angles[w];
            let segs = 8usize;
            let mut pts = Vec::with_capacity(segs + 1);
            for s in 0..=segs {
                let t = s as f32 / segs as f32;
                let a = -half_a + t * (half_a * 2.0);
                pts.push(Pos2::new(
                    origin.x + rad * a.cos(),
                    origin.y + rad * a.sin(),
                ));
            }
            p.add(Shape::line(pts, Stroke::new(1.35, color)));
        }
    }
}

/// Pure smooth linear fill width for the Tahoe volume pill (`0.0..=track_width`),
/// strictly monotone all the way down to `0%` with zero floor stall below `20%`.
#[inline]
pub fn volume_pill_fill_width(track_width: f32, eff_frac: f32) -> f32 {
    let w = track_width.max(0.0);
    (w * eff_frac.clamp(0.0, 1.0)).clamp(0.0, w)
}

/// Paints the exact capsule-clipped smooth lens fill inside the left semicircle of `rect`
/// when `0.5 < fill_w < rect.height()`, seamlessly matching the full capsule at `fill_w == h`
/// with zero corner poke-out and zero visual jump.
fn paint_volume_pill_crescent(
    p: &Painter,
    rect: Rect,
    fill_w: f32,
    fill_col: Color32,
    border_col: Option<Color32>,
) {
    let h = rect.height();
    let r = h * 0.5;
    let cy = rect.center().y;
    let c1_x = rect.left() + r;
    let c2_x = rect.left() + fill_w - r;
    let d = (r - fill_w * 0.5).clamp(0.0, r - 1e-4);
    let alpha = (d / r).clamp(0.0, 1.0).acos();
    if !alpha.is_finite() || alpha <= 1e-4 {
        return;
    }

    const SEGS: usize = 14;
    let mut pts = Vec::with_capacity(SEGS * 2 + 2);
    // Right arc (facing right, top seam -> rightmost -> bottom seam)
    for i in 0..=SEGS {
        let t = i as f32 / SEGS as f32;
        let theta = -alpha + t * (alpha * 2.0);
        pts.push(Pos2::new(c2_x + r * theta.cos(), cy + r * theta.sin()));
    }
    // Left arc (facing left, bottom seam -> leftmost -> top seam, skipping shared seams)
    for i in 1..SEGS {
        let t = i as f32 / SEGS as f32;
        let theta = std::f32::consts::PI - alpha + t * (alpha * 2.0);
        pts.push(Pos2::new(c1_x + r * theta.cos(), cy + r * theta.sin()));
    }
    if pts.len() >= 3 {
        p.add(Shape::convex_polygon(pts.clone(), fill_col, Stroke::NONE));
        if let Some(bcol) = border_col {
            p.add(Shape::closed_line(pts, Stroke::new(0.85, bcol)));
        }
    }
}

/// Authentic macOS Tahoe thick capsule pill volume slider matching YASB `MacVolume.qml`:
/// - `24px` height, full capsule radius (`h / 2`), subtle rounded control track + 1px hairline border.
/// - Linear pure-white filled capsule bar from left: `width = track_w * frac`, seamlessly tapering
///   as a capsule-clipped lens below `h` all the way down from `20% → 1% → 0%`.
/// - Crisp bold filled vector macOS speaker glyph inside the `24px` left cap (0/1/2/3 dynamic waves or slash;
///   click cap to toggle mute; drag anywhere down to `0%` or click track to slide smoothly; mousewheel steps ±5%).
pub fn draw_tahoe_volume_pill(
    ui: &mut egui::Ui,
    id: egui::Id,
    volume: &mut f32,
    muted: &mut bool,
    width: f32,
    show_inline_pct: bool,
    t: &TahoeTheme,
) -> VolumePillResult {
    let mut out = VolumePillResult::default();
    let h = 24.0f32;
    let pct_w = if show_inline_pct { 40.0 } else { 0.0 };
    let pill_w = (width - pct_w).max(60.0);
    let total_w = pill_w + pct_w;

    let (full_r, _) = ui.allocate_exact_size(Vec2::new(total_w, h), egui::Sense::hover());
    let rect = Rect::from_min_size(full_r.min, Vec2::new(pill_w, h));
    let cap_r = Rect::from_min_size(rect.min, Vec2::new(h + 2.0, h));

    let resp = ui.interact(rect, id, egui::Sense::click_and_drag());
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    if resp.dragged() {
        if let Some(pos) = resp.interact_pointer_pos() {
            if *muted {
                *muted = false;
                out.mute_toggled = true;
            }
            let frac = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
            if (frac - *volume).abs() > 1e-4 {
                *volume = frac;
                out.volume_changed = true;
            }
        }
    } else if resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            if cap_r.contains(pos) {
                *muted = !*muted;
                out.mute_toggled = true;
            } else {
                if *muted {
                    *muted = false;
                    out.mute_toggled = true;
                }
                let frac = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
                if (frac - *volume).abs() > 1e-4 {
                    *volume = frac;
                    out.volume_changed = true;
                }
            }
        }
    }
    if resp.drag_stopped() {
        out.drag_stopped = true;
    }

    // Mousewheel over the pill steps volume ±5%
    if resp.hovered() {
        let scroll_y = ui.input(|i| i.raw_scroll_delta.y);
        if scroll_y.abs() > 0.5 {
            let step = if scroll_y > 0.0 { 0.05 } else { -0.05 };
            let next = (*volume + step).clamp(0.0, 1.0);
            if *muted && step > 0.0 {
                *muted = false;
                out.mute_toggled = true;
            }
            if (next - *volume).abs() > 1e-4 {
                *volume = next;
                out.volume_changed = true;
            }
        }
    }

    let eff_frac = if *muted {
        0.0
    } else {
        (*volume).clamp(0.0, 1.0)
    };
    let fill_w = volume_pill_fill_width(rect.width(), eff_frac);
    let rad = CornerRadius::same((h * 0.5).floor() as u8);
    let inset_rad = CornerRadius::same(((h - 1.0) * 0.5).floor() as u8);

    // 1. Track pill background (`controlColor` + 1px hairline border using StrokeKind::Middle)
    let (track_bg, track_border) = if t.dark {
        (
            Color32::from_rgba_unmultiplied(255, 255, 255, 24),
            Color32::from_rgba_unmultiplied(255, 255, 255, 30),
        )
    } else {
        (
            Color32::from_rgba_unmultiplied(0, 0, 0, 18),
            Color32::from_rgba_unmultiplied(0, 0, 0, 26),
        )
    };
    ui.painter().rect_filled(rect, rad, track_bg);
    ui.painter().rect_stroke(
        rect.shrink(0.5),
        inset_rad,
        Stroke::new(1.0, track_border),
        StrokeKind::Middle,
    );

    // 2. Smooth linear pure-white filled capsule bar from left (0%..=100%, zero floor stall!)
    if fill_w >= h {
        let fill_r = Rect::from_min_size(rect.min, Vec2::new(fill_w, h));
        if t.dark {
            ui.painter()
                .rect_filled(fill_r, rad, Color32::from_rgba_unmultiplied(255, 255, 255, 238));
        } else {
            ui.painter().rect_filled(fill_r, rad, Color32::WHITE);
            ui.painter().rect_stroke(
                fill_r.shrink(0.5),
                inset_rad,
                Stroke::new(1.0, Color32::from_black_alpha(28)),
                StrokeKind::Middle,
            );
        }
    } else if fill_w > 0.5 {
        let fill_col = if t.dark {
            Color32::from_rgba_unmultiplied(255, 255, 255, 238)
        } else {
            Color32::WHITE
        };
        let border_col = if t.dark {
            None
        } else {
            Some(Color32::from_black_alpha(28))
        };
        paint_volume_pill_crescent(ui.painter(), rect, fill_w, fill_col, border_col);
    }

    // 3. Crisp filled vector macOS speaker glyph dynamically tinted for contrast at every 0%..=100%
    let fill_covers_speaker = fill_w >= h * 0.52;
    let icon_col = if fill_covers_speaker {
        Color32::from_rgba_unmultiplied(20, 20, 24, 210) // rgba(20, 20, 24, 0.82)
    } else if t.dark {
        t.text.gamma_multiply(0.85)
    } else {
        t.secondary
    };
    let cap_center = Pos2::new(rect.left() + h * 0.5, rect.center().y);
    draw_vector_speaker_glyph(ui.painter(), cap_center, eff_frac, *muted, icon_col);

    // 4. Optional inline `%` readout with generous 40px slot so `"100%"` / `"Mute"` never clips
    let pct_str = if *muted {
        "Mute".to_string()
    } else {
        format!("{:.0}%", eff_frac * 100.0)
    };
    if show_inline_pct {
        ui.painter().text(
            Pos2::new(full_r.right() - 2.0, full_r.center().y),
            egui::Align2::RIGHT_CENTER,
            &pct_str,
            FontId::proportional(11.5),
            t.secondary,
        );
    }

    let tip = if *muted {
        "Volume: Muted (click speaker to unmute · scroll to adjust)".to_string()
    } else {
        format!(
            "Volume: {:.0}% (click speaker to mute · drag or scroll to adjust)",
            eff_frac * 100.0
        )
    };
    resp.on_hover_text(tip);

    out
}

// ---------------------------------------------------------------------------
// Authentic Apple macOS 26 Tahoe Liquid Glass Pills & Segmented Controls
// ---------------------------------------------------------------------------

/// Paints a sleek macOS 26 Tahoe Liquid Glass capsule surface matching the floating footer pills 1:1.
#[allow(clippy::too_many_arguments)]
pub fn paint_tahoe_glass_capsule(
    p: &Painter,
    rect: Rect,
    hovered: bool,
    active: bool,
    accent_fill: bool,
    t: &TahoeTheme,
    glass_on: bool,
    glass_op: f32,
) {
    if !rect.is_positive() {
        return;
    }
    let r = (rect.height() * 0.5).floor();
    let rad = CornerRadius::same(r.clamp(0.0, 255.0) as u8);
    let is_circle = (rect.width() - rect.height()).abs() < 1.5;

    if accent_fill {
        // Smooth Tahoe accent blue pill with soft contact shadow and zero harsh stroke
        let sh_a = if t.dark { 42 } else { 20 };
        let base = if hovered { t.accent_hover } else { t.accent };
        if is_circle {
            p.circle_filled(
                rect.center() + Vec2::new(0.0, 1.2),
                r,
                Color32::from_black_alpha(sh_a),
            );
            p.circle_filled(rect.center(), r, base);
        } else {
            p.rect_filled(
                rect.translate(Vec2::new(0.0, 1.2)),
                rad,
                Color32::from_black_alpha(sh_a),
            );
            p.rect_filled(rect, rad, base);
        }
        return;
    }

    // Secondary / neutral / active capsule uses the exact same GPU Liquid Glass pill as floating footer pills
    paint_liquid_glass_panel(
        p,
        rect,
        GlassDrawParams::pill(r, t.dark, glass_op, t.surface),
        t.border.gamma_multiply(0.80),
        glass_on,
    );

    if active {
        let tint_bg = if t.dark {
            Color32::from_rgba_unmultiplied(
                t.accent.r(),
                t.accent.g(),
                t.accent.b(),
                if hovered { 74 } else { 56 },
            )
        } else {
            Color32::from_rgba_unmultiplied(
                t.accent.r(),
                t.accent.g(),
                t.accent.b(),
                if hovered { 44 } else { 30 },
            )
        };
        let rim = Color32::from_rgba_unmultiplied(
            t.accent.r(),
            t.accent.g(),
            t.accent.b(),
            if t.dark { 128 } else { 105 },
        );
        if is_circle {
            p.circle_filled(rect.center(), r, tint_bg);
            p.circle_stroke(rect.center(), (r - 0.5).max(1.0), Stroke::new(0.7, rim));
        } else {
            p.rect_filled(rect, rad, tint_bg);
            let inset_r = rect.shrink(0.5);
            let mid_rad =
                CornerRadius::same(((inset_r.height() * 0.5).floor()).clamp(0.0, 255.0) as u8);
            p.rect_stroke(inset_r, mid_rad, Stroke::new(0.7, rim), StrokeKind::Middle);
        }
    } else if hovered {
        let hov_overlay = if t.dark {
            Color32::from_white_alpha(18)
        } else {
            Color32::from_black_alpha(12)
        };
        if is_circle {
            p.circle_filled(rect.center(), r, hov_overlay);
        } else {
            p.rect_filled(rect, rad, hov_overlay);
        }
    }
}

/// Sleek Apple Liquid Glass rounded-full capsule button (supports optional SF symbol + label).
#[allow(clippy::too_many_arguments)]
pub fn draw_glass_capsule_button(
    ui: &mut egui::Ui,
    id: egui::Id,
    sym: Option<SfSymbol>,
    label: &str,
    height: f32,
    active: bool,
    accent_fill: bool,
    t: &TahoeTheme,
    glass_on: bool,
    glass_op: f32,
) -> egui::Response {
    let font = FontId::proportional(11.5);
    let txt_w = if label.is_empty() {
        0.0
    } else {
        ui.painter()
            .layout_no_wrap(label.to_string(), font.clone(), t.text)
            .size()
            .x
    };
    let icon_w = if sym.is_some() { 14.0 } else { 0.0 };
    let gap = if sym.is_some() && !label.is_empty() {
        5.0
    } else {
        0.0
    };
    let pad_x = if label.is_empty() { 0.0 } else { 11.0 };
    let w = if label.is_empty() {
        height
    } else {
        (pad_x * 2.0 + icon_w + gap + txt_w).max(height + 12.0)
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), egui::Sense::click());
    let _ = id;
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    paint_tahoe_glass_capsule(
        ui.painter(),
        rect,
        resp.hovered(),
        active,
        accent_fill,
        t,
        glass_on,
        glass_op,
    );

    let fg = if accent_fill {
        Color32::WHITE
    } else if active {
        if t.dark {
            Color32::from_rgb(0x6C, 0xB8, 0xFF)
        } else {
            t.accent
        }
    } else if resp.hovered() {
        t.text
    } else {
        t.text.gamma_multiply(0.88)
    };

    if let Some(s) = sym {
        if label.is_empty() {
            draw_sf(ui.painter(), s, rect, (height * 0.56).min(15.0), fg);
        } else {
            let content_w = icon_w + gap + txt_w;
            let start_x = rect.center().x - content_w * 0.5;
            let ic_r = Rect::from_center_size(
                Pos2::new(start_x + icon_w * 0.5, rect.center().y),
                Vec2::splat(icon_w),
            );
            draw_sf(ui.painter(), s, ic_r, 13.0, fg);
            ui.painter().text(
                Pos2::new(start_x + icon_w + gap, rect.center().y),
                egui::Align2::LEFT_CENTER,
                label,
                font,
                fg,
            );
        }
    } else if !label.is_empty() {
        ui.painter()
            .text(rect.center(), egui::Align2::CENTER_CENTER, label, font, fg);
    }

    resp
}

/// Sleek Apple Liquid Glass circular/capsule icon control for transport & utility icons.
#[allow(clippy::too_many_arguments)]
pub fn draw_glass_icon_circle(
    ui: &mut egui::Ui,
    sym: SfSymbol,
    size: f32,
    icon_px: f32,
    active: bool,
    accent_fill: bool,
    t: &TahoeTheme,
    glass_on: bool,
    glass_op: f32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    paint_tahoe_glass_capsule(
        ui.painter(),
        rect,
        resp.hovered(),
        active,
        accent_fill,
        t,
        glass_on,
        glass_op,
    );
    let fg = if accent_fill {
        Color32::WHITE
    } else if active {
        t.accent
    } else if resp.hovered() {
        t.text
    } else {
        t.text.gamma_multiply(0.88)
    };
    draw_sf(ui.painter(), sym, rect, icon_px, fg);
    resp
}

/// Authentic macOS 26 Tahoe 2-tab Liquid Glass segmented capsule switcher (`Music` | `Convert`)
/// with sliding elevated pill thumb, crisp monochrome SF symbols, and optional live activity dot.
#[allow(clippy::too_many_arguments)]
pub fn draw_segmented_glass_tabs(
    ui: &mut egui::Ui,
    id: egui::Id,
    tabs: &[(SfSymbol, &str)],
    active_idx: usize,
    badge_dot_idx: Option<usize>,
    width: f32,
    height: f32,
    t: &TahoeTheme,
) -> (Rect, Option<usize>) {
    let count = tabs.len().max(1);
    let (outer, _) = ui.allocate_exact_size(Vec2::new(width.max(64.0), height), egui::Sense::hover());
    let rad = CornerRadius::same(((height * 0.5).floor()).clamp(0.0, 255.0) as u8);

    // Subtle recessed translucent glass track with delicate 0.6px rim (zero pasted-on white bar)
    let (track_bg, track_rim) = if t.dark {
        (Color32::from_black_alpha(64), Color32::from_white_alpha(22))
    } else {
        (Color32::from_black_alpha(16), Color32::from_black_alpha(18))
    };
    ui.painter().rect_filled(outer, rad, track_bg);
    let outer_in = outer.shrink(0.5);
    let outer_in_rad = CornerRadius::same(((outer_in.height() * 0.5).floor()).clamp(0.0, 255.0) as u8);
    ui.painter().rect_stroke(
        outer_in,
        outer_in_rad,
        Stroke::new(0.6, track_rim),
        StrokeKind::Middle,
    );

    let pad = 2.5f32;
    let inner = outer.shrink(pad);
    let seg_w = inner.width() / count as f32;

    // Smooth sliding thumb animation
    let anim_x = ui.ctx().animate_value_with_time(
        id.with("seg_thumb"),
        active_idx as f32,
        0.16,
    );
    let thumb_r = Rect::from_min_size(
        Pos2::new(inner.left() + anim_x * seg_w, inner.top()),
        Vec2::new(seg_w, inner.height()),
    );
    let thumb_rad = CornerRadius::same(((thumb_r.height() * 0.5).floor()).clamp(0.0, 255.0) as u8);

    // Smooth elevated pill thumb (rgba(255,255,255,0.16) dark / #FFFFFF light, subtle shadow, NO white top line!)
    let (thumb_bg, thumb_rim) = if t.dark {
        (Color32::from_white_alpha(41), Color32::from_white_alpha(38))
    } else {
        (Color32::WHITE, Color32::from_black_alpha(18))
    };
    ui.painter().rect_filled(
        thumb_r.translate(Vec2::new(0.0, 1.0)),
        thumb_rad,
        Color32::from_black_alpha(if t.dark { 40 } else { 18 }),
    );
    ui.painter().rect_filled(thumb_r, thumb_rad, thumb_bg);
    let thumb_in = thumb_r.shrink(0.5);
    let thumb_in_rad = CornerRadius::same(((thumb_in.height() * 0.5).floor()).clamp(0.0, 255.0) as u8);
    ui.painter().rect_stroke(
        thumb_in,
        thumb_in_rad,
        Stroke::new(0.6, thumb_rim),
        StrokeKind::Middle,
    );

    // Responsive fit check across ALL tabs so both tabs share identical density (never half-clipped!)
    let normal_font = FontId::proportional(12.0);
    let compact_font = FontId::proportional(10.5);
    let max_normal_w = tabs
        .iter()
        .map(|(_, lbl)| {
            13.0 + 5.0
                + ui.painter()
                    .layout_no_wrap((*lbl).to_string(), normal_font.clone(), t.text)
                    .size()
                    .x
        })
        .fold(0.0f32, f32::max);
    let max_compact_w = tabs
        .iter()
        .map(|(_, lbl)| {
            11.5 + 3.0
                + ui.painter()
                    .layout_no_wrap((*lbl).to_string(), compact_font.clone(), t.text)
                    .size()
                    .x
        })
        .fold(0.0f32, f32::max);
    let (show_label, font, ic_sz, gap) = if seg_w >= max_normal_w + 10.0 {
        (true, normal_font, 13.0f32, 5.0f32)
    } else if seg_w >= max_compact_w + 8.0 {
        (true, compact_font, 11.5f32, 3.0f32)
    } else {
        (false, compact_font, 14.0f32, 0.0f32)
    };

    let mut clicked_tab = None;
    for (i, &(sym, lbl)) in tabs.iter().enumerate() {
        let seg_r = Rect::from_min_size(
            Pos2::new(inner.left() + i as f32 * seg_w, inner.top()),
            Vec2::new(seg_w, inner.height()),
        );
        let resp = ui.interact(seg_r, id.with(("seg_btn", i)), egui::Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            if i != active_idx {
                ui.painter().rect_filled(
                    seg_r,
                    thumb_rad,
                    if t.dark {
                        Color32::from_white_alpha(14)
                    } else {
                        Color32::from_black_alpha(10)
                    },
                );
            }
        }
        let is_act = i == active_idx;
        let col = if is_act {
            t.text
        } else if resp.hovered() {
            t.text.gamma_multiply(0.90)
        } else {
            t.secondary
        };

        let seg_p = ui.painter().with_clip_rect(seg_r.intersect(ui.painter().clip_rect()));
        let _ = badge_dot_idx;
        if show_label {
            let g = seg_p.layout_no_wrap(lbl.to_string(), font.clone(), col);
            let content_w = ic_sz + gap + g.size().x;
            let start_x = seg_r.center().x - content_w * 0.5;
            let ic_r = Rect::from_center_size(
                Pos2::new(start_x + ic_sz * 0.5, seg_r.center().y),
                Vec2::splat(ic_sz),
            );
            draw_sf(&seg_p, sym, ic_r, ic_sz, col);
            seg_p.galley(
                Pos2::new(start_x + ic_sz + gap, seg_r.center().y - g.size().y * 0.5),
                g,
                col,
            );
        } else {
            // Ultra-narrow sidebar: crisp centered SF symbol + hover tooltip
            let ic_r = Rect::from_center_size(seg_r.center(), Vec2::splat(ic_sz));
            draw_sf(&seg_p, sym, ic_r, ic_sz, col);
        }

        let resp = if !show_label {
            resp.on_hover_text(lbl)
        } else {
            resp
        };
        if resp.clicked() {
            clicked_tab = Some(i);
        }
    }

    (outer, clicked_tab)
}

// ---------------------------------------------------------------------------
// macOS 26 Tahoe GPU Liquid Glass Context Menus & Submenus
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct GlassMenuStyle {
    dark: bool,
    glass_on: bool,
    glass_op: f32,
    surface: Color32,
    border: Color32,
    text: Color32,
    accent: Color32,
}

const GLASS_MENU_STYLE_ID: &str = "__opensound_glass_menu_style";
const GLASS_MENU_MARGIN: f32 = 6.0;

/// Syncs active theme & Liquid Glass parameters for all right-click context menus and submenus.
pub fn sync_glass_menu_style(
    ctx: &egui::Context,
    t: &TahoeTheme,
    glass_on: bool,
    glass_op: f32,
) {
    let style = GlassMenuStyle {
        dark: t.dark,
        glass_on,
        glass_op,
        surface: t.surface,
        border: t.border,
        text: t.text,
        accent: t.accent,
    };
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(GLASS_MENU_STYLE_ID), style));
}

fn current_glass_menu_style(ctx: &egui::Context) -> GlassMenuStyle {
    ctx.data(|d| d.get_temp::<GlassMenuStyle>(egui::Id::new(GLASS_MENU_STYLE_ID)))
        .unwrap_or_else(|| {
            let dark = ctx.style().visuals.dark_mode;
            let t = if dark {
                TahoeTheme::dark()
            } else {
                TahoeTheme::light()
            };
            GlassMenuStyle {
                dark: t.dark,
                glass_on: true,
                glass_op: 0.68,
                surface: t.surface,
                border: t.border,
                text: t.text,
                accent: t.accent,
            }
        })
}

fn build_glass_menu_backdrop_shape(rect: Rect, gm: GlassMenuStyle) -> Shape {
    const MENU_RADIUS: f32 = 11.0;
    if gm.glass_on {
        if let Some(shape) = liquid_glass_gl::make_gpu_liquid_glass_shape(
            rect,
            GlassDrawParams::menu(MENU_RADIUS, gm.dark, gm.glass_op, gm.surface),
        ) {
            return shape;
        }
    }

    // Crisp elevated Apple squircle fallback when Liquid Glass is toggled off.
    let mut shapes = Vec::with_capacity(4);
    let (far_a, near_a) = if gm.dark { (64, 48) } else { (24, 16) };
    let far_pts = squircle_points(
        rect.translate(Vec2::new(0.0, 8.0)).expand(4.0),
        MENU_RADIUS + 4.0,
    );
    if far_pts.len() >= 3 {
        shapes.push(Shape::convex_polygon(
            far_pts,
            Color32::from_black_alpha(far_a),
            Stroke::NONE,
        ));
    }
    let near_pts = squircle_points(
        rect.translate(Vec2::new(0.0, 3.0)).expand(1.0),
        MENU_RADIUS + 1.0,
    );
    if near_pts.len() >= 3 {
        shapes.push(Shape::convex_polygon(
            near_pts,
            Color32::from_black_alpha(near_a),
            Stroke::NONE,
        ));
    }
    let body_pts = squircle_points(rect, MENU_RADIUS);
    if body_pts.len() >= 3 {
        shapes.push(Shape::convex_polygon(
            body_pts.clone(),
            gm.surface,
            Stroke::NONE,
        ));
        shapes.push(Shape::closed_line(body_pts, Stroke::new(1.0, gm.border)));
    }
    Shape::Vec(shapes)
}

fn configure_glass_menu_items_ui(ui: &mut egui::Ui, gm: GlassMenuStyle) {
    let hover_fill = Color32::from_rgba_unmultiplied(
        gm.accent.r(),
        gm.accent.g(),
        gm.accent.b(),
        if gm.dark { 220 } else { 228 },
    );
    let active_fill = Color32::from_rgba_unmultiplied(
        gm.accent.r(),
        gm.accent.g(),
        gm.accent.b(),
        242,
    );
    let open_fill = if gm.dark {
        Color32::from_white_alpha(26)
    } else {
        Color32::from_black_alpha(15)
    };
    let sep_col = if gm.dark {
        Color32::from_white_alpha(30)
    } else {
        Color32::from_black_alpha(24)
    };
    let item_rad = CornerRadius::same(6);

    let s = ui.style_mut();
    s.spacing.button_padding = Vec2::new(10.0, 4.0);
    s.spacing.item_spacing = Vec2::new(6.0, 2.0);
    s.spacing.interact_size.y = 24.0;
    s.visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, gm.text);
    s.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, sep_col);
    s.visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    s.visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    s.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, gm.text);
    s.visuals.widgets.inactive.corner_radius = item_rad;
    s.visuals.widgets.hovered.bg_fill = hover_fill;
    s.visuals.widgets.hovered.weak_bg_fill = hover_fill;
    s.visuals.widgets.hovered.bg_stroke = Stroke::NONE;
    s.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    s.visuals.widgets.hovered.corner_radius = item_rad;
    s.visuals.widgets.active.bg_fill = active_fill;
    s.visuals.widgets.active.weak_bg_fill = active_fill;
    s.visuals.widgets.active.bg_stroke = Stroke::NONE;
    s.visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    s.visuals.widgets.active.corner_radius = item_rad;
    s.visuals.widgets.open.bg_fill = open_fill;
    s.visuals.widgets.open.weak_bg_fill = open_fill;
    s.visuals.widgets.open.bg_stroke = Stroke::NONE;
    s.visuals.widgets.open.fg_stroke = Stroke::new(1.0, gm.text);
    s.visuals.widgets.open.corner_radius = item_rad;
}

fn render_inside_glass_menu<R>(
    ui: &mut egui::Ui,
    gm: GlassMenuStyle,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    configure_glass_menu_items_ui(ui, gm);
    // Reserve a painter slot strictly behind every menu item with an unclipped screen rect
    // so the elevated Liquid Glass SDF drop shadow bleeds smoothly past the menu edges.
    let bg_painter = ui.painter().with_clip_rect(ui.ctx().screen_rect());
    let bg_slot = bg_painter.add(Shape::Noop);
    let out = add_contents(ui);
    if !ui.is_sizing_pass() {
        let outer_r = ui.min_rect().expand(GLASS_MENU_MARGIN);
        if outer_r.is_positive() {
            bg_painter.set(bg_slot, build_glass_menu_backdrop_shape(outer_r, gm));
        }
    }
    out
}

/// Renders a macOS 26 Tahoe GPU Liquid Glass right-click context menu on `resp`.
/// Always tracks the active manual/system Dark & Light theme with zero opaque egui box behind it.
pub fn glass_context_menu(
    resp: &egui::Response,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> Option<egui::InnerResponse<()>> {
    let ctx = resp.ctx.clone();
    let gm = current_glass_menu_style(&ctx);

    let prev = ctx.style();
    let prev_fill = prev.visuals.window_fill;
    let prev_stroke = prev.visuals.window_stroke;
    let prev_shadow = prev.visuals.popup_shadow;
    let prev_margin = prev.spacing.menu_margin;

    // Make `Frame::menu` transparent during the synchronous popup render so our GPU Liquid
    // Glass shader samples live content directly behind the menu (and its submenus).
    ctx.style_mut(|s| {
        s.visuals.window_fill = Color32::TRANSPARENT;
        s.visuals.window_stroke = Stroke::NONE;
        s.visuals.popup_shadow = egui::Shadow::NONE;
        s.spacing.menu_margin = egui::Margin::same(GLASS_MENU_MARGIN as i8);
    });

    let res = resp.context_menu(|ui| {
        ui.set_min_width(164.0);
        render_inside_glass_menu(ui, gm, add_contents);
    });

    ctx.style_mut(|s| {
        s.visuals.window_fill = prev_fill;
        s.visuals.window_stroke = prev_stroke;
        s.visuals.popup_shadow = prev_shadow;
        s.spacing.menu_margin = prev_margin;
    });

    res
}

/// Renders a cascading submenu inside `glass_context_menu` with matching GPU Liquid Glass.
pub fn glass_submenu<R>(
    ui: &mut egui::Ui,
    title: impl Into<egui::WidgetText>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    let gm = current_glass_menu_style(ui.ctx());
    ui.menu_button(title, |ui| {
        ui.set_min_width(172.0);
        render_inside_glass_menu(ui, gm, add_contents)
    })
}

/// Attaches a native right-click Cut / Copy / Paste / Select All / Clear Liquid Glass context
/// menu to any `egui::TextEdit` response so right-clicking inside ANY text input field works cleanly.
/// Returns `true` if the buffer was modified (Cut, Paste, or Clear).
pub fn attach_text_edit_context_menu(
    resp: &egui::Response,
    text: &mut String,
    is_password: bool,
) -> bool {
    let mut changed = false;
    let ctx = resp.ctx.clone();
    let id = resp.id;

    glass_context_menu(resp, |ui| {
        ui.set_min_width(148.0);

        let char_len = text.chars().count();
        let (sel_start, sel_end) = egui::TextEdit::load_state(&ctx, id)
            .and_then(|s| s.cursor.char_range())
            .map(|r| {
                let a = r.primary.index.min(char_len);
                let b = r.secondary.index.min(char_len);
                (a.min(b), a.max(b))
            })
            .unwrap_or((char_len, char_len));
        let has_sel = sel_end > sel_start;

        let char_to_byte = |s: &str, idx: usize| -> usize {
            s.char_indices()
                .nth(idx)
                .map(|(b, _)| b)
                .unwrap_or(s.len())
        };

        if !is_password {
            if ui
                .add_enabled(!text.is_empty(), egui::Button::new("Cut"))
                .clicked()
            {
                let (s, e) = if has_sel {
                    (sel_start, sel_end)
                } else {
                    (0, char_len)
                };
                let bs = char_to_byte(text, s);
                let be = char_to_byte(text, e);
                let snippet = text[bs..be].to_string();
                let _ = crate::dnd::set_clipboard_text(&snippet);
                ctx.copy_text(snippet);
                text.replace_range(bs..be, "");
                if let Some(mut st) = egui::TextEdit::load_state(&ctx, id) {
                    st.cursor
                        .set_char_range(Some(egui::text::CCursorRange::one(
                            egui::text::CCursor::new(s),
                        )));
                    st.store(&ctx, id);
                }
                resp.request_focus();
                changed = true;
                ui.close_menu();
            }

            if ui
                .add_enabled(!text.is_empty(), egui::Button::new("Copy"))
                .clicked()
            {
                let (s, e) = if has_sel {
                    (sel_start, sel_end)
                } else {
                    (0, char_len)
                };
                let bs = char_to_byte(text, s);
                let be = char_to_byte(text, e);
                let snippet = text[bs..be].to_string();
                let _ = crate::dnd::set_clipboard_text(&snippet);
                ctx.copy_text(snippet);
                resp.request_focus();
                ui.close_menu();
            }
        }

        let clip = crate::dnd::get_clipboard_text().filter(|s| !s.is_empty());
        if ui
            .add_enabled(clip.is_some(), egui::Button::new("Paste"))
            .clicked()
        {
            if let Some(paste_str) = clip {
                let clean = paste_str.replace('\r', "");
                let bs = char_to_byte(text, sel_start);
                let be = char_to_byte(text, sel_end);
                text.replace_range(bs..be, &clean);
                let next_c = sel_start + clean.chars().count();
                if let Some(mut st) = egui::TextEdit::load_state(&ctx, id) {
                    st.cursor
                        .set_char_range(Some(egui::text::CCursorRange::one(
                            egui::text::CCursor::new(next_c),
                        )));
                    st.store(&ctx, id);
                }
                resp.request_focus();
                changed = true;
            }
            ui.close_menu();
        }

        ui.separator();

        if ui
            .add_enabled(!text.is_empty(), egui::Button::new("Select All"))
            .clicked()
        {
            if let Some(mut st) = egui::TextEdit::load_state(&ctx, id) {
                st.cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(char_len),
                    )));
                st.store(&ctx, id);
            }
            resp.request_focus();
            ui.close_menu();
        }

        if ui
            .add_enabled(!text.is_empty(), egui::Button::new("Clear"))
            .clicked()
        {
            text.clear();
            if let Some(mut st) = egui::TextEdit::load_state(&ctx, id) {
                st.cursor
                    .set_char_range(Some(egui::text::CCursorRange::one(
                        egui::text::CCursor::new(0),
                    )));
                st.store(&ctx, id);
            }
            resp.request_focus();
            changed = true;
            ui.close_menu();
        }
    });

    changed
}

/// Exact OpenExplorer rubber-band marquee selection rectangle (`STYLE.md` Section 7:
/// `4px` radius, `18%` accent fill, `1.25px` dashed accent stroke `5px` dash / `3.5px` gap).
pub fn draw_dashed_selection_rect(p: &Painter, rect: Rect, color: Color32) {
    if !rect.is_positive() {
        return;
    }
    p.rect_filled(rect, CornerRadius::same(4), color.gamma_multiply(0.18));
    let stroke = Stroke::new(1.25, color);
    let dash = 5.0f32;
    let gap = 3.5f32;
    let step = dash + gap;

    let mut x = rect.left() + 2.0;
    while x < rect.right() - 2.0 {
        let x2 = (x + dash).min(rect.right() - 2.0);
        p.line_segment([Pos2::new(x, rect.top()), Pos2::new(x2, rect.top())], stroke);
        p.line_segment(
            [Pos2::new(x, rect.bottom()), Pos2::new(x2, rect.bottom())],
            stroke,
        );
        x += step;
    }

    let mut y = rect.top() + 2.0;
    while y < rect.bottom() - 2.0 {
        let y2 = (y + dash).min(rect.bottom() - 2.0);
        p.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.left(), y2)], stroke);
        p.line_segment(
            [Pos2::new(rect.right(), y), Pos2::new(rect.right(), y2)],
            stroke,
        );
        y += step;
    }
}

// ---------------------------------------------------------------------------
// Tahoe Controls & Icon Helpers
// ---------------------------------------------------------------------------

pub fn cap_icon(rect: Rect, max_px: f32) -> Rect {
    let side = rect.width().min(rect.height()).min(max_px);
    Rect::from_center_size(rect.center(), Vec2::splat(side))
}

pub fn draw_sf(p: &Painter, sym: SfSymbol, rect: Rect, max_px: f32, color: Color32) {
    paint_sf(p, sym, cap_icon(rect, max_px), color);
}

pub fn draw_pill_toggle(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut bool,
    on_color: Color32,
    off_color: Color32,
) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(36.0, 20.0), egui::Sense::click());
    if resp.clicked() {
        *value = !*value;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_with_time(id, *value, 0.12);
    let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    let bg = Color32::from_rgb(
        m(off_color.r(), on_color.r()),
        m(off_color.g(), on_color.g()),
        m(off_color.b(), on_color.b()),
    );
    let r = CornerRadius::same(10);
    ui.painter().rect_filled(rect, r, bg);
    ui.painter().rect_stroke(rect, r, Stroke::new(1.0, Color32::from_white_alpha(38)), StrokeKind::Inside);
    let cx = egui::lerp((rect.left() + 10.0)..=(rect.right() - 10.0), t);
    let center = Pos2::new(cx, rect.center().y);
    ui.painter().circle_filled(Pos2::new(center.x, center.y + 0.8), 7.5, Color32::from_black_alpha(46));
    ui.painter().circle_filled(center, 7.5, Color32::WHITE);
    resp
}

pub fn draw_tahoe_slider(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    width: f32,
    accent: Color32,
    track_bg: Color32,
) -> egui::Response {
    let safe_w = width.max(24.0);
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(safe_w, 20.0), egui::Sense::click_and_drag());
    let min = *range.start();
    let max = *range.end();
    let span = (max - min).max(1e-5);
    if resp.clicked() || resp.dragged() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let frac = ((pos.x - (rect.left() + 7.0)) / (rect.width() - 14.0).max(1.0)).clamp(0.0, 1.0);
            let nv = min + frac * span;
            if (nv - *value).abs() > 1e-4 {
                *value = nv;
                resp.mark_changed();
            }
        }
    }
    let frac = ((*value - min) / span).clamp(0.0, 1.0);
    let track = Rect::from_min_max(
        Pos2::new(rect.left() + 4.0, rect.center().y - 3.0),
        Pos2::new(rect.right() - 4.0, rect.center().y + 3.0),
    );
    ui.painter().rect_filled(track, CornerRadius::same(3), track_bg);
    let lo_x = track.left() + 4.0;
    let hi_x = (track.right() - 4.0).max(lo_x);
    let thumb_x = egui::lerp(lo_x..=hi_x, frac);
    ui.painter().rect_filled(Rect::from_min_max(track.min, Pos2::new(thumb_x, track.bottom())), CornerRadius::same(3), accent);
    let tr = if resp.hovered() || resp.dragged() { 7.5 } else { 6.5 };
    ui.painter().circle_filled(Pos2::new(thumb_x, rect.center().y + 0.6), tr, Color32::from_black_alpha(40));
    ui.painter().circle_filled(Pos2::new(thumb_x, rect.center().y), tr, Color32::WHITE);
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_window_clamps_never_panic() {
        // Test glass top inset at tiny / zero / normal widths
        for w in [0.0f32, 1.0, 5.0, 10.0, 24.0, 360.0, 1920.0] {
            let inset = safe_glass_top_inset(w, 14.0);
            assert!(inset.is_finite() && inset >= 0.0);
        }
        // Test scrollbar thumb height when track is shorter than 38px
        for track_h in [0.0f32, 4.0, 16.0, 30.0, 38.0, 400.0] {
            let th = safe_scrollbar_thumb_h(100.0, 2000.0, track_h);
            assert!(th.is_finite() && th >= 1.0 && th <= track_h.max(1.0));
        }
    }

    #[test]
    fn volume_pill_linear_fill_width_is_strictly_monotone_below_20_percent() {
        let w = 120.0f32;
        assert!((volume_pill_fill_width(w, 0.0) - 0.0).abs() < 1e-6);
        assert!((volume_pill_fill_width(w, 0.10) - 12.0).abs() < 1e-5);
        assert!((volume_pill_fill_width(w, 0.50) - 60.0).abs() < 1e-5);
        assert!((volume_pill_fill_width(w, 1.00) - 120.0).abs() < 1e-5);

        // Strictly monotone across low percentages 0% -> 1% -> 5% -> 10% -> 15% -> 20% -> 25%
        let fracs = [0.0, 0.01, 0.05, 0.10, 0.15, 0.20, 0.25, 0.50, 1.0];
        for pair in fracs.windows(2) {
            let a = volume_pill_fill_width(w, pair[0]);
            let b = volume_pill_fill_width(w, pair[1]);
            assert!(
                b > a,
                "volume fill width must strictly increase: frac {} ({a}) -> frac {} ({b})",
                pair[0],
                pair[1]
            );
        }

        // Clamping out-of-range inputs
        assert_eq!(volume_pill_fill_width(w, -0.5), 0.0);
        assert_eq!(volume_pill_fill_width(w, 1.8), w);
    }

    #[test]
    fn mmap_font_rejects_invalid_and_unmaps() {
        let path = std::env::temp_dir().join(format!(
            "opensound_bad_font_{}.ttf",
            std::process::id()
        ));
        std::fs::write(&path, b"not a valid font file payload").unwrap();
        assert!(mmap_font_file(&path).is_none());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn list_installed_system_fonts_sorted_unique() {
        let list = list_installed_system_fonts();
        let mut seen = std::collections::HashSet::new();
        for w in list.windows(2) {
            assert!(w[0].to_ascii_lowercase() <= w[1].to_ascii_lowercase());
        }
        for name in list {
            assert!(seen.insert(name.to_ascii_lowercase()));
        }
    }
}
