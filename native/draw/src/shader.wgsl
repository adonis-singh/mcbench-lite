// see_build's shaders (blocks and entities: vs_quad, vs_ordered, fs_quad;
// the sky: vs_sky, fs_sky) in WGSL, drawing six vertices a quad, read
// from a storage buffer: its corners 0, 1, 2, 0, 2, 3 (deepslate's indices). The
// normal is the quad's (v1 - v0) x (v2 - v0) and its texture limit the box
// of its four texture coordinates, as deepslate computes both. The one
// change to the page's equations is the depth range: OpenGL's clip z
// (-w..w) is mapped to wgpu's (0..w) after the page's own z.

struct Uniforms {
  vp: mat4x4<f32>,
  sky_unproject: mat4x4<f32>,
  // Page-space camera eye position (for fog distance).
  eye: vec4<f32>,
  // Negated row 2 of view matrix (for fs_surface view_z).
  view_z_row: vec4<f32>,
  fog_color: vec4<f32>,
  // logDepth, linearDepth (1 for an orthographic lens), viewport width/height
  params: vec4<f32>,
  // fog start, end, overlay line width, unused
  fog: vec4<f32>,
};

// Per atlas: the half-texel step the page clamps sampling by (pixelSize),
// per axis in the atlas square's coordinates, plus tint table offset in z.
struct AtlasInfo {
  pixel: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(1) @binding(0) var atlas: texture_2d<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;
@group(1) @binding(2) var<uniform> info: AtlasInfo;
// Combined material UV rects [0..tint_offset) and deduplicated RGB tints [tint_offset..).
@group(1) @binding(5) var<storage, read> atlas_table: array<vec4<f32>>;

const SUN = vec3<f32>(0.4467, 0.8437, 0.2978);

// A colour as the 8-bit target stores it, rounded here (half up) rather
// than by the hardware's conversion, which differs between adapters.
fn to8(c: vec4<f32>) -> vec4<f32> {
  return floor(clamp(c, vec4<f32>(0.0), vec4<f32>(1.0)) * 255.0 + 0.5) / 255.0;
}

// The quads (scene.rs Instance, 108 bytes): corners f32 x12, texture
// coordinates f32 x8, the corners' halved shade unorm16 x4, the tint
// unorm16 x4, the overlay unorm8 x4, and each corner's sky and block light
// u8 x8 (16 a level, as Minecraft packs a lightmap coordinate; corner k's
// at bytes 2k and 2k + 1 of words 25 and 26), which the day's shading does
// not read; 27 words each.
const QUAD_WORDS = 27u;

// A corner's sky and block light levels (0 to 15).
fn corner_light(base: u32, k: u32) -> vec2<f32> {
  let word = quads[base + 25u + k / 2u];
  let pair = (word >> (16u * (k % 2u))) & 0xffffu;
  return vec2<f32>(f32(pair & 0xffu), f32(pair >> 8u)) / 16.0;
}
@group(2) @binding(0) var<storage, read> quads: array<u32>;
// The translucent quads' order for the shot's camera (Minecraft's
// translucency sort), as indices into `quads`.
@group(2) @binding(1) var<storage, read> order: array<u32>;
// Compact 16-byte unit-grid block faces (scene.rs UnitQuad), their separate
// 8-byte night light stream (read only at night), and 16x16x16 section origins.
@group(2) @binding(2) var<storage, read> unit_quads: array<vec4<u32>>;
@group(2) @binding(3) var<storage, read> unit_lights: array<vec2<u32>>;
@group(2) @binding(4) var<storage, read> sections: array<vec4<f32>>;

// Canonical CCW corner offsets packed 4 bits per corner (x | (y << 1) | (z << 2))
// for each cardinal direction (-Y,+Y,-Z,+Z,-X,+X), avoiding thread-private arrays.
fn unit_corner_bits(dir: u32, ci: u32) -> u32 {
  let d01 = select(0x4510u, 0x3762u, dir == 1u);
  let d23 = select(0x2013u, 0x7546u, dir == 3u);
  let d45 = select(0x6402u, 0x3157u, dir == 5u);
  let bits = select(select(d01, d23, dir >= 2u), d45, dir >= 4u);
  return (bits >> (ci * 4u)) & 7u;
}

// Precomputed face_light(UNIT_NORMALS[dir]) for the 6 cardinal directions.
fn unit_face_light(dir: u32) -> vec3<f32> {
  let d01 = select(vec3<f32>(0.40, 0.42, 0.47), vec3<f32>(1.02185, 1.034976, 1.051228), dir == 1u);
  let d23 = select(vec3<f32>(0.50, 0.525, 0.575), vec3<f32>(0.6489, 0.667944, 0.706032), dir == 3u);
  let d45 = select(vec3<f32>(0.50, 0.525, 0.575), vec3<f32>(0.72335, 0.739416, 0.771548), dir == 5u);
  return select(select(d01, d23, dir >= 2u), d45, dir >= 4u);
}

fn face_light(n: vec3<f32>) -> vec3<f32> {
  let hemi = n.y * 0.5 + 0.5;
  let ambient = mix(vec3<f32>(0.40, 0.42, 0.47), vec3<f32>(0.60, 0.63, 0.68), hemi);
  let sun_diff = max(dot(n, SUN), 0.0);
  let light = ambient + vec3<f32>(1.0, 0.96, 0.88) * sun_diff * 0.5;
  return min(light, vec3<f32>(1.15));
}

struct UnitDayOut {
  @builtin(position) position: vec4<f32>,
  @location(0) uv_shade_dist: vec4<f32>,
  @location(1) @interpolate(flat) packed: u32,
};

struct UnitOut {
  @builtin(position) position: vec4<f32>,
  @location(0) uv: vec2<f32>,
  @location(1) @interpolate(flat) tex_id: u32,
  @location(2) color_fog: vec4<f32>,
};

fn unit_vertex_day(q: u32, corner: u32) -> UnitDayOut {
  let raw = unit_quads[q];
  let w0 = raw.x;
  let w1 = raw.y;
  let lx = w0 & 15u;
  let ly = (w0 >> 4u) & 15u;
  let lz = (w0 >> 8u) & 15u;
  let dir = (w0 >> 12u) & 7u;
  let diag_flip = (w0 >> 15u) & 1u;
  let uv_orient = (w0 >> 16u) & 7u;
  let tint_id = w0 >> 19u;
  let sec_idx = w1 & 0x3ffffu;
  let tex_id = w1 >> 18u;
  let ci = (corner + diag_flip) & 3u;
  let cb = unit_corner_bits(dir, ci);
  let pos = sections[sec_idx].xyz + vec3<f32>(
    f32(lx + (cb & 1u)),
    f32(ly + ((cb >> 1u) & 1u)),
    f32(lz + (cb >> 2u)),
  );
  let clip = u.vp * vec4<f32>(pos, 1.0);
  let uv_idx = select((uv_orient + ci) & 3u, (uv_orient - ci) & 3u, uv_orient >= 4u);
  let u_coord = select(0.0, 1.0, uv_idx >= 2u);
  let v_coord = select(0.0, 1.0, uv_idx == 1u || uv_idx == 2u);
  let shade_word = select(raw.z, raw.w, ci >= 2u);
  let shade_pair = unpack2x16unorm(shade_word);
  let shade = select(shade_pair.x, shade_pair.y, (ci & 1u) != 0u);
  var out: UnitDayOut;
  out.position = clip;
  out.uv_shade_dist = vec4<f32>(u_coord, v_coord, shade * 2.0, length(pos - u.eye.xyz));
  out.packed = tex_id | (tint_id << 14u) | (dir << 27u);
  return out;
}

fn unit_vertex(q: u32, corner: u32) -> UnitOut {
  let raw = unit_quads[q];
  let w0 = raw.x;
  let w1 = raw.y;
  let lx = w0 & 15u;
  let ly = (w0 >> 4u) & 15u;
  let lz = (w0 >> 8u) & 15u;
  let dir = (w0 >> 12u) & 7u;
  let diag_flip = (w0 >> 15u) & 1u;
  let uv_orient = (w0 >> 16u) & 7u;
  let tint_id = w0 >> 19u;
  let sec_idx = w1 & 0x3ffffu;
  let tex_id = w1 >> 18u;
  let ci = (corner + diag_flip) & 3u;
  let cb = unit_corner_bits(dir, ci);
  let pos = sections[sec_idx].xyz + vec3<f32>(
    f32(lx + (cb & 1u)),
    f32(ly + ((cb >> 1u) & 1u)),
    f32(lz + (cb >> 2u)),
  );
  let clip = u.vp * vec4<f32>(pos, 1.0);
  let tint = atlas_table[u32(info.pixel.z) + tint_id].rgb;
  let uv_idx = select((uv_orient + ci) & 3u, (uv_orient - ci) & 3u, uv_orient >= 4u);
  let uv = vec2<f32>(
    select(0.0, 1.0, uv_idx >= 2u),
    select(0.0, 1.0, uv_idx == 1u || uv_idx == 2u),
  );
  let shade_word = select(raw.z, raw.w, ci >= 2u);
  let shade_pair = unpack2x16unorm(shade_word);
  let shade = select(shade_pair.x, shade_pair.y, (ci & 1u) != 0u);
  var out: UnitOut;
  out.position = clip;
  out.uv = uv;
  out.tex_id = tex_id;
  out.color_fog = vec4<f32>(tint * (shade * 2.0) * unit_face_light(dir), length(pos - u.eye.xyz));
  return out;
}

@vertex
fn vs_unit_quad(@builtin(vertex_index) v: u32) -> UnitDayOut {
  return unit_vertex_day(v >> 2u, v & 3u);
}

@fragment
fn fs_solid_day(in: UnitDayOut) -> @location(0) vec4<f32> {
  let tex_id = in.packed & 0x3fffu;
  let tint_id = (in.packed >> 14u) & 0x1fffu;
  let dir = in.packed >> 27u;
  let rect = atlas_table[tex_id];
  let half_px = 0.5 * info.pixel.xy;
  let atlas_uv = mix(rect.xy, rect.zw, in.uv_shade_dist.xy);
  let tex = textureSample(atlas, atlas_sampler, clamp(atlas_uv, rect.xy + half_px, rect.zw - half_px));
  let tint = atlas_table[u32(info.pixel.z) + tint_id].rgb;
  let color = tex.rgb * (tint * in.uv_shade_dist.z * unit_face_light(dir));
  let fog = smoothstep(u.fog.x, u.fog.y, in.uv_shade_dist.w);
  return to8(vec4<f32>(mix(color, u.fog_color.rgb, fog), 1.0));
}

@fragment
fn fs_cutout_day(in: UnitDayOut) -> @location(0) vec4<f32> {
  let tex_id = in.packed & 0x3fffu;
  let tint_id = (in.packed >> 14u) & 0x1fffu;
  let dir = in.packed >> 27u;
  let rect = atlas_table[tex_id];
  let half_px = 0.5 * info.pixel.xy;
  let atlas_uv = mix(rect.xy, rect.zw, in.uv_shade_dist.xy);
  let tex = textureSample(atlas, atlas_sampler, clamp(atlas_uv, rect.xy + half_px, rect.zw - half_px));
  if (tex.a < 0.05) {
    discard;
  }
  let tint = atlas_table[u32(info.pixel.z) + tint_id].rgb;
  let color = tex.rgb * (tint * in.uv_shade_dist.z * unit_face_light(dir));
  let fog = smoothstep(u.fog.x, u.fog.y, in.uv_shade_dist.w);
  return to8(vec4<f32>(mix(color, u.fog_color.rgb, fog), 1.0));
}

@fragment
fn fs_solid(in: UnitOut) -> @location(0) vec4<f32> {
  let rect = atlas_table[in.tex_id];
  let half_px = 0.5 * info.pixel.xy;
  let atlas_uv = mix(rect.xy, rect.zw, in.uv);
  let tex = textureSample(atlas, atlas_sampler, clamp(atlas_uv, rect.xy + half_px, rect.zw - half_px));
  let color = tex.rgb * in.color_fog.rgb;
  let fog = smoothstep(u.fog.x, u.fog.y, in.color_fog.a);
  return to8(vec4<f32>(mix(color, u.fog_color.rgb, fog), 1.0));
}

@fragment
fn fs_cutout(in: UnitOut) -> @location(0) vec4<f32> {
  let rect = atlas_table[in.tex_id];
  let half_px = 0.5 * info.pixel.xy;
  let atlas_uv = mix(rect.xy, rect.zw, in.uv);
  let tex = textureSample(atlas, atlas_sampler, clamp(atlas_uv, rect.xy + half_px, rect.zw - half_px));
  if (tex.a < 0.05) {
    discard;
  }
  let color = tex.rgb * in.color_fog.rgb;
  let fog = smoothstep(u.fog.x, u.fog.y, in.color_fog.a);
  return to8(vec4<f32>(mix(color, u.fog_color.rgb, fog), 1.0));
}

struct VertexOut {
  @builtin(position) position: vec4<f32>,
  @location(0) uv: vec2<f32>,
  @location(1) @interpolate(flat) limit: vec4<f32>,
  @location(2) tint: vec3<f32>,
  @location(3) @interpolate(flat) light: vec3<f32>,
  @location(4) dist: f32,
  @location(5) @interpolate(flat) overlay: vec4<f32>,
};

struct SurfaceOut {
  @builtin(position) position: vec4<f32>,
  @location(0) uv: vec2<f32>,
  @location(1) @interpolate(flat) limit: vec4<f32>,
  @location(2) @interpolate(flat) normal: vec3<f32>,
  @location(3) view_z: f32,
};

fn word(at: u32) -> f32 {
  return bitcast<f32>(quads[at]);
}

fn corner_of(base: u32, k: u32) -> vec3<f32> {
  return vec3<f32>(word(base + k * 3u), word(base + k * 3u + 1u), word(base + k * 3u + 2u));
}

fn uv_of(base: u32, k: u32) -> vec2<f32> {
  return vec2<f32>(word(base + 12u + k * 2u), word(base + 13u + k * 2u));
}

@vertex
fn vs_quad(@builtin(vertex_index) v: u32) -> VertexOut {
  return quad_vertex(v >> 2u, v & 3u);
}

// The translucent quads, four indexed vertices a quad in `order`'s order.
@vertex
fn vs_ordered(@builtin(vertex_index) v: u32) -> VertexOut {
  return quad_vertex(order[v >> 2u], v & 3u);
}

fn quad_vertex(q: u32, corner: u32) -> VertexOut {
  let base = q * QUAD_WORDS;
  let c0 = corner_of(base, 0u);
  let c1 = corner_of(base, 1u);
  let c2 = corner_of(base, 2u);
  let c3 = corner_of(base, 3u);
  let t0 = uv_of(base, 0u);
  let t1 = uv_of(base, 1u);
  let t2 = uv_of(base, 2u);
  let t3 = uv_of(base, 3u);
  let shades = vec4<f32>(unpack2x16unorm(quads[base + 20u]), unpack2x16unorm(quads[base + 21u]));
  let tint = vec4<f32>(unpack2x16unorm(quads[base + 22u]), unpack2x16unorm(quads[base + 23u]));
  let overlay = unpack4x8unorm(quads[base + 24u]);
  var pos = c0;
  var uv = t0;
  var shade = shades.x;
  if (corner == 1u) { pos = c1; uv = t1; shade = shades.y; }
  else if (corner == 2u) { pos = c2; uv = t2; shade = shades.z; }
  else if (corner == 3u) { pos = c3; uv = t3; shade = shades.w; }
  var out: VertexOut;
  let clip = u.vp * vec4<f32>(pos, 1.0);
  let half_px = 0.5 * info.pixel.xy;
  let uv_min = min(min(t0, t1), min(t2, t3));
  let uv_max = max(max(t0, t1), max(t2, t3));
  out.position = clip;
  out.uv = uv;
  out.limit = vec4<f32>(uv_min + half_px, uv_max - half_px);
  // The shade is stored halved.
  out.tint = tint.rgb * (shade * 2.0);
  let n = cross(c1 - c0, c2 - c0);
  let normal = select(n, normalize(n), dot(n, n) > 0.0);
  out.light = face_light(normal);
  out.dist = length(pos - u.eye.xyz);
  out.overlay = overlay;
  return out;
}

@vertex
fn vs_surface(@builtin(vertex_index) v: u32) -> SurfaceOut {
  let q = v >> 2u;
  let corner = v & 3u;
  let base = q * QUAD_WORDS;
  let c0 = corner_of(base, 0u);
  let c1 = corner_of(base, 1u);
  let c2 = corner_of(base, 2u);
  let c3 = corner_of(base, 3u);
  let t0 = uv_of(base, 0u);
  let t1 = uv_of(base, 1u);
  let t2 = uv_of(base, 2u);
  let t3 = uv_of(base, 3u);
  var pos = c0;
  var uv = t0;
  if (corner == 1u) { pos = c1; uv = t1; }
  else if (corner == 2u) { pos = c2; uv = t2; }
  else if (corner == 3u) { pos = c3; uv = t3; }
  let clip = u.vp * vec4<f32>(pos, 1.0);
  let half_px = 0.5 * info.pixel.xy;
  let uv_min = min(min(t0, t1), min(t2, t3));
  let uv_max = max(max(t0, t1), max(t2, t3));
  let n = cross(c1 - c0, c2 - c0);
  var out: SurfaceOut;
  out.position = clip;
  out.uv = uv;
  out.limit = vec4<f32>(uv_min + half_px, uv_max - half_px);
  out.normal = select(n, normalize(n), dot(n, n) > 0.0);
  out.view_z = dot(u.view_z_row, vec4<f32>(pos, 1.0));
  return out;
}

@fragment
fn fs_quad(in: VertexOut) -> @location(0) vec4<f32> {
  let tex = textureSample(atlas, atlas_sampler, clamp(in.uv, in.limit.xy, in.limit.zw));
  if (tex.a < 0.05) {
    discard;
  }
  let color = mix(in.overlay.rgb, tex.rgb * in.tint, in.overlay.a) * in.light;
  let fog = smoothstep(u.fog.x, u.fog.y, in.dist);
  return to8(vec4<f32>(mix(color, u.fog_color.rgb, fog), tex.a));
}

// The surface each pixel shows, for coverage masks: its distance along the
// view axis, its normal's axis code, and alpha 1 where a surface is.
@fragment
fn fs_surface(in: SurfaceOut) -> @location(0) vec4<f32> {
  let tex = textureSample(atlas, atlas_sampler, clamp(in.uv, in.limit.xy, in.limit.zw));
  if (tex.a < 0.05) {
    discard;
  }
  let n = in.normal;
  var axis = 7.0;
  if (n.x > 0.99) { axis = 1.0; } else if (n.x < -0.99) { axis = 2.0; }
  else if (n.y > 0.99) { axis = 3.0; } else if (n.y < -0.99) { axis = 4.0; }
  else if (n.z > 0.99) { axis = 5.0; } else if (n.z < -0.99) { axis = 6.0; }
  return vec4<f32>(in.view_z, axis, tex.a, 1.0);
}

struct SkyOut {
  @builtin(position) position: vec4<f32>,
  @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_sky(@builtin(vertex_index) i: u32) -> SkyOut {
  var corners = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
  var out: SkyOut;
  out.ndc = corners[i];
  out.position = vec4<f32>(corners[i], 0.0, 1.0);
  return out;
}

@fragment
fn fs_sky(in: SkyOut) -> @location(0) vec4<f32> {
  let p = u.sky_unproject * vec4<f32>(in.ndc, 1.0, 1.0);
  let dir = normalize(p.xyz / p.w);
  let zenith = vec3<f32>(0.30, 0.49, 0.79);
  let horizon = vec3<f32>(0.74, 0.84, 0.94);
  let ground = vec3<f32>(0.50, 0.57, 0.66);
  var sky = mix(horizon, zenith, pow(clamp(dir.y, 0.0, 1.0), 0.55));
  // smoothstep(0.0, -0.35, dir.y) of the page, written out: SPIR-V's
  // SmoothStep is undefined for a first edge above the second.
  let below = clamp(dir.y / -0.35, 0.0, 1.0);
  sky = mix(sky, ground, below * below * (3.0 - 2.0 * below));
  let sun_amt = max(dot(dir, SUN), 0.0);
  sky += vec3<f32>(1.0, 0.92, 0.75) * pow(sun_amt, 1200.0) * 1.2;
  sky += vec3<f32>(1.0, 0.88, 0.62) * pow(sun_amt, 8.0) * 0.12;
  return to8(vec4<f32>(sky, 1.0));
}
