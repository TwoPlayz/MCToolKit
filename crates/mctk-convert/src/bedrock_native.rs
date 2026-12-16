//! Bedrock → Bedrock without leaving the format. For the same or a newer version with nothing asked to change, the
//! world is copied: the game brings an older world up to date itself. Otherwise the database is edited in place:
//! the blocks the target version cannot hold, the chunk layout and the version numbers. Every other record stays
//! as it was.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use mctk_bedrock::{BedrockWorld, BlockStorage, BiomeStorage, ChunkKey, ChunkTag, Data3D, Dimension, Key, SubChunk, SubChunkBody};
use mctk_mapping::{BedrockBlock, mappings};
use mctk_nbt::{Compound, Flavor, List, NamedTag, Tag, TagType};
use mctk_registry::{BlockCheck, Registry};

use crate::bedrock_layout::Layout;
use crate::depth::DepthMode;
use crate::java_bedrock::{BedrockReplacements, EditionReport};
use crate::options::{ConvertOptions, Progress};
use crate::Error;

/// Whether the version of `target` is older than the one the world at `src` was last opened with. The newest
/// version on offer never is: it stands for "as new as can be", also for a world newer than this app knows.
pub fn is_downgrade(world: &BedrockWorld, target: &str) -> bool {
    if mctk_registry::builtin::bedrock_versions().first() == Some(&target) {
        return false;
    }
    let target: Vec<i64> = target.split('.').filter_map(|n| n.parse().ok()).take(3).collect();
    world.level.last_opened_version().is_some_and(|source| source.iter().take(3).copied().collect::<Vec<_>>() > target)
}

/// Copies the world folder (or unpacks a `.mcworld`) to `out`, which must be new or empty.
pub fn copy_bedrock_world(src: &Path, out: &Path) -> Result<(), Error> {
    if !src.is_dir() {
        BedrockWorld::open(src)?.save_to_folder(out)?;
        return Ok(());
    }
    if out.exists() && std::fs::read_dir(out)?.next().is_some() {
        return Err(Error::Invalid(format!("{} is not empty", out.display())));
    }
    let mut todo = vec![src.to_path_buf()];
    while let Some(dir) = todo.pop() {
        let to = out.join(dir.strip_prefix(src).expect("inside the world"));
        std::fs::create_dir_all(&to)?;
        for entry in std::fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.is_dir() {
                todo.push(path);
            } else if let Some(name) = path.file_name() {
                std::fs::copy(&path, to.join(name))?;
            }
        }
    }
    Ok(())
}

/// The chunk columns a world holds, as (dimension, x, z).
pub fn columns_of(world: &BedrockWorld) -> HashSet<(Dimension, i32, i32)> {
    world
        .db
        .entries
        .keys()
        .filter_map(|k| match Key::decode(k) {
            Key::Chunk(c) if matches!(c.tag, ChunkTag::SubChunkPrefix | ChunkTag::LegacyTerrain) => Some((c.dimension, c.x, c.z)),
            _ => None,
        })
        .collect()
}

/// How block states are rewritten.
struct Blocks<'a> {
    target: &'a Registry,
    replace: &'a BedrockReplacements,
    version: i32,
}

/// What a block state became: the new one, and what to report when it is a different block.
type Changed = Option<(BedrockBlock, Option<(String, bool)>)>;

impl Blocks<'_> {
    fn exact(&self, b: &BedrockBlock) -> bool {
        let states: Vec<(String, String)> = b
            .states
            .iter()
            .map(|(k, v)| {
                let text = match v {
                    Tag::Byte(n) => format!("b:{n}"),
                    Tag::Int(n) => format!("i:{n}"),
                    Tag::String(s) => format!("s:{s}"),
                    other => format!("?:{other}"),
                };
                (k.clone(), text)
            })
            .collect();
        self.target.check_block(&b.name, states.iter().map(|(k, v)| (k.as_str(), v.as_str()))) == BlockCheck::Exact
    }

    /// `None` when the block stays as it is. The second part is the report line, and whether it is a block with
    /// no counterpart at all.
    fn change(&self, b: &BedrockBlock) -> Changed {
        // The older version's own spelling of this very block, and failing one, whether it has it as it is.
        let older = mctk_mapping::downgraded(b);
        if older.is_none() && self.exact(b) {
            return None;
        }
        let respelled = older.map(|new| (new.clone(), None));
        let air = || BedrockBlock { name: "minecraft:air".into(), states: Compound::new() };
        let Some(java) = mappings().bedrock_to_java(&b.name, &b.states) else {
            // A block of an add-on, or one the tables do not know: kept, the game decides.
            return respelled;
        };
        let (state, chosen) = self.replace.apply(java);
        if chosen.is_none() && respelled.is_some() {
            return respelled;
        }
        if state.is_air() {
            return (b.name != "minecraft:air").then(|| (air(), Some((format!("{java} -> air"), false))));
        }
        match mappings().java_to_bedrock(&state) {
            Some(new) if new.name == b.name && new.states == b.states => None,
            Some(new) => Some((new.clone(), chosen.map(|to| (format!("{java} -> {to}"), false)))),
            None => Some((air(), Some((java.to_string(), true)))),
        }
    }
}

