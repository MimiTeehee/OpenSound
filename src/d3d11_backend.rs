//! Native Direct3D 11 + precompiled HLSL (`.cso`) rendering backend and `winit` event loop.
//!
//! Replaces `eframe` + `glow` + `glutin` so the process never loads `nvoglv64.dll`,
//! `opengl32.dll`, or `d3dcompiler_47.dll`.

use crate::liquid_glass_gl::{D3d11LiquidGlass, GlassPaintPayload};
use egui::epaint::{ImageData, Primitive, Vertex};
use egui::{
    TextureFilter, TextureId, TextureOptions, TextureWrapMode, ViewportBuilder, ViewportCommand,
    ViewportId, ViewportInfo,
};
use raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext,
    ID3D11InputLayout, ID3D11PixelShader, ID3D11RasterizerState, ID3D11RenderTargetView,
    ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_INDEX_BUFFER, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BIND_VERTEX_BUFFER, D3D11_BLEND_DESC, D3D11_BLEND_INV_DEST_ALPHA,
    D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD, D3D11_BOX, D3D11_BUFFER_DESC,
    D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_WRITE,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_SINGLETHREADED, D3D11_CULL_NONE,
    D3D11_FILL_SOLID,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_FILTER_MIN_MAG_MIP_POINT,
    D3D11_FILTER_MIN_MAG_POINT_MIP_LINEAR, D3D11_FILTER_MIN_POINT_MAG_LINEAR_MIP_POINT,
    D3D11_FILTER_MIN_LINEAR_MAG_POINT_MIP_LINEAR, D3D11_INPUT_ELEMENT_DESC,
    D3D11_INPUT_PER_VERTEX_DATA, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_WRITE_DISCARD,
    D3D11_RASTERIZER_DESC, D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SAMPLER_DESC,
    D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE_ADDRESS_MIRROR, D3D11_TEXTURE_ADDRESS_WRAP,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_R32G32_FLOAT,
    DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice, IDXGIDevice1, IDXGIFactory2, IDXGISwapChain1,
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_MWA_NO_ALT_ENTER, DXGI_PRESENT,
    DXGI_SCALING_NONE, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use winit::application::ApplicationHandler;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

const DXGI_STATUS_OCCLUDED: windows::core::HRESULT = windows::core::HRESULT(0x087A_0001u32 as i32);

const EGUI_VS_CSO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/egui_vs.cso"));
const EGUI_PS_CSO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/egui_ps.cso"));

/// Borrowed handle passed into `D3d11App::update` so Win32 HWND hooks and dialogs work cleanly.
pub struct D3d11Frame<'a> {
    window: &'a Window,
}

impl<'a> HasWindowHandle for D3d11Frame<'a> {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        self.window.window_handle()
    }
}

impl<'a> HasDisplayHandle for D3d11Frame<'a> {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        self.window.display_handle()
    }
}

pub trait D3d11App {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, _raw_input: &mut egui::RawInput) {}

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.10, 0.10, 0.11, 1.0]
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut D3d11Frame<'_>);

    fn on_exit(&mut self) {}
}

#[derive(Debug)]
enum UserEvent {
    RequestRepaint,
    AccessKit(accesskit_winit::Event),
}

