//! Native Windows Discord Rich Presence over local Named Pipes (`\\.\pipe\discord-ipc-0..9`).
//!
//! Zero extra crate dependencies: talks directly to Discord / Vesktop / Vencord / Canary / PTB
//! from a lightweight background thread with non-blocking `PeekNamedPipe` reads, automatic
//! reconnect, live `Listening` (`type: 2`) progress bars, clean pause/stop handling, and
//! cached async online album art URL resolution via `metadata_lookup`.

use crate::metadata_lookup;
use crate::tags::TrackTags;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Built-in verified public Discord Application ID ("Music") so Discord Rich Presence works
/// zero-config out of the box — just like MusicBee / Music Presence — with zero Developer Portal setup.
pub const DEFAULT_DISCORD_CLIENT_ID: &str = "1129859263741837373";

pub const OP_HANDSHAKE: u32 = 0;
pub const OP_FRAME: u32 = 1;
pub const OP_CLOSE: u32 = 2;
pub const OP_PING: u32 = 3;
pub const OP_PONG: u32 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcConfig {
    pub enabled: bool,
    pub client_id: String,
    pub show_when_paused: bool,
    pub fetch_cover_art: bool,
    pub only_tagged_tracks: bool,
    pub genius_api_token: String,
}

impl Default for RpcConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            client_id: String::new(),
            show_when_paused: true,
            fetch_cover_art: true,
            only_tagged_tracks: true,
            genius_api_token: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RpcTrackState {
    pub path: Option<PathBuf>,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// True iff the file's embedded metadata tags contain BOTH a non-empty Title and Artist.
    pub has_proper_tags: bool,
    pub playing: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
}

/// Returns `true` iff a track has proper embedded metadata tags (both Title and Artist non-empty).
#[inline]
pub fn has_proper_tags(title: &str, artist: &str) -> bool {
    !title.trim().is_empty() && !artist.trim().is_empty()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcConnectionStatus {
    Disabled,
    WaitingForDiscord,
    Connected { username: Option<String> },
    Error(String),
}

impl RpcConnectionStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Disabled => "Disabled".to_string(),
            Self::WaitingForDiscord => "Waiting for Discord…".to_string(),
            Self::Connected { username: Some(u) } if !u.is_empty() => {
                format!("Connected ({u})")
            }
            Self::Connected { .. } => "Connected to Discord".to_string(),
            Self::Error(msg) => format!("Discord error: {msg}"),
        }
    }
}

/// Resolves the active Discord Application ID: uses the built-in zero-config `"Music"` ID
/// whenever `custom_id` is blank, or the custom override if configured in `config.json`.
pub fn resolve_effective_client_id(custom_id: &str) -> &str {
    let trimmed = custom_id.trim();
    if trimmed.is_empty() {
        DEFAULT_DISCORD_CLIENT_ID
    } else {
        trimmed
    }
}

/// Validates a Discord Application Snowflake ID (17–22 ASCII digits).
pub fn is_valid_discord_client_id(id: &str) -> bool {
    let t = id.trim();
    (17..=22).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit())
}

/// Encodes a Discord IPC binary frame: `[u32 LE opcode][u32 LE payload_len][utf-8 json]`.
pub fn encode_ipc_frame(opcode: u32, payload: &str) -> Vec<u8> {
    let bytes = payload.as_bytes();
    let mut out = Vec::with_capacity(8 + bytes.len());
    out.extend_from_slice(&opcode.to_le_bytes());
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
    out
}

/// Decodes the 8-byte Discord IPC frame header into `(opcode, payload_len)`.
pub fn decode_ipc_header(hdr: &[u8; 8]) -> (u32, u32) {
    let op = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    (op, len)
}

/// Enforces Discord Rich Presence's strict `2..=128` character length constraint on text fields.
pub fn clamp_discord_text(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let char_count = trimmed.chars().count();
    if char_count < 2 {
        return Some(format!("{trimmed} "));
    }
    if char_count <= 128 {
        return Some(trimmed.to_string());
    }
    let mut out = String::with_capacity(128);
    for ch in trimmed.chars().take(125) {
        out.push(ch);
    }
    out.push_str("...");
    Some(out)
}

pub fn build_handshake_payload(client_id: &str) -> String {
    serde_json::json!({
        "v": 1,
        "client_id": client_id.trim(),
    })
    .to_string()
}

pub fn build_clear_activity_payload(pid: u32, nonce: u64) -> String {
    serde_json::json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": pid,
            "activity": serde_json::Value::Null,
        },
        "nonce": format!("os-{nonce}"),
    })
    .to_string()
}

/// Builds a Discord `SET_ACTIVITY` JSON payload (`type: 2` Listening + Unix-second timestamps
/// while playing, omitted while paused). Returns `None` when presence should be cleared
/// (including when `only_tagged_tracks` is true and the file lacks proper Title + Artist tags).
pub fn build_set_activity_payload(
    pid: u32,
    nonce: u64,
    now_unix_secs: i64,
    track: &RpcTrackState,
    cover_url: Option<&str>,
    show_when_paused: bool,
    only_tagged_tracks: bool,
) -> Option<String> {
    let path = track.path.as_ref()?;
    if only_tagged_tracks && !track.has_proper_tags {
        return None;
    }
    if !track.playing && !show_when_paused {
        return None;
    }

    let raw_title = if !track.title.trim().is_empty() {
        track.title.trim().to_string()
    } else {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Unknown Track")
            .trim()
            .to_string()
    };
    let details = clamp_discord_text(&raw_title)?;

    let artist = track.artist.trim();
    let album = track.album.trim();
    let raw_state = if track.playing {
        match (artist.is_empty(), album.is_empty()) {
            (false, false) => format!("{artist} — {album}"),
            (false, true) => artist.to_string(),
            (true, false) => album.to_string(),
            (true, true) => "OpenSound".to_string(),
        }
    } else if !artist.is_empty() {
        format!("Paused · {artist}")
    } else {
        "Paused".to_string()
    };
    let state = clamp_discord_text(&raw_state);

    let mut activity = serde_json::Map::new();
    // type: 2 = Listening, status_display_type: 2 = show track title ("Listening to <details>")
    activity.insert("type".to_string(), serde_json::json!(2));
    activity.insert("status_display_type".to_string(), serde_json::json!(2));
    activity.insert("details".to_string(), serde_json::json!(details));
    if let Some(st) = state {
        activity.insert("state".to_string(), serde_json::json!(st));
    }

    // Discord local IPC `SET_ACTIVITY` expects Unix epoch SECONDS (not ms!).
    // Omit timestamps while paused so the progress bar freezes instead of drifting forever.
    if track.playing && track.duration_secs > 1.0 && track.duration_secs.is_finite() {
        let pos = track.position_secs.clamp(0.0, track.duration_secs);
        let start = now_unix_secs.saturating_sub(pos.round() as i64);
        let dur_secs = (track.duration_secs.round() as i64).max(1);
        let end = start.saturating_add(dur_secs);
        activity.insert(
            "timestamps".to_string(),
            serde_json::json!({
                "start": start,
                "end": end,
            }),
        );
    }

    if let Some(url) = cover_url
        .map(str::trim)
        .filter(|u| metadata_lookup::is_valid_cover_url(u))
    {
        let mut assets = serde_json::Map::new();
        assets.insert("large_image".to_string(), serde_json::json!(url));
        let hover_text = if !album.is_empty() {
            clamp_discord_text(album)
        } else {
            clamp_discord_text(&raw_title)
        };
        if let Some(lt) = hover_text {
            assets.insert("large_text".to_string(), serde_json::json!(lt));
        }
        activity.insert("assets".to_string(), serde_json::Value::Object(assets));
    }

    Some(
        serde_json::json!({
            "cmd": "SET_ACTIVITY",
            "args": {
                "pid": pid,
                "activity": serde_json::Value::Object(activity),
            },
            "nonce": format!("os-{nonce}"),
        })
        .to_string(),
    )
}

