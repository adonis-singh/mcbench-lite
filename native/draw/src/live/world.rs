// The world the live view shows: a kept world (Renderer::world) pinned in
// the store (store.rs Store::pinned), so it is never let go while shown,
// does not count against `worldsKept`, and stays a world like any other: a
// base for the next revision's upload, drawn by `shots`. The engine's tick
// patches (`Ticked.changes`, the live contract's patch) are applied with the
// mesher's World::patch on rayon's threads, in order, and the tiles the
// patch answers are meshed there too; the render thread then writes only
// those tiles' quads into the scene's buffers (`install`). The world's
// blueprint with every patch applied (`Current`) is what the store keeps
// for it once a request reads it, so an upload with it as base is diffed
// against the world as it is, not as it was placed.

use crate::assets::Assets;
use crate::gpu::{DeviceError, Gpu};
use crate::scene::{
    Draw, Instance, NightLight, SecHeights, SectionCounts, SectionOut, TileOut, UnitQuad,
    INSTANCE_BYTES, NIGHT_LIGHT_BYTES, UNIT_QUAD_BYTES,
};
use crate::store::{self, GpuSlot, Lit, Scene, SectionLive, Translucent};
use mcbench_render::live::ViewKey;
use mcbench_render::Clip;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

// A box's lowest and highest corners.
pub type Bounds = ([i32; 3], [i32; 3]);

pub struct LiveWorld {
    // The kept world's name, the view it is, and its revision and tick.
    pub name: String,
    pub view: ViewKey,
    pub revision: u64,
    pub tick: u64,
    // The box framing fits, Minecraft's coordinates (Shown::bounds, then
    // each patch's).
    pub bounds: Clip,
    // Its blueprint with every patch applied, and whether the store's copy
    // is behind it. None while a batch of patches is on rayon's threads.
    pub current: Option<Current>,
    pub stale: bool,
}

// A blueprint (the engine's McbenchEngine.write format: palette entries,
// bounds, sections of 4096 palette indices) held open to take patches.
pub struct Current {
    // Each palette entry's bytes as the blueprint writes it.
    entries: Vec<Vec<u8>>,
    bounds: [i32; 6],
    sections: BTreeMap<[i32; 3], Vec<u16>>,
}

// A palette entry: its bytes, its id and its properties.
type Entry = (Vec<u8>, String, Vec<(String, String)>);

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    what: &'a str,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let b = self
            .bytes
            .get(self.at..self.at + n)
            .ok_or_else(|| format!("The {} ends early", self.what))?;
        self.at += n;
        Ok(b)
    }
    fn int(&mut self) -> Result<i32, String> {
        let b = self.take(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn short(&mut self) -> Result<u16, String> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
    fn utf(&mut self) -> Result<String, String> {
        let n = self.short()? as usize;
        let what = self.what;
        String::from_utf8(self.take(n)?.to_vec())
            .map_err(|_| format!("The {what} has a name that is not UTF-8"))
    }
    // A palette entry: its bytes, its id and properties.
    fn entry(&mut self) -> Result<Entry, String> {
        let start = self.at;
        let id = self.utf()?;
        let mut properties = Vec::new();
        for _ in 0..self.int()?.max(0) {
            properties.push((self.utf()?, self.utf()?));
        }
        Ok((self.bytes[start..self.at].to_vec(), id, properties))
    }
}

impl Current {
    pub fn read(bytes: &[u8]) -> Result<Current, String> {
        let mut r = Reader {
            bytes,
            at: 0,
            what: "blueprint",
        };
        let mut entries = Vec::new();
        for _ in 0..r.int()?.max(0) {
            entries.push(r.entry()?.0);
        }
        let mut bounds = [0; 6];
        for v in bounds.iter_mut() {
            *v = r.int()?;
        }
        let mut sections = BTreeMap::new();
        for _ in 0..r.int()?.max(0) {
            let at = [r.int()?, r.int()?, r.int()?];
            let cells = r
                .take(8192)?
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes(*c))
                .collect();
            sections.insert(at, cells);
        }
        if r.at != bytes.len() {
            return Err("The blueprint has trailing bytes".into());
        }
        Ok(Current {
            entries,
            bounds,
            sections,
        })
    }

    // A patch (its indices the stream's, which are this blueprint's): the
    // entries it adds, its bounds, its blocks.
    pub fn apply(&mut self, bytes: &[u8]) -> Result<(), String> {
        let mut r = Reader {
            bytes,
            at: 0,
            what: "patch",
        };
        for _ in 0..r.int()?.max(0) {
            let entry = r.entry()?.0;
            self.entries.push(entry);
        }
        for v in self.bounds.iter_mut() {
            *v = r.int()?;
        }
        let _columns = r.int()?;
        for _ in 0..r.int()?.max(0) {
            let (x, y, z) = (r.int()?, r.int()?, r.int()?);
            let value = r.short()?;
            let cells = self
                .sections
                .entry([x >> 4, y >> 4, z >> 4])
                .or_insert_with(|| vec![0; 4096]);
            cells[((y & 15) << 8 | (z & 15) << 4 | (x & 15)) as usize] = value;
        }
        Ok(())
    }

    // The blueprint's bytes; sections left all air are not written.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(self.entries.len() as i32).to_be_bytes());
        for e in &self.entries {
            out.extend_from_slice(e);
        }
        for v in self.bounds {
            out.extend_from_slice(&v.to_be_bytes());
        }
        let held: Vec<(&[i32; 3], &Vec<u16>)> = self
            .sections
            .iter()
            .filter(|(_, c)| c.iter().any(|&v| v != 0))
            .collect();
        out.extend_from_slice(&(held.len() as i32).to_be_bytes());
        for (at, cells) in held {
            for v in at {
                out.extend_from_slice(&v.to_be_bytes());
            }
            for v in cells.iter() {
                out.extend_from_slice(&v.to_be_bytes());
            }
        }
        out
    }
}

