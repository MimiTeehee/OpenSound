#![allow(dead_code, unused_imports)]
#[derive(Debug, Clone, Copy, Default)]
pub struct WinCtrlShortcuts {
    pub copy: bool,
    pub cut: bool,
    pub paste: bool,
    pub copy_path: bool,
    pub undo: bool,
    pub redo: bool,
    pub select_all: bool,
    pub close_win: bool,
    pub quit_app: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct WindowMonitorGeometry {
    /// Physical desktop pixel coordinates of window client `(0, 0)`.
    pub client_origin: [f32; 2],
    /// Active monitor physical desktop rect `[left, top, width, height]`.
    pub monitor_rect: [f32; 4],
}

impl Default for WindowMonitorGeometry {
    fn default() -> Self {
        Self {
            client_origin: [0.0, 0.0],
            monitor_rect: [0.0, 0.0, 1920.0, 1080.0],
        }
    }
}

#[derive(Clone)]
pub struct DecodedWallpaper {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Chromatically weighted linear average in sRGB `[0..1]` for macOS Tahoe subtle window tint.
    pub avg_srgb: [f32; 3],
    pub signature: (String, u64),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DragHitZones {
    /// Physical client-coordinate rects `[left, top, right, bottom]` where native Win32
    /// `WM_NCHITTEST -> HTCAPTION` window drag is allowed (empty sidebar background).
    pub drag_rects: Vec<[i32; 4]>,
    /// Physical client-coordinate rects `[left, top, right, bottom]` of interactive widgets
    /// inside those zones that MUST remain `HTCLIENT`.
    pub exclude_rects: Vec<[i32; 4]>,
}

/// Pure hit-test helper for Win32 `WM_NCHITTEST -> HTCAPTION` drag zones.
/// Returns `true` iff `(cx, cy)` is inside at least one `drag_rects` entry AND outside
/// every `exclude_rects` entry. Uses half-open bounds `[left, right) x [top, bottom)`.
pub fn hit_test_drag_zones(zones: &DragHitZones, cx: i32, cy: i32) -> bool {
    let in_rect = |r: &[i32; 4]| {
        r[0] < r[2] && r[1] < r[3] && cx >= r[0] && cx < r[2] && cy >= r[1] && cy < r[3]
    };
    zones.drag_rects.iter().any(in_rect) && !zones.exclude_rects.iter().any(in_rect)
}

/// Signed `GET_X_LPARAM` / `GET_Y_LPARAM` extraction safe for negative multi-monitor coordinates.
#[inline]
pub fn unpack_lparam_coords(lparam: isize) -> (i32, i32) {
    let x = (lparam as i16) as i32;
    let y = ((lparam >> 16) as i16) as i32;
    (x, y)
}

/// Packs signed screen/client coordinates into a Win32 `LPARAM` (`MAKELPARAM`).
#[inline]
pub fn pack_lparam_coords(x: i32, y: i32) -> isize {
    ((x as i16 as u16 as u32) | ((y as i16 as u16 as u32) << 16)) as isize
}

/// Pure double-click detector for manual `WM_LBUTTONDOWN` tracking on drag zones.
#[inline]
#[allow(clippy::too_many_arguments)]
pub fn is_drag_double_click(
    prev_ms: u32,
    prev_x: i32,
    prev_y: i32,
    now_ms: u32,
    x: i32,
    y: i32,
    max_dt_ms: u32,
    max_dx: i32,
    max_dy: i32,
) -> bool {
    if prev_ms == 0 {
        return false;
    }
    now_ms.wrapping_sub(prev_ms) <= max_dt_ms
        && (x - prev_x).abs() <= max_dx
        && (y - prev_y).abs() <= max_dy
}

pub const RESIZE_EDGE_LEFT: u8 = 1 << 0;
pub const RESIZE_EDGE_RIGHT: u8 = 1 << 1;
pub const RESIZE_EDGE_TOP: u8 = 1 << 2;
pub const RESIZE_EDGE_BOTTOM: u8 = 1 << 3;

/// Pure 8-direction client-area border hit-test for frameless manual window resizing.
/// Returns a bitmask of `RESIZE_EDGE_*` flags, or `0` when inside the interior / out of bounds.
#[inline]
pub fn hit_test_resize_edge(cx: i32, cy: i32, cw: i32, ch: i32, border_px: i32) -> u8 {
    if cw <= 0 || ch <= 0 || border_px <= 0 || cx < 0 || cy < 0 || cx >= cw || cy >= ch {
        return 0;
    }
    let b = border_px.min(cw / 4).min(ch / 4).max(1);
    let corner = (b * 2 + 2).min(cw / 3).min(ch / 3);
    let mut l = cx < b;
    let mut r = cx >= cw - b;
    let mut t = cy < b;
    let mut bo = cy >= ch - b;
    if !(l || r || t || bo) {
        return 0;
    }
    if l || r {
        t |= cy < corner;
        bo |= cy >= ch - corner;
    }
    if t || bo {
        l |= cx < corner;
        r |= cx >= cw - corner;
    }
    let mut mask = 0u8;
    if l {
        mask |= RESIZE_EDGE_LEFT;
    }
    if r {
        mask |= RESIZE_EDGE_RIGHT;
    }
    if t {
        mask |= RESIZE_EDGE_TOP;
    }
    if bo {
        mask |= RESIZE_EDGE_BOTTOM;
    }
    mask
}

/// Pure clamped resize rect calculator for frameless manual window resizing.
/// Pins opposite edges when dragging past `min_w`/`min_h` so the window never slides.
#[inline]
pub fn compute_resized_rect(
    start: [i32; 4],
    edge: u8,
    dx: i32,
    dy: i32,
    min_w: i32,
    min_h: i32,
) -> [i32; 4] {
    let [mut l, mut t, mut r, mut b] = start;
    if (edge & RESIZE_EDGE_LEFT) != 0 {
        l = (start[0] + dx).min(start[2] - min_w);
    }
    if (edge & RESIZE_EDGE_RIGHT) != 0 {
        r = (start[2] + dx).max(start[0] + min_w);
    }
    if (edge & RESIZE_EDGE_TOP) != 0 {
        t = (start[1] + dy).min(start[3] - min_h);
    }
    if (edge & RESIZE_EDGE_BOTTOM) != 0 {
        b = (start[3] + dy).max(start[1] + min_h);
    }
    [l, t, r, b]
}

/// Scores a top-level Win32 window belonging to the current process to reliably select the real
/// winit/eframe `OpenSound` main window instead of hidden NVIDIA/Intel/AMD OpenGL dummy windows
/// (e.g. `NVOpenGLPbuffer` / `__wglDummyWindowFodder`). Returns `0` for rejected windows.
pub fn score_main_window_candidate(
    cls_name: &str,
    title: &str,
    visible: bool,
    w: i32,
    h: i32,
) -> i32 {
    if w < 200 || h < 200 {
        return 0;
    }
    let cls_lc = cls_name.to_ascii_lowercase();
    let title_lc = title.to_ascii_lowercase();
    for bad_cls in [
        "nvopengl",
        "opengl",
        "pbuffer",
        "dummy",
        "ime",
        "tooltips",
        "winit thread",
        "w32mtheme",
        "msctf",
        "message",
    ] {
        if cls_lc.contains(bad_cls) {
            return 0;
        }
    }
    for bad_title in ["__wgl", "nvogldc", "dummy"] {
        if title_lc.contains(bad_title) {
            return 0;
        }
    }

    let vis_bonus = if visible { 100 } else { 0 };
    if cls_name == "Window Class" && title == "OpenSound" {
        1000 + vis_bonus
    } else if cls_name == "Window Class" {
        800 + vis_bonus
    } else if title == "OpenSound" {
        600 + vis_bonus
    } else if visible {
        200
    } else {
        0
    }
}

#[cfg(windows)]
mod win_glass {
    use super::{
        compute_resized_rect, hit_test_drag_zones, hit_test_resize_edge, is_drag_double_click,
        pack_lparam_coords, unpack_lparam_coords, DecodedWallpaper, DragHitZones,
        WinCtrlShortcuts, WindowMonitorGeometry, RESIZE_EDGE_BOTTOM, RESIZE_EDGE_LEFT,
        RESIZE_EDGE_RIGHT, RESIZE_EDGE_TOP,
    };
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, AtomicU8, Ordering};
    use std::sync::{Mutex, OnceLock};
    use windows::core::{w, PCSTR, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        ClientToScreen, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC,
        GetMonitorInfoW, MonitorFromWindow, ReleaseDC, ScreenToClient, SelectObject, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, DefWindowProcW, EnumWindows, GetClassNameW, GetWindow, GetWindowLongPtrW,
        GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        IsZoomed, SetPropW, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW,
        GWLP_WNDPROC, GWL_EXSTYLE, GWL_STYLE, GW_HWNDNEXT, GW_OWNER, HTCAPTION,
        SPI_GETDESKWALLPAPER, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SW_MAXIMIZE, SW_RESTORE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
        WM_DISPLAYCHANGE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_NCACTIVATE, WM_NCCALCSIZE,
        WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCPAINT, WM_NCRBUTTONDBLCLK, WM_NCRBUTTONDOWN,
        WM_NCRBUTTONUP, WM_SETTINGCHANGE, WNDPROC, WS_BORDER, WS_CAPTION, WS_CLIPCHILDREN,
        WS_CLIPSIBLINGS, WS_DLGFRAME, WS_EX_LAYERED, WS_EX_TRANSPARENT, WS_THICKFRAME,
    };

