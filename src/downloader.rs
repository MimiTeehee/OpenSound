//! Integrated `yt-dlp` & `spotdl` direct download manager with automatic URL routing,
//! bulletproof playlist support (`--yes-playlist`, `--ignore-errors`, playlist subfolder templates,
//! item X of Y progress), live progress parsing, cancellation, and automatic library refresh.

use crate::config::{DownloadFormat, DownloaderConfig, PlaylistMode};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadEngine {
    Auto,
    YtDlp,
    SpotDl,
}

impl DownloadEngine {
    pub const ALL: &'static [Self] = &[Self::Auto, Self::YtDlp, Self::SpotDl];
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::YtDlp => "yt-dlp",
            Self::SpotDl => "spotDL",
        }
    }
}

/// Automatically routes Spotify URLs (`open.spotify.com` / `spotify:`) to `spotdl`,
/// and YouTube / SoundCloud / Bandcamp / direct media URLs to `yt-dlp`.
pub fn resolve_engine(url: &str, choice: DownloadEngine) -> DownloadEngine {
    if choice != DownloadEngine::Auto {
        return choice;
    }
    let lc = url.trim().to_ascii_lowercase();
    if lc.contains("open.spotify.com") || lc.starts_with("spotify:") {
        DownloadEngine::SpotDl
    } else {
        DownloadEngine::YtDlp
    }
}

/// Detects whether a URL points to a playlist/album/set (YouTube `?list=`, `/playlist`, SoundCloud `/sets/`, Bandcamp `/album/`).
pub fn is_playlist_url(url: &str) -> bool {
    let lc = url.trim().to_ascii_lowercase();
    lc.contains("list=")
        || lc.contains("/playlist")
        || lc.contains("/sets/")
        || lc.contains("/album/")
        || lc.contains("spotify:playlist:")
        || lc.contains("spotify:album:")
}

/// Extracts percentage `[0.0..=1.0]` from `yt-dlp` (`[download]  42.8% of ...`) or `spotdl` lines.
pub fn parse_progress_fraction(line: &str) -> Option<f32> {
    let idx = line.find('%')?;
    let prefix = &line[..idx];
    let num_str: String = prefix
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let pct: f32 = num_str.parse().ok()?;
    (0.0..=100.0).contains(&pct).then_some(pct / 100.0)
}

/// Parses `yt-dlp` playlist progress lines such as:
/// - `[download] Downloading item 3 of 18`
/// - `[download] Downloading video 3 of 18`
pub fn parse_playlist_item(line: &str) -> Option<(u32, u32)> {
    let lc = line.to_ascii_lowercase();
    let pos = lc
        .find("downloading item ")
        .map(|i| i + "downloading item ".len())
        .or_else(|| {
            lc.find("downloading video ")
                .map(|i| i + "downloading video ".len())
        })?;
    let tail = line[pos..].trim();
    let mut parts = tail.split_whitespace();
    let cur: u32 = parts.next()?.parse().ok()?;
    let of_kw = parts.next()?;
    if !of_kw.eq_ignore_ascii_case("of") {
        return None;
    }
    let total_raw = parts.next()?;
    let total_digits: String = total_raw
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let total: u32 = total_digits.parse().ok()?;
    (cur >= 1 && total >= cur).then_some((cur, total))
}

#[derive(Debug, Clone, Default)]
pub struct ToolStatus {
    pub ytdlp_ok: bool,
    pub spotdl_ok: bool,
    pub ffmpeg_ok: bool,
}

impl ToolStatus {
    pub fn all_ok(&self) -> bool {
        self.ytdlp_ok && self.spotdl_ok && self.ffmpeg_ok
    }

    pub fn any_missing(&self) -> bool {
        !self.all_ok()
    }
}

/// Directory `%APPDATA%\OpenSound\bin` where the built-in tool installer drops portable binaries.
pub fn opensound_bin_dir() -> PathBuf {
    crate::config::app_data_dir().join("bin")
}

/// Resolves a configured tool command name/path, checking:
/// 1. Explicit existing file path in `configured`
/// 2. Portable binary inside `%APPDATA%\OpenSound\bin\<default_name>.exe` (or nested `ffmpeg\bin\`)
/// 3. Configured command name (or `default_name`) on system `PATH`
pub fn resolve_tool_bin(configured: &str, default_name: &str) -> String {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        let p = Path::new(trimmed);
        if p.is_file() {
            return trimmed.to_string();
        }
    }
    let bin_dir = opensound_bin_dir();
    let exe_name = if default_name.ends_with(".exe") {
        default_name.to_string()
    } else {
        format!("{default_name}.exe")
    };
    let direct = bin_dir.join(&exe_name);
    if direct.is_file() {
        return direct.to_string_lossy().into_owned();
    }
    let nested = bin_dir.join("ffmpeg").join("bin").join(&exe_name);
    if nested.is_file() {
        return nested.to_string_lossy().into_owned();
    }
    if trimmed.is_empty() {
        default_name.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Returns the proper version probe flag for each CLI tool (`ffmpeg` requires single-dash `-version`!).
pub fn tool_version_flag(tool_name: &str) -> &'static str {
    let lc = tool_name.to_ascii_lowercase();
    if lc.contains("ffmpeg") || lc.contains("ffprobe") {
        "-version"
    } else {
        "--version"
    }
}

/// Checks live Windows Registry `HKCU\Environment\Path` and `HKLM\...\Environment\Path`
/// alongside `%APPDATA%\OpenSound\bin`, current process `PATH`, Scoop shims, WinGet Links,
/// and common Python `Scripts` directories so tools installed via the built-in installer or
/// external package managers are always discovered immediately without restarting.
pub fn merge_path_dirs_dedup(candidates: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for dir in candidates {
        let s = dir.to_string_lossy();
        let norm = s.trim().trim_matches('"').trim_end_matches(['\\', '/']);
        if norm.is_empty() {
            continue;
        }
        if !out.iter().any(|existing| {
            existing
                .to_string_lossy()
                .trim_end_matches(['\\', '/'])
                .eq_ignore_ascii_case(norm)
        }) {
            out.push(PathBuf::from(norm));
        }
    }
    out
}

