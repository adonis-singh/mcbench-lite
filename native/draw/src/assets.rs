// What the helper draws with besides a blueprint, all of it the app's own
// bake of Minecraft's data (PROTOCOL.md, hello): the mesher's pack
// (McbenchBake.java), its texture names (BlueMap's textures.json), see_build's
// block atlas (misode/mcmeta's atlas.png and atlas_map.json), the block table
// (McbenchBlockTable.java), the render layers (McbenchClient.java), and the
// entity capture (McbenchEntities.java) whose atlas is made here from the
// client jar's textures, read raw.

use mcbench_renderer::pack::Pack;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Deserialize, serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Paths {
    pub pack: PathBuf,
    pub textures: PathBuf,
    pub atlas: PathBuf,
    pub atlas_map: PathBuf,
    pub block_table: PathBuf,
    pub render_layers: PathBuf,
    pub entities: PathBuf,
    pub client_jar: PathBuf,
    // `night.json`, Minecraft's night for the live view (live/night.rs);
    // the helper, which draws see_build's day alone, takes none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub night: Option<PathBuf>,
    // Linux: the software floor's driver library shipped beside the helper.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub software_vulkan: Option<PathBuf>,
}

impl Paths {
    // The files of a data folder of today's bake: its one bake, its one
    // block table, its assets. For tools and tests; the server names the
    // files itself.
    pub fn of_data(data: &Path) -> Result<Paths, String> {
        let bluemap = data.join("minecraft-live/bluemap");
        let bake = only(&bluemap, |name| {
            name.len() == 16 && name.chars().all(|c| c.is_ascii_hexdigit())
        })?;
        let paper = data.join("minecraft-live/paper");
        let table = only(&paper, |name| {
            name.starts_with("block-table-") && name.ends_with(".tsv")
        })?;
        let jar = only(&bluemap.join("data"), |name| {
            name.starts_with("minecraft-client-") && name.ends_with(".jar")
        })?;
        Ok(Paths {
            pack: bake.join("web/mcbench-pack.bin"),
            textures: bake.join("web/maps/live/textures.json"),
            atlas: data.join("assets/1.21.10/atlas.png"),
            atlas_map: data.join("assets/1.21.10/atlas_map.json"),
            block_table: table,
            render_layers: bake.join("render-layers.tsv"),
            entities: bake.join("web/mcbench-entities.json"),
            client_jar: jar,
            // A data folder of today's bake has no night; one a test or
            // tool put beside it is read.
            night: Some(data.join("night.json")).filter(|p| p.is_file()),
            software_vulkan: None,
        })
    }
}

fn only(folder: &Path, wanted: impl Fn(&str) -> bool) -> Result<PathBuf, String> {
    let found: Vec<PathBuf> = std::fs::read_dir(folder)
        .map_err(|e| format!("{}: {e}", folder.display()))?
        .filter_map(|entry| entry.ok())
        .filter(|entry| wanted(&entry.file_name().to_string_lossy()))
        .map(|entry| entry.path())
        .collect();
    match found.as_slice() {
        [one] => Ok(one.clone()),
        _ => Err(format!(
            "{} holds {} matching entries, not one",
            folder.display(),
            found.len()
        )),
    }
}

pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

