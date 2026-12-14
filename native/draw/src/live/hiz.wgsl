// Per-Quad Conservative Reverse-Z Hi-Z Occlusion Culling + Workgroup Stream
// Compaction for unit-grid terrain.

struct MipParams {
  src_w: u32,
  src_h: u32,
  dst_w: u32,
  dst_h: u32,
};

@group(0) @binding(0) var depth_in: texture_depth_2d;
@group(0) @binding(1) var hiz_out0: texture_storage_2d<r32float, write>;
@group(0) @binding(2) var<uniform> mip_p: MipParams;
@group(0) @binding(3) var hiz_prev: texture_2d<f32>;
@group(0) @binding(10) var hiz_out1: texture_storage_2d<r32float, write>;
@group(0) @binding(11) var hiz_out2: texture_storage_2d<r32float, write>;
@group(0) @binding(14) var hiz_out3: texture_storage_2d<r32float, write>;

var<workgroup> wg_hiz: array<f32, 64>;

@compute @workgroup_size(8, 8)
fn cs_hiz_mip0_4(
  @builtin(global_invocation_id) gid: vec3<u32>,
  @builtin(local_invocation_id) lid: vec3<u32>,
) {
  let bx = i32(gid.x) * 2;
  let by = i32(gid.y) * 2;
  let sw = i32(mip_p.src_w);
  let sh = i32(mip_p.src_h);
  var d0 = 0.0;
  if (bx < sw && by < sh) {
    let x1 = min(bx + 1, sw - 1);
    let y1 = min(by + 1, sh - 1);
    let in_x1 = bx + 1 < sw;
    let in_y1 = by + 1 < sh;
    let t00 = textureLoad(depth_in, vec2<i32>(bx, by), 0);
    let t10 = select(0.0, textureLoad(depth_in, vec2<i32>(x1, by), 0), in_x1);
    let t01 = select(0.0, textureLoad(depth_in, vec2<i32>(bx, y1), 0), in_y1);
    let t11 = select(0.0, textureLoad(depth_in, vec2<i32>(x1, y1), 0), in_x1 && in_y1);
    d0 = min(min(t00, t10), min(t01, t11));
  }
  textureStore(hiz_out0, vec2<i32>(i32(gid.x), i32(gid.y)), vec4<f32>(d0, 0.0, 0.0, 0.0));
  let idx = lid.y * 8u + lid.x;
  wg_hiz[idx] = d0;
  workgroupBarrier();

  if ((lid.x & 1u) == 0u && (lid.y & 1u) == 0u) {
    let d1 = min(
      min(wg_hiz[idx], wg_hiz[idx + 1u]),
      min(wg_hiz[idx + 8u], wg_hiz[idx + 9u]),
    );
    textureStore(
      hiz_out1,
      vec2<i32>(i32(gid.x >> 1u), i32(gid.y >> 1u)),
      vec4<f32>(d1, 0.0, 0.0, 0.0),
    );
    wg_hiz[idx] = d1;
  }
  workgroupBarrier();

  if ((lid.x & 3u) == 0u && (lid.y & 3u) == 0u) {
    let d2 = min(
      min(wg_hiz[idx], wg_hiz[idx + 2u]),
      min(wg_hiz[idx + 16u], wg_hiz[idx + 18u]),
    );
    textureStore(
      hiz_out2,
      vec2<i32>(i32(gid.x >> 2u), i32(gid.y >> 2u)),
      vec4<f32>(d2, 0.0, 0.0, 0.0),
    );
    wg_hiz[idx] = d2;
  }
  workgroupBarrier();

  if (lid.x == 0u && lid.y == 0u) {
    let d3 = min(
      min(wg_hiz[0u], wg_hiz[4u]),
      min(wg_hiz[32u], wg_hiz[36u]),
    );
    textureStore(
      hiz_out3,
      vec2<i32>(i32(gid.x >> 3u), i32(gid.y >> 3u)),
      vec4<f32>(d3, 0.0, 0.0, 0.0),
    );
  }
}

