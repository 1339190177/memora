// Survey chart drawn under the glass: hard color bands, a moving white diagonal,
// and thin horizontal hairs. Bands make refraction readable; hairs make frost readable.

struct Backdrop {
    size: vec2f,
    shift: f32,
    _pad: f32,
}

@group(0) @binding(0) var<uniform> back: Backdrop;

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

@fragment
fn fs(v: Varyings) -> @location(0) vec4f {
    let p = v.pos.xy;
    let colors = array<vec3f, 6>(
        vec3f(0.93, 0.29, 0.25),
        vec3f(0.96, 0.62, 0.18),
        vec3f(0.98, 0.86, 0.28),
        vec3f(0.30, 0.75, 0.45),
        vec3f(0.22, 0.55, 0.95),
        vec3f(0.62, 0.36, 0.86),
    );
    let band = p.x / 56.0 + back.shift * 3.0;
    let idx = u32(abs(floor(band))) % 6u;
    var col = colors[idx];
    let hair = abs(fract(p.y / 9.0) - 0.5);
    if hair > 0.42 {
        col = mix(col, vec3f(1.0), 0.28);
    }
    let line = abs(p.y - (p.x * 0.38 + 28.0 + back.shift * 70.0));
    if line < 1.6 {
        col = vec3f(0.98, 0.98, 1.0);
    }
    return vec4f(col, 1.0);
}
