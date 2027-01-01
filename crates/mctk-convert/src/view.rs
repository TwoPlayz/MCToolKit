//! The conversions a viewer needs to show a Bedrock or console world as Java would, one chunk
//! at a time and without writing anything: the same code the world converters use, with
//! their reports thrown away.

use mctk_console::ConsoleChunk;
use mctk_java::BlockState;
use mctk_nbt::{Compound, NamedTag, Tag};

use crate::java_bedrock::EditionReport;

/// A console chunk as a current Java chunk (block states worked out from their neighbours,
/// block entities and entities upgraded), with its entities. `dimension` is the console
/// dimension number (0, -1 the Nether, 1 the End).
pub fn console_chunk(chunk: &ConsoleChunk, dimension: i32) -> Option<(NamedTag, Vec<Tag>)> {
    let reg = mctk_mapping::newest_java()?;
    let dv = reg.data_version?;
    let mut notes = crate::java_items::Notes::default();
    let c = crate::legacy_up::chunk_with(chunk, dimension, dv, reg, &mut notes, true).ok()?;
    Some((c.chunk, c.entities))
}

/// The name a console block without a Java one goes by, before its number.
const NAMELESS: &str = "console:block_";

/// A block the newest console games hold under an id above 255 (its value as the chunk has it, see
/// [`ConsoleChunk::extended`]), as a Java state. One that no Java block is known for goes by its number: it is a block, not
/// air, and [`console_extended_value`] makes the same value of it again.
pub fn console_extended_state(value: u16) -> BlockState {
    mctk_mapping::newest_java().and_then(|reg| crate::console_out::state_from_extended(value, reg)).unwrap_or_else(|| {
        let state = BlockState::new(format!("{NAMELESS}{}", (value & !mctk_console::V12_IN_WATER) >> 4)).with("data", (value & 15).to_string());
        if value & mctk_console::V12_IN_WATER != 0 { state.with("waterlogged", "true") } else { state }
    })
}

/// Whether a state is one [`console_extended_state`] had no Java block for.
pub fn is_nameless(state: &BlockState) -> bool {
    state.name.starts_with(NAMELESS)
}

/// The value the newest console games hold a Java block under when its id there is above 255 (`None` for the blocks with a
/// one-byte id, and those the games lack).
pub fn console_extended_value(state: &BlockState) -> Option<u16> {
    let Some(id) = state.name.strip_prefix(NAMELESS) else { return crate::console_out::extended_value(state) };
    let number = |v: &str, top: u16| v.parse::<u16>().ok().filter(|n| *n <= top);
    let value = (number(id, 0x7ff)? << 4) | number(state.properties.get("data")?, 15)?;
    let wet = state.properties.get("waterlogged").is_some_and(|w| w == "true");
    Some(if wet { value | mctk_console::V12_IN_WATER } else { value })
}

/// Whether only the newest console games have a block. (Bark all round is a block of its own there and a log's data in every other
/// world, so that is in none of them out of place.)
pub fn console_newest_only(state: &BlockState) -> bool {
    console_extended_value(state).is_some() && mctk_mapping::legacy::legacy().numeric_state(state).is_none_or(|(id, _)| id > 255)
}

