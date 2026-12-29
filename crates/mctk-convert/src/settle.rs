//! Block states Java works out from the blocks around them, which a Bedrock world does not keep:
//! how far leaves are from a log, whether kelp and vines are a tip or the stem below one, which
//! faces of a huge mushroom touch the same block, grass under snow, and what one half of an old door
//! says of the other. Java keeps these in the block state and only works them out again when a
//! neighbour changes, so a chunk from Bedrock gets them set here as the game would have them (leaves
//! left at the farthest distance would all decay).

use std::collections::{HashMap, VecDeque};

use mctk_java::{BlockState, BlockStorage as JavaStorage, Chunk};
use mctk_mapping::mappings;
use mctk_nbt::{Compound, NamedTag, Tag};

/// What [`Around`] keeps of a block: nothing, a log, leaves (2 to 8: distance 1 to 7), or one of
/// the huge mushroom blocks.
const LOG: u8 = 1;
const LEAVES_FAR: u8 = 8;
const RED: u8 = 9;
const BROWN: u8 = 10;
const STEM: u8 = 11;

/// Java's `logs` tag: what leaves count their distance from.
fn is_log(name: &str) -> bool {
    let n = name.trim_start_matches("minecraft:");
    n.ends_with("_log") || n.ends_with("_wood") || n.ends_with("_hyphae") || n.ends_with("crimson_stem") || n.ends_with("warped_stem")
}

pub(crate) fn class(name: &str) -> u8 {
    match name.trim_start_matches("minecraft:") {
        "red_mushroom_block" => RED,
        "brown_mushroom_block" => BROWN,
        "mushroom_stem" => STEM,
        n if n.ends_with("_leaves") => LEAVES_FAR,
        _ if is_log(name) => LOG,
        _ => 0,
    }
}

fn mushroom_class(name: &str) -> u8 {
    match class(name) {
        c @ (RED | BROWN | STEM) => c,
        _ => 0,
    }
}

type Key = (i32, i32, i32, i32);

/// The leaves, logs and huge mushrooms of a whole world, section by section (dimension, chunk x,
/// section y, chunk z; blocks in Java order), so a chunk can see past its edges.
#[derive(Default)]
pub(crate) struct Around {
    sections: HashMap<Key, Box<[u8; 4096]>>,
}

impl Around {
    /// A section as [`Around`] keeps it, from the [`class`] of each palette entry (by the Java
    /// name it becomes) and the entry at each Java index, or nothing when it holds none of the
    /// blocks it keeps.
    pub(crate) fn section(classes: &[u8], slot: impl Fn(usize) -> usize) -> Option<Box<[u8; 4096]>> {
        if classes.iter().all(|c| *c == 0) {
            return None;
        }
        let mut out = Box::new([0u8; 4096]);
        for (i, c) in out.iter_mut().enumerate() {
            *c = classes.get(slot(i)).copied().unwrap_or(0);
        }
        Some(out)
    }

    pub(crate) fn insert(&mut self, dimension: i32, x: i32, sy: i32, z: i32, section: Box<[u8; 4096]>) {
        self.sections.insert((dimension, x, sy, z), section);
    }

    fn at(&self, d: i32, x: i32, y: i32, z: i32) -> u8 {
        let Some(s) = self.sections.get(&(d, x.div_euclid(16), y.div_euclid(16), z.div_euclid(16))) else { return 0 };
        s[mctk_java::block_index(x.rem_euclid(16) as usize, y.rem_euclid(16) as usize, z.rem_euclid(16) as usize)]
    }

    fn set(&mut self, d: i32, x: i32, y: i32, z: i32, v: u8) {
        if let Some(s) = self.sections.get_mut(&(d, x.div_euclid(16), y.div_euclid(16), z.div_euclid(16))) {
            s[mctk_java::block_index(x.rem_euclid(16) as usize, y.rem_euclid(16) as usize, z.rem_euclid(16) as usize)] = v;
        }
    }

