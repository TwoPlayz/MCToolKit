//! What a mob is beyond its type and position: gear, saddle and chest, tameness and owner,
//! coat or other variant, and a villager's job and trades.
//!
//! Bedrock component group names and `Variant` numbers are those of Mojang's vanilla behaviour
//! pack (`bedrock-samples`). The groups must match the saved values: the game builds a mob
//! from its groups.

use mctk_nbt::{Compound, List, Tag, TagType};

use crate::block_entity::{item_to_bedrock, item_to_java};
use crate::java_bedrock::EditionReport;

/// Java slot names in the order of Bedrock's `Armor` list.
const ARMOR: [&str; 4] = ["head", "chest", "legs", "feet"];

/// Coats as (Java name, Bedrock group); the Bedrock `Variant` is the place in the list.
const CATS: [(&str, &str); 11] = [
    ("white", "minecraft:cat_white"),
    ("black", "minecraft:cat_tuxedo"),
    ("red", "minecraft:cat_red"),
    ("siamese", "minecraft:cat_siamese"),
    ("british_shorthair", "minecraft:cat_british"),
    ("calico", "minecraft:cat_calico"),
    ("persian", "minecraft:cat_persian"),
    ("ragdoll", "minecraft:cat_ragdoll"),
    ("tabby", "minecraft:cat_tabby"),
    ("all_black", "minecraft:cat_black"),
    ("jellie", "minecraft:cat_jellie"),
];
const WOLVES: [&str; 9] = ["pale", "ashen", "black", "chestnut", "rusty", "snowy", "spotted", "striped", "woods"];
const HORSE_COLORS: [&str; 7] = ["white", "creamy", "chestnut", "brown", "black", "gray", "darkbrown"];
const HORSE_MARKINGS: [&str; 5] = ["none", "white_details", "white_fields", "white_dots", "black_dots"];
const LLAMAS: [&str; 4] = ["creamy", "white", "brown", "gray"];
const PARROTS: [&str; 5] = ["red", "blue", "green", "cyan", "silver"];
const RABBITS: [&str; 6] = ["brown", "white", "black", "splotched", "desert", "salt"];
/// Axolotls in Bedrock's order, and Java's number for each.
const AXOLOTLS: [(&str, i64); 5] = [("lucy", 0), ("cyan", 3), ("gold", 2), ("wild", 1), ("blue", 4)];
const FROGS: [&str; 3] = ["temperate", "cold", "warm"];
/// Professions by Bedrock `Variant`.
const PROFESSIONS: [&str; 15] = [
    "unskilled", "farmer", "fisherman", "shepherd", "fletcher", "librarian", "cartographer", "cleric",
    "armorer", "weaponsmith", "toolsmith", "butcher", "leatherworker", "mason", "nitwit",
];
/// Villager biome types by Bedrock `MarkVariant`.
const BIOMES: [&str; 7] = ["plains", "desert", "jungle", "savanna", "snow", "swamp", "taiga"];
const TIER_EXPERIENCE: [i32; 5] = [0, 10, 70, 150, 250];

fn int(c: &Compound, key: &str) -> Option<i64> {
    c.get(key).and_then(Tag::as_i64)
}

fn bare(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

fn byte(c: &mut Compound, key: &str, on: bool) {
    c.insert(key.into(), Tag::Byte(on as i8));
}

fn compound_list(items: Vec<Compound>) -> Tag {
    if items.is_empty() {
        return Tag::List(List::new(TagType::End));
    }
    Tag::List(List::from_tags(TagType::Compound, items.into_iter().map(Tag::Compound).collect()).expect("compounds"))
}

fn compounds_of<'a>(c: &'a Compound, key: &str) -> impl Iterator<Item = &'a Compound> {
    c.get(key).and_then(Tag::as_list).into_iter().flat_map(|l| l.iter()).filter_map(Tag::as_compound)
}

/// Turns on `group`, dropping whatever `family` had on or off. Actors saved without
/// `definitions` are left without them.
fn set_group(out: &mut Compound, family: &[String], group: &str) {
    let Some(Tag::List(list)) = out.get("definitions") else { return };
    let mut groups: Vec<Tag> = list
        .iter()
        .filter(|t| t.as_str().is_none_or(|g| !family.iter().any(|f| g.get(1..) == Some(f.as_str()))))
        .cloned()
        .collect();
    groups.push(Tag::String(format!("+{group}")));
    out.insert("definitions".into(), Tag::List(List::from_tags(TagType::String, groups).expect("strings")));
}

fn family(prefix: &str, names: &[&str]) -> Vec<String> {
    names.iter().map(|n| format!("{prefix}{n}")).collect()
}

fn groups_of(actor: &Compound) -> Vec<&str> {
    actor
        .get("definitions")
        .and_then(Tag::as_list)
        .into_iter()
        .flat_map(|l| l.iter())
        .filter_map(Tag::as_str)
        .filter_map(|g| g.strip_prefix('+'))
        .collect()
}

// ------------------------------------------------------------------ effects and flags