// A texture atlas on the GPU's terms: a square of a power of two (so a
// texel's edge is exact in 16-bit texture coordinates), its mip levels,
// each texture's box in texels, and the half-texel the shader clamps
// sampling inside a box by, per axis, in the square's coordinates (the
// page's `pixelSize`, kept as the page computes it over its own image).
// Precomputed face of a unit-grid cube block for direct-to-UnitQuad meshing
// (bypasses Tile float round-trip, matrix transform, normal_of, and tint_map
// hash lookups for 99.7%+ of blocks).
#[derive(Clone, Copy, Debug)]
pub struct FastFace {
    pub dir: u8,
    pub cull_dir: u8,
    pub opaque_mip: u8,
    pub w0_const: u32,
    pub w1_const: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct FastCube {
    pub start: u32,
    pub len: u16,
}

pub struct Atlas {
    pub side: u32,
    pub levels: Vec<Vec<u8>>,
    pub boxes: HashMap<String, [u32; 4]>,
    pub pixel: [f32; 2],
    // Mip levels are blended linearly (the block atlas) or not used.
    pub mipmapped: bool,
    // Precomputed per-material lookup tables for compact UnitQuad rendering
    // (populated by Assets::load for the block atlas before levels are freed).
    pub material_boxes: Vec<Option<[u32; 4]>>,
    pub material_rects: Vec<[f32; 4]>,
    pub material_opaque: Vec<bool>,
    // Lowest mip level where all texels in [lvl..levels.len()] have alpha == 255
    // (0 = always opaque solid; 2 = opaque from mip 2 onward like leaves; 255 = never).
    pub material_opaque_mip: Vec<u8>,
    // Per block state: true iff the state renders as a non-offset, non-blended
    // full unit cube whose 6 faces all have material_opaque_mip <= 2.
    pub state_mip2_opaque: Vec<bool>,
    // Per block state: direct-to-UnitQuad face slice into `fast_faces`, when
    // every face of the state packs cleanly as an unblended UnitQuad.
    pub fast_cubes: Vec<Option<FastCube>>,
    pub fast_faces: Vec<FastFace>,
    // Deduplicated RGB tints (index 0 is always [1.0, 1.0, 1.0, 1.0]).
    pub tints: Vec<[f32; 4]>,
    pub tint_map: HashMap<[u32; 3], u16>,
}

// see_build's block atlas as the GPU samples it: the image on a square of
// the next power of two, four alpha-aware mip levels (`halve`), and each
// texture's box.
pub fn block_atlas(png: &[u8], map: &[u8]) -> Result<Atlas, String> {
    let image = image::load_from_memory(png)
        .map_err(|e| format!("atlas.png: {e}"))?
        .to_rgba8();
    let side = image.width().max(image.height()).next_power_of_two();
    let mut base = vec![0u8; (side * side * 4) as usize];
    blit(
        &mut base,
        side,
        image.as_raw(),
        image.width(),
        image.height(),
        0,
        0,
    );
    let mut levels = vec![base];
    let mut width = side;
    for _ in 0..4 {
        let next = halve(levels.last().unwrap(), width);
        width /= 2;
        levels.push(next);
    }
    let map: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(map).map_err(|e| format!("atlas_map.json: {e}"))?;
    let mut boxes = HashMap::new();
    for (id, value) in map {
        let v: Vec<u32> = value
            .as_array()
            .ok_or("atlas_map.json has an entry that is not a list")?
            .iter()
            .map(|n| {
                n.as_u64()
                    .map(|n| n as u32)
                    .ok_or("atlas_map.json has a box that is not whole numbers")
            })
            .collect::<Result<_, _>>()?;
        let [u, v0, du, dv] = v[..] else {
            return Err(format!("atlas_map.json's box for {id} is not four numbers"));
        };
        // Animated textures are vertical strips: the first square frame.
        let dv = if du != dv && id.starts_with("block/") {
            du
        } else {
            dv
        };
        let key = if id.contains(':') {
            id
        } else {
            format!("minecraft:{id}")
        };
        boxes.insert(key, [u, v0, u + du, v0 + dv]);
    }
    Ok(Atlas {
        side,
        levels,
        boxes,
        pixel: [1.0 / side as f32; 2],
        mipmapped: true,
        material_boxes: Vec::new(),
        material_rects: vec![[0.0; 4]],
        material_opaque: Vec::new(),
        material_opaque_mip: Vec::new(),
        state_mip2_opaque: Vec::new(),
        fast_cubes: Vec::new(),
        fast_faces: Vec::new(),
        tints: vec![[1.0; 4]],
        tint_map: HashMap::new(),
    })
}

fn blit(dst: &mut [u8], side: u32, src: &[u8], width: u32, height: u32, x: u32, y: u32) {
    for row in 0..height {
        let from = (row * width * 4) as usize;
        let to = (((y + row) * side + x) * 4) as usize;
        dst[to..to + (width * 4) as usize].copy_from_slice(&src[from..from + (width * 4) as usize]);
    }
}

// A mip level from the one above, each pixel from its four: where two or
// more are mostly opaque (alpha at least 128), their colour weighted by
// alpha and their mean alpha; otherwise the plain mean colour of those not
// clear, alpha 0. Rounded as a Uint8ClampedArray rounds (to nearest, ties
// to even).
fn halve(src: &[u8], width: u32) -> Vec<u8> {
    let w = (width / 2) as usize;
    let sw = width as usize;
    let mut out = vec![0u8; w * w * 4];
    let clamp = |v: f64| -> u8 { v.clamp(0.0, 255.0).round_ties_even() as u8 };
    for y in 0..w {
        for x in 0..w {
            let i00 = ((y * 2) * sw + x * 2) * 4;
            let (mut r, mut g, mut b, mut a_sum, mut solid) = (0f64, 0f64, 0f64, 0f64, 0u32);
            let (mut fr, mut fg, mut fb, mut seen) = (0f64, 0f64, 0f64, 0u32);
            for i in [i00, i00 + 4, i00 + sw * 4, i00 + sw * 4 + 4] {
                let a = src[i + 3] as f64;
                if a >= 128.0 {
                    solid += 1;
                    r += src[i] as f64 * a;
                    g += src[i + 1] as f64 * a;
                    b += src[i + 2] as f64 * a;
                    a_sum += a;
                }
                if a > 0.0 {
                    fr += src[i] as f64;
                    fg += src[i + 1] as f64;
                    fb += src[i + 2] as f64;
                    seen += 1;
                }
            }
            let o = (y * w + x) * 4;
            if solid >= 2 {
                out[o] = clamp(r / a_sum);
                out[o + 1] = clamp(g / a_sum);
                out[o + 2] = clamp(b / a_sum);
                out[o + 3] = clamp(a_sum / solid as f64);
            } else if seen > 0 {
                out[o] = clamp(fr / seen as f64);
                out[o + 1] = clamp(fg / seen as f64);
                out[o + 2] = clamp(fb / seen as f64);
            }
        }
    }
    out
}

// The entity capture's atlas: each texture the capture names at its box
// (McbenchEntityAssets.atlas packed them, `rects`), its pixels read from the
// client jar as stored. Today's bake writes the atlas through Java's ImageIO,
// which reads a grey PNG with transparency as linear light and writes it
// brightened (a stored 104 becomes 171); Minecraft reads the stored values,
// and so does this. An animated texture is its first square frame, as the
// bake takes it.
pub fn entity_atlas(json: &serde_json::Value, jar: &Path) -> Result<Atlas, String> {
    let atlas = &json["atlas"];
    let width = atlas["width"]
        .as_u64()
        .ok_or("The entity capture's atlas has no width")? as u32;
    let height = atlas["height"]
        .as_u64()
        .ok_or("The entity capture's atlas has no height")? as u32;
    let rects = atlas["rects"]
        .as_object()
        .ok_or("The entity capture's atlas has no rects")?;
    let side = width.max(height).next_power_of_two();
    let mut pixels = vec![0u8; (side * side * 4) as usize];
    // The jar read whole (one read instead of thousands of small ones),
    // each texture's PNG and animation file taken from it, then decoded in
    // parallel.
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(read(jar)?))
        .map_err(|e| format!("{}: {e}", jar.display()))?;
    let mut wanted = Vec::new();
    for (name, rect) in rects {
        let r: Vec<u32> = rect
            .as_array()
            .ok_or("An entity atlas rect is not a list")?
            .iter()
            .map(|v| v.as_u64().unwrap_or(u64::MAX) as u32)
            .collect();
        let [x, y, w, h] = r[..] else {
            return Err(format!(
                "The entity atlas rect of {name} is not four numbers"
            ));
        };
        if x + w > width || y + h > height {
            return Err(format!(
                "The entity atlas rect of {name} lies outside the atlas"
            ));
        }
        let (space, path) = name
            .split_once(':')
            .ok_or_else(|| format!("The entity texture {name} has no namespace"))?;
        let entry = format!("assets/{space}/textures/{path}.png");
        let mut bytes = Vec::new();
        zip.by_name(&entry)
            .map_err(|e| format!("{entry} in the client jar: {e}"))?
            .read_to_end(&mut bytes)
            .map_err(|e| format!("{entry}: {e}"))?;
        let animated = match zip.by_name(&format!("{entry}.mcmeta")) {
            Ok(mut meta) => {
                let mut text = String::new();
                meta.read_to_string(&mut text)
                    .map_err(|e| format!("{entry}.mcmeta: {e}"))?;
                serde_json::from_str::<serde_json::Value>(&text)
                    .map_err(|e| format!("{entry}.mcmeta: {e}"))?
                    .get("animation")
                    .is_some()
            }
            Err(zip::result::ZipError::FileNotFound) => false,
            Err(e) => return Err(format!("{entry}.mcmeta: {e}")),
        };
        wanted.push((name.clone(), entry, bytes, animated, [x, y, w, h]));
    }
    use rayon::prelude::*;
    let decoded: Vec<(String, image::RgbaImage, [u32; 4])> = wanted
        .into_par_iter()
        .map(|(name, entry, bytes, animated, [x, y, w, h])| {
            let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
                .map_err(|e| format!("{entry}: {e}"))?
                .to_rgba8();
            let frame_height = if animated {
                image.width()
            } else {
                image.height()
            };
            if image.width() != w || frame_height != h {
                return Err(format!(
                    "{entry} is {}x{frame_height}; the entity capture placed it as {w}x{h}",
                    image.width()
                ));
            }
            Ok((name, image, [x, y, w, h]))
        })
        .collect::<Result<_, String>>()?;
    let mut boxes = HashMap::new();
    for (name, image, [x, y, w, h]) in decoded {
        blit(
            &mut pixels,
            side,
            &image.as_raw()[..(w * h * 4) as usize],
            w,
            h,
            x,
            y,
        );
        boxes.insert(name, [x, y, x + w, y + h]);
    }
    let longest = width.max(height) as f32;
    let s = side as f32;
    Ok(Atlas {
        side,
        levels: vec![pixels],
        boxes,
        pixel: [width as f32 / (longest * s), height as f32 / (longest * s)],
        mipmapped: false,
        material_boxes: Vec::new(),
        material_rects: vec![[0.0; 4]],
        material_opaque: Vec::new(),
        material_opaque_mip: Vec::new(),
        state_mip2_opaque: Vec::new(),
        fast_cubes: Vec::new(),
        fast_faces: Vec::new(),
        tints: vec![[1.0; 4]],
        tint_map: HashMap::new(),
    })
}

