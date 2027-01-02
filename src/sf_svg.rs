//! Authentic Apple SF Symbols SVG Renderer (sourced from `brendanballon/sfsymbols-svg`)
//!
//! Embeds official SF Symbol `.svg` glyph paths into the binary at compile time, rasterizes each
//! symbol once on demand via `resvg` into a crisp 64×64 anti-aliased white-on-transparent GPU
//! texture, and paints it dynamically tinted to any `egui::Color32` (with optional rotation for
//! animated disclosure chevrons).

#![allow(dead_code)]

use egui::{Color32, ColorImage, Mesh, Painter, Pos2, Rect, Shape, TextureHandle, TextureOptions, Vec2};
use std::cell::RefCell;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SfSymbol {
    #[allow(dead_code)]
    Line3Horizontal,
    SidebarLeft,
    MagnifyingGlass,
    Clock,
    Bookmark,
    BookmarkFill,
    InternalDrive,
    ExternalDrive,
    SquareStack3dUp,
    Folder,
    Document,
    ChevronRight,
    ChevronDown,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    ArrowDown,
    Plus,
    Xmark,
    Ellipsis,
    ListBullet,
    Checkmark,
    ArrowCounterclockwise,
    Photo,
    ListBulletIndent,
    SliderHorizontal3,
    ArrowUpRightSquare,
    AppleTerminal,
    SquareAndArrowUp,
    SquareAndArrowDown,
    Gearshape,
    Safari,
    Lock,
    LockOpen,
    Eye,
    RectangleSplit2x1,
    RectangleSplit1x2,
    PlusRectangleOnRectangle,
    XmarkRectangle,
    TextDocument,
    Trash,
    PlayFill,
    BackwardEndFill,
    PauseFill,
    SpeakerWave2,
    SpeakerSlash,
    ICloud,
    ICloudAndArrowDown,
    CheckmarkCircle,
    CheckmarkCircleFill,
    ArrowTrianglehead2Clockwise,
    Network,
    Globe,
    WifiSlash,
    IPhone,
    RectangleSplit3x1,
    RectangleGrid2x2,
    RectangleGrid3x2,
    ArrowUturnBackward,
    ArrowUturnForward,
    Rectangle3Group,
    DocumentOnDocument,
    Scissors,
    DocumentOnClipboard,
    ExclamationmarkTriangle,
    AntennaRadiowaves,
    DotRadiowaves,
    Qrcode,
    Paperplane,
    Wifi,
    House,
    ArrowDownCircle,
    MenubarDockRectangle,
    AppStore,
    FolderBadgePersonCrop,
    MusicNote,
    Film,
    DesktopComputer,
    Star,
    CameraViewfinder,
    GameController,
}