/// One worker's memory of what each block became, and what it reported.
#[derive(Default)]
struct Worker {
    seen: HashMap<String, Changed>,
    report: EditionReport,
}

impl Worker {
    fn count(&mut self, line: &Option<(String, bool)>, n: usize) {
        match line {
            Some((what, false)) => *self.report.replaced.entry(what.clone()).or_insert(0) += n,
            Some((what, true)) => *self.report.unmapped.entry(what.clone()).or_insert(0) += n,
            None => {}
        }
    }

    /// Rewrites a `{name, states, version}` compound, counting it `n` times. Says whether it changed.
    fn entry(&mut self, c: &mut Compound, blocks: &Blocks, n: usize) -> bool {
        let tag = NamedTag { name: String::new(), tag: Tag::Compound(c.clone()) };
        let Some(block) = BedrockBlock::from_nbt(&tag) else { return false };
        let key = format!("{}{:?}", block.name, block.states);
        let changed = self.seen.entry(key).or_insert_with(|| blocks.change(&block)).clone();
        let newer = c.get("version").and_then(Tag::as_i64).is_some_and(|v| v > i64::from(blocks.version));
        match changed {
            Some((new, line)) => {
                self.count(&line, n);
                c.insert("name".into(), Tag::String(new.name));
                c.insert("states".into(), Tag::Compound(new.states));
                c.shift_remove("val");
                c.insert("version".into(), Tag::Int(blocks.version));
                true
            }
            None if newer => {
                c.insert("version".into(), Tag::Int(blocks.version));
                true
            }
            None => false,
        }
    }

    /// Every block state anywhere in a tree: items' blocks, falling and carried blocks, pistons, pending ticks.
    fn tree(&mut self, tag: &mut Tag, blocks: &Blocks) -> bool {
        match tag {
            Tag::Compound(c) => {
                if matches!(c.get("name"), Some(Tag::String(_))) && matches!(c.get("states"), Some(Tag::Compound(_))) {
                    return self.entry(c, blocks, 1);
                }
                let mut changed = false;
                for (_, v) in c.iter_mut() {
                    changed |= self.tree(v, blocks);
                }
                changed
            }
            Tag::List(list) if matches!(list.element_type(), TagType::Compound | TagType::List) => {
                let mut tags: Vec<Tag> = list.iter().cloned().collect();
                let mut changed = false;
                for t in &mut tags {
                    changed |= self.tree(t, blocks);
                }
                if changed && let Ok(new) = List::from_tags(list.element_type(), tags) {
                    *list = new;
                }
                changed
            }
            _ => false,
        }
    }

    /// Rewrites a record of NBT compounds written one after another. Records that are not that are left alone.
    fn nbt(&mut self, bytes: &mut Vec<u8>, blocks: &Blocks) -> Result<(), Error> {
        if bytes.first() != Some(&10) {
            return Ok(());
        }
        let mut rest = bytes.as_slice();
        let mut roots = Vec::new();
        while !rest.is_empty() {
            let Ok(root) = mctk_nbt::read_root(&mut rest, Flavor::Bedrock) else { return Ok(()) };
            roots.push(root);
        }
        let mut changed = false;
        for root in &mut roots {
            changed |= self.tree(&mut root.tag, blocks);
        }
        if changed {
            let mut out = Vec::with_capacity(bytes.len());
            for root in &roots {
                out.extend(mctk_nbt::to_bytes(root, Flavor::Bedrock)?);
            }
            *bytes = out;
        }
        Ok(())
    }

