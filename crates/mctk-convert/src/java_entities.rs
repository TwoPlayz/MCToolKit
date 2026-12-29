//! Block entities and entities between the classic NBT form (1.20.4 and older, checked
//! against 1.20.1) and the modern one (1.21.5 and later, checked against 26.3).
//!
//! The rules were taken from a real 26.3 server upgrading a real 1.20.1 world. Anything a
//! version cannot express is dropped and counted in [`Notes`]; ids the target version does
//! not know make the whole entity or block entity drop.

use mctk_nbt::{Compound, List, Tag, TagType};
use mctk_registry::Registry;

use crate::java_items::{
    DYES, Notes, attribute_down, attribute_of, effect_down, effect_up, id_to_uuid, item_down,
    item_up, s, uuid_to_id,
};
use crate::java_era::era_up_item;
use crate::java_text::{json_to_nbt, mixed_list, nbt_to_json};

/// Which NBT conventions a version uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// Up to 1.20.4: item `tag`, JSON text, `ArmorItems`/`HandItems`.
    Classic,
    /// 1.21.5 and later: item components, NBT text, `equipment`.
    Modern,
}

impl Form {
    /// The form a source world's data is read as, and whether it is the in-between era (1.20.5 to
    /// 1.21.4: item components, but JSON text and `HandItems`/`ArmorItems`), which is first
    /// brought up to the modern form by [`era_up_entity`] and [`era_up_block_entity`].
    pub fn source(data_version: i32) -> Option<(Form, bool)> {
        match data_version {
            ..3837 => Some((Form::Classic, false)),
            3837..4325 => Some((Form::Modern, true)),
            _ => Some((Form::Modern, false)),
        }
    }

    /// The form for a `DataVersion`, or `None` for 1.20.5 – 1.21.4, where items are already
    /// components but text and equipment are still classic.
    pub fn of(data_version: i32) -> Option<Form> {
        match data_version {
            ..3837 => Some(Form::Classic),
            4325.. => Some(Form::Modern),
            _ => None,
        }
    }
}

const HAND_SLOTS: [&str; 2] = ["mainhand", "offhand"];
/// `ArmorItems` order: feet, legs, chest, head.
const ARMOR_SLOTS: [&str; 4] = ["feet", "legs", "chest", "head"];
const DEFAULT_DROP_CHANCE: f64 = 0.085;

const BANNER_PATTERNS: [(&str, &str); 41] = [
    ("b", "base"), ("bs", "stripe_bottom"), ("ts", "stripe_top"), ("ls", "stripe_left"),
    ("rs", "stripe_right"), ("cs", "stripe_center"), ("ms", "stripe_middle"),
    ("drs", "stripe_downright"), ("dls", "stripe_downleft"), ("ss", "small_stripes"),
    ("cr", "cross"), ("sc", "straight_cross"), ("bt", "triangle_bottom"), ("tt", "triangle_top"),
    ("bts", "triangles_bottom"), ("tts", "triangles_top"), ("ld", "diagonal_left"),
    ("rd", "diagonal_up_right"), ("lud", "diagonal_up_left"), ("rud", "diagonal_right"),
    ("mc", "circle"), ("mr", "rhombus"), ("vh", "half_vertical"), ("hh", "half_horizontal"),
    ("vhr", "half_vertical_right"), ("hhb", "half_horizontal_bottom"), ("bo", "border"),
    ("cbo", "curly_border"), ("gra", "gradient"), ("gru", "gradient_up"), ("bri", "bricks"),
    ("glb", "globe"), ("cre", "creeper"), ("sku", "skull"), ("flo", "flower"), ("moj", "mojang"),
    ("pig", "piglin"), ("bl", "square_bottom_left"), ("br", "square_bottom_right"),
    ("tl", "square_top_left"), ("tr", "square_top_right"),
];

fn num(c: &Compound, k: &str) -> Option<i64> {
    c.get(k).and_then(Tag::as_i64)
}

fn list_of(tags: Vec<Tag>, ty: TagType) -> Tag {
    Tag::List(List::from_tags(ty, tags).expect("uniform"))
}

fn is_air(stack: &Compound) -> bool {
    stack.get("id").and_then(Tag::as_str).is_none_or(|i| i == "minecraft:air")
        || num(stack, "Count").or(num(stack, "count")) == Some(0)
}

fn convert_stack(t: &Tag, to: Form, notes: &mut Notes) -> Tag {
    match t.as_compound() {
        Some(c) if to == Form::Modern => Tag::Compound(item_up(c, notes)),
        Some(c) => Tag::Compound(item_down(c, notes)),
        None => t.clone(),
    }
}

/// Converts every stack of a list (keeping each one's `Slot`). What is no stack is left out.
pub(crate) fn convert_stack_list(t: &Tag, to: Form, notes: &mut Notes) -> Tag {
    match t.as_list() {
        Some(l) => list_of(l.iter().filter(|x| x.as_compound().is_some()).map(|x| convert_stack(x, to, notes)).collect(), TagType::Compound),
        None => t.clone(),
    }
}

// ---- text ------------------------------------------------------------------------------

fn text_to(t: &Tag, to: Form) -> Tag {
    match (to, t) {
        (Form::Modern, Tag::String(j)) => json_to_nbt(j),
        (Form::Classic, Tag::String(_)) => Tag::String(nbt_to_json(t)),
        (Form::Classic, other) => Tag::String(nbt_to_json(other)),
        (Form::Modern, other) => other.clone(),
    }
}

fn convert_text_key(c: &mut Compound, key: &str, to: Form) {
    if let Some(t) = c.get(key) {
        let new = text_to(t, to);
        c.insert(key.to_string(), new);
    }
}

fn convert_sign_side(side: &mut Compound, to: Form) {
    for key in ["messages", "filtered_messages"] {
        let Some(Tag::List(l)) = side.get(key) else { continue };
        let lines: Vec<Tag> = l
            .iter()
            .map(|m| match to {
                Form::Modern => text_to(m, to),
                Form::Classic => Tag::String(nbt_to_json(m)),
            })
            .collect();
        let new = match to {
            Form::Modern => mixed_list(lines),
            Form::Classic => list_of(lines, TagType::String),
        };
        side.insert(key.to_string(), new);
    }
}

// ---- 1.20.5 - 1.21.4 -----------------------------------------------------------------------

fn era_up_items(c: &mut Compound, key: &str) {
    match c.get_mut(key) {
        Some(Tag::List(l)) => l.iter_mut().filter_map(Tag::as_compound_mut).for_each(era_up_item),
        Some(Tag::Compound(i)) => era_up_item(i),
        _ => {}
    }
}

/// A block entity of 1.20.5 - 1.21.4 brought to the modern form (text as NBT).
pub fn era_up_block_entity(be: &mut Compound, notes: &mut Notes) {
    bees(be, Form::Modern, &mut |bee| era_up_entity(bee, notes));
    let mut mob = |data: Option<&mut Tag>| {
        if let Some(mob) = data.and_then(|d| d.as_compound_mut()?.get_mut("entity")?.as_compound_mut()) {
            era_up_entity(mob, notes);
        }
    };
    mob(be.get_mut("SpawnData"));
    if let Some(Tag::List(l)) = be.get_mut("SpawnPotentials") {
        l.iter_mut().filter_map(Tag::as_compound_mut).for_each(|p| mob(p.get_mut("data")));
    }
    for key in ["CustomName", "LastOutput"] {
        convert_text_key(be, key, Form::Modern);
    }
    for key in ["Items", "RecordItem", "Book", "item", "ExtraItem"] {
        era_up_items(be, key);
    }
    furnace_up(be);
    for side in ["front_text", "back_text"] {
        if let Some(Tag::Compound(c)) = be.get_mut(side) {
            convert_sign_side(c, Form::Modern);
        }
    }
}

/// An entity of 1.20.5 - 1.21.4 brought to the modern form: text as NBT and `HandItems` and
/// `ArmorItems` as `equipment` (its items are components already).
pub fn era_up_entity(e: &mut Compound, notes: &mut Notes) {
    let id = e.get("id").and_then(Tag::as_str).unwrap_or("").to_string();
    convert_text_key(e, "CustomName", Form::Modern);
    if id == "minecraft:text_display" {
        convert_text_key(e, "text", Form::Modern);
    }
    // (In 1.21 and 1.21.1 `max_health` is `generic.max_health` yet. What a mod adds stays as it is.)
    if let Some(Tag::List(l)) = e.get_mut("attributes") {
        for a in l.iter_mut().filter_map(Tag::as_compound_mut) {
            if let Some(name) = a.get("id").and_then(Tag::as_str).filter(|n| n.starts_with("minecraft:")).map(crate::java_items::attribute_up) {
                a.insert("id".into(), Tag::String(name));
            }
        }
    }
    for key in ["Item", "item", "Trident", "Items", "Inventory", "EnderItems", "HandItems", "ArmorItems", "SaddleItem", "ArmorItem", "DecorItem", "body_armor_item"] {
        era_up_items(e, key);
    }
    for key in ["ShoulderEntityLeft", "ShoulderEntityRight"] {
        if let Some(Tag::Compound(parrot)) = e.get_mut(key) {
            era_up_entity(parrot, notes);
        }
    }
    if let Some(Tag::Compound(offers)) = e.get_mut("Offers") {
        if let Some(Tag::List(recipes)) = offers.get_mut("Recipes") {
            for r in recipes.iter_mut().filter_map(Tag::as_compound_mut) {
                for k in ["buy", "buyB", "sell"] {
                    era_up_items(r, k);
                }
            }
        }
    }
    if let Some(Tag::List(passengers)) = e.get_mut("Passengers") {
        for p in passengers.iter_mut().filter_map(Tag::as_compound_mut) {
            era_up_entity(p, notes);
        }
    }
    if let Some(mount) = e.get_mut("RootVehicle").and_then(|v| v.as_compound_mut()?.get_mut("Entity")?.as_compound_mut()) {
        era_up_entity(mount, notes);
    }
    entity_up(e, &id, false, notes);
}

// ---- block entities ----------------------------------------------------------------------

/// Places that a mob or a block remembers: by three names until 1.20.4, a list of three numbers since.
const PLACES: [(&str, &str); 6] = [
    ("HivePos", "hive_pos"),
    ("FlowerPos", "flower_pos"),
    ("BeamTarget", "beam_target"),
    ("WanderTarget", "wander_target"),
    ("PatrolTarget", "patrol_target"),
    ("ExitPortal", "exit_portal"),
];
/// Places that a mob says in three numbers of its own until 1.21.4, and in a list since.
const LOOSE_PLACES: [([&str; 3], &str); 5] = [
    (["TileX", "TileY", "TileZ"], "block_pos"),
    (["SleepingX", "SleepingY", "SleepingZ"], "sleeping_pos"),
    (["HomePosX", "HomePosY", "HomePosZ"], "home_pos"),
    (["AX", "AY", "AZ"], "anchor_pos"),
    (["BoundX", "BoundY", "BoundZ"], "bound_pos"),
];
/// What some mobs call something until 1.21.4, and since.
const RENAMED_FIELDS: [(&str, &str, &str); 3] =
    [("minecraft:turtle", "HasEgg", "has_egg"), ("minecraft:phantom", "Size", "size"), ("minecraft:vex", "LifeTicks", "life_ticks")];

