//! Block and item ids from before Java 1.13 ("the flattening"): numeric id plus data value
//! to the modern name and block state. The tables come from the games themselves (see
//! `mctk-registry/data/legacy`): a real Java server upgraded a world holding every id and data
//! value, a real Bedrock server did the same, and the old string ids are read from the Java
//! game's own data fixers.

use std::collections::HashMap;
use std::sync::OnceLock;

use mctk_java::BlockState;
use mctk_nbt::{Compound, Tag};
use mctk_registry::builtin;

use crate::{BedrockBlock, mappings, old_bedrock};

/// A state's value from its text in the tables (`b:1`, `i:3`, `s:top`).
pub(crate) fn typed(v: &str) -> Tag {
    match v.split_once(':') {
        Some(("b", n)) => Tag::Byte(n.parse().unwrap_or(0)),
        Some(("i", n)) => Tag::Int(n.parse().unwrap_or(0)),
        Some((_, s)) => Tag::String(s.to_string()),
        None => Tag::String(v.to_string()),
    }
}

/// What the Bedrock server made of a numeric block id and data value of a world from before block
/// states, with what its rows do not tell (see [`crate::old_bedrock`]).
pub fn legacy_bedrock_numeric(id: u16, data: u8) -> Option<BedrockBlock> {
    static T: OnceLock<HashMap<(u16, u8), BedrockBlock>> = OnceLock::new();
    let table = T.get_or_init(|| {
        let mut t = HashMap::new();
        for line in builtin::bedrock_legacy_blocks_text().lines().filter(|l| !l.starts_with('#')) {
            let mut f = line.split('\t');
            let (Some(Ok(id)), Some(Ok(data)), Some(name)) = (f.next().map(str::parse::<u16>), f.next().map(str::parse::<u8>), f.next()) else {
                continue;
            };
            let mut compound = Compound::new();
            for kv in f.next().unwrap_or("").split(',').filter(|s| !s.is_empty()) {
                if let Some((k, v)) = kv.split_once('=') {
                    compound.insert(k.to_string(), typed(v));
                }
            }
            t.insert((id, data), BedrockBlock { name: name.to_string(), states: compound });
        }
        t
    });
    old_bedrock::numbered(id, data, |id, data| table.get(&(id, data)).or_else(|| table.get(&(id, 0))).cloned())
}

/// The current Bedrock block for a block from before block states (Bedrock 1.2.13 - 1.16.0 stored
/// `{name, val}` palette entries): the old name and its data value. One that had a number goes
/// through that; what the parts of the others' data value are, their names tell.
pub fn legacy_bedrock_block(name: &str, val: u16) -> Option<BedrockBlock> {
    let numbered = old_bedrock::number_of(name).and_then(|id| legacy_bedrock_numeric(id, (val & 15) as u8));
    numbered.or_else(|| old_bedrock::later(name, val))
}

/// The items Java got from 1.8 to 1.12 that are no blocks, from number 409 on, by the name they had until then. (Those with no name here
/// are in the game's own table.)
const LATER_ITEMS: [&str; 44] = [
    "minecraft:prismarine_shard", "minecraft:prismarine_crystals", "minecraft:rabbit", "minecraft:cooked_rabbit", "minecraft:rabbit_stew",
    "minecraft:rabbit_foot", "minecraft:rabbit_hide", "minecraft:armor_stand", "", "", "", "", "", "", "minecraft:mutton",
    "minecraft:cooked_mutton", "minecraft:banner", "minecraft:end_crystal", "minecraft:spruce_door", "minecraft:birch_door",
    "minecraft:jungle_door", "minecraft:acacia_door", "minecraft:dark_oak_door", "minecraft:chorus_fruit", "minecraft:chorus_fruit_popped",
    "minecraft:beetroot", "minecraft:beetroot_seeds", "minecraft:beetroot_soup", "minecraft:dragon_breath", "minecraft:splash_potion",
    "minecraft:spectral_arrow", "minecraft:tipped_arrow", "minecraft:lingering_potion", "minecraft:shield", "minecraft:elytra",
    "minecraft:spruce_boat", "minecraft:birch_boat", "minecraft:jungle_boat", "minecraft:acacia_boat", "minecraft:dark_oak_boat",
    "minecraft:totem_of_undying", "minecraft:shulker_shell", "", "minecraft:iron_nugget",
];

