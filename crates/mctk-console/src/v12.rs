//! Version 12 console chunks: the layout newer game versions store. It starts with `u16 BE 12`; a record's
//! bit 30 is set on only some of these chunks, so it is not a reliable marker.
//!
//! Integers are big-endian unless noted. The stream is
//!
//! | part | content |
//! |---|---|
//! | header | `u16` version (12), `i32` x, `i32` z, `i64` last update, `i64` inhabited time |
//! | directory | `u16 LE` total size of all sections, 16 x `u16` section start, 16 x `u8` section size in 256-byte units |
//! | sections | one per 16-tall slice that holds anything, see below |
//! | light | sky light, then block light; each in two halves (y 0-127 and 128-255) |
//! | tail | height map (256), `u16` terrain-populated flags, biomes (256), an NBT compound |
//!
//! A section is a table of 64 `u16 LE` cell headers (4x4x4 cells of 4x4x4 blocks, index
//! `x*16 + z*4 + y`) followed by the cells' data in table order, zero-padded so the whole section is a
//! multiple of 256 bytes (an exact fit gets no padding). A block value is `(id << 4) | data`; every cell also has a
//! second *liquid* layer in the same encoding. A cell header is
//!
//! * a value below `0x1000`: all 64 blocks have that value (no liquid), nothing else is stored;
//! * otherwise `code << 13 | has_liquid << 12 | offset / 4`: `code` 1..=4 is a palette of 2, 4, 8 or 16
//!   `u16 LE` entries (padded with `0xFFFF`) followed by `code` big-endian `u64` words holding the 64 indices
//!   bit-planar (word *j* has bit *j* of every index, element *i* at bit `63 - i`); `code` 7 is 64 plain
//!   `u16 LE` values. With `has_liquid`, the same again for the liquid layer follows (indices into the
//!   same palette, or 64 more values).
//!
//! The light of a chunk is stored in two halves of the world (y 0-127, then y 128-255), each a table of 128
//! *tiles*, one per y layer: a tile holds one nibble per column (`x * 16 + z`, the even column in the low
//! bits), so 128 bytes. A 128-byte table says per layer: `0x80` all zero, `0x81` all 15 (sky light only),
//! else the index of the stored tile. Each half is `u32` tile count, table, tiles.
//!
//! The layout was read on all 3,024 chunks of each of three genuine saves. A cell's palette is not a function
//! of its blocks: the game keeps it as it grew while the world was built and edited (the terrain first, ores
//! and edits after; wider than the blocks need, with entries nothing uses), and a re-saved chunk keeps every
//! cell as it was (all sections of the 493 chunks a play session re-saved were byte-identical). So a cell read
//! from a file keeps its bytes while its blocks are unchanged; a changed one keeps its palette, a new value
//! taking the first free entry and the palette widening only when full; a cell with no stored form gets its
//! palette in order of first appearance, as narrow as it can be.

use mctk_nbt::{Compound, Flavor, List, NamedTag, Tag, TagType};

use crate::{Error, bad, console_block_index};

/// Number of cells in a chunk (16 x 16 x 256).
pub const CELLS: usize = 65_536;
const LIGHT_BYTES: usize = CELLS / 2;
const SECTIONS: usize = 16;
const VERSION: u16 = 12;

/// Bit 15 of a block value: the block sits in water (with the water in the liquid layer). The rest of
/// the value is then an ordinary `(id << 4) | data` for a block that exists in the one-byte-id world
/// (stairs, fences, chests: `0x8352` is oak stairs, data 2, in water), or `0` (`0x8000`: just water).
/// Values with ids from 256 up (`0x9020`, `0x90E0`...: bit 12 set as well) are other blocks that live in
/// water and are not mapped.
pub const IN_WATER: u16 = 0x8000;

/// Optional `Level` key of a tree given to [`ChunkV12::from_level_tree`]: a byte array of 65,536 flags in
/// the tree's block order, non-zero for a block that sits in water (see [`IN_WATER`]).
pub const IN_WATER_KEY: &str = "MctkInWater";

/// Optional `Level` key of a tree given to [`ChunkV12::from_level_tree`]: an `IntArray` of (cell, value) pairs, the
/// cell as an index into the tree's block arrays, for blocks that only exist under an id above 255. The value
/// is written as it is (with its liquid layer when it has bit 15 set).
pub const EXTENDED_KEY: &str = "MctkExtended";

/// `Level` key [`ChunkV12::to_level_tree`] adds (empty when there are none, so it also says that a tree is of this
/// layout): an `IntArray` of (tree index, value) pairs for the blocks the one-byte tree cannot hold (ids above 255, and
/// blocks in water, bit 15 set), with the value as the file has it. The viewer draws from it, and an edit takes a block
/// it changes off it (or puts one on it, see [`ConsoleChunk`](crate::ConsoleChunk)): that is how
/// [`ChunkV12::from_level_tree_over`] tells a block that was deleted from one the tree only shows as air.
/// [`ChunkV12::from_level_tree`] ignores it.
pub const VIEW_KEY: &str = "MctkView";

/// What a block has on the list of [`VIEW_KEY`]: its value, or 0 when it is not on it (the tree says it by itself).
fn listed(block: u16) -> u16 {
    let base = block & !IN_WATER;
    if base != 0 && (base >> 4 > 255 || block & IN_WATER != 0) { block } else { 0 }
}

/// The liquid layer of a block that is put in: water where bit 15 says it sits in it.
pub(crate) fn water_of(block: u16) -> u16 {
    if block & IN_WATER != 0 { 0x80 } else { 0 }
}

/// The cell a place in the tree's block arrays is (the inverse of [`console_block_index`]).
fn cell_of(t: usize) -> Option<usize> {
    let (half, r) = (t / 32768, t % 32768);
    let (x, z, y) = (r / 2048, (r % 2048) / 128, r % 128);
    (half < 2).then(|| cell(x, half * 128 + y, z))
}

/// What a cell becomes in the one-byte-id `Level` tree: its own block if the id is 1..=255; a block in
/// water keeps the block (the water cannot be kept as well: the tree has one layer); otherwise its
/// liquid layer if that fits (an unmapped extended id is underwater, so this keeps the water); otherwise
/// water when the block is flagged as in water (seagrass, kelp and bubble columns are, and most of them
/// have an empty liquid layer: without this they would be holes in the sea); otherwise empty.
pub fn tree_value(block: u16, liquid: u16) -> u16 {
    let fits = |v: u16| v != 0 && v >> 4 <= 255;
    if block >> 4 == 257 {
        // a plain pumpkin: the nearest one-byte block is the pumpkin with a face
        return 0x860;
    }
    if fits(block) {
        block
    } else if block & IN_WATER != 0 && fits(block & !IN_WATER) {
        block & !IN_WATER
    } else if fits(liquid) {
        liquid
    } else if block & IN_WATER != 0 {
        0x80
    } else {
        0
    }
}