    /// Rewrites one record in place; `false` when it is to be removed.
    fn record(&mut self, key: &Key, bytes: &mut Vec<u8>, blocks: &Blocks, layout: Option<Layout>) -> Result<bool, Error> {
        let Key::Chunk(c) = key else {
            self.nbt(bytes, blocks)?;
            return Ok(true);
        };
        let low = layout.is_some_and(|l| l.legacy_height);
        match c.tag {
            ChunkTag::SubChunkPrefix => {
                let Ok(mut sub) = SubChunk::parse(bytes) else { return Ok(true) };
                if low && c.dimension == Dimension::Overworld && !(0..16).contains(&c.subchunk.unwrap_or(0)) {
                    let holds = matches!(&sub.body, SubChunkBody::Palettized(s) if s.iter().any(|s| s.palette.iter().any(|e| e.tag.get("name").and_then(Tag::as_str) != Some("minecraft:air"))));
                    if holds {
                        self.report.skip("sections outside the Bedrock height range", 1);
                    }
                    return Ok(false);
                }
                let SubChunkBody::Palettized(storages) = &mut sub.body else { return Ok(true) };
                let mut changed = false;
                for storage in storages {
                    let mut uses = vec![0usize; storage.palette.len()];
                    for &i in &storage.indices {
                        if let Some(n) = uses.get_mut(i as usize) {
                            *n += 1;
                        }
                    }
                    for (slot, entry) in storage.palette.iter_mut().enumerate() {
                        if let Tag::Compound(e) = &mut entry.tag {
                            changed |= self.entry(e, blocks, uses[slot]);
                        }
                    }
                }
                if low && sub.version == 9 {
                    (sub.version, sub.y, changed) = (8, None, true);
                }
                if changed {
                    *bytes = sub.encode()?;
                }
            }
            ChunkTag::Data3D if low => {
                // Handled with the other records of the column (it becomes another key).
            }
            ChunkTag::BlendingData if layout.is_some_and(|l| !l.blending) => return Ok(false),
            ChunkTag::Version | ChunkTag::LegacyVersion => {
                if let (Some(l), Some(v)) = (layout, bytes.first_mut()) {
                    *v = (*v).min(l.chunk_version);
                }
            }
            ChunkTag::BlockEntity if low && c.dimension == Dimension::Overworld => {
                let mut rest = bytes.as_slice();
                let mut kept = Vec::new();
                while !rest.is_empty() {
                    let before = rest;
                    let Ok(root) = mctk_nbt::read_root(&mut rest, Flavor::Bedrock) else { return Ok(true) };
                    if root.tag.get("y").and_then(Tag::as_i64).is_none_or(|y| (0..256).contains(&y)) {
                        kept.extend_from_slice(&before[..before.len() - rest.len()]);
                    }
                }
                *bytes = kept;
                self.nbt(bytes, blocks)?;
                return Ok(!bytes.is_empty());
            }
            ChunkTag::BlockEntity | ChunkTag::Entity | ChunkTag::PendingTicks | ChunkTag::RandomTicks => self.nbt(bytes, blocks)?,
            _ => {}
        }
        Ok(true)
    }
}

/// The Depth Fixer's default for a world that starts at y 0: a floor of bedrock there, where the world went deeper.
fn bedrock_floor(world: &mut BedrockWorld, deep: &HashSet<(i32, i32)>, bedrock: &BedrockBlock) -> Result<(), Error> {
    let air = BedrockBlock { name: "minecraft:air".into(), states: Compound::new() }.to_nbt();
    let solid = bedrock.to_nbt();
    for &(x, z) in deep {
        let key = ChunkKey { x, z, dimension: Dimension::Overworld, tag: ChunkTag::SubChunkPrefix, subchunk: Some(0) }.encode();
        let mut sub = match world.db.entries.get(&key) {
            Some(bytes) => SubChunk::parse(bytes)?,
            None => SubChunk { version: 8, y: None, body: SubChunkBody::Palettized(vec![BlockStorage::filled(air.clone())]) },
        };
        let SubChunkBody::Palettized(storages) = &mut sub.body else { continue };
        for (layer, storage) in storages.iter_mut().enumerate() {
            // Bedrock in the block layer; nothing (no water) beside it.
            let with = if layer == 0 { &solid } else { &air };
            let slot = storage.palette.iter().position(|e| e == with).unwrap_or_else(|| {
                storage.palette.push(with.clone());
                storage.palette.len() - 1
            });
            for x in 0..16 {
                for z in 0..16 {
                    storage.indices[mctk_bedrock::block_index(x, 0, z)] = slot as u16;
                }
            }
        }
        world.db.entries.insert(key, sub.encode()?);
    }
    Ok(())
}

