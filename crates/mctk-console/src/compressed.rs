//! Chunks of saves from version 8 on: the game's compressed binary form instead of NBT.
//!
//! The stream (integers big-endian) is `version: i16`, `x: i32`, `z: i32`, `time: i64`, then
//! for the lower (y 0-127) and upper (y 128-255) half of each of blocks, data, sky light and
//! block light a compressed storage, then `heightmap: [u8; 256]`, `terrain_populated: i16`,
//! `biomes: [u8; 256]` and an NBT compound with `Entities`, `TileEntities` and `TileTicks`.
//!
//! Block storage is `size: i32` and the bytes: 512 little-endian `u16` indices (one per 4x4x4
//! cell) followed by the cells' data. Light and data storage is `planes: i32` and
//! `128 + planes * 128` bytes: a plane index per y, then the stored planes of nibbles.
//! Decoding gives the McRegion-style `Level` tree the older saves store directly.

use mctk_nbt::{Compound, Flavor, NamedTag, Tag};

use crate::{Error, bad};

/// Whether a decompressed chunk is in this form rather than NBT, which starts with a compound
/// tag (`0x0A`) and an empty name.
pub fn is_compressed(bytes: &[u8]) -> bool {
    bytes.len() > 18 && !(bytes[0] == 0x0a && bytes[1] == 0 && bytes[2] == 0)
}

/// The version of a chunk in this form.
pub(crate) fn version_of(bytes: &[u8]) -> i16 {
    i16::from_be_bytes([bytes[0], bytes[1]])
}

/// The version the game takes a chunk of plain tags for that does not say its own.
pub(crate) const PLAIN: i16 = 9;

/// Makes the blocks of a chunk of an older version those of today's, or (`up` false) today's those of the older version, as the game does when it
/// loads such a chunk: before version 10 the logs of acacia and dark oak had the id their leaves have now and the other way round, and so had
/// their two fence gates and their two fences; before version 11 a cauldron's water went from 0 to 3, now it goes from 0 to 6.
/// (A chunk's tree always has today's, whatever the version it is kept in.)
pub(crate) fn renumber(ids: &mut [u8], data: &mut [u8], version: i16, up: bool) {
    if version >= 11 {
        return;
    }
    for (i, id) in ids.iter_mut().enumerate() {
        match *id {
            161 | 162 | 186 | 187 | 191 | 192 if version < 10 => {
                *id = match *id {
                    161 => 162,
                    162 => 161,
                    186 => 187,
                    187 => 186,
                    191 => 192,
                    _ => 191,
                };
            }
            118 => {
                let shift = 4 * (i % 2);
                let Some(pair) = data.get_mut(i / 2) else { continue };
                let water = (*pair >> shift) & 15;
                let water = match water {
                    1..=3 if up => water * 2,
                    1..=6 if !up => water.div_ceil(2),
                    other => other,
                };
                *pair = (*pair & !(15 << shift)) | (water << shift);
            }
            _ => {}
        }
    }
}

