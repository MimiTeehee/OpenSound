//! Universal audio metadata reader/writer powered by `lofty`, with dedicated
//! **dual-chunk WAV tagging** (writes BOTH RIFF `LIST/INFO` AND an embedded
//! RIFF `ID3 ` ID3v2 chunk while preserving PCM `data` bit-for-bit).

use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::{AudioFile, FileType, TaggedFile, TaggedFileExt};
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::{Accessor, ItemKey};
use lofty::probe::Probe;
use lofty::tag::{ItemValue, Tag, TagItem, TagType};
use std::path::Path;

pub const AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "flac", "mp3", "ogg", "opus", "m4a", "aac", "aiff", "aif", "alac", "wma", "wv", "ape",
];

pub const VIDEO_EXTENSIONS: &[&str] = &["mp4", "webm", "mkv", "mov", "avi"];

pub fn is_video_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| VIDEO_EXTENSIONS.iter().any(|&v| ext.eq_ignore_ascii_case(v)))
}

pub fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| AUDIO_EXTENSIONS.iter().any(|&a| ext.eq_ignore_ascii_case(a)))
}

/// True for any supported audio or video media file (used by the Converter & drag-drop).
pub fn is_media_file(path: &Path) -> bool {
    is_audio_file(path) || is_video_file(path)
}

