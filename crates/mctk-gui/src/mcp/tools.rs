//! The AI server's tools on one open world: reading blocks and entities, changing them through
//! the World Explorer's own edit layer (so each call is one step to undo, written on save), and
//! reading and changing NBT through the NBT Editor's own documents.
//!
//! The same code runs headless and inside the running app.

use std::collections::{BTreeMap, HashMap};

use mctk_java::BlockState;
use mctk_nbt::{Compound, List, NamedTag, Tag, TagType};
use serde_json::{Map, Value, json};

use super::build::{Mode, Plan, corners, point, volume};
use crate::edit::blocks::ChunkEdit;
use crate::edit::chunks::{Base, Editor};
use crate::edit::{states, tools};
use crate::edit::transform::Placement;
use crate::workspace::{DocSource, EditTool, Workspace};
use crate::world_picker::UiEdition;

/// The largest box the copy, fill, delete and turn tools take.
const BIG: u64 = 4_000_000;
/// The longest text of tags given back.
const LONG: usize = 60_000;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub fn text<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args[key].as_str().filter(|s| !s.is_empty()).ok_or_else(|| format!("`{key}` is needed (text)"))
}

fn region(args: &Value) -> Result<([i32; 3], [i32; 3]), String> {
    Ok(corners(point(&args["from"], "from")?, point(&args["to"], "to")?))
}

fn limited(b: ([i32; 3], [i32; 3]), most: u64) -> Result<([i32; 3], [i32; 3]), String> {
    let v = volume(b);
    if v > most { Err(format!("that box has {v} blocks; this tool takes at most {most}: use smaller boxes")) } else { Ok(b) }
}

pub(super) fn position(v: &Value, what: &str) -> Result<[f64; 3], String> {
    let a = v.as_array().filter(|a| a.len() == 3).ok_or_else(|| format!("{what} must be [x, y, z]"))?;
    let n = |i: usize| a[i].as_f64().filter(|n| n.abs() <= 3.0e7).ok_or_else(|| format!("{what} must be [x, y, z] numbers inside the world"));
    Ok([n(0)?, n(1)?, n(2)?])
}

pub fn dimension(args: &Value) -> Result<String, String> {
    Ok(match args["dimension"].as_str().unwrap_or("overworld").trim_start_matches("minecraft:") {
        "overworld" | "" => "minecraft:overworld".into(),
        "nether" | "the_nether" => "minecraft:the_nether".into(),
        "end" | "the_end" => "minecraft:the_end".into(),
        _ => args["dimension"].as_str().unwrap_or_default().to_string(),
    })
}

/// One tag written in text form (a compound).
pub fn snbt(text: &str) -> Result<Tag, String> {
    let mut all = mctk_nbt::parse_snbt(text).map_err(|e| format!("bad SNBT: {e}"))?;
    if all.len() != 1 {
        return Err("expected one SNBT value".into());
    }
    Ok(all.remove(0).1)
}

fn compound(args: &Value, key: &str) -> Result<Compound, String> {
    match args[key].as_str() {
        None => Ok(Compound::new()),
        Some(s) => match snbt(s)? {
            Tag::Compound(c) => Ok(c),
            _ => Err(format!("`{key}` must be an SNBT compound: {{...}}")),
        },
    }
}

fn clip_text(mut s: String) -> String {
    if s.len() > LONG {
        let mut at = LONG;
        while !s.is_char_boundary(at) {
            at -= 1;
        }
        s.truncate(at);
        s.push_str(" ... (cut off: ask for a deeper `path`)");
    }
    s
}

fn show(c: &Compound) -> String {
    clip_text(Tag::Compound(c.clone()).to_string())
}

// --- Block names ---------------------------------------------------------------------------

/// `name` or `name[key=value,...]` as a state, checked against the blocks the game has.
pub fn parse_block(spec: &str) -> Result<BlockState, String> {
    let (name, props) = match spec.split_once('[') {
        Some((n, rest)) => (n, rest.strip_suffix(']').ok_or_else(|| format!("`{spec}`: missing ]"))?),
        None => (spec, ""),
    };
    let name = name.trim();
    let full = if name.contains(':') { name.to_string() } else { format!("minecraft:{name}") };
    if !states::exists(&full) {
        let near: Vec<&str> = block_names(full.trim_start_matches("minecraft:")).into_iter().take(8).collect();
        let hint = if near.is_empty() { "search with list_blocks".to_string() } else { format!("did you mean: {}", near.join(", ")) };
        return Err(format!("there is no block `{full}` ({hint})"));
    }
    let mut state = states::default_state(&full);
    for pair in props.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').ok_or_else(|| format!("`{spec}`: properties are key=value"))?;
        let (k, v) = (k.trim(), v.trim());
        let all = states::properties(&full);
        let Some((_, values)) = all.iter().find(|(p, _)| p == k) else {
            return Err(format!("{full} has no property `{k}` (it has: {})", all.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(", ")));
        };
        if !values.iter().any(|x| x == v) {
            return Err(format!("{full} `{k}` can be: {}", values.join(", ")));
        }
        state.properties.insert(k.into(), v.into());
    }
    Ok(state)
}

/// The block names holding `filter`, sorted.
pub fn block_names(filter: &str) -> Vec<&'static str> {
    let filter = filter.trim_start_matches("minecraft:").to_lowercase().replace(' ', "_");
    let mut names: Vec<&'static str> = mctk_mapping::mappings().java_states().map(|s| s.name.as_str()).filter(|n| n.trim_start_matches("minecraft:").contains(&filter)).collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// Whether an edition can hold this block.
pub fn holds(edition: UiEdition, s: &BlockState) -> bool {
    if s.is_air() {
        return true;
    }
    match edition {
        UiEdition::Java => true,
        UiEdition::Bedrock => crate::world::java_bedrock_state(s).is_some(),
        _ => mctk_mapping::legacy::legacy().numeric_state(s).is_some_and(|(id, _)| id <= 255),
    }
}

/// The version of a Java world's `level.dat` (`1.20.1`), if it says one.
fn java_version(ws: &Workspace) -> Option<String> {
    mctk_java::JavaWorld::open(&ws.path).ok()?.level.version_name
}

/// A block the world can hold, or why not.
fn block_for(ws: &Workspace, registry: Option<&mctk_registry::Registry>, spec: &str) -> Result<BlockState, String> {
    let s = parse_block(spec)?;
    if !holds(ws.edition, &s) {
        return Err(format!("{} does not exist in this world's edition", s.name));
    }
    if let Some(r) = registry {
        if !s.is_air() && !r.has_block(&s.name) {
            return Err(format!("{} does not exist in Java {} (this world's version)", s.name, r.version));
        }
    }
    Ok(s)
}

fn registry_of(ws: &Workspace) -> Option<mctk_registry::Registry> {
    if ws.edition != UiEdition::Java {
        return None;
    }
    mctk_registry::builtin::java(&java_version(ws)?)
}

// --- The world as the tools see it ----------------------------------------------------------

/// Sets the map's dimension and box for one call, as the World Explorer's tools take them, and
/// puts back what the user had.
pub(super) fn scoped<T>(ws: &mut Workspace, dim: &str, sel: Option<([i32; 3], [i32; 3])>, f: impl FnOnce(&mut Workspace) -> T) -> T {
    let old_dim = std::mem::replace(&mut ws.map.dimension, dim.to_string());
    let old_sel = std::mem::replace(&mut ws.map.sel_box, sel);
    let out = f(ws);
    ws.map.dimension = old_dim;
    ws.map.sel_box = old_sel;
    out
}

/// Runs `f` on the world as it is now, edits and all.
pub(super) fn read<T>(ws: &Workspace, dim: &str, f: impl FnOnce(&mut Editor) -> T) -> Result<T, String> {
    let edits = ws.map.edits.clone();
    let mut layer = edits.write().map_err(|_| "the edits are locked")?;
    let base = ws.edit_base(dim)?;
    let mut ed = Editor { layer: &mut layer, base, dim: dim.to_string(), notes: Vec::new() };
    Ok(f(&mut ed))
}

/// Chunks opened for reading, each once.
#[derive(Default)]
struct Chunks(HashMap<(i32, i32), Option<ChunkEdit>>);

impl Chunks {
    fn at(&mut self, ed: &Editor, x: i32, z: i32) -> Option<&ChunkEdit> {
        let key = (x.div_euclid(16), z.div_euclid(16));
        self.0.entry(key).or_insert_with(|| ChunkEdit::load(ed, key.0, key.1)).as_ref()
    }

    fn block(&mut self, ed: &Editor, p: [i32; 3]) -> Option<BlockState> {
        self.at(ed, p[0], p[2]).map(|c| c.get(p[0].rem_euclid(16) as usize, p[1], p[2].rem_euclid(16) as usize))
    }

