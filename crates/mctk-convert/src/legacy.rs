//! Java worlds from before Java 26.x: what the converters need to read
//! them.
//!
//! * Before 1.13 blocks are numeric ids with a data value, biomes a column of ids, and block
//!   entities, entities and items use short names (`Chest`, `Pig`) and `Damage` / `tag`.
//! * From 1.13 to 1.20.4 blocks are palettes but items still use `Count` and `tag`.
//!
//! Everything is turned into what the 26.x readers expect (palettes, `components`), and the
//! converters carry on as for a current world. The id tables come from `mctk-mapping`
//! (`legacy`).

use std::collections::HashMap;
use std::sync::OnceLock;

use indexmap::IndexMap;
use mctk_java::{BlockState, BlockStorage, Chunk, ChunkEra, PalettedContainer};
use mctk_mapping::legacy::legacy;
use mctk_mapping::mappings;
use mctk_nbt::{Compound, List, NamedTag, Tag, TagType};

use crate::java_bedrock::EditionReport;
use crate::java_items::{Notes, item_up};

/// First data version that stores items as `components` (1.20.5).
pub(crate) const DV_COMPONENTS: i32 = 3837;

// ----------------------------------------------------------------------- biomes

/// The biome ids a pre-1.18 chunk keeps beside its sections.
pub(crate) struct Biomes {
    ids: Vec<i32>,
    /// One id per block column (z * 16 + x), else one per 4x4x4 cell over the whole height.
    columns: bool,
    /// Bedrock biome ids rather than Java's pre-1.18 ones.
    bedrock: bool,
}

impl Biomes {
    /// The 256 biome bytes of a Bedrock `Data2D` record (after its 512-byte height map).
    pub(crate) fn from_bedrock_data2d(data: &[u8]) -> Option<Biomes> {
        let ids = data.get(512..768)?;
        Some(Biomes {
            ids: ids.iter().map(|b| *b as i32).collect(),
            columns: true,
            bedrock: true,
        })
    }
}

/// How many cells a chunk of 24 sections has: they begin at y -64 then.
const RAISED_CELLS: usize = 24 * 64;

/// Reads `Level.Biomes`: bytes or ints per column (1.0 - 1.14) or ints per cell (1.15 - 1.17).
pub(crate) fn read_biomes(root: &NamedTag) -> Option<Biomes> {
    let level = root.tag.get("Level")?;
    match level.get("Biomes")? {
        Tag::ByteArray(b) if b.len() == 256 => Some(Biomes {
            ids: b.iter().map(|v| *v as u8 as i32).collect(),
            columns: true,
            bedrock: false,
        }),
        Tag::IntArray(a) if a.len() == 256 => Some(Biomes {
            ids: a.clone(),
            columns: true,
            bedrock: false,
        }),
        // (More of them where a world of 1.17 was made as high as those of today.)
        Tag::IntArray(a) if matches!(a.len(), 1024 | RAISED_CELLS) => Some(Biomes {
            ids: a.clone(),
            columns: false,
            bedrock: false,
        }),
        _ => None,
    }
}

pub(crate) fn section_biomes(b: &Biomes, sy: i8, report: &mut EditionReport) -> PalettedContainer<String> {
    let mut palette: Vec<String> = Vec::new();
    let mut indices = vec![0u16; 64];
    let (low, top) = if b.ids.len() == RAISED_CELLS { (-4, 23) } else { (0, 15) };
    let section = (i32::from(sy) - low).clamp(0, top) as usize;
    for cy in 0..4usize {
        for cz in 0..4usize {
            for cx in 0..4usize {
                let at = if b.columns {
                    cz * 4 * 16 + cx * 4
                } else {
                    ((section * 4 + cy) * 4 + cz) * 4 + cx
                };
                let id = b.ids.get(at).copied().unwrap_or(1);
                // 255 is "not set": the game picks the biome when the chunk is next loaded.
                let found = if b.bedrock {
                    mappings().bedrock_biome_to_java(id)
                } else {
                    legacy().biome(id)
                };
                let name = found.unwrap_or_else(|| {
                    if id != 255 && id != -1 {
                        report.skip(&format!("biome id {id} (shown as plains)"), 1);
                    }
                    "minecraft:plains"
                });
                let slot = match palette.iter().position(|p| p == name) {
                    Some(i) => i,
                    None => {
                        palette.push(name.to_string());
                        palette.len() - 1
                    }
                };
                indices[(cy * 4 + cz) * 4 + cx] = slot as u16;
            }
        }
    }
    PalettedContainer { palette, indices }
}

// ----------------------------------------------------------------------- blocks

/// Block names older versions spelled differently from the current game.
const RENAMED_BLOCKS: [(&str, &str); 6] = [
    ("minecraft:grass_path", "minecraft:dirt_path"),
    ("minecraft:grass", "minecraft:short_grass"),
    ("minecraft:chain", "minecraft:iron_chain"),
    ("minecraft:sign", "minecraft:oak_sign"),
    ("minecraft:wall_sign", "minecraft:oak_wall_sign"),
    ("minecraft:cauldron", "minecraft:water_cauldron"),
];

/// What a block that the current game does not know by this name is called there.
pub(crate) fn renamed_block(old: &str) -> Option<&'static str> {
    RENAMED_BLOCKS.iter().find(|(name, _)| *name == old).map(|(_, new)| *new)
}

/// The other name of a block that has had two.
pub(crate) fn other_block_name(name: &str) -> Option<&'static str> {
    renamed_block(name).or_else(|| RENAMED_BLOCKS.iter().find(|(_, new)| *new == name).map(|(old, _)| *old))
}

/// Renames blocks a palette-era chunk spells the old way (only where the old name is not a
/// block the game has now).
fn rename_old_blocks(state: &mut BlockState) {
    let m = mappings();
    if m.is_known_java(state) {
        return;
    }
    let mut now = state.clone();
    if now.name.ends_with("_wall") {
        // (Until 1.15 a wall's side was there or not. Since then it says how high it is.)
        for side in ["north", "east", "south", "west"] {
            if let Some(v) = now.properties.get_mut(side) {
                *v = if v == "true" { "low" } else { "none" }.into();
            }
        }
    } else if now.name == "minecraft:cauldron" && now.properties.get("level").is_none_or(|l| l == "0") {
        now.properties.shift_remove("level");
    } else if let Some(new) = renamed_block(&state.name) {
        now.name = (*new).to_string();
    }
    if m.is_known_java(&now) {
        *state = now;
    }
}

/// The blocks of a chunk from before 1.13 by their numbers, as states. What the game worked out from the blocks beside one (what a fence joins,
/// a chest's halves, the corners of stairs, the other half of a door, how far leaves are from their tree) and what a block entity says about its
/// block is not in those numbers, and is worked out here. Gives what is left for the game to do at the edges.
fn read_numbers(chunk: &mut Chunk, tiles: &[Compound], report: &mut EditionReport) -> Option<Tag> {
    use crate::legacy_up::{UNKNOWN, as_its_tile_says, leaf_distances, sides_to_fix, state_at};

    let table = crate::legacy_tables::LegacyTables::get();
    let numbered = chunk.sections.iter().filter(|s| matches!(s.blocks, Some(BlockStorage::Legacy { .. }))).map(|s| i32::from(s.y));
    let (low, high) = numbered.fold((i32::MAX, i32::MIN), |(low, high), y| (low.min(y), high.max(y)));
    if low > high {
        return None;
    }
    let height = (high - low + 1) as usize * 16;
    let mut raw = vec![(0u16, 0u8); height * 256];
    for s in &chunk.sections {
        if let Some(BlockStorage::Legacy { ids, data }) = &s.blocks {
            let from = (i32::from(s.y) - low) as usize * 4096;
            raw[from..from + 4096].iter_mut().zip(ids.iter().copied().zip(data.iter().copied())).for_each(|(cell, block)| *cell = block);
        }
    }
    // (Numbers above 255 are blocks of mods.)
    let ids: Vec<u8> = raw.iter().map(|(id, _)| u8::try_from(*id).unwrap_or(0)).collect();
    let far = leaf_distances(&ids, height);
    let at = |x: i32, y: i32, z: i32| -> (u8, u8) {
        if !(0..16).contains(&x) || !(0..16).contains(&z) {
            return (UNKNOWN, 0);
        }
        if y < 0 || y as usize >= height {
            return (0, 0);
        }
        let i = (y as usize * 16 + z as usize) * 16 + x as usize;
        (ids[i], raw[i].1)
    };
    let place = |te: &Compound| Some((int_of(te, "x")? as i32 & 15, int_of(te, "y")? as i32 - low * 16, int_of(te, "z")? as i32 & 15));
    let said: HashMap<(i32, i32, i32), &Compound> = tiles.iter().filter_map(|te| Some((place(te)?, te))).collect();

    for section in &mut chunk.sections {
        if !matches!(section.blocks, Some(BlockStorage::Legacy { .. })) {
            continue;
        }
        let base = (i32::from(section.y) - low) as usize * 4096;
        let mut palette: IndexMap<BlockState, u16> = IndexMap::new();
        // (Where in the palette a block came out. Only for those that are what they are without looking around.)
        let mut made: HashMap<(u16, u8, u8), u16> = HashMap::new();
        let mut indices = Vec::with_capacity(4096);
        for i in base..base + 4096 {
            let (id, d) = raw[i];
            let key = (id, d, if matches!(id, 18 | 161) { far[i] } else { 0 });
            if let Some(p) = made.get(&key) {
                indices.push(*p);
                continue;
            }
            let (x, y, z) = ((i % 16) as i32, (i / 256) as i32, (i / 16 % 16) as i32);
            let looked = std::cell::Cell::new(false);
            let watched = |ax: i32, ay: i32, az: i32| {
                if (ax, ay, az) != (x, y, z) {
                    looked.set(true);
                }
                at(ax, ay, az)
            };
            let state = if id == 0 {
                BlockState::air()
            } else if legacy().block(id, d).is_none() {
                *report.unmapped.entry(format!("legacy block {id}:{d}")).or_insert(0) += 1;
                BlockState::air()
            } else {
                let mut st = state_at(table, &watched, x, y, z);
                match id {
                    18 | 161 => {
                        st.properties.insert("distance".into(), far[i].to_string());
                    }
                    25 | 140 | 144 | 176 | 177 => {
                        looked.set(true);
                        st = as_its_tile_says(id as u8, d, st, said.get(&(x, y, z)).copied());
                    }
                    _ => {}
                }
                mappings().complete_java(&st)
            };
            let next = palette.len() as u16;
            let p = *palette.entry(state).or_insert(next);
            indices.push(p);
            if !looked.get() {
                made.insert(key, p);
            }
        }
        section.blocks = Some(BlockStorage::Palette(PalettedContainer { palette: palette.into_keys().collect(), indices }));
    }
    sides_to_fix(&ids)
}

/// Whether what a block entity from before 1.13 says is in its block today: what is in a pot, and a note block's note.
pub(crate) fn is_in_the_block(be: &Compound) -> bool {
    matches!(be.get("id").and_then(Tag::as_str), Some("FlowerPot" | "minecraft:flower_pot" | "Music" | "minecraft:noteblock"))
}

/// Turns a chunk written by an older game into a palette chunk: numeric blocks become states,
/// old block names are renamed, and biomes are filled in from the chunk's biome ids. `tiles` are its block entities as they are in it. Gives what
/// the game has to be told to work out itself at the edges (`UpgradeData`), if anything.
pub(crate) fn modernize_chunk(chunk: &mut Chunk, biomes: Option<&Biomes>, tiles: &[Compound], report: &mut EditionReport) -> Option<Tag> {
    let mut left = None;
    if chunk.era == ChunkEra::Legacy {
        left = read_numbers(chunk, tiles, report);
    } else {
        // (1.13 called the smooth stone slab this.)
        let smooth = chunk.data_version.is_some_and(|v| v < 1901);
        // (And until 1.15 dust said only what is beside it.)
        let dust = chunk.data_version.is_some_and(|v| v < 2531);
        for section in &mut chunk.sections {
            if let Some(BlockStorage::Palette(p)) = &mut section.blocks {
                for state in &mut p.palette {
                    if smooth && state.name == "minecraft:stone_slab" {
                        state.name = "minecraft:smooth_stone_slab".into();
                    }
                    if dust && state.name == "minecraft:redstone_wire" {
                        crate::legacy_up::run_through(state);
                    }
                    rename_old_blocks(state);
                }
            }
        }
    }
    if let Some(b) = biomes {
        for section in &mut chunk.sections {
            if section.biomes.is_none() {
                section.biomes = Some(section_biomes(b, section.y, report));
            }
        }
    }
    left
}

