//! New chunks where a world has none, so there is somewhere to build: copies of one of the
//! world's own chunks (for its exact format) with everything taken out, then filled in layers.

use mctk_bedrock::{ChunkKey, ChunkTag, Dimension, Key};
use mctk_nbt::{Compound, List, NamedTag, Tag, TagType};
use serde_json::{Value, json};

use super::tools::{dimension, scoped};
use crate::edit::blocks::ChunkEdit;
use crate::edit::chunks::{Base, Editor};
use crate::edit::layer::JavaChunk;
use crate::workspace::Workspace;

/// The most chunks one call makes.
const MOST: i64 = 256;

/// One layer of the fill: a block from `bottom` up to `top`.
struct Layer {
    block: mctk_java::BlockState,
    bottom: i32,
    top: i32,
}

fn empty_list() -> Tag {
    Tag::List(List::new(TagType::End))
}

fn one_entry(v: Tag) -> Tag {
    let kind = if matches!(v, Tag::String(_)) { TagType::String } else { TagType::Compound };
    let palette = Tag::List(List::from_tags(kind, vec![v]).expect("one of a kind"));
    Tag::Compound(Compound::from([("palette".to_string(), palette)]))
}

/// A chunk of the same world with nothing in it, moved to (`x`, `z`). `None` for a form this
/// cannot empty.
fn emptied(mut root: NamedTag, x: i32, z: i32, biome: &str) -> Option<NamedTag> {
    let c = root.tag.as_compound_mut()?;
    if c.contains_key("Level") || !c.contains_key("sections") {
        return None;
    }
    c.insert("xPos".into(), Tag::Int(x));
    c.insert("zPos".into(), Tag::Int(z));
    c.insert("Status".into(), Tag::String("minecraft:full".into()));
    for gone in ["Heightmaps", "isLightOn", "below_zero_retrogen", "blending_data", "carving_mask", "CarvingMasks", "UpgradeData", "Entities"] {
        c.shift_remove(gone);
    }
    for list in ["block_entities", "block_ticks", "fluid_ticks", "PostProcessing"] {
        if c.contains_key(list) {
            c.insert(list.into(), empty_list());
        }
    }
    for n in ["InhabitedTime", "LastUpdate"] {
        c.insert(n.into(), Tag::Long(0));
    }
    let structures = Compound::from([("starts".to_string(), Tag::Compound(Compound::new())), ("References".to_string(), Tag::Compound(Compound::new()))]);
    c.insert("structures".into(), Tag::Compound(structures));
    let Some(Tag::List(sections)) = c.get("sections") else { return None };
    let air = Tag::Compound(Compound::from([("Name".to_string(), Tag::String("minecraft:air".into()))]));
    let sections: Vec<Tag> = sections
        .iter()
        .filter_map(Tag::as_compound)
        .map(|s| {
            let mut out = Compound::new();
            out.insert("Y".into(), s.get("Y").cloned().unwrap_or(Tag::Byte(0)));
            out.insert("block_states".into(), one_entry(air.clone()));
            out.insert("biomes".into(), one_entry(Tag::String(biome.to_string())));
            Tag::Compound(out)
        })
        .collect();
    c.insert("sections".into(), Tag::List(List::from_tags(TagType::Compound, sections).ok()?));
    Some(root)
}

/// Whether a console save has the region file a chunk belongs in (its map's fixed area).
fn console_region(save: &mctk_console::ConsoleSave, dim: i32, x: i32, z: i32) -> bool {
    save.archive.regions().iter().any(|r| r.0 == dim && r.1 == x.div_euclid(32) && r.2 == z.div_euclid(32))
}

