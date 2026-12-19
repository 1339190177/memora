// Liquid glass over the frame already drawn. The snapshot is BGRA8Unorm, so
// samples are encoded. The pyramid stores linear light. Tone stays encoded,
// and the target is BGRA8Unorm, so the fragment writes encoded values.

struct GlassGpu {
  float2 origin;
  float2 size;
  float2 mask_origin;
  float2 mask_size;
  float radius;
  float scale;
  uint regular;
  uint dark;
};

struct GlassGlobals {
  float2 viewport;
  float scale;
  float mip_count;
  float2 mips[6];
};

struct GlassDown {
  float2 src_size;
  float2 dst_size;
};

struct GlassVaryings {
  float4 position [[position]];
  uint glass_id [[flat]];
};

struct GlassFullVaryings {
  float4 position [[position]];
};

vertex GlassFullVaryings glass_fullscreen_vertex(uint vertex_id [[vertex_id]]) {
  float2 xy = float2(float((vertex_id << 1) & 2u), float(vertex_id & 2u));
  GlassFullVaryings out;
  out.position = float4(xy * 2.0 - 1.0, 0.0, 1.0);
  return out;
}

float glass_luma(float3 c) {
  return dot(c, float3(0.2126, 0.7152, 0.0722));
}

float3 glass_decode(float3 c) {
  return pow(max(c, float3(0.0)), float3(2.2));
}

float3 glass_encode(float3 c) {
  return pow(max(c, float3(0.0)), float3(1.0 / 2.2));
}

float4 glass_tap(texture2d<float> src, sampler samp, float2 uv, bool first) {
  float4 c = src.sample(samp, uv);
  if (first) {
    float3 linear = glass_decode(c.rgb);
    float y = glass_luma(linear);
    return float4(linear, y * y);
  }
  return c;
}

float4 glass_down13(texture2d<float> src, sampler samp, constant GlassDown &down,
                    float2 uv, bool first) {
  float2 t = 1.0 / down.src_size;
  float4 a = glass_tap(src, samp, uv + t * float2(-2.0, -2.0), first);
  float4 b = glass_tap(src, samp, uv + t * float2(0.0, -2.0), first);
  float4 c = glass_tap(src, samp, uv + t * float2(2.0, -2.0), first);
  float4 d = glass_tap(src, samp, uv + t * float2(-1.0, -1.0), first);
  float4 e = glass_tap(src, samp, uv + t * float2(1.0, -1.0), first);
  float4 f = glass_tap(src, samp, uv + t * float2(-2.0, 0.0), first);
  float4 g = glass_tap(src, samp, uv, first);
  float4 h = glass_tap(src, samp, uv + t * float2(2.0, 0.0), first);
  float4 i = glass_tap(src, samp, uv + t * float2(-1.0, 1.0), first);
  float4 j = glass_tap(src, samp, uv + t * float2(1.0, 1.0), first);
  float4 k = glass_tap(src, samp, uv + t * float2(-2.0, 2.0), first);
  float4 l = glass_tap(src, samp, uv + t * float2(0.0, 2.0), first);
  float4 m = glass_tap(src, samp, uv + t * float2(2.0, 2.0), first);
  return (d + e + i + j) * 0.125 + g * 0.125 + (b + f + h + l) * 0.0625 +
         (a + c + k + m) * 0.03125;
}

fragment float4 glass_down_first(GlassFullVaryings in [[stage_in]],
                                 texture2d<float> src [[texture(0)]],
                                 sampler samp [[sampler(0)]],
                                 constant GlassDown &down [[buffer(0)]]) {
  float2 uv = in.position.xy / down.dst_size;
  return glass_down13(src, samp, down, uv, true);
}

fragment float4 glass_down_next(GlassFullVaryings in [[stage_in]],
                                texture2d<float> src [[texture(0)]],
                                sampler samp [[sampler(0)]],
                                constant GlassDown &down [[buffer(0)]]) {
  float2 uv = in.position.xy / down.dst_size;
  return glass_down13(src, samp, down, uv, false);
}