/// Legacy beds are all one block; the colour is in the block entity. Renames the bed blocks
/// to their colour.
pub(crate) fn colour_beds(chunk: &mut Chunk, block_entities: &[Compound]) {
    for be in block_entities {
        if be.get("id").and_then(Tag::as_str) != Some("minecraft:bed") {
            continue;
        }
        let at = |k: &str| be.get(k).and_then(Tag::as_i64);
        let (Some(x), Some(y), Some(z), Some(color)) = (at("x"), at("y"), at("z"), at("color")) else {
            continue;
        };
        let Some(dye) = crate::block_entities_more::DYES.get(color.clamp(0, 15) as usize).copied() else {
            continue;
        };
        let Some(section) = chunk.sections.iter_mut().find(|s| s.y as i64 == y.div_euclid(16)) else {
            continue;
        };
        let Some(BlockStorage::Palette(p)) = &mut section.blocks else {
            continue;
        };
        let i = mctk_java::block_index(x.rem_euclid(16) as usize, y.rem_euclid(16) as usize, z.rem_euclid(16) as usize);
        let mut state = p.get(i).clone();
        if state.name.ends_with("_bed") {
            state.name = format!("minecraft:{dye}_bed");
            p.set(i, state);
        }
    }
}

/// Blocks of a Bedrock chunk from before 1.2.13 as a storage of today's: `at` gives the number and the data value of each, in Bedrock's order. A number
/// that was no block says so by its name, which nothing knows.
fn numbered_storage(at: impl Fn(usize) -> (u8, u8)) -> mctk_bedrock::BlockStorage {
    let named = |name: String| mctk_mapping::BedrockBlock { name, states: Compound::new() };
    let mut slots: HashMap<(u8, u8), u16> = HashMap::new();
    let mut palette = Vec::new();
    let indices = (0..4096).map(|i| {
        let (id, data) = at(i);
        *slots.entry((id, data)).or_insert_with(|| {
            let block = match id {
                0 => named("minecraft:air".into()),
                _ => mctk_mapping::legacy::legacy_bedrock_numeric(id.into(), data).unwrap_or_else(|| named(format!("Bedrock block number {id}"))),
            };
            let mut entry = mctk_mapping::in_newest(|| block.to_nbt());
            crate::settle::leave_joints_open(&mut entry);
            palette.push(entry);
            (palette.len() - 1) as u16
        })
    });
    let indices = indices.collect();
    mctk_bedrock::BlockStorage::new(palette, indices)
}

fn nibble_of(data: &[u8], i: usize) -> u8 {
    let b = data.get(i / 2).copied().unwrap_or(0);
    if i % 2 == 0 { b & 0x0f } else { b >> 4 }
}

/// A Bedrock subchunk from before 1.2.13: 4096 numbers, then their data values at half a byte each.
pub fn numbered_subchunk(body: &[u8]) -> mctk_bedrock::BlockStorage {
    let (ids, data) = body.split_at(body.len().min(4096));
    numbered_storage(|i| (ids.get(i).copied().unwrap_or(0), nibble_of(data, i)))
}

/// The eight sections of a `LegacyTerrain` record: a whole column of 128 blocks in height, the numbers first, then the data values.
pub fn numbered_terrain(body: &[u8]) -> Vec<(i8, mctk_bedrock::BlockStorage)> {
    let (ids, data) = body.split_at(body.len().min(32768));
    // (In both a column of blocks lies in one piece.)
    let place = |sy: i8, i: usize| (i >> 4) * 128 + sy as usize * 16 + (i & 15);
    (0..8i8).map(|sy| (sy, numbered_storage(|i| (ids.get(place(sy, i)).copied().unwrap_or(0), nibble_of(data, place(sy, i)))))).collect()
}

// ------------------------------------------------------------------------- items

/// Pre-1.13 enchantment ids.
const ENCHANTMENTS: [(i64, &str); 30] = [
    (0, "protection"),
    (1, "fire_protection"),
    (2, "feather_falling"),
    (3, "blast_protection"),
    (4, "projectile_protection"),
    (5, "respiration"),
    (6, "aqua_affinity"),
    (7, "thorns"),
    (8, "depth_strider"),
    (9, "frost_walker"),
    (10, "binding_curse"),
    (16, "sharpness"),
    (17, "smite"),
    (18, "bane_of_arthropods"),
    (19, "knockback"),
    (20, "fire_aspect"),
    (21, "looting"),
    (22, "sweeping_edge"),
    (32, "efficiency"),
    (33, "silk_touch"),
    (34, "unbreaking"),
    (35, "fortune"),
    (48, "power"),
    (49, "punch"),
    (50, "flame"),
    (51, "infinity"),
    (61, "luck_of_the_sea"),
    (62, "lure"),
    (70, "mending"),
    (71, "vanishing_curse"),
];

fn int_of(c: &Compound, key: &str) -> Option<i64> {
    c.get(key).and_then(Tag::as_i64)
}

fn string_list(items: Vec<Tag>) -> Tag {
    if items.is_empty() {
        return Tag::List(List::new(TagType::End));
    }
    Tag::List(List::from_tags(TagType::String, items).expect("strings"))
}

/// Enchantments from either spelling: `{id: 16s, lvl: 5s}` or `{id: "minecraft:sharpness", lvl: 5s}`.
fn enchantments(list: Option<&Tag>) -> Compound {
    let mut out = Compound::new();
    for e in list.and_then(Tag::as_list).into_iter().flat_map(List::iter) {
        let Some(e) = e.as_compound() else { continue };
        let name = match e.get("id") {
            Some(Tag::String(s)) => Some(s.trim_start_matches("minecraft:").to_string()),
            Some(t) => t
                .as_i64()
                .and_then(|n| ENCHANTMENTS.iter().find(|(i, _)| *i == n))
                .map(|(_, n)| (*n).to_string()),
            None => None,
        };
        if let Some(name) = name {
            out.insert(
                format!("minecraft:{name}"),
                Tag::Int(int_of(e, "lvl").unwrap_or(1) as i32),
            );
        }
    }
    out
}

/// `item_up`, with what it has to say in the report.
fn carry_over(stack: &Compound, report: &mut EditionReport) -> Compound {
    let mut notes = Notes::default();
    let up = item_up(stack, &mut notes);
    for (what, n) in &notes.0 {
        report.skip(what, *n as usize);
    }
    up
}

/// What an item from before 1.13 breaks or stands on in adventure mode, as 1.13 to 1.20.4 says it. A rule was about all that has its own name today:
/// `wool` about every color, `stone` also about granite, `bed` and `skull` about each of them.
pub(crate) fn rules_up(then: &List) -> Tag {
    static LAST: OnceLock<Option<mctk_registry::Registry>> = OnceLock::new();
    let mut now: Vec<Tag> = Vec::new();
    for rule in then.iter() {
        let name = rule.as_str().map(|n| if n.contains(':') { n.to_string() } else { format!("minecraft:{n}") }).unwrap_or_default();
        // (The game took the number of a block too.)
        let number = rule.as_str().and_then(|n| n.parse().ok()).or_else(|| legacy().block_number(&name));
        let kinds: Vec<Tag> = match number {
            // (What its block entity said: the color, whose head it is, what is in the pot.)
            Some(n @ (26 | 140 | 144 | 176 | 177)) => {
                let last = LAST.get_or_init(|| mctk_registry::builtin::java("1.12.2"));
                let all = last.iter().flat_map(|r| r.blocks.keys()).filter(|b| crate::java_numeric::numbers_then(b).first() == Some(&n));
                all.map(|b| Tag::String(b.clone())).collect()
            }
            Some(n) => legacy().kinds(n).iter().map(|k| Tag::String(k.to_string())).collect(),
            None => vec![rule.clone()],
        };
        for kind in kinds {
            if !now.contains(&kind) {
                now.push(kind);
            }
        }
    }
    Tag::List(List::from_tags(then.element_type(), now).expect("uniform"))
}

/// What an item from before 1.13 says about the block it becomes (`id` is the item's name of today), as 1.20.4 has it. What the block holds is
/// dealt with elsewhere.
pub(crate) fn block_said_then(held: &Compound, id: &str) -> Compound {
    let mut rest = held.clone();
    rest.shift_remove("Items");
    let block = match id {
        "minecraft:spawner" => "minecraft:mob_spawner",
        "minecraft:oak_sign" => "minecraft:sign",
        other => other,
    };
    if rest.insert("id".into(), Tag::String(block.into())).is_some() || rest.len() > 1 {
        crate::legacy_up::block_entity(&mut rest, &mut Notes::default());
    }
    if !held.contains_key("id") {
        rest.shift_remove("id");
    }
    rest
}

