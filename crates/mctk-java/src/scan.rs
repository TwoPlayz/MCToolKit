//! Finds a chunk's blocks and biomes in its NBT bytes without making tags of the rest of it.
//!
//! [`Chunk`](crate::Chunk) holds all of a chunk, to look at it closely or to change it. The map
//! needs the top blocks of every chunk of a world: here a palette entry is only read when it is
//! asked for, and a section's numbers when they are unpacked.

use std::ops::Range;

use mctk_nbt::{Flavor, Tag, TagType, Walker, value_from_bytes};

use crate::chunk::{SECTION_BIOMES, SECTION_BLOCKS, biome_name};
use crate::{BlockState, bits_for};

/// The memory of a [`ChunkScan`], used again for one chunk after another.
#[derive(Default)]
pub struct ScanBuffer {
    sections: Vec<SectionScan>,
    /// Where the palette entries of all the sections are, one palette after another.
    entries: Vec<Range<usize>>,
}

/// A chunk of 1.18 or later, its sections found but not read.
pub struct ChunkScan<'a> {
    bytes: &'a [u8],
    /// Lowest first.
    pub sections: &'a [SectionScan],
    entries: &'a [Range<usize>],
    /// Where the list of its block entities is.
    block_entities: Option<Range<usize>>,
}

#[derive(Debug, Clone)]
pub struct SectionScan {
    pub y: i8,
    pub blocks: Option<PaletteScan>,
    /// 4×4×4 biome cells.
    pub biomes: Option<PaletteScan>,
}

/// A palette and the packed numbers of its entries (see
/// [`PalettedContainer`](crate::PalettedContainer)), where they lie in the chunk's bytes.
#[derive(Debug, Clone)]
pub struct PaletteScan {
    /// What the entries are: all strings, or all compounds.
    kind: TagType,
    entries: Range<usize>,
    /// Bits to a number; 0 for a palette of one entry, which needs no numbers.
    bits: u32,
    longs: Range<usize>,
}

/// A palette entry as it is stored. The same bytes always read as the same block or biome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaletteEntry<'a> {
    pub kind: TagType,
    pub bytes: &'a [u8],
}

impl ScanBuffer {
    /// Goes through a chunk's NBT bytes. A chunk found here is one that
    /// [`Chunk::from_nbt`](crate::Chunk::from_nbt) reads too, with the same in it. `None` for any
    /// other, and for one with something unusual about it (from before 1.18, numbers packed wider
    /// than they need be, a part that is missing or is not what it always is): those are left to
    /// `from_nbt`.
    pub fn scan<'a>(&'a mut self, bytes: &'a [u8]) -> Option<ChunkScan<'a>> {
        let ScanBuffer { sections, entries } = self;
        sections.clear();
        entries.clear();
        let (mut found, mut x, mut z) = (false, false, false);
        let mut block_entities = None;
        Walker::new(bytes)?.compound(|w, ty, name| {
            match (name, ty) {
                (b"sections", TagType::List) if !found => {
                    found = true;
                    return w.list(|w, ty| {
                        if ty != TagType::Compound {
                            return None;
                        }
                        sections.push(section(w, entries)?);
                        Some(())
                    });
                }
                (b"xPos", TagType::Int) => x = true,
                (b"zPos", TagType::Int) => z = true,
                (b"block_entities", TagType::List) => {
                    let at = w.at();
                    w.skip(ty)?;
                    block_entities = Some(at..w.at());
                    return Some(());
                }
                // (Before 1.18 all of a chunk was in `Level`.)
                (b"sections" | b"xPos" | b"zPos" | b"Level", _) => return None,
                _ => {}
            }
            pass(w, ty, name)
        })?;
        if !(found && x && z) {
            return None;
        }
        sections.sort_by_key(|s| s.y);
        Some(ChunkScan {
            bytes,
            sections,
            entries,
            block_entities,
        })
    }
}