impl SfSymbol {
    pub const ALL: &'static [SfSymbol] = &[
        SfSymbol::Line3Horizontal,
        SfSymbol::SidebarLeft,
        SfSymbol::MagnifyingGlass,
        SfSymbol::Clock,
        SfSymbol::Bookmark,
        SfSymbol::BookmarkFill,
        SfSymbol::InternalDrive,
        SfSymbol::ExternalDrive,
        SfSymbol::SquareStack3dUp,
        SfSymbol::Folder,
        SfSymbol::Document,
        SfSymbol::ChevronRight,
        SfSymbol::ChevronDown,
        SfSymbol::ArrowLeft,
        SfSymbol::ArrowRight,
        SfSymbol::ArrowUp,
        SfSymbol::ArrowDown,
        SfSymbol::Plus,
        SfSymbol::Xmark,
        SfSymbol::Ellipsis,
        SfSymbol::ListBullet,
        SfSymbol::Checkmark,
        SfSymbol::ArrowCounterclockwise,
        SfSymbol::Photo,
        SfSymbol::ListBulletIndent,
        SfSymbol::SliderHorizontal3,
        SfSymbol::ArrowUpRightSquare,
        SfSymbol::AppleTerminal,
        SfSymbol::SquareAndArrowUp,
        SfSymbol::SquareAndArrowDown,
        SfSymbol::Gearshape,
        SfSymbol::Safari,
        SfSymbol::Lock,
        SfSymbol::LockOpen,
        SfSymbol::Eye,
        SfSymbol::RectangleSplit2x1,
        SfSymbol::RectangleSplit1x2,
        SfSymbol::PlusRectangleOnRectangle,
        SfSymbol::XmarkRectangle,
        SfSymbol::TextDocument,
        SfSymbol::Trash,
        SfSymbol::PlayFill,
        SfSymbol::BackwardEndFill,
        SfSymbol::PauseFill,
        SfSymbol::SpeakerWave2,
        SfSymbol::SpeakerSlash,
        SfSymbol::ICloud,
        SfSymbol::ICloudAndArrowDown,
        SfSymbol::CheckmarkCircle,
        SfSymbol::CheckmarkCircleFill,
        SfSymbol::ArrowTrianglehead2Clockwise,
        SfSymbol::Network,
        SfSymbol::Globe,
        SfSymbol::WifiSlash,
        SfSymbol::IPhone,
        SfSymbol::RectangleSplit3x1,
        SfSymbol::RectangleGrid2x2,
        SfSymbol::RectangleGrid3x2,
        SfSymbol::ArrowUturnBackward,
        SfSymbol::ArrowUturnForward,
        SfSymbol::Rectangle3Group,
        SfSymbol::DocumentOnDocument,
        SfSymbol::Scissors,
        SfSymbol::DocumentOnClipboard,
        SfSymbol::ExclamationmarkTriangle,
        SfSymbol::AntennaRadiowaves,
        SfSymbol::DotRadiowaves,
        SfSymbol::Qrcode,
        SfSymbol::Paperplane,
        SfSymbol::Wifi,
        SfSymbol::House,
        SfSymbol::ArrowDownCircle,
        SfSymbol::MenubarDockRectangle,
        SfSymbol::AppStore,
        SfSymbol::FolderBadgePersonCrop,
        SfSymbol::MusicNote,
        SfSymbol::Film,
        SfSymbol::DesktopComputer,
        SfSymbol::Star,
        SfSymbol::CameraViewfinder,
        SfSymbol::GameController,
    ];

    pub fn svg_bytes(self) -> &'static [u8] {
        match self {
            SfSymbol::Line3Horizontal => include_bytes!("../assets/sfsymbols/line.3.horizontal.svg"),
            SfSymbol::SidebarLeft => include_bytes!("../assets/sfsymbols/sidebar.left.svg"),
            SfSymbol::MagnifyingGlass => include_bytes!("../assets/sfsymbols/magnifyingglass.svg"),
            SfSymbol::Clock => include_bytes!("../assets/sfsymbols/clock.svg"),
            SfSymbol::Bookmark => include_bytes!("../assets/sfsymbols/bookmark.svg"),
            SfSymbol::BookmarkFill => include_bytes!("../assets/sfsymbols/bookmark.fill.svg"),
            SfSymbol::InternalDrive => include_bytes!("../assets/sfsymbols/internaldrive.svg"),
            SfSymbol::ExternalDrive => include_bytes!("../assets/sfsymbols/externaldrive.svg"),
            SfSymbol::SquareStack3dUp => include_bytes!("../assets/sfsymbols/square.stack.3d.up.svg"),
            SfSymbol::Folder => include_bytes!("../assets/sfsymbols/folder.svg"),
            SfSymbol::Document => include_bytes!("../assets/sfsymbols/document.svg"),
            SfSymbol::ChevronRight => include_bytes!("../assets/sfsymbols/chevron.right.svg"),
            SfSymbol::ChevronDown => include_bytes!("../assets/sfsymbols/chevron.down.svg"),
            SfSymbol::ArrowLeft => include_bytes!("../assets/sfsymbols/arrow.left.svg"),
            SfSymbol::ArrowRight => include_bytes!("../assets/sfsymbols/arrow.right.svg"),
            SfSymbol::ArrowUp => include_bytes!("../assets/sfsymbols/arrow.up.svg"),
            SfSymbol::ArrowDown => include_bytes!("../assets/sfsymbols/arrow.down.svg"),
            SfSymbol::Plus => include_bytes!("../assets/sfsymbols/plus.svg"),
            SfSymbol::Xmark => include_bytes!("../assets/sfsymbols/xmark.svg"),
            SfSymbol::Ellipsis => include_bytes!("../assets/sfsymbols/ellipsis.svg"),
            SfSymbol::ListBullet => include_bytes!("../assets/sfsymbols/list.bullet.svg"),
            SfSymbol::Checkmark => include_bytes!("../assets/sfsymbols/checkmark.svg"),
            SfSymbol::ArrowCounterclockwise => include_bytes!("../assets/sfsymbols/arrow.counterclockwise.svg"),
            SfSymbol::Photo => include_bytes!("../assets/sfsymbols/photo.svg"),
            SfSymbol::ListBulletIndent => include_bytes!("../assets/sfsymbols/list.bullet.indent.svg"),
            SfSymbol::SliderHorizontal3 => include_bytes!("../assets/sfsymbols/slider.horizontal.3.svg"),
            SfSymbol::ArrowUpRightSquare => include_bytes!("../assets/sfsymbols/arrow.up.right.square.svg"),
            SfSymbol::AppleTerminal => include_bytes!("../assets/sfsymbols/apple.terminal.svg"),
            SfSymbol::SquareAndArrowUp => include_bytes!("../assets/sfsymbols/square.and.arrow.up.svg"),
            SfSymbol::SquareAndArrowDown => include_bytes!("../assets/sfsymbols/square.and.arrow.down.svg"),
            SfSymbol::Gearshape => include_bytes!("../assets/sfsymbols/gearshape.svg"),
            SfSymbol::Safari => include_bytes!("../assets/sfsymbols/safari.svg"),
            SfSymbol::Lock => include_bytes!("../assets/sfsymbols/lock.svg"),
            SfSymbol::LockOpen => include_bytes!("../assets/sfsymbols/lock.open.svg"),
            SfSymbol::Eye => include_bytes!("../assets/sfsymbols/eye.svg"),
            SfSymbol::RectangleSplit2x1 => include_bytes!("../assets/sfsymbols/rectangle.split.2x1.svg"),
            SfSymbol::RectangleSplit1x2 => include_bytes!("../assets/sfsymbols/rectangle.split.1x2.svg"),
            SfSymbol::PlusRectangleOnRectangle => include_bytes!("../assets/sfsymbols/plus.rectangle.on.rectangle.svg"),
            SfSymbol::XmarkRectangle => include_bytes!("../assets/sfsymbols/xmark.rectangle.svg"),
            SfSymbol::TextDocument => include_bytes!("../assets/sfsymbols/text.document.svg"),
            SfSymbol::Trash => include_bytes!("../assets/sfsymbols/trash.svg"),
            SfSymbol::PlayFill => include_bytes!("../assets/sfsymbols/play.fill.svg"),
            SfSymbol::BackwardEndFill => include_bytes!("../assets/sfsymbols/backward.end.fill.svg"),
            SfSymbol::PauseFill => include_bytes!("../assets/sfsymbols/pause.fill.svg"),
            SfSymbol::SpeakerWave2 => include_bytes!("../assets/sfsymbols/speaker.wave.2.svg"),
            SfSymbol::SpeakerSlash => include_bytes!("../assets/sfsymbols/speaker.slash.svg"),
            SfSymbol::ICloud => include_bytes!("../assets/sfsymbols/icloud.svg"),
            SfSymbol::ICloudAndArrowDown => include_bytes!("../assets/sfsymbols/icloud.and.arrow.down.svg"),
            SfSymbol::CheckmarkCircle => include_bytes!("../assets/sfsymbols/checkmark.circle.svg"),
            SfSymbol::CheckmarkCircleFill => include_bytes!("../assets/sfsymbols/checkmark.circle.fill.svg"),
            SfSymbol::ArrowTrianglehead2Clockwise => include_bytes!("../assets/sfsymbols/arrow.trianglehead.2.clockwise.svg"),
            SfSymbol::Network => include_bytes!("../assets/sfsymbols/network.svg"),
            SfSymbol::Globe => include_bytes!("../assets/sfsymbols/globe.svg"),
            SfSymbol::WifiSlash => include_bytes!("../assets/sfsymbols/wifi.slash.svg"),
            SfSymbol::IPhone => include_bytes!("../assets/sfsymbols/iphone.svg"),
            SfSymbol::RectangleSplit3x1 => include_bytes!("../assets/sfsymbols/rectangle.split.3x1.svg"),
            SfSymbol::RectangleGrid2x2 => include_bytes!("../assets/sfsymbols/rectangle.grid.2x2.svg"),
            SfSymbol::RectangleGrid3x2 => include_bytes!("../assets/sfsymbols/rectangle.grid.3x2.svg"),
            SfSymbol::ArrowUturnBackward => include_bytes!("../assets/sfsymbols/arrow.uturn.backward.svg"),
            SfSymbol::ArrowUturnForward => include_bytes!("../assets/sfsymbols/arrow.uturn.forward.svg"),
            SfSymbol::Rectangle3Group => include_bytes!("../assets/sfsymbols/rectangle.3.group.svg"),
            SfSymbol::DocumentOnDocument => include_bytes!("../assets/sfsymbols/document.on.document.svg"),
            SfSymbol::Scissors => include_bytes!("../assets/sfsymbols/scissors.svg"),
            SfSymbol::DocumentOnClipboard => include_bytes!("../assets/sfsymbols/document.on.clipboard.svg"),
            SfSymbol::ExclamationmarkTriangle => include_bytes!("../assets/sfsymbols/exclamationmark.triangle.svg"),
            SfSymbol::AntennaRadiowaves => include_bytes!("../assets/sfsymbols/antenna.radiowaves.left.and.right.svg"),
            SfSymbol::DotRadiowaves => include_bytes!("../assets/sfsymbols/dot.radiowaves.left.and.right.svg"),
            SfSymbol::Qrcode => include_bytes!("../assets/sfsymbols/qrcode.svg"),
            SfSymbol::Paperplane => include_bytes!("../assets/sfsymbols/paperplane.svg"),
            SfSymbol::Wifi => include_bytes!("../assets/sfsymbols/wifi.svg"),
            SfSymbol::House => include_bytes!("../assets/sfsymbols/house.svg"),
            SfSymbol::ArrowDownCircle => include_bytes!("../assets/sfsymbols/arrow.down.circle.svg"),
            SfSymbol::MenubarDockRectangle => include_bytes!("../assets/sfsymbols/menubar.dock.rectangle.svg"),
            SfSymbol::AppStore => include_bytes!("../assets/sfsymbols/appstore.svg"),
            SfSymbol::FolderBadgePersonCrop => include_bytes!("../assets/sfsymbols/folder.badge.person.crop.svg"),
            SfSymbol::MusicNote => include_bytes!("../assets/sfsymbols/music.note.svg"),
            SfSymbol::Film => include_bytes!("../assets/sfsymbols/film.svg"),
            SfSymbol::DesktopComputer => include_bytes!("../assets/sfsymbols/desktopcomputer.svg"),
            SfSymbol::Star => include_bytes!("../assets/sfsymbols/star.svg"),
            SfSymbol::CameraViewfinder => include_bytes!("../assets/sfsymbols/camera.viewfinder.svg"),
            SfSymbol::GameController => include_bytes!("../assets/sfsymbols/gamecontroller.svg"),
        }
    }
}