/// Effect names by Java's numbers before 1.20.2.
const JAVA_EFFECTS: [&str; 33] = [
    "speed", "slowness", "haste", "mining_fatigue", "strength", "instant_health", "instant_damage", "jump_boost",
    "nausea", "regeneration", "resistance", "fire_resistance", "water_breathing", "invisibility", "blindness",
    "night_vision", "hunger", "weakness", "poison", "wither", "health_boost", "absorption", "saturation", "glowing",
    "levitation", "luck", "unluck", "slow_falling", "conduit_power", "dolphins_grace", "bad_omen",
    "hero_of_the_village", "darkness",
];
/// Bedrock's numbers, which part from Java's after saturation.
const BEDROCK_EFFECTS: [&str; 36] = [
    "speed", "slowness", "haste", "mining_fatigue", "strength", "instant_health", "instant_damage", "jump_boost",
    "nausea", "regeneration", "resistance", "fire_resistance", "water_breathing", "invisibility", "blindness",
    "night_vision", "hunger", "weakness", "poison", "wither", "health_boost", "absorption", "saturation",
    "levitation", "fatal_poison", "conduit_power", "slow_falling", "bad_omen", "hero_of_the_village", "darkness",
    "trial_omen", "wind_charged", "weaving", "oozing", "infested", "raid_omen",
];

/// Status effects of a Java mob or player as Bedrock's `mobEffects`.
pub(crate) fn effects_to_bedrock(java: &Compound, out: &mut Compound, report: &mut EditionReport) {
    let mut effects = Vec::new();
    for e in compounds_of(java, "active_effects").chain(compounds_of(java, "ActiveEffects")) {
        let number = int(e, "Id").and_then(|n| JAVA_EFFECTS.get((n - 1).max(0) as usize));
        let Some(name) = e.get("id").and_then(Tag::as_str).map(bare).or(number.copied()) else { continue };
        let Some(id) = BEDROCK_EFFECTS.iter().position(|b| *b == name) else {
            report.skip(&format!("effects: {name}"), 1);
            continue;
        };
        let value = |modern: &str, old: &str, or: i64| int(e, modern).or_else(|| int(e, old)).unwrap_or(or);
        let duration = Tag::Int(value("duration", "Duration", 0) as i32);
        let mut b = Compound::new();
        b.insert("Id".into(), Tag::Byte(id as i8 + 1));
        b.insert("Amplifier".into(), Tag::Byte(value("amplifier", "Amplifier", 0) as i8));
        for key in ["Duration", "DurationEasy", "DurationNormal", "DurationHard"] {
            b.insert(key.into(), duration.clone());
        }
        byte(&mut b, "Ambient", value("ambient", "Ambient", 0) == 1);
        byte(&mut b, "ShowParticles", value("show_particles", "ShowParticles", 1) != 0);
        effects.push(b);
    }
    if !effects.is_empty() {
        out.insert("mobEffects".into(), compound_list(effects));
    }
}

pub(crate) fn effects_to_java(actor: &Compound, out: &mut Compound, report: &mut EditionReport) {
    let mut effects = Vec::new();
    for e in compounds_of(actor, "mobEffects") {
        let Some(name) = int(e, "Id").and_then(|n| BEDROCK_EFFECTS.get((n - 1).max(0) as usize)) else { continue };
        if *name == "fatal_poison" {
            report.skip("effects: fatal_poison", 1);
            continue;
        }
        let mut j = Compound::new();
        j.insert("id".into(), Tag::String(format!("minecraft:{name}")));
        j.insert("amplifier".into(), Tag::Byte(int(e, "Amplifier").unwrap_or(0) as i8));
        j.insert("duration".into(), Tag::Int(int(e, "Duration").unwrap_or(0) as i32));
        byte(&mut j, "ambient", int(e, "Ambient") == Some(1));
        byte(&mut j, "show_particles", int(e, "ShowParticles") != Some(0));
        byte(&mut j, "show_icon", true);
        effects.push(j);
    }
    if !effects.is_empty() {
        out.insert("active_effects".into(), compound_list(effects));
    }
}

/// The saved flags that keep a mob as it was: (Java, Bedrock). Java's `NoAI` has no
/// counterpart a Bedrock world saves.
const FLAGS: [(&str, &str); 3] = [
    ("PersistenceRequired", "Persistent"),
    ("Invulnerable", "Invulnerable"),
    ("CanPickUpLoot", "canPickupItems"),
];

fn flags_to_bedrock(java: &Compound, out: &mut Compound) {
    for (j, b) in FLAGS {
        if let Some(v) = int(java, j) {
            byte(out, b, v != 0);
        }
    }
}

fn flags_to_java(actor: &Compound, out: &mut Compound) {
    for (j, b) in FLAGS {
        if int(actor, b) == Some(1) {
            byte(out, j, true);
        }
    }
}

// ------------------------------------------------------------------ Java → Bedrock
/// A Java mob's gear by modern slot name, from either form Java saves it in.
fn java_gear(java: &Compound) -> Compound {
    let mut gear = java.get("equipment").and_then(Tag::as_compound).cloned().unwrap_or_default();
    for (key, slots) in [("ArmorItems", &["feet", "legs", "chest", "head"][..]), ("HandItems", &["mainhand", "offhand"][..])] {
        if let Some(Tag::List(list)) = java.get(key) {
            for (slot, item) in slots.iter().zip(list.iter()) {
                if let Some(c) = item.as_compound().filter(|c| !c.is_empty()) {
                    gear.insert(slot.to_string(), Tag::Compound(c.clone()));
                }
            }
        }
    }
    for (key, slot) in [("SaddleItem", "saddle"), ("ArmorItem", "body"), ("DecorItem", "body"), ("body_armor_item", "body")] {
        if let Some(c) = java.get(key).and_then(Tag::as_compound) {
            gear.insert(slot.into(), Tag::Compound(c.clone()));
        }
    }
    gear
}

