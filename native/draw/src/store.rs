// The worlds a helper keeps and the scenes made of them (PROTOCOL.md, What
// is kept), and drawing shots of them.

use crate::assets::Assets;
use crate::blueprint;
use crate::camera::{Camera, Visibility};
use crate::entities::{self, BlockQuad, View};
use crate::gpu::{
    Batches, DeviceError, Draws, Failure, Gpu, Ordered, Renderer, UnitBatches, UnitDraws,
};
use crate::picture::{self, Font, Grid};
use crate::scene::{
    Draw, Instance, NightLight, SecHeights, SectionCounts, SectionHashes, UnitQuad, INSTANCE_BYTES,
    NIGHT_LIGHT_BYTES, UNIT_QUAD_BYTES,
};
use mcbench_renderer::world::{Mask, World};
use serde::Deserialize;
use serde_json::json;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{mpsc, Arc, Mutex};

const EVERYWHERE: Mask = Mask {
    min_x: -30_000_000,
    max_x: 30_000_000,
    min_z: -30_000_000,
    max_z: 30_000_000,
};

// A clip box at the page's heights, inclusive (resolveShot's `clip`).
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct Clip {
    pub min: [i32; 3],
    pub max: [i32; 3],
}

// A shot as resolveShot returns it.
#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Shot {
    pub width: u32,
    pub height: u32,
    pub camera: Camera,
    pub clip: Option<Clip>,
    pub grid: Option<Grid>,
    #[serde(default, rename = "described")]
    pub _described: Option<Value>,
    #[serde(default, rename = "tick")]
    pub _tick: Option<Value>,
}

pub struct Kept {
    pub blueprint: Arc<Vec<u8>>,
    pub y_offset: i32,
    pub entities: Vec<Value>,
    pub used: u64,
}

impl Kept {
    // The bytes it holds (Store::counted).
    pub fn bytes(&self) -> u64 {
        self.blueprint.capacity() as u64 + values_bytes(&self.entities)
    }
}

// The bytes a list of JSON values holds in memory: each value, its text and
// its lists' and objects' entries by their sizes.
fn values_bytes(values: &[Value]) -> u64 {
    fn value(v: &Value) -> usize {
        std::mem::size_of::<Value>()
            + match v {
                Value::String(s) => s.capacity(),
                Value::Array(a) => a.iter().map(value).sum::<usize>(),
                Value::Object(o) => o
                    .iter()
                    .map(|(k, v)| std::mem::size_of::<String>() + k.capacity() + value(v))
                    .sum::<usize>(),
                _ => 0,
            }
    }
    values.iter().map(|v| value(v) as u64).sum()
}

// A GPU sub-allocation inside an arena's storage buffer array.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuSlot {
    pub buf: usize,
    pub off: u32,
    pub len: u32,
    pub cap: u32,
    // True for slots allocated from a dynamic pool buffer (returned to the
    // free-list on release); false for tightly-packed initial load buffers.
    pub pooled: bool,
}

// Coalescing free-list + bump sub-allocator for dynamic GPU pool buffers so
// live edits never explode buffer counts or leak VRAM.
#[derive(Default, Debug)]
pub struct PoolAlloc {
    // Free (buf, off, cap) spans in pooled buffers, sorted & coalesced by (buf, off).
    free: Vec<(usize, u32, u32)>,
    // Active bump pool buffer: (buf_idx, used, capacity).
    bump: Option<(usize, u32, u32)>,
    last_chunk: u32,
}

impl PoolAlloc {
    pub fn free_slot(&mut self, slot: GpuSlot) {
        if !slot.pooled || slot.cap == 0 {
            return;
        }
        let pos = match self
            .free
            .binary_search_by_key(&(slot.buf, slot.off), |&(b, o, _)| (b, o))
        {
            Ok(i) | Err(i) => i,
        };
        self.free.insert(pos, (slot.buf, slot.off, slot.cap));
        if pos + 1 < self.free.len() {
            let (b0, o0, c0) = self.free[pos];
            let (b1, o1, c1) = self.free[pos + 1];
            if b0 == b1 && o0 + c0 == o1 {
                self.free[pos].2 += c1;
                self.free.remove(pos + 1);
            }
        }
        if pos > 0 {
            let (b0, o0, c0) = self.free[pos - 1];
            let (b1, o1, c1) = self.free[pos];
            if b0 == b1 && o0 + c0 == o1 {
                self.free[pos - 1].2 += c1;
                self.free.remove(pos);
            }
        }
    }

    pub fn alloc(
        &mut self,
        need: u32,
        init_chunk: u32,
        max_chunk: u32,
        max_per_buffer: u32,
        make_buf: impl FnOnce(u32) -> usize,
    ) -> GpuSlot {
        if need == 0 {
            return GpuSlot::default();
        }
        let want = (need + need / 4 + 8).min(max_per_buffer).max(need);
        let mut best: Option<(usize, u32)> = None;
        for (i, &(_, _, c)) in self.free.iter().enumerate() {
            if c >= need && best.is_none_or(|(_, bc)| c < bc) {
                best = Some((i, c));
                if c == need {
                    break;
                }
            }
        }
        if let Some((i, c)) = best {
            let (buf, off, _) = self.free.remove(i);
            let cap = if c >= want + 32 {
                self.free.insert(i, (buf, off + want, c - want));
                want
            } else {
                c
            };
            return GpuSlot {
                buf,
                off,
                len: need,
                cap,
                pooled: true,
            };
        }
        if let Some((buf, used, total)) = self.bump {
            if used + want <= total {
                self.bump = Some((buf, used + want, total));
                return GpuSlot {
                    buf,
                    off: used,
                    len: need,
                    cap: want,
                    pooled: true,
                };
            }
            if used + need <= total {
                let cap = total - used;
                self.bump = None;
                return GpuSlot {
                    buf,
                    off: used,
                    len: need,
                    cap,
                    pooled: true,
                };
            }
            if total > used {
                self.free_slot(GpuSlot {
                    buf,
                    off: used,
                    len: 0,
                    cap: total - used,
                    pooled: true,
                });
            }
            self.bump = None;
        }
        let next_chunk = if self.last_chunk == 0 {
            init_chunk
        } else {
            self.last_chunk.saturating_mul(2).min(max_chunk)
        };
        let buf_cap = next_chunk.max(want).min(max_per_buffer);
        self.last_chunk = buf_cap;
        let buf = make_buf(buf_cap);
        if want < buf_cap {
            self.bump = Some((buf, want, buf_cap));
        }
        GpuSlot {
            buf,
            off: 0,
            len: need,
            cap: want,
            pooled: true,
        }
    }

    pub fn cpu_bytes(&self) -> usize {
        self.free.capacity() * std::mem::size_of::<(usize, u32, u32)>()
    }
}

// Per-section live GPU slots and CPU metadata (parallel to `TileGeom.sections`).
#[derive(Clone, Debug, Default)]
pub struct SectionLive {
    pub sec_id: u32,
    pub solid: [GpuSlot; 6],
    pub cutout: [GpuSlot; 6],
    pub cutout_inner: [GpuSlot; 6],
    pub opaque: GpuSlot,
    // Each general opaque instance's block (scene.rs pack_block) in this section.
    pub blocks: Vec<u32>,
    // Blended quads produced by blocks in this section.
    pub blended: Vec<(crate::scene::BlendedKey, Instance)>,
    pub missing: Vec<String>,
    pub heights: SecHeights,
    pub hashes: SectionHashes,
}

impl SectionLive {
    fn cpu_bytes(&self) -> usize {
        use std::mem::size_of;
        self.blocks.capacity() * size_of::<u32>()
            + self.blended.capacity() * size_of::<(crate::scene::BlendedKey, Instance)>()
            + self.missing.capacity() * size_of::<String>()
            + self.missing.iter().map(String::capacity).sum::<usize>()
            + self.heights.cpu_bytes()
    }
}

// A tile's geometry: its compact unit-grid sections (for 6-dir normal-cone +
// section frustum culling), per-section GPU slots + CPU metadata, and a digest
// of all of them (what the tests compare against a fresh load).
pub struct TileGeom {
    pub solid_count: usize,
    pub cutout_count: usize,
    pub opaque_count: usize,
    pub has_cutout_inner: bool,
    pub all_cutout_mip2_opaque: bool,
    pub sections: Vec<SectionCounts>,
    // Parallel to `sections`: per-section GPU slots, blocks, blended, missing, heights.
    pub section_data: Vec<SectionLive>,
    // True while all sections sit contiguously inside the tile's `solid_unit`/
    // `cutout_unit`/`cutout_inner_unit` tile ranges (enables O(1) whole-tile draws).
    pub unit_contiguous: bool,
    // True while all sections sit contiguously inside `arena.ranges[&tile]`.
    pub opaque_contiguous: bool,
    // Tight page-coordinate AABB across all unit sections in this tile.
    pub unit_bounds: [[f32; 3]; 2],
    pub digest: u64,
    // Exact page-coordinate AABB of general opaque corners for frustum culling.
    pub opaque_bounds: [[f32; 3]; 2],
    // Per-tile terrain height surface (opaque + blended front-facing quads).
    pub heights: crate::scene::ColumnHeights,
}

impl TileGeom {
    pub fn blended_count(&self) -> usize {
        self.section_data.iter().map(|s| s.blended.len()).sum()
    }

    pub fn recompute_meta(&mut self) {
        let mut solid_count = 0usize;
        let mut cutout_count = 0usize;
        let mut opaque_count = 0usize;
        let mut has_cutout_inner = false;
        let mut all_cutout_mip2_opaque = true;
        let mut unit_bounds = [[f32::INFINITY; 3], [f32::NEG_INFINITY; 3]];
        let mut opaque_bounds = [[f32::INFINITY; 3], [f32::NEG_INFINITY; 3]];
        for s in &self.sections {
            for d in 0..6 {
                solid_count += s.solid_len[d] as usize;
                cutout_count += s.cutout_len[d] as usize + s.cutout_inner_len[d] as usize;
                if s.cutout_inner_len[d] > 0 {
                    has_cutout_inner = true;
                }
            }
            if !s.cutout_mip2_opaque {
                all_cutout_mip2_opaque = false;
            }
            opaque_count += s.opaque_len as usize;
            for k in 0..3 {
                unit_bounds[0][k] = unit_bounds[0][k].min(s.aabb_min[k]);
                unit_bounds[1][k] = unit_bounds[1][k].max(s.aabb_max[k]);
                opaque_bounds[0][k] = opaque_bounds[0][k].min(s.opaque_bounds[0][k]);
                opaque_bounds[1][k] = opaque_bounds[1][k].max(s.opaque_bounds[1][k]);
            }
        }
        self.solid_count = solid_count;
        self.cutout_count = cutout_count;
        self.opaque_count = opaque_count;
        self.has_cutout_inner = has_cutout_inner;
        self.all_cutout_mip2_opaque = all_cutout_mip2_opaque;
        self.unit_bounds = unit_bounds;
        self.opaque_bounds = opaque_bounds;
        self.digest = crate::scene::tile_digest_from_sections(&self.sections);
    }

    pub fn rebuild_heights(&mut self, (tx, tz): (i32, i32)) {
        let (ox, oz) = (tx * 32 + 2, tz * 32 + 2);
        let mut heights = crate::scene::ColumnHeights::default();
        for (sec, live) in self.sections.iter().zip(self.section_data.iter()) {
            live.heights.merge_into(ox, oz, sec.at, &mut heights);
        }
        heights.compact(ox, oz);
        self.heights = heights;
    }
}

// Append-only table of 16x16x16 section origins (in page coordinates) shared
// by all UnitQuads in a Scene. Kept across edits so GPU-copied UnitQuads keep
// valid 18-bit section indices.
pub struct SectionTable {
    pub origins: Vec<[f32; 4]>,
    pub map: HashMap<[i32; 3], u32>,
    pub buffer: wgpu::Buffer,
    pub version: u64,
    uploaded: usize,
}

impl SectionTable {
    pub fn new(gpu: &Gpu) -> SectionTable {
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("section origins"),
            size: 1024,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        SectionTable {
            origins: Vec::new(),
            map: HashMap::new(),
            buffer,
            version: 1,
            uploaded: 0,
        }
    }

    pub fn intern(&mut self, at: [i32; 3]) -> u32 {
        if let Some(&idx) = self.map.get(&at) {
            return idx;
        }
        let idx = self.origins.len() as u32;
        assert!(
            idx < (1 << 18),
            "scene section count {idx} exceeds 18-bit UnitQuad section index"
        );
        self.origins.push([
            (at[0] * 16) as f32,
            (at[1] * 16) as f32,
            (at[2] * 16) as f32,
            0.0,
        ]);
        self.map.insert(at, idx);
        idx
    }

    // Interns each section of a tile, records `sec_id` on `section_data`, and
    // stamps its 18-bit section index into the low bits of every UnitQuad's `w1`.
    pub fn stamp_tile(
        &mut self,
        sections: &[SectionCounts],
        section_data: &mut [SectionLive],
        solid_quads: &mut [Vec<UnitQuad>; 6],
        cutout_quads: &mut [Vec<UnitQuad>; 6],
        cutout_inner_quads: &mut [Vec<UnitQuad>; 6],
    ) {
        for (s, live) in sections.iter().zip(section_data.iter_mut()) {
            let idx = self.intern(s.at);
            live.sec_id = idx;
            for d in 0..6 {
                let so = s.solid_off[d] as usize;
                let sl = s.solid_len[d] as usize;
                for uq in &mut solid_quads[d][so..so + sl] {
                    uq.w1 = (uq.w1 & !0x3ffffu32) | idx;
                }
                let co = s.cutout_off[d] as usize;
                let cl = s.cutout_len[d] as usize;
                for uq in &mut cutout_quads[d][co..co + cl] {
                    uq.w1 = (uq.w1 & !0x3ffffu32) | idx;
                }
                let io = s.cutout_inner_off[d] as usize;
                let il = s.cutout_inner_len[d] as usize;
                for uq in &mut cutout_inner_quads[d][io..io + il] {
                    uq.w1 = (uq.w1 & !0x3ffffu32) | idx;
                }
            }
        }
    }

    // Interns a single section, stamps its 18-bit section index into the low
    // bits of every UnitQuad's `w1`, and returns the interned index.
    pub fn stamp_section(
        &mut self,
        at: [i32; 3],
        solid_quads: &mut [Vec<UnitQuad>; 6],
        cutout_quads: &mut [Vec<UnitQuad>; 6],
        cutout_inner_quads: &mut [Vec<UnitQuad>; 6],
    ) -> u32 {
        let idx = self.intern(at);
        for d in 0..6 {
            for uq in &mut solid_quads[d] {
                uq.w1 = (uq.w1 & !0x3ffffu32) | idx;
            }
            for uq in &mut cutout_quads[d] {
                uq.w1 = (uq.w1 & !0x3ffffu32) | idx;
            }
            for uq in &mut cutout_inner_quads[d] {
                uq.w1 = (uq.w1 & !0x3ffffu32) | idx;
            }
        }
        idx
    }

    pub fn sync_gpu(&mut self, gpu: &Gpu) {
        if self.origins.len() == self.uploaded {
            return;
        }
        let needed = (self.origins.len().max(1) * 16) as u64;
        if self.buffer.size() < needed {
            let cap = (needed + needed / 2).max(1024).div_ceil(16) * 16;
            let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("section origins"),
                size: cap,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: true,
            });
            {
                let data: &[u8] = bytemuck::cast_slice(&self.origins);
                let mut view = buffer
                    .slice(..data.len() as u64)
                    .get_mapped_range_mut()
                    .expect("mapped at creation");
                view.copy_from_slice(data);
            }
            buffer.unmap();
            self.buffer = buffer;
            self.version += 1;
            self.uploaded = self.origins.len();
        } else {
            let data: &[u8] = bytemuck::cast_slice(&self.origins[self.uploaded..]);
            gpu.queue
                .write_buffer(&self.buffer, (self.uploaded * 16) as u64, data);
            self.uploaded = self.origins.len();
        }
    }

    pub fn gpu_bytes(&self) -> u64 {
        self.buffer.size()
    }

    pub fn cpu_bytes(&self) -> usize {
        self.origins.capacity() * std::mem::size_of::<[f32; 4]>()
            + self.map.capacity() * std::mem::size_of::<([i32; 3], u32)>()
    }
}

// At most the bytes a lit world holds (Store::counted): the mesher keeps a
// section of 4,096 cells for each 16-cube over its lit volume, each cell at
// most its palette index (2 bytes) and its sky and block light (a byte
// each; renderer/src/world.rs Section), with small tables beside them.
pub fn lit_bytes(world: &World) -> u64 {
    world.memory_bytes()
}

// What an edit of the world needs: the lit world itself, and by the kept
// blueprint's palette index, the world's palette index and the state.
pub struct Lit {
    pub world: World,
    pub states: Vec<u32>,
    pub map: Vec<u16>,
    pub sec_cache: crate::scene::SectionCache,
}

