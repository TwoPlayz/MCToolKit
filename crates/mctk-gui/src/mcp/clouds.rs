//! Lingering potion clouds in every edition. Java's come from the app's own `cloud`; the console
//! games keep the older Java tags; Bedrock keeps its own (`mobEffects`, `ParticleColor`...).

use mctk_nbt::{Compound, Tag};
use serde_json::{Value, json};

use super::riders::standing_at;
use super::tools::{current_console, dimension, number, position, scoped};
use crate::cloud::{Cloud, CloudEffect};
use crate::edit::blocks::ChunkEdit;
use crate::edit::chunks::{Base, Editor};
use crate::edit::tools;
use crate::workspace::Workspace;

/// The data version whose cloud tags (numbered effects) the console games read.
const CONSOLE_FORM: i64 = 1343;

fn kind_of(e: &Compound) -> &str {
    e.get("identifier").or_else(|| e.get("id")).and_then(Tag::as_str).unwrap_or("")
}

pub fn is_cloud(e: &Compound) -> bool {
    matches!(kind_of(e), "minecraft:area_effect_cloud" | "AreaEffectCloud")
}

/// The settings of a cloud as saved, whatever the edition.
fn settings(e: &Compound) -> Option<Cloud> {
    if !is_cloud(e) {
        return None;
    }
    let mut java = e.clone();
    java.insert("id".into(), Tag::String("minecraft:area_effect_cloud".into()));
    if e.contains_key("identifier") {
        let mut effects = Compound::new();
        mctk_convert::single::effects_from_bedrock(e, &mut effects);
        if let Some(list) = effects.shift_remove("active_effects") {
            java.insert("Effects".into(), list);
        }
        if let Some(c) = e.get("ParticleColor") {
            java.insert("Color".into(), c.clone());
        }
    }
    Cloud::from_entity(&Tag::Compound(java))
}

/// What the arguments ask, put over `cloud`.
fn asked(cloud: &mut Cloud, args: &Value) -> Result<(), String> {
    if let Some(v) = args["radius"].as_f64() {
        cloud.radius = v.clamp(0.1, 64.0) as f32;
    }
    if let Some(v) = args["seconds"].as_i64() {
        cloud.lasts = v.max(1);
        cloud.forever = false;
    }
    if let Some(v) = args["forever"].as_bool() {
        cloud.forever = v;
    }
    if args["effects"].is_array() {
        let names = crate::effects::cloud_effect_names();
        cloud.effects = super::mobs::effect_list(&args["effects"])?
            .into_iter()
            .map(|(id, amplifier, ticks)| {
                if !names.contains(&id.as_str()) {
                    return Err(format!("`{id}` is no effect: {}", names.join(", ")));
                }
                let mut e = CloudEffect::new(&id);
                e.level = amplifier + 1;
                e.forever = ticks < 0;
                if ticks >= 0 {
                    e.seconds = ticks / 20;
                }
                Ok(e)
            })
            .collect::<Result<_, _>>()?;
    }
    if let Some(v) = args["color"].as_str() {
        let n = u32::from_str_radix(v.trim_start_matches('#'), 16).map_err(|_| "`color` is like #ff0000".to_string())?;
        cloud.color = Some([(n >> 16) as u8, (n >> 8) as u8, n as u8]);
    }
    if let Some(v) = args["particles"].as_bool() {
        cloud.particles = v;
    }
    if let Some(v) = args["shrinks"].as_bool() {
        cloud.shrinks = v;
    }
    Ok(())
}

fn bedrock(cloud: &Cloud, at: [f64; 3], old: Option<&Compound>) -> Result<Compound, String> {
    if !cloud.particles {
        return Err("Bedrock keeps no setting to hide a cloud's particles".into());
    }
    let java = cloud.entity(at, CONSOLE_FORM);
    let mut c = match old {
        Some(c) => c.clone(),
        None => mctk_convert::single::bedrock_cloud(&java, number())?,
    };
    let ticks = if cloud.forever { i32::MAX } else { (cloud.lasts.max(1) * 20) as i32 };
    let effects: Vec<Tag> = cloud
        .effects
        .iter()
        .map(|e| {
            Tag::Compound(Compound::from([
                ("id".to_string(), Tag::String(format!("minecraft:{}", e.id))),
                ("amplifier".to_string(), Tag::Byte((e.level - 1).clamp(0, 127) as i8)),
                ("duration".to_string(), Tag::Int(if e.forever { -1 } else { (e.seconds.max(1) * 20) as i32 })),
            ]))
        })
        .collect();
    let mut from = Compound::new();
    if let Ok(list) = mctk_nbt::List::from_tags(mctk_nbt::TagType::Compound, effects) {
        from.insert("active_effects".into(), Tag::List(list));
    }
    mctk_convert::single::effects_for_bedrock(&from, &mut c);
    for (k, v) in [("Duration", ticks), ("DurationOnUse", 0), ("ReapplicationDelay", 20), ("ParticleId", 0)] {
        c.insert(k.into(), Tag::Int(v));
    }
    let radius = cloud.radius.max(0.1);
    for (k, v) in [
        ("InitialRadius", radius),
        ("Radius", radius),
        ("RadiusOnUse", if cloud.shrinks { -0.5 } else { 0.0 }),
        ("RadiusPerTick", if cloud.shrinks && !cloud.forever { -radius / ticks as f32 } else { 0.0 }),
        ("RadiusChangeOnPickup", 0.0),
    ] {
        c.insert(k.into(), Tag::Float(v));
    }
    let [r, g, b] = cloud.color();
    c.insert("ParticleColor".into(), Tag::Int(i32::from_be_bytes([0xff, r, g, b])));
    Ok(c)
}