/// `Data3D` (heights from y -64 in the overworld, biomes by section) as a `Data2D` record.
fn data2d_of(bytes: &[u8], overworld: bool) -> Option<Vec<u8>> {
    let d = Data3D::parse(bytes).ok()?;
    let base = if overworld { 64 } else { 0 };
    let heights: Vec<i16> = d.heightmap.iter().map(|h| (h - base).clamp(0, 256)).collect();
    // One biome per column, taken at sea level; a section may repeat the one below.
    let mut at = (if overworld { 8 } else { 4 }).min(d.biomes.len().saturating_sub(1));
    while at > 0 && matches!(d.biomes[at], BiomeStorage::CopyPrevious) {
        at -= 1;
    }
    let biomes: Vec<u8> = (0..256)
        .map(|i| match d.biomes.get(at) {
            Some(BiomeStorage::Palettized { palette, indices, .. }) => palette
                .get(indices.get(mctk_bedrock::block_index(i % 16, 0, i / 16)).copied().unwrap_or(0) as usize)
                .map_or(1, |&id| crate::bedrock_layout::legacy_biome(id)),
            _ => 1,
        })
        .collect();
    Some(crate::bedrock_layout::data2d(&heights, &biomes))
}

/// Removes what the options leave out: dimensions, unfinished chunks, block entities, entities.
fn leave_out(world: &mut BedrockWorld, options: &ConvertOptions, report: &mut EditionReport) {
    let number = |d: Dimension| match d {
        Dimension::Overworld => 0,
        Dimension::Nether => -1,
        Dimension::End => 1,
    };
    let mut partial = HashSet::new();
    if options.skip_partial_chunks {
        for (k, v) in &world.db.entries {
            if let Key::Chunk(c) = Key::decode(k)
                && c.tag == ChunkTag::FinalizedState
                && v.len() >= 4
                && v[..4] != 2i32.to_le_bytes()
            {
                partial.insert((c.dimension, c.x, c.z));
            }
        }
        report.skip("partially generated chunks", partial.len());
    }
    let gone = |d: Dimension, x: i32, z: i32| !options.includes(number(d)) || partial.contains(&(d, x, z));
    let mut actors: HashSet<Vec<u8>> = HashSet::new();
    for (k, v) in &world.db.entries {
        if let Key::ActorDigest { x, z, dimension } = Key::decode(k)
            && (gone(dimension, x, z) || !options.entities)
        {
            actors.extend(v.chunks_exact(8).map(<[u8]>::to_vec));
        }
    }
    world.db.entries.retain(|k, _| match Key::decode(k) {
        Key::Chunk(c) => {
            !(gone(c.dimension, c.x, c.z)
                || (c.tag == ChunkTag::BlockEntity && !options.tile_entities)
                || (c.tag == ChunkTag::Entity && !options.entities))
        }
        Key::ActorDigest { x, z, dimension } => options.entities && !gone(dimension, x, z),
        Key::Actor(uid) => !actors.contains(&uid),
        Key::Other(_) => true,
    });
}

/// Before 1.18.30 a chunk holds its entities itself rather than as actors with a list.
fn entities_into_chunks(world: &mut BedrockWorld) {
    let digests: Vec<Vec<u8>> = world.db.entries.keys().filter(|k| matches!(Key::decode(k), Key::ActorDigest { .. })).cloned().collect();
    for key in digests {
        let (Key::ActorDigest { x, z, dimension }, Some(list)) = (Key::decode(&key), world.db.entries.remove(&key)) else { continue };
        let mut held = Vec::new();
        for uid in list.chunks_exact(8) {
            if let Some(actor) = world.db.entries.remove(&Key::Actor(uid.to_vec()).encode()) {
                held.extend(actor);
            }
        }
        if !held.is_empty() {
            let chunk = ChunkKey { x, z, dimension, tag: ChunkTag::Entity, subchunk: None }.encode();
            world.db.entries.entry(chunk).or_default().extend(held);
        }
    }
}

