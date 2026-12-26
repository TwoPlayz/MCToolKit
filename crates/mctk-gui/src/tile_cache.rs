//! A disk cache of the map's drawn chunks (one file per Java region; one per dimension for the other
//! editions): opening a world again reads these instead of decoding every chunk. A file is used only
//! while the save file(s) it was made from have the same size and modified time (an edit or a prune
//! makes it again) and the map would be drawn the same (same app version, same resource pack, no
//! Slicer).

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, Once, PoisonError, RwLock, RwLockReadGuard, TryLockError};

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;

use crate::world::Painted;

const MAGIC: u32 = 0x4D54_4331; // "MTC1"
/// Raised when the drawing of a chunk changes, or what the chunks are called in the files.
const VERSION: u32 = 2;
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
    /// What the file name was made from (shards and the manifest of a save are named from it).
    id: u64,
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
        Some(Key { file: folder().join(format!("{:016x}.mtc", h.0)), stamp: (meta.len(), modified), id: h.0 })
    }
}

impl Key {
    /// The key of a whole dimension of a save of any other edition (a Bedrock world, a console
    /// save): valid while every file in `save` is as it was.
    pub fn for_save(save: &Path, dimension: &str, sliced: bool) -> Option<Key> {
        if sliced {
            return None;
        }
        let stamp = save_stamp(save)?;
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
        Some(Key { file: folder().join(format!("{:016x}.mtc", h.0)), stamp, id: h.0 })
    }
}

impl Key {
    /// The key of one shard (a block of chunks) of a save.
    pub fn shard(&self, x: i32, z: i32) -> Key {
        let mut h = Fnv(self.id);
        h.write(&x.to_le_bytes());
        h.write(&z.to_le_bytes());
        Key { file: folder().join(format!("{:016x}.mtc", h.0)), stamp: self.stamp, id: h.0 }
    }

    fn manifest_file(&self) -> PathBuf {
        folder().join(format!("{:016x}-list.mtc", self.id))
    }
}

/// The chunks of a whole save (and one number of the caller's), so the save need not be opened to
/// know what is in it; written once every shard of it is cached.
pub fn store_manifest(key: &Key, extra: i64, chunks: &[(i32, i32)]) {
    let mut body = Vec::with_capacity(chunks.len() * 8 + 32);
    put_u32(&mut body, MAGIC);
    put_u32(&mut body, VERSION);
    body.extend_from_slice(&key.stamp.0.to_le_bytes());
    body.extend_from_slice(&key.stamp.1.to_le_bytes());
    body.extend_from_slice(&extra.to_le_bytes());
    put_u32(&mut body, chunks.len() as u32);
    for (x, z) in chunks {
        body.extend_from_slice(&x.to_le_bytes());
        body.extend_from_slice(&z.to_le_bytes());
    }
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
    if enc.write_all(&body).is_err() {
        return;
    }
    let Ok(packed) = enc.finish() else { return };
    let file = key.manifest_file();
    if file.parent().is_none_or(|dir| std::fs::create_dir_all(dir).is_err()) {
        return;
    }
    write_whole(&file, &packed);
}

/// What [`store_manifest`] wrote, if it is there and the save is as it was.
pub fn load_manifest(key: &Key) -> Option<(i64, Vec<(i32, i32)>)> {
    let packed = std::fs::read(key.manifest_file()).ok()?;
    let mut body = Vec::with_capacity(packed.len() * 4);
    DeflateDecoder::new(&packed[..]).read_to_end(&mut body).ok()?;
    let mut r = Reader(&body);
    r.valid_for(key)?;
    let extra = i64::from_le_bytes(r.take(8)?.try_into().ok()?);
    let n = r.u32()? as usize;
    let mut chunks = Vec::with_capacity(n.min(1 << 24));
    for _ in 0..n {
        chunks.push((r.u32()? as i32, r.u32()? as i32));
    }
    Some((extra, chunks))
}

/// Forgets a save's manifest (a shard it lists could not be read).
pub fn drop_manifest(key: &Key) {
    let _ = std::fs::remove_file(key.manifest_file());
}