impl From<accesskit_winit::Event> for UserEvent {
    fn from(event: accesskit_winit::Event) -> Self {
        Self::AccessKit(event)
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EguiCb {
    screen_size: [f32; 2],
    _pad: [f32; 2],
}

struct GpuTexture {
    tex: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    width: u32,
    height: u32,
    options: TextureOptions,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SamplerKey {
    mag: u8,
    min: u8,
    wrap: u8,
}

impl SamplerKey {
    fn from_options(opts: TextureOptions) -> Self {
        let mag = match opts.magnification {
            TextureFilter::Nearest => 0,
            TextureFilter::Linear => 1,
        };
        let min = match opts.minification {
            TextureFilter::Nearest => 0,
            TextureFilter::Linear => 1,
        };
        let wrap = match opts.wrap_mode {
            TextureWrapMode::ClampToEdge => 0,
            TextureWrapMode::Repeat => 1,
            TextureWrapMode::MirroredRepeat => 2,
        };
        Self { mag, min, wrap }
    }
}

enum DrawCmd {
    Mesh {
        clip_rect: egui::Rect,
        texture_id: TextureId,
        base_vertex: i32,
        start_index: u32,
        index_count: u32,
    },
    Glass {
        clip_rect: egui::Rect,
        payload: GlassPaintPayload,
    },
}

struct D3d11Renderer {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    swap_chain: IDXGISwapChain1,
    dcomp: Option<(IDCompositionDevice, IDCompositionTarget, IDCompositionVisual)>,
    backbuffer_tex: Option<ID3D11Texture2D>,
    backbuffer_rtv: Option<ID3D11RenderTargetView>,
    width: u32,
    height: u32,

    egui_vs: ID3D11VertexShader,
    egui_ps: ID3D11PixelShader,
    egui_il: ID3D11InputLayout,
    egui_cb: ID3D11Buffer,
    egui_blend: ID3D11BlendState,
    rasterizer: ID3D11RasterizerState,

    vb: Option<ID3D11Buffer>,
    vb_cap: usize,
    ib: Option<ID3D11Buffer>,
    ib_cap: usize,

    textures: HashMap<TextureId, GpuTexture>,
    samplers: HashMap<SamplerKey, ID3D11SamplerState>,
    glass: D3d11LiquidGlass,

    scratch_verts: Vec<Vertex>,
    scratch_indices: Vec<u32>,
    scratch_cmds: Vec<DrawCmd>,
    device_lost: bool,
}

fn create_device_and_swapchain(
    hwnd: windows::Win32::Foundation::HWND,
    width: u32,
    height: u32,
) -> windows::core::Result<(
    ID3D11Device,
    ID3D11DeviceContext,
    IDXGISwapChain1,
    Option<(IDCompositionDevice, IDCompositionTarget, IDCompositionVisual)>,
)> {
    unsafe {
        let feature_levels = [
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];
        let mut device: Option<ID3D11Device> = None;
        let mut ctx: Option<ID3D11DeviceContext> = None;
        let flags = D3D11_CREATE_DEVICE_SINGLETHREADED | D3D11_CREATE_DEVICE_BGRA_SUPPORT;

        let hw = D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            flags,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        );
        if hw.is_err() {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                flags,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )?;
        }

        let device = device.ok_or_else(windows::core::Error::from_win32)?;
        let ctx = ctx.ok_or_else(windows::core::Error::from_win32)?;

        let dxgi_device: IDXGIDevice = device.cast()?;
        if let Ok(dxgi_dev1) = device.cast::<IDXGIDevice1>() {
            let _ = dxgi_dev1.SetMaximumFrameLatency(1);
        }
        let adapter: IDXGIAdapter = dxgi_device.GetAdapter()?;
        let factory2: IDXGIFactory2 = adapter.GetParent()?;

        let w = width.max(1);
        let h = height.max(1);

        // Primary path: DirectComposition swapchain (matches Chromium/Electron) so Win11 DWM
        // does not promote a focused rounded-corner HWND to a raw MPO plane that causes cursor
        // lag at all 4 corners and forces software cursor fallback.
        let comp_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w,
            Height: h,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let dcomp_attempt = (|| -> windows::core::Result<_> {
            let dcomp_dev: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)?;
            let sc = factory2.CreateSwapChainForComposition(&device, &comp_desc, None)?;
            let target = dcomp_dev.CreateTargetForHwnd(hwnd, true)?;
            let visual = dcomp_dev.CreateVisual()?;
            visual.SetContent(&sc)?;
            target.SetRoot(&visual)?;
            dcomp_dev.Commit()?;
            Ok((sc, (dcomp_dev, target, visual)))
        })();
        if let Ok((sc, dcomp)) = dcomp_attempt {
            let _ = factory2.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
            return Ok((device, ctx, sc, Some(dcomp)));
        }

        // Fallback path: classic HWND flip-discard swapchain if DirectComposition fails.
        let mut desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w,
            Height: h,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_NONE,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: 0,
        };

        let swap_chain = match factory2.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None) {
            Ok(sc) => sc,
            Err(_) => {
                desc.Scaling = DXGI_SCALING_STRETCH;
                factory2.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None)?
            }
        };

        let _ = factory2.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
        Ok((device, ctx, swap_chain, None))
    }
}

impl D3d11Renderer {
    fn new(window: &Window) -> Result<Self, String> {
        let hwnd_raw = match window.window_handle().map_err(|e| e.to_string())?.as_raw() {
            raw_window_handle::RawWindowHandle::Win32(h) => h.hwnd.get(),
            _ => return Err("D3D11 backend requires a Win32 window handle".to_string()),
        };
        let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as *mut c_void);
        let sz = window.inner_size();
        let width = sz.width.max(1);
        let height = sz.height.max(1);

        let (device, ctx, swap_chain, dcomp) =
            create_device_and_swapchain(hwnd, width, height).map_err(|e| format!("D3D11 init failed: {e}"))?;