/// Quantizes a requested physical icon size into a clean mip bucket so thin SF Symbols
/// (e.g. `Folder`, `ArrowDownCircle`) are always rasterized near 1:1 display resolution
/// with zero bilinear downscale stroke dropout.
#[inline]
pub fn sf_tex_bucket(phys_px: f32) -> u32 {
    let px = phys_px.ceil() as u32;
    if px <= 16 {
        16
    } else if px <= 20 {
        20
    } else if px <= 24 {
        24
    } else if px <= 32 {
        32
    } else if px <= 48 {
        48
    } else {
        64
    }
}

/// Rasterizes an SF Symbol SVG at `tex_px × tex_px` into a linear-premultiplied white alpha mask
/// (`Color32::from_rgba_premultiplied(a, a, a, a)`).
///
/// Using exact linear premultiplication (`r = g = b = a`) instead of `from_rgba_unmultiplied`
/// prevents gamma-boosted white halos when tinting icons dark in Light Mode, while matching
/// `tex_px` to the display mip bucket eliminates Nyquist stroke dropout on 1080p screens.
pub fn rasterize_sf_symbol_px(sym: SfSymbol, tex_px: u32) -> Option<ColorImage> {
    let tex_px = tex_px.clamp(12, 128);
    let pad_px = (tex_px as f32 * 0.045).clamp(0.75, 2.5);
    const SF_OPTICAL_EM: f32 = 72.0;
    let usable = (tex_px as f32 - pad_px * 2.0).max(4.0);

    // Strip the artificial 1px outer stroke present in brendanballon/sfsymbols-svg exports
    // so Apple's pure filled vector outlines stay razor-sharp and never bloat on 1080p!
    let raw_svg = std::str::from_utf8(sym.svg_bytes()).ok()?;
    let cleaned_svg = raw_svg
        .replace("stroke='black'", "stroke='none'")
        .replace("stroke=\"black\"", "stroke=\"none\"");

    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(cleaned_svg.as_bytes(), &opt).ok()?;
    let bbox = tree.root().bounding_box();
    let (bx, by, bw, bh) = if bbox.width() > 0.5 && bbox.height() > 0.5 {
        (bbox.left(), bbox.top(), bbox.width(), bbox.height())
    } else {
        let sz = tree.size();
        (0.0, 0.0, sz.width().max(1.0), sz.height().max(1.0))
    };

    // Unified Apple SF optical scale (clamped only if an unusually wide/tall glyph exceeds the em-box)
    let scale = (usable / SF_OPTICAL_EM)
        .min(usable / bw)
        .min(usable / bh);
    let tx = (tex_px as f32 - bw * scale) * 0.5 - bx * scale;
    let ty = (tex_px as f32 - bh * scale) * 0.5 - by * scale;

    let mut pixmap = resvg::tiny_skia::Pixmap::new(tex_px, tex_px)?;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(tx, ty);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let raw = pixmap.data();
    let mut pixels = Vec::with_capacity((tex_px * tex_px) as usize);
    for px in raw.chunks_exact(4) {
        let a = px[3];
        pixels.push(Color32::from_rgba_premultiplied(a, a, a, a));
    }

    Some(ColorImage {
        size: [tex_px as usize, tex_px as usize],
        pixels,
    })
}