#[derive(Default)]
enum Slot {
    #[default]
    Unread,
    /// Cached chunks not taken yet.
    Hit(HashMap<(i32, i32), Box<Painted>>),
    /// The same, unpacked by [`Shards::fetch`] and not come to yet.
    Ahead(HashMap<(i32, i32), Box<Painted>>),
    /// Not cached: which chunks were drawn so far, and their records (see [`record`]). Written once there are all of them.
    Miss(HashSet<(i32, i32)>, Vec<Vec<u8>>),
    /// Written, or all taken.
    Done,
}

/// The most shards unpacked before a chunk of them is asked for: a full one takes 5 MB.
const MOST_AHEAD: usize = 8;

/// Held while a map is drawn, so that [`trim`] does not take the files it is drawn from away.
static IN_USE: RwLock<()> = RwLock::new(());

/// The cache of a save by shard (a region, a block of chunks): chunks are taken from it where it
/// has them, and what is drawn instead is written to it once a shard is whole.
pub struct Shards {
    index: HashMap<(i32, i32), usize>,
    keys: Vec<Key>,
    expected: Vec<usize>,
    slots: Vec<Mutex<Slot>>,
    /// Which of the slots a file is read for right now.
    reading: Vec<AtomicBool>,
    /// How many of the slots are `Slot::Ahead`.
    ahead: AtomicUsize,
    _in_use: RwLockReadGuard<'static, ()>,
}

impl Shards {
    /// `shards`: each shard's coordinates, its key and how many chunks it has.
    pub fn new(shards: Vec<((i32, i32), Key, usize)>) -> Shards {
        let mut s = Shards {
            index: HashMap::new(),
            keys: Vec::new(),
            expected: Vec::new(),
            slots: Vec::new(),
            reading: Vec::new(),
            ahead: Default::default(),
            _in_use: IN_USE.read().unwrap_or_else(PoisonError::into_inner),
        };
        for (at, key, n) in shards {
            s.index.insert(at, s.keys.len());
            s.keys.push(key);
            s.expected.push(n);
            s.slots.push(Mutex::default());
            s.reading.push(AtomicBool::new(false));
        }
        trim_once();
        s
    }

    /// Whether every shard has its file (for reading a save without opening it).
    pub fn all_on_disk(&self) -> bool {
        self.keys.iter().all(|k| k.file.is_file())
    }

    /// Whether a shard is in the cache. (Only the beginning of its file is read.)
    pub fn on_disk(&self, shard: (i32, i32)) -> bool {
        let valid = |key: &Key| {
            let mut start = [0; 24];
            DeflateDecoder::new(std::fs::File::open(&key.file).ok()?).read_exact(&mut start).ok()?;
            Reader(&start).valid_for(key)
        };
        self.index.get(&shard).is_some_and(|&i| valid(&self.keys[i]).is_some())
    }

    /// Reads the file of a shard (which the caller has locked): what `hit` makes of its chunks if it is there.
    fn read(&self, i: usize, hit: fn(HashMap<(i32, i32), Box<Painted>>) -> Slot) -> Slot {
        self.reading[i].store(true, Ordering::Relaxed);
        let found = load(&self.keys[i]);
        self.reading[i].store(false, Ordering::Relaxed);
        found.map_or_else(|| Slot::Miss(HashSet::new(), Vec::new()), |(_, map)| hit(map))
    }

    /// A chunk from the cache, if its shard is cached and has it. While another thread reads the shard, `meanwhile` is
    /// called again and again for as long as it finds something to do.
    pub fn take(&self, shard: (i32, i32), chunk: (i32, i32), meanwhile: &dyn Fn() -> bool) -> Option<Box<Painted>> {
        let i = *self.index.get(&shard)?;
        while self.reading[i].load(Ordering::Relaxed) && meanwhile() {}
        let mut slot = self.slots[i].lock().ok()?;
        if matches!(*slot, Slot::Unread) {
            *slot = self.read(i, Slot::Hit);
        }
        if let Slot::Ahead(map) = &mut *slot {
            *slot = Slot::Hit(std::mem::take(map));
            self.ahead.fetch_sub(1, Ordering::Relaxed);
        }
        let p = match &mut *slot {
            Slot::Hit(map) => map.remove(&chunk),
            _ => return None,
        };
        // (The room the chunks had goes with the last of them.)
        if matches!(&*slot, Slot::Hit(map) if map.is_empty()) {
            *slot = Slot::Done;
        }
        p
    }