/// Converts an item from any older format to the 26.x one: `{id, count, components}`. `old_ids`
/// says whether string ids are pre-1.13 names. Returns `None` for empty stacks and items the
/// tables do not know.
pub(crate) fn upgrade_item(item: &Compound, old_ids: bool, report: &mut EditionReport) -> Option<Compound> {
    // Already current.
    if item.contains_key("components") && item.contains_key("count") {
        return Some(item.clone());
    }
    // (From 1.13 on an item is what its name says. Only what hangs on it is written another way since 1.20.5.)
    if let (false, Some(Tag::String(id))) = (old_ids, item.get("id")) {
        if id == "minecraft:air" {
            return None;
        }
        let mut up = Tag::Compound(carry_over(item, report));
        if let Some(newest) = mctk_mapping::newest_java() {
            let mut notes = Notes::default();
            crate::java_items::name_items(&mut up, newest, &mut notes);
            notes.0.iter().for_each(|(what, n)| report.skip(what, *n as usize));
        }
        return up.as_compound().cloned();
    }
    let l = legacy();
    let damage_top = int_of(item, "Damage");
    let tag = item.get("tag").and_then(Tag::as_compound);
    let damage = damage_top
        .or_else(|| tag.and_then(|t| int_of(t, "Damage")))
        .unwrap_or(0);
    let numeric = match item.get("id")? {
        // (1.8 and later read a number as text too.)
        Tag::String(s) if old_ids => s.parse::<u16>().ok().or_else(|| l.numeric_id(s)),
        Tag::String(_) => None,
        other => other.as_i64().map(|n| n as u16),
    };
    // An egg's mob is named beside it since 1.9, and in 1.8 a potion is what its damage says.
    let mob = tag.and_then(|t| t.get("EntityTag")).and_then(Tag::as_compound).and_then(mob_of_then);
    let egg = mob.as_ref().filter(|_| numeric == Some(383)).map(|m| format!("{m}_spawn_egg")).filter(|e| mctk_mapping::newest_java().is_some_and(|r| r.has_item(e)));
    let potion = (numeric == Some(373) && damage >= 0 && tag.is_none_or(|t| !t.contains_key("Potion"))).then(|| crate::legacy_up::potion(damage));
    let (id, exact) = match (numeric, item.get("id")) {
        _ if egg.is_some() => (egg.unwrap_or_default(), true),
        _ if potion.is_some() => (potion.as_ref().map_or("", |p| p.0).to_string(), true),
        (Some(n), _) => {
            let name = l.item(n, damage.max(0) as u16)?;
            (name.to_string(), l.item(n, 0) != Some(name) || damage == 0 || n == 355)
        }
        (None, Some(Tag::String(s))) => (s.clone(), false),
        _ => return None,
    };
    if id == "minecraft:air" {
        return None;
    }
    let count = int_of(item, "Count").or_else(|| int_of(item, "count")).unwrap_or(1);
    let mut out = Compound::new();
    if let Some(slot) = item.get("Slot") {
        out.insert("Slot".into(), slot.clone());
    }
    out.insert("id".into(), Tag::String(id.clone()));
    out.insert("count".into(), Tag::Int(count as i32));
    let mut c = Compound::new();
    // Tools keep their wear in the damage value (before 1.13, where an unknown value is wear).
    // (And a map its number.)
    if id == "minecraft:filled_map" {
        c.insert("minecraft:map_id".into(), Tag::Int(damage as i32));
    } else if damage > 0 && (!numeric.is_some() || !exact) {
        c.insert("minecraft:damage".into(), Tag::Int(damage as i32));
    }
    if let Some((_, kind)) = potion {
        c.insert("minecraft:potion_contents".into(), Tag::Compound(Compound::from([("potion".to_string(), Tag::String(kind))])));
    }
    if let Some(tag) = tag {
        let mut handled = vec!["Damage"];
        // What hangs on an item in the same way from 1.8 to 1.20.4, and what is somebody's own.
        let mut same = Compound::new();
        let ench = tag.get("Enchantments").or_else(|| tag.get("ench"));
        if ench.is_some() {
            handled.extend(["Enchantments", "ench"]);
            let e = enchantments(ench);
            if !e.is_empty() {
                c.insert("minecraft:enchantments".into(), Tag::Compound(e));
            }
        }
        if let Some(stored) = tag.get("StoredEnchantments") {
            handled.push("StoredEnchantments");
            c.insert("minecraft:stored_enchantments".into(), Tag::Compound(enchantments(Some(stored))));
        }
        if let Some(display) = tag.get("display").and_then(Tag::as_compound) {
            handled.push("display");
            if let Some(name) = display.get("Name") {
                c.insert("minecraft:custom_name".into(), name.clone());
            } else if let Some(key) = display.get("LocName") {
                c.insert("minecraft:custom_name".into(), Tag::Compound(Compound::from([("translate".to_string(), key.clone())])));
            }
            if let Some(Tag::List(lore)) = display.get("Lore") {
                let lines: Vec<Tag> = lore.iter().filter(|l| l.as_str().is_some()).cloned().collect();
                c.insert("minecraft:lore".into(), string_list(lines));
            }
            if let Some(color) = int_of(display, "color") {
                c.insert("minecraft:dyed_color".into(), Tag::Int(color as i32));
            }
            if let Some(color) = display.get("MapColor") {
                c.insert("minecraft:map_color".into(), color.clone());
            }
        }
        if let Some(Tag::String(p)) = tag.get("Potion") {
            handled.push("Potion");
            let mut pc = Compound::new();
            pc.insert("potion".into(), Tag::String(p.clone()));
            c.insert("minecraft:potion_contents".into(), Tag::Compound(pc));
        }
        // Shulker boxes (and other block items) carry their contents in `BlockEntityTag`.
        if let Some(bet) = tag.get("BlockEntityTag").and_then(Tag::as_compound) {
            handled.push("BlockEntityTag");
            let contents: Vec<Tag> = bet
                .get("Items")
                .and_then(Tag::as_list)
                .into_iter()
                .flat_map(List::iter)
                .filter_map(Tag::as_compound)
                .filter_map(|i| {
                    let slot = int_of(i, "Slot").unwrap_or(0) as i32;
                    let mut inner = upgrade_item(i, old_ids, report)?;
                    inner.shift_remove("Slot");
                    let mut entry = Compound::new();
                    entry.insert("slot".into(), Tag::Int(slot));
                    entry.insert("item".into(), Tag::Compound(inner));
                    Some(Tag::Compound(entry))
                })
                .collect();
            if !contents.is_empty() {
                c.insert(
                    "minecraft:container".into(),
                    Tag::List(List::from_tags(TagType::Compound, contents).expect("compounds")),
                );
            }
            let mut rest = block_said_then(bet, &id);
            // (The colors on a banner and a shield are counted from black until 1.12. What color a banner is itself says its damage.)
            if matches!(numeric, Some(425 | 442)) {
                rest.shift_remove("Patterns");
                rest.shift_remove("Base");
                let mut held = bet.clone();
                crate::java_numeric::old_pattern_colours(&mut held);
                if let Some(Tag::List(l)) = held.get("Patterns") {
                    c.insert("minecraft:banner_patterns".into(), crate::java_entities::patterns_up(l));
                }
                if numeric == Some(442)
                    && let Some(dye) = int_of(bet, "Base").and_then(|n| crate::java_items::DYES.get(usize::try_from(15 - n).ok()?).copied())
                {
                    c.insert("minecraft:base_color".into(), Tag::String(dye.to_string()));
                }
            }
            if !rest.is_empty() {
                same.insert("BlockEntityTag".into(), Tag::Compound(rest));
            }
        }
        // Spawn eggs name their entity in `EntityTag`. (An armor stand need not say that it is one.)
        let mut said = tag.get("EntityTag").and_then(Tag::as_compound).cloned();
        if let Some(stand) = said.as_mut().filter(|_| id == "minecraft:armor_stand") {
            stand.entry("id".into()).or_insert_with(|| Tag::String(id.clone()));
        }
        if let Some(mut said) = said.filter(|e| e.contains_key("id")) {
            handled.push("EntityTag");
            let bare = crate::java_entities::bare_on_purpose(&mut said);
            let mut entity = upgrade_entity(&said, old_ids, report);
            entity.extend(bare);
            if let Some(mob) = mob.filter(|_| old_ids) {
                entity.insert("id".into(), Tag::String(mob));
            }
            c.insert("minecraft:entity_data".into(), Tag::Compound(entity));
        }
        for (key, v) in tag.iter().filter(|(k, _)| !handled.contains(&k.as_str())) {
            let v = match (key.as_str(), v) {
                ("CanDestroy" | "CanPlaceOn", Tag::List(l)) => rules_up(l),
                _ => v.clone(),
            };
            same.insert(key.clone(), v);
        }
        let up = carry_over(&Compound::from([("id".to_string(), Tag::String(id.clone())), ("tag".to_string(), Tag::Compound(same))]), report);
        for (key, v) in up.get("components").and_then(Tag::as_compound).into_iter().flatten() {
            // (What a potion is, is said already.)
            match (c.get_mut(key), v) {
                (Some(Tag::Compound(there)), Tag::Compound(more)) => there.extend(more.clone()),
                _ => drop(c.insert(key.clone(), v.clone())),
            }
        }
    }
    if !c.is_empty() {
        out.insert("components".into(), Tag::Compound(c));
    }
    Some(out)
}

fn upgrade_items(list: &Tag, old_ids: bool, report: &mut EditionReport) -> Tag {
    let items: Vec<Tag> = list
        .as_list()
        .into_iter()
        .flat_map(List::iter)
        .filter_map(Tag::as_compound)
        .filter_map(|i| upgrade_item(i, old_ids, report))
        .map(Tag::Compound)
        .collect();
    if items.is_empty() {
        return Tag::List(List::new(TagType::End));
    }
    Tag::List(List::from_tags(TagType::Compound, items).expect("compounds"))
}

// ---------------------------------------------------------------- block entities

/// Pre-1.11 block entity ids.
const OLD_BLOCK_ENTITIES: [(&str, &str); 26] = [
    // (Until 1.12.)
    ("minecraft:noteblock", "minecraft:note_block"),
    ("Airportal", "minecraft:end_portal"),
    ("Banner", "minecraft:banner"),
    ("Beacon", "minecraft:beacon"),
    ("Bed", "minecraft:bed"),
    ("Cauldron", "minecraft:brewing_stand"),
    ("Chest", "minecraft:chest"),
    ("Comparator", "minecraft:comparator"),
    ("Control", "minecraft:command_block"),
    ("DLDetector", "minecraft:daylight_detector"),
    ("Dropper", "minecraft:dropper"),
    ("EnchantTable", "minecraft:enchanting_table"),
    ("EndGateway", "minecraft:end_gateway"),
    ("EnderChest", "minecraft:ender_chest"),
    ("FlowerPot", "minecraft:flower_pot"),
    ("Furnace", "minecraft:furnace"),
    ("Hopper", "minecraft:hopper"),
    ("MobSpawner", "minecraft:mob_spawner"),
    ("Music", "minecraft:note_block"),
    ("Piston", "minecraft:piston"),
    ("RecordPlayer", "minecraft:jukebox"),
    ("Sign", "minecraft:sign"),
    ("Skull", "minecraft:skull"),
    ("Structure", "minecraft:structure_block"),
    ("Trap", "minecraft:dispenser"),
    ("Shulker", "minecraft:shulker_box"),
];

/// Upgrades a block entity: old ids are renamed, its items converted, a spawner's mobs brought up to date, and what it says (a sign's lines, a
/// name, a banner's patterns, whose head it is) is written as today. `old` is true for pre-1.13 chunks.
pub(crate) fn upgrade_block_entity(be: &Compound, old: bool, report: &mut EditionReport) -> Compound {
    let mut out = be.clone();
    if let Some(id) = be.get("id").and_then(Tag::as_str) {
        if let Some((_, new)) = OLD_BLOCK_ENTITIES.iter().find(|(o, _)| *o == id) {
            out.insert("id".into(), Tag::String((*new).into()));
        }
    }
    if let Some(items) = be.get("Items") {
        out.insert("Items".into(), upgrade_items(items, old, report));
    }
    for key in ["RecordItem", "Item", "Book", "item"] {
        if let Some(item) = be.get(key).and_then(Tag::as_compound) {
            match upgrade_item(item, old, report) {
                Some(i) => out.insert(key.into(), Tag::Compound(i)),
                None => out.shift_remove(key),
            };
        }
    }
    spawner_up(&mut out, &mut |mob| {
        *mob = upgrade_entity(mob, old, report);
        true
    });
    crate::java_entities::bees(&mut out, crate::java_entities::Form::Modern, &mut |bee| *bee = upgrade_entity(bee, old, report));
    // (Names were plain text, and a banner's colors counted from black.)
    let name = if old { out.shift_remove("CustomName") } else { None };
    if old {
        crate::java_numeric::old_pattern_colours(&mut out);
    }
    crate::java_entities::block_entity_up(&mut out);
    if let Some(name) = name.filter(|n| n.as_str().is_some_and(|n| !n.is_empty())) {
        out.insert("CustomName".into(), name);
    }
    out
}

/// A spawner in the shape it has since 1.18, with each of its mobs through `up`. One that `up` says no to is left out.
pub(crate) fn spawner_up(te: &mut Compound, up: &mut dyn FnMut(&mut Compound) -> bool) {
    // One of 1.8 names its mob beside what the mob is like.
    if let Some(name) = te.shift_remove("EntityId") {
        let mut mob = te.get("SpawnData").and_then(Tag::as_compound).cloned().unwrap_or_default();
        mob.entry("id".into()).or_insert(name);
        te.insert("SpawnData".into(), Tag::Compound(mob));
    }
    if let Some(Tag::List(l)) = te.get_mut("SpawnPotentials") {
        for p in l.iter_mut().filter_map(Tag::as_compound_mut) {
            if let Some(name) = p.shift_remove("Type") {
                let mut mob = p.shift_remove("Properties").and_then(|t| t.as_compound().cloned()).unwrap_or_default();
                mob.insert("id".into(), name);
                p.insert("Entity".into(), Tag::Compound(mob));
            }
        }
    }
    crate::java_java::spawner_shape(te, true);
    let mut keeps = |data: Option<&mut Tag>| data.and_then(|d| d.as_compound_mut()?.get_mut("entity")?.as_compound_mut()).is_none_or(&mut *up);
    if !keeps(te.get_mut("SpawnData")) {
        te.shift_remove("SpawnData");
    }
    if let Some(Tag::List(l)) = te.get_mut("SpawnPotentials") {
        let mut kept = Vec::new();
        for p in l.iter().filter_map(Tag::as_compound) {
            let mut p = p.clone();
            if keeps(p.get_mut("data")) {
                kept.push(Tag::Compound(p));
            }
        }
        *l = List::from_tags(TagType::Compound, kept).expect("compounds");
    }
}

// ---------------------------------------------------------------------- entities

/// What a mob or a thing of before 1.18 is called today. (Until 1.10 a type beside the id told the horses and the undead apart, until 1.4 the
/// minecarts, and until 1.21.1 the boats.)
pub(crate) fn mob_of_then(e: &Compound) -> Option<String> {
    let id = e.get("id").and_then(Tag::as_str)?;
    let kind = |k: &str| int_of(e, k).unwrap_or(0);
    let name = match id {
        "EntityHorse" => ["horse", "donkey", "mule", "zombie_horse", "skeleton_horse"].get(kind("Type") as usize).copied().unwrap_or("horse"),
        "Minecart" => ["minecart", "chest_minecart", "furnace_minecart"].get(kind("Type") as usize).copied().unwrap_or("minecart"),
        "Skeleton" if kind("SkeletonType") == 1 => "wither_skeleton",
        "Skeleton" if kind("SkeletonType") == 2 => "stray",
        "Zombie" if kind("ZombieType") == 6 => "husk",
        "Zombie" if kind("ZombieType") > 0 || kind("IsVillager") == 1 => "zombie_villager",
        "Guardian" if kind("Elder") == 1 => "elder_guardian",
        "Ozelot" | "minecraft:ocelot" if (1..=3).contains(&kind("CatType")) => "cat",
        "Boat" | "minecraft:boat" | "minecraft:chest_boat" => {
            let wood = e.get("Type").and_then(Tag::as_str).unwrap_or("oak");
            let (chest, boat) = (if id == "minecraft:chest_boat" { "_chest" } else { "" }, if wood == "bamboo" { "raft" } else { "boat" });
            return Some(format!("minecraft:{wood}{chest}_{boat}"));
        }
        _ => return legacy().entity(id).map(str::to_string).or_else(|| crate::legacy_up::entity_id(id)),
    };
    Some(format!("minecraft:{name}"))
}