    /// Gives every leaves block its distance from the nearest log (through other leaves, at most 7),
    /// as Java counts it, then forgets the sections that only held logs.
    pub(crate) fn spread(&mut self) {
        const SIDES: [(i32, i32, i32); 6] = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)];
        let mut queue: VecDeque<(Key, u8)> = VecDeque::new();
        for (&(d, cx, sy, cz), s) in &self.sections {
            for (i, c) in s.iter().enumerate() {
                if *c != LEAVES_FAR {
                    continue;
                }
                let (x, y, z) = (cx * 16 + (i & 15) as i32, sy * 16 + (i >> 8) as i32, cz * 16 + ((i >> 4) & 15) as i32);
                if SIDES.iter().any(|(dx, dy, dz)| self.at(d, x + dx, y + dy, z + dz) == LOG) {
                    queue.push_back(((d, x, y, z), 1));
                }
            }
        }
        for &((d, x, y, z), _) in &queue {
            self.set(d, x, y, z, 2);
        }
        while let Some(((d, x, y, z), dist)) = queue.pop_front() {
            if dist >= 7 {
                continue;
            }
            for (dx, dy, dz) in SIDES {
                let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                let c = self.at(d, nx, ny, nz);
                if (2..=LEAVES_FAR).contains(&c) && c > dist + 2 {
                    self.set(d, nx, ny, nz, dist + 2);
                    queue.push_back(((d, nx, ny, nz), dist + 1));
                }
            }
        }
        self.sections.retain(|_, s| s.iter().any(|c| *c >= 2));
    }
}

/// Whether a Bedrock state says how a block is joined to the ones beside it.
fn is_joint(state: &str) -> bool {
    matches!(state, "minecraft:corner" | "redstone_north" | "redstone_east" | "redstone_south" | "redstone_west")
        || state.starts_with("minecraft:connection_")
        || state.starts_with("wall_connection_type_")
}

/// Takes out of a palette entry how the block is joined, where nobody looked at what is beside it.
pub(crate) fn leave_joints_open(entry: &mut NamedTag) {
    if let Some(Tag::Compound(states)) = entry.tag.as_compound_mut().and_then(|c| c.get_mut("states")) {
        states.retain(|state, _| !is_joint(state));
    }
}

/// Whether a palette entry leaves open what Java wants to know of the blocks around it (`java` is the name of the block there). Up to 1.21 only walls
/// say how they are joined, before 1.16 nothing does. What a note block sounds like, whether a repeater is locked, and some more, no version says.
fn is_open(entry: &NamedTag, java: &str) -> bool {
    let name = java.strip_prefix("minecraft:").unwrap_or(java);
    let joined = matches!(name, "redstone_wire" | "fire" | "chorus_plant") || ["_fence", "_pane", "_bars", "_stairs", "_wall"].iter().any(|end| name.ends_with(end));
    let said = || entry.tag.get("states").and_then(Tag::as_compound).is_some_and(|states| states.keys().any(|state| is_joint(state)));
    matches!(name, "note_block" | "repeater" | "tripwire" | "campfire" | "soul_campfire") || joined && !said()
}

/// The blocks of a chunk whose shape the game has to work out when it first loads it, as it does by itself in a world from before 1.13.
#[derive(Default)]
pub(crate) struct Open {
    /// Where they are in each section, by its number from the lowest on.
    indices: Compound,
}

impl Open {
    /// Notes the ones of a section: `java` has the block of each palette entry there, `at` the place of each block in Bedrock's order.
    pub(crate) fn section(&mut self, number: i32, blocks: &mctk_bedrock::BlockStorage, java: &[BlockState]) {
        let open: Vec<bool> = blocks.palette.iter().zip(java).map(|(entry, java)| is_open(entry, &java.name)).collect();
        if !open.contains(&true) {
            return;
        }
        let of = |i: &usize| blocks.indices[mctk_bedrock::block_index(i & 15, i >> 8, i >> 4 & 15)] as usize;
        let there: Vec<i32> = (0..4096usize).filter(|i| open[of(i)]).map(|i| i as i32).collect();
        if !there.is_empty() {
            self.indices.insert(number.to_string(), Tag::IntArray(there));
        }
    }

