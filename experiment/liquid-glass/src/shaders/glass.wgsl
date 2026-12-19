// One instanced quad per glass group. Neighbours in a group smooth-union, so they grow a neck.
//
// The ray is Glassloom's circular cap (that is what actually moves a stripe across the rim)
// plus liquid-rust's Snell bevel where the slope is steep. Dispersion is only the Snell
// split, so the middle of the cap stays one color. The face is liquid-rust's sRGB tone,
// then one specular line and the kit's inner-shadow rim.

struct Globals {
    viewport: vec4f,
    misc: vec4f,
    light: vec4f,
    mips: array<vec4f, 6>,
}

struct Shape {
    center_half: vec4f,
    geom: vec4f,
}

struct Group {
    bounds: vec4f,
    params: vec4f,
}

struct Material {
    optics: vec4f,   // refraction, adaptivity, dispersion, frost sigma (px)
    lighting: vec4f, // splay, specular, rim, rim shade
    edge: vec4f,     // hairline, outer burn, unused, unused
    shadow: vec4f,   // offset y (px), sigma (px), opacity, bend (px)
    light_a: vec4f,
    light_b: vec4f,
    dark_a: vec4f,
    dark_b: vec4f,
}

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var<storage, read> shapes: array<Shape>;
@group(0) @binding(2) var<storage, read> groups: array<Group>;
@group(0) @binding(3) var samp: sampler;
@group(0) @binding(4) var src: texture_2d<f32>;
@group(0) @binding(5) var pyr: texture_2d<f32>;
@group(0) @binding(6) var<storage, read> materials: array<Material>;

const ETA: f32 = 1.5;
const KIT_OFFSET: f32 = 40.0;

struct Varyings {
    @builtin(position) pos: vec4f,
    @location(0) @interpolate(flat) group: u32,
}

