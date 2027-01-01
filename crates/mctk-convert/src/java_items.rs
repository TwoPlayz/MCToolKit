//! Item stacks between the classic NBT form (`{id, Count, tag}`, 1.20.4 and older) and the
//! component form (`{id, count, components}`, 1.20.5 and later).
//!
//! Every rule here was checked against the output of a real 26.3 server upgrading a real
//! 1.20.1 world. Tag entries that have no component of their own go to
//! `minecraft:custom_data` and come back from it, as the game does. What a version cannot
//! express is dropped and counted in [`Notes`].

use indexmap::IndexMap;
use mctk_nbt::{Compound, List, Tag, TagType};

use crate::java_text::{json_to_nbt, mixed_list, nbt_to_json, unwrap_str};

/// Things that could not be carried over, with how often.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Notes(pub IndexMap<String, u64>);

impl Notes {
    pub fn add(&mut self, what: impl Into<String>) {
        *self.0.entry(what.into()).or_insert(0) += 1;
    }

    /// One less of it: what was put aside is back in its place.
    fn take_back(&mut self, what: &str) {
        if let Some(n) = self.0.get_mut(what) {
            *n -= 1;
            if *n == 0 {
                self.0.shift_remove(what);
            }
        }
    }

    pub fn merge(&mut self, other: Notes) {
        for (k, v) in other.0 {
            *self.0.entry(k).or_insert(0) += v;
        }
    }
}

/// The note about something an item says of the block it becomes that has no component.
fn kept_aside(field: &str) -> String {
    format!("item block entity data {field} {KEPT_ASIDE}")
}

pub(crate) const KEPT_ASIDE: &str = "(kept in custom_data)";

pub(crate) const DYES: [&str; 16] = [
    "white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "light_gray",
    "cyan", "purple", "blue", "brown", "green", "red", "black",
];

/// Legacy numeric effect ids 1..=33 (index + 1).
const EFFECTS: [&str; 33] = [
    "speed", "slowness", "haste", "mining_fatigue", "strength", "instant_health", "instant_damage",
    "jump_boost", "nausea", "regeneration", "resistance", "fire_resistance", "water_breathing",
    "invisibility", "blindness", "night_vision", "hunger", "weakness", "poison", "wither",
    "health_boost", "absorption", "saturation", "glowing", "levitation", "luck", "unluck",
    "slow_falling", "conduit_power", "dolphins_grace", "bad_omen", "hero_of_the_village", "darkness",
];

const FIREWORK_SHAPES: [&str; 5] = ["small_ball", "large_ball", "star", "creeper", "burst"];
const OPERATIONS: [&str; 3] = ["add_value", "add_multiplied_base", "add_multiplied_total"];
/// Attributes that carried a `generic.` prefix before 1.21.2.
const GENERIC_ATTRIBUTES: [&str; 11] = [
    "max_health", "follow_range", "knockback_resistance", "movement_speed", "flying_speed",
    "attack_damage", "attack_knockback", "attack_speed", "armor", "armor_toughness", "luck",
];
/// Bits of the old `HideFlags`, as the component each one hides.
const HIDE_FLAGS: [(i64, &str); 8] = [
    (1, "minecraft:enchantments"),
    (2, "minecraft:attribute_modifiers"),
    (4, "minecraft:unbreakable"),
    (8, "minecraft:can_break"),
    (16, "minecraft:can_place_on"),
    (32, "minecraft:stored_enchantments"),
    (64, "minecraft:dyed_color"),
    (128, "minecraft:trim"),
];

pub(crate) fn s(v: &str) -> Tag {
    Tag::String(v.to_string())
}

fn int(c: &Compound, k: &str) -> Option<i64> {
    c.get(k).and_then(Tag::as_i64)
}

fn list_of(tags: Vec<Tag>, ty: TagType) -> Tag {
    Tag::List(List::from_tags(ty, tags).expect("uniform"))
}

fn strip_ns(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

// ---- shared pieces: effects, attributes, UUIDs ------------------------------------------

/// `[I;a,b,c,d]` as the dashed hex id the component form uses.
pub(crate) fn uuid_to_id(uuid: &[i32]) -> Option<String> {
    let [a, b, c, d] = <[i32; 4]>::try_from(uuid).ok()?;
    let (a, b, c, d) = (a as u32, b as u32, c as u32, d as u32);
    Some(format!(
        "minecraft:{a:08x}-{:04x}-{:04x}-{:04x}-{:04x}{d:08x}",
        b >> 16,
        b & 0xffff,
        c >> 16,
        c & 0xffff
    ))
}

/// Inverse of [`uuid_to_id`]; other ids get a stable UUID derived from the text.
pub(crate) fn id_to_uuid(id: &str) -> Vec<i32> {
    let hex: String = strip_ns(id).chars().filter(|c| *c != '-').collect();
    if hex.len() == 32 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return (0..4)
            .map(|i| u32::from_str_radix(&hex[i * 8..i * 8 + 8], 16).unwrap_or(0) as i32)
            .collect();
    }
    let mut h: u64 = 0xcbf29ce484222325;
    let mut out = Vec::new();
    for round in 0..4u64 {
        for b in id.bytes().chain(round.to_le_bytes()) {
            h = (h ^ b as u64).wrapping_mul(0x100000001b3);
        }
        out.push((h >> 16) as i32);
    }
    out
}

/// The attributes the current console games record by number (`ID`) instead of by name; checked against a
/// genuine Xbox 360 save by the values each number holds.
const CONSOLE_ATTRIBUTES: [&str; 12] = [
    "max_health", "follow_range", "knockback_resistance", "movement_speed", "attack_damage", "jump_strength",
    "spawn_reinforcements", "attack_speed", "armor", "armor_toughness", "luck", "flying_speed",
];

/// The name of an attribute entry: its `Name`, else what its console number stands for.
pub(crate) fn attribute_of(a: &Compound) -> Option<String> {
    if let Some(n) = a.get("Name").and_then(Tag::as_str) {
        return Some(attribute_up(n));
    }
    let id = a.get("ID").and_then(Tag::as_i64)?;
    CONSOLE_ATTRIBUTES.get(usize::try_from(id).ok()?).map(|n| format!("minecraft:{n}"))
}

/// The console's number of an attribute, under any of the names it has had.
pub(crate) fn attribute_number(name: &str) -> Option<i32> {
    let bare = attribute_up(name);
    CONSOLE_ATTRIBUTES.iter().position(|n| *n == strip_ns(&bare)).map(|i| i as i32)
}

