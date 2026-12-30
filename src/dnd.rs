//! Native Win32 OLE Drag-and-Drop (`DoDragDrop` via `IShellFolder::GetUIObjectOf`)
//! and native Windows Explorer `CF_HDROP` + `Preferred DropEffect` file clipboard helpers
//! for OpenSound (battle-tested pattern matching OpenExplorer's `dnd.rs`).

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExternalDragOutcome {
    pub dropped: bool,
    pub moved: bool,
}

/// Filters `paths` to existing filesystem items and deduplicates case-insensitively
/// while preserving selection order.
pub fn sanitize_drag_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::with_capacity(paths.len());
    for p in paths {
        if p.as_os_str().is_empty() || !p.exists() {
            continue;
        }
        let key = p.to_string_lossy();
        if !out
            .iter()
            .any(|existing| existing.to_string_lossy().eq_ignore_ascii_case(&key))
        {
            out.push(p.clone());
        }
    }
    out
}

/// Filters `paths` to those sharing the same parent directory as `paths[0]`
/// so `SHBindToParent` + `IShellFolder::GetUIObjectOf` succeeds cleanly for multi-file drags.
pub fn same_parent_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let Some(first) = paths.first() else {
        return Vec::new();
    };
    let Some(first_parent) = first.parent() else {
        return vec![first.clone()];
    };
    let parent_str = first_parent.to_string_lossy();
    paths
        .iter()
        .filter(|p| {
            p.parent()
                .map(|par| par.to_string_lossy().eq_ignore_ascii_case(&parent_str))
                .unwrap_or(false)
        })
        .cloned()
        .collect()
}

/// Builds a Windows `CF_HDROP` UTF-16LE path payload (null-separated, double-null-terminated).
pub fn build_dropfiles_wide_buf(paths: &[PathBuf]) -> Vec<u16> {
    let mut wide_buf: Vec<u16> = Vec::new();
    for p in paths {
        if p.as_os_str().is_empty() {
            continue;
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            wide_buf.extend(p.as_os_str().encode_wide());
        }
        #[cfg(not(windows))]
        {
            wide_buf.extend(p.to_string_lossy().encode_utf16());
        }
        wide_buf.push(0);
    }
    if !wide_buf.is_empty() {
        wide_buf.push(0); // double null terminator
    }
    wide_buf
}

/// True if `candidate_dir` is a valid drop target for moving/copying `drag_paths`
/// (not empty, is a directory, not one of the dragged paths, not inside a dragged directory,
/// and not already the direct parent of every dragged item).
pub fn is_valid_internal_drop_dir(candidate_dir: &Path, drag_paths: &[PathBuf]) -> bool {
    if drag_paths.is_empty() || !candidate_dir.is_dir() {
        return false;
    }
    let cand_lc = candidate_dir
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase();
    let mut all_same_parent = true;
    for src in drag_paths {
        let src_lc = src
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_ascii_lowercase();
        if cand_lc == src_lc {
            return false;
        }
        // Prevent dropping a folder inside itself
        if src.is_dir() {
            let prefix = format!("{src_lc}\\");
            if cand_lc.starts_with(&prefix) {
                return false;
            }
        }
        let parent_matches = src
            .parent()
            .map(|par| {
                par.to_string_lossy()
                    .trim_end_matches(['\\', '/'])
                    .eq_ignore_ascii_case(&cand_lc)
            })
            .unwrap_or(false);
        if !parent_matches {
            all_same_parent = false;
        }
    }
    !all_same_parent
}

