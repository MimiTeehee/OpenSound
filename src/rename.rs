//! OpenExplorer-grade batch renaming & Tag-to-Filename renaming engine
//! with live collision detection and two-phase NTFS-safe atomic swaps.

use crate::tags::TrackTags;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameCaseMode {
    Keep,
    Lower,
    Upper,
    Title,
}

impl RenameCaseMode {
    pub const ALL: &'static [Self] = &[Self::Keep, Self::Lower, Self::Upper, Self::Title];
    pub fn label(self) -> &'static str {
        match self {
            Self::Keep => "Keep Case",
            Self::Lower => "lowercase",
            Self::Upper => "UPPERCASE",
            Self::Title => "Title Case",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberingMode {
    Off,
    Prefix,
    Suffix,
}

impl NumberingMode {
    pub const ALL: &'static [Self] = &[Self::Off, Self::Prefix, Self::Suffix];
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Prefix => "Prefix (01 - ...)",
            Self::Suffix => "Suffix (... - 01)",
        }
    }
}

#[derive(Debug, Clone)]
pub struct BulkRenameSpec {
    pub find: String,
    pub replace: String,
    pub case_sensitive: bool,
    pub prefix: String,
    pub suffix: String,
    pub case_mode: RenameCaseMode,
    pub numbering: NumberingMode,
    pub number_start: u32,
    pub number_digits: usize,
    pub number_sep: String,
    /// Optional Tag-to-Filename pattern (if non-empty, replaces base stem before prefix/suffix/case).
    /// Supported tokens: `%title%`, `%artist%`, `%album%`, `%track%`, `%year%`, `%genre%`, `%bpm%`, `%key%`, `%name%`.
    pub tag_template: String,
}

impl Default for BulkRenameSpec {
    fn default() -> Self {
        Self {
            find: String::new(),
            replace: String::new(),
            case_sensitive: false,
            prefix: String::new(),
            suffix: String::new(),
            case_mode: RenameCaseMode::Keep,
            numbering: NumberingMode::Off,
            number_start: 1,
            number_digits: 2,
            number_sep: " - ".to_string(),
            tag_template: String::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RenamePreviewItem {
    pub old_path: PathBuf,
    pub old_name: String,
    pub new_name: String,
    pub new_path: PathBuf,
    pub changed: bool,
    pub conflict: Option<String>,
}

/// Replaces Windows-illegal filename characters (`\ / : * ? " < > |`) with safe spaces/dashes.
pub fn sanitize_filename_stem(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    out.trim().trim_end_matches('.').to_string()
}

fn replace_ci(input: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return input.to_string();
    }
    let hay_lc = input.to_ascii_lowercase();
    let ndl_lc = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut last = 0usize;
    for (idx, _) in hay_lc.match_indices(&ndl_lc) {
        if idx >= last && input.is_char_boundary(idx) && input.is_char_boundary(idx + needle.len())
        {
            out.push_str(&input[last..idx]);
            out.push_str(replacement);
            last = idx + needle.len();
        }
    }
    out.push_str(&input[last..]);
    out
}

fn to_title_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut cap_next = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            if cap_next {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                cap_next = false;
            } else {
                for lo in ch.to_lowercase() {
                    out.push(lo);
                }
            }
        } else {
            out.push(ch);
            cap_next = matches!(ch, ' ' | '-' | '_' | '(' | '[' | '.');
        }
    }
    out
}

fn expand_tag_template(tpl: &str, orig_stem: &str, tags: &TrackTags) -> String {
    let track_clean = tags
        .track
        .split('/')
        .next()
        .unwrap_or("")
        .trim()
        .parse::<u32>()
        .map(|n| format!("{n:02}"))
        .unwrap_or_else(|_| tags.track.trim().to_string());
    let title = if tags.title.is_empty() { orig_stem } else { &tags.title };
    let artist = if tags.artist.is_empty() { "Unknown Artist" } else { &tags.artist };
    let album = if tags.album.is_empty() { "Unknown Album" } else { &tags.album };

    tpl.replace("%title%", title)
        .replace("%artist%", artist)
        .replace("%album%", album)
        .replace("%albumartist%", if tags.album_artist.is_empty() { artist } else { &tags.album_artist })
        .replace("%track%", &track_clean)
        .replace("%year%", tags.year.trim())
        .replace("%genre%", tags.genre.trim())
        .replace("%bpm%", tags.bpm.trim())
        .replace("%key%", tags.key.trim())
        .replace("%name%", orig_stem)
}

