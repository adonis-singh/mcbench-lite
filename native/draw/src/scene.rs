// The block quads a picture draws: the mesher's (renderer/, BlueMap's tile
// mesher with Minecraft's culling, models and light, used as a library and
// its tiles meshed in parallel), shaded with see_build's equations
// (each block's shade recomputed from the mesher's world: corner occlusion
// by the three blocks around a corner, smooth light, a face's light from
// the cell it faces, 1.15 for emitters, a block entity renderer's quads in
// their block's light unshaded).
//
// `Quad` is the canonical form the comparisons read; `Instance` is what the
// GPU draws, one per quad (gpu.rs draws each as two triangles, 0-1-2 and
// 0-2-3, as deepslate indexes them).

use crate::assets::{Atlas, Facts};
use mcbench_renderer::mesh;
use mcbench_renderer::pack::{self, Pack};
use mcbench_renderer::tile::{self, Tile};
use mcbench_renderer::world::World;
use rayon::prelude::*;

pub const AO_CURVE: [f32; 4] = [1.0, 0.78, 0.58, 0.42];

// The meshing pool's size: tiles are meshed on at most this many threads
// (fewer on a machine with fewer processors), whatever rayon's own pool
// holds. Each meshing thread keeps its tile's scratch and the tile's quads
// until they are handed over, and the ordered meshing (`tiles_in_order`)
// meshes at most two tiles a thread ahead of the upload, so the meshing's
// memory grows with this number and not with the machine's processors.
// Measured on linux-host (32 processors) with tests/serve.rs
// resident_memory_stays_within_the_bound (a checkerboard whose tiles each
// draw 196,608 faces; its bound 1,200 MiB): when the meshing took every
// processor rayon had, the peak was 765 to 830 MiB on 4 of them, 1,060 on
// 8, 1,311 to 1,534 on 16 and 1,310 to 1,811 on 32 (about 60 to 75 MiB a
// thread); with this pool, 972 to 1,112 MiB whether rayon has 4 or 32,
// on the RTX 5090 and on SwiftShader alike.
// The meshing pool's size: leaves 2 cores free on >=4-core machines so live
// meshing never starves the render thread or Metal submission, while keeping
// peak meshing memory bounded on high-core machines.
pub const MESH_THREADS: usize = 6;

// The meshing pool (at most MESH_THREADS threads).
pub fn mesh_pool() -> &'static rayon::ThreadPool {
    static POOL: std::sync::OnceLock<rayon::ThreadPool> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        let processors = std::thread::available_parallelism().map_or(1, |n| n.get());
        let threads = if processors >= 4 {
            (processors - 2).clamp(2, MESH_THREADS)
        } else {
            processors.max(1)
        };
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("mcbench-mesh-{i}"))
            .build()
            .expect("the meshing pool starts")
    })
}

pub fn light_curve(level: f32) -> f32 {
    0.25 + 0.75 * (level / 15.0).powf(1.4)
}

// Exact bit-for-bit lookup table for `light_curve(sum as f32 / count as f32)`
// over all integer `sum` in `0..=60` and `count` in `1..=4`.
#[inline]
fn light_curve_lut(sum: i32, count: i32) -> f32 {
    static LUT: std::sync::OnceLock<[f32; 244]> = std::sync::OnceLock::new();
    let table = LUT.get_or_init(|| {
        let mut t = [0.0f32; 244];
        for count in 1..=4i32 {
            for sum in 0..=60i32 {
                t[((count - 1) * 61 + sum) as usize] = light_curve(sum as f32 / count as f32);
            }
        }
        t
    });
    table[((count - 1) * 61 + sum) as usize]
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Quad {
    // Corners in see_build's world (the page's heights: Minecraft's less
    // the offset).
    pub corners: [[f32; 3]; 4],
    pub normal: [f32; 3],
    // Index into the scene's texture names.
    pub texture: u32,
    // Texture coordinates over the texture (0..1).
    pub uv: [[f32; 2]; 4],
    pub tint: [f32; 3],
    // The brightness each corner's colour is the tint times.
    pub shade: [f32; 4],
    // Each corner's sky and block light levels (0 to 15, averaged as its
    // shade's light is): what the live view's night reads (Minecraft's
    // lightmap is indexed by both). The day's shade does not read them.
    #[serde(default)]
    pub light: [[f32; 2]; 4],
    pub transparent: bool,
    // tile::MODEL, FLUID or ENTITY.
    pub kind: u8,
    // The drawing block, at the page's heights.
    pub block: [i32; 3],
    pub emissive: bool,
}

// One quad as the GPU draws it (gpu.rs vertex layout): its corners, their
// texture coordinates over the atlas square, the brightness of each corner
// halved (so 1.15 fits a unit range), the tint, an overlay (OverlayTexture:
// RGB and the share of the colour kept; blocks keep all of it), and each
// corner's sky and block light as Minecraft packs a level into a lightmap
// coordinate (16 a level: 0 to 240), which the day's shading does not read.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Instance {
    pub corners: [[f32; 3]; 4],
    pub uv: [[f32; 2]; 4],
    pub shade: [u16; 4],
    pub tint: [u16; 4],
    pub overlay: [u8; 4],
    pub light: [u8; 8],
}

pub const INSTANCE_BYTES: usize = std::mem::size_of::<Instance>();

// Compact 16-byte representation of an axis-aligned unit-grid block face
// inside a 16x16x16 section (99.7%+ of quads on large builds):
// - w0: lx(4) | ly(4) | lz(4) | dir(3) | diag_flip(1) | uv_orient(3) | tint_id(13)
// - w1: section_idx(18) | tex_id(14)
// - shade01: unorm16(shade[0]/2) | (unorm16(shade[1]/2) << 16)
// - shade23: unorm16(shade[2]/2) | (unorm16(shade[3]/2) << 16)
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, bytemuck::Pod, bytemuck::Zeroable)]
pub struct UnitQuad {
    pub w0: u32,
    pub w1: u32,
    pub shade01: u32,
    pub shade23: u32,
}

pub const UNIT_QUAD_BYTES: usize = std::mem::size_of::<UnitQuad>();

// Separate per-quad night light stream (only fetched by the GPU in Night mode,
// keeping the Day vertex hot path at exactly 16 bytes/quad).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, bytemuck::Pod, bytemuck::Zeroable)]
pub struct NightLight {
    pub light: [u8; 8],
}

pub const NIGHT_LIGHT_BYTES: usize = std::mem::size_of::<NightLight>();