    /// The `UpgradeData` of the chunk, if it needs one.
    pub(crate) fn into_tag(self) -> Option<Tag> {
        if self.indices.is_empty() {
            return None;
        }
        let there = self.indices.values().flat_map(|there| match there {
            Tag::IntArray(there) => there.as_slice(),
            _ => &[],
        });
        let sides = there.filter_map(|i| side_of(*i as usize)).fold(0, |all, side| all | side);
        Some(Tag::Compound(Compound::from([("Sides".to_string(), Tag::Byte(sides as i8)), ("Indices".to_string(), Tag::Compound(self.indices))])))
    }
}

/// The side of a chunk that a place (in Java's order) is on, as the game numbers them for the blocks whose neighbours are in another chunk.
pub(crate) fn side_of(i: usize) -> Option<u8> {
    Some(match (i % 16, i / 16 % 16) {
        (0, 0) => 128,
        (15, 0) => 2,
        (15, 15) => 8,
        (0, 15) => 32,
        (_, 0) => 1,
        (15, _) => 4,
        (_, 15) => 16,
        (0, _) => 64,
        _ => return None,
    })
}

/// What a chunk's `UpgradeData` is in a world whose sections start at y 0 (`lowest` is where its own start).
pub(crate) fn from_zero(todo: &Compound, lowest: i32) -> Option<Tag> {
    let Some(indices) = todo.get("Indices").and_then(Tag::as_compound) else { return Some(Tag::Compound(todo.clone())) };
    let left = indices.iter().filter_map(|(number, there)| {
        let y = number.parse::<i32>().ok()? + lowest;
        (0..16).contains(&y).then(|| (y.to_string(), there.clone()))
    });
    Open { indices: left.collect() }.into_tag()
}

/// Kelp and vines: the tip, the stem below it, and the way it grows (1 up, -1 down).
const PLANTS: [(&str, &str, i32); 4] = [
    ("minecraft:kelp", "minecraft:kelp_plant", 1),
    ("minecraft:twisting_vines", "minecraft:twisting_vines_plant", 1),
    ("minecraft:weeping_vines", "minecraft:weeping_vines_plant", -1),
    ("minecraft:cave_vines", "minecraft:cave_vines_plant", -1),
];

fn needs_settling(name: &str) -> bool {
    class(name) >= 2
        || PLANTS.iter().any(|(tip, _, _)| *tip == name)
        || name.ends_with("_door")
        || matches!(name, "minecraft:grass_block" | "minecraft:podzol" | "minecraft:mycelium")
}