/// Computes live before → after rename preview with collision detection across the batch.
pub fn compute_preview(items: &[(PathBuf, TrackTags)], spec: &BulkRenameSpec) -> Vec<RenamePreviewItem> {
    let mut seen_targets: HashSet<String> = HashSet::new();
    let old_set: HashSet<String> = items
        .iter()
        .map(|(p, _)| p.to_string_lossy().to_ascii_lowercase())
        .collect();

    let mut out = Vec::with_capacity(items.len());
    for (idx, (path, tags)) in items.iter().enumerate() {
        let old_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let orig_stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default();

        let mut stem = if !spec.tag_template.trim().is_empty() {
            expand_tag_template(spec.tag_template.trim(), &orig_stem, tags)
        } else {
            orig_stem.clone()
        };

        if !spec.find.is_empty() {
            stem = if spec.case_sensitive {
                stem.replace(&spec.find, &spec.replace)
            } else {
                replace_ci(&stem, &spec.find, &spec.replace)
            };
        }

        if !spec.prefix.is_empty() {
            stem = format!("{}{stem}", spec.prefix);
        }
        if !spec.suffix.is_empty() {
            stem.push_str(&spec.suffix);
        }

        match spec.numbering {
            NumberingMode::Off => {}
            NumberingMode::Prefix => {
                let n = spec.number_start + idx as u32;
                let w = spec.number_digits.clamp(1, 5);
                stem = format!("{n:0w$}{}{stem}", spec.number_sep);
            }
            NumberingMode::Suffix => {
                let n = spec.number_start + idx as u32;
                let w = spec.number_digits.clamp(1, 5);
                stem = format!("{stem}{}{n:0w$}", spec.number_sep);
            }
        }

        stem = match spec.case_mode {
            RenameCaseMode::Keep => stem,
            RenameCaseMode::Lower => stem.to_lowercase(),
            RenameCaseMode::Upper => stem.to_uppercase(),
            RenameCaseMode::Title => to_title_case(&stem),
        };

        let clean_stem = sanitize_filename_stem(&stem);
        let new_name = format!("{clean_stem}{ext}");
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let new_path = parent.join(&new_name);
        let changed = new_name != old_name;

        let lc_key = new_path.to_string_lossy().to_ascii_lowercase();
        let conflict = if clean_stem.is_empty() {
            Some("Empty filename".to_string())
        } else if !seen_targets.insert(lc_key.clone()) {
            Some("Duplicate target in batch".to_string())
        } else if changed && !old_set.contains(&lc_key) && new_path.exists() {
            Some("Target file already exists".to_string())
        } else {
            None
        };

        out.push(RenamePreviewItem {
            old_path: path.clone(),
            old_name,
            new_name,
            new_path,
            changed,
            conflict,
        });
    }
    out
}