        unsafe {
            let mut egui_vs: Option<ID3D11VertexShader> = None;
            device
                .CreateVertexShader(EGUI_VS_CSO, None, Some(&mut egui_vs))
                .map_err(|e| format!("CreateVertexShader(egui): {e}"))?;
            let egui_vs = egui_vs.unwrap();

            let mut egui_ps: Option<ID3D11PixelShader> = None;
            device
                .CreatePixelShader(EGUI_PS_CSO, None, Some(&mut egui_ps))
                .map_err(|e| format!("CreatePixelShader(egui): {e}"))?;
            let egui_ps = egui_ps.unwrap();

            assert_eq!(size_of::<Vertex>(), 20, "epaint::Vertex must be 20 bytes");
            let input_elems = [
                D3D11_INPUT_ELEMENT_DESC {
                    SemanticName: windows::core::s!("POSITION"),
                    SemanticIndex: 0,
                    Format: DXGI_FORMAT_R32G32_FLOAT,
                    InputSlot: 0,
                    AlignedByteOffset: 0,
                    InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                    InstanceDataStepRate: 0,
                },
                D3D11_INPUT_ELEMENT_DESC {
                    SemanticName: windows::core::s!("TEXCOORD"),
                    SemanticIndex: 0,
                    Format: DXGI_FORMAT_R32G32_FLOAT,
                    InputSlot: 0,
                    AlignedByteOffset: 8,
                    InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                    InstanceDataStepRate: 0,
                },
                D3D11_INPUT_ELEMENT_DESC {
                    SemanticName: windows::core::s!("COLOR"),
                    SemanticIndex: 0,
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    InputSlot: 0,
                    AlignedByteOffset: 16,
                    InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                    InstanceDataStepRate: 0,
                },
            ];
            let mut egui_il: Option<ID3D11InputLayout> = None;
            device
                .CreateInputLayout(&input_elems, EGUI_VS_CSO, Some(&mut egui_il))
                .map_err(|e| format!("CreateInputLayout(egui): {e}"))?;
            let egui_il = egui_il.unwrap();

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<EguiCb>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut egui_cb: Option<ID3D11Buffer> = None;
            device
                .CreateBuffer(&cb_desc, None, Some(&mut egui_cb))
                .map_err(|e| format!("CreateBuffer(egui_cb): {e}"))?;
            let egui_cb = egui_cb.unwrap();

            let mut blend_desc = D3D11_BLEND_DESC::default();
            blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_INV_DEST_ALPHA,
                DestBlendAlpha: D3D11_BLEND_ONE,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut egui_blend: Option<ID3D11BlendState> = None;
            device
                .CreateBlendState(&blend_desc, Some(&mut egui_blend))
                .map_err(|e| format!("CreateBlendState(egui): {e}"))?;
            let egui_blend = egui_blend.unwrap();

            let rs_desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                FrontCounterClockwise: false.into(),
                DepthBias: 0,
                DepthBiasClamp: 0.0,
                SlopeScaledDepthBias: 0.0,
                DepthClipEnable: false.into(),
                ScissorEnable: true.into(),
                MultisampleEnable: false.into(),
                AntialiasedLineEnable: false.into(),
            };
            let mut rasterizer: Option<ID3D11RasterizerState> = None;
            device
                .CreateRasterizerState(&rs_desc, Some(&mut rasterizer))
                .map_err(|e| format!("CreateRasterizerState: {e}"))?;
            let rasterizer = rasterizer.unwrap();

            let glass = D3d11LiquidGlass::new(&device)
                .map_err(|e| format!("D3d11LiquidGlass init failed: {e}"))?;

