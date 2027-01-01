//! One entity or block entity, written in Java's current form, in another edition's form: what
//! the editing tools need to put something new in a world of any kind. (Bedrock's as the newest version has it, also
//! while a conversion to an older one runs.)

use std::collections::HashSet;
use std::sync::OnceLock;

use mctk_java::BlockState;
use mctk_nbt::{Compound, Tag};

use crate::java_entities::{Form, block_entity_convert, entity_convert};
use crate::java_items::Notes;

fn registry(version: &str) -> Result<mctk_registry::Registry, String> {
    mctk_registry::builtin::java(version).ok_or_else(|| format!("no registry for Java {version}"))
}

/// The newest Java form as the classic one (1.20.1) the older versions and the console games
/// converters start from.
fn classic() -> Result<mctk_registry::Registry, String> {
    registry("1.20.1")
}

fn why(what: &str, notes: impl IntoIterator<Item = String>) -> String {
    let notes: Vec<String> = notes.into_iter().collect();
    if notes.is_empty() { format!("this edition has no {what}") } else { notes.join("; ") }
}

/// A block entity (`id`, `x`, `y`, `z` and its data) in the form Java 1.20.4 and older read.
pub fn block_entity_classic(java: &Compound) -> Result<Compound, String> {
    let mut be = java.clone();
    let mut notes = Notes::default();
    if !block_entity_convert(&mut be, Form::Classic, &classic()?, &mut notes) {
        return Err(why("such block entity", notes.0.into_keys()));
    }
    crate::java_items::as_read_by(&mut be, 3465, &mut notes);
    Ok(be)
}

/// An entity (`id`, `Pos` and its data) in the form Java 1.20.4 and older read.
pub fn entity_classic(java: &Compound) -> Result<Compound, String> {
    let mut e = java.clone();
    let mut notes = Notes::default();
    if !entity_convert(&mut e, Form::Classic, &classic()?, &mut notes) {
        return Err(why("such entity", notes.0.into_keys()));
    }
    crate::java_items::as_read_by(&mut e, 3465, &mut notes);
    Ok(e)
}

/// A block entity in Bedrock's form; `block` is the block it sits in.
pub fn block_entity_for_bedrock(java: &Compound, block: &BlockState) -> Result<Compound, String> {
    let mut report = crate::EditionReport::default();
    mctk_mapping::in_newest(|| crate::block_entity::java_to_bedrock(java, (0, 0), Some(block), &mut report))
        .ok_or_else(|| why("such block entity", report.skipped.keys().cloned()))
}

/// An entity as a Bedrock actor, with `number` (its own in the world) for its `UniqueID`.
pub fn entity_for_bedrock(java: &Compound, number: u32) -> Result<Compound, String> {
    let mut report = crate::EditionReport::default();
    let mut ids = crate::entity::ActorIds::from_number(number);
    mctk_mapping::in_newest(|| crate::entity::entity_to_actor(java, (0, 0), &mut ids, &mut report))
        .map(|a| a.nbt)
        .ok_or_else(|| why("such entity", report.skipped.keys().cloned()))
}

/// An item frame (a Java entity) as Bedrock keeps it: its block's name and states, and the
/// block entity that holds the item.
pub fn item_frame_for_bedrock(java: &Compound) -> Result<(&'static str, Compound, Compound), String> {
    let frame = crate::frames::Frame::from_java(java).ok_or("not an item frame")?;
    let (name, states) = frame.bedrock_block();
    let mut notes = crate::item_codec::Notes::default();
    let be = frame.block_entity(&mut notes);
    if frame.item.is_some() && !be.contains_key("Item") {
        return Err("Bedrock has no such item".into());
    }
    Ok((name, states, be))
}

/// What today's Java calls the item of a stack that has a damage beside its text id, as Java 1.8 to 1.12 and the newer console games
/// save it. `None` for one that is no item.
pub fn item_of_old_stack(stack: &Compound) -> Option<String> {
    let id = stack.get("id")?.as_str()?;
    let damage = stack.get("Damage").and_then(Tag::as_i64).unwrap_or(0);
    let tag = |key: &str| stack.get("tag").and_then(|t| t.get(key));
    // (An egg can say beside it which mob it is for, and a potion is what its damage says where nothing else does.)
    let mob = tag("EntityTag").and_then(Tag::as_compound).and_then(crate::legacy::mob_of_then);
    match id {
        "minecraft:spawn_egg" if mob.is_some() => mob.map(|m| format!("{m}_spawn_egg")),
        "minecraft:potion" | "373" if damage > 0 && tag("Potion").is_none() => Some(crate::legacy_up::potion(damage).0.to_string()),
        _ => crate::legacy_up::item_of_text(id, damage as i16).map(|(name, _)| name),
    }
}

