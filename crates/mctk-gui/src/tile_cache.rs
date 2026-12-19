//! A disk cache of the map's drawn chunks (one file per Java region; one per dimension for the other
//! editions): opening a world again reads these instead of decoding every chunk. A file is used only
//! while the save file(s) it was made from have the same size and modified time (an edit or a prune
//! makes it again) and the map would be drawn the same (same app version, same resource pack, no
//! Slicer).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;

use crate::world::Painted;

const MAGIC: u32 = 0x4D54_4331; // "MTC1"
/// Raised when the drawing of a chunk changes.
const VERSION: u32 = 1;
/// The cache is trimmed to this size (oldest files first).
const MAX_BYTES: u64 = 2 << 30;

fn folder() -> PathBuf {
    crate::settings::app_dir().join("cache").join("map")
}

/// What a cached region is valid for.
#[derive(Clone)]
pub struct Key {
    file: PathBuf,
    stamp: (u64, u64),
}

impl Key {
    /// The key of one region of a world, or `None` when it cannot be cached (the file cannot be
    /// read, or the map is drawn with the Slicer).
    pub fn new(world: &Path, dimension: &str, region: &Path, sliced: bool) -> Option<Key> {
        if sliced {
            return None;
        }
        let meta = std::fs::metadata(region).ok()?;
        let modified = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos() as u64;
        let pack = crate::icons::pack_texture("block/stone.png");
        let mut h = Fnv::default();
        for part in [
            world.to_string_lossy().as_ref(),
            dimension,
            region.file_name()?.to_string_lossy().as_ref(),
            pack.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default().as_str(),
            env!("CARGO_PKG_VERSION"),
        ] {
            h.write(part.as_bytes());
            h.write(&[0]);
        }
        Some(Key { file: folder().join(format!("{:016x}.mtc", h.0)), stamp: (meta.len(), modified) })
    }
}

impl Key {
    /// The key of a whole dimension of a save of any other edition (a Bedrock world, a console
    /// save): valid while every file in `save` is as it was.
    pub fn for_save(save: &Path, dimension: &str, sliced: bool) -> Option<Key> {
        if sliced {
            return None;
        }
        let (mut names, mut times, mut n) = (Fnv::default(), Fnv::default(), 0usize);
        walk(save, 0, &mut names, &mut times, &mut n)?;
        let pack = crate::icons::pack_texture("block/stone.png");
        let mut h = Fnv::default();
        for part in [
            save.to_string_lossy().as_ref(),
            dimension,
            "save",
            pack.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default().as_str(),
            env!("CARGO_PKG_VERSION"),
        ] {
            h.write(part.as_bytes());
            h.write(&[0]);
        }
        Some(Key { file: folder().join(format!("{:016x}.mtc", h.0)), stamp: (names.0, times.0) })
    }
}

/// Folds the names, sizes and modified times of the files under `p` (a few folders deep) into the
/// two hashes; `None` when something cannot be read or the save has too many files.
fn walk(p: &Path, depth: usize, names: &mut Fnv, times: &mut Fnv, n: &mut usize) -> Option<()> {
    let meta = std::fs::metadata(p).ok()?;
    if meta.is_file() {
        *n += 1;
        if *n > 20_000 {
            return None;
        }
        names.write(p.file_name()?.to_string_lossy().as_bytes());
        names.write(&meta.len().to_le_bytes());
        times.write(&(meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos() as u64).to_le_bytes());
        return Some(());
    }
    if depth > 4 {
        return None;
    }
    let mut entries: Vec<_> = std::fs::read_dir(p).ok()?.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for e in entries {
        walk(&e, depth + 1, names, times, n)?;
    }
    Some(())
}

/// FNV-1a (a name for the file; nothing depends on it being strong).
struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = (self.0 ^ *b as u64).wrapping_mul(0x100_0000_01b3);
        }
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_names(out: &mut Vec<u8>, names: &[String]) {
    put_u32(out, names.len() as u32);
    for n in names {
        put_u32(out, n.len() as u32);
        out.extend_from_slice(n.as_bytes());
    }
}

fn put_u16s(out: &mut Vec<u8>, v: &[u16]) {
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
}

fn put_i16s(out: &mut Vec<u8>, v: &[i16]) {
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
}