/// Index of block `(x, y, z)` in the arrays of [`ChunkV12`].
pub fn cell(x: usize, y: usize, z: usize) -> usize {
    x * 4096 + z * 256 + y
}

fn nibble(a: &[u8], i: usize) -> u8 {
    if i % 2 == 0 { a[i / 2] & 15 } else { a[i / 2] >> 4 }
}

fn set_nibble(a: &mut [u8], i: usize, v: u8) {
    let b = &mut a[i / 2];
    *b = if i % 2 == 0 { (*b & 0xf0) | (v & 15) } else { (*b & 0x0f) | (v << 4) };
}

/// A Version 12 chunk with its data in the layout of the file.
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkV12 {
    pub x: i32,
    pub z: i32,
    pub last_update: i64,
    pub inhabited_time: i64,
    /// `(id << 4) | data` per cell, index [`cell`].
    pub blocks: Vec<u16>,
    /// The second layer of each cell, same encoding (0 = none).
    pub liquid: Vec<u16>,
    /// One nibble per cell, 32,768 bytes, nibble index [`cell`].
    pub sky_light: Vec<u8>,
    pub block_light: Vec<u8>,
    /// 256 bytes.
    pub height_map: Vec<u8>,
    pub terrain_populated: u16,
    /// 256 bytes.
    pub biomes: Vec<u8>,
    /// Root compound holding the lists `TileTicks`, `TileEntities` and `Entities`.
    pub extra: NamedTag,
    /// The tail NBT exactly as read. Entity attribute compounds can hold two tags of the same name with
    /// different types (a `Base` double and a `Base` float were seen), which a name-keyed compound cannot,
    /// so [`to_bytes`](Self::to_bytes) writes these bytes back unchanged while `extra` still equals what
    /// they parse to, and serialises `extra` only after it was edited.
    pub extra_raw: Option<Vec<u8>>,
    /// The 16 sections as read (`None` for an absent one; empty when the chunk was not read from a file).
    /// [`to_bytes`](Self::to_bytes) keeps the stored encoding of every cell whose blocks are unchanged, and
    /// a whole section unchanged is written back as it was read.
    pub stored_sections: Vec<Option<Vec<u8>>>,
    /// The four light halves as read (sky light's two, then block light's; empty when the chunk was not
    /// read from a file): their tile layout is kept (see [`write_light`]).
    pub stored_light: Vec<Vec<u8>>,
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.at.checked_add(n).filter(|e| *e <= self.b.len()).ok_or_else(|| bad("Version 12 chunk is truncated"))?;
        let s = &self.b[self.at..end];
        self.at = end;
        Ok(s)
    }
    fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i64(&mut self) -> Result<i64, Error> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
}

/// Whether decompressed chunk bytes start with the Version 12 header.
pub fn is_v12(bytes: &[u8]) -> bool {
    bytes.len() > 26 && bytes[0] == 0 && bytes[1] == VERSION as u8
}

impl ChunkV12 {
    /// Parses a decompressed Version 12 chunk.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader { b: bytes, at: 0 };
        let version = r.u16()?;
        if version != VERSION {
            return Err(bad(format!("chunk version {version}, expected {VERSION}")));
        }
        let x = r.u32()? as i32;
        let z = r.u32()? as i32;
        let last_update = r.i64()?;
        let inhabited_time = r.i64()?;
        r.take(2)?; // total section size as u16 LE; the section sizes below are exact
        let mut starts = [0usize; SECTIONS];
        for s in starts.iter_mut() {
            *s = r.u16()? as usize;
        }
        let lens: Vec<usize> = r.take(SECTIONS)?.iter().map(|b| *b as usize * 256).collect();
        let base = r.at;
        let sections = r.take(lens.iter().sum())?;

        let mut blocks = vec![0u16; CELLS];
        let mut liquid = vec![0u16; CELLS];
        let mut stored_sections = vec![None; SECTIONS];
        for s in 0..SECTIONS {
            if lens[s] == 0 {
                continue;
            }
            let blob = sections
                .get(starts[s]..starts[s] + lens[s])
                .ok_or_else(|| bad(format!("section {s} lies outside the section data (base {base})")))?;
            read_section(blob, s, &mut blocks, &mut liquid)?;
            stored_sections[s] = Some(blob.to_vec());
        }

