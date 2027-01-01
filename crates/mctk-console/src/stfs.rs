//! Xbox 360 content packages (STFS: files starting `CON `, `LIVE` or `PIRS`), the `.bin` files the console
//! writes to a USB stick. A Minecraft one holds `savegame.dat`.
//!
//! After the header come 4 KiB blocks, with a table of block hashes before every 170 data blocks. The table
//! entry of a block also names the block that follows it in its file. Packages the console may rewrite keep two
//! copies of every table and use one of them.

use std::path::{Path, PathBuf};

use crate::ps3_crypto::sha1;
use crate::xsign::KeyVault;
use crate::{Error, bad};

const BLOCK: usize = 0x1000;
/// Blocks listed by one table, and by one table of tables.
const PER_TABLE: usize = 0xAA;
const PER_LEVEL_1: usize = PER_TABLE * PER_TABLE;
const ENTRY: usize = 0x18;
const DIRECTORY_ENTRY: usize = 0x40;
/// "No block follows."
const END: u32 = 0x00FF_FFFF;

/// Whether the bytes start like a content package.
pub fn is_package(bytes: &[u8]) -> bool {
    matches!(bytes.get(..4), Some(b"CON " | b"LIVE" | b"PIRS"))
}

struct Package<'a> {
    bytes: &'a [u8],
    /// Where the first hash table starts.
    start: usize,
    /// 0 when the tables have one copy, 1 when they have two.
    copies: usize,
    separation: u8,
    allocated: usize,
}

impl Package<'_> {
    fn slice(&self, at: usize, len: usize) -> Result<&[u8], Error> {
        self.bytes.get(at..at + len).ok_or_else(|| bad("Xbox 360 package is cut short"))
    }

    fn block(&self, physical: usize) -> Result<&[u8], Error> {
        self.slice(self.start + physical * BLOCK, BLOCK)
    }

    /// Where data block `n` sits, counted in blocks from the first hash table.
    fn data_position(&self, n: usize) -> usize {
        let mut at = n + (((n + PER_TABLE) / PER_TABLE) << self.copies);
        if n >= PER_TABLE {
            at += ((n + PER_LEVEL_1) / PER_LEVEL_1) << self.copies;
        }
        if n >= PER_LEVEL_1 {
            at += 1 << self.copies;
        }
        at
    }

    /// Where the table listing data block `n` sits.
    fn table_position(&self, n: usize) -> usize {
        if n < PER_TABLE {
            return 0;
        }
        let step = [0xAB, 0xAC][self.copies];
        let mut at = (n / PER_TABLE) * step + (((n / PER_LEVEL_1) + 1) << self.copies);
        if n >= PER_LEVEL_1 {
            at += 1 << self.copies;
        }
        at
    }

    /// The position of the table of tables (there for packages over 170 blocks).
    fn level_1_position(&self, n: usize) -> usize {
        let step = [0xAB, 0xAC][self.copies];
        if n < PER_LEVEL_1 {
            step
        } else {
            (n / PER_LEVEL_1) * [0x718F, 0x723A][self.copies] + step + (1 << self.copies)
        }
    }

    /// The block after `n` in its file.
    fn next(&self, n: usize) -> Result<usize, Error> {
        let mut table = self.table_position(n);
        if self.copies == 1 {
            // Which of the two copies is current is kept one level up, for the top table in the header.
            let second = if self.allocated <= PER_TABLE {
                self.separation & 2 != 0
            } else {
                let top = self.level_1_position(n) + usize::from(self.separation & 2 != 0);
                self.block(top)?[(n / PER_TABLE % PER_TABLE) * ENTRY + 0x14] & 0x40 != 0
            };
            table += usize::from(second);
        }
        let entry = &self.block(table)?[(n % PER_TABLE) * ENTRY..][..ENTRY];
        Ok(u32::from_be_bytes([0, entry[0x15], entry[0x16], entry[0x17]]) as usize)
    }

    /// `len` bytes from the chain (or run) of blocks starting at `first`.
    fn read(&self, first: usize, len: usize, run: bool) -> Result<Vec<u8>, Error> {
        if len > self.bytes.len() {
            return Err(bad("Xbox 360 package names a file larger than itself"));
        }
        let mut out = Vec::with_capacity(len);
        let mut n = first;
        while out.len() < len {
            if n >= self.allocated {
                return Err(bad("Xbox 360 package names a block it does not have"));
            }
            let take = BLOCK.min(len - out.len());
            out.extend_from_slice(&self.block(self.data_position(n))?[..take]);
            if out.len() < len {
                n = if run { n + 1 } else { self.next(n)? };
            }
        }
        Ok(out)
    }
}

