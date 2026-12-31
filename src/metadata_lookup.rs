//! Online Cover Art & Track Metadata Lookup powered by native WinHTTP (zero extra TLS crates).
//!
//! Supports:
//! - **Genius API** (`https://api.genius.com/search?q=...`, when a Genius API Bearer token is configured)
//! - **iTunes Search API** (zero-config, high-res `1000x1000bb` artwork)
//! - **Deezer Search API** (zero-config, `cover_xl` 1000×1000 artwork + optional BPM)

use crate::tags::TrackTags;
use std::path::Path;
use std::thread;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookupSource {
    Genius,
    ITunes,
    Deezer,
}

impl LookupSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Genius => "Genius",
            Self::ITunes => "iTunes",
            Self::Deezer => "Deezer",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookupProvider {
    Genius,
    All,
    ITunes,
    Deezer,
}

impl LookupProvider {
    pub const ALL: &'static [Self] = &[Self::Genius, Self::All, Self::ITunes, Self::Deezer];

    pub fn label(self) -> &'static str {
        match self {
            Self::Genius => "Genius",
            Self::All => "All",
            Self::ITunes => "iTunes",
            Self::Deezer => "Deezer",
        }
    }

    /// Defaults to **Genius** automatically as soon as the user has configured a Genius API token,
    /// otherwise defaults to **All** (iTunes + Deezer).
    pub fn default_for_token(genius_token: &str) -> Self {
        if !genius_token.trim().is_empty() {
            Self::Genius
        } else {
            Self::All
        }
    }
}

#[derive(Debug, Clone)]
pub struct OnlineTrackMatch {
    pub source: LookupSource,
    pub song_id: Option<u64>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub year: String,
    pub genre: String,
    pub bpm: Option<String>,
    pub cover_url: Option<String>,
    pub thumb_url: Option<String>,
    pub thumb_bytes: Option<Vec<u8>>,
}

pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push_str("%20");
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

pub fn build_itunes_search_url(query: &str) -> String {
    format!(
        "https://itunes.apple.com/search?term={}&media=music&entity=song&limit=8",
        percent_encode(query.trim())
    )
}

pub fn build_deezer_search_url(query: &str) -> String {
    format!(
        "https://api.deezer.com/search?q={}&limit=8",
        percent_encode(query.trim())
    )
}

pub fn build_genius_search_url(query: &str) -> String {
    format!(
        "https://api.genius.com/search?q={}",
        percent_encode(query.trim())
    )
}

pub fn build_genius_song_url(song_id: u64) -> String {
    format!("https://api.genius.com/songs/{song_id}")
}

