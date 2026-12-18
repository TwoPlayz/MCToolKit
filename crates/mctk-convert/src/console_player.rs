//! The player of a single-player Java world as the console game keeps one: a file of its own in the save,
//! (`P_<machine>_<user>_.dat` on PS3), holding the inventory, ender chest, health, experience and place. The
//! layout is read off a save the PS3 game wrote; the other consoles read the same save format.

use std::path::Path;

use mctk_console::{ArchiveEntry, ConsoleSave, Platform};
use mctk_nbt::{Compound, Flavor, List, NamedTag, Tag, TagType};
use mctk_registry::Registry;

use crate::Error;
use crate::console_out::item_to_legacy;
use crate::java_entities::{Form, era_up_entity};
use crate::java_items::{Notes, s};

/// The player file of the first user of an emulator (RPCS3) that was never signed in to PSN.
pub const DEFAULT_FILE: &str = "P_ffffffffffff_00000001_.dat";

/// What the game writes for the host's privileges.
const PRIVILEGES: i32 = 129040;

/// Where the converted world sits: what was done to the chunks has to be done to the player too.
pub(crate) struct Placement {
    /// Chunks the world was moved by.
    pub offset: (i32, i32),
    /// Blocks the overworld was raised by.
    pub raised: i32,
    /// Half the world's width in blocks.
    pub half: i32,
    /// The level's spawn point, after moving and raising.
    pub spawn: [i32; 3],
    pub game_mode: Option<i32>,
}

/// The single player of the Java world: inside `level.dat` before 26.x, since then the file `level.dat` names,
/// and failing that the only player file there is.
pub(crate) fn java_player(world: &Path) -> Result<Option<Compound>, Error> {
    let (_, level) = mctk_nbt::read_file(world.join("level.dat"), Flavor::Java)?;
    if let Some(player) = crate::java_bedrock::host_player(world, &level)? {
        return Ok(Some(player));
    }
    for folder in ["players/data", "playerdata"] {
        let Ok(entries) = std::fs::read_dir(world.join(folder)) else { continue };
        let files: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().and_then(|x| x.to_str()) == Some("dat")).collect();
        if let [only] = files.as_slice() {
            let (_, root) = mctk_nbt::read_file(only, Flavor::Java)?;
            return Ok(root.tag.as_compound().cloned());
        }
    }
    Ok(None)
}

/// What a save says about one of its players: the file it keeps them in, and what the game wrote in it that
/// belongs to the console account rather than to the world.
pub(crate) struct Owner {
    /// The entry in the save: `players/<account number>.dat` on Xbox 360, `P_<machine>_<user>_.dat` on PS3.
    pub file: String,
    /// The account's name (the `UUID` field).
    pub name: String,
    pub privileges: i32,
}

impl Owner {
    /// The first user of an emulator (RPCS3) that was never signed in to PSN.
    pub fn emulator() -> Self {
        Self { file: DEFAULT_FILE.into(), name: "*User".into(), privileges: PRIVILEGES }
    }
}

/// The players of one save of the console: a file, or a PS3 save folder.
pub(crate) fn owners_of(save: &Path, platform: Platform) -> Vec<Owner> {
    let Ok(opened) = ConsoleSave::peek(save) else { return Vec::new() };
    if opened.platform != platform {
        return Vec::new();
    }
    opened.archive.entries.iter().filter(|e| mctk_console::is_player_entry(&e.name)).map(owner).collect()
}

/// The players of the newest save of the same console at or next to where this one is written: the game names
/// each file after the console account, so only a save of theirs can say what it is.
pub(crate) fn owners(output: &Path, platform: Platform) -> Vec<Owner> {
    let mut newest: Option<(std::time::SystemTime, Vec<Owner>)> = None;
    for folder in output.ancestors().skip(1).take(2) {
        let Ok(entries) = std::fs::read_dir(folder) else { continue };
        for path in entries.flatten().map(|e| e.path()) {
            // A save is a file (Xbox 360, Wii U) or a folder holding one (PS3, or one the converter made).
            let inside = ["GAMEDATA", "savegame.dat"].map(|f| path.join(f));
            let Some(save) = std::iter::once(path).chain(inside).find(|p| p.is_file() && may_be_save(p)) else { continue };
            let Ok(modified) = std::fs::metadata(&save).and_then(|m| m.modified()) else { continue };
            if newest.as_ref().is_some_and(|(t, _)| *t >= modified) {
                continue;
            }
            let Ok(opened) = ConsoleSave::peek(&save) else { continue };
            if opened.platform != platform {
                continue;
            }
            let player = mctk_console::is_player_entry;
            let found: Vec<Owner> = opened.archive.entries.iter().filter(|e| player(&e.name)).map(owner).collect();
            if !found.is_empty() {
                newest = Some((modified, found));
            }
        }
    }
    newest.map(|(_, found)| found).unwrap_or_default()
}

