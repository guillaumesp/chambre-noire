// GPU version of `engine::render`, stage by stage: same constants, same order, same rounding of
// positions. `engine.rs` is the reference and holds the explanations.
//
// Working images are `size` pixels large but textures may be larger: always clamp to `size`.

struct Uniforms {
    // Output to corrected image: a * x + b * y + c. Fourth value: image width, then height.
    affine: array<vec4f, 2>,
    // Center of the first working pixel, step.
    grid: vec4f,
    // Working width and height, margin, number of masks (overlay excluded).
    size: vec4u,
    // Rendered width and height, position in the output texture.
    out: vec4u,
    // Reduction level read: width, height, then size of its tiles.
    level: vec4u,
    // Center, 1 / radius of the corner, scale of the level.
    lens: vec4f,
    // White balance gains, exposure.
    gains: vec4f,
    to_work: array<vec4f, 3>,
    to_srgb: array<vec4f, 3>,
    // Square root of the as-shot gains, offset.
    noise: vec4f,
    // Settings of the whole image, laid out as in `Mask`.
    tone: array<vec4f, 3>,
    // Strength of sharpening, vibrance, middle grey.
    misc: vec4f,
    // Offsets on a and b for shadows, midtones, highlights.
    grade: array<vec4f, 3>,
    // Reduction and reduced size of the base and texture filters.
    base: vec4u,
    tex: vec4u,
    flags: vec4u,
}

struct Pass {
    a: vec4u,
    b: vec4f,
}

struct Mask {
    // Ellipse: center, radii. Gradient: start, vector. Raster: size, layer, layer of what the
    // strokes touch.
    a: vec4f,
    // Ellipse: sine, cosine, start of the fade.
    b: vec4f,
    // exposure (EV), contrast, highlights, shadows
    // whites, blacks, texture, clarity
    // saturation, temperature, tint
    tone: array<vec4f, 3>,
    // Shape, inverted, first part, number of parts. For a part: shape, then how it changes the
    // area: 0 takes away, 1 adds, 2 paints over.
    kind: vec4u,
}

const SPLIT = 1u;      // red and blue are read at their own position
const RADIAL = 2u;     // distortion or lateral chromatic aberration
const VIGNETTING = 4u;
const NOISE = 8u;
const LOCAL = 16u;     // masks change exposure or white balance
const BASE = 32u;
const TEXTURE = 64u;
const SHARPEN = 128u;
const COLOR = 256u;
const BANDS = 512u;
const GRADE = 1024u;
const HOLES = 2048u;
const OVERLAY = 4096u;
const CUBIC = 8192u;

// Tables, one after the other in `luts`.
const LUT_N = 4096u;
const LOOK = 0u;
const CURVES = 4096u;
const ENCODE = 16384u;
const BAND_TABLE = 20480u;
const RADIAL_N = 256u;
const RADIALS = 21563u;
const GAIN = 22331u;
const R_MAX = 1.1;

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var<uniform> pass_: Pass;
@group(0) @binding(2) var<storage, read> luts: array<f32>;
@group(0) @binding(3) var<storage, read> masks: array<Mask>;
@group(0) @binding(4) var photo: texture_2d_array<u32>;
@group(0) @binding(5) var brushes: texture_2d_array<u32>;
@group(0) @binding(6) var src0: texture_2d<f32>;
@group(0) @binding(7) var src1: texture_2d<f32>;
@group(0) @binding(8) var src2: texture_2d<f32>;
@group(0) @binding(9) var src3: texture_2d<f32>;
// Details kept by noise reduction, three values per pixel.
@group(0) @binding(10) var<storage, read_write> details: array<f32>;
@group(0) @binding(11) var out4: texture_storage_2d<rgba32float, write>;
@group(0) @binding(12) var out2: texture_storage_2d<rg32float, write>;
@group(0) @binding(13) var out8: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(14) var out16: texture_storage_2d<rgba16uint, write>;

fn on(flag: u32) -> bool {
    return (u.flags.x & flag) != 0u;
}