    fn missing(&self) -> Vec<[i32; 2]> {
        let mut v: Vec<[i32; 2]> = self.0.iter().filter(|(_, c)| c.is_none()).map(|((x, z), _)| [*x, *z]).collect();
        v.sort_unstable();
        v
    }
}

fn state_text(s: &BlockState) -> String {
    if s.properties.is_empty() {
        return s.name.clone();
    }
    format!("{}[{}]", s.name, s.properties.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(","))
}

/// Numbers in a row, runs written as `count*number`.
fn runs(row: &[u32]) -> String {
    let mut out = Vec::new();
    let mut i = 0;
    while i < row.len() {
        let n = row[i..].iter().take_while(|&&v| v == row[i]).count();
        out.push(if n > 2 { format!("{n}*{}", row[i]) } else { vec![row[i].to_string(); n].join(" ") });
        i += n;
    }
    out.join(" ")
}

fn get_block(ws: &Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let p = point(&args["pos"], "pos")?;
    read(ws, &dim, |ed| {
        let Some(c) = ChunkEdit::load(ed, p[0].div_euclid(16), p[2].div_euclid(16)) else {
            return Err("that chunk has not been generated in this world".to_string());
        };
        let (x, z) = (p[0].rem_euclid(16) as usize, p[2].rem_euclid(16) as usize);
        let entities: Vec<String> = c.block_entities_in(ed, p, p).iter().map(show).collect();
        Ok(json!({
            "block": state_text(&c.get(x, p[1], z)),
            "biome": c.biome_cell(x / 4, p[1].div_euclid(4), z / 4),
            "block_entity": entities.first(),
            "build_height": [c.ylo, c.yhi],
        }))
    })?
}

fn get_region(ws: &Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let b = limited(region(args)?, 65_536)?;
    let skip_air = args["include_empty_layers"].as_bool() != Some(true);
    read(ws, &dim, |ed| {
        let mut chunks = Chunks::default();
        let mut palette: Vec<BlockState> = vec![BlockState::air()];
        let mut index: HashMap<BlockState, u32> = HashMap::from([(BlockState::air(), 0)]);
        let mut counts: BTreeMap<String, u64> = BTreeMap::new();
        let mut layers = Vec::new();
        for y in b.0[1]..=b.1[1] {
            let mut rows = Vec::new();
            let mut any = false;
            for z in b.0[2]..=b.1[2] {
                let row: Vec<u32> = (b.0[0]..=b.1[0])
                    .map(|x| {
                        let s = chunks.block(ed, [x, y, z]).unwrap_or_else(BlockState::air);
                        if !s.is_air() {
                            any = true;
                            *counts.entry(s.name.clone()).or_default() += 1;
                        }
                        *index.entry(s.clone()).or_insert_with(|| {
                            palette.push(s);
                            (palette.len() - 1) as u32
                        })
                    })
                    .collect();
                rows.push(runs(&row));
            }
            if any || !skip_air {
                layers.push(json!({"y": y, "rows": rows}));
            }
        }
        json!({
            "from": b.0,
            "to": b.1,
            "how_to_read": "layers go up; rows run north to south (z), numbers west to east (x) and index `palette`; 5*1 is five of 1; layers that are all air are left out",
            "palette": palette.iter().map(state_text).collect::<Vec<_>>(),
            "layers": layers,
            "counts": counts,
            "chunks_not_generated": chunks.missing(),
        })
    })
}

/// The highest block that is not air in each column of an area (at or below `below`).
fn surface(ws: &Workspace, dim: &str, lo: [i32; 2], hi: [i32; 2], below: i32) -> Result<Vec<Vec<Option<(i32, BlockState)>>>, String> {
    read(ws, dim, |ed| {
        let mut chunks = Chunks::default();
        (lo[1]..=hi[1])
            .map(|z| {
                (lo[0]..=hi[0])
                    .map(|x| {
                        let c = chunks.at(ed, x, z)?;
                        (c.ylo..=c.yhi.min(below)).rev().find_map(|y| {
                            let s = c.get(x.rem_euclid(16) as usize, y, z.rem_euclid(16) as usize);
                            (!s.is_air() && !s.name.ends_with("_air")).then_some((y, s))
                        })
                    })
                    .collect()
            })
            .collect()
    })
}

fn area(args: &Value, most: u64) -> Result<([i32; 2], [i32; 2]), String> {
    let pair = |key: &str| -> Result<[i32; 2], String> {
        let a = args[key].as_array().filter(|a| a.len() == 2 || a.len() == 3).ok_or_else(|| format!("{key} must be [x, z]"))?;
        let n = |i: usize| a[i].as_f64().filter(|n| n.abs() <= 3.0e7).map(|n| n.floor() as i32).ok_or_else(|| format!("{key} must be [x, z] numbers"));
        Ok([n(0)?, n(a.len() - 1)?])
    };
    let (a, b) = (pair("from")?, pair("to")?);
    let (lo, hi) = ([a[0].min(b[0]), a[1].min(b[1])], [a[0].max(b[0]), a[1].max(b[1])]);
    let size = (i64::from(hi[0]) - i64::from(lo[0]) + 1) as u64 * (i64::from(hi[1]) - i64::from(lo[1]) + 1) as u64;
    if size > most {
        return Err(format!("that area has {size} columns; at most {most}"));
    }
    Ok((lo, hi))
}

fn get_surface(ws: &Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let (lo, hi) = area(args, 16_384)?;
    let below = args["below_y"].as_i64().unwrap_or(i64::from(i32::MAX)).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let rows = surface(ws, &dim, lo, hi, below)?;
    let mut palette: Vec<String> = Vec::new();
    let mut heights = Vec::new();
    let mut blocks = Vec::new();
    for row in &rows {
        let h: Vec<String> = row.iter().map(|c| c.as_ref().map_or("-".into(), |(y, _)| y.to_string())).collect();
        let b: Vec<u32> = row
            .iter()
            .map(|c| {
                let name = c.as_ref().map_or_else(|| "nothing".to_string(), |(_, s)| s.name.clone());
                palette.iter().position(|p| *p == name).unwrap_or_else(|| {
                    palette.push(name);
                    palette.len() - 1
                }) as u32
            })
            .collect();
        heights.push(h.join(" "));
        blocks.push(runs(&b));
    }
    Ok(json!({"from": lo, "to": hi, "how_to_read": "one row per z (north to south), west to east; `heights` is the y of the top block (- where there is none, or the chunk has not been generated), `blocks` indexes `palette`", "palette": palette, "heights": heights, "blocks": blocks}))
}

