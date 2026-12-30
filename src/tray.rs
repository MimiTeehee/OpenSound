//! Native Win32 System Tray Icon (`Shell_NotifyIconW`) + Per-User Windows Default Audio Player
//! Registration (`HKCU` — zero UAC/admin required!).

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Restore,
    TogglePlay,
    Next,
    Prev,
    Quit,
}

/// Supported audio extensions registered under `HKCU\Software\OpenSound\Capabilities`.
pub const DEFAULT_AUDIO_EXTENSIONS: &[&str] = &[
    ".wav", ".flac", ".mp3", ".ogg", ".opus", ".m4a", ".aiff", ".aif", ".aac",
];

/// Registers OpenSound per-user in Windows Registry (`HKCU`, no UAC required) as an available
/// Default Audio Player for all standard audio formats, notifies Explorer (`SHChangeNotify`),
/// and opens Windows Default Apps (`ms-settings:defaultapps`) so the user can confirm in 1 click.
#[cfg(windows)]
pub fn register_as_default_audio_player() -> Result<String, String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
        REG_OPTION_NON_VOLATILE, REG_SZ,
    };
    use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};

    let exe = std::env::current_exe().map_err(|e| format!("Could not resolve exe path: {e}"))?;
    let exe_str = exe.display().to_string();
    let open_cmd = format!("\"{exe_str}\" \"%1\"");
    let icon_val = format!("{exe_str},0");

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let set_reg_sz = |subkey: &str, name: Option<&str>, val: &str| -> Result<(), String> {
        let sub_w = to_wide(subkey);
        let name_w = name.map(to_wide);
        let val_w = to_wide(val);
        unsafe {
            let mut hkey = HKEY::default();
            let err = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(sub_w.as_ptr()),
                0,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut hkey,
                None,
            );
            if err.is_err() {
                return Err(format!("RegCreateKeyExW failed for HKCU\\{subkey}: {err:?}"));
            }
            let bytes = std::slice::from_raw_parts(
                val_w.as_ptr() as *const u8,
                val_w.len() * std::mem::size_of::<u16>(),
            );
            let res = RegSetValueExW(
                hkey,
                name_w
                    .as_ref()
                    .map(|v| PCWSTR(v.as_ptr()))
                    .unwrap_or(PCWSTR::null()),
                0,
                REG_SZ,
                Some(bytes),
            );
            let _ = RegCloseKey(hkey);
            if res.is_err() {
                return Err(format!("RegSetValueExW failed for HKCU\\{subkey}: {res:?}"));
            }
            Ok(())
        }
    };

    // 1. ProgID: OpenSound.Audio
    set_reg_sz("Software\\Classes\\OpenSound.Audio", None, "OpenSound Audio File")?;
    set_reg_sz("Software\\Classes\\OpenSound.Audio\\DefaultIcon", None, &icon_val)?;
    set_reg_sz(
        "Software\\Classes\\OpenSound.Audio\\shell\\open\\command",
        None,
        &open_cmd,
    )?;

    // 2. Applications\OpenSound.exe
    set_reg_sz(
        "Software\\Classes\\Applications\\OpenSound.exe",
        Some("FriendlyAppName"),
        "OpenSound",
    )?;
    set_reg_sz(
        "Software\\Classes\\Applications\\OpenSound.exe\\shell\\open\\command",
        None,
        &open_cmd,
    )?;

    // 3. Capabilities & RegisteredApplications
    set_reg_sz(
        "Software\\OpenSound\\Capabilities",
        Some("ApplicationName"),
        "OpenSound",
    )?;
    set_reg_sz(
        "Software\\OpenSound\\Capabilities",
        Some("ApplicationDescription"),
        "Lightweight native music player with macOS Tahoe Liquid Glass UI",
    )?;

    for ext in DEFAULT_AUDIO_EXTENSIONS {
        set_reg_sz(
            "Software\\Classes\\Applications\\OpenSound.exe\\SupportedTypes",
            Some(ext),
            "",
        )?;
        set_reg_sz(
            &format!("Software\\Classes\\{ext}\\OpenWithProgids"),
            Some("OpenSound.Audio"),
            "",
        )?;
        set_reg_sz(
            "Software\\OpenSound\\Capabilities\\FileAssociations",
            Some(ext),
            "OpenSound.Audio",
        )?;
    }

    set_reg_sz(
        "Software\\RegisteredApplications",
        Some("OpenSound"),
        "Software\\OpenSound\\Capabilities",
    )?;

    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }

    // Open Windows Default Apps page so the user can assign OpenSound in 1 click
    let _ = open::that("ms-settings:defaultapps");
    Ok("Registered OpenSound for audio files — pick OpenSound in Default Apps.".into())
}

