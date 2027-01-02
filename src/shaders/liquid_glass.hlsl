// Apple WWDC25 / macOS Tahoe Liquid Glass v4.2 HLSL Shader Model 4.0 port
// Exact 1:1 optical match of NyanWM certified optics for native Direct3D 11.

cbuffer GlassCb : register(b0) {
    float2 u_fb_size;     // physical framebuffer size (px)
    float2 u_fbo_origin;  // top-down pixel offset when rendering into offscreen cache texture
    float2 u_rect_min;    // panel top-left in physical px (top-down)
    float2 u_rect_size;   // panel size in physical px
    float2 u_copy_origin; // top-left physical px origin of copied u_backdrop sub-rect
    float2 u_copy_size;   // physical px size of copied sub-rect
    float2 u_tex_size;    // allocated backing size of u_backdrop
    float2 u_win_origin;  // desktop physical px of window client (0,0)
    float4 u_mon_rect;    // monitor desktop rect: (left, top, width, height) physical px
    float4 u_wp_params;   // (wp_aspect, wp_max_lod, has_wallpaper, lod_bias)
    float4 u_tint_rgb;    // xyz = theme surface tint in sRGB [0..1]
    float4 u_solid_rgb;   // xyz = uniform/solid backdrop color in sRGB [0..1]
    float4 u_style;       // (radius_px, ppp, is_dark, opacity [0.20..1.00])
    float4 u_optics;      // (bezel_px, warp_px, source_mode [0=wp,1=fb,2=solid], elevated [0/1])
};

Texture2D    u_backdrop  : register(t0);
Texture2D    u_wallpaper : register(t1);
SamplerState s_linear    : register(s0);
SamplerState s_wp        : register(s1);

static const float APPLE_RUNUP = 1.528665;

float4 vs_main(uint id : SV_VertexID) : SV_Position {
    float2 pos = float2(
        ((id & 1u) == 0u) ? -1.0 : 1.0,
        ((id & 2u) == 0u) ? -1.0 : 1.0
    );
    return float4(pos, 0.0, 1.0);
}

float3 to_linear(float3 c) {
    return pow(max(c, 1e-6), 2.2);
}

float3 to_srgb(float3 c) {
    return pow(max(saturate(c), 1e-6), 1.0 / 2.2);
}

float luma_lin(float3 c) {
    return dot(c, float3(0.2126, 0.7152, 0.0722));
}

// ---------------------------------------------------------------------------
// Exact Apple kCACornerCurveContinuous SDF (1:1 port of NyanWM v4.2)
// Auto-blends smoothly into an exact stadium capsule as r -> min(h.x, h.y)
// ---------------------------------------------------------------------------

float2 cubic_closest(float2 p, float2 c0, float2 c1, float2 c2, float2 c3, float tmax, float t0) {
    float t = clamp(t0, 0.0, tmax);
    [unroll]
    for (int i = 0; i < 3; ++i) {
        float2 b  = c0 + t * (c1 + t * (c2 + t * c3));
        float2 d1 = c1 + t * (2.0 * c2 + t * (3.0 * c3));
        float2 d2 = 2.0 * c2 + t * (6.0 * c3);
        float2 diff = b - p;
        float d1sq = dot(d1, d1);
        float fp = max(d1sq + dot(diff, d2), 0.25 * d1sq + 1e-4);
        t = clamp(t - dot(diff, d1) / fp, 0.0, tmax);
    }
    float2 b  = c0 + t * (c1 + t * (c2 + t * c3));
    float2 d1 = c1 + t * (2.0 * c2 + t * (3.0 * c3));
    float2 v  = p - b;
    return float2(dot(v, v), dot(v, float2(-d1.y, d1.x)));
}

float sd_rounded_box(float2 p, float2 h, float r) {
    float r_eff = min(r, min(h.x, h.y));
    float2 q = abs(p) - h + r_eff;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r_eff;
}