impl<'a> ChunkScan<'a> {
    pub fn entries(&self, palette: &PaletteScan) -> impl Iterator<Item = PaletteEntry<'a>> {
        let (bytes, kind) = (self.bytes, palette.kind);
        self.entries[palette.entries.clone()]
            .iter()
            .map(move |at| PaletteEntry {
                kind,
                bytes: &bytes[at.clone()],
            })
    }

    /// The list of the saved data of its block entities, if it has one.
    pub fn block_entities(&self) -> Option<Tag> {
        let at = self.block_entities.clone()?;
        value_from_bytes(TagType::List, &self.bytes[at], Flavor::Java).ok()
    }

    /// Unpacks a palette's numbers into `out`, which holds one for each block of the section (see
    /// [`block_index`](crate::block_index)) or each biome cell.
    pub fn unpack(&self, palette: &PaletteScan, out: &mut [u16]) {
        let bits = palette.bits;
        if bits == 0 {
            out.fill(0);
            return;
        }
        let (per_long, mask) = (64 / bits as usize, (1u64 << bits) - 1);
        let longs = self.bytes[palette.longs.clone()].chunks_exact(8);
        for (bytes, out) in longs.zip(out.chunks_mut(per_long)) {
            let mut left = long(bytes);
            for n in out {
                *n = (left & mask) as u16;
                left >>= bits;
            }
        }
    }
}

impl PaletteEntry<'_> {
    fn read(&self) -> Option<Tag> {
        value_from_bytes(self.kind, self.bytes, Flavor::Java).ok()
    }

    /// The block, for the entry of a palette of blocks.
    pub fn block(&self) -> BlockState {
        let state = self.read().as_ref().and_then(BlockState::from_palette_entry);
        state.expect("checked by the scan")
    }

    /// The biome, for the entry of a palette of biomes.
    pub fn biome(&self) -> String {
        let name = self.read().as_ref().and_then(biome_name);
        name.expect("checked by the scan")
    }
}

/// Goes over an entry nothing is wanted of. Not if its name has more than plain characters in it:
/// it may be one that is looked for, spelled as only the full reader can tell.
fn pass(w: &mut Walker<'_>, ty: TagType, name: &[u8]) -> Option<()> {
    if name.is_ascii() { w.skip(ty) } else { None }
}

fn section(w: &mut Walker<'_>, entries: &mut Vec<Range<usize>>) -> Option<SectionScan> {
    let (mut y, mut blocks, mut biomes) = (None, None, None);
    w.compound(|w, ty, name| {
        match (name, ty) {
            (b"Y", TagType::Byte) if y.is_none() => y = Some(w.byte()?),
            (b"block_states", TagType::Compound) if blocks.is_none() => {
                blocks = Some(palette(w, entries, SECTION_BLOCKS, 4, block_entry)?);
            }
            (b"biomes", TagType::Compound) if biomes.is_none() => {
                biomes = Some(palette(w, entries, SECTION_BIOMES, 1, biome_entry)?);
            }
            (b"Y" | b"block_states" | b"biomes", _) => return None,
            _ => return pass(w, ty, name),
        }
        Some(())
    })?;
    Some(SectionScan {
        y: y?,
        blocks,
        biomes,
    })
}