fn stack_to_bedrock(item: &Compound, report: &mut EditionReport) -> Option<Compound> {
    let mut out = item_to_bedrock(item, report)?;
    out.shift_remove("Slot");
    Some(out)
}

fn gear_to_bedrock(java: &Compound, kind: &str, out: &mut Compound, report: &mut EditionReport) {
    let gear = java_gear(java);
    let mut stack = |slot: &str| {
        gear.get(slot).and_then(Tag::as_compound).and_then(|c| stack_to_bedrock(c, report))
    };
    let armor: Vec<Option<Compound>> = ARMOR.iter().chain(&["body"]).map(|s| stack(s)).collect();
    let body = armor[4].clone();
    if armor.iter().any(Option::is_some) {
        out.insert("Armor".into(), compound_list(armor.into_iter().map(Option::unwrap_or_default).collect()));
    }
    for (slot, key) in [("mainhand", "Mainhand"), ("offhand", "Offhand")] {
        if let Some(item) = stack(slot) {
            out.insert(key.into(), compound_list(vec![item]));
        }
    }
    let saddle = stack("saddle");
    let saddled = saddle.is_some() || int(java, "Saddle") == Some(1);
    if saddled {
        byte(out, "Saddled", true);
        if matches!(kind, "pig" | "horse" | "donkey" | "mule") {
            let names = [format!("minecraft:{kind}_saddled"), format!("minecraft:{kind}_unsaddled")];
            set_group(out, &names, &names[0].clone());
        }
    }
    // Horses and their kind keep saddle, armor and chest in one list.
    if !matches!(kind, "horse" | "donkey" | "mule" | "llama" | "trader_llama" | "skeleton_horse" | "zombie_horse" | "camel") {
        return;
    }
    let mut held = Vec::new();
    let mut put = |slot: i64, mut item: Compound| {
        item.insert("Slot".into(), Tag::Byte(slot as i8));
        held.push(item);
    };
    if let Some(item) = saddle {
        put(0, item);
    }
    // (Where a horse has its saddle, a llama has its carpet.)
    if let Some(item) = body {
        put(if matches!(kind, "llama" | "trader_llama") { 0 } else { 1 }, item);
    }
    let chested = int(java, "ChestedHorse") == Some(1);
    if chested {
        byte(out, "Chested", true);
        if matches!(kind, "donkey" | "mule" | "llama") {
            let names = [format!("minecraft:{kind}_chested"), format!("minecraft:{kind}_unchested")];
            set_group(out, &names, &names[0].clone());
        }
        for item in compounds_of(java, "Items") {
            if let Some(converted) = stack_to_bedrock(item, report) {
                put((int(item, "Slot").unwrap_or(0) + 1).clamp(1, 15), converted);
            }
        }
    }
    if !held.is_empty() {
        out.insert("ChestItems".into(), compound_list(held));
    }
}

fn tame_to_bedrock(java: &Compound, kind: &str, player: Option<&[i32]>, out: &mut Compound, report: &mut EditionReport) {
    let owner = match java.get("Owner") {
        Some(Tag::IntArray(a)) => Some(a.as_slice()),
        _ => None,
    };
    let pet = matches!(kind, "wolf" | "cat" | "parrot");
    let mount = matches!(kind, "horse" | "donkey" | "mule" | "llama" | "trader_llama");
    let tamed = (pet && owner.is_some()) || (mount && int(java, "Tame") == Some(1));
    if int(java, "Sitting") == Some(1) {
        byte(out, "Sitting", true);
    }
    if !tamed {
        return;
    }
    byte(out, "IsTamed", true);
    let group = format!("minecraft:{kind}_{}", if pet { "tame" } else { "tamed" });
    set_group(out, &[format!("minecraft:{kind}_wild"), group.clone()], &group);
    match owner {
        Some(o) if Some(o) == player => {
            out.insert("OwnerNew".into(), Tag::Long(crate::entity::PLAYER_ID));
        }
        Some(_) => report.skip(&format!("entity owners: minecraft:{kind} owned by another player"), 1),
        None => {}
    }
    if matches!(kind, "wolf" | "cat") {
        out.insert("Color".into(), Tag::Byte(int(java, "CollarColor").unwrap_or(14) as i8));
    }
}

