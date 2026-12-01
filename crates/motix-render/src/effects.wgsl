// Post-processing effect shaders (Vello 0.12 + wgpu 30):
// - Separable Gaussian blur with CPU-precomputed normalized weights and
//   dispatch clamped to the layer's bounding-box region.
// - Vello outputs straight (unpremultiplied) alpha; the horizontal blur pass
//   (`dir_k.w == 1`) and `cs_compose` (when no primary blur is active)
//   premultiply RGB before blurring/compositing to avoid dark fringing.
// - Samples outside the active region evaluate to transparent `(0, 0, 0, 0)`
//   rather than clamping to edge pixels.

struct BlurParams {
    // xy = step direction ((1, 0) horizontal, (0, 1) vertical),
    // z = tap count per side, w = premultiply_src (0 or 1).
    dir_k: vec4<i32>,
    // [x0, y0, x1, y1] active canvas region (inclusive-exclusive).
    region: vec4<u32>,
    // Normalized Gaussian weights for offsets 0..=k (packed 4 floats per vec4).
    weights: array<vec4<f32>, 17>,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> blur: BlurParams;

fn load_weight(idx: i32) -> f32 {
    let v = blur.weights[idx >> 2];
    let c = idx & 3;
    if (c == 0) {
        return v.x;
    } else if (c == 1) {
        return v.y;
    } else if (c == 2) {
        return v.z;
    }
    return v.w;
}

fn load_src(px: vec2<i32>, premul: bool) -> vec4<f32> {
    let c = textureLoad(src_tex, px, 0);
    if (premul) {
        return vec4<f32>(c.rgb * c.a, c.a);
    }
    return c;
}

@compute @workgroup_size(8, 8, 1)
fn cs_blur(@builtin(global_invocation_id) gid: vec3<u32>) {
    let rx0 = i32(blur.region.x);
    let ry0 = i32(blur.region.y);
    let rx1 = i32(blur.region.z);
    let ry1 = i32(blur.region.w);
    let px_u = vec2<u32>(blur.region.x + gid.x, blur.region.y + gid.y);
    if (i32(px_u.x) >= rx1 || i32(px_u.y) >= ry1) {
        return;
    }
    let center = vec2<i32>(px_u);
    let dir = blur.dir_k.xy;
    let k = blur.dir_k.z;
    let premul = blur.dir_k.w != 0;

    var acc = load_src(center, premul) * load_weight(0);
    for (var i = 1; i <= k; i = i + 1) {
        let w = load_weight(i);
        let p_plus = center + dir * i;
        if (p_plus.x >= rx0 && p_plus.x < rx1 && p_plus.y >= ry0 && p_plus.y < ry1) {
            acc += load_src(p_plus, premul) * w;
        }
        let p_minus = center - dir * i;
        if (p_minus.x >= rx0 && p_minus.x < rx1 && p_minus.y >= ry0 && p_minus.y < ry1) {
            acc += load_src(p_minus, premul) * w;
        }
    }
    textureStore(dst_tex, px_u, acc);
}

struct ComposeParams {
    // xy = shadow offset (pixels), z = has_shadow (0/1), w = has_glow (0/1).
    shadow_flags: vec4<f32>,
    // Straight RGBA shadow color (alpha scales shadow opacity).
    shadow_color: vec4<f32>,
    // rgb = inner glow color, w = effective intensity (intensity * hex alpha).
    glow: vec4<f32>,
    // x = use primary blurred raster as base (0/1); yzw reserved.
    blur_flags: vec4<f32>,
    // rgb = outer dual-color glow halo, w = has_outer_glow (0/1).
    glow_outer: vec4<f32>,
    // xy = directional motion blur step per tap (px), z = half-taps, w = has_motion_blur (0/1).
    motion_blur: vec4<f32>,
    // [x0, y0, x1, y1] active canvas region (inclusive-exclusive).
    region: vec4<u32>,
};

@group(0) @binding(0) var base_tex: texture_2d<f32>;        // Original layer raster (straight alpha from Vello)
@group(0) @binding(1) var blur_base_tex: texture_2d<f32>;   // Primary blurred raster (premultiplied)
@group(0) @binding(2) var blur_glow_tex: texture_2d<f32>;   // Glow blur mask (premultiplied)
@group(0) @binding(3) var blur_shadow_tex: texture_2d<f32>; // Shadow silhouette mask (premultiplied)
@group(0) @binding(4) var output_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(5) var<uniform> comp: ComposeParams;

@compute @workgroup_size(8, 8, 1)
fn cs_compose(@builtin(global_invocation_id) gid: vec3<u32>) {
    let rx0 = i32(comp.region.x);
    let ry0 = i32(comp.region.y);
    let rx1 = i32(comp.region.z);
    let ry1 = i32(comp.region.w);
    let px_u = vec2<u32>(comp.region.x + gid.x, comp.region.y + gid.y);
    if (i32(px_u.x) >= rx1 || i32(px_u.y) >= ry1) {
        return;
    }
    let px = vec2<i32>(px_u);

    // 1) Base raster in premultiplied alpha (with optional directional motion blur).
    var base: vec4<f32>;
    if (comp.motion_blur.w > 0.5) {
        let taps = i32(comp.motion_blur.z);
        let step_v = comp.motion_blur.xy;
        var acc = vec4<f32>(0.0);
        let total = f32(taps * 2 + 1);
        for (var i = -taps; i <= taps; i = i + 1) {
            let sp = vec2<i32>(round(vec2<f32>(px) + step_v * f32(i)));
            if (sp.x >= rx0 && sp.x < rx1 && sp.y >= ry0 && sp.y < ry1) {
                if (comp.blur_flags.x > 0.5) {
                    acc += textureLoad(blur_base_tex, sp, 0);
                } else {
                    let raw = textureLoad(base_tex, sp, 0);
                    acc += vec4<f32>(raw.rgb * raw.a, raw.a);
                }
            }
        }
        base = acc / total;
    } else if (comp.blur_flags.x > 0.5) {
        base = textureLoad(blur_base_tex, px, 0);
    } else {
        let raw = textureLoad(base_tex, px, 0);
        base = vec4<f32>(raw.rgb * raw.a, raw.a);
    }
    var rgb = base.rgb;
    var a = base.a;

    // 2) Drop shadow: offset blurred silhouette composited underneath the base raster.
    if (comp.shadow_flags.z > 0.5) {
        let sp = px - vec2<i32>(comp.shadow_flags.xy);
        var mask = 0.0;
        if (sp.x >= rx0 && sp.x < rx1 && sp.y >= ry0 && sp.y < ry1) {
            mask = textureLoad(blur_shadow_tex, sp, 0).a * comp.shadow_color.a;
        }
        let sr = comp.shadow_color.rgb * mask;
        let inv_alpha = 1.0 - a;
        rgb = rgb + sr * inv_alpha;
        a = a + mask * inv_alpha;
    }

    // 3) Glow: additive bloom driven by blurred silhouette alpha (`g.a`), with
    //    optional dual-color gradient from `glow_outer` (halo) to `glow` (core).
    if (comp.shadow_flags.w > 0.5) {
        let g = textureLoad(blur_glow_tex, px, 0);
        var glow_col = comp.glow.rgb;
        if (comp.glow_outer.w > 0.5) {
            let mix_t = clamp(g.a * 1.4, 0.0, 1.0);
            glow_col = mix(comp.glow_outer.rgb, comp.glow.rgb, mix_t);
        }
        rgb += glow_col * comp.glow.w * g.a;
    }

    textureStore(output_tex, px_u, vec4<f32>(rgb, a));
}

// Full-screen triangle composite / blit shaders.
struct CompVsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(0) @binding(0) var comp_tex: texture_2d<f32>;
@group(0) @binding(1) var comp_smp: sampler;

@vertex
fn vs_composite(@builtin(vertex_index) vi: u32) -> CompVsOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(3.0, 1.0),
        vec2<f32>(-1.0, 1.0),
    );
    var uv = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 2.0),
        vec2<f32>(2.0, 0.0),
        vec2<f32>(0.0, 0.0),
    );
    var o: CompVsOut;
    o.clip = vec4<f32>(pos[vi], 0.0, 1.0);
    o.uv = uv[vi];
    return o;
}

@fragment
fn fs_composite(in: CompVsOut) -> @location(0) vec4<f32> {
    return textureSampleLevel(comp_tex, comp_smp, in.uv, 0.0);
}