pub(super) fn base64(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = c.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// A top-down picture of an area (with the unsaved edits), so the AI can look at what it built.
fn map_image(ws: &Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let (lo, hi) = area(args, 65_536)?;
    let below = args["below_y"].as_i64().map_or(i32::MAX, |y| y as i32);
    let rows = surface(ws, &dim, lo, hi, below)?;
    let (w, h) = ((hi[0] - lo[0] + 1) as u32, (hi[1] - lo[1] + 1) as u32);
    let scale = (512 / w.max(h)).clamp(1, 16);
    let img = image::RgbaImage::from_fn(w * scale, h * scale, |px, py| {
        let (x, z) = ((px / scale) as usize, (py / scale) as usize);
        let Some((y, s)) = &rows[z][x] else { return image::Rgba([0, 0, 0, 0]) };
        // Lighter where the ground rises from the north, darker where it falls.
        let north = z.checked_sub(1).and_then(|z| rows[z][x].as_ref()).map_or(*y, |(n, _)| *n);
        let shade = if *y > north { 1.15 } else if *y < north { 0.82 } else { 1.0 };
        let c = crate::world::block_color(&s.name).map(|v| (f32::from(v) * shade).min(255.0) as u8);
        image::Rgba([c[0], c[1], c[2], 255])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).map_err(err)?;
    Ok(json!({
        "image_png_base64": base64(png.get_ref()),
        "from": lo,
        "to": hi,
        "pixels_per_block": scale,
        "note": "north is up, west is left",
    }))
}

// --- Writing blocks ------------------------------------------------------------------------

#[derive(Default)]
struct Written {
    changed: usize,
    skipped_by_mode: usize,
    outside_height: usize,
    in_missing_chunks: usize,
    unsupported: usize,
    old_chunks: usize,
}

/// Writes a plan into the world as one step to undo.
fn write(ws: &mut Workspace, dim: &str, plan: &Plan, label: &str) -> Result<Value, String> {
    let registry = registry_of(ws);
    let palettes: Vec<Vec<BlockState>> = plan.palettes.iter().map(|p| p.iter().map(|s| block_for(ws, registry.as_ref(), s)).collect()).collect::<Result<_, _>>()?;
    let modes: Vec<Mode> = plan
        .modes
        .iter()
        .map(|m| match m {
            Mode::Only(names) => Mode::Only(names.iter().map(|n| if n.contains(':') { n.clone() } else { format!("minecraft:{n}") }).collect()),
            m => m.clone(),
        })
        .collect();
    let mut by_chunk: BTreeMap<(i32, i32), Vec<([i32; 3], u32, u32)>> = BTreeMap::new();
    for w in &plan.writes {
        by_chunk.entry((w.0[0].div_euclid(16), w.0[2].div_euclid(16))).or_default().push(*w);
    }
    if by_chunk.is_empty() {
        return Err("nothing to write".into());
    }
    let chunks: Vec<(i32, i32)> = by_chunk.keys().copied().collect();
    let mut done = Written::default();
    let mut missing: Vec<[i32; 2]> = Vec::new();
    scoped(ws, dim, None, |ws| {
        ws.edit_step(label, &chunks, false, |ed| {
            for (&(cx, cz), writes) in &by_chunk {
                let Some(mut c) = ChunkEdit::load(ed, cx, cz) else {
                    done.in_missing_chunks += writes.len();
                    missing.push([cx, cz]);
                    continue;
                };
                if c.is_old_bedrock() {
                    done.old_chunks += writes.len();
                    continue;
                }
                for &(p, palette, mode) in writes {
                    if p[1] < c.ylo || p[1] > c.yhi {
                        done.outside_height += 1;
                        continue;
                    }
                    let (x, z) = (p[0].rem_euclid(16) as usize, p[2].rem_euclid(16) as usize);
                    let now = c.get(x, p[1], z);
                    let allowed = match &modes[mode as usize] {
                        Mode::Any => true,
                        Mode::Keep => now.is_air(),
                        Mode::Only(names) => names.contains(&now.name),
                    };
                    let palette = &palettes[palette as usize];
                    let new = &palette[tools::pick_index(palette.len(), p[0], p[1], p[2])];
                    if !allowed || now == *new {
                        done.skipped_by_mode += usize::from(!allowed);
                    } else if c.set(x, p[1], z, new) {
                        done.changed += 1;
                    } else {
                        done.unsupported += 1;
                    }
                }
                c.store(ed);
            }
            String::new()
        })
    })?;
    if done.changed == 0 && done.in_missing_chunks == plan.writes.len() {
        return Err(format!("nothing was written: these chunks have not been generated in the world: {missing:?}. Build where the world exists (world_info lists it)."));
    }
    Ok(report(&done, missing))
}

fn report(done: &Written, missing: Vec<[i32; 2]>) -> Value {
    let mut out = Map::new();
    out.insert("blocks_changed".into(), done.changed.into());
    for (key, n) in [("kept_by_mode", done.skipped_by_mode), ("outside_build_height", done.outside_height), ("in_chunks_not_generated", done.in_missing_chunks), ("not_supported_by_this_world", done.unsupported), ("in_old_format_chunks", done.old_chunks)] {
        if n > 0 {
            out.insert(key.into(), n.into());
        }
    }
    if !missing.is_empty() {
        out.insert("chunks_not_generated".into(), json!(missing));
    }
    out.insert("unsaved".into(), "call save_world to write it to disk; undo takes it back".into());
    Value::Object(out)
}

fn build(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let mut plan = Plan::default();
    for op in args["operations"].as_array().ok_or("`operations` is needed (a list)")? {
        plan.add(op)?;
    }
    write(ws, &dim, &plan, args["name"].as_str().unwrap_or("AI build"))
}

fn run(ws: &mut Workspace, dim: &str, sel: Option<([i32; 3], [i32; 3])>, tool: EditTool) -> Result<Value, String> {
    let message = scoped(ws, dim, sel, |ws| ws.run_edit(tool))?;
    Ok(json!({"done": message}))
}

fn turns(args: &Value) -> u8 {
    (args["quarter_turns_clockwise"].as_i64().unwrap_or(0).rem_euclid(4)) as u8
}

fn placement(args: &Value) -> Placement {
    Placement { turns: turns(args), mirror: args["mirror"].as_bool().unwrap_or(false) }
}

// --- Entities ------------------------------------------------------------------------------

fn pos_of(c: &Compound) -> Option<[f64; 3]> {
    let p = c.get("Pos").and_then(Tag::as_list)?;
    let v = |i: usize| p.get(i).and_then(Tag::as_f64);
    Some([v(0)?, v(1)?, v(2)?])
}

/// What an entity is: `id` (Java, console) or `identifier` (Bedrock).
fn kind_of(c: &Compound) -> &str {
    c.get("identifier").or_else(|| c.get("id")).and_then(Tag::as_str).unwrap_or("?")
}

fn is_kind(c: &Compound, wanted: &str) -> bool {
    let bare = |s: &str| s.trim_start_matches("minecraft:").replace('_', "").to_lowercase();
    bare(kind_of(c)) == bare(wanted)
}

fn entities(ws: &Workspace, dim: &str, b: ([i32; 3], [i32; 3])) -> Result<Vec<Compound>, String> {
    if (b.1[0] - b.0[0]) as i64 > 1024 || (b.1[2] - b.0[2]) as i64 > 1024 {
        return Err("look at 1024 by 1024 blocks at most".into());
    }
    read(ws, dim, |ed| tools::entities_in(ed, b))
}

fn get_entities(ws: &Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let wanted = args["type"].as_str();
    let full = args["include_nbt"].as_bool().unwrap_or(false);
    let found: Vec<Compound> = entities(ws, &dim, region(args)?)?.into_iter().filter(|c| wanted.is_none_or(|w| is_kind(c, w))).collect();
    let list: Vec<Value> = found
        .iter()
        .take(200)
        .map(|c| {
            let mut v = json!({"type": kind_of(c), "pos": pos_of(c)});
            if let Some(n) = c.get("CustomName") {
                v["name"] = Value::from(n.to_string());
            }
            if full {
                v["nbt"] = Value::from(show(c));
            }
            v
        })
        .collect();
    Ok(json!({"count": found.len(), "entities": list, "note": "up to 200 are listed; give `pos` back exactly to change or delete one"}))
}

pub(super) fn number() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(super::safety::now());
    // (Below the top bit, clear of the converter's own counting from 1.)
    (h.finish() as u32 & 0x0fff_ffff) | 0x1000
}

fn uuid() -> Tag {
    let (a, b, c, d) = (number(), number(), number(), number());
    Tag::IntArray(vec![a as i32, b as i32, c as i32, d as i32])
}

fn doubles(v: [f64; 3]) -> Tag {
    Tag::List(List::from_tags(TagType::Double, v.iter().map(|v| Tag::Double(*v)).collect()).expect("numbers"))
}

/// Whether a console save's records use text ids (the newer games).
pub(super) fn current_console(ed: &Editor, at: [i32; 2]) -> bool {
    tools::console_is_current(ed, at)
}

fn data_version(ed: &Editor, at: [i32; 2]) -> i64 {
    ed.java(at[0], at[1]).and_then(|j| j.root.and_then(|r| r.tag.get("DataVersion").and_then(Tag::as_i64))).unwrap_or(0)
}

/// The side a hung thing faces, as the game numbers it: an item frame's `Facing` (0 down, 1 up,
/// 2 north, 3 south, 4 west, 5 east) or a painting's `facing` (0 south, 1 west, 2 north, 3 east).
fn hung_side(args: &Value, painting: bool) -> Result<i8, String> {
    const FRAME: [&str; 6] = ["down", "up", "north", "south", "west", "east"];
    const PAINTING: [&str; 4] = ["south", "west", "north", "east"];
    let names: &[&str] = if painting { &PAINTING } else { &FRAME };
    let Some(asked) = args["facing"].as_str() else { return Ok(if painting { 0 } else { 3 }) };
    names.iter().position(|n| n.eq_ignore_ascii_case(asked)).map(|i| i as i8).ok_or_else(|| format!("`facing` is one of {}", names.join(", ")))
}

pub(super) fn spawn_entity(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let at = position(&args["pos"], "pos")?;
    let kind = text(args, "entity")?.to_lowercase().replace(' ', "_");
    let id = if kind.contains(':') { kind } else { format!("minecraft:{kind}") };
    let bare = id.trim_start_matches("minecraft:").to_string();
    let mobs = crate::item_picker::mobs();
    let is_mob = mobs.iter().any(|m| m.0.trim_start_matches("minecraft:") == bare);
    if !is_mob && !mctk_registry::builtin::java(mctk_registry::builtin::java_versions()[0]).is_some_and(|r| r.has_entity(&id)) {
        return Err(format!("there is no entity `{id}` (see list_entities)"));
    }
    let chunk = [(at[0].floor() as i32).div_euclid(16), (at[2].floor() as i32).div_euclid(16)];
    let edition = ws.edition;
    let extra = compound(args, "nbt")?;
    let yaw = args["yaw"].as_f64().unwrap_or(0.0) as f32;
    let painting = bare == "painting";
    let side = hung_side(args, painting)?;
    let mut made = Err("that chunk has not been generated in this world".to_string());
    scoped(ws, &dim, None, |ws| {
        ws.edit_step("AI place entity", &[(chunk[0], chunk[1])], false, |ed| {
            if ChunkEdit::load(ed, chunk[0], chunk[1]).is_none() {
                return String::new();
            }
            let dv = if edition == UiEdition::Java { data_version(ed, chunk) } else { 0 };
            let mut e = Compound::new();
            e.insert("id".into(), Tag::String(id.clone()));
            e.insert("Pos".into(), doubles(at));
            e.insert("Motion".into(), doubles([0.0; 3]));
            e.insert("Rotation".into(), Tag::List(List::from_tags(TagType::Float, vec![Tag::Float(yaw), Tag::Float(0.0)]).expect("floats")));
            e.insert("UUID".into(), uuid());
            // Things hung on a block: the block they are in, and the side they face out to.
            if matches!(bare.as_str(), "item_frame" | "glow_item_frame" | "painting") {
                // The block's place, the way newer (`block_pos`) and older (`TileX`) games keep it.
                let tile = at.map(|v| v.floor() as i32);
                for (k, v) in ["TileX", "TileY", "TileZ"].into_iter().zip(tile) {
                    e.insert(k.into(), Tag::Int(v));
                }
                e.insert("block_pos".into(), Tag::IntArray(tile.to_vec()));
                e.insert(if painting { "facing" } else { "Facing" }.into(), Tag::Byte(side));
            }
            // What the game saves on every mob, in the newest form; older Java keeps it its own way.
            if edition == UiEdition::Java {
                tools::mob_defaults(&mut e, (dv > 0).then_some(dv));
            } else {
                tools::mob_defaults(&mut e, None);
            }
            if let Some(item) = args["item"].as_str() {
                let mut stack = Compound::new();
                stack.insert("id".into(), Tag::String(if item.contains(':') { item.to_string() } else { format!("minecraft:{item}") }));
                stack.insert("count".into(), Tag::Int(1));
                e.insert("Item".into(), Tag::Compound(stack));
            }
            for (k, v) in &extra {
                e.insert(k.clone(), v.clone());
            }
            if matches!(bare.as_str(), "item_frame" | "glow_item_frame") && matches!(ed.base, Base::Bedrock { .. }) {
                made = bedrock_frame(ed, at.map(|v| v.floor() as i32), &e);
                return String::new();
            }
            made = match &ed.base {
                Base::Java { .. } if dv > 0 && dv < 3837 => mctk_convert::single::entity_classic(&e),
                Base::Java { .. } => Ok(e),
                Base::Bedrock { .. } => mctk_convert::single::entity_for_bedrock(&e, number()),
                Base::Console { .. } => mctk_convert::single::entity_for_console(&e, current_console(ed, chunk)),
            }
            .and_then(|e| if tools::add_entities(ed, vec![e]) > 0 { Ok(()) } else { Err("it could not be put in that chunk".into()) });
            String::new()
        })
    })?;
    made?;
    Ok(json!({"placed": id, "pos": at, "unsaved": "call save_world to write it"}))
}

/// An item frame in a Bedrock world, where it is a block with a block entity.
fn bedrock_frame(ed: &mut Editor, p: [i32; 3], entity: &Compound) -> Result<(), String> {
    let (name, states, be) = mctk_convert::single::item_frame_for_bedrock(entity)?;
    let mut c = ChunkEdit::load(ed, p[0].div_euclid(16), p[2].div_euclid(16)).ok_or("that chunk has not been generated in this world")?;
    let (x, z) = (p[0].rem_euclid(16) as usize, p[2].rem_euclid(16) as usize);
    let there = c.get(x, p[1], z);
    if !there.is_air() {
        return Err(format!("a Bedrock item frame takes the block's place, and {} is there", there.name));
    }
    if !c.set_bedrock_named(x, p[1], z, name, states) {
        return Err("a frame cannot be put there".into());
    }
    c.replace_block_entity(be);
    c.store(ed);
    Ok(())
}

/// Puts `from`'s entries over `into`, compound by compound.
fn merge(into: &mut Compound, from: &Compound) {
    for (k, v) in from {
        match (into.get_mut(k), v) {
            (Some(Tag::Compound(a)), Tag::Compound(b)) => merge(a, b),
            _ => {
                into.insert(k.clone(), v.clone());
            }
        }
    }
}

fn removals(args: &Value) -> Vec<String> {
    args["remove_keys"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

fn update_entity(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let at = position(&args["pos"], "pos")?;
    let extra = compound(args, "nbt")?;
    let gone = removals(args);
    let to = if args["move_to"].is_null() { None } else { Some(position(&args["move_to"], "move_to")?) };
    let yaw = args["yaw"].as_f64().map(|y| y as f32);
    if extra.is_empty() && gone.is_empty() && to.is_none() && yaw.is_none() {
        return Err("nothing to change: give nbt, remove_keys, move_to or yaw".into());
    }
    let cell = |p: [f64; 3]| ((p[0].floor() as i32).div_euclid(16), (p[2].floor() as i32).div_euclid(16));
    let mut chunks = vec![cell(at)];
    if let Some(to) = to {
        chunks.push(cell(to));
        chunks.dedup();
    }
    let mut ok = false;
    scoped(ws, &dim, None, |ws| {
        ws.edit_step("AI change entity", &chunks, false, |ed| {
            if to.is_some_and(|t| ChunkEdit::load(ed, cell(t).0, cell(t).1).is_none()) {
                return String::new();
            }
            ok = tools::edit_entity_at(ed, at, &|e| {
                merge(e, &extra);
                for k in &gone {
                    e.shift_remove(k.as_str());
                }
                if let Some(y) = yaw {
                    tools::set_yaw(e, y);
                }
                if let Some(t) = to {
                    tools::set_entity_pos(e, t);
                }
            });
            String::new()
        })
    })?;
    if !ok {
        return Err("no entity stands at that pos (or move_to is in a chunk that does not exist)".into());
    }
    Ok(json!({"changed": true, "unsaved": "call save_world to write it"}))
}

fn delete_entities(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    if !args["pos"].is_null() {
        let at = position(&args["pos"], "pos")?;
        return run(ws, &dim, None, EditTool::DeleteEntity(at));
    }
    let b = region(args)?;
    let Some(wanted) = args["type"].as_str() else {
        return run(ws, &dim, Some(b), EditTool::DeleteEntities);
    };
    let found: Vec<[f64; 3]> = entities(ws, &dim, b)?.iter().filter(|c| is_kind(c, wanted)).filter_map(pos_of).collect();
    if found.is_empty() {
        return Ok(json!({"removed": 0}));
    }
    let chunks = scoped(ws, &dim, None, |ws| {
        let mut chunks: Vec<(i32, i32)> = found.iter().map(|p| ((p[0].floor() as i32).div_euclid(16), (p[2].floor() as i32).div_euclid(16))).collect();
        chunks.sort_unstable();
        chunks.dedup();
        let mut removed = 0;
        ws.edit_step("AI delete entities", &chunks, false, |ed| {
            removed = found.iter().filter(|p| tools::delete_entity_at(ed, **p)).count();
            String::new()
        })
        .map(|_| removed)
    })?;
    Ok(json!({"removed": chunks, "unsaved": "call save_world to write it"}))
}

// --- Block entities ------------------------------------------------------------------------

/// The Java block entity a block has.
fn block_entity_id(block: &str) -> Option<String> {
    let bare = block.trim_start_matches("minecraft:");
    let id = if bare.ends_with("hanging_sign") {
        "hanging_sign"
    } else if bare.ends_with("_sign") {
        "sign"
    } else if bare.ends_with("_bed") {
        "bed"
    } else if bare.ends_with("_banner") {
        "banner"
    } else if bare.ends_with("shulker_box") {
        "shulker_box"
    } else if bare.ends_with("_head") || bare.ends_with("_skull") {
        "skull"
    } else if bare.ends_with("command_block") {
        "command_block"
    } else if bare.ends_with("campfire") {
        "campfire"
    } else if bare == "spawner" {
        "mob_spawner"
    } else if matches!(bare, "bee_nest" | "beehive") {
        "beehive"
    } else if matches!(bare, "chest" | "trapped_chest" | "barrel" | "furnace" | "blast_furnace" | "smoker" | "hopper" | "dispenser" | "dropper" | "brewing_stand" | "beacon" | "jukebox" | "lectern" | "enchanting_table" | "ender_chest" | "end_portal" | "end_gateway" | "conduit" | "bell" | "comparator" | "daylight_detector" | "jigsaw" | "structure_block" | "decorated_pot" | "chiseled_bookshelf" | "crafter" | "trial_spawner" | "vault" | "sculk_sensor" | "sculk_catalyst" | "sculk_shrieker") {
        bare
    } else {
        return None;
    };
    Some(format!("minecraft:{id}"))
}

fn get_block_entities(ws: &Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let b = limited(region(args)?, BIG)?;
    read(ws, &dim, |ed| {
        let mut chunks = Chunks::default();
        let mut out = Vec::new();
        for cz in b.0[2].div_euclid(16)..=b.1[2].div_euclid(16) {
            for cx in b.0[0].div_euclid(16)..=b.1[0].div_euclid(16) {
                if let Some(c) = chunks.at(ed, cx * 16, cz * 16) {
                    out.extend(c.block_entities_in(ed, b.0, b.1).iter().map(show));
                }
            }
        }
        json!({"count": out.len(), "block_entities": out.into_iter().take(200).collect::<Vec<_>>(), "chunks_not_generated": chunks.missing()})
    })
}

/// `&c` (the way people type formatting codes) as the game's `§c`.
fn section_codes(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('&', Some(n)) if n.is_ascii_hexdigit() || "klmnorKLMNOR".contains(*n) => out.push('§'),
            _ => out.push(c),
        }
    }
    out
}

/// A sign's text: lines (with `&c` or `§c` formatting codes), the dye and glow, for one or both
/// faces, put into the sign's block entity (see `set_block_entity`).
fn set_sign_text(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let quote = |s: &str| format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"));
    let mut warnings = Vec::new();
    let mut side = |name: &str, key: &str| -> Result<Option<String>, String> {
        let Some(list) = args[key].as_array() else { return Ok(None) };
        if list.len() > 4 {
            return Err(format!("`{key}` has {} lines; a sign has 4", list.len()));
        }
        let mut msgs = Vec::new();
        for i in 0..4 {
            let line = section_codes(list.get(i).and_then(Value::as_str).unwrap_or(""));
            let px = crate::rich_text::width(&line);
            if px > 90 {
                warnings.push(format!("{name} line {} is {px} px wide; the game fits 90 (it would be cut off)", i + 1));
            }
            msgs.push(quote(&json!({"text": line}).to_string()));
        }
        let color = args["color"].as_str().unwrap_or("black");
        const DYES: [&str; 16] = ["white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "light_gray", "cyan", "purple", "blue", "brown", "green", "red", "black"];
        if !DYES.contains(&color) {
            return Err(format!("color must be one of {}", DYES.join(", ")));
        }
        let glow = args["glowing"].as_bool().unwrap_or(false) as u8;
        Ok(Some(format!("{{messages:[{}],color:\"{color}\",has_glowing_text:{glow}b}}", msgs.join(","))))
    };
    let front = side("front", "front")?;
    let back = side("back", "back")?;
    let mut parts = Vec::new();
    if let Some(f) = front {
        parts.push(format!("front_text:{f}"));
    }
    if let Some(b) = back {
        parts.push(format!("back_text:{b}"));
    }
    if parts.is_empty() {
        return Err("give `front` and/or `back`: a list of up to 4 lines".into());
    }
    let mut a = args.clone();
    a["nbt"] = Value::String(format!("{{{}}}", parts.join(",")));
    let mut done = set_block_entity(ws, &a)?;
    if !warnings.is_empty() {
        done["warnings"] = json!(warnings);
    }
    Ok(done)
}

fn set_block_entity(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let p = point(&args["pos"], "pos")?;
    let native = args["form"].as_str() == Some("native");
    let extra = compound(args, "nbt")?;
    let gone = removals(args);
    let chunk = [p[0].div_euclid(16), p[2].div_euclid(16)];
    let mut made: Result<String, String> = Err("that chunk has not been generated in this world".into());
    scoped(ws, &dim, None, |ws| {
        ws.edit_step("AI change block entity", &[(chunk[0], chunk[1])], false, |ed| {
            let Some(mut c) = ChunkEdit::load(ed, chunk[0], chunk[1]) else { return String::new() };
            let old = c.block_entities_in(ed, p, p).into_iter().next();
            let block = c.get(p[0].rem_euclid(16) as usize, p[1], p[2].rem_euclid(16) as usize);
            made = (|| {
                let be = if native {
                    let mut be = old.clone().ok_or("there is no block entity here to change; use form \"java\" to make one")?;
                    merge(&mut be, &extra);
                    for k in &gone {
                        be.shift_remove(k.as_str());
                    }
                    be
                } else {
                    let mut be = Compound::new();
                    let id = match extra.get("id").and_then(Tag::as_str) {
                        Some(id) => id.to_string(),
                        None => block_entity_id(&block.name).ok_or_else(|| format!("{} has no block entity (place a chest, sign, spawner... first)", block.name))?,
                    };
                    be.insert("id".into(), Tag::String(id));
                    merge(&mut be, &extra);
                    for (k, v) in [("x", p[0]), ("y", p[1]), ("z", p[2])] {
                        be.insert(k.into(), Tag::Int(v));
                    }
                    match &ed.base {
                        Base::Java { .. } => {
                            let dv = data_version(ed, chunk);
                            if dv > 0 && dv < 3837 { mctk_convert::single::block_entity_classic(&be)? } else { be }
                        }
                        Base::Bedrock { .. } => mctk_convert::single::block_entity_for_bedrock(&be, &block)?,
                        Base::Console { .. } => mctk_convert::single::block_entity_for_console(&be, current_console(ed, chunk))?,
                    }
                };
                let shown = show(&be);
                c.replace_block_entity(be);
                Ok(shown)
            })();
            if made.is_ok() {
                c.store(ed);
            }
            String::new()
        })
    })?;
    Ok(json!({"block_entity": made?, "unsaved": "call save_world to write it"}))
}

// --- NBT documents -------------------------------------------------------------------------

fn documents(ws: &Workspace) -> Value {
    json!({
        "level": "level",
        "players": ws.players().iter().map(|p| p.0.clone()).collect::<Vec<_>>(),
        "maps": ws.maps().iter().map(|m| m.0.clone()).collect::<Vec<_>>(),
        "chunks": "chunk:<chunk x>,<chunk z> (of `dimension`)",
        "files": "file:<path inside the world folder>",
        "records": if ws.edition == UiEdition::Bedrock { "key:<database key>" } else { "entry:<file inside the console save>" },
    })
}

fn source(ws: &mut Workspace, args: &Value) -> Result<DocSource, String> {
    let doc = text(args, "document")?;
    if doc == "level" {
        return Ok(ws.level_source());
    }
    if let Some((_, s)) = ws.players().into_iter().chain(ws.maps()).find(|(n, _)| n == doc || (doc.strip_suffix(".dat") == Some(n.as_str()))) {
        return Ok(s);
    }
    if let Some(at) = doc.strip_prefix("chunk:") {
        let (x, z) = at.split_once(',').ok_or("chunk:<x>,<z>")?;
        let n = |s: &str| s.trim().parse::<i32>().map_err(err);
        let (x, z) = (n(x)?, n(z)?);
        let dim = dimension(args)?;
        return scoped(ws, &dim, None, |ws| ws.chunk_source(x, z)).ok_or_else(|| "that chunk is not in the world".into());
    }
    if let Some(rel) = doc.strip_prefix("file:") {
        let rel = std::path::Path::new(rel);
        if !rel.components().all(|c| matches!(c, std::path::Component::Normal(_))) {
            return Err("`file:` takes a path inside the world folder".into());
        }
        let p = ws.path.join(rel);
        if !p.is_file() {
            return Err(format!("there is no {}", p.display()));
        }
        return Ok(DocSource::File(p));
    }
    if let Some(k) = doc.strip_prefix("key:") {
        return Ok(DocSource::BedrockKey(k.as_bytes().to_vec()));
    }
    if let Some(e) = doc.strip_prefix("entry:") {
        return Ok(DocSource::ConsoleEntry(e.to_string()));
    }
    Err("no such document (see nbt_documents)".into())
}

/// The index of the document's tab, opened if it was not.
fn open(ws: &mut Workspace, args: &Value) -> Result<usize, String> {
    let s = source(ws, args)?;
    let dim = dimension(args)?;
    let shown = ws.show_explorer;
    let active = ws.active;
    let out = scoped(ws, &dim, None, |ws| ws.open_doc(s.clone()));
    ws.show_explorer = shown;
    out?;
    let i = ws.docs.iter().position(|d| d.source == s).ok_or("that document is marked deleted")?;
    if active.is_some() {
        ws.active = active;
    }
    Ok(i)
}

enum Step {
    Key(String),
    At(usize),
}

/// `Data/Player/Inventory/0/id` (or `Inventory[0]`) as steps.
fn steps(path: &str) -> Result<Vec<Step>, String> {
    let mut out = Vec::new();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        let (name, rest) = part.split_at(part.find('[').unwrap_or(part.len()));
        if !name.is_empty() {
            out.push(Step::Key(name.to_string()));
        }
        for index in rest.split('[').filter(|s| !s.is_empty()) {
            out.push(Step::At(index.strip_suffix(']').and_then(|i| i.parse().ok()).ok_or_else(|| format!("bad index in `{part}`"))?));
        }
    }
    Ok(out)
}

fn child<'a>(t: &'a Tag, s: &Step) -> Option<&'a Tag> {
    match (t, s) {
        (Tag::Compound(c), Step::Key(k)) => c.get(k),
        (Tag::List(l), Step::At(i)) => l.get(*i),
        (Tag::List(l), Step::Key(k)) => l.get(k.parse().ok()?),
        _ => None,
    }
}