fn variant_to_bedrock(java: &Compound, kind: &str, out: &mut Compound) {
    let name = |keys: &[&str]| keys.iter().find_map(|k| java.get(*k).and_then(Tag::as_str)).map(bare);
    // Sets `Variant` and the group of the same coat from a list of names.
    let pick = |out: &mut Compound, i: Option<usize>, groups: Vec<String>| {
        let Some(i) = i.filter(|i| *i < groups.len()) else { return };
        out.insert("Variant".into(), Tag::Int(i as i32));
        set_group(out, &groups, &groups[i].clone());
    };
    match kind {
        "cat" => {
            let i = name(&["variant"]).and_then(|v| CATS.iter().position(|(j, _)| *j == v));
            pick(out, i, CATS.iter().map(|(_, g)| g.to_string()).collect());
        }
        "wolf" => {
            let i = name(&["variant"]).and_then(|v| WOLVES.iter().position(|j| *j == v));
            pick(out, i, family("minecraft:wolf_", &WOLVES));
        }
        "horse" => {
            let Some(v) = int(java, "Variant") else { return };
            pick(out, Some((v & 0xff) as usize), family("minecraft:base_", &HORSE_COLORS));
            let mark = ((v >> 8) & 0xff) as usize;
            if mark < HORSE_MARKINGS.len() {
                out.insert("MarkVariant".into(), Tag::Int(mark as i32));
                let groups = family("minecraft:markings_", &HORSE_MARKINGS);
                set_group(out, &groups, &groups[mark].clone());
            }
        }
        "llama" | "trader_llama" => pick(out, int(java, "Variant").map(|v| v as usize), family("minecraft:llama_", &LLAMAS)),
        "parrot" => pick(out, int(java, "Variant").map(|v| v as usize), family("minecraft:parrot_", &PARROTS)),
        "rabbit" => pick(out, int(java, "RabbitType").map(|v| v as usize), family("coat_", &RABBITS)),
        "axolotl" => {
            let i = int(java, "Variant").and_then(|v| AXOLOTLS.iter().position(|(_, j)| *j == v));
            pick(out, i, AXOLOTLS.iter().map(|(n, _)| format!("axolotl_{n}")).collect());
        }
        "fox" => {
            let i = name(&["Type"]).map(|t| (t == "snow") as usize);
            pick(out, i, family("minecraft:fox_", &["red", "arctic"]));
        }
        "mooshroom" => {
            let i = name(&["Type"]).map(|t| (t == "brown") as usize);
            pick(out, i, family("minecraft:mooshroom_", &["red", "brown"]));
        }
        "frog" => {
            let i = name(&["variant"]).and_then(|v| FROGS.iter().position(|j| *j == v));
            pick(out, i, FROGS.iter().map(|f| format!("{f}_frog")).collect());
        }
        "slime" | "magma_cube" => {
            let Some(size) = int(java, "Size") else { return };
            let (group, value) = match size {
                0 => ("small", 1),
                1 => ("medium", 2),
                _ => ("large", 4),
            };
            out.insert("Variant".into(), Tag::Int(value));
            let groups = family("minecraft:slime_", &["small", "medium", "large"]);
            set_group(out, &groups, &format!("minecraft:slime_{group}"));
        }
        "pig" | "cow" | "chicken" => {
            if let Some(climate) = name(&["variant"]) {
                let properties = Compound::from([("minecraft:climate_variant".to_string(), Tag::String(climate.into()))]);
                out.insert("properties".into(), Tag::Compound(properties));
            }
        }
        _ => {}
    }
}

fn villager_to_bedrock(java: &Compound, kind: &str, out: &mut Compound, report: &mut EditionReport) {
    if let Some(data) = java.get("VillagerData").and_then(Tag::as_compound) {
        let value = |k: &str| data.get(k).and_then(Tag::as_str).map(bare).unwrap_or("");
        let job = match value("profession") {
            "none" | "" => 0,
            p => PROFESSIONS.iter().position(|j| *j == p).unwrap_or(0),
        };
        let biome = BIOMES.iter().position(|b| *b == value("type")).unwrap_or(0);
        let level = int(data, "level").unwrap_or(1).clamp(1, 5);
        out.insert("Variant".into(), Tag::Int(job as i32));
        out.insert("MarkVariant".into(), Tag::Int(biome as i32));
        out.insert("TradeTier".into(), Tag::Int(level as i32 - 1));
        out.insert("PreferredProfession".into(), Tag::String(if job == 0 { String::new() } else { PROFESSIONS[job].into() }));
        set_group(out, &family("", &PROFESSIONS), PROFESSIONS[job]);
        if kind == "villager" {
            let behavior = if job == 1 { "behavior_peasant" } else { "behavior_non_peasant" };
            set_group(out, &family("behavior_", &["peasant", "non_peasant"]), behavior);
            let schedule = match job {
                0 => "jobless_schedule",
                1 => "farmer_schedule",
                14 => "basic_schedule",
                _ => "work_schedule",
            };
            set_group(out, &family("", &["jobless_schedule", "farmer_schedule", "basic_schedule", "work_schedule"]), schedule);
        }
    }
    if let Some(xp) = int(java, "Xp") {
        out.insert("TradeExperience".into(), Tag::Int(xp as i32));
    }
    let Some(offers) = java.get("Offers").and_then(Tag::as_compound) else { return };
    let level = out.get("TradeTier").and_then(Tag::as_i64).unwrap_or(0);
    let mut recipes = Vec::new();
    for (i, r) in compounds_of(offers, "Recipes").enumerate() {
        let mut stack = |k: &str| {
            r.get(k)
                .and_then(Tag::as_compound)
                .filter(|c| c.get("id").and_then(Tag::as_str) != Some("minecraft:air"))
                .and_then(|c| stack_to_bedrock(c, report))
        };
        let (Some(buy), buy_b, Some(sell)) = (stack("buy"), stack("buyB"), stack("sell")) else {
            report.skip("villager trades with an item Bedrock has no form for", 1);
            continue;
        };
        let count = |c: &Compound| Tag::Int(int(c, "Count").unwrap_or(1) as i32);
        let number = |k: &str, d: i64| Tag::Int(int(r, k).unwrap_or(d) as i32);
        let mut t = Compound::new();
        t.insert("buyCountA".into(), count(&buy));
        t.insert("buyCountB".into(), buy_b.as_ref().map_or(Tag::Int(0), count));
        t.insert("buyA".into(), Tag::Compound(buy));
        if let Some(b) = buy_b {
            t.insert("buyB".into(), Tag::Compound(b));
        }
        t.insert("sell".into(), Tag::Compound(sell));
        t.insert("uses".into(), number("uses", 0));
        t.insert("maxUses".into(), number("maxUses", 12));
        t.insert("traderExp".into(), number("xp", 1));
        t.insert("demand".into(), number("demand", 0));
        byte(&mut t, "rewardExp", int(r, "rewardExp") != Some(0));
        let multiplier = r.get("priceMultiplier").and_then(Tag::as_f64).unwrap_or(0.05);
        t.insert("priceMultiplierA".into(), Tag::Float(multiplier as f32));
        t.insert("priceMultiplierB".into(), Tag::Float(0.0));
        // Java does not record a trade's level; each level adds two trades.
        t.insert("tier".into(), Tag::Int((i as i64 / 2).min(level) as i32));
        recipes.push(t);
    }
    let tiers = TIER_EXPERIENCE
        .iter()
        .enumerate()
        .map(|(tier, xp)| Compound::from([(tier.to_string(), Tag::Int(*xp))]))
        .collect();
    let mut converted = Compound::new();
    converted.insert("Recipes".into(), compound_list(recipes));
    converted.insert("TierExpRequirements".into(), compound_list(tiers));
    out.insert("Offers".into(), Tag::Compound(converted));
}

