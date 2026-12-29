//! The Depth Fixer: what happens to a 1.18+ overworld, which reaches down to y -64, when it is
//! written for a version whose world starts at y 0 and is 256 blocks tall.

use mctk_anvil::{ChunkPos, Region};
use mctk_java::{BlockState, BlockStorage, Chunk, Dimension, PalettedContainer, Section, block_index};
use mctk_nbt::{Compound, Tag};

use crate::{ConvertOptions, Error, Progress};

/// How the part of the world below y 0 is dealt with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DepthMode {
    /// Cut everything below y 0 and make y 0 a layer of bedrock.
    #[default]
    ClipBedrock,
    /// Cut everything below y 0.
    Clip,
    /// Move the whole world up by 64 blocks, so the deep layers survive; what then rises above
    /// y 255 is cut.
    Raise,
}

/// How far `Raise` moves the world.
pub const RAISE: i32 = 64;

/// Whether the chunk has blocks below y 0 (only the deep overworld does). A section that is there for its light alone does not count: the Nether and
/// the End have one too.
pub fn applies(chunk: &Chunk) -> bool {
    chunk.sections.iter().any(|s| s.y < 0 && s.blocks.is_some())
}

/// What is done with the chunks of a dimension. `Raise` moves one that has blocks below y 0 anywhere, and then all of it: a world of 1.18 and later may
/// still have chunks of 1.14 to 1.17, which have none, and what was built on both sides of their edge has to stay whole. Only those count that are
/// written (`inside` says which places are): for one that is left out nothing needs to go up, and what is high up would be cut for nothing.
pub fn of_dimension(dim: &Dimension, options: &ConvertOptions, progress: &Progress, inside: impl Fn(ChunkPos) -> bool) -> Result<DepthMode, Error> {
    let mode = options.depth;
    if mode != DepthMode::Raise {
        return Ok(mode);
    }
    for at in dim.regions()? {
        let region = Region::open(dim.region_dir().join(at.file_name()))?;
        let chunks: Vec<(usize, usize)> = region.chunks().filter(|&(x, z)| inside(at.chunk(x, z))).collect();
        let deep = mctk_par::map(&chunks, &|| crate::pipeline::stopped(progress), |&(x, z)| -> Result<bool, Error> {
            let Some(root) = region.read_chunk(x, z).ok().flatten() else { return Ok(false) };
            let written = !options.skip_partial_chunks || crate::java_bedrock::is_finished(&root);
            Ok(written && Chunk::from_nbt(root).is_ok_and(|c| applies(&c)))
        })?;
        if deep.contains(&true) {
            return Ok(mode);
        }
    }
    Ok(DepthMode::Clip)
}

/// Applies `mode` (that of its dimension) to the chunk's sections; returns how many blocks it moved up.
pub fn fix(chunk: &mut Chunk, mode: DepthMode) -> i32 {
    match mode {
        DepthMode::Clip => 0,
        DepthMode::ClipBedrock => {
            if applies(chunk) {
                bedrock_floor(chunk);
            }
            0
        }
        DepthMode::Raise => {
            for s in &mut chunk.sections {
                s.y += (RAISE / 16) as i8;
            }
            RAISE
        }
    }
}

fn bedrock_floor(chunk: &mut Chunk) {
    let bedrock = BlockState::new("minecraft:bedrock");
    if !chunk.sections.iter().any(|s| s.y == 0) {
        chunk.sections.push(Section::new(0, Some(BlockStorage::Palette(PalettedContainer::filled(BlockState::air(), 4096))), None));
    }
    let Some(section) = chunk.sections.iter_mut().find(|s| s.y == 0) else { return };
    let Some(BlockStorage::Palette(p)) = &mut section.blocks else { return };
    let id = match p.palette.iter().position(|b| *b == bedrock) {
        Some(i) => i,
        None => {
            p.palette.push(bedrock);
            p.palette.len() - 1
        }
    };
    for z in 0..16 {
        for x in 0..16 {
            p.indices[block_index(x, 0, z)] = id as u16;
        }
    }
}

/// Moves a list of entities (or tile entities) up by `by` blocks.
pub fn raise_entities(list: &mut [Tag], by: i32) {
    for t in list {
        if let Some(c) = t.as_compound_mut() {
            raise(c, by);
        }
    }
}