fn path_cover_key(path: &std::path::Path) -> String {
    format!("path:{}", path.to_string_lossy().to_ascii_lowercase())
}

fn track_cover_key(artist: &str, title: &str) -> Option<String> {
    let a = metadata_lookup::clean_genius_artist(artist).to_ascii_lowercase();
    let t = title.trim().to_ascii_lowercase();
    if t.is_empty() {
        return None;
    }
    Some(format!("track:{a}|{t}"))
}

fn cover_cache_key(track: &RpcTrackState) -> Option<String> {
    let path = track.path.as_ref()?;
    let title = if !track.title.trim().is_empty() {
        track.title.trim().to_string()
    } else {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    track_cover_key(&track.artist, &title)
}

fn remembered_covers_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("OpenSound").join("rpc_covers.json"))
}

fn load_remembered_covers() -> HashMap<String, String> {
    let Some(p) = remembered_covers_path() else {
        return HashMap::new();
    };
    let Ok(raw) = std::fs::read_to_string(&p) else {
        return HashMap::new();
    };
    let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw) else {
        return HashMap::new();
    };
    map.into_iter()
        .filter(|(_, u)| metadata_lookup::is_valid_cover_url(u))
        .collect()
}

fn save_remembered_covers(map: &HashMap<String, String>) {
    let Some(p) = remembered_covers_path() else {
        return;
    };
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(map) {
        let _ = std::fs::write(&p, json);
    }
}