vertex GlassVaryings glass_vertex(uint vertex_id [[vertex_id]],
                                  uint glass_id [[instance_id]],
                                  constant GlassGpu *glasses [[buffer(0)]],
                                  constant GlassGlobals &globals [[buffer(1)]]) {
  GlassGpu glass = glasses[glass_id];
  float margin = 32.0 * max(glass.scale, 1.0);
  float2 unit = float2(float(vertex_id & 1u), 0.5 * float(vertex_id & 2u));
  float2 pixel = glass.origin - margin + unit * (glass.size + margin * 2.0);
  float2 ndc = pixel / globals.viewport * float2(2.0, -2.0) + float2(-1.0, 1.0);
  GlassVaryings out;
  out.position = float4(ndc, 0.0, 1.0);
  out.glass_id = glass_id;
  return out;
}

float2 glass_smooth_corner(float radius, float smoothing, float budget) {
  radius = min(radius, budget);
  if (radius <= 0.0) {
    return float2(0.0, 2.0);
  }
  float room = max(budget / radius - 1.0, 0.0);
  float s = min(clamp(smoothing, 0.0, 1.0), room);
  float extent = radius * (1.0 + 0.42 * s + 0.18 * s * s);
  float exponent = 2.0 + 0.95 * s + 0.6 * s * s;
  return float2(extent, exponent);
}

float3 glass_sdg(float2 p, float2 half_size, float radius, float exponent, float soft) {
  float2 sg = select(float2(-1.0), float2(1.0), p >= float2(0.0));
  float2 w = abs(p) - (half_size - float2(radius));
  float g = max(w.x, w.y);
  if (g > 0.0) {
    float2 q = max(w, float2(1e-4));
    if (abs(exponent - 2.0) < 0.02) {
      float len = max(length(q), 1e-4);
      return float3(len - radius, sg * q / len);
    }
    float l = pow(pow(q.x, exponent) + pow(q.y, exponent), 1.0 / exponent);
    float2 grad = pow(q / max(l, 1e-4), float2(exponent - 1.0));
    float gl = max(length(grad), 1e-4);
    return float3((l - radius) / gl, sg * grad / gl);
  }
  float2 e = exp((w - float2(g)) / max(soft, 1e-3));
  return float3(g - radius, sg * normalize(e));
}

float2 glass_mip_size(constant GlassGlobals &globals, float mip) {
  uint i = uint(clamp(floor(mip + 1e-4), 0.0, 5.0));
  return max(globals.mips[i], float2(1.0));
}

float3 glass_bspline(texture2d<float> pyr, sampler samp, constant GlassGlobals &globals,
                     float2 uv, float mip) {
  float2 size = glass_mip_size(globals, mip);
  float2 t = uv * size - 0.5;
  float2 i = floor(t);
  float2 f = t - i;
  float2 f2 = f * f;
  float2 f3 = f2 * f;
  float2 w0 = (1.0 - f) * (1.0 - f) * (1.0 - f) / 6.0;
  float2 w1 = (3.0 * f3 - 6.0 * f2 + 4.0) / 6.0;
  float2 w2 = (-3.0 * f3 + 3.0 * f2 + 3.0 * f + 1.0) / 6.0;
  float2 w3 = f3 / 6.0;
  float2 g0 = w0 + w1;
  float2 g1 = w2 + w3;
  float2 h0 = (i - 0.5 + w1 / max(g0, float2(1e-4))) / size;
  float2 h1 = (i + 1.5 + w3 / max(g1, float2(1e-4))) / size;
  float3 a = pyr.sample(samp, float2(h0.x, h0.y), level(mip)).rgb;
  float3 b = pyr.sample(samp, float2(h1.x, h0.y), level(mip)).rgb;
  float3 c = pyr.sample(samp, float2(h0.x, h1.y), level(mip)).rgb;
  float3 d = pyr.sample(samp, float2(h1.x, h1.y), level(mip)).rgb;
  return g0.y * (g0.x * a + g1.x * b) + g1.y * (g0.x * c + g1.x * d);
}