/// True if a file should appear in the player File List given `hide_video_files`.
pub fn is_playable_in_list(path: &Path, hide_video_files: bool) -> bool {
    if is_audio_file(path) {
        true
    } else if is_video_file(path) {
        !hide_video_files
    } else {
        false
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackTags {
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
    pub has_cover: bool,
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct ProbeResult {
    pub tags: TrackTags,
    pub duration_secs: f64,
    pub sample_rate: u32,
    pub channels: u8,
    pub bits_per_sample: Option<u8>,
    pub bitrate_kbps: Option<u32>,
}

/// Optional per-field patch for single or batch multi-file tagging.
/// `None` = preserve existing value on each file; `Some("")` = clear field; `Some(v)` = set field.
#[derive(Debug, Clone, Default)]
pub struct TagPatch {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track: Option<String>,
    pub disc: Option<String>,
    pub year: Option<String>,
    pub genre: Option<String>,
    pub bpm: Option<String>,
    pub key: Option<String>,
    pub comment: Option<String>,
    /// `Some(Some(bytes))` sets cover art, `Some(None)` removes cover art, `None` keeps existing.
    pub cover_art: Option<Option<Vec<u8>>>,
}

fn read_item_str(tag: &Tag, key: ItemKey) -> Option<String> {
    tag.get_string(&key)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn extract_from_tag(tag: &Tag, dst: &mut TrackTags) {
    if dst.title.is_empty() {
        if let Some(v) = tag.title() {
            dst.title = v.trim().to_string();
        }
    }
    if dst.artist.is_empty() {
        if let Some(v) = tag.artist() {
            dst.artist = v.trim().to_string();
        }
    }
    if dst.album.is_empty() {
        if let Some(v) = tag.album() {
            dst.album = v.trim().to_string();
        }
    }
    if dst.album_artist.is_empty() {
        if let Some(v) = read_item_str(tag, ItemKey::AlbumArtist) {
            dst.album_artist = v;
        }
    }
    if dst.track.is_empty() {
        if let Some(tr) = tag.track() {
            dst.track = match tag.track_total() {
                Some(tot) if tot > 0 => format!("{tr}/{tot}"),
                _ => tr.to_string(),
            };
        } else if let Some(v) = read_item_str(tag, ItemKey::TrackNumber) {
            dst.track = v;
        }
    }
    if dst.disc.is_empty() {
        if let Some(d) = tag.disk() {
            dst.disc = match tag.disk_total() {
                Some(tot) if tot > 0 => format!("{d}/{tot}"),
                _ => d.to_string(),
            };
        }
    }
    if dst.year.is_empty() {
        if let Some(y) = tag.year() {
            dst.year = y.to_string();
        } else if let Some(v) = read_item_str(tag, ItemKey::RecordingDate)
            .or_else(|| read_item_str(tag, ItemKey::Year))
        {
            dst.year = v;
        }
    }
    if dst.genre.is_empty() {
        if let Some(v) = tag.genre() {
            dst.genre = v.trim().to_string();
        }
    }
    if dst.bpm.is_empty() {
        if let Some(v) = read_item_str(tag, ItemKey::Bpm)
            .or_else(|| read_item_str(tag, ItemKey::IntegerBpm))
        {
            dst.bpm = v;
        }
    }
    if dst.key.is_empty() {
        if let Some(v) = read_item_str(tag, ItemKey::InitialKey) {
            dst.key = v;
        }
    }
    if dst.comment.is_empty() {
        if let Some(v) = tag.comment() {
            dst.comment = v.trim().to_string();
        }
    }
    if !dst.has_cover && !tag.pictures().is_empty() {
        dst.has_cover = true;
    }
}

/// Opens an audio file by inspecting its **actual container magic bytes first**
/// (`Probe::open(path)?.guess_file_type()?.read()`), falling back to extension-based reading.
///
/// This seamlessly handles misnamed downloads—such as AAC/MP4 (`ftypisom`) tracks saved with
/// a `.mp3` extension—so both metadata probing and tag writing work reliably without error.
fn open_tagged_file_smart(path: &Path, opts: ParseOptions) -> Result<TaggedFile, String> {
    if let Ok(probe) = Probe::open(path) {
        if let Ok(guessed) = probe.options(opts).guess_file_type() {
            if let Ok(tf) = guessed.read() {
                return Ok(tf);
            }
        }
    }
    Probe::open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?
        .options(opts)
        .read()
        .map_err(|e| format!("read {}: {e}", path.display()))
}

/// Fast metadata + audio properties probe for the file list table and tag editor.
pub fn probe_file(path: &Path) -> ProbeResult {
    let Ok(tf) = open_tagged_file_smart(path, ParseOptions::new().read_cover_art(false)) else {
        return ProbeResult::default();
    };
    let props = tf.properties();
    let mut tags = TrackTags::default();

    // Prefer ID3v2 first on WAV/MP3/AIFF (full Unicode + BPM/Key/Cover),
    // then fill any remaining empty fields from primary/RiffInfo/other tags.
    if let Some(id3) = tf.tag(TagType::Id3v2) {
        extract_from_tag(id3, &mut tags);
    }
    if let Some(primary) = tf.primary_tag() {
        extract_from_tag(primary, &mut tags);
    }
    if let Some(riff) = tf.tag(TagType::RiffInfo) {
        extract_from_tag(riff, &mut tags);
    }
    for t in tf.tags() {
        extract_from_tag(t, &mut tags);
    }

    ProbeResult {
        tags,
        duration_secs: props.duration().as_secs_f64(),
        sample_rate: props.sample_rate().unwrap_or(0),
        channels: props.channels().unwrap_or(0),
        bits_per_sample: props.bit_depth(),
        bitrate_kbps: props.audio_bitrate().or_else(|| props.overall_bitrate()),
    }
}

/// Reads embedded cover art image bytes (if present) from any tagged audio file (including WAV ID3v2).
pub fn read_cover_art(path: &Path) -> Option<Vec<u8>> {
    let tf = open_tagged_file_smart(path, ParseOptions::new().read_properties(false)).ok()?;
    for tag in tf.tags() {
        if let Some(pic) = tag.pictures().first() {
            return Some(pic.data().to_vec());
        }
    }
    None
}

fn set_or_remove_text(tag: &mut Tag, key: ItemKey, val: &str) {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        tag.remove_key(&key);
    } else {
        tag.insert(TagItem::new(key, ItemValue::Text(trimmed.to_string())));
    }
}

fn apply_fields_to_tag(tag: &mut Tag, patch: &TagPatch, is_riff_info: bool) {
    if let Some(ref v) = patch.title {
        let t = v.trim();
        if t.is_empty() {
            tag.remove_title();
        } else {
            tag.set_title(t.to_string());
        }
    }
    if let Some(ref v) = patch.artist {
        let t = v.trim();
        if t.is_empty() {
            tag.remove_artist();
        } else {
            tag.set_artist(t.to_string());
        }
    }
    if let Some(ref v) = patch.album {
        let t = v.trim();
        if t.is_empty() {
            tag.remove_album();
        } else {
            tag.set_album(t.to_string());
        }
    }
    if let Some(ref v) = patch.genre {
        let t = v.trim();
        if t.is_empty() {
            tag.remove_genre();
        } else {
            tag.set_genre(t.to_string());
        }
    }
    if let Some(ref v) = patch.comment {
        let t = v.trim();
        if t.is_empty() {
            tag.remove_comment();
        } else {
            tag.set_comment(t.to_string());
        }
    }
    if let Some(ref v) = patch.year {
        let t = v.trim();
        if t.is_empty() {
            tag.remove_year();
            tag.remove_key(&ItemKey::RecordingDate);
        } else if let Ok(y) = t.chars().take(4).collect::<String>().parse::<u32>() {
            tag.set_year(y);
        } else {
            set_or_remove_text(tag, ItemKey::RecordingDate, t);
        }
    }
    if let Some(ref v) = patch.track {
        let t = v.trim();
        if t.is_empty() {
            tag.remove_track();
            tag.remove_track_total();
        } else if let Some((a, b)) = t.split_once('/') {
            if let Ok(tr) = a.trim().parse::<u32>() {
                tag.set_track(tr);
            }
            if let Ok(tot) = b.trim().parse::<u32>() {
                tag.set_track_total(tot);
            }
        } else if let Ok(tr) = t.parse::<u32>() {
            tag.set_track(tr);
            tag.remove_track_total();
        }
    }

    // Extended fields supported cleanly on ID3v2 / Vorbis / MP4 (skipped on minimal RIFF INFO)
    if !is_riff_info {
        if let Some(ref v) = patch.album_artist {
            set_or_remove_text(tag, ItemKey::AlbumArtist, v);
        }
        if let Some(ref v) = patch.disc {
            let t = v.trim();
            if t.is_empty() {
                tag.remove_disk();
                tag.remove_disk_total();
            } else if let Some((a, b)) = t.split_once('/') {
                if let Ok(d) = a.trim().parse::<u32>() {
                    tag.set_disk(d);
                }
                if let Ok(tot) = b.trim().parse::<u32>() {
                    tag.set_disk_total(tot);
                }
            } else if let Ok(d) = t.parse::<u32>() {
                tag.set_disk(d);
                tag.remove_disk_total();
            }
        }
        if let Some(ref v) = patch.bpm {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                tag.remove_key(&ItemKey::Bpm);
                tag.remove_key(&ItemKey::IntegerBpm);
            } else if matches!(tag.tag_type(), TagType::Id3v2 | TagType::Mp4Ilst) {
                // Standard ID3v2 `TBPM` and MP4 `tmpo` frames map to `ItemKey::IntegerBpm` in lofty
                let int_val = trimmed
                    .parse::<f64>()
                    .map(|f| f.round().max(0.0) as u32)
                    .map(|n| n.to_string())
                    .unwrap_or_else(|_| trimmed.to_string());
                set_or_remove_text(tag, ItemKey::IntegerBpm, &int_val);
            } else {
                set_or_remove_text(tag, ItemKey::Bpm, trimmed);
            }
        }
        if let Some(ref v) = patch.key {
            set_or_remove_text(tag, ItemKey::InitialKey, v);
        }
        if let Some(ref cover_opt) = patch.cover_art {
            tag.remove_picture_type(PictureType::CoverFront);
            while !tag.pictures().is_empty() {
                tag.remove_picture(0);
            }
            if let Some(bytes) = cover_opt {
                let mime = detect_image_mime(bytes);
                let pic = Picture::new_unchecked(
                    PictureType::CoverFront,
                    Some(mime),
                    None,
                    bytes.clone(),
                );
                tag.push_picture(pic);
            }
        }
    } else {
        set_or_remove_text(tag, ItemKey::EncoderSoftware, "OpenSound");
    }
}

fn detect_image_mime(bytes: &[u8]) -> MimeType {
    if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        MimeType::Png
    } else if bytes.starts_with(b"GIF8") {
        MimeType::Gif
    } else if bytes.starts_with(b"BM") {
        MimeType::Bmp
    } else {
        MimeType::Jpeg
    }
}

/// Saves `patch` to `path`.
///
/// For **WAV files**, writes **both** `TagType::Id3v2` (RIFF `ID3 ` sub-chunk —
/// supporting full Unicode, BPM, Key, Album Artist, and embedded Cover Art)
/// **and** `TagType::RiffInfo` (RIFF `LIST/INFO` chunk — for universal Windows
/// Explorer / DAW compatibility).
pub fn write_tag_patch(path: &Path, patch: &TagPatch) -> Result<(), String> {
    let mut tf = open_tagged_file_smart(path, ParseOptions::new())?;
    let ftype = tf.file_type();

    if ftype == FileType::Wav {
        // 1. Primary WAV extended tag: embedded ID3v2 chunk (`ID3 `)
        if tf.tag(TagType::Id3v2).is_none() {
            tf.insert_tag(Tag::new(TagType::Id3v2));
        }
        if let Some(id3) = tf.tag_mut(TagType::Id3v2) {
            apply_fields_to_tag(id3, patch, false);
        }

        // 2. Standard Windows / DAW WAV tag: RIFF `LIST/INFO` chunk
        if tf.tag(TagType::RiffInfo).is_none() {
            tf.insert_tag(Tag::new(TagType::RiffInfo));
        }
        if let Some(riff) = tf.tag_mut(TagType::RiffInfo) {
            apply_fields_to_tag(riff, patch, true);
        }

        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| format!("open WAV {}: {e}", path.display()))?;
        tf.save_to(&mut file, WriteOptions::default())
            .map_err(|e| format!("save WAV {}: {e}", path.display()))?;
        return Ok(());
    }

    let primary_ty = tf.primary_tag_type();
    if tf.tag(primary_ty).is_none() {
        tf.insert_tag(Tag::new(primary_ty));
    }
    if let Some(tag) = tf.tag_mut(primary_ty) {
        apply_fields_to_tag(tag, patch, false);
    }
    // Use `save_to(&mut File)` with `tf.file_type()` already probed by magic bytes so lofty
    // writes the container's true format (e.g. MP4 `ilst` atoms even if extension is `.mp3`!).
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    tf.save_to(&mut file, WriteOptions::default())
        .map_err(|e| format!("save {}: {e}", path.display()))
}

