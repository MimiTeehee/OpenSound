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

/// Location of OpenSound's self-contained tool installer script (`%APPDATA%\OpenSound\install_tools.ps1`).
pub fn installer_script_path() -> PathBuf {
    crate::config::app_data_dir().join("install_tools.ps1")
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

/// Returns an augmented `PATH` value with `%APPDATA%\OpenSound\bin`, Scoop shims, and WinGet
/// Links included so child tools (`ffmpeg`, `yt-dlp`, `spotdl`) are found reliably even when
/// OpenSound was launched by a daemon with an older inherited `PATH`.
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
    if let Some(home) = dirs::home_dir() {
        let scoop = home.join("scoop").join("shims");
        if scoop.is_dir() && !dirs_vec.contains(&scoop) {
            dirs_vec.push(scoop);
        }
    }
    if let Some(local) = dirs::data_local_dir() {
        let winget = local.join("Microsoft").join("WinGet").join("Links");
        if winget.is_dir() && !dirs_vec.contains(&winget) {
            dirs_vec.push(winget);
        }
    }
    std::env::join_paths(dirs_vec).unwrap_or_else(|_| bin_dir.into_os_string())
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
    pub fn ps_arg(self) -> &'static str {
        match self {
            Self::AllMissing => "All",
            Self::Ffmpeg => "FFmpeg",
            Self::YtDlp => "YtDlp",
            Self::SpotDl => "SpotDl",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::AllMissing => "Missing Tools",
            Self::Ffmpeg => "FFmpeg",
            Self::YtDlp => "yt-dlp",
            Self::SpotDl => "spotDL",
        }
    }
}

/// Win32 `CREATE_NEW_CONSOLE` flag used when launching a visible PowerShell fallback window.
pub const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
/// Win32 `CREATE_NO_WINDOW` flag (used only for silent background probes, NEVER for the visible installer!).
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Checks if an executable exists on the current `PATH` without spawning any child process.
pub fn find_executable_in_path(exe_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalLaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    pub creation_flags: u32,
    pub uses_wt: bool,
}

/// Builds the command specification to launch `install_tools.ps1` inside a REAL visible terminal window.
/// Prefers Windows Terminal (`wt.exe -w new <pwsh|powershell> -NoExit ...`), falling back to
/// `pwsh.exe` or `powershell.exe` with `CREATE_NEW_CONSOLE` (`0x0000_0010`) — NEVER `CREATE_NO_WINDOW`!
pub fn build_terminal_installer_spec(
    script_path: &Path,
    target: InstallToolTarget,
    done_file: &Path,
    pid_file: &Path,
    has_wt: bool,
    has_pwsh: bool,
) -> TerminalLaunchSpec {
    let shell = if has_pwsh {
        "pwsh.exe"
    } else {
        "powershell.exe"
    };
    let script_str = script_path.to_string_lossy().into_owned();
    let done_str = done_file.to_string_lossy().into_owned();
    let pid_str = pid_file.to_string_lossy().into_owned();

    if has_wt {
        TerminalLaunchSpec {
            program: "wt.exe".to_string(),
            args: vec![
                "-w".into(),
                "new".into(),
                shell.into(),
                "-NoExit".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-File".into(),
                script_str,
                "-Target".into(),
                target.ps_arg().into(),
                "-DoneFile".into(),
                done_str,
                "-PidFile".into(),
                pid_str,
            ],
            creation_flags: 0,
            uses_wt: true,
        }
    } else {
        TerminalLaunchSpec {
            program: shell.to_string(),
            args: vec![
                "-NoExit".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-File".into(),
                script_str,
                "-Target".into(),
                target.ps_arg().into(),
                "-DoneFile".into(),
                done_str,
                "-PidFile".into(),
                pid_str,
            ],
            creation_flags: CREATE_NEW_CONSOLE,
            uses_wt: false,
        }
    }
}

#[cfg(windows)]
fn is_pid_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 {
        return false;
    }
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut exit_code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut exit_code).is_ok();
        let _ = CloseHandle(handle);
        ok && exit_code == STILL_ACTIVE.0 as u32
    }
}