/// The tag changed at `path`: set to `value`, or removed when there is none.
fn changed(t: &Tag, path: &[Step], value: Option<Tag>) -> Result<Tag, String> {
    let Some((first, rest)) = path.split_first() else {
        return value.ok_or_else(|| "give a path: the whole document cannot be removed".into());
    };
    let inner = |old: Option<&Tag>| -> Result<Option<Tag>, String> {
        if rest.is_empty() {
            return Ok(value.clone());
        }
        let old = old.ok_or("nothing there: set the parent first")?;
        changed(old, rest, value.clone()).map(Some)
    };
    match t {
        Tag::Compound(c) => {
            let Step::Key(k) = first else { return Err("a compound takes a name, not an index".into()) };
            let mut c = c.clone();
            match inner(c.get(k))? {
                Some(v) => {
                    c.insert(k.clone(), v);
                }
                None => {
                    c.shift_remove(k).ok_or_else(|| format!("there is no `{k}`"))?;
                }
            }
            Ok(Tag::Compound(c))
        }
        Tag::List(l) => {
            let i = match first {
                Step::At(i) => *i,
                Step::Key(k) => k.parse().map_err(|_| "a list takes an index")?,
            };
            let mut items: Vec<Tag> = l.iter().cloned().collect();
            let new = inner(items.get(i))?;
            match new {
                Some(v) if i < items.len() => items[i] = v,
                // One past the end adds to the list.
                Some(v) if i == items.len() => items.push(v),
                None if i < items.len() => {
                    items.remove(i);
                }
                _ => return Err(format!("the list has {} items", items.len())),
            }
            let kind = items.first().map_or(l.element_type(), Tag::tag_type);
            List::from_tags(kind, items).map(Tag::List).map_err(|_| "the items of a list are all of one type".into())
        }
        _ => Err("that path goes into a tag that holds nothing".into()),
    }
}