pub fn rasterize_sf_symbol(sym: SfSymbol) -> Option<ColorImage> {
    rasterize_sf_symbol_px(sym, 32)
}

const ATLAS_SIZE: usize = 384;
const ATLAS_GRID: usize = 10;
const ATLAS_CELL: usize = 38;
const ATLAS_PAD: usize = 1;
const ATLAS_GLYPH: u32 = (ATLAS_CELL - ATLAS_PAD * 2) as u32;

const _: () = assert!(SfSymbol::ALL.len() <= ATLAS_GRID * ATLAS_GRID);

#[inline]
pub const fn sf_atlas_uv(sym: SfSymbol) -> Rect {
    let idx = sym as usize;
    let col = idx % ATLAS_GRID;
    let row = idx / ATLAS_GRID;
    let inv = 1.0 / ATLAS_SIZE as f32;
    let x0 = (col * ATLAS_CELL + ATLAS_PAD) as f32 * inv;
    let y0 = (row * ATLAS_CELL + ATLAS_PAD) as f32 * inv;
    let x1 = (col * ATLAS_CELL + ATLAS_PAD + ATLAS_GLYPH as usize) as f32 * inv;
    let y1 = (row * ATLAS_CELL + ATLAS_PAD + ATLAS_GLYPH as usize) as f32 * inv;
    Rect {
        min: Pos2 { x: x0, y: y0 },
        max: Pos2 { x: x1, y: y1 },
    }
}