#[cfg(windows)]
mod win_dnd {
    use super::{
        build_dropfiles_wide_buf, same_parent_paths, sanitize_drag_paths, ExternalDragOutcome,
    };
    use std::ffi::{c_void, OsStr};
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use windows::core::{implement, HRESULT, PCWSTR};
    use windows::Win32::Foundation::{
        BOOL, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, HWND, POINT, RECT,
        S_OK,
    };
    use windows::Win32::System::Com::{CoTaskMemFree, IDataObject};
    use windows::Win32::System::Ole::{
        DoDragDrop, IDropSource, IDropSource_Impl, OleInitialize, DROPEFFECT, DROPEFFECT_COPY,
        DROPEFFECT_LINK, DROPEFFECT_MOVE,
    };
    use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
    use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        ILFindLastID, IShellFolder, SHBindToParent, SHParseDisplayName,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect};

    fn to_wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    #[implement(IDropSource)]
    struct OpenSoundDropSource;

    impl IDropSource_Impl for OpenSoundDropSource_Impl {
        fn QueryContinueDrag(
            &self,
            fescapepressed: BOOL,
            grfkeystate: MODIFIERKEYS_FLAGS,
        ) -> HRESULT {
            if fescapepressed.as_bool() {
                return DRAGDROP_S_CANCEL;
            }
            if (grfkeystate.0 & MK_LBUTTON.0) == 0 {
                return DRAGDROP_S_DROP;
            }
            S_OK
        }

        fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }

    /// Returns true if the OS cursor is currently outside or within a generous 10px edge margin
    /// of the main window bounds.
    pub fn is_cursor_near_or_outside_window(hwnd_raw: isize) -> bool {
        if hwnd_raw == 0 {
            return false;
        }
        unsafe {
            let hwnd = HWND(hwnd_raw as *mut c_void);
            let mut pt = POINT::default();
            let mut rc = RECT::default();
            if GetCursorPos(&mut pt).is_ok() && GetWindowRect(hwnd, &mut rc).is_ok() {
                let margin = 10;
                return pt.x <= rc.left + margin
                    || pt.x >= rc.right - margin
                    || pt.y <= rc.top + margin
                    || pt.y >= rc.bottom - margin;
            }
        }
        false
    }

    /// Initiates a native Windows Explorer OLE `DoDragDrop` operation for `paths` so the user
    /// can drop tracks/folders seamlessly into FL Studio, Ableton, Discord, Desktop,
    /// OpenExplorer, Chrome, etc.
    pub fn start_external_file_drag(paths: &[PathBuf]) -> ExternalDragOutcome {
        let valid = same_parent_paths(&sanitize_drag_paths(paths));
        if valid.is_empty() {
            return ExternalDragOutcome::default();
        }
        unsafe {
            // Ensure OLE is initialized on this UI STA thread (idempotent if winit already called it)
            let _ = OleInitialize(None);
            let _ = ReleaseCapture();

            let first_wide = to_wide(valid[0].as_os_str());
            let mut first_pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            if SHParseDisplayName(PCWSTR(first_wide.as_ptr()), None, &mut first_pidl, 0, None)
                .is_err()
                || first_pidl.is_null()
            {
                return ExternalDragOutcome::default();
            }

            let mut full_pidls: Vec<*mut ITEMIDLIST> = vec![first_pidl];
            let mut first_child: *mut ITEMIDLIST = std::ptr::null_mut();
            let parent_res: windows::core::Result<IShellFolder> =
                SHBindToParent(first_pidl, Some(&mut first_child));
            let Ok(parent_folder) = parent_res else {
                CoTaskMemFree(Some(first_pidl as *const _));
                return ExternalDragOutcome::default();
            };

            let mut child_pidls: Vec<*const ITEMIDLIST> = vec![first_child as *const ITEMIDLIST];
            for p in &valid[1..] {
                let w = to_wide(p.as_os_str());
                let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
                if SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None).is_ok()
                    && !pidl.is_null()
                {
                    let last = ILFindLastID(pidl);
                    if !last.is_null() {
                        full_pidls.push(pidl);
                        child_pidls.push(last as *const ITEMIDLIST);
                    } else {
                        CoTaskMemFree(Some(pidl as *const _));
                    }
                }
            }

            let data_obj_res: windows::core::Result<IDataObject> =
                parent_folder.GetUIObjectOf(HWND::default(), &child_pidls, None);

            let outcome = if let Ok(data_obj) = data_obj_res {
                let drop_source: IDropSource = OpenSoundDropSource.into();
                let mut effect = DROPEFFECT::default();
                let hr = DoDragDrop(
                    &data_obj,
                    &drop_source,
                    DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
                    &mut effect,
                );
                let dropped = hr == DRAGDROP_S_DROP && effect.0 != 0;
                let moved = dropped && (effect.0 & DROPEFFECT_MOVE.0) != 0;
                ExternalDragOutcome { dropped, moved }
            } else {
                ExternalDragOutcome::default()
            };

            for pidl in full_pidls {
                CoTaskMemFree(Some(pidl as *const _));
            }
            outcome
        }
    }

    #[repr(C)]
    struct DropFiles {
        p_files: u32,
        pt_x: i32,
        pt_y: i32,
        f_nc: i32,
        f_wide: i32,
    }

    const CF_UNICODETEXT: u32 = 13;
    const CF_HDROP: u32 = 15;
    const GMEM_MOVEABLE: u32 = 0x0002;
    const GMEM_ZEROINIT: u32 = 0x0040;

    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd_new_owner: *mut c_void) -> i32;
        fn EmptyClipboard() -> i32;
        fn CloseClipboard() -> i32;
        fn SetClipboardData(u_format: u32, h_mem: *mut c_void) -> *mut c_void;
        fn GetClipboardData(u_format: u32) -> *mut c_void;
        fn RegisterClipboardFormatW(lpsz_format: *const u16) -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> *mut c_void;
        fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(h_mem: *mut c_void) -> i32;
        fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    /// Retries `OpenClipboard` briefly so transient locks by Windows Explorer, Clipboard History,
    /// or another app never silently drop a Copy/Cut operation.
    unsafe fn open_clipboard_retry() -> bool {
        for attempt in 0..8 {
            if OpenClipboard(std::ptr::null_mut()) != 0 {
                return true;
            }
            if attempt < 7 {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        false
    }

    /// Places real Windows `CF_HDROP` + `Preferred DropEffect` files on the clipboard so
    /// `Ctrl+C` / `Ctrl+X` in OpenSound pastes cleanly into FL Studio, Discord, Desktop,
    /// or OpenExplorer. Returns `true` if clipboard data was written.
    pub fn set_clipboard_files(paths: &[PathBuf], is_cut: bool) -> bool {
        let wide_buf = build_dropfiles_wide_buf(paths);
        if wide_buf.is_empty() {
            return false;
        }

        let header_size = std::mem::size_of::<DropFiles>();
        let total_bytes = header_size + wide_buf.len() * 2;
        let mut ok = false;

        unsafe {
            if !open_clipboard_retry() {
                return false;
            }
            EmptyClipboard();

            let h_mem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total_bytes);
            if !h_mem.is_null() {
                let ptr = GlobalLock(h_mem) as *mut u8;
                if !ptr.is_null() {
                    let df = DropFiles {
                        p_files: header_size as u32,
                        pt_x: 0,
                        pt_y: 0,
                        f_nc: 0,
                        f_wide: 1,
                    };
                    std::ptr::copy_nonoverlapping(
                        &df as *const DropFiles as *const u8,
                        ptr,
                        header_size,
                    );
                    std::ptr::copy_nonoverlapping(
                        wide_buf.as_ptr() as *const u8,
                        ptr.add(header_size),
                        wide_buf.len() * 2,
                    );
                    GlobalUnlock(h_mem);
                    if SetClipboardData(CF_HDROP, h_mem).is_null() {
                        GlobalFree(h_mem);
                    } else {
                        ok = true;
                    }
                } else {
                    GlobalFree(h_mem);
                }
            }

            // Set Preferred DropEffect (DROPEFFECT_MOVE = 2, DROPEFFECT_COPY = 1)
            let fmt_name = to_wide(OsStr::new("Preferred DropEffect"));
            let eff_fmt = RegisterClipboardFormatW(fmt_name.as_ptr());
            if eff_fmt != 0 {
                let h_eff = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 4);
                if !h_eff.is_null() {
                    let ptr = GlobalLock(h_eff) as *mut u32;
                    if !ptr.is_null() {
                        *ptr = if is_cut { 2 } else { 1 };
                        GlobalUnlock(h_eff);
                        if SetClipboardData(eff_fmt, h_eff).is_null() {
                            GlobalFree(h_eff);
                        }
                    } else {
                        GlobalFree(h_eff);
                    }
                }
            }

            CloseClipboard();
        }
        ok
    }

    /// Places plain Unicode text (`CF_UNICODETEXT`) on the Windows clipboard (used for `Ctrl+Shift+C`).
    pub fn set_clipboard_text(text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide.len() * 2;
        let mut ok = false;
        unsafe {
            if !open_clipboard_retry() {
                return false;
            }
            EmptyClipboard();
            let h_mem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes);
            if !h_mem.is_null() {
                let ptr = GlobalLock(h_mem) as *mut u8;
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr, bytes);
                    GlobalUnlock(h_mem);
                    if SetClipboardData(CF_UNICODETEXT, h_mem).is_null() {
                        GlobalFree(h_mem);
                    } else {
                        ok = true;
                    }
                } else {
                    GlobalFree(h_mem);
                }
            }
            CloseClipboard();
        }
        ok
    }

    /// Reads plain Unicode text (`CF_UNICODETEXT`) from the Windows clipboard.
    pub fn get_clipboard_text() -> Option<String> {
        unsafe {
            if !open_clipboard_retry() {
                return None;
            }
            let mut result = None;
            let h_mem = GetClipboardData(CF_UNICODETEXT);
            if !h_mem.is_null() {
                let ptr = GlobalLock(h_mem) as *const u16;
                if !ptr.is_null() {
                    let mut len = 0usize;
                    while *ptr.add(len) != 0 && len < 65_536 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(ptr, len);
                    result = Some(String::from_utf16_lossy(slice));
                    GlobalUnlock(h_mem);
                }
            }
            CloseClipboard();
            result
        }
    }
}