fn console(cloud: &Cloud, at: [f64; 3], current: bool, old: Option<&Compound>) -> Compound {
    let mut c = cloud.entity(at, CONSOLE_FORM);
    c.insert("id".into(), Tag::String(if current { "minecraft:area_effect_cloud" } else { "AreaEffectCloud" }.into()));
    c.insert("Dimension".into(), Tag::Int(0));
    c.insert("Potion".into(), Tag::String("minecraft:empty".into()));
    if let Some(Tag::IntArray(u)) = c.shift_remove("UUID")
        && u.len() == 4
    {
        let most = ((u[0] as i64) << 32) | i64::from(u[1] as u32);
        let least = ((u[2] as i64) << 32) | i64::from(u[3] as u32);
        if current {
            c.insert("UUID".into(), Tag::String(format!("{:016x}{:016x}", most as u64, least as u64)));
        } else {
            c.insert("UUIDMost".into(), Tag::Long(most));
            c.insert("UUIDLeast".into(), Tag::Long(least));
        }
    }
    for keep in ["UUID", "UUIDMost", "UUIDLeast", "Age"] {
        if let Some(v) = old.and_then(|o| o.get(keep)) {
            c.insert(keep.into(), v.clone());
        }
    }
    c
}

fn write(ed: &mut Editor, at: [f64; 3], args: &Value, update: bool) -> Result<(), String> {
    let chunk = [(at[0].floor() as i32).div_euclid(16), (at[2].floor() as i32).div_euclid(16)];
    if ChunkEdit::load(ed, chunk[0], chunk[1]).is_none() {
        return Err("that chunk has not been generated in this world".into());
    }
    let old = if update { Some(standing_at(ed, at).filter(is_cloud).ok_or("no potion cloud stands at that pos")?) } else { None };
    let mut cloud = old.as_ref().and_then(settings).unwrap_or_default();
    asked(&mut cloud, args)?;
    if matches!(ed.base, Base::Java { .. }) {
        let done = if update { tools::update_cloud(ed, at, &cloud) } else { tools::place_cloud(ed, &cloud, at) };
        return if done { Ok(()) } else { Err("it could not be placed there".into()) };
    }
    finish(ed, &cloud, at, chunk, update, old)
}

/// Puts `cloud` into a Bedrock or console world at `at` (or, with `update`, in place of the one standing
/// there), in the edition's own tags. The editor's potion cloud tool comes here too.
pub(crate) fn put(ed: &mut Editor, cloud: &Cloud, at: [f64; 3], update: bool) -> Result<(), String> {
    let chunk = [(at[0].floor() as i32).div_euclid(16), (at[2].floor() as i32).div_euclid(16)];
    if ChunkEdit::load(ed, chunk[0], chunk[1]).is_none() {
        return Err("that chunk has not been generated in this world".into());
    }
    let old = if update { Some(standing_at(ed, at).filter(is_cloud).ok_or("no potion cloud stands at that pos")?) } else { None };
    // (Bedrock keeps no setting to hide the particles, so its clouds always show them.)
    let mut cloud = cloud.clone();
    if matches!(ed.base, Base::Bedrock { .. }) {
        cloud.particles = true;
    }
    finish(ed, &cloud, at, chunk, update, old)
}

fn finish(ed: &mut Editor, cloud: &Cloud, at: [f64; 3], chunk: [i32; 2], update: bool, old: Option<Compound>) -> Result<(), String> {
    let cloud = cloud.clone();
    let made = match ed.base {
        Base::Java { .. } => return Err("a Java cloud is made by the editor".into()),
        Base::Bedrock { .. } => bedrock(&cloud, at, old.as_ref())?,
        Base::Console { .. } => console(&cloud, at, current_console(ed, chunk), old.as_ref()),
    };
    if update && !tools::delete_entity_at(ed, at) {
        return Err("it could not be changed".into());
    }
    if tools::add_entities(ed, vec![made]) == 0 {
        return Err("it could not be put in that chunk".into());
    }
    Ok(())
}

/// Places a lingering potion cloud, or changes the one at `pos`.
pub fn potion_cloud(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let at = position(&args["pos"], "pos")?;
    let update = args["update"].as_bool() == Some(true);
    let chunk = ((at[0].floor() as i32).div_euclid(16), (at[2].floor() as i32).div_euclid(16));
    let mut out = Ok(());
    scoped(ws, &dim, None, |ws| {
        ws.edit_step("AI potion cloud", &[chunk], false, |ed| {
            out = write(ed, at, args, update);
            String::new()
        })
    })?;
    out?;
    Ok(json!({"cloud": if update { "changed" } else { "placed" }, "pos": at, "unsaved": "call save_world to write it"}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bedrock_and_console_clouds_read_back_as_written() {
        let mut speed = CloudEffect::new("speed");
        speed.level = 2;
        let cloud = Cloud { radius: 5.0, lasts: 60, forever: false, effects: vec![speed], color: Some([255, 0, 0]), particles: true, shrinks: true };
        let at = [1.5, 70.0, 2.5];
        for made in [bedrock(&cloud, at, None).unwrap(), console(&cloud, at, true, None), console(&cloud, at, false, None)] {
            assert!(is_cloud(&made));
            assert_eq!(settings(&made), Some(cloud.clone()), "{}", kind_of(&made));
        }
    }
}