fn places_up(c: &mut Compound) {
    for (old, new) in PLACES {
        if let Some(Tag::Compound(p)) = c.get(old)
            && let [Some(x), Some(y), Some(z)] = ["X", "Y", "Z"].map(|k| num(p, k))
        {
            c.shift_remove(old);
            c.entry(new.into()).or_insert_with(|| Tag::IntArray(vec![x as i32, y as i32, z as i32]));
        }
    }
}

fn places_down(c: &mut Compound) {
    for (old, new) in PLACES {
        if let Some(Tag::IntArray(p)) = c.get(new)
            && let [x, y, z] = p[..]
        {
            c.shift_remove(new);
            c.insert(old.into(), Tag::Compound(Compound::from([("X", x), ("Y", y), ("Z", z)].map(|(k, v)| (k.to_string(), Tag::Int(v))))));
        }
    }
}

/// The bees in a hive under the names a form has for them, each bee through `each`.
pub(crate) fn bees(hive: &mut Compound, to: Form, each: &mut dyn FnMut(&mut Compound)) {
    let modern = to == Form::Modern;
    let rename = |c: &mut Compound, old: &str, new: &str| {
        let (was, now) = if modern { (old, new) } else { (new, old) };
        if let Some(t) = c.shift_remove(was) {
            c.entry(now.into()).or_insert(t);
        }
    };
    rename(hive, "Bees", "bees");
    let Some(Tag::List(l)) = hive.get_mut(if modern { "bees" } else { "Bees" }) else { return };
    for b in l.iter_mut().filter_map(Tag::as_compound_mut) {
        for (old, new) in [("EntityData", "entity_data"), ("TicksInHive", "ticks_in_hive"), ("MinOccupationTicks", "min_ticks_in_hive")] {
            rename(b, old, new);
        }
        if let Some(Tag::Compound(bee)) = b.get_mut(if modern { "entity_data" } else { "EntityData" }) {
            each(bee);
        }
    }
}

/// Takes the lists out of what an egg says of its mob that say on purpose that it holds or wears nothing. (The game dresses the mob first and lays
/// the egg's data over it, so this is how a skeleton comes without a bow.) Nothing but the lists can say it, so they are put back afterwards.
pub(crate) fn bare_on_purpose(mob: &mut Compound) -> Compound {
    let bare = |l: &List| l.iter().all(|t| t.as_compound().is_some_and(is_air));
    let mut lists = Compound::new();
    for (key, n) in [("ArmorItems", ARMOR_SLOTS.len()), ("HandItems", HAND_SLOTS.len())] {
        if mob.get(key).and_then(Tag::as_list).is_some_and(bare) {
            mob.shift_remove(key);
            lists.insert(key.into(), list_of(vec![Tag::Compound(Compound::new()); n], TagType::Compound));
        }
    }
    lists
}

/// What an item says of a mob: the bees in a hive that somebody carries, what comes out of an egg, how an armor stand stands.
pub(crate) fn carried_fields(mob: &mut Compound, to: Form, notes: &mut Notes) {
    let id = mob.get("id").and_then(Tag::as_str).unwrap_or("minecraft:bee").to_string();
    held_fields(mob, &id, to, notes);
    if let Some(Tag::List(riders)) = mob.get_mut("Passengers") {
        riders.iter_mut().filter_map(Tag::as_compound_mut).for_each(|rider| carried_fields(rider, to, notes));
    }
    let bare = bare_on_purpose(mob);
    match to {
        Form::Modern => entity_up(mob, &id, true, notes),
        Form::Classic => {
            // (Of what it does not speak it must not speak afterwards either: empty hands would take the bow away.)
            let mut unsaid = Vec::new();
            for (of, armor, hands) in [("equipment", "ArmorItems", "HandItems"), ("drop_chances", "ArmorDropChances", "HandDropChances")] {
                for (key, slots) in [(armor, &ARMOR_SLOTS[..]), (hands, &HAND_SLOTS[..])] {
                    let said = mob.get(of).is_some_and(|c| slots.iter().any(|slot| c.get(slot).is_some()));
                    unsaid.extend((!said && !mob.contains_key(key)).then_some(key));
                }
            }
            entity_down(mob, &id, false, notes);
            unsaid.into_iter().for_each(|key| drop(mob.shift_remove(key)));
            also_by_old_names(mob);
        }
    }
    mob.extend(bare);
}

/// Adds the mobs that a chunk has inside it to `own`, those of its file. One that is in both is the same one: the game moved it out and left it behind.
/// (`mob` gives what an item of the lists holds.)
pub(crate) fn add_inside<T>(own: &mut Vec<T>, inside: impl IntoIterator<Item = T>, mob: impl Fn(&T) -> Option<&Compound>) {
    let id = |t: &T| {
        let c = mob(t)?;
        match c.get("UUID") {
            Some(Tag::IntArray(u)) if u.len() == 4 => Some(u.clone()),
            _ => match crate::legacy_up::uuid_tag(num(c, "UUIDMost")?, num(c, "UUIDLeast")?) {
                Tag::IntArray(u) => Some(u),
                _ => None,
            },
        }
    };
    let there: std::collections::HashSet<Vec<i32>> = own.iter().filter_map(id).collect();
    own.extend(inside.into_iter().filter(|t| id(t).is_none_or(|u| !there.contains(&u))));
}

/// What a donkey carries is counted from 2 until 1.20.4 (before it came its saddle and an armor), and from 0 since.
pub(crate) fn chest_slots(e: &mut Compound, id: &str, by: i8) {
    if let ("minecraft:donkey" | "minecraft:mule" | "minecraft:llama" | "minecraft:trader_llama", Some(Tag::List(l))) = (id, e.get_mut("Items")) {
        for i in l.iter_mut().filter_map(Tag::as_compound_mut) {
            if let Some(n) = num(i, "Slot") {
                i.insert("Slot".into(), Tag::Byte((n as i8).saturating_add(by).max(0)));
            }
        }
    }
}

/// Converts a block entity in place. Returns `false` when the target version has no such
/// block entity.
pub fn block_entity_convert(be: &mut Compound, to: Form, target: &Registry, notes: &mut Notes) -> bool {
    let id = be.get("id").and_then(Tag::as_str).unwrap_or("").to_string();
    if !target.block_entities.contains(&id) {
        notes.add(format!("block entity {id} does not exist in the target version"));
        return false;
    }
    if let Some(items) = be.get("Items") {
        let new = convert_stack_list(items, to, notes);
        be.insert("Items".into(), new);
    }
    for key in ["RecordItem", "Book", "item", "ExtraItem"] {
        if let Some(t) = be.get(key).cloned() {
            if t.as_compound().is_some_and(|c| !is_air(c)) {
                be.insert(key.to_string(), convert_stack(&t, to, notes));
            }
        }
    }
    for key in ["SpawnData", "SpawnPotentials"] {
        spawner_entities(be, key, to, target, notes);
    }
    bees(be, to, &mut |bee| entity_fields(bee, to, target, notes));

    match to {
        Form::Modern => block_entity_up(be),
        Form::Classic => {
            for key in ["CustomName", "LastOutput"] {
                convert_text_key(be, key, to);
            }
            for side in ["front_text", "back_text"] {
                if let Some(Tag::Compound(c)) = be.get_mut(side) {
                    convert_sign_side(c, to);
                }
            }
            also_by_number(be);
            places_down(be);
            be.shift_remove("components");
            be.shift_remove("allow_op_features");
            if let Some(Tag::List(l)) = be.shift_remove("patterns") {
                be.insert("Patterns".into(), patterns_down(&l, notes));
            }
            if let Some(p) = be.shift_remove("profile") {
                if let Some(owner) = crate::java_items::profile_down(&p) {
                    be.insert("SkullOwner".into(), owner);
                }
            }
            if be.contains_key("lit_time_remaining") || be.contains_key("cooking_total_time") {
                for (new, old) in [
                    ("lit_time_remaining", "BurnTime"),
                    ("cooking_time_spent", "CookTime"),
                    ("cooking_total_time", "CookTimeTotal"),
                ] {
                    if let Some(t) = be.shift_remove(new) {
                        be.insert(old.into(), Tag::Short(t.as_i64().unwrap_or(0) as i16));
                    }
                }
                for k in ["lit_total_time", "speed_multiplier"] {
                    be.shift_remove(k);
                }
            }
            if id == "minecraft:jukebox" {
                if let Some(t) = be.shift_remove("ticks_since_song_started") {
                    be.insert("RecordStartTick".into(), Tag::Long(0));
                    be.insert("TickCount".into(), Tag::Long(t.as_i64().unwrap_or(0)));
                    be.insert("IsPlaying".into(), Tag::Byte(1));
                }
            }
        }
    }
    true
}

/// A banner's patterns, each a code and the number of a color until 1.20.4, by name.
pub(crate) fn patterns_up(l: &List) -> Tag {
    let patterns = l
        .iter()
        .filter_map(Tag::as_compound)
        .filter_map(|p| {
            let code = p.get("Pattern")?.as_str()?;
            let name = BANNER_PATTERNS.iter().find(|(c, _)| *c == code)?.1;
            let color = DYES.get(num(p, "Color")? as usize)?;
            Some(Tag::Compound(Compound::from([
                ("color".to_string(), s(color)),
                ("pattern".to_string(), Tag::String(format!("minecraft:{name}"))),
            ])))
        })
        .collect();
    list_of(patterns, TagType::Compound)
}

/// The same back.
pub(crate) fn patterns_down(l: &List, notes: &mut Notes) -> Tag {
    let patterns = l
        .iter()
        .filter_map(Tag::as_compound)
        .filter_map(|p| {
            let name = p.get("pattern")?.as_str()?;
            let bare = name.strip_prefix("minecraft:").unwrap_or(name);
            let Some((code, _)) = BANNER_PATTERNS.iter().find(|(_, n)| *n == bare) else {
                notes.add(format!("banner pattern {name} does not exist before 1.21"));
                return None;
            };
            let color = DYES.iter().position(|d| Some(*d) == p.get("color").and_then(Tag::as_str))?;
            Some(Tag::Compound(Compound::from([
                ("Color".to_string(), Tag::Int(color as i32)),
                ("Pattern".to_string(), s(code)),
            ])))
        })
        .collect();
    list_of(patterns, TagType::Compound)
}