/// Builds the single 384×384 (10×10 grid) SF Symbol atlas once on first demand.
pub fn rasterize_sf_symbol_atlas() -> ColorImage {
    let mut pixels = vec![Color32::TRANSPARENT; ATLAS_SIZE * ATLAS_SIZE];
    for (idx, &sym) in SfSymbol::ALL.iter().enumerate() {
        let Some(glyph) = rasterize_sf_symbol_px(sym, ATLAS_GLYPH) else {
            continue;
        };
        let col = idx % ATLAS_GRID;
        let row = idx / ATLAS_GRID;
        let dst_x0 = col * ATLAS_CELL + ATLAS_PAD;
        let dst_y0 = row * ATLAS_CELL + ATLAS_PAD;
        let gw = glyph.size[0];
        let gh = glyph.size[1];
        for gy in 0..gh {
            let src_row = gy * gw;
            let dst_row = (dst_y0 + gy) * ATLAS_SIZE + dst_x0;
            pixels[dst_row..dst_row + gw].copy_from_slice(&glyph.pixels[src_row..src_row + gw]);
        }
    }
    ColorImage {
        size: [ATLAS_SIZE, ATLAS_SIZE],
        pixels,
    }
}

thread_local! {
    static ATLAS_TEX: RefCell<Option<(TextureHandle, egui::TextureId)>> = const { RefCell::new(None) };
}