@compute @workgroup_size(8, 8)
fn cs_hiz_ds_4(
  @builtin(global_invocation_id) gid: vec3<u32>,
  @builtin(local_invocation_id) lid: vec3<u32>,
) {
  let sx = i32(gid.x) * 2;
  let sy = i32(gid.y) * 2;
  let t00 = textureLoad(hiz_prev, vec2<i32>(sx, sy), 0).r;
  let t10 = textureLoad(hiz_prev, vec2<i32>(sx + 1, sy), 0).r;
  let t01 = textureLoad(hiz_prev, vec2<i32>(sx, sy + 1), 0).r;
  let t11 = textureLoad(hiz_prev, vec2<i32>(sx + 1, sy + 1), 0).r;
  let d0 = min(min(t00, t10), min(t01, t11));
  textureStore(hiz_out0, vec2<i32>(i32(gid.x), i32(gid.y)), vec4<f32>(d0, 0.0, 0.0, 0.0));
  let idx = lid.y * 8u + lid.x;
  wg_hiz[idx] = d0;
  workgroupBarrier();

  if ((lid.x & 1u) == 0u && (lid.y & 1u) == 0u) {
    let d1 = min(
      min(wg_hiz[idx], wg_hiz[idx + 1u]),
      min(wg_hiz[idx + 8u], wg_hiz[idx + 9u]),
    );
    textureStore(
      hiz_out1,
      vec2<i32>(i32(gid.x >> 1u), i32(gid.y >> 1u)),
      vec4<f32>(d1, 0.0, 0.0, 0.0),
    );
    wg_hiz[idx] = d1;
  }
  workgroupBarrier();

  if ((lid.x & 3u) == 0u && (lid.y & 3u) == 0u) {
    let d2 = min(
      min(wg_hiz[idx], wg_hiz[idx + 2u]),
      min(wg_hiz[idx + 16u], wg_hiz[idx + 18u]),
    );
    textureStore(
      hiz_out2,
      vec2<i32>(i32(gid.x >> 2u), i32(gid.y >> 2u)),
      vec4<f32>(d2, 0.0, 0.0, 0.0),
    );
    wg_hiz[idx] = d2;
  }
  workgroupBarrier();

  if (lid.x == 0u && lid.y == 0u) {
    let d3 = min(
      min(wg_hiz[0u], wg_hiz[4u]),
      min(wg_hiz[32u], wg_hiz[36u]),
    );
    textureStore(
      hiz_out3,
      vec2<i32>(i32(gid.x >> 3u), i32(gid.y >> 3u)),
      vec4<f32>(d3, 0.0, 0.0, 0.0),
    );
  }
}

@compute @workgroup_size(8, 8)
fn cs_hiz_downsample(@builtin(global_invocation_id) gid: vec3<u32>) {
  if (gid.x >= mip_p.dst_w || gid.y >= mip_p.dst_h) {
    return;
  }
  let sx = i32(gid.x) * 2;
  let sy = i32(gid.y) * 2;
  let x1 = min(sx + 1, i32(mip_p.src_w) - 1);
  let y1 = min(sy + 1, i32(mip_p.src_h) - 1);
  let d00 = textureLoad(hiz_prev, vec2<i32>(sx, sy), 0).r;
  let d10 = textureLoad(hiz_prev, vec2<i32>(x1, sy), 0).r;
  let d01 = textureLoad(hiz_prev, vec2<i32>(sx, y1), 0).r;
  let d11 = textureLoad(hiz_prev, vec2<i32>(x1, y1), 0).r;
  let d = min(min(d00, d10), min(d01, d11));
  textureStore(hiz_out0, vec2<i32>(i32(gid.x), i32(gid.y)), vec4<f32>(d, 0.0, 0.0, 0.0));
}

struct CullUniforms {
  vp: mat4x4<f32>,
  // xyz = page-space camera eye, w = 1.0 if ortho else 0.0
  eye_ortho: vec4<f32>,
  // full_w, full_h, used_w0 (ceil(W/2)), used_h0 (ceil(H/2))
  dims: vec4<u32>,
  // max_mip, num_batches, 0, 0
  counts: vec4<u32>,
};

struct BatchParams {
  run_start: u32,
  run_end: u32,
  batch_id: u32,
  batch_base: u32,
  total_quads: u32,
  _p0: u32,
  _p1: u32,
  _p2: u32,
};

struct DrawIndexedIndirect {
  index_count: u32,
  instance_count: u32,
  first_index: u32,
  base_vertex: i32,
  first_instance: u32,
};

@group(0) @binding(4) var<uniform> cull_u: CullUniforms;
@group(0) @binding(5) var hiz_tex: texture_2d<f32>;
@group(0) @binding(6) var<uniform> batch_p: BatchParams;
// Each run: x = first_quad in unit_quads, y = prefix_start, z = prefix_end, w = 0
@group(0) @binding(7) var<storage, read> runs_in: array<vec4<u32>>;
@group(0) @binding(8) var<storage, read_write> batch_state: array<atomic<u32>>;
@group(0) @binding(9) var<storage, read_write> visible_quad_ids: array<u32>;