/// How long a furnace still burns and has cooked, by the names since 1.21.5.
fn furnace_up(be: &mut Compound) {
    if be.contains_key("BurnTime") || be.contains_key("CookTimeTotal") {
        let burn = num(be, "BurnTime").unwrap_or(0) as i32;
        be.shift_remove("BurnTime");
        be.insert("lit_time_remaining".into(), Tag::Int(burn));
        be.insert("lit_total_time".into(), Tag::Int(burn));
        if let Some(t) = be.shift_remove("CookTime") {
            be.insert("cooking_time_spent".into(), Tag::Int(t.as_i64().unwrap_or(0) as i32));
        }
        if let Some(t) = be.shift_remove("CookTimeTotal") {
            be.insert("cooking_total_time".into(), Tag::Int(t.as_i64().unwrap_or(0) as i32));
        }
    }
}

/// Brings what a block entity says from the form of 1.20.4 and older to the modern one. (Its items are left to the caller.)
pub(crate) fn block_entity_up(be: &mut Compound) {
    let id = be.get("id").and_then(Tag::as_str).unwrap_or("").to_string();
    if matches!(id.as_str(), "minecraft:sign" | "minecraft:hanging_sign") && !be.contains_key("front_text") {
        crate::legacy_up::sign_sides(be);
    }
    for key in ["CustomName", "LastOutput"] {
        convert_text_key(be, key, Form::Modern);
    }
    for side in ["front_text", "back_text"] {
        if let Some(Tag::Compound(c)) = be.get_mut(side) {
            convert_sign_side(c, Form::Modern);
        }
    }
    if let Some(Tag::List(l)) = be.shift_remove("Patterns") {
        be.insert("patterns".into(), patterns_up(&l));
    }
    // Whose head it is: `ExtraType` until 1.7, `Owner` until 1.15.
    let owner = be.shift_remove("SkullOwner").or_else(|| if id == "minecraft:skull" { be.shift_remove("Owner").or_else(|| be.shift_remove("ExtraType")) } else { None });
    if let Some(owner) = owner.filter(|o| o.as_str().is_none_or(|name| !name.is_empty())) {
        if let Some(p) = crate::java_items::profile_up(&owner) {
            be.insert("profile".into(), p);
        }
    }
    furnace_up(be);
    if id == "minecraft:jukebox" {
        let started = num(be, "RecordStartTick").unwrap_or(0);
        let now = num(be, "TickCount").unwrap_or(0);
        for k in ["RecordStartTick", "TickCount", "IsPlaying"] {
            be.shift_remove(k);
        }
        if be.contains_key("RecordItem") {
            be.insert("ticks_since_song_started".into(), Tag::Long((now - started).max(0)));
        }
    }
    if id == "minecraft:skull" {
        for key in ["SkullType", "Rot"] {
            be.shift_remove(key);
        }
    }
    if id == "minecraft:banner" {
        be.shift_remove("Base");
    }
    places_up(be);
    if id == "minecraft:beacon" {
        for (old, new) in [("Primary", "primary_effect"), ("Secondary", "secondary_effect")] {
            if let Some(name) = be.shift_remove(old).and_then(|t| t.as_i64()).and_then(crate::block_entities_more::effect_name) {
                be.entry(new.into()).or_insert(Tag::String(name));
            }
        }
    }
}

/// Spawner entity templates (`SpawnData.entity` and `SpawnPotentials[].data.entity`; before 1.18 the entity stands there bare).
fn spawner_entities(be: &mut Compound, key: &str, to: Form, target: &Registry, notes: &mut Notes) {
    let fix = |data: &mut Compound, notes: &mut Notes| {
        let bare = data.contains_key("id") && !data.contains_key("entity");
        let entity = if bare { Some(data) } else { data.get_mut("entity").and_then(Tag::as_compound_mut) };
        if let Some(e) = entity {
            name_in(e, target);
            entity_fields(e, to, target, notes);
        }
    };
    match be.get_mut(key) {
        Some(Tag::Compound(d)) => fix(d, notes),
        Some(Tag::List(l)) => {
            for entry in l.iter_mut().filter_map(Tag::as_compound_mut) {
                for at in ["data", "Entity"] {
                    if let Some(Tag::Compound(d)) = entry.get_mut(at) {
                        fix(d, notes);
                    }
                }
            }
        }
        _ => {}
    }
}

// ---- entities ----------------------------------------------------------------------------

/// What a boat of 1.21.2 and later is made of, and whether it carries a chest.
pub(crate) fn boat_of(id: &str) -> Option<(&str, bool)> {
    let bare = id.strip_prefix("minecraft:")?;
    if let Some(wood) = bare.strip_suffix("_chest_boat").or_else(|| bare.strip_suffix("_chest_raft")) {
        return Some((wood, true));
    }
    let wood = bare.strip_suffix("_boat").or_else(|| bare.strip_suffix("_raft"))?;
    (wood != "chest").then_some((wood, false))
}

/// Which of the three cats of 1.13 and before one of today is. Its name counts: the numbers that 1.14 to 1.18 have beside it are others.
pub(crate) fn cat_then(cat: &Compound) -> i32 {
    let coat = cat.get("variant").and_then(Tag::as_str).unwrap_or_default().trim_start_matches("minecraft:");
    match (coat, num(cat, "CatType")) {
        ("red", _) | ("", Some(2)) => 2,
        ("siamese", _) | ("", Some(3)) => 3,
        _ => 1,
    }
}

/// Gives an entity the name the target has for it, where another version says it another way: until 1.21.1 all boats are one entity with
/// their wood beside it, until 1.15 the zombified piglin is the zombie pigman, and until 1.13 a tamed cat is an ocelot.
pub(crate) fn name_in(e: &mut Compound, target: &Registry) {
    let has = |id: &str| target.entities.iter().any(|x| x == id);
    let Some(id) = e.get("id").and_then(Tag::as_str).filter(|id| !has(id)).map(str::to_string) else { return };
    let mut kind = None;
    let name = match id.as_str() {
        "minecraft:zombified_piglin" => "minecraft:zombie_pigman".to_string(),
        "minecraft:zombie_pigman" => "minecraft:zombified_piglin".to_string(),
        "minecraft:cat" => {
            kind = Some(("CatType", Tag::Int(cat_then(e))));
            "minecraft:ocelot".to_string()
        }
        // (A potion in the air is of two kinds since 1.21.5.)
        "minecraft:potion" => {
            let lingers = e.get("Item").and_then(|i| i.get("id")).and_then(Tag::as_str) == Some("minecraft:lingering_potion");
            if lingers { "minecraft:lingering_potion" } else { "minecraft:splash_potion" }.to_string()
        }
        "minecraft:splash_potion" | "minecraft:lingering_potion" => if has("minecraft:potion") { "minecraft:potion" } else { "minecraft:splash_potion" }.to_string(),
        "minecraft:boat" | "minecraft:chest_boat" => {
            let wood = e.get("Type").and_then(Tag::as_str).unwrap_or("oak");
            let chest = if id == "minecraft:chest_boat" { "chest_" } else { "" };
            format!("minecraft:{wood}_{chest}{}", if wood == "bamboo" { "raft" } else { "boat" })
        }
        other => match boat_of(other) {
            Some((wood, chest)) => {
                kind = Some(("Type", s(wood)));
                if chest { "minecraft:chest_boat" } else { "minecraft:boat" }.to_string()
            }
            None => return,
        },
    };
    if has(&name) {
        e.insert("id".into(), Tag::String(name));
        if let Some((key, value)) = kind {
            e.insert(key.into(), value);
        }
    }
}

/// Who sits on a mob, each with its place.
pub(crate) fn riders_of(mount: &Compound) -> Vec<Compound> {
    let riders = mount.get("Passengers").and_then(Tag::as_list).into_iter().flat_map(List::iter).filter_map(Tag::as_compound);
    riders
        .cloned()
        .map(|mut rider| {
            if let Some(at) = mount.get("Pos").filter(|_| !rider.contains_key("Pos")) {
                rider.insert("Pos".into(), at.clone());
            }
            rider
        })
        .collect()
}

/// Converts mobs one by one. `one` gives what became of a mob, or `None` when it is left out: then those who sit on it take its place.
pub(crate) fn with_riders<T>(mut mobs: Vec<Compound>, mut one: impl FnMut(Compound) -> Option<T>) -> Vec<T> {
    let mut kept = Vec::with_capacity(mobs.len());
    mobs.reverse();
    while let Some(mob) = mobs.pop() {
        let riders = riders_of(&mob);
        match one(mob) {
            Some(mob) => kept.push(mob),
            None => mobs.extend(riders.into_iter().rev()),
        }
    }
    kept
}

/// Gives an entity the name the target has for it. Returns `false` when it has no such entity.
fn is_named(e: &mut Compound, target: &Registry, notes: &mut Notes) -> bool {
    // (The game takes a name without `minecraft:` for one of its own. It writes none, but commands and other programs do.)
    if let Some(Tag::String(id)) = e.get_mut("id")
        && !id.is_empty()
        && !id.contains(':')
    {
        id.insert_str(0, "minecraft:");
    }
    name_in(e, target);
    let id = e.get("id").and_then(Tag::as_str).unwrap_or("");
    let known = target.entities.iter().any(|x| x == id);
    if !known {
        notes.add(format!("entity {id} does not exist in the target version"));
    }
    known
}

/// Converts an entity in place. Returns `false` when the target version has no such entity.
pub fn entity_convert(e: &mut Compound, to: Form, target: &Registry, notes: &mut Notes) -> bool {
    let known = is_named(e, target, notes);
    if known {
        entity_fields(e, to, target, notes);
    }
    known
}

/// The same for one that is in the target's form (`to`) already: it and those who sit on it only get the names of there.
pub(crate) fn entity_rename(e: &mut Compound, to: Form, target: &Registry, notes: &mut Notes) -> bool {
    if !is_named(e, target, notes) {
        return false;
    }
    if to == Form::Classic {
        also_by_old_names(e);
    }
    if e.contains_key("Passengers") {
        let kept = with_riders(riders_of(e), |mut p| entity_rename(&mut p, to, target, notes).then_some(Tag::Compound(p)));
        e.insert("Passengers".into(), Tag::List(List::from_tags(TagType::Compound, kept).expect("compounds")));
    }
    true
}