// Canonical CCW corner offsets for each cardinal direction (-Y,+Y,-Z,+Z,-X,+X).
const UNIT_CORNERS: [[[f32; 3]; 4]; 6] = [
    [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 0.0, 1.0], [0.0, 0.0, 1.0]],
    [[0.0, 1.0, 0.0], [0.0, 1.0, 1.0], [1.0, 1.0, 1.0], [1.0, 1.0, 0.0]],
    [[1.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
    [[0.0, 1.0, 1.0], [0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [1.0, 1.0, 1.0]],
    [[0.0, 1.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 1.0]],
    [[1.0, 1.0, 1.0], [1.0, 0.0, 1.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
];

#[inline]
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_pack_unit_quad(
    corners: &[[f32; 3]; 4],
    raw_uv: &[[f32; 2]; 4],
    normal: [f32; 3],
    shade: [f32; 4],
    light: [[f32; 2]; 4],
    block: [i32; 3],
    texture: u32,
    tint_id: u16,
) -> Option<(u8, UnitQuad, NightLight)> {
    if texture >= 16384 || tint_id >= 8192 {
        return None;
    }
    let dir: u8 = if normal[1] < -0.999 {
        0
    } else if normal[1] > 0.999 {
        1
    } else if normal[2] < -0.999 {
        2
    } else if normal[2] > 0.999 {
        3
    } else if normal[0] < -0.999 {
        4
    } else if normal[0] > 0.999 {
        5
    } else {
        return None;
    };
    let canon = &UNIT_CORNERS[dir as usize];
    let bx = block[0] as f32;
    let by = block[1] as f32;
    let bz = block[2] as f32;
    let c0 = [corners[0][0] - bx, corners[0][1] - by, corners[0][2] - bz];
    let mut r = 4usize;
    for (idx, cc) in canon.iter().enumerate() {
        if (c0[0] - cc[0]).abs() < 1e-4
            && (c0[1] - cc[1]).abs() < 1e-4
            && (c0[2] - cc[2]).abs() < 1e-4
        {
            r = idx;
            break;
        }
    }
    if r == 4 {
        return None;
    }
    for i in 1..4 {
        let cc = &canon[(r + i) & 3];
        if (corners[i][0] - bx - cc[0]).abs() >= 1e-4
            || (corners[i][1] - by - cc[1]).abs() >= 1e-4
            || (corners[i][2] - bz - cc[2]).abs() >= 1e-4
        {
            return None;
        }
    }
    let mut c_shade = [0.0f32; 4];
    let mut c_light = [[0.0f32; 2]; 4];
    let mut c_uv = [0u8; 4];
    for i in 0..4 {
        let ci = (r + i) & 3;
        c_shade[ci] = shade[i];
        c_light[ci] = light[i];
        let u = raw_uv[i][0];
        let v = raw_uv[i][1];
        let u_bit = if u.abs() < 1e-4 {
            0u8
        } else if (u - 1.0).abs() < 1e-4 {
            1u8
        } else {
            return None;
        };
        let v_bit = if v.abs() < 1e-4 {
            0u8
        } else if (v - 1.0).abs() < 1e-4 {
            1u8
        } else {
            return None;
        };
        c_uv[ci] = match (u_bit, v_bit) {
            (0, 0) => 0,
            (0, 1) => 1,
            (1, 1) => 2,
            _ => 3,
        };
    }
    let u0 = c_uv[0];
    let uv_orient = if c_uv[1] == ((u0 + 1) & 3)
        && c_uv[2] == ((u0 + 2) & 3)
        && c_uv[3] == ((u0 + 3) & 3)
    {
        u0
    } else if c_uv[1] == ((u0 + 3) & 3)
        && c_uv[2] == ((u0 + 2) & 3)
        && c_uv[3] == ((u0 + 1) & 3)
    {
        4 + u0
    } else {
        return None;
    };
    let lx = block[0].rem_euclid(16) as u32;
    let ly = block[1].rem_euclid(16) as u32;
    let lz = block[2].rem_euclid(16) as u32;
    let diag_flip = (r & 1) as u32;
    let w0 = lx
        | (ly << 4)
        | (lz << 8)
        | ((dir as u32) << 12)
        | (diag_flip << 15)
        | ((uv_orient as u32) << 16)
        | ((tint_id as u32) << 19);
    let w1 = texture << 18;
    let shade01 = (unorm16(c_shade[0] / 2.0) as u32) | ((unorm16(c_shade[1] / 2.0) as u32) << 16);
    let shade23 = (unorm16(c_shade[2] / 2.0) as u32) | ((unorm16(c_shade[3] / 2.0) as u32) << 16);
    let level = |l: f32| (l.clamp(0.0, 15.0) * 16.0).round() as u8;
    let nl = NightLight {
        light: [
            level(c_light[0][0]),
            level(c_light[0][1]),
            level(c_light[1][0]),
            level(c_light[1][1]),
            level(c_light[2][0]),
            level(c_light[2][1]),
            level(c_light[3][0]),
            level(c_light[3][1]),
        ],
    };
    Some((
        dir,
        UnitQuad {
            w0,
            w1,
            shade01,
            shade23,
        },
        nl,
    ))
}

fn unorm16(v: f32) -> u16 {
    (v.clamp(0.0, 1.0) * 65535.0).round() as u16
}

impl Instance {
    // `light`: each corner's sky and block light levels.
    pub fn new(
        corners: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        shade: [f32; 4],
        tint: [f32; 3],
        overlay: [f32; 4],
        light: [[f32; 2]; 4],
    ) -> Instance {
        let level = |l: f32| (l.clamp(0.0, 15.0) * 16.0).round() as u8;
        Instance {
            corners,
            uv,
            shade: shade.map(|s| unorm16(s / 2.0)),
            tint: [unorm16(tint[0]), unorm16(tint[1]), unorm16(tint[2]), 0],
            overlay: overlay.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8),
            light: [
                level(light[0][0]),
                level(light[0][1]),
                level(light[1][0]),
                level(light[1][1]),
                level(light[2][0]),
                level(light[2][1]),
                level(light[3][0]),
                level(light[3][1]),
            ],
        }
    }
}

// Quad.normal of deepslate: (v1 - v0) x (v2 - v0), normalized.
pub fn normal_of(c: &[[f32; 3]; 4]) -> [f32; 3] {
    let e1 = [c[1][0] - c[0][0], c[1][1] - c[0][1], c[1][2] - c[0][2]];
    let e2 = [c[2][0] - c[0][0], c[2][1] - c[0][1], c[2][2] - c[0][2]];
    let n = [
        e1[1] * e2[2] - e1[2] * e2[1],
        e1[2] * e2[0] - e1[0] * e2[2],
        e1[0] * e2[1] - e1[1] * e2[0],
    ];
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if l == 0.0 {
        n
    } else {
        n.map(|v| v / l)
    }
}

// What drawing a world reads besides the world.
pub struct Draw<'a> {
    pub pack: &'a Pack,
    pub facts: &'a [Facts],
    pub y_offset: i32,
}

impl Draw<'_> {
    // The light see_build reads at a cell of the page's heights: the
    // brighter of the mesher's sky and block light there.
    pub fn cell_light(&self, world: &World, [x, y, z]: [i32; 3]) -> i32 {
        let (sky, block) = world.light([x, y + self.y_offset, z]);
        sky.max(block)
    }

    // The mesher's sky and block light at a cell of the page's heights.
    pub fn cell_levels(&self, world: &World, [x, y, z]: [i32; 3]) -> [f32; 2] {
        let (sky, block) = world.light([x, y + self.y_offset, z]);
        [sky as f32, block as f32]
    }

    // A tile's quads (face pairs 2k, 2k + 1 as Tile::quad wrote them).
    fn tile_quads(&self, world: &World, tile: &Tile, tx: i32, tz: i32, out: &mut Vec<Quad>) {
        let (ox, oz) = (tx * 32 + 2, tz * 32 + 2);
        let yo = self.y_offset as f32;
        for q in 0..tile.size / 2 {
            let (f0, f1) = (2 * q, 2 * q + 1);
            let p = |face: usize, c: usize| {
                let at = face * 9 + c * 3;
                [
                    tile.position[at] + ox as f32,
                    tile.position[at + 1] - yo,
                    tile.position[at + 2] + oz as f32,
                ]
            };
            let corners = [p(f0, 0), p(f0, 1), p(f0, 2), p(f1, 2)];
            let uv =
                |face: usize, c: usize| [tile.uv[face * 6 + c * 2], tile.uv[face * 6 + c * 2 + 1]];
            let source = tile.source[f0];
            let emissive = self.pack.states[source.state as usize].emission > 0;
            let normal = normal_of(&corners);
            let entity_level = tile.sunlight[f0].max(tile.blocklight[f0]) as i32;
            let (shade, light, _) = self.shade_and_levels(
                world,
                &corners,
                normal,
                source,
                emissive,
                entity_level,
                [tile.sunlight[f0] as f32, tile.blocklight[f0] as f32],
            );
            let f = self.facts[source.state as usize];
            let c = &tile.color[f0 * 3..f0 * 3 + 3];
            out.push(Quad {
                corners,
                normal,
                texture: tile.material[f0] as u32,
                uv: [uv(f0, 0), uv(f0, 1), uv(f0, 2), uv(f1, 2)],
                tint: [c[0], c[1], c[2]],
                shade,
                transparent: if source.kind == tile::FLUID {
                    f.fluid_blended
                } else {
                    f.model_blended
                },
                kind: source.kind,
                block: [source.at[0], source.at[1] - self.y_offset, source.at[2]],
                emissive,
                light,
            });
        }
    }

    // emitBlock's shading and corner (sky, block) light levels computed in a
    // single pass over the mesher's world: when the 3x3 plane around the face's
    // neighbor cell fits in one section, all 9 cells are read via a single
    // section lookup (`world.look_plane`), and uniform air sections short-circuit.
    // Also returns the neighbor cell's block state so cutout interior checks
    // avoid a second `world.look`.
    #[allow(clippy::too_many_arguments)]
    fn shade_and_levels(
        &self,
        world: &World,
        c: &[[f32; 3]; 4],
        n: [f32; 3],
        source: tile::Source,
        emissive: bool,
        entity_level: i32,
        face: [f32; 2],
    ) -> ([f32; 4], [[f32; 2]; 4], Option<u32>) {
        if source.kind == tile::ENTITY {
            let s = if emissive {
                1.15
            } else {
                light_curve_lut(entity_level, 1)
            };
            return ([s; 4], [face; 4], None);
        }
        let pack = self.pack;
        let center = [0, 1, 2].map(|i| (c[0][i] + c[1][i] + c[2][i] + c[3][i]) / 4.0);
        let f = [0, 1, 2].map(|i| (center[i] + n[i] * 0.5).floor() as i32);
        let axis = if n[0].abs() > 0.99 {
            0
        } else if n[1].abs() > 0.99 {
            1
        } else if n[2].abs() > 0.99 {
            2
        } else {
            3
        };
        let on_boundary = axis < 3 && (center[axis] - center[axis].round()).abs() < 1e-3;
        if !on_boundary {
            let (face_state, face_sky, face_block) =
                world.look([f[0], f[1] + self.y_offset, f[2]]);
            let face_level = face_sky.max(face_block);
            let face_levels = [face_sky as f32, face_block as f32];
            let face_light = if emissive {
                1.15
            } else {
                light_curve_lut(face_level, 1)
            };
            return ([face_light; 4], [face_levels; 4], Some(face_state));
        }
        let a1 = if axis == 0 { 1 } else { 0 };
        let a2 = if axis == 2 { 1 } else { 2 };
        let cells = match world.look_plane([f[0], f[1] + self.y_offset, f[2]], a1, a2) {
            mcbench_renderer::world::Plane3x3::UniformAir(air_state, sky, block)
                if pack.states[air_state as usize].has(pack::AIR) =>
            {
                let level = sky.max(block);
                let s = if emissive {
                    1.15
                } else {
                    AO_CURVE[0] * light_curve_lut(level * 4, 4)
                };
                return ([s; 4], [[sky as f32, block as f32]; 4], Some(air_state));
            }
            mcbench_renderer::world::Plane3x3::UniformAir(state, sky, block) => {
                [(state, sky, block); 9]
            }
            mcbench_renderer::world::Plane3x3::Cells(cells) => cells,
        };
        let (face_state, face_sky, face_block) = cells[4];
        let face_level = face_sky.max(face_block);
        let air = pack.air;
        let mut info = [(false, false, 0i32, 0i32); 9];
        for (slot, &(state, sky, block)) in cells.iter().enumerate() {
            if slot == 4 {
                continue;
            }
            if state == air {
                info[slot] = (false, false, sky, block);
            } else {
                let st = &pack.states[state as usize];
                if st.has(pack::AIR) {
                    info[slot] = (false, false, sky, block);
                } else {
                    info[slot] = (
                        st.has(pack::SHADES),
                        self.facts[state as usize].full,
                        sky,
                        block,
                    );
                }
            }
        }
        let mut out_shade = [0.0f32; 4];
        let mut out_light = [[0.0f32; 2]; 4];
        let f_a1 = f[a1] as f32 + 0.5;
        let f_a2 = f[a2] as f32 + 0.5;
        for (i, v) in c.iter().enumerate() {
            let r1 = if v[a1] > f_a1 { 2usize } else { 0usize };
            let r2 = if v[a2] > f_a2 { 2usize } else { 0usize };
            let n1 = info[r1 * 3 + 1];
            let n2 = info[3 + r2];
            let nc = info[r1 * 3 + r2];
            let (mut sum_sky, mut sum_block, mut sum_max, mut count) =
                (face_sky, face_block, face_level, 1i32);
            for (_, full, sky, block) in [n1, n2, nc] {
                if !full {
                    sum_sky += sky;
                    sum_block += block;
                    sum_max += sky.max(block);
                    count += 1;
                }
            }
            let inv = 1.0 / count as f32;
            out_light[i] = [sum_sky as f32 * inv, sum_block as f32 * inv];
            out_shade[i] = if emissive {
                1.15
            } else {
                let occ = if n1.0 && n2.0 {
                    3
                } else {
                    n1.0 as usize + n2.0 as usize + nc.0 as usize
                };
                AO_CURVE[occ] * light_curve_lut(sum_max, count)
            };
        }
        (out_shade, out_light, Some(face_state))
    }

    // Every tile of the world meshed, in parallel, into quads, in tile order.
    pub fn quads(&self, world: &World) -> Vec<Quad> {
        let tiles = mesh::tiles(world);
        let per_tile: Vec<Vec<Quad>> = mesh_pool().install(|| {
            tiles
                .par_iter()
                .map_init(Tile::default, |tile, &(x, z)| {
                    mesh::tile_for_draw(self.pack, world, x, z, tile);
                    let mut out = Vec::with_capacity(tile.size / 2);
                    self.tile_quads(world, tile, x, z, &mut out);
                    out
                })
                .collect()
        });
        per_tile.into_iter().flatten().collect()
    }

    // One tile's quads as compact section-bucketed UnitQuads (solid + cutout)
    // plus general Instances for non-unit faces and blended quads.
    pub fn tile(
        &self,
        world: &World,
        atlas: &Atlas,
        boxes: &[Option<[u32; 4]>],
        (x, z): (i32, i32),
        tile: &mut Tile,
    ) -> TileOut {
        let (ox, oz) = (x * 32 + 2, z * 32 + 2);
        let mut out = TileOut {
            solid_quads: std::array::from_fn(|_| Vec::new()),
            solid_lights: std::array::from_fn(|_| Vec::new()),
            cutout_quads: std::array::from_fn(|_| Vec::new()),
            cutout_lights: std::array::from_fn(|_| Vec::new()),
            cutout_inner_quads: std::array::from_fn(|_| Vec::new()),
            cutout_inner_lights: std::array::from_fn(|_| Vec::new()),
            sections: Vec::new(),
            section_heights: Vec::new(),
            section_hashes: Vec::new(),
            unit_bounds: [[f32::INFINITY; 3], [f32::NEG_INFINITY; 3]],
            opaque: Vec::new(),
            blocks: Vec::new(),
            blended: Vec::new(),
            missing: Vec::new(),
            opaque_bounds: [[f32::INFINITY; 3], [f32::NEG_INFINITY; 3]],
            heights: ColumnHeights::default(),
            digest: 0,
        };
        let psx0 = ox.div_euclid(16);
        let psx1 = (ox + 31).div_euclid(16);
        let psz0 = oz.div_euclid(16);
        let psz1 = (oz + 31).div_euclid(16);
        let mut secs: Vec<SectionOut> = Vec::new();
        for psx in psx0..=psx1 {
            let bx0 = (psx * 16).max(ox);
            let bx1 = (psx * 16 + 16).min(ox + 32);
            for psz in psz0..=psz1 {
                let bz0 = (psz * 16).max(oz);
                let bz1 = (psz * 16 + 16).min(oz + 32);
                let mut col_min = i32::MAX;
                let mut col_max = i32::MIN;
                for wx in bx0..bx1 {
                    for wz in bz0..bz1 {
                        if !world.mask.contains(wx, wz) {
                            continue;
                        }
                        let (top, floor) = world.span(wx, wz);
                        if top >= floor {
                            col_min = col_min.min(floor);
                            col_max = col_max.max(top);
                        }
                    }
                }
                if col_min > col_max {
                    continue;
                }
                let psy0 = (col_min - self.y_offset).div_euclid(16);
                let psy1 = (col_max - self.y_offset).div_euclid(16);
                for psy in psy0..=psy1 {
                    let y_min = psy * 16 + self.y_offset;
                    let y_max = y_min + 15;
                    if !world.has_blocks(psx * 16, y_min, psz * 16)
                        && !world.has_blocks(psx * 16, y_max, psz * 16)
                    {
                        continue;
                    }
                    let (sec_out, _) = self.section_with_cache(
                        world,
                        atlas,
                        boxes,
                        (x, z),
                        [psx, psy, psz],
                        tile,
                        false,
                    );
                    if !sec_out.is_empty() {
                        secs.push(sec_out);
                    }
                }
            }
        }
        // Flatten per-direction section buckets (already in [psx, psz, psy] order).
        let mut total_solid = [0usize; 6];
        let mut total_cutout = [0usize; 6];
        let mut total_cutout_inner = [0usize; 6];
        let mut total_opaque = 0usize;
        let mut total_blended = 0usize;
        for s in &secs {
            for d in 0..6 {
                total_solid[d] += s.solid_quads[d].len();
                total_cutout[d] += s.cutout_quads[d].len();
                total_cutout_inner[d] += s.cutout_inner_quads[d].len();
            }
            total_opaque += s.opaque.len();
            total_blended += s.blended.len();
        }
        for d in 0..6 {
            out.solid_quads[d].reserve(total_solid[d]);
            out.solid_lights[d].reserve(total_solid[d]);
            out.cutout_quads[d].reserve(total_cutout[d]);
            out.cutout_lights[d].reserve(total_cutout[d]);
            out.cutout_inner_quads[d].reserve(total_cutout_inner[d]);
            out.cutout_inner_lights[d].reserve(total_cutout_inner[d]);
        }
        out.opaque.reserve(total_opaque);
        out.blocks.reserve(total_opaque);
        out.blended.reserve(total_blended);
        out.sections.reserve(secs.len());
        out.section_heights.reserve(secs.len());
        out.section_hashes.reserve(secs.len());
        for s in secs {
            let at = s.at;
            s.heights.merge_into(ox, oz, at, &mut out.heights);
            let mut solid_off = [0u32; 6];
            let mut solid_len = [0u32; 6];
            let mut cutout_off = [0u32; 6];
            let mut cutout_len = [0u32; 6];
            let mut cutout_inner_off = [0u32; 6];
            let mut cutout_inner_len = [0u32; 6];
            for k in 0..3 {
                out.unit_bounds[0][k] = out.unit_bounds[0][k].min(s.aabb_min[k]);
                out.unit_bounds[1][k] = out.unit_bounds[1][k].max(s.aabb_max[k]);
                out.opaque_bounds[0][k] = out.opaque_bounds[0][k].min(s.opaque_bounds[0][k]);
                out.opaque_bounds[1][k] = out.opaque_bounds[1][k].max(s.opaque_bounds[1][k]);
            }
            for d in 0..6 {
                solid_off[d] = out.solid_quads[d].len() as u32;
                solid_len[d] = s.solid_quads[d].len() as u32;
                out.solid_quads[d].extend_from_slice(&s.solid_quads[d]);
                out.solid_lights[d].extend_from_slice(&s.solid_lights[d]);
                cutout_off[d] = out.cutout_quads[d].len() as u32;
                cutout_len[d] = s.cutout_quads[d].len() as u32;
                out.cutout_quads[d].extend_from_slice(&s.cutout_quads[d]);
                out.cutout_lights[d].extend_from_slice(&s.cutout_lights[d]);
                cutout_inner_off[d] = out.cutout_inner_quads[d].len() as u32;
                cutout_inner_len[d] = s.cutout_inner_quads[d].len() as u32;
                out.cutout_inner_quads[d].extend_from_slice(&s.cutout_inner_quads[d]);
                out.cutout_inner_lights[d].extend_from_slice(&s.cutout_inner_lights[d]);
            }
            let opaque_off = out.opaque.len() as u32;
            let opaque_len = s.opaque.len() as u32;
            out.opaque.extend_from_slice(&s.opaque);
            out.blocks.extend_from_slice(&s.blocks);
            let blended_off = out.blended.len() as u32;
            let blended_len = s.blended.len() as u32;
            out.blended.extend_from_slice(&s.blended);
            let missing_off = out.missing.len() as u32;
            let missing_len = s.missing.len() as u32;
            out.missing.extend_from_slice(&s.missing);
            out.sections.push(SectionCounts {
                at,
                aabb_min: s.aabb_min,
                aabb_max: s.aabb_max,
                solid_off,
                solid_len,
                cutout_off,
                cutout_len,
                cutout_inner_off,
                cutout_inner_len,
                opaque_off,
                opaque_len,
                blended_off,
                blended_len,
                missing_off,
                missing_len,
                opaque_bounds: s.opaque_bounds,
                cutout_mip2_opaque: s.cutout_mip2_opaque,
                digest: s.digest,
            });
            out.section_heights.push(s.heights);
            out.section_hashes.push(s.hashes);
        }
        out.heights.compact(ox, oz);
        out.digest = tile_digest_from_sections(&out.sections);
        out
    }

    // Meshes a single 16x16x16 page-coordinate section `sec_at = [psx, psy, psz]`
    // clipped to tile `(x, z)`, producing bit-exact quads and digest matching
    // `Draw::tile` for that section. Uses a stack-local 18x18x18 L1 halo for
    // O(1) smooth lighting and optionally returns a `CachedSection` for instant
    // light-only re-shading on subsequent ticks.
    pub fn section(
        &self,
        world: &World,
        atlas: &Atlas,
        boxes: &[Option<[u32; 4]>],
        (x, z): (i32, i32),
        sec_at: [i32; 3],
        tile: &mut Tile,
    ) -> SectionOut {
        self.section_with_cache(world, atlas, boxes, (x, z), sec_at, tile, false)
            .0
    }

    #[allow(clippy::too_many_arguments)]
    pub fn section_with_cache(
        &self,
        world: &World,
        atlas: &Atlas,
        boxes: &[Option<[u32; 4]>],
        (x, z): (i32, i32),
        sec_at: [i32; 3],
        tile: &mut Tile,
        want_cache: bool,
    ) -> (SectionOut, Option<CachedSection>) {
        let [psx, psy, psz] = sec_at;
        let x0 = psx * 16;
        let z0 = psz * 16;
        let y_min = psy * 16 + self.y_offset;
        let y_max = y_min + 15;
        let (ox, oz) = (x * 32 + 2, z * 32 + 2);
        let bx0 = x0.max(ox);
        let bx1 = (x0 + 16).min(ox + 32);
        let bz0 = z0.max(oz);
        let bz1 = (z0 + 16).min(oz + 32);
        let yo = self.y_offset as f32;
        let size = atlas.side as f32;
        const DIR_STEP: [[i32; 3]; 6] = [
            [0, -1, 0],
            [0, 1, 0],
            [0, 0, -1],
            [0, 0, 1],
            [-1, 0, 0],
            [1, 0, 0],
        ];
        let mut out = SectionOut {
            tile: (x, z),
            at: sec_at,
            aabb_min: [f32::INFINITY; 3],
            aabb_max: [f32::NEG_INFINITY; 3],
            solid_quads: std::array::from_fn(|_| Vec::new()),
            solid_lights: std::array::from_fn(|_| Vec::new()),
            cutout_quads: std::array::from_fn(|_| Vec::new()),
            cutout_lights: std::array::from_fn(|_| Vec::new()),
            cutout_inner_quads: std::array::from_fn(|_| Vec::new()),
            cutout_inner_lights: std::array::from_fn(|_| Vec::new()),
            cutout_mip2_opaque: true,
            opaque: Vec::new(),
            blocks: Vec::new(),
            opaque_bounds: [[f32::INFINITY; 3], [f32::NEG_INFINITY; 3]],
            blended: Vec::new(),
            missing: Vec::new(),
            heights: SecHeights::default(),
            hashes: SectionHashes::default(),
            digest: 0,
        };
        if bx0 >= bx1 || bz0 >= bz1 {
            let (digest, hashes) = section_digest(
                sec_at,
                &out.solid_quads,
                &out.solid_lights,
                &out.cutout_quads,
                &out.cutout_lights,
                &out.cutout_inner_quads,
                &out.cutout_inner_lights,
                &out.opaque,
                &out.blended,
                &out.missing,
            );
            out.digest = digest;
            out.hashes = hashes;
            return (out, None);
        }

        // Fill an L1-resident 18x18x18 halo once for the entire section.
        let mut halo_states = [0u32; 5832];
        let mut halo_sky = [15u8; 5832];
        let mut halo_block = [0u8; 5832];
        world.fill_halo(
            [x0, y_min, z0],
            &mut halo_states,
            &mut halo_sky,
            &mut halo_block,
        );
        let mut halo_flags = [0u8; 5832];
        self.build_halo_flags(&halo_states, &mut halo_flags);
        let sec_page_origin = [x0, psy * 16, z0];
        let mut cacheable = want_cache;
        let mut opaque_emissive: Vec<bool> = Vec::new();
        let mut blended_emissive: Vec<bool> = Vec::new();

        let full_mask = world.mask.min_x <= x0 - 1
            && world.mask.max_x >= x0 + 16
            && world.mask.min_z <= z0 - 1
            && world.mask.max_z >= z0 + 16;
        let use_fast = full_mask && atlas.fast_cubes.len() == self.pack.states.len();
        let fast_cubes = &atlas.fast_cubes;
        let fast_faces = &atlas.fast_faces;
        let state_mip2 = &atlas.state_mip2_opaque;
        let air = self.pack.air;
        let white_bits = [1.0f32.to_bits(); 3];
        let mut last_tint_bits = white_bits;
        let mut last_tint_id = Some(0u16);

        for wx in bx0..bx1 {
            let lx = (wx - x0) as usize;
            let page_x = wx;
            for wz in bz0..bz1 {
                if !full_mask && !world.mask.contains(wx, wz) {
                    continue;
                }
                let (span_max, span_min) = world.span(wx, wz);
                let top = span_max.min(y_max);
                let floor = span_min.max(y_min);
                if top < floor {
                    continue;
                }
                let lz = (wz - z0) as usize;
                let page_z = wz;
                let col_xz = (lz + 1) * 18 + (lx + 1);
                for wy in (floor..=top).rev() {
                    let ly = (wy - y_min) as usize;
                    let own_idx = (ly + 1) * 324 + col_xz;
                    let state = halo_states[own_idx];
                    if state == air || self.pack.states[state as usize].has(pack::AIR) {
                        continue;
                    }
                    if use_fast {
                        if let Some(fc) = fast_cubes[state as usize] {
                            let page_y = wy - self.y_offset;
                            let pos_bits =
                                (lx as u32) | ((ly as u32) << 4) | ((lz as u32) << 8);
                            let mut emitted = false;
                            let f0 = fc.start as usize;
                            for &ff in &fast_faces[f0..f0 + fc.len as usize] {
                                if ff.cull_dir != 255 {
                                    let cd = ff.cull_dir as usize;
                                    let nstate =
                                        halo_states[(own_idx as isize + HALO_FACE_STEP[cd]) as usize];
                                    if self.pack.hides(state, nstate, cd) {
                                        continue;
                                    }
                                }
                                let d = ff.dir as usize;
                                let w0 = pos_bits | ff.w0_const;
                                let (shade01, shade23, nl) = shade_unit_from_halo(
                                    &halo_flags,
                                    &halo_sky,
                                    &halo_block,
                                    w0,
                                );
                                let uq = UnitQuad {
                                    w0,
                                    w1: ff.w1_const,
                                    shade01,
                                    shade23,
                                };
                                emitted = true;
                                if d == 1 {
                                    out.heights.record_unit_top(
                                        sec_at,
                                        ox,
                                        oz,
                                        self.y_offset,
                                        [page_x, page_y, page_z],
                                        UNIT_CORNERS[1],
                                    );
                                }
                                if ff.opaque_mip == 0 {
                                    out.solid_quads[d].push(uq);
                                    out.solid_lights[d].push(nl);
                                } else {
                                    let nstate = halo_states
                                        [(own_idx as isize + HALO_FACE_STEP[d]) as usize]
                                        as usize;
                                    if state_mip2.get(nstate).copied().unwrap_or(false) {
                                        out.cutout_inner_quads[d].push(uq);
                                        out.cutout_inner_lights[d].push(nl);
                                    } else {
                                        out.cutout_quads[d].push(uq);
                                        out.cutout_lights[d].push(nl);
                                    }
                                }
                            }
                            if emitted {
                                let bx = page_x as f32;
                                let by = page_y as f32;
                                let bz = page_z as f32;
                                out.aabb_min[0] = out.aabb_min[0].min(bx);
                                out.aabb_min[1] = out.aabb_min[1].min(by);
                                out.aabb_min[2] = out.aabb_min[2].min(bz);
                                out.aabb_max[0] = out.aabb_max[0].max(bx + 1.0);
                                out.aabb_max[1] = out.aabb_max[1].max(by + 1.0);
                                out.aabb_max[2] = out.aabb_max[2].max(bz + 1.0);
                            }
                            continue;
                        }
                    }

                    // General path for non-cube blocks (redstone dust, repeaters,
                    // slabs, stairs, stained glass, fluids, block entities, etc.).
                    mesh::block_for_draw(self.pack, world, ox, oz, wx, wy, wz, tile);
                    let quad_count = tile.size / 2;
                    for q in 0..quad_count {
                        let (f0, f1) = (2 * q, 2 * q + 1);
                        let texture = tile.material[f0] as u32;
                        let Some(b) = boxes.get(texture as usize).copied().flatten() else {
                            out.missing.push(texture);
                            continue;
                        };
                        let p = |face: usize, c: usize| {
                            let at = face * 9 + c * 3;
                            [
                                tile.position[at] + ox as f32,
                                tile.position[at + 1] - yo,
                                tile.position[at + 2] + oz as f32,
                            ]
                        };
                        let corners = [p(f0, 0), p(f0, 1), p(f0, 2), p(f1, 2)];
                        let raw_uv_at = |face: usize, c: usize| {
                            let at = face * 6 + c * 2;
                            [tile.uv[at], tile.uv[at + 1]]
                        };
                        let raw_uv = [
                            raw_uv_at(f0, 0),
                            raw_uv_at(f0, 1),
                            raw_uv_at(f0, 2),
                            raw_uv_at(f1, 2),
                        ];
                        let source = tile.source[f0];
                        if source.kind == tile::ENTITY {
                            cacheable = false;
                        }
                        let emissive = self.pack.states[source.state as usize].emission > 0;
                        let normal = normal_of(&corners);
                        let entity_level = tile.sunlight[f0].max(tile.blocklight[f0]) as i32;
                        let (shade, light, face_state) = if source.kind == tile::ENTITY {
                            self.shade_and_levels(
                                world,
                                &corners,
                                normal,
                                source,
                                emissive,
                                entity_level,
                                [tile.sunlight[f0] as f32, tile.blocklight[f0] as f32],
                            )
                        } else if let Some((sh, li, hidx)) = shade_general_from_halo(
                            &halo_flags,
                            &halo_sky,
                            &halo_block,
                            sec_page_origin,
                            &corners,
                            normal,
                            emissive,
                        ) {
                            (sh, li, Some(halo_states[hidx]))
                        } else {
                            self.shade_and_levels(
                                world,
                                &corners,
                                normal,
                                source,
                                emissive,
                                entity_level,
                                [tile.sunlight[f0] as f32, tile.blocklight[f0] as f32],
                            )
                        };
                        let c = &tile.color[f0 * 3..f0 * 3 + 3];
                        let f = self.facts[source.state as usize];
                        let transparent = if source.kind == tile::FLUID {
                            f.fluid_blended
                        } else {
                            f.model_blended
                        };
                        if transparent {
                            out.heights.record(sec_at, ox, oz, self.y_offset, corners);
                            let uv = raw_uv.map(|[u, v]| {
                                [
                                    (b[0] as f32 + u * (b[2] - b[0]) as f32) / size,
                                    (b[1] as f32 + v * (b[3] - b[1]) as f32) / size,
                                ]
                            });
                            let instance = Instance::new(
                                corners,
                                uv,
                                shade,
                                [c[0], c[1], c[2]],
                                [1.0; 4],
                                light,
                            );
                            let mc = source.at;
                            let local = mc.map(|v| v.rem_euclid(16) as u16);
                            out.blended.push((
                                (
                                    mc.map(|v| v.div_euclid(16)),
                                    local[0] + 16 * local[1] + 256 * local[2],
                                ),
                                instance,
                            ));
                            if cacheable {
                                blended_emissive.push(emissive);
                            }
                        } else {
                            let page_block =
                                [source.at[0], source.at[1] - self.y_offset, source.at[2]];
                            let tint_bits = [c[0].to_bits(), c[1].to_bits(), c[2].to_bits()];
                            let tint_id = if tint_bits == last_tint_bits {
                                last_tint_id
                            } else {
                                last_tint_bits = tint_bits;
                                last_tint_id = atlas.tint_map.get(&tint_bits).copied();
                                last_tint_id
                            };
                            let opaque_mip = atlas
                                .material_opaque_mip
                                .get(texture as usize)
                                .copied()
                                .unwrap_or(255);
                            let packed = if opaque_mip <= 2 {
                                tint_id.and_then(|tid| {
                                    try_pack_unit_quad(
                                        &corners,
                                        &raw_uv,
                                        normal,
                                        shade,
                                        light,
                                        page_block,
                                        texture,
                                        tid,
                                    )
                                })
                            } else {
                                None
                            };
                            if let Some((dir, uq, nl)) = packed {
                                if dir == 1 {
                                    out.heights.record_unit_top(
                                        sec_at,
                                        ox,
                                        oz,
                                        self.y_offset,
                                        page_block,
                                        corners,
                                    );
                                }
                                let bx = page_block[0] as f32;
                                let by = page_block[1] as f32;
                                let bz = page_block[2] as f32;
                                out.aabb_min[0] = out.aabb_min[0].min(bx);
                                out.aabb_min[1] = out.aabb_min[1].min(by);
                                out.aabb_min[2] = out.aabb_min[2].min(bz);
                                out.aabb_max[0] = out.aabb_max[0].max(bx + 1.0);
                                out.aabb_max[1] = out.aabb_max[1].max(by + 1.0);
                                out.aabb_max[2] = out.aabb_max[2].max(bz + 1.0);
                                let d = dir as usize;
                                if opaque_mip == 0 {
                                    out.solid_quads[d].push(uq);
                                    out.solid_lights[d].push(nl);
                                } else {
                                    let nstate = face_state.unwrap_or_else(|| {
                                        let step = DIR_STEP[d];
                                        world
                                            .look([
                                                source.at[0] + step[0],
                                                source.at[1] + step[1],
                                                source.at[2] + step[2],
                                            ])
                                            .0
                                    }) as usize;
                                    let hidden_at_mip2 =
                                        state_mip2.get(nstate).copied().unwrap_or(false);
                                    if hidden_at_mip2 {
                                        out.cutout_inner_quads[d].push(uq);
                                        out.cutout_inner_lights[d].push(nl);
                                    } else {
                                        out.cutout_quads[d].push(uq);
                                        out.cutout_lights[d].push(nl);
                                    }
                                }
                            } else {
                                out.heights.record(sec_at, ox, oz, self.y_offset, corners);
                                let uv = raw_uv.map(|[u, v]| {
                                    [
                                        (b[0] as f32 + u * (b[2] - b[0]) as f32) / size,
                                        (b[1] as f32 + v * (b[3] - b[1]) as f32) / size,
                                    ]
                                });
                                let instance = Instance::new(
                                    corners,
                                    uv,
                                    shade,
                                    [c[0], c[1], c[2]],
                                    [1.0; 4],
                                    light,
                                );
                                for corner in corners {
                                    for (k, &v) in corner.iter().enumerate() {
                                        out.opaque_bounds[0][k] = out.opaque_bounds[0][k].min(v);
                                        out.opaque_bounds[1][k] = out.opaque_bounds[1][k].max(v);
                                    }
                                }
                                out.opaque.push(instance);
                                out.blocks.push(pack_block(page_block, (x, z)));
                                if cacheable {
                                    opaque_emissive.push(emissive);
                                }
                            }
                        }
                    }
                }
            }
        }
        out.heights.compact(sec_at);
        let (digest, hashes) = section_digest(
            sec_at,
            &out.solid_quads,
            &out.solid_lights,
            &out.cutout_quads,
            &out.cutout_lights,
            &out.cutout_inner_quads,
            &out.cutout_inner_lights,
            &out.opaque,
            &out.blended,
            &out.missing,
        );
        out.digest = digest;
        out.hashes = hashes;
        let cached = if cacheable && !out.is_empty() {
            Some(CachedSection {
                tile: (x, z),
                at: sec_at,
                aabb_min: out.aabb_min,
                aabb_max: out.aabb_max,
                halo_flags: Box::new(halo_flags),
                solid_quads: out.solid_quads.clone(),
                cutout_quads: out.cutout_quads.clone(),
                cutout_inner_quads: out.cutout_inner_quads.clone(),
                cutout_mip2_opaque: out.cutout_mip2_opaque,
                opaque: out.opaque.clone(),
                opaque_emissive,
                blocks: out.blocks.clone(),
                opaque_bounds: out.opaque_bounds,
                blended: out.blended.clone(),
                blended_emissive,
                missing: out.missing.clone(),
                heights: out.heights.clone(),
            })
        } else {
            None
        };
        (out, cached)
    }

    #[inline]
    fn build_halo_flags(&self, states: &[u32; 5832], flags: &mut [u8; 5832]) {
        let air = self.pack.air;
        for (dst, &state) in flags.iter_mut().zip(states.iter()) {
            if state == air {
                *dst = 0;
            } else {
                let st = &self.pack.states[state as usize];
                if st.has(pack::AIR) {
                    *dst = if st.emission > 0 { 4 } else { 0 };
                } else {
                    *dst = (st.has(pack::SHADES) as u8)
                        | ((self.facts[state as usize].full as u8) << 1)
                        | (((st.emission > 0) as u8) << 2);
                }
            }
        }
    }

    // Re-shades an already-meshed `CachedSection` from `world`'s updated sky/block
    // light using only an 11.6 KB stack light halo, producing a bit-for-bit
    // identical `SectionOut` to `Draw::section` without touching `mesh::tile_section_for_draw`.
    pub fn reshade_section(&self, world: &World, cached: &CachedSection) -> SectionOut {
        let [psx, psy, psz] = cached.at;
        let origin_mc = [psx * 16, psy * 16 + self.y_offset, psz * 16];
        let sec_page_origin = [psx * 16, psy * 16, psz * 16];
        let mut halo_sky = [15u8; 5832];
        let mut halo_block = [0u8; 5832];
        world.fill_light_halo(origin_mc, &mut halo_sky, &mut halo_block);
        let flags = &cached.halo_flags;

        let mut solid_quads = cached.solid_quads.clone();
        let mut solid_lights: [Vec<NightLight>; 6] =
            std::array::from_fn(|d| Vec::with_capacity(solid_quads[d].len()));
        let mut cutout_quads = cached.cutout_quads.clone();
        let mut cutout_lights: [Vec<NightLight>; 6] =
            std::array::from_fn(|d| Vec::with_capacity(cutout_quads[d].len()));
        let mut cutout_inner_quads = cached.cutout_inner_quads.clone();
        let mut cutout_inner_lights: [Vec<NightLight>; 6] =
            std::array::from_fn(|d| Vec::with_capacity(cutout_inner_quads[d].len()));

        for d in 0..6 {
            for uq in &mut solid_quads[d] {
                let (s01, s23, nl) = shade_unit_from_halo(flags, &halo_sky, &halo_block, uq.w0);
                uq.shade01 = s01;
                uq.shade23 = s23;
                solid_lights[d].push(nl);
            }
            for uq in &mut cutout_quads[d] {
                let (s01, s23, nl) = shade_unit_from_halo(flags, &halo_sky, &halo_block, uq.w0);
                uq.shade01 = s01;
                uq.shade23 = s23;
                cutout_lights[d].push(nl);
            }
            for uq in &mut cutout_inner_quads[d] {
                let (s01, s23, nl) = shade_unit_from_halo(flags, &halo_sky, &halo_block, uq.w0);
                uq.shade01 = s01;
                uq.shade23 = s23;
                cutout_inner_lights[d].push(nl);
            }
        }

        let mut opaque = cached.opaque.clone();
        for (inst, &emissive) in opaque.iter_mut().zip(cached.opaque_emissive.iter()) {
            let normal = normal_of(&inst.corners);
            let (shade, light) = match shade_general_from_halo(
                flags,
                &halo_sky,
                &halo_block,
                sec_page_origin,
                &inst.corners,
                normal,
                emissive,
            ) {
                Some((s, l, _)) => (s, l),
                None => {
                    let (s, l, _) = self.shade_and_levels(
                        world,
                        &inst.corners,
                        normal,
                        tile::Source {
                            state: 0,
                            at: [0; 3],
                            kind: tile::MODEL,
                        },
                        emissive,
                        0,
                        [0.0, 0.0],
                    );
                    (s, l)
                }
            };
            apply_instance_light(inst, shade, light);
        }

        let mut blended = cached.blended.clone();
        for ((_, inst), &emissive) in blended.iter_mut().zip(cached.blended_emissive.iter()) {
            let normal = normal_of(&inst.corners);
            let (shade, light) = match shade_general_from_halo(
                flags,
                &halo_sky,
                &halo_block,
                sec_page_origin,
                &inst.corners,
                normal,
                emissive,
            ) {
                Some((s, l, _)) => (s, l),
                None => {
                    let (s, l, _) = self.shade_and_levels(
                        world,
                        &inst.corners,
                        normal,
                        tile::Source {
                            state: 0,
                            at: [0; 3],
                            kind: tile::MODEL,
                        },
                        emissive,
                        0,
                        [0.0, 0.0],
                    );
                    (s, l)
                }
            };
            apply_instance_light(inst, shade, light);
        }

        let (digest, hashes) = section_digest(
            cached.at,
            &solid_quads,
            &solid_lights,
            &cutout_quads,
            &cutout_lights,
            &cutout_inner_quads,
            &cutout_inner_lights,
            &opaque,
            &blended,
            &cached.missing,
        );
        SectionOut {
            tile: cached.tile,
            at: cached.at,
            aabb_min: cached.aabb_min,
            aabb_max: cached.aabb_max,
            solid_quads,
            solid_lights,
            cutout_quads,
            cutout_lights,
            cutout_inner_quads,
            cutout_inner_lights,
            cutout_mip2_opaque: cached.cutout_mip2_opaque,
            opaque,
            blocks: cached.blocks.clone(),
            opaque_bounds: cached.opaque_bounds,
            blended,
            missing: cached.missing.clone(),
            heights: cached.heights.clone(),
            hashes,
            digest,
        }
    }

    // Meshes full-rebuild sections and re-shades cached light-only sections in
    // parallel on `mesh_pool()`, returning all resulting `SectionOut`s and any
    // newly cached sections to insert into `SectionCache`.
    pub fn sections_mixed(
        &self,
        world: &World,
        names: &[String],
        atlas: &Atlas,
        full_items: &[((i32, i32), [i32; 3])],
        reshade_items: &[&CachedSection],
    ) -> (Vec<SectionOut>, Vec<CachedSection>) {
        if full_items.is_empty() && reshade_items.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let owned_boxes: Vec<Option<[u32; 4]>>;
        let boxes: &[Option<[u32; 4]>] = if atlas.material_boxes.len() == names.len() {
            &atlas.material_boxes
        } else {
            owned_boxes = names
                .iter()
                .map(|name| atlas.boxes.get(name).copied())
                .collect();
            &owned_boxes
        };
        mesh_pool().install(|| {
            let (full_res, reshaded) = rayon::join(
                || {
                    full_items
                        .par_iter()
                        .map_init(Tile::default, |tile, &(tile_at, sec_at)| {
                            self.section_with_cache(world, atlas, boxes, tile_at, sec_at, tile, true)
                        })
                        .collect::<Vec<_>>()
                },
                || {
                    reshade_items
                        .par_iter()
                        .map(|cached| self.reshade_section(world, cached))
                        .collect::<Vec<_>>()
                },
            );
            let mut outs = Vec::with_capacity(full_res.len() + reshaded.len());
            let mut new_cache = Vec::new();
            for (sec_out, maybe_cached) in full_res {
                outs.push(sec_out);
                if let Some(c) = maybe_cached {
                    new_cache.push(c);
                }
            }
            outs.extend(reshaded);
            (outs, new_cache)
        })
    }

    // The given `(tile, sec_at)` 16x16x16 sections meshed in parallel on `mesh_pool()`.
    pub fn sections(
        &self,
        world: &World,
        names: &[String],
        atlas: &Atlas,
        items: &[((i32, i32), [i32; 3])],
    ) -> Vec<SectionOut> {
        if items.is_empty() {
            return Vec::new();
        }
        let owned_boxes: Vec<Option<[u32; 4]>>;
        let boxes: &[Option<[u32; 4]>] = if atlas.material_boxes.len() == names.len() {
            &atlas.material_boxes
        } else {
            owned_boxes = names
                .iter()
                .map(|name| atlas.boxes.get(name).copied())
                .collect();
            &owned_boxes
        };
        mesh_pool().install(|| {
            items
                .par_iter()
                .map_init(Tile::default, |tile, &(tile_at, sec_at)| {
                    self.section(world, atlas, boxes, tile_at, sec_at, tile)
                })
                .collect()
        })
    }

    // The given tiles meshed in parallel, a thread a tile, each handed to
    // `consume` in the order given, at most two tiles a thread meshed ahead
    // of the one consumed (what waits on the CPU stays bounded). Stops at
    // the first error `consume` answers.
    pub fn tiles_in_order<E: Send>(
        &self,
        world: &World,
        names: &[String],
        atlas: &Atlas,
        tiles: &[(i32, i32)],
        consume: &mut dyn FnMut((i32, i32), TileOut) -> Result<(), E>,
    ) -> Result<(), E> {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::{mpsc, Condvar, Mutex};
        let owned_boxes: Vec<Option<[u32; 4]>>;
        let boxes: &[Option<[u32; 4]>] = if atlas.material_boxes.len() == names.len() {
            &atlas.material_boxes
        } else {
            owned_boxes = names
                .iter()
                .map(|name| atlas.boxes.get(name).copied())
                .collect();
            &owned_boxes
        };
        let threads = mesh_pool().current_num_threads().min(tiles.len()).max(1);
        let ahead = 2 * threads;
        let next = AtomicUsize::new(0);
        let stop = AtomicBool::new(false);
        // How many tiles have been consumed, for the workers to wait on.
        let consumed = (Mutex::new(0usize), Condvar::new());
        let (tx, rx) = mpsc::channel::<(usize, TileOut)>();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                let tx = tx.clone();
                let (next, stop, consumed) = (&next, &stop, &consumed);
                scope.spawn(move || {
                    let mut tile = Tile::default();
                    loop {
                        let i = next.fetch_add(1, Ordering::SeqCst);
                        if i >= tiles.len() {
                            return;
                        }
                        {
                            let mut done = consumed.0.lock().unwrap();
                            while i >= *done + ahead && !stop.load(Ordering::SeqCst) {
                                done = consumed.1.wait(done).unwrap();
                            }
                        }
                        if stop.load(Ordering::SeqCst) {
                            return;
                        }
                        let out = self.tile(world, atlas, boxes, tiles[i], &mut tile);
                        if tx.send((i, out)).is_err() {
                            return;
                        }
                    }
                });
            }
            drop(tx);
            let mut waiting: std::collections::BTreeMap<usize, TileOut> = Default::default();
            let mut want = 0;
            let mut result = Ok(());
            for (i, out) in rx.iter() {
                waiting.insert(i, out);
                while let Some(out) = waiting.remove(&want) {
                    if result.is_ok() {
                        result = consume(tiles[want], out);
                    }
                    want += 1;
                    *consumed.0.lock().unwrap() = want;
                    consumed.1.notify_all();
                }
                if result.is_err() {
                    stop.store(true, Ordering::SeqCst);
                    consumed.1.notify_all();
                }
            }
            result
        })
    }

    // The given tiles meshed in parallel, in the order given.
    pub fn tiles(
        &self,
        world: &World,
        names: &[String],
        atlas: &Atlas,
        tiles: &[(i32, i32)],
    ) -> Vec<TileOut> {
        let owned_boxes: Vec<Option<[u32; 4]>>;
        let boxes: &[Option<[u32; 4]>] = if atlas.material_boxes.len() == names.len() {
            &atlas.material_boxes
        } else {
            owned_boxes = names
                .iter()
                .map(|name| atlas.boxes.get(name).copied())
                .collect();
            &owned_boxes
        };
        mesh_pool().install(|| {
            tiles
                .par_iter()
                .map_init(Tile::default, |tile, &at| {
                    self.tile(world, atlas, boxes, at, tile)
                })
                .collect()
        })
    }
}

