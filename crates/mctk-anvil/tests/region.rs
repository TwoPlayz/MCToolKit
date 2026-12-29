use mctk_anvil::{
    ChunkCompression, ChunkPos, RawChunk, Region, RegionBuilder, RegionPos, StoredChunk, Unpacker,
};
use mctk_nbt::{Compound, NamedTag, Tag};

fn chunk_nbt(x: i32, z: i32, filler: usize) -> NamedTag {
    let mut c = Compound::new();
    c.insert("xPos".into(), Tag::Int(x));
    c.insert("zPos".into(), Tag::Int(z));
    c.insert("Status".into(), Tag::String("minecraft:full".into()));
    // Incompressible-ish payload to control size.
    let noise: Vec<i8> = (0..filler)
        .map(|i| ((i * 2654435761usize) >> 13) as i8)
        .collect();
    c.insert("noise".into(), Tag::ByteArray(noise));
    NamedTag {
        name: String::new(),
        tag: Tag::Compound(c),
    }
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    // Earlier runs' folders (one per process) are cleared away, so they do not pile up.
    if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
        for e in entries.flatten() {
            let stale = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age.as_secs() > 3600);
            if stale && e.file_name().to_string_lossy().starts_with("mctk-anvil-test-") {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    let dir = std::env::temp_dir().join(format!("mctk-anvil-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn coordinates_use_floor_division() {
    assert_eq!(ChunkPos::new(0, 0).region(), RegionPos { x: 0, z: 0 });
    assert_eq!(ChunkPos::new(31, 32).region(), RegionPos { x: 0, z: 1 });
    assert_eq!(ChunkPos::new(-1, -32).region(), RegionPos { x: -1, z: -1 });
    assert_eq!(ChunkPos::new(-33, 5).region(), RegionPos { x: -2, z: 0 });
    assert_eq!(ChunkPos::new(-1, -33).local(), (31, 31));
    assert_eq!(
        RegionPos { x: -2, z: 0 }.chunk(31, 5),
        ChunkPos::new(-33, 5)
    );
}

#[test]
fn file_names_round_trip() {
    let pos = RegionPos { x: -3, z: 12 };
    assert_eq!(pos.file_name(), "r.-3.12.mca");
    assert_eq!(RegionPos::from_file_name("r.-3.12.mca"), Some(pos));
    assert_eq!(RegionPos::from_file_name("r.1.2.3.mca"), None);
    assert_eq!(RegionPos::from_file_name("c.1.2.mcc"), None);
}

#[test]
fn writes_and_reads_chunks() {
    let dir = temp_dir("rw");
    let pos = RegionPos { x: -1, z: 2 };
    let mut b = RegionBuilder::new();
    let compressions = [
        ChunkCompression::Zlib,
        ChunkCompression::Gzip,
        ChunkCompression::None,
    ];
    for (i, &(lx, lz)) in [(0, 0), (31, 0), (5, 17)].iter().enumerate() {
        let c = pos.chunk(lx, lz);
        b.set(
            lx,
            lz,
            Some(
                RawChunk::encode(
                    &chunk_nbt(c.x, c.z, 9000),
                    compressions[i],
                    1_700_000_000 + i as u32,
                )
                .unwrap(),
            ),
        );
    }
    let path = b.write(&dir, pos).unwrap();

    let region = Region::open(&path).unwrap();
    assert_eq!(region.position(), Some(pos));
    let present: Vec<_> = region.chunks().collect();
    assert_eq!(present, vec![(0, 0), (31, 0), (5, 17)]);
    for (i, &(lx, lz)) in present.iter().enumerate() {
        let raw = region.raw_chunk(lx, lz).unwrap().unwrap();
        assert_eq!(raw.compression, compressions[i]);
        assert_eq!(raw.timestamp, 1_700_000_000 + i as u32);
        let c = pos.chunk(lx, lz);
        assert_eq!(raw.nbt().unwrap(), chunk_nbt(c.x, c.z, 9000));
    }
    assert!(region.read_chunk(1, 1).unwrap().is_none());
    assert_eq!(std::fs::metadata(&path).unwrap().len() % 4096, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn oversized_chunks_go_to_mcc_files() {
    let dir = temp_dir("mcc");
    let pos = RegionPos { x: 0, z: 0 };
    let big = RawChunk::encode(&chunk_nbt(3, 4, 1_200_000), ChunkCompression::None, 7).unwrap();
    assert!(big.data.len() > 255 * 4096);
    let mut b = RegionBuilder::new();
    b.set(3, 4, Some(big.clone()));
    let path = b.write(&dir, pos).unwrap();

    assert!(dir.join("c.3.4.mcc").exists());
    let region = Region::open(&path).unwrap();
    assert_eq!(region.raw_chunk(3, 4).unwrap().unwrap(), big);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Written again with one of them changed, the other's file is not touched. A region that may not be written keeps them both.
#[test]
fn only_the_mcc_files_that_change_are_written() {
    let dir = temp_dir("mcc-kept");
    let pos = RegionPos { x: -1, z: 0 };
    let big = |x: i32, filler: usize| RawChunk::encode(&chunk_nbt(x, 4, filler), ChunkCompression::None, 7).unwrap();
    let mut b = RegionBuilder::new();
    b.set(3, 4, Some(big(-29, 1_200_000)));
    b.set(5, 4, Some(big(-27, 1_200_000)));
    b.set(6, 4, Some(big(-26, 100)));
    let path = b.write(&dir, pos).unwrap();
    let names: Vec<String> = b.external(pos).map(|(name, _)| name).collect();
    assert_eq!(names, ["c.-29.4.mcc", "c.-27.4.mcc"]);
    let kept = dir.join(&names[0]);
    let may = std::fs::metadata(&kept).unwrap().permissions();
    let mut may_not = may.clone();
    may_not.set_readonly(true);
    // (It would fail, were it written.)
    std::fs::set_permissions(&kept, may_not.clone()).unwrap();
    b.set(5, 4, Some(big(-27, 1_300_000)));
    b.write_to(&path, pos).unwrap();
    let was = std::fs::read(dir.join(&names[1])).unwrap();
    assert_eq!(was, big(-27, 1_300_000).data);
    b.set(5, 4, Some(big(-27, 1_400_000)));
    std::fs::set_permissions(&path, may_not).unwrap();
    assert!(b.write_to(&path, pos).is_err());
    assert_eq!(std::fs::read(dir.join(&names[1])).unwrap(), was);
    for file in [&kept, &path] {
        std::fs::set_permissions(file, may.clone()).unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rebuilding_an_existing_region_preserves_it() {
    let pos = RegionPos { x: 0, z: 0 };
    let mut b = RegionBuilder::new();
    b.set(
        2,
        9,
        Some(RawChunk::encode(&chunk_nbt(2, 9, 100), ChunkCompression::Zlib, 1).unwrap()),
    );
    let bytes = b.build(pos, None).unwrap();
    let rebuilt = RegionBuilder::from_region(&Region::from_bytes(bytes.clone()).unwrap())
        .unwrap()
        .build(pos, None)
        .unwrap();
    assert_eq!(rebuilt, bytes);
}

#[test]
fn rejects_corrupt_locations() {
    let mut bytes = vec![0u8; 8192];
    // Chunk (0,0) claims sector 50, far past the end of the file.
    bytes[0..4].copy_from_slice(&((50u32 << 8) | 1).to_be_bytes());
    let region = Region::from_bytes(bytes).unwrap();
    assert!(region.raw_chunk(0, 0).is_err());
    assert!(Region::from_bytes(vec![0u8; 100]).is_err());
    assert_eq!(Region::from_bytes(Vec::new()).unwrap().chunks().count(), 0);
}

#[test]
fn lz4_is_reported_as_unsupported() {
    let raw = RawChunk {
        compression: ChunkCompression::Lz4,
        data: vec![1, 2, 3],
        timestamp: 0,
    };
    assert!(raw.decompress().is_err());
}

#[test]
fn an_unpacker_gives_what_decompressing_gives() {
    // One for all of them, as it is used: nothing of one chunk may be left in the next.
    let mut unpacker = Unpacker::default();
    let mut check = |compression, data: &[u8]| {
        let raw = RawChunk {
            compression,
            data: data.to_vec(),
            timestamp: 0,
        };
        let stored = StoredChunk {
            compression,
            data: data.into(),
            timestamp: 0,
        };
        match (unpacker.unpack(&stored), raw.decompress()) {
            (Ok(a), Ok(b)) => assert!(a == b, "{compression:?}, {} bytes", data.len()),
            (a, b) => assert!(a.is_err() && b.is_err(), "{compression:?}, {} bytes", data.len()),
        }
    };
    let packed = |filler, compression| {
        RawChunk::encode(&chunk_nbt(1, 2, filler), compression, 0).unwrap().data
    };
    let zlib = ChunkCompression::Zlib;
    for filler in [0, 9000, 3_000_000, 20] {
        for compression in [zlib, ChunkCompression::Gzip, ChunkCompression::None] {
            check(compression, &packed(filler, compression));
        }
    }
    // Far more in it than there is room for at first.
    let mut zeros = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut zeros, &vec![0; 20 << 20]).unwrap();
    check(zlib, &zeros.finish().unwrap());
    // Cut off, with a byte wrong, and with more after its end.
    let whole = packed(900, zlib);
    for at in 0..whole.len() {
        check(zlib, &whole[..at]);
        let mut wrong = whole.clone();
        wrong[at] ^= 0x55;
        check(zlib, &wrong);
    }
    check(zlib, &[&whole[..], &[1, 2, 3]].concat());
    check(zlib, &whole);
}

#[test]
fn default_builder_has_every_slot() {
    let mut b = RegionBuilder::default();
    b.set(31, 31, None);
    assert!(b.get(31, 31).is_none());
}
