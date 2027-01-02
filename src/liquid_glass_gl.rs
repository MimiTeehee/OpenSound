//! GPU-accelerated Apple WWDC25 / macOS Tahoe Liquid Glass renderer (native Direct3D 11)
//! porting NyanWM v4.2 certified optics with build-time precompiled HLSL (`.cso`).
//!
//! - Exact Apple `kCACornerCurveContinuous` 2-cubic Bézier SDF (`APPLE_RUNUP = 1.528665`)
//! - 4× RGSS supersampling for silky corners and crisp ~0.9 px dual-pole Fresnel rims
//! - Triple backdrop modes:
//!   - `Wallpaper`: hardware-mipmapped screen-space desktop wallpaper (`UNORM_SRGB` view over
//!     `TYPELESS` texture) rendered into a cached offscreen texture and blitted via `blit.hlsl`
//!   - `Framebuffer`: live local framebuffer refraction via D3D11 `CopySubresourceRegion`
//!   - `SolidBg(Color32)`: zero-copy uniform color backdrop preserving full optics & drop shadow
//! - Full `20%..=100%` opacity curve, linear vibrancy, dark/light contrast discipline,
//!   sub-1.0 `pixels_per_point` (`ui_scale`) accuracy, and single-pass SDF drop shadow.

use crate::glass::{DecodedWallpaper, WindowMonitorGeometry};
use egui::{self, Color32, PaintCallback, Painter, Rect};
use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::sync::Arc;
use windows::core::Interface;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::{
    D3D11_SRV_DIMENSION_TEXTURE2D, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
    ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE,
    D3D11_BLEND_OP_ADD, D3D11_BOX, D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL,
    D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_WRITE, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_WRITE_DISCARD,
    D3D11_RENDER_TARGET_BLEND_DESC, D3D11_RESOURCE_MISC_GENERATE_MIPS, D3D11_SAMPLER_DESC,
    D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_SRV,
    D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC,
    D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R8G8B8A8_TYPELESS, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice3;

const GLASS_VS_CSO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/liquid_glass_vs.cso"));
const GLASS_PS_CSO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/liquid_glass_ps.cso"));
const BLIT_VS_CSO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/blit_vs.cso"));
const BLIT_PS_CSO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/blit_ps.cso"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlassBackdrop {
    /// Floating Tahoe sidebars / inspectors: samples exact screen-space hardware-mipmapped
    /// desktop wallpaper (`UNORM_SRGB` trilinear) with zero backbuffer copy.
    Wallpaper,
    /// In-window floating pills, menus, and modals: samples live framebuffer pixels directly
    /// behind the surface so scrolling files, icons, and text frost & refract through glass.
    Framebuffer,
    /// Floating pills sitting over a uniform solid color: skips `CopySubresourceRegion` and
    /// `sample_fb_frost` while preserving exact squircle SDF, Fresnel rims, meniscus,
    /// 0.025 wallpaper harmony, and drop shadow.
    SolidBg(Color32),
}

#[derive(Debug, Clone, Copy)]
pub struct GlassDrawParams {
    pub radius: f32,
    pub is_dark: bool,
    pub opacity: f32, // 0.20..=1.00
    pub tint: Color32,
    pub source: GlassBackdrop,
    pub elevated: bool,
    pub bezel_px: f32,
    pub warp_px: f32,
}

impl GlassDrawParams {
    pub fn sidebar(radius: f32, is_dark: bool, opacity: f32, tint: Color32) -> Self {
        Self {
            radius,
            is_dark,
            opacity,
            tint,
            source: GlassBackdrop::Wallpaper,
            elevated: true,
            bezel_px: 9.5,
            warp_px: 13.0,
        }
    }

    pub fn pill(radius: f32, is_dark: bool, opacity: f32, tint: Color32) -> Self {
        Self {
            radius,
            is_dark,
            opacity,
            tint,
            source: GlassBackdrop::Framebuffer,
            elevated: true,
            bezel_px: 6.5,
            warp_px: 8.5,
        }
    }

    pub fn pill_solid(
        radius: f32,
        is_dark: bool,
        opacity: f32,
        tint: Color32,
        bg: Color32,
    ) -> Self {
        Self {
            radius,
            is_dark,
            opacity,
            tint,
            source: GlassBackdrop::SolidBg(bg),
            elevated: true,
            bezel_px: 6.5,
            warp_px: 8.5,
        }
    }

