//! Java 1.8 to 1.12 as a target: numeric block ids, `Blocks` and `Data` arrays, short entity and
//! block entity names, numeric item ids with a damage value, plain-text names and numeric enchantment
//! ids. Everything arrives here in the 1.20 "classic" form and is taken back through what the game's
//! own data fixers once did the other way (the tables are in `mctk-mapping`).
//!
//! Data that has no older equivalent (attributes with newer names, components, potions before 1.9,
//! flower pot contents, ...) is left out and counted in the notes.

use std::collections::HashMap;

use mctk_java::{BlockState, BlockStorage, Chunk};
use mctk_mapping::legacy::legacy;
use mctk_nbt::{Compound, List, NamedTag, Tag, TagType};

use crate::java_items::Notes;
use crate::java_old::biome_id;

/// The `DataVersion` of 1.12.2: this and anything older is written with numeric ids.
pub const LAST_NUMERIC: i32 = 1343;

pub fn is_numeric(data_version: i32) -> bool {
    data_version <= LAST_NUMERIC
}

/// 8 for 1.8, 9 for 1.9, and so on to 12.
pub fn era(data_version: i32) -> u8 {
    match data_version {
        ..=0 => 8,
        1..=184 => 9,
        185..=512 => 10,
        513..=922 => 11,
        _ => 12,
    }
}

fn max_item(era: u8) -> u16 {
    match era {
        8 => 431,
        9 | 10 => 448,
        11 => 452,
        _ => 453,
    }
}

/// The highest block id each era has.
fn max_block(era: u8) -> u16 {
    match era {
        8 => 197,
        9 => 212,
        10 => 217,
        11 => 234,
        _ => 252,
    }
}

/// Whether an era has the item with this number. (The structure block, 255, and the end crystal, 426, came with 1.9.)
fn has_item(id: u16, era: u8) -> bool {
    match id {
        255 | 426 => era >= 9,
        0..=254 => id <= max_block(era),
        2256..=2267 => true,
        _ => id <= max_item(era),
    }
}

/// The highest status effect id each era has.
fn max_effect(era: u8) -> i64 {
    match era {
        8 => 23,
        9 => 25,
        _ => 27,
    }
}

fn list(ty: TagType, tags: Vec<Tag>) -> Tag {
    Tag::List(List::from_tags(ty, tags).expect("uniform"))
}

fn num(c: &Compound, k: &str) -> Option<i64> {
    c.get(k).and_then(Tag::as_i64)
}

/// The text of a JSON text component, without its formatting.
pub fn plain_text(t: &Tag) -> String {
    fn walk(v: &serde_json::Value, out: &mut String) {
        match v {
            serde_json::Value::String(s) => out.push_str(s),
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            serde_json::Value::Object(o) => {
                if let Some(serde_json::Value::String(s)) = o.get("text") {
                    out.push_str(s);
                }
                if let Some(e) = o.get("extra") {
                    walk(e, out);
                }
            }
            // (A bare number is a text too.)
            serde_json::Value::Number(_) | serde_json::Value::Bool(_) => out.push_str(&v.to_string()),
            serde_json::Value::Null => {}
        }
    }
    let Some(s) = t.as_str() else { return String::new() };
    match serde_json::from_str::<serde_json::Value>(s) {
        Ok(v) => {
            let mut out = String::new();
            walk(&v, &mut out);
            out
        }
        Err(_) => s.to_string(),
    }
}

/// What an item is called and the lines below it as plain text: versions before 1.13 and the console games have no other.
pub(crate) fn plain_display(display: &mut Compound) {
    if let Some(name) = display.get("Name").cloned() {
        match crate::text_codec::own_words(&name) {
            // (1.11 and 1.12 have those of the explorer maps under another key.)
            Some(key) => {
                display.shift_remove("Name");
                if matches!(key.as_str(), "filled_map.mansion" | "filled_map.monument") {
                    display.insert("LocName".into(), Tag::String(key));
                }
            }
            None => drop(display.insert("Name".into(), Tag::String(plain_text(&name)))),
        }
    }
    if let Some(Tag::List(lore)) = display.get("Lore") {
        let plain = lore.iter().map(|l| Tag::String(plain_text(l))).collect();
        display.insert("Lore".into(), list(TagType::String, plain));
    }
}

/// What a block entity is called, in the same way.
pub(crate) fn plain_name(be: &mut Compound) {
    let Some(name) = be.get("CustomName").cloned() else { return };
    match crate::text_codec::own_words(&name) {
        Some(_) => drop(be.shift_remove("CustomName")),
        None => drop(be.insert("CustomName".into(), Tag::String(plain_text(&name)))),
    }
}

/// The numbers that the block of a rule for adventure mode had before 1.13, its own first. None for a tag, and for a block that came later or is of a
/// mod.
pub(crate) fn numbers_then(rule: &str) -> Vec<u16> {
    let (name, more) = rule.split_at(rule.find(['[', '{']).unwrap_or(rule.len()));
    let name = if name.contains([':', '#']) { name.trim().to_string() } else { format!("minecraft:{}", name.trim()) };
    if !name.starts_with("minecraft:") {
        return Vec::new();
    }
    let mut block = BlockState::new(crate::legacy::renamed_block(&name).unwrap_or(&name));
    let states = more.strip_prefix('[').and_then(|m| m.split_once(']')).map_or("", |(states, _)| states);
    block.properties.extend(states.split(',').filter_map(|s| s.split_once('=')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())));
    special_numeric(&block).map_or_else(|| legacy().numbers(&base_state(&block)), |(id, _)| vec![id])
}

/// Whether a version from before 1.13 has a block that was called so. (Some have a name that is another block's today. That one is there for it.)
pub(crate) fn had_block(name: &str, data_version: Option<i32>) -> bool {
    let era = data_version.filter(|v| is_numeric(*v)).map(era);
    era.is_some_and(|era| legacy().block_number(name).is_some_and(|n| has_item(n, era)))
}

/// What an item breaks and stands on in adventure mode by the names of before 1.13, each once. They say no state, and most stand for several blocks.
pub(crate) fn rules_then(tag: &mut Compound) {
    for key in ["CanDestroy", "CanPlaceOn"] {
        let Some(Tag::List(rules)) = tag.get_mut(key) else { continue };
        let mut then: Vec<Tag> = Vec::new();
        for rule in rules.iter() {
            let numbers = rule.as_str().map(numbers_then).unwrap_or_default();
            let names: Vec<Tag> = numbers.into_iter().filter_map(|n| legacy().block_name(n)).map(|n| Tag::String(n.into())).collect();
            if !names.iter().any(|n| then.contains(n)) {
                then.push(names.into_iter().next().unwrap_or_else(|| rule.clone()));
            }
        }
        *rules = List::from_tags(rules.element_type(), then).expect("uniform");
    }
}

// ---- items -----------------------------------------------------------------------------------

/// (name, numeric id, first era that has it)
const ENCHANTMENTS: &[(&str, i16, u8)] = &[
    ("protection", 0, 8), ("fire_protection", 1, 8), ("feather_falling", 2, 8), ("blast_protection", 3, 8),
    ("projectile_protection", 4, 8), ("respiration", 5, 8), ("aqua_affinity", 6, 8), ("thorns", 7, 8),
    ("depth_strider", 8, 8), ("frost_walker", 9, 9), ("binding_curse", 10, 11), ("sharpness", 16, 8),
    ("smite", 17, 8), ("bane_of_arthropods", 18, 8), ("knockback", 19, 8), ("fire_aspect", 20, 8),
    ("looting", 21, 8), ("sweeping", 22, 11), ("efficiency", 32, 8), ("silk_touch", 33, 8),
    ("unbreaking", 34, 8), ("fortune", 35, 8), ("power", 48, 8), ("punch", 49, 8), ("flame", 50, 8),
    ("infinity", 51, 8), ("luck_of_the_sea", 61, 8), ("lure", 62, 8), ("mending", 70, 9),
    ("vanishing_curse", 71, 11),
];

fn enchantments(t: &Tag, era: u8, notes: &mut Notes) -> Tag {
    let mut out = Vec::new();
    if let Some(l) = t.as_list() {
        for e in l.iter().filter_map(Tag::as_compound) {
            let name = e.get("id").and_then(Tag::as_str).unwrap_or("").trim_start_matches("minecraft:");
            match ENCHANTMENTS.iter().find(|(n, _, first)| *n == name && *first <= era) {
                Some((_, id, _)) => out.push(Tag::Compound(Compound::from([
                    ("id".to_string(), Tag::Short(*id)),
                    ("lvl".to_string(), Tag::Short(num(e, "lvl").unwrap_or(1) as i16)),
                ]))),
                None => notes.add(format!("enchantment {name} does not exist before 1.{era}")),
            }
        }
    }
    list(TagType::Compound, out)
}
/// The id an old item is saved with: numeric in 1.8, a name from 1.9.
fn item_id(numeric: u16, era: u8) -> Tag {
    if era == 8 {
        Tag::Short(numeric as i16)
    } else {
        Tag::String(legacy().block_name(numeric).unwrap_or("minecraft:air").to_string())
    }
}