#[cfg(not(windows))]
pub fn register_as_default_audio_player() -> Result<String, String> {
    Err("Windows default-app registration is only available on Windows.".into())
}

#[cfg(windows)]
mod win_tray {
    use super::TrayAction;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::sync::{Mutex, OnceLock};
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC,
        ReleaseDC, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
    };
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
        LoadIconW, PostMessageW, SetForegroundWindow, ShowWindow, TrackPopupMenu, HICON, ICONINFO,
        IDI_APPLICATION, MF_SEPARATOR, MF_STRING, SW_HIDE, SW_RESTORE, TPM_BOTTOMALIGN,
        TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, WM_APP, WM_CONTEXTMENU, WM_LBUTTONDBLCLK,
        WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP,
    };

    pub const WM_TRAY_CALLBACK: u32 = WM_APP + 42;
    const TRAY_UID: u32 = 0x4F53_0001;

    const CMD_SHOW: u32 = 1001;
    const CMD_PLAY_PAUSE: u32 = 1002;
    const CMD_NEXT: u32 = 1003;
    const CMD_PREV: u32 = 1004;
    const CMD_QUIT: u32 = 1005;

    static TRAY_ACTIONS: OnceLock<Mutex<Vec<TrayAction>>> = OnceLock::new();
    static DIRECT_HANDLER: OnceLock<Mutex<Option<Box<dyn Fn(TrayAction) + Send + 'static>>>> =
        OnceLock::new();

    fn actions_queue() -> &'static Mutex<Vec<TrayAction>> {
        TRAY_ACTIONS.get_or_init(|| Mutex::new(Vec::new()))
    }

    fn direct_handler_lock() -> &'static Mutex<Option<Box<dyn Fn(TrayAction) + Send + 'static>>> {
        DIRECT_HANDLER.get_or_init(|| Mutex::new(None))
    }

    /// Installs a background callback invoked immediately from the Win32 WndProc for tray
    /// playback commands so Play/Pause/Next/Previous work even while OpenSound is hidden!
    pub fn set_direct_action_handler(f: impl Fn(TrayAction) + Send + 'static) {
        if let Ok(mut g) = direct_handler_lock().lock() {
            *g = Some(Box::new(f));
        }
    }

    pub fn push_action(act: TrayAction) {
        if let Ok(g) = direct_handler_lock().lock() {
            if let Some(ref f) = *g {
                f(act);
            }
        }
        if let Ok(mut q) = actions_queue().lock() {
            q.push(act);
        }
    }

    pub fn drain_tray_actions() -> Vec<TrayAction> {
        actions_queue()
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }

    pub fn hide_window_to_tray(hwnd_raw: isize) {
        if hwnd_raw == 0 {
            return;
        }
        unsafe {
            let _ = ShowWindow(HWND(hwnd_raw as *mut c_void), SW_HIDE);
        }
    }

    pub fn restore_window_from_tray(hwnd_raw: isize) {
        if hwnd_raw == 0 {
            return;
        }
        unsafe {
            let hwnd = HWND(hwnd_raw as *mut c_void);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    /// Called by `glass.rs` `frameless_wndproc` when `WM_TRAY_CALLBACK` arrives.
    pub unsafe fn handle_tray_wndproc_message(hwnd: HWND, lparam_low: u32) {
        match lparam_low {
            WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
                push_action(TrayAction::Restore);
            }
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                let Ok(hmenu) = CreatePopupMenu() else {
                    return;
                };
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_SHOW as usize, w!("Show OpenSound"));
                let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_PLAY_PAUSE as usize, w!("Play / Pause"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_NEXT as usize, w!("Next Track"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_PREV as usize, w!("Previous Track"));
                let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_QUIT as usize, w!("Quit"));

                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = SetForegroundWindow(hwnd);
                let chosen = TrackPopupMenu(
                    hmenu,
                    TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
                    pt.x,
                    pt.y,
                    0,
                    hwnd,
                    None,
                );
                let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
                let _ = DestroyMenu(hmenu);

                match chosen.0 as u32 {
                    CMD_SHOW => {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                        let _ = SetForegroundWindow(hwnd);
                        push_action(TrayAction::Restore);
                    }
                    CMD_PLAY_PAUSE => push_action(TrayAction::TogglePlay),
                    CMD_NEXT => push_action(TrayAction::Next),
                    CMD_PREV => push_action(TrayAction::Prev),
                    CMD_QUIT => {
                        // Restore briefly or wake loop so eframe receives clean shutdown
                        push_action(TrayAction::Quit);
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Generates a crisp 32×32 macOS Tahoe blue squircle icon with a white eighth-note glyph.
    unsafe fn create_tahoe_tray_icon() -> Option<HICON> {
        const S: i32 = 32;
        let screen_dc = GetDC(HWND::default());
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.0.is_null() {
            if !screen_dc.0.is_null() {
                let _ = ReleaseDC(HWND::default(), screen_dc);
            }
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: S,
                biHeight: -S, // top-down BGRA
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(hbm_color) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        else {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(hbm_color);
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return None;
        }

        let buf = std::slice::from_raw_parts_mut(bits as *mut u8, (S * S * 4) as usize);
        let half = (S as f32) * 0.5;
        let r_lim = 13.5f32;
        for y in 0..S {
            for x in 0..S {
                let fx = x as f32 + 0.5 - half;
                let fy = y as f32 + 0.5 - half;
                // Apple-style superellipse squircle (n = 4.5)
                let d = ((fx.abs() / r_lim).powf(4.5) + (fy.abs() / r_lim).powf(4.5)).powf(1.0 / 4.5);
                let cov = ((1.0 - d) * 14.0 + 0.5).clamp(0.0, 1.0);
                let o = ((y * S + x) * 4) as usize;
                if cov <= 0.01 {
                    buf[o] = 0;
                    buf[o + 1] = 0;
                    buf[o + 2] = 0;
                    buf[o + 3] = 0;
                    continue;
                }
                // Luminous Tahoe Blue vertical gradient (#2A9DFF -> #0066E5)
                let gy = (y as f32 / S as f32).clamp(0.0, 1.0);
                let mut r = 42.0 * (1.0 - gy) + 0.0 * gy;
                let mut g = 157.0 * (1.0 - gy) + 102.0 * gy;
                let mut b = 255.0 * (1.0 - gy) + 230.0 * gy;

                // Subtle specular top rim
                if d > 0.88 && fy < 0.0 {
                    r = (r + 55.0).min(255.0);
                    g = (g + 55.0).min(255.0);
                    b = (b + 55.0).min(255.0);
                }

                // Crisp white beamed eighth-note silhouette inside
                let ux = x as f32 + 0.5;
                let uy = y as f32 + 0.5;
                let note1 = ((ux - 11.2) / 3.1).powi(2) + ((uy - 21.8) / 2.4).powi(2) <= 1.0;
                let note2 = ((ux - 20.5) / 3.1).powi(2) + ((uy - 19.6) / 2.4).powi(2) <= 1.0;
                let stem1 = ux >= 12.6 && ux <= 14.6 && uy >= 10.2 && uy <= 21.5;
                let stem2 = ux >= 21.8 && ux <= 23.8 && uy >= 8.2 && uy <= 19.5;
                // Slanted top beam connecting stems
                let beam_top = 10.4 - (ux - 12.6) * (2.2 / 11.2);
                let beam = ux >= 12.6 && ux <= 23.8 && uy >= beam_top && uy <= beam_top + 3.2;

                if note1 || note2 || stem1 || stem2 || beam {
                    r = 255.0;
                    g = 255.0;
                    b = 255.0;
                }

                let a = (cov * 255.0).round() as u8;
                buf[o] = (b * cov).round() as u8;
                buf[o + 1] = (g * cov).round() as u8;
                buf[o + 2] = (r * cov).round() as u8;
                buf[o + 3] = a;
            }
        }

        let mask_bits = vec![0u8; (S * S / 8) as usize];
        let hbm_mask: HBITMAP = CreateBitmap(S, S, 1, 1, Some(mask_bits.as_ptr() as *const c_void));
        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&ii).ok();
        let _ = DeleteObject(hbm_color);
        if !hbm_mask.0.is_null() {
            let _ = DeleteObject(hbm_mask);
        }
        let _ = DeleteDC(mem_dc);
        if !screen_dc.0.is_null() {
            let _ = ReleaseDC(HWND::default(), screen_dc);
        }
        icon
    }

    pub struct TrayController {
        hwnd_raw: isize,
        hicon: HICON,
        owns_icon: bool,
        active: bool,
        last_tip: String,
    }

    impl TrayController {
        pub fn new() -> Self {
            Self {
                hwnd_raw: 0,
                hicon: HICON::default(),
                owns_icon: false,
                active: false,
                last_tip: String::new(),
            }
        }

        pub fn ensure_installed(&mut self, hwnd_raw: isize) {
            if self.active || hwnd_raw == 0 {
                return;
            }
            unsafe {
                let (hicon, owns) = match create_tahoe_tray_icon() {
                    Some(ic) => (ic, true),
                    None => (
                        LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
                        false,
                    ),
                };
                let mut nid = NOTIFYICONDATAW {
                    cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: HWND(hwnd_raw as *mut c_void),
                    uID: TRAY_UID,
                    uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                    uCallbackMessage: WM_TRAY_CALLBACK,
                    hIcon: hicon,
                    ..Default::default()
                };
                write_tip(&mut nid.szTip, "OpenSound");
                if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                    self.hwnd_raw = hwnd_raw;
                    self.hicon = hicon;
                    self.owns_icon = owns;
                    self.active = true;
                    self.last_tip = "OpenSound".to_string();
                } else if owns && !hicon.0.is_null() {
                    let _ = DestroyIcon(hicon);
                }
            }
        }

        pub fn update_tooltip(&mut self, tip: &str) {
            if !self.active || self.hwnd_raw == 0 || self.last_tip == tip {
                return;
            }
            self.last_tip = tip.to_string();
            unsafe {
                let mut nid = NOTIFYICONDATAW {
                    cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: HWND(self.hwnd_raw as *mut c_void),
                    uID: TRAY_UID,
                    uFlags: NIF_TIP,
                    ..Default::default()
                };
                write_tip(&mut nid.szTip, tip);
                let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
            }
        }

        pub fn remove(&mut self) {
            if !self.active {
                return;
            }
            unsafe {
                let nid = NOTIFYICONDATAW {
                    cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: HWND(self.hwnd_raw as *mut c_void),
                    uID: TRAY_UID,
                    ..Default::default()
                };
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                if self.owns_icon && !self.hicon.0.is_null() {
                    let _ = DestroyIcon(self.hicon);
                }
            }
            self.hicon = HICON::default();
            self.owns_icon = false;
            self.active = false;
        }
    }

    impl Drop for TrayController {
        fn drop(&mut self) {
            self.remove();
        }
    }

    fn write_tip(dst: &mut [u16; 128], text: &str) {
        dst.fill(0);
        for (i, ch) in text.encode_utf16().take(127).enumerate() {
            dst[i] = ch;
        }
    }
}

#[cfg(windows)]
pub use win_tray::{
    drain_tray_actions, handle_tray_wndproc_message, hide_window_to_tray, restore_window_from_tray,
    set_direct_action_handler, TrayController, WM_TRAY_CALLBACK,
};

#[cfg(not(windows))]
pub struct TrayController;
#[cfg(not(windows))]
impl TrayController {
    pub fn new() -> Self {
        Self
    }
    pub fn ensure_installed(&mut self, _hwnd_raw: isize) {}
    pub fn update_tooltip(&mut self, _tip: &str) {}
    pub fn remove(&mut self) {}
}
#[cfg(not(windows))]
pub fn drain_tray_actions() -> Vec<TrayAction> {
    Vec::new()
}
#[cfg(not(windows))]
pub fn set_direct_action_handler(_f: impl Fn(TrayAction) + Send + 'static) {}
#[cfg(not(windows))]
pub fn hide_window_to_tray(_hwnd_raw: isize) {}
#[cfg(not(windows))]
pub fn restore_window_from_tray(_hwnd_raw: isize) {}

/// Formats a clean tray tooltip string (`"OpenSound — Track Name"`).
pub fn format_tray_tooltip(path: Option<&Path>, playing: bool) -> String {
    match path.and_then(|p| p.file_stem()).and_then(|s| s.to_str()) {
        Some(stem) if !stem.is_empty() => {
            if playing {
                format!("OpenSound — ▶ {stem}")
            } else {
                format!("OpenSound — {stem}")
            }
        }
        _ => "OpenSound".to_string(),
    }
}