/// Adds a Java mob's details to its Bedrock actor. `player` is the UUID of the world's player,
/// whose pets stay theirs.
pub(crate) fn to_bedrock(java: &Compound, player: Option<&[i32]>, out: &mut Compound, report: &mut EditionReport) {
    let Some(kind) = java.get("id").and_then(Tag::as_str).map(bare).map(str::to_string) else { return };
    gear_to_bedrock(java, &kind, out, report);
    tame_to_bedrock(java, &kind, player, out, report);
    variant_to_bedrock(java, &kind, out);
    effects_to_bedrock(java, out, report);
    flags_to_bedrock(java, out);
    if matches!(kind.as_str(), "villager" | "zombie_villager" | "wandering_trader") {
        villager_to_bedrock(java, &kind, out, report);
    }
}

/// Gives a Bedrock villager actor a job (a Java name; `none` for none), with the variant,
/// schedule and component groups that go with it. Its biome and level are kept.
pub(crate) fn set_bedrock_villager(actor: &mut Compound, job: &str) {
    let kind = actor.get("identifier").and_then(Tag::as_str).map(bare).unwrap_or("").trim_end_matches("_v2").to_string();
    let biome = int(actor, "MarkVariant").and_then(|n| BIOMES.get(n.max(0) as usize)).copied().unwrap_or("plains");
    let data = Compound::from([
        ("profession".to_string(), Tag::String(job.to_string())),
        ("type".to_string(), Tag::String(biome.to_string())),
        ("level".to_string(), Tag::Int(int(actor, "TradeTier").unwrap_or(0) as i32 + 1)),
    ]);
    let java = Compound::from([("VillagerData".to_string(), Tag::Compound(data))]);
    villager_to_bedrock(&java, &kind, actor, &mut EditionReport::default());
}

/// A Bedrock villager's job; `None` for anything that keeps none.
pub(crate) fn bedrock_villager_job(actor: &Compound) -> Option<&'static str> {
    let kind = actor.get("identifier").and_then(Tag::as_str).map(bare)?;
    if !kind.trim_end_matches("_v2").ends_with("villager") {
        return None;
    }
    let job = int(actor, "Variant").unwrap_or(0);
    Some(if job == 0 { "none" } else { PROFESSIONS.get(job as usize).copied().unwrap_or("none") })
}

// ------------------------------------------------------------------ Bedrock → Java
fn stack_to_java(item: &Compound, report: &mut EditionReport) -> Option<Compound> {
    let mut out = item_to_java(item, report)?;
    out.shift_remove("Slot");
    Some(out)
}

