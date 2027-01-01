//! Version 12 chunks, against four from a converted save (`tests/fixtures/v12`).

use mctk_console::{ChunkCodec, ChunkV12, ConsoleChunk, ConsoleRegion, ConsoleRegionBuilder, RawConsoleChunk, is_v12, v12_cell};
use mctk_nbt::{NamedTag, Tag};

fn fixture(n: usize) -> Vec<u8> {
    std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/v12/chunk{n}.bin"))).unwrap()
}

#[test]
fn real_chunks_re_encode_to_the_same_bytes() {
    for n in 1..=4 {
        let bytes = fixture(n);
        assert!(is_v12(&bytes), "chunk {n}");
        let chunk = ChunkV12::parse(&bytes).unwrap_or_else(|e| panic!("chunk {n}: {e}"));
        assert_eq!(chunk.to_bytes().unwrap(), bytes, "chunk {n} does not re-encode byte for byte");
    }
}

#[test]
fn real_chunk_contents() {
    let c = ChunkV12::parse(&fixture(1)).unwrap();
    assert_eq!((c.x, c.z, c.last_update, c.inhabited_time), (-27, -21, 0, 0));
    assert_eq!(c.terrain_populated, 0x7fe);
    // Bedrock (id 7) at the bottom of this column, stone (id 1) above; water (id 9) near the surface.
    assert_eq!(c.blocks[v12_cell(0, 0, 0)], 0x70);
    assert_eq!(c.blocks[v12_cell(0, 1, 0)] >> 4, 1);
    assert_eq!(c.blocks[v12_cell(0, 62, 0)], 0x90);
    assert_eq!(c.blocks[v12_cell(0, 100, 0)], 0, "air above");
    // 43 liquid cells hold flowing water (id 8).
    assert_eq!(c.liquid.iter().filter(|v| **v == 0x80).count(), 43);
    // The tail is the three lists.
    for key in ["TileTicks", "TileEntities", "Entities"] {
        assert!(c.extra.tag.get(key).is_some(), "{key}");
    }
    // Chunk 3 has 18 scheduled ticks.
    let ticks = ChunkV12::parse(&fixture(3)).unwrap();
    assert_eq!(ticks.extra.tag.get("TileTicks").and_then(Tag::as_list).map(|l| l.len()), Some(18));
}

#[test]
fn real_chunks_become_level_trees_and_come_back() {
    for n in 1..=4 {
        let c = ChunkV12::parse(&fixture(n)).unwrap();
        let tree = c.to_level_tree();
        let level = tree.tag.get("Level").unwrap();
        assert_eq!(level.get("xPos").and_then(Tag::as_i64), Some(i64::from(c.x)));
        let Some(Tag::ByteArray(blocks)) = level.get("Blocks") else { panic!("Blocks") };
        assert_eq!(blocks.len(), 65536);
        // Bedrock in the console index layout (x 0, z 0, y 0).
        assert_eq!(blocks[0], 7);
        // Back to Version 12 and out to a record and in again.
        let again = ChunkV12::from_level_tree(&tree).unwrap();
        // The tree holds one-byte ids: a cell with an extended id (above 255; chunk 1 has 43, chunk 2 one, all
        // of them water-related) keeps only its liquid there (water), while `ChunkV12` keeps the block too.
        let mut extended = 0;
        for i in 0..65536 {
            extended += usize::from(c.blocks[i] >> 4 > 255);
            assert_eq!(again.blocks[i], mctk_console::v12_tree_value(c.blocks[i], c.liquid[i]), "chunk {n} cell {i}");
        }
        assert_eq!(extended, [43, 1, 0, 0][n - 1], "chunk {n}");
        // Every extended-id cell of these chunks has water in its liquid layer, which the tree keeps.
        for i in 0..65536 {
            if c.blocks[i] >> 4 > 255 {
                assert_eq!(again.blocks[i] >> 4, 8, "chunk {n} cell {i}: water survives");
            }
        }
        assert_eq!(again.sky_light, c.sky_light);
        assert_eq!(again.block_light, c.block_light);
    }
}