        let mut sky_light = vec![0u8; LIGHT_BYTES];
        let mut block_light = vec![0u8; LIGHT_BYTES];
        let mut stored_light = read_light(&mut r, &mut sky_light)?;
        stored_light.extend(read_light(&mut r, &mut block_light)?);
        let height_map = r.take(256)?.to_vec();
        let terrain_populated = r.u16()?;
        let biomes = r.take(256)?.to_vec();
        let extra = mctk_nbt::from_bytes(&bytes[r.at..], Flavor::Java)?;
        let extra_raw = Some(bytes[r.at..].to_vec());
        Ok(ChunkV12 {
            x,
            z,
            last_update,
            inhabited_time,
            blocks,
            liquid,
            sky_light,
            block_light,
            height_map,
            terrain_populated,
            biomes,
            extra,
            extra_raw,
            stored_sections,
            stored_light,
        })
    }

    /// Replaces the light with arrays of the `Level` tree's layout ([`console_block_index`] order).
    pub fn set_light(&mut self, sky: &[u8], block: &[u8]) {
        for x in 0..16 {
            for z in 0..16 {
                for y in 0..256 {
                    let (c, t) = (cell(x, y, z), console_block_index(x, y, z));
                    set_nibble(&mut self.sky_light, c, nibble(sky, t));
                    set_nibble(&mut self.block_light, c, nibble(block, t));
                }
            }
        }
    }

    /// Encodes the chunk. A cell read from a file keeps its stored encoding while its blocks are unchanged,
    /// so an unchanged chunk is written back as it was read; see the module notes for the other cells.
    pub fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        if self.blocks.len() != CELLS || self.liquid.len() != CELLS {
            return Err(bad("Version 12 chunk needs 65,536 block and liquid cells"));
        }
        if self.sky_light.len() != LIGHT_BYTES || self.block_light.len() != LIGHT_BYTES {
            return Err(bad("Version 12 chunk needs 32,768-byte light arrays"));
        }
        if self.height_map.len() != 256 || self.biomes.len() != 256 {
            return Err(bad("Version 12 chunk needs 256-byte height map and biomes"));
        }
        let mut blobs: Vec<Vec<u8>> = Vec::new();
        let mut starts = [0u16; SECTIONS];
        let mut lens = [0u8; SECTIONS];
        let mut total = 0usize;
        for s in 0..SECTIONS {
            starts[s] = u16::try_from(total).map_err(|_| bad("Version 12 sections exceed 64 KiB"))?;
            let stored = self.stored_sections.get(s).and_then(|b| b.as_deref());
            if let Some(blob) = encode_section(s, &self.blocks, &self.liquid, stored) {
                lens[s] = u8::try_from(blob.len() / 256).map_err(|_| bad("Version 12 section larger than 255 x 256 bytes"))?;
                total += blob.len();
                blobs.push(blob);
            }
        }
        let mut out = Vec::new();
        out.extend_from_slice(&VERSION.to_be_bytes());
        out.extend_from_slice(&self.x.to_be_bytes());
        out.extend_from_slice(&self.z.to_be_bytes());
        out.extend_from_slice(&self.last_update.to_be_bytes());
        out.extend_from_slice(&self.inhabited_time.to_be_bytes());
        out.extend_from_slice(&(total as u16).to_le_bytes());
        for s in starts {
            out.extend_from_slice(&s.to_be_bytes());
        }
        out.extend_from_slice(&lens);
        for b in &blobs {
            out.extend_from_slice(b);
        }
        write_light(&self.sky_light, true, self.stored_light.get(0..2).unwrap_or(&[]), &mut out);
        write_light(&self.block_light, false, self.stored_light.get(2..4).unwrap_or(&[]), &mut out);
        out.extend_from_slice(&self.height_map);
        out.extend_from_slice(&self.terrain_populated.to_be_bytes());
        out.extend_from_slice(&self.biomes);
        match &self.extra_raw {
            Some(raw) if mctk_nbt::from_bytes(raw, Flavor::Java).is_ok_and(|t| t == self.extra) => out.extend_from_slice(raw),
            _ => out.extend_from_slice(&mctk_nbt::to_bytes(&self.extra, Flavor::Java)?),
        }
        Ok(out)
    }

    /// The McRegion-style `Level` tree the rest of the crate works with (block ids below 256 and a data nibble
    /// per block, lights in the older half layout). The liquid layer has no place there: see [`tree_value`] for
    /// what each cell becomes (extended ids lose their block). `InhabitedTime` is kept.
    pub fn to_level_tree(&self) -> NamedTag {
        let mut ids = vec![0u8; CELLS];
        let mut data = vec![0u8; LIGHT_BYTES];
        let mut sky = vec![0u8; LIGHT_BYTES];
        let mut light = vec![0u8; LIGHT_BYTES];
        for x in 0..16 {
            for z in 0..16 {
                for y in 0..256 {
                    let (c, t) = (cell(x, y, z), console_block_index(x, y, z));
                    let v = tree_value(self.blocks[c], self.liquid[c]);
                    ids[t] = (v >> 4) as u8;
                    set_nibble(&mut data, t, (v & 15) as u8);
                    set_nibble(&mut sky, t, nibble(&self.sky_light, c));
                    set_nibble(&mut light, t, nibble(&self.block_light, c));
                }
            }
        }
        let signed = |v: Vec<u8>| Tag::ByteArray(v.into_iter().map(|b| b as i8).collect());
        // What the tree cannot hold (see `VIEW_KEY`): (tree index, value) pairs of the blocks that have an id
        // above 255 or sit in water.
        let mut view = Vec::new();
        for x in 0..16 {
            for z in 0..16 {
                for y in 0..256 {
                    let b = listed(self.blocks[cell(x, y, z)]);
                    if b != 0 {
                        view.push(console_block_index(x, y, z) as i32);
                        view.push(i32::from(b));
                    }
                }
            }
        }
        let mut level = Compound::new();
        level.insert(VIEW_KEY.into(), Tag::IntArray(view));
        level.insert("xPos".into(), Tag::Int(self.x));
        level.insert("zPos".into(), Tag::Int(self.z));
        level.insert("LastUpdate".into(), Tag::Long(self.last_update));
        level.insert("InhabitedTime".into(), Tag::Long(self.inhabited_time));
        level.insert("Blocks".into(), signed(ids));
        level.insert("Data".into(), signed(data));
        level.insert("SkyLight".into(), signed(sky));
        level.insert("BlockLight".into(), signed(light));
        level.insert("HeightMap".into(), signed(self.height_map.clone()));
        level.insert("TerrainPopulatedFlags".into(), Tag::Short(self.terrain_populated as i16));
        level.insert("Biomes".into(), signed(self.biomes.clone()));
        if let Tag::Compound(c) = &self.extra.tag {
            for (k, v) in c {
                level.insert(k.clone(), v.clone());
            }
        }
        let mut root = Compound::new();
        root.insert("Level".into(), Tag::Compound(level));
        NamedTag { name: String::new(), tag: Tag::Compound(root) }
    }

    /// Builds a Version 12 chunk from a `Level` tree of 256-tall blocks (the inverse of
    /// [`to_level_tree`](Self::to_level_tree); the liquid layer starts empty).
    pub fn from_level_tree(tree: &NamedTag) -> Result<Self, Error> {
        let level = tree.tag.get("Level").ok_or_else(|| bad("chunk without Level"))?;
        let int = |k: &str| level.get(k).and_then(Tag::as_i64);
        let array = |k: &str, len: usize| -> Result<Vec<u8>, Error> {
            match level.get(k) {
                Some(Tag::ByteArray(a)) if a.len() == len => Ok(a.iter().map(|&b| b as u8).collect()),
                Some(Tag::ByteArray(a)) => Err(bad(format!("{k} has {} bytes, a Version 12 chunk needs {len}", a.len()))),
                _ => Err(bad(format!("chunk without {k}"))),
            }
        };
        let (ids, data) = (array("Blocks", CELLS)?, array("Data", LIGHT_BYTES)?);
        let (sky, light) = (array("SkyLight", LIGHT_BYTES)?, array("BlockLight", LIGHT_BYTES)?);
        let mut blocks = vec![0u16; CELLS];
        let mut sky_light = vec![0u8; LIGHT_BYTES];
        let mut block_light = vec![0u8; LIGHT_BYTES];
        for x in 0..16 {
            for z in 0..16 {
                for y in 0..256 {
                    let (c, t) = (cell(x, y, z), console_block_index(x, y, z));
                    blocks[c] = (u16::from(ids[t]) << 4) | u16::from(nibble(&data, t));
                    set_nibble(&mut sky_light, c, nibble(&sky, t));
                    set_nibble(&mut block_light, c, nibble(&light, t));
                }
            }
        }
        // Blocks flagged as in water get bit 15 and flowing water in the liquid layer.
        let mut liquid = vec![0u16; CELLS];
        if let Some(Tag::ByteArray(w)) = level.get(IN_WATER_KEY) {
            if w.len() == CELLS {
                for x in 0..16 {
                    for z in 0..16 {
                        for y in 0..256 {
                            let (c, t) = (cell(x, y, z), console_block_index(x, y, z));
                            if w[t] != 0 {
                                blocks[c] |= IN_WATER;
                                liquid[c] = 0x80;
                            }
                        }
                    }
                }
            }
        }
        if let Some(Tag::IntArray(pairs)) = level.get(EXTENDED_KEY) {
            for p in pairs.chunks_exact(2) {
                if let Some(c) = cell_of(p[0] as usize) {
                    blocks[c] = p[1] as u16;
                    liquid[c] = water_of(p[1] as u16);
                }
            }
        }
        let mut extra = Compound::new();
        for key in ["TileTicks", "TileEntities", "Entities"] {
            extra.insert(key.into(), level.get(key).cloned().unwrap_or_else(|| Tag::List(List::new(TagType::Compound))));
        }
        Ok(ChunkV12 {
            x: int("xPos").ok_or_else(|| bad("chunk without xPos"))? as i32,
            z: int("zPos").ok_or_else(|| bad("chunk without zPos"))? as i32,
            last_update: int("LastUpdate").unwrap_or(0),
            inhabited_time: int("InhabitedTime").unwrap_or(0),
            blocks,
            liquid,
            sky_light,
            block_light,
            height_map: array("HeightMap", 256)?,
            terrain_populated: int("TerrainPopulatedFlags").unwrap_or(0) as u16,
            biomes: array("Biomes", 256)?,
            extra: NamedTag { name: String::new(), tag: Tag::Compound(extra) },
            extra_raw: None,
            stored_sections: Vec::new(),
            stored_light: Vec::new(),
        })
    }

    /// [`from_level_tree`](Self::from_level_tree) for a tree read from `original` (with
    /// [`to_level_tree`](Self::to_level_tree)) and then edited: every block the tree still shows as it was
    /// keeps the original's block and liquid layer (ids above 255 and water included), the stored cell
    /// encodings are kept, and the tail NBT bytes are kept while the entities are unchanged. A block that was
    /// taken off the tree's list (see [`VIEW_KEY`]) is what the tree shows there, one that was put on it what the list says.
    pub fn from_level_tree_over(tree: &NamedTag, original: &ChunkV12) -> Result<Self, Error> {
        let mut c = Self::from_level_tree(tree)?;
        // (A tree without the list, one that somebody took it out of, says nothing of those blocks: they stay.)
        let list = tree.tag.get("Level").and_then(|l| l.get(VIEW_KEY)).and_then(|t| match t {
            Tag::IntArray(pairs) => {
                let mut by_cell = vec![0u16; CELLS];
                for p in pairs.chunks_exact(2) {
                    if let Some(c) = cell_of(p[0] as usize) {
                        by_cell[c] = p[1] as u16;
                    }
                }
                Some(by_cell)
            }
            _ => None,
        });
        if original.blocks.len() == CELLS && original.liquid.len() == CELLS {
            for i in 0..CELLS {
                let was = (original.blocks[i], original.liquid[i]);
                let now = list.as_ref().map(|l| l[i]);
                // Not touched as far as the list goes: the original's own, liquid and all. Else what was put there. (That is
                // tried for the same block too: put in again, or moved away and back, it has the plain water of a block put
                // in, which the tree shows as other water than the original's may have been, and it was lost.)
                let own = Some(was).filter(|_| now.is_none_or(|n| n == listed(was.0)));
                let put = now.filter(|n| *n != 0).map(|n| (n, water_of(n)));
                let shown = c.blocks[i];
                if let Some((block, liquid)) = own.into_iter().chain(put).find(|(b, l)| c.liquid[i] == 0 && shown == tree_value(*b, *l)) {
                    c.blocks[i] = block;
                    c.liquid[i] = liquid;
                }
            }
        }
        c.stored_sections = original.stored_sections.clone();
        c.stored_light = original.stored_light.clone();
        // A list the original did not have stays out while the tree has it empty.
        if let (Tag::Compound(mine), Tag::Compound(theirs)) = (&mut c.extra.tag, &original.extra.tag) {
            mine.retain(|k, v| theirs.contains_key(k) || !matches!(v, Tag::List(l) if l.is_empty()));
        }
        c.extra_raw = original.extra_raw.clone();
        Ok(c)
    }

    /// [`from_level_tree`](Self::from_level_tree) for a chunk the save did not have, with the blocks on the tree's list
    /// (see [`VIEW_KEY`]). `None` for a tree without one: it is not of this layout.
    pub(crate) fn from_new_tree(tree: &NamedTag) -> Result<Option<Self>, Error> {
        if tree.tag.get("Level").and_then(|l| l.get(VIEW_KEY)).is_none() {
            return Ok(None);
        }
        let mut empty = Self::from_level_tree(tree)?;
        empty.blocks.fill(0);
        empty.liquid.fill(0);
        Self::from_level_tree_over(tree, &empty).map(Some)
    }
}