float3 glass_frost(texture2d<float> src, texture2d<float> pyr, sampler samp,
                   constant GlassGlobals &globals, float2 q, float sigma) {
  float2 uv = clamp(q / globals.viewport, float2(0.0), float2(1.0));
  float3 sharp = glass_decode(src.sample(samp, uv).rgb);
  float level_f = log2(max(sigma, 1e-4) / 1.9) + 1.0;
  if (level_f <= 0.0) {
    return sharp;
  }
  if (level_f < 1.0) {
    return mix(sharp, glass_bspline(pyr, samp, globals, uv, 0.0), level_f);
  }
  float top = max(globals.mip_count, 1.0);
  float l = min(level_f, top);
  float lo = min(floor(l), top - 1.0);
  float below = max(lo - 1.0, 0.0);
  return mix(glass_bspline(pyr, samp, globals, uv, below),
             glass_bspline(pyr, samp, globals, uv, lo), clamp(l - lo, 0.0, 1.0));
}

float glass_bevel_slope(float t) {
  float u = clamp(1.0 - t, 0.0, 1.0);
  float u3 = u * u * u;
  return u3 * pow(max(1.0 - u3 * u, 1e-5), -0.75);
}

float glass_refract_offset(float slope, float eta) {
  float theta = atan(slope);
  float bent = asin(clamp(sin(theta) / max(eta, 1.01), -1.0, 1.0));
  return tan(theta - bent);
}

float glass_cap_reach(float t) {
  float u = clamp(t, 0.0, 1.0);
  return 1.0 - sqrt(max(u * (2.0 - u), 0.0));
}

float glass_erf(float x) {
  float c = clamp(x, -4.0, 4.0);
  return tanh(c * (1.1283792 + 0.1003 * c * c));
}

float glass_phi(float x, float sigma) {
  return 0.5 + 0.5 * glass_erf(x / (max(sigma, 1e-3) * 1.4142135));
}

float glass_blend_lum(float3 c) {
  return dot(c, float3(0.3, 0.59, 0.11));
}

float glass_luminance(float3 c) {
  return dot(c, float3(0.2126, 0.7152, 0.0722));
}

float3 glass_set_lum(float3 c, float l) {
  float3 x = c + float3(l - glass_blend_lum(c));
  float lx = glass_blend_lum(x);
  float lo = min(min(x.r, x.g), x.b);
  float hi = max(max(x.r, x.g), x.b);
  if (lo < 0.0) {
    x = float3(lx) + (x - float3(lx)) * lx / max(lx - lo, 1e-5);
  }
  if (hi > 1.0) {
    x = float3(lx) + (x - float3(lx)) * (1.0 - lx) / max(hi - lx, 1e-5);
  }
  return x;
}

float3 glass_tone(float3 c, float4 a, float4 b) {
  float3 x = min(c + float3(a.x), float3(1.0));
  x = mix(x, glass_set_lum(x, a.y), a.z);
  x = mix(x, float3(1.0), a.w);
  x = mix(x, min(x, float3(b.x)), b.y);
  return x;
}

