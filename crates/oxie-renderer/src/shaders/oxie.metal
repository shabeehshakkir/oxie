#include <metal_stdlib>
using namespace metal;

struct ViewportUniforms {
    float2 viewport_size;
    float2 pad;
};

struct PageCardInstance {
    float4 rect;          // x, y, w, h in logical viewport points (top-left origin)
    float4 fill_color;    // RGBA background color for the page card
    float4 shadow_color;  // RGBA soft drop shadow color
    float shadow_radius;  // blur radius in points
    float corner_radius;  // subtle page corner radius in points
    float pad0;
    float pad1;
};

struct TileInstance {
    float4 rect;     // x, y, w, h in logical viewport points
    float4 uv_rect;  // u0, v0, u_scale, v_scale inside the 512x512 slice
    uint slice_index;
    uint theme_mode; // 0 = Normal, 1 = SmartDark, 2 = Sepia, 3 = HighContrast
    float opacity;
    float pad0;
};

struct OverlayQuadInstance {
    float4 rect;  // x, y, w, h in logical viewport points
    float4 color; // premultiplied or straight RGBA
    float corner_radius;
    float pad0;
    float pad1;
    float pad2;
};

static inline float2 unit_quad_pos(uint vid) {
    // Two triangles: (0,0), (1,0), (0,1), (0,1), (1,0), (1,1)
    constexpr float2 corners[6] = {
        float2(0.0, 0.0),
        float2(1.0, 0.0),
        float2(0.0, 1.0),
        float2(0.0, 1.0),
        float2(1.0, 0.0),
        float2(1.0, 1.0),
    };
    return corners[vid];
}

static inline float2 to_ndc(float2 pt, float2 viewport_size) {
    float2 ndc = (pt / viewport_size) * 2.0 - 1.0;
    return float2(ndc.x, -ndc.y);
}

// ---------- Pass 1: Page cards & analytical rounded soft shadows ----------

struct CardOut {
    float4 position [[position]];
    float2 local_pt;
    float2 card_size;
    float4 fill_color;
    float4 shadow_color;
    float shadow_radius;
    float corner_radius;
};

vertex CardOut vs_page_card(
    uint vid [[vertex_id]],
    uint iid [[instance_id]],
    constant ViewportUniforms& vp [[buffer(0)]],
    const device PageCardInstance* cards [[buffer(1)]]
) {
    PageCardInstance c = cards[iid];
    float pad = c.shadow_radius * 2.0 + 4.0;
    float2 uv = unit_quad_pos(vid);
    float2 origin = c.rect.xy - float2(pad, pad - 2.0);
    float2 size = c.rect.zw + float2(pad * 2.0);
    float2 pt = origin + uv * size;

    CardOut out;
    out.position = float4(to_ndc(pt, vp.viewport_size), 0.0, 1.0);
    out.local_pt = pt - c.rect.xy;
    out.card_size = c.rect.zw;
    out.fill_color = c.fill_color;
    out.shadow_color = c.shadow_color;
    out.shadow_radius = c.shadow_radius;
    out.corner_radius = c.corner_radius;
    return out;
}