pub(crate) fn attribute_up(name: &str) -> String {
    let bare = name.strip_prefix("minecraft:").unwrap_or(name);
    let bare = bare
        .strip_prefix("generic.")
        .or_else(|| bare.strip_prefix("player."))
        .or_else(|| bare.strip_prefix("zombie."))
        .or_else(|| bare.strip_prefix("horse."))
        .unwrap_or(bare);
    // (Older games spell them `maxHealth`.)
    let mut out = String::from("minecraft:");
    for c in bare.chars() {
        if c.is_ascii_uppercase() {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

pub(crate) fn attribute_down(name: &str) -> Option<String> {
    let name = attribute_up(name);
    let bare = strip_ns(&name);
    if GENERIC_ATTRIBUTES.contains(&bare) {
        Some(format!("generic.{bare}"))
    } else if bare == "spawn_reinforcements" {
        Some("zombie.spawn_reinforcements".into())
    } else if bare == "jump_strength" {
        Some("horse.jump_strength".into())
    } else {
        None
    }
}

pub(crate) fn effect_up(e: &Compound) -> Compound {
    let mut out = Compound::new();
    let id = match e.get("Id").and_then(Tag::as_i64) {
        Some(n) if (1..=33).contains(&n) => format!("minecraft:{}", EFFECTS[n as usize - 1]),
        Some(n) => format!("minecraft:effect_{n}"),
        None => "minecraft:speed".into(),
    };
    out.insert("id".into(), Tag::String(id));
    out.insert("amplifier".into(), Tag::Byte(int(e, "Amplifier").unwrap_or(0) as i8));
    out.insert("duration".into(), Tag::Int(int(e, "Duration").unwrap_or(0) as i32));
    if int(e, "Ambient") == Some(1) {
        out.insert("ambient".into(), Tag::Byte(1));
    }
    if int(e, "ShowParticles") == Some(0) {
        out.insert("show_particles".into(), Tag::Byte(0));
    }
    if int(e, "ShowIcon") == Some(0) {
        out.insert("show_icon".into(), Tag::Byte(0));
    } else {
        out.insert("show_icon".into(), Tag::Byte(1));
    }
    out
}

pub(crate) fn effect_down(e: &Compound, notes: &mut Notes) -> Option<Compound> {
    let id = e.get("id").and_then(Tag::as_str)?;
    let Some(n) = EFFECTS.iter().position(|x| *x == strip_ns(id)) else {
        notes.add(format!("effect {id} does not exist before 1.21"));
        return None;
    };
    let mut out = Compound::new();
    out.insert("Id".into(), Tag::Byte(n as i8 + 1));
    out.insert("Amplifier".into(), Tag::Byte(int(e, "amplifier").unwrap_or(0) as i8));
    out.insert("Duration".into(), Tag::Int(int(e, "duration").unwrap_or(0) as i32));
    out.insert("Ambient".into(), Tag::Byte(int(e, "ambient").unwrap_or(0) as i8));
    out.insert("ShowParticles".into(), Tag::Byte(int(e, "show_particles").unwrap_or(1) as i8));
    out.insert("ShowIcon".into(), Tag::Byte(int(e, "show_icon").unwrap_or(1) as i8));
    Some(out)
}

// ---- classic -> component form ----------------------------------------------------------

fn enchants_up(list: &Tag, notes: &mut Notes) -> Tag {
    let mut m = Compound::new();
    for e in list.as_list().into_iter().flat_map(List::iter) {
        let (Some(c), Some(id)) = (e.as_compound(), e.get("id").and_then(Tag::as_str)) else {
            continue;
        };
        let id = if id == "minecraft:sweeping" { "minecraft:sweeping_edge" } else { id };
        let lvl = int(c, "lvl").unwrap_or(1).clamp(0, 255) as i32;
        if m.insert(id.to_string(), Tag::Int(lvl)).is_some() {
            notes.add("duplicate enchantment merged");
        }
    }
    Tag::Compound(m)
}

/// Firework colors are an int array in the classic form and a list of ints in the modern one.
fn colors_as_list(t: Option<&Tag>) -> Tag {
    let ints: Vec<i32> = match t {
        Some(Tag::IntArray(a)) => a.clone(),
        Some(Tag::List(l)) => l.iter().filter_map(Tag::as_i64).map(|v| v as i32).collect(),
        _ => vec![],
    };
    list_of(ints.into_iter().map(Tag::Int).collect(), TagType::Int)
}

fn colors_as_array(t: Option<&Tag>) -> Tag {
    match colors_as_list(t) {
        Tag::List(l) => Tag::IntArray(l.iter().filter_map(Tag::as_i64).map(|v| v as i32).collect()),
        _ => Tag::IntArray(vec![]),
    }
}

fn explosion_up(e: &Compound) -> Compound {
    let mut out = Compound::new();
    let shape = int(e, "Type").and_then(|t| FIREWORK_SHAPES.get(t as usize)).unwrap_or(&"small_ball");
    out.insert("shape".into(), s(shape));
    out.insert("colors".into(), colors_as_list(e.get("Colors")));
    if let Some(f) = e.get("FadeColors") {
        out.insert("fade_colors".into(), colors_as_list(Some(f)));
    }
    if int(e, "Trail") == Some(1) {
        out.insert("has_trail".into(), Tag::Byte(1));
    }
    if int(e, "Flicker") == Some(1) {
        out.insert("has_twinkle".into(), Tag::Byte(1));
    }
    out
}

pub(crate) fn profile_up(owner: &Tag) -> Option<Tag> {
    let mut p = Compound::new();
    match owner {
        Tag::String(name) => {
            p.insert("name".into(), s(name));
        }
        Tag::Compound(c) => {
            if let Some(n) = c.get("Name").and_then(Tag::as_str) {
                p.insert("name".into(), s(n));
            }
            match c.get("Id") {
                Some(Tag::IntArray(id)) => drop(p.insert("id".into(), Tag::IntArray(id.clone()))),
                // (As text until 1.15.)
                Some(Tag::String(id)) => drop(crate::legacy_up::parse_uuid(id).map(|id| p.insert("id".into(), id))),
                _ => {}
            }
            if let Some(Tag::List(l)) = c.get("Properties").and_then(|p| p.get("textures")) {
                let props = l
                    .iter()
                    .filter_map(|t| {
                        let t = t.as_compound()?;
                        let mut o = Compound::new();
                        o.insert("name".into(), s("textures"));
                        o.insert("value".into(), t.get("Value")?.clone());
                        if let Some(sig) = t.get("Signature") {
                            o.insert("signature".into(), sig.clone());
                        }
                        Some(Tag::Compound(o))
                    })
                    .collect();
                p.insert("properties".into(), list_of(props, TagType::Compound));
            }
        }
        _ => return None,
    }
    Some(Tag::Compound(p))
}

fn modifiers_up(list: &Tag, notes: &mut Notes) -> Tag {
    let mut out = Vec::new();
    for m in list.as_list().into_iter().flat_map(List::iter) {
        let Some(m) = m.as_compound() else { continue };
        let Some(attr) = m.get("AttributeName").and_then(Tag::as_str) else { continue };
        let mut o = Compound::new();
        o.insert("type".into(), Tag::String(attribute_up(attr)));
        let id = match (m.get("UUID"), int(m, "UUIDMost"), int(m, "UUIDLeast")) {
            (Some(Tag::IntArray(u)), ..) => uuid_to_id(u),
            // (Two halves until 1.15.)
            (_, Some(most), Some(least)) => uuid_to_id(&[(most >> 32) as i32, most as i32, (least >> 32) as i32, least as i32]),
            _ => None,
        }
        .unwrap_or_else(|| {
            notes.add("attribute modifier without UUID");
            format!("minecraft:{}", strip_ns(attr).replace('.', "_"))
        });
        o.insert("id".into(), Tag::String(id));
        o.insert("amount".into(), Tag::Double(m.get("Amount").and_then(Tag::as_f64).unwrap_or(0.0)));
        let op = int(m, "Operation").unwrap_or(0).clamp(0, 2) as usize;
        o.insert("operation".into(), s(OPERATIONS[op]));
        o.insert("slot".into(), s(m.get("Slot").and_then(Tag::as_str).unwrap_or("any")));
        out.push(Tag::Compound(o));
    }
    list_of(out, TagType::Compound)
}

fn potion_effects_up(list: &Tag) -> Tag {
    let effs = list
        .as_list()
        .into_iter()
        .flat_map(List::iter)
        .filter_map(|e| e.as_compound().map(|e| Tag::Compound(effect_up(e))))
        .collect();
    list_of(effs, TagType::Compound)
}

fn filterable(text: Tag) -> Tag {
    Tag::Compound(Compound::from([("raw".to_string(), text)]))
}

/// Container contents (`Items` with a `Slot` byte) as the component form's slot list.
fn container_up(items: &Tag, notes: &mut Notes) -> Tag {
    let entries = items
        .as_list()
        .into_iter()
        .flat_map(List::iter)
        .filter_map(Tag::as_compound)
        .map(|stack| {
            let mut item = item_up(stack, notes);
            let slot = item.shift_remove("Slot").and_then(|t| t.as_i64()).unwrap_or(0);
            Tag::Compound(Compound::from([
                ("item".to_string(), Tag::Compound(item)),
                ("slot".to_string(), Tag::Int(slot as i32)),
            ]))
        })
        .collect();
    list_of(entries, TagType::Compound)
}

/// Gives the blocks in rules for adventure mode the names the target has for them. A rule about a block that it does not have goes: the game reads
/// one whose block it does not know as one for every block. (A tag stays, and the block of a mod.) `false` when none is left.
fn name_blocks(rules: &mut Tag, target: &mctk_registry::Registry, notes: &mut Notes) -> bool {
    match rules {
        Tag::List(l) => {
            let mut kept: Vec<Tag> = Vec::new();
            for mut rule in l.iter().cloned() {
                if name_blocks(&mut rule, target, notes) && !kept.contains(&rule) {
                    kept.push(rule);
                }
            }
            *l = List::from_tags(l.element_type(), kept).expect("uniform");
            !l.is_empty()
        }
        Tag::Compound(rule) => ["predicates", "blocks"].into_iter().all(|key| rule.get_mut(key).is_none_or(|t| name_blocks(t, target, notes))),
        // (The name alone, or one with states and data behind it as until 1.20.4.)
        Tag::String(text) => {
            let (name, more) = text.split_at(text.find(['[', '{']).unwrap_or(text.len()));
            let name = name.trim();
            let full = if name.contains(':') { name.to_string() } else { format!("minecraft:{name}") };
            if name.starts_with('#') || !full.starts_with("minecraft:") || target.has_block(&full) {
                return true;
            }
            let other = crate::legacy::other_block_name(&full).filter(|n| target.has_block(n));
            match other {
                Some(other) => *text = format!("{other}{more}"),
                None if crate::java_numeric::had_block(&full, target.data_version) => {}
                None => {
                    notes.add(format!("a rule for adventure mode about {full}, which does not exist in the target version"));
                    return false;
                }
            }
            true
        }
        _ => true,
    }
}

/// Gives every item in some data the name the target has for it: some go by another name in other versions of Java. (Also those in boxes, on mobs
/// and in trades, and the blocks that an item breaks or stands on. Only for data from 1.13 on: before, `grass` was the whole block.)
pub(crate) fn name_items(t: &mut Tag, target: &mctk_registry::Registry, notes: &mut Notes) {
    match t {
        Tag::Compound(c) => {
            for (held, keys) in [("components", ["minecraft:can_break", "minecraft:can_place_on"]), ("tag", ["CanDestroy", "CanPlaceOn"])] {
                let Some(Tag::Compound(said)) = c.get_mut(held).filter(|said| said.as_compound().is_some_and(|c| !c.is_empty())) else { continue };
                for key in keys {
                    if said.get_mut(key).is_some_and(|rules| !name_blocks(rules, target, notes)) {
                        said.shift_remove(key);
                    }
                }
                if said.is_empty() {
                    c.shift_remove(held);
                }
            }
            if (c.contains_key("count") || c.contains_key("Count"))
                && let Some(id) = c.get("id").and_then(Tag::as_str)
                && let Some(other) = mctk_mapping::other_item_name(id)
                && !target.has_item(id)
                && target.has_item(other)
            {
                c.insert("id".into(), s(other));
            }
            c.values_mut().for_each(|v| name_items(v, target, notes));
        }
        Tag::List(l) => l.iter_mut().for_each(|v| name_items(v, target, notes)),
        _ => {}
    }
}

/// The last version that writes the sides of a pot as a list (26.2).
const LAST_POT_LISTS: i32 = 4903;
const POT_SIDES: [&str; 4] = ["back", "left", "right", "front"];

/// What is on the four sides of a pot (back, left, right, front): a list of names until 26.2, by the side's name since. A plain side is a brick.
pub(crate) fn pot_sides(t: &Tag) -> Option<[String; 4]> {
    let name = |t: Option<&Tag>| t.and_then(|t| t.as_str().or_else(|| t.get("id")?.as_str())).unwrap_or("minecraft:brick").to_string();
    match t {
        Tag::List(l) => Some([0, 1, 2, 3].map(|i| name(l.get(i)))),
        Tag::Compound(c) => Some(POT_SIDES.map(|k| name(c.get(k)))),
        _ => None,
    }
}

/// The same as a version writes it (`stamp`: its `DataVersion`).
pub(crate) fn pot_sides_as(four: &[String; 4], stamp: i32) -> Tag {
    if stamp <= LAST_POT_LISTS {
        return list_of(four.iter().map(|n| s(n)).collect(), TagType::String);
    }
    Tag::Compound(POT_SIDES.iter().zip(four).map(|(k, n)| ((*k).to_string(), Tag::Compound(Compound::from([("id".to_string(), s(n))])))).collect())
}

/// The first `DataVersion` in which a map has no color of its own.
const FIRST_COLORLESS_MAP: i32 = 5008;

/// What is written in more than one way within a form, in all of some data as a version (`stamp`) reads it: the sides of pots since 26.3, since
/// 1.20.2 what works on a mob, what a potion does and what is in a stew, by names, what a thrown trident is once it is picked up, and what an item
/// says of the block it becomes.
pub(crate) fn as_read_by(c: &mut Compound, stamp: i32, notes: &mut Notes) {
    let names = stamp >= crate::java_entities::FIRST_EFFECT_NAMES;
    type Up<'a> = &'a dyn Fn(&Compound) -> Option<Compound>;
    type Down<'a> = &'a dyn Fn(&Compound, &mut Notes) -> Option<Compound>;
    let mut choose = |c: &mut Compound, named: &str, numbered: &str, up: Up, down: Down| {
        let (other, read) = if names { (numbered, named) } else { (named, numbered) };
        if let Some(Tag::List(l)) = c.shift_remove(other)
            && !c.contains_key(read)
        {
            let l = l.iter().filter_map(Tag::as_compound).filter_map(|e| if names { up(e) } else { down(e, notes) }).map(Tag::Compound).collect();
            c.insert(read.into(), list_of(l, TagType::Compound));
        }
    };
    if stamp < crate::legacy::DV_COMPONENTS {
        choose(c, "active_effects", "ActiveEffects", &|e| Some(effect_up(e)), &effect_down);
        choose(c, "custom_potion_effects", "CustomPotionEffects", &|e| Some(effect_up(e)), &effect_down);
        if c.get("id").and_then(Tag::as_str) == Some("minecraft:suspicious_stew")
            && let Some(Tag::Compound(tag)) = c.get_mut("tag")
        {
            choose(tag, "effects", "Effects", &|e| stew_effect_up(e)?.as_compound().cloned(), &|e, _| stew_effect_down(e));
        }
    }
    if let Some(Tag::Compound(held)) = c.get_mut("BlockEntityTag") {
        crate::java_java::said_of_block(held, stamp, notes);
    }
    // (A snapshot of 26.3 took a map's own color away. An item with a part that a game does not know cannot be read by it: the map would be gone.)
    if stamp >= FIRST_COLORLESS_MAP
        && let Some(Tag::Compound(parts)) = c.get_mut("components")
    {
        parts.shift_remove("minecraft:map_color");
    }
    // (Since 1.20.3 it has the name that all arrows have for it.)
    if c.get("id").and_then(Tag::as_str) == Some("minecraft:trident") {
        let (other, read) = if stamp >= FIRST_PICKED_UP { ("Trident", "item") } else { ("item", "Trident") };
        if let Some(t) = c.shift_remove(other) {
            c.entry(read.into()).or_insert(t);
        }
    }
    for (key, v) in c.iter_mut() {
        if matches!(key.as_str(), "sherds" | "minecraft:pot_decorations")
            && let Some(four) = pot_sides(v)
        {
            *v = pot_sides_as(&four, stamp);
            continue;
        }
        match v {
            Tag::Compound(c) => as_read_by(c, stamp, notes),
            Tag::List(l) => l.iter_mut().filter_map(Tag::as_compound_mut).for_each(|c| as_read_by(c, stamp, notes)),
            _ => {}
        }
    }
}

/// The first `DataVersion` whose arrows and tridents say what they are once they are picked up under one name (in 1.20.3).
const FIRST_PICKED_UP: i32 = 3685;

/// One thing a suspicious stew does: by its number until 1.20.1, by its name since.
fn stew_effect_up(e: &Compound) -> Option<Tag> {
    let (name, lasts) = match e.get("id").and_then(Tag::as_str) {
        Some(name) => (name.to_string(), int(e, "duration")),
        None => (format!("minecraft:{}", EFFECTS.get(usize::try_from(int(e, "EffectId")? - 1).ok()?)?), int(e, "EffectDuration")),
    };
    Some(Tag::Compound(Compound::from([("id".to_string(), Tag::String(name)), ("duration".to_string(), Tag::Int(lasts.unwrap_or(160) as i32))])))
}

fn stew_effect_down(e: &Compound) -> Option<Compound> {
    let n = EFFECTS.iter().position(|x| Some(*x) == e.get("id").and_then(Tag::as_str).map(strip_ns))?;
    let lasts = int(e, "duration").unwrap_or(160) as i32;
    Some(Compound::from([("EffectId".to_string(), Tag::Byte(n as i8 + 1)), ("EffectDuration".to_string(), Tag::Int(lasts))]))
}

/// The states an item gives its block, all as text. (Before 1.20.5 a number did too.)
fn states_up(id: &str, states: &Compound) -> Compound {
    let block = mctk_mapping::newest_java().and_then(|r| r.blocks.get(id));
    let text = |k: &str, v: &Tag| match v.as_i64() {
        Some(n) if block.and_then(|b| b.properties.get(k)).is_some_and(|p| p.iter().any(|x| x == "true")) => Tag::String((n != 0).to_string()),
        Some(n) => Tag::String(n.to_string()),
        None => v.clone(),
    };
    states.iter().map(|(k, v)| (k.clone(), text(k, v))).collect()
}

/// The bees in a hive that is an item, in the other form.
fn bees_to(bees: &Tag, to: crate::java_entities::Form, notes: &mut Notes) -> Option<Tag> {
    let (was, now) = if to == crate::java_entities::Form::Modern { ("Bees", "bees") } else { ("bees", "Bees") };
    let mut hive = Compound::from([(was.to_string(), bees.clone())]);
    crate::java_entities::bees(&mut hive, to, &mut |bee| crate::java_entities::carried_fields(bee, to, notes));
    hive.shift_remove(now)
}

/// The buckets with an animal in them, and what they say of it: beside the item until 1.20.4, in a component since.
const ANIMAL_BUCKETS: [&str; 6] = ["pufferfish_bucket", "salmon_bucket", "cod_bucket", "tropical_fish_bucket", "axolotl_bucket", "tadpole_bucket"];
const IN_A_BUCKET: [&str; 10] = ["NoAI", "Silent", "NoGravity", "Glowing", "Invulnerable", "Health", "Age", "Variant", "HuntingCooldown", "BucketVariantTag"];

/// The axolotls by number, and the patterns of small and of large tropical fish.
const AXOLOTLS: [&str; 5] = ["lucy", "wild", "gold", "cyan", "blue"];
const FISH: [[&str; 6]; 2] = [["kob", "sunstreak", "snooper", "dasher", "brinely", "spotty"], ["flopper", "stripey", "glitter", "blockfish", "betty", "clayfish"]];

/// What the animal in a bucket and the picture of a painting look like has components of its own since 1.21.5.
pub(crate) fn looks_up(id: &str, comps: &mut Compound) {
    let id = strip_ns(id);
    let from = if id == "painting" { "minecraft:entity_data" } else { "minecraft:bucket_entity_data" };
    let Some(Tag::Compound(held)) = comps.get_mut(from) else { return };
    let named = |all: &[&str], n: i64| s(usize::try_from(n).ok().and_then(|n| all.get(n)).unwrap_or(&all[0]));
    let looks = match id {
        "painting" => vec![("painting/variant", held.shift_remove("variant"))],
        "salmon_bucket" => vec![("salmon/size", held.shift_remove("type"))],
        "axolotl_bucket" => vec![("axolotl/variant", held.shift_remove("Variant").and_then(|v| Some(named(&AXOLOTLS, v.as_i64()?))))],
        "tropical_fish_bucket" => match held.shift_remove("BucketVariantTag").and_then(|v| v.as_i64()) {
            Some(n) => vec![
                ("tropical_fish/pattern", Some(named(&FISH[usize::from(n & 255 == 1)], n >> 8 & 255))),
                ("tropical_fish/base_color", Some(named(&DYES, n >> 16 & 255))),
                ("tropical_fish/pattern_color", Some(named(&DYES, n >> 24 & 255))),
            ],
            None => return,
        },
        _ => return,
    };
    if held.keys().all(|k| k == "id") {
        comps.shift_remove(from);
    }
    comps.extend(looks.into_iter().filter_map(|(k, v)| Some((format!("minecraft:{k}"), v?))));
}

/// The number that a tropical fish had until 1.21.4: `part` of it is what the component `key` says.
fn fish_down(key: &str, part: &str) -> i64 {
    let place = |all: &[&str]| all.iter().position(|x| *x == part).map(|n| n as i64);
    match key {
        "minecraft:tropical_fish/pattern" => FISH.iter().zip(0..).find_map(|(kind, large)| Some(large | place(kind)? << 8)),
        "minecraft:tropical_fish/base_color" => place(&DYES).map(|n| n << 16),
        _ => place(&DYES).map(|n| n << 24),
    }
    .unwrap_or(0)
}

/// Which blocks something breaks or stands on in adventure mode, one of them: `name[state]{nbt}` until 1.20.4, each part by itself since.
fn block_rule_up(text: &str) -> Tag {
    let name = text.split(['[', '{']).next().unwrap_or_default().trim();
    let mut rule = Compound::from([("blocks".to_string(), s(name))]);
    if let Some((_, rest)) = text.split_once('[')
        && let Some((states, _)) = rest.split_once(']')
    {
        let states = states.split(',').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.trim().to_string(), s(v.trim()))).collect();
        rule.insert("state".into(), Tag::Compound(states));
    }
    if let (Some(from), Some(to)) = (text.find('{'), text.rfind('}'))
        && from < to
    {
        rule.insert("nbt".into(), s(&text[from..=to]));
    }
    Tag::Compound(rule)
}

/// The rules in one line each, as until 1.20.4. None when no line is left: without a rule it is the same as with an empty list, which 1.20.5 and later
/// do not take.
fn block_rules_down(rules: &Tag, notes: &mut Notes) -> Option<Tag> {
    let one = std::slice::from_ref(rules);
    let each: Vec<&Tag> = match rules.get("predicates").unwrap_or(rules) {
        Tag::List(l) => l.iter().collect(),
        _ => one.iter().collect(),
    };
    let mut out = Vec::new();
    for rule in each {
        let names: Vec<&str> = match rule.get("blocks") {
            Some(Tag::List(l)) => l.iter().filter_map(Tag::as_str).collect(),
            name => name.and_then(Tag::as_str).into_iter().collect(),
        };
        let states: Vec<String> = rule.get("state").and_then(Tag::as_compound).into_iter().flatten().filter_map(|(k, v)| Some(format!("{k}={}", v.as_str()?))).collect();
        let states = if states.is_empty() { String::new() } else { format!("[{}]", states.join(",")) };
        let nbt = rule.get("nbt").and_then(Tag::as_str).unwrap_or_default();
        if names.is_empty() {
            notes.add("a rule for adventure mode that names no block does not exist before 1.20.5");
        }
        out.extend(names.iter().map(|name| Tag::String(format!("{name}{states}{nbt}"))));
    }
    (!out.is_empty()).then(|| list_of(out, TagType::String))
}

/// What an item says about the block it becomes, made when it says nothing yet.
fn held_in(tag: &mut Compound) -> &mut Compound {
    let held = tag.entry("BlockEntityTag".into()).or_insert_with(|| Tag::Compound(Compound::new()));
    if held.as_compound().is_none() {
        *held = Tag::Compound(Compound::new());
    }
    held.as_compound_mut().expect("compound")
}

/// Converts one classic item stack. Empty stacks (`{}`) are returned unchanged.
pub fn item_up(stack: &Compound, notes: &mut Notes) -> Compound {
    let Some(id) = stack.get("id").and_then(Tag::as_str) else {
        return stack.clone();
    };
    let mut out = Compound::new();
    out.insert("id".into(), s(id));
    out.insert("count".into(), Tag::Int(int(stack, "Count").or(int(stack, "count")).unwrap_or(1) as i32));
    if let Some(slot) = stack.get("Slot") {
        out.insert("Slot".into(), slot.clone());
    }
    let Some(tag) = stack.get("tag").and_then(Tag::as_compound) else {
        return out;
    };

    let mut comps = Compound::new();
    let mut custom = Compound::new();
    let mut animal = Compound::new();
    let mut potion = Compound::new();
    let book = matches!(strip_ns(id), "written_book" | "writable_book");
    let mut book_content = Compound::new();
    let mut hide_flags = 0i64;
    let mut lore_done = false;
    for (k, v) in tag {
        match (k.as_str(), v) {
            ("Damage", _) => {
                if int(tag, "Damage").unwrap_or(0) > 0 {
                    comps.insert("minecraft:damage".into(), Tag::Int(int(tag, "Damage").unwrap_or(0) as i32));
                }
            }
            ("RepairCost", _) => {
                comps.insert("minecraft:repair_cost".into(), Tag::Int(v.as_i64().unwrap_or(0) as i32));
            }
            ("Unbreakable", _) => {
                if v.as_i64().unwrap_or(0) != 0 {
                    comps.insert("minecraft:unbreakable".into(), Tag::Compound(Compound::new()));
                }
            }
            ("HideFlags", _) => hide_flags = v.as_i64().unwrap_or(0),
            ("CustomModelData", _) => {
                let n = v.as_i64().unwrap_or(0) as f32;
                comps.insert(
                    "minecraft:custom_model_data".into(),
                    Tag::Compound(Compound::from([("floats".to_string(), list_of(vec![Tag::Float(n)], TagType::Float))])),
                );
            }
            ("display", Tag::Compound(d)) => {
                if let Some(name) = d.get("Name").and_then(Tag::as_str) {
                    comps.insert("minecraft:custom_name".into(), json_to_nbt(name));
                }
                if let Some(Tag::List(l)) = d.get("Lore") {
                    let lines = l.iter().filter_map(Tag::as_str).map(json_to_nbt).collect();
                    comps.insert("minecraft:lore".into(), mixed_list(lines));
                    lore_done = true;
                }
                if let Some(c) = d.get("color") {
                    comps.insert("minecraft:dyed_color".into(), c.clone());
                }
                if let Some(c) = d.get("MapColor") {
                    comps.insert("minecraft:map_color".into(), c.clone());
                }
            }
            ("Enchantments", _) => {
                comps.insert("minecraft:enchantments".into(), enchants_up(v, notes));
            }
            ("StoredEnchantments", _) => {
                comps.insert("minecraft:stored_enchantments".into(), enchants_up(v, notes));
            }
            ("Potion", _) => {
                potion.insert("potion".into(), v.clone());
            }
            ("CustomPotionColor", _) => {
                potion.insert("custom_color".into(), v.clone());
            }
            ("CustomPotionEffects", _) => {
                potion.insert("custom_effects".into(), potion_effects_up(v));
            }
            ("custom_potion_effects", _) => {
                potion.insert("custom_effects".into(), v.clone());
            }
            ("Effects" | "effects", Tag::List(l)) if strip_ns(id) == "suspicious_stew" => {
                let effs = l.iter().filter_map(Tag::as_compound).filter_map(stew_effect_up).collect();
                comps.insert("minecraft:suspicious_stew_effects".into(), list_of(effs, TagType::Compound));
            }
            // (What a compass points to is put together below. On any other item these names are somebody's own.)
            ("LodestonePos" | "LodestoneDimension" | "LodestoneTracked", _) if strip_ns(id) == "compass" => {}
            ("instrument", Tag::String(_)) if strip_ns(id) == "goat_horn" => {
                comps.insert("minecraft:instrument".into(), v.clone());
            }
            ("Recipes", Tag::List(_)) if strip_ns(id) == "knowledge_book" => {
                comps.insert("minecraft:recipes".into(), v.clone());
            }
            ("CanDestroy" | "CanPlaceOn", Tag::List(l)) => {
                let mut rules: Vec<Tag> = l.iter().filter_map(Tag::as_str).map(block_rule_up).collect();
                let rules = if rules.len() == 1 { rules.pop() } else { (!rules.is_empty()).then(|| list_of(rules, TagType::Compound)) };
                let key = if k == "CanDestroy" { "minecraft:can_break" } else { "minecraft:can_place_on" };
                comps.extend(rules.map(|r| (key.to_string(), r)));
            }
            ("Items", Tag::List(l)) if id.ends_with("bundle") => {
                let items = l.iter().filter_map(Tag::as_compound).map(|c| Tag::Compound(item_up(c, notes))).collect();
                comps.insert("minecraft:bundle_contents".into(), list_of(items, TagType::Compound));
            }
            ("BlockStateTag", Tag::Compound(states)) => {
                comps.insert("minecraft:block_state".into(), Tag::Compound(states_up(id, states)));
            }
            ("Trim", _) => {
                comps.insert("minecraft:trim".into(), v.clone());
            }
            ("SkullOwner", _) => match profile_up(v) {
                Some(p) => {
                    comps.insert("minecraft:profile".into(), p);
                }
                None => {
                    custom.insert(k.clone(), v.clone());
                }
            },
            ("Fireworks", Tag::Compound(f)) => {
                let mut o = Compound::new();
                if let Some(fl) = f.get("Flight") {
                    o.insert("flight_duration".into(), Tag::Byte(fl.as_i64().unwrap_or(1) as i8));
                }
                let ex = f
                    .get("Explosions")
                    .and_then(Tag::as_list)
                    .into_iter()
                    .flat_map(List::iter)
                    .filter_map(Tag::as_compound)
                    .map(|e| Tag::Compound(explosion_up(e)))
                    .collect();
                o.insert("explosions".into(), list_of(ex, TagType::Compound));
                comps.insert("minecraft:fireworks".into(), Tag::Compound(o));
            }
            ("Explosion", Tag::Compound(e)) => {
                comps.insert("minecraft:firework_explosion".into(), Tag::Compound(explosion_up(e)));
            }
            ("map", _) => {
                comps.insert("minecraft:map_id".into(), Tag::Int(v.as_i64().unwrap_or(0) as i32));
            }
            ("BlockEntityTag", Tag::Compound(b)) => {
                for (bk, bv) in b {
                    match (bk.as_str(), bv) {
                        ("Items", _) => {
                            comps.insert("minecraft:container".into(), container_up(bv, notes));
                        }
                        ("Patterns", Tag::List(l)) => {
                            comps.insert("minecraft:banner_patterns".into(), crate::java_entities::patterns_up(l));
                        }
                        ("sherds", Tag::List(_)) => {
                            comps.insert("minecraft:pot_decorations".into(), bv.clone());
                        }
                        ("Bees", _) => {
                            comps.extend(bees_to(bv, crate::java_entities::Form::Modern, notes).map(|b| ("minecraft:bees".to_string(), b)));
                        }
                        // (What color a shield has. A banner is its color itself.)
                        ("Base", _) if strip_ns(id) == "shield" => {
                            if let Some(dye) = bv.as_i64().and_then(|n| DYES.get(usize::try_from(n).ok()?).copied()) {
                                comps.insert("minecraft:base_color".into(), s(dye));
                            }
                        }
                        _ => {
                            if bk != "id" {
                                notes.add(kept_aside(bk));
                            }
                            held_in(&mut custom).insert(bk.clone(), bv.clone());
                        }
                    }
                }
            }
            ("ChargedProjectiles", Tag::List(l)) => {
                let items = l.iter().filter_map(Tag::as_compound).map(|c| Tag::Compound(item_up(c, notes))).collect();
                comps.insert("minecraft:charged_projectiles".into(), list_of(items, TagType::Compound));
            }
            ("Charged", _) => {}
            ("AttributeModifiers", _) => {
                comps.insert("minecraft:attribute_modifiers".into(), modifiers_up(v, notes));
            }
            ("title" | "author" | "generation" | "pages" | "resolved", _) if book => {
                book_content.insert(k.clone(), v.clone());
            }
            // (Which mob an egg is for, and what that is like. A frame, a stand and a painting need not say what they are.)
            ("EntityTag", Tag::Compound(e)) if e.contains_key("id") || matches!(strip_ns(id), "item_frame" | "glow_item_frame" | "armor_stand" | "painting") => {
                let mut mob = e.clone();
                mob.entry("id".into()).or_insert_with(|| s(id));
                crate::java_entities::carried_fields(&mut mob, crate::java_entities::Form::Modern, notes);
                comps.insert("minecraft:entity_data".into(), Tag::Compound(mob));
            }
            (key, _) if IN_A_BUCKET.contains(&key) && ANIMAL_BUCKETS.contains(&strip_ns(id)) => {
                animal.insert(k.clone(), v.clone());
            }
            _ => {
                custom.insert(k.clone(), v.clone());
            }
        }
    }
    let _ = lore_done;

    if !animal.is_empty() {
        comps.insert("minecraft:bucket_entity_data".into(), Tag::Compound(animal));
    }
    looks_up(id, &mut comps);
    if strip_ns(id) == "compass" && (tag.contains_key("LodestonePos") || tag.contains_key("LodestoneDimension")) {
        let mut tracker = Compound::new();
        if let (Some(Tag::Compound(p)), Some(dimension)) = (tag.get("LodestonePos"), tag.get("LodestoneDimension"))
            && let [Some(x), Some(y), Some(z)] = ["X", "Y", "Z"].map(|k| int(p, k))
        {
            let target = Compound::from([("pos".to_string(), Tag::IntArray(vec![x as i32, y as i32, z as i32])), ("dimension".to_string(), dimension.clone())]);
            tracker.insert("target".into(), Tag::Compound(target));
        }
        if int(tag, "LodestoneTracked") == Some(0) {
            tracker.insert("tracked".into(), Tag::Byte(0));
        }
        comps.insert("minecraft:lodestone_tracker".into(), Tag::Compound(tracker));
    }
    if !potion.is_empty() {
        comps.insert("minecraft:potion_contents".into(), Tag::Compound(potion));
    }
    if book {
        let pages = book_content
            .get("pages")
            .and_then(Tag::as_list)
            .into_iter()
            .flat_map(List::iter)
            .filter_map(Tag::as_str)
            .map(|p| {
                let text = if strip_ns(id) == "written_book" { json_to_nbt(p) } else { s(p) };
                filterable(text)
            })
            .collect::<Vec<_>>();
        let mut c = Compound::new();
        if strip_ns(id) == "written_book" {
            if let Some(g) = book_content.get("generation").and_then(Tag::as_i64) {
                c.insert("generation".into(), Tag::Int(g as i32));
            }
            c.insert("pages".into(), list_of(pages, TagType::Compound));
            if let Some(a) = book_content.get("author") {
                c.insert("author".into(), a.clone());
            }
            if let Some(t) = book_content.get("title").and_then(Tag::as_str) {
                c.insert("title".into(), filterable(s(t)));
            }
            if let Some(r) = book_content.get("resolved") {
                c.insert("resolved".into(), r.clone());
            }
            comps.insert("minecraft:written_book_content".into(), Tag::Compound(c));
        } else {
            c.insert("pages".into(), list_of(pages, TagType::Compound));
            comps.insert("minecraft:writable_book_content".into(), Tag::Compound(c));
        }
    }
    if hide_flags != 0 {
        // (32 hides all else that is said of the item as well. Of that, and of a trim, the game names only what is there.)
        let more = crate::java_era::ADDITIONAL_TOOLTIP.iter().map(|n| (32, *n));
        let named = |bit: i64, n: &str| hide_flags & bit != 0 && (![32, 128].contains(&bit) || comps.contains_key(n));
        let hidden: Vec<Tag> = HIDE_FLAGS.iter().copied().chain(more).filter(|(bit, n)| named(*bit, n)).map(|(_, n)| s(n)).collect();
        if !hidden.is_empty() {
            comps.insert(
                "minecraft:tooltip_display".into(),
                Tag::Compound(Compound::from([("hidden_components".to_string(), list_of(hidden, TagType::String))])),
            );
        }
    }
    if !custom.is_empty() {
        comps.insert("minecraft:custom_data".into(), Tag::Compound(custom));
    }
    if !comps.is_empty() {
        out.insert("components".into(), Tag::Compound(comps));
    }
    out
}

// ---- component form -> classic ----------------------------------------------------------

fn enchants_down(tag: &Tag, notes: &mut Notes) -> Tag {
    let map = tag
        .get("levels")
        .and_then(Tag::as_compound)
        .or_else(|| tag.as_compound())
        .cloned()
        .unwrap_or_default();
    let mut list = Vec::new();
    for (id, lvl) in map {
        if id == "minecraft:sweeping_edge" || !matches!(strip_ns(&id), "breach" | "density" | "lunge" | "wind_burst") {
            let old = if id == "minecraft:sweeping_edge" { "minecraft:sweeping".to_string() } else { id };
            list.push(Tag::Compound(Compound::from([
                ("id".to_string(), Tag::String(old)),
                ("lvl".to_string(), Tag::Short(lvl.as_i64().unwrap_or(1) as i16)),
            ])));
        } else {
            notes.add(format!("enchantment {id} does not exist before 1.21"));
        }
    }
    list_of(list, TagType::Compound)
}

fn explosion_down(e: &Compound) -> Compound {
    let mut out = Compound::new();
    let shape = e.get("shape").and_then(Tag::as_str).unwrap_or("small_ball");
    let t = FIREWORK_SHAPES.iter().position(|x| *x == shape).unwrap_or(0);
    out.insert("Type".into(), Tag::Byte(t as i8));
    out.insert("Colors".into(), colors_as_array(e.get("colors")));
    if let Some(f) = e.get("fade_colors") {
        out.insert("FadeColors".into(), colors_as_array(Some(f)));
    }
    if int(e, "has_trail") == Some(1) {
        out.insert("Trail".into(), Tag::Byte(1));
    }
    if int(e, "has_twinkle") == Some(1) {
        out.insert("Flicker".into(), Tag::Byte(1));
    }
    out
}

pub(crate) fn profile_down(p: &Tag) -> Option<Tag> {
    match p {
        Tag::String(n) => Some(Tag::Compound(Compound::from([("Name".to_string(), s(n))]))),
        Tag::Compound(c) => {
            let mut o = Compound::new();
            if let Some(n) = c.get("name") {
                o.insert("Name".into(), n.clone());
            }
            if let Some(i) = c.get("id") {
                o.insert("Id".into(), i.clone());
            }
            if let Some(Tag::List(l)) = c.get("properties") {
                let textures = l
                    .iter()
                    .filter_map(Tag::as_compound)
                    .filter(|t| t.get("name").and_then(Tag::as_str) == Some("textures"))
                    .filter_map(|t| {
                        let mut e = Compound::new();
                        e.insert("Value".into(), t.get("value")?.clone());
                        if let Some(sig) = t.get("signature") {
                            e.insert("Signature".into(), sig.clone());
                        }
                        Some(Tag::Compound(e))
                    })
                    .collect();
                o.insert(
                    "Properties".into(),
                    Tag::Compound(Compound::from([("textures".to_string(), list_of(textures, TagType::Compound))])),
                );
            }
            Some(Tag::Compound(o))
        }
        _ => None,
    }
}

fn modifiers_down(list: &Tag, notes: &mut Notes) -> Tag {
    let mut out = Vec::new();
    for m in list.as_list().into_iter().flat_map(List::iter).filter_map(Tag::as_compound) {
        let Some(ty) = m.get("type").and_then(Tag::as_str) else { continue };
        let Some(old) = attribute_down(ty) else {
            notes.add(format!("attribute {ty} does not exist before 1.21"));
            continue;
        };
        let id = m.get("id").and_then(Tag::as_str).unwrap_or("minecraft:modifier");
        let op = m
            .get("operation")
            .and_then(Tag::as_str)
            .and_then(|o| OPERATIONS.iter().position(|x| *x == o))
            .unwrap_or(0);
        let mut o = Compound::new();
        o.insert("AttributeName".into(), Tag::String(old));
        o.insert("Name".into(), s(id));
        o.insert("Amount".into(), Tag::Double(m.get("amount").and_then(Tag::as_f64).unwrap_or(0.0)));
        o.insert("Operation".into(), Tag::Int(op as i32));
        o.insert("UUID".into(), Tag::IntArray(id_to_uuid(id)));
        if let Some(slot) = m.get("slot").and_then(Tag::as_str) {
            if slot != "any" {
                o.insert("Slot".into(), s(slot));
            }
        }
        out.push(Tag::Compound(o));
    }
    list_of(out, TagType::Compound)
}

fn container_down(list: &Tag, notes: &mut Notes) -> Tag {
    let items = list
        .as_list()
        .into_iter()
        .flat_map(List::iter)
        .filter_map(Tag::as_compound)
        .filter_map(|e| {
            let item = e.get("item")?.as_compound()?;
            let mut stack = item_down(item, notes);
            let slot = int(e, "slot").unwrap_or(0);
            let mut with_slot = Compound::from([("Slot".to_string(), Tag::Byte(slot as i8))]);
            with_slot.append(&mut stack);
            Some(Tag::Compound(with_slot))
        })
        .collect();
    list_of(items, TagType::Compound)
}

/// Converts one component-form item stack to the classic form. Empty stacks are unchanged.
pub fn item_down(stack: &Compound, notes: &mut Notes) -> Compound {
    let Some(id) = stack.get("id").and_then(Tag::as_str) else {
        return stack.clone();
    };
    let mut out = Compound::new();
    out.insert("id".into(), s(id));
    out.insert("Count".into(), Tag::Byte(int(stack, "count").unwrap_or(1).clamp(0, 127) as i8));
    if let Some(slot) = stack.get("Slot") {
        out.insert("Slot".into(), slot.clone());
    }
    let Some(comps) = stack.get("components").and_then(Tag::as_compound) else {
        return out;
    };

    let mut tag = Compound::new();
    let mut display = Compound::new();
    let mut hide = 0i64;
    for (k, v) in comps {
        match k.as_str() {
            "minecraft:damage" => {
                tag.insert("Damage".into(), Tag::Int(v.as_i64().unwrap_or(0) as i32));
            }
            "minecraft:repair_cost" => {
                tag.insert("RepairCost".into(), Tag::Int(v.as_i64().unwrap_or(0) as i32));
            }
            "minecraft:unbreakable" => {
                tag.insert("Unbreakable".into(), Tag::Byte(1));
            }
            "minecraft:tooltip_display" => {
                for h in v.get("hidden_components").and_then(Tag::as_list).into_iter().flat_map(List::iter) {
                    if let Some(name) = h.as_str() {
                        match HIDE_FLAGS.iter().find(|(_, n)| *n == name) {
                            Some((bit, _)) => hide |= bit,
                            None if crate::java_era::ADDITIONAL_TOOLTIP.contains(&name) => hide |= 32,
                            None => notes.add(format!("hidden tooltip {name} does not exist before 1.21")),
                        }
                    }
                }
            }
            "minecraft:custom_model_data" => {
                let n = v
                    .get("floats")
                    .and_then(Tag::as_list)
                    .and_then(|l| l.get(0))
                    .and_then(Tag::as_f64)
                    .or_else(|| v.as_f64())
                    .unwrap_or(0.0);
                tag.insert("CustomModelData".into(), Tag::Int(n as i32));
            }
            "minecraft:custom_name" => {
                display.insert("Name".into(), Tag::String(nbt_to_json(v)));
            }
            "minecraft:lore" => {
                let lines = v.as_list().into_iter().flat_map(List::iter).map(|t| match unwrap_str(t) {
                    Some(text) => Tag::String(nbt_to_json(&Tag::String(text.to_string()))),
                    None => Tag::String(nbt_to_json(t)),
                });
                display.insert("Lore".into(), list_of(lines.collect(), TagType::String));
            }
            "minecraft:dyed_color" => {
                let rgb = v.get("rgb").cloned().unwrap_or_else(|| v.clone());
                display.insert("color".into(), rgb);
            }
            "minecraft:map_color" => {
                display.insert("MapColor".into(), v.clone());
            }
            "minecraft:enchantments" => {
                tag.insert("Enchantments".into(), enchants_down(v, notes));
            }
            "minecraft:stored_enchantments" => {
                tag.insert("StoredEnchantments".into(), enchants_down(v, notes));
            }
            "minecraft:potion_contents" => {
                if let Some(p) = v.get("potion") {
                    tag.insert("Potion".into(), p.clone());
                }
                if let Some(c) = v.get("custom_color") {
                    tag.insert("CustomPotionColor".into(), c.clone());
                }
                if let Some(Tag::List(l)) = v.get("custom_effects") {
                    // (Both ways it was written. `as_read_by` leaves the one a version reads.)
                    let known = l.iter().filter_map(Tag::as_compound).filter_map(|e| Some((Tag::Compound(e.clone()), Tag::Compound(effect_down(e, notes)?))));
                    let (named, numbered) = known.unzip();
                    tag.insert("custom_potion_effects".into(), list_of(named, TagType::Compound));
                    tag.insert("CustomPotionEffects".into(), list_of(numbered, TagType::Compound));
                }
            }
            "minecraft:trim" => {
                tag.insert("Trim".into(), v.clone());
            }
            "minecraft:profile" => {
                if let Some(p) = profile_down(v) {
                    tag.insert("SkullOwner".into(), p);
                }
            }
            "minecraft:fireworks" => {
                let mut f = Compound::new();
                if let Some(d) = v.get("flight_duration") {
                    f.insert("Flight".into(), Tag::Byte(d.as_i64().unwrap_or(1) as i8));
                }
                let ex = v
                    .get("explosions")
                    .and_then(Tag::as_list)
                    .into_iter()
                    .flat_map(List::iter)
                    .filter_map(Tag::as_compound)
                    .map(|e| Tag::Compound(explosion_down(e)))
                    .collect();
                f.insert("Explosions".into(), list_of(ex, TagType::Compound));
                tag.insert("Fireworks".into(), Tag::Compound(f));
            }
            "minecraft:firework_explosion" => {
                if let Some(e) = v.as_compound() {
                    tag.insert("Explosion".into(), Tag::Compound(explosion_down(e)));
                }
            }
            "minecraft:map_id" => {
                tag.insert("map".into(), Tag::Int(v.as_i64().unwrap_or(0) as i32));
            }
            "minecraft:container" => {
                let items = container_down(v, notes);
                held_in(&mut tag).insert("Items".into(), items);
            }
            "minecraft:banner_patterns" => {
                if let Some(l) = v.as_list() {
                    let patterns = crate::java_entities::patterns_down(l, notes);
                    held_in(&mut tag).insert("Patterns".into(), patterns);
                }
            }
            "minecraft:base_color" => {
                if let Some(n) = DYES.iter().position(|d| Some(*d) == v.as_str()) {
                    held_in(&mut tag).insert("Base".into(), Tag::Int(n as i32));
                }
            }
            "minecraft:charged_projectiles" => {
                let items = v
                    .as_list()
                    .into_iter()
                    .flat_map(List::iter)
                    .filter_map(Tag::as_compound)
                    .map(|c| Tag::Compound(item_down(c, notes)))
                    .collect::<Vec<_>>();
                if !items.is_empty() {
                    tag.insert("Charged".into(), Tag::Byte(1));
                }
                tag.insert("ChargedProjectiles".into(), list_of(items, TagType::Compound));
            }
            "minecraft:attribute_modifiers" => {
                if let Some(list) = v.as_list().map(|_| v).or_else(|| v.get("modifiers")) {
                    tag.insert("AttributeModifiers".into(), modifiers_down(list, notes));
                }
            }
            "minecraft:written_book_content" => {
                let pages = v
                    .get("pages")
                    .and_then(Tag::as_list)
                    .into_iter()
                    .flat_map(List::iter)
                    .filter_map(|p| p.get("raw").or(Some(p)))
                    .map(|raw| Tag::String(nbt_to_json(raw)))
                    .collect();
                tag.insert("pages".into(), list_of(pages, TagType::String));
                if let Some(t) = v.get("title") {
                    let title = t.get("raw").unwrap_or(t);
                    tag.insert("title".into(), s(unwrap_str(title).unwrap_or("")));
                }
                for k in ["author", "generation", "resolved"] {
                    if let Some(x) = v.get(k) {
                        tag.insert(k.into(), x.clone());
                    }
                }
            }
            "minecraft:writable_book_content" => {
                let pages = v
                    .get("pages")
                    .and_then(Tag::as_list)
                    .into_iter()
                    .flat_map(List::iter)
                    .filter_map(|p| unwrap_str(p.get("raw").unwrap_or(p)).map(s))
                    .collect();
                tag.insert("pages".into(), list_of(pages, TagType::String));
            }
            "minecraft:custom_data" => {
                for (ck, cv) in v.as_compound().into_iter().flatten() {
                    match (ck.as_str(), cv) {
                        // (The rest of what a box said, beside what it holds.)
                        ("BlockEntityTag", Tag::Compound(rest)) => {
                            let held = held_in(&mut tag);
                            for (bk, bv) in rest {
                                held.entry(bk.clone()).or_insert_with(|| bv.clone());
                                notes.take_back(&kept_aside(bk));
                            }
                        }
                        _ => {
                            tag.insert(ck.clone(), cv.clone());
                        }
                    }
                }
            }
            "minecraft:entity_data" => {
                let mut mob = v.as_compound().cloned().unwrap_or_default();
                mob.extend(comps.get("minecraft:painting/variant").map(|v| ("variant".to_string(), v.clone())));
                crate::java_entities::carried_fields(&mut mob, crate::java_entities::Form::Classic, notes);
                tag.insert("EntityTag".into(), Tag::Compound(mob));
            }
            "minecraft:painting/variant" if !comps.contains_key("minecraft:entity_data") => {
                let mut own = Compound::from([("id".to_string(), s(id)), ("variant".to_string(), v.clone())]);
                crate::java_entities::also_by_old_names(&mut own);
                tag.insert("EntityTag".into(), Tag::Compound(own));
            }
            "minecraft:painting/variant" => {}
            "minecraft:bucket_entity_data" => {
                tag.extend(v.as_compound().into_iter().flatten().map(|(k, v)| (k.clone(), v.clone())));
            }
            "minecraft:axolotl/variant" => {
                let n = AXOLOTLS.iter().position(|a| Some(*a) == v.as_str()).unwrap_or(0);
                tag.insert("Variant".into(), Tag::Int(n as i32));
            }
            "minecraft:tropical_fish/pattern" | "minecraft:tropical_fish/base_color" | "minecraft:tropical_fish/pattern_color" => {
                let fish = int(&tag, "BucketVariantTag").unwrap_or(0) | fish_down(k, v.as_str().unwrap_or(""));
                tag.insert("BucketVariantTag".into(), Tag::Int(fish as i32));
            }
            "minecraft:lodestone_tracker" => {
                let target = v.get("target");
                if let Some(Tag::IntArray(p)) = target.and_then(|t| t.get("pos"))
                    && let [x, y, z] = p[..]
                {
                    tag.insert("LodestonePos".into(), Tag::Compound(Compound::from([("X", x), ("Y", y), ("Z", z)].map(|(k, v)| (k.to_string(), Tag::Int(v))))));
                }
                if let Some(d) = target.and_then(|t| t.get("dimension")) {
                    tag.insert("LodestoneDimension".into(), d.clone());
                }
                tag.insert("LodestoneTracked".into(), Tag::Byte(v.get("tracked").and_then(Tag::as_i64).unwrap_or(1) as i8));
            }
            "minecraft:instrument" if v.as_str().is_some() => {
                tag.insert("instrument".into(), v.clone());
            }
            "minecraft:recipes" => {
                tag.insert("Recipes".into(), v.clone());
            }
            "minecraft:can_break" => {
                tag.extend(block_rules_down(v, notes).map(|rules| ("CanDestroy".to_string(), rules)));
            }
            "minecraft:can_place_on" => {
                tag.extend(block_rules_down(v, notes).map(|rules| ("CanPlaceOn".to_string(), rules)));
            }
            "minecraft:bundle_contents" => {
                let items = v.as_list().into_iter().flat_map(List::iter).filter_map(Tag::as_compound).map(|c| Tag::Compound(item_down(c, notes))).collect();
                tag.insert("Items".into(), list_of(items, TagType::Compound));
            }
            // (Both ways it was written, as for potions.)
            "minecraft:suspicious_stew_effects" => {
                let effs = || v.as_list().into_iter().flat_map(List::iter).filter_map(Tag::as_compound);
                tag.insert("effects".into(), v.clone());
                tag.insert("Effects".into(), list_of(effs().filter_map(stew_effect_down).map(Tag::Compound).collect(), TagType::Compound));
            }
            "minecraft:block_state" => {
                tag.insert("BlockStateTag".into(), v.clone());
            }
            "minecraft:pot_decorations" => {
                if let Some(four) = pot_sides(v) {
                    held_in(&mut tag).insert("sherds".into(), pot_sides_as(&four, LAST_POT_LISTS));
                }
            }
            "minecraft:bees" => {
                let bees = bees_to(v, crate::java_entities::Form::Classic, notes);
                held_in(&mut tag).extend(bees.map(|b| ("Bees".to_string(), b)));
            }
            other => notes.add(format!("item component {other} does not exist before 1.20.5")),
        }
    }
    if hide != 0 {
        tag.insert("HideFlags".into(), Tag::Int(hide as i32));
    }
    if !display.is_empty() {
        tag.insert("display".into(), Tag::Compound(display));
    }
    if !tag.is_empty() {
        out.insert("tag".into(), Tag::Compound(tag));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(snbt_fields: Vec<(&str, Tag)>) -> Compound {
        snbt_fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    }

    fn sword() -> Compound {
        let display = Compound::from([
            ("Name".to_string(), s(r#"{"text":"Blade","color":"red","italic":false}"#)),
            (
                "Lore".to_string(),
                list_of(vec![s(r#"{"text":"first line"}"#), s(r#"{"text":"second","color":"blue"}"#)], TagType::String),
            ),
        ]);
        let ench = list_of(
            vec![
                Tag::Compound(Compound::from([("id".to_string(), s("minecraft:sharpness")), ("lvl".to_string(), Tag::Short(3))])),
                Tag::Compound(Compound::from([("id".to_string(), s("minecraft:sweeping")), ("lvl".to_string(), Tag::Short(2))])),
            ],
            TagType::Compound,
        );
        let tag = Compound::from([
            ("Damage".to_string(), Tag::Int(5)),
            ("Unbreakable".to_string(), Tag::Byte(1)),
            ("HideFlags".to_string(), Tag::Int(4)),
            ("CustomModelData".to_string(), Tag::Int(7)),
            ("display".to_string(), Tag::Compound(display)),
            ("Enchantments".to_string(), ench),
            ("MyMod".to_string(), Tag::Int(9)),
        ]);
        stack(vec![
            ("Slot", Tag::Byte(0)),
            ("id", s("minecraft:diamond_sword")),
            ("Count", Tag::Byte(1)),
            ("tag", Tag::Compound(tag)),
        ])
    }

    #[test]
    fn sword_matches_what_the_game_produced() {
        let mut notes = Notes::default();
        let up = item_up(&sword(), &mut notes);
        assert_eq!(up.get("count"), Some(&Tag::Int(1)));
        assert!(up.get("Count").is_none() && up.get("tag").is_none());
        let c = up.get("components").and_then(Tag::as_compound).unwrap();
        assert_eq!(c.get("minecraft:damage"), Some(&Tag::Int(5)));
        assert_eq!(c.get("minecraft:unbreakable"), Some(&Tag::Compound(Compound::new())));
        let ench = c.get("minecraft:enchantments").and_then(Tag::as_compound).unwrap();
        assert_eq!(ench.get("minecraft:sharpness"), Some(&Tag::Int(3)));
        assert_eq!(ench.get("minecraft:sweeping_edge"), Some(&Tag::Int(2)));
        let hidden = c.get("minecraft:tooltip_display").unwrap().get("hidden_components").unwrap();
        assert_eq!(hidden.as_list().unwrap().get(0), Some(&s("minecraft:unbreakable")));
        let model = c.get("minecraft:custom_model_data").unwrap().get("floats").unwrap();
        assert_eq!(model.as_list().unwrap().get(0), Some(&Tag::Float(7.0)));
        // Unknown tag entries are kept as custom data.
        assert_eq!(c.get("minecraft:custom_data").unwrap().get("MyMod"), Some(&Tag::Int(9)));
    }

    #[test]
    fn what_an_item_may_break_and_stand_on_changes_form() {
        let rules = |names: &[&str]| list_of(names.iter().map(|n| s(n)).collect(), TagType::String);
        let tag = Compound::from([
            ("CanDestroy".to_string(), rules(&["minecraft:stone"])),
            ("CanPlaceOn".to_string(), rules(&["#minecraft:logs", "minecraft:furnace[facing=north,lit=true]{Lock:\"a\"}"])),
        ]);
        let old = stack(vec![("id", s("minecraft:torch")), ("Count", Tag::Byte(1)), ("tag", Tag::Compound(tag.clone()))]);
        let up = item_up(&old, &mut Notes::default());
        let has = |key: &str| up.get("components").and_then(|c| c.get(key)).cloned().unwrap();
        assert_eq!(has("minecraft:can_break"), Tag::Compound(stack(vec![("blocks", s("minecraft:stone"))])));
        let place = has("minecraft:can_place_on");
        let furnace = place.as_list().unwrap().get(1).unwrap();
        assert_eq!(furnace.get("blocks"), Some(&s("minecraft:furnace")));
        assert_eq!(furnace.get("state").and_then(|t| t.get("lit")), Some(&s("true")));
        assert_eq!(furnace.get("nbt"), Some(&s("{Lock:\"a\"}")));
        let mut notes = Notes::default();
        assert_eq!(item_down(&up, &mut notes).get("tag"), Some(&Tag::Compound(tag)));
        assert!(notes.0.is_empty(), "{notes:?}");
    }

    /// A box with a name, a banner and a shield: through the newer form and back, and what the newer form is.
    #[test]
    fn what_an_item_says_about_its_block_stays_together() {
        let there_and_back = |id: &str, held: Vec<(&str, Tag)>| {
            let tag = Compound::from([("BlockEntityTag".to_string(), Tag::Compound(stack(held.clone())))]);
            let mut notes = Notes::default();
            let up = item_up(&stack(vec![("id", s(id)), ("Count", Tag::Byte(1)), ("tag", Tag::Compound(tag))]), &mut notes);
            let down = item_down(&up, &mut notes);
            let back = down.get("tag").and_then(|t| t.get("BlockEntityTag")).and_then(Tag::as_compound).cloned().unwrap();
            assert_eq!(back.len(), held.len(), "{id} {back:?}");
            held.iter().for_each(|(k, v)| assert_eq!(back.get(*k), Some(v), "{id} {k}"));
            up.get("components").and_then(Tag::as_compound).cloned().unwrap()
        };
        let diamonds = stack(vec![("Slot", Tag::Byte(3)), ("id", s("minecraft:diamond")), ("Count", Tag::Byte(64))]);
        let items = list_of(vec![Tag::Compound(diamonds)], TagType::Compound);
        for rest in [vec![("id", s("minecraft:shulker_box"))], vec![("CustomName", s("\"Ores\"")), ("Lock", s("key"))]] {
            let up = there_and_back("minecraft:red_shulker_box", [rest.clone(), vec![("Items", items.clone())]].concat());
            assert_eq!(up.get("minecraft:container").and_then(Tag::as_list).map(List::len), Some(1));
            there_and_back("minecraft:chest", [vec![("Items", items.clone())], rest].concat());
        }
        let stripe = |color: i32, code: &str| Tag::Compound(stack(vec![("Color", Tag::Int(color)), ("Pattern", s(code))]));
        let patterns = list_of(vec![stripe(14, "cr"), stripe(0, "bo")], TagType::Compound);
        let banner = there_and_back("minecraft:blue_banner", vec![("Patterns", patterns.clone())]);
        let first = banner.get("minecraft:banner_patterns").and_then(Tag::as_list).and_then(|l| l.get(0)).unwrap();
        assert_eq!((first.get("color"), first.get("pattern")), (Some(&s("red")), Some(&s("minecraft:cross"))));
        assert!(!banner.contains_key("minecraft:custom_data"));
        // What has no component is put aside, which is said until it is back.
        let mut notes = Notes::default();
        let command = stack(vec![("BlockEntityTag", Tag::Compound(stack(vec![("Command", s("say hi"))])))]);
        let block = stack(vec![("id", s("minecraft:command_block")), ("Count", Tag::Byte(1)), ("tag", Tag::Compound(command))]);
        let up = item_up(&block, &mut notes);
        assert_eq!(notes.0.keys().collect::<Vec<_>>(), ["item block entity data Command (kept in custom_data)"]);
        assert!(item_down(&up, &mut notes) == block && notes.0.is_empty(), "{notes:?}");
        let shield = there_and_back("minecraft:shield", vec![("Base", Tag::Int(11)), ("Patterns", patterns)]);
        assert_eq!(shield.get("minecraft:base_color"), Some(&s("blue")));
        // (Data of somebody's own that only has the same name.)
        let own = stack(vec![("BlockEntityTag", Tag::Int(1))]);
        let comps = stack(vec![("minecraft:custom_data", Tag::Compound(own)), ("minecraft:base_color", s("red"))]);
        let down = item_down(&stack(vec![("id", s("minecraft:shield")), ("count", Tag::Int(1)), ("components", Tag::Compound(comps))]), &mut Notes::default());
        assert_eq!(down.get("tag").and_then(|t| t.get("BlockEntityTag")).and_then(|b| b.get("Base")), Some(&Tag::Int(14)));
    }

    #[test]
    fn sword_round_trips() {
        let mut notes = Notes::default();
        let up = item_up(&sword(), &mut notes);
        let down = item_down(&up, &mut notes);
        let orig = sword();
        assert_eq!(down.get("Count"), orig.get("Count"));
        assert_eq!(down.get("Slot"), orig.get("Slot"));
        let (a, b) = (down.get("tag").unwrap(), orig.get("tag").unwrap());
        for k in ["Damage", "Unbreakable", "HideFlags", "CustomModelData", "MyMod", "Enchantments"] {
            assert_eq!(a.get(k), b.get(k), "{k}");
        }
        let (da, db) = (a.get("display").unwrap(), b.get("display").unwrap());
        // JSON text compares by value, not by key order.
        let name = |d: &Tag| serde_json::from_str::<serde_json::Value>(d.get("Name").and_then(Tag::as_str).unwrap()).unwrap();
        assert_eq!(name(da), name(db));
        assert!(notes.0.is_empty(), "{notes:?}");
    }

    #[test]
    fn firework_colors_change_between_array_and_list() {
        let explosion = Compound::from([
            ("Type".to_string(), Tag::Byte(1)),
            ("Colors".to_string(), Tag::IntArray(vec![16711680, 255])),
            ("Flicker".to_string(), Tag::Byte(1)),
        ]);
        let tag = Compound::from([(
            "Fireworks".to_string(),
            Tag::Compound(Compound::from([
                ("Flight".to_string(), Tag::Byte(2)),
                ("Explosions".to_string(), list_of(vec![Tag::Compound(explosion)], TagType::Compound)),
            ])),
        )]);
        let rocket = stack(vec![("id", s("minecraft:firework_rocket")), ("Count", Tag::Byte(16)), ("tag", Tag::Compound(tag))]);
        let mut notes = Notes::default();
        let up = item_up(&rocket, &mut notes);
        let fw = up.get("components").unwrap().get("minecraft:fireworks").unwrap();
        let ex = fw.get("explosions").unwrap().as_list().unwrap().get(0).unwrap();
        assert_eq!(ex.get("shape"), Some(&s("large_ball")));
        assert_eq!(ex.get("colors").unwrap().as_list().unwrap().len(), 2);
        assert_eq!(ex.get("has_twinkle"), Some(&Tag::Byte(1)));
        let down = item_down(&up, &mut notes);
        let ex = down.get("tag").unwrap().get("Fireworks").unwrap().get("Explosions").unwrap().as_list().unwrap().get(0).unwrap().clone();
        assert_eq!(ex.get("Colors"), Some(&Tag::IntArray(vec![16711680, 255])));
    }

    /// What got a place of its own on an item since goes there and comes back: compasses, horns, bundles, stews, hives, pots and states.
    #[test]
    fn compasses_bundles_stews_hives_and_pots_change_form() {
        let compounds = |l: Vec<Vec<(&str, Tag)>>| list_of(l.into_iter().map(|c| Tag::Compound(stack(c))).collect(), TagType::Compound);
        let place = Tag::Compound(stack(vec![("X", Tag::Int(4)), ("Y", Tag::Int(64)), ("Z", Tag::Int(-9))]));
        let names = |l: [&str; 4]| list_of(l.into_iter().map(|n| s(&format!("minecraft:{n}"))).collect(), TagType::String);
        let sides = ["brick", "heart_pottery_sherd", "brick", "prize_pottery_sherd"];
        let bee = Tag::Compound(stack(vec![("id", s("minecraft:bee")), ("HivePos", place.clone())]));
        let held = |fields: Vec<(&str, Tag)>| ("BlockEntityTag", Tag::Compound(stack(fields)));
        for (id, tag, component) in [
            ("compass", vec![("LodestonePos", place.clone()), ("LodestoneDimension", s("minecraft:the_nether")), ("LodestoneTracked", Tag::Byte(0))], "lodestone_tracker"),
            ("goat_horn", vec![("instrument", s("minecraft:sing_goat_horn"))], "instrument"),
            ("bundle", vec![("Items", compounds(vec![vec![("id", s("minecraft:bread")), ("Count", Tag::Byte(3))]]))], "bundle_contents"),
            ("suspicious_stew", vec![("Effects", compounds(vec![vec![("EffectId", Tag::Byte(16)), ("EffectDuration", Tag::Int(100))]]))], "suspicious_stew_effects"),
            ("light", vec![("BlockStateTag", Tag::Compound(stack(vec![("level", s("7"))])))], "block_state"),
            ("knowledge_book", vec![("Recipes", names(["bread", "stick", "torch", "bow"]))], "recipes"),
            ("decorated_pot", vec![held(vec![("sherds", names(sides))])], "pot_decorations"),
            ("bee_nest", vec![held(vec![("Bees", compounds(vec![vec![("EntityData", bee), ("TicksInHive", Tag::Int(9)), ("MinOccupationTicks", Tag::Int(600))]]))])], "bees"),
        ] {
            let mut notes = Notes::default();
            let before = stack(vec![("id", s(&format!("minecraft:{id}"))), ("Count", Tag::Byte(1)), ("tag", Tag::Compound(stack(tag)))]);
            let up = item_up(&before, &mut notes);
            let there = up.get("components").and_then(Tag::as_compound).unwrap();
            assert_eq!(there.keys().collect::<Vec<_>>(), [&format!("minecraft:{component}")]);
            let mut down = item_down(&up, &mut notes);
            as_read_by(&mut down, 3465, &mut notes);
            assert_eq!(down, before);
            assert!(notes.0.is_empty(), "{notes:?}");
        }
        // A hive's states by number, as the game itself wrote them.
        let hive = stack(vec![("id", s("minecraft:beehive")), ("tag", Tag::Compound(stack(vec![("BlockStateTag", Tag::Compound(stack(vec![("honey_level", Tag::Int(5))])))])))]);
        let up = item_up(&hive, &mut Notes::default());
        assert_eq!(up.get("components").and_then(|c| c.get("minecraft:block_state")).and_then(|b| b.get("honey_level")), Some(&s("5")));

        // The sides of a pot by their names since 26.3, in a block and in an item in a box.
        let mut pot = stack(vec![("sherds", names(sides)), ("Items", compounds(vec![vec![("components", Tag::Compound(stack(vec![("minecraft:pot_decorations", names(sides))])))]]))]);
        let lists = pot.clone();
        as_read_by(&mut pot, 5023, &mut Notes::default());
        let inner = |c: &Compound| c.get("Items").and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(|i| i.get("components")).and_then(|c| c.get("minecraft:pot_decorations")).cloned().unwrap();
        for sides in [pot.get("sherds").unwrap(), &inner(&pot)] {
            let on = |side: &str| sides.get(side).and_then(|t| t.get("id")).and_then(Tag::as_str).unwrap();
            assert_eq!(["back", "left", "right", "front"].map(on), ["minecraft:brick", "minecraft:heart_pottery_sherd", "minecraft:brick", "minecraft:prize_pottery_sherd"]);
        }
        as_read_by(&mut pot, 4903, &mut Notes::default());
        assert_eq!(pot, lists);
    }

    /// Buckets, paintings, frames and eggs say what they hold as the game reads it, and it comes back.
    #[test]
    fn what_an_item_says_of_a_mob_changes_form_and_comes_back() {
        let comp = |fields: Vec<(&str, Tag)>| Tag::Compound(stack(fields));
        let sword = |now: bool| comp(vec![("id", s("minecraft:iron_sword")), if now { ("count", Tag::Int(1)) } else { ("Count", Tag::Byte(1)) }]);
        // (An orange large fish with a red pattern.)
        let fish = 1 | 2 << 8 | 1 << 16 | 14 << 24;
        for (id, tag, now) in [
            ("tropical_fish_bucket", vec![("BucketVariantTag", Tag::Int(fish))], vec![("minecraft:tropical_fish/pattern", s("glitter")), ("minecraft:tropical_fish/base_color", s("orange")), ("minecraft:tropical_fish/pattern_color", s("red"))]),
            ("axolotl_bucket", vec![("Variant", Tag::Int(3)), ("Health", Tag::Float(9.0))], vec![("minecraft:bucket_entity_data", comp(vec![("Health", Tag::Float(9.0))])), ("minecraft:axolotl/variant", s("cyan"))]),
            ("cod_bucket", vec![("NoAI", Tag::Byte(1))], vec![("minecraft:bucket_entity_data", comp(vec![("NoAI", Tag::Byte(1))]))]),
            // (A version before 1.19 reads the other name.)
            ("painting", vec![("EntityTag", comp(vec![("id", s("minecraft:painting")), ("variant", s("minecraft:wasteland")), ("Motive", s("minecraft:wasteland"))]))], vec![("minecraft:painting/variant", s("minecraft:wasteland"))]),
            ("item_frame", vec![("EntityTag", comp(vec![("Invisible", Tag::Byte(1)), ("id", s("minecraft:item_frame"))]))], vec![("minecraft:entity_data", comp(vec![("Invisible", Tag::Byte(1)), ("id", s("minecraft:item_frame"))]))]),
        ] {
            let mut notes = Notes::default();
            let before = stack(vec![("id", s(&format!("minecraft:{id}"))), ("Count", Tag::Byte(1)), ("tag", comp(tag))]);
            let up = item_up(&before, &mut notes);
            assert_eq!(up.get("components"), Some(&comp(now)));
            assert_eq!(item_down(&up, &mut notes), before);
            assert!(notes.0.is_empty(), "{notes:?}");
        }
        // (An item that is what it places need not say so. Water holds nothing.)
        let part = |id: &str, tag: Vec<(&str, Tag)>, key: &str| item_up(&stack(vec![("id", s(id)), ("Count", Tag::Byte(1)), ("tag", comp(tag))]), &mut Notes::default()).get("components").and_then(|c| c.get(key)).cloned();
        assert_eq!(part("minecraft:armor_stand", vec![("EntityTag", comp(vec![("Small", Tag::Byte(1))]))], "minecraft:entity_data").and_then(|e| e.get("id").cloned()), Some(s("minecraft:armor_stand")));
        assert_eq!(part("minecraft:water_bucket", vec![("Age", Tag::Int(1))], "minecraft:custom_data"), Some(comp(vec![("Age", Tag::Int(1))])));
        // A zombie with a name and a sword.
        let zombie = vec![("id", s("minecraft:zombie")), ("CustomName", s(r#"{"text":"Bob"}"#)), ("HandItems", list_of(vec![sword(false), comp(vec![])], TagType::Compound))];
        let egg = stack(vec![("id", s("minecraft:zombie_spawn_egg")), ("Count", Tag::Byte(1)), ("tag", comp(vec![("EntityTag", comp(zombie))]))]);
        let up = item_up(&egg, &mut Notes::default());
        let mob = up.get("components").and_then(|c| c.get("minecraft:entity_data")).unwrap();
        assert_eq!((mob.get("CustomName"), mob.get("equipment").and_then(|e| e.get("mainhand"))), (Some(&s("Bob")), Some(&sword(true))));
        let down = item_down(&up, &mut Notes::default());
        let mob = down.get("tag").and_then(|t| t.get("EntityTag")).unwrap();
        assert_eq!((mob.get("CustomName"), mob.get("HandItems").and_then(Tag::as_list).and_then(|l| l.get(0))), (Some(&s(r#"{"text":"Bob"}"#)), Some(&sword(false))));
        // Who rides it too, and a painting that says more than its picture.
        let riders = list_of(vec![comp(vec![("id", s("minecraft:skeleton")), ("HandItems", list_of(vec![sword(false), comp(vec![])], TagType::Compound))])], TagType::Compound);
        let egg = stack(vec![("id", s("minecraft:spider_spawn_egg")), ("Count", Tag::Byte(1)), ("tag", comp(vec![("EntityTag", comp(vec![("id", s("minecraft:spider")), ("Passengers", riders)]))]))]);
        let up = item_up(&egg, &mut Notes::default());
        let rider = |e: &Tag| e.get("Passengers").and_then(Tag::as_list).and_then(|l| l.get(0)).cloned().unwrap();
        assert_eq!(rider(up.get("components").and_then(|c| c.get("minecraft:entity_data")).unwrap()).get("equipment").and_then(|e| e.get("mainhand")), Some(&sword(true)));
        let down = item_down(&up, &mut Notes::default());
        assert_eq!(rider(down.get("tag").and_then(|t| t.get("EntityTag")).unwrap()).get("HandItems").and_then(Tag::as_list).and_then(|l| l.get(0)), Some(&sword(false)));
        let more = comp(vec![("minecraft:painting/variant", s("minecraft:kebab")), ("minecraft:entity_data", comp(vec![("id", s("minecraft:painting")), ("Invulnerable", Tag::Byte(1))]))]);
        let down = item_down(&stack(vec![("id", s("minecraft:painting")), ("count", Tag::Int(1)), ("components", more)]), &mut Notes::default());
        let said = down.get("tag").and_then(|t| t.get("EntityTag")).unwrap();
        assert_eq!(["variant", "Motive", "Invulnerable"].map(|k| said.get(k).is_some()), [true; 3]);
    }

    /// The game dresses the mob of an egg and lays what the egg says over it: a list too much takes the bow away, one too few gives it back.
    #[test]
    fn an_egg_says_of_hands_and_armor_what_it_said() {
        let comp = |fields: Vec<(&str, Tag)>| Tag::Compound(stack(fields));
        let helmet = |now: bool| comp(vec![("id", s("minecraft:leather_helmet")), if now { ("count", Tag::Int(1)) } else { ("Count", Tag::Byte(1)) }]);
        let none = || comp(vec![]);
        let stacks = |all: Vec<Tag>| list_of(all, TagType::Compound);
        let egg = |says: (&str, Tag)| stack(vec![("id", s("minecraft:skeleton_spawn_egg")), ("Count", Tag::Byte(1)), ("tag", comp(vec![("EntityTag", comp(vec![("id", s("minecraft:skeleton")), says]))]))]);
        let there_and_back = |egg: Compound, key: &str| {
            let up = item_up(&egg, &mut Notes::default());
            let now = up.get("components").and_then(|c| c.get("minecraft:entity_data")?.get(key)).is_some();
            let down = item_down(&up, &mut Notes::default());
            let said = down.get("tag").and_then(|t| t.get("EntityTag")).and_then(Tag::as_compound).unwrap();
            (now, said.keys().filter(|k| *k != "id").map(String::as_str).collect::<Vec<_>>().join(" "))
        };
        assert_eq!(there_and_back(egg(("ArmorItems", stacks(vec![none(), none(), none(), helmet(false)]))), "equipment"), (true, "ArmorItems".into()));
        assert_eq!(there_and_back(egg(("HandItems", stacks(vec![none(), none()]))), "HandItems"), (true, "HandItems".into()));
        // The same of an egg of 1.20.5 to 1.21.4, whose items are components already.
        let of_1_21 = |says: (&str, Tag)| {
            let mut egg = stack(vec![("id", s("minecraft:skeleton_spawn_egg")), ("count", Tag::Int(1)), ("components", comp(vec![("minecraft:entity_data", comp(vec![("id", s("minecraft:skeleton")), says]))]))]);
            crate::java_era::era_up_item(&mut egg);
            let mob = egg.get("components").and_then(|c| c.get("minecraft:entity_data")).and_then(Tag::as_compound).unwrap();
            mob.keys().filter(|k| *k != "id").map(String::as_str).collect::<Vec<_>>().join(" ")
        };
        assert_eq!([of_1_21(("ArmorItems", stacks(vec![none(), none(), none(), helmet(true)]))), of_1_21(("HandItems", stacks(vec![none(), none()])))], ["equipment", "HandItems"]);
    }

    /// The game reads a rule about a block that it does not know as one for every block, so each has the name of the version, or is not there.
    #[test]
    fn rules_for_adventure_mode_name_blocks_as_the_version_does() {
        let rules = |l: &[&str]| list_of(l.iter().map(|t| s(t)).collect(), TagType::String);
        let shears = |l: &[&str]| stack(vec![("id", s("minecraft:shears")), ("Count", Tag::Byte(1)), ("tag", Tag::Compound(stack(vec![("CanDestroy", rules(l))])))]);
        let named = |item: Compound, version: &str| {
            let (mut item, mut notes) = (Tag::Compound(item), Notes::default());
            name_items(&mut item, &mctk_registry::builtin::java(version).unwrap(), &mut notes);
            (item, notes.0.len())
        };
        let up = item_up(&shears(&["minecraft:grass", "chain[axis=y]", "#minecraft:logs", "mod:thing"]), &mut Notes::default());
        let (now, missed) = named(up.clone(), "26.3");
        let blocks: Vec<_> = now.get("components").and_then(|c| c.get("minecraft:can_break")).and_then(Tag::as_list).unwrap().iter().filter_map(|r| r.get("blocks")?.as_str()).collect();
        assert_eq!((blocks, missed), (vec!["minecraft:short_grass", "minecraft:iron_chain", "#minecraft:logs", "mod:thing"], 0));
        // And down: by the older names, without what is not there yet.
        let Tag::Compound(now) = now else { unreachable!() };
        let (then, missed) = named(item_down(&now, &mut Notes::default()), "1.20.1");
        assert_eq!((then.get("tag").and_then(|t| t.get("CanDestroy")), missed), (Some(&rules(&["minecraft:grass", "minecraft:chain[axis=y]", "#minecraft:logs", "mod:thing"])), 0));
        let new = stack(vec![("blocks", rules(&["minecraft:pale_oak_log", "minecraft:oak_log"]))]);
        let axe = |rule: Compound| stack(vec![("id", s("minecraft:iron_axe")), ("count", Tag::Int(1)), ("components", Tag::Compound(stack(vec![("minecraft:can_break", Tag::Compound(rule))])))]);
        let (then, missed) = named(item_down(&axe(new), &mut Notes::default()), "1.21.1");
        assert_eq!((then.get("tag").and_then(|t| t.get("CanDestroy")), missed), (Some(&rules(&["minecraft:oak_log"])), 1));
        let (then, missed) = named(axe(stack(vec![("blocks", s("minecraft:pale_oak_log"))])), "1.21.5");
        assert!(then.get("components").and_then(|c| c.get("minecraft:can_break")).is_some() && missed == 0);
        let (then, missed) = named(item_down(&axe(stack(vec![("blocks", s("minecraft:pale_oak_log"))])), &mut Notes::default()), "1.21.1");
        assert_eq!((then.get("tag"), missed), (None, 1));
        // A tag needs no namespace. Before 1.13 a block that has another one's name of then stands there under it.
        assert_eq!(named(shears(&["#logs", "minecraft:cauldron", "minecraft:water_cauldron"]), "1.16.5"), (Tag::Compound(shears(&["#logs", "minecraft:cauldron"])), 0));
        let four = shears(&["minecraft:pumpkin", "stone_slab", "minecraft:stone_stairs", "minecraft:purple_shulker_box"]);
        assert_eq!((named(four.clone(), "1.12.2"), named(four, "1.8.9").1), ((Tag::Compound(shears(&["minecraft:pumpkin", "stone_slab", "minecraft:stone_stairs", "minecraft:purple_shulker_box"])), 0), 1));
        // (What was empty before is somebody's own.)
        let own = stack(vec![("tag", Tag::Compound(Compound::new())), ("components", Tag::Compound(Compound::new()))]);
        assert_eq!(named(own.clone(), "1.21.5"), (Tag::Compound(own), 0));
        // (One without any block cannot be said in a line, and is no empty list.)
        let down = item_down(&axe(stack(vec![("state", Tag::Compound(stack(vec![("axis", s("y"))])))])), &mut Notes::default());
        assert!(!down.get("tag").and_then(Tag::as_compound).is_some_and(|t| t.contains_key("CanDestroy")));
    }

    /// What a tooltip leaves out has a bit each, and one bit is for all else that is said of an item: of that the game names what is there.
    #[test]
    fn what_a_tooltip_leaves_out_goes_there_and_back() {
        let there_and_back = |id: &str, bits: i32, more: Vec<(&str, Tag)>| {
            let mut tag = stack(more);
            tag.insert("HideFlags".into(), Tag::Int(bits));
            let mut notes = Notes::default();
            let up = item_up(&stack(vec![("id", s(id)), ("Count", Tag::Byte(1)), ("tag", Tag::Compound(tag))]), &mut notes);
            let hidden = up.get("components").and_then(|c| c.get("minecraft:tooltip_display")?.get("hidden_components")?.as_list().cloned());
            let hidden: Vec<String> = hidden.iter().flat_map(List::iter).filter_map(|n| n.as_str().map(|n| strip_ns(n).to_string())).collect();
            let down = item_down(&up, &mut notes);
            assert!(notes.0.is_empty(), "{notes:?}");
            (hidden.join(" "), down.get("tag").and_then(|t| t.get("HideFlags")).and_then(Tag::as_i64).unwrap_or(0))
        };
        assert_eq!(there_and_back("minecraft:potion", 33, vec![("Potion", s("minecraft:water"))]), ("enchantments potion_contents".to_string(), 33));
        assert_eq!(there_and_back("minecraft:stick", 32 + 128 + 4, vec![]), ("unbreakable".to_string(), 4));
        let trim = stack(vec![("pattern", s("minecraft:coast")), ("material", s("minecraft:gold"))]);
        assert_eq!(there_and_back("minecraft:iron_boots", 128, vec![("Trim", Tag::Compound(trim))]), ("trim".to_string(), 128));
    }

    /// An item can say what its block will be like: a sign on both sides since 1.20, and a spawner with each mob in a box since 1.18.
    #[test]
    fn what_an_item_says_of_its_block_is_as_the_version_reads_it() {
        let line = |t: &str| Tag::String(format!(r#"{{"text":"{t}"}}"#));
        let side = stack(vec![("messages", list_of(["one", "two", "", ""].map(line).to_vec(), TagType::String))]);
        let zombie = Tag::Compound(stack(vec![("id", s("minecraft:zombie"))]));
        let boxed = Tag::Compound(stack(vec![("entity", zombie.clone())]));
        let of = |held: Vec<(&str, Tag)>| stack(vec![("tag", Tag::Compound(stack(vec![("BlockEntityTag", Tag::Compound(stack(held)))])))]);
        let as_of = |mut item: Compound, stamp: i32| {
            as_read_by(&mut item, stamp, &mut Notes::default());
            item.get("tag").and_then(|t| t.get("BlockEntityTag")).and_then(Tag::as_compound).cloned().unwrap()
        };
        let sign = of(vec![("front_text", Tag::Compound(side))]);
        let then = as_of(sign.clone(), 2586);
        assert_eq!((then.get("Text1"), then.get("Text2"), then.contains_key("front_text")), (Some(&line("one")), Some(&line("two")), false));
        assert!(as_of(sign, 3465).contains_key("front_text"));
        let spawner = of(vec![("SpawnData", boxed.clone())]);
        assert_eq!(as_of(spawner.clone(), 2586).get("SpawnData"), Some(&zombie));
        assert_eq!([as_of(spawner, 3465).get("SpawnData"), as_of(of(vec![("SpawnData", zombie)]), 3465).get("SpawnData")], [Some(&boxed); 2]);
    }

    /// Effects are said by number until 1.20.1 and by name since: a version gets the one it reads, also from another version of the same form.
    #[test]
    fn a_version_gets_the_effects_it_reads() {
        let effect = Tag::Compound(stack(vec![("id", s("minecraft:speed")), ("amplifier", Tag::Byte(1)), ("duration", Tag::Int(90))]));
        let effects = list_of(vec![effect], TagType::Compound);
        let contents = Tag::Compound(stack(vec![("custom_effects", effects.clone())]));
        let potion = stack(vec![("id", s("minecraft:potion")), ("count", Tag::Int(1)), ("components", Tag::Compound(stack(vec![("minecraft:potion_contents", contents)])))]);
        let stew = stack(vec![("id", s("minecraft:suspicious_stew")), ("tag", Tag::Compound(stack(vec![("effects", effects.clone())])))]);
        let mut notes = Notes::default();
        let mut mob = stack(vec![("active_effects", effects.clone()), ("HandItems", list_of(vec![Tag::Compound(item_down(&potion, &mut notes)), Tag::Compound(stew)], TagType::Compound))]);
        let look = |mob: &Compound| {
            let said = |i: usize, key: &str| mob.get("HandItems").and_then(Tag::as_list).and_then(|l| l.get(i)).and_then(|i| i.get("tag")).and_then(|t| t.get(key)).is_some();
            [mob.contains_key("active_effects"), said(0, "custom_potion_effects"), said(1, "effects"), mob.contains_key("ActiveEffects"), said(0, "CustomPotionEffects"), said(1, "Effects")]
        };
        as_read_by(&mut mob, 3700, &mut notes);
        assert_eq!(look(&mob), [true, true, true, false, false, false]);
        as_read_by(&mut mob, 3465, &mut notes);
        assert_eq!(look(&mob), [false, false, false, true, true, true]);
        assert_eq!(mob.get("ActiveEffects").and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(|e| e.get("Id")), Some(&Tag::Byte(1)));
        // (And up again: the copy of the host in a newer `level.dat`.)
        as_read_by(&mut mob, 3700, &mut notes);
        assert_eq!(look(&mob), [true, true, true, false, false, false]);
        assert_eq!(mob.get("active_effects").and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(|e| e.get("id")), Some(&s("minecraft:speed")));
        assert!(notes.0.is_empty(), "{notes:?}");
    }

    #[test]
    fn a_thrown_trident_keeps_what_it_is() {
        let thrown = |key: &str| stack(vec![("id", s("minecraft:trident")), (key, Tag::Compound(stack(vec![("id", s("minecraft:trident")), ("Count", Tag::Byte(1))])))]);
        for (from, stamp, to) in [("Trident", 5023, "item"), ("Trident", 3465, "Trident"), ("item", 3465, "Trident"), ("item", 3700, "item")] {
            let mut mob = thrown(from);
            as_read_by(&mut mob, stamp, &mut Notes::default());
            assert_eq!(mob, thrown(to), "{from} {stamp}");
        }
    }

    /// A name that means something on one item is somebody's own on any other.
    #[test]
    fn own_tags_with_a_known_name_stay_together() {
        let parts = |id: &str, tag: Compound| {
            let up = item_up(&stack(vec![("id", s(id)), ("Count", Tag::Byte(1)), ("tag", Tag::Compound(tag))]), &mut Notes::default());
            up.get("components").cloned().unwrap()
        };
        for (id, tag) in [
            ("minecraft:stick", stack(vec![("instrument", Tag::Int(4)), ("Mine", Tag::Int(7))])),
            ("minecraft:paper", stack(vec![("Recipes", Tag::Int(3))])),
            ("minecraft:stone", stack(vec![("LodestonePos", Tag::Int(1)), ("LodestoneTracked", Tag::Byte(0))])),
        ] {
            assert_eq!(parts(id, tag.clone()), Tag::Compound(stack(vec![("minecraft:custom_data", Tag::Compound(tag))])), "{id}");
        }
        assert!(parts("minecraft:goat_horn", stack(vec![("instrument", s("minecraft:ponder_goat_horn"))])).get("minecraft:instrument").is_some());
    }

    /// Two bonuses to the same thing stay two.
    #[test]
    fn modifiers_of_1_13_to_1_15_keep_their_ids() {
        let bonus = |most: i64| {
            Tag::Compound(stack(vec![
                ("AttributeName", s("generic.attackDamage")),
                ("Name", s("bonus")),
                ("Amount", Tag::Double(2.0)),
                ("Operation", Tag::Int(0)),
                ("UUIDMost", Tag::Long(most)),
                ("UUIDLeast", Tag::Long(0x1112131415161718)),
            ]))
        };
        let tag = stack(vec![("AttributeModifiers", list_of(vec![bonus(0x0102030405060708), bonus(-1)], TagType::Compound))]);
        let mut notes = Notes::default();
        let up = item_up(&stack(vec![("id", s("minecraft:stick")), ("Count", Tag::Byte(1)), ("tag", Tag::Compound(tag))]), &mut notes);
        let list = up.get("components").and_then(|c| c.get("minecraft:attribute_modifiers")).and_then(Tag::as_list).unwrap();
        let ids: Vec<_> = list.iter().map(|m| m.get("id").and_then(Tag::as_str).unwrap()).collect();
        assert_eq!(ids, ["minecraft:01020304-0506-0708-1112-131415161718", "minecraft:ffffffff-ffff-ffff-1112-131415161718"]);
        assert!(list.iter().all(|m| m.get("type") == Some(&s("minecraft:attack_damage"))) && notes.0.is_empty());
    }

    #[test]
    fn uuids_and_attributes() {
        assert_eq!(uuid_to_id(&[1, 2, 3, 4]).unwrap(), "minecraft:00000001-0000-0002-0000-000300000004");
        assert_eq!(id_to_uuid("minecraft:00000001-0000-0002-0000-000300000004"), vec![1, 2, 3, 4]);
        assert_eq!(attribute_up("generic.attack_damage"), "minecraft:attack_damage");
        assert_eq!(attribute_up("horse.jump_strength"), "minecraft:jump_strength");
        assert_eq!(attribute_down("minecraft:spawn_reinforcements").unwrap(), "zombie.spawn_reinforcements");
        assert_eq!(attribute_down("minecraft:scale"), None);
    }

    /// An old map has a color of its own. 26.3 does not know that part and could not read the map with it, also not one in a chest.
    #[test]
    fn a_map_has_no_color_of_its_own_in_26_3() {
        let color = Tag::Compound(stack(vec![("MapColor", Tag::Int(3830373))]));
        let old = stack(vec![("id", s("minecraft:filled_map")), ("Count", Tag::Byte(1)), ("tag", Tag::Compound(stack(vec![("map", Tag::Int(2)), ("display", color)])))]);
        for (version, kept) in [(4325, true), (4903, true), (5023, false)] {
            let up = item_up(&old, &mut Notes::default());
            let mut chest = stack(vec![("Items", list_of(vec![Tag::Compound(up)], TagType::Compound))]);
            as_read_by(&mut chest, version, &mut Notes::default());
            let map = chest.get("Items").and_then(Tag::as_list).and_then(|l| l.get(0)).unwrap();
            let has = |k: &str| map.get("components").is_some_and(|c| c.get(k).is_some());
            assert_eq!((has("minecraft:map_id"), has("minecraft:map_color")), (true, kept), "{version}");
        }
    }

    #[test]
    fn new_only_content_is_dropped_and_counted_going_down() {
        let comps = Compound::from([
            ("minecraft:food".to_string(), Tag::Compound(Compound::new())),
            (
                "minecraft:enchantments".to_string(),
                Tag::Compound(Compound::from([("minecraft:wind_burst".to_string(), Tag::Int(1))])),
            ),
        ]);
        let up = stack(vec![("id", s("minecraft:stick")), ("count", Tag::Int(3)), ("components", Tag::Compound(comps))]);
        let mut notes = Notes::default();
        let down = item_down(&up, &mut notes);
        assert_eq!(down.get("Count"), Some(&Tag::Byte(3)));
        assert_eq!(notes.0.len(), 2, "{notes:?}");
    }

    #[test]
    fn empty_stack_is_untouched() {
        let mut notes = Notes::default();
        assert_eq!(item_up(&Compound::new(), &mut notes), Compound::new());
        assert_eq!(item_down(&Compound::new(), &mut notes), Compound::new());
    }
}