fn u24_le(b: &[u8]) -> usize {
    usize::from(b[0]) | usize::from(b[1]) << 8 | usize::from(b[2]) << 16
}

fn open(bytes: &[u8]) -> Result<Package<'_>, Error> {
    if !is_package(bytes) || bytes.len() < 0x1000 {
        return Err(bad("not an Xbox 360 content package"));
    }
    let header = u32::from_be_bytes(bytes[0x340..0x344].try_into().unwrap()) as usize;
    let start = header.checked_add(BLOCK - 1).ok_or_else(|| bad("Xbox 360 package header is damaged"))? / BLOCK * BLOCK;
    let separation = bytes[0x37B];
    Ok(Package {
        bytes,
        start,
        copies: usize::from(start != 0xB000 && separation & 1 == 0),
        separation,
        allocated: u32::from_be_bytes(bytes[0x395..0x399].try_into().unwrap()) as usize,
    })
}

/// The file called `name` in a package.
pub fn package_file(bytes: &[u8], name: &str) -> Result<Vec<u8>, Error> {
    let package = open(bytes)?;
    let tables = usize::from(u16::from_le_bytes([bytes[0x37C], bytes[0x37D]]));
    let listing = package.read(u24_le(&bytes[0x37E..0x381]), tables * BLOCK, false)?;
    for e in listing.chunks_exact(DIRECTORY_ENTRY) {
        let (length, folder) = (usize::from(e[0x28] & 0x3F), e[0x28] & 0x80 != 0);
        if folder || length == 0 || length > 0x28 || !e[..length].eq_ignore_ascii_case(name.as_bytes()) {
            continue;
        }
        let size = u32::from_be_bytes(e[0x34..0x38].try_into().unwrap()) as usize;
        return package.read(u24_le(&e[0x2F..0x32]), size, e[0x28] & 0x40 != 0);
    }
    Err(bad(format!("this Xbox 360 package holds no {name} (it is not a Minecraft world)")))
}