fn nbt_get(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let was_open = ws.docs.len();
    let i = open(ws, args)?;
    let path = args["path"].as_str().unwrap_or_default();
    let found = steps(path).and_then(|s| {
        let mut t = &ws.docs[i].tree.root.tag;
        for step in &s {
            t = child(t, step).ok_or_else(|| {
                let have = t.as_compound().map(|c| c.keys().cloned().collect::<Vec<_>>().join(", ")).unwrap_or_default();
                format!("nothing at `{path}` (names here: {have})")
            })?;
        }
        let mut v = json!({"type": format!("{:?}", t.tag_type()), "snbt": clip_text(t.to_string())});
        if let Some(c) = t.as_compound() {
            v["keys"] = json!(c.keys().collect::<Vec<_>>());
        }
        Ok(v)
    });
    // Looked at only: the tab goes again, unless it was open or holds changes.
    if ws.docs.len() > was_open && !ws.docs[i].tree.dirty {
        ws.close_doc(i);
    }
    found
}

fn nbt_change(ws: &mut Workspace, args: &Value, remove: bool) -> Result<Value, String> {
    let value = if remove { None } else { Some(snbt(text(args, "value")?)?) };
    let was_open = ws.docs.len();
    let i = open(ws, args)?;
    let result = (|| {
        let path = steps(args["path"].as_str().unwrap_or_default())?;
        if ws.docs[i].tree.read_only {
            return Err("that record is read only".to_string());
        }
        let root: NamedTag = ws.docs[i].tree.root.clone();
        ws.docs[i].tree.replace_tag(changed(&root.tag, &path, value)?, false);
        Ok(())
    })();
    if result.is_err() && ws.docs.len() > was_open {
        ws.close_doc(i);
    }
    result?;
    Ok(json!({"changed": true, "unsaved": "call save_world to write it"}))
}