/// What a Bedrock block entity is in Java: its data (`None` for kinds Java keeps in the block,
/// such as beds and flower pots) and the change it makes to its block (`block` is the Java
/// block it sits in): a bed's colour, a chest's half, a skull's kind, a pot's plant.
pub struct BlockEntity {
    pub nbt: Option<Compound>,
    pub rename: Option<String>,
    pub props: Vec<(&'static str, Option<String>)>,
}

impl BlockEntity {
    /// The block it sits in, changed as the block entity says.
    pub fn apply(&self, state: &mut BlockState) {
        if let Some(n) = &self.rename {
            state.name = n.clone();
        }
        for (k, v) in &self.props {
            match v {
                Some(v) => {
                    state.properties.insert((*k).to_string(), v.clone());
                }
                None => {
                    state.properties.shift_remove(*k);
                }
            }
        }
    }
}

/// A Bedrock block entity in Java form (`None` for kinds Java does not have).
pub fn bedrock_block_entity(be: &Compound, block: Option<&BlockState>) -> Option<BlockEntity> {
    let mut report = EditionReport::default();
    let j = crate::block_entity::bedrock_to_java(be, (0, 0), block, &mut report)?;
    Some(BlockEntity { nbt: j.nbt, rename: j.edit.name, props: j.edit.props })
}

/// A Bedrock actor (mob, item, painting, boat...) as a Java entity.
pub fn bedrock_actor(actor: &Compound) -> Option<Compound> {
    let mut report = EditionReport::default();
    crate::entity::actor_to_java(actor, (0, 0), &mut report)
}

/// Whether a Bedrock block is an item frame (Java's frames are entities, not blocks).
pub fn is_frame_block(name: &str) -> bool {
    crate::frames::is_frame_block(name)
}

/// The Java item frame entity for a Bedrock frame block at `tile` (world block position),
/// with the block entity holding its item when there is one.
pub fn bedrock_frame(name: &str, states: &Compound, tile: (i32, i32, i32), held: Option<&Compound>) -> Compound {
    let mut notes = crate::item_codec::Notes::default();
    let frame = crate::frames::Frame::from_bedrock(name, states, tile, held, &mut notes);
    frame.to_java([0x4D43_544Bu32 as i32, tile.0, tile.1, tile.2])
}

/// The current Java id (`minecraft:ender_chest`) of a block entity of any edition, from its saved
/// data: Java's own, old Java's and the console editions' (`Chest`, `Trap`, `RecordPlayer`) or
/// Bedrock's (`EnderChest`, `Music`).
pub fn java_block_entity_id(be: &Compound) -> Option<String> {
    let id = be.get("id").and_then(Tag::as_str)?;
    if id.contains(':') {
        return Some(id.to_string());
    }
    // `Cauldron` was the brewing stand before 1.11 (it brews); in Bedrock it is the cauldron.
    if id == "Cauldron" {
        return Some(if be.contains_key("BrewTime") { "minecraft:brewing_stand" } else { "minecraft:cauldron" }.into());
    }
    if let Some(old) = crate::legacy_up::block_entity_name(id) {
        return Some(old);
    }
    let bedrock = match id {
        "EnchantTable" => "enchanting_table",
        "Music" => "note_block",
        "PistonArm" => "piston",
        "MovingBlock" => "moving_piston",
        "NetherReactor" => "nether_reactor_core",
        other => return Some(format!("minecraft:{}", snake(other))),
    };
    Some(format!("minecraft:{bedrock}"))
}

/// The current Java id (`minecraft:zombified_piglin`) of an entity of any edition, from its saved
/// data: Java's own `id`, old Java's and the console editions' (`Pig`, `EntityHorse`), or
/// Bedrock's `identifier` (`minecraft:zombie_pigman`).
pub fn java_entity_id(e: &Compound) -> Option<String> {
    // (Up to 1.8 Bedrock's mobs were numbers. The first console games have theirs as a short.)
    let numbered = || mctk_mapping::old_bedrock::mob(e.get("id").filter(|id| matches!(id, Tag::Int(_)))?.as_i64()?);
    if let Some(b) = e.get("identifier").and_then(Tag::as_str).map(str::to_string).or_else(numbered) {
        return crate::entity::java_entity_id_of(&b).or(Some(b));
    }
    let id = e.get("id").and_then(Tag::as_str)?;
    if id.contains(':') {
        // the current console games use 1.12's names (`minecraft:zombie_pigman`)
        return Some(crate::legacy_up::entity_id(id).unwrap_or_else(|| id.to_string()));
    }
    crate::legacy_up::entity_id(id)
        .or_else(|| mctk_mapping::legacy::legacy().entity(id).map(str::to_string))
        .or_else(|| Some(format!("minecraft:{}", snake(id))))
}

/// `EnderChest` as `ender_chest`.
fn snake(camel: &str) -> String {
    let mut out = String::new();
    for (i, c) in camel.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

pub use crate::legacy::{numbered_subchunk, numbered_terrain};

#[cfg(test)]
mod tests {
    use super::*;

    /// Every value the games can hold, in water and out of it: read as a Java state, it is a block, and goes back as the same
    /// value (a block that is moved is the one it was). All that goes is water around a block that Java's cannot stand in, and what
    /// `plain_value` says that Java has no word for.
    #[test]
    fn a_console_block_above_255_goes_back_as_it_was() {
        const WET: u16 = mctk_console::V12_IN_WATER;
        let (mut other, mut plainer) = (Vec::new(), std::collections::BTreeSet::new());
        for value in 0x1000..0x8000u16 {
            for value in [value, value | WET] {
                let state = console_extended_state(value);
                assert!(!state.is_air(), "{value:#x}");
                let back = console_extended_value(&state);
                let never_wet = !mctk_mapping::mappings().complete_java(&state).properties.contains_key("waterlogged");
                let is = |v: u16| back == Some(v) || never_wet && back == Some(v & !WET);
                // (The dead corals that stand, as they were written until 2.0.0, are the fans they should have been.)
                let dead = matches!(value & !WET, 0x1078..=0x107C).then(|| value & WET | 0x1090 | (value & 7));
                if is(value) {
                    continue;
                }
                if is(crate::console_out::plain_value(value)) || dead.is_some_and(is) {
                    plainer.insert((value & !WET) >> 4);
                } else {
                    other.push(format!("{value:#x} {state:?} {back:x?}"));
                }
            }
        }
        assert!(other.is_empty(), "{} of them: {:#?}", other.len(), &other[..other.len().min(40)]);
        assert_eq!(plainer.into_iter().collect::<Vec<_>>(), [257, 258, 263, 264, 265, 270, 271, 272]);
        assert_eq!(console_extended_state(0x1110).name, "minecraft:blue_ice");
        assert_eq!(console_extended_value(&BlockState::new("minecraft:stone")), None);
    }
}