// Exact per-tile terrain height acceleration structure (BlueMap's
// `map.terrainHeightAt`: vertical ray from Minecraft y = 300 down to y = 0
// against front-facing triangles of both opaque and translucent quads in the
// tile, regardless of texture).
#[derive(Clone, Default, PartialEq, Debug)]
pub struct ColumnHeights {
    // Highest full-cell horizontal upward-facing quad per (dx, dz) column
    // (page coordinates; f32::NEG_INFINITY where none).
    grid: Option<Box<[f32; 1024]>>,
    // Partial, sloped, or cross-cell upward-facing quads (page coordinates)
    // not dominated by `grid`.
    extras: Vec<[[f32; 3]; 4]>,
}

impl ColumnHeights {
    #[inline]
    fn area2d(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> f32 {
        (b[2] - a[2]) * (c[0] - a[0]) - (b[0] - a[0]) * (c[2] - a[2])
    }

    #[inline]
    pub fn record_unit_top(
        &mut self,
        ox: i32,
        oz: i32,
        y_offset: i32,
        page_block: [i32; 3],
        c: [[f32; 3]; 4],
    ) {
        let y_top = page_block[1] + 1;
        let y_mc = y_top + y_offset;
        if !(0..=299).contains(&y_mc) {
            return;
        }
        let (dx, dz) = (page_block[0] - ox, page_block[2] - oz);
        if (0..32).contains(&dx) && (0..32).contains(&dz) {
            let grid = self
                .grid
                .get_or_insert_with(|| Box::new([f32::NEG_INFINITY; 1024]));
            let slot = &mut grid[(dz * 32 + dx) as usize];
            let y_f = y_top as f32;
            if y_f > *slot {
                *slot = y_f;
            }
            return;
        }
        self.record(ox, oz, y_offset, c);
    }

    pub fn record(&mut self, ox: i32, oz: i32, y_offset: i32, c: [[f32; 3]; 4]) {
        let a1 = Self::area2d(c[0], c[1], c[2]);
        let a2 = Self::area2d(c[0], c[2], c[3]);
        if a1 <= 0.0 && a2 <= 0.0 {
            return;
        }
        let min_y = c[0][1].min(c[1][1]).min(c[2][1]).min(c[3][1]);
        let max_y = c[0][1].max(c[1][1]).max(c[2][1]).max(c[3][1]);
        let yo = y_offset as f32;
        if max_y + yo < 0.0 || min_y + yo > 299.0 {
            return;
        }
        if (max_y - min_y) <= 1e-5 && min_y + yo >= 0.0 && max_y + yo <= 299.0 && a1 + a2 >= 0.999 {
            let min_x = c[0][0].min(c[1][0]).min(c[2][0]).min(c[3][0]);
            let max_x = c[0][0].max(c[1][0]).max(c[2][0]).max(c[3][0]);
            let min_z = c[0][2].min(c[1][2]).min(c[2][2]).min(c[3][2]);
            let max_z = c[0][2].max(c[1][2]).max(c[2][2]).max(c[3][2]);
            if (max_x - min_x - 1.0).abs() <= 1e-5 && (max_z - min_z - 1.0).abs() <= 1e-5 {
                let ix = min_x.round() as i32;
                let iz = min_z.round() as i32;
                if (min_x - ix as f32).abs() <= 1e-5 && (min_z - iz as f32).abs() <= 1e-5 {
                    let (dx, dz) = (ix - ox, iz - oz);
                    if (0..32).contains(&dx) && (0..32).contains(&dz) {
                        let grid = self
                            .grid
                            .get_or_insert_with(|| Box::new([f32::NEG_INFINITY; 1024]));
                        let slot = &mut grid[(dz * 32 + dx) as usize];
                        if max_y > *slot {
                            *slot = max_y;
                        }
                        return;
                    }
                }
            }
        }
        self.extras.push(c);
    }

    pub fn compact(&mut self, ox: i32, oz: i32) {
        let Some(grid) = &self.grid else {
            return;
        };
        self.extras.retain(|c| {
            let max_y = c[0][1].max(c[1][1]).max(c[2][1]).max(c[3][1]);
            let min_x = c[0][0].min(c[1][0]).min(c[2][0]).min(c[3][0]);
            let max_x = c[0][0].max(c[1][0]).max(c[2][0]).max(c[3][0]);
            let min_z = c[0][2].min(c[1][2]).min(c[2][2]).min(c[3][2]);
            let max_z = c[0][2].max(c[1][2]).max(c[2][2]).max(c[3][2]);
            let x0 = min_x.floor() as i32;
            let x1 = if max_x > min_x + 1e-5 {
                (max_x - 1e-5).floor() as i32
            } else {
                x0
            };
            let z0 = min_z.floor() as i32;
            let z1 = if max_z > min_z + 1e-5 {
                (max_z - 1e-5).floor() as i32
            } else {
                z0
            };
            if x0 < ox || x1 >= ox + 32 || z0 < oz || z1 >= oz + 32 {
                return true;
            }
            for iz in z0..=z1 {
                for ix in x0..=x1 {
                    if grid[((iz - oz) * 32 + (ix - ox)) as usize] < max_y {
                        return true;
                    }
                }
            }
            false
        });
    }

    pub fn height_at(&self, tx: i32, tz: i32, y_offset: i32, x: f64, z: f64) -> Option<f64> {
        let (ox, oz) = (tile_first(tx), tile_first(tz));
        let mut best: Option<f64> = None;
        if let Some(grid) = &self.grid {
            let dx = x.floor() as i32 - ox;
            let dz = z.floor() as i32 - oz;
            if (0..32).contains(&dx) && (0..32).contains(&dz) {
                let g = grid[(dz * 32 + dx) as usize];
                if g.is_finite() {
                    best = Some(g as f64 + y_offset as f64);
                }
            }
        }
        let yo = y_offset as f64;
        for c in &self.extras {
            let max_y = c[0][1].max(c[1][1]).max(c[2][1]).max(c[3][1]) as f64;
            if best.is_some_and(|b| max_y + yo <= b) {
                continue;
            }
            let min_x = c[0][0].min(c[1][0]).min(c[2][0]).min(c[3][0]) as f64;
            let max_x = c[0][0].max(c[1][0]).max(c[2][0]).max(c[3][0]) as f64;
            if x < min_x || x > max_x {
                continue;
            }
            let min_z = c[0][2].min(c[1][2]).min(c[2][2]).min(c[3][2]) as f64;
            let max_z = c[0][2].max(c[1][2]).max(c[2][2]).max(c[3][2]) as f64;
            if z < min_z || z > max_z {
                continue;
            }
            for [a, b, d] in [[c[0], c[1], c[2]], [c[0], c[2], c[3]]] {
                let (ax, ay, az) = (a[0] as f64, a[1] as f64, a[2] as f64);
                let (bx, by, bz) = (b[0] as f64, b[1] as f64, b[2] as f64);
                let (dx, dy, dz) = (d[0] as f64, d[1] as f64, d[2] as f64);
                let area = (bz - az) * (dx - ax) - (bx - ax) * (dz - az);
                if area <= 0.0 {
                    continue;
                }
                let w0 = (dz - bz) * (x - bx) - (dx - bx) * (z - bz);
                let w1 = (az - dz) * (x - dx) - (ax - dx) * (z - dz);
                let w2 = (bz - az) * (x - ax) - (bx - ax) * (z - az);
                if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                    let y_mc = (w0 * ay + w1 * by + w2 * dy) / area + yo;
                    if (0.0..=299.0).contains(&y_mc) && best.is_none_or(|cur| y_mc > cur) {
                        best = Some(y_mc);
                    }
                }
            }
        }
        best
    }

