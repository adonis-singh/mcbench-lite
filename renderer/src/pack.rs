// The baked pack (server/McbenchBake.java documents the format): what BlueMap
// computes once from the resource pack, read back as plain tables.

// The state darkens the corners of the faces beside it in ambient occlusion
// (Minecraft's getShadeBrightness, from the block table).
pub const SHADES: u8 = 1;
pub const ALWAYS_WATERLOGGED: u8 = 2;
pub const WATERLOGGED: u8 = 8;
pub const WATER: u8 = 16;
pub const AIR: u8 = 32;
pub const NONE: u32 = u32::MAX;
// The cull shape of a full face: Shapes.block(), as the block table numbers it.
const BLOCK_SHAPE: usize = 1;

pub struct Property {
    pub name: String,
    pub default: u8,
    pub values: Vec<String>,
}

pub struct Block {
    pub id: String,
    pub first: u32,
    pub properties: Vec<Property>,
}

#[derive(Clone, Copy)]
pub struct State {
    pub flags: u8,
    pub level: u8,
    pub emission: u8,
    pub light_block: u8,
    // The tint reads the 5x3x5 blocks around it.
    pub blends: bool,
    // The face set (Pack::face_sets) of the face shapes light is tested through.
    pub faces: u8,
    pub block: u16,
    pub tint: u32,
    pub selection: u32,
}

