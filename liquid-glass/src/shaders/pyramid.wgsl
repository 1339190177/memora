// Shared backdrop pyramid. Level 0 is a 2× downsample of the content.
// Jimenez 13-tap (the weights sum to 1). The first level stores luma² in alpha
// so a later pass can read local contrast. Later levels only average that.

struct Down {
    src_size: vec2f,
    dst_size: vec2f,
}

@group(0) @binding(0) var samp: sampler;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var<uniform> down: Down;

struct Varyings {
    @builtin(position) pos: vec4f,
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> Varyings {
    let xy = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    var out: Varyings;
    out.pos = vec4f(xy * 2.0 - 1.0, 0.0, 1.0);
    return out;
}

fn luma(c: vec3f) -> f32 {
    return dot(c, vec3f(0.2126, 0.7152, 0.0722));
}

fn tap(uv: vec2f, first: bool) -> vec4f {
    let c = textureSampleLevel(src, samp, uv, 0.0);
    if first {
        let y = luma(c.rgb);
        return vec4f(c.rgb, y * y);
    }
    return c;
}

fn down13(uv: vec2f, first: bool) -> vec4f {
    let t = 1.0 / down.src_size;
    let a = tap(uv + t * vec2f(-2.0, -2.0), first);
    let b = tap(uv + t * vec2f(0.0, -2.0), first);
    let c = tap(uv + t * vec2f(2.0, -2.0), first);
    let d = tap(uv + t * vec2f(-1.0, -1.0), first);
    let e = tap(uv + t * vec2f(1.0, -1.0), first);
    let f = tap(uv + t * vec2f(-2.0, 0.0), first);
    let g = tap(uv, first);
    let h = tap(uv + t * vec2f(2.0, 0.0), first);
    let i = tap(uv + t * vec2f(-1.0, 1.0), first);
    let j = tap(uv + t * vec2f(1.0, 1.0), first);
    let k = tap(uv + t * vec2f(-2.0, 2.0), first);
    let l = tap(uv + t * vec2f(0.0, 2.0), first);
    let m = tap(uv + t * vec2f(2.0, 2.0), first);
    return (d + e + i + j) * 0.125 + g * 0.125 + (b + f + h + l) * 0.0625 + (a + c + k + m) * 0.03125;
}

@fragment
fn fs_first(v: Varyings) -> @location(0) vec4f {
    let uv = v.pos.xy / down.dst_size;
    return down13(uv, true);
}

@fragment
fn fs_next(v: Varyings) -> @location(0) vec4f {
    let uv = v.pos.xy / down.dst_size;
    return down13(uv, false);
}

@fragment
fn fs_blit(v: Varyings) -> @location(0) vec4f {
    let uv = v.pos.xy / vec2f(textureDimensions(src));
    return textureSampleLevel(src, samp, uv, 0.0);
}
