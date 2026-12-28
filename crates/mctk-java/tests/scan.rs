//! What a scan finds in a chunk against what the reader of all of it reads.

use mctk_java::{
    BlockState, BlockStorage, Chunk, ChunkEra, ChunkScan, PaletteEntry, PaletteScan,
    PalettedContainer, ScanBuffer,
};
use mctk_nbt::{Compound, Flavor, List, NamedTag, Tag, TagType};

fn compound(tags: Vec<(&str, Tag)>) -> Tag {
    Tag::Compound(tags.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn list(ty: TagType, items: Vec<Tag>) -> Tag {
    Tag::List(List::from_tags(ty, items).unwrap())
}

fn text(s: &str) -> Tag {
    Tag::String(s.into())
}

fn bytes(root: Tag) -> Vec<u8> {
    let name = String::new();
    mctk_nbt::to_bytes(&NamedTag { name, tag: root }, Flavor::Java).unwrap()
}

/// `n` different blocks: some by name alone, some with properties.
fn blocks(n: usize) -> PalettedContainer<BlockState> {
    let state = |i: usize| match i % 3 {
        0 => BlockState::new(format!("test:block_{i}")),
        1 => BlockState::new("minecraft:oak_log").with("axis", "x").with("n", i.to_string()),
        _ => BlockState::new("minecraft:water").with("level", i.to_string()),
    };
    PalettedContainer {
        palette: (0..n).map(state).collect(),
        indices: (0..4096).map(|i| ((i * 7919) % n) as u16).collect(),
    }
}

fn biomes(n: usize) -> PalettedContainer<String> {
    PalettedContainer {
        palette: (0..n).map(|i| format!("minecraft:biome_{i}")).collect(),
        indices: (0..64).map(|i| ((i * 31) % n) as u16).collect(),
    }
}

/// How a palette is written: 1.18 to 1.21, 26.x, and 26.x with every name in a compound.
#[derive(Clone, Copy, PartialEq)]
enum Form {
    Named,
    Id,
    Wrapped,
}

fn section(y: i8, form: Form, blocks: &PalettedContainer<BlockState>, biomes: &PalettedContainer<String>) -> Tag {
    let wrap = |t: Tag| match t {
        Tag::String(_) => compound(vec![("", t)]),
        other => other,
    };
    let palette = blocks.palette.iter().map(|b| match form {
        Form::Named => b.to_named_compound(),
        _ => wrap(b.to_id_entry()),
    });
    let names = biomes.palette.iter().map(|b| if form == Form::Wrapped { wrap(text(b)) } else { text(b) });
    let kind = if form == Form::Wrapped { TagType::Compound } else { TagType::String };
    compound(vec![
        ("BlockLight", Tag::ByteArray(vec![3; 2048])),
        ("Y", Tag::Byte(y)),
        (
            "block_states",
            compound(vec![
                ("data", Tag::LongArray(blocks.encode(4, false))),
                ("palette", list(TagType::Compound, palette.collect())),
            ]),
        ),
        (
            "biomes",
            compound(vec![
                ("palette", list(kind, names.collect())),
                ("data", Tag::LongArray(biomes.encode(1, false))),
            ]),
        ),
    ])
}

fn chunk(sections: Vec<Tag>) -> Compound {
    let tick = compound(vec![("i", text("minecraft:water")), ("t", Tag::Int(3))]);
    let sign = compound(vec![("id", text("minecraft:sign")), ("x", Tag::Int(83)), ("text", list(TagType::String, vec![text("h\u{e9}")]))]);
    let root = compound(vec![
        ("DataVersion", Tag::Int(3953)),
        ("Status", text("minecraft:full")),
        ("xPos", Tag::Int(5)),
        ("zPos", Tag::Int(-5)),
        ("Heightmaps", compound(vec![("WORLD_SURFACE", Tag::LongArray(vec![7; 37]))])),
        ("sections", list(TagType::Compound, sections)),
        ("block_entities", list(TagType::Compound, vec![sign.clone(), sign])),
        ("block_ticks", list(TagType::Compound, vec![tick])),
        ("PostProcessing", list(TagType::List, vec![list(TagType::End, vec![])])),
    ]);
    root.as_compound().unwrap().clone()
}

fn container<'a, T>(
    found: &ChunkScan<'a>,
    palette: &PaletteScan,
    size: usize,
    read: impl Fn(&PaletteEntry<'a>) -> T,
) -> PalettedContainer<T> {
    let mut indices = vec![0; size];
    found.unpack(palette, &mut indices);
    PalettedContainer {
        palette: found.entries(palette).map(|e| read(&e)).collect(),
        indices,
    }
}

/// Whether the scan finds the chunk. If so, all it found has to be what the whole of it reads as.
fn found(bytes: &[u8]) -> bool {
    let mut buffer = ScanBuffer::default();
    let Some(found) = buffer.scan(bytes) else { return false };
    let whole = mctk_nbt::from_bytes(bytes, Flavor::Java).expect("reads");
    assert_eq!(found.block_entities().as_ref(), whole.tag.get("block_entities").filter(|t| t.as_list().is_some()));
    let whole = Chunk::from_nbt(whole).expect("is a chunk");
    assert_eq!(whole.era, ChunkEra::Modern);
    assert_eq!(found.sections.len(), whole.sections.len());
    for (f, s) in found.sections.iter().zip(&whole.sections) {
        let blocks = f.blocks.as_ref().map(|p| container(&found, p, 4096, PaletteEntry::block));
        let biomes = f.biomes.as_ref().map(|p| container(&found, p, 64, PaletteEntry::biome));
        assert_eq!((f.y, blocks.map(BlockStorage::Palette), biomes), (s.y, s.blocks.clone(), s.biomes.clone()));
    }
    true
}

#[test]
fn finds_every_size_of_palette_in_every_form() {
    for form in [Form::Named, Form::Id, Form::Wrapped] {
        let sizes = [(1, 1), (2, 2), (3, 3), (16, 4), (17, 5), (33, 8), (300, 40)];
        let mut sections: Vec<Tag> = sizes.iter().zip(-4..).map(|(&(b, m), y)| section(y, form, &blocks(b), &biomes(m))).collect();
        assert!(found(&bytes(Tag::Compound(chunk(sections.clone())))));
        // In another order, and two for the same height.
        sections.reverse();
        sections.push(section(0, form, &blocks(5), &biomes(1)));
        assert!(found(&bytes(Tag::Compound(chunk(sections)))));
    }
    // Names alone, as most sections have them in 26.x.
    let air = compound(vec![("palette", list(TagType::String, vec![text("minecraft:air")]))]);
    let plain = |y, more: Vec<(&str, Tag)>| {
        let mut tags = vec![("Y", Tag::Byte(y)), ("block_states", air.clone())];
        tags.extend(more);
        compound(tags)
    };
    // (Only light in the last one.)
    let light = compound(vec![("Y", Tag::Byte(9)), ("SkyLight", Tag::ByteArray(vec![0; 2048]))]);
    assert!(found(&bytes(Tag::Compound(chunk(vec![plain(1, vec![]), plain(2, vec![("SkyLight", Tag::ByteArray(vec![0; 2048]))]), light])))));
    assert!(found(&bytes(Tag::Compound(chunk(vec![])))));
}

#[test]
fn leaves_what_it_does_not_know_to_the_reader() {
    let usual = || section(0, Form::Id, &blocks(5), &biomes(3));
    let whole = |edit: &dyn Fn(&mut Compound)| {
        let mut c = chunk(vec![usual()]);
        edit(&mut c);
        bytes(Tag::Compound(c))
    };
    let one = |edit: &dyn Fn(&mut Compound)| {
        let mut s = usual();
        edit(s.as_compound_mut().unwrap());
        bytes(Tag::Compound(chunk(vec![s])))
    };
    let states = |tags: Vec<(&str, Tag)>| {
        let states = compound(tags);
        one(&|s| {
            s.insert("block_states".into(), states.clone());
        })
    };
    let names = |n: usize| list(TagType::String, (0..n).map(|i| text(&format!("a:{i}"))).collect());
    assert!(found(&whole(&|_| ())) && found(&one(&|_| ())));
    assert!(found(&states(vec![("palette", names(3)), ("data", Tag::LongArray(vec![0; 256]))])));

    let unknown = [
        // Before 1.18, by where its sections are.
        bytes(compound(vec![("Level", Tag::Compound(chunk(vec![usual()])))])),
        whole(&|c| drop(c.insert("Level".into(), compound(vec![])))),
        // Something missing, or of another kind.
        whole(&|c| drop(c.shift_remove("sections"))),
        whole(&|c| drop(c.shift_remove("xPos"))),
        whole(&|c| drop(c.insert("zPos".into(), Tag::Byte(1)))),
        whole(&|c| drop(c.insert("sections".into(), list(TagType::String, vec![text("a")])))),
        one(&|s| drop(s.shift_remove("Y"))),
        one(&|s| drop(s.insert("Y".into(), Tag::Int(0)))),
        one(&|s| drop(s.insert("biomes".into(), text("a")))),
        states(vec![("data", Tag::LongArray(vec![0; 256]))]),
        states(vec![("palette", names(0))]),
        states(vec![("palette", names(2))]),
        states(vec![("palette", names(2)), ("data", Tag::IntArray(vec![0; 256]))]),
        states(vec![("palette", list(TagType::Int, vec![Tag::Int(1)]))]),
        states(vec![("palette", list(TagType::Compound, vec![compound(vec![("a", text("b"))])]))]),
        states(vec![("palette", list(TagType::Compound, vec![compound(vec![("id", Tag::Int(1))])]))]),
        // Numbers packed wider than need be (which the reader takes), too few, and one with no entry.
        states(vec![("palette", names(3)), ("data", Tag::LongArray(vec![0; 512]))]),
        states(vec![("palette", names(3)), ("data", Tag::LongArray(vec![0; 255]))]),
        states(vec![("palette", names(3)), ("data", Tag::LongArray([vec![0; 255], vec![3]].concat()))]),
    ];
    for (i, bytes) in unknown.iter().enumerate() {
        assert!(!found(bytes), "{i}");
    }
}

#[test]
fn a_damaged_chunk_is_not_taken_for_another() {
    let sections = vec![section(0, Form::Wrapped, &blocks(4), &biomes(3)), section(1, Form::Id, &blocks(1), &biomes(1))];
    let bytes = bytes(Tag::Compound(chunk(sections)));
    let mut still = 0;
    // (Not every one of the bytes of light and of the packed numbers.)
    for at in (0..bytes.len()).filter(|at| bytes[*at] != 3 && (bytes[*at] > 0x40 || at % 7 == 0)) {
        for value in [0, 1, 8, 10, 12, 0x20, 0x59, 0x80, 0xc1, 0xff] {
            let mut wrong = bytes.clone();
            wrong[at] = value;
            still += usize::from(found(&wrong));
        }
        assert!(!found(&bytes[..at]), "cut off at {at}");
    }
    assert!(still > 100, "some of them are still found");
}
