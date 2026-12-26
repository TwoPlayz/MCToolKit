//! Java chunks read for the flat map alone. Only the sections a column comes down to are taken apart, and what a block or
//! a biome is to the map is worked out once, however many chunks have it. (Read whole, as for editing, the chunks took
//! nearly all of the time a world needs to show the first time.)

use std::cell::RefCell;
use std::collections::HashMap;

use mctk_anvil::{Region, Unpacker};
use mctk_java::{BlockState, ChunkScan, PaletteEntry, ScanBuffer};
use mctk_nbt::TagType;

use super::{Cell, Column, ColumnSoFar, Painted, Resolved, cell_of, hidden_block, intern_biome, java_map_name, paint, paint_whole, resolve};

/// Draws a chunk of a region; `None` when there is none there or it cannot be read.
pub(super) fn paint_chunk(region: &Region, lx: usize, lz: usize, max_y: i32, min_y: i32) -> Option<Box<Painted>> {
    thread_local! {
        static READER: RefCell<Reader> = Default::default();
    }
    let stored = region.stored_chunk(lx, lz).ok()??;
    READER.with_borrow_mut(|r| {
        let bytes = r.unpacker.unpack(&stored).ok()?;
        match r.found.scan(bytes) {
            Some(chunk) => Some(r.tops.paint(&chunk, max_y, min_y)),
            // An older version, or something unusual about it.
            None => paint_whole(bytes, max_y, min_y),
        }
    })
}

/// What a thread that draws chunks keeps from one to the next.
#[derive(Default)]
struct Reader {
    unpacker: Unpacker,
    found: ScanBuffer,
    tops: Tops,
}

#[derive(Default)]
struct Tops {
    blocks: Known<Block>,
    biomes: Biomes,
    /// The sections of this chunk that a column came down to, top first: the first `used` (the others are there for their
    /// memory). `left` more are under them.
    open: Vec<Open>,
    used: usize,
    left: usize,
}

/// A section taken apart.
#[derive(Default)]
struct Open {
    /// Its place among the chunk's sections, the height of its lowest blocks, and which layers from there are looked at.
    section: usize,
    foot: i32,
    heights: std::ops::Range<usize>,
    /// Which entry of its palette each block is.
    entries: Vec<u16>,
    /// What each entry is, and its number in `Tops::blocks`.
    palette: Vec<(Cell, usize)>,
}

/// A block state as the map has it.
struct Block {
    state: BlockState,
    cell: Cell,
    name: String,
    /// Worked out when a column shows it.
    plain: Option<Resolved>,
    /// The same of grass, leaves and the like in each biome (by its number, the first for none known). The inner `None` is
    /// for a block that is hidden there.
    tinted: Vec<Option<Option<Resolved>>>,
}

struct Biome {
    name: String,
    /// Its number on the map, once it is on it.
    id: Option<u16>,
}

/// What was worked out for the palette entries met so far, by their bytes.
struct Known<T> {
    /// (Strings and compounds apart: the same bytes could be either.)
    numbers: [HashMap<Box<[u8]>, usize>; 2],
    list: Vec<T>,
}

impl<T> Default for Known<T> {
    fn default() -> Self {
        Known { numbers: Default::default(), list: Vec::new() }
    }
}

impl<T> Known<T> {
    /// The number of a palette entry; `make` works out what is kept for one not met before.
    fn number(&mut self, entry: PaletteEntry, make: impl FnOnce() -> T) -> usize {
        let numbers = &mut self.numbers[usize::from(entry.kind == TagType::Compound)];
        if let Some(n) = numbers.get(entry.bytes) {
            return *n;
        }
        let n = self.list.len();
        self.list.push(make());
        numbers.insert(entry.bytes.into(), n);
        n
    }
}

/// The most block states kept (each thread has its own, and a world full of mods has no end of them).
const MOST_KNOWN: usize = 10_000;

