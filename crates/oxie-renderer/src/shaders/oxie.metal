#include <metal_stdlib>
using namespace metal;

struct ViewportUniforms {
    float2 viewport_size;
    float2 pad;
};

struct PageCardInstance {
    float4 rect;          // x, y, w, h in logical viewport points (top-left origin)
    float4 fill_color;    // color of the paper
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

// ---------- Pass 1: Blank pages ----------

struct CardOut {
    float4 position [[position]];
    float4 fill_color [[flat]];
};

vertex CardOut vs_page_card(
    uint vid [[vertex_id]],
    uint iid [[instance_id]],
    constant ViewportUniforms& vp [[buffer(0)]],
    const device PageCardInstance* cards [[buffer(1)]]
) {
    PageCardInstance c = cards[iid];
    float2 pt = c.rect.xy + unit_quad_pos(vid) * c.rect.zw;

    CardOut out;
    out.position = float4(to_ndc(pt, vp.viewport_size), 0.0, 1.0);
    out.fill_color = c.fill_color;
    return out;
}

fragment float4 fs_page_card(CardOut in [[stage_in]]) {
    return in.fill_color;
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

// How much a pixel looks like paper under a highlighter: colored, and too light to be text.
static inline float highlighter(float3 rgb) {
    float low = min(rgb.r, min(rgb.g, rgb.b));
    float high = max(rgb.r, max(rgb.g, rgb.b));
    float y = dot(rgb, float3(0.299, 0.587, 0.114));
    float light = max(smoothstep(0.30, 0.48, low), smoothstep(0.70, 0.85, y));
    return light * smoothstep(0.08, 0.17, high - low);
}

// The pure color of a pixel, without the white and black in it.
static inline float3 pure_hue(float3 rgb) {
    float low = min(rgb.r, min(rgb.g, rgb.b));
    float high = max(rgb.r, max(rgb.g, rgb.b));
    return (rgb - low) / max(high - low, 0.001);
}

// The same for a highlight in the dark, where yellow would look olive: it becomes amber.
static inline float3 deep_hue(float3 rgb) {
    float3 hue = pure_hue(rgb);
    hue.g *= 1.0 - 0.22 * hue.r * (1.0 - hue.b);
    return hue;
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
        float3 dark = clamp(float3(r, g, b), 0.0, 1.0);
        // A highlight stays a clear color, deep enough for the light text on it.
        return mix(dark, 0.06 + 0.38 * deep_hue(rgb), highlighter(rgb));
    } else if (mode == 2u) {
        // Sepia: warm paper tint with rich dark brown ink.
        float3 paper = float3(0.96, 0.93, 0.86);
        float3 ink = float3(0.17, 0.14, 0.11);
        float luma = dot(rgb, float3(0.299, 0.587, 0.114));
        float3 tinted = mix(ink, paper, luma);
        float3 on_paper = rgb * float3(0.98, 0.95, 0.88);
        return clamp(mix(tinted, on_paper, mix(0.35, 1.0, highlighter(rgb))), 0.0, 1.0);
    } else {
        // High Contrast dark mode.
        float y = dot(rgb, float3(0.299, 0.587, 0.114));
        float inv = smoothstep(0.15, 0.85, 1.0 - y);
        float marked = highlighter(rgb);
        float3 plain = float3(mix(0.05, 1.0, inv));
        // Colored lines and text keep a light shade of their color.
        float high = max(rgb.r, max(rgb.g, rgb.b));
        float low = min(rgb.r, min(rgb.g, rgb.b));
        float colored = smoothstep(0.35, 0.65, high - low) * (1.0 - marked);
        plain = mix(plain, 0.45 + 0.55 * pure_hue(rgb), colored);
        return mix(plain, 0.04 + 0.40 * deep_hue(rgb), marked);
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

static inline float sd_rounded_box(float2 p, float2 half_ext, float r) {
    float2 q = abs(p) - half_ext + r;
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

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