/// The package with `data` as its file called `name`. Its files are laid out afresh and every hash is made again.
/// The console's signature over the header is not (see [`KeyVault::resign`]): unsigned, emulators and modified
/// consoles take the result, a retail console does not.
pub fn replace_file(bytes: &[u8], name: &str, data: &[u8]) -> Result<Vec<u8>, Error> {
    let package = open(bytes)?;
    let tables = usize::from(u16::from_le_bytes([bytes[0x37C], bytes[0x37D]]));
    let mut listing = package.read(u24_le(&bytes[0x37E..0x381]), tables * BLOCK, false)?;
    // The blocks in their new order: the file list, then each file in one run.
    let mut blocks = listing.clone();
    let mut next: Vec<u32> = (1..=tables as u32).collect();
    if let Some(last) = next.last_mut() {
        *last = END;
    }
    let mut replaced = false;
    for e in listing.chunks_exact_mut(DIRECTORY_ENTRY) {
        let (length, folder) = (usize::from(e[0x28] & 0x3F), e[0x28] & 0x80 != 0);
        if folder || length == 0 || length > 0x28 {
            continue;
        }
        let size = u32::from_be_bytes(e[0x34..0x38].try_into().unwrap()) as usize;
        let content = if e[..length].eq_ignore_ascii_case(name.as_bytes()) {
            replaced = true;
            data.to_vec()
        } else {
            package.read(u24_le(&e[0x2F..0x32]), size, e[0x28] & 0x40 != 0)?
        };
        let (first, count) = (next.len(), content.len().div_ceil(BLOCK));
        next.extend((first + 1..=first + count).map(|n| n as u32));
        if count > 0 {
            next[first + count - 1] = END;
        }
        blocks.extend_from_slice(&content);
        blocks.resize(next.len() * BLOCK, 0);
        e[0x28] |= 0x40;
        for (at, value) in [(0x29, count), (0x2C, count), (0x2F, first)] {
            e[at..at + 3].copy_from_slice(&(value as u32).to_le_bytes()[..3]);
        }
        e[0x34..0x38].copy_from_slice(&(content.len() as u32).to_be_bytes());
    }
    if !replaced {
        return Err(bad(format!("this Xbox 360 package holds no {name} (it is not a Minecraft world)")));
    }
    let total = next.len();
    if total > PER_LEVEL_1 {
        return Err(bad("the world is too large for an Xbox 360 package"));
    }
    blocks[..listing.len()].copy_from_slice(&listing);

    let start = package.start;
    let mut out = bytes.get(..start).ok_or_else(|| bad("Xbox 360 package is cut short"))?.to_vec();
    out.resize(start + (package.data_position(total - 1) + 1) * BLOCK, 0);
    for (n, block) in blocks.chunks_exact(BLOCK).enumerate() {
        let at = start + package.data_position(n) * BLOCK;
        out[at..at + BLOCK].copy_from_slice(block);
    }
    // A table goes into each of its copies, so either is right.
    let put = |out: &mut Vec<u8>, position: usize, table: &[u8]| {
        for copy in 0..=package.copies {
            let at = start + (position + copy) * BLOCK;
            out[at..at + BLOCK].copy_from_slice(table);
        }
    };
    let mut top = [0u8; 20];
    let mut level_1 = vec![0u8; BLOCK];
    for (group, hashed) in next.chunks(PER_TABLE).enumerate() {
        let mut table = vec![0u8; BLOCK];
        for (k, &following) in hashed.iter().enumerate() {
            let n = group * PER_TABLE + k;
            let entry = &mut table[k * ENTRY..][..ENTRY];
            entry[..20].copy_from_slice(&sha1(&blocks[n * BLOCK..][..BLOCK]));
            entry[0x14..].copy_from_slice(&(0x8000_0000 | following).to_be_bytes());
        }
        put(&mut out, package.table_position(group * PER_TABLE), &table);
        top = sha1(&table);
        // The table of tables: each one's hash and how many of its blocks are free.
        let entry = &mut level_1[group * ENTRY..][..ENTRY];
        entry[..20].copy_from_slice(&top);
        entry[0x14..].copy_from_slice(&(0x8000_0000 | (PER_TABLE - hashed.len()) as u32).to_be_bytes());
    }
    if total > PER_TABLE {
        level_1[0xFF0..0xFF4].copy_from_slice(&(total as u32).to_be_bytes());
        put(&mut out, package.level_1_position(0), &level_1);
        top = sha1(&level_1);
    }

    out[0x37B] &= !2; // the first copy of the top table
    out[0x37E..0x381].fill(0); // the file list is in the first block now (the console moves it about in its own)
    out[0x381..0x395].copy_from_slice(&top);
    out[0x395..0x399].copy_from_slice(&(total as u32).to_be_bytes());
    out[0x399..0x39D].fill(0); // no free blocks
    let header = sha1(&out[0x344..start]);
    out[0x32C..0x340].copy_from_slice(&header);
    Ok(out)
}

/// What the console records about a saved game apart from its files: the name it lists it by, and the profile,
/// storage device and console it belongs to. `None` leaves what a package has.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct PackageDetails {
    pub name: Option<String>,
    pub profile: Option<[u8; 8]>,
    pub device: Option<[u8; 20]>,
    pub console: Option<[u8; 5]>,
}

const CONSOLE_ID: usize = 0x36C;
const PROFILE_ID: usize = 0x371;
const DEVICE_ID: usize = 0x3FD;
const DISPLAY_NAME: usize = 0x411;
const TITLE_NAME: usize = 0x1691;
const NAME_BYTES: usize = 0x80;
const PICTURE_ROOM: usize = 0x4000;
const MINECRAFT_TITLE: u32 = 0x5841_11F7;