float sdAppleBox(float2 p, float2 h, float r) {
    float r_eff = min(r, min(h.x, h.y) / APPLE_RUNUP);
    if (r_eff <= 0.5) {
        float2 q = abs(p) - h;
        return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0);
    }
    float2 ins = h - abs(p);
    float limit = APPLE_RUNUP * r_eff;
    if (ins.x >= limit || ins.y >= limit) {
        return max(-ins.x, -ins.y);
    }
    float inv_r = 1.0 / r_eff;
    float u = max(ins.x, ins.y) * inv_r;
    float v = min(ins.x, ins.y) * inv_r;
    float2 uv = float2(u, v);

    float t0 = saturate((1.5286650 - u) * 1.1146145);
    float2 r0 = cubic_closest(
        uv,
        float2( 1.5286650, 0.0),
        float2(-1.3205160, 0.0),
        float2( 0.6602577, 0.0),
        float2(-0.2369129, 0.07491139),
        1.0,
        t0
    );

    float t1 = clamp((0.6314938 - u) * 1.4706449, 0.0, 0.5);
    float2 r1 = cubic_closest(
        uv,
        float2( 0.63149380,  0.07491139),
        float2(-0.77601000,  0.28244451),
        float2( 0.16471728,  0.32884821),
        float2( 0.05471031, -0.05471031),
        0.5,
        t1
    );

    float2 best = (r0.x <= r1.x) ? r0 : r1;
    float sgn = (best.y >= 0.0) ? 1.0 : -1.0;
    return sgn * sqrt(max(best.x, 0.0)) * r_eff;
}

float sd_shape(float2 p, float2 h, float r) {
    if (r <= 0.5) return sd_rounded_box(p, h, 0.0);
    float m = min(h.x, h.y);
    if (r >= m * 0.92) return sd_rounded_box(p, h, r);
    float cap_t = smoothstep(m / APPLE_RUNUP, m * 0.92, r);
    if (cap_t <= 0.001) return sdAppleBox(p, h, r);
    if (cap_t >= 0.999) return sd_rounded_box(p, h, r);
    return lerp(sdAppleBox(p, h, r), sd_rounded_box(p, h, r), cap_t);
}

// ---------------------------------------------------------------------------
// Unified Top-Down Physical-Pixel Backdrop Samplers (NO Y-flip in D3D11!)
// ---------------------------------------------------------------------------

float2 top_px_to_wp_uv(float2 p_top) {
    float2 mon_uv = (u_win_origin + p_top - u_mon_rect.xy) / max(u_mon_rect.zw, 1.0);
    float mon_aspect = u_mon_rect.z / max(u_mon_rect.w, 1.0);
    float wp_aspect  = max(u_wp_params.x, 0.01);
    float2 scale = (wp_aspect > mon_aspect)
        ? float2(mon_aspect / wp_aspect, 1.0)
        : float2(1.0, wp_aspect / mon_aspect);
    float2 uv = (mon_uv - 0.5) * scale + 0.5;
    return clamp(uv, 0.001, 0.999);
}

float2 top_px_to_fb_uv(float2 p_top) {
    float2 local = clamp(p_top - u_copy_origin, 0.5, max(u_copy_size - 0.5, 0.5));
    return local / max(u_tex_size, 1.0);
}

float3 fetch_wp_lin(float2 p_top, float lod) {
    // u_wallpaper SRV is DXGI_FORMAT_R8G8B8A8_UNORM_SRGB -> hardware returns linear RGB directly.
    return u_wallpaper.SampleLevel(s_wp, top_px_to_wp_uv(p_top), min(lod, u_wp_params.y)).rgb;
}

float3 fetch_fb_lin(float2 p_top) {
    return to_linear(u_backdrop.SampleLevel(s_linear, top_px_to_fb_uv(p_top), 0.0).rgb);
}