/// Edits the world at `src` for the Bedrock version of `target` and writes it to `out`. The caller has chosen that
/// version with [`crate::set_bedrock_target`]; `downgrade` says it is older than the world's.
pub(crate) fn edit_bedrock_world(
    mut world: BedrockWorld,
    out: &Path,
    target: &Registry,
    downgrade: bool,
    replace: &BedrockReplacements,
    options: &ConvertOptions,
    progress: &Progress,
) -> Result<EditionReport, Error> {
    let mut report = EditionReport::default();
    leave_out(&mut world, options, &mut report);
    let columns = columns_of(&world);
    progress.chunks_total.fetch_add(columns.len(), std::sync::atomic::Ordering::Relaxed);
    let layout = downgrade.then(|| Layout::of(target));
    let blocks = Blocks { target, replace, version: mctk_mapping::block_version() };

    // Columns that reach below y 0, noted before those sections go.
    let deep: HashSet<(i32, i32)> = world
        .db
        .entries
        .keys()
        .filter_map(|k| match Key::decode(k) {
            Key::Chunk(c) if c.dimension == Dimension::Overworld && c.subchunk.is_some_and(|y| y < 0) => Some((c.x, c.z)),
            _ => None,
        })
        .collect();

    // Every record on every core, edited where it lies.
    let mut records: Vec<(&Vec<u8>, &mut Vec<u8>)> = world.db.entries.iter_mut().collect();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let per = records.len().div_ceil(threads * 4).max(1);
    let queue = std::sync::Mutex::new(records.chunks_mut(per));
    let results = std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut worker = Worker::default();
                    let mut remove = Vec::new();
                    loop {
                        let Some(batch) = queue.lock().expect("queue").next() else { break };
                        if progress.is_cancelled() {
                            return Err(Error::Invalid("conversion stopped".into()));
                        }
                        for (key, value) in batch {
                            if !worker.record(&Key::decode(key), value, &blocks, layout)? {
                                remove.push((*key).clone());
                            }
                        }
                    }
                    Ok((worker.report, remove))
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().expect("a converting thread")).collect::<Vec<_>>()
    });
    drop(queue);
    drop(records);
    for result in results {
        let (part, remove) = result?;
        report.merge(part);
        for key in remove {
            world.db.entries.remove(&key);
        }
    }

    if layout.is_some_and(|l| l.legacy_height) {
        let tall: Vec<Vec<u8>> = world.db.entries.keys().filter(|k| matches!(Key::decode(k), Key::Chunk(c) if c.tag == ChunkTag::Data3D)).cloned().collect();
        for key in tall {
            let (Key::Chunk(c), Some(bytes)) = (Key::decode(&key), world.db.entries.remove(&key)) else { continue };
            if let Some(flat) = data2d_of(&bytes, c.dimension == Dimension::Overworld) {
                world.db.entries.insert(ChunkKey { tag: ChunkTag::Data2D, ..c }.encode(), flat);
            }
        }
    }
    if layout.is_some_and(|l| l.legacy_height)
        && options.depth == DepthMode::ClipBedrock
        && let Some(bedrock) = mappings().java_to_bedrock(&mctk_java::BlockState::new("minecraft:bedrock"))
    {
        bedrock_floor(&mut world, &deep, bedrock)?;
    }
    if layout.is_some_and(|l| l.entities_in_chunk) {
        entities_into_chunks(&mut world);
        world.db.entries.retain(|k, _| !matches!(Key::decode(k), Key::Chunk(c) if c.tag == ChunkTag::ActorDigestVersion));
    }

    for (dim, _, _) in &columns {
        let id = match dim {
            Dimension::Overworld => "minecraft:overworld",
            Dimension::Nether => "minecraft:the_nether",
            Dimension::End => "minecraft:the_end",
        };
        *report.chunks.entry(id.to_string()).or_insert(0) += 1;
    }
    if let Tag::Compound(level) = &mut world.level.root.tag {
        if let Some(g) = options.game_mode {
            level.insert("GameType".into(), Tag::Int(g));
        }
        if let Some(d) = options.difficulty {
            level.insert("Difficulty".into(), Tag::Int(d));
        }
        if downgrade && let Some((version, network, storage, inventory)) = crate::java_bedrock::bedrock_target() {
            let list = || List::from_tags(TagType::Int, version.iter().map(|&v| Tag::Int(v)).collect()).map(Tag::List);
            level.insert("lastOpenedWithVersion".into(), list()?);
            level.insert("MinimumCompatibleClientVersion".into(), list()?);
            level.insert("NetworkVersion".into(), Tag::Int(network));
            level.insert("StorageVersion".into(), Tag::Int(storage as i32));
            level.insert("InventoryVersion".into(), Tag::String(inventory));
            world.level.storage_version = storage;
        }
    }
    world.save_to_folder(out)?;
    progress.chunks_done.fetch_add(columns.len(), std::sync::atomic::Ordering::Relaxed);
    Ok(report)
}
