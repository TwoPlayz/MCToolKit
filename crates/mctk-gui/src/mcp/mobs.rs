//! What the app's right-click menus do to mobs, armor stands, item frames, riders, potion
//! clouds and special blocks, as tools. The edits are the app's own (see `mob_edit`).

use mctk_nbt::{Compound, List, Tag, TagType};
use serde_json::{Value, json};

use super::build::point;
use super::tools::{dimension, position, read, scoped};
use crate::edit::blocks::ChunkEdit;
use crate::edit::chunks::{Base, Editor};
use crate::edit::tools;
use crate::effects::{EffectEdit, Holder};
use crate::item_edit::StackEdit;
use crate::mob_edit::{self, MobEdit, Slot, StackForm, TradeEdit};
use crate::workspace::{EntityChange, Workspace};
use crate::world_picker::UiEdition;

const UNSAVED: &str = "call save_world to write it";

fn cell(p: [f64; 3]) -> [i32; 3] {
    p.map(|v| v.floor() as i32)
}

fn chunk_of(p: [f64; 3]) -> (i32, i32) {
    (cell(p)[0].div_euclid(16), cell(p)[2].div_euclid(16))
}

/// The entity standing at `at`, as saved, with its chunk's data version.
fn standing(ws: &mut Workspace, dim: &str, at: [f64; 3]) -> Result<(Compound, Option<i64>), String> {
    let found = read(ws, dim, |ed| {
        let dv = tools::chunk_version(ed, at);
        // (Of several in one place, the one `edit_entity_at` changes.)
        tools::standing_at(ed, at).map(|c| (c, (dv > 0).then_some(dv)))
    })?;
    found.ok_or_else(|| "no entity stands at that pos (get_entities gives the exact one)".into())
}

pub(super) fn seats(args: &Value) -> Vec<usize> {
    args["rider"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(|v| v as usize).collect()
}

fn item_id(name: &str) -> Result<String, String> {
    let name = name.trim().to_lowercase().replace(' ', "_");
    let id = if name.contains(':') { name } else { format!("minecraft:{name}") };
    let known = mctk_registry::builtin::java(mctk_registry::builtin::java_versions()[0]).is_some_and(|r| r.has_item(&id));
    if known { Ok(id) } else { Err(format!("there is no item `{id}` (see list_items)")) }
}

/// A stack asked for: `"diamond_sword"` or `{item, count, name, unbreakable, enchantments,
/// potion_effects}`.
struct Wanted {
    id: String,
    count: i64,
    edits: Vec<StackEdit>,
    enchantments: Vec<(String, i64)>,
    effects: Vec<(String, i64, i64)>,
}

/// `[{id, level, seconds, forever}]` as (id, amplifier, ticks).
pub(super) fn effect_list(v: &Value) -> Result<Vec<(String, i64, i64)>, String> {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|e| {
            let id = e.as_str().or_else(|| e["id"].as_str()).ok_or("each effect needs an `id`")?.trim_start_matches("minecraft:").to_string();
            let ticks = if e["forever"].as_bool() == Some(true) { -1 } else { e["seconds"].as_i64().unwrap_or(30).max(0) * 20 };
            Ok((id, e["level"].as_i64().unwrap_or(1).max(1) - 1, ticks))
        })
        .collect()
}

/// The stack asked for. A world that writes its stacks as `form` has to have the item.
fn wanted(v: &Value, form: StackForm) -> Result<Wanted, String> {
    let name = v.as_str().or_else(|| v["item"].as_str()).ok_or("a stack is an item name, or {item, count, ...}")?;
    let id = item_id(name)?;
    if !form.has(&id) {
        return Err(format!("this world's version of the game has no item `{id}`"));
    }
    let mut out = Wanted { id, count: v["count"].as_i64().unwrap_or(1).clamp(1, 127), edits: Vec::new(), enchantments: Vec::new(), effects: effect_list(&v["potion_effects"])? };
    if let Some(n) = v["name"].as_str() {
        out.edits.push(StackEdit::Name(n.to_string()));
    }
    if let Some(on) = v["unbreakable"].as_bool() {
        out.edits.push(StackEdit::Unbreakable(on));
    }
    if let Some(e) = v["enchantments"].as_object() {
        for (id, level) in e {
            let id = id.trim_start_matches("minecraft:");
            let Some(known) = crate::enchant::ALL.iter().find(|a| a.0.trim_start_matches("minecraft:") == id) else {
                return Err(format!("there is no enchantment `{id}`"));
            };
            // (Those worlds keep them by number.)
            if known.2 < 0 && matches!(form, StackForm::Numeric | StackForm::Named(_)) {
                return Err(format!("this world's version of the game has no enchantment `{id}`"));
            }
            out.enchantments.push((format!("minecraft:{id}"), level.as_i64().unwrap_or(1).clamp(1, 255)));
        }
    }
    Ok(out)
}