pub struct Scene {
    // In mesh::tiles' order.
    pub tiles: Vec<(i32, i32)>,
    pub geometry: HashMap<(i32, i32), TileGeom>,
    pub sections: SectionTable,
    // Compact 16-byte unit-grid faces split by Solid, Cutout outer, Cutout inner, and 6 directions.
    pub solid_unit: [UnitArena; 6],
    pub cutout_unit: [UnitArena; 6],
    pub cutout_inner_unit: [UnitArena; 6],
    // Remaining non-unit opaque/cutout instances (slabs, stairs, redstone, etc.).
    pub arena: Arena,
    pub translucent: Option<Translucent>,
    pub solid: Option<Batches>,
    pub sorted: entities::Sorted,
    pub entities: Vec<Value>,
    // The blocks' bounds, at the page's heights (the fog's range).
    pub bounds: ([i32; 3], [i32; 3]),
    pub entity_quads: usize,
    pub blocks_count: u64,
    pub used: u64,
    // The whole world's scene keeps its lit world for edits; a clip's not.
    pub lit: Option<Lit>,
    // Monotonic version bumped whenever unit-grid slot layouts change (slot
    // shrunk, freed, moved, or added) so temporal Hi-Z invalidates cached IDs.
    pub unit_layout_version: u64,
    // Deferred NightLight GPU updates accumulated while viewing in Day mode
    // (keyed by `(kind [0=solid,1=cutout,2=cutout_inner], dir, buf, off)`),
    // coalesced in CPU RAM and flushed in one pass upon entering Night mode.
    pub dirty_lights: HashMap<(u8, usize, usize, u32), Vec<crate::scene::NightLight>>,
}

// Reusable scratch buffers for per-frame frustum/normal-cone culling (zero heap
// allocations across frames).
#[derive(Default)]
pub struct CullScratch {
    raw_solid: [Vec<(i32, usize, u32, u32)>; 6],
    raw_sfc: [Vec<(i32, usize, u32, u32)>; 6],
    raw_cutout: [Vec<(i32, usize, u32, u32)>; 6],
    raw_cutout_inner: [Vec<(i32, usize, u32, u32)>; 6],
    pub solid_runs: [Vec<(usize, u32, u32)>; 6],
    pub solid_from_cutout_runs: [Vec<(usize, u32, u32)>; 6],
    pub cutout_runs: [Vec<(usize, u32, u32)>; 6],
    pub cutout_inner_runs: [Vec<(usize, u32, u32)>; 6],
    raw_opaque: Vec<(usize, u32, u32)>,
    pub opaque_runs: Vec<(usize, u32, u32)>,
}

fn merge_unit_runs(raw: &mut Vec<(i32, usize, u32, u32)>, out: &mut Vec<(usize, u32, u32)>) {
    out.clear();
    if raw.is_empty() {
        return;
    }
    raw.sort_unstable_by_key(|&(band, b, first, _)| (band, b, first));
    let mut prev_band = i32::MIN;
    for &(band, b, first, n) in raw.iter() {
        match out.last_mut() {
            Some((pb, pfirst, pn))
                if prev_band == band && *pb == b && *pfirst + *pn == first =>
            {
                *pn += n;
            }
            _ => {
                prev_band = band;
                out.push((b, first, n));
            }
        }
    }
}

impl Scene {
    pub fn drop_dirty_light(&mut self, kind: u8, dir: usize, slot: GpuSlot) {
        if slot.len > 0 {
            self.dirty_lights.remove(&(kind, dir, slot.buf, slot.off));
        }
    }

    pub fn flush_dirty_lights(&mut self, gpu: &Gpu) -> Option<crate::gpu::PendingUpload> {
        if self.dirty_lights.is_empty() {
            return None;
        }
        let drained: Vec<((u8, usize, usize, u32), Vec<crate::scene::NightLight>)> =
            self.dirty_lights.drain().collect();
        let mut writes: Vec<(&wgpu::Buffer, u64, &[u8])> = Vec::with_capacity(drained.len());
        for ((kind, dir, buf_idx, off), lights) in &drained {
            if lights.is_empty() {
                continue;
            }
            let arena = match kind {
                0 => &self.solid_unit[*dir],
                1 => &self.cutout_unit[*dir],
                _ => &self.cutout_inner_unit[*dir],
            };
            if let Some((_, lbuf, _)) = arena.batches.buffers.get(*buf_idx) {
                writes.push((
                    lbuf,
                    *off as u64 * NIGHT_LIGHT_BYTES as u64,
                    bytemuck::cast_slice(lights),
                ));
            }
        }
        crate::gpu::build_pending_upload(gpu, &writes)
    }

    fn unit_gpu_bytes(&self) -> u64 {
        self.sections.gpu_bytes()
            + self.solid_unit.iter().map(UnitArena::bytes).sum::<u64>()
            + self.cutout_unit.iter().map(UnitArena::bytes).sum::<u64>()
            + self
                .cutout_inner_unit
                .iter()
                .map(UnitArena::bytes)
                .sum::<u64>()
    }

    pub fn bytes(&self) -> u64 {
        self.unit_gpu_bytes()
            + self.arena.bytes()
            + self.translucent.as_ref().map_or(0, Translucent::bytes)
            + self.solid.as_ref().map_or(0, |s| s.bytes)
    }

    // Its quads and their order on the GPU.
    pub fn gpu_bytes(&self) -> u64 {
        self.unit_gpu_bytes()
            + self.arena.bytes()
            + self.translucent.as_ref().map_or(0, Translucent::gpu_bytes)
            + self.solid.as_ref().map_or(0, |s| s.bytes)
    }

    // What it keeps on the CPU (Store::counted): its tiles' sections, blocks and
    // blended quads, its translucent quads' order, its entities, its lit
    // world.
    pub fn cpu_bytes(&self) -> u64 {
        use std::mem::size_of;
        let tiles: usize = self
            .geometry
            .values()
            .map(|g| {
                g.sections.capacity() * size_of::<SectionCounts>()
                    + g.section_data.capacity() * size_of::<SectionLive>()
                    + g.section_data
                        .iter()
                        .map(SectionLive::cpu_bytes)
                        .sum::<usize>()
                    + g.heights.cpu_bytes()
            })
            .sum();
        let unit_maps: usize = self
            .solid_unit
            .iter()
            .chain(self.cutout_unit.iter())
            .chain(self.cutout_inner_unit.iter())
            .map(|a| {
                a.ranges.capacity() * size_of::<((i32, i32), (usize, u32, u32))>()
                    + a.pool.cpu_bytes()
            })
            .sum();
        let placed = |list: &Vec<entities::Placed>| {
            list.capacity() * size_of::<entities::Placed>()
                + list
                    .iter()
                    .map(|p| p.quad.texture.capacity() + p.quad.layer.capacity())
                    .sum::<usize>()
        };
        (self.tiles.capacity() * size_of::<(i32, i32)>()
            + self.geometry.capacity() * size_of::<((i32, i32), TileGeom)>()
            + self.sections.cpu_bytes()
            + tiles
            + unit_maps
            + self.arena.ranges.capacity() * size_of::<((i32, i32), (usize, u32, u32))>()
            + self.arena.pool.cpu_bytes()
            + placed(&self.sorted.solid)
            + placed(&self.sorted.blended)
            + placed(&self.sorted.facing)) as u64
            + self.translucent.as_ref().map_or(0, Translucent::cpu_bytes)
            + values_bytes(&self.entities)
            + self.lit.as_ref().map_or(0, |l| {
                lit_bytes(&l.world)
                    + (l.states.capacity() * size_of::<u32>()
                        + l.map.capacity() * size_of::<u16>()
                        + l.sec_cache.cpu_bytes()) as u64
            })
    }

    pub fn quads(&self) -> usize {
        self.geometry
            .values()
            .map(|g| g.solid_count + g.cutout_count + g.opaque_count + g.blended_count())
            .sum()
    }

    pub fn missing(&self) -> Vec<String> {
        let mut m: Vec<String> = self
            .geometry
            .values()
            .flat_map(|g| g.section_data.iter().flat_map(|s| s.missing.iter().cloned()))
            .collect();
        m.sort();
        m.dedup();
        m
    }

    // The general opaque block buffers: every tile's non-unit opaque quads in tile order.
    pub fn block_batches(&self) -> Vec<&Batches> {
        vec![&self.arena.batches]
    }

    // Frustum-culled general opaque (buffer, first_quad, count) runs into `scratch`,
    // merged across contiguous visible tiles/sections in the same buffer.
    pub fn cull_opaque_into(
        &self,
        frustum: &crate::camera::Frustum,
        scratch: &mut CullScratch,
    ) {
        scratch.raw_opaque.clear();
        for at in &self.tiles {
            let geom = &self.geometry[at];
            if geom.opaque_count == 0
                || !frustum.intersects_aabb(geom.opaque_bounds[0], geom.opaque_bounds[1])
            {
                continue;
            }
            if geom.opaque_contiguous {
                if let Some(&(b, first, n)) = self.arena.ranges.get(at) {
                    if n > 0 {
                        scratch.raw_opaque.push((b, first, n));
                    }
                }
            } else {
                for (sec, live) in geom.sections.iter().zip(geom.section_data.iter()) {
                    let s = live.opaque;
                    if s.len > 0
                        && frustum.intersects_aabb(sec.opaque_bounds[0], sec.opaque_bounds[1])
                    {
                        scratch.raw_opaque.push((s.buf, s.off, s.len));
                    }
                }
            }
        }
        scratch.opaque_runs.clear();
        if scratch.raw_opaque.is_empty() {
            return;
        }
        scratch.raw_opaque.sort_unstable_by_key(|&(b, first, _)| (b, first));
        for &(b, first, n) in &scratch.raw_opaque {
            match scratch.opaque_runs.last_mut() {
                Some((pb, pfirst, pn)) if *pb == b && *pfirst + *pn == first => *pn += n,
                _ => scratch.opaque_runs.push((b, first, n)),
            }
        }
    }

    // Frustum- and 6-direction normal-cone-culled unit draws into `scratch`,
    // sorted into coarse front-to-back distance bands (`band_size` blocks) with
    // contiguous run merging within each band. `eye` is in page coordinates;
    // `ortho_to_cam` is `Some([view[2], view[6], view[10]])` for orthographic
    // cameras; `proj_scale` is the pixels-per-block-at-unit-distance scale
    // (`max(|proj[0]|*w, |proj[5]|*h) * 0.5`) used to skip leaf-to-leaf interior
    // faces and promote leaf outer faces to the non-discard solid HSR pipeline
    // when guaranteed at mip >= 2 (<= 3.8 px/block).
    #[allow(clippy::too_many_arguments)]
    pub fn cull_unit_into(
        &self,
        frustum: &crate::camera::Frustum,
        eye: [f64; 3],
        ortho_to_cam: Option<[f64; 3]>,
        proj_scale: f64,
        band_size: f64,
        solid_hsr: bool,
        scratch: &mut CullScratch,
    ) {
        for d in 0..6 {
            scratch.raw_solid[d].clear();
            scratch.raw_sfc[d].clear();
            scratch.raw_cutout[d].clear();
            scratch.raw_cutout_inner[d].clear();
        }
        let inv_band = if band_size.is_finite() {
            1.0 / band_size.max(1.0)
        } else {
            0.0
        };
        let band_of = |min: [f32; 3], max: [f32; 3]| -> i32 {
            if inv_band == 0.0 {
                return 0;
            }
            let cx = (min[0] as f64 + max[0] as f64) * 0.5;
            let cy = (min[1] as f64 + max[1] as f64) * 0.5;
            let cz = (min[2] as f64 + max[2] as f64) * 0.5;
            let d = match ortho_to_cam {
                Some(tc) => -(cx * tc[0] + cy * tc[1] + cz * tc[2]),
                None => {
                    let (dx, dy, dz) = (cx - eye[0], cy - eye[1], cz - eye[2]);
                    (dx * dx + dy * dy + dz * dz).sqrt()
                }
            };
            (d * inv_band).floor() as i32
        };
        const MIP2_PX_THRESHOLD: f64 = 3.8;
        let is_mip2_far = |min: [f32; 3], max: [f32; 3]| -> bool {
            if !proj_scale.is_finite() {
                return false;
            }
            if ortho_to_cam.is_some() {
                return proj_scale <= MIP2_PX_THRESHOLD;
            }
            let d = dist_to_aabb(eye, min, max);
            d > 1.5 && proj_scale <= MIP2_PX_THRESHOLD * (d - 1.5)
        };
        // Whether ANY part of the AABB could be far enough for mip >= 2.
        let any_mip2_far = |min: [f32; 3], max: [f32; 3]| -> bool {
            if !proj_scale.is_finite() {
                return false;
            }
            if ortho_to_cam.is_some() {
                return proj_scale <= MIP2_PX_THRESHOLD;
            }
            let dx = (eye[0] - min[0] as f64)
                .abs()
                .max((eye[0] - max[0] as f64).abs());
            let dy = (eye[1] - min[1] as f64)
                .abs()
                .max((eye[1] - max[1] as f64).abs());
            let dz = (eye[2] - min[2] as f64)
                .abs()
                .max((eye[2] - max[2] as f64).abs());
            let d_max = (dx * dx + dy * dy + dz * dz).sqrt();
            d_max > 1.5 && proj_scale <= MIP2_PX_THRESHOLD * (d_max - 1.5)
        };
        for at in &self.tiles {
            let geom = &self.geometry[at];
            if geom.solid_count == 0 && geom.cutout_count == 0 {
                continue;
            }
            let vis = frustum.classify_aabb(geom.unit_bounds[0], geom.unit_bounds[1]);
            if vis == Visibility::Outside {
                continue;
            }
            let tile_band = band_of(geom.unit_bounds[0], geom.unit_bounds[1]);
            // On TBDR GPUs with hardware HSR (Apple Silicon), non-discard opaque
            // passes gain nothing from distance banding, so band 0 lets adjacent
            // tiles merge into single draw calls. Cutout passes with `discard`
            // keep front-to-back banding for Early-Z.
            let solid_band = if solid_hsr { 0 } else { tile_band };
            let mut dir_vis = [0u8; 6];
            for (d, dv) in dir_vis.iter_mut().enumerate() {
                *dv = dir_vis_aabb(d, geom.unit_bounds[0], geom.unit_bounds[1], eye, ortho_to_cam);
            }
            let tile_can_promote =
                geom.cutout_count > 0 && any_mip2_far(geom.unit_bounds[0], geom.unit_bounds[1]);
            let tile_far =
                tile_can_promote && is_mip2_far(geom.unit_bounds[0], geom.unit_bounds[1]);
            let tile_all_far = tile_far && geom.all_cutout_mip2_opaque;
            let uniform_cutout = !tile_can_promote || tile_all_far;
            // Whole-tile fast paths run independently for solid vs cutout so one
            // non-mip2-opaque cutout block never shatters the tile's solid draws.
            // Keep per-section culling on frustum-intersecting tiles (saving
            // 2x vertex/tiler load on M3), while merging `dv == 1` tiles inside
            // the frustum when small enough that hardware backface culling beats
            // splitting into 16 draws.
            let mut solid_per_sec_mask = 0u8;
            let mut cutout_per_sec_mask = 0u8;
            for (d, &dv) in dir_vis.iter().enumerate() {
                if dv == 0 {
                    continue;
                }
                if geom.solid_count > 0 {
                    if geom.unit_contiguous && vis == Visibility::Inside {
                        if let Some(&(b, first, n)) = self.solid_unit[d].ranges.get(at) {
                            if n > 0 {
                                if dv == 2 || n <= 2048 {
                                    scratch.raw_solid[d].push((solid_band, b, first, n));
                                } else {
                                    solid_per_sec_mask |= 1u8 << d;
                                }
                            }
                        }
                    } else {
                        solid_per_sec_mask |= 1u8 << d;
                    }
                }
                if geom.cutout_count > 0 {
                    if geom.unit_contiguous
                        && vis == Visibility::Inside
                        && uniform_cutout
                        && (dv == 2 || tile_all_far)
                    {
                        if tile_all_far {
                            if let Some(&(b, first, n)) = self.cutout_unit[d].ranges.get(at) {
                                if n > 0 {
                                    if dv == 2 || n <= 2048 {
                                        scratch.raw_sfc[d].push((solid_band, b, first, n));
                                    } else {
                                        cutout_per_sec_mask |= 1u8 << d;
                                    }
                                }
                            }
                        } else {
                            if let Some(&(b, first, n)) = self.cutout_unit[d].ranges.get(at) {
                                if n > 0 {
                                    scratch.raw_cutout[d].push((tile_band, b, first, n));
                                }
                            }
                            if !tile_far {
                                if let Some(&(b, first, n)) =
                                    self.cutout_inner_unit[d].ranges.get(at)
                                {
                                    if n > 0 {
                                        scratch.raw_cutout_inner[d]
                                            .push((tile_band, b, first, n));
                                    }
                                }
                            }
                        }
                    } else {
                        cutout_per_sec_mask |= 1u8 << d;
                    }
                }
            }
            let any_per_sec = solid_per_sec_mask | cutout_per_sec_mask;
            if any_per_sec == 0 {
                continue;
            }
            for (sec, live) in geom.sections.iter().zip(geom.section_data.iter()) {
                if vis == Visibility::Intersect
                    && !frustum.intersects_aabb(sec.aabb_min, sec.aabb_max)
                {
                    continue;
                }
                let sec_far =
                    tile_far || (tile_can_promote && is_mip2_far(sec.aabb_min, sec.aabb_max));
                for d in 0..6 {
                    if (any_per_sec >> d) & 1 == 0 {
                        continue;
                    }
                    if dir_vis[d] == 1
                        && dir_vis_aabb(d, sec.aabb_min, sec.aabb_max, eye, ortho_to_cam) == 0
                    {
                        continue;
                    }
                    if (solid_per_sec_mask >> d) & 1 != 0 {
                        let s = live.solid[d];
                        if s.len > 0 {
                            scratch.raw_solid[d].push((solid_band, s.buf, s.off, s.len));
                        }
                    }
                    if (cutout_per_sec_mask >> d) & 1 != 0 {
                        let c = live.cutout[d];
                        if c.len > 0 {
                            if sec_far && sec.cutout_mip2_opaque {
                                scratch.raw_sfc[d].push((solid_band, c.buf, c.off, c.len));
                            } else {
                                scratch.raw_cutout[d].push((tile_band, c.buf, c.off, c.len));
                            }
                        }
                        if !sec_far {
                            let ci = live.cutout_inner[d];
                            if ci.len > 0 {
                                scratch.raw_cutout_inner[d]
                                    .push((tile_band, ci.buf, ci.off, ci.len));
                            }
                        }
                    }
                }
            }
        }
        for d in 0..6 {
            merge_unit_runs(&mut scratch.raw_solid[d], &mut scratch.solid_runs[d]);
            merge_unit_runs(
                &mut scratch.raw_sfc[d],
                &mut scratch.solid_from_cutout_runs[d],
            );
            merge_unit_runs(&mut scratch.raw_cutout[d], &mut scratch.cutout_runs[d]);
            merge_unit_runs(
                &mut scratch.raw_cutout_inner[d],
                &mut scratch.cutout_inner_runs[d],
            );
        }
    }