fn smooth_(a: f32, b: f32, x: f32) -> f32 {
    let t = clamp((x - a) / (b - a), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn max3(v: vec3f) -> f32 {
    return max(v.x, max(v.y, v.z));
}

fn apply(m: array<vec4f, 3>, v: vec3f) -> vec3f {
    return vec3f(dot(m[0].xyz, v), dot(m[1].xyz, v), dot(m[2].xyz, v));
}

fn table(start: u32, n: u32, position: f32) -> f32 {
    let p = clamp(position, 0.0, f32(n - 1u));
    let i = min(u32(p), n - 2u);
    let a = luts[start + i];
    return a + (luts[start + i + 1u] - a) * (p - f32(i));
}

fn lut(start: u32, x: f32) -> f32 {
    return table(start, LUT_N, x * f32(LUT_N - 1u));
}

fn radial(start: u32, r: f32) -> f32 {
    return table(start, RADIAL_N, r * (f32(RADIAL_N - 1u) / R_MAX));
}

// ---------------------------------------------------------------- geometry, optics, sampling

fn to_image(p: vec2u) -> vec2f {
    let q = u.grid.xy + vec2f(p) * u.grid.zw;
    return vec2f(
        u.affine[0].x * q.x + u.affine[0].y * q.y + u.affine[0].z,
        u.affine[1].x * q.x + u.affine[1].y * q.y + u.affine[1].z,
    );
}

fn lens_source(p: vec2f, c: u32) -> vec2f {
    if !on(RADIAL) {
        return p;
    }
    let d = p - u.lens.xy;
    return p + d * radial(RADIALS + c * RADIAL_N, sqrt(dot(d, d)) * u.lens.z);
}

fn lens_gain(p: vec2f) -> f32 {
    if !on(VIGNETTING) {
        return 1.0;
    }
    let d = lens_source(p, 1u) - u.lens.xy;
    return radial(GAIN, sqrt(dot(d, d)) * u.lens.z);
}

fn texel(p: vec2i) -> vec3f {
    let q = vec2u(clamp(p, vec2i(0), vec2i(u.level.xy) - 1));
    // Photos wider than the texture limit are cut into tiles, one per layer.
    if u.level.z >= u.level.x && u.level.w >= u.level.y {
        return vec3f(textureLoad(photo, q, 0, 0).xyz);
    }
    let tile = q / u.level.zw;
    let per_row = (u.level.x + u.level.z - 1u) / u.level.z;
    return vec3f(textureLoad(photo, q - tile * u.level.zw, tile.y * per_row + tile.x, 0).xyz);
}

fn cubic(t: f32) -> vec4f {
    let t2 = t * t;
    let t3 = t2 * t;
    return vec4f(
        -0.5 * t3 + t2 - 0.5 * t,
        1.5 * t3 - 2.5 * t2 + 1.0,
        -1.5 * t3 + 2.0 * t2 + 0.5 * t,
        0.5 * t3 - 0.5 * t2,
    );
}

fn tap(point: vec2f) -> vec3f {
    let p = clamp(point * u.lens.w - 0.5, vec2f(-1.0), vec2f(u.level.xy));
    let f = floor(p);
    let t = p - f;
    let i = vec2i(f);
    var v: vec3f;
    if on(CUBIC) {
        let wx = cubic(t.x);
        let wy = cubic(t.y);
        for (var j = 0; j < 4; j++) {
            let y = i.y - 1 + j;
            let row = texel(vec2i(i.x - 1, y)) * wx.x + texel(vec2i(i.x, y)) * wx.y
                + texel(vec2i(i.x + 1, y)) * wx.z + texel(vec2i(i.x + 2, y)) * wx.w;
            v += row * wy[j];
        }
    } else {
        v = (texel(i) * (1.0 - t.x) + texel(i + vec2i(1, 0)) * t.x) * (1.0 - t.y)
            + (texel(i + vec2i(0, 1)) * (1.0 - t.x) + texel(i + vec2i(1, 1)) * t.x) * t.y;
    }
    return clamp(v / 65535.0, vec3f(0.0), vec3f(1.0));
}

fn sensor(p: vec2f) -> vec3f {
    if on(SPLIT) {
        return vec3f(tap(lens_source(p, 0u)).x, tap(lens_source(p, 1u)).y, tap(lens_source(p, 2u)).z);
    }
    return tap(lens_source(p, 0u));
}

// ---------------------------------------------------------------- masks

fn raster_at(size: vec2f, layer: u32, p: vec2f) -> f32 {
    let last = size - 1.0;
    let q = clamp(p / vec2f(u.affine[0].w, u.affine[1].w) * size - 0.5, vec2f(0.0), last);
    let i = vec2u(q);
    let j = min(i + 1u, vec2u(last));
    let t = q - vec2f(i);
    let a = f32(textureLoad(brushes, i, layer, 0).x);
    let b = f32(textureLoad(brushes, vec2u(j.x, i.y), layer, 0).x);
    let c = f32(textureLoad(brushes, vec2u(i.x, j.y), layer, 0).x);
    let e = f32(textureLoad(brushes, j, layer, 0).x);
    return mix(mix(a, b, t.x), mix(c, e, t.x), t.y) / 65535.0;
}

fn shape_at(n: u32, p: vec2f) -> f32 {
    let m = masks[n];
    let d = p - m.a.xy;
    var v: f32;
    switch m.kind.x {
        case 0u: {
            let q = vec2f(d.x * m.b.y + d.y * m.b.x, d.y * m.b.y - d.x * m.b.x) / m.a.zw;
            v = 1.0 - smooth_(m.b.z, 1.0, sqrt(dot(q, q)));
        }
        case 1u: {
            v = 1.0 - smooth_(0.0, 1.0, dot(d, m.a.zw) / max(dot(m.a.zw, m.a.zw), 1.0));
        }
        default: {
            v = raster_at(m.a.xy, u32(m.a.z), p);
        }
    }
    return v;
}

fn mask_at(n: u32, p: vec2f) -> f32 {
    let kind = masks[n].kind;
    var v = shape_at(n, p);
    for (var i = kind.z; i < kind.z + kind.w; i++) {
        let w = shape_at(i, p);
        switch masks[i].kind.y {
            case 0u: { v *= 1.0 - w; }
            case 1u: { v += w * (1.0 - v); }
            default: { v = v * (1.0 - raster_at(masks[i].a.xy, u32(masks[i].a.w), p)) + w; }
        }
    }
    return select(v, 1.0 - v, kind.y != 0u);
}

// ---------------------------------------------------------------- sensor to working space

fn develop_at(p: vec3f, q: vec2f) -> vec4f {
    var c = p * u.gains.xyz;
    if max3(p) > 0.9 {
        let t = vec3f(smooth_(0.9, 0.995, p.x), smooth_(0.9, 0.995, p.y), smooth_(0.9, 0.995, p.z));
        let others = (c.yxx + c.zzy) * 0.5;
        let top = max3(c);
        let two = max(max(min(t.x, t.y), min(t.y, t.z)), min(t.x, t.z));
        c += max(others - c, vec3f(0.0)) * t;
        c += (vec3f(top) - c) * two;
    }
    c = apply(u.to_work, c) * (u.gains.w * lens_gain(q));
    if on(LOCAL) {
        var ev = 0.0;
        var te = 0.0;
        var ti = 0.0;
        for (var i = 0u; i < u.size.w; i++) {
            let w = mask_at(i, q);
            ev += masks[i].tone[0].x * w;
            te += masks[i].tone[2].y * w;
            ti += masks[i].tone[2].z * w;
        }
        c *= exp2(vec3f(ev + 0.5 * te + 0.15 * ti, ev - 0.35 * ti, ev - 0.7 * te + 0.15 * ti));
    }
    let y = max(dot(c, vec3f(0.2627, 0.678, 0.0593)), 0.0);
    return vec4f(c, log2((y + 1.5e-4) / u.misc.z));
}

/// Reads the photo. Output: working space and luminance, or the planes of noise reduction.
@compute @workgroup_size(8, 8)
fn sample_photo(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= u.size.xy) {
        return;
    }
    let q = to_image(id.xy);
    let p = sensor(q);
    if on(NOISE) {
        let c = sqrt(p + u.noise.w) * u.noise.xyz;
        textureStore(out4, id.xy, vec4f((c.x + 2.0 * c.y + c.z) * 0.25, c.x - c.y, c.z - c.y, 0.0));
    } else {
        textureStore(out4, id.xy, develop_at(p, q));
    }
}

/// B3 kernel along x. `pass_.a.x`: spacing.
@compute @workgroup_size(8, 8)
fn noise_h(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= u.size.xy) {
        return;
    }
    let d = i32(pass_.a.x);
    let p = vec2i(id.xy);
    let last = i32(u.size.x) - 1;
    let a = textureLoad(src0, vec2i(max(p.x - 2 * d, 0), p.y), 0) + textureLoad(src0, vec2i(min(p.x + 2 * d, last), p.y), 0);
    let b = textureLoad(src0, vec2i(max(p.x - d, 0), p.y), 0) + textureLoad(src0, vec2i(min(p.x + d, last), p.y), 0);
    textureStore(out4, p, a * 0.0625 + b * 0.25 + textureLoad(src0, p, 0) * 0.375);
}

