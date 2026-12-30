//! True Multi-Cursor Inline Batch Rename (1:1 port of OpenExplorer's inline rename engine).
//!
//! Selecting 1 or 10+ tracks and/or folders and pressing `F2` (or right-click -> "Rename")
//! immediately turns EVERY selected row's filename into a live inline editable text field
//! with selection highlight + blinking caret. Typing, Backspace, Delete, arrows, Home/End,
//! Ctrl+A, Ctrl+Z, Ctrl+C/X/V edit ALL active items simultaneously in real time!

use crate::dnd;
use crate::glass::WinCtrlShortcuts;
use crate::rename::{sanitize_filename_stem, RenamePreviewItem};
use crate::theme::TahoeTheme;
use eframe::egui::{self, Color32, CornerRadius, Event, FontId, Key, Pos2, Rect, Stroke};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct InlineRenameItem {
    pub orig_path: PathBuf,
    pub is_dir: bool,
    pub text: String,
    pub anchor: usize,
    pub cursor: usize,
}

impl InlineRenameItem {
    pub fn stem_char_len(name: &str, is_dir: bool) -> usize {
        if is_dir {
            return name.chars().count();
        }
        if let Some(dot) = name.rfind('.') {
            if dot > 0 {
                return name[..dot].chars().count();
            }
        }
        name.chars().count()
    }