    pub fn overlay(radius: f32, is_dark: bool, opacity: f32, tint: Color32, elevated: bool) -> Self {
        Self {
            radius,
            is_dark,
            opacity,
            tint,
            source: GlassBackdrop::Framebuffer,
            elevated,
            bezel_px: 9.0,
            warp_px: 10.0,
        }
    }

    /// Floating macOS 26 Tahoe Liquid Glass context menu / submenu: refracts live window
    /// content behind the popup with crisp specular rims and a readability floor so labels
    /// remain legible over bright album art or active highlights.
    pub fn menu(radius: f32, is_dark: bool, opacity: f32, tint: Color32) -> Self {
        let min_op = if is_dark { 0.56 } else { 0.64 };
        Self {
            radius,
            is_dark,
            opacity: opacity.max(min_op).clamp(0.20, 1.00),
            tint,
            source: GlassBackdrop::Framebuffer,
            elevated: true,
            bezel_px: 7.5,
            warp_px: 9.0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct GlassPaintPayload {
    pub rect: Rect,
    pub params: GlassDrawParams,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GlassCb {
    u_fb_size: [f32; 2],
    u_fbo_origin: [f32; 2],
    u_rect_min: [f32; 2],
    u_rect_size: [f32; 2],
    u_copy_origin: [f32; 2],
    u_copy_size: [f32; 2],
    u_tex_size: [f32; 2],
    u_win_origin: [f32; 2],
    u_mon_rect: [f32; 4],
    u_wp_params: [f32; 4],
    u_tint_rgb: [f32; 4],
    u_solid_rgb: [f32; 4],
    u_style: [f32; 4],
    u_optics: [f32; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SidebarCacheKey {
    rect_px: [i32; 4],
    win_origin: [i32; 2],
    mon_rect: [i32; 4],
    wp_gen: u64,
    is_dark: bool,
    opacity_bits: u32,
    tint_rgb: [u8; 3],
    ppp_bits: u32,
    radius_bits: u32,
}

#[derive(Default)]
struct FrameGlassState {
    geom: WindowMonitorGeometry,
    pending_wp: Option<Arc<DecodedWallpaper>>,
}

thread_local! {
    static FRAME_STATE: RefCell<FrameGlassState> = RefCell::new(FrameGlassState::default());
    static RELEASE_TRANSIENT_GPU: Cell<bool> = const { Cell::new(false) };
}

/// Queues releasing transient GPU allocations (`backdrop_tex` and cached `sidebar_tex`)
/// and calling `IDXGIDevice3::Trim()` on the next renderer pass (used on hide-to-tray).
pub fn release_transient_gpu_memory() {
    RELEASE_TRANSIENT_GPU.with(|f| f.set(true));
}

/// Updates the window client origin and monitor desktop rect once per frame (in physical pixels).
pub fn set_frame_geometry(geom: WindowMonitorGeometry) {
    FRAME_STATE.with(|s| {
        s.borrow_mut().geom = geom;
    });
}

/// Queues a decoded desktop wallpaper for hardware-mipmapped D3D11 texture upload on the next draw.
pub fn set_wallpaper(wp: Arc<DecodedWallpaper>) {
    FRAME_STATE.with(|s| {
        s.borrow_mut().pending_wp = Some(wp);
    });
}

/// Computes `(sc_x, sc_y, sc_w, sc_h)` by intersecting egui's clip rect with the viewport.
fn intersect_scissor(
    vp_x: i32,
    vp_y: i32,
    vp_w: i32,
    vp_h: i32,
    clip_x: i32,
    clip_y: i32,
    clip_w: i32,
    clip_h: i32,
) -> (i32, i32, i32, i32) {
    let x0 = vp_x.max(clip_x);
    let y0 = vp_y.max(clip_y);
    let x1 = (vp_x + vp_w).min(clip_x + clip_w);
    let y1 = (vp_y + vp_h).min(clip_y + clip_h);
    (x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
}

/// Builds a GPU-accelerated Apple Liquid Glass v4.2 callback `Shape` over `rect`.
/// Returns `None` when `rect` is degenerate.
pub fn make_gpu_liquid_glass_shape(rect: Rect, params: GlassDrawParams) -> Option<egui::Shape> {
    if !rect.is_positive() || rect.width() < 4.0 || rect.height() < 4.0 {
        return None;
    }

    let shadow_expand = if params.elevated { 18.0 } else { 1.5 };
    let paint_rect = rect.expand(shadow_expand);

    Some(egui::Shape::Callback(PaintCallback {
        rect: paint_rect,
        callback: Arc::new(GlassPaintPayload { rect, params }),
    }))
}

/// Enqueues a GPU-accelerated Apple Liquid Glass v4.2 pass over `rect`.
pub fn paint_gpu_liquid_glass_panel(p: &Painter, rect: Rect, params: GlassDrawParams) {
    if let Some(shape) = make_gpu_liquid_glass_shape(rect, params) {
        p.add(shape);
    }
}

pub(crate) struct D3d11LiquidGlass {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    blit_vs: ID3D11VertexShader,
    blit_ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    blend: ID3D11BlendState,
    opaque_blend: ID3D11BlendState,
    samp_linear: ID3D11SamplerState,
    samp_wp: ID3D11SamplerState,
    samp_point: ID3D11SamplerState,

    backdrop_tex: Option<ID3D11Texture2D>,
    backdrop_srv: Option<ID3D11ShaderResourceView>,
    tex_w: u32,
    tex_h: u32,

    wp_tex: Option<ID3D11Texture2D>,
    wp_srv_mip: Option<ID3D11ShaderResourceView>,
    wp_srv_srgb: Option<ID3D11ShaderResourceView>,
    wp_w: u32,
    wp_h: u32,
    wp_aspect: f32,
    wp_max_lod: f32,
    wp_gen: u64,
    has_wallpaper: bool,

    sidebar_tex: Option<ID3D11Texture2D>,
    sidebar_rtv: Option<ID3D11RenderTargetView>,
    sidebar_srv: Option<ID3D11ShaderResourceView>,
    sidebar_key: Option<SidebarCacheKey>,
    sidebar_w: u32,
    sidebar_h: u32,
}

impl D3d11LiquidGlass {
    pub(crate) fn new(device: &ID3D11Device) -> windows::core::Result<Self> {
        unsafe {
            let mut vs: Option<ID3D11VertexShader> = None;
            device.CreateVertexShader(GLASS_VS_CSO, None, Some(&mut vs))?;
            let vs = vs.unwrap();

            let mut ps: Option<ID3D11PixelShader> = None;
            device.CreatePixelShader(GLASS_PS_CSO, None, Some(&mut ps))?;
            let ps = ps.unwrap();

            let mut blit_vs: Option<ID3D11VertexShader> = None;
            device.CreateVertexShader(BLIT_VS_CSO, None, Some(&mut blit_vs))?;
            let blit_vs = blit_vs.unwrap();

            let mut blit_ps: Option<ID3D11PixelShader> = None;
            device.CreatePixelShader(BLIT_PS_CSO, None, Some(&mut blit_ps))?;
            let blit_ps = blit_ps.unwrap();

            debug_assert_eq!(size_of::<GlassCb>() % 16, 0);
            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<GlassCb>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut cb: Option<ID3D11Buffer> = None;
            device.CreateBuffer(&cb_desc, None, Some(&mut cb))?;
            let cb = cb.unwrap();

            let mut blend_desc = D3D11_BLEND_DESC::default();
            blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend: Option<ID3D11BlendState> = None;
            device.CreateBlendState(&blend_desc, Some(&mut blend))?;
            let blend = blend.unwrap();

            let mut opaque_blend_desc = D3D11_BLEND_DESC::default();
            opaque_blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: false.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut opaque_blend: Option<ID3D11BlendState> = None;
            device.CreateBlendState(&opaque_blend_desc, Some(&mut opaque_blend))?;
            let opaque_blend = opaque_blend.unwrap();

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                BorderColor: [0.0; 4],
                MinLOD: 0.0,
                MaxLOD: f32::MAX,
            };
            let mut samp_linear: Option<ID3D11SamplerState> = None;
            device.CreateSamplerState(&samp_desc, Some(&mut samp_linear))?;
            let samp_linear = samp_linear.unwrap();

            let mut samp_wp: Option<ID3D11SamplerState> = None;
            device.CreateSamplerState(&samp_desc, Some(&mut samp_wp))?;
            let samp_wp = samp_wp.unwrap();

            let point_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_POINT,
                ..samp_desc
            };
            let mut samp_point: Option<ID3D11SamplerState> = None;
            device.CreateSamplerState(&point_desc, Some(&mut samp_point))?;
            let samp_point = samp_point.unwrap();

            Ok(Self {
                vs,
                ps,
                blit_vs,
                blit_ps,
                cb,
                blend,
                opaque_blend,
                samp_linear,
                samp_wp,
                samp_point,
                backdrop_tex: None,
                backdrop_srv: None,
                tex_w: 0,
                tex_h: 0,
                wp_tex: None,
                wp_srv_mip: None,
                wp_srv_srgb: None,
                wp_w: 0,
                wp_h: 0,
                wp_aspect: 16.0 / 9.0,
                wp_max_lod: 0.0,
                wp_gen: 0,
                has_wallpaper: false,
                sidebar_tex: None,
                sidebar_rtv: None,
                sidebar_srv: None,
                sidebar_key: None,
                sidebar_w: 0,
                sidebar_h: 0,
            })
        }
    }

    pub(crate) fn maybe_release_transient(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
    ) {
        if !RELEASE_TRANSIENT_GPU.with(|f| f.replace(false)) {
            return;
        }
        unsafe {
            ctx.PSSetShaderResources(0, Some(&[None, None]));
        }
        self.backdrop_tex = None;
        self.backdrop_srv = None;
        self.tex_w = 0;
        self.tex_h = 0;

        self.sidebar_tex = None;
        self.sidebar_rtv = None;
        self.sidebar_srv = None;
        self.sidebar_key = None;
        self.sidebar_w = 0;
        self.sidebar_h = 0;

        unsafe {
            if let Ok(dxgi_dev3) = device.cast::<IDXGIDevice3>() {
                dxgi_dev3.Trim();
            }
        }
    }

    fn upload_wallpaper(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        wp: &DecodedWallpaper,
    ) {
        if wp.width == 0 || wp.height == 0 || wp.rgba.len() != (wp.width * wp.height * 4) as usize {
            return;
        }
        unsafe {
            let need_alloc =
                self.wp_tex.is_none() || self.wp_w != wp.width || self.wp_h != wp.height;
            if need_alloc {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: wp.width,
                    Height: wp.height,
                    MipLevels: 0,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_R8G8B8A8_TYPELESS,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
                };
                let mut tex: Option<ID3D11Texture2D> = None;
                if device.CreateTexture2D(&desc, None, Some(&mut tex)).is_err() {
                    return;
                }
                let Some(tex) = tex else { return };

                let mip_srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_SRV {
                            MostDetailedMip: 0,
                            MipLevels: u32::MAX,
                        },
                    },
                };
                let mut srv_mip: Option<ID3D11ShaderResourceView> = None;
                if device
                    .CreateShaderResourceView(&tex, Some(&mip_srv_desc), Some(&mut srv_mip))
                    .is_err()
                {
                    return;
                }

                let srgb_srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                    ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_SRV {
                            MostDetailedMip: 0,
                            MipLevels: u32::MAX,
                        },
                    },
                };
                let mut srv_srgb: Option<ID3D11ShaderResourceView> = None;
                if device
                    .CreateShaderResourceView(&tex, Some(&srgb_srv_desc), Some(&mut srv_srgb))
                    .is_err()
                {
                    return;
                }

                self.wp_tex = Some(tex);
                self.wp_srv_mip = srv_mip;
                self.wp_srv_srgb = srv_srgb;
                self.wp_w = wp.width;
                self.wp_h = wp.height;
            }

            if let (Some(tex), Some(srv_mip)) = (&self.wp_tex, &self.wp_srv_mip) {
                ctx.PSSetShaderResources(1, Some(&[None]));
                ctx.UpdateSubresource(tex, 0, None, wp.rgba.as_ptr().cast(), wp.width * 4, 0);
                ctx.GenerateMips(srv_mip);
                self.wp_aspect = wp.width as f32 / wp.height.max(1) as f32;
                self.wp_max_lod = ((wp.width.max(wp.height) as f32).log2().floor()).max(0.0);
                self.wp_gen = self.wp_gen.wrapping_add(1);
                self.sidebar_key = None;
                self.has_wallpaper = true;
            }
        }
    }

