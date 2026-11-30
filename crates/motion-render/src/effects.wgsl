// Efek fase 3 (diintegrasikan dengan Vello 0.12 + wgpu 30):
// - Blur Gaussian separable dengan bobot terprekomputasi & ternormalisasi di CPU
//   + dispatch terbatas pada region bounding-box lapisan.
// - Vello menulis tekstur keluaran dalam format alpha lurus (unpremultiplied);
//   pass blur horizontal (`dir_k.w == 1`) dan `cs_compose` (saat tanpa blur utama)
//   mem-premultiply kanal RGB sebelum blur/komposisi agar bebas dark fringing.
// - Sampel di luar region dianggap transparan (0,0,0,0), bukan clamp tepi.

struct BlurParams {
    // xy = arah tap ((1,0) H, (0,1) V), z = k (tap per sisi), w = premultiply_src (0/1)
    dir_k: vec4<i32>,
    // [x0, y0, x1, y1] batas region aktif (inklusif-eksklusif) dalam piksel kanvas
    region: vec4<u32>,
    // bobot Gaussian ternormalisasi untuk indeks 0..=k (dikemas 4 float per vec4)
    weights: array<vec4<f32>, 17>,
};

@group(0) @binding(0) var sumber: texture_2d<f32>;
@group(0) @binding(1) var tujuan: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> blur: BlurParams;

fn ambil_bobot(idx: i32) -> f32 {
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

fn muat_sumber(px: vec2<i32>, premul: bool) -> vec4<f32> {
    let c = textureLoad(sumber, px, 0);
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
    let pusat = vec2<i32>(px_u);
    let dir = blur.dir_k.xy;
    let k = blur.dir_k.z;
    let premul = blur.dir_k.w != 0;

    var acc = muat_sumber(pusat, premul) * ambil_bobot(0);
    for (var i = 1; i <= k; i = i + 1) {
        let w = ambil_bobot(i);
        let p_plus = pusat + dir * i;
        if (p_plus.x >= rx0 && p_plus.x < rx1 && p_plus.y >= ry0 && p_plus.y < ry1) {
            acc += muat_sumber(p_plus, premul) * w;
        }
        let p_min = pusat - dir * i;
        if (p_min.x >= rx0 && p_min.x < rx1 && p_min.y >= ry0 && p_min.y < ry1) {
            acc += muat_sumber(p_min, premul) * w;
        }
    }
    textureStore(tujuan, px_u, acc);
}

struct ComposeParams {
    // x,y = geseran bayangan (piksel); z = ada bayangan (0/1); w = ada glow (0/1)
    bayangan_flag: vec4<f32>,
    // warna bayangan RGBA lurus (alpha = kepekatan)
    warna_bayangan: vec4<f32>,
    // rgb warna glow, w = intensitas efektif (intensitas * alpha hex)
    glow: vec4<f32>,
    // x = pakai raster blur utama sebagai dasar (0/1); yzw cadangan
    flag_blur: vec4<f32>,
    // [x0, y0, x1, y1] batas region aktif (inklusif-eksklusif)
    region: vec4<u32>,
};

@group(0) @binding(0) var dasar_tex: texture_2d<f32>;         // raster lapisan asli (straight alpha dari Vello)
@group(0) @binding(1) var blur_dasar_tex: texture_2d<f32>;    // blur utama (premultiplied)
@group(0) @binding(2) var blur_glow_tex: texture_2d<f32>;     // blur untuk glow (premultiplied)
@group(0) @binding(3) var blur_bayangan_tex: texture_2d<f32>; // mask siluet bayangan (premultiplied)
@group(0) @binding(4) var hasil: texture_storage_2d<rgba8unorm, write>;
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

    // 1) Raster dasar dalam premultiplied alpha.
    var base: vec4<f32>;
    if (comp.flag_blur.x > 0.5) {
        base = textureLoad(blur_dasar_tex, px, 0);
    } else {
        let raw = textureLoad(dasar_tex, px, 0);
        base = vec4<f32>(raw.rgb * raw.a, raw.a);
    }
    var rgb = base.rgb;
    var a = base.a;

    // 2) Bayangan: siluet blur dari raster asli, digeser, lalu diselipkan
    //    DI BAWAH raster (base over shadow). Sampel luar region = 0.
    if (comp.bayangan_flag.z > 0.5) {
        let sp = px - vec2<i32>(comp.bayangan_flag.xy);
        var mask = 0.0;
        if (sp.x >= rx0 && sp.x < rx1 && sp.y >= ry0 && sp.y < ry1) {
            mask = textureLoad(blur_bayangan_tex, sp, 0).a * comp.warna_bayangan.a;
        }
        let sr = comp.warna_bayangan.rgb * mask;
        let sisa = 1.0 - a;
        rgb = rgb + sr * sisa;
        a = a + mask * sisa;
    }

    // 3) Glow: cahaya aditif di atas segalanya (bloom), memakai kanal alpha
    //    siluet blur (`g.a`) agar warna glow akurat untuk warna lapisan apa pun.
    if (comp.bayangan_flag.w > 0.5) {
        let g = textureLoad(blur_glow_tex, px, 0);
        rgb += comp.glow.rgb * comp.glow.w * g.a;
    }

    textureStore(hasil, px_u, vec4<f32>(rgb, a));
}

// Komposit / blit segitiga layar penuh.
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