    pub fn unit_draws<'a>(&'a self, scratch: &'a CullScratch) -> UnitDraws<'a> {
        UnitDraws {
            sections: &self.sections.buffer,
            sections_version: self.sections.version,
            solid: std::array::from_fn(|d| &self.solid_unit[d].batches),
            solid_runs: std::array::from_fn(|d| scratch.solid_runs[d].as_slice()),
            solid_from_cutout_runs: std::array::from_fn(|d| {
                scratch.solid_from_cutout_runs[d].as_slice()
            }),
            cutout: std::array::from_fn(|d| &self.cutout_unit[d].batches),
            cutout_runs: std::array::from_fn(|d| scratch.cutout_runs[d].as_slice()),
            cutout_inner: std::array::from_fn(|d| &self.cutout_inner_unit[d].batches),
            cutout_inner_runs: std::array::from_fn(|d| scratch.cutout_inner_runs[d].as_slice()),
        }
    }

    // Each tile's digest, in tile order.
    pub fn digests(&self) -> Vec<((i32, i32), u64)> {
        self.tiles
            .iter()
            .map(|t| (*t, self.geometry[t].digest))
            .collect()
    }
}

#[inline]
pub fn proj_scale(proj: &crate::camera::Mat4, size: [u32; 2]) -> f64 {
    (proj[0].abs() * size[0] as f64).max(proj[5].abs() * size[1] as f64) * 0.5
}

#[inline]
fn dist_to_aabb(p: [f64; 3], min: [f32; 3], max: [f32; 3]) -> f64 {
    let dx = (min[0] as f64 - p[0]).max(0.0).max(p[0] - max[0] as f64);
    let dy = (min[1] as f64 - p[1]).max(0.0).max(p[1] - max[1] as f64);
    let dz = (min[2] as f64 - p[2]).max(0.0).max(p[2] - max[2] as f64);
    (dx * dx + dy * dy + dz * dz).sqrt()
}

// Normal-cone visibility of cardinal direction `dir` (-Y,+Y,-Z,+Z,-X,+X) over an
// AABB: 0 = strictly back-facing (cull), 2 = uniformly front-facing, 1 = split.
#[inline]
fn dir_vis_aabb(
    dir: usize,
    min: [f32; 3],
    max: [f32; 3],
    eye: [f64; 3],
    ortho_to_cam: Option<[f64; 3]>,
) -> u8 {
    if let Some(tc) = ortho_to_cam {
        let visible = match dir {
            0 => tc[1] < -1e-6,
            1 => tc[1] > 1e-6,
            2 => tc[2] < -1e-6,
            3 => tc[2] > 1e-6,
            4 => tc[0] < -1e-6,
            _ => tc[0] > 1e-6,
        };
        return if visible { 2 } else { 0 };
    }
    match dir {
        0 => {
            if eye[1] >= max[1] as f64 {
                0
            } else if eye[1] < min[1] as f64 {
                2
            } else {
                1
            }
        }
        1 => {
            if eye[1] <= min[1] as f64 {
                0
            } else if eye[1] > max[1] as f64 {
                2
            } else {
                1
            }
        }
        2 => {
            if eye[2] >= max[2] as f64 {
                0
            } else if eye[2] < min[2] as f64 {
                2
            } else {
                1
            }
        }
        3 => {
            if eye[2] <= min[2] as f64 {
                0
            } else if eye[2] > max[2] as f64 {
                2
            } else {
                1
            }
        }
        4 => {
            if eye[0] >= max[0] as f64 {
                0
            } else if eye[0] < min[0] as f64 {
                2
            } else {
                1
            }
        }
        _ => {
            if eye[0] <= min[0] as f64 {
                0
            } else if eye[0] > max[0] as f64 {
                2
            } else {
                1
            }
        }
    }
}

// A scene's translucent block quads on the GPU, section after section (in
// tile order, a tile's sections in their key's order), and what ordering
// them for a camera needs: each Minecraft section's place, each quad's
// centroid within its section as Minecraft takes it. A section's quads are
// in one buffer.
#[derive(Default)]
struct TranslucentCache {
    // Cached octree visit order for the camera's 16x16x16 Minecraft section.
    cam_section: Option<[i32; 3]>,
    drawn: Vec<usize>,
    // Cached last uploaded order: when eye and visible section list match,
    // `self.order[last_slot]` already holds the exact indices.
    last_eye: Option<[f64; 3]>,
    last_slot: usize,
    last_visible: Vec<usize>,
    last_runs: Vec<(usize, u32, u32)>,
    // Reusable scratch buffers to avoid per-frame allocations.
    visible_scratch: Vec<usize>,
    order_scratch: Vec<u32>,
    keys_scratch: Vec<u64>,
}

const ORDER_RING: usize = 3;

pub struct Translucent {
    pub batches: Batches,
    order: [wgpu::Buffer; ORDER_RING],
    ordered_groups: [Mutex<Vec<Option<wgpu::BindGroup>>>; ORDER_RING],
    cache: Mutex<TranslucentCache>,
    sections: Vec<Section>,
    // Fast lookup from (tile, Minecraft section) -> index into `sections`.
    index: HashMap<((i32, i32), [i32; 3]), usize>,
    pool: PoolAlloc,
    // The page's height offset (its heights are Minecraft's less it), and
    // the overworld's height (the octree's).
    y_offset: i32,
    level: crate::assets::Level,
}

struct Section {
    // Its position (Minecraft's section coordinates) and its tile.
    at: [i32; 3],
    tile: (i32, i32),
    slot: GpuSlot,
    // By quad in this section: (v0 + v2) / 2 relative to its section's
    // origin, in f32 (MeshData.unpackQuadCentroids).
    centroids: Vec<[f32; 3]>,
}

// Minecraft's default render distance in chunks (Options.renderDistance).
const RENDER_DISTANCE: i32 = 12;

impl Translucent {
    pub fn empty(gpu: &Gpu, y_offset: i32, level: crate::assets::Level) -> Translucent {
        let order = std::array::from_fn(|_| {
            gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("translucent order"),
                size: 4,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        Translucent {
            batches: Batches::new(Vec::new(), 0),
            order,
            ordered_groups: std::array::from_fn(|_| Mutex::new(Vec::new())),
            cache: Mutex::new(TranslucentCache::default()),
            sections: Vec::new(),
            index: HashMap::new(),
            pool: PoolAlloc::default(),
            y_offset,
            level,
        }
    }

    pub fn new(
        gpu: &Gpu,
        tiles: &[(i32, i32)],
        geometry: &HashMap<(i32, i32), TileGeom>,
        y_offset: i32,
        level: crate::assets::Level,
    ) -> Result<Option<Translucent>, DeviceError> {
        let per_buffer = Batches::per_buffer(gpu) as u32;
        let mut quads: Vec<Instance> = Vec::new();
        let mut sections: Vec<Section> = Vec::new();
        let mut index: HashMap<((i32, i32), [i32; 3]), usize> = HashMap::new();
        // Each buffer's count of quads.
        let mut counts: Vec<u32> = vec![0];
        // Each tile's blended quads by section, and in a section in the
        // order Minecraft meshes its blocks (a block's quads in the order
        // meshed): the order of its buffer, which the stable sort keeps for
        // quads equally far; with their centroids. Tiles in parallel.
        use rayon::prelude::*;
        let per_tile: Vec<(Vec<(crate::scene::BlendedKey, Instance)>, Vec<[f32; 3]>)> = tiles
            .par_iter()
            .map(|at| {
                let geom = &geometry[at];
                let mut sorted: Vec<(crate::scene::BlendedKey, Instance)> = geom
                    .section_data
                    .iter()
                    .flat_map(|s| s.blended.iter().copied())
                    .collect();
                sorted.sort_by_key(|q| q.0);
                let centroids = sorted
                    .iter()
                    .map(|(key, q)| {
                        // The section's origin at the page's heights.
                        let origin = [key.0[0] * 16, key.0[1] * 16 - y_offset, key.0[2] * 16]
                            .map(|v| v as f32);
                        let local = |c: usize| [0, 1, 2].map(|k| q.corners[c][k] - origin[k]);
                        let (v0, v2) = (local(0), local(2));
                        [0, 1, 2].map(|k| (v0[k] + v2[k]) / 2.0)
                    })
                    .collect();
                (sorted, centroids)
            })
            .collect();
        for (at, (sorted, tile_centroids)) in tiles.iter().zip(per_tile) {
            let mut done = 0;
            for group in sorted.chunk_by(|a, b| a.0 .0 == b.0 .0) {
                let key = group[0].0 .0;
                let n = group.len() as u32;
                if counts.last().unwrap() + n > per_buffer && *counts.last().unwrap() > 0 {
                    counts.push(0);
                }
                let buffer = counts.len() - 1;
                let first = counts[buffer];
                let sec_idx = sections.len();
                sections.push(Section {
                    at: key,
                    tile: *at,
                    slot: GpuSlot {
                        buf: buffer,
                        off: first,
                        len: n,
                        cap: n,
                        pooled: false,
                    },
                    centroids: tile_centroids[done..done + group.len()].to_vec(),
                });
                index.insert((*at, key), sec_idx);
                counts[buffer] += n;
                quads.extend(group.iter().map(|q| q.1));
                done += group.len();
            }
        }
        if quads.is_empty() {
            return Ok(None);
        }
        let mut buffers = Vec::new();
        let mut bytes = 0;
        let mut at = 0;
        for &n in &counts {
            let part = &quads[at..at + n as usize];
            let size = (part.len() * INSTANCE_BYTES) as u64;
            let buffer = crate::gpu::quads_buffer(gpu, size, "translucent", &mut |write| {
                write(0, bytemuck::cast_slice(part));
            });
            bytes += size;
            buffers.push((buffer, n));
            at += n as usize;
            // Its staging freed before the next is written (direct unified
            // memory buffers use no staging copy; the last is waited for with
            // the scene's other uploads).
            if !gpu.direct {
                gpu.queue.submit([]);
                if at < quads.len() {
                    gpu.wait()?;
                }
            }
        }
        let order = std::array::from_fn(|_| {
            gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("translucent order"),
                size: (quads.len() * 4) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        Ok(Some(Translucent {
            batches: Batches::new(buffers, bytes),
            order,
            ordered_groups: std::array::from_fn(|_| Mutex::new(Vec::new())),
            cache: Mutex::new(TranslucentCache::default()),
            sections,
            index,
            pool: PoolAlloc::default(),
            y_offset,
            level,
        }))
    }

    fn ensure_order(&mut self, gpu: &Gpu) {
        let total_quads: usize = self.sections.iter().map(|s| s.slot.len as usize).sum();
        let needed = ((total_quads * 4) as u64).max(4);
        if self.order[0].size() < needed {
            let cap = (needed + needed / 2).div_ceil(4) * 4;
            for i in 0..ORDER_RING {
                self.order[i] = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("translucent order"),
                    size: cap,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.ordered_groups[i].lock().unwrap().clear();
            }
            self.cache.lock().unwrap().last_eye = None;
        }
    }

    fn alloc_slot(&mut self, gpu: &Gpu, need: u32) -> GpuSlot {
        let max_per_buffer = Batches::per_buffer(gpu) as u32;
        let batches = &mut self.batches;
        self.pool.alloc(need, 4_096, 65_536, max_per_buffer, |cap| {
            let size = cap as u64 * INSTANCE_BYTES as u64;
            let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("translucent pool"),
                size,
                usage: crate::gpu::quads_usage(gpu),
                mapped_at_creation: false,
            });
            let b = batches.buffers.len();
            batches.buffers.push((buffer, cap));
            batches.bytes += size;
            b
        })
    }

    fn remove_section_at(&mut self, idx: usize) {
        let removed = self.sections.swap_remove(idx);
        self.index.remove(&(removed.tile, removed.at));
        if idx < self.sections.len() {
            let moved = &self.sections[idx];
            self.index.insert((moved.tile, moved.at), idx);
        }
        self.pool.free_slot(removed.slot);
        let mut cache = self.cache.lock().unwrap();
        cache.cam_section = None;
        cache.last_eye = None;
    }

    // Prepares one `(tile, mc_at)` translucent section update (in place when
    // it fits, else from the shared pool), returning `(buf_idx, byte_offset,
    // instances)` to be flushed in the caller's batched write pass.
    pub fn prepare_section(
        &mut self,
        gpu: &Gpu,
        tile: (i32, i32),
        mc_at: [i32; 3],
        blended: &[(crate::scene::BlendedKey, Instance)],
    ) -> Option<(usize, u64, Vec<Instance>)> {
        if blended.is_empty() {
            if let Some(&idx) = self.index.get(&(tile, mc_at)) {
                self.remove_section_at(idx);
            }
            return None;
        }
        let mut by_key: Vec<usize> = (0..blended.len()).collect();
        by_key.sort_by_key(|&i| blended[i].0);
        let origin = [mc_at[0] * 16, mc_at[1] * 16 - self.y_offset, mc_at[2] * 16].map(|v| v as f32);
        let mut instances = Vec::with_capacity(by_key.len());
        let mut centroids = Vec::with_capacity(by_key.len());
        for &i in &by_key {
            let q = blended[i].1;
            let local = |c: usize| [0, 1, 2].map(|k| q.corners[c][k] - origin[k]);
            let (v0, v2) = (local(0), local(2));
            centroids.push([0, 1, 2].map(|k| (v0[k] + v2[k]) / 2.0));
            instances.push(q);
        }
        let n = instances.len() as u32;
        if let Some(&idx) = self.index.get(&(tile, mc_at)) {
            let old_slot = self.sections[idx].slot;
            if n <= old_slot.cap {
                let sec = &mut self.sections[idx];
                let same_layout = sec.slot.len == n && sec.centroids == centroids;
                sec.slot.len = n;
                if !same_layout {
                    sec.centroids = centroids;
                    self.cache.lock().unwrap().last_eye = None;
                }
                return Some((
                    old_slot.buf,
                    old_slot.off as u64 * INSTANCE_BYTES as u64,
                    instances,
                ));
            }
            self.pool.free_slot(old_slot);
            let new_slot = self.alloc_slot(gpu, n);
            let sec = &mut self.sections[idx];
            sec.slot = new_slot;
            sec.centroids = centroids;
            self.cache.lock().unwrap().last_eye = None;
            self.ensure_order(gpu);
            return Some((
                new_slot.buf,
                new_slot.off as u64 * INSTANCE_BYTES as u64,
                instances,
            ));
        }
        let slot = self.alloc_slot(gpu, n);
        let idx = self.sections.len();
        self.sections.push(Section {
            at: mc_at,
            tile,
            slot,
            centroids,
        });
        self.index.insert((tile, mc_at), idx);
        {
            let mut cache = self.cache.lock().unwrap();
            cache.cam_section = None;
            cache.last_eye = None;
        }
        self.ensure_order(gpu);
        Some((
            slot.buf,
            slot.off as u64 * INSTANCE_BYTES as u64,
            instances,
        ))
    }

    // Prepares all translucent sections of one tile (none for a removed tile),
    // returning pending `(buf_idx, byte_offset, instances)` writes.
    pub fn prepare_tile(
        &mut self,
        gpu: &Gpu,
        at: (i32, i32),
        blended: &[(crate::scene::BlendedKey, Instance)],
    ) -> Vec<(usize, u64, Vec<Instance>)> {
        if blended.is_empty() {
            let mut i = 0;
            while i < self.sections.len() {
                if self.sections[i].tile == at {
                    self.remove_section_at(i);
                } else {
                    i += 1;
                }
            }
            return Vec::new();
        }
        let mut by_sec: HashMap<[i32; 3], Vec<(crate::scene::BlendedKey, Instance)>> =
            HashMap::new();
        for &item in blended {
            by_sec.entry(item.0 .0).or_default().push(item);
        }
        let mut i = 0;
        while i < self.sections.len() {
            if self.sections[i].tile == at && !by_sec.contains_key(&self.sections[i].at) {
                self.remove_section_at(i);
            } else {
                i += 1;
            }
        }
        let mut writes = Vec::with_capacity(by_sec.len());
        for (mc_at, quads) in by_sec {
            if let Some(w) = self.prepare_section(gpu, at, mc_at, &quads) {
                writes.push(w);
            }
        }
        writes
    }

    pub fn bytes(&self) -> u64 {
        self.gpu_bytes() + self.cpu_bytes()
    }

    // Its quads and their order on the GPU.
    pub fn gpu_bytes(&self) -> u64 {
        self.batches.bytes + self.order.iter().map(wgpu::Buffer::size).sum::<u64>()
    }

    // Its sections and centroids on the CPU.
    pub fn cpu_bytes(&self) -> u64 {
        let centroids_bytes: usize = self
            .sections
            .iter()
            .map(|s| s.centroids.capacity() * 12)
            .sum();
        (centroids_bytes
            + self.sections.capacity() * std::mem::size_of::<Section>()
            + self.index.capacity() * std::mem::size_of::<(((i32, i32), [i32; 3]), usize)>()
            + self.pool.cpu_bytes()) as u64
    }

    // The quads as Minecraft draws them for a camera at `eye` (the page's
    // coordinates): its translucent layer draws the visible sections in the
    // reverse of the order its octree visits them (ChunkSectionsToRender:
    // the translucent layer's draws reversed; LevelRenderer's visibleSections
    // from SectionOcclusionGraph.addSectionsInFrustum, Octree.visitNodes),
    // each section whole, its quads sorted by VertexSorting.byDistance from
    // the camera relative to the section's origin in f32
    // (RenderSection.createVertexSorting): farthest first by the squared
    // distance to each quad's centroid, a stable sort. Written into `order`.
    pub fn ordered(&self, gpu: &Gpu, eye: [f64; 3]) -> Ordered<'_> {
        self.ordered_in_frustum(gpu, eye, None)
    }

    // Like `ordered`, optionally frustum-culling 16^3 sections (padded by 1
    // block on all sides so protruding models are never clipped), caching
    // octree visits per camera section and reusing the GPU order buffer when
    // `(eye, visible_sections)` is unchanged (e.g. rotating in place or idle
    // overlay updates).
    pub fn ordered_in_frustum(
        &self,
        gpu: &Gpu,
        eye: [f64; 3],
        frustum: Option<&crate::camera::Frustum>,
    ) -> Ordered<'_> {
        self.ordered_in_frustum_slot(gpu, eye, frustum, 0)
    }