/// Finds a palette and its `size` numbers of at least `min_bits` bits. `entry` goes over one entry
/// of it, if that is one that reads.
fn palette(
    w: &mut Walker<'_>,
    entries: &mut Vec<Range<usize>>,
    size: usize,
    min_bits: u32,
    entry: impl Fn(&mut Walker<'_>, TagType) -> Option<()>,
) -> Option<PaletteScan> {
    let first = entries.len();
    let (mut kind, mut data) = (None, None);
    w.compound(|w, ty, name| match (name, ty) {
        (b"palette", TagType::List) if kind.is_none() => w.list(|w, ty| {
            kind = Some(ty);
            let at = w.at();
            entry(w, ty)?;
            entries.push(at..w.at());
            Some(())
        }),
        (b"data", TagType::LongArray) if data.is_none() => {
            let longs = w.longs()?;
            data = Some((w.at() - longs.len()..w.at(), longs));
            Some(())
        }
        (b"palette" | b"data", _) => None,
        _ => pass(w, ty, name),
    })?;
    let len = entries.len() - first;
    let bits = bits_for(len, min_bits);
    let mut found = PaletteScan {
        kind: kind?,
        entries: first..entries.len(),
        bits,
        longs: 0..0,
    };
    if bits > 0 {
        let (at, longs) = data?;
        let usual = bits <= 16 && longs.len() == size.div_ceil(64 / bits as usize) * 8;
        if !usual || !all_below(longs, bits, size, len) {
            return None;
        }
        found.longs = at;
    }
    Some(found)
}

/// Goes over the entry of a palette of blocks, if [`BlockState::from_palette_entry`] reads it.
fn block_entry(w: &mut Walker<'_>, ty: TagType) -> Option<()> {
    if ty != TagType::Compound {
        return text(w, ty);
    }
    let mut named = false;
    w.compound(|w, ty, name| match name {
        b"" | b"id" | b"Name" => {
            named = true;
            text(w, ty)
        }
        b"properties" | b"Properties" if ty == TagType::Compound => {
            w.compound(|w, ty, _| text(w, ty))
        }
        b"properties" | b"Properties" => None,
        _ => pass(w, ty, name),
    })?;
    named.then_some(())
}

/// Goes over the entry of a palette of biomes, if [`biome_name`] reads it.
fn biome_entry(w: &mut Walker<'_>, ty: TagType) -> Option<()> {
    if ty != TagType::Compound {
        return text(w, ty);
    }
    let mut named = false;
    w.compound(|w, ty, name| match name {
        b"" => {
            named = true;
            text(w, ty)
        }
        _ => pass(w, ty, name),
    })?;
    named.then_some(())
}

fn text(w: &mut Walker<'_>, ty: TagType) -> Option<()> {
    if ty == TagType::String { w.string().map(|_| ()) } else { None }
}

fn long(bytes: &[u8]) -> u64 {
    u64::from_be_bytes(bytes.try_into().expect("eight bytes"))
}

/// Whether each of the `size` numbers of `bits` bits in `longs` is below `len`.
///
/// Every section of a chunk is looked at, so this goes by whole longs: the numbers in the even and
/// in the odd places are taken apart, which leaves a free bit above each, and what `len` is short
/// of all that fits is added to them. Only a number that is too big reaches its free bit.
fn all_below(longs: &[u8], bits: u32, size: usize, len: usize) -> bool {
    let fits = 1usize << bits;
    if len == fits {
        return true;
    }
    let per_long = 64 / bits as usize;
    // The lowest bit of every other one of `n` numbers.
    let lowest = |n: usize| (0..n).step_by(2).fold(0u64, |m, i| m | 1 << (i * bits as usize));
    let (even, odd) = (lowest(per_long), lowest(per_long - 1));
    let (mask, short) = (fits as u64 - 1, (fits - len) as u64);
    let reach = |long: u64| {
        ((long & (even * mask)) + even * short) | (((long >> bits) & (odd * mask)) + odd * short)
    };
    // The last long may hold fewer numbers than fit; what is above them does not count.
    let (most, last) = longs.split_at(longs.len() - 8);
    let used = (size - most.len() / 8 * per_long) * bits as usize;
    let last = reach(long(last) & (u64::MAX >> (64 - used)));
    let reached = most.chunks_exact(8).fold(last, |r, l| r | reach(long(l)));
    reached & (even << bits) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `size` numbers packed as a chunk holds them, and what is above them in the last long.
    fn packed(numbers: &[u16], bits: u32, above: u64) -> Vec<u8> {
        let per_long = 64 / bits as usize;
        let mut longs: Vec<u64> = numbers
            .chunks(per_long)
            .map(|c| (0..).zip(c).fold(0, |l, (i, n)| l | u64::from(*n) << (i * bits)))
            .collect();
        let used = (numbers.len() - (longs.len() - 1) * per_long) * bits as usize;
        if used < 64 {
            *longs.last_mut().unwrap() |= above << used;
        }
        longs.iter().flat_map(|l| l.to_be_bytes()).collect()
    }

    #[test]
    fn a_number_outside_the_palette_is_seen_wherever_it_is() {
        for (size, bits) in [(4096, 4), (4096, 5), (4096, 6), (4096, 7), (4096, 9), (64, 1), (64, 2), (64, 3), (64, 6)] {
            let fits = 1usize << bits;
            for len in [fits / 2 + 1, fits - 1, fits] {
                let mut numbers: Vec<u16> = (0..size).map(|i| ((i * 7919) % len) as u16).collect();
                assert!(all_below(&packed(&numbers, bits, u64::MAX), bits, size, len));
                for at in [0, 1, size / 2, size - 2, size - 1] {
                    let was = std::mem::replace(&mut numbers[at], len as u16);
                    let seen = !all_below(&packed(&numbers, bits, 0), bits, size, len);
                    assert!(seen || len == fits, "{bits} bits, {len} entries, number {at}");
                    numbers[at] = was;
                }
            }
        }
    }
}