/// An item stack in the classic form as the older one. `false` when the version has no such item.
pub fn item(it: &mut Compound, era: u8, notes: &mut Notes) -> bool {
    let name = it.get("id").and_then(Tag::as_str).unwrap_or("minecraft:air").to_string();
    if name == "minecraft:air" {
        return false;
    }
    let potion = it.get("tag").and_then(|t| t.get("Potion")).and_then(Tag::as_str).unwrap_or("minecraft:water");
    let egg = name.strip_suffix("_spawn_egg").filter(|mob| era >= 9 && (folded(mob, era).is_some() || name_then(mob, era).is_some()));
    let number = match name.as_str() {
        // (Beds have colours since 1.12, by the dye's number counted from white. Before, all are red, whatever it says.)
        "minecraft:red_bed" if era < 12 => Some((355, 0)),
        bed if bed.ends_with("_bed") => colour_of(bed).map(|c| (355, 15 - c as u16)),
        // (Since 1.9 an egg says beside it which mob it is for, by name.)
        _ if egg.is_some() => Some((383, 0)),
        // (In 1.8 a potion is what its damage says.)
        "minecraft:potion" | "minecraft:splash_potion" if era == 8 => Some((373, crate::console_out::potion_damage(potion, name == "minecraft:splash_potion") as u16)),
        _ => legacy().item_number(&name),
    };
    let Some((nid, variant)) = number else {
        notes.add(format!("item {name} does not exist before 1.13"));
        return false;
    };
    if !has_item(nid, era) {
        notes.add(format!("item {name} does not exist before 1.{era}"));
        return false;
    }
    it.insert("id".into(), item_id(nid, era));
    let mut damage = variant as i64;
    if let Some(Tag::Compound(tag)) = it.get_mut("tag") {
        if let Some(d) = tag.shift_remove("Damage").and_then(|d| d.as_i64()) {
            if damage == 0 {
                damage = d;
            }
        }
        for (from, to) in [("Enchantments", "ench"), ("StoredEnchantments", "StoredEnchantments")] {
            if let Some(e) = tag.shift_remove(from) {
                let converted = enchantments(&e, era, notes);
                tag.insert(to.into(), converted);
            }
        }
        if let Some(Tag::Compound(display)) = tag.get_mut("display") {
            plain_display(display);
            if display.is_empty() {
                tag.shift_remove("display");
            }
        }
        rules_then(tag);
        if era == 8 {
            tag.shift_remove("Potion");
        }
        tag.shift_remove("CustomPotionEffects");
        tag.shift_remove("custom_potion_effects");
        // (A map's number is its damage until 1.12.)
        if let Some(n) = tag.shift_remove("map").and_then(|n| n.as_i64()) {
            damage = n;
        }
        // What an armor stand is like. (An egg's mob is dealt with below.)
        if nid == 416
            && let Some(Tag::Compound(stand)) = tag.get_mut("EntityTag")
        {
            stand.entry("id".into()).or_insert_with(|| Tag::String(name.clone()));
            // (In 1.8 the rider says what it sits on, and there is none beside an item.)
            if era == 8 {
                stand.shift_remove("Passengers");
            }
            entity(stand, era, notes);
        }
        // What a shulker box holds, and a banner's patterns. (And what else is said of the block, which commands do.)
        if let Some(Tag::Compound(held)) = tag.get_mut("BlockEntityTag") {
            items_in(held, "Items", era, notes);
            items_in(held, "RecordItem", era, notes);
            plain_name(held);
            spawner_then(held, era, notes);
            // (Their colours are counted from black until 1.12. What color a shield has is said here only.)
            if nid == 425 || nid == 442 {
                let base = if nid == 425 { i32::from(variant) } else { 15 - num(held, "Base").unwrap_or(0) as i32 };
                held.insert("Base".into(), Tag::Int(base));
                old_pattern_colours(held);
            }
        }
    }
    if let Some(own) = egg
        && let Some(tag) = it.entry("tag".into()).or_insert_with(|| Tag::Compound(Compound::new())).as_compound_mut()
    {
        // (What it says about its mob stays. One that names none is for its own.)
        let own = Compound::from([("id".to_string(), Tag::String(own.to_string()))]);
        let mut mob = own.clone();
        if let Some(Tag::Compound(said)) = tag.shift_remove("EntityTag") {
            mob.extend(said);
        }
        if !entity(&mut mob, era, notes) {
            mob = own;
            entity(&mut mob, era, notes);
        }
        tag.insert("EntityTag".into(), Tag::Compound(mob));
    }
    // (With an empty one it would not stack with others.)
    if it.get("tag").and_then(Tag::as_compound).is_some_and(Compound::is_empty) {
        it.shift_remove("tag");
    }
    it.insert("Damage".into(), Tag::Short(damage as i16));
    true
}

fn items_in(c: &mut Compound, key: &str, era: u8, notes: &mut Notes) {
    match c.get_mut(key) {
        Some(Tag::List(l)) => {
            let kept: Vec<Tag> = l
                .iter()
                .filter_map(|t| {
                    let mut it = t.as_compound()?.clone();
                    item(&mut it, era, notes).then(|| Tag::Compound(it))
                })
                .collect();
            *l = List::from_tags(TagType::Compound, kept).expect("compounds");
        }
        Some(Tag::Compound(it)) => {
            if !item(it, era, notes) {
                c.shift_remove(key);
            }
        }
        _ => {}
    }
}

// ---- entities --------------------------------------------------------------------------------

/// The id an entity has in this era: a short name before 1.11, a lower-case id from it.
fn entity_id(old: &str, era: u8) -> String {
    if era < 11 {
        return old.to_string();
    }
    const SPECIAL: [(&str, &str); 22] = [
        ("XPOrb", "xp_orb"), ("EnderCrystal", "ender_crystal"), ("ThrownEnderpearl", "ender_pearl"),
        ("EyeOfEnderSignal", "eye_of_ender_signal"), ("ThrownPotion", "potion"),
        ("ThrownExpBottle", "xp_bottle"), ("FireworksRocketEntity", "fireworks_rocket"),
        ("PrimedTnt", "tnt"), ("FallingSand", "falling_block"), ("MinecartRideable", "minecart"),
        ("MinecartChest", "chest_minecart"), ("MinecartFurnace", "furnace_minecart"),
        ("MinecartTNT", "tnt_minecart"), ("MinecartHopper", "hopper_minecart"),
        ("MinecartSpawner", "spawner_minecart"), ("MinecartCommandBlock", "commandblock_minecart"),
        ("LavaSlime", "magma_cube"), ("PigZombie", "zombie_pigman"), ("MushroomCow", "mooshroom"),
        ("SnowMan", "snowman"), ("Ozelot", "ocelot"), ("WitherBoss", "wither"),
    ];
    if let Some((_, id)) = SPECIAL.iter().find(|(o, _)| *o == old) {
        return format!("minecraft:{id}");
    }
    let id = match old {
        "VillagerGolem" => "villager_golem".to_string(),
        "ThrownEgg" => "egg".to_string(),
        "EntityHorse" => "horse".to_string(),
        other => {
            let mut s = String::new();
            for (i, c) in other.chars().enumerate() {
                if c.is_uppercase() && i > 0 {
                    s.push('_');
                }
                s.extend(c.to_lowercase());
            }
            s
        }
    };
    format!("minecraft:{id}")
}

/// Mobs of 1.11 and 1.12: today's name, the one it had then, and the era it came with.
const LATER_MOBS: [(&str, &str, u8); 6] = [
    ("minecraft:evoker", "evocation_illager", 11),
    ("minecraft:vindicator", "vindication_illager", 11),
    ("minecraft:vex", "vex", 11),
    ("minecraft:llama", "llama", 11),
    ("minecraft:illusioner", "illusion_illager", 12),
    ("minecraft:parrot", "parrot", 12),
];

/// What a mob was called until 1.10, or in 1.11 and 1.12 when it came with those. (`entity_id` makes the era's id of it.)
fn name_then(id: &str, era: u8) -> Option<&'static str> {
    let later = || LATER_MOBS.iter().find(|(now, _, first)| *now == id && era >= *first).map(|(_, then, _)| *then);
    legacy().old_entity_name(id).or_else(later)
}

/// Horses, undead and the like that the older versions kept as one entity with a type.
fn folded(id: &str, era: u8) -> Option<(&'static str, &'static str, i64)> {
    if era >= 11 {
        return None;
    }
    Some(match id {
        "minecraft:donkey" => ("EntityHorse", "Type", 1),
        "minecraft:mule" => ("EntityHorse", "Type", 2),
        "minecraft:zombie_horse" => ("EntityHorse", "Type", 3),
        "minecraft:skeleton_horse" => ("EntityHorse", "Type", 4),
        "minecraft:wither_skeleton" => ("Skeleton", "SkeletonType", 1),
        "minecraft:stray" => ("Skeleton", "SkeletonType", 2),
        "minecraft:husk" => ("Zombie", "ZombieType", 6),
        "minecraft:zombie_villager" => ("Zombie", "ZombieType", 1),
        "minecraft:elder_guardian" => ("Guardian", "Elder", 1),
        _ => return None,
    })
}

fn uuid_parts(c: &mut Compound) {
    if let Some(Tag::IntArray(u)) = c.shift_remove("UUID") {
        if u.len() == 4 {
            let most = ((u[0] as i64) << 32) | (u[1] as u32 as i64);
            let least = ((u[2] as i64) << 32) | (u[3] as u32 as i64);
            c.insert("UUIDMost".into(), Tag::Long(most));
            c.insert("UUIDLeast".into(), Tag::Long(least));
        }
    }
}