#[inline]
fn get_or_upload_atlas(ctx: &egui::Context) -> (egui::TextureId, bool) {
    ATLAS_TEX.with(|cell| {
        if let Some((_, id)) = *cell.borrow() {
            return (id, true);
        }
        static ATLAS_IMG: OnceLock<ColorImage> = OnceLock::new();
        let img = ATLAS_IMG.get_or_init(rasterize_sf_symbol_atlas).clone();
        let handle = ctx.load_texture("sf_svg_atlas_384", img, TextureOptions::LINEAR);
        let id = handle.id();
        *cell.borrow_mut() = Some((handle, id));
        (id, true)
    })
}

/// Paints an authentic `brendanballon/sfsymbols-svg` SF Symbol centered inside `rect` with dynamic tint `color`
/// using the single 384×384 packed texture atlas (zero locks, single TextureId across all symbols).
#[inline]
pub fn paint_sf(p: &Painter, sym: SfSymbol, rect: Rect, color: Color32) {
    let side = rect.width().min(rect.height()).max(1.0);
    let ppp = p.ctx().pixels_per_point().max(0.5);
    let snapped_side = (side * ppp).round().max(1.0) / ppp;
    let snapped_min = Pos2::new(
        ((rect.center().x - snapped_side * 0.5) * ppp).round() / ppp,
        ((rect.center().y - snapped_side * 0.5) * ppp).round() / ppp,
    );
    let draw_r = Rect::from_min_size(snapped_min, Vec2::splat(snapped_side));
    let (tex_id, _) = get_or_upload_atlas(p.ctx());
    let uv = sf_atlas_uv(sym);
    p.image(tex_id, draw_r, uv, color);
}