/// The name, enchantments and effects asked for, put on a stack.
fn finish(stack: &mut Compound, w: &Wanted, dv: Option<i64>) {
    for e in &w.edits {
        e.apply(stack, dv);
    }
    for (id, level) in &w.enchantments {
        crate::enchant::set(stack, id, Some(*level), dv);
    }
    for (n, (id, amplifier, ticks)) in w.effects.iter().enumerate() {
        for edit in [EffectEdit::Add(id.clone()), EffectEdit::Amplifier(n, *amplifier), EffectEdit::Duration(n, *ticks)] {
            edit.apply(stack, Holder::Potion, dv);
        }
    }
}

fn slot_named(name: &str) -> Result<Slot, String> {
    Ok(match name.to_lowercase().replace('_', "").as_str() {
        "head" => Slot::Head,
        "chest" => Slot::Chest,
        "legs" => Slot::Legs,
        "feet" => Slot::Feet,
        "mainhand" => Slot::MainHand,
        "offhand" => Slot::OffHand,
        _ => return Err(format!("`{name}` is no slot: head, chest, legs, feet, main_hand or off_hand")),
    })
}

fn trade(c: &mut Compound, t: &Value, dv: Option<i64>) -> Result<(), String> {
    let count = mob_edit::trades(c, dv).len();
    let op = t["op"].as_str().unwrap_or("set");
    let edit = |c: &mut Compound, e: TradeEdit| mob_edit::edit_trades(c, e, dv);
    let n = if op == "add" {
        edit(c, TradeEdit::Add);
        if mob_edit::trades(c, dv).len() == count {
            return Err("a trade could not be added to this mob".into());
        }
        count
    } else {
        let n = t["trade"].as_u64().ok_or("`trade` is needed: its number from get_mob, from 0")? as usize;
        if n >= count {
            return Err(format!("this mob has {count} trades (numbered from 0)"));
        }
        n
    };
    match op {
        "delete" => edit(c, TradeEdit::Delete(n)),
        "move" => edit(c, TradeEdit::Move { n, up: t["up"].as_bool().unwrap_or(true) }),
        "add" | "set" => {
            for (which, key) in ["buy", "buy2", "sell"].into_iter().enumerate() {
                let v = &t[key];
                if v.is_null() {
                    // (`buy2: null` takes the second price off; leaving it out keeps it.)
                    if which == 1 && t.as_object().is_some_and(|o| o.contains_key(key)) {
                        edit(c, TradeEdit::Item { n, which, id: None });
                    }
                    continue;
                }
                let w = wanted(v, StackForm::of(c, dv))?;
                edit(c, TradeEdit::Item { n, which, id: Some(w.id.clone()) });
                edit(c, TradeEdit::Count { n, which, count: w.count });
                for e in &w.edits {
                    edit(c, TradeEdit::Stack { n, which, edit: e.clone() });
                }
                for (id, level) in &w.enchantments {
                    edit(c, TradeEdit::Stack { n, which, edit: StackEdit::Enchant(crate::enchant::EnchantEdit::Add(id.clone())) });
                    let at = mob_edit::trades(c, dv).get(n).and_then(|t| t.stacks[which].as_ref()).and_then(|s| crate::enchant::read(s).iter().position(|e| e.0.trim_start_matches("minecraft:") == id.trim_start_matches("minecraft:")));
                    if let Some(at) = at {
                        edit(c, TradeEdit::Stack { n, which, edit: StackEdit::Enchant(crate::enchant::EnchantEdit::Level(at, *level)) });
                    }
                }
            }
            if let Some(v) = t["max_uses"].as_i64() {
                edit(c, TradeEdit::MaxUses { n, max: v });
            }
            if let Some(v) = t["uses"].as_i64() {
                edit(c, TradeEdit::Uses { n, uses: v });
            }
        }
        _ => return Err("a trade's `op` is add, set, delete or move".into()),
    }
    Ok(())
}