    pub fn ordered_in_frustum_slot(
        &self,
        gpu: &Gpu,
        eye: [f64; 3],
        frustum: Option<&crate::camera::Frustum>,
        slot: usize,
    ) -> Ordered<'_> {
        use rayon::prelude::*;
        let camera = [eye[0], eye[1] + self.y_offset as f64, eye[2]];
        let cam_section = camera.map(|v| (v.floor() as i32).div_euclid(16));
        let mut cache = self.cache.lock().unwrap();
        if cache.cam_section != Some(cam_section) {
            let section_coords: Vec<[i32; 3]> = self.sections.iter().map(|s| s.at).collect();
            let visits = octree_visits(&section_coords, camera, self.level);
            let mut drawn: Vec<usize> = (0..self.sections.len()).collect();
            drawn.sort_unstable_by(|&a, &b| visits[b].cmp(&visits[a]));
            cache.cam_section = Some(cam_section);
            cache.drawn = drawn;
        }
        {
            let TranslucentCache {
                drawn,
                visible_scratch,
                ..
            } = &mut *cache;
            visible_scratch.clear();
            match frustum {
                Some(f) => {
                    for &i in drawn.iter() {
                        let s = &self.sections[i];
                        let min = [
                            (s.at[0] * 16) as f32 - 1.0,
                            (s.at[1] * 16 - self.y_offset) as f32 - 1.0,
                            (s.at[2] * 16) as f32 - 1.0,
                        ];
                        let max = [min[0] + 18.0, min[1] + 18.0, min[2] + 18.0];
                        if f.intersects_aabb(min, max) {
                            visible_scratch.push(i);
                        }
                    }
                }
                None => visible_scratch.extend_from_slice(drawn),
            }
        }
        let slot = slot % ORDER_RING;
        if cache.visible_scratch.is_empty() {
            return Ordered {
                batches: &self.batches,
                order: &self.order[slot],
                groups: &self.ordered_groups[slot],
                runs: Vec::new(),
            };
        }
        if cache.last_eye == Some(eye) && cache.last_visible == cache.visible_scratch {
            let s = cache.last_slot;
            return Ordered {
                batches: &self.batches,
                order: &self.order[s],
                groups: &self.ordered_groups[s],
                runs: cache.last_runs.clone(),
            };
        }
        let total_quads: usize = cache
            .visible_scratch
            .iter()
            .map(|&i| self.sections[i].slot.len as usize)
            .sum();
        let mut runs: Vec<(usize, u32, u32)> = Vec::new();
        let TranslucentCache {
            visible_scratch,
            order_scratch,
            keys_scratch,
            ..
        } = &mut *cache;
        order_scratch.resize(total_quads, 0);
        keys_scratch.resize(total_quads, 0);
        let mut order_rest = &mut order_scratch[..total_quads];
        let mut keys_rest = &mut keys_scratch[..total_quads];
        let mut tasks: Vec<(&Section, &mut [u64], &mut [u32])> =
            Vec::with_capacity(visible_scratch.len());
        let mut cursor = 0u32;
        for &i in visible_scratch.iter() {
            let s = &self.sections[i];
            let n = s.slot.len as usize;
            let (order_slice, o_rem) = order_rest.split_at_mut(n);
            order_rest = o_rem;
            let (keys_slice, k_rem) = keys_rest.split_at_mut(n);
            keys_rest = k_rem;
            if n == 1 {
                order_slice[0] = s.slot.off;
            } else {
                tasks.push((s, keys_slice, order_slice));
            }
            match runs.last_mut() {
                Some((buffer, _, count)) if *buffer == s.slot.buf => *count += s.slot.len,
                _ => runs.push((s.slot.buf, cursor, s.slot.len)),
            }
            cursor += s.slot.len;
        }
        let sort_section = |(s, keys, out): (&Section, &mut [u64], &mut [u32])| {
            let origin = [s.at[0] * 16, s.at[1] * 16, s.at[2] * 16];
            let local = [0, 1, 2].map(|k| (camera[k] - origin[k] as f64) as f32);
            sort_quads_into_slice(local, &s.centroids, s.slot.off, keys, out);
        };
        if total_quads <= 4096 {
            tasks.into_iter().for_each(sort_section);
        } else {
            tasks.into_par_iter().for_each(sort_section);
        }
        gpu.queue.write_buffer(
            &self.order[slot],
            0,
            bytemuck::cast_slice(&order_scratch[..total_quads]),
        );
        let c = &mut *cache;
        c.last_eye = Some(eye);
        c.last_slot = slot;
        std::mem::swap(&mut c.last_visible, &mut c.visible_scratch);
        c.last_runs = runs.clone();
        Ordered {
            batches: &self.batches,
            order: &self.order[slot],
            groups: &self.ordered_groups[slot],
            runs,
        }
    }
}

// Bit-exact farthest-first stable sort of a section's quads using packed u64
// keys: `((!d2.to_bits() as u64) << 32) | (first + k as u32) as u64`.
// Because `d2 = dx*dx + dy*dy + dz*dz >= +0.0` (IEEE-754 sign bit 0), bitwise
// complement of `d2.to_bits()` strictly reverses `f32::total_cmp`, while the
// ascending low 32 bits break ties in exact buffer order with zero auxiliary
// merge memory.
#[inline]
fn sort_quads_into_slice(
    camera: [f32; 3],
    centroids: &[[f32; 3]],
    first: u32,
    keys: &mut [u64],
    out: &mut [u32],
) {
    let [cx, cy, cz] = camera;
    for (dst, (k, &[px, py, pz])) in keys.iter_mut().zip(centroids.iter().enumerate()) {
        let dx = cx - px;
        let dy = cy - py;
        let dz = cz - pz;
        let d2 = dx * dx + dy * dy + dz * dz;
        *dst = ((!d2.to_bits() as u64) << 32) | (first + k as u32) as u64;
    }
    keys.sort_unstable();
    for (dst, &key) in out.iter_mut().zip(keys.iter()) {
        *dst = key as u32;
    }
}

// A section's quads in the order Minecraft draws them for a camera at
// `camera` (relative to the section's origin, f32): VertexSorting.byDistance,
// the squared distance (Vector3f.distanceSquared) to each quad's centroid,
// farthest first (Floats.compare(d[b], d[a]) in IntArrays.mergeSort: a
// stable sort, ties in the buffer's order).
pub fn sort_quads(camera: [f32; 3], centroids: &[[f32; 3]]) -> Vec<u32> {
    let mut keys = vec![0u64; centroids.len()];
    let mut out = vec![0u32; centroids.len()];
    sort_quads_into_slice(camera, centroids, 0, &mut keys, &mut out);
    out
}

// Where Minecraft's octree of sections (Octree, built around the camera's
// section) visits each section: a key whose order is the visit order. The
// root is a cube of the smallest power of two of sections holding the
// render distance each way (at least the default, more where the world
// reaches farther: Minecraft draws no section beyond it), from the level's
// floor upwards where it spans the level's height; each branch splits at
// its centre and visits the child on the camera's side of each axis first,
// the axis the camera is farthest along deciding first
// (Octree$AxisSorting); a branch of 32 blocks holds sections.
pub fn octree_visits(
    sections: &[[i32; 3]],
    camera: [f64; 3],
    level: crate::assets::Level,
) -> Vec<u64> {
    let cam_section = camera.map(|v| (v.floor() as i32).div_euclid(16));
    let reach = sections
        .iter()
        .map(|s| {
            (s[0] - cam_section[0])
                .abs()
                .max((s[2] - cam_section[2]).abs())
        })
        .max()
        .unwrap_or(0);
    let distance = RENDER_DISTANCE.max(reach);
    let size = ((2 * distance + 1) as u32).next_power_of_two() as i32;
    let origin = cam_section.map(|v| v * 16);
    let centre_of_camera = origin.map(|v| v + 8);
    let reach_blocks = distance * 16;
    let min = [
        origin[0] - reach_blocks,
        if size >= level.height / 16 {
            level.min_y
        } else {
            origin[1] - reach_blocks
        },
        origin[2] - reach_blocks,
    ];
    sections
        .iter()
        .map(|s| {
            let block = s.map(|v| v * 16);
            let (mut lo, mut span) = (min, size * 16);
            let mut key = 0u64;
            while span > 16 {
                let centre = lo.map(|v| v + span / 2);
                let diff = [0, 1, 2].map(|k| centre_of_camera[k] - centre[k]);
                let shifts = axis_shifts(diff[0].abs(), diff[1].abs(), diff[2].abs());
                let below = [0, 1, 2].map(|k| block[k] - centre[k] < 0);
                let index: u64 = (0..3)
                    .filter(|&k| below[k] != (diff[k] < 0))
                    .map(|k| shifts[k])
                    .sum();
                key = key * 8 + index;
                lo = [0, 1, 2].map(|k| if below[k] { lo[k] } else { centre[k] });
                span /= 2;
            }
            key
        })
        .collect()
}

// Octree$AxisSorting.getAxisSorting: each axis's weight in a child's index.
fn axis_shifts(x: i32, y: i32, z: i32) -> [u64; 3] {
    if x > y && x > z {
        if y > z {
            [4, 2, 1]
        } else {
            [4, 1, 2]
        }
    } else if y > x && y > z {
        if x > z {
            [2, 4, 1]
        } else {
            [1, 4, 2]
        }
    } else if x > y {
        [2, 1, 4]
    } else {
        [1, 2, 4]
    }
}

pub fn tile_geom(out: &mut crate::scene::TileOut, names: &[String]) -> TileGeom {
    let solid_count = out.solid_quads.iter().map(Vec::len).sum();
    let cutout_count = out.cutout_quads.iter().map(Vec::len).sum::<usize>()
        + out.cutout_inner_quads.iter().map(Vec::len).sum::<usize>();
    let has_cutout_inner = out
        .sections
        .iter()
        .any(|s| s.cutout_inner_len.iter().any(|&n| n > 0));
    let all_cutout_mip2_opaque = out.sections.iter().all(|s| s.cutout_mip2_opaque);
    let sections = std::mem::take(&mut out.sections);
    let mut section_heights = std::mem::take(&mut out.section_heights);
    let section_hashes = std::mem::take(&mut out.section_hashes);
    let blocks_all = std::mem::take(&mut out.blocks);
    let blended_all = std::mem::take(&mut out.blended);
    let missing_all = std::mem::take(&mut out.missing);
    let mut section_data = Vec::with_capacity(sections.len());
    for (idx, s) in sections.iter().enumerate() {
        let bo = s.opaque_off as usize;
        let bl = s.opaque_len as usize;
        let to = s.blended_off as usize;
        let tl = s.blended_len as usize;
        let mo = s.missing_off as usize;
        let ml = s.missing_len as usize;
        let missing = missing_all[mo..mo + ml]
            .iter()
            .map(|&m| {
                names
                    .get(m as usize)
                    .cloned()
                    .unwrap_or_else(|| format!("material {m}"))
            })
            .collect();
        let heights = section_heights
            .get_mut(idx)
            .map(std::mem::take)
            .unwrap_or_default();
        let hashes = section_hashes.get(idx).copied().unwrap_or_default();
        section_data.push(SectionLive {
            sec_id: 0,
            solid: [GpuSlot::default(); 6],
            cutout: [GpuSlot::default(); 6],
            cutout_inner: [GpuSlot::default(); 6],
            opaque: GpuSlot::default(),
            blocks: blocks_all[bo..bo + bl].to_vec(),
            blended: blended_all[to..to + tl].to_vec(),
            missing,
            heights,
            hashes,
        });
    }
    TileGeom {
        solid_count,
        cutout_count,
        opaque_count: out.opaque.len(),
        has_cutout_inner,
        all_cutout_mip2_opaque,
        sections,
        section_data,
        unit_contiguous: false,
        opaque_contiguous: false,
        unit_bounds: out.unit_bounds,
        digest: out.digest,
        opaque_bounds: out.opaque_bounds,
        heights: std::mem::take(&mut out.heights),
    }
}

fn populate_tile_slots(
    geometry: &mut HashMap<(i32, i32), TileGeom>,
    solid_unit: &[UnitArena; 6],
    cutout_unit: &[UnitArena; 6],
    cutout_inner_unit: &[UnitArena; 6],
    arena: &Arena,
) {
    for (&at, geom) in geometry.iter_mut() {
        let solid_base: [Option<(usize, u32)>; 6] =
            std::array::from_fn(|d| solid_unit[d].ranges.get(&at).map(|&(b, f, _)| (b, f)));
        let cutout_base: [Option<(usize, u32)>; 6] =
            std::array::from_fn(|d| cutout_unit[d].ranges.get(&at).map(|&(b, f, _)| (b, f)));
        let cutout_inner_base: [Option<(usize, u32)>; 6] = std::array::from_fn(|d| {
            cutout_inner_unit[d]
                .ranges
                .get(&at)
                .map(|&(b, f, _)| (b, f))
        });
        let opaque_base = arena.ranges.get(&at).map(|&(b, f, _)| (b, f));
        for (sec, live) in geom.sections.iter().zip(geom.section_data.iter_mut()) {
            for d in 0..6 {
                if sec.solid_len[d] > 0 {
                    let (b, f) = solid_base[d].expect("solid tile range");
                    live.solid[d] = GpuSlot {
                        buf: b,
                        off: f + sec.solid_off[d],
                        len: sec.solid_len[d],
                        cap: sec.solid_len[d],
                        pooled: false,
                    };
                }
                if sec.cutout_len[d] > 0 {
                    let (b, f) = cutout_base[d].expect("cutout tile range");
                    live.cutout[d] = GpuSlot {
                        buf: b,
                        off: f + sec.cutout_off[d],
                        len: sec.cutout_len[d],
                        cap: sec.cutout_len[d],
                        pooled: false,
                    };
                }
                if sec.cutout_inner_len[d] > 0 {
                    let (b, f) = cutout_inner_base[d].expect("cutout_inner tile range");
                    live.cutout_inner[d] = GpuSlot {
                        buf: b,
                        off: f + sec.cutout_inner_off[d],
                        len: sec.cutout_inner_len[d],
                        cap: sec.cutout_inner_len[d],
                        pooled: false,
                    };
                }
            }
            if sec.opaque_len > 0 {
                let (b, f) = opaque_base.expect("opaque tile range");
                live.opaque = GpuSlot {
                    buf: b,
                    off: f + sec.opaque_off,
                    len: sec.opaque_len,
                    cap: sec.opaque_len,
                    pooled: false,
                };
            }
        }
        geom.unit_contiguous = true;
        geom.opaque_contiguous = true;
    }
}

