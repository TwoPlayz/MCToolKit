//! Legacy console to the modern Java form.
//!
//! The console games descend from Java 1.8: numeric block ids with data values, numeric item ids
//! with damage, 1.8 entity and block entity names. This turns a console save into a 26.x Java
//! world that the rest of the converter then takes anywhere (older Java versions, Bedrock).
//! Every block, item and biome goes through the tables the Java game itself produced when it
//! upgraded a world holding all of them (`legacy_tables`); only what depends on the neighbours
//! (stair corners, fence connections, door halves, double chests, ...) is worked out here.

use std::collections::HashMap;
use std::path::Path;

/// One converted chunk: its position, the chunk, its entities chunk (when it has one), notes and a count.
type ChunkResult = (ChunkPos, RawChunk, Option<RawChunk>, Notes, u64);
use std::sync::atomic::Ordering;

use indexmap::IndexMap;
use mctk_anvil::{ChunkCompression, ChunkPos, RawChunk, RegionBuilder, RegionPos};
use mctk_console::{ConsoleChunk, ConsoleRegion, ConsoleSave};
use mctk_java::{BlockState, BlockStorage, Chunk, PaletteStyle, PalettedContainer, Section};
use mctk_nbt::{Compound, List, NamedTag, Tag, TagType};
use mctk_registry::Registry;

use crate::Error;
use crate::java_entities::{Form, block_entity_convert, entity_convert};
use crate::java_items::Notes;
use crate::legacy_tables::LegacyTables;
use crate::options::{ConvertOptions, Progress};

/// Data version of the chunks written (a 26.3 world); the player files are classic (1.20.1).
const CLASSIC_DV: i32 = 3465;

fn s(v: &str) -> Tag {
    Tag::String(v.into())
}

fn list(ty: TagType, tags: Vec<Tag>) -> Tag {
    Tag::List(List::from_tags(ty, tags).expect("one type"))
}

fn num(c: &Compound, k: &str) -> Option<i64> {
    c.get(k).and_then(Tag::as_i64)
}

/// `{"text":"..."}` unless the text already is JSON (1.8 stores sign and item text as either).
pub(crate) fn json_text(text: &str) -> String {
    let t = text.trim_start();
    if t.starts_with('{') || t.starts_with('[') || (t.starts_with('"') && t.ends_with('"') && t.len() > 1) {
        text.to_string()
    } else {
        serde_json::json!({ "text": text }).to_string()
    }
}

fn snake(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else if c == ' ' {
            out.push('_');
        } else {
            out.push(c);
        }
    }
    out
}

const ENCHANTMENTS: &[(i64, &str)] = &[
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
    (22, "sweeping"),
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
    // (The current console games' own numbers.)
    (80, "impaling"),
    (81, "riptide"),
    (82, "loyalty"),
    (83, "channeling"),
];

fn enchantments(t: &Tag, notes: &mut Notes) -> Tag {
    let mut out = Vec::new();
    if let Tag::List(l) = t {
        for e in l.iter().filter_map(Tag::as_compound) {
            let (Some(id), Some(lvl)) = (num(e, "id"), num(e, "lvl")) else { continue };
            match ENCHANTMENTS.iter().find(|(n, _)| *n == id) {
                Some((_, name)) => out.push(Tag::Compound(Compound::from([
                    ("id".to_string(), s(&format!("minecraft:{name}"))),
                    ("lvl".to_string(), Tag::Short(lvl as i16)),
                ]))),
                None => notes.add(format!("enchantment {id} does not exist in Java")),
            }
        }
    }
    list(TagType::Compound, out)
}

/// The potion name and item for a 1.8 potion damage value.
pub(crate) fn potion(damage: i64) -> (&'static str, String) {
    const BASE: [&str; 16] = [
        "", "regeneration", "swiftness", "fire_resistance", "poison", "healing", "night_vision", "", "weakness",
        "strength", "slowness", "leaping", "harming", "water_breathing", "invisibility", "",
    ];
    let item = if damage & 16384 != 0 { "minecraft:splash_potion" } else { "minecraft:potion" };
    let base = BASE[(damage & 15) as usize];
    let name = if base.is_empty() {
        match damage & 0x7f {
            16 => "awkward",
            32 => "thick",
            64 => "mundane",
            _ if damage & 0x2000 != 0 && damage & 0x7f == 0 => "mundane",
            _ => "water",
        }
        .to_string()
    } else if damage & 32 != 0 && !matches!(base, "fire_resistance" | "night_vision" | "weakness" | "water_breathing" | "invisibility" | "slowness") {
        format!("strong_{base}")
    } else if damage & 64 != 0 && !matches!(base, "healing" | "harming") {
        format!("long_{base}")
    } else {
        base.to_string()
    };
    (item, format!("minecraft:{name}"))
}

fn attribute_name(n: &str) -> String {
    // (Since 1.16 they are written in full.)
    if n.contains(':') {
        return n.to_string();
    }
    let bare = n.strip_prefix("generic.").unwrap_or(n);
    let s = match bare {
        "maxHealth" => "max_health",
        "jumpStrength" | "jump_strength" => return "minecraft:horse.jump_strength".into(),
        "spawnReinforcements" | "spawn_reinforcements" => return "minecraft:zombie.spawn_reinforcements".into(),
        "attackSpeed" => "attack_speed",
        "flyingSpeed" => "flying_speed",
        "armorToughness" => "armor_toughness",
        "followRange" => "follow_range",
        "knockbackResistance" => "knockback_resistance",
        "movementSpeed" => "movement_speed",
        "attackDamage" => "attack_damage",
        "horse.jumpStrength" => "jump_strength",
        "zombie.spawnReinforcements" => "spawn_reinforcements",
        other => other,
    };
    match n {
        "horse.jumpStrength" => "minecraft:horse.jump_strength".into(),
        "zombie.spawnReinforcements" => "minecraft:zombie.spawn_reinforcements".into(),
        _ => format!("minecraft:generic.{s}"),
    }
}

/// The number a text id is in the current console games and in Java until 1.12: they write the number itself (`"306"`) or the name of
/// then (`minecraft:planks`).
fn number_of(id: &str) -> Option<i16> {
    // (No block or table entry goes by this name: the damage says which head.)
    if id == "minecraft:skull" {
        return Some(397);
    }
    id.parse().ok().or_else(|| mctk_mapping::legacy::legacy().numeric_id(id).map(|n| n as i16))
}

/// Whether today's Java has an item. (Asked for every stack on the screen, in every frame.)
fn has_item(name: &str) -> bool {
    static ITEMS: std::sync::OnceLock<std::collections::HashSet<&'static str>> = std::sync::OnceLock::new();
    ITEMS.get_or_init(|| mctk_mapping::newest_java().iter().flat_map(|r| &r.items).map(String::as_str).collect()).contains(name)
}

/// What today's Java calls an item that has a text id and a damage beside it, and whether the damage is its wear (or a map's number).
/// `None` for a number that is no item.
pub fn item_of_text(id: &str, damage: i16) -> Option<(String, bool)> {
    let number = number_of(id);
    let table = |d: i16| {
        let found = number.and_then(|n| LegacyTables::get().item(n, d))?;
        (found.name != "minecraft:air" && has_item(&found.name)).then_some(found)
    };
    let own = |d: i16| crate::console_out::item_written_as(id, d).or_else(|| crate::console_out::item_written_as(&number?.to_string(), d));
    let known = table(damage);
    // What these are, the console games' own list knows better (a pumpkin without a face, a white bed, the eggs of newer mobs), and so
    // where the damage makes no difference in the table (17 with 14 is birch bark).
    let vague = known.is_none_or(|k| damage != 0 && table(0).is_some_and(|plain| plain.name == k.name));
    if let Some(name) = own(damage).filter(|_| vague || matches!(id, "minecraft:bed" | "minecraft:spawn_egg")) {
        return Some((name.to_string(), false));
    }
    // (The one without a face, also where it says which way it was put down.)
    if id == "minecraft:pumpkin" {
        return Some((id.to_string(), false));
    }
    if let Some(i) = known {
        // (The table has the first damages only: what has wear at 1 has it at 500.)
        return Some((i.name.clone(), i.map || table(1).is_some_and(|i| i.keeps_damage)));
    }
    const WORN: [&str; 4] = ["minecraft:elytra", "minecraft:shield", "minecraft:trident", "minecraft:turtle_helmet"];
    let later = number.and_then(|n| mctk_mapping::legacy::legacy().item(n as u16, damage.max(0) as u16)).or_else(|| own(0));
    match later {
        Some(name) => Some((name.to_string(), WORN.contains(&name))),
        None => id.parse::<i16>().is_err().then(|| (id.to_string(), true)),
    }
}

/// A legacy item stack as a 1.20.1 one (`id`, `Count`, `tag`), or None for an item that has no
/// Java counterpart.
pub(crate) fn item(it: &Compound, notes: &mut Notes) -> Option<Compound> {
    let tables = LegacyTables::get();
    let damage = num(it, "Damage").unwrap_or(0);
    // The current console games write the id as text.
    let (id, text) = match it.get("id")? {
        Tag::String(n) => (number_of(n).unwrap_or(-1), n.clone()),
        t => (t.as_i64()? as i16, t.as_i64()?.to_string()),
    };
    let (name, extra): (String, Compound) = if id == 373 {
        let (item, potion) = potion(damage);
        (item.to_string(), Compound::from([("Potion".to_string(), s(&potion))]))
    } else {
        let Some((name, own_damage)) = item_of_text(&text, damage as i16) else {
            notes.add(format!("item {text} does not exist in Java"));
            return None;
        };
        let mut tag = Compound::new();
        // (Of an egg the table knows the mob, of a map that its damage is its number.)
        let info = tables.item(id, damage as i16).filter(|i| i.name == name);
        if info.is_some_and(|i| i.map) {
            tag.insert("map".into(), Tag::Int(damage as i32));
        } else if own_damage && damage != 0 {
            tag.insert("Damage".into(), Tag::Int(damage as i32));
        }
        if let Some(e) = info.and_then(|i| i.entity.as_ref()) {
            tag.insert("EntityTag".into(), Tag::Compound(Compound::from([("id".to_string(), s(e))])));
        }
        (name, tag)
    };
    let mut tag = extra;
    if let Some(Tag::Compound(old)) = it.get("tag") {
        for (k, v) in old {
            match (k.as_str(), v) {
                ("ench", v) => {
                    tag.insert("Enchantments".into(), enchantments(v, notes));
                }
                ("StoredEnchantments", v) => {
                    tag.insert("StoredEnchantments".into(), enchantments(v, notes));
                }
                ("display", Tag::Compound(d)) => {
                    let mut d = d.clone();
                    // (An explorer map is named in the game's own words.)
                    let own = d.shift_remove("LocName");
                    if let Some(Tag::String(n)) = d.get("Name") {
                        let j = json_text(n);
                        d.insert("Name".into(), s(&j));
                    } else if let Some(Tag::String(key)) = own {
                        d.insert("Name".into(), s(&serde_json::json!({ "translate": key }).to_string()));
                    }
                    if let Some(Tag::List(l)) = d.get("Lore") {
                        let lines = l.iter().filter_map(Tag::as_str).map(|t| s(&json_text(t))).collect();
                        d.insert("Lore".into(), list(TagType::String, lines));
                    }
                    tag.insert("display".into(), Tag::Compound(d));
                }
                ("AttributeModifiers", Tag::List(l)) => {
                    let mods = l
                        .iter()
                        .filter_map(Tag::as_compound)
                        .map(|m| {
                            let mut m = m.clone();
                            if let Some(Tag::String(n)) = m.get("AttributeName") {
                                let n = attribute_name(n);
                                m.insert("AttributeName".into(), s(&n));
                            }
                            if let (Some(most), Some(least)) = (num(&m, "UUIDMost"), num(&m, "UUIDLeast")) {
                                m.shift_remove("UUIDMost");
                                m.shift_remove("UUIDLeast");
                                m.insert("UUID".into(), uuid_tag(most, least));
                            }
                            Tag::Compound(m)
                        })
                        .collect();
                    tag.insert("AttributeModifiers".into(), list(TagType::Compound, mods));
                }
                // (Whose head it is, as text there.)
                ("SkullOwner", Tag::Compound(owner)) => {
                    let mut owner = owner.clone();
                    if let Some(id) = owner.get("Id").and_then(Tag::as_str).and_then(parse_uuid) {
                        owner.insert("Id".into(), id);
                    }
                    tag.insert(k.clone(), Tag::Compound(owner));
                }
                // (What it breaks and stands on in adventure mode by the names of then.)
                ("CanDestroy" | "CanPlaceOn", Tag::List(l)) => {
                    tag.insert(k.clone(), crate::legacy::rules_up(l));
                }
                // (What is in a box, and the colors on a banner, which count from black here. Its own color is the item's.)
                ("BlockEntityTag", Tag::Compound(held)) => {
                    let inside = held.get("Items").cloned();
                    let mut held = crate::legacy::block_said_then(held, &name);
                    if let Some(inside) = inside {
                        held.insert("Items".into(), items(&inside, notes));
                    }
                    crate::java_numeric::old_pattern_colours(&mut held);
                    if name.ends_with("_banner") {
                        held.shift_remove("Base");
                    }
                    if !held.is_empty() {
                        tag.insert(k.clone(), Tag::Compound(held));
                    }
                }
                _ => {
                    tag.insert(k.clone(), v.clone());
                }
            }
        }
    }
    let mut out = Compound::new();
    if let Some(slot) = it.get("Slot") {
        out.insert("Slot".into(), slot.clone());
    }
    out.insert("id".into(), s(&name));
    out.insert("Count".into(), Tag::Byte(num(it, "Count").unwrap_or(1) as i8));
    if !tag.is_empty() {
        out.insert("tag".into(), Tag::Compound(tag));
    }
    Some(out)
}

pub(crate) fn uuid_tag(most: i64, least: i64) -> Tag {
    Tag::IntArray(vec![(most >> 32) as i32, most as i32, (least >> 32) as i32, least as i32])
}

fn items(t: &Tag, notes: &mut Notes) -> Tag {
    let converted: Vec<Tag> = match t {
        Tag::List(l) => l.iter().filter_map(Tag::as_compound).filter_map(|c| item(c, notes)).map(Tag::Compound).collect(),
        _ => Vec::new(),
    };
    list(TagType::Compound, converted)
}

fn stack(t: Option<&Tag>, notes: &mut Notes) -> Option<Tag> {
    item(t?.as_compound()?, notes).map(Tag::Compound)
}