/// Same along y, then keeps the details that exceed the noise. `pass_.a.y`: first scale;
/// `pass_.b`: thresholds, 0 to keep everything.
@compute @workgroup_size(8, 8)
fn noise_v(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= u.size.xy) {
        return;
    }
    let s = i32(pass_.a.x);
    let p = vec2i(id.xy);
    let last = i32(u.size.y) - 1;
    let a = textureLoad(src1, vec2i(p.x, max(p.y - 2 * s, 0)), 0) + textureLoad(src1, vec2i(p.x, min(p.y + 2 * s, last)), 0);
    let b = textureLoad(src1, vec2i(p.x, max(p.y - s, 0)), 0) + textureLoad(src1, vec2i(p.x, min(p.y + s, last)), 0);
    let low = a * 0.0625 + b * 0.25 + textureLoad(src1, p, 0) * 0.375;
    textureStore(out4, p, low);

    let d = textureLoad(src0, p, 0).xyz - low.xyz;
    let d4 = (d * d) * (d * d);
    let kept = d * select(d4 / (d4 + pass_.b.xyz), vec3f(1.0), pass_.b.xyz <= vec3f(0.0));
    let i = 3u * (id.y * u.size.x + id.x);
    if pass_.a.y != 0u {
        details[i] = kept.x;
        details[i + 1u] = kept.y;
        details[i + 2u] = kept.z;
    } else {
        details[i] += kept.x;
        details[i + 1u] += kept.y;
        details[i + 2u] += kept.z;
    }
}