/// A byte, int or long array as the hex editor shows it (big-endian), and its item width.
fn array_bytes(t: &Tag) -> Option<(Vec<u8>, usize)> {
    match t {
        Tag::ByteArray(a) => Some((a.iter().map(|b| *b as u8).collect(), 1)),
        Tag::IntArray(a) => Some((a.iter().flat_map(|v| v.to_be_bytes()).collect(), 4)),
        Tag::LongArray(a) => Some((a.iter().flat_map(|v| v.to_be_bytes()).collect(), 8)),
        _ => None,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
}

fn unhex(s: &str) -> Result<Vec<u8>, String> {
    let digits: Vec<u32> = s.chars().filter(|c| !c.is_whitespace()).map(|c| c.to_digit(16).ok_or_else(|| format!("`{c}` is not a hex digit"))).collect::<Result<_, _>>()?;
    if digits.len() % 2 != 0 {
        return Err("bytes are pairs of hex digits, like \"0a ff 10\"".into());
    }
    Ok(digits.chunks(2).map(|p| (p[0] * 16 + p[1]) as u8).collect())
}

/// The array tag at `path` of an open document.
fn array_at(root: &Tag, path: &str) -> Result<(Vec<u8>, usize), String> {
    let mut t = root;
    for step in &steps(path)? {
        t = child(t, step).ok_or_else(|| format!("nothing at `{path}`"))?;
    }
    array_bytes(t).ok_or_else(|| format!("`{path}` is no byte, int or long array (nbt_get shows its type)"))
}

fn hex_read(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let was_open = ws.docs.len();
    let i = open(ws, args)?;
    let found = array_at(&ws.docs[i].tree.root.tag, args["path"].as_str().unwrap_or_default());
    if ws.docs.len() > was_open && !ws.docs[i].tree.dirty {
        ws.close_doc(i);
    }
    let (bytes, width) = found?;
    let from = (args["offset"].as_u64().unwrap_or(0) as usize).min(bytes.len());
    let to = from.saturating_add((args["length"].as_u64().unwrap_or(256) as usize).min(4096)).min(bytes.len());
    Ok(json!({"size": bytes.len(), "item_bytes": width, "offset": from, "hex": hex(&bytes[from..to])}))
}

fn hex_write(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let new = unhex(text(args, "hex")?)?;
    let was_open = ws.docs.len();
    let i = open(ws, args)?;
    let result = (|| {
        let path = args["path"].as_str().unwrap_or_default();
        if ws.docs[i].tree.read_only {
            return Err("that record is read only".to_string());
        }
        let root: NamedTag = ws.docs[i].tree.root.clone();
        let (mut bytes, width) = array_at(&root.tag, path)?;
        let from = args["offset"].as_u64().unwrap_or(0) as usize;
        if from.saturating_add(new.len()) > bytes.len() {
            return Err(format!("that writes past the end: the array is {} bytes (its size is kept, as games expect)", bytes.len()));
        }
        bytes[from..from + new.len()].copy_from_slice(&new);
        let value = match width {
            1 => Tag::ByteArray(bytes.iter().map(|b| *b as i8).collect()),
            4 => Tag::IntArray(bytes.chunks_exact(4).map(|c| i32::from_be_bytes(c.try_into().expect("four"))).collect()),
            _ => Tag::LongArray(bytes.chunks_exact(8).map(|c| i64::from_be_bytes(c.try_into().expect("eight"))).collect()),
        };
        ws.docs[i].tree.replace_tag(changed(&root.tag, &steps(path)?, Some(value))?, false);
        Ok(())
    })();
    if result.is_err() && ws.docs.len() > was_open {
        ws.close_doc(i);
    }
    result?;
    Ok(json!({"written": new.len(), "unsaved": "call save_world to write it"}))
}

/// A Java or Bedrock world's settings and game rules, through the World settings screen's own
/// model: read, and changed first when `set` is given. A Java 26 world keeps its rules apart, in
/// `data/minecraft/game_rules.dat`.
fn world_settings(ws: &mut Workspace, set: Option<&Value>) -> Result<Value, String> {
    if !matches!(ws.edition, UiEdition::Java | UiEdition::Bedrock) {
        return Err("a console world keeps its game rules in a .grf file: the app's GRF Editor, or run_command with nbt".into());
    }
    let mut documents = vec![json!({"document": "level"})];
    if ws.path.join("data/minecraft/game_rules.dat").is_file() {
        documents.push(json!({"document": "file:data/minecraft/game_rules.dat"}));
    }
    let mut changed: Vec<String> = Vec::new();
    let mut out = Map::new();
    for d in &documents {
        let was_open = ws.docs.len();
        let i = open(ws, d)?;
        let result = (|| {
            if let Some(set) = set {
                let mut root = ws.docs[i].tree.root.tag.clone();
                let done = crate::rules_view::apply(&mut root, set)?;
                if !done.is_empty() {
                    if ws.docs[i].tree.read_only {
                        return Err("that world's settings are read only".to_string());
                    }
                    ws.docs[i].tree.replace_tag(root, false);
                    changed.extend(done);
                }
            }
            Ok(())
        })();
        if let Some(Value::Object(s)) = crate::rules_view::summary(&ws.docs[i].tree.root.tag) {
            for (k, v) in s {
                // The level of a Java 26 world has no rules: the rules file's are the ones.
                let empty = v.as_object().is_some_and(Map::is_empty) && k.starts_with("rules");
                if !(empty && out.contains_key(&k)) {
                    out.insert(k, v);
                }
            }
        }
        if ws.docs.len() > was_open && !ws.docs[i].tree.dirty {
            ws.close_doc(i);
        }
        result?;
    }
    if let Some(set) = set {
        let mut asked: Vec<String> = ["game_mode", "difficulty", "hardcore", "cheats", "weather", "spawn"].iter().filter(|k| !set[**k].is_null()).map(|k| k.to_string()).collect();
        asked.extend(set["rules"].as_object().into_iter().flatten().map(|(k, _)| format!("rules.{k}")));
        let missing: Vec<&String> = asked.iter().filter(|k| !changed.contains(k)).collect();
        out.insert("changed".into(), json!(changed));
        if !missing.is_empty() {
            out.insert("not_in_this_world".into(), json!(missing));
        }
        if !changed.is_empty() {
            out.insert("unsaved".into(), json!("call save_world to write it"));
        }
    }
    Ok(Value::Object(out))
}

/// Throws away the unsaved NBT changes to a document.
fn nbt_revert(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let s = source(ws, args)?;
    match ws.docs.iter().position(|d| d.source == s) {
        Some(i) => {
            ws.close_doc(i);
            Ok(json!({"reverted": true}))
        }
        None => Ok(json!({"reverted": false, "note": "it had no unsaved changes"})),
    }
}

// --- What there is -------------------------------------------------------------------------

fn world_info(ws: &Workspace) -> Result<Value, String> {
    let chunks = mctk_world::list_chunks(&ws.path, ws.edition.world())?;
    let dimensions: Vec<Value> = chunks
        .iter()
        .map(|(name, list)| {
            let bound = |f: fn(&mctk_anvil::ChunkPos) -> i32| {
                let v: Vec<i32> = list.iter().map(f).collect();
                [v.iter().min().copied().unwrap_or(0) * 16, v.iter().max().copied().unwrap_or(0) * 16 + 15]
            };
            json!({"name": name, "chunks": list.len(), "x_range": bound(|c| c.x), "z_range": bound(|c| c.z)})
        })
        .collect();
    let mut out = json!({
        "name": ws.name,
        "edition": format!("{:?}", ws.edition),
        "path": ws.original.display().to_string(),
        "dimensions": dimensions,
        "unsaved_changes": ws.dirty(),
    });
    match ws.edition {
        UiEdition::Java => {
            let w = mctk_java::JavaWorld::open(&ws.path).map_err(err)?;
            out["version"] = json!(w.level.version_name);
            out["data_version"] = json!(w.level.data_version);
            if let Some(s) = &w.level.spawn {
                out["spawn"] = json!([s.x, s.y, s.z]);
            }
        }
        UiEdition::Bedrock => {
            if let Some(w) = &ws.bedrock {
                out["version"] = json!(w.level.last_opened_version());
                let root = &w.level.root.tag;
                let n = |key: &str| root.get(key).and_then(Tag::as_i64);
                // (32767 is a spawn height the game has yet to pick.)
                out["spawn"] = json!([n("SpawnX"), n("SpawnY").filter(|&y| y != 32767), n("SpawnZ")]);
            }
        }
        _ => {}
    }
    out["players"] = json!(ws.players().iter().map(|p| p.0.clone()).collect::<Vec<_>>());
    let (undo, redo) = ws.map.edits.read().map(|l| l.history()).unwrap_or_default();
    out["undo_steps"] = json!(undo);
    out["redo_steps"] = json!(redo);
    Ok(out)
}

fn find(ws: &Workspace, args: &Value) -> Result<Value, String> {
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    let dim = dimension(args)?;
    let center = position(&args["center"], "center")?.map(|v| v as f32);
    let radius = args["radius"].as_f64().unwrap_or(64.0).clamp(1.0, 512.0) as f32;
    let what = args["what"].as_str().unwrap_or("both");
    let (done, total, stop) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicBool::new(false));
    let found = crate::gpu_world::search(&ws.path, ws.edition.world(), &dim, &ws.map.edits, center, radius, text(args, "query")?, what != "entities", what != "blocks", &done, &total, &stop)?;
    let list: Vec<Value> = found.iter().take(200).map(|f| json!({"name": f.name, "pos": f.pos, "distance": f.dist.round(), "entity": f.entity.is_some()})).collect();
    Ok(json!({"count": found.len(), "results": list, "note": "nearest first; at most 500 are counted and 200 listed"}))
}

