//! Console chunk NBT: McRegion-style `Level` compound with full-height block columns.
//!
//! `Blocks` holds one numeric id per block and `Data`/`SkyLight`/`BlockLight` one nibble
//! per block. Worlds are 128 blocks tall (older saves) or 256 (newer). Indices are stored
//! in 128-tall halves, each in XZY order: `half * 32768 + (y % 128) + z * 128 + x * 2048`
//! (verified against bedrock at y = 0 and the HeightMap on Xbox 360 and PS3 saves).

use mctk_nbt::{NamedTag, Tag};

use crate::v12::{VIEW_KEY, tree_value, water_of};
use crate::{Error, bad};

pub fn console_block_index(x: usize, y: usize, z: usize) -> usize {
    (y / 128) * 32768 + (y % 128) + z * 128 + x * 2048
}

/// A block's data value in Java 1.12, from the one a console chunk has. They are the same for every block but the
/// cauldron: its water goes from 0 to 6 there and from 0 to 3 in Java.
pub fn java_data(id: u8, data: u8) -> u8 {
    if id == 118 { data.div_ceil(2).min(3) } else { data }
}

/// The inverse of [`java_data`].
pub fn console_data(id: u8, data: u8) -> u8 {
    if id == 118 { (data * 2).min(6) } else { data }
}

/// A console chunk, kept as its NBT tree with typed access to blocks.
#[derive(Debug, Clone, PartialEq)]
pub struct ConsoleChunk {
    pub x: i32,
    pub z: i32,
    /// World height: 128 or 256.
    pub height: usize,
    root: NamedTag,
    /// Which pair of the list a Version 12 chunk's tree has (see [`V12_VIEW_KEY`](crate::V12_VIEW_KEY)) each block is, by
    /// its place in the block arrays: 0 for a block that is not on it, else the pair's number, from 1. Empty for the older
    /// chunks, which have no list. (Looking a block up in the list itself took as long as the list is.)
    listed: Vec<u32>,
}

impl ConsoleChunk {
    pub fn from_nbt(root: NamedTag) -> Result<Self, Error> {
        let level = root
            .tag
            .get("Level")
            .ok_or_else(|| bad("chunk without Level"))?;
        let x = level
            .get("xPos")
            .and_then(Tag::as_i64)
            .ok_or_else(|| bad("chunk without xPos"))? as i32;
        let z = level
            .get("zPos")
            .and_then(Tag::as_i64)
            .ok_or_else(|| bad("chunk without zPos"))? as i32;
        let height = match level.get("Blocks") {
            Some(Tag::ByteArray(b)) if b.len() == 32768 || b.len() == 65536 => b.len() / 256,
            Some(Tag::ByteArray(b)) => {
                return Err(bad(format!("unexpected Blocks length {}", b.len())));
            }
            _ => return Err(bad("chunk without Blocks")),
        };
        let mut listed = Vec::new();
        if let Some(Tag::IntArray(pairs)) = level.get(VIEW_KEY) {
            listed = vec![0; height * 256];
            for (n, p) in pairs.chunks_exact(2).enumerate() {
                if let Some(at) = listed.get_mut(p[0] as usize) {
                    *at = n as u32 + 1;
                }
            }
        }
        Ok(ConsoleChunk { x, z, height, root, listed })
    }

    pub fn to_nbt(&self) -> &NamedTag {
        &self.root
    }

    fn array(&self, key: &str) -> Option<&[i8]> {
        match self.root.tag.get("Level")?.get(key)? {
            Tag::ByteArray(a) => Some(a),
            _ => None,
        }
    }

    fn array_mut(&mut self, key: &str) -> Option<&mut Vec<i8>> {
        match self
            .root
            .tag
            .as_compound_mut()?
            .get_mut("Level")?
            .as_compound_mut()?
            .get_mut(key)?
        {
            Tag::ByteArray(a) => Some(a),
            _ => None,
        }
    }

    fn nibble(arr: &[i8], i: usize) -> u8 {
        let b = arr.get(i / 2).copied().unwrap_or(0) as u8;
        if i % 2 == 0 { b & 0x0f } else { b >> 4 }
    }