fragment float4 glass_fragment(GlassVaryings in [[stage_in]],
                               constant GlassGpu *glasses [[buffer(0)]],
                               constant GlassGlobals &globals [[buffer(1)]],
                               texture2d<float> src [[texture(0)]],
                               texture2d<float> pyr [[texture(1)]],
                               sampler samp [[sampler(0)]]) {
  GlassGpu glass = glasses[in.glass_id];
  float2 p = in.position.xy;
  if (p.x < glass.mask_origin.x || p.y < glass.mask_origin.y ||
      p.x > glass.mask_origin.x + glass.mask_size.x ||
      p.y > glass.mask_origin.y + glass.mask_size.y) {
    discard_fragment();
  }

  float pt = max(glass.scale, 1.0);
  float2 half_size = glass.size * 0.5;
  float budget = min(half_size.x, half_size.y);
  float2 corner = glass_smooth_corner(glass.radius, 0.6, budget);
  float2 sdf_half = max(half_size, float2(corner.x));
  float2 center = glass.origin + half_size;
  float soft = max(glass.radius * 0.35, 1.0);
  float3 dg = glass_sdg(p - center, sdf_half, corner.x, corner.y, soft);
  float glen = max(length(dg.yz), 1e-3);
  float d = dg.x / glen;
  float2 n = dg.yz / glen;
  float cov = clamp(0.5 - d, 0.0, 1.0);

  bool regular = glass.regular != 0u;
  float frost = (regular ? 11.0 : 2.0) * 0.5 * pt;
  float bend = (regular ? 14.0 : 11.0) * pt;
  float depth = max((regular ? 16.0 : 14.0) * pt, 1.0);
  float refraction = regular ? 0.55 : 0.75;
  float dispersion = regular ? 0.05 : 0.1;
  float specular = regular ? 0.24 : 0.22;
  float splay = regular ? 0.16 : 0.18;
  float rim = regular ? 0.11 : 0.1;
  float rim_shade = regular ? 0.04 : 0.03;
  float edge = regular ? 0.06 : 0.05;
  float shadow_opacity = regular ? 0.11 : 0.07;
  float cap = max(0.52 * min(glass.radius, budget), 1.0);
  float adapt = regular ? 0.35 : 0.0;
  float4 light_a = regular ? float4(0.0, 0.92, 0.22, 0.1) : float4(0.063, 1.0, 0.04, 0.0);
  float4 light_b = regular ? float4(0.8, 0.06, 0.0, 0.0) : float4(1.0, 0.0, 0.0, 0.0);
  float4 dark_a = regular ? float4(0.03, 0.25, 0.2, 0.0) : float4(0.063, 1.0, 0.04, 0.0);
  float4 dark_b = regular ? float4(0.0, 0.25, 0.0, 0.0) : float4(1.0, 0.0, 0.0, 0.0);

  float dark = 0.0;
  if (cov < 1.0) {
    float2 center_uv = clamp(center / globals.viewport, float2(0.0), float2(1.0));
    float4 stats = pyr.sample(samp, center_uv, level(max(globals.mip_count - 4.0, 0.0)));
    float mean = glass_luminance(stats.rgb);
    float detail = sqrt(max(stats.a - mean * mean, 0.0));
    float adaptivity = mix(0.7, 1.6, smoothstep(0.02, 0.12, detail)) *
                       mix(1.0, 0.65, smoothstep(0.5, 0.85, mean));
    float shadow = 0.0;
    if (shadow_opacity > 0.0) {
      float3 shadow_dg = glass_sdg(p - center - float2(0.0, 7.0 * pt), sdf_half, corner.x,
                                   corner.y, soft);
      shadow = shadow_opacity * adaptivity * (1.0 - glass_phi(shadow_dg.x, 6.0 * pt));
    }
    float edge_dark = 0.0;
    if (edge > 0.0 && d < 2.5 * pt) {
      float3 under = src.sample(samp, clamp(p / globals.viewport, float2(0.0), float2(1.0))).rgb;
      // liquid-rust keeps this hairline at least one device pixel wide so the
      // outer edge antialiases instead of breaking into a second outline.
      float line_w = max(0.5 * pt, 1.0);
      float ring = clamp((0.5 - (d - line_w)) - cov, 0.0, 1.0);
      float burn = edge * (ring + clamp(1.0 - d / (1.25 * pt), 0.0, 1.0) * (1.0 - cov));
      float3 burnt = max(under - float3(burn), float3(0.0));
      float darkening = 1.0 - glass_luminance(glass_decode(burnt)) /
                                  max(glass_luminance(glass_decode(under)), 1e-4);
      edge_dark = min(darkening, 0.45) * smoothstep(0.12, 0.45, glass_luminance(under));
    }
    dark = 1.0 - (1.0 - clamp(shadow, 0.0, 1.0)) * (1.0 - clamp(edge_dark, 0.0, 1.0));
    dark *= 1.0 - cov;
  }
  if (cov <= 0.0) {
    return float4(0.0, 0.0, 0.0, dark);
  }

  float t_cap = clamp(-d / max(cap, 1.0), 0.0, 1.0);
  float t_bevel = clamp(-d / depth, 0.0, 1.0);
  float slope = glass_bevel_slope(t_bevel);
  float disp = dispersion * 0.25;
  float reach = refraction * depth;
  float cap_bend = bend * glass_cap_reach(t_cap);
  float off_g = max(cap_bend, reach * glass_refract_offset(slope, 1.5));
  float off_r = max(cap_bend, reach * glass_refract_offset(slope, max(1.5 - disp, 1.05)));
  float off_b = max(cap_bend, reach * glass_refract_offset(slope, 1.5 + disp));
  float3 col = float3(
      glass_frost(src, pyr, samp, globals, p - n * off_r, frost).r,
      glass_frost(src, pyr, samp, globals, p - n * off_g, frost).g,
      glass_frost(src, pyr, samp, globals, p - n * off_b, frost).b);

  float3 g = glass_encode(col);
  float2 center_uv = clamp(center / globals.viewport, float2(0.0), float2(1.0));
  float bg = glass_luminance(glass_encode(
      pyr.sample(samp, center_uv, level(max(globals.mip_count - 1.0, 0.0))).rgb));
  float scheme_edge = glass.dark != 0u ? 1.2 : -0.2;
  float flip = mix(scheme_edge, 0.36, adapt);
  float lightness = smoothstep(flip - 0.06, flip + 0.06, bg);
  g = mix(glass_tone(g, dark_a, dark_b), glass_tone(g, light_a, light_b), lightness);
  // Workbench panes need a calm ground for text. The rim still carries the bend.
  if (regular) {
    float3 veil = glass.dark != 0u ? float3(0.07, 0.11, 0.17) : float3(0.965, 0.978, 0.988);
    g = mix(g, veil, glass.dark != 0u ? 0.50 : 0.62);
  }

  float2 light = float2(0.34, -0.94);
  float facing = dot(n, light);
  float lit = splay + (1.0 - splay) * pow(max(facing, 0.0), 2.0);
  float opposite = splay + (0.4 - splay) * pow(max(-facing, 0.0), 2.0);
  float dir = facing > 0.0 ? lit : opposite;
  float line = exp(d / (0.25 * pt * (1.0 + splay)));
  float y = glass_blend_lum(g);
  float3 vivid = float3(y) + (g - float3(y)) * 2.2;
  float3 highlight = min(vivid * 1.45 + float3(0.05), float3(1.0));
  g = mix(g, highlight, clamp(line * dir * specular * 2.5, 0.0, 1.0));

  if (-d < 48.0 * pt) {
    float o = 40.0 * pt;
    float2 away = -light * o;
    if (rim > 0.0) {
      float3 a = glass_sdg(p - center - away, sdf_half, corner.x, corner.y, soft);
      float3 b = glass_sdg(p - center + away, sdf_half, corner.x, corner.y, soft);
      g = g + float3(rim * (glass_phi(a.x - o, 5.0 * pt) + glass_phi(b.x - o, 5.0 * pt)));
    }
    if (rim_shade > 0.0) {
      float3 a = glass_sdg(p - center - away, sdf_half, corner.x, corner.y, soft);
      g = g - float3(rim_shade * glass_phi(a.x - o, 12.0 * pt));
    }
  }

  g = clamp(g, float3(0.0), float3(1.0));
  return float4(g * cov, cov + dark);
}