float3 sample_wp_frost(float2 p_top, float rad_px, float lod) {
    float r1 = rad_px * 0.52;
    float r2 = rad_px;
    float3 acc = fetch_wp_lin(p_top, lod) * 0.22;
    acc += fetch_wp_lin(p_top + float2( r1,  r1), lod) * 0.115;
    acc += fetch_wp_lin(p_top + float2(-r1,  r1), lod) * 0.115;
    acc += fetch_wp_lin(p_top + float2( r1, -r1), lod) * 0.115;
    acc += fetch_wp_lin(p_top + float2(-r1, -r1), lod) * 0.115;
    acc += fetch_wp_lin(p_top + float2( r2, 0.0), lod) * 0.08;
    acc += fetch_wp_lin(p_top + float2(-r2, 0.0), lod) * 0.08;
    acc += fetch_wp_lin(p_top + float2(0.0,  r2), lod) * 0.08;
    acc += fetch_wp_lin(p_top + float2(0.0, -r2), lod) * 0.08;
    return acc;
}

float3 sample_fb_frost(float2 p_top, float rad_px) {
    float r1 = rad_px * 0.45;
    float r2 = rad_px;
    static const float C60 = 0.5;
    static const float S60 = 0.8660254;
    float3 acc = fetch_fb_lin(p_top) * 0.16;
    acc += fetch_fb_lin(p_top + float2( r1,      0.0))      * 0.08;
    acc += fetch_fb_lin(p_top + float2(-r1,      0.0))      * 0.08;
    acc += fetch_fb_lin(p_top + float2( r1*C60,  r1*S60))   * 0.08;
    acc += fetch_fb_lin(p_top + float2(-r1*C60,  r1*S60))   * 0.08;
    acc += fetch_fb_lin(p_top + float2( r1*C60, -r1*S60))   * 0.08;
    acc += fetch_fb_lin(p_top + float2(-r1*C60, -r1*S60))   * 0.08;
    acc += fetch_fb_lin(p_top + float2( 0.0,      r2))      * 0.06;
    acc += fetch_fb_lin(p_top + float2( 0.0,     -r2))      * 0.06;
    acc += fetch_fb_lin(p_top + float2( r2*S60,   r2*C60))  * 0.06;
    acc += fetch_fb_lin(p_top + float2(-r2*S60,   r2*C60))  * 0.06;
    acc += fetch_fb_lin(p_top + float2( r2*S60,  -r2*C60))  * 0.06;
    acc += fetch_fb_lin(p_top + float2(-r2*S60,  -r2*C60))  * 0.06;
    return acc;
}