    pub fn cpu_bytes(&self) -> usize {
        self.grid
            .as_ref()
            .map_or(0, |_| 1024 * std::mem::size_of::<f32>())
            + self.extras.capacity() * std::mem::size_of::<[[f32; 3]; 4]>()
    }
}

// Per-section compact terrain height slice (256 bytes for full-cell integer
// tops inside the 16x16x16 section + non-grid extras), allowing exact O(sections)
// rebuild of `ColumnHeights` whenever a section's heights actually change.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct SecHeights {
    // 0 = none; 1..=16 = full-cell top at `sec_at[1]*16 + h` (page Y).
    grid: Option<Box<[u8; 256]>>,
    extras: Vec<[[f32; 3]; 4]>,
}

impl SecHeights {
    #[inline]
    pub fn record_unit_top(
        &mut self,
        sec_at: [i32; 3],
        ox: i32,
        oz: i32,
        y_offset: i32,
        page_block: [i32; 3],
        c: [[f32; 3]; 4],
    ) {
        let y_top = page_block[1] + 1;
        let y_mc = y_top + y_offset;
        if !(0..=299).contains(&y_mc) {
            return;
        }
        let (dx, dz) = (page_block[0] - ox, page_block[2] - oz);
        let lx = page_block[0] - sec_at[0] * 16;
        let lz = page_block[2] - sec_at[2] * 16;
        let dy = y_top - sec_at[1] * 16;
        if (0..32).contains(&dx)
            && (0..32).contains(&dz)
            && (0..16).contains(&lx)
            && (0..16).contains(&lz)
            && (1..=16).contains(&dy)
        {
            let grid = self.grid.get_or_insert_with(|| Box::new([0u8; 256]));
            let slot = &mut grid[(lz * 16 + lx) as usize];
            if (dy as u8) > *slot {
                *slot = dy as u8;
            }
            return;
        }
        self.record(sec_at, ox, oz, y_offset, c);
    }