#[cfg(not(windows))]
fn is_pid_alive(_pid: u32) -> bool {
    false
}

/// Generates OpenSound's self-contained PowerShell installer script (`install_tools.ps1`).
/// Prefers `winget` (`Gyan.FFmpeg`, `yt-dlp.yt-dlp`), falls back to `scoop`, `pip install -U spotdl`,
/// or direct official GitHub release downloads into `bin_dir` (`%APPDATA%\OpenSound\bin`).
pub fn generate_installer_script(bin_dir: &Path) -> String {
    let bin_str = bin_dir.display().to_string().replace('\'', "''");
    format!(
        r#"param(
    [ValidateSet("All", "FFmpeg", "YtDlp", "SpotDl")]
    [string]$Target = "All",
    [string]$DoneFile = "",
    [string]$PidFile = ""
)

$ErrorActionPreference = "Continue"
$ProgressPreference = "SilentlyContinue"
$BinDir = '{bin_str}'
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null
$env:PATH = "$BinDir;$env:PATH"

if ($PidFile) {{
    try {{ Set-Content -Path $PidFile -Value "$PID" -Force }} catch {{}}
}}

function Mark-Done {{
    if ($DoneFile) {{
        try {{ Set-Content -Path $DoneFile -Value "done" -Force }} catch {{}}
    }}
}}

function Test-Tool([string]$Name) {{
    if (Test-Path (Join-Path $BinDir "$Name.exe")) {{ return $true }}
    return [bool](Get-Command $Name -ErrorAction SilentlyContinue)
}}

function Refresh-ProcessPath {{
    $machine = [Environment]::GetEnvironmentVariable("Path", "Machine")
    $user = [Environment]::GetEnvironmentVariable("Path", "User")
    $env:PATH = "$BinDir;$user;$machine"
}}

function Install-FFmpeg {{
    if (Test-Tool "ffmpeg") {{
        Write-Host "[FFmpeg] Already installed." -ForegroundColor Green
        return
    }}
    Write-Host ""
    Write-Host "=== Installing FFmpeg ===" -ForegroundColor Cyan
    if (Get-Command winget -ErrorAction SilentlyContinue) {{
        Write-Host "Running: winget install --id Gyan.FFmpeg -e"
        & winget install --id Gyan.FFmpeg -e --accept-source-agreements --accept-package-agreements
        Refresh-ProcessPath
        if (Test-Tool "ffmpeg") {{
            Write-Host "[FFmpeg] Installed via winget." -ForegroundColor Green
            return
        }}
    }}
    if (Get-Command scoop -ErrorAction SilentlyContinue) {{
        Write-Host "Running: scoop install ffmpeg"
        & scoop install ffmpeg
        Refresh-ProcessPath
        if (Test-Tool "ffmpeg") {{
            Write-Host "[FFmpeg] Installed via scoop." -ForegroundColor Green
            return
        }}
    }}
    Write-Host "Downloading official FFmpeg release to $BinDir..."
    try {{
        $zip = Join-Path $env:TEMP "opensound_ffmpeg.zip"
        $ext = Join-Path $env:TEMP "opensound_ffmpeg_extract"
        $url = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip"
        Invoke-WebRequest -Uri $url -OutFile $zip -UseBasicParsing
        if (Test-Path $ext) {{ Remove-Item -Recurse -Force $ext }}
        Write-Host "Extracting ffmpeg.exe and ffprobe.exe..."
        Expand-Archive -Path $zip -DestinationPath $ext -Force
        Get-ChildItem -Path $ext -Recurse -Filter "ffmpeg.exe" | Select-Object -First 1 | ForEach-Object {{
            Copy-Item $_.FullName -Destination (Join-Path $BinDir "ffmpeg.exe") -Force
        }}
        Get-ChildItem -Path $ext -Recurse -Filter "ffprobe.exe" | Select-Object -First 1 | ForEach-Object {{
            Copy-Item $_.FullName -Destination (Join-Path $BinDir "ffprobe.exe") -Force
        }}
        Remove-Item -Force $zip -ErrorAction SilentlyContinue
        Remove-Item -Recurse -Force $ext -ErrorAction SilentlyContinue
        Write-Host "[FFmpeg] Installed to $BinDir." -ForegroundColor Green
    }} catch {{
        Write-Host "[FFmpeg] Download failed: $_" -ForegroundColor Red
    }}
}}

function Install-YtDlp {{
    if (Test-Tool "yt-dlp") {{
        Write-Host "[yt-dlp] Already installed." -ForegroundColor Green
        return
    }}
    Write-Host ""
    Write-Host "=== Installing yt-dlp ===" -ForegroundColor Cyan
    if (Get-Command winget -ErrorAction SilentlyContinue) {{
        Write-Host "Running: winget install --id yt-dlp.yt-dlp -e"
        & winget install --id yt-dlp.yt-dlp -e --accept-source-agreements --accept-package-agreements
        Refresh-ProcessPath
        if (Test-Tool "yt-dlp") {{
            Write-Host "[yt-dlp] Installed via winget." -ForegroundColor Green
            return
        }}
    }}
    if (Get-Command scoop -ErrorAction SilentlyContinue) {{
        Write-Host "Running: scoop install yt-dlp"
        & scoop install yt-dlp
        Refresh-ProcessPath
        if (Test-Tool "yt-dlp") {{
            Write-Host "[yt-dlp] Installed via scoop." -ForegroundColor Green
            return
        }}
    }}
    Write-Host "Downloading yt-dlp.exe to $BinDir..."
    try {{
        $dst = Join-Path $BinDir "yt-dlp.exe"
        Invoke-WebRequest -Uri "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe" -OutFile $dst -UseBasicParsing
        Write-Host "[yt-dlp] Downloaded to $dst." -ForegroundColor Green
    }} catch {{
        Write-Host "[yt-dlp] Download failed: $_" -ForegroundColor Red
    }}
}}

function Install-SpotDl {{
    if (Test-Tool "spotdl") {{
        Write-Host "[spotDL] Already installed." -ForegroundColor Green
        return
    }}
    Write-Host ""
    Write-Host "=== Installing spotDL ===" -ForegroundColor Cyan
    if (Get-Command pip -ErrorAction SilentlyContinue) {{
        Write-Host "Running: pip install -U spotdl"
        & pip install -U spotdl
        Refresh-ProcessPath
        if (Test-Tool "spotdl") {{
            Write-Host "[spotDL] Installed via pip." -ForegroundColor Green
            return
        }}
    }} elseif (Get-Command py -ErrorAction SilentlyContinue) {{
        Write-Host "Running: py -m pip install -U spotdl"
        & py -m pip install -U spotdl
        Refresh-ProcessPath
        if (Test-Tool "spotdl") {{
            Write-Host "[spotDL] Installed via py -m pip." -ForegroundColor Green
            return
        }}
    }} elseif (Get-Command python -ErrorAction SilentlyContinue) {{
        Write-Host "Running: python -m pip install -U spotdl"
        & python -m pip install -U spotdl
        Refresh-ProcessPath
        if (Test-Tool "spotdl") {{
            Write-Host "[spotDL] Installed via python -m pip." -ForegroundColor Green
            return
        }}
    }}
    Write-Host "Downloading spotDL GitHub release to $BinDir..."
    try {{
        $rel = Invoke-RestMethod -Uri "https://api.github.com/repos/spotDL/spotify-downloader/releases/latest" -UseBasicParsing
        $asset = $rel.assets | Where-Object {{ $_.name -like "*win32.exe" -or $_.name -like "*win64.exe" -or $_.name -like "*.exe" }} | Select-Object -First 1
        if ($asset) {{
            $dst = Join-Path $BinDir "spotdl.exe"
            Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $dst -UseBasicParsing
            Write-Host "[spotDL] Downloaded to $dst." -ForegroundColor Green
            return
        }}
    }} catch {{
        Write-Host "[spotDL] GitHub download failed: $_" -ForegroundColor Red
    }}
    Write-Host "[spotDL] Install Python 3 and run 'pip install -U spotdl' if still missing." -ForegroundColor Yellow
}}

Write-Host "OpenSound Tool Installer (Target: $Target)" -ForegroundColor White
Write-Host "Install directory: $BinDir" -ForegroundColor DarkGray
try {{
    switch ($Target) {{
        "FFmpeg" {{ Install-FFmpeg }}
        "YtDlp"  {{ Install-YtDlp }}
        "SpotDl" {{ Install-SpotDl }}
        "All"    {{ Install-FFmpeg; Install-YtDlp; Install-SpotDl }}
    }}
}} finally {{
    Mark-Done
}}

Write-Host ""
Write-Host "Done — you can close this window." -ForegroundColor Green
Read-Host "Press Enter to close"
"#
    )
}