/// End of noise reduction, then working space and luminance.
@compute @workgroup_size(8, 8)
fn develop(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= u.size.xy) {
        return;
    }
    let i = 3u * (id.y * u.size.x + id.x);
    let v = textureLoad(src0, id.xy, 0).xyz + vec3f(details[i], details[i + 1u], details[i + 2u]);
    let g = v.x - (v.y + v.z) * 0.25;
    let t = max(vec3f(g + v.y, g, g + v.z) / u.noise.xyz, vec3f(0.0));
    let c = max(t * t - u.noise.w, vec3f(0.0));
    textureStore(out4, id.xy, develop_at(c, to_image(id.xy)));
}

// ---------------------------------------------------------------- smoothed versions

/// Block averages of the luminance and of its square. `pass_.a`: reduction, reduced size.
@compute @workgroup_size(8, 8)
fn reduce(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= pass_.a.yz) {
        return;
    }
    let start = id.xy * pass_.a.x;
    let end = min(start + pass_.a.x, u.size.xy);
    var sum = vec2f(0.0);
    for (var y = start.y; y < end.y; y++) {
        for (var x = start.x; x < end.x; x++) {
            let l = textureLoad(src0, vec2u(x, y), 0).w;
            sum += vec2f(l, l * l);
        }
    }
    let n = end - start;
    textureStore(out2, id.xy, vec4f(sum / f32(n.x * n.y), 0.0, 0.0));
}

/// Moving average of two planes. `pass_.a`: radius, size, 1 if vertical. `pass_.b.x`: when not
/// zero, turns the averages into the coefficients of the guided filter.
@compute @workgroup_size(8, 8)
fn blur(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= pass_.a.yz) {
        return;
    }
    let p = vec2i(id.xy);
    let axis = select(vec2i(1, 0), vec2i(0, 1), pass_.a.w != 0u);
    let r = i32(pass_.a.x);
    let at = dot(p, axis);
    let last = dot(vec2i(pass_.a.yz), axis) - 1;
    var sum = vec2f(0.0);
    var n = 2 * r + 1;
    if r < 8 {
        for (var i = -r; i <= r; i++) {
            sum += textureLoad(src0, p + axis * (clamp(at + i, 0, last) - at), 0).xy;
        }
    } else {
        let a = max(at - r, 0);
        let b = min(at + r, last);
        for (var i = a; i <= b; i++) {
            sum += textureLoad(src0, p + axis * (i - at), 0).xy;
        }
        n = b - a + 1;
    }
    var v = sum / f32(n);
    if pass_.b.x > 0.0 {
        let variance = max(v.y - v.x * v.x, 0.0);
        let a = variance / (variance + pass_.b.x);
        v = vec2f(a, v.x * (1.0 - a));
    }
    textureStore(out2, p, vec4f(v, 0.0, 0.0));
}

