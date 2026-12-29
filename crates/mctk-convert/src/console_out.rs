//! Java to the legacy console games.
//!
//! The reverse of `legacy_up`: a 26.x Java world becomes the save of a console game, using the
//! tables the Java game itself made (`legacy_tables`, read the other way). A console world holds
//! only what the console game defines (`console_ids.tsv`, read from its source), so a block it
//! has no id for goes through the replacement engine first, like a block Bedrock cannot hold.
//!
//! The container follows the platform: Xbox 360 `savegame.dat` (big-endian, LZX), PS3 `GAMEDATA`
//! (big-endian, deflate). A Windows 64 `saveData.ms` (little-endian, zlib) is the same code with
//! another byte order; it is what the converter is tested with, since that game runs on a PC.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::Ordering;

use indexmap::IndexMap;
use mctk_anvil::{ChunkPos, Region};
use mctk_console::{
    ArchiveEntry, ConsoleRegionBuilder, ConsoleSave, Platform, RawConsoleChunk, SaveArchive, console_block_index,
};
use mctk_java::{BlockState, BlockStorage, Chunk, JavaWorld};
use mctk_nbt::{Compound, List, NamedTag, Tag, TagType};
use mctk_registry::{BlockDef, Edition, Registry, Renames};
use mctk_replace::{Action, ReplacementMap};

use crate::Error;
use crate::depth::DepthMode;
use crate::java_entities::{Form, block_entity_convert, entity_convert};
use crate::java_items::Notes;
use crate::java_level::LevelData;
use crate::legacy_tables::{LegacyTables, canonical};
use crate::options::{ConsoleFormat, ConvertOptions, Progress};

fn s(v: &str) -> Tag {
    Tag::String(v.into())
}

fn list(ty: TagType, tags: Vec<Tag>) -> Tag {
    Tag::List(List::from_tags(ty, tags).expect("one type"))
}

fn num(c: &Compound, k: &str) -> Option<i64> {
    c.get(k).and_then(Tag::as_i64)
}

fn float(c: &Compound, k: &str) -> Option<f64> {
    c.get(k).and_then(Tag::as_f64)
}

/// What a console world can hold, as a Java registry: the blocks and states of the table whose
/// legacy block the console game defines. Properties that Java works out from the neighbours keep
/// every value, since the console stores none of them.
pub fn legacy_registry(java: &Registry) -> Registry {
    legacy_registry_in(java, false)
}

/// [`legacy_registry`], for the newer console games when `newer` (see [`crate::legacy_tables::NEWER_BLOCKS`]).
pub fn legacy_registry_in(java: &Registry, newer: bool) -> Registry {
    let t = LegacyTables::get();
    let mut reg = Registry::new(Edition::Java, "Legacy console");
    let mut values: IndexMap<String, IndexMap<String, Vec<String>>> = IndexMap::new();
    for (_, state) in t.console_states_in(newer) {
        let entry = values.entry(state.name.clone()).or_default();
        for (k, v) in &state.properties {
            let list = entry.entry(k.clone()).or_default();
            if !list.contains(v) {
                list.push(v.clone());
            }
        }
    }
    for (name, mut props) in values {
        let Some(def) = java.blocks.get(&name) else { continue };
        // A property the canonical form drops is not the console's to limit.
        let probe = {
            let mut s = BlockState::new(name.clone());
            for (k, vs) in &props {
                s.properties.insert(k.clone(), vs[0].clone());
            }
            s
        };
        let kept = canonical(&probe);
        for (k, vs) in props.iter_mut() {
            if !kept.properties.contains_key(k) {
                if let Some(all) = def.properties.get(k) {
                    *vs = all.clone();
                }
            }
        }
        // The console has no waterlogging; a waterlogged block loses its water.
        // (It is dropped and the water kept, so either value is carried over.)
        if let Some(all) = def.properties.get("waterlogged") {
            props.insert("waterlogged".into(), all.clone());
        }
        let defaults = def.defaults.clone();
        reg.blocks.insert(name, BlockDef { properties: props, defaults });
    }
    // Beds of every colour: the colour lives in a tile entity, so each is the one console bed.
    if let Some(red) = reg.blocks.get("minecraft:red_bed").cloned() {
        for dye in crate::block_entities_more::DYES.iter() {
            reg.blocks.entry(format!("minecraft:{dye}_bed")).or_insert_with(|| red.clone());
        }
    }
    // Properties the table never mentions (waterlogged) are not part of the console's blocks.
    reg
}

/// Item names of the console games (those of Java 1.12) that no table knows.
const CONSOLE_ONLY_NAMES: &[&str] = &[
    "minecraft:skull", "minecraft:banner", "minecraft:bed", "minecraft:stained_glass", "minecraft:lit_redstone_lamp",
    "minecraft:command_block_minecart",
];

const ENCHANTMENTS: &[(&str, i64)] = &[
    ("protection", 0),
    ("fire_protection", 1),
    ("feather_falling", 2),
    ("blast_protection", 3),
    ("projectile_protection", 4),
    ("respiration", 5),
    ("aqua_affinity", 6),
    ("thorns", 7),
    ("sharpness", 16),
    ("smite", 17),
    ("bane_of_arthropods", 18),
    ("knockback", 19),
    ("fire_aspect", 20),
    ("looting", 21),
    ("efficiency", 32),
    ("silk_touch", 33),
    ("unbreaking", 34),
    ("fortune", 35),
    ("power", 48),
    ("punch", 49),
    ("flame", 50),
    ("infinity", 51),
    ("depth_strider", 8),
    ("frost_walker", 9),
    ("binding_curse", 10),
    ("sweeping", 22),
    ("luck_of_the_sea", 61),
    ("lure", 62),
    ("mending", 70),
    ("vanishing_curse", 71),
    ("impaling", 80),
    ("riptide", 81),
    ("loyalty", 82),
    ("channeling", 83),
];

/// The first number of the trident's enchantments, which only the current games have.
const TRIDENT: i64 = 80;

/// The text of a JSON chat component, as plain text.
fn plain_text(json: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(json) {
        Ok(serde_json::Value::String(t)) => t,
        Ok(serde_json::Value::Object(o)) => {
            let mut out = o.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string();
            if let Some(extra) = o.get("extra").and_then(|e| e.as_array()) {
                for part in extra {
                    out += part.get("text").and_then(|t| t.as_str()).unwrap_or("");
                }
            }
            out
        }
        _ => json.to_string(),
    }
}

/// The damage value of a 1.8 potion for a Java potion name, and whether it is thrown.
pub(crate) fn potion_damage(name: &str, splash: bool) -> i64 {
    let bare = name.trim_start_matches("minecraft:");
    let (kind, base) = match bare.split_once('_') {
        Some(("strong", rest)) => (32, rest),
        Some(("long", rest)) => (64, rest),
        _ => (0, bare),
    };
    const BASE: [&str; 15] = [
        "", "regeneration", "swiftness", "fire_resistance", "poison", "healing", "night_vision", "", "weakness", "strength",
        "slowness", "leaping", "harming", "water_breathing", "invisibility",
    ];
    let low = BASE.iter().position(|b| !b.is_empty() && *b == base);
    let damage = match (low, bare) {
        (Some(i), _) => 8192 + i as i64 + kind,
        (None, "awkward") => 16,
        (None, "thick") => 32,
        (None, "mundane") => 8192,
        _ => 0,
    };
    damage + if splash { 16384 } else { 0 }
}

/// The text id the current console games hold for the item with this legacy number: the number for a block
/// (below 256) and the 1.12 name for any other item the converter knows by name. Used by the editors to write
/// the stacks they add the way the converter does.
pub fn current_item_text(id: i16) -> String {
    match console_names().item_names.get(&id) {
        Some(n) if id >= 256 => n.clone(),
        _ => id.to_string(),
    }
}

/// The item ids of the door items. The door's block id (64, 71, 193-197) is no item, and the game drops it from
/// a chest (checked in RPCS3).
fn door_item(name: &str) -> Option<i16> {
    Some(match name.trim_start_matches("minecraft:") {
        "oak_door" => 324,
        "iron_door" => 330,
        "spruce_door" => 427,
        "birch_door" => 428,
        "jungle_door" => 429,
        "acacia_door" => 430,
        "dark_oak_door" => 431,
        _ => return None,
    })
}