/// Writes drawn chunks (chunk x, chunk z, drawn chunk) with one number of the caller's, best effort.
pub fn store(key: &Key, extra: i64, chunks: &[(i32, i32, Painted)]) {
    let mut body = Vec::with_capacity(chunks.len() * 5200 + 4096);
    put_u32(&mut body, MAGIC);
    put_u32(&mut body, VERSION);
    body.extend_from_slice(&key.stamp.0.to_le_bytes());
    body.extend_from_slice(&key.stamp.1.to_le_bytes());
    let (blocks, biomes) = crate::world::name_tables();
    put_names(&mut body, &blocks);
    put_names(&mut body, &biomes);
    body.extend_from_slice(&extra.to_le_bytes());
    put_u32(&mut body, chunks.len() as u32);
    for (cx, cz, p) in chunks {
        body.extend_from_slice(&cx.to_le_bytes());
        body.extend_from_slice(&cz.to_le_bytes());
        body.extend_from_slice(&p.px);
        put_u16s(&mut body, &p.base);
        put_u16s(&mut body, &p.over);
        body.extend_from_slice(&p.albedo);
        put_i16s(&mut body, &p.y);
        body.extend_from_slice(&p.water);
        put_i16s(&mut body, &p.ground);
        put_i16s(&mut body, &p.top);
        put_u16s(&mut body, &p.biome);
    }
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
    if enc.write_all(&body).is_err() {
        return;
    }
    let Ok(packed) = enc.finish() else { return };
    if key.file.parent().is_none_or(|dir| std::fs::create_dir_all(dir).is_err()) {
        return;
    }
    // Written aside and renamed, so a file is never read half written.
    let tmp = key.file.with_extension(format!("tmp{}", std::process::id()));
    if std::fs::write(&tmp, packed).is_ok() && std::fs::rename(&tmp, &key.file).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn names(&mut self) -> Option<Vec<String>> {
        let n = self.u32()? as usize;
        let mut v = Vec::with_capacity(n.min(1 << 16));
        for _ in 0..n {
            let len = self.u32()? as usize;
            v.push(String::from_utf8(self.take(len)?.to_vec()).ok()?);
        }
        Some(v)
    }
    fn u16s(&mut self, n: usize) -> Option<Vec<u16>> {
        Some(self.take(n * 2)?.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect())
    }
    fn i16s(&mut self, n: usize) -> Option<Vec<i16>> {
        Some(self.take(n * 2)?.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect())
    }
}

/// The cached chunks (by chunk x, chunk z) and the caller's number, if the file is there and still valid.
pub fn load(key: &Key) -> Option<(i64, HashMap<(i32, i32), Painted>)> {
    let packed = std::fs::read(&key.file).ok()?;
    let mut body = Vec::with_capacity(packed.len() * 6);
    DeflateDecoder::new(&packed[..]).read_to_end(&mut body).ok()?;
    let mut r = Reader(&body);
    if r.u32()? != MAGIC || r.u32()? != VERSION || (r.u64()?, r.u64()?) != key.stamp {
        return None;
    }
    // The numbers the names had when written; this run may number them otherwise.
    let blocks = r.names()?;
    let biomes = r.names()?;
    let block_map: Vec<u16> = std::iter::once(0).chain(blocks.iter().map(|n| crate::world::intern(n))).collect();
    let biome_map: Vec<u16> = std::iter::once(0).chain(biomes.iter().map(|n| crate::world::intern_biome(n))).collect();
    let remap = |v: Vec<u16>, map: &[u16]| -> Option<Vec<u16>> { v.into_iter().map(|i| map.get(i as usize).copied()).collect() };
    let extra = i64::from_le_bytes(r.take(8)?.try_into().ok()?);
    let count = r.u32()? as usize;
    let mut out = HashMap::with_capacity(count);
    for _ in 0..count {
        let (cx, cz) = (r.u32()? as i32, r.u32()? as i32);
        let px = r.take(1024)?.to_vec();
        let base = remap(r.u16s(256)?, &block_map)?;
        let over = remap(r.u16s(256)?, &block_map)?;
        let albedo = r.take(768)?.to_vec();
        let y = r.i16s(256)?;
        let water = r.take(256)?.to_vec();
        let ground = r.i16s(256)?;
        let top = r.i16s(256)?;
        let biome = remap(r.u16s(256)?, &biome_map)?;
        out.insert((cx, cz), Painted { px, base, over, albedo, y, water, ground, top, biome });
    }
    Some((extra, out))
}

/// Deletes the oldest cache files while the folder is over its limit.
pub fn trim() {
    let Ok(rd) = std::fs::read_dir(folder()) else { return };
    let mut files: Vec<_> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= MAX_BYTES {
        return;
    }
    files.sort();
    for (_, len, path) in files {
        if total <= MAX_BYTES * 3 / 4 {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(seed: u8) -> Painted {
        Painted {
            px: (0..1024).map(|i| (i as u8).wrapping_add(seed)).collect(),
            base: vec![0; 256],
            over: vec![0; 256],
            albedo: vec![seed; 768],
            y: (0..256).map(|i| i as i16 - 64).collect(),
            water: vec![seed; 256],
            ground: vec![-60; 256],
            top: vec![70; 256],
            biome: vec![0; 256],
        }
    }

    #[test]
    fn chunks_come_back_as_they_went_and_only_while_the_save_is_unchanged() {
        let dir = std::env::temp_dir().join(format!("mctk-cache-test-{}", std::process::id()));
        let key = Key { file: dir.join("a.mtc"), stamp: (10, 20) };
        store(&key, 42, &[(-3, 7, chunk(1)), (5, -9, chunk(2))]);
        let (extra, map) = load(&key).expect("cached");
        assert_eq!(extra, 42);
        let (a, b) = (&map[&(-3, 7)], &map[&(5, -9)]);
        assert_eq!((&a.px, &a.y, &a.water), (&chunk(1).px, &chunk(1).y, &chunk(1).water));
        assert_eq!((&b.albedo, &b.ground, &b.top), (&chunk(2).albedo, &chunk(2).ground, &chunk(2).top));
        // The save changed (another size or time): not used.
        assert!(load(&Key { file: key.file.clone(), stamp: (11, 20) }).is_none());
        assert!(load(&Key { file: key.file.clone(), stamp: (10, 21) }).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}