// ---------------------------------------------------------------- tone, curves, colors

fn cbrt(x: f32) -> f32 {
    if x < 1e-12 {
        return 0.0;
    }
    var y = bitcast<f32>(bitcast<u32>(x) / 3u + 0x2a5137a0u);
    for (var i = 0; i < 2; i++) {
        let c = y * y * y;
        y = y * (c + 2.0 * x) / (2.0 * c + x);
    }
    return y;
}

fn oklab(c: vec3f) -> vec3f {
    let l = cbrt(max(dot(vec3f(0.41222147, 0.53633254, 0.05144599), c), 0.0));
    let m = cbrt(max(dot(vec3f(0.2119035, 0.6806995, 0.10739696), c), 0.0));
    let s = cbrt(max(dot(vec3f(0.08830246, 0.28171884, 0.6299787), c), 0.0));
    let v = vec3f(l, m, s);
    return vec3f(
        dot(vec3f(0.21045426, 0.7936178, -0.004072047), v),
        dot(vec3f(1.9779985, -2.4285922, 0.4505937), v),
        dot(vec3f(0.025904037, 0.78277177, -0.80867577), v),
    );
}

fn oklab_inv(c: vec3f) -> vec3f {
    var v = vec3f(
        c.x + 0.39633778 * c.y + 0.21580376 * c.z,
        c.x - 0.10556135 * c.y - 0.06385417 * c.z,
        c.x - 0.08948418 * c.y - 1.2914855 * c.z,
    );
    v = v * v * v;
    return vec3f(
        dot(vec3f(4.0767417, -3.3077116, 0.23096994), v),
        dot(vec3f(-1.268438, 2.6097574, -0.34131938), v),
        dot(vec3f(-0.0041960863, -0.7034186, 1.7076147), v),
    );
}

fn hue_degrees(a: f32, b: f32) -> f32 {
    let x = abs(a);
    let y = abs(b);
    let t = min(x, y) / max(max(x, y), 1e-20);
    let s = t * t;
    var r = degrees(((-0.046496473 * s + 0.15931422) * s - 0.32762277) * s * t + t);
    r = select(r, 90.0 - r, y > x);
    r = select(r, 180.0 - r, a < 0.0);
    r = select(r, 360.0 - r, b < 0.0);
    return select(r, 0.0, r >= 360.0);
}

fn color(c: vec3f, saturation: f32) -> vec3f {
    let lab = oklab(c);
    var l = lab.x;
    var ab = lab.yz;
    let ch = sqrt(dot(ab, ab));
    ab *= max(1.0 + u.misc.y * (1.0 - smooth_(0.03, 0.25, ch)), 0.0) * max(1.0 + saturation, 0.0);
    if on(BANDS) && ch > 1e-5 {
        let h = hue_degrees(ab.x, ab.y);
        let i = min(u32(h), 359u);
        let f = h - f32(i);
        let k = BAND_TABLE + 3u * i;
        let band = vec3f(luts[k], luts[k + 1u], luts[k + 2u]) * (1.0 - f)
            + vec3f(luts[k + 3u], luts[k + 4u], luts[k + 5u]) * f;
        let gate = smooth_(0.005, 0.06, ch);
        let t = radians(band.x * gate);
        ab = vec2f(ab.x * cos(t) - ab.y * sin(t), ab.x * sin(t) + ab.y * cos(t)) * max(1.0 + band.y * gate, 0.0);
        l *= 1.0 + band.z * 0.35 * gate;
    }
    if on(GRADE) {
        let shadows = 1.0 - smooth_(0.1, 0.55, l);
        let lights = smooth_(0.5, 0.95, l);
        let fade = smooth_(0.0, 0.1, l) * (1.0 - smooth_(0.95, 1.0, l) * 0.7);
        ab += (u.grade[0].xy * shadows + u.grade[1].xy * max(1.0 - shadows - lights, 0.0) + u.grade[2].xy * lights) * fade;
    }
    l = clamp(l, 0.0, 1.0);
    let grey = l * l * l;
    let v = oklab_inv(vec3f(l, ab));
    var k = 1.0;
    let low = min(v.x, min(v.y, v.z));
    let high = max3(v);
    if low < 0.0 {
        k = grey / (grey - low);
    }
    if high > 1.0 {
        k = min(k, (1.0 - grey) / (high - grey));
    }
    return grey + (v - grey) * k;
}

