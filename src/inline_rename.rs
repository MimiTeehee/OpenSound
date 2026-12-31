//! True Multi-Cursor Inline Batch Rename & Multi-Field Inline Tagging
//! (1:1 port of OpenExplorer's inline rename engine, extended with Tab / Shift+Tab
//! multi-column inline tag editing across `FileName → Title → Artist → Album → BPM → Key`).
//!
//! Selecting 1 or 50+ tracks and/or folders and pressing `F2` (or right-click -> "Rename")
//! immediately turns EVERY selected row into a live multi-cursor inline editor with
//! selection highlight + blinking caret. Pressing `Tab` / `Shift+Tab` advances cleanly
//! across visible editable columns while preserving staged edits in every column until
//! `Enter` commits both tags and filenames atomically (or `Escape` cancels everything).

use crate::dnd;
use crate::glass::WinCtrlShortcuts;
use crate::rename::{sanitize_filename_stem, RenamePreviewItem};
use crate::tags::{TagPatch, TrackTags};
use crate::theme::TahoeTheme;
use eframe::egui::{self, Color32, CornerRadius, Event, FontId, Key, Modifiers, Pos2, Rect, Stroke};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InlineEditField {
    FileName,
    Title,
    Artist,
    Album,
    Bpm,
    Key,
}