// What a batch of patches made, on rayon's threads: the world's tiles after
// it, any brand-new tiles meshed in full, the dirty 16x16x16 sections of
// existing tiles meshed per section, the deduplicated touched tiles (for
// stats), the blocks' bounds (Minecraft's heights), the batch's last revision
// and tick and its last entities, and how long World::patch and meshing took.
pub struct Patched {
    pub tiles: Vec<(i32, i32)>,
    pub meshed_tiles: Vec<((i32, i32), TileOut)>,
    pub meshed_sections: Vec<SectionOut>,
    pub touched: Vec<(i32, i32)>,
    pub bounds: Bounds,
    pub revision: u64,
    pub tick: u64,
    pub entities: Vec<u8>,
    pub apply_ms: f64,
    pub mesh_ms: f64,
}

// A patch waiting: its revision, tick, changes and entities.
pub type Waiting = (u64, u64, Vec<u8>, Vec<u8>);

fn section_sort_key(at: [i32; 3]) -> [i32; 3] {
    [at[0], at[2], at[1]]
}

fn free_tile_slots(scene: &mut Scene, gpu: &Gpu, at: (i32, i32)) {
    for d in 0..6 {
        scene.solid_unit[d].ranges.remove(&at);
        scene.cutout_unit[d].ranges.remove(&at);
        scene.cutout_inner_unit[d].ranges.remove(&at);
    }
    scene.arena.ranges.remove(&at);
    if let Some(old) = scene.geometry.remove(&at) {
        let had_blended = old.blended_count() > 0;
        for live in old.section_data {
            for d in 0..6 {
                scene.drop_dirty_light(0, d, live.solid[d]);
                scene.drop_dirty_light(1, d, live.cutout[d]);
                scene.drop_dirty_light(2, d, live.cutout_inner[d]);
                scene.solid_unit[d].free_slot(live.solid[d]);
                scene.cutout_unit[d].free_slot(live.cutout[d]);
                scene.cutout_inner_unit[d].free_slot(live.cutout_inner[d]);
            }
            scene.arena.free_slot(live.opaque);
        }
        if had_blended {
            if let Some(translucent) = scene.translucent.as_mut() {
                let _ = translucent.prepare_tile(gpu, at, &[]);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum BufKey {
    SolidQ(usize, usize),
    SolidL(usize, usize),
    CutoutQ(usize, usize),
    CutoutL(usize, usize),
    CutoutInnerQ(usize, usize),
    CutoutInnerL(usize, usize),
    Opaque(usize),
    Translucent(usize),
}

enum WritePayload {
    Quads(Vec<UnitQuad>),
    Lights(Vec<NightLight>),
    Instances(Vec<Instance>),
}

impl WritePayload {
    fn as_bytes(&self) -> &[u8] {
        match self {
            WritePayload::Quads(v) => bytemuck::cast_slice(v),
            WritePayload::Lights(v) => bytemuck::cast_slice(v),
            WritePayload::Instances(v) => bytemuck::cast_slice(v),
        }
    }
}

#[inline]
fn stamp_quads(quads: &mut [UnitQuad], sec_id: u32) {
    for uq in quads {
        uq.w1 = (uq.w1 & !0x3ffffu32) | sec_id;
    }
}

fn missing_names(indices: &[u32], names: &[String]) -> Vec<String> {
    indices
        .iter()
        .map(|&m| {
            names
                .get(m as usize)
                .cloned()
                .unwrap_or_else(|| format!("material {m}"))
        })
        .collect()
}

// The batch's meshing written into the scene, on the render thread: each
// changed 16x16x16 section reuses its GPU slot in place when it fits
// (skipping any quad/light/opaque substream whose hash is unchanged), flushes
// all dirty GPU writes in ONE coalesced non-blocking staging upload (safe
// while frames are in flight), and defers NightLight uploads while in Day mode.
pub fn install(
    scene: &mut Scene,
    gpu: &Gpu,
    assets: &Assets,
    y_offset: i32,
    mut patched: Patched,
    night: bool,
) -> Result<Option<crate::gpu::PendingUpload>, DeviceError> {
    let now: BTreeSet<(i32, i32)> = patched.tiles.iter().copied().collect();
    let removed: Vec<(i32, i32)> = scene
        .tiles
        .iter()
        .copied()
        .filter(|t| !now.contains(t))
        .collect();
    for at in removed {
        free_tile_slots(scene, gpu, at);
        scene.unit_layout_version += 1;
    }

    let meshed_tiles = std::mem::take(&mut patched.meshed_tiles);
    let meshed_sections = std::mem::take(&mut patched.meshed_sections);
    let mut staged: Vec<(BufKey, u64, WritePayload)> = Vec::new();
    let mut garbage: Vec<SectionOut> = Vec::new();

    // Install brand-new tiles (full-tile meshes) into the shared pools.
    if !meshed_tiles.is_empty() {
        scene.unit_layout_version += 1;
    }
    for (at, mut out) in meshed_tiles {
        free_tile_slots(scene, gpu, at);
        let mut geom = store::tile_geom(&mut out, &assets.names);
        scene.sections.stamp_tile(
            &geom.sections,
            &mut geom.section_data,
            &mut out.solid_quads,
            &mut out.cutout_quads,
            &mut out.cutout_inner_quads,
        );
        for (sec, live) in geom.sections.iter().zip(geom.section_data.iter_mut()) {
            for d in 0..6 {
                let so = sec.solid_off[d] as usize;
                let sl = sec.solid_len[d] as usize;
                if sl > 0 {
                    let (slot, _) =
                        scene.solid_unit[d].reserve_slot(gpu, GpuSlot::default(), sl as u32);
                    staged.push((
                        BufKey::SolidQ(d, slot.buf),
                        slot.off as u64 * UNIT_QUAD_BYTES as u64,
                        WritePayload::Quads(out.solid_quads[d][so..so + sl].to_vec()),
                    ));
                    if night {
                        staged.push((
                            BufKey::SolidL(d, slot.buf),
                            slot.off as u64 * NIGHT_LIGHT_BYTES as u64,
                            WritePayload::Lights(out.solid_lights[d][so..so + sl].to_vec()),
                        ));
                    } else {
                        scene.dirty_lights.insert(
                            (0, d, slot.buf, slot.off),
                            out.solid_lights[d][so..so + sl].to_vec(),
                        );
                    }
                    live.solid[d] = slot;
                }
                let co = sec.cutout_off[d] as usize;
                let cl = sec.cutout_len[d] as usize;
                if cl > 0 {
                    let (slot, _) =
                        scene.cutout_unit[d].reserve_slot(gpu, GpuSlot::default(), cl as u32);
                    staged.push((
                        BufKey::CutoutQ(d, slot.buf),
                        slot.off as u64 * UNIT_QUAD_BYTES as u64,
                        WritePayload::Quads(out.cutout_quads[d][co..co + cl].to_vec()),
                    ));
                    if night {
                        staged.push((
                            BufKey::CutoutL(d, slot.buf),
                            slot.off as u64 * NIGHT_LIGHT_BYTES as u64,
                            WritePayload::Lights(out.cutout_lights[d][co..co + cl].to_vec()),
                        ));
                    } else {
                        scene.dirty_lights.insert(
                            (1, d, slot.buf, slot.off),
                            out.cutout_lights[d][co..co + cl].to_vec(),
                        );
                    }
                    live.cutout[d] = slot;
                }
                let io = sec.cutout_inner_off[d] as usize;
                let il = sec.cutout_inner_len[d] as usize;
                if il > 0 {
                    let (slot, _) = scene.cutout_inner_unit[d].reserve_slot(
                        gpu,
                        GpuSlot::default(),
                        il as u32,
                    );
                    staged.push((
                        BufKey::CutoutInnerQ(d, slot.buf),
                        slot.off as u64 * UNIT_QUAD_BYTES as u64,
                        WritePayload::Quads(out.cutout_inner_quads[d][io..io + il].to_vec()),
                    ));
                    if night {
                        staged.push((
                            BufKey::CutoutInnerL(d, slot.buf),
                            slot.off as u64 * NIGHT_LIGHT_BYTES as u64,
                            WritePayload::Lights(out.cutout_inner_lights[d][io..io + il].to_vec()),
                        ));
                    } else {
                        scene.dirty_lights.insert(
                            (2, d, slot.buf, slot.off),
                            out.cutout_inner_lights[d][io..io + il].to_vec(),
                        );
                    }
                    live.cutout_inner[d] = slot;
                }
            }
            let oo = sec.opaque_off as usize;
            let ol = sec.opaque_len as usize;
            if ol > 0 {
                let (slot, _) = scene.arena.reserve_slot(gpu, GpuSlot::default(), ol as u32);
                staged.push((
                    BufKey::Opaque(slot.buf),
                    slot.off as u64 * INSTANCE_BYTES as u64,
                    WritePayload::Instances(out.opaque[oo..oo + ol].to_vec()),
                ));
                live.opaque = slot;
            }
        }
        if geom.blended_count() > 0 {
            let all_blended: Vec<(crate::scene::BlendedKey, Instance)> = geom
                .section_data
                .iter()
                .flat_map(|s| s.blended.iter().copied())
                .collect();
            let translucent = scene
                .translucent
                .get_or_insert_with(|| Translucent::empty(gpu, y_offset, assets.level));
            for (buf, offset, instances) in translucent.prepare_tile(gpu, at, &all_blended) {
                staged.push((
                    BufKey::Translucent(buf),
                    offset,
                    WritePayload::Instances(instances),
                ));
            }
        }
        geom.unit_contiguous = false;
        geom.opaque_contiguous = false;
        scene.geometry.insert(at, geom);
    }

    // Install dirty 16x16x16 sections of existing tiles in place.
    let mut meta_dirty: HashSet<(i32, i32)> = HashSet::new();
    let mut heights_dirty: HashSet<(i32, i32)> = HashSet::new();
    let mut translucent_dirty: BTreeSet<((i32, i32), [i32; 3])> = BTreeSet::new();
    for mut sec_out in meshed_sections {
        let tile = sec_out.tile;
        let Some(geom) = scene.geometry.get_mut(&tile) else {
            garbage.push(sec_out);
            continue;
        };
        let key = section_sort_key(sec_out.at);
        let pos = geom
            .sections
            .binary_search_by_key(&key, |s| section_sort_key(s.at));
        let empty = sec_out.is_empty();
        match pos {
            Ok(idx) if !empty && geom.sections[idx].digest == sec_out.digest => {
                garbage.push(sec_out);
                continue;
            }
            Err(_) if empty => {
                continue;
            }
            Ok(idx) if empty => {
                let _sec = geom.sections.remove(idx);
                let live = geom.section_data.remove(idx);
                for d in 0..6 {
                    if live.solid[d].len > 0
                        || live.cutout[d].len > 0
                        || live.cutout_inner[d].len > 0
                    {
                        geom.unit_contiguous = false;
                        scene.unit_layout_version += 1;
                    }
                    if live.solid[d].len > 0 {
                        scene
                            .dirty_lights
                            .remove(&(0, d, live.solid[d].buf, live.solid[d].off));
                    }
                    if live.cutout[d].len > 0 {
                        scene
                            .dirty_lights
                            .remove(&(1, d, live.cutout[d].buf, live.cutout[d].off));
                    }
                    if live.cutout_inner[d].len > 0 {
                        scene.dirty_lights.remove(&(
                            2,
                            d,
                            live.cutout_inner[d].buf,
                            live.cutout_inner[d].off,
                        ));
                    }
                    scene.solid_unit[d].free_slot(live.solid[d]);
                    scene.cutout_unit[d].free_slot(live.cutout[d]);
                    scene.cutout_inner_unit[d].free_slot(live.cutout_inner[d]);
                }
                if live.opaque.len > 0 {
                    geom.opaque_contiguous = false;
                }
                scene.arena.free_slot(live.opaque);
                for (bkey, _) in &live.blended {
                    translucent_dirty.insert((tile, bkey.0));
                }
                meta_dirty.insert(tile);
                if live.heights != SecHeights::default() {
                    heights_dirty.insert(tile);
                }
            }
            Ok(idx) => {
                let sec_id = scene.sections.intern(sec_out.at);
                let sec = &mut geom.sections[idx];
                let live = &mut geom.section_data[idx];
                live.sec_id = sec_id;
                let old_h = live.hashes;
                let new_h = sec_out.hashes;
                for d in 0..6 {
                    let old_s = live.solid[d];
                    let sq_len = sec_out.solid_quads[d].len() as u32;
                    let (new_s, same_s) = scene.solid_unit[d].reserve_slot(gpu, old_s, sq_len);
                    if !same_s {
                        geom.unit_contiguous = false;
                        scene.unit_layout_version += 1;
                        if old_s.len > 0 {
                            scene.dirty_lights.remove(&(0, d, old_s.buf, old_s.off));
                        }
                    }
                    if new_s.len > 0 {
                        if !same_s || new_h.solid_q[d] != old_h.solid_q[d] {
                            let mut sq = std::mem::take(&mut sec_out.solid_quads[d]);
                            stamp_quads(&mut sq, sec_id);
                            staged.push((
                                BufKey::SolidQ(d, new_s.buf),
                                new_s.off as u64 * UNIT_QUAD_BYTES as u64,
                                WritePayload::Quads(sq),
                            ));
                        }
                        if !same_s || new_h.solid_l[d] != old_h.solid_l[d] {
                            let sl = std::mem::take(&mut sec_out.solid_lights[d]);
                            if night {
                                staged.push((
                                    BufKey::SolidL(d, new_s.buf),
                                    new_s.off as u64 * NIGHT_LIGHT_BYTES as u64,
                                    WritePayload::Lights(sl),
                                ));
                            } else {
                                scene.dirty_lights.insert((0, d, new_s.buf, new_s.off), sl);
                            }
                        }
                    }
                    live.solid[d] = new_s;
                    sec.solid_len[d] = new_s.len;

                    let old_c = live.cutout[d];
                    let cq_len = sec_out.cutout_quads[d].len() as u32;
                    let (new_c, same_c) = scene.cutout_unit[d].reserve_slot(gpu, old_c, cq_len);
                    if !same_c {
                        geom.unit_contiguous = false;
                        scene.unit_layout_version += 1;
                        if old_c.len > 0 {
                            scene.dirty_lights.remove(&(1, d, old_c.buf, old_c.off));
                        }
                    }
                    if new_c.len > 0 {
                        if !same_c || new_h.cutout_q[d] != old_h.cutout_q[d] {
                            let mut cq = std::mem::take(&mut sec_out.cutout_quads[d]);
                            stamp_quads(&mut cq, sec_id);
                            staged.push((
                                BufKey::CutoutQ(d, new_c.buf),
                                new_c.off as u64 * UNIT_QUAD_BYTES as u64,
                                WritePayload::Quads(cq),
                            ));
                        }
                        if !same_c || new_h.cutout_l[d] != old_h.cutout_l[d] {
                            let cl = std::mem::take(&mut sec_out.cutout_lights[d]);
                            if night {
                                staged.push((
                                    BufKey::CutoutL(d, new_c.buf),
                                    new_c.off as u64 * NIGHT_LIGHT_BYTES as u64,
                                    WritePayload::Lights(cl),
                                ));
                            } else {
                                scene.dirty_lights.insert((1, d, new_c.buf, new_c.off), cl);
                            }
                        }
                    }
                    live.cutout[d] = new_c;
                    sec.cutout_len[d] = new_c.len;

                    let old_ci = live.cutout_inner[d];
                    let iq_len = sec_out.cutout_inner_quads[d].len() as u32;
                    let (new_ci, same_ci) =
                        scene.cutout_inner_unit[d].reserve_slot(gpu, old_ci, iq_len);
                    if !same_ci {
                        geom.unit_contiguous = false;
                        scene.unit_layout_version += 1;
                        if old_ci.len > 0 {
                            scene.dirty_lights.remove(&(2, d, old_ci.buf, old_ci.off));
                        }
                    }
                    if new_ci.len > 0 {
                        if !same_ci || new_h.cutout_inner_q[d] != old_h.cutout_inner_q[d] {
                            let mut iq = std::mem::take(&mut sec_out.cutout_inner_quads[d]);
                            stamp_quads(&mut iq, sec_id);
                            staged.push((
                                BufKey::CutoutInnerQ(d, new_ci.buf),
                                new_ci.off as u64 * UNIT_QUAD_BYTES as u64,
                                WritePayload::Quads(iq),
                            ));
                        }
                        if !same_ci || new_h.cutout_inner_l[d] != old_h.cutout_inner_l[d] {
                            let il = std::mem::take(&mut sec_out.cutout_inner_lights[d]);
                            if night {
                                staged.push((
                                    BufKey::CutoutInnerL(d, new_ci.buf),
                                    new_ci.off as u64 * NIGHT_LIGHT_BYTES as u64,
                                    WritePayload::Lights(il),
                                ));
                            } else {
                                scene
                                    .dirty_lights
                                    .insert((2, d, new_ci.buf, new_ci.off), il);
                            }
                        }
                    }
                    live.cutout_inner[d] = new_ci;
                    sec.cutout_inner_len[d] = new_ci.len;
                }
                let oq_len = sec_out.opaque.len() as u32;
                let (new_o, same_o) = scene.arena.reserve_slot(gpu, live.opaque, oq_len);
                if !same_o {
                    geom.opaque_contiguous = false;
                }
                if new_o.len > 0 && (!same_o || new_h.opaque != old_h.opaque) {
                    let oq = std::mem::take(&mut sec_out.opaque);
                    staged.push((
                        BufKey::Opaque(new_o.buf),
                        new_o.off as u64 * INSTANCE_BYTES as u64,
                        WritePayload::Instances(oq),
                    ));
                }
                live.opaque = new_o;
                sec.opaque_len = new_o.len;
                live.blocks = std::mem::take(&mut sec_out.blocks);
                live.hashes = new_h;
                if live.blended != sec_out.blended {
                    for (bkey, _) in &live.blended {
                        translucent_dirty.insert((tile, bkey.0));
                    }
                    for (bkey, _) in &sec_out.blended {
                        translucent_dirty.insert((tile, bkey.0));
                    }
                    live.blended = std::mem::take(&mut sec_out.blended);
                }
                sec.blended_len = live.blended.len() as u32;
                live.missing = missing_names(&sec_out.missing, &assets.names);
                sec.missing_len = live.missing.len() as u32;
                sec.aabb_min = sec_out.aabb_min;
                sec.aabb_max = sec_out.aabb_max;
                sec.opaque_bounds = sec_out.opaque_bounds;
                sec.cutout_mip2_opaque = sec_out.cutout_mip2_opaque;
                sec.digest = sec_out.digest;
                if live.heights != sec_out.heights {
                    live.heights = std::mem::take(&mut sec_out.heights);
                    heights_dirty.insert(tile);
                }
                meta_dirty.insert(tile);
                garbage.push(sec_out);
            }
            Err(idx) => {
                let sec_id = scene.sections.stamp_section(
                    sec_out.at,
                    &mut sec_out.solid_quads,
                    &mut sec_out.cutout_quads,
                    &mut sec_out.cutout_inner_quads,
                );
                scene.unit_layout_version += 1;
                let mut solid = [GpuSlot::default(); 6];
                let mut cutout = [GpuSlot::default(); 6];
                let mut cutout_inner = [GpuSlot::default(); 6];
                let mut solid_len = [0u32; 6];
                let mut cutout_len = [0u32; 6];
                let mut cutout_inner_len = [0u32; 6];
                for d in 0..6 {
                    if !sec_out.solid_quads[d].is_empty() {
                        let sq = std::mem::take(&mut sec_out.solid_quads[d]);
                        let sl = std::mem::take(&mut sec_out.solid_lights[d]);
                        let (slot, _) = scene.solid_unit[d].reserve_slot(
                            gpu,
                            GpuSlot::default(),
                            sq.len() as u32,
                        );
                        staged.push((
                            BufKey::SolidQ(d, slot.buf),
                            slot.off as u64 * UNIT_QUAD_BYTES as u64,
                            WritePayload::Quads(sq),
                        ));
                        if night {
                            staged.push((
                                BufKey::SolidL(d, slot.buf),
                                slot.off as u64 * NIGHT_LIGHT_BYTES as u64,
                                WritePayload::Lights(sl),
                            ));
                        } else {
                            scene.dirty_lights.insert((0, d, slot.buf, slot.off), sl);
                        }
                        solid[d] = slot;
                        solid_len[d] = slot.len;
                        geom.unit_contiguous = false;
                    }
                    if !sec_out.cutout_quads[d].is_empty() {
                        let cq = std::mem::take(&mut sec_out.cutout_quads[d]);
                        let cl = std::mem::take(&mut sec_out.cutout_lights[d]);
                        let (slot, _) = scene.cutout_unit[d].reserve_slot(
                            gpu,
                            GpuSlot::default(),
                            cq.len() as u32,
                        );
                        staged.push((
                            BufKey::CutoutQ(d, slot.buf),
                            slot.off as u64 * UNIT_QUAD_BYTES as u64,
                            WritePayload::Quads(cq),
                        ));
                        if night {
                            staged.push((
                                BufKey::CutoutL(d, slot.buf),
                                slot.off as u64 * NIGHT_LIGHT_BYTES as u64,
                                WritePayload::Lights(cl),
                            ));
                        } else {
                            scene.dirty_lights.insert((1, d, slot.buf, slot.off), cl);
                        }
                        cutout[d] = slot;
                        cutout_len[d] = slot.len;
                        geom.unit_contiguous = false;
                    }
                    if !sec_out.cutout_inner_quads[d].is_empty() {
                        let iq = std::mem::take(&mut sec_out.cutout_inner_quads[d]);
                        let il = std::mem::take(&mut sec_out.cutout_inner_lights[d]);
                        let (slot, _) = scene.cutout_inner_unit[d].reserve_slot(
                            gpu,
                            GpuSlot::default(),
                            iq.len() as u32,
                        );
                        staged.push((
                            BufKey::CutoutInnerQ(d, slot.buf),
                            slot.off as u64 * UNIT_QUAD_BYTES as u64,
                            WritePayload::Quads(iq),
                        ));
                        if night {
                            staged.push((
                                BufKey::CutoutInnerL(d, slot.buf),
                                slot.off as u64 * NIGHT_LIGHT_BYTES as u64,
                                WritePayload::Lights(il),
                            ));
                        } else {
                            scene.dirty_lights.insert((2, d, slot.buf, slot.off), il);
                        }
                        cutout_inner[d] = slot;
                        cutout_inner_len[d] = slot.len;
                        geom.unit_contiguous = false;
                    }
                }
                let opaque = if !sec_out.opaque.is_empty() {
                    geom.opaque_contiguous = false;
                    let oq = std::mem::take(&mut sec_out.opaque);
                    let (slot, _) =
                        scene
                            .arena
                            .reserve_slot(gpu, GpuSlot::default(), oq.len() as u32);
                    staged.push((
                        BufKey::Opaque(slot.buf),
                        slot.off as u64 * INSTANCE_BYTES as u64,
                        WritePayload::Instances(oq),
                    ));
                    slot
                } else {
                    GpuSlot::default()
                };
                for (bkey, _) in &sec_out.blended {
                    translucent_dirty.insert((tile, bkey.0));
                }
                let missing = missing_names(&sec_out.missing, &assets.names);
                if sec_out.heights != SecHeights::default() {
                    heights_dirty.insert(tile);
                }
                let counts = SectionCounts {
                    at: sec_out.at,
                    aabb_min: sec_out.aabb_min,
                    aabb_max: sec_out.aabb_max,
                    solid_off: [0; 6],
                    solid_len,
                    cutout_off: [0; 6],
                    cutout_len,
                    cutout_inner_off: [0; 6],
                    cutout_inner_len,
                    opaque_off: 0,
                    opaque_len: opaque.len,
                    blended_off: 0,
                    blended_len: sec_out.blended.len() as u32,
                    missing_off: 0,
                    missing_len: missing.len() as u32,
                    opaque_bounds: sec_out.opaque_bounds,
                    cutout_mip2_opaque: sec_out.cutout_mip2_opaque,
                    digest: sec_out.digest,
                };
                let live = SectionLive {
                    sec_id,
                    solid,
                    cutout,
                    cutout_inner,
                    opaque,
                    blocks: std::mem::take(&mut sec_out.blocks),
                    blended: std::mem::take(&mut sec_out.blended),
                    missing,
                    heights: std::mem::take(&mut sec_out.heights),
                    hashes: sec_out.hashes,
                };
                geom.sections.insert(idx, counts);
                geom.section_data.insert(idx, live);
                meta_dirty.insert(tile);
                garbage.push(sec_out);
            }
        }
    }

    for tile in meta_dirty {
        if let Some(geom) = scene.geometry.get_mut(&tile) {
            geom.recompute_meta();
        }
    }
    for tile in heights_dirty {
        if let Some(geom) = scene.geometry.get_mut(&tile) {
            geom.rebuild_heights(tile);
        }
    }
    if !translucent_dirty.is_empty() {
        let translucent = scene
            .translucent
            .get_or_insert_with(|| Translucent::empty(gpu, y_offset, assets.level));
        let mut scratch: Vec<(crate::scene::BlendedKey, Instance)> = Vec::new();
        for (tile, mc_at) in translucent_dirty {
            let Some(geom) = scene.geometry.get(&tile) else {
                let _ = translucent.prepare_section(gpu, tile, mc_at, &[]);
                continue;
            };
            let prepared = if y_offset.rem_euclid(16) == 0 {
                let page_at = [mc_at[0], mc_at[1] - y_offset.div_euclid(16), mc_at[2]];
                let key = section_sort_key(page_at);
                match geom
                    .sections
                    .binary_search_by_key(&key, |s| section_sort_key(s.at))
                {
                    Ok(idx) => translucent.prepare_section(
                        gpu,
                        tile,
                        mc_at,
                        &geom.section_data[idx].blended,
                    ),
                    Err(_) => translucent.prepare_section(gpu, tile, mc_at, &[]),
                }
            } else {
                scratch.clear();
                for (sec, live) in geom.sections.iter().zip(geom.section_data.iter()) {
                    if sec.at[0] == mc_at[0] && sec.at[2] == mc_at[2] {
                        for &item in &live.blended {
                            if item.0 .0 == mc_at {
                                scratch.push(item);
                            }
                        }
                    }
                }
                translucent.prepare_section(gpu, tile, mc_at, &scratch)
            };
            if let Some((buf, offset, instances)) = prepared {
                staged.push((
                    BufKey::Translucent(buf),
                    offset,
                    WritePayload::Instances(instances),
                ));
            }
        }
    }

    if night && !scene.dirty_lights.is_empty() {
        for ((kind, dir, buf_idx, off), lights) in scene.dirty_lights.drain() {
            if lights.is_empty() {
                continue;
            }
            let key = match kind {
                0 => BufKey::SolidL(dir, buf_idx),
                1 => BufKey::CutoutL(dir, buf_idx),
                _ => BufKey::CutoutInnerL(dir, buf_idx),
            };
            staged.push((
                key,
                off as u64 * NIGHT_LIGHT_BYTES as u64,
                WritePayload::Lights(lights),
            ));
        }
    }

    let pending_upload = if !staged.is_empty() {
        let writes: Vec<(&wgpu::Buffer, u64, &[u8])> = staged
            .iter()
            .map(|(k, off, payload)| {
                let buf = match *k {
                    BufKey::SolidQ(d, b) => &scene.solid_unit[d].batches.buffers[b].0,
                    BufKey::SolidL(d, b) => &scene.solid_unit[d].batches.buffers[b].1,
                    BufKey::CutoutQ(d, b) => &scene.cutout_unit[d].batches.buffers[b].0,
                    BufKey::CutoutL(d, b) => &scene.cutout_unit[d].batches.buffers[b].1,
                    BufKey::CutoutInnerQ(d, b) => &scene.cutout_inner_unit[d].batches.buffers[b].0,
                    BufKey::CutoutInnerL(d, b) => &scene.cutout_inner_unit[d].batches.buffers[b].1,
                    BufKey::Opaque(b) => &scene.arena.batches.buffers[b].0,
                    BufKey::Translucent(b) => {
                        &scene.translucent.as_ref().expect("translucent").batches.buffers[b].0
                    }
                };
                (buf, *off, payload.as_bytes())
            })
            .collect();
        crate::gpu::build_pending_upload(gpu, &writes)
    } else {
        None
    };

    scene.sections.sync_gpu(gpu);
    scene.tiles = patched.tiles;
    let (lo, hi) = patched.bounds;
    scene.bounds = (
        [lo[0], lo[1] - y_offset, lo[2]],
        [hi[0], hi[1] - y_offset, hi[2]],
    );
    if staged.len() + garbage.len() > 8 {
        rayon::spawn(move || {
            drop(staged);
            drop(garbage);
        });
    }
    Ok(pending_upload)
}

// One patch (the engine's bytes, read as World::patch reads them) on the
// shown world: its palette indices are the stream's, the blueprint's and
// then those the patches add; the world's palette maps the blueprint's
// through `lit.map` (an edit of a base keeps the base's indices) and takes
// each added entry at its end. Answers the patch in the world's indices
// and the bounds it carries.
pub fn translate(
    bytes: &[u8],
    lit: &mut Lit,
    pack: &mcbench_renderer::pack::Pack,
) -> Result<(Vec<u8>, Bounds), String> {
    let mut r = Reader {
        bytes,
        at: 0,
        what: "patch",
    };
    let world_len = lit.states.len();
    let stream_len = lit.map.len();
    let mut states = Vec::new();
    for _ in 0..r.int()?.max(0) {
        let (_, id, properties) = r.entry()?;
        states.push(pack.state(&id, &properties)?);
    }
    let mut bounds = [0i32; 6];
    for v in bounds.iter_mut() {
        *v = r.int()?;
    }
    let _columns = r.int()?;
    let count = r.int()?;
    let mut out = bytes.to_vec();
    for _ in 0..count.max(0) {
        r.take(12)?;
        let at = r.at;
        let value = r.short()? as usize;
        let world = if value < stream_len {
            lit.map[value] as usize
        } else if value < stream_len + states.len() {
            world_len + value - stream_len
        } else {
            return Err("The patch has a block outside its palette or bounds".into());
        };
        let world = u16::try_from(world).map_err(|_| "The world's palette is full".to_string())?;
        out[at..at + 2].copy_from_slice(&world.to_be_bytes());
    }
    if r.at != bytes.len() {
        return Err("The patch has trailing bytes".into());
    }
    for (i, state) in states.into_iter().enumerate() {
        lit.map.push((world_len + i) as u16);
        lit.states.push(state);
    }
    Ok((
        out,
        (
            [bounds[0], bounds[1], bounds[2]],
            [bounds[3], bounds[4], bounds[5]],
        ),
    ))
}

// The bounds a patch carries (its blocks' after it, Minecraft's
// coordinates), read past the palette entries it adds.
pub fn patch_bounds(bytes: &[u8]) -> Result<Bounds, String> {
    let mut r = Reader {
        bytes,
        at: 0,
        what: "patch",
    };
    for _ in 0..r.int()?.max(0) {
        r.entry()?;
    }
    let mut b = [0i32; 6];
    for v in b.iter_mut() {
        *v = r.int()?;
    }
    Ok(([b[0], b[1], b[2]], [b[3], b[4], b[5]]))
}

// Patches applied in order to the lit world and to its blueprint, and only
// the new tiles and dirty 16x16x16 sections they answer meshed (rayon's
// threads). A patch the world refuses changes nothing and fails the batch
// with its sentence; the patches before it stay applied.
pub fn apply(
    lit: &mut Lit,
    current: &mut Current,
    assets: &Assets,
    y_offset: i32,
    patches: &[Waiting],
) -> Result<Patched, String> {
    let mut dirty_tiles: BTreeSet<(i32, i32)> = BTreeSet::new();
    let mut new_tiles: BTreeSet<(i32, i32)> = BTreeSet::new();
    let mut dirty_sections: HashMap<((i32, i32), [i32; 3]), bool> = HashMap::new();
    let mut bounds = ([0; 3], [0; 3]);
    let t = crate::now_ms();
    for (_, _, bytes, _) in patches {
        // The map and states are put back if the world refuses the patch.
        let (map, states) = (lit.map.len(), lit.states.len());
        let (translated, b) = translate(bytes, lit, &assets.pack)?;
        match lit.world.patch_sections(&assets.pack, &translated, y_offset) {
            Ok(dp) => {
                dirty_tiles.extend(dp.tiles);
                new_tiles.extend(dp.new_tiles);
                for (tile, secs) in dp.sections {
                    for (sec, geom_changed) in secs {
                        *dirty_sections.entry((tile, sec)).or_default() |= geom_changed;
                    }
                }
            }
            Err(e) => {
                lit.map.truncate(map);
                lit.states.truncate(states);
                return Err(format!(
                    "The live world could not take a tick's changes: {e}"
                ));
            }
        }
        current.apply(bytes)?;
        bounds = b;
    }
    let apply_ms = crate::now_ms() - t;
    let t = crate::now_ms();
    let tiles = mcbench_renderer::mesh::tiles(&lit.world);
    let full_tiles: Vec<(i32, i32)> = new_tiles
        .iter()
        .copied()
        .filter(|at| tiles.binary_search(at).is_ok())
        .collect();
    for &at in &full_tiles {
        lit.sec_cache.invalidate_tile(at);
    }
    let mut full_items: Vec<((i32, i32), [i32; 3])> = Vec::new();
    let mut reshade_keys: Vec<((i32, i32), [i32; 3])> = Vec::new();
    for ((tile, sec), geom_changed) in dirty_sections {
        if new_tiles.contains(&tile) || tiles.binary_search(&tile).is_err() {
            lit.sec_cache.invalidate(&(tile, sec));
            continue;
        }
        if geom_changed {
            lit.sec_cache.invalidate(&(tile, sec));
            full_items.push((tile, sec));
        } else if lit.sec_cache.get(&(tile, sec)).is_some() {
            reshade_keys.push((tile, sec));
        } else {
            full_items.push((tile, sec));
        }
    }
    let touched: Vec<(i32, i32)> = dirty_tiles
        .into_iter()
        .filter(|at| tiles.binary_search(at).is_ok())
        .collect();
    let draw = Draw {
        pack: &assets.pack,
        facts: &assets.facts,
        y_offset,
    };
    let meshed_tiles = if full_tiles.is_empty() {
        Vec::new()
    } else {
        let outs = draw.tiles(&lit.world, &assets.names, &assets.atlas, &full_tiles);
        full_tiles.into_iter().zip(outs).collect()
    };
    let (meshed_sections, new_cached) = {
        let reshade_refs: Vec<&crate::scene::CachedSection> = reshade_keys
            .iter()
            .filter_map(|k| lit.sec_cache.get(k))
            .collect();
        draw.sections_mixed(
            &lit.world,
            &assets.names,
            &assets.atlas,
            &full_items,
            &reshade_refs,
        )
    };
    for c in new_cached {
        lit.sec_cache.insert(c);
    }
    let (revision, tick, _, entities) = patches.last().expect("a batch holds a patch");
    // Warm the entity capture & atlas off the render thread when a tick carries
    // at least one entity JSON object.
    if entities.iter().any(|&b| b == b'{') {
        let _ = assets.entity();
    }
    Ok(Patched {
        tiles,
        meshed_tiles,
        meshed_sections,
        touched,
        bounds,
        revision: *revision,
        tick: *tick,
        entities: entities.clone(),
        apply_ms,
        mesh_ms: crate::now_ms() - t,
    })
}

// The shown world's scene made again from its lit world on a new device (a
// lost device's recreate): nothing is read from the core.
pub fn remesh(
    old: &Scene,
    lit: &Lit,
    entities: &[serde_json::Value],
    y_offset: i32,
    assets: &Assets,
    gpu: &Gpu,
) -> Result<Scene, crate::gpu::Failure> {
    let (lo, hi) = old.bounds;
    let bounds = (
        [lo[0], lo[1] + y_offset, lo[2]],
        [hi[0], hi[1] + y_offset, hi[2]],
    );
    let mut times = store::SceneTimes::default();
    let scene = store::mesh_world(
        assets,
        gpu,
        &lit.world,
        y_offset,
        entities,
        None,
        bounds,
        old.blocks_count,
        &mut |_| {},
        &mut times,
    )?;
    Ok(scene)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blueprint_reads_takes_a_patch_and_writes_back() {
        // Palette air and one entry; one section with a block.
        let mut b = Vec::new();
        b.extend_from_slice(&2i32.to_be_bytes());
        for id in ["minecraft:air", "minecraft:stone"] {
            b.extend_from_slice(&(id.len() as u16).to_be_bytes());
            b.extend_from_slice(id.as_bytes());
            b.extend_from_slice(&0i32.to_be_bytes());
        }
        for v in [0i32, 0, 0, 0, 0, 0] {
            b.extend_from_slice(&v.to_be_bytes());
        }
        b.extend_from_slice(&1i32.to_be_bytes());
        for v in [0i32, 0, 0] {
            b.extend_from_slice(&v.to_be_bytes());
        }
        let mut cells = vec![0u8; 8192];
        cells[1] = 1;
        b.extend_from_slice(&cells);
        let mut c = Current::read(&b).unwrap();
        assert_eq!(c.bytes(), b);
        // A patch removing the block and placing it at x 17 (another section).
        let mut p = Vec::new();
        p.extend_from_slice(&0i32.to_be_bytes());
        for v in [17i32, 0, 0, 17, 0, 0] {
            p.extend_from_slice(&v.to_be_bytes());
        }
        p.extend_from_slice(&1i32.to_be_bytes());
        p.extend_from_slice(&2i32.to_be_bytes());
        for (x, v) in [(0i32, 0u16), (17, 1)] {
            for w in [x, 0, 0] {
                p.extend_from_slice(&w.to_be_bytes());
            }
            p.extend_from_slice(&v.to_be_bytes());
        }
        c.apply(&p).unwrap();
        let again = Current::read(&c.bytes()).unwrap();
        assert_eq!(
            again.sections.len(),
            1,
            "the emptied section is not written"
        );
        assert_eq!(again.sections[&[1, 0, 0]][1], 1);
        assert_eq!(again.bounds, [17, 0, 0, 17, 0, 0]);
    }
}
