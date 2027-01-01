//! Chunks of the console games' older forms, edited: they go back in the form the save's game reads.

use mctk_console::{ChunkCodec, ConsoleChunk, ConsoleRegion, ConsoleRegionBuilder, RawConsoleChunk};
use mctk_nbt::{Compound, NamedTag, Tag};

/// A chunk with a little of everything the older versions have other numbers for.
fn tree() -> NamedTag {
    let mut level = Compound::from([("xPos".to_string(), Tag::Int(0)), ("zPos".to_string(), Tag::Int(0)), ("LastUpdate".to_string(), Tag::Long(5))]);
    level.insert("Blocks".into(), Tag::ByteArray(vec![0; 65536]));
    for key in ["Data", "SkyLight", "BlockLight"] {
        level.insert(key.into(), Tag::ByteArray(vec![0; 32768]));
    }
    for key in ["HeightMap", "Biomes"] {
        level.insert(key.into(), Tag::ByteArray(vec![1; 256]));
    }
    level.insert("TerrainPopulatedFlags".into(), Tag::Short(2046));
    let root = NamedTag { name: String::new(), tag: Tag::Compound(Compound::from([("Level".to_string(), Tag::Compound(level))])) };
    let mut chunk = ConsoleChunk::from_nbt(root).unwrap();
    for (x, (id, data)) in [(161, 1), (162, 5), (186, 2), (187, 6), (191, 0), (192, 0), (118, 6), (118, 2), (17, 9)].into_iter().enumerate() {
        chunk.set_block(x, 70, 3, id, data).unwrap();
    }
    chunk.to_nbt().clone()
}

fn region(chunks: Vec<(usize, RawConsoleChunk)>) -> ConsoleRegion {
    let mut b = ConsoleRegionBuilder::default();
    for (x, chunk) in chunks {
        b.set(x, 0, Some(chunk));
    }
    ConsoleRegion::parse(b.build().unwrap()).unwrap()
}

/// The tree with a block more, as an edit leaves it.
fn edited(tree: &NamedTag) -> NamedTag {
    let mut chunk = ConsoleChunk::from_nbt(tree.clone()).unwrap();
    chunk.set_block(4, 90, 4, 162, 1).unwrap();
    chunk.to_nbt().clone()
}

/// The first two bytes of a compressed chunk are its version, those of plain tags are 0x0a00.
fn form(chunk: &RawConsoleChunk) -> i16 {
    let bytes = chunk.decompress().unwrap();
    i16::from_be_bytes([bytes[0], bytes[1]])
}

const TAGS: i16 = 0x0a00;

#[test]
fn an_edited_chunk_keeps_its_form_and_version() {
    for codec in [ChunkCodec::Deflate, ChunkCodec::XMemLzx, ChunkCodec::Zlib] {
        for version in [8, 9, 10, 11] {
            for flagged in [false, true] {
                let mut stored = RawConsoleChunk::encode_compressed(&tree(), version, codec, 1).unwrap();
                stored.v12_layout = flagged;
                // (A save that began with older chunks says of each of its chunks whether it is a compressed one.)
                let region = region(vec![(3, stored)]).of_save(if flagged { 4 } else { version as u16 });
                let read = region.raw_chunk(3, 0).unwrap().unwrap().nbt().unwrap();
                let now = RawConsoleChunk::encode_over(&edited(&read), &region, 3, 0, codec, 2).unwrap();
                assert_eq!((form(&now), now.v12_layout), (version, flagged));
                assert_eq!(now.nbt().unwrap(), edited(&read), "version {version}");
                // A chunk the save did not have becomes one like those it has.
                let new = RawConsoleChunk::encode_over(&edited(&read), &region, 9, 0, codec, 2).unwrap();
                assert_eq!((form(&new), new.v12_layout), (version, flagged));
            }
        }
    }
}

