//! Player data between Java versions: each player's NBT file, advancements and statistics, and the
//! host player of a single-player world.
//!
//! Layouts:
//! * classic (1.20.x): `playerdata/<uuid>.dat`, `advancements/<uuid>.json`, `stats/<uuid>.json`,
//!   and the host player is also embedded in `level.dat` (`Data.Player`).
//! * modern (26.x): `players/data/<uuid>.dat`, `players/advancements/<uuid>.json`,
//!   `players/stats/<uuid>.json`; `level.dat` only names the host (`singleplayer_uuid`).
//!
//! Going up, a player file is moved as it is, keeping its `DataVersion`: the game upgrades it with
//! its own data fixer when the player joins, which no converter can do better. Going down there is
//! no such help, so the file is converted here: items (in `Inventory` and `EnderItems`), armor and
//! the offhand (`equipment` in modern, inventory slots 100 – 103 and -106 in classic), the spawn
//! point (`respawn` against `SpawnX/Y/Z`...), attributes, effects and the rest of what mobs share.

use std::path::Path;

use mctk_nbt::{Compound, Flavor, List, NamedTag, Tag, TagType};
use mctk_registry::Registry;

use crate::Error;
use crate::java_entities::{FIRST_UUID_INTS, Form, before_1_16, convert_stack_list, entity_convert, entity_fields};
use crate::java_items::{Notes, item_down, s};

/// One player and the files that belong to the same UUID.
#[derive(Debug, Clone)]
pub struct PlayerFile {
    /// Dashed UUID, the file name.
    pub uuid: String,
    pub nbt: Compound,
    pub advancements: Option<Vec<u8>>,
    pub stats: Option<Vec<u8>>,
}

/// `[I;a,b,c,d]` as the dashed UUID text used in file names.
pub fn uuid_text(u: [i32; 4]) -> String {
    let (a, b, c, d) = (u[0] as u32, u[1] as u32, u[2] as u32, u[3] as u32);
    format!("{a:08x}-{:04x}-{:04x}-{:04x}-{:04x}{d:08x}", b >> 16, b & 0xffff, c >> 16, c & 0xffff)
}

fn read_gz(path: &Path) -> Result<Compound, Error> {
    let (_, root) = mctk_nbt::read_file(path, Flavor::Java)?;
    root.tag.as_compound().cloned().ok_or_else(|| Error::Invalid(format!("{} is not a compound", path.display())))
}

fn write_gz(path: &Path, c: &Compound) -> Result<(), Error> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let raw = mctk_nbt::to_bytes(&NamedTag { name: String::new(), tag: Tag::Compound(c.clone()) }, Flavor::Java)?;
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(&raw)?;
    std::fs::write(path, e.finish()?)?;
    Ok(())
}

/// Reads every player of a world folder in either layout. `host` is the single-player host
/// (from `level.dat`), whose embedded copy (classic) is used when it has no file of its own. That copy is of the version of the
/// `level.dat` (`level_dv`). A file says its own; one that says none is from before 1.9, and the game brings it up from the beginning.
/// A damaged file is left out, with a note: the others are not to go with it.
pub fn read_players(world: &Path, modern: bool, host: Option<(&[i32; 4], &Compound)>, level_dv: Option<i32>, notes: &mut Notes) -> Result<Vec<PlayerFile>, Error> {
    let (data, adv, stats) = if modern {
        (world.join("players/data"), world.join("players/advancements"), world.join("players/stats"))
    } else {
        (world.join("playerdata"), world.join("advancements"), world.join("stats"))
    };
    let mut out: Vec<PlayerFile> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&data) {
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("dat") {
                continue;
            }
            let Some(uuid) = path.file_stem().and_then(|n| n.to_str()).map(str::to_string) else { continue };
            let Ok(nbt) = read_gz(&path) else {
                notes.add(format!("the player file {uuid}.dat could not be read and is left out"));
                continue;
            };
            out.push(PlayerFile {
                advancements: std::fs::read(adv.join(format!("{uuid}.json"))).ok(),
                stats: std::fs::read(stats.join(format!("{uuid}.json"))).ok(),
                uuid,
                nbt,
            });
        }
    }
    // The classic host lives in level.dat; it counts when no file was written for it.
    if let Some((uuid, player)) = host {
        let text = uuid_text(*uuid);
        if !out.iter().any(|p| p.uuid == text) {
            let mut nbt = player.clone();
            if let Some(version) = level_dv {
                nbt.entry("DataVersion".into()).or_insert(Tag::Int(version));
            }
            out.push(PlayerFile {
                advancements: std::fs::read(adv.join(format!("{text}.json"))).ok(),
                stats: std::fs::read(stats.join(format!("{text}.json"))).ok(),
                uuid: text,
                nbt,
            });
        }
    }
    out.sort_by(|a, b| a.uuid.cmp(&b.uuid));
    Ok(out)
}