    pub fn new(path: PathBuf, is_dir: bool) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stem = Self::stem_char_len(&name, is_dir);
        Self {
            orig_path: path,
            is_dir,
            text: name,
            anchor: 0,
            cursor: stem,
        }
    }

    pub fn char_len(&self) -> usize {
        self.text.chars().count()
    }

    fn char_to_byte(s: &str, char_idx: usize) -> usize {
        s.char_indices()
            .nth(char_idx)
            .map(|(b, _)| b)
            .unwrap_or(s.len())
    }

    pub fn sel_range(&self) -> (usize, usize) {
        let len = self.char_len();
        let a = self.anchor.min(len);
        let c = self.cursor.min(len);
        (a.min(c), a.max(c))
    }

    pub fn selected_text(&self) -> &str {
        let (s, e) = self.sel_range();
        let bs = Self::char_to_byte(&self.text, s);
        let be = Self::char_to_byte(&self.text, e);
        &self.text[bs..be]
    }

    pub fn replace_selection(&mut self, insert: &str) {
        let (s, e) = self.sel_range();
        let bs = Self::char_to_byte(&self.text, s);
        let be = Self::char_to_byte(&self.text, e);
        self.text.replace_range(bs..be, insert);
        let next = s + insert.chars().count();
        self.cursor = next;
        self.anchor = next;
    }

    fn prev_word_boundary(&self, from: usize) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = from.min(chars.len());
        while i > 0 && !chars[i - 1].is_alphanumeric() {
            i -= 1;
        }
        while i > 0 && chars[i - 1].is_alphanumeric() {
            i -= 1;
        }
        i
    }

    fn next_word_boundary(&self, from: usize) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = from.min(chars.len());
        while i < chars.len() && !chars[i].is_alphanumeric() {
            i += 1;
        }
        while i < chars.len() && chars[i].is_alphanumeric() {
            i += 1;
        }
        i
    }

    pub fn delete_backward(&mut self, word: bool) {
        let (s, e) = self.sel_range();
        if s != e {
            self.replace_selection("");
            return;
        }
        if self.cursor == 0 {
            return;
        }
        let start = if word {
            self.prev_word_boundary(self.cursor)
        } else {
            self.cursor.saturating_sub(1)
        };
        let bs = Self::char_to_byte(&self.text, start);
        let be = Self::char_to_byte(&self.text, self.cursor);
        self.text.replace_range(bs..be, "");
        self.cursor = start;
        self.anchor = start;
    }

    pub fn delete_forward(&mut self, word: bool) {
        let (s, e) = self.sel_range();
        if s != e {
            self.replace_selection("");
            return;
        }
        let len = self.char_len();
        if self.cursor >= len {
            return;
        }
        let end = if word {
            self.next_word_boundary(self.cursor)
        } else {
            (self.cursor + 1).min(len)
        };
        let bs = Self::char_to_byte(&self.text, self.cursor);
        let be = Self::char_to_byte(&self.text, end);
        self.text.replace_range(bs..be, "");
        self.anchor = self.cursor;
    }

    pub fn move_left(&mut self, shift: bool, word: bool) {
        let (s, e) = self.sel_range();
        if !shift && s != e {
            self.cursor = s;
            self.anchor = s;
            return;
        }
        self.cursor = if word {
            self.prev_word_boundary(self.cursor)
        } else {
            self.cursor.saturating_sub(1)
        };
        if !shift {
            self.anchor = self.cursor;
        }
    }

    pub fn move_right(&mut self, shift: bool, word: bool) {
        let (s, e) = self.sel_range();
        if !shift && s != e {
            self.cursor = e;
            self.anchor = e;
            return;
        }
        let len = self.char_len();
        self.cursor = if word {
            self.next_word_boundary(self.cursor)
        } else {
            (self.cursor + 1).min(len)
        };
        if !shift {
            self.anchor = self.cursor;
        }
    }

    pub fn move_home(&mut self, shift: bool) {
        self.cursor = 0;
        if !shift {
            self.anchor = 0;
        }
    }

    pub fn move_end(&mut self, shift: bool) {
        let len = self.char_len();
        self.cursor = len;
        if !shift {
            self.anchor = len;
        }
    }

    pub fn select_all(&mut self) {
        let len = self.char_len();
        self.anchor = 0;
        self.cursor = len;
    }

    pub fn select_cycle(&mut self, cycle: u8) {
        let len = self.char_len();
        let stem = Self::stem_char_len(&self.text, self.is_dir);
        match cycle % 3 {
            0 => {
                self.anchor = 0;
                self.cursor = stem;
            }
            1 => {
                self.anchor = 0;
                self.cursor = len;
            }
            _ => {
                if stem < len {
                    self.anchor = (stem + 1).min(len);
                    self.cursor = len;
                } else {
                    self.anchor = 0;
                    self.cursor = len;
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct InlineRenameState {
    pub items: Vec<InlineRenameItem>,
    /// `None` => multi-cursor simultaneous editing across ALL selected rows.
    /// `Some(i)` => focused on a single row (after clicking a specific row or pressing Tab/Up/Down).
    pub focused_single: Option<usize>,
    pub started_at: Instant,
    pub last_edit_at: Instant,
    pub undo_history: Vec<Vec<(String, usize, usize)>>,
    pub f2_cycle: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineRenameOutcome {
    Continue,
    Commit,
    Cancel,
}

impl InlineRenameState {
    pub fn new(entries: Vec<(PathBuf, bool)>) -> Option<Self> {
        if entries.is_empty() {
            return None;
        }
        let now = Instant::now();
        let items = entries
            .into_iter()
            .map(|(p, is_dir)| InlineRenameItem::new(p, is_dir))
            .collect();
        Some(Self {
            items,
            focused_single: None,
            started_at: now,
            last_edit_at: now,
            undo_history: Vec::new(),
            f2_cycle: 0,
        })
    }

    pub fn index_of_path(&self, path: &Path) -> Option<usize> {
        let needle = path.to_string_lossy();
        self.items
            .iter()
            .position(|it| it.orig_path.to_string_lossy().eq_ignore_ascii_case(&needle))
    }

    fn snapshot(&self) -> Vec<(String, usize, usize)> {
        self.items
            .iter()
            .map(|it| (it.text.clone(), it.anchor, it.cursor))
            .collect()
    }

    pub fn push_undo(&mut self) {
        let snap = self.snapshot();
        if self.undo_history.last() != Some(&snap) {
            self.undo_history.push(snap);
            if self.undo_history.len() > 64 {
                self.undo_history.remove(0);
            }
        }
    }

    pub fn active_indices(&self) -> Vec<usize> {
        if let Some(idx) = self.focused_single {
            if idx < self.items.len() {
                return vec![idx];
            }
        }
        (0..self.items.len()).collect()
    }

    pub fn is_item_active(&self, idx: usize) -> bool {
        match self.focused_single {
            Some(f) => f == idx,
            None => true,
        }
    }

    pub fn apply_text_insert(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.push_undo();
        for idx in self.active_indices() {
            self.items[idx].replace_selection(text);
        }
        self.last_edit_at = Instant::now();
    }

    pub fn apply_backspace(&mut self, word: bool) {
        self.push_undo();
        for idx in self.active_indices() {
            self.items[idx].delete_backward(word);
        }
        self.last_edit_at = Instant::now();
    }

    pub fn apply_delete(&mut self, word: bool) {
        self.push_undo();
        for idx in self.active_indices() {
            self.items[idx].delete_forward(word);
        }
        self.last_edit_at = Instant::now();
    }

    pub fn apply_select_all(&mut self) {
        for idx in self.active_indices() {
            self.items[idx].select_all();
        }
        self.last_edit_at = Instant::now();
    }

    pub fn apply_move_home(&mut self, shift: bool) {
        for idx in self.active_indices() {
            self.items[idx].move_home(shift);
        }
        self.last_edit_at = Instant::now();
    }

    pub fn apply_move_end(&mut self, shift: bool) {
        for idx in self.active_indices() {
            self.items[idx].move_end(shift);
        }
        self.last_edit_at = Instant::now();
    }

    pub fn apply_move_left(&mut self, shift: bool, word: bool) {
        for idx in self.active_indices() {
            self.items[idx].move_left(shift, word);
        }
        self.last_edit_at = Instant::now();
    }

    pub fn apply_move_right(&mut self, shift: bool, word: bool) {
        for idx in self.active_indices() {
            self.items[idx].move_right(shift, word);
        }
        self.last_edit_at = Instant::now();
    }

    /// Processes keyboard input for the active inline rename session.
    pub fn handle_input(
        &mut self,
        ctx: &egui::Context,
        win_sc: WinCtrlShortcuts,
        wndproc_hooked: bool,
    ) -> InlineRenameOutcome {
        ctx.request_repaint_after(Duration::from_millis(530));

        let (
            key_esc,
            key_enter,
            key_f2,
            key_tab,
            key_up,
            key_down,
            key_left,
            key_right,
            key_home,
            key_end,
            key_bs,
            key_del,
            mods,
            typed_texts,
            ev_copy,
            ev_cut,
            ev_paste,
            key_a,
            key_z,
        ) = ctx.input(|i| {
            let mut texts = Vec::new();
            let mut cp = false;
            let mut ct = false;
            let mut ps: Option<String> = None;
            for ev in &i.events {
                match ev {
                    Event::Text(s) => {
                        let clean: String = s.chars().filter(|c| !c.is_control()).collect();
                        if !clean.is_empty() {
                            texts.push(clean);
                        }
                    }
                    Event::Copy => cp = true,
                    Event::Cut => ct = true,
                    Event::Paste(s) => ps = Some(s.clone()),
                    _ => {}
                }
            }
            (
                i.key_pressed(Key::Escape),
                i.key_pressed(Key::Enter),
                i.key_pressed(Key::F2),
                i.key_pressed(Key::Tab),
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::ArrowRight),
                i.key_pressed(Key::Home),
                i.key_pressed(Key::End),
                i.key_pressed(Key::Backspace),
                i.key_pressed(Key::Delete),
                i.modifiers,
                texts,
                cp,
                ct,
                ps,
                i.modifiers.command && !i.modifiers.shift && i.key_pressed(Key::A),
                i.modifiers.command && !i.modifiers.shift && i.key_pressed(Key::Z),
            )
        });

        if key_esc {
            return InlineRenameOutcome::Cancel;
        }
        if key_enter {
            return InlineRenameOutcome::Commit;
        }

        let mut edited = false;

        if key_f2 {
            self.f2_cycle = (self.f2_cycle + 1) % 3;
            let cyc = self.f2_cycle;
            for idx in self.active_indices() {
                self.items[idx].select_cycle(cyc);
            }
            edited = true;
        } else if key_tab && self.items.len() > 1 {
            let len = self.items.len();
            let next = match self.focused_single {
                None => {
                    if mods.shift {
                        Some(len - 1)
                    } else {
                        Some(0)
                    }
                }
                Some(cur) => {
                    if mods.shift {
                        if cur == 0 {
                            None
                        } else {
                            Some(cur - 1)
                        }
                    } else if cur + 1 >= len {
                        None
                    } else {
                        Some(cur + 1)
                    }
                }
            };
            self.focused_single = next;
            if let Some(i) = next {
                self.items[i].select_cycle(0);
            } else {
                for it in &mut self.items {
                    it.select_cycle(0);
                }
            }
            edited = true;
        } else if key_up {
            if self.items.len() > 1 {
                let next = match self.focused_single {
                    None => 0,
                    Some(cur) => cur.saturating_sub(1),
                };
                self.focused_single = Some(next);
                self.items[next].select_cycle(0);
            } else {
                self.apply_move_home(mods.shift);
            }
            edited = true;
        } else if key_down {
            if self.items.len() > 1 {
                let next = match self.focused_single {
                    None => 0,
                    Some(cur) => (cur + 1).min(self.items.len() - 1),
                };
                self.focused_single = Some(next);
                self.items[next].select_cycle(0);
            } else {
                self.apply_move_end(mods.shift);
            }
            edited = true;
        } else if win_sc.undo || (!wndproc_hooked && key_z) {
            if let Some(prev) = self.undo_history.pop() {
                for (it, (txt, anc, cur)) in self.items.iter_mut().zip(prev.into_iter()) {
                    it.text = txt;
                    it.anchor = anc;
                    it.cursor = cur;
                }
                edited = true;
            }
        } else if win_sc.select_all || key_a {
            self.apply_select_all();
            edited = true;
        } else if win_sc.copy || (!wndproc_hooked && ev_copy) {
            let active = self.active_indices();
            if let Some(&first) = active.first() {
                let sel = self.items[first].selected_text();
                let to_copy = if sel.is_empty() {
                    self.items[first].text.clone()
                } else {
                    sel.to_string()
                };
                if !dnd::set_clipboard_text(&to_copy) {
                    ctx.copy_text(to_copy);
                }
            }
        } else if win_sc.cut || (!wndproc_hooked && ev_cut) {
            let active = self.active_indices();
            if let Some(&first) = active.first() {
                let sel = self.items[first].selected_text().to_string();
                if !sel.is_empty() {
                    if !dnd::set_clipboard_text(&sel) {
                        ctx.copy_text(sel);
                    }
                    self.push_undo();
                    for idx in active {
                        self.items[idx].replace_selection("");
                    }
                    edited = true;
                }
            }
        } else if win_sc.paste || (!wndproc_hooked && ev_paste.is_some()) {
            let pasted = ev_paste.or_else(dnd::get_clipboard_text);
            if let Some(raw) = pasted {
                let clean: String = raw
                    .chars()
                    .filter(|c| !c.is_control() && *c != '\r' && *c != '\n')
                    .collect();
                if !clean.is_empty() {
                    self.apply_text_insert(&clean);
                    edited = true;
                }
            }
        } else {
            if key_left {
                self.apply_move_left(mods.shift, mods.command);
                edited = true;
            }
            if key_right {
                self.apply_move_right(mods.shift, mods.command);
                edited = true;
            }
            if key_home {
                self.apply_move_home(mods.shift);
                edited = true;
            }
            if key_end {
                self.apply_move_end(mods.shift);
                edited = true;
            }
            if key_bs {
                self.apply_backspace(mods.command);
                edited = true;
            }
            if key_del {
                self.apply_delete(mods.command);
                edited = true;
            }
            if !typed_texts.is_empty() && !mods.command && !mods.alt {
                self.push_undo();
                for s in typed_texts {
                    for idx in self.active_indices() {
                        self.items[idx].replace_selection(&s);
                    }
                }
                edited = true;
            }
        }

        if edited {
            self.last_edit_at = Instant::now();
        }
        InlineRenameOutcome::Continue
    }

    /// Converts the finished multi-cursor inline rename session into atomic `RenamePreviewItem`s,
    /// auto-disambiguating colliding names in the same batch (`clip.wav`, `clip (2).wav`, ...).
    pub fn build_commit_preview(&self) -> Vec<RenamePreviewItem> {
        let mut used_lower: HashSet<String> = HashSet::new();
        let old_set: HashSet<String> = self
            .items
            .iter()
            .map(|it| it.orig_path.to_string_lossy().to_ascii_lowercase())
            .collect();
        let mut out = Vec::with_capacity(self.items.len());

        for it in &self.items {
            let old_name = it
                .orig_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let raw_trimmed = it.text.trim();
            if raw_trimmed.is_empty() {
                continue;
            }
            // Sanitize illegal filename chars while preserving extension dot
            let (raw_stem, ext) = if !it.is_dir {
                if let Some(dot) = raw_trimmed.rfind('.') {
                    if dot > 0 {
                        (&raw_trimmed[..dot], &raw_trimmed[dot..])
                    } else {
                        (raw_trimmed, "")
                    }
                } else {
                    (raw_trimmed, "")
                }
            } else {
                (raw_trimmed, "")
            };
            let clean_stem = sanitize_filename_stem(raw_stem);
            if clean_stem.is_empty() {
                continue;
            }
            let parent = it.orig_path.parent().unwrap_or_else(|| Path::new("."));
            let mut candidate = format!("{clean_stem}{ext}");
            let mut key = parent
                .join(&candidate)
                .to_string_lossy()
                .to_ascii_lowercase();
            if !used_lower.insert(key.clone()) {
                let mut n = 2usize;
                loop {
                    candidate = format!("{clean_stem} ({n}){ext}");
                    key = parent
                        .join(&candidate)
                        .to_string_lossy()
                        .to_ascii_lowercase();
                    if used_lower.insert(key.clone()) {
                        break;
                    }
                    n += 1;
                }
            }
            let new_path = parent.join(&candidate);
            let changed = candidate != old_name;
            let conflict = if changed && !old_set.contains(&key) && new_path.exists() {
                Some("Target already exists".to_string())
            } else {
                None
            };
            out.push(RenamePreviewItem {
                old_path: it.orig_path.clone(),
                old_name,
                new_name: candidate,
                new_path,
                changed,
                conflict,
            });
        }
        out
    }
}

/// Paints OpenExplorer's exact inline rename field (live text + selection box + blinking caret)
/// right inside a row's filename rect. Returns clicked character index if clicked inside.
#[allow(clippy::too_many_arguments)]
pub fn paint_inline_rename_field(
    painter: &egui::Painter,
    clip_rect: Rect,
    item: &InlineRenameItem,
    active_cursor: bool,
    last_edit_at: Instant,
    font_sz: f32,
    t: &TahoeTheme,
    clicked_pos: Option<Pos2>,
) -> Option<usize> {
    // Crisp recessed edit highlight backdrop so every active multi-cursor row pops cleanly
    let box_r = clip_rect.shrink2(egui::Vec2::new(0.0, 2.0));
    let field_bg = if t.dark {
        Color32::from_rgba_unmultiplied(20, 20, 24, 210)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 235)
    };
    painter.rect_filled(box_r, CornerRadius::same(4), field_bg);
    painter.rect_stroke(
        box_r,
        CornerRadius::same(4),
        Stroke::new(
            1.0,
            if active_cursor {
                t.accent.gamma_multiply(0.92)
            } else {
                t.border
            },
        ),
        egui::StrokeKind::Inside,
    );

    let inner_clip = box_r.shrink2(egui::Vec2::new(4.0, 0.0));
    let txt_col = if t.dark {
        Color32::from_rgb(245, 245, 248)
    } else {
        Color32::from_rgb(16, 16, 20)
    };
    let sel_bg = if t.dark {
        Color32::from_rgba_unmultiplied(10, 132, 255, 118)
    } else {
        Color32::from_rgba_unmultiplied(0, 122, 255, 68)
    };
    let caret_col = if t.dark {
        Color32::WHITE
    } else {
        Color32::from_rgb(16, 16, 20)
    };

    let galley = painter.layout_no_wrap(item.text.clone(), FontId::proportional(font_sz), txt_col);
    let caret_local_x = galley
        .pos_from_ccursor(egui::text::CCursor::new(item.cursor))
        .min
        .x;
    let avail_w = (inner_clip.width() - 4.0).max(16.0);
    let base_x = if caret_local_x > avail_w - 6.0 {
        inner_clip.left() - (caret_local_x - (avail_w - 6.0))
    } else {
        inner_clip.left()
    };
    let text_origin = Pos2::new(base_x, inner_clip.center().y - galley.size().y * 0.5);
    let clipped = painter.with_clip_rect(inner_clip);

    if active_cursor {
        let (sel_min, sel_max) = item.sel_range();
        if sel_min < sel_max {
            let x0 = text_origin.x
                + galley
                    .pos_from_ccursor(egui::text::CCursor::new(sel_min))
                    .min
                    .x;
            let x1 = text_origin.x
                + galley
                    .pos_from_ccursor(egui::text::CCursor::new(sel_max))
                    .min
                    .x;
            let sel_rect = Rect::from_min_max(
                Pos2::new(x0, text_origin.y - 1.5),
                Pos2::new(x1.max(x0 + 2.0), text_origin.y + galley.size().y + 1.5),
            );
            clipped.rect_filled(sel_rect, CornerRadius::same(2), sel_bg);
        }
    }

    clipped.galley(text_origin, galley.clone(), txt_col);

    if active_cursor {
        let elapsed_ms = last_edit_at.elapsed().as_millis();
        let caret_visible = elapsed_ms < 530 || ((elapsed_ms / 530) % 2 == 0);
        if caret_visible {
            let cx = text_origin.x + caret_local_x;
            clipped.line_segment(
                [
                    Pos2::new(cx, text_origin.y - 1.5),
                    Pos2::new(cx, text_origin.y + galley.size().y + 1.5),
                ],
                Stroke::new(1.5, caret_col),
            );
        }
    }

    if let Some(pos) = clicked_pos {
        if box_r.expand(3.0).contains(pos) {
            let local = pos - text_origin;
            let cur = galley.cursor_from_pos(local);
            return Some(cur.ccursor.index);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_rename_single_item_editing_and_navigation() {
        let mut it = InlineRenameItem::new(PathBuf::from(r"C:\Music\beat_01.wav"), false);
        assert_eq!(it.text, "beat_01.wav");
        // Initial selection covers stem only ("beat_01")
        assert_eq!(it.selected_text(), "beat_01");

        // Typing replaces stem while preserving extension
        it.replace_selection("midnight");
        assert_eq!(it.text, "midnight.wav");
        assert_eq!(it.cursor, 8);

        // Backspace deletes last char of stem
        it.delete_backward(false);
        assert_eq!(it.text, "midnigh.wav");
        assert_eq!(it.cursor, 7);

        // Home + insert prefix
        it.move_home(false);
        assert_eq!(it.cursor, 0);
        it.replace_selection("01_");
        assert_eq!(it.text, "01_midnigh.wav");

        // End + move left
        it.move_end(false);
        assert_eq!(it.cursor, it.char_len());
        it.move_left(false, false);
        assert_eq!(it.cursor, it.char_len() - 1);

        // Ctrl+A selects full filename including extension
        it.select_all();
        assert_eq!(it.selected_text(), "01_midnigh.wav");
    }

    #[test]
    fn inline_rename_multi_cursor_simultaneous_editing_and_disambiguation() {
        let mut st = InlineRenameState::new(vec![
            (PathBuf::from(r"C:\Beats\kick.wav"), false),
            (PathBuf::from(r"C:\Beats\snare.wav"), false),
            (PathBuf::from(r"C:\Beats\Drums"), true),
        ])
        .expect("state");
        assert!(st.focused_single.is_none());
        assert_eq!(st.active_indices(), vec![0, 1, 2]);

        // Move to start on all 3 rows simultaneously and prepend "01_"
        st.apply_move_home(false);
        st.apply_text_insert("01_");
        assert_eq!(st.items[0].text, "01_kick.wav");
        assert_eq!(st.items[1].text, "01_snare.wav");
        assert_eq!(st.items[2].text, "01_Drums");

        // Move to end, backspace once on all 3 rows
        st.apply_move_end(false);
        st.apply_backspace(false);
        assert_eq!(st.items[0].text, "01_kick.wa");
        assert_eq!(st.items[1].text, "01_snare.wa");
        assert_eq!(st.items[2].text, "01_Drum");

        // Restore with Select All + identical stem name -> build_commit_preview disambiguates!
        let mut st2 = InlineRenameState::new(vec![
            (PathBuf::from(r"C:\Beats\a.wav"), false),
            (PathBuf::from(r"C:\Beats\b.wav"), false),
            (PathBuf::from(r"C:\Beats\c.wav"), false),
        ])
        .unwrap();
        st2.apply_text_insert("loop");
        let preview = st2.build_commit_preview();
        let names: Vec<&str> = preview.iter().map(|p| p.new_name.as_str()).collect();
        assert_eq!(names, vec!["loop.wav", "loop (2).wav", "loop (3).wav"]);
    }
}
