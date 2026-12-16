//! Saving straight into the Xenia Canary emulator. It keeps a save as a folder holding `savegame.dat`, under the
//! profile it belongs to, with a header beside it (in `Headers`) without which the game does not list it:
//!
//! `content/<XUID>/584111F7/00000001/<name>.bin/savegame.dat`
//! `content/<XUID>/584111F7/Headers/00000001/<name>.bin.header`

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mctk_nbt::{Flavor, Tag};

use crate::ps3_crypto::sha1;
use crate::{ArchiveEntry, Error, PACKAGE_HEADER, PackageDetails, SaveArchive, compress_xbox360, decompress_xbox360, new_package};

/// A header is the start of a package, then the save's folder name, padded to this.
const HEADER_LEN: usize = 0xA000;
/// The key a retail console's (and Xenia's) `Account` files are sealed with.
const ACCOUNT_KEY: [u8; 16] = [0xE1, 0xBC, 0x15, 0x9C, 0x73, 0xB1, 0xEA, 0xE9, 0xAB, 0x31, 0x70, 0xF3, 0xAD, 0x47, 0xEB, 0xF3];
const MINECRAFT: &str = "584111F7";

/// A profile of the emulator's.
#[derive(Clone, Debug, PartialEq)]
pub struct XeniaProfile {
    pub xuid: [u8; 8],
    /// The gamertag, when its `Account` file could be read.
    pub name: Option<String>,
}

impl XeniaProfile {
    /// The XUID as the emulator writes it.
    pub fn id(&self) -> String {
        self.xuid.iter().map(|b| format!("{b:02X}")).collect()
    }
}

/// Whether the emulator is in this folder.
pub fn is_xenia_folder(folder: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(folder) else { return false };
    entries.flatten().any(|e| {
        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
        name.starts_with("xenia") && name.ends_with(".exe")
    })
}

/// The first folder holding the emulator among the places it is usually unpacked to: each of `places`, and the
/// folders directly in them.
pub fn find_xenia(places: &[PathBuf]) -> Option<PathBuf> {
    for place in places {
        if is_xenia_folder(place) {
            return Some(place.clone());
        }
        let Ok(entries) = std::fs::read_dir(place) else { continue };
        let mut folders: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir() && is_xenia_folder(p)).collect();
        folders.sort();
        if let Some(found) = folders.into_iter().next() {
            return Some(found);
        }
    }
    None
}

/// A quoted setting of the emulator's config file that is not empty.
fn setting(config: &str, key: &str) -> Option<String> {
    let line = config.lines().find(|l| l.split('=').next().is_some_and(|k| k.trim() == key))?;
    let value = line.split_once('=')?.1.split('"').nth(1)?;
    (!value.is_empty()).then(|| value.replace("\\\\", "\\"))
}

/// Where the emulator in `folder` keeps saves: what its config says, else `content` beside it, else the one in
/// `documents`.
pub fn xenia_content(folder: &Path, documents: Option<&Path>) -> PathBuf {
    let config = ["xenia-canary.config.toml", "xenia.config.toml"].iter().find_map(|f| std::fs::read_to_string(folder.join(f)).ok()).unwrap_or_default();
    let storage = setting(&config, "storage_root").map(|s| folder.join(s));
    if let Some(content) = setting(&config, "content_root") {
        return storage.as_deref().unwrap_or(folder).join(content);
    }
    if let Some(storage) = storage {
        return storage.join("content");
    }
    let beside = folder.join("content");
    match documents.map(|d| d.join("Xenia").join("content")) {
        Some(other) if !beside.is_dir() && other.is_dir() => other,
        _ => beside,
    }
}