/// Every tool that works on one open world.
pub const WORLD_TOOLS: &[&str] = &[
    "world_info", "view_3d", "show_3d", "get_mob", "edit_mob", "ride", "potion_cloud", "edit_block", "hex_read", "hex_write", "get_block", "get_region", "get_surface", "map_image", "find", "get_entities", "get_block_entities", "build", "replace_blocks", "copy", "cut", "paste", "move_box", "turn_box", "set_block_properties", "delete_entities", "delete_chunks", "create_chunks", "set_biome", "spawn_entity", "update_entity", "set_block_entity", "set_sign_text", "import_schematic", "export_schematic", "get_world_settings", "set_world_settings", "nbt_documents", "nbt_get", "nbt_set", "nbt_remove", "nbt_revert",
];

/// The tools that only read (allowed on a world something else has open).
pub const READ_ONLY: &[&str] = &["world_info", "view_3d", "show_3d", "get_mob", "hex_read", "get_block", "get_region", "get_surface", "map_image", "find", "get_entities", "get_block_entities", "copy", "export_schematic", "get_world_settings", "nbt_documents", "nbt_get"];

/// Refuses when a box reaches into chunks the world does not have: what would go there is lost.
fn all_generated(ws: &Workspace, dim: &str, lo: [i32; 3], hi: [i32; 3]) -> Result<(), String> {
    let missing: Vec<[i32; 2]> = read(ws, dim, |ed| {
        let mut out = Vec::new();
        for cx in lo[0].div_euclid(16)..=hi[0].div_euclid(16) {
            for cz in lo[2].div_euclid(16)..=hi[2].div_euclid(16) {
                if ChunkEdit::load(ed, cx, cz).is_none() {
                    out.push([cx, cz]);
                }
            }
        }
        out
    })?;
    if missing.is_empty() { Ok(()) } else { Err(format!("nothing was changed: these chunks of the destination have not been generated in the world: {missing:?}")) }
}

/// The box a box of `size` covers when put with its low corner at `origin`.
fn landing(origin: [i32; 3], size: [i32; 3], place: Placement) -> ([i32; 3], [i32; 3]) {
    let [mut x, y, mut z] = size.map(|v| v.max(1));
    if place.turns % 2 == 1 {
        std::mem::swap(&mut x, &mut z);
    }
    (origin, [origin[0].saturating_add(x - 1), origin[1].saturating_add(y - 1), origin[2].saturating_add(z - 1)])
}