#[cfg(windows)]
pub use win_dnd::{
    get_clipboard_text, is_cursor_near_or_outside_window, set_clipboard_files, set_clipboard_text,
    start_external_file_drag,
};

#[cfg(not(windows))]
pub fn get_clipboard_text() -> Option<String> {
    None
}

#[cfg(not(windows))]
pub fn is_cursor_near_or_outside_window(_hwnd_raw: isize) -> bool {
    false
}

#[cfg(not(windows))]
pub fn start_external_file_drag(_paths: &[PathBuf]) -> ExternalDragOutcome {
    ExternalDragOutcome::default()
}

#[cfg(not(windows))]
pub fn set_clipboard_files(_paths: &[PathBuf], _is_cut: bool) -> bool {
    false
}

#[cfg(not(windows))]
pub fn set_clipboard_text(_text: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_drag_and_clipboard_calls_are_safe_noops() {
        assert_eq!(start_external_file_drag(&[]), ExternalDragOutcome::default());
        assert!(!set_clipboard_files(&[], false));
        assert!(!set_clipboard_files(&[], true));
        assert!(!set_clipboard_text(""));
        assert!(!is_cursor_near_or_outside_window(0));
    }

    #[test]
    fn sanitize_and_same_parent_resolve_cleanly() {
        let tmp = std::env::temp_dir().join("opensound_dnd_unit_test");
        let _ = std::fs::remove_dir_all(&tmp);
        let sub = tmp.join("sub");
        std::fs::create_dir_all(&sub).expect("create temp dirs");
        let f1 = tmp.join("beat_one.wav");
        let f2 = tmp.join("beat_two.mp3");
        let f3 = sub.join("other_folder.wav");
        std::fs::write(&f1, b"a").unwrap();
        std::fs::write(&f2, b"b").unwrap();
        std::fs::write(&f3, b"c").unwrap();

        let missing = tmp.join("does_not_exist.wav");
        let dup_case = tmp.join("BEAT_ONE.WAV");

        let sanitized = sanitize_drag_paths(&[
            PathBuf::new(),
            missing,
            f1.clone(),
            dup_case,
            f2.clone(),
            f3.clone(),
        ]);
        assert_eq!(sanitized.len(), 3);
        assert_eq!(sanitized[0], f1);
        assert_eq!(sanitized[1], f2);
        assert_eq!(sanitized[2], f3);

        let grouped = same_parent_paths(&sanitized);
        assert_eq!(grouped, vec![f1.clone(), f2.clone()]);

        // Drop validation: cannot drop into own parent, CAN drop into subfolder
        assert!(!is_valid_internal_drop_dir(&tmp, &grouped));
        assert!(is_valid_internal_drop_dir(&sub, &grouped));
        // Cannot drop a folder into itself
        assert!(!is_valid_internal_drop_dir(&sub, &[sub.clone()]));
        assert!(!is_valid_internal_drop_dir(&sub, &[tmp.clone()]));

        // UTF-16 double-null payload verification
        let wide = build_dropfiles_wide_buf(&grouped);
        assert!(wide.len() >= 4);
        assert_eq!(wide[wide.len() - 1], 0);
        assert_eq!(wide[wide.len() - 2], 0);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