/// Smoothed luminance: coefficients interpolated from the reduced image, then applied.
fn guided(coefficients: texture_2d<f32>, f: vec4u, p: vec2u, l: f32) -> f32 {
    let last = f.yz - 1u;
    let q = clamp((vec2f(p) + 0.5) / f32(f.x) - 0.5, vec2f(0.0), vec2f(last));
    let i = vec2u(q);
    var ab = textureLoad(coefficients, i, 0).xy;
    if f.x > 1u {
        let j = min(i + 1u, last);
        let t = q - vec2f(i);
        let right = textureLoad(coefficients, vec2u(j.x, i.y), 0).xy;
        let below = textureLoad(coefficients, vec2u(i.x, j.y), 0).xy;
        ab = mix(mix(ab, right, t.x), mix(below, textureLoad(coefficients, j, 0).xy, t.x), t.y);
    }
    return ab.x * l + ab.y;
}

fn finish(id: vec2u) -> vec3f {
    let p = id + u.size.z;
    let q = to_image(p);
    if on(HOLES) && (any(q < vec2f(0.0)) || q.x > u.affine[0].w || q.y > u.affine[1].w) {
        return vec3f(0.0);
    }
    var t0 = u.tone[0];
    var t1 = u.tone[1];
    var saturation = u.tone[2].x;
    for (var i = 0u; i < u.size.w; i++) {
        let w = mask_at(i, q);
        t0 += masks[i].tone[0] * w;
        t1 += masks[i].tone[1] * w;
        saturation += masks[i].tone[2].x * w;
    }
    if u.size.w > 0u {
        t0 = clamp(t0, vec4f(-1.0), vec4f(1.0));
        t1 = vec4f(clamp(t1.xy, vec2f(-1.0), vec2f(1.0)), t1.zw);
    }

    let pixel = textureLoad(src0, p, 0);
    let l0 = pixel.w;
    var l = l0;
    if on(BASE) {
        let b = guided(src1, u.base, p, l0);
        l += t0.w * 1.8 * (1.0 - smooth_(-4.5, 0.5, b));
        l += t0.z * 1.5 * smooth_(-0.5, 3.5, b);
        l += t1.w * 0.8 * (l0 - b) * (1.0 - smooth_(1.5, 4.0, abs(b)) * 0.6);
    }
    l += t1.x * 1.4 * smooth_(-0.5, 4.5, l0);
    l += t1.y * 1.6 * (1.0 - smooth_(-5.5, 0.0, l0));
    if on(TEXTURE) {
        l += t1.z * 1.2 * clamp(l0 - guided(src2, u.tex, p, l0), -1.0, 1.0);
    }
    if on(SHARPEN) {
        l += u.misc.x * clamp(l0 - textureLoad(src3, p, 0).x, -0.6, 0.6) * smooth_(-7.0, -3.5, l0);
    }
    l *= exp2(t0.y * 0.7);
    let x = max(pixel.xyz, vec3f(0.0)) * exp2(l - l0);
    let y = x / (x + u.misc.z);
    var c = apply(u.to_srgb, vec3f(lut(LOOK, y.x), lut(LOOK, y.y), lut(LOOK, y.z)));
    c = sqrt(max(c, vec3f(0.0)));
    c = vec3f(lut(CURVES, c.x), lut(CURVES + LUT_N, c.y), lut(CURVES + 2u * LUT_N, c.z));
    if on(COLOR) {
        c = sqrt(max(color(c, saturation), vec3f(0.0)));
        c = vec3f(lut(ENCODE, c.x), lut(ENCODE, c.y), lut(ENCODE, c.z));
    }
    if on(OVERLAY) {
        let a = mask_at(u.size.w, q) * 0.55;
        c = vec3f(c.x + (0.95 - c.x) * a, c.yz * (1.0 - a));
    }
    return c;
}

@compute @workgroup_size(8, 8)
fn finish8(@builtin(global_invocation_id) id: vec3u) {
    if all(id.xy < u.out.xy) {
        textureStore(out8, u.out.zw + id.xy, vec4f(finish(id.xy), 1.0));
    }
}

@compute @workgroup_size(8, 8)
fn finish16(@builtin(global_invocation_id) id: vec3u) {
    if all(id.xy < u.out.xy) {
        textureStore(out16, u.out.zw + id.xy, vec4u(vec3u(finish(id.xy) * 65535.0 + 0.5), 65535u));
    }
}