/// The bytes of a Version 12 chunk with its two light arrays replaced (see [`ChunkV12::set_light`]).
pub(crate) fn relight(bytes: &[u8], sky: &[u8], block: &[u8]) -> Result<Vec<u8>, Error> {
    let mut r = Reader { b: bytes, at: 0 };
    // Version, position, the two times and the section size; then where the sections start and their sizes.
    r.take(28 + 2 * SECTIONS)?;
    let sections: usize = r.take(SECTIONS)?.iter().map(|b| *b as usize * 256).sum();
    r.take(sections)?;
    let start = r.at;
    let mut old = vec![0u8; LIGHT_BYTES];
    let mut stored = read_light(&mut r, &mut old)?;
    stored.extend(read_light(&mut r, &mut old)?);
    let (mut sky_light, mut block_light) = (vec![0u8; LIGHT_BYTES], vec![0u8; LIGHT_BYTES]);
    for x in 0..16 {
        for z in 0..16 {
            for y in 0..256 {
                let (c, t) = (cell(x, y, z), console_block_index(x, y, z));
                set_nibble(&mut sky_light, c, nibble(sky, t));
                set_nibble(&mut block_light, c, nibble(block, t));
            }
        }
    }
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&bytes[..start]);
    write_light(&sky_light, true, &stored[0..2], &mut out);
    write_light(&block_light, false, &stored[2..4], &mut out);
    out.extend_from_slice(&bytes[r.at..]);
    Ok(out)
}