/// What a chunk's tree is in the save once it is written over the region that holds (or lacks) the chunk's record.
fn written(tree: &NamedTag, stored: Option<&RawConsoleChunk>) -> ChunkV12 {
    let mut region = ConsoleRegionBuilder::default();
    region.set(3, 4, stored.cloned());
    let region = ConsoleRegion::parse(region.build().unwrap()).unwrap();
    let record = RawConsoleChunk::encode_over(tree, &region, 3, 4, ChunkCodec::Zlib, 0).unwrap();
    record.v12().unwrap().expect("a chunk of the newest layout")
}

/// What a chunk's cells hold after an edit was written over its record and read again.
fn after(stored: &RawConsoleChunk, edit: impl Fn(&mut ConsoleChunk)) -> ChunkV12 {
    let mut chunk = ConsoleChunk::from_nbt(stored.nbt().unwrap()).unwrap();
    edit(&mut chunk);
    written(chunk.to_nbt(), Some(stored))
}

/// Whether the one-byte ids cannot say a block. (Two cells of this chunk have only the bit: they are water, and shown as such.)
fn not_in_tree(b: u16) -> bool {
    b & 0x7fff != 0 && b >> 4 > 255
}

/// Blue ice, stairs in water, and kelp whose liquid layer the game left empty, in a real chunk (which has 43 more blocks
/// with an id above 255).
fn with_newest_blocks() -> (ChunkV12, RawConsoleChunk) {
    let mut c = ChunkV12::parse(&fixture(1)).unwrap();
    for (y, block, liquid) in [(100, 0x1110, 0), (101, 0x8352, 0x80), (102, 0x9020, 0)] {
        c.blocks[v12_cell(4, y, 5)] = block;
        c.liquid[v12_cell(4, y, 5)] = liquid;
    }
    let stored = RawConsoleChunk::from_v12(&c, ChunkCodec::Zlib, 0).unwrap();
    // (As the save has it: read again.)
    (stored.v12().unwrap().unwrap(), stored)
}

#[test]
fn blocks_the_tree_cannot_say_stay_as_they_are_when_others_are_edited() {
    let (was, stored) = with_newest_blocks();
    let same = after(&stored, |_| ());
    assert_eq!(same.to_bytes().unwrap(), was.to_bytes().unwrap(), "nothing edited: the same bytes");
    // A block set beside them, and one in another part of the chunk.
    let now = after(&stored, |c| {
        c.set_block(5, 100, 5, 1, 0).unwrap();
        c.set_block(0, 200, 0, 35, 14).unwrap();
    });
    let changed: Vec<usize> = (0..was.blocks.len()).filter(|&i| (now.blocks[i], now.liquid[i]) != (was.blocks[i], was.liquid[i])).collect();
    let mut want = [v12_cell(5, 100, 5), v12_cell(0, 200, 0)];
    want.sort_unstable();
    assert_eq!(changed, want);
    assert_eq!((now.blocks[v12_cell(4, 100, 5)], now.blocks[v12_cell(4, 101, 5)], now.blocks[v12_cell(4, 102, 5)]), (0x1110, 0x8352, 0x9020));
}