/// The gamertag in an `Account` file: a 16 byte HMAC, then the rest under RC4.
fn gamertag(file: &[u8]) -> Option<String> {
    let (seal, sealed) = file.split_at_checked(16)?;
    let key = hmac_sha1(&ACCOUNT_KEY, seal);
    let mut s: [u8; 256] = std::array::from_fn(|i| i as u8);
    let mut j = 0u8;
    for i in 0..256 {
        j = j.wrapping_add(s[i]).wrapping_add(key[i % 16]);
        s.swap(i, j as usize);
    }
    let (mut i, mut j) = (0u8, 0u8);
    let plain: Vec<u8> = sealed
        .iter()
        .map(|c| {
            i = i.wrapping_add(1);
            j = j.wrapping_add(s[i as usize]);
            s.swap(i as usize, j as usize);
            c ^ s[s[i as usize].wrapping_add(s[j as usize]) as usize]
        })
        .collect();
    if hmac_sha1(&ACCOUNT_KEY, &plain)[..16] != *seal {
        return None;
    }
    // Eight bytes of noise and eight of flags, then the name.
    let units = plain.get(16..48)?.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).take_while(|&c| c != 0);
    Some(char::decode_utf16(units).map(|c| c.unwrap_or('?')).collect::<String>()).filter(|n| !n.is_empty())
}

fn hmac_sha1(key: &[u8; 16], data: &[u8]) -> [u8; 20] {
    let pad = |with: u8| {
        let mut block = [with; 64];
        for (b, k) in block.iter_mut().zip(key) {
            *b ^= k;
        }
        block.to_vec()
    };
    let mut inner = pad(0x36);
    inner.extend_from_slice(data);
    let mut outer = pad(0x5C);
    outer.extend_from_slice(&sha1(&inner));
    sha1(&outer)
}

/// The profiles under a content folder.
pub fn xenia_profiles(content: &Path) -> Vec<XeniaProfile> {
    let Ok(entries) = std::fs::read_dir(content) else { return Vec::new() };
    let mut found: Vec<XeniaProfile> = entries
        .flatten()
        .filter_map(|e| {
            let id = e.file_name().to_str()?.to_string();
            let value = u64::from_str_radix(&id, 16).ok().filter(|&v| id.len() == 16 && v != 0)?;
            let account = std::fs::read(e.path().join("FFFE07D1").join("00010000").join(&id).join("Account")).ok()?;
            Some(XeniaProfile { xuid: value.to_be_bytes(), name: gamertag(&account) })
        })
        .collect();
    found.sort_by_key(|p| p.xuid);
    found
}

/// The folder of a profile's Minecraft saves.
pub fn xenia_saves(content: &Path, profile: &XeniaProfile) -> PathBuf {
    content.join(profile.id()).join(MINECRAFT).join("00000001")
}

/// `savegame` with a player file for the profile, which the game looks for by the account's number. A world
/// converted with other accounts, or saved on another console, has none: the player of the same gamertag, else
/// the first one, is copied to it. The files that are there stay.
fn for_profile(savegame: &[u8], profile: &XeniaProfile) -> Result<Vec<u8>, Error> {
    let mut archive = SaveArchive::parse(&decompress_xbox360(savegame)?)?;
    let own = format!("players/{}.dat", u64::from_be_bytes(profile.xuid));
    let players: Vec<&ArchiveEntry> = archive.entries.iter().filter(|e| e.name.starts_with("players/") && e.name.ends_with(".dat")).collect();
    if players.iter().any(|e| e.name == own) {
        return Ok(savegame.to_vec());
    }
    let named = |e: &&&ArchiveEntry| {
        let tree = mctk_nbt::from_bytes(&e.data, Flavor::Java).ok();
        tree.and_then(|t| t.tag.get("UUID").and_then(Tag::as_str).map(str::to_string)) == profile.name
    };
    let Some(player) = players.iter().find(named).or(players.first()) else { return Ok(savegame.to_vec()) };
    let mut tree = mctk_nbt::from_bytes(&player.data, Flavor::Java)?;
    if let (Tag::Compound(fields), Some(name)) = (&mut tree.tag, &profile.name) {
        fields.insert("UUID".into(), Tag::String(name.clone()));
    }
    let data = mctk_nbt::to_bytes(&tree, Flavor::Java)?;
    let entry = ArchiveEntry::new(own, data, player.timestamp);
    archive.entries.push(entry);
    Ok(compress_xbox360(&archive.encode()?))
}