/// Moves one entity or tile entity up by `by` blocks.
pub fn raise(c: &mut Compound, by: i32) {
    shift(c, [0, by, 0]);
}

/// Moves one entity or tile entity by `by` blocks (x, y, z), with who rides it and the block it hangs on or is tied to.
pub fn shift(c: &mut Compound, by: [i32; 3]) {
    if let Some(Tag::List(riders)) = c.get_mut("Passengers") {
        for rider in riders.iter_mut().filter_map(Tag::as_compound_mut) {
            shift(rider, by);
        }
    }
    // (In 1.8 a rider holds its mount.)
    if let Some(Tag::Compound(mount)) = c.get_mut("Riding") {
        shift(mount, by);
    }
    if let Some(Tag::List(pos)) = c.get_mut("Pos") {
        for (at, by) in pos.iter_mut().zip(by) {
            if let Tag::Double(v) = at {
                *v += f64::from(by);
            }
        }
    }
    for key in ["block_pos", "leash"] {
        if let Some(Tag::IntArray(at)) = c.get_mut(key) {
            if at.len() == 3 {
                at.iter_mut().zip(by).for_each(|(at, by)| *at += by);
            }
        }
    }
    let add = |c: &mut Compound, key: &str, by: i32| {
        if let Some(Tag::Int(v)) = c.get_mut(key) {
            *v += by;
        }
    };
    if let Some(Tag::Compound(fence)) = c.get_mut("Leash") {
        ["X", "Y", "Z"].iter().zip(by).for_each(|(key, by)| add(fence, key, by));
    }
    for (keys, by) in [["x", "TileX", "tileX"], ["y", "TileY", "tileY"], ["z", "TileZ", "tileZ"]].iter().zip(by) {
        keys.iter().for_each(|key| add(c, key, by));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mctk_java::PaletteStyle;

    fn deep_chunk() -> Chunk {
        let stone = || Some(BlockStorage::Palette(PalettedContainer::filled(BlockState::new("minecraft:stone"), 4096)));
        Chunk::new_modern(
            0,
            0,
            1,
            PaletteStyle::IdString,
            Compound::new(),
            vec![Section::new(-1, stone(), None), Section::new(0, stone(), None), Section::new(1, stone(), None)],
        )
    }

    #[test]
    fn raise_moves_every_section_up_four() {
        let mut c = deep_chunk();
        assert!(applies(&c));
        assert_eq!(fix(&mut c, DepthMode::Raise), 64);
        let ys: Vec<i8> = c.sections.iter().map(|s| s.y).collect();
        assert_eq!(ys, vec![3, 4, 5]);
    }

    #[test]
    fn a_dimension_is_raised_whole_or_not_at_all() {
        let dir = std::env::temp_dir().join(format!("mctk-depth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dim = Dimension { id: "minecraft:overworld".into(), root: dir.clone() };
        std::fs::create_dir_all(dim.region_dir()).unwrap();
        // (One below y 0 has light alone, as those of 1.14 to 1.17 have.)
        let mut lit = deep_chunk();
        lit.sections[0] = Section::new(-1, None, None);
        let write = |x: i32, chunk: &Chunk, status: &str| {
            let mut root = chunk.to_nbt();
            root.tag.as_compound_mut().unwrap().insert("Status".into(), Tag::String(status.into()));
            let mut region = mctk_anvil::RegionBuilder::new();
            region.set(3, 0, Some(mctk_anvil::RawChunk::encode(&root, mctk_anvil::ChunkCompression::Zlib, 0).unwrap()));
            region.write(dim.region_dir(), mctk_anvil::RegionPos { x, z: 0 }).unwrap();
        };
        let options = |depth| ConvertOptions { depth, ..Default::default() };
        let mode = |depth| of_dimension(&dim, &options(depth), &Progress::default(), |_| true).unwrap();
        write(0, &lit, "minecraft:full");
        assert_eq!([DepthMode::Raise, DepthMode::Clip, DepthMode::ClipBedrock].map(mode), [DepthMode::Clip, DepthMode::Clip, DepthMode::ClipBedrock]);
        // (One that is not finished is left out, and says nothing unless it is kept.)
        write(1, &deep_chunk(), "minecraft:noise");
        assert_eq!(mode(DepthMode::Raise), DepthMode::Clip);
        let all = ConvertOptions { skip_partial_chunks: false, ..options(DepthMode::Raise) };
        assert_eq!(of_dimension(&dim, &all, &Progress::default(), |_| true).unwrap(), DepthMode::Raise);
        write(1, &deep_chunk(), "minecraft:full");
        assert_eq!(mode(DepthMode::Raise), DepthMode::Raise);
        // (And one that lies outside the world that is written.)
        assert_eq!([35, 36].map(|end| of_dimension(&dim, &options(DepthMode::Raise), &Progress::default(), |at| at.x < end).unwrap()), [DepthMode::Clip, DepthMode::Raise]);
        std::fs::remove_dir_all(&dir).unwrap();
        // The one with light alone goes up with the others, and gets no floor.
        let mut up = Chunk::from_nbt(lit.to_nbt()).unwrap();
        assert_eq!((fix(&mut up, DepthMode::Raise), up.sections.iter().map(|s| s.y).collect::<Vec<_>>()), (64, vec![3, 4, 5]));
        fix(&mut lit, DepthMode::ClipBedrock);
        assert_eq!(lit.block(3, 0, 5).map(|b| b.name.as_str()), Some("minecraft:stone"));
    }

    #[test]
    fn bedrock_floor_fills_the_bottom_layer_of_section_zero() {
        let mut c = deep_chunk();
        fix(&mut c, DepthMode::ClipBedrock);
        assert_eq!(c.block(3, 0, 5).map(|b| b.name.as_str()), Some("minecraft:bedrock"));
        assert_eq!(c.block(3, 1, 5).map(|b| b.name.as_str()), Some("minecraft:stone"));
    }

    #[test]
    fn entities_move_with_the_world() {
        let mut e = Compound::from([("Pos".to_string(), Tag::List(mctk_nbt::List::from_tags(mctk_nbt::TagType::Double, vec![Tag::Double(1.0), Tag::Double(70.0), Tag::Double(2.0)]).unwrap()))]);
        raise(&mut e, 64);
        let y = e.get("Pos").and_then(Tag::as_list).and_then(|l| l.iter().nth(1).and_then(Tag::as_f64));
        assert_eq!(y, Some(134.0));
        let mut rider = Compound::from([("Riding".to_string(), Tag::Compound(e))]);
        raise(&mut rider, 64);
        let y = rider.get("Riding").and_then(|m| m.get("Pos")).and_then(Tag::as_list).and_then(|l| l.get(1)?.as_f64());
        assert_eq!(y, Some(198.0));
    }

    /// Sideways too, when the world gets another center.
    #[test]
    fn who_rides_goes_along() {
        let mob = |x: f64, z: f64, more: Vec<(&str, Tag)>| {
            let pos = [x, 70.0, z].map(Tag::Double).to_vec();
            let mut c = Compound::from([("Pos".to_string(), Tag::List(mctk_nbt::List::from_tags(mctk_nbt::TagType::Double, pos).unwrap()))]);
            c.extend(more.into_iter().map(|(k, v)| (k.to_string(), v)));
            c
        };
        let world = |x: i32, z: i32| {
            let fence = Compound::from([("X".to_string(), Tag::Int(x + 3)), ("Y".to_string(), Tag::Int(64)), ("Z".to_string(), Tag::Int(z + 4))]);
            let rider = mob(f64::from(x) + 0.5, f64::from(z) - 0.5, vec![("Leash", Tag::Compound(fence))]);
            let riders = Tag::List(mctk_nbt::List::from_tags(mctk_nbt::TagType::Compound, vec![Tag::Compound(rider)]).unwrap());
            mob(f64::from(x), f64::from(z), vec![("Passengers", riders), ("TileX", Tag::Int(x)), ("TileY", Tag::Int(70)), ("TileZ", Tag::Int(z)), ("block_pos", Tag::IntArray(vec![x, 70, z]))])
        };
        let mut c = world(165, -20);
        shift(&mut c, [-160, 0, 32]);
        assert_eq!(c, world(5, 12));
    }
}