#[derive(Debug, Clone, Default)]
pub struct InstallUiSnapshot {
    pub active: bool,
    pub target_label: String,
    pub status_line: String,
    pub logs: Vec<String>,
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

    pub fn start_install(&self, target: InstallToolTarget, ctx: &eframe::egui::Context) -> bool {
        if self
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }
        let data_dir = crate::config::app_data_dir();
        let bin_dir = opensound_bin_dir();
        let script_path = installer_script_path();
        let done_path = data_dir.join("install_tools.done");
        let pid_path = data_dir.join("install_tools.pid");
        let _ = std::fs::create_dir_all(&data_dir);
        let _ = std::fs::create_dir_all(&bin_dir);
        let _ = std::fs::remove_file(&done_path);
        let _ = std::fs::remove_file(&pid_path);

        let script_body = generate_installer_script(&bin_dir);
        if let Err(e) = std::fs::write(&script_path, script_body) {
            if let Ok(mut s) = self.snap.lock() {
                s.status_line = format!("Installer error: {e}");
            }
            self.running.store(false, Ordering::SeqCst);
            return false;
        }

        if let Ok(mut s) = self.snap.lock() {
            s.active = true;
            s.target_label = target.label().to_string();
            s.status_line = format!("Installing {} in terminal…", target.label());
            s.logs.clear();
        }
        ctx.request_repaint();