/// 1.8 entity names to Java ids.
const ENTITIES: &[(&str, &str)] = &[
    ("Item", "item"),
    ("XPOrb", "experience_orb"),
    ("LeashKnot", "leash_knot"),
    ("Painting", "painting"),
    ("Arrow", "arrow"),
    ("Snowball", "snowball"),
    ("Fireball", "fireball"),
    ("SmallFireball", "small_fireball"),
    ("ThrownEnderpearl", "ender_pearl"),
    ("EyeOfEnderSignal", "eye_of_ender"),
    ("ThrownPotion", "potion"),
    ("ThrownExpBottle", "experience_bottle"),
    ("ItemFrame", "item_frame"),
    ("WitherSkull", "wither_skull"),
    ("PrimedTnt", "tnt"),
    ("FallingSand", "falling_block"),
    ("FireworksRocketEntity", "firework_rocket"),
    ("Boat", "boat"),
    ("Minecart", "minecart"),
    ("MinecartRideable", "minecart"),
    ("MinecartChest", "chest_minecart"),
    ("MinecartFurnace", "furnace_minecart"),
    ("MinecartTNT", "tnt_minecart"),
    ("MinecartHopper", "hopper_minecart"),
    ("MinecartSpawner", "spawner_minecart"),
    ("MinecartCommandBlock", "command_block_minecart"),
    ("Mob", "mob"),
    ("Monster", "monster"),
    ("Creeper", "creeper"),
    ("Skeleton", "skeleton"),
    ("Spider", "spider"),
    ("Giant", "giant"),
    ("Zombie", "zombie"),
    ("Slime", "slime"),
    ("Ghast", "ghast"),
    ("PigZombie", "zombified_piglin"),
    ("Enderman", "enderman"),
    ("CaveSpider", "cave_spider"),
    ("Silverfish", "silverfish"),
    ("Blaze", "blaze"),
    ("LavaSlime", "magma_cube"),
    ("EnderDragon", "ender_dragon"),
    ("WitherBoss", "wither"),
    ("Bat", "bat"),
    ("Witch", "witch"),
    ("Pig", "pig"),
    ("Sheep", "sheep"),
    ("Cow", "cow"),
    ("Chicken", "chicken"),
    ("Squid", "squid"),
    ("Wolf", "wolf"),
    ("MushroomCow", "mooshroom"),
    ("SnowMan", "snow_golem"),
    ("Ozelot", "ocelot"),
    ("VillagerGolem", "iron_golem"),
    ("EntityHorse", "horse"),
    ("Villager", "villager"),
    ("EnderCrystal", "end_crystal"),
];

/// The names the current console games give mobs and objects that Java names differently (the 1.12 ones).
const CURRENT_ENTITY_NAMES: &[(&str, &str)] = &[
    ("zombie_pigman", "zombified_piglin"),
    ("villager_golem", "iron_golem"),
    ("evocation_illager", "evoker"),
    ("vindication_illager", "vindicator"),
    ("illusion_illager", "illusioner"),
    ("ender_crystal", "end_crystal"),
    ("xp_orb", "experience_orb"),
    ("xp_bottle", "experience_bottle"),
    ("eye_of_ender_signal", "eye_of_ender"),
    ("fish", "cod"),
    ("tropicalfish", "tropical_fish"),
    ("snowman", "snow_golem"),
    ("commandblock_minecart", "command_block_minecart"),
    ("fireworks_rocket", "firework_rocket"),
    ("ender_pearl", "ender_pearl"),
];

pub(crate) fn entity_id(old: &str) -> Option<String> {
    if let Some(bare) = old.strip_prefix("minecraft:") {
        let name = CURRENT_ENTITY_NAMES.iter().find(|(c, _)| *c == bare).map_or(bare, |(_, java)| *java);
        return Some(format!("minecraft:{name}"));
    }
    ENTITIES.iter().find(|(o, _)| *o == old).map(|(_, n)| format!("minecraft:{n}"))
}

/// Parses `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` into the four ints Java stores.
pub(crate) fn parse_uuid(text: &str) -> Option<Tag> {
    let hex: String = text.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 || !hex.is_ascii() {
        return None;
    }
    let part = |i: usize| u32::from_str_radix(&hex[i * 8..i * 8 + 8], 16).ok().map(|v| v as i32);
    Some(Tag::IntArray(vec![part(0)?, part(1)?, part(2)?, part(3)?]))
}

fn attributes(t: &Tag) -> Tag {
    let converted: Vec<Tag> = match t {
        Tag::List(l) => l
            .iter()
            .filter_map(Tag::as_compound)
            .map(|a| {
                let mut a = a.clone();
                if let Some(Tag::String(n)) = a.get("Name") {
                    let n = attribute_name(n);
                    a.insert("Name".into(), s(&n));
                } else if let Some(named) = crate::java_items::attribute_of(&a) {
                    let n = attribute_name(named.trim_start_matches("minecraft:"));
                    a.shift_remove("ID");
                    a.insert("Name".into(), s(&n));
                }
                if let Some(Tag::List(mods)) = a.get("Modifiers") {
                    let m: Vec<Tag> = mods
                        .iter()
                        .filter_map(Tag::as_compound)
                        .map(|m| {
                            let mut m = m.clone();
                            if let (Some(most), Some(least)) = (num(&m, "UUIDMost"), num(&m, "UUIDLeast")) {
                                m.shift_remove("UUIDMost");
                                m.shift_remove("UUIDLeast");
                                m.insert("UUID".into(), uuid_tag(most, least));
                            }
                            Tag::Compound(m)
                        })
                        .collect();
                    a.insert("Modifiers".into(), list(TagType::Compound, m));
                }
                Tag::Compound(a)
            })
            .collect(),
        _ => Vec::new(),
    };
    list(TagType::Compound, converted)
}

/// The fields every 1.8 living entity (and the player) has, as 1.20.1 spells them.
pub(crate) fn living(e: &mut Compound, notes: &mut Notes) {
    if let (Some(most), Some(least)) = (num(e, "UUIDMost"), num(e, "UUIDLeast")) {
        e.shift_remove("UUIDMost");
        e.shift_remove("UUIDLeast");
        e.insert("UUID".into(), uuid_tag(most, least));
    }
    // The current console games hold the UUID as text; what is no UUID (they fill in a placeholder) is dropped.
    if let Some(Tag::String(text)) = e.get("UUID").cloned() {
        e.shift_remove("UUID");
        if let Some(u) = parse_uuid(&text) {
            e.insert("UUID".into(), u);
        }
    }
    if let Some(h) = e.get("HealF").and_then(Tag::as_f64).or_else(|| e.get("Health").and_then(Tag::as_f64)) {
        e.insert("Health".into(), Tag::Float(h as f32));
        e.shift_remove("HealF");
    }
    if let Some(Tag::List(eq)) = e.shift_remove("Equipment") {
        let slot = |i: usize, notes: &mut Notes| stack(eq.get(i), notes).unwrap_or_else(|| Tag::Compound(Compound::new()));
        let hand = vec![slot(0, notes), Tag::Compound(Compound::new())];
        let armor = vec![slot(1, notes), slot(2, notes), slot(3, notes), slot(4, notes)];
        e.insert("HandItems".into(), list(TagType::Compound, hand));
        e.insert("ArmorItems".into(), list(TagType::Compound, armor));
    }
    if let Some(Tag::List(d)) = e.shift_remove("DropChances") {
        let f = |i: usize| d.get(i).and_then(Tag::as_f64).unwrap_or(0.085) as f32;
        e.insert("HandDropChances".into(), list(TagType::Float, vec![Tag::Float(f(0)), Tag::Float(0.085)]));
        e.insert("ArmorDropChances".into(), list(TagType::Float, (1..5).map(|i| Tag::Float(f(i))).collect()));
    }
    if let Some(a) = e.get("Attributes").cloned() {
        e.insert("Attributes".into(), attributes(&a));
    }
    if let Some(Tag::String(owner)) = e.get("OwnerUUID").cloned() {
        e.shift_remove("OwnerUUID");
        if let Some(u) = parse_uuid(&owner) {
            e.insert("Owner".into(), u);
        }
    }
    e.shift_remove("Owner").filter(|t| matches!(t, Tag::IntArray(_))).map(|t| e.insert("Owner".into(), t));
    e.shift_remove("Dimension");
    if let Some(n) = e.get("CustomName").and_then(Tag::as_str).map(json_text) {
        e.insert("CustomName".into(), s(&n));
    }
}

fn facing_item_frame(f: i64) -> i8 {
    // 1.8: 0 south, 1 west, 2 north, 3 east. 1.20: 0 down, 1 up, 2 north, 3 south, 4 west, 5 east.
    match f {
        0 => 3,
        1 => 4,
        2 => 2,
        _ => 5,
    }
}

/// What hangs on a wall names the block it is in and the side it faces: `Facing`, 0 south, 1 west, 2 north, 3 east. Until 1.7 and in the older
/// console games it names the block it hangs on, and the side is its `Direction`.
pub(crate) fn hang(e: &mut Compound) {
    let Some(side) = num(e, "Direction").or_else(|| num(e, "Facing")).or_else(|| num(e, "Dir")) else { return };
    let side = side.rem_euclid(4) as usize;
    if e.shift_remove("Direction").is_some() {
        for (key, by) in [("TileX", [0, -1, 0, 1]), ("TileZ", [1, 0, -1, 0])] {
            if let Some(at) = num(e, key) {
                e.insert(key.into(), Tag::Int(at as i32 + by[side]));
            }
        }
    }
    e.shift_remove("Dir");
    e.insert("Facing".into(), Tag::Byte(side as i8));
}

/// A rider of 1.8 and the older console games holds what it sits on (`Riding`). Since then what is ridden holds its riders.
pub(crate) fn mount_first(mut e: Compound) -> Compound {
    while let Some(Tag::Compound(mut under)) = e.shift_remove("Riding") {
        under.insert("Passengers".into(), list(TagType::Compound, vec![Tag::Compound(e)]));
        e = under;
    }
    e
}

/// One villager trade as a 1.20.1 one: what is bought (one or two stacks), what is sold, and how
/// often it can be used. Trades whose items do not exist in Java are dropped.
fn trade(r: &Compound, notes: &mut Notes) -> Option<Compound> {
    let stack = |k: &str, notes: &mut Notes| -> Option<Compound> {
        let mut c = item(r.get(k)?.as_compound()?, notes)?;
        c.shift_remove("Slot");
        (num(&c, "Count").unwrap_or(0) > 0).then_some(c)
    };
    let (buy, sell) = (stack("buy", notes)?, stack("sell", notes)?);
    let mut out = Compound::new();
    out.insert("buy".into(), Tag::Compound(buy));
    if let Some(b) = stack("buyB", notes) {
        out.insert("buyB".into(), Tag::Compound(b));
    }
    out.insert("sell".into(), Tag::Compound(sell));
    out.insert("uses".into(), Tag::Int(num(r, "uses").unwrap_or(0) as i32));
    out.insert("maxUses".into(), Tag::Int(num(r, "maxUses").unwrap_or(7) as i32));
    out.insert("rewardExp".into(), Tag::Byte(num(r, "rewardExp").unwrap_or(1) as i8));
    out.insert("xp".into(), Tag::Int(1));
    out.insert("priceMultiplier".into(), Tag::Float(0.05));
    out.insert("specialPrice".into(), Tag::Int(0));
    out.insert("demand".into(), Tag::Int(0));
    Some(out)
}

/// One legacy entity to a 1.20.1 one. False when the entity has no Java counterpart.
pub(crate) fn entity(e: &mut Compound, notes: &mut Notes) -> bool {
    let Some(old) = e.get("id").and_then(Tag::as_str).map(str::to_string) else { return false };
    let Some(mut id) = entity_id(&old) else {
        notes.add(format!("entity {old} does not exist in Java"));
        return false;
    };
    // What it wears, holds and carries. (Older games have what it wears in one list: see `living`.)
    for key in ["HandItems", "ArmorItems"] {
        if let Some(Tag::List(l)) = e.get(key) {
            let worn = l.iter().map(|t| stack(Some(t), notes).unwrap_or_else(|| Tag::Compound(Compound::new()))).collect();
            e.insert(key.into(), list(TagType::Compound, worn));
        }
    }
    for key in ["SaddleItem", "ArmorItem", "DecorItem"] {
        if let Some(t) = e.shift_remove(key) {
            e.extend(stack(Some(&t), notes).map(|i| (key.to_string(), i)));
        }
    }
    for key in ["Items", "Inventory"] {
        if let Some(t) = e.get(key).cloned() {
            e.insert(key.into(), items(&t, notes));
        }
    }
    living(e, notes);
    match id.as_str() {
        "minecraft:item" => {
            if let Some(i) = stack(e.get("Item"), notes) {
                e.insert("Item".into(), i);
            } else {
                return false;
            }
        }
        "minecraft:item_frame" => {
            if let Some(i) = stack(e.get("Item"), notes) {
                e.insert("Item".into(), i);
            }
            hang(e);
            if let Some(f) = num(e, "Facing") {
                e.insert("Facing".into(), Tag::Byte(facing_item_frame(f)));
            }
        }
        "minecraft:painting" => {
            if let Some(m) = e.shift_remove("Motive").and_then(|t| t.as_str().map(snake)) {
                e.insert("variant".into(), s(&format!("minecraft:{m}")));
            }
            hang(e);
        }
        "minecraft:tnt" => {
            if let Some(f) = num(e, "Fuse") {
                e.insert("fuse".into(), Tag::Short(f as i16));
                e.shift_remove("Fuse");
            }
        }
        "minecraft:falling_block" => {
            let block = match (num(e, "TileID"), e.get("Tile").and_then(Tag::as_str)) {
                (Some(i), _) => LegacyTables::get().block(i as u8, num(e, "Data").unwrap_or(0) as u8).cloned(),
                _ => None,
            };
            if let Some(b) = block {
                let mut state = Compound::from([("Name".to_string(), s(&b.name))]);
                if !b.properties.is_empty() {
                    state.insert(
                        "Properties".into(),
                        Tag::Compound(b.properties.iter().map(|(k, v)| (k.clone(), s(v))).collect()),
                    );
                }
                e.insert("BlockState".into(), Tag::Compound(state));
            }
            for k in ["TileID", "Tile", "Data"] {
                e.shift_remove(k);
            }
        }
        "minecraft:zombie" => {
            if num(e, "IsVillager") == Some(1) {
                id = "minecraft:zombie_villager".into();
            }
            e.shift_remove("IsVillager");
        }
        "minecraft:skeleton" => {
            if num(e, "SkeletonType") == Some(1) {
                id = "minecraft:wither_skeleton".into();
            }
            e.shift_remove("SkeletonType");
        }
        "minecraft:horse" => {
            id = match num(e, "Type").unwrap_or(0) {
                1 => "minecraft:donkey",
                2 => "minecraft:mule",
                3 => "minecraft:zombie_horse",
                4 => "minecraft:skeleton_horse",
                _ => "minecraft:horse",
            }
            .into();
            e.shift_remove("Type");
        }
        // (One name for three, until 1.4 and in the older console games.)
        "minecraft:minecart" if old == "Minecart" => {
            id = match num(e, "Type").unwrap_or(0) {
                1 => "minecraft:chest_minecart",
                2 => "minecraft:furnace_minecart",
                _ => "minecraft:minecart",
            }
            .into();
            e.shift_remove("Type");
        }
        "minecraft:ocelot" => {
            // (A tame one is a cat today, and keeps its number.)
            if num(e, "CatType").unwrap_or(0) > 0 {
                id = "minecraft:cat".into();
            }
        }
        "minecraft:villager" => {
            let profession = ["farmer", "librarian", "cleric", "armorer", "butcher"]
                [(num(e, "Profession").unwrap_or(0).clamp(0, 4)) as usize];
            e.insert(
                "VillagerData".into(),
                Tag::Compound(Compound::from([
                    ("profession".to_string(), s(&format!("minecraft:{profession}"))),
                    ("level".to_string(), Tag::Int(1)),
                    ("type".to_string(), s("minecraft:plains")),
                ])),
            );
            e.shift_remove("Profession");
            e.shift_remove("Career");
            e.shift_remove("CareerLevel");
            if let Some(Tag::Compound(offers)) = e.shift_remove("Offers") {
                let recipes: Vec<Tag> = match offers.get("Recipes") {
                    Some(Tag::List(l)) => l.iter().filter_map(Tag::as_compound).filter_map(|r| trade(r, notes)).map(Tag::Compound).collect(),
                    _ => Vec::new(),
                };
                // A villager with trades must be a level that shows them: two a level, five levels.
                let level = recipes.len().div_ceil(2).clamp(1, 5) as i32;
                if let Some(Tag::Compound(d)) = e.get_mut("VillagerData") {
                    d.insert("level".into(), Tag::Int(level));
                }
                e.insert("Xp".into(), Tag::Int(0));
                e.insert("Offers".into(), Tag::Compound(Compound::from([("Recipes".to_string(), list(TagType::Compound, recipes))])));
            }
        }
        // (The older games have no other.)
        "minecraft:boat" => {
            e.entry("Type".into()).or_insert_with(|| s("oak"));
        }
        _ => {}
    }
    if e.contains_key("Passengers") {
        let riders = crate::java_entities::with_riders(crate::java_entities::riders_of(e), |mut r| entity(&mut r, notes).then_some(Tag::Compound(r)));
        e.insert("Passengers".into(), list(TagType::Compound, riders));
    }
    e.insert("id".into(), s(&id));
    true
}