const PAINTINGS: [(&str, &str); 4] = [
    ("skull_and_roses", "SkullAndRoses"),
    ("burning_skull", "BurningSkull"),
    ("donkey_kong", "DonkeyKong"),
    ("pigscene", "Pigscene"),
];

/// The number and data of a block that something holds or is made of.
fn block_then(block: &Tag) -> Option<(u16, u8)> {
    let state = BlockState::from_palette_entry(block)?;
    special_numeric(&state).or_else(|| legacy().numeric_state(&base_state(&state)))
}

/// A villager's job as the two numbers it was until 1.13. Gives the first.
pub(crate) fn job_in_numbers(e: &mut Compound, nitwits: bool) -> Option<i32> {
    let Some(Tag::Compound(v)) = e.shift_remove("VillagerData") else { return None };
    let job = v.get("profession").and_then(Tag::as_str).unwrap_or("").trim_start_matches("minecraft:");
    let (_, profession, career) = crate::legacy::JOBS.iter().find(|(name, p, _)| *name == job && (*p < 5 || nitwits)).copied().unwrap_or(("", 0, 0));
    e.insert("Profession".into(), Tag::Int(profession));
    // (One without a job gets one from the game with its first trade.)
    if career > 0 {
        e.insert("Career".into(), Tag::Int(career));
        e.insert("CareerLevel".into(), Tag::Int(num(&v, "level").unwrap_or(1) as i32));
    }
    Some(profession)
}

/// Converts an entity in the classic form (already checked against the target's entity list) to the
/// form of this era. `false` when it cannot be carried over.
pub fn entity(e: &mut Compound, era: u8, notes: &mut Notes) -> bool {
    let id = e.get("id").and_then(Tag::as_str).unwrap_or("").to_string();
    let leg = legacy();
    let (old, fold) = match folded(&id, era) {
        Some((old, key, v)) => (old.to_string(), Some((key, v))),
        None => match id.as_str() {
            "minecraft:boat" | "minecraft:oak_boat" | "minecraft:spruce_boat" | "minecraft:birch_boat" | "minecraft:jungle_boat" | "minecraft:acacia_boat" | "minecraft:dark_oak_boat" => ("Boat".to_string(), None),
            _ => match name_then(&id, era) {
                Some(o) => (o.to_string(), None),
                None => {
                    notes.add(format!("entity {id} does not exist before 1.13"));
                    return false;
                }
            },
        },
    };
    e.insert("id".into(), Tag::String(entity_id(&old, era)));
    if let Some((wood, _)) = crate::java_entities::boat_of(&id)
        && era > 8
    {
        e.insert("Type".into(), Tag::String(wood.to_string()));
    }
    if let Some((key, v)) = fold {
        match key {
            "Elder" => e.insert("Elder".into(), Tag::Byte(1)),
            // (Strays and husks came with 1.10. Until then a zombie is a villager or it is none.)
            "ZombieType" if era < 10 && v == 1 => e.insert("IsVillager".into(), Tag::Byte(1)),
            "ZombieType" if era < 10 => None,
            "SkeletonType" if era < 10 && v == 2 => None,
            _ => e.insert(key.into(), Tag::Int(v as i32)),
        };
    }
    uuid_parts(e);
    if let Some(n) = e.get("CustomName").map(plain_text) {
        e.insert("CustomName".into(), Tag::String(n));
    }
    // Hit points are a short in 1.8.
    if era == 8 {
        if let Some(h) = e.get("Health").and_then(Tag::as_f64) {
            e.insert("Health".into(), Tag::Short(h as i16));
        }
    }
    if let Some(Tag::List(effects)) = e.get("ActiveEffects") {
        let kept: Vec<Tag> = effects
            .iter()
            .filter(|t| t.as_compound().and_then(|c| num(c, "Id")).is_some_and(|i| i <= max_effect(era)))
            .cloned()
            .collect();
        e.insert("ActiveEffects".into(), list(TagType::Compound, kept));
    }
    // Equipment: 1.8 keeps one list of five (hand, boots, leggings, chestplate, helmet).
    for key in ["HandItems", "ArmorItems"] {
        if let Some(Tag::List(l)) = e.get_mut(key) {
            let kept: Vec<Tag> = l
                .iter()
                .map(|t| {
                    let mut it = t.as_compound().cloned().unwrap_or_default();
                    if !it.is_empty() && !item(&mut it, era, notes) {
                        it.clear();
                    }
                    Tag::Compound(it)
                })
                .collect();
            *l = List::from_tags(TagType::Compound, kept).expect("compounds");
        }
    }
    if era == 8 {
        let hand = match e.shift_remove("HandItems") {
            Some(Tag::List(l)) => l.iter().next().cloned(),
            _ => None,
        };
        let armor: Vec<Tag> = match e.shift_remove("ArmorItems") {
            Some(Tag::List(l)) => l.iter().cloned().collect(),
            _ => Vec::new(),
        };
        if hand.is_some() || !armor.is_empty() {
            let mut all = vec![hand.unwrap_or_else(|| Tag::Compound(Compound::new()))];
            all.extend(armor);
            while all.len() < 5 {
                all.push(Tag::Compound(Compound::new()));
            }
            e.insert("Equipment".into(), list(TagType::Compound, all));
        }
        e.shift_remove("HandDropChances");
        e.shift_remove("ArmorDropChances");
    }
    for key in ["Item", "SaddleItem", "ArmorItem", "DecorItem"] {
        items_in(e, key, era, notes);
    }
    // A dropped item whose item does not exist here is nothing.
    if matches!(id.as_str(), "minecraft:item") && !e.contains_key("Item") {
        return false;
    }
    for key in ["Items", "Inventory"] {
        items_in(e, key, era, notes);
    }
    if let Some(Tag::Compound(offers)) = e.get_mut("Offers") {
        if let Some(Tag::List(recipes)) = offers.get_mut("Recipes") {
            for r in recipes.iter_mut().filter_map(Tag::as_compound_mut) {
                for k in ["buy", "buyB", "sell"] {
                    items_in(r, k, era, notes);
                }
            }
        }
    }
    // Villagers: a profession number rather than villager data.
    if let Some(p) = job_in_numbers(e, era >= 11) {
        // (What a zombie was before is said beside it in 1.9, and with its kind in 1.10.)
        if fold == Some(("ZombieType", 1)) {
            match era {
                9 => drop(e.insert("VillagerProfession".into(), Tag::Int(p))),
                10 => drop(e.insert("ZombieType".into(), Tag::Int(p + 1))),
                _ => {}
            }
        }
    }
    match id.as_str() {
        "minecraft:painting" => {
            if let Some(v) = e.shift_remove("variant").or_else(|| e.shift_remove("Motive")) {
                let bare = v.as_str().unwrap_or("kebab").trim_start_matches("minecraft:").to_string();
                let name = PAINTINGS.iter().find(|(k, _)| *k == bare).map(|(_, n)| (*n).to_string()).unwrap_or_else(|| {
                    let mut c = bare.chars();
                    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
                });
                e.insert("Motive".into(), Tag::String(name));
            }
            if let Some(f) = e.get("facing").cloned() {
                e.insert("Facing".into(), f);
            }
        }
        "minecraft:item_frame" | "minecraft:glow_item_frame" => {
            // (Until 1.12 a frame hangs on a wall, and its sides count from the south.)
            let Some(f @ 2..=5) = num(e, "Facing").or_else(|| num(e, "facing")) else {
                notes.add("item frames on floors and ceilings do not exist before 1.13");
                return false;
            };
            e.insert("Facing".into(), Tag::Byte([2, 0, 1, 3][f as usize - 2]));
        }
        "minecraft:falling_block" => {
            if let Some((nid, data)) = e.shift_remove("BlockState").as_ref().and_then(block_then) {
                e.insert("Block".into(), Tag::String(leg.block_name(nid).unwrap_or("minecraft:sand").to_string()));
                e.insert("TileID".into(), Tag::Int(nid as i32));
                e.insert("Data".into(), Tag::Byte(data as i8));
            }
        }
        "minecraft:enderman" => {
            if let Some((nid, data)) = e.shift_remove("carriedBlockState").as_ref().and_then(block_then) {
                e.insert("carried".into(), Tag::Short(nid as i16));
                e.insert("carriedData".into(), Tag::Short(data.into()));
            }
        }
        // (A cart that shows a block.)
        _ if e.contains_key("DisplayState") => {
            if let Some((nid, data)) = e.shift_remove("DisplayState").as_ref().and_then(block_then) {
                e.insert("DisplayTile".into(), Tag::String(leg.block_name(nid).unwrap_or("minecraft:air").to_string()));
                e.insert("DisplayData".into(), Tag::Int(data.into()));
            }
        }
        // (Its collar's color counts from black until 1.12.)
        "minecraft:wolf" => {
            if let Some(c) = num(e, "CollarColor") {
                e.insert("CollarColor".into(), Tag::Byte(15 - c.clamp(0, 15) as i8));
            }
        }
        _ => {}
    }
    if e.contains_key("Passengers") {
        let riders = crate::java_entities::riders_of(e);
        e.shift_remove("Passengers");
        let mut riders = crate::java_entities::with_riders(riders, |mut r| entity(&mut r, era, notes).then_some(r));
        if era > 8 && !riders.is_empty() {
            e.insert("Passengers".into(), list(TagType::Compound, riders.into_iter().map(Tag::Compound).collect()));
        } else if !riders.is_empty() {
            // (In 1.8 it is turned around: the rider holds what it sits on.)
            if riders.len() > 1 {
                notes.add("only one rider per mount can be kept in 1.8");
            }
            let mut rider = riders.swap_remove(0);
            let mut seat = &mut rider;
            while matches!(seat.get("Riding"), Some(Tag::Compound(_))) {
                seat = seat.get_mut("Riding").and_then(Tag::as_compound_mut).expect("a compound");
            }
            seat.insert("Riding".into(), Tag::Compound(std::mem::take(e)));
            *e = rider;
        }
    }
    true
}