#[test]
fn plain_tags_stay_so_only_where_a_game_reads_them() {
    let codec = ChunkCodec::Deflate;
    let form_in = |began: u16| {
        let region = region(vec![(3, RawConsoleChunk::encode(&tree(), codec, 1).unwrap())]).of_save(began);
        let read = region.raw_chunk(3, 0).unwrap().unwrap().nbt().unwrap();
        // (Of version 9, as far as the game knows.)
        assert_eq!(read == tree(), began < 10);
        let now = RawConsoleChunk::encode_over(&edited(&read), &region, 3, 0, codec, 2).unwrap();
        assert_eq!(ConsoleChunk::from_nbt(now.nbt().unwrap()).unwrap().blocks(), ConsoleChunk::from_nbt(edited(&read)).unwrap().blocks());
        (form(&now), now.v12_layout)
    };
    assert_eq!([2, 7, 8, 9, 10, 11].map(form_in), [(TAGS, false), (TAGS, false), (8, false), (9, false), (10, false), (11, false)]);
}

/// A chunk of a version as its bytes stand, its numbers not made today's.
fn as_stored(version: i16) -> NamedTag {
    let mut bytes = RawConsoleChunk::encode_compressed(&tree(), version, ChunkCodec::Zlib, 0).unwrap().decompress().unwrap();
    // (Said to be of version 11, whose numbers are today's.)
    bytes[1] = 11;
    if version == 8 {
        bytes.splice(18..18, [0; 8]);
    }
    packed(&bytes).nbt().unwrap()
}

/// These bytes as a chunk's record.
fn packed(bytes: &[u8]) -> RawConsoleChunk {
    let mut out = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut out, bytes).unwrap();
    RawConsoleChunk { rle: false, decompressed_len: bytes.len() as u32, payload: out.finish().unwrap(), timestamp: 0, v12_layout: false, plain: 9 }
}

/// Until 2.0.0 a chunk that was edited went back as plain tags with the numbers it had, and the games of that time find none there. The one nearest to it
/// tells of which version it was: it is read with that one's numbers, and once it is edited again it is one the game reads.
#[test]
fn a_chunk_that_was_lost_to_the_game_is_as_those_beside_it() {
    let codec = ChunkCodec::Zlib;
    let plain = |tree: &NamedTag| packed(&mctk_nbt::to_bytes(tree, mctk_nbt::Flavor::Java).unwrap());
    let of = |version: i16| match version {
        12 => RawConsoleChunk::encode_v12(&tree(), codec, 1).unwrap(),
        _ => RawConsoleChunk::encode_compressed(&tree(), version, codec, 1).unwrap(),
    };
    for version in [8, 9, 10, 11, 12] {
        let other = if version == 9 { 10 } else { 9 };
        let lost = plain(&as_stored(version.min(11)));
        let region = region(vec![(1, lost.clone()), (2, lost.clone()), (3, lost), (5, of(version)), (20, of(other))]).of_save(8);
        let read = region.raw_chunk(3, 0).unwrap().unwrap().nbt().unwrap();
        let blocks = |t: &NamedTag| ConsoleChunk::from_nbt(t.clone()).unwrap().blocks();
        assert_eq!(blocks(&read), blocks(&tree()), "version {version}");
        let now = RawConsoleChunk::encode_over(&edited(&read), &region, 3, 0, codec, 2).unwrap();
        assert_eq!((form(&now), now.v12_layout), (version, version == 12));
        assert_eq!(blocks(&now.nbt().unwrap()), blocks(&edited(&tree())), "version {version}");
    }
}

/// The numbers in the stored chunk are its version's: a game of that time finds what it had.
#[test]
fn an_older_chunk_holds_the_numbers_of_its_version() {
    let old = |version: i16| {
        let c = ConsoleChunk::from_nbt(as_stored(version)).unwrap();
        (0..9).map(|x| c.block(x, 70, 3).unwrap()).collect::<Vec<_>>()
    };
    let swapped = vec![(162, 1), (161, 5), (187, 2), (186, 6), (192, 0), (191, 0), (118, 3), (118, 1), (17, 9)];
    assert_eq!([old(8), old(9)], [swapped.clone(), swapped]);
    assert_eq!(old(10), [(161, 1), (162, 5), (186, 2), (187, 6), (191, 0), (192, 0), (118, 3), (118, 1), (17, 9)]);
    assert_eq!(old(11), [(161, 1), (162, 5), (186, 2), (187, 6), (191, 0), (192, 0), (118, 6), (118, 2), (17, 9)]);
}