const BLOCK_ENTITIES: &[(&str, &str)] = &[
    ("Furnace", "furnace"),
    ("Chest", "chest"),
    ("EnderChest", "ender_chest"),
    ("RecordPlayer", "jukebox"),
    ("Trap", "dispenser"),
    ("Dropper", "dropper"),
    ("Sign", "sign"),
    ("MobSpawner", "mob_spawner"),
    ("Music", "note_block"),
    ("Piston", "piston"),
    ("Cauldron", "brewing_stand"),
    ("EnchantTable", "enchanting_table"),
    ("Airportal", "end_portal"),
    ("Control", "command_block"),
    ("Beacon", "beacon"),
    ("Skull", "skull"),
    ("DLDetector", "daylight_detector"),
    ("Hopper", "hopper"),
    ("Comparator", "comparator"),
    ("FlowerPot", "flower_pot"),
];

pub(crate) fn block_entity_name(old: &str) -> Option<String> {
    if let Some(bare) = old.strip_prefix("minecraft:") {
        // the current console games use 1.12's names: `noteblock` is Java's `note_block`
        return Some(if bare == "noteblock" { "minecraft:note_block".to_string() } else { old.to_string() });
    }
    BLOCK_ENTITIES.iter().find(|(o, _)| *o == old).map(|(_, n)| format!("minecraft:{n}"))
}

/// A sign from before 1.20 with a front and a back, as signs have them since. What is on it is its front.
pub(crate) fn sign_sides(te: &mut Compound) {
    let side = |lines: Vec<String>, color: Tag, glowing: i8| {
        Tag::Compound(Compound::from([
            ("messages".to_string(), list(TagType::String, lines.iter().map(|l| s(l)).collect())),
            ("color".to_string(), color),
            ("has_glowing_text".to_string(), Tag::Byte(glowing)),
        ]))
    };
    let front = ["Text1", "Text2", "Text3", "Text4"]
        .iter()
        .map(|k| match te.shift_remove(*k) {
            // (Java wrote an empty line as `null` too.)
            Some(Tag::String(line)) if line != "null" => json_text(&line),
            _ => json_text(""),
        })
        .collect();
    let color = te.shift_remove("Color").filter(|c| c.as_str().is_some()).unwrap_or_else(|| s("black"));
    let glowing = te.shift_remove("GlowingText").and_then(|t| t.as_i64()).unwrap_or(0) as i8;
    te.insert("front_text".into(), side(front, color, glowing));
    te.insert("back_text".into(), side(vec![json_text(""); 4], s("black"), 0));
    te.insert("is_waxed".into(), Tag::Byte(0));
}

/// One legacy block entity to a 1.20.1 one. False when there is nothing to keep.
pub(crate) fn block_entity(te: &mut Compound, notes: &mut Notes) -> bool {
    let Some(old) = te.get("id").and_then(Tag::as_str).map(str::to_string) else { return false };
    let Some(id) = block_entity_name(&old) else {
        notes.add(format!("block entity {old} does not exist in Java"));
        return false;
    };
    if let Some(it) = te.get("Items").cloned() {
        te.insert("Items".into(), items(&it, notes));
    }
    if let Some(n) = te.get("CustomName").and_then(Tag::as_str).map(json_text) {
        te.insert("CustomName".into(), s(&n));
    }
    match id.as_str() {
        "minecraft:sign" => sign_sides(te),
        // (Pattern colors count from black here. The banner's own color is the block's.)
        "minecraft:banner" => {
            crate::java_numeric::old_pattern_colours(te);
            te.shift_remove("Base");
        }
        "minecraft:furnace" => {
            te.entry("CookTimeTotal".into()).or_insert(Tag::Short(200));
        }
        "minecraft:mob_spawner" => {
            te.insert("id".into(), s(&id));
            crate::legacy::spawner_up(te, &mut |mob| {
                // (One of which only the name is said stays that: what it is like is the game's to choose.)
                if mob.len() > 1 {
                    return entity(mob, notes);
                }
                let name = mob.get("id").and_then(Tag::as_str).and_then(entity_id);
                name.is_some_and(|name| mob.insert("id".into(), s(&name)).is_some())
            });
        }
        "minecraft:jukebox" => {
            if let Some(i) = stack(te.get("RecordItem"), notes) {
                te.insert("RecordItem".into(), i);
            }
        }
        "minecraft:skull" => {
            if let Some(Tag::String(n)) = te.shift_remove("ExtraType") {
                te.insert("SkullOwner".into(), s(&n));
            }
        }
        "minecraft:command_block" => {}
        _ => {}
    }
    te.insert("id".into(), s(&id));
    true
}

pub(crate) type Cells<'a> = &'a dyn Fn(i32, i32, i32) -> (u8, u8);

/// A cell outside the chunk being converted.
pub(crate) const UNKNOWN: u8 = 255;
/// Blocks that power or sense redstone, which a wire next to them connects to.
const SIGNAL: &[u8] = &[28, 69, 70, 72, 75, 76, 77, 84, 131, 143, 146, 147, 148, 149, 150, 151, 152, 178];
const STAIRS: &[u8] = &[53, 67, 108, 109, 114, 128, 134, 135, 136, 156, 163, 164, 180, 203];
const FENCES: &[u8] = &[85, 113, 188, 189, 190, 191, 192];
const FENCE_GATES: &[u8] = &[107, 183, 184, 185, 186, 187];
const PANES: &[u8] = &[101, 102, 160];
const SOLID: &[u8] = &[
    1, 2, 3, 4, 5, 7, 12, 13, 14, 15, 16, 17, 19, 21, 22, 23, 24, 25, 35, 41, 42, 43, 45, 46, 47, 48, 49, 52, 56, 57, 58,
    61, 62, 73, 74, 80, 82, 84, 86, 87, 88, 89, 91, 95, 97, 98, 99, 100, 110, 112, 121, 123, 124, 125, 129, 133, 137, 152, 153, 155, 158, 159,
    162, 165, 168, 170, 172, 173, 174, 179, 181, 201, 202, 204, 206, 210, 211, 213, 214, 215, 216, 235, 236, 237, 238, 239, 240, 241, 242, 243,
    244, 245, 246, 247, 248, 249, 250, 251, 252,
];

/// Whether the sides of a block are full, so that a fence, a pane or a wall beside it joins it.
fn full_side(id: u8, data: u8) -> bool {
    match id {
        // (Pumpkins are full, and nothing joins them.)
        86 | 91 => false,
        20 | 79 | 138 | 169 | 212 | 218 => true,
        29 | 33 => data & 8 == 0,
        78 => data & 7 == 7,
        _ => SOLID.contains(&id),
    }
}

/// Whether a block covers all of what is below it.
fn full_bottom(id: u8, data: u8) -> bool {
    match id {
        18 | 60 | 86 | 91 | 103 | 161 | 166 | 171 | 208 | 219..=234 => true,
        44 | 126 | 182 | 205 => data & 8 == 0,
        78 => data & 7 > 0,
        _ => full_side(id, data) || STAIRS.contains(&id) && data & 4 == 0,
    }
}

/// Whether what is on a wall stands on the middle of it, which gives the wall a post there. (Air, plants, rails, dust, doors and such do not.)
fn on_the_middle(id: u8) -> bool {
    !matches!(
        id,
        0 | 6 | 8..=11 | 26..=28 | 30..=32 | 37..=40 | 51 | 55 | 59 | 64..=66 | 69 | 71 | 77 | 83 | 90 | 104..=106 | 115 | 118 | 119 | 131 | 141..=143 | 154 | 157 | 175 | 193..=197 | 207 | 209 | 217
    )
}

/// Whether the fence, pane or wall at a place joins what is on one side of it.
fn joins(t: &LegacyTables, at: Cells, (x, y, z): (i32, i32, i32), side: &str) -> bool {
    let (id, _) = at(x, y, z);
    let (dx, dz) = horizontal(side);
    let (n, data) = at(x + dx, y, z + dz);
    let front = |st: &BlockState| st.properties.get("facing").cloned().unwrap_or_default();
    if FENCE_GATES.contains(&n) {
        // (A gate is joined at its two ends, and by no pane.)
        return !PANES.contains(&id) && t.block(n, data).is_some_and(|gate| axis_of(&front(gate)) != axis_of(side));
    }
    if STAIRS.contains(&n) {
        // (The back of stairs is full, and in an inner corner one more side.)
        let st = state_at(t, at, x + dx, y, z + dz);
        let (front, near) = (front(&st), opposite(side));
        return match st.properties.get("shape").map_or("", String::as_str) {
            "inner_left" => front == near || rotate_ccw(&front) == near,
            "inner_right" => front == near || rotate_ccw(opposite(&front)) == near,
            "straight" => front == near,
            _ => false,
        };
    }
    let own_kind = if FENCES.contains(&id) {
        // (Nether brick fences join only their own.)
        FENCES.contains(&n) && (n == 113) == (id == 113)
    } else {
        PANES.contains(&n) || n == 139
    };
    own_kind || full_side(n, data)
}

fn horizontal(f: &str) -> (i32, i32) {
    match f {
        "north" => (0, -1),
        "south" => (0, 1),
        "west" => (-1, 0),
        _ => (1, 0),
    }
}

fn rotate_ccw(f: &str) -> &'static str {
    match f {
        "north" => "west",
        "west" => "south",
        "south" => "east",
        _ => "north",
    }
}

fn opposite(f: &str) -> &'static str {
    match f {
        "north" => "south",
        "south" => "north",
        "west" => "east",
        _ => "west",
    }
}

fn axis_of(f: &str) -> u8 {
    u8::from(matches!(f, "east" | "west"))
}

/// Dust with a wire on one side only runs straight through, and dust with none is a cross: since 1.16 it only gives its power to where it runs
/// (a mere dot gives it to nothing beside it), before that a lone one gave it to all sides.
pub(crate) fn run_through(dust: &mut BlockState) {
    let runs = |s: &BlockState, face: &str| s.properties.get(face).is_some_and(|v| v != "none");
    let (along, across) = (runs(dust, "north") || runs(dust, "south"), runs(dust, "east") || runs(dust, "west"));
    for (face, other_way) in [("north", across), ("south", across), ("east", along), ("west", along)] {
        if !other_way && !runs(dust, face) {
            dust.properties.insert(face.into(), "side".into());
        }
    }
}