/// Strips parenthetical feature/production clutter like `(w/ Sudi)`, `(feat. X)`, `(Prod. Y)`,
/// and `[Official Audio]` from a track title for cleaner online lookup & comparison.
pub fn clean_track_title(raw: &str) -> String {
    let s = metadata_lookup::clean_genius_text(raw)
        .replace(['\u{2018}', '\u{2019}', '`'], "'");
    let mut out = String::with_capacity(s.len());
    let mut rest = s.as_str();
    while let Some(open) = rest.find(['(', '[']) {
        let close_ch = if rest.as_bytes()[open] == b'(' { ')' } else { ']' };
        if let Some(rel_close) = rest[open + 1..].find(close_ch) {
            let inside = rest[open + 1..open + 1 + rel_close].trim();
            let lc = inside.to_ascii_lowercase();
            let is_clutter = lc.starts_with("w/")
                || lc.starts_with("w ")
                || lc.starts_with("feat")
                || lc.starts_with("ft.")
                || lc.starts_with("ft ")
                || lc.starts_with("with ")
                || lc.starts_with("prod")
                || lc.starts_with("official")
                || lc.contains("lyrics")
                || lc.contains("audio")
                || lc.contains("video");
            if is_clutter {
                out.push_str(&rest[..open]);
                rest = &rest[open + 1 + rel_close + 1..];
                continue;
            }
        }
        out.push_str(&rest[..open + 1]);
        rest = &rest[open + 1..];
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Extracts the primary artist name from multi-artist credits like `"Spira me & with3r"`
/// or `"Dion feat. Sudi"`.
pub fn primary_artist_name(raw: &str) -> String {
    let cleaned = metadata_lookup::clean_genius_artist(raw)
        .replace(['\u{2018}', '\u{2019}', '`'], "'");
    let lc = cleaned.to_ascii_lowercase();
    let mut cut = cleaned.len();
    for sep in [" & ", ", ", " feat. ", " feat ", " ft. ", " ft ", " x ", " / "] {
        if let Some(idx) = lc.find(sep) {
            if idx >= 2 && idx < cut {
                cut = idx;
            }
        }
    }
    cleaned[..cut].trim().to_string()
}

fn alnum_tokens(s: &str) -> Vec<String> {
    let norm = s
        .replace(['\u{2018}', '\u{2019}', '\'', '`'], "")
        .to_ascii_lowercase();
    norm.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn alnum_compact(s: &str) -> String {
    alnum_tokens(s).concat()
}

/// Scores an online search candidate against `(query_title, query_artist)`.
/// Returns `Some((score, valid_cover_url))` only when BOTH title and artist (if known) genuinely
/// match and the cover URL is a real non-placeholder HTTPS URL (`<= 256` chars).
pub fn score_cover_match(
    query_title: &str,
    query_artist: &str,
    m: &metadata_lookup::OnlineTrackMatch,
) -> Option<(i32, String)> {
    let url = m
        .cover_url
        .as_deref()
        .filter(|u| metadata_lookup::is_valid_cover_url(u))
        .or_else(|| {
            m.thumb_url
                .as_deref()
                .filter(|u| metadata_lookup::is_valid_cover_url(u))
        })?
        .trim()
        .to_string();

    let qt_clean = clean_track_title(query_title);
    let mt_clean = clean_track_title(&m.title);
    let qt_compact = alnum_compact(&qt_clean);
    let mt_compact = alnum_compact(&mt_clean);
    if qt_compact.is_empty() || mt_compact.is_empty() {
        return None;
    }

    // 1. Title score (exact compact match handles "#FR", "Ph.D." == "PhD", "Can't" == "Can’t";
    //    token match uses exact whole words so "President" never falsely matches "Presidential").
    let title_score = if qt_compact == mt_compact {
        100
    } else {
        let q_toks = alnum_tokens(&qt_clean);
        let m_toks = alnum_tokens(&mt_clean);
        if q_toks.is_empty() || m_toks.is_empty() {
            return None;
        }
        let matched = q_toks
            .iter()
            .filter(|qt| m_toks.iter().any(|mt| mt == *qt))
            .count();
        if matched == 0 || matched * 100 < q_toks.len() * 65 {
            return None;
        }
        let extra = m_toks.len().saturating_sub(matched) as i32;
        (80 - extra * 8).max(40)
    };

    // 2. Artist score (required when query_artist is non-empty so wrong artists are rejected!)
    let qa_clean = metadata_lookup::clean_genius_artist(query_artist);
    let artist_score = if qa_clean.is_empty() {
        0
    } else {
        let ma_clean = metadata_lookup::clean_genius_artist(&m.artist);
        let qa_prim = primary_artist_name(&qa_clean);
        let ma_prim = primary_artist_name(&ma_clean);
        let qa_c = alnum_compact(&qa_clean);
        let ma_c = alnum_compact(&ma_clean);
        let qap_c = alnum_compact(&qa_prim);
        let map_c = alnum_compact(&ma_prim);

        if qa_c == ma_c || (!qap_c.is_empty() && qap_c == map_c) {
            80
        } else {
            let q_toks = alnum_tokens(&qa_prim);
            let m_toks = alnum_tokens(&ma_clean);
            let q_all_toks = alnum_tokens(&qa_clean);
            let m_prim_toks = alnum_tokens(&ma_prim);
            let q_in_m = !q_toks.is_empty()
                && q_toks.iter().all(|t| m_toks.iter().any(|mt| mt == t));
            let m_in_q = !m_prim_toks.is_empty()
                && m_prim_toks.iter().all(|t| q_all_toks.iter().any(|qt| qt == t));
            if q_in_m && m_toks.len() <= q_toks.len() + 2 {
                65
            } else if m_in_q {
                60
            } else {
                return None;
            }
        }
    };

    let full_res_bonus = if m
        .cover_url
        .as_deref()
        .is_some_and(metadata_lookup::is_valid_cover_url)
    {
        5
    } else {
        0
    };
    Some((title_score + artist_score + full_res_bonus, url))
}

pub fn pick_best_cover(
    matches: &[metadata_lookup::OnlineTrackMatch],
    query_title: &str,
    query_artist: &str,
) -> Option<String> {
    matches
        .iter()
        .filter_map(|m| score_cover_match(query_title, query_artist, m))
        .max_by_key(|(score, _)| *score)
        .map(|(_, url)| url)
}

/// Builds deduplicated Genius & general search queries for a track (handles Genius artist
/// disambiguations like `Dion (Rap)`, multi-artist credits, and `(w/ ...)` title suffixes).
pub fn build_cover_search_queries(
    path: &std::path::Path,
    artist: &str,
    title: &str,
) -> (Vec<String>, Vec<String>) {
    let mut genius = Vec::new();
    let mut general = Vec::new();
    let push_uniq = |vec: &mut Vec<String>, s: String| {
        let trimmed = s.split_whitespace().collect::<Vec<_>>().join(" ");
        if trimmed.len() >= 2
            && !vec
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&trimmed))
        {
            vec.push(trimmed);
        }
    };

    let clean_a = metadata_lookup::clean_genius_artist(artist);
    let prim_a = primary_artist_name(&clean_a);
    let raw_t = if !title.trim().is_empty() {
        title.trim().to_string()
    } else {
        let tags = TrackTags::default();
        metadata_lookup::default_query_for_track(path, &tags)
    };
    let clean_t = clean_track_title(&raw_t);
    let eff_t = if clean_t.is_empty() { raw_t } else { clean_t };

    if !clean_a.is_empty() {
        push_uniq(&mut general, format!("{clean_a} {eff_t}"));
        push_uniq(&mut genius, format!("{clean_a} {eff_t}"));
        if !prim_a.is_empty() && !prim_a.eq_ignore_ascii_case(&clean_a) {
            push_uniq(&mut general, format!("{prim_a} {eff_t}"));
            push_uniq(&mut genius, format!("{prim_a} {eff_t}"));
        }
        // Genius disambiguates many independent/underground artists with "(Rap)" (e.g. "Dion (Rap)");
        // querying with "(Rap)" finds exact matches like "Dion (Rap) - Ends" when plain "Dion Ends" fails!
        if !prim_a.is_empty() {
            push_uniq(&mut genius, format!("{prim_a} (Rap) {eff_t}"));
            push_uniq(&mut genius, format!("{eff_t} {prim_a}"));
        }
    } else {
        push_uniq(&mut general, eff_t.clone());
        push_uniq(&mut genius, eff_t);
    }

    (genius, general)
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ── Native Windows Named Pipe Transport (`\\.\pipe\discord-ipc-0..9`) ────────

#[cfg(windows)]
mod win_pipe {
    use super::{decode_ipc_header, encode_ipc_frame, OP_CLOSE, OP_PING, OP_PONG};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::thread;
    use std::time::{Duration, Instant};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ,
        FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING,
    };
    use windows::Win32::System::Pipes::PeekNamedPipe;

    pub struct DiscordPipe {
        handle: HANDLE,
    }

    impl DiscordPipe {
        pub fn connect() -> Option<Self> {
            for idx in 0..10 {
                let path = format!(r"\\.\pipe\discord-ipc-{idx}");
                let wide: Vec<u16> = OsStr::new(&path)
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                let res = unsafe {
                    CreateFileW(
                        PCWSTR(wide.as_ptr()),
                        FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
                        FILE_SHARE_NONE,
                        None,
                        OPEN_EXISTING,
                        FILE_ATTRIBUTE_NORMAL,
                        None,
                    )
                };
                if let Ok(handle) = res {
                    if handle != INVALID_HANDLE_VALUE && !handle.0.is_null() {
                        return Some(Self { handle });
                    }
                }
            }
            None
        }

        pub fn write_frame(&self, opcode: u32, payload: &str) -> Result<(), String> {
            let frame = encode_ipc_frame(opcode, payload);
            let mut offset = 0usize;
            while offset < frame.len() {
                let mut written = 0u32;
                let ok = unsafe {
                    WriteFile(
                        self.handle,
                        Some(&frame[offset..]),
                        Some(&mut written),
                        None,
                    )
                };
                if ok.is_err() || written == 0 {
                    return Err("Discord IPC pipe write failed".to_string());
                }
                offset += written as usize;
            }
            Ok(())
        }

        fn read_exact(&self, buf: &mut [u8]) -> Result<(), String> {
            let mut offset = 0usize;
            while offset < buf.len() {
                let mut read = 0u32;
                let ok = unsafe {
                    ReadFile(
                        self.handle,
                        Some(&mut buf[offset..]),
                        Some(&mut read),
                        None,
                    )
                };
                if ok.is_err() || read == 0 {
                    return Err("Discord IPC pipe read failed".to_string());
                }
                offset += read as usize;
            }
            Ok(())
        }

        /// Non-blocking single-frame read via `PeekNamedPipe`.
        /// Returns `Ok(None)` when no complete header is queued yet.
        pub fn try_read_frame(&self) -> Result<Option<(u32, String)>, String> {
            let mut avail = 0u32;
            let peek_ok = unsafe {
                PeekNamedPipe(self.handle, None, 0, None, Some(&mut avail), None)
            };
            if peek_ok.is_err() {
                return Err("Discord IPC pipe closed".to_string());
            }
            if avail < 8 {
                return Ok(None);
            }
            let mut hdr = [0u8; 8];
            self.read_exact(&mut hdr)?;
            let (op, len) = decode_ipc_header(&hdr);
            if len > 2 * 1024 * 1024 {
                return Err("Discord IPC oversized frame".to_string());
            }
            let mut body = vec![0u8; len as usize];
            if len > 0 {
                self.read_exact(&mut body)?;
            }
            let text = String::from_utf8_lossy(&body).into_owned();
            Ok(Some((op, text)))
        }

        pub fn read_frame_timeout(&self, timeout: Duration) -> Result<Option<(u32, String)>, String> {
            let deadline = Instant::now() + timeout;
            loop {
                match self.try_read_frame()? {
                    Some(frame) => return Ok(Some(frame)),
                    None => {
                        if Instant::now() >= deadline {
                            return Ok(None);
                        }
                        thread::sleep(Duration::from_millis(20));
                    }
                }
            }
        }

        /// Drains pending Discord responses & answers `OP_PING` with `OP_PONG` so the Windows
        /// named pipe buffer never saturates. Returns `Err` if Discord sent `OP_CLOSE` or hung up.
        pub fn drain_incoming(&self) -> Result<(), String> {
            for _ in 0..16 {
                match self.try_read_frame()? {
                    None => return Ok(()),
                    Some((OP_PING, body)) => {
                        self.write_frame(OP_PONG, &body)?;
                    }
                    Some((OP_CLOSE, body)) => {
                        let msg = extract_discord_error(&body)
                            .unwrap_or_else(|| "Connection closed by Discord".to_string());
                        return Err(msg);
                    }
                    Some(_) => {}
                }
            }
            Ok(())
        }
    }

    impl Drop for DiscordPipe {
        fn drop(&mut self) {
            let _ = self.write_frame(OP_CLOSE, "{}");
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }

    pub fn extract_discord_error(json_str: &str) -> Option<String> {
        let v: serde_json::Value = serde_json::from_str(json_str).ok()?;
        v.get("message")
            .and_then(|m| m.as_str())
            .or_else(|| {
                v.get("data")
                    .and_then(|d| d.get("message"))
                    .and_then(|m| m.as_str())
            })
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    pub fn extract_ready_username(json_str: &str) -> Option<String> {
        let v: serde_json::Value = serde_json::from_str(json_str).ok()?;
        if v.get("evt").and_then(|e| e.as_str()) != Some("READY") {
            return None;
        }
        v.get("data")
            .and_then(|d| d.get("user"))
            .and_then(|u| u.get("username"))
            .and_then(|n| n.as_str())
            .map(str::to_string)
    }
}

#[cfg(not(windows))]
mod win_pipe {
    use std::time::Duration;
    pub struct DiscordPipe;
    impl DiscordPipe {
        pub fn connect() -> Option<Self> {
            None
        }
        pub fn write_frame(&self, _opcode: u32, _payload: &str) -> Result<(), String> {
            Err("Windows-only".to_string())
        }
        pub fn read_frame_timeout(&self, _timeout: Duration) -> Result<Option<(u32, String)>, String> {
            Ok(None)
        }
        pub fn drain_incoming(&self) -> Result<(), String> {
            Ok(())
        }
    }
    pub fn extract_discord_error(_json_str: &str) -> Option<String> {
        None
    }
    pub fn extract_ready_username(_json_str: &str) -> Option<String> {
        None
    }
}

// ── Background Controller Shared With OpenSoundApp ───────────────────────────

struct SharedState {
    cfg: RpcConfig,
    track: RpcTrackState,
    track_updated_at: Instant,
    generation: u64,
    shutdown: bool,
    status: RpcConnectionStatus,
    /// Persistent user-applied cover URLs (from Genius / iTunes / Deezer Tag Editor Apply).
    remembered_covers: HashMap<String, String>,
    /// Transient session cover lookup cache (`track_key -> Option<url>`).
    cover_cache: HashMap<String, Option<String>>,
    cover_in_flight: Option<String>,
}

pub struct DiscordRpcController {
    shared: Arc<(Mutex<SharedState>, Condvar)>,
}

impl DiscordRpcController {
    pub fn new(initial_cfg: RpcConfig) -> Self {
        let initial_status = if !initial_cfg.enabled {
            RpcConnectionStatus::Disabled
        } else {
            RpcConnectionStatus::WaitingForDiscord
        };

        let shared = Arc::new((
            Mutex::new(SharedState {
                cfg: initial_cfg,
                track: RpcTrackState::default(),
                track_updated_at: Instant::now(),
                generation: 1,
                shutdown: false,
                status: initial_status,
                remembered_covers: load_remembered_covers(),
                cover_cache: HashMap::new(),
                cover_in_flight: None,
            }),
            Condvar::new(),
        ));

        let worker_shared = Arc::clone(&shared);
        let _ = thread::Builder::new()
            .name("opensound-discord-rpc".to_string())
            .spawn(move || rpc_worker_loop(worker_shared));

        Self { shared }
    }

    pub fn update_config(&self, cfg: RpcConfig) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            if st.cfg != cfg {
                let token_changed =
                    st.cfg.genius_api_token.trim() != cfg.genius_api_token.trim();
                let fetch_turned_on = !st.cfg.fetch_cover_art && cfg.fetch_cover_art;
                st.cfg = cfg;
                if token_changed || fetch_turned_on {
                    st.cover_cache.clear();
                    st.cover_in_flight = None;
                }
                st.generation = st.generation.wrapping_add(1);
                cvar.notify_all();
            }
        }
    }

    /// Remembers (or clears) the exact online artwork URL applied in Tag Editor (e.g. from Genius)
    /// so Discord RPC immediately displays the exact selected cover without fragile re-searching.
    pub fn remember_cover_url(
        &self,
        paths: &[PathBuf],
        artist: &str,
        title: &str,
        cover_url: Option<&str>,
        cover_changed: bool,
    ) {
        let valid_url = cover_url
            .map(str::trim)
            .filter(|u| metadata_lookup::is_valid_cover_url(u))
            .map(str::to_string);
        let tkey = track_cover_key(artist, title);
        let (lock, cvar) = &*self.shared;
        let snapshot_to_save = if let Ok(mut st) = lock.lock() {
            let mut persisted_dirty = false;
            if let Some(ref url) = valid_url {
                for p in paths {
                    st.remembered_covers.insert(path_cover_key(p), url.clone());
                    persisted_dirty = true;
                }
                if let Some(ref tk) = tkey {
                    st.remembered_covers.insert(tk.clone(), url.clone());
                    st.cover_cache.insert(tk.clone(), Some(url.clone()));
                    persisted_dirty = true;
                }
            } else if cover_changed {
                for p in paths {
                    if st.remembered_covers.remove(&path_cover_key(p)).is_some() {
                        persisted_dirty = true;
                    }
                }
                if let Some(ref tk) = tkey {
                    st.cover_cache.remove(tk);
                }
            } else if let Some(ref tk) = tkey {
                // Tags were edited (title/artist may now resolve cleanly!) — clear stale miss
                if matches!(st.cover_cache.get(tk), Some(None)) {
                    st.cover_cache.remove(tk);
                }
            }
            if st.remembered_covers.len() > 2000 {
                st.remembered_covers.clear();
                persisted_dirty = true;
            }
            st.generation = st.generation.wrapping_add(1);
            cvar.notify_all();
            if persisted_dirty {
                Some(st.remembered_covers.clone())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(map) = snapshot_to_save {
            thread::spawn(move || save_remembered_covers(&map));
        }
    }

    /// Pushes current track playback state. Only wakes the background worker when metadata,
    /// playing/paused state, track path, or seek position (`> 1.5s` drift) actually changed.
    pub fn update_track(&self, track: RpcTrackState) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            let same_path = match (&st.track.path, &track.path) {
                (Some(a), Some(b)) => a
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&b.to_string_lossy()),
                (None, None) => true,
                _ => false,
            };
            let elapsed = st.track_updated_at.elapsed().as_secs_f64();
            let expected_pos = if st.track.playing {
                st.track.position_secs + elapsed
            } else {
                st.track.position_secs
            };
            let seek_jumped =
                track.playing && (track.position_secs - expected_pos).abs() > 1.75;
            let dur_changed = (st.track.duration_secs - track.duration_secs).abs() > 1.0;

            let changed = !same_path
                || st.track.playing != track.playing
                || st.track.has_proper_tags != track.has_proper_tags
                || st.track.title != track.title
                || st.track.artist != track.artist
                || st.track.album != track.album
                || dur_changed
                || seek_jumped;

            if changed {
                st.track = track;
                st.track_updated_at = Instant::now();
                st.generation = st.generation.wrapping_add(1);
                cvar.notify_all();
            }
        }
    }

    pub fn status(&self) -> RpcConnectionStatus {
        let (lock, _) = &*self.shared;
        lock.lock()
            .map(|st| st.status.clone())
            .unwrap_or(RpcConnectionStatus::Disabled)
    }

    pub fn shutdown(&self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.shutdown = true;
            st.generation = st.generation.wrapping_add(1);
            cvar.notify_all();
        }
    }
}