// --- sections ---------------------------------------------------------------------------------

/// One stored cell: its header without the offset (`code << 13 | has_liquid << 12`, or the value itself
/// for a cell of one value) and its data.
struct StoredCell {
    kind: u16,
    data: Vec<u8>,
}

/// Cell `ci` of a section: how it is stored, and its 64 block and liquid values (element `i` is block
/// `(i / 16, i % 4, (i / 4) % 4)` of the cell, as x, y, z).
fn read_cell(blob: &[u8], ci: usize) -> Result<(StoredCell, [u16; 64], [u16; 64]), Error> {
    let data = &blob[128..];
    let u16le = |off: usize| -> Result<u16, Error> {
        data.get(off..off + 2).map(|b| u16::from_le_bytes([b[0], b[1]])).ok_or_else(|| bad("Version 12 cell data is truncated"))
    };
    let u64be = |off: usize| -> Result<u64, Error> {
        data.get(off..off + 8)
            .map(|b| u64::from_be_bytes(b.try_into().unwrap()))
            .ok_or_else(|| bad("Version 12 cell data is truncated"))
    };
    let h = u16::from_le_bytes([blob[2 * ci], blob[2 * ci + 1]]);
    let mut vals = [0u16; 64];
    let mut liq = [0u16; 64];
    if h & 0xF000 == 0 {
        return Ok((StoredCell { kind: h, data: Vec::new() }, [h; 64], liq));
    }
    let code = (h >> 13) as usize;
    let has_liquid = h & 0x1000 != 0;
    let start = (h & 0x0FFF) as usize * 4;
    let mut at = start;
    match code {
        7 => {
            for v in vals.iter_mut() {
                *v = u16le(at)?;
                at += 2;
            }
            if has_liquid {
                for v in liq.iter_mut() {
                    *v = u16le(at)?;
                    at += 2;
                }
            }
        }
        1..=4 => {
            let bits = code;
            let mut palette = [0u16; 16];
            for p in palette.iter_mut().take(1 << bits) {
                *p = u16le(at)?;
                at += 2;
            }
            for layer in 0..(1 + usize::from(has_liquid)) {
                let mut words = [0u64; 4];
                for w in words.iter_mut().take(bits) {
                    *w = u64be(at)?;
                    at += 8;
                }
                for i in 0..64 {
                    let idx = (0..bits).fold(0usize, |acc, j| acc | (((words[j] >> (63 - i)) & 1) as usize) << j);
                    let v = palette[idx];
                    if v == 0xFFFF {
                        return Err(bad("Version 12 cell index points at palette padding"));
                    }
                    if layer == 0 { vals[i] = v } else { liq[i] = v }
                }
            }
        }
        _ => return Err(bad(format!("unknown Version 12 cell header {h:#06x}"))),
    }
    Ok((StoredCell { kind: h & 0xF000, data: data[start..at].to_vec() }, vals, liq))
}

fn read_section(blob: &[u8], s: usize, blocks: &mut [u16], liquid: &mut [u16]) -> Result<(), Error> {
    if blob.len() < 128 {
        return Err(bad("Version 12 section shorter than its cell table"));
    }
    for ci in 0..64 {
        let (_, vals, liq) = read_cell(blob, ci)?;
        let (xc, zc, yc) = (ci / 16, (ci / 4) % 4, ci % 4);
        for i in 0..64 {
            let (a, b, c) = (i / 16, (i / 4) % 4, i % 4);
            let idx = cell(xc * 4 + a, s * 16 + yc * 4 + c, zc * 4 + b);
            blocks[idx] = vals[i];
            liquid[idx] = liq[i];
        }
    }
    Ok(())
}

/// The values a cell's palette needs, in order of first appearance: each block value, then (where there is
/// liquid) the liquid value and the empty value.
fn needed_values(vals: &[u16; 64], liq: &[u16; 64]) -> Vec<u16> {
    let mut palette: Vec<u16> = Vec::new();
    let mut add = |v: u16| {
        if !palette.contains(&v) {
            palette.push(v);
        }
    };
    for i in 0..64 {
        add(vals[i]);
        if liq[i] != 0 {
            add(liq[i]);
            add(0);
        }
    }
    palette
}