/// Parses common music filename conventions into tags (for "Guess Tags from Filename"):
/// - `"01 - Artist - Title"` / `"01. Artist - Title"`
/// - `"Artist - Title"`
/// - `"(BEAT) MARCHING"` -> genre = `"BEAT"`, title = `"MARCHING"`
pub fn guess_tags_from_filename(path: &Path) -> TagPatch {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    if stem.is_empty() {
        return TagPatch::default();
    }
    let mut patch = TagPatch::default();

    // Check leading tag prefix like `(BEAT) MARCHING` or `[EDM] Track Name`
    let mut rest = stem;
    if let Some(after_open) = rest.strip_prefix('(') {
        if let Some((tag, tail)) = after_open.split_once(')') {
            let tag_t = tag.trim();
            let tail_t = tail.trim();
            if !tag_t.is_empty() && !tail_t.is_empty() {
                patch.genre = Some(tag_t.to_string());
                rest = tail_t;
            }
        }
    }

    // Check leading track number: `"01 - ..."` or `"01. ..."`
    if let Some((num, tail)) = rest.split_once(" - ") {
        if !num.is_empty() && num.len() <= 3 && num.chars().all(|c| c.is_ascii_digit()) {
            patch.track = Some(num.trim_start_matches('0').max("0").to_string());
            rest = tail.trim();
        }
    } else if let Some((num, tail)) = rest.split_once(". ") {
        if !num.is_empty() && num.len() <= 3 && num.chars().all(|c| c.is_ascii_digit()) {
            patch.track = Some(num.trim_start_matches('0').max("0").to_string());
            rest = tail.trim();
        }
    }

    // Check `"Artist - Title"`
    if let Some((artist, title)) = rest.split_once(" - ") {
        let a = artist.trim();
        let t = title.trim();
        if !a.is_empty() && !t.is_empty() {
            patch.artist = Some(a.to_string());
            patch.title = Some(t.to_string());
            return patch;
        }
    }

    patch.title = Some(rest.to_string());
    patch
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_minimal_pcm_wav(pcm_samples: &[i16]) -> Vec<u8> {
        let data_bytes = (pcm_samples.len() * 2) as u32;
        let riff_size = 4 + (8 + 16) + (8 + data_bytes);
        let mut out = Vec::with_capacity((riff_size + 8) as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&riff_size.to_le_bytes());
        out.extend_from_slice(b"WAVE");
        // fmt chunk (16-bit, 48000 Hz, Stereo PCM)
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&2u16.to_le_bytes()); // 2 channels
        out.extend_from_slice(&48_000u32.to_le_bytes()); // 48 kHz
        out.extend_from_slice(&(48_000u32 * 4).to_le_bytes()); // byte rate
        out.extend_from_slice(&4u16.to_le_bytes()); // block align
        out.extend_from_slice(&16u16.to_le_bytes()); // bits/sample
        // data chunk
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        for &s in pcm_samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    #[test]
    fn wav_dual_tag_writes_both_id3v2_and_riff_info_and_preserves_pcm() {
        let tmp = std::env::temp_dir().join(format!("opensound_wav_tag_test_{}.wav", std::process::id()));
        let pcm: Vec<i16> = (0..4800).map(|i| ((i * 37) % 10_000) as i16).collect();
        let orig = build_minimal_pcm_wav(&pcm);
        let orig_pcm_slice: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        std::fs::write(&tmp, &orig).unwrap();

        let patch = TagPatch {
            title: Some("MARCHING (日本語)".to_string()),
            artist: Some("Mari".to_string()),
            album: Some("2026 Beats".to_string()),
            album_artist: Some("Mari".to_string()),
            track: Some("9/41".to_string()),
            year: Some("2026".to_string()),
            genre: Some("Beat".to_string()),
            bpm: Some("142".to_string()),
            key: Some("Fm".to_string()),
            comment: Some("Tagged in OpenSound".to_string()),
            ..Default::default()
        };
        write_tag_patch(&tmp, &patch).expect("WAV dual-tag write must succeed");

        // Verify BOTH ID3v2 AND RIFF LIST/INFO tags exist inside the saved WAV!
        let tf = lofty::read_from_path(&tmp).expect("re-read tagged WAV");
        let id3 = tf.tag(TagType::Id3v2).expect("WAV must contain embedded ID3v2 chunk");
        let riff = tf.tag(TagType::RiffInfo).expect("WAV must contain RIFF LIST/INFO chunk");
        assert_eq!(id3.title().as_deref(), Some("MARCHING (日本語)"));
        assert_eq!(id3.artist().as_deref(), Some("Mari"));
        assert_eq!(
            id3.get_string(&ItemKey::IntegerBpm)
                .or_else(|| id3.get_string(&ItemKey::Bpm)),
            Some("142")
        );
        assert_eq!(id3.get_string(&ItemKey::InitialKey), Some("Fm"));
        assert_eq!(riff.artist().as_deref(), Some("Mari"));
        assert_eq!(riff.album().as_deref(), Some("2026 Beats"));

        // Verify probe_file reads all fields cleanly
        let probed = probe_file(&tmp);
        assert_eq!(probed.tags.title, "MARCHING (日本語)");
        assert_eq!(probed.tags.bpm, "142");
        assert_eq!(probed.tags.key, "Fm");
        assert_eq!(probed.tags.track, "9/41");

        // Verify raw PCM audio bytes inside the `data` chunk are 100% bit-for-bit intact!
        let saved = std::fs::read(&tmp).unwrap();
        assert!(
            saved.windows(orig_pcm_slice.len()).any(|w| w == orig_pcm_slice.as_slice()),
            "PCM audio payload must be bit-for-bit untouched after WAV tagging"
        );
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn guess_tags_from_filename_handles_beats_and_standard_tracks() {
        let p1 = guess_tags_from_filename(Path::new("(BEAT) MARCHING.wav"));
        assert_eq!(p1.genre.as_deref(), Some("BEAT"));
        assert_eq!(p1.title.as_deref(), Some("MARCHING"));

        let p2 = guess_tags_from_filename(Path::new("03 - Lucy Bedroque - I Am.mp3"));
        assert_eq!(p2.track.as_deref(), Some("3"));
        assert_eq!(p2.artist.as_deref(), Some("Lucy Bedroque"));
        assert_eq!(p2.title.as_deref(), Some("I Am"));
    }

    #[test]
    fn smart_tag_probe_and_write_handles_misnamed_container_with_parens_and_dots() {
        // Simulates a container saved with a mismatched `.mp3` extension and `(Prod. with3r)` in the filename
        let tmp = std::env::temp_dir().join(format!(
            "Spira Me - PhD (Prod. with3r) _{}.mp3",
            std::process::id()
        ));
        let pcm: Vec<i16> = (0..2400).map(|i| ((i * 23) % 8000) as i16).collect();
        std::fs::write(&tmp, build_minimal_pcm_wav(&pcm)).unwrap();

        let patch = TagPatch {
            title: Some("PhD".to_string()),
            artist: Some("Spira Me".to_string()),
            album: Some("Single".to_string()),
            ..Default::default()
        };
        write_tag_patch(&tmp, &patch)
            .expect("content-sniffed write_tag_patch must succeed even on misnamed .mp3 container");

        let probed = probe_file(&tmp);
        assert_eq!(probed.tags.title, "PhD");
        assert_eq!(probed.tags.artist, "Spira Me");
        assert_eq!(probed.tags.album, "Single");
        let _ = std::fs::remove_file(&tmp);
    }
}