/// The jobs of villagers before Java 1.14 and on consoles: (name, `Profession`, `Career`).
const OLD_JOBS: [(&str, i32, i32); 13] = [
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

fn is_old_villager(c: &Compound) -> bool {
    let id = c.get("id").and_then(Tag::as_str).unwrap_or_default().to_lowercase().replace('_', "");
    id.ends_with("villager")
}

/// Applies everything asked of `edit_mob`' to the mob's saved data.
fn change(c: &mut Compound, args: &Value, dv: Option<i64>, java: bool) -> Result<usize, String> {
    let mut done = 0;
    let apply = |c: &mut Compound, change: EntityChange, done: &mut usize| {
        tools::apply_change(c, &change, dv);
        *done += 1;
    };
    let mob = |m: MobEdit| EntityChange::Mob(m);
    if let Some(id) = args["retype"].as_str() {
        let id = id.trim().to_lowercase().replace(' ', "_");
        apply(c, EntityChange::Retype(if id.contains(':') { id } else { format!("minecraft:{id}") }), &mut done);
    }
    if let Some(y) = args["yaw"].as_f64() {
        apply(c, EntityChange::Yaw(y as f32), &mut done);
    }
    if let Some(job) = args["profession"].as_str() {
        let job = job.trim_start_matches("minecraft:");
        if !mob_edit::PROFESSIONS.iter().any(|p| p.0 == job) {
            return Err(format!("`profession` is one of {}", mob_edit::PROFESSIONS.map(|p| p.0).join(", ")));
        }
        if c.get("VillagerData").is_some() {
            apply(c, mob(MobEdit::Profession(job.to_string())), &mut done);
        } else if mctk_convert::single::bedrock_villager_job(c).is_some() {
            mctk_convert::single::set_bedrock_villager(c, job);
            done += 1;
        } else if is_old_villager(c) {
            // Before 1.14 (and on consoles): a numbered job and a numbered trade within it.
            let (_, job, career) = OLD_JOBS.iter().find(|j| j.0 == job).ok_or_else(|| format!("this game's villagers can be {}", OLD_JOBS.map(|j| j.0).join(", ")))?;
            c.insert("Profession".into(), Tag::Int(*job));
            c.insert("Career".into(), Tag::Int(*career));
            done += 1;
        } else {
            return Err("only villagers and zombie villagers have a job".into());
        }
    }
    for (key, edit) in [("invulnerable", MobEdit::Invulnerable as fn(bool) -> MobEdit), ("no_ai", MobEdit::NoAi), ("invisible", MobEdit::Invisible), ("gravity", MobEdit::Gravity), ("pick_up_loot", MobEdit::PickUp)] {
        if let Some(on) = args[key].as_bool() {
            apply(c, mob(edit(on)), &mut done);
        }
    }
    if args.as_object().is_some_and(|o| o.contains_key("loot_table")) {
        apply(c, mob(MobEdit::LootTable(args["loot_table"].as_str().map(str::to_string))), &mut done);
    }
    if let Some(color) = args["shulker_color"].as_str() {
        let n = mob_edit::COLORS.iter().position(|n| *n == color).or((color == "default").then_some(16)).ok_or_else(|| format!("`shulker_color` is default or one of {}", mob_edit::COLORS.join(", ")))?;
        apply(c, mob(MobEdit::ShulkerColor(n as i64)), &mut done);
    }

    // Armor stands and item frames. Bedrock and the newer console games keep a stand's pose as
    // a number, not as limbs.
    let bedrock = c.contains_key("identifier");
    let numbered = bedrock || c.get("Pose").is_some_and(|p| p.get("PoseIndex").is_some());
    let names = mctk_convert::single::STAND_POSE_NAMES;
    let pose_number = |c: &mut Compound, n: i64| {
        let mut pose = Compound::new();
        pose.insert("LastSignal".into(), Tag::Int(0));
        pose.insert("PoseIndex".into(), Tag::Int(n as i32));
        c.insert("Pose".into(), Tag::Compound(pose));
    };
    for (key, tag, flip) in [("small", "Small", false), ("show_arms", "ShowArms", false), ("base_plate", "NoBasePlate", true), ("fixed", "Fixed", false)] {
        if let Some(on) = args[key].as_bool() {
            if bedrock {
                return Err(format!("Bedrock keeps no `{key}` setting"));
            }
            apply(c, EntityChange::Flag(tag.to_string(), on != flip), &mut done);
        }
    }
    if let Some(name) = args["stand_pose"].as_str().filter(|_| numbered) {
        let wanted = name.to_lowercase().replace(' ', "_");
        let n = names.iter().position(|p| *p == wanted).or_else(|| wanted.parse().ok().filter(|n| *n < names.len())).ok_or_else(|| format!("in this world `stand_pose` is one of {} (or 0 to 12)", names.join(", ")))?;
        pose_number(c, n as i64);
        done += 1;
    } else if let Some(name) = args["stand_pose"].as_str() {
        let pose = tools::STAND_POSES.iter().find(|p| p.0.eq_ignore_ascii_case(name)).ok_or_else(|| format!("`stand_pose` is one of {}", tools::STAND_POSES.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")))?;
        apply(c, EntityChange::StandPose(pose.0.to_string()), &mut done);
    }
    if let Some(parts) = args["pose"].as_object() {
        let mut pose = c.get("Pose").and_then(Tag::as_compound).cloned().unwrap_or_default();
        for (part, angles) in parts {
            let part = ["Head", "Body", "LeftArm", "RightArm", "LeftLeg", "RightLeg"].into_iter().find(|p| p.eq_ignore_ascii_case(&part.replace('_', ""))).ok_or("`pose` parts are Head, Body, LeftArm, RightArm, LeftLeg, RightLeg")?;
            let a: Vec<Tag> = angles.as_array().into_iter().flatten().filter_map(Value::as_f64).map(|v| Tag::Float(v as f32)).collect();
            if a.len() != 3 {
                return Err("each part of a `pose` is [x, y, z] in degrees".into());
            }
            pose.insert(part.into(), Tag::List(List::from_tags(TagType::Float, a).map_err(|e| e.to_string())?));
        }
        if numbered {
            // Only numbered poses here: the nearest to the limbs asked for.
            let mut stand = Compound::new();
            stand.insert("Pose".into(), Tag::Compound(pose));
            let n = mctk_convert::single::nearest_stand_pose(&stand);
            pose_number(c, i64::from(n));
        } else {
            c.insert("Pose".into(), Tag::Compound(pose));
        }
        done += 1;
    }
    if args.as_object().is_some_and(|o| o.contains_key("frame_item")) {
        match &args["frame_item"] {
            Value::Null => apply(c, EntityChange::FrameItem(None), &mut done),
            v => {
                let w = wanted(v, StackForm::of(c, dv))?;
                apply(c, EntityChange::FrameItem(Some(w.id.clone())), &mut done);
                if let Some(stack) = c.get_mut("Item").and_then(Tag::as_compound_mut) {
                    finish(stack, &w, dv);
                }
            }
        }
    }
    for _ in 0..args["frame_turns"].as_u64().unwrap_or(0) % 8 {
        apply(c, EntityChange::FrameTurn, &mut done);
    }

    // What it wears and holds.
    if args["clear_equipment"].as_bool() == Some(true) {
        apply(c, EntityChange::ClearGear, &mut done);
    }
    for (name, v) in args["equipment"].as_object().into_iter().flatten() {
        let slot = slot_named(name)?;
        if v.is_null() {
            apply(c, mob(MobEdit::Equip(slot, None)), &mut done);
            continue;
        }
        if v.get("item").is_some() || v.is_string() {
            let w = wanted(v, StackForm::of(c, dv))?;
            apply(c, mob(MobEdit::Equip(slot, Some((w.id.clone(), w.count)))), &mut done);
            if let Some(stack) = mob_edit::slot_stack_mut(c, slot, dv) {
                finish(stack, &w, dv);
            }
        }
        if let Some(chance) = v["drop_chance"].as_f64() {
            apply(c, mob(MobEdit::DropChance(slot, chance)), &mut done);
        }
    }

    // Status effects.
    let have = |c: &Compound| crate::effects::read(c, Holder::Mob);
    let index = |c: &Compound, id: &str| have(c).iter().position(|e| e.id.trim_start_matches("minecraft:") == id);
    if args["clear_effects"].as_bool() == Some(true) {
        while !have(c).is_empty() {
            let before = have(c).len();
            apply(c, mob(MobEdit::Effect(EffectEdit::Remove(0))), &mut done);
            if have(c).len() == before {
                break;
            }
        }
    }
    for id in args["remove_effects"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if let Some(n) = index(c, id.trim_start_matches("minecraft:")) {
            apply(c, mob(MobEdit::Effect(EffectEdit::Remove(n))), &mut done);
        }
    }
    for (id, amplifier, ticks) in effect_list(&args["effects"])? {
        let choices = crate::effects::choices(c, Holder::Mob, dv);
        if !choices.contains(&id.as_str()) {
            return Err(format!("`{id}` is no effect in this world: {}", choices.join(", ")));
        }
        let n = match index(c, &id) {
            Some(n) => n,
            None => {
                apply(c, mob(MobEdit::Effect(EffectEdit::Add(id.clone()))), &mut done);
                index(c, &id).ok_or("the effect could not be added to this mob")?
            }
        };
        apply(c, mob(MobEdit::Effect(EffectEdit::Amplifier(n, amplifier))), &mut done);
        apply(c, mob(MobEdit::Effect(EffectEdit::Duration(n, ticks))), &mut done);
    }

    // Trades.
    for t in args["trades"].as_array().into_iter().flatten() {
        let id = c.get("identifier").or_else(|| c.get("id")).and_then(Tag::as_str).unwrap_or_default().to_lowercase();
        // (Bedrock's villagers are `villager_v2`.)
        let id = id.trim_end_matches("_v2");
        if !mob_edit::trades_with(id) && mob_edit::trades(c, dv).is_empty() {
            return Err("only villagers and wandering traders have trades".into());
        }
        trade(c, t, dv)?;
        done += 1;
    }

    // (In other editions the rider is spawned and mounted afterwards, by `edit_mob`.)
    if let Some(id) = args["add_rider"].as_str().filter(|_| java) {
        let id = id.trim().to_lowercase().replace(' ', "_");
        apply(c, EntityChange::AddRider(id), &mut done);
    }
    Ok(done)
}

pub fn edit_mob(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let at = position(&args["pos"], "pos")?;
    let path = seats(args);
    let (mut root, dv) = standing(ws, &dim, at)?;
    let java = ws.edition == UiEdition::Java;
    let done = {
        let target = tools::rider_at(&mut root, &path).ok_or("there is no rider in that seat")?;
        change(target, args, dv, java)?
    };
    // A rider asked for outside Java: spawned over the mob, then put on it.
    let rider = args["add_rider"].as_str().filter(|_| !java);
    if done == 0 && rider.is_none() {
        return Err("nothing to change".into());
    }
    if done > 0 {
        let mut ok = false;
        scoped(ws, &dim, None, |ws| {
            ws.edit_step("AI change mob", &[chunk_of(at)], false, |ed| {
                ok = tools::edit_entity_at(ed, at, &|e| *e = root.clone());
                String::new()
            })
        })?;
        if !ok {
            return Err("it could not be changed there".into());
        }
    }
    if let Some(id) = rider {
        let over = [at[0], at[1] + 2.0, at[2]];
        super::tools::spawn_entity(ws, &json!({"dimension": dim, "entity": id, "pos": over}))?;
        super::riders::ride(ws, &json!({"dimension": dim, "pos": at, "action": "mount", "rider_pos": over}))?;
    }
    let mut out = get_mob(ws, args)?;
    out["unsaved"] = json!(UNSAVED);
    Ok(out)
}

fn stack_json(s: &Option<Compound>, item: &Option<(String, i64)>) -> Value {
    let Some((id, count)) = item else { return Value::Null };
    let mut v = json!({"item": id, "count": count});
    if let Some(s) = s {
        let e = crate::enchant::read(s);
        if !e.is_empty() {
            v["enchantments"] = e.into_iter().map(|(id, l)| (id, json!(l))).collect::<serde_json::Map<_, _>>().into();
        }
    }
    v
}

fn summary(c: &Compound, dv: Option<i64>) -> Value {
    let id = c.get("identifier").or_else(|| c.get("id")).and_then(Tag::as_str).unwrap_or("?");
    let mut v = json!({"type": id});
    if let Some(n) = c.get("CustomName") {
        v["name"] = Value::from(n.to_string());
    }
    let job = mob_edit::profession(c).or_else(|| mctk_convert::single::bedrock_villager_job(c).map(str::to_string)).or_else(|| {
        let number = |k: &str| c.get(k).and_then(Tag::as_i64);
        let (job, career) = (number("Profession").filter(|_| is_old_villager(c))?, number("Career").unwrap_or(1));
        let known = OLD_JOBS.iter().find(|j| i64::from(j.1) == job && i64::from(j.2) == career.max(1));
        known.or_else(|| OLD_JOBS.iter().find(|j| i64::from(j.1) == job)).map(|j| j.0.to_string())
    });
    if let Some(job) = job {
        v["profession"] = Value::from(job);
    }
    let gear: serde_json::Map<String, Value> = mob_edit::equipment(c, dv).into_iter().filter_map(|(slot, item)| item.map(|(id, n)| (format!("{slot:?}"), json!({"item": id, "count": n})))).collect();
    if !gear.is_empty() {
        v["equipment"] = gear.into();
    }
    let effects: Vec<Value> = crate::effects::read(c, Holder::Mob).into_iter().map(|e| json!({"id": e.id, "level": e.amplifier + 1, "seconds": if e.duration < 0 { -1 } else { e.duration / 20 }})).collect();
    if !effects.is_empty() {
        v["effects"] = effects.into();
    }
    let trades: Vec<Value> = mob_edit::trades(c, dv)
        .into_iter()
        .enumerate()
        .map(|(n, t)| json!({"trade": n, "buy": stack_json(&t.stacks[0], &t.items[0]), "buy2": stack_json(&t.stacks[1], &t.items[1]), "sell": stack_json(&t.stacks[2], &t.items[2]), "uses": t.uses, "max_uses": t.max_uses}))
        .collect();
    if !trades.is_empty() {
        v["trades"] = trades.into();
    }
    for key in ["Pose", "Item", "ItemRotation", "Small", "ShowArms", "NoBasePlate", "Invisible", "Invulnerable", "NoAI", "NoGravity"] {
        if let Some(t) = c.get(key) {
            v[key] = Value::from(t.to_string());
        }
    }
    let riders: Vec<Value> = c
        .get("Passengers")
        .and_then(Tag::as_list)
        .map(|l| l.iter().filter_map(Tag::as_compound).enumerate().map(|(seat, r)| {
            let mut v = summary(r, dv);
            v["seat"] = json!(seat);
            v
        }).collect())
        .unwrap_or_default();
    if !riders.is_empty() {
        v["riders"] = riders.into();
    }
    v
}

pub fn get_mob(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let at = position(&args["pos"], "pos")?;
    let (mut root, dv) = standing(ws, &dim, at)?;
    let target = tools::rider_at(&mut root, &seats(args)).ok_or("there is no rider in that seat")?;
    let mut v = summary(target, dv);
    v["pos"] = json!(at);
    // Riders kept apart (Bedrock) or holding their mount (older consoles).
    let linked: Vec<Value> = read(ws, &dim, |ed| super::riders::linked_riders(ed, target, at))?
        .iter()
        .map(|r| {
            let mut v = summary(r, dv);
            v["pos"] = json!(tools::entity_pos(r));
            v
        })
        .collect();
    if !linked.is_empty() {
        v["riders"] = linked.into();
    }
    if let Some(under) = target.get("Riding").and_then(Tag::as_compound) {
        v["riding"] = summary(under, dv);
    }
    Ok(v)
}

/// The settings of a spawner, a locked container, a beacon, an end gateway, or (Bedrock) an
/// item frame.
pub fn edit_block(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let p = point(&args["pos"], "pos")?;
    let mut edits = Vec::new();
    if let Some(v) = args["spawner_mob"].as_str() {
        let v = v.trim().to_lowercase().replace(' ', "_");
        edits.push(MobEdit::SpawnerMob(if v.contains(':') { v } else { format!("minecraft:{v}") }));
    }
    if let Some(v) = args["lock"].as_str() {
        edits.push(MobEdit::Lock(v.to_string()));
    }
    for (key, secondary) in [("beacon_primary", false), ("beacon_secondary", true)] {
        if args.as_object().is_some_and(|o| o.contains_key(key)) {
            edits.push(MobEdit::BeaconPower { secondary, effect: args[key].as_str().map(|e| e.trim_start_matches("minecraft:").to_string()) });
        }
    }
    if !args["gateway_exit"].is_null() {
        edits.push(MobEdit::GatewayExit(point(&args["gateway_exit"], "gateway_exit")?.map(i64::from)));
    }
    if let Some(v) = args["gateway_exact"].as_bool() {
        edits.push(MobEdit::GatewayExact(v));
    }
    let frame = args.as_object().is_some_and(|o| o.contains_key("frame_item") || o.contains_key("frame_turns"));
    if edits.is_empty() && !frame {
        return Err("nothing to change".into());
    }
    if frame && ws.edition != UiEdition::Bedrock {
        return Err("item frames are entities here: use edit_mob (frame_item, frame_turns)".into());
    }
    let item = match &args["frame_item"] {
        Value::Null => None,
        v => Some(wanted(v, StackForm::Bedrock)?),
    };
    let chunk = (p[0].div_euclid(16), p[2].div_euclid(16));
    let mut out: Result<(), String> = Err("that chunk has not been generated in this world".into());
    scoped(ws, &dim, None, |ws| {
        ws.edit_step("AI change block", &[chunk], false, |ed| {
            out = (|| {
                for e in &edits {
                    if !tools::change_block_entity(ed, p, e) {
                        return Err("that block has nothing to change (no block entity of that kind)".to_string());
                    }
                }
                if frame {
                    bedrock_frame(ed, p, args, item.as_ref())?;
                }
                Ok(())
            })();
            String::new()
        })
    })?;
    out?;
    Ok(json!({"changed": true, "pos": p, "unsaved": UNSAVED}))
}

/// The item in a Bedrock frame block, which its block entity holds.
fn bedrock_frame(ed: &mut Editor, p: [i32; 3], args: &Value, item: Option<&Wanted>) -> Result<(), String> {
    if !matches!(ed.base, Base::Bedrock { .. }) {
        return Err("not a Bedrock world".into());
    }
    let mut c = ChunkEdit::load(ed, p[0].div_euclid(16), p[2].div_euclid(16)).ok_or("that chunk has not been generated in this world")?;
    let mut be = c
        .block_entities_in(ed, p, p)
        .into_iter()
        .find(|b| b.get("id").and_then(Tag::as_str).is_some_and(|i| i.ends_with("ItemFrame")))
        .ok_or("there is no item frame there")?;
    if args.as_object().is_some_and(|o| o.contains_key("frame_item")) {
        be.shift_remove("Item");
        if let Some(w) = item {
            let mut java = Compound::new();
            java.insert("id".into(), Tag::String(w.id.clone()));
            java.insert("count".into(), Tag::Int(1));
            finish(&mut java, w, Some(i64::from(i32::MAX)));
            let mut entity = Compound::new();
            entity.insert("id".into(), Tag::String("minecraft:item_frame".into()));
            entity.insert("Item".into(), Tag::Compound(java));
            let (.., made) = mctk_convert::single::item_frame_for_bedrock(&entity)?;
            be.insert("Item".into(), made.get("Item").cloned().ok_or("Bedrock has no such item")?);
        }
    }
    if let Some(turns) = args["frame_turns"].as_i64() {
        let now = be.get("ItemRotation").and_then(Tag::as_f64).unwrap_or(0.0) as f32;
        be.insert("ItemRotation".into(), Tag::Float((now + 45.0 * turns.rem_euclid(8) as f32) % 360.0));
    }
    c.replace_block_entity(be);
    c.store(ed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_that_a_world_does_not_have_is_refused() {
        let forms = [StackForm::Components, StackForm::Counted, StackForm::Bedrock, StackForm::Named(Some(1343)), StackForm::Named(None), StackForm::Numeric];
        assert_eq!(forms.map(|f| wanted(&json!("netherite_ingot"), f).is_ok()), [true, true, true, false, false, false]);
        assert!(forms.iter().all(|f| wanted(&json!({"item": "diamond_sword", "count": 1}), *f).is_ok()));
    }
}