impl Tops {
    fn paint(&mut self, chunk: &ChunkScan, max_y: i32, min_y: i32) -> Box<Painted> {
        if self.blocks.list.len() > MOST_KNOWN {
            self.blocks = Known::default();
        }
        (self.used, self.left) = (0, chunk.sections.len());
        self.biomes.cells.clear();
        let mut cols = [None; 256];
        for z in 0..16 {
            for x in 0..16 {
                cols[z * 16 + x] = self.column(chunk, x, z, max_y, min_y);
            }
        }
        // (Most columns end in the same section, so it is not looked for each time.)
        let mut section = (i32::MAX, None);
        paint(&cols, |x, z, y| {
            let sy = y.div_euclid(16);
            if section.0 != sy {
                section = (sy, chunk.sections.iter().position(|s| s.y as i32 == sy));
            }
            let biome = section.1.and_then(|s| self.biomes.at(chunk, s, x, y.rem_euclid(16) as usize, z));
            biome.map_or(0, |b| self.biomes.known.list[b].id())
        })
    }

    /// The column at `x`, `z`, as [`super::JavaView::column`] makes it.
    fn column(&mut self, chunk: &ChunkScan, x: usize, z: usize, max_y: i32, min_y: i32) -> Option<Column> {
        let mut column = ColumnSoFar::default();
        let mut next = 0;
        while next < self.used || self.open_next(chunk, max_y, min_y) {
            let open = &self.open[next];
            next += 1;
            for y in open.heights.clone().rev() {
                let by = open.foot + y as i32;
                let (cell, n) = open.palette[open.entries[mctk_java::block_index(x, y, z)] as usize];
                let shown = match cell {
                    Cell::Air | Cell::Hidden => None,
                    Cell::Plain => Some(self.blocks.list[n].plain()),
                    Cell::Tinted => {
                        let biome = self.biomes.at(chunk, open.section, x, y, z);
                        self.blocks.list[n].tinted(biome.map(|b| (b, self.biomes.known.list[b].name.as_str())))
                    }
                };
                if shown.is_some_and(|r| !column.add(r, by)) {
                    return column.done();
                }
            }
        }
        column.done()
    }

    /// Takes the next section down apart that has more than air in it (between `min_y` and `max_y`); false when there is
    /// none left.
    fn open_next(&mut self, chunk: &ChunkScan, max_y: i32, min_y: i32) -> bool {
        while self.left > 0 {
            self.left -= 1;
            let s = &chunk.sections[self.left];
            let foot = s.y as i32 * 16;
            let Some(palette) = s.blocks.as_ref().filter(|_| foot <= max_y && foot + 15 >= min_y) else { continue };
            if self.open.len() == self.used {
                self.open.push(Open { entries: vec![0; 4096], ..Default::default() });
            }
            let open = &mut self.open[self.used];
            open.palette.clear();
            open.palette.extend(chunk.entries(palette).map(|e| {
                let n = self.blocks.number(e, || Block::new(e.block()));
                (self.blocks.list[n].cell, n)
            }));
            if open.palette.iter().all(|(cell, _)| matches!(cell, Cell::Air)) {
                continue;
            }
            chunk.unpack(palette, &mut open.entries);
            (open.section, open.foot) = (self.left, foot);
            let layer = |y: i32| y.saturating_sub(foot).clamp(0, 16) as usize;
            open.heights = layer(min_y)..layer(max_y.saturating_add(1));
            self.used += 1;
            return true;
        }
        false
    }
}

impl Block {
    fn new(state: BlockState) -> Block {
        let (cell, name) = cell_of(&state);
        Block { state, cell, name, plain: None, tinted: Vec::new() }
    }

    fn plain(&mut self) -> Resolved {
        *self.plain.get_or_insert_with(|| resolve(&self.name))
    }

    /// `biome`: its number and its name.
    fn tinted(&mut self, biome: Option<(usize, &str)>) -> Option<Resolved> {
        let i = biome.map_or(0, |b| b.0 + 1);
        if self.tinted.len() <= i {
            self.tinted.resize(i + 1, None);
        }
        *self.tinted[i].get_or_insert_with(|| {
            let name = java_map_name(&self.state, biome.map(|b| b.1));
            (!hidden_block(&name)).then(|| resolve(&name))
        })
    }
}