/// [`renumber`] for a chunk of plain tags, which is of version `plain` if it does not say its own.
pub(crate) fn renumber_plain(tree: &mut NamedTag, plain: i16, up: bool) {
    let Some(level) = tree.tag.as_compound_mut().and_then(|r| r.get_mut("Level")).and_then(Tag::as_compound_mut) else { return };
    let version = level.get("version").and_then(Tag::as_i64).map_or(plain, |v| v as i16);
    if version >= 11 {
        return;
    }
    let taken = |level: &Compound, key: &str| match level.get(key) {
        Some(Tag::ByteArray(a)) => a.iter().map(|&b| b as u8).collect(),
        _ => Vec::new(),
    };
    let (mut ids, mut data) = (taken(level, "Blocks"), taken(level, "Data"));
    renumber(&mut ids, &mut data, version, up);
    for (key, now) in [("Blocks", ids), ("Data", data)] {
        if let Some(Tag::ByteArray(a)) = level.get_mut(key) {
            *a = now.into_iter().map(|b| b as i8).collect();
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let s = self
            .bytes
            .get(self.at..self.at + n)
            .ok_or_else(|| bad("compressed chunk is truncated"))?;
        self.at += n;
        Ok(s)
    }

    fn int(&mut self) -> Result<i32, Error> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
}

/// Where cell `block` (0-511) and tile `tile` (0-63) sit in the 32768-byte half chunk.
fn index(block: usize, tile: usize) -> usize {
    ((block & 0x180) << 6)
        | ((block & 0x060) << 4)
        | ((block & 0x01f) << 2)
        | ((tile & 0x30) << 7)
        | ((tile & 0x0c) << 5)
        | (tile & 0x03)
}

fn blocks(data: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = vec![0u8; 32768];
    if data.is_empty() {
        return Ok(out);
    }
    if data.len() < 1024 {
        return Err(bad("block storage shorter than its index"));
    }
    let cells = &data[1024..];
    let get = |o: usize, n: usize| {
        cells
            .get(o..o + n)
            .ok_or_else(|| bad("block storage cell outside the data"))
    };
    for i in 0..512 {
        let idx = u16::from_le_bytes([data[2 * i], data[2 * i + 1]]) as usize;
        let kind = idx & 3;
        for j in 0..64 {
            out[index(i, j)] = 0;
        }
        if kind == 3 {
            if idx & 4 != 0 {
                let v = ((idx >> 8) & 0xff) as u8;
                (0..64).for_each(|j| out[index(i, j)] = v);
            } else {
                let packed = get((idx >> 1) & 0x7ffe, 64)?;
                (0..64).for_each(|j| out[index(i, j)] = packed[j]);
            }
        } else {
            let bits = 1usize << kind;
            let types = 1usize << bits;
            let shift = 3 - kind;
            let off = (idx >> 1) & 0x7ffe;
            let tile_types = get(off, types)?;
            let packed = get(off + types, 64 * bits / 8)?;
            for j in 0..64 {
                let byte = packed[(j >> shift) & (62 >> shift)];
                let bit = (j & (7 >> kind)) * bits;
                out[index(i, j)] = tile_types[(byte as usize >> bit) & (types - 1)];
            }
        }
    }
    Ok(out)
}

/// One half's nibbles (16384 bytes). `all15` is the plane index that means "every nibble 15"
/// (sky light only); index 128 always means all zero.
fn nibbles(data: &[u8], all15: Option<u8>) -> Vec<u8> {
    let mut out = vec![0u8; 16384];
    let (planes, stored) = data.split_at(128);
    for y in 0..128 {
        let p = planes[y];
        let shift = 4 * (y & 1);
        for xz in 0..256 {
            let value = if p == 128 {
                0
            } else if Some(p) == all15 {
                15
            } else {
                let b = stored.get(p as usize * 128 + xz / 2).copied().unwrap_or(0);
                (b >> (4 * (xz & 1))) & 15
            };
            out[(y >> 1) + xz * 64] |= value << shift;
        }
    }
    out
}

fn light(r: &mut Reader, all15: Option<u8>) -> Result<Vec<u8>, Error> {
    let mut out = Vec::with_capacity(32768);
    for _ in 0..2 {
        let planes = usize::try_from(r.int()?).map_err(|_| bad("negative plane count"))?;
        out.extend(nibbles(r.take(128 + planes * 128)?, all15));
    }
    Ok(out)
}

fn signed(v: Vec<u8>) -> Tag {
    Tag::ByteArray(v.into_iter().map(|b| b as i8).collect())
}

/// Block storage with every cell stored as 64 plain bytes (the game's uncompressed form).
fn store_blocks(half: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&(1024i32 + 32768).to_be_bytes());
    for i in 0..512usize {
        let idx = 3 | ((i * 64) << 1);
        out.extend_from_slice(&(idx as u16).to_le_bytes());
    }
    for i in 0..512 {
        out.extend((0..64).map(|j| half[index(i, j)]));
    }
}

/// Light or data storage of one half: all-zero planes (and all-15 planes when `all15`) take no
/// space, every other plane is stored.
fn store_nibbles(half: &[u8], all15: bool, out: &mut Vec<u8>) {
    let mut planes = [0u8; 128];
    let mut stored: Vec<u8> = Vec::new();
    for y in 0..128 {
        let value = |xz: usize| (half[(y >> 1) + xz * 64] >> (4 * (y & 1))) & 15;
        if (0..256).all(|xz| value(xz) == 0) {
            planes[y] = 128;
        } else if all15 && (0..256).all(|xz| value(xz) == 15) {
            planes[y] = 129;
        } else {
            planes[y] = (stored.len() / 128) as u8;
            stored.extend((0..128).map(|k| value(2 * k) | (value(2 * k + 1) << 4)));
        }
    }
    out.extend_from_slice(&((stored.len() / 128) as i32).to_be_bytes());
    out.extend_from_slice(&planes);
    out.extend_from_slice(&stored);
}