fn gear_to_java(actor: &Compound, kind: &str, out: &mut Compound, report: &mut EditionReport) {
    let mut gear = Compound::new();
    for (slot, item) in ARMOR.iter().chain(&["body"]).zip(compounds_of(actor, "Armor")) {
        if let Some(c) = stack_to_java(item, report) {
            gear.insert(slot.to_string(), Tag::Compound(c));
        }
    }
    for (slot, key) in [("mainhand", "Mainhand"), ("offhand", "Offhand")] {
        if let Some(c) = compounds_of(actor, key).next().and_then(|i| stack_to_java(i, report)) {
            gear.insert(slot.into(), Tag::Compound(c));
        }
    }
    if int(actor, "Saddled") == Some(1) {
        let saddle = Compound::from([
            ("id".to_string(), Tag::String("minecraft:saddle".into())),
            ("count".to_string(), Tag::Int(1)),
        ]);
        gear.insert("saddle".into(), Tag::Compound(saddle));
    }
    if matches!(kind, "horse" | "donkey" | "mule" | "llama" | "trader_llama" | "skeleton_horse" | "zombie_horse" | "camel") {
        let chested = int(actor, "Chested") == Some(1);
        let llama = matches!(kind, "llama" | "trader_llama");
        let mut items = Vec::new();
        // (Until 1.9.8 a llama got its carpet where its first stack belongs. That it wears it says its armor.)
        let carpet = compounds_of(actor, "Armor").nth(4).filter(|worn| llama && worn.contains_key("Name") && compounds_of(actor, "ChestItems").all(|i| int(i, "Slot") != Some(0)));
        for item in compounds_of(actor, "ChestItems") {
            let slot = int(item, "Slot").unwrap_or(0);
            let Some(mut c) = stack_to_java(item, report) else { continue };
            match slot {
                1 if carpet.is_some_and(|worn| worn.iter().all(|(k, v)| item.get(k) == Some(v))) => {}
                0 => {
                    gear.insert(if llama { "body" } else { "saddle" }.into(), Tag::Compound(c));
                }
                1 if !llama && !matches!(kind, "donkey" | "mule") => {
                    gear.insert("body".into(), Tag::Compound(c));
                }
                _ if chested => {
                    c.insert("Slot".into(), Tag::Byte((slot - 1).max(0) as i8));
                    items.push(c);
                }
                _ => {}
            }
        }
        if chested {
            byte(out, "ChestedHorse", true);
            out.insert("Items".into(), compound_list(items));
        }
    }
    if !gear.is_empty() {
        out.insert("equipment".into(), Tag::Compound(gear));
    }
}

fn tame_to_java(actor: &Compound, kind: &str, out: &mut Compound) {
    if int(actor, "Sitting") == Some(1) {
        byte(out, "Sitting", true);
    }
    if int(actor, "IsTamed") != Some(1) {
        return;
    }
    if matches!(kind, "horse" | "donkey" | "mule" | "llama" | "trader_llama") {
        byte(out, "Tame", true);
    }
    if let Some(owner) = int(actor, "OwnerNew").filter(|o| *o != -1) {
        out.insert("Owner".into(), crate::entity::uuid_from(owner));
    }
    if matches!(kind, "wolf" | "cat") {
        let color = int(actor, "Color").unwrap_or(14);
        out.insert("CollarColor".into(), Tag::Byte(color as i8));
    }
}

fn variant_to_java(actor: &Compound, kind: &str, out: &mut Compound) {
    let variant = int(actor, "Variant");
    let at = |names: &[&str]| variant.and_then(|v| names.get(v as usize)).map(|n| format!("minecraft:{n}"));
    let text = |out: &mut Compound, key: &str, value: Option<String>| {
        if let Some(v) = value {
            out.insert(key.into(), Tag::String(v));
        }
    };
    let number = |out: &mut Compound, key: &str, value: Option<i64>| {
        if let Some(v) = value {
            out.insert(key.into(), Tag::Int(v as i32));
        }
    };
    match kind {
        "cat" => {
            let names: Vec<&str> = CATS.iter().map(|(j, _)| *j).collect();
            text(out, "variant", at(&names));
        }
        "wolf" => text(out, "variant", at(&WOLVES)),
        "frog" => text(out, "variant", at(&FROGS)),
        "horse" => number(out, "Variant", variant.map(|v| v | (int(actor, "MarkVariant").unwrap_or(0) << 8))),
        "llama" | "trader_llama" | "parrot" => number(out, "Variant", variant),
        "rabbit" => number(out, "RabbitType", variant),
        "axolotl" => number(out, "Variant", variant.and_then(|v| AXOLOTLS.get(v as usize)).map(|a| a.1)),
        // These two are plain strings, not ids.
        "fox" => text(out, "Type", variant.map(|v| if v == 1 { "snow" } else { "red" }.into())),
        "mooshroom" => text(out, "Type", variant.map(|v| if v == 1 { "brown" } else { "red" }.into())),
        "slime" | "magma_cube" => number(out, "Size", variant.map(|v| (v - 1).max(0))),
        "pig" | "cow" | "chicken" => {
            let climate = actor.get("properties").and_then(|p| p.get("minecraft:climate_variant")).and_then(Tag::as_str);
            text(out, "variant", climate.map(|c| format!("minecraft:{c}")));
        }
        _ => {}
    }
}