/// The state of the block at `(x, y, z)`, with what depends on its neighbours worked out.
pub(crate) fn state_at(t: &LegacyTables, at: Cells, x: i32, y: i32, z: i32) -> BlockState {
    let (id, data) = at(x, y, z);
    let Some(base) = t.block(id, data).cloned() else { return BlockState::air() };
    let mut st = base;
    let prop = |s: &BlockState, k: &str| s.properties.get(k).cloned().unwrap_or_default();
    if STAIRS.contains(&id) {
        let facing = prop(&st, "facing");
        let half = prop(&st, "half");
        let stair = |dx: i32, dz: i32| -> Option<(String, String)> {
            let (nid, nd) = at(x + dx, y, z + dz);
            if !STAIRS.contains(&nid) {
                return None;
            }
            let n = t.block(nid, nd)?;
            Some((prop(n, "facing"), prop(n, "half")))
        };
        let different = |face: &str| -> bool {
            let (dx, dz) = horizontal(face);
            stair(dx, dz) != Some((facing.clone(), half.clone()))
        };
        let (fx, fz) = horizontal(&facing);
        let (bx, bz) = horizontal(opposite(&facing));
        let mut shape = "straight";
        if let Some((f, h)) = stair(fx, fz) {
            if h == half && axis_of(&f) != axis_of(&facing) && different(opposite(&f)) {
                shape = if f == rotate_ccw(&facing) { "outer_left" } else { "outer_right" };
            }
        }
        if shape == "straight" {
            if let Some((f, h)) = stair(bx, bz) {
                if h == half && axis_of(&f) != axis_of(&facing) && different(&f) {
                    shape = if f == rotate_ccw(&facing) { "inner_left" } else { "inner_right" };
                }
            }
        }
        st.properties.insert("shape".into(), shape.into());
    } else if FENCES.contains(&id) || PANES.contains(&id) || id == 139 {
        const FACES: [&str; 4] = ["north", "east", "south", "west"];
        let joined = FACES.map(|face| joins(t, at, (x, y, z), face));
        if id == 139 {
            // A wall's side is as high as its block where what is on the wall covers it, and it has a post where it does not run straight on.
            let (above, above_data) = at(x, y + 1, z);
            let covers = full_bottom(above, above_data);
            let runs = FENCES.contains(&above) || PANES.contains(&above) || above == 139;
            let tall: [bool; 4] = std::array::from_fn(|i| joined[i] && (covers || runs && joins(t, at, (x, y + 1, z), FACES[i])));
            for (i, face) in FACES.iter().enumerate() {
                st.properties.insert((*face).into(), if tall[i] { "tall" } else if joined[i] { "low" } else { "none" }.into());
            }
            let [n, e, s, w] = joined;
            let straight = n == s && e == w && (n || e);
            let post_above = above == 139 && state_at(t, at, x, y + 1, z).properties.get("up").is_some_and(|up| up == "true");
            let high = tall[0] && tall[2] || tall[1] && tall[3];
            st.properties.insert("up".into(), (post_above || !straight || !high && on_the_middle(above)).to_string());
        } else {
            for (face, joined) in FACES.iter().zip(joined) {
                st.properties.insert((*face).into(), joined.to_string());
            }
        }
    } else if FENCE_GATES.contains(&id) {
        // (Between walls a gate sits lower.)
        let (dx, dz) = horizontal(rotate_ccw(&prop(&st, "facing")));
        let walled = at(x + dx, y, z + dz).0 == 139 || at(x - dx, y, z - dz).0 == 139;
        st.properties.insert("in_wall".into(), walled.to_string());
    } else if id == 199 {
        let chorus = |dx: i32, dy: i32, dz: i32| matches!(at(x + dx, y + dy, z + dz).0, 199 | 200) || dy < 0 && at(x, y + dy, z).0 == 121;
        for (face, (dx, dy, dz)) in [("north", (0, 0, -1)), ("east", (1, 0, 0)), ("south", (0, 0, 1)), ("west", (-1, 0, 0)), ("up", (0, 1, 0)), ("down", (0, -1, 0))] {
            st.properties.insert(face.into(), chorus(dx, dy, dz).to_string());
        }
    } else if matches!(id, 104 | 105) && data & 7 == 7 {
        // A grown stem leans to its pumpkin or melon.
        let (fruit, name) = if id == 104 { (86, "minecraft:attached_pumpkin_stem") } else { (103, "minecraft:attached_melon_stem") };
        let leans = ["north", "east", "south", "west"].into_iter().find(|face| {
            let (dx, dz) = horizontal(face);
            at(x + dx, y, z + dz).0 == fruit
        });
        if let Some(face) = leans {
            st = BlockState::new(name).with("facing", face);
        }
    } else if id == 25 {
        // What a note block sounds like is said by what it stands on.
        let sound = match at(x, y - 1, z).0 {
            82 => "flute",
            41 => "bell",
            35 => "guitar",
            174 => "chime",
            216 => "xylophone",
            12 | 13 | 88 | 252 => "snare",
            20 | 89 | 95 | 102 | 138 | 160 | 169 => "hat",
            5 | 17 | 25 | 47 | 53 | 54 | 58 | 63 | 64 | 68 | 72 | 84 | 85 | 96 | 107 | 125 | 126 | 134..=136 | 146 | 151 | 162..=164 | 176..=178 | 183..=197 => "bass",
            1 | 4 | 7 | 14..=16 | 21..=24 | 43..=45 | 48 | 49 | 52 | 56 | 61 | 62 | 67 | 70 | 73 | 74 | 87 | 97 | 98 | 108 | 109 | 112..=114 | 116 | 121 | 128..=130 | 139
            | 153 | 155 | 156 | 158 | 159 | 168 | 172 | 173 | 179..=182 | 201..=206 | 213 | 215 | 218 | 235..=251 => "basedrum",
            _ => "harp",
        };
        st.properties.insert("instrument".into(), sound.into());
    } else if id == 55 {
        // Which sides the dust runs to: onto a neighbouring source or wire, up a block, or down.
        let solid_above = SOLID.contains(&at(x, y + 1, z).0);
        for (face, (dx, dz)) in [("north", (0, -1)), ("east", (1, 0)), ("south", (0, 1)), ("west", (-1, 0))] {
            let (n, nd) = at(x + dx, y, z + dz);
            let whole = SOLID.contains(&n) || full_side(n, nd);
            // (It could lie on these too, but their side is not whole: it does not climb there, it only leans to them.)
            let holds = whole || matches!(n, 96 | 154 | 167) || matches!(n, 44 | 126 | 182 | 205) && nd & 8 != 0 || STAIRS.contains(&n) && nd & 4 != 0;
            let wire_at = |dy: i32| matches!(at(x + dx, y + dy, z + dz).0, 55 | UNKNOWN);
            let repeater_in_line = matches!(n, 93 | 94)
                && t.block(n, nd).is_some_and(|r| axis_of(r.properties.get("facing").map_or("", String::as_str)) == axis_of(face));
            let behind_observer = n == 218 && t.block(n, nd).is_some_and(|o| o.properties.get("facing").is_some_and(|f| f == face));
            let value = if n == UNKNOWN {
                "side"
            } else if !solid_above && holds && wire_at(1) {
                if whole { "up" } else { "side" }
            } else if n == 55 || repeater_in_line || behind_observer || SIGNAL.contains(&n) || (!SOLID.contains(&n) && n != UNKNOWN && wire_at(-1)) {
                "side"
            } else {
                "none"
            };
            st.properties.insert(face.into(), value.into());
        }
        run_through(&mut st);
    } else if matches!(id, 64 | 71 | 193..=197) {
        let upper = data & 8 != 0;
        let (other_y, other_data) = if upper { (y - 1, at(x, y - 1, z)) } else { (y + 1, at(x, y + 1, z)) };
        let _ = other_y;
        if other_data.0 == id {
            let (lower_state, upper_state) = if upper {
                (t.block(id, other_data.1).cloned(), Some(st.clone()))
            } else {
                (Some(st.clone()), t.block(id, other_data.1).cloned())
            };
            if let (Some(lo), Some(up)) = (lower_state, upper_state) {
                if upper {
                    st.properties.insert("facing".into(), prop(&lo, "facing"));
                    st.properties.insert("open".into(), prop(&lo, "open"));
                } else {
                    st.properties.insert("hinge".into(), prop(&up, "hinge"));
                    st.properties.insert("powered".into(), prop(&up, "powered"));
                }
            }
        }
    } else if id == 175 && data & 8 != 0 {
        // The upper half of a double plant takes its kind from the lower half.
        let (lid, ld) = at(x, y - 1, z);
        if lid == 175 {
            if let Some(lo) = t.block(lid, ld) {
                st.name = lo.name.clone();
            }
        }
    } else if matches!(id, 2 | 110) || (id == 3 && data == 2) {
        let (above, _) = at(x, y + 1, z);
        if matches!(above, 78 | 80) {
            st.properties.insert("snowy".into(), "true".into());
        }
    } else if matches!(id, 54 | 146) {
        let facing = prop(&st, "facing");
        // The partner clockwise of the front makes this the left half, counter-clockwise the right.
        let clockwise = rotate_ccw(opposite(&facing));
        let counter = rotate_ccw(&facing);
        let same = |face: &str| {
            let (dx, dz) = horizontal(face);
            let (nid, nd) = at(x + dx, y, z + dz);
            nid == id && t.block(nid, nd).map(|n| prop(n, "facing")) == Some(facing.clone())
        };
        if same(clockwise) {
            st.properties.insert("type".into(), "left".into());
        } else if same(counter) {
            st.properties.insert("type".into(), "right".into());
        }
    }
    st
}

/// How far each leaf block is from a log (1 next to one, 7 for not within reach), as the game works
/// it out when it upgrades a chunk. Logs and wood count as 0.
pub(crate) fn leaf_distances(ids: &[u8], height: usize) -> Vec<u8> {
    let leaf = |i: usize| matches!(ids[i], 18 | 161);
    let spread = |from: &dyn Fn(usize) -> bool, start: u8| {
        let mut dist = vec![7u8; ids.len()];
        let mut queue: std::collections::VecDeque<usize> = (0..ids.len()).filter(|i| from(*i)).collect();
        queue.iter().for_each(|i| dist[*i] = start);
        while let Some(i) = queue.pop_front() {
            let (x, z, y) = (i % 16, (i / 16) % 16, i / 256);
            let next = dist[i] + 1;
            let mut visit = |j: usize| {
                if leaf(j) && next < dist[j] {
                    dist[j] = next;
                    queue.push_back(j);
                }
            };
            if x > 0 { visit(i - 1); }
            if x < 15 { visit(i + 1); }
            if z > 0 { visit(i - 16); }
            if z < 15 { visit(i + 16); }
            if y > 0 { visit(i - 256); }
            if y + 1 < height { visit(i + 256); }
        }
        dist
    };
    let mut dist = spread(&|i| matches!(ids[i], 17 | 162), 0);
    // A log in the next chunk is not seen from here. A leaf that one could hold must not say 7: the game takes such leaves away. (It works out
    // how far they really are when it loads the chunk, see `sides_to_fix`.)
    let edge = |i: usize| leaf(i) && (matches!(i % 16, 0 | 15) || matches!(i / 16 % 16, 0 | 15));
    if (0..ids.len()).any(|i| dist[i] == 7 && leaf(i)) {
        for (d, from_edge) in dist.iter_mut().zip(spread(&edge, 1)) {
            if *d == 7 && from_edge < 7 {
                *d = 6;
            }
        }
    }
    dist
}

/// What tells the game to work out the shapes at a chunk's edges when it first loads it with the chunks beside it: the sides with a fence, a pane,
/// a wall, stairs, a chest, dust, a stem, a chorus plant or leaves in their outermost columns. (The game leaves itself the same note when it upgrades a world
/// from before 1.13.)
pub(crate) fn sides_to_fix(ids: &[u8]) -> Option<Tag> {
    let mut sides = 0u8;
    for (i, id) in ids.iter().enumerate() {
        let Some(side) = crate::settle::side_of(i) else { continue };
        if sides & side == 0 && (matches!(id, 18 | 54 | 55 | 104 | 105 | 139 | 146 | 161 | 199) || FENCES.contains(id) || PANES.contains(id) || STAIRS.contains(id)) {
            sides |= side;
        }
    }
    (sides != 0).then(|| Tag::Compound(Compound::from([("Sides".to_string(), Tag::Byte(sides as i8))])))
}

/// A head: on a wall as its data says, else on the floor, turned as its block entity says.
fn skull_state(data: u8, kind: i64, rotation: i64) -> BlockState {
    let (mob, part) = match kind {
        1 => ("wither_skeleton", "skull"),
        2 => ("zombie", "head"),
        3 => ("player", "head"),
        4 => ("creeper", "head"),
        5 => ("dragon", "head"),
        _ => ("skeleton", "skull"),
    };
    match data & 7 {
        side @ 2..=5 => BlockState::new(format!("minecraft:{mob}_wall_{part}")).with("facing", ["north", "south", "west", "east"][side as usize - 2]),
        _ => BlockState::new(format!("minecraft:{mob}_{part}")).with("rotation", rotation.rem_euclid(16).to_string()),
    }
}

/// A block that before 1.13 kept in its block entity what it is: a head, what is in a pot, the color of a banner, the note of a note block.
pub(crate) fn as_its_tile_says(id: u8, data: u8, mut st: BlockState, te: Option<&Compound>) -> BlockState {
    let said = |k: &str| te.and_then(|te| num(te, k));
    match id {
        25 => st.with("note", said("note").unwrap_or(0).clamp(0, 24).to_string()).with("powered", (said("powered") == Some(1)).to_string()),
        140 => {
            // (Until 1.6 a number said what is in it.)
            const BY_DATA: [(i16, i16); 14] = [(0, 0), (38, 0), (37, 0), (6, 0), (6, 1), (6, 2), (6, 3), (40, 0), (39, 0), (81, 0), (32, 0), (31, 2), (6, 4), (6, 5)];
            let plant = match te.and_then(|te| te.get("Item")) {
                Some(Tag::String(name)) => number_of(name).map(|n| (n, said("Data").unwrap_or(0) as i16)),
                Some(number) => number.as_i64().map(|n| (n as i16, said("Data").unwrap_or(0) as i16)),
                None => BY_DATA.get(data as usize).copied(),
            };
            plant
                .filter(|(n, _)| *n > 0)
                .and_then(|(n, d)| LegacyTables::get().item(n, d))
                .map(|i| BlockState::new(format!("minecraft:potted_{}", i.name.trim_start_matches("minecraft:"))))
                .filter(|pot| mctk_mapping::mappings().is_known_java(pot))
                .unwrap_or_else(|| BlockState::new("minecraft:flower_pot"))
        }
        144 => skull_state(data, said("SkullType").unwrap_or(0), said("Rot").unwrap_or(0)),
        176 | 177 if te.is_some() => {
            // (Counted from black.)
            let dye = crate::block_entities_more::DYES[15 - said("Base").unwrap_or(0).clamp(0, 15) as usize];
            st.name = st.name.replace("white", dye);
            st
        }
        _ => st,
    }
}

pub(crate) struct ConvertedChunk {
    pub chunk: NamedTag,
    pub entities: Vec<Tag>,
}

/// Converts one console chunk. `dimension` is the console dimension number.
pub(crate) fn chunk(c: &ConsoleChunk, dimension: i32, dv: i32, reg: &Registry, notes: &mut Notes) -> Result<ConvertedChunk, Error> {
    chunk_with(c, dimension, dv, reg, notes, false)
}