/// Villagers' jobs, and the two numbers (profession, career) that said them until 1.13.
pub(crate) const JOBS: [(&str, i32, i32); 13] = [
    ("farmer", 0, 1),
    ("fisherman", 0, 2),
    ("shepherd", 0, 3),
    ("fletcher", 0, 4),
    ("librarian", 1, 1),
    ("cartographer", 1, 2),
    ("cleric", 2, 1),
    ("armorer", 3, 1),
    ("weaponsmith", 3, 2),
    ("toolsmith", 3, 3),
    ("butcher", 4, 1),
    ("leatherworker", 4, 2),
    ("nitwit", 5, 1),
];

/// A block that something from before 1.13 holds or is made of, by its number or its name of then and its data.
fn block_of_then(block: &Tag, data: i64) -> Option<Tag> {
    let number = match block {
        Tag::String(name) => name.parse().ok().or_else(|| legacy().block_number(name))?,
        other => u16::try_from(other.as_i64()?).ok()?,
    };
    legacy().block(number, (data & 15) as u8).filter(|b| !b.is_air()).map(BlockState::to_named_compound)
}

/// Upgrades an entity and what rides on it: its name, what it wears, holds, carries and sells, its job, whose it is, its strengths and effects.
/// `old` is true for pre-1.13 chunks.
pub(crate) fn upgrade_entity(e: &Compound, old: bool, report: &mut EditionReport) -> Compound {
    let then = crate::legacy_up::mount_first(e.clone());
    let mut out = then.clone();
    if let Some(id) = mob_of_then(&then) {
        out.insert("id".into(), Tag::String(id));
    }
    let id = out.get("id").and_then(Tag::as_str).unwrap_or_default().to_string();
    for key in ["Items", "Inventory"] {
        if let Some(items) = then.get(key) {
            out.insert(key.into(), upgrade_items(items, old, report));
        }
    }
    for key in ["Item", "SaddleItem", "ArmorItem", "DecorItem", "Trident"] {
        if let Some(item) = then.get(key).and_then(Tag::as_compound) {
            match upgrade_item(item, old, report) {
                Some(i) => out.insert(key.into(), Tag::Compound(i)),
                None => out.shift_remove(key),
            };
        }
    }
    // What it wears: each piece in its place, also beside empty ones. (1.8 has one list, the hand first.)
    let worn = |stacks: &[Option<&Tag>], report: &mut EditionReport| {
        let up = stacks.iter().map(|t| Tag::Compound(t.and_then(Tag::as_compound).and_then(|i| upgrade_item(i, old, report)).unwrap_or_default())).collect();
        Tag::List(List::from_tags(TagType::Compound, up).expect("compounds"))
    };
    for key in ["HandItems", "ArmorItems"] {
        if let Some(Tag::List(l)) = then.get(key) {
            out.insert(key.into(), worn(&l.iter().map(Some).collect::<Vec<_>>(), report));
        }
    }
    if let Some(Tag::List(l)) = then.get("Equipment") {
        out.shift_remove("Equipment");
        out.insert("HandItems".into(), worn(&[l.get(0), None], report));
        out.insert("ArmorItems".into(), worn(&[l.get(1), l.get(2), l.get(3), l.get(4)], report));
    }
    let mut trades = 0;
    if let Some(Tag::List(recipes)) = out.get_mut("Offers").and_then(|o| o.as_compound_mut()?.get_mut("Recipes")) {
        let kept: Vec<Tag> = recipes
            .iter()
            .filter_map(Tag::as_compound)
            .filter_map(|r| {
                let mut r = r.clone();
                for key in ["buy", "buyB", "sell"] {
                    match r.get(key).and_then(Tag::as_compound).and_then(|i| upgrade_item(i, old, report)) {
                        Some(i) => r.insert(key.into(), Tag::Compound(i)),
                        None => r.shift_remove(key),
                    };
                }
                (r.contains_key("buy") && r.contains_key("sell")).then_some(Tag::Compound(r))
            })
            .collect();
        trades = kept.len() as i64;
        *recipes = List::from_tags(TagType::Compound, kept).expect("compounds");
    }
    if matches!(id.as_str(), "minecraft:villager" | "minecraft:zombie_villager") && !out.contains_key("VillagerData") {
        // (What a zombie was before is said in 1.9 beside it and in 1.10 with its kind.)
        let number = int_of(&then, "Profession").or_else(|| int_of(&then, "VillagerProfession")).or_else(|| int_of(&then, "ZombieType").map(|t| t - 1));
        let career = int_of(&then, "Career").unwrap_or(0);
        let of_it = |c: Option<i64>| JOBS.iter().find(|(_, p, k)| Some(i64::from(*p)) == number && c.is_none_or(|c| c == i64::from(*k)));
        if let Some((job, _, _)) = of_it(Some(career)).or_else(|| of_it(None)) {
            // (One with trades must be of a level that shows them, two a level.)
            let level = int_of(&then, "CareerLevel").filter(|l| *l > 1).unwrap_or(trades / 2).clamp(1, 5);
            let data = Compound::from([
                ("profession".to_string(), Tag::String(format!("minecraft:{job}"))),
                ("level".to_string(), Tag::Int(level as i32)),
                ("type".to_string(), Tag::String("minecraft:plains".into())),
            ]);
            out.insert("VillagerData".into(), Tag::Compound(data));
            out.entry("Xp".into()).or_insert(Tag::Int([0, 10, 50, 100, 150][level as usize - 1]));
        }
        for key in ["Profession", "Career", "CareerLevel", "VillagerProfession"] {
            out.shift_remove(key);
        }
    }
    let mut name = None;
    if old {
        let mut block = |keys: &[&str], data: &str, now: &str| {
            let state = keys.iter().find_map(|k| then.get(*k)).and_then(|b| block_of_then(b, int_of(&then, data).unwrap_or(0)));
            keys.iter().chain([&data]).for_each(|k| drop(out.shift_remove(*k)));
            if let Some(state) = state {
                out.insert(now.into(), state);
            }
        };
        match id.as_str() {
            "minecraft:falling_block" => block(&["Block", "TileID", "Tile"], "Data", "BlockState"),
            "minecraft:enderman" => block(&["carried"], "carriedData", "carriedBlockState"),
            _ if then.contains_key("DisplayTile") => block(&["DisplayTile"], "DisplayData", "DisplayState"),
            // (Its collar's color counted from black.)
            "minecraft:wolf" => {
                if let Some(c) = int_of(&then, "CollarColor") {
                    out.insert("CollarColor".into(), Tag::Byte(15 - c.clamp(0, 15) as i8));
                }
            }
            "minecraft:item_frame" | "minecraft:painting" => {
                crate::legacy_up::hang(&mut out);
                // An item frame's horizontal facing (south, west, north, east) became a 3D one.
                if let (Some(f), "minecraft:item_frame") = (int_of(&out, "Facing"), id.as_str()) {
                    out.insert("Facing".into(), Tag::Byte([3, 4, 2, 5][f.rem_euclid(4) as usize]));
                }
            }
            _ => {}
        }
        // (Names were plain text.)
        name = out.shift_remove("CustomName");
    }
    let mut notes = Notes::default();
    crate::legacy_up::living(&mut out, &mut notes);
    let name = name.or_else(|| out.shift_remove("CustomName").map(|n| n.as_str().map_or(n.clone(), crate::java_text::json_to_nbt)));
    if let Some(name) = name.filter(|n| n.as_str() != Some("")) {
        out.insert("CustomName".into(), name);
    }
    if let Some(Tag::List(l)) = out.get("Passengers") {
        let riders = l.iter().filter_map(Tag::as_compound).map(|r| Tag::Compound(upgrade_entity(r, old, report))).collect();
        out.insert("Passengers".into(), Tag::List(List::from_tags(TagType::Compound, riders).expect("compounds")));
    }
    crate::java_entities::entity_up(&mut out, &id, false, &mut notes);
    crate::java_entities::chest_slots(&mut out, &id, -2);
    for (what, n) in &notes.0 {
        report.skip(what, *n as usize);
    }
    out
}

/// A player from before 1.16 (of the `DataVersion` `version`) as the newest version has them. (Their own file is brought up to date by the game
/// itself, better than here: this is for the copy of the host in a `level.dat` that cannot do without one, and for the other editions.)
pub(crate) fn upgrade_player(p: &Compound, version: i32, report: &mut EditionReport) -> Compound {
    let old = version <= crate::java_numeric::LAST_NUMERIC;
    let mut then = p.clone();
    if BEDS_BY_DAMAGE.contains(&version.into()) {
        beds_of_1_12(&mut then);
    }
    // (In 1.8 a player holds what they sit on.)
    then.shift_remove("Riding");
    let mut out = upgrade_entity(&then, old, report);
    if let Some(items) = then.get("EnderItems") {
        out.insert("EnderItems".into(), upgrade_items(items, old, report));
    }
    for key in ["ShoulderEntityLeft", "ShoulderEntityRight"] {
        if let Some(parrot) = then.get(key).and_then(Tag::as_compound).filter(|c| !c.is_empty()) {
            out.insert(key.into(), Tag::Compound(upgrade_entity(parrot, old, report)));
        }
    }
    if let Some(Tag::Compound(seat)) = out.get_mut("RootVehicle") {
        if let Some(Tag::Compound(mount)) = seat.get_mut("Entity") {
            *mount = upgrade_entity(mount, old, report);
        }
        // (Which of them carries the player.)
        if let (Some(most), Some(least)) = (int_of(seat, "AttachMost"), int_of(seat, "AttachLeast")) {
            seat.shift_remove("AttachMost");
            seat.shift_remove("AttachLeast");
            seat.insert("Attach".into(), crate::legacy_up::uuid_tag(most, least));
        }
    }
    if let Some(d) = int_of(&then, "Dimension") {
        out.insert("Dimension".into(), Tag::String(crate::legacy_up::dimension_name(d).into()));
    }
    out
}

/// Until 1.12 the western or northern half of a double chest held its first three rows, since then the right one does. So the halves of those that
/// face north or east change what they hold, on the way up and on the way down.
pub(crate) fn turn_chest_rows<'a>(state: impl Fn(i32, i32, i32) -> Option<&'a BlockState>, tiles: &mut [Compound]) {
    let place = |c: &Compound| Some((int_of(c, "x")? as i32, int_of(c, "y")? as i32, int_of(c, "z")? as i32));
    let at: HashMap<(i32, i32, i32), usize> = tiles.iter().enumerate().filter_map(|(i, c)| Some((place(c)?, i))).collect();
    let chest = |x: i32, y: i32, z: i32| state(x, y, z).filter(|b| matches!(b.name.as_str(), "minecraft:chest" | "minecraft:trapped_chest"));
    let said = |b: &'a BlockState, key: &str| b.properties.get(key).map_or("", String::as_str);
    for (&(x, y, z), &one) in &at {
        let Some(left) = chest(x, y, z) else { continue };
        let (bx, bz) = match (said(left, "type"), said(left, "facing")) {
            ("left", "north") => (x + 1, z),
            ("left", "east") => (x, z + 1),
            _ => continue,
        };
        let pair = chest(bx, y, bz).is_some_and(|b| b.name == left.name && said(b, "type") == "right");
        let Some(&other) = at.get(&(bx, y, bz)).filter(|_| pair) else { continue };
        for key in ["Items", "LootTable", "LootTableSeed"] {
            let (a, b) = (tiles[one].shift_remove(key), tiles[other].shift_remove(key));
            tiles[one].extend(b.map(|b| (key.to_string(), b)));
            tiles[other].extend(a.map(|a| (key.to_string(), a)));
        }
    }
}