impl Biome {
    fn id(&mut self) -> u16 {
        *self.id.get_or_insert_with(|| intern_biome(&self.name))
    }
}

#[derive(Default)]
struct Biomes {
    known: Known<Biome>,
    /// The sections of this chunk whose biomes were asked for, with the number (in `known`) of each of their cells.
    cells: Vec<(usize, [usize; 64])>,
}

impl Biomes {
    /// The number of the biome at a block of a section, if the section has any.
    fn at(&mut self, chunk: &ChunkScan, section: usize, x: usize, y: usize, z: usize) -> Option<usize> {
        let cell = (y / 4) * 16 + (z / 4) * 4 + x / 4;
        if let Some((_, cells)) = self.cells.iter().find(|c| c.0 == section) {
            return Some(cells[cell]);
        }
        let palette = chunk.sections[section].biomes.as_ref()?;
        let numbers: Vec<usize> =
            chunk.entries(palette).map(|e| self.known.number(e, || Biome { name: e.biome(), id: None })).collect();
        let mut entries = [0; 64];
        chunk.unpack(palette, &mut entries);
        let cells = entries.map(|e| numbers[e as usize]);
        self.cells.push((section, cells));
        Some(cells[cell])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mctk_anvil::{ChunkCompression, RawChunk, RegionBuilder, RegionPos};
    use mctk_java::{BlockStorage, Chunk, PaletteStyle, PalettedContainer, Section, block_index};
    use mctk_nbt::{Compound, Flavor, List, NamedTag, Tag};

    fn compound(tags: Vec<(&str, Tag)>) -> Tag {
        Tag::Compound(tags.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    fn list(items: Vec<Tag>) -> Tag {
        Tag::List(List::from_tags(items.first().map_or(TagType::End, Tag::tag_type), items).unwrap())
    }

    fn named(tag: Tag) -> NamedTag {
        NamedTag { name: String::new(), tag }
    }

    /// Checks that every chunk is drawn from its top blocks as it is from all of its NBT, and between two heights too (as
    /// the Slicer has it). `known`: whether they are of a kind that is read for its top blocks at all. Gives them drawn.
    fn same(what: &str, known: bool, chunks: &[NamedTag]) -> Vec<Option<Box<Painted>>> {
        let mut b = RegionBuilder::new();
        for (i, c) in chunks.iter().enumerate() {
            b.set(i % 32, i / 32, Some(RawChunk::encode(c, ChunkCompression::Zlib, 0).unwrap()));
        }
        let region = Region::from_bytes(b.build(RegionPos { x: 0, z: 0 }, None).unwrap()).unwrap();
        let mut drawn = Vec::new();
        for (i, c) in chunks.iter().enumerate() {
            let nbt = mctk_nbt::to_bytes(c, Flavor::Java).unwrap();
            assert_eq!(ScanBuffer::default().scan(&nbt).is_some(), known, "{what} {i}");
            for (max_y, min_y) in [(i32::MAX, i32::MIN), (63, i32::MIN), (i32::MAX, 62), (41, 19), (-2000, i32::MIN)] {
                let drawn = paint_chunk(&region, i % 32, i / 32, max_y, min_y);
                assert!(drawn == paint_whole(&nbt, max_y, min_y), "{what} {i}, from {min_y} to {max_y}");
            }
            drawn.push(paint_whole(&nbt, i32::MAX, i32::MIN));
        }
        assert!(paint_chunk(&region, 31, 31, i32::MAX, i32::MIN).is_none());
        drawn
    }

    /// Chunks of real land, from a converted console save.
    fn land() -> Vec<Chunk> {
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).with_file_name("mctk-console").join("tests/fixtures/v12");
        let read = |n: usize| {
            let v12 = mctk_console::ChunkV12::parse(&std::fs::read(fixtures.join(format!("chunk{n}.bin"))).unwrap()).unwrap();
            let chunk = mctk_console::ConsoleChunk::from_nbt(v12.to_level_tree()).unwrap();
            Chunk::from_nbt(mctk_convert::view::console_chunk(&chunk, 0).unwrap().0).unwrap()
        };
        (1..=4).map(read).collect()
    }

    /// The same chunk as versions 1.13 to 1.17 had it. (`spanning`: as 1.13 to 1.15 packed its numbers.)
    fn flattened(chunk: &Chunk, spanning: bool) -> NamedTag {
        let section = |s: &Section| {
            let Some(BlockStorage::Palette(p)) = &s.blocks else { return None };
            let palette = list(p.palette.iter().map(BlockState::to_named_compound).collect());
            let states = Tag::LongArray(p.encode(4, spanning));
            (s.y >= 0).then(|| compound(vec![("Y", Tag::Byte(s.y)), ("Palette", palette), ("BlockStates", states)]))
        };
        let sections = list(chunk.sections.iter().filter_map(section).collect());
        let level = compound(vec![("xPos", Tag::Int(0)), ("zPos", Tag::Int(0)), ("Sections", sections)]);
        named(compound(vec![("DataVersion", Tag::Int(if spanning { 1976 } else { 2586 })), ("Level", level)]))
    }

    /// The numbers of a made-up world: always the same ones.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as usize % n
        }
    }