    fn ensure_backdrop_tex(&mut self, device: &ID3D11Device, copy_w: u32, copy_h: u32) {
        if self.backdrop_tex.is_some() && copy_w <= self.tex_w && copy_h <= self.tex_h {
            return;
        }
        let nw = ((self.tex_w.max(copy_w) + 63) & !63)
            .max(64)
            .min(4096)
            .max(copy_w);
        let nh = ((self.tex_h.max(copy_h) + 63) & !63)
            .max(64)
            .min(4096)
            .max(copy_h);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: nw,
            Height: nh,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            if device.CreateTexture2D(&desc, None, Some(&mut tex)).is_err() {
                return;
            }
            let Some(tex) = tex else { return };
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            if device
                .CreateShaderResourceView(&tex, None, Some(&mut srv))
                .is_err()
            {
                return;
            }
            self.backdrop_tex = Some(tex);
            self.backdrop_srv = srv;
            self.tex_w = nw;
            self.tex_h = nh;
        }
    }

    fn ensure_sidebar_tex(&mut self, device: &ID3D11Device, w: u32, h: u32) -> bool {
        if self.sidebar_tex.is_some()
            && self.sidebar_rtv.is_some()
            && self.sidebar_srv.is_some()
            && self.sidebar_w == w
            && self.sidebar_h == h
        {
            return true;
        }
        self.sidebar_tex = None;
        self.sidebar_rtv = None;
        self.sidebar_srv = None;
        self.sidebar_key = None;
        self.sidebar_w = 0;
        self.sidebar_h = 0;

        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            if device.CreateTexture2D(&desc, None, Some(&mut tex)).is_err() {
                return false;
            }
            let Some(tex) = tex else { return false };

            let mut rtv: Option<ID3D11RenderTargetView> = None;
            if device
                .CreateRenderTargetView(&tex, None, Some(&mut rtv))
                .is_err()
            {
                return false;
            }
            let Some(rtv) = rtv else { return false };

            let mut srv: Option<ID3D11ShaderResourceView> = None;
            if device
                .CreateShaderResourceView(&tex, None, Some(&mut srv))
                .is_err()
            {
                return false;
            }
            let Some(srv) = srv else { return false };

            self.sidebar_tex = Some(tex);
            self.sidebar_rtv = Some(rtv);
            self.sidebar_srv = Some(srv);
            self.sidebar_w = w;
            self.sidebar_h = h;
            true
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        backbuffer_tex: &ID3D11Texture2D,
        backbuffer_rtv: &ID3D11RenderTargetView,
        rasterizer: &ID3D11RasterizerState,
        fb_w: u32,
        fb_h: u32,
        ppp: f32,
        clip_rect: Rect,
        payload: GlassPaintPayload,
    ) {
        self.maybe_release_transient(device, ctx);

        if !ppp.is_finite() || ppp <= 0.05 || fb_w == 0 || fb_h == 0 {
            return;
        }

        let (geom, pending_wp) = FRAME_STATE.with(|s| {
            let mut st = s.borrow_mut();
            (st.geom, st.pending_wp.take())
        });

        if let Some(wp) = pending_wp {
            self.upload_wallpaper(device, ctx, &wp);
        }

        let clip_x0 = (clip_rect.min.x * ppp).round() as i32;
        let clip_y0 = (clip_rect.min.y * ppp).round() as i32;
        let clip_x1 = (clip_rect.max.x * ppp).round() as i32;
        let clip_y1 = (clip_rect.max.y * ppp).round() as i32;
        let (sc_x, sc_y, sc_w, sc_h) = intersect_scissor(
            0,
            0,
            fb_w as i32,
            fb_h as i32,
            clip_x0,
            clip_y0,
            clip_x1 - clip_x0,
            clip_y1 - clip_y0,
        );
        if sc_w <= 0 || sc_h <= 0 {
            return;
        }

        let rect = payload.rect;
        let params = payload.params;
        let rect_min_x = rect.min.x * ppp;
        let rect_min_y = rect.min.y * ppp;
        let rect_w = rect.width() * ppp;
        let rect_h = rect.height() * ppp;
        let radius_px = params.radius * ppp;

        let margin = (22.0 * ppp).ceil().max(10.0) as i32;
        let copy_x0 = (rect_min_x.floor() as i32 - margin).clamp(0, fb_w as i32) as u32;
        let copy_x1 = ((rect_min_x + rect_w).ceil() as i32 + margin).clamp(0, fb_w as i32) as u32;
        let copy_y0 = (rect_min_y.floor() as i32 - margin).clamp(0, fb_h as i32) as u32;
        let copy_y1 = ((rect_min_y + rect_h).ceil() as i32 + margin).clamp(0, fb_h as i32) as u32;
        let copy_w = copy_x1.saturating_sub(copy_x0).max(1);
        let copy_h = copy_y1.saturating_sub(copy_y0).max(1);

        let opacity_clamped = params.opacity.clamp(0.20, 1.00);
        let (source_mode, solid_col) = match params.source {
            GlassBackdrop::Wallpaper if self.has_wallpaper => (0.0f32, Color32::BLACK),
            GlassBackdrop::SolidBg(c) => (2.0f32, c),
            _ => (1.0f32, Color32::BLACK),
        };
        let use_fb = source_mode == 1.0 && opacity_clamped < 0.995;

        // Fast cached offscreen texture path for static wallpaper-backed Liquid Glass sidebar!
        if source_mode == 0.0 {
            let sh_pad = if params.elevated {
                (18.0 * ppp).ceil().max(8.0) as i32
            } else {
                2
            };
            let px0 = (rect_min_x.floor() as i32 - sh_pad).clamp(0, fb_w as i32);
            let py0 = (rect_min_y.floor() as i32 - sh_pad).clamp(0, fb_h as i32);
            let px1 = ((rect_min_x + rect_w).ceil() as i32 + sh_pad).clamp(0, fb_w as i32);
            let py1 = ((rect_min_y + rect_h).ceil() as i32 + sh_pad).clamp(0, fb_h as i32);
            let cache_w = (px1 - px0).max(0) as u32;
            let cache_h = (py1 - py0).max(0) as u32;

            if cache_w > 0 && cache_h > 0 {
                let key = SidebarCacheKey {
                    rect_px: [
                        rect_min_x.round() as i32,
                        rect_min_y.round() as i32,
                        rect_w.round() as i32,
                        rect_h.round() as i32,
                    ],
                    win_origin: [
                        geom.client_origin[0].round() as i32,
                        geom.client_origin[1].round() as i32,
                    ],
                    mon_rect: [
                        geom.monitor_rect[0].round() as i32,
                        geom.monitor_rect[1].round() as i32,
                        geom.monitor_rect[2].round() as i32,
                        geom.monitor_rect[3].round() as i32,
                    ],
                    wp_gen: self.wp_gen,
                    is_dark: params.is_dark,
                    opacity_bits: opacity_clamped.to_bits(),
                    tint_rgb: [params.tint.r(), params.tint.g(), params.tint.b()],
                    ppp_bits: ppp.to_bits(),
                    radius_bits: radius_px.to_bits(),
                };

                let mut cache_ready = self.sidebar_key == Some(key)
                    && self.sidebar_w == cache_w
                    && self.sidebar_h == cache_h
                    && self.sidebar_rtv.is_some()
                    && self.sidebar_srv.is_some();

                if !cache_ready && self.ensure_sidebar_tex(device, cache_w, cache_h) {
                    if let Some(rtv) = self.sidebar_rtv.clone() {
                        unsafe {
                            let cb_data = GlassCb {
                                u_fb_size: [fb_w as f32, fb_h as f32],
                                u_fbo_origin: [px0 as f32, py0 as f32],
                                u_rect_min: [rect_min_x, rect_min_y],
                                u_rect_size: [rect_w, rect_h],
                                u_copy_origin: [copy_x0 as f32, copy_y0 as f32],
                                u_copy_size: [copy_w as f32, copy_h as f32],
                                u_tex_size: [self.tex_w.max(1) as f32, self.tex_h.max(1) as f32],
                                u_win_origin: geom.client_origin,
                                u_mon_rect: geom.monitor_rect,
                                // OpenSound uses full-res wallpaper decode -> lod_bias = 0.0.
                                u_wp_params: [self.wp_aspect, self.wp_max_lod, 1.0, 0.0],
                                u_tint_rgb: [
                                    params.tint.r() as f32 / 255.0,
                                    params.tint.g() as f32 / 255.0,
                                    params.tint.b() as f32 / 255.0,
                                    1.0,
                                ],
                                u_solid_rgb: [0.0, 0.0, 0.0, 1.0],
                                u_style: [
                                    radius_px,
                                    ppp,
                                    if params.is_dark { 1.0 } else { 0.0 },
                                    opacity_clamped,
                                ],
                                u_optics: [
                                    params.bezel_px,
                                    params.warp_px,
                                    0.0,
                                    if params.elevated { 1.0 } else { 0.0 },
                                ],
                            };

                            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                            if ctx
                                .Map(&self.cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                                .is_ok()
                            {
                                std::ptr::copy_nonoverlapping(
                                    (&cb_data as *const GlassCb).cast::<u8>(),
                                    mapped.pData.cast::<u8>(),
                                    size_of::<GlassCb>(),
                                );
                                ctx.Unmap(&self.cb, 0);
                            }

                            // Unbind SRVs before binding sidebar_rtv as render target.
                            ctx.PSSetShaderResources(0, Some(&[None, None]));
                            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
                            ctx.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 0.0]);
                            ctx.OMSetBlendState(&self.opaque_blend, None, 0xFFFF_FFFF);
                            ctx.RSSetState(rasterizer);
                            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                                TopLeftX: 0.0,
                                TopLeftY: 0.0,
                                Width: cache_w as f32,
                                Height: cache_h as f32,
                                MinDepth: 0.0,
                                MaxDepth: 1.0,
                            }]));
                            ctx.RSSetScissorRects(Some(&[RECT {
                                left: 0,
                                top: 0,
                                right: cache_w as i32,
                                bottom: cache_h as i32,
                            }]));

                            ctx.IASetInputLayout(None);
                            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                            ctx.VSSetShader(&self.vs, None);
                            ctx.PSSetShader(&self.ps, None);
                            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
                            ctx.PSSetShaderResources(0, Some(&[None, self.wp_srv_srgb.clone()]));
                            ctx.PSSetSamplers(
                                0,
                                Some(&[Some(self.samp_linear.clone()), Some(self.samp_wp.clone())]),
                            );
                            ctx.Draw(4, 0);
                            ctx.PSSetShaderResources(0, Some(&[None, None]));
                            ctx.OMSetRenderTargets(Some(&[Some(backbuffer_rtv.clone())]), None);

                            self.sidebar_key = Some(key);
                            cache_ready = true;
                        }
                    }
                }

                if cache_ready {
                    unsafe {
                        ctx.OMSetRenderTargets(Some(&[Some(backbuffer_rtv.clone())]), None);
                        ctx.OMSetBlendState(&self.blend, None, 0xFFFF_FFFF);
                        ctx.RSSetState(rasterizer);
                        ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                            TopLeftX: px0 as f32,
                            TopLeftY: py0 as f32,
                            Width: cache_w as f32,
                            Height: cache_h as f32,
                            MinDepth: 0.0,
                            MaxDepth: 1.0,
                        }]));
                        ctx.RSSetScissorRects(Some(&[RECT {
                            left: sc_x,
                            top: sc_y,
                            right: sc_x + sc_w,
                            bottom: sc_y + sc_h,
                        }]));

                        ctx.IASetInputLayout(None);
                        ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                        ctx.VSSetShader(&self.blit_vs, None);
                        ctx.PSSetShader(&self.blit_ps, None);
                        ctx.PSSetShaderResources(0, Some(&[self.sidebar_srv.clone()]));
                        ctx.PSSetSamplers(0, Some(&[Some(self.samp_point.clone())]));
                        ctx.Draw(4, 0);
                        ctx.PSSetShaderResources(0, Some(&[None, None]));
                    }
                    return;
                }
            }
        }

        unsafe {
            ctx.PSSetShaderResources(0, Some(&[None]));
            if use_fb {
                self.ensure_backdrop_tex(device, copy_w, copy_h);
                if let Some(bd) = &self.backdrop_tex {
                    let bx = D3D11_BOX {
                        left: copy_x0,
                        top: copy_y0,
                        front: 0,
                        right: (copy_x0 + copy_w).min(fb_w),
                        bottom: (copy_y0 + copy_h).min(fb_h),
                        back: 1,
                    };
                    if bx.right > bx.left && bx.bottom > bx.top {
                        ctx.CopySubresourceRegion(bd, 0, 0, 0, 0, backbuffer_tex, 0, Some(&bx));
                    }
                }
            }

            let cb_data = GlassCb {
                u_fb_size: [fb_w as f32, fb_h as f32],
                u_fbo_origin: [0.0, 0.0],
                u_rect_min: [rect_min_x, rect_min_y],
                u_rect_size: [rect_w, rect_h],
                u_copy_origin: [copy_x0 as f32, copy_y0 as f32],
                u_copy_size: [copy_w as f32, copy_h as f32],
                u_tex_size: [self.tex_w.max(1) as f32, self.tex_h.max(1) as f32],
                u_win_origin: geom.client_origin,
                u_mon_rect: geom.monitor_rect,
                // OpenSound uses full-res wallpaper decode -> lod_bias = 0.0.
                u_wp_params: [
                    self.wp_aspect,
                    self.wp_max_lod,
                    if self.has_wallpaper { 1.0 } else { 0.0 },
                    0.0,
                ],
                u_tint_rgb: [
                    params.tint.r() as f32 / 255.0,
                    params.tint.g() as f32 / 255.0,
                    params.tint.b() as f32 / 255.0,
                    1.0,
                ],
                u_solid_rgb: [
                    solid_col.r() as f32 / 255.0,
                    solid_col.g() as f32 / 255.0,
                    solid_col.b() as f32 / 255.0,
                    1.0,
                ],
                u_style: [
                    radius_px,
                    ppp,
                    if params.is_dark { 1.0 } else { 0.0 },
                    opacity_clamped,
                ],
                u_optics: [
                    params.bezel_px,
                    params.warp_px,
                    source_mode,
                    if params.elevated { 1.0 } else { 0.0 },
                ],
            };

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if ctx
                .Map(&self.cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                .is_ok()
            {
                std::ptr::copy_nonoverlapping(
                    (&cb_data as *const GlassCb).cast::<u8>(),
                    mapped.pData.cast::<u8>(),
                    size_of::<GlassCb>(),
                );
                ctx.Unmap(&self.cb, 0);
            }

            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: fb_w as f32,
                Height: fb_h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.OMSetRenderTargets(Some(&[Some(backbuffer_rtv.clone())]), None);
            ctx.OMSetBlendState(&self.blend, None, 0xFFFF_FFFF);
            ctx.RSSetState(rasterizer);
            ctx.RSSetViewports(Some(&[vp]));
            ctx.RSSetScissorRects(Some(&[RECT {
                left: sc_x,
                top: sc_y,
                right: sc_x + sc_w,
                bottom: sc_y + sc_h,
            }]));

            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            ctx.PSSetShaderResources(
                0,
                Some(&[self.backdrop_srv.clone(), self.wp_srv_srgb.clone()]),
            );
            ctx.PSSetSamplers(
                0,
                Some(&[Some(self.samp_linear.clone()), Some(self.samp_wp.clone())]),
            );
            ctx.Draw(4, 0);
            ctx.PSSetShaderResources(0, Some(&[None, None]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HLSL_SRC: &str = include_str!("shaders/liquid_glass.hlsl");

    #[test]
    fn shader_uses_nyanwm_v42_apple_optics() {
        assert!(HLSL_SRC.contains("APPLE_RUNUP = 1.528665"));
        assert!(HLSL_SRC.contains("sdAppleBox"));
        assert!(HLSL_SRC.contains("RGSS[4]"));
        assert!(HLSL_SRC.contains("u_wallpaper"));
        assert!(HLSL_SRC.contains("max(u_style.y, 0.25)"));
        assert!(HLSL_SRC.contains("clamp(u_style.w, 0.20, 1.00)"));
    }

    #[test]
    fn scissor_intersection_handles_sub_1_and_hidpi_scales() {
        for ppp in [0.75f32, 0.9375, 1.0, 1.25, 1.5, 2.25, 3.0] {
            let vp_w = (260.0 * ppp).round() as i32;
            let vp_h = (600.0 * ppp).round() as i32;
            let (sx, sy, sw, sh) = intersect_scissor(0, 0, vp_w, vp_h, 10, 20, vp_w - 5, vp_h - 30);
            assert_eq!((sx, sy), (10, 20));
            assert_eq!(sw, vp_w - 10);
            assert_eq!(sh, vp_h - 30);
        }
    }
}