// ---- block entities --------------------------------------------------------------------------

const COLOURS: [&str; 16] = [
    "black", "red", "green", "brown", "blue", "purple", "cyan", "light_gray", "gray", "pink", "lime",
    "yellow", "light_blue", "magenta", "orange", "white",
];

fn colour_of(name: &str) -> Option<i32> {
    let bare = name.trim_start_matches("minecraft:");
    COLOURS.iter().position(|c| bare.starts_with(&format!("{c}_"))).map(|i| i as i32)
}

/// A banner's pattern colours count from white in the newer form and from black in the older.
pub(crate) fn old_pattern_colours(banner: &mut Compound) {
    if let Some(Tag::List(patterns)) = banner.get_mut("Patterns") {
        for p in patterns.iter_mut().filter_map(Tag::as_compound_mut) {
            if let Some(c) = p.get("Color").and_then(Tag::as_i64) {
                p.insert("Color".into(), Tag::Int(15 - c as i32));
            }
        }
    }
}

/// The old id of a block entity in this era.
fn tile_id(current: &str, era: u8) -> Option<String> {
    let bare = current.trim_start_matches("minecraft:");
    const SHORT: [(&str, &str); 24] = [
        ("furnace", "Furnace"), ("chest", "Chest"), ("trapped_chest", "Chest"), ("ender_chest", "EnderChest"),
        ("jukebox", "RecordPlayer"), ("dispenser", "Trap"), ("dropper", "Dropper"), ("sign", "Sign"),
        ("mob_spawner", "MobSpawner"), ("note_block", "Music"), ("piston", "Piston"),
        ("brewing_stand", "Cauldron"), ("enchanting_table", "EnchantTable"), ("end_portal", "Airportal"),
        ("command_block", "Control"), ("beacon", "Beacon"), ("skull", "Skull"),
        ("daylight_detector", "DLDetector"), ("hopper", "Hopper"), ("comparator", "Comparator"),
        ("flower_pot", "FlowerPot"), ("banner", "Banner"), ("end_gateway", "EndGateway"),
        ("structure_block", "Structure"),
    ];
    if era >= 11 {
        let id = match bare {
            "trapped_chest" => "chest",
            "note_block" => "noteblock",
            other => other,
        };
        return SHORT.iter().any(|(m, _)| *m == bare).then(|| format!("minecraft:{id}")).or_else(|| {
            matches!(bare, "shulker_box" | "bed").then(|| format!("minecraft:{bare}"))
        });
    }
    SHORT.iter().find(|(m, _)| *m == bare).map(|(_, o)| (*o).to_string())
}

/// The mobs of a spawner by their names of then.
fn spawner_then(be: &mut Compound, era: u8, notes: &mut Notes) {
    let fix = |data: &mut Compound, notes: &mut Notes| -> Option<String> {
        let id = data.get("id").and_then(Tag::as_str)?.to_string();
        let legacy_name = match folded(&id, era) {
            Some((old, _, _)) => old.to_string(),
            None => name_then(&id, era).map(str::to_string).unwrap_or_else(|| {
                notes.add(format!("spawner entity {id} does not exist before 1.13"));
                "Pig".to_string()
            }),
        };
        let out = entity_id(&legacy_name, era);
        data.insert("id".into(), Tag::String(out.clone()));
        Some(out)
    };
    if let Some(Tag::Compound(d)) = be.get_mut("SpawnData") {
        if let Some(id) = fix(d, notes) {
            if era < 11 {
                be.insert("EntityId".into(), Tag::String(id));
            }
        }
    }
    if let Some(Tag::List(p)) = be.get_mut("SpawnPotentials") {
        for entry in p.iter_mut().filter_map(Tag::as_compound_mut) {
            if let Some(Tag::Compound(ent)) = entry.get_mut("Entity") {
                fix(ent, notes);
            }
        }
    }
}

/// A block entity in the classic form as this era writes it. `block` is the block at its
/// position (its colour and kind are not in the block entity any more). `false` when it has no
/// older equivalent.
pub fn tile_entity(be: &mut Compound, block: Option<&BlockState>, era: u8, notes: &mut Notes) -> bool {
    let current = be.get("id").and_then(Tag::as_str).unwrap_or("").to_string();
    let Some(new_id) = tile_id(&current, era) else {
        notes.add(format!("block entity {current} does not exist before 1.13"));
        return false;
    };
    be.insert("id".into(), Tag::String(new_id));
    plain_name(be);
    items_in(be, "Items", era, notes);
    let bare = current.trim_start_matches("minecraft:");
    match bare {
        "jukebox" => {
            if let Some(Tag::Compound(rec)) = be.get_mut("RecordItem") {
                let name = rec.get("id").and_then(Tag::as_str).unwrap_or("").to_string();
                let numeric = legacy().numeric_item(&name).map(|(i, _)| i).unwrap_or(0);
                if item(rec, era, notes) {
                    be.insert("Record".into(), Tag::Int(numeric as i32));
                }
            }
        }
        "mob_spawner" => spawner_then(be, era, notes),
        "skull" => {
            let kind = block.map_or(0, |b| match b.name.trim_start_matches("minecraft:") {
                n if n.starts_with("wither_skeleton") => 1,
                n if n.starts_with("zombie") => 2,
                n if n.starts_with("player") => 3,
                n if n.starts_with("creeper") => 4,
                n if n.starts_with("dragon") => 5,
                _ => 0,
            });
            be.insert("SkullType".into(), Tag::Byte(kind));
            let rot = block.and_then(|b| b.properties.get("rotation")).and_then(|r| r.parse::<i8>().ok()).unwrap_or(0);
            be.insert("Rot".into(), Tag::Byte(rot));
            if let Some(profile) = be.shift_remove("SkullOwner") {
                if let Some(c) = profile.as_compound() {
                    let mut owner = Compound::new();
                    for k in ["Id", "Name", "Properties"] {
                        if let Some(v) = c.get(k) {
                            owner.insert(k.into(), v.clone());
                        }
                    }
                    be.insert("Owner".into(), Tag::Compound(owner));
                }
            }
        }
        "banner" => {
            let base = block.and_then(|b| colour_of(&b.name)).unwrap_or(15);
            be.insert("Base".into(), Tag::Int(base));
            old_pattern_colours(be);
        }
        "bed" => {
            // A bed's colour is the dye's number counted from white (red is 14).
            let c = block.and_then(|b| colour_of(&b.name)).map_or(14, |d| 15 - d);
            be.insert("color".into(), Tag::Int(c));
        }
        "flower_pot" => {
            be.insert("Item".into(), Tag::String("minecraft:air".into()));
            be.insert("Data".into(), Tag::Int(0));
        }
        _ => {}
    }
    for k in ["components", "keepPacked", "ForgeData"] {
        be.shift_remove(k);
    }
    true
}

// ---- players ---------------------------------------------------------------------------------

/// A player file in the classic form as this era writes it.
pub fn player(p: &mut Compound, era: u8, notes: &mut Notes) {
    uuid_parts(p);
    for key in ["Inventory", "EnderItems"] {
        if let Some(Tag::List(l)) = p.get_mut(key) {
            let kept: Vec<Tag> = l
                .iter()
                .filter_map(|t| {
                    let mut it = t.as_compound()?.clone();
                    // The off hand does not exist in 1.8.
                    if era == 8 && num(&it, "Slot") == Some(-106) {
                        return None;
                    }
                    item(&mut it, era, notes).then(|| Tag::Compound(it))
                })
                .collect();
            *l = List::from_tags(TagType::Compound, kept).expect("compounds");
        }
    }
    // What they ride. (1.8 has it another way.)
    let mount = p.get_mut("RootVehicle").and_then(|v| v.as_compound_mut()?.get_mut("Entity")?.as_compound_mut());
    if mount.is_some_and(|m| era == 8 || !entity(m, era, notes)) {
        p.shift_remove("RootVehicle");
    }
    if let Some(Tag::String(d)) = p.get("Dimension") {
        let n = match d.trim_start_matches("minecraft:") {
            "the_nether" => -1,
            "the_end" => 1,
            _ => 0,
        };
        p.insert("Dimension".into(), Tag::Int(n));
    }
    if p.shift_remove("Attributes").is_some() {
        notes.add("player attributes are left to the game before 1.13");
    }
    for k in ["recipeBook", "respawn", "SpawnDimension", "SpawnForced", "warden_spawn_tracker", "LastDeathLocation", "current_explosion_impact_pos"] {
        p.shift_remove(k);
    }
}