        let snap_arc = Arc::clone(&self.snap);
        let running_arc = Arc::clone(&self.running);
        let gen_arc = Arc::clone(&self.completed_gen);
        let ctx = ctx.clone();

        thread::Builder::new()
            .name("opensound-tool-installer".into())
            .spawn(move || {
                #[cfg(windows)]
                use std::os::windows::process::CommandExt;

                let has_wt = find_executable_in_path("wt.exe").is_some();
                let has_pwsh = find_executable_in_path("pwsh.exe").is_some();
                let primary_spec = build_terminal_installer_spec(
                    &script_path,
                    target,
                    &done_path,
                    &pid_path,
                    has_wt,
                    has_pwsh,
                );

                let spawn_spec = |spec: &TerminalLaunchSpec| -> std::io::Result<Child> {
                    let mut cmd = Command::new(&spec.program);
                    cmd.args(&spec.args);
                    // NEVER pipe stdio or pass CREATE_NO_WINDOW — keep the terminal visible & live!
                    #[cfg(windows)]
                    if spec.creation_flags != 0 {
                        debug_assert_ne!(spec.creation_flags, CREATE_NO_WINDOW);
                        cmd.creation_flags(spec.creation_flags);
                    }
                    cmd.spawn()
                };

                let launched: Result<(Child, bool), std::io::Error> = match spawn_spec(&primary_spec)
                {
                    Ok(child) => Ok((child, primary_spec.uses_wt)),
                    Err(_) if primary_spec.uses_wt => {
                        let fallback = build_terminal_installer_spec(
                            &script_path,
                            target,
                            &done_path,
                            &pid_path,
                            false,
                            has_pwsh,
                        );
                        spawn_spec(&fallback).map(|c| (c, false))
                    }
                    Err(e) => Err(e),
                };

                match launched {
                    Ok((mut child, uses_wt)) => {
                        let start = std::time::Instant::now();
                        let max_wait = std::time::Duration::from_secs(15 * 60);
                        let mut tracked_pid: Option<u32> = None;

                        loop {
                            if done_path.is_file() {
                                break;
                            }
                            if start.elapsed() > max_wait {
                                break;
                            }
                            if !uses_wt {
                                if let Ok(Some(_)) = child.try_wait() {
                                    break;
                                }
                            } else {
                                // `wt.exe` hands off to Windows Terminal and exits immediately;
                                // track the script's PowerShell PID so closing the tab early also ends cleanly.
                                let _ = child.try_wait();
                                if tracked_pid.is_none() {
                                    if let Ok(raw) = std::fs::read_to_string(&pid_path) {
                                        tracked_pid = raw.trim().parse::<u32>().ok();
                                    }
                                }
                                if let Some(pid) = tracked_pid {
                                    if !is_pid_alive(pid) {
                                        break;
                                    }
                                } else if start.elapsed() > std::time::Duration::from_secs(20) {
                                    break;
                                }
                            }
                            thread::sleep(std::time::Duration::from_millis(350));
                        }
                    }
                    Err(e) => {
                        if let Ok(mut s) = snap_arc.lock() {
                            s.status_line = format!("Could not open terminal: {e}");
                        }
                    }
                }

                let _ = std::fs::remove_file(&done_path);
                let _ = std::fs::remove_file(&pid_path);

                if let Ok(mut s) = snap_arc.lock() {
                    s.active = false;
                    s.status_line.clear();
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
            c.current_dir(&job.output_dir);
            ("spotDL".to_string(), c)
        }
        _ => {
            let bin = resolve_tool_bin(&cfg.ytdlp_path, "yt-dlp");
            let mut c = Command::new(bin);
            c.args(build_ytdlp_args(job));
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
    fn installer_script_generator_contains_winget_scoop_pip_and_portable_fallbacks() {
        let bin = Path::new(r"C:\Users\Test\AppData\Roaming\OpenSound\bin");
        let ps1 = generate_installer_script(bin);
        assert!(ps1.contains("Gyan.FFmpeg"));
        assert!(ps1.contains("yt-dlp.yt-dlp"));
        assert!(ps1.contains("winget install"));
        assert!(ps1.contains("scoop install ffmpeg"));
        assert!(ps1.contains("scoop install yt-dlp"));
        assert!(ps1.contains("pip install -U spotdl"));
        assert!(ps1.contains("yt-dlp/releases/latest/download/yt-dlp.exe"));
        assert!(ps1.contains(r"OpenSound\bin"));
        assert!(ps1.contains("Done — you can close this window."));
        assert!(ps1.contains("Read-Host"));
        assert!(ps1.contains("$DoneFile"));
    }

    #[test]
    fn terminal_installer_spec_prefers_wt_and_never_uses_create_no_window() {
        let script = Path::new(r"C:\Users\Test\AppData\Roaming\OpenSound\install_tools.ps1");
        let done = Path::new(r"C:\Users\Test\AppData\Roaming\OpenSound\install_tools.done");
        let pid = Path::new(r"C:\Users\Test\AppData\Roaming\OpenSound\install_tools.pid");

        let wt_pwsh = build_terminal_installer_spec(
            script,
            InstallToolTarget::AllMissing,
            done,
            pid,
            true,
            true,
        );
        assert_eq!(wt_pwsh.program, "wt.exe");
        assert!(wt_pwsh.uses_wt);
        assert!(wt_pwsh.args.contains(&"pwsh.exe".to_string()));
        assert!(wt_pwsh.args.contains(&"-NoExit".to_string()));
        assert_ne!(wt_pwsh.creation_flags, CREATE_NO_WINDOW);

        let fb_ps = build_terminal_installer_spec(
            script,
            InstallToolTarget::Ffmpeg,
            done,
            pid,
            false,
            false,
        );
        assert_eq!(fb_ps.program, "powershell.exe");
        assert!(!fb_ps.uses_wt);
        assert!(fb_ps.args.contains(&"-NoExit".to_string()));
        assert!(fb_ps.args.contains(&"FFmpeg".to_string()));
        assert_eq!(fb_ps.creation_flags, CREATE_NEW_CONSOLE);
        assert_ne!(fb_ps.creation_flags, CREATE_NO_WINDOW);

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