    static HOOKED_HWND: AtomicIsize = AtomicIsize::new(0);
    static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
    static PENDING_CTRL_BITS: AtomicU32 = AtomicU32::new(0);
    static WALLPAPER_DIRTY: AtomicBool = AtomicBool::new(true);
    static SETTING_CHANGED: AtomicBool = AtomicBool::new(false);
    static LAST_DRAG_CLICK_MS: AtomicU32 = AtomicU32::new(0);
    static LAST_DRAG_CLICK_X: AtomicI32 = AtomicI32::new(0);
    static LAST_DRAG_CLICK_Y: AtomicI32 = AtomicI32::new(0);
    static RESIZE_EDGE: AtomicU8 = AtomicU8::new(0);
    static HOVER_RESIZE_EDGE: AtomicU8 = AtomicU8::new(0);
    static RESIZE_START_CX: AtomicI32 = AtomicI32::new(0);
    static RESIZE_START_CY: AtomicI32 = AtomicI32::new(0);
    static RESIZE_START_L: AtomicI32 = AtomicI32::new(0);
    static RESIZE_START_T: AtomicI32 = AtomicI32::new(0);
    static RESIZE_START_R: AtomicI32 = AtomicI32::new(0);
    static RESIZE_START_B: AtomicI32 = AtomicI32::new(0);
    static RESIZE_LAST_L: AtomicI32 = AtomicI32::new(0);
    static RESIZE_LAST_T: AtomicI32 = AtomicI32::new(0);
    static RESIZE_LAST_R: AtomicI32 = AtomicI32::new(0);
    static RESIZE_LAST_B: AtomicI32 = AtomicI32::new(0);
    static RESIZE_MIN_W: AtomicI32 = AtomicI32::new(420);
    static RESIZE_MIN_H: AtomicI32 = AtomicI32::new(360);
    static DRAG_HIT_ZONES: OnceLock<Mutex<DragHitZones>> = OnceLock::new();
    static PENDING_SIDEBAR_RCLICK: OnceLock<Mutex<Option<(i32, i32)>>> = OnceLock::new();

    const BASE_MIN_W: i32 = 420;
    const BASE_MIN_H: i32 = 360;
    const WM_CANCELMODE: u32 = 0x001F;
    const WM_SETCURSOR: u32 = 0x0020;
    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_CAPTURECHANGED: u32 = 0x0215;
    const WM_MOUSELEAVE: u32 = 0x02A3;
    const HTCLIENT_VAL: u16 = 1;
    const VK_ESCAPE_VAL: usize = 0x1B;
    const IDC_SIZENWSE: usize = 32642;
    const IDC_SIZENESW: usize = 32643;
    const IDC_SIZEWE: usize = 32644;
    const IDC_SIZENS: usize = 32645;
    const EVENT_SYSTEM_MOVESIZESTART: u32 = 0x000A;
    const EVENT_SYSTEM_MOVESIZEEND: u32 = 0x000B;
    const OBJID_WINDOW: i32 = 0;
    const CHILDID_SELF: i32 = 0;

    fn drag_hit_zones_lock() -> &'static Mutex<DragHitZones> {
        DRAG_HIT_ZONES.get_or_init(|| Mutex::new(DragHitZones::default()))
    }