/// One of an item as Java 1.9 to 1.12 (`version`: the world's `DataVersion`) or, without one, the newer console games save it: a text id
/// with a `Damage` beside it, and a `tag` where that says which one it is (an egg's mob). `None` for an item they do not have.
pub fn old_stack_of(java: &str, version: Option<i64>) -> Option<Compound> {
    let mut stack = Compound::from([("id".to_string(), Tag::String(java.into())), ("Count".to_string(), Tag::Byte(1))]);
    let mut notes = Notes::default();
    match version {
        Some(v) => crate::java_numeric::item(&mut stack, crate::java_numeric::era(v as i32).max(9), &mut notes).then_some(stack),
        None => crate::console_out::in_dialect(true, || crate::console_out::item_to_legacy(&stack, &mut notes)),
    }
}

/// The items [`old_stack_of`] has. (Kept: a list to choose from asks for it in every frame.)
pub fn old_items(version: Option<i64>) -> &'static HashSet<&'static str> {
    static ITEMS: [OnceLock<HashSet<&'static str>>; 5] = [const { OnceLock::new() }; 5];
    let at = version.map_or(0, |v| usize::from(crate::java_numeric::era(v as i32).max(9)) - 8);
    ITEMS[at].get_or_init(|| mctk_mapping::newest_java().iter().flat_map(|r| &r.items).map(String::as_str).filter(|i| old_stack_of(i, version).is_some()).collect())
}

/// The numbered armor stand poses Bedrock and the current console games have, in order.
pub const STAND_POSE_NAMES: [&str; 13] = ["default", "none", "solemn", "athena", "brandish", "honor", "entertain", "salute", "riposte", "zombie", "cancan_a", "cancan_b", "hero"];

/// The numbered pose closest to the limbs of `stand`'s Java `Pose`.
pub fn nearest_stand_pose(stand: &Compound) -> i32 {
    crate::console_out::stand_pose(stand)
}

/// A block entity in the console games' form; `current` for the newer console games (text ids).
pub fn block_entity_for_console(java: &Compound, current: bool) -> Result<Compound, String> {
    let be = block_entity_classic(java)?;
    crate::console_out::in_dialect(current, || {
        let mut notes = Notes::default();
        crate::console_out::block_entity_to_legacy(&be, &mut notes).ok_or_else(|| why("such block entity", notes.0.into_keys()))
    })
}

/// An entity in the console games' form; `current` for the newer console games (text ids).
pub fn entity_for_console(java: &Compound, current: bool) -> Result<Compound, String> {
    let e = entity_classic(java)?;
    crate::console_out::in_dialect(current, || {
        let mut notes = Notes::default();
        let mut out = crate::console_out::entity_to_legacy(&e, &mut notes).ok_or_else(|| why("such entity", notes.0.into_keys()))?;
        if !out.contains_key("Pos") {
            if let Some(p) = e.get("Pos") {
                out.insert("Pos".into(), p.clone());
            }
        }
        Ok::<_, String>(out)
    })
}

/// Gives a Bedrock villager actor a job (a Java name; `none` for none).
pub fn set_bedrock_villager(actor: &mut Compound, job: &str) {
    crate::entity_detail::set_bedrock_villager(actor, job);
}

/// A Bedrock villager's job; `None` for anything that keeps none.
pub fn bedrock_villager_job(actor: &Compound) -> Option<&'static str> {
    crate::entity_detail::bedrock_villager_job(actor)
}

/// A lingering potion cloud as a Bedrock actor with nothing of its own yet: `java` gives its
/// `Pos`, `number` its `UniqueID`.
pub fn bedrock_cloud(java: &Compound, number: u32) -> Result<Compound, String> {
    crate::entity::bare_actor(java, "minecraft:area_effect_cloud", number).ok_or_else(|| "a cloud could not be made".into())
}

/// Java's `active_effects` as Bedrock's `mobEffects`, and back.
pub fn effects_for_bedrock(java: &Compound, actor: &mut Compound) {
    actor.shift_remove("mobEffects");
    crate::entity_detail::effects_to_bedrock(java, actor, &mut crate::EditionReport::default());
}

pub fn effects_from_bedrock(actor: &Compound, java: &mut Compound) {
    crate::entity_detail::effects_to_java(actor, java, &mut crate::EditionReport::default());
}