/// The chests of a chunk from before 1.13 as today: a trapped one has a name of its own, and the rows are in the other half (see `turn_chest_rows`).
pub(crate) fn chests_of_today<'a>(state: impl Fn(i32, i32, i32) -> Option<&'a BlockState>, tiles: &mut [Compound]) {
    for c in tiles.iter_mut().filter(|c| c.get("id").and_then(Tag::as_str) == Some("minecraft:chest")) {
        let (Some(x), Some(y), Some(z)) = (int_of(c, "x"), int_of(c, "y"), int_of(c, "z")) else { continue };
        if state(x as i32, y as i32, z as i32).is_some_and(|b| b.name == "minecraft:trapped_chest") {
            c.insert("id".into(), Tag::String("minecraft:trapped_chest".into()));
        }
    }
    turn_chest_rows(state, tiles);
}

/// The versions in which a bed's damage is its color (1.12 to 1.12.2).
pub(crate) const BEDS_BY_DAMAGE: std::ops::Range<i64> = 1139..1451;

/// A white bed of 1.12 is the one without a damage. Until 1.11 that was the only one, and red, and so the tables read it.
pub(crate) fn beds_of_1_12(c: &mut Compound) {
    if c.get("id").and_then(Tag::as_str) == Some("minecraft:bed") && c.contains_key("Count") && int_of(c, "Damage").unwrap_or(0) == 0 {
        c.insert("id".into(), Tag::String("minecraft:white_bed".into()));
    }
    for t in c.values_mut() {
        match t {
            Tag::Compound(c) => beds_of_1_12(c),
            Tag::List(l) => l.iter_mut().filter_map(Tag::as_compound_mut).for_each(beds_of_1_12),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Tag {
        Tag::String(v.into())
    }

    #[test]
    fn old_items_become_components() {
        let mut ench = Compound::new();
        ench.insert("id".into(), Tag::Short(16));
        ench.insert("lvl".into(), Tag::Short(5));
        let mut display = Compound::new();
        display.insert("Name".into(), s("Slayer"));
        let mut tag = Compound::new();
        tag.insert("ench".into(), Tag::List(List::from_tags(TagType::Compound, vec![Tag::Compound(ench)]).unwrap()));
        tag.insert("display".into(), Tag::Compound(display));
        let mut item = Compound::new();
        item.insert("id".into(), Tag::Short(276));
        item.insert("Damage".into(), Tag::Short(12));
        item.insert("Count".into(), Tag::Byte(1));
        item.insert("Slot".into(), Tag::Byte(4));
        item.insert("tag".into(), Tag::Compound(tag));
        let mut report = EditionReport::default();
        let up = upgrade_item(&item, true, &mut report).unwrap();
        assert_eq!(up.get("id").and_then(Tag::as_str), Some("minecraft:diamond_sword"));
        assert_eq!(up.get("count"), Some(&Tag::Int(1)));
        assert_eq!(up.get("Slot"), Some(&Tag::Byte(4)));
        let c = up.get("components").and_then(Tag::as_compound).unwrap();
        assert_eq!(c.get("minecraft:damage"), Some(&Tag::Int(12)));
        assert_eq!(c.get("minecraft:custom_name").and_then(Tag::as_str), Some("Slayer"));
        let e = c.get("minecraft:enchantments").and_then(Tag::as_compound).unwrap();
        assert_eq!(e.get("minecraft:sharpness"), Some(&Tag::Int(5)));
        // The upgraded item converts with the current codec.
        let bedrock = crate::item_codec::java_to_bedrock(&up, None, &mut crate::item_codec::Notes::default()).unwrap();
        assert_eq!(bedrock.get("tag").and_then(|t| t.get("Damage")).and_then(Tag::as_i64), Some(12));
        assert!(report.skipped.is_empty());
    }

    #[test]
    fn a_double_chests_rows_change_halves() {
        let half = |facing: &str, side: &str| BlockState::new("minecraft:chest").with("facing", facing).with("type", side).with("waterlogged", "false");
        for (facing, partner, turned) in [("north", (9, 4), true), ("east", (8, 5), true), ("south", (7, 4), false), ("west", (8, 3), false)] {
            let (left, right) = (half(facing, "left"), half(facing, "right"));
            let state = |x: i32, y: i32, z: i32| match (x, y, z) {
                (8, 64, 4) => Some(&left),
                (x, 64, z) if (x, z) == partner => Some(&right),
                _ => None,
            };
            let tile = |(x, z): (i32, i32), held: &str| c(vec![("id", s("minecraft:chest")), ("x", Tag::Int(x)), ("y", Tag::Int(64)), ("z", Tag::Int(z)), ("Items", s(held))]);
            let mut tiles = [tile((8, 4), "left"), tile(partner, "right")];
            let held = |tiles: &[Compound; 2]| [0, 1].map(|i| tiles[i].get("Items").and_then(Tag::as_str).unwrap().to_string());
            turn_chest_rows(state, &mut tiles);
            assert_eq!(held(&tiles), if turned { ["right", "left"] } else { ["left", "right"] }, "{facing}");
            turn_chest_rows(state, &mut tiles);
            assert_eq!(held(&tiles), ["left", "right"], "{facing}");
        }
        // A trapped chest was a chest like any other in what is saved beside the block.
        let trapped = BlockState::new("minecraft:trapped_chest").with("facing", "north").with("type", "single");
        let mut tiles = [c(vec![("id", s("minecraft:chest")), ("x", Tag::Int(1)), ("y", Tag::Int(2)), ("z", Tag::Int(3))])];
        chests_of_today(|_, _, _| Some(&trapped), &mut tiles);
        assert_eq!(tiles[0].get("id"), Some(&s("minecraft:trapped_chest")));
    }

    #[test]
    fn a_water_bottle_of_1_8_holds_water() {
        let bottle = c(vec![("id", s("minecraft:potion")), ("Count", Tag::Byte(1)), ("Damage", Tag::Short(0))]);
        let up = upgrade_item(&bottle, true, &mut EditionReport::default()).unwrap();
        let holds = up.get("components").and_then(|c| c.get("minecraft:potion_contents")).and_then(|p| p.get("potion"));
        assert_eq!((up.get("id"), holds), (Some(&s("minecraft:potion")), Some(&s("minecraft:water"))));
    }

    #[test]
    fn beds_of_1_12_keep_their_color() {
        let bed = |damage: i16| c(vec![("id", s("minecraft:bed")), ("Count", Tag::Byte(1)), ("Damage", Tag::Short(damage))]);
        let mut chest = c(vec![("id", s("minecraft:chest")), ("Items", stacks(vec![bed(0), bed(14), bed(3)]))]);
        beds_of_1_12(&mut chest);
        let up = upgrade_block_entity(&chest, true, &mut EditionReport::default());
        let names: Vec<_> = up.get("Items").and_then(Tag::as_list).unwrap().iter().filter_map(|i| i.get("id")?.as_str()).collect();
        assert_eq!(names, ["minecraft:white_bed", "minecraft:red_bed", "minecraft:light_blue_bed"]);
    }

    #[test]
    fn a_number_as_text_is_the_item() {
        for (id, damage, now) in [("4", 0, "cobblestone"), ("5", 1, "spruce_planks"), ("35", 5, "lime_wool")] {
            let item = Compound::from([("id".to_string(), s(id)), ("Damage".to_string(), Tag::Short(damage)), ("Count".to_string(), Tag::Byte(1))]);
            let up = upgrade_item(&item, true, &mut EditionReport::default()).unwrap();
            assert_eq!(up.get("id"), Some(&s(&format!("minecraft:{now}"))));
        }
    }

    #[test]
    fn variants_use_the_damage_value_not_wear() {
        let mut item = Compound::new();
        item.insert("id".into(), s("minecraft:wool"));
        item.insert("Damage".into(), Tag::Short(5));
        item.insert("Count".into(), Tag::Byte(3));
        let up = upgrade_item(&item, true, &mut EditionReport::default()).unwrap();
        assert_eq!(up.get("id").and_then(Tag::as_str), Some("minecraft:lime_wool"));
        assert!(up.get("components").is_none());
    }

    /// What came with Java 1.8 to 1.12 is kept, as what it is today.
    #[test]
    fn items_of_1_8_to_1_12_are_kept() {
        let up = |id: &str, damage: i16, tag: Option<Compound>| {
            let mut c = Compound::from([("id".to_string(), s(&format!("minecraft:{id}"))), ("Damage".to_string(), Tag::Short(damage)), ("Count".to_string(), Tag::Byte(1))]);
            if let Some(t) = tag {
                c.insert("tag".into(), Tag::Compound(t));
            }
            upgrade_item(&c, true, &mut EditionReport::default())
        };
        let part = |c: &Compound, k: &str| c.get("components").and_then(|p| p.get(&format!("minecraft:{k}"))).cloned();
        for (id, damage, now) in [
            ("spruce_fence", 0, "spruce_fence"), ("acacia_door", 0, "acacia_door"), ("concrete", 4, "yellow_concrete"), ("banner", 4, "blue_banner"),
            ("silver_shulker_box", 0, "light_gray_shulker_box"), ("prismarine", 1, "prismarine_bricks"), ("chorus_fruit_popped", 0, "popped_chorus_fruit"),
            ("coal", 1, "charcoal"), ("melon", 0, "melon_slice"), ("observer", 0, "observer"), ("armor_stand", 0, "armor_stand"), ("shield", 0, "shield"),
        ] {
            let c = up(id, damage, None).unwrap_or_else(|| panic!("{id} is gone"));
            assert_eq!(c.get("id").and_then(Tag::as_str), Some(format!("minecraft:{now}").as_str()));
            assert!(c.get("components").is_none(), "{c:?}");
        }
        // Wear stays wear, and a map keeps its number.
        assert_eq!(part(&up("elytra", 57, None).unwrap(), "damage"), Some(Tag::Int(57)));
        let (map, bed) = (up("filled_map", 300, None).unwrap(), up("bed", 14, None).unwrap());
        assert_eq!((part(&map, "map_id"), part(&map, "damage")), (Some(Tag::Int(300)), None));
        assert!(bed.get("id") == Some(&s("minecraft:red_bed")) && bed.get("components").is_none());
        // A potion of 1.8, and an egg of 1.9 to 1.12.
        let potion = up("potion", 16384 + 8192 + 2, None).unwrap();
        assert_eq!(potion.get("id").and_then(Tag::as_str), Some("minecraft:splash_potion"));
        assert_eq!(part(&potion, "potion_contents").and_then(|p| p.get("potion").cloned()), Some(s("minecraft:swiftness")));
        assert!(part(&potion, "damage").is_none());
        for (mob, now) in [("Creeper", "creeper"), ("minecraft:zombie_pigman", "zombified_piglin")] {
            let entity = Compound::from([("id".to_string(), s(mob))]);
            let egg = up("spawn_egg", 0, Some(Compound::from([("EntityTag".to_string(), Tag::Compound(entity))]))).unwrap();
            assert_eq!(egg.get("id").and_then(Tag::as_str), Some(format!("minecraft:{now}_spawn_egg").as_str()));
            assert_eq!(part(&egg, "entity_data").and_then(|e| e.get("id").cloned()), Some(s(&format!("minecraft:{now}"))));
        }
        // What hangs on it.
        let rocket = Compound::from([("Flight".to_string(), Tag::Byte(3))]);
        let tag = Compound::from([("Fireworks".to_string(), Tag::Compound(rocket)), ("Unbreakable".to_string(), Tag::Byte(1)), ("SkullOwner".to_string(), s("Steve"))]);
        let c = up("fireworks", 0, Some(tag)).unwrap();
        assert_eq!(part(&c, "fireworks").and_then(|f| f.get("flight_duration").cloned()), Some(Tag::Byte(3)));
        assert_eq!((part(&c, "unbreakable").is_some(), part(&c, "profile").and_then(|p| p.get("name").cloned())), (true, Some(s("Steve"))));
    }

    /// Also what maps and packs put on them, and what is said of the block an item places.
    #[test]
    fn items_of_1_8_to_1_12_keep_the_rarer_things() {
        let up = |id: &str, tag: Vec<(&str, Tag)>| {
            let item = c(vec![("id", s(&format!("minecraft:{id}"))), ("Damage", Tag::Short(0)), ("Count", Tag::Byte(1)), ("tag", Tag::Compound(c(tag)))]);
            let mut report = EditionReport::default();
            let up = upgrade_item(&item, true, &mut report).unwrap();
            assert!(report.skipped.keys().all(|k| k.ends_with("(kept in custom_data)")), "{:?}", report.skipped);
            up
        };
        let part = |c: &Compound, k: &str| c.get("components").and_then(|p| p.get(&format!("minecraft:{k}"))).cloned();
        let names = |all: &[&str]| Tag::List(List::from_tags(TagType::String, all.iter().map(|n| s(n)).collect()).unwrap());
        let blocks = |name: &str| Some(Tag::Compound(c(vec![("blocks", s(name))])));
        let own = c(vec![("a", Tag::Int(1))]);
        let pick = up("diamond_pickaxe", vec![("CanDestroy", names(&["minecraft:grass"])), ("CanPlaceOn", names(&["cobblestone"])), ("MyKit", Tag::Compound(own.clone())), ("display", Tag::Compound(c(vec![("LocName", s("item.kit"))])))]);
        assert_eq!((part(&pick, "can_break"), part(&pick, "can_place_on")), (blocks("minecraft:grass_block"), blocks("minecraft:cobblestone")));
        let axe = up("iron_axe", vec![("CanDestroy", names(&["minecraft:wooden_door", "minecraft:wool"]))]);
        let about: Vec<_> = part(&axe, "can_break").unwrap().as_list().unwrap().iter().filter_map(|r| r.get("blocks")?.as_str().map(str::to_string)).collect();
        assert_eq!((about.len(), &about[..2]), (17, &["minecraft:oak_door".to_string(), "minecraft:white_wool".to_string()][..]));
        assert_eq!(part(&pick, "custom_data"), Some(Tag::Compound(c(vec![("MyKit", Tag::Compound(own))]))));
        assert_eq!(part(&pick, "custom_name").and_then(|n| n.get("translate").cloned()), Some(s("item.kit")));
        // (A line of text that is none is left out.)
        let lore = |line: Tag, kind: TagType| ("display", Tag::Compound(c(vec![("Lore", Tag::List(List::from_tags(kind, vec![line]).unwrap()))])));
        let lines = |i: &Compound| part(i, "lore").and_then(|l| l.as_list().map(List::len));
        assert_eq!([lines(&up("stick", vec![lore(s("old"), TagType::String)])), lines(&up("stick", vec![lore(Tag::Int(1), TagType::Int)]))], [Some(1), Some(0)]);
        // (What comes out of an egg is a mob of today too.)
        let sword = Compound::from([("id".to_string(), s("minecraft:iron_sword")), ("Damage".to_string(), Tag::Short(3)), ("Count".to_string(), Tag::Byte(1))]);
        let egg = up("spawn_egg", vec![("EntityTag", Tag::Compound(c(vec![("id", s("minecraft:zombie")), ("CustomName", s("Bob")), ("HandItems", stacks(vec![sword, Compound::new()]))])))]);
        let mob = part(&egg, "entity_data").unwrap();
        assert_eq!((mob.get("CustomName"), mob.get("equipment").and_then(|e| e.get("mainhand")).and_then(|i| i.get("components")?.get("minecraft:damage"))), (Some(&s("Bob")), Some(&Tag::Int(3))));
        // (An armor stand need not say that it is one.)
        let head = Compound::from([("id".to_string(), s("minecraft:skull")), ("Damage".to_string(), Tag::Short(3)), ("Count".to_string(), Tag::Byte(1))]);
        let stand = up("armor_stand", vec![("EntityTag", Tag::Compound(c(vec![("ArmorItems", stacks(vec![Compound::new(), Compound::new(), Compound::new(), head]))])))]);
        let stand = part(&stand, "entity_data").unwrap();
        assert_eq!((stand.get("id"), stand.get("equipment").and_then(|e| e.get("head")?.get("id"))), (Some(&s("minecraft:armor_stand")), Some(&s("minecraft:player_head"))));
        let map = up("filled_map", vec![("display", Tag::Compound(c(vec![("MapColor", Tag::Int(255))])))]);
        assert_eq!(part(&map, "map_color"), Some(Tag::Int(255)));
        let said = |id: &str, fields: Vec<(&str, Tag)>| part(&up(id, vec![("BlockEntityTag", Tag::Compound(c(fields)))]), "custom_data").and_then(|d| d.get("BlockEntityTag").cloned()).unwrap();
        let cage = said("mob_spawner", vec![("Delay", Tag::Short(5)), ("SpawnData", Tag::Compound(c(vec![("id", s("Zombie"))])))]);
        assert_eq!((cage.get("Delay"), cage.get("SpawnData").and_then(|d| d.get("entity")).and_then(|e| e.get("id"))), (Some(&Tag::Short(5)), Some(&s("minecraft:zombie"))));
        assert!(said("sign", vec![("Text1", s(r#"{"text":"hi"}"#))]).get("front_text").is_some());
        assert_eq!(said("command_block", vec![("Command", s("say hi"))]).get("Command"), Some(&s("say hi")));
        let stack = c(vec![("Slot", Tag::Byte(0)), ("id", s("minecraft:wool")), ("Damage", Tag::Short(14)), ("Count", Tag::Byte(4))]);
        let boxed = up("red_shulker_box", vec![("BlockEntityTag", Tag::Compound(c(vec![("CustomName", s("My Box")), ("Items", stacks(vec![stack]))])))]);
        let held = part(&boxed, "container").and_then(|l| l.as_list()?.get(0)?.get("item")?.get("id").cloned());
        assert_eq!(held, Some(s("minecraft:red_wool")));
        assert!(part(&boxed, "custom_data").is_some_and(|d| d.get("BlockEntityTag").is_some_and(|b| b.get("CustomName").is_some())));
    }

    /// The same of an item from 1.13 to 1.17, whose name is JSON.
    #[test]
    fn what_hangs_on_items_of_1_13_to_1_17_is_kept() {
        let display = Compound::from([("Name".to_string(), s(r#"{"text":"Home"}"#))]);
        let tag = Compound::from([("map".to_string(), Tag::Int(7)), ("display".to_string(), Tag::Compound(display))]);
        let map = Compound::from([("id".to_string(), s("minecraft:filled_map")), ("Count".to_string(), Tag::Byte(1)), ("Slot".to_string(), Tag::Byte(4)), ("tag".to_string(), Tag::Compound(tag))]);
        let mut report = EditionReport::default();
        let up = upgrade_item(&map, false, &mut report).unwrap();
        let c = up.get("components").unwrap();
        assert_eq!((c.get("minecraft:map_id"), up.get("Slot")), (Some(&Tag::Int(7)), Some(&Tag::Byte(4))));
        assert!(c.get("minecraft:custom_name") == Some(&crate::java_text::json_to_nbt(r#"{"text":"Home"}"#)) && report.skipped.is_empty());
    }

    #[test]
    fn shulker_contents_and_spawn_eggs_survive() {
        let mut inner = Compound::new();
        inner.insert("id".into(), s("minecraft:diamond"));
        inner.insert("Count".into(), Tag::Byte(5));
        inner.insert("Slot".into(), Tag::Byte(2));
        let mut bet = Compound::new();
        bet.insert("Items".into(), Tag::List(List::from_tags(TagType::Compound, vec![Tag::Compound(inner)]).unwrap()));
        let mut tag = Compound::new();
        tag.insert("BlockEntityTag".into(), Tag::Compound(bet));
        let mut shulker = Compound::new();
        shulker.insert("id".into(), s("minecraft:shulker_box"));
        shulker.insert("Count".into(), Tag::Byte(1));
        shulker.insert("tag".into(), Tag::Compound(tag));
        let mut report = EditionReport::default();
        let up = upgrade_item(&shulker, false, &mut report).unwrap();
        let held = up
            .get("components")
            .and_then(|c| c.get("minecraft:container"))
            .and_then(Tag::as_list)
            .expect("contents");
        let entry = held.get(0).unwrap();
        let stack = entry.get("item").unwrap();
        assert_eq!(entry.get("slot").and_then(Tag::as_i64), Some(2));
        assert_eq!((stack.get("id"), stack.get("count")), (Some(&s("minecraft:diamond")), Some(&Tag::Int(5))));

        let mut entity = Compound::new();
        entity.insert("id".into(), s("minecraft:creeper"));
        let mut tag = Compound::new();
        tag.insert("EntityTag".into(), Tag::Compound(entity));
        let mut egg = Compound::new();
        egg.insert("id".into(), s("minecraft:creeper_spawn_egg"));
        egg.insert("Count".into(), Tag::Byte(1));
        egg.insert("tag".into(), Tag::Compound(tag));
        let up = upgrade_item(&egg, false, &mut report).unwrap();
        let data = up.get("components").and_then(|c| c.get("minecraft:entity_data")).expect("entity data");
        assert_eq!(data.get("id"), Some(&s("minecraft:creeper")));
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    }

    /// Books of 1.8 to 1.12: the written ones have JSON, the others plain text.
    #[test]
    fn old_books_keep_their_pages() {
        let book = |id: &str, pages: [&str; 2]| {
            let mut tag = Compound::from([("pages".to_string(), Tag::List(List::from_tags(TagType::String, pages.map(s).to_vec()).unwrap()))]);
            if id == "written_book" {
                tag.extend([("title".to_string(), s("Log")), ("author".to_string(), s("Ann")), ("generation".to_string(), Tag::Int(1)), ("resolved".to_string(), Tag::Byte(1))]);
            }
            let stack = Compound::from([("id".to_string(), s(&format!("minecraft:{id}"))), ("Damage".to_string(), Tag::Short(0)), ("Count".to_string(), Tag::Byte(1)), ("tag".to_string(), Tag::Compound(tag))]);
            let mut report = EditionReport::default();
            let up = upgrade_item(&stack, true, &mut report).unwrap();
            assert!(report.skipped.is_empty(), "{:?}", report.skipped);
            up.get("components").and_then(|c| c.get(&format!("minecraft:{id}_content"))).cloned().unwrap()
        };
        let raw = |b: &Tag| -> Vec<String> {
            let pages = b.get("pages").and_then(Tag::as_list).unwrap();
            pages.iter().map(|p| p.get("raw").and_then(Tag::as_str).unwrap().to_string()).collect()
        };
        let written = book("written_book", [r#"{"text":"One"}"#, "\"Two\""]);
        assert_eq!(raw(&written), ["One", "Two"]);
        assert_eq!((written.get("author"), written.get("title").and_then(|t| t.get("raw")), written.get("generation")), (Some(&s("Ann")), Some(&s("Log")), Some(&Tag::Int(1))));
        assert_eq!(raw(&book("writable_book", ["One", "Two"])), ["One", "Two"]);
    }

    #[test]
    fn an_egg_in_a_shulker_box_keeps_its_mob() {
        let mob = Tag::Compound(Compound::from([("id".to_string(), s("minecraft:creeper")), ("powered".to_string(), Tag::Byte(1))]));
        let egg = Compound::from([
            ("id".to_string(), s("minecraft:creeper_spawn_egg")),
            ("Count".to_string(), Tag::Byte(1)),
            ("Slot".to_string(), Tag::Byte(0)),
            ("tag".to_string(), Tag::Compound(Compound::from([("EntityTag".to_string(), mob.clone())]))),
        ]);
        let held = Compound::from([("Items".to_string(), Tag::List(List::from_tags(TagType::Compound, vec![Tag::Compound(egg)]).unwrap()))]);
        let shulker = Compound::from([
            ("id".to_string(), s("minecraft:shulker_box")),
            ("Count".to_string(), Tag::Byte(1)),
            ("tag".to_string(), Tag::Compound(Compound::from([("BlockEntityTag".to_string(), Tag::Compound(held))]))),
        ]);
        let up = upgrade_item(&shulker, false, &mut EditionReport::default()).unwrap();
        let inside = up.get("components").and_then(|c| c.get("minecraft:container")).and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(|e| e.get("item")).unwrap();
        assert_eq!(inside.get("components").and_then(|c| c.get("minecraft:entity_data")), Some(&mob));
        // And the way back to a version with tags.
        let down = crate::java_items::item_down(inside.as_compound().unwrap(), &mut Notes::default());
        assert_eq!(down.get("tag").and_then(|t| t.get("EntityTag")), Some(&mob));
    }

    /// Colors count from black until 1.12, and back again.
    #[test]
    fn banners_and_shields_of_1_12_keep_their_pattern() {
        let stripe = Compound::from([("Pattern".to_string(), s("bs")), ("Color".to_string(), Tag::Int(1))]);
        let list = Tag::List(List::from_tags(TagType::Compound, vec![Tag::Compound(stripe)]).unwrap());
        for (id, damage, now, base) in [("banner", 4, "blue_banner", None), ("shield", 0, "shield", Some(4))] {
            let mut held = Compound::from([("Patterns".to_string(), list.clone())]);
            if let Some(base) = base {
                held.insert("Base".into(), Tag::Int(base));
            }
            let tag = Compound::from([("BlockEntityTag".to_string(), Tag::Compound(held))]);
            let old = Compound::from([
                ("id".to_string(), s(&format!("minecraft:{id}"))),
                ("Damage".to_string(), Tag::Short(damage)),
                ("Count".to_string(), Tag::Byte(1)),
                ("tag".to_string(), Tag::Compound(tag)),
            ]);
            let up = upgrade_item(&old, true, &mut EditionReport::default()).unwrap();
            assert_eq!(up.get("id"), Some(&s(&format!("minecraft:{now}"))));
            let c = up.get("components").and_then(Tag::as_compound).unwrap();
            let first = c.get("minecraft:banner_patterns").and_then(Tag::as_list).and_then(|l| l.get(0)).unwrap();
            assert_eq!((first.get("color"), first.get("pattern")), (Some(&s("red")), Some(&s("minecraft:stripe_bottom"))));
            assert_eq!(c.get("minecraft:base_color"), base.map(|_| s("blue")).as_ref());
            let mut down = crate::java_items::item_down(&up, &mut Notes::default());
            assert!(crate::java_numeric::item(&mut down, 12, &mut Notes::default()));
            let back = down.get("tag").and_then(|t| t.get("BlockEntityTag")).and_then(Tag::as_compound).unwrap();
            assert_eq!((down.get("id"), down.get("Damage")), (old.get("id"), old.get("Damage")));
            assert_eq!((back.get("Patterns"), int_of(back, "Base")), (Some(&list), Some(4)));
        }
    }

    #[test]
    fn current_items_are_left_alone() {
        let mut item = Compound::new();
        item.insert("id".into(), s("minecraft:diamond"));
        item.insert("count".into(), Tag::Int(2));
        item.insert("components".into(), Tag::Compound(Compound::new()));
        assert_eq!(upgrade_item(&item, false, &mut EditionReport::default()), Some(item));
    }

    #[test]
    fn flattened_items_keep_their_names() {
        let mut tag = Compound::new();
        tag.insert("Damage".into(), Tag::Int(30));
        let mut item = Compound::new();
        item.insert("id".into(), s("minecraft:iron_pickaxe"));
        item.insert("Count".into(), Tag::Byte(1));
        item.insert("tag".into(), Tag::Compound(tag));
        let up = upgrade_item(&item, false, &mut EditionReport::default()).unwrap();
        assert_eq!(up.get("id").and_then(Tag::as_str), Some("minecraft:iron_pickaxe"));
        let c = up.get("components").and_then(Tag::as_compound).unwrap();
        assert_eq!(c.get("minecraft:damage"), Some(&Tag::Int(30)));
    }

    #[test]
    fn old_block_entities_and_entities_are_renamed() {
        let mut spawner = Compound::new();
        spawner.insert("id".into(), s("MobSpawner"));
        spawner.insert("EntityId".into(), s("Pig"));
        let mut report = EditionReport::default();
        let up = upgrade_block_entity(&spawner, true, &mut report);
        assert_eq!(up.get("id").and_then(Tag::as_str), Some("minecraft:mob_spawner"));
        let mob = up.get("SpawnData").and_then(|d| d.get("entity")).unwrap();
        assert_eq!(mob.get("id").and_then(Tag::as_str), Some("minecraft:pig"));

        // The kinds that are mobs of their own today, and the names of 1.11 to 1.20.
        let now = |id: &str, kind: Option<(&str, Tag)>| {
            let mut e = Compound::from([("id".to_string(), s(id))]);
            e.extend(kind.map(|(k, v)| (k.to_string(), v)));
            upgrade_entity(&e, true, &mut EditionReport::default()).get("id").and_then(Tag::as_str).unwrap_or("").replace("minecraft:", "")
        };
        assert_eq!([now("EntityHorse", Some(("Type", Tag::Int(1)))), now("Skeleton", Some(("SkeletonType", Tag::Byte(1)))), now("Zombie", Some(("IsVillager", Tag::Byte(1))))], ["donkey", "wither_skeleton", "zombie_villager"]);
        assert_eq!([now("Zombie", None), now("Guardian", Some(("Elder", Tag::Byte(1)))), now("minecraft:boat", Some(("Type", s("birch"))))], ["zombie", "elder_guardian", "birch_boat"]);
        assert_eq!([0, 1, 2, 3].map(|kind| now("Minecart", Some(("Type", Tag::Int(kind))))), ["minecart", "chest_minecart", "furnace_minecart", "minecart"]);
        assert_eq!(["villager_golem", "zombie_pigman", "snowman", "evocation_illager", "vindication_illager", "pig"].map(|id| now(&format!("minecraft:{id}"), None)), ["iron_golem", "zombified_piglin", "snow_golem", "evoker", "vindicator", "pig"]);

        let mut cow = Compound::new();
        cow.insert("id".into(), s("EntityHorse"));
        let up = upgrade_entity(&cow, true, &mut report);
        assert_eq!(up.get("id").and_then(Tag::as_str), Some("minecraft:horse"));
    }

    fn c(fields: Vec<(&str, Tag)>) -> Compound {
        fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    }

    fn stacks(all: Vec<Compound>) -> Tag {
        Tag::List(List::from_tags(TagType::Compound, all.into_iter().map(Tag::Compound).collect()).unwrap())
    }

    /// A chunk of 1.12 with a few blocks (place, number, data) and block entities, read.
    fn read(blocks: &[((usize, usize, usize), (u16, u8))], tiles: &[Compound]) -> (Chunk, Option<Tag>) {
        let (mut ids, mut data) = (vec![0u16; 4096], vec![0u8; 4096]);
        for ((x, y, z), (id, d)) in blocks {
            let i = mctk_java::block_index(*x, *y, *z);
            (ids[i], data[i]) = (*id, *d);
        }
        let sections = vec![mctk_java::Section::new(4, Some(BlockStorage::Legacy { ids, data }), None)];
        let mut chunk = Chunk::new_modern(-1, 2, 1343, mctk_java::PaletteStyle::NameProperties, Compound::new(), sections);
        chunk.era = ChunkEra::Legacy;
        let left = modernize_chunk(&mut chunk, None, tiles, &mut EditionReport::default());
        (chunk, left)
    }

    #[test]
    fn blocks_of_1_12_look_as_they_did() {
        let tile = |id: &str, (x, y, z): (i32, i32, i32), more: Vec<(&str, Tag)>| {
            let mut te = c(vec![("id", s(id)), ("x", Tag::Int(-16 + x)), ("y", Tag::Int(64 + y)), ("z", Tag::Int(32 + z))]);
            te.extend(c(more));
            te
        };
        let tiles = [
            tile("minecraft:skull", (1, 0, 9), vec![("SkullType", Tag::Byte(1)), ("Rot", Tag::Byte(4))]),
            tile("minecraft:flower_pot", (3, 0, 9), vec![("Item", s("minecraft:sapling")), ("Data", Tag::Int(2))]),
            tile("minecraft:noteblock", (5, 0, 9), vec![("note", Tag::Byte(12)), ("powered", Tag::Byte(0))]),
            tile("minecraft:banner", (7, 0, 9), vec![("Base", Tag::Int(4))]),
        ];
        let (chunk, left) = read(
            &[
                // Two fences and stone in a row, a double chest, a door that is open, a tree.
                ((4, 0, 4), (85, 0)), ((5, 0, 4), (85, 0)), ((6, 0, 4), (1, 0)),
                ((8, 0, 4), (54, 2)), ((9, 0, 4), (54, 2)),
                ((11, 0, 4), (64, 1 | 4)), ((11, 1, 4), (64, 8 | 1)),
                ((4, 4, 12), (17, 0)), ((5, 4, 12), (18, 0)), ((6, 4, 12), (18, 0)),
                ((1, 0, 9), (144, 1)), ((3, 0, 9), (140, 0)), ((5, 0, 9), (25, 0)), ((7, 0, 9), (176, 8)),
                // Snow on grass, and a number no block has.
                ((13, 0, 13), (2, 0)), ((13, 1, 13), (78, 0)), ((2, 2, 2), (254, 0)),
            ],
            &tiles,
        );
        let at = |x: usize, y: i32, z: usize| chunk.block(x, 64 + y, z).unwrap().clone();
        let has = |x: usize, y: i32, z: usize, k: &str| at(x, y, z).properties.get(k).cloned().unwrap_or_default();
        assert_eq!([has(4, 0, 4, "east"), has(4, 0, 4, "west"), has(5, 0, 4, "east"), has(5, 0, 4, "west")], ["true", "false", "true", "true"]);
        assert_eq!([has(8, 0, 4, "type"), has(9, 0, 4, "type")], ["left", "right"]);
        for k in ["facing", "open", "hinge"] {
            assert_eq!(has(11, 0, 4, k), has(11, 1, 4, k), "{k}");
        }
        assert_eq!([has(11, 1, 4, "open"), has(11, 0, 4, "hinge"), has(11, 1, 4, "half")], ["true", "right", "upper"]);
        assert_eq!([has(5, 4, 12, "distance"), has(6, 4, 12, "distance")], ["1", "2"]);
        assert_eq!((at(1, 0, 9).name.as_str(), has(1, 0, 9, "rotation").as_str()), ("minecraft:wither_skeleton_skull", "4"));
        assert_eq!([at(3, 0, 9).name, at(7, 0, 9).name], ["minecraft:potted_birch_sapling", "minecraft:blue_banner"]);
        assert_eq!([has(5, 0, 9, "note"), has(13, 0, 13, "snowy")], ["12", "true"]);
        assert!(at(2, 2, 2).is_air());
        assert!(tiles.iter().filter(|t| is_in_the_block(t)).count() == 2 && left.is_none());
        // Something at the edge that the next chunk goes on with is left to the game.
        assert!(read(&[((0, 0, 4), (85, 0))], &[]).1.is_some());
    }

    #[test]
    fn signs_heads_and_flags_of_1_12_keep_what_is_on_them() {
        let up = |be: Compound, old: bool| upgrade_block_entity(&be, old, &mut EditionReport::default());
        let sign = up(c(vec![("id", s("Sign")), ("Text1", s(r#"{"text":"Shop"}"#)), ("Text2", s("null")), ("Text3", s(r#""42""#)), ("Text4", s(r#"{"text":""}"#))]), true);
        let front = sign.get("front_text").and_then(|t| t.get("messages")).and_then(Tag::as_list).unwrap();
        assert_eq!(front.iter().filter_map(crate::java_text::unwrap_str).collect::<Vec<_>>(), ["Shop", "", "42", ""]);
        // A name of then is plain text, whatever it looks like. One of 1.13 is not.
        assert_eq!(up(c(vec![("id", s("Chest")), ("CustomName", s("1234"))]), true).get("CustomName"), Some(&s("1234")));
        assert_eq!(up(c(vec![("id", s("minecraft:chest")), ("CustomName", s(r#"{"text":"Loot"}"#))]), false).get("CustomName"), Some(&s("Loot")));
        assert_eq!(up(c(vec![("id", s("Chest")), ("CustomName", s(""))]), true).get("CustomName"), None);
        let stripe = c(vec![("Pattern", s("ts")), ("Color", Tag::Int(4))]);
        let flag = up(c(vec![("id", s("Banner")), ("Base", Tag::Int(15)), ("Patterns", stacks(vec![stripe]))]), true);
        let p = flag.get("patterns").and_then(Tag::as_list).and_then(|l| l.get(0)).unwrap();
        assert_eq!((p.get("color"), p.get("pattern")), (Some(&s("blue")), Some(&s("minecraft:stripe_top"))));
        // A spawner of 1.8 with a choice of mobs.
        let baby = c(vec![("IsBaby", Tag::Byte(1))]);
        let choice = c(vec![("Type", s("PigZombie")), ("Weight", Tag::Int(3)), ("Properties", Tag::Compound(baby))]);
        let spawner = up(c(vec![("id", s("MobSpawner")), ("EntityId", s("Skeleton")), ("SpawnPotentials", stacks(vec![choice]))]), true);
        assert_eq!(spawner.get("SpawnData").and_then(|d| d.get("entity")).and_then(|e| e.get("id")), Some(&s("minecraft:skeleton")));
        let choice = spawner.get("SpawnPotentials").and_then(Tag::as_list).and_then(|l| l.get(0)).unwrap();
        let mob = choice.get("data").and_then(|d| d.get("entity")).unwrap();
        assert_eq!((choice.get("weight"), mob.get("id"), mob.get("IsBaby")), (Some(&Tag::Int(3)), Some(&s("minecraft:zombified_piglin")), Some(&Tag::Byte(1))));
    }

    #[test]
    fn mobs_of_1_8_to_1_12_keep_what_they_have() {
        let up = |e: Compound| upgrade_entity(&e, true, &mut EditionReport::default());
        let item = |id: &str| c(vec![("id", s(id)), ("Count", Tag::Byte(1)), ("Damage", Tag::Short(0))]);
        let worn = |e: &Compound, slot: &str| e.get("equipment").and_then(|q| q.get(slot)).and_then(|i| i.get("id")).and_then(Tag::as_str).unwrap_or("").replace("minecraft:", "");
        // 1.12: a bow, nothing in the other hand, only a chestplate.
        let twelve = up(c(vec![
            ("id", s("minecraft:skeleton")),
            ("CustomName", s("Bob")),
            ("HandItems", stacks(vec![item("minecraft:bow"), Compound::new()])),
            ("ArmorItems", stacks(vec![Compound::new(), Compound::new(), item("minecraft:iron_chestplate"), Compound::new()])),
            ("Attributes", stacks(vec![c(vec![("Name", s("generic.maxHealth")), ("Base", Tag::Double(30.0))])])),
        ]));
        assert_eq!([worn(&twelve, "mainhand"), worn(&twelve, "chest"), worn(&twelve, "head")], ["bow", "iron_chestplate", ""]);
        assert_eq!(twelve.get("CustomName"), Some(&s("Bob")));
        assert_eq!(twelve.get("attributes").and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(|a| a.get("id")), Some(&s("minecraft:max_health")));
        // 1.8: one list, and a rider that holds its mount.
        let mut rider = c(vec![("id", s("Skeleton")), ("Equipment", stacks(vec![item("minecraft:bow"), Compound::new(), Compound::new(), Compound::new(), item("minecraft:pumpkin")]))]);
        rider.insert("Riding".into(), Tag::Compound(c(vec![("id", s("Spider"))])));
        let spider = up(rider);
        let on = spider.get("Passengers").and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(Tag::as_compound).unwrap();
        assert_eq!((spider.get("id"), on.get("id")), (Some(&s("minecraft:spider")), Some(&s("minecraft:skeleton"))));
        assert_eq!([worn(on, "mainhand"), worn(on, "head")], ["bow", "carved_pumpkin"]);
        // A villager: its job, and a level that shows its four trades.
        let trade = c(vec![("buy", Tag::Compound(item("minecraft:wheat"))), ("sell", Tag::Compound(item("minecraft:emerald"))), ("maxUses", Tag::Int(7))]);
        let offers = c(vec![("Recipes", stacks(vec![trade.clone(), trade.clone(), trade.clone(), trade]))]);
        let smith = up(c(vec![("id", s("Villager")), ("Profession", Tag::Int(3)), ("Career", Tag::Int(2)), ("CareerLevel", Tag::Int(1)), ("Offers", Tag::Compound(offers))]));
        let data = smith.get("VillagerData").unwrap();
        assert_eq!((data.get("profession"), data.get("level"), smith.get("Xp")), (Some(&s("minecraft:weaponsmith")), Some(&Tag::Int(2)), Some(&Tag::Int(10))));
        let first = smith.get("Offers").and_then(|o| o.get("Recipes")).and_then(Tag::as_list).and_then(|l| l.get(0)).unwrap();
        assert_eq!(first.get("buy").and_then(|i| i.get("count")), Some(&Tag::Int(1)));
        // A saddled horse, a tame cat and wolf, a block that falls, one that is carried, a picture.
        let horse = up(c(vec![("id", s("EntityHorse")), ("Type", Tag::Int(0)), ("SaddleItem", Tag::Compound(item("minecraft:saddle")))]));
        assert_eq!(worn(&horse, "saddle"), "saddle");
        let owner = ("OwnerUUID", s("01020304-0506-0708-1112-131415161718"));
        let cat = up(c(vec![("id", s("Ozelot")), ("CatType", Tag::Int(3)), owner.clone()]));
        assert_eq!((cat.get("id"), cat.get("variant")), (Some(&s("minecraft:cat")), Some(&s("minecraft:siamese"))));
        assert_eq!(cat.get("Owner"), Some(&Tag::IntArray(vec![0x01020304, 0x05060708, 0x11121314, 0x15161718])));
        assert_eq!(up(c(vec![("id", s("Wolf")), ("CollarColor", Tag::Byte(1)), owner])).get("CollarColor"), Some(&Tag::Byte(14)));
        let state = |e: &Compound, k: &str| e.get(k).and_then(|b| b.get("Name")).and_then(Tag::as_str).unwrap_or("").to_string();
        assert_eq!(state(&up(c(vec![("id", s("FallingSand")), ("Block", s("minecraft:sand")), ("Data", Tag::Byte(1))])), "BlockState"), "minecraft:red_sand");
        assert_eq!(state(&up(c(vec![("id", s("Enderman")), ("carried", Tag::Short(2)), ("carriedData", Tag::Short(0))])), "carriedBlockState"), "minecraft:grass_block");
        let picture = up(c(vec![("id", s("Painting")), ("Motive", s("SkullAndRoses")), ("Facing", Tag::Byte(1)), ("TileX", Tag::Int(4)), ("TileY", Tag::Int(65)), ("TileZ", Tag::Int(-3))]));
        assert_eq!((picture.get("variant"), picture.get("facing"), picture.get("block_pos")), (Some(&s("minecraft:skull_and_roses")), Some(&Tag::Byte(1)), Some(&Tag::IntArray(vec![4, 65, -3]))));
    }

    #[test]
    fn blocks_and_items_of_1_13_to_1_20_get_todays_names() {
        let now = |b: BlockState| {
            let mut b = b;
            rename_old_blocks(&mut b);
            b
        };
        let wall = now(BlockState::new("minecraft:cobblestone_wall").with("north", "true").with("east", "false").with("up", "false"));
        assert_eq!((wall.properties["north"].as_str(), wall.properties["east"].as_str(), wall.properties["up"].as_str()), ("low", "none", "false"));
        assert_eq!(now(BlockState::new("minecraft:cauldron").with("level", "2")), BlockState::new("minecraft:water_cauldron").with("level", "2"));
        assert_eq!(now(BlockState::new("minecraft:cauldron").with("level", "0")), BlockState::new("minecraft:cauldron"));
        assert_eq!(now(BlockState::new("minecraft:wall_sign").with("facing", "east")).name, "minecraft:oak_wall_sign");
        let item = |id: &str| upgrade_item(&c(vec![("id", s(id)), ("Count", Tag::Byte(1))]), false, &mut EditionReport::default()).unwrap().get("id").and_then(Tag::as_str).unwrap().replace("minecraft:", "");
        assert_eq!(["chain", "grass", "scute", "rose_red", "grass_block"].map(|i| item(&format!("minecraft:{i}"))), ["iron_chain", "short_grass", "turtle_scute", "red_dye", "grass_block"]);
        // And back, where the target has the older name.
        let mut chest = Tag::Compound(c(vec![("Items", stacks(vec![c(vec![("id", s("minecraft:iron_chain")), ("Count", Tag::Byte(2))])]))]));
        crate::java_items::name_items(&mut chest, &mctk_registry::builtin::java("1.20.1").unwrap(), &mut Notes::default());
        assert_eq!(chest.get("Items").and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(|i| i.get("id")), Some(&s("minecraft:chain")));
    }

    #[test]
    fn biomes_follow_their_ids() {
        let b = Biomes {
            ids: (0..256).map(|i| if i % 16 < 8 { 4 } else { 2 }).collect(),
            columns: true,
            bedrock: false,
        };
        let there = section_biomes(&b, 0, &mut EditionReport::default());
        assert_eq!(there.palette[there.indices[0] as usize], "minecraft:forest");
        assert_eq!(there.palette[there.indices[3] as usize], "minecraft:desert");
        // By cells from y 0 on, or from -64 on: the lowest 16 blocks are desert here, all above is forest.
        let at = |cells: usize, sy: i8| {
            let ids = (0..cells).map(|i| if i < 64 { 2 } else { 4 }).collect();
            let level = c(vec![("Biomes", Tag::IntArray(ids))]);
            let root = NamedTag { name: String::new(), tag: Tag::Compound(c(vec![("Level", Tag::Compound(level))])) };
            section_biomes(&read_biomes(&root).unwrap(), sy, &mut EditionReport::default()).palette.join(" ")
        };
        assert_eq!([at(1024, 0), at(1024, 1), at(1024, 15)], ["minecraft:desert", "minecraft:forest", "minecraft:forest"]);
        assert_eq!([at(1536, -4), at(1536, -3), at(1536, 0), at(1536, 19)], ["minecraft:desert", "minecraft:forest", "minecraft:forest", "minecraft:forest"]);
    }

    #[test]
    fn old_block_names_are_renamed_only_when_needed() {
        let mut path = BlockState::new("minecraft:grass_path");
        rename_old_blocks(&mut path);
        assert_eq!(path.name, "minecraft:dirt_path");
        let mut stone = BlockState::new("minecraft:stone");
        rename_old_blocks(&mut stone);
        assert_eq!(stone.name, "minecraft:stone");
    }

    /// The blocks of a column of numbers lie where they were, under today's names.
    #[test]
    fn bedrock_blocks_that_were_numbers_are_todays() {
        let at = |s: &mctk_bedrock::BlockStorage, x: usize, y: usize, z: usize| {
            let b = mctk_mapping::BedrockBlock::from_nbt(&s.palette[s.indices[mctk_bedrock::block_index(x, y, z)] as usize]).unwrap();
            b.to_state().to_string().replace("minecraft:", "")
        };
        let put = |body: &mut [u8], ids: usize, i: usize, id: u8, data: u8| {
            body[i] = id;
            body[ids + i / 2] |= if i % 2 == 0 { data } else { data << 4 };
        };
        let mut body = vec![0u8; 4096 + 2048 + 4096];
        for (x, y, z, id, data) in [(0, 0, 0, 35, 5), (1, 2, 3, 241, 14), (15, 15, 15, 154, 8), (15, 14, 15, 199, 2), (4, 0, 0, 230, 1)] {
            put(&mut body, 4096, (x * 16 + z) * 16 + y, id, data);
        }
        let s = numbered_subchunk(&body);
        assert_eq!([at(&s, 0, 0, 0), at(&s, 1, 2, 3), at(&s, 2, 2, 3)], ["lime_wool", "red_stained_glass", "air"]);
        // The hopper's highest bit says that it does nothing, as Java's does. A frame is a block here.
        assert_eq!(at(&s, 15, 15, 15), "hopper[facing_direction=i:0,toggle_bit=b:1]");
        assert!(at(&s, 15, 14, 15).starts_with("frame[facing_direction="), "{}", at(&s, 15, 14, 15));
        assert_eq!(at(&s, 4, 0, 0), "Bedrock block number 230");
        let mut column = vec![0u8; 32768 + 16384 + 16384 + 16384 + 256 + 1024];
        for (x, y, z, id, data) in [(3, 100, 9, 17, 2), (15, 127, 15, 95, 0)] {
            put(&mut column, 32768, x * 2048 + z * 128 + y, id, data);
        }
        let sections = numbered_terrain(&column);
        assert_eq!(sections.iter().map(|(sy, _)| *sy).collect::<Vec<_>>(), (0..8).collect::<Vec<_>>());
        assert_eq!([at(&sections[6].1, 3, 4, 9), at(&sections[7].1, 15, 15, 15)], ["birch_log[pillar_axis=s:y]", "invisible_bedrock"]);
        // A record cut short is air from there on.
        assert_eq!(numbered_subchunk(&body[..100]).palette.len(), 2);
    }
}