/// A console chunk of the same save with nothing in it, at (`x`, `z`).
fn emptied_console(ed: &mut Editor, from: [i32; 2], x: i32, z: i32) -> Result<(), String> {
    let mut root = ed.console(from[0], from[1]).ok_or("the chunk to copy could not be read")?;
    let level = root.tag.as_compound_mut().and_then(|c| c.get_mut("Level")).and_then(Tag::as_compound_mut).ok_or("this save's chunks cannot be copied")?;
    level.insert("xPos".into(), Tag::Int(x));
    level.insert("zPos".into(), Tag::Int(z));
    for list in ["Entities", "TileEntities", "TileTicks"] {
        if level.contains_key(list) {
            level.insert(list.into(), empty_list());
        }
    }
    let id = ed.id(x, z);
    ed.layer.set_console(id, Some(root));
    let mut c = ChunkEdit::load(ed, x, z).ok_or("the new chunk could not be read back")?;
    let air = mctk_java::BlockState::air();
    for y in 0..256 {
        for bz in 0..16 {
            for bx in 0..16 {
                c.set(bx, y, bz, &air);
            }
        }
    }
    c.store(ed);
    Ok(())
}

/// The records a new Bedrock chunk starts with, copied from a chunk that exists.
fn bedrock_records(ed: &Editor, from: [i32; 2], dim: Dimension) -> Vec<(ChunkTag, Vec<u8>)> {
    let mut out = Vec::new();
    for tag in [ChunkTag::Version, ChunkTag::LegacyVersion, ChunkTag::Data3D, ChunkTag::Data2D] {
        let key = ChunkKey { x: from[0], z: from[1], dimension: dim, tag, subchunk: None }.encode();
        if let Some(v) = ed.bedrock(&key) {
            out.push((tag, v));
        }
    }
    // Finished: nothing left for the game to generate in it.
    out.push((ChunkTag::FinalizedState, 2i32.to_le_bytes().to_vec()));
    out
}

/// A chunk the dimension has, to copy the format from.
fn any_chunk(ed: &Editor) -> Option<[i32; 2]> {
    match &ed.base {
        Base::Bedrock { world, dim } => world.db.entries.keys().find_map(|k| match Key::decode(k) {
            Key::Chunk(c) if c.dimension == *dim && c.tag == ChunkTag::Version => Some([c.x, c.z]),
            _ => None,
        }),
        Base::Java { region_dir, .. } => std::fs::read_dir(region_dir).ok()?.flatten().find_map(|f| {
            let name = f.file_name().to_string_lossy().into_owned();
            let mut parts = name.strip_prefix("r.")?.strip_suffix(".mca")?.split('.').map(|p| p.parse::<i32>().ok());
            let (rx, rz) = (parts.next()??, parts.next()??);
            let region = mctk_anvil::Region::open(f.path()).ok()?;
            (0..32usize).flat_map(|z| (0..32usize).map(move |x| (x, z))).find_map(|(x, z)| {
                let root = region.read_chunk(x, z).ok().flatten()?;
                let full = root.tag.get("Status").and_then(Tag::as_str).is_some_and(|s| s.ends_with("full"));
                (full && root.tag.get("sections").is_some()).then(|| [rx * 32 + x as i32, rz * 32 + z as i32])
            })
        }),
        Base::Console { save, dim } => save.archive.regions().into_iter().filter(|r| r.0 == *dim).find_map(|(_, rx, rz, entry)| {
            let region = mctk_console::ConsoleRegion::parse(entry.data.clone()).ok()?;
            region.chunks().next().map(|(x, z)| [rx * 32 + x as i32, rz * 32 + z as i32])
        }),
    }
}

fn fill(ed: &mut Editor, x: i32, z: i32, layers: &[Layer]) -> Result<(), String> {
    if layers.is_empty() {
        return Ok(());
    }
    let mut c = ChunkEdit::load(ed, x, z).ok_or("the new chunk could not be read back")?;
    for l in layers {
        for y in l.bottom..=l.top {
            for bz in 0..16 {
                for bx in 0..16 {
                    c.set(bx, y, bz, &l.block);
                }
            }
        }
    }
    c.store(ed);
    Ok(())
}