    /// Everything the map treats in a way of its own.
    fn odd_blocks() -> Vec<BlockState> {
        let plain = [
            "air", "cave_air", "void_air", "barrier", "light", "structure_void", "moving_piston", "stone", "grass_block", "short_grass", "fern", "vine",
            "oak_leaves", "spruce_leaves", "poppy", "kelp_plant", "seagrass", "bubble_column", "sugar_cane", "lily_pad", "snow",
        ];
        let mut all: Vec<BlockState> = plain.iter().map(|n| BlockState::new(format!("minecraft:{n}"))).collect();
        for level in ["0", "3", "8"] {
            all.push(BlockState::new("minecraft:water").with("level", level));
            all.push(BlockState::new("minecraft:lava").with("level", level));
        }
        for axis in ["x", "y", "z"] {
            all.push(BlockState::new("minecraft:oak_log").with("axis", axis));
        }
        all.push(BlockState::new("minecraft:oak_leaves").with("distance", "7").with("persistent", "true"));
        all.push(BlockState::new("mod:thing"));
        all.push(BlockState::new("mod:thing@odd"));
        all.push(BlockState::new("minecraft:air@odd"));
        all
    }

    /// A chunk of odd blocks one over the other: some columns with nothing in them, others with one thing many deep.
    fn odd_chunk(d: &mut Dice, style: PaletteStyle) -> NamedTag {
        let (blocks, foot) = (odd_blocks(), -64);
        let mut stack = vec![BlockState::air(); 256 * 256];
        for column in 0..256 {
            let mut y = d.roll(200);
            while y > 0 && d.roll(12) > 0 {
                let (block, deep) = (d.roll(blocks.len()), if d.roll(6) == 0 { 90 } else { 1 + d.roll(4) });
                for _ in 0..deep.min(y) {
                    y -= 1;
                    stack[y * 256 + column] = blocks[block].clone();
                }
            }
        }
        let biome = |d: &mut Dice| ["plains", "swamp", "desert", "taiga", "test:odd"][d.roll(5)].to_string();
        let one = biome(d);
        let mut sections = Vec::new();
        for (i, part) in stack.chunks(4096).enumerate() {
            let mut p = PalettedContainer::filled(part[0].clone(), 4096);
            part.iter().enumerate().for_each(|(at, b)| p.set(at, b.clone()));
            let mut b = PalettedContainer::filled(one.clone(), 64);
            if d.roll(2) == 0 {
                (0..64).for_each(|at| b.set(at, biome(d)));
            }
            sections.push(Section::new((foot / 16 + i as i32) as i8, Some(BlockStorage::Palette(p)), (d.roll(5) > 0).then_some(b)));
        }
        // Now and then two sections say they are at the same height, or one has nothing but its place.
        if d.roll(4) == 0 {
            let y = sections[5].y;
            sections[6].y = y;
        }
        if d.roll(4) == 0 {
            let y = sections[3].y;
            sections[3] = Section::new(y, None, None);
        }
        Chunk::new_modern(0, 0, 5023, style, Compound::new(), sections).to_nbt()
    }