    pub fn record(
        &mut self,
        sec_at: [i32; 3],
        ox: i32,
        oz: i32,
        y_offset: i32,
        c: [[f32; 3]; 4],
    ) {
        let a1 = ColumnHeights::area2d(c[0], c[1], c[2]);
        let a2 = ColumnHeights::area2d(c[0], c[2], c[3]);
        if a1 <= 0.0 && a2 <= 0.0 {
            return;
        }
        let min_y = c[0][1].min(c[1][1]).min(c[2][1]).min(c[3][1]);
        let max_y = c[0][1].max(c[1][1]).max(c[2][1]).max(c[3][1]);
        let yo = y_offset as f32;
        if max_y + yo < 0.0 || min_y + yo > 299.0 {
            return;
        }
        if (max_y - min_y) <= 1e-5
            && min_y + yo >= 0.0
            && max_y + yo <= 299.0
            && a1 + a2 >= 0.999
        {
            let min_x = c[0][0].min(c[1][0]).min(c[2][0]).min(c[3][0]);
            let max_x = c[0][0].max(c[1][0]).max(c[2][0]).max(c[3][0]);
            let min_z = c[0][2].min(c[1][2]).min(c[2][2]).min(c[3][2]);
            let max_z = c[0][2].max(c[1][2]).max(c[2][2]).max(c[3][2]);
            if (max_x - min_x - 1.0).abs() <= 1e-5 && (max_z - min_z - 1.0).abs() <= 1e-5 {
                let ix = min_x.round() as i32;
                let iz = min_z.round() as i32;
                let iy = max_y.round() as i32;
                if (min_x - ix as f32).abs() <= 1e-5
                    && (min_z - iz as f32).abs() <= 1e-5
                    && (max_y - iy as f32).abs() <= 1e-5
                {
                    let (dx, dz) = (ix - ox, iz - oz);
                    let lx = ix - sec_at[0] * 16;
                    let lz = iz - sec_at[2] * 16;
                    let dy = iy - sec_at[1] * 16;
                    if (0..32).contains(&dx)
                        && (0..32).contains(&dz)
                        && (0..16).contains(&lx)
                        && (0..16).contains(&lz)
                        && (1..=16).contains(&dy)
                    {
                        let grid = self.grid.get_or_insert_with(|| Box::new([0u8; 256]));
                        let slot = &mut grid[(lz * 16 + lx) as usize];
                        if (dy as u8) > *slot {
                            *slot = dy as u8;
                        }
                        return;
                    }
                }
            }
        }
        self.extras.push(c);
    }