impl Drop for DiscordRpcController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn spawn_cover_lookup_if_needed(
    shared: &Arc<(Mutex<SharedState>, Condvar)>,
    track: &RpcTrackState,
) {
    let Some(key) = cover_cache_key(track) else {
        return;
    };
    let Some(path) = track.path.clone() else {
        return;
    };

    let (lock, _) = &**shared;
    let genius_token = {
        let Ok(mut st) = lock.lock() else {
            return;
        };
        if !st.cfg.fetch_cover_art {
            return;
        }
        if st.cover_cache.contains_key(&key) || st.cover_in_flight.as_deref() == Some(&key) {
            return;
        }
        st.cover_in_flight = Some(key.clone());
        st.cfg.genius_api_token.trim().to_string()
    };

    let title_for_check = if !track.title.trim().is_empty() {
        track.title.clone()
    } else {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string()
    };
    let artist_for_check = track.artist.clone();
    let (genius_queries, general_queries) =
        build_cover_search_queries(&path, &artist_for_check, &title_for_check);
    let shared_bg = Arc::clone(shared);

    let _ = thread::Builder::new()
        .name("opensound-rpc-cover".to_string())
        .spawn(move || {
            let mut cover_url: Option<String> = None;

            // 1. Prioritize Genius whenever the user has saved a Genius API token
            if !genius_token.is_empty() {
                for q in &genius_queries {
                    if let Some(matches) = metadata_lookup::winhttp_get_bytes(
                        &metadata_lookup::build_genius_search_url(q),
                        Some(&genius_token),
                    )
                    .ok()
                    .and_then(|b| String::from_utf8(b).ok())
                    .map(|s| metadata_lookup::parse_genius_response(&s))
                    {
                        if let Some(found) =
                            pick_best_cover(&matches, &title_for_check, &artist_for_check)
                        {
                            cover_url = Some(found);
                            break;
                        }
                    }
                }
            }

            // 2. Fallback to iTunes Search API
            if cover_url.is_none() {
                for q in &general_queries {
                    if let Some(matches) = metadata_lookup::winhttp_get_bytes(
                        &metadata_lookup::build_itunes_search_url(q),
                        None,
                    )
                    .ok()
                    .and_then(|b| String::from_utf8(b).ok())
                    .map(|s| metadata_lookup::parse_itunes_response(&s))
                    {
                        if let Some(found) =
                            pick_best_cover(&matches, &title_for_check, &artist_for_check)
                        {
                            cover_url = Some(found);
                            break;
                        }
                    }
                }
            }

            // 3. Fallback to Deezer Search API
            if cover_url.is_none() {
                for q in &general_queries {
                    if let Some(matches) = metadata_lookup::winhttp_get_bytes(
                        &metadata_lookup::build_deezer_search_url(q),
                        None,
                    )
                    .ok()
                    .and_then(|b| String::from_utf8(b).ok())
                    .map(|s| metadata_lookup::parse_deezer_response(&s))
                    {
                        if let Some(found) =
                            pick_best_cover(&matches, &title_for_check, &artist_for_check)
                        {
                            cover_url = Some(found);
                            break;
                        }
                    }
                }
            }

            let (lock, cvar) = &*shared_bg;
            if let Ok(mut st) = lock.lock() {
                if st.cover_cache.len() >= 512 {
                    st.cover_cache.clear();
                }
                let found = cover_url.is_some();
                st.cover_cache.insert(key.clone(), cover_url);
                if st.cover_in_flight.as_deref() == Some(key.as_str()) {
                    st.cover_in_flight = None;
                }
                if found {
                    st.generation = st.generation.wrapping_add(1);
                    cvar.notify_all();
                }
            }
        });
}