float4 ps_main(float4 sv_pos : SV_Position) : SV_Target {
    float r_px     = u_style.x;
    float ppp      = max(u_style.y, 0.25);
    float is_dark  = u_style.z;
    float opacity  = clamp(u_style.w, 0.20, 1.00);
    float bezel_w  = u_optics.x * ppp;
    float warp_px  = u_optics.y * ppp;
    bool  is_solid = (u_optics.z > 1.5);
    bool  use_wp   = !is_solid && (u_optics.z < 0.5) && (u_wp_params.z > 0.5);
    float elevated = u_optics.w;

    float2 top_px  = sv_pos.xy + u_fbo_origin;
    float2 half_sz = max(u_rect_size * 0.5, 1.0);
    float2 center  = u_rect_min + half_sz;
    float2 lp      = top_px - center;
    float  r       = clamp(r_px, 0.0, min(half_sz.x, half_sz.y));

    float d = sd_shape(lp, half_sz, r);
    float sh_reach = (elevated > 0.5) ? max(15.0 * ppp, 8.0) : 0.0;
    if (d > sh_reach + 1.5) {
        discard;
    }

    // 1. Single-pass directional ambient + contact drop shadow strictly outside d > 0.
    float sh_a = 0.0;
    if (elevated > 0.5 && d > -0.75) {
        float sh_dy = 3.5 * ppp;
        float ds = sd_shape(lp - float2(0.0, sh_dy), half_sz, r);
        float t_sh = saturate(1.0 - max(ds, 0.0) / max(sh_reach, 1.0));
        float contact = saturate(1.0 - max(d, 0.0) / max(3.2 * ppp, 2.0));
        float base_sh = lerp(0.14, 0.34, is_dark);
        sh_a = (t_sh * t_sh * t_sh * 0.78 + contact * contact * 0.22) * base_sh;
        sh_a *= saturate(d + 0.75);
    }

    // Fast exterior shadow early-exit (zero coverage beyond d > 1.5 -> skip 4x RGSS & glass body).
    if (d > 1.5) {
        if (sh_a <= 0.001) discard;
        return float4(0.0, 0.0, 0.0, sh_a);
    }

    float bw_eff = min(bezel_w, min(half_sz.x, half_sz.y) * 0.48);
    float d_in   = max(-d, 0.0);
    bool deep_interior = (d < -max(bw_eff, 4.5 * ppp));

    float cov = 1.0;
    float rim_out = 0.0;
    float rim_in  = 0.0;
    float edge_hair = 0.0;
    float2 g = float2(0.0, -1.0);
    float2 tang = float2(1.0, 0.0);
    float edge_t = 0.0;
    float h_norm = 1.0;
    float3 N = float3(0.0, 0.0, 1.0);
    float corner_glint = 0.0;

    if (!deep_interior) {
        // 2. 4x RGSS supersampling for butter-smooth Apple squircle silhouette + razor ~1.2px Fresnel rims.
        float rim_w_out = max(0.42 * ppp, 0.38);
        float peak_out  = max(0.46 * ppp, 0.42);
        float rim_w_in  = max(0.52 * ppp, 0.46);
        float peak_in   = max(1.05 * ppp, 0.92);

        static const float2 RGSS[4] = {
            float2(-0.125, -0.375),
            float2( 0.375, -0.125),
            float2(-0.375,  0.125),
            float2( 0.125,  0.375)
        };
        cov = 0.0;
        [unroll]
        for (int s = 0; s < 4; ++s) {
            float ds_i = sd_shape(lp + RGSS[s], half_sz, r);
            float c_i = saturate(0.5 - ds_i);
            cov += c_i;
            float d_in_i = max(-ds_i, 0.0);
            float ro = (d_in_i - peak_out) / rim_w_out;
            float ri = (d_in_i - peak_in)  / rim_w_in;
            rim_out   += exp(-(ro * ro)) * c_i;
            rim_in    += exp(-(ri * ri)) * c_i;
            edge_hair += exp(-d_in_i * (3.2 / max(ppp, 0.5))) * c_i;
        }
        cov *= 0.25;
        if (cov <= 0.001) {
            if (sh_a <= 0.001) discard;
            return float4(0.0, 0.0, 0.0, sh_a);
        }
        float inv_cov = 1.0 / max(cov * 4.0, 1e-4);
        rim_out   *= inv_cov;
        rim_in    *= inv_cov;
        edge_hair *= inv_cov;

        // 3. Perfectly symmetric centered unit outward normal g & tangent tang.
        float e = 0.5;
        g = float2(
            sd_shape(lp + float2(e, 0.0), half_sz, r) - sd_shape(lp - float2(e, 0.0), half_sz, r),
            sd_shape(lp + float2(0.0, e), half_sz, r) - sd_shape(lp - float2(0.0, e), half_sz, r)
        );
        g /= max(length(g), 1e-4);
        tang = float2(-g.y, g.x);

        // 4. C1-continuous quarter-ellipse convex meniscus along the outer bevel.
        edge_t = saturate(1.0 - d_in / max(bw_eff, 1.0));
        h_norm = sqrt(saturate(1.0 - edge_t * edge_t));
        float slope = clamp((edge_t / max(h_norm, 0.24)) * 0.76, 0.0, 2.8);
        N = normalize(float3(slope * g, 1.0));
        corner_glint = saturate(abs(g.x * g.y) * 2.0);
    }

    // 5. Dual-source backdrop frost + curved meniscus Snell refraction & RGB dispersion.
    float op_t       = saturate((opacity - 0.20) / 0.80);
    float solid_gate = (opacity >= 0.995) ? 1.0 : smoothstep(0.92, 1.00, opacity);
    float refr_gate  = 1.0 - solid_gate;
    float bend = edge_t * edge_t * (0.35 + 0.65 * edge_t);
    float reach_g = warp_px * bend * refr_gate;
    float disp_amt = (use_wp ? 0.28 : 0.22) * sin(edge_t * 3.14159265) * refr_gate;
    float s_r = reach_g * (1.0 - disp_amt);
    float s_g = reach_g;
    float s_b = reach_g * (1.0 + disp_amt);
    float tang_pull = bend * (1.8 * ppp) * (g.x * g.y * 2.0) * refr_gate;
    float t_disp    = (s_b - s_r) * (0.35 + 0.65 * corner_glint);

    float3 col_lin;
    if (solid_gate >= 0.999) {
        col_lin = to_linear(u_tint_rgb.xyz);
    } else if (is_solid) {
        col_lin = to_linear(u_solid_rgb.xyz);
        if (u_wp_params.z > 0.5 && refr_gate > 0.001) {
            float3 wp_amb = fetch_wp_lin(top_px, min(4.5, u_wp_params.y));
            col_lin = lerp(col_lin, wp_amb, 0.025 * refr_gate);
        }
    } else if (use_wp) {
        float lod_frost = max(lerp(2.2, 3.1, 0.45 + 0.55 * op_t) + u_wp_params.w, 0.0);
        float3 B_frost = sample_wp_frost(top_px, 14.0 * ppp, lod_frost);
        if (edge_t > 0.01 && refr_gate > 0.001) {
            float lod_r = lerp(lod_frost, 0.25, pow(max(edge_t, 1e-4), 1.15));
            float3 C_refr = float3(
                fetch_wp_lin(top_px + g * s_r + tang * (tang_pull - t_disp), lod_r).r,
                fetch_wp_lin(top_px + g * s_g + tang *  tang_pull,           lod_r).g,
                fetch_wp_lin(top_px + g * s_b + tang * (tang_pull + t_disp), lod_r).b
            );
            col_lin = lerp(B_frost, C_refr, 0.78 * smoothstep(0.0, 0.82, edge_t));
        } else {
            col_lin = B_frost;
        }
    } else {
        float3 B_frost = sample_fb_frost(top_px, 7.5 * ppp);
        if (edge_t > 0.01 && refr_gate > 0.001) {
            float3 C_refr = float3(
                fetch_fb_lin(top_px + g * s_r + tang * (tang_pull - t_disp)).r,
                fetch_fb_lin(top_px + g * s_g + tang *  tang_pull).g,
                fetch_fb_lin(top_px + g * s_b + tang * (tang_pull + t_disp)).b
            );
            col_lin = lerp(B_frost, C_refr, 0.76 * smoothstep(0.0, 0.85, edge_t));
        } else {
            col_lin = B_frost;
        }
        if (u_wp_params.z > 0.5 && refr_gate > 0.001) {
            float3 wp_amb = fetch_wp_lin(top_px, min(4.5, u_wp_params.y));
            col_lin = lerp(col_lin, wp_amb, 0.025 * refr_gate);
        }
    }

    // 6. Linear-space vibrancy + macOS Tahoe smoked dark-crystal discipline + 20%..100% ramp.
    float lum_raw  = luma_lin(col_lin);
    float max_chan = max(col_lin.r, max(col_lin.g, col_lin.b));
    float dark_bg  = 1.0 - smoothstep(0.008, 0.045, max_chan);
    float high_key = smoothstep(0.42, 0.92, lum_raw);

    float sat = lerp(1.30, 1.24, is_dark) + 0.08 * edge_t * refr_gate;
    col_lin = max(lerp(float3(lum_raw, lum_raw, lum_raw), col_lin, sat), 0.0);

    float lum_sat = luma_lin(col_lin);
    float dark_knee = use_wp ? 3.4 : 2.1;
    float3 col_dark_adapted = col_lin * (1.0 / (1.0 + lum_sat * dark_knee));
    float bright_scrim = use_wp ? clamp((lum_sat - 0.14) * 0.95, 0.0, 0.42) : 0.0;
    col_dark_adapted *= (1.0 - bright_scrim);

    float3 col_light_adapted = lerp(col_lin, pow(max(saturate(col_lin), 1e-6), 0.80), 0.35);
    col_lin = lerp(col_light_adapted, col_dark_adapted, is_dark);

    float3 tint_lin = to_linear(u_tint_rgb.xyz);
    float3 infused_tint = lerp(tint_lin, lerp(tint_lin, col_lin, 0.14), (1.0 - op_t) * refr_gate);
    float min_tint = lerp(0.24, 0.32, is_dark);
    float tint_mix = lerp(min_tint, 1.00, pow(max(op_t, 1e-4), 0.85));
    float bevel_clarity = lerp(1.0 - 0.16 * edge_t * (1.0 - op_t), 1.0, solid_gate);
    col_lin = lerp(col_lin, infused_tint, saturate(tint_mix * bevel_clarity));

    col_lin *= lerp(0.97, 1.025, h_norm);
    col_lin += float3(0.006, 0.0075, 0.010) * dark_bg * (0.4 + 0.6 * h_norm) * refr_gate * (1.0 - op_t * 0.6);

    col_lin *= 1.0 - edge_hair * (0.03 + 0.14 * high_key);

    // 7. NyanWM v4.2 Corner-Concentrated Dual-Pole Anisotropic Fresnel Catchlights + Caustics.
    float spec_tot = 0.0;
    if (!deep_interior) {
        float2 L_dir  = normalize(float2(-0.50, -0.866));
        float  dot_L  = dot(g, L_dir);
        float  facing = saturate(dot_L);
        float  opp    = saturate(-dot_L);

        float caustic_src = smoothstep(0.05, 0.65, max_chan);
        float caustic = (4.0 * edge_t * (1.0 - edge_t))
                      * (0.04 + 0.20 * pow(max(facing, 1e-4), 1.5)
                       + 0.18 * pow(max(opp, 1e-4), 1.9) * (0.25 + 0.75 * corner_glint))
                      * (0.35 + 0.65 * caustic_src);
        float3 caustic_tint = lerp(float3(1.0, 1.0, 1.0), col_lin / max(luma_lin(col_lin), 0.12), 0.50);
        col_lin += caustic_tint * caustic * lerp(0.035, 0.05, is_dark) * refr_gate * (1.0 - op_t * 0.50);

        float fres = 0.04 + 0.96 * pow(max(1.0 - N.z, 1e-4), 5.0);
        float3 H1 = normalize(float3(-0.44, -0.76, 0.68) + float3(0.0, 0.0, 1.0));
        float3 H2 = normalize(float3( 0.44,  0.76, 0.74) + float3(0.0, 0.0, 1.0));
        float lip_mask  = pow(max(edge_t, 1e-4), 4.5);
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

        float spec_scale = lerp(0.90, 0.68, is_dark) * lerp(1.0, 0.48, op_t);
        spec_tot = (spec_dome * 0.14
                  + rim_out * pole_out * (0.64 + 0.34 * fres)
                  + rim_in  * pole_in  * (0.20 + 0.18 * fres)) * spec_scale;
    }

    // 8. Soft roll-off highlight compositing + exact premultiplied glass-over-shadow output.
    float3 hl_col = float3(0.98, 0.99, 1.00) * spec_tot;
    float3 final_lin = col_lin + hl_col * (1.0 - col_lin * 0.28);
    final_lin = final_lin / (1.0 + max(final_lin - 0.92, 0.0) * 0.35);

    float3 out_srgb = to_srgb(final_lin);
    float  out_a    = saturate(cov + sh_a * (1.0 - cov));
    return float4(out_srgb * cov, out_a);
}