            let mut renderer = Self {
                device,
                ctx,
                swap_chain,
                dcomp,
                backbuffer_tex: None,
                backbuffer_rtv: None,
                width,
                height,
                egui_vs,
                egui_ps,
                egui_il,
                egui_cb,
                egui_blend,
                rasterizer,
                vb: None,
                vb_cap: 0,
                ib: None,
                ib_cap: 0,
                textures: HashMap::new(),
                samplers: HashMap::new(),
                glass,
                scratch_verts: Vec::with_capacity(16_384),
                scratch_indices: Vec::with_capacity(32_768),
                scratch_cmds: Vec::with_capacity(128),
                device_lost: false,
            };
            renderer
                .acquire_backbuffer()
                .map_err(|e| format!("acquire_backbuffer: {e}"))?;
            Ok(renderer)
        }
    }

    fn acquire_backbuffer(&mut self) -> windows::core::Result<()> {
        unsafe {
            let tex: ID3D11Texture2D = self.swap_chain.GetBuffer(0)?;
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            self.device.CreateRenderTargetView(&tex, None, Some(&mut rtv))?;
            self.backbuffer_tex = Some(tex);
            self.backbuffer_rtv = rtv;
            Ok(())
        }
    }

    fn resize(&mut self, new_w: u32, new_h: u32) {
        if new_w == 0 || new_h == 0 || (new_w == self.width && new_h == self.height) {
            return;
        }
        unsafe {
            self.ctx.OMSetRenderTargets(None, None);
            self.backbuffer_rtv = None;
            self.backbuffer_tex = None;
            if let Err(e) = self
                .swap_chain
                .ResizeBuffers(0, new_w, new_h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))
            {
                eprintln!("[D3D11] ResizeBuffers({new_w}x{new_h}) failed: {e}");
                if e.code() == DXGI_ERROR_DEVICE_REMOVED || e.code() == DXGI_ERROR_DEVICE_RESET {
                    self.device_lost = true;
                }
                return;
            }
            self.width = new_w;
            self.height = new_h;
            if let Err(e) = self.acquire_backbuffer() {
                eprintln!("[D3D11] acquire_backbuffer after resize failed: {e}");
            } else if let Some((ref dcomp, _, _)) = self.dcomp {
                let _ = dcomp.Commit();
            }
        }
    }

    fn get_or_create_sampler(&mut self, opts: TextureOptions) -> Option<ID3D11SamplerState> {
        let key = SamplerKey::from_options(opts);
        if let Some(s) = self.samplers.get(&key) {
            return Some(s.clone());
        }
        let filter = match (opts.minification, opts.magnification) {
            (TextureFilter::Nearest, TextureFilter::Nearest) => D3D11_FILTER_MIN_MAG_MIP_POINT,
            (TextureFilter::Nearest, TextureFilter::Linear) => {
                D3D11_FILTER_MIN_POINT_MAG_LINEAR_MIP_POINT
            }
            (TextureFilter::Linear, TextureFilter::Nearest) => {
                D3D11_FILTER_MIN_LINEAR_MAG_POINT_MIP_LINEAR
            }
            (TextureFilter::Linear, TextureFilter::Linear) => D3D11_FILTER_MIN_MAG_MIP_LINEAR,
        };
        let address = match opts.wrap_mode {
            TextureWrapMode::ClampToEdge => D3D11_TEXTURE_ADDRESS_CLAMP,
            TextureWrapMode::Repeat => D3D11_TEXTURE_ADDRESS_WRAP,
            TextureWrapMode::MirroredRepeat => D3D11_TEXTURE_ADDRESS_MIRROR,
        };
        // Avoid mip-linear mismatch when using NEAREST mag on some drivers:
        let filter = if filter == D3D11_FILTER_MIN_MAG_POINT_MIP_LINEAR {
            D3D11_FILTER_MIN_MAG_MIP_POINT
        } else {
            filter
        };
        let desc = D3D11_SAMPLER_DESC {
            Filter: filter,
            AddressU: address,
            AddressV: address,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };
        let mut sampler: Option<ID3D11SamplerState> = None;
        unsafe {
            if self.device.CreateSamplerState(&desc, Some(&mut sampler)).is_ok() {
                if let Some(s) = sampler {
                    self.samplers.insert(key, s.clone());
                    return Some(s);
                }
            }
        }
        None
    }

    fn set_texture(&mut self, id: TextureId, delta: &egui::epaint::ImageDelta) {
        let font_rgba: Vec<u8>;
        let (size, data): ([usize; 2], &[u8]) = match &delta.image {
            ImageData::Color(image) => {
                debug_assert_eq!(image.width() * image.height(), image.pixels.len());
                debug_assert_eq!(size_of::<egui::Color32>(), 4);
                let bytes = unsafe {
                    std::slice::from_raw_parts(
                        image.pixels.as_ptr().cast::<u8>(),
                        image.pixels.len() * 4,
                    )
                };
                (image.size, bytes)
            }
            ImageData::Font(image) => {
                debug_assert_eq!(image.width() * image.height(), image.pixels.len());
                font_rgba = image
                    .srgba_pixels(None)
                    .flat_map(|c| c.to_array())
                    .collect();
                (image.size, &font_rgba)
            }
        };

        let w = size[0] as u32;
        let h = size[1] as u32;
        if w == 0 || h == 0 {
            return;
        }
        let row_pitch = w * 4;

        unsafe {
            if let Some([x, y]) = delta.pos {
                if let Some(existing) = self.textures.get_mut(&id) {
                    let bx = D3D11_BOX {
                        left: x as u32,
                        top: y as u32,
                        front: 0,
                        right: (x as u32 + w).min(existing.width),
                        bottom: (y as u32 + h).min(existing.height),
                        back: 1,
                    };
                    if bx.right > bx.left && bx.bottom > bx.top {
                        self.ctx.UpdateSubresource(
                            &existing.tex,
                            0,
                            Some(&bx),
                            data.as_ptr().cast(),
                            row_pitch,
                            0,
                        );
                    }
                    existing.options = delta.options;
                    return;
                }
            }

            if let Some(existing) = self.textures.get_mut(&id) {
                if existing.width == w && existing.height == h {
                    self.ctx.UpdateSubresource(
                        &existing.tex,
                        0,
                        None,
                        data.as_ptr().cast(),
                        row_pitch,
                        0,
                    );
                    existing.options = delta.options;
                    return;
                }
            }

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
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: data.as_ptr().cast(),
                SysMemPitch: row_pitch,
                SysMemSlicePitch: 0,
            };
            let mut tex: Option<ID3D11Texture2D> = None;
            if self.device.CreateTexture2D(&desc, Some(&init), Some(&mut tex)).is_err() {
                return;
            }
            let Some(tex) = tex else { return };
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            if self
                .device
                .CreateShaderResourceView(&tex, None, Some(&mut srv))
                .is_err()
            {
                return;
            }
            let Some(srv) = srv else { return };
            self.textures.insert(
                id,
                GpuTexture {
                    tex,
                    srv,
                    width: w,
                    height: h,
                    options: delta.options,
                },
            );
        }
    }

    fn ensure_vertex_buffer(&mut self, byte_len: usize) {
        if self.vb.is_some() && byte_len <= self.vb_cap {
            return;
        }
        let new_cap = (byte_len.next_power_of_two()).max(64 * 1024);
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: new_cap as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_VERTEX_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        unsafe {
            let mut buf: Option<ID3D11Buffer> = None;
            if self.device.CreateBuffer(&desc, None, Some(&mut buf)).is_ok() {
                self.vb = buf;
                self.vb_cap = new_cap;
            }
        }
    }

    fn ensure_index_buffer(&mut self, byte_len: usize) {
        if self.ib.is_some() && byte_len <= self.ib_cap {
            return;
        }
        let new_cap = (byte_len.next_power_of_two()).max(32 * 1024);
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: new_cap as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_INDEX_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        unsafe {
            let mut buf: Option<ID3D11Buffer> = None;
            if self.device.CreateBuffer(&desc, None, Some(&mut buf)).is_ok() {
                self.ib = buf;
                self.ib_cap = new_cap;
            }
        }
    }

    fn paint_and_present(
        &mut self,
        clear_color: [f32; 4],
        pixels_per_point: f32,
        textures_delta: &egui::TexturesDelta,
        clipped_primitives: &[egui::ClippedPrimitive],
        sync_interval: u32,
    ) {
        if self.width == 0 || self.height == 0 || self.device_lost {
            return;
        }
        if self.backbuffer_rtv.is_none() || self.backbuffer_tex.is_none() {
            if self.acquire_backbuffer().is_err() {
                return;
            }
        }

        for (id, delta) in &textures_delta.set {
            self.set_texture(*id, delta);
        }

        let fb_w = self.width;
        let fb_h = self.height;
        let ppp = pixels_per_point.max(0.25);
        self.glass.maybe_release_transient(&self.device, &self.ctx);

        self.scratch_verts.clear();
        self.scratch_indices.clear();
        self.scratch_cmds.clear();

        for cp in clipped_primitives {
            match &cp.primitive {
                Primitive::Mesh(mesh) => {
                    if mesh.indices.is_empty() || mesh.vertices.is_empty() {
                        continue;
                    }
                    let base_vertex = self.scratch_verts.len() as i32;
                    let start_index = self.scratch_indices.len() as u32;
                    let index_count = mesh.indices.len() as u32;
                    self.scratch_verts.extend_from_slice(&mesh.vertices);
                    self.scratch_indices.extend_from_slice(&mesh.indices);
                    self.scratch_cmds.push(DrawCmd::Mesh {
                        clip_rect: cp.clip_rect,
                        texture_id: mesh.texture_id,
                        base_vertex,
                        start_index,
                        index_count,
                    });
                }
                Primitive::Callback(cb) => {
                    if let Some(payload) = cb.callback.downcast_ref::<GlassPaintPayload>() {
                        self.scratch_cmds.push(DrawCmd::Glass {
                            clip_rect: cp.clip_rect,
                            payload: *payload,
                        });
                    }
                }
            }
        }

        let vert_bytes = self.scratch_verts.len() * size_of::<Vertex>();
        let idx_bytes = self.scratch_indices.len() * size_of::<u32>();
        if vert_bytes > 0 {
            self.ensure_vertex_buffer(vert_bytes);
        }
        if idx_bytes > 0 {
            self.ensure_index_buffer(idx_bytes);
        }

        unsafe {
            let ctx = self.ctx.clone();
            if vert_bytes > 0 {
                if let Some(vb) = &self.vb {
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    if ctx
                        .Map(vb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                        .is_ok()
                    {
                        std::ptr::copy_nonoverlapping(
                            self.scratch_verts.as_ptr().cast::<u8>(),
                            mapped.pData.cast::<u8>(),
                            vert_bytes,
                        );
                        ctx.Unmap(vb, 0);
                    }
                }
            }
            if idx_bytes > 0 {
                if let Some(ib) = &self.ib {
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    if ctx
                        .Map(ib, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                        .is_ok()
                    {
                        std::ptr::copy_nonoverlapping(
                            self.scratch_indices.as_ptr().cast::<u8>(),
                            mapped.pData.cast::<u8>(),
                            idx_bytes,
                        );
                        ctx.Unmap(ib, 0);
                    }
                }
            }

            // Update screen size constant buffer (in logical points matching egui vertex positions).
            let cb_data = EguiCb {
                screen_size: [fb_w as f32 / ppp, fb_h as f32 / ppp],
                _pad: [0.0, 0.0],
            };
            let mut mapped_cb = D3D11_MAPPED_SUBRESOURCE::default();
            if ctx
                .Map(&self.egui_cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped_cb))
                .is_ok()
            {
                std::ptr::copy_nonoverlapping(
                    (&cb_data as *const EguiCb).cast::<u8>(),
                    mapped_cb.pData.cast::<u8>(),
                    size_of::<EguiCb>(),
                );
                ctx.Unmap(&self.egui_cb, 0);
            }

            let Some(backbuffer_rtv) = self.backbuffer_rtv.clone() else {
                return;
            };
            let Some(backbuffer_tex) = self.backbuffer_tex.clone() else {
                return;
            };

            ctx.ClearRenderTargetView(&backbuffer_rtv, &clear_color);
            ctx.OMSetRenderTargets(Some(&[Some(backbuffer_rtv.clone())]), None);

            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: fb_w as f32,
                Height: fb_h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };

            let mut egui_state_dirty = true;
            let stride = size_of::<Vertex>() as u32;
            let offset = 0u32;
            let cmds = std::mem::take(&mut self.scratch_cmds);

            for cmd in &cmds {
                match cmd {
                    DrawCmd::Mesh {
                        clip_rect,
                        texture_id,
                        base_vertex,
                        start_index,
                        index_count,
                    } => {
                        let left = (clip_rect.min.x * ppp).round().clamp(0.0, fb_w as f32) as i32;
                        let top = (clip_rect.min.y * ppp).round().clamp(0.0, fb_h as f32) as i32;
                        let right = (clip_rect.max.x * ppp).round().clamp(0.0, fb_w as f32) as i32;
                        let bottom = (clip_rect.max.y * ppp).round().clamp(0.0, fb_h as f32) as i32;
                        if right <= left || bottom <= top {
                            continue;
                        }
                        let Some((srv, opts)) = self
                            .textures
                            .get(texture_id)
                            .map(|t| (t.srv.clone(), t.options))
                        else {
                            continue;
                        };
                        let sampler = self.get_or_create_sampler(opts);

                        if egui_state_dirty {
                            ctx.OMSetRenderTargets(Some(&[Some(backbuffer_rtv.clone())]), None);
                            ctx.OMSetBlendState(&self.egui_blend, None, 0xFFFF_FFFF);
                            ctx.RSSetState(&self.rasterizer);
                            ctx.RSSetViewports(Some(&[vp]));
                            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                            ctx.IASetInputLayout(&self.egui_il);
                            if let Some(vb) = &self.vb {
                                ctx.IASetVertexBuffers(0, 1, Some(&Some(vb.clone())), Some(&stride), Some(&offset));
                            }
                            if let Some(ib) = &self.ib {
                                ctx.IASetIndexBuffer(ib, DXGI_FORMAT_R32_UINT, 0);
                            }
                            ctx.VSSetShader(&self.egui_vs, None);
                            ctx.VSSetConstantBuffers(0, Some(&[Some(self.egui_cb.clone())]));
                            ctx.PSSetShader(&self.egui_ps, None);
                            egui_state_dirty = false;
                        }

                        ctx.RSSetScissorRects(Some(&[RECT {
                            left,
                            top,
                            right,
                            bottom,
                        }]));
                        ctx.PSSetShaderResources(0, Some(&[Some(srv)]));
                        ctx.PSSetSamplers(0, Some(&[sampler]));
                        ctx.DrawIndexed(*index_count, *start_index, *base_vertex);
                    }
                    DrawCmd::Glass { clip_rect, payload } => {
                        ctx.PSSetShaderResources(0, Some(&[None]));
                        self.glass.draw(
                            &self.device,
                            &ctx,
                            &backbuffer_tex,
                            &backbuffer_rtv,
                            &self.rasterizer,
                            fb_w,
                            fb_h,
                            ppp,
                            *clip_rect,
                            *payload,
                        );
                        egui_state_dirty = true;
                    }
                }
            }

            self.scratch_cmds = cmds;
            ctx.PSSetShaderResources(0, Some(&[None, None]));

            let hr = self.swap_chain.Present(sync_interval, DXGI_PRESENT(0));
            if hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET {
                eprintln!("[D3D11] Present lost device: {hr:?}");
                self.device_lost = true;
            } else if hr.is_err() && hr != DXGI_STATUS_OCCLUDED {
                eprintln!("[D3D11] Present error: {hr:?}");
            }
        }

        for id in &textures_delta.free {
            self.textures.remove(id);
        }
    }
}

