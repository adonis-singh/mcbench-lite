// BlueprintWorld (scripts/McbenchBlueMapReference.java): a blueprint
// (McbenchEngine.write) as a world, its blocks at their Minecraft
// coordinates and the light Minecraft's rules give them in the void. (What
// BlueMap makes of it through its block cache and render mask is in mesh.rs.)
//
// The world is kept by 16x16x16 section over the lit volume, so its memory
// follows the sections a blueprint has rather than its bounding box: blocks
// only where a section holds one, and light only where it is not what empty
// space gives. The light is the one fixpoint of Minecraft's propagation over
// the whole volume (what a relight of every cell from zero computes), found
// by computing only where it can differ from these rules:
//   - A column's sky light is 15 from the top down to the first block that
//     stops it (its `open` height), and below that only where light spreads.
//   - Block light reaches 14 blocks, so it is zero beyond the sections next
//     to one holding a block (those are `near`).
//   - A section that is not near has no block within 16 of any of its
//     cells, so its sky light is 15 less the distance to the nearest column
//     open to the sky at its height, the same at every height of it.
// Near sections are relit cell by cell, taking the light of every other cell
// as these rules give it.
//
// The lit volume is the bounds and MARGIN past them (16 below), and a
// volume larger than that holds the same light in every cell they share: the
// cells past MARGIN are 15 or more from every block, so a column there is
// open to the sky and holds no block light, and below the blocks every
// height holds the same air, so a cell 16 or more below the lowest block has
// the light of the cell above it. That is how a patch grows or shrinks the
// world (`resize`) without relighting it.

use crate::pack::Pack;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const MARGIN: i32 = 15;
// Light of level 15 or less reaches 14 blocks sideways (every step costs
// at least 1 and a level of 0 spreads nothing); a patch relights the
// columns within this many of a change, so the columns beside them are 17
// or more from every change and keep their light.
const REACH: i32 = 16;
// Direction order: down, up, north, south, west, east.
#[cfg(test)]
const STEPS: [[i32; 3]; 6] = [[0, -1, 0], [0, 1, 0], [0, 0, -1], [0, 0, 1], [-1, 0, 0], [1, 0, 0]];
const OPPOSITE: [usize; 6] = [1, 0, 3, 2, 5, 4];
const SIDES: [[i32; 2]; 4] = [[-1, 0], [1, 0], [0, -1], [0, 1]];

#[derive(Clone, Copy, PartialEq)]
pub struct Mask {
    pub min_x: i32,
    pub max_x: i32,
    pub min_z: i32,
    pub max_z: i32,
}

impl Mask {
    pub fn contains(&self, x: i32, z: i32) -> bool {
        x >= self.min_x && x <= self.max_x && z >= self.min_z && z <= self.max_z
    }
}

// One kind of light over a section, by cell index (y << 8 | z << 4 | x).
// Only the cells inside the lit volume mean anything.
#[derive(Clone)]
enum Level {
    Uniform(i8),
    // The same at every height: by column (z << 4 | x).
    Columns(Arc<[i8; 256]>),
    Cells(Box<[i8; 4096]>),
}

impl Level {
    #[inline(always)]
    fn get(&self, at: usize) -> i8 {
        match self {
            Level::Uniform(value) => *value,
            Level::Columns(map) => map[at & 255],
            Level::Cells(cells) => cells[at],
        }
    }

    fn cells(&mut self) -> &mut [i8; 4096] {
        if !matches!(self, Level::Cells(_)) {
            let mut cells = Box::new([0i8; 4096]);
            for (at, cell) in cells.iter_mut().enumerate() {
                *cell = self.get(at);
            }
            *self = Level::Cells(cells);
        }
        match self {
            Level::Cells(cells) => cells,
            _ => unreachable!(),
        }
    }

    fn is(&self, value: i8) -> bool {
        matches!(self, Level::Uniform(v) if *v == value)
    }

    fn by_column(&self) -> bool {
        !matches!(self, Level::Cells(_))
    }

    fn same_as(&self, other: &Level) -> bool {
        match (self, other) {
            (Level::Uniform(a), Level::Uniform(b)) => a == b,
            (Level::Columns(a), Level::Columns(b)) => Arc::ptr_eq(a, b) || a == b,
            (Level::Cells(a), Level::Cells(b)) => a == b,
            _ => false,
        }
    }
}

// What light reads of the state Minecraft lights a palette entry as (from
// the block table, through the pack): the light it emits, the light it
// blocks, and the face shapes light is tested through, down, up, north,
// south, west, east. A world keeps one per palette entry, so the cells it
// relights read a small table rather than the pack's states.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Lit {
    emission: u8,
    light_block: u8,
    faces: [u8; 6],
}

impl Lit {
    fn of(pack: &Pack, state: u32) -> Lit {
        let state = &pack.states[state as usize];
        Lit { emission: state.emission, light_block: state.light_block, faces: pack.face_sets[state.faces as usize] }
    }
}

struct Section {
    blocks: Option<Box<[u16; 4096]>>,
    sky: Level,
    glow: Level,
    // This section or one of the 26 around it holds blocks.
    near: bool,
    // All 4096 cells and their 6-neighbors lie strictly inside the lit volume.
    strict_interior: bool,
}

impl Section {
    fn open() -> Section {
        Section { blocks: None, sky: Level::Uniform(15), glow: Level::Uniform(0), near: false, strict_interior: false }
    }

    // Air in open sky with no block light.
    fn plain(&self) -> bool {
        self.blocks.is_none() && self.sky.is(15) && self.glow.is(0)
    }
}

#[derive(Default)]
struct GlowScratch {
    saved_gen: Vec<u32>,
    gen: u32,
    slab_pool: Vec<Box<[i8; 4096]>>,
    saved: Vec<(usize, i32, i32, i32, Level)>,
    dec_buckets: [Vec<u64>; 16],
    reseed_emitters: Vec<(u64, i8)>,
    reseed_border: Vec<u64>,
    inc_buckets: [Vec<u64>; 16],
}

pub struct World {
    // The blueprint's bounds (min x, y, z, max x, y, z).
    bounds: [i32; 6],
    // The state BlueMap sees per palette entry (entry 0 is always air), and
    // the light of the state Minecraft lights it as (entry 0 as the
    // blueprint names it).
    palette: Vec<u32>,
    lit: Vec<Lit>,
    min_x: i32,
    min_y: i32,
    min_z: i32,
    size_x: i32,
    size_y: i32,
    size_z: i32,
    // The sections over the lit volume, by section x, then z, then y (a
    // chunk column's sections follow one another).
    section_min: [i32; 3],
    section_size: [i32; 3],
    sections: Vec<Section>,
    // Per column of the volume (z-major): the lowest height that sky light
    // reaches straight down from the top (level 15 from there up).
    open: Vec<i32>,
    // Built chunk columns, sorted, each with its 256 column spans (max, min).
    pub columns: Vec<(i32, i32)>,
    spans: Vec<[(i32, i32); 256]>,
    pub mask: Mask,
    // The columns the last patch relit.
    pub relit: usize,
    glow_scratch: GlowScratch,
}

struct Input<'a> {
    what: &'static str,
    bytes: &'a [u8],
    at: usize,
    // A read failed for want of bytes.
    early: bool,
}