// Every tile's compact unit-grid quads for one cardinal direction in bounded
// buffers of UnitQuads + NightLights.
pub struct UnitArena {
    pub batches: UnitBatches,
    // By tile: (buffer, first_quad, count) for contiguous whole-tile draws.
    pub ranges: HashMap<(i32, i32), (usize, u32, u32)>,
    pub pool: PoolAlloc,
}

impl UnitArena {
    pub fn empty() -> UnitArena {
        UnitArena {
            batches: UnitBatches::new(Vec::new(), 0),
            ranges: HashMap::new(),
            pool: PoolAlloc::default(),
        }
    }

    pub fn bytes(&self) -> u64 {
        self.batches.bytes
    }

    pub fn free_slot(&mut self, slot: GpuSlot) {
        self.pool.free_slot(slot);
    }

    // Reserves or reuses a GPU slot for `n` quads without writing yet; returns
    // `(new_slot, same_place)` where `same_place` is true when `(buf, off, len)`
    // are unchanged (so unchanged quad or light substreams can be skipped).
    pub fn reserve_slot(&mut self, gpu: &Gpu, slot: GpuSlot, n: u32) -> (GpuSlot, bool) {
        if n == 0 {
            let same = slot.len == 0;
            if slot.pooled {
                self.pool.free_slot(slot);
                return (GpuSlot::default(), same);
            }
            return (GpuSlot { len: 0, ..slot }, same);
        }
        if n <= slot.cap {
            let same = slot.len == n;
            return (GpuSlot { len: n, ..slot }, same);
        }
        self.pool.free_slot(slot);
        let max_per_buffer = UnitBatches::per_buffer(gpu) as u32;
        let batches = &mut self.batches;
        let usage = crate::gpu::quads_usage(gpu);
        let new_slot = self.pool.alloc(n, 16_384, 262_144, max_per_buffer, |cap| {
            let qsize = cap as u64 * UNIT_QUAD_BYTES as u64;
            let lsize = cap as u64 * NIGHT_LIGHT_BYTES as u64;
            let qbuf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("unit pool quads"),
                size: qsize,
                usage,
                mapped_at_creation: false,
            });
            let lbuf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("unit pool lights"),
                size: lsize,
                usage,
                mapped_at_creation: false,
            });
            let b = batches.buffers.len();
            batches.buffers.push((qbuf, lbuf, cap));
            batches.bytes += qsize + lsize;
            b
        });
        (new_slot, false)
    }
}

enum UnitPart {
    Meshed(Vec<UnitQuad>, Vec<NightLight>),
    Kept(usize, u32, u32),
    KeptRuns(Vec<(usize, u32, u32)>, u32),
}

impl UnitPart {
    fn count(&self) -> u32 {
        match self {
            UnitPart::Meshed(v, _) => v.len() as u32,
            UnitPart::Kept(_, _, n) | UnitPart::KeptRuns(_, n) => *n,
        }
    }
}

type UnitEditOf = (UnitArena, Vec<usize>);

struct UnitArenaBuilder<'a> {
    gpu: &'a Gpu,
    per_buffer: u32,
    pending: Vec<((i32, i32), UnitPart)>,
    count: u32,
    buffers: Vec<(wgpu::Buffer, wgpu::Buffer, u32)>,
    ranges: HashMap<(i32, i32), (usize, u32, u32)>,
    old: Vec<Option<(wgpu::Buffer, wgpu::Buffer)>>,
    old_last: Vec<usize>,
    pushed: usize,
}

impl<'a> UnitArenaBuilder<'a> {
    fn new(gpu: &'a Gpu, old: Option<UnitEditOf>) -> UnitArenaBuilder<'a> {
        let (old, old_last) = match old {
            None => (Vec::new(), Vec::new()),
            Some((arena, last)) => (
                arena
                    .batches
                    .buffers
                    .into_iter()
                    .map(|(q, l, _)| Some((q, l)))
                    .collect(),
                last,
            ),
        };
        UnitArenaBuilder {
            gpu,
            per_buffer: UnitBatches::per_buffer(gpu) as u32,
            pending: Vec::new(),
            count: 0,
            buffers: Vec::new(),
            ranges: HashMap::new(),
            old,
            old_last,
            pushed: 0,
        }
    }

    fn push(&mut self, at: (i32, i32), part: UnitPart) -> Result<bool, DeviceError> {
        let n = part.count();
        let flushed = self.count + n > self.per_buffer && self.count > 0;
        if flushed {
            self.flush(true)?;
        }
        if n > 0 {
            self.pending.push((at, part));
            self.count += n;
        }
        self.pushed += 1;
        Ok(flushed)
    }

    fn flush(&mut self, wait: bool) -> Result<(), DeviceError> {
        let qsize = UNIT_QUAD_BYTES;
        let lsize = NIGHT_LIGHT_BYTES;
        let b = self.buffers.len();
        let mut first = 0u32;
        let mut copies = Vec::new();
        for (at, part) in &self.pending {
            let n = part.count();
            self.ranges.insert(*at, (b, first, n));
            match part {
                UnitPart::Kept(ob, of, _) if n > 0 => {
                    copies.push((*ob, *of, first, n));
                }
                UnitPart::KeptRuns(runs, _) => {
                    let mut dst = first;
                    for &(ob, of, rn) in runs {
                        if rn > 0 {
                            copies.push((ob, of, dst, rn));
                            dst += rn;
                        }
                    }
                }
                _ => {}
            }
            first += n;
        }
        let had_copies = !copies.is_empty();
        if self.count > 0 {
            let pending = &self.pending;
            let qbytes = self.count as u64 * qsize as u64;
            let lbytes = self.count as u64 * lsize as u64;
            let (qbuf, lbuf) = if copies.is_empty() {
                let qbuf = crate::gpu::quads_buffer(self.gpu, qbytes, "unit quads", &mut |write| {
                    let mut at = 0usize;
                    for (_, part) in pending {
                        if let UnitPart::Meshed(q, _) = part {
                            if !q.is_empty() {
                                write(at * qsize, bytemuck::cast_slice(q));
                            }
                        }
                        at += part.count() as usize;
                    }
                });
                let lbuf =
                    crate::gpu::quads_buffer(self.gpu, lbytes, "unit lights", &mut |write| {
                        let mut at = 0usize;
                        for (_, part) in pending {
                            if let UnitPart::Meshed(_, l) = part {
                                if !l.is_empty() {
                                    write(at * lsize, bytemuck::cast_slice(l));
                                }
                            }
                            at += part.count() as usize;
                        }
                    });
                (qbuf, lbuf)
            } else {
                let usage = crate::gpu::quads_usage(self.gpu);
                let qbuf = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("unit quads"),
                    size: qbytes,
                    usage,
                    mapped_at_creation: false,
                });
                let lbuf = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("unit lights"),
                    size: lbytes,
                    usage,
                    mapped_at_creation: false,
                });
                let mut at = 0u64;
                for (_, part) in pending {
                    if let UnitPart::Meshed(q, l) = part {
                        if !q.is_empty() {
                            self.gpu.queue.write_buffer(
                                &qbuf,
                                at * qsize as u64,
                                bytemuck::cast_slice(q),
                            );
                            self.gpu.queue.write_buffer(
                                &lbuf,
                                at * lsize as u64,
                                bytemuck::cast_slice(l),
                            );
                        }
                    }
                    at += part.count() as u64;
                }
                let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
                for (ob, of, to, n) in copies {
                    let (from_q, from_l) = self.old[ob]
                        .as_ref()
                        .expect("an old buffer is kept until its tiles are copied");
                    encoder.copy_buffer_to_buffer(
                        from_q,
                        of as u64 * qsize as u64,
                        &qbuf,
                        to as u64 * qsize as u64,
                        n as u64 * qsize as u64,
                    );
                    encoder.copy_buffer_to_buffer(
                        from_l,
                        of as u64 * lsize as u64,
                        &lbuf,
                        to as u64 * lsize as u64,
                        n as u64 * lsize as u64,
                    );
                }
                self.gpu.queue.submit([encoder.finish()]);
                (qbuf, lbuf)
            };
            self.buffers.push((qbuf, lbuf, self.count));
        }
        for (ob, last) in self.old_last.iter().enumerate() {
            if *last < self.pushed {
                self.old[ob] = None;
            }
        }
        if had_copies || !self.gpu.direct {
            self.gpu.queue.submit([]);
            if wait {
                self.gpu.wait()?;
            }
        }
        self.pending.clear();
        self.count = 0;
        Ok(())
    }

    fn bytes(&self) -> u64 {
        self.buffers
            .iter()
            .map(|(_, _, c)| *c as u64 * (UNIT_QUAD_BYTES + NIGHT_LIGHT_BYTES) as u64)
            .sum()
    }

    fn finish(mut self) -> Result<UnitArena, DeviceError> {
        self.flush(false)?;
        let bytes = self.bytes();
        let ranges = std::mem::take(&mut self.ranges);
        Ok(UnitArena {
            batches: UnitBatches::new(std::mem::take(&mut self.buffers), bytes),
            ranges,
            pool: PoolAlloc::default(),
        })
    }
}

// Every tile's opaque instances in buffers of at most BATCH bytes, tile
// after tile in tile order; where each tile's are.
pub struct Arena {
    pub batches: Batches,
    // By tile: buffer, first instance, count (for contiguous whole-tile draws).
    pub ranges: HashMap<(i32, i32), (usize, u32, u32)>,
    pub pool: PoolAlloc,
}

impl Arena {
    pub fn bytes(&self) -> u64 {
        self.batches.bytes
    }

    pub fn free_slot(&mut self, slot: GpuSlot) {
        self.pool.free_slot(slot);
    }

    pub fn reserve_slot(&mut self, gpu: &Gpu, slot: GpuSlot, n: u32) -> (GpuSlot, bool) {
        if n == 0 {
            let same = slot.len == 0;
            if slot.pooled {
                self.pool.free_slot(slot);
                return (GpuSlot::default(), same);
            }
            return (GpuSlot { len: 0, ..slot }, same);
        }
        if n <= slot.cap {
            let same = slot.len == n;
            return (GpuSlot { len: n, ..slot }, same);
        }
        self.pool.free_slot(slot);
        let max_per_buffer = Batches::per_buffer(gpu) as u32;
        let batches = &mut self.batches;
        let usage = crate::gpu::quads_usage(gpu);
        let new_slot = self.pool.alloc(n, 4_096, 65_536, max_per_buffer, |cap| {
            let size = cap as u64 * INSTANCE_BYTES as u64;
            let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("blocks pool"),
                size,
                usage,
                mapped_at_creation: false,
            });
            let b = batches.buffers.len();
            batches.buffers.push((buffer, cap));
            batches.bytes += size;
            b
        });
        (new_slot, false)
    }
}

// A tile's opaque instances on their way into an arena: meshed (on the
// CPU), or kept from the arena an edit is made of (its buffer, first
// instance and count there).
enum Part {
    Meshed(Vec<Instance>),
    Kept(usize, u32, u32),
    KeptRuns(Vec<(usize, u32, u32)>, u32),
}

impl Part {
    fn count(&self) -> u32 {
        match self {
            Part::Meshed(v) => v.len() as u32,
            Part::Kept(_, _, n) | Part::KeptRuns(_, n) => *n,
        }
    }
}

// An arena made buffer by buffer, so that no more than a buffer's worth of
// meshed quads waits on the CPU (BATCH bytes) and the upload's staging is
// freed buffer by buffer: a tile starts a new buffer when it would pass the
// buffer's size (the tile order and the buffers are those of the whole
// world laid out at once). Kept tiles are copied on the GPU from `old`, and
// each of old's buffers is let go once every tile it holds is copied.
type EditOf = (Arena, Vec<usize>);

struct ArenaBuilder<'a> {
    gpu: &'a Gpu,
    per_buffer: u32,
    pending: Vec<((i32, i32), Part)>,
    count: u32,
    buffers: Vec<(wgpu::Buffer, u32)>,
    ranges: HashMap<(i32, i32), (usize, u32, u32)>,
    old: Vec<Option<wgpu::Buffer>>,
    // By buffer of old: the last tile (in push order) copied from it.
    old_last: Vec<usize>,
    pushed: usize,
}

impl<'a> ArenaBuilder<'a> {
    fn new(gpu: &'a Gpu, old: Option<EditOf>) -> ArenaBuilder<'a> {
        let (old, old_last) = match old {
            None => (Vec::new(), Vec::new()),
            Some((arena, last)) => (
                arena
                    .batches
                    .buffers
                    .into_iter()
                    .map(|(b, _)| Some(b))
                    .collect(),
                last,
            ),
        };
        ArenaBuilder {
            gpu,
            per_buffer: Batches::per_buffer(gpu) as u32,
            pending: Vec::new(),
            count: 0,
            buffers: Vec::new(),
            ranges: HashMap::new(),
            old,
            old_last,
            pushed: 0,
        }
    }

    // The next tile's instances; answers whether a buffer was made (the
    // caller may then make room).
    fn push(&mut self, at: (i32, i32), part: Part) -> Result<bool, DeviceError> {
        let n = part.count();
        let flushed = self.count + n > self.per_buffer && self.count > 0;
        if flushed {
            self.flush(true)?;
        }
        if n > 0 {
            self.pending.push((at, part));
            self.count += n;
        }
        self.pushed += 1;
        Ok(flushed)
    }

    // The pending tiles into a buffer; with `wait`, the GPU waited for (the
    // upload's staging then freed before the next buffer is meshed).
    fn flush(&mut self, wait: bool) -> Result<(), DeviceError> {
        let size = INSTANCE_BYTES;
        let b = self.buffers.len();
        let mut first = 0u32;
        let mut copies = Vec::new();
        for (at, part) in &self.pending {
            let n = part.count();
            self.ranges.insert(*at, (b, first, n));
            match part {
                Part::Kept(ob, of, _) if n > 0 => {
                    copies.push((*ob, *of, first, n));
                }
                Part::KeptRuns(runs, _) => {
                    let mut dst = first;
                    for &(ob, of, rn) in runs {
                        if rn > 0 {
                            copies.push((ob, of, dst, rn));
                            dst += rn;
                        }
                    }
                }
                _ => {}
            }
            first += n;
        }
        let had_copies = !copies.is_empty();
        if self.count > 0 {
            let pending = &self.pending;
            let bytes = self.count as u64 * size as u64;
            let buffer = if copies.is_empty() {
                // All meshed: written as the buffer is made.
                crate::gpu::quads_buffer(self.gpu, bytes, "blocks", &mut |write| {
                    let mut at = 0usize;
                    for (_, part) in pending {
                        if let Part::Meshed(v) = part {
                            if !v.is_empty() {
                                write(at * size, bytemuck::cast_slice(v));
                            }
                        }
                        at += part.count() as usize;
                    }
                })
            } else {
                // An edit: the kept tiles copied on the GPU, the few meshed
                // again written into place.
                let buffer = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("blocks"),
                    size: bytes,
                    usage: crate::gpu::quads_usage(self.gpu),
                    mapped_at_creation: false,
                });
                let mut at = 0u64;
                for (_, part) in pending {
                    if let Part::Meshed(v) = part {
                        if !v.is_empty() {
                            self.gpu.queue.write_buffer(
                                &buffer,
                                at * size as u64,
                                bytemuck::cast_slice(v),
                            );
                        }
                    }
                    at += part.count() as u64;
                }
                let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
                for (ob, of, to, n) in copies {
                    let from = self.old[ob]
                        .as_ref()
                        .expect("an old buffer is kept until its tiles are copied");
                    encoder.copy_buffer_to_buffer(
                        from,
                        of as u64 * size as u64,
                        &buffer,
                        to as u64 * size as u64,
                        n as u64 * size as u64,
                    );
                }
                self.gpu.queue.submit([encoder.finish()]);
                buffer
            };
            self.buffers.push((buffer, self.count));
        }
        // The old buffers no tile still to come is copied from.
        for (ob, last) in self.old_last.iter().enumerate() {
            if *last < self.pushed {
                self.old[ob] = None;
            }
        }
        // The upload's staging (and the old buffers) freed once the GPU has
        // the buffer. Direct unified-memory uploads without GPU copies have no
        // staging buffer to wait on.
        if had_copies || !self.gpu.direct {
            self.gpu.queue.submit([]);
            if wait {
                self.gpu.wait()?;
            }
        }
        self.pending.clear();
        self.count = 0;
        Ok(())
    }

    // The bytes of the buffers made so far.
    fn bytes(&self) -> u64 {
        self.buffers
            .iter()
            .map(|(_, c)| *c as u64 * crate::scene::INSTANCE_BYTES as u64)
            .sum()
    }

    // The last buffer, waited for with the scene's other uploads.
    fn finish(mut self) -> Result<Arena, DeviceError> {
        self.flush(false)?;
        let bytes = self
            .buffers
            .iter()
            .map(|(_, c)| *c as u64 * INSTANCE_BYTES as u64)
            .sum();
        let ranges = std::mem::take(&mut self.ranges);
        Ok(Arena {
            batches: Batches::new(std::mem::take(&mut self.buffers), bytes),
            ranges,
            pool: PoolAlloc::default(),
        })
    }
}

