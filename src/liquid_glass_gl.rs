//! GPU-accelerated Apple WWDC25 / macOS Tahoe Liquid Glass GLSL 330 Core renderer
//! porting NyanWM v4.1 certified optics (`z:\hyprwin\src\glass.rs`) to `eframe::glow`.
//!
//! - Exact Apple `kCACornerCurveContinuous` 2-cubic Bézier SDF (`APPLE_RUNUP = 1.528665`)
//! - 4× RGSS supersampling for silky corners and crisp ~0.9 px dual-pole Fresnel rims
//! - Dual backdrop modes: hardware-mipmapped screen-space desktop wallpaper (`Wallpaper`)
//!   for floating Tahoe sidebars/inspectors (zero framebuffer readback!) and live local
//!   framebuffer refraction (`Framebuffer`) for floating toolbar/footer pills & overlays
//! - Full `20%..=100%` opacity curve, linear vibrancy, dark/light contrast discipline,
//!   sub-1.0 `pixels_per_point` (`ui_scale`) accuracy, and single-pass SDF drop shadow.

use crate::glass::{DecodedWallpaper, WindowMonitorGeometry};
use eframe::egui::{self, Color32, PaintCallback, Painter, Rect};
use eframe::egui_glow::CallbackFn;
use eframe::glow::{self, HasContext};
use std::cell::RefCell;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlassBackdrop {
    /// Floating Tahoe sidebars / inspectors: samples exact screen-space hardware-mipmapped
    /// desktop wallpaper (`GL_LINEAR_MIPMAP_LINEAR`) with zero backbuffer copy.
    Wallpaper,
    /// In-window floating pills, menus, and modals: samples live framebuffer pixels directly
    /// behind the surface so scrolling files, icons, and text frost & refract through glass.
    Framebuffer,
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

const VERT_SRC: &str = r#"#version 330 core
void main() {
    vec2 pos = vec2((gl_VertexID & 1) == 0 ? -1.0 : 1.0,
                    (gl_VertexID & 2) == 0 ? -1.0 : 1.0);
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

const FRAG_SRC: &str = r#"#version 330 core
out vec4 frag_color;

uniform sampler2D u_backdrop;   // unit 0: live local framebuffer sub-rect (bottom-left GL origin)
uniform sampler2D u_wallpaper;  // unit 1: hardware-mipmapped desktop wallpaper (top-down row 0)

uniform vec2 u_fb_size;         // physical framebuffer size (px)
uniform vec2 u_rect_min;        // panel top-left in physical px (top-down)
uniform vec2 u_rect_size;       // panel size in physical px
uniform vec2 u_copy_origin;     // bottom-left GL px origin of copied u_backdrop sub-rect
uniform vec2 u_copy_size;       // physical px size of copied sub-rect
uniform vec2 u_tex_size;        // allocated backing size of u_backdrop
uniform vec2 u_win_origin;      // desktop physical px of window client (0,0)
uniform vec4 u_mon_rect;        // monitor desktop rect: (left, top, width, height) physical px
uniform vec3 u_wp_params;       // (wp_aspect, wp_max_lod, has_wallpaper)
uniform vec3 u_tint_rgb;        // theme surface tint in sRGB [0..1]
uniform vec4 u_style;           // (radius_px, ppp, is_dark, opacity [0.20..1.00])
uniform vec4 u_optics;          // (bezel_px, warp_px, source_mode [0=wp,1=fb], elevated [0/1])

const float APPLE_RUNUP = 1.528665;

float saturate(float x) { return clamp(x, 0.0, 1.0); }
vec3  to_linear(vec3 c) { return pow(max(c, vec3(0.0)), vec3(2.2)); }
vec3  to_srgb(vec3 c)   { return pow(clamp(c, vec3(0.0), vec3(1.0)), vec3(1.0 / 2.2)); }
float luma_lin(vec3 c)  { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }

// ---------------------------------------------------------------------------
// Exact Apple kCACornerCurveContinuous SDF (1:1 port of NyanWM v4.1)
// Auto-blends smoothly into an exact stadium capsule as r -> min(h.x, h.y)
// ---------------------------------------------------------------------------

vec2 cubic_closest(vec2 p, vec2 c0, vec2 c1, vec2 c2, vec2 c3, float tmax, float t0) {
    float t = clamp(t0, 0.0, tmax);
    for (int i = 0; i < 3; ++i) {
        vec2 b  = c0 + t * (c1 + t * (c2 + t * c3));
        vec2 d1 = c1 + t * (2.0 * c2 + t * (3.0 * c3));
        vec2 d2 = 2.0 * c2 + t * (6.0 * c3);
        vec2 diff = b - p;
        float d1sq = dot(d1, d1);
        float fp = max(d1sq + dot(diff, d2), 0.25 * d1sq + 1e-4);
        t = clamp(t - dot(diff, d1) / fp, 0.0, tmax);
    }
    vec2 b  = c0 + t * (c1 + t * (c2 + t * c3));
    vec2 d1 = c1 + t * (2.0 * c2 + t * (3.0 * c3));
    vec2 v  = p - b;
    return vec2(dot(v, v), dot(v, vec2(-d1.y, d1.x)));
}

float sd_rounded_box(vec2 p, vec2 h, float r) {
    float r_eff = min(r, min(h.x, h.y));
    vec2 q = abs(p) - h + vec2(r_eff);
    return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - r_eff;
}

float sdAppleBox(vec2 p, vec2 h, float r) {
    float r_eff = min(r, min(h.x, h.y) / APPLE_RUNUP);
    if (r_eff <= 0.5) {
        vec2 q = abs(p) - h;
        return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0);
    }
    vec2 ins = h - abs(p);
    float limit = APPLE_RUNUP * r_eff;
    if (ins.x >= limit || ins.y >= limit) {
        return max(-ins.x, -ins.y);
    }
    float inv_r = 1.0 / r_eff;
    float u = max(ins.x, ins.y) * inv_r;
    float v = min(ins.x, ins.y) * inv_r;
    vec2 uv = vec2(u, v);

    float t0 = saturate((1.5286650 - u) * 1.1146145);
    vec2 r0 = cubic_closest(
        uv,
        vec2( 1.5286650, 0.0),
        vec2(-1.3205160, 0.0),
        vec2( 0.6602577, 0.0),
        vec2(-0.2369129, 0.07491139),
        1.0,
        t0
    );

    float t1 = clamp((0.6314938 - u) * 1.4706449, 0.0, 0.5);
    vec2 r1 = cubic_closest(
        uv,
        vec2( 0.63149380,  0.07491139),
        vec2(-0.77601000,  0.28244451),
        vec2( 0.16471728,  0.32884821),
        vec2( 0.05471031, -0.05471031),
        0.5,
        t1
    );

    vec2 best = (r0.x <= r1.x) ? r0 : r1;
    float sgn = (best.y >= 0.0) ? 1.0 : -1.0;
    return sgn * sqrt(max(best.x, 0.0)) * r_eff;
}

float sd_shape(vec2 p, vec2 h, float r) {
    if (r <= 0.5) return sd_rounded_box(p, h, 0.0);
    float m = min(h.x, h.y);
    float cap_t = smoothstep(m / APPLE_RUNUP, m * 0.96, r);
    if (cap_t <= 0.001) return sdAppleBox(p, h, r);
    if (cap_t >= 0.999) return sd_rounded_box(p, h, r);
    return mix(sdAppleBox(p, h, r), sd_rounded_box(p, h, r), cap_t);
}

// ---------------------------------------------------------------------------
// Unified Top-Down Physical-Pixel Backdrop Samplers
// ---------------------------------------------------------------------------

vec2 top_px_to_wp_uv(vec2 p_top) {
    vec2 mon_uv = (u_win_origin + p_top - u_mon_rect.xy) / max(u_mon_rect.zw, vec2(1.0));
    float mon_aspect = u_mon_rect.z / max(u_mon_rect.w, 1.0);
    float wp_aspect  = max(u_wp_params.x, 0.01);
    vec2 scale = (wp_aspect > mon_aspect)
        ? vec2(mon_aspect / wp_aspect, 1.0)
        : vec2(1.0, wp_aspect / mon_aspect);
    vec2 uv = (mon_uv - vec2(0.5)) * scale + vec2(0.5);
    return clamp(uv, vec2(0.001), vec2(0.999));
}

vec2 top_px_to_fb_uv(vec2 p_top) {
    vec2 p_gl = vec2(p_top.x, u_fb_size.y - p_top.y);
    vec2 local = clamp(p_gl - u_copy_origin, vec2(0.5), max(u_copy_size - vec2(0.5), vec2(0.5)));
    return local / max(u_tex_size, vec2(1.0));
}

vec3 fetch_wp_lin(vec2 p_top, float lod) {
    return to_linear(textureLod(u_wallpaper, top_px_to_wp_uv(p_top), min(lod, u_wp_params.y)).rgb);
}

vec3 fetch_fb_lin(vec2 p_top) {
    return to_linear(texture(u_backdrop, top_px_to_fb_uv(p_top)).rgb);
}

vec3 sample_wp_frost(vec2 p_top, float rad_px, float lod) {
    float r1 = rad_px * 0.52;
    float r2 = rad_px;
    vec3 acc = fetch_wp_lin(p_top, lod) * 0.22;
    acc += fetch_wp_lin(p_top + vec2( r1,  r1), lod) * 0.115;
    acc += fetch_wp_lin(p_top + vec2(-r1,  r1), lod) * 0.115;
    acc += fetch_wp_lin(p_top + vec2( r1, -r1), lod) * 0.115;
    acc += fetch_wp_lin(p_top + vec2(-r1, -r1), lod) * 0.115;
    acc += fetch_wp_lin(p_top + vec2( r2, 0.0), lod) * 0.08;
    acc += fetch_wp_lin(p_top + vec2(-r2, 0.0), lod) * 0.08;
    acc += fetch_wp_lin(p_top + vec2(0.0,  r2), lod) * 0.08;
    acc += fetch_wp_lin(p_top + vec2(0.0, -r2), lod) * 0.08;
    return acc;
}

vec3 sample_fb_frost(vec2 p_top, float rad_px) {
    float r1 = rad_px * 0.45;
    float r2 = rad_px;
    const float C60 = 0.5;
    const float S60 = 0.8660254;
    vec3 acc = fetch_fb_lin(p_top) * 0.16;
    acc += fetch_fb_lin(p_top + vec2( r1,      0.0))      * 0.08;
    acc += fetch_fb_lin(p_top + vec2(-r1,      0.0))      * 0.08;
    acc += fetch_fb_lin(p_top + vec2( r1*C60,  r1*S60))   * 0.08;
    acc += fetch_fb_lin(p_top + vec2(-r1*C60,  r1*S60))   * 0.08;
    acc += fetch_fb_lin(p_top + vec2( r1*C60, -r1*S60))   * 0.08;
    acc += fetch_fb_lin(p_top + vec2(-r1*C60, -r1*S60))   * 0.08;
    acc += fetch_fb_lin(p_top + vec2( 0.0,      r2))      * 0.06;
    acc += fetch_fb_lin(p_top + vec2( 0.0,     -r2))      * 0.06;
    acc += fetch_fb_lin(p_top + vec2( r2*S60,   r2*C60))  * 0.06;
    acc += fetch_fb_lin(p_top + vec2(-r2*S60,   r2*C60))  * 0.06;
    acc += fetch_fb_lin(p_top + vec2( r2*S60,  -r2*C60))  * 0.06;
    acc += fetch_fb_lin(p_top + vec2(-r2*S60,  -r2*C60))  * 0.06;
    return acc;
}

void main() {
    float r_px     = u_style.x;
    float ppp      = max(u_style.y, 0.25);
    float is_dark  = u_style.z;
    float opacity  = clamp(u_style.w, 0.20, 1.00);
    float bezel_w  = u_optics.x * ppp;
    float warp_px  = u_optics.y * ppp;
    bool  use_wp   = (u_optics.z < 0.5) && (u_wp_params.z > 0.5);
    float elevated = u_optics.w;

    vec2 frag_px = gl_FragCoord.xy;
    vec2 top_px  = vec2(frag_px.x, u_fb_size.y - frag_px.y);
    vec2 half_sz = max(u_rect_size * 0.5, vec2(1.0));
    vec2 center  = u_rect_min + half_sz;
    vec2 lp      = top_px - center;
    float r      = clamp(r_px, 0.0, min(half_sz.x, half_sz.y));

    float d = sd_shape(lp, half_sz, r);
    float sh_reach = (elevated > 0.5) ? max(15.0 * ppp, 8.0) : 0.0;
    if (d > sh_reach + 1.5) {
        discard;
    }

    // 1. Single-pass directional ambient + contact drop shadow strictly outside d > 0.
    float sh_a = 0.0;
    if (elevated > 0.5 && d > -0.75) {
        float sh_dy = 3.5 * ppp;
        float ds = sd_shape(lp - vec2(0.0, sh_dy), half_sz, r);
        float t_sh = saturate(1.0 - max(ds, 0.0) / max(sh_reach, 1.0));
        float contact = saturate(1.0 - max(d, 0.0) / max(3.2 * ppp, 2.0));
        float base_sh = mix(0.14, 0.34, is_dark);
        sh_a = (t_sh * t_sh * t_sh * 0.78 + contact * contact * 0.22) * base_sh;
        sh_a *= saturate(d + 0.75);
    }

    // 2. 4x RGSS supersampling for butter-smooth Apple squircle silhouette + razor ~1.2px crystalline Fresnel rims.
    float rim_w_out = max(0.42 * ppp, 0.38);
    float peak_out  = max(0.46 * ppp, 0.42);
    float rim_w_in  = max(0.52 * ppp, 0.46);
    float peak_in   = max(1.05 * ppp, 0.92);

    const vec2 RGSS[4] = vec2[4](
        vec2(-0.125, -0.375),
        vec2( 0.375, -0.125),
        vec2(-0.375,  0.125),
        vec2( 0.125,  0.375)
    );
    float cov = 0.0;
    float rim_out = 0.0;
    float rim_in  = 0.0;
    float edge_hair = 0.0;
    for (int s = 0; s < 4; ++s) {
        float ds_i = sd_shape(lp + RGSS[s], half_sz, r);
        float c_i = saturate(0.5 - ds_i);
        cov += c_i;
        float d_in_i = max(-ds_i, 0.0);
        rim_out   += exp(-pow((d_in_i - peak_out) / rim_w_out, 2.0)) * c_i;
        rim_in    += exp(-pow((d_in_i - peak_in)  / rim_w_in,  2.0)) * c_i;
        edge_hair += exp(-d_in_i * (3.2 / max(ppp, 0.5))) * c_i;
    }
    cov *= 0.25;
    if (cov <= 0.001) {
        if (sh_a <= 0.001) discard;
        frag_color = vec4(0.0, 0.0, 0.0, sh_a);
        return;
    }
    float inv_cov = 1.0 / max(cov * 4.0, 1e-4);
    rim_out   *= inv_cov;
    rim_in    *= inv_cov;
    edge_hair *= inv_cov;

    // 3. Perfectly symmetric centered unit outward normal g & tangent tang.
    float e = 0.5;
    vec2 g = vec2(
        sd_shape(lp + vec2(e, 0.0), half_sz, r) - sd_shape(lp - vec2(e, 0.0), half_sz, r),
        sd_shape(lp + vec2(0.0, e), half_sz, r) - sd_shape(lp - vec2(0.0, e), half_sz, r)
    );
    g /= max(length(g), 1e-4);
    vec2 tang = vec2(-g.y, g.x);

    // 4. C1-continuous quarter-ellipse convex meniscus along the outer bevel.
    float bw_eff = min(bezel_w, min(half_sz.x, half_sz.y) * 0.48);
    float d_in   = max(-d, 0.0);
    float edge_t = saturate(1.0 - d_in / max(bw_eff, 1.0));
    float h_norm = sqrt(saturate(1.0 - edge_t * edge_t));
    float slope  = clamp((edge_t / max(h_norm, 0.24)) * 0.76, 0.0, 2.8);
    vec3  N      = normalize(vec3(slope * g, 1.0));
    float corner_glint = saturate(abs(g.x * g.y) * 2.0);

    // 5. Dual-source backdrop frost + curved meniscus Snell refraction & RGB dispersion.
    float op_t       = saturate((opacity - 0.20) / 0.80); // 0 @ 20%, 0.45 @ 56%, 1.0 @ 100%
    float solid_gate = smoothstep(0.92, 1.00, opacity);   // 1.0 at 100% -> guaranteed zero bleed!
    float refr_gate  = 1.0 - solid_gate;
    float bend = edge_t * edge_t * (0.35 + 0.65 * edge_t);
    float reach_g = warp_px * bend * refr_gate;
    float disp_amt = (use_wp ? 0.28 : 0.22) * sin(edge_t * 3.14159265) * refr_gate;
    float s_r = reach_g * (1.0 - disp_amt);
    float s_g = reach_g;
    float s_b = reach_g * (1.0 + disp_amt);
    float tang_pull = bend * (1.8 * ppp) * (g.x * g.y * 2.0) * refr_gate;
    float t_disp    = (s_b - s_r) * (0.35 + 0.65 * corner_glint);

    vec3 col_lin;
    if (use_wp) {
        // Silky wide-radius hardware-mipmapped wallpaper diffusion + lush curved perimeter meniscus
        float lod_frost = mix(2.2, 3.1, 0.45 + 0.55 * op_t);
        vec3 B_frost = sample_wp_frost(top_px, 14.0 * ppp, lod_frost);
        if (edge_t > 0.01 && refr_gate > 0.001) {
            float lod_r = mix(lod_frost, 0.25, pow(max(edge_t, 1e-4), 1.15));
            vec3 C_refr = vec3(
                fetch_wp_lin(top_px + g * s_r + tang * (tang_pull - t_disp), lod_r).r,
                fetch_wp_lin(top_px + g * s_g + tang *  tang_pull,           lod_r).g,
                fetch_wp_lin(top_px + g * s_b + tang * (tang_pull + t_disp), lod_r).b
            );
            col_lin = mix(B_frost, C_refr, 0.78 * smoothstep(0.0, 0.82, edge_t));
        } else {
            col_lin = B_frost;
        }
    } else {
        // Live local framebuffer frost + liquid refraction for floating pills, menus & modals
        vec3 B_frost = sample_fb_frost(top_px, 7.5 * ppp);
        if (edge_t > 0.01 && refr_gate > 0.001) {
            vec3 C_refr = vec3(
                fetch_fb_lin(top_px + g * s_r + tang * (tang_pull - t_disp)).r,
                fetch_fb_lin(top_px + g * s_g + tang *  tang_pull).g,
                fetch_fb_lin(top_px + g * s_b + tang * (tang_pull + t_disp)).b
            );
            col_lin = mix(B_frost, C_refr, 0.76 * smoothstep(0.0, 0.85, edge_t));
        } else {
            col_lin = B_frost;
        }
        // Whisper-light ambient wallpaper harmony (0.025) so overlays over opaque panes never bleed blue waves
        if (u_wp_params.z > 0.5 && refr_gate > 0.001) {
            vec3 wp_amb = fetch_wp_lin(top_px, min(4.5, u_wp_params.y));
            col_lin = mix(col_lin, wp_amb, 0.025 * refr_gate);
        }
    }

    // 6. Linear-space vibrancy + macOS Tahoe smoked dark-crystal discipline + perceptually uniform 20%..100% ramp!
    float lum_raw  = luma_lin(col_lin);
    float max_chan = max(col_lin.r, max(col_lin.g, col_lin.b));
    float dark_bg  = 1.0 - smoothstep(0.008, 0.045, max_chan);
    float high_key = smoothstep(0.42, 0.92, lum_raw);

    float sat = mix(1.30, 1.24, is_dark) + 0.08 * edge_t * refr_gate;
    col_lin = max(mix(vec3(lum_raw), col_lin, sat), vec3(0.0));

    float lum_sat = luma_lin(col_lin);
    // Dark-mode smoked obsidian absorption: keeps vivid wallpaper hue (deep sapphire/indigo/emerald)
    // while clamping bright neon/cyan/white wallpaper luminance into rich readable Tahoe Dark glass!
    float dark_knee = use_wp ? 3.4 : 2.1;
    vec3 col_dark_adapted = col_lin * (1.0 / (1.0 + lum_sat * dark_knee));
    float bright_scrim = use_wp ? clamp((lum_sat - 0.14) * 0.95, 0.0, 0.42) : 0.0;
    col_dark_adapted *= (1.0 - bright_scrim);

    vec3 col_light_adapted = mix(col_lin, pow(clamp(col_lin, vec3(0.0), vec3(1.0)), vec3(0.80)), 0.35);
    col_lin = mix(col_light_adapted, col_dark_adapted, is_dark);

    // Perceptually uniform smoked-crystal opacity ramp reaching true 100% solid at opacity == 1.0!
    vec3 tint_lin = to_linear(u_tint_rgb);
    vec3 infused_tint = mix(tint_lin, mix(tint_lin, col_lin, 0.14), (1.0 - op_t) * refr_gate);
    float min_tint = mix(0.24, 0.32, is_dark);
    float tint_mix = mix(min_tint, 1.00, pow(max(op_t, 1e-4), 0.85));
    float bevel_clarity = mix(1.0 - 0.16 * edge_t * (1.0 - op_t), 1.0, solid_gate);
    col_lin = mix(col_lin, infused_tint, saturate(tint_mix * bevel_clarity));

    // 3D curved meniscus depth + whisper skylight ONLY on pitch-black backdrops
    col_lin *= mix(0.97, 1.025, h_norm);
    col_lin += vec3(0.006, 0.0075, 0.010) * dark_bg * (0.4 + 0.6 * h_norm) * refr_gate * (1.0 - op_t * 0.6);

    // Razor-thin silhouette hairline on high-key bright backdrops so light glass stays crisp
    col_lin *= 1.0 - edge_hair * (0.03 + 0.14 * high_key);

    // 7. NyanWM v4.1 Corner-Concentrated Dual-Pole Anisotropic Fresnel Catchlights + Caustics
    vec2 L_dir   = normalize(vec2(-0.50, -0.866));
    float dot_L  = dot(g, L_dir);
    float facing = saturate(dot_L);
    float opp    = saturate(-dot_L);

    float caustic_src = smoothstep(0.05, 0.65, max_chan);
    float caustic = (4.0 * edge_t * (1.0 - edge_t))
                  * (0.04 + 0.20 * pow(max(facing, 1e-4), 1.5)
                   + 0.18 * pow(max(opp, 1e-4), 1.9) * (0.25 + 0.75 * corner_glint))
                  * (0.35 + 0.65 * caustic_src);
    vec3 caustic_tint = mix(vec3(1.0), col_lin / max(luma_lin(col_lin), 0.12), 0.50);
    col_lin += caustic_tint * caustic * mix(0.035, 0.05, is_dark) * refr_gate * (1.0 - op_t * 0.50);

    float fres = 0.04 + 0.96 * pow(max(1.0 - N.z, 1e-4), 5.0);
    vec3 H1 = normalize(vec3(-0.44, -0.76, 0.68) + vec3(0.0, 0.0, 1.0));
    vec3 H2 = normalize(vec3( 0.44,  0.76, 0.74) + vec3(0.0, 0.0, 1.0));
    // Razor-crisp outer-lip specular glint (~1.2-1.4px crystalline corner catchlight, zero soft bloom)
    float lip_mask  = pow(edge_t, 4.5);
    float spec_dome = (pow(max(dot(N, H1), 1e-4), 76.0) * (0.12 + 0.18 * corner_glint)
                     + pow(max(dot(N, H2), 1e-4), 68.0) * (0.04 + 0.14 * corner_glint))
                    * lip_mask;

    float pole_out = 0.06
                   + 0.36 * pow(max(facing, 1e-4), 1.60)
                   + 0.48 * corner_glint * pow(max(facing, 1e-4), 1.15)
                   + 0.05 * pow(max(opp, 1e-4), 2.0)
                   + 0.38 * corner_glint * pow(max(opp, 1e-4), 1.65);

    float pole_in = (0.025 + 0.14 * pow(max(opp, 1e-4), 1.70) * (0.25 + 0.75 * corner_glint)
                   + 0.08 * pow(max(facing, 1e-4), 1.70) * (0.30 + 0.70 * corner_glint))
                  * 0.42;

    float spec_scale = mix(0.90, 0.68, is_dark) * mix(1.0, 0.48, op_t);
    float spec_tot = (spec_dome * 0.14
                    + rim_out * pole_out * (0.64 + 0.34 * fres)
                    + rim_in  * pole_in  * (0.20 + 0.18 * fres)) * spec_scale;

    // 8. Soft roll-off highlight compositing + exact premultiplied glass-over-shadow output!
    vec3 hl_col = vec3(0.98, 0.99, 1.00) * spec_tot;
    vec3 final_lin = col_lin + hl_col * (1.0 - col_lin * 0.28);
    final_lin = final_lin / (vec3(1.0) + max(final_lin - vec3(0.92), vec3(0.0)) * 0.35);

    vec3 out_srgb = to_srgb(final_lin);
    float out_a   = saturate(cov + sh_a * (1.0 - cov));
    frag_color    = vec4(out_srgb * cov, out_a);
}
"#;

struct FrameGlassState {
    geom: WindowMonitorGeometry,
    pending_wp: Option<Arc<DecodedWallpaper>>,
}

impl Default for FrameGlassState {
    fn default() -> Self {
        Self {
            geom: WindowMonitorGeometry::default(),
            pending_wp: None,
        }
    }
}

struct GpuLiquidGlass {
    program: glow::Program,
    vao: glow::VertexArray,
    backdrop_tex: glow::Texture,
    tex_w: i32,
    tex_h: i32,
    wallpaper_tex: glow::Texture,
    wp_aspect: f32,
    wp_max_lod: f32,
    has_wallpaper: bool,
    u_backdrop: Option<glow::UniformLocation>,
    u_wallpaper: Option<glow::UniformLocation>,
    u_fb_size: Option<glow::UniformLocation>,
    u_rect_min: Option<glow::UniformLocation>,
    u_rect_size: Option<glow::UniformLocation>,
    u_copy_origin: Option<glow::UniformLocation>,
    u_copy_size: Option<glow::UniformLocation>,
    u_tex_size: Option<glow::UniformLocation>,
    u_win_origin: Option<glow::UniformLocation>,
    u_mon_rect: Option<glow::UniformLocation>,
    u_wp_params: Option<glow::UniformLocation>,
    u_tint_rgb: Option<glow::UniformLocation>,
    u_style: Option<glow::UniformLocation>,
    u_optics: Option<glow::UniformLocation>,
}

thread_local! {
    static FRAME_STATE: RefCell<FrameGlassState> = RefCell::new(FrameGlassState::default());
    static GPU_GLASS: RefCell<Option<Result<GpuLiquidGlass, ()>>> = const { RefCell::new(None) };
}

/// Updates the window client origin and monitor desktop rect once per frame (in physical pixels).
pub fn set_frame_geometry(geom: WindowMonitorGeometry) {
    FRAME_STATE.with(|s| {
        s.borrow_mut().geom = geom;
    });
}

/// Queues a decoded desktop wallpaper for hardware-mipmapped GL texture upload on the next draw.
pub fn set_wallpaper(wp: Arc<DecodedWallpaper>) {
    FRAME_STATE.with(|s| {
        s.borrow_mut().pending_wp = Some(wp);
    });
}

fn compile_shader(gl: &glow::Context, ty: u32, src: &str) -> Result<glow::Shader, ()> {
    unsafe {
        let sh = gl.create_shader(ty).map_err(|_| ())?;
        gl.shader_source(sh, src);
        gl.compile_shader(sh);
        if !gl.get_shader_compile_status(sh) {
            let log = gl.get_shader_info_log(sh);
            eprintln!("[LiquidGlassGL] shader compile error: {}", log);
            gl.delete_shader(sh);
            return Err(());
        }
        Ok(sh)
    }
}

fn init_gpu(gl: &glow::Context) -> Result<GpuLiquidGlass, ()> {
    unsafe {
        let vs = compile_shader(gl, glow::VERTEX_SHADER, VERT_SRC)?;
        let fs = match compile_shader(gl, glow::FRAGMENT_SHADER, FRAG_SRC) {
            Ok(s) => s,
            Err(_) => {
                gl.delete_shader(vs);
                return Err(());
            }
        };
        let program = gl.create_program().map_err(|_| ())?;
        gl.attach_shader(program, vs);
        gl.attach_shader(program, fs);
        gl.link_program(program);
        let linked = gl.get_program_link_status(program);
        gl.detach_shader(program, vs);
        gl.detach_shader(program, fs);
        gl.delete_shader(vs);
        gl.delete_shader(fs);
        if !linked {
            let log = gl.get_program_info_log(program);
            eprintln!("[LiquidGlassGL] program link error: {}", log);
            gl.delete_program(program);
            return Err(());
        }

        let vao = gl.create_vertex_array().map_err(|_| ())?;

        let backdrop_tex = gl.create_texture().map_err(|_| ())?;
        gl.bind_texture(glow::TEXTURE_2D, Some(backdrop_tex));
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);

        let wallpaper_tex = gl.create_texture().map_err(|_| ())?;
        gl.bind_texture(glow::TEXTURE_2D, Some(wallpaper_tex));
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MIN_FILTER,
            glow::LINEAR_MIPMAP_LINEAR as i32,
        );
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
        gl.bind_texture(glow::TEXTURE_2D, None);

        let u_backdrop = gl.get_uniform_location(program, "u_backdrop");
        let u_wallpaper = gl.get_uniform_location(program, "u_wallpaper");
        let u_fb_size = gl.get_uniform_location(program, "u_fb_size");
        let u_rect_min = gl.get_uniform_location(program, "u_rect_min");
        let u_rect_size = gl.get_uniform_location(program, "u_rect_size");
        let u_copy_origin = gl.get_uniform_location(program, "u_copy_origin");
        let u_copy_size = gl.get_uniform_location(program, "u_copy_size");
        let u_tex_size = gl.get_uniform_location(program, "u_tex_size");
        let u_win_origin = gl.get_uniform_location(program, "u_win_origin");
        let u_mon_rect = gl.get_uniform_location(program, "u_mon_rect");
        let u_wp_params = gl.get_uniform_location(program, "u_wp_params");
        let u_tint_rgb = gl.get_uniform_location(program, "u_tint_rgb");
        let u_style = gl.get_uniform_location(program, "u_style");
        let u_optics = gl.get_uniform_location(program, "u_optics");

        Ok(GpuLiquidGlass {
            program,
            vao,
            backdrop_tex,
            tex_w: 0,
            tex_h: 0,
            wallpaper_tex,
            wp_aspect: 16.0 / 9.0,
            wp_max_lod: 0.0,
            has_wallpaper: false,
            u_backdrop,
            u_wallpaper,
            u_fb_size,
            u_rect_min,
            u_rect_size,
            u_copy_origin,
            u_copy_size,
            u_tex_size,
            u_win_origin,
            u_mon_rect,
            u_wp_params,
            u_tint_rgb,
            u_style,
            u_optics,
        })
    }
}