impl State {
    pub fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

impl Pack {
    // True when two blockstate indices have identical models, culling,
    // rendering, tinting, and lighting (e.g. leaves differing only in
    // `distance=1..7`).
    #[inline]
    pub fn same_render_state(&self, a: u32, b: u32) -> bool {
        if a == b {
            return true;
        }
        let sa = &self.states[a as usize];
        let sb = &self.states[b as usize];
        sa.flags == sb.flags
            && sa.level == sb.level
            && sa.emission == sb.emission
            && sa.light_block == sb.light_block
            && sa.blends == sb.blends
            && sa.faces == sb.faces
            && sa.block == sb.block
            && sa.tint == sb.tint
            && sa.selection == sb.selection
            && self.cull_of[a as usize] == self.cull_of[b as usize]
            && self.render_of[a as usize] == self.render_of[b as usize]
    }
}

// What Minecraft culls a state's faces by (from the block table): the six
// face shapes Block.shouldRenderFace tests (cull shapes, down, up, north,
// south, west, east), its skipRendering row and column classes, and the
// row class of its fluid's block, which its fluid's faces are culled by.
pub struct Cull {
    pub shapes: [u8; 6],
    pub row: u16,
    pub column: u16,
    pub fluid_row: u16,
}

// A skipRendering row class: its masks (bits over the directions) against
// the column classes from `first` on, `len` of them, at `start` in
// Pack::skip_masks.
pub struct SkipRow {
    pub first: u16,
    pub len: u16,
    pub start: u32,
}

pub struct Face {
    // 0 down, 1 up, 2 north, 3 south, 4 west, 5 east
    pub direction: u8,
    pub uv: [f32; 8],
    pub texture: i32,
    pub tinted: bool,
    pub cullface: u8,
}

pub struct Element {
    pub from: [f32; 3],
    pub to: [f32; 3],
    pub matrix: u32,
    pub emission: i32,
    pub faces: Vec<Face>,
}

pub struct Mesh {
    pub ambient_occlusion: bool,
    pub elements: Vec<u32>,
}

pub enum Variant {
    Empty,
    Model { mesh: u32, transformed: bool, matrix: u32, directions: u32 },
    Liquid { still: i32, flow: i32 },
    // What Minecraft's block entity renderer draws of the state: an entity
    // mesh, by index.
    // `partner`: the step to the block's other half (0, 0, 0 for none),
    // whose light the renderer draws both halves in, the brighter of each.
    Entity { mesh: u32, partner: [i32; 3] },
}

// A quad Minecraft's block entity renderer draws (McbenchBlockEntities.java):
// its corners in blocks from the block's lowest corner, their texture
// coordinates over the texture, the texture (the map's) and the colour it is
// tinted with.
pub struct EntityQuad {
    // Its corners and texture coordinates, by entity shape.
    pub shape: u32,
    pub texture: i32,
    // The tint (`tints`) it is drawn in.
    pub tint: u32,
}

// What Minecraft's block renderer draws a state by (McbenchRenderStates.java,
// from Minecraft's own code): its model's seed is Mth.getSeed of its
// position moved by seed_step, its offset Minecraft's offset function of
// `offset` (0 none, 1 XZ, 2 XYZ) with these largest offsets; and what
// LiquidBlockRenderer asks of it: its fluid (group 0 none, else 1 + its
// index in fluid_groups; amount; falling), the directions its own shape
// hides its fluid's faces toward (bits), and as a fluid's neighbour north,
// south, west or east, the greatest height of the fluid's side it hides
// (-1 none), its fluid flags (below) and its sturdy faces (bits).
#[derive(Clone, Copy)]
pub struct Render {
    pub seed_step: [i8; 3],
    pub offset: u8,
    pub max_horizontal: f32,
    pub max_vertical: f32,
    pub fluid: u8,
    pub amount: u8,
    pub falling: bool,
    pub self_hidden: u8,
    pub hides_side: [f32; 4],
    pub fluid_flags: u8,
    pub sturdy: u8,
}

pub const HIDES_BOTTOM_ABOVE: u8 = 1;
pub const HIDES_TOP_BELOW: u8 = 2;
pub const SOLID: u8 = 4;
pub const BLOCKS_MOTION: u8 = 8;
pub const SOLID_RENDER: u8 = 16;
pub const ICE: u8 = 32;
pub const WATER_OVERLAY: u8 = 64;
pub const EMISSIVE: u8 = 128;

// A fluid as LiquidBlockRenderer draws it: whether lava (FluidTags.LAVA),
// its still and flowing textures (the map's).
#[derive(Clone, Copy)]
pub struct FluidGroup {
    pub lava: bool,
    pub still: i32,
    pub flow: i32,
}

// The sets a state's blockstate applies, and whether it is a multipart one
// (each set's variant then drawn under one seed, MultiPartModel.collectParts).
pub struct Selection {
    pub multipart: bool,
    pub sets: Vec<u32>,
}

pub struct VariantSet {
    pub total_weight: f64,
    pub variants: Vec<(f64, u32)>,
}

pub struct Pack {
    pub blocks: Vec<Block>,
    // block indices sorted by id, for lookups
    pub by_id: Vec<u32>,
    pub states: Vec<State>,
    // By state, the cull class (culls) its faces and its fluid's are culled
    // by: kept apart from State, which stays 16 bytes.
    pub cull_of: Vec<u16>,
    // By state, its render class (renders).
    pub render_of: Vec<u16>,
    pub renders: Vec<Render>,
    pub fluid_groups: Vec<FluidGroup>,
    pub water_overlay: i32,
    // Six face shapes a set (down, up, north, south, west, east), set 0 all
    // empty, and for each ordered pair of the `shapes` face shapes whether
    // light is stopped between two faces of those shapes, by a * shapes + b
    // (Shapes.faceShapeOccludes, from the block table).
    pub face_sets: Vec<[u8; 6]>,
    pub shapes: usize,
    pub occludes: Vec<bool>,
    pub culls: Vec<Cull>,
    // For each ordered pair of the `cull_shapes` cull shapes whether a face
    // of the first is hidden beside a face of the second (facehides), by
    // a * cull_shapes + b.
    pub cull_shapes: usize,
    pub hides: Vec<bool>,
    pub skip_rows: Vec<SkipRow>,
    pub skip_masks: Vec<u8>,
    pub air: u32,
    pub water_selection: u32,
    pub water_tint: u32,
    pub water_blends: bool,
    pub tints: Vec<[f32; 3]>,
    pub matrices: Vec<[f32; 12]>,
    pub directions: Vec<[[i8; 3]; 27]>,
    pub elements: Vec<Element>,
    pub meshes: Vec<Mesh>,
    pub variants: Vec<Variant>,
    pub sets: Vec<VariantSet>,
    pub selections: Vec<Selection>,
    pub entity_shapes: Vec<([[f32; 3]; 4], [f32; 8])>,
    pub entity_quads: Vec<EntityQuad>,
    // Each a list of entity quads.
    pub entity_meshes: Vec<Vec<u32>>,
    pub liquid_up: Vec<[f32; 8]>,
    pub liquid_side: [f32; 8],
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).ok_or("The baked pack ends early")?;
        if end > self.bytes.len() {
            return Err("The baked pack ends early".into());
        }
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn i8(&mut self) -> Result<i8, String> {
        Ok(self.take(1)?[0] as i8)
    }
    fn u16(&mut self) -> Result<u16, String> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_bits(self.u32()?))
    }
    fn f64(&mut self) -> Result<f64, String> {
        let b = self.take(8)?;
        Ok(f64::from_bits(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])))
    }
    fn str(&mut self) -> Result<String, String> {
        let n = self.u16()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| "The baked pack has a malformed name".into())
    }
    fn f32s<const N: usize>(&mut self) -> Result<[f32; N], String> {
        let mut values = [0f32; N];
        for value in values.iter_mut() {
            *value = self.f32()?;
        }
        Ok(values)
    }
    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Result<T, String>) -> Result<Vec<T>, String> {
        let n = self.u32()? as usize;
        if n > self.bytes.len() - self.at {
            return Err("The baked pack ends early".into());
        }
        let mut items = Vec::with_capacity(n);
        for _ in 0..n {
            items.push(item(self)?);
        }
        Ok(items)
    }
}