    /// Block id and data value at chunk-local x/z (0–15) and y.
    pub fn block(&self, x: usize, y: usize, z: usize) -> Option<(u8, u8)> {
        if x >= 16 || z >= 16 || y >= self.height {
            return None;
        }
        let i = console_block_index(x, y, z);
        let id = *self.array("Blocks")?.get(i)? as u8;
        let data = self.array("Data").map_or(0, |d| Self::nibble(d, i));
        Some((id, data))
    }

    /// The ids and the data values of all its blocks, a layer after another from the lowest up, each row by row (z, then x).
    /// (Asked for one by one, each search of the tree for the two lists took far longer than the block itself.)
    pub fn blocks(&self) -> (Vec<u8>, Vec<u8>) {
        let (blocks, data) = (self.array("Blocks").unwrap_or(&[]), self.array("Data").unwrap_or(&[]));
        let places = (0..self.height * 256).map(|i| console_block_index(i % 16, i / 256, i / 16 % 16));
        places.map(|at| (blocks.get(at).map_or(0, |b| *b as u8), Self::nibble(data, at))).unzip()
    }

    pub fn set_block(
        &mut self,
        x: usize,
        y: usize,
        z: usize,
        id: u8,
        data: u8,
    ) -> Result<(), Error> {
        if x >= 16 || z >= 16 || y >= self.height {
            return Err(bad("block position outside the chunk"));
        }
        let i = console_block_index(x, y, z);
        self.array_mut("Blocks")
            .ok_or_else(|| bad("chunk without Blocks"))?[i] = id as i8;
        if let Some(d) = self.array_mut("Data") {
            let b = d[i / 2] as u8;
            d[i / 2] = if i % 2 == 0 {
                (b & 0xf0) | (data & 0x0f)
            } else {
                (b & 0x0f) | (data << 4)
            } as i8;
        }
        // (What was here before is not on the list any more: the save would put it back.)
        self.list(i, None);
        Ok(())
    }

    /// Whether the chunk holds blocks the one-byte ids cannot say: those of the Version 12 layout do.
    pub fn holds_extended(&self) -> bool {
        !self.listed.is_empty()
    }

    /// The block at a place as a Version 12 chunk has it, where the one-byte ids cannot say it: an id above 255, or a
    /// block in water (bit 15). `None` for every other block, and in the older chunks.
    pub fn extended(&self, x: usize, y: usize, z: usize) -> Option<u16> {
        if x >= 16 || z >= 16 || y >= self.height {
            return None;
        }
        let pair = (*self.listed.get(console_block_index(x, y, z))? as usize).checked_sub(1)?;
        match self.root.tag.get("Level")?.get(VIEW_KEY)? {
            Tag::IntArray(v) => v.get(2 * pair + 1).map(|v| *v as u16),
            _ => None,
        }
    }

    /// Sets a block the one-byte ids cannot say (see [`extended`](Self::extended)), as if it had been read from the file.
    /// The older chunks have no place for one.
    pub fn set_extended(&mut self, x: usize, y: usize, z: usize, value: u16) -> Result<(), Error> {
        if !self.holds_extended() {
            return Err(bad("block: this chunk's layout has no such block"));
        }
        let shown = tree_value(value, water_of(value));
        self.set_block(x, y, z, (shown >> 4) as u8, (shown & 15) as u8)?;
        self.list(console_block_index(x, y, z), Some(value));
        Ok(())
    }

    /// Puts a block (by its place in the block arrays) on a Version 12 chunk's list with this value, or takes it off.
    fn list(&mut self, i: usize, value: Option<u16>) {
        let Some(pair) = self.listed.get(i).map(|n| *n as usize) else { return };
        if pair == 0 && value.is_none() {
            return;
        }
        let level = self.root.tag.as_compound_mut().and_then(|r| r.get_mut("Level")).and_then(Tag::as_compound_mut);
        let Some(Tag::IntArray(v)) = level.and_then(|l| l.get_mut(VIEW_KEY)) else { return };
        let last = v.len() / 2;
        v.truncate(2 * last);
        match value {
            Some(value) if pair == 0 => {
                v.extend([i as i32, i32::from(value)]);
                self.listed[i] = last as u32 + 1;
            }
            Some(value) => v[2 * pair - 1] = i32::from(value),
            None => {
                // (The last pair takes its place, so clearing a chunk full of them does not move the list along each time.)
                let moved = v[2 * last - 2] as usize;
                v.copy_within(2 * last - 2.., 2 * pair - 2);
                v.truncate(2 * last - 2);
                if let Some(at) = self.listed.get_mut(moved) {
                    *at = pair as u32;
                }
                self.listed[i] = 0;
            }
        }
    }