// ---- chunks ----------------------------------------------------------------------------------

fn nibbles(values: &[u8]) -> Vec<i8> {
    values.chunks(2).map(|c| ((c[0] & 15) | (c[1] << 4)) as i8).collect()
}

/// What a flower pot holds, by the block that is a pot with it in the newer versions: the item
/// and its data value.
fn pot_contents(name: &str) -> (&'static str, i32) {
    match name.trim_start_matches("minecraft:potted_") {
        "poppy" => ("minecraft:red_flower", 0),
        "blue_orchid" => ("minecraft:red_flower", 1),
        "allium" => ("minecraft:red_flower", 2),
        "azure_bluet" => ("minecraft:red_flower", 3),
        "red_tulip" => ("minecraft:red_flower", 4),
        "orange_tulip" => ("minecraft:red_flower", 5),
        "white_tulip" => ("minecraft:red_flower", 6),
        "pink_tulip" => ("minecraft:red_flower", 7),
        "oxeye_daisy" => ("minecraft:red_flower", 8),
        "dandelion" => ("minecraft:yellow_flower", 0),
        "oak_sapling" => ("minecraft:sapling", 0),
        "spruce_sapling" => ("minecraft:sapling", 1),
        "birch_sapling" => ("minecraft:sapling", 2),
        "jungle_sapling" => ("minecraft:sapling", 3),
        "acacia_sapling" => ("minecraft:sapling", 4),
        "dark_oak_sapling" => ("minecraft:sapling", 5),
        "red_mushroom" => ("minecraft:red_mushroom", 0),
        "brown_mushroom" => ("minecraft:brown_mushroom", 0),
        "cactus" => ("minecraft:cactus", 0),
        "dead_bush" => ("minecraft:deadbush", 0),
        "fern" => ("minecraft:tallgrass", 2),
        _ => ("minecraft:air", 0),
    }
}

/// The numeric id and data of the blocks whose state lives in a block entity of the old versions.
fn special_numeric(s: &BlockState) -> Option<(u16, u8)> {
    let name = s.name.trim_start_matches("minecraft:");
    if name.ends_with("_wall_skull") || name.ends_with("_wall_head") {
        let data = match s.properties.get("facing").map(String::as_str) {
            Some("north") => 2,
            Some("south") => 3,
            Some("west") => 4,
            _ => 5,
        };
        return Some((144, data));
    }
    if (name.ends_with("_skull") || name.ends_with("_head")) && name != "piston_head" {
        return Some((144, 1));
    }
    (name == "flower_pot" || name.starts_with("potted_")).then_some((140, 0))
}

/// A state for a numeric lookup: the colours and kinds that the old versions keep in block
/// entities are folded into the one block they had.
fn base_state(s: &BlockState) -> BlockState {
    let name = s.name.trim_start_matches("minecraft:");
    let fold = |suffix: &str, to: &str| -> Option<BlockState> {
        name.ends_with(suffix).then(|| {
            let mut b = BlockState::new(format!("minecraft:{to}"));
            b.properties = s.properties.clone();
            b
        })
    };
    // Wall variants keep their `facing`; the standing ones their `rotation`.
    if name.ends_with("_wall_banner") {
        return fold("_wall_banner", "white_wall_banner").unwrap();
    }
    if name.ends_with("_banner") {
        return fold("_banner", "white_banner").unwrap();
    }
    if name.ends_with("_bed") {
        return fold("_bed", "red_bed").unwrap();
    }
    for (suffix, to) in [("_wall_skull", "skeleton_wall_skull"), ("_wall_head", "skeleton_wall_skull")] {
        if name.ends_with(suffix) {
            return fold(suffix, to).unwrap();
        }
    }
    for suffix in ["_skull", "_head"] {
        if name.ends_with(suffix) && !name.contains("wall") && name != "piston_head" {
            return fold(suffix, "skeleton_skull").unwrap();
        }
    }
    let renamed = match name {
        "grass" => "short_grass",
        "grass_path" => "dirt_path",
        "chain" => "iron_chain",
        // (One that holds water is a block of its own since 1.17.)
        "cauldron" if s.properties.get("level").is_some_and(|l| l != "0") => "water_cauldron",
        other => other,
    };
    let mut out = s.clone();
    out.name = format!("minecraft:{renamed}");
    if renamed == "cauldron" {
        out.properties.shift_remove("level");
    }
    out
}