impl Pack {
    pub fn read(bytes: &[u8]) -> Result<Pack, String> {
        let mut r = Reader { bytes, at: 0 };
        if r.take(4)? != b"MCBP" || r.u32()? != 7 {
            return Err("Not a version 7 baked pack".into());
        }
        let blocks = r.list(|r| {
            let id = r.str()?;
            let first = r.u32()?;
            let count = r.u8()?;
            let mut properties = Vec::new();
            for _ in 0..count {
                let name = r.str()?;
                let default = r.u8()?;
                let n = r.u8()?;
                let mut values = Vec::new();
                for _ in 0..n {
                    values.push(r.str()?);
                }
                properties.push(Property { name, default, values });
            }
            Ok(Block { id, first, properties })
        })?;
        let mut cull_of = Vec::new();
        let mut render_of = Vec::new();
        let states = r.list(|r| {
            Ok(State {
                flags: r.u8()?,
                level: r.u8()?,
                emission: r.u8()?,
                light_block: r.u8()?,
                blends: r.u8()? != 0,
                faces: r.u8()?,
                block: {
                    cull_of.push(r.u16()?);
                    r.u16()?
                },
                tint: r.u32()?,
                selection: {
                    let selection = r.u32()?;
                    render_of.push(r.u16()?);
                    selection
                },
            })
        })?;
        let face_sets = r.list(|r| Ok([r.u8()?, r.u8()?, r.u8()?, r.u8()?, r.u8()?, r.u8()?]))?;
        let shapes = r.u16()? as usize;
        let bits = r.take((shapes * shapes).div_ceil(8))?;
        let occludes = (0..shapes * shapes).map(|at| bits[at >> 3] >> (at & 7) & 1 == 1).collect();
        if face_sets.first() != Some(&[0; 6])
            || states.iter().any(|state| state.faces as usize >= face_sets.len())
            || face_sets.iter().flatten().any(|&shape| shape as usize >= shapes)
        {
            return Err("The baked pack's face sets are not its face shapes'".into());
        }
        let culls = r.list(|r| {
            Ok(Cull { shapes: [r.u8()?, r.u8()?, r.u8()?, r.u8()?, r.u8()?, r.u8()?], row: r.u16()?, column: r.u16()?, fluid_row: r.u16()? })
        })?;
        let cull_shapes = r.u16()? as usize;
        let bits = r.take((cull_shapes * cull_shapes).div_ceil(8))?;
        let hides = (0..cull_shapes * cull_shapes).map(|at| bits[at >> 3] >> (at & 7) & 1 == 1).collect();
        let mut skip_rows = Vec::new();
        let mut skip_masks = Vec::new();
        for _ in 0..r.u16()? {
            let first = r.u16()?;
            let len = r.u16()?;
            skip_rows.push(SkipRow { first, len, start: skip_masks.len() as u32 });
            skip_masks.extend_from_slice(r.take(len as usize)?);
        }
        if cull_of.iter().any(|&cull| cull as usize >= culls.len())
            || culls.iter().any(|cull| {
                cull.shapes.iter().any(|&shape| shape as usize >= cull_shapes)
                    || [cull.row, cull.fluid_row].iter().any(|&row| row as usize >= skip_rows.len())
            })
            || cull_shapes <= BLOCK_SHAPE
        {
            return Err("The baked pack's cull classes are not its cull shapes' and row classes'".into());
        }
        let air = r.u32()?;
        let water_selection = r.u32()?;
        let water_tint = r.u32()?;
        let water_blends = r.u8()? != 0;
        let renders = r.list(|r| {
            Ok(Render {
                seed_step: [r.i8()?, r.i8()?, r.i8()?],
                offset: r.u8()?,
                max_horizontal: r.f32()?,
                max_vertical: r.f32()?,
                fluid: r.u8()?,
                amount: r.u8()?,
                falling: r.u8()? != 0,
                self_hidden: r.u8()?,
                hides_side: r.f32s::<4>()?,
                fluid_flags: r.u8()?,
                sturdy: r.u8()?,
            })
        })?;
        let fluid_groups = r.list(|r| Ok(FluidGroup { lava: r.u8()? != 0, still: r.u32()? as i32, flow: r.u32()? as i32 }))?;
        let water_overlay = r.u32()? as i32;
        if render_of.iter().any(|&render| render as usize >= renders.len()) || renders.iter().any(|render| render.fluid as usize > fluid_groups.len()) {
            return Err("The baked pack's states name render classes or fluid groups it does not have".into());
        }
        let tints = r.list(|r| r.f32s::<3>())?;
        let matrices = r.list(|r| r.f32s::<12>())?;
        let directions = r.list(|r| {
            let mut table = [[0i8; 3]; 27];
            for entry in table.iter_mut() {
                *entry = [r.i8()?, r.i8()?, r.i8()?];
            }
            Ok(table)
        })?;
        let elements = r.list(|r| {
            let from = r.f32s::<3>()?;
            let to = r.f32s::<3>()?;
            let matrix = r.u32()?;
            let emission = r.u32()? as i32;
            let count = r.u8()?;
            let mut faces = Vec::new();
            for _ in 0..count {
                faces.push(Face {
                    direction: r.u8()?,
                    uv: r.f32s::<8>()?,
                    texture: r.u32()? as i32,
                    tinted: r.u8()? != 0,
                    cullface: r.u8()?,
                });
            }
            Ok(Element { from, to, matrix, emission, faces })
        })?;
        let meshes = r.list(|r| {
            let ambient_occlusion = r.u8()? != 0;
            let count = r.u16()?;
            let mut elements = Vec::new();
            for _ in 0..count {
                elements.push(r.u32()?);
            }
            Ok(Mesh { ambient_occlusion, elements })
        })?;
        let variants = r.list(|r| match r.u8()? {
            0 => Ok(Variant::Empty),
            1 => Ok(Variant::Model { mesh: r.u32()?, transformed: r.u8()? != 0, matrix: r.u32()?, directions: r.u32()? }),
            2 => Ok(Variant::Liquid { still: r.u32()? as i32, flow: r.u32()? as i32 }),
            3 => Ok(Variant::Entity { mesh: r.u32()?, partner: [r.i8()? as i32, r.i8()? as i32, r.i8()? as i32] }),
            other => Err(format!("Unknown baked renderer {other}")),
        })?;
        let sets = r.list(|r| {
            let total_weight = r.f64()?;
            let count = r.u16()?;
            let mut variants = Vec::new();
            for _ in 0..count {
                variants.push((r.f64()?, r.u32()?));
            }
            Ok(VariantSet { total_weight, variants })
        })?;
        let selections = r.list(|r| {
            let multipart = r.u8()? != 0;
            let count = r.u16()?;
            let mut sets = Vec::new();
            for _ in 0..count {
                sets.push(r.u32()?);
            }
            Ok(Selection { multipart, sets })
        })?;
        let entity_shapes = r.list(|r| {
            let mut corners = [[0.0; 3]; 4];
            for corner in corners.iter_mut() {
                *corner = r.f32s::<3>()?;
            }
            Ok((corners, r.f32s::<8>()?))
        })?;
        let entity_quads = r.list(|r| Ok(EntityQuad { shape: r.u32()?, texture: r.u32()? as i32, tint: r.u32()? }))?;
        let entity_meshes = r.list(|r| r.list(|r| r.u32()))?;
        let mut liquid_up = Vec::new();
        for _ in -180..=180 {
            liquid_up.push(r.f32s::<8>()?);
        }
        let liquid_side = r.f32s::<8>()?;
        if r.at != bytes.len() {
            return Err("The baked pack has trailing bytes".into());
        }
        let opt_ok = |idx: u32, len: usize| idx == NONE || (idx as usize) < len;
        if (air as usize) >= states.len()
            || !opt_ok(water_selection, selections.len())
            || !opt_ok(water_tint, tints.len())
            || states.iter().any(|s| !opt_ok(s.tint, tints.len()) || !opt_ok(s.selection, selections.len()))
            || elements.iter().any(|e| !opt_ok(e.matrix, matrices.len()))
            || meshes.iter().any(|m| m.elements.iter().any(|&e| (e as usize) >= elements.len()))
            || variants.iter().any(|v| match *v {
                Variant::Empty | Variant::Liquid { .. } => false,
                Variant::Model { mesh, transformed, matrix, directions: dir } => {
                    (mesh as usize) >= meshes.len()
                        || (transformed && ((matrix as usize) >= matrices.len() || (dir as usize) >= directions.len()))
                        || (!transformed && (!opt_ok(matrix, matrices.len()) || !opt_ok(dir, directions.len())))
                }
                Variant::Entity { mesh, .. } => (mesh as usize) >= entity_meshes.len(),
            })
            || sets.iter().any(|s| s.variants.iter().any(|&(_, v)| (v as usize) >= variants.len()))
            || selections.iter().any(|s| s.sets.iter().any(|&i| (i as usize) >= sets.len()))
            || entity_quads.iter().any(|q| (q.shape as usize) >= entity_shapes.len() || !opt_ok(q.tint, tints.len()))
            || entity_meshes.iter().any(|em| em.iter().any(|&q| (q as usize) >= entity_quads.len()))
            || blocks.iter().any(|b| {
                let mut total: usize = 1;
                for p in &b.properties {
                    if p.values.is_empty() || (p.default as usize) >= p.values.len() {
                        return true;
                    }
                    let Some(next) = total.checked_mul(p.values.len()) else {
                        return true;
                    };
                    total = next;
                }
                (b.first as usize).checked_add(total).is_none_or(|end| end > states.len())
            })
        {
            return Err("The baked pack has an out-of-range index".into());
        }
        let mut by_id: Vec<u32> = (0..blocks.len() as u32).collect();
        by_id.sort_by(|&a, &b| blocks[a as usize].id.cmp(&blocks[b as usize].id));
        Ok(Pack {
            blocks,
            by_id,
            states,
            cull_of,
            render_of,
            renders,
            fluid_groups,
            water_overlay,
            face_sets,
            shapes,
            occludes,
            culls,
            cull_shapes,
            hides,
            skip_rows,
            skip_masks,
            air,
            water_selection,
            water_tint,
            water_blends,
            tints,
            matrices,
            directions,
            elements,
            meshes,
            variants,
            sets,
            selections,
            entity_shapes,
            entity_quads,
            entity_meshes,
            liquid_up,
            liquid_side,
        })
    }