/// Paints an authentic SF Symbol rotated around `rect.center()` by `angle_rad` radians
/// (used for smooth animated disclosure chevrons & vertical ellipsis!).
#[allow(dead_code)]
pub fn paint_sf_rotated(p: &Painter, sym: SfSymbol, rect: Rect, color: Color32, angle_rad: f32) {
    let side = rect.width().min(rect.height()).max(1.0);
    let (tex_id, _) = get_or_upload_atlas(p.ctx());
    let uv = sf_atlas_uv(sym);
    let half = side * 0.5;
    let c = rect.center();
    let (sin_a, cos_a) = angle_rad.sin_cos();
    let rot = |dx: f32, dy: f32| -> Pos2 {
        Pos2::new(c.x + dx * cos_a - dy * sin_a, c.y + dx * sin_a + dy * cos_a)
    };
    let mut mesh = Mesh::with_texture(tex_id);
    let corners = [
        (rot(-half, -half), Pos2::new(uv.min.x, uv.min.y)),
        (rot(half, -half), Pos2::new(uv.max.x, uv.min.y)),
        (rot(half, half), Pos2::new(uv.max.x, uv.max.y)),
        (rot(-half, half), Pos2::new(uv.min.x, uv.max.y)),
    ];
    for (pos, uv) in corners {
        mesh.vertices.push(egui::epaint::Vertex { pos, uv, color });
    }
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    p.add(Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_embedded_sf_svgs_rasterize() {
        for &sym in SfSymbol::ALL {
            let img = rasterize_sf_symbol(sym)
                .unwrap_or_else(|| panic!("Failed to rasterize SF symbol {:?}", sym));
            assert_eq!(img.size, [32, 32]);
            let non_empty = img.pixels.iter().filter(|c| c.a() > 20).count();
            assert!(
                non_empty > 8,
                "SF symbol {:?} rendered blank ({} lit pixels)",
                sym,
                non_empty
            );
            // Verify strict linear premultiplication (r == g == b == a) for zero Light Mode halos
            for px in &img.pixels {
                assert_eq!(px.r(), px.a());
                assert_eq!(px.g(), px.a());
                assert_eq!(px.b(), px.a());
            }
        }
        // Also verify thin icons at 16px mip bucket have strong stroke coverage
        for sym in [SfSymbol::Folder, SfSymbol::ArrowDownCircle] {
            let img16 = rasterize_sf_symbol_px(sym, 16).unwrap();
            let solid = img16.pixels.iter().filter(|c| c.a() >= 80).count();
            assert!(solid >= 24, "{sym:?} at 16px too faint ({solid} pixels)");
        }
    }

    #[test]
    fn test_sf_symbol_atlas_packs_all_symbols() {
        assert!(SfSymbol::ALL.len() <= ATLAS_GRID * ATLAS_GRID);
        let atlas = rasterize_sf_symbol_atlas();
        assert_eq!(atlas.size, [ATLAS_SIZE, ATLAS_SIZE]);
        for (i, &sym) in SfSymbol::ALL.iter().enumerate() {
            assert_eq!(sym as usize, i, "SfSymbol::ALL must match enum order for {sym:?}");
            let uv = sf_atlas_uv(sym);
            assert!(uv.min.x >= 0.0 && uv.max.x <= 1.0);
            assert!(uv.min.y >= 0.0 && uv.max.y <= 1.0);
            assert!(uv.width() > 0.0 && uv.height() > 0.0);
            let col = i % ATLAS_GRID;
            let row = i / ATLAS_GRID;
            let mut non_empty = 0usize;
            for gy in 0..ATLAS_GLYPH as usize {
                for gx in 0..ATLAS_GLYPH as usize {
                    let px = atlas.pixels[(row * ATLAS_CELL + ATLAS_PAD + gy) * ATLAS_SIZE + (col * ATLAS_CELL + ATLAS_PAD + gx)];
                    assert_eq!(px.r(), px.a());
                    assert_eq!(px.g(), px.a());
                    assert_eq!(px.b(), px.a());
                    if px.a() > 20 {
                        non_empty += 1;
                    }
                }
            }
            assert!(non_empty > 8, "Atlas slot for {sym:?} rendered blank");
        }
    }
}