    pub fn compact(&mut self, sec_at: [i32; 3]) {
        let Some(grid) = &self.grid else {
            return;
        };
        let sx0 = sec_at[0] * 16;
        let sy0 = sec_at[1] * 16;
        let sz0 = sec_at[2] * 16;
        self.extras.retain(|c| {
            let max_y = c[0][1].max(c[1][1]).max(c[2][1]).max(c[3][1]);
            let min_x = c[0][0].min(c[1][0]).min(c[2][0]).min(c[3][0]);
            let max_x = c[0][0].max(c[1][0]).max(c[2][0]).max(c[3][0]);
            let min_z = c[0][2].min(c[1][2]).min(c[2][2]).min(c[3][2]);
            let max_z = c[0][2].max(c[1][2]).max(c[2][2]).max(c[3][2]);
            let x0 = min_x.floor() as i32;
            let x1 = if max_x > min_x + 1e-5 {
                (max_x - 1e-5).floor() as i32
            } else {
                x0
            };
            let z0 = min_z.floor() as i32;
            let z1 = if max_z > min_z + 1e-5 {
                (max_z - 1e-5).floor() as i32
            } else {
                z0
            };
            if x0 < sx0 || x1 >= sx0 + 16 || z0 < sz0 || z1 >= sz0 + 16 {
                return true;
            }
            for iz in z0..=z1 {
                for ix in x0..=x1 {
                    let h = grid[((iz - sz0) * 16 + (ix - sx0)) as usize];
                    if h == 0 || ((sy0 + h as i32) as f32) < max_y {
                        return true;
                    }
                }
            }
            false
        });
    }

    pub fn merge_into(&self, ox: i32, oz: i32, sec_at: [i32; 3], dst: &mut ColumnHeights) {
        if let Some(sg) = &self.grid {
            let sx0 = sec_at[0] * 16;
            let sy0 = sec_at[1] * 16;
            let sz0 = sec_at[2] * 16;
            let dg = dst
                .grid
                .get_or_insert_with(|| Box::new([f32::NEG_INFINITY; 1024]));
            for lz in 0..16i32 {
                let dz = sz0 + lz - oz;
                if !(0..32).contains(&dz) {
                    continue;
                }
                let srow = (lz * 16) as usize;
                let drow = (dz * 32) as usize;
                for lx in 0..16i32 {
                    let h = sg[srow + lx as usize];
                    if h == 0 {
                        continue;
                    }
                    let dx = sx0 + lx - ox;
                    if !(0..32).contains(&dx) {
                        continue;
                    }
                    let y = (sy0 + h as i32) as f32;
                    let slot = &mut dg[drow + dx as usize];
                    if y > *slot {
                        *slot = y;
                    }
                }
            }
        }
        if !self.extras.is_empty() {
            dst.extras.extend_from_slice(&self.extras);
        }
    }

