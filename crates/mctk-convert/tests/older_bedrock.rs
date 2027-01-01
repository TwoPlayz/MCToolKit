//! Conversions to an older Bedrock version, with whole worlds. The version being written holds for everything that runs
//! meanwhile, so these tests are a program of their own and take turns.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use mctk_anvil::{ChunkCompression, ChunkPos, RawChunk, RegionBuilder};
use mctk_bedrock::{BedrockWorld, ChunkKey, ChunkTag, Dimension, Key, SubChunk, SubChunkBody};
use mctk_convert::route::{self, Edition};
use mctk_convert::{ConvertOptions, Progress, single};
use mctk_java::{BlockState, BlockStorage, Chunk, PaletteStyle, PalettedContainer, Section};
use mctk_mapping::{BEDROCK_BLOCK_VERSION, BedrockBlock, JAVA_DATA_VERSION, block_version, downgraded, mappings};
use mctk_nbt::{Compound, Flavor, List, NamedTag, Tag, TagType};
use mctk_replace::{Action, ReplacementMap, Scan};

/// A folder for one test, gone when the test is over; the next test waits until then.
struct Folder(PathBuf, #[allow(dead_code)] MutexGuard<'static, ()>);

impl Folder {
    fn new(name: &str) -> Folder {
        static TURN: Mutex<()> = Mutex::new(());
        let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("mctk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir, turn)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A Java world of one chunk that has the blocks in a row from (0, 64, 0) on, two apart. An upper half stands on the one
/// before it.
fn java_world(dir: &Path, blocks: &[BlockState]) {
    java_world_with(dir, blocks, Vec::new());
}

/// The same with block entities.
fn java_world_with(dir: &Path, blocks: &[BlockState], block_entities: Vec<Compound>) {
    let mut section = PalettedContainer::filled(BlockState::air(), 4096);
    for (i, block) in blocks.iter().enumerate() {
        let (i, y) = if block.properties.get("half").is_some_and(|h| h == "upper") { (i - 1, 1) } else { (i, 0) };
        section.set(mctk_java::block_index(i % 8 * 2, y, i / 8 * 2), block.clone());
    }
    let biomes = PalettedContainer::filled("minecraft:plains".to_string(), 64);
    let fields = compound(&[("Status", text("minecraft:full")), ("block_entities", list(block_entities))]);
    let sections = vec![Section::new(4, Some(BlockStorage::Palette(section)), Some(biomes))];
    let chunk = Chunk::new_modern(0, 0, JAVA_DATA_VERSION, PaletteStyle::IdString, fields, sections);
    let mut region = RegionBuilder::new();
    region.set(0, 0, Some(RawChunk::encode(&chunk.to_nbt(), ChunkCompression::Zlib, 0).unwrap()));
    std::fs::create_dir_all(dir.join("region")).unwrap();
    region.write(&dir.join("region"), ChunkPos::new(0, 0).region()).unwrap();
    let data = Compound::from([("LevelName".to_string(), Tag::String("A test".into())), ("DataVersion".to_string(), Tag::Int(JAVA_DATA_VERSION))]);
    let root = NamedTag { name: String::new(), tag: Tag::Compound(Compound::from([("Data".to_string(), Tag::Compound(data))])) };
    std::fs::write(dir.join("level.dat"), mctk_nbt::to_bytes(&root, Flavor::Java).unwrap()).unwrap();
}

fn text(s: &str) -> Tag {
    Tag::String(s.to_string())
}

fn compound(pairs: &[(&str, Tag)]) -> Compound {
    pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

fn list(items: Vec<Compound>) -> Tag {
    Tag::List(List::from_tags(TagType::Compound, items.into_iter().map(Tag::Compound).collect()).unwrap())
}

/// What a Bedrock world's records of one kind hold, one compound after another in each.
fn records(dir: &Path, tag: ChunkTag) -> Vec<Compound> {
    let world = BedrockWorld::open(dir).unwrap();
    let mut out = Vec::new();
    for (_, v) in world.db.entries.iter().filter(|(k, _)| matches!(Key::decode(k), Key::Chunk(c) if c.tag == tag)) {
        let mut rest = v.as_slice();
        while !rest.is_empty() {
            out.extend(mctk_nbt::read_root(&mut rest, Flavor::Bedrock).unwrap().tag.as_compound().cloned());
        }
    }
    out
}

/// Every block a Bedrock world holds, as it is saved there.
fn palettes(dir: &Path) -> Vec<NamedTag> {
    let world = BedrockWorld::open(dir).unwrap();
    let subs = world.db.entries.iter().filter(|(k, _)| matches!(Key::decode(k), Key::Chunk(c) if c.tag == ChunkTag::SubChunkPrefix));
    subs.flat_map(|(_, v)| match SubChunk::parse(v).unwrap().body {
        SubChunkBody::Palettized(storages) => storages.into_iter().flat_map(|s| s.palette).collect(),
        _ => Vec::new(),
    })
    .collect()
}

fn to_bedrock(dir: &Path, version: &str) -> Result<String, String> {
    route::java_to_bedrock_job(&dir.join("java"), &dir.join(version), version, &ReplacementMap::default(), &ConvertOptions::default(), &Progress::default())
}

/// The blocks of the test's world of one Bedrock version after it was made one of another. (Another game mode is asked for,
/// as a world with nothing to change is only copied.)
fn bedrock_to_bedrock(dir: &Path, from: &str, to: &str, map: &ReplacementMap) -> Vec<NamedTag> {
    let (src, out) = (dir.join(from), dir.join(format!("{from} to {to}, {} chosen", map.len())));
    if !src.exists() {
        to_bedrock(dir, from).unwrap();
    }
    let options = ConvertOptions { game_mode: Some(1), ..ConvertOptions::default() };
    route::route(Edition::Bedrock, Edition::Bedrock, &src, &out, "", to, map, &options, None, &Progress::default()).unwrap();
    palettes(&out)
}

/// Blocks that older versions spell in many other ways and that all their tables know, none of them joined to another.
fn blocks() -> Vec<BlockState> {
    [
        "birch_planks", "light_gray_wool", "polished_andesite", "grass_block", "red_sand", "short_grass", "white_tulip", "lime_carpet",
        "birch_log[axis=x]", "dark_oak_leaves[distance=7,persistent=true]", "oak_stairs[facing=west,half=top]", "chest[facing=east]",
        "birch_door[facing=east,half=lower,hinge=right,open=true]", "birch_door[facing=east,half=upper,hinge=right,open=true]",
        "spruce_fence_gate[facing=north,open=true]", "oak_fence", "blue_stained_glass_pane", "mossy_cobblestone_wall", "potted_oak_sapling",
        "smooth_stone_slab[type=top]", "creeper_wall_head[facing=east]", "wither_skeleton_skull[rotation=0]", "snow[layers=5]", "cactus[age=7]",
        "powered_rail[shape=east_west,powered=true]", "observer[facing=west,powered=true]", "lever[face=wall,facing=east,powered=true]",
        "lever[face=floor,facing=north]", "piston[facing=east]", "sticky_piston[facing=down]", "turtle_egg[eggs=3,hatch=1]", "sugar_cane[age=9]",
        "sea_pickle[pickles=3,waterlogged=false]", "farmland[moisture=7]", "composter[level=4]", "respawn_anchor[charges=3]", "beehive[facing=west,honey_level=5]",
        "cocoa[age=2,facing=east]", "nether_wart[age=2]", "chorus_flower[age=3]", "hopper[enabled=false,facing=west]", "bamboo[age=1,leaves=large,stage=1]",
        "scaffolding[distance=3]", "redstone_lamp[lit=true]", "wheat[age=5]", "repeater[delay=3,facing=west,powered=true]", "cave_vines[age=4]",
    ]
    .map(|b| mctk_replace::parse_state(&format!("minecraft:{b}")).unwrap())
    .to_vec()
}

/// The blocks of a Java world, each with how often it is there.
fn java_blocks(dir: &Path) -> BTreeMap<BlockState, u64> {
    let all = Scan::java_world(dir).unwrap().blocks;
    all.into_iter().filter(|(s, _)| !s.is_air()).map(|(s, n)| (mappings().complete_java(&s), n)).collect()
}

#[test]
fn a_world_of_an_older_version_has_the_same_blocks_in_java() {
    let dir = Folder::new("older-and-back");
    java_world(&dir.0.join("java"), &blocks());
    let options = ConvertOptions::default();
    for version in ["1.17.41.01", "1.18.33.02", "1.19.50.02", "1.20.15.01", "1.20.50.03", "1.21.20.03", "1.21.50.10"] {
        // The REPLACE step has nothing to ask on either way.
        let asked = |from, to, src: &str| route::replace_plan(from, to, &dir.0.join(src), "", version, &options).unwrap().unwrap().0.groups;
        assert_eq!(asked(Edition::Java, Edition::Bedrock, "java"), [], "to {version}");
        to_bedrock(&dir.0, version).unwrap();
        assert_eq!(asked(Edition::Bedrock, Edition::Java, version), [], "from {version}");
        let back = dir.0.join(format!("{version} back"));
        route::bedrock_to_java_job(&dir.0.join(version), &back, &ReplacementMap::default(), &options, &Progress::default()).unwrap();
        assert_eq!(java_blocks(&back), java_blocks(&dir.0.join("java")), "{version}");
    }
}

/// The game brings an older world up to date itself, by the number each block has.
#[test]
fn a_bedrock_world_keeps_blocks_of_older_versions_as_they_are() {
    let dir = Folder::new("older-kept");
    java_world(&dir.0.join("java"), &blocks());
    let mut map = ReplacementMap::default();
    // The names before and after of the blocks that change.
    let changed = |from: &str, to: &str, map: &ReplacementMap| {
        let out = bedrock_to_bedrock(&dir.0, from, to, map);
        let name = |b: &NamedTag| b.tag.get("name").and_then(Tag::as_str).unwrap().replace("minecraft:", "");
        palettes(&dir.0.join(from)).iter().zip(&out).filter(|(a, b)| a != b).map(|(a, b)| format!("{} -> {}", name(a), name(b))).collect::<Vec<_>>()
    };
    assert_eq!(changed("1.19.50.02", "1.26.61.1", &map), [""; 0]);
    // The number of this one is today's, though its stairs and fences lack states of today: they are not the converter's to fill in.
    assert_eq!(changed("1.21.93.1", "1.26.61.1", &map), [""; 0]);
    // These two have the same number, and one block that they name otherwise.
    assert_eq!(changed("1.19.50.02", "1.18.33.02", &map), ["stone_block_slab -> stone_slab"]);
    // What the user chose for one is done.
    map.set("minecraft:birch_planks", Action::Block("minecraft:oak_planks".into()));
    assert_eq!(changed("1.19.50.02", "1.26.61.1", &map), ["planks -> oak_planks"]);
}

/// A state that a block had for a while only is there in a world of the time. (`skull` had one more up to 1.18.2.)
#[test]
fn a_bedrock_world_made_older_has_blocks_of_that_version_with_all_their_states() {
    let dir = Folder::new("older-states");
    java_world(&dir.0.join("java"), &blocks());
    for (from, to) in [("1.26.61.1", "1.18.2.03"), ("1.21.30.03", "1.18.2.03"), ("1.18.2.03", "1.17.41.01")] {
        let version = mctk_registry::builtin::bedrock(to).unwrap();
        for b in bedrock_to_bedrock(&dir.0, from, to, &ReplacementMap::default()) {
            let b = BedrockBlock::as_saved(b.tag.as_compound().unwrap()).unwrap().to_state();
            let mut states: Vec<_> = version.blocks.get(&b.name).unwrap_or_else(|| panic!("{to} from {from}: {b}")).properties.keys().collect();
            states.sort();
            assert_eq!(b.properties.keys().collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>(), states, "{to} from {from}: {b}");
        }
    }
}

/// The names that a stack had, the block it places and the kind of a head: older versions know no others. Up to 1.19.70 a sign had one side.
#[test]
fn signs_and_items_are_as_the_older_version_has_them() {
    let dir = Folder::new("older-items");
    let items = ["poppy", "birch_planks", "wither_skeleton_skull", "oak_sapling", "diamond_sword", "white_concrete", "turtle_scute", "red_bed", "cauldron", "dirt_path"];
    let stack = |slot: usize, id: &str| compound(&[("Slot", Tag::Byte(slot as i8)), ("id", text(&format!("minecraft:{id}"))), ("count", Tag::Int(slot as i32 + 1))]);
    let at = |id: &str, x: i32| compound(&[("id", text(id)), ("x", Tag::Int(x)), ("y", Tag::Int(64)), ("z", Tag::Int(0))]);
    let mut chest = at("minecraft:chest", 0);
    chest.insert("Items".into(), list(items.iter().enumerate().map(|(i, id)| stack(i, id)).collect()));
    let side = |lines: [&str; 4]| Tag::Compound(compound(&[("messages", Tag::List(List::from_tags(TagType::String, lines.map(text).to_vec()).unwrap())), ("color", text("red")), ("has_glowing_text", Tag::Byte(1))]));
    let mut sign = at("minecraft:sign", 2);
    sign.insert("front_text".into(), side(["Mine", "", "Keep out", ""]));
    sign.insert("back_text".into(), side(["", "Secret", "", ""]));
    let blocks = ["minecraft:chest", "minecraft:oak_sign"].map(BlockState::new);
    java_world_with(&dir.0.join("java"), &blocks, vec![chest, sign]);
    let of = |c: &Compound, key: &str| c.get(key).and_then(Tag::as_str).map(|s| s.replace("minecraft:", "")).unwrap_or_default();
    for (version, names) in [
        ("1.17.41.01", ["red_flower", "planks", "skull 1", "sapling", "diamond_sword", "concrete", "scute", "bed 14", "cauldron", "grass_path"]),
        ("1.19.50.02", ["red_flower", "planks", "skull 1", "sapling", "diamond_sword", "concrete", "scute", "bed 14", "cauldron", "grass_path"]),
        ("1.20.50.03", ["red_flower", "birch_planks", "skull 1", "sapling", "diamond_sword", "white_concrete", "scute", "bed 14", "cauldron", "grass_path"]),
        ("1.21.50.10", ["poppy", "birch_planks", "wither_skeleton_skull", "oak_sapling", "diamond_sword", "white_concrete", "turtle_scute", "bed 14", "cauldron", "grass_path"]),
    ] {
        let known = mctk_registry::builtin::bedrock(version).unwrap();
        let one_side = version < "1.19.80";
        // From Java, and from a world of the newest version. (Its items say no block, as Java's: a real one's do.)
        to_bedrock(&dir.0, version).unwrap();
        bedrock_to_bedrock(&dir.0, "1.26.61.1", version, &ReplacementMap::default());
        for world in [version.to_string(), format!("1.26.61.1 to {version}, 0 chosen")] {
            let there = records(&dir.0.join(&world), ChunkTag::BlockEntity);
            let chest = there.iter().find(|b| of(b, "id") == "Chest").unwrap();
            let stacks: Vec<&Compound> = chest.get("Items").and_then(Tag::as_list).unwrap().iter().filter_map(Tag::as_compound).collect();
            let said = stacks.iter().map(|s| match s.get("Damage").and_then(Tag::as_i64).unwrap() {
                0 => of(s, "Name"),
                n => format!("{} {n}", of(s, "Name")),
            });
            assert_eq!(said.collect::<Vec<_>>(), names, "{world}");
            for block in stacks.iter().filter_map(|s| s.get("Block")?.as_compound()) {
                let b = BedrockBlock::as_saved(block).unwrap().to_state();
                assert_eq!(known.check_block(&b.name, b.properties.iter().map(|(k, v)| (k.as_str(), v.as_str()))), mctk_registry::BlockCheck::Exact, "{world}: {b}");
            }
            let sign = there.iter().find(|b| of(b, "id") == "Sign").unwrap();
            let front = if one_side { sign } else { sign.get("FrontText").and_then(Tag::as_compound).unwrap() };
            assert_eq!((of(front, "Text"), front.get("IgnoreLighting")), ("Mine\n\nKeep out\n\n".to_string(), Some(&Tag::Byte(1))), "{world}");
            assert_eq!([sign.contains_key("FrontText"), sign.contains_key("BackText"), sign.contains_key("Text")], [!one_side, !one_side, one_side], "{world}");
            // And all of it back in Java.
            let back = dir.0.join(format!("{world} back"));
            route::bedrock_to_java_job(&dir.0.join(&world), &back, &ReplacementMap::default(), &ConvertOptions::default(), &Progress::default()).unwrap();
            let (chest, sign) = java_chest_and_sign(&back);
            let ids: Vec<_> = chest.get("Items").and_then(Tag::as_list).unwrap().iter().filter_map(|i| Some((of(i.as_compound()?, "id"), i.get("count")?.as_i64()?))).collect();
            assert_eq!(ids, items.iter().enumerate().map(|(i, id)| (id.to_string(), i as i64 + 1)).collect::<Vec<_>>(), "{world}");
            let front = sign.get("front_text").and_then(Tag::as_compound).unwrap();
            let lines: Vec<_> = front.get("messages").and_then(Tag::as_list).unwrap().iter().filter_map(Tag::as_str).collect();
            assert_eq!((lines, of(front, "color"), front.get("has_glowing_text")), (vec!["Mine", "", "Keep out", ""], "red".to_string(), Some(&Tag::Byte(1))), "{world}");
        }
    }
}

/// The only chunk of a Java world.
fn java_chunk(dir: &Path) -> Compound {
    let region = ["region", "dimensions/minecraft/overworld/region"].map(|r| dir.join(r)).into_iter().find(|r| r.is_dir()).unwrap();
    let region = mctk_anvil::Region::open(region.join("r.0.0.mca")).unwrap();
    region.read_chunk(0, 0).unwrap().unwrap().tag.as_compound().unwrap().clone()
}

/// The chest and the sign of the only chunk of a Java world.
fn java_chest_and_sign(dir: &Path) -> (Compound, Compound) {
    let tiles: Vec<Compound> = java_chunk(dir).get("block_entities").and_then(Tag::as_list).unwrap().iter().filter_map(Tag::as_compound).cloned().collect();
    let of = |id: &str| tiles.iter().find(|t| t.get("id").and_then(Tag::as_str) == Some(id)).unwrap().clone();
    (of("minecraft:chest"), of("minecraft:sign"))
}

/// Before 1.2.13 blocks were numbers, and so were items and, a little earlier, mobs. A world of today still has chunks from then where nobody was.
#[test]
fn a_chunk_of_numbers_arrives_whole_in_java() {
    let dir = Folder::new("numbers");
    java_world(&dir.0.join("java"), &blocks());
    to_bedrock(&dir.0, "1.17.41.01").unwrap();
    let mut world = BedrockWorld::open(dir.0.join("1.17.41.01")).unwrap();
    let key = |tag: ChunkTag, subchunk: Option<i8>| Key::Chunk(ChunkKey { x: 0, z: 0, dimension: Dimension::Overworld, tag, subchunk }).encode();
    world.db.entries.retain(|k, _| !matches!(Key::decode(k), Key::Chunk(c) if matches!(c.tag, ChunkTag::SubChunkPrefix | ChunkTag::BlockEntity | ChunkTag::Data3D)));
    // Below, the numbers of the whole column in one record; above it a section with its own.
    let below = [
        (0, 10, 0, 64, 2), (0, 11, 0, 64, 9), (2, 10, 0, 241, 11), (4, 10, 0, 236, 6), (6, 10, 0, 199, 2), (8, 10, 0, 63, 4), (10, 10, 0, 54, 5), (12, 10, 0, 26, 8),
        (14, 10, 0, 140, 0), (0, 10, 2, 144, 1), (2, 10, 2, 52, 0), (4, 10, 2, 198, 0), (6, 10, 2, 208, 1), (8, 10, 2, 218, 1), (10, 10, 2, 59, 7), (12, 10, 2, 219, 2),
    ];
    let mut terrain = vec![0u8; 32768 + 16384];
    for (x, y, z, id, data) in below {
        let i = x * 2048 + z * 128 + y;
        terrain[i] = id;
        terrain[32768 + i / 2] |= data << (i % 2 * 4);
    }
    world.db.entries.insert(key(ChunkTag::LegacyTerrain, None), terrain);
    let mut section = vec![0u8; 1 + 4096 + 2048];
    section[1 + mctk_bedrock::block_index(1, 0, 1)] = 251;
    world.db.entries.insert(key(ChunkTag::SubChunkPrefix, Some(8)), section);
    let bytes = |c: Compound| mctk_nbt::to_bytes(&NamedTag { name: String::new(), tag: Tag::Compound(c) }, Flavor::Bedrock).unwrap();
    let at = |id: &str, x: i32, z: i32, more: &[(&str, Tag)]| {
        let mut c = compound(&[("id", text(id)), ("x", Tag::Int(x)), ("y", Tag::Int(10)), ("z", Tag::Int(z))]);
        c.extend(compound(more));
        bytes(c)
    };
    let stack = |id: i16, damage: i16| compound(&[("id", Tag::Short(id)), ("Damage", Tag::Short(damage)), ("Count", Tag::Byte(3)), ("Slot", Tag::Byte(0))]);
    let tiles = [
        at("ItemFrame", 6, 0, &[("Item", Tag::Compound(stack(264, 0))), ("ItemRotation", Tag::Byte(0))]),
        at("Sign", 8, 0, &[("Text1", text("Old")), ("Text2", text("words")), ("Text3", text("")), ("Text4", text(""))]),
        at("Chest", 10, 0, &[("Items", list(vec![stack(351, 4)]))]),
        at("FlowerPot", 14, 0, &[("item", Tag::Short(38)), ("mData", Tag::Int(2))]),
        at("Skull", 0, 2, &[("SkullType", Tag::Byte(2)), ("Rot", Tag::Byte(4))]),
        at("MobSpawner", 2, 2, &[("EntityId", Tag::Int(32))]),
    ];
    world.db.entries.insert(key(ChunkTag::BlockEntity, None), tiles.concat());
    let place = [5.5f32, 12.0, 5.5].map(Tag::Float).to_vec();
    let pig = compound(&[("id", Tag::Int(12)), ("Pos", Tag::List(List::from_tags(TagType::Float, place).unwrap())), ("UniqueID", Tag::Long(77))]);
    world.db.entries.insert(key(ChunkTag::Entity, None), bytes(pig));
    world.save_to_folder(dir.0.join("numbers")).unwrap();

    let (map, options, progress) = (ReplacementMap::default(), ConvertOptions::default(), Progress::default());
    assert_eq!(route::replace_plan(Edition::Bedrock, Edition::Java, &dir.0.join("numbers"), "", "26.3", &options).unwrap().unwrap().0.groups, []);
    let said = route::bedrock_to_java_job(&dir.0.join("numbers"), &dir.0.join("numbers back"), &map, &options, &progress).unwrap();
    assert!(!said.contains("not") && !said.contains("unknown"), "{said}");
    let blocks: Vec<String> = java_blocks(&dir.0.join("numbers back")).into_keys().map(|b| b.to_string().replace("minecraft:", "")).collect();
    for block in [
        "oak_door[facing=west,half=lower,hinge=right,open=false,powered=false]", "oak_door[facing=west,half=upper,hinge=right,open=false,powered=false]", "blue_stained_glass", "pink_concrete",
        "oak_sign[rotation=4,waterlogged=false]", "chest[facing=east,type=single,waterlogged=false]", "red_bed[facing=south,occupied=false,part=head]", "potted_allium", "zombie_head[powered=false,rotation=4]",
        "spawner", "dirt_path", "end_rod[facing=up]", "orange_shulker_box[facing=up]", "wheat[age=7]", "purple_glazed_terracotta[facing=north]", "observer[facing=down,powered=false]",
    ] {
        assert!(blocks.iter().any(|b| b == block), "{block} is not among {blocks:#?}");
    }
    let chunk = java_chunk(&dir.0.join("numbers back"));
    let tiles: Vec<&Compound> = chunk.get("block_entities").and_then(Tag::as_list).unwrap().iter().filter_map(Tag::as_compound).collect();
    let tile = |id: &str| tiles.iter().find(|t| t.get("id").and_then(Tag::as_str) == Some(id)).unwrap_or_else(|| panic!("{id}"));
    let item = tile("minecraft:chest").get("Items").and_then(Tag::as_list).unwrap().iter().next().unwrap().as_compound().unwrap();
    assert_eq!((item.get("id").and_then(Tag::as_str), item.get("count").and_then(Tag::as_i64)), (Some("minecraft:lapis_lazuli"), Some(3)));
    assert!(format!("{:?}", tile("minecraft:mob_spawner")).contains("minecraft:zombie"));
    assert!(format!("{:?}", tile("minecraft:sign")).contains("words"));
    let entities = java_entities(&dir.0.join("numbers back"));
    let mut ids: Vec<&str> = entities.iter().filter_map(|e| e.get("id").and_then(Tag::as_str)).collect();
    ids.sort();
    assert_eq!(ids, ["minecraft:item_frame", "minecraft:pig"]);
    let frame = entities.iter().find(|e| e.contains_key("Item")).unwrap();
    assert_eq!(frame.get("Item").and_then(|i| i.get("id")).and_then(Tag::as_str), Some("minecraft:diamond"));
}

/// Up to 1.21 a Bedrock world did not say how fences and the like are joined. The game works it out when it first loads the chunk, if it is told where.
#[test]
fn java_is_told_which_blocks_it_has_to_join() {
    let dir = Folder::new("joined");
    // (Two apart, from (0, 64, 0) on, eight in a row.)
    let row = ["oak_fence", "stone", "glass_pane", "oak_stairs", "redstone_wire", "cobblestone_wall", "note_block", "repeater", "dirt", "iron_bars"];
    java_world(&dir.0.join("java"), &row.map(|b| BlockState::new(format!("minecraft:{b}"))));
    let job = |from: &str, to: &str, version: &str| {
        let made = route::route(Edition::Bedrock, Edition::Java, &dir.0.join(from), &dir.0.join(to), version, "", &ReplacementMap::default(), &ConvertOptions::default(), None, &Progress::default());
        made.unwrap()
    };
    let at = |i: i32| (i / 8 * 2) << 4 | (i % 8 * 2);
    for (from, unsaid) in [("1.21.50.10", vec![0, 2, 3, 4, 6, 7, 9]), ("1.26.61.1", vec![6, 7])] {
        to_bedrock(&dir.0, from).unwrap();
        job(from, &format!("{from} now"), "26.3");
        let there = Tag::IntArray(unsaid.into_iter().map(at).collect());
        let todo = java_chunk(&dir.0.join(format!("{from} now"))).get("UpgradeData").unwrap().clone();
        assert_eq!(todo.get("Indices"), Some(&Tag::Compound(compound(&[("8", there.clone())]))), "{from}");
        // The fence stands in the corner, the rest of that row on the north side. The bars are inside.
        assert_eq!(todo.get("Sides"), Some(&Tag::Byte(if from == "1.26.61.1" { 1 } else { (128 | 1u8) as i8 })), "{from}");
        job(from, &format!("{from} then"), "1.16.5");
        let old = java_chunk(&dir.0.join(format!("{from} then")));
        let todo = old.get("Level").and_then(|l| l.get("UpgradeData")).unwrap().clone();
        assert_eq!(todo.get("Indices"), Some(&Tag::Compound(compound(&[("4", there)]))), "{from}");
    }
}

/// The entities of the only chunk of a Java world.
fn java_entities(dir: &Path) -> Vec<Compound> {
    let folder = ["entities", "dimensions/minecraft/overworld/entities"].map(|r| dir.join(r)).into_iter().find(|r| r.is_dir()).unwrap();
    let chunk = mctk_anvil::Region::open(folder.join("r.0.0.mca")).unwrap().read_chunk(0, 0).unwrap().unwrap();
    chunk.tag.get("Entities").and_then(Tag::as_list).unwrap().iter().filter_map(Tag::as_compound).cloned().collect()
}

#[test]
fn after_a_conversion_to_an_older_version_blocks_are_written_for_the_newest_again() {
    let dir = Folder::new("version-over");
    java_world(&dir.0.join("java"), &[BlockState::new("minecraft:andesite")]);
    let andesite = BedrockBlock { name: "minecraft:andesite".into(), states: Compound::new() };
    let newest = || downgraded(&andesite).is_none() && block_version() == BEDROCK_BLOCK_VERSION;
    to_bedrock(&dir.0, "1.20.0.01").unwrap();
    let written = palettes(&dir.0.join("1.20.0.01")).into_iter().find(|b| b.tag.get("name").and_then(Tag::as_str) == Some("minecraft:stone")).expect("andesite as that version calls it");
    assert_eq!(written.tag.get("states").and_then(|s| s.get("stone_type")), Some(&Tag::String("andesite".into())));
    assert_eq!(written.tag.get("version"), Some(&Tag::Int(18_087_969)));
    assert!(newest());
    // Also after one that failed (its folder is not empty any more).
    assert!(to_bedrock(&dir.0, "1.20.0.01").is_err());
    assert!(newest());
}

/// What the editor puts in a world while a conversion to an older version runs is no part of that conversion.
#[test]
fn a_single_thing_is_made_for_the_newest_version_also_during_a_conversion() {
    let _dir = Folder::new("version-single");
    let text = |t: &str| Tag::String(t.into());
    let state = Compound::from([("Name".to_string(), text("minecraft:andesite"))]);
    let mut falling = Compound::from([("id".to_string(), text("minecraft:falling_block")), ("BlockState".to_string(), Tag::Compound(state))]);
    falling.insert("Pos".into(), Tag::List(mctk_nbt::List::from_tags(mctk_nbt::TagType::Double, vec![Tag::Double(0.5); 3]).unwrap()));
    let _target = mctk_convert::set_bedrock_target(&mctk_registry::builtin::bedrock("1.20.0.01").unwrap());
    assert_ne!(block_version(), BEDROCK_BLOCK_VERSION);
    let actor = single::entity_for_bedrock(&falling, 1).unwrap();
    let block = actor.get("FallingBlock").unwrap();
    assert_eq!((block.get("name"), block.get("version")), (Some(&text("minecraft:andesite")), Some(&Tag::Int(BEDROCK_BLOCK_VERSION))));
}