fn owner(entry: &ArchiveEntry) -> Owner {
    let tag = mctk_nbt::from_bytes(&entry.data, Flavor::Java).ok().map(|t| t.tag);
    let get = |k: &str| tag.as_ref().and_then(|t| t.get(k));
    Owner {
        file: entry.name.clone(),
        name: get("UUID").and_then(Tag::as_str).unwrap_or_default().to_string(),
        privileges: get("GamePrivileges").and_then(Tag::as_i64).map_or(PRIVILEGES, |v| v as i32),
    }
}
/// Whether the name is one a console gives a save: `GAMEDATA`, `savegame.dat`, an Xbox 360 `*.bin` package,
/// `*.wii` or a Wii U number.
fn may_be_save(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    name == "GAMEDATA" || name.eq_ignore_ascii_case("savegame.dat") || name.ends_with(".wii") || name.to_ascii_lowercase().ends_with(".bin") || (name.len() >= 8 && name.bytes().all(|b| b.is_ascii_digit()))
}
fn int(c: &Compound, k: &str) -> i64 {
    c.get(k).and_then(Tag::as_i64).unwrap_or(0)
}

fn float(c: &Compound, k: &str, or: f64) -> f32 {
    c.get(k).and_then(Tag::as_f64).unwrap_or(or) as f32
}

fn doubles(c: &Compound, k: &str) -> Vec<f64> {
    c.get(k).and_then(Tag::as_list).map(|l| l.iter().filter_map(Tag::as_f64).collect()).unwrap_or_default()
}

fn compounds(tags: Vec<Compound>) -> Tag {
    Tag::List(List::from_tags(TagType::Compound, tags.into_iter().map(Tag::Compound).collect()).expect("compounds"))
}

fn dimension(c: &Compound, k: &str) -> i32 {
    match c.get(k) {
        Some(Tag::String(d)) if d.ends_with("the_nether") => -1,
        Some(Tag::String(d)) if d.ends_with("the_end") => 1,
        Some(t) => t.as_i64().unwrap_or(0) as i32,
        None => 0,
    }
}