pub fn create_chunks(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let corner = |key: &str| {
        let v = &args[key];
        let a = v.as_array().filter(|a| a.len() == 2 || a.len() == 3).ok_or(format!("`{key}` is a block position [x, z]"))?;
        let n = |i: usize| a[i].as_f64().filter(|n| n.abs() <= 3.0e7).map(|n| (n.floor() as i32).div_euclid(16)).ok_or(format!("`{key}` needs numbers"));
        Ok::<_, String>([n(0)?, n(a.len() - 1)?])
    };
    let (a, b) = (corner("from")?, corner("to")?);
    let (lo, hi) = ([a[0].min(b[0]), a[1].min(b[1])], [a[0].max(b[0]), a[1].max(b[1])]);
    let count = i64::from(hi[0] - lo[0] + 1) * i64::from(hi[1] - lo[1] + 1);
    if count > MOST {
        return Err(format!("{count} chunks is more than {MOST} in one call"));
    }
    let biome = args["biome"].as_str().unwrap_or("minecraft:plains");
    let biome = if biome.contains(':') { biome.to_string() } else { format!("minecraft:{biome}") };
    let mut layers = Vec::new();
    for l in args["layers"].as_array().into_iter().flatten() {
        let name = l["block"].as_str().ok_or("each layer needs a `block`")?;
        let bottom = l["from_y"].as_i64().ok_or("each layer needs `from_y`")? as i32;
        let top = l["to_y"].as_i64().map_or(bottom, |v| v as i32);
        layers.push(Layer { block: super::tools::parse_block(name)?, bottom: bottom.max(-64), top: top.min(319) });
    }
    let chunks: Vec<(i32, i32)> = (lo[1]..=hi[1]).flat_map(|z| (lo[0]..=hi[0]).map(move |x| (x, z))).collect();
    let mut out: Result<(usize, usize), String> = Err("nothing was made".into());
    scoped(ws, &dim, None, |ws| {
        ws.edit_step("AI new chunks", &chunks, false, |ed| {
            out = (|| {
                if let Base::Console { save, dim } = &ed.base
                    && chunks.iter().any(|&(x, z)| !console_region(save, *dim, x, z))
                {
                    return Err("part of that is outside the console world's area (see world_info for its range)".to_string());
                }
                let from = any_chunk(ed).ok_or("this dimension has no finished chunk to take the format from: visit it once in the game")?;
                let (mut made, mut there) = (0, 0);
                for &(x, z) in &chunks {
                    if ChunkEdit::load(ed, x, z).is_some() {
                        there += 1;
                        continue;
                    }
                    match &ed.base {
                        Base::Java { .. } => {
                            let root = ed.java(from[0], from[1]).and_then(|j| j.root).and_then(|r| emptied(r, x, z, &biome));
                            let root = root.ok_or("new chunks need a world saved by Java 1.18 or later")?;
                            let id = ed.id(x, z);
                            ed.layer.set_java(id, JavaChunk { root: Some(root), entities: None });
                        }
                        Base::Bedrock { dim, .. } => {
                            let dim = *dim;
                            let id = ed.id(x, z);
                            for (tag, v) in bedrock_records(ed, from, dim) {
                                let key = ed.bedrock_key(x, z, tag, None);
                                ed.layer.set_bedrock(id.clone(), key, Some(v));
                            }
                        }
                        Base::Console { .. } => emptied_console(ed, from, x, z)?,
                    }
                    fill(ed, x, z, &layers)?;
                    // (Its biome is new as well: the flat map and the sky look at it.)
                    let id = ed.id(x, z);
                    ed.layer.biomes.insert(id);
                    made += 1;
                }
                Ok((made, there))
            })();
            String::new()
        })
    })?;
    let (made, there) = out?;
    Ok(json!({"chunks_made": made, "already_there": there, "unsaved": "call save_world to write it"}))
}