/// The inverse of [`decode`]: a McRegion-style `Level` tree to the compressed chunk stream.
pub fn encode(tree: &NamedTag, version: i16) -> Result<Vec<u8>, Error> {
    let level = tree.tag.get("Level").ok_or_else(|| bad("chunk without Level"))?;
    let int = |k: &str| level.get(k).and_then(Tag::as_i64).ok_or_else(|| bad(format!("chunk without {k}")));
    let array = |k: &str, len: usize| -> Result<Vec<u8>, Error> {
        match level.get(k) {
            Some(Tag::ByteArray(a)) if a.len() == len => Ok(a.iter().map(|&b| b as u8).collect()),
            _ => Err(bad(format!("chunk without a {len}-byte {k}"))),
        }
    };
    let mut out = Vec::new();
    out.extend_from_slice(&version.to_be_bytes());
    out.extend_from_slice(&(int("xPos")? as i32).to_be_bytes());
    out.extend_from_slice(&(int("zPos")? as i32).to_be_bytes());
    out.extend_from_slice(&int("LastUpdate").unwrap_or(0).to_be_bytes());
    if version >= 9 {
        out.extend_from_slice(&int("InhabitedTime").unwrap_or(0).to_be_bytes());
    }
    let (mut blocks, mut data) = (array("Blocks", 65536)?, array("Data", 32768)?);
    renumber(&mut blocks, &mut data, version, false);
    for half in blocks.chunks(32768) {
        store_blocks(half, &mut out);
    }
    for (nibbles, all15) in [(data, false), (array("SkyLight", 32768)?, true), (array("BlockLight", 32768)?, true)] {
        for half in nibbles.chunks(16384) {
            store_nibbles(half, all15, &mut out);
        }
    }
    out.extend(array("HeightMap", 256)?);
    out.extend_from_slice(&(int("TerrainPopulatedFlags").unwrap_or(0) as i16).to_be_bytes());
    out.extend(array("Biomes", 256)?);
    let mut extra = Compound::new();
    for key in ["Entities", "TileEntities", "TileTicks"] {
        if let Some(v) = level.get(key) {
            extra.insert(key.into(), v.clone());
        }
    }
    let extra = NamedTag { name: String::new(), tag: Tag::Compound(extra) };
    out.extend(mctk_nbt::to_bytes(&extra, Flavor::Java)?);
    Ok(out)
}