@group(1) @binding(2) var<storage, read> unit_quads: array<vec4<u32>>;
@group(1) @binding(4) var<storage, read> sections: array<vec4<f32>>;

var<workgroup> wg_mask: array<atomic<u32>, 8>;
var<workgroup> wg_lane_off: array<u32, 8>;
var<workgroup> wg_base: u32;
var<workgroup> wg_r0: u32;
var<workgroup> wg_r1: u32;

fn find_run(gi: u32, start: u32, end_incl: u32) -> u32 {
  var lo = start;
  var hi = end_incl;
  while (lo < hi) {
    let mid = (lo + hi) >> 1u;
    if (gi < runs_in[mid].z) {
      hi = mid;
    } else {
      lo = mid + 1u;
    }
  }
  return lo;
}

@compute @workgroup_size(256)
fn cs_cull_unit_quads(
  @builtin(global_invocation_id) gid: vec3<u32>,
  @builtin(local_invocation_id) lid_v: vec3<u32>,
  @builtin(workgroup_id) wid: vec3<u32>,
) {
  let lid = lid_v.x;
  let last_run = batch_p.run_end - 1u;
  if (lid < 8u) {
    atomicStore(&wg_mask[lid], 0u);
  }
  if (lid == 0u) {
    let first_gi = min(wid.x * 256u, batch_p.total_quads - 1u);
    wg_r0 = find_run(first_gi, batch_p.run_start, last_run);
  }
  if (lid == 1u) {
    let end_gi = min(wid.x * 256u + 255u, batch_p.total_quads - 1u);
    wg_r1 = find_run(end_gi, batch_p.run_start, last_run);
  }
  workgroupBarrier();

  let gi = gid.x;
  var visible = false;
  var q = 0u;

  if (gi < batch_p.total_quads) {
    let r0 = wg_r0;
    let r1 = wg_r1;
    let r = select(find_run(gi, r0, r1), r0, r0 == r1);
    let run = runs_in[r];
    q = run.x + (gi - run.y);

    let raw = unit_quads[q];
    let w0 = raw.x;
    let lx = f32(w0 & 15u);
    let ly = f32((w0 >> 4u) & 15u);
    let lz = f32((w0 >> 8u) & 15u);
    let dir = (w0 >> 12u) & 7u;
    let sec_idx = raw.y & 0x3ffffu;

    let face_off = vec3<f32>(
      select(0.0, 1.0, dir == 5u),
      select(0.0, 1.0, dir == 1u),
      select(0.0, 1.0, dir == 3u),
    );
    let base = sections[sec_idx].xyz + vec3<f32>(lx, ly, lz) + face_off;

    // Exact per-quad backface rejection in perspective mode before matrix mul.
    let d_axis = select(
      select(cull_u.eye_ortho.y - base.y, cull_u.eye_ortho.z - base.z, dir >= 2u),
      cull_u.eye_ortho.x - base.x,
      dir >= 4u,
    );
    let facing = select(-d_axis, d_axis, (dir & 1u) != 0u);
    if (cull_u.eye_ortho.w != 0.0 || facing >= -1e-4) {
      let vp = cull_u.vp;
      let p0 = vp * vec4<f32>(base, 1.0);
      let du = select(vp[0], vp[1], dir >= 4u);
      let dv = select(vp[2], vp[1], dir == 2u || dir == 3u);
      let p1 = p0 + du;
      let p2 = p0 + dv;
      let p3 = p1 + dv;

      let min_w = min(min(p0.w, p1.w), min(p2.w, p3.w));
      if (min_w <= 0.1) {
        visible = true;
      } else {
        let n0 = p0.xyz / p0.w;
        let n1 = p1.xyz / p1.w;
        let n2 = p2.xyz / p2.w;
        let n3 = p3.xyz / p3.w;
        let min_nx = min(min(n0.x, n1.x), min(n2.x, n3.x));
        let max_nx = max(max(n0.x, n1.x), max(n2.x, n3.x));
        let min_ny = min(min(n0.y, n1.y), min(n2.y, n3.y));
        let max_ny = max(max(n0.y, n1.y), max(n2.y, n3.y));
        let max_z = max(max(n0.z, n1.z), max(n2.z, n3.z));

        if (max_nx >= -1.0 && min_nx <= 1.0 && max_ny >= -1.0 && min_ny <= 1.0 && max_z > 0.0) {
          let half_w = f32(cull_u.dims.x) * 0.5;
          let half_h = f32(cull_u.dims.y) * 0.5;
          let w0_u = cull_u.dims.z;
          let h0_u = cull_u.dims.w;
          let sx0 = (min_nx * 0.5 + 0.5) * half_w;
          let sx1 = (max_nx * 0.5 + 0.5) * half_w;
          let sy0 = (0.5 - max_ny * 0.5) * half_h;
          let sy1 = (0.5 - min_ny * 0.5) * half_h;

          // +/-0.5 mip-0 texel (+/-1 full-res pixel) border for 4x MSAA safety.
          let ix0 = min(u32(max(floor(sx0 - 0.5), 0.0)), w0_u - 1u);
          let ix1 = min(u32(max(floor(sx1 + 0.5), 0.0)), w0_u - 1u);
          let iy0 = min(u32(max(floor(sy0 - 0.5), 0.0)), h0_u - 1u);
          let iy1 = min(u32(max(floor(sy1 + 0.5), 0.0)), h0_u - 1u);

          let span = max(ix1 - ix0, iy1 - iy0);
          let max_mip = cull_u.counts.x;
          var mip = 0u;
          if (span > 1u) {
            mip = 31u - countLeadingZeros(span);
          }
          mip = min(mip, max_mip);
          var tx0 = ix0 >> mip;
          var tx1 = ix1 >> mip;
          var ty0 = iy0 >> mip;
          var ty1 = iy1 >> mip;
          if ((tx1 - tx0) > 1u || (ty1 - ty0) > 1u) {
            mip = min(mip + 1u, max_mip);
            tx0 = ix0 >> mip;
            tx1 = ix1 >> mip;
            ty0 = iy0 >> mip;
            ty1 = iy1 >> mip;
          }
          let mip_i = i32(mip);
          let z_test = max_z * 1.0001 + 1e-7;
          let d00 = textureLoad(hiz_tex, vec2<i32>(i32(tx0), i32(ty0)), mip_i).r;
          let d10 = textureLoad(hiz_tex, vec2<i32>(i32(tx1), i32(ty0)), mip_i).r;
          let d01 = textureLoad(hiz_tex, vec2<i32>(i32(tx0), i32(ty1)), mip_i).r;
          let d11 = textureLoad(hiz_tex, vec2<i32>(i32(tx1), i32(ty1)), mip_i).r;
          visible = z_test >= min(min(d00, d10), min(d01, d11));
        }
      }
    }
  }

  let lane = lid >> 5u;
  let bit = lid & 31u;
  if (visible) {
    atomicOr(&wg_mask[lane], 1u << bit);
  }
  workgroupBarrier();
  if (lid == 0u) {
    var acc = 0u;
    for (var k = 0u; k < 8u; k += 1u) {
      wg_lane_off[k] = acc;
      acc += countOneBits(atomicLoad(&wg_mask[k]));
    }
    if (acc > 0u) {
      wg_base = atomicAdd(&batch_state[batch_p.batch_id * 2u + 1u], acc);
    }
  }
  workgroupBarrier();
  if (visible) {
    let m = atomicLoad(&wg_mask[lane]);
    let before = select((1u << bit) - 1u, 0u, bit == 0u);
    let local_idx = wg_lane_off[lane] + countOneBits(m & before);
    visible_quad_ids[batch_p.batch_base + wg_base + local_idx] = q;
  }
}

const CHUNK_QUADS = 262144u;
const SLOTS_PER_BATCH = 8u;

@group(0) @binding(12) var<storage, read> batch_state_ro: array<u32>;
@group(0) @binding(13) var<storage, read_write> indirect_out: array<DrawIndexedIndirect>;

@compute @workgroup_size(64)
fn cs_build_indirect(@builtin(global_invocation_id) gid: vec3<u32>) {
  let b = gid.x;
  if (b >= cull_u.counts.y) {
    return;
  }
  let base = batch_state_ro[b * 2u];
  let total = batch_state_ro[b * 2u + 1u];
  let out_base = b * SLOTS_PER_BATCH;
  for (var k = 0u; k < SLOTS_PER_BATCH; k += 1u) {
    let start = k * CHUNK_QUADS;
    let cnt = select(0u, min(total - start, CHUNK_QUADS), total > start);
    indirect_out[out_base + k] = DrawIndexedIndirect(
      cnt * 6u,
      select(0u, 1u, cnt > 0u),
      0u,
      i32((base + start) * 4u),
      0u,
    );
  }
}
