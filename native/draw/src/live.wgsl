// The live view's own shaders, compiled after shader.wgsl in one module:
// the pick (what block and face a pixel shows) and the overlays (boxes'
// fills and outlines, the marked block's cube).

// The pick: the opaque and cutout quads drawn again with a frame's camera
// into one pixel, recording which quad is hit, in integers: its buffer
// (the instance index the draw gives, plus one; 0 where nothing is), its
// index in the buffer, and its normal's axis (1 to 6: +x, -x, +y, -y, +z,
// -z). The block is the quad's own (scene.rs pack_block), looked up on the
// CPU, exact at any coordinate.
struct PickOut {
  @builtin(position) position: vec4<f32>,
  @location(0) uv: vec2<f32>,
  @location(1) @interpolate(flat) limit: vec4<f32>,
  @location(2) @interpolate(flat) normal: vec3<f32>,
  @location(3) world: vec3<f32>,
  @location(4) @interpolate(flat) quad: vec2<u32>,
};

@vertex
fn vs_pick(@builtin(vertex_index) v: u32, @builtin(instance_index) buffer: u32) -> PickOut {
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
  var out: PickOut;
  out.position = clip;
  out.uv = uv;
  out.limit = vec4<f32>(uv_min + half_px, uv_max - half_px);
  out.normal = select(n, normalize(n), dot(n, n) > 0.0);
  out.world = pos;
  out.quad = vec2<u32>(buffer, q);
  return out;
}

struct PickUnitOut {
  @builtin(position) position: vec4<f32>,
  @location(0) uv: vec2<f32>,
  @location(1) @interpolate(flat) limit: vec4<f32>,
  @location(2) @interpolate(flat) block_axis: vec4<u32>,
};

@vertex
fn vs_pick_unit(@builtin(vertex_index) v: u32) -> PickUnitOut {
  let q = v >> 2u;
  let corner = v & 3u;
  let raw = unit_quads[q];
  let w0 = raw.x;
  let w1 = raw.y;
  let lx = w0 & 15u;
  let ly = (w0 >> 4u) & 15u;
  let lz = (w0 >> 8u) & 15u;
  let dir = (w0 >> 12u) & 7u;
  let diag_flip = (w0 >> 15u) & 1u;
  let uv_orient = (w0 >> 16u) & 7u;
  let sec_idx = w1 & 0x3ffffu;
  let tex_id = w1 >> 18u;
  let ci = (corner + diag_flip) & 3u;
  let sec_origin = sections[sec_idx].xyz;
  let cb = unit_corner_bits(dir, ci);
  let pos = sec_origin + vec3<f32>(
    f32(lx + (cb & 1u)),
    f32(ly + ((cb >> 1u) & 1u)),
    f32(lz + (cb >> 2u)),
  );
  let clip = u.vp * vec4<f32>(pos, 1.0);
  let rect = atlas_table[tex_id];
  let uv_idx = select((uv_orient + ci) & 3u, (uv_orient - ci) & 3u, uv_orient >= 4u);
  let uv = vec2<f32>(
    select(rect.x, rect.z, uv_idx >= 2u),
    select(rect.y, rect.w, uv_idx == 1u || uv_idx == 2u),
  );
  let half_px = 0.5 * info.pixel.xy;
  let bx = i32(sec_origin.x) + i32(lx);
  let by = i32(sec_origin.y) + i32(ly);
  let bz = i32(sec_origin.z) + i32(lz);
  let axis = (0x125634u >> (dir * 4u)) & 7u;
  var out: PickUnitOut;
  out.position = clip;
  out.uv = uv;
  out.limit = vec4<f32>(rect.xy + half_px, rect.zw - half_px);
  out.block_axis = vec4<u32>(bitcast<u32>(bx), bitcast<u32>(by), bitcast<u32>(bz), axis);
  return out;
}

@fragment
fn fs_pick_unit_solid(in: PickUnitOut) -> @location(0) vec4<u32> {
  return in.block_axis;
}

@fragment
fn fs_pick_unit_cutout(in: PickUnitOut) -> @location(0) vec4<u32> {
  let tex = textureSample(atlas, atlas_sampler, clamp(in.uv, in.limit.xy, in.limit.zw));
  if (tex.a < 0.05) {
    discard;
  }
  return in.block_axis;
}

@fragment
fn fs_pick(in: PickOut) -> @location(0) vec4<u32> {
  let tex = textureSample(atlas, atlas_sampler, clamp(in.uv, in.limit.xy, in.limit.zw));
  if (tex.a < 0.05) {
    discard;
  }
  let n = in.normal;
  let a = abs(n);
  var axis = 1u;
  if (a.x >= a.y && a.x >= a.z) {
    axis = select(2u, 1u, n.x > 0.0);
  } else if (a.y >= a.z) {
    axis = select(4u, 3u, n.y > 0.0);
  } else {
    axis = select(6u, 5u, n.z > 0.0);
  }
  return vec4<u32>(in.quad.x + 1u, in.quad.y, axis, 0u);
}