impl<'a> Input<'a> {
    fn new(what: &'static str, bytes: &'a [u8]) -> Input<'a> {
        Input { what, bytes, at: 0, early: false }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.at + n > self.bytes.len() {
            self.early = true;
            return Err(format!("The {} ends early", self.what));
        }
        let slice = &self.bytes[self.at..self.at + n];
        self.at += n;
        Ok(slice)
    }
    fn int(&mut self) -> Result<i32, String> {
        let b = self.take(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    // DataOutput.writeUTF; Minecraft's names are ASCII, where it is UTF-8.
    fn utf(&mut self) -> Result<String, String> {
        let b = self.take(2)?;
        let n = u16::from_be_bytes([b[0], b[1]]) as usize;
        let text = self.take(n)?;
        if !text.is_ascii() {
            return Err("The blueprint has a name that is not ASCII".into());
        }
        Ok(String::from_utf8(text.to_vec()).unwrap())
    }
}

#[inline(always)]
fn cell(x: i32, y: i32, z: i32) -> usize {
    (((y & 15) << 8) | ((z & 15) << 4) | (x & 15)) as usize
}

// Inclusive ranges of a section's cells inside the volume, by axis.
struct Clip {
    x: (i32, i32),
    y: (i32, i32),
    z: (i32, i32),
}

// The lit volume of a blueprint's bounds (MARGIN past them, 16 below, within
// the world's heights) and the sections over it.
#[derive(Clone, Copy, PartialEq)]
struct Frame {
    min: [i32; 3],
    size: [i32; 3],
    section_min: [i32; 3],
    section_size: [i32; 3],
}

impl Frame {
    const MAX_SECTIONS: usize = 4_194_304;
    const MAX_COLUMNS: usize = 16_777_216;

    fn try_of(bounds: [i32; 6]) -> Result<Frame, String> {
        if bounds[0] > bounds[3] || bounds[1] > bounds[4] || bounds[2] > bounds[5] {
            return Err("The bounds are inverted".into());
        }
        let min_x = bounds[0].checked_sub(MARGIN).ok_or("The bounds overflow")?;
        let min_y = (-64).max(bounds[1].checked_sub(MARGIN + 1).ok_or("The bounds overflow")?);
        let min_z = bounds[2].checked_sub(MARGIN).ok_or("The bounds overflow")?;
        let max_x = bounds[3].checked_add(MARGIN).ok_or("The bounds overflow")?;
        let max_y = 959.min(bounds[4].checked_add(MARGIN).ok_or("The bounds overflow")?);
        let max_z = bounds[5].checked_add(MARGIN).ok_or("The bounds overflow")?;
        let min = [min_x, min_y, min_z];
        let max = [max_x, max_y, max_z];
        let section_min = min.map(|value| value >> 4);
        let mut size = [0i32; 3];
        let mut section_size = [0i32; 3];
        for axis in 0..3 {
            let s = max[axis]
                .checked_sub(min[axis])
                .and_then(|d| d.checked_add(1))
                .ok_or("The bounds overflow")?;
            let ss = (max[axis] >> 4)
                .checked_sub(section_min[axis])
                .and_then(|d| d.checked_add(1))
                .ok_or("The bounds overflow")?;
            if s <= 0 || ss <= 0 {
                return Err("The bounds are empty".into());
            }
            size[axis] = s;
            section_size[axis] = ss;
        }
        let sections = (section_size[0] as usize)
            .checked_mul(section_size[1] as usize)
            .and_then(|n| n.checked_mul(section_size[2] as usize))
            .ok_or("The bounds overflow")?;
        let columns = (size[0] as usize)
            .checked_mul(size[2] as usize)
            .ok_or("The bounds overflow")?;
        if sections > Self::MAX_SECTIONS || columns > Self::MAX_COLUMNS {
            return Err("The bounds are too large".into());
        }
        Ok(Frame { min, size, section_min, section_size })
    }

    fn has_section(&self, s: [i32; 3]) -> bool {
        (0..3).all(|axis| s[axis] >= self.section_min[axis] && s[axis] < self.section_min[axis] + self.section_size[axis])
    }

    fn slot(&self, [sx, sy, sz]: [i32; 3]) -> usize {
        (((sx - self.section_min[0]) * self.section_size[2] + (sz - self.section_min[2])) * self.section_size[1] + (sy - self.section_min[1])) as usize
    }

    fn footprint(&self, x: i32, z: i32) -> bool {
        x >= self.min[0] && x < self.min[0] + self.size[0] && z >= self.min[2] && z < self.min[2] + self.size[2]
    }

    fn inside(&self, x: i32, y: i32, z: i32) -> bool {
        self.footprint(x, z) && y >= self.min[1] && y < self.min[1] + self.size[1]
    }

    // The cells of section sx, sy, sz inside the volume.
    fn clip(&self, sx: i32, sy: i32, sz: i32) -> Clip {
        let range = |s: i32, axis: usize| ((s << 4).max(self.min[axis]), ((s << 4) + 15).min(self.min[axis] + self.size[axis] - 1));
        Clip { x: range(sx, 0), y: range(sy, 1), z: range(sz, 2) }
    }
}

// A blueprint read a part at a time: `take` its bytes in parts of any
// length, then `finish` lights the world. Only the header and a part of a
// section wait for the next bytes, so a large blueprint never needs to be
// held whole.
pub struct Load {
    mask: Mask,
    pending: Vec<u8>,
    // The world being read and how many of its sections are still to come.
    world: Option<(World, usize)>,
    built: Vec<(i32, i32)>,
}

const SECTION_BYTES: usize = 12 + 8192;

// Tight bounding box + bitmask of columns marked for incremental relight.
struct Region {
    min_x: i32,
    min_z: i32,
    size_x: i32,
    size_z: i32,
    mask: Vec<bool>,
    marked: Vec<(i32, i32)>,
}

impl Region {
    #[inline(always)]
    fn contains(&self, x: i32, z: i32) -> bool {
        let lx = x - self.min_x;
        let lz = z - self.min_z;
        lx >= 0 && lx < self.size_x && lz >= 0 && lz < self.size_z && self.mask[(lz * self.size_x + lx) as usize]
    }
}

// Nine cells in a 3x3 axis-aligned plane centered on a face's neighbor cell,
// indexed by `(d1 + 1) * 3 + (d2 + 1)` with the center at slot 4.
pub enum Plane3x3 {
    UniformAir(u32, i32, i32),
    Cells([(u32, i32, i32); 9]),
}

// What `World::patch_sections` changed: every dirty tile (identical to
// `World::patch`), newly created tiles that must be meshed whole, and the
// exact sorted page-coordinate 16x16x16 sections `([psx, psy, psz], geom_changed)`
// per existing tile. When `geom_changed == false`, no block state changed in
// the section's (±2, ±1, ±2) neighborhood — only sky/block light changed.
pub struct DirtyPatch {
    pub tiles: Vec<(i32, i32)>,
    pub new_tiles: Vec<(i32, i32)>,
    pub sections: Vec<((i32, i32), Vec<([i32; 3], bool)>)>,
}

fn load_section_into(world: &mut World, section: &[u8], palette_len: usize, built: &mut Vec<(i32, i32)>) -> Result<(), String> {
    let int = |at: usize| i32::from_be_bytes([section[at], section[at + 1], section[at + 2], section[at + 3]]) << 4;
    let (ox, oy, oz) = (int(0), int(4), int(8));
    let cells = &section[12..];
    if world.inside(ox, oy, oz) && world.inside(ox + 15, oy + 15, oz + 15) {
        let slot = world.slot(ox >> 4, oy >> 4, oz >> 4);
        let first_nz = if world.sections[slot].blocks.is_some() {
            Some(0usize)
        } else {
            cells
                .chunks_exact(8)
                .enumerate()
                .find_map(|(ci, chunk)| (u64::from_ne_bytes(chunk.try_into().unwrap()) != 0).then_some(ci))
        };
        if let Some(start_chunk) = first_nz {
            if world.sections[slot].blocks.is_none() {
                world.alloc_section_blocks(slot, ox >> 4, oy >> 4, oz >> 4);
            }
            let buf: &mut [u16; 4096] = world.sections[slot].blocks.as_deref_mut().unwrap();
            for (ci, chunk) in cells.chunks_exact(8).enumerate().skip(start_chunk) {
                if u64::from_ne_bytes(chunk.try_into().unwrap()) == 0 {
                    continue;
                }
                let base = ci * 4;
                for j in 0..4 {
                    let value = u16::from_be_bytes([chunk[j * 2], chunk[j * 2 + 1]]);
                    if value == 0 {
                        continue;
                    }
                    if value as usize >= palette_len {
                        return Err("The blueprint has a block outside its palette or bounds".into());
                    }
                    buf[base + j] = value;
                }
            }
        }
    } else {
        for (ci, chunk) in cells.chunks_exact(8).enumerate() {
            if u64::from_ne_bytes(chunk.try_into().unwrap()) == 0 {
                continue;
            }
            let base = ci * 4;
            for j in 0..4 {
                let value = u16::from_be_bytes([chunk[j * 2], chunk[j * 2 + 1]]);
                if value == 0 {
                    continue;
                }
                let i = (base + j) as i32;
                let (x, y, z) = (ox + (i & 15), oy + (i >> 8), oz + (i >> 4 & 15));
                if value as usize >= palette_len || !world.inside(x, y, z) {
                    return Err("The blueprint has a block outside its palette or bounds".into());
                }
                world.set(x, y, z, value);
            }
        }
    }
    built.push((ox >> 4, oz >> 4));
    Ok(())
}

fn finish_loaded(mut world: World, mut built: Vec<(i32, i32)>, pack: &Pack) -> World {
    world.relight(pack, None);
    built.sort_unstable();
    built.dedup();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    if built.len() >= 32 && threads > 1 {
        let mut spans = vec![[(0, 0); 256]; built.len()];
        let chunk_len = built.len().div_ceil(threads);
        std::thread::scope(|s| {
            let world_ref = &world;
            for (out_chunk, col_chunk) in spans.chunks_mut(chunk_len).zip(built.chunks(chunk_len)) {
                s.spawn(move || {
                    for (dst, &(cx, cz)) in out_chunk.iter_mut().zip(col_chunk.iter()) {
                        *dst = world_ref.column_spans(cx, cz);
                    }
                });
            }
        });
        world.spans = spans;
    } else {
        world.spans.reserve(built.len());
        for &(cx, cz) in &built {
            let span = world.column_spans(cx, cz);
            world.spans.push(span);
        }
    }
    world.columns = built;
    world
}

impl Load {
    pub fn new(mask: Mask) -> Load {
        Load { mask, pending: Vec::new(), world: None, built: Vec::new() }
    }

    pub fn take(&mut self, pack: &Pack, bytes: &[u8]) -> Result<(), String> {
        self.pending.extend_from_slice(bytes);
        if self.world.is_none() {
            let mut input = Input::new("blueprint", &self.pending);
            match Self::header(pack, &mut input, self.mask) {
                Ok(started) => {
                    let used = input.at;
                    self.world = Some(started);
                    self.pending.drain(..used);
                }
                Err(_) if input.early => return Ok(()),
                Err(error) => return Err(error),
            }
        }
        let (world, remaining) = self.world.as_mut().unwrap();
        let palette_len = world.palette.len();
        let whole = (self.pending.len() / SECTION_BYTES).min(*remaining);
        for section in self.pending[..whole * SECTION_BYTES].chunks_exact(SECTION_BYTES) {
            load_section_into(world, section, palette_len, &mut self.built)?;
        }
        *remaining -= whole;
        self.pending.drain(..whole * SECTION_BYTES);
        if *remaining == 0 && !self.pending.is_empty() {
            return Err("The blueprint has trailing bytes".into());
        }
        Ok(())
    }

    // The palette, the bounds and the count of sections, and the world they make.
    fn header(pack: &Pack, input: &mut Input, mask: Mask) -> Result<(World, usize), String> {
        let entries = input.int()?;
        if entries <= 0 {
            return Err("The blueprint's palette is empty".into());
        }
        let mut palette = Vec::new();
        let mut lit = Vec::new();
        for index in 0..entries {
            let (shown, state) = World::entry(pack, input, index)?;
            palette.push(shown);
            lit.push(Lit::of(pack, state));
        }
        // Empty space is entry 0: the light rules above hold for air.
        if !lit.first().is_some_and(|void| *void == Lit { emission: 0, light_block: 0, faces: [0; 6] }) {
            return Err("The blueprint's entry 0 does not light as air".into());
        }
        let mut bounds = [0i32; 6];
        for value in bounds.iter_mut() {
            *value = input.int()?;
        }
        let sections = usize::try_from(input.int()?).map_err(|_| "The blueprint has a negative section count")?;
        Ok((World::empty(palette, lit, bounds, mask)?, sections))
    }

    pub fn finish(mut self, pack: &Pack) -> Result<World, String> {
        let Some((world, 0)) = self.world.take() else {
            return Err("The blueprint ends early".into());
        };
        Ok(finish_loaded(world, self.built, pack))
    }
}

impl World {
    // A world of air in open sky everywhere, the render mask holding every
    // column: where mesh::lone draws one block alone.
    pub fn open_air(pack: &Pack) -> World {
        World {
            bounds: [0; 6],
            palette: vec![pack.air],
            lit: Vec::new(),
            min_x: 0,
            min_y: 0,
            min_z: 0,
            size_x: 0,
            size_y: 0,
            size_z: 0,
            section_min: [0; 3],
            section_size: [0; 3],
            sections: Vec::new(),
            open: Vec::new(),
            columns: Vec::new(),
            spans: Vec::new(),
            mask: Mask { min_x: i32::MIN, max_x: i32::MAX, min_z: i32::MIN, max_z: i32::MAX },
            relit: 0,
            glow_scratch: GlowScratch::default(),
        }
    }

    // One palette entry: the state BlueMap sees and the state Minecraft
    // lights it as (entry 0 is air to BlueMap, whatever the blueprint names).
    fn entry(pack: &Pack, input: &mut Input, index: i32) -> Result<(u32, u32), String> {
        let id = input.utf()?;
        let mut properties = Vec::new();
        for _ in 0..input.int()? {
            properties.push((input.utf()?, input.utf()?));
        }
        let state = pack.state(&id, &properties)?;
        Ok((if index == 0 { pack.air } else { state }, state))
    }

    // A blueprint whole directly from `bytes` without copying into a staging buffer.
    pub fn read(pack: &Pack, bytes: &[u8], mask: Mask) -> Result<World, String> {
        let mut input = Input::new("blueprint", bytes);
        let (mut world, remaining) = Load::header(pack, &mut input, mask)?;
        let rest = &bytes[input.at..];
        let expected = remaining
            .checked_mul(SECTION_BYTES)
            .ok_or_else(|| "The blueprint ends early".to_string())?;
        let palette_len = world.palette.len();
        let mut built = Vec::with_capacity(remaining);
        let whole = (rest.len() / SECTION_BYTES).min(remaining);
        for section in rest[..whole * SECTION_BYTES].chunks_exact(SECTION_BYTES) {
            load_section_into(&mut world, section, palette_len, &mut built)?;
        }
        if rest.len() < expected {
            return Err("The blueprint ends early".into());
        }
        if rest.len() > expected {
            return Err("The blueprint has trailing bytes".into());
        }
        Ok(finish_loaded(world, built, pack))
    }

    // A world of no blocks over the volume of `bounds`, unlit.
    fn empty(palette: Vec<u32>, lit: Vec<Lit>, bounds: [i32; 6], mask: Mask) -> Result<World, String> {
        let frame = Frame::try_of(bounds)?;
        let count = (frame.section_size[0] as usize) * (frame.section_size[1] as usize) * (frame.section_size[2] as usize);
        let mut world = World {
            bounds,
            palette,
            lit,
            min_x: frame.min[0],
            min_y: frame.min[1],
            min_z: frame.min[2],
            size_x: frame.size[0],
            size_y: frame.size[1],
            size_z: frame.size[2],
            section_min: frame.section_min,
            section_size: frame.section_size,
            sections: (0..count).map(|_| Section::open()).collect(),
            open: vec![frame.min[1]; (frame.size[0] as usize) * (frame.size[2] as usize)],
            columns: Vec::new(),
            spans: Vec::new(),
            mask,
            relit: 0,
            glow_scratch: GlowScratch::default(),
        };
        world.refresh_strict_interior();
        Ok(world)
    }

    fn refresh_strict_interior(&mut self) {
        let max_x = self.min_x + self.size_x - 1;
        let max_y = self.min_y + self.size_y - 1;
        let max_z = self.min_z + self.size_z - 1;
        let mut idx = 0usize;
        for nx in 0..self.section_size[0] {
            let sx = self.section_min[0] + nx;
            let ox = (sx << 4) > self.min_x && (sx << 4) + 15 < max_x;
            for nz in 0..self.section_size[2] {
                let sz = self.section_min[2] + nz;
                let oz = ox && (sz << 4) > self.min_z && (sz << 4) + 15 < max_z;
                for ny in 0..self.section_size[1] {
                    let sy = self.section_min[1] + ny;
                    self.sections[idx].strict_interior =
                        oz && (sy << 4) > self.min_y && (sy << 4) + 15 < max_y;
                    idx += 1;
                }
            }
        }
    }

    // Approximate heap bytes currently allocated for sections, lighting, and tables.
    pub fn memory_bytes(&self) -> u64 {
        let mut bytes = (self.sections.capacity() * std::mem::size_of::<Section>()) as u64
            + (self.open.capacity() * std::mem::size_of::<i32>()) as u64
            + (self.palette.capacity() * std::mem::size_of::<u32>()) as u64
            + (self.lit.capacity() * std::mem::size_of::<Lit>()) as u64
            + (self.columns.capacity() * std::mem::size_of::<(i32, i32)>()) as u64
            + (self.spans.capacity() * std::mem::size_of::<[(i32, i32); 256]>()) as u64;
        let level_bytes = |level: &Level| -> u64 {
            match level {
                Level::Uniform(_) => 0,
                Level::Columns(_) => 256,
                Level::Cells(_) => 4096,
            }
        };
        for section in &self.sections {
            if section.blocks.is_some() {
                bytes += 8192;
            }
            bytes += level_bytes(&section.sky) + level_bytes(&section.glow);
        }
        bytes
    }

    fn frame(&self) -> Frame {
        Frame { min: [self.min_x, self.min_y, self.min_z], size: [self.size_x, self.size_y, self.size_z], section_min: self.section_min, section_size: self.section_size }
    }

    // Applies a patch (see the live contract: the palette entries it adds,
    // the bounds and built column count after it, and the blocks that
    // changed) and relights only where the changes can reach. The bounds may
    // grow and shrink, and chunk columns become built or empty: the world
    // first grows to hold both bounds (`resize`), takes the blocks and their
    // light, and then shrinks to the patch's bounds. Answers the tiles that
    // can draw differently from this world's: every new tile, and every tile
    // mesh::changed finds for the blocks before and after in the volume that
    // holds both (the cells only one volume holds are 15 or more from every
    // block, and no tile reads them). A patch whose blocks are not its
    // palette's, lie outside its bounds or build another count of columns
    // fails and changes nothing.
    pub fn patch(&mut self, pack: &Pack, bytes: &[u8]) -> Result<Vec<(i32, i32)>, String> {
        self.patch_inner(pack, bytes, None).map(|d| d.tiles)
    }

    // Like `patch`, also returning the exact dirty 16x16x16 page-coordinate
    // sections per existing tile so the live renderer remeshes only the
    // sections touched by the patch rather than full-height columns.
    pub fn patch_sections(&mut self, pack: &Pack, bytes: &[u8], y_offset: i32) -> Result<DirtyPatch, String> {
        self.patch_inner(pack, bytes, Some(y_offset))
    }

    fn patch_inner(&mut self, pack: &Pack, bytes: &[u8], track_sections_y_offset: Option<i32>) -> Result<DirtyPatch, String> {
        let mut input = Input::new("patch", bytes);
        let mut added = Vec::new();
        for _ in 0..input.int()? {
            added.push(Self::entry(pack, &mut input, (self.palette.len() + added.len()) as i32)?);
        }
        let mut bounds = [0i32; 6];
        for value in bounds.iter_mut() {
            *value = input.int()?;
        }
        let columns = input.int()?;
        let mut edits = Vec::new();
        for _ in 0..input.int()? {
            let (x, y, z) = (input.int()?, input.int()?, input.int()?);
            let b = input.take(2)?;
            edits.push((x, y, z, u16::from_be_bytes([b[0], b[1]])));
        }
        if input.at != bytes.len() {
            return Err("The patch has trailing bytes".into());
        }
        let within = |x: i32, y: i32, z: i32| x >= bounds[0] && x <= bounds[3] && y >= bounds[1] && y <= bounds[4] && z >= bounds[2] && z <= bounds[5];
        for &(x, y, z, value) in &edits {
            if value as usize >= self.palette.len() + added.len() || (value != 0 && !within(x, y, z)) {
                return Err("The patch has a block outside its palette or bounds".into());
            }
        }
        // The built chunk columns after it: a column is built exactly when it holds a block.
        let mut last = HashMap::new();
        for &(x, y, z, value) in &edits {
            last.insert([x, y, z], value);
        }
        let mut touched: HashMap<(i32, i32), bool> = HashMap::new();
        for (&[x, _, z], &value) in &last {
            *touched.entry((x >> 4, z >> 4)).or_default() |= value != 0;
        }
        for (&(cx, cz), placed) in touched.iter_mut() {
            *placed = *placed || self.holds_block_besides(cx, cz, &last);
        }
        let mut built: Vec<(i32, i32)> = self.columns.iter().filter(|column| !touched.contains_key(column)).copied().chain(touched.iter().filter(|(_, &placed)| placed).map(|(&column, _)| column)).collect();
        built.sort();
        if built.len() != columns as usize {
            return Err(format!("The patch builds {columns} chunk columns, its blocks {}", built.len()));
        }

        let same_columns = built == self.columns;
        let old_tiles = if same_columns { Vec::new() } else { crate::mesh::tiles(self) };
        let both = [0, 1, 2].map(|axis| self.bounds[axis].min(bounds[axis]));
        let both = [both[0], both[1], both[2], self.bounds[3].max(bounds[3]), self.bounds[4].max(bounds[4]), self.bounds[5].max(bounds[5])];
        let after = bounds;
        self.resize(both)?;

        // Apply the edits, keeping each position's first old value; those
        // whose block ends up as it was changed nothing. Air past the volume
        // is air already.
        let mut seen = Vec::with_capacity(edits.len());
        for &(x, y, z, value) in &edits {
            if !self.inside(x, y, z) {
                continue;
            }
            seen.push(((y, z, x), self.palette_at(x, y, z) as u16));
            self.set(x, y, z, value);
        }
        seen.sort_by_key(|&(at, _)| at);
        seen.dedup_by_key(|&mut (at, _)| at);
        let changed: Vec<([i32; 3], u16)> = seen.into_iter().map(|((y, z, x), old)| ([x, y, z], old)).filter(|&([x, y, z], old)| self.palette_at(x, y, z) as u16 != old).collect();

        for (shown, state) in added {
            self.palette.push(shown);
            self.lit.push(Lit::of(pack, state));
        }

        // The built columns' spans: when the built column set is unchanged
        // (99.9% of live ticks), reuse `self.spans` in place with zero copy.
        if !same_columns {
            let spans = built
                .iter()
                .map(|&(cx, cz)| match self.columns.binary_search(&(cx, cz)) {
                    Ok(at) => self.spans[at],
                    Err(_) => self.column_spans(cx, cz),
                })
                .collect();
            self.columns = built;
            self.spans = spans;
        }

        // Columns whose blocks or span membership differ, and the span of each.
        let mut differing = HashSet::new();
        let track_3d = track_sections_y_offset.is_some();
        let mut direct_edits: Vec<[i32; 3]> = Vec::new();
        let mut light_boxes: Vec<([i32; 3], [i32; 3])> = Vec::new();
        let mut geom_sec_set: HashSet<((i32, i32), [i32; 3])> = HashSet::new();
        let mut light_sec_set: HashSet<((i32, i32), [i32; 3])> = HashSet::new();
        for &([x, y, z], old) in &changed {
            let new = self.palette_at(x, y, z) as u16;
            let air_toggled = (old != 0) != (new != 0);
            if air_toggled
                || !pack.same_render_state(self.palette[old as usize], self.palette[new as usize])
            {
                differing.insert((x, z));
                if track_3d {
                    direct_edits.push([x, y, z]);
                }
            }
            if air_toggled {
                if let Ok(chunk) = self.columns.binary_search(&(x >> 4, z >> 4)) {
                    self.spans[chunk][(((z & 15) << 4) | (x & 15)) as usize] = self.column_span(x, z);
                }
            }
        }

        // Split light-affecting edits into sky/shape changes (require full
        // column relight over their REACH=16 region) and pure-emission changes
        // (redstone lamps/repeaters/torches, handled by exact incremental 3D
        // block-light BFS).
        let mut sky_lit: Vec<[i32; 3]> = Vec::new();
        let mut glow_lit: Vec<[i32; 3]> = Vec::new();
        for &([x, y, z], old) in &changed {
            let old_l = self.lit[old as usize];
            let new_l = self.lit[self.palette_at(x, y, z)];
            if old_l != new_l {
                if old_l.light_block != new_l.light_block || old_l.faces != new_l.faces {
                    sky_lit.push([x, y, z]);
                } else {
                    glow_lit.push([x, y, z]);
                }
            }
        }
        if sky_lit.is_empty() && glow_lit.is_empty() {
            self.relit = 0;
        } else if sky_lit.is_empty() {
            self.relit = if track_3d {
                0
            } else {
                self.count_relit_columns(&glow_lit)
            };
            self.relight_glow_inc(
                pack,
                &glow_lit,
                None,
                &mut differing,
                track_sections_y_offset.map(|yo| (yo, &mut light_sec_set)),
            );
        } else {
            let max_x = self.min_x + self.size_x - 1;
            let max_z = self.min_z + self.size_z - 1;
            let (mut rmin_x, mut rmax_x) = (i32::MAX, i32::MIN);
            let (mut rmin_z, mut rmax_z) = (i32::MAX, i32::MIN);
            for &[x, _, z] in &sky_lit {
                rmin_x = rmin_x.min((x - REACH).max(self.min_x));
                rmax_x = rmax_x.max((x + REACH).min(max_x));
                rmin_z = rmin_z.min((z - REACH).max(self.min_z));
                rmax_z = rmax_z.max((z + REACH).min(max_z));
            }
            let rsx = (rmax_x - rmin_x + 1) as usize;
            let rsz = (rmax_z - rmin_z + 1) as usize;
            let mut mask = vec![false; rsx * rsz];
            for &[x, _, z] in &sky_lit {
                let x0 = ((x - REACH).max(rmin_x) - rmin_x) as usize;
                let x1 = ((x + REACH).min(rmax_x) - rmin_x) as usize;
                let z0 = ((z - REACH).max(rmin_z) - rmin_z) as usize;
                let z1 = ((z + REACH).min(rmax_z) - rmin_z) as usize;
                for lz in z0..=z1 {
                    mask[lz * rsx + x0..=lz * rsx + x1].fill(true);
                }
            }
            let mut marked = Vec::with_capacity(rsx * rsz);
            for lz in 0..rsz {
                let row = &mask[lz * rsx..(lz + 1) * rsx];
                let z = rmin_z + lz as i32;
                for (lx, &m) in row.iter().enumerate() {
                    if m {
                        marked.push((rmin_x + lx as i32, z));
                    }
                }
            }
            self.relit = if track_3d {
                0
            } else if glow_lit.is_empty() {
                marked.len()
            } else {
                let mut all_lit = Vec::with_capacity(sky_lit.len() + glow_lit.len());
                all_lit.extend_from_slice(&sky_lit);
                all_lit.extend_from_slice(&glow_lit);
                self.count_relit_columns(&all_lit)
            };
            let region = Region {
                min_x: rmin_x,
                min_z: rmin_z,
                size_x: rsx as i32,
                size_z: rsz as i32,
                mask,
                marked,
            };
            // Snapshot every section `region` can touch BEFORE running either
            // incremental glow or sky relight, so cells inside `region` are
            // diffed strictly once (pre-patch vs post-patch).
            let chunks = self.region_chunks(&region);
            let height = self.section_size[1] as usize;
            let before: Vec<(Level, Level)> = chunks
                .iter()
                .flat_map(|&(cx, cz)| {
                    let first = self.slot(cx, self.section_min[1], cz);
                    self.sections[first..first + height].iter().map(|section| (section.sky.clone(), section.glow.clone()))
                })
                .collect();
            if !glow_lit.is_empty() {
                self.relight_glow_inc(
                    pack,
                    &glow_lit,
                    Some(&region),
                    &mut differing,
                    track_sections_y_offset.map(|yo| (yo, &mut light_sec_set)),
                );
            }
            self.relight(pack, Some(&region));
            for (ci, &(cx, cz)) in chunks.iter().enumerate() {
                let first = self.slot(cx, self.section_min[1], cz);
                for n in 0..height {
                    let (old_sky, old_glow) = &before[ci * height + n];
                    let section = &self.sections[first + n];
                    if old_sky.same_as(&section.sky) && old_glow.same_as(&section.glow) {
                        continue;
                    }
                    let sy = self.section_min[1] + n as i32;
                    let clip = self.clip(cx, sy, cz);
                    let by_col = old_sky.by_column()
                        && old_glow.by_column()
                        && section.sky.by_column()
                        && section.glow.by_column();
                    let (mut dmin, mut dmax) = ([i32::MAX; 3], [i32::MIN; 3]);
                    let mut any_diff = false;
                    for z in clip.z.0..=clip.z.1 {
                        for x in clip.x.0..=clip.x.1 {
                            if !region.contains(x, z) {
                                continue;
                            }
                            if by_col {
                                let at = cell(x, clip.y.0, z);
                                if old_sky.get(at) != section.sky.get(at) || old_glow.get(at) != section.glow.get(at) {
                                    differing.insert((x, z));
                                    if track_3d {
                                        any_diff = true;
                                        dmin[0] = dmin[0].min(x);
                                        dmax[0] = dmax[0].max(x);
                                        dmin[1] = dmin[1].min(clip.y.0);
                                        dmax[1] = dmax[1].max(clip.y.1);
                                        dmin[2] = dmin[2].min(z);
                                        dmax[2] = dmax[2].max(z);
                                    }
                                }
                            } else {
                                let mut col_diff = false;
                                let xz = (((z & 15) << 4) | (x & 15)) as usize;
                                for y in clip.y.0..=clip.y.1 {
                                    let at = (((y & 15) as usize) << 8) | xz;
                                    if old_sky.get(at) != section.sky.get(at) || old_glow.get(at) != section.glow.get(at) {
                                        col_diff = true;
                                        if track_3d {
                                            any_diff = true;
                                            dmin[0] = dmin[0].min(x);
                                            dmax[0] = dmax[0].max(x);
                                            dmin[1] = dmin[1].min(y);
                                            dmax[1] = dmax[1].max(y);
                                            dmin[2] = dmin[2].min(z);
                                            dmax[2] = dmax[2].max(z);
                                        } else {
                                            break;
                                        }
                                    }
                                }
                                if col_diff {
                                    differing.insert((x, z));
                                }
                            }
                        }
                    }
                    if any_diff {
                        light_boxes.push((dmin, dmax));
                    }
                }
            }
        }
        self.resize(after)?;

        let reading = crate::mesh::reading(differing);
        let after_tiles = crate::mesh::tiles(self);
        let mut tiles = Vec::new();
        let mut new_tiles = Vec::new();
        let mut existing_dirty = HashSet::new();
        for tile in after_tiles {
            let is_new = !same_columns && old_tiles.binary_search(&tile).is_err();
            if is_new || reading.contains(&tile) {
                tiles.push(tile);
                if is_new {
                    new_tiles.push(tile);
                } else if track_3d {
                    existing_dirty.insert(tile);
                }
            }
        }
        let sections = match track_sections_y_offset {
            None => Vec::new(),
            Some(y_offset) => {
                // Direct block edits: mark the edit's own section unconditionally
                // (in case a block was removed and emptied the section), and any
                // neighbor section within (±2, ±1, ±2) that currently holds blocks.
                for &[x, y, z] in &direct_edits {
                    let own_tile = (crate::mesh::cell(x), crate::mesh::cell(z));
                    if existing_dirty.contains(&own_tile) {
                        geom_sec_set.insert((
                            own_tile,
                            [x.div_euclid(16), (y - y_offset).div_euclid(16), z.div_euclid(16)],
                        ));
                    }
                    let (ex0, ex1) = (x - 2, x + 2);
                    let (ey0, ey1) = (y - 1, y + 1);
                    let (ez0, ez1) = (z - 2, z + 2);
                    let psy0 = (ey0 - y_offset).div_euclid(16);
                    let psy1 = (ey1 - y_offset).div_euclid(16);
                    for tx in crate::mesh::cell(ex0)..=crate::mesh::cell(ex1) {
                        let tx0 = tx * 32 + 2;
                        let bx0 = ex0.max(tx0);
                        let bx1 = ex1.min(tx0 + 31);
                        if bx0 > bx1 {
                            continue;
                        }
                        for tz in crate::mesh::cell(ez0)..=crate::mesh::cell(ez1) {
                            if !existing_dirty.contains(&(tx, tz)) {
                                continue;
                            }
                            let tz0 = tz * 32 + 2;
                            let bz0 = ez0.max(tz0);
                            let bz1 = ez1.min(tz0 + 31);
                            if bz0 > bz1 {
                                continue;
                            }
                            for psx in bx0.div_euclid(16)..=bx1.div_euclid(16) {
                                for psy in psy0..=psy1 {
                                    for psz in bz0.div_euclid(16)..=bz1.div_euclid(16) {
                                        if self.page_section_has_blocks(psx, psy, psz, y_offset) {
                                            geom_sec_set.insert(((tx, tz), [psx, psy, psz]));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                // Sky+block light diff boxes (sky_changed path): light reads only ±1.
                for &(dmin, dmax) in &light_boxes {
                    let (ex0, ex1) = (dmin[0] - 1, dmax[0] + 1);
                    let (ey0, ey1) = (dmin[1] - 1, dmax[1] + 1);
                    let (ez0, ez1) = (dmin[2] - 1, dmax[2] + 1);
                    let psy0 = (ey0 - y_offset).div_euclid(16);
                    let psy1 = (ey1 - y_offset).div_euclid(16);
                    for tx in crate::mesh::cell(ex0)..=crate::mesh::cell(ex1) {
                        let tx0 = tx * 32 + 2;
                        let bx0 = ex0.max(tx0);
                        let bx1 = ex1.min(tx0 + 31);
                        if bx0 > bx1 {
                            continue;
                        }
                        for tz in crate::mesh::cell(ez0)..=crate::mesh::cell(ez1) {
                            if !existing_dirty.contains(&(tx, tz)) {
                                continue;
                            }
                            let tz0 = tz * 32 + 2;
                            let bz0 = ez0.max(tz0);
                            let bz1 = ez1.min(tz0 + 31);
                            if bz0 > bz1 {
                                continue;
                            }
                            for psx in bx0.div_euclid(16)..=bx1.div_euclid(16) {
                                for psy in psy0..=psy1 {
                                    for psz in bz0.div_euclid(16)..=bz1.div_euclid(16) {
                                        if self.page_section_has_blocks(psx, psy, psz, y_offset) {
                                            light_sec_set.insert(((tx, tz), [psx, psy, psz]));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                let mut by_tile: HashMap<(i32, i32), Vec<([i32; 3], bool)>> = HashMap::with_capacity(existing_dirty.len());
                for &(tile, sec) in &geom_sec_set {
                    if existing_dirty.contains(&tile) {
                        by_tile.entry(tile).or_default().push((sec, true));
                    }
                }
                for (tile, sec) in light_sec_set {
                    if existing_dirty.contains(&tile) && !geom_sec_set.contains(&(tile, sec)) {
                        by_tile.entry(tile).or_default().push((sec, false));
                    }
                }
                let mut out: Vec<((i32, i32), Vec<([i32; 3], bool)>)> = by_tile
                    .into_iter()
                    .map(|(tile, mut secs)| {
                        secs.sort_unstable_by_key(|&(s, _)| s);
                        (tile, secs)
                    })
                    .collect();
                out.sort_unstable_by_key(|&(tile, _)| tile);
                out
            }
        };
        Ok(DirtyPatch {
            tiles,
            new_tiles,
            sections,
        })
    }

    fn count_relit_columns(&self, lit: &[[i32; 3]]) -> usize {
        let max_x = self.min_x + self.size_x - 1;
        let max_z = self.min_z + self.size_z - 1;
        let (mut rmin_x, mut rmax_x) = (i32::MAX, i32::MIN);
        let (mut rmin_z, mut rmax_z) = (i32::MAX, i32::MIN);
        for &[x, _, z] in lit {
            rmin_x = rmin_x.min((x - REACH).max(self.min_x));
            rmax_x = rmax_x.max((x + REACH).min(max_x));
            rmin_z = rmin_z.min((z - REACH).max(self.min_z));
            rmax_z = rmax_z.max((z + REACH).min(max_z));
        }
        let rsx = (rmax_x - rmin_x + 1) as usize;
        let rsz = (rmax_z - rmin_z + 1) as usize;
        let mut mask = vec![false; rsx * rsz];
        for &[x, _, z] in lit {
            let x0 = ((x - REACH).max(rmin_x) - rmin_x) as usize;
            let x1 = ((x + REACH).min(rmax_x) - rmin_x) as usize;
            let z0 = ((z - REACH).max(rmin_z) - rmin_z) as usize;
            let z1 = ((z + REACH).min(rmax_z) - rmin_z) as usize;
            for lz in z0..=z1 {
                mask[lz * rsx + x0..=lz * rsx + x1].fill(true);
            }
        }
        mask.iter().filter(|&&m| m).count()
    }

    #[inline]
    fn page_section_has_blocks(&self, psx: i32, psy: i32, psz: i32, y_offset: i32) -> bool {
        let mc_y0 = psy * 16 + y_offset;
        let mc_y1 = mc_y0 + 15;
        let sy0 = mc_y0 >> 4;
        let sy1 = mc_y1 >> 4;
        for sy in sy0..=sy1 {
            if self.has_section(psx, sy, psz)
                && self.sections[self.slot(psx, sy, psz)].blocks.is_some()
            {
                return true;
            }
        }
        false
    }

    // Exact incremental 3D block-light BFS (Minecraft BlockLightEngine style)
    // for pure emission changes (sky light, light_block, and faces untouched).
    // Reuses `self.glow_scratch` (generation mask, 4 KB slab pool, packed
    // 16-bucket Dial's queues), checks attenuation before face occlusion, and
    // diffs touched sections in a single u64 + [u16; 256] 3D-dilation pass.
    fn relight_glow_inc(
        &mut self,
        pack: &Pack,
        lit: &[[i32; 3]],
        skip_region: Option<&Region>,
        differing: &mut HashSet<(i32, i32)>,
        mut track_3d: Option<(i32, &mut HashSet<((i32, i32), [i32; 3])>)>,
    ) {
        let min_x = self.min_x;
        let min_y = self.min_y;
        let min_z = self.min_z;
        let max_x = min_x + self.size_x - 1;
        let max_y = min_y + self.size_y - 1;
        let max_z = min_z + self.size_z - 1;
        let smin_x = self.section_min[0];
        let smin_y = self.section_min[1];
        let smin_z = self.section_min[2];
        let ssize_y = self.section_size[1];
        let ssize_z = self.section_size[2];
        let sy_stride = 1isize;
        let sz_stride = ssize_y as isize;
        let sx_stride = (ssize_z * ssize_y) as isize;
        let air_open = !pack.occludes[0];

        let mut scratch = std::mem::take(&mut self.glow_scratch);
        if scratch.saved_gen.len() < self.sections.len() {
            scratch.saved_gen.resize(self.sections.len(), 0);
        }
        scratch.gen = scratch.gen.wrapping_add(1);
        if scratch.gen == 0 {
            scratch.saved_gen.fill(0);
            scratch.gen = 1;
        }
        let cur_gen = scratch.gen;
        scratch.saved.clear();
        for b in &mut scratch.dec_buckets {
            b.clear();
        }
        for b in &mut scratch.inc_buckets {
            b.clear();
        }
        scratch.reseed_emitters.clear();
        scratch.reseed_border.clear();

        let slot_to_sec = |sl: usize| -> (i32, i32, i32) {
            let v = sl as i32;
            let sy_i = v % ssize_y;
            let rem = v / ssize_y;
            let sz_i = rem % ssize_z;
            let sx_i = rem / ssize_z;
            (smin_x + sx_i, smin_y + sy_i, smin_z + sz_i)
        };

        macro_rules! ensure_saved {
            ($slot:expr) => {{
                let sl = $slot;
                if scratch.saved_gen[sl] != cur_gen {
                    scratch.saved_gen[sl] = cur_gen;
                    let (sx, sy, sz) = slot_to_sec(sl);
                    let snap = match &self.sections[sl].glow {
                        Level::Uniform(v) => Level::Uniform(*v),
                        Level::Columns(c) => Level::Columns(c.clone()),
                        Level::Cells(cells) => {
                            let mut slab = scratch
                                .slab_pool
                                .pop()
                                .unwrap_or_else(|| Box::new([0i8; 4096]));
                            slab.copy_from_slice(&**cells);
                            Level::Cells(slab)
                        }
                    };
                    scratch.saved.push((sl, sx, sy, sz, snap));
                }
            }};
        }

        macro_rules! glow_cells_mut {
            ($slot:expr) => {{
                let level = &mut self.sections[$slot].glow;
                if !matches!(level, Level::Cells(_)) {
                    let mut slab = scratch
                        .slab_pool
                        .pop()
                        .unwrap_or_else(|| Box::new([0i8; 4096]));
                    match level {
                        Level::Uniform(v) => slab.fill(*v),
                        Level::Columns(map) => {
                            for y in 0..16 {
                                slab[y * 256..(y + 1) * 256].copy_from_slice(&**map);
                            }
                        }
                        Level::Cells(_) => unreachable!(),
                    }
                    *level = Level::Cells(slab);
                }
                match level {
                    Level::Cells(cells) => &mut **cells,
                    _ => unreachable!(),
                }
            }};
        }

        // Seed changed emission positions.
        for &[x, y, z] in lit {
            if !self.inside(x, y, z) {
                continue;
            }
            let (sx, sy, sz) = (x >> 4, y >> 4, z >> 4);
            let slot = (((sx - smin_x) * ssize_z + (sz - smin_z)) * ssize_y + (sy - smin_y)) as usize;
            if !self.sections[slot].near {
                continue;
            }
            let at = cell(x, y, z);
            let old = self.sections[slot].glow.get(at);
            let b = self.sections[slot].blocks.as_deref().map_or(0, |bk| bk[at]);
            let em = self.lit[b as usize].emission as i8;
            let node = ((slot as u64) << 12) | (at as u64);
            if em < old {
                ensure_saved!(slot);
                glow_cells_mut!(slot)[at] = 0;
                scratch.dec_buckets[old as usize].push(node);
                if em > 0 {
                    scratch.reseed_emitters.push((node, em));
                }
            } else if em > old {
                scratch.reseed_emitters.push((node, em));
            }
        }

        // Phase 1: Darkness (decrease) Dial's BFS (highest old level first).
        for old_lvl_u in (1..16).rev() {
            let old_lvl = old_lvl_u as i8;
            while let Some(node) = scratch.dec_buckets[old_lvl_u].pop() {
                let from_slot = (node >> 12) as usize;
                let at = (node & 4095) as usize;
                let lx = at & 15;
                let lz = (at >> 4) & 15;
                let ly = at >> 8;
                let strict = self.sections[from_slot].strict_interior;
                let from_block = self.sections[from_slot].blocks.as_deref().map_or(0, |b| b[at]);
                let source = self.lit[from_block as usize];

                macro_rules! step_dec {
                    ($dir:expr, $to_slot:expr, $to_at:expr) => {{
                        let ts = $to_slot;
                        let ta = $to_at;
                        if self.sections[ts].near {
                            let cur_to = self.sections[ts].glow.get(ta);
                            if cur_to > 0 {
                                let to_block = self.sections[ts].blocks.as_deref().map_or(0, |b| b[ta]);
                                let open = if from_block == 0 && to_block == 0 && air_open {
                                    true
                                } else {
                                    !Self::closed(pack, &source, &self.lit[to_block as usize], $dir)
                                };
                                if open {
                                    let to_node = ((ts as u64) << 12) | (ta as u64);
                                    if cur_to < old_lvl {
                                        ensure_saved!(ts);
                                        glow_cells_mut!(ts)[ta] = 0;
                                        scratch.dec_buckets[cur_to as usize].push(to_node);
                                        if to_block != 0 {
                                            let em = self.lit[to_block as usize].emission as i8;
                                            if em > 0 {
                                                scratch.reseed_emitters.push((to_node, em));
                                            }
                                        }
                                    } else if cur_to > 1 {
                                        scratch.reseed_border.push(to_node);
                                    }
                                }
                            }
                        }
                    }};
                }

                if strict {
                    let (ts, ta) = if ly == 0 { ((from_slot as isize - sy_stride) as usize, at + (15 << 8)) } else { (from_slot, at - 256) };
                    step_dec!(0, ts, ta);
                    let (ts, ta) = if ly == 15 { ((from_slot as isize + sy_stride) as usize, at - (15 << 8)) } else { (from_slot, at + 256) };
                    step_dec!(1, ts, ta);
                    let (ts, ta) = if lz == 0 { ((from_slot as isize - sz_stride) as usize, at + (15 << 4)) } else { (from_slot, at - 16) };
                    step_dec!(2, ts, ta);
                    let (ts, ta) = if lz == 15 { ((from_slot as isize + sz_stride) as usize, at - (15 << 4)) } else { (from_slot, at + 16) };
                    step_dec!(3, ts, ta);
                    let (ts, ta) = if lx == 0 { ((from_slot as isize - sx_stride) as usize, at + 15) } else { (from_slot, at - 1) };
                    step_dec!(4, ts, ta);
                    let (ts, ta) = if lx == 15 { ((from_slot as isize + sx_stride) as usize, at - 15) } else { (from_slot, at + 1) };
                    step_dec!(5, ts, ta);
                } else {
                    let (sx, sy, sz) = slot_to_sec(from_slot);
                    let x = (sx << 4) + lx as i32;
                    let y = (sy << 4) + ly as i32;
                    let z = (sz << 4) + lz as i32;
                    if y > min_y {
                        let (ts, ta) = if ly == 0 { ((from_slot as isize - sy_stride) as usize, at + (15 << 8)) } else { (from_slot, at - 256) };
                        step_dec!(0, ts, ta);
                    }
                    if y < max_y {
                        let (ts, ta) = if ly == 15 { ((from_slot as isize + sy_stride) as usize, at - (15 << 8)) } else { (from_slot, at + 256) };
                        step_dec!(1, ts, ta);
                    }
                    if z > min_z {
                        let (ts, ta) = if lz == 0 { ((from_slot as isize - sz_stride) as usize, at + (15 << 4)) } else { (from_slot, at - 16) };
                        step_dec!(2, ts, ta);
                    }
                    if z < max_z {
                        let (ts, ta) = if lz == 15 { ((from_slot as isize + sz_stride) as usize, at - (15 << 4)) } else { (from_slot, at + 16) };
                        step_dec!(3, ts, ta);
                    }
                    if x > min_x {
                        let (ts, ta) = if lx == 0 { ((from_slot as isize - sx_stride) as usize, at + 15) } else { (from_slot, at - 1) };
                        step_dec!(4, ts, ta);
                    }
                    if x < max_x {
                        let (ts, ta) = if lx == 15 { ((from_slot as isize + sx_stride) as usize, at - 15) } else { (from_slot, at + 1) };
                        step_dec!(5, ts, ta);
                    }
                }
            }
        }

        // Phase 2: Reseed emitters + surviving borders and run Dial's BFS.
        for &(node, em) in &scratch.reseed_emitters {
            let slot = (node >> 12) as usize;
            let at = (node & 4095) as usize;
            if em > self.sections[slot].glow.get(at) {
                ensure_saved!(slot);
                glow_cells_mut!(slot)[at] = em;
                if em > 1 {
                    scratch.inc_buckets[em as usize].push(node);
                }
            }
        }
        for &node in &scratch.reseed_border {
            let slot = (node >> 12) as usize;
            let at = (node & 4095) as usize;
            let lvl = self.sections[slot].glow.get(at);
            if lvl > 1 {
                scratch.inc_buckets[lvl as usize].push(node);
            }
        }

        for lvl in (2..16).rev() {
            let lvl_i8 = lvl as i8;
            let best_next_i8 = (lvl - 1) as i8;
            let best_next = (lvl - 1) as i32;
            while let Some(node) = scratch.inc_buckets[lvl].pop() {
                let from_slot = (node >> 12) as usize;
                let at = (node & 4095) as usize;
                if self.sections[from_slot].glow.get(at) != lvl_i8 {
                    continue;
                }
                let lx = at & 15;
                let lz = (at >> 4) & 15;
                let ly = at >> 8;
                let strict = self.sections[from_slot].strict_interior;
                let from_block = self.sections[from_slot].blocks.as_deref().map_or(0, |b| b[at]);
                let source = self.lit[from_block as usize];

                macro_rules! step_inc {
                    ($dir:expr, $to_slot:expr, $to_at:expr) => {{
                        let ts = $to_slot;
                        let ta = $to_at;
                        if self.sections[ts].near {
                            let cur_to = self.sections[ts].glow.get(ta);
                            if cur_to < best_next_i8 {
                                let to_block = self.sections[ts].blocks.as_deref().map_or(0, |b| b[ta]);
                                if from_block == 0 && to_block == 0 && air_open {
                                    ensure_saved!(ts);
                                    glow_cells_mut!(ts)[ta] = best_next_i8;
                                    if best_next > 1 {
                                        scratch.inc_buckets[best_next as usize].push(((ts as u64) << 12) | (ta as u64));
                                    }
                                } else {
                                    let target = &self.lit[to_block as usize];
                                    let next = lvl as i32 - (target.light_block as i32).max(1);
                                    if next > cur_to as i32 && !Self::closed(pack, &source, target, $dir) {
                                        ensure_saved!(ts);
                                        glow_cells_mut!(ts)[ta] = next as i8;
                                        if next > 1 {
                                            scratch.inc_buckets[next as usize].push(((ts as u64) << 12) | (ta as u64));
                                        }
                                    }
                                }
                            }
                        }
                    }};
                }

                if strict {
                    let (ts, ta) = if ly == 0 { ((from_slot as isize - sy_stride) as usize, at + (15 << 8)) } else { (from_slot, at - 256) };
                    step_inc!(0, ts, ta);
                    let (ts, ta) = if ly == 15 { ((from_slot as isize + sy_stride) as usize, at - (15 << 8)) } else { (from_slot, at + 256) };
                    step_inc!(1, ts, ta);
                    let (ts, ta) = if lz == 0 { ((from_slot as isize - sz_stride) as usize, at + (15 << 4)) } else { (from_slot, at - 16) };
                    step_inc!(2, ts, ta);
                    let (ts, ta) = if lz == 15 { ((from_slot as isize + sz_stride) as usize, at - (15 << 4)) } else { (from_slot, at + 16) };
                    step_inc!(3, ts, ta);
                    let (ts, ta) = if lx == 0 { ((from_slot as isize - sx_stride) as usize, at + 15) } else { (from_slot, at - 1) };
                    step_inc!(4, ts, ta);
                    let (ts, ta) = if lx == 15 { ((from_slot as isize + sx_stride) as usize, at - 15) } else { (from_slot, at + 1) };
                    step_inc!(5, ts, ta);
                } else {
                    let (sx, sy, sz) = slot_to_sec(from_slot);
                    let x = (sx << 4) + lx as i32;
                    let y = (sy << 4) + ly as i32;
                    let z = (sz << 4) + lz as i32;
                    if y > min_y {
                        let (ts, ta) = if ly == 0 { ((from_slot as isize - sy_stride) as usize, at + (15 << 8)) } else { (from_slot, at - 256) };
                        step_inc!(0, ts, ta);
                    }
                    if y < max_y {
                        let (ts, ta) = if ly == 15 { ((from_slot as isize + sy_stride) as usize, at - (15 << 8)) } else { (from_slot, at + 256) };
                        step_inc!(1, ts, ta);
                    }
                    if z > min_z {
                        let (ts, ta) = if lz == 0 { ((from_slot as isize - sz_stride) as usize, at + (15 << 4)) } else { (from_slot, at - 16) };
                        step_inc!(2, ts, ta);
                    }
                    if z < max_z {
                        let (ts, ta) = if lz == 15 { ((from_slot as isize + sz_stride) as usize, at - (15 << 4)) } else { (from_slot, at + 16) };
                        step_inc!(3, ts, ta);
                    }
                    if x > min_x {
                        let (ts, ta) = if lx == 0 { ((from_slot as isize - sx_stride) as usize, at + 15) } else { (from_slot, at - 1) };
                        step_inc!(4, ts, ta);
                    }
                    if x < max_x {
                        let (ts, ta) = if lx == 15 { ((from_slot as isize + sx_stride) as usize, at - 15) } else { (from_slot, at + 1) };
                        step_inc!(5, ts, ta);
                    }
                }
            }
        }

        // Phase 3: Fused u64 diff + uniform compaction + [u16; 256] 1-cell
        // bitwise dilation against only non-air neighbor sections.
        let saved = std::mem::take(&mut scratch.saved);
        for (slot, sx, sy, sz, old_glow) in saved {
            let clip = self.clip(sx, sy, sz);
            let full = clip.x.1 - clip.x.0 == 15
                && clip.y.1 - clip.y.0 == 15
                && clip.z.1 - clip.z.0 == 15;
            let mut col_diff_bits = [0u16; 16];
            let mut diff_rows = [0u16; 256];
            let mut any_diff = false;
            let mut compact_to: Option<i8> = None;

            match (&old_glow, &self.sections[slot].glow) {
                (Level::Cells(a), Level::Cells(b)) if full => {
                    let first = b[0];
                    let first_u64 = u64::from_ne_bytes([first as u8; 8]);
                    let mut uniform = true;
                    for yz in 0..256usize {
                        let base = yz << 4;
                        let a0 = u64::from_ne_bytes(std::array::from_fn(|k| a[base + k] as u8));
                        let b0 = u64::from_ne_bytes(std::array::from_fn(|k| b[base + k] as u8));
                        let a1 = u64::from_ne_bytes(std::array::from_fn(|k| a[base + 8 + k] as u8));
                        let b1 = u64::from_ne_bytes(std::array::from_fn(|k| b[base + 8 + k] as u8));
                        if ((b0 ^ first_u64) | (b1 ^ first_u64)) != 0 {
                            uniform = false;
                        }
                        let d0 = a0 ^ b0;
                        let d1 = a1 ^ b1;
                        if (d0 | d1) != 0 {
                            any_diff = true;
                            let mut row_mask = 0u16;
                            if d0 != 0 {
                                for lx in 0..8 {
                                    if a[base + lx] != b[base + lx] {
                                        row_mask |= 1u16 << lx;
                                    }
                                }
                            }
                            if d1 != 0 {
                                for lx in 8..16 {
                                    if a[base + lx] != b[base + lx] {
                                        row_mask |= 1u16 << lx;
                                    }
                                }
                            }
                            diff_rows[yz] = row_mask;
                            col_diff_bits[yz & 15] |= row_mask;
                        }
                    }
                    if uniform {
                        compact_to = Some(first);
                    }
                }
                _ => {
                    Self::compact_level(&mut self.sections[slot].glow, &clip);
                    let new_glow = &self.sections[slot].glow;
                    if !old_glow.same_as(new_glow) {
                        for y in clip.y.0..=clip.y.1 {
                            let ly = (y & 15) as usize;
                            let y_off = ly << 8;
                            for z in clip.z.0..=clip.z.1 {
                                let lz = (z & 15) as usize;
                                let row_off = y_off | (lz << 4);
                                let mut row_mask = 0u16;
                                for x in clip.x.0..=clip.x.1 {
                                    let lx = (x & 15) as usize;
                                    let at = row_off | lx;
                                    if old_glow.get(at) != new_glow.get(at) {
                                        row_mask |= 1u16 << lx;
                                    }
                                }
                                if row_mask != 0 {
                                    any_diff = true;
                                    diff_rows[(ly << 4) | lz] = row_mask;
                                    col_diff_bits[lz] |= row_mask;
                                }
                            }
                        }
                    }
                }
            }

            if let Some(first) = compact_to {
                let old_lvl = std::mem::replace(&mut self.sections[slot].glow, Level::Uniform(first));
                if let Level::Cells(slab) = old_lvl {
                    if scratch.slab_pool.len() < 128 {
                        scratch.slab_pool.push(slab);
                    }
                }
            }
            if let Level::Cells(slab) = old_glow {
                if scratch.slab_pool.len() < 128 {
                    scratch.slab_pool.push(slab);
                }
            }
            if !any_diff {
                continue;
            }

            // Mask out columns owned by `skip_region` (they will be diffed once
            // against pre-patch snapshots after `relight(Some(&region))`).
            if let Some(reg) = skip_region {
                let mut kept_any = false;
                for lz in 0..16usize {
                    let z = (sz << 4) + lz as i32;
                    let mut bits = col_diff_bits[lz];
                    let mut kept = 0u16;
                    while bits != 0 {
                        let lx = bits.trailing_zeros() as usize;
                        bits &= bits - 1;
                        let x = (sx << 4) + lx as i32;
                        if !reg.contains(x, z) {
                            kept |= 1u16 << lx;
                            differing.insert((x, z));
                        }
                    }
                    col_diff_bits[lz] = kept;
                    if kept != 0 {
                        kept_any = true;
                    }
                }
                if !kept_any {
                    continue;
                }
                for ly in 0..16usize {
                    let base = ly << 4;
                    for lz in 0..16usize {
                        diff_rows[base | lz] &= col_diff_bits[lz];
                    }
                }
            } else {
                for (lz, &bits_ref) in col_diff_bits.iter().enumerate() {
                    let mut bits = bits_ref;
                    let z = (sz << 4) + lz as i32;
                    while bits != 0 {
                        let lx = bits.trailing_zeros() as i32;
                        bits &= bits - 1;
                        differing.insert(((sx << 4) + lx, z));
                    }
                }
            }

            if let Some((y_offset, ref mut sec_set)) = track_3d {
                let mut y_or = [0u16; 16];
                let mut z_lo = false;
                let mut z_hi = false;
                let mut x_lo = false;
                let mut x_hi = false;
                for ly in 0..16usize {
                    let base = ly << 4;
                    let mut acc = 0u16;
                    for lz in 0..16usize {
                        acc |= diff_rows[base | lz];
                    }
                    y_or[ly] = acc;
                    z_lo |= diff_rows[base] != 0;
                    z_hi |= diff_rows[base | 15] != 0;
                    x_lo |= (acc & 1) != 0;
                    x_hi |= (acc & 0x8000) != 0;
                }
                let y_lo = y_or[0] != 0;
                let y_hi = y_or[15] != 0;

                for dsx in -1i32..=1 {
                    if (dsx == -1 && !x_lo) || (dsx == 1 && !x_hi) {
                        continue;
                    }
                    let nsx = sx + dsx;
                    for dsz in -1i32..=1 {
                        if (dsz == -1 && !z_lo) || (dsz == 1 && !z_hi) {
                            continue;
                        }
                        let nsz = sz + dsz;
                        for dsy in -1i32..=1 {
                            if (dsy == -1 && !y_lo) || (dsy == 1 && !y_hi) {
                                continue;
                            }
                            let nsy = sy + dsy;
                            if !self.has_section(nsx, nsy, nsz) {
                                continue;
                            }
                            let Some(blocks) =
                                self.sections[self.slot(nsx, nsy, nsz)].blocks.as_deref()
                            else {
                                continue;
                            };

                            // Precompute all distinct (tile, page_sec) buckets overlapping
                            // Minecraft section `(nsx, nsy, nsz)` (at most 2x2x2 = 8,
                            // typically 1). Skip the entire section if all are already marked.
                            let bx_base = nsx << 4;
                            let by_base = nsy << 4;
                            let bz_base = nsz << 4;
                            let tx0 = crate::mesh::cell(bx_base);
                            let tx1 = crate::mesh::cell(bx_base + 15);
                            let tz0 = crate::mesh::cell(bz_base);
                            let tz1 = crate::mesh::cell(bz_base + 15);
                            let psy0 = (by_base - y_offset).div_euclid(16);
                            let psy1 = (by_base + 15 - y_offset).div_euclid(16);
                            let nx_t = if tx0 == tx1 { 1 } else { 2 };
                            let nz_t = if tz0 == tz1 { 1 } else { 2 };
                            let ny_p = if psy0 == psy1 { 1 } else { 2 };
                            let txs = [tx0, tx1];
                            let tzs = [tz0, tz1];
                            let psys = [psy0, psy1];

                            let mut needed = 0u8;
                            for ix in 0..nx_t {
                                for iz in 0..nz_t {
                                    for iy in 0..ny_p {
                                        let key = ((txs[ix], tzs[iz]), [nsx, psys[iy], nsz]);
                                        if !sec_set.contains(&key) {
                                            needed |= 1u8 << ((ix << 2) | (iz << 1) | iy);
                                        }
                                    }
                                }
                            }
                            if needed == 0 {
                                continue;
                            }

                            let ny_range = match dsy {
                                -1 => 15usize..=15usize,
                                1 => 0usize..=0usize,
                                _ => 0usize..=15usize,
                            };
                            let nz_range = match dsz {
                                -1 => 15usize..=15usize,
                                1 => 0usize..=0usize,
                                _ => 0usize..=15usize,
                            };
                            let mut done = false;
                            for ny in ny_range {
                                let (ly0, ly1) = match dsy {
                                    -1 => (0usize, 0usize),
                                    1 => (15usize, 15usize),
                                    _ => (ny.saturating_sub(1), (ny + 1).min(15)),
                                };
                                let mut y_mask_any = 0u16;
                                for ly in ly0..=ly1 {
                                    y_mask_any |= y_or[ly];
                                }
                                if y_mask_any == 0 {
                                    continue;
                                }
                                let iy = if ny_p == 1 || (by_base + ny as i32 - y_offset).div_euclid(16) == psy0 {
                                    0usize
                                } else {
                                    1usize
                                };
                                let ny_off = ny << 8;
                                for nz in nz_range.clone() {
                                    let (lz0, lz1) = match dsz {
                                        -1 => (0usize, 0usize),
                                        1 => (15usize, 15usize),
                                        _ => (nz.saturating_sub(1), (nz + 1).min(15)),
                                    };
                                    let mut raw = 0u16;
                                    for ly in ly0..=ly1 {
                                        let lbase = ly << 4;
                                        for lz in lz0..=lz1 {
                                            raw |= diff_rows[lbase | lz];
                                        }
                                    }
                                    let mut mx = match dsx {
                                        -1 => (raw & 1) << 15,
                                        1 => raw >> 15,
                                        _ => raw | (raw << 1) | (raw >> 1),
                                    };
                                    if mx == 0 {
                                        continue;
                                    }
                                    let iz = if nz_t == 1 || crate::mesh::cell(bz_base + nz as i32) == tz0 {
                                        0usize
                                    } else {
                                        1usize
                                    };
                                    let row_off = ny_off | (nz << 4);
                                    while mx != 0 {
                                        let nx = mx.trailing_zeros() as usize;
                                        mx &= mx - 1;
                                        if blocks[row_off | nx] != 0 {
                                            let ix = if nx_t == 1 || crate::mesh::cell(bx_base + nx as i32) == tx0 {
                                                0usize
                                            } else {
                                                1usize
                                            };
                                            let bit = 1u8 << ((ix << 2) | (iz << 1) | iy);
                                            if needed & bit != 0 {
                                                sec_set.insert((
                                                    (txs[ix], tzs[iz]),
                                                    [nsx, psys[iy], nsz],
                                                ));
                                                needed &= !bit;
                                                if needed == 0 {
                                                    done = true;
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                    if done {
                                        break;
                                    }
                                }
                                if done {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        self.glow_scratch = scratch;
    }

    fn compact_level(level: &mut Level, clip: &Clip) {
        if let Level::Cells(cells) = level {
            let full = clip.x.1 - clip.x.0 == 15 && clip.y.1 - clip.y.0 == 15 && clip.z.1 - clip.z.0 == 15;
            let first = cells[cell(clip.x.0, clip.y.0, clip.z.0)];
            let same = if full {
                cells.iter().all(|&v| v == first)
            } else {
                (clip.y.0..=clip.y.1)
                    .all(|y| (clip.z.0..=clip.z.1).all(|z| (clip.x.0..=clip.x.1).all(|x| cells[cell(x, y, z)] == first)))
            };
            if same {
                *level = Level::Uniform(first);
            }
        }
    }

    // Whether chunk column cx, cz is built and holds a block at a position
    // `edits` does not name.
    fn holds_block_besides(&self, cx: i32, cz: i32, edits: &HashMap<[i32; 3], u16>) -> bool {
        if self.columns.binary_search(&(cx, cz)).is_err() {
            return false;
        }
        let first = self.slot(cx, self.section_min[1], cz);
        (0..self.section_size[1] as usize).any(|n| {
            let sy = self.section_min[1] + n as i32;
            self.sections[first + n].blocks.as_ref().is_some_and(|blocks| {
                blocks.iter().enumerate().any(|(at, &block)| block != 0 && !edits.contains_key(&[(cx << 4) | (at as i32 & 15), (sy << 4) | (at as i32 >> 8), (cz << 4) | (at as i32 >> 4 & 15)]))
            })
        })
    }

    // Makes the lit volume the one `bounds` give. Every block must lie
    // within them and within the bounds before. A cell both volumes hold
    // keeps its light; a cell new to the volume takes what a fresh read
    // gives it: full sky light and no block light past the columns and
    // above the heights the volume held, and below them the light of its
    // column's lowest cell (see the top of this file).
    fn resize(&mut self, bounds: [i32; 6]) -> Result<(), String> {
        let old = self.frame();
        let frame = Frame::try_of(bounds)?;
        self.bounds = bounds;
        if frame == old {
            return Ok(());
        }
        let old_max_y = old.min[1] + old.size[1] - 1;
        let floor: Vec<i8> = if frame.min[1] < old.min[1] {
            (0..old.size[0] * old.size[2])
                .map(|column| {
                    let (x, z) = (old.min[0] + column % old.size[0], old.min[2] + column / old.size[0]);
                    self.section(x, old.min[1], z).sky.get(cell(x, old.min[1], z))
                })
                .collect()
        } else {
            Vec::new()
        };
        // The sky light of a cell the old volume did not hold.
        let new_sky = |x: i32, y: i32, z: i32| -> i8 {
            if !old.footprint(x, z) || y > old_max_y {
                15
            } else {
                floor[((z - old.min[2]) * old.size[0] + (x - old.min[0])) as usize]
            }
        };

        let mut sections: Vec<Option<Section>> = std::mem::take(&mut self.sections).into_iter().map(Some).collect();
        let mut kept = Vec::new();
        let mut made = Vec::new();
        let mut grid = Vec::with_capacity((frame.section_size[0] * frame.section_size[1] * frame.section_size[2]) as usize);
        for nx in 0..frame.section_size[0] {
            for nz in 0..frame.section_size[2] {
                for ny in 0..frame.section_size[1] {
                    let s = [frame.section_min[0] + nx, frame.section_min[1] + ny, frame.section_min[2] + nz];
                    if old.has_section(s) {
                        kept.push((grid.len(), s));
                        grid.push(sections[old.slot(s)].take().unwrap());
                        continue;
                    }
                    // A section the old volume did not reach: its cells are all new, by column.
                    let mut map = [0i8; 256];
                    for (column, value) in map.iter_mut().enumerate() {
                        *value = new_sky((s[0] << 4) | (column as i32 & 15), s[1] << 4, (s[2] << 4) | (column as i32 >> 4));
                    }
                    let sky = if map.iter().all(|&value| value == map[0]) { Level::Uniform(map[0]) } else { Level::Columns(Arc::new(map)) };
                    made.push((grid.len(), s));
                    grid.push(Section { sky, ..Section::open() });
                }
            }
        }
        self.sections = grid;
        [self.min_x, self.min_y, self.min_z] = frame.min;
        [self.size_x, self.size_y, self.size_z] = frame.size;
        self.section_min = frame.section_min;
        self.section_size = frame.section_size;

        // The new cells of the sections both volumes reach.
        for &(slot, [sx, sy, sz]) in &kept {
            let (was, now) = (old.clip(sx, sy, sz), frame.clip(sx, sy, sz));
            if was.x.0 <= now.x.0 && was.x.1 >= now.x.1 && was.y.0 <= now.y.0 && was.y.1 >= now.y.1 && was.z.0 <= now.z.0 && was.z.1 >= now.z.1 {
                continue;
            }
            let section = &mut self.sections[slot];
            for y in now.y.0..=now.y.1 {
                for z in now.z.0..=now.z.1 {
                    for x in now.x.0..=now.x.1 {
                        if old.inside(x, y, z) {
                            continue;
                        }
                        let at = cell(x, y, z);
                        let value = new_sky(x, y, z);
                        if section.sky.get(at) != value {
                            section.sky.cells()[at] = value;
                        }
                        if section.glow.get(at) != 0 {
                            section.glow.cells()[at] = 0;
                        }
                    }
                }
            }
        }
        // A new section next to one holding blocks is near.
        for &(slot, [sx, sy, sz]) in &made {
            let near = (sx - 1..=sx + 1).any(|nx| (sy - 1..=sy + 1).any(|ny| (sz - 1..=sz + 1).any(|nz| frame.has_section([nx, ny, nz]) && self.sections[frame.slot([nx, ny, nz])].blocks.is_some())));
            self.sections[slot].near = near;
        }

        // A column nothing stops sky light in is open down to the volume's floor.
        let mut open = vec![frame.min[1]; (frame.size[0] * frame.size[2]) as usize];
        for z in frame.min[2]..frame.min[2] + frame.size[2] {
            for x in frame.min[0]..frame.min[0] + frame.size[0] {
                if old.footprint(x, z) {
                    let was = self.open[((z - old.min[2]) * old.size[0] + (x - old.min[0])) as usize];
                    open[((z - frame.min[2]) * frame.size[0] + (x - frame.min[0])) as usize] = if was == old.min[1] { frame.min[1] } else { was };
                }
            }
        }
        self.open = open;
        self.refresh_strict_interior();
        Ok(())
    }

    #[inline(always)]
    fn slot(&self, sx: i32, sy: i32, sz: i32) -> usize {
        (((sx - self.section_min[0]) * self.section_size[2] + (sz - self.section_min[2])) * self.section_size[1] + (sy - self.section_min[1])) as usize
    }

    fn has_section(&self, sx: i32, sy: i32, sz: i32) -> bool {
        let [x, y, z] = [sx - self.section_min[0], sy - self.section_min[1], sz - self.section_min[2]];
        x >= 0 && x < self.section_size[0] && y >= 0 && y < self.section_size[1] && z >= 0 && z < self.section_size[2]
    }

    #[inline(always)]
    fn section(&self, x: i32, y: i32, z: i32) -> &Section {
        &self.sections[self.slot(x >> 4, y >> 4, z >> 4)]
    }

    #[inline(always)]
    fn column(&self, x: i32, z: i32) -> usize {
        ((z - self.min_z) * self.size_x + (x - self.min_x)) as usize
    }

    #[inline(always)]
    fn inside(&self, x: i32, y: i32, z: i32) -> bool {
        x >= self.min_x
            && x < self.min_x + self.size_x
            && y >= self.min_y
            && y < self.min_y + self.size_y
            && z >= self.min_z
            && z < self.min_z + self.size_z
    }

    fn footprint(&self, x: i32, z: i32) -> bool {
        x >= self.min_x && x < self.min_x + self.size_x && z >= self.min_z && z < self.min_z + self.size_z
    }

    // The cells of section sx, sy, sz inside the volume.
    fn clip(&self, sx: i32, sy: i32, sz: i32) -> Clip {
        let range = |s: i32, min: i32, size: i32| ((s << 4).max(min), ((s << 4) + 15).min(min + size - 1));
        Clip { x: range(sx, self.min_x, self.size_x), y: range(sy, self.min_y, self.size_y), z: range(sz, self.min_z, self.size_z) }
    }

    fn alloc_section_blocks(&mut self, slot: usize, sx: i32, sy: i32, sz: i32) {
        self.sections[slot].blocks = Some(Box::new([0; 4096]));
        for nx in sx - 1..=sx + 1 {
            for ny in sy - 1..=sy + 1 {
                for nz in sz - 1..=sz + 1 {
                    if self.has_section(nx, ny, nz) {
                        let near = self.slot(nx, ny, nz);
                        self.sections[near].near = true;
                    }
                }
            }
        }
    }

    // Sets a block inside the volume, giving its section blocks if it has none.
    fn set(&mut self, x: i32, y: i32, z: i32, value: u16) {
        let slot = self.slot(x >> 4, y >> 4, z >> 4);
        if self.sections[slot].blocks.is_none() {
            if value == 0 {
                return;
            }
            self.alloc_section_blocks(slot, x >> 4, y >> 4, z >> 4);
        }
        self.sections[slot].blocks.as_mut().unwrap()[cell(x, y, z)] = value;
    }

    #[inline(always)]
    pub fn has_blocks(&self, x: i32, y: i32, z: i32) -> bool {
        self.inside(x, y, z) && self.section(x, y, z).blocks.is_some()
    }

    #[inline(always)]
    fn palette_at(&self, x: i32, y: i32, z: i32) -> usize {
        if self.inside(x, y, z) {
            match &self.section(x, y, z).blocks {
                Some(blocks) => blocks[cell(x, y, z)] as usize,
                None => 0,
            }
        } else {
            0
        }
    }

    // Whether the blueprint names a block at a position (column spans count
    // these, whatever their state).
    pub fn occupied(&self, [x, y, z]: [i32; 3]) -> bool {
        self.palette_at(x, y, z) != 0
    }

    // The lit volume: its lowest corner and its size.
    pub fn volume(&self) -> ([i32; 3], [i32; 3]) {
        ([self.min_x, self.min_y, self.min_z], [self.size_x, self.size_y, self.size_z])
    }

    // The state the world holds at a position (BlueprintWorld's chunks).
    pub fn block(&self, [x, y, z]: [i32; 3]) -> u32 {
        self.palette[self.palette_at(x, y, z)]
    }

    // The state and the (sky, block) light at a position, as `block` and
    // `light` give them.
    #[inline(always)]
    pub fn look(&self, [x, y, z]: [i32; 3]) -> (u32, i32, i32) {
        if !self.inside(x, y, z) {
            return (self.palette[0], 15, 0);
        }
        let section = self.section(x, y, z);
        let at = cell(x, y, z);
        let block = section.blocks.as_ref().map_or(0, |blocks| blocks[at]);
        (self.palette[block as usize], section.sky.get(at) as i32, section.glow.get(at) as i32)
    }

    // Reads the 3x3 axis-aligned plane centered at `f` along axes `(a1, a2)`
    // with a single section lookup whenever all 9 cells share one section.
    #[inline]
    pub fn look_plane(&self, f: [i32; 3], a1: usize, a2: usize) -> Plane3x3 {
        let min = [self.min_x, self.min_y, self.min_z];
        let max_excl = [self.min_x + self.size_x, self.min_y + self.size_y, self.min_z + self.size_z];
        let a3 = 3 - a1 - a2;
        if f[a3] < min[a3] || f[a3] >= max_excl[a3] {
            return Plane3x3::UniformAir(self.palette[0], 15, 0);
        }
        let l1 = f[a1] & 15;
        let l2 = f[a2] & 15;
        if l1 >= 1
            && l1 <= 14
            && l2 >= 1
            && l2 <= 14
            && f[a1] > min[a1]
            && f[a1] + 1 < max_excl[a1]
            && f[a2] > min[a2]
            && f[a2] + 1 < max_excl[a2]
        {
            let section = self.section(f[0], f[1], f[2]);
            if section.blocks.is_none() {
                if let (Level::Uniform(s), Level::Uniform(g)) = (&section.sky, &section.glow) {
                    return Plane3x3::UniformAir(self.palette[0], *s as i32, *g as i32);
                }
            }
            const CELL_STRIDE: [isize; 3] = [1, 256, 16];
            let base = cell(f[0], f[1], f[2]) as isize;
            let s1 = CELL_STRIDE[a1];
            let s2 = CELL_STRIDE[a2];
            let mut out = [(self.palette[0], 15, 0); 9];
            let blocks = section.blocks.as_deref();
            for d1 in -1isize..=1 {
                let row_base = base + d1 * s1;
                let row_slot = ((d1 + 1) * 3) as usize;
                for d2 in -1isize..=1 {
                    let at = (row_base + d2 * s2) as usize;
                    let block = blocks.map_or(0, |b| b[at]);
                    out[row_slot + (d2 + 1) as usize] = (
                        self.palette[block as usize],
                        section.sky.get(at) as i32,
                        section.glow.get(at) as i32,
                    );
                }
            }
            return Plane3x3::Cells(out);
        }
        let mut out = [(self.palette[0], 15, 0); 9];
        for d1 in -1i32..=1 {
            let row_slot = ((d1 + 1) * 3) as usize;
            for d2 in -1i32..=1 {
                let mut p = f;
                p[a1] += d1;
                p[a2] += d2;
                out[row_slot + (d2 + 1) as usize] = self.look(p);
            }
        }
        Plane3x3::Cells(out)
    }

    // Copies an exact 18x18x18 `(sky, block)` light halo around `[ox..ox+16,
    // oy..oy+16, oz..oz+16]` (cells `[origin - 1 ..= origin + 16]`, indexed by
    // `(hy * 18 + hz) * 18 + hx`) using direct section slice copies.
    pub fn fill_light_halo(&self, origin: [i32; 3], sky: &mut [u8; 5832], block: &mut [u8; 5832]) {
        sky.fill(15);
        block.fill(0);
        let h_min = [origin[0] - 1, origin[1] - 1, origin[2] - 1];
        let h_max = [origin[0] + 16, origin[1] + 16, origin[2] + 16];
        let v_min = [self.min_x, self.min_y, self.min_z];
        let v_max = [
            self.min_x + self.size_x - 1,
            self.min_y + self.size_y - 1,
            self.min_z + self.size_z - 1,
        ];
        let x0 = h_min[0].max(v_min[0]);
        let x1 = h_max[0].min(v_max[0]);
        let y0 = h_min[1].max(v_min[1]);
        let y1 = h_max[1].min(v_max[1]);
        let z0 = h_min[2].max(v_min[2]);
        let z1 = h_max[2].min(v_max[2]);
        if x0 > x1 || y0 > y1 || z0 > z1 {
            return;
        }
        for sx in (x0 >> 4)..=(x1 >> 4) {
            let cx0 = x0.max(sx << 4);
            let cx1 = x1.min((sx << 4) + 15);
            let lx0 = (cx0 & 15) as usize;
            let len_x = (cx1 - cx0 + 1) as usize;
            let hx0 = (cx0 - h_min[0]) as usize;
            for sz in (z0 >> 4)..=(z1 >> 4) {
                let cz0 = z0.max(sz << 4);
                let cz1 = z1.min((sz << 4) + 15);
                let lz0 = (cz0 & 15) as usize;
                let lz1 = (cz1 & 15) as usize;
                let hz0 = (cz0 - h_min[2]) as usize;
                for sy in (y0 >> 4)..=(y1 >> 4) {
                    let cy0 = y0.max(sy << 4);
                    let cy1 = y1.min((sy << 4) + 15);
                    let ly0 = (cy0 & 15) as usize;
                    let ly1 = (cy1 & 15) as usize;
                    let hy0 = (cy0 - h_min[1]) as usize;
                    let sec = &self.sections[self.slot(sx, sy, sz)];
                    match &sec.sky {
                        Level::Uniform(15) => {}
                        Level::Uniform(v) => {
                            let val = *v as u8;
                            for (dy, _) in (ly0..=ly1).enumerate() {
                                let y_dst = (hy0 + dy) * 324;
                                for (dz, _) in (lz0..=lz1).enumerate() {
                                    let dst = y_dst + (hz0 + dz) * 18 + hx0;
                                    sky[dst..dst + len_x].fill(val);
                                }
                            }
                        }
                        Level::Columns(map) => {
                            for (dy, _) in (ly0..=ly1).enumerate() {
                                let y_dst = (hy0 + dy) * 324;
                                for (dz, lz) in (lz0..=lz1).enumerate() {
                                    let src = (lz << 4) | lx0;
                                    let dst = y_dst + (hz0 + dz) * 18 + hx0;
                                    for i in 0..len_x {
                                        sky[dst + i] = map[src + i] as u8;
                                    }
                                }
                            }
                        }
                        Level::Cells(cells) => {
                            for (dy, ly) in (ly0..=ly1).enumerate() {
                                let y_dst = (hy0 + dy) * 324;
                                let y_src = ly << 8;
                                for (dz, lz) in (lz0..=lz1).enumerate() {
                                    let src = y_src | (lz << 4) | lx0;
                                    let dst = y_dst + (hz0 + dz) * 18 + hx0;
                                    for i in 0..len_x {
                                        sky[dst + i] = cells[src + i] as u8;
                                    }
                                }
                            }
                        }
                    }
                    match &sec.glow {
                        Level::Uniform(0) => {}
                        Level::Uniform(v) => {
                            let val = *v as u8;
                            for (dy, _) in (ly0..=ly1).enumerate() {
                                let y_dst = (hy0 + dy) * 324;
                                for (dz, _) in (lz0..=lz1).enumerate() {
                                    let dst = y_dst + (hz0 + dz) * 18 + hx0;
                                    block[dst..dst + len_x].fill(val);
                                }
                            }
                        }
                        Level::Columns(map) => {
                            for (dy, _) in (ly0..=ly1).enumerate() {
                                let y_dst = (hy0 + dy) * 324;
                                for (dz, lz) in (lz0..=lz1).enumerate() {
                                    let src = (lz << 4) | lx0;
                                    let dst = y_dst + (hz0 + dz) * 18 + hx0;
                                    for i in 0..len_x {
                                        block[dst + i] = map[src + i] as u8;
                                    }
                                }
                            }
                        }
                        Level::Cells(cells) => {
                            for (dy, ly) in (ly0..=ly1).enumerate() {
                                let y_dst = (hy0 + dy) * 324;
                                let y_src = ly << 8;
                                for (dz, lz) in (lz0..=lz1).enumerate() {
                                    let src = y_src | (lz << 4) | lx0;
                                    let dst = y_dst + (hz0 + dz) * 18 + hx0;
                                    for i in 0..len_x {
                                        block[dst + i] = cells[src + i] as u8;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Copies an exact 18x18x18 `(state, sky, block)` halo around `[ox..ox+16,
    // oy..oy+16, oz..oz+16]` (cells `[origin - 1 ..= origin + 16]`, indexed by
    // `(hy * 18 + hz) * 18 + hx`).
    pub fn fill_halo(
        &self,
        origin: [i32; 3],
        states: &mut [u32; 5832],
        sky: &mut [u8; 5832],
        block: &mut [u8; 5832],
    ) {
        self.fill_light_halo(origin, sky, block);
        states.fill(self.palette[0]);
        let h_min = [origin[0] - 1, origin[1] - 1, origin[2] - 1];
        let h_max = [origin[0] + 16, origin[1] + 16, origin[2] + 16];
        let v_min = [self.min_x, self.min_y, self.min_z];
        let v_max = [
            self.min_x + self.size_x - 1,
            self.min_y + self.size_y - 1,
            self.min_z + self.size_z - 1,
        ];
        let x0 = h_min[0].max(v_min[0]);
        let x1 = h_max[0].min(v_max[0]);
        let y0 = h_min[1].max(v_min[1]);
        let y1 = h_max[1].min(v_max[1]);
        let z0 = h_min[2].max(v_min[2]);
        let z1 = h_max[2].min(v_max[2]);
        if x0 > x1 || y0 > y1 || z0 > z1 {
            return;
        }
        let palette = &self.palette;
        for sx in (x0 >> 4)..=(x1 >> 4) {
            let cx0 = x0.max(sx << 4);
            let cx1 = x1.min((sx << 4) + 15);
            let lx0 = (cx0 & 15) as usize;
            let len_x = (cx1 - cx0 + 1) as usize;
            let hx0 = (cx0 - h_min[0]) as usize;
            for sz in (z0 >> 4)..=(z1 >> 4) {
                let cz0 = z0.max(sz << 4);
                let cz1 = z1.min((sz << 4) + 15);
                let lz0 = (cz0 & 15) as usize;
                let lz1 = (cz1 & 15) as usize;
                let hz0 = (cz0 - h_min[2]) as usize;
                for sy in (y0 >> 4)..=(y1 >> 4) {
                    let Some(blocks) = self.sections[self.slot(sx, sy, sz)].blocks.as_deref() else {
                        continue;
                    };
                    let cy0 = y0.max(sy << 4);
                    let cy1 = y1.min((sy << 4) + 15);
                    let ly0 = (cy0 & 15) as usize;
                    let ly1 = (cy1 & 15) as usize;
                    let hy0 = (cy0 - h_min[1]) as usize;
                    for (dy, ly) in (ly0..=ly1).enumerate() {
                        let y_dst = (hy0 + dy) * 324;
                        let y_src = ly << 8;
                        for (dz, lz) in (lz0..=lz1).enumerate() {
                            let src = y_src | (lz << 4) | lx0;
                            let dst = y_dst + (hz0 + dz) * 18 + hx0;
                            for i in 0..len_x {
                                let p = blocks[src + i];
                                if p != 0 {
                                    states[dst + i] = palette[p as usize];
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // The (sky, block) light the world holds at a position: open sky
    // outside the lit volume.
    #[inline(always)]
    pub fn light(&self, [x, y, z]: [i32; 3]) -> (i32, i32) {
        if self.inside(x, y, z) {
            let section = self.section(x, y, z);
            let at = cell(x, y, z);
            (section.sky.get(at) as i32, section.glow.get(at) as i32)
        } else {
            (15, 0)
        }
    }

    // The span BlueMap walks down a column: its highest to lowest block,
    // widened to steps of 8 (an empty column spans y = -64 to -57).
    pub fn span(&self, x: i32, z: i32) -> (i32, i32) {
        match self.columns.binary_search(&(x >> 4, z >> 4)) {
            Ok(at) => self.spans[at][(((z & 15) << 4) | (x & 15)) as usize],
            Err(_) => (-65 | 7, -64),
        }
    }

    fn column_spans(&self, cx: i32, cz: i32) -> [(i32, i32); 256] {
        let (x0, z0) = (cx << 4, cz << 4);
        let mut spans = [(-65 | 7, -64); 256];
        let full_inside = x0 >= self.min_x
            && x0 + 15 < self.min_x + self.size_x
            && z0 >= self.min_z
            && z0 + 15 < self.min_z + self.size_z;
        if !full_inside {
            for (column, span) in spans.iter_mut().enumerate() {
                let column = column as i32;
                *span = self.column_span(x0 | (column & 15), z0 | (column >> 4));
            }
            return spans;
        }
        let first = self.slot(cx, self.section_min[1], cz);
        let height = self.section_size[1] as usize;
        let mut top = [i32::MIN; 256];
        let mut bottom = [i32::MAX; 256];
        for n in 0..height {
            let Some(blocks) = self.sections[first + n].blocks.as_deref() else {
                continue;
            };
            let sy_base = (self.section_min[1] + n as i32) << 4;
            for ly in 0..16 {
                let y = sy_base + ly as i32;
                let layer = &blocks[ly * 256..(ly + 1) * 256];
                for (ci, chunk) in layer.chunks_exact(4).enumerate() {
                    if (chunk[0] | chunk[1] | chunk[2] | chunk[3]) == 0 {
                        continue;
                    }
                    let base = ci * 4;
                    for j in 0..4 {
                        if chunk[j] != 0 {
                            let xz = base + j;
                            if bottom[xz] == i32::MAX {
                                bottom[xz] = y;
                            }
                            top[xz] = y;
                        }
                    }
                }
            }
        }
        for xz in 0..256 {
            if top[xz] != i32::MIN {
                spans[xz] = (top[xz] | 7, bottom[xz] & !7);
            }
        }
        spans
    }

    fn column_span(&self, x: i32, z: i32) -> (i32, i32) {
        // The heights of the column's blocks, highest and lowest.
        let mut top = -65;
        let mut bottom = -64;
        if self.footprint(x, z) {
            let first = self.slot(x >> 4, self.section_min[1], z >> 4);
            let held = |n: usize| self.sections[first + n].blocks.as_ref();
            let heights = |n: usize| (0..16).map(move |y| ((self.section_min[1] + n as i32) << 4) + y);
            let height = self.section_size[1] as usize;
            let highest = (0..height).rev().find_map(|n| held(n).and_then(|blocks| heights(n).rev().find(|&y| blocks[cell(x, y, z)] != 0)));
            if let Some(highest) = highest {
                top = highest;
                bottom = (0..height).find_map(|n| held(n).and_then(|blocks| heights(n).find(|&y| blocks[cell(x, y, z)] != 0))).unwrap();
            }
        }
        (top | 7, bottom & !7)
    }

    // Whether light cannot pass from `source` into its neighbour `target` in
    // `direction`: the face shapes the two turn to each other occlude
    // (Shapes.faceShapeOccludes, as Paper's light engine tests them).
    #[inline(always)]
    fn closed(pack: &Pack, source: &Lit, target: &Lit, direction: usize) -> bool {
        pack.occludes[source.faces[direction] as usize * pack.shapes + target.faces[OPPOSITE[direction]] as usize]
    }

    // The lowest height of column x, z that sky light reaches straight down
    // from the top of the volume: it stops at the first block that blocks
    // light, or whose face shapes and those of the block above close the
    // face between them.
    fn sky_stop(&self, pack: &Pack, x: i32, z: i32) -> i32 {
        let air = self.lit[0];
        let air_open = !pack.occludes[0];
        let mut above = air;
        let mut above_is_air = true;
        let col_base = self.slot(x >> 4, self.section_min[1], z >> 4);
        let xz = (((z & 15) << 4) | (x & 15)) as usize;
        let mut y = self.min_y + self.size_y - 1;
        while y >= self.min_y {
            let sy_idx = ((y >> 4) - self.section_min[1]) as usize;
            match &self.sections[col_base + sy_idx].blocks {
                None => {
                    if !above_is_air && Self::closed(pack, &above, &air, 0) {
                        return y + 1;
                    }
                    if above_is_air && !air_open {
                        return y + 1;
                    }
                    above = air;
                    above_is_air = true;
                    y = ((y >> 4) << 4) - 1;
                }
                Some(blocks) => {
                    let floor = ((y >> 4) << 4).max(self.min_y);
                    while y >= floor {
                        let b = blocks[((y & 15) as usize) << 8 | xz];
                        if b == 0 && above_is_air && air_open {
                            y -= 1;
                            continue;
                        }
                        let block = self.lit[b as usize];
                        if block.light_block != 0 || Self::closed(pack, &above, &block, 0) {
                            return y + 1;
                        }
                        above = block;
                        above_is_air = b == 0;
                        y -= 1;
                    }
                }
            }
        }
        self.min_y
    }

    // The chunk columns (section x, z) holding a column `region` marks, sorted.
    fn region_chunks(&self, region: &Region) -> Vec<(i32, i32)> {
        let mut chunks = HashSet::new();
        for &(x, z) in &region.marked {
            chunks.insert((x >> 4, z >> 4));
        }
        let mut chunks: Vec<(i32, i32)> = chunks.into_iter().collect();
        chunks.sort_unstable();
        chunks
    }

    // The sky light of the sections of chunk column cx, cz that are not near
    // a block: 15 less the distance to the nearest column of the volume that
    // is open to the sky at their height. No block is within 16 of them, so
    // which columns within 15 are open is the same at every height of a run
    // of such sections, as is the light.
    fn far_light_column(&self, cx: i32, cz: i32, col_sections: &mut [Section]) {
        let height = col_sections.len() as i32;
        let mut n = height - 1;
        while n >= 0 {
            if col_sections[n as usize].near {
                n -= 1;
                continue;
            }
            let top = n;
            while n >= 0 && !col_sections[n as usize].near {
                n -= 1;
            }
            let y = ((self.section_min[1] + n + 1) << 4).max(self.min_y);
            let level = self.far_level(cx, cz, y);
            for m in n + 1..=top {
                col_sections[m as usize].sky = level.clone();
                col_sections[m as usize].glow = Level::Uniform(0);
            }
        }
    }

    fn far_level(&self, cx: i32, cz: i32, y: i32) -> Level {
        let (x0, z0) = (cx << 4, cz << 4);
        let open = |x: i32, z: i32| self.footprint(x, z) && self.open[self.column(x, z)] <= y;
        if (z0..z0 + 16).all(|z| (x0..x0 + 16).all(|x| !self.footprint(x, z) || open(x, z))) {
            return Level::Uniform(15);
        }
        // Manhattan distances to an open column, capped at 16, over the
        // chunk and the 16 columns around it (two passes of a distance transform).
        let mut d = [[16u8; 48]; 48];
        for (wz, row) in d.iter_mut().enumerate() {
            for (wx, distance) in row.iter_mut().enumerate() {
                if open(x0 - 16 + wx as i32, z0 - 16 + wz as i32) {
                    *distance = 0;
                }
            }
        }
        for wz in 0..48 {
            for wx in 0..48 {
                let mut best = d[wz][wx];
                if wx > 0 {
                    best = best.min(d[wz][wx - 1] + 1);
                }
                if wz > 0 {
                    best = best.min(d[wz - 1][wx] + 1);
                }
                d[wz][wx] = best.min(16);
            }
        }
        for wz in (0..48).rev() {
            for wx in (0..48).rev() {
                let mut best = d[wz][wx];
                if wx < 47 {
                    best = best.min(d[wz][wx + 1] + 1);
                }
                if wz < 47 {
                    best = best.min(d[wz + 1][wx] + 1);
                }
                d[wz][wx] = best.min(16);
            }
        }
        let mut map = [0i8; 256];
        let mut single: Option<i8> = None;
        let mut uniform = true;
        for z in 0..16 {
            for x in 0..16 {
                let value = 15 - (d[z + 16][x + 16] as i8).min(15);
                map[z << 4 | x] = value;
                if self.footprint(x0 + x as i32, z0 + z as i32) {
                    match single {
                        None => single = Some(value),
                        Some(first) if first != value => uniform = false,
                        _ => {}
                    }
                }
            }
        }
        if uniform {
            if let Some(value) = single {
                return Level::Uniform(value);
            }
        }
        Level::Columns(Arc::new(map))
    }

    // Computes the light of the columns `region` marks (`None` marks every
    // column of the volume), all heights, from their blocks, taking the light
    // of the unmarked columns beside them as it stands.
    fn relight(&mut self, pack: &Pack, region: Option<&Region>) {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
        let chunks = match region {
            Some(region) => self.region_chunks(region),
            None => {
                let mut chunks = Vec::with_capacity((self.section_size[0] * self.section_size[2]) as usize);
                for sx in self.section_min[0]..self.section_min[0] + self.section_size[0] {
                    for sz in self.section_min[2]..self.section_min[2] + self.section_size[2] {
                        chunks.push((sx, sz));
                    }
                }
                chunks
            }
        };
        let max_y = self.min_y + self.size_y - 1;
        let (bottom, height) = (self.section_min[1], self.section_size[1]);
        let height_u = height as usize;
        match region {
            Some(region) => {
                for &(x, z) in &region.marked {
                    let column = self.column(x, z);
                    self.open[column] = self.sky_stop(pack, x, z);
                }
            }
            None => {
                let sx = self.size_x as usize;
                let sz = self.size_z as usize;
                if sx * sz >= 4096 && threads > 1 {
                    let mut open = std::mem::take(&mut self.open);
                    let rows_per = sz.div_ceil(threads);
                    std::thread::scope(|s| {
                        let world_ref = &*self;
                        for (ti, chunk) in open.chunks_mut(rows_per * sx).enumerate() {
                            let z_start = world_ref.min_z + (ti * rows_per) as i32;
                            s.spawn(move || {
                                for (rz, row) in chunk.chunks_exact_mut(sx).enumerate() {
                                    let z = z_start + rz as i32;
                                    for (rx, dst) in row.iter_mut().enumerate() {
                                        *dst = world_ref.sky_stop(pack, world_ref.min_x + rx as i32, z);
                                    }
                                }
                            });
                        }
                    });
                    self.open = open;
        self.refresh_strict_interior();
                } else {
                    let mut column = 0;
                    for z in self.min_z..self.min_z + self.size_z {
                        for x in self.min_x..self.min_x + self.size_x {
                            self.open[column] = self.sky_stop(pack, x, z);
                            column += 1;
                        }
                    }
                }
            }
        }
        // Compute far-section sky/glow light and reset near-section cells.
        // For full-world relights, each chunk column owns a contiguous slice of
        // `height_u` sections in `self.sections`, so both phases run in parallel.
        if region.is_none() && chunks.len() >= 32 && threads > 1 {
            let mut sections = std::mem::take(&mut self.sections);
            let cols_per = chunks.len().div_ceil(threads);
            let smin_x = self.section_min[0];
            let smin_z = self.section_min[2];
            let ssize_z = self.section_size[2] as usize;
            std::thread::scope(|s| {
                let world_ref = &*self;
                for (ti, sec_chunk) in sections.chunks_mut(cols_per * height_u).enumerate() {
                    let first_col = ti * cols_per;
                    s.spawn(move || {
                        for (local_col, col_secs) in sec_chunk.chunks_exact_mut(height_u).enumerate() {
                            let col_idx = first_col + local_col;
                            let cx = smin_x + (col_idx / ssize_z) as i32;
                            let cz = smin_z + (col_idx % ssize_z) as i32;
                            world_ref.far_light_column(cx, cz, col_secs);
                            for (n, section) in col_secs.iter_mut().enumerate() {
                                if !section.near {
                                    continue;
                                }
                                let sy = bottom + n as i32;
                                let clip = world_ref.clip(cx, sy, cz);
                                let needs_sky = !section.sky.is(15)
                                    || (clip.z.0..=clip.z.1).any(|z| {
                                        (clip.x.0..=clip.x.1).any(|x| world_ref.open[world_ref.column(x, z)] > clip.y.0)
                                    });
                                if needs_sky {
                                    let sky = section.sky.cells();
                                    for z in clip.z.0..=clip.z.1 {
                                        for x in clip.x.0..=clip.x.1 {
                                            let open = world_ref.open[world_ref.column(x, z)];
                                            let xz = (((z & 15) << 4) | (x & 15)) as usize;
                                            for y in clip.y.0..=clip.y.1 {
                                                sky[((y & 15) as usize) << 8 | xz] = if y >= open { 15 } else { 0 };
                                            }
                                        }
                                    }
                                }
                                if !section.glow.is(0) {
                                    section.glow = Level::Uniform(0);
                                }
                            }
                        }
                    });
                }
            });
            self.sections = sections;
        } else {
            let mut sections = std::mem::take(&mut self.sections);
            for &(cx, cz) in &chunks {
                let first = self.slot(cx, bottom, cz);
                self.far_light_column(cx, cz, &mut sections[first..first + height_u]);
            }
            self.sections = sections;
            for &(cx, cz) in &chunks {
                let first = self.slot(cx, bottom, cz);
                for n in 0..height_u {
                    let slot = first + n;
                    if !self.sections[slot].near {
                        continue;
                    }
                    let sy = bottom + n as i32;
                    let clip = self.clip(cx, sy, cz);
                    match region {
                        None => {
                            let needs_sky = !self.sections[slot].sky.is(15)
                                || (clip.z.0..=clip.z.1).any(|z| {
                                    (clip.x.0..=clip.x.1).any(|x| self.open[self.column(x, z)] > clip.y.0)
                                });
                            if needs_sky {
                                let open_slice = &self.open;
                                let (min_x, min_z, size_x) = (self.min_x, self.min_z, self.size_x);
                                let sky = self.sections[slot].sky.cells();
                                for z in clip.z.0..=clip.z.1 {
                                    for x in clip.x.0..=clip.x.1 {
                                        let open = open_slice[((z - min_z) * size_x + (x - min_x)) as usize];
                                        let xz = (((z & 15) << 4) | (x & 15)) as usize;
                                        for y in clip.y.0..=clip.y.1 {
                                            sky[((y & 15) as usize) << 8 | xz] = if y >= open { 15 } else { 0 };
                                        }
                                    }
                                }
                            }
                            if !self.sections[slot].glow.is(0) {
                                self.sections[slot].glow = Level::Uniform(0);
                            }
                        }
                        Some(reg) => {
                            let mut any_below_open = false;
                            if self.sections[slot].sky.is(15) {
                                'scan: for z in clip.z.0..=clip.z.1 {
                                    for x in clip.x.0..=clip.x.1 {
                                        if reg.contains(x, z) && self.open[self.column(x, z)] > clip.y.0 {
                                            any_below_open = true;
                                            break 'scan;
                                        }
                                    }
                                }
                            } else {
                                any_below_open = true;
                            }
                            if any_below_open {
                                let open_slice = &self.open;
                                let (min_x, min_z, size_x) = (self.min_x, self.min_z, self.size_x);
                                let sky = self.sections[slot].sky.cells();
                                for z in clip.z.0..=clip.z.1 {
                                    for x in clip.x.0..=clip.x.1 {
                                        if reg.contains(x, z) {
                                            let open = open_slice[((z - min_z) * size_x + (x - min_x)) as usize];
                                            let xz = (((z & 15) << 4) | (x & 15)) as usize;
                                            for y in clip.y.0..=clip.y.1 {
                                                sky[((y & 15) as usize) << 8 | xz] = if y >= open { 15 } else { 0 };
                                            }
                                        }
                                    }
                                }
                            }
                            if !self.sections[slot].glow.is(0) {
                                let glow = self.sections[slot].glow.cells();
                                for z in clip.z.0..=clip.z.1 {
                                    for x in clip.x.0..=clip.x.1 {
                                        if reg.contains(x, z) {
                                            let xz = (((z & 15) << 4) | (x & 15)) as usize;
                                            for y in clip.y.0..=clip.y.1 {
                                                glow[((y & 15) as usize) << 8 | xz] = 0;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let near: Vec<(i32, i32, i32)> = chunks
            .iter()
            .flat_map(|&(cx, cz)| (0..height).map(move |n| (cx, bottom + n, cz)))
            .filter(|&(sx, sy, sz)| self.sections[self.slot(sx, sy, sz)].near)
            .collect();

        // Sky light: seed every giver adjacent to a shadowed cell first, then
        // run a single Dial's-algorithm pass from level 15 down to 2 so every
        // shadowed cell is settled at most once.
        let mut buckets: [Vec<[i32; 3]>; 16] = std::array::from_fn(|_| Vec::new());
        let is_marked = |x: i32, z: i32| region.is_none_or(|r| r.contains(x, z));
        for &(sx, sy, sz) in &near {
            let clip = self.clip(sx, sy, sz);
            for z in clip.z.0..=clip.z.1 {
                for x in clip.x.0..=clip.x.1 {
                    if !is_marked(x, z) {
                        continue;
                    }
                    let open = self.open[self.column(x, z)];
                    if open <= clip.y.0 {
                        continue;
                    }
                    let (low, high) = (clip.y.0, clip.y.1.min(open - 1));
                    if high == open - 1 {
                        if open <= max_y {
                            buckets[15].push([x, open, z]);
                        }
                    } else if !self.section(x, high + 1, z).near {
                        let lvl = self.section(x, high + 1, z).sky.get(cell(x, high + 1, z));
                        if lvl > 1 {
                            buckets[lvl as usize].push([x, high + 1, z]);
                        }
                    }
                    if low > self.min_y && !self.section(x, low - 1, z).near {
                        let lvl = self.section(x, low - 1, z).sky.get(cell(x, low - 1, z));
                        if lvl > 1 {
                            buckets[lvl as usize].push([x, low - 1, z]);
                        }
                    }
                    for [dx, dz] in SIDES {
                        let (nx, nz) = (x + dx, z + dz);
                        if !self.footprint(nx, nz) {
                            continue;
                        }
                        if is_marked(nx, nz) && self.section(nx, low, nz).near {
                            let from = low.max(self.open[self.column(nx, nz)]);
                            for y in from..=high {
                                buckets[15].push([nx, y, nz]);
                            }
                        } else {
                            let sec = self.section(nx, low, nz);
                            let xz = (((nz & 15) << 4) | (nx & 15)) as usize;
                            for y in low..=high {
                                let lvl = sec.sky.get(((y & 15) as usize) << 8 | xz);
                                if lvl > 1 {
                                    buckets[lvl as usize].push([nx, y, nz]);
                                }
                            }
                        }
                    }
                }
            }
        }
        self.spread(pack, &mut buckets, true, region);

        // Block light: every light source in a marked column, and the lit
        // cells of the unmarked columns beside a marked one.
        let has_emitters = self.lit.iter().any(|l| l.emission > 0);
        if has_emitters {
            for &(sx, sy, sz) in &near {
                let slot = self.slot(sx, sy, sz);
                let Some(blocks) = self.sections[slot].blocks.as_deref() else {
                    continue;
                };
                let clip = self.clip(sx, sy, sz);
                let mut sources = Vec::new();
                let full_x = clip.x.0 == (sx << 4) && clip.x.1 == (sx << 4) + 15;
                if region.is_none() && full_x {
                    for y in clip.y.0..=clip.y.1 {
                        let y_off = ((y & 15) as usize) << 8;
                        for z in clip.z.0..=clip.z.1 {
                            let row_start = y_off | (((z & 15) as usize) << 4);
                            let row = &blocks[row_start..row_start + 16];
                            for (ci, chunk) in row.chunks_exact(4).enumerate() {
                                if (chunk[0] | chunk[1] | chunk[2] | chunk[3]) == 0 {
                                    continue;
                                }
                                let bx = (sx << 4) + (ci as i32 * 4);
                                for j in 0..4 {
                                    let b = chunk[j];
                                    if b != 0 {
                                        let level = self.lit[b as usize].emission;
                                        if level > 0 {
                                            sources.push(([bx + j as i32, y, z], level));
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else {
                    for y in clip.y.0..=clip.y.1 {
                        for z in clip.z.0..=clip.z.1 {
                            for x in clip.x.0..=clip.x.1 {
                                if !is_marked(x, z) {
                                    continue;
                                }
                                let b = blocks[cell(x, y, z)];
                                if b != 0 {
                                    let level = self.lit[b as usize].emission;
                                    if level > 0 {
                                        sources.push(([x, y, z], level));
                                    }
                                }
                            }
                        }
                    }
                }
                if !sources.is_empty() {
                    let glow = self.sections[slot].glow.cells();
                    for (at, level) in sources {
                        glow[cell(at[0], at[1], at[2])] = level as i8;
                        if level > 1 {
                            buckets[level as usize].push(at);
                        }
                    }
                }
            }
        }
        if let Some(region) = region {
            for &(x, z) in &region.marked {
                for [dx, dz] in SIDES {
                    let (nx, nz) = (x + dx, z + dz);
                    if !self.footprint(nx, nz) || region.contains(nx, nz) {
                        continue;
                    }
                    let first = self.slot(nx >> 4, bottom, nz >> 4);
                    let xz = (((nz & 15) << 4) | (nx & 15)) as usize;
                    for n in 0..height {
                        let sy = bottom + n;
                        let glow = &self.sections[first + n as usize].glow;
                        if glow.is(0) {
                            continue;
                        }
                        let clip = self.clip(nx >> 4, sy, nz >> 4);
                        for y in clip.y.0..=clip.y.1 {
                            let lvl = glow.get(((y & 15) as usize) << 8 | xz);
                            if lvl > 1 {
                                buckets[lvl as usize].push([nx, y, nz]);
                            }
                        }
                    }
                }
            }
        }
        if buckets.iter().any(|b| !b.is_empty()) {
            self.spread(pack, &mut buckets, false, region);
        }

        // Sections that came out the same everywhere keep one value.
        if region.is_none() && chunks.len() >= 32 && threads > 1 {
            let mut sections = std::mem::take(&mut self.sections);
            let cols_per = chunks.len().div_ceil(threads);
            let smin_x = self.section_min[0];
            let smin_z = self.section_min[2];
            let ssize_z = self.section_size[2] as usize;
            std::thread::scope(|s| {
                let world_ref = &*self;
                for (ti, sec_chunk) in sections.chunks_mut(cols_per * height_u).enumerate() {
                    let first_col = ti * cols_per;
                    s.spawn(move || {
                        for (local_col, col_secs) in sec_chunk.chunks_exact_mut(height_u).enumerate() {
                            let col_idx = first_col + local_col;
                            let cx = smin_x + (col_idx / ssize_z) as i32;
                            let cz = smin_z + (col_idx % ssize_z) as i32;
                            for (n, section) in col_secs.iter_mut().enumerate() {
                                if !section.near {
                                    continue;
                                }
                                let clip = world_ref.clip(cx, bottom + n as i32, cz);
                                Self::compact_section(section, &clip);
                            }
                        }
                    });
                }
            });
            self.sections = sections;
        } else {
            for &(sx, sy, sz) in &near {
                let clip = self.clip(sx, sy, sz);
                let slot = self.slot(sx, sy, sz);
                Self::compact_section(&mut self.sections[slot], &clip);
            }
        }
    }

    fn compact_section(section: &mut Section, clip: &Clip) {
        let full = clip.x.1 - clip.x.0 == 15 && clip.y.1 - clip.y.0 == 15 && clip.z.1 - clip.z.0 == 15;
        for level in [&mut section.sky, &mut section.glow] {
            if let Level::Cells(cells) = level {
                let first = cells[cell(clip.x.0, clip.y.0, clip.z.0)];
                let same = if full {
                    cells.iter().all(|&v| v == first)
                } else {
                    (clip.y.0..=clip.y.1)
                        .all(|y| (clip.z.0..=clip.z.1).all(|z| (clip.x.0..=clip.x.1).all(|x| cells[cell(x, y, z)] == first)))
                };
                if same {
                    *level = Level::Uniform(first);
                }
            }
        }
    }

    // Spreads light from the bucketed cells (highest level first, Dial's
    // algorithm) into the cells that take it: in a marked column and a near
    // section (and, for sky light, below where it comes straight down). Every
    // other cell already holds its light.
    fn spread(&mut self, pack: &Pack, buckets: &mut [Vec<[i32; 3]>; 16], sky_light: bool, region: Option<&Region>) {
        match (sky_light, region) {
            (true, None) => self.spread_inner::<true, true>(pack, buckets, None),
            (true, Some(r)) => self.spread_inner::<true, false>(pack, buckets, Some(r)),
            (false, None) => self.spread_inner::<false, true>(pack, buckets, None),
            (false, Some(r)) => self.spread_inner::<false, false>(pack, buckets, Some(r)),
        }
    }

    fn spread_inner<const SKY: bool, const FULL: bool>(
        &mut self,
        pack: &Pack,
        buckets: &mut [Vec<[i32; 3]>; 16],
        region: Option<&Region>,
    ) {
        let min_x = self.min_x;
        let min_y = self.min_y;
        let min_z = self.min_z;
        let max_x = min_x + self.size_x - 1;
        let max_y = min_y + self.size_y - 1;
        let max_z = min_z + self.size_z - 1;
        let col_stride_z = self.size_x as usize;
        let sy_stride = 1isize;
        let sz_stride = self.section_size[1] as isize;
        let sx_stride = (self.section_size[2] * self.section_size[1]) as isize;
        let air_open = !pack.occludes[0];
        let sections = &mut self.sections;
        let lit = &self.lit;
        let open = &self.open;
        let smin_x = self.section_min[0];
        let smin_y = self.section_min[1];
        let smin_z = self.section_min[2];
        let ssize_y = self.section_size[1];
        let ssize_z = self.section_size[2];

        for lvl in (2..16).rev() {
            let lvl_i8 = lvl as i8;
            let best_next_i8 = (lvl - 1) as i8;
            let best_next = (lvl - 1) as i32;
            while let Some([x, y, z]) = buckets[lvl].pop() {
                let from_slot = (((x >> 4) - smin_x) * ssize_z + ((z >> 4) - smin_z)) * ssize_y + ((y >> 4) - smin_y);
                let from_slot = from_slot as usize;
                let lx = (x & 15) as usize;
                let ly = (y & 15) as usize;
                let lz = (z & 15) as usize;
                let at = (ly << 8) | (lz << 4) | lx;
                let from_sec = &sections[from_slot];
                let current = if SKY { from_sec.sky.get(at) } else { from_sec.glow.get(at) };
                if current != lvl_i8 {
                    continue;
                }
                let from_block = from_sec.blocks.as_deref().map_or(0, |b| b[at]);
                let source = lit[from_block as usize];
                let from_col = ((z - min_z) * (max_x - min_x + 1) + (x - min_x)) as usize;

                // Unrolled 6-neighbor propagation with stride-based section/cell updates.
                macro_rules! step_dir {
                    ($dir:expr, $nx:expr, $ny:expr, $nz:expr, $to_slot:expr, $to_at:expr, $to_col:expr) => {{
                        if !FULL && !region.unwrap().contains($nx, $nz) {
                            // outside marked patch region
                        } else if SKY && $ny >= open[$to_col] {
                            // already open to the sky
                        } else {
                            let sec = &mut sections[$to_slot];
                            if sec.near {
                                let cur_to = if SKY { sec.sky.get($to_at) } else { sec.glow.get($to_at) };
                                if cur_to < best_next_i8 {
                                    let to_block = sec.blocks.as_deref().map_or(0, |b| b[$to_at]);
                                    if from_block == 0 && to_block == 0 && air_open {
                                        let level = if SKY { &mut sec.sky } else { &mut sec.glow };
                                        level.cells()[$to_at] = best_next_i8;
                                        if best_next > 1 {
                                            buckets[best_next as usize].push([$nx, $ny, $nz]);
                                        }
                                    } else {
                                        let target = &lit[to_block as usize];
                                        if !Self::closed(pack, &source, target, $dir) {
                                            let next = lvl as i32 - (target.light_block as i32).max(1);
                                            if next > cur_to as i32 {
                                                let level = if SKY { &mut sec.sky } else { &mut sec.glow };
                                                level.cells()[$to_at] = next as i8;
                                                if next > 1 {
                                                    buckets[next as usize].push([$nx, $ny, $nz]);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }};
                }

                // 0: -Y
                if y > min_y {
                    let (ts, ta) = if ly == 0 {
                        ((from_slot as isize - sy_stride) as usize, at + (15 << 8))
                    } else {
                        (from_slot, at - 256)
                    };
                    step_dir!(0, x, y - 1, z, ts, ta, from_col);
                }
                // 1: +Y
                if y < max_y {
                    let (ts, ta) = if ly == 15 {
                        ((from_slot as isize + sy_stride) as usize, at - (15 << 8))
                    } else {
                        (from_slot, at + 256)
                    };
                    step_dir!(1, x, y + 1, z, ts, ta, from_col);
                }
                // 2: -Z
                if z > min_z {
                    let (ts, ta) = if lz == 0 {
                        ((from_slot as isize - sz_stride) as usize, at + (15 << 4))
                    } else {
                        (from_slot, at - 16)
                    };
                    step_dir!(2, x, y, z - 1, ts, ta, from_col - col_stride_z);
                }
                // 3: +Z
                if z < max_z {
                    let (ts, ta) = if lz == 15 {
                        ((from_slot as isize + sz_stride) as usize, at - (15 << 4))
                    } else {
                        (from_slot, at + 16)
                    };
                    step_dir!(3, x, y, z + 1, ts, ta, from_col + col_stride_z);
                }
                // 4: -X
                if x > min_x {
                    let (ts, ta) = if lx == 0 {
                        ((from_slot as isize - sx_stride) as usize, at + 15)
                    } else {
                        (from_slot, at - 1)
                    };
                    step_dir!(4, x - 1, y, z, ts, ta, from_col - 1);
                }
                // 5: +X
                if x < max_x {
                    let (ts, ta) = if lx == 15 {
                        ((from_slot as isize + sx_stride) as usize, at - 15)
                    } else {
                        (from_slot, at + 1)
                    };
                    step_dir!(5, x + 1, y, z, ts, ta, from_col + 1);
                }
            }
        }
    }

    // The columns (x, z) at which the two worlds differ at some height: in
    // the block, whether a block is named there, or the light.
    pub fn differing_columns(before: &World, after: &World) -> HashSet<(i32, i32)> {
        let mut positions = Vec::new();
        for world in [before, after] {
            for sx in 0..world.section_size[0] {
                for sz in 0..world.section_size[2] {
                    for sy in 0..world.section_size[1] {
                        let at = [world.section_min[0] + sx, world.section_min[1] + sy, world.section_min[2] + sz];
                        if !world.sections[world.slot(at[0], at[1], at[2])].plain() {
                            positions.push(at);
                        }
                    }
                }
            }
        }
        positions.sort();
        positions.dedup();
        let mut columns = HashSet::new();
        for [sx, sy, sz] in positions {
            let views = [before.view(sx, sy, sz), after.view(sx, sy, sz)];
            // Air with light that is the same at every height in both,
            // over the same heights: one height tells.
            let by_column = views.iter().all(|view| view.section.is_none_or(|section| section.blocks.is_none() && section.sky.by_column() && section.glow.by_column())) && views[0].heights == views[1].heights;
            for z in sz << 4..(sz << 4) + 16 {
                for x in sx << 4..(sx << 4) + 16 {
                    if columns.contains(&(x, z)) {
                        continue;
                    }
                    let heights = match views[0].heights {
                        Some((low, _)) if by_column => low..=low,
                        _ => sy << 4..=(sy << 4) + 15,
                    };
                    if heights.into_iter().any(|y| views[0].get(x, y, z) != views[1].get(x, y, z)) {
                        columns.insert((x, z));
                    }
                }
            }
        }
        columns
    }

    fn view(&self, sx: i32, sy: i32, sz: i32) -> View<'_> {
        let held = self.has_section(sx, sy, sz);
        View {
            world: self,
            section: held.then(|| &self.sections[self.slot(sx, sy, sz)]),
            heights: held.then(|| self.clip(sx, sy, sz).y),
        }
    }

    // What tile tx, tz reads of the world, as bytes `from_snapshot` makes a
    // world of that draws the tile as this one does: the palette, the mask,
    // and the volume, sections and spans of the chunk columns holding the
    // columns the tile reads (mesh::reads), at every height. The world it
    // makes holds nothing else; it is for drawing that tile, by another
    // module of the same build.
    pub fn snapshot(&self, tx: i32, tz: i32, out: &mut Vec<u8>) {
        let ((x0, x1), (z0, z1)) = (crate::mesh::reads(tx), crate::mesh::reads(tz));
        let min = [(x0 & !15).max(self.min_x), self.min_y, (z0 & !15).max(self.min_z)];
        let max = [((x1 & !15) + 15).min(self.min_x + self.size_x - 1), self.min_y + self.size_y - 1, ((z1 & !15) + 15).min(self.min_z + self.size_z - 1)];
        let size = [0, 1, 2].map(|axis| (max[axis] - min[axis] + 1).max(0));
        let section_min = min.map(|value| value >> 4);
        let section_size = if size.contains(&0) { [0; 3] } else { [0, 1, 2].map(|axis| (max[axis] >> 4) - section_min[axis] + 1) };
        out.clear();
        let int = |out: &mut Vec<u8>, value: i32| out.extend_from_slice(&value.to_le_bytes());
        for value in [tx, tz, self.mask.min_x, self.mask.max_x, self.mask.min_z, self.mask.max_z, self.palette.len() as i32] {
            int(out, value);
        }
        for &state in &self.palette {
            out.extend_from_slice(&state.to_le_bytes());
        }
        for value in min.into_iter().chain(size).chain(section_min).chain(section_size) {
            int(out, value);
        }
        let level = |out: &mut Vec<u8>, level: &Level| match level {
            Level::Uniform(value) => out.push(*value as u8),
            Level::Columns(map) => out.extend(map.iter().map(|&value| value as u8)),
            Level::Cells(cells) => out.extend(cells.iter().map(|&value| value as u8)),
        };
        let kind = |level: &Level| match level {
            Level::Uniform(_) => 0u8,
            Level::Columns(_) => 1,
            Level::Cells(_) => 2,
        };
        for sx in section_min[0]..section_min[0] + section_size[0] {
            for sz in section_min[2]..section_min[2] + section_size[2] {
                for sy in section_min[1]..section_min[1] + section_size[1] {
                    let section = &self.sections[self.slot(sx, sy, sz)];
                    out.push(section.blocks.is_some() as u8 | kind(&section.sky) << 1 | kind(&section.glow) << 3);
                    if let Some(blocks) = &section.blocks {
                        for &block in blocks.iter() {
                            out.extend_from_slice(&block.to_le_bytes());
                        }
                    }
                    level(out, &section.sky);
                    level(out, &section.glow);
                }
            }
        }
        let held: Vec<usize> = (0..self.columns.len())
            .filter(|&at| {
                let (cx, cz) = self.columns[at];
                cx >= section_min[0] && cx < section_min[0] + section_size[0] && cz >= section_min[2] && cz < section_min[2] + section_size[2]
            })
            .collect();
        int(out, held.len() as i32);
        for at in held {
            int(out, self.columns[at].0);
            int(out, self.columns[at].1);
            for &(top, bottom) in self.spans[at].iter() {
                int(out, top);
                int(out, bottom);
            }
        }
    }

    // The world of a snapshot (see `snapshot`), and the tile it is for.
    pub fn from_snapshot(bytes: &[u8]) -> Result<(World, i32, i32), String> {
        let mut input = Snapshot { bytes, at: 0 };
        let (tx, tz) = (input.int()?, input.int()?);
        let mask = Mask { min_x: input.int()?, max_x: input.int()?, min_z: input.int()?, max_z: input.int()? };
        let palette_len = usize::try_from(input.int()?).map_err(|_| "The snapshot has a negative palette length")?;
        if palette_len > (bytes.len() - input.at) / 4 {
            return Err("The snapshot ends early".into());
        }
        let palette = (0..palette_len).map(|_| input.int().map(|state| state as u32)).collect::<Result<Vec<u32>, String>>()?;
        let mut four = [[0i32; 3]; 4];
        for vector in four.iter_mut() {
            for value in vector.iter_mut() {
                *value = input.int()?;
            }
        }
        let [min, size, section_min, section_size] = four;
        if size.iter().any(|&v| v < 0) || section_size.iter().any(|&v| v < 0) {
            return Err("The snapshot has negative dimensions".into());
        }
        let count = (section_size[0] as usize)
            .checked_mul(section_size[1] as usize)
            .and_then(|n| n.checked_mul(section_size[2] as usize))
            .ok_or("The snapshot dimensions overflow")?;
        if count > (bytes.len() - input.at) / 3 {
            return Err("The snapshot ends early".into());
        }
        let mut sections = Vec::with_capacity(count);
        for _ in 0..count {
            let flags = input.take(1)?[0];
            let blocks = if flags & 1 != 0 {
                let mut blocks = Box::new([0u16; 4096]);
                for (block, pair) in blocks.iter_mut().zip(input.take(8192)?.chunks_exact(2)) {
                    let v = u16::from_le_bytes([pair[0], pair[1]]);
                    if v as usize >= palette.len() {
                        return Err("The snapshot has a block outside its palette".into());
                    }
                    *block = v;
                }
                Some(blocks)
            } else {
                None
            };
            let sky = input.level(flags >> 1 & 3)?;
            let glow = input.level(flags >> 3 & 3)?;
            sections.push(Section { blocks, sky, glow, near: false, strict_interior: false });
        }
        let column_count = usize::try_from(input.int()?).map_err(|_| "The snapshot has a negative column count")?;
        if column_count > (bytes.len() - input.at) / (8 + 256 * 8) {
            return Err("The snapshot ends early".into());
        }
        let mut columns = Vec::with_capacity(column_count);
        let mut spans = Vec::with_capacity(column_count);
        for _ in 0..column_count {
            columns.push((input.int()?, input.int()?));
            let mut span = [(0, 0); 256];
            for column in span.iter_mut() {
                *column = (input.int()?, input.int()?);
            }
            spans.push(span);
        }
        if input.at != bytes.len() {
            return Err("The snapshot has trailing bytes".into());
        }
        let world = World {
            bounds: [0; 6],
            palette,
            lit: Vec::new(),
            min_x: min[0],
            min_y: min[1],
            min_z: min[2],
            size_x: size[0],
            size_y: size[1],
            size_z: size[2],
            section_min,
            section_size,
            sections,
            open: Vec::new(),
            columns,
            spans,
            mask,
            relit: 0,
            glow_scratch: GlowScratch::default(),
        };
        Ok((world, tx, tz))
    }
}

// A snapshot's bytes, read in order (little endian).
struct Snapshot<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Snapshot<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).ok_or("The snapshot ends early")?;
        let slice = self.bytes.get(self.at..end).ok_or("The snapshot ends early")?;
        self.at = end;
        Ok(slice)
    }

    fn int(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn level(&mut self, kind: u8) -> Result<Level, String> {
        let signed = |bytes: &[u8]| bytes.iter().map(|&value| value as i8).collect::<Vec<i8>>();
        Ok(match kind {
            0 => Level::Uniform(self.take(1)?[0] as i8),
            1 => Level::Columns(Arc::new(signed(self.take(256)?).try_into().unwrap())),
            2 => Level::Cells(signed(self.take(4096)?).into_boxed_slice().try_into().unwrap()),
            _ => return Err("The snapshot has an unknown kind of light".into()),
        })
    }
}

// What a world holds over one section, for comparing two worlds.
struct View<'a> {
    world: &'a World,
    section: Option<&'a Section>,
    heights: Option<(i32, i32)>,
}

impl View<'_> {
    // The state, whether a block is named, and the light at a position of the section.
    fn get(&self, x: i32, y: i32, z: i32) -> (u32, bool, i8, i8) {
        match self.section {
            Some(section) if self.world.inside(x, y, z) => {
                let at = cell(x, y, z);
                let block = section.blocks.as_ref().map_or(0, |blocks| blocks[at]);
                (self.world.palette[block as usize], block != 0, section.sky.get(at), section.glow.get(at))
            }
            _ => (self.world.palette[0], false, 15, 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::{Block, Cull, SkipRow, State, AIR, NONE, SHADES};
    use std::collections::{BTreeMap, VecDeque};

    // A pack of light-relevant blocks, one state each: air and cave_air,
    // stone, glass, glowstone, a torch, water, a bottom slab, leaves, a wire
    // and a repeater, which light treats as air (as it does glass: neither
    // is conditionally full opaque), and a top slab: what a light-neutral
    // change swaps. Face shapes: 0 empty, 1 full, 2 a bottom slab's half
    // side, 3 a top slab's; a full face closes against any other, and the
    // two halves close together, as Minecraft's slabs do.
    const NAMES: [&str; 12] = ["air", "cave_air", "stone", "glass", "glowstone", "torch", "water", "slab", "leaves", "wire", "repeater", "top_slab"];
    const NEUTRAL: [usize; 4] = [0, 3, 9, 10];
    // The blocks a random world is made of.
    const BUILT: [usize; 8] = [2, 3, 4, 5, 6, 7, 8, 11];

    // (flags, emission, light_block, face set) of each of NAMES.
    type Table = [(u8, u8, u8, u8); 12];

    fn pack() -> Pack {
        let shapes = 4;
        let occludes = (0..shapes * shapes).map(|at| matches!((at / shapes, at % shapes), (1, _) | (_, 1) | (2, 3) | (3, 2))).collect();
        pack_of(&TABLE, vec![[0; 6], [1; 6], [1, 0, 2, 2, 2, 2], [0, 1, 3, 3, 3, 3]], shapes, occludes)
    }

    const TABLE: Table = [
            (AIR, 0, 0, 0),
            (AIR, 0, 0, 0),
            (SHADES, 0, 15, 1),
            (0, 0, 0, 0),
            (SHADES, 15, 15, 1),
            (0, 14, 0, 0),
            (0, 0, 1, 0),
            (0, 0, 0, 2),
            (SHADES, 0, 1, 0),
            (0, 0, 0, 0),
            (0, 0, 0, 0),
            (0, 0, 0, 3),
        ];

    // A pack of NAMES lit by `table`, its face sets, and which ordered pairs
    // of its `shapes` face shapes close a face.
    fn pack_of(table: &Table, face_sets: Vec<[u8; 6]>, shapes: usize, occludes: Vec<bool>) -> Pack {
        let mut ids: Vec<u32> = (0..12).collect();
        ids.sort_by_key(|&i| format!("minecraft:{}", NAMES[i as usize]));
        Pack {
            blocks: NAMES.iter().enumerate().map(|(i, name)| Block { id: format!("minecraft:{name}"), first: i as u32, properties: Vec::new() }).collect(),
            by_id: ids,
            states: table
                .iter()
                .enumerate()
                .map(|(i, &(flags, emission, light_block, faces))| State {
                    flags,
                    level: 0,
                    emission,
                    light_block,
                    blends: false,
                    faces,
                    block: i as u16,
                    tint: 0,
                    selection: NONE,
                })
                .collect(),
            face_sets,
            shapes,
            occludes,
            // Light reads no culling: one cull class, nothing hidden.
            cull_of: vec![0; 12],
            render_of: vec![0; 12],
            renders: vec![crate::pack::Render { seed_step: [0; 3], offset: 0, max_horizontal: 0.0, max_vertical: 0.0, fluid: 0, amount: 0, falling: false, self_hidden: 0, hides_side: [-1.0; 4], fluid_flags: 0, sturdy: 0 }],
            fluid_groups: Vec::new(),
            water_overlay: 0,
            culls: vec![Cull { shapes: [0; 6], row: 0, column: 0, fluid_row: 0 }],
            cull_shapes: 2,
            hides: vec![false; 4],
            skip_rows: vec![SkipRow { first: 0, len: 0, start: 0 }],
            skip_masks: Vec::new(),
            air: 0,
            water_selection: NONE,
            water_tint: 0,
            water_blends: false,
            tints: Vec::new(),
            matrices: Vec::new(),
            directions: Vec::new(),
            elements: Vec::new(),
            meshes: Vec::new(),
            variants: Vec::new(),
            sets: Vec::new(),
            selections: Vec::new(),
            entity_shapes: Vec::new(),
            entity_quads: Vec::new(),
            entity_meshes: Vec::new(),
            liquid_up: Vec::new(),
            liquid_side: [0.0; 8],
        }
    }

    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 >> 11
        }
        fn below(&mut self, n: u64) -> i32 {
            (self.next() % n) as i32
        }
    }

    fn put_int(out: &mut Vec<u8>, value: i32) {
        out.extend_from_slice(&value.to_be_bytes());
    }

    fn put_entry(out: &mut Vec<u8>, name: usize) {
        let id = format!("minecraft:{}", NAMES[name]);
        out.extend_from_slice(&(id.len() as u16).to_be_bytes());
        out.extend_from_slice(id.as_bytes());
        put_int(out, 0);
    }

    // Blocks as position -> index into NAMES (air is not stored).
    type Model = BTreeMap<(i32, i32, i32), usize>;

    fn bounds(model: &Model) -> [i32; 6] {
        let mut bounds = [i32::MAX, i32::MAX, i32::MAX, i32::MIN, i32::MIN, i32::MIN];
        for &(x, y, z) in model.keys() {
            for (axis, value) in [x, y, z].into_iter().enumerate() {
                bounds[axis] = bounds[axis].min(value);
                bounds[axis + 3] = bounds[axis + 3].max(value);
            }
        }
        bounds
    }

    fn built(model: &Model) -> Vec<(i32, i32)> {
        let mut built: Vec<(i32, i32)> = model.keys().map(|&(x, _, z)| (x >> 4, z >> 4)).collect();
        built.sort();
        built.dedup();
        built
    }

    // A blueprint of the model; its palette as indices into NAMES (entry 0
    // is `zero`), in first-seen order.
    fn blueprint(model: &Model, zero: usize) -> (Vec<u8>, Vec<usize>) {
        blueprint_in(model, zero, bounds(model))
    }

    // The same, saying `bounds` (which hold the blocks) are its bounds.
    fn blueprint_in(model: &Model, zero: usize, bounds: [i32; 6]) -> (Vec<u8>, Vec<usize>) {
        let mut palette = vec![zero];
        let mut out = Vec::new();
        let mut sections: BTreeMap<(i32, i32, i32), Vec<u16>> = BTreeMap::new();
        for (&(x, y, z), &name) in model {
            let at = match palette.iter().position(|&n| n == name) {
                Some(at) if at > 0 => at,
                _ => {
                    palette.push(name);
                    palette.len() - 1
                }
            };
            sections.entry((x >> 4, y >> 4, z >> 4)).or_insert_with(|| vec![0; 4096])[((y & 15) << 8 | (z & 15) << 4 | (x & 15)) as usize] = at as u16;
        }
        put_int(&mut out, palette.len() as i32);
        for &name in &palette {
            put_entry(&mut out, name);
        }
        for value in bounds {
            put_int(&mut out, value);
        }
        put_int(&mut out, sections.len() as i32);
        for ((x, y, z), indices) in sections {
            for value in [x, y, z] {
                put_int(&mut out, value);
            }
            for value in indices {
                out.extend_from_slice(&value.to_be_bytes());
            }
        }
        (out, palette)
    }

    // A patch to `model` (the world after it) with the stream palette
    // `palette` (which it appends to), listing `edits` (position, name).
    fn patch_bytes(model: &Model, palette: &mut Vec<usize>, edits: &[((i32, i32, i32), usize)]) -> Vec<u8> {
        let before = palette.len();
        let mut indices = Vec::new();
        for &(_, name) in edits {
            let at = if name == 0 {
                0
            } else {
                match palette.iter().position(|&n| n == name) {
                    Some(at) if at > 0 => at,
                    _ => {
                        palette.push(name);
                        palette.len() - 1
                    }
                }
            };
            indices.push(at as u16);
        }
        let mut out = Vec::new();
        put_int(&mut out, (palette.len() - before) as i32);
        for &name in &palette[before..] {
            put_entry(&mut out, name);
        }
        for value in bounds(model) {
            put_int(&mut out, value);
        }
        put_int(&mut out, built(model).len() as i32);
        put_int(&mut out, edits.len() as i32);
        for (&((x, y, z), _), index) in edits.iter().zip(indices) {
            for value in [x, y, z] {
                put_int(&mut out, value);
            }
            out.extend_from_slice(&index.to_be_bytes());
        }
        out
    }

    const MASK: Mask = Mask { min_x: -100000, max_x: 100000, min_z: -100000, max_z: 100000 };

    // The light of the state a position lights as.
    fn lit_as(world: &World, [x, y, z]: [i32; 3]) -> Lit {
        world.lit[world.palette_at(x, y, z)]
    }

    // Every observable the mesher reads, cell for cell.
    fn assert_same(patched: &World, fresh: &World, what: &str) {
        assert_eq!(patched.bounds, fresh.bounds, "{what}: bounds");
        assert_eq!(patched.volume(), fresh.volume(), "{what}: volume");
        assert_eq!(patched.columns, fresh.columns, "{what}: columns");
        assert_eq!(patched.spans, fresh.spans, "{what}: spans");
        let ([min_x, min_y, min_z], [size_x, size_y, size_z]) = fresh.volume();
        for y in min_y..min_y + size_y {
            for z in min_z..min_z + size_z {
                for x in min_x..min_x + size_x {
                    let at = [x, y, z];
                    assert!(patched.block(at) == fresh.block(at) && patched.occupied(at) == fresh.occupied(at) && lit_as(patched, at) == lit_as(fresh, at), "{what}: block at {at:?}");
                    assert!(patched.light(at) == fresh.light(at), "{what}: light at {at:?}: {:?} against {:?}", patched.light(at), fresh.light(at));
                }
            }
        }
        assert!(World::differing_columns(patched, fresh).is_empty(), "{what}: differing columns");
    }

    // The light Minecraft's rules give every cell of the volume: each
    // column's sky light straight down, block light at each source, both
    // spread through the whole volume cell by cell.
    fn reference_light(pack: &Pack, world: &World) -> Vec<(i8, i8)> {
        let ([min_x, min_y, min_z], [sx, sy, sz]) = world.volume();
        let (sx, sy, sz) = (sx as usize, sy as usize, sz as usize);
        let index = |x: usize, y: usize, z: usize| (y * sz + z) * sx + x;
        let state = |x: usize, y: usize, z: usize| lit_as(world, [min_x + x as i32, min_y + y as i32, min_z + z as i32]);
        let mut light = vec![(0i8, 0i8); sx * sy * sz];
        for sky_light in [true, false] {
            let mut queue = VecDeque::new();
            for z in 0..sz {
                for x in 0..sx {
                    let mut above = world.lit[0];
                    for y in (0..sy).rev() {
                        let block = state(x, y, z);
                        if sky_light {
                            if block.light_block != 0 || World::closed(pack, &above, &block, 0) {
                                break;
                            }
                            light[index(x, y, z)].0 = 15;
                            queue.push_back((x, y, z));
                            above = block;
                        } else if block.emission > 0 {
                            light[index(x, y, z)].1 = block.emission as i8;
                            queue.push_back((x, y, z));
                        }
                    }
                }
            }
            while let Some((x, y, z)) = queue.pop_front() {
                let level = |light: &(i8, i8)| if sky_light { light.0 } else { light.1 } as i32;
                let current = level(&light[index(x, y, z)]);
                let source = state(x, y, z);
                for (direction, step) in STEPS.iter().enumerate() {
                    let (nx, ny, nz) = (x as i32 + step[0], y as i32 + step[1], z as i32 + step[2]);
                    if nx < 0 || ny < 0 || nz < 0 || nx >= sx as i32 || ny >= sy as i32 || nz >= sz as i32 {
                        continue;
                    }
                    let (nx, ny, nz) = (nx as usize, ny as usize, nz as usize);
                    let target = state(nx, ny, nz);
                    if World::closed(pack, &source, &target, direction) {
                        continue;
                    }
                    let next = current - (target.light_block as i32).max(1);
                    let cell = &mut light[index(nx, ny, nz)];
                    if next > level(cell) {
                        if sky_light {
                            cell.0 = next as i8;
                        } else {
                            cell.1 = next as i8;
                        }
                        queue.push_back((nx, ny, nz));
                    }
                }
            }
        }
        light
    }

    fn assert_reference_light(pack: &Pack, world: &World, what: &str) {
        let ([min_x, min_y, min_z], [sx, sy, sz]) = world.volume();
        let light = reference_light(pack, world);
        for y in 0..sy {
            for z in 0..sz {
                for x in 0..sx {
                    let (sky, glow) = light[((y * sz + z) * sx + x) as usize];
                    let at = [min_x + x, min_y + y, min_z + z];
                    assert_eq!(world.light(at), (sky as i32, glow as i32), "{what}: light at {at:?}");
                }
            }
        }
    }

    fn random_model(random: &mut Random, size: i32, density: u64) -> Model {
        let mut model = Model::new();
        for x in 0..size {
            for z in 0..size {
                if random.next() % 100 < density {
                    for _ in 0..1 + random.below(3) {
                        model.insert((x, 60 + random.below(14), z), BUILT[random.below(BUILT.len() as u64) as usize]);
                    }
                }
            }
        }
        // Anchors at the corners hold the bounds and the built columns.
        for (x, z) in [(0, 0), (size - 1, 0), (0, size - 1), (size - 1, size - 1)] {
            model.insert((x, 60, z), 2);
            model.insert((x, 73, z), 2);
        }
        model
    }

    // The columns a patch relights: those within REACH of an edit that
    // changes the light class of its block (air, glass, wire and repeater
    // are one class, every other block its own), in the volume that holds
    // the world before and after it.
    fn relit_columns(volume: ([i32; 3], [i32; 3]), model: &Model, next: &Model, edits: &[((i32, i32, i32), usize)]) -> usize {
        let ([min_x, _, min_z], [size_x, _, size_z]) = volume;
        let mut columns = std::collections::HashSet::new();
        for &((x, y, z), _) in edits {
            let (old, new) = (model.get(&(x, y, z)).copied().unwrap_or(0), next.get(&(x, y, z)).copied().unwrap_or(0));
            if old == new || (NEUTRAL.contains(&old) && NEUTRAL.contains(&new)) {
                continue;
            }
            for cx in (x - REACH).max(min_x)..=(x + REACH).min(min_x + size_x - 1) {
                for cz in (z - REACH).max(min_z)..=(z + REACH).min(min_z + size_z - 1) {
                    columns.insert((cx, cz));
                }
            }
        }
        columns.len()
    }

    fn union(a: [i32; 6], b: [i32; 6]) -> [i32; 6] {
        [a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2]), a[3].max(b[3]), a[4].max(b[4]), a[5].max(b[5])]
    }

    // The world of `model` over the volume of `bounds`, which hold its blocks.
    fn read_in(pack: &Pack, model: &Model, zero: usize, bounds: [i32; 6]) -> World {
        World::read(pack, &blueprint_in(model, zero, bounds).0, MASK).unwrap()
    }

    // Patches a world through a random sequence and checks each against a
    // fresh read of the same blocks. With `neutral`, most edits swap air,
    // glass, wire and repeaters (which light cannot tell apart) and one in
    // ten places a light source or a torch; otherwise now and then an edit
    // lands past the bounds (they grow) or empties a corner that holds them
    // (they shrink), and chunk columns are built and emptied. Returns the
    // patches applied, those that moved the bounds or the built columns,
    // and those applied without relighting a column.
    fn run(seed: u64, size: i32, density: u64, steps: usize, neutral: bool) -> (usize, usize, usize) {
        let pack = pack();
        let mut random = Random(seed);
        let mut model = random_model(&mut random, size, density);
        let zero = random.below(2) as usize;
        let (base, mut palette) = blueprint(&model, zero);
        let mut world = World::read(&pack, &base, MASK).unwrap();
        let (mut applied, mut moved, mut unlit) = (0, 0, 0);
        for step in 0..steps {
            let mut edits: Vec<((i32, i32, i32), usize)> = Vec::new();
            let mut next = model.clone();
            let count = 1 + random.below(if step % 4 == 0 { 120 } else { 6 });
            // Edits cluster around one point or scatter over the build.
            let (cx, cz) = (random.below(size as u64), random.below(size as u64));
            let spread = if random.next() % 2 == 0 { 6 } else { size as u64 };
            for _ in 0..count {
                let x = (cx + random.below(spread) - spread as i32 / 2).clamp(0, size - 1);
                let z = (cz + random.below(spread) - spread as i32 / 2).clamp(0, size - 1);
                let y = 60 + random.below(14);
                // Past the bounds now and then: above, below (as water falls), beside.
                let at = match (neutral, random.next() % 40) {
                    (false, 0) => (x, y + 14 + random.below(30), z),
                    (false, 1) => (x, y - 20 - random.below(60), z),
                    (false, 2) => (x - 10 - random.below(40), y, z),
                    (false, 3) => (x, y, z + 10 + random.below(40)),
                    _ => (x, y, z),
                };
                if edits.iter().any(|&(p, _)| p == at) {
                    continue;
                }
                let name = if neutral {
                    match random.next() % 10 {
                        0 => 4 + random.below(2) as usize,
                        n => NEUTRAL[n as usize % 4],
                    }
                } else {
                    match random.next() % 10 {
                        0..=2 => 0,
                        3 => 4,
                        4 => 5,
                        5 => 2,
                        9 => 11,
                        n => 1 + n as usize % 8,
                    }
                };
                let name = if name == 1 { 3 } else { name };
                // A neutral run only swaps blocks of the light class of air, but for its lights.
                if neutral && name != 4 && name != 5 && !NEUTRAL.contains(&next.get(&at).copied().unwrap_or(0)) {
                    continue;
                }
                if name == 0 { next.remove(&at) } else { next.insert(at, name) };
                edits.push((at, name));
            }
            // Now and then the blocks at the bounds' edge go: the bounds shrink.
            if !neutral && random.next() % 6 == 0 {
                let edge = bounds(&next);
                let axis = random.below(6) as usize;
                for (&at, _) in model.iter().filter(|(&(x, y, z), _)| [x, y, z, x, y, z][axis] == edge[axis]) {
                    if next.len() > 1 && !edits.iter().any(|&(p, _)| p == at) {
                        next.remove(&at);
                        edits.push((at, 0));
                    }
                }
            }
            if next.is_empty() {
                continue;
            }
            // Entries that change nothing: the block already there.
            for _ in 0..random.below(4) {
                let at = (random.below(size as u64), 60 + random.below(14), random.below(size as u64));
                if !edits.iter().any(|&(p, _)| p == at) {
                    edits.push((at, next.get(&at).copied().unwrap_or(0)));
                }
            }
            moved += (bounds(&next) != bounds(&model) || built(&next) != built(&model)) as usize;
            let mut stream = palette.clone();
            let bytes = patch_bytes(&next, &mut stream, &edits);
            let both = union(bounds(&model), bounds(&next));
            let (before, after) = (read_in(&pack, &model, zero, both), read_in(&pack, &next, zero, both));
            let tiles = world.patch(&pack, &bytes).unwrap();
            let relit = relit_columns(after.volume(), &model, &next, &edits);
            let what = format!("seed {seed} step {step}");
            applied += 1;
            assert_eq!(world.relit, relit, "{what}: relit columns");
            unlit += (relit == 0) as usize;
            model = next;
            palette = stream;
            let fresh = World::read(&pack, &blueprint(&model, zero).0, MASK).unwrap();
            assert_same(&world, &fresh, &what);
            if step % 8 == 0 {
                assert_reference_light(&pack, &world, &what);
            }
            assert_eq!(tiles, crate::mesh::changed(&before, &after), "{what}: changed tiles");
        }
        (applied, moved, unlit)
    }

    #[test]
    fn patched_worlds_equal_fresh_reads_cell_for_cell() {
        let (mut applied, mut moved) = (0, 0);
        for (seed, size, density) in [(1, 40, 30), (2, 40, 80), (3, 70, 15), (4, 24, 50), (5, 90, 5), (6, 40, 100)] {
            let (a, m, _) = run(u64::wrapping_mul(seed, 0x9e3779b97f4a7c15), size, density, 30, false);
            applied += a;
            moved += m;
        }
        assert!(applied > 100 && moved > 30, "{applied} applied, {moved} moved the bounds or the built columns");
    }

    #[test]
    fn mostly_light_neutral_patches_equal_fresh_reads_and_relight_only_where_light_changes() {
        let (mut applied, mut unlit) = (0, 0);
        for (seed, size, density) in [(11, 40, 30), (12, 40, 80), (13, 70, 15), (14, 24, 50), (15, 90, 5), (16, 40, 100)] {
            let (a, _, u) = run(u64::wrapping_mul(seed, 0x9e3779b97f4a7c15), size, density, 40, true);
            applied += a;
            unlit += u;
        }
        // Each patch is checked against the columns its light-changing edits reach (none: none relit).
        assert!(unlit > 50 && applied > unlit + 20, "{unlit} of {applied} applied patches relit nothing");
    }

    // A volume larger than the bounds lights every cell of the bounds' own
    // volume as it does (what `resize` keeps).
    #[test]
    fn a_larger_volume_holds_the_same_light() {
        let pack = pack();
        for seed in 0..36u64 {
            let mut random = Random(u64::wrapping_mul(seed + 101, 0x9e3779b97f4a7c15));
            let model = if seed % 2 == 0 { random_model(&mut random, [8, 30, 60][seed as usize % 3], 40) } else { tall_model(&mut random, [8, 30, 70][seed as usize % 3]) };
            let tight = bounds(&model);
            let mut wide = tight;
            for axis in 0..6 {
                let grow = [0, 1, 5, 17, 40][random.below(5) as usize];
                wide[axis] += if axis < 3 { -grow } else { grow };
            }
            let small = World::read(&pack, &blueprint(&model, 0).0, MASK).unwrap();
            let large = read_in(&pack, &model, 0, wide);
            let ([min_x, min_y, min_z], [sx, sy, sz]) = small.volume();
            for y in min_y..min_y + sy {
                for z in min_z..min_z + sz {
                    for x in min_x..min_x + sx {
                        assert_eq!(small.light([x, y, z]), large.light([x, y, z]), "seed {seed}: light at {x},{y},{z} in {wide:?}");
                    }
                }
            }
        }
    }

    // Water falling from a ledge to the world's floor, a block at a time,
    // then drying up from the top: each patch grows or shrinks the bounds.
    #[test]
    fn a_column_falling_to_the_floor_and_drying_up_patches_as_fresh_reads() {
        let pack = pack();
        let mut model = random_model(&mut Random(99), 30, 40);
        let (base, mut palette) = blueprint(&model, 0);
        let mut world = World::read(&pack, &base, MASK).unwrap();
        let (x, z) = (31, 12);
        let top = 70;
        let mut step = |model: &mut Model, at: (i32, i32, i32), name: usize, world: &mut World| {
            let mut next = model.clone();
            if name == 0 { next.remove(&at) } else { next.insert(at, name) };
            let both = union(bounds(model), bounds(&next));
            let (before, after) = (read_in(&pack, model, 0, both), read_in(&pack, &next, 0, both));
            let tiles = world.patch(&pack, &patch_bytes(&next, &mut palette, &[(at, name)])).unwrap();
            *model = next;
            assert_same(world, &World::read(&pack, &blueprint(model, 0).0, MASK).unwrap(), &format!("{at:?}"));
            assert_eq!(tiles, crate::mesh::changed(&before, &after), "{at:?}: changed tiles");
        };
        for y in (-64..=top).rev() {
            step(&mut model, (x, y, z), 6, &mut world);
        }
        assert_reference_light(&pack, &world, "fallen");
        for y in -64..=top {
            step(&mut model, (x, y, z), 0, &mut world);
        }
        assert_reference_light(&pack, &world, "dried");
    }

    // Tall worlds with wide gaps between their blocks: roofs and floating
    // slabs high over the ground, caves, lights, water and leaves, and
    // columns of the volume with nothing in them.
    fn tall_model(random: &mut Random, size: i32) -> Model {
        let mut model = Model::new();
        for x in 0..size {
            for z in 0..size {
                model.insert((x, -60, z), 2);
                if random.next() % 9 == 0 {
                    model.insert((x, -59, z), [4, 5, 6, 8][random.below(4) as usize]);
                }
            }
        }
        for _ in 0..1 + random.below(4) {
            let (x0, z0, w, d) = (random.below(size as u64), random.below(size as u64), 1 + random.below(40), 1 + random.below(40));
            let y = -40 + random.below(300);
            let name = [2, 7, 8, 6, 3, 11][random.below(6) as usize];
            for x in x0..(x0 + w).min(size) {
                for z in z0..(z0 + d).min(size) {
                    if random.next() % 13 != 0 {
                        model.insert((x, y, z), name);
                    }
                }
            }
            if random.next() % 2 == 0 {
                model.insert((x0, y - 1 - random.below(30), z0), [4, 5][random.below(2) as usize]);
            }
        }
        // A cave: stone with a hollow lit by a torch.
        let (cx, cz) = (random.below(size as u64), random.below(size as u64));
        for x in cx - 6..cx + 6 {
            for y in -58..-46 {
                for z in cz - 6..cz + 6 {
                    let edge = (x - cx).abs() > 3 || (z - cz).abs() > 3 || !(-56..-49).contains(&y);
                    if edge {
                        model.insert((x, y, z), 2);
                    }
                }
            }
        }
        model.insert((cx, -55, cz), 5);
        model
    }

    #[test]
    fn tall_worlds_with_gaps_are_lit_as_minecraft_lights_every_cell() {
        let pack = pack();
        for seed in 0..24u64 {
            let mut random = Random(u64::wrapping_mul(seed + 31, 0x9e3779b97f4a7c15));
            let size = [8, 30, 70][seed as usize % 3];
            let model = tall_model(&mut random, size);
            let world = World::read(&pack, &blueprint(&model, seed as usize % 2).0, MASK).unwrap();
            assert_reference_light(&pack, &world, &format!("seed {seed}"));
            // A patch at the top and one past it relight, and still match.
            let mut world = world;
            let (_, mut palette) = blueprint(&model, seed as usize % 2);
            let mut model = model;
            let top = bounds(&model)[4];
            for at in [(size / 2, top, size / 2), (size / 2, top + 9, size / 2)] {
                let mut next = model.clone();
                let name = if next.get(&at) == Some(&2) { 0 } else { 2 };
                if name == 0 { next.remove(&at) } else { next.insert(at, name) };
                world.patch(&pack, &patch_bytes(&next, &mut palette, &[(at, name)])).unwrap();
                model = next;
                assert_reference_light(&pack, &world, &format!("seed {seed}, patched at {at:?}"));
            }
        }
    }

    #[test]
    fn patches_build_and_empty_chunk_columns() {
        let pack = pack();
        // Chunk columns 0, 1 and 3 are built; 2 is not.
        let mut model = Model::new();
        for x in [0, 1, 20, 21, 60] {
            model.insert((x, 64, 0), 2);
        }
        model.insert((60, 65, 0), 2);
        model.insert((0, 65, 0), 2);
        let (base, mut palette) = blueprint(&model, 0);
        let mut world = World::read(&pack, &base, MASK).unwrap();
        let read = |model: &Model| World::read(&pack, &blueprint(model, 0).0, MASK).unwrap();
        let mut apply = |world: &mut World, model: &mut Model, edits: &[((i32, i32, i32), usize)], what: &str| {
            let mut next = model.clone();
            for &(at, name) in edits {
                if name == 0 { next.remove(&at) } else { next.insert(at, name) };
            }
            let before = read(model);
            let tiles = world.patch(&pack, &patch_bytes(&next, &mut palette, edits)).unwrap();
            assert_same(world, &read(&next), what);
            let fresh = read(&next);
            for tile in crate::mesh::tiles(&fresh) {
                if crate::mesh::tiles(&before).binary_search(&tile).is_err() {
                    assert!(tiles.contains(&tile), "{what}: new tile {tile:?} drawn");
                }
            }
            *model = next;
        };
        apply(&mut world, &mut model, &[((60, 64, 0), 0), ((59, 64, 0), 2)], "a block moved in a column");
        apply(&mut world, &mut model, &[((20, 64, 0), 0), ((21, 64, 0), 0), ((40, 64, 0), 2)], "columns swapped");
        apply(&mut world, &mut model, &[((80, 64, 0), 2)], "a column built past the bounds");
        apply(&mut world, &mut model, &[((40, 64, 0), 0)], "a column emptied");
        apply(&mut world, &mut model, &[((80, 64, 0), 0), ((1, 70, 0), 4)], "the bounds shrink and grow");
        // A patch whose count of built columns is not its blocks' fails and changes nothing.
        let mut wrong = model.clone();
        wrong.insert((100, 64, 100), 2);
        let mut bytes = patch_bytes(&wrong, &mut palette.clone(), &[((100, 64, 100), 2)]);
        let at = bytes.len() - 22;
        bytes[at..at + 4].copy_from_slice(&7i32.to_be_bytes());
        assert!(world.patch(&pack, &bytes).unwrap_err().contains("chunk columns"));
        assert_same(&world, &read(&model), "a patch of the wrong column count");
    }

    #[test]
    fn a_failed_patch_changes_nothing() {
        let pack = pack();
        let mut model = Model::new();
        for x in [0, 20] {
            model.insert((x, 64, 0), 2);
        }
        let (base, palette) = blueprint(&model, 0);
        let mut world = World::read(&pack, &base, MASK).unwrap();
        let mut next = model.clone();
        next.insert((5, 64, 0), 4);
        let good = patch_bytes(&next, &mut palette.clone(), &[((5, 64, 0), 4)]);
        // Ends early, trailing bytes, an unknown block, an index past the palette, a block outside the bounds.
        let mut trailing = good.clone();
        trailing.push(0);
        let early = &good[..good.len() - 1];
        let mut unknown = good.clone();
        unknown[10] = b'x';
        let mut index = good.clone();
        let end = index.len();
        index[end - 2..].copy_from_slice(&9u16.to_be_bytes());
        let mut outside = good.clone();
        outside[end - 14..end - 10].copy_from_slice(&500i32.to_be_bytes());
        for bytes in [trailing, early.to_vec(), unknown, index, outside] {
            assert!(world.patch(&pack, &bytes).is_err());
            assert_same(&world, &World::read(&pack, &base, MASK).unwrap(), "after a failed patch");
        }
        world.patch(&pack, &good).unwrap();
    }

    #[test]
    fn entries_that_change_nothing_change_no_tile() {
        let pack = pack();
        let mut model = random_model(&mut Random(7), 40, 60);
        model.insert((10, 70, 10), 4);
        let (base, palette) = blueprint(&model, 0);
        let mut world = World::read(&pack, &base, MASK).unwrap();
        let mut edits: Vec<_> = model.iter().step_by(7).map(|(&at, &name)| (at, name)).collect();
        edits.push(((3, 65, 3), 0));
        let bytes = patch_bytes(&model, &mut palette.clone(), &edits);
        assert!(world.patch(&pack, &bytes).unwrap().is_empty());
        assert_same(&world, &World::read(&pack, &base, MASK).unwrap(), "no changes");
    }

    // A snapshot's world reads as the world over every position its tile reads.
    #[test]
    fn a_snapshot_reads_as_the_world_where_its_tile_reads() {
        let pack = pack();
        for seed in 0..6u64 {
            let mut random = Random(u64::wrapping_mul(seed + 7, 0x9e3779b97f4a7c15));
            let model = if seed % 2 == 0 { random_model(&mut random, 70, 30) } else { tall_model(&mut random, 40) };
            let world = World::read(&pack, &blueprint(&model, 0).0, Mask { min_x: 3, max_x: 50, min_z: -100, max_z: 40 }).unwrap();
            let ([_, min_y, _], [_, size_y, _]) = world.volume();
            let mut bytes = Vec::new();
            for (tx, tz) in crate::mesh::tiles(&world).into_iter().chain([(9, 9)]) {
                world.snapshot(tx, tz, &mut bytes);
                let (copy, x, z) = World::from_snapshot(&bytes).unwrap();
                assert_eq!((x, z, copy.mask == world.mask), (tx, tz, true));
                let ((x0, x1), (z0, z1)) = (crate::mesh::reads(tx), crate::mesh::reads(tz));
                for x in x0..=x1 {
                    for z in z0..=z1 {
                        assert_eq!(copy.span(x, z), world.span(x, z), "seed {seed} tile {tx},{tz}: span of {x},{z}");
                        for y in min_y - 2..min_y + size_y + 2 {
                            assert!(copy.look([x, y, z]) == world.look([x, y, z]) && copy.block([x, y, z]) == world.block([x, y, z]), "seed {seed} tile {tx},{tz}: {x},{y},{z}");
                        }
                    }
                }
            }
        }
    }

    // A blueprint read in parts of any length is the blueprint read whole.
    #[test]
    fn a_blueprint_read_in_parts_is_read_whole() {
        let pack = pack();
        let model = tall_model(&mut Random(5), 30);
        let (bytes, _) = blueprint(&model, 1);
        let whole = World::read(&pack, &bytes, MASK).unwrap();
        for part in [1, 7, 100, 8204, 9000, 1 << 20] {
            let mut load = Load::new(MASK);
            for piece in bytes.chunks(part) {
                load.take(&pack, piece).unwrap();
            }
            assert_same(&load.finish(&pack).unwrap(), &whole, &format!("parts of {part}"));
        }
        let mut load = Load::new(MASK);
        load.take(&pack, &bytes[..bytes.len() - 1]).unwrap();
        assert_eq!(load.finish(&pack).err().unwrap(), "The blueprint ends early");
        let mut load = Load::new(MASK);
        assert_eq!(load.take(&pack, &[bytes.clone(), vec![0]].concat()).unwrap_err(), "The blueprint has trailing bytes");
    }

    #[test]
    fn a_world_spread_over_a_wide_tall_box_keeps_memory_by_section() {
        let pack = pack();
        let mut model = Model::new();
        // Two floors far apart and a pillar 960 blocks tall between them.
        for x in 0..20 {
            for z in 0..20 {
                model.insert((x - 600, -60, z), 2);
                model.insert((x + 600, -60, z + 300), 2);
            }
        }
        for y in -60..900 {
            model.insert((0, y, 0), 2);
        }
        let world = World::read(&pack, &blueprint(&model, 0).0, MASK).unwrap();
        let held = world.sections.iter().filter(|section| section.blocks.is_some()).count();
        let lit = world.sections.iter().filter(|section| matches!(section.sky, Level::Cells(_)) || matches!(section.glow, Level::Cells(_))).count();
        assert!(held <= 70 && lit <= 150, "{held} sections hold blocks, {lit} hold light cell by cell");
        assert_eq!(world.light([1, 500, 0]), (15, 0));
        assert_eq!(world.light([0, 901, 0]), (15, 0));
        assert_eq!(world.light([0, 500, 0]), (0, 0));
    }

    // A cell walled in by stone but for a top slab, and that slab walled in
    // but for a bottom slab under open sky: the bottom slab is lit, and the
    // half sides the two slabs turn to each other close the face between
    // them, as they do in Minecraft, so no light reaches the slab or the
    // cell behind it. A torch beside the bottom slab lights nothing past it
    // either.
    #[test]
    fn a_bottom_slab_beside_a_top_slab_closes_the_face_between_them() {
        let pack = pack();
        let mut model = Model::new();
        for x in -1..=1 {
            for y in -1..=1 {
                for z in -1..=1 {
                    if x == -1 || y != 0 || z != 0 {
                        model.insert((x, 64 + y, z), 2);
                    }
                }
            }
        }
        model.remove(&(0, 64, 0));
        model.insert((1, 64, 0), 11);
        model.insert((2, 64, 0), 7);
        model.insert((3, 64, 0), 5);
        let world = World::read(&pack, &blueprint(&model, 0).0, MASK).unwrap();
        assert_eq!(world.light([2, 64, 0]), (15, 13));
        assert_eq!(world.light([1, 64, 0]), (0, 0));
        assert_eq!(world.light([0, 64, 0]), (0, 0));
        assert_reference_light(&pack, &world, "slabs");
    }

    // The light tests of the screenshot page's own light (test/light.test.js
    // and test/light-mesher.test.js, which went with web/light.mjs), as tests
    // of the mesher's light, which both views now draw by. Its light against
    // Paper's own engine is scripts/mesher-parity.js --paper.

    // A world of `model` read whole.
    fn lit(pack: &Pack, model: &Model) -> World {
        World::read(pack, &blueprint(model, 0).0, MASK).unwrap()
    }

    // Was light.test.js "voxel lighting preserves skylight, shadows,
    // dimming, face shapes and competing emitters": a floor, a roof with
    // holes, scattered blocks of every kind and two emitters of different
    // levels, lit as Minecraft's rules light them, every cell; a cell under
    // the roof is shaded, one under a hole holds the sky, and a cell between
    // the two emitters takes the brighter.
    #[test]
    fn skylight_shadows_dimming_face_shapes_and_competing_emitters_light_as_minecraft_does() {
        let pack = pack();
        for seed in 1..=8u64 {
            let mut random = Random(u64::wrapping_mul(seed + 500, 0x9e3779b97f4a7c15));
            let mut model = Model::new();
            let base = if seed % 2 == 0 { -64 } else { 40 };
            for x in -5..=5 {
                for z in -5..=5 {
                    model.insert((x, base, z), 2);
                    if (x * x + z * z + seed as i32) % 7 != 0 {
                        model.insert((x, base + 6, z), if random.below(10) < 7 { 2 } else { BUILT[random.below(BUILT.len() as u64) as usize] });
                    }
                    if (x * 3 + z + seed as i32) % 4 == 0 {
                        model.insert((x, base + 3, z), BUILT[random.below(BUILT.len() as u64) as usize]);
                    }
                }
            }
            // The two emitters (a torch, 14, and glowstone, 15) and the cell
            // between them on the floor.
            model.insert((-3, base + 1, 0), 5);
            model.insert((3, base + 1, 0), 4);
            model.remove(&(0, base + 1, 0));
            let world = lit(&pack, &model);
            assert_reference_light(&pack, &world, &format!("seed {seed}"));
            let alone = |gone: (i32, i32, i32)| {
                let mut one = model.clone();
                one.remove(&gone);
                lit(&pack, &one).light([0, base + 1, 0]).1
            };
            let (_, glow) = world.light([0, base + 1, 0]);
            assert_eq!(glow, alone((-3, base + 1, 0)).max(alone((3, base + 1, 0))), "seed {seed}: the brighter emitter's light");
            // Above the roof, open sky; under it, a cell shut off by roof blocks on every side above is darker.
            assert_eq!(world.light([0, base + 7, 0]).0, 15);
        }
    }

    // Was light.test.js "two half faces that cover a face together close it;
    // light steps into a cell less its light block": a tunnel under stone
    // open at one end passes no light past a bottom slab beside a top slab,
    // and does past two bottom slabs; a shaft under glass holds the sky all
    // the way down, under water it takes 15 less water's light block and one
    // less each cell; a pocket walled in on every side but below gets light
    // only from below, none at the world's floor.
    #[test]
    fn two_half_faces_close_a_face_and_light_steps_into_a_cell_less_its_light_block() {
        let pack = pack();
        let tunnel = |second: usize| {
            let mut model = Model::new();
            for x in 0..=6 {
                for (y, z) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    model.insert((x, 70 + y, z), 2);
                }
                for y in -1..=1 {
                    model.insert((x, 70 + y, 2), 2);
                    model.insert((x, 70 + y, -2), 2);
                }
            }
            model.insert((7, 70, 0), 2);
            model.insert((2, 70, 0), 7);
            model.insert((3, 70, 0), second);
            for x in 0..=7 {
                for z in -2..=2 {
                    model.insert((x, 72, z), 2);
                }
            }
            let world = lit(&pack, &model);
            assert_reference_light(&pack, &world, "tunnel");
            (0..5).map(|x| world.light([x, 70, 0]).0).collect::<Vec<_>>()
        };
        assert_eq!(tunnel(11), [14, 13, 12, 0, 0]);
        assert_eq!(tunnel(7), [14, 13, 12, 11, 10]);
        let shaft = |top: usize| {
            let mut model = Model::new();
            for y in 0..=5 {
                for x in -1..=1 {
                    for z in -1..=1 {
                        if x != 0 || z != 0 {
                            model.insert((x, 80 + y, z), 2);
                        }
                    }
                }
            }
            model.insert((0, 85, 0), top);
            model.insert((0, 79, 0), 2);
            let world = lit(&pack, &model);
            assert_reference_light(&pack, &world, "shaft");
            [85, 84, 83, 82].map(|y| world.light([0, y, 0]).0)
        };
        assert_eq!(shaft(3), [15, 15, 15, 15]);
        assert_eq!(shaft(6), [14, 13, 12, 11]);
        let pocket = |y: i32| {
            let mut model = Model::new();
            for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, 1, 0)] {
                model.insert((dx, y + dy, dz), 2);
            }
            let world = lit(&pack, &model);
            assert_reference_light(&pack, &world, "pocket");
            world.light([0, y, 0]).0
        };
        assert_eq!(pocket(-64), 0);
        assert_eq!(pocket(-63), 12);
    }

    // Was light.test.js "empty worlds and extents above the existing light
    // cap retain direct skylight" (the page gave up lighting a box of more
    // than 16 million cells): a world of no blocks is open sky, and a world
    // of two roofed builds 2,000 blocks apart and 300 high, a box of more
    // than a billion cells, lights each as it lights that build alone.
    #[test]
    fn an_empty_world_is_open_sky_and_a_box_past_sixteen_million_cells_is_lit() {
        let pack = pack();
        let mut out = Vec::new();
        put_int(&mut out, 1);
        put_entry(&mut out, 0);
        for value in [0, 0, 0, 0, 0, 0] {
            put_int(&mut out, value);
        }
        put_int(&mut out, 0);
        let empty = World::read(&pack, &out, MASK).unwrap();
        assert!(empty.columns.is_empty());
        assert_eq!(empty.light([0, 0, 0]), (15, 0));
        let roofed = |(x0, y0, z0): (i32, i32, i32), model: &mut Model| {
            for x in 0..3 {
                for z in 0..3 {
                    model.insert((x0 + x, y0, z0 + z), 2);
                    model.insert((x0 + x, y0 + 40, z0 + z), 2);
                }
            }
            model.insert((x0 + 1, y0 + 1, z0 + 1), 5);
        };
        let (a, b) = ((-1000, -50, -1000), (1000, 250, 1000));
        let mut both = Model::new();
        roofed(a, &mut both);
        roofed(b, &mut both);
        let far = lit(&pack, &both);
        let ([_, _, _], [sx, sy, sz]) = far.volume();
        assert!(sx as i64 * sy as i64 * sz as i64 > 16_000_000, "a box of {} cells", sx as i64 * sy as i64 * sz as i64);
        for corner in [a, b] {
            let mut alone = Model::new();
            roofed(corner, &mut alone);
            let near = lit(&pack, &alone);
            for x in -16..19 {
                for y in -16..57 {
                    for z in -16..19 {
                        let at = [corner.0 + x, corner.1 + y, corner.2 + z];
                        assert_eq!(far.light(at), near.light(at), "light at {at:?}");
                    }
                }
            }
            assert!(far.light([corner.0 + 1, corner.1 + 20, corner.2 + 1]).0 < 15, "the roof shades the cells under it");
        }
    }

    // Was light.test.js "the chunks whose light changed: skylight down a
    // column whose roof went, and direct skylight past the cap": a roof taken
    // away high over a floor brightens the cells under it, where no block
    // changed, and the patch reports their tiles; a patch that changes no
    // light and no block reports none.
    #[test]
    fn a_patch_reports_the_tiles_whose_light_changed_where_no_block_did() {
        let pack = pack();
        let mut model = Model::new();
        for x in 0..3 {
            for z in 0..3 {
                model.insert((x, 0, z), 2);
                model.insert((x, 40, z), 2);
            }
        }
        // A block far off along x holds the bounds, so the roof's going does not move them.
        model.insert((200, 40, 0), 2);
        let (base, palette) = blueprint(&model, 0);
        let mut world = World::read(&pack, &base, MASK).unwrap();
        let before = world.light([1, 20, 1]);
        assert!(before.0 < 15);
        let mut next = model.clone();
        let mut edits = Vec::new();
        for x in 0..3 {
            for z in 0..3 {
                next.remove(&(x, 40, z));
                edits.push(((x, 40, z), 0));
            }
        }
        let old = World::read(&pack, &blueprint(&model, 0).0, MASK).unwrap();
        let mut stream = palette.clone();
        let tiles = world.patch(&pack, &patch_bytes(&next, &mut stream, &edits)).unwrap();
        assert_eq!(world.light([1, 20, 1]), (15, 0));
        let fresh = World::read(&pack, &blueprint(&next, 0).0, MASK).unwrap();
        assert_same(&world, &fresh, "roof gone");
        let tile = (crate::mesh::cell(1), crate::mesh::cell(1));
        assert!(tiles.contains(&tile), "{tiles:?}");
        assert_eq!(tiles, crate::mesh::changed(&old, &fresh));
        let mut again = stream.clone();
        let nothing = world.patch(&pack, &patch_bytes(&next, &mut again, &[((1, 20, 1), 0)])).unwrap();
        assert!(nothing.is_empty(), "{nothing:?}");
    }

    // Was light.test.js "the light kept between edits equals the whole
    // world lit from nothing after random edits": over random edit
    // sequences (blocks put and taken, roofs, emitters, the bounds growing
    // and shrinking, chunk columns built and emptied), the light a world
    // keeps across patches is, cell for cell, the light of the same blocks
    // read and lit afresh, and Minecraft's rules lit every cell from nothing.
    #[test]
    fn light_kept_across_patches_equals_a_full_relight_over_random_edits() {
        let mut applied = 0;
        for seed in 0..24u64 {
            let (a, _, _) = run(u64::wrapping_mul(seed + 900, 0x9e3779b97f4a7c15), [20, 40, 24][seed as usize % 3], [15, 50, 90][seed as usize % 3], 25, false);
            applied += a;
        }
        assert!(applied > 400, "{applied} patches");
    }

    // A table drawn at random: face shapes 0 empty, 1 full, 2 and 3 a bottom
    // and a top slab's half sides (which close a face together) and more
    // partial shapes; a full face closes against every face, two empty ones
    // never, every other ordered pair at random; the light-relevant states
    // (all but air and cave air) of random emission, light block and faces.
    fn random_pack(random: &mut Random) -> Pack {
        let shapes = 4 + random.below(6) as usize;
        let occludes: Vec<bool> = (0..shapes * shapes)
            .map(|at| match (at / shapes, at % shapes) {
                (1, _) | (_, 1) | (2, 3) | (3, 2) => true,
                (0, 0) => false,
                _ => random.below(10) < 3,
            })
            .collect();
        let mut face_sets = vec![[0u8; 6], [1; 6], [1, 0, 2, 2, 2, 2], [0, 1, 3, 3, 3, 3]];
        for _ in 0..random.below(5) {
            face_sets.push([0; 6].map(|_: u8| random.below(shapes as u64) as u8));
        }
        let mut table = TABLE;
        for entry in table.iter_mut().skip(2) {
            let faces = random.below(face_sets.len() as u64) as u8;
            let emission = if random.below(4) == 0 { random.below(16) as u8 } else { 0 };
            let light_block = [0, 0, 1, 2, 3, 15][random.below(6) as usize];
            *entry = (entry.0, emission, light_block, faces);
        }
        pack_of(&table, face_sets, shapes, occludes)
    }

    // Was light-mesher.test.js "see_build's light equals the mesher's cell
    // for cell under random tables, partial face shapes that close a face
    // among them": the page's light is gone; the mesher's own, under the
    // same kind of tables, against Minecraft's rules, every cell.
    #[test]
    fn light_equals_minecrafts_rules_under_random_tables_with_partial_shapes_that_close_a_face() {
        let mut cells = 0u64;
        for seed in 0..24u64 {
            let mut random = Random(u64::wrapping_mul(seed + 1300, 0x9e3779b97f4a7c15));
            let pack = random_pack(&mut random);
            for round in 0..3 {
                let model = if round == 2 { tall_model(&mut random, 24) } else { random_model(&mut random, [16, 40][round], [30, 70][round]) };
                let world = lit(&pack, &model);
                assert_reference_light(&pack, &world, &format!("seed {seed} round {round}"));
                let (_, [sx, sy, sz]) = world.volume();
                cells += (sx * sy * sz) as u64;
            }
        }
        assert!(cells > 1_000_000, "{cells} cells");
    }

    // A blueprint of states of `pack` by position (state 0 is air, entry 0).
    fn blueprint_of_states(pack: &Pack, blocks: &BTreeMap<(i32, i32, i32), u32>) -> Vec<u8> {
        let mut palette = vec![pack.air];
        let mut sections: BTreeMap<(i32, i32, i32), Vec<u16>> = BTreeMap::new();
        let mut bounds = [i32::MAX, i32::MAX, i32::MAX, i32::MIN, i32::MIN, i32::MIN];
        for (&(x, y, z), &state) in blocks {
            let at = palette.iter().position(|&s| s == state).unwrap_or_else(|| {
                palette.push(state);
                palette.len() - 1
            });
            for (axis, value) in [x, y, z].into_iter().enumerate() {
                bounds[axis] = bounds[axis].min(value);
                bounds[axis + 3] = bounds[axis + 3].max(value);
            }
            sections.entry((x >> 4, y >> 4, z >> 4)).or_insert_with(|| vec![0; 4096])[((y & 15) << 8 | (z & 15) << 4 | (x & 15)) as usize] = at as u16;
        }
        let mut out = Vec::new();
        put_int(&mut out, palette.len() as i32);
        for &state in &palette {
            let name = pack.name(state);
            let (id, properties) = match name.split_once('[') {
                Some((id, rest)) => (id.to_string(), rest.trim_end_matches(']').split(',').map(|pair| pair.split_once('=').unwrap()).map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>()),
                None => (name.clone(), Vec::new()),
            };
            let utf = |out: &mut Vec<u8>, text: &str| {
                out.extend_from_slice(&(text.len() as u16).to_be_bytes());
                out.extend_from_slice(text.as_bytes());
            };
            utf(&mut out, &id);
            put_int(&mut out, properties.len() as i32);
            for (key, value) in properties {
                utf(&mut out, &key);
                utf(&mut out, &value);
            }
        }
        for value in bounds {
            put_int(&mut out, value);
        }
        put_int(&mut out, sections.len() as i32);
        for ((x, y, z), indices) in sections {
            for value in [x, y, z] {
                put_int(&mut out, value);
            }
            for value in indices {
                out.extend_from_slice(&value.to_be_bytes());
            }
        }
        out
    }

    // Was light-mesher.test.js "see_build's light equals the mesher's cell
    // for cell under Minecraft's states and face shapes": under the baked
    // pack's states (Minecraft's emission, light block and face shapes, from
    // the block table), random worlds of every kind of state, against
    // Minecraft's rules, every cell. Needs the pack: MCBENCH_MESHER_PACK
    // names a baked web/mcbench-pack.bin (its absence is said and the test
    // does nothing, as the page's test skipped without the block table).
    #[test]
    fn light_equals_minecrafts_rules_under_minecrafts_states_and_face_shapes() {
        let Ok(file) = std::env::var("MCBENCH_MESHER_PACK") else {
            eprintln!("skipped: MCBENCH_MESHER_PACK names no baked pack");
            return;
        };
        let pack = Pack::read(&std::fs::read(file).unwrap()).unwrap();
        let states = pack.states.len() as u64;
        let mut cells = 0u64;
        for seed in 0..12u64 {
            let mut random = Random(u64::wrapping_mul(seed + 1700, 0x9e3779b97f4a7c15));
            let mut blocks = BTreeMap::new();
            let size = [16, 30, 44][seed as usize % 3];
            for x in 0..size {
                for z in 0..size {
                    blocks.insert((x, 60, z), pack.named("minecraft:stone").unwrap());
                    for _ in 0..random.below(4) {
                        blocks.insert((x, 61 + random.below(12), z), random.below(states) as u32);
                    }
                }
            }
            let world = World::read(&pack, &blueprint_of_states(&pack, &blocks), MASK).unwrap();
            assert_reference_light(&pack, &world, &format!("seed {seed}"));
            let (_, [sx, sy, sz]) = world.volume();
            cells += (sx * sy * sz) as u64;
        }
        assert!(cells > 500_000, "{cells} cells");
    }
}