/// Computes `(sc_x, sc_y, sc_w, sc_h)` by intersecting egui's clip rect with the callback viewport.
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

/// Builds a GPU-accelerated Apple Liquid Glass v4.1 callback `Shape` over `rect`.
/// Returns `None` when `rect` is degenerate.
pub fn make_gpu_liquid_glass_shape(rect: Rect, params: GlassDrawParams) -> Option<egui::Shape> {
    if !rect.is_positive() || rect.width() < 4.0 || rect.height() < 4.0 {
        return None;
    }

    let shadow_expand = if params.elevated { 18.0 } else { 1.5 };
    let paint_rect = rect.expand(shadow_expand);

    let cb = CallbackFn::new(move |info, painter| {
        let gl = painter.gl();
        let ppp = info.pixels_per_point;
        if !ppp.is_finite() || ppp <= 0.05 {
            return;
        }
        let fb_w = info.screen_size_px[0] as i32;
        let fb_h = info.screen_size_px[1] as i32;
        if fb_w <= 0 || fb_h <= 0 {
            return;
        }

        let (geom, pending_wp) = FRAME_STATE.with(|s| {
            let mut st = s.borrow_mut();
            (st.geom, st.pending_wp.take())
        });

        let vp = info.viewport_in_pixels();
        let clip = info.clip_rect_in_pixels();
        let (sc_x, sc_y, sc_w, sc_h) = intersect_scissor(
            vp.left_px,
            vp.from_bottom_px,
            vp.width_px,
            vp.height_px,
            clip.left_px,
            clip.from_bottom_px,
            clip.width_px,
            clip.height_px,
        );
        if sc_w <= 0 || sc_h <= 0 {
            return;
        }

        let rect_min_x = rect.min.x * ppp;
        let rect_min_y = rect.min.y * ppp;
        let rect_w = rect.width() * ppp;
        let rect_h = rect.height() * ppp;
        let radius_px = params.radius * ppp;

        let margin = (22.0 * ppp).ceil().max(10.0) as i32;
        let copy_x0 = (rect_min_x.floor() as i32 - margin).clamp(0, fb_w);
        let copy_x1 = ((rect_min_x + rect_w).ceil() as i32 + margin).clamp(0, fb_w);
        let top_y0 = (rect_min_y.floor() as i32 - margin).clamp(0, fb_h);
        let top_y1 = ((rect_min_y + rect_h).ceil() as i32 + margin).clamp(0, fb_h);
        let copy_y0 = (fb_h - top_y1).clamp(0, fb_h);
        let copy_y1 = (fb_h - top_y0).clamp(0, fb_h);
        let copy_w = (copy_x1 - copy_x0).max(1);
        let copy_h = (copy_y1 - copy_y0).max(1);

        GPU_GLASS.with(|cell| {
            let mut slot = cell.borrow_mut();
            let state = slot.get_or_insert_with(|| init_gpu(gl));
            let Ok(g) = state.as_mut() else {
                return;
            };

            unsafe {
                // Upload newly decoded desktop wallpaper once onto TEXTURE1 with hardware mipmaps.
                if let Some(wp) = pending_wp {
                    if wp.width > 0 && wp.height > 0 && wp.rgba.len() == (wp.width * wp.height * 4) as usize {
                        gl.active_texture(glow::TEXTURE1);
                        gl.bind_texture(glow::TEXTURE_2D, Some(g.wallpaper_tex));
                        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
                        gl.tex_image_2d(
                            glow::TEXTURE_2D,
                            0,
                            glow::RGBA8 as i32,
                            wp.width as i32,
                            wp.height as i32,
                            0,
                            glow::RGBA,
                            glow::UNSIGNED_BYTE,
                            glow::PixelUnpackData::Slice(Some(&wp.rgba)),
                        );
                        gl.generate_mipmap(glow::TEXTURE_2D);
                        g.wp_aspect = wp.width as f32 / wp.height.max(1) as f32;
                        g.wp_max_lod = ((wp.width.max(wp.height) as f32).log2().floor()).max(0.0);
                        g.has_wallpaper = true;
                    }
                }

                let use_fb = params.source == GlassBackdrop::Framebuffer || !g.has_wallpaper;

                // Only copy framebuffer when sampling live in-window pixels behind pills/modals!
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(g.backdrop_tex));
                if use_fb {
                    if copy_w > g.tex_w || copy_h > g.tex_h {
                        g.tex_w = ((g.tex_w.max(copy_w).max(1) as u32).next_power_of_two() as i32)
                            .min(4096)
                            .max(copy_w);
                        g.tex_h = ((g.tex_h.max(copy_h).max(1) as u32).next_power_of_two() as i32)
                            .min(4096)
                            .max(copy_h);
                        gl.tex_image_2d(
                            glow::TEXTURE_2D,
                            0,
                            glow::RGBA8 as i32,
                            g.tex_w,
                            g.tex_h,
                            0,
                            glow::RGBA,
                            glow::UNSIGNED_BYTE,
                            glow::PixelUnpackData::Slice(None),
                        );
                    }
                    gl.copy_tex_sub_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        0,
                        0,
                        copy_x0,
                        copy_y0,
                        copy_w,
                        copy_h,
                    );
                }

                gl.active_texture(glow::TEXTURE1);
                gl.bind_texture(glow::TEXTURE_2D, Some(g.wallpaper_tex));

                let prev_blend = gl.is_enabled(glow::BLEND);
                let prev_scissor = gl.is_enabled(glow::SCISSOR_TEST);
                let prev_depth = gl.is_enabled(glow::DEPTH_TEST);
                let prev_cull = gl.is_enabled(glow::CULL_FACE);

                gl.disable(glow::DEPTH_TEST);
                gl.disable(glow::CULL_FACE);
                gl.viewport(vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px);
                gl.enable(glow::SCISSOR_TEST);
                gl.scissor(sc_x, sc_y, sc_w, sc_h);
                gl.enable(glow::BLEND);
                gl.blend_func_separate(
                    glow::ONE,
                    glow::ONE_MINUS_SRC_ALPHA,
                    glow::ONE,
                    glow::ONE_MINUS_SRC_ALPHA,
                );

                gl.use_program(Some(g.program));
                gl.bind_vertex_array(Some(g.vao));

                gl.uniform_1_i32(g.u_backdrop.as_ref(), 0);
                gl.uniform_1_i32(g.u_wallpaper.as_ref(), 1);
                gl.uniform_2_f32(g.u_fb_size.as_ref(), fb_w as f32, fb_h as f32);
                gl.uniform_2_f32(g.u_rect_min.as_ref(), rect_min_x, rect_min_y);
                gl.uniform_2_f32(g.u_rect_size.as_ref(), rect_w, rect_h);
                gl.uniform_2_f32(g.u_copy_origin.as_ref(), copy_x0 as f32, copy_y0 as f32);
                gl.uniform_2_f32(g.u_copy_size.as_ref(), copy_w as f32, copy_h as f32);
                gl.uniform_2_f32(
                    g.u_tex_size.as_ref(),
                    g.tex_w.max(1) as f32,
                    g.tex_h.max(1) as f32,
                );
                gl.uniform_2_f32(
                    g.u_win_origin.as_ref(),
                    geom.client_origin[0],
                    geom.client_origin[1],
                );
                gl.uniform_4_f32(
                    g.u_mon_rect.as_ref(),
                    geom.monitor_rect[0],
                    geom.monitor_rect[1],
                    geom.monitor_rect[2],
                    geom.monitor_rect[3],
                );
                gl.uniform_3_f32(
                    g.u_wp_params.as_ref(),
                    g.wp_aspect,
                    g.wp_max_lod,
                    if g.has_wallpaper { 1.0 } else { 0.0 },
                );
                gl.uniform_3_f32(
                    g.u_tint_rgb.as_ref(),
                    params.tint.r() as f32 / 255.0,
                    params.tint.g() as f32 / 255.0,
                    params.tint.b() as f32 / 255.0,
                );
                gl.uniform_4_f32(
                    g.u_style.as_ref(),
                    radius_px,
                    ppp,
                    if params.is_dark { 1.0 } else { 0.0 },
                    params.opacity.clamp(0.20, 1.00),
                );
                gl.uniform_4_f32(
                    g.u_optics.as_ref(),
                    params.bezel_px,
                    params.warp_px,
                    if params.source == GlassBackdrop::Wallpaper {
                        0.0
                    } else {
                        1.0
                    },
                    if params.elevated { 1.0 } else { 0.0 },
                );

                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);

                gl.bind_vertex_array(None);
                gl.use_program(None);
                gl.active_texture(glow::TEXTURE1);
                gl.bind_texture(glow::TEXTURE_2D, None);
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, None);
                if !prev_blend {
                    gl.disable(glow::BLEND);
                }
                if !prev_scissor {
                    gl.disable(glow::SCISSOR_TEST);
                }
                if prev_depth {
                    gl.enable(glow::DEPTH_TEST);
                }
                if prev_cull {
                    gl.enable(glow::CULL_FACE);
                }
            }
        });
    });

    Some(egui::Shape::Callback(PaintCallback {
        rect: paint_rect,
        callback: Arc::new(cb),
    }))
}

/// Enqueues a GPU-accelerated Apple Liquid Glass v4.1 pass over `rect`.
pub fn paint_gpu_liquid_glass_panel(p: &Painter, rect: Rect, params: GlassDrawParams) {
    if let Some(shape) = make_gpu_liquid_glass_shape(rect, params) {
        p.add(shape);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_uses_nyanwm_v41_apple_optics() {
        assert!(FRAG_SRC.contains("APPLE_RUNUP = 1.528665"));
        assert!(FRAG_SRC.contains("sdAppleBox"));
        assert!(FRAG_SRC.contains("RGSS[4]"));
        assert!(FRAG_SRC.contains("u_wallpaper"));
        assert!(FRAG_SRC.contains("max(u_style.y, 0.25)"));
        assert!(FRAG_SRC.contains("clamp(u_style.w, 0.20, 1.00)"));
        assert!(!FRAG_SRC.contains("gl_px"), "GLSL reserves all gl_* identifiers");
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