// The overlays: triangles of a colour (a box's fill, the marked cube) and
// lines two pixels wide (a box's edges), in the page's coordinates, depth
// tested against the world with its own depth (shader.wgsl quad_vertex).
// The live view's uniforms carry the drawn size in pixels in params.zw and
// the lines' width in fog.z (the shots leave them 0).

struct OverlayOut {
  @builtin(position) position: vec4<f32>,
  @location(0) color: vec4<f32>,
};

@vertex
fn vs_fill(@location(0) pos: vec3<f32>, @location(1) color: vec4<f32>) -> OverlayOut {
  var out: OverlayOut;
  out.position = u.vp * vec4<f32>(pos, 1.0);
  out.color = color;
  return out;
}

// A line's corner: its two ends, which end and side this vertex is.
@vertex
fn vs_line(@location(0) a: vec3<f32>, @location(1) b: vec3<f32>, @location(2) color: vec4<f32>, @location(3) corner: vec2<f32>) -> OverlayOut {
  let ca = u.vp * vec4<f32>(a, 1.0);
  let cb = u.vp * vec4<f32>(b, 1.0);
  let half = u.params.zw * 0.5;
  let sa = ca.xy / ca.w * half;
  let sb = cb.xy / cb.w * half;
  var dir = sb - sa;
  if (dot(dir, dir) == 0.0) {
    dir = vec2<f32>(1.0, 0.0);
  }
  let side = normalize(vec2<f32>(-dir.y, dir.x)) * (u.fog.z * 0.5) * corner.y;
  var clip = select(ca, cb, corner.x > 0.5);
  clip = vec4<f32>(clip.xy + side / half * clip.w, clip.z, clip.w);
  var out: OverlayOut;
  out.position = clip;
  out.color = color;
  return out;
}

@fragment
fn fs_overlay(in: OverlayOut) -> @location(0) vec4<f32> {
  return in.color;
}

// Night (mcbench_render::live, Day and night; live/night.rs reads the
// values from night.json). Dedicated night pipelines bind Minecraft's two
// 16x16 RGBA8 lightmap textures (time 6000 and 18000, sky along y and block
// along x) and sample them via hardware bilinear filtering (matching
// core/terrain.vsh minecraft_sample_lightmap).
@group(3) @binding(0) var lm_day: texture_2d<f32>;
@group(3) @binding(1) var lm_night: texture_2d<f32>;
@group(3) @binding(2) var lm_sampler: sampler;

// `l` is (sky, block) in 0..15.
fn night_light_ratio(l: vec2<f32>) -> vec3<f32> {
  let uv = (clamp(vec2<f32>(l.y, l.x), vec2<f32>(0.0), vec2<f32>(15.0)) + vec2<f32>(0.5)) / 16.0;
  return textureSampleLevel(lm_night, lm_sampler, uv, 0.0).rgb
       / textureSampleLevel(lm_day, lm_sampler, uv, 0.0).rgb;
}

@vertex
fn vs_quad_night(@builtin(vertex_index) v: u32) -> VertexOut {
  let q = v >> 2u;
  let corner = v & 3u;
  var out = quad_vertex(q, corner);
  out.tint = out.tint * night_light_ratio(corner_light(q * QUAD_WORDS, corner));
  return out;
}

@vertex
fn vs_ordered_night(@builtin(vertex_index) v: u32) -> VertexOut {
  let q = order[v >> 2u];
  let corner = v & 3u;
  var out = quad_vertex(q, corner);
  out.tint = out.tint * night_light_ratio(corner_light(q * QUAD_WORDS, corner));
  return out;
}

@vertex
fn vs_unit_quad_night(@builtin(vertex_index) v: u32) -> UnitOut {
  let q = v >> 2u;
  let corner = v & 3u;
  var out = unit_vertex(q, corner);
  let diag_flip = (unit_quads[q].x >> 15u) & 1u;
  let ci = (corner + diag_flip) & 3u;
  let nl = unit_lights[q];
  let word = select(nl.x, nl.y, ci >= 2u);
  let pair = (word >> (16u * (ci & 1u))) & 0xffffu;
  let l = vec2<f32>(f32(pair & 0xffu), f32(pair >> 8u)) / 16.0;
  out.color_fog = vec4<f32>(out.color_fog.rgb * night_light_ratio(l), out.color_fog.a);
  return out;
}

// Conservative Reverse-Z Hi-Z occluder prepass (depth only) and indirect
// visible-quad vertex shaders for unit-grid solid/sfc terrain.
@group(0) @binding(2) var<storage, read> visible_quad_ids: array<u32>;