pub fn decode(bytes: &[u8]) -> Result<NamedTag, Error> {
    let mut r = Reader { bytes, at: 0 };
    let version = i16::from_be_bytes(r.take(2)?.try_into().unwrap());
    let x = r.int()?;
    let z = r.int()?;
    let time = i64::from_be_bytes(r.take(8)?.try_into().unwrap());
    // From version 9 on (the Xbox 360 and PS3 games of 2016) the chunk also counts how long players
    // were in it, right after the time: eight more bytes, which made every such chunk read as cut short.
    let inhabited = if version >= 9 { Some(i64::from_be_bytes(r.take(8)?.try_into().unwrap())) } else { None };

    let mut ids = Vec::with_capacity(65536);
    for _ in 0..2 {
        let size = usize::try_from(r.int()?).map_err(|_| bad("negative storage size"))?;
        ids.extend(blocks(r.take(size)?)?);
    }
    let mut data = light(&mut r, None)?;
    renumber(&mut ids, &mut data, version, true);
    let sky = light(&mut r, Some(129))?;
    let block_light = light(&mut r, Some(129))?;
    let height = r.take(256)?.to_vec();
    let populated = i16::from_be_bytes(r.take(2)?.try_into().unwrap());
    let biomes = r.take(256)?.to_vec();
    let extra = mctk_nbt::from_bytes(&bytes[r.at..], Flavor::Java)?;

    let mut level = Compound::new();
    level.insert("xPos".into(), Tag::Int(x));
    level.insert("zPos".into(), Tag::Int(z));
    level.insert("LastUpdate".into(), Tag::Long(time));
    if let Some(inhabited) = inhabited {
        level.insert("InhabitedTime".into(), Tag::Long(inhabited));
    }
    level.insert("Blocks".into(), signed(ids));
    level.insert("Data".into(), signed(data));
    level.insert("SkyLight".into(), signed(sky));
    level.insert("BlockLight".into(), signed(block_light));
    level.insert("HeightMap".into(), signed(height));
    level.insert("TerrainPopulatedFlags".into(), Tag::Short(populated));
    level.insert("Biomes".into(), signed(biomes));
    if let Tag::Compound(c) = extra.tag {
        for (k, v) in c {
            level.insert(k, v);
        }
    }
    let mut root = Compound::new();
    root.insert("Level".into(), Tag::Compound(level));
    Ok(NamedTag { name: String::new(), tag: Tag::Compound(root) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> NamedTag {
        let bytes = |n: usize, f: &dyn Fn(usize) -> i8| Tag::ByteArray((0..n).map(f).collect());
        let mut level = Compound::new();
        level.insert("xPos".into(), Tag::Int(-15));
        level.insert("zPos".into(), Tag::Int(11));
        level.insert("LastUpdate".into(), Tag::Long(99));
        // (No cauldrons: the data here is no water of theirs.)
        level.insert("Blocks".into(), bytes(65536, &|i| if i * 7 % 251 == 118 { 0 } else { (i * 7 % 251) as i8 }));
        level.insert("Data".into(), bytes(32768, &|i| (i % 13) as i8));
        level.insert("SkyLight".into(), bytes(32768, &|i| if i < 8000 { -1 } else { (i % 7) as i8 }));
        level.insert("BlockLight".into(), bytes(32768, &|_| 0));
        level.insert("HeightMap".into(), bytes(256, &|i| i as i8));
        level.insert("TerrainPopulatedFlags".into(), Tag::Short(2046));
        level.insert("Biomes".into(), bytes(256, &|i| (i % 5) as i8));
        let mut root = Compound::new();
        root.insert("Level".into(), Tag::Compound(level));
        NamedTag { name: String::new(), tag: Tag::Compound(root) }
    }

    #[test]
    fn encoded_chunks_decode_to_the_same_tree() {
        let t = tree();
        let bytes = encode(&t, 8).unwrap();
        assert!(is_compressed(&bytes));
        let mut back = decode(&bytes).unwrap();
        // The encoder adds the empty entity/tile entity lists only when present.
        assert_eq!(back, t);
        back = decode(&encode(&back, 8).unwrap()).unwrap();
        assert_eq!(back, t);
    }

    /// What the game does to an older chunk is done to its tree, and undone in the chunk that is written: before version 10 three pairs of blocks have
    /// each other's id, before version 11 a cauldron's water is counted by halves of today's.
    #[test]
    fn the_blocks_of_older_versions_are_todays_in_the_tree() {
        let ids = [161u8, 162, 186, 187, 191, 192, 118, 118, 118, 118, 17, 18];
        let water = [5u8, 9, 3, 4, 0, 0, 0, 1, 2, 3, 3, 2];
        let packed = |d: &[u8]| d.chunks(2).map(|p| p[0] | p[1] << 4).collect::<Vec<u8>>();
        let turned = |version: i16| {
            let (mut now, mut data) = (ids.to_vec(), packed(&water));
            renumber(&mut now, &mut data, version, true);
            let (mut back, mut back_data) = (now.clone(), data.clone());
            renumber(&mut back, &mut back_data, version, false);
            assert_eq!((back, back_data), (ids.to_vec(), packed(&water)), "version {version}");
            (now, data)
        };
        let doubled = packed(&[5, 9, 3, 4, 0, 0, 0, 2, 4, 6, 3, 2]);
        let swapped = vec![162u8, 161, 187, 186, 192, 191, 118, 118, 118, 118, 17, 18];
        assert_eq!(turned(8), (swapped.clone(), doubled.clone()));
        assert_eq!(turned(9), (swapped, doubled.clone()));
        assert_eq!(turned(10), (ids.to_vec(), doubled));
        assert_eq!(turned(11), (ids.to_vec(), packed(&water)));
        // In the chunk itself they are the older version's.
        let mut t = tree();
        let stored = encode(&t, 8).unwrap();
        renumber_plain(&mut t, PLAIN, false);
        let mut raw = decode(&stored).unwrap();
        renumber_plain(&mut raw, PLAIN, false);
        assert_eq!(raw, t);
        let level = |t: &NamedTag| t.tag.get("Level").and_then(|l| l.get("Blocks")).cloned();
        assert_ne!(level(&raw), level(&tree()));
    }

    /// Chunks of version 9 and 10 (a genuine Xbox 360 save of the later title updates) carry the
    /// inhabited time after the time; without reading it every chunk of such a save was "cut short".
    #[test]
    fn later_versions_keep_the_inhabited_time() {
        let mut t = tree();
        if let Tag::Compound(root) = &mut t.tag {
            if let Some(Tag::Compound(level)) = root.get_mut("Level") {
                level.insert("InhabitedTime".into(), Tag::Long(4242));
            }
        }
        for version in [9, 10] {
            let back = decode(&encode(&t, version).unwrap()).unwrap();
            assert_eq!(back, t, "version {version}");
        }
    }
}