/// The text on an entity, and the stacks it has beside what it wears.
fn held_fields(e: &mut Compound, id: &str, to: Form, notes: &mut Notes) {
    convert_text_key(e, "CustomName", to);
    if id == "minecraft:text_display" {
        convert_text_key(e, "text", to);
    }
    for key in ["Item", "item", "Trident"] {
        if let Some(t) = e.get(key).cloned() {
            e.insert(key.into(), convert_stack(&t, to, notes));
        }
    }
    for key in ["Items", "Inventory"] {
        if let Some(t) = e.get(key).cloned() {
            e.insert(key.into(), convert_stack_list(&t, to, notes));
        }
    }
    if let Some(Tag::Compound(offers)) = e.get_mut("Offers") {
        if let Some(Tag::List(recipes)) = offers.get_mut("Recipes") {
            for r in recipes.iter_mut().filter_map(Tag::as_compound_mut) {
                for k in ["buy", "buyB", "sell"] {
                    if let Some(t) = r.get(k).cloned() {
                        r.insert(k.into(), convert_stack(&t, to, notes));
                    }
                }
                if r.get("buyB").and_then(Tag::as_compound).is_some_and(is_air) {
                    r.shift_remove("buyB");
                }
            }
        }
    }
}

pub(crate) fn entity_fields(e: &mut Compound, to: Form, target: &Registry, notes: &mut Notes) {
    let id = e.get("id").and_then(Tag::as_str).unwrap_or("").to_string();
    held_fields(e, &id, to, notes);
    if e.contains_key("Passengers") {
        let kept = with_riders(riders_of(e), |mut p| entity_convert(&mut p, to, target, notes).then_some(Tag::Compound(p)));
        e.insert("Passengers".into(), Tag::List(List::from_tags(TagType::Compound, kept).expect("compounds")));
    }
    match to {
        Form::Modern => entity_up(e, &id, true, notes),
        Form::Classic => entity_down(e, &id, target.data_version.is_some_and(|v| v >= FIRST_EFFECT_NAMES), notes),
    }
    chest_slots(e, &id, if to == Form::Modern { -2 } else { 2 });
    // (1.13 still has the jobs of before.)
    if matches!(target.data_version, Some(1344..1952)) {
        crate::java_numeric::job_in_numbers(e, true);
    }
}

/// The `DataVersion` of 1.20.2, the first that says effects by their names.
pub(crate) const FIRST_EFFECT_NAMES: i32 = 3578;

/// The `DataVersion` of 1.16, the first with UUIDs as four numbers and attributes by their names of today.
pub(crate) const FIRST_UUID_INTS: i32 = 2566;

/// What versions before 1.16 write another way, in a mob, a block entity, an item and all that is in them: UUIDs in two halves, whose pet and
/// whose head it is as text, and attributes by their old names.
pub(crate) fn before_1_16(c: &mut Compound) {
    fn inside(t: &mut Tag) {
        match t {
            Tag::Compound(c) => before_1_16(c),
            Tag::List(l) => l.iter_mut().for_each(inside),
            _ => {}
        }
    }
    let four = |c: &Compound, key: &str| match c.get(key) {
        Some(Tag::IntArray(u)) => <[i32; 4]>::try_from(u.as_slice()).ok(),
        _ => None,
    };
    // (`Attach` says which of the riders of a player's mount carries them.)
    for key in ["UUID", "Attach"] {
        if let Some([a, b, x, y]) = four(c, key) {
            let half = |high: i32, low: i32| Tag::Long((i64::from(high) << 32) | i64::from(low as u32));
            c.shift_remove(key);
            c.insert(format!("{key}Most"), half(a, b));
            c.insert(format!("{key}Least"), half(x, y));
        }
    }
    memories(c, false);
    if let Some(u) = four(c, "Owner") {
        c.shift_remove("Owner");
        c.insert("OwnerUUID".into(), Tag::String(crate::java_player::uuid_text(u)));
    }
    if let Some(u) = four(c, "Id") {
        c.insert("Id".into(), Tag::String(crate::java_player::uuid_text(u)));
    }
    for (list, key) in [("Attributes", "Name"), ("AttributeModifiers", "AttributeName")] {
        if let Some(Tag::List(l)) = c.get_mut(list) {
            for a in l.iter_mut().filter_map(Tag::as_compound_mut) {
                // (`minecraft:generic.max_health` was `generic.maxHealth`. What a mod adds stays as it is.)
                if let Some(Tag::String(name)) = a.get_mut(key)
                    && let bare = name.strip_prefix("minecraft:").unwrap_or(name)
                    && !bare.contains(':')
                {
                    let (mut then, mut large) = (String::new(), false);
                    for c in bare.chars() {
                        match c {
                            '_' => large = true,
                            c if large => {
                                then.extend(c.to_uppercase());
                                large = false;
                            }
                            c => then.push(c),
                        }
                    }
                    *name = then;
                }
            }
        }
    }
    c.values_mut().for_each(inside);
}

/// What a villager remembers (its bed, its place of work): since 1.16 each of it in a box, before it stood there bare.
fn memories(e: &mut Compound, boxed: bool) {
    let Some(Tag::Compound(all)) = e.get_mut("Brain").and_then(|b| b.as_compound_mut()?.get_mut("memories")) else { return };
    for t in all.values_mut() {
        match t.get("value").cloned() {
            None if boxed => *t = Tag::Compound(Compound::from([("value".to_string(), t.clone())])),
            Some(bare) if !boxed => *t = bare,
            _ => {}
        }
    }
}

/// A painting and a cat with what they are under its name before 1.19 too, for a version that reads only that.
pub(crate) fn also_by_old_names(e: &mut Compound) {
    match e.get("id").and_then(Tag::as_str) {
        Some("minecraft:painting") => {
            if let Some(m) = e.get("variant").and_then(Tag::as_str).and_then(crate::paintings::motive_from_java) {
                e.insert("Motive".into(), s(m.0));
            }
            if let Some(f) = e.get("facing").cloned() {
                e.insert("Facing".into(), f);
            }
        }
        Some("minecraft:cat") => {
            let coat = e.get("variant").and_then(Tag::as_str).unwrap_or_default().trim_start_matches("minecraft:");
            if let Some(n) = CATS.iter().position(|c| *c == coat) {
                e.insert("CatType".into(), Tag::Int(n as i32));
            }
        }
        _ => {}
    }
}

/// A beacon with its effects by their numbers too, as versions before 1.20.2 read them.
pub(crate) fn also_by_number(be: &mut Compound) {
    for (new, old) in [("primary_effect", "Primary"), ("secondary_effect", "Secondary")] {
        if let Some(n) = be.get(new).and_then(Tag::as_str).map(crate::block_entities_more::effect_number) {
            be.insert(old.into(), Tag::Int(n));
        }
    }
}

/// The cats as they were numbered until 1.18.
const CATS: [&str; 11] = ["tabby", "black", "red", "siamese", "british_shorthair", "calico", "persian", "ragdoll", "white", "jellie", "all_black"];

fn is_saddle_entity(id: &str) -> bool {
    matches!(id, "minecraft:pig" | "minecraft:strider")
}

/// `items` is false for data whose items are components already (1.20.5 to 1.21.4).
pub(crate) fn entity_up(e: &mut Compound, id: &str, items: bool, notes: &mut Notes) {
    let mut equipment = Compound::new();
    let put = |equipment: &mut Compound, slot: &str, t: &Tag, notes: &mut Notes| {
        if let Some(c) = t.as_compound() {
            if !is_air(c) {
                let item = if items { item_up(c, notes) } else { c.clone() };
                equipment.insert(slot.to_string(), Tag::Compound(item));
            }
        }
    };
    // Horses and llamas keep their armor in `ArmorItem`/`DecorItem` and mirror it in the
    // chest slot of `ArmorItems`; it belongs to the `body` slot only.
    let horse_body = e.contains_key("ArmorItem") || e.contains_key("DecorItem");
    if let Some(Tag::List(l)) = e.shift_remove("ArmorItems") {
        for (slot, t) in ARMOR_SLOTS.iter().zip(l.iter()) {
            if horse_body && *slot == "chest" {
                continue;
            }
            put(&mut equipment, slot, t, notes);
        }
    }
    if let Some(Tag::List(l)) = e.shift_remove("HandItems") {
        for (slot, t) in HAND_SLOTS.iter().zip(l.iter()) {
            put(&mut equipment, slot, t, notes);
        }
    }
    if num(e, "Saddle") == Some(1) && is_saddle_entity(id) {
        equipment.insert(
            "saddle".into(),
            Tag::Compound(Compound::from([("id".to_string(), s("minecraft:saddle")), ("count".to_string(), Tag::Int(1))])),
        );
    }
    e.shift_remove("Saddle");
    // (1.20.5 to 1.21.4 have what a horse, a llama or a wolf wears under one name.)
    let body_chance = e.shift_remove("body_armor_drop_chance").and_then(|t| t.as_f64()).unwrap_or(2.0);
    for (old, slot) in [("SaddleItem", "saddle"), ("ArmorItem", "body"), ("DecorItem", "body"), ("body_armor_item", "body")] {
        if let Some(t) = e.shift_remove(old) {
            put(&mut equipment, slot, &t, notes);
        }
    }
    let mut drops = Compound::new();
    for (key, slots) in [("ArmorDropChances", &ARMOR_SLOTS[..]), ("HandDropChances", &HAND_SLOTS[..])] {
        if let Some(Tag::List(l)) = e.shift_remove(key) {
            for (slot, t) in slots.iter().zip(l.iter()) {
                let v = t.as_f64().unwrap_or(DEFAULT_DROP_CHANCE);
                let skip = horse_body && *slot == "chest";
                if !skip && (v - DEFAULT_DROP_CHANCE).abs() > 1e-4 {
                    drops.insert((*slot).to_string(), Tag::Float(v as f32));
                }
            }
        }
    }
    // Saddles and horse armor were always dropped; the game records that as a chance of 2.
    for slot in ["saddle", "body"] {
        if equipment.contains_key(slot) {
            drops.insert(slot.to_string(), Tag::Float(if slot == "body" { body_chance as f32 } else { 2.0 }));
        }
    }
    if !equipment.is_empty() {
        e.insert("equipment".into(), Tag::Compound(equipment));
    }
    if !drops.is_empty() {
        e.insert("drop_chances".into(), Tag::Compound(drops));
    }

    if let Some(Tag::List(l)) = e.shift_remove("Attributes") {
        let attrs = l
            .iter()
            .filter_map(Tag::as_compound)
            .filter_map(|a| Some((attribute_of(a)?, a)))
            .map(|(name, a)| {
                let mut o = Compound::new();
                o.insert("id".into(), Tag::String(name));
                o.insert("base".into(), Tag::Double(a.get("Base").and_then(Tag::as_f64).unwrap_or(0.0)));
                if let Some(Tag::List(mods)) = a.get("Modifiers") {
                    let mods = mods
                        .iter()
                        .filter_map(Tag::as_compound)
                        .map(|m| {
                            let uid = match m.get("UUID") {
                                Some(Tag::IntArray(u)) => uuid_to_id(u),
                                _ => None,
                            }
                            .unwrap_or_else(|| "minecraft:modifier".into());
                            let op = ["add_value", "add_multiplied_base", "add_multiplied_total"]
                                [num(m, "Operation").unwrap_or(0).clamp(0, 2) as usize];
                            Tag::Compound(Compound::from([
                                ("id".to_string(), Tag::String(uid)),
                                ("amount".to_string(), Tag::Double(m.get("Amount").and_then(Tag::as_f64).unwrap_or(0.0))),
                                ("operation".to_string(), s(op)),
                            ]))
                        })
                        .collect();
                    o.insert("modifiers".into(), list_of(mods, TagType::Compound));
                }
                Tag::Compound(o)
            })
            .collect();
        e.insert("attributes".into(), list_of(attrs, TagType::Compound));
    }
    if let Some(Tag::List(l)) = e.shift_remove("ActiveEffects") {
        let effs = l.iter().filter_map(Tag::as_compound).map(|x| Tag::Compound(effect_up(x))).collect();
        e.insert("active_effects".into(), list_of(effs, TagType::Compound));
    }
    if let Some(f) = e.shift_remove("FallDistance") {
        e.insert("fall_distance".into(), Tag::Double(f.as_f64().unwrap_or(0.0)));
    }
    if id == "minecraft:cat" {
        if let Some(n) = e.shift_remove("CatType").and_then(|t| t.as_i64()) {
            let coat = usize::try_from(n).ok().and_then(|n| CATS.get(n)).unwrap_or(&"black");
            e.entry("variant".into()).or_insert_with(|| Tag::String(format!("minecraft:{coat}")));
        }
    }
    // (Until 1.18.)
    if id == "minecraft:painting" {
        let motive = e.shift_remove("Motive");
        if let Some(m) = motive.as_ref().and_then(Tag::as_str).and_then(|m| crate::paintings::motive_from_bedrock(m).or_else(|| crate::paintings::motive_from_java(m))) {
            e.entry("variant".into()).or_insert_with(|| s(m.0));
        }
        if let Some(f) = e.shift_remove("Facing") {
            e.entry("facing".into()).or_insert(f);
        }
    }
    // A lead: to a post by where that is, or to who holds it.
    if let Some(Tag::Compound(l)) = e.shift_remove("Leash") {
        let to = match (["X", "Y", "Z"].map(|k| num(&l, k)), num(&l, "UUIDMost"), num(&l, "UUIDLeast")) {
            ([Some(x), Some(y), Some(z)], _, _) => Tag::IntArray(vec![x as i32, y as i32, z as i32]),
            (_, Some(most), Some(least)) => Tag::Compound(Compound::from([("UUID".to_string(), crate::legacy_up::uuid_tag(most, least))])),
            _ => Tag::Compound(l),
        };
        e.entry("leash".into()).or_insert(to);
    }
    // (Until 1.21.4.)
    for (old, new) in LOOSE_PLACES {
        if let [Some(x), Some(y), Some(z)] = old.map(|k| num(e, k)) {
            for key in old {
                e.shift_remove(key);
            }
            e.entry(new.into()).or_insert_with(|| Tag::IntArray(vec![x as i32, y as i32, z as i32]));
        }
    }
    for (_, old, new) in RENAMED_FIELDS.into_iter().filter(|(mob, ..)| *mob == id) {
        if let Some(v) = e.shift_remove(old) {
            e.entry(new.into()).or_insert(v);
        }
    }
    places_up(e);
    memories(e, true);
}