/// Expands `%VAR%` placeholders using the current process environment (no extra Win32 feature crate).
pub fn expand_env_vars(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let name = &after[..end];
            if !name.is_empty() {
                if let Ok(val) = std::env::var(name) {
                    out.push_str(&val);
                    rest = &after[end + 1..];
                    continue;
                }
            }
            out.push('%');
            out.push_str(name);
            out.push('%');
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            return out;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(windows)]
fn read_registry_path(root: windows::Win32::System::Registry::HKEY, subkey: &str) -> Option<String> {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, KEY_READ, REG_EXPAND_SZ, REG_SZ,
        REG_VALUE_TYPE,
    };
    unsafe {
        let mut hkey = HKEY::default();
        let sub_w = HSTRING::from(subkey);
        if RegOpenKeyExW(root, &sub_w, 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let val_name = HSTRING::from("Path");
        let mut ty = REG_VALUE_TYPE(0);
        let mut byte_len: u32 = 0;
        let q1 = RegQueryValueExW(
            hkey,
            &val_name,
            None,
            Some(&mut ty),
            None,
            Some(&mut byte_len),
        );
        if q1.is_err() || byte_len == 0 || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
            let _ = RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u8; byte_len as usize + 2];
        let q2 = RegQueryValueExW(
            hkey,
            &val_name,
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut byte_len),
        );
        let _ = RegCloseKey(hkey);
        if q2.is_err() {
            return None;
        }
        let u16_slice: Vec<u16> = buf[..byte_len as usize]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let end = u16_slice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(u16_slice.len());
        Some(String::from_utf16_lossy(&u16_slice[..end]))
    }
}

#[cfg(windows)]
fn persist_dir_to_user_path(dir: &Path) {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
        KEY_WRITE, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };

    let target = dir.to_string_lossy();
    let target_norm = target.trim().trim_end_matches(['\\', '/']);
    if target_norm.is_empty() {
        return;
    }

    let current_raw = read_registry_path(HKEY_CURRENT_USER, "Environment").unwrap_or_default();
    let already_present = current_raw
        .split(';')
        .map(|s| s.trim().trim_matches('"').trim_end_matches(['\\', '/']))
        .any(|s| {
            s.eq_ignore_ascii_case(target_norm)
                || expand_env_vars(s)
                    .trim_end_matches(['\\', '/'])
                    .eq_ignore_ascii_case(target_norm)
        });
    if already_present {
        return;
    }

    let updated = if current_raw.trim().is_empty() {
        target_norm.to_string()
    } else {
        format!("{};{target_norm}", current_raw.trim_end_matches(';'))
    };

    unsafe {
        let mut hkey = HKEY::default();
        let sub_w = HSTRING::from("Environment");
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &sub_w,
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
        .is_err()
        {
            return;
        }
        let val_name = HSTRING::from("Path");
        let wide: Vec<u16> = updated.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes =
            std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
        let _ = RegSetValueExW(hkey, &val_name, 0, REG_EXPAND_SZ, Some(bytes));
        let _ = RegCloseKey(hkey);

        let env_w = HSTRING::from("Environment");
        let mut _res = 0usize;
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(env_w.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            1000,
            Some(&mut _res),
        );
    }
}

#[cfg(not(windows))]
fn persist_dir_to_user_path(_dir: &Path) {}

fn discover_python_scripts_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut roots = Vec::new();
    if let Some(cfg) = dirs::config_dir() {
        roots.push(cfg.join("Python"));
    }
    if let Some(local) = dirs::data_local_dir() {
        roots.push(local.join("Programs").join("Python"));
    }
    for root in roots {
        if let Ok(entries) = std::fs::read_dir(root) {
            for ent in entries.flatten() {
                let scripts = ent.path().join("Scripts");
                if scripts.is_dir() {
                    out.push(scripts);
                }
            }
        }
    }
    out
}

/// Returns an augmented `PATH` value with `%APPDATA%\OpenSound\bin`, live Registry User/Machine
/// `PATH`, Scoop shims, WinGet Links, and Python `Scripts` directories merged & deduplicated.
pub fn path_env_with_bin_dir() -> std::ffi::OsString {
    let bin_dir = opensound_bin_dir();
    let mut dirs_vec = vec![bin_dir.clone()];
    let nested = bin_dir.join("ffmpeg").join("bin");
    if nested.is_dir() {
        dirs_vec.push(nested);
    }
    if let Some(cur) = std::env::var_os("PATH") {
        dirs_vec.extend(std::env::split_paths(&cur));
    }
    #[cfg(windows)]
    {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
        if let Some(user_p) = read_registry_path(HKEY_CURRENT_USER, "Environment") {
            let expanded = expand_env_vars(&user_p);
            dirs_vec.extend(std::env::split_paths(&expanded));
        }
        if let Some(sys_p) = read_registry_path(
            HKEY_LOCAL_MACHINE,
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        ) {
            let expanded = expand_env_vars(&sys_p);
            dirs_vec.extend(std::env::split_paths(&expanded));
        }
    }
    if let Some(home) = dirs::home_dir() {
        let scoop = home.join("scoop").join("shims");
        if scoop.is_dir() {
            dirs_vec.push(scoop);
        }
    }
    if let Some(local) = dirs::data_local_dir() {
        let winget = local.join("Microsoft").join("WinGet").join("Links");
        if winget.is_dir() {
            dirs_vec.push(winget);
        }
    }
    dirs_vec.extend(discover_python_scripts_dirs());
    let dedup = merge_path_dirs_dedup(dirs_vec);
    std::env::join_paths(dedup).unwrap_or_else(|_| bin_dir.into_os_string())
}