/// The blocks that an item has the name of too. The game's list of names gives the item's number for those.
const LIKE_ITEMS: [(u16, &str); 11] = [
    (26, "minecraft:bed"), (59, "minecraft:wheat"), (64, "minecraft:wooden_door"), (71, "minecraft:iron_door"), (83, "minecraft:reeds"),
    (92, "minecraft:cake"), (115, "minecraft:nether_wart"), (117, "minecraft:brewing_stand"), (118, "minecraft:cauldron"),
    (140, "minecraft:flower_pot"), (144, "minecraft:skull"),
];

/// The colours as a banner's damage counts them.
const BANNERS: [&str; 16] = [
    "black", "red", "green", "brown", "blue", "purple", "cyan", "light_gray", "gray", "pink", "lime", "yellow", "light_blue", "magenta",
    "orange", "white",
];

pub struct Legacy {
    /// Indexed by `id << 4 | data`, ids 0..=255.
    blocks: Vec<Option<BlockState>>,
    /// Which data values each id has an entry for.
    known: Vec<u16>,
    items: HashMap<(u16, u16), &'static str>,
    biomes: HashMap<i32, &'static str>,
    ids: HashMap<&'static str, u16>,
    names: HashMap<u16, &'static str>,
    entities: HashMap<&'static str, &'static str>,
    /// The other way round: a block state to the numeric id and data value that makes it, and every
    /// numeric entry of a block name (for the nearest state when there is no exact one).
    state_ids: HashMap<BlockState, (u16, u8)>,
    by_name: HashMap<String, Vec<(BlockState, u16, u8)>>,
    item_ids: HashMap<&'static str, (u16, u16)>,
    /// The same for what came from Java 1.8 to 1.12.
    later_ids: HashMap<&'static str, (u16, u16)>,
    entity_names: HashMap<&'static str, &'static str>,
}

fn parse_state(s: &str) -> BlockState {
    let (name, props) = match s.split_once('[') {
        Some((n, p)) => (n, p.trim_end_matches(']')),
        None => (s, ""),
    };
    let mut state = BlockState::new(name);
    for kv in props.split(',').filter(|kv| !kv.is_empty()) {
        if let Some((k, v)) = kv.split_once('=') {
            state = state.with(k, v);
        }
    }
    state
}

/// How well a legacy entry's state `have` stands for the wanted one (higher is better), when none
/// is exactly it. For most blocks that is the number of properties they agree on, but which piece it is
/// (the upper half) and what it is fixed to (the floor) weigh more than all others, and facing the opposite
/// way is nearer than facing aside (a lever on the floor only ever lay one of two ways). The old mushroom
/// blocks only have a few of the 64 face patterns, and there a cap face turned into pores is far
/// more visible than a pore face turned into cap (mostly hidden inside the mushroom).
pub fn state_score(want: &BlockState, have: &BlockState) -> i32 {
    let mushroom = want.name.ends_with("_mushroom_block") || want.name == "minecraft:mushroom_stem";
    let door = want.name.ends_with("_door");
    let upper = want.properties.get("half").is_some_and(|h| h == "upper");
    have.properties
        .iter()
        .map(|(k, v)| {
            let Some(w) = want.properties.get(k) else { return 0 };
            match k.as_str() {
                _ if mushroom => match w == v {
                    true => 0,
                    false if w == "true" => -10,
                    false => -1,
                },
                // (A door's upper half holds its hinge and its power, the lower one where it faces and whether it is open.
                // What the table says beside that is not in the number.)
                "facing" | "open" if door && upper => 0,
                "hinge" | "powered" if door && !upper => 0,
                "half" | "face" | "part" | "type" => 100 * i32::from(w == v),
                "facing" if w == v => 4,
                "facing" => 2 * i32::from(matches!((w.as_str(), v.as_str()), ("north", "south") | ("south", "north") | ("west", "east") | ("east", "west"))),
                _ => i32::from(w == v),
            }
        })
        .sum()
}