struct SharedRepaintState {
    next_repaint: Option<Instant>,
    repaint_now: bool,
}

struct AppRunner<F, A> {
    viewport_builder: ViewportBuilder,
    app_creator: Option<F>,
    proxy: EventLoopProxy<UserEvent>,
    repaint_state: Arc<Mutex<SharedRepaintState>>,

    egui_ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    window: Option<Arc<Window>>,
    renderer: Option<D3d11Renderer>,
    app: Option<A>,
    viewport_info: ViewportInfo,
    is_first_frame: bool,
    has_presented_once: bool,
    in_run_frame: bool,
    last_move_paint: Instant,
    pending_close: bool,
    exited: bool,
}

fn schedule_repaint_on(state: &Arc<Mutex<SharedRepaintState>>, delay: Duration) {
    if let Ok(mut st) = state.lock() {
        if delay.is_zero() {
            st.repaint_now = true;
            st.next_repaint = None;
        } else if delay < Duration::from_secs(3600) {
            let target = Instant::now() + delay;
            st.next_repaint = match st.next_repaint {
                Some(existing) => Some(existing.min(target)),
                None => Some(target),
            };
        }
    }
}

impl<F, A> AppRunner<F, A>
where
    F: FnOnce(&egui::Context) -> A,
    A: D3d11App,
{
    fn schedule_repaint_delay(&self, delay: Duration) {
        schedule_repaint_on(&self.repaint_state, delay);
    }

    fn take_repaint_due(&self) -> (bool, Option<Instant>) {
        if let Ok(mut st) = self.repaint_state.lock() {
            let now = Instant::now();
            if st.repaint_now {
                st.repaint_now = false;
                st.next_repaint = None;
                return (true, None);
            }
            if let Some(t) = st.next_repaint {
                if now >= t {
                    st.next_repaint = None;
                    return (true, None);
                }
                return (false, Some(t));
            }
        }
        (false, None)
    }

    fn run_frame(&mut self, event_loop: &ActiveEventLoop) {
        self.run_frame_with_sync(event_loop, None);
    }

    fn run_frame_with_sync(&mut self, event_loop: &ActiveEventLoop, sync_override: Option<u32>) {
        if self.exited || self.in_run_frame {
            return;
        }
        self.in_run_frame = true;
        self.run_frame_inner(event_loop, sync_override);
        self.in_run_frame = false;
    }

    fn run_frame_inner(&mut self, event_loop: &ActiveEventLoop, sync_override: Option<u32>) {
        let (Some(window), Some(egui_state), Some(renderer), Some(app)) = (
            self.window.clone(),
            self.egui_state.as_mut(),
            self.renderer.as_mut(),
            self.app.as_mut(),
        ) else {
            return;
        };

        let close_was_pending = self.pending_close;
        egui_winit::update_viewport_info(
            &mut self.viewport_info,
            &self.egui_ctx,
            &window,
            self.is_first_frame,
        );
        self.is_first_frame = false;

        let mut raw_input = egui_state.take_egui_input(&window);
        raw_input
            .viewports
            .insert(ViewportId::ROOT, self.viewport_info.clone());
        self.viewport_info.events.clear();

        app.raw_input_hook(&self.egui_ctx, &mut raw_input);

        let full_output = self.egui_ctx.run(raw_input, |ctx| {
            let mut frame = D3d11Frame { window: &window };
            app.update(ctx, &mut frame);
        });

        let root_out = full_output.viewport_output.get(&ViewportId::ROOT);
        let mut saw_cancel_close = false;
        let mut saw_close_cmd = false;
        let mut saw_visible_true = false;
        let mut repaint_delay = Duration::MAX;
        let was_hidden = window.is_visible() == Some(false);
        let mut presented_this_frame = false;

        if let Some(vo) = root_out {
            repaint_delay = vo.repaint_delay;
            for cmd in &vo.commands {
                if matches!(cmd, ViewportCommand::CancelClose) {
                    saw_cancel_close = true;
                } else if matches!(cmd, ViewportCommand::Close) {
                    saw_close_cmd = true;
                } else if matches!(cmd, ViewportCommand::Visible(true)) {
                    saw_visible_true = true;
                }
            }
            if saw_visible_true && was_hidden {
                let sz = window.inner_size();
                if sz.width > 0 && sz.height > 0 && window.is_minimized() != Some(true) {
                    if sz.width != renderer.width || sz.height != renderer.height {
                        renderer.resize(sz.width, sz.height);
                    }
                    let clipped = self
                        .egui_ctx
                        .tessellate(full_output.shapes.clone(), full_output.pixels_per_point);
                    let clear = app.clear_color(&self.egui_ctx.style().visuals);
                    renderer.paint_and_present(
                        clear,
                        full_output.pixels_per_point,
                        &full_output.textures_delta,
                        &clipped,
                        0,
                    );
                    self.has_presented_once = true;
                    presented_this_frame = true;
                }
            }
            let mut actions = egui::ahash::HashSet::default();
            egui_winit::process_viewport_commands(
                &self.egui_ctx,
                &mut self.viewport_info,
                vo.commands.clone(),
                &window,
                &mut actions,
            );
            // Control exact close delivery via our 2-step state machine below.
            self.viewport_info
                .events
                .retain(|e| !matches!(e, egui::ViewportEvent::Close));
            if saw_visible_true && was_hidden {
                schedule_repaint_on(&self.repaint_state, Duration::ZERO);
                window.request_redraw();
            }
        }

        egui_state.handle_platform_output(&window, full_output.platform_output);
        crate::glass::reapply_resize_cursor_if_needed();

        if saw_cancel_close {
            self.pending_close = false;
        } else if close_was_pending {
            self.exited = true;
            app.on_exit();
            event_loop.exit();
            return;
        } else if saw_close_cmd {
            self.pending_close = true;
            self.viewport_info.events.push(egui::ViewportEvent::Close);
            schedule_repaint_on(&self.repaint_state, Duration::ZERO);
        }

        if repaint_delay < Duration::MAX {
            schedule_repaint_on(&self.repaint_state, repaint_delay);
        }

        if !presented_this_frame {
            let sz = window.inner_size();
            let is_visible = window.is_visible() != Some(false);
            let should_present = sz.width > 0
                && sz.height > 0
                && window.is_minimized() != Some(true)
                && (is_visible || !self.has_presented_once);
            if should_present {
                if sz.width != renderer.width || sz.height != renderer.height {
                    renderer.resize(sz.width, sz.height);
                }
                let clipped = self
                    .egui_ctx
                    .tessellate(full_output.shapes, full_output.pixels_per_point);
                let clear = app.clear_color(&self.egui_ctx.style().visuals);
                renderer.paint_and_present(
                    clear,
                    full_output.pixels_per_point,
                    &full_output.textures_delta,
                    &clipped,
                    sync_override.unwrap_or(if is_visible { 1 } else { 0 }),
                );
                self.has_presented_once = true;
            } else {
                renderer
                    .glass
                    .maybe_release_transient(&renderer.device, &renderer.ctx);
                // Still drain texture deltas so memory does not accumulate while minimized/hidden.
                for (id, delta) in &full_output.textures_delta.set {
                    renderer.set_texture(*id, delta);
                }
                for id in &full_output.textures_delta.free {
                    renderer.textures.remove(id);
                }
            }
        }
    }
}