fn check_cmd(cmd: &str, version_flag: &str) -> bool {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;

    let mut c = Command::new(cmd);
    c.arg(version_flag)
        .env("PATH", path_env_with_bin_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    c.creation_flags(0x0800_0000);
    c.status().is_ok_and(|s| s.success())
}

pub fn probe_tools(cfg: &DownloaderConfig) -> ToolStatus {
    let ytdlp = resolve_tool_bin(&cfg.ytdlp_path, "yt-dlp");
    let spotdl = resolve_tool_bin(&cfg.spotdl_path, "spotdl");
    let ffmpeg = resolve_tool_bin(&cfg.ffmpeg_path, "ffmpeg");
    ToolStatus {
        ytdlp_ok: check_cmd(&ytdlp, tool_version_flag("yt-dlp")),
        spotdl_ok: check_cmd(&spotdl, tool_version_flag("spotdl")),
        ffmpeg_ok: check_cmd(&ffmpeg, tool_version_flag("ffmpeg")),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallToolTarget {
    AllMissing,
    Ffmpeg,
    YtDlp,
    SpotDl,
}

impl InstallToolTarget {
    pub fn label(self) -> &'static str {
        match self {
            Self::AllMissing => "Missing Tools",
            Self::Ffmpeg => "FFmpeg",
            Self::YtDlp => "yt-dlp",
            Self::SpotDl => "spotDL",
        }
    }
}

/// Returns the concrete list of individual tools to install for `target` given `status`.
pub fn targets_to_install(target: InstallToolTarget, status: &ToolStatus) -> Vec<InstallToolTarget> {
    match target {
        InstallToolTarget::Ffmpeg => vec![InstallToolTarget::Ffmpeg],
        InstallToolTarget::YtDlp => vec![InstallToolTarget::YtDlp],
        InstallToolTarget::SpotDl => vec![InstallToolTarget::SpotDl],
        InstallToolTarget::AllMissing => {
            let mut out = Vec::new();
            if !status.ffmpeg_ok {
                out.push(InstallToolTarget::Ffmpeg);
            }
            if !status.ytdlp_ok {
                out.push(InstallToolTarget::YtDlp);
            }
            if !status.spotdl_ok {
                out.push(InstallToolTarget::SpotDl);
            }
            out
        }
    }
}

/// Parses GitHub's `/repos/spotDL/spotify-downloader/releases/latest` JSON and picks the best
/// Windows `.exe` asset URL (`*win64.exe` -> `*win32.exe` -> any `*.exe`).
pub fn parse_spotdl_windows_exe_url(json_str: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(json_str).ok()?;
    let assets = val.get("assets")?.as_array()?;
    let mut best: Option<(i32, String)> = None;
    for asset in assets {
        let Some(name) = asset.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(url) = asset.get("browser_download_url").and_then(|v| v.as_str()) else {
            continue;
        };
        let lc = name.to_ascii_lowercase();
        if !lc.ends_with(".exe") || !url.starts_with("https://") {
            continue;
        }
        let score = if lc.contains("win64") {
            3
        } else if lc.contains("win32") {
            2
        } else {
            1
        };
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((score, url.to_string()));
        }
    }
    best.map(|(_, u)| u)
}

#[cfg(windows)]
fn winhttp_download_to_file(
    url: &str,
    dest_path: &Path,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<(), String> {
    use std::ffi::c_void;
    use std::io::Write;
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Networking::WinHttp::*;

    let (secure, host, port, path_q) = crate::metadata_lookup::parse_http_url(url)?;
    let part_path = dest_path.with_extension("part");
    if let Some(parent) = dest_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    unsafe {
        let session = WinHttpOpen(
            w!("OpenSound/1.0"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("WinHttpOpen failed".to_string());
        }
        let host_w = HSTRING::from(host);
        let conn = WinHttpConnect(session, PCWSTR(host_w.as_ptr()), port, 0);
        if conn.is_null() {
            let _ = WinHttpCloseHandle(session);
            return Err("WinHttpConnect failed".to_string());
        }
        let path_w = HSTRING::from(path_q);
        let flags = if secure {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let req = WinHttpOpenRequest(
            conn,
            w!("GET"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(conn);
            let _ = WinHttpCloseHandle(session);
            return Err("WinHttpOpenRequest failed".to_string());
        }

        let _ = WinHttpSetTimeouts(req, 15_000, 15_000, 30_000, 120_000);
        let headers = HSTRING::from("Accept: */*\r\n");
        let send_ok = WinHttpSendRequest(req, Some(headers.as_wide()), None, 0, 0, 0).is_ok();

        let res = if send_ok && WinHttpReceiveResponse(req, std::ptr::null_mut()).is_ok() {
            let mut status_code: u32 = 0;
            let mut status_len = std::mem::size_of::<u32>() as u32;
            let _ = WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status_code as *mut u32 as *mut c_void),
                &mut status_len,
                std::ptr::null_mut(),
            );
            if !(200..300).contains(&status_code) {
                Err(format!("Download returned HTTP {status_code}"))
            } else {
                let mut total_bytes: Option<u64> = None;
                let mut len_buf = [0u16; 64];
                let mut len_bytes = (len_buf.len() * 2) as u32;
                if WinHttpQueryHeaders(
                    req,
                    WINHTTP_QUERY_CONTENT_LENGTH,
                    PCWSTR::null(),
                    Some(len_buf.as_mut_ptr() as *mut c_void),
                    &mut len_bytes,
                    std::ptr::null_mut(),
                )
                .is_ok()
                {
                    let n = (len_bytes as usize / 2).min(len_buf.len());
                    let s = String::from_utf16_lossy(&len_buf[..n]);
                    if let Ok(parsed) = s.trim_matches('\0').trim().parse::<u64>() {
                        if parsed > 0 {
                            total_bytes = Some(parsed);
                        }
                    }
                }

                let mut file = std::fs::File::create(&part_path)
                    .map_err(|e| format!("Could not create temp file: {e}"))?;
                let mut downloaded: u64 = 0;
                let mut buf = vec![0u8; 64 * 1024];
                let mut write_err: Option<String> = None;

                loop {
                    let mut avail: u32 = 0;
                    if WinHttpQueryDataAvailable(req, &mut avail).is_err() || avail == 0 {
                        break;
                    }
                    let mut remaining = avail as usize;
                    while remaining > 0 {
                        let to_read = remaining.min(buf.len()) as u32;
                        let mut read_n: u32 = 0;
                        if WinHttpReadData(
                            req,
                            buf.as_mut_ptr() as *mut c_void,
                            to_read,
                            &mut read_n,
                        )
                        .is_err()
                            || read_n == 0
                        {
                            break;
                        }
                        if let Err(e) = file.write_all(&buf[..read_n as usize]) {
                            write_err = Some(format!("Disk write failed: {e}"));
                            break;
                        }
                        downloaded += read_n as u64;
                        remaining = remaining.saturating_sub(read_n as usize);
                        on_progress(downloaded, total_bytes);
                    }
                    if write_err.is_some() {
                        break;
                    }
                }
                let _ = file.flush();
                drop(file);

                if let Some(e) = write_err {
                    let _ = std::fs::remove_file(&part_path);
                    Err(e)
                } else if downloaded < 65_536 {
                    let _ = std::fs::remove_file(&part_path);
                    Err(format!("Downloaded file too small ({downloaded} bytes)"))
                } else {
                    if dest_path.exists() {
                        let _ = std::fs::remove_file(dest_path);
                    }
                    std::fs::rename(&part_path, dest_path)
                        .map_err(|e| format!("Failed to finalize download: {e}"))
                }
            }
        } else {
            Err("Network download request failed".to_string())
        };

        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(conn);
        let _ = WinHttpCloseHandle(session);
        res
    }
}

#[cfg(not(windows))]
fn winhttp_download_to_file(
    _url: &str,
    _dest_path: &Path,
    _on_progress: impl FnMut(u64, Option<u64>),
) -> Result<(), String> {
    Err("Built-in tool installer requires Windows WinHTTP".to_string())
}

#[cfg(windows)]
fn winhttp_get_json_ua(url: &str) -> Result<String, String> {
    use std::ffi::c_void;
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Networking::WinHttp::*;

    let (secure, host, port, path_q) = crate::metadata_lookup::parse_http_url(url)?;
    unsafe {
        let session = WinHttpOpen(
            w!("OpenSound/1.0"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("WinHttpOpen failed".to_string());
        }
        let host_w = HSTRING::from(host);
        let conn = WinHttpConnect(session, PCWSTR(host_w.as_ptr()), port, 0);
        if conn.is_null() {
            let _ = WinHttpCloseHandle(session);
            return Err("WinHttpConnect failed".to_string());
        }
        let path_w = HSTRING::from(path_q);
        let flags = if secure {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let req = WinHttpOpenRequest(
            conn,
            w!("GET"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(conn);
            let _ = WinHttpCloseHandle(session);
            return Err("WinHttpOpenRequest failed".to_string());
        }
        let _ = WinHttpSetTimeouts(req, 10_000, 10_000, 15_000, 20_000);
        let headers = HSTRING::from("Accept: application/vnd.github+json\r\n");
        let send_ok = WinHttpSendRequest(req, Some(headers.as_wide()), None, 0, 0, 0).is_ok();
        let res = if send_ok && WinHttpReceiveResponse(req, std::ptr::null_mut()).is_ok() {
            let mut status_code: u32 = 0;
            let mut status_len = std::mem::size_of::<u32>() as u32;
            let _ = WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status_code as *mut u32 as *mut c_void),
                &mut status_len,
                std::ptr::null_mut(),
            );
            if !(200..300).contains(&status_code) {
                Err(format!("GitHub API returned HTTP {status_code}"))
            } else {
                let mut out = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    let mut avail: u32 = 0;
                    if WinHttpQueryDataAvailable(req, &mut avail).is_err() || avail == 0 {
                        break;
                    }
                    let to_read = (avail as usize).min(buf.len()) as u32;
                    let mut read_n: u32 = 0;
                    if WinHttpReadData(req, buf.as_mut_ptr() as *mut c_void, to_read, &mut read_n)
                        .is_err()
                        || read_n == 0
                    {
                        break;
                    }
                    if out.len() + read_n as usize > 4 * 1024 * 1024 {
                        break;
                    }
                    out.extend_from_slice(&buf[..read_n as usize]);
                }
                String::from_utf8(out).map_err(|_| "Invalid UTF-8 from GitHub API".to_string())
            }
        } else {
            Err("GitHub API request failed".to_string())
        };
        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(conn);
        let _ = WinHttpCloseHandle(session);
        res
    }
}

#[cfg(not(windows))]
fn winhttp_get_json_ua(_url: &str) -> Result<String, String> {
    Err("Built-in tool installer requires Windows WinHTTP".to_string())
}

fn find_file_recursive(dir: &Path, filename_ci: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            if let Some(found) = find_file_recursive(&p, filename_ci) {
                return Some(found);
            }
        } else if p
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(filename_ci))
        {
            return Some(p);
        }
    }
    None
}