/// The plants of two blocks. Their upper halves are one block: which plant it is, the lower half says.
const DOUBLE_PLANTS: [&str; 6] =
    ["minecraft:sunflower", "minecraft:lilac", "minecraft:tall_grass", "minecraft:large_fern", "minecraft:rose_bush", "minecraft:peony"];

/// Whether an old game writes this data value itself. The tables also say what became of those that it never writes, and Java 1.8 to 1.12 reads such a
/// pair as air. (A chest or a ladder faces one of four ways, and 2 is north. Water and lava that rest are 9 and 11.)
pub fn is_written(id: u16, data: u8) -> bool {
    match id {
        8 | 10 => false,
        // (0 looks like a dead bush, which is a block of its own.)
        31 => matches!(data, 1 | 2),
        50 | 75 | 76 | 90 => data != 0,
        54 | 61 | 62 | 65 | 68 | 130 | 146 | 177 => data > 1,
        _ => true,
    }
}

/// The legacy tables, parsed on first use.
pub fn legacy() -> &'static Legacy {
    static L: OnceLock<Legacy> = OnceLock::new();
    L.get_or_init(|| {
        let data_lines = |text: &'static str| text.lines().filter(|l| !l.starts_with('#'));
        let mut blocks = vec![None; 256 * 16];
        let mut known = vec![0u16; 256];
        for line in data_lines(builtin::legacy_blocks_text()) {
            let mut f = line.split('\t');
            let (Some(id), Some(data), Some(state)) = (f.next(), f.next(), f.next()) else {
                continue;
            };
            let (Ok(id), Ok(data)) = (id.parse::<usize>(), data.parse::<usize>()) else {
                continue;
            };
            if id < 256 && data < 16 {
                blocks[id << 4 | data] = Some(mappings().complete_java(&parse_state(state)));
                known[id] |= 1 << data;
            }
        }
        // Block ids the game upgrades to a block that has no item (water, fire) are not items.
        let java_items: std::collections::HashSet<&str> = crate::newest_java()
            .map(|r| r.items.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let mut items = HashMap::new();
        for line in data_lines(builtin::legacy_items_text()) {
            let mut f = line.split('\t');
            let (Some(Ok(id)), Some(Ok(damage)), Some(name)) =
                (f.next().map(str::parse::<u16>), f.next().map(str::parse::<u16>), f.next())
            else {
                continue;
            };
            let name = name.trim_matches('"');
            if !matches!(name, "-" | "minecraft:air") && java_items.contains(name) {
                items.insert((id, damage), name);
            }
        }
        let two = |text: &'static str| -> Vec<(&'static str, &'static str)> {
            data_lines(text).filter_map(|l| l.split_once('\t')).collect()
        };
        let biomes = two(builtin::legacy_biomes_text())
            .into_iter()
            .filter_map(|(i, n)| Some((i.parse().ok()?, n.trim())))
            .collect();
        let mut ids: HashMap<&'static str, u16> = two(builtin::legacy_ids_text())
            .into_iter()
            .filter_map(|(n, i)| Some((n, i.trim().parse().ok()?)))
            .collect();
        let entities: HashMap<&'static str, &'static str> = two(builtin::legacy_entities_text()).into_iter().collect();
        // The name of a block id (blocks come first in the table, so the block's own name wins).
        let mut names: HashMap<u16, &'static str> = HashMap::new();
        let mut ordered: Vec<_> = ids.iter().map(|(n, i)| (*i, *n)).collect();
        ordered.sort();
        for (i, n) in ordered {
            names.entry(i).or_insert(n);
        }
        names.extend(LIKE_ITEMS);
        let mut state_ids = HashMap::new();
        let mut by_name: HashMap<String, Vec<(BlockState, u16, u8)>> = HashMap::new();
        for id in 0..256u16 {
            for data in 0..16u8 {
                if known[id as usize] & (1 << data) == 0 || !is_written(id, data) {
                    continue;
                }
                if let Some(state) = &blocks[(id as usize) << 4 | data as usize] {
                    state_ids.entry(state.clone()).or_insert((id, data));
                    by_name.entry(state.name.clone()).or_default().push((state.clone(), id, data));
                }
            }
        }
        let mut item_ids: HashMap<&'static str, (u16, u16)> = HashMap::new();
        for (&(id, damage), &name) in &items {
            let best = item_ids.entry(name).or_insert((id, damage));
            if (damage, id) < (best.1, best.0) {
                *best = (id, damage);
            }
        }
        // The game that made the table of items takes numbers as worlds had them until Java 1.7. What came later was saved by name from
        // the start, and is air there. The blocks among that are in the blocks' table.
        let mut later_ids: HashMap<&'static str, (u16, u16)> = HashMap::new();
        let mut later = |id: u16, damage: u16, name: &str| {
            let Some(&name) = java_items.get(name) else { return };
            if !items.contains_key(&(id, damage)) {
                items.insert((id, damage), name);
                // (A door's block, 193 to 197, is no item: that one has a number of its own.)
                if !(193..=197).contains(&id) {
                    later_ids.entry(name).or_insert((id, damage));
                }
            }
        };
        for line in data_lines(builtin::legacy_blocks_text()) {
            let mut f = line.split('\t');
            let (Some(Ok(id)), Some(Ok(data)), Some(state)) = (f.next().map(str::parse::<u16>), f.next().map(str::parse::<u16>), f.next()) else {
                continue;
            };
            // (A standing banner and the double slabs are no items.)
            if id >= 165 && ![176, 181, 204].contains(&id) {
                later(id, data, state.split('[').next().unwrap_or(state));
            }
        }
        for (id, &name) in (409..).zip(&LATER_ITEMS).filter(|(_, n)| !n.is_empty()) {
            ids.entry(name).or_insert(id);
            names.entry(id).or_insert(name);
            match name {
                "minecraft:banner" => (0..).zip(BANNERS).for_each(|(damage, dye)| later(id, damage, &format!("minecraft:{dye}_banner"))),
                "minecraft:chorus_fruit_popped" => later(id, 0, "minecraft:popped_chorus_fruit"),
                _ => later(id, 0, name),
            }
        }
        // (Three eggs of 1.8. Until then an egg says which mob it is for in its damage.)
        for (damage, mob) in [(67, "endermite"), (68, "guardian"), (101, "rabbit")] {
            later(383, damage, &format!("minecraft:{mob}_spawn_egg"));
        }
        // (Until 1.12 the purple one is the plain one.)
        later_ids.entry("minecraft:purple_shulker_box").or_insert((229, 0));
        let mut entity_names: HashMap<&'static str, &'static str> = HashMap::new();
        let mut old: Vec<_> = entities.iter().collect();
        old.sort();
        for (&oldname, &new) in old {
            entity_names.entry(new).or_insert(oldname);
        }
        Legacy {
            names,
            blocks,
            known,
            items,
            biomes,
            ids,
            entities,
            state_ids,
            by_name,
            item_ids,
            later_ids,
            entity_names,
        }
    })
}
impl Legacy {
    /// The block for a numeric id and data value. A data value the table has no entry for
    /// (the game ignores unused bits) falls back to the value without its high bit, then to
    /// the lowest one the block has. `None` for ids that are not blocks.
    pub fn block(&self, id: u16, data: u8) -> Option<&BlockState> {
        if id > 255 {
            return None;
        }
        let known = self.known[id as usize];
        if known == 0 {
            return None;
        }
        let data = data & 0x0f;
        let pick = [data, data & 7, known.trailing_zeros() as u8]
            .into_iter()
            .find(|d| known & (1 << d) != 0)?;
        self.blocks[(id as usize) << 4 | pick as usize].as_ref()
    }