/// Sets the states of a Java chunk made from the Bedrock column at `cx`, `cz` that Java works out
/// from the blocks around them (see the module).
pub(crate) fn settle(chunk: &mut Chunk, dimension: i32, cx: i32, cz: i32, around: &Around) {
    let m = mappings();
    let sections: HashMap<i32, usize> = chunk.sections.iter().enumerate().map(|(i, s)| (s.y as i32, i)).collect();
    let mut changes: Vec<(usize, usize, BlockState)> = Vec::new();
    {
        let state_at = |x: i32, y: i32, z: i32| -> Option<&BlockState> {
            let s = &chunk.sections[*sections.get(&y.div_euclid(16))?];
            let Some(JavaStorage::Palette(p)) = &s.blocks else { return None };
            let i = p.indices[mctk_java::block_index(x as usize, y.rem_euclid(16) as usize, z as usize)];
            p.palette.get(i as usize)
        };
        let name_at = |x: i32, y: i32, z: i32| state_at(x, y, z).map(|s| s.name.as_str());
        // The huge mushroom block next to a position, in this chunk or the next.
        let mushroom_at = |x: i32, y: i32, z: i32| -> u8 {
            if (0..16).contains(&x) && (0..16).contains(&z) {
                name_at(x, y, z).map_or(0, mushroom_class)
            } else {
                match around.at(dimension, cx * 16 + x, y, cz * 16 + z) {
                    c @ (RED | BROWN | STEM) => c,
                    _ => 0,
                }
            }
        };
        for (si, section) in chunk.sections.iter().enumerate() {
            let Some(JavaStorage::Palette(p)) = &section.blocks else { continue };
            let wanted: Vec<bool> = p.palette.iter().map(|s| needs_settling(&s.name)).collect();
            if !wanted.iter().any(|w| *w) {
                continue;
            }
            for (i, slot) in p.indices.iter().enumerate().take(4096) {
                if !wanted[*slot as usize] {
                    continue;
                }
                let state = &p.palette[*slot as usize];
                let (x, z) = ((i & 15) as i32, ((i >> 4) & 15) as i32);
                let y = section.y as i32 * 16 + (i >> 8) as i32;
                let mut full = m.complete_java(state);
                let name = state.name.as_str();
                let c = class(name);
                if (2..=LEAVES_FAR).contains(&c) {
                    match around.at(dimension, cx * 16 + x, y, cz * 16 + z) {
                        d @ 2..=LEAVES_FAR => {
                            full.properties.insert("distance".into(), (d - 1).to_string());
                        }
                        _ => continue,
                    }
                } else if matches!(c, RED | BROWN | STEM) {
                    for (face, (dx, dy, dz)) in [("east", (1, 0, 0)), ("west", (-1, 0, 0)), ("up", (0, 1, 0)), ("down", (0, -1, 0)), ("south", (0, 0, 1)), ("north", (0, 0, -1))] {
                        if mushroom_at(x + dx, y + dy, z + dz) == c {
                            full.properties.insert(face.into(), "false".into());
                        }
                    }
                } else if let Some((_, stem, up)) = PLANTS.iter().find(|(tip, _, _)| *tip == name) {
                    let next = name_at(x, y + up, z);
                    if next.is_some_and(|n| PLANTS.iter().any(|(t, s, _)| (n == *t || n == *s) && *t == name)) {
                        let mut plant = BlockState::new(*stem);
                        if let Some(b) = full.properties.get("berries") {
                            plant.properties.insert("berries".into(), b.clone());
                        }
                        full = m.complete_java(&plant);
                    }
                } else if name.ends_with("_door") {
                    // The upper half of a door knows its hinge, the lower one the rest. (In worlds of today both know all.)
                    let upper = full.properties.get("half").is_some_and(|h| h == "upper");
                    let other = state_at(x, if upper { y - 1 } else { y + 1 }, z).filter(|o| o.name == name).map(|o| m.complete_java(o));
                    let Some(other) = other.filter(|o| o.properties.get("half") != full.properties.get("half")) else { continue };
                    for key in if upper { &["facing", "open"][..] } else { &["hinge"] } {
                        if let Some(value) = other.properties.get(*key) {
                            full.properties.insert(key.to_string(), value.clone());
                        }
                    }
                } else {
                    let snow = name_at(x, y + 1, z).is_some_and(|n| matches!(n, "minecraft:snow" | "minecraft:snow_block" | "minecraft:powder_snow"));
                    full.properties.insert("snowy".into(), snow.to_string());
                }
                let settled = m.strip_java_defaults(&full);
                if settled != *state {
                    changes.push((si, i, settled));
                }
            }
        }
    }
    for (si, i, state) in changes {
        let Some(JavaStorage::Palette(p)) = &mut chunk.sections[si].blocks else { continue };
        let slot = match p.palette.iter().position(|s| *s == state) {
            Some(s) => s,
            None => {
                p.palette.push(state);
                p.palette.len() - 1
            }
        };
        p.indices[i] = slot as u16;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mctk_java::{PalettedContainer, Section};

    fn chunk_of(blocks: &[(usize, usize, usize, BlockState)]) -> Chunk {
        let mut c = PalettedContainer::filled(BlockState::air(), 4096);
        for (x, y, z, s) in blocks {
            c.palette.push(s.clone());
            let slot = c.palette.len() - 1;
            c.indices[mctk_java::block_index(*x, *y, *z)] = slot as u16;
        }
        Chunk::new_modern(0, 0, mctk_mapping::JAVA_DATA_VERSION, mctk_java::PaletteStyle::IdString, Default::default(), vec![Section::new(4, Some(JavaStorage::Palette(c)), None)])
    }

    fn at(chunk: &Chunk, x: usize, y: usize, z: usize) -> BlockState {
        let Some(JavaStorage::Palette(p)) = &chunk.sections[0].blocks else { unreachable!() };
        mappings().complete_java(&p.palette[p.indices[mctk_java::block_index(x, y, z)] as usize])
    }

    #[test]
    fn leaves_get_their_distance_from_the_nearest_log_across_chunks() {
        // A log at the east edge of chunk 0 and leaves running east into chunk 1.
        let log = BlockState::new("minecraft:oak_log");
        let leaves = BlockState::new("minecraft:oak_leaves");
        let mut west = chunk_of(&[(15, 0, 0, log)]);
        let row: Vec<_> = (0..9).map(|x| (x, 0, 0, leaves.clone())).collect();
        let mut east = chunk_of(&row);
        let mut around = Around::default();
        for (cx, chunk) in [(0, &west), (1, &east)] {
            let Some(JavaStorage::Palette(p)) = &chunk.sections[0].blocks else { unreachable!() };
            let classes: Vec<u8> = p.palette.iter().map(|s| class(&s.name)).collect();
            around.insert(0, cx, 4, 0, Around::section(&classes, |i| p.indices[i] as usize).unwrap());
        }
        around.spread();
        settle(&mut west, 0, 0, 0, &around);
        settle(&mut east, 0, 1, 0, &around);
        let distances: Vec<String> = (0..9).map(|x| at(&east, x, 0, 0).properties["distance"].clone()).collect();
        assert_eq!(distances, ["1", "2", "3", "4", "5", "6", "7", "7", "7"]);
    }

    #[test]
    fn kelp_below_kelp_is_its_stem_and_grass_under_snow_is_snowy() {
        let kelp = BlockState::new("minecraft:kelp").with("age", "3");
        let mut c = chunk_of(&[
            (0, 0, 0, kelp.clone()),
            (0, 1, 0, kelp.clone()),
            (1, 0, 0, BlockState::new("minecraft:grass_block")),
            (1, 1, 0, BlockState::new("minecraft:snow")),
        ]);
        settle(&mut c, 0, 0, 0, &Around::default());
        assert_eq!(at(&c, 0, 0, 0).name, "minecraft:kelp_plant");
        assert_eq!(at(&c, 0, 1, 0).properties["age"], "3");
        assert_eq!(at(&c, 1, 0, 0).properties["snowy"], "true");
    }

    /// The game is told which blocks it has to join, and at which sides of the chunk.
    #[test]
    fn blocks_that_do_not_say_how_they_are_joined_are_left_to_the_game() {
        let entry = |name: &str, states: &[&str]| {
            let states = states.iter().map(|s| (s.to_string(), Tag::Byte(0))).collect();
            NamedTag { name: String::new(), tag: Tag::Compound(Compound::from([("name".to_string(), Tag::String(name.into())), ("states".to_string(), Tag::Compound(states))])) }
        };
        let joints = ["minecraft:connection_east", "minecraft:connection_north", "minecraft:connection_south", "minecraft:connection_west"];
        let palette = [
            ("minecraft:air", entry("minecraft:air", &[])), ("minecraft:oak_fence", entry("minecraft:oak_fence", &[])), ("minecraft:oak_fence", entry("minecraft:oak_fence", &joints)),
            ("minecraft:cobblestone_wall", entry("minecraft:cobblestone_wall", &["wall_post_bit", "wall_connection_type_east"])), ("minecraft:redstone_wire", entry("minecraft:redstone_wire", &["redstone_signal"])),
            ("minecraft:note_block", entry("minecraft:noteblock", &[])),
        ];
        let java: Vec<BlockState> = palette.iter().map(|(java, _)| BlockState::new(*java)).collect();
        let mut indices = vec![0u16; 4096];
        for (x, y, z, block) in [(3, 0, 4, 1), (4, 0, 4, 2), (5, 0, 4, 3), (15, 2, 7, 4), (0, 15, 0, 5)] {
            indices[mctk_bedrock::block_index(x, y, z)] = block;
        }
        let blocks = mctk_bedrock::BlockStorage::new(palette.into_iter().map(|(_, entry)| entry).collect(), indices);
        let mut open = Open::default();
        open.section(0, &mctk_bedrock::BlockStorage::filled(entry("minecraft:air", &[])), &java);
        open.section(8, &blocks, &java);
        let todo = open.into_tag().unwrap();
        let there = Tag::IntArray(vec![4 << 4 | 3, 2 << 8 | 7 << 4 | 15, 15 << 8]);
        assert_eq!(todo.get("Indices"), Some(&Tag::Compound(Compound::from([("8".to_string(), there.clone())]))));
        assert_eq!(todo.get("Sides"), Some(&Tag::Byte((4 | 128u8) as i8)));
        // Before 1.18 sections counted from y 0. What is below is not there.
        let old = from_zero(todo.as_compound().unwrap(), -4).unwrap();
        assert_eq!(old.get("Indices"), Some(&Tag::Compound(Compound::from([("4".to_string(), there)]))));
        assert_eq!(old.get("Sides"), todo.get("Sides"));
        assert!(from_zero(todo.as_compound().unwrap(), -9).is_none());
        // (A chunk from before 1.13 says only its sides.)
        let sides = Tag::Compound(Compound::from([("Sides".to_string(), Tag::Byte(5))]));
        assert_eq!(from_zero(sides.as_compound().unwrap(), 0), Some(sides));
        assert!(Open::default().into_tag().is_none());
    }

    /// Up to 1.12 each half of a door said only its part.
    #[test]
    fn the_halves_of_a_door_tell_each_other_what_they_know() {
        let door = |half: &str, facing: &str, hinge: &str, open: &str| BlockState::new("minecraft:oak_door").with("half", half).with("facing", facing).with("hinge", hinge).with("open", open);
        let mut c = chunk_of(&[(0, 0, 0, door("lower", "south", "left", "true")), (0, 1, 0, door("upper", "east", "right", "false")), (3, 0, 0, door("lower", "west", "right", "false"))]);
        settle(&mut c, 0, 0, 0, &Around::default());
        for (y, half) in [(0, "lower"), (1, "upper")] {
            let p = at(&c, 0, y, 0).properties;
            assert_eq!([&p["half"], &p["facing"], &p["hinge"], &p["open"]], [half, "south", "right", "true"]);
        }
        // Half a door stays as it is.
        assert_eq!(at(&c, 3, 0, 0).properties["hinge"], "right");
    }

    #[test]
    fn mushroom_faces_against_the_same_block_are_pores() {
        let cap = BlockState::new("minecraft:brown_mushroom_block");
        let mut c = chunk_of(&[(0, 0, 0, cap.clone()), (1, 0, 0, cap)]);
        settle(&mut c, 0, 0, 0, &Around::default());
        assert_eq!(at(&c, 0, 0, 0).properties["east"], "false");
        assert_eq!(at(&c, 0, 0, 0).properties["west"], "true");
        assert_eq!(at(&c, 1, 0, 0).properties["west"], "false");
    }
}