// By the pack's material index, the texture's resource path (BlueMap's
// textures.json).
pub fn material_names(bytes: &[u8]) -> Result<Vec<String>, String> {
    let list: Vec<serde_json::Value> =
        serde_json::from_slice(bytes).map_err(|e| format!("textures.json: {e}"))?;
    list.iter()
        .map(|t| {
            t["resourcePath"]
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| "textures.json has an entry without a resourcePath".to_string())
        })
        .collect()
}

// What see_build's page knows of each pack state from the block table and
// render layers: whether its six faces are full (fullFaces 63), whether its
// model and its fluid are drawn blended.
#[derive(Clone, Copy, Default, Debug)]
pub struct Facts {
    pub full: bool,
    pub model_blended: bool,
    pub fluid_blended: bool,
}

pub fn facts(table: &str, layers: &str, pack: &Pack) -> Result<Vec<Facts>, String> {
    // The table's last three lines are its pair tables (block-states.js).
    let mut lines: Vec<&str> = table.lines().filter(|l| !l.is_empty()).collect();
    if lines.len() < 3 {
        return Err("The block table is too short".into());
    }
    lines.truncate(lines.len() - 3);
    let states: Vec<Vec<&str>> = lines
        .iter()
        .filter(|l| !l.starts_with("default\t"))
        .map(|l| l.split('\t').collect::<Vec<_>>())
        .collect();
    let mut blended = Vec::new();
    let mut layer_lines = Vec::new();
    for line in layers.lines().filter(|l| !l.is_empty()) {
        if let Some(rest) = line.strip_prefix("layer\t") {
            blended.push(rest.split('\t').nth(1) == Some("1"));
        } else {
            layer_lines.push(line.split('\t').collect::<Vec<_>>());
        }
    }
    if layer_lines.len() != states.len() {
        return Err(format!(
            "The render layers have {} states, the block table {}",
            layer_lines.len(),
            states.len()
        ));
    }
    let mut out = vec![Facts::default(); pack.states.len()];
    let layer = |text: &str| -> Result<bool, String> {
        blended
            .get(
                text.parse::<usize>()
                    .map_err(|e| format!("render layer {text}: {e}"))?,
            )
            .copied()
            .ok_or_else(|| format!("No render layer {text}"))
    };
    for (fields, line) in states.iter().zip(&layer_lines) {
        if fields.len() < 4 || line.len() < 3 {
            return Err(format!(
                "A block table or render layer line is short: {}",
                fields[0]
            ));
        }
        if fields[0] != line[0] {
            return Err(format!(
                "The render layers name {} where the block table names {}",
                line[0], fields[0]
            ));
        }
        let state = pack.named(fields[0])?;
        out[state as usize] = Facts {
            full: fields[3] == "63",
            model_blended: layer(line[1])?,
            fluid_blended: layer(line[2])?,
        };
    }
    Ok(out)
}