#[test]
fn a_block_the_tree_cannot_say_can_be_taken_out() {
    let (was, stored) = with_newest_blocks();
    let chunk = ConsoleChunk::from_nbt(stored.nbt().unwrap()).unwrap();
    assert!(chunk.holds_extended());
    assert_eq!([99, 100, 101, 102].map(|y| chunk.extended(4, y, 5)), [None, Some(0x1110), Some(0x8352), Some(0x9020)]);
    assert_eq!(chunk.block(4, 100, 5), Some((0, 0)), "the one-byte ids show air");
    assert_eq!(chunk.column_height(4, 5), 103);
    // Each by itself (the list's first, last and one between): only that one goes.
    for y in [100, 101, 102] {
        let now = after(&stored, |c| {
            c.set_block(4, y, 5, 0, 0).unwrap();
            assert_eq!(c.extended(4, y, 5), None);
        });
        for i in 0..was.blocks.len() {
            let want = if i == v12_cell(4, y, 5) { (0, 0) } else { (was.blocks[i], was.liquid[i]) };
            assert_eq!((now.blocks[i], now.liquid[i]), want, "cell {i} with the block at {y} taken out");
        }
    }
    // All there are, the chunk's own too, and then one of them put back.
    let now = after(&stored, |c| {
        for (x, y, z) in (0..65536).map(|i| (i / 4096, i % 256, i / 256 % 16)) {
            if c.extended(x, y, z).is_some() {
                c.set_block(x, y, z, 0, 0).unwrap();
            }
        }
        c.set_extended(4, 101, 5, 0x8352).unwrap();
        c.set_extended(9, 110, 9, 0x1110).unwrap();
        c.set_extended(9, 110, 9, 0x1120).unwrap();
        assert_eq!((c.extended(4, 101, 5), c.extended(9, 110, 9)), (Some(0x8352), Some(0x1120)));
    });
    let left: Vec<(usize, u16, u8)> = (0..was.blocks.len()).filter(|&i| not_in_tree(now.blocks[i])).map(|i| (i, now.blocks[i], now.liquid[i] as u8)).collect();
    assert_eq!(left, [(v12_cell(4, 101, 5), 0x8352, 0x80), (v12_cell(9, 110, 9), 0x1120, 0)]);
}

#[test]
fn a_tree_without_its_list_loses_none_of_those_blocks() {
    let (was, stored) = with_newest_blocks();
    let mut tree = stored.nbt().unwrap();
    tree.tag.as_compound_mut().unwrap().get_mut("Level").unwrap().as_compound_mut().unwrap().shift_remove(mctk_console::V12_VIEW_KEY);
    let now = written(&tree, Some(&stored));
    assert_eq!((now.blocks, now.liquid), (was.blocks, was.liquid));
}

#[test]
fn a_new_chunk_made_from_such_a_tree_keeps_what_was_put_in_it() {
    let (was, stored) = with_newest_blocks();
    let mut chunk = ConsoleChunk::from_nbt(stored.nbt().unwrap()).unwrap();
    chunk.set_extended(1, 120, 1, 0x1110).unwrap();
    let now = written(chunk.to_nbt(), None);
    assert_eq!((now.blocks[v12_cell(1, 120, 1)], now.blocks[v12_cell(4, 101, 5)], now.liquid[v12_cell(4, 101, 5)]), (0x1110, 0x8352, 0x80));
    assert_eq!(now.blocks.iter().filter(|b| not_in_tree(**b)).count(), was.blocks.iter().filter(|b| not_in_tree(**b)).count() + 1);
}