#[derive(Default, Debug, Clone, serde::Serialize)]
pub struct SceneTimes {
    pub read: f64,
    pub mesh: f64,
    pub entities: f64,
    pub upload: f64,
    pub total: f64,
}

// What entities read of a lit world: its light and the mesher's lone quads.
pub struct WorldView<'a> {
    pub draw: &'a Draw<'a>,
    pub world: &'a World,
    pub names: &'a [String],
    pub lone: RefCell<HashMap<String, Vec<BlockQuad>>>,
}

impl View for WorldView<'_> {
    fn light(&self, cell: [i32; 3]) -> [i32; 2] {
        let level = self.draw.cell_light(self.world, cell);
        [level, level]
    }

    fn levels(&self, cell: [i32; 3]) -> [i32; 2] {
        let [sky, block] = self.draw.cell_levels(self.world, cell);
        [block as i32, sky as i32]
    }

    fn block_quads(&self, state: &str) -> Result<Vec<BlockQuad>, String> {
        if let Some(q) = self.lone.borrow().get(state) {
            return Ok(q.clone());
        }
        let quads = entities::lone_quads(self.draw.pack, self.names, state)?;
        self.lone
            .borrow_mut()
            .insert(state.to_string(), quads.clone());
        Ok(quads)
    }
}

pub fn entity_instances(
    placed: &[entities::Placed],
    assets: &Assets,
) -> Result<Vec<Instance>, String> {
    if placed.is_empty() {
        return Ok(Vec::new());
    }
    let atlas = &assets.entity()?.atlas;
    placed
        .iter()
        .map(|p| entities::instance(p, atlas))
        .collect()
}

// The entities of a scene (those inside a clip), placed and lit in the
// world.
fn scene_entities(
    assets: &Assets,
    draw: &Draw,
    world: &World,
    entities: &[Value],
    clip: Option<Clip>,
) -> Result<(Vec<Value>, entities::Sorted, Vec<Instance>), String> {
    // shotEntities: those whose position is in the box.
    let shown: Vec<Value> = match clip {
        None => entities.to_vec(),
        Some(c) => entities
            .iter()
            .filter(|e| {
                (0..3).all(|i| {
                    e["pos"][i]
                        .as_f64()
                        .is_some_and(|v| v >= c.min[i] as f64 && v < c.max[i] as f64 + 1.0)
                })
            })
            .cloned()
            .collect(),
    };
    let view = WorldView {
        draw,
        world,
        names: &assets.names,
        lone: RefCell::new(HashMap::new()),
    };
    let sorted = if shown.is_empty() {
        entities::Sorted::default()
    } else {
        entities::build(&assets.entity()?.capture, &shown, &view)?
    };
    let solid = entity_instances(&sorted.solid, assets)?;
    Ok((shown, sorted, solid))
}

// Meshes, lights and uploads a world, or the part of it inside `clip`: a
// group of tiles at a time, their opaque quads let go on the CPU once in a
// buffer. `room` is called after each buffer is made with the scene's bytes
// so far (the store makes room for the scene as it grows: PROTOCOL.md, What
// is kept).
pub fn make_scene(
    assets: &Assets,
    gpu: &Gpu,
    kept: &Kept,
    clip: Option<Clip>,
    room: &mut dyn FnMut(Growing),
) -> Result<(Scene, SceneTimes), Failure> {
    let t0 = crate::now_ms();
    let mut times = SceneTimes::default();
    let y = kept.y_offset;
    let lifted = clip.map(|c| {
        (
            [c.min[0], c.min[1] + y, c.min[2]],
            [c.max[0], c.max[1] + y, c.max[2]],
        )
    });
    let (world, (lo, hi), blocks) = match lifted {
        None => {
            let scanned = blueprint::scan(&kept.blueprint)?;
            let bounds = scanned
                .bounds
                .ok_or("Nothing to draw: the world holds no blocks there")?;
            if scanned.normalized {
                let world = World::read(&assets.pack, &kept.blueprint, EVERYWHERE)?;
                (world, bounds, scanned.blocks)
            } else {
                let clipped = blueprint::clip(&kept.blueprint, None)?;
                let world = World::read(&assets.pack, &clipped.bytes, EVERYWHERE)?;
                (world, bounds, clipped.blocks)
            }
        }
        Some(_) => {
            let clipped = blueprint::clip(&kept.blueprint, lifted)?;
            let bounds = clipped
                .bounds
                .ok_or("Nothing to draw: the world holds no blocks there")?;
            let world = World::read(&assets.pack, &clipped.bytes, EVERYWHERE)?;
            (world, bounds, clipped.blocks)
        }
    };
    times.read = crate::now_ms() - t0;
    let mut scene = mesh_world(
        assets,
        gpu,
        &world,
        y,
        &kept.entities,
        clip,
        (lo, hi),
        blocks,
        room,
        &mut times,
    )?;
    // The whole world's scene keeps its lit world for edits; a clip's not.
    if clip.is_none() {
        let states = blueprint::palette_states(&assets.pack, &kept.blueprint)?;
        let map = (0..states.len() as u16).collect();
        scene.lit = Some(Lit {
            world,
            states,
            map,
            sec_cache: crate::scene::SectionCache::default(),
        });
    }
    times.total = crate::now_ms() - t0;
    Ok((scene, times))
}

// The scene of a lit world: its tiles meshed and uploaded a group at a
// time, its entities placed (those inside `clip`), its translucent quads;
// it keeps no lit world. `bounds` are the blocks' at Minecraft's heights.
#[allow(clippy::too_many_arguments)]
pub fn mesh_world(
    assets: &Assets,
    gpu: &Gpu,
    world: &World,
    y: i32,
    entities: &[Value],
    clip: Option<Clip>,
    (lo, hi): ([i32; 3], [i32; 3]),
    blocks: u64,
    room: &mut dyn FnMut(Growing),
    times: &mut SceneTimes,
) -> Result<Scene, Failure> {
    let t = crate::now_ms();
    let draw = Draw {
        pack: &assets.pack,
        facts: &assets.facts,
        y_offset: y,
    };
    let tiles = mcbench_renderer::mesh::tiles(world);
    let world_bytes = lit_bytes(world);
    // Meshing and the upload of unit-grid and general opaque quads, group by group.
    let mut geometry: HashMap<(i32, i32), TileGeom> = HashMap::new();
    let mut sections = SectionTable::new(gpu);
    let mut solid_builders: [UnitArenaBuilder; 6] =
        std::array::from_fn(|_| UnitArenaBuilder::new(gpu, None));
    let mut cutout_builders: [UnitArenaBuilder; 6] =
        std::array::from_fn(|_| UnitArenaBuilder::new(gpu, None));
    let mut cutout_inner_builders: [UnitArenaBuilder; 6] =
        std::array::from_fn(|_| UnitArenaBuilder::new(gpu, None));
    let mut builder = ArenaBuilder::new(gpu, None);
    let mut upload = 0.0;
    // What waits on the CPU: the tiles being meshed and a few ahead
    // (Draw::tiles_in_order), and at most a buffer of quads.
    draw.tiles_in_order(
        world,
        &assets.names,
        &assets.atlas,
        &tiles,
        &mut |at, mut out| -> Result<(), Failure> {
            let u = crate::now_ms();
            let mut geom = tile_geom(&mut out, &assets.names);
            sections.stamp_tile(
                &geom.sections,
                &mut geom.section_data,
                &mut out.solid_quads,
                &mut out.cutout_quads,
                &mut out.cutout_inner_quads,
            );
            geometry.insert(at, geom);
            let mut flushed = false;
            for (d, (q, l)) in out
                .solid_quads
                .into_iter()
                .zip(out.solid_lights)
                .enumerate()
            {
                flushed |= solid_builders[d].push(at, UnitPart::Meshed(q, l))?;
            }
            for (d, (q, l)) in out
                .cutout_quads
                .into_iter()
                .zip(out.cutout_lights)
                .enumerate()
            {
                flushed |= cutout_builders[d].push(at, UnitPart::Meshed(q, l))?;
            }
            for (d, (q, l)) in out
                .cutout_inner_quads
                .into_iter()
                .zip(out.cutout_inner_lights)
                .enumerate()
            {
                flushed |= cutout_inner_builders[d].push(at, UnitPart::Meshed(q, l))?;
            }
            flushed |= builder.push(at, Part::Meshed(out.opaque))?;
            if flushed {
                let gpu_so_far = builder.bytes()
                    + solid_builders
                        .iter()
                        .chain(cutout_builders.iter())
                        .chain(cutout_inner_builders.iter())
                        .map(UnitArenaBuilder::bytes)
                        .sum::<u64>();
                room(Growing {
                    gpu: gpu_so_far,
                    cpu: world_bytes,
                });
            }
            upload += crate::now_ms() - u;
            Ok(())
        },
    )?;
    let u = crate::now_ms();
    sections.sync_gpu(gpu);
    let mut solid_unit_vec = Vec::with_capacity(6);
    for b in solid_builders {
        solid_unit_vec.push(b.finish()?);
    }
    let solid_unit: [UnitArena; 6] = solid_unit_vec.try_into().ok().expect("6 dirs");
    let mut cutout_unit_vec = Vec::with_capacity(6);
    for b in cutout_builders {
        cutout_unit_vec.push(b.finish()?);
    }
    let cutout_unit: [UnitArena; 6] = cutout_unit_vec.try_into().ok().expect("6 dirs");
    let mut cutout_inner_unit_vec = Vec::with_capacity(6);
    for b in cutout_inner_builders {
        cutout_inner_unit_vec.push(b.finish()?);
    }
    let cutout_inner_unit: [UnitArena; 6] =
        cutout_inner_unit_vec.try_into().ok().expect("6 dirs");
    let arena = builder.finish()?;
    populate_tile_slots(
        &mut geometry,
        &solid_unit,
        &cutout_unit,
        &cutout_inner_unit,
        &arena,
    );
    upload += crate::now_ms() - u;
    times.mesh = crate::now_ms() - t - upload;
    let t = crate::now_ms();
    let (shown, sorted, solid) = scene_entities(assets, &draw, world, entities, clip)?;
    times.entities = crate::now_ms() - t;
    let t = crate::now_ms();
    let translucent = Translucent::new(gpu, &tiles, &geometry, y, assets.level)?;
    let solid_batches = (!solid.is_empty()).then(|| Batches::upload(gpu, &solid, "entities"));
    // The buffers' contents go to the GPU with the next submission: this one.
    gpu.queue.submit([]);
    gpu.wait()?;
    times.upload = upload + crate::now_ms() - t;
    let entity_quads = sorted.solid.len() + sorted.blended.len() + sorted.facing.len();
    Ok(Scene {
        tiles,
        geometry,
        sections,
        solid_unit,
        cutout_unit,
        cutout_inner_unit,
        arena,
        translucent,
        solid: solid_batches,
        sorted,
        entities: shown,
        bounds: ([lo[0], lo[1] - y, lo[2]], [hi[0], hi[1] - y, hi[2]]),
        entity_quads,
        blocks_count: blocks,
        used: 0,
        lit: None,
        unit_layout_version: 1,
        dirty_lights: HashMap::new(),
    })
}