impl InlineEditField {
    pub const COUNT: usize = 6;
    pub const ALL: &'static [Self] = &[
        Self::FileName,
        Self::Title,
        Self::Artist,
        Self::Album,
        Self::Bpm,
        Self::Key,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        match self {
            Self::FileName => 0,
            Self::Title => 1,
            Self::Artist => 2,
            Self::Album => 3,
            Self::Bpm => 4,
            Self::Key => 5,
        }
    }

    #[inline]
    pub const fn placeholder(self) -> &'static str {
        match self {
            Self::FileName => "File Name",
            Self::Title => "Title",
            Self::Artist => "Artist",
            Self::Album => "Album",
            Self::Bpm => "BPM",
            Self::Key => "Key",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldBuffer {
    pub orig_text: String,
    pub text: String,
    pub anchor: usize,
    pub cursor: usize,
}

impl FieldBuffer {
    pub fn new(initial: String, select_end: usize) -> Self {
        let len = initial.chars().count();
        Self {
            orig_text: initial.clone(),
            text: initial,
            anchor: 0,
            cursor: select_end.min(len),
        }
    }

    #[inline]
    pub fn is_dirty(&self) -> bool {
        self.text != self.orig_text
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

    pub fn select_filename_cycle(&mut self, is_dir: bool, cycle: u8) {
        let len = self.char_len();
        let stem = InlineRenameItem::stem_char_len(&self.text, is_dir);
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
pub struct InlineRenameItem {
    pub orig_path: PathBuf,
    pub is_dir: bool,
    pub fields: [FieldBuffer; InlineEditField::COUNT],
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

    pub fn new_with_tags(path: PathBuf, is_dir: bool, tags: &TrackTags) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stem = Self::stem_char_len(&name, is_dir);
        let mk_tag = |s: &str| {
            let owned = s.to_string();
            let len = owned.chars().count();
            FieldBuffer::new(owned, len)
        };
        Self {
            orig_path: path,
            is_dir,
            fields: [
                FieldBuffer::new(name, stem),
                mk_tag(&tags.title),
                mk_tag(&tags.artist),
                mk_tag(&tags.album),
                mk_tag(&tags.bpm),
                mk_tag(&tags.key),
            ],
        }
    }

    #[allow(dead_code)]
    pub fn new(path: PathBuf, is_dir: bool) -> Self {
        Self::new_with_tags(path, is_dir, &TrackTags::default())
    }

    #[inline]
    pub fn field(&self, field: InlineEditField) -> &FieldBuffer {
        &self.fields[field.index()]
    }

    #[inline]
    pub fn field_mut(&mut self, field: InlineEditField) -> &mut FieldBuffer {
        &mut self.fields[field.index()]
    }

    #[inline]
    pub fn is_dirty(&self, field: InlineEditField) -> bool {
        self.fields[field.index()].is_dirty()
    }

    #[inline]
    pub fn text(&self, field: InlineEditField) -> &str {
        &self.fields[field.index()].text
    }
}

#[derive(Debug, Clone)]
pub struct InlineRenameState {
    pub items: Vec<InlineRenameItem>,
    pub active_field: InlineEditField,
    /// `None` => multi-cursor simultaneous editing across ALL selected rows.
    /// `Some(i)` => focused on a single row (after clicking a specific row or pressing Up/Down).
    pub focused_single: Option<usize>,
    pub started_at: Instant,
    pub last_edit_at: Instant,
    pub undo_history: Vec<(InlineEditField, Vec<(String, usize, usize)>)>,
    pub f2_cycle: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineRenameOutcome {
    Continue,
    Commit,
    Cancel,
}

impl InlineRenameState {
    pub fn new_with_tags(entries: Vec<(PathBuf, bool, TrackTags)>) -> Option<Self> {
        if entries.is_empty() {
            return None;
        }
        let now = Instant::now();
        let items = entries
            .into_iter()
            .map(|(p, is_dir, tags)| InlineRenameItem::new_with_tags(p, is_dir, &tags))
            .collect();
        Some(Self {
            items,
            active_field: InlineEditField::FileName,
            focused_single: None,
            started_at: now,
            last_edit_at: now,
            undo_history: Vec::new(),
            f2_cycle: 0,
        })
    }

    #[allow(dead_code)]
    pub fn new(entries: Vec<(PathBuf, bool)>) -> Option<Self> {
        Self::new_with_tags(
            entries
                .into_iter()
                .map(|(p, d)| (p, d, TrackTags::default()))
                .collect(),
        )
    }

    pub fn has_any_tracks(&self) -> bool {
        self.items.iter().any(|it| !it.is_dir)
    }

    pub fn index_of_path(&self, path: &Path) -> Option<usize> {
        let needle = path.to_string_lossy();
        self.items
            .iter()
            .position(|it| it.orig_path.to_string_lossy().eq_ignore_ascii_case(&needle))
    }

    fn snapshot_field(&self, field: InlineEditField) -> (InlineEditField, Vec<(String, usize, usize)>) {
        (
            field,
            self.items
                .iter()
                .map(|it| {
                    let b = it.field(field);
                    (b.text.clone(), b.anchor, b.cursor)
                })
                .collect(),
        )
    }

    pub fn push_undo(&mut self) {
        let snap = self.snapshot_field(self.active_field);
        if self.undo_history.last() != Some(&snap) {
            self.undo_history.push(snap);
            if self.undo_history.len() > 64 {
                self.undo_history.remove(0);
            }
        }
    }

    pub fn active_indices(&self) -> Vec<usize> {
        let allow = |idx: usize| -> bool {
            if self.active_field == InlineEditField::FileName {
                true
            } else {
                !self.items[idx].is_dir
            }
        };
        if let Some(idx) = self.focused_single {
            if idx < self.items.len() && allow(idx) {
                return vec![idx];
            }
        }
        (0..self.items.len()).filter(|&i| allow(i)).collect()
    }

    pub fn is_item_active(&self, idx: usize) -> bool {
        if self.active_field != InlineEditField::FileName && self.items.get(idx).is_some_and(|it| it.is_dir) {
            return false;
        }
        match self.focused_single {
            Some(f) => f == idx,
            None => true,
        }
    }

    /// Jumps directly to `field` (for clicks inside another editable column cell or Tab traversal),
    /// selecting the filename stem (for `FileName`) or full field text (for tag fields).
    pub fn switch_to_field(&mut self, field: InlineEditField) {
        if field != InlineEditField::FileName && !self.has_any_tracks() {
            self.active_field = InlineEditField::FileName;
            return;
        }
        self.active_field = field;
        // If single-row focus was on a folder and user Tabbed to a tag column, broaden to active tracks
        if field != InlineEditField::FileName {
            if let Some(f) = self.focused_single {
                if self.items.get(f).is_some_and(|it| it.is_dir) {
                    self.focused_single = None;
                }
            }
        }
        for it in &mut self.items {
            if field != InlineEditField::FileName && it.is_dir {
                continue;
            }
            if field == InlineEditField::FileName {
                let is_dir = it.is_dir;
                it.field_mut(field).select_filename_cycle(is_dir, 0);
            } else {
                it.field_mut(field).select_all();
            }
        }
        self.f2_cycle = 0;
        self.last_edit_at = Instant::now();
    }

    /// Advances (`backwards == false`) or retreats (`backwards == true`) across the row's
    /// visible editable columns (`FileName → Title → Artist → Album → Bpm → Key → FileName`).
    /// For folder-only selections, stays cleanly on `FileName`.
    pub fn cycle_field(&mut self, visible_fields: &[InlineEditField], backwards: bool) {
        if !self.has_any_tracks() {
            self.switch_to_field(InlineEditField::FileName);
            return;
        }
        let candidates: Vec<InlineEditField> = if visible_fields.is_empty() {
            vec![InlineEditField::FileName]
        } else {
            visible_fields.to_vec()
        };
        let next = match candidates.iter().position(|&f| f == self.active_field) {
            Some(pos) => {
                if backwards {
                    candidates[(pos + candidates.len() - 1) % candidates.len()]
                } else {
                    candidates[(pos + 1) % candidates.len()]
                }
            }
            None => candidates[0],
        };
        self.switch_to_field(next);
    }

    pub fn apply_text_insert(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.push_undo();
        let f = self.active_field;
        for idx in self.active_indices() {
            self.items[idx].field_mut(f).replace_selection(text);
        }
        self.last_edit_at = Instant::now();
    }

    pub fn apply_backspace(&mut self, word: bool) {
        self.push_undo();
        let f = self.active_field;
        for idx in self.active_indices() {
            self.items[idx].field_mut(f).delete_backward(word);
        }
        self.last_edit_at = Instant::now();
    }

    pub fn apply_delete(&mut self, word: bool) {
        self.push_undo();
        let f = self.active_field;
        for idx in self.active_indices() {
            self.items[idx].field_mut(f).delete_forward(word);
        }
        self.last_edit_at = Instant::now();
    }

    pub fn apply_select_all(&mut self) {
        let f = self.active_field;
        for idx in self.active_indices() {
            self.items[idx].field_mut(f).select_all();
        }
        self.last_edit_at = Instant::now();
    }

    pub fn apply_move_home(&mut self, shift: bool) {
        let f = self.active_field;
        for idx in self.active_indices() {
            self.items[idx].field_mut(f).move_home(shift);
        }
        self.last_edit_at = Instant::now();
    }

    pub fn apply_move_end(&mut self, shift: bool) {
        let f = self.active_field;
        for idx in self.active_indices() {
            self.items[idx].field_mut(f).move_end(shift);
        }
        self.last_edit_at = Instant::now();
    }

    pub fn apply_move_left(&mut self, shift: bool, word: bool) {
        let f = self.active_field;
        for idx in self.active_indices() {
            self.items[idx].field_mut(f).move_left(shift, word);
        }
        self.last_edit_at = Instant::now();
    }

    pub fn apply_move_right(&mut self, shift: bool, word: bool) {
        let f = self.active_field;
        for idx in self.active_indices() {
            self.items[idx].field_mut(f).move_right(shift, word);
        }
        self.last_edit_at = Instant::now();
    }

    /// Processes keyboard input for the active inline rename / inline tag editing session.
    /// Explicitly consumes `Tab` & `Shift+Tab` so egui never hijacks them for widget focus traversal.
    pub fn handle_input(
        &mut self,
        ctx: &egui::Context,
        win_sc: WinCtrlShortcuts,
        wndproc_hooked: bool,
        visible_fields: &[InlineEditField],
    ) -> InlineRenameOutcome {
        ctx.request_repaint_after(Duration::from_millis(530));

        // Explicitly consume Tab / Shift+Tab BEFORE egui focus traversal can touch them!
        let (tab_fwd, tab_back) = ctx.input_mut(|i| {
            let back = i.consume_key(Modifiers::SHIFT, Key::Tab);
            let fwd = i.consume_key(Modifiers::NONE, Key::Tab);
            (fwd, back)
        });

        let (
            key_esc,
            key_enter,
            key_f2,
            key_tab_fallback,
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

        if tab_back || (key_tab_fallback && mods.shift) {
            self.cycle_field(visible_fields, true);
            edited = true;
        } else if tab_fwd || key_tab_fallback {
            self.cycle_field(visible_fields, false);
            edited = true;
        } else if key_f2 {
            let f = self.active_field;
            if f == InlineEditField::FileName {
                self.f2_cycle = (self.f2_cycle + 1) % 3;
                let cyc = self.f2_cycle;
                for idx in self.active_indices() {
                    let is_dir = self.items[idx].is_dir;
                    self.items[idx]
                        .field_mut(f)
                        .select_filename_cycle(is_dir, cyc);
                }
            } else {
                self.apply_select_all();
            }
            edited = true;
        } else if key_up {
            let eligible: Vec<usize> = (0..self.items.len())
                .filter(|&i| self.active_field == InlineEditField::FileName || !self.items[i].is_dir)
                .collect();
            if eligible.len() > 1 {
                let next = match self.focused_single.and_then(|cur| eligible.iter().position(|&e| e == cur)) {
                    None => eligible[0],
                    Some(pos) => eligible[pos.saturating_sub(1)],
                };
                self.focused_single = Some(next);
                let f = self.active_field;
                if f == InlineEditField::FileName {
                    let is_dir = self.items[next].is_dir;
                    self.items[next].field_mut(f).select_filename_cycle(is_dir, 0);
                } else {
                    self.items[next].field_mut(f).select_all();
                }
            } else {
                self.apply_move_home(mods.shift);
            }
            edited = true;
        } else if key_down {
            let eligible: Vec<usize> = (0..self.items.len())
                .filter(|&i| self.active_field == InlineEditField::FileName || !self.items[i].is_dir)
                .collect();
            if eligible.len() > 1 {
                let next = match self.focused_single.and_then(|cur| eligible.iter().position(|&e| e == cur)) {
                    None => eligible[0],
                    Some(pos) => eligible[(pos + 1).min(eligible.len() - 1)],
                };
                self.focused_single = Some(next);
                let f = self.active_field;
                if f == InlineEditField::FileName {
                    let is_dir = self.items[next].is_dir;
                    self.items[next].field_mut(f).select_filename_cycle(is_dir, 0);
                } else {
                    self.items[next].field_mut(f).select_all();
                }
            } else {
                self.apply_move_end(mods.shift);
            }
            edited = true;
        } else if win_sc.undo || (!wndproc_hooked && key_z) {
            if let Some((field, prev)) = self.undo_history.pop() {
                self.active_field = field;
                for (it, (txt, anc, cur)) in self.items.iter_mut().zip(prev.into_iter()) {
                    let b = it.field_mut(field);
                    b.text = txt;
                    b.anchor = anc;
                    b.cursor = cur;
                }
                edited = true;
            }
        } else if win_sc.select_all || key_a {
            self.apply_select_all();
            edited = true;
        } else if win_sc.copy || (!wndproc_hooked && ev_copy) {
            let active = self.active_indices();
            let f = self.active_field;
            if let Some(&first) = active.first() {
                let buf = self.items[first].field(f);
                let sel = buf.selected_text();
                let to_copy = if sel.is_empty() {
                    buf.text.clone()
                } else {
                    sel.to_string()
                };
                if !dnd::set_clipboard_text(&to_copy) {
                    ctx.copy_text(to_copy);
                }
            }
        } else if win_sc.cut || (!wndproc_hooked && ev_cut) {
            let active = self.active_indices();
            let f = self.active_field;
            if let Some(&first) = active.first() {
                let sel = self.items[first].field(f).selected_text().to_string();
                if !sel.is_empty() {
                    if !dnd::set_clipboard_text(&sel) {
                        ctx.copy_text(sel);
                    }
                    self.push_undo();
                    for idx in active {
                        self.items[idx].field_mut(f).replace_selection("");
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
                let f = self.active_field;
                for s in typed_texts {
                    for idx in self.active_indices() {
                        self.items[idx].field_mut(f).replace_selection(&s);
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

    /// Collects modified per-track `TagPatch`es (`title`, `artist`, `album`, `bpm`, `key`)
    /// staged across all inline-edited columns (ignoring folders and untouched fields).
    pub fn build_tag_commits(&self) -> Vec<(PathBuf, TagPatch)> {
        let mut out = Vec::new();
        for it in &self.items {
            if it.is_dir {
                continue;
            }
            let mut patch = TagPatch::default();
            let mut any = false;
            if it.is_dirty(InlineEditField::Title) {
                patch.title = Some(it.text(InlineEditField::Title).trim().to_string());
                any = true;
            }
            if it.is_dirty(InlineEditField::Artist) {
                patch.artist = Some(it.text(InlineEditField::Artist).trim().to_string());
                any = true;
            }
            if it.is_dirty(InlineEditField::Album) {
                patch.album = Some(it.text(InlineEditField::Album).trim().to_string());
                any = true;
            }
            if it.is_dirty(InlineEditField::Bpm) {
                patch.bpm = Some(it.text(InlineEditField::Bpm).trim().to_string());
                any = true;
            }
            if it.is_dirty(InlineEditField::Key) {
                patch.key = Some(it.text(InlineEditField::Key).trim().to_string());
                any = true;
            }
            if any {
                out.push((it.orig_path.clone(), patch));
            }
        }
        out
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
            let raw_trimmed = it.text(InlineEditField::FileName).trim();
            if raw_trimmed.is_empty() {
                continue;
            }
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

/// Paints OpenExplorer's exact inline edit field (live text + selection box + blinking caret
/// + subtle placeholder hint when empty) right inside any editable column cell.
/// Returns clicked character index if clicked inside.
#[allow(clippy::too_many_arguments)]
pub fn paint_inline_rename_field(
    painter: &egui::Painter,
    clip_rect: Rect,
    buf: &FieldBuffer,
    placeholder: &str,
    active_cursor: bool,
    last_edit_at: Instant,
    font_sz: f32,
    t: &TahoeTheme,
    clicked_pos: Option<Pos2>,
) -> Option<usize> {
    if !clip_rect.is_positive() {
        return None;
    }
    let box_r = clip_rect.shrink2(egui::Vec2::new(0.0, 2.0));
    let field_bg = if t.dark {
        Color32::from_rgba_unmultiplied(20, 20, 24, 215)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 240)
    };
    painter.rect_filled(box_r, CornerRadius::same(4), field_bg);
    painter.rect_stroke(
        box_r.shrink(0.5),
        CornerRadius::same(4),
        Stroke::new(
            1.0,
            if active_cursor {
                t.accent.gamma_multiply(0.92)
            } else {
                t.border
            },
        ),
        egui::StrokeKind::Middle,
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

    let galley = painter.layout_no_wrap(buf.text.clone(), FontId::proportional(font_sz), txt_col);
    let caret_local_x = galley
        .pos_from_ccursor(egui::text::CCursor::new(buf.cursor))
        .min
        .x;
    let avail_w = (inner_clip.width() - 4.0).max(12.0);
    let base_x = if caret_local_x > avail_w - 6.0 {
        inner_clip.left() - (caret_local_x - (avail_w - 6.0))
    } else {
        inner_clip.left()
    };
    let text_origin = Pos2::new(base_x, inner_clip.center().y - galley.size().y * 0.5);
    let clipped = painter.with_clip_rect(inner_clip);

    if buf.text.is_empty() && !placeholder.is_empty() {
        let ph_col = t.secondary.gamma_multiply(0.55);
        clipped.text(
            Pos2::new(inner_clip.left() + 1.0, inner_clip.center().y),
            egui::Align2::LEFT_CENTER,
            placeholder,
            FontId::proportional((font_sz - 0.5).max(9.5)),
            ph_col,
        );
    }

    if active_cursor {
        let (sel_min, sel_max) = buf.sel_range();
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
            let h = galley.size().y.max(font_sz);
            let y0 = inner_clip.center().y - h * 0.5 - 1.0;
            let y1 = inner_clip.center().y + h * 0.5 + 1.0;
            clipped.line_segment([Pos2::new(cx, y0), Pos2::new(cx, y1)], Stroke::new(1.5, caret_col));
        }
    }

    if let Some(pos) = clicked_pos {
        if box_r.expand(2.0).contains(pos) {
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
        let f = InlineEditField::FileName;
        assert_eq!(it.text(f), "beat_01.wav");
        assert_eq!(it.field(f).selected_text(), "beat_01");

        it.field_mut(f).replace_selection("midnight");
        assert_eq!(it.text(f), "midnight.wav");
        assert_eq!(it.field(f).cursor, 8);

        it.field_mut(f).delete_backward(false);
        assert_eq!(it.text(f), "midnigh.wav");
        assert_eq!(it.field(f).cursor, 7);

        it.field_mut(f).move_home(false);
        assert_eq!(it.field(f).cursor, 0);
        it.field_mut(f).replace_selection("01_");
        assert_eq!(it.text(f), "01_midnigh.wav");

        it.field_mut(f).move_end(false);
        assert_eq!(it.field(f).cursor, it.field(f).char_len());
        it.field_mut(f).move_left(false, false);
        assert_eq!(it.field(f).cursor, it.field(f).char_len() - 1);

        it.field_mut(f).select_all();
        assert_eq!(it.field(f).selected_text(), "01_midnigh.wav");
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

        st.apply_move_home(false);
        st.apply_text_insert("01_");
        assert_eq!(st.items[0].text(InlineEditField::FileName), "01_kick.wav");
        assert_eq!(st.items[1].text(InlineEditField::FileName), "01_snare.wav");
        assert_eq!(st.items[2].text(InlineEditField::FileName), "01_Drums");

        st.apply_move_end(false);
        st.apply_backspace(false);
        assert_eq!(st.items[0].text(InlineEditField::FileName), "01_kick.wa");
        assert_eq!(st.items[1].text(InlineEditField::FileName), "01_snare.wa");
        assert_eq!(st.items[2].text(InlineEditField::FileName), "01_Drum");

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

    #[test]
    fn inline_multi_field_tab_shift_tab_preserves_staged_edits_and_skips_hidden() {
        let mut t1 = TrackTags::default();
        t1.title = "Old Title".into();
        t1.artist = "Old Artist".into();
        t1.album = "Old Album".into();
        t1.bpm = "120".into();
        t1.key = "C Minor".into();

        let mut t2 = TrackTags::default();
        t2.title = "Track Two".into();

        let mut st = InlineRenameState::new_with_tags(vec![
            (PathBuf::from(r"C:\Beats\one.wav"), false, t1),
            (PathBuf::from(r"C:\Beats\two.wav"), false, t2),
            (PathBuf::from(r"C:\Beats\SubFolder"), true, TrackTags::default()),
        ])
        .unwrap();

        let all_cols = InlineEditField::ALL;
        assert_eq!(st.active_field, InlineEditField::FileName);

        // Edit FileName on all 3 rows, then Tab -> Title
        st.apply_move_home(false);
        st.apply_text_insert("01_");
        st.cycle_field(all_cols, false);
        assert_eq!(st.active_field, InlineEditField::Title);
        // Folder must be excluded from active_indices on tag fields!
        assert_eq!(st.active_indices(), vec![0, 1]);
        // Typing replaces selected-all title on tracks 0 & 1
        st.apply_text_insert("New Title");

        // Tab -> Artist -> Album -> Bpm -> Key -> FileName
        st.cycle_field(all_cols, false);
        assert_eq!(st.active_field, InlineEditField::Artist);
        st.apply_text_insert("Producer X");

        st.cycle_field(all_cols, false);
        assert_eq!(st.active_field, InlineEditField::Album);
        st.apply_text_insert("Midnight Tape");

        st.cycle_field(all_cols, false);
        assert_eq!(st.active_field, InlineEditField::Bpm);
        st.apply_text_insert("140");

        st.cycle_field(all_cols, false);
        assert_eq!(st.active_field, InlineEditField::Key);
        st.apply_text_insert("F# Minor");

        // Tab wraps cleanly back to FileName
        st.cycle_field(all_cols, false);
        assert_eq!(st.active_field, InlineEditField::FileName);

        // Shift+Tab steps backward to Key -> Bpm
        st.cycle_field(all_cols, true);
        assert_eq!(st.active_field, InlineEditField::Key);
        st.cycle_field(all_cols, true);
        assert_eq!(st.active_field, InlineEditField::Bpm);

        // Hidden column skipping (e.g., narrow window without Artist/Album)
        let narrow_cols = &[
            InlineEditField::FileName,
            InlineEditField::Title,
            InlineEditField::Bpm,
            InlineEditField::Key,
        ];
        st.switch_to_field(InlineEditField::Title);
        st.cycle_field(narrow_cols, false);
        assert_eq!(st.active_field, InlineEditField::Bpm);
        st.cycle_field(narrow_cols, true);
        assert_eq!(st.active_field, InlineEditField::Title);

        // All staged edits across ALL columns remain intact!
        assert_eq!(st.items[0].text(InlineEditField::FileName), "01_one.wav");
        assert_eq!(st.items[2].text(InlineEditField::FileName), "01_SubFolder");
        let tag_commits = st.build_tag_commits();
        assert_eq!(tag_commits.len(), 2); // folder excluded!
        for (_, patch) in &tag_commits {
            assert_eq!(patch.title.as_deref(), Some("New Title"));
            assert_eq!(patch.artist.as_deref(), Some("Producer X"));
            assert_eq!(patch.album.as_deref(), Some("Midnight Tape"));
            assert_eq!(patch.bpm.as_deref(), Some("140"));
            assert_eq!(patch.key.as_deref(), Some("F# Minor"));
        }

        // Folder-only selection stays strictly on FileName even when Tab is pressed
        let mut dir_only = InlineRenameState::new_with_tags(vec![(
            PathBuf::from(r"C:\Beats\OnlyFolder"),
            true,
            TrackTags::default(),
        )])
        .unwrap();
        dir_only.cycle_field(all_cols, false);
        assert_eq!(dir_only.active_field, InlineEditField::FileName);
    }
}