    #[test]
    fn chunks_are_drawn_from_their_top_blocks_as_from_all_of_their_nbt() {
        let mut land = land();
        let newest = same("land", true, &land.iter().map(Chunk::to_nbt).collect::<Vec<_>>());
        assert!(newest.iter().flatten().all(|p| p.base.iter().all(|b| *b != 0)), "every column has a block");
        for spanning in [false, true] {
            let old: Vec<_> = land.iter().map(|c| flattened(c, spanning)).collect();
            same("1.13 to 1.17", false, &old);
        }
        land.iter_mut().for_each(|c| c.palette_style = PaletteStyle::NameProperties);
        let named_blocks = same("1.18 to 1.21", true, &land.iter().map(Chunk::to_nbt).collect::<Vec<_>>());
        assert!(named_blocks == newest);

        let mut d = Dice(1);
        for style in [PaletteStyle::IdString, PaletteStyle::NameProperties] {
            let odd: Vec<_> = (0..60).map(|_| odd_chunk(&mut d, style)).collect();
            same("odd", true, &odd);
        }
        same("empty", true, &[Chunk::new_modern(0, 0, 5023, PaletteStyle::IdString, Compound::new(), Vec::new()).to_nbt()]);
    }

    #[test]
    fn chunks_with_something_unusual_are_drawn_as_before() {
        // Before 1.13: numbers for blocks, the ground at 5 with leaves over a part of it and water beside.
        let mut blocks = vec![0i8; 4096];
        for z in 0..16 {
            for x in 0..16 {
                (0..5).for_each(|y| blocks[block_index(x, y, z)] = 1);
                blocks[block_index(x, 5, z)] = if x < 8 { 2 } else { 9 };
                blocks[block_index(x, 9, z)] = if z < 4 { 18 } else { 0 };
            }
        }
        let section = compound(vec![("Y", Tag::Byte(3)), ("Blocks", Tag::ByteArray(blocks)), ("Data", Tag::ByteArray(vec![0; 2048]))]);
        let level = compound(vec![("xPos", Tag::Int(0)), ("zPos", Tag::Int(0)), ("Sections", list(vec![section]))]);
        let old = same("before 1.13", false, &[named(compound(vec![("Level", level)]))]);
        assert!(old[0].as_ref().is_some_and(|p| p.water.contains(&1) && p.over.iter().any(|o| *o != 0)));

        // One section of stone and dirt with its palette and numbers as given.
        let states = |palette: Tag, longs: Vec<i64>| {
            let states = compound(vec![("palette", palette), ("data", Tag::LongArray(longs))]);
            let section = compound(vec![("Y", Tag::Byte(0)), ("block_states", states)]);
            named(compound(vec![("xPos", Tag::Int(0)), ("zPos", Tag::Int(0)), ("sections", list(vec![section]))]))
        };
        let names = |n: &[&str]| list(n.iter().map(|n| Tag::String(n.to_string())).collect());
        let two = || names(&["minecraft:stone", "minecraft:dirt"]);
        assert!(same("usual", true, &[states(two(), vec![1; 256])])[0].is_some());
        assert!(same("packed wider than need be", false, &[states(two(), vec![1; 512])])[0].is_some());
        // What cannot be read at all is not drawn.
        assert!(same("a number without a block", false, &[states(two(), vec![2; 256])])[0].is_none());
        assert!(same("too few numbers", false, &[states(two(), vec![1; 100])])[0].is_none());
        assert!(same("a block without a name", false, &[states(list(vec![compound(vec![])]), vec![])])[0].is_none());
        assert!(same("no blocks", false, &[states(names(&[]), vec![])])[0].is_none());
        assert!(same("no place", false, &[named(compound(vec![("sections", list(vec![]))]))])[0].is_none());
    }
}