// Everything hello loads, ready to draw with. The entity capture and its
// atlas are loaded with the first world that holds an entity (as the page
// loads them, prepareEntities): most worlds hold none.
pub struct Assets {
    pub pack: Pack,
    pub names: Vec<String>,
    pub facts: Vec<Facts>,
    pub atlas: Atlas,
    pub paths: Paths,
    pub level: Level,
    entity: std::sync::OnceLock<EntityAssets>,
}

// The overworld's height (its dimension type in the client's own data:
// data/minecraft/dimension_type/overworld.json): what Minecraft's octree of
// sections is laid over (store.rs, Translucent::ordered).
#[derive(Clone, Copy, Debug)]
pub struct Level {
    pub min_y: i32,
    pub height: i32,
}

pub fn overworld(jar: &Path) -> Result<Level, String> {
    let file = std::fs::File::open(jar).map_err(|e| format!("{}: {e}", jar.display()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("{}: {e}", jar.display()))?;
    const NAME: &str = "data/minecraft/dimension_type/overworld.json";
    let mut text = String::new();
    std::io::Read::read_to_string(
        &mut zip
            .by_name(NAME)
            .map_err(|e| format!("{}: {NAME}: {e}", jar.display()))?,
        &mut text,
    )
    .map_err(|e| format!("{}: {NAME}: {e}", jar.display()))?;
    let json: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: {NAME}: {e}", jar.display()))?;
    let field = |k: &str| {
        json[k]
            .as_i64()
            .map(|v| v as i32)
            .ok_or(format!("{}: {NAME} has no {k}", jar.display()))
    };
    Ok(Level {
        min_y: field("min_y")?,
        height: field("height")?,
    })
}

pub struct EntityAssets {
    pub capture: crate::entities::Capture,
    pub atlas: Atlas,
}

impl Assets {
    pub fn load(paths: &Paths) -> Result<Assets, String> {
        let pack = Pack::read(&read(&paths.pack)?)
            .map_err(|e| format!("{}: {e}", paths.pack.display()))?;
        let names = material_names(&read(&paths.textures)?)?;
        let table = String::from_utf8(read(&paths.block_table)?)
            .map_err(|_| "The block table is not UTF-8".to_string())?;
        let layers = String::from_utf8(read(&paths.render_layers)?)
            .map_err(|_| "The render layers are not UTF-8".to_string())?;
        let facts = facts(&table, &layers, &pack)?;
        let mut atlas = block_atlas(&read(&paths.atlas)?, &read(&paths.atlas_map)?)?;
        populate_unit_tables(&mut atlas, &names, &pack, &facts);
        let level = overworld(&paths.client_jar)?;
        Ok(Assets {
            pack,
            names,
            facts,
            atlas,
            paths: paths.clone(),
            level,
            entity: std::sync::OnceLock::new(),
        })
    }

    // Whether a world with entities has loaded the capture.
    pub fn entity_loaded(&self) -> bool {
        self.entity.get().is_some()
    }

    // The entity assets, if something has loaded them.
    pub fn entity_assets(&self) -> Option<&EntityAssets> {
        self.entity.get()
    }

    pub fn entity(&self) -> Result<&EntityAssets, String> {
        if let Some(e) = self.entity.get() {
            return Ok(e);
        }
        let json: serde_json::Value = serde_json::from_slice(&read(&self.paths.entities)?)
            .map_err(|e| format!("{}: {e}", self.paths.entities.display()))?;
        let atlas = entity_atlas(&json, &self.paths.client_jar)?;
        let capture = crate::entities::Capture::new(json)?;
        let _ = self.entity.set(EntityAssets { capture, atlas });
        Ok(self.entity.get().expect("just set"))
    }
}

fn populate_unit_tables(atlas: &mut Atlas, names: &[String], pack: &Pack, facts: &[Facts]) {
    let side_f = atlas.side as f32;
    let mut box_opaque_mip: HashMap<[u32; 4], u8> = HashMap::new();
    atlas.material_boxes = Vec::with_capacity(names.len());
    atlas.material_rects = Vec::with_capacity(names.len().max(1));
    atlas.material_opaque = Vec::with_capacity(names.len());
    atlas.material_opaque_mip = Vec::with_capacity(names.len());
    for name in names {
        let b = atlas.boxes.get(name).copied();
        atlas.material_boxes.push(b);
        if let Some(b) = b {
            atlas.material_rects.push([
                b[0] as f32 / side_f,
                b[1] as f32 / side_f,
                b[2] as f32 / side_f,
                b[3] as f32 / side_f,
            ]);
            let mip = *box_opaque_mip.entry(b).or_insert_with(|| {
                let mut first_opaque: Option<u8> = None;
                for (lvl, data) in atlas.levels.iter().enumerate() {
                    let s = (atlas.side >> lvl) as usize;
                    let x0 = (b[0] >> lvl) as usize;
                    let y0 = (b[1] >> lvl) as usize;
                    let x1 = ((b[2] >> lvl) as usize).max(x0 + 1).min(s);
                    let y1 = ((b[3] >> lvl) as usize).max(y0 + 1).min(s);
                    let mut all_opaque = true;
                    'check: for y in y0..y1 {
                        let row = y * s;
                        for x in x0..x1 {
                            if data[(row + x) * 4 + 3] < 255 {
                                all_opaque = false;
                                break 'check;
                            }
                        }
                    }
                    if all_opaque {
                        if first_opaque.is_none() {
                            first_opaque = Some(lvl as u8);
                        }
                    } else {
                        first_opaque = None;
                    }
                }
                first_opaque.unwrap_or(255)
            });
            atlas.material_opaque_mip.push(mip);
            atlas.material_opaque.push(mip == 0);
        } else {
            atlas.material_rects.push([0.0; 4]);
            atlas.material_opaque_mip.push(255);
            atlas.material_opaque.push(false);
        }
    }
    if atlas.material_rects.is_empty() {
        atlas.material_rects.push([0.0; 4]);
    }

    // Identify block states that render as a full [0..1]^3 cube whose 6 faces
    // are all 100% opaque from mip level 2 onward (solid blocks and all leaves).
    let apply_mat = |p: [f32; 3], m: &[f32; 12]| -> [f32; 3] {
        [
            m[0] * p[0] + m[1] * p[1] + m[2] * p[2] + m[3],
            m[4] * p[0] + m[5] * p[1] + m[6] * p[2] + m[7],
            m[8] * p[0] + m[9] * p[1] + m[10] * p[2] + m[11],
        ]
    };
    let mut state_mip2_opaque = vec![false; pack.states.len()];
    for (s, st) in pack.states.iter().enumerate() {
        if st.has(mcbench_renderer::pack::AIR)
            || facts[s].model_blended
            || facts[s].fluid_blended
            || st.selection == mcbench_renderer::pack::NONE
        {
            continue;
        }
        if pack.renders[pack.render_of[s] as usize].offset != 0 {
            continue;
        }
        let sel = &pack.selections[st.selection as usize];
        if sel.multipart || sel.sets.len() != 1 {
            continue;
        }
        let set = &pack.sets[sel.sets[0] as usize];
        if set.variants.is_empty() {
            continue;
        }
        let all_variants_ok = set.variants.iter().all(|&(_, vi)| {
            let mcbench_renderer::pack::Variant::Model {
                mesh,
                transformed,
                matrix: vmat,
                ..
            } = pack.variants[vi as usize]
            else {
                return false;
            };
            let mesh = &pack.meshes[mesh as usize];
            mesh.elements.iter().any(|&ei| {
                let elem = &pack.elements[ei as usize];
                let emat = &pack.matrices[elem.matrix as usize];
                let (mut mn, mut mx) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
                for ci in 0..8 {
                    let mut p = [
                        if ci & 1 == 0 { elem.from[0] } else { elem.to[0] },
                        if ci & 2 == 0 { elem.from[1] } else { elem.to[1] },
                        if ci & 4 == 0 { elem.from[2] } else { elem.to[2] },
                    ];
                    p = apply_mat(p, emat);
                    if transformed {
                        p = apply_mat(p, &pack.matrices[vmat as usize]);
                    }
                    for k in 0..3 {
                        mn[k] = mn[k].min(p[k]);
                        mx[k] = mx[k].max(p[k]);
                    }
                }
                let unit_cube = (0..3).all(|k| mn[k].abs() < 1e-4 && (mx[k] - 1.0).abs() < 1e-4);
                if !unit_cube {
                    return false;
                }
                let mut mask = 0u8;
                for face in &elem.faces {
                    if face.texture >= 0
                        && atlas
                            .material_opaque_mip
                            .get(face.texture as usize)
                            .copied()
                            .unwrap_or(255)
                            <= 2
                    {
                        mask |= 1u8 << face.direction;
                    }
                }
                mask == 0x3f
            })
        });
        state_mip2_opaque[s] = all_variants_ok;
    }
    atlas.state_mip2_opaque = state_mip2_opaque;

    let mut tints = vec![[1.0f32; 4]];
    let mut tint_map: HashMap<[u32; 3], u16> = HashMap::new();
    tint_map.insert([1.0f32.to_bits(); 3], 0);
    for &t in &pack.tints {
        let key = [t[0].to_bits(), t[1].to_bits(), t[2].to_bits()];
        if !tint_map.contains_key(&key) && tints.len() < 8192 {
            let id = tints.len() as u16;
            tints.push([t[0], t[1], t[2], 1.0]);
            tint_map.insert(key, id);
        }
    }
    atlas.tints = tints;
    atlas.tint_map = tint_map;

    // Precompute direct-to-UnitQuad face descriptors for every deterministic
    // non-blended, non-fluid, non-offset block state whose faces all pack
    // cleanly as UnitQuads (stone, wood, leaves, redstone lamps, grass, etc.).
    const CORNERS: [[usize; 4]; 6] = [
        [0, 2, 3, 1],
        [5, 7, 6, 4],
        [2, 0, 4, 6],
        [1, 3, 7, 5],
        [0, 1, 5, 4],
        [3, 2, 6, 7],
    ];
    const DIRECTIONS: [[i32; 3]; 6] = [
        [0, -1, 0],
        [0, 1, 0],
        [0, 0, -1],
        [0, 0, 1],
        [-1, 0, 0],
        [1, 0, 0],
    ];
    let mut dir_of = [255u8; 27];
    for (d, &[dx, dy, dz]) in DIRECTIONS.iter().enumerate() {
        dir_of[((dx + 1) * 9 + (dy + 1) * 3 + dz + 1) as usize] = d as u8;
    }
    let mut fast_cubes: Vec<Option<FastCube>> = vec![None; pack.states.len()];
    let mut fast_faces: Vec<FastFace> = Vec::with_capacity(pack.states.len() * 2);
    let mut tmp_faces: Vec<FastFace> = Vec::with_capacity(16);
    for (s, st) in pack.states.iter().enumerate() {
        if st.has(mcbench_renderer::pack::AIR)
            || facts[s].model_blended
            || st.selection == mcbench_renderer::pack::NONE
        {
            continue;
        }
        let render = pack.render(s as u32);
        if render.fluid != 0 || render.offset != 0 {
            continue;
        }
        let sel = &pack.selections[st.selection as usize];
        if sel.sets.is_empty() {
            continue;
        }
        tmp_faces.clear();
        let mut ok = true;
        'sets: for &set_idx in &sel.sets {
            let set = &pack.sets[set_idx as usize];
            if set.variants.len() != 1 {
                ok = false;
                break 'sets;
            }
            let vi = set.variants[0].1;
            match pack.variants[vi as usize] {
                mcbench_renderer::pack::Variant::Empty => {}
                mcbench_renderer::pack::Variant::Model {
                    mesh,
                    transformed,
                    matrix: vmat,
                    directions,
                } => {
                    let mesh = &pack.meshes[mesh as usize];
                    let table = &pack.directions[directions as usize];
                    for &ei in &mesh.elements {
                        let elem = &pack.elements[ei as usize];
                        let emat = &pack.matrices[elem.matrix as usize];
                        let (lo, hi) = (elem.from, elem.to);
                        let raw_corners = [
                            [lo[0], lo[1], lo[2]],
                            [lo[0], lo[1], hi[2]],
                            [hi[0], lo[1], lo[2]],
                            [hi[0], lo[1], hi[2]],
                            [lo[0], hi[1], lo[2]],
                            [lo[0], hi[1], hi[2]],
                            [hi[0], hi[1], lo[2]],
                            [hi[0], hi[1], hi[2]],
                        ];
                        let mut xformed = [[0.0f32; 3]; 8];
                        for i in 0..8 {
                            let mut p = apply_mat(raw_corners[i], emat);
                            if transformed {
                                p = apply_mat(p, &pack.matrices[vmat as usize]);
                            }
                            xformed[i] = p;
                        }
                        for face in &elem.faces {
                            if face.texture < 0 {
                                ok = false;
                                break 'sets;
                            }
                            let tex = face.texture as u32;
                            if atlas
                                .material_boxes
                                .get(tex as usize)
                                .copied()
                                .flatten()
                                .is_none()
                            {
                                ok = false;
                                break 'sets;
                            }
                            let opaque_mip = atlas
                                .material_opaque_mip
                                .get(tex as usize)
                                .copied()
                                .unwrap_or(255);
                            if opaque_mip > 2 {
                                ok = false;
                                break 'sets;
                            }
                            let color = if face.tinted {
                                pack.tints[st.tint as usize]
                            } else {
                                [1.0, 1.0, 1.0]
                            };
                            let tint_key =
                                [color[0].to_bits(), color[1].to_bits(), color[2].to_bits()];
                            let Some(&tint_id) = atlas.tint_map.get(&tint_key) else {
                                ok = false;
                                break 'sets;
                            };
                            let c = CORNERS[face.direction as usize].map(|ci| xformed[ci]);
                            let raw_uv = [
                                [face.uv[0], face.uv[1]],
                                [face.uv[2], face.uv[3]],
                                [face.uv[4], face.uv[5]],
                                [face.uv[6], face.uv[7]],
                            ];
                            let normal = crate::scene::normal_of(&c);
                            let Some((dir, uq, _)) = crate::scene::try_pack_unit_quad(
                                &c,
                                &raw_uv,
                                normal,
                                [0.0; 4],
                                [[0.0; 2]; 4],
                                [0, 0, 0],
                                tex,
                                tint_id,
                            ) else {
                                ok = false;
                                break 'sets;
                            };
                            let cull_dir = if face.cullface == 255 {
                                255u8
                            } else {
                                let d = DIRECTIONS[face.cullface as usize];
                                let e = table[((d[0] + 1) * 9 + (d[1] + 1) * 3 + d[2] + 1) as usize];
                                let cd = dir_of[((e[0] as i32 + 1) * 9
                                    + (e[1] as i32 + 1) * 3
                                    + (e[2] as i32 + 1))
                                    as usize];
                                if cd >= 6 {
                                    ok = false;
                                    break 'sets;
                                }
                                cd
                            };
                            tmp_faces.push(FastFace {
                                dir,
                                cull_dir,
                                opaque_mip,
                                w0_const: uq.w0 & !0xfff,
                                w1_const: uq.w1,
                            });
                        }
                    }
                }
                _ => {
                    ok = false;
                    break 'sets;
                }
            }
        }
        if ok && !tmp_faces.is_empty() && tmp_faces.len() <= u16::MAX as usize {
            let start = fast_faces.len() as u32;
            let len = tmp_faces.len() as u16;
            fast_faces.extend_from_slice(&tmp_faces);
            fast_cubes[s] = Some(FastCube { start, len });
        }
    }
    atlas.fast_cubes = fast_cubes;
    atlas.fast_faces = fast_faces;
}