fn unit_depth_pos(q: u32, corner: u32) -> vec4<f32> {
  let raw = unit_quads[q];
  let w0 = raw.x;
  let lx = w0 & 15u;
  let ly = (w0 >> 4u) & 15u;
  let lz = (w0 >> 8u) & 15u;
  let dir = (w0 >> 12u) & 7u;
  let diag_flip = (w0 >> 15u) & 1u;
  let sec_idx = raw.y & 0x3ffffu;
  let ci = (corner + diag_flip) & 3u;
  let cb = unit_corner_bits(dir, ci);
  let pos = sections[sec_idx].xyz + vec3<f32>(
    f32(lx + (cb & 1u)),
    f32(ly + ((cb >> 1u) & 1u)),
    f32(lz + (cb >> 2u)),
  );
  return u.vp * vec4<f32>(pos, 1.0);
}

@vertex
fn vs_unit_depth_direct(@builtin(vertex_index) v: u32) -> @builtin(position) vec4<f32> {
  return unit_depth_pos(v >> 2u, v & 3u);
}

@vertex
fn vs_unit_depth_indirect(@builtin(vertex_index) v: u32) -> @builtin(position) vec4<f32> {
  return unit_depth_pos(visible_quad_ids[v >> 2u], v & 3u);
}

@vertex
fn vs_unit_quad_indirect(@builtin(vertex_index) v: u32) -> UnitDayOut {
  return unit_vertex_day(visible_quad_ids[v >> 2u], v & 3u);
}

@vertex
fn vs_unit_quad_night_indirect(@builtin(vertex_index) v: u32) -> UnitOut {
  let q = visible_quad_ids[v >> 2u];
  let corner = v & 3u;
  var out = unit_vertex(q, corner);
  let diag_flip = (unit_quads[q].x >> 15u) & 1u;
  let ci = (corner + diag_flip) & 3u;
  let nl = unit_lights[q];
  let word = select(nl.x, nl.y, ci >= 2u);
  let pair = (word >> (16u * (ci & 1u))) & 0xffffu;
  let l = vec2<f32>(f32(pair & 0xffu), f32(pair >> 8u)) / 16.0;
  out.color_fog = vec4<f32>(out.color_fog.rgb * night_light_ratio(l), out.color_fog.a);
  return out;
}

// The night sky: the sky pass Minecraft's client draws at 18000 (night.json
// skyDraws), each draw with its own uniforms.
struct SkyUniforms {
  // The client's projection times the camera's rotation times the draw's
  // ModelViewMat.
  mvp: mat4x4<f32>,
  // ColorModulator.
  color: vec4<f32>,
  // The Fog block's FogColor, and FogSkyEnd in x.
  fog_color: vec4<f32>,
  fog: vec4<f32>,
};
@group(0) @binding(1) var<uniform> sky: SkyUniforms;
@group(1) @binding(3) var sky_texture: texture_2d<f32>;
@group(1) @binding(4) var sky_sampler: sampler;

struct SkyVertexOut {
  @builtin(position) position: vec4<f32>,
  @location(0) uv: vec2<f32>,
  // fog_spherical_distance and fog_cylindrical_distance (include/fog.glsl).
  @location(1) spherical: f32,
  @location(2) cylindrical: f32,
};

@vertex
fn vs_night_sky(@location(0) pos: vec3<f32>, @location(1) uv: vec2<f32>) -> SkyVertexOut {
  var out: SkyVertexOut;
  let clip = sky.mvp * vec4<f32>(pos, 1.0);
  // Drawn after solid & cutout terrain with depth_compare Equal against Reverse-Z clear depth 0.0.
  out.position = vec4<f32>(clip.xy, 0.0, clip.w);
  out.uv = uv;
  out.spherical = length(pos);
  out.cylindrical = max(length(pos.xz), abs(pos.y));
  return out;
}

// include/fog.glsl linear_fog_value.
fn linear_fog_value(d: f32, start: f32, end: f32) -> f32 {
  if (d <= start) {
    return 0.0;
  } else if (d >= end) {
    return 1.0;
  }
  return (d - start) / (end - start);
}

// core/sky.fsh: apply_fog(ColorModulator, spherical, cylindrical, 0,
// FogSkyEnd, FogSkyEnd, FogSkyEnd, FogColor).
@fragment
fn fs_night_sky(in: SkyVertexOut) -> @location(0) vec4<f32> {
  let end = sky.fog.x;
  let fog = max(linear_fog_value(in.spherical, 0.0, end), linear_fog_value(in.cylindrical, end, end));
  return to8(vec4<f32>(mix(sky.color.rgb, sky.fog_color.rgb, fog * sky.fog_color.a), sky.color.a));
}

// core/stars.fsh.
@fragment
fn fs_night_stars(in: SkyVertexOut) -> @location(0) vec4<f32> {
  return sky.color;
}

// core/position_tex.fsh.
@fragment
fn fs_night_texture(in: SkyVertexOut) -> @location(0) vec4<f32> {
  let color = textureSample(sky_texture, sky_sampler, in.uv);
  if (color.a == 0.0) {
    discard;
  }
  return color * sky.color;
}