/// The details of any package: a saved game, or a profile (whose identifiers a save can be given). `header` is
/// its first 0x1000 bytes or more.
pub fn package_details(header: &[u8]) -> Result<PackageDetails, Error> {
    if !is_package(header) || header.len() < 0x1000 {
        return Err(bad("not an Xbox 360 package"));
    }
    fn id<const N: usize>(header: &[u8], at: usize) -> Option<[u8; N]> {
        let id: [u8; N] = header[at..at + N].try_into().ok()?;
        (id != [0; N]).then_some(id)
    }
    let units = header[DISPLAY_NAME..DISPLAY_NAME + NAME_BYTES].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).take_while(|&c| c != 0);
    let name: String = char::decode_utf16(units).map(|c| c.unwrap_or('?')).collect();
    Ok(PackageDetails {
        name: (!name.is_empty()).then_some(name),
        profile: id(header, PROFILE_ID),
        device: id(header, DEVICE_ID),
        console: id(header, CONSOLE_ID),
    })
}

fn put_text(header: &mut [u8], at: usize, text: &str) {
    header[at..at + NAME_BYTES].fill(0);
    // (The last unit stays zero.)
    for (slot, unit) in header[at..at + NAME_BYTES - 2].chunks_exact_mut(2).zip(text.encode_utf16()) {
        slot.copy_from_slice(&unit.to_be_bytes());
    }
}

/// The hash of the header, after a change to it.
pub(crate) fn hash_header(package: &mut [u8]) -> Result<(), Error> {
    let size = package.get(0x340..0x344).map(|b| u32::from_be_bytes(b.try_into().unwrap()) as usize).unwrap_or(0);
    let end = size.saturating_add(0xFFF) / BLOCK * BLOCK;
    if end <= 0x1000 || end > package.len() {
        return Err(bad("Xbox 360 package header is damaged"));
    }
    let hash = sha1(&package[0x344..end]);
    package[0x32C..0x340].copy_from_slice(&hash);
    Ok(())
}

fn apply(package: &mut [u8], details: &PackageDetails) -> Result<(), Error> {
    if package.len() < PACKAGE_HEADER {
        return Err(bad("Xbox 360 package is cut short"));
    }
    if let Some(name) = &details.name {
        put_text(package, DISPLAY_NAME, name);
    }
    if let Some(id) = details.profile {
        package[PROFILE_ID..PROFILE_ID + 8].copy_from_slice(&id);
    }
    if let Some(id) = details.device {
        package[DEVICE_ID..DEVICE_ID + 20].copy_from_slice(&id);
    }
    if let Some(id) = details.console {
        package[CONSOLE_ID..CONSOLE_ID + 5].copy_from_slice(&id);
    }
    hash_header(package)
}

/// A new Minecraft saved game holding `savegame`, with `picture` (a PNG) as the console's picture of it.
pub fn new_package(savegame: &[u8], details: &PackageDetails, picture: Option<&[u8]>) -> Result<Vec<u8>, Error> {
    // A package with an empty `savegame.dat`: the header, both copies of the one hash table, the file list.
    let start = PACKAGE_HEADER.div_ceil(BLOCK) * BLOCK;
    let mut p = vec![0u8; start + 3 * BLOCK];
    let mut put = |at: usize, bytes: &[u8]| p[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, b"CON ");
    put(0x22C, &[0xFF; 8]); // anyone may use it
    put(0x340, &(PACKAGE_HEADER as u32).to_be_bytes());
    put(0x344, &1u32.to_be_bytes()); // a saved game
    put(0x348, &2u32.to_be_bytes());
    put(0x360, &MINECRAFT_TITLE.to_be_bytes());
    put(0x379, &[0x24, 0, 0, 1, 0]);
    put(0x395, &1u32.to_be_bytes()); // one block: the file list
    put(0x1711, &[0x40]); // may be moved between consoles and profiles
    if let Some(picture) = picture.filter(|p| !p.is_empty() && p.len() <= PICTURE_ROOM) {
        put(0x1712, &(picture.len() as u32).to_be_bytes());
        put(0x171A, picture);
    }
    for copy in 0..2 {
        put(start + copy * BLOCK + 0x14, &(0x8000_0000 | END).to_be_bytes());
    }
    let entry = start + 2 * BLOCK;
    put(entry, b"savegame.dat");
    put(entry + 0x28, &[0x40 | 12]);
    put(entry + 0x32, &[0xFF, 0xFF]); // in the root
    put_text(&mut p, TITLE_NAME, "Minecraft");
    let mut out = replace_file(&p, "savegame.dat", savegame)?;
    apply(&mut out, details)?;
    Ok(out)
}

