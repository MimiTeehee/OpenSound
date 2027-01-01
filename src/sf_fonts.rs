//! Direct per-user Apple SF Pro font installer (downloaded from GitHub with user consent).

use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const SF_PRO_REPO_URL: &str = "https://github.com/barracudagouda/San-Francisco-Pro-Fonts";
pub const SF_PRO_RAW_BASE: &str =
    "https://raw.githubusercontent.com/barracudagouda/San-Francisco-Pro-Fonts/master";
pub const SF_PRO_FILES: &[&str] = &[
    "SF-Pro-Text-Regular.otf",
    "SF-Pro-Text-Medium.otf",
    "SF-Pro-Text-Semibold.otf",
    "SF-Pro-Text-Bold.otf",
    "SF-Pro-Display-Regular.otf",
    "SF-Pro-Display-Semibold.otf",
    "SF-Pro-Display-Bold.otf",
    "SF-Pro-Rounded-Regular.otf",
    "SF-Pro.ttf",
];

#[derive(Clone, Default)]
pub struct SfFontProgress {
    pub running: bool,
    pub done: usize,
    pub total: usize,
    pub current_file: String,
    pub status: Option<(String, bool)>,
    pub needs_reload: bool,
}

#[derive(Clone, Default)]
pub struct SfFontInstaller {
    inner: Arc<Mutex<SfFontProgress>>,
}

impl SfFontInstaller {
    pub fn snapshot(&self) -> SfFontProgress {
        self.inner.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn take_needs_reload(&self) -> bool {
        if let Ok(mut g) = self.inner.lock() {
            if g.needs_reload {
                g.needs_reload = false;
                return true;
            }
        }
        false
    }

    pub fn start(&self, ctx: &egui::Context) {
        if let Ok(mut g) = self.inner.lock() {
            if g.running {
                return;
            }
            g.running = true;
            g.done = 0;
            g.total = SF_PRO_FILES.len();
            g.current_file.clear();
            g.status = None;
            g.needs_reload = false;
        }
        ctx.request_repaint();

        let state = Arc::clone(&self.inner);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("opensound-sf-fonts".into())
            .spawn(move || {
                let res = install_sf_pro_pack(&state, &ctx);
                if let Ok(mut g) = state.lock() {
                    g.running = false;
                    g.done = SF_PRO_FILES.len();
                    g.current_file.clear();
                    match res {
                        Ok(n) => {
                            g.status =
                                Some((format!("Installed {n} Apple SF Pro font file(s)."), false));
                            g.needs_reload = true;
                        }
                        Err(e) => {
                            g.status = Some((format!("SF Pro download failed: {e}"), true));
                        }
                    }
                }
                ctx.request_repaint();
            })
            .ok();
    }
}

pub fn is_sf_pro_installed() -> bool {
    let mut dirs_to_check = Vec::new();
    if let Some(local) = dirs::data_local_dir() {
        dirs_to_check.push(local.join("Microsoft").join("Windows").join("Fonts"));
    }
    let win_fonts = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("Fonts");
    dirs_to_check.push(win_fonts);

    let candidates = [
        "SF-Pro-Text-Regular.otf",
        "SF-Pro.ttf",
        "SF-Pro-Display-Regular.otf",
        "SF-Pro-Rounded-Regular.otf",
    ];
    for dir in dirs_to_check {
        for name in candidates {
            if dir.join(name).is_file() {
                return true;
            }
        }
    }
    false
}

pub fn raw_font_url(file_name: &str) -> String {
    format!("{SF_PRO_RAW_BASE}/{file_name}")
}

pub fn is_valid_font_header(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && matches!(
            &bytes[..4],
            [0x00, 0x01, 0x00, 0x00] | b"OTTO" | b"true" | b"ttcf"
        )
}

fn is_valid_font_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.len() < 4096 {
        return false;
    }
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut hdr = [0u8; 4];
    use std::io::Read;
    f.read_exact(&mut hdr).is_ok() && is_valid_font_header(&hdr)
}