    /// Unpacks a shard before a chunk of it is asked for. Gives whether it is in the cache (or being looked for there by
    /// another thread); `None` when enough of them are unpacked already, to be asked again a little later.
    pub fn fetch(&self, shard: (i32, i32)) -> Option<bool> {
        let Some(&i) = self.index.get(&shard) else { return Some(false) };
        // (Counted before it is read, as several threads are at this.)
        let enough = self.ahead.fetch_add(1, Ordering::Relaxed) >= MOST_AHEAD;
        let (mut cached, mut unpacked) = ((!enough).then_some(true), false);
        if let Some(mut slot) = cached.and_then(|_| self.slots[i].try_lock().ok()) {
            if matches!(*slot, Slot::Unread) {
                *slot = self.read(i, Slot::Ahead);
                unpacked = matches!(*slot, Slot::Ahead(_));
            }
            cached = Some(!matches!(*slot, Slot::Miss(..)));
        }
        if !unpacked {
            self.ahead.fetch_sub(1, Ordering::Relaxed);
        }
        cached
    }

    /// A chunk drawn because the cache did not have it.
    pub fn put(&self, shard: (i32, i32), chunk: (i32, i32), p: &Painted) {
        let Some(&i) = self.index.get(&shard) else { return };
        // (Made before the shard is locked: the other threads are at chunks of the same one.)
        let record = record(chunk, p);
        let Ok(mut slot) = self.slots[i].lock() else { return };
        if matches!(*slot, Slot::Unread) {
            *slot = Slot::Miss(HashSet::new(), Vec::new());
        }
        if let Slot::Miss(drawn, records) = &mut *slot {
            if !drawn.insert(chunk) {
                return;
            }
            records.push(record);
            if records.len() == self.expected[i] {
                let all = std::mem::take(records);
                *slot = Slot::Done;
                drop(slot);
                store(&self.keys[i], 0, &all);
            }
        }
    }

    /// Lets go of what there is of a shard, once no more of it is wanted: chunks nobody asked for, and those drawn of one that
    /// did not get whole (a chunk of it cannot be drawn, or it goes on beyond the picture). They take 5 MB a shard.
    pub fn leave(&self, shard: (i32, i32)) {
        let Some(mut slot) = self.index.get(&shard).and_then(|&i| self.slots[i].lock().ok()) else { return };
        match &mut *slot {
            Slot::Miss(_, records) => *records = Vec::new(),
            Slot::Hit(_) => *slot = Slot::Done,
            _ => {}
        }
    }

    /// Whether every shard is in the cache now (so the save's manifest can be written).
    pub fn complete(&self) -> bool {
        self.slots.iter().all(|s| s.lock().is_ok_and(|s| matches!(*s, Slot::Hit(_) | Slot::Ahead(_) | Slot::Done)))
    }
}