@vertex
fn vs_glass(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> Varyings {
    var corners = array<vec2f, 4>(vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(0.0, 1.0), vec2f(1.0, 1.0));
    let c = corners[vi];
    let b = groups[ii].bounds;
    let px = mix(b.xy, b.zw, c);
    let ndc = vec2f(px.x * globals.viewport.z * 2.0 - 1.0, 1.0 - px.y * globals.viewport.w * 2.0);
    var out: Varyings;
    out.pos = vec4f(ndc, 0.0, 1.0);
    out.group = ii;
    return out;
}

fn sdg_rrect(p: vec2f, half: vec2f, radius: f32, exponent: f32, soft: f32) -> vec3f {
    let sg = select(vec2f(-1.0), vec2f(1.0), p >= vec2f(0.0));
    let w = abs(p) - (half - vec2f(radius));
    let g = max(w.x, w.y);
    if g > 0.0 {
        let q = max(w, vec2f(1e-4));
        if abs(exponent - 2.0) < 0.02 {
            let len = max(length(q), 1e-4);
            return vec3f(len - radius, sg * q / len);
        }
        let l = pow(pow(q.x, exponent) + pow(q.y, exponent), 1.0 / exponent);
        let grad = pow(q / max(l, 1e-4), vec2f(exponent - 1.0));
        let gl = max(length(grad), 1e-4);
        return vec3f((l - radius) / gl, sg * grad / gl);
    }
    let e = exp((w - vec2f(g)) / max(soft, 1e-3));
    return vec3f(g - radius, sg * normalize(e));
}

fn smin_w(a: f32, b: f32, k: f32) -> vec2f {
    if k <= 0.0 {
        return vec2f(min(a, b), select(1.0, 0.0, a < b));
    }
    let h = max(k - abs(a - b), 0.0);
    let n = 0.5 * h / k;
    return vec2f(min(a, b) - 0.25 * h * h / k, select(1.0 - n, n, a < b));
}

fn sdg_shape(p: vec2f, index: u32) -> vec3f {
    let s = shapes[index];
    let soft = max(s.geom.z * 0.35, 1.0);
    return sdg_rrect(p - s.center_half.xy, s.center_half.zw, s.geom.x, s.geom.y, soft);
}

fn sdg_group(p: vec2f, grp: Group) -> vec3f {
    let first = u32(grp.params.y);
    let count = max(u32(grp.params.z), 1u);
    var acc = sdg_shape(p, first);
    let spacing = grp.params.x;
    for (var i = 1u; i < count; i++) {
        let b = sdg_shape(p, first + i);
        let w = smin_w(acc.x, b.x, spacing);
        acc = vec3f(w.x, mix(acc.yz, b.yz, w.y));
    }
    return acc;
}

struct Field {
    dg: vec3f,
    depth: f32,
    bend: f32,
    cap: f32,
    center: vec2f,
    optics: vec4f,
    lighting: vec4f,
    edge: vec4f,
    shadow: vec4f,
    light_a: vec4f,
    light_b: vec4f,
    dark_a: vec4f,
    dark_b: vec4f,
}

fn field_at(index: u32, p: vec2f) -> Field {
    let s = shapes[index];
    let m = materials[index];
    return Field(
        sdg_shape(p, index),
        s.geom.z,
        m.shadow.w,
        s.geom.w,
        s.center_half.xy,
        m.optics,
        m.lighting,
        m.edge,
        m.shadow,
        m.light_a,
        m.light_b,
        m.dark_a,
        m.dark_b,
    );
}

fn mix_field(a: Field, b: Field, w: f32) -> Field {
    return Field(
        vec3f(a.dg.x, mix(a.dg.yz, b.dg.yz, w)),
        mix(a.depth, b.depth, w),
        mix(a.bend, b.bend, w),
        mix(a.cap, b.cap, w),
        mix(a.center, b.center, w),
        mix(a.optics, b.optics, w),
        mix(a.lighting, b.lighting, w),
        mix(a.edge, b.edge, w),
        mix(a.shadow, b.shadow, w),
        mix(a.light_a, b.light_a, w),
        mix(a.light_b, b.light_b, w),
        mix(a.dark_a, b.dark_a, w),
        mix(a.dark_b, b.dark_b, w),
    );
}

fn field_group(p: vec2f, grp: Group) -> Field {
    let first = u32(grp.params.y);
    let count = max(u32(grp.params.z), 1u);
    var acc = field_at(first, p);
    let spacing = grp.params.x;
    for (var i = 1u; i < count; i++) {
        let b = field_at(first + i, p);
        let w = smin_w(acc.dg.x, b.dg.x, spacing);
        acc = mix_field(acc, b, w.y);
        acc.dg.x = w.x;
    }
    return acc;
}

fn mip_size(mip: f32) -> vec2f {
    let i = u32(clamp(floor(mip + 1e-4), 0.0, 5.0));
    switch i {
        case 0u: { return max(globals.mips[0].xy, vec2f(1.0)); }
        case 1u: { return max(globals.mips[1].xy, vec2f(1.0)); }
        case 2u: { return max(globals.mips[2].xy, vec2f(1.0)); }
        case 3u: { return max(globals.mips[3].xy, vec2f(1.0)); }
        case 4u: { return max(globals.mips[4].xy, vec2f(1.0)); }
        default: { return max(globals.mips[5].xy, vec2f(1.0)); }
    }
}

fn bspline(uv: vec2f, mip: f32) -> vec3f {
    let size = mip_size(mip);
    let t = uv * size - 0.5;
    let i = floor(t);
    let f = t - i;
    let f2 = f * f;
    let f3 = f2 * f;
    let w0 = (1.0 - f) * (1.0 - f) * (1.0 - f) / 6.0;
    let w1 = (3.0 * f3 - 6.0 * f2 + 4.0) / 6.0;
    let w2 = (-3.0 * f3 + 3.0 * f2 + 3.0 * f + 1.0) / 6.0;
    let w3 = f3 / 6.0;
    let g0 = w0 + w1;
    let g1 = w2 + w3;
    let h0 = (i - 0.5 + w1 / max(g0, vec2f(1e-4))) / size;
    let h1 = (i + 1.5 + w3 / max(g1, vec2f(1e-4))) / size;
    let a = textureSampleLevel(pyr, samp, vec2f(h0.x, h0.y), mip).rgb;
    let b = textureSampleLevel(pyr, samp, vec2f(h1.x, h0.y), mip).rgb;
    let c = textureSampleLevel(pyr, samp, vec2f(h0.x, h1.y), mip).rgb;
    let d = textureSampleLevel(pyr, samp, vec2f(h1.x, h1.y), mip).rgb;
    return g0.y * (g0.x * a + g1.x * b) + g1.y * (g0.x * c + g1.x * d);
}

fn frost(q: vec2f, sigma: f32) -> vec3f {
    let uv = clamp(q * globals.viewport.zw, vec2f(0.0), vec2f(1.0));
    let sharp = textureSampleLevel(src, samp, uv, 0.0).rgb;
    let level = log2(max(sigma, 1e-4) / 1.9) + 1.0;
    if level <= 0.0 {
        return sharp;
    }
    if level < 1.0 {
        return mix(sharp, bspline(uv, 0.0), level);
    }
    let top = max(globals.misc.y, 1.0);
    let l = min(level, top);
    let lo = min(floor(l), top - 1.0);
    let below = max(lo - 1.0, 0.0);
    return mix(bspline(uv, below), bspline(uv, lo), clamp(l - lo, 0.0, 1.0));
}

fn bevel_slope(t: f32) -> f32 {
    let u = clamp(1.0 - t, 0.0, 1.0);
    let u3 = u * u * u;
    return u3 * pow(max(1.0 - u3 * u, 1e-5), -0.75);
}

fn refract_offset(slope: f32, eta: f32) -> f32 {
    let theta = atan(slope);
    let bent = asin(clamp(sin(theta) / max(eta, 1.01), -1.0, 1.0));
    return tan(theta - bent);
}

fn cap_reach(t: f32) -> f32 {
    let u = clamp(t, 0.0, 1.0);
    return 1.0 - sqrt(max(u * (2.0 - u), 0.0));
}

fn erf_approx(x: f32) -> f32 {
    let c = clamp(x, -4.0, 4.0);
    return tanh(c * (1.1283792 + 0.1003 * c * c));
}

fn phi(x: f32, sigma: f32) -> f32 {
    return 0.5 + 0.5 * erf_approx(x / (max(sigma, 1e-3) * 1.4142135));
}

fn encode(c: vec3f) -> vec3f {
    return pow(max(c, vec3f(0.0)), vec3f(1.0 / 2.2));
}

fn decode(c: vec3f) -> vec3f {
    return pow(max(c, vec3f(0.0)), vec3f(2.2));
}

fn blend_lum(c: vec3f) -> f32 {
    return dot(c, vec3f(0.3, 0.59, 0.11));
}

fn luminance(c: vec3f) -> f32 {
    return dot(c, vec3f(0.2126, 0.7152, 0.0722));
}

fn set_lum(c: vec3f, l: f32) -> vec3f {
    var x = c + vec3f(l - blend_lum(c));
    let lx = blend_lum(x);
    let lo = min(min(x.r, x.g), x.b);
    let hi = max(max(x.r, x.g), x.b);
    if lo < 0.0 {
        x = vec3f(lx) + (x - vec3f(lx)) * lx / max(lx - lo, 1e-5);
    }
    if hi > 1.0 {
        x = vec3f(lx) + (x - vec3f(lx)) * (1.0 - lx) / max(hi - lx, 1e-5);
    }
    return x;
}

fn tone(c: vec3f, a: vec4f, b: vec4f) -> vec3f {
    var x = min(c + vec3f(a.x), vec3f(1.0));
    x = mix(x, set_lum(x, a.y), a.z);
    x = mix(x, vec3f(1.0), a.w);
    x = mix(x, min(x, vec3f(b.x)), b.y);
    return x;
}

fn inner_shadow(p: vec2f, grp: Group, offset: vec2f, grow: f32, sigma: f32) -> f32 {
    let hole = sdg_group(p - offset, grp).x - grow;
    return phi(hole, sigma);
}

@fragment
fn fs_glass(v: Varyings) -> @location(0) vec4f {
    let p = v.pos.xy;
    let pt = max(globals.misc.x, 1.0);
    let grp = groups[v.group];
    let field = field_group(p, grp);
    let glen = max(length(field.dg.yz), 1e-3);
    let d = field.dg.x / glen;
    let n = field.dg.yz / glen;
    let cov = clamp(0.5 - d, 0.0, 1.0);

    var dark = 0.0;
    if cov < 1.0 {
        let center_uv = clamp(field.center * globals.viewport.zw, vec2f(0.0), vec2f(1.0));
        let stats = textureSampleLevel(pyr, samp, center_uv, max(globals.misc.y - 4.0, 0.0));
        let mean = luminance(stats.rgb);
        let detail = sqrt(max(stats.a - mean * mean, 0.0));
        let adapt = mix(0.7, 1.6, smoothstep(0.02, 0.12, detail)) * mix(1.0, 0.65, smoothstep(0.5, 0.85, mean));
        var shadow = 0.0;
        if field.shadow.z > 0.0 {
            let shadow_d = sdg_group(p - vec2f(0.0, field.shadow.x), grp).x;
            shadow = field.shadow.z * adapt * (1.0 - phi(shadow_d, field.shadow.y));
        }
        var edge_dark = 0.0;
        if field.edge.y > 0.0 && d < 2.5 * pt {
            let under = encode(textureSampleLevel(src, samp, clamp(p * globals.viewport.zw, vec2f(0.0), vec2f(1.0)), 0.0).rgb);
            let burn = field.edge.y * clamp(1.0 - d / (1.25 * pt), 0.0, 1.0);
            let burnt = max(under - vec3f(burn), vec3f(0.0));
            let darkening = 1.0 - luminance(decode(burnt)) / max(luminance(decode(under)), 1e-4);
            edge_dark = min(darkening, 0.45) * smoothstep(0.12, 0.45, luminance(under));
        }
        dark = 1.0 - (1.0 - clamp(shadow, 0.0, 1.0)) * (1.0 - clamp(edge_dark, 0.0, 1.0));
        dark *= 1.0 - cov;
    }
    if cov <= 0.0 {
        return vec4f(0.0, 0.0, 0.0, dark);
    }

    let depth = max(field.depth, 1.0);
    let t_cap = clamp(-d / max(field.cap, 1.0), 0.0, 1.0);
    let t_bevel = clamp(-d / depth, 0.0, 1.0);
    let slope = bevel_slope(t_bevel);
    let disp = field.optics.z * 0.25;
    let reach = field.optics.x * depth;
    let cap = field.bend * cap_reach(t_cap);
    // The cap bends the whole rim. Snell only outruns it on the steep lip, and that is
    // the only place the channels separate.
    let off_g = max(cap, reach * refract_offset(slope, ETA));
    let off_r = max(cap, reach * refract_offset(slope, max(ETA - disp, 1.05)));
    let off_b = max(cap, reach * refract_offset(slope, ETA + disp));
    let sigma = max(field.optics.w, 0.0);
    // Outward normal, so subtracting it samples back toward the interior: a magnifying bead.
    let col = vec3f(
        frost(p - n * off_r, sigma).r,
        frost(p - n * off_g, sigma).g,
        frost(p - n * off_b, sigma).b,
    );

    var g = encode(col);
    let center_uv = clamp(field.center * globals.viewport.zw, vec2f(0.0), vec2f(1.0));
    let bg = luminance(encode(textureSampleLevel(pyr, samp, center_uv, max(globals.misc.y - 1.0, 0.0)).rgb));
    // misc.z > 0.5 is the dark scheme. Adaptivity 0 follows the scheme; 1 flips with the backdrop.
    let scheme_edge = select(-0.2, 1.2, globals.misc.z > 0.5);
    let flip = mix(scheme_edge, 0.36, field.optics.y);
    let lightness = smoothstep(flip - 0.06, flip + 0.06, bg);
    g = mix(tone(g, field.dark_a, field.dark_b), tone(g, field.light_a, field.light_b), lightness);

    // One line, about a quarter of a point, brightest toward the light and weaker opposite.
    let facing = dot(n, globals.light.xy);
    let splay = field.lighting.x;
    let lit = splay + (1.0 - splay) * pow(max(facing, 0.0), 2.0);
    let opposite = splay + (0.4 - splay) * pow(max(-facing, 0.0), 2.0);
    let dir = select(opposite, lit, facing > 0.0);
    let line = exp(d / (0.25 * pt * (1.0 + splay)));
    let y = blend_lum(g);
    let vivid = vec3f(y) + (g - vec3f(y)) * 2.2;
    let highlight = min(vivid * 1.45 + vec3f(0.05), vec3f(1.0));
    g = mix(g, highlight, clamp(line * dir * field.lighting.y * 2.5, 0.0, 1.0));

    if -d < 48.0 * pt {
        let o = KIT_OFFSET * pt;
        let away = -globals.light.xy * o;
        if field.lighting.z > 0.0 {
            let rims = inner_shadow(p, grp, away, o, 5.0 * pt) + inner_shadow(p, grp, -away, o, 5.0 * pt);
            g = g + vec3f(field.lighting.z * rims);
        }
        if field.lighting.w > 0.0 {
            g = g - vec3f(field.lighting.w * inner_shadow(p, grp, away, o, 12.0 * pt));
        }
    }

    g = clamp(g, vec3f(0.0), vec3f(1.0));
    let a = cov;
    return vec4f(decode(g) * a, a + dark);
}