fn villager_to_java(actor: &Compound, kind: &str, out: &mut Compound, report: &mut EditionReport) {
    if kind != "wandering_trader" {
        let groups = groups_of(actor);
        let job = PROFESSIONS
            .iter()
            .position(|p| groups.contains(p))
            .or_else(|| int(actor, "Variant").map(|v| v as usize))
            .filter(|j| *j < PROFESSIONS.len())
            .unwrap_or(0);
        let biome = int(actor, "MarkVariant").and_then(|v| BIOMES.get(v as usize)).unwrap_or(&"plains");
        let mut data = Compound::new();
        data.insert("profession".into(), Tag::String(format!("minecraft:{}", if job == 0 { "none" } else { PROFESSIONS[job] })));
        data.insert("type".into(), Tag::String(format!("minecraft:{biome}")));
        data.insert("level".into(), Tag::Int(int(actor, "TradeTier").unwrap_or(0).clamp(0, 4) as i32 + 1));
        out.insert("VillagerData".into(), Tag::Compound(data));
        if let Some(xp) = int(actor, "TradeExperience") {
            out.insert("Xp".into(), Tag::Int(xp as i32));
        }
    }
    let Some(offers) = actor.get("Offers").and_then(Tag::as_compound) else { return };
    let mut recipes = Vec::new();
    for r in compounds_of(offers, "Recipes") {
        let mut stack = |k: &str| r.get(k).and_then(Tag::as_compound).and_then(|c| stack_to_java(c, report));
        let (Some(buy), buy_b, Some(sell)) = (stack("buyA"), stack("buyB"), stack("sell")) else {
            report.skip("villager trades with an item Java has no form for", 1);
            continue;
        };
        let number = |k: &str, d: i64| Tag::Int(int(r, k).unwrap_or(d) as i32);
        let mut t = Compound::new();
        t.insert("buy".into(), Tag::Compound(buy));
        if let Some(b) = buy_b {
            t.insert("buyB".into(), Tag::Compound(b));
        }
        t.insert("sell".into(), Tag::Compound(sell));
        t.insert("uses".into(), number("uses", 0));
        t.insert("maxUses".into(), number("maxUses", 12));
        t.insert("xp".into(), number("traderExp", 1));
        t.insert("demand".into(), number("demand", 0));
        byte(&mut t, "rewardExp", int(r, "rewardExp") != Some(0));
        let multiplier = r.get("priceMultiplierA").and_then(Tag::as_f64).unwrap_or(0.05);
        t.insert("priceMultiplier".into(), Tag::Float(multiplier as f32));
        recipes.push(t);
    }
    out.insert("Offers".into(), Tag::Compound(Compound::from([("Recipes".to_string(), compound_list(recipes))])));
}