impl<F, A> ApplicationHandler<UserEvent> for AppRunner<F, A>
where
    F: FnOnce(&egui::Context) -> A,
    A: D3d11App,
{
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let window = match egui_winit::create_window(&self.egui_ctx, event_loop, &self.viewport_builder)
        {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("[D3D11] create_window failed: {e}");
                event_loop.exit();
                return;
            }
        };

        let mut egui_state = egui_winit::State::new(
            self.egui_ctx.clone(),
            ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(2048),
        );
        egui_state.init_accesskit(&window, self.proxy.clone());

        let renderer = match D3d11Renderer::new(&window) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[D3D11] {e}");
                event_loop.exit();
                return;
            }
        };

        let app = self.app_creator.take().map(|f| f(&self.egui_ctx));

        self.window = Some(window.clone());
        self.egui_state = Some(egui_state);
        self.renderer = Some(renderer);
        self.app = app;
        self.schedule_repaint_delay(Duration::ZERO);
        window.request_redraw();
    }

    fn new_events(&mut self, _event_loop: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. }) {
            self.schedule_repaint_delay(Duration::ZERO);
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::RequestRepaint => {
                // `set_request_repaint_callback` already recorded `repaint_now` or `next_repaint`.
            }
            UserEvent::AccessKit(ak_event) => {
                if let Some(state) = self.egui_state.as_mut() {
                    match ak_event.window_event {
                        accesskit_winit::WindowEvent::InitialTreeRequested => {
                            self.egui_ctx.enable_accesskit();
                            self.schedule_repaint_delay(Duration::ZERO);
                        }
                        accesskit_winit::WindowEvent::ActionRequested(req) => {
                            state.on_accesskit_action_request(req);
                            self.schedule_repaint_delay(Duration::ZERO);
                        }
                        accesskit_winit::WindowEvent::AccessibilityDeactivated => {
                            self.egui_ctx.disable_accesskit();
                        }
                    }
                }
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(window) = self.window.clone() else {
            return;
        };

        match &event {
            WindowEvent::Resized(size) => {
                if let Some(r) = self.renderer.as_mut() {
                    r.resize(size.width, size.height);
                }
                if let Some(state) = self.egui_state.as_mut() {
                    let _ = state.on_window_event(&window, &event);
                }
                self.schedule_repaint_delay(Duration::ZERO);
                if size.width > 0
                    && size.height > 0
                    && window.is_visible() != Some(false)
                    && window.is_minimized() != Some(true)
                    && !self.in_run_frame
                {
                    self.run_frame_with_sync(event_loop, Some(0));
                }
                return;
            }
            WindowEvent::Moved(_) => {
                self.schedule_repaint_delay(Duration::ZERO);
                if window.is_visible() != Some(false)
                    && window.is_minimized() != Some(true)
                    && !self.in_run_frame
                    && self.last_move_paint.elapsed() >= Duration::from_millis(3)
                {
                    self.last_move_paint = Instant::now();
                    self.run_frame_with_sync(event_loop, Some(0));
                }
            }
            WindowEvent::Focused(true) | WindowEvent::Occluded(false) => {
                self.schedule_repaint_delay(Duration::ZERO);
            }
            WindowEvent::CloseRequested => {
                self.pending_close = true;
                self.viewport_info.events.push(egui::ViewportEvent::Close);
                self.schedule_repaint_delay(Duration::ZERO);
            }
            WindowEvent::RedrawRequested => {
                self.run_frame(event_loop);
                return;
            }
            _ => {}
        }

        if let Some(state) = self.egui_state.as_mut() {
            let resp = state.on_window_event(&window, &event);
            if resp.repaint {
                self.schedule_repaint_delay(Duration::ZERO);
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.exited {
            return;
        }
        let Some(window) = self.window.clone() else {
            return;
        };
        let (due_now, next_at) = self.take_repaint_due();
        if due_now {
            if window.is_visible() == Some(false) {
                // Win32 suppresses WM_PAINT on hidden windows; pump startup/tray-quit frames directly.
                self.run_frame(event_loop);
                let (still_now, after_at) = self
                    .repaint_state
                    .lock()
                    .ok()
                    .map_or((false, None), |s| {
                        (
                            s.repaint_now
                                || s.next_repaint.is_some_and(|t| Instant::now() >= t),
                            s.next_repaint,
                        )
                    });
                if still_now {
                    if window.is_visible() != Some(false) {
                        window.request_redraw();
                        event_loop.set_control_flow(ControlFlow::Wait);
                    } else {
                        event_loop.set_control_flow(ControlFlow::Poll);
                    }
                } else if let Some(t) = after_at {
                    event_loop.set_control_flow(ControlFlow::WaitUntil(t));
                } else {
                    event_loop.set_control_flow(ControlFlow::Wait);
                }
            } else {
                window.request_redraw();
                event_loop.set_control_flow(ControlFlow::Wait);
            }
        } else if let Some(t) = next_at {
            event_loop.set_control_flow(ControlFlow::WaitUntil(t));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

pub fn run<F, A>(viewport_builder: ViewportBuilder, app_creator: F) -> Result<(), String>
where
    F: FnOnce(&egui::Context) -> A,
    A: D3d11App,
{
    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .map_err(|e| format!("EventLoop build failed: {e}"))?;
    let proxy = event_loop.create_proxy();
    let egui_ctx = egui::Context::default();
    let repaint_state = Arc::new(Mutex::new(SharedRepaintState {
        next_repaint: None,
        repaint_now: true,
    }));

    {
        let proxy_cb = proxy.clone();
        let st_cb = repaint_state.clone();
        egui_ctx.set_request_repaint_callback(move |info| {
            let wake_now = if let Ok(mut st) = st_cb.lock() {
                if info.delay.is_zero() {
                    st.repaint_now = true;
                    st.next_repaint = None;
                    true
                } else if info.delay < Duration::from_secs(3600) {
                    let target = Instant::now() + info.delay;
                    st.next_repaint = match st.next_repaint {
                        Some(existing) => Some(existing.min(target)),
                        None => Some(target),
                    };
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if wake_now {
                let _ = proxy_cb.send_event(UserEvent::RequestRepaint);
            }
        });
    }

    let mut runner = AppRunner {
        viewport_builder,
        app_creator: Some(app_creator),
        proxy,
        repaint_state,
        egui_ctx,
        egui_state: None,
        window: None,
        renderer: None,
        app: None,
        viewport_info: ViewportInfo::default(),
        is_first_frame: true,
        has_presented_once: false,
        in_run_frame: false,
        last_move_paint: Instant::now() - Duration::from_secs(1),
        pending_close: false,
        exited: false,
    };

    event_loop
        .run_app(&mut runner)
        .map_err(|e| format!("EventLoop run failed: {e}"))
}