/// Cells of every kind at the borders of the sections, the lowest and the highest place and the corners of the chunk, edited
/// over and over: each edited one is what was put there last, and no other changes, nor the water it has.
#[test]
fn edits_change_their_own_cells_and_no_others() {
    // (The game keeps other water than the plain one too, and none where bit 15 alone says that a block is in it.)
    let kinds = [
        (0, 0), (0, 0x80), (0x10, 0), (0x90, 0), (0x352, 0), (0x352, 0x80), (0x8000, 0), (0x8000, 0x80), (0x8352, 0), (0x8352, 0x80), (0x8352, 0x90),
        (0x1010, 0), (0x1110, 0), (0x1110, 0x80), (0x9020, 0), (0x9020, 0x80), (0x9020, 0x90), (0x90e1, 0x83), (0x5003, 0), (0xd003, 0x80), (0x560, 0),
    ];
    let mut seed = 7u64;
    let mut next = |top: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % top
    };
    let mut places = Vec::new();
    for y in [0, 1, 3, 4, 15, 16, 127, 128, 143, 144, 239, 240, 254, 255] {
        for (x, z) in [(0, 0), (15, 0), (0, 15), (15, 15), (3, 4), (4, 3), (7, 8), (8, 7)] {
            places.push((x, y, z));
        }
    }
    let mut c = ChunkV12::parse(&fixture(1)).unwrap();
    for &(x, y, z) in &places {
        (c.blocks[v12_cell(x, y, z)], c.liquid[v12_cell(x, y, z)]) = kinds[next(kinds.len())];
    }
    let mut stored = RawConsoleChunk::from_v12(&c, ChunkCodec::Zlib, 0).unwrap();
    // Three saves one after the other, each with its own edits.
    for save in 0..3 {
        let was = stored.v12().unwrap().unwrap();
        let first = ConsoleChunk::from_nbt(stored.nbt().unwrap()).unwrap();
        let mut chunk = first.clone();
        let mut put = std::collections::HashMap::new();
        for step in 0..1500 {
            let at = places[next(places.len())];
            let (x, y, z) = at;
            let value = if next(2) == 0 {
                let value = [0, 0, 0x10, 0x80, 0x90, 0x352, 0x560][next(7)];
                chunk.set_block(x, y, z, (value >> 4) as u8, (value & 15) as u8).unwrap();
                assert_eq!((chunk.extended(x, y, z), chunk.block(x, y, z)), (None, Some(((value >> 4) as u8, (value & 15) as u8))));
                value
            } else {
                // (The one it was as well, taken out before or not.)
                let was = was.blocks[v12_cell(x, y, z)];
                let value = if next(3) == 0 && not_said(was) { was } else { [0x1010, 0x1110, 0x8352, 0x9020, 0x90e1, 0x5003, 0xd003][next(7)] };
                chunk.set_extended(x, y, z, value).unwrap();
                assert_eq!(chunk.extended(x, y, z), Some(value));
                value
            };
            put.insert(at, value);
            if step % 100 == 0 {
                // (As the edit layer keeps it: the tree, opened again for the next tool.)
                chunk = ConsoleChunk::from_nbt(chunk.to_nbt().clone()).unwrap();
            }
        }
        // Each place is on the list once, and only what belongs on it.
        let Some(Tag::IntArray(list)) = chunk.to_nbt().tag.get("Level").unwrap().get(mctk_console::V12_VIEW_KEY) else { panic!("no list") };
        let listed: std::collections::HashSet<i32> = list.chunks_exact(2).map(|p| p[0]).collect();
        assert_eq!(2 * listed.len(), list.len());
        assert!(list.chunks_exact(2).all(|p| not_said(p[1] as u16)));
        let record = {
            let mut region = ConsoleRegionBuilder::default();
            region.set(3, 4, Some(stored.clone()));
            let region = ConsoleRegion::parse(region.build().unwrap()).unwrap();
            // (Undone, it is the tree there was: the very bytes there were.)
            let undone = RawConsoleChunk::encode_over(first.to_nbt(), &region, 3, 4, ChunkCodec::Zlib, 0).unwrap();
            assert_eq!(undone.decompress().unwrap(), stored.decompress().unwrap(), "save {save}, all undone");
            RawConsoleChunk::encode_over(chunk.to_nbt(), &region, 3, 4, ChunkCodec::Zlib, 0).unwrap()
        };
        let now = record.v12().unwrap().unwrap();
        for (x, y, z) in (0..65536).map(|i| (i / 4096, i % 256, i / 256 % 16)) {
            let i = v12_cell(x, y, z);
            let (was, now) = ((was.blocks[i], was.liquid[i]), (now.blocks[i], now.liquid[i]));
            let Some(&value) = put.get(&(x, y, z)) else {
                assert_eq!(now, was, "save {save}: {x} {y} {z} was not edited");
                continue;
            };
            // (The same block as it was may keep its own water; one the tree shows as it did is not known to be edited.)
            let kept = now == was && (value == was.0 || !not_said(was.0) && value == mctk_console::v12_tree_value(was.0, was.1));
            let water = if value & 0x8000 != 0 { 0x80 } else { 0 };
            assert!(kept || now == (value, water), "save {save}: {x} {y} {z} was {was:x?}, is {now:x?}, and {value:#x} was put there");
        }
        stored = record;
    }
}

/// Whether a block is one for the list: an id above 255, or a block in water.
fn not_said(b: u16) -> bool {
    b & 0x7fff != 0 && (b & 0x8000 != 0 || b >> 4 > 255)
}