    pub fn cpu_bytes(&self) -> usize {
        self.grid.as_ref().map_or(0, |_| 256)
            + self.extras.capacity() * std::mem::size_of::<[[f32; 3]; 4]>()
    }
}

// A blended quad's Minecraft section and its block's index in the order
// the section's blocks are meshed.
pub type BlendedKey = ([i32; 3], u16);

// One 16x16x16 section's directional quad ranges inside a tile (offsets
// relative to the tile's start in each direction arena).
// Outer cutout faces live contiguously in `cutout_unit[d]` and inner faces
// (facing a neighbor cube 100% opaque from mip 2 onward) live contiguously in
// `cutout_inner_unit[d]` so whole tiles merge into single draw calls at all distances.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SectionCounts {
    pub at: [i32; 3],
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
    pub solid_off: [u32; 6],
    pub solid_len: [u32; 6],
    pub cutout_off: [u32; 6],
    pub cutout_len: [u32; 6],
    pub cutout_inner_off: [u32; 6],
    pub cutout_inner_len: [u32; 6],
    pub opaque_off: u32,
    pub opaque_len: u32,
    pub blended_off: u32,
    pub blended_len: u32,
    pub missing_off: u32,
    pub missing_len: u32,
    pub opaque_bounds: [[f32; 3]; 2],
    pub cutout_mip2_opaque: bool,
    pub digest: u64,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct SectionHashes {
    pub solid_q: [u64; 6],
    pub solid_l: [u64; 6],
    pub cutout_q: [u64; 6],
    pub cutout_l: [u64; 6],
    pub cutout_inner_q: [u64; 6],
    pub cutout_inner_l: [u64; 6],
    pub opaque: u64,
}

#[derive(Default, Clone, Debug)]
pub struct SectionOut {
    pub tile: (i32, i32),
    pub at: [i32; 3],
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
    pub solid_quads: [Vec<UnitQuad>; 6],
    pub solid_lights: [Vec<NightLight>; 6],
    pub cutout_quads: [Vec<UnitQuad>; 6],
    pub cutout_lights: [Vec<NightLight>; 6],
    pub cutout_inner_quads: [Vec<UnitQuad>; 6],
    pub cutout_inner_lights: [Vec<NightLight>; 6],
    pub cutout_mip2_opaque: bool,
    pub opaque: Vec<Instance>,
    pub blocks: Vec<u32>,
    pub opaque_bounds: [[f32; 3]; 2],
    pub blended: Vec<(BlendedKey, Instance)>,
    pub missing: Vec<u32>,
    pub heights: SecHeights,
    pub hashes: SectionHashes,
    pub digest: u64,
}

impl SectionOut {
    pub fn is_empty(&self) -> bool {
        self.solid_quads.iter().all(Vec::is_empty)
            && self.cutout_quads.iter().all(Vec::is_empty)
            && self.cutout_inner_quads.iter().all(Vec::is_empty)
            && self.opaque.is_empty()
            && self.blended.is_empty()
            && self.missing.is_empty()
    }
}

// Cached meshed geometry + 18x18x18 static block flags for one section,
// enabling ~50x faster light-only re-shading when only sky/block light changes.
pub struct CachedSection {
    pub tile: (i32, i32),
    pub at: [i32; 3],
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
    pub halo_flags: Box<[u8; 5832]>,
    pub solid_quads: [Vec<UnitQuad>; 6],
    pub cutout_quads: [Vec<UnitQuad>; 6],
    pub cutout_inner_quads: [Vec<UnitQuad>; 6],
    pub cutout_mip2_opaque: bool,
    pub opaque: Vec<Instance>,
    pub opaque_emissive: Vec<bool>,
    pub blocks: Vec<u32>,
    pub opaque_bounds: [[f32; 3]; 2],
    pub blended: Vec<(BlendedKey, Instance)>,
    pub blended_emissive: Vec<bool>,
    pub missing: Vec<u32>,
    pub heights: SecHeights,
}

impl CachedSection {
    pub fn cpu_bytes(&self) -> usize {
        use std::mem::size_of;
        let uq: usize = self
            .solid_quads
            .iter()
            .chain(self.cutout_quads.iter())
            .chain(self.cutout_inner_quads.iter())
            .map(|v| v.capacity() * size_of::<UnitQuad>())
            .sum();
        5832 + uq
            + self.opaque.capacity() * size_of::<Instance>()
            + self.opaque_emissive.capacity()
            + self.blocks.capacity() * size_of::<u32>()
            + self.blended.capacity() * size_of::<(BlendedKey, Instance)>()
            + self.blended_emissive.capacity()
            + self.missing.capacity() * size_of::<u32>()
            + self.heights.cpu_bytes()
    }
}

// Bounded FIFO/LRU cache of recently-meshed live sections (zero bytes on static
// worlds; capped at 512 sections / 16 MiB during active redstone lightshows).
#[derive(Default)]
pub struct SectionCache {
    entries: std::collections::HashMap<((i32, i32), [i32; 3]), CachedSection>,
    order: std::collections::VecDeque<((i32, i32), [i32; 3])>,
    bytes: usize,
}

impl SectionCache {
    const MAX_ENTRIES: usize = 2048;
    const MAX_BYTES: usize = 48 * 1024 * 1024;

    pub fn get(&self, key: &((i32, i32), [i32; 3])) -> Option<&CachedSection> {
        self.entries.get(key)
    }

    pub fn invalidate(&mut self, key: &((i32, i32), [i32; 3])) {
        if let Some(old) = self.entries.remove(key) {
            self.bytes = self.bytes.saturating_sub(old.cpu_bytes());
        }
    }

    pub fn invalidate_tile(&mut self, tile: (i32, i32)) {
        self.entries.retain(|&(t, _), v| {
            if t == tile {
                self.bytes = self.bytes.saturating_sub(v.cpu_bytes());
                false
            } else {
                true
            }
        });
    }

    pub fn insert(&mut self, sec: CachedSection) {
        let key = (sec.tile, sec.at);
        let add = sec.cpu_bytes();
        if add > Self::MAX_BYTES / 2 {
            return;
        }
        if let Some(old) = self.entries.insert(key, sec) {
            self.bytes = self.bytes.saturating_sub(old.cpu_bytes());
        }
        self.bytes += add;
        self.order.push_back(key);
        while self.entries.len() > Self::MAX_ENTRIES || self.bytes > Self::MAX_BYTES {
            let Some(evict) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.entries.remove(&evict) {
                self.bytes = self.bytes.saturating_sub(old.cpu_bytes());
            }
        }
        if self.order.len() > Self::MAX_ENTRIES * 4 {
            self.order.retain(|k| self.entries.contains_key(k));
        }
    }

    pub fn cpu_bytes(&self) -> usize {
        self.bytes
    }
}

// Per-canonical-corner neighbor strides `(n1, n2, nc)` relative to face neighbor
// `f_idx` in the 18x18x18 halo (strides X=1, Z=18, Y=324) for each cardinal dir.
const HALO_FACE_STEP: [isize; 6] = [-324, 324, -18, 18, -1, 1];
const HALO_CORNER_OFFS: [[(isize, isize, isize); 4]; 6] = [
    // -Y: a1=X(1), a2=Z(18); UNIT_CORNERS[0] = (0,0,0),(1,0,0),(1,0,1),(0,0,1)
    [(-1, -18, -19), (1, -18, -17), (1, 18, 19), (-1, 18, 17)],
    // +Y: a1=X(1), a2=Z(18); UNIT_CORNERS[1] = (0,1,0),(0,1,1),(1,1,1),(1,1,0)
    [(-1, -18, -19), (-1, 18, 17), (1, 18, 19), (1, -18, -17)],
    // -Z: a1=X(1), a2=Y(324); UNIT_CORNERS[2] = (1,1,0),(1,0,0),(0,0,0),(0,1,0)
    [(1, 324, 325), (1, -324, -323), (-1, -324, -325), (-1, 324, 323)],
    // +Z: a1=X(1), a2=Y(324); UNIT_CORNERS[3] = (0,1,1),(0,0,1),(1,0,1),(1,1,1)
    [(-1, 324, 323), (-1, -324, -325), (1, -324, -323), (1, 324, 325)],
    // -X: a1=Y(324), a2=Z(18); UNIT_CORNERS[4] = (0,1,0),(0,0,0),(0,0,1),(0,1,1)
    [(324, -18, 306), (-324, -18, -342), (-324, 18, -306), (324, 18, 342)],
    // +X: a1=Y(324), a2=Z(18); UNIT_CORNERS[5] = (1,1,1),(1,0,1),(1,0,0),(1,1,0)
    [(324, 18, 342), (-324, 18, -306), (-324, -18, -342), (324, -18, 306)],
];

#[inline]
fn shade_unit_from_halo(
    flags: &[u8; 5832],
    sky: &[u8; 5832],
    block: &[u8; 5832],
    w0: u32,
) -> (u32, u32, NightLight) {
    let lx = (w0 & 15) as usize;
    let ly = ((w0 >> 4) & 15) as usize;
    let lz = ((w0 >> 8) & 15) as usize;
    let dir = ((w0 >> 12) & 7) as usize;
    let own_idx = ((ly + 1) * 18 + (lz + 1)) * 18 + (lx + 1);
    let emissive = (flags[own_idx] & 4) != 0;
    let f_idx = (own_idx as isize + HALO_FACE_STEP[dir]) as usize;
    let face_sky = sky[f_idx] as i32;
    let face_block = block[f_idx] as i32;
    let face_level = face_sky.max(face_block);
    let offs = &HALO_CORNER_OFFS[dir];
    let mut c_shade = [0u16; 4];
    let mut nl = [0u8; 8];
    for ci in 0..4 {
        let (o1, o2, oc) = offs[ci];
        let i1 = (f_idx as isize + o1) as usize;
        let i2 = (f_idx as isize + o2) as usize;
        let ic = (f_idx as isize + oc) as usize;
        let f1 = flags[i1];
        let f2 = flags[i2];
        let fc = flags[ic];
        let mut sum_sky = face_sky;
        let mut sum_block = face_block;
        let mut sum_max = face_level;
        let mut count = 1i32;
        if (f1 & 2) == 0 {
            let sk = sky[i1] as i32;
            let bl = block[i1] as i32;
            sum_sky += sk;
            sum_block += bl;
            sum_max += sk.max(bl);
            count += 1;
        }
        if (f2 & 2) == 0 {
            let sk = sky[i2] as i32;
            let bl = block[i2] as i32;
            sum_sky += sk;
            sum_block += bl;
            sum_max += sk.max(bl);
            count += 1;
        }
        if (fc & 2) == 0 {
            let sk = sky[ic] as i32;
            let bl = block[ic] as i32;
            sum_sky += sk;
            sum_block += bl;
            sum_max += sk.max(bl);
            count += 1;
        }
        let inv = 1.0 / count as f32;
        nl[ci * 2] = ((sum_sky as f32 * inv).clamp(0.0, 15.0) * 16.0).round() as u8;
        nl[ci * 2 + 1] = ((sum_block as f32 * inv).clamp(0.0, 15.0) * 16.0).round() as u8;
        let sh = if emissive {
            1.15
        } else {
            let s1 = (f1 & 1) != 0;
            let s2 = (f2 & 1) != 0;
            let sc = (fc & 1) != 0;
            let occ = if s1 && s2 {
                3
            } else {
                s1 as usize + s2 as usize + sc as usize
            };
            AO_CURVE[occ] * light_curve_lut(sum_max, count)
        };
        c_shade[ci] = unorm16(sh / 2.0);
    }
    let shade01 = (c_shade[0] as u32) | ((c_shade[1] as u32) << 16);
    let shade23 = (c_shade[2] as u32) | ((c_shade[3] as u32) << 16);
    (shade01, shade23, NightLight { light: nl })
}