/// What a player rides is written inside them.
fn mount(p: &mut Compound) -> Option<&mut Compound> {
    p.get_mut("RootVehicle")?.as_compound_mut()?.get_mut("Entity")?.as_compound_mut()
}

/// Moves a player up with a world that was (see `depth`): where they are, what they ride and where they wake up, each if it is in one of the dimensions
/// that were moved.
pub(crate) fn raise_player(p: &mut Compound, raised: &[&str]) {
    let by = crate::depth::RAISE;
    let up = |t: Option<&Tag>| {
        let name = t.and_then(Tag::as_str).unwrap_or_else(|| crate::legacy_up::dimension_name(t.and_then(Tag::as_i64).unwrap_or(0)));
        raised.contains(&name)
    };
    if up(p.get("Dimension")) {
        crate::depth::raise(p, by);
        if let Some(mount) = mount(p) {
            crate::depth::raise(mount, by);
        }
    }
    if up(p.get("SpawnDimension"))
        && let Some(Tag::Int(y)) = p.get_mut("SpawnY")
    {
        *y += by;
    }
    if let Some(Tag::Compound(r)) = p.get_mut("respawn")
        && up(r.get("dimension"))
        && let Some(Tag::IntArray(pos)) = r.get_mut("pos")
        && pos.len() == 3
    {
        pos[1] += by;
    }
}

/// What a player has in common with the mobs, their ender chest, and the mobs they have with them, in the form `to`.
fn shared_fields(p: &mut Compound, to: Form, target: &Registry, notes: &mut Notes) {
    entity_fields(p, to, target, notes);
    if mount(p).is_some_and(|m| !entity_convert(m, to, target, notes)) {
        p.shift_remove("RootVehicle");
    }
    if let Some(t) = p.get("EnderItems").cloned() {
        p.insert("EnderItems".into(), convert_stack_list(&t, to, notes));
    }
    for key in ["ShoulderEntityLeft", "ShoulderEntityRight"] {
        if let Some(Tag::Compound(e)) = p.get_mut(key) {
            entity_fields(e, to, target, notes);
        }
    }
}

/// Inventory slots that are something else in the modern form.
const WORN: [(&str, i8); 5] = [("feet", 100), ("legs", 101), ("chest", 102), ("head", 103), ("offhand", -106)];

/// Converts a modern player to the classic form, in place.
pub fn player_to_classic(p: &mut Compound, target: &Registry, notes: &mut Notes) {
    // Armor and the offhand go back to inventory slots; take them out before the generic pass,
    // which would turn `equipment` into the mob fields `ArmorItems` and `HandItems`.
    let equipment = p.shift_remove("equipment");
    shared_fields(p, Form::Classic, target, notes);
    if let Some(Tag::Compound(eq)) = equipment {
        let mut inventory: Vec<Tag> = match p.shift_remove("Inventory") {
            Some(Tag::List(l)) => l.iter().cloned().collect(),
            _ => Vec::new(),
        };
        for (slot, number) in WORN {
            if let Some(Tag::Compound(item)) = eq.get(slot) {
                let mut stack = Compound::from([("Slot".to_string(), Tag::Byte(number))]);
                stack.append(&mut item_down(item, notes));
                inventory.push(Tag::Compound(stack));
            }
        }
        for other in eq.keys().filter(|k| !WORN.iter().any(|(slot, _)| slot == k)) {
            notes.add(format!("player equipment slot {other} does not exist before 1.20.5"));
        }
        p.insert("Inventory".into(), Tag::List(List::from_tags(TagType::Compound, inventory).expect("compounds")));
    }
    // The spawn point: one `respawn` compound against six loose keys.
    if let Some(Tag::Compound(r)) = p.shift_remove("respawn") {
        if let Some(Tag::IntArray(pos)) = r.get("pos") {
            if pos.len() == 3 {
                for (k, v) in ["SpawnX", "SpawnY", "SpawnZ"].iter().zip(pos) {
                    p.insert((*k).into(), Tag::Int(*v));
                }
            }
        }
        if let Some(d) = r.get("dimension") {
            p.insert("SpawnDimension".into(), d.clone());
        }
        let yaw = r.get("yaw").or_else(|| r.get("angle")).and_then(Tag::as_f64).unwrap_or(0.0);
        p.insert("SpawnAngle".into(), Tag::Float(yaw as f32));
        p.insert("SpawnForced".into(), Tag::Byte(r.get("forced").and_then(Tag::as_i64).unwrap_or(0) as i8));
    }
    for key in ["entered_nether_pos", "raid_omen_position", "ender_pearls", "ender_pearl_dimension", "spawn_extra_particles_on_fall", "post_effects", "current_impulse_context_reset_grace_time"] {
        p.shift_remove(key);
    }
}

