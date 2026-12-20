//! A save of one console as a save of another (Xbox 360, PlayStation 3, Wii U). The three keep the world the
//! same way, so nothing is converted: chunks are compressed the other console's way, the game rules packed
//! its way, and a player file takes the name of an account on it. Everything else is carried as it is.

use std::path::Path;
use std::sync::atomic::Ordering;

use mctk_console::{ArchiveEntry, ConsoleRegion, ConsoleRegionBuilder, ConsoleSave, Platform, RawConsoleChunk, SaveArchive};
use mctk_nbt::{Flavor, Tag};

use crate::console_player::{Owner, owners};
use crate::java_items::{Notes, s};
use crate::options::Progress;
use crate::Error;

#[derive(Debug, Default)]
pub struct Moved {
    pub chunks: usize,
    /// Player files given to an account of the other console.
    pub players: usize,
    pub notes: Notes,
}

fn is_player(name: &str) -> bool {
    mctk_console::is_player_entry(name)
}

/// The first `P_ffffffffffff_<user number>_.dat` (the emulator's machine) not in `taken`.
fn spare_ps3_file(taken: &std::collections::HashSet<String>) -> String {
    (1u32..).map(|n| format!("P_ffffffffffff_{n:08}_.dat")).find(|f| !taken.contains(f)).expect("a number is free")
}

