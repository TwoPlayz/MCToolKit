//! A save of one console as a save of another (Xbox 360, PlayStation 3, Wii U). The three keep the world the
//! same way, so nothing is converted: chunks are compressed the other console's way, the game rules packed
//! its way, and a player file takes the name of an account on it. Everything else is carried as it is.

use std::path::Path;
use std::sync::atomic::Ordering;

use mctk_console::{ArchiveEntry, ConsoleRegion, ConsoleRegionBuilder, ConsoleSave, Platform, SaveArchive};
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
    name.ends_with(".dat") && (name.starts_with("players/") || name.starts_with("P_"))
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
                            let chunk = old.raw_chunk(x, z)?.map(|c| c.recompressed(codec)).transpose()?;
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

    // Which player goes to which account: those of the same name first, the rest in order.
    let players: Vec<&ArchiveEntry> = save.archive.entries.iter().filter(|e| is_player(&e.name)).collect();
    let name_of = |e: &ArchiveEntry| mctk_nbt::from_bytes(&e.data, Flavor::Java).ok().and_then(|t| t.tag.get("UUID").and_then(Tag::as_str).map(str::to_string));
    let mut given: Vec<Option<Owner>> = players.iter().map(|_| None).collect();
    for by_name in [true, false] {
        for (i, player) in players.iter().enumerate() {
            if given[i].is_some() {
                continue;
            }
            let at = if by_name {
                let name = name_of(player);
                found.iter().position(|o| name.as_deref() == Some(o.name.as_str()))
            } else {
                (!found.is_empty()).then_some(0)
            };
            if let Some(at) = at {
                given[i] = Some(found.remove(at));
            }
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
        // Which maps belong to whom, written with the old console's account numbers.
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

    // The Xbox 360 and Wii U games stopped at save version 10; only the PS3 one went on.
    let version = if platform == Platform::Ps3 { save.archive.version } else { save.archive.version.min(10) };
    let mut archive = SaveArchive::new(version, entries, false);
    archive.original_version = save.archive.original_version.min(version);
    let out = ConsoleSave { platform, archive, source: file.to_path_buf(), gamedata_compressed: platform == Platform::Ps3 };
    std::fs::write(file, out.encode()?)?;
    Ok(moved)
}