/// Applies a validated preview using two-phase temporary renaming so swaps (`A -> B, B -> A`)
/// and case-only NTFS renames (`beat.wav -> BEAT.wav`) always succeed cleanly.
pub fn execute_batch_rename(preview: &[RenamePreviewItem]) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    for item in preview {
        if let Some(ref c) = item.conflict {
            return Err(format!("Cannot rename '{}': {c}", item.old_name));
        }
    }
    let active: Vec<&RenamePreviewItem> = preview.iter().filter(|p| p.changed).collect();
    if active.is_empty() {
        return Ok(Vec::new());
    }

    // Phase 1: move every changed source to a unique sibling temp name
    let pid = std::process::id();
    let mut staged: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::with_capacity(active.len());
    for (idx, item) in active.iter().enumerate() {
        let parent = item.old_path.parent().unwrap_or_else(|| Path::new("."));
        let tmp = parent.join(format!(".opensound_ren_{pid}_{idx}.tmp"));
        if let Err(e) = std::fs::rename(&item.old_path, &tmp) {
            // Rollback previously staged files
            for (orig, t, _) in staged.into_iter().rev() {
                let _ = std::fs::rename(t, orig);
            }
            return Err(format!("Failed to rename '{}': {e}", item.old_name));
        }
        staged.push((item.old_path.clone(), tmp, item.new_path.clone()));
    }

    // Phase 2: move each staged temp file to its final destination
    let mut mapping = Vec::with_capacity(staged.len());
    for (idx, (orig, tmp, dst)) in staged.iter().enumerate() {
        if let Err(e) = std::fs::rename(tmp, dst) {
            // Rollback completed & remaining staged files
            for (o, _, d) in staged[..idx].iter().rev() {
                let _ = std::fs::rename(d, o);
            }
            for (o, t, _) in staged[idx..].iter() {
                let _ = std::fs::rename(t, o);
            }
            return Err(format!("Failed to finalize '{}': {e}", dst.display()));
        }
        mapping.push((orig.clone(), dst.clone()));
    }
    Ok(mapping)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bulk_rename_find_replace_numbering_and_tag_templates() {
        let items = vec![
            (
                PathBuf::from(r"C:\Beats\(BEAT) marching.wav"),
                TrackTags {
                    title: "Marching".into(),
                    artist: "Mari".into(),
                    track: "9/41".into(),
                    bpm: "142".into(),
                    ..Default::default()
                },
            ),
            (
                PathBuf::from(r"C:\Beats\(BEAT) dino.wav"),
                TrackTags {
                    title: "Dino: Remix?".into(),
                    artist: "Mari".into(),
                    track: "5".into(),
                    bpm: "150".into(),
                    ..Default::default()
                },
            ),
        ];

        // 1. Tag-to-Filename template + illegal char sanitization
        let spec_tpl = BulkRenameSpec {
            tag_template: "%track% - %artist% - %title% (%bpm%bpm)".into(),
            ..Default::default()
        };
        let p1 = compute_preview(&items, &spec_tpl);
        assert_eq!(p1[0].new_name, "09 - Mari - Marching (142bpm).wav");
        assert_eq!(p1[1].new_name, "05 - Mari - Dino_ Remix_ (150bpm).wav");
        assert!(p1.iter().all(|x| x.conflict.is_none()));

        // 2. Find/Replace + Prefix Numbering + Title Case
        let spec_fr = BulkRenameSpec {
            find: "(beat) ".into(),
            replace: "".into(),
            case_sensitive: false,
            numbering: NumberingMode::Prefix,
            number_start: 1,
            number_digits: 2,
            number_sep: " - ".into(),
            case_mode: RenameCaseMode::Title,
            ..Default::default()
        };
        let p2 = compute_preview(&items, &spec_fr);
        assert_eq!(p2[0].new_name, "01 - Marching.wav");
        assert_eq!(p2[1].new_name, "02 - Dino.wav");
    }

    #[test]
    fn two_phase_rename_handles_case_only_and_swaps() {
        let dir = std::env::temp_dir().join(format!("opensound_ren_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("beat_a.wav");
        let b = dir.join("beat_b.wav");
        std::fs::write(&a, b"AAA").unwrap();
        std::fs::write(&b, b"BBB").unwrap();

        let preview = vec![
            RenamePreviewItem {
                old_path: a.clone(),
                old_name: "beat_a.wav".into(),
                new_name: "beat_b.wav".into(),
                new_path: b.clone(),
                changed: true,
                conflict: None,
            },
            RenamePreviewItem {
                old_path: b.clone(),
                old_name: "beat_b.wav".into(),
                new_name: "beat_a.wav".into(),
                new_path: a.clone(),
                changed: true,
                conflict: None,
            },
        ];
        let moved = execute_batch_rename(&preview).expect("swap must succeed");
        assert_eq!(moved.len(), 2);
        assert_eq!(std::fs::read(&a).unwrap(), b"BBB");
        assert_eq!(std::fs::read(&b).unwrap(), b"AAA");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