    fn pending_sidebar_rclick_lock() -> &'static Mutex<Option<(i32, i32)>> {
        PENDING_SIDEBAR_RCLICK.get_or_init(|| Mutex::new(None))
    }

    pub fn set_window_drag_hit_zones(zones: DragHitZones) {
        if let Ok(mut guard) = drag_hit_zones_lock().lock() {
            *guard = zones;
        }
    }

    pub fn take_pending_nc_rclick() -> Option<(i32, i32)> {
        pending_sidebar_rclick_lock()
            .lock()
            .ok()
            .and_then(|mut g| g.take())
    }

    pub fn take_wallpaper_dirty() -> bool {
        WALLPAPER_DIRTY.swap(false, Ordering::AcqRel)
    }

    pub fn take_setting_changed() -> bool {
        SETTING_CHANGED.swap(false, Ordering::AcqRel)
    }

    const BIT_COPY: u32 = 1 << 0;
    const BIT_CUT: u32 = 1 << 1;
    const BIT_PASTE: u32 = 1 << 2;
    const BIT_COPY_PATH: u32 = 1 << 3;
    const BIT_UNDO: u32 = 1 << 4;
    const BIT_REDO: u32 = 1 << 5;
    const BIT_SELECT_ALL: u32 = 1 << 6;
    const BIT_CLOSE_WIN: u32 = 1 << 7;
    const BIT_QUIT_APP: u32 = 1 << 8;

    #[link(name = "user32")]
    extern "system" {
        fn GetKeyState(n_virt_key: i32) -> i16;
        fn GetAsyncKeyState(v_key: i32) -> i16;
        fn InvalidateRect(hwnd: HWND, lp_rect: *const RECT, b_erase: i32) -> i32;
        fn PrintWindow(hwnd: HWND, hdc_blt: HDC, n_flags: u32) -> i32;
        fn ReleaseCapture() -> i32;
        fn SetCapture(hwnd: HWND) -> HWND;
        fn GetCursorPos(lp_point: *mut POINT) -> i32;
        fn GetClientRect(hwnd: HWND, lp_rect: *mut RECT) -> i32;
        fn LoadCursorW(h_instance: *mut c_void, lp_cursor_name: *const u16) -> *mut c_void;
        fn SetCursor(h_cursor: *mut c_void) -> *mut c_void;
        fn NotifyWinEvent(event: u32, hwnd: HWND, id_object: i32, id_child: i32);
        fn GetDpiForWindow(hwnd: HWND) -> u32;
        fn GetDoubleClickTime() -> u32;
        fn GetMessageTime() -> i32;
        fn GetSystemMetrics(n_index: i32) -> i32;
        fn GetLayeredWindowAttributes(
            hwnd: HWND,
            pcr_key: *mut u32,
            pb_alpha: *mut u8,
            pdw_flags: *mut u32,
        ) -> i32;
    }

    #[inline]
    unsafe fn resize_border_px(hwnd: HWND) -> i32 {
        let dpi = GetDpiForWindow(hwnd).max(96) as i32;
        ((5 * dpi + 48) / 96).max(5)
    }

    #[inline]
    unsafe fn cursor_for_resize_edge(edge: u8) -> *mut c_void {
        let l = (edge & RESIZE_EDGE_LEFT) != 0;
        let r = (edge & RESIZE_EDGE_RIGHT) != 0;
        let t = (edge & RESIZE_EDGE_TOP) != 0;
        let b = (edge & RESIZE_EDGE_BOTTOM) != 0;
        let id = if (l && t) || (r && b) {
            IDC_SIZENWSE
        } else if (r && t) || (l && b) {
            IDC_SIZENESW
        } else if l || r {
            IDC_SIZEWE
        } else if t || b {
            IDC_SIZENS
        } else {
            return std::ptr::null_mut();
        };
        LoadCursorW(std::ptr::null_mut(), id as *const u16)
    }

    #[inline]
    unsafe fn current_cursor_resize_edge(hwnd: HWND) -> u8 {
        if IsZoomed(hwnd).as_bool() {
            return 0;
        }
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt) == 0 || !ScreenToClient(hwnd, &mut pt).as_bool() {
            return 0;
        }
        let mut cr = RECT::default();
        if GetClientRect(hwnd, &mut cr) == 0 {
            return 0;
        }
        hit_test_resize_edge(pt.x, pt.y, cr.right, cr.bottom, resize_border_px(hwnd))
    }

    unsafe fn finish_resize(hwnd: HWND, cancel: bool, call_release_capture: bool) {
        let prev = RESIZE_EDGE.swap(0, Ordering::AcqRel);
        if prev == 0 {
            return;
        }
        HOVER_RESIZE_EDGE.store(0, Ordering::Relaxed);
        if cancel {
            let sl = RESIZE_START_L.load(Ordering::Relaxed);
            let st = RESIZE_START_T.load(Ordering::Relaxed);
            let sr = RESIZE_START_R.load(Ordering::Relaxed);
            let sb = RESIZE_START_B.load(Ordering::Relaxed);
            let _ = SetWindowPos(
                hwnd,
                None,
                sl,
                st,
                (sr - sl).max(1),
                (sb - st).max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        if call_release_capture {
            let _ = ReleaseCapture();
        }
        NotifyWinEvent(EVENT_SYSTEM_MOVESIZEEND, hwnd, OBJID_WINDOW, CHILDID_SELF);
    }

    pub fn reapply_resize_cursor_if_needed() {
        let active = RESIZE_EDGE.load(Ordering::Relaxed);
        let hover = HOVER_RESIZE_EDGE.load(Ordering::Relaxed);
        if active == 0 && hover == 0 {
            return;
        }
        let hwnd_raw = HOOKED_HWND.load(Ordering::Relaxed);
        if hwnd_raw == 0 {
            return;
        }
        let hwnd = HWND(hwnd_raw as *mut c_void);
        unsafe {
            let edge = if active != 0 {
                active
            } else {
                let e = current_cursor_resize_edge(hwnd);
                HOVER_RESIZE_EDGE.store(e, Ordering::Relaxed);
                e
            };
            if edge != 0 {
                let cur = cursor_for_resize_edge(edge);
                if !cur.is_null() {
                    let _ = SetCursor(cur);
                }
            }
        }
    }

    pub fn is_wndproc_hooked() -> bool {
        HOOKED_HWND.load(Ordering::Relaxed) != 0
    }

    #[inline]
    pub fn is_window_visible_and_unminimized(hwnd_raw: isize) -> bool {
        if hwnd_raw == 0 {
            return true;
        }
        let h = HWND(hwnd_raw as *mut c_void);
        unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() }
    }

    pub fn trim_process_working_set() {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> isize;
            fn SetProcessWorkingSetSizeEx(
                h_process: isize,
                dw_minimum_working_set_size: usize,
                dw_maximum_working_set_size: usize,
                flags: u32,
            ) -> i32;
        }
        unsafe {
            let _ = SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0);
        }
    }

    pub fn take_ctrl_shortcuts() -> WinCtrlShortcuts {
        let bits = PENDING_CTRL_BITS.swap(0, Ordering::SeqCst);
        WinCtrlShortcuts {
            copy: (bits & BIT_COPY) != 0,
            cut: (bits & BIT_CUT) != 0,
            paste: (bits & BIT_PASTE) != 0,
            copy_path: (bits & BIT_COPY_PATH) != 0,
            undo: (bits & BIT_UNDO) != 0,
            redo: (bits & BIT_REDO) != 0,
            select_all: (bits & BIT_SELECT_ALL) != 0,
            close_win: (bits & BIT_CLOSE_WIN) != 0,
            quit_app: (bits & BIT_QUIT_APP) != 0,
        }
    }

    unsafe extern "system" fn frameless_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            // Zero non-client area always -> eliminates 1-frame Windows titlebar flashes on focus/resize/DWM changes!
            WM_NCCALCSIZE if wparam.0 != 0 => return LRESULT(0),
            WM_NCPAINT => return LRESULT(0),
            // Prevent winit or external tools from re-adding classic Vista/Basic titlebar style bits.
            0x007C /* WM_STYLECHANGING */
                if wparam.0 as i32 == GWL_STYLE.0 && lparam.0 != 0 =>
            {
                #[repr(C)]
                struct StyleStruct {
                    _style_old: u32,
                    style_new: u32,
                }
                let ss = &mut *(lparam.0 as *mut StyleStruct);
                ss.style_new &= !(WS_CAPTION.0 | WS_DLGFRAME.0 | WS_BORDER.0 | WS_THICKFRAME.0);
                return LRESULT(0);
            }
            // Swallow background erase so Windows/DWM never flashes over our OpenGL surface when
            // Wallpaper Engine invalidates or updates the desktop behind OpenExplorer.
            WM_ERASEBKGND => return LRESULT(1),
            WM_NCACTIVATE => {
                // Forward to winit with lParam = -1 so winit updates `is_active` and emits
                // `WindowEvent::Focused(true/false)` while telling DefWindowProcW NOT to repaint
                // any classic non-client titlebar/border (zero flash).
                let orig = ORIG_WNDPROC.load(Ordering::Relaxed);
                if orig != 0 {
                    let proc: WNDPROC = std::mem::transmute(orig);
                    return CallWindowProcW(proc, hwnd, msg, wparam, LPARAM(-1));
                }
                return LRESULT(1);
            }
            WM_SETCURSOR => {
                if hwnd.0 as isize == HOOKED_HWND.load(Ordering::Relaxed) {
                    let active = RESIZE_EDGE.load(Ordering::Relaxed);
                    if active != 0 {
                        let cur = cursor_for_resize_edge(active);
                        if !cur.is_null() {
                            let _ = SetCursor(cur);
                        }
                        return LRESULT(1);
                    }
                    if (lparam.0 & 0xFFFF) as u16 == HTCLIENT_VAL {
                        let edge = current_cursor_resize_edge(hwnd);
                        HOVER_RESIZE_EDGE.store(edge, Ordering::Relaxed);
                        if edge != 0 {
                            let cur = cursor_for_resize_edge(edge);
                            if !cur.is_null() {
                                let _ = SetCursor(cur);
                            }
                            return LRESULT(1);
                        }
                    } else {
                        HOVER_RESIZE_EDGE.store(0, Ordering::Relaxed);
                    }
                }
            }
            WM_MOUSELEAVE => {
                HOVER_RESIZE_EDGE.store(0, Ordering::Relaxed);
            }
            // Avoid returning HTCAPTION during passive WM_NCHITTEST hover (which causes severe
            // mouse lag on Win11 DWM + D3D11 FLIP_DISCARD). Instead, intercept WM_LBUTTONDOWN
            // in outer resize edges (native 8-direction resize loop) and empty sidebar/header
            // drag zones (native OS move loop or double-click maximize).
            WM_LBUTTONDOWN => {
                if hwnd.0 as isize == HOOKED_HWND.load(Ordering::Relaxed) {
                    let alt = ((GetKeyState(0x12) | GetAsyncKeyState(0x12)) as u16 & 0x8000) != 0;
                    if !alt {
                        let (cx, cy) = unpack_lparam_coords(lparam.0);
                        if !IsZoomed(hwnd).as_bool() {
                            let mut cr = RECT::default();
                            if GetClientRect(hwnd, &mut cr) != 0 {
                                let edge = hit_test_resize_edge(
                                    cx,
                                    cy,
                                    cr.right,
                                    cr.bottom,
                                    resize_border_px(hwnd),
                                );
                                if edge != 0 {
                                    LAST_DRAG_CLICK_MS.store(0, Ordering::Relaxed);
                                    let mut cur_pt = POINT::default();
                                    let mut wr = RECT::default();
                                    if GetCursorPos(&mut cur_pt) != 0
                                        && GetWindowRect(hwnd, &mut wr).is_ok()
                                    {
                                        let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                                        let min_w = (BASE_MIN_W * dpi + 48) / 96;
                                        let min_h = (BASE_MIN_H * dpi + 48) / 96;
                                        RESIZE_START_CX.store(cur_pt.x, Ordering::Relaxed);
                                        RESIZE_START_CY.store(cur_pt.y, Ordering::Relaxed);
                                        RESIZE_START_L.store(wr.left, Ordering::Relaxed);
                                        RESIZE_START_T.store(wr.top, Ordering::Relaxed);
                                        RESIZE_START_R.store(wr.right, Ordering::Relaxed);
                                        RESIZE_START_B.store(wr.bottom, Ordering::Relaxed);
                                        RESIZE_LAST_L.store(wr.left, Ordering::Relaxed);
                                        RESIZE_LAST_T.store(wr.top, Ordering::Relaxed);
                                        RESIZE_LAST_R.store(wr.right, Ordering::Relaxed);
                                        RESIZE_LAST_B.store(wr.bottom, Ordering::Relaxed);
                                        RESIZE_MIN_W.store(min_w, Ordering::Relaxed);
                                        RESIZE_MIN_H.store(min_h, Ordering::Relaxed);
                                        HOVER_RESIZE_EDGE.store(edge, Ordering::Relaxed);
                                        RESIZE_EDGE.store(edge, Ordering::Release);
                                        let _ = SetCapture(hwnd);
                                        let cur = cursor_for_resize_edge(edge);
                                        if !cur.is_null() {
                                            let _ = SetCursor(cur);
                                        }
                                        NotifyWinEvent(
                                            EVENT_SYSTEM_MOVESIZESTART,
                                            hwnd,
                                            OBJID_WINDOW,
                                            CHILDID_SELF,
                                        );
                                        return LRESULT(0);
                                    }
                                }
                            }
                        }
                        let in_drag_zone = drag_hit_zones_lock()
                            .try_lock()
                            .map(|zones| hit_test_drag_zones(&zones, cx, cy))
                            .unwrap_or(false);
                        if !in_drag_zone {
                            LAST_DRAG_CLICK_MS.store(0, Ordering::Relaxed);
                        } else {
                            let raw_ms = GetMessageTime() as u32;
                            let now_ms = if raw_ms == 0 { 1 } else { raw_ms };
                            let prev_ms = LAST_DRAG_CLICK_MS.load(Ordering::Relaxed);
                            let prev_x = LAST_DRAG_CLICK_X.load(Ordering::Relaxed);
                            let prev_y = LAST_DRAG_CLICK_Y.load(Ordering::Relaxed);
                            let max_dt = GetDoubleClickTime().max(200);
                            let max_dx = (GetSystemMetrics(36) / 2).max(4); // SM_CXDOUBLECLK
                            let max_dy = (GetSystemMetrics(37) / 2).max(4); // SM_CYDOUBLECLK
                            if is_drag_double_click(
                                prev_ms, prev_x, prev_y, now_ms, cx, cy, max_dt, max_dx, max_dy,
                            ) {
                                LAST_DRAG_CLICK_MS.store(0, Ordering::Relaxed);
                                let cmd = if IsZoomed(hwnd).as_bool() {
                                    SW_RESTORE
                                } else {
                                    SW_MAXIMIZE
                                };
                                let _ = ShowWindow(hwnd, cmd);
                                return LRESULT(0);
                            }
                            LAST_DRAG_CLICK_MS.store(now_ms, Ordering::Relaxed);
                            LAST_DRAG_CLICK_X.store(cx, Ordering::Relaxed);
                            LAST_DRAG_CLICK_Y.store(cy, Ordering::Relaxed);

                            let mut rect_before = RECT::default();
                            let _ = GetWindowRect(hwnd, &mut rect_before);
                            let mut pt = POINT { x: cx, y: cy };
                            if ClientToScreen(hwnd, &mut pt).as_bool() {
                                let screen_lp = LPARAM(pack_lparam_coords(pt.x, pt.y));
                                let _ = ReleaseCapture();
                                let res = DefWindowProcW(
                                    hwnd,
                                    WM_NCLBUTTONDOWN,
                                    WPARAM(HTCAPTION as usize),
                                    screen_lp,
                                );
                                let mut rect_after = RECT::default();
                                if GetWindowRect(hwnd, &mut rect_after).is_ok()
                                    && (rect_after.left != rect_before.left
                                        || rect_after.top != rect_before.top)
                                {
                                    LAST_DRAG_CLICK_MS.store(0, Ordering::Relaxed);
                                }
                                return res;
                            }
                        }
                    }
                }
            }
            WM_MOUSEMOVE => {
                let edge = RESIZE_EDGE.load(Ordering::Acquire);
                if edge != 0 && hwnd.0 as isize == HOOKED_HWND.load(Ordering::Relaxed) {
                    let mut cur_pt = POINT::default();
                    if GetCursorPos(&mut cur_pt) != 0 {
                        let dx = cur_pt.x - RESIZE_START_CX.load(Ordering::Relaxed);
                        let dy = cur_pt.y - RESIZE_START_CY.load(Ordering::Relaxed);
                        let start = [
                            RESIZE_START_L.load(Ordering::Relaxed),
                            RESIZE_START_T.load(Ordering::Relaxed),
                            RESIZE_START_R.load(Ordering::Relaxed),
                            RESIZE_START_B.load(Ordering::Relaxed),
                        ];
                        let last = [
                            RESIZE_LAST_L.load(Ordering::Relaxed),
                            RESIZE_LAST_T.load(Ordering::Relaxed),
                            RESIZE_LAST_R.load(Ordering::Relaxed),
                            RESIZE_LAST_B.load(Ordering::Relaxed),
                        ];
                        let nr = compute_resized_rect(
                            start,
                            edge,
                            dx,
                            dy,
                            RESIZE_MIN_W.load(Ordering::Relaxed),
                            RESIZE_MIN_H.load(Ordering::Relaxed),
                        );
                        if nr != last {
                            RESIZE_LAST_L.store(nr[0], Ordering::Relaxed);
                            RESIZE_LAST_T.store(nr[1], Ordering::Relaxed);
                            RESIZE_LAST_R.store(nr[2], Ordering::Relaxed);
                            RESIZE_LAST_B.store(nr[3], Ordering::Relaxed);
                            let _ = SetWindowPos(
                                hwnd,
                                None,
                                nr[0],
                                nr[1],
                                (nr[2] - nr[0]).max(1),
                                (nr[3] - nr[1]).max(1),
                                SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                    }
                    let cur = cursor_for_resize_edge(edge);
                    if !cur.is_null() {
                        let _ = SetCursor(cur);
                    }
                    return LRESULT(0);
                }
            }
            WM_LBUTTONUP => {
                if RESIZE_EDGE.load(Ordering::Acquire) != 0
                    && hwnd.0 as isize == HOOKED_HWND.load(Ordering::Relaxed)
                {
                    finish_resize(hwnd, false, true);
                    return LRESULT(0);
                }
            }
            WM_CANCELMODE => {
                if RESIZE_EDGE.load(Ordering::Acquire) != 0
                    && hwnd.0 as isize == HOOKED_HWND.load(Ordering::Relaxed)
                {
                    finish_resize(hwnd, false, true);
                    return LRESULT(0);
                }
            }
            WM_CAPTURECHANGED => {
                if RESIZE_EDGE.load(Ordering::Acquire) != 0
                    && hwnd.0 as isize == HOOKED_HWND.load(Ordering::Relaxed)
                {
                    finish_resize(hwnd, false, false);
                }
            }
            // Route HTCAPTION left-button-down straight to DefWindowProcW so Windows enters
            // the native SC_MOVE modal drag loop directly (with genuine screen coords and
            // EVENT_SYSTEM_MOVESIZESTART / MOVESIZEEND for NyanWM), without winit's dummy
            // WM_MOUSEMOVE(0,0) injection or dragging-flag state latch.
            WM_NCLBUTTONDOWN if wparam.0 == HTCAPTION as usize => {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            // Explicit maximize/restore on HTCAPTION double-click because WS_CAPTION is stripped.
            WM_NCLBUTTONDBLCLK if wparam.0 == HTCAPTION as usize => {
                let cmd = if IsZoomed(hwnd).as_bool() {
                    SW_RESTORE
                } else {
                    SW_MAXIMIZE
                };
                let _ = ShowWindow(hwnd, cmd);
                return LRESULT(0);
            }
            // Swallow non-client right-clicks on HTCAPTION so Windows NEVER pops a native Win32
            // system menu, and forward the client pixel coordinates to OpenExplorer's sidebar
            // Sections visibility menu on button release.
            WM_NCRBUTTONDOWN | WM_NCRBUTTONDBLCLK if wparam.0 == HTCAPTION as usize => {
                return LRESULT(0);
            }
            WM_NCRBUTTONUP if wparam.0 == HTCAPTION as usize => {
                let (sx, sy) = unpack_lparam_coords(lparam.0);
                let mut pt = POINT { x: sx, y: sy };
                if ScreenToClient(hwnd, &mut pt).as_bool() {
                    if let Ok(mut pending) = pending_sidebar_rclick_lock().try_lock() {
                        *pending = Some((pt.x, pt.y));
                    }
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                return LRESULT(0);
            }
            WM_SETTINGCHANGE => {
                WALLPAPER_DIRTY.store(true, Ordering::Release);
                SETTING_CHANGED.store(true, Ordering::Release);
                // Wake winit/eframe immediately so external Dark <-> Light switches apply inside NyanWM's curtain.
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            WM_DISPLAYCHANGE => {
                WALLPAPER_DIRTY.store(true, Ordering::Release);
            }
            m if m == crate::tray::WM_TRAY_CALLBACK => {
                crate::tray::handle_tray_wndproc_message(hwnd, (lparam.0 & 0xFFFF) as u32);
                InvalidateRect(hwnd, std::ptr::null(), 0);
                return LRESULT(0);
            }
            // Capture Ctrl+C / Ctrl+X / Ctrl+V / Ctrl+Shift+C / Ctrl+Z / Ctrl+Y / Ctrl+A directly
            // at the Win32 level! egui-winit 0.31 swallows Ctrl+V completely (without emitting any
            // event or repaint) whenever the Windows clipboard holds CF_HDROP files instead of text,
            // and also swallows Ctrl+Shift+C into Event::Copy. Forwarding to CallWindowProcW keeps
            // normal TextEdit editing intact while our atomic bits wake egui immediately.
            WM_KEYDOWN => {
                if wparam.0 == VK_ESCAPE_VAL
                    && RESIZE_EDGE.load(Ordering::Acquire) != 0
                    && hwnd.0 as isize == HOOKED_HWND.load(Ordering::Relaxed)
                {
                    finish_resize(hwnd, true, true);
                    return LRESULT(0);
                }
                let is_repeat = (lparam.0 & 0x4000_0000) != 0;
                if !is_repeat {
                    let ctrl = ((GetKeyState(0x11) | GetAsyncKeyState(0x11)) as u16 & 0x8000) != 0; // VK_CONTROL
                    let alt = ((GetKeyState(0x12) | GetAsyncKeyState(0x12)) as u16 & 0x8000) != 0; // VK_MENU
                    if ctrl && !alt {
                        let shift =
                            ((GetKeyState(0x10) | GetAsyncKeyState(0x10)) as u16 & 0x8000) != 0; // VK_SHIFT
                        let bit = match wparam.0 as u32 {
                            0x43 => {
                                if shift {
                                    BIT_COPY_PATH
                                } else {
                                    BIT_COPY
                                }
                            }
                            0x58 if !shift => BIT_CUT,
                            0x56 if !shift => BIT_PASTE,
                            0x5A => {
                                if shift {
                                    BIT_REDO
                                } else {
                                    BIT_UNDO
                                }
                            }
                            0x59 if !shift => BIT_REDO,
                            0x41 if !shift => BIT_SELECT_ALL,
                            0x57 if !shift => BIT_CLOSE_WIN,
                            0x51 if !shift => BIT_QUIT_APP,
                            _ => 0,
                        };
                        if bit != 0 {
                            PENDING_CTRL_BITS.fetch_or(bit, Ordering::SeqCst);
                            // Force WM_PAINT so winit/eframe always runs a frame immediately
                            // even when egui-winit swallows Ctrl+V with repaint=false.
                            InvalidateRect(hwnd, std::ptr::null(), 0);
                        }
                    }
                }
            }
            _ => {}
        }
        let orig = ORIG_WNDPROC.load(Ordering::Relaxed);
        if orig != 0 {
            let proc: WNDPROC = std::mem::transmute(orig);
            CallWindowProcW(proc, hwnd, msg, wparam, lparam)
        } else {
            LRESULT(0)
        }
    }

    #[repr(C)]
    struct Margins {
        left: i32,
        right: i32,
        top: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct AccentPolicy {
        accent_state: u32,
        accent_flags: u32,
        gradient_color: u32,
        animation_id: u32,
    }

    #[repr(C)]
    struct WindowCompositionAttribData {
        attrib: u32,
        pv_data: *mut c_void,
        cb_data: usize,
    }

    #[repr(C)]
    struct DwmBlurBehind {
        dw_flags: u32,
        f_enable: i32,
        h_rgn_blur: *mut c_void,
        f_transition_on_maximized: i32,
    }

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmEnableBlurBehindWindow(hwnd: HWND, p_blur_behind: *const DwmBlurBehind) -> i32;
        fn DwmExtendFrameIntoClientArea(hwnd: HWND, p_mar_inset: *const Margins) -> i32;
        fn DwmGetWindowAttribute(
            hwnd: HWND,
            dw_attribute: u32,
            pv_attribute: *mut c_void,
            cb_attribute: u32,
        ) -> i32;
        fn DwmSetWindowAttribute(
            hwnd: HWND,
            dw_attribute: u32,
            pv_attribute: *const c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcessId() -> u32;
    }

    type SetWindowCompositionAttributeFn =
        unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> i32;

    struct FindCtx {
        pid: u32,
        best_hwnd: HWND,
        best_score: i32,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut FindCtx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == ctx.pid {
            let owner = GetWindow(hwnd, GW_OWNER).unwrap_or(HWND(std::ptr::null_mut()));
            let mut rect = RECT::default();
            if owner.0.is_null() && GetWindowRect(hwnd, &mut rect).is_ok() {
                let w = rect.right - rect.left;
                let h = rect.bottom - rect.top;
                let mut cls = [0u16; 96];
                let cls_len = GetClassNameW(hwnd, &mut cls) as usize;
                let cls_name = String::from_utf16_lossy(&cls[..cls_len]);
                let mut title = [0u16; 128];
                let title_len = GetWindowTextW(hwnd, &mut title) as usize;
                let title_str = String::from_utf16_lossy(&title[..title_len]);
                let visible = IsWindowVisible(hwnd).as_bool();
                let score = super::score_main_window_candidate(&cls_name, &title_str, visible, w, h);
                if score > ctx.best_score {
                    ctx.best_score = score;
                    ctx.best_hwnd = hwnd;
                }
            }
        }
        BOOL(1)
    }

    pub fn find_main_hwnd() -> Option<isize> {
        unsafe {
            let mut ctx = FindCtx {
                pid: GetCurrentProcessId(),
                best_hwnd: HWND(std::ptr::null_mut()),
                best_score: 0,
            };
            let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut FindCtx as isize));
            if ctx.best_hwnd.0.is_null() || ctx.best_score <= 0 {
                None
            } else {
                Some(ctx.best_hwnd.0 as isize)
            }
        }
    }

    /// Strips native Win32 caption/border styles, enforces OpenGL-safe `WS_CLIPSIBLINGS |
    /// WS_CLIPCHILDREN`, advertises `NyanWM_NativeChrome` (so NyanWM never draws a duplicate
    /// top bar even if the `.exe` is renamed e.g. `OpenExplorer(1).exe`), and subclasses
    /// non-client paint/erase messages so Windows NEVER flashes over the GL swapchain.
    pub fn enforce_frameless_window(hwnd_raw: isize) {
        if hwnd_raw == 0 || HOOKED_HWND.load(Ordering::Relaxed) == hwnd_raw {
            return;
        }
        let hwnd = HWND(hwnd_raw as *mut c_void);
        unsafe {
            let _ = SetPropW(hwnd, w!("NyanWM_NativeChrome"), HANDLE(1 as *mut c_void));

            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let strip = (WS_CAPTION.0 | WS_DLGFRAME.0 | WS_BORDER.0 | WS_THICKFRAME.0) as isize;
            let add = (WS_CLIPSIBLINGS.0 | WS_CLIPCHILDREN.0) as isize;
            let new_style = (style & !strip) | add;
            if new_style != style {
                SetWindowLongPtrW(hwnd, GWL_STYLE, new_style);
            }

            let prev = SetWindowLongPtrW(
                hwnd,
                GWLP_WNDPROC,
                frameless_wndproc as *const () as isize,
            );
            if prev != 0 {
                ORIG_WNDPROC.store(prev, Ordering::Relaxed);
                HOOKED_HWND.store(hwnd_raw, Ordering::Relaxed);
            }

            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    /// Configures Win11 dark titlebar attribute & rounded corners (`DWMWCP_ROUND` only when still
    /// at `DWMWCP_DEFAULT`), and explicitly disables legacy Win10 `ACCENT_ENABLE_ACRYLICBLURBEHIND`
    /// so our GPU GLSL Liquid Glass v4.1 renders vivid wallpaper refraction on floating sidebars
    /// without DWM desaturation or drag lag.
    pub fn apply_liquid_glass(hwnd_raw: isize, _enabled: bool, is_dark: bool, _opacity: f32) {
        if hwnd_raw == 0 {
            return;
        }
        let hwnd = HWND(hwnd_raw as *mut c_void);
        unsafe {
            const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
            const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
            const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
            const DWMWCP_DEFAULT: u32 = 0;
            const DWMWCP_ROUND: u32 = 2;
            const DWMSBT_NONE: u32 = 1;

            let dark_val: u32 = if is_dark { 1 } else { 0 };
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_val as *const u32 as *const c_void,
                size_of::<u32>() as u32,
            );

            // Preserve any explicit corner preference already set by NyanWM or the OS
            // (e.g. DWMWCP_DONOTROUND = 1 or DWMWCP_ROUNDSMALL = 3); only write DWMWCP_ROUND
            // if the window is still at DWMWCP_DEFAULT (0).
            let mut cur_corner: u32 = DWMWCP_DEFAULT;
            let hr_corner = DwmGetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &mut cur_corner as *mut u32 as *mut c_void,
                size_of::<u32>() as u32,
            );
            if hr_corner == 0 && cur_corner == DWMWCP_DEFAULT {
                let corner_val: u32 = DWMWCP_ROUND;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    &corner_val as *const u32 as *const c_void,
                    size_of::<u32>() as u32,
                );
            }

            let backdrop: u32 = DWMSBT_NONE;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &backdrop as *const u32 as *const c_void,
                size_of::<u32>() as u32,
            );

            let margins = Margins {
                left: 0,
                right: 0,
                top: 0,
                bottom: 0,
            };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

            // Explicitly turn off DWM blur-behind alpha compositing so WGL OpenGL never
            // clashes with Wallpaper Engine's live DXGI flip-model desktop surface.
            let bb = DwmBlurBehind {
                dw_flags: 1, // DWM_BB_ENABLE
                f_enable: 0,
                h_rgn_blur: std::ptr::null_mut(),
                f_transition_on_maximized: 0,
            };
            let _ = DwmEnableBlurBehindWindow(hwnd, &bb);

            if let Ok(hmod) = GetModuleHandleA(PCSTR(b"user32.dll\0".as_ptr())) {
                if let Some(proc) =
                    GetProcAddress(hmod, PCSTR(b"SetWindowCompositionAttribute\0".as_ptr()))
                {
                    let set_wca: SetWindowCompositionAttributeFn = std::mem::transmute(proc);
                    let mut policy = AccentPolicy {
                        accent_state: 0, // ACCENT_DISABLED (crisp opaque base + GPU Liquid Glass panels)
                        accent_flags: 0,
                        gradient_color: 0,
                        animation_id: 0,
                    };
                    let mut data = WindowCompositionAttribData {
                        attrib: 19,
                        pv_data: &mut policy as *mut AccentPolicy as *mut c_void,
                        cb_data: size_of::<AccentPolicy>(),
                    };
                    let _ = set_wca(hwnd, &mut data);
                }
            }
        }
    }

    pub fn query_window_monitor_geometry(hwnd_raw: isize) -> WindowMonitorGeometry {
        if hwnd_raw == 0 {
            return WindowMonitorGeometry::default();
        }
        unsafe {
            let hwnd = HWND(hwnd_raw as *mut c_void);
            let mut pt = POINT { x: 0, y: 0 };
            let _ = ClientToScreen(hwnd, &mut pt);
            let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let mon_rect = if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                let r = mi.rcMonitor;
                [
                    r.left as f32,
                    r.top as f32,
                    (r.right - r.left).max(1) as f32,
                    (r.bottom - r.top).max(1) as f32,
                ]
            } else {
                [0.0, 0.0, 1920.0, 1080.0]
            };
            WindowMonitorGeometry {
                client_origin: [pt.x as f32, pt.y as f32],
                monitor_rect: mon_rect,
            }
        }
    }

    /// Win11 24H2+-safe wallpaper signature (`SPI_GETDESKWALLPAPER` with `TranscodedWallpaper`
    /// fallback). Never uses `GetDCEx(WorkerW)` / `PrintWindow(WorkerW)`.
    pub fn current_wallpaper_signature() -> Option<(String, u64)> {
        let mut buf = [0u16; 520];
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETDESKWALLPAPER,
                buf.len() as u32,
                Some(buf.as_mut_ptr() as *mut c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
            .is_ok()
        };
        let mut path_str = if ok {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..len]).trim().to_string()
        } else {
            String::new()
        };
        if path_str.is_empty() || !std::path::Path::new(&path_str).is_file() {
            if let Some(roaming) = dirs::config_dir() {
                let transcoded = roaming
                    .join("Microsoft")
                    .join("Windows")
                    .join("Themes")
                    .join("TranscodedWallpaper");
                if transcoded.is_file() {
                    path_str = transcoded.to_string_lossy().into_owned();
                }
            }
        }
        if path_str.is_empty() {
            return None;
        }
        let mtime = std::fs::metadata(&path_str)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Some((path_str, mtime))
    }

    /// Decodes the desktop wallpaper on a background thread (capped at 1280px max dimension)
    /// and computes a chromatically weighted linear average for Tahoe window-tint harmony.
    pub fn load_wallpaper_rgba(sig: (String, u64)) -> Option<DecodedWallpaper> {
        let bytes = std::fs::read(&sig.0).ok()?;
        let img = image::load_from_memory(&bytes).ok()?;
        let resized = if img.width() > 1280 || img.height() > 1280 {
            img.resize(1280, 1280, image::imageops::FilterType::Triangle)
        } else {
            img
        };
        let rgba_img = resized.to_rgba8();
        let (w, h) = rgba_img.dimensions();
        let raw = rgba_img.into_raw();

        let mut sum = [0.0f64; 3];
        let mut wsum = 0.0f64;
        let step = ((w * h) / 4096).max(1) as usize;
        for px in raw.chunks_exact(4).step_by(step) {
            let r = (px[0] as f64 / 255.0).powf(2.2);
            let g = (px[1] as f64 / 255.0).powf(2.2);
            let b = (px[2] as f64 / 255.0).powf(2.2);
            let cmax = r.max(g).max(b);
            let cmin = r.min(g).min(b);
            let weight = 0.25 + (cmax - cmin) * 2.0;
            sum[0] += r * weight;
            sum[1] += g * weight;
            sum[2] += b * weight;
            wsum += weight;
        }
        let inv = if wsum > 1e-6 { 1.0 / wsum } else { 1.0 };
        let avg_srgb = [
            (sum[0] * inv).clamp(0.0, 1.0).powf(1.0 / 2.2) as f32,
            (sum[1] * inv).clamp(0.0, 1.0).powf(1.0 / 2.2) as f32,
            (sum[2] * inv).clamp(0.0, 1.0).powf(1.0 / 2.2) as f32,
        ];
        Some(DecodedWallpaper {
            width: w,
            height: h,
            rgba: raw,
            avg_srgb,
            signature: sig,
        })
    }

    fn is_wallpaper_engine_or_bar_pid(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        unsafe {
            let Ok(hp) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let mut buf = [0u16; 260];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(hp, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
            let _ = CloseHandle(hp);
            if !ok || len == 0 {
                return false;
            }
            let full = String::from_utf16_lossy(&buf[..len as usize]);
            let stem = std::path::Path::new(&full)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            stem.starts_with("wallpaper32")
                || stem.starts_with("wallpaper64")
                || stem.starts_with("webwallpaper")
                || stem == "ui32"
                || stem == "yasb"
        }
    }

    fn sample_rgba_bilinear(buf: &[u8], w: u32, h: u32, fx: f32, fy: f32, is_bgra: bool) -> [f32; 3] {
        let max_x = (w as i32 - 1).max(0);
        let max_y = (h as i32 - 1).max(0);
        let x0 = (fx.floor() as i32).clamp(0, max_x);
        let y0 = (fy.floor() as i32).clamp(0, max_y);
        let x1 = (x0 + 1).min(max_x);
        let y1 = (y0 + 1).min(max_y);
        let tx = (fx - x0 as f32).clamp(0.0, 1.0);
        let ty = (fy - y0 as f32).clamp(0.0, 1.0);
        let stride = w as usize * 4;
        let idx = |x: i32, y: i32| y as usize * stride + x as usize * 4;
        let i00 = idx(x0, y0);
        let i10 = idx(x1, y0);
        let i01 = idx(x0, y1);
        let i11 = idx(x1, y1);
        let w00 = (1.0 - tx) * (1.0 - ty);
        let w10 = tx * (1.0 - ty);
        let w01 = (1.0 - tx) * ty;
        let w11 = tx * ty;
        let ch = |c: usize| -> f32 {
            buf[i00 + c] as f32 * w00
                + buf[i10 + c] as f32 * w10
                + buf[i01 + c] as f32 * w01
                + buf[i11 + c] as f32 * w11
        };
        if is_bgra {
            [ch(2), ch(1), ch(0)]
        } else {
            [ch(0), ch(1), ch(2)]
        }
    }

    /// Computes a monitor-exact behind-window scene texture (desktop wallpaper + every visible
    /// non-cloaked window strictly BELOW `my_hwnd_raw` in Z-order) on a worker thread.
    /// Never uses `WDA_EXCLUDEFROMCAPTURE` (remains 100% visible in OBS/screenshots) and never
    /// feeds back on OpenExplorer itself.
    pub fn compose_behind_window_backdrop(
        my_hwnd_raw: isize,
        mon_rect: [f32; 4],
        base_wp: &DecodedWallpaper,
    ) -> DecodedWallpaper {
        if my_hwnd_raw == 0 || base_wp.width == 0 || base_wp.height == 0 {
            return base_wp.clone();
        }
        let mon_l = mon_rect[0].round() as i32;
        let mon_t = mon_rect[1].round() as i32;
        let mon_w = (mon_rect[2].round() as i32).max(1);
        let mon_h = (mon_rect[3].round() as i32).max(1);
        let mon_r = mon_l + mon_w;
        let mon_b = mon_t + mon_h;

        let mut behind: Vec<(HWND, RECT, RECT)> = Vec::new();
        unsafe {
            const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
            const DWMWA_CLOAKED: u32 = 14;
            const LWA_ALPHA: u32 = 0x02;

            let my_hwnd = HWND(my_hwnd_raw as *mut c_void);
            let my_pid = GetCurrentProcessId();
            let mut cur = GetWindow(my_hwnd, GW_HWNDNEXT).unwrap_or(HWND(std::ptr::null_mut()));
            let mut steps = 0usize;
            while !cur.0.is_null() && steps < 180 && behind.len() < 8 {
                steps += 1;
                let h = cur;
                cur = GetWindow(cur, GW_HWNDNEXT).unwrap_or(HWND(std::ptr::null_mut()));

                if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                    continue;
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(h, Some(&mut pid));
                if pid == my_pid {
                    continue;
                }
                let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
                if (ex & WS_EX_TRANSPARENT.0) != 0 {
                    continue;
                }
                if (ex & WS_EX_LAYERED.0) != 0 {
                    let mut alpha = 255u8;
                    let mut flags = 0u32;
                    if GetLayeredWindowAttributes(h, std::ptr::null_mut(), &mut alpha, &mut flags) != 0
                        && (flags & LWA_ALPHA) != 0
                        && alpha < 16
                    {
                        continue;
                    }
                }
                let mut cloaked = 0u32;
                if DwmGetWindowAttribute(
                    h,
                    DWMWA_CLOAKED,
                    &mut cloaked as *mut u32 as *mut c_void,
                    size_of::<u32>() as u32,
                ) == 0
                    && cloaked != 0
                {
                    continue;
                }
                let mut cls = [0u16; 64];
                let clen = GetClassNameW(h, &mut cls) as usize;
                let cname = String::from_utf16_lossy(&cls[..clen]);
                if matches!(
                    cname.as_str(),
                    "Progman"
                        | "WorkerW"
                        | "Shell_TrayWnd"
                        | "Shell_SecondaryTrayWnd"
                        | "YasbBar"
                        | "ApplicationFrameInputSinkWindow"
                        | "EdgeUiInputTopWndClass"
                        | "Windows.UI.Core.CoreWindow"
                ) || cname.starts_with("HyprWin")
                    || cname.starts_with("NyanWM")
                {
                    continue;
                }
                if is_wallpaper_engine_or_bar_pid(pid) {
                    continue;
                }

                let mut wr = RECT::default();
                if GetWindowRect(h, &mut wr).is_err() {
                    continue;
                }
                let mut eb = wr;
                let _ = DwmGetWindowAttribute(
                    h,
                    DWMWA_EXTENDED_FRAME_BOUNDS,
                    &mut eb as *mut RECT as *mut c_void,
                    size_of::<RECT>() as u32,
                );
                let ew = eb.right - eb.left;
                let eh = eb.bottom - eb.top;
                if ew < 48 || eh < 48 {
                    continue;
                }
                // Check intersection with this monitor
                if eb.right <= mon_l || eb.left >= mon_r || eb.bottom <= mon_t || eb.top >= mon_b {
                    continue;
                }
                let covers_all =
                    eb.left <= mon_l && eb.top <= mon_t && eb.right >= mon_r && eb.bottom >= mon_b;
                behind.push((h, wr, eb));
                if covers_all {
                    break;
                }
            }
        }

        // Fast path: bare desktop wallpaper behind OpenExplorer -> 0 PrintWindow calls!
        if behind.is_empty() {
            return base_wp.clone();
        }

        let scale = (960.0 / (mon_w.max(mon_h) as f32)).min(1.0);
        let comp_w = ((mon_w as f32 * scale).round() as u32).max(64);
        let comp_h = ((mon_h as f32 * scale).round() as u32).max(64);
        let mut canvas = vec![0u8; (comp_w * comp_h * 4) as usize];

        // 1. Seed canvas with aspect-fill desktop wallpaper matching shader `top_px_to_wp_uv`
        let mon_aspect = mon_w as f32 / mon_h as f32;
        let wp_aspect = base_wp.width as f32 / base_wp.height.max(1) as f32;
        let (su, sv) = if wp_aspect > mon_aspect {
            (mon_aspect / wp_aspect, 1.0)
        } else {
            (1.0, wp_aspect / mon_aspect)
        };
        let wp_wf = (base_wp.width - 1).max(1) as f32;
        let wp_hf = (base_wp.height - 1).max(1) as f32;
        for cy in 0..comp_h {
            let mv = (cy as f32 + 0.5) / comp_h as f32;
            let v = ((mv - 0.5) * sv + 0.5).clamp(0.0, 1.0);
            let fy = v * wp_hf;
            let row_off = cy as usize * comp_w as usize * 4;
            for cx in 0..comp_w {
                let mu = (cx as f32 + 0.5) / comp_w as f32;
                let u = ((mu - 0.5) * su + 0.5).clamp(0.0, 1.0);
                let fx = u * wp_wf;
                let rgb = sample_rgba_bilinear(&base_wp.rgba, base_wp.width, base_wp.height, fx, fy, false);
                let o = row_off + cx as usize * 4;
                canvas[o] = rgb[0].round().clamp(0.0, 255.0) as u8;
                canvas[o + 1] = rgb[1].round().clamp(0.0, 255.0) as u8;
                canvas[o + 2] = rgb[2].round().clamp(0.0, 255.0) as u8;
                canvas[o + 3] = 255;
            }
        }

        // 2. Composite behind windows bottom-to-top using PrintWindow(PW_RENDERFULLCONTENT)
        const PW_RENDERFULLCONTENT: u32 = 2;
        behind.reverse();
        unsafe {
            let screen_dc = GetDC(HWND(std::ptr::null_mut()));
            let mem_dc = CreateCompatibleDC(screen_dc);
            if !mem_dc.0.is_null() {
                for (h, wr, eb) in behind {
                    let win_w = (wr.right - wr.left).clamp(1, 7680);
                    let win_h = (wr.bottom - wr.top).clamp(1, 7680);
                    let bmi = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: win_w,
                            biHeight: -win_h, // top-down BGRA
                            biPlanes: 1,
                            biBitCount: 32,
                            biCompression: BI_RGB.0,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
                    let hbmp = CreateDIBSection(
                        mem_dc,
                        &bmi,
                        DIB_RGB_COLORS,
                        &mut bits_ptr,
                        None,
                        0,
                    );
                    let Ok(hbmp) = hbmp else { continue };
                    if hbmp.0.is_null() || bits_ptr.is_null() {
                        let _ = DeleteObject(hbmp);
                        continue;
                    }
                    let old_obj = SelectObject(mem_dc, hbmp);
                    let mut ok = PrintWindow(h, mem_dc, PW_RENDERFULLCONTENT) != 0;
                    let pixel_bytes = std::slice::from_raw_parts(
                        bits_ptr as *const u8,
                        (win_w as usize) * (win_h as usize) * 4,
                    );
                    let is_non_black = |buf: &[u8]| -> bool {
                        let cx0 = (eb.left - wr.left).clamp(0, win_w - 1);
                        let cy0 = (eb.top - wr.top).clamp(0, win_h - 1);
                        let cx1 = (eb.right - wr.left).clamp(cx0 + 1, win_w);
                        let cy1 = (eb.bottom - wr.top).clamp(cy0 + 1, win_h);
                        let cw = (cx1 - cx0).max(1);
                        let ch = (cy1 - cy0).max(1);
                        for gy in 1..=6 {
                            let sy = (cy0 + (ch * gy) / 7).clamp(0, win_h - 1) as usize;
                            for gx in 1..=6 {
                                let sx = (cx0 + (cw * gx) / 7).clamp(0, win_w - 1) as usize;
                                let o = (sy * win_w as usize + sx) * 4;
                                if buf[o] > 3 || buf[o + 1] > 3 || buf[o + 2] > 3 {
                                    return true;
                                }
                            }
                        }
                        false
                    };
                    if !ok || !is_non_black(pixel_bytes) {
                        ok = PrintWindow(h, mem_dc, 0) != 0 && is_non_black(pixel_bytes);
                    }
                    if ok {
                        let vis_l = eb.left.max(mon_l);
                        let vis_t = eb.top.max(mon_t);
                        let vis_r = eb.right.min(mon_r);
                        let vis_b = eb.bottom.min(mon_b);
                        let dx0 = (((vis_l - mon_l) as f32 * scale).floor() as i32).clamp(0, comp_w as i32);
                        let dy0 = (((vis_t - mon_t) as f32 * scale).floor() as i32).clamp(0, comp_h as i32);
                        let dx1 = (((vis_r - mon_l) as f32 * scale).ceil() as i32).clamp(0, comp_w as i32);
                        let dy1 = (((vis_b - mon_t) as f32 * scale).ceil() as i32).clamp(0, comp_h as i32);

                        let eb_l = eb.left as f32;
                        let eb_t = eb.top as f32;
                        let eb_r = eb.right as f32;
                        let eb_b = eb.bottom as f32;
                        let corner_r = 12.0f32;

                        for dy in dy0..dy1 {
                            let desk_y = mon_t as f32 + (dy as f32 + 0.5) / scale;
                            let sy = (desk_y - wr.top as f32).clamp(0.0, (win_h - 1).max(0) as f32);
                            let ins_y = (desk_y - eb_t).min(eb_b - desk_y);
                            let near_v = ins_y < corner_r;
                            let row_off = dy as usize * comp_w as usize * 4;
                            for dx in dx0..dx1 {
                                let desk_x = mon_l as f32 + (dx as f32 + 0.5) / scale;
                                let ins_x = (desk_x - eb_l).min(eb_r - desk_x);
                                let mut alpha = 1.0f32;
                                if near_v && ins_x < corner_r {
                                    let cx = corner_r - ins_x;
                                    let cy = corner_r - ins_y;
                                    let d = (cx * cx + cy * cy).sqrt() - corner_r;
                                    alpha = (0.5 - d * 0.5).clamp(0.0, 1.0);
                                    if alpha <= 0.01 {
                                        continue;
                                    }
                                }
                                let sx = (desk_x - wr.left as f32).clamp(0.0, (win_w - 1).max(0) as f32);
                                let rgb = sample_rgba_bilinear(
                                    pixel_bytes,
                                    win_w as u32,
                                    win_h as u32,
                                    sx,
                                    sy,
                                    true,
                                );
                                let o = row_off + dx as usize * 4;
                                if alpha >= 0.99 {
                                    canvas[o] = rgb[0].round().clamp(0.0, 255.0) as u8;
                                    canvas[o + 1] = rgb[1].round().clamp(0.0, 255.0) as u8;
                                    canvas[o + 2] = rgb[2].round().clamp(0.0, 255.0) as u8;
                                    canvas[o + 3] = 255;
                                } else {
                                    let inv = 1.0 - alpha;
                                    canvas[o] = (rgb[0] * alpha + canvas[o] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                                    canvas[o + 1] = (rgb[1] * alpha + canvas[o + 1] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                                    canvas[o + 2] = (rgb[2] * alpha + canvas[o + 2] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                                    canvas[o + 3] = 255;
                                }
                            }
                        }
                    }
                    SelectObject(mem_dc, old_obj);
                    let _ = DeleteObject(hbmp);
                }
                let _ = DeleteDC(mem_dc);
            }
            if !screen_dc.0.is_null() {
                let _ = ReleaseDC(HWND(std::ptr::null_mut()), screen_dc);
            }
        }

        DecodedWallpaper {
            width: comp_w,
            height: comp_h,
            rgba: canvas,
            avg_srgb: base_wp.avg_srgb,
            signature: base_wp.signature.clone(),
        }
    }
}

#[cfg(windows)]
pub use win_glass::{
    apply_liquid_glass, compose_behind_window_backdrop, current_wallpaper_signature,
    enforce_frameless_window, find_main_hwnd, is_window_visible_and_unminimized, is_wndproc_hooked,
    load_wallpaper_rgba, query_window_monitor_geometry, reapply_resize_cursor_if_needed,
    set_window_drag_hit_zones, take_ctrl_shortcuts, take_pending_nc_rclick, take_setting_changed,
    take_wallpaper_dirty, trim_process_working_set,
};

#[cfg(not(windows))]
pub fn reapply_resize_cursor_if_needed() {}

#[cfg(not(windows))]
pub fn set_window_drag_hit_zones(_zones: DragHitZones) {}

#[cfg(not(windows))]
pub fn take_pending_nc_rclick() -> Option<(i32, i32)> {
    None
}

#[cfg(not(windows))]
pub fn find_main_hwnd() -> Option<isize> {
    None
}

#[cfg(not(windows))]
pub fn enforce_frameless_window(_hwnd_raw: isize) {}

#[cfg(not(windows))]
pub fn apply_liquid_glass(_hwnd_raw: isize, _enabled: bool, _is_dark: bool, _opacity: f32) {}

#[cfg(not(windows))]
pub fn is_wndproc_hooked() -> bool {
    false
}

#[cfg(not(windows))]
pub fn is_window_visible_and_unminimized(_hwnd_raw: isize) -> bool {
    true
}

#[cfg(not(windows))]
pub fn trim_process_working_set() {}

#[cfg(not(windows))]
pub fn take_ctrl_shortcuts() -> WinCtrlShortcuts {
    WinCtrlShortcuts::default()
}

#[cfg(not(windows))]
pub fn take_wallpaper_dirty() -> bool {
    false
}

#[cfg(not(windows))]
pub fn take_setting_changed() -> bool {
    false
}

#[cfg(not(windows))]
pub fn query_window_monitor_geometry(_hwnd_raw: isize) -> WindowMonitorGeometry {
    WindowMonitorGeometry::default()
}

#[cfg(not(windows))]
pub fn current_wallpaper_signature() -> Option<(String, u64)> {
    None
}

#[cfg(not(windows))]
pub fn load_wallpaper_rgba(_sig: (String, u64)) -> Option<DecodedWallpaper> {
    None
}

#[cfg(not(windows))]
pub fn compose_behind_window_backdrop(
    _my_hwnd_raw: isize,
    _mon_rect: [f32; 4],
    base_wp: &DecodedWallpaper,
) -> DecodedWallpaper {
    base_wp.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_sidebar_zones() -> DragHitZones {
        // Simulates a 220x800 physical-px sidebar:
        // - outer 6px left/top/bottom resize edges excluded from drag_rect
        // - right 4px sidebar resize divider excluded from drag_rect
        // - traffic lights, [☰] + [◫], section header, bookmark rows, and scrollbar excluded
        DragHitZones {
            drag_rects: vec![[6, 6, 216, 794]],
            exclude_rects: vec![
                [21, 16, 73, 44],   // traffic lights (with 1px x-expansion)
                [146, 16, 204, 44], // [☰] + [◫] right button cluster
                [18, 48, 204, 72],  // Bookmarks section header
                [18, 72, 204, 100], // Bookmark row 1 ("Desktop")
                [18, 100, 204, 128], // Bookmark row 2 ("Beats")
            ],
        }
    }

    #[test]
    fn hit_test_drag_zones_allows_empty_sidebar_and_header_gap() {
        let zones = sample_sidebar_zones();

        // Huge empty space below last bookmark ("Beats") -> HTCAPTION
        assert!(hit_test_drag_zones(&zones, 100, 350));
        assert!(hit_test_drag_zones(&zones, 110, 700));

        // Empty gap between traffic lights (right=73) and [☰] [◫] (left=146) -> HTCAPTION
        assert!(hit_test_drag_zones(&zones, 110, 30));
        assert!(hit_test_drag_zones(&zones, 73, 30));
        assert!(hit_test_drag_zones(&zones, 145, 30));

        // Left / top / bottom Liquid Glass card margins (inside 6px resize edge) -> HTCAPTION
        assert!(hit_test_drag_zones(&zones, 10, 200));
        assert!(hit_test_drag_zones(&zones, 100, 10));
        assert!(hit_test_drag_zones(&zones, 100, 790));
    }

    #[test]
    fn hit_test_drag_zones_excludes_interactive_widgets_and_resize_edges() {
        let mut zones = sample_sidebar_zones();
        // Add active scrollbar gutter when overflowing
        zones.exclude_rects.push([188, 48, 204, 780]);

        // Traffic lights -> HTCLIENT
        assert!(!hit_test_drag_zones(&zones, 45, 30));
        assert!(!hit_test_drag_zones(&zones, 21, 16));

        // [☰] and [◫] buttons -> HTCLIENT
        assert!(!hit_test_drag_zones(&zones, 160, 30));
        assert!(!hit_test_drag_zones(&zones, 190, 30));

        // Section header & bookmark rows -> HTCLIENT
        assert!(!hit_test_drag_zones(&zones, 100, 60));
        assert!(!hit_test_drag_zones(&zones, 100, 86));
        assert!(!hit_test_drag_zones(&zones, 100, 114));

        // Active scrollbar gutter -> HTCLIENT
        assert!(!hit_test_drag_zones(&zones, 196, 400));

        // Outer frameless resize edges (left, top, bottom) -> HTCLIENT
        assert!(!hit_test_drag_zones(&zones, 0, 300));
        assert!(!hit_test_drag_zones(&zones, 5, 300));
        assert!(!hit_test_drag_zones(&zones, 100, 3));
        assert!(!hit_test_drag_zones(&zones, 100, 794));
        assert!(!hit_test_drag_zones(&zones, 100, 799));

        // Right-edge sidebar resize handle (216..220) & main pane -> HTCLIENT
        assert!(!hit_test_drag_zones(&zones, 216, 300));
        assert!(!hit_test_drag_zones(&zones, 219, 300));
        assert!(!hit_test_drag_zones(&zones, 400, 300));
    }

    #[test]
    fn hit_test_drag_zones_returns_false_when_overlay_clears_zones() {
        let empty = DragHitZones::default();
        assert!(!hit_test_drag_zones(&empty, 100, 350));
        assert!(!hit_test_drag_zones(&empty, 110, 30));

        // Degenerate / inverted rects are safely ignored
        let degenerate = DragHitZones {
            drag_rects: vec![[100, 100, 100, 200], [200, 100, 150, 200]],
            exclude_rects: vec![],
        };
        assert!(!hit_test_drag_zones(&degenerate, 100, 150));
        assert!(!hit_test_drag_zones(&degenerate, 175, 150));
    }

    #[test]
    fn unpack_lparam_coords_handles_negative_multimonitor_coords() {
        let make_lparam = |x: i16, y: i16| -> isize {
            ((x as u16 as u32) | ((y as u16 as u32) << 16)) as isize
        };
        assert_eq!(unpack_lparam_coords(make_lparam(120, 450)), (120, 450));
        assert_eq!(unpack_lparam_coords(make_lparam(-500, 300)), (-500, 300));
        assert_eq!(unpack_lparam_coords(make_lparam(800, -240)), (800, -240));
        assert_eq!(unpack_lparam_coords(make_lparam(-1920, -1080)), (-1920, -1080));
    }

    #[test]
    fn score_main_window_candidate_rejects_nvidia_dummy_and_prefers_opensound() {
        // Real hidden NVIDIA OpenGL driver dummy windows observed on Windows
        assert_eq!(
            score_main_window_candidate("NVOpenGLPbuffer", "__wglDummyWindowFodder", false, 1440, 764),
            0
        );
        assert_eq!(
            score_main_window_candidate("NVOpenGLPbuffer", "NVOGLDC invisible", false, 1440, 764),
            0
        );
        assert_eq!(
            score_main_window_candidate("Winit Thread Event Target", "", true, 16, 16),
            0
        );
        assert_eq!(
            score_main_window_candidate("IME", "Default IME", false, 300, 300),
            0
        );

        // Real eframe/winit OpenSound window (both before initial reveal and once visible)
        let hidden_main =
            score_main_window_candidate("Window Class", "OpenSound", false, 1240, 780);
        let visible_main =
            score_main_window_candidate("Window Class", "OpenSound", true, 1240, 780);
        assert!(hidden_main >= 1000);
        assert!(visible_main > hidden_main);
    }

    #[test]
    fn pack_lparam_coords_roundtrips_with_unpack_including_negative_coords() {
        for &(x, y) in &[
            (0, 0),
            (120, 450),
            (-500, 300),
            (800, -240),
            (-1920, -1080),
            (32767, -32768),
        ] {
            assert_eq!(unpack_lparam_coords(pack_lparam_coords(x, y)), (x, y));
        }
    }

    #[test]
    fn is_drag_double_click_validates_timing_radius_and_wraparound() {
        assert!(!is_drag_double_click(0, 100, 100, 50, 100, 100, 500, 4, 4));
        assert!(is_drag_double_click(1000, 100, 200, 1250, 103, 197, 500, 4, 4));
        assert!(!is_drag_double_click(1000, 100, 200, 1501, 100, 200, 500, 4, 4));
        assert!(!is_drag_double_click(1000, 100, 200, 1100, 105, 200, 500, 4, 4));
        assert!(!is_drag_double_click(1000, 100, 200, 1100, 100, 205, 500, 4, 4));
        assert!(is_drag_double_click(
            u32::MAX - 50,
            100,
            200,
            100,
            102,
            201,
            500,
            4,
            4
        ));
        assert!(!is_drag_double_click(
            u32::MAX - 50,
            100,
            200,
            600,
            100,
            200,
            500,
            4,
            4
        ));
    }

    #[test]
    fn hit_test_resize_edge_detects_all_eight_directions_and_interior() {
        let (w, h, b) = (1000, 700, 5);
        assert_eq!(hit_test_resize_edge(500, 350, w, h, b), 0);
        assert_eq!(hit_test_resize_edge(12, 12, w, h, b), 0);
        assert_eq!(hit_test_resize_edge(-1, 100, w, h, b), 0);
        assert_eq!(hit_test_resize_edge(w, 100, w, h, b), 0);
        assert_eq!(hit_test_resize_edge(100, h, w, h, b), 0);
        assert_eq!(hit_test_resize_edge(0, 350, w, h, b), RESIZE_EDGE_LEFT);
        assert_eq!(hit_test_resize_edge(w - 1, 350, w, h, b), RESIZE_EDGE_RIGHT);
        assert_eq!(hit_test_resize_edge(500, 0, w, h, b), RESIZE_EDGE_TOP);
        assert_eq!(hit_test_resize_edge(500, h - 1, w, h, b), RESIZE_EDGE_BOTTOM);
        assert_eq!(
            hit_test_resize_edge(1, 10, w, h, b),
            RESIZE_EDGE_LEFT | RESIZE_EDGE_TOP
        );
        assert_eq!(
            hit_test_resize_edge(w - 2, 10, w, h, b),
            RESIZE_EDGE_RIGHT | RESIZE_EDGE_TOP
        );
        assert_eq!(
            hit_test_resize_edge(10, h - 2, w, h, b),
            RESIZE_EDGE_LEFT | RESIZE_EDGE_BOTTOM
        );
        assert_eq!(
            hit_test_resize_edge(w - 1, h - 1, w, h, b),
            RESIZE_EDGE_RIGHT | RESIZE_EDGE_BOTTOM
        );
    }

    #[test]
    fn compute_resized_rect_handles_all_directions_and_pins_min_size() {
        let start = [100, 100, 900, 700];
        let (min_w, min_h) = (420, 360);
        assert_eq!(
            compute_resized_rect(start, RESIZE_EDGE_LEFT, -40, 0, min_w, min_h),
            [60, 100, 900, 700]
        );
        assert_eq!(
            compute_resized_rect(start, RESIZE_EDGE_RIGHT, 50, 0, min_w, min_h),
            [100, 100, 950, 700]
        );
        assert_eq!(
            compute_resized_rect(start, RESIZE_EDGE_LEFT | RESIZE_EDGE_TOP, 999, 999, min_w, min_h),
            [900 - min_w, 700 - min_h, 900, 700]
        );
        assert_eq!(
            compute_resized_rect(start, RESIZE_EDGE_RIGHT | RESIZE_EDGE_BOTTOM, -999, -999, min_w, min_h),
            [100, 100, 100 + min_w, 100 + min_h]
        );
    }
}