/// As [`chunk`]; with `keep_water` a block in water that Java cannot waterlog (a lever, a gate, a torch) still
/// carries `waterlogged=true`, for a viewer to draw the water around it (not for a world that is written: Java has
/// no such property on it).
pub(crate) fn chunk_with(c: &ConsoleChunk, dimension: i32, dv: i32, reg: &Registry, notes: &mut Notes, keep_water: bool) -> Result<ConvertedChunk, Error> {
    let t = LegacyTables::get();
    let level = c.to_nbt().tag.get("Level").and_then(Tag::as_compound).ok_or_else(|| Error::Invalid("chunk without Level".into()))?;
    let height = c.height;
    let (ids, mut datas) = c.blocks();
    for (id, data) in ids.iter().zip(&mut datas) {
        *data = mctk_console::java_data(*id, *data);
    }
    let distances = leaf_distances(&ids, height);
    let at = |x: i32, y: i32, z: i32| -> (u8, u8) {
        // Beyond the chunk nothing is known (id 255); above and below the world is air.
        if !(0..16).contains(&x) || !(0..16).contains(&z) {
            return (UNKNOWN, 0);
        }
        if y < 0 || y as usize >= height {
            return (0, 0);
        }
        let i = (y as usize * 16 + z as usize) * 16 + x as usize;
        (ids[i], datas[i])
    };

    // Block entities first: skulls and flower pots take their look from them.
    let mut block_entities = Vec::new();
    let mut by_pos: HashMap<(i32, i32, i32), Compound> = HashMap::new();
    if let Some(Tag::List(l)) = level.get("TileEntities") {
        for te in l.iter().filter_map(Tag::as_compound) {
            let mut te = te.clone();
            let pos = (num(&te, "x").unwrap_or(0) as i32, num(&te, "y").unwrap_or(0) as i32, num(&te, "z").unwrap_or(0) as i32);
            by_pos.insert(pos, te.clone());
            // Flower pots and note blocks have no block entity after the flattening, and skulls keep theirs.
            if matches!(te.get("id").and_then(Tag::as_str), Some("FlowerPot" | "minecraft:flower_pot" | "Music" | "minecraft:noteblock" | "minecraft:note_block")) {
                continue;
            }
            if !block_entity(&mut te, notes) {
                continue;
            }
            if block_entity_convert(&mut te, Form::Modern, reg, notes) {
                crate::java_items::as_read_by(&mut te, dv, notes);
                block_entities.push(Tag::Compound(te));
            }
        }
    }

    let bx = c.x * 16;
    let bz = c.z * 16;
    let biomes: Vec<u8> = match level.get("Biomes") {
        Some(Tag::ByteArray(b)) if b.len() == 256 => b.iter().map(|&v| v as u8).collect(),
        _ => vec![1; 256],
    };
    // The blocks a Version 12 chunk holds that the one-byte tree could not: ids above 255 (seagrass, kelp,
    // corals...) and blocks in water.
    let view: HashMap<usize, u16> = match level.get(mctk_console::V12_VIEW_KEY) {
        Some(Tag::IntArray(p)) => p.chunks_exact(2).map(|p| (p[0] as usize, p[1] as u16)).collect(),
        _ => HashMap::new(),
    };
    let mut sections = Vec::new();
    for sy in 0..height / 16 {
        let mut palette: IndexMap<BlockState, u16> = IndexMap::new();
        let mut indices = Vec::with_capacity(4096);
        // Where in the palette a block came out, by what it was made from: making a state (its name, its
        // properties, their place in the palette) for every block of a chunk was most of the time a console world
        // took to read. Only blocks whose state is their own are kept: not those shaped by their neighbors.
        let mut made: HashMap<(u8, u8, u32, u8), u16> = HashMap::new();
        let mut last: Option<((u8, u8, u32, u8), u16)> = None;
        for y in 0..16 {
            for z in 0..16 {
                for x in 0..16 {
                    let (wx, wy, wz) = (x as i32, (sy * 16 + y) as i32, z as i32);
                    let (id, d) = at(wx, wy, wz);
                    let i = (wy as usize * 16 + z) * 16 + x;
                    let extended = view.get(&mctk_console::console_block_index(x, sy * 16 + y, z)).copied();
                    let key = (id, d, extended.map_or(u32::MAX, u32::from), if matches!(id, 18 | 161) { distances[i] } else { 0 });
                    // (What a skull, a pot, a banner and a note block are is said by their block entity.)
                    let own = !matches!(id, 25 | 140 | 144 | 176 | 177);
                    if own {
                        let known = match last {
                            Some((k, p)) if k == key => Some(p),
                            _ => made.get(&key).copied(),
                        };
                        if let Some(p) = known {
                            last = Some((key, p));
                            indices.push(p);
                            continue;
                        }
                    }
                    // Whether shaping the state looked at any block but this one.
                    let looked = std::cell::Cell::new(false);
                    let watched = |ax: i32, ay: i32, az: i32| {
                        if (ax, ay, az) != (wx, wy, wz) {
                            looked.set(true);
                        }
                        at(ax, ay, az)
                    };
                    let mut st = if id == 0 { BlockState::air() } else { state_at(t, &watched, wx, wy, wz) };
                    if matches!(id, 18 | 161) && st.properties.contains_key("distance") {
                        st.properties.insert("distance".into(), distances[i].to_string());
                    }
                    if !own {
                        st = as_its_tile_says(id, d, st, by_pos.get(&(bx + wx, wy, bz + wz)));
                    }
                    if let Some(value) = extended {
                        let wet = value & mctk_console::V12_IN_WATER != 0;
                        if (value & !mctk_console::V12_IN_WATER) >> 4 <= 255 && (value >> 4) != 257 {
                            // an ordinary block that sits in water: the block, waterlogged
                            // (A double slab fills its block: there is no room for the water.)
                            let double = st.properties.get("type").is_some_and(|t| t == "double");
                            if wet && id != 0 && !double && (keep_water || reg.blocks.get(&st.name).is_some_and(|b| b.properties.contains_key("waterlogged"))) {
                                st.properties.insert("waterlogged".into(), "true".into());
                            }
                        } else if let Some(s) = crate::console_out::state_from_extended(value, reg) {
                            st = s;
                        }
                    }
                    let st = crate::java_java::finalize_state(reg, PaletteStyle::IdString, st);
                    let next = palette.len() as u16;
                    let p = *palette.entry(st).or_insert(next);
                    indices.push(p);
                    if own && !looked.get() {
                        made.insert(key, p);
                    }
                }
            }
        }
        // One biome per 4x4x4 cell, taken from the cell's first column.
        let mut bpalette: IndexMap<String, u16> = IndexMap::new();
        let mut bindices = Vec::with_capacity(64);
        for cy in 0..4 {
            let _ = cy;
            for cz in 0..4 {
                for cx in 0..4 {
                    let name = t.biome(biomes[(cz * 4) * 16 + cx * 4]).to_string();
                    let next = bpalette.len() as u16;
                    bindices.push(*bpalette.entry(name).or_insert(next));
                }
            }
        }
        sections.push(Section::new(
            sy as i8,
            Some(BlockStorage::Palette(PalettedContainer { palette: palette.into_keys().collect(), indices })),
            Some(PalettedContainer { palette: bpalette.into_keys().collect(), indices: bindices }),
        ));
    }

    let mut fields = Compound::new();
    fields.insert("Status".into(), s("minecraft:full"));
    fields.insert("LastUpdate".into(), Tag::Long(num(level, "LastUpdate").unwrap_or(0)));
    fields.insert("InhabitedTime".into(), Tag::Long(num(level, "InhabitedTime").unwrap_or(0)));
    fields.insert("isLightOn".into(), Tag::Byte(0));
    fields.insert("yPos".into(), Tag::Int(if dimension == 0 { -4 } else { 0 }));
    fields.insert("block_entities".into(), list(TagType::Compound, block_entities));
    if let Some(sides) = sides_to_fix(&ids) {
        fields.insert("UpgradeData".into(), sides);
    }
    let mut chunk = Chunk::new_modern(c.x, c.z, dv, PaletteStyle::IdString, fields, sections);
    // Beds are one block; the Bed tile entity says which colour.
    let coloured: Vec<Compound> = by_pos
        .values()
        .filter(|te| te.get("id").and_then(Tag::as_str) == Some("Bed"))
        .map(|te| {
            let mut b = te.clone();
            b.insert("id".into(), s("minecraft:bed"));
            b
        })
        .collect();
    crate::legacy::colour_beds(&mut chunk, &coloured);
    // (The map does not show what is in a chest.)
    if !keep_water {
        let held = chunk.root_tag("block_entities").and_then(Tag::as_list).into_iter().flat_map(List::iter);
        let mut tiles: Vec<Compound> = held.filter_map(Tag::as_compound).cloned().collect();
        crate::legacy::chests_of_today(|x, y, z| chunk.block(x.rem_euclid(16) as usize, y, z.rem_euclid(16) as usize), &mut tiles);
        chunk.body_mut().insert("block_entities".into(), list(TagType::Compound, tiles.into_iter().map(Tag::Compound).collect()));
    }

    let mobs = level.get("Entities").and_then(Tag::as_list).into_iter().flat_map(List::iter).filter_map(Tag::as_compound).cloned().map(mount_first).collect();
    let entities = crate::java_entities::with_riders(mobs, |mut e| {
        let there = entity(&mut e, notes) && entity_convert(&mut e, Form::Modern, reg, notes);
        crate::java_items::as_read_by(&mut e, dv, notes);
        there.then_some(Tag::Compound(e))
    });
    Ok(ConvertedChunk { chunk: chunk.to_nbt(), entities })
}

/// A dimension by the number it has in the older games.
pub(crate) fn dimension_name(number: i64) -> &'static str {
    match number {
        -1 => "minecraft:the_nether",
        1 => "minecraft:the_end",
        _ => "minecraft:overworld",
    }
}

/// A legacy player as a 1.20.1 player file.
pub(crate) fn player(p: &Compound, uuid: [i32; 4], notes: &mut Notes) -> Compound {
    let mut p = p.clone();
    // (A mob is where its chunk is, so `living` takes this away.)
    let dimension = num(&p, "Dimension");
    living(&mut p, notes);
    for key in ["Inventory", "EnderItems"] {
        if let Some(t) = p.get(key).cloned() {
            p.insert(key.into(), items(&t, notes));
        }
    }
    if let Some(d) = dimension {
        p.insert("Dimension".into(), s(dimension_name(d)));
    }
    p.insert("UUID".into(), Tag::IntArray(uuid.to_vec()));
    p.insert("DataVersion".into(), Tag::Int(CLASSIC_DV));
    p
}

/// A legacy map (`data` compound) as a 1.20.1 one.
pub(crate) fn map(data: &Compound) -> Compound {
    let mut m = data.clone();
    let dimension = match num(&m, "dimension") {
        Some(-1) => "minecraft:the_nether",
        Some(1) => "minecraft:the_end",
        _ => "minecraft:overworld",
    };
    m.insert("dimension".into(), s(dimension));
    for (k, v) in [("trackingPosition", 1), ("unlimitedTracking", 0), ("locked", 0)] {
        m.entry(k.into()).or_insert(Tag::Byte(v));
    }
    m.entry("banners".into()).or_insert_with(|| list(TagType::Compound, Vec::new()));
    m.entry("frames".into()).or_insert_with(|| list(TagType::Compound, Vec::new()));
    m
}