/// A new chunk used to go into the save as plain tags, with the list of the chunk it was made from: none of those blocks is in it.
#[test]
fn a_chunk_of_plain_tags_has_no_blocks_of_a_list() {
    let (_, stored) = with_newest_blocks();
    let mut region = ConsoleRegionBuilder::default();
    region.set(3, 4, Some(RawConsoleChunk::encode(&stored.nbt().unwrap(), ChunkCodec::Zlib, 0).unwrap()));
    let region = ConsoleRegion::parse(region.build().unwrap()).unwrap().of_save(11);
    let mut chunk = ConsoleChunk::from_nbt(region.raw_chunk(3, 4).unwrap().unwrap().nbt().unwrap()).unwrap();
    assert!(!chunk.holds_extended() && chunk.extended(4, 100, 5).is_none());
    chunk.set_block(9, 120, 9, 1, 0).unwrap();
    let record = RawConsoleChunk::encode_over(chunk.to_nbt(), &region, 3, 4, ChunkCodec::Zlib, 0).unwrap();
    assert!(record.v12().unwrap().is_none(), "still of the older layout");
    assert_eq!(record.nbt().unwrap(), *chunk.to_nbt());
}

#[test]
fn an_older_chunk_has_no_such_blocks() {
    let (_, stored) = with_newest_blocks();
    let mut tree = stored.nbt().unwrap();
    tree.tag.as_compound_mut().unwrap().get_mut("Level").unwrap().as_compound_mut().unwrap().shift_remove(mctk_console::V12_VIEW_KEY);
    let mut chunk = ConsoleChunk::from_nbt(tree).unwrap();
    assert!(!chunk.holds_extended() && chunk.extended(4, 100, 5).is_none());
    assert!(chunk.set_extended(4, 100, 5, 0x1110).is_err());
    chunk.set_block(4, 100, 5, 1, 0).unwrap();
    assert_eq!(chunk.block(4, 100, 5), Some((1, 0)));
}

#[test]
fn a_tail_with_same_named_tags_is_written_back_unchanged() {
    // Real entity attributes hold a `Base` double and a `Base` float side by side; a name-keyed compound keeps one.
    let bytes = fixture(1);
    let c = ChunkV12::parse(&bytes).unwrap();
    let tail_len = mctk_nbt::to_bytes(&c.extra, mctk_nbt::Flavor::Java).unwrap().len();
    let mut patched = bytes[..bytes.len() - tail_len].to_vec();
    patched.extend([0x0a, 0, 0, 6, 0, 4]);
    patched.extend(b"Base");
    patched.extend(16f64.to_be_bytes());
    patched.extend([5, 0, 4]);
    patched.extend(b"Base");
    patched.extend(16f32.to_be_bytes());
    patched.push(0);

    let c2 = ChunkV12::parse(&patched).unwrap();
    assert_eq!(c2.to_bytes().unwrap(), patched, "the stored tail is written back as it was");
    // After an edit the tail is serialised from the tree.
    let mut edited = c2.clone();
    edited.extra.tag.as_compound_mut().unwrap().insert("Extra".into(), Tag::Byte(1));
    let out = edited.to_bytes().unwrap();
    assert_ne!(out, patched);
    assert_eq!(ChunkV12::parse(&out).unwrap().extra, edited.extra);
}

#[test]
fn records_carry_version_12_through_every_codec() {
    let tree = ChunkV12::parse(&fixture(2)).unwrap().to_level_tree();
    for codec in [ChunkCodec::XMemLzx, ChunkCodec::Deflate, ChunkCodec::Zlib] {
        let record = RawConsoleChunk::encode_v12(&tree, codec, 5).unwrap();
        assert!(record.v12_layout, "{codec:?}");
        assert_eq!(record.codec(), codec);
        let v12 = record.v12().unwrap().expect("a Version 12 chunk");
        assert_eq!(v12.x, ChunkV12::parse(&fixture(2)).unwrap().x);
        // `nbt()` gives the same tree as converting directly.
        assert_eq!(record.nbt().unwrap(), v12.to_level_tree());
    }
}