/// The other way round for what only players have: armor and the offhand out of the inventory, and where they wake up. The rest is modern already.
fn player_to_modern(p: &mut Compound) {
    if let Some(Tag::List(l)) = p.get("Inventory") {
        let (mut held, mut worn) = (Vec::new(), Compound::new());
        for stack in l.iter().filter_map(Tag::as_compound) {
            let mut stack = stack.clone();
            let slot = stack.get("Slot").and_then(Tag::as_i64);
            match WORN.iter().find(|(_, number)| Some(i64::from(*number)) == slot) {
                Some((name, _)) => {
                    stack.shift_remove("Slot");
                    worn.insert((*name).into(), Tag::Compound(stack));
                }
                None => held.push(Tag::Compound(stack)),
            }
        }
        p.insert("Inventory".into(), Tag::List(List::from_tags(TagType::Compound, held).expect("compounds")));
        if !worn.is_empty() {
            p.insert("equipment".into(), Tag::Compound(worn));
        }
    }
    let at = ["SpawnX", "SpawnY", "SpawnZ"].map(|k| p.shift_remove(k).and_then(|t| t.as_i64()));
    let [dimension, angle, forced] = ["SpawnDimension", "SpawnAngle", "SpawnForced"].map(|k| p.shift_remove(k));
    if let [Some(x), Some(y), Some(z)] = at {
        let respawn = Compound::from([
            ("pos".to_string(), Tag::IntArray(vec![x as i32, y as i32, z as i32])),
            ("dimension".to_string(), dimension.unwrap_or_else(|| s("minecraft:overworld"))),
            ("angle".to_string(), Tag::Float(angle.and_then(|t| t.as_f64()).unwrap_or(0.0) as f32)),
            ("forced".to_string(), Tag::Byte(forced.and_then(|t| t.as_i64()).unwrap_or(0) as i8)),
        ]);
        p.insert("respawn".into(), Tag::Compound(respawn));
    }
}

/// Where a player is and wakes up, as versions before 1.16 say it: the dimension by its number, and a bed is always in the overworld.
fn place_before_1_16(p: &mut Compound) {
    let number = p.get("Dimension").and_then(Tag::as_str).map(|name| match name {
        "minecraft:the_nether" => -1,
        "minecraft:the_end" => 1,
        _ => 0,
    });
    p.extend(number.map(|n| ("Dimension".to_string(), Tag::Int(n))));
    if p.shift_remove("SpawnDimension").is_some_and(|d| d.as_str() != Some("minecraft:overworld")) {
        for key in ["SpawnX", "SpawnY", "SpawnZ", "SpawnAngle", "SpawnForced"] {
            p.shift_remove(key);
        }
    }
}

/// The versions that start the host anew when their `level.dat` holds no copy of them (1.20.3 and 1.20.4). All others take the host's own file then.
const NO_COPY_NO_HOST: std::ops::RangeInclusive<i32> = 3698..=3700;

/// The copy of the host for the `level.dat` of a world of `target_dv`. The game reads it as of that file's version, and before the player's own file.
/// That one says its version and is brought up to date by the game, so it may be older. The copy has to be of the world's version, and is
/// brought up here. One from before 1.16 is left to the game where it can be: without a copy it takes the file.
fn host_copy(p: &Compound, target: &Registry, target_dv: i32, notes: &mut Notes) -> Option<Compound> {
    let mut p = p.clone();
    let own = p.shift_remove("DataVersion").and_then(|t| t.as_i64()).unwrap_or(0) as i32;
    if own == target_dv {
        return Some(p);
    }
    // (Said a second time, and read by nobody.)
    p.shift_remove("SelectedItem");
    if own < FIRST_UUID_INTS {
        if !NO_COPY_NO_HOST.contains(&target_dv) {
            return None;
        }
        p = crate::legacy::upgrade_player(&p, own, &mut Default::default());
        player_to_classic(&mut p, target, notes);
    }
    if target_dv < crate::legacy::DV_COMPONENTS {
        named_as(&mut p, target, notes);
        crate::java_items::as_read_by(&mut p, target_dv, notes);
        return Some(p);
    }
    match Form::source(own) {
        Some((Form::Classic, _)) => shared_fields(&mut p, Form::Modern, target, notes),
        Some((Form::Modern, true)) => crate::java_entities::era_up_entity(&mut p, notes),
        _ => return Some(p),
    }
    player_to_modern(&mut p);
    named_as(&mut p, target, notes);
    Some(p)
}