/// Adds a Bedrock actor's details to its Java entity, whose id is already set.
pub(crate) fn to_java(actor: &Compound, out: &mut Compound, report: &mut EditionReport) {
    let Some(kind) = out.get("id").and_then(Tag::as_str).map(bare).map(str::to_string) else { return };
    gear_to_java(actor, &kind, out, report);
    tame_to_java(actor, &kind, out);
    variant_to_java(actor, &kind, out);
    effects_to_java(actor, out, report);
    flags_to_java(actor, out);
    if matches!(kind.as_str(), "villager" | "zombie_villager" | "wandering_trader") {
        villager_to_java(actor, &kind, out, report);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{ActorIds, actor_to_java, entity_to_actor};

    fn s(v: &str) -> Tag {
        Tag::String(v.into())
    }

    fn mob(id: &str, fields: &[(&str, Tag)]) -> Compound {
        let mut c = Compound::new();
        c.insert("id".into(), s(id));
        c.insert("Health".into(), Tag::Float(10.0));
        let pos = vec![Tag::Double(1.0), Tag::Double(64.0), Tag::Double(1.0)];
        c.insert("Pos".into(), Tag::List(List::from_tags(TagType::Double, pos).unwrap()));
        for (k, v) in fields {
            c.insert((*k).into(), v.clone());
        }
        c
    }

    fn there_and_back(java: &Compound, player: Option<Vec<i32>>) -> (Compound, Compound) {
        let mut ids = ActorIds::default();
        ids.player = player;
        let mut report = EditionReport::default();
        let actor = entity_to_actor(java, (0, 0), &mut ids, &mut report).unwrap().nbt;
        let back = actor_to_java(&actor, (0, 0), &mut report).unwrap();
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
        (actor, back)
    }

    fn item(id: &str, count: i32) -> Tag {
        Tag::Compound(Compound::from([("id".to_string(), s(id)), ("count".to_string(), Tag::Int(count))]))
    }

    #[test]
    fn a_villager_keeps_its_job_level_and_trades() {
        let data = Compound::from([
            ("profession".to_string(), s("minecraft:librarian")),
            ("type".to_string(), s("minecraft:taiga")),
            ("level".to_string(), Tag::Int(3)),
        ]);
        let trade = Compound::from([
            ("buy".to_string(), item("minecraft:emerald", 7)),
            ("sell".to_string(), item("minecraft:bookshelf", 1)),
            ("maxUses".to_string(), Tag::Int(12)),
            ("xp".to_string(), Tag::Int(5)),
        ]);
        let offers = Compound::from([("Recipes".to_string(), compound_list(vec![trade]))]);
        let java = mob("minecraft:villager", &[("VillagerData", Tag::Compound(data.clone())), ("Offers", Tag::Compound(offers)), ("Xp", Tag::Int(80))]);
        let (actor, back) = there_and_back(&java, None);
        let groups = groups_of(&actor);
        assert!(groups.contains(&"librarian") && !groups.contains(&"weaponsmith"), "{groups:?}");
        assert_eq!(actor.get("Variant"), Some(&Tag::Int(5)));
        assert_eq!(back.get("VillagerData"), Some(&Tag::Compound(data)));
        assert_eq!(back.get("Xp"), Some(&Tag::Int(80)));
        let trade = back.get("Offers").and_then(|o| o.get("Recipes")).and_then(Tag::as_list).and_then(|l| l.get(0)).unwrap();
        assert_eq!(trade.get("buy").and_then(|b| b.get("count")), Some(&Tag::Int(7)));
        assert_eq!(trade.get("xp"), Some(&Tag::Int(5)));
    }

    #[test]
    fn a_pet_keeps_its_owner_coat_and_collar() {
        let owner = vec![1, 2, 3, 4];
        let java = mob("minecraft:cat", &[("Owner", Tag::IntArray(owner.clone())), ("variant", s("minecraft:all_black")), ("CollarColor", Tag::Byte(11)), ("Sitting", Tag::Byte(1))]);
        let (actor, back) = there_and_back(&java, Some(owner));
        let groups = groups_of(&actor);
        assert!(groups.contains(&"minecraft:cat_black") && groups.contains(&"minecraft:cat_tame"), "{groups:?}");
        assert!(!groups.contains(&"minecraft:cat_wild") && !groups.contains(&"minecraft:cat_tabby"), "{groups:?}");
        assert_eq!(actor.get("OwnerNew"), Some(&Tag::Long(crate::entity::PLAYER_ID)));
        assert_eq!(back.get("variant"), Some(&s("minecraft:all_black")));
        assert_eq!(back.get("CollarColor"), Some(&Tag::Byte(11)));
        assert!(back.contains_key("Owner") && back.get("Sitting") == Some(&Tag::Byte(1)));
    }

    #[test]
    fn a_chested_donkey_and_an_armed_zombie_keep_their_things() {
        let slot = Compound::from([("id".to_string(), s("minecraft:apple")), ("count".to_string(), Tag::Int(3)), ("Slot".to_string(), Tag::Byte(4))]);
        let donkey = mob("minecraft:donkey", &[("Tame", Tag::Byte(1)), ("ChestedHorse", Tag::Byte(1)), ("Items", compound_list(vec![slot]))]);
        let (_, back) = there_and_back(&donkey, None);
        let held = back.get("Items").and_then(Tag::as_list).and_then(|l| l.get(0)).unwrap();
        assert_eq!(held.get("Slot"), Some(&Tag::Byte(4)));
        assert_eq!(back.get("Tame"), Some(&Tag::Byte(1)));

        // A llama's carpet is in the first place, and what it carries comes right after.
        let first = Compound::from([("id".to_string(), s("minecraft:apple")), ("count".to_string(), Tag::Int(3)), ("Slot".to_string(), Tag::Byte(0))]);
        let worn = Compound::from([("body".to_string(), item("minecraft:red_carpet", 1))]);
        let llama = mob("minecraft:llama", &[("Tame", Tag::Byte(1)), ("ChestedHorse", Tag::Byte(1)), ("equipment", Tag::Compound(worn)), ("Items", compound_list(vec![first]))]);
        let (actor, back) = there_and_back(&llama, None);
        let there: Vec<_> = compounds_of(&actor, "ChestItems").map(|i| (int(i, "Slot"), i.get("Name").and_then(Tag::as_str))).collect();
        assert_eq!(there, [(Some(0), Some("minecraft:red_carpet")), (Some(1), Some("minecraft:apple"))]);
        assert_eq!(back.get("equipment").and_then(|e| e.get("body")).and_then(|i| i.get("id")), Some(&s("minecraft:red_carpet")));
        assert!(back.get("equipment").is_some_and(|e| e.get("saddle").is_none()));
        let held = back.get("Items").and_then(Tag::as_list).unwrap();
        assert_eq!((held.len(), held.get(0).and_then(|i| i.get("Slot"))), (1, Some(&Tag::Byte(0))));
        // Worlds of ours from before have the carpet in the second place, beside what it carries first. One without a carpet keeps all it has.
        let mut before = actor.clone();
        if let Some(Tag::List(l)) = before.get_mut("ChestItems") {
            l.iter_mut().filter_map(Tag::as_compound_mut).for_each(|i| drop(i.insert("Slot".into(), Tag::Byte(1))));
        }
        let read = |actor: &Compound| {
            let mut java = mob("minecraft:llama", &[]);
            to_java(actor, &mut java, &mut EditionReport::default());
            let names = compounds_of(&java, "Items").filter_map(|i| i.get("id")?.as_str().map(str::to_string)).collect::<Vec<_>>();
            (java.get("equipment").is_some_and(|e| e.get("body").is_some()), names)
        };
        assert_eq!(read(&before), (true, vec!["minecraft:apple".to_string()]));
        before.shift_remove("Armor");
        assert_eq!(read(&before), (false, vec!["minecraft:red_carpet".to_string(), "minecraft:apple".to_string()]));
        before.insert("Armor".into(), compound_list(vec![Compound::new(); 5]));
        assert_eq!(read(&before).1.len(), 2);

        let gear = Compound::from([("head".to_string(), item("minecraft:iron_helmet", 1)), ("mainhand".to_string(), item("minecraft:iron_sword", 1))]);
        let zombie = mob("minecraft:zombie", &[("equipment", Tag::Compound(gear))]);
        let (_, back) = there_and_back(&zombie, None);
        let eq = back.get("equipment").and_then(Tag::as_compound).unwrap();
        assert_eq!(eq.get("head").and_then(|i| i.get("id")), Some(&s("minecraft:iron_helmet")));
        assert_eq!(eq.get("mainhand").and_then(|i| i.get("id")), Some(&s("minecraft:iron_sword")));
    }
}