/// Saves `savegame` as the package at `path`: into the package already there, which is kept beside it
/// (`..._MCTBackup_<date>_<time>`, at every save), or as a new one (with `picture`). Signed with `keys` when there
/// are some; a console identifier the details do not give is then the keyvault's.
pub fn write_package(path: &Path, savegame: &[u8], details: &PackageDetails, picture: Option<&[u8]>, keys: Option<&KeyVault>) -> Result<(), Error> {
    // (One that is there but cannot be read is not written over.)
    let there = match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        there => Some(there?),
    };
    let mut new = match there.as_ref().filter(|b| is_package(b)) {
        Some(old) => {
            let mut new = replace_file(old, "savegame.dat", savegame)?;
            apply(&mut new, details)?;
            new
        }
        None => new_package(savegame, details, picture)?,
    };
    if let Some(keys) = keys {
        keys.resign(&mut new, details.console.is_some())?;
    }
    if package_file(&new, "savegame.dat")? != savegame {
        return Err(bad("the new package did not read back; the old one is left alone"));
    }
    // (Of any file that is there, whether it is a package or not.)
    if let Some(there) = &there {
        std::fs::write(crate::fresh_backup_path(path, "_MCTBackup"), there)?;
    }
    mctk_nbt::write_whole(path, new)?;
    Ok(())
}
/// Where packages' saves are unpacked to: nothing is written beside a world that has only been opened.
fn unpack_root() -> PathBuf {
    std::env::temp_dir().join("mctk-packages")
}

/// In the folder a package's saves are unpacked to, the file naming the package.
const UNPACKED_FROM: &str = "package.txt";

/// The package a `savegame.dat` in the temporary folder was unpacked from (see [`extract_savegame`]). It may be gone by now.
pub fn unpacked_from(savegame: &Path) -> Option<PathBuf> {
    let of_package = savegame.parent()?.parent()?;
    if of_package.parent()? != unpack_root() {
        return None;
    }
    let named = std::fs::read_to_string(of_package.join(UNPACKED_FROM)).ok()?;
    Some(PathBuf::from(named))
}

/// The package a `savegame.dat` was taken out of: the one it was unpacked from, else the one its folder is
/// named after, beside that folder.
pub fn package_of(savegame: &Path) -> Option<PathBuf> {
    if let Some(package) = unpacked_from(savegame) {
        return Some(package).filter(|p| p.is_file());
    }
    let folder = savegame.parent()?;
    let name = folder.file_name()?.to_str()?;
    // A later copy's folder is "<name> (n)".
    let name = match name.rsplit_once(" (") {
        Some((stem, n)) if n.strip_suffix(')').is_some_and(|n| n.parse::<u32>().is_ok()) => stem,
        _ => name,
    };
    let mut found = std::fs::read_dir(folder.parent()?).ok()?.flatten().map(|e| e.path()).filter(|p| {
        let mut magic = [0u8; 4];
        p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case(name))
            && std::fs::File::open(p).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic)).is_ok()
            && is_package(&magic)
    });
    found.next()
}

/// The name the console shows for the package.
pub fn package_name(bytes: &[u8]) -> Option<String> {
    let raw = bytes.get(0x411..0x491)?;
    let units: Vec<u16> = raw.chunks_exact(2).map(|p| u16::from_be_bytes([p[0], p[1]])).take_while(|&u| u != 0).collect();
    Some(String::from_utf16_lossy(&units)).filter(|n| !n.trim().is_empty())
}

/// How much of a package's start holds its header, names and pictures.
pub const PACKAGE_HEADER: usize = 0x971A;

/// The picture the console shows for the package (for a Minecraft one, the world's), as PNG bytes. Only the
/// first [`PACKAGE_HEADER`] bytes of the package are needed.
pub fn package_picture(bytes: &[u8]) -> Option<&[u8]> {
    let len = u32::from_be_bytes(bytes.get(0x1712..0x1716)?.try_into().unwrap()) as usize;
    let png = bytes.get(0x171A..0x171A + len.min(0x4000))?;
    png.starts_with(b"\x89PNG").then_some(png)
}