/// Gives everything a player has the names it has in a version.
fn named_as(p: &mut Compound, target: &Registry, notes: &mut Notes) {
    let mut named = Tag::Compound(std::mem::take(p));
    crate::java_items::name_items(&mut named, target, notes);
    if let Tag::Compound(c) = named {
        *p = c;
    }
}

/// A player as the newest version has them, for what the other editions make of them. (One that has components on their items already stays as they are.)
pub(crate) fn of_today(mut p: Compound, report: &mut crate::EditionReport) -> Compound {
    let version = p.get("DataVersion").and_then(Tag::as_i64).unwrap_or(0) as i32;
    let Some(newest) = mctk_mapping::newest_java().filter(|_| version < crate::legacy::DV_COMPONENTS) else { return p };
    let mut notes = Notes::default();
    if version < FIRST_UUID_INTS {
        p = crate::legacy::upgrade_player(&p, version, report);
    } else {
        shared_fields(&mut p, Form::Modern, newest, &mut notes);
    }
    player_to_modern(&mut p);
    named_as(&mut p, newest, &mut notes);
    notes.0.iter().for_each(|(what, n)| report.skip(what, *n as usize));
    p.extend(newest.data_version.map(|v| ("DataVersion".to_string(), Tag::Int(v))));
    p
}