#[inline]
fn shade_general_from_halo(
    flags: &[u8; 5832],
    sky: &[u8; 5832],
    block: &[u8; 5832],
    sec_page_origin: [i32; 3],
    c: &[[f32; 3]; 4],
    n: [f32; 3],
    emissive: bool,
) -> Option<([f32; 4], [[f32; 2]; 4], usize)> {
    let center = [0, 1, 2].map(|i| (c[0][i] + c[1][i] + c[2][i] + c[3][i]) / 4.0);
    let f = [0, 1, 2].map(|i| (center[i] + n[i] * 0.5).floor() as i32);
    let hx = f[0] - sec_page_origin[0] + 1;
    let hy = f[1] - sec_page_origin[1] + 1;
    let hz = f[2] - sec_page_origin[2] + 1;
    if !(0..18).contains(&hx) || !(0..18).contains(&hy) || !(0..18).contains(&hz) {
        return None;
    }
    let f_idx = ((hy as usize) * 18 + (hz as usize)) * 18 + (hx as usize);
    let axis = if n[0].abs() > 0.99 {
        0
    } else if n[1].abs() > 0.99 {
        1
    } else if n[2].abs() > 0.99 {
        2
    } else {
        3
    };
    let on_boundary = axis < 3 && (center[axis] - center[axis].round()).abs() < 1e-3;
    let face_sky = sky[f_idx] as i32;
    let face_block = block[f_idx] as i32;
    let face_level = face_sky.max(face_block);
    if !on_boundary {
        let face_light = if emissive {
            1.15
        } else {
            light_curve_lut(face_level, 1)
        };
        return Some((
            [face_light; 4],
            [[face_sky as f32, face_block as f32]; 4],
            f_idx,
        ));
    }
    let a1 = if axis == 0 { 1 } else { 0 };
    let a2 = if axis == 2 { 1 } else { 2 };
    let h = [hx, hy, hz];
    if h[a1] < 1 || h[a1] > 16 || h[a2] < 1 || h[a2] > 16 {
        return None;
    }
    const STRIDE: [isize; 3] = [1, 324, 18];
    let s1 = STRIDE[a1];
    let s2 = STRIDE[a2];
    let f_a1 = f[a1] as f32 + 0.5;
    let f_a2 = f[a2] as f32 + 0.5;
    let mut out_shade = [0.0f32; 4];
    let mut out_light = [[0.0f32; 2]; 4];
    for (i, v) in c.iter().enumerate() {
        let d1 = if v[a1] > f_a1 { s1 } else { -s1 };
        let d2 = if v[a2] > f_a2 { s2 } else { -s2 };
        let i1 = (f_idx as isize + d1) as usize;
        let i2 = (f_idx as isize + d2) as usize;
        let ic = (f_idx as isize + d1 + d2) as usize;
        let f1 = flags[i1];
        let f2 = flags[i2];
        let fc = flags[ic];
        let mut sum_sky = face_sky;
        let mut sum_block = face_block;
        let mut sum_max = face_level;
        let mut count = 1i32;
        for &(fl, idx) in &[(f1, i1), (f2, i2), (fc, ic)] {
            if (fl & 2) == 0 {
                let sk = sky[idx] as i32;
                let bl = block[idx] as i32;
                sum_sky += sk;
                sum_block += bl;
                sum_max += sk.max(bl);
                count += 1;
            }
        }
        let inv = 1.0 / count as f32;
        out_light[i] = [sum_sky as f32 * inv, sum_block as f32 * inv];
        out_shade[i] = if emissive {
            1.15
        } else {
            let s1_sh = (f1 & 1) != 0;
            let s2_sh = (f2 & 1) != 0;
            let sc_sh = (fc & 1) != 0;
            let occ = if s1_sh && s2_sh {
                3
            } else {
                s1_sh as usize + s2_sh as usize + sc_sh as usize
            };
            AO_CURVE[occ] * light_curve_lut(sum_max, count)
        };
    }
    Some((out_shade, out_light, f_idx))
}

#[inline]
fn apply_instance_light(inst: &mut Instance, shade: [f32; 4], light: [[f32; 2]; 4]) {
    let level = |l: f32| (l.clamp(0.0, 15.0) * 16.0).round() as u8;
    inst.shade = shade.map(|s| unorm16(s / 2.0));
    inst.light = [
        level(light[0][0]),
        level(light[0][1]),
        level(light[1][0]),
        level(light[1][1]),
        level(light[2][0]),
        level(light[2][1]),
        level(light[3][0]),
        level(light[3][1]),
    ];
}

const FX_K: u64 = 0x517cc1b727220a95;

#[inline(always)]
fn fx_mix(h: u64, word: u64) -> u64 {
    (h.rotate_left(5) ^ word).wrapping_mul(FX_K)
}

#[inline]
fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut h = bytes.len() as u64;
    let mut chunks = bytes.chunks_exact(8);
    for c in &mut chunks {
        h = fx_mix(h, u64::from_ne_bytes(c.try_into().unwrap()));
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut tail = 0u64;
        for (i, &b) in rem.iter().enumerate() {
            tail |= (b as u64) << (i * 8);
        }
        h = fx_mix(h, tail);
    }
    h
}

#[allow(clippy::too_many_arguments)]
fn section_digest(
    at: [i32; 3],
    solid_q: &[Vec<UnitQuad>; 6],
    solid_l: &[Vec<NightLight>; 6],
    cutout_q: &[Vec<UnitQuad>; 6],
    cutout_l: &[Vec<NightLight>; 6],
    cutout_inner_q: &[Vec<UnitQuad>; 6],
    cutout_inner_l: &[Vec<NightLight>; 6],
    opaque: &[Instance],
    blended: &[(BlendedKey, Instance)],
    missing: &[u32],
) -> (u64, SectionHashes) {
    let mut hashes = SectionHashes::default();
    let mut h = fx_mix(
        fx_mix(at[0] as u32 as u64, at[1] as u32 as u64),
        at[2] as u32 as u64,
    );
    for d in 0..6 {
        hashes.solid_q[d] = hash_bytes(bytemuck::cast_slice(&solid_q[d]));
        hashes.solid_l[d] = hash_bytes(bytemuck::cast_slice(&solid_l[d]));
        hashes.cutout_q[d] = hash_bytes(bytemuck::cast_slice(&cutout_q[d]));
        hashes.cutout_l[d] = hash_bytes(bytemuck::cast_slice(&cutout_l[d]));
        hashes.cutout_inner_q[d] = hash_bytes(bytemuck::cast_slice(&cutout_inner_q[d]));
        hashes.cutout_inner_l[d] = hash_bytes(bytemuck::cast_slice(&cutout_inner_l[d]));
        h = fx_mix(h, hashes.solid_q[d]);
        h = fx_mix(h, hashes.solid_l[d]);
        h = fx_mix(h, hashes.cutout_q[d]);
        h = fx_mix(h, hashes.cutout_l[d]);
        h = fx_mix(h, hashes.cutout_inner_q[d]);
        h = fx_mix(h, hashes.cutout_inner_l[d]);
    }
    hashes.opaque = hash_bytes(bytemuck::cast_slice(opaque));
    h = fx_mix(h, hashes.opaque);
    h = fx_mix(h, blended.len() as u64);
    for (key, i) in blended {
        h = fx_mix(h, key.0[0] as u32 as u64);
        h = fx_mix(h, key.0[1] as u32 as u64);
        h = fx_mix(h, key.0[2] as u32 as u64);
        h = fx_mix(h, key.1 as u64);
        h = fx_mix(h, hash_bytes(bytemuck::bytes_of(i)));
    }
    h = fx_mix(h, hash_bytes(bytemuck::cast_slice(missing)));
    (h, hashes)
}

pub fn tile_digest_from_sections(sections: &[SectionCounts]) -> u64 {
    let mut h = sections.len() as u64;
    for s in sections {
        h = fx_mix(h, s.at[0] as u32 as u64);
        h = fx_mix(h, s.at[1] as u32 as u64);
        h = fx_mix(h, s.at[2] as u32 as u64);
        h = fx_mix(h, s.digest);
    }
    h
}

// A tile's instances.
#[derive(Default, Clone, PartialEq, Debug)]
pub struct TileOut {
    pub solid_quads: [Vec<UnitQuad>; 6],
    pub solid_lights: [Vec<NightLight>; 6],
    pub cutout_quads: [Vec<UnitQuad>; 6],
    pub cutout_lights: [Vec<NightLight>; 6],
    pub cutout_inner_quads: [Vec<UnitQuad>; 6],
    pub cutout_inner_lights: [Vec<NightLight>; 6],
    pub sections: Vec<SectionCounts>,
    pub section_heights: Vec<SecHeights>,
    pub section_hashes: Vec<SectionHashes>,
    // Tight page-coordinate AABB across all unit sections in this tile.
    pub unit_bounds: [[f32; 3]; 2],
    // Non-unit opaque/cutout instances (slabs, stairs, redstone dust, rotated models).
    pub opaque: Vec<Instance>,
    // Each general opaque instance's block (pack_block): what a pick answers.
    pub blocks: Vec<u32>,
    pub blended: Vec<(BlendedKey, Instance)>,
    pub missing: Vec<u32>,
    // Exact page-coordinate AABB of `opaque` (general) corners for frustum culling.
    pub opaque_bounds: [[f32; 3]; 2],
    // Per-tile terrain height surface (opaque + blended front-facing quads).
    pub heights: ColumnHeights,
    pub digest: u64,
}

// A quad's block (the page's heights) in its tile, exact whatever the
// tile's place: x and z from the tile's first column (mesh::cell's) in a
// byte each, the height in the high 16 bits.
pub fn pack_block(block: [i32; 3], (tx, tz): (i32, i32)) -> u32 {
    let (x0, z0) = (tile_first(tx), tile_first(tz));
    let dx = u8::try_from(block[0] - x0).expect("a quad's block is in its tile");
    let dz = u8::try_from(block[2] - z0).expect("a quad's block is in its tile");
    let y = i16::try_from(block[1]).expect("a block's height fits 16 bits") as u16;
    dx as u32 | (dz as u32) << 8 | (y as u32) << 16
}

// The first column of tile `t` along an axis: where mesh::cell starts it,
// found once from mesh::cell itself.
pub fn tile_first(t: i32) -> i32 {
    static TILES: std::sync::OnceLock<(i32, i32)> = std::sync::OnceLock::new();
    let (size, offset) = *TILES.get_or_init(|| {
        let offset = (-4096..4096)
            .find(|&x| mesh::cell(x) == 0)
            .expect("tile 0 starts somewhere");
        let size = (offset..offset + 4096)
            .find(|&x| mesh::cell(x) == 1)
            .expect("tile 1 starts somewhere")
            - offset;
        (size, offset)
    });
    t * size + offset
}

// The block pack_block packed, in its tile.
pub fn unpack_block(packed: u32, (tx, tz): (i32, i32)) -> [i32; 3] {
    let (x0, z0) = (tile_first(tx), tile_first(tz));
    [
        x0 + (packed & 255) as i32,
        (packed >> 16) as u16 as i16 as i32,
        z0 + (packed >> 8 & 255) as i32,
    ]
}

pub fn block_instance(q: &Quad, b: [u32; 4], side: u32) -> Instance {
    let size = side as f32;
    let at = |t: f32, axis: usize| (b[axis] as f32 + t * (b[axis + 2] - b[axis]) as f32) / size;
    Instance::new(
        q.corners,
        q.uv.map(|t| [at(t[0], 0), at(t[1], 1)]),
        q.shade,
        q.tint,
        [1.0; 4],
        q.light,
    )
}