/// 64 plain values (and 64 more for the liquid layer).
fn raw_cell(vals: &[u16; 64], liq: &[u16; 64], has_liquid: bool) -> StoredCell {
    let mut data = Vec::with_capacity(256);
    for v in vals {
        data.extend_from_slice(&v.to_le_bytes());
    }
    if has_liquid {
        for v in liq {
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    StoredCell { kind: 7 << 13 | if has_liquid { 0x1000 } else { 0 }, data }
}

/// A palette cell of `bits` bits per index over `palette` (padded with `0xFFFF`), the first matching
/// entry standing for each value.
fn palette_cell(palette: &[u16], bits: usize, vals: &[u16; 64], liq: &[u16; 64], has_liquid: bool) -> StoredCell {
    let mut data = Vec::new();
    let mut padded = palette.to_vec();
    padded.resize(1 << bits, 0xFFFF);
    for v in &padded {
        data.extend_from_slice(&v.to_le_bytes());
    }
    let layers: [&[u16; 64]; 2] = [vals, liq];
    for layer in &layers[..1 + usize::from(has_liquid)] {
        let mut words = [0u64; 4];
        for (i, v) in layer.iter().enumerate() {
            let idx = padded.iter().position(|p| p == v).expect("value is in its palette");
            for (j, w) in words.iter_mut().enumerate().take(bits) {
                *w |= (((idx >> j) & 1) as u64) << (63 - i);
            }
        }
        for w in words.iter().take(bits) {
            data.extend_from_slice(&w.to_be_bytes());
        }
    }
    StoredCell { kind: (bits as u16) << 13 | if has_liquid { 0x1000 } else { 0 }, data }
}

fn bits_for(entries: usize) -> usize {
    match entries {
        0..=2 => 1,
        3..=4 => 2,
        5..=8 => 3,
        _ => 4,
    }
}

/// A cell with no stored form: the palette in order of first appearance, as narrow as it can be.
fn fresh_cell(vals: &[u16; 64], liq: &[u16; 64]) -> StoredCell {
    let mut palette = needed_values(vals, liq);
    let has_liquid = liq.iter().any(|v| *v != 0);
    if palette.len() == 1 && palette[0] & 0xF000 == 0 {
        return StoredCell { kind: palette[0], data: Vec::new() }; // one value, small enough to be its own header
    }
    if palette.len() == 1 {
        palette.push(0); // a value too large for a header gets a two-entry palette
    }
    if palette.len() > 16 {
        return raw_cell(vals, liq, has_liquid);
    }
    palette_cell(&palette, bits_for(palette.len()), vals, liq, has_liquid)
}

/// A stored cell whose blocks changed, changed the way the game grows a cell: its palette is kept (entries
/// no block uses any more included), a new value takes the first free (`0xFFFF`) entry, and the palette
/// widens only when it is full.
fn grown_cell(old: &StoredCell, vals: &[u16; 64], liq: &[u16; 64]) -> StoredCell {
    let needed = needed_values(vals, liq);
    let has_liquid = liq.iter().any(|v| *v != 0);
    if needed.len() == 1 && needed[0] & 0xF000 == 0 {
        return StoredCell { kind: needed[0], data: Vec::new() };
    }
    let (mut palette, old_bits, old_liquid) = if old.kind & 0xF000 == 0 {
        (vec![old.kind], 1, false)
    } else {
        let code = (old.kind >> 13) as usize;
        let old_liquid = old.kind & 0x1000 != 0;
        if code == 7 {
            return raw_cell(vals, liq, has_liquid || old_liquid);
        }
        let palette = old.data[..2 << code].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        (palette, code, old_liquid)
    };
    // A layer of liquid, once there, stays (empty), with the empty value it points at.
    let liquid_layer = has_liquid || old_liquid;
    let mut wanted = needed;
    if liquid_layer && !wanted.contains(&0) {
        wanted.push(0);
    }
    for v in wanted {
        if !palette.contains(&v) {
            match palette.iter().position(|p| *p == 0xFFFF) {
                Some(free) => palette[free] = v,
                None => palette.push(v),
            }
        }
    }
    if palette.len() > 16 {
        return raw_cell(vals, liq, liquid_layer);
    }
    palette_cell(&palette, old_bits.max(bits_for(palette.len())), vals, liq, liquid_layer)
}

/// One section, or `None` when it holds neither blocks nor liquid and none was read. `stored` is the section as read, whose
/// cells keep their encoding while their blocks are the same (all of them unchanged: the section is
/// written back as read).
fn encode_section(s: usize, blocks: &[u16], liquid: &[u16], stored: Option<&[u8]>) -> Option<Vec<u8>> {
    let at = |xc: usize, zc: usize, yc: usize, i: usize| {
        let (a, b, c) = (i / 16, (i / 4) % 4, i % 4);
        cell(xc * 4 + a, s * 16 + yc * 4 + c, zc * 4 + b)
    };
    let mut cells: Vec<([u16; 64], [u16; 64])> = Vec::with_capacity(64);
    for ci in 0..64 {
        let (xc, zc, yc) = (ci / 16, (ci / 4) % 4, ci % 4);
        cells.push((std::array::from_fn(|i| blocks[at(xc, zc, yc, i)]), std::array::from_fn(|i| liquid[at(xc, zc, yc, i)])));
    }
    let old: Option<Vec<(StoredCell, [u16; 64], [u16; 64])>> =
        stored.filter(|b| b.len() >= 128).and_then(|b| (0..64).map(|ci| read_cell(b, ci).ok()).collect());
    if let (Some(blob), Some(old)) = (stored, &old) {
        if old.iter().zip(&cells).all(|((_, v, l), (nv, nl))| v == nv && l == nl) {
            return Some(blob.to_vec()); // the game keeps a section once made, even when it is all air again
        }
    }
    if old.is_none() && cells.iter().all(|(v, l)| v.iter().all(|b| *b == 0) && l.iter().all(|b| *b == 0)) {
        return None;
    }
    let mut header = [0u16; 64];
    let mut data: Vec<u8> = Vec::new();
    for (ci, (vals, liq)) in cells.iter().enumerate() {
        let enc = match old.as_ref().map(|o| &o[ci]) {
            Some((c, v, l)) if v == vals && l == liq => StoredCell { kind: c.kind, data: c.data.clone() },
            Some((c, _, _)) => grown_cell(c, vals, liq),
            None => fresh_cell(vals, liq),
        };
        if enc.kind & 0xF000 == 0 {
            header[ci] = enc.kind;
        } else {
            header[ci] = enc.kind | u16::try_from(data.len() / 4).expect("cell data offset fits 12 bits");
            data.extend_from_slice(&enc.data);
        }
    }
    // The 128-byte table, the cells in table order, then zeros up to a multiple of 256 bytes.
    let total = (128 + data.len()).div_ceil(256) * 256;
    let mut blob = Vec::with_capacity(total);
    for h in header {
        blob.extend_from_slice(&h.to_le_bytes());
    }
    blob.extend_from_slice(&data);
    blob.resize(total, 0);
    Some(blob)
}

// --- light ------------------------------------------------------------------------------------

/// Light is stored as two halves of the world (y 0 - 127, then 128 - 255), each a table of its 128
/// layers; a stored layer holds one nibble per column (`x * 16 + z`, the even one in the low bits).
fn light_cell(half: usize, layer: usize, column: usize) -> usize {
    cell(column / 16, half * 128 + layer, column % 16)
}

/// Reads both halves of one light array into `out`; returns each half's bytes as stored.
fn read_light(r: &mut Reader, out: &mut [u8]) -> Result<Vec<Vec<u8>>, Error> {
    let mut stored = Vec::with_capacity(2);
    for half in 0..2 {
        let start = r.at;
        let count = r.u32()? as usize;
        let table = r.take(128)?;
        let tiles = r.take(count.checked_mul(128).ok_or_else(|| bad("Version 12 tile count overflows"))?)?;
        for (e, &entry) in table.iter().enumerate() {
            let tile: Option<&[u8]> = match entry {
                0x80 => continue,
                0x81 => None,
                i if (i as usize) < count => Some(&tiles[i as usize * 128..i as usize * 128 + 128]),
                i => return Err(bad(format!("Version 12 light tile index {i} out of range ({count} stored)"))),
            };
            for s in 0..128 {
                let (lo, hi) = tile.map_or((15, 15), |t| (t[s] & 15, t[s] >> 4));
                set_nibble(out, light_cell(half, e, 2 * s), lo);
                set_nibble(out, light_cell(half, e, 2 * s + 1), hi);
            }
        }
        stored.push(r.b[start..r.at].to_vec());
    }
    Ok(stored)
}

/// Writes both halves of one light array. `stored` is the two halves as read (or empty): the game keeps a
/// half's tiles as they were made (in that order, and still stored when a layer turned all dark or all lit),
/// so a stored half keeps its table and tiles, a changed layer is rewritten in its tile, and a layer that
/// had none gets a new tile at the end. Without a stored half, uniform layers get no tile.
fn write_light(light: &[u8], sky: bool, stored: &[Vec<u8>], out: &mut Vec<u8>) {
    for half in 0..2 {
        let layer = |e: usize| -> Vec<u8> {
            (0..128).map(|s| nibble(light, light_cell(half, e, 2 * s)) | (nibble(light, light_cell(half, e, 2 * s + 1)) << 4)).collect()
        };
        let old = stored.get(half).filter(|b| b.len() >= 132).and_then(|b| {
            let count = u32::from_be_bytes(b[..4].try_into().unwrap()) as usize;
            let table: [u8; 128] = b[4..132].try_into().unwrap();
            (b.len() == 132 + count * 128 && table.iter().all(|&e| e == 0x80 || e == 0x81 || (e as usize) < count))
                .then(|| (table, b[132..].to_vec()))
        });
        let (mut table, mut tiles) = old.clone().unwrap_or(([if sky { 0x81u8 } else { 0x80 }; 128], Vec::new()));
        for (e, entry) in table.iter_mut().enumerate() {
            let tile = layer(e);
            let zero = tile.iter().all(|b| *b == 0);
            let full = tile.iter().all(|b| *b == 0xff);
            match *entry {
                i if i < 0x80 => tiles[i as usize * 128..i as usize * 128 + 128].copy_from_slice(&tile),
                0x80 if zero => {}
                0x81 if full => {}
                _ if zero => *entry = 0x80,
                _ if full && sky => *entry = 0x81,
                _ => {
                    *entry = (tiles.len() / 128) as u8;
                    tiles.extend_from_slice(&tile);
                }
            }
        }
        out.extend_from_slice(&((tiles.len() / 128) as u32).to_be_bytes());
        out.extend_from_slice(&table);
        out.extend_from_slice(&tiles);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn chunk() -> ChunkV12 {
        let mut c = ChunkV12 {
            x: -3,
            z: 7,
            last_update: 5,
            inhabited_time: 99,
            blocks: vec![0; CELLS],
            liquid: vec![0; CELLS],
            sky_light: vec![0xff; LIGHT_BYTES],
            block_light: vec![0; LIGHT_BYTES],
            height_map: vec![64; 256],
            terrain_populated: 0x7fe,
            biomes: vec![1; 256],
            extra: NamedTag { name: String::new(), tag: Tag::Compound(Compound::new()) },
            extra_raw: None,
            stored_sections: Vec::new(),
            stored_light: Vec::new(),
        };
        for x in 0..16 {
            for z in 0..16 {
                c.blocks[cell(x, 0, z)] = 0x70; // bedrock
                for y in 1..60 {
                    c.blocks[cell(x, y, z)] = if (x + z + y) % 11 == 0 { 0x11 } else { 0x10 };
                }
                c.blocks[cell(x, 60, z)] = 0x30;
                c.blocks[cell(x, 61, z)] = 0x20;
            }
        }
        c.liquid[cell(2, 61, 3)] = 0x80;
        c.blocks[cell(5, 70, 5)] = 0x1234; // an id above 255 that still fits a raw cell
        c.block_light[100] = 0x35;
        c
    }

    #[test]
    fn round_trips() {
        let c = chunk();
        let bytes = c.to_bytes().unwrap();
        assert!(is_v12(&bytes));
        let mut back = ChunkV12::parse(&bytes).unwrap();
        assert!(back.extra_raw.is_some());
        back.extra_raw = None; // only parsing sets these
        back.stored_sections = Vec::new();
        back.stored_light = Vec::new();
        assert_eq!(back, c);
        assert_eq!(ChunkV12::parse(&bytes).unwrap().to_bytes().unwrap(), bytes, "encoding is stable");
    }

    #[test]
    fn an_edit_through_the_tree_keeps_everything_else_as_read() {
        let bytes = chunk().to_bytes().unwrap();
        let read = ChunkV12::parse(&bytes).unwrap();
        // unchanged: the same bytes, with the water layer and the id above 255 the tree cannot hold
        let same = ChunkV12::from_level_tree_over(&read.to_level_tree(), &read).unwrap();
        assert_eq!(same.to_bytes().unwrap(), bytes);
        // one block changed at y 30: only section 1 is written again
        let mut tree = read.to_level_tree();
        let level = tree.tag.as_compound_mut().unwrap().get_mut("Level").unwrap().as_compound_mut().unwrap();
        let Some(Tag::ByteArray(ids)) = level.get_mut("Blocks") else { panic!() };
        ids[console_block_index(1, 30, 1)] = 0x30;
        let edited = ChunkV12::from_level_tree_over(&tree, &read).unwrap();
        let back = ChunkV12::parse(&edited.to_bytes().unwrap()).unwrap();
        assert_eq!(back.blocks[cell(1, 30, 1)], 0x300);
        assert_eq!((back.blocks[cell(5, 70, 5)], back.liquid[cell(2, 61, 3)]), (0x1234, 0x80));
        for s in 0..SECTIONS {
            if s != 1 {
                assert_eq!(back.stored_sections[s], read.stored_sections[s], "section {s}");
            }
        }
        assert_ne!(back.stored_sections[1], read.stored_sections[1]);
    }

    #[test]
    fn a_changed_cell_keeps_its_palette_and_grows_into_free_entries() {
        let mut vals = [0x10u16; 64];
        vals[5] = 0x11;
        let none = [0u16; 64];
        let old = fresh_cell(&vals, &none);
        assert_eq!(old.kind, 1 << 13);
        // the second value gone: its entry stays, the width too
        let kept = grown_cell(&old, &[0x10; 64], &none);
        assert_eq!(kept.kind, 0x10, "one value left: the cell is that value");
        let mut two = [0x10u16; 64];
        two[9] = 0x30;
        let grown = grown_cell(&old, &two, &none);
        assert_eq!(grown.kind, 2 << 13, "a third value widens the full two-entry palette");
        let pal: Vec<u16> = grown.data[..8].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        assert_eq!(pal, [0x10, 0x11, 0x30, 0xFFFF]);
        // a fourth value takes the free entry, no wider
        two[10] = 0x40;
        let again = grown_cell(&grown, &two, &none);
        assert_eq!(again.kind, 2 << 13);
        let pal: Vec<u16> = again.data[..8].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        assert_eq!(pal, [0x10, 0x11, 0x30, 0x40]);
    }

    #[test]
    fn a_section_that_fills_whole_blocks_of_256_gets_no_padding() {
        // a stone floor: 16 two-value cells of 2 x 2 + 8 bytes, 128 + 192 = 320, padded to 512
        let mut blocks = vec![0u16; CELLS];
        let liquid = vec![0u16; CELLS];
        for x in 0..16 {
            for z in 0..16 {
                blocks[cell(x, 0, z)] = 0x10;
            }
        }
        assert_eq!(encode_section(0, &blocks, &liquid, None).unwrap().len(), 512);
        // one cell of 20 values is stored raw (128 bytes): 128 + 128 = 256 exactly, so no padding
        let mut blocks = vec![0u16; CELLS];
        for (i, y) in (0..4).enumerate() {
            for z in 0..4 {
                for x in 0..4 {
                    blocks[cell(x, y, z)] = 0x10 * (1 + (i * 16 + z * 4 + x) as u16 % 20);
                }
            }
        }
        assert_eq!(encode_section(0, &blocks, &liquid, None).unwrap().len(), 256);
    }

    #[test]
    fn blocks_in_water_keep_their_block_in_the_tree() {
        // stairs in water, fence in water, plain water, an unmapped aquatic id with water
        assert_eq!(tree_value(0x8352, 0x80), 0x352);
        assert_eq!(tree_value(0x8550, 0x80), 0x550);
        assert_eq!(tree_value(0x8000, 0x80), 0x80);
        assert_eq!(tree_value(0x9020, 0x80), 0x80);
        assert_eq!(tree_value(0x10, 0), 0x10);
    }

    #[test]
    fn aquatic_blocks_with_an_empty_liquid_layer_are_still_water() {
        // Seagrass (0x90E0) and bubble columns (0x9101) in a PS3 save mostly have no liquid value: the
        // in-water bit alone says there is water, so the tree must not leave a hole.
        assert_eq!(tree_value(0x90e0, 0), 0x80);
        assert_eq!(tree_value(0x9101, 0), 0x80);
        assert_eq!(tree_value(0x9020, 0), 0x80);
        // Coral blocks (259) are not in water and have no one-byte id: they stay empty.
        assert_eq!(tree_value(0x1030, 0), 0);
    }

    #[test]
    fn flagged_blocks_are_written_in_water_and_survive_a_round_trip() {
        let c = chunk();
        let mut tree = c.to_level_tree();
        let mut flags = vec![0i8; CELLS];
        let at = console_block_index(5, 61, 9);
        flags[at] = 1;
        tree.tag.as_compound_mut().unwrap().get_mut("Level").unwrap().as_compound_mut().unwrap().insert(IN_WATER_KEY.into(), Tag::ByteArray(flags));
        let v = ChunkV12::from_level_tree(&tree).unwrap();
        let i = cell(5, 61, 9);
        assert_eq!(v.blocks[i], IN_WATER | c.blocks[i]);
        assert_eq!(v.liquid[i], 0x80);
        let again = ChunkV12::parse(&v.to_bytes().unwrap()).unwrap();
        assert_eq!((again.blocks[i], again.liquid[i]), (v.blocks[i], 0x80));
        // reading it back as a tree keeps the block
        let back = again.to_level_tree();
        let level = back.tag.get("Level").unwrap();
        let Some(Tag::ByteArray(b)) = level.get("Blocks") else { panic!() };
        assert_eq!(b[at] as u8, (c.blocks[i] >> 4) as u8);
    }

    #[test]
    fn extended_cells_are_written_as_given_with_their_water() {
        let c = chunk();
        let mut tree = c.to_level_tree();
        let at = console_block_index(3, 62, 4);
        let (seagrass, pumpkin) = (0x90E0u16, 0x1010u16);
        let at2 = console_block_index(7, 70, 2);
        let pairs = vec![at as i32, i32::from(seagrass), at2 as i32, i32::from(pumpkin)];
        tree.tag.as_compound_mut().unwrap().get_mut("Level").unwrap().as_compound_mut().unwrap().insert(EXTENDED_KEY.into(), Tag::IntArray(pairs));
        let v = ChunkV12::parse(&ChunkV12::from_level_tree(&tree).unwrap().to_bytes().unwrap()).unwrap();
        assert_eq!((v.blocks[cell(3, 62, 4)], v.liquid[cell(3, 62, 4)]), (seagrass, 0x80));
        assert_eq!((v.blocks[cell(7, 70, 2)], v.liquid[cell(7, 70, 2)]), (pumpkin, 0));
        // read back as a tree: the seagrass leaves its water, the pumpkin stands in as the faced one
        assert_eq!(tree_value(seagrass, 0x80), 0x80);
        assert_eq!(tree_value(pumpkin, 0), 0x860);
    }

    #[test]
    fn many_distinct_values_use_raw_cells() {
        let mut c = chunk();
        for (i, y) in (0..4).enumerate() {
            for z in 0..4 {
                for x in 0..4 {
                    c.blocks[cell(x, 100 + y, z)] = 0x10 * (1 + (i * 16 + z * 4 + x) as u16 % 40); // 20+ distinct values
                }
            }
        }
        let back = ChunkV12::parse(&c.to_bytes().unwrap()).unwrap();
        assert_eq!(back.blocks, c.blocks);
    }

    #[test]
    fn level_tree_round_trip_keeps_blocks_and_light() {
        let c = chunk();
        let tree = c.to_level_tree();
        let again = ChunkV12::from_level_tree(&tree).unwrap();
        // The liquid layer and ids above 255 have no place in the tree.
        for i in 0..CELLS {
            assert_eq!(again.blocks[i], tree_value(c.blocks[i], c.liquid[i]), "cell {i}");
        }
        assert_eq!(again.sky_light, c.sky_light);
        assert_eq!(again.block_light, c.block_light);
        assert_eq!((again.x, again.z, again.inhabited_time), (c.x, c.z, c.inhabited_time));
    }

    #[test]
    fn rejects_truncated_and_foreign_data() {
        let bytes = chunk().to_bytes().unwrap();
        for cut in [10, 40, 200, bytes.len() / 2, bytes.len() - 3] {
            assert!(ChunkV12::parse(&bytes[..cut]).is_err(), "cut at {cut}");
        }
        let mut other = bytes.clone();
        other[1] = 8;
        assert!(ChunkV12::parse(&other).is_err());
    }
}