fn lookup_cached_or_remembered_cover(st: &SharedState) -> Option<String> {
    if let Some(ref p) = st.track.path {
        if let Some(u) = st.remembered_covers.get(&path_cover_key(p)) {
            if metadata_lookup::is_valid_cover_url(u) {
                return Some(u.clone());
            }
        }
    }
    if let Some(tk) = cover_cache_key(&st.track) {
        if let Some(u) = st.remembered_covers.get(&tk) {
            if metadata_lookup::is_valid_cover_url(u) {
                return Some(u.clone());
            }
        }
        if let Some(Some(u)) = st.cover_cache.get(&tk) {
            if metadata_lookup::is_valid_cover_url(u) {
                return Some(u.clone());
            }
        }
    }
    None
}

fn rpc_worker_loop(shared: Arc<(Mutex<SharedState>, Condvar)>) {
    let pid = std::process::id();
    let mut pipe: Option<win_pipe::DiscordPipe> = None;
    let mut connected_client_id = String::new();
    let mut last_sent_gen = 0u64;
    let mut last_sent_payload: Option<String> = None;
    let mut last_send_at = Instant::now() - Duration::from_secs(10);
    let mut last_connect_try = Instant::now() - Duration::from_secs(20);
    let mut connect_backoff_secs = 4u64;
    let mut nonce = 1u64;

    loop {
        let (cfg, track, track_age, generation, shutdown, cached_cover) = {
            let (lock, cvar) = &*shared;
            let mut st = match lock.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            if !st.shutdown && st.generation == last_sent_gen {
                if !st.cfg.enabled {
                    st = match cvar.wait(st) {
                        Ok(v) => v,
                        Err(_) => return,
                    };
                } else {
                    let wait_dur = if pipe.is_some() {
                        Duration::from_millis(1200)
                    } else {
                        Duration::from_secs(connect_backoff_secs)
                    };
                    let (guard, _) = match cvar.wait_timeout(st, wait_dur) {
                        Ok(v) => v,
                        Err(_) => return,
                    };
                    st = guard;
                }
            }
            let cover = lookup_cached_or_remembered_cover(&st);
            (
                st.cfg.clone(),
                st.track.clone(),
                st.track_updated_at.elapsed().as_secs_f64(),
                st.generation,
                st.shutdown,
                cover,
            )
        };

        // 1. Clean shutdown: clear activity & close pipe immediately
        if shutdown {
            if let Some(ref p) = pipe {
                nonce = nonce.wrapping_add(1);
                let _ = p.write_frame(OP_FRAME, &build_clear_activity_payload(pid, nonce));
            }
            drop(pipe);
            return;
        }

        // 2. Disabled or invalid custom Application ID (empty automatically uses built-in Music ID!)
        if !cfg.enabled {
            if let Some(ref p) = pipe {
                nonce = nonce.wrapping_add(1);
                let _ = p.write_frame(OP_FRAME, &build_clear_activity_payload(pid, nonce));
            }
            pipe = None;
            connected_client_id.clear();
            last_sent_payload = None;
            last_sent_gen = generation;
            connect_backoff_secs = 4;
            set_status(&shared, RpcConnectionStatus::Disabled);
            continue;
        }
        let trimmed_id = resolve_effective_client_id(&cfg.client_id);
        if !is_valid_discord_client_id(trimmed_id) {
            pipe = None;
            connected_client_id.clear();
            last_sent_payload = None;
            last_sent_gen = generation;
            connect_backoff_secs = 4;
            set_status(
                &shared,
                RpcConnectionStatus::Error("Application ID must be 17–22 digits".to_string()),
            );
            continue;
        }

        // 3. Reconnect if client_id changed
        if pipe.is_some() && connected_client_id != trimmed_id {
            if let Some(ref p) = pipe {
                nonce = nonce.wrapping_add(1);
                let _ = p.write_frame(OP_FRAME, &build_clear_activity_payload(pid, nonce));
            }
            pipe = None;
            connected_client_id.clear();
            last_sent_payload = None;
        }

        // 4. Drain incoming frames / detect Discord restart
        if let Some(ref p) = pipe {
            if let Err(err) = p.drain_incoming() {
                pipe = None;
                connected_client_id.clear();
                last_sent_payload = None;
                connect_backoff_secs = 4;
                set_status(&shared, RpcConnectionStatus::Error(err));
            }
        }

        // 5. Connect & Handshake when disconnected (4s -> 8s -> 15s backoff, reset on track/config change)
        if pipe.is_none() {
            if generation != last_sent_gen {
                connect_backoff_secs = 4;
            }
            let allow_try = last_connect_try.elapsed() >= Duration::from_secs(connect_backoff_secs)
                || generation != last_sent_gen;
            if !allow_try {
                continue;
            }
            last_connect_try = Instant::now();
            match win_pipe::DiscordPipe::connect() {
                None => {
                    last_sent_gen = generation;
                    connect_backoff_secs = match connect_backoff_secs {
                        0..=4 => 8,
                        _ => 15,
                    };
                    set_status(&shared, RpcConnectionStatus::WaitingForDiscord);
                    continue;
                }
                Some(new_pipe) => {
                    connect_backoff_secs = 4;
                    let hs = build_handshake_payload(trimmed_id);
                    if let Err(e) = new_pipe.write_frame(OP_HANDSHAKE, &hs) {
                        set_status(&shared, RpcConnectionStatus::Error(e));
                        continue;
                    }
                    match new_pipe.read_frame_timeout(Duration::from_secs(2)) {
                        Ok(Some((OP_FRAME, body))) => {
                            let username = win_pipe::extract_ready_username(&body);
                            connected_client_id = trimmed_id.to_string();
                            pipe = Some(new_pipe);
                            last_sent_payload = None;
                            set_status(&shared, RpcConnectionStatus::Connected { username });
                        }
                        Ok(Some((OP_CLOSE, body))) => {
                            let msg = win_pipe::extract_discord_error(&body)
                                .unwrap_or_else(|| "Rejected by Discord (check App ID)".to_string());
                            last_sent_gen = generation;
                            set_status(&shared, RpcConnectionStatus::Error(msg));
                            continue;
                        }
                        Ok(Some(_)) | Ok(None) => {
                            connected_client_id = trimmed_id.to_string();
                            pipe = Some(new_pipe);
                            last_sent_payload = None;
                            set_status(&shared, RpcConnectionStatus::Connected { username: None });
                        }
                        Err(e) => {
                            last_sent_gen = generation;
                            set_status(&shared, RpcConnectionStatus::Error(e));
                            continue;
                        }
                    }
                }
            }
        }

        // 6. Kick off async cover art lookup if enabled, eligible, & not cached yet
        let eligible_for_rpc =
            track.path.is_some() && (!cfg.only_tagged_tracks || track.has_proper_tags);
        if cfg.fetch_cover_art && eligible_for_rpc && cached_cover.is_none() {
            spawn_cover_lookup_if_needed(&shared, &track);
        }

        // 7. Send SET_ACTIVITY (or Clear) when state changed (with gentle rate-limit spacing)
        if generation != last_sent_gen || last_sent_payload.is_none() {
            let min_gap = Duration::from_millis(650);
            if last_send_at.elapsed() < min_gap {
                thread::sleep(min_gap - last_send_at.elapsed());
            }

            let mut adjusted = track.clone();
            if adjusted.playing {
                adjusted.position_secs =
                    (adjusted.position_secs + track_age).clamp(0.0, adjusted.duration_secs.max(0.0));
            }

            nonce = nonce.wrapping_add(1);
            let now_s = now_unix_secs();
            let maybe_payload = build_set_activity_payload(
                pid,
                nonce,
                now_s,
                &adjusted,
                if cfg.fetch_cover_art {
                    cached_cover.as_deref()
                } else {
                    None
                },
                cfg.show_when_paused,
                cfg.only_tagged_tracks,
            );
            let wire_payload = maybe_payload
                .unwrap_or_else(|| build_clear_activity_payload(pid, nonce));

            if let Some(ref p) = pipe {
                if let Err(e) = p.write_frame(OP_FRAME, &wire_payload) {
                    pipe = None;
                    connected_client_id.clear();
                    last_sent_payload = None;
                    set_status(&shared, RpcConnectionStatus::Error(e));
                    continue;
                }
                let _ = p.drain_incoming();
                last_sent_payload = Some(wire_payload);
                last_sent_gen = generation;
                last_send_at = Instant::now();
            }
        }
    }
}