/// Generates a clean default online lookup query from existing tags or filename stem.
pub fn default_query_for_track(path: &Path, tags: &TrackTags) -> String {
    if !tags.artist.trim().is_empty() && !tags.title.trim().is_empty() {
        return format!("{} {}", tags.artist.trim(), tags.title.trim());
    }
    if !tags.title.trim().is_empty() {
        return tags.title.trim().to_string();
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    // Clean common filename clutter like leading track numbers, underscores, [Official Audio]
    let mut s = stem.replace('_', " ");
    for pat in [
        "(Official Audio)",
        "(Official Video)",
        "[Official Audio]",
        "[Official Video]",
        "(Official Music Video)",
        "(Lyrics)",
        "(BEAT)",
    ] {
        let lc_s = s.to_ascii_lowercase();
        let lc_p = pat.to_ascii_lowercase();
        if let Some(pos) = lc_s.find(&lc_p) {
            if s.is_char_boundary(pos) && s.is_char_boundary(pos + pat.len()) {
                s.replace_range(pos..pos + pat.len(), " ");
            }
        }
    }
    // Strip leading `"01 - "` / `"01. "` track prefix
    let trimmed = s.trim();
    let cleaned = if let Some((num, rest)) = trimmed
        .split_once(" - ")
        .or_else(|| trimmed.split_once(". "))
    {
        if !num.is_empty() && num.len() <= 3 && num.chars().all(|c| c.is_ascii_digit()) {
            rest.trim()
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn parse_itunes_response(json_str: &str) -> Vec<OnlineTrackMatch> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str) else {
        return Vec::new();
    };
    let Some(arr) = val.get("results").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let title = item
            .get("trackName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let artist = item
            .get("artistName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if title.is_empty() && artist.is_empty() {
            continue;
        }
        let album = item
            .get("collectionName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let year = item
            .get("releaseDate")
            .and_then(|v| v.as_str())
            .map(|s| s.chars().take(4).collect::<String>())
            .filter(|y| y.len() == 4 && y.chars().all(|c| c.is_ascii_digit()))
            .unwrap_or_default();
        let genre = item
            .get("primaryGenreName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let thumb_url = item
            .get("artworkUrl100")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let cover_url = thumb_url
            .as_deref()
            .map(|u| u.replace("100x100bb", "1000x1000bb"));

        out.push(OnlineTrackMatch {
            source: LookupSource::ITunes,
            song_id: None,
            title,
            artist,
            album,
            year,
            genre,
            bpm: None,
            cover_url,
            thumb_url,
            thumb_bytes: None,
        });
    }
    out
}

pub fn parse_deezer_response(json_str: &str) -> Vec<OnlineTrackMatch> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str) else {
        return Vec::new();
    };
    let Some(arr) = val.get("data").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let artist = item
            .get("artist")
            .and_then(|a| a.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if title.is_empty() && artist.is_empty() {
            continue;
        }
        let album_obj = item.get("album");
        let album = album_obj
            .and_then(|a| a.get("title"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let cover_url = album_obj
            .and_then(|a| a.get("cover_xl").or_else(|| a.get("cover_big")))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let thumb_url = album_obj
            .and_then(|a| a.get("cover_medium").or_else(|| a.get("cover_small")))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let bpm = item
            .get("bpm")
            .and_then(|v| v.as_f64())
            .filter(|&b| b >= 40.0 && b <= 260.0)
            .map(|b| b.round().to_string());

        out.push(OnlineTrackMatch {
            source: LookupSource::Deezer,
            song_id: None,
            title,
            artist,
            album,
            year: String::new(),
            genre: String::new(),
            bpm,
            cover_url,
            thumb_url,
            thumb_bytes: None,
        });
    }
    out
}

/// Normalizes Genius API text: strips zero-width invisible characters (`\u{200B}`..`\u{FEFF}`)
/// and turns NBSP (`\u{00A0}`) into regular spaces.
pub fn clean_genius_text(raw: &str) -> String {
    let normalized: String = raw
        .chars()
        .filter(|&c| !matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}'))
        .map(|c| if c == '\u{00A0}' { ' ' } else { c })
        .collect();
    normalized.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Strips Genius artist disambiguation tags such as `(Rap)`, `(Rapper)`, `(Producer)`,
/// `(Singer)`, `(Band)`, `(US)`, `(UK)`, etc. — both trailing and inside multi-artist credits.
pub fn clean_genius_artist(raw: &str) -> String {
    const GENIUS_DISAMBIGUATIONS: &[&str] = &[
        "rap",
        "rapper",
        "hip-hop",
        "hip hop",
        "trap",
        "pop",
        "rock",
        "metal",
        "electronic",
        "edm",
        "indie",
        "r&b",
        "rnb",
        "soul",
        "jazz",
        "folk",
        "country",
        "punk",
        "singer",
        "producer",
        "band",
        "group",
        "duo",
        "dj",
        "musician",
        "artist",
        "composer",
        "vocalist",
        "us",
        "uk",
        "ca",
        "au",
        "jp",
        "kr",
        "fr",
        "de",
        "se",
        "ru",
        "br",
        "it",
        "es",
        "mx",
        "nl",
        "pl",
    ];
    let s = clean_genius_text(raw);
    let mut out = String::with_capacity(s.len());
    let mut rest = s.as_str();
    while let Some(open) = rest.find('(') {
        if let Some(rel_close) = rest[open + 1..].find(')') {
            let inside = rest[open + 1..open + 1 + rel_close].trim();
            let inside_lc = inside.to_ascii_lowercase();
            let is_disambig = GENIUS_DISAMBIGUATIONS
                .iter()
                .any(|&tag| tag == inside_lc);
            if is_disambig {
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

/// Returns `true` iff `url` is a real, non-placeholder HTTPS artwork URL acceptable to Discord RPC.
pub fn is_valid_cover_url(url: &str) -> bool {
    let u = url.trim();
    if !u.starts_with("https://") || u.len() > 256 {
        return false;
    }
    let lc = u.to_ascii_lowercase();
    !lc.contains("default_cover_image") && !lc.contains("default_avatar")
}

pub fn parse_genius_response(json_str: &str) -> Vec<OnlineTrackMatch> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str) else {
        return Vec::new();
    };
    let Some(hits) = val
        .get("response")
        .and_then(|r| r.get("hits"))
        .and_then(|h| h.as_array())
    else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(hits.len());
    for hit in hits {
        let Some(res) = hit.get("result") else {
            continue;
        };
        let title = clean_genius_text(
            res.get("title").and_then(|v| v.as_str()).unwrap_or(""),
        );
        let artist = clean_genius_artist(
            res.get("primary_artist")
                .and_then(|a| a.get("name"))
                .and_then(|v| v.as_str())
                .or_else(|| res.get("artist_names").and_then(|v| v.as_str()))
                .unwrap_or(""),
        );
        if title.is_empty() && artist.is_empty() {
            continue;
        }
        let year = res
            .get("release_date_components")
            .and_then(|c| c.get("year"))
            .and_then(|y| y.as_u64())
            .map(|y| y.to_string())
            .or_else(|| {
                res.get("release_date_for_display")
                    .and_then(|v| v.as_str())
                    .and_then(extract_four_digit_year)
            })
            .unwrap_or_default();
        let cover_url = res
            .get("song_art_image_url")
            .or_else(|| res.get("header_image_url"))
            .and_then(|v| v.as_str())
            .filter(|u| is_valid_cover_url(u))
            .map(str::to_string);
        let thumb_url = res
            .get("song_art_image_thumbnail_url")
            .or_else(|| res.get("header_image_thumbnail_url"))
            .and_then(|v| v.as_str())
            .filter(|u| is_valid_cover_url(u))
            .map(str::to_string);

        let song_id = res.get("id").and_then(|v| v.as_u64());
        out.push(OnlineTrackMatch {
            source: LookupSource::Genius,
            song_id,
            title,
            artist,
            album: String::new(),
            year,
            genre: String::new(),
            bpm: None,
            cover_url,
            thumb_url,
            thumb_bytes: None,
        });
    }
    out
}

/// Extracts `response.song.album.name` from a Genius `/songs/{id}` JSON response.
pub fn parse_genius_song_album(json_str: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(json_str).ok()?;
    val.get("response")
        .and_then(|r| r.get("song"))
        .and_then(|s| s.get("album"))
        .and_then(|a| a.get("name"))
        .and_then(|n| n.as_str())
        .map(clean_genius_text)
        .filter(|s| !s.is_empty())
}

/// Fetches the album name for a Genius song ID using the configured Genius Bearer token.
pub fn fetch_genius_song_album(song_id: u64, genius_token: &str) -> Option<String> {
    let tok = genius_token.trim();
    if tok.is_empty() {
        return None;
    }
    let url = build_genius_song_url(song_id);
    let bytes = winhttp_get_bytes(&url, Some(tok)).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    parse_genius_song_album(&text)
}

fn extract_four_digit_year(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    if bytes.len() < 4 {
        return None;
    }
    for w in bytes.windows(4) {
        if w.iter().all(|b| b.is_ascii_digit()) {
            let candidate = std::str::from_utf8(w).ok()?;
            if let Ok(y) = candidate.parse::<u32>() {
                if (1900..=2099).contains(&y) {
                    return Some(candidate.to_string());
                }
            }
        }
    }
    None
}

/// Parses an `http://` or `https://` URL into `(secure, host, port, path_and_query)`.
pub fn parse_http_url(url: &str) -> Result<(bool, String, u16, String), String> {
    let trimmed = url.trim();
    let (secure, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("Unsupported URL scheme: {trimmed}"));
    };
    let (authority, path_q) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p_str)) if p_str.chars().all(|c| c.is_ascii_digit()) && !p_str.is_empty() => {
            let port = p_str.parse::<u16>().unwrap_or(if secure { 443 } else { 80 });
            (h.to_string(), port)
        }
        _ => (authority.to_string(), if secure { 443 } else { 80 }),
    };
    if host.is_empty() {
        return Err("Empty host in URL".to_string());
    }
    Ok((secure, host, port, path_q.to_string()))
}

/// Native WinHTTP GET request returning raw response bytes (supports HTTPS & optional Bearer token).
#[cfg(windows)]
pub fn winhttp_get_bytes(url: &str, bearer_token: Option<&str>) -> Result<Vec<u8>, String> {
    use std::ffi::c_void;
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Networking::WinHttp::*;

    let (secure, host, port, path_q) = parse_http_url(url)?;

    unsafe {
        let session = WinHttpOpen(
            w!("OpenSound/0.2"),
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
        let flags = if secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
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

        let _ = WinHttpSetTimeouts(req, 6_000, 6_000, 8_000, 8_000);
        let headers = match bearer_token.map(str::trim).filter(|t| !t.is_empty()) {
            Some(tok) => HSTRING::from(format!("Authorization: Bearer {tok}\r\nAccept: application/json\r\n")),
            None => HSTRING::from("Accept: */*\r\n"),
        };

        let send_ok = WinHttpSendRequest(
            req,
            Some(headers.as_wide()),
            None,
            0,
            0,
            0,
        )
        .is_ok();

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
            if status_code == 401 || status_code == 403 {
                Err(format!(
                    "HTTP {status_code} — check your Genius API token in Preferences"
                ))
            } else if status_code >= 400 {
                Err(format!("Online lookup returned HTTP {status_code}"))
            } else {
                let mut out = Vec::new();
                let mut buf = [0u8; 8192];
                // Cap response at 12 MB for safety (high-res cover art or JSON)
                const MAX_BYTES: usize = 12 * 1024 * 1024;
                loop {
                    let mut avail = 0u32;
                    if WinHttpQueryDataAvailable(req, &mut avail).is_err() || avail == 0 {
                        break;
                    }
                    let to_read = (avail as usize).min(buf.len()) as u32;
                    let mut read_n = 0u32;
                    if WinHttpReadData(req, buf.as_mut_ptr() as *mut c_void, to_read, &mut read_n)
                        .is_err()
                        || read_n == 0
                    {
                        break;
                    }
                    if out.len() + read_n as usize > MAX_BYTES {
                        break;
                    }
                    out.extend_from_slice(&buf[..read_n as usize]);
                }
                Ok(out)
            }
        } else {
            Err("Online lookup network request failed".to_string())
        };

        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(conn);
        let _ = WinHttpCloseHandle(session);
        res
    }
}

#[cfg(not(windows))]
pub fn winhttp_get_bytes(_url: &str, _bearer_token: Option<&str>) -> Result<Vec<u8>, String> {
    Err("Online lookup requires Windows WinHTTP".to_string())
}

pub fn download_image_bytes(url: &str) -> Result<Vec<u8>, String> {
    let bytes = winhttp_get_bytes(url, None)?;
    if bytes.len() < 128 {
        return Err("Downloaded image was empty".to_string());
    }
    Ok(bytes)
}

/// Queries the selected provider (`Genius`, `All`, `ITunes`, or `Deezer`) and fetches small
/// preview thumbnails for the top matches in parallel.
///
/// When `provider == LookupProvider::All` and a Genius token is present, Genius matches are
/// ranked first ahead of iTunes and Deezer.
pub fn search_with_provider(
    query: &str,
    provider: LookupProvider,
    genius_token: &str,
) -> Result<Vec<OnlineTrackMatch>, String> {
    let q = query.trim().to_string();
    if q.is_empty() {
        return Err("Enter a song or artist to search.".to_string());
    }
    let tok = genius_token.trim().to_string();

    let mut combined: Vec<OnlineTrackMatch> = match provider {
        LookupProvider::Genius => {
            if tok.is_empty() {
                return Err("Add a Genius API token in Preferences → Integrations first.".to_string());
            }
            let url = build_genius_search_url(&q);
            let bytes = winhttp_get_bytes(&url, Some(&tok))?;
            let text = String::from_utf8(bytes)
                .map_err(|_| "Invalid UTF-8 in Genius response".to_string())?;
            parse_genius_response(&text)
        }
        LookupProvider::ITunes => {
            let url = build_itunes_search_url(&q);
            let bytes = winhttp_get_bytes(&url, None)?;
            let text = String::from_utf8(bytes)
                .map_err(|_| "Invalid UTF-8 in iTunes response".to_string())?;
            parse_itunes_response(&text)
        }
        LookupProvider::Deezer => {
            let url = build_deezer_search_url(&q);
            let bytes = winhttp_get_bytes(&url, None)?;
            let text = String::from_utf8(bytes)
                .map_err(|_| "Invalid UTF-8 in Deezer response".to_string())?;
            parse_deezer_response(&text)
        }
        LookupProvider::All => {
            let q_it = q.clone();
            let h_itunes = thread::spawn(move || {
                let url = build_itunes_search_url(&q_it);
                winhttp_get_bytes(&url, None)
                    .ok()
                    .and_then(|b| String::from_utf8(b).ok())
                    .map(|s| parse_itunes_response(&s))
                    .unwrap_or_default()
            });

            let q_dz = q.clone();
            let h_deezer = thread::spawn(move || {
                let url = build_deezer_search_url(&q_dz);
                winhttp_get_bytes(&url, None)
                    .ok()
                    .and_then(|b| String::from_utf8(b).ok())
                    .map(|s| parse_deezer_response(&s))
                    .unwrap_or_default()
            });

            let h_genius = if !tok.is_empty() {
                let q_gn = q.clone();
                let tok_gn = tok.clone();
                Some(thread::spawn(move || {
                    let url = build_genius_search_url(&q_gn);
                    winhttp_get_bytes(&url, Some(&tok_gn))
                        .ok()
                        .and_then(|b| String::from_utf8(b).ok())
                        .map(|s| parse_genius_response(&s))
                        .unwrap_or_default()
                }))
            } else {
                None
            };

            let genius_res = h_genius
                .and_then(|h| h.join().ok())
                .unwrap_or_default();
            let itunes_res = h_itunes.join().unwrap_or_default();
            let deezer_res = h_deezer.join().unwrap_or_default();

            let mut out = Vec::new();
            // Prioritize Genius matches first whenever a Genius API token is active
            for m in genius_res.into_iter().take(6) {
                out.push(m);
            }
            let max_len = itunes_res.len().max(deezer_res.len());
            for i in 0..max_len {
                if i < itunes_res.len() {
                    out.push(itunes_res[i].clone());
                }
                if i < deezer_res.len() {
                    out.push(deezer_res[i].clone());
                }
                if out.len() >= 12 {
                    break;
                }
            }
            out
        }
    };

    combined.truncate(12);

    // Fetch small thumbnails for up to 10 results in parallel
    let thumb_handles: Vec<_> = combined
        .iter()
        .take(10)
        .enumerate()
        .filter_map(|(idx, m)| {
            let url = m.thumb_url.clone().or_else(|| m.cover_url.clone())?;
            Some((
                idx,
                thread::spawn(move || download_image_bytes(&url).ok()),
            ))
        })
        .collect();
    for (idx, h) in thumb_handles {
        if let Ok(Some(bytes)) = h.join() {
            if let Some(m) = combined.get_mut(idx) {
                m.thumb_bytes = Some(bytes);
            }
        }
    }

    Ok(combined)
}

#[cfg(test)]
#[allow(dead_code)]
pub fn search_all_sources(query: &str, genius_token: &str) -> Result<Vec<OnlineTrackMatch>, String> {
    search_with_provider(query, LookupProvider::All, genius_token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_urls_percent_encode_queries_cleanly() {
        assert_eq!(
            build_itunes_search_url("Frank Ocean Nights"),
            "https://itunes.apple.com/search?term=Frank%20Ocean%20Nights&media=music&entity=song&limit=8"
        );
        assert_eq!(
            build_deezer_search_url("Daft Punk & Pharrell"),
            "https://api.deezer.com/search?q=Daft%20Punk%20%26%20Pharrell&limit=8"
        );
        assert_eq!(
            build_genius_search_url("Playboi Carti"),
            "https://api.genius.com/search?q=Playboi%20Carti"
        );
    }

    #[test]
    fn parse_itunes_upgrades_artwork_to_1000px() {
        let sample = r#"{
            "resultCount": 1,
            "results": [{
                "trackName": "Nights",
                "artistName": "Frank Ocean",
                "collectionName": "Blonde",
                "releaseDate": "2016-08-20T07:00:00Z",
                "primaryGenreName": "R&B/Soul",
                "artworkUrl100": "https://is1-ssl.mzstatic.com/image/thumb/Music/100x100bb.jpg"
            }]
        }"#;
        let matches = parse_itunes_response(sample);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].source, LookupSource::ITunes);
        assert_eq!(matches[0].title, "Nights");
        assert_eq!(matches[0].artist, "Frank Ocean");
        assert_eq!(matches[0].album, "Blonde");
        assert_eq!(matches[0].year, "2016");
        assert_eq!(matches[0].genre, "R&B/Soul");
        assert_eq!(
            matches[0].cover_url.as_deref(),
            Some("https://is1-ssl.mzstatic.com/image/thumb/Music/1000x1000bb.jpg")
        );
    }

    #[test]
    fn parse_deezer_extracts_cover_xl_and_bpm() {
        let sample = r#"{
            "data": [{
                "title": "Get Lucky",
                "bpm": 116.0,
                "artist": { "name": "Daft Punk" },
                "album": {
                    "title": "Random Access Memories",
                    "cover_xl": "https://e-cdns-images.dzcdn.net/images/cover/abc/1000x1000.jpg",
                    "cover_medium": "https://e-cdns-images.dzcdn.net/images/cover/abc/250x250.jpg"
                }
            }]
        }"#;
        let matches = parse_deezer_response(sample);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].source, LookupSource::Deezer);
        assert_eq!(matches[0].artist, "Daft Punk");
        assert_eq!(matches[0].album, "Random Access Memories");
        assert_eq!(matches[0].bpm.as_deref(), Some("116"));
        assert!(matches[0].cover_url.as_deref().unwrap().contains("1000x1000"));
    }

    #[test]
    fn parse_genius_extracts_song_art_and_year() {
        let sample = r#"{
            "response": {
                "hits": [{
                    "result": {
                        "id": 3047141,
                        "title": "Location",
                        "primary_artist": { "name": "Playboi Carti" },
                        "release_date_for_display": "April 14, 2017",
                        "song_art_image_url": "https://images.genius.com/cover.1000x1000x1.png",
                        "song_art_image_thumbnail_url": "https://images.genius.com/cover.300x300x1.png"
                    }
                }]
            }
        }"#;
        let matches = parse_genius_response(sample);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].source, LookupSource::Genius);
        assert_eq!(matches[0].song_id, Some(3047141));
        assert_eq!(matches[0].title, "Location");
        assert_eq!(matches[0].artist, "Playboi Carti");
        assert_eq!(matches[0].year, "2017");
        assert_eq!(
            matches[0].cover_url.as_deref(),
            Some("https://images.genius.com/cover.1000x1000x1.png")
        );
    }

    #[test]
    fn genius_defaults_when_token_configured_and_parses_song_album() {
        assert_eq!(LookupProvider::default_for_token(""), LookupProvider::All);
        assert_eq!(LookupProvider::default_for_token("   "), LookupProvider::All);
        assert_eq!(
            LookupProvider::default_for_token("abc123token"),
            LookupProvider::Genius
        );
        assert_eq!(
            build_genius_song_url(3047141),
            "https://api.genius.com/songs/3047141"
        );
        let song_json = r#"{"response":{"song":{"album":{"name":"Playboi Carti"}}}}"#;
        assert_eq!(
            parse_genius_song_album(song_json).as_deref(),
            Some("Playboi Carti")
        );

        // Genius artist disambiguation tags like (Rap), (Producer), (US) + zero-width spaces stripped
        assert_eq!(clean_genius_artist("Spira Me (Rap)"), "Spira Me");
        assert_eq!(clean_genius_artist("Bladee (Rap)\u{200B}"), "Bladee");
        assert_eq!(
            clean_genius_artist("Spira Me (Rap) & with3r (Producer)"),
            "Spira Me & with3r"
        );
        assert_eq!(clean_genius_artist("Muse (Band)"), "Muse");
        assert_eq!(clean_genius_artist("(Sandy) Alex G"), "(Sandy) Alex G");
    }

    #[test]
    fn url_parser_handles_https_and_ports() {
        let (sec, host, port, path) = parse_http_url("https://api.deezer.com/search?q=test").unwrap();
        assert!(sec);
        assert_eq!(host, "api.deezer.com");
        assert_eq!(port, 443);
        assert_eq!(path, "/search?q=test");
    }
}