    /// One above the highest block of a column (0 for an empty one), as the height map has it. The blocks the one-byte ids
    /// show as air are blocks too.
    pub fn column_height(&self, x: usize, z: usize) -> usize {
        let Some(ids) = self.array("Blocks") else { return 0 };
        let filled = |i: usize| ids[i] != 0 || self.listed.get(i).is_some_and(|n| *n != 0);
        (0..self.height).rev().find(|&y| filled(console_block_index(x, y, z))).map_or(0, |y| y + 1)
    }

    /// The biome (its legacy number) of the column at x, z (0 to 15), if the chunk keeps them.
    pub fn biome(&self, x: usize, z: usize) -> Option<u8> {
        let a = self.array("Biomes").filter(|a| a.len() == 256)?;
        a.get(z * 16 + x).map(|b| *b as u8)
    }

    /// Gives the column at x, z (0 to 15) a biome (its legacy number). False where the chunk keeps none.
    pub fn set_biome(&mut self, x: usize, z: usize, id: u8) -> bool {
        if x >= 16 || z >= 16 {
            return false;
        }
        match self.array_mut("Biomes") {
            Some(a) if a.len() == 256 => {
                a[z * 16 + x] = id as i8;
                true
            }
            _ => false,
        }
    }

    /// Highest non-air block in a column.
    pub fn top_block(&self, x: usize, z: usize) -> Option<(usize, u8)> {
        (0..self.height).rev().find_map(|y| {
            self.block(x, y, z)
                .filter(|(id, _)| *id != 0)
                .map(|(id, _)| (y, id))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mctk_nbt::Compound;

    fn chunk(height: usize) -> ConsoleChunk {
        let mut level = Compound::new();
        level.insert("xPos".into(), Tag::Int(3));
        level.insert("zPos".into(), Tag::Int(-4));
        level.insert("Blocks".into(), Tag::ByteArray(vec![0; height * 256]));
        level.insert("Data".into(), Tag::ByteArray(vec![0; height * 128]));
        let mut root = Compound::new();
        root.insert("Level".into(), Tag::Compound(level));
        ConsoleChunk::from_nbt(NamedTag {
            name: String::new(),
            tag: Tag::Compound(root),
        })
        .unwrap()
    }

    #[test]
    fn index_layout() {
        assert_eq!(console_block_index(0, 0, 0), 0);
        assert_eq!(console_block_index(0, 1, 0), 1);
        assert_eq!(console_block_index(0, 0, 1), 128);
        assert_eq!(console_block_index(1, 0, 0), 2048);
        assert_eq!(console_block_index(0, 128, 0), 32768);
        assert_eq!(console_block_index(15, 255, 15), 65535);
    }

    #[test]
    fn set_and_get_blocks_in_both_heights() {
        for height in [128, 256] {
            let mut c = chunk(height);
            c.set_block(5, height - 1, 9, 17, 2).unwrap();
            c.set_block(5, 0, 9, 7, 0).unwrap();
            assert_eq!(c.block(5, height - 1, 9), Some((17, 2)));
            assert_eq!(c.block(5, 0, 9), Some((7, 0)));
            assert_eq!(c.top_block(5, 9), Some((height - 1, 17)));
            assert!(c.block(0, height, 0).is_none());
            // All of them at once are the same ones.
            c.set_block(11, 70, 4, 200, 13).unwrap();
            let (ids, datas) = c.blocks();
            assert_eq!((ids.len(), datas.len()), (height * 256, height * 256));
            assert!((0..ids.len()).all(|i| c.block(i % 16, i / 256, i / 16 % 16) == Some((ids[i], datas[i]))));
        }
    }
}