    /// Whether the table has an entry for exactly this id and data value.
    pub fn has_exact_block(&self, id: u16, data: u8) -> bool {
        id < 256 && self.known[id as usize] & (1 << (data & 0x0f)) != 0
    }

    /// The current Java biome for a pre-1.18 numeric biome id (biomes the game merged into
    /// others map to the one they became).
    pub fn biome(&self, id: i32) -> Option<&'static str> {
        self.biomes.get(&id).copied()
    }

    /// The pre-1.13 string id of a numeric block id below 256 (`minecraft:log` for 17).
    pub fn block_name(&self, id: u16) -> Option<&'static str> {
        self.names.get(&id).copied()
    }

    /// The number of a block by its name from before 1.13. ([`Self::numeric_id`] says the item's where one has the same name.)
    pub fn block_number(&self, name: &str) -> Option<u16> {
        let own = LIKE_ITEMS.iter().find(|(_, n)| *n == name).map(|(id, _)| *id);
        own.or_else(|| self.numeric_id(name).filter(|id| *id < 256))
    }

    /// The blocks of today that a block from before 1.13 stood for, each once: stone was also granite. Where a state says today what was a block of
    /// its own (a double slab, one that is lit), that state is with it.
    pub fn kinds(&self, id: u16) -> Vec<BlockState> {
        let rows = |written: bool| -> Vec<&BlockState> {
            (0..16).filter(|d| self.has_exact_block(id, *d) && (!written || is_written(id, *d))).filter_map(|d| self.block(id, d)).collect()
        };
        let rows = Some(rows(true)).filter(|r| !r.is_empty()).unwrap_or_else(|| rows(false));
        let mut kinds: Vec<BlockState> = Vec::new();
        for row in &rows {
            if kinds.iter().any(|k| k.name == row.name) {
                continue;
            }
            let mut kind = BlockState::new(row.name.clone());
            let plain = mappings().complete_java(&kind);
            for key in ["type", "lit", "powered", "inverted"] {
                let said = row.properties.get(key).filter(|v| plain.properties.get(key) != Some(*v));
                if let Some(v) = said.filter(|v| rows.iter().all(|r| r.name != row.name || r.properties.get(key) == Some(*v))) {
                    kind.properties.insert(key.into(), v.clone());
                }
            }
            kinds.push(kind);
        }
        kinds
    }

    /// The numbers that a block of today had. There is more than one only for the stem of a mushroom, which was a kind of both.
    pub fn numbers(&self, block: &BlockState) -> Vec<u16> {
        let full = mappings().complete_java(block);
        let mut ids: Vec<u16> = self.numeric_state(&full).map(|(id, _)| id).into_iter().collect();
        for (_, id, _) in self.by_name.get(&full.name).into_iter().flatten().filter(|(state, ..)| *state == full) {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }
        ids
    }

    /// The numeric id and data value that make a block state, or (when no entry is exactly it) the
    /// entry of the same block that agrees with it on most properties.
    pub fn numeric_state(&self, state: &BlockState) -> Option<(u16, u8)> {
        if DOUBLE_PLANTS.contains(&state.name.as_str()) && state.properties.get("half").is_some_and(|h| h == "upper") {
            return Some((175, 8));
        }
        // (A door's number never says all of its state, see `state_score`.)
        if let Some(found) = self.state_ids.get(state).filter(|_| !state.name.ends_with("_door")) {
            return Some(*found);
        }
        let candidates = self.by_name.get(&state.name)?;
        candidates
            .iter()
            .max_by_key(|(s, id, data)| (state_score(state, s), std::cmp::Reverse((*id, *data))))
            .map(|(_, id, data)| (*id, *data))
    }

    /// The numeric id and damage value of a current item name (the lowest damage that makes it).
    pub fn numeric_item(&self, name: &str) -> Option<(u16, u16)> {
        self.item_ids.get(name).copied()
    }

    /// The same with what came from Java 1.8 to 1.12 too. (The older console games lack most of that.)
    pub fn item_number(&self, name: &str) -> Option<(u16, u16)> {
        self.item_ids.get(name).or_else(|| self.later_ids.get(name)).copied()
    }

    /// The pre-1.11 name of a current entity id (`Pig` for `minecraft:pig`).
    pub fn old_entity_name(&self, id: &str) -> Option<&'static str> {
        self.entity_names.get(id).copied()
    }

    /// The numeric id of a pre-1.13 string id such as `minecraft:log` (blocks and items).
    pub fn numeric_id(&self, name: &str) -> Option<u16> {
        self.ids.get(name).copied()
    }

    /// The current id of a pre-1.11 entity name such as `Pig` or `EntityHorse`.
    pub fn entity(&self, name: &str) -> Option<&'static str> {
        self.entities.get(name).copied()
    }

    /// The item for a numeric id and damage value; a damage value with no entry (tools, which
    /// keep their wear there) falls back to damage 0.
    pub fn item(&self, id: u16, damage: u16) -> Option<&'static str> {
        self.items
            .get(&(id, damage))
            .or_else(|| self.items.get(&(id, 0)))
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_legacy_block_is_a_state_the_game_has() {
        let m = mappings();
        let mut bad = Vec::new();
        for id in 0..256u16 {
            for data in 0..16u8 {
                if !legacy().has_exact_block(id, data) {
                    continue;
                }
                let s = legacy().block(id, data).unwrap();
                if !m.is_known_java(s) {
                    bad.push(format!("{id}:{data} {s}"));
                }
            }
        }
        assert!(bad.is_empty(), "{} unknown: {:#?}", bad.len(), &bad[..bad.len().min(40)]);
    }

    #[test]
    fn familiar_blocks() {
        let l = legacy();
        assert_eq!(l.block(0, 0).unwrap().name, "minecraft:air");
        assert_eq!(l.block(1, 5).unwrap().name, "minecraft:andesite");
        assert_eq!(l.block(35, 5).unwrap().name, "minecraft:lime_wool");
        let log = l.block(17, 4).unwrap();
        assert_eq!((log.name.as_str(), log.properties.get("axis").map(String::as_str)), ("minecraft:oak_log", Some("x")));
        let stairs = l.block(53, 6).unwrap();
        assert_eq!(stairs.properties.get("facing").map(String::as_str), Some("south"));
        assert_eq!(stairs.properties.get("half").map(String::as_str), Some("top"));
        // A data value the table lacks falls back.
        assert!(l.block(54, 0).is_some());
        // Not blocks.
        assert!(l.block(200, 0).is_none() || l.block(200, 0).is_some());
        assert!(l.block(300, 0).is_none());
    }

    #[test]
    fn the_nearest_number_keeps_the_piece_and_what_it_is_fixed_to() {
        let number = |text: &str| legacy().numeric_state(&mappings().complete_java(&parse_state(&format!("minecraft:{text}")))).unwrap();
        // Doors: the upper half says the hinge and the power, the lower one the rest.
        assert_eq!(number("oak_door[half=lower,facing=west,open=false,hinge=left,powered=true]"), (64, 2));
        assert_eq!(number("oak_door[half=lower,facing=north,open=true,hinge=right,powered=false]"), (64, 7));
        assert_eq!(number("oak_door[half=upper,facing=west,open=false,hinge=right,powered=false]"), (64, 9));
        assert_eq!(number("iron_door[half=upper,facing=north,open=true,hinge=left,powered=true]"), (71, 10));
        assert_eq!(number("spruce_door[half=upper,facing=north,open=true,hinge=left,powered=false]"), (193, 8));
        // The top of a double plant is one block for all of them.
        assert_eq!(["lilac", "sunflower", "peony"].map(|p| number(&format!("{p}[half=upper]"))), [(175, 8); 3]);
        assert_eq!((number("lilac[half=lower]"), number("tall_grass[half=lower]")), ((175, 1), (175, 2)));
        // Levers and buttons stay on the floor and the ceiling, and lie the way they did.
        assert_eq!(number("lever[face=floor,facing=south,powered=true]"), (69, 13));
        assert_eq!(number("lever[face=floor,facing=east,powered=false]"), (69, 6));
        assert_eq!(number("lever[face=ceiling,facing=south,powered=false]"), (69, 7));
        assert_eq!(number("lever[face=ceiling,facing=east,powered=true]"), (69, 8));
        assert_eq!(number("lever[face=wall,facing=south,powered=true]"), (69, 11));
        assert_eq!(number("stone_button[face=floor,facing=south,powered=false]"), (77, 5));
        assert_eq!(number("oak_button[face=ceiling,facing=west,powered=true]"), (143, 8));
        assert_eq!(number("piston_head[facing=up,short=true,type=sticky]"), (34, 9));
        // Only what a game of then writes itself: it reads a chest of data 0 as air.
        for (name, id) in [("chest", 54), ("furnace", 61), ("ladder", 65), ("oak_wall_sign", 68), ("ender_chest", 130), ("trapped_chest", 146), ("white_wall_banner", 177)] {
            assert_eq!(number(&format!("{name}[facing=north]")), (id, 2), "{name}");
        }
        assert_eq!([number("wall_torch[facing=east]"), number("redstone_wall_torch[facing=east,lit=false]"), number("redstone_wall_torch[facing=east,lit=true]")], [(50, 1), (75, 1), (76, 1)]);
        assert_eq!([number("nether_portal[axis=x]"), number("short_grass"), number("dead_bush"), number("water[level=3]"), number("lava[level=0]")], [(90, 1), (31, 1), (32, 0), (9, 3), (11, 0)]);
    }

    #[test]
    fn old_bedrock_blocks_keep_their_variant() {
        let lime = legacy_bedrock_block("minecraft:stained_hardened_clay", 5).unwrap();
        assert_eq!(lime.name, "minecraft:lime_terracotta");
        let m = mappings();
        assert_eq!(m.bedrock_to_java(&lime.name, &lime.states).unwrap().name, "minecraft:lime_terracotta");
        let birch = legacy_bedrock_block("minecraft:planks", 2).unwrap();
        assert_eq!(m.bedrock_to_java(&birch.name, &birch.states).unwrap().name, "minecraft:birch_planks");
        assert!(legacy_bedrock_block("minecraft:not_a_block", 0).is_none());
    }

    #[test]
    fn val_palette_entries_keep_their_variant() {
        use mctk_nbt::NamedTag;
        let mut c = Compound::new();
        c.insert("name".into(), Tag::String("minecraft:stained_hardened_clay".into()));
        c.insert("val".into(), Tag::Short(5));
        let b = BedrockBlock::from_nbt(&NamedTag { name: String::new(), tag: Tag::Compound(c) }).unwrap();
        assert_eq!(b.name, "minecraft:lime_terracotta");
    }

    #[test]
    fn every_block_of_then_has_its_name_and_its_kinds() {
        let l = legacy();
        let unnamed: Vec<_> = (0..=252).chain([255]).filter(|id| l.block_name(*id).and_then(|n| l.block_number(n)) != Some(*id)).collect();
        assert!(unnamed.is_empty(), "{unnamed:?}");
        assert_eq!((l.block_number("minecraft:cake"), l.numeric_id("minecraft:cake"), l.block_number("minecraft:stick")), (Some(92), Some(354), None));
        let kinds = |id: u16| l.kinds(id).iter().map(|k| k.to_string().replace("minecraft:", "")).collect::<Vec<_>>().join(" ");
        assert_eq!(kinds(1), "stone granite polished_granite diorite polished_diorite andesite polished_andesite");
        assert_eq!([kinds(31), kinds(50), kinds(61), kinds(62), kinds(75)], ["short_grass fern", "wall_torch torch", "furnace", "furnace[lit=true]", "redstone_wall_torch[lit=false] redstone_torch[lit=false]"]);
        assert_eq!([kinds(204), kinds(205), kinds(9), kinds(8)], ["purpur_slab[type=double]", "purpur_slab", "water", "water"]);
        assert_eq!((l.numbers(&BlockState::new("minecraft:mushroom_stem")), l.numbers(&BlockState::new("minecraft:furnace"))), (vec![99, 100], vec![61]));
    }

    #[test]
    fn biomes_ids_and_entities() {
        let l = legacy();
        assert_eq!(l.biome(4), Some("minecraft:forest"));
        assert_eq!(l.biome(18), Some("minecraft:forest"));
        assert_eq!(l.numeric_id("minecraft:log"), Some(17));
        assert_eq!(l.numeric_id("minecraft:diamond_sword"), Some(276));
        assert_eq!(l.entity("Pig"), Some("minecraft:pig"));
        assert_eq!(l.entity("EntityHorse"), Some("minecraft:horse"));
        let m = mappings();
        let names: Vec<_> = m.java_biome_names().collect();
        for (id, n) in &l.biomes {
            assert!(names.contains(n), "{id} {n}");
        }
    }

    #[test]
    fn items_have_current_names() {
        let l = legacy();
        assert_eq!(l.item(276, 0), Some("minecraft:diamond_sword"));
        assert_eq!(l.item(276, 57), Some("minecraft:diamond_sword"));
        assert_eq!(l.item(351, 1), Some("minecraft:red_dye"));
        // What came from 1.8 to 1.12, by the name it had then.
        let named = |name: &str, damage: u16| l.numeric_id(name).and_then(|n| l.item(n, damage));
        for (old, damage, now) in [
            ("spruce_fence", 0, "spruce_fence"), ("acacia_door", 0, "acacia_door"), ("concrete", 4, "yellow_concrete"), ("banner", 4, "blue_banner"),
            ("silver_shulker_box", 0, "light_gray_shulker_box"), ("prismarine", 1, "prismarine_bricks"), ("slime", 0, "slime_block"),
            ("chorus_fruit_popped", 0, "popped_chorus_fruit"), ("elytra", 57, "elytra"), ("rabbit", 0, "rabbit"), ("magma", 0, "magma_block"),
        ] {
            assert_eq!(named(&format!("minecraft:{old}"), damage), Some(format!("minecraft:{now}").as_str()), "{old} {damage}");
        }
        assert_eq!((l.item_number("minecraft:spruce_door"), l.item_number("minecraft:red_sandstone_slab")), (Some((427, 0)), Some((182, 0))));
        assert_eq!((l.item_number("minecraft:white_banner"), l.item_number("minecraft:daylight_detector")), (Some((425, 15)), Some((151, 0))));
        assert_eq!((l.block_name(427), l.block_name(193)), (Some("minecraft:spruce_door"), Some("minecraft:spruce_door")));
        assert_eq!((l.item(383, 68), l.item_number("minecraft:rabbit_spawn_egg")), (Some("minecraft:guardian_spawn_egg"), Some((383, 101))));
        // (The number alone tells the older console games' items: those stay as they were.)
        assert_eq!(l.numeric_item("minecraft:spruce_door"), None);
        let items = crate::item_mappings();
        let bad: Vec<_> = l
            .items
            .iter()
            .filter(|(_, n)| items.java_to_bedrock(n).is_none())
            .map(|((i, d), n)| format!("{i}:{d} {n}"))
            .collect();
        assert!(bad.is_empty(), "{} unknown items: {:#?}", bad.len(), &bad[..bad.len().min(40)]);
    }
}