// The whole world's scene of `kept`, made from the scene of the world it
// edits (`base`, whose lit world it takes): the cells that differ applied
// through the mesher's patch, only the tiles it names meshed and uploaded
// again. Answers the scene and how many tiles were meshed.
pub fn patch_scene(
    assets: &Assets,
    gpu: &Gpu,
    mut base: Scene,
    base_blueprint: &[u8],
    kept: &Kept,
    room: &mut dyn FnMut(Growing),
) -> Result<(Scene, SceneTimes, usize), Failure> {
    let t0 = crate::now_ms();
    let mut times = SceneTimes::default();
    let y = kept.y_offset;
    let mut lit = base.lit.take().ok_or("The base scene keeps no lit world")?;
    lit.sec_cache = crate::scene::SectionCache::default();
    let edit = blueprint::edit(
        &assets.pack,
        &lit.states,
        &lit.map,
        &kept.blueprint,
        base_blueprint,
    )?;
    let (lo, hi) = edit
        .bounds
        .ok_or("Nothing to draw: the world holds no blocks")?;
    let changed = lit.world.patch(&assets.pack, &edit.patch)?;
    // The tiles it names that the world still has (the others are gone).
    let tiles = mcbench_renderer::mesh::tiles(&lit.world);
    let changed: Vec<(i32, i32)> = changed
        .into_iter()
        .filter(|at| tiles.binary_search(at).is_ok())
        .collect();
    lit.states.extend(edit.added_states);
    lit.map = edit.map;
    times.read = crate::now_ms() - t0;
    let t = crate::now_ms();
    let draw = Draw {
        pack: &assets.pack,
        facts: &assets.facts,
        y_offset: y,
    };
    let outs = draw.tiles(&lit.world, &assets.names, &assets.atlas, &changed);
    times.mesh = crate::now_ms() - t;
    let t = crate::now_ms();
    let (shown, sorted, solid) = scene_entities(assets, &draw, &lit.world, &kept.entities, None)?;
    times.entities = crate::now_ms() - t;
    let t = crate::now_ms();
    let mut geometry = std::mem::take(&mut base.geometry);
    geometry.retain(|at, _| tiles.binary_search(at).is_ok());
    let mut sections = std::mem::replace(&mut base.sections, SectionTable::new(gpu));
    let mut outs: HashMap<(i32, i32), crate::scene::TileOut> =
        changed.iter().copied().zip(outs).collect();
    for (at, out) in outs.iter_mut() {
        let mut geom = tile_geom(out, &assets.names);
        sections.stamp_tile(
            &geom.sections,
            &mut geom.section_data,
            &mut out.solid_quads,
            &mut out.cutout_quads,
            &mut out.cutout_inner_quads,
        );
        geometry.insert(*at, geom);
    }
    sections.sync_gpu(gpu);
    // The arenas again, buffer by buffer: the tiles kept copied on the GPU
    // from the base's (each of its buffers let go once copied), the tiles
    // meshed again written.
    let old_solid = std::mem::replace(
        &mut base.solid_unit,
        std::array::from_fn(|_| UnitArena::empty()),
    );
    let old_cutout = std::mem::replace(
        &mut base.cutout_unit,
        std::array::from_fn(|_| UnitArena::empty()),
    );
    let old_cutout_inner = std::mem::replace(
        &mut base.cutout_inner_unit,
        std::array::from_fn(|_| UnitArena::empty()),
    );
    let old = std::mem::replace(
        &mut base.arena,
        Arena {
            batches: Batches::new(Vec::new(), 0),
            ranges: HashMap::new(),
            pool: PoolAlloc::default(),
        },
    );
    let solid_ranges: [HashMap<(i32, i32), (usize, u32, u32)>; 6] =
        std::array::from_fn(|d| old_solid[d].ranges.clone());
    let cutout_ranges: [HashMap<(i32, i32), (usize, u32, u32)>; 6] =
        std::array::from_fn(|d| old_cutout[d].ranges.clone());
    let cutout_inner_ranges: [HashMap<(i32, i32), (usize, u32, u32)>; 6] =
        std::array::from_fn(|d| old_cutout_inner[d].ranges.clone());
    let ranges = old.ranges.clone();
    // Compute the last kept tile index that reads each old buffer (covering
    // both contiguous initial tiles and section-patched pooled tiles).
    let mut solid_last: [Vec<usize>; 6] =
        std::array::from_fn(|d| vec![0; old_solid[d].batches.buffers.len()]);
    let mut cutout_last: [Vec<usize>; 6] =
        std::array::from_fn(|d| vec![0; old_cutout[d].batches.buffers.len()]);
    let mut cutout_inner_last: [Vec<usize>; 6] =
        std::array::from_fn(|d| vec![0; old_cutout_inner[d].batches.buffers.len()]);
    let mut opaque_last = vec![0; old.batches.buffers.len()];
    for (k, t) in tiles.iter().enumerate() {
        if outs.contains_key(t) {
            continue;
        }
        if let Some(geom) = geometry.get(t) {
            for live in &geom.section_data {
                for d in 0..6 {
                    if live.solid[d].len > 0 {
                        solid_last[d][live.solid[d].buf] = k;
                    }
                    if live.cutout[d].len > 0 {
                        cutout_last[d][live.cutout[d].buf] = k;
                    }
                    if live.cutout_inner[d].len > 0 {
                        cutout_inner_last[d][live.cutout_inner[d].buf] = k;
                    }
                }
                if live.opaque.len > 0 {
                    opaque_last[live.opaque.buf] = k;
                }
            }
        }
    }
    // The base's buffers are counted until the edit's are made (each is let
    // go as soon as its tiles are copied).
    let old_bytes = old.bytes()
        + old_solid
            .iter()
            .chain(old_cutout.iter())
            .chain(old_cutout_inner.iter())
            .map(UnitArena::bytes)
            .sum::<u64>();
    let world_bytes = lit_bytes(&lit.world);
    let mut solid_builders: [UnitArenaBuilder; 6] = old_solid
        .into_iter()
        .zip(solid_last)
        .map(|(a, last)| UnitArenaBuilder::new(gpu, Some((a, last))))
        .collect::<Vec<_>>()
        .try_into()
        .ok()
        .expect("6 dirs");
    let mut cutout_builders: [UnitArenaBuilder; 6] = old_cutout
        .into_iter()
        .zip(cutout_last)
        .map(|(a, last)| UnitArenaBuilder::new(gpu, Some((a, last))))
        .collect::<Vec<_>>()
        .try_into()
        .ok()
        .expect("6 dirs");
    let mut cutout_inner_builders: [UnitArenaBuilder; 6] = old_cutout_inner
        .into_iter()
        .zip(cutout_inner_last)
        .map(|(a, last)| UnitArenaBuilder::new(gpu, Some((a, last))))
        .collect::<Vec<_>>()
        .try_into()
        .ok()
        .expect("6 dirs");
    let mut builder = ArenaBuilder::new(gpu, Some((old, opaque_last)));
    for at in &tiles {
        let mut flushed = false;
        match outs.remove(at) {
            Some(out) => {
                for (d, (q, l)) in out
                    .solid_quads
                    .into_iter()
                    .zip(out.solid_lights)
                    .enumerate()
                {
                    flushed |= solid_builders[d].push(*at, UnitPart::Meshed(q, l))?;
                }
                for (d, (q, l)) in out
                    .cutout_quads
                    .into_iter()
                    .zip(out.cutout_lights)
                    .enumerate()
                {
                    flushed |= cutout_builders[d].push(*at, UnitPart::Meshed(q, l))?;
                }
                for (d, (q, l)) in out
                    .cutout_inner_quads
                    .into_iter()
                    .zip(out.cutout_inner_lights)
                    .enumerate()
                {
                    flushed |= cutout_inner_builders[d].push(*at, UnitPart::Meshed(q, l))?;
                }
                flushed |= builder.push(*at, Part::Meshed(out.opaque))?;
            }
            None => {
                let geom = geometry.get_mut(at).expect("kept tile has geometry");
                if geom.unit_contiguous {
                    for d in 0..6 {
                        if let Some(&(b, first, n)) = solid_ranges[d].get(at) {
                            flushed |= solid_builders[d].push(*at, UnitPart::Kept(b, first, n))?;
                        } else {
                            flushed |= solid_builders[d]
                                .push(*at, UnitPart::Meshed(Vec::new(), Vec::new()))?;
                        }
                        if let Some(&(b, first, n)) = cutout_ranges[d].get(at) {
                            flushed |= cutout_builders[d].push(*at, UnitPart::Kept(b, first, n))?;
                        } else {
                            flushed |= cutout_builders[d]
                                .push(*at, UnitPart::Meshed(Vec::new(), Vec::new()))?;
                        }
                        if let Some(&(b, first, n)) = cutout_inner_ranges[d].get(at) {
                            flushed |=
                                cutout_inner_builders[d].push(*at, UnitPart::Kept(b, first, n))?;
                        } else {
                            flushed |= cutout_inner_builders[d]
                                .push(*at, UnitPart::Meshed(Vec::new(), Vec::new()))?;
                        }
                    }
                } else {
                    for d in 0..6 {
                        let (mut s_runs, mut s_tot) = (Vec::new(), 0u32);
                        let (mut c_runs, mut c_tot) = (Vec::new(), 0u32);
                        let (mut ci_runs, mut ci_tot) = (Vec::new(), 0u32);
                        for (sec, live) in geom.sections.iter_mut().zip(geom.section_data.iter()) {
                            sec.solid_off[d] = s_tot;
                            sec.solid_len[d] = live.solid[d].len;
                            if live.solid[d].len > 0 {
                                s_runs.push((live.solid[d].buf, live.solid[d].off, live.solid[d].len));
                                s_tot += live.solid[d].len;
                            }
                            sec.cutout_off[d] = c_tot;
                            sec.cutout_len[d] = live.cutout[d].len;
                            if live.cutout[d].len > 0 {
                                c_runs.push((live.cutout[d].buf, live.cutout[d].off, live.cutout[d].len));
                                c_tot += live.cutout[d].len;
                            }
                            sec.cutout_inner_off[d] = ci_tot;
                            sec.cutout_inner_len[d] = live.cutout_inner[d].len;
                            if live.cutout_inner[d].len > 0 {
                                ci_runs.push((
                                    live.cutout_inner[d].buf,
                                    live.cutout_inner[d].off,
                                    live.cutout_inner[d].len,
                                ));
                                ci_tot += live.cutout_inner[d].len;
                            }
                        }
                        flushed |= solid_builders[d].push(*at, UnitPart::KeptRuns(s_runs, s_tot))?;
                        flushed |= cutout_builders[d].push(*at, UnitPart::KeptRuns(c_runs, c_tot))?;
                        flushed |= cutout_inner_builders[d]
                            .push(*at, UnitPart::KeptRuns(ci_runs, ci_tot))?;
                    }
                }
                if geom.opaque_contiguous {
                    if let Some(&(b, first, n)) = ranges.get(at) {
                        flushed |= builder.push(*at, Part::Kept(b, first, n))?;
                    } else {
                        flushed |= builder.push(*at, Part::Meshed(Vec::new()))?;
                    }
                } else {
                    let (mut o_runs, mut o_tot) = (Vec::new(), 0u32);
                    for (sec, live) in geom.sections.iter_mut().zip(geom.section_data.iter()) {
                        sec.opaque_off = o_tot;
                        sec.opaque_len = live.opaque.len;
                        if live.opaque.len > 0 {
                            o_runs.push((live.opaque.buf, live.opaque.off, live.opaque.len));
                            o_tot += live.opaque.len;
                        }
                    }
                    flushed |= builder.push(*at, Part::KeptRuns(o_runs, o_tot))?;
                }
            }
        }
        if flushed {
            let new_bytes = builder.bytes()
                + solid_builders
                    .iter()
                    .chain(cutout_builders.iter())
                    .chain(cutout_inner_builders.iter())
                    .map(UnitArenaBuilder::bytes)
                    .sum::<u64>();
            room(Growing {
                gpu: old_bytes + new_bytes,
                cpu: world_bytes,
            });
        }
    }
    let mut solid_unit_vec = Vec::with_capacity(6);
    for b in solid_builders {
        solid_unit_vec.push(b.finish()?);
    }
    let solid_unit: [UnitArena; 6] = solid_unit_vec.try_into().ok().expect("6 dirs");
    let mut cutout_unit_vec = Vec::with_capacity(6);
    for b in cutout_builders {
        cutout_unit_vec.push(b.finish()?);
    }
    let cutout_unit: [UnitArena; 6] = cutout_unit_vec.try_into().ok().expect("6 dirs");
    let mut cutout_inner_unit_vec = Vec::with_capacity(6);
    for b in cutout_inner_builders {
        cutout_inner_unit_vec.push(b.finish()?);
    }
    let cutout_inner_unit: [UnitArena; 6] =
        cutout_inner_unit_vec.try_into().ok().expect("6 dirs");
    let arena = builder.finish()?;
    populate_tile_slots(
        &mut geometry,
        &solid_unit,
        &cutout_unit,
        &cutout_inner_unit,
        &arena,
    );
    drop(base);
    let translucent = Translucent::new(gpu, &tiles, &geometry, y, assets.level)?;
    let solid_batches = (!solid.is_empty()).then(|| Batches::upload(gpu, &solid, "entities"));
    gpu.queue.submit([]);
    gpu.wait()?;
    times.upload = crate::now_ms() - t;
    times.total = crate::now_ms() - t0;
    let entity_quads = sorted.solid.len() + sorted.blended.len() + sorted.facing.len();
    let meshed = changed.len();
    Ok((
        Scene {
            tiles,
            geometry,
            sections,
            solid_unit,
            cutout_unit,
            cutout_inner_unit,
            arena,
            translucent,
            solid: solid_batches,
            sorted,
            entities: shown,
            bounds: ([lo[0], lo[1] - y, lo[2]], [hi[0], hi[1] - y, hi[2]]),
            entity_quads,
            blocks_count: edit.blocks,
            used: 0,
            lit: Some(lit),
            unit_layout_version: 1,
            dirty_lights: HashMap::new(),
        },
        times,
        meshed,
    ))
}

// One shot of a scene: its picture read back, before the grid and JPEG.
pub fn draw_shot(
    assets: &Assets,
    gpu: &Gpu,
    renderer: &Renderer,
    scene: &Scene,
    shot: &Shot,
    supersample: u32,
) -> Result<(Vec<u8>, crate::gpu::PictureTimes), Failure> {
    let mut cull = CullScratch::default();
    let draws = prepare(assets, gpu, renderer, scene, shot, supersample, &mut cull)?;
    renderer
        .picture(
            gpu,
            &shot.camera,
            scene.bounds,
            shot.width,
            shot.height,
            supersample,
            &draws,
        )
        .map_err(|DeviceError(e)| Failure::Device(e))
}

// The same shot, its parts submitted one at a time and timed (Renderer::phases).
pub fn draw_shot_phases(
    assets: &Assets,
    gpu: &Gpu,
    renderer: &Renderer,
    scene: &Scene,
    shot: &Shot,
    supersample: u32,
) -> Result<(Vec<u8>, crate::gpu::Phases), Failure> {
    let mut cull = CullScratch::default();
    let draws = prepare(assets, gpu, renderer, scene, shot, supersample, &mut cull)?;
    renderer
        .phases(
            gpu,
            &shot.camera,
            scene.bounds,
            shot.width,
            shot.height,
            supersample,
            &draws,
        )
        .map_err(|DeviceError(e)| Failure::Device(e))
}

fn prepare<'a>(
    assets: &Assets,
    gpu: &Gpu,
    renderer: &Renderer,
    scene: &'a Scene,
    shot: &Shot,
    supersample: u32,
    cull: &'a mut CullScratch,
) -> Result<Draws<'a>, Failure> {
    let side = gpu.device.limits().max_texture_dimension_2d;
    if shot.width == 0 || shot.height == 0 || shot.width.max(shot.height) * supersample > side {
        return Err(Failure::Other(format!("A shot of {}x{} at supersample {supersample} needs textures larger than this adapter's {side}", shot.width, shot.height)));
    }
    shot.camera.check()?;
    let (bw, bh) = (shot.width * supersample, shot.height * supersample);
    let frame = shot.camera.frame(bw as f64 / bh as f64);
    let behind = if scene.entities.is_empty() {
        Vec::new()
    } else {
        entity_instances(
            &entities::behind(
                &assets.entity()?.capture,
                &scene.entities,
                &scene.sorted,
                shot.camera.yaw,
                shot.camera.pitch,
                frame.eye,
            )?,
            assets,
        )?
    };
    if !scene.entities.is_empty() {
        renderer.entity_atlas(gpu, &assets.entity()?.atlas);
    }
    let frustum = crate::camera::Frustum::from_view_proj(&frame.view, &frame.proj, frame.ortho);
    let ortho_to_cam = frame
        .ortho
        .then_some([frame.view[2], frame.view[6], frame.view[10]]);
    let ps = proj_scale(&frame.proj, [bw, bh]);
    let solid_hsr = gpu.info.transient_saves_memory == Some(true);
    scene.cull_unit_into(&frustum, frame.eye, ortho_to_cam, ps, 64.0, solid_hsr, cull);
    scene.cull_opaque_into(&frustum, cull);
    let cull_ref: &CullScratch = cull;
    Ok(Draws {
        unit: Some(scene.unit_draws(cull_ref)),
        hiz: None,
        blocks: scene.block_batches(),
        block_runs: Some(&cull_ref.opaque_runs),
        translucent: scene
            .translucent
            .as_ref()
            .map(|t| t.ordered_in_frustum(gpu, frame.eye, Some(&frustum))),
        solid: scene.solid.as_ref(),
        behind: (!behind.is_empty()).then(|| Batches::upload(gpu, &behind, "behind")),
    })
}

// What the helper keeps, and the bound on it (PROTOCOL.md, What is kept).
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub worlds: usize,
    pub scenes: usize,
    // The process's memory the helper keeps itself within between calls, by
    // the bound's count (Store::counted): the server's `memoryLimit`.
    pub bytes: u64,
}

// The default bounds of the process's memory. On a GPU adapter: what keeps
// a 1 to 2 million block chat's world, its edit and a large shot's picture
// targets (on the M3, whose GPU shares the machine's memory, pagoda2m drawn
// holds about 800 MB in all). On a software adapter, whose "GPU" memory is
// the process's own: less, so a large shot's picture targets (519 MB) are
// made again by each call rather than kept beside a large world.
pub const DEFAULT_BYTES: u64 = 1 << 30;
pub const DEFAULT_SOFTWARE_BYTES: u64 = 768 << 20;

// Default renderer memory budget scaled to this machine's physical RAM
// (25% of RAM, clamped to [1 GiB, 4 GiB] on hardware adapters and
// [768 MiB, 2 GiB] on software adapters).
pub fn default_bytes(software: bool) -> u64 {
    let (floor, ceiling) = if software {
        (DEFAULT_SOFTWARE_BYTES, 2u64 << 30)
    } else {
        (DEFAULT_BYTES, 4u64 << 30)
    };
    match crate::memory::total_ram() {
        Some(ram) => (ram / 4).clamp(floor, ceiling),
        None => floor,
    }
}

impl Limits {
    // A software adapter keeps fewer worlds and scenes too.
    pub fn new(bytes: Option<u64>, software: bool) -> Limits {
        if software {
            Limits {
                worlds: 2,
                scenes: 3,
                bytes: bytes.unwrap_or_else(|| default_bytes(true)),
            }
        } else {
            Limits {
                worlds: 4,
                scenes: 6,
                bytes: bytes.unwrap_or_else(|| default_bytes(false)),
            }
        }
    }
}

pub struct Store {
    pub worlds: HashMap<String, Kept>,
    pub scenes: HashMap<(String, Option<Clip>), Scene>,
    clock: u64,
    pub limits: Limits,
    // The world the live view shows: not counted in the limits of worlds and
    // scenes, and neither it nor its whole scene is let go while it is shown
    // (the renderer's answers, 2). Its clips' scenes are kept as any other.
    pub pinned: Option<String>,
    // What the bound counts besides what the store, the picture targets and
    // the device hold. In the helper, its process's memory less what the
    // count holds: measured when it is ready (`ready`), and then once, for
    // the helper's life, after the first reply that drew a picture
    // (`release`), when the driver has made what it keeps for drawing (its
    // pool of host memory on an RTX 5090, SwiftShader's own memory). In the
    // app's process (`in_process`) none: the process holds the app's own
    // memory too, which is not the renderer's to bound. The keep-or-evict
    // decisions rest on counts, so the same requests keep the same worlds
    // and scenes on any load.
    pub overhead: u64,
    // Whether a reply has drawn a picture, and whether the overhead has
    // been measured after it.
    drawn: bool,
    settled: bool,
    // Whether the process is the helper's own, whose memory is measured
    // for the overhead and to give freed memory back.
    measured: bool,
    pub counting: Counting,
}

// How the GPU's memory is counted (Store::counted). A discrete GPU's memory
// is its own: only what is read back into the process is counted (the
// picture targets' readbacks, the live view's ring). On every other adapter
// the GPU's memory is the process's or the machine's (a software adapter's
// is the process's heap, an integrated GPU's the machine's, Apple's
// footprint holds it), and all of it is counted: as the device reports it
// (Gpu::memory: the blocks Vulkan's and Direct3D 12's allocator has
// reserved, Metal's allocated size), which holds what is freed inside a
// block until the whole block is; on GL, whose driver allocates each
// resource on its own, as the resources' sizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Counting {
    Readbacks,
    Device,
    Resources,
}

impl Counting {
    pub fn of(gpu: &Gpu) -> Counting {
        if gpu.info.device_type == wgpu::DeviceType::DiscreteGpu {
            Counting::Readbacks
        } else if gpu.memory().is_some() {
            Counting::Device
        } else {
            Counting::Resources
        }
    }

    // Whether the resources on the GPU are counted by their sizes (as
    // opposed to their readbacks alone, or the device's figure).
    pub fn sizes(self) -> bool {
        self == Counting::Resources
    }

    // Whether resources about to be made are counted whole (they are not
    // in the device's figure yet).
    pub fn new_whole(self) -> bool {
        self != Counting::Readbacks
    }
}