thread_local! {
    /// Set while a chunk of the current console games is converted: their items, entities and block entities
    /// are written the way those games hold them (ids as text, the 1.12 names, the fuller entity fields),
    /// where the legacy format keeps numeric item ids and the old entity names.
    static CURRENT_DIALECT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` writing for the current console games (`current`) or the older ones.
pub(crate) fn in_dialect<T>(current: bool, f: impl FnOnce() -> T) -> T {
    let before = current_dialect();
    CURRENT_DIALECT.with(|c| c.set(current));
    let out = f();
    CURRENT_DIALECT.with(|c| c.set(before));
    out
}

fn current_dialect() -> bool {
    CURRENT_DIALECT.with(std::cell::Cell::get)
}

/// What the current console games hold items and entities under (`data/console_items.tsv`,
/// `data/console_entities.tsv`, read off a converted save of a probe world), keyed by the Java name without
/// `minecraft:`.
struct ConsoleNames {
    items: HashMap<String, (String, i16)>,
    entities: HashMap<String, String>,
    /// The name of an item the legacy table gives a number above 255 (apple 260 is `minecraft:apple`).
    item_names: HashMap<i16, String>,
}

fn console_names() -> &'static ConsoleNames {
    static NAMES: std::sync::OnceLock<ConsoleNames> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        let rows = |text: &'static str| text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).map(|l| l.trim_end().split('\t').collect::<Vec<_>>()).collect::<Vec<_>>();
        let t = LegacyTables::get();
        let mut items = HashMap::new();
        let mut item_names = HashMap::new();
        for r in rows(mctk_registry::updates::text("crates/mctk-convert/data/console_items.tsv", include_str!("../data/console_items.tsv"))) {
            if r.len() < 3 {
                continue;
            }
            let damage = r[2].parse::<i16>().unwrap_or(0);
            if r[1].starts_with("minecraft:") {
                if let Some((id, _, _)) = t.console_item(&format!("minecraft:{}", r[0])) {
                    item_names.entry(id).or_insert_with(|| r[1].to_string());
                }
            }
            items.insert(r[0].to_string(), (r[1].to_string(), damage));
        }
        let entities = rows(mctk_registry::updates::text("crates/mctk-convert/data/console_entities.tsv", include_str!("../data/console_entities.tsv"))).into_iter().filter(|r| r.len() >= 2).map(|r| (r[0].to_string(), r[1].to_string())).collect();
        ConsoleNames { items, entities, item_names }
    })
}

/// The five corals, by their number in the console games' blocks and items.
const CORALS: [&str; 5] = ["tube", "brain", "bubble", "fire", "horn"];

/// Which coral a dead one that stands is (`dead_tube_coral`, not its block or its fans). The console games have none: they let corals
/// die only as blocks and fans.
fn dead_coral(name: &str) -> Option<usize> {
    let kind = name.trim_start_matches("minecraft:").strip_prefix("dead_")?.strip_suffix("_coral")?;
    CORALS.iter().position(|c| *c == kind)
}

/// The name and damage the newer console games hold a block item under, where the block has an id above 255.
/// Such a number is another item (306 is the iron helmet, not the acacia button), so these go by name. The
/// names are the ones the game's own program registers its items by.
fn extended_item(name: &str) -> Option<(String, i16)> {
    extended_value(&BlockState::new(name))?;
    let bare = name.trim_start_matches("minecraft:");
    let (dead, rest) = match bare.strip_prefix("dead_") {
        Some(r) => (true, r),
        None => (false, bare),
    };
    let coral = CORALS.iter().enumerate().find_map(|(i, k)| Some((i as i16, rest.strip_prefix(k)?.strip_prefix("_coral")?)));
    let (game, damage) = match coral {
        Some((kind, "")) if !dead => ("coral".to_string(), kind),
        Some((kind, "_block")) => ("coral_block".to_string(), kind + if dead { 8 } else { 0 }),
        Some((kind, "" | "_fan")) => (if dead { "coral_fan_dead" } else { "coral_fan" }.to_string(), kind),
        Some(_) => return None,
        None => match bare {
            "seagrass" => ("sea_grass".to_string(), 0),
            "prismarine_brick_stairs" => ("prismarine_bricks_stairs".to_string(), 0),
            "prismarine_brick_slab" => ("prismarine_slab".to_string(), 1),
            "dark_prismarine_slab" => ("prismarine_slab".to_string(), 2),
            other => match (other.strip_prefix("stripped_").and_then(|n| n.strip_suffix("_log")), other.strip_suffix("_wood")) {
                (Some(wood), _) => (format!("stripped_log_{wood}"), 0),
                (_, Some(wood)) => (format!("bark_{wood}"), 0),
                _ => (other.to_string(), 0),
            },
        },
    };
    Some((format!("minecraft:{game}"), damage))
}

/// The item of today that [`item_to_legacy`] writes for the current console games as this text id and damage.
pub(crate) fn item_written_as(id: &str, damage: i16) -> Option<&'static str> {
    static WRITTEN: std::sync::OnceLock<HashMap<String, Vec<(i16, &'static str)>>> = std::sync::OnceLock::new();
    let written = WRITTEN.get_or_init(|| {
        let mut all: HashMap<String, Vec<(i16, &'static str)>> = HashMap::new();
        // (The games have no smooth red sandstone. It is written as the cut one, by the name and damage a game saves that one with.)
        for name in mctk_mapping::newest_java().iter().flat_map(|r| &r.items).filter(|n| *n != "minecraft:smooth_red_sandstone") {
            // (Nor a dead coral that stands: it goes as its fan. Until 2.0.0 it had a number here that is none in the games.)
            if let Some(kind) = dead_coral(name) {
                all.entry("minecraft:coral".into()).or_default().push((8 + kind as i16, name));
                continue;
            }
            // (Bark went as a log's damage until then, as it does in the older games.)
            if let Some((id, damage)) = console_names().items.get(name.trim_start_matches("minecraft:")).filter(|_| name.ends_with("_wood")) {
                all.entry(id.clone()).or_default().push((*damage, name));
            }
            let stack = Compound::from([("id".to_string(), s(name)), ("Count".to_string(), Tag::Byte(1))]);
            let Some(old) = in_dialect(true, || item_to_legacy(&stack, &mut Notes::default())) else { continue };
            if let (Some(id), Some(damage)) = (old.get("id").and_then(Tag::as_str), num(&old, "Damage")) {
                all.entry(id.to_string()).or_default().push((damage as i16, name));
            }
        }
        all
    });
    written.get(id)?.iter().find(|(d, _)| *d == damage).map(|(_, name)| *name)
}

/// A 1.20.1 item stack as a legacy one (numeric `id`, `Damage`, `tag`), or None when the console
/// game has no such item.
pub(crate) fn item_to_legacy(it: &Compound, notes: &mut Notes) -> Option<Compound> {
    let t = LegacyTables::get();
    let name = it.get("id")?.as_str()?;
    let tag = it.get("tag").and_then(Tag::as_compound).cloned().unwrap_or_default();
    // The text id of an item the legacy table lacks (current dialect only).
    let mut named: Option<String> = None;
    let (id, mut damage, keeps) = if matches!(name, "minecraft:potion" | "minecraft:splash_potion") {
        let potion = tag.get("Potion").and_then(Tag::as_str).unwrap_or("minecraft:water");
        (373, potion_damage(potion, name == "minecraft:splash_potion") as i16, false)
    } else if name == "minecraft:filled_map" {
        (358, num(&tag, "map").unwrap_or(0) as i16, false)
    } else if let Some(door) = current_dialect().then(|| door_item(name)).flatten() {
        (door, 0, false)
    } else if name == "minecraft:shulker_box" {
        // The console has no undyed shulker box; purple is the colour it looks like.
        (229, 0, false)
    } else if let Some((sid, dmg)) = extended_item(name).filter(|_| current_dialect() || !name.ends_with("_wood")) {
        // (The older games have the bark as a log's damage: that is in the table.)
        if !current_dialect() {
            notes.add(format!("{name} does not exist in the console game"));
            return None;
        }
        if dead_coral(name).is_some() {
            notes.add(format!("{name} does not exist in the console game, a dead coral fan takes its place"));
        }
        named = Some(sid);
        (0, dmg, false)
    } else if let Some((sid, dmg)) = current_dialect()
        .then(|| console_names().items.get(name.trim_start_matches("minecraft:")))
        .flatten()
        .filter(|(sid, _)| !name.ends_with("_spawn_egg") && (sid.chars().all(|c| c.is_ascii_digit()) || sid.starts_with("minecraft:")))
        .filter(|_| !t.console_item(name).is_some_and(|(_, _, keeps)| keeps))
        // The item table has a door as its block id (64, 71), which is no item: the game drops such a
        // stack (seen in RPCS3). Where the table has a real item above 255 for the name, that wins.
        .filter(|(sid, _)| match (t.console_item(name), sid.parse::<i16>()) {
            (Some((legacy, _, _)), Ok(named_id)) => !(legacy >= 256 && named_id < 256),
            _ => true,
        })
    {
        // The item table's own id, where the damage is no wear.
        named = Some(sid.clone());
        (0, *dmg, false)
    } else if let Some(found) = t.console_item(name) {
        found
    } else if let Some((sid, dmg)) = current_dialect().then(|| console_names().items.get(name.trim_start_matches("minecraft:"))).flatten() {
        named = Some(sid.clone());
        if name.ends_with("_spawn_egg") && *dmg == 0 {
            notes.add(format!("{name}: the console game's number for that mob's egg is not known, left out"));
            return None;
        }
        (0, *dmg, false)
    } else if current_dialect() && CONSOLE_ONLY_NAMES.contains(&name) {
        // A console save's own item that newer Java calls something else: it goes back as it was.
        named = Some(name.to_string());
        (0, 0, true)
    } else {
        notes.add(format!("{name} does not exist in the console game"));
        return None;
    };
    let mut out = Compound::new();
    if let Some(slot) = it.get("Slot") {
        out.insert("Slot".into(), slot.clone());
    }
    let mut legacy_tag = Compound::new();
    for (k, v) in &tag {
        match (k.as_str(), v) {
            ("Damage", v) => {
                if keeps {
                    damage = v.as_i64().unwrap_or(0) as i16;
                }
            }
            ("Potion" | "CustomPotionEffects" | "custom_potion_effects" | "map" | "EntityTag" | "BlockStateTag", _) => {}
            ("LodestonePos" | "LodestoneDimension" | "LodestoneTracked", _) => {}
            ("Enchantments" | "StoredEnchantments", Tag::List(l)) => {
                let mut converted = Vec::new();
                for e in l.iter().filter_map(Tag::as_compound) {
                    let ench = e.get("id").and_then(Tag::as_str).map(|n| n.trim_start_matches("minecraft:"));
                    match ench.and_then(|n| ENCHANTMENTS.iter().find(|(name, id)| *name == n && (*id < TRIDENT || current_dialect()))) {
                        Some((_, id)) => converted.push(Tag::Compound(Compound::from([
                            ("id".to_string(), Tag::Short(*id as i16)),
                            ("lvl".to_string(), Tag::Short(num(e, "lvl").unwrap_or(1) as i16)),
                        ]))),
                        None => notes.add(format!("enchantment {} does not exist in the console game", ench.unwrap_or("?"))),
                    }
                }
                let key = if k == "Enchantments" { "ench" } else { "StoredEnchantments" };
                legacy_tag.insert(key.into(), list(TagType::Compound, converted));
            }
            ("display", Tag::Compound(d)) => {
                let mut d = d.clone();
                crate::java_numeric::plain_display(&mut d);
                if !d.is_empty() {
                    legacy_tag.insert("display".into(), Tag::Compound(d));
                }
            }
            // (Strengths go by their names of then, and whose head it is as text.)
            ("AttributeModifiers" | "SkullOwner", _) => {
                let mut then = Compound::from([(k.clone(), v.clone())]);
                crate::java_entities::before_1_16(&mut then);
                legacy_tag.extend(then);
            }
            // (What is in a box, and the colors on a banner, which count from black here. And what else is said of the block, which commands do.)
            ("BlockEntityTag", Tag::Compound(held)) => {
                let mut held = held.clone();
                if let Some(inside) = held.get("Items").cloned() {
                    held.insert("Items".into(), items_to_legacy(Some(&inside), notes));
                }
                if let Some(Tag::Compound(record)) = held.shift_remove("RecordItem") {
                    held.extend(item_to_legacy(&record, notes).map(|record| ("RecordItem".to_string(), Tag::Compound(record))));
                }
                crate::java_numeric::old_pattern_colours(&mut held);
                crate::java_numeric::plain_name(&mut held);
                crate::java_java::said_of_block(&mut held, 0, notes);
                spawner_item(&mut held);
                for line in ["Text1", "Text2", "Text3", "Text4"] {
                    if let Some(text) = held.get(line).and_then(Tag::as_str).map(plain_text) {
                        held.insert(line.into(), s(&text));
                    }
                }
                // (Signs have no dye and no glow here.)
                for key in ["Color", "GlowingText"] {
                    held.shift_remove(key);
                }
                legacy_tag.insert(k.clone(), Tag::Compound(held));
            }
            _ => {
                legacy_tag.insert(k.clone(), v.clone());
            }
        }
    }
    crate::java_numeric::rules_then(&mut legacy_tag);
    if current_dialect() {
        // The current games hold an item's id as text: the number for a block, the name for any other item.
        let text = named.unwrap_or_else(|| match console_names().item_names.get(&id) {
            Some(n) if id >= 256 => n.clone(),
            _ => id.to_string(),
        });
        out.insert("id".into(), s(&text));
    } else {
        out.insert("id".into(), Tag::Short(id));
    }
    out.insert("Count".into(), Tag::Byte(num(it, "Count").unwrap_or(1) as i8));
    out.insert("Damage".into(), Tag::Short(damage));
    if !legacy_tag.is_empty() {
        out.insert("tag".into(), Tag::Compound(legacy_tag));
    }
    Some(out)
}

fn items_to_legacy(t: Option<&Tag>, notes: &mut Notes) -> Tag {
    let converted: Vec<Tag> = match t {
        Some(Tag::List(l)) => l.iter().filter_map(Tag::as_compound).filter_map(|c| item_to_legacy(c, notes)).map(Tag::Compound).collect(),
        _ => Vec::new(),
    };
    list(TagType::Compound, converted)
}

/// Java entity ids to the console game's, for the ones it has.
const ENTITIES: &[(&str, &str)] = &[
    ("item", "Item"),
    ("falling_block", "FallingSand"),
    ("experience_orb", "XPOrb"),
    ("painting", "Painting"),
    ("arrow", "Arrow"),
    ("snowball", "Snowball"),
    ("fireball", "Fireball"),
    ("small_fireball", "SmallFireball"),
    ("ender_pearl", "ThrownEnderpearl"),
    ("eye_of_ender", "EyeOfEnderSignal"),
    ("experience_bottle", "ThrownExpBottle"),
    ("item_frame", "ItemFrame"),
    ("tnt", "PrimedTnt"),
    ("minecart", "Minecart"),
    ("chest_minecart", "Minecart"),
    ("furnace_minecart", "Minecart"),
    ("boat", "Boat"),
    ("creeper", "Creeper"),
    ("skeleton", "Skeleton"),
    ("wither_skeleton", "Skeleton"),
    ("spider", "Spider"),
    ("giant", "Giant"),
    ("zombie", "Zombie"),
    ("zombie_villager", "Zombie"),
    ("slime", "Slime"),
    ("ghast", "Ghast"),
    ("zombified_piglin", "PigZombie"),
    ("enderman", "Enderman"),
    ("cave_spider", "CaveSpider"),
    ("silverfish", "Silverfish"),
    ("blaze", "Blaze"),
    ("magma_cube", "LavaSlime"),
    ("ender_dragon", "EnderDragon"),
    ("pig", "Pig"),
    ("sheep", "Sheep"),
    ("cow", "Cow"),
    ("chicken", "Chicken"),
    ("squid", "Squid"),
    ("wolf", "Wolf"),
    ("mooshroom", "MushroomCow"),
    ("snow_golem", "SnowMan"),
    ("ocelot", "Ozelot"),
    ("cat", "Ozelot"),
    ("iron_golem", "VillagerGolem"),
    ("villager", "Villager"),
    ("end_crystal", "EnderCrystal"),
];

/// Entity names in the PS3 game's own table that differ from the Java ones (or from the entity table's, where
/// the game has no such name: it has ocelots, not cats).
const GAME_RENAMED: &[(&str, &str)] = &[
    ("cat", "ocelot"),
    ("snow_golem", "snowman"),
    ("eye_of_ender", "eye_of_ender_signal"),
    ("experience_bottle", "xp_bottle"),
    ("evoker_fangs", "evocation_fangs"),
    ("illusioner", "illusion_illager"),
    ("vindicator", "vindication_illager"),
    ("firework_rocket", "fireworks_rocket"),
    ("tropical_fish", "tropicalfish"),
];

/// Entities the game's table holds under their Java names that `data/console_entities.tsv` lacks.
const GAME_SAME: &[&str] = &[
    "area_effect_cloud", "dragon_fireball", "egg", "leash_knot", "llama_spit", "potion", "shulker_bullet", "spawner_minecart",
    "spectral_arrow", "stray", "tnt_minecart", "trident", "turtle", "vex", "wither_skull",
];

/// The name the newer console games hold the entity under, when it is known.
fn game_entity_name(id: &str) -> Option<String> {
    if let Some((_, game)) = GAME_RENAMED.iter().find(|(j, _)| *j == id) {
        return Some(format!("minecraft:{game}"));
    }
    if GAME_SAME.contains(&id) {
        return Some(format!("minecraft:{id}"));
    }
    console_names().entities.get(id).cloned()
}

/// Renames Java entities to the ones the console game can hold, before anything else looks at them: the boats
/// of every wood are one entity with a `Type`, and a few newer mobs stand in as their nearest relative.
fn alias_entity(e: &mut Compound, notes: &mut Notes) {
    if let Some(Tag::List(riders)) = e.get_mut("Passengers") {
        for p in riders.iter_mut().filter_map(Tag::as_compound_mut) {
            alias_entity(p, notes);
        }
    }
    let Some(id) = e.get("id").and_then(Tag::as_str).map(|n| n.trim_start_matches("minecraft:").to_string()) else { return };
    if let Some(wood) = id.strip_suffix("_boat").or_else(|| id.strip_suffix("_raft")) {
        let (wood, chest) = match wood.strip_suffix("_chest") {
            Some(w) => (w, true),
            None => (wood, false),
        };
        let kept = ["oak", "spruce", "birch", "jungle", "acacia", "dark_oak"].contains(&wood);
        if !kept {
            notes.add(format!("{id} becomes an oak boat"));
        }
        if chest {
            notes.add("boats with chests become plain boats; what they held is left out");
        }
        e.insert("Type".into(), s(if kept { wood } else { "oak" }));
        e.insert("id".into(), s("minecraft:boat"));
        return;
    }
    let to = match id.as_str() {
        "splash_potion" | "lingering_potion" => "potion",
        "glow_item_frame" => "item_frame",
        "glow_squid" => "squid",
        "trader_llama" => "llama",
        "wandering_trader" => "villager",
        "bogged" | "parched" => "skeleton",
        // (The older games have neither.)
        "stray" if !current_dialect() => "skeleton",
        "husk" if !current_dialect() => "zombie",
        _ => return,
    };
    if to != "potion" {
        notes.add(format!("{id} becomes {to}"));
    }
    e.insert("id".into(), s(&format!("minecraft:{to}")));
}

/// Sets the dimension an entity and its riders say they are in.
fn set_dimension(e: &mut Compound, dim: i32) {
    if e.contains_key("Dimension") {
        e.insert("Dimension".into(), Tag::Int(dim));
    }
    if let Some(Tag::List(riders)) = e.get_mut("Passengers") {
        for p in riders.iter_mut().filter_map(Tag::as_compound_mut) {
            set_dimension(p, dim);
        }
    }
}

fn uuid_longs(c: &Compound) -> Option<(i64, i64)> {
    match c.get("UUID") {
        Some(Tag::IntArray(u)) if u.len() == 4 => {
            Some((((u[0] as i64) << 32) | (u[1] as u32 as i64), ((u[2] as i64) << 32) | (u[3] as u32 as i64)))
        }
        _ => None,
    }
}

/// One 1.20.1 entity as a legacy one, with the fields the console game reads. False when the
/// console game has no such entity.
pub(crate) fn entity_to_legacy(e: &Compound, notes: &mut Notes) -> Option<Compound> {
    let id = e.get("id")?.as_str()?.trim_start_matches("minecraft:").to_string();
    let current = current_dialect();
    let old_name: &str = match ENTITIES.iter().find(|(n, _)| *n == id) {
        Some((_, old)) => old,
        // The newer games have more mobs (bats, horses, the aquatic ones, ...) under their own names.
        None => match current.then(|| game_entity_name(&id)).flatten() {
            Some(_) => "",
            None => {
                notes.add(format!("entity {id} does not exist in the console game"));
                return None;
            }
        },
    };
    let old = &old_name;
    let mut out = Compound::new();
    // The ones the game's table does not rename keep their 1.12 names, which the newer games read too.
    let written = if current { game_entity_name(&id).unwrap_or_else(|| format!("minecraft:{id}")) } else { old_name.to_string() };
    out.insert("id".into(), s(&written));
    for k in ["Pos", "Motion", "Rotation"] {
        if let Some(v) = e.get(k) {
            out.insert(k.into(), v.clone());
        }
    }
    out.insert("FallDistance".into(), Tag::Float(float(e, "FallDistance").unwrap_or(0.0) as f32));
    out.insert("Fire".into(), Tag::Short(num(e, "Fire").unwrap_or(-1) as i16));
    out.insert("Air".into(), Tag::Short(num(e, "Air").unwrap_or(300) as i16));
    out.insert("OnGround".into(), Tag::Byte(num(e, "OnGround").unwrap_or(1) as i8));
    if let Some((most, least)) = uuid_longs(e) {
        out.insert("UUIDMost".into(), Tag::Long(most));
        out.insert("UUIDLeast".into(), Tag::Long(least));
    }
    let living = !matches!(
        *old,
        "Item" | "FallingSand" | "XPOrb" | "Painting" | "Arrow" | "Snowball" | "Fireball" | "SmallFireball" | "ThrownEnderpearl" | "EyeOfEnderSignal"
            | "ThrownExpBottle" | "ItemFrame" | "PrimedTnt" | "Minecart" | "Boat" | "EnderCrystal"
    ) && !(id.ends_with("minecart") || id.ends_with("boat") || id.ends_with("_raft"))
        && !matches!(
            id.as_str(),
            "area_effect_cloud" | "dragon_fireball" | "egg" | "evoker_fangs" | "firework_rocket" | "leash_knot" | "llama_spit" | "potion" | "shulker_bullet" | "spectral_arrow" | "trident" | "wither_skull"
        );
    if living {
        out.insert("Health".into(), Tag::Short(float(e, "Health").unwrap_or(10.0).round() as i16));
        for k in ["HurtTime", "DeathTime", "AttackTime"] {
            out.insert(k.into(), Tag::Short(num(e, k).unwrap_or(0) as i16));
        }
        if let Some(Tag::List(effects)) = e.get("ActiveEffects") {
            let converted: Vec<Tag> = effects
                .iter()
                .filter_map(Tag::as_compound)
                .map(|x| {
                    Tag::Compound(Compound::from([
                        ("Id".to_string(), Tag::Byte(num(x, "Id").unwrap_or(0) as i8)),
                        ("Amplifier".to_string(), Tag::Byte(num(x, "Amplifier").unwrap_or(0) as i8)),
                        ("Duration".to_string(), Tag::Int(num(x, "Duration").unwrap_or(0) as i32)),
                    ]))
                })
                .collect();
            out.insert("ActiveEffects".into(), list(TagType::Compound, converted));
        }
    }
    if let Some(a) = num(e, "Age") {
        out.insert("Age".into(), Tag::Int(a as i32));
    }
    if let Some(l) = num(e, "InLove") {
        out.insert("InLove".into(), Tag::Int(l as i32));
    }
    let flag = |k: &str| num(e, k).unwrap_or(0) as i8;
    match *old {
        "Pig" => {
            out.insert("Saddle".into(), Tag::Byte(flag("Saddle")));
        }
        "Sheep" => {
            out.insert("Sheared".into(), Tag::Byte(flag("Sheared")));
            out.insert("Color".into(), Tag::Byte(flag("Color")));
        }
        "Wolf" => {
            out.insert("Angry".into(), Tag::Byte(flag("Angry")));
            out.insert("CollarColor".into(), Tag::Byte(num(e, "CollarColor").unwrap_or(14) as i8));
            out.insert("Sitting".into(), Tag::Byte(flag("Sitting")));
            out.insert("Owner".into(), s(""));
        }
        "Creeper" => {
            out.insert("powered".into(), Tag::Byte(flag("powered")));
        }
        "Slime" | "LavaSlime" => {
            out.insert("Size".into(), Tag::Int(num(e, "Size").unwrap_or(1) as i32));
        }
        "Zombie" => {
            out.insert("IsBaby".into(), Tag::Byte(flag("IsBaby")));
            out.insert("IsVillager".into(), Tag::Byte(i8::from(id == "zombie_villager")));
            out.insert("ConversionTime".into(), Tag::Int(-1));
        }
        "Ozelot" => {
            out.insert("CatType".into(), Tag::Int(if id == "cat" { crate::java_entities::cat_then(e) } else { 0 }));
        }
        "Villager" => {
            let profession = match e.get("VillagerData").and_then(|d| d.get("profession")).and_then(Tag::as_str).unwrap_or("") {
                "minecraft:librarian" => 1,
                "minecraft:cleric" => 2,
                "minecraft:armorer" | "minecraft:toolsmith" | "minecraft:weaponsmith" => 3,
                "minecraft:butcher" | "minecraft:leatherworker" => 4,
                _ => 0,
            };
            out.insert("Profession".into(), Tag::Int(profession));
            out.insert("Riches".into(), Tag::Int(0));
        }
        "Item" => {
            let stack = e.get("Item").and_then(Tag::as_compound).and_then(|i| item_to_legacy(i, notes))?;
            out.insert("Item".into(), Tag::Compound(stack));
            out.insert("Health".into(), Tag::Short(num(e, "Health").unwrap_or(5) as i16));
            out.insert("Age".into(), Tag::Short(num(e, "Age").unwrap_or(0) as i16));
        }
        "FallingSand" => {
            // The block it is made of, as the console game's id and data. (What is a block's default is not said.)
            let state = e.get("BlockState").or_else(|| e.get("block_state")).and_then(BlockState::from_palette_entry)?;
            let state = mctk_mapping::mappings().complete_java(&state);
            let Some((tile, data)) = LegacyTables::get().console_block(&state) else {
                notes.add(format!("falling block {} does not exist in the console game", state.name));
                return None;
            };
            out.insert("TileID".into(), Tag::Int(i32::from(tile)));
            out.insert("Data".into(), Tag::Byte(data as i8));
            out.insert("Time".into(), Tag::Byte(num(e, "Time").unwrap_or(0).clamp(0, 127) as i8));
        }
        "XPOrb" => {
            out.insert("Value".into(), Tag::Short(num(e, "Value").unwrap_or(1) as i16));
            out.insert("Health".into(), Tag::Short(5));
            out.insert("Age".into(), Tag::Short(num(e, "Age").unwrap_or(0) as i16));
        }
        "PrimedTnt" => {
            out.insert("Fuse".into(), Tag::Byte(num(e, "fuse").or_else(|| num(e, "Fuse")).unwrap_or(80) as i8));
        }
        "Minecart" => {
            let kind = match id.as_str() {
                "chest_minecart" => 1,
                "furnace_minecart" => 2,
                _ => 0,
            };
            out.insert("Type".into(), Tag::Int(kind));
            if kind == 1 {
                out.insert("Items".into(), items_to_legacy(e.get("Items"), notes));
            }
        }
        "ItemFrame" | "Painting" => {
            // An item frame faces 2 north, 3 south, 4 west, 5 east; a painting's `facing` is already the
            // console's 0 south, 1 west, 2 north, 3 east.
            let dir = if *old == "Painting" {
                num(e, "facing").or_else(|| num(e, "Facing")).unwrap_or(0) as i8
            } else {
                let facing = num(e, "Facing").unwrap_or(2);
                if facing < 2 {
                    notes.add("item frames on floors and ceilings do not exist in the console game");
                }
                match facing {
                    3 => 0,
                    4 => 1,
                    5 => 3,
                    _ => 2,
                }
            };
            let mut tile = match e.get("block_pos") {
                Some(Tag::IntArray(a)) if a.len() == 3 => [a[0], a[1], a[2]],
                _ => ["TileX", "TileY", "TileZ"].map(|k| num(e, k).unwrap_or(0) as i32),
            };
            if current {
                out.insert("Facing".into(), Tag::Byte(dir));
            } else {
                // The older form names the block the thing hangs on.
                tile[0] -= [0, -1, 0, 1][dir.rem_euclid(4) as usize];
                tile[2] -= [1, 0, -1, 0][dir.rem_euclid(4) as usize];
                out.insert("Direction".into(), Tag::Byte(dir));
                out.insert("Dir".into(), Tag::Byte(dir));
            }
            for (k, v) in ["TileX", "TileY", "TileZ"].into_iter().zip(tile) {
                out.insert(k.into(), Tag::Int(v));
            }
            if *old == "ItemFrame" {
                if let Some(i) = e.get("Item").and_then(Tag::as_compound).and_then(|i| item_to_legacy(i, notes)) {
                    out.insert("Item".into(), Tag::Compound(i));
                    out.insert("ItemRotation".into(), Tag::Byte(flag("ItemRotation")));
                }
            } else {
                let motive = e.get("variant").and_then(Tag::as_str).unwrap_or("kebab").trim_start_matches("minecraft:").to_string();
                let word = |w: &str| {
                    let mut letters = w.chars();
                    letters.next().map(|first| first.to_uppercase().chain(letters).collect::<String>())
                };
                let camel: String = motive.split('_').filter_map(word).collect();
                out.insert("Motive".into(), s(&camel));
            }
        }
        _ => {}
    }
    if id == "hopper_minecart" {
        out.insert("Items".into(), items_to_legacy(e.get("Items"), notes));
    }
    if id == "boat" {
        out.insert("Type".into(), s(e.get("Type").and_then(Tag::as_str).unwrap_or("oak")));
    }
    if id == "potion" {
        if let Some(stack) = e.get("Item").and_then(Tag::as_compound).and_then(|i| item_to_legacy(i, notes)) {
            out.insert("Potion".into(), Tag::Compound(stack));
        }
    }
    if current {
        current_entity_fields(&mut out, living, e, notes);
    } else if living {
        // 1.8 keeps one list of five: the hand, then boots to helmet.
        let worn: Vec<Tag> = slots(e, "HandItems", 1, notes).into_iter().chain(slots(e, "ArmorItems", 4, notes)).collect();
        if worn.iter().any(|t| t.as_compound().is_some_and(|c| !c.is_empty())) {
            out.insert("Equipment".into(), list(TagType::Compound, worn));
        }
    }
    let mut riders = crate::java_entities::with_riders(crate::java_entities::riders_of(e), |p| entity_to_legacy(&p, notes));
    if current {
        if !riders.is_empty() {
            out.insert("Passengers".into(), list(TagType::Compound, riders.into_iter().map(Tag::Compound).collect()));
        }
    } else if !riders.is_empty() {
        // The older form is turned around: the rider is the entity and holds what it sits on.
        if riders.len() > 1 {
            notes.add("only one rider per mount can be kept in this console format");
        }
        let mut rider = riders.swap_remove(0);
        let mut seat = &mut rider;
        while seat.contains_key("Riding") {
            seat = seat.get_mut("Riding").and_then(Tag::as_compound_mut)?;
        }
        seat.insert("Riding".into(), Tag::Compound(out));
        return Some(rider);
    }
    Some(out)
}

/// The first `n` equipment slots of an entity, an empty compound where it holds nothing.
fn slots(e: &Compound, key: &str, n: usize, notes: &mut Notes) -> Vec<Tag> {
    let held = e.get(key).and_then(Tag::as_list);
    (0..n)
        .map(|i| {
            let item = held.and_then(|l| l.iter().nth(i)).and_then(Tag::as_compound).filter(|c| !c.is_empty());
            Tag::Compound(item.and_then(|c| item_to_legacy(c, notes)).unwrap_or_default())
        })
        .collect()
}

/// An armor stand's pose: the console games have no free limbs, only these numbered poses, each
/// as head, body, left arm, right arm, left leg and right leg in degrees.
const STAND_POSES: [[[f32; 3]; 6]; 13] = [
    // default
    [[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [-10.0, 0.0, -10.0], [-15.0, 0.0, 10.0], [-1.0, 0.0, -1.0], [1.0, 0.0, 1.0]],
    // none
    [[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]],
    // solemn
    [[15.0, 0.0, 0.0], [0.0, 0.0, 2.0], [-30.0, 15.0, 15.0], [-60.0, -20.0, -10.0], [-1.0, 0.0, -1.0], [1.0, 0.0, 1.0]],
    // athena
    [[-5.0, 0.0, 0.0], [0.0, 0.0, 2.0], [10.0, 0.0, -5.0], [-60.0, 20.0, -10.0], [-3.0, -3.0, -3.0], [3.0, 3.0, 3.0]],
    // brandish
    [[-15.0, 0.0, 0.0], [0.0, 0.0, -2.0], [20.0, 0.0, -10.0], [-110.0, 50.0, 0.0], [5.0, -3.0, -3.0], [-5.0, 3.0, 3.0]],
    // honor
    [[-15.0, 0.0, 0.0], [0.0, 0.0, 0.0], [-110.0, 35.0, 0.0], [-110.0, -35.0, 0.0], [5.0, -3.0, -3.0], [-5.0, 3.0, 3.0]],
    // entertain
    [[-15.0, 0.0, 0.0], [0.0, 0.0, 0.0], [-110.0, -35.0, 0.0], [-110.0, 35.0, 0.0], [5.0, -3.0, -3.0], [-5.0, 3.0, 3.0]],
    // salute
    [[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [10.0, 0.0, -5.0], [-70.0, -40.0, 0.0], [-1.0, 0.0, -1.0], [1.0, 0.0, 1.0]],
    // riposte
    [[16.0, 20.0, 0.0], [0.0, 0.0, 0.0], [4.0, 8.0, 237.0], [246.0, 0.0, 89.0], [-14.0, -18.0, -16.0], [8.0, 20.0, 4.0]],
    // zombie
    [[-10.0, 0.0, -5.0], [0.0, 0.0, 0.0], [-105.0, 0.0, 0.0], [-100.0, 0.0, 0.0], [7.0, 0.0, 0.0], [-46.0, 0.0, 0.0]],
    // cancan a
    [[-5.0, 18.0, 0.0], [0.0, 22.0, 0.0], [8.0, 0.0, -114.0], [0.0, 84.0, 111.0], [-111.0, 55.0, 0.0], [0.0, 23.0, -13.0]],
    // cancan b
    [[-10.0, -20.0, 0.0], [0.0, -18.0, 0.0], [0.0, 0.0, -112.0], [8.0, 90.0, 111.0], [0.0, 0.0, 13.0], [-119.0, -42.0, 0.0]],
    // hero
    [[-4.0, 67.0, 0.0], [0.0, 8.0, 0.0], [16.0, 32.0, -8.0], [-99.0, 63.0, 0.0], [0.0, -75.0, -8.0], [4.0, 63.0, 8.0]],
];

/// The console pose closest to a Java armor stand's limbs (Java leaves out the ones at rest).
pub(crate) fn stand_pose(e: &Compound) -> i32 {
    let pose = e.get("Pose").and_then(Tag::as_compound);
    let limbs: [[f32; 3]; 6] = std::array::from_fn(|i| {
        let key = ["Head", "Body", "LeftArm", "RightArm", "LeftLeg", "RightLeg"][i];
        match pose.and_then(|p| p.get(key)).and_then(Tag::as_list) {
            Some(l) if l.len() == 3 => {
                let mut v = l.iter().map(|t| t.as_f64().unwrap_or(0.0) as f32);
                std::array::from_fn(|_| v.next().unwrap_or(0.0))
            }
            _ => STAND_POSES[0][i],
        }
    });
    let apart = |a: f32, b: f32| {
        let d = (a - b).rem_euclid(360.0);
        d.min(360.0 - d)
    };
    let off = |p: &[[f32; 3]; 6]| -> f32 { p.iter().zip(&limbs).flat_map(|(a, b)| a.iter().zip(b)).map(|(a, b)| apart(*a, *b).powi(2)).sum() };
    (0..13).min_by(|&a, &b| off(&STAND_POSES[a]).total_cmp(&off(&STAND_POSES[b]))).unwrap_or(0) as i32
}

/// The fields every entity of the current games gets (a text UUID, the flags, and for
/// the living the armour and hand slots and the health as a float), added to what the legacy form has.
fn current_entity_fields(out: &mut Compound, living: bool, e: &Compound, notes: &mut Notes) {
    if let (Some(Tag::Long(most)), Some(Tag::Long(least))) = (out.shift_remove("UUIDMost"), out.shift_remove("UUIDLeast")) {
        out.insert("UUID".into(), s(&format!("{:016x}{:016x}", most as u64, least as u64)));
    }
    out.insert("Invulnerable".into(), Tag::Byte(num(e, "Invulnerable").unwrap_or(0) as i8));
    out.insert("Dimension".into(), Tag::Int(0));
    if let Some(name) = e.get("CustomName").and_then(Tag::as_str) {
        out.insert("CustomName".into(), s(&plain_text(name)));
        out.insert("CustomNameVisible".into(), Tag::Byte(num(e, "CustomNameVisible").unwrap_or(0) as i8));
    }
    if let Some(v) = e.get("NoGravity") {
        out.insert("NoGravity".into(), v.clone());
    }
    out.insert("PortalCooldown".into(), Tag::Int(num(e, "PortalCooldown").unwrap_or(0) as i32));
    if living {
        for k in ["CanPickUpLoot", "FallFlying", "LeftHanded", "PersistenceRequired"] {
            out.insert(k.into(), Tag::Byte(num(e, k).unwrap_or(0) as i8));
        }
        out.shift_remove("AttackTime");
        out.insert("HurtByTimestamp".into(), Tag::Short(0));
        out.insert("AbsorptionAmount".into(), Tag::Float(float(e, "AbsorptionAmount").unwrap_or(0.0) as f32));
        out.insert("Health".into(), Tag::Float(float(e, "Health").unwrap_or(20.0) as f32));
        let chances = |key: &str, n: usize| match e.get(key).and_then(Tag::as_list) {
            Some(l) if l.len() == n => Tag::List(l.clone()),
            _ => list(TagType::Float, (0..n).map(|_| Tag::Float(0.085)).collect()),
        };
        out.insert("ArmorItems".into(), list(TagType::Compound, slots(e, "ArmorItems", 4, notes)));
        out.insert("HandItems".into(), list(TagType::Compound, slots(e, "HandItems", 2, notes)));
        out.insert("ArmorDropChances".into(), chances("ArmorDropChances", 4));
        out.insert("HandDropChances".into(), chances("HandDropChances", 2));
        // Attributes go by number.
        if let Some(Tag::List(l)) = e.get("Attributes").or_else(|| e.get("attributes")) {
            let attributes: Vec<Tag> = l
                .iter()
                .filter_map(Tag::as_compound)
                .filter_map(|a| {
                    let name = a.get("Name").or_else(|| a.get("id")).and_then(Tag::as_str)?;
                    let base = a.get("Base").or_else(|| a.get("base")).and_then(Tag::as_f64)?;
                    Some(Tag::Compound(Compound::from([
                        ("ID".to_string(), Tag::Int(crate::java_items::attribute_number(name)?)),
                        ("Base".to_string(), Tag::Double(base)),
                    ])))
                })
                .collect();
            if !attributes.is_empty() {
                out.insert("Attributes".into(), list(TagType::Compound, attributes));
            }
        }
        // What the kinds of mob keep about themselves, named alike in both games.
        for k in [
            "Variant", "Tame", "Temper", "Bred", "ChestedHorse", "Strength", "RabbitType", "ForcedAge", "Color", "Sheared", "Saddle",
            "Sitting", "CollarColor", "Size", "CareerLevel", "Willing",
        ] {
            if let Some(v) = e.get(k) {
                out.insert(k.into(), v.clone());
            }
        }
        for k in ["SaddleItem", "ArmorItem", "DecorItem"] {
            if let Some(i) = e.get(k).and_then(Tag::as_compound).and_then(|i| item_to_legacy(i, notes)) {
                out.insert(k.into(), Tag::Compound(i));
            }
        }
        if e.get("ChestedHorse").and_then(Tag::as_i64) == Some(1) {
            out.insert("Items".into(), items_to_legacy(e.get("Items"), notes));
        }
        if let Some(Tag::List(recipes)) = e.get("Offers").and_then(|o| o.get("Recipes")) {
            let recipes: Vec<Tag> = recipes
                .iter()
                .filter_map(Tag::as_compound)
                .filter_map(|r| {
                    let mut trade = Compound::new();
                    for k in ["buy", "buyB", "sell"] {
                        match r.get(k).and_then(Tag::as_compound).filter(|c| !c.is_empty()) {
                            Some(i) => {
                                trade.insert(k.into(), Tag::Compound(item_to_legacy(i, notes)?));
                            }
                            None if k == "buyB" => {}
                            None => return None,
                        }
                    }
                    for k in ["maxUses", "uses", "rewardExp"] {
                        if let Some(v) = r.get(k) {
                            trade.insert(k.into(), v.clone());
                        }
                    }
                    Some(Tag::Compound(trade))
                })
                .collect();
            out.insert("Offers".into(), Tag::Compound(Compound::from([("Recipes".to_string(), list(TagType::Compound, recipes))])));
        }
        if e.get("id").and_then(Tag::as_str) == Some("minecraft:armor_stand") {
            for k in ["NoBasePlate", "Small", "Invisible"] {
                out.insert(k.into(), Tag::Byte(num(e, k).unwrap_or(0) as i8));
            }
            out.insert("DisabledSlots".into(), Tag::Int(num(e, "DisabledSlots").unwrap_or(0) as i32));
            out.insert(
                "Pose".into(),
                Tag::Compound(Compound::from([("LastSignal".to_string(), Tag::Int(0)), ("PoseIndex".to_string(), Tag::Int(stand_pose(e)))])),
            );
        }
    }
}

const BLOCK_ENTITIES: &[(&str, &str)] = &[
    ("furnace", "Furnace"),
    ("chest", "Chest"),
    ("trapped_chest", "Chest"),
    ("ender_chest", "EnderChest"),
    ("jukebox", "RecordPlayer"),
    ("dispenser", "Trap"),
    ("sign", "Sign"),
    ("mob_spawner", "MobSpawner"),
    ("note_block", "Music"),
    ("brewing_stand", "Cauldron"),
    ("enchanting_table", "EnchantTable"),
    ("end_portal", "Airportal"),
    ("end_gateway", "EndGateway"),
    ("skull", "Skull"),
    ("hopper", "Hopper"),
    ("dropper", "Dropper"),
    ("beacon", "Beacon"),
    ("banner", "Banner"),
    ("comparator", "Comparator"),
    ("daylight_detector", "DLDetector"),
    ("shulker_box", "ShulkerBox"),
];

/// A newer block entity as the older one it can be, and the block ids that one belongs to: it is only
/// written where the block really became one of those.
fn stand_in_tile(id: &str) -> Option<(&'static str, &'static [u8])> {
    Some(match id {
        "barrel" => ("chest", &[54, 146]),
        "smoker" | "blast_furnace" => ("furnace", &[61, 62]),
        "hanging_sign" => ("sign", &[63, 68]),
        _ => return None,
    })
}

/// One 1.20.1 block entity as a legacy one; None when the console game has no such block entity.
pub(crate) fn block_entity_to_legacy(te: &Compound, notes: &mut Notes) -> Option<Compound> {
    let id = te.get("id")?.as_str()?.trim_start_matches("minecraft:");
    // Newer blocks that stand in as older ones keep their contents and text as those do.
    let id = stand_in_tile(id).map_or(id, |(to, _)| to);
    let Some((_, old)) = BLOCK_ENTITIES.iter().find(|(n, _)| *n == id) else {
        notes.add(format!("block entity {id} does not exist in the console game"));
        return None;
    };
    let mut out = Compound::new();
    // The current games name block entities the way 1.12 does.
    let written = match (current_dialect(), *old) {
        (true, "Furnace") => "minecraft:furnace",
        (true, "Chest") => "minecraft:chest",
        (true, "EnderChest") => "minecraft:ender_chest",
        (true, "RecordPlayer") => "minecraft:jukebox",
        (true, "Trap") => "minecraft:dispenser",
        (true, "Sign") => "minecraft:sign",
        (true, "MobSpawner") => "minecraft:mob_spawner",
        (true, "Music") => "minecraft:noteblock",
        (true, "Cauldron") => "minecraft:brewing_stand",
        (true, "EnchantTable") => "minecraft:enchanting_table",
        (true, "Airportal") => "minecraft:end_portal",
        (true, "EndGateway") => "minecraft:end_gateway",
        (true, "Skull") => "minecraft:skull",
        (true, "Hopper") => "minecraft:hopper",
        (true, "Dropper") => "minecraft:dropper",
        (true, "Beacon") => "minecraft:beacon",
        (true, "Banner") => "minecraft:banner",
        (true, "Comparator") => "minecraft:comparator",
        (true, "DLDetector") => "minecraft:daylight_detector",
        (true, "ShulkerBox") => "minecraft:shulker_box",
        _ => *old,
    };
    out.insert("id".into(), s(written));
    for k in ["x", "y", "z"] {
        out.insert(k.into(), Tag::Int(num(te, k)? as i32));
    }
    match *old {
        "Furnace" => {
            for k in ["BurnTime", "CookTime"] {
                out.insert(k.into(), Tag::Short(num(te, k).unwrap_or(0) as i16));
            }
            out.insert("Items".into(), items_to_legacy(te.get("Items"), notes));
        }
        "EndGateway" => {
            out.insert("Age".into(), Tag::Long(num(te, "Age").unwrap_or(0)));
            for k in ["ExitPortal", "ExactTeleport"] {
                if let Some(v) = te.get(k) {
                    out.insert(k.into(), v.clone());
                }
            }
        }
        "Hopper" => {
            out.insert("TransferCooldown".into(), Tag::Int(num(te, "TransferCooldown").unwrap_or(0) as i32));
            out.insert("Items".into(), items_to_legacy(te.get("Items"), notes));
        }
        "Dropper" | "ShulkerBox" => {
            out.insert("Items".into(), items_to_legacy(te.get("Items"), notes));
        }
        "Beacon" => {
            for k in ["Primary", "Secondary", "Levels"] {
                out.insert(k.into(), Tag::Int(num(te, k).unwrap_or(if k == "Levels" { 0 } else { -1 }) as i32));
            }
        }
        "Comparator" => {
            out.insert("OutputSignal".into(), Tag::Int(num(te, "OutputSignal").unwrap_or(0) as i32));
        }
        // The base colour comes from the block; pattern colours count from black in the console
        // game and from white in Java.
        "Banner" => {
            let patterns = te
                .get("Patterns")
                .and_then(Tag::as_list)
                .map(|l| {
                    l.iter()
                        .filter_map(Tag::as_compound)
                        .filter_map(|p| {
                            Some(Tag::Compound(Compound::from([
                                ("Pattern".to_string(), p.get("Pattern")?.clone()),
                                ("Color".to_string(), Tag::Int(15 - num(p, "Color")? as i32)),
                            ])))
                        })
                        .collect()
                })
                .unwrap_or_default();
            out.insert("Base".into(), Tag::Int(0));
            out.insert("Patterns".into(), list(TagType::Compound, patterns));
        }
        "Chest" | "Trap" | "Cauldron" => {
            if *old == "Cauldron" {
                out.insert("BrewTime".into(), Tag::Short(num(te, "BrewTime").unwrap_or(0) as i16));
            }
            out.insert("Items".into(), items_to_legacy(te.get("Items"), notes));
        }
        "Sign" => {
            let lines: Vec<String> = match te.get("front_text").and_then(|f| f.get("messages")) {
                Some(Tag::List(l)) => l.iter().map(|m| m.as_str().map(plain_text).unwrap_or_default()).collect(),
                _ => Vec::new(),
            };
            for (i, k) in ["Text1", "Text2", "Text3", "Text4"].iter().enumerate() {
                out.insert((*k).into(), s(lines.get(i).map_or("", String::as_str)));
            }
        }
        "MobSpawner" => {
            spawner_mob(te, &mut out);
            for k in ["Delay", "MinSpawnDelay", "MaxSpawnDelay", "SpawnCount", "MaxNearbyEntities", "RequiredPlayerRange", "SpawnRange"] {
                if let Some(v) = te.get(k) {
                    out.insert(k.into(), v.clone());
                }
            }
        }
        "Music" => {
            out.insert("note".into(), Tag::Byte(num(te, "note").unwrap_or(0) as i8));
        }
        "RecordPlayer" => {
            if let Some(i) = te.get("RecordItem").and_then(Tag::as_compound).and_then(|i| item_to_legacy(i, notes)) {
                out.insert("RecordItem".into(), Tag::Compound(i));
            }
        }
        _ => {}
    }
    Some(out)
}

/// What a spawner that is an item says of its mobs, in the way the console games do. (The mobs stand bare there already.) The current ones say all
/// of it, as 1.12 does. The older ones know no more than one name.
fn spawner_item(held: &mut Compound) {
    if !held.contains_key("SpawnData") {
        return;
    }
    if !current_dialect() {
        let spawner = held.clone();
        held.shift_remove("SpawnData");
        held.shift_remove("SpawnPotentials");
        return spawner_mob(&spawner, held);
    }
    let name = |mob: &mut Compound| {
        let java = mob.get("id").and_then(Tag::as_str).map(|id| id.trim_start_matches("minecraft:"));
        if let Some(game) = java.and_then(game_entity_name) {
            mob.insert("id".into(), s(&game));
        }
    };
    held.get_mut("SpawnData").and_then(Tag::as_compound_mut).into_iter().for_each(name);
    if let Some(Tag::List(potentials)) = held.get_mut("SpawnPotentials") {
        potentials.iter_mut().filter_map(|p| p.as_compound_mut()?.get_mut("Entity")?.as_compound_mut()).for_each(name);
    }
}

/// The mob of a spawner the way the console games say it.
fn spawner_mob(te: &Compound, out: &mut Compound) {
    let java = te.get("SpawnData").map(|d| d.get("entity").unwrap_or(d)).and_then(|e| e.get("id")).and_then(Tag::as_str).unwrap_or("minecraft:pig");
    let java = java.trim_start_matches("minecraft:");
    if current_dialect() {
        // The current games name the mob inside `SpawnData`, as 1.12 does.
        let name = game_entity_name(java).unwrap_or_else(|| format!("minecraft:{java}"));
        let mob = Tag::Compound(Compound::from([("id".to_string(), s(&name))]));
        out.insert("SpawnData".into(), mob.clone());
        let potential = Compound::from([("Entity".to_string(), mob), ("Weight".to_string(), Tag::Int(1))]);
        out.insert("SpawnPotentials".into(), list(TagType::Compound, vec![Tag::Compound(potential)]));
    } else {
        out.insert("EntityId".into(), s(ENTITIES.iter().find(|(j, _)| *j == java).map_or("Pig", |(_, o)| *o)));
    }
}

/// The cells as the light reads them (see [`crate::console_light`]): block id and data, the water a cell sits
/// in, and the blocks under ids above 255 in place of the ones standing in for them.
fn light_values(ids: &[u8], datas: &[u8], in_water: &[u8], extended: &[i32]) -> Vec<u16> {
    let mut out: Vec<u16> = ids
        .iter()
        .enumerate()
        .map(|(at, &id)| {
            let data = datas.get(at).copied().unwrap_or(0) & 15;
            let wet = if in_water.get(at).is_some_and(|&w| w != 0) { crate::console_light::WET } else { 0 };
            u16::from(id) << 4 | u16::from(data) | wet
        })
        .collect();
    for pair in extended.chunks_exact(2) {
        out[pair[0] as usize] = pair[1] as u16;
    }
    out
}
/// Flower pot contents: the item the pot holds to the data value the console game keeps.
fn potted(name: &str) -> Option<u8> {
    // An empty pot is the console's pot with no plant.
    if name == "minecraft:flower_pot" {
        return Some(0);
    }
    Some(match name.trim_start_matches("minecraft:potted_") {
        "poppy" => 1,
        "dandelion" => 2,
        "oak_sapling" => 3,
        "spruce_sapling" => 4,
        "birch_sapling" => 5,
        "jungle_sapling" => 6,
        "red_mushroom" => 7,
        "brown_mushroom" => 8,
        "cactus" => 9,
        "dead_bush" => 10,
        "fern" => 11,
        // A plant the console has no pot for leaves the pot empty.
        _ if name.starts_with("minecraft:potted_") => 0,
        _ => return None,
    })
}

/// The item and data value a current game's flower pot holds, by the Java potted block.
fn pot_plant(name: &str) -> Option<(i32, i32)> {
    Some(match name.strip_prefix("minecraft:potted_")? {
        "poppy" => (38, 0),
        "blue_orchid" => (38, 1),
        "allium" => (38, 2),
        "azure_bluet" => (38, 3),
        "red_tulip" => (38, 4),
        "orange_tulip" => (38, 5),
        "white_tulip" => (38, 6),
        "pink_tulip" => (38, 7),
        "oxeye_daisy" => (38, 8),
        "dandelion" => (37, 0),
        "oak_sapling" => (6, 0),
        "spruce_sapling" => (6, 1),
        "birch_sapling" => (6, 2),
        "jungle_sapling" => (6, 3),
        "acacia_sapling" => (6, 4),
        "dark_oak_sapling" => (6, 5),
        "red_mushroom" => (40, 0),
        "brown_mushroom" => (39, 0),
        "cactus" => (81, 0),
        "dead_bush" => (32, 0),
        "fern" => (31, 2),
        _ => return None,
    })
}

/// A banner block's colour as the dye's place from white.
fn banner_dye(name: &str) -> Option<usize> {
    let bare = name.strip_prefix("minecraft:")?;
    let dye = bare.strip_suffix("_wall_banner").or_else(|| bare.strip_suffix("_banner"))?;
    crate::block_entities_more::DYES.iter().position(|d| *d == dye)
}

struct Ctx<'a> {
    map: &'a ReplacementMap,
    registry: &'a Registry,
    renames: &'a Renames,
    java: &'a Registry,
    classic: &'a Registry,
    platform: Platform,
    /// Writing for the newer console games (more block ids).
    newer: bool,
}

/// What converting one chunk gave: nothing (left out, with what it counted) or the chunk as it will be saved.
enum Chunked {
    Skip(ConsoleReport),
    /// With the chunk's block ids (run-length encoded), for the light.
    Done(ChunkPos, RawConsoleChunk, Vec<(u16, u16)>, ConsoleReport),
}

/// A report of what a conversion to a console game changed or left out.
#[derive(Debug, Default, Clone)]
pub struct ConsoleReport {
    pub chunks: u64,
    pub entities: u64,
    pub block_entities: u64,
    /// Source state to what it became, with the number of blocks.
    pub replaced: IndexMap<String, (String, u64)>,
    pub notes: Notes,
    /// Things to always tell the user, such as what happened to the player.
    pub warnings: Vec<String>,
    /// Chunks outside the area a console world can have.
    pub outside: u64,
    /// Chunks left out because the game had not finished generating them (see `skip_partial_chunks`).
    pub partial: u64,
}

/// Whether the console games write this Java block state as it is: the table has it, or the conversion
/// writes it itself (a block under an id above 255, a skull, a flower pot, a bed). The REPLACE step
/// leaves such states out, and the conversion keeps them.
pub fn console_supports(java: &Registry, state: &BlockState, newer: bool) -> bool {
    let t = LegacyTables::get();
    let mut full = java
        .complete_state(&state.name, state.properties.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .map_or_else(|| state.clone(), |p| BlockState { name: state.name.clone(), properties: p });
    if is_plain_air(&full.name) {
        return true;
    }
    alias_block(&mut full);
    if full.name.ends_with("_skull") || full.name.ends_with("_head") && full.name != "minecraft:piston_head" || potted(&full.name).is_some() {
        return true;
    }
    if newer && extended_value(state).is_some() {
        return true;
    }
    if full.name.ends_with("_bed") {
        full.name = "minecraft:red_bed".into();
    }
    t.console_block_in(&full, newer).is_some()
}

/// Air the game only names differently (`cave_air` and `void_air` are air to the console).
fn is_plain_air(name: &str) -> bool {
    matches!(name, "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
}

/// Java blocks the console has under another name: its stone slab (the one with the smooth top) is Java's
/// `smooth_stone_slab`, and Java's own `stone_slab` is the same slab to a console game.
fn alias_block(state: &mut BlockState) {
    if state.name == "minecraft:stone_slab" {
        state.name = "minecraft:smooth_stone_slab".into();
    }
}

impl ConsoleReport {
    /// Adds what another report counted (the reports of chunks converted apart).
    fn merge(&mut self, o: ConsoleReport) {
        self.chunks += o.chunks;
        self.entities += o.entities;
        self.block_entities += o.block_entities;
        for (k, (to, n)) in o.replaced {
            self.replaced.entry(k).and_modify(|(_, m)| *m += n).or_insert((to, n));
        }
        self.notes.merge(o.notes);
        self.outside += o.outside;
        self.partial += o.partial;
    }
}

/// What a block is in a console world: its id and data, the state its block entity tells of, and its whole value where the id is above 255.
type Written = (u8, u8, Option<BlockState>, Option<u16>);

fn state_to_console(state: &BlockState, ctx: &Ctx, report: &mut ConsoleReport, uses: u64) -> Written {
    let t = LegacyTables::get();
    let mut full = ctx
        .java
        .complete_state(&state.name, state.properties.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .map_or_else(|| state.clone(), |p| BlockState { name: state.name.clone(), properties: p });
    // Cave air and void air are plain air to the console, not something replaced.
    if matches!(full.name.as_str(), "minecraft:cave_air" | "minecraft:void_air") {
        return (0, 0, None, None);
    }
    alias_block(&mut full);
    // What only the newest games have is no block replaced, unless the user chose another for it. (The older ones have no ids above
    // 255: there it is the nearest block they do have.)
    let wide = |s: &BlockState| if ctx.newer { extended_value(s) } else { None };
    if let Some(value) = wide(state).filter(|_| ctx.map.chosen(&full).is_none_or(|a| *a == Action::Keep)) {
        return (0, 0, None, Some(value));
    }
    // Beds are one block on the console; the colour goes in a Bed tile entity.
    if full.name.ends_with("_bed") && full.name != "minecraft:red_bed" {
        let mut red = full.clone();
        red.name = "minecraft:red_bed".into();
        if let Some((id, data)) = t.console_block_in(&red, ctx.newer) {
            let data = if ctx.newer { current_data(state, &full, id, data) } else { data };
            return (id, data, Some(full), None);
        }
    }
    // Skulls and flower pots are the console's blocks with data of their own.
    if full.name.ends_with("_skull") || full.name.ends_with("_head") && full.name != "minecraft:piston_head" {
        let wall = full.name.contains("wall");
        let data = if wall {
            match full.properties.get("facing").map(String::as_str) {
                Some("south") => 3,
                Some("west") => 4,
                Some("east") => 5,
                _ => 2,
            }
        } else {
            1
        };
        return (144, data, Some(full), None);
    }
    if let Some(data) = potted(&full.name) {
        if data == 0 && full.name != "minecraft:flower_pot" && pot_plant(&full.name).is_none() {
            report.notes.add(format!("{}: the console has no such potted plant, the pot is left empty", full.name));
        }
        // The current games keep the plant in a block entity, the older ones in the data value.
        return if ctx.newer && pot_plant(&full.name).is_some() { (140, 0, Some(full), None) } else { (140, data, None, None) };
    }
    // Banners are one block too; the colour goes in the block entity.
    if banner_dye(&full.name).is_some() {
        let mut white = full.clone();
        white.name = if full.name.ends_with("_wall_banner") { "minecraft:white_wall_banner".into() } else { "minecraft:white_banner".into() };
        if let Some((id, data)) = t.console_block_in(&white, ctx.newer) {
            return (id, data, Some(full), None);
        }
    }
    // A state the console has as it is stays, unless the user chose something else for it.
    let chosen = ctx.map.get(&full.to_string()).or_else(|| ctx.map.get(&full.name)).is_some();
    let direct = !chosen && t.console_block_in(&full, ctx.newer).is_some();
    let resolved = match ctx.map.resolve(&full, ctx.registry, ctx.renames) {
        _ if direct => full.clone(),
        None | Some((Action::Keep, _)) => full.clone(),
        Some((Action::Replace(r), _)) => r,
        Some((Action::Air, _)) => BlockState::air(),
        Some((Action::Block(_), _)) => full.clone(),
    };
    if resolved != full {
        report
            .replaced
            .entry(full.to_string())
            .and_modify(|(_, n)| *n += uses)
            .or_insert((resolved.to_string(), uses));
    }
    if let Some(value) = wide(&resolved) {
        return (0, 0, None, Some(value));
    }
    match t.console_block_in(&resolved, ctx.newer) {
        Some((id, data)) => {
            // The newer games keep still water and lava where the legacy table has the flowing ones.
            let id = if ctx.newer { still(id) } else { id };
            let data = if ctx.newer { current_data(state, &full, id, data) } else { data };
            let data = if id == 69 { lever_data(&resolved).unwrap_or(data) } else { data };
            (id, mctk_console::console_data(id, data), None, None)
        }
        None => {
            report.notes.add(format!("{} has no console block; left as air", resolved.name));
            (0, 0, None, None)
        }
    }
}

/// Converts one chunk of a 26.x Java world (blocks, biomes, block entities) to the console's
/// `Level` compound.
fn chunk_to_console(chunk: &Chunk, entities: &[Tag], dim: i32, raised: i32, ctx: &Ctx, report: &mut ConsoleReport) -> Option<NamedTag> {
    let t = LegacyTables::get();
    CURRENT_DIALECT.with(|c| c.set(ctx.newer));
    // The console stores 256 layers in every dimension, though the Nether plays in the lower half.
    let height = 256;
    let mut ids = vec![0u8; 65536];
    let mut datas = vec![0u8; 65536];
    // Blocks of a waterlogged state: the console keeps their water in a second layer.
    let mut in_water = vec![0u8; 65536];
    // Blocks the console games only have under an id above 255, as pairs of (cell, value).
    let mut extended: Vec<i32> = Vec::new();
    let mut extra_tiles: HashMap<(i32, i32, i32), BlockState> = HashMap::new();
    let mut flower_pots: Vec<(i32, i32, i32, u8)> = Vec::new();
    for section in &chunk.sections {
        let Some(BlockStorage::Palette(p)) = &section.blocks else { continue };
        // Each palette entry is converted once.
        let mut uses = vec![0u64; p.palette.len()];
        for &i in &p.indices {
            uses[i as usize] += 1;
        }
        let converted: Vec<Written> =
            p.palette.iter().zip(&uses).map(|(st, n)| state_to_console(st, ctx, report, *n)).collect();
        let wet: Vec<bool> = p.palette.iter().map(|st| mctk_mapping::mappings().complete_java(st).properties.get("waterlogged").is_some_and(|v| v == "true")).collect();
        for (st, n) in p.palette.iter().zip(&uses).filter(|(st, n)| ctx.newer && **n > 0 && dead_coral(&st.name).is_some()) {
            report.replaced.entry(st.name.clone()).and_modify(|(_, m)| *m += n).or_insert((format!("{}_fan", st.name), *n));
        }
        for y in 0..16usize {
            for z in 0..16usize {
                for x in 0..16usize {
                    let wy = section.y as i32 * 16 + y as i32;
                    if wy < 0 || wy >= height {
                        continue;
                    }
                    let i = p.indices[mctk_java::block_index(x, y, z)] as usize;
                    let (id, data, tile, wide) = &converted[i];
                    let at = console_block_index(x, wy as usize, z);
                    if let Some(v) = *wide {
                        extended.push(at as i32);
                        extended.push(i32::from(v));
                        // Opaque blocks stand in as a one-byte block for the light and the heights.
                        match (v & 0x7fff) >> 4 {
                            257 => ids[at] = 86,
                            259 | 269 | 273 => ids[at] = 1,
                            295..=300 | 313..=318 => ids[at] = 17,
                            _ => {}
                        }
                        continue;
                    }
                    if *id == 0 {
                        // A block the console lacks that sat in water leaves the water.
                        in_water[at] = u8::from(wet[i]);
                        if wet[i] && !ctx.newer {
                            ids[at] = 9;
                        }
                        continue;
                    }
                    ids[at] = *id;
                    datas[at] = *data;
                    in_water[at] = u8::from(wet[i]);
                    if let Some(st) = tile {
                        extra_tiles.insert((chunk.x * 16 + x as i32, wy, chunk.z * 16 + z as i32), st.clone());
                    }
                    let _ = &mut flower_pots;
                }
            }
        }
    }

    // The height map counts water the console blocks sit in. The light is worked out once every
    // chunk is converted (it spills over from the neighbours).
    let set = |arr: &mut [u8], i: usize, v: u8| {
        if i % 2 == 0 {
            arr[i / 2] = (arr[i / 2] & 0xf0) | v;
        } else {
            arr[i / 2] = (arr[i / 2] & 0x0f) | (v << 4);
        }
    };
    let heightmap = crate::console_light::height_map(&light_values(&ids, &datas, &in_water, &extended));
    let dark = Tag::ByteArray(vec![0; 32768]);

    // Biomes: one per column, from the cell at the surface section.
    let biome_of = |x: usize, z: usize| -> u8 {
        let section = chunk.sections.iter().find(|s| s.y == 4).or_else(|| chunk.sections.iter().find(|s| s.biomes.is_some()));
        section
            .and_then(|s| s.biomes.as_ref())
            .and_then(|b| b.palette.get(*b.indices.get((z / 4) * 4 + x / 4)? as usize))
            .and_then(|name| if ctx.newer { current_biome(name) } else { t.console_biome(name) })
            .unwrap_or(1)
    };
    let biomes: Vec<i8> = (0..256).map(|i| biome_of(i % 16, i / 16) as i8).collect();

    // Block entities (skulls get theirs from the block when the chunk has none).
    let mut tiles = Vec::new();
    let mut seen: std::collections::HashSet<(i32, i32, i32)> = std::collections::HashSet::new();
    if let Some(Tag::List(l)) = chunk.root_tag("block_entities") {
        let mut held: Vec<Compound> = l.iter().filter_map(Tag::as_compound).cloned().collect();
        if raised != 0 {
            held.iter_mut().for_each(|te| crate::depth::raise(te, raised));
        }
        crate::legacy::turn_chest_rows(|x, y, z| chunk.block(x.rem_euclid(16) as usize, y, z.rem_euclid(16) as usize), &mut held);
        for mut te in held {
            // Skulls and beds get theirs from the block, which says what kind and colour they are.
            if matches!(te.get("id").and_then(Tag::as_str), Some("minecraft:skull" | "minecraft:bed")) {
                continue;
            }
            if !block_entity_convert(&mut te, Form::Classic, ctx.classic, &mut report.notes) {
                continue;
            }
            let stand_in = te.get("id").and_then(Tag::as_str).and_then(|n| stand_in_tile(n.trim_start_matches("minecraft:")));
            if let Some((_, blocks)) = stand_in {
                let [x, y, z] = ["x", "y", "z"].map(|k| num(&te, k).unwrap_or(-1));
                if !(0..256).contains(&y) || !blocks.contains(&ids[console_block_index(x.rem_euclid(16) as usize, y as usize, z.rem_euclid(16) as usize)]) {
                    continue;
                }
            }
            if let Some(mut legacy) = block_entity_to_legacy(&te, &mut report.notes) {
                let at = |k: &str| num(&legacy, k).unwrap_or(0) as i32;
                if let Some(block) = extra_tiles.get(&(at("x"), at("y"), at("z"))) {
                    if let Some(dye) = banner_dye(&block.name) {
                        legacy.insert("Base".into(), Tag::Int(15 - dye as i32));
                    }
                }
                seen.insert((num(&legacy, "x").unwrap_or(0) as i32, num(&legacy, "y").unwrap_or(0) as i32, num(&legacy, "z").unwrap_or(0) as i32));
                report.block_entities += 1;
                tiles.push(Tag::Compound(legacy));
            }
        }
    }
    // In position order, so that converting the same world twice gives the same bytes (a HashMap's
    // iteration order differs from run to run).
    let mut extra_sorted: Vec<_> = extra_tiles.iter().collect();
    extra_sorted.sort_by_key(|((x, y, z), _)| (*y, *z, *x));
    for ((x, y, z), st) in extra_sorted {
        if seen.contains(&(*x, *y, *z)) {
            continue;
        }
        if let Some(dye) = st.name.strip_prefix("minecraft:").and_then(|n| n.strip_suffix("_bed")) {
            let color = crate::block_entities_more::DYES.iter().position(|d| *d == dye).unwrap_or(14);
            tiles.push(Tag::Compound(Compound::from([
                ("id".to_string(), s(if ctx.newer { "minecraft:bed" } else { "Bed" })),
                ("x".to_string(), Tag::Int(*x)),
                ("y".to_string(), Tag::Int(*y)),
                ("z".to_string(), Tag::Int(*z)),
                ("color".to_string(), Tag::Int(color as i32)),
            ])));
            report.block_entities += 1;
            continue;
        }
        if let Some((item, data)) = pot_plant(&st.name) {
            tiles.push(Tag::Compound(Compound::from([
                ("id".to_string(), s("minecraft:flower_pot")),
                ("x".to_string(), Tag::Int(*x)),
                ("y".to_string(), Tag::Int(*y)),
                ("z".to_string(), Tag::Int(*z)),
                ("Item".to_string(), Tag::Int(item)),
                ("Data".to_string(), Tag::Int(data)),
            ])));
            report.block_entities += 1;
            continue;
        }
        if !(st.name.ends_with("_skull") || st.name.ends_with("_head")) {
            continue;
        }
        let kind = match st.name.trim_start_matches("minecraft:").trim_end_matches("_wall_skull").trim_end_matches("_wall_head").trim_end_matches("_skull").trim_end_matches("_head") {
            "wither_skeleton" => 1,
            "zombie" => 2,
            "player" => 3,
            "creeper" => 4,
            _ => 0,
        };
        let rot = st.properties.get("rotation").and_then(|r| r.parse::<i8>().ok()).unwrap_or(0);
        tiles.push(Tag::Compound(Compound::from([
            ("id".to_string(), s(if ctx.newer { "minecraft:skull" } else { "Skull" })),
            ("x".to_string(), Tag::Int(*x)),
            ("y".to_string(), Tag::Int(*y)),
            ("z".to_string(), Tag::Int(*z)),
            ("SkullType".to_string(), Tag::Byte(kind)),
            ("Rot".to_string(), Tag::Byte(rot)),
            ("ExtraType".to_string(), s("")),
        ])));
        report.block_entities += 1;
    }

    let mobs = entities.iter().filter_map(Tag::as_compound).cloned().collect();
    let legacy_entities = crate::java_entities::with_riders(mobs, |mut e| {
        if raised != 0 {
            crate::depth::raise(&mut e, raised);
        }
        alias_entity(&mut e, &mut report.notes);
        if !entity_convert(&mut e, Form::Classic, ctx.classic, &mut report.notes) {
            return None;
        }
        let mut legacy = entity_to_legacy(&e, &mut report.notes)?;
        set_dimension(&mut legacy, dim);
        report.entities += 1;
        Some(Tag::Compound(legacy))
    });

    let nibbles = |v: &[u8]| Tag::ByteArray(v.iter().map(|&b| b as i8).collect());
    let mut packed_data = vec![0u8; 32768];
    for (i, d) in datas.iter().enumerate() {
        set(&mut packed_data, i, *d & 15);
    }
    let mut level = Compound::new();
    level.insert("xPos".into(), Tag::Int(chunk.x));
    level.insert("zPos".into(), Tag::Int(chunk.z));
    level.insert("LastUpdate".into(), Tag::Long(0));
    level.insert("Blocks".into(), Tag::ByteArray(ids.iter().map(|&b| b as i8).collect()));
    level.insert("Data".into(), nibbles(&packed_data));
    level.insert("SkyLight".into(), dark.clone());
    level.insert("BlockLight".into(), dark);
    level.insert("HeightMap".into(), Tag::ByteArray(heightmap));
    level.insert("TerrainPopulatedFlags".into(), Tag::Short(2046));
    level.insert("Biomes".into(), Tag::ByteArray(biomes));
    level.insert("Entities".into(), list(TagType::Compound, legacy_entities));
    level.insert("TileEntities".into(), list(TagType::Compound, tiles));
    if !extended.is_empty() {
        level.insert(EXTENDED_KEY.into(), Tag::IntArray(extended));
    }
    if in_water.iter().any(|&w| w != 0) {
        // For the Version 12 writer (the older layouts have no place for it; `java_to_console` removes it).
        level.insert(IN_WATER_KEY.into(), Tag::ByteArray(in_water.iter().map(|&b| b as i8).collect()));
    }
    let mut root = Compound::new();
    root.insert("Level".into(), Tag::Compound(level));
    let _ = ctx.platform;
    Some(NamedTag { name: String::new(), tag: Tag::Compound(root) })
}

/// Private `Level` key carrying, per block (console index order), whether it sits in water.
const IN_WATER_KEY: &str = mctk_console::V12_IN_WATER_KEY;
const EXTENDED_KEY: &str = mctk_console::V12_EXTENDED_KEY;

/// The data value the newer console games save a block with, where it is not the table's. They save Java 1.12's (read in the
/// game's own program, block by block); the table has one state for some values that Java tells apart, or several values for one state.
/// (`state` is the state as the chunk holds it, `full` with its default properties filled in):
/// * the upper half of a double plant is 10 whatever the plant;
/// * chests, furnaces and ladders facing north are 2 (the table also has 0 for them), and a torch on a wall
///   facing east is 1;
/// * a button on the floor is 5, on the ceiling 0, on a wall its facing (east 1, west 2, south 3, north 4), plus 8 when powered;
/// * leaves that the chunk holds without properties carry the decay-check bit (8).
fn current_data(state: &BlockState, full: &BlockState, id: u8, data: u8) -> u8 {
    let prop = |k: &str| full.properties.get(k).map(String::as_str);
    let side = |f: Option<&str>| match f {
        Some("east") => Some(1),
        Some("west") => Some(2),
        Some("south") => Some(3),
        Some("north") => Some(4),
        _ => None,
    };
    match id {
        175 if prop("half") == Some("upper") => 10,
        54 | 61 | 62 | 65 | 68 | 130 | 146 if prop("facing") == Some("north") => 2,
        // The stems that grow a fruit sideways are data 7 whichever way they face.
        104 | 105 if full.name.contains("attached_") => 7,
        // Pistons' heads: facing (down 0, up 1, north 2, south 3, west 4, east 5), 8 when sticky.
        34 => {
            let f = match prop("facing") {
                Some("up") => 1,
                Some("north") => 2,
                Some("south") => 3,
                Some("west") => 4,
                Some("east") => 5,
                _ => 0,
            };
            f | if prop("type") == Some("sticky") { 8 } else { 0 }
        }
        // The Java stone slab is the console's plain one (the table has it as the cobblestone one too).
        43 | 44 if full.name == "minecraft:stone_slab" => data & 8,
        26 if prop("occupied") == Some("true") => data | 4,
        50 | 75 | 76 if full.name.contains("wall_torch") => side(prop("facing")).unwrap_or(data),
        77 | 143 => {
            let base = match prop("face") {
                Some("floor") => 5,
                Some("ceiling") => 0,
                _ => side(prop("facing")).unwrap_or(data & 7),
            };
            base | if prop("powered") == Some("true") { 8 } else { 0 }
        }
        18 | 161 if state.properties.is_empty() || prop("distance") == Some("7") => data | 8,
        _ => data,
    }
}

/// A lever's data value from its Java state (the table mixes floor and wall levers up): ceiling 0 or 7,
/// wall east 1, west 2, south 3, north 4, floor 5 or 6, the pair by the axis it swings along, plus 8 when on.
fn lever_data(state: &BlockState) -> Option<u8> {
    let prop = |k: &str| state.properties.get(k).map(String::as_str);
    let along_z = matches!(prop("facing")?, "north" | "south");
    let base = match prop("face")? {
        "floor" => {
            if along_z {
                5
            } else {
                6
            }
        }
        "ceiling" => {
            if along_z {
                7
            } else {
                0
            }
        }
        _ => match prop("facing")? {
            "east" => 1,
            "west" => 2,
            "south" => 3,
            _ => 4,
        },
    };
    Some(base | if prop("powered") == Some("true") { 8 } else { 0 })
}

/// Flowing water and lava (8, 10) as the still blocks (9, 11), whatever the level.
fn still(id: u8) -> u8 {
    match id {
        8 => 9,
        10 => 11,
        other => other,
    }
}

/// Value (id << 4 | data) of a plain pumpkin: the console's id 257, which is no one-byte block.
const PUMPKIN: u16 = 0x1010;

/// The blocks the console games hold under an id above 255, as their own program numbers and saves them: a plain
/// pumpkin is id 257, and the water plants and the bubble column sit in water, so they carry bit 15 as well (seagrass 270, tall
/// seagrass 270 with data 1 for the upper half and 2 for the lower, bubble column 272 with data 1 where it drags down).
#[allow(clippy::precedence)] // id << 4 | data reads as the value's layout
pub(crate) fn extended_value(state: &BlockState) -> Option<u16> {
    // (Worlds of 26.x leave out what a block has by default: a sea pickle that says nothing else stands in water.)
    let state = &mctk_mapping::mappings().complete_java(state);
    let prop = |k: &str| state.properties.get(k).map(String::as_str);
    let value = match state.name.as_str() {
        "minecraft:pumpkin" => PUMPKIN,
        "minecraft:seagrass" => 0x90E0,
        "minecraft:tall_seagrass" => {
            if prop("half") == Some("upper") {
                0x90E1
            } else {
                0x90E2
            }
        }
        "minecraft:bubble_column" => 0x9100 | u16::from(prop("drag") == Some("true")),
        // Kelp: the plant is id 258 data 0 and the head is id 258 with its age as data (to 15), in water.
        "minecraft:kelp_plant" => 0x9020,
        "minecraft:kelp" => 0x9020 | prop("age").and_then(|a| a.parse::<u16>().ok()).unwrap_or(0).min(15),
        "minecraft:dried_kelp_block" => 0x10D0,
        "minecraft:conduit" => 0x1000,
        "minecraft:blue_ice" => 0x1110,
        // Pickles - 1, and 8 out of the water, where they give no light.
        "minecraft:sea_pickle" => {
            let dry = if prop("waterlogged") == Some("true") { 0 } else { 8 };
            0x10F0 | prop("pickles").and_then(|n| n.parse::<u16>().ok()).unwrap_or(1).clamp(1, 4) - 1 | dry
        }
        // Eggs - 1 in the low two bits, the hatch stage (0 to 2) above them.
        "minecraft:turtle_egg" => {
            let n = |k: &str, d: u16| prop(k).and_then(|n| n.parse::<u16>().ok()).unwrap_or(d);
            0x1170 | (n("eggs", 1).clamp(1, 4) - 1) | (n("hatch", 0).min(2) << 2)
        }
        name => extended_family(name.trim_start_matches("minecraft:"), state)?,
    };
    // A block that is in water carries bit 15 (the plants and the bubble column already do).
    Some(if prop("waterlogged") == Some("true") { value | 0x8000 } else { value })
}

/// Biome ids of the newer console games. The ocean variants (read off a converted save of
/// a world with every biome) are warm 40, lukewarm 42, deep lukewarm 43, cold 44, deep cold 45, frozen 46 and deep
/// frozen 47; a biome the games lack gets the nearest one they have.
fn current_biome(name: &str) -> Option<u8> {
    let n = name.strip_prefix("minecraft:").unwrap_or(name);
    let fixed = match n {
        "warm_ocean" => 40,
        "lukewarm_ocean" => 42,
        "deep_lukewarm_ocean" => 43,
        "cold_ocean" => 44,
        "deep_cold_ocean" => 45,
        "frozen_ocean" => 46,
        "deep_frozen_ocean" => 47,
        "bamboo_jungle" => 21,
        "basalt_deltas" | "crimson_forest" | "warped_forest" | "soul_sand_valley" => 8,
        "end_barrens" | "end_highlands" | "end_midlands" | "small_end_islands" => 9,
        "frozen_peaks" | "jagged_peaks" | "snowy_slopes" => 13,
        "grove" => 30,
        "stony_peaks" => 3,
        "mangrove_swamp" => 6,
        "pale_garden" => 29,
        "dappled_forest" => 4,
        "cherry_grove" | "meadow" | "dripstone_caves" | "lush_caves" | "deep_dark" | "sulfur_caves" => 1,
        _ => return LegacyTables::get().console_biome(name),
    };
    Some(fixed)
}

/// The families of blocks with ids above 255: the wooden buttons, pressure plates and trapdoors of the woods the
/// 1.8-era game lacks, the stripped logs, the bark, the corals, the prismarine stairs and slabs.
#[allow(clippy::precedence)] // id << 4 | data reads as the value's layout
fn extended_family(name: &str, state: &BlockState) -> Option<u16> {
    let prop = |k: &str| state.properties.get(k).map(String::as_str);
    let facing4 = |west: u16, east: u16, north: u16, south: u16| match prop("facing") {
        Some("west") => west,
        Some("east") => east,
        Some("south") => south,
        _ => north,
    };
    let wood = |w: &str, ids: [u16; 5]| ["spruce", "birch", "jungle", "acacia", "dark_oak"].iter().position(|x| *x == w).map(|i| ids[i]);
    let on = |k: &str| u16::from(prop(k) == Some("true"));
    if let Some(w) = name.strip_suffix("_button") {
        let base = wood(w, [310, 307, 309, 306, 308])?;
        let face = match prop("face") {
            Some("floor") => 5,
            Some("ceiling") => 0,
            _ => facing4(2, 1, 4, 3),
        };
        return Some(base << 4 | face | on("powered") * 8);
    }
    if let Some(w) = name.strip_suffix("_pressure_plate") {
        return Some(wood(w, [305, 302, 304, 301, 303])? << 4 | on("powered"));
    }
    if let Some(w) = name.strip_suffix("_trapdoor") {
        // facing north 0, south 1, west 2, east 3, 4 when open, 8 on the top half
        let facing = facing4(2, 3, 0, 1);
        let top = if prop("half") == Some("top") { 8 } else { 0 };
        return Some(wood(w, [274, 275, 276, 277, 278])? << 4 | facing | on("open") * 4 | top);
    }
    let axis = match prop("axis") {
        Some("x") => 4,
        Some("z") => 8,
        _ => 0,
    };
    if let Some(w) = name.strip_prefix("stripped_").and_then(|n| n.strip_suffix("_log")) {
        let id = if w == "oak" { 300 } else { wood(w, [295, 296, 297, 298, 299])? };
        return Some(id << 4 | axis);
    }
    if let Some(w) = name.strip_suffix("_wood") {
        let id = if w == "oak" { 318 } else { wood(w, [313, 314, 315, 316, 317])? };
        return Some(id << 4 | axis);
    }
    // Prismarine: stairs 291 (plain), 292 (bricks), 293 (dark) with the usual stair data; slabs 311 (double) and
    // 312 (half, 8 for the top) with the kind as data.
    let kind = |n: &str| match n {
        "prismarine" => Some(0u16),
        "prismarine_brick" => Some(1),
        "dark_prismarine" => Some(2),
        _ => None,
    };
    if let Some(k) = name.strip_suffix("_stairs").and_then(kind) {
        let dir = facing4(1, 0, 3, 2);
        return Some((291 + k) << 4 | dir | if prop("half") == Some("top") { 4 } else { 0 });
    }
    if let Some(k) = name.strip_suffix("_slab").and_then(kind) {
        let low = match prop("type") {
            Some("double") => 311 << 4 | k,
            Some("top") => 312 << 4 | 8 | k,
            _ => 312 << 4 | k,
        };
        return Some(low);
    }
    // Corals: kind (tube 0, brain 1, bubble 2, fire 3, horn 4) and dead: 8 for the blocks, an id of their own for the fans that stand,
    // 1 for those on a wall. There is no dead coral that stands: its fan is the nearest.
    let (dead, rest) = match name.strip_prefix("dead_") {
        Some(r) => (true, r),
        None => (false, name),
    };
    let (kind_name, shape) = CORALS.iter().enumerate().find_map(|(i, k)| rest.strip_prefix(k)?.strip_prefix("_coral").map(|s| (i as u16, s)))?;
    let d = u16::from(dead);
    let value = match shape {
        "" if !dead => 263 << 4 | kind_name,
        "_block" => 259 << 4 | kind_name | d * 8,
        "" | "_fan" => (264 + d) << 4 | kind_name,
        "_wall_fan" => {
            let id = 266 + kind_name / 2;
            id << 4 | facing4(0, 4, 8, 12) | (kind_name % 2) * 2 | d
        }
        _ => return None,
    };
    // Corals are plants of the water: without the property they are waterlogged, and the blocks sit in it too.
    let wet = match shape {
        "_block" => false,
        _ => prop("waterlogged") != Some("false"),
    };
    Some(if wet { value | 0x8000 } else { value })
}

/// A value above 255 as [`extended_value`] writes it: without what the games keep there and no Java block says (which way a pumpkin was put
/// down, the half turn of a coral fan), and with the water a plant of the sea and a bubble column are always in.
pub(crate) fn plain_value(value: u16) -> u16 {
    let wet = value & mctk_console::V12_IN_WATER;
    match (value & !mctk_console::V12_IN_WATER) >> 4 {
        257 => wet | PUMPKIN,
        264 | 265 => value & !8,
        // (Out of the water a pickle has 8, which was not written until 2.0.0.)
        271 => (value & !8) | if wet == 0 { 8 } else { 0 },
        258 | 270 | 272 => value | mctk_console::V12_IN_WATER,
        _ => value,
    }
}

/// The Java block a value the console games hold under an id above 255 stands for: the inverse of
/// [`extended_value`] (found by running it over every state of the blocks it knows). A value with bit 15 set
/// (the block sits in water) gives the block waterlogged when it can be. `None` for a value it does not know.
pub(crate) fn state_from_extended(value: u16, reg: &Registry) -> Option<BlockState> {
    static TABLE: std::sync::OnceLock<HashMap<u16, BlockState>> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut map: HashMap<u16, BlockState> = HashMap::new();
        // The plant before the head: both are 0x9020, and the plant is the plain one.
        let mut names: Vec<&String> = reg.blocks.keys().collect();
        names.sort_by_key(|n| (n.as_str() != "minecraft:kelp_plant", n.as_str().to_string()));
        for name in names {
            let def = &reg.blocks[name];
            let mut base = BlockState::new(name.clone());
            for (k, v) in &def.defaults {
                base.properties.insert(k.clone(), v.clone());
            }
            if extended_value(&base).is_none() {
                continue;
            }
            // (Until 2.0.0 a dead coral that stands was written as 8 and its kind, which is none of the games' values.)
            if let Some(kind) = dead_coral(name) {
                for (wet, bit) in [("true", mctk_console::V12_IN_WATER), ("false", 0)] {
                    map.insert((0x1078 + kind as u16) | bit, base.clone().with("waterlogged", wet));
                }
                continue;
            }
            // every combination of the block's properties, its defaults before the others: what a value does not say is as the block has it
            let mut states = vec![base];
            for (k, values) in &def.properties {
                let usual = def.defaults.get(k);
                states = states
                    .iter()
                    .flat_map(|s| {
                        values.iter().filter(move |v| Some(*v) == usual).chain(values.iter().filter(move |v| Some(*v) != usual)).map(move |v| {
                            let mut n = s.clone();
                            n.properties.insert(k.clone(), v.clone());
                            n
                        })
                    })
                    .collect();
                if states.len() > 4096 {
                    break;
                }
            }
            for s in states {
                if let Some(v) = extended_value(&s) {
                    map.entry(v).or_insert(s);
                }
            }
        }
        map
    });
    let value = plain_value(value);
    let wet = value & 0x8000 != 0;
    let mut state = table.get(&value).or_else(|| table.get(&(value & 0x7FFF)))?.clone();
    if wet && reg.blocks.get(&state.name).is_some_and(|d| d.properties.contains_key("waterlogged")) {
        state.properties.insert("waterlogged".into(), "true".into());
    }
    Some(state)
}

fn region_name(dim: i32, rx: i32, rz: i32) -> String {
    match dim {
        -1 => format!("DIM-1r.{rx}.{rz}.mcr"),
        1 => format!("DIM1/r.{rx}.{rz}.mcr"),
        _ => format!("r.{rx}.{rz}.mcr"),
    }
}

/// Half the width of a dimension in a world of size class (`size`, `scale`) when the world is clipped to it. The
/// Nether is `scale` times smaller. The End is 18 chunks across (-9..8): its four regions hold 81 chunks
/// each in the genuine Wii U and Xbox 360 saves measured.
fn classic_half(dimension: i32, size: i32, scale: i32) -> i32 {
    match dimension {
        0 => size / 2,
        -1 => size / scale / 2,
        _ => END_HALF,
    }
}

/// Whether a source chunk (`cx`, `cz`) of a Java dimension (0, -1 Nether, 1 End) is in the classic 54-chunk
/// console world once the output is moved by `offset` chunks: the chunks a console conversion keeps.
pub fn classic_keeps(dimension: i32, cx: i32, cz: i32, offset: (i32, i32)) -> bool {
    let half = classic_half(dimension, WORLD_SIZES[0].0, WORLD_SIZES[0].1);
    let (x, z) = (cx + offset.0, cz + offset.1);
    (-half..half).contains(&x) && (-half..half).contains(&z)
}

/// Half the width of the console End in chunks (it is 18 across).
const END_HALF: i32 = 9;

/// The largest world a console game has: 320 chunks across.
const HALF_SIZE: i32 = 160;

/// The world size classes of the console games: chunks across (`XZSize`) and the Nether's scale against
/// the overworld (`HellScale`). The classic size and a scale of 3 were measured on a genuine Wii U save
/// and in a world the Wii U game made itself (54 / 3). The Minecraft Wiki's World size page lists the same
/// classes (small 64 / 3, medium 192 / 6, large 320 / 8) and says only the Xbox One, PS4 and Switch games offer
/// more than the classic size: the Xbox 360, PS3, Vita and Wii U games make classic worlds only. The larger
/// classes are for those newer games. The Wii U game's code reads the size and scale from
/// `level.dat` and shows no sign of the larger classes. So a console conversion writes the classic world
/// unless the user asks to fit the size (`classic_world_size` off).
const WORLD_SIZES: [(i32, i32); 4] = [(54, 3), (64, 3), (192, 6), (320, 8)];

/// The smallest size class (`XZSize`, `HellScale`) that holds what was converted. `need` is, per dimension
/// (0 overworld, -1 Nether), the half-width in chunks the converted chunks reach: a chunk `c` needs
/// `max(-c, c + 1)`. The overworld must fit `size / 2` and the Nether `size / scale / 2`. Nothing fits
/// beyond the largest class, which is returned then.
fn world_size_class(need: &HashMap<i32, i32>) -> (i32, i32) {
    let get = |d: i32| need.get(&d).copied().unwrap_or(0);
    WORLD_SIZES
        .into_iter()
        .find(|&(size, scale)| get(0) <= size / 2 && get(-1) <= size / scale / 2)
        .unwrap_or(WORLD_SIZES[WORLD_SIZES.len() - 1])
}

/// How the `level.dat` of a [`ConsoleFormat::Current`] save differs from the legacy one.
struct CurrentLevel {
    hell_scale: i32,
    difficulty: i8,
}

fn level_dat(level: &LevelData, size: i32, current: Option<CurrentLevel>) -> Result<Vec<u8>, Error> {
    let mut d = Compound::new();
    d.insert("RandomSeed".into(), Tag::Long(level.seed));
    d.insert("generatorName".into(), s("default"));
    d.insert("generatorVersion".into(), Tag::Int(1));
    d.insert("GameType".into(), Tag::Int(level.game_type));
    d.insert("MapFeatures".into(), Tag::Byte(i8::from(level.generate_structures)));
    d.insert("spawnBonusChest".into(), Tag::Byte(0));
    for (k, v) in ["SpawnX", "SpawnY", "SpawnZ"].iter().zip(level.spawn) {
        d.insert((*k).into(), Tag::Int(v));
    }
    d.insert("Time".into(), Tag::Long(level.day_time.max(0)));
    d.insert("SizeOnDisk".into(), Tag::Long(0));
    d.insert("LastPlayed".into(), Tag::Long(level.last_played));
    d.insert("LevelName".into(), s(&level.name));
    // 19132 is the McRegion storage version the console games use (19133 would be Anvil).
    d.insert("version".into(), Tag::Int(19132));
    d.insert("rainTime".into(), Tag::Int(level.rain_time));
    d.insert("raining".into(), Tag::Byte(i8::from(level.raining)));
    d.insert("thunderTime".into(), Tag::Int(level.thunder_time));
    d.insert("thundering".into(), Tag::Byte(i8::from(level.thundering)));
    d.insert("hardcore".into(), Tag::Byte(i8::from(level.hardcore)));
    d.insert("allowCommands".into(), Tag::Byte(i8::from(level.allow_commands)));
    d.insert("initialized".into(), Tag::Byte(1));
    d.insert("newSeaLevel".into(), Tag::Byte(1));
    d.insert("hasBeenInCreative".into(), Tag::Byte(i8::from(level.game_type == 1)));
    d.insert("hasStronghold".into(), Tag::Byte(0));
    d.insert("StrongholdX".into(), Tag::Int(0));
    d.insert("StrongholdY".into(), Tag::Int(0));
    d.insert("StrongholdZ".into(), Tag::Int(0));
    d.insert("hasStrongholdEndPortal".into(), Tag::Byte(0));
    d.insert("StrongholdEndPortalX".into(), Tag::Int(0));
    d.insert("StrongholdEndPortalZ".into(), Tag::Int(0));
    d.insert("XZSize".into(), Tag::Int(size));
    d.insert("HellScale".into(), Tag::Int(current.as_ref().map_or(8, |c| c.hell_scale)));
    if let Some(c) = &current {
        // What the current game versions' own level.dat holds beyond the legacy fields (DataVersion 922
        // is the value of both title updates written for).
        d.insert("DataVersion".into(), Tag::Int(922));
        d.insert("ModernEnd".into(), Tag::Byte(1));
        d.insert("Difficulty".into(), Tag::Byte(c.difficulty));
        d.insert("DifficultyLocked".into(), Tag::Byte(i8::from(level.difficulty_locked)));
        d.insert("Time".into(), Tag::Long(level.time.max(0)));
        d.insert("DayTime".into(), Tag::Long(level.day_time.max(0)));
        d.insert("clearWeatherTime".into(), Tag::Int(level.clear_weather_time));
        d.insert("BiomeCentreXChunk".into(), Tag::Int(0));
        d.insert("BiomeCentreZChunk".into(), Tag::Int(0));
        d.insert("BiomeScale".into(), Tag::Int(0));
    }
    let root = NamedTag { name: String::new(), tag: Tag::Compound(Compound::from([("Data".to_string(), Tag::Compound(d))])) };
    // The archive holds level.dat as plain NBT, not gzip as a Java world does.
    Ok(mctk_nbt::to_bytes(&root, mctk_nbt::Flavor::Java)?)
}


/// A chunk's light cells (two bytes each) as (value, how many in a row): every chunk's are kept until all are
/// lit, and columns of air or stone make long runs.
/// A converted chunk and its runs of cells.
type Converted = (RawConsoleChunk, Vec<(u16, u16)>);

fn runs(cells: &[u8]) -> Vec<(u16, u16)> {
    let mut out: Vec<(u16, u16)> = Vec::new();
    for pair in cells.chunks_exact(2) {
        let value = u16::from_le_bytes([pair[0], pair[1]]);
        match out.last_mut() {
            Some((v, n)) if *v == value && *n < u16::MAX => *n += 1,
            _ => out.push((value, 1)),
        }
    }
    out.shrink_to_fit();
    out
}

fn from_runs(runs: &[(u16, u16)]) -> Vec<u16> {
    let mut out = Vec::with_capacity(65_536);
    for &(value, n) in runs {
        out.resize(out.len() + usize::from(n), value);
    }
    out
}

/// The cells of a converted chunk as the light reads them, two bytes each.
fn light_cells(tree: &NamedTag) -> Vec<u8> {
    let level = tree.tag.get("Level");
    let bytes = |k: &str| match level.and_then(|l| l.get(k)) {
        Some(Tag::ByteArray(a)) => a.iter().map(|&b| b as u8).collect(),
        _ => Vec::new(),
    };
    let extended: &[i32] = match level.and_then(|l| l.get(EXTENDED_KEY)) {
        Some(Tag::IntArray(a)) => a,
        _ => &[],
    };
    let datas: Vec<u8> = bytes("Data").iter().flat_map(|&b| [b & 15, b >> 4]).collect();
    light_values(&bytes("Blocks"), &datas, &bytes(IN_WATER_KEY), extended).iter().flat_map(|v| v.to_le_bytes()).collect()
}
/// A packed chunk with its light in place, stored the way the save keeps it.
fn relit(raw: &RawConsoleChunk, sky: &[u8], block: &[u8], codec: mctk_console::ChunkCodec, timestamp: u32) -> Result<RawConsoleChunk, Error> {
    if let Some(lit) = raw.relit_v12(sky, block, codec, timestamp).map_err(Error::from)? {
        return Ok(lit);
    }
    let mut tree = raw.nbt().map_err(Error::from)?;
    if let Some(level) = tree.tag.as_compound_mut().and_then(|c| c.get_mut("Level")).and_then(Tag::as_compound_mut) {
        for (k, v) in [("SkyLight", sky), ("BlockLight", block)] {
            level.insert(k.into(), Tag::ByteArray(v.iter().map(|&b| b as i8).collect()));
        }
    }
    RawConsoleChunk::encode_compressed(&tree, 8, codec, timestamp).map_err(Error::from)
}

/// Where the chunks written to a console save come from.
enum Source<'a> {
    /// A 26.x Java world folder.
    Java(&'a Path),
    /// A Bedrock world translated chunk by chunk as it is written. Its level settings and player are put in
    /// `level_dir` once the chunks are done.
    Bedrock(&'a crate::java_bedrock::BedrockSource, &'a Path),
}

/// One chunk waiting to be converted.
enum Pending {
    Stored(mctk_anvil::RawChunk),
    Column(usize),
}

/// Converts the 26.x Java world `src` into the console save file `dst` for `platform`.
pub fn java_to_console(
    src: &Path,
    dst: &Path,
    platform: Platform,
    map: &ReplacementMap,
    options: &ConvertOptions,
    progress: &Progress,
) -> Result<ConsoleReport, Error> {
    write_console(Source::Java(src), dst, platform, map, options, progress)
}

/// Converts the Bedrock world `src` into the console save file `dst`, chunk by chunk, without making a Java
/// world on the way. `level_dir` receives the level settings and player (as a Java world keeps them).
pub fn bedrock_to_console(
    src: &Path,
    level_dir: &Path,
    dst: &Path,
    platform: Platform,
    map: &ReplacementMap,
    options: &ConvertOptions,
    progress: &Progress,
) -> Result<ConsoleReport, Error> {
    let source = crate::java_bedrock::BedrockSource::open(src, options)?;
    // The world is moved as it is read.
    let moved = ConvertOptions { offset: (0, 0), ..options.clone() };
    write_console(Source::Bedrock(&source, level_dir), dst, platform, map, &moved, progress)
}

fn write_console(
    source: Source,
    dst: &Path,
    platform: Platform,
    map: &ReplacementMap,
    options: &ConvertOptions,
    progress: &Progress,
) -> Result<ConsoleReport, Error> {
    let java = mctk_registry::builtin::java(mctk_registry::builtin::java_versions()[0])
        .ok_or_else(|| Error::Invalid("no Java registry".into()))?;
    let classic = mctk_registry::builtin::java("1.20.1").ok_or_else(|| Error::Invalid("no 1.20.1 registry".into()))?;
    let current = options.console_format == ConsoleFormat::Current;
    let registry = legacy_registry_in(&java, current);
    let renames = Renames::java_blocks();
    let ctx = Ctx { map, registry: &registry, renames: &renames, java: &java, classic: &classic, platform, newer: current };
    let codec = platform.chunk_codec();
    let little = platform == Platform::Windows64;
    let classic = (current && options.classic_world_size).then_some(WORLD_SIZES[0]);
    // How far the converted chunks reach in each dimension, to pick the world size class.
    let mut need: HashMap<i32, i32> = HashMap::new();
    let world = match source {
        Source::Java(src) => Some(JavaWorld::open(src)?),
        Source::Bedrock(..) => None,
    };
    let mut report = ConsoleReport::default();
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as u32);
    let offset = options.offset;

    let mut files: Vec<ArchiveEntry> = Vec::new();
    // Blocks the overworld was raised by: the spawn point and the player go up with it.
    let mut raised = 0;
    let dimensions: Vec<(i32, &str)> = match &world {
        Some(w) => w.dimensions.iter().filter_map(|d| Some((dimension_number(&d.id)?, d.id.as_str()))).collect(),
        None => vec![(0, "minecraft:overworld"), (1, "minecraft:the_end"), (-1, "minecraft:the_nether")],
    };
    for (number, id) in dimensions {
        if !options.includes(number) {
            continue;
        }
        progress.set_dimension(id);
        let dim = world.as_ref().and_then(|w| w.dimensions.iter().find(|d| d.id == id));
        // Whether a chunk lies outside the world written, which leaves it out before it is even read.
        let outside = |to: ChunkPos| {
            !(-HALF_SIZE..HALF_SIZE).contains(&to.x)
                || !(-HALF_SIZE..HALF_SIZE).contains(&to.z)
                || classic.is_some_and(|(size, scale)| {
                    let half = classic_half(number, size, scale);
                    !(-half..half).contains(&to.x) || !(-half..half).contains(&to.z)
                })
        };
        let depth = match (&source, dim) {
            (Source::Bedrock(bedrock, _), _) if options.depth == DepthMode::Raise && !bedrock.goes_below(number, |to| !outside(to)) => DepthMode::Clip,
            (_, Some(dim)) => crate::depth::of_dimension(dim, options, progress, |at| !outside(ChunkPos::new(at.x + offset.0, at.z + offset.1)))?,
            _ => options.depth,
        };
        if number == 0 && depth == DepthMode::Raise {
            raised = crate::depth::RAISE;
        }
        // Entities live in their own region files; they are read by chunk.
        let mut entity_chunks: HashMap<(i32, i32), Vec<Tag>> = HashMap::new();
        if let Some(Ok(rd)) = dim.map(|d| std::fs::read_dir(d.entities_dir())) {
            for entry in rd.flatten() {
                let Some(rpos) = entry.file_name().to_str().and_then(mctk_anvil::RegionPos::from_file_name) else { continue };
                let region = Region::open(entry.path())?;
                for (lx, lz) in region.chunks() {
                    if let Some(raw) = region.raw_chunk(lx, lz)? {
                        if let Some(Tag::List(l)) = raw.nbt()?.tag.get("Entities") {
                            let pos = rpos.chunk(lx, lz);
                            entity_chunks.insert((pos.x, pos.z), l.iter().cloned().collect());
                        }
                    }
                }
            }
        }
        // A Java world is taken a region file at a time, a Bedrock dimension in one go.
        let regions = match dim {
            Some(d) => d.regions()?,
            None => vec![mctk_anvil::RegionPos { x: 0, z: 0 }],
        };
        progress.regions_total.fetch_add(regions.len(), Ordering::Relaxed);
        let mut converted: BTreeMap<(i32, i32), Converted> = BTreeMap::new();
        for rpos in regions {
            // What the chunks need: read here (the disk), converted on every core.
            let mut raws: Vec<Pending> = Vec::new();
            match &source {
                Source::Bedrock(bedrock, _) => {
                    let columns = bedrock.columns(number);
                    progress.chunks_total.fetch_add(columns.len(), Ordering::Relaxed);
                    for (index, to) in columns {
                        if outside(to) {
                            report.outside += 1;
                            continue;
                        }
                        raws.push(Pending::Column(index));
                    }
                }
                Source::Java(_) => {
                    let Some(dim) = dim else { continue };
                    let region = Region::open(dim.region_dir().join(rpos.file_name()))?;
                    let coords: Vec<(usize, usize)> = region.chunks().collect();
                    progress.chunks_total.fetch_add(coords.len(), Ordering::Relaxed);
                    for (lx, lz) in coords {
                        if progress.is_cancelled() {
                            return Err(Error::Invalid("conversion stopped".into()));
                        }
                        let at = rpos.chunk(lx, lz);
                        let Some(raw) = region.raw_chunk(lx, lz)? else { continue };
                        if outside(ChunkPos::new(at.x + offset.0, at.z + offset.1)) {
                            report.outside += 1;
                            continue;
                        }
                        raws.push(Pending::Stored(raw));
                    }
                }
            }
            let work = |pending: &Pending| -> Result<Chunked, Error> {
                let mut report = ConsoleReport::default();
                let (mut chunk, entities) = match (pending, &source) {
                    (Pending::Column(index), Source::Bedrock(bedrock, _)) => {
                        let (chunk, entities) = bedrock.chunk(*index)?;
                        (chunk, entities.into_iter().map(Tag::Compound).collect::<Vec<_>>())
                    }
                    (Pending::Stored(raw), _) => {
                        let tree = raw.nbt()?;
                        if options.skip_partial_chunks && !crate::java_bedrock::is_finished(&tree) {
                            report.partial += 1;
                            return Ok(Chunked::Skip(report));
                        }
                        // (A chunk that is not finished has its mobs inside it.)
                        let inside: Vec<Tag> = tree.tag.get("entities").and_then(Tag::as_list).into_iter().flat_map(List::iter).cloned().collect();
                        let Ok(chunk) = Chunk::from_nbt(tree) else { return Ok(Chunked::Skip(report)) };
                        let mut entities = entity_chunks.get(&(chunk.x, chunk.z)).cloned().unwrap_or_default();
                        crate::java_entities::add_inside(&mut entities, inside, Tag::as_compound);
                        entities.retain(|_| options.entities);
                        (chunk, entities)
                    }
                    (Pending::Column(_), Source::Java(_)) => return Ok(Chunked::Skip(report)),
                };
                let pos = ChunkPos::new(chunk.x + offset.0, chunk.z + offset.1);
                let raised = crate::depth::fix(&mut chunk, depth);
                let Some(mut tree) = chunk_to_console(&chunk, &entities, number, raised, &ctx, &mut report) else { return Ok(Chunked::Skip(report)) };
                if !options.tile_entities {
                    if let Some(level) = tree.tag.as_compound_mut().and_then(|c| c.get_mut("Level")).and_then(Tag::as_compound_mut) {
                        level.insert("TileEntities".into(), list(TagType::Compound, Vec::new()));
                    }
                }
                if offset != (0, 0) {
                    shift_chunk(&mut tree, offset);
                }
                let ids = runs(&light_cells(&tree));
                if !current {
                    if let Some(level) = tree.tag.as_compound_mut().and_then(|c| c.get_mut("Level")).and_then(Tag::as_compound_mut) {
                        level.shift_remove(IN_WATER_KEY);
                        level.shift_remove(EXTENDED_KEY);
                    }
                }
                // Packed only for now: the light pass below stores each chunk for good.
                let raw = RawConsoleChunk::held(&tree, (!current).then_some(8), timestamp)
                .map_err(Error::from)?;
                report.chunks += 1;
                progress.chunk(pos.x, pos.z);
                Ok(Chunked::Done(pos, raw, ids, report))
            };
            for out in mctk_par::map(&raws, &|| crate::pipeline::stopped(progress), work)? {
                let (pos, raw, ids, r) = match out {
                    Chunked::Skip(r) => {
                        report.merge(r);
                        continue;
                    }
                    Chunked::Done(pos, raw, ids, r) => (pos, raw, ids, r),
                };
                report.merge(r);
                let reach = [-pos.x, pos.x + 1, -pos.z, pos.z + 1].into_iter().max().unwrap_or(0);
                let slot = need.entry(number).or_insert(0);
                *slot = (*slot).max(reach);
                converted.insert((pos.x, pos.z), (raw, ids));
            }
            progress.regions_done.fetch_add(1, Ordering::Relaxed);
        }
        // Light, now that every chunk's neighbours are there to take it from and give it to.
        let chunks: Vec<((i32, i32), &Converted)> = converted.iter().map(|(at, c)| (*at, c)).collect();
        let lit = mctk_par::map(&chunks, &|| crate::pipeline::stopped(progress), |&((x, z), (raw, _))| -> Result<RawConsoleChunk, Error> {
            let mut near: [[Option<Vec<u16>>; 3]; 3] = Default::default();
            for (dz, row) in near.iter_mut().enumerate() {
                for (dx, slot) in row.iter_mut().enumerate() {
                    if let Some((_, ids)) = converted.get(&(x + dx as i32 - 1, z + dz as i32 - 1)) {
                        *slot = Some(from_runs(ids));
                    }
                }
            }
            let near: [[Option<&[u16]>; 3]; 3] = std::array::from_fn(|dz| std::array::from_fn(|dx| near[dz][dx].as_deref()));
            let (sky, block) = crate::console_light::light_chunk(&near, number == 0);
            relit(raw, &sky, &block, codec, timestamp)
        })?;
        let mut builders: BTreeMap<(i32, i32), ConsoleRegionBuilder> = BTreeMap::new();
        for (((x, z), _), raw) in chunks.iter().zip(lit) {
            let builder = builders.entry((x.div_euclid(32), z.div_euclid(32))).or_insert_with(|| {
                let mut b = ConsoleRegionBuilder::default();
                b.little = little;
                b
            });
            builder.set(x.rem_euclid(32) as usize, z.rem_euclid(32) as usize, Some(raw));
        }
        for ((rx, rz), b) in builders {
            files.push(ArchiveEntry::new(region_name(number, rx, rz), b.build().map_err(Error::from)?, 0));
        }
    }
    // The game opens the four regions around the origin of every dimension whether or not they
    // hold chunks; its own saves list them empty.
    for dim in [0, -1, 1] {
        for (rx, rz) in [(-1, -1), (0, -1), (0, 0), (-1, 0)] {
            let name = region_name(dim, rx, rz);
            if !files.iter().any(|f| f.name == name) {
                files.push(ArchiveEntry::new(name, Vec::new(), 0));
            }
        }
    }
    let level_dir = match &source {
        Source::Java(src) => *src,
        Source::Bedrock(bedrock, dir) => {
            bedrock.write_level(dir)?;
            *dir
        }
    };
    let mut level = read_level(level_dir)?;
    if let Some(g) = options.game_mode {
        level.game_type = g;
    }
    level.spawn[0] += offset.0 * 16;
    level.spawn[2] += offset.1 * 16;
    level.spawn[1] += raised;
    let (level_bytes, archive_version) = if current {
        let (size, hell_scale) = world_size_class(&need);
        let difficulty = options.difficulty.map_or(level.difficulty, |d| d.clamp(0, 3) as i8);
        (level_dat(&level, size, Some(CurrentLevel { hell_scale, difficulty }))?, 10)
    } else {
        (level_dat(&level, HALF_SIZE * 2, None)?, 8)
    };
    files.push(ArchiveEntry::new("level.dat", level_bytes, 0));

    // The player, in the layout read off the game. Its file is named after the console account.
    if let Some(player) = crate::console_player::java_player(level_dir, &mut report.notes)? {
        let mut owners = crate::console_player::owners(dst, platform);
        if owners.is_empty()
            && let Some(folder) = &options.console_accounts
        {
            owners = crate::console_player::owners(&folder.join("save"), platform);
        }
        if owners.is_empty() && platform == Platform::Ps3 {
            report.warnings.push(format!("the player is saved as {}, the name an offline RPCS3 user has", crate::console_player::DEFAULT_FILE));
            owners.push(crate::console_player::Owner::emulator());
        }
        if !current {
            report.warnings.push("the player's inventory is only carried over to current console saves".into());
        } else if owners.is_empty() {
            report.warnings.push("the player was not carried over: its file is named after your console account, so convert again with a folder of your console saves (Settings in the app, --accounts on the command line)".into());
        } else {
            CURRENT_DIALECT.with(|c| c.set(true));
            let half = if classic.is_some() { WORLD_SIZES[0].0 } else { world_size_class(&need).0 } * 8;
            let place = crate::console_player::Placement { offset, raised, half, spawn: level.spawn, game_mode: options.game_mode };
            if owners.len() > 1 {
                report.notes.add(format!("the console save has {} players: each of them gets the Java player", owners.len()));
            }
            for (at, owner) in owners.into_iter().enumerate() {
                // What the items lose is the same for every copy, so it is counted once.
                let mut again = Default::default();
                let notes = if at == 0 { &mut report.notes } else { &mut again };
                let bytes = crate::console_player::player_to_console(player.clone(), &place, &owner, ctx.classic, notes)?;
                files.push(ArchiveEntry::new(owner.file, bytes, 0));
            }
        }
    }
    let archive = SaveArchive::new(archive_version, files, little);
    // A PS3 GAMEDATA is the raw archive, as the game itself writes it (checked on a save an updated PS3
    // game wrote in 2026), so every game version reads it.
    let save = ConsoleSave {
        platform,
        archive,
        source: dst.to_path_buf(),
        gamedata_compressed: false,
    };
    std::fs::write(dst, save.encode().map_err(Error::from)?)?;
    Ok(report)
}

fn dimension_number(id: &str) -> Option<i32> {
    match id {
        "minecraft:the_nether" => Some(-1),
        "minecraft:the_end" => Some(1),
        "minecraft:overworld" => Some(0),
        _ => None,
    }
}

/// Moves a converted chunk by `offset` chunks: where it says it is, and all that is in it.
fn shift_chunk(tree: &mut NamedTag, offset: (i32, i32)) {
    let Some(level) = tree.tag.as_compound_mut().and_then(|c| c.get_mut("Level")).and_then(Tag::as_compound_mut) else { return };
    for (key, by) in [("xPos", offset.0), ("zPos", offset.1)] {
        if let Some(Tag::Int(v)) = level.get_mut(key) {
            *v += by;
        }
    }
    for key in ["TileEntities", "Entities"] {
        if let Some(Tag::List(l)) = level.get_mut(key) {
            l.iter_mut().filter_map(Tag::as_compound_mut).for_each(|c| crate::depth::shift(c, [offset.0 * 16, 0, offset.1 * 16]));
        }
    }
}

fn read_level(src: &Path) -> Result<LevelData, Error> {
    if src.join("data/minecraft/world_gen_settings.dat").is_file() {
        LevelData::read_modern(src)
    } else {
        let (_, root) = mctk_nbt::read_file(src.join("level.dat"), mctk_nbt::Flavor::Java)?;
        LevelData::read_classic(&NamedTag { name: String::new(), tag: root.tag })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reach(entries: &[(i32, i32)]) -> HashMap<i32, i32> {
        entries.iter().copied().collect()
    }

    /// With another center a chunk is somewhere else, and says so. (It said where it had been, with its chests where it is.)
    #[test]
    fn a_moved_chunk_says_where_it_is() {
        let chunk = |x: i32, z: i32| {
            let chest = Compound::from([("id".to_string(), s("minecraft:chest")), ("x".to_string(), Tag::Int(x * 16 + 1)), ("y".to_string(), Tag::Int(5)), ("z".to_string(), Tag::Int(z * 16 + 2))]);
            let at = [f64::from(x * 16) + 0.5, 64.0, f64::from(z * 16) + 0.5].map(Tag::Double).to_vec();
            let mob = Compound::from([("id".to_string(), s("minecraft:cow")), ("Pos".to_string(), list(TagType::Double, at))]);
            let level = Compound::from([
                ("xPos".to_string(), Tag::Int(x)),
                ("zPos".to_string(), Tag::Int(z)),
                ("TileEntities".to_string(), list(TagType::Compound, vec![Tag::Compound(chest)])),
                ("Entities".to_string(), list(TagType::Compound, vec![Tag::Compound(mob)])),
            ]);
            NamedTag { name: String::new(), tag: Tag::Compound(Compound::from([("Level".to_string(), Tag::Compound(level))])) }
        };
        let mut moved = chunk(10, -3);
        shift_chunk(&mut moved, (-10, 4));
        assert_eq!(moved.tag, chunk(0, 1).tag);
    }

    /// What commands and other programs put on an item comes to a console in the words of 1.12, as its save says it has, and back in those of today.
    #[test]
    fn what_is_said_of_an_item_is_in_the_words_of_then() {
        let of = |fields: Vec<(&str, Tag)>| Compound::from_iter(fields.into_iter().map(|(k, v)| (k.to_string(), v)));
        let names = |l: &[&str]| list(TagType::String, l.iter().map(|n| s(n)).collect());
        let there_and_back = |id: &str, tag: Vec<(&str, Tag)>| {
            let it = of(vec![("id", s(id)), ("Count", Tag::Byte(1)), ("tag", Tag::Compound(of(tag)))]);
            let mut notes = Notes::default();
            let then = in_dialect(true, || item_to_legacy(&it, &mut notes)).unwrap();
            let now = in_dialect(true, || crate::legacy_up::item(&then, &mut notes)).unwrap();
            assert!(notes.0.is_empty(), "{notes:?}");
            [then, now].map(|c| c.get("tag").and_then(Tag::as_compound).cloned().unwrap_or_default())
        };
        let rules = names(&["minecraft:grass_block", "minecraft:sugar_cane", "minecraft:redstone_torch", "mod:thing"]);
        let [then, now] = there_and_back("minecraft:iron_pickaxe", vec![("CanDestroy", rules.clone())]);
        assert_eq!(then.get("CanDestroy"), Some(&names(&["minecraft:grass", "minecraft:reeds", "minecraft:redstone_torch", "mod:thing"])));
        assert_eq!(now.get("CanDestroy"), Some(&names(&["minecraft:grass_block", "minecraft:sugar_cane", "minecraft:redstone_wall_torch", "minecraft:redstone_torch", "mod:thing"])));
        let bonus = |name: &str| of(vec![("AttributeName", s(name)), ("Amount", Tag::Double(8.0))]);
        let mut modern = bonus("minecraft:generic.attack_damage");
        modern.insert("UUID".into(), Tag::IntArray(vec![1, 2, 3, 4]));
        let [then, now] = there_and_back("minecraft:iron_sword", vec![("AttributeModifiers", list(TagType::Compound, vec![Tag::Compound(modern)]))]);
        let first = |tag: &Compound| tag.get("AttributeModifiers").and_then(Tag::as_list).and_then(|l| l.get(0)?.as_compound().cloned()).unwrap();
        let mut old = bonus("generic.attackDamage");
        old.extend(of(vec![("UUIDMost", Tag::Long((1 << 32) | 2)), ("UUIDLeast", Tag::Long((3 << 32) | 4))]));
        assert_eq!((first(&then), first(&now).get("UUID")), (old, Some(&Tag::IntArray(vec![1, 2, 3, 4]))));
        let owner = |id: Tag| vec![("SkullOwner", Tag::Compound(of(vec![("Id", id), ("Name", s("Ann"))])))];
        let [then, now] = there_and_back("minecraft:player_head", owner(Tag::IntArray(vec![1, 2, 3, 4])));
        assert_eq!([then, now], [of(owner(s("00000001-0000-0002-0000-000300000004"))), of(owner(Tag::IntArray(vec![1, 2, 3, 4])))]);
        // The name of a chest, the record in a jukebox, the lines of a sign and the mob of a spawner.
        let held = |id: &str, held: Vec<(&str, Tag)>| there_and_back(id, vec![("BlockEntityTag", Tag::Compound(of(held)))]).map(|tag| tag.get("BlockEntityTag").and_then(Tag::as_compound).cloned().unwrap());
        let loot = s(r#"{"text":"Loot"}"#);
        let [then, now] = held("minecraft:chest", vec![("CustomName", loot.clone())]);
        assert_eq!([then.get("CustomName"), now.get("CustomName")], [Some(&s("Loot")), Some(&loot)]);
        let disc = Tag::Compound(of(vec![("id", s("minecraft:music_disc_13")), ("Count", Tag::Byte(1))]));
        let [then, now] = held("minecraft:jukebox", vec![("RecordItem", disc)]);
        assert_eq!([&then, &now].map(|h| h.get("RecordItem").and_then(|r| r.get("id"))), [Some(&s("minecraft:record_13")), Some(&s("minecraft:music_disc_13"))]);
        let lines = names(&[r#"{"text":"one"}"#, r#"{"text":""}"#, r#"{"text":""}"#, r#"{"text":""}"#]);
        let [then, now] = held("minecraft:oak_sign", vec![("front_text", Tag::Compound(of(vec![("messages", lines.clone())])))]);
        assert_eq!((then.get("Text1"), now.get("front_text").and_then(|t| t.get("messages"))), (Some(&s("one")), Some(&lines)));
        let mob = |id: &str| Tag::Compound(of(vec![("id", s(id))]));
        let boxed = Tag::Compound(of(vec![("entity", mob("minecraft:zombified_piglin"))]));
        let [then, now] = held("minecraft:spawner", vec![("SpawnData", boxed.clone())]);
        assert_eq!([then.get("SpawnData"), now.get("SpawnData")], [Some(&mob("minecraft:zombie_pigman")), Some(&boxed)]);
        // (All of its mobs, and what is said of them.)
        let small = Tag::Compound(of(vec![("id", s("minecraft:zombie")), ("IsBaby", Tag::Byte(1))]));
        let one = |mob: Tag, weight: i32| Tag::Compound(of(vec![("Entity", mob), ("Weight", Tag::Int(weight))]));
        let several = |pig: &str| list(TagType::Compound, vec![one(small.clone(), 3), one(mob(pig), 1)]);
        let [then, _] = held("minecraft:spawner", vec![("SpawnData", small.clone()), ("SpawnPotentials", several("minecraft:zombified_piglin"))]);
        assert_eq!([then.get("SpawnData"), then.get("SpawnPotentials")], [Some(&small), Some(&several("minecraft:zombie_pigman"))]);
        // An explorer map has a name in the game's own words.
        let display = |key: &str, name: &str| vec![("display", Tag::Compound(of(vec![(key, s(name))])))];
        let own = display("Name", r#"{"translate":"filled_map.mansion"}"#);
        assert_eq!(there_and_back("minecraft:filled_map", own.clone())[0], of(display("LocName", "filled_map.mansion")));
        assert_eq!(there_and_back("minecraft:filled_map", own.clone())[1].get("display"), Some(&own[0].1));
    }

    #[test]
    fn blocks_only_the_newer_games_have_get_their_own_ids() {
        let tall = |half: &str| {
            let mut s = BlockState::new("minecraft:tall_seagrass");
            s.properties.insert("half".into(), half.into());
            s
        };
        assert_eq!(extended_value(&BlockState::new("minecraft:pumpkin")), Some(0x1010));
        assert_eq!(extended_value(&BlockState::new("minecraft:seagrass")), Some(0x90E0));
        assert_eq!(extended_value(&tall("upper")), Some(0x90E1));
        assert_eq!(extended_value(&tall("lower")), Some(0x90E2));
        // (One that says nothing drags down.)
        assert_eq!(extended_value(&BlockState::new("minecraft:bubble_column")), Some(0x9101));
        assert_eq!(extended_value(&BlockState::new("minecraft:bubble_column").with("drag", "false")), Some(0x9100));
        assert_eq!(extended_value(&BlockState::new("minecraft:stone")), None);
        assert_eq!((still(8), still(10), still(9), still(1)), (9, 11, 9, 1));
        let t = LegacyTables::get();
        let magma = BlockState::new("minecraft:magma_block");
        assert_eq!(t.console_block_in(&magma, true), Some((213, 0)));
        assert_eq!(t.console_block(&magma), None, "the legacy format keeps to the ids every game build has");
        let white_concrete = BlockState::new("minecraft:white_concrete");
        assert_eq!(t.console_block_in(&white_concrete, true), Some((251, 0)));
    }

    #[test]
    fn console_values_above_255_read_back_as_java_blocks() {
        let reg = mctk_registry::builtin::java(mctk_registry::builtin::java_versions()[0]).unwrap();
        let name = |v: u16| state_from_extended(v, &reg).map(|s| s.name);
        assert_eq!(name(0x90E0).as_deref(), Some("minecraft:seagrass"));
        assert_eq!(name(0x90E1).as_deref(), Some("minecraft:tall_seagrass"));
        assert_eq!(name(0x9020).as_deref(), Some("minecraft:kelp_plant"));
        assert_eq!(name(0x9023).as_deref(), Some("minecraft:kelp"));
        assert_eq!(name(0x1110).as_deref(), Some("minecraft:blue_ice"));
        assert_eq!(name(0x1030).as_deref(), Some("minecraft:tube_coral_block"));
        assert_eq!(name(0x1010).as_deref(), Some("minecraft:pumpkin"));
        // a trapdoor in water comes back waterlogged
        let wet = state_from_extended(0x9121, &reg).unwrap();
        assert_eq!((wet.name.as_str(), wet.properties.get("waterlogged").map(String::as_str)), ("minecraft:spruce_trapdoor", Some("true")));
        assert!(state_from_extended(0x0000, &reg).is_none());
    }

    /// Values a game saved itself (a PS3 world): what no Java block says does not make a block another one or none.
    #[test]
    fn what_the_games_say_beside_the_block_is_no_other_block() {
        let reg = mctk_registry::builtin::java(mctk_registry::builtin::java_versions()[0]).unwrap();
        let is = |v: u16, name: &str, said: &[(&str, &str)]| {
            let state = state_from_extended(v, &reg).unwrap_or_else(|| panic!("{v:#x} is nothing"));
            assert_eq!(state.name, format!("minecraft:{name}"), "{v:#x}");
            for (key, value) in said {
                assert_eq!(state.properties.get(*key).map(String::as_str), Some(*value), "{v:#x} {key}");
            }
        };
        // Which way a plain pumpkin was put down, and how a coral fan is turned on the ground.
        is(0x1011, "pumpkin", &[]);
        is(0x9089, "brain_coral_fan", &[("waterlogged", "true")]);
        is(0x109C, "dead_horn_coral_fan", &[("waterlogged", "false")]);
        // A bubble column that drags down, and one that does not; kelp a game did not mark as being in water.
        is(0x9101, "bubble_column", &[("drag", "true")]);
        is(0x9100, "bubble_column", &[("drag", "false")]);
        is(0x1027, "kelp", &[("age", "7")]);
        // A pickle out of the water has 8. Worlds from before 2.0.0 lack it.
        is(0x10FA, "sea_pickle", &[("pickles", "3"), ("waterlogged", "false")]);
        is(0x10F2, "sea_pickle", &[("pickles", "3"), ("waterlogged", "false")]);
        is(0x90F2, "sea_pickle", &[("pickles", "3"), ("waterlogged", "true")]);
        // What a value does not say is as a block has it by itself: no trapdoor is powered for being open.
        is(0x1124, "spruce_trapdoor", &[("open", "true"), ("powered", "false")]);
        // The bark of the six woods, and a dead coral as it was written until 2.0.0.
        is(0x13E8, "oak_wood", &[("axis", "z")]);
        is(0x1390, "spruce_wood", &[("axis", "y")]);
        is(0x9079, "dead_brain_coral", &[("waterlogged", "true")]);
        is(0x1079, "dead_brain_coral", &[("waterlogged", "false")]);
    }

    /// (A world of the older format has no ids above 255.)
    #[test]
    fn bark_is_a_logs_data_in_the_older_games() {
        let bark = BlockState::new("minecraft:birch_wood").with("axis", "x");
        assert_eq!(extended_value(&bark), Some(0x13A4));
        let t = LegacyTables::get();
        assert_eq!(t.console_block_in(&bark, false).map(|(id, d)| (id, d & 3)), Some((17, 2)));
    }

    #[test]
    fn kelp_and_the_spruce_trapdoor_get_their_own_ids() {
        let st = |name: &str, props: &[(&str, &str)]| {
            let mut s = BlockState::new(name);
            for (k, v) in props {
                s.properties.insert((*k).into(), (*v).into());
            }
            s
        };
        assert_eq!(extended_value(&st("minecraft:kelp_plant", &[])), Some(0x9020));
        assert_eq!(extended_value(&st("minecraft:kelp", &[("age", "3")])), Some(0x9023));
        assert_eq!(extended_value(&st("minecraft:kelp", &[("age", "22")])), Some(0x902F));
        assert_eq!(extended_value(&st("minecraft:dried_kelp_block", &[])), Some(0x10D0));
        assert_eq!(extended_value(&st("minecraft:spruce_trapdoor", &[])), Some(0x1120));
        let open_top_east = st("minecraft:spruce_trapdoor", &[("half", "top"), ("facing", "east"), ("open", "true")]);
        assert_eq!(extended_value(&open_top_east), Some(0x112F));
        let wet = st("minecraft:spruce_trapdoor", &[("waterlogged", "true"), ("facing", "south")]);
        assert_eq!(extended_value(&wet), Some(0x9121));
    }

    #[test]
    fn the_blocks_above_255_have_the_known_values() {
        let st = |name: &str, props: &[(&str, &str)]| {
            let mut s = BlockState::new(name);
            for (k, v) in props {
                s.properties.insert((*k).into(), (*v).into());
            }
            s
        };
        let v = |name: &str, props: &[(&str, &str)]| extended_value(&st(name, props));
        assert_eq!(v("minecraft:acacia_button", &[("face", "wall"), ("facing", "south")]), Some(0x1323));
        assert_eq!(v("minecraft:acacia_button", &[("face", "wall"), ("facing", "north"), ("powered", "true")]), Some(0x132c));
        assert_eq!(v("minecraft:acacia_button", &[("face", "floor")]), Some(0x1325));
        assert_eq!(v("minecraft:birch_pressure_plate", &[("powered", "true")]), Some(0x12e1));
        assert_eq!(v("minecraft:birch_trapdoor", &[("facing", "west"), ("open", "true"), ("half", "top")]), Some(0x113e));
        assert_eq!(v("minecraft:birch_trapdoor", &[("waterlogged", "true")]), Some(0x9130));
        assert_eq!(v("minecraft:stripped_oak_log", &[("axis", "z")]), Some(0x12c8));
        assert_eq!(v("minecraft:stripped_spruce_log", &[("axis", "x")]), Some(0x1274));
        assert_eq!(v("minecraft:stripped_oak_wood", &[]), None);
        assert_eq!(v("minecraft:dark_oak_wood", &[("axis", "x")]), Some(0x13d4));
        assert_eq!(v("minecraft:prismarine_stairs", &[("facing", "south"), ("half", "top")]), Some(0x1236));
        assert_eq!(v("minecraft:dark_prismarine_slab", &[("type", "double")]), Some(0x1372));
        assert_eq!(v("minecraft:prismarine_brick_slab", &[("type", "top")]), Some(0x1389));
        assert_eq!(v("minecraft:prismarine_slab", &[("type", "bottom"), ("waterlogged", "true")]), Some(0x9380));
        assert_eq!(v("minecraft:tube_coral", &[("waterlogged", "true")]), Some(0x9070));
        // (The games have no dead coral that stands: its fan.)
        assert_eq!(v("minecraft:dead_horn_coral", &[("waterlogged", "false")]), Some(0x1094));
        assert_eq!(v("minecraft:fire_coral_block", &[]), Some(0x1033));
        assert_eq!(v("minecraft:dead_tube_coral_fan", &[("waterlogged", "false")]), Some(0x1090));
        assert_eq!(v("minecraft:brain_coral_wall_fan", &[("facing", "north"), ("waterlogged", "false")]), Some(0x10aa));
        assert_eq!(v("minecraft:dead_horn_coral_wall_fan", &[("facing", "east"), ("waterlogged", "true")]), Some(0x90c5));
        assert_eq!(v("minecraft:bubble_coral_wall_fan", &[("facing", "south"), ("waterlogged", "false")]), Some(0x10bc));
        assert_eq!(v("minecraft:turtle_egg", &[("eggs", "1"), ("hatch", "2")]), Some(0x1178));
        assert_eq!(v("minecraft:turtle_egg", &[("eggs", "4"), ("hatch", "0")]), Some(0x1173));
        assert_eq!(v("minecraft:sea_pickle", &[("pickles", "3"), ("waterlogged", "true")]), Some(0x90f2));
        assert_eq!(v("minecraft:sea_pickle", &[("pickles", "3"), ("waterlogged", "false")]), Some(0x10fa));
        // (Worlds of 26.x do not say what a block has by default: these stand in water.)
        assert_eq!([v("minecraft:sea_pickle", &[]), v("minecraft:conduit", &[])], [Some(0x90f0), Some(0x9000)]);
        assert_eq!(v("minecraft:conduit", &[("waterlogged", "false")]), Some(0x1000));
        assert_eq!(v("minecraft:blue_ice", &[]), Some(0x1110));
    }

    #[test]
    fn the_data_the_games_save_where_the_table_differs() {
        let st = |name: &str, props: &[(&str, &str)]| {
            let mut s = BlockState::new(name);
            for (k, v) in props {
                s.properties.insert((*k).into(), (*v).into());
            }
            s
        };
        let d = |s: &BlockState, id: u8, data: u8| current_data(s, s, id, data);
        assert_eq!(d(&st("minecraft:chest", &[("facing", "north")]), 54, 0), 2);
        assert_eq!(d(&st("minecraft:ladder", &[("facing", "south")]), 65, 3), 3);
        assert_eq!(d(&st("minecraft:wall_torch", &[("facing", "east")]), 50, 0), 1);
        assert_eq!(d(&st("minecraft:oak_button", &[("face", "floor"), ("facing", "west")]), 143, 2), 5);
        assert_eq!(d(&st("minecraft:oak_button", &[("face", "wall"), ("facing", "north"), ("powered", "true")]), 143, 0), 12);
        assert_eq!(d(&st("minecraft:tall_grass", &[("half", "upper")]), 175, 2), 10);
        // Three thirds of water are six sixths there.
        assert_eq!([0, 1, 2, 3].map(|water| mctk_console::console_data(118, d(&st("minecraft:water_cauldron", &[]), 118, water))), [0, 2, 4, 6]);
        // As Java 1.12 saves them: an end rod's side, an anvil's, a gate that is open or powered (and nothing of a wall).
        let t = LegacyTables::get();
        let whole = |name: &str, props: &[(&str, &str)]| {
            let s = st(name, props);
            let (id, data) = t.console_block_in(&s, true).unwrap();
            (id, current_data(&s, &s, id, data))
        };
        assert_eq!(["down", "up", "north", "south", "west", "east"].map(|f| whole("minecraft:end_rod", &[("facing", f)])), [0, 1, 2, 3, 4, 5].map(|n| (198, n)));
        assert_eq!(["south", "west", "north", "east"].map(|f| whole("minecraft:anvil", &[("facing", f)])), [0, 1, 2, 3].map(|n| (145, n)));
        let gate = |open: &str, powered: &str| whole("minecraft:oak_fence_gate", &[("facing", "south"), ("in_wall", "true"), ("open", open), ("powered", powered)]);
        assert_eq!([gate("false", "false"), gate("true", "false"), gate("true", "true")], [(107, 0), (107, 4), (107, 12)]);
        // held without properties
        let bare = |name: &str| BlockState::new(name);
        assert_eq!(current_data(&bare("minecraft:oak_leaves"), &bare("minecraft:oak_leaves"), 18, 0), 8);
        assert_eq!(current_data(&bare("minecraft:spruce_leaves"), &bare("minecraft:spruce_leaves"), 18, 1), 9);
        assert_eq!(current_data(&bare("minecraft:dispenser"), &bare("minecraft:dispenser"), 23, 2), 2);
        assert_eq!(current_data(&bare("minecraft:jack_o_lantern"), &bare("minecraft:jack_o_lantern"), 91, 2), 2);
    }

    #[test]
    fn basic_blocks_the_console_has_are_not_offered_for_replacing() {
        let java = mctk_registry::builtin::java(mctk_registry::builtin::java_versions()[0]).unwrap();
        let state = |name: &str, props: &[(&str, &str)]| {
            let mut s = BlockState::new(name);
            for (k, v) in props {
                s.properties.insert((*k).into(), (*v).into());
            }
            s
        };
        for s in [
            state("minecraft:stone_slab", &[]),
            state("minecraft:stone_slab", &[("type", "top"), ("waterlogged", "true")]),
            state("minecraft:stone_slab", &[("type", "double"), ("waterlogged", "false")]),
            state("minecraft:cave_air", &[]),
            state("minecraft:vine", &[("east", "true"), ("north", "false"), ("south", "false"), ("up", "false"), ("west", "false")]),
            state("minecraft:chest", &[("facing", "north"), ("type", "single"), ("waterlogged", "false")]),
            state("minecraft:pumpkin", &[]),
            state("minecraft:flower_pot", &[]),
        ] {
            assert!(console_supports(&java, &s, true), "{s}");
        }
        assert!(!console_supports(&java, &state("minecraft:deepslate", &[("axis", "y")]), true));
    }

    #[test]
    fn the_classic_area_is_what_the_replace_scan_keeps() {
        assert!(classic_keeps(0, -27, 26, (0, 0)) && !classic_keeps(0, 27, 0, (0, 0)));
        assert!(classic_keeps(-1, -9, 8, (0, 0)) && !classic_keeps(-1, -10, 0, (0, 0)));
        // moved by the new center: chunk 30 lands at 30 - 10 = 20
        assert!(classic_keeps(0, 30, 0, (-10, 0)));
    }

    #[test]
    fn the_classic_world_clips_each_dimension_to_its_own_width() {
        let (size, scale) = WORLD_SIZES[0];
        assert_eq!(classic_half(0, size, scale), 27); // chunks -27..26
        assert_eq!(classic_half(-1, size, scale), 9); // chunks -9..8
        assert_eq!(classic_half(1, size, scale), 9); // chunks -9..8
    }

    #[test]
    fn the_smallest_world_size_that_holds_the_chunks_is_chosen() {
        // A chunk c needs max(-c, c + 1) on each side of the origin.
        assert_eq!(world_size_class(&reach(&[])), (54, 3));
        assert_eq!(world_size_class(&reach(&[(0, 27)])), (54, 3), "chunks -27..=26 fit the classic size exactly");
        assert_eq!(world_size_class(&reach(&[(0, 28)])), (64, 3));
        assert_eq!(world_size_class(&reach(&[(0, 32)])), (64, 3), "-32..=31 is the small size");
        assert_eq!(world_size_class(&reach(&[(0, 33)])), (192, 6));
        assert_eq!(world_size_class(&reach(&[(0, 97)])), (320, 8));
        assert_eq!(world_size_class(&reach(&[(0, 5000)])), (320, 8), "nothing is larger");
        // The Nether must fit size / scale: 54 / 3 / 2 = 9 chunks each way.
        assert_eq!(world_size_class(&reach(&[(0, 10), (-1, 9)])), (54, 3));
        assert_eq!(world_size_class(&reach(&[(0, 10), (-1, 10)])), (64, 3));
        assert_eq!(world_size_class(&reach(&[(0, 10), (-1, 16)])), (192, 6), "the 192 size's Nether reaches 16");
        assert_eq!(world_size_class(&reach(&[(0, 10), (-1, 17)])), (320, 8), "17 is beyond it, so the largest size");
    }

    #[test]
    fn current_level_dat_carries_the_newer_fields() {
        let level = LevelData::default();
        let read = |bytes: Vec<u8>| {
            let root = mctk_nbt::from_bytes(&bytes, mctk_nbt::Flavor::Java).unwrap();
            root.tag.get("Data").cloned().unwrap()
        };
        let legacy = read(level_dat(&level, HALF_SIZE * 2, None).unwrap());
        assert_eq!(legacy.get("XZSize").and_then(Tag::as_i64), Some(320));
        assert_eq!(legacy.get("HellScale").and_then(Tag::as_i64), Some(8));
        assert!(legacy.get("DataVersion").is_none(), "the legacy level.dat is unchanged");

        let current = read(level_dat(&level, 54, Some(CurrentLevel { hell_scale: 3, difficulty: 2 })).unwrap());
        assert_eq!(current.get("XZSize").and_then(Tag::as_i64), Some(54));
        assert_eq!(current.get("HellScale").and_then(Tag::as_i64), Some(3));
        assert_eq!(current.get("DataVersion").and_then(Tag::as_i64), Some(922));
        assert_eq!(current.get("version").and_then(Tag::as_i64), Some(19132));
        assert_eq!(current.get("Difficulty").and_then(Tag::as_i64), Some(2));
        for key in ["ModernEnd", "DayTime", "clearWeatherTime", "BiomeScale", "BiomeCentreXChunk", "DifficultyLocked"] {
            assert!(current.get(key).is_some(), "{key}");
        }
    }

    /// A falling block and a chest minecart keep what they carry going to the console game.
    #[test]
    fn falling_blocks_and_chest_minecarts_keep_their_contents_for_the_console() {
        let mut notes = Notes::default();
        let mut sand = Compound::new();
        sand.insert("id".into(), Tag::String("minecraft:falling_block".into()));
        let mut bs = Compound::new();
        bs.insert("Name".into(), Tag::String("minecraft:sand".into()));
        sand.insert("BlockState".into(), Tag::Compound(bs));
        sand.insert("Time".into(), Tag::Int(9));
        let out = entity_to_legacy(&sand, &mut notes).expect("a falling block");
        assert_eq!(out.get("id").and_then(Tag::as_str), Some("FallingSand"));
        assert_eq!(out.get("TileID").and_then(Tag::as_i64), Some(12), "sand is block 12");
        assert_eq!(out.get("Time").and_then(Tag::as_i64), Some(9));
        // (One that faces north says nothing of it.)
        sand.insert("BlockState".into(), s("minecraft:chipped_anvil"));
        let out = entity_to_legacy(&sand, &mut notes).expect("a falling anvil");
        assert_eq!((out.get("TileID").and_then(Tag::as_i64), out.get("Data").and_then(Tag::as_i64)), (Some(145), Some(6)));
        let mut stack = Compound::new();
        stack.insert("id".into(), Tag::String("minecraft:diamond".into()));
        stack.insert("count".into(), Tag::Int(2));
        stack.insert("Slot".into(), Tag::Byte(1));
        let mut cart = Compound::new();
        cart.insert("id".into(), Tag::String("minecraft:chest_minecart".into()));
        cart.insert("Items".into(), Tag::List(List::from_tags(TagType::Compound, vec![Tag::Compound(stack)]).unwrap()));
        let out = entity_to_legacy(&cart, &mut notes).expect("a minecart");
        assert_eq!(out.get("Items").and_then(Tag::as_list).map(|l| l.len()), Some(1));
    }

    /// A mushroom face pattern the old blocks lack keeps its cap faces rather than turning to pores.
    #[test]
    fn mushroom_caps_stay_caps() {
        let t = LegacyTables::get();
        let state = |faces: &[&str]| {
            let mut s = BlockState::new("minecraft:red_mushroom_block");
            for side in ["north", "east", "south", "west", "up", "down"] {
                s.properties.insert(side.into(), faces.contains(&side).to_string());
            }
            s
        };
        assert_eq!(t.console_block(&state(&["north"])), Some((100, 2)));
        assert_eq!(t.console_block(&state(&["north", "south"])), Some((100, 14)));
        assert_eq!(t.console_block(&state(&[])), Some((100, 0)));
    }

    #[test]
    fn armor_stands_keep_their_pose_and_gear_and_frames_their_place() {
        let mut notes = Notes::default();
        let floats = |v: [f32; 3]| list(TagType::Float, v.iter().map(|&f| Tag::Float(f)).collect());
        let mut pose = Compound::new();
        pose.insert("LeftArm".into(), floats([-108.0, 30.0, 0.0]));
        pose.insert("RightArm".into(), floats([-108.0, -30.0, 0.0]));
        pose.insert("Head".into(), floats([-15.0, 0.0, 0.0]));
        let mut helmet = Compound::new();
        helmet.insert("id".into(), Tag::String("minecraft:golden_helmet".into()));
        helmet.insert("Count".into(), Tag::Byte(1));
        let mut stand = Compound::new();
        stand.insert("id".into(), Tag::String("minecraft:armor_stand".into()));
        stand.insert("Pose".into(), Tag::Compound(pose));
        let armor = [Compound::new(), Compound::new(), Compound::new(), helmet].into_iter().map(Tag::Compound).collect();
        stand.insert("ArmorItems".into(), list(TagType::Compound, armor));
        CURRENT_DIALECT.with(|c| c.set(true));
        let out = entity_to_legacy(&stand, &mut notes).expect("a stand");
        assert_eq!(out.get("Pose").and_then(|p| p.get("PoseIndex")).and_then(Tag::as_i64), Some(5), "honor");
        let worn = out.get("ArmorItems").and_then(Tag::as_list).unwrap();
        assert!(worn.iter().nth(3).and_then(Tag::as_compound).is_some_and(|c| c.contains_key("id")));

        let mut frame = Compound::new();
        frame.insert("id".into(), Tag::String("minecraft:item_frame".into()));
        frame.insert("block_pos".into(), Tag::IntArray(vec![-21, 93, -221]));
        frame.insert("Facing".into(), Tag::Byte(5));
        let out = entity_to_legacy(&frame, &mut notes).expect("a frame");
        assert_eq!(out.get("TileX").and_then(Tag::as_i64), Some(-21));
        assert_eq!(out.get("Facing").and_then(Tag::as_i64), Some(3));
        assert!(out.get("Direction").is_none());
        CURRENT_DIALECT.with(|c| c.set(false));
    }

    #[test]
    fn states_go_back_to_the_ids_they_came_from() {
        let t = LegacyTables::get();
        // Every state of the console's blocks maps to an id and data whose state is the same
        // (ignoring what depends on neighbours), and for most to the very ones it came from.
        let mut exact = 0;
        let mut total = 0;
        for ((id, data), state) in t.console_states_in(false) {
            total += 1;
            let (i, d) = t.console_block(state).unwrap_or_else(|| panic!("{state} has no way back"));
            assert_eq!(canonical(t.block(i, d).unwrap()), canonical(state), "{id}:{data} {state} -> {i}:{d}");
            exact += usize::from((i, d) == (*id, *data));
        }
        // Many data values mean the same block (stone has seven blank ones), so not all return.
        assert!(exact * 3 > total, "{exact} of {total}");
        assert_eq!(t.console_block(&BlockState::new("minecraft:stone")), Some((1, 0)));
        assert_eq!(t.console_block(&BlockState::new("minecraft:red_wool")), Some((35, 14)));
        // Beyond what the console game has.
        assert_eq!(t.console_block(&BlockState::new("minecraft:crimson_stem")), None);
    }

    /// The current games' dialect, read off converted saves of probe worlds.
    #[test]
    fn the_current_dialect_writes_text_ids_and_the_1_12_names() {
        CURRENT_DIALECT.with(|c| c.set(true));
        let mut notes = Notes::default();
        let stack = |id: &str| Compound::from([("id".to_string(), s(id)), ("Count".to_string(), Tag::Byte(1))]);
        let id = |c: Compound| c.get("id").and_then(Tag::as_str).unwrap_or("").to_string();
        assert_eq!(id(item_to_legacy(&stack("minecraft:apple"), &mut notes).unwrap()), "minecraft:apple");
        // Not 306, which the game reads as an iron helmet.
        assert_eq!(id(item_to_legacy(&stack("minecraft:acacia_button"), &mut notes).unwrap()), "minecraft:acacia_button");
        assert_eq!(id(item_to_legacy(&stack("minecraft:stone"), &mut notes).unwrap()), "1");
        assert_eq!(id(item_to_legacy(&stack("minecraft:oak_leaves"), &mut notes).unwrap()), "minecraft:leaves");
        let zombie = Compound::from([("id".to_string(), s("minecraft:zombified_piglin"))]);
        assert_eq!(id(entity_to_legacy(&zombie, &mut notes).unwrap()), "minecraft:zombie_pigman");
        let bat = Compound::from([("id".to_string(), s("minecraft:bat"))]);
        let bat = entity_to_legacy(&bat, &mut notes).unwrap();
        assert_eq!(id(bat.clone()), "minecraft:bat");
        assert!(matches!(bat.get("Health"), Some(Tag::Float(_))));
        let chest = Compound::from([("id".to_string(), s("minecraft:chest")), ("x".to_string(), Tag::Int(1)), ("y".to_string(), Tag::Int(2)), ("z".to_string(), Tag::Int(3))]);
        assert_eq!(id(block_entity_to_legacy(&chest, &mut notes).unwrap()), "minecraft:chest");
        CURRENT_DIALECT.with(|c| c.set(false));
        assert_eq!(id(entity_to_legacy(&zombie, &mut notes).unwrap()), "PigZombie");
    }

    #[test]
    fn items_and_potions_go_back() {
        let mut notes = Notes::default();
        let stack = |id: &str, tag: Vec<(&str, Tag)>| {
            Compound::from([
                ("id".to_string(), s(id)),
                ("Count".to_string(), Tag::Byte(2)),
                ("tag".to_string(), Tag::Compound(tag.into_iter().map(|(k, v)| (k.to_string(), v)).collect())),
            ])
        };
        let sword = item_to_legacy(&stack("minecraft:diamond_sword", vec![("Damage", Tag::Int(7))]), &mut notes).unwrap();
        assert_eq!((num(&sword, "id"), num(&sword, "Damage")), (Some(276), Some(7)));
        let potion = item_to_legacy(&stack("minecraft:splash_potion", vec![("Potion", s("minecraft:strong_swiftness"))]), &mut notes).unwrap();
        assert_eq!(num(&potion, "Damage"), Some(16384 + 8192 + 2 + 32));
        let egg = item_to_legacy(&stack("minecraft:pig_spawn_egg", vec![]), &mut notes).unwrap();
        assert_eq!((num(&egg, "id"), num(&egg, "Damage")), (Some(383), Some(90)));
        assert!(item_to_legacy(&stack("minecraft:netherite_ingot", vec![]), &mut notes).is_none());
        assert_eq!(potion_damage("minecraft:long_swiftness", false), 8192 + 2 + 64);
    }

    #[test]
    fn a_block_the_newest_games_have_is_none_replaced() {
        let java = mctk_registry::builtin::java(mctk_registry::builtin::java_versions()[0]).unwrap();
        let renames = Renames::java_blocks();
        let was = |newer: bool, map: &ReplacementMap| {
            let registry = legacy_registry_in(&java, newer);
            let ctx = Ctx { map, registry: &registry, renames: &renames, java: &java, classic: &java, platform: Platform::Ps3, newer };
            let mut report = ConsoleReport::default();
            let (id, data, _, wide) = state_to_console(&BlockState::new("minecraft:blue_ice"), &ctx, &mut report, 3);
            (id, data, wide, report.replaced.get("minecraft:blue_ice").map(|(to, n)| (to.clone(), *n)))
        };
        let (mut chosen, none) = (ReplacementMap::default(), ReplacementMap::default());
        chosen.set("minecraft:blue_ice", Action::Replace(BlockState::new("minecraft:glass")));
        assert_eq!(was(true, &none), (0, 0, Some(0x1110), None));
        // The older games have packed ice for it, and the user's own choice goes first in both.
        assert_eq!(was(false, &none), (174, 0, None, Some(("minecraft:packed_ice".to_string(), 3))));
        assert_eq!([was(true, &chosen), was(false, &chosen)], [(); 2].map(|()| (20, 0, None, Some(("minecraft:glass".to_string(), 3)))));
    }

    #[test]
    fn the_console_registry_holds_only_its_own_blocks() {
        let java = mctk_registry::builtin::java(mctk_registry::builtin::java_versions()[0]).unwrap();
        let reg = legacy_registry(&java);
        assert!(reg.has_block("minecraft:oak_stairs") && reg.has_block("minecraft:red_wool"));
        // Later updates' blocks are held too; the 1.9+ ones (observer, shulker boxes) are not.
        assert!(reg.has_block("minecraft:hopper") && reg.has_block("minecraft:red_terracotta"));
        assert!(!reg.has_block("minecraft:observer"));
        // Stairs keep every corner shape, though the table only knows "straight".
        assert!(reg.blocks["minecraft:oak_stairs"].properties["shape"].len() > 1);
    }

    #[test]
    fn blocks_the_console_lacks_get_a_nearby_block_instead_of_air() {
        let java = mctk_registry::builtin::java(mctk_registry::builtin::java_versions()[0]).unwrap();
        let reg = legacy_registry(&java);
        let renames = mctk_registry::Renames::java_blocks();
        // Every bed colour is held (as the one bed plus a Bed tile entity).
        assert!(mctk_replace::suggest(&BlockState::new("minecraft:cyan_bed").with("facing", "north").with("part", "head"), &reg, &renames).is_none());
        for name in ["minecraft:red_terracotta", "minecraft:cherry_stairs", "minecraft:white_concrete", "minecraft:waxed_oxidized_cut_copper_stairs"] {
            let state = BlockState::new(name);
            let g = mctk_replace::suggest(&state, &reg, &renames);
            eprintln!("{name}: {g:?}");
            if let Some(g) = g {
                assert_ne!(g.action, mctk_replace::Action::Air, "{name}");
            }
        }
    }

    #[test]
    fn newer_things_become_what_the_console_has() {
        CURRENT_DIALECT.with(|c| c.set(true));
        let mut notes = Notes::default();
        let item = |name: &str, notes: &mut Notes| {
            let it = Compound::from([("id".to_string(), s(name)), ("Count".to_string(), Tag::Byte(1))]);
            item_to_legacy(&it, notes).map(|o| (o.get("id").and_then(Tag::as_str).unwrap_or("").to_string(), o.get("Damage").and_then(Tag::as_i64).unwrap_or(0)))
        };
        // By name: their block numbers are armour and tools when read as items.
        assert_eq!(item("minecraft:acacia_button", &mut notes), Some(("minecraft:acacia_button".into(), 0)));
        assert_eq!(item("minecraft:dead_brain_coral_fan", &mut notes), Some(("minecraft:coral_fan_dead".into(), 1)));
        // The names the games' own program has: any other is an item that is gone once a game loads the world.
        for (java, there, damage) in [
            ("dead_brain_coral", "coral_fan_dead", 1), ("brain_coral", "coral", 1), ("dead_fire_coral_block", "coral_block", 11), ("stripped_dark_oak_log", "stripped_log_dark_oak", 0),
            ("jungle_wood", "bark_jungle", 0), ("seagrass", "sea_grass", 0), ("dark_prismarine_slab", "prismarine_slab", 2), ("prismarine_brick_slab", "prismarine_slab", 1),
            ("prismarine_brick_stairs", "prismarine_bricks_stairs", 0), ("cod_bucket", "fish_bucket", 0), ("salmon_bucket", "salmon_bucket", 0), ("pufferfish_bucket", "puffer_bucket", 0),
            ("tropical_fish_bucket", "tropical_bucket", 0), ("spectral_arrow", "spectral_arrow", 0), ("turtle_spawn_egg", "spawn_egg", 110), ("zombie_villager_spawn_egg", "spawn_egg", 27),
        ] {
            assert_eq!(item(&format!("minecraft:{java}"), &mut notes), Some((format!("minecraft:{there}"), damage)), "{java}");
        }
        assert_eq!(item("minecraft:stray_spawn_egg", &mut notes), Some(("minecraft:spawn_egg".into(), 6)));

        let pos = list(TagType::Double, vec![Tag::Double(1.0), Tag::Double(64.0), Tag::Double(1.0)]);
        let entity = |id: &str| Compound::from([("id".to_string(), s(id)), ("Pos".to_string(), pos.clone())]);
        let mut boat = entity("minecraft:cherry_chest_boat");
        boat.insert("Passengers".into(), list(TagType::Compound, vec![Tag::Compound(entity("minecraft:cat"))]));
        alias_entity(&mut boat, &mut notes);
        let out = entity_to_legacy(&boat, &mut notes).unwrap();
        assert_eq!(out.get("id").and_then(Tag::as_str), Some("minecraft:boat"));
        assert_eq!(out.get("Type").and_then(Tag::as_str), Some("oak"));
        let rider = out.get("Passengers").and_then(Tag::as_list).and_then(|l| l.get(0)).cloned().unwrap();
        assert_eq!(rider.get("id").and_then(Tag::as_str), Some("minecraft:ocelot"));
        // A cat that these games do not have is the black one, whatever number it has in 1.14 to 1.18.
        let coat = |name: &str, number: i32| {
            let mut cat = entity("minecraft:cat");
            cat.extend([("variant".to_string(), s(name)), ("CatType".to_string(), Tag::Int(number))]);
            entity_to_legacy(&cat, &mut Notes::default()).and_then(|c| c.get("CatType").and_then(Tag::as_i64))
        };
        assert_eq!([coat("minecraft:calico", 5), coat("minecraft:siamese", 3), coat("minecraft:red", 2), coat("minecraft:all_black", 10)], [Some(1), Some(3), Some(2), Some(1)]);
        // The older games have no strays and husks.
        let kind = |id: &str, current: bool| {
            in_dialect(current, || {
                let mut e = entity(id);
                alias_entity(&mut e, &mut Notes::default());
                entity_to_legacy(&e, &mut Notes::default()).and_then(|e| e.get("id").and_then(Tag::as_str).map(str::to_string)).unwrap_or_default()
            })
        };
        assert_eq!([kind("minecraft:stray", false), kind("minecraft:husk", false), kind("minecraft:stray", true), kind("minecraft:husk", true)], ["Skeleton", "Zombie", "minecraft:stray", "minecraft:husk"]);
        // (One whose mount the console game does not have sits on what is below that.)
        let mut strider = entity("minecraft:strider");
        strider.insert("Passengers".into(), list(TagType::Compound, vec![Tag::Compound(entity("minecraft:pig"))]));
        boat.insert("Passengers".into(), list(TagType::Compound, vec![Tag::Compound(strider)]));
        let out = entity_to_legacy(&boat, &mut notes).unwrap();
        assert_eq!(out.get("Passengers").and_then(Tag::as_list).and_then(|l| l.get(0)?.get("id")?.as_str()), Some("minecraft:pig"));

        let lever = |face: &str, facing: &str| {
            let mut s = BlockState::new("minecraft:lever");
            s.properties.insert("face".into(), face.into());
            s.properties.insert("facing".into(), facing.into());
            lever_data(&s)
        };
        assert_eq!((lever("floor", "south"), lever("floor", "east"), lever("wall", "north"), lever("ceiling", "west")), (Some(5), Some(6), Some(4), Some(0)));
        CURRENT_DIALECT.with(|c| c.set(false));
    }
}