/// `Save<year month day hour minute second>.bin`, as the game names them (in UTC).
fn save_name(seconds: u64) -> String {
    let (days, time) = (seconds / 86_400, seconds % 86_400);
    // The date of a day number (Howard Hinnant's `civil_from_days`).
    let z = days + 719_468;
    let (era, of_era) = (z / 146_097, z % 146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!("Save{year:04}{month:02}{day:02}{:02}{:02}{:02}.bin", time / 3600, time / 60 % 60, time % 60)
}

/// Adds `savegame` to the profile's saves as a new one, which the game lists as `name` with `picture` (a PNG).
/// No save that is there is touched. Returns the folder written.
pub fn save_to_xenia(content: &Path, profile: &XeniaProfile, savegame: &[u8], name: &str, picture: Option<&[u8]>) -> Result<PathBuf, Error> {
    let savegame = &for_profile(savegame, profile)?;
    let details = PackageDetails { name: Some(name.to_string()), profile: Some(profile.xuid), ..Default::default() };
    let mut header = new_package(savegame, &details, picture)?;
    header.truncate(PACKAGE_HEADER);
    header.resize(HEADER_LEN, 0);

    let saves = xenia_saves(content, profile);
    let headers = content.join(profile.id()).join(MINECRAFT).join("Headers").join("00000001");
    let mut seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (folder, file) = loop {
        let file = save_name(seconds);
        if !saves.join(&file).exists() && !headers.join(format!("{file}.header")).exists() {
            break (saves.join(&file), file);
        }
        seconds += 1;
    };
    header[PACKAGE_HEADER..PACKAGE_HEADER + file.len()].copy_from_slice(file.as_bytes());
    std::fs::create_dir_all(&folder)?;
    std::fs::create_dir_all(&headers)?;
    std::fs::write(folder.join("savegame.dat"), savegame)?;
    // Last: the game lists a save by its header.
    std::fs::write(headers.join(format!("{file}.header")), header)?;
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world(files: &[(&str, &[u8])]) -> Vec<u8> {
        let entries = files.iter().map(|(n, d)| ArchiveEntry::new(*n, d.to_vec(), 0)).collect();
        compress_xbox360(&SaveArchive::new(10, entries, false).encode().unwrap())
    }

    #[test]
    fn the_profile_gets_a_player() {
        let mine = XeniaProfile { xuid: 0xE030_0000_0000_0001u64.to_be_bytes(), name: Some("Me".into()) };
        let player = |name: &str| {
            let fields = [("UUID".to_string(), Tag::String(name.into()))].into_iter().collect();
            mctk_nbt::to_bytes(&mctk_nbt::NamedTag { name: String::new(), tag: Tag::Compound(fields) }, Flavor::Java).unwrap()
        };
        let other = player("Other");
        let out = for_profile(&world(&[("players/5.dat", &other)]), &mine).unwrap();
        let archive = SaveArchive::parse(&decompress_xbox360(&out).unwrap()).unwrap();
        let names: Vec<&str> = archive.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["players/5.dat", "players/16154411863377969153.dat"]);
        assert_eq!(archive.entries[1].data, player("Me"));
        // One that has it already is left as it is.
        assert_eq!(for_profile(&out, &mine).unwrap(), out);
    }

    #[test]
    fn save_names_are_dates() {
        assert_eq!(save_name(0), "Save19700101000000.bin");
        assert_eq!(save_name(1_797_408_000 + 3_723), "Save20261216090203.bin");
    }

    #[test]
    fn a_save_is_added_beside_the_others() {
        let content = std::env::temp_dir().join(format!("mctk-xenia-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&content);
        let profile = XeniaProfile { xuid: 0xE030_0000_0000_0001u64.to_be_bytes(), name: None };
        let (one, two) = (world(&[("level.dat", b"one")]), world(&[("level.dat", b"two")]));
        let first = save_to_xenia(&content, &profile, &one, "World", None).unwrap();
        let second = save_to_xenia(&content, &profile, &two, "World", None).unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(first.join("savegame.dat")).unwrap(), one);
        let file = second.file_name().unwrap().to_str().unwrap().to_string();
        let header = std::fs::read(content.join("E030000000000001/584111F7/Headers/00000001").join(format!("{file}.header"))).unwrap();
        assert_eq!(header.len(), HEADER_LEN);
        assert_eq!(&header[PACKAGE_HEADER..PACKAGE_HEADER + file.len()], file.as_bytes());
        let read = crate::package_details(&header).unwrap();
        assert_eq!((read.name.as_deref(), read.profile), (Some("World"), Some(profile.xuid)));
        std::fs::remove_dir_all(content).unwrap();
    }
}