/// Puts the `savegame.dat` of the package at `path` in a folder named after it, in the system's temporary
/// folder, and returns the file. A copy already there is reused; one that differs (edited since, and not put
/// back into the package) is left alone and a numbered folder is used instead.
pub fn extract_savegame(path: &Path) -> Result<PathBuf, Error> {
    let package = std::fs::read(path)?;
    let data = package_file(&package, "savegame.dat")?;
    // The world's picture goes beside its save, as icon.png.
    let picture = |folder: &Path| -> Result<(), Error> {
        match package_picture(&package) {
            Some(png) if !folder.join("icon.png").exists() => Ok(std::fs::write(folder.join("icon.png"), png)?),
            _ => Ok(()),
        }
    };
    let full = std::path::absolute(path)?;
    let mut hash = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(&full, &mut hash);
    let into = unpack_root().join(format!("{:016x}", std::hash::Hasher::finish(&hash)));
    std::fs::create_dir_all(&into)?;
    std::fs::write(into.join(UNPACKED_FROM), full.to_string_lossy().as_bytes())?;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Xbox 360 world");
    for n in 1..1000 {
        let folder = into.join(if n == 1 && path.extension().is_some() { stem.to_string() } else { format!("{stem} ({n})") });
        let target = folder.join("savegame.dat");
        match std::fs::read(&target) {
            Ok(there) if there == data => {
                picture(&folder)?;
                return Ok(target);
            }
            Ok(_) => continue,
            Err(_) if folder.is_file() => continue,
            Err(_) => {
                std::fs::create_dir_all(&folder)?;
                std::fs::write(&target, &data)?;
                picture(&folder)?;
                return Ok(target);
            }
        }
    }
    Err(bad("too many extracted copies of this package"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_a_package_writes_nothing_beside_it() {
        let folder = std::env::temp_dir().join(format!("mctk-unpack-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let package = folder.join("A World.bin");
        let details = PackageDetails { name: None, profile: None, device: None, console: None };
        std::fs::write(&package, new_package(&[7; 100], &details, None).unwrap()).unwrap();
        let save = extract_savegame(&package).unwrap();
        assert_eq!(std::fs::read(&save).unwrap(), [7; 100]);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        assert_eq!(package_of(&save), Some(std::path::absolute(&package).unwrap()));
        // Unchanged, the same copy is used again.
        assert_eq!(extract_savegame(&package).unwrap(), save);
        // Gone, there is nothing to put it back into, but where it came from is known still.
        std::fs::remove_file(&package).unwrap();
        assert_eq!((package_of(&save), unpacked_from(&save)), (None, Some(std::path::absolute(&package).unwrap())));
        let _ = std::fs::remove_dir_all(save.parent().unwrap().parent().unwrap());
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// What is in the place of a new package is kept as a backup, also when it is none itself. One that cannot be read stays.
    #[test]
    fn a_file_in_the_place_of_a_package_is_kept() {
        let folder = std::env::temp_dir().join(format!("mctk-package-place-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let (package, details) = (folder.join("A World.bin"), PackageDetails { name: None, profile: None, device: None, console: None });
        std::fs::write(&package, b"something else").unwrap();
        write_package(&package, &[7; 100], &details, None, None).unwrap();
        assert_eq!(package_file(&std::fs::read(&package).unwrap(), "savegame.dat").unwrap(), [7; 100]);
        let kept: Vec<_> = std::fs::read_dir(&folder).unwrap().flatten().map(|e| e.path()).filter(|p| *p != package).collect();
        assert!(kept.len() == 1 && std::fs::read(&kept[0]).unwrap() == b"something else");
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // (Written it could be, but not read.)
            let there = std::fs::read(&package).unwrap();
            let held = std::fs::OpenOptions::new().read(true).share_mode(2).open(&package).unwrap();
            assert!(write_package(&package, &[8; 100], &details, None, None).is_err());
            drop(held);
            assert!(std::fs::read(&package).unwrap() == there);
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The console writes the list of a package's files into another block each time it saves.
    #[test]
    fn a_package_whose_list_is_not_in_its_first_block_is_written_back() {
        let details = PackageDetails { name: None, profile: None, device: None, console: None };
        let mut old = new_package(&[7; BLOCK + 5], &details, None).unwrap();
        // Three blocks: the list, then the file. The first and the last change places.
        let at = |n: usize| PACKAGE_HEADER.div_ceil(BLOCK) * BLOCK + (2 + n) * BLOCK;
        let (first, last) = (old[at(0)..][..BLOCK].to_vec(), old[at(2)..][..BLOCK].to_vec());
        old[at(0)..][..BLOCK].copy_from_slice(&last);
        old[at(2)..][..BLOCK].copy_from_slice(&first);
        old[at(2) + 0x28] = 12;
        old[0x37E] = 2;
        for copy in 0..2 {
            let table = at(0) - (2 - copy) * BLOCK;
            for (n, next) in [(0, END), (1, 0), (2, END)] {
                old[table + n * ENTRY + 0x14..][..4].copy_from_slice(&(0x8000_0000 | next).to_be_bytes());
            }
        }
        assert_eq!(package_file(&old, "savegame.dat").unwrap(), [7; BLOCK + 5]);
        for data in [vec![9; 10], vec![9; BLOCK * 200]] {
            assert_eq!(package_file(&replace_file(&old, "savegame.dat", &data).unwrap(), "savegame.dat").unwrap(), data);
        }
    }

    #[test]
    fn a_file_comes_out_of_a_package() {
        // A read-only package: header to 0xB000, one hash table, the file list, then two data blocks chained.
        let mut bytes = vec![0u8; 0xB000 + 4 * BLOCK];
        bytes[..4].copy_from_slice(b"LIVE");
        bytes[0x340..0x344].copy_from_slice(&0xAD0Eu32.to_be_bytes());
        bytes[0x37C] = 1; // one block of file list, block 0
        bytes[0x395..0x399].copy_from_slice(&3u32.to_be_bytes());
        let size = BLOCK + 5;
        let entry = 0xC000;
        bytes[entry..entry + 12].copy_from_slice(b"savegame.dat");
        bytes[entry + 0x28] = 12;
        bytes[entry + 0x2F] = 2; // starts in block 2 and goes on in block 1
        bytes[entry + 0x34..entry + 0x38].copy_from_slice(&(size as u32).to_be_bytes());
        bytes[0xB000 + 2 * ENTRY + 0x17] = 1;
        bytes[0xB000 + 4 * BLOCK - BLOCK..][..BLOCK].fill(7);
        bytes[0xB000 + 4 * BLOCK - 2 * BLOCK..][..5].copy_from_slice(b"after");
        let file = package_file(&bytes, "savegame.dat").unwrap();
        assert_eq!(file.len(), size);
        assert!(file[..BLOCK].iter().all(|&b| b == 7));
        assert_eq!(&file[BLOCK..], b"after");
        assert!(package_file(&bytes, "level.dat").is_err());
        // A new package, its details read back.
        let details = PackageDetails { name: Some("A World".into()), profile: Some([1; 8]), device: Some([2; 20]), console: Some([3; 5]) };
        for len in [100, BLOCK * 400] {
            let data = vec![7u8; len];
            let made = new_package(&data, &details, Some(b"png")).unwrap();
            assert_eq!(package_file(&made, "savegame.dat").unwrap(), data, "{len}");
            assert_eq!(package_details(&made).unwrap(), details);
            assert_eq!(package_name(&made).as_deref(), Some("A World"));
        }
        // Written back, within one table and past it (and past a second).
        for len in [10, BLOCK * 3, BLOCK * 200, BLOCK * 400 + 7] {
            let data: Vec<u8> = (0..len).map(|i| (i / 977) as u8).collect();
            let out = replace_file(&bytes, "savegame.dat", &data).unwrap();
            assert_eq!(package_file(&out, "savegame.dat").unwrap(), data, "{len}");
            // Following the chain through the tables finds the same bytes.
            let package = open(&out).unwrap();
            assert_eq!(package.read(1, len, false).unwrap(), data, "{len} chained");
        }
    }
}