/// The layers of a 1.8 flat-world preset (`2;7,2*3,2;1;village`: version, layers from the bottom as
/// `[count*]id[:data]`, biome id, structures) and its biome.
fn flat_preset(options: &str) -> (Vec<(String, i32)>, String) {
    let t = LegacyTables::get();
    let mut parts = options.split(';');
    let first = parts.next().unwrap_or("");
    // (The version number comes first, if there is one: the layers alone have none.)
    let (layers, biome) = if first.chars().all(|c| c.is_ascii_digit()) && !first.is_empty() && options.contains(';') {
        (parts.next().unwrap_or(""), parts.next())
    } else {
        (first, parts.next())
    };
    let mut out: Vec<(String, i32)> = Vec::new();
    // (The game makes no more than 256 blocks of them all.)
    let mut left = 256;
    for token in layers.split(',').filter(|t| !t.is_empty()) {
        // (`2*3` in 1.8 and later, `2x3` before: two of block 3.)
        let before = || token.split_once('x').filter(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let (count, block) = token.split_once('*').or_else(before).map_or((1, token), |(c, b)| (c.parse::<i32>().unwrap_or(1), b));
        let block = block.strip_prefix("minecraft:").unwrap_or(block);
        let (id, data) = block.split_once(':').unwrap_or((block, "0"));
        let of_then = || mctk_mapping::legacy::legacy().block_number(&format!("minecraft:{id}")).and_then(|n| u8::try_from(n).ok());
        let name = match id.parse::<u8>().ok().or_else(of_then) {
            Some(n) => t.block(n, data.parse().unwrap_or(0)).map(|b| b.name.clone()),
            None => Some(format!("minecraft:{id}")),
        };
        if let Some(name) = name {
            let height = count.clamp(0, left);
            left -= height;
            out.push((name, height));
        }
    }
    if out.is_empty() {
        out = vec![("minecraft:bedrock".into(), 1), ("minecraft:dirt".into(), 2), ("minecraft:grass_block".into(), 1)];
    }
    let biome = biome.and_then(|b| b.split(',').next()).and_then(|b| b.parse::<u8>().ok()).map_or("minecraft:plains".to_string(), |b| t.biome(b).to_string());
    (out, biome)
}

/// The same as 1.13 to 1.15 have it: `{layers: [{block, height}], biome}`. One that nobody changed may say nothing, and has the usual ground.
fn flat_settings(said: &Compound) -> (Vec<(String, i32)>, String) {
    let layer = |l: &Tag| Some((l.get("block")?.as_str()?.to_string(), l.get("height").and_then(Tag::as_i64).unwrap_or(1).clamp(0, 256) as i32));
    let layers = said.get("layers").and_then(Tag::as_list).map_or_else(|| flat_preset("").0, |l| l.iter().filter_map(layer).collect());
    (layers, said.get("biome").and_then(Tag::as_str).unwrap_or("minecraft:plains").to_string())
}

/// The dimensions of a world from before 1.16 or of a console: the usual three, with a flat, large-biomes or amplified overworld
/// when that is what the world was made as.
pub(crate) fn dimensions(generator: &str, options: Option<&Tag>, notes: &mut Notes) -> Compound {
    let mut dims = default_dimensions();
    let c = |fields: Vec<(&str, Tag)>| Compound::from_iter(fields.into_iter().map(|(k, v)| (k.to_string(), v)));
    match generator {
        "flat" => {
            let text = options.and_then(Tag::as_str).unwrap_or("");
            let said = options.and_then(Tag::as_compound);
            let (layers, mut biome) = said.map_or_else(|| flat_preset(text), flat_settings);
            // (What goes by another name today, or is gone.)
            let newest = mctk_mapping::newest_java();
            if newest.is_some_and(|r| !r.biomes.contains(&biome)) {
                biome = mctk_mapping::legacy::legacy().biome(crate::java_old::biome_id(&biome)).unwrap_or("minecraft:plains").to_string();
            }
            // (Its ground starts at y 0, and since 1.18 the world does at -64. The game itself puts air there.)
            let layers: Vec<Tag> = std::iter::once(("minecraft:air".to_string(), 64))
                .chain(layers)
                .map(|(block, height)| (if newest.is_none_or(|r| r.has_block(&block)) { block } else { crate::legacy::renamed_block(&block).unwrap_or("minecraft:stone").to_string() }, height))
                .map(|(block, height)| Tag::Compound(c(vec![("block", s(&block)), ("height", Tag::Int(height))])))
                .collect();
            let settings = c(vec![
                ("biome", s(&biome)),
                ("features", Tag::Byte(0)),
                ("lakes", Tag::Byte(0)),
                ("layers", list(TagType::Compound, layers)),
                ("structure_overrides", list(TagType::String, Vec::new())),
                // (1.18 and 1.18.1 cannot do without.)
                ("structures", Tag::Compound(c(vec![("structures", Tag::Compound(Compound::new()))]))),
            ]);
            dims.insert(
                "minecraft:overworld".into(),
                Tag::Compound(c(vec![
                    ("generator", Tag::Compound(c(vec![("type", s("minecraft:flat")), ("settings", Tag::Compound(settings))]))),
                    ("type", s("minecraft:overworld")),
                ])),
            );
            let structures = said.and_then(|o| o.get("structures")).and_then(Tag::as_compound).is_some_and(|m| !m.is_empty());
            if structures || ["village", "stronghold", "mineshaft"].iter().any(|kind| text.contains(kind)) {
                notes.add("flat world structures (villages, strongholds, ...) are not carried over");
            }
        }
        "largeBiomes" | "amplified" => {
            let settings = if generator == "amplified" { "minecraft:amplified" } else { "minecraft:large_biomes" };
            if let Some(Tag::Compound(o)) = dims.get_mut("minecraft:overworld") {
                if let Some(Tag::Compound(g)) = o.get_mut("generator") {
                    g.insert("settings".into(), s(settings));
                }
            }
        }
        _ => {}
    }
    dims
}

/// The three dimensions every ordinary 26.x world has, as the game writes them for a new world.
fn default_dimensions() -> Compound {
    let c = |fields: Vec<(&str, Tag)>| Compound::from_iter(fields.into_iter().map(|(k, v)| (k.to_string(), v)));
    let dim = |kind: &str, settings: &str, biomes: Compound| {
        Tag::Compound(c(vec![
            (
                "generator",
                Tag::Compound(c(vec![
                    ("settings", s(settings)),
                    ("biome_source", Tag::Compound(biomes)),
                    ("type", s("minecraft:noise")),
                ])),
            ),
            ("type", s(kind)),
        ]))
    };
    let preset = |p: &str| c(vec![("preset", s(p)), ("type", s("minecraft:multi_noise"))]);
    let mut dims = Compound::new();
    dims.insert("minecraft:overworld".into(), dim("minecraft:overworld", "minecraft:overworld", preset("minecraft:overworld")));
    dims.insert("minecraft:the_nether".into(), dim("minecraft:the_nether", "minecraft:nether", preset("minecraft:nether")));
    dims.insert("minecraft:the_end".into(), dim("minecraft:the_end", "minecraft:end", c(vec![("type", s("minecraft:the_end"))])));
    dims
}

fn dimension_dir(dst: &Path, dim: i32) -> std::path::PathBuf {
    let name = match dim {
        -1 => "the_nether",
        1 => "the_end",
        _ => "overworld",
    };
    dst.join("dimensions/minecraft").join(name)
}

/// What converting a console world produced.
#[derive(Debug, Default, Clone)]
pub struct LegacyReport {
    pub chunks: u64,
    pub entities: u64,
    pub notes: Notes,
    pub players: u64,
    pub maps: u64,
}

/// Converts a console save into a 26.x Java world at `dst`.
pub fn console_to_modern(
    save: &ConsoleSave,
    dst: &Path,
    reg: &Registry,
    options: &ConvertOptions,
    progress: &Progress,
) -> Result<LegacyReport, Error> {
    let dv = reg.data_version.ok_or_else(|| Error::Invalid(format!("registry {} has no data version", reg.version)))?;
    if dst.join("level.dat").exists() || dst.join("data").exists() {
        return Err(Error::Invalid(format!("{} already holds a world", dst.display())));
    }
    std::fs::create_dir_all(dst)?;
    let mut report = LegacyReport::default();

    let mut work = Vec::new();
    for (dim, _, _, entry) in save.archive.regions() {
        if entry.data.is_empty() || !options.includes(dim) {
            continue;
        }
        let region = ConsoleRegion::parse(entry.data.clone())?.of_save(save.archive.original_version);
        progress.chunks_total.fetch_add(region.chunks().count(), Ordering::Relaxed);
        work.push((dim, region));
    }
    progress.regions_total.store(work.len(), Ordering::Relaxed);

    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as u32);
    let mut regions: HashMap<(i32, RegionPos), RegionBuilder> = HashMap::new();
    let mut entity_regions: HashMap<(i32, RegionPos), RegionBuilder> = HashMap::new();
    let offset = options.offset;
    for (dim, region) in &work {
        progress.set_dimension(match dim {
            -1 => "minecraft:the_nether",
            1 => "minecraft:the_end",
            _ => "minecraft:overworld",
        });
        // Chunks are converted on all cores, a region at a time.
        let coords: Vec<(usize, usize)> = region.chunks().collect();
        let results: Vec<Option<ChunkResult>> = mctk_par::map(&coords, &|| crate::pipeline::stopped(progress), |&(lx, lz)| {
            Ok::<_, Error>(convert_one(region, lx, lz, *dim, dv, reg, offset, timestamp, progress, (options.tile_entities, options.entities)))
        })?;
        let unreadable = results.iter().filter(|r| r.is_none()).count();
        if unreadable > 0 {
            let what = match dim {
                -1 => "Nether",
                1 => "End",
                _ => "Overworld",
            };
            *report.notes.0.entry(format!("{what} chunks could not be read (storage format not supported) and were left out")).or_default() += unreadable as u64;
        }
        for r in results.into_iter().flatten() {
            let (pos, raw, ents, notes, n) = r;
            report.notes.merge(notes);
            report.chunks += 1;
            report.entities += n;
            let (lx, lz) = pos.local();
            regions.entry((*dim, pos.region())).or_default().set(lx, lz, Some(raw));
            if let Some(e) = ents {
                entity_regions.entry((*dim, pos.region())).or_default().set(lx, lz, Some(e));
            }
        }
    }
    progress.regions_done.store(work.len(), Ordering::Relaxed);
    for ((dim, pos), builder) in &regions {
        let dir = dimension_dir(dst, *dim).join("region");
        std::fs::create_dir_all(&dir)?;
        builder.write(&dir, *pos)?;
    }
    for ((dim, pos), builder) in &entity_regions {
        let dir = dimension_dir(dst, *dim).join("entities");
        std::fs::create_dir_all(&dir)?;
        builder.write(&dir, *pos)?;
    }

    // Level settings, the player and the maps.
    let level_entry = save.archive.get("level.dat").ok_or_else(|| Error::Invalid("save has no level.dat".into()))?;
    let (_, raw) = mctk_nbt::decompress(&level_entry.data)?;
    let legacy = mctk_nbt::from_bytes(&raw, mctk_nbt::Flavor::Java)?;
    let mut level = crate::java_level::LevelData::read_classic(&legacy)?;
    // Console levels keep the seed in `RandomSeed`; the reader looks for the 1.16 place.
    if let Some(seed) = legacy.tag.get("Data").and_then(|d| d.get("RandomSeed")).and_then(Tag::as_i64) {
        level.seed = seed;
    }
    level.time = level.time.max(0);
    level.day_time = level.time;
    if level.last_played > 4_000_000_000_000 {
        level.last_played -= 11_644_473_600_000;
    }
    if let Some(g) = options.game_mode {
        level.game_type = g;
    }
    if let Some(d) = options.difficulty {
        level.difficulty = d as i8;
    }
    level.spawn[0] += offset.0 * 16;
    level.spawn[2] += offset.1 * 16;
    level.embedded_player = None;
    let of_level = |k: &str| legacy.tag.get("Data").and_then(|d| d.get(k));
    level.dimensions = dimensions(of_level("generatorName").and_then(Tag::as_str).unwrap_or(""), of_level("generatorOptions"), &mut report.notes);

    // Every player of the save: the one `level.dat` holds (the host of a single-player world) or else the first
    // player file is the host, and the others follow. Console players have no UUID, and the file name needs one:
    // the host's is fixed, the others count up in the order of the save.
    let uuid_of = |n: i32| [0x6d63_746b_u32 as i32, 0x4c65_6761_u32 as i32, 0x6379_0001_u32 as i32, n];
    let mut found: Vec<Compound> = Vec::new();
    if let Some(p) = legacy.tag.get("Data").and_then(|d| d.get("Player")).and_then(Tag::as_compound) {
        found.push(p.clone());
    }
    for (i, e) in save.archive.entries.iter().filter(|e| mctk_console::is_player_entry(&e.name)).enumerate() {
        let read = mctk_nbt::decompress(&e.data).and_then(|(_, raw)| mctk_nbt::from_bytes(&raw, mctk_nbt::Flavor::Java));
        match read {
            Ok(tag) => found.extend(tag.tag.as_compound().cloned()),
            // The first file is the host when `level.dat` holds none: that one has to read.
            Err(e2) if i == 0 && found.is_empty() => return Err(e2.into()),
            Err(_) => report.notes.add(format!("left out the player file {}: it could not be read", e.name)),
        }
    }
    let mut files = Vec::new();
    for (n, mut p) in found.into_iter().enumerate() {
        let uuid = uuid_of(n as i32 + 1);
        if let Some(Tag::List(pos)) = p.get("Pos").cloned() {
            let mut v: Vec<f64> = pos.iter().filter_map(Tag::as_f64).collect();
            if v.len() == 3 {
                v[0] += (offset.0 * 16) as f64;
                v[2] += (offset.1 * 16) as f64;
                p.insert("Pos".into(), list(TagType::Double, v.into_iter().map(Tag::Double).collect()));
            }
        }
        let converted = player(&p, uuid, &mut report.notes);
        files.push(crate::java_player::PlayerFile { uuid: crate::java_player::uuid_text(uuid), nbt: converted, advancements: None, stats: None });
    }
    if !files.is_empty() {
        let host = uuid_of(1);
        crate::java_player::write_players(dst, &files, true, crate::java_entities::Form::Modern, reg, Some(&host), &mut report.notes)?;
        level.singleplayer_uuid = Some(host);
        report.players = files.len() as u64;
    }
    level.write_modern(dst, dv, &reg.version)?;

    for e in &save.archive.entries {
        let Some(name) = e.name.strip_prefix("data/") else { continue };
        let Some(id) = name.strip_prefix("map_").and_then(|n| n.strip_suffix(".dat")).filter(|i| i.parse::<u64>().is_ok()) else { continue };
        let (_, raw) = mctk_nbt::decompress(&e.data)?;
        let root = mctk_nbt::from_bytes(&raw, mctk_nbt::Flavor::Java)?;
        if let Some(Tag::Compound(d)) = root.tag.get("data") {
            let path = dst.join(format!("data/minecraft/maps/{id}.dat"));
            crate::java_level::write_data_file(&path, map(d), CLASSIC_DV)?;
            report.maps += 1;
        }
    }
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn convert_one(
    region: &ConsoleRegion,
    lx: usize,
    lz: usize,
    dim: i32,
    dv: i32,
    reg: &Registry,
    offset: (i32, i32),
    timestamp: u32,
    progress: &Progress,
    keep: (bool, bool),
) -> Option<(ChunkPos, RawChunk, Option<RawChunk>, Notes, u64)> {
    let raw = region.raw_chunk(lx, lz).ok()??;
    let source = ConsoleChunk::from_nbt(raw.nbt().ok()?).ok()?;
    let mut notes = Notes::default();
    let converted = chunk(&source, dim, dv, reg, &mut notes).ok()?;
    let pos = ChunkPos::new(source.x + offset.0, source.z + offset.1);
    let by = [offset.0 * 16, 0, offset.1 * 16];
    let mut tree = converted.chunk;
    if !keep.0 {
        if let Some(top) = tree.tag.as_compound_mut() {
            top.shift_remove("block_entities");
        }
    }
    if offset != (0, 0) {
        if let Some(top) = tree.tag.as_compound_mut() {
            top.insert("xPos".into(), Tag::Int(pos.x));
            top.insert("zPos".into(), Tag::Int(pos.z));
            // Block entity positions move with the chunk.
            if let Some(Tag::List(l)) = top.get_mut("block_entities") {
                l.iter_mut().filter_map(Tag::as_compound_mut).for_each(|c| crate::depth::shift(c, by));
            }
        }
    }
    let mut entities = if keep.1 { converted.entities } else { Vec::new() };
    entities.iter_mut().filter_map(Tag::as_compound_mut).for_each(|c| crate::depth::shift(c, by));
    let count = entities.len() as u64;
    let entity_chunk = (!entities.is_empty()).then(|| {
        NamedTag {
            name: String::new(),
            tag: Tag::Compound(Compound::from([
                ("DataVersion".to_string(), Tag::Int(dv)),
                ("Position".to_string(), Tag::IntArray(vec![pos.x, pos.z])),
                ("Entities".to_string(), list(TagType::Compound, entities)),
            ])),
        }
    });
    let raw_chunk = RawChunk::encode(&tree, ChunkCompression::Zlib, timestamp).ok()?;
    let raw_entities = match entity_chunk {
        Some(t) => Some(RawChunk::encode(&t, ChunkCompression::Zlib, timestamp).ok()?),
        None => None,
    };
    progress.chunk(pos.x, pos.z);
    Some((pos, raw_chunk, raw_entities, notes, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_become_java_items() {
        let mut notes = Notes::default();
        let sword = Compound::from([
            ("Slot".to_string(), Tag::Byte(3)),
            ("id".to_string(), Tag::Short(276)),
            ("Count".to_string(), Tag::Byte(1)),
            ("Damage".to_string(), Tag::Short(7)),
            (
                "tag".to_string(),
                Tag::Compound(Compound::from([
                    ("ench".to_string(), list(TagType::Compound, vec![Tag::Compound(Compound::from([("id".to_string(), Tag::Short(16)), ("lvl".to_string(), Tag::Short(3))]))])),
                    ("display".to_string(), Tag::Compound(Compound::from([("Name".to_string(), s("Named"))]))),
                ])),
            ),
        ]);
        let out = item(&sword, &mut notes).unwrap();
        assert_eq!(out.get("id"), Some(&s("minecraft:diamond_sword")));
        assert_eq!(out.get("Slot"), Some(&Tag::Byte(3)));
        let tag = out.get("tag").unwrap();
        assert_eq!(tag.get("Damage"), Some(&Tag::Int(7)));
        assert_eq!(tag.get("display").unwrap().get("Name"), Some(&s("{\"text\":\"Named\"}")));
        let ench = tag.get("Enchantments").and_then(Tag::as_list).unwrap();
        assert_eq!(ench.get(0).unwrap().get("id"), Some(&s("minecraft:sharpness")));
        assert!(notes.0.is_empty());
    }

    /// Every item the current console games can hold comes back from them as what it was.
    #[test]
    fn items_come_back_from_the_current_games() {
        let mut other = Vec::new();
        for name in mctk_mapping::newest_java().iter().flat_map(|r| &r.items) {
            let stack = Compound::from([("id".to_string(), s(name)), ("Count".to_string(), Tag::Byte(1))]);
            let mut notes = Notes::default();
            let Some(there) = crate::console_out::in_dialect(true, || crate::console_out::item_to_legacy(&stack, &mut notes)) else { continue };
            let back = item(&there, &mut notes).and_then(|b| b.get("id").and_then(Tag::as_str).map(str::to_string)).unwrap_or_default();
            if back != *name {
                other.push(format!("{} as {back}", name.trim_start_matches("minecraft:")).replace("minecraft:", ""));
            }
        }
        other.sort();
        // (These two are one there, and no dead coral stands.)
        let dead = ["brain", "bubble", "fire", "horn", "tube"].map(|kind| format!("dead_{kind}_coral as dead_{kind}_coral_fan"));
        assert_eq!(other[..5], dead);
        assert_eq!(other[5..], ["shulker_box as purple_shulker_box", "smooth_red_sandstone as cut_red_sandstone", "stone_slab as smooth_stone_slab", "stone_stairs as cobblestone_stairs"]);
    }

    #[test]
    fn banners_and_boxes_come_back_from_the_current_games() {
        let of = |fields: Vec<(&str, Tag)>| fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Compound>();
        let holding = |held: Vec<(&str, Tag)>| Tag::Compound(of(vec![("BlockEntityTag", Tag::Compound(of(held)))]));
        let thing = |id: &str, held: Vec<(&str, Tag)>| of(vec![("id", s(id)), ("Count", Tag::Byte(1)), ("tag", holding(held))]);
        let border = of(vec![("Pattern", s("bo")), ("Color", Tag::Int(14))]);
        let banner = thing("minecraft:white_banner", vec![("Patterns", list(TagType::Compound, vec![Tag::Compound(border)]))]);
        let planks = of(vec![("Slot", Tag::Byte(4)), ("id", s("minecraft:acacia_planks")), ("Count", Tag::Byte(9))]);
        let full = thing("minecraft:red_shulker_box", vec![("Items", list(TagType::Compound, vec![Tag::Compound(planks)]))]);
        let first = |c: &Compound, list: &str, key: &str| -> Option<Tag> { c.get("tag")?.get("BlockEntityTag")?.get(list)?.as_list()?.get(0)?.get(key).cloned() };
        let there = |c: &Compound| crate::console_out::in_dialect(true, || crate::console_out::item_to_legacy(c, &mut Notes::default())).unwrap();
        let (flag, boxed) = (there(&banner), there(&full));
        assert_eq!(first(&flag, "Patterns", "Color"), Some(Tag::Int(1)));
        assert_ne!(first(&boxed, "Items", "id"), Some(s("minecraft:acacia_planks")));
        assert_eq!([item(&flag, &mut Notes::default()), item(&boxed, &mut Notes::default())], [Some(banner), Some(full)]);
        // An older one says its own color a second time.
        let blue = of(vec![("id", s("minecraft:banner")), ("Count", Tag::Byte(1)), ("Damage", Tag::Short(4)), ("tag", holding(vec![("Base", Tag::Int(4))]))]);
        assert_eq!(item(&blue, &mut Notes::default()), Some(of(vec![("id", s("minecraft:blue_banner")), ("Count", Tag::Byte(1))])));
    }

    /// A game itself saves cut red sandstone by this name with a 2.
    #[test]
    fn the_games_own_cut_red_sandstone_is_read() {
        for (damage, now) in [(0, "red_sandstone"), (1, "chiseled_red_sandstone"), (2, "cut_red_sandstone")] {
            for id in ["minecraft:red_sandstone", "179"] {
                assert_eq!(item_of_text(id, damage), Some((format!("minecraft:{now}"), false)), "{id} {damage}");
            }
        }
    }

    /// Saves of the current console games (and the games' own re-saves) hold item ids and mob names as text.
    #[test]
    fn the_current_console_dialect_is_read() {
        let mut notes = Notes::default();
        let stack = |id: &str, damage: i16| {
            Compound::from([
                ("Slot".to_string(), Tag::Byte(0)),
                ("id".to_string(), s(id)),
                ("Count".to_string(), Tag::Byte(1)),
                ("Damage".to_string(), Tag::Short(damage)),
            ])
        };
        let id_of = |c: Option<Compound>| c.and_then(|c| c.get("id").and_then(Tag::as_str).map(str::to_string));
        // a number as text, and the 1.12 name, are the same item
        assert_eq!(id_of(item(&stack("5", 4), &mut notes)).as_deref(), Some("minecraft:acacia_planks"));
        assert_eq!(id_of(item(&stack("minecraft:planks", 4), &mut notes)).as_deref(), Some("minecraft:acacia_planks"));
        assert_eq!(id_of(item(&stack("minecraft:apple", 0), &mut notes)).as_deref(), Some("minecraft:apple"));
        assert_eq!(id_of(item(&stack("minecraft:log2", 0), &mut notes)).as_deref(), Some("minecraft:acacia_log"));
        // what no early table knows: by the name of 1.12, by a number as text, or by a name of the console games' own
        for (id, damage, now) in [
            ("coal", 1, "charcoal"), ("golden_apple", 1, "enchanted_golden_apple"), ("banner", 4, "blue_banner"), ("concrete", 4, "yellow_concrete"),
            ("251", 4, "yellow_concrete"), ("430", 0, "acacia_door"), ("acacia_door", 0, "acacia_door"), ("silver_shulker_box", 0, "light_gray_shulker_box"),
            ("melon", 0, "melon_slice"), ("pumpkin", 0, "pumpkin"), ("pumpkin", 3, "pumpkin"), ("86", 0, "carved_pumpkin"), ("stone_stairs", 0, "cobblestone_stairs"),
            ("bed", 0, "white_bed"), ("spawn_egg", 31, "donkey_spawn_egg"), ("coral", 9, "dead_brain_coral"), ("coral_fan", 3, "fire_coral_fan"),
            ("sea_grass", 0, "seagrass"), ("162", 13, "dark_oak_wood"), ("log2", 12, "acacia_wood"), ("17", 14, "birch_wood"), ("stripped_log_spruce", 0, "stripped_spruce_log"), ("bark_oak", 0, "oak_wood"), ("prismarine_slab", 2, "dark_prismarine_slab"),
            ("fish_bucket", 0, "cod_bucket"), ("puffer_bucket", 0, "pufferfish_bucket"), ("tropical_bucket", 0, "tropical_fish_bucket"), ("spawn_egg", 112, "phantom_spawn_egg"),
            ("turtle_shell_piece", 0, "turtle_scute"), ("nautilus_core", 0, "heart_of_the_sea"), ("birch_button", 4, "birch_button"), ("chest", 2, "chest"),
        ] {
            let id = if id.parse::<i16>().is_ok() { id.to_string() } else { format!("minecraft:{id}") };
            let up = item(&stack(&id, damage), &mut notes).unwrap_or_else(|| panic!("{id} is gone"));
            assert_eq!(up.get("id"), Some(&s(&format!("minecraft:{now}"))), "{id} {damage}");
            assert!(up.get("tag").is_none(), "{id} {damage}: {up:?}");
        }
        for worn in ["minecraft:elytra", "minecraft:diamond_sword", "276", "minecraft:trident"] {
            let up = item(&stack(worn, 100), &mut notes).unwrap();
            assert_eq!(up.get("tag").and_then(|t| t.get("Damage")), Some(&Tag::Int(100)), "{worn}");
        }
        let map = item(&stack("minecraft:filled_map", 100), &mut notes).unwrap();
        assert_eq!(map.get("tag"), Some(&Tag::Compound(Compound::from([("map".to_string(), Tag::Int(100))]))));
        // a current Java name is kept
        assert_eq!(id_of(item(&stack("minecraft:diamond", 0), &mut notes)).as_deref(), Some("minecraft:diamond"));
        // mobs: 1.12 names and a text UUID
        assert_eq!(entity_id("minecraft:zombie_pigman").as_deref(), Some("minecraft:zombified_piglin"));
        assert_eq!(entity_id("minecraft:villager_golem").as_deref(), Some("minecraft:iron_golem"));
        assert_eq!(entity_id("minecraft:xp_orb").as_deref(), Some("minecraft:experience_orb"));
        assert_eq!(entity_id("minecraft:bat").as_deref(), Some("minecraft:bat"));
        let mut mob = Compound::from([
            ("id".to_string(), s("minecraft:zombie_pigman")),
            ("UUID".to_string(), s("00000001000000020000000300000004")),
            ("Health".to_string(), Tag::Float(20.0)),
        ]);
        assert!(entity(&mut mob, &mut notes));
        assert_eq!(mob.get("id"), Some(&s("minecraft:zombified_piglin")));
        assert_eq!(mob.get("UUID"), Some(&Tag::IntArray(vec![1, 2, 3, 4])));
        let mut placeholder = Compound::from([("id".to_string(), s("minecraft:cow")), ("UUID".to_string(), s("ent00000017000012340000567800009abc"))]);
        assert!(entity(&mut placeholder, &mut notes));
        assert!(placeholder.get("UUID").is_none(), "a placeholder is no UUID");
        assert_eq!(block_entity_name("minecraft:noteblock").as_deref(), Some("minecraft:note_block"));
        assert_eq!(block_entity_name("minecraft:chest").as_deref(), Some("minecraft:chest"));
    }

    #[test]
    fn spawners_and_gear_of_the_current_games_are_read() {
        let mut notes = Notes::default();
        let of = |fields: Vec<(&str, Tag)>| fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Compound>();
        let plain = of(vec![("id", s("minecraft:zombie_pigman"))]);
        let choice = of(vec![("Entity", Tag::Compound(plain.clone())), ("Weight", Tag::Int(1))]);
        let mut spawner = of(vec![("id", s("minecraft:mob_spawner")), ("SpawnData", Tag::Compound(plain)), ("SpawnPotentials", list(TagType::Compound, vec![Tag::Compound(choice)]))]);
        assert!(block_entity(&mut spawner, &mut notes));
        let mob = Tag::Compound(of(vec![("entity", Tag::Compound(of(vec![("id", s("minecraft:zombified_piglin"))])))]));
        assert_eq!(spawner.get("SpawnData"), Some(&mob));
        assert_eq!(spawner.get("SpawnPotentials"), Some(&list(TagType::Compound, vec![Tag::Compound(of(vec![("data", mob), ("weight", Tag::Int(1))]))])));
        // As the older games say it, and one of a mob that nobody knows.
        let mut spawns = |name: &str| {
            let mut te = of(vec![("id", s("MobSpawner")), ("EntityId", s(name))]);
            assert!(block_entity(&mut te, &mut notes));
            te.get("SpawnData").and_then(|d| d.get("entity")?.get("id")?.as_str().map(str::to_string))
        };
        assert_eq!([spawns("Skeleton"), spawns("Nobody")], [Some("minecraft:skeleton".to_string()), None]);

        let thing = |id: &str, damage: i16| Tag::Compound(of(vec![("id", s(id)), ("Count", Tag::Byte(1)), ("Damage", Tag::Short(damage))]));
        let none = || Tag::Compound(Compound::new());
        let mut stand = of(vec![
            ("id", s("minecraft:armor_stand")),
            ("HandItems", list(TagType::Compound, vec![thing("5", 4), none()])),
            ("ArmorItems", list(TagType::Compound, vec![none(), none(), none(), thing("minecraft:pumpkin", 0)])),
        ]);
        let mut donkey = of(vec![("id", s("minecraft:donkey")), ("SaddleItem", thing("minecraft:saddle", 0)), ("Items", list(TagType::Compound, vec![thing("minecraft:log2", 0)]))]);
        let mut boat = of(vec![("id", s("minecraft:boat")), ("Type", s("birch"))]);
        assert!(entity(&mut stand, &mut notes) && entity(&mut donkey, &mut notes) && entity(&mut boat, &mut notes));
        let names = |c: &Compound, key: &str| c.get(key).and_then(Tag::as_list).unwrap().iter().map(|t| t.get("id").and_then(Tag::as_str).unwrap_or("").to_string()).collect::<Vec<_>>();
        assert_eq!(names(&stand, "HandItems"), ["minecraft:acacia_planks", ""]);
        assert_eq!(names(&stand, "ArmorItems"), ["", "", "", "minecraft:pumpkin"]);
        assert_eq!(names(&donkey, "Items"), ["minecraft:acacia_log"]);
        assert_eq!((donkey.get("SaddleItem").and_then(|i| i.get("id")), boat.get("Type")), (Some(&s("minecraft:saddle")), Some(&s("birch"))));
        assert!(notes.0.is_empty(), "{notes:?}");
        // Who saved in the Nether is there again.
        assert_eq!(player(&of(vec![("Dimension", Tag::Int(-1))]), [1, 2, 3, 4], &mut notes).get("Dimension"), Some(&s("minecraft:the_nether")));
    }

    #[test]
    fn potions_follow_the_1_8_damage_bits() {
        assert_eq!(potion(8193), ("minecraft:potion", "minecraft:regeneration".into()));
        assert_eq!(potion(16384 + 8193), ("minecraft:splash_potion", "minecraft:regeneration".into()));
        assert_eq!(potion(8194 | 32).1, "minecraft:strong_swiftness");
        assert_eq!(potion(8194 | 64).1, "minecraft:long_swiftness");
        assert_eq!(potion(0).1, "minecraft:water");
    }

    #[test]
    fn entities_get_java_ids_and_fields() {
        let mut notes = Notes::default();
        let mut pig = Compound::from([
            ("id".to_string(), s("Pig")),
            ("Health".to_string(), Tag::Short(7)),
            ("UUIDMost".to_string(), Tag::Long(0x0102030405060708)),
            ("UUIDLeast".to_string(), Tag::Long(0x1112131415161718)),
        ]);
        assert!(entity(&mut pig, &mut notes));
        assert_eq!(pig.get("id"), Some(&s("minecraft:pig")));
        assert_eq!(pig.get("Health"), Some(&Tag::Float(7.0)));
        assert_eq!(pig.get("UUID"), Some(&Tag::IntArray(vec![0x01020304, 0x05060708, 0x11121314, 0x15161718])));
        let mut cart = Compound::from([("id".to_string(), s("Minecart")), ("Type".to_string(), Tag::Int(1))]);
        assert!(entity(&mut cart, &mut notes));
        assert_eq!(cart, Compound::from([("id".to_string(), s("minecraft:chest_minecart"))]));
        let mut unknown = Compound::from([("id".to_string(), s("NoSuchMob"))]);
        assert!(!entity(&mut unknown, &mut notes));
    }

    #[test]
    fn redstone_dust_runs_to_what_it_can_reach() {
        let t = LegacyTables::get();
        let state = |cells: &dyn Fn(i32, i32, i32) -> (u8, u8)| state_at(t, cells, 5, 5, 5);
        let alone = |x: i32, y: i32, z: i32| if (x, y, z) == (5, 5, 5) { (55, 7) } else { (0, 0) };
        let s = state(&alone);
        assert_eq!(s.properties["power"], "7");
        assert!(["north", "east", "south", "west"].iter().all(|f| s.properties[*f] == "side"));
        // One wire beside it: a line, not a corner.
        let line = |x: i32, y: i32, z: i32| if (x, y, z) == (6, 5, 5) { (55, 0) } else { alone(x, y, z) };
        assert_eq!(["north", "east", "south", "west"].map(|f| state(&line).properties[f].clone()), ["none", "side", "none", "side"]);
        // Wire to the east, a lever to the south, a block with wire on top to the west.
        let around = |x: i32, y: i32, z: i32| match (x, y, z) {
            (5, 5, 5) => (55, 0),
            (6, 5, 5) => (55, 0),
            (5, 5, 6) => (69, 0),
            (4, 5, 5) => (1, 0),
            (4, 6, 5) => (55, 0),
            _ => (0, 0),
        };
        let s = state(&around);
        assert_eq!(s.properties["east"], "side");
        assert_eq!(s.properties["south"], "side");
        assert_eq!(s.properties["west"], "up");
        assert_eq!(s.properties["north"], "none");
        // It climbs an upper slab too (whose side is not whole), but no lower one.
        let slab = |data: u8| state(&|x: i32, y: i32, z: i32| if (x, y, z) == (4, 5, 5) { (44, data) } else { around(x, y, z) }).properties["west"].clone();
        assert_eq!([slab(8), slab(0)], ["side", "none"]);
        // A cover over the dust stops it climbing.
        let covered = |x: i32, y: i32, z: i32| if (x, y, z) == (5, 6, 5) { (1, 0) } else { around(x, y, z) };
        assert_eq!(state(&covered).properties["west"], "none");
    }

    #[test]
    fn trades_and_flat_presets_are_read() {
        let mut notes = Notes::default();
        let item = |id: i16, count: i8| Tag::Compound(Compound::from([("id".to_string(), Tag::Short(id)), ("Count".to_string(), Tag::Byte(count)), ("Damage".to_string(), Tag::Short(0))]));
        let recipe = Compound::from([
            ("buy".to_string(), item(297, 3)),
            ("sell".to_string(), item(388, 1)),
            ("uses".to_string(), Tag::Int(2)),
            ("maxUses".to_string(), Tag::Int(7)),
            ("rewardExp".to_string(), Tag::Byte(1)),
        ]);
        let mut villager = Compound::from([
            ("id".to_string(), s("Villager")),
            ("Profession".to_string(), Tag::Int(0)),
            ("Offers".to_string(), Tag::Compound(Compound::from([("Recipes".to_string(), list(TagType::Compound, vec![Tag::Compound(recipe)]))]))),
        ]);
        assert!(entity(&mut villager, &mut notes));
        let trade = villager.get("Offers").unwrap().get("Recipes").and_then(Tag::as_list).unwrap().get(0).unwrap().clone();
        assert_eq!(trade.get("buy").unwrap().get("id"), Some(&s("minecraft:bread")));
        assert_eq!(trade.get("sell").unwrap().get("id"), Some(&s("minecraft:emerald")));
        assert_eq!(trade.get("uses"), Some(&Tag::Int(2)));

        // Bedrock, two dirt, grass, in plains.
        let (layers, biome) = flat_preset("2;7,2*3,2;1;village");
        assert_eq!(layers, vec![("minecraft:bedrock".to_string(), 1), ("minecraft:dirt".to_string(), 2), ("minecraft:grass_block".to_string(), 1)]);
        assert_eq!(biome, "minecraft:plains");
        // The same by names, as 1.8 to 1.12 write it, and as it was before 1.8.
        assert_eq!(flat_preset("3;minecraft:bedrock,2*minecraft:dirt,minecraft:grass;1;village"), (layers.clone(), biome.clone()));
        assert_eq!(flat_preset("2;7,2x3,2;1;"), (layers, biome));
        assert_eq!(flat_preset("3;minecraft:stone:1,3*minecraft:wool:14;2").0, vec![("minecraft:granite".to_string(), 1), ("minecraft:red_wool".to_string(), 3)]);
        // No more than the layers after the version, air alone, and more than the world is high.
        let layers = |text: &str| flat_preset(text).0.into_iter().map(|(block, height)| format!("{height} {}", block.trim_start_matches("minecraft:"))).collect::<Vec<_>>();
        assert_eq!(layers("3;minecraft:bedrock,minecraft:grass"), ["1 bedrock", "1 grass_block"]);
        assert_eq!(layers("2;7,2x3,2"), ["1 bedrock", "2 dirt", "1 grass_block"]);
        assert_eq!(layers("3;minecraft:air"), ["1 air"]);
        assert_eq!(layers("3;minecraft:bedrock,9999*minecraft:stone,-5*minecraft:dirt;1;"), ["1 bedrock", "255 stone", "0 dirt"]);
        let dims = dimensions("flat", Some(&s("2;7,2*3,2;1;village")), &mut notes);
        assert_eq!(dims.get("minecraft:overworld").unwrap().get("generator").unwrap().get("type"), Some(&s("minecraft:flat")));
        assert!(dimensions("default", None, &mut notes).get("minecraft:the_nether").is_some());
        // And in 1.13 to 1.15, with a biome that has another name today.
        let c = |fields: Vec<(&str, Tag)>| Tag::Compound(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        let layer = |block: &str, height: i8| c(vec![("block", s(block)), ("height", Tag::Byte(height))]);
        let options = c(vec![("layers", list(TagType::Compound, vec![layer("minecraft:bedrock", 1), layer("minecraft:no_such_block", 9), layer("minecraft:grass_path", 1)])), ("biome", s("minecraft:mountains"))]);
        let dims = dimensions("flat", Some(&options), &mut notes);
        let settings = dims.get("minecraft:overworld").and_then(|o| o.get("generator")).and_then(|g| g.get("settings")).unwrap();
        let made: Vec<_> = settings.get("layers").and_then(Tag::as_list).unwrap().iter().map(|l| (l.get("block").and_then(Tag::as_str).unwrap(), l.get("height").and_then(Tag::as_i64).unwrap())).collect();
        assert_eq!((settings.get("biome"), made), (Some(&s("minecraft:windswept_hills")), vec![("minecraft:air", 64), ("minecraft:bedrock", 1), ("minecraft:stone", 9), ("minecraft:dirt_path", 1)]));
        // One that nobody changed: it may say nothing, or on a server the empty text of its settings.
        for said in [vec![], vec![("flat_world_options", s(""))]] {
            assert_eq!(flat_settings(c(said).as_compound().unwrap()).0, flat_preset("").0);
        }
        assert_eq!(flat_settings(c(vec![("layers", list(TagType::Compound, Vec::new()))]).as_compound().unwrap()).0, []);
        let dims = dimensions("amplified", None, &mut notes);
        assert_eq!(dims.get("minecraft:overworld").and_then(|o| o.get("generator")).and_then(|g| g.get("settings")), Some(&s("minecraft:amplified")));
    }

    #[test]
    fn a_uuid_is_read_or_left_out() {
        assert_eq!(parse_uuid("01020304-0506-0708-1112-131415161718"), Some(Tag::IntArray(vec![0x01020304, 0x05060708, 0x11121314, 0x15161718])));
        // (32 bytes, but no 32 letters.)
        assert_eq!([parse_uuid(&"\u{e9}".repeat(16)), parse_uuid("Ann")], [None, None]);
    }

    #[test]
    fn stairs_and_doors_use_their_neighbours() {
        let t = LegacyTables::get();
        // Two oak stairs side by side facing east stay straight.
        let cells = |x: i32, y: i32, z: i32| -> (u8, u8) {
            if y == 0 && (0..2).contains(&x) && z == 0 { (53, 0) } else { (0, 0) }
        };
        assert_eq!(state_at(t, &cells, 0, 0, 0).properties["shape"], "straight");
        // A stair turning round a corner: east-facing with a south-facing one in front of it.
        let corner = |x: i32, y: i32, z: i32| -> (u8, u8) {
            match (x, y, z) {
                (0, 0, 0) => (53, 0),
                (1, 0, 0) => (53, 2),
                _ => (0, 0),
            }
        };
        let shape = &state_at(t, &corner, 0, 0, 0).properties["shape"];
        assert!(shape.starts_with("outer_"), "{shape}");
        // The door's hinge lives in its upper half.
        let door = |x: i32, y: i32, z: i32| -> (u8, u8) {
            match (x, y, z) {
                (0, 0, 0) => (64, 0),
                (0, 1, 0) => (64, 9),
                _ => (0, 0),
            }
        };
        assert_eq!(state_at(t, &door, 0, 0, 0).properties["hinge"], "right");
        assert_eq!(state_at(t, &door, 0, 1, 0).properties["half"], "upper");
    }

    /// The states of a few blocks given by their place, all else air.
    fn placed(blocks: &[((i32, i32, i32), (u8, u8))], at: (i32, i32, i32)) -> BlockState {
        let cells = |x: i32, y: i32, z: i32| blocks.iter().find(|(p, _)| *p == (x, y, z)).map_or((0, 0), |(_, b)| *b);
        state_at(LegacyTables::get(), &cells, at.0, at.1, at.2)
    }

    fn sides(st: &BlockState) -> [&str; 4] {
        ["north", "east", "south", "west"].map(|f| st.properties[f].as_str())
    }

    #[test]
    fn a_chests_halves_are_the_games() {
        // (Facing north, the one in the west is the left half: checked in a world the game made.)
        let pair = [((4, 0, 4), (54, 2)), ((5, 0, 4), (54, 2))];
        assert_eq!([4, 5].map(|x| placed(&pair, (x, 0, 4)).properties["type"].clone()), ["left", "right"]);
        let south = [((4, 0, 4), (54, 3)), ((5, 0, 4), (54, 3))];
        assert_eq!([4, 5].map(|x| placed(&south, (x, 0, 4)).properties["type"].clone()), ["right", "left"]);
        // A trapped one and one turned another way stay alone.
        assert_eq!(placed(&[((4, 0, 4), (54, 2)), ((5, 0, 4), (146, 2)), ((3, 0, 4), (54, 3))], (4, 0, 4)).properties["type"], "single");
    }

    #[test]
    fn fences_and_panes_join_what_the_game_lets_them() {
        let c = (5, 5, 5);
        // North a fence, east stone, south a pumpkin, west leaves.
        let around = |id: u8, others: [(u8, u8); 4]| {
            let [n, e, s, w] = others;
            placed(&[(c, (id, 0)), ((5, 5, 4), n), ((6, 5, 5), e), ((5, 5, 6), s), ((4, 5, 5), w)], c)
        };
        assert_eq!(sides(&around(85, [(188, 0), (1, 0), (86, 0), (18, 0)])), ["true", "true", "false", "false"]);
        // Glass, a slab, a nether brick fence, a wall.
        assert_eq!(sides(&around(85, [(20, 0), (44, 0), (113, 0), (139, 0)])), ["true", "false", "false", "false"]);
        assert_eq!(sides(&around(102, [(20, 0), (85, 0), (101, 0), (139, 0)])), ["true", "false", "true", "true"]);
        // A gate is joined at its ends: one that faces south (0) has them in the east and the west.
        assert_eq!(sides(&around(85, [(107, 0), (107, 0), (107, 1), (107, 1)])), ["false", "true", "true", "false"]);
        // Stairs at their back: those in the north that go up to the south (2).
        assert_eq!(sides(&around(85, [(53, 2), (53, 2), (53, 3), (53, 0)])), ["true", "false", "true", "true"]);
    }

    #[test]
    fn walls_are_low_or_tall_and_have_their_posts() {
        let row = |above: (u8, u8)| [((5, 5, 4), (139, 0)), ((5, 5, 5), (139, 0)), ((5, 5, 6), (139, 0)), ((5, 6, 5), above)];
        let mid = |above: (u8, u8)| placed(&row(above), (5, 5, 5));
        let bare = mid((0, 0));
        assert_eq!((sides(&bare), bare.properties["up"].as_str()), (["low", "none", "low", "none"], "false"));
        // Under stone it is as high as its block, under a torch it has a post.
        let covered = mid((1, 0));
        assert_eq!((sides(&covered), covered.properties["up"].as_str()), (["tall", "none", "tall", "none"], "false"));
        assert_eq!(mid((50, 5)).properties["up"], "true");
        // At its end, and alone.
        let end = placed(&row((0, 0)), (5, 5, 4));
        assert_eq!((sides(&end), end.properties["up"].as_str()), (["none", "none", "low", "none"], "true"));
        assert_eq!(placed(&[((5, 5, 5), (139, 0))], (5, 5, 5)).properties["up"], "true");
        // A gate between walls sits lower.
        assert_eq!(placed(&[((5, 5, 5), (107, 0)), ((6, 5, 5), (139, 0))], (5, 5, 5)).properties["in_wall"], "true");
    }

    #[test]
    fn leaves_know_how_far_their_log_is() {
        let mut ids = vec![0u8; 16 * 256];
        let at = |x: usize, y: usize, z: usize| (y * 16 + z) * 16 + x;
        ids[at(5, 3, 5)] = 17;
        (6..12).for_each(|x| ids[at(x, 3, 5)] = 18);
        // Leaves with no log in this chunk: at its edge, and in the middle of it.
        ids[at(0, 8, 8)] = 18;
        ids[at(1, 8, 8)] = 18;
        ids[at(8, 8, 8)] = 161;
        let far = leaf_distances(&ids, 16);
        assert_eq!((6..12).map(|x| far[at(x, 3, 5)]).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
        assert_eq!([far[at(0, 8, 8)], far[at(1, 8, 8)], far[at(8, 8, 8)]], [6, 6, 7]);
    }

    #[test]
    fn tiles_say_what_their_block_is() {
        let te = |fields: Vec<(&str, Tag)>| fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Compound>();
        let says = |id: u8, data: u8, tile: Option<Compound>| {
            let base = LegacyTables::get().block(id, data).cloned().unwrap();
            as_its_tile_says(id, data, base, tile.as_ref()).to_string()
        };
        assert_eq!(says(144, 4, Some(te(vec![("SkullType", Tag::Byte(5)), ("Rot", Tag::Byte(3))]))), "minecraft:dragon_wall_head[facing=west]");
        assert_eq!(says(144, 1, Some(te(vec![("SkullType", Tag::Byte(4)), ("Rot", Tag::Byte(3))]))), "minecraft:creeper_head[rotation=3]");
        // What is in a pot, by name, by number, by its data alone, and nothing.
        assert_eq!(says(140, 0, Some(te(vec![("Item", s("minecraft:red_flower")), ("Data", Tag::Int(1))]))), "minecraft:potted_blue_orchid");
        assert_eq!(says(140, 0, Some(te(vec![("Item", Tag::Int(81)), ("Data", Tag::Int(0))]))), "minecraft:potted_cactus");
        assert_eq!([says(140, 2, None), says(140, 0, None)], ["minecraft:potted_dandelion", "minecraft:flower_pot"]);
        assert_eq!(says(140, 0, Some(te(vec![("Item", s("minecraft:air")), ("Data", Tag::Int(0))]))), "minecraft:flower_pot");
        assert_eq!(says(177, 2, Some(te(vec![("Base", Tag::Int(1))]))), "minecraft:red_wall_banner[facing=north]");
        assert!(says(25, 0, Some(te(vec![("note", Tag::Byte(7))]))).contains("note=7"));
    }

    #[test]
    fn a_rider_of_then_sits_on_its_mount() {
        let mob = |id: &str| Compound::from([("id".to_string(), s(id))]);
        let mut spider = mob("Spider");
        spider.insert("Riding".into(), Tag::Compound(mob("Boat")));
        let mut rider = mob("Skeleton");
        rider.insert("Riding".into(), Tag::Compound(spider));
        let mut boat = mount_first(rider);
        assert!(entity(&mut boat, &mut Notes::default()));
        let on = |t: &Tag| t.get("Passengers").and_then(Tag::as_list).and_then(|l| l.get(0)).cloned().unwrap();
        let spider = on(&Tag::Compound(boat.clone()));
        assert_eq!([boat.get("id"), spider.get("id"), on(&spider).get("id")], [Some(&s("minecraft:boat")), Some(&s("minecraft:spider")), Some(&s("minecraft:skeleton"))]);
        // (Its mount is one that nobody knows: it sits on what is below that.)
        let mut cart = mob("SomeMod.Cart");
        cart.insert("Riding".into(), Tag::Compound(mob("Pig")));
        let mut rider = mob("Villager");
        rider.insert("Riding".into(), Tag::Compound(cart));
        let mut pig = mount_first(rider);
        assert!(entity(&mut pig, &mut Notes::default()));
        assert_eq!([pig.get("id"), on(&Tag::Compound(pig.clone())).get("id")], [Some(&s("minecraft:pig")), Some(&s("minecraft:villager"))]);
    }

    #[test]
    fn frames_name_the_block_they_are_in() {
        let frame = |fields: [(&str, Tag); 3]| {
            let mut e = Compound::from([("id".to_string(), s("ItemFrame")), ("TileY".to_string(), Tag::Int(60))]);
            e.extend(fields.map(|(k, v)| (k.to_string(), v)));
            assert!(entity(&mut e, &mut Notes::default()));
            ["TileX", "TileZ", "Facing"].map(|k| num(&e, k).unwrap())
        };
        // The older games: on the block at 10, on its east side. The newer: in the block at 11.
        assert_eq!(frame([("TileX", Tag::Int(10)), ("TileZ", Tag::Int(4)), ("Direction", Tag::Byte(3))]), [11, 4, 5]);
        assert_eq!(frame([("TileX", Tag::Int(11)), ("TileZ", Tag::Int(4)), ("Facing", Tag::Byte(3))]), [11, 4, 5]);
    }

    #[test]
    fn a_chunks_edges_are_left_to_the_game_where_shapes_run_over_them() {
        let mut ids = vec![0u8; 16 * 256];
        assert!(sides_to_fix(&ids).is_none());
        ids[5 * 16 + 5] = 85;
        assert!(sides_to_fix(&ids).is_none());
        // West, and the south-east corner.
        ids[5 * 16] = 85;
        ids[15 * 16 + 15] = 54;
        assert_eq!(sides_to_fix(&ids).unwrap().get("Sides"), Some(&Tag::Byte(64 | 8)));
    }
}