/// Writes the players into `dst` in the layout of the target and returns the host's classic copy
/// (for `level.dat`) when there is one. `from` is the source layout.
pub fn write_players(
    dst: &Path,
    players: &[PlayerFile],
    to_modern: bool,
    to_form: Form,
    target: &Registry,
    host: Option<&[i32; 4]>,
    notes: &mut Notes,
) -> Result<Option<Compound>, Error> {
    let (data, adv, stats) = if to_modern {
        (dst.join("players/data"), dst.join("players/advancements"), dst.join("players/stats"))
    } else {
        (dst.join("playerdata"), dst.join("advancements"), dst.join("stats"))
    };
    let host_text = host.map(|u| uuid_text(*u));
    let mut embedded = None;
    for p in players {
        let mut nbt = p.nbt.clone();
        let source_dv = nbt.get("DataVersion").and_then(Tag::as_i64).map(|v| v as i32);
        let source_modern = source_dv.and_then(Form::of) == Some(Form::Modern);
        // 1.20.5 to 1.21.4: components already, but JSON text and `HandItems` still.
        let source_era = source_dv.and_then(Form::source) == Some((Form::Modern, true));
        if to_form == Form::Classic && (source_modern || source_era) {
            if source_era {
                crate::java_entities::era_up_entity(&mut nbt, notes);
            }
            player_to_classic(&mut nbt, target, notes);
        }
        let target_dv = target.data_version.unwrap_or(3465);
        // (What is older than the target keeps its version, and the game brings it up to date.)
        if let Some(own) = source_dv.filter(|dv| *dv > target_dv) {
            if own > crate::java_numeric::LAST_NUMERIC {
                named_as(&mut nbt, target, notes);
            }
            nbt.insert("DataVersion".into(), Tag::Int(target_dv));
        }
        crate::java_items::as_read_by(&mut nbt, target_dv.min(source_dv.unwrap_or(0)), notes);
        // (Heads in the inventory and the like, for versions before 1.16.)
        if target_dv < FIRST_UUID_INTS && source_dv.is_some_and(|dv| dv >= FIRST_UUID_INTS) {
            before_1_16(&mut nbt);
            place_before_1_16(&mut nbt);
        }
        // 1.8 to 1.12 take numeric items and short names; players of newer data get them here.
        if crate::java_numeric::is_numeric(target_dv) {
            if source_dv.unwrap_or(0) > crate::java_numeric::LAST_NUMERIC {
                crate::java_numeric::player(&mut nbt, crate::java_numeric::era(target_dv), notes);
            }
            // (1.8 has none.)
            if target_dv == 0 {
                nbt.shift_remove("DataVersion");
            }
        }
        write_gz(&data.join(format!("{}.dat", p.uuid)), &nbt)?;
        if !to_modern && host_text.as_deref() == Some(p.uuid.as_str()) {
            embedded = host_copy(&nbt, target, target_dv, notes);
        }
        for (bytes, dir, ext) in [(&p.advancements, &adv, "json"), (&p.stats, &stats, "json")] {
            if let Some(b) = bytes {
                std::fs::create_dir_all(dir)?;
                std::fs::write(dir.join(format!("{}.{ext}", p.uuid)), b)?;
            }
        }
    }
    Ok(embedded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mctk_registry::Edition;

    fn c(fields: Vec<(&str, Tag)>) -> Tag {
        Tag::Compound(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }
    fn list(ty: TagType, items: Vec<Tag>) -> Tag {
        Tag::List(List::from_tags(ty, items).unwrap())
    }
    fn modern_item(id: &str, count: i32, extra: Vec<(&str, Tag)>) -> Tag {
        let mut f = vec![("id", s(id)), ("count", Tag::Int(count))];
        f.extend(extra);
        c(f)
    }

    fn registry() -> Registry {
        let mut r = Registry::new(Edition::Java, "1.20.1");
        r.data_version = Some(3465);
        r
    }

    /// A 26.x player as the game saves it: armor and offhand in `equipment`, the spawn point as
    /// `respawn`, components on items, attributes and effects with their new names.
    fn modern_player() -> Compound {
        let sword = modern_item(
            "minecraft:diamond_sword",
            1,
            vec![("Slot", Tag::Byte(0)), ("components", c(vec![("minecraft:damage", Tag::Int(7)), ("minecraft:enchantments", c(vec![("minecraft:sharpness", Tag::Int(4))]))]))],
        );
        let mut p = Compound::new();
        p.insert("DataVersion".into(), Tag::Int(5023));
        p.insert("Health".into(), Tag::Float(14.0));
        p.insert("foodLevel".into(), Tag::Int(11));
        p.insert("XpLevel".into(), Tag::Int(23));
        p.insert("fall_distance".into(), Tag::Double(0.0));
        p.insert("Inventory".into(), list(TagType::Compound, vec![sword, modern_item("minecraft:cooked_beef", 37, vec![("Slot", Tag::Byte(1))])]));
        p.insert("EnderItems".into(), list(TagType::Compound, vec![modern_item("minecraft:diamond", 9, vec![("Slot", Tag::Byte(0))])]));
        p.insert(
            "equipment".into(),
            c(vec![
                ("feet", modern_item("minecraft:iron_boots", 1, vec![("components", c(vec![("minecraft:damage", Tag::Int(20))]))])),
                ("chest", modern_item("minecraft:diamond_chestplate", 1, vec![])),
                ("head", modern_item("minecraft:turtle_helmet", 1, vec![])),
                ("offhand", modern_item("minecraft:shield", 1, vec![])),
            ]),
        );
        p.insert("respawn".into(), c(vec![("pos", Tag::IntArray(vec![-48, 121, -16])), ("dimension", s("minecraft:overworld")), ("yaw", Tag::Float(90.0)), ("pitch", Tag::Float(0.0)), ("forced", Tag::Byte(1))]));
        p.insert("attributes".into(), list(TagType::Compound, vec![c(vec![("id", s("minecraft:movement_speed")), ("base", Tag::Double(0.1))])]));
        p.insert("active_effects".into(), list(TagType::Compound, vec![c(vec![("id", s("minecraft:speed")), ("amplifier", Tag::Byte(1)), ("duration", Tag::Int(4000))])]));
        p
    }

    #[test]
    fn downgrading_a_player_restores_every_classic_field() {
        let mut p = modern_player();
        let mut notes = Notes::default();
        player_to_classic(&mut p, &registry(), &mut notes);
        assert!(notes.0.is_empty(), "{notes:?}");

        // Stats survive untouched; the generic mob fields come back in their old form.
        assert_eq!(p.get("Health"), Some(&Tag::Float(14.0)));
        assert_eq!(p.get("foodLevel"), Some(&Tag::Int(11)));
        assert_eq!(p.get("FallDistance"), Some(&Tag::Float(0.0)));
        assert_eq!(p.get("Attributes").unwrap().as_list().unwrap().get(0).unwrap().get("Name"), Some(&s("minecraft:generic.movement_speed")));
        assert_eq!(p.get("ActiveEffects").unwrap().as_list().unwrap().get(0).unwrap().get("Id"), Some(&Tag::Byte(1)));

        // Items are classic stacks, and armor and the offhand are inventory slots again.
        let inv = p.get("Inventory").and_then(Tag::as_list).unwrap();
        let by_slot = |n: i64| inv.iter().find(|t| t.get("Slot").and_then(Tag::as_i64) == Some(n)).cloned().unwrap_or_else(|| panic!("no slot {n}"));
        let sword = by_slot(0);
        assert_eq!(sword.get("Count"), Some(&Tag::Byte(1)));
        assert_eq!(sword.get("tag").unwrap().get("Damage"), Some(&Tag::Int(7)));
        assert_eq!(by_slot(1).get("Count"), Some(&Tag::Byte(37)));
        assert_eq!(by_slot(100).get("id"), Some(&s("minecraft:iron_boots")));
        assert_eq!(by_slot(100).get("tag").unwrap().get("Damage"), Some(&Tag::Int(20)));
        assert_eq!(by_slot(102).get("id"), Some(&s("minecraft:diamond_chestplate")));
        assert_eq!(by_slot(103).get("id"), Some(&s("minecraft:turtle_helmet")));
        assert_eq!(by_slot(-106).get("id"), Some(&s("minecraft:shield")));
        assert!(inv.iter().all(|t| t.get("Slot").and_then(Tag::as_i64) != Some(101)), "no leggings were worn");
        assert!(p.get("equipment").is_none());

        // The ender chest holds classic stacks too.
        assert_eq!(p.get("EnderItems").unwrap().as_list().unwrap().get(0).unwrap().get("Count"), Some(&Tag::Byte(9)));

        // One respawn compound becomes the six spawn keys.
        assert_eq!((p.get("SpawnX"), p.get("SpawnY"), p.get("SpawnZ")), (Some(&Tag::Int(-48)), Some(&Tag::Int(121)), Some(&Tag::Int(-16))));
        assert_eq!(p.get("SpawnAngle"), Some(&Tag::Float(90.0)));
        assert_eq!(p.get("SpawnForced"), Some(&Tag::Byte(1)));
        assert_eq!(p.get("SpawnDimension"), Some(&s("minecraft:overworld")));
        assert!(p.get("respawn").is_none());
    }

    #[test]
    fn a_player_is_of_the_version_they_were_saved_in() {
        let dir = std::env::temp_dir().join(format!("mctk-player-versions-{}", std::process::id()));
        let host = [1, 2, 3, 4];
        // What the file says it is of afterwards, and whether level.dat has a copy.
        let go = |own: Option<i32>, target: i32| {
            let _ = std::fs::remove_dir_all(&dir);
            let mut nbt = Compound::from([("foodLevel".to_string(), Tag::Int(7))]);
            nbt.extend(own.map(|v| ("DataVersion".to_string(), Tag::Int(v))));
            let mut there = registry();
            there.data_version = Some(target);
            let form = Form::of(target).unwrap_or(Form::Classic);
            let player = PlayerFile { uuid: uuid_text(host), nbt, advancements: None, stats: None };
            let copy = write_players(&dir, &[player], false, form, &there, Some(&host), &mut Notes::default()).unwrap();
            let back = read_players(&dir, false, None, Some(target), &mut Notes::default()).unwrap();
            (back[0].nbt.get("DataVersion").and_then(Tag::as_i64), copy.is_some())
        };
        // Going up: from 1.8 (which says nothing), 1.12.2 and 1.15.2 the game takes the file. For what is newer there is a copy, and always for 1.20.4.
        assert_eq!([go(None, 3465), go(Some(1343), 3465), go(Some(2230), 3465)], [(None, false), (Some(1343), false), (Some(2230), false)]);
        assert_eq!([go(Some(2586), 3465), go(Some(3465), 4325), go(Some(3955), 4325)], [(Some(2586), true), (Some(3465), true), (Some(3955), true)]);
        assert_eq!([go(None, 3700), go(Some(1343), 3700), go(Some(3465), 3700)], [(None, true), (Some(1343), true), (Some(3465), true)]);
        assert_eq!([go(Some(3465), 3465), go(Some(3465), 3105), go(Some(5023), 4325)], [(Some(3465), true), (Some(3105), true), (Some(4325), true)]);
        assert_eq!([go(None, 1343), go(Some(3465), 1343), go(Some(1343), 0), go(None, 0)], [(None, false), (Some(1343), true), (None, true), (None, true)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The copy in `level.dat` is what that file's version reads, also when the player's own file is of an older one.
    #[test]
    fn the_hosts_copy_is_of_the_worlds_version() {
        let reg = |version: &str, stamp: i32| {
            let mut r = mctk_registry::builtin::java(version).unwrap();
            r.data_version = Some(stamp);
            r
        };
        let copy = |p: &Compound, to: &Registry| host_copy(p, to, to.data_version.unwrap(), &mut Notes::default());
        let first = |c: &Compound, list: &str, key: &str| c.get(list).and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(|e| e.get(key)).cloned();
        // From 1.20.1 to 1.21.11, as they were in the newest one.
        let mut p = modern_player();
        player_to_classic(&mut p, &reg("1.20.1", 3465), &mut Notes::default());
        p.insert("DataVersion".into(), Tag::Int(3465));
        let there = copy(&p, &reg("1.21.11", 4325)).unwrap();
        let mut wanted = modern_player();
        for key in ["Inventory", "EnderItems", "equipment", "attributes", "active_effects", "foodLevel"] {
            assert_eq!(there.get(key).is_some(), wanted.contains_key(key), "{key}");
        }
        assert_eq!(there.get("equipment"), wanted.get("equipment"));
        assert_eq!(there.get("Inventory").and_then(Tag::as_list).map(List::len), Some(2));
        assert_eq!((first(&there, "Inventory", "count"), first(&there, "active_effects", "id")), (Some(Tag::Int(1)), Some(s("minecraft:speed"))));
        let Some(Tag::Compound(respawn)) = wanted.get_mut("respawn") else { panic!() };
        let angle = respawn.shift_remove("yaw").unwrap();
        respawn.shift_remove("pitch");
        respawn.insert("angle".into(), angle);
        assert_eq!(there.get("respawn"), wanted.get("respawn"));
        assert!(["DataVersion", "SpawnX", "SpawnDimension", "Attributes"].iter().all(|k| !there.contains_key(*k)));
        // To 1.20.4 it stays what it is, but for the effects.
        let there = copy(&p, &reg("1.20.4", 3700)).unwrap();
        assert_eq!((first(&there, "Inventory", "Count"), first(&there, "active_effects", "id")), (Some(Tag::Byte(1)), Some(s("minecraft:speed"))));
        assert!(there.contains_key("SpawnX") && !there.contains_key("ActiveEffects") && !there.contains_key("equipment"));
        // From 1.12.2 to 1.20.4, which would start them anew.
        let of = |fields: Vec<(&str, Tag)>| fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Compound>();
        let planks = c(vec![("Slot", Tag::Byte(3)), ("id", s("minecraft:planks")), ("Damage", Tag::Short(4)), ("Count", Tag::Byte(9))]);
        let horse = c(vec![("id", s("minecraft:horse")), ("UUIDMost", Tag::Long(0x0000_0001_0000_0002)), ("UUIDLeast", Tag::Long(0x0000_0003_0000_0004))]);
        let seat = c(vec![("Entity", horse), ("AttachMost", Tag::Long(0x0000_0001_0000_0002)), ("AttachLeast", Tag::Long(0x0000_0003_0000_0004))]);
        let old = of(vec![("DataVersion", Tag::Int(1343)), ("Dimension", Tag::Int(-1)), ("Inventory", list(TagType::Compound, vec![planks])), ("RootVehicle", seat)]);
        let mut there = copy(&old, &reg("1.20.4", 3700)).unwrap();
        assert_eq!((there.get("Dimension"), first(&there, "Inventory", "id")), (Some(&s("minecraft:the_nether")), Some(s("minecraft:acacia_planks"))));
        assert_eq!(there.get("RootVehicle").and_then(|v| v.get("Attach")), Some(&Tag::IntArray(vec![1, 2, 3, 4])));
        assert_eq!(mount(&mut there).unwrap().get("UUID"), Some(&Tag::IntArray(vec![1, 2, 3, 4])));
        assert_eq!(copy(&old, &reg("1.20.1", 3465)), None);
    }

    #[test]
    fn a_player_of_before_1_16_is_where_they_were() {
        let mut p = Compound::from([("Dimension".to_string(), s("minecraft:the_end")), ("SpawnDimension".to_string(), s("minecraft:the_nether")), ("SpawnX".to_string(), Tag::Int(5))]);
        place_before_1_16(&mut p);
        assert_eq!(p, Compound::from([("Dimension".to_string(), Tag::Int(1))]));
        let mut p = Compound::from([("SpawnDimension".to_string(), s("minecraft:overworld")), ("SpawnX".to_string(), Tag::Int(5))]);
        place_before_1_16(&mut p);
        assert_eq!(p, Compound::from([("SpawnX".to_string(), Tag::Int(5))]));
    }

    #[test]
    fn a_player_rides_and_is_moved_up_with_the_world() {
        let of = |fields: Vec<(&str, Tag)>| fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Compound>();
        let at = |y: f64| list(TagType::Double, vec![Tag::Double(1.0), Tag::Double(y), Tag::Double(2.0)]);
        let horse = |id: &str| of(vec![("id", s(id)), ("Pos", at(-10.0)), ("fall_distance", Tag::Double(0.0))]);
        let player = |id: &str| of(vec![("Pos", at(-9.0)), ("Dimension", s("minecraft:overworld")), ("RootVehicle", c(vec![("Entity", Tag::Compound(horse(id)))]))]);
        let there = mctk_registry::builtin::java("1.20.1").unwrap();
        let mut p = player("minecraft:horse");
        player_to_classic(&mut p, &there, &mut Notes::default());
        assert!(mount(&mut p).unwrap().contains_key("FallDistance"));
        let mut other = player("minecraft:happy_ghast");
        player_to_classic(&mut other, &there, &mut Notes::default());
        assert!(!other.contains_key("RootVehicle"));

        let height = |c: &Compound| c.get("Pos").and_then(Tag::as_list).and_then(|l| l.get(1)?.as_f64());
        p.extend(of(vec![("SpawnY", Tag::Int(-20)), ("respawn", c(vec![("pos", Tag::IntArray(vec![1, -30, 2])), ("dimension", s("minecraft:the_nether"))]))]));
        raise_player(&mut p, &["minecraft:overworld", "my:own"]);
        assert_eq!((height(&p), height(mount(&mut p).unwrap()), p.get("SpawnY")), (Some(55.0), Some(54.0), Some(&Tag::Int(44))));
        assert_eq!(p.get("respawn").and_then(|r| r.get("pos")), Some(&Tag::IntArray(vec![1, -30, 2])));
        for (dimension, y) in [(Tag::Int(-1), 55.0), (s("my:own"), 119.0), (Tag::Int(0), 119.0)] {
            p.insert("Dimension".into(), dimension);
            raise_player(&mut p, &["my:own"]);
            assert_eq!(height(&p), Some(y));
        }
    }

    #[test]
    fn uuid_text_is_the_dashed_form_of_the_file_name() {
        // The host of the sample world.
        assert_eq!(uuid_text([-1996495974, 974998821, -1499058141, 1483921170]), "88ffe39a-3a1d-4d25-a6a6-30235872d712");
    }

    #[test]
    fn players_round_trip_through_the_files_and_the_host_is_embedded() {
        let dir = std::env::temp_dir().join(format!("mctk-player-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut p = modern_player();
        p.insert("UUID".into(), Tag::IntArray(vec![-1996495974, 974998821, -1499058141, 1483921170]));
        let player = PlayerFile {
            uuid: "88ffe39a-3a1d-4d25-a6a6-30235872d712".into(),
            nbt: p,
            advancements: Some(br#"{"a":1}"#.to_vec()),
            stats: Some(br#"{"stats":{}}"#.to_vec()),
        };
        let host = [-1996495974, 974998821, -1499058141, 1483921170];
        let mut notes = Notes::default();
        let embedded = write_players(&dir, &[player], false, Form::Classic, &registry(), Some(&host), &mut notes).unwrap();
        assert!(embedded.as_ref().is_some_and(|e| e.contains_key("Inventory") && !e.contains_key("DataVersion")));
        for f in ["playerdata/88ffe39a-3a1d-4d25-a6a6-30235872d712.dat", "advancements/88ffe39a-3a1d-4d25-a6a6-30235872d712.json", "stats/88ffe39a-3a1d-4d25-a6a6-30235872d712.json"] {
            assert!(dir.join(f).is_file(), "{f}");
        }
        // Read back as a classic world; the file's DataVersion is the target's.
        // (A damaged one keeps nobody from the others.)
        std::fs::write(dir.join("playerdata/damaged.dat"), b"").unwrap();
        let mut notes = Notes::default();
        let back = read_players(&dir, false, None, Some(3465), &mut notes).unwrap();
        assert_eq!(notes.0.len(), 1);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].nbt.get("DataVersion"), Some(&Tag::Int(3465)));
        assert!(back[0].advancements.is_some() && back[0].stats.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