fn set_status(shared: &Arc<(Mutex<SharedState>, Condvar)>, status: RpcConnectionStatus) {
    let (lock, _) = &**shared;
    if let Ok(mut st) = lock.lock() {
        st.status = status;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_frame_encode_and_decode_round_trip() {
        let json = r#"{"v":1,"client_id":"123456789012345678"}"#;
        let frame = encode_ipc_frame(OP_HANDSHAKE, json);
        assert_eq!(frame.len(), 8 + json.len());
        let hdr: [u8; 8] = frame[..8].try_into().unwrap();
        let (op, len) = decode_ipc_header(&hdr);
        assert_eq!(op, OP_HANDSHAKE);
        assert_eq!(len as usize, json.len());
        assert_eq!(&frame[8..], json.as_bytes());
    }

    #[test]
    fn client_id_validation_accepts_snowflakes_and_rejects_junk() {
        assert!(is_valid_discord_client_id(DEFAULT_DISCORD_CLIENT_ID));
        assert_eq!(resolve_effective_client_id(""), DEFAULT_DISCORD_CLIENT_ID);
        assert_eq!(resolve_effective_client_id("   "), DEFAULT_DISCORD_CLIENT_ID);
        assert_eq!(
            resolve_effective_client_id(" 123456789012345678 "),
            "123456789012345678"
        );
        assert!(is_valid_discord_client_id("123456789012345678"));
        assert!(is_valid_discord_client_id(" 1390123456789012345 "));
        assert!(!is_valid_discord_client_id(""));
        assert!(!is_valid_discord_client_id("12345"));
        assert!(!is_valid_discord_client_id("12345678901234567a"));
    }

    #[test]
    fn set_activity_playing_uses_listening_type_unix_seconds_and_https_cover() {
        let track = RpcTrackState {
            path: Some(PathBuf::from("C:\\Music\\track.flac")),
            title: "Midnight Groove".to_string(),
            artist: "Nyan".to_string(),
            album: "Night Tape".to_string(),
            has_proper_tags: true,
            playing: true,
            position_secs: 45.2,
            duration_secs: 200.0,
        };
        let now_s = 1_750_000_100i64;
        let json_str = build_set_activity_payload(
            4242,
            7,
            now_s,
            &track,
            Some("https://is1-ssl.mzstatic.com/image/thumb/cover/1000x1000bb.jpg"),
            true,
            true,
        )
        .expect("playing track should produce SET_ACTIVITY");

        let v: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(v["cmd"], "SET_ACTIVITY");
        assert_eq!(v["args"]["pid"], 4242);
        let act = &v["args"]["activity"];
        assert_eq!(act["type"], 2);
        assert_eq!(act["status_display_type"], 2);
        assert_eq!(act["details"], "Midnight Groove");
        assert_eq!(act["state"], "Nyan — Night Tape");
        assert_eq!(act["timestamps"]["start"], now_s - 45);
        assert_eq!(act["timestamps"]["end"], now_s - 45 + 200);
        assert_eq!(
            act["assets"]["large_image"],
            "https://is1-ssl.mzstatic.com/image/thumb/cover/1000x1000bb.jpg"
        );
        assert_eq!(act["assets"]["large_text"], "Night Tape");
    }

    #[test]
    fn set_activity_paused_omits_timestamps_or_clears_when_hidden() {
        let track = RpcTrackState {
            path: Some(PathBuf::from("C:\\Music\\A.wav")),
            title: "X".to_string(), // 1-char title should be padded to >= 2 chars for Discord
            artist: "Producer".to_string(),
            album: String::new(),
            has_proper_tags: true,
            playing: false,
            position_secs: 12.0,
            duration_secs: 120.0,
        };
        // When show_when_paused = true: omits timestamps, prefixes Paused, pads 1-char title
        let json_str = build_set_activity_payload(99, 2, 1_750_000_000, &track, None, true, true)
            .expect("paused track should build activity when show_when_paused=true");
        let v: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        let act = &v["args"]["activity"];
        assert_eq!(act["details"], "X ");
        assert_eq!(act["state"], "Paused · Producer");
        assert!(act.get("timestamps").is_none());
        assert!(act.get("assets").is_none());

        // When show_when_paused = false: returns None so caller clears presence
        assert!(
            build_set_activity_payload(99, 3, 1_750_000_000, &track, None, false, true).is_none()
        );
    }

    #[test]
    fn untagged_files_are_hidden_when_only_tagged_tracks_is_enabled() {
        assert!(has_proper_tags("Midnight", "Nyan"));
        assert!(!has_proper_tags("Midnight", ""));
        assert!(!has_proper_tags("", "Nyan"));
        assert!(!has_proper_tags("   ", "  "));

        let beat = RpcTrackState {
            path: Some(PathBuf::from("C:\\Beats\\(BEAT) ACE.mp3")),
            title: "(BEAT) ACE".to_string(),
            artist: String::new(),
            album: String::new(),
            has_proper_tags: false,
            playing: true,
            position_secs: 10.0,
            duration_secs: 90.0,
        };
        // Default: untagged beats / random files must NOT appear on Discord
        assert!(
            build_set_activity_payload(123, 1, 1_750_000_000, &beat, None, true, true).is_none()
        );
        // When user explicitly disables only_tagged_tracks, untagged files can still show
        assert!(
            build_set_activity_payload(123, 2, 1_750_000_000, &beat, None, true, false).is_some()
        );
    }

    #[test]
    fn clear_activity_sets_null_activity() {
        let json_str = build_clear_activity_payload(555, 9);
        let v: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(v["cmd"], "SET_ACTIVITY");
        assert_eq!(v["args"]["pid"], 555);
        assert!(v["args"]["activity"].is_null());
    }

    #[test]
    fn genius_cover_matching_handles_short_titles_disambig_and_rejects_wrong_artists() {
        use crate::metadata_lookup::{LookupSource, OnlineTrackMatch};

        let mk = |artist: &str, title: &str, url: &str| OnlineTrackMatch {
            source: LookupSource::Genius,
            song_id: None,
            title: title.to_string(),
            artist: artist.to_string(),
            album: String::new(),
            year: String::new(),
            genre: String::new(),
            bpm: None,
            cover_url: Some(url.to_string()),
            thumb_url: None,
            thumb_bytes: None,
        };

        // 1. Short 2-char title ("#FR") & Genius disambiguation ("Dion (Rap)")
        let fr_matches = vec![
            mk("Kanye West", "Rap City Freestyle", "https://images.genius.com/wrong.jpg"),
            mk("Dion (Rap)", "#FR", "https://images.genius.com/fr.500x500x1.jpg"),
        ];
        assert_eq!(
            pick_best_cover(&fr_matches, "#FR", "Dion").as_deref(),
            Some("https://images.genius.com/fr.500x500x1.jpg")
        );

        // 2. Punctuated short title ("Ph.D." vs "PhD")
        let phd_matches = vec![mk(
            "Spira me",
            "PhD",
            "https://images.genius.com/phd.500x500x1.jpg",
        )];
        assert_eq!(
            pick_best_cover(&phd_matches, "Ph.D.", "Spira Me").as_deref(),
            Some("https://images.genius.com/phd.500x500x1.jpg")
        );

        // 3. Rejects placeholder default_cover_image.png & wrong artist ("Kanye West - Presidential")
        let bad_matches = vec![
            mk(
                "Dion (Rap)",
                "Ends",
                "https://assets.genius.com/images/default_cover_image.png",
            ),
            mk(
                "Kanye West",
                "Presidential Campaign Rally Speech",
                "https://images.genius.com/kanye.jpg",
            ),
        ];
        assert!(pick_best_cover(&bad_matches, "Ends", "Dion").is_none());
        assert!(pick_best_cover(&bad_matches, "President", "Dion").is_none());

        // 4. Strips "(w/ Sudi)" feature clutter and matches multi-artist credits
        let ff_matches = vec![mk(
            "Dion (Rap)",
            "Feel Free",
            "https://images.genius.com/ff.500x500x1.jpg",
        )];
        assert_eq!(
            pick_best_cover(&ff_matches, "Feel Free (w/ Sudi)", "Dion").as_deref(),
            Some("https://images.genius.com/ff.500x500x1.jpg")
        );
        let fm_matches = vec![mk(
            "Spira me",
            "Find Myself",
            "https://images.genius.com/fm.500x500x1.jpg",
        )];
        assert_eq!(
            pick_best_cover(&fm_matches, "Find Myself", "Spira me & with3r").as_deref(),
            Some("https://images.genius.com/fm.500x500x1.jpg")
        );

        // 5. Query builder includes Genius "(Rap)" disambiguation fallback for "Dion Ends"
        let (gq, _) = build_cover_search_queries(
            std::path::Path::new("C:\\Music\\Ends.mp3"),
            "Dion",
            "Ends",
        );
        assert!(gq.iter().any(|q| q == "Dion Ends"));
        assert!(gq.iter().any(|q| q == "Dion (Rap) Ends"));
    }
}