/// Runs one of [`WORLD_TOOLS`].
pub fn world_tool(ws: &mut Workspace, name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "world_info" => world_info(ws),
        "view_3d" => super::view3d::view_3d(ws, args),
        "show_3d" => Err("show_3d moves the camera in the running app: turn on Settings > AI Assistant there and open the world with in_app".into()),
        "get_mob" => super::mobs::get_mob(ws, args),
        "edit_mob" => super::mobs::edit_mob(ws, args),
        "ride" => super::riders::ride(ws, args),
        "potion_cloud" => super::clouds::potion_cloud(ws, args),
        "create_chunks" => super::chunks::create_chunks(ws, args),
        "edit_block" => super::mobs::edit_block(ws, args),
        "hex_read" => hex_read(ws, args),
        "hex_write" => hex_write(ws, args),
        "get_block" => get_block(ws, args),
        "get_region" => get_region(ws, args),
        "get_surface" => get_surface(ws, args),
        "map_image" => map_image(ws, args),
        "find" => find(ws, args),
        "get_entities" => get_entities(ws, args),
        "get_block_entities" => get_block_entities(ws, args),
        "build" => build(ws, args),
        "replace_blocks" => {
            let dim = dimension(args)?;
            let b = limited(region(args)?, BIG)?;
            let from: Vec<String> = args["replace"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
            let registry = registry_of(ws);
            let to: Vec<BlockState> = match &args["with"] {
                Value::String(s) => vec![block_for(ws, registry.as_ref(), s)?],
                Value::Array(a) => a.iter().map(|v| block_for(ws, registry.as_ref(), v.as_str().unwrap_or_default())).collect::<Result<_, _>>()?,
                _ => return Err("`with` is needed: a block, or a list to mix".into()),
            };
            if from.is_empty() || to.is_empty() {
                return Err("`replace` (a list of block names) and `with` are needed".into());
            }
            run(ws, &dim, Some(b), EditTool::Replace { from, to, keep: args["keep_properties"].as_bool().unwrap_or(true) })
        }
        "copy" | "cut" => {
            let dim = dimension(args)?;
            let b = limited(region(args)?, BIG)?;
            let message = scoped(ws, &dim, Some(b), |ws| ws.copy_box(name == "cut"))?;
            Ok(json!({"done": message}))
        }
        "paste" => {
            let dim = dimension(args)?;
            let origin = point(&args["at"], "at")?;
            let Some(size) = ws.map.clipboard.as_ref().map(|c| c.size) else {
                return Err("copy, cut or import_schematic something first".into());
            };
            let (lo, hi) = landing(origin, size.map(|v| v), placement(args));
            all_generated(ws, &dim, lo, hi)?;
            run(ws, &dim, None, EditTool::Paste { origin, place: placement(args), with_air: args["include_air"].as_bool().unwrap_or(false) })
        }
        "move_box" => {
            let dim = dimension(args)?;
            let b = limited(region(args)?, BIG)?;
            let origin = point(&args["at"], "at")?;
            let (lo, hi) = landing(origin, [0, 1, 2].map(|i| b.1[i] - b.0[i] + 1), placement(args));
            all_generated(ws, &dim, lo, hi)?;
            let keep = ws.map.clipboard.clone();
            scoped(ws, &dim, Some(b), |ws| ws.copy_box(false))?;
            let out = run(ws, &dim, Some(b), EditTool::MoveBox { from: b, origin, place: placement(args), with_air: args["include_air"].as_bool().unwrap_or(true) });
            ws.map.clipboard = keep;
            out
        }
        "turn_box" => {
            let dim = dimension(args)?;
            let b = limited(region(args)?, BIG)?;
            // A box that is not square reaches further one way after a quarter turn.
            let side = (b.1[0] - b.0[0]).max(b.1[2] - b.0[2]);
            all_generated(ws, &dim, b.0, [b.0[0] + side, b.1[1], b.0[2] + side])?;
            run(ws, &dim, Some(b), EditTool::TurnBox { from: b, turns: turns(args), stroke: false })
        }
        "set_block_properties" => {
            let dim = dimension(args)?;
            let props: Vec<(String, String)> = args["properties"].as_object().ok_or("`properties` is needed: {\"facing\": \"east\"}")?.iter().map(|(k, v)| (k.clone(), v.as_str().map_or_else(|| v.to_string(), str::to_string))).collect();
            if args["pos"].is_null() {
                let b = limited(region(args)?, BIG)?;
                run(ws, &dim, Some(b), EditTool::BoxProps { bounds: b, props })
            } else {
                run(ws, &dim, None, EditTool::BlockProps(point(&args["pos"], "pos")?, props))
            }
        }
        "delete_entities" => delete_entities(ws, args),
        "delete_chunks" => {
            let dim = dimension(args)?;
            if args["confirm"].as_bool() != Some(true) {
                return Err("deleting chunks removes everything in them: ask the user, then pass confirm: true".into());
            }
            let list: Vec<(i32, i32)> = args["chunks"].as_array().ok_or("`chunks` is needed: [[x, z], ...] in chunk coordinates")?.iter().filter_map(|c| Some((c.get(0)?.as_i64()? as i32, c.get(1)?.as_i64()? as i32))).collect();
            let old = std::mem::replace(&mut ws.map.selected, list);
            let out = run(ws, &dim, None, EditTool::DeleteChunks);
            ws.map.selected = old;
            out
        }
        "set_biome" => {
            let dim = dimension(args)?;
            let b = limited(region(args)?, BIG)?;
            let biome = text(args, "biome")?;
            let biome = if biome.contains(':') { biome.to_string() } else { format!("minecraft:{biome}") };
            if !mctk_mapping::mappings().java_biome_names().any(|n| n == biome) {
                return Err(format!("there is no biome {biome} (see list_biomes)"));
            }
            run(ws, &dim, None, EditTool::BiomeBrush { lo: b.0.map(|v| v.div_euclid(4)), hi: b.1.map(|v| v.div_euclid(4)), biome, stroke: false })
        }
        "spawn_entity" => spawn_entity(ws, args),
        "update_entity" => update_entity(ws, args),
        "set_block_entity" => set_block_entity(ws, args),
        "set_sign_text" => set_sign_text(ws, args),
        "import_schematic" => {
            let path = std::path::PathBuf::from(text(args, "file")?);
            let placing = ws.map.paste.take();
            let message = ws.import_schematic(&path);
            // (No hologram follows the user's pointer for a paste the AI will do itself.)
            ws.map.paste = placing;
            message?;
            let size = ws.map.clipboard.as_ref().map(|c| c.size);
            Ok(json!({"size": size, "next": "use paste with `at`"}))
        }
        "export_schematic" => {
            let dim = dimension(args)?;
            let b = limited(region(args)?, BIG)?;
            let path = std::path::PathBuf::from(text(args, "file")?);
            if path.exists() && args["overwrite"].as_bool() != Some(true) {
                return Err(format!("{} exists; pass overwrite: true to replace it", path.display()));
            }
            let message = scoped(ws, &dim, Some(b), |ws| ws.export_selection(&path))?;
            Ok(json!({"done": message, "file": path.display().to_string()}))
        }
        "get_world_settings" => world_settings(ws, None),
        "set_world_settings" => world_settings(ws, Some(args)),
        "nbt_documents" => Ok(documents(ws)),
        "nbt_get" => nbt_get(ws, args),
        "nbt_set" => nbt_change(ws, args, false),
        "nbt_remove" => nbt_change(ws, args, true),
        "nbt_revert" => nbt_revert(ws, args),
        _ => Err(format!("unknown tool {name}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_is_read_and_written_in_pairs() {
        assert_eq!(unhex("0a ff10").unwrap(), [10, 255, 16]);
        assert_eq!(hex(&[10, 255]), "0a ff");
        assert!(unhex("abc").is_err() && unhex("zz").is_err());
        assert_eq!(array_bytes(&Tag::IntArray(vec![258])), Some((vec![0, 0, 1, 2], 4)));
    }

    #[test]
    fn block_specs_are_checked() {
        let s = parse_block("oak_stairs[facing=east]").unwrap();
        assert_eq!((s.name.as_str(), s.properties["facing"].as_str()), ("minecraft:oak_stairs", "east"));
        assert!(s.properties.contains_key("half"), "the other properties take their usual values");
        assert!(parse_block("oak_stair").unwrap_err().contains("minecraft:oak_stairs"));
        assert!(parse_block("oak_stairs[facing=up]").is_err());
        assert!(parse_block("stone[facing=east]").is_err());
    }

    #[test]
    fn paths_change_nested_tags() {
        let t = snbt("{a:{b:[1,2]}}").unwrap();
        let set = changed(&t, &steps("a/b[2]").unwrap(), Some(Tag::Int(3))).unwrap();
        assert_eq!(set.to_string(), snbt("{a:{b:[1,2,3]}}").unwrap().to_string());
        let gone = changed(&t, &steps("a/b/0").unwrap(), None).unwrap();
        assert_eq!(gone.to_string(), snbt("{a:{b:[2]}}").unwrap().to_string());
        assert!(changed(&t, &steps("a/c/d").unwrap(), Some(Tag::Int(1))).is_err());
    }

    #[test]
    fn rows_are_written_short() {
        assert_eq!(runs(&[1, 1, 1, 1, 0, 0, 2]), "4*1 0 0 2");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"Man"), "TWFu");
    }
}
