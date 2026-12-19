// Backdrops under the glass. Scene 0 is the survey chart. Scenes 1–3 are the
// desktop screens the material has to survive: a library, a project with the
// chat dock, and an inbox with a filter menu. Layout numbers match desktop_scene.

struct Backdrop {
    size: vec2f,
    shift: f32,
    scene: f32,
    scale: f32,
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

fn cover(p: vec2f, origin: vec2f, size: vec2f, radius: f32) -> f32 {
    let q = abs(p - (origin + size * 0.5)) - size * 0.5 + vec2f(radius);
    let dist = length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - radius;
    return 1.0 - smoothstep(0.0, 1.25, dist);
}

fn paint(col: vec3f, ink: vec3f, mask: f32) -> vec3f {
    return mix(col, ink, clamp(mask, 0.0, 1.0));
}

fn blob(uv: vec2f, at: vec2f, radius: f32) -> f32 {
    let aspect = back.size.x / max(back.size.y, 1.0);
    let d = length((uv - at) * vec2f(aspect, 1.0));
    return smoothstep(radius, 0.0, d);
}

fn wash(uv: vec2f) -> vec3f {
    var col = vec3f(0.957, 0.973, 0.988);
    col = mix(col, vec3f(0.557, 0.914, 0.875), blob(uv, vec2f(0.02, 0.0), 0.72) * 0.28);
    col = mix(col, vec3f(0.706, 0.737, 1.000), blob(uv, vec2f(1.02, 0.04), 0.62) * 0.22);
    col = mix(col, vec3f(1.000, 0.890, 0.773), blob(uv, vec2f(0.48, 0.78), 0.55) * 0.20);
    col = mix(col, vec3f(0.706, 0.890, 1.000), blob(uv, vec2f(0.08, 1.05), 0.60) * 0.18);
    return col;
}

fn chart(p: vec2f) -> vec3f {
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
    return col;
}

fn library(p: vec2f) -> vec3f {
    let pt = max(back.scale, 1.0);
    let width = back.size.x / pt;
    let height = back.size.y / pt;
    var col = wash(p / back.size);
    let ink = vec3f(0.078, 0.169, 0.271);
    let muted = vec3f(0.318, 0.404, 0.478);
    let accent = vec3f(0.000, 0.455, 0.494);
    col = paint(col, ink, cover(p, vec2f(36.0, 36.0) * pt, vec2f(92.0, 12.0) * pt, 4.0 * pt));
    col = paint(col, accent, cover(p, vec2f(140.0, 36.0) * pt, vec2f(22.0, 12.0) * pt, 4.0 * pt));
    col = paint(col, muted, cover(p, vec2f(52.0, 96.0) * pt, vec2f(108.0, 8.0) * pt, 3.0 * pt) * 0.7);

    let pitch = 58.0;
    let origin = 112.0;
    let period = pitch * 6.0;
    for (var i = 0u; i < 6u; i = i + 1u) {
        let y = origin + fract((f32(i) * pitch - back.shift * 24.0) / period) * period;
        if y > height - 40.0 {
            continue;
        }
        let row = cover(p, vec2f(28.0, y) * pt, vec2f(248.0, 50.0) * pt, 14.0 * pt);
        col = mix(col, vec3f(0.93, 0.96, 0.98), row * 0.95);
        col = paint(col, accent, row * cover(p, vec2f(42.0, y + 16.0) * pt, vec2f(18.0, 18.0) * pt, 5.0 * pt));
        let title_w = 78.0 + f32(i % 3u) * 28.0;
        col = paint(col, ink, row * cover(p, vec2f(72.0, y + 13.0) * pt, vec2f(title_w, 8.0) * pt, 3.0 * pt));
        col = paint(col, muted, row * cover(p, vec2f(72.0, y + 28.0) * pt, vec2f(86.0, 6.0) * pt, 3.0 * pt));
    }
    col = paint(col, muted, cover(p, vec2f(44.0, height - 36.0) * pt, vec2f(72.0, 8.0) * pt, 3.0 * pt));

    let feed_x = 314.0;
    let feed_w = max(width - feed_x - 36.0, 40.0);
    col = paint(col, ink, cover(p, vec2f(feed_x + 24.0, 48.0) * pt, vec2f(148.0, 16.0) * pt, 5.0 * pt));
    col = paint(col, muted, cover(p, vec2f(feed_x + 24.0, 74.0) * pt, vec2f(min(feed_w, 220.0), 8.0) * pt, 3.0 * pt));
    for (var i = 0u; i < 4u; i = i + 1u) {
        let y = 108.0 + f32(i) * 96.0;
        if y + 80.0 < height {
            let card = cover(p, vec2f(feed_x + 16.0, y) * pt, vec2f(feed_w, 82.0) * pt, 16.0 * pt);
            col = mix(col, vec3f(0.76, 0.87, 0.92), card * 0.96);
            let kinds = array<vec3f, 4>(
                vec3f(0.475, 0.314, 0.682),
                vec3f(0.694, 0.392, 0.173),
                vec3f(0.196, 0.384, 0.651),
                accent,
            );
            col = paint(col, kinds[i], card * cover(p, vec2f(feed_x + 32.0, y + 18.0) * pt, vec2f(6.0, 36.0) * pt, 3.0 * pt));
            let title_w = min(feed_w - 70.0, 150.0 + f32(i) * 40.0);
            col = paint(col, ink, card * cover(p, vec2f(feed_x + 52.0, y + 22.0) * pt, vec2f(title_w, 10.0) * pt, 4.0 * pt));
            col = paint(col, muted, card * cover(p, vec2f(feed_x + 52.0, y + 42.0) * pt, vec2f(min(feed_w - 80.0, 210.0), 7.0) * pt, 3.0 * pt));
            col = paint(col, muted, card * cover(p, vec2f(feed_x + 52.0, y + 56.0) * pt, vec2f(min(feed_w - 120.0, 140.0), 7.0) * pt, 3.0 * pt));
        }
    }
    return col;
}

fn workspace(p: vec2f) -> vec3f {
    let pt = max(back.scale, 1.0);
    let width = back.size.x / pt;
    let height = back.size.y / pt;
    var col = wash(p / back.size);
    let ink = vec3f(0.078, 0.169, 0.271);
    let muted = vec3f(0.318, 0.404, 0.478);
    let accent = vec3f(0.000, 0.455, 0.494);
    let q = p / pt;
    if q.y < 60.0 {
        col = mix(col, vec3f(1.0), 0.42);
    }
    if abs(q.y - 60.0) < 0.7 {
        col = mix(col, vec3f(0.75, 0.84, 0.90), 0.55);
    }
    col = paint(col, accent, cover(p, vec2f(28.0, 14.0) * pt, vec2f(32.0, 32.0) * pt, 10.0 * pt));
    col = paint(col, ink, cover(p, vec2f(112.0, 24.0) * pt, vec2f(88.0, 10.0) * pt, 4.0 * pt) * 0.85);
    let tools_w = 148.0 + 8.0 + 4.0 * 36.0 + 4.0 * 8.0;
    let tools_left = width - 24.0 - tools_w;
    col = paint(col, ink, cover(p, vec2f(tools_left + 28.0, 26.0) * pt, vec2f(78.0, 8.0) * pt, 3.0 * pt) * 0.8);
    for (var i = 0u; i < 4u; i = i + 1u) {
        let x = tools_left + 148.0 + 8.0 + 14.0 + f32(i) * 44.0;
        col = paint(col, muted, cover(p, vec2f(x, 26.0) * pt, vec2f(8.0, 8.0) * pt, 2.0 * pt));
    }

    let pane_w = clamp(width * 0.36, 240.0, 380.0);
    let pane_h = min(max(height - 108.0, 160.0), height - 104.0);
    let dock_x = width - 20.0 - pane_w;
    let dock_y = 84.0;
    let text_w = max(dock_x - 72.0, 40.0);
    col = paint(col, ink, cover(p, vec2f(40.0, 92.0) * pt, vec2f(min(text_w, 220.0), 18.0) * pt, 5.0 * pt));
    col = paint(col, muted, cover(p, vec2f(40.0, 118.0) * pt, vec2f(min(text_w, 160.0), 8.0) * pt, 3.0 * pt));
    for (var i = 0u; i < 7u; i = i + 1u) {
        let y = 156.0 + f32(i) * 36.0;
        if y < height - 28.0 {
            let line_w = text_w * (0.55 + 0.4 * abs(fract(f32(i) * 0.37) - 0.5));
            col = paint(col, ink, cover(p, vec2f(40.0, y) * pt, vec2f(line_w, 8.0) * pt, 3.0 * pt) * 0.72);
        }
    }

    let pitch = 72.0;
    let period = pitch * 5.0;
    for (var i = 0u; i < 5u; i = i + 1u) {
        let y = dock_y + 28.0 + fract((f32(i) * pitch - back.shift * 24.0) / period) * period;
        if y + 56.0 < dock_y + pane_h - 64.0 {
            let mine = i % 2u == 0u;
            let bubble_w = pane_w * (0.62 + f32(i % 3u) * 0.08);
            let x = select(dock_x + 16.0, dock_x + pane_w - 16.0 - bubble_w, mine);
            let bubble = cover(p, vec2f(x, y) * pt, vec2f(bubble_w, 48.0) * pt, 16.0 * pt);
            let fill = select(vec3f(0.82, 0.87, 0.91), vec3f(0.55, 0.84, 0.82), mine);
            col = mix(col, fill, bubble);
            col = paint(col, select(ink, vec3f(0.02, 0.28, 0.32), mine), bubble * cover(p, vec2f(x + 14.0, y + 18.0) * pt, vec2f(bubble_w * 0.62, 9.0) * pt, 3.0 * pt));
        }
    }

    col = paint(col, muted, cover(p, vec2f(dock_x + 36.0, dock_y + pane_h - 42.0) * pt, vec2f(96.0, 8.0) * pt, 3.0 * pt) * 0.75);
    if tools_left - 280.0 > 180.0 {
        let track_w = min(240.0, tools_left - 280.0 - 24.0);
        let track_x = 280.0 + (tools_left - 280.0 - track_w) * 0.5;
        col = mix(col, vec3f(0.58, 0.74, 0.78), cover(p, vec2f(track_x, 12.0) * pt, vec2f(track_w, 36.0) * pt, 18.0 * pt) * 0.92);
        for (var i = 0u; i < 3u; i = i + 1u) {
            let label_w = 36.0 + f32(i) * 8.0;
            col = paint(col, select(muted, ink, i == 0u), cover(p, vec2f(track_x + 18.0 + f32(i) * (track_w / 3.0), 25.0) * pt, vec2f(label_w, 9.0) * pt, 3.0 * pt));
        }
    }
    return col;
}

fn inbox(p: vec2f) -> vec3f {
    let pt = max(back.scale, 1.0);
    let width = back.size.x / pt;
    let height = back.size.y / pt;
    var col = wash(p / back.size);
    let ink = vec3f(0.078, 0.169, 0.271);
    let muted = vec3f(0.318, 0.404, 0.478);
    let accent = vec3f(0.000, 0.455, 0.494);
    let pane_w = min(width * 0.48, 380.0);
    let pane_x = 28.0;
    let pane_y = 24.0;
    let pane_h = height - 48.0;
    col = paint(col, ink, cover(p, vec2f(pane_x + 20.0, pane_y + 18.0) * pt, vec2f(88.0, 14.0) * pt, 4.0 * pt));
    col = paint(col, accent, cover(p, vec2f(pane_x + pane_w - 78.0, pane_y + 18.0) * pt, vec2f(52.0, 14.0) * pt, 7.0 * pt));
    col = paint(col, muted, cover(p, vec2f(pane_x + 36.0, pane_y + 72.0) * pt, vec2f(100.0, 8.0) * pt, 3.0 * pt) * 0.7);

    let kinds = array<vec3f, 4>(
        vec3f(0.475, 0.314, 0.682),
        vec3f(0.694, 0.392, 0.173),
        vec3f(0.196, 0.384, 0.651),
        accent,
    );
    let pitch = 64.0;
    let origin = pane_y + 112.0;
    let period = pitch * 6.0;
    for (var i = 0u; i < 6u; i = i + 1u) {
        let y = origin + fract((f32(i) * pitch - back.shift * 24.0) / period) * period;
        if y < pane_y + pane_h - 28.0 {
            let row = cover(p, vec2f(pane_x + 16.0, y) * pt, vec2f(pane_w - 32.0, 52.0) * pt, 14.0 * pt);
            col = mix(col, vec3f(0.88, 0.93, 0.96), row * 0.95);
            col = paint(col, kinds[i % 4u], row * cover(p, vec2f(pane_x + 30.0, y + 18.0) * pt, vec2f(16.0, 16.0) * pt, 8.0 * pt));
            let title_w = min(pane_w - 100.0, 120.0 + f32(i % 3u) * 36.0);
            col = paint(col, ink, row * cover(p, vec2f(pane_x + 56.0, y + 12.0) * pt, vec2f(title_w, 8.0) * pt, 3.0 * pt));
            col = paint(col, muted, row * cover(p, vec2f(pane_x + 56.0, y + 28.0) * pt, vec2f(90.0, 6.0) * pt, 3.0 * pt));
        }
    }

    let menu_x = pane_x + pane_w - 16.0;
    let menu_y = 132.0;
    let menu_w = 196.0;
    let menu_h = 188.0;
    if menu_x + menu_w < width - 8.0 {
        for (var i = 0u; i < 4u; i = i + 1u) {
            let y = menu_y + 16.0 + f32(i) * 42.0;
            let picked = i == 1u;
            let row = cover(p, vec2f(menu_x + 10.0, y) * pt, vec2f(menu_w - 20.0, 34.0) * pt, 10.0 * pt);
            col = mix(col, select(vec3f(0.90, 0.94, 0.97), vec3f(0.72, 0.93, 0.91), picked), row);
            col = paint(col, select(ink, accent, picked), row * cover(p, vec2f(menu_x + 24.0, y + 12.0) * pt, vec2f(96.0 - f32(i) * 12.0, 9.0) * pt, 3.0 * pt));
        }
    }
    return col;
}

@fragment
fn fs(v: Varyings) -> @location(0) vec4f {
    let scene = u32(back.scene + 0.5);
    var col = chart(v.pos.xy);
    if scene == 1u {
        col = library(v.pos.xy);
    } else if scene == 2u {
        col = workspace(v.pos.xy);
    } else if scene == 3u {
        col = inbox(v.pos.xy);
    }
    return vec4f(col, 1.0);
}