static inline float sd_rounded_box(float2 p, float2 half_ext, float r) {
    float2 q = abs(p) - half_ext + r;
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

fragment float4 fs_page_card(CardOut in [[stage_in]]) {
    float2 half_ext = in.card_size * 0.5;
    float2 p = in.local_pt - half_ext;
    float d = sd_rounded_box(p, half_ext, in.corner_radius);
    if (d <= 0.0) {
        return in.fill_color;
    }
    float shadow_d = sd_rounded_box(p - float2(0.0, 3.0), half_ext, in.corner_radius);
    float alpha = (1.0 - smoothstep(-1.0, in.shadow_radius, shadow_d)) * in.shadow_color.a;
    return float4(in.shadow_color.rgb, alpha);
}

// ---------- Pass 2: Instanced textured tiles from texture2d_array ----------

struct TileOut {
    float4 position [[position]];
    float2 uv;
    float2 uv_max [[flat]];
    uint slice_index [[flat]];
    uint theme_mode [[flat]];
    float opacity [[flat]];
};

vertex TileOut vs_tile(
    uint vid [[vertex_id]],
    uint iid [[instance_id]],
    constant ViewportUniforms& vp [[buffer(0)]],
    const device TileInstance* tiles [[buffer(1)]]
) {
    TileInstance t = tiles[iid];
    float2 q = unit_quad_pos(vid);
    float2 pt = t.rect.xy + q * t.rect.zw;

    TileOut out;
    out.position = float4(to_ndc(pt, vp.viewport_size), 0.0, 1.0);
    out.uv = t.uv_rect.xy + q * t.uv_rect.zw;
    out.uv_max = t.uv_rect.xy + t.uv_rect.zw;
    out.slice_index = t.slice_index;
    out.theme_mode = t.theme_mode;
    out.opacity = t.opacity;
    return out;
}

static inline float3 apply_reading_theme(float3 rgb, uint mode) {
    if (mode == 0u) {
        return rgb; // Normal
    } else if (mode == 1u) {
        // Smart Dark: invert luminance in YCbCr while keeping hue natural for photos/charts.
        float y = 0.299 * rgb.r + 0.587 * rgb.g + 0.114 * rgb.b;
        float cb = -0.168736 * rgb.r - 0.331264 * rgb.g + 0.5 * rgb.b;
        float cr = 0.5 * rgb.r - 0.418688 * rgb.g - 0.081312 * rgb.b;

        float inv_y = mix(0.11, 0.91, 1.0 - y);
        // Gently soften chroma on near-white/near-black extremes while preserving colored content.
        float chroma_scale = mix(0.85, 0.65, abs(y - 0.5) * 2.0);
        cb *= chroma_scale;
        cr *= chroma_scale;

        float r = inv_y + 1.402 * cr;
        float g = inv_y - 0.344136 * cb - 0.714136 * cr;
        float b = inv_y + 1.772 * cb;
        return clamp(float3(r, g, b), 0.0, 1.0);
    } else if (mode == 2u) {
        // Sepia: warm paper tint with rich dark brown ink.
        float3 paper = float3(0.96, 0.93, 0.86);
        float3 ink = float3(0.17, 0.14, 0.11);
        float luma = dot(rgb, float3(0.299, 0.587, 0.114));
        float3 tinted = mix(ink, paper, luma);
        return clamp(mix(tinted, rgb * float3(0.98, 0.95, 0.88), 0.35), 0.0, 1.0);
    } else {
        // High Contrast dark mode.
        float y = dot(rgb, float3(0.299, 0.587, 0.114));
        float inv = smoothstep(0.15, 0.85, 1.0 - y);
        return float3(mix(0.05, 1.0, inv));
    }
}

fragment float4 fs_tile(
    TileOut in [[stage_in]],
    texture2d_array<float> tex_array [[texture(0)]],
    sampler samp [[sampler(0)]]
) {
    // Stay on this image's own pixels: past them is whatever the slice held before.
    float2 half_px = 0.5 / float2(tex_array.get_width(), tex_array.get_height());
    float2 uv = min(in.uv, in.uv_max - half_px);
    float4 c = tex_array.sample(samp, uv, in.slice_index);
    float3 themed = apply_reading_theme(c.rgb, in.theme_mode);
    return float4(themed, c.a * in.opacity);
}

// ---------- Pass 3: Selection and search highlight quads ----------

struct OverlayOut {
    float4 position [[position]];
    float2 local_pt;
    float2 size;
    float4 color;
    float corner_radius;
};

vertex OverlayOut vs_overlay(
    uint vid [[vertex_id]],
    uint iid [[instance_id]],
    constant ViewportUniforms& vp [[buffer(0)]],
    const device OverlayQuadInstance* quads [[buffer(1)]]
) {
    OverlayQuadInstance qd = quads[iid];
    float2 q = unit_quad_pos(vid);
    float2 pt = qd.rect.xy + q * qd.rect.zw;

    OverlayOut out;
    out.position = float4(to_ndc(pt, vp.viewport_size), 0.0, 1.0);
    out.local_pt = q * qd.rect.zw;
    out.size = qd.rect.zw;
    out.color = qd.color;
    out.corner_radius = qd.corner_radius;
    return out;
}

fragment float4 fs_overlay(OverlayOut in [[stage_in]]) {
    float2 half_ext = in.size * 0.5;
    float d = sd_rounded_box(in.local_pt - half_ext, half_ext, in.corner_radius);
    float aa = 1.0 - smoothstep(-0.75, 0.75, d);
    return float4(in.color.rgb, in.color.a * aa);
}