/// The stacks of an inventory list as the console's; the slots are numbered as in Java, offhand (-106) included.
fn stacks(p: &Compound, key: &str, notes: &mut Notes) -> Vec<Compound> {
    let Some(Tag::List(l)) = p.get(key) else { return Vec::new() };
    l.iter().filter_map(Tag::as_compound).filter_map(|stack| item_to_legacy(stack, notes)).collect()
}
/// The player file for a Java player of any version. The caller has the current dialect switched on.
pub(crate) fn player_to_console(mut p: Compound, place: &Placement, owner: &Owner, target: &Registry, notes: &mut Notes) -> Result<Vec<u8>, Error> {
    let version = p.get("DataVersion").and_then(Tag::as_i64).map(|v| v as i32);
    let era = version.and_then(Form::source) == Some((Form::Modern, true));
    if era {
        era_up_entity(&mut p, notes);
    }
    if era || version.and_then(Form::of) == Some(Form::Modern) || p.contains_key("equipment") {
        crate::java_player::player_to_classic(&mut p, target, notes);
    }

    let mut dim = dimension(&p, "Dimension");
    let mut pos = doubles(&p, "Pos");
    if pos.len() != 3 {
        pos = vec![0.0; 3];
    }
    let moved = |y_raise: i32, at: &mut Vec<f64>| {
        at[0] += f64::from(place.offset.0 * 16);
        at[1] += f64::from(y_raise);
        at[2] += f64::from(place.offset.1 * 16);
    };
    moved(if dim == 0 { place.raised } else { 0 }, &mut pos);
    let half = f64::from(if dim == 0 { place.half } else { 144 });
    if !(-half..half).contains(&pos[0]) || !(-half..half).contains(&pos[2]) || !(0.0..256.0).contains(&pos[1]) {
        notes.add("the player was outside the console world and starts at the spawn point");
        dim = 0;
        pos = vec![f64::from(place.spawn[0]) + 0.5, f64::from(place.spawn[1]), f64::from(place.spawn[2]) + 0.5];
    }

    let mode = place.game_mode.unwrap_or_else(|| int(&p, "playerGameType") as i32);
    let mut abilities = p.get("abilities").and_then(Tag::as_compound).cloned().unwrap_or_default();
    if place.game_mode.is_some() {
        let creative = i8::from(mode == 1);
        for k in ["mayfly", "instabuild", "invulnerable"] {
            abilities.insert(k.into(), Tag::Byte(creative));
        }
        abilities.insert("flying".into(), Tag::Byte(0));
    }
    let mut kept = Compound::new();
    for (k, or) in [("walkSpeed", 0.1), ("flySpeed", 0.05)] {
        kept.insert(k.into(), Tag::Float(float(&abilities, k, or)));
    }
    for (k, or) in [("mayBuild", 1), ("instabuild", 0), ("mayfly", 0), ("flying", 0), ("invulnerable", 0)] {
        kept.insert(k.into(), Tag::Byte(abilities.get(k).and_then(Tag::as_i64).unwrap_or(or) as i8));
    }

    let mut out = Compound::new();
    out.insert("GamePrivileges".into(), Tag::Int(owner.privileges));
    out.insert("DataVersion".into(), Tag::Int(922));
    out.insert("UUID".into(), s(&owner.name));
    out.insert("abilities".into(), Tag::Compound(kept));
    out.insert("Inventory".into(), compounds(stacks(&p, "Inventory", notes)));
    out.insert("EnderItems".into(), compounds(stacks(&p, "EnderItems", notes)));
    out.insert("SelectedItemSlot".into(), Tag::Int(int(&p, "SelectedItemSlot") as i32));
    out.insert("foodLevel".into(), Tag::Int(p.get("foodLevel").and_then(Tag::as_i64).unwrap_or(20) as i32));
    out.insert("foodSaturationLevel".into(), Tag::Float(float(&p, "foodSaturationLevel", 5.0)));
    out.insert("foodExhaustionLevel".into(), Tag::Float(float(&p, "foodExhaustionLevel", 0.0)));
    out.insert("foodTickTimer".into(), Tag::Int(int(&p, "foodTickTimer") as i32));
    for k in ["Score", "XpLevel", "XpTotal", "XpSeed", "PortalCooldown"] {
        out.insert(k.into(), Tag::Int(int(&p, k) as i32));
    }
    out.insert("XpP".into(), Tag::Float(float(&p, "XpP", 0.0)));
    out.insert("Health".into(), Tag::Float(float(&p, "Health", 20.0)));
    out.insert("AbsorptionAmount".into(), Tag::Float(float(&p, "AbsorptionAmount", 0.0)));
    for k in ["HurtTime", "HurtByTimestamp", "DeathTime", "SleepTimer"] {
        out.insert(k.into(), Tag::Short(int(&p, k) as i16));
    }
    out.insert("Air".into(), Tag::Short(p.get("Air").and_then(Tag::as_i64).unwrap_or(300) as i16));
    out.insert("Fire".into(), Tag::Short(p.get("Fire").and_then(Tag::as_i64).unwrap_or(-1) as i16));
    for k in ["Sleeping", "FallFlying", "Invulnerable"] {
        out.insert(k.into(), Tag::Byte(0));
    }
    out.insert("OnGround".into(), Tag::Byte(int(&p, "OnGround") as i8));
    out.insert("FallDistance".into(), Tag::Float(0.0));
    out.insert("Dimension".into(), Tag::Int(dim));
    let list = |v: &[f64]| Tag::List(List::from_tags(TagType::Double, v.iter().map(|&d| Tag::Double(d)).collect()).expect("doubles"));
    out.insert("Pos".into(), list(&pos));
    out.insert("Motion".into(), list(&[0.0; 3]));
    let mut rotation = doubles(&p, "Rotation");
    rotation.resize(2, 0.0);
    out.insert("Rotation".into(), Tag::List(List::from_tags(TagType::Float, rotation.iter().map(|&r| Tag::Float(r as f32)).collect()).expect("floats")));

    // The bed spawn, which the console keeps in the overworld only.
    if p.contains_key("SpawnY") && dimension(&p, "SpawnDimension") == 0 {
        let at = [int(&p, "SpawnX") as i32 + place.offset.0 * 16, int(&p, "SpawnY") as i32 + place.raised, int(&p, "SpawnZ") as i32 + place.offset.1 * 16];
        for (k, v) in ["SpawnX", "SpawnY", "SpawnZ"].into_iter().zip(at) {
            out.insert(k.into(), Tag::Int(v));
        }
        out.insert("SpawnForced".into(), Tag::Byte(int(&p, "SpawnForced") as i8));
    }
    if let Some(Tag::List(effects)) = p.get("ActiveEffects") {
        let converted = effects
            .iter()
            .filter_map(Tag::as_compound)
            .map(|x| {
                Compound::from([
                    ("Id".to_string(), Tag::Byte(int(x, "Id") as i8)),
                    ("Amplifier".to_string(), Tag::Byte(int(x, "Amplifier") as i8)),
                    ("Duration".to_string(), Tag::Int(int(x, "Duration") as i32)),
                ])
            })
            .collect();
        out.insert("ActiveEffects".into(), compounds(converted));
    }
    let root = NamedTag { name: String::new(), tag: Tag::Compound(out) };
    Ok(mctk_nbt::to_bytes(&root, Flavor::Java)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inventory_armour_and_place_come_over() {
        let item = |id: &str, slot: i8| {
            Tag::Compound(Compound::from([("id".to_string(), s(id)), ("Count".to_string(), Tag::Byte(3)), ("Slot".to_string(), Tag::Byte(slot))]))
        };
        let tags = |v: Vec<Tag>| Tag::List(List::from_tags(TagType::Compound, v).unwrap());
        let mut p = Compound::new();
        p.insert("Inventory".into(), tags(vec![item("minecraft:apple", 0), item("minecraft:diamond_helmet", 103), item("minecraft:stone", -106)]));
        p.insert("EnderItems".into(), tags(vec![item("minecraft:diamond", 4)]));
        p.insert("Pos".into(), Tag::List(List::from_tags(TagType::Double, vec![Tag::Double(5.0), Tag::Double(10.0), Tag::Double(-5.0)]).unwrap()));
        p.insert("Dimension".into(), s("minecraft:overworld"));
        p.insert("XpLevel".into(), Tag::Int(7));
        let place = Placement { offset: (1, 0), raised: 64, half: 432, spawn: [0, 80, 0], game_mode: None };
        let target = mctk_registry::builtin::java("1.20.1").unwrap();
        let bytes = player_to_console(p, &place, &Owner::emulator(), &target, &mut Notes::default()).unwrap();
        let out = mctk_nbt::from_bytes(&bytes, Flavor::Java).unwrap().tag;
        let inventory = out.get("Inventory").and_then(Tag::as_list).unwrap();
        let slots: Vec<i64> = inventory.iter().filter_map(Tag::as_compound).map(|c| int(c, "Slot")).collect();
        assert_eq!(slots, vec![0, 103, -106]);
        assert_eq!(out.get("XpLevel").and_then(Tag::as_i64), Some(7));
        assert_eq!(out.get("EnderItems").and_then(Tag::as_list).map(List::len), Some(1));
        assert_eq!(doubles(out.as_compound().unwrap(), "Pos"), vec![21.0, 74.0, -5.0]);
    }

    #[test]
    fn a_consoles_own_save_names_the_player_file() {
        use mctk_console::SaveArchive;
        let root = std::env::temp_dir().join(format!("mctk-player-name-{}", std::process::id()));
        let out = root.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let target = out.join("savegame.dat");
        assert!(owners(&target, Platform::Xbox360).is_empty());
        let player = Compound::from([("UUID".to_string(), s("Gamer")), ("GamePrivileges".to_string(), Tag::Int(129552))]);
        let bytes = mctk_nbt::to_bytes(&NamedTag { name: String::new(), tag: Tag::Compound(player) }, Flavor::Java).unwrap();
        let archive = SaveArchive::new(10, vec![ArchiveEntry::new("players/2535412345678901.dat", bytes, 0)], false);
        let save = ConsoleSave { platform: Platform::Xbox360, archive, source: target.clone(), gamedata_compressed: false };
        std::fs::write(&target, save.encode().unwrap()).unwrap();
        let found = owners(&target, Platform::Xbox360);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].file.as_str(), found[0].name.as_str(), found[0].privileges), ("players/2535412345678901.dat", "Gamer", 129552));
        assert!(owners(&target, Platform::Ps3).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}