    pub fn render(&self, state: u32) -> &Render {
        &self.renders[self.render_of[state as usize] as usize]
    }

    // BlockState.skipRendering: whether a state of row class `row` hides
    // its face toward a neighbour of column class `column` in `direction`
    // (0 down, 1 up, 2 north, 3 south, 4 west, 5 east).
    #[inline(always)]
    pub fn skips(&self, row: u16, column: u16, direction: usize) -> bool {
        let row = &self.skip_rows[row as usize];
        let at = column.wrapping_sub(row.first);
        at < row.len && self.skip_masks[(row.start + at as u32) as usize] >> direction & 1 == 1
    }

    // Block.shouldRenderFace: whether state `own` hides its face toward its
    // neighbour `other` in `direction`, by the face shapes the two turn to
    // each other or skipRendering.
    #[inline(always)]
    pub fn hides(&self, own: u32, other: u32, direction: usize) -> bool {
        let own = &self.culls[self.cull_of[own as usize] as usize];
        let other = &self.culls[self.cull_of[other as usize] as usize];
        self.hides[own.shapes[direction] as usize * self.cull_shapes + other.shapes[direction ^ 1] as usize]
            || self.skips(own.row, other.column, direction)
    }

    // A state's name as the block table writes it, "id[name=value,...]",
    // every property in the block's order.
    pub fn name(&self, state: u32) -> String {
        let at = self.blocks.partition_point(|block| block.first <= state) - 1;
        let block = &self.blocks[at];
        if block.properties.is_empty() {
            return block.id.clone();
        }
        let mut index = (state - block.first) as usize;
        let mut values = vec![""; block.properties.len()];
        for (p, property) in block.properties.iter().enumerate().rev() {
            values[p] = &property.values[index % property.values.len()];
            index /= property.values.len();
        }
        let pairs: Vec<String> = block.properties.iter().zip(values).map(|(property, value)| format!("{}={value}", property.name)).collect();
        format!("{}[{}]", block.id, pairs.join(","))
    }