fn install_sf_pro_pack(
    state: &Arc<Mutex<SfFontProgress>>,
    ctx: &egui::Context,
) -> Result<usize, String> {
    let fonts_dir = dirs::data_local_dir()
        .map(|d| d.join("Microsoft").join("Windows").join("Fonts"))
        .ok_or_else(|| "LOCALAPPDATA not found".to_string())?;
    std::fs::create_dir_all(&fonts_dir).map_err(|e| format!("Fonts dir: {e}"))?;

    let temp_dir = std::env::temp_dir().join(format!("opensound_sfpro_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp_dir);
    std::fs::create_dir_all(&temp_dir).map_err(|e| format!("Temp dir: {e}"))?;

    let mut installed = 0usize;
    let mut last_err = String::new();

    for (idx, fname) in SF_PRO_FILES.iter().enumerate() {
        if let Ok(mut g) = state.lock() {
            g.done = idx;
            g.current_file = (*fname).to_string();
        }
        ctx.request_repaint();

        let url = raw_font_url(fname);
        let tmp = temp_dir.join(fname);
        match download_font_http(&url, &tmp) {
            Ok(()) if is_valid_font_file(&tmp) => {
                let dst = fonts_dir.join(fname);
                if let Err(copy_err) = std::fs::copy(&tmp, &dst) {
                    if !is_valid_font_file(&dst) {
                        last_err = format!("Copy {fname}: {copy_err}");
                        continue;
                    }
                }
                register_user_font(fname, &dst);
                installed += 1;
            }
            Ok(()) => {
                last_err = format!("{fname}: invalid font header");
            }
            Err(e) => {
                last_err = e;
            }
        }
    }

    let _ = std::fs::remove_dir_all(&temp_dir);
    if installed == 0 {
        Err(if last_err.is_empty() {
            "Failed to download Apple SF Pro fonts.".to_string()
        } else {
            last_err
        })
    } else {
        broadcast_font_change();
        Ok(installed)
    }
}

fn download_font_http(url: &str, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::remove_file(dst);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let curl_out = std::process::Command::new("curl.exe")
            .args([
                "-fsSL",
                "--retry",
                "2",
                "--retry-delay",
                "1",
                "--connect-timeout",
                "15",
                "--max-time",
                "120",
                "-A",
                "OpenSound/0.7",
                "-o",
            ])
            .arg(dst)
            .arg(url)
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        if let Ok(out) = curl_out {
            if out.status.success() && dst.is_file() {
                return Ok(());
            }
        }

        let url_esc = url.replace('\'', "''");
        let dst_esc = dst.to_string_lossy().replace('\'', "''");
        let ps = format!(
            "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; \
             [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; \
             Invoke-WebRequest -Uri '{url_esc}' -OutFile '{dst_esc}' -UseBasicParsing -TimeoutSec 120"
        );
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("PowerShell failed: {e}"))?;
        if out.status.success() && dst.is_file() {
            Ok(())
        } else {
            Err(format!("HTTP download failed for {url}"))
        }
    }

    #[cfg(not(windows))]
    {
        let _ = (url, dst);
        Err("Font installation is only supported on Windows.".to_string())
    }
}

fn register_user_font(file_name: &str, full_path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::{w, PCWSTR};
        use windows::Win32::Graphics::Gdi::AddFontResourceW;
        use windows::Win32::System::Registry::{
            RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
            REG_OPTION_NON_VOLATILE, REG_SZ,
        };

        let path_str = full_path.to_string_lossy().to_string();
        let path_w: Vec<u16> = std::ffi::OsStr::new(&path_str)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        unsafe {
            let _ = AddFontResourceW(PCWSTR(path_w.as_ptr()));
            let mut hkey = HKEY::default();
            if RegCreateKeyExW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows NT\\CurrentVersion\\Fonts"),
                0,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut hkey,
                None,
            )
            .is_ok()
            {
                let stem = Path::new(file_name)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| file_name.to_string());
                let kind_tag = if Path::new(file_name)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("otf"))
                {
                    "OpenType"
                } else {
                    "TrueType"
                };
                let val_name = format!("{stem} ({kind_tag})");
                let mut name_w: Vec<u16> = val_name.encode_utf16().collect();
                name_w.push(0);
                let bytes = std::slice::from_raw_parts(
                    path_w.as_ptr() as *const u8,
                    path_w.len() * 2,
                );
                let _ = RegSetValueExW(hkey, PCWSTR(name_w.as_ptr()), 0, REG_SZ, Some(bytes));
                let _ = RegCloseKey(hkey);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (file_name, full_path);
    }
}

fn broadcast_font_change() {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            PostMessageW, HWND_BROADCAST, WM_FONTCHANGE,
        };
        unsafe {
            let _ = PostMessageW(HWND_BROADCAST, WM_FONTCHANGE, WPARAM(0), LPARAM(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_font_headers() {
        assert!(is_valid_font_header(b"OTTO\x00\x01"));
        assert!(is_valid_font_header(&[0x00, 0x01, 0x00, 0x00]));
        assert!(is_valid_font_header(b"true"));
        assert!(is_valid_font_header(b"ttcf"));
        assert!(!is_valid_font_header(b"<!DO"));
        assert!(!is_valid_font_header(b"OT"));
    }

    #[test]
    fn builds_raw_url_from_barracudagouda_repo() {
        assert_eq!(
            raw_font_url("SF-Pro-Text-Regular.otf"),
            "https://raw.githubusercontent.com/barracudagouda/San-Francisco-Pro-Fonts/master/SF-Pro-Text-Regular.otf"
        );
    }
}