#[cfg(windows)]
fn extract_zip_with_tar(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let _ = std::fs::remove_dir_all(dest_dir);
    std::fs::create_dir_all(dest_dir).map_err(|e| format!("Could not create extract dir: {e}"))?;
    let tar_exe = Path::new(r"C:\Windows\System32\tar.exe");
    let prog = if tar_exe.is_file() {
        tar_exe.to_string_lossy().into_owned()
    } else {
        "tar.exe".to_string()
    };
    let status = Command::new(prog)
        .args([
            "-xf",
            &zip_path.to_string_lossy(),
            "-C",
            &dest_dir.to_string_lossy(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .status()
        .map_err(|e| format!("Could not run tar.exe: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Failed to extract FFmpeg archive".to_string())
    }
}

#[cfg(not(windows))]
fn extract_zip_with_tar(_zip_path: &Path, _dest_dir: &Path) -> Result<(), String> {
    Err("FFmpeg zip extraction requires Windows".to_string())
}

fn format_dl_progress(label: &str, downloaded: u64, total: Option<u64>) -> (f32, String) {
    let mb_dl = downloaded as f64 / (1024.0 * 1024.0);
    if let Some(tot) = total.filter(|&t| t > 0) {
        let frac = (downloaded as f32 / tot as f32).clamp(0.0, 1.0);
        let mb_tot = tot as f64 / (1024.0 * 1024.0);
        (
            frac,
            format!("Downloading {label} {:.0}% ({mb_dl:.1} / {mb_tot:.1} MB)…", frac * 100.0),
        )
    } else {
        (0.35, format!("Downloading {label} ({mb_dl:.1} MB)…"))
    }
}

fn install_single_tool_native(
    tool: InstallToolTarget,
    bin_dir: &Path,
    idx: usize,
    total_tools: usize,
    snap: &Arc<Mutex<InstallUiSnapshot>>,
    ctx: &eframe::egui::Context,
) -> Result<(), String> {
    let step_base = idx as f32 / total_tools.max(1) as f32;
    let step_span = 1.0 / total_tools.max(1) as f32;
    let update = |local_frac: f32, line: String| {
        if let Ok(mut s) = snap.lock() {
            s.progress = (step_base + local_frac.clamp(0.0, 1.0) * step_span).clamp(0.0, 1.0);
            s.status_line = line;
        }
        ctx.request_repaint();
    };

    match tool {
        InstallToolTarget::YtDlp => {
            update(0.02, "Downloading yt-dlp…".to_string());
            let dst = bin_dir.join("yt-dlp.exe");
            winhttp_download_to_file(
                "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe",
                &dst,
                |dl, tot| {
                    let (f, msg) = format_dl_progress("yt-dlp", dl, tot);
                    update(f, msg);
                },
            )?;
            update(1.0, "Installed yt-dlp.".to_string());
            Ok(())
        }
        InstallToolTarget::Ffmpeg => {
            let zip_path = bin_dir.join("_ffmpeg_download.zip");
            let ext_dir = bin_dir.join("_ffmpeg_extract");
            let urls = [
                "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip",
                "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip",
            ];
            let mut last_err = String::new();
            let mut dl_ok = false;
            for url in urls {
                update(0.02, "Downloading FFmpeg…".to_string());
                match winhttp_download_to_file(url, &zip_path, |dl, tot| {
                    let (f, msg) = format_dl_progress("FFmpeg", dl, tot);
                    update(f * 0.85, msg);
                }) {
                    Ok(()) => {
                        dl_ok = true;
                        break;
                    }
                    Err(e) => {
                        last_err = e;
                    }
                }
            }
            if !dl_ok {
                return Err(format!("FFmpeg download failed: {last_err}"));
            }
            update(0.88, "Extracting FFmpeg…".to_string());
            let extract_res = extract_zip_with_tar(&zip_path, &ext_dir);
            if let Err(e) = extract_res {
                let _ = std::fs::remove_file(&zip_path);
                let _ = std::fs::remove_dir_all(&ext_dir);
                return Err(e);
            }
            let ff_src = find_file_recursive(&ext_dir, "ffmpeg.exe");
            let fp_src = find_file_recursive(&ext_dir, "ffprobe.exe");
            if let Some(src) = ff_src {
                let dst = bin_dir.join("ffmpeg.exe");
                if dst.exists() {
                    let _ = std::fs::remove_file(&dst);
                }
                std::fs::copy(&src, &dst)
                    .map_err(|e| format!("Could not copy ffmpeg.exe: {e}"))?;
            } else {
                let _ = std::fs::remove_file(&zip_path);
                let _ = std::fs::remove_dir_all(&ext_dir);
                return Err("ffmpeg.exe was not found inside the archive".to_string());
            }
            if let Some(src) = fp_src {
                let dst = bin_dir.join("ffprobe.exe");
                if dst.exists() {
                    let _ = std::fs::remove_file(&dst);
                }
                let _ = std::fs::copy(&src, &dst);
            }
            let _ = std::fs::remove_file(&zip_path);
            let _ = std::fs::remove_dir_all(&ext_dir);
            update(1.0, "Installed FFmpeg.".to_string());
            Ok(())
        }
        InstallToolTarget::SpotDl => {
            update(0.02, "Finding latest spotDL release…".to_string());
            let json = winhttp_get_json_ua(
                "https://api.github.com/repos/spotDL/spotify-downloader/releases/latest",
            )?;
            let exe_url = parse_spotdl_windows_exe_url(&json)
                .ok_or_else(|| "No Windows spotDL binary found in latest release".to_string())?;
            let dst = bin_dir.join("spotdl.exe");
            winhttp_download_to_file(&exe_url, &dst, |dl, tot| {
                let (f, msg) = format_dl_progress("spotDL", dl, tot);
                update(f, msg);
            })?;
            update(1.0, "Installed spotDL.".to_string());
            Ok(())
        }
        InstallToolTarget::AllMissing => Ok(()),
    }
}

#[derive(Debug, Clone, Default)]
pub struct InstallUiSnapshot {
    pub active: bool,
    pub target_label: String,
    pub progress: f32,
    pub status_line: String,
    pub last_error: Option<String>,
    pub completed_gen: u64,
}

pub struct ToolInstaller {
    snap: Arc<Mutex<InstallUiSnapshot>>,
    running: Arc<AtomicBool>,
    completed_gen: Arc<AtomicU64>,
}

impl ToolInstaller {
    pub fn new() -> Self {
        Self {
            snap: Arc::new(Mutex::new(InstallUiSnapshot::default())),
            running: Arc::new(AtomicBool::new(false)),
            completed_gen: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn start_install(
        &self,
        target: InstallToolTarget,
        current_status: ToolStatus,
        ctx: &eframe::egui::Context,
    ) -> bool {
        if self
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }
        let bin_dir = opensound_bin_dir();
        if let Err(e) = std::fs::create_dir_all(&bin_dir) {
            if let Ok(mut s) = self.snap.lock() {
                s.last_error = Some(format!("Cannot create {}: {e}", bin_dir.display()));
                s.status_line = format!("Installer error: {e}");
            }
            self.running.store(false, Ordering::SeqCst);
            return false;
        }

        let plan = targets_to_install(target, &current_status);
        let plan = if plan.is_empty() {
            vec![
                InstallToolTarget::Ffmpeg,
                InstallToolTarget::YtDlp,
                InstallToolTarget::SpotDl,
            ]
        } else {
            plan
        };

        if let Ok(mut s) = self.snap.lock() {
            s.active = true;
            s.target_label = target.label().to_string();
            s.progress = 0.0;
            s.last_error = None;
            s.status_line = format!("Preparing {}…", target.label());
        }
        ctx.request_repaint();

        let snap_arc = Arc::clone(&self.snap);
        let running_arc = Arc::clone(&self.running);
        let gen_arc = Arc::clone(&self.completed_gen);
        let ctx = ctx.clone();

        thread::Builder::new()
            .name("opensound-tool-installer".into())
            .spawn(move || {
                let total = plan.len();
                let mut errors: Vec<String> = Vec::new();
                for (idx, tool) in plan.into_iter().enumerate() {
                    if let Err(e) =
                        install_single_tool_native(tool, &bin_dir, idx, total, &snap_arc, &ctx)
                    {
                        errors.push(format!("{}: {e}", tool.label()));
                    }
                }
                persist_dir_to_user_path(&bin_dir);

                if let Ok(mut s) = snap_arc.lock() {
                    s.active = false;
                    if errors.is_empty() {
                        s.progress = 1.0;
                        s.last_error = None;
                        s.status_line = "Installed successfully.".to_string();
                    } else {
                        let joined = errors.join(" · ");
                        s.last_error = Some(joined.clone());
                        s.status_line = joined;
                    }
                }
                gen_arc.fetch_add(1, Ordering::SeqCst);
                running_arc.store(false, Ordering::SeqCst);
                ctx.request_repaint();
            })
            .ok();
        true
    }

    pub fn snapshot(&self) -> InstallUiSnapshot {
        let mut s = self
            .snap
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        s.completed_gen = self.completed_gen.load(Ordering::Relaxed);
        s
    }
}

#[derive(Debug, Clone)]
pub struct DownloadJobRequest {
    pub url: String,
    pub engine: DownloadEngine,
    pub format: DownloadFormat,
    pub playlist_mode: PlaylistMode,
    pub output_dir: PathBuf,
    pub embed_metadata: bool,
    pub embed_thumbnail: bool,
}

/// Builds the full `yt-dlp` CLI argument vector (pure & unit-testable).
pub fn build_ytdlp_args(job: &DownloadJobRequest) -> Vec<String> {
    let want_playlist = match job.playlist_mode {
        PlaylistMode::Playlist => true,
        PlaylistMode::SingleTrack => false,
        PlaylistMode::Auto => is_playlist_url(&job.url),
    };

    let mut args: Vec<String> = vec!["--newline".into(), "--progress".into()];

    if want_playlist {
        args.extend([
            "--yes-playlist".into(),
            "--ignore-errors".into(),
            "--no-abort-on-error".into(),
            "--retries".into(),
            "3".into(),
            "--fragment-retries".into(),
            "3".into(),
            "--extractor-retries".into(),
            "3".into(),
        ]);
    } else {
        args.extend([
            "--no-playlist".into(),
            "--retries".into(),
            "3".into(),
            "--fragment-retries".into(),
            "3".into(),
        ]);
    }

    if job.format.is_video() {
        args.extend([
            "-f".into(),
            "bestvideo[ext=mp4]+bestaudio[ext=m4a]/best[ext=mp4]/best".into(),
            "--merge-output-format".into(),
            "mp4".into(),
        ]);
    } else {
        args.extend([
            "-x".into(),
            "--audio-format".into(),
            job.format.ytdlp_arg().into(),
            "--audio-quality".into(),
            "0".into(),
        ]);
    }

    let out_tpl = if want_playlist {
        job.output_dir
            .join("%(playlist_title)s")
            .join("%(playlist_index|00)02d - %(title)s.%(ext)s")
    } else {
        job.output_dir
            .join("%(artist,uploader)s - %(title)s.%(ext)s")
    };
    args.extend(["-o".into(), out_tpl.to_string_lossy().to_string()]);

    if job.embed_metadata {
        args.push("--embed-metadata".into());
    }
    if job.embed_thumbnail && !matches!(job.format, DownloadFormat::Wav | DownloadFormat::Ogg) {
        args.push("--embed-thumbnail".into());
    }

    args.push(job.url.trim().to_string());
    args
}

#[derive(Debug, Clone)]
pub struct DownloadUiSnapshot {
    pub active: bool,
    pub active_url: String,
    pub active_engine: String,
    pub progress: f32,
    pub playlist_item: Option<(u32, u32)>,
    pub status_line: String,
    pub logs: Vec<String>,
    pub queued_count: usize,
    pub completed_gen: u64,
    pub last_completed_dir: Option<PathBuf>,
}

impl DownloadUiSnapshot {
    pub fn progress_badge(&self) -> String {
        if let Some((cur, tot)) = self.playlist_item {
            format!("({cur}/{tot} · {:.0}%)", self.progress * 100.0)
        } else {
            format!("{:.0}%", self.progress * 100.0)
        }
    }
}

impl Default for DownloadUiSnapshot {
    fn default() -> Self {
        Self {
            active: false,
            active_url: String::new(),
            active_engine: String::new(),
            progress: 0.0,
            playlist_item: None,
            status_line: String::new(),
            logs: Vec::new(),
            queued_count: 0,
            completed_gen: 0,
            last_completed_dir: None,
        }
    }
}

struct SharedDl {
    snap: Mutex<DownloadUiSnapshot>,
    queue: Mutex<Vec<DownloadJobRequest>>,
    cancel_flag: AtomicBool,
    active_child: Mutex<Option<Child>>,
    completed_gen: AtomicU64,
}

pub struct DownloadManager {
    shared: Arc<SharedDl>,
    cfg: Arc<Mutex<DownloaderConfig>>,
    worker_running: Arc<AtomicBool>,
}

impl DownloadManager {
    pub fn new(cfg: DownloaderConfig) -> Self {
        Self {
            shared: Arc::new(SharedDl {
                snap: Mutex::new(DownloadUiSnapshot::default()),
                queue: Mutex::new(Vec::new()),
                cancel_flag: AtomicBool::new(false),
                active_child: Mutex::new(None),
                completed_gen: AtomicU64::new(0),
            }),
            cfg: Arc::new(Mutex::new(cfg)),
            worker_running: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn update_config(&self, cfg: DownloaderConfig) {
        if let Ok(mut g) = self.cfg.lock() {
            *g = cfg;
        }
    }

    pub fn enqueue(&self, jobs: Vec<DownloadJobRequest>, ctx: &eframe::egui::Context) {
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
            let cfg_arc = Arc::clone(&self.cfg);
            let running = Arc::clone(&self.worker_running);
            let ctx = ctx.clone();
            thread::Builder::new()
                .name("opensound-downloader".into())
                .spawn(move || {
                    run_queue_loop(shared, cfg_arc, ctx);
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

    pub fn snapshot(&self) -> DownloadUiSnapshot {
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

fn push_log(
    shared: &SharedDl,
    line: String,
    progress: Option<f32>,
    pl_item: Option<(u32, u32)>,
    ctx: &eframe::egui::Context,
) {
    if let Ok(mut s) = shared.snap.lock() {
        if let Some(item) = pl_item {
            s.playlist_item = Some(item);
        }
        if let Some(p) = progress {
            s.progress = p.clamp(0.0, 1.0);
        }
        if !line.trim().is_empty() {
            s.status_line = if let Some((cur, tot)) = s.playlist_item {
                format!("({cur}/{tot} · {:.0}%) {}", s.progress * 100.0, line.trim())
            } else {
                line.clone()
            };
            s.logs.push(line);
            if s.logs.len() > 250 {
                let excess = s.logs.len() - 250;
                s.logs.drain(..excess);
            }
        }
    }
    ctx.request_repaint();
}

fn build_command(job: &DownloadJobRequest, cfg: &DownloaderConfig) -> (String, Command) {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;

    let eff = resolve_engine(&job.url, job.engine);
    let _ = std::fs::create_dir_all(&job.output_dir);

    let (engine_name, mut cmd) = match eff {
        DownloadEngine::SpotDl => {
            let bin = resolve_tool_bin(&cfg.spotdl_path, "spotdl");
            let mut c = Command::new(bin);
            let is_pl = match job.playlist_mode {
                PlaylistMode::Playlist => true,
                PlaylistMode::SingleTrack => false,
                PlaylistMode::Auto => is_playlist_url(&job.url),
            };
            let out_tpl = if is_pl {
                job.output_dir
                    .join("{list-name}")
                    .join("{list-position} - {artists} - {title}.{output-ext}")
            } else {
                job.output_dir
                    .join("{artists} - {title}.{output-ext}")
            };
            c.args([
                "download",
                job.url.trim(),
                "--format",
                job.format.spotdl_arg(),
                "--output",
                &out_tpl.to_string_lossy(),
            ]);
            if job.format == DownloadFormat::Mp3 {
                c.args(["--bitrate", "320k"]);
            }
            let ff_bin = resolve_tool_bin(&cfg.ffmpeg_path, "ffmpeg");
            if Path::new(&ff_bin).is_file() {
                c.args(["--ffmpeg", &ff_bin]);
            }
            c.current_dir(&job.output_dir);
            ("spotDL".to_string(), c)
        }
        _ => {
            let bin = resolve_tool_bin(&cfg.ytdlp_path, "yt-dlp");
            let mut c = Command::new(bin);
            c.args(build_ytdlp_args(job));
            let ff_bin = resolve_tool_bin(&cfg.ffmpeg_path, "ffmpeg");
            if let Some(ff_parent) = Path::new(&ff_bin).is_file().then(|| Path::new(&ff_bin).parent()).flatten() {
                c.args(["--ffmpeg-location", &ff_parent.to_string_lossy()]);
            }
            ("yt-dlp".to_string(), c)
        }
    };

    cmd.env("PATH", path_env_with_bin_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    (engine_name, cmd)
}

fn run_queue_loop(
    shared: Arc<SharedDl>,
    cfg_arc: Arc<Mutex<DownloaderConfig>>,
    ctx: eframe::egui::Context,
) {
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
        let cfg = cfg_arc.lock().map(|g| g.clone()).unwrap_or_default();
        let (engine_name, mut cmd) = build_command(&next_job, &cfg);

        if let Ok(mut s) = shared.snap.lock() {
            s.active = true;
            s.active_url = next_job.url.clone();
            s.active_engine = engine_name.clone();
            s.progress = 0.02;
            s.playlist_item = None;
            s.status_line = format!("[{engine_name}] Starting {}…", next_job.url);
            s.logs.push(format!(
                "--- [{engine_name}] {} -> {} ---",
                next_job.url,
                next_job.output_dir.display()
            ));
        }
        ctx.request_repaint();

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
                            let p = parse_progress_fraction(&line);
                            let pl = parse_playlist_item(&line);
                            push_log(&err_shared, line, p, pl, &err_ctx);
                        }
                    })
                });

                if let Some(so) = stdout {
                    for line in BufReader::new(so).lines().map_while(Result::ok) {
                        let p = parse_progress_fraction(&line);
                        let pl = parse_playlist_item(&line);
                        push_log(&shared, line, p, pl, &ctx);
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
                    push_log(&shared, format!("[{engine_name}] Cancelled."), Some(0.0), None, &ctx);
                } else if exit_ok {
                    if let Ok(mut s) = shared.snap.lock() {
                        s.last_completed_dir = Some(next_job.output_dir.clone());
                    }
                    shared.completed_gen.fetch_add(1, Ordering::SeqCst);
                    push_log(
                        &shared,
                        format!("[{engine_name}] Download finished -> {}", next_job.output_dir.display()),
                        Some(1.0),
                        None,
                        &ctx,
                    );
                } else {
                    // With `--ignore-errors`, yt-dlp can still download 17/18 playlist items while returning non-zero;
                    // refresh the directory anyway so downloaded tracks appear immediately!
                    if let Ok(mut s) = shared.snap.lock() {
                        s.last_completed_dir = Some(next_job.output_dir.clone());
                    }
                    shared.completed_gen.fetch_add(1, Ordering::SeqCst);
                    push_log(
                        &shared,
                        format!("[{engine_name}] Finished with warnings/errors — see log above."),
                        Some(0.0),
                        None,
                        &ctx,
                    );
                }
            }
            Err(e) => {
                push_log(
                    &shared,
                    format!("[{engine_name}] Could not launch tool: {e}"),
                    Some(0.0),
                    None,
                    &ctx,
                );
            }
        }
    }

    if let Ok(mut s) = shared.snap.lock() {
        s.active = false;
        s.active_url.clear();
        s.playlist_item = None;
        s.queued_count = 0;
    }
    ctx.request_repaint();
}

/// Convenience helper for checking if a download output directory matches the currently displayed directory.
pub fn same_dir_ci(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches(['\\', '/']))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_routing_sends_spotify_to_spotdl_and_others_to_ytdlp() {
        assert_eq!(
            resolve_engine("https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT", DownloadEngine::Auto),
            DownloadEngine::SpotDl
        );
        assert_eq!(
            resolve_engine("spotify:playlist:12345", DownloadEngine::Auto),
            DownloadEngine::SpotDl
        );
        assert_eq!(
            resolve_engine("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PL123", DownloadEngine::Auto),
            DownloadEngine::YtDlp
        );
        assert!(is_playlist_url("https://www.youtube.com/watch?v=abc&list=PLxyz"));
        assert!(is_playlist_url("https://soundcloud.com/artist/sets/album"));
        assert!(!is_playlist_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ"));
    }

    #[test]
    fn ytdlp_playlist_builder_passes_yes_playlist_and_ignore_errors_vs_no_playlist() {
        let base_job = DownloadJobRequest {
            url: "https://www.youtube.com/watch?v=abc&list=PL123".into(),
            engine: DownloadEngine::YtDlp,
            format: DownloadFormat::Mp3,
            playlist_mode: PlaylistMode::Playlist,
            output_dir: PathBuf::from(r"C:\Music"),
            embed_metadata: true,
            embed_thumbnail: true,
        };
        let pl_args = build_ytdlp_args(&base_job);
        assert!(pl_args.contains(&"--yes-playlist".to_string()));
        assert!(pl_args.contains(&"--ignore-errors".to_string()));
        assert!(pl_args.contains(&"--no-abort-on-error".to_string()));
        assert!(pl_args.contains(&"--extractor-retries".to_string()));
        assert!(pl_args.iter().any(|a| a.contains("%(playlist_title)s")));

        let single_job = DownloadJobRequest {
            playlist_mode: PlaylistMode::SingleTrack,
            ..base_job
        };
        let single_args = build_ytdlp_args(&single_job);
        assert!(single_args.contains(&"--no-playlist".to_string()));
        assert!(!single_args.contains(&"--yes-playlist".to_string()));
        assert!(single_args.iter().any(|a| a.contains("%(artist,uploader)s - %(title)s")));
    }

    #[test]
    fn progress_and_playlist_item_parsers_handle_ytdlp_output() {
        assert!((parse_progress_fraction("[download]  47.2% of ~12.4MiB at 3.2MiB/s").unwrap() - 0.472).abs() < 1e-4);
        assert!((parse_progress_fraction("[download] 100% of 8.10MiB in 00:02").unwrap() - 1.0).abs() < 1e-4);
        assert_eq!(parse_playlist_item("[download] Downloading item 3 of 18"), Some((3, 18)));
        assert_eq!(parse_playlist_item("[download] Downloading video 7 of 24"), Some((7, 24)));
        assert!(parse_playlist_item("Converting audio...").is_none());
    }

    #[test]
    fn parse_spotdl_release_prefers_win64_then_win32_exe() {
        let json = r#"{
            "assets": [
                { "name": "spotdl-linux", "browser_download_url": "https://github.com/a/spotdl-linux" },
                { "name": "spotdl-4.6.0-win32.exe", "browser_download_url": "https://github.com/a/spotdl-4.6.0-win32.exe" },
                { "name": "spotdl-4.6.0-win64.exe", "browser_download_url": "https://github.com/a/spotdl-4.6.0-win64.exe" }
            ]
        }"#;
        assert_eq!(
            parse_spotdl_windows_exe_url(json).as_deref(),
            Some("https://github.com/a/spotdl-4.6.0-win64.exe")
        );
        let win32_only = r#"{
            "assets": [
                { "name": "spotdl-4.6.0-win32.exe", "browser_download_url": "https://github.com/a/spotdl-4.6.0-win32.exe" }
            ]
        }"#;
        assert_eq!(
            parse_spotdl_windows_exe_url(win32_only).as_deref(),
            Some("https://github.com/a/spotdl-4.6.0-win32.exe")
        );
        assert!(parse_spotdl_windows_exe_url(r#"{"assets":[]}"#).is_none());
    }

    #[test]
    fn merge_path_dirs_dedups_case_insensitively_and_preserves_order() {
        let merged = merge_path_dirs_dedup(vec![
            PathBuf::from(r"C:\App\bin\"),
            PathBuf::from(r"C:\Windows\System32"),
            PathBuf::from(r"c:\app\bin"),
            PathBuf::from(""),
            PathBuf::from(r"C:\Scoop\shims"),
        ]);
        assert_eq!(
            merged,
            vec![
                PathBuf::from(r"C:\App\bin"),
                PathBuf::from(r"C:\Windows\System32"),
                PathBuf::from(r"C:\Scoop\shims"),
            ]
        );
    }

    #[test]
    fn targets_to_install_selects_only_missing_for_all() {
        let st = ToolStatus {
            ytdlp_ok: true,
            spotdl_ok: false,
            ffmpeg_ok: false,
        };
        assert_eq!(
            targets_to_install(InstallToolTarget::AllMissing, &st),
            vec![InstallToolTarget::Ffmpeg, InstallToolTarget::SpotDl]
        );
        assert_eq!(
            targets_to_install(InstallToolTarget::YtDlp, &st),
            vec![InstallToolTarget::YtDlp]
        );
        assert!(DownloadUiSnapshot::default().status_line.is_empty());
    }

    #[test]
    fn tool_version_flag_uses_single_dash_for_ffmpeg() {
        assert_eq!(tool_version_flag("ffmpeg"), "-version");
        assert_eq!(tool_version_flag("C:\\scoop\\shims\\ffmpeg.exe"), "-version");
        assert_eq!(tool_version_flag("ffprobe"), "-version");
        assert_eq!(tool_version_flag("yt-dlp"), "--version");
        assert_eq!(tool_version_flag("spotdl"), "--version");
    }
}