/// The numeric chunk for a converted one: its blocks and biomes (`chunk`), its block entities
/// (`top`, in the classic form) and the entities that belong inside it.
pub fn chunk(chunk: &Chunk, top: &Compound, data_version: i32, entities: Vec<Tag>, notes: &mut Notes) -> NamedTag {
    let era = era(data_version);
    let leg = legacy();
    let mut sections = Vec::new();
    let mut cells = [[1i32; 64]; 16];
    // Highest block per column, for the height map, and every state at a position, for the
    // block entities.
    let mut heights = [0i32; 256];
    let mut blocks_at: HashMap<(i32, i32, i32), BlockState> = HashMap::new();
    let wanted: Vec<(i32, i32, i32)> = match top.get("block_entities") {
        Some(Tag::List(l)) => l
            .iter()
            .filter_map(Tag::as_compound)
            .filter_map(|c| Some((num(c, "x")? as i32, num(c, "y")? as i32, num(c, "z")? as i32)))
            .collect(),
        _ => Vec::new(),
    };
    let mut cut = false;
    let mut unmapped = 0u64;
    let mut pots: Vec<Compound> = Vec::new();
    for s in &chunk.sections {
        if !(0..16).contains(&s.y) {
            if matches!(&s.blocks, Some(BlockStorage::Palette(p)) if p.palette.iter().any(|b| b.name != "minecraft:air" && b.name != "minecraft:cave_air" && b.name != "minecraft:void_air")) {
                cut = true;
            }
            continue;
        }
        if let Some(b) = &s.biomes {
            for (i, cell) in cells[s.y as usize].iter_mut().enumerate() {
                *cell = biome_id(&b.palette[b.indices[i] as usize]);
            }
        }
        let Some(BlockStorage::Palette(p)) = &s.blocks else { continue };
        let mapped: Vec<(u16, u8)> = p
            .palette
            .iter()
            .map(|st| {
                if matches!(st.name.as_str(), "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air") {
                    return (0, 0);
                }
                special_numeric(st).or_else(|| leg.numeric_state(&base_state(st))).unwrap_or_else(|| {
                    unmapped += 1;
                    (0, 0)
                })
            })
            .collect();
        if mapped.iter().all(|(id, _)| *id == 0) {
            continue;
        }
        let (mut ids, mut data) = (vec![0u8; 4096], vec![0u8; 4096]);
        for (i, idx) in p.indices.iter().enumerate() {
            let (id, d) = mapped[*idx as usize];
            ids[i] = id as u8;
            data[i] = d;
            if id != 0 {
                let (x, y, z) = ((i % 16) as i32, (i / 256) as i32, ((i / 16) % 16) as i32);
                let h = &mut heights[(z * 16 + x) as usize];
                *h = (*h).max(s.y as i32 * 16 + y + 1);
                let (wx, wy, wz) = (chunk.x * 16 + x, s.y as i32 * 16 + y, chunk.z * 16 + z);
                if wanted.contains(&(wx, wy, wz)) {
                    blocks_at.insert((wx, wy, wz), p.palette[*idx as usize].clone());
                }
                let name = &p.palette[*idx as usize].name;
                if name == "minecraft:note_block" {
                    let said = |k: &str| p.palette[*idx as usize].properties.get(k).map_or("0", String::as_str);
                    pots.push(Compound::from([
                        ("id".to_string(), Tag::String(tile_id("note_block", era).unwrap_or_default())),
                        ("x".to_string(), Tag::Int(wx)),
                        ("y".to_string(), Tag::Int(wy)),
                        ("z".to_string(), Tag::Int(wz)),
                        ("note".to_string(), Tag::Byte(said("note").parse().unwrap_or(0))),
                        ("powered".to_string(), Tag::Byte((said("powered") == "true").into())),
                    ]));
                }
                if name.starts_with("minecraft:potted_") {
                    let (item, data) = pot_contents(name);
                    pots.push(Compound::from([
                        ("id".to_string(), Tag::String(tile_id("flower_pot", era).unwrap_or_default())),
                        ("x".to_string(), Tag::Int(wx)),
                        ("y".to_string(), Tag::Int(wy)),
                        ("z".to_string(), Tag::Int(wz)),
                        ("Item".to_string(), Tag::String(item.to_string())),
                        ("Data".to_string(), Tag::Int(data)),
                    ]));
                }
            }
        }
        sections.push(Tag::Compound(Compound::from([
            ("Y".to_string(), Tag::Byte(s.y)),
            ("Blocks".to_string(), Tag::ByteArray(ids.iter().map(|b| *b as i8).collect())),
            ("Data".to_string(), Tag::ByteArray(nibbles(&data))),
            ("BlockLight".to_string(), Tag::ByteArray(vec![0; 2048])),
            ("SkyLight".to_string(), Tag::ByteArray(vec![0; 2048])),
        ])));
    }
    if cut {
        notes.add("blocks above 255 or below 0 do not exist before 1.18");
    }
    if unmapped > 0 {
        notes.add("block states with no numeric equivalent were written as air");
    }

    let mut tiles = Vec::new();
    if let Some(Tag::List(l)) = top.get("block_entities") {
        let mut held: Vec<Compound> = l.iter().filter_map(Tag::as_compound).cloned().collect();
        crate::legacy::turn_chest_rows(|x, y, z| blocks_at.get(&(x, y, z)), &mut held);
        for mut be in held {
            let pos = (num(&be, "x").unwrap_or(0) as i32, num(&be, "y").unwrap_or(0) as i32, num(&be, "z").unwrap_or(0) as i32);
            if !(0..256).contains(&pos.1) {
                continue;
            }
            if tile_entity(&mut be, blocks_at.get(&pos), era, notes) {
                tiles.push(Tag::Compound(be));
            }
        }
    }

    tiles.extend(pots.into_iter().map(Tag::Compound));
    let mut level = Compound::new();
    if era == 8 {
        level.insert("V".into(), Tag::Byte(1));
    }
    level.insert("xPos".into(), Tag::Int(chunk.x));
    level.insert("zPos".into(), Tag::Int(chunk.z));
    level.insert("LastUpdate".into(), Tag::Long(top.get("LastUpdate").and_then(Tag::as_i64).unwrap_or(0)));
    level.insert("InhabitedTime".into(), Tag::Long(top.get("InhabitedTime").and_then(Tag::as_i64).unwrap_or(0)));
    level.insert("TerrainPopulated".into(), Tag::Byte(1));
    level.insert("LightPopulated".into(), Tag::Byte(0));
    let biomes: Vec<i8> = (0..256).map(|i| cells[4][((i / 16) / 4) * 4 + (i % 16) / 4] as i8).collect();
    level.insert("Biomes".into(), Tag::ByteArray(biomes));
    level.insert("HeightMap".into(), Tag::IntArray(heights.to_vec()));
    level.insert("Sections".into(), list(TagType::Compound, sections));
    level.insert("Entities".into(), list(TagType::Compound, entities));
    level.insert("TileEntities".into(), list(TagType::Compound, tiles));
    let mut root = Compound::new();
    if data_version > 0 {
        root.insert("DataVersion".into(), Tag::Int(data_version));
    }
    root.insert("Level".into(), Tag::Compound(level));
    NamedTag { name: String::new(), tag: Tag::Compound(root) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undead_of_1_10_keep_their_type() {
        let mob = |id: &str, era: u8| {
            let villager = Compound::from([("profession".to_string(), Tag::String("minecraft:cleric".into()))]);
            let mut e = Compound::from([("id".to_string(), Tag::String(format!("minecraft:{id}")))]);
            if id == "zombie_villager" {
                e.insert("VillagerData".into(), Tag::Compound(villager));
            }
            assert!(entity(&mut e, era, &mut Notes::default()));
            let name = e.get("id").and_then(Tag::as_str).unwrap().to_string();
            (name, ["ZombieType", "SkeletonType", "IsVillager", "VillagerProfession"].map(|k| num(&e, k)))
        };
        for era in [8, 9] {
            assert_eq!(mob("stray", era), ("Skeleton".to_string(), [None; 4]));
            assert_eq!(mob("husk", era), ("Zombie".to_string(), [None; 4]));
            assert_eq!(mob("wither_skeleton", era), ("Skeleton".to_string(), [None, Some(1), None, None]));
        }
        assert_eq!(mob("zombie_villager", 8), ("Zombie".to_string(), [None, None, Some(1), None]));
        assert_eq!(mob("zombie_villager", 9), ("Zombie".to_string(), [None, None, Some(1), Some(2)]));
        assert_eq!(mob("zombie_villager", 10), ("Zombie".to_string(), [Some(3), None, None, None]));
        assert_eq!((mob("stray", 10).1[1], mob("husk", 10).1[0]), (Some(2), Some(6)));
        assert_eq!((mob("stray", 11).0, mob("husk", 12).0), ("minecraft:stray".to_string(), "minecraft:husk".to_string()));
    }

    #[test]
    fn an_egg_keeps_what_its_mob_is_like() {
        let egg = |name: &str, said: Option<Compound>, era: u8| {
            let mut it = Compound::from([("id".to_string(), Tag::String(format!("minecraft:{name}_spawn_egg"))), ("Count".to_string(), Tag::Byte(1))]);
            if let Some(said) = said {
                it.insert("tag".into(), Tag::Compound(Compound::from([("EntityTag".to_string(), Tag::Compound(said))])));
            }
            assert!(item(&mut it, era, &mut Notes::default()));
            it.get("tag").and_then(|t| t.get("EntityTag")).and_then(Tag::as_compound).cloned().unwrap()
        };
        let bob = Compound::from([
            ("id".to_string(), Tag::String("minecraft:creeper".into())),
            ("powered".to_string(), Tag::Byte(1)),
            ("CustomName".to_string(), Tag::String(r#"{"text":"Bob"}"#.into())),
        ]);
        let up = egg("creeper", Some(bob), 12);
        assert_eq!((up.get("id"), up.get("powered"), up.get("CustomName")), (Some(&Tag::String("minecraft:creeper".into())), Some(&Tag::Byte(1)), Some(&Tag::String("Bob".into()))));
        // One that names no mob is for its own, and one for a mob the version lacks too.
        assert_eq!(egg("pig", Some(Compound::from([("Saddle".to_string(), Tag::Byte(1))])), 9).get("id"), Some(&Tag::String("Pig".into())));
        assert_eq!(egg("pig", Some(Compound::from([("id".to_string(), Tag::String("minecraft:warden".into()))])), 11).get("id"), Some(&Tag::String("minecraft:pig".into())));
        assert_eq!(num(&egg("wither_skeleton", None, 10), "SkeletonType"), Some(1));
    }

    /// What an armor stand is like is of the version too, whether it says that it is one or not.
    #[test]
    fn an_armor_stand_that_is_an_item_keeps_what_it_is_like() {
        let of = |fields: Vec<(&str, Tag)>| fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Compound>();
        let s = |t: &str| Tag::String(t.into());
        for (era, named) in [(8, false), (11, true), (12, false)] {
            let none = || Tag::Compound(Compound::new());
            let head = Tag::Compound(of(vec![("id", s("minecraft:player_head")), ("Count", Tag::Byte(1))]));
            let mut said = of(vec![("CustomName", s(r#"{"text":"Stan"}"#)), ("ArmorItems", list(TagType::Compound, vec![none(), none(), none(), head]))]);
            said.extend(named.then(|| ("id".to_string(), s("minecraft:armor_stand"))));
            let mut it = of(vec![("id", s("minecraft:armor_stand")), ("Count", Tag::Byte(1)), ("tag", Tag::Compound(of(vec![("EntityTag", Tag::Compound(said))])))]);
            assert!(item(&mut it, era, &mut Notes::default()));
            let stand = it.get("tag").and_then(|t| t.get("EntityTag")).and_then(Tag::as_compound).unwrap();
            let (key, at, id) = if era == 8 { ("Equipment", 4, Tag::Short(397)) } else { ("ArmorItems", 3, s("minecraft:skull")) };
            let head = stand.get(key).and_then(Tag::as_list).and_then(|l| l.get(at)).and_then(Tag::as_compound).unwrap();
            assert_eq!((stand.get("CustomName"), head.get("id"), num(head, "Damage")), (Some(&s("Stan")), Some(&id), Some(3)), "{era}");
        }
    }

    /// A name in the game's own words is no text: an explorer map has its own in 1.11 and 1.12, and anything else is called what it is.
    #[test]
    fn a_name_in_the_games_own_words_is_not_left_empty() {
        let named = |id: &str, name: &str| {
            let display = Compound::from([("Name".to_string(), Tag::String(name.into()))]);
            let tag = Compound::from([("display".to_string(), Tag::Compound(display))]);
            let mut it = Compound::from([("id".to_string(), Tag::String(format!("minecraft:{id}"))), ("Count".to_string(), Tag::Byte(1)), ("tag".to_string(), Tag::Compound(tag))]);
            assert!(item(&mut it, 12, &mut Notes::default()));
            // (Nor an empty tag beside it, which would keep it from stacking.)
            assert!(it.get("tag").is_none_or(|t| t.get("display").and_then(Tag::as_compound).is_some_and(|d| !d.is_empty())));
            ["Name", "LocName"].map(|k| it.get("tag").and_then(|t| t.get("display")?.get(k)?.as_str()).map(str::to_string))
        };
        assert_eq!(named("filled_map", r#"{"translate":"filled_map.mansion"}"#), [None, Some("filled_map.mansion".into())]);
        assert_eq!(named("white_banner", r#"{"translate":"block.minecraft.ominous_banner","color":"gold"}"#), [None, None]);
        assert_eq!([named("stone", r#"{"text":"Rock"}"#), named("stone", r#""""#)], [[Some("Rock".into()), None], [Some(String::new()), None]]);
    }

    /// What an item says of its block: a name is plain text, and a record and the mobs of a spawner go by their names of then.
    #[test]
    fn what_an_item_says_of_its_block_is_in_the_words_of_then() {
        let of = |fields: Vec<(&str, Tag)>| Compound::from_iter(fields.into_iter().map(|(k, v)| (k.to_string(), v)));
        let text = |t: &str| Tag::String(t.into());
        let said = |id: &str, held: Compound, era: u8| {
            let tag = of(vec![("BlockEntityTag", Tag::Compound(held))]);
            let mut it = of(vec![("id", text(id)), ("Count", Tag::Byte(1)), ("tag", Tag::Compound(tag))]);
            assert!(item(&mut it, era, &mut Notes::default()));
            it.get("tag").and_then(|t| t.get("BlockEntityTag")).and_then(Tag::as_compound).cloned().unwrap()
        };
        let chest = said("minecraft:chest", of(vec![("CustomName", text(r#"{"text":"Loot"}"#))]), 12);
        assert_eq!(chest.get("CustomName"), Some(&text("Loot")));
        let disc = of(vec![("id", text("minecraft:music_disc_13")), ("Count", Tag::Byte(1))]);
        let jukebox = said("minecraft:jukebox", of(vec![("RecordItem", Tag::Compound(disc))]), 12);
        assert_eq!(jukebox.get("RecordItem").and_then(|r| r.get("id")), Some(&text("minecraft:record_13")));
        let mob = || Tag::Compound(of(vec![("id", text("minecraft:zombified_piglin"))]));
        let spawner = |era: u8| said("minecraft:spawner", of(vec![("SpawnData", mob())]), era);
        assert_eq!(spawner(12).get("SpawnData").and_then(|m| m.get("id")), Some(&text("minecraft:zombie_pigman")));
        assert_eq!(spawner(9).get("EntityId"), Some(&text("PigZombie")));
        // (A bare number is a text too.)
        assert_eq!([plain_text(&text("42")), plain_text(&text(r#"["a",{"text":"b"}]"#))], ["42", "ab"]);
    }

    #[test]
    fn a_shield_counts_its_colours_from_black_until_1_12() {
        let stripe = Compound::from([("Pattern".to_string(), Tag::String("ts".into())), ("Color".to_string(), Tag::Int(0))]);
        let flag = Compound::from([("Base".to_string(), Tag::Int(11)), ("Patterns".to_string(), list(TagType::Compound, vec![Tag::Compound(stripe)]))]);
        let tag = Compound::from([("BlockEntityTag".to_string(), Tag::Compound(flag))]);
        let mut it = Compound::from([("id".to_string(), Tag::String("minecraft:shield".into())), ("Count".to_string(), Tag::Byte(1)), ("tag".to_string(), Tag::Compound(tag))]);
        assert!(item(&mut it, 12, &mut Notes::default()));
        let flag = it.get("tag").and_then(|t| t.get("BlockEntityTag")).and_then(Tag::as_compound).unwrap();
        let stripe = flag.get("Patterns").and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(Tag::as_compound).unwrap();
        // (Blue with a white stripe.)
        assert_eq!((num(flag, "Base"), num(stripe, "Color")), (Some(4), Some(15)));
    }

    #[test]
    fn mobs_of_then_are_written_as_they_were() {
        let text = |v: &str| Tag::String(v.into());
        let mob = |id: &str, fields: Vec<(&str, Tag)>| {
            let mut e = Compound::from([("id".to_string(), text(&format!("minecraft:{id}")))]);
            e.extend(fields.into_iter().map(|(k, v)| (k.to_string(), v)));
            e
        };
        let mut notes = Notes::default();
        let mut down = |mut e: Compound, era: u8| entity(&mut e, era, &mut notes).then_some(e);
        // A frame that faces east, and one on the floor.
        assert_eq!(num(&down(mob("item_frame", vec![("Facing", Tag::Byte(5))]), 12).unwrap(), "Facing"), Some(3));
        assert!(down(mob("item_frame", vec![("Facing", Tag::Byte(1))]), 12).is_none());
        assert_eq!(num(&down(mob("wolf", vec![("CollarColor", Tag::Byte(14))]), 12).unwrap(), "CollarColor"), Some(1));
        // A boat's wood stands beside it since 1.9.
        let wood = [12, 8].map(|era| down(mob("spruce_boat", vec![]), era).unwrap().get("Type").cloned());
        assert_eq!(wood, [Some(text("spruce")), None]);
        // A villager's job, and what is new in 1.11.
        let data = |job: &str| Tag::Compound(Compound::from([("profession".to_string(), text(&format!("minecraft:{job}"))), ("level".to_string(), Tag::Int(3))]));
        let mut job = |name: &str, era: u8| {
            let e = down(mob("villager", vec![("VillagerData", data(name))]), era).unwrap();
            ["Profession", "Career", "CareerLevel"].map(|k| num(&e, k))
        };
        assert_eq!(job("weaponsmith", 12), [Some(3), Some(2), Some(3)]);
        assert_eq!([job("nitwit", 12)[0], job("nitwit", 10)[0]], [Some(5), Some(0)]);
        // A rider: on its mount since 1.9, the other way round in 1.8.
        let jockey = || mob("spider", vec![("Passengers", list(TagType::Compound, vec![Tag::Compound(mob("skeleton", vec![]))]))]);
        let twelve = down(jockey(), 12).unwrap();
        let rider = twelve.get("Passengers").and_then(Tag::as_list).and_then(|l| l.get(0)).unwrap();
        assert_eq!((twelve.get("id"), rider.get("id")), (Some(&text("minecraft:spider")), Some(&text("minecraft:skeleton"))));
        let eight = down(jockey(), 8).unwrap();
        assert_eq!((eight.get("id"), eight.get("Riding").and_then(|r| r.get("id"))), (Some(&text("Skeleton")), Some(&text("Spider"))));
        // (One whose mount is left out sits on what is below that.)
        let on = |id: &str, rider: Compound| mob(id, vec![("Passengers", list(TagType::Compound, vec![Tag::Compound(rider)]))]);
        let pig = down(on("pig", on("strider", mob("zombie", vec![]))), 12).unwrap();
        assert_eq!(pig.get("Passengers").and_then(Tag::as_list).and_then(|l| l.get(0)?.get("id")), Some(&text("minecraft:zombie")));
    }

    #[test]
    fn mobs_of_1_11_and_1_12_are_kept() {
        let then = |id: &str, era: u8| {
            let mut e = Compound::from([("id".to_string(), Tag::String(format!("minecraft:{id}")))]);
            entity(&mut e, era, &mut Notes::default()).then(|| e.get("id").and_then(Tag::as_str).unwrap_or_default().to_string())
        };
        let name = |id: &str| Some(format!("minecraft:{id}"));
        assert_eq!([then("evoker", 11), then("vindicator", 12), then("vex", 12), then("llama", 11)], [name("evocation_illager"), name("vindication_illager"), name("vex"), name("llama")]);
        assert_eq!([then("parrot", 12), then("illusioner", 12), then("parrot", 11), then("llama", 10)], [name("parrot"), name("illusion_illager"), None, None]);
    }

    /// Every block that 1.8 and 1.12 save is the same again after it was one of today's.
    #[test]
    fn every_number_comes_back_as_itself() {
        let map = mctk_replace::ReplacementMap::default();
        let renames = mctk_registry::Renames::java_blocks();
        let mut lost = Vec::new();
        for (version, highest) in [("1.8", 197u16), ("1.12.2", 252)] {
            let there = mctk_registry::builtin::java(version).unwrap();
            for (id, data) in (1..=highest).flat_map(|id| (0..16u8).map(move |data| (id, data))) {
                // (What color or kind these are is said beside them. A door says the rest in its other half, and so does a tall plant.)
                let aside = matches!(id, 26 | 64 | 71 | 140 | 144 | 176 | 177 | 193..=197) || id == 175 && data >= 8;
                if aside || !legacy().has_exact_block(id, data) || !mctk_mapping::legacy::is_written(id, data) {
                    continue;
                }
                let state = legacy().block(id, data).unwrap();
                if state.is_air() {
                    continue;
                }
                let now = match map.resolve(state, &there, &renames) {
                    None => state.clone(),
                    Some((mctk_replace::Action::Replace(r), _)) => r,
                    other => {
                        lost.push(format!("{version} {id}:{data} {state}: {other:?}"));
                        continue;
                    }
                };
                let number = special_numeric(&now).or_else(|| legacy().numeric_state(&base_state(&now)));
                if number.and_then(|(id, data)| legacy().block(id, data)) != Some(state) {
                    lost.push(format!("{version} {id}:{data} {state}: {number:?}"));
                }
            }
        }
        assert!(lost.is_empty(), "{} are lost: {:#?}", lost.len(), &lost[..lost.len().min(80)]);
    }

    #[test]
    fn end_crystals_came_with_1_9() {
        let there = |era: u8| item(&mut Compound::from([("id".to_string(), Tag::String("minecraft:end_crystal".into())), ("Count".to_string(), Tag::Byte(1))]), era, &mut Notes::default());
        assert_eq!([8, 9, 12].map(there), [false, true, true]);
    }

    #[test]
    fn eras_follow_the_data_versions() {
        assert_eq!(era(0), 8);
        assert_eq!(era(184), 9);
        assert_eq!(era(512), 10);
        assert_eq!(era(922), 11);
        assert_eq!(era(1343), 12);
    }

    #[test]
    fn text_is_flattened() {
        let t = Tag::String(r#"{"text":"Hi ","extra":[{"text":"there","bold":true}]}"#.into());
        assert_eq!(plain_text(&t), "Hi there");
    }

    #[test]
    fn a_sword_gets_its_numeric_form() {
        let mut it = Compound::from([
            ("id".to_string(), Tag::String("minecraft:diamond_sword".into())),
            ("Count".to_string(), Tag::Byte(1)),
            (
                "tag".to_string(),
                Tag::Compound(Compound::from([
                    ("Damage".to_string(), Tag::Int(5)),
                    (
                        "Enchantments".to_string(),
                        list(TagType::Compound, vec![Tag::Compound(Compound::from([
                            ("id".to_string(), Tag::String("minecraft:sharpness".into())),
                            ("lvl".to_string(), Tag::Short(3)),
                        ]))]),
                    ),
                ])),
            ),
        ]);
        let mut notes = Notes::default();
        assert!(item(&mut it, 12, &mut notes), "{notes:?}");
        assert_eq!(it.get("id"), Some(&Tag::String("minecraft:diamond_sword".into())));
        assert_eq!(it.get("Damage"), Some(&Tag::Short(5)));
        let ench = it.get("tag").and_then(|t| t.get("ench")).and_then(Tag::as_list).unwrap();
        assert_eq!(ench.get(0).and_then(|e| e.get("id")), Some(&Tag::Short(16)));
        let mut one_eight = it.clone();
        one_eight.insert("id".into(), Tag::String("minecraft:diamond_sword".into()));
        assert!(item(&mut one_eight, 8, &mut notes));
        assert_eq!(one_eight.get("id"), Some(&Tag::Short(276)));
    }

    /// What came with 1.8 to 1.12 is there in the versions that have it, as they write it.
    #[test]
    fn items_of_1_8_to_1_12_are_kept() {
        let mut notes = Notes::default();
        let stack = |id: &str, tag: Option<Compound>| {
            let mut c = Compound::from([("id".to_string(), Tag::String(format!("minecraft:{id}"))), ("Count".to_string(), Tag::Byte(1))]);
            if let Some(t) = tag {
                c.insert("tag".into(), Tag::Compound(t));
            }
            c
        };
        let mut old = |id: &str, tag: Option<Compound>, era: u8| {
            let mut it = stack(id, tag);
            item(&mut it, era, &mut notes).then_some(it)
        };
        let named = |c: &Compound| (c.get("id").and_then(Tag::as_str).unwrap_or("").trim_start_matches("minecraft:").to_string(), num(c, "Damage").unwrap());
        for (id, was, damage) in [
            ("spruce_fence", "spruce_fence", 0), ("acacia_door", "acacia_door", 0), ("yellow_concrete", "concrete", 4), ("blue_banner", "banner", 4),
            ("light_gray_shulker_box", "silver_shulker_box", 0), ("purple_shulker_box", "purple_shulker_box", 0), ("elytra", "elytra", 0),
            ("popped_chorus_fruit", "chorus_fruit_popped", 0), ("white_bed", "bed", 0), ("red_bed", "bed", 14), ("charcoal", "coal", 1), ("melon_slice", "melon", 0),
        ] {
            assert_eq!(old(id, None, 12).as_ref().map(named), Some((was.to_string(), damage)), "{id}");
        }
        // (Each from its version on.)
        assert!(old("yellow_concrete", None, 11).is_none() && old("shulker_box", None, 10).is_none() && old("end_rod", None, 8).is_none());
        assert_eq!(old("red_bed", None, 11).as_ref().map(named), Some(("bed".into(), 0)));
        assert_eq!(old("acacia_door", None, 8).unwrap().get("id"), Some(&Tag::Short(430)));
        // A box keeps what it holds, an egg its mob, and a potion of 1.8 its kind.
        let held = Compound::from([("Items".to_string(), list(TagType::Compound, vec![Tag::Compound(stack("charcoal", None))]))]);
        let full = old("red_shulker_box", Some(Compound::from([("BlockEntityTag".to_string(), Tag::Compound(held))])), 12).unwrap();
        let inside = full.get("tag").and_then(|t| t.get("BlockEntityTag")).and_then(|b| b.get("Items")).and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(Tag::as_compound);
        assert_eq!(inside.map(named), Some(("coal".into(), 1)));
        let egg = old("creeper_spawn_egg", None, 12).unwrap();
        assert_eq!((named(&egg), egg.get("tag").and_then(|t| t.get("EntityTag")).and_then(|e| e.get("id")).and_then(Tag::as_str)), (("spawn_egg".into(), 0), Some("minecraft:creeper")));
        let donkey = old("donkey_spawn_egg", None, 9).unwrap();
        let entity = donkey.get("tag").and_then(|t| t.get("EntityTag")).unwrap();
        assert_eq!((entity.get("id").and_then(Tag::as_str), entity.get("Type")), (Some("EntityHorse"), Some(&Tag::Int(1))));
        let blocks = ["minecraft:grass_block[snowy=true]", "minecraft:red_wool", "minecraft:stone"].map(|n| Tag::String(n.into())).to_vec();
        let pick = old("diamond_pickaxe", Some(Compound::from([("CanDestroy".to_string(), list(TagType::String, blocks))])), 12).unwrap();
        let blocks: Vec<_> = pick.get("tag").and_then(|t| t.get("CanDestroy")).and_then(Tag::as_list).unwrap().iter().filter_map(Tag::as_str).collect();
        assert_eq!(blocks, ["minecraft:grass", "minecraft:wool", "minecraft:stone"]);
        let mut stand = Compound::from([("Passengers".to_string(), list(TagType::Compound, vec![Tag::Compound(Compound::from([("id".to_string(), Tag::String("minecraft:pig".into()))]))]))]);
        stand.insert("Small".into(), Tag::Byte(1));
        let stand = old("armor_stand", Some(Compound::from([("EntityTag".to_string(), Tag::Compound(stand))])), 8).unwrap();
        let said = stand.get("tag").and_then(|t| t.get("EntityTag")).unwrap();
        assert_eq!((said.get("id").and_then(Tag::as_str), said.get("Small"), said.get("Riding")), (Some("ArmorStand"), Some(&Tag::Byte(1)), None));
        let map = Compound::from([("map".to_string(), Tag::Int(300))]);
        assert_eq!(num(&old("filled_map", Some(map), 12).unwrap(), "Damage"), Some(300));
        let swift = Compound::from([("Potion".to_string(), Tag::String("minecraft:swiftness".into()))]);
        assert_eq!(num(&old("splash_potion", Some(swift), 8).unwrap(), "Damage"), Some(16384 + 8192 + 2));
    }

    /// A rule for adventure mode about any block of 1.12 is about blocks that there are today, and is the same again on the way back.
    #[test]
    fn a_rule_about_any_block_of_then_comes_back_as_it_was() {
        let names = |l: &[&str]| list(TagType::String, l.iter().map(|n| Tag::String((*n).into())).collect());
        let up = |l: &[&str]| crate::legacy::rules_up(names(l).as_list().unwrap());
        let texts = |t: &Tag| t.as_list().unwrap().iter().filter_map(Tag::as_str).map(str::to_string).collect::<Vec<_>>();
        let down = |rules: Tag| {
            let mut tag = Compound::from([("CanDestroy".to_string(), rules)]);
            rules_then(&mut tag);
            texts(tag.get("CanDestroy").unwrap())
        };
        let mut bad = Vec::new();
        for name in (1..=255).filter_map(|id| legacy().block_name(id)) {
            let now = up(&[name]);
            let unknown = texts(&now).into_iter().any(|rule| {
                let (name, states) = rule.split_once('[').unwrap_or((&rule, ""));
                let states = states.trim_end_matches(']').split(',').filter_map(|s| s.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string()));
                let mut block = BlockState::new(name);
                block.properties.extend(states);
                !mctk_mapping::mappings().is_known_java(&block)
            });
            // (Water and lava that flow are the same block today as those that rest. And a comparator that is on was in no world for longer than a moment.)
            let same = if name == "minecraft:powered_comparator" { "minecraft:unpowered_comparator".to_string() } else { name.replace("flowing_", "") };
            let back = down(now.clone());
            if unknown || back != [same] {
                bad.push(format!("{name}: {:?}, back {back:?}", texts(&now)));
            }
        }
        assert!(bad.is_empty(), "{} are not right: {bad:#?}", bad.len());
        // Several at once, one by its number, and what no version of then had.
        assert_eq!(texts(&up(&["wheat", "minecraft:reeds", "35", "mod:thing"])).len(), 1 + 1 + 16 + 1);
        assert_eq!(texts(&up(&["skull"])).len(), 12);
        let all = ["minecraft:lit_furnace", "minecraft:furnace", "minecraft:red_mushroom_block", "minecraft:wooden_door", "minecraft:bed", "minecraft:skull", "minecraft:tallgrass", "mod:thing"];
        assert_eq!(down(up(&all)), all);
        // From today: as the blocks themselves are there.
        let today = ["minecraft:redstone_torch", "minecraft:purpur_slab", "minecraft:grass", "short_grass", "minecraft:sign", "minecraft:pumpkin", "minecraft:red_bed", "minecraft:lime_bed", "#logs", "#minecraft:logs", "mod:iron_head"];
        let then = ["minecraft:redstone_torch", "minecraft:purpur_slab", "minecraft:tallgrass", "minecraft:standing_sign", "minecraft:pumpkin", "minecraft:bed", "#logs", "#minecraft:logs", "mod:iron_head"];
        assert_eq!(down(names(&today)), then);
    }
}