/// `effect_names`: whether the version reads effects by their names, not by their numbers.
fn entity_down(e: &mut Compound, id: &str, effect_names: bool, notes: &mut Notes) {
    if let Some(Tag::Compound(eq)) = e.shift_remove("equipment") {
        let get = |slot: &str, notes: &mut Notes| -> Tag {
            match eq.get(slot).and_then(Tag::as_compound) {
                Some(c) => Tag::Compound(item_down(c, notes)),
                None => Tag::Compound(Compound::new()),
            }
        };
        let armor: Vec<Tag> = ARMOR_SLOTS.iter().map(|sl| get(sl, notes)).collect();
        let hands: Vec<Tag> = HAND_SLOTS.iter().map(|sl| get(sl, notes)).collect();
        e.insert("ArmorItems".into(), list_of(armor, TagType::Compound));
        e.insert("HandItems".into(), list_of(hands, TagType::Compound));
        if eq.contains_key("saddle") {
            if is_saddle_entity(id) {
                e.insert("Saddle".into(), Tag::Byte(1));
            } else {
                e.insert("SaddleItem".into(), get("saddle", notes));
            }
        }
        if eq.contains_key("body") {
            match id {
                "minecraft:horse" | "minecraft:donkey" | "minecraft:mule" => {
                    e.insert("ArmorItem".into(), get("body", notes));
                }
                "minecraft:llama" | "minecraft:trader_llama" => {
                    e.insert("DecorItem".into(), get("body", notes));
                }
                other => notes.add(format!("body equipment of {other} does not exist before 1.20.5")),
            }
        }
    }
    let drops = e.shift_remove("drop_chances");
    let chance = |slot: &str| {
        drops
            .as_ref()
            .and_then(|d| d.get(slot))
            .and_then(Tag::as_f64)
            .unwrap_or(DEFAULT_DROP_CHANCE) as f32
    };
    if e.contains_key("ArmorItems") || drops.is_some() {
        let armor = ARMOR_SLOTS.iter().map(|sl| Tag::Float(chance(sl))).collect();
        let hands = HAND_SLOTS.iter().map(|sl| Tag::Float(chance(sl))).collect();
        e.insert("ArmorDropChances".into(), list_of(armor, TagType::Float));
        e.insert("HandDropChances".into(), list_of(hands, TagType::Float));
    }

    if let Some(Tag::List(l)) = e.shift_remove("attributes") {
        let attrs = l
            .iter()
            .filter_map(Tag::as_compound)
            .filter_map(|a| {
                let aid = a.get("id")?.as_str()?;
                let Some(old) = attribute_down(aid) else {
                    notes.add(format!("attribute {aid} does not exist before 1.21"));
                    return None;
                };
                let mut o = Compound::new();
                // Entity attributes keep the namespace in the classic form (item modifiers do not).
                o.insert("Name".into(), Tag::String(format!("minecraft:{old}")));
                o.insert("Base".into(), Tag::Double(a.get("base").and_then(Tag::as_f64).unwrap_or(0.0)));
                if let Some(Tag::List(mods)) = a.get("modifiers") {
                    let mods = mods
                        .iter()
                        .filter_map(Tag::as_compound)
                        .map(|m| {
                            let mid = m.get("id").and_then(Tag::as_str).unwrap_or("minecraft:modifier");
                            let op = ["add_value", "add_multiplied_base", "add_multiplied_total"]
                                .iter()
                                .position(|x| Some(*x) == m.get("operation").and_then(Tag::as_str))
                                .unwrap_or(0);
                            Tag::Compound(Compound::from([
                                ("Name".to_string(), s(mid)),
                                ("Amount".to_string(), Tag::Double(m.get("amount").and_then(Tag::as_f64).unwrap_or(0.0))),
                                ("Operation".to_string(), Tag::Int(op as i32)),
                                ("UUID".to_string(), Tag::IntArray(id_to_uuid(mid))),
                            ]))
                        })
                        .collect();
                    o.insert("Modifiers".into(), list_of(mods, TagType::Compound));
                }
                Some(Tag::Compound(o))
            })
            .collect();
        e.insert("Attributes".into(), list_of(attrs, TagType::Compound));
    }
    if let Some(Tag::List(l)) = e.shift_remove("active_effects") {
        let known = l.iter().filter_map(Tag::as_compound).filter_map(|x| Some((x, effect_down(x, notes)?)));
        let effs = known.map(|(x, numbered)| Tag::Compound(if effect_names { x.clone() } else { numbered })).collect();
        e.insert(if effect_names { "active_effects" } else { "ActiveEffects" }.into(), list_of(effs, TagType::Compound));
    }
    if let Some(f) = e.shift_remove("fall_distance") {
        e.insert("FallDistance".into(), Tag::Float(f.as_f64().unwrap_or(0.0) as f32));
    }
    for (old, new) in LOOSE_PLACES {
        if let Some(Tag::IntArray(at)) = e.get(new).cloned()
            && let [x, y, z] = at[..]
        {
            e.shift_remove(new);
            for (key, v) in old.into_iter().zip([x, y, z]) {
                e.insert(key.into(), Tag::Int(v));
            }
        }
    }
    for (_, old, new) in RENAMED_FIELDS.into_iter().filter(|(mob, ..)| *mob == id) {
        if let Some(v) = e.shift_remove(new) {
            e.insert(old.into(), v);
        }
    }
    places_down(e);
    // (A lead to a post says where that is by names, and a cart that shows a block says so.)
    match e.shift_remove("leash") {
        Some(Tag::IntArray(at)) if at.len() == 3 => {
            let post = ["X", "Y", "Z"].into_iter().zip(at).map(|(k, v)| (k.to_string(), Tag::Int(v))).collect();
            e.insert("Leash".into(), Tag::Compound(post));
        }
        Some(holder @ Tag::Compound(_)) => drop(e.insert("Leash".into(), holder)),
        _ => {}
    }
    if e.contains_key("DisplayState") {
        e.entry("CustomDisplayTile".into()).or_insert(Tag::Byte(1));
    }
    also_by_old_names(e);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::java_text::unwrap_str;
    use mctk_registry::Edition;

    fn registry() -> Registry {
        let mut r = Registry::new(Edition::Java, "t");
        for id in ["minecraft:zombie", "minecraft:pig", "minecraft:horse", "minecraft:villager", "minecraft:item"] {
            r.entities.push(id.into());
        }
        for id in ["minecraft:chest", "minecraft:banner", "minecraft:sign", "minecraft:furnace", "minecraft:jukebox", "minecraft:mob_spawner"] {
            r.block_entities.push(id.into());
        }
        r
    }

    fn stack(id: &str, count: i8) -> Tag {
        Tag::Compound(Compound::from([("id".to_string(), s(id)), ("Count".to_string(), Tag::Byte(count))]))
    }

    #[test]
    fn a_mob_left_inside_its_chunk_is_there_once() {
        let of = |fields: Vec<(&str, Tag)>| Tag::Compound(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        let now = |id: i32| of(vec![("n", Tag::Int(id)), ("UUID", Tag::IntArray(vec![-1, 2, 3, id]))]);
        let then = |id: i64| of(vec![("n", Tag::Int(0)), ("UUIDMost", Tag::Long((-1 << 32) | 2)), ("UUIDLeast", Tag::Long((3 << 32) | id))]);
        let mut own = vec![now(1), now(2), now(2)];
        let nobody = || of(vec![("n", Tag::Int(9))]);
        add_inside(&mut own, [then(1), then(4), then(4), now(2), nobody(), nobody()], Tag::as_compound);
        assert_eq!(own, [now(1), now(2), now(2), then(4), then(4), nobody(), nobody()]);
    }

    #[test]
    fn what_is_no_item_is_left_out_of_a_list() {
        let numbers = list_of(vec![Tag::Int(3), Tag::Int(4)], TagType::Int);
        assert_eq!(convert_stack_list(&numbers, Form::Modern, &mut Notes::default()).as_list().map(List::len), Some(0));
        let mut pig = Compound::from([("id".to_string(), s("minecraft:pig")), ("Passengers".to_string(), numbers)]);
        assert!(entity_convert(&mut pig, Form::Modern, &registry(), &mut Notes::default()));
        assert_eq!(pig.get("Passengers").and_then(Tag::as_list).map(List::len), Some(0));
    }

    #[test]
    fn who_sits_on_what_is_left_out_stays() {
        let on = |id: &str, riders: Vec<Compound>| {
            let mut e = Compound::from([("id".to_string(), s(id))]);
            if !riders.is_empty() {
                e.insert("Passengers".into(), list_of(riders.into_iter().map(Tag::Compound).collect(), TagType::Compound));
            }
            e
        };
        let mob = |id: &str| on(id, Vec::new());
        fn who(e: &Compound) -> String {
            let riders: Vec<String> = riders_of(e).iter().map(who).collect();
            let id = e.get("id").and_then(Tag::as_str).unwrap().trim_start_matches("minecraft:");
            if riders.is_empty() { id.to_string() } else { format!("{id}({})", riders.join(" ")) }
        }
        // On another mob they sit where the one that is left out sat, on their own each is where it was. (And `pig` is `minecraft:pig`.)
        let boat = || on("minecraft:boat", vec![on("somemod:cart", vec![mob("minecraft:cat"), mob("minecraft:cow")]), mob("pig")]);
        let at = |version: &str| mctk_registry::builtin::java(version).unwrap();
        let mut notes = Notes::default();
        let mut e = boat();
        let newest = mctk_mapping::newest_java().unwrap();
        assert!(entity_convert(&mut e, Form::Modern, newest, &mut notes));
        assert_eq!(who(&e), "oak_boat(cat cow pig)");
        let mut e = boat();
        assert!(entity_rename(&mut e, Form::Classic, &at("1.13.2"), &mut notes));
        assert_eq!(who(&e), "boat(ocelot cow pig)");
        assert_eq!(riders_of(&e)[2].get("id"), Some(&s("minecraft:pig")));
        assert_eq!(notes.0.values().sum::<u64>(), 2, "{notes:?}");
        let place = |x: f64| list_of(vec![Tag::Double(x), Tag::Double(64.0), Tag::Double(1.0)], TagType::Double);
        let mut villager = mob("minecraft:villager");
        villager.insert("Pos".into(), place(3.0));
        let mut cart = on("somemod:cart", vec![villager, on("somemod:seat", vec![mob("minecraft:sheep")])]);
        cart.insert("Pos".into(), place(1.0));
        let kept = with_riders(vec![mob("minecraft:pig"), cart, mob("minecraft:cow")], |mut e| entity_convert(&mut e, Form::Modern, newest, &mut notes).then_some(e));
        assert_eq!(kept.iter().map(who).collect::<Vec<_>>(), ["pig", "villager", "sheep", "cow"]);
        assert_eq!([kept[1].get("Pos"), kept[2].get("Pos")], [Some(&place(3.0)), Some(&place(1.0))]);
    }

    #[test]
    fn entities_get_the_name_the_target_has() {
        let at = |version: &str| mctk_registry::builtin::java(version).unwrap();
        for (version, id) in [("1.13.2", "minecraft:boat"), ("1.20.1", "minecraft:boat"), ("1.15.2", "minecraft:zombie_pigman")] {
            let old = Compound::from([("id".to_string(), s(id)), ("Type".to_string(), s("birch"))]);
            let mut e = crate::legacy::upgrade_entity(&old, false, &mut Default::default());
            let mut notes = Notes::default();
            assert!(entity_convert(&mut e, Form::Classic, &at(version), &mut notes), "{version}: {notes:?}");
            assert_eq!((e.get("id"), e.get("Type")), (Some(&s(id)), Some(&s("birch"))));
        }
        let data = Compound::from([("id".to_string(), s("minecraft:zombie_pigman"))]);
        let spawner = Compound::from([("id".to_string(), s("minecraft:mob_spawner")), ("SpawnData".to_string(), Tag::Compound(data))]);
        let mut be = crate::legacy::upgrade_block_entity(&spawner, false, &mut Default::default());
        assert!(block_entity_convert(&mut be, Form::Classic, &at("1.15.2"), &mut Notes::default()));
        let mob = be.get("SpawnData").and_then(|d| d.get("entity").unwrap_or(d).get("id"));
        assert_eq!(mob, Some(&s("minecraft:zombie_pigman")));

        // Boats, both ways.
        let named = |version: &str, id: &str, wood: Option<&str>| {
            let mut e = Compound::from([("id".to_string(), s(&format!("minecraft:{id}")))]);
            e.extend(wood.map(|w| ("Type".to_string(), s(w))));
            name_in(&mut e, &at(version));
            (e.get("id").and_then(Tag::as_str).unwrap().trim_start_matches("minecraft:").to_string(), e.get("Type").and_then(Tag::as_str).map(str::to_string))
        };
        for (old, wood, new) in [("boat", "cherry", "cherry_boat"), ("chest_boat", "oak", "oak_chest_boat"), ("boat", "bamboo", "bamboo_raft"), ("chest_boat", "bamboo", "bamboo_chest_raft")] {
            assert_eq!(named("1.21.1", new, None), (old.to_string(), Some(wood.to_string())));
            assert_eq!(named("1.21.4", old, Some(wood)).0, new);
        }
        // A tamed cat of 1.13 and before.
        let mut cat = Compound::from([("id".to_string(), s("minecraft:cat")), ("variant".to_string(), s("minecraft:siamese"))]);
        name_in(&mut cat, &at("1.13.2"));
        assert_eq!((cat.get("id"), cat.get("CatType")), (Some(&s("minecraft:ocelot")), Some(&Tag::Int(3))));
    }

    #[test]
    fn forms_follow_the_data_version() {
        assert_eq!(Form::of(3465), Some(Form::Classic));
        assert_eq!(Form::of(5023), Some(Form::Modern));
        assert_eq!(Form::of(4000), None);
    }

    #[test]
    fn zombie_equipment_attributes_effects_and_name_match_the_game() {
        let mut z = Compound::from([
            ("id".to_string(), s("minecraft:zombie")),
            ("CustomName".to_string(), s(r#"{"text":"Bob"}"#)),
            ("FallDistance".to_string(), Tag::Float(0.0)),
            (
                "ArmorItems".to_string(),
                list_of(vec![Tag::Compound(Compound::new()), Tag::Compound(Compound::new()), Tag::Compound(Compound::new()), stack("minecraft:diamond_helmet", 1)], TagType::Compound),
            ),
            ("HandItems".to_string(), list_of(vec![stack("minecraft:iron_sword", 1), Tag::Compound(Compound::new())], TagType::Compound)),
            ("ArmorDropChances".to_string(), list_of(vec![Tag::Float(0.5); 4], TagType::Float)),
            ("HandDropChances".to_string(), list_of(vec![Tag::Float(0.085); 2], TagType::Float)),
            (
                "Attributes".to_string(),
                list_of(vec![Tag::Compound(Compound::from([("Name".to_string(), s("minecraft:generic.max_health")), ("Base".to_string(), Tag::Double(30.0))]))], TagType::Compound),
            ),
            (
                "ActiveEffects".to_string(),
                list_of(vec![Tag::Compound(Compound::from([("Id".to_string(), Tag::Byte(1)), ("Amplifier".to_string(), Tag::Byte(1)), ("Duration".to_string(), Tag::Int(6000)), ("ShowParticles".to_string(), Tag::Byte(1))]))], TagType::Compound),
            ),
        ]);
        let mut notes = Notes::default();
        assert!(entity_convert(&mut z, Form::Modern, &registry(), &mut notes));
        assert_eq!(z.get("CustomName"), Some(&s("Bob")));
        assert_eq!(z.get("fall_distance"), Some(&Tag::Double(0.0)));
        let eq = z.get("equipment").and_then(Tag::as_compound).unwrap();
        assert_eq!(eq.get("head").unwrap().get("id"), Some(&s("minecraft:diamond_helmet")));
        assert_eq!(eq.get("mainhand").unwrap().get("count"), Some(&Tag::Int(1)));
        assert!(eq.get("offhand").is_none() && z.get("ArmorItems").is_none());
        let drops = z.get("drop_chances").and_then(Tag::as_compound).unwrap();
        assert_eq!(drops.len(), 4, "hand chances at the default are left out");
        let attr = z.get("attributes").unwrap().as_list().unwrap().get(0).unwrap();
        assert_eq!(attr.get("id"), Some(&s("minecraft:max_health")));
        let eff = z.get("active_effects").unwrap().as_list().unwrap().get(0).unwrap();
        assert_eq!(eff.get("id"), Some(&s("minecraft:speed")));

        // And back: the classic fields return.
        assert!(entity_convert(&mut z, Form::Classic, &registry(), &mut notes));
        assert!(z.get("equipment").is_none());
        let armor = z.get("ArmorItems").and_then(Tag::as_list).unwrap();
        assert_eq!(armor.len(), 4);
        assert_eq!(armor.get(3).unwrap().get("id"), Some(&s("minecraft:diamond_helmet")));
        assert_eq!(z.get("ActiveEffects").unwrap().as_list().unwrap().get(0).unwrap().get("Id"), Some(&Tag::Byte(1)));
        assert_eq!(z.get("Attributes").unwrap().as_list().unwrap().get(0).unwrap().get("Name"), Some(&s("minecraft:generic.max_health")));
        assert!(notes.0.is_empty(), "{notes:?}");
    }

    #[test]
    fn pig_saddle_becomes_equipment_and_returns() {
        let mut p = Compound::from([("id".to_string(), s("minecraft:pig")), ("Saddle".to_string(), Tag::Byte(1))]);
        let mut notes = Notes::default();
        assert!(entity_convert(&mut p, Form::Modern, &registry(), &mut notes));
        assert!(p.get("Saddle").is_none());
        assert!(p.get("equipment").unwrap().get("saddle").is_some());
        assert!(entity_convert(&mut p, Form::Classic, &registry(), &mut notes));
        assert_eq!(p.get("Saddle"), Some(&Tag::Byte(1)));
    }

    #[test]
    fn unknown_entities_and_block_entities_are_dropped_and_counted() {
        let mut notes = Notes::default();
        let mut e = Compound::from([("id".to_string(), s("minecraft:warden"))]);
        assert!(!entity_convert(&mut e, Form::Modern, &registry(), &mut notes));
        let mut b = Compound::from([("id".to_string(), s("minecraft:crafter"))]);
        assert!(!block_entity_convert(&mut b, Form::Modern, &registry(), &mut notes));
        assert_eq!(notes.0.len(), 2);
    }

    #[test]
    fn banner_chest_and_furnace_match_the_game() {
        let mut notes = Notes::default();
        let mut banner = Compound::from([
            ("id".to_string(), s("minecraft:banner")),
            ("CustomName".to_string(), s(r#"{"text":"Flag"}"#)),
            (
                "Patterns".to_string(),
                list_of(
                    vec![
                        Tag::Compound(Compound::from([("Pattern".to_string(), s("bs")), ("Color".to_string(), Tag::Int(1))])),
                        Tag::Compound(Compound::from([("Pattern".to_string(), s("cr")), ("Color".to_string(), Tag::Int(5))])),
                    ],
                    TagType::Compound,
                ),
            ),
        ]);
        assert!(block_entity_convert(&mut banner, Form::Modern, &registry(), &mut notes));
        assert_eq!(banner.get("CustomName"), Some(&s("Flag")));
        let p = banner.get("patterns").unwrap().as_list().unwrap();
        assert_eq!(p.get(0).unwrap().get("pattern"), Some(&s("minecraft:stripe_bottom")));
        assert_eq!(p.get(0).unwrap().get("color"), Some(&s("orange")));
        assert_eq!(p.get(1).unwrap().get("color"), Some(&s("lime")));
        assert!(block_entity_convert(&mut banner, Form::Classic, &registry(), &mut notes));
        assert_eq!(banner.get("Patterns").unwrap().as_list().unwrap().get(1).unwrap().get("Pattern"), Some(&s("cr")));

        let mut furnace = Compound::from([
            ("id".to_string(), s("minecraft:furnace")),
            ("BurnTime".to_string(), Tag::Short(100)),
            ("CookTime".to_string(), Tag::Short(50)),
            ("CookTimeTotal".to_string(), Tag::Short(200)),
            ("Items".to_string(), list_of(vec![stack("minecraft:coal", 4)], TagType::Compound)),
        ]);
        assert!(block_entity_convert(&mut furnace, Form::Modern, &registry(), &mut notes));
        assert_eq!(furnace.get("lit_time_remaining"), Some(&Tag::Int(100)));
        assert_eq!(furnace.get("cooking_total_time"), Some(&Tag::Int(200)));
        let item = furnace.get("Items").unwrap().as_list().unwrap().get(0).unwrap().clone();
        assert_eq!(item.get("count"), Some(&Tag::Int(4)));
        assert!(notes.0.is_empty(), "{notes:?}");
    }

    #[test]
    fn what_hangs_and_a_beacon_have_both_names() {
        let mut notes = Notes::default();
        let picture = Compound::from([
            ("id".to_string(), s("minecraft:painting")),
            ("Motive".to_string(), s("minecraft:bust")),
            ("Facing".to_string(), Tag::Byte(3)),
            ("TileX".to_string(), Tag::Int(-7)),
            ("TileY".to_string(), Tag::Int(64)),
            ("TileZ".to_string(), Tag::Int(9)),
        ]);
        let mut e = picture.clone();
        entity_up(&mut e, "minecraft:painting", true, &mut notes);
        let now = Compound::from([
            ("id".to_string(), s("minecraft:painting")),
            ("variant".to_string(), s("minecraft:bust")),
            ("facing".to_string(), Tag::Byte(3)),
            ("block_pos".to_string(), Tag::IntArray(vec![-7, 64, 9])),
        ]);
        assert_eq!(e, now);
        entity_down(&mut e, "minecraft:painting", false, &mut notes);
        assert!(picture.iter().all(|(k, v)| e.get(k) == Some(v)), "{e:?}");

        let mut reg = registry();
        reg.block_entities.push("minecraft:beacon".into());
        let mut beacon = Compound::from([("id".to_string(), s("minecraft:beacon")), ("Primary".to_string(), Tag::Int(3)), ("Secondary".to_string(), Tag::Int(-1))]);
        assert!(block_entity_convert(&mut beacon, Form::Modern, &reg, &mut notes));
        assert_eq!((beacon.get("primary_effect"), beacon.get("secondary_effect"), beacon.get("Primary")), (Some(&s("minecraft:haste")), None, None));
        assert!(block_entity_convert(&mut beacon, Form::Classic, &reg, &mut notes));
        assert_eq!((beacon.get("primary_effect"), beacon.get("Primary")), (Some(&s("minecraft:haste")), Some(&Tag::Int(3))));
    }

    #[test]
    fn owners_strengths_and_leads_are_said_as_before_1_16() {
        let uuid = Tag::IntArray(vec![0x01020304, 0x05060708, 0x11121314, 0x15161718]);
        let text = s("01020304-0506-0708-1112-131415161718");
        let of = |fields: Vec<(&str, Tag)>| fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Compound>();
        let bonus = of(vec![("UUID", uuid.clone()), ("Name", s("bonus")), ("Amount", Tag::Double(0.1)), ("Operation", Tag::Int(1))]);
        let attributes = vec![
            of(vec![("Name", s("minecraft:generic.max_health")), ("Base", Tag::Double(30.0)), ("Modifiers", list_of(vec![Tag::Compound(bonus)], TagType::Compound))]),
            of(vec![("Name", s("minecraft:horse.jump_strength")), ("Base", Tag::Double(0.7))]),
        ];
        let head = of(vec![("SkullOwner", Tag::Compound(of(vec![("Id", uuid.clone()), ("Name", s("Ann"))])))]);
        let mut horse = of(vec![
            ("id", s("minecraft:horse")),
            ("UUID", uuid.clone()),
            ("Owner", uuid.clone()),
            ("Attributes", list_of(attributes.into_iter().map(Tag::Compound).collect(), TagType::Compound)),
            ("Items", list_of(vec![Tag::Compound(of(vec![("tag", Tag::Compound(head))]))], TagType::Compound)),
        ]);
        before_1_16(&mut horse);
        assert_eq!((horse.get("UUIDMost"), horse.get("UUIDLeast"), horse.get("UUID")), (Some(&Tag::Long(0x0102030405060708)), Some(&Tag::Long(0x1112131415161718)), None));
        assert_eq!((horse.get("OwnerUUID"), horse.get("Owner")), (Some(&text), None));
        let attribute = |i: usize| horse.get("Attributes").and_then(Tag::as_list).and_then(|l| l.get(i)).unwrap();
        assert_eq!([attribute(0).get("Name"), attribute(1).get("Name")], [Some(&s("generic.maxHealth")), Some(&s("horse.jumpStrength"))]);
        let bonus = attribute(0).get("Modifiers").and_then(Tag::as_list).and_then(|l| l.get(0)).unwrap();
        assert_eq!((bonus.get("Name"), bonus.get("UUIDMost")), (Some(&s("bonus")), Some(&Tag::Long(0x0102030405060708))));
        let owner = horse.get("Items").and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(|i| i.get("tag")).and_then(|t| t.get("SkullOwner")).unwrap();
        assert_eq!(owner.get("Id"), Some(&text));

        // Leads: to a post, and to who holds it.
        let mut notes = Notes::default();
        let post = of(vec![("X", Tag::Int(4)), ("Y", Tag::Int(64)), ("Z", Tag::Int(-9))]);
        for (then, now) in [(post, Tag::IntArray(vec![4, 64, -9])), (of(vec![("UUID", uuid.clone())]), Tag::Compound(of(vec![("UUID", uuid.clone())])))] {
            let mut cow = of(vec![("id", s("minecraft:cow")), ("Leash", Tag::Compound(then.clone()))]);
            entity_up(&mut cow, "minecraft:cow", true, &mut notes);
            assert_eq!((cow.get("leash"), cow.get("Leash")), (Some(&now), None));
            entity_down(&mut cow, "minecraft:cow", false, &mut notes);
            assert_eq!((cow.get("leash"), cow.get("Leash")), (None, Some(&Tag::Compound(then))));
        }
        let halves = of(vec![("UUIDMost", Tag::Long(0x0102030405060708)), ("UUIDLeast", Tag::Long(0x1112131415161718))]);
        let mut cow = of(vec![("id", s("minecraft:cow")), ("Leash", Tag::Compound(halves))]);
        entity_up(&mut cow, "minecraft:cow", true, &mut notes);
        assert_eq!(cow.get("leash").and_then(|l| l.get("UUID")), Some(&uuid));
    }

    /// Bees in a hive, places that are remembered, what a donkey carries and what works on a mob: as 1.20.4 and before say it, and as today.
    #[test]
    fn hives_places_chests_and_effects_change_form() {
        let of = |fields: Vec<(&str, Tag)>| fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Compound>();
        let list = |l: Vec<Compound>| list_of(l.into_iter().map(Tag::Compound).collect(), TagType::Compound);
        let place = |x: i32, y: i32, z: i32| Tag::Compound(of(vec![("X", Tag::Int(x)), ("Y", Tag::Int(y)), ("Z", Tag::Int(z))]));
        let at = |version: &str| mctk_registry::builtin::java(version).unwrap();
        let newest = mctk_mapping::newest_java().unwrap();
        let mut notes = Notes::default();

        let bee = of(vec![("id", s("minecraft:bee")), ("HivePos", place(1, 70, -3)), ("HasNectar", Tag::Byte(1))]);
        let inside = of(vec![("EntityData", Tag::Compound(bee)), ("TicksInHive", Tag::Int(40)), ("MinOccupationTicks", Tag::Int(2400))]);
        let hive = of(vec![("id", s("minecraft:beehive")), ("FlowerPos", place(5, 71, 6)), ("Bees", list(vec![inside]))]);
        let mut up = hive.clone();
        assert!(block_entity_convert(&mut up, Form::Modern, newest, &mut notes));
        let now = of(vec![("id", s("minecraft:bee")), ("hive_pos", Tag::IntArray(vec![1, 70, -3])), ("HasNectar", Tag::Byte(1))]);
        let inside = of(vec![("entity_data", Tag::Compound(now)), ("ticks_in_hive", Tag::Int(40)), ("min_ticks_in_hive", Tag::Int(2400))]);
        assert_eq!(up, of(vec![("id", s("minecraft:beehive")), ("flower_pos", Tag::IntArray(vec![5, 71, 6])), ("bees", list(vec![inside]))]));
        assert_eq!(crate::legacy::upgrade_block_entity(&hive, false, &mut Default::default()), up);
        assert!(block_entity_convert(&mut up, Form::Classic, &at("1.20.1"), &mut notes));
        assert_eq!(up, hive);

        for (id, version, then, now) in [
            ("end_crystal", "1.20.1", vec![("BeamTarget", place(0, 128, 0))], vec![("beam_target", Tag::IntArray(vec![0, 128, 0]))]),
            ("turtle", "1.20.1", vec![("HomePosX", Tag::Int(3)), ("HomePosY", Tag::Int(62)), ("HomePosZ", Tag::Int(-8)), ("HasEgg", Tag::Byte(1))], vec![("home_pos", Tag::IntArray(vec![3, 62, -8])), ("has_egg", Tag::Byte(1))]),
            ("phantom", "1.16.5", vec![("AX", Tag::Int(3)), ("AY", Tag::Int(90)), ("AZ", Tag::Int(4)), ("Size", Tag::Int(2))], vec![("anchor_pos", Tag::IntArray(vec![3, 90, 4])), ("size", Tag::Int(2))]),
            // (A slime's size is still called so.)
            ("slime", "1.20.1", vec![("Size", Tag::Int(2))], vec![("Size", Tag::Int(2))]),
            ("donkey", "1.13.2", vec![("Items", list(vec![of(vec![("Slot", Tag::Byte(2)), ("id", s("minecraft:bread")), ("Count", Tag::Byte(7))])]))], vec![("Items", list(vec![of(vec![("Slot", Tag::Byte(0)), ("id", s("minecraft:bread")), ("count", Tag::Int(7))])]))]),
        ] {
            let name = ("id", s(&format!("minecraft:{id}")));
            let (then, now) = (of([vec![name.clone()], then].concat()), of([vec![name], now].concat()));
            let mut e = then.clone();
            assert!(entity_convert(&mut e, Form::Modern, newest, &mut notes));
            assert_eq!(e, now);
            assert_eq!(crate::legacy::upgrade_entity(&then, false, &mut Default::default()), now);
            assert!(entity_convert(&mut e, Form::Classic, &at(version), &mut notes));
            assert_eq!(e, then);
        }

        let speed = of(vec![("id", s("minecraft:speed")), ("amplifier", Tag::Byte(1)), ("duration", Tag::Int(400))]);
        let cow = of(vec![("id", s("minecraft:cow")), ("active_effects", list(vec![speed]))]);
        for (version, names) in [("1.20.1", false), ("1.20.2", true), ("1.20.4", true), ("1.21.1", true)] {
            let mut e = cow.clone();
            assert!(entity_convert(&mut e, Form::Classic, &at(version), &mut notes));
            assert_eq!((e.get("active_effects") == cow.get("active_effects"), e.contains_key("active_effects"), e.contains_key("ActiveEffects")), (names, names, !names), "{version}");
        }
        assert!(notes.0.is_empty(), "{notes:?}");

        // 1.20.5 to 1.21.4: the bees of a hive and the mob of a spawner have what they wear in lists yet.
        let armed = |id: &str| of(vec![("id", s(id)), ("HandItems", list(vec![of(vec![("id", s("minecraft:bow")), ("count", Tag::Int(1))]), Compound::new()]))]);
        let mut spawner = of(vec![("id", s("minecraft:mob_spawner")), ("SpawnData", Tag::Compound(of(vec![("entity", Tag::Compound(armed("minecraft:skeleton")))])))]);
        era_up_block_entity(&mut spawner, &mut notes);
        let mob = spawner.get("SpawnData").and_then(|d| d.get("entity")).unwrap();
        assert!(mob.get("equipment").and_then(|e| e.get("mainhand")).is_some() && mob.get("HandItems").is_none());
    }

    #[test]
    fn what_1_21_1_calls_something_else_is_read() {
        let of = |fields: Vec<(&str, Tag)>| fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Compound>();
        let at = |version: &str| mctk_registry::builtin::java(version).unwrap();
        let mut notes = Notes::default();
        let health = of(vec![("id", s("minecraft:generic.max_health")), ("base", Tag::Double(30.0))]);
        let mut horse = of(vec![
            ("id", s("minecraft:horse")),
            ("body_armor_item", Tag::Compound(of(vec![("id", s("minecraft:iron_horse_armor")), ("count", Tag::Int(1))]))),
            ("body_armor_drop_chance", Tag::Float(1.0)),
            ("attributes", list_of(vec![Tag::Compound(health)], TagType::Compound)),
        ]);
        era_up_entity(&mut horse, &mut notes);
        let worn = |e: &Compound| e.get("equipment").and_then(|q| q.get("body")).and_then(|i| i.get("id")).cloned();
        assert_eq!((worn(&horse), horse.get("drop_chances").and_then(|d| d.get("body"))), (Some(s("minecraft:iron_horse_armor")), Some(&Tag::Float(1.0))));
        assert_eq!(horse.get("attributes").and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(|a| a.get("id")), Some(&s("minecraft:max_health")));
        assert!(entity_convert(&mut horse, Form::Classic, &at("1.20.4"), &mut notes));
        assert_eq!(horse.get("ArmorItem").and_then(|i| i.get("id")), Some(&s("minecraft:iron_horse_armor")));

        let mut furnace = of(vec![("id", s("minecraft:furnace")), ("BurnTime", Tag::Short(100)), ("CookTime", Tag::Short(20)), ("CookTimeTotal", Tag::Short(200))]);
        era_up_block_entity(&mut furnace, &mut notes);
        assert_eq!(["lit_time_remaining", "cooking_time_spent", "cooking_total_time"].map(|k| num(&furnace, k)), [Some(100), Some(20), Some(200)]);

        // Displays: a text, and an item.
        let newest = mctk_mapping::newest_java().unwrap();
        let then = of(vec![("id", s("minecraft:text_display")), ("text", s(r#"{"text":"Hi"}"#))]);
        let mut now = then.clone();
        assert!(entity_convert(&mut now, Form::Modern, newest, &mut notes));
        assert_eq!(now.get("text"), Some(&s("Hi")));
        let mut era = then.clone();
        era_up_entity(&mut era, &mut notes);
        assert_eq!(era.get("text"), Some(&s("Hi")));
        assert!(entity_convert(&mut now, Form::Classic, &at("1.20.1"), &mut notes));
        assert!(now.get("text").and_then(Tag::as_str).is_some_and(|t| t.starts_with(['{', '"']) && t.contains("Hi")));
        let mut item = of(vec![("id", s("minecraft:item_display")), ("item", stack("minecraft:bread", 3))]);
        assert!(entity_convert(&mut item, Form::Modern, newest, &mut notes));
        assert_eq!(item.get("item").and_then(|i| i.get("count")), Some(&Tag::Int(3)));

        // A potion in the air.
        let potion = |id: &str, item: &str, version: &str| {
            let mut e = of(vec![("id", s(id)), ("Item", Tag::Compound(of(vec![("id", s(item)), ("count", Tag::Int(1))])))]);
            name_in(&mut e, &at(version));
            e.get("id").and_then(Tag::as_str).unwrap().to_string()
        };
        assert_eq!(potion("minecraft:potion", "minecraft:lingering_potion", "26.3"), "minecraft:lingering_potion");
        assert_eq!(potion("minecraft:potion", "minecraft:splash_potion", "26.3"), "minecraft:splash_potion");
        assert_eq!(potion("minecraft:lingering_potion", "minecraft:lingering_potion", "1.21.4"), "minecraft:potion");
    }

    #[test]
    fn a_villager_remembers_its_bed_in_every_version() {
        let of = |fields: Vec<(&str, Tag)>| fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Compound>();
        let bed = of(vec![("dimension", s("minecraft:overworld")), ("pos", Tag::IntArray(vec![1, 64, 2]))]);
        let villager = |bed: Compound| {
            let brain = of(vec![("memories", Tag::Compound(of(vec![("minecraft:home", Tag::Compound(bed))])))]);
            of(vec![("id", s("minecraft:villager")), ("Brain", Tag::Compound(brain))])
        };
        let boxed = of(vec![("value", Tag::Compound(bed.clone()))]);
        let remembers = |e: &Compound| e.get("Brain").and_then(|b| b.get("memories")).and_then(|m| m.get("minecraft:home")).and_then(Tag::as_compound).cloned();
        for then in [villager(bed.clone()), villager(boxed.clone())] {
            let mut up = crate::legacy::upgrade_entity(&then, false, &mut Default::default());
            assert_eq!(remembers(&up).as_ref(), Some(&boxed));
            before_1_16(&mut up);
            assert_eq!(remembers(&up).as_ref(), Some(&bed));
        }
    }

    #[test]
    fn a_sign_and_a_head_of_before_are_read() {
        let mut notes = Notes::default();
        let mut sign = Compound::from([
            ("id".to_string(), s("minecraft:sign")),
            ("Text1".to_string(), s(r#"{"text":"Shop"}"#)),
            ("Text2".to_string(), s("null")),
            ("Color".to_string(), s("red")),
            ("GlowingText".to_string(), Tag::Byte(1)),
        ]);
        assert!(block_entity_convert(&mut sign, Form::Modern, &registry(), &mut notes));
        let front = sign.get("front_text").unwrap();
        assert_eq!((front.get("color"), front.get("has_glowing_text")), (Some(&s("red")), Some(&Tag::Byte(1))));
        let lines: Vec<&str> = front.get("messages").and_then(Tag::as_list).unwrap().iter().filter_map(unwrap_str).collect();
        assert_eq!(lines, ["Shop", "", "", ""]);
        assert!(sign.get("Text1").is_none());

        let owner = Compound::from([("Id".to_string(), s("01020304-0506-0708-1112-131415161718")), ("Name".to_string(), s("Ann"))]);
        let mut head = Compound::from([("id".to_string(), s("minecraft:skull")), ("Owner".to_string(), Tag::Compound(owner)), ("Rot".to_string(), Tag::Byte(2))]);
        block_entity_up(&mut head);
        let profile = head.get("profile").unwrap();
        assert_eq!((profile.get("name"), profile.get("id")), (Some(&s("Ann")), Some(&Tag::IntArray(vec![0x01020304, 0x05060708, 0x11121314, 0x15161718]))));
        assert!(head.get("Rot").is_none());
    }

    #[test]
    fn sign_text_changes_form() {
        let side = Compound::from([(
            "messages".to_string(),
            list_of(vec![s(r#"{"text":"Hello"}"#), s(r#"{"color":"red","text":"World"}"#), s(r#"{"text":""}"#), s(r#"{"text":""}"#)], TagType::String),
        )]);
        let mut sign = Compound::from([("id".to_string(), s("minecraft:sign")), ("front_text".to_string(), Tag::Compound(side))]);
        let mut notes = Notes::default();
        assert!(block_entity_convert(&mut sign, Form::Modern, &registry(), &mut notes));
        let msgs = sign.get("front_text").unwrap().get("messages").unwrap().as_list().unwrap();
        assert_eq!(unwrap_str(msgs.get(0).unwrap()), Some("Hello"));
        assert!(msgs.get(1).unwrap().get("color").is_some());
        assert!(block_entity_convert(&mut sign, Form::Classic, &registry(), &mut notes));
        let back = sign.get("front_text").unwrap().get("messages").unwrap().as_list().unwrap();
        assert!(back.get(0).unwrap().as_str().unwrap().contains("Hello"));
    }
}