    // The state of a name as Minecraft writes it, "id[name=value,...]",
    // every property it leaves out at the block's default.
    pub fn named(&self, name: &str) -> Result<u32, String> {
        let Some(open) = name.find('[') else {
            return self.state(name, &[]);
        };
        let inner = name[open + 1..].strip_suffix(']').ok_or_else(|| format!("Not a block state: {name}"))?;
        let mut properties = Vec::new();
        for pair in inner.split(',').filter(|pair| !pair.is_empty()) {
            let (key, value) = pair.split_once('=').ok_or_else(|| format!("Not a block state: {name}"))?;
            properties.push((key.to_string(), value.to_string()));
        }
        self.state(&name[..open], &properties)
    }

    // The state a blueprint palette entry names, every property it leaves
    // out at the block's default (McbenchBlueMapReference.BlueprintWorld.read).
    pub fn state(&self, id: &str, properties: &[(String, String)]) -> Result<u32, String> {
        let found = self.by_id.binary_search_by(|&b| self.blocks[b as usize].id.as_str().cmp(id));
        let block = &self.blocks[*self.by_id.get(found.map_err(|_| format!("Unknown block {id}"))?).unwrap() as usize];
        let mut chosen: Vec<usize> = block.properties.iter().map(|p| p.default as usize).collect();
        for (name, value) in properties {
            let unknown = || format!("Unknown block state {id}[{name}={value}]");
            let p = block.properties.iter().position(|p| &p.name == name).ok_or_else(unknown)?;
            chosen[p] = block.properties[p].values.iter().position(|v| v == value).ok_or_else(unknown)?;
        }
        let mut index = 0usize;
        for (p, property) in block.properties.iter().enumerate() {
            index = index * property.values.len() + chosen[p];
        }
        Ok(block.first + index as u32)
    }
}