/// A region with every chunk compressed for `platform`.
fn region(data: &[u8], platform: Platform, progress: &Progress) -> Result<(Vec<u8>, usize), Error> {
    let old = ConsoleRegion::parse(data.to_vec())?;
    let coords: Vec<(usize, usize)> = old.chunks().collect();
    let codec = platform.chunk_codec();
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get());
    let per = coords.len().div_ceil(workers).max(1);
    let done = std::thread::scope(|scope| {
        let old = &old;
        let handles: Vec<_> = coords
            .chunks(per)
            .map(|batch| {
                scope.spawn(move || {
                    batch
                        .iter()
                        .map(|&(x, z)| {
                            let chunk = old
                                .raw_chunk(x, z)?
                                .map(|c| {
                                    // UMT writes the Version 12 layout on all three consoles (seen in a capture of it), so a
                                    // chunk of the older layout is re-encoded. The layout is told from the bytes: most
                                    // Version 12 chunks in genuine saves do not have the record's bit 30 set.
                                    if !c.v12_layout && !mctk_console::is_v12(&c.decompress()?) {
                                        RawConsoleChunk::encode_v12(&c.nbt()?, codec, c.timestamp)
                                    } else {
                                        c.recompressed(codec)
                                    }
                                })
                                .transpose()?;
                            progress.chunks_done.fetch_add(1, Ordering::Relaxed);
                            Ok::<_, mctk_console::Error>((x, z, chunk))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().expect("worker")).collect::<Vec<_>>()
    });
    let mut out = ConsoleRegionBuilder::default();
    let mut count = 0;
    for r in done {
        let (x, z, chunk) = r?;
        count += usize::from(chunk.is_some());
        out.set(x, z, chunk);
    }
    Ok((out.build()?, count))
}

fn player_name(e: &ArchiveEntry) -> Option<String> {
    mctk_nbt::from_bytes(&e.data, Flavor::Java).ok().and_then(|t| t.tag.get("UUID").and_then(Tag::as_str).map(str::to_string))
}

/// Which player goes to which account: those of the same name first, the rest in order.
fn assign(players: &[&ArchiveEntry], mut found: Vec<Owner>) -> Vec<Option<Owner>> {
    let mut given: Vec<Option<Owner>> = players.iter().map(|_| None).collect();
    for by_name in [true, false] {
        for (i, player) in players.iter().enumerate() {
            if given[i].is_some() {
                continue;
            }
            let at = if by_name {
                let name = player_name(player);
                found.iter().position(|o| name.as_deref() == Some(o.name.as_str()))
            } else {
                (!found.is_empty()).then_some(0)
            };
            if let Some(at) = at {
                given[i] = Some(found.remove(at));
            }
        }
    }
    given
}

/// A PS3 `GAMEDATA` whose players are named after the accounts of `account_save` (a save of the user's own
/// console, as a folder or its `GAMEDATA`): the game only reads `P_<machine>_<user>_.dat` of its own console, so a
/// player under another name starts again at the spawn point. `None` when that save has no players to take
/// the names from, or `gamedata` has none to give them to. The rest of the save is carried as it is.
pub fn rename_ps3_players(gamedata: &[u8], account_save: &Path) -> Result<Option<(Vec<u8>, usize)>, Error> {
    let found = crate::console_player::owners_of(account_save, Platform::Ps3);
    if found.is_empty() {
        return Ok(None);
    }
    // `ConsoleSave` reads files, so the bytes pass through a folder of their own.
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!("mctk-rename-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir)?;
    let file = dir.join("GAMEDATA");
    std::fs::write(&file, gamedata)?;
    let opened = ConsoleSave::peek(&file);
    let _ = std::fs::remove_dir_all(&dir);
    let mut save = opened?;
    if save.platform != Platform::Ps3 {
        return Ok(None);
    }
    let players: Vec<&ArchiveEntry> = save.archive.entries.iter().filter(|e| is_player(&e.name)).collect();
    if players.is_empty() {
        return Ok(None);
    }
    let given = assign(&players, found);
    let mut by_old: std::collections::HashMap<String, Owner> = std::collections::HashMap::new();
    for (p, g) in players.iter().zip(given) {
        if let Some(owner) = g {
            by_old.insert(p.name.clone(), owner);
        }
    }
    let mut renamed = 0;
    let mut entries = Vec::with_capacity(save.archive.entries.len());
    for e in &save.archive.entries {
        match by_old.get(&e.name) {
            Some(owner) => {
                entries.push(give_to(e, owner)?);
                renamed += 1;
            }
            None => entries.push(e.clone()),
        }
    }
    save.archive.entries = entries;
    Ok(Some((save.encode()?, renamed)))
}

/// A player file under an account of the other console: the account's name and rights go in with it.
fn give_to(entry: &ArchiveEntry, owner: &Owner) -> Result<ArchiveEntry, Error> {
    let mut tree = mctk_nbt::from_bytes(&entry.data, Flavor::Java)?;
    if let Tag::Compound(player) = &mut tree.tag {
        player.insert("UUID".into(), s(&owner.name));
        player.insert("GamePrivileges".into(), Tag::Int(owner.privileges));
    }
    Ok(ArchiveEntry::new(owner.file.clone(), mctk_nbt::to_bytes(&tree, Flavor::Java)?, entry.timestamp))
}

/// Writes `save` to `file` as a save of `platform`. `accounts` is a folder of the user's saves of that console,
/// where the account a player file is named after is found.
pub fn console_to_console(save: &ConsoleSave, file: &Path, platform: Platform, accounts: Option<&Path>, progress: &Progress) -> Result<Moved, Error> {
    let consoles = [Platform::Xbox360, Platform::Ps3, Platform::WiiU];
    if !consoles.contains(&save.platform) || !consoles.contains(&platform) || save.archive.little {
        return Err(Error::Invalid("only Xbox 360, PlayStation 3 and Wii U saves move straight across".into()));
    }
    let total: usize = save.archive.regions().iter().filter_map(|r| ConsoleRegion::parse(r.3.data.clone()).ok()).map(|r| r.chunks().count()).sum();
    progress.chunks_total.fetch_add(total, Ordering::Relaxed);

    // Accounts of the other console: from the folder written into, else from the user's saves.
    let mut found = owners(file, platform);
    if found.is_empty()
        && let Some(folder) = accounts
    {
        found = owners(&folder.join("save"), platform);
    }
    if found.is_empty() && platform == Platform::Ps3 {
        found = vec![Owner::emulator()];
    }

    let players: Vec<&ArchiveEntry> = save.archive.entries.iter().filter(|e| is_player(&e.name)).collect();
    let name_of = player_name;
    let mut given = assign(&players, found);

    // The PS3 game only looks for `P_<machine>_<user>_.dat`: a player with no account of its own to take the name
    // of (more players than accounts found) gets the next user number of the emulator's machine, rather than
    // staying in a `players/<account number>.dat` the PS3 game has no use for. (Not tried on a console.)
    if platform == Platform::Ps3 {
        let mut taken: std::collections::HashSet<String> = given.iter().flatten().map(|o| o.file.clone()).collect();
        for (player, slot) in players.iter().zip(given.iter_mut()).filter(|(_, g)| g.is_none()) {
            let file = spare_ps3_file(&taken);
            taken.insert(file.clone());
            let emulator = Owner::emulator();
            *slot = Some(Owner { file, name: name_of(player).unwrap_or(emulator.name), privileges: emulator.privileges });
        }
    }

    let mut moved = Moved::default();
    let mut entries = Vec::new();
    let mut next_player = 0;
    for entry in &save.archive.entries {
        if is_player(&entry.name) {
            match &given[next_player] {
                Some(owner) => {
                    entries.push(give_to(entry, owner)?);
                    moved.players += 1;
                }
                None => {
                    moved.notes.add("a player kept under its old account: no save of an account for it was found (set the console's worlds folder in Settings)");
                    entries.push(entry.clone());
                }
            }
            next_player += 1;
            continue;
        }
        // Which maps belong to whom, written with the old console's account numbers. Dropped, not translated:
        // in a save the PS3 game wrote (RPCS3, `largeMapDataMappings.dat`, 80 bytes) every record carries the
        // PS3 account's own id (its `ffffffffffff` machine bytes), which an Xbox 360 gamertag number cannot be
        // turned into, so the game starts the file afresh. The maps themselves (`map_N.dat`) are kept.
        if entry.name.ends_with("apDataMappings.dat") {
            continue;
        }
        let data = if entry.name.ends_with(".mcr") && !entry.data.is_empty() {
            let (data, count) = region(&entry.data, platform, progress)?;
            moved.chunks += count;
            data
        } else if mctk_console::is_grf(&entry.data) {
            mctk_console::grf_for_platform(&entry.data, platform)?
        } else {
            entry.data.clone()
        };
        entries.push(ArchiveEntry::new(entry.name.clone(), data, entry.timestamp));
    }

    // Archive version 10 on every console, as UMT writes it (its Wii U, PS3 and Xbox 360 saves all say 10).
    let version = 10;
    let mut archive = SaveArchive::new(version, entries, false);
    archive.original_version = save.archive.original_version.min(version);
    let out = ConsoleSave { platform, archive, source: file.to_path_buf(), gamedata_compressed: platform == Platform::Ps3 };
    std::fs::write(file, out.encode()?)?;
    Ok(moved)
}

#[cfg(test)]
mod tests {
    use mctk_console::{ArchiveEntry, ConsoleSave, Platform, SaveArchive};
    use mctk_nbt::{Compound, Flavor, NamedTag, Tag};

    use crate::java_items::s;

    /// Every player of an Xbox 360 world arrives in the PS3 save under a name the PS3 game reads, none lost.
    #[test]
    fn every_player_of_an_xbox_save_is_kept_on_the_ps3() {
        let player = |name: &str| {
            let c = Compound::from([("UUID".to_string(), s(name)), ("Health".to_string(), Tag::Float(20.0))]);
            mctk_nbt::to_bytes(&NamedTag { name: String::new(), tag: Tag::Compound(c) }, Flavor::Java).unwrap()
        };
        let entries = ["Ann", "Bob", "Cy"].iter().enumerate().map(|(i, n)| ArchiveEntry::new(format!("players/{}.dat", 1000 + i), player(n), 0)).collect();
        let save = ConsoleSave { platform: Platform::Xbox360, archive: SaveArchive::new(10, entries, false), source: "savegame.dat".into(), gamedata_compressed: false };
        // Two folders deep, so that no other save is looked at for accounts.
        let root = std::env::temp_dir().join(format!("mctk-x2p-{}", std::process::id()));
        let out = root.join("a").join("b");
        std::fs::create_dir_all(&out).unwrap();
        let file = out.join("GAMEDATA");
        let moved = super::console_to_console(&save, &file, Platform::Ps3, None, &crate::options::Progress::default()).unwrap();
        assert_eq!(moved.players, 3);
        let back = ConsoleSave::peek(&file).unwrap();
        let mut names: Vec<_> = back.archive.entries.iter().map(|e| e.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["P_ffffffffffff_00000001_.dat", "P_ffffffffffff_00000002_.dat", "P_ffffffffffff_00000003_.dat"]);
        assert!(back.archive.entries.iter().all(|e| mctk_console::is_player_entry(&e.name)));
        let _ = std::fs::remove_dir_all(root);
    }

    /// A world converted before its account was known takes the console's own player file names afterwards.
    #[test]
    fn players_take_the_names_of_the_console_accounts_of_a_save() {
        let player = |name: &str| {
            let c = Compound::from([("UUID".to_string(), s(name)), ("Health".to_string(), Tag::Float(20.0))]);
            mctk_nbt::to_bytes(&NamedTag { name: String::new(), tag: Tag::Compound(c) }, Flavor::Java).unwrap()
        };
        let make = |files: &[(&str, &str)]| {
            let entries = files.iter().map(|(f, n)| ArchiveEntry::new(f.to_string(), player(n), 0)).collect();
            ConsoleSave { platform: Platform::Ps3, archive: SaveArchive::new(11, entries, false), source: "GAMEDATA".into(), gamedata_compressed: true }
        };
        let root = std::env::temp_dir().join(format!("mctk-rename-test-{}", std::process::id()));
        let real = root.join("real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("GAMEDATA"), make(&[("P_a8e3eeafa861_00000085_.dat", "Justin")]).encode().unwrap()).unwrap();

        let mine = make(&[("P_ffffffffffff_00000001_.dat", "*User"), ("P_ffffffffffff_00000002_.dat", "Pal")]).encode().unwrap();
        let (out, renamed) = super::rename_ps3_players(&mine, &real).unwrap().unwrap();
        assert_eq!(renamed, 1);
        let dir = root.join("out");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("GAMEDATA"), out).unwrap();
        let back = ConsoleSave::peek(&dir).unwrap();
        let names: Vec<_> = back.archive.entries.iter().map(|e| e.name.as_str()).collect();
        // The first player has the console's account; the one with none keeps the name it had.
        assert_eq!(names, ["P_a8e3eeafa861_00000085_.dat", "P_ffffffffffff_00000002_.dat"]);
        assert_eq!(back.archive.version, 11);
        // A save with no account to take names from changes nothing.
        assert!(super::rename_ps3_players(&mine, &root.join("nothing")).unwrap().is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn extra_players_get_the_next_free_ps3_user_number() {
        let mut taken = std::collections::HashSet::new();
        taken.insert(crate::console_player::DEFAULT_FILE.to_string());
        assert_eq!(super::spare_ps3_file(&taken), "P_ffffffffffff_00000002_.dat");
        taken.insert("P_ffffffffffff_00000002_.dat".into());
        assert_eq!(super::spare_ps3_file(&taken), "P_ffffffffffff_00000003_.dat");
    }
}