// The bytes of a scene being made, so far: its quads on the GPU and what it
// holds on the CPU (its lit world), passed to `room` as it grows.
#[derive(Clone, Copy, Debug, Default)]
pub struct Growing {
    pub gpu: u64,
    pub cpu: u64,
}

impl Growing {
    // Its quads already made are in the device's figure where it is read.
    pub fn counted(&self, counting: Counting) -> u64 {
        self.cpu + if counting.sizes() { self.gpu } else { 0 }
    }
}

// What the bound counts outside the store: the picture targets (the one
// thing it lets go that the store does not hold) and `extra` bytes, about
// to be allocated or held elsewhere (the live view's targets).
pub struct Room<'a> {
    pub gpu: &'a Gpu,
    pub renderer: &'a Renderer,
    pub extra: u64,
}

impl Store {
    pub fn new(limits: Limits) -> Store {
        Store {
            worlds: HashMap::new(),
            scenes: HashMap::new(),
            clock: 0,
            limits,
            pinned: None,
            overhead: 0,
            drawn: false,
            settled: false,
            measured: false,
            counting: Counting::Resources,
        }
    }

    // In the helper, once the device and the renderer are made: how the
    // GPU's memory is counted, and the overhead measured (freed memory
    // given back first): the process's memory less the device's where that
    // is counted.
    pub fn ready(&mut self, gpu: &Gpu) {
        self.in_process(gpu);
        self.measured = true;
        crate::memory::give_back();
        let device = match self.counting {
            Counting::Device => gpu.memory().expect("the device reports its memory"),
            _ => 0,
        };
        self.overhead = crate::memory::held(gpu.allocated()).saturating_sub(device);
    }

    // In the app's process (live::Draw): whether the GPU's memory is
    // counted; no overhead, and the process's memory is never read.
    pub fn in_process(&mut self, gpu: &Gpu) {
        self.counting = Counting::of(gpu);
    }

    // The bytes the store keeps on the CPU, and on the GPU where the
    // resources are counted by their sizes (Counting).
    pub fn kept_bytes(&self) -> u64 {
        self.worlds.values().map(Kept::bytes).sum::<u64>()
            + self
                .scenes
                .values()
                .map(|s| {
                    s.cpu_bytes()
                        + if self.counting.sizes() {
                            s.gpu_bytes()
                        } else {
                            0
                        }
                })
                .sum::<u64>()
    }

    // The bound's count of the process's memory: the overhead, what the
    // store keeps, the picture targets kept (their readbacks, or whole by
    // their sizes), the device's memory where it is counted as the device
    // reports it, and the room's extra bytes.
    pub fn counted(&self, room: &Room) -> u64 {
        let (targets, device) = match self.counting {
            Counting::Readbacks => (room.renderer.kept_targets_bytes(room.gpu, false), 0),
            Counting::Device => (0, room.gpu.memory().expect("the device reports its memory")),
            Counting::Resources => (room.renderer.kept_targets_bytes(room.gpu, true), 0),
        };
        self.overhead + self.kept_bytes() + targets + device + room.extra
    }

    pub fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    pub fn put_world(&mut self, name: &str, kept: Kept) {
        self.drop_world(name);
        self.worlds.insert(name.to_string(), kept);
        self.evict_counts(name);
    }

    pub fn drop_world(&mut self, name: &str) -> bool {
        self.scenes.retain(|(world, _), _| world != name);
        self.worlds.remove(name).is_some()
    }

    // A scene of a world kept. Only the newest whole-world scene keeps its
    // lit world (an edit is of the world drawn last; an older one is read
    // again).
    pub fn put_scene(&mut self, key: (String, Option<Clip>), scene: Scene) {
        if key.1.is_none() && scene.lit.is_some() {
            let pinned = self.pinned.clone();
            for (k, s) in self.scenes.iter_mut() {
                if !(k.1.is_none() && Some(&k.0) == pinned.as_ref()) {
                    s.lit = None;
                }
            }
        }
        self.scenes.insert(key.clone(), scene);
        self.evict_counts(&key.0);
    }

    // Whether a scene is the shown world's whole scene.
    pub fn shown(&self, key: &(String, Option<Clip>)) -> bool {
        key.1.is_none() && self.pinned.as_ref() == Some(&key.0)
    }

    // Least recently used first, scenes then worlds, until the counts are
    // within the limits; the world `keep` and its scenes stay, and the shown
    // world and its whole scene, which neither limit counts.
    fn evict_counts(&mut self, keep: &str) {
        let scenes = |s: &Store| s.scenes.keys().filter(|k| !s.shown(k)).count();
        let worlds = |s: &Store| {
            s.worlds
                .keys()
                .filter(|n| s.pinned.as_ref() != Some(*n))
                .count()
        };
        while scenes(self) > self.limits.scenes {
            let Some(oldest) = self
                .scenes
                .iter()
                .filter(|(k, _)| k.0 != keep && !self.shown(k))
                .min_by_key(|(_, s)| s.used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.scenes.remove(&oldest);
        }
        while worlds(self) > self.limits.worlds {
            let Some(oldest) = self
                .worlds
                .iter()
                .filter(|(n, _)| n.as_str() != keep && self.pinned.as_ref() != Some(*n))
                .min_by_key(|(_, k)| k.used)
                .map(|(n, _)| n.clone())
            else {
                break;
            };
            self.drop_world(&oldest);
        }
    }

    // Until the bound's count is within the limit, during a call that began
    // at tick `since`: the scenes the call has not drawn, least recently
    // used first; then the picture targets (the size drawn longest ago
    // first: made again by the next picture of that size in tens of
    // milliseconds); after the call (`after`), then the scenes it drew (a
    // world whose scene alone passes the limit is drawn and then let go:
    // its blueprint kept, the next call meshes it again). Worlds themselves
    // (their blueprints and entities, small) are bounded by their count.
    // Counts only, so the same requests keep the same worlds and scenes on
    // any load (microseconds); answers whether anything was let go.
    pub fn shed(&mut self, since: u64, after: bool, room: &Room) -> bool {
        let limit = self.limits.bytes;
        let mut let_go = false;
        while self.counted(room) > limit {
            if let Some(oldest) = self
                .scenes
                .iter()
                .filter(|(k, s)| s.used < since && !self.shown(k))
                .min_by_key(|(_, s)| s.used)
                .map(|(k, _)| k.clone())
            {
                self.scenes.remove(&oldest);
            } else if room.renderer.release_oldest_targets() {
            } else if let Some(oldest) = self
                .scenes
                .iter()
                .filter(|(k, _)| after && !self.shown(k))
                .min_by_key(|(_, s)| s.used)
                .map(|(k, _)| k.clone())
            {
                self.scenes.remove(&oldest);
            } else {
                break;
            }
            let_go = true;
            if self.counting == Counting::Device {
                // What was let go freed by the device before its memory is
                // read again (a device error is answered by the request's
                // own next wait).
                let _ = room.gpu.device.poll(wgpu::PollType::wait_indefinitely());
            }
        }
        self.drawn |= after;
        let_go
    }

    // In the helper, what the allocators keep of freed memory given back to
    // the system when the process holds more than the limit (a malloc_trim
    // takes milliseconds, so only then). The process's memory is read here
    // to give memory back, never to choose what is kept.
    pub fn give_back_over(&self, room: &Room) {
        if self.measured && crate::memory::held(room.gpu.allocated()) > self.limits.bytes {
            crate::memory::give_back();
        }
    }

    // Once no request waits (PROTOCOL.md, What is kept): the memory the
    // device freed given back, and in the helper what the allocators keep
    // of it where the process holds more than the limit (give_back_over).
    // After the helper's first reply that drew a picture, its overhead
    // measured, once: freed memory given back, then the process's memory
    // less what the count holds.
    pub fn release(&mut self, room: &Room) -> Result<(), DeviceError> {
        room.gpu.wait()?;
        if self.measured && self.drawn && !self.settled {
            crate::memory::give_back();
            let counted = self.counted(room) - self.overhead;
            self.overhead = crate::memory::held(room.gpu.allocated()).saturating_sub(counted);
            self.settled = true;
        } else {
            self.give_back_over(room);
        }
        Ok(())
    }
}

// A world to keep (PROTOCOL.md world, Renderer::world): its name, the
// page's height offset, the blueprint, the entities, and the kept world it
// is an edit of and whether that base stays kept beside it.
pub struct Upload {
    pub name: String,
    pub y_offset: i32,
    pub blueprint: Vec<u8>,
    pub entities: Vec<Value>,
    pub base: Option<String>,
    pub keep_base: bool,
}

// What keeping a world made: its scene's counts and times, the tiles meshed
// when it was applied to its base as an edit, and the store's tick of it.
pub struct Made {
    pub quads: usize,
    pub entity_quads: usize,
    pub tiles: usize,
    pub blocks: u64,
    pub bounds: ([i32; 3], [i32; 3]),
    pub bytes: u64,
    pub missing: Vec<String>,
    pub times: SceneTimes,
    pub meshed: Option<usize>,
    pub used: u64,
}

// Keeps a world and its whole scene (PROTOCOL.md, What is kept): an edit of
// a base whose lit scene is kept and that is not kept itself is patched,
// anything else read fresh. `between` runs after each of the scene's
// buffers is made (the live view's turn in-process).
pub fn keep_world(
    store: &mut Store,
    assets: &Assets,
    gpu: &Gpu,
    renderer: &Renderer,
    upload: Upload,
    between: &mut dyn FnMut(&Store),
) -> Result<Made, Failure> {
    let Upload {
        name,
        y_offset,
        blueprint,
        entities,
        base,
        keep_base,
    } = upload;
    if let Some(base) = &base {
        if !store.worlds.contains_key(base) {
            return Err(Failure::Other(format!("No world named {base} is kept")));
        }
        // The shown world is let go only by a new revision of itself.
        if store.pinned.as_ref() == Some(base) && *base != name && !keep_base {
            return Err(Failure::Other(format!("The world {base} is shown in the live view: an edit of it is kept under its own name, or with keepBase")));
        }
    }
    let used = store.tick();
    let kept = Kept {
        blueprint: Arc::new(blueprint),
        y_offset,
        entities,
        used,
    };
    let edited = match &base {
        Some(base)
            if !keep_base
                && store.worlds[base].y_offset == y_offset
                && store
                    .scenes
                    .get(&(base.clone(), None))
                    .is_some_and(|s| s.lit.is_some()) =>
        {
            let base_scene = store.scenes.remove(&(base.clone(), None)).unwrap();
            let base_kept = store.worlds.remove(base).unwrap();
            store.drop_world(base);
            Some((base_scene, base_kept))
        }
        _ => None,
    };
    if let (Some(base), false) = (&base, keep_base) {
        store.drop_world(base);
    }
    store.drop_world(&name);
    // Room made for the scene, and the world, as its buffers are made.
    let kept_bytes = kept.bytes();
    let mut room = |growing: Growing| {
        let extra = kept_bytes + growing.counted(store.counting);
        let room = Room {
            gpu,
            renderer,
            extra,
        };
        if store.shed(used, false, &room) {
            // What was let go freed by the device before more is made (a
            // device error is answered by the request's own next wait).
            let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        }
        store.give_back_over(&room);
        between(store);
    };
    let (mut scene, times, meshed) = match edited {
        Some((base_scene, base_kept)) => {
            let (scene, times, meshed) = patch_scene(
                assets,
                gpu,
                base_scene,
                &base_kept.blueprint,
                &kept,
                &mut room,
            )?;
            (scene, times, Some(meshed))
        }
        None => {
            let (scene, times) = make_scene(assets, gpu, &kept, None, &mut room)?;
            (scene, times, None)
        }
    };
    scene.used = used;
    let made = Made {
        quads: scene.quads(),
        entity_quads: scene.entity_quads,
        tiles: scene.tiles.len(),
        blocks: scene.blocks_count,
        bounds: scene.bounds,
        bytes: scene.bytes(),
        missing: scene.missing(),
        times,
        meshed,
        used,
    };
    store.put_world(&name, kept);
    store.put_scene((name, None), scene);
    Ok(made)
}

// Each shot's timings (PROTOCOL.md shots' reply), its encoded picture, and
// the store's tick of the call.
pub type Drawn = (Vec<Value>, Vec<Vec<u8>>, u64);

// Pictures of a kept world's shots and their timings (PROTOCOL.md shots):
// each shot drawn on this thread in order, its grid and encoding (JPEG at
// `quality`, or PNG for none) on rayon's threads, so the next shot draws
// while one encodes. `cancelled` is asked before each shot; `between` runs
// after each shot's draw and each buffer of a scene made for one (the live
// view's turn in-process). Answers the store's tick of the call with them.
#[allow(clippy::too_many_arguments)]
pub fn draw_shots(
    store: &mut Store,
    assets: &Assets,
    gpu: &Gpu,
    renderer: &Renderer,
    font: &Arc<Font>,
    name: &str,
    shots: &[Shot],
    supersample: u32,
    quality: Option<u8>,
    cancelled: &dyn Fn() -> bool,
    between: &mut dyn FnMut(&Store),
) -> Result<Drawn, Failure> {
    if !(1..=4).contains(&supersample) {
        return Err("supersample must be 1 to 4".into());
    }
    if !store.worlds.contains_key(name) {
        return Err(Failure::Other(format!("No world named {name} is kept")));
    }
    let used = store.tick();
    store.worlds.get_mut(name).unwrap().used = used;
    // The scenes the shots draw count as drawn by this call; then room
    // made for the picture targets the shots will make.
    for shot in shots {
        if let Some(scene) = store.scenes.get_mut(&(name.to_string(), shot.clip)) {
            scene.used = used;
        }
    }
    let sizes: Vec<(u32, u32)> = shots.iter().map(|s| (s.width, s.height)).collect();
    let extra = renderer.new_targets_bytes(gpu, &sizes, supersample, store.counting.new_whole());
    store.shed(
        used,
        false,
        &Room {
            gpu,
            renderer,
            extra,
        },
    );
    gpu.wait()?;
    let (done_tx, done_rx) = mpsc::channel::<(usize, Result<(Vec<u8>, f64, f64), String>)>();
    let mut timings: Vec<Value> = Vec::new();
    let mut started = Vec::new();
    for (i, shot) in shots.iter().enumerate() {
        if cancelled() {
            return Err(Failure::Cancelled);
        }
        let t0 = crate::now_ms();
        started.push(t0);
        let key = (name.to_string(), shot.clip);
        let mut scene_ms = 0.0;
        if !store.scenes.contains_key(&key) {
            // The world out of the store while its scene is made (room is
            // made in the store as it grows), then back.
            let kept = store.worlds.remove(name).expect("the world is kept");
            let kept_bytes = kept.bytes();
            let made = make_scene(assets, gpu, &kept, shot.clip, &mut |growing| {
                let extra = kept_bytes + growing.counted(store.counting);
                let room = Room {
                    gpu,
                    renderer,
                    extra,
                };
                if store.shed(used, false, &room) {
                    let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
                }
                store.give_back_over(&room);
                between(store);
            });
            store.worlds.insert(name.to_string(), kept);
            let (scene, times) = made?;
            scene_ms = times.total;
            store.put_scene(key.clone(), scene);
        }
        let used = store.tick();
        store.scenes.get_mut(&key).unwrap().used = used;
        let scene = &store.scenes[&key];
        let (rgba, times) = draw_shot(assets, gpu, renderer, scene, shot, supersample)?;
        timings.push(json!({ "width": shot.width, "height": shot.height, "timings": { "scene": crate::round2(scene_ms), "draw": crate::round2(times.draw_ms), "readback": crate::round2(times.readback_ms) } }));
        let grid = shot.grid.clone();
        let (w, h) = (shot.width, shot.height);
        let tx = done_tx.clone();
        let font = font.clone();
        rayon::spawn(move || {
            let t = crate::now_ms();
            let rgb = picture::finish(rgba, w, h, grid.as_ref(), &font);
            let grid_ms = crate::now_ms() - t;
            let t = crate::now_ms();
            let encoded = match quality {
                Some(q) => picture::jpeg(&rgb, w, h, q),
                None => picture::png(&rgb, w, h),
            };
            let _ = tx.send((
                i,
                encoded.map(|bytes| (bytes, grid_ms, crate::now_ms() - t)),
            ));
        });
        between(store);
    }
    drop(done_tx);
    let mut pictures: Vec<Option<Vec<u8>>> = vec![None; shots.len()];
    for (i, result) in done_rx {
        let (bytes, grid_ms, encode_ms) = result?;
        timings[i]["bytes"] = json!(bytes.len());
        timings[i]["timings"]["grid"] = json!(crate::round2(grid_ms));
        timings[i]["timings"]["encode"] = json!(crate::round2(encode_ms));
        timings[i]["timings"]["total"] = json!(crate::round2(crate::now_ms() - started[i]));
        pictures[i] = Some(bytes);
    }
    Ok((
        timings,
        pictures
            .into_iter()
            .map(|p| p.expect("every shot encoded"))
            .collect(),
        used,
    ))
}