/// Two numbers that change with any file of a save: one of their names and sizes, one of their times. `None` when something
/// cannot be read or the save has too many files.
pub fn save_stamp(save: &Path) -> Option<(u64, u64)> {
    let (mut names, mut times, mut n) = (Fnv::default(), Fnv::default(), 0usize);
    walk(save, 0, &mut names, &mut times, &mut n)?;
    Some((names.0, times.0))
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

/// Adds numbers of two bytes each, given as their bytes.
fn put_pairs(out: &mut Vec<u8>, v: impl ExactSizeIterator<Item = [u8; 2]>) {
    let at = out.len();
    out.resize(at + v.len() * 2, 0);
    out[at..].chunks_exact_mut(2).zip(v).for_each(|(to, x)| to.copy_from_slice(&x));
}

/// The length of a [`record`].
const RECORD: usize = 5128;

/// A drawn chunk as it is in a cache file.
fn record((cx, cz): (i32, i32), p: &Painted) -> Vec<u8> {
    let mut out = Vec::with_capacity(RECORD);
    out.extend_from_slice(&cx.to_le_bytes());
    out.extend_from_slice(&cz.to_le_bytes());
    out.extend_from_slice(&p.px);
    put_pairs(&mut out, p.base.iter().map(|x| x.to_le_bytes()));
    put_pairs(&mut out, p.over.iter().map(|x| x.to_le_bytes()));
    out.extend_from_slice(&p.albedo);
    put_pairs(&mut out, p.y.iter().map(|x| x.to_le_bytes()));
    out.extend_from_slice(&p.water);
    put_pairs(&mut out, p.ground.iter().map(|x| x.to_le_bytes()));
    put_pairs(&mut out, p.top.iter().map(|x| x.to_le_bytes()));
    put_pairs(&mut out, p.biome.iter().map(|x| x.to_le_bytes()));
    out
}

/// Writes the [`record`]s of drawn chunks with one number of the caller's, best effort.
fn store(key: &Key, extra: i64, records: &[Vec<u8>]) {
    let mut body = Vec::with_capacity(records.len() * RECORD + (64 << 10));
    put_u32(&mut body, MAGIC);
    put_u32(&mut body, VERSION);
    body.extend_from_slice(&key.stamp.0.to_le_bytes());
    body.extend_from_slice(&key.stamp.1.to_le_bytes());
    let (blocks, biomes) = crate::world::name_tables();
    put_names(&mut body, &blocks);
    put_names(&mut body, &biomes);
    body.extend_from_slice(&extra.to_le_bytes());
    put_u32(&mut body, records.len() as u32);
    records.iter().for_each(|r| body.extend_from_slice(r));
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
    if enc.write_all(&body).is_err() {
        return;
    }
    let Ok(packed) = enc.finish() else { return };
    if key.file.parent().is_none_or(|dir| std::fs::create_dir_all(dir).is_err()) {
        return;
    }
    write_whole(&key.file, &packed);
}

/// Writes a file aside and renames it, so that it is never read half written. (Each time under another name: the picture of
/// a world and the overview of it can come to the same chunks at once.)
fn write_whole(file: &Path, bytes: &[u8]) {
    static WRITTEN: AtomicUsize = AtomicUsize::new(0);
    let tmp = file.with_extension(format!("tmp{}-{}", std::process::id(), WRITTEN.fetch_add(1, Ordering::Relaxed)));
    if std::fs::write(&tmp, bytes).is_err() || std::fs::rename(&tmp, file).is_err() {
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
    /// Reads what a file begins with: `None` when it is not one of the save as it is now.
    fn valid_for(&mut self, key: &Key) -> Option<()> {
        (self.u32()? == MAGIC && self.u32()? == VERSION && (self.u64()?, self.u64()?) == key.stamp).then_some(())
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
    /// Fills `out` with numbers of two bytes each; `read` makes each one of its bytes.
    fn pairs<T>(&mut self, out: &mut [T], read: impl Fn([u8; 2]) -> Option<T>) -> Option<()> {
        let bytes = self.take(out.len() * 2)?;
        for (to, b) in out.iter_mut().zip(bytes.chunks_exact(2)) {
            *to = read([b[0], b[1]])?;
        }
        Some(())
    }
}

/// The cached chunks (by chunk x, chunk z) and the caller's number, if the file is there and still valid.
fn load(key: &Key) -> Option<(i64, HashMap<(i32, i32), Box<Painted>>)> {
    let packed = std::fs::read(&key.file).ok()?;
    // (Most shards come to 8 to 14 times that, a full one to its 1024 records. Moving it into more room half way took as
    // long as a third of the unpacking.)
    let mut body = Vec::with_capacity((packed.len() * 16).min(1024 * RECORD + (64 << 10)));
    DeflateDecoder::new(&packed[..]).read_to_end(&mut body).ok()?;
    let mut r = Reader(&body);
    r.valid_for(key)?;
    // The numbers the names had when written; this run may number them otherwise.
    let blocks = r.names()?;
    let biomes = r.names()?;
    let block_map: Vec<u16> = std::iter::once(0).chain(blocks.iter().map(|n| crate::world::intern(n))).collect();
    let biome_map: Vec<u16> = std::iter::once(0).chain(biomes.iter().map(|n| crate::world::intern_biome(n))).collect();
    let block = |b: [u8; 2]| block_map.get(u16::from_le_bytes(b) as usize).copied();
    let biome = |b: [u8; 2]| biome_map.get(u16::from_le_bytes(b) as usize).copied();
    let height = |b: [u8; 2]| Some(i16::from_le_bytes(b));
    let extra = i64::from_le_bytes(r.take(8)?.try_into().ok()?);
    let count = r.u32()? as usize;
    // (What a damaged file says there may be anything.)
    let mut out = HashMap::with_capacity(count.min(1024));
    for _ in 0..count {
        let at = (r.u32()? as i32, r.u32()? as i32);
        let mut p = Painted::empty();
        p.px.copy_from_slice(r.take(1024)?);
        r.pairs(&mut p.base, block)?;
        r.pairs(&mut p.over, block)?;
        p.albedo.copy_from_slice(r.take(768)?);
        r.pairs(&mut p.y, height)?;
        p.water.copy_from_slice(r.take(256)?);
        r.pairs(&mut p.ground, height)?;
        r.pairs(&mut p.top, height)?;
        r.pairs(&mut p.biome, biome)?;
        out.insert(at, p);
    }
    Some((extra, out))
}

/// Has [`trim`] run once a session, in the background: it looks at every file there is, which no map has to wait for.
fn trim_once() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| drop(std::thread::spawn(|| trim(&folder(), MAX_BYTES))));
}

/// Deletes the oldest cache files while the folder is over its limit, none of them while a map is being drawn.
fn trim(folder: &Path, most: u64) {
    drop(nothing_drawn());
    let Ok(rd) = std::fs::read_dir(folder) else { return };
    let mut files: Vec<_> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= most {
        return;
    }
    files.sort();
    for (_, len, path) in files {
        if total <= most * 3 / 4 {
            break;
        }
        let _quiet = nothing_drawn();
        if std::fs::remove_file(path).is_ok() {
            total -= len;
        }
    }
}

/// Waits until no map is being drawn; none begins to be while what it gives is held.
fn nothing_drawn() -> std::sync::RwLockWriteGuard<'static, ()> {
    loop {
        match IN_USE.try_write() {
            Ok(quiet) => return quiet,
            Err(TryLockError::Poisoned(e)) => return e.into_inner(),
            // (Looked at now and then: a lock waited for would hold up the next map.)
            Err(TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(200)),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn chunk(seed: u8) -> Painted {
        Painted {
            px: std::array::from_fn(|i| (i as u8).wrapping_add(seed)),
            base: [0; 256],
            over: [0; 256],
            albedo: [seed; 768],
            y: std::array::from_fn(|i| i as i16 - 64),
            water: [seed; 256],
            ground: [-60; 256],
            top: [70; 256],
            biome: [0; 256],
        }
    }

    #[test]
    fn chunks_come_back_as_they_went_and_only_while_the_save_is_unchanged() {
        let dir = std::env::temp_dir().join(format!("mctk-cache-test-{}", std::process::id()));
        let key = Key { file: dir.join("a.mtc"), stamp: (10, 20), id: 1 };
        store(&key, 42, &[record((-3, 7), &chunk(1)), record((5, -9), &chunk(2))]);
        let (extra, map) = load(&key).expect("cached");
        assert_eq!(extra, 42);
        let (a, b) = (&map[&(-3, 7)], &map[&(5, -9)]);
        assert_eq!((&a.px, &a.y, &a.water), (&chunk(1).px, &chunk(1).y, &chunk(1).water));
        assert_eq!((&b.albedo, &b.ground, &b.top), (&chunk(2).albedo, &chunk(2).ground, &chunk(2).top));
        // The save changed (another size or time): not used.
        let there = |key: &Key| Shards::new(vec![((0, 0), key.clone(), 2)]).on_disk((0, 0));
        assert!(there(&key));
        for stamp in [(11, 20), (10, 21)] {
            let key = Key { stamp, ..key.clone() };
            assert!(load(&key).is_none() && !there(&key));
        }
        assert!(!there(&Key { file: dir.join("b.mtc"), ..key }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_shard_fetched_ahead_has_the_same_chunks() {
        let dir = std::env::temp_dir().join(format!("mctk-cache-ahead-{}", std::process::id()));
        let shards = |n: i32| {
            let key = |i: i32| Key { file: dir.join(format!("{i}.mtc")), stamp: (1, 2), id: i as u64 };
            Shards::new((0..n).map(|i| ((i, 0), key(i), 2)).collect())
        };
        let n = MOST_AHEAD as i32 + 2;
        let take = |s: &Shards, i: i32, z: i32| s.take((i, 0), (i, z), &|| panic!("no other thread is at it"));
        // Not cached: said so, and drawn and written as if it had not been asked about.
        let s = shards(n);
        for i in 0..n {
            assert_eq!(s.fetch((i, 0)), Some(false));
            assert!(take(&s, i, 1).is_none());
            for z in [1, 1, 2] {
                assert!(!s.complete());
                s.put((i, 0), (i, z), &chunk(z as u8));
            }
        }
        assert!(s.complete());
        // Cached: as many as may be are unpacked, and more once a chunk of one is asked for.
        let s = shards(n);
        for i in 0..n {
            assert_eq!(s.fetch((i, 0)), (i < MOST_AHEAD as i32).then_some(true));
        }
        assert!(take(&s, 0, 1).is_some_and(|p| *p == chunk(1)));
        assert_eq!((s.fetch((n - 1, 0)), s.fetch((n - 2, 0))), (Some(true), None));
        for i in 0..n {
            assert!((i == 0 || take(&s, i, 1).is_some()) && take(&s, i, 2).is_some_and(|p| *p == chunk(2)));
        }
        assert!(s.complete() && s.fetch((0, 0)) == Some(true));
        // (Each is there once.)
        assert!(take(&s, 0, 1).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_there_is_of_a_shard_goes_once_no_more_of_it_is_wanted() {
        let dir = std::env::temp_dir().join(format!("mctk-cache-leave-{}", std::process::id()));
        let key = |i: i32| Key { file: dir.join(format!("{i}.mtc")), stamp: (1, 2), id: i as u64 };
        let shards = |all: &[i32]| Shards::new(all.iter().map(|&i| ((i, 0), key(i), 2)).collect());
        // Of the first only one chunk of two can be drawn.
        let s = shards(&[0, 1]);
        for (shard, z) in [(0, 1), (1, 1), (1, 2)] {
            s.put((shard, 0), (shard, z), &chunk(z as u8));
        }
        s.leave((0, 0));
        s.leave((1, 0));
        assert!(matches!(&*s.slots[0].lock().unwrap(), Slot::Miss(_, records) if records.capacity() == 0));
        assert!(!s.complete() && load(&key(0)).is_none());
        // The other is in the cache whole. One chunk of it is asked for, and then no more.
        let s = shards(&[1]);
        assert!(s.take((1, 0), (1, 2), &|| false).is_some_and(|p| *p == chunk(2)));
        s.leave((1, 0));
        assert!(matches!(*s.slots[0].lock().unwrap(), Slot::Done) && s.complete());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Damages the file of a shard.
    pub(crate) fn damage(key: &Key) {
        std::fs::write(&key.file, b"no longer what it was").unwrap();
    }

    #[test]
    fn the_time_another_thread_needs_for_a_shard_is_used() {
        use std::cell::Cell;
        let dir = std::env::temp_dir().join(format!("mctk-cache-meanwhile-{}", std::process::id()));
        let key = Key { file: dir.join("a.mtc"), stamp: (1, 2), id: 1 };
        store(&key, 0, &[record((0, 1), &chunk(1))]);
        // The shard is there after `read` calls; there is something to do for `useful` of them.
        for (read, useful) in [(3, 5), (5, 3)] {
            let s = Shards::new(vec![((0, 0), key.clone(), 1)]);
            let (held, calls) = (Cell::new(Some(s.slots[0].lock().unwrap())), Cell::new(0));
            s.reading[0].store(true, Ordering::Relaxed);
            let meanwhile = || {
                calls.set(calls.get() + 1);
                if calls.get() == read.min(useful) {
                    drop(held.take());
                    s.reading[0].store(calls.get() < read, Ordering::Relaxed);
                }
                calls.get() < useful
            };
            assert!(s.take((0, 0), (0, 1), &meanwhile).is_some_and(|p| *p == chunk(1)));
            assert_eq!(calls.get(), read.min(useful));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_oldest_files_go_once_there_is_too_much_and_no_map_is_drawn() {
        let dir = std::env::temp_dir().join(format!("mctk-cache-trim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // (The names are in another order than the times.)
        for (name, age) in [("c", 5), ("a", 4), ("e", 3), ("b", 2), ("d", 1)] {
            let f = std::fs::File::create(dir.join(name)).unwrap();
            f.set_len(100).unwrap();
            f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(age * 1000)).unwrap();
        }
        let there = || ["a", "b", "c", "d", "e"].into_iter().filter(|n| dir.join(n).exists()).collect::<String>();
        trim(&dir, 500);
        assert_eq!(there(), "abcde");
        let drawn = Shards::new(Vec::new());
        std::thread::scope(|s| {
            let trimmed = s.spawn(|| trim(&dir, 400));
            std::thread::sleep(std::time::Duration::from_millis(50));
            assert_eq!(there(), "abcde");
            drop(drawn);
            trimmed.join().unwrap();
        });
        assert_eq!(there(), "bde");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Makes a Java world of these regions, a forest, every chunk of it another way: how high it is, and the block on it.
    /// Gives where they are.
    pub(crate) fn java_world(dir: &Path, regions: &[(i32, i32)]) -> Vec<(i32, i32)> {
        use mctk_anvil::{ChunkCompression, RawChunk, RegionBuilder, RegionPos};
        use mctk_java::{BlockState, BlockStorage, Chunk, PaletteStyle, PalettedContainer, Section};
        use mctk_nbt::{Compound, Flavor, NamedTag, Tag};
        std::fs::create_dir_all(dir.join("region")).unwrap();
        let level = NamedTag { name: String::new(), tag: Tag::Compound(Compound::new()) };
        std::fs::write(dir.join("level.dat"), mctk_nbt::to_bytes(&level, Flavor::Java).unwrap()).unwrap();
        let mut all = Vec::new();
        for &(x, z) in regions {
            let mut b = RegionBuilder::new();
            for i in 0..90 {
                let (lx, lz) = (i % 32, i * 7 % 32);
                let at = RegionPos { x, z }.chunk(lx, lz);
                let blocks = PalettedContainer::filled(BlockState::new(format!("test:b{}", (at.x * 5 + at.z).rem_euclid(9))), 4096);
                let biomes = PalettedContainer::filled("minecraft:forest".to_string(), 64);
                let section = Section::new((at.x + at.z).rem_euclid(7) as i8, Some(BlockStorage::Palette(blocks)), Some(biomes));
                let chunk = Chunk::new_modern(at.x, at.z, 5023, PaletteStyle::IdString, Compound::new(), vec![section]);
                b.set(lx, lz, Some(RawChunk::encode(&chunk.to_nbt(), ChunkCompression::Zlib, 0).unwrap()));
                all.push((at.x, at.z));
            }
            let pos = RegionPos { x, z };
            std::fs::write(dir.join("region").join(pos.file_name()), b.build(pos, None).unwrap()).unwrap();
        }
        all.sort_unstable();
        all.dedup();
        all
    }

    #[test]
    fn a_java_world_is_drawn_from_the_cache_as_from_its_files() {
        use crate::world::{MapProgress, block_name, picture, render_map_with};
        let dir = std::env::temp_dir().join(format!("mctk-cache-java-{}", std::process::id()));
        let regions = [(0, 0), (-1, 0), (1, -2), (-2, -1)];
        let chunks = java_world(&dir, &regions);
        let draw = |max_y| {
            let p = MapProgress::default();
            render_map_with(&dir, crate::world::Edition::Java, "minecraft:overworld", max_y, i32::MIN, &p).unwrap();
            assert_eq!((p.done.load(Ordering::Relaxed), p.fresh.lock().unwrap().len()), (chunks.len(), chunks.len()));
            picture(&p)
        };
        let files = regions.map(|(x, z)| Key::new(&dir, "minecraft:overworld", &dir.join("region").join(format!("r.{x}.{z}.mca")), false).unwrap().file);
        // From the region files (the Slicer uses no cache), then the same and into the cache, then out of it.
        let (sliced, first) = (draw(Some(1000)), draw(None));
        assert!(files.iter().all(|f| f.is_file()));
        let again = draw(None);
        for img in [&sliced, &again] {
            assert!((img.min_x, img.min_z, img.width, img.height) == (first.min_x, first.min_z, first.width, first.height));
            assert!(img.rgba == first.rgba && img.blocks == first.blocks && img.heights == first.heights && img.albedo == first.albedo);
        }
        for (x, z) in chunks {
            let i = (z - first.min_z) as usize * 16 * first.width + (x - first.min_x) as usize * 16;
            assert_eq!(block_name(first.blocks[i]), Some(format!("test:b{}", (x * 5 + z).rem_euclid(9))));
            assert_eq!(first.heights[i] as i32, (x + z).rem_euclid(7) * 16 + 15);
        }
        files.iter().for_each(|f| std::fs::remove_file(f).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
