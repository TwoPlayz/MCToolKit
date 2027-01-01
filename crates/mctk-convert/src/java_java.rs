//! Java -> Java conversion between versions.
//!
//! Every block state goes through the replacement engine ([`mctk_replace`]) against the
//! target version's registry, then is written in the target's palette style with the
//! properties that style needs (full states for 1.18 – 1.21, defaults omitted for 26.x).
//! Lighting is not converted: light data is dropped and the chunk marked unlit, so the game
//! computes it itself, which avoids the stale-light seams converted worlds are known for.
//!
//! Sources and targets both run from 1.8 to 26.x. A source older than 1.18 is first brought to the\n//! 1.18 layout and the modern form (upgrade_old_chunk, with the tables in legacy); worlds of\n//! 1.20.5 to 1.21.4 are read through the modern form (see Form::source). A target of 1.13 to 1.17\n//! is written in the old chunk layout (java_old), one of 1.8 to 1.12 with numeric ids\n//! (java_numeric), and one in the ranges 1.20.5 to 1.21.4 and 1.21.5 to 1.21.11 in the layout below\n//! it, which the game upgrades when the world is opened (see [JavaTarget]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use indexmap::IndexMap;
use mctk_anvil::{ChunkCompression, RawChunk, Region, RegionBuilder};
use mctk_java::{BlockState, BlockStorage, Chunk, ChunkEra, JavaWorld, PaletteStyle, PalettedContainer};
use mctk_nbt::{Compound, Flavor, List, NamedTag, Tag, TagType};
use mctk_registry::{BlockCheck, Registry, Renames};
use mctk_replace::{Action, ReplacementMap, Source};

use crate::Error;
use crate::java_entities::{FIRST_UUID_INTS, Form, before_1_16, block_entity_convert, entity_convert};
use crate::java_items::Notes;
use crate::java_level::LevelData;
use crate::options::{ConvertOptions, Progress};
use crate::pipeline::{ChunkStages, Flow, run_pipeline};

/// The first `DataVersion` that says a block by `id` and `properties`, or by its name alone (a snapshot of 26.3). Before, it is `Name` and
/// `Properties`, and a bare name is not read: the block would be air.
const FIRST_BLOCK_IDS: i32 = 5006;

/// The first `DataVersion` (a snapshot of 26.3) in which a sign does what it says when it is clicked only if it also says that it may. The game says
/// so for every sign of before.
const FIRST_SIGNS_THAT_ASK: i32 = 5002;

/// The `DataVersion` of 26.1, the first with a folder for every dimension and the level's settings in files of their own.
const FIRST_NEW_FOLDERS: i32 = 4786;

/// How a chunk of a version (its `DataVersion`) writes its blocks.
fn style_of(stamp: i32) -> PaletteStyle {
    if stamp >= FIRST_BLOCK_IDS { PaletteStyle::IdString } else { PaletteStyle::NameProperties }
}

/// The version a world is converted to.
///
/// The world is written in the newest layout this converter can write that the target version
/// still reads, stamped with that layout's `DataVersion`: the game upgrades older data itself when
/// it opens the world, so a target between two layouts (1.20.5 to 1.21.4, 1.21.6 and later in the
/// 1.21 line) is written as the layout below it. `registry` is always the target's own, so
/// every block, biome and entity is checked against the real version.
#[derive(Debug, Clone)]
pub struct JavaTarget {
    pub registry: Registry,
    pub renames: Renames,
    pub palette_style: PaletteStyle,
    /// The NBT conventions the data is written in.
    pub form: Form,
    /// The `DataVersion` and version name written into the world.
    pub stamp: (i32, String),
}

impl JavaTarget {
    fn stamped(registry: Registry, palette_style: PaletteStyle, form: Form, stamp: (i32, &str)) -> Self {
        JavaTarget {
            registry,
            renames: Renames::java_blocks(),
            palette_style,
            form,
            stamp: (stamp.0, stamp.1.to_string()),
        }
    }

    /// 1.18 – 1.20.4 storage: `{Name, Properties}` palettes holding full states.
    pub fn classic(registry: Registry) -> Self {
        let stamp = (registry.data_version.unwrap_or(3465), registry.version.clone());
        JavaTarget {
            renames: Renames::java_blocks(),
            palette_style: PaletteStyle::NameProperties,
            form: Form::Classic,
            stamp,
            registry,
        }
    }

    /// The right layout for the registry's version (see the type's documentation).
    pub fn for_version(registry: Registry) -> Result<Self, Error> {
        let dv = registry
            .data_version
            .ok_or_else(|| Error::Invalid(format!("registry {} has no data version", registry.version)))?;
        Ok(match dv {
            ..3837 => Self::classic(registry),
            // 1.20.5 - 1.21.4 read 1.20.4 data and upgrade it.
            3837..4325 => Self::stamped(with_one_boat(registry), PaletteStyle::NameProperties, Form::Classic, (3700, "1.20.4")),
            // 1.21.5 up to the 26 line: component items and NBT text in the folder layout of 1.20.
            4325..FIRST_NEW_FOLDERS => Self::stamped(registry, PaletteStyle::NameProperties, Form::Modern, (4325, "1.21.5")),
            _ => JavaTarget { palette_style: style_of(dv), ..Self::modern(registry) },
        })
    }

    /// 26.x storage: dimensions under `dimensions/<namespace>/<name>/`, level settings split over `data/minecraft/*.dat`, and since 26.3
    /// id-string palettes without default properties.
    pub fn modern(registry: Registry) -> Self {
        let stamp = (registry.data_version.unwrap_or(5023), registry.version.clone());
        JavaTarget {
            renames: Renames::java_blocks(),
            palette_style: PaletteStyle::IdString,
            form: Form::Modern,
            stamp,
            registry,
        }
    }

    /// Whether the world is written in the 26.x folder layout.
    fn is_modern(&self) -> bool {
        self.stamp.0 >= FIRST_NEW_FOLDERS
    }

    fn data_version(&self) -> Result<i32, Error> {
        Ok(self.stamp.0)
    }
}

/// Data of 1.20.4 knows a boat and a chest boat, with their wood beside it. (From 1.21.2 each wood has its own, and the game makes them out of
/// these.)
fn with_one_boat(mut registry: Registry) -> Registry {
    registry.entities.retain(|e| crate::java_entities::boat_of(e).is_none() && !matches!(e.as_str(), "minecraft:boat" | "minecraft:chest_boat"));
    registry.entities.extend(["minecraft:boat".to_string(), "minecraft:chest_boat".to_string()]);
    registry
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacedBlock {
    pub to: String,
    pub blocks: u64,
}

/// What a conversion changed or could not carry over.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct JavaReport {
    pub chunks: u64,
    /// Chunks in a layout older than 1.18, left out.
    pub unsupported_chunks: u64,
    /// Source block state -> what it became, with the number of blocks.
    pub replaced: IndexMap<String, ReplacedBlock>,
    /// Source biome -> number of 4x4x4 cells moved to the fallback biome.
    pub biomes_replaced: IndexMap<String, u64>,
    /// Block entities, entities and item data that could not be carried over, with counts.
    pub notes: Notes,
    /// Entities and block entities that were converted.
    pub entities_converted: u64,
    pub block_entities_converted: u64,
    /// Players whose data, advancements and statistics were carried over.
    pub players: u64,
    /// Saved-data files (scoreboard, maps, ...) copied unchanged between worlds of one layout.
    pub saved_data_files: u64,
}

impl JavaReport {
    fn merge(&mut self, other: JavaReport) {
        self.chunks += other.chunks;
        self.unsupported_chunks += other.unsupported_chunks;
        for (k, v) in other.replaced {
            self.replaced
                .entry(k)
                .and_modify(|r| r.blocks += v.blocks)
                .or_insert(v);
        }
        for (k, v) in other.biomes_replaced {
            *self.biomes_replaced.entry(k).or_insert(0) += v;
        }
        self.notes.merge(other.notes);
        self.entities_converted += other.entities_converted;
        self.block_entities_converted += other.block_entities_converted;
    }
}

const FALLBACK_BIOME: &str = "minecraft:plains";

/// The biome to use where the target version has no `name`: the same biome with leading words
/// dropped (`dappled_forest` becomes `forest`, `old_growth_pine_taiga` becomes `taiga`), else plains.
fn fallback_biome(name: &str, known: &[String]) -> String {
    let bare = name.strip_prefix("minecraft:").unwrap_or(name);
    let words: Vec<&str> = bare.split('_').collect();
    for skip in 1..words.len() {
        let candidate = format!("minecraft:{}", words[skip..].join("_"));
        if known.contains(&candidate) {
            return candidate;
        }
    }
    FALLBACK_BIOME.to_string()
}
/// Per-section lighting; the game recomputes it for a chunk marked unlit.
const LIGHT_KEYS: [&str; 2] = ["SkyLight", "BlockLight"];

struct Ctx<'a> {
    target: &'a JavaTarget,
    map: &'a ReplacementMap,
    data_version: i32,
    to_form: Form,
    /// Whether tile entities and mobs are converted (the Converter's options).
    tiles: bool,
    mobs: bool,
    ticks: bool,
    depth: crate::depth::DepthMode,
    /// Chunks with an older DataVersion are left out (0 keeps all).
    min_dv: i32,
}

impl Ctx<'_> {
    /// The version a chunk is written as. What was only filtered (the same conventions, an older version) keeps its own, so that the game brings it
    /// up to date when it opens the world. Anything else is stamped as the target.
    fn stamp(&self, own: Option<i32>, from: Form, era: bool) -> i32 {
        own.filter(|dv| from == self.to_form && !era && *dv < self.data_version).unwrap_or(self.data_version)
    }

    /// Blocks that something holds or is made of (a falling block, what an enderman carries), as the target has them. `stamp` is the version of
    /// the chunk around it, which says how they are written.
    fn held_blocks(&self, c: &mut Compound, stamp: i32) {
        let style = style_of(stamp);
        for key in ["BlockState", "carriedBlockState", "DisplayState", "inBlockState", "block_state", "blockState"] {
            let Some(held) = c.get(key) else { continue };
            let Some(state) = BlockState::from_palette_entry(held) else { continue };
            let state = self.block_in(&state, style).0;
            c.insert(key.into(), if style == PaletteStyle::IdString { state.to_id_entry() } else { state.to_named_compound() });
        }
        if let Some(Tag::List(riders)) = c.get_mut("Passengers") {
            riders.iter_mut().filter_map(Tag::as_compound_mut).for_each(|r| self.held_blocks(r, stamp));
        }
    }

    /// The target state for a source state, as this style stores it (see [`finalize_state`]), and the replacement made, if any.
    fn block_in(&self, s: &BlockState, style: PaletteStyle) -> (BlockState, Option<String>) {
        let registry = &self.target.registry;
        let finalize = |s: BlockState| finalize_state(registry, style, s);
        // (A bare name is the state that the newest game starts from. For a sign or a banner that is rotation 8 since 26.1, and was 0 before.)
        let full = s.properties.is_empty().then(|| mctk_mapping::mappings().complete_java(s)).filter(|full| {
            let props = full.properties.iter().map(|(k, v)| (k.as_str(), v.as_str()));
            !matches!(registry.check_block(&full.name, props), BlockCheck::BadState(_))
        });
        let s = full.as_ref().unwrap_or(s);
        match self.map.resolve(s, registry, &self.target.renames) {
            None => (finalize(s.clone()), None),
            Some((Action::Replace(r), _)) => {
                let r = finalize(r);
                let text = r.to_string();
                (r, Some(text))
            }
            // (Where a block that stood in water is left out, the water stays.)
            Some((Action::Air, Source::Default(_))) if s.properties.get("waterlogged").is_some_and(|w| w == "true") && registry.has_block("minecraft:water") => {
                let water = finalize(BlockState::new("minecraft:water"));
                let text = water.to_string();
                (water, Some(text))
            }
            Some((Action::Air, _)) => (BlockState::air(), Some("air".into())),
            // `resolve` turns `Block` into `Replace`, so only `Keep` is left to write as is.
            Some((Action::Keep | Action::Block(_), _)) => (finalize(s.clone()), None),
        }
    }
}

/// A state as the version stores it: always the full state, except that 26.x writes the block's
/// default state as the bare id (verified against a real 26.3 server's saves). A state the
/// registry does not know is returned as it is.
pub(crate) fn finalize_state(registry: &Registry, style: PaletteStyle, s: BlockState) -> BlockState {
    let props = s.properties.iter().map(|(k, v)| (k.as_str(), v.as_str()));
    let Some(full) = registry.complete_state(&s.name, props) else {
        return s;
    };
    let is_default = registry.default_state(&s.name) == Some(&full);
    let properties = match style {
        PaletteStyle::IdString if is_default => Default::default(),
        _ => full,
    };
    BlockState { name: s.name, properties }
}

/// Rewrites a section's block palette through `f`, which returns the new state and, when it
/// replaced the block with something else, a description of what it became. States that end up
/// equal share one palette entry, and every replacement is counted (by block) in `replaced`.
pub(crate) fn remap_blocks(
    c: &mut PalettedContainer<BlockState>,
    mut f: impl FnMut(&BlockState) -> (BlockState, Option<String>),
    replaced: &mut IndexMap<String, ReplacedBlock>,
) {
    let mut uses = vec![0u64; c.palette.len()];
    for &i in &c.indices {
        uses[i as usize] += 1;
    }
    let mut palette: IndexMap<BlockState, u16> = IndexMap::new();
    let mut remap = Vec::with_capacity(c.palette.len());
    for (state, n) in c.palette.iter().zip(&uses) {
        let (new, replaced_with) = f(state);
        if let (Some(to), true) = (replaced_with, *n > 0) {
            replaced
                .entry(state.to_string())
                .and_modify(|r| r.blocks += n)
                .or_insert(ReplacedBlock { to, blocks: *n });
        }
        let next = palette.len() as u16;
        remap.push(*palette.entry(new).or_insert(next));
    }
    *c = PalettedContainer {
        palette: palette.into_keys().collect(),
        indices: c.indices.iter().map(|&i| remap[i as usize]).collect(),
    };
}

/// A chunk from before 1.18 as a 1.18-layout chunk in the modern form, with the entities it held.
fn upgrade_old_chunk(nbt: NamedTag, report: &mut JavaReport) -> Result<(Chunk, Vec<Compound>), Error> {
    let level = nbt.tag.get("Level").and_then(Tag::as_compound).ok_or_else(|| Error::Invalid("chunk without Level".into()))?;
    let compounds = |key: &str| -> Vec<Compound> {
        match level.get(key) {
            Some(Tag::List(l)) => l.iter().filter_map(|t| t.as_compound().cloned()).collect(),
            _ => Vec::new(),
        }
    };
    let (mut tiles, mut entities) = (compounds("TileEntities"), compounds("Entities"));
    if nbt.tag.get("DataVersion").and_then(Tag::as_i64).is_some_and(|v| crate::legacy::BEDS_BY_DAMAGE.contains(&v)) {
        tiles.iter_mut().chain(entities.iter_mut()).for_each(crate::legacy::beds_of_1_12);
    }
    let at = |k: &str| level.get(k).and_then(Tag::as_i64).unwrap_or(0);
    let (last_update, inhabited) = (at("LastUpdate"), at("InhabitedTime"));
    let biomes = crate::legacy::read_biomes(&nbt);
    let mut chunk = Chunk::from_nbt(nbt)?;
    let numeric = chunk.era == ChunkEra::Legacy;
    let mut rep = crate::java_bedrock::EditionReport::default();
    let sides = crate::legacy::modernize_chunk(&mut chunk, biomes.as_ref(), &tiles, &mut rep);
    if numeric {
        tiles.retain(|b| !crate::legacy::is_in_the_block(b));
    }
    let mut tiles: Vec<Compound> = tiles.iter().map(|b| crate::legacy::upgrade_block_entity(b, numeric, &mut rep)).collect();
    let entities: Vec<Compound> = entities.iter().map(|e| crate::legacy::upgrade_entity(e, numeric, &mut rep)).collect();
    if numeric {
        crate::legacy::colour_beds(&mut chunk, &tiles);
        crate::legacy::chests_of_today(|x, y, z| chunk.block(x.rem_euclid(16) as usize, y, z.rem_euclid(16) as usize), &mut tiles);
    }
    for (what, n) in rep.unmapped.iter().chain(rep.skipped.iter()) {
        if what.ends_with(crate::java_items::KEPT_ASIDE) {
            *report.notes.0.entry(what.clone()).or_insert(0) += *n as u64;
        } else {
            report.notes.add(format!("{what} ({n}x) could not be carried over"));
        }
    }
    let mut fields = Compound::from([
        ("Status".to_string(), Tag::String("minecraft:full".into())),
        ("LastUpdate".to_string(), Tag::Long(last_update)),
        ("InhabitedTime".to_string(), Tag::Long(inhabited)),
        ("isLightOn".to_string(), Tag::Byte(0)),
        (
            "block_entities".to_string(),
            Tag::List(List::from_tags(TagType::Compound, tiles.into_iter().map(Tag::Compound).collect()).expect("compounds")),
        ),
    ]);
    if let Some(sides) = sides {
        fields.insert("UpgradeData".into(), sides);
    }
    let sections = std::mem::take(&mut chunk.sections);
    // A modern DataVersion: the data above is in the modern form.
    let modern = Chunk::new_modern(chunk.x, chunk.z, 5023, PaletteStyle::IdString, fields, sections);
    Ok((modern, entities))
}

/// What converting one chunk produced.
enum Converted {
    /// The chunk, and (when its entities came from inside the old chunk and the target keeps
    /// them in files) the entity chunk that goes with it.
    Done(NamedTag, Option<NamedTag>),
    /// Older than 1.18; nothing written.
    Unsupported,
}

fn convert_chunk(
    nbt: NamedTag,
    ctx: &Ctx,
    entities: Option<&crate::java_old::EntityMap>,
    report: &mut JavaReport,
) -> Result<Converted, Error> {
    let old = ctx.data_version < crate::java_old::FIRST_NEW_LAYOUT;
    if nbt.tag.get("DataVersion").and_then(Tag::as_i64).is_some_and(|dv| (dv as i32) < ctx.min_dv) {
        report.unsupported_chunks += 1;
        return Ok(Converted::Unsupported);
    }
    let was = nbt.tag.get("DataVersion").and_then(Tag::as_i64).unwrap_or(0);
    // A chunk from before 1.18 is first brought to the 1.18 layout and the modern form; its
    // entities, which it keeps inside it, come out separately.
    let mut inline: Vec<Compound> = Vec::new();
    let mut chunk = if nbt.tag.get("Level").is_some() && nbt.tag.get("sections").is_none() {
        let (c, entities) = upgrade_old_chunk(nbt, report)?;
        inline = entities;
        c
    } else {
        Chunk::from_nbt(nbt)?
    };
    let chunk_dv = chunk.data_version;
    let source = chunk.data_version.and_then(Form::source);
    let Some((from_form, era)) = source.filter(|_| chunk.era == ChunkEra::Modern) else {
        // Older than 1.18.
        report.unsupported_chunks += 1;
        return Ok(Converted::Unsupported);
    };
    let stamp = ctx.stamp(chunk_dv, from_form, era);
    // (Also in one that keeps its own version. This program wrote chunks of 26.1 and 26.2 with bare names until 2.0, which those do not read.)
    let style = style_of(stamp);
    chunk.palette_style = style;
    // A target whose world starts at y 0: deal with the part below it.
    let raised = if old { crate::depth::fix(&mut chunk, ctx.depth) } else { 0 };

    for section in &mut chunk.sections {
        if let Some(BlockStorage::Palette(c)) = &mut section.blocks {
            remap_blocks(c, |s| ctx.block_in(s, style), &mut report.replaced);
        }
        if let Some(b) = &mut section.biomes {
            let mut cells = vec![0u64; b.palette.len()];
            for &i in &b.indices {
                cells[i as usize] += 1;
            }
            let mut palette: IndexMap<String, u16> = IndexMap::new();
            let mut remap = Vec::with_capacity(b.palette.len());
            for (name, n) in b.palette.iter().zip(cells) {
                let name = &if old { crate::java_old::old_biome_name(name) } else { name.clone() };
                let new = if ctx.target.registry.biomes.contains(name) {
                    name.clone()
                } else {
                    let to = fallback_biome(name, &ctx.target.registry.biomes);
                    *report.biomes_replaced.entry(format!("{name} -> {to}")).or_insert(0) += n;
                    to
                };
                let next = palette.len() as u16;
                remap.push(*palette.entry(new).or_insert(next));
            }
            // Several biomes may now share the fallback, so equal entries are merged.
            *b = PalettedContainer {
                palette: palette.into_keys().collect(),
                indices: b.indices.iter().map(|&i| remap[i as usize]).collect(),
            };
        }
        section.remove_keys(&LIGHT_KEYS);
    }

    let mut out = chunk.to_nbt();
    let top = out.tag.as_compound_mut().expect("chunk root is a compound");
    if stamp == ctx.data_version {
        keep_known_structures(top, &ctx.target.registry);
    }
    top.insert("DataVersion".into(), Tag::Int(stamp));
    top.insert("isLightOn".into(), Tag::Byte(0));
    // (Its status is what is left to do below y 0, where the target has nothing.)
    if old && top.shift_remove("below_zero_retrogen").is_some() {
        top.insert("Status".into(), Tag::String("minecraft:full".into()));
    }
    convert_nbt_lists(top, from_form, era, stamp, ctx, report);
    if was < i64::from(FIRST_SIGNS_THAT_ASK) && stamp >= FIRST_SIGNS_THAT_ASK {
        signs_may(top);
    }
    if !ctx.ticks {
        for key in ["block_ticks", "fluid_ticks", "TileTicks", "LiquidTicks"] {
            top.shift_remove(key);
        }
    }
    if raised != 0 {
        if let Some(Tag::List(l)) = top.get_mut("block_entities") {
            for t in l.iter_mut() {
                if let Some(c) = t.as_compound_mut() {
                    crate::depth::raise(c, raised);
                }
            }
        }
    }
    if ctx.tiles && ctx.target.registry.block_entities.iter().any(|b| b == "minecraft:bed") {
        make_beds(&chunk, top);
    }
    report.chunks += 1;
    // The entities that were inside the source chunk, in the target's form.
    let inline_tags = if inline.is_empty() || !ctx.mobs {
        Vec::new()
    } else {
        let list = List::from_tags(TagType::Compound, inline.into_iter().map(Tag::Compound).collect()).expect("compounds");
        convert_entity_list(&list, Form::Modern, false, ctx.data_version, ctx, report).iter().cloned().collect()
    };
    if old {
        // 1.13 - 1.17: the chunk is written in the old layout, with its entities inside it.
        let mut own = entities.filter(|_| ctx.mobs).and_then(|m| m.get(&(chunk.x, chunk.z))).cloned().unwrap_or_default();
        // (And those a chunk of 1.18 and later still has inside it: one that is not finished, or was not opened since the game moved them out.)
        let top = out.tag.as_compound().expect("chunk root is a compound");
        let inside = top.get("entities").and_then(Tag::as_list).into_iter().flat_map(List::iter).cloned();
        crate::java_entities::add_inside(&mut own, inline_tags.into_iter().chain(inside), Tag::as_compound);
        if raised != 0 {
            crate::depth::raise_entities(&mut own, raised);
        }
        let nbt = if crate::java_numeric::is_numeric(ctx.data_version) {
            crate::java_numeric::chunk(&chunk, top, ctx.data_version, own, &mut report.notes)
        } else {
            crate::java_old::old_chunk(&chunk, top, raised, ctx.data_version, own, &mut report.notes)
        };
        return Ok(Converted::Done(nbt, None));
    }
    let entity_chunk = (!inline_tags.is_empty() && ctx.data_version >= crate::java_old::FIRST_ENTITY_FILES).then(|| NamedTag {
        name: String::new(),
        tag: Tag::Compound(Compound::from([
            ("DataVersion".to_string(), Tag::Int(ctx.data_version)),
            ("Position".to_string(), Tag::IntArray(vec![chunk.x, chunk.z])),
            ("Entities".to_string(), Tag::List(List::from_tags(TagType::Compound, inline_tags).expect("compounds"))),
        ])),
    });
    Ok(Converted::Done(out, entity_chunk))
}

/// From 1.12 to 26.1 a bed is also a block entity, and one without it is not drawn. Newer worlds and Bedrock's have none.
fn make_beds(chunk: &Chunk, top: &mut Compound) {
    let mut beds = Vec::new();
    for section in &chunk.sections {
        let Some(BlockStorage::Palette(p)) = &section.blocks else { continue };
        let bed: Vec<bool> = p.palette.iter().map(|b| b.name.ends_with("_bed")).collect();
        if bed.contains(&true) {
            let at = |i: i32| [chunk.x * 16 + i % 16, i32::from(section.y) * 16 + i / 256, chunk.z * 16 + i / 16 % 16];
            beds.extend((0..).zip(&p.indices).filter(|(_, block)| bed[**block as usize]).map(|(i, _)| at(i)));
        }
    }
    let mut all: Vec<Tag> = match top.get("block_entities") {
        Some(Tag::List(l)) => l.iter().cloned().collect(),
        _ => Vec::new(),
    };
    let there: std::collections::HashSet<[i64; 3]> = all.iter().map(|t| ["x", "y", "z"].map(|k| t.get(k).and_then(Tag::as_i64).unwrap_or(i64::MIN))).collect();
    beds.retain(|at| !there.contains(&at.map(i64::from)));
    if beds.is_empty() {
        return;
    }
    all.extend(beds.into_iter().map(|[x, y, z]| {
        let id = Tag::String("minecraft:bed".into());
        Tag::Compound([("id", id), ("x", Tag::Int(x)), ("y", Tag::Int(y)), ("z", Tag::Int(z)), ("keepPacked", Tag::Byte(0))].map(|(k, v)| (k.to_string(), v)).into_iter().collect())
    }));
    top.insert("block_entities".into(), Tag::List(List::from_tags(TagType::Compound, all).expect("compounds")));
}

/// Drops the structure starts and references the target version does not have (the game logs an
/// error for each and discards them anyway).
fn keep_known_structures(top: &mut mctk_nbt::Compound, target: &Registry) {
    if target.structures.is_empty() {
        return;
    }
    let Some(Tag::Compound(structures)) = top.get_mut("structures") else { return };
    for key in ["starts", "References"] {
        if let Some(Tag::Compound(m)) = structures.get_mut(key) {
            m.retain(|name, _| target.structures.iter().any(|s| s == name));
        }
    }
}

/// A sculk sensor's `listener` in the newer shape (a selector without `range`) is not read by the
/// older versions; the game rebuilds it, so it is left out.
fn drop_new_listener(be: &mut mctk_nbt::Compound) {
    let new_shape = matches!(
        be.get("listener"),
        Some(Tag::Compound(l)) if matches!(l.get("selector"), Some(Tag::Compound(s)) if !s.contains_key("range"))
    );
    if new_shape {
        be.shift_remove("listener");
    }
}

/// The first `DataVersion` with a wrapper around a spawner's entities (a snapshot of 1.18).
const FIRST_ENTITY_WRAPPED_SPAWNER: i32 = 2831;

/// A mob spawner in the shape the target reads: from 1.18 `SpawnData` is `{entity: {id}}` and
/// `SpawnPotentials` entries are `{data: {entity}, weight}`; before, the entity stands bare and
/// the entries are `{Entity, Weight}`.
pub(crate) fn spawner_shape(be: &mut Compound, wrapped: bool) {
    if be.get("id").and_then(Tag::as_str) == Some("minecraft:mob_spawner") {
        spawner_mobs(be, wrapped);
    }
}

fn spawner_mobs(be: &mut Compound, wrapped: bool) {
    if let Some(Tag::Compound(data)) = be.get_mut("SpawnData") {
        match (wrapped, data.contains_key("entity")) {
            (true, false) => *data = Compound::from([("entity".to_string(), Tag::Compound(data.clone()))]),
            (false, true) => {
                if let Some(Tag::Compound(inner)) = data.get("entity").cloned() {
                    *data = inner;
                }
            }
            _ => {}
        }
    }
    if let Some(Tag::List(potentials)) = be.get_mut("SpawnPotentials") {
        for p in potentials.iter_mut().filter_map(Tag::as_compound_mut) {
            if wrapped {
                if let Some(entity) = p.shift_remove("Entity") {
                    p.insert("data".into(), Tag::Compound(Compound::from([("entity".to_string(), entity)])));
                }
                if let Some(w) = p.shift_remove("Weight") {
                    p.insert("weight".into(), w);
                }
            } else {
                if let Some(Tag::Compound(mut d)) = p.shift_remove("data") {
                    if let Some(e) = d.shift_remove("entity") {
                        p.insert("Entity".into(), e);
                    }
                }
                if let Some(w) = p.shift_remove("weight") {
                    p.insert("Weight".into(), w);
                }
            }
        }
    }
}

/// The `DataVersion` of 1.20, where signs got a front and a back side.
const FIRST_SIGN_SIDES: i32 = 3463;

/// A sign of 1.20 and later as the older single-sided one (`Text1` to `Text4`).
fn sign_before_1_20(be: &mut mctk_nbt::Compound, notes: &mut crate::java_items::Notes) {
    let Some(Tag::Compound(front)) = be.shift_remove("front_text") else { return };
    if let Some(Tag::List(lines)) = front.get("messages") {
        for (i, line) in lines.iter().take(4).enumerate() {
            be.insert(format!("Text{}", i + 1), line.clone());
        }
    }
    if let Some(c) = front.get("color") {
        be.insert("Color".into(), c.clone());
    }
    if let Some(g) = front.get("has_glowing_text") {
        be.insert("GlowingText".into(), g.clone());
    }
    // (Most signs have nothing on their back.)
    let nothing = |line: &Tag| matches!(line.as_str(), Some("" | r#""""# | r#"{"text":""}"#));
    let back = be.shift_remove("back_text");
    if back.as_ref().and_then(|b| b.get("messages")?.as_list()).is_some_and(|lines| !lines.iter().all(nothing)) {
        notes.add("the back side of signs does not exist before 1.20");
    }
    be.shift_remove("is_waxed");
}

/// Lets the signs of a chunk do what they say (see [`FIRST_SIGNS_THAT_ASK`]).
fn signs_may(chunk: &mut Compound) {
    let Some(Tag::List(all)) = chunk.get_mut("block_entities") else { return };
    for be in all.iter_mut().filter_map(Tag::as_compound_mut) {
        if matches!(be.get("id").and_then(Tag::as_str), Some("minecraft:sign" | "minecraft:hanging_sign")) {
            be.entry("allow_op_features".into()).or_insert(Tag::Byte(1));
        }
    }
}

/// What an item says of the block it becomes, as a version (`stamp`) reads it: a sign has had two sides since 1.20, and the mobs of a spawner have
/// stood in a box since 1.18.
pub(crate) fn said_of_block(held: &mut Compound, stamp: i32, notes: &mut crate::java_items::Notes) {
    if stamp < FIRST_SIGN_SIDES {
        sign_before_1_20(held, notes);
    } else if !held.contains_key("front_text") && ["Text1", "Text2", "Text3", "Text4"].iter().any(|line| held.contains_key(*line)) {
        crate::legacy_up::sign_sides(held);
    }
    spawner_mobs(held, stamp >= FIRST_ENTITY_WRAPPED_SPAWNER);
}

/// Converts (or, between versions of the same form, just filters) the chunk's block entities
/// and its proto-chunk entity list for the target.
fn convert_nbt_lists(top: &mut mctk_nbt::Compound, from: Form, era: bool, stamp: i32, ctx: &Ctx, report: &mut JavaReport) {
    let reg = &ctx.target.registry;
    if !ctx.tiles {
        top.shift_remove("block_entities");
    }
    if !ctx.mobs {
        top.shift_remove("entities");
    }
    if let Some(Tag::List(list)) = top.get_mut("block_entities") {
        let mut kept = Vec::new();
        for t in list.iter() {
            let Some(mut be) = t.as_compound().cloned() else { continue };
            if era {
                crate::java_entities::era_up_block_entity(&mut be, &mut report.notes);
            }
            let ok = if from == ctx.to_form {
                let id = be.get("id").and_then(Tag::as_str).unwrap_or("");
                let known = reg.block_entities.iter().any(|b| b == id);
                if !known {
                    report.notes.add(format!("block entity {id} does not exist in the target version"));
                }
                if ctx.to_form == Form::Classic {
                    crate::java_entities::also_by_number(&mut be);
                }
                known
            } else {
                block_entity_convert(&mut be, ctx.to_form, reg, &mut report.notes)
            };
            if ok {
                if ctx.data_version < FIRST_SIGN_SIDES {
                    sign_before_1_20(&mut be, &mut report.notes);
                }
                if ctx.to_form == Form::Classic {
                    drop_new_listener(&mut be);
                }
                spawner_shape(&mut be, stamp >= FIRST_ENTITY_WRAPPED_SPAWNER);
                ctx.held_blocks(&mut be, stamp);
                crate::java_items::as_read_by(&mut be, stamp, &mut report.notes);
                if ctx.data_version < FIRST_UUID_INTS {
                    before_1_16(&mut be);
                    if let Some(owner) = be.shift_remove("SkullOwner") {
                        be.insert("Owner".into(), owner);
                    }
                }
                report.block_entities_converted += 1;
                let mut be = Tag::Compound(be);
                crate::java_items::name_items(&mut be, reg, &mut report.notes);
                kept.push(be);
            }
        }
        *list = List::from_tags(TagType::Compound, kept).expect("compounds");
    }
    if let Some(Tag::List(list)) = top.get_mut("entities") {
        *list = convert_entity_list(list, from, era, stamp, ctx, report);
    }
}

/// `stamp` is the version the chunk they go into is written as.
fn convert_entity_list(list: &List, from: Form, era: bool, stamp: i32, ctx: &Ctx, report: &mut JavaReport) -> List {
    let reg = &ctx.target.registry;
    let mobs = list.iter().filter_map(Tag::as_compound).cloned().collect();
    let kept = crate::java_entities::with_riders(mobs, |e| {
        let mut t = Tag::Compound(e);
        crate::java_items::name_items(&mut t, reg, &mut report.notes);
        let Tag::Compound(mut e) = t else { return None };
        if era {
            crate::java_entities::era_up_entity(&mut e, &mut report.notes);
        }
        let ok = if from == ctx.to_form {
            crate::java_entities::entity_rename(&mut e, ctx.to_form, reg, &mut report.notes)
        } else {
            entity_convert(&mut e, ctx.to_form, reg, &mut report.notes)
        };
        ctx.held_blocks(&mut e, stamp);
        crate::java_items::as_read_by(&mut e, stamp, &mut report.notes);
        if ctx.data_version < FIRST_UUID_INTS {
            before_1_16(&mut e);
        }
        let ok = ok && (!crate::java_numeric::is_numeric(ctx.data_version) || crate::java_numeric::entity(&mut e, crate::java_numeric::era(ctx.data_version), &mut report.notes));
        ok.then(|| {
            report.entities_converted += 1;
            Tag::Compound(e)
        })
    });
    List::from_tags(TagType::Compound, kept).expect("compounds")
}

/// One chunk of an `entities/` region file.
fn convert_entity_chunk(mut nbt: NamedTag, ctx: &Ctx, report: &mut JavaReport) -> Option<NamedTag> {
    let top = nbt.tag.as_compound_mut()?;
    let own = top.get("DataVersion").and_then(Tag::as_i64).map(|v| v as i32);
    let Some((from, era)) = own.and_then(Form::source) else {
        report.notes.add("entity chunk of an unknown version");
        return None;
    };
    let stamp = ctx.stamp(own, from, era);
    if let Some(Tag::List(list)) = top.get("Entities") {
        let new = convert_entity_list(list, from, era, stamp, ctx, report);
        top.insert("Entities".into(), Tag::List(new));
    }
    top.insert("DataVersion".into(), Tag::Int(stamp));
    Some(nbt)
}

#[derive(Default)]
struct Slot {
    nbt: Option<NamedTag>,
    timestamp: u32,
    out: Option<NamedTag>,
    entity_out: Option<NamedTag>,
}

/// One region file's chunks, converted in parallel through the shared pipeline.
struct RegionJob<'a> {
    entities: Option<&'a crate::java_old::EntityMap>,
    region: &'a Region,
    chunks: Vec<(usize, usize)>,
    ctx: &'a Ctx<'a>,
    skip_partial: bool,
    progress: &'a Progress,
    report: Mutex<JavaReport>,
}

impl ChunkStages for RegionJob<'_> {
    type Slot = Slot;
    type Output = (usize, usize, RawChunk, Option<RawChunk>);

    fn load(&self, index: usize, slot: &mut Slot) -> Result<Flow, Error> {
        let (lx, lz) = self.chunks[index];
        let Some(raw) = self.region.raw_chunk(lx, lz)? else {
            return Ok(Flow::Skip);
        };
        slot.timestamp = raw.timestamp;
        slot.nbt = Some(raw.nbt()?);
        Ok(Flow::Continue)
    }

    fn parse(&self, _: usize, slot: &mut Slot) -> Result<Flow, Error> {
        if self.skip_partial && !slot.nbt.as_ref().is_some_and(crate::java_bedrock::is_finished) {
            return Ok(Flow::Skip);
        }
        Ok(Flow::Continue)
    }

    fn convert(&self, _: usize, slot: &mut Slot) -> Result<Flow, Error> {
        let nbt = slot.nbt.take().expect("loaded");
        let mut local = JavaReport::default();
        let result = convert_chunk(nbt, self.ctx, self.entities, &mut local);
        self.report.lock().expect("report lock").merge(local);
        match result {
            Ok(Converted::Done(out, entity_chunk)) => {
                slot.out = Some(out);
                slot.entity_out = entity_chunk;
                Ok(Flow::Continue)
            }
            Ok(Converted::Unsupported) => Ok(Flow::Skip),
            Err(Error::Java(_)) => Ok(Flow::Invalid),
            Err(e) => Err(e),
        }
    }

    fn clean(&self, index: usize, slot: &mut Slot) -> Option<Self::Output> {
        let out = slot.out.take()?;
        let (lx, lz) = self.chunks[index];
        let raw = RawChunk::encode(&out, ChunkCompression::Zlib, slot.timestamp).ok()?;
        let entity_raw = slot
            .entity_out
            .take()
            .and_then(|e| RawChunk::encode(&e, ChunkCompression::Zlib, slot.timestamp).ok());
        let pos = self.region.position()?.chunk(lx, lz);
        self.progress.chunk(pos.x, pos.z);
        Some((lx, lz, raw, entity_raw))
    }
}

fn dimension_dir(dst: &Path, id: &str, modern: bool) -> PathBuf {
    match id {
        "minecraft:overworld" if !modern => dst.to_path_buf(),
        "minecraft:the_nether" if !modern => dst.join("DIM-1"),
        "minecraft:the_end" if !modern => dst.join("DIM1"),
        other => {
            let (ns, name) = other.split_once(':').unwrap_or(("minecraft", other));
            dst.join("dimensions").join(ns).join(name)
        }
    }
}

fn dimension_number(id: &str) -> i32 {
    match id {
        "minecraft:the_nether" => -1,
        "minecraft:the_end" => 1,
        _ => 0,
    }
}

fn write_gzip_nbt(path: &Path, tag: &NamedTag) -> Result<(), Error> {
    use std::io::Write;
    let raw = mctk_nbt::to_bytes(tag, Flavor::Java)?;
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(&raw)?;
    std::fs::write(path, e.finish()?)?;
    Ok(())
}

/// Reads the level settings of a Java world in either layout.
fn read_level(src: &Path) -> Result<LevelData, Error> {
    if src.join("data/minecraft/world_gen_settings.dat").is_file() {
        LevelData::read_modern(src)
    } else {
        let (_, root) = mctk_nbt::read_file(src.join("level.dat"), Flavor::Java)?;
        LevelData::read_classic(&NamedTag { name: String::new(), tag: root.tag })
    }
}

/// Converts every `entities/r.x.z.mca` of a dimension and gathers the entities by chunk.
fn collect_entities(src: &Path, ctx: &Ctx, report: &mut JavaReport) -> crate::java_old::EntityMap {
    let mut map = crate::java_old::EntityMap::new();
    let Ok(entries) = std::fs::read_dir(src) else { return map };
    for entry in entries.flatten() {
        let Some(_) = entry.file_name().to_str().and_then(mctk_anvil::RegionPos::from_file_name) else { continue };
        let Ok(region) = Region::open(entry.path()) else { continue };
        for (lx, lz) in region.chunks() {
            let Ok(Some(raw)) = region.raw_chunk(lx, lz) else { continue };
            let Ok(nbt) = raw.nbt() else { continue };
            let Some(converted) = convert_entity_chunk(nbt, ctx, report) else { continue };
            let Some(top) = converted.tag.as_compound() else { continue };
            let (Some(Tag::IntArray(pos)), Some(Tag::List(list))) = (top.get("Position"), top.get("Entities")) else { continue };
            if pos.len() == 2 {
                map.entry((pos[0], pos[1])).or_default().extend(list.iter().cloned());
            }
        }
    }
    map
}

/// Converts every `entities/r.x.z.mca` of a dimension into `out`. `written` are the files that are there already: with the mobs that chunks from before
/// 1.17 have inside them, in a world that was only partly upgraded. `raised` is how far up the dimension was moved.
fn convert_entity_regions(
    src: &Path,
    out: &Path,
    written: &HashSet<String>,
    raised: i32,
    ctx: &Ctx,
    report: &mut JavaReport,
) -> Result<(), Error> {
    fn mobs(chunk: &mut NamedTag) -> Option<&mut List> {
        match chunk.tag.as_compound_mut()?.get_mut("Entities") {
            Some(Tag::List(l)) => Some(l),
            _ => None,
        }
    }
    let Ok(entries) = std::fs::read_dir(src) else {
        return Ok(());
    };
    std::fs::create_dir_all(out)?;
    for entry in entries.flatten() {
        let Some(rpos) = entry.file_name().to_str().and_then(mctk_anvil::RegionPos::from_file_name) else {
            continue;
        };
        let region = Region::open(entry.path())?;
        let mut builder = match written.contains(&rpos.file_name()) {
            true => RegionBuilder::from_region(&Region::open(out.join(rpos.file_name()))?)?,
            false => RegionBuilder::new(),
        };
        for (lx, lz) in region.chunks() {
            let Some(raw) = region.raw_chunk(lx, lz)? else { continue };
            let Some(mut converted) = convert_entity_chunk(raw.nbt()?, ctx, report) else { continue };
            if let Some(l) = mobs(&mut converted).filter(|_| raised != 0) {
                l.iter_mut().filter_map(Tag::as_compound_mut).for_each(|e| crate::depth::raise(e, raised));
            }
            // (A chunk that has some in both keeps all, under the older of the two versions.)
            if let Some(mut inside) = builder.get(lx, lz).map(RawChunk::nbt).transpose()? {
                let [mut all, inside_it] = [&mut converted, &mut inside].map(|c| mobs(c).map_or(Vec::new(), |l| l.iter().cloned().collect()));
                crate::java_entities::add_inside(&mut all, inside_it, Tag::as_compound);
                let version = [&inside, &converted].into_iter().filter_map(|c| c.tag.get("DataVersion")?.as_i64()).min();
                if let Some(top) = converted.tag.as_compound_mut() {
                    top.insert("Entities".into(), Tag::List(List::from_tags(TagType::Compound, all).expect("compounds")));
                    top.insert("DataVersion".into(), Tag::Int(version.unwrap_or(i64::from(ctx.data_version)) as i32));
                }
            }
            builder.set(lx, lz, Some(RawChunk::encode(&converted, ChunkCompression::Zlib, raw.timestamp)?));
        }
        builder.write(out, rpos)?;
    }
    Ok(())
}

fn copy_tree(src: &Path, dst: &Path) -> Result<usize, Error> {
    let mut n = 0;
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            n += copy_tree(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), to)?;
            n += 1;
        }
    }
    Ok(n)
}

fn count_files(dir: &Path) -> usize {
    std::fs::read_dir(dir).map_or(0, |it| {
        it.flatten().map(|e| if e.path().is_dir() { count_files(&e.path()) } else { 1 }).sum()
    })
}

/// The saved-data files that sit beside the chunks: scoreboard, maps, raids, world border, dragon
/// fight, command storage. Between worlds of the same layout they are copied as they are. The two
/// layouts name and shape them differently, so between layouts they are counted in the notes
/// instead of being written wrong.
#[allow(clippy::too_many_arguments)]
fn copy_saved_data(
    src: &Path,
    dst: &Path,
    world: &JavaWorld,
    src_modern: bool,
    dst_modern: bool,
    options: &ConvertOptions,
    data_version: i32,
    report: &mut JavaReport,
) -> Result<(), Error> {
    // (folder in the source, folder in the output)
    let mut pairs: Vec<(PathBuf, PathBuf)> = Vec::new();
    if src_modern {
        pairs.push((src.join("data"), dst.join("data")));
    }
    for dim in &world.dimensions {
        if options.includes(dimension_number(&dim.id)) {
            pairs.push((dim.root.join("data"), dimension_dir(dst, &dim.id, dst_modern).join("data")));
        }
    }
    if src_modern == dst_modern {
        for (from, to) in pairs {
            if from.is_dir() {
                report.saved_data_files += copy_tree(&from, &to)? as u64;
            }
        }
        return Ok(());
    }
    // Between the layouts: scoreboard, command storage, maps and raids are moved (up) or
    // converted (down); the world border, boss bars, dragon fight and trader come with the level
    // data. Anything else in the folders (e.g. random sequences) is left to the game to recreate.
    let included: Vec<&str> = world
        .dimensions
        .iter()
        .filter(|d| options.includes(dimension_number(&d.id)))
        .map(|d| d.id.as_str())
        .collect();
    report.saved_data_files += if dst_modern {
        crate::java_saved::up(src, dst, &included)?
    } else {
        crate::java_saved::down(src, dst, &included, data_version, &mut report.notes)?
    };
    let _ = count_files;
    Ok(())
}

/// Converts the Java world `src` into a new world folder `dst` for `target`.
///
/// `dst` must not already hold a world. The output layout follows `target` (classic 1.18 – 1.21
/// or modern 26.x).
pub fn java_to_java(
    src: &Path,
    dst: &Path,
    target: &JavaTarget,
    map: &ReplacementMap,
    options: &ConvertOptions,
    progress: &Progress,
) -> Result<JavaReport, Error> {
    if dst.join("level.dat").exists() {
        return Err(Error::Invalid(format!(
            "{} already holds a world; choose an empty folder",
            dst.display()
        )));
    }
    let data_version = target.data_version()?;
    let to_form = target.form;
    let world = JavaWorld::open(src)?;
    let world_dv = world.level.data_version.unwrap_or(0);

    let mut level = read_level(src)?;
    if let Some(g) = options.game_mode {
        level.game_type = g;
    }
    if let Some(d) = options.difficulty {
        level.difficulty = d as i8;
    }

    let mut report = JavaReport::default();
    // The dimensions that were moved up (`Raise` of the Depth Fixer).
    let mut raised: Vec<&str> = Vec::new();
    for dim in &world.dimensions {
        if !options.includes(dimension_number(&dim.id)) {
            continue;
        }
        progress.set_dimension(&dim.id);
        let depth = if data_version < crate::java_old::FIRST_NEW_LAYOUT { crate::depth::of_dimension(dim, options, progress, |_| true)? } else { crate::depth::DepthMode::Clip };
        let up = if depth == crate::depth::DepthMode::Raise { crate::depth::RAISE } else { 0 };
        if up != 0 {
            raised.push(&dim.id);
        }
        let ctx = Ctx { target, map, data_version, to_form, tiles: options.tile_entities, mobs: options.entities, ticks: options.ticks, depth, min_dv: if options.older_chunks { 0 } else { world_dv } };
        // Before 1.17 entities are part of their chunk, so they are converted first.
        let entity_map = (data_version < crate::java_old::FIRST_ENTITY_FILES)
            .then(|| if options.entities { collect_entities(&dim.entities_dir(), &ctx, &mut report) } else { Default::default() });
        let out_dir = dimension_dir(dst, &dim.id, target.is_modern()).join("region");
        std::fs::create_dir_all(&out_dir)?;
        let regions = dim.regions()?;
        let mut with_mobs = HashSet::new();
        progress.regions_total.fetch_add(regions.len(), std::sync::atomic::Ordering::Relaxed);
        for rpos in regions {
            let region = Region::open(dim.region_dir().join(rpos.file_name()))?;
            let chunks: Vec<(usize, usize)> = region.chunks().collect();
            progress
                .chunks_total
                .fetch_add(chunks.len(), std::sync::atomic::Ordering::Relaxed);
            let job = RegionJob {
                entities: entity_map.as_ref(),
                region: &region,
                chunks,
                ctx: &ctx,
                skip_partial: options.skip_partial_chunks,
                progress,
                report: Mutex::new(JavaReport::default()),
            };
            let results = run_pipeline(&job, job.chunks.len(), progress)?;
            let mut builder = RegionBuilder::new();
            let mut entity_builder = RegionBuilder::new();
            let mut any_entities = false;
            for (lx, lz, raw, entity_raw) in results.into_iter().flatten() {
                builder.set(lx, lz, Some(raw));
                if let Some(e) = entity_raw {
                    entity_builder.set(lx, lz, Some(e));
                    any_entities = true;
                }
            }
            builder.write(&out_dir, rpos)?;
            if any_entities {
                let dir = dimension_dir(dst, &dim.id, target.is_modern()).join("entities");
                std::fs::create_dir_all(&dir)?;
                entity_builder.write(&dir, rpos)?;
                with_mobs.insert(rpos.file_name());
            }
            report.merge(job.report.into_inner().expect("report lock"));
            progress.regions_done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        if options.entities && data_version >= crate::java_old::FIRST_ENTITY_FILES {
            let out_entities = dimension_dir(dst, &dim.id, target.is_modern()).join("entities");
            convert_entity_regions(&dim.entities_dir(), &out_entities, &with_mobs, up, &ctx, &mut report)?;
        }
        if dim.poi_dir().is_dir() {
            report.notes.add("point-of-interest data is not converted (the game rebuilds it)");
        }
    }

    std::fs::create_dir_all(dst)?;

    // Players: their files, advancements and statistics, and the host of a single-player world.
    let src_modern = src.join("data/minecraft/world_gen_settings.dat").is_file();
    let level_dv = mctk_nbt::read_file(src.join("level.dat"), Flavor::Java)
        .ok()
        .and_then(|(_, r)| r.tag.get("Data")?.get("DataVersion")?.as_i64())
        .map(|v| v as i32);
    let host = match (&level.singleplayer_uuid, &level.embedded_player) {
        (Some(u), Some(p)) => Some((u, p)),
        _ => None,
    };
    let mut players = crate::java_player::read_players(src, src_modern, host, level_dv, &mut report.notes)?;
    players.iter_mut().for_each(|p| crate::java_player::raise_player(&mut p.nbt, &raised));
    if raised.contains(&"minecraft:overworld") {
        level.spawn[1] += crate::depth::RAISE;
    }
    // Players are stamped with the layout's own DataVersion, like everything else.
    let mut player_registry = target.registry.clone();
    player_registry.data_version = Some(data_version);
    let embedded = crate::java_player::write_players(
        dst,
        &players,
        target.is_modern(),
        target.form,
        &player_registry,
        level.singleplayer_uuid.as_ref(),
        &mut report.notes,
    )?;
    level.embedded_player = if target.is_modern() { None } else { embedded };
    report.players = players.len() as u64;

    copy_saved_data(src, dst, &world, src_modern, target.is_modern(), options, data_version, &mut report)?;

    let version_name = target.stamp.1.clone();
    if target.is_modern() {
        level.write_modern(dst, data_version, &version_name)?;
    } else {
        write_gzip_nbt(&dst.join("level.dat"), &level.to_classic(data_version, &version_name))?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mctk_registry::{BlockDef, Edition};

    fn def(props: &[(&str, &[&str])]) -> BlockDef {
        BlockDef {
            properties: props
                .iter()
                .map(|(k, vs)| (k.to_string(), vs.iter().map(|v| v.to_string()).collect()))
                .collect(),
            defaults: props.iter().map(|(k, vs)| (k.to_string(), vs[0].to_string())).collect(),
        }
    }

    fn target() -> JavaTarget {
        let mut r = Registry::new(Edition::Java, "test");
        r.data_version = Some(3465);
        r.biomes.push("minecraft:plains".into());
        r.block_entities.push("minecraft:sign".into());
        for (n, d) in [
            ("minecraft:air", def(&[])),
            ("minecraft:stone", def(&[])),
            ("minecraft:grass", def(&[])),
            ("minecraft:oak_log", def(&[("axis", &["y", "x", "z"])])),
        ] {
            r.blocks.insert(n.into(), d);
        }
        JavaTarget::classic(r)
    }

    /// The back of a sign is missed only when something is written on it. (A sign of an old world has none.)
    #[test]
    fn an_empty_back_of_a_sign_is_not_missed() {
        let side = |line: &str| Tag::Compound(Compound::from([("messages".to_string(), Tag::List(List::from_tags(TagType::String, vec![Tag::String(line.into()); 4]).unwrap()))]));
        for (back, missed) in [(r#"{"text":""}"#, 0), (r#""""#, 0), (r#"{"text":"hi"}"#, 1)] {
            let mut sign = Compound::from([("front_text".to_string(), side(r#"{"text":"a"}"#)), ("back_text".to_string(), side(back))]);
            let mut notes = crate::java_items::Notes::default();
            sign_before_1_20(&mut sign, &mut notes);
            assert_eq!((sign.len(), notes.0.len()), (4, missed), "{back}");
        }
    }

    #[test]
    fn missing_biomes_become_the_closest_known_one() {
        let known: Vec<String> = ["minecraft:plains", "minecraft:forest", "minecraft:taiga", "minecraft:birch_forest"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(fallback_biome("minecraft:dappled_forest", &known), "minecraft:forest");
        assert_eq!(fallback_biome("minecraft:old_growth_pine_taiga", &known), "minecraft:taiga");
        assert_eq!(fallback_biome("minecraft:old_growth_birch_forest", &known), "minecraft:birch_forest");
        // Nothing comparable: plains.
        assert_eq!(fallback_biome("minecraft:deep_dark", &known), "minecraft:plains");
    }

    #[test]
    fn finalize_completes_states_for_classic_and_strips_for_modern() {
        let t = target();
        let map = ReplacementMap::default();
        let ctx = Ctx { target: &t, map: &map, data_version: 3465, to_form: Form::Classic, tiles: true, mobs: true, ticks: true, depth: Default::default(), min_dv: 0 };
        // 26.x leaves out a default `axis=y`; classic storage needs it spelled out.
        let (s, rep) = ctx.block_in(&BlockState::new("minecraft:oak_log"), t.palette_style);
        assert_eq!(s.properties["axis"], "y");
        assert_eq!(rep, None);

        let mut modern = t.clone();
        modern.palette_style = PaletteStyle::IdString;
        let ctx = Ctx { target: &modern, map: &map, data_version: 1, to_form: Form::Modern, tiles: true, mobs: true, ticks: true, depth: Default::default(), min_dv: 0 };
        // The default state is written as the bare id...
        let (s, _) = ctx.block_in(&BlockState::new("minecraft:oak_log").with("axis", "y"), modern.palette_style);
        assert!(s.properties.is_empty());
        // ...any other state spells out every property.
        let (s, _) = ctx.block_in(&BlockState::new("minecraft:oak_log").with("axis", "x"), modern.palette_style);
        assert_eq!(s.properties["axis"], "x");
    }

    #[test]
    fn mobs_go_to_every_version_the_way_it_says_them() {
        let s = |v: &str| Tag::String(v.into());
        let of = |fields: Vec<(&str, Tag)>| fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Compound>();
        let map = ReplacementMap::default();
        let go = |version: &str, from: i32, mob: Compound| {
            let t = JavaTarget::for_version(mctk_registry::builtin::java(version).unwrap()).unwrap();
            let ctx = Ctx { target: &t, map: &map, data_version: t.data_version().unwrap(), to_form: t.form, tiles: true, mobs: true, ticks: true, depth: Default::default(), min_dv: 0 };
            let root = of(vec![("DataVersion", Tag::Int(from)), ("Entities", Tag::List(List::from_tags(TagType::Compound, vec![Tag::Compound(mob)]).unwrap()))]);
            let out = convert_entity_chunk(NamedTag { name: String::new(), tag: Tag::Compound(root) }, &ctx, &mut JavaReport::default()).unwrap();
            let mob = out.tag.get("Entities").and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(Tag::as_compound).cloned().unwrap();
            (out.tag.get("DataVersion").and_then(Tag::as_i64).unwrap(), mob)
        };
        // A block that falls: today it is only a name when it is like any other of its kind.
        let gravel = || of(vec![("id", s("minecraft:falling_block")), ("BlockState", s("minecraft:gravel"))]);
        assert_eq!(go("1.20.1", 5023, gravel()).1.get("BlockState").and_then(|b| b.get("Name")), Some(&s("minecraft:gravel")));
        assert_eq!(go("1.12.2", 5023, gravel()).1.get("Block"), Some(&s("minecraft:gravel")));
        assert_eq!(go("26.3", 5023, gravel()).1.get("BlockState"), Some(&s("minecraft:gravel")));
        let named = of(vec![("Name", s("minecraft:red_sand"))]);
        let sand = of(vec![("id", s("minecraft:falling_block")), ("BlockState", Tag::Compound(named))]);
        assert_eq!(go("26.3", 3465, sand).1.get("BlockState"), Some(&s("minecraft:red_sand")));
        let carrier = of(vec![("id", s("minecraft:enderman")), ("carriedBlockState", s("minecraft:clay"))]);
        assert_eq!(go("1.12.2", 5023, carrier).1.get("carried"), Some(&Tag::Short(82)));
        // Whose pet it is, and how fast it runs.
        let speed = of(vec![("id", s("minecraft:movement_speed")), ("base", Tag::Double(0.25))]);
        let horse = of(vec![
            ("id", s("minecraft:horse")),
            ("Owner", Tag::IntArray(vec![1, 2, 3, 4])),
            ("attributes", Tag::List(List::from_tags(TagType::Compound, vec![Tag::Compound(speed)]).unwrap())),
        ]);
        for (version, owner, name) in [("1.12.2", "OwnerUUID", "generic.movementSpeed"), ("1.15.2", "OwnerUUID", "generic.movementSpeed"), ("1.16.5", "Owner", "minecraft:generic.movement_speed")] {
            let (_, e) = go(version, 5023, horse.clone());
            let speed = e.get("Attributes").and_then(Tag::as_list).and_then(|l| l.get(0)).unwrap();
            assert_eq!((e.contains_key(owner), speed.get("Name"), speed.get("Base")), (true, Some(&s(name)), Some(&Tag::Double(0.25))), "{version}");
        }
        // Boats: data for 1.21.4 is written as that of 1.20.4, where all of them are one entity.
        let (version, boat) = go("1.21.4", 5023, of(vec![("id", s("minecraft:spruce_chest_boat"))]));
        assert_eq!((version, boat.get("id"), boat.get("Type")), (3700, Some(&s("minecraft:chest_boat")), Some(&s("spruce"))));
        let boat = of(vec![("id", s("minecraft:boat")), ("Type", s("birch"))]);
        assert_eq!(go("1.21.4", 3465, boat.clone()), (3465, boat));
        assert_eq!(go("1.21.5", 5023, of(vec![("id", s("minecraft:oak_boat"))])).1.get("id"), Some(&s("minecraft:oak_boat")));
        // What is passed on as it is keeps its version, and the game reads it as that.
        let picture = |motive: &str, facing: &str| of(vec![("id", s("minecraft:painting")), (motive, s("minecraft:bust")), (facing, Tag::Byte(3))]);
        assert_eq!(go("1.20.1", 2975, picture("Motive", "Facing")), (2975, picture("Motive", "Facing")));
        let (version, older) = go("1.18.2", 3465, picture("variant", "facing"));
        assert_eq!((version, older.get("Motive"), older.get("Facing")), (2975, Some(&s("minecraft:bust")), Some(&Tag::Byte(3))));
    }

    #[test]
    fn a_bare_name_is_the_state_the_newest_game_starts_from() {
        let map = ReplacementMap::default();
        let go = |version: &str, block: BlockState| {
            let t = JavaTarget::for_version(mctk_registry::builtin::java(version).unwrap()).unwrap();
            let ctx = Ctx { target: &t, map: &map, data_version: t.data_version().unwrap(), to_form: t.form, tiles: true, mobs: true, ticks: true, depth: Default::default(), min_dv: 0 };
            ctx.block_in(&block, t.palette_style).0
        };
        for name in ["oak_sign", "white_banner"] {
            let bare = BlockState::new(format!("minecraft:{name}"));
            assert_eq!(go("1.20.1", bare.clone()).properties["rotation"], "8", "{name}");
            assert_eq!(go("26.3", bare.clone()), bare);
            // (That one faces north. One that faces south says so.)
            assert_eq!(go("26.3", bare.clone().with("rotation", "0")).properties["rotation"], "0", "{name}");
        }
        assert_eq!(go("1.13.2", BlockState::new("minecraft:oak_sign")).name, "minecraft:sign");
        assert_eq!(go("1.16.5", BlockState::new("minecraft:water_cauldron").with("level", "2")), BlockState::new("minecraft:cauldron").with("level", "2"));
        // What stood in water leaves the water.
        let coral = BlockState::new("minecraft:tube_coral_fan").with("waterlogged", "true");
        assert_eq!((go("1.12.2", coral.clone()).name.as_str(), go("1.12.2", coral.with("waterlogged", "false")).is_air()), ("minecraft:water", true));
    }

    #[test]
    fn a_chunk_that_keeps_its_version_keeps_its_form() {
        let map = ReplacementMap::default();
        let t = JavaTarget::for_version(mctk_registry::builtin::java("26.3").unwrap()).unwrap();
        let ctx = Ctx { target: &t, map: &map, data_version: t.data_version().unwrap(), to_form: t.form, tiles: true, mobs: true, ticks: true, depth: Default::default(), min_dv: 0 };
        // A log that stands, from a chunk of this version. Also whether it says so, as every state does by name.
        let go = |dv: i32, style: PaletteStyle| {
            let log = PalettedContainer::filled(BlockState::new("minecraft:oak_log").with("axis", "y"), 4096);
            let section = mctk_java::Section::new(0, Some(BlockStorage::Palette(log)), None);
            let chunk = Chunk::new_modern(0, 0, dv, style, Compound::new(), vec![section]);
            let Converted::Done(out, _) = convert_chunk(chunk.to_nbt(), &ctx, None, &mut JavaReport::default()).unwrap() else { panic!() };
            let back = Chunk::from_nbt(out).unwrap();
            let Some(BlockStorage::Palette(p)) = &back.sections[0].blocks else { panic!() };
            (back.data_version.unwrap(), back.palette_style, p.palette[0].properties.contains_key("axis"))
        };
        assert_eq!(go(4325, PaletteStyle::NameProperties), (4325, PaletteStyle::NameProperties, true));
        assert_eq!(go(3465, PaletteStyle::NameProperties), (5023, PaletteStyle::IdString, false));
        // (One of 26.1 has them by `Name` and `Properties`. Those this program wrote there by their bare names are put right.)
        for style in [PaletteStyle::NameProperties, PaletteStyle::IdString] {
            assert_eq!(go(4786, style), (4786, PaletteStyle::NameProperties, true));
        }
        for own in [5010, 5023] {
            assert_eq!(go(own, PaletteStyle::IdString), (own, PaletteStyle::IdString, false));
        }
    }

    /// A sign with a command goes on running it in 26.3, where it has to say that it may. One of 26.3 that may not still may not.
    #[test]
    fn signs_go_on_doing_what_they_say() {
        let of = |fields: Vec<(&str, Tag)>| fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Compound>();
        let map = ReplacementMap::default();
        let may = |from: i32, version: &str| {
            let t = JavaTarget::for_version(mctk_registry::builtin::java(version).unwrap()).unwrap();
            let ctx = Ctx { target: &t, map: &map, data_version: t.data_version().unwrap(), to_form: t.form, tiles: true, mobs: true, ticks: true, depth: Default::default(), min_dv: 0 };
            let tiles = ["sign", "hanging_sign", "chest"].map(|id| Tag::Compound(of(vec![("id", Tag::String(format!("minecraft:{id}"))), ("x", Tag::Int(1)), ("y", Tag::Int(5)), ("z", Tag::Int(1))])));
            let fields = of(vec![("block_entities", Tag::List(List::from_tags(TagType::Compound, tiles.to_vec()).unwrap()))]);
            let chunk = Chunk::new_modern(0, 0, from, style_of(from), fields, vec![]);
            let Converted::Done(out, _) = convert_chunk(chunk.to_nbt(), &ctx, None, &mut JavaReport::default()).unwrap() else { panic!() };
            let all = out.tag.get("block_entities").and_then(Tag::as_list).unwrap();
            all.iter().map(|b| b.get("allow_op_features").and_then(Tag::as_i64)).collect::<Vec<_>>()
        };
        assert_eq!(may(3465, "26.3"), [Some(1), Some(1), None]);
        assert_eq!(may(4189, "26.3"), [Some(1), Some(1), None]);
        for (from, version) in [(5023, "26.3"), (4325, "26.3"), (3465, "26.2"), (3465, "1.20.4")] {
            assert_eq!(may(from, version), [None; 3], "{from} to {version}");
        }
    }

    /// The first version that reads a block by its bare name is 26.3. For 26.1 and 26.2 all blocks are written with `Name`, also those that
    /// mobs hold, and the folders are those of today.
    #[test]
    fn blocks_are_said_as_the_version_reads_them() {
        let of = |fields: Vec<(&str, Tag)>| fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Compound>();
        let text = |t: &str| Tag::String(t.into());
        let block = |name: &str| Tag::Compound(of(vec![("Name", text(name))]));
        for (version, by_name) in [("1.21.5", true), ("26.1", true), ("26.1.2", true), ("26.2", true), ("26.3", false)] {
            let t = JavaTarget::for_version(mctk_registry::builtin::java(version).unwrap()).unwrap();
            assert_eq!((t.palette_style == PaletteStyle::NameProperties, t.is_modern()), (by_name, version != "1.21.5"), "{version}");
            let map = ReplacementMap::default();
            let ctx = Ctx { target: &t, map: &map, data_version: t.data_version().unwrap(), to_form: t.form, tiles: true, mobs: true, ticks: true, depth: Default::default(), min_dv: 0 };
            let sand = of(vec![("id", text("minecraft:falling_block")), ("BlockState", block("minecraft:sand"))]);
            let enderman = of(vec![("id", text("minecraft:enderman")), ("carriedBlockState", block("minecraft:dirt"))]);
            let mobs = Tag::List(List::from_tags(TagType::Compound, vec![Tag::Compound(sand), Tag::Compound(enderman)]).unwrap());
            let log = PalettedContainer::filled(BlockState::new("minecraft:oak_log").with("axis", "y"), 4096);
            let section = mctk_java::Section::new(0, Some(BlockStorage::Palette(log)), None);
            let chunk = Chunk::new_modern(0, 0, 3465, PaletteStyle::NameProperties, of(vec![("entities", mobs)]), vec![section]);
            let Converted::Done(out, _) = convert_chunk(chunk.to_nbt(), &ctx, None, &mut JavaReport::default()).unwrap() else { panic!() };
            let sections = out.tag.get("sections").and_then(Tag::as_list).unwrap();
            let entry = sections.get(0).and_then(|s| s.get("block_states")?.get("palette")?.as_list()?.get(0).cloned()).unwrap();
            let named = Tag::Compound(of(vec![("Name", text("minecraft:oak_log")), ("Properties", Tag::Compound(of(vec![("axis", text("y"))])))]));
            assert_eq!(entry, if by_name { named } else { text("minecraft:oak_log") }, "{version}");
            let held: Vec<Tag> = out.tag.get("entities").and_then(Tag::as_list).unwrap().iter().filter_map(|e| e.get("BlockState").or_else(|| e.get("carriedBlockState")).cloned()).collect();
            let said = |name: &str| if by_name { block(name) } else { text(name) };
            assert_eq!(held, [said("minecraft:sand"), said("minecraft:dirt")], "{version}");
        }
    }

    #[test]
    fn spawners_since_1_18_keep_their_wrapper() {
        let map = ReplacementMap::default();
        let of = |fields: Vec<(&str, Tag)>| fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Compound>();
        let go = |from: i32, version: &str| {
            let t = JavaTarget::for_version(mctk_registry::builtin::java(version).unwrap()).unwrap();
            let ctx = Ctx { target: &t, map: &map, data_version: t.data_version().unwrap(), to_form: t.form, tiles: true, mobs: true, ticks: true, depth: Default::default(), min_dv: 0 };
            let pig = of(vec![("entity", Tag::Compound(of(vec![("id", Tag::String("minecraft:pig".into()))])))]);
            let spawner = of(vec![("id", Tag::String("minecraft:mob_spawner".into())), ("x", Tag::Int(1)), ("y", Tag::Int(64)), ("z", Tag::Int(2)), ("SpawnData", Tag::Compound(pig))]);
            let fields = of(vec![("block_entities", Tag::List(List::from_tags(TagType::Compound, vec![Tag::Compound(spawner)]).unwrap()))]);
            let chunk = Chunk::new_modern(0, 0, from, PaletteStyle::NameProperties, fields, Vec::new());
            let Converted::Done(out, _) = convert_chunk(chunk.to_nbt(), &ctx, None, &mut JavaReport::default()).unwrap() else { panic!() };
            let tiles = out.tag.get("block_entities").or_else(|| out.tag.get("Level")?.get("TileEntities")).and_then(Tag::as_list).unwrap();
            let data = tiles.get(0).and_then(|t| t.get("SpawnData")).cloned().unwrap();
            (data.get("entity").is_some(), data.get("entity").unwrap_or(&data).get("id").and_then(Tag::as_str).map(str::to_string))
        };
        let pig = Some("minecraft:pig".to_string());
        for from in [2860, 2865, 2975, 3465] {
            assert_eq!(go(from, "1.20.1"), (true, pig.clone()), "{from}");
        }
        assert_eq!(go(3465, "1.17.1"), (false, pig));
    }

    #[test]
    fn mobs_inside_a_chunk_since_1_18_are_kept() {
        let map = ReplacementMap::default();
        let t = JavaTarget::for_version(mctk_registry::builtin::java("1.16.5").unwrap()).unwrap();
        let ctx = Ctx { target: &t, map: &map, data_version: t.data_version().unwrap(), to_form: t.form, tiles: true, mobs: true, ticks: true, depth: crate::depth::DepthMode::Raise, min_dv: 0 };
        let at = List::from_tags(TagType::Double, vec![Tag::Double(1.0), Tag::Double(-20.0), Tag::Double(2.0)]).unwrap();
        let cow = Compound::from([("id".to_string(), Tag::String("minecraft:cow".into())), ("Pos".to_string(), Tag::List(at))]);
        let fields = Compound::from([("entities".to_string(), Tag::List(List::from_tags(TagType::Compound, vec![Tag::Compound(cow)]).unwrap()))]);
        let stone = BlockStorage::Palette(PalettedContainer::filled(BlockState::new("minecraft:stone"), 4096));
        let chunk = Chunk::new_modern(0, 0, 3465, PaletteStyle::NameProperties, fields, vec![mctk_java::Section::new(-1, Some(stone), None)]);
        let Converted::Done(out, _) = convert_chunk(chunk.to_nbt(), &ctx, None, &mut JavaReport::default()).unwrap() else { panic!() };
        let mobs = out.tag.get("Level").and_then(|l| l.get("Entities")).and_then(Tag::as_list).unwrap();
        let mob = |e: &Tag| (e.get("id").and_then(Tag::as_str).unwrap().to_string(), e.get("Pos").and_then(Tag::as_list).and_then(|l| l.get(1)?.as_f64()).unwrap());
        assert_eq!(mobs.iter().map(mob).collect::<Vec<_>>(), [("minecraft:cow".to_string(), 44.0)]);
    }

    #[test]
    fn mobs_of_chunks_of_two_ages_end_up_in_one_file() {
        let dir = std::env::temp_dir().join(format!("mctk-two-ages-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (src, out) = (dir.join("src"), dir.join("out"));
        let pos = mctk_anvil::ChunkPos::new(0, 0).region();
        let file = |dir: &Path, version: i32, mobs: &[(&str, i32)], chunks: [usize; 2]| {
            let mut builder = RegionBuilder::new();
            for x in chunks {
                let mob = |(name, id): &(&str, i32)| {
                    let at = List::from_tags(TagType::Double, vec![Tag::Double(1.0), Tag::Double(-20.0), Tag::Double(2.0)]).unwrap();
                    Tag::Compound(Compound::from([("id".to_string(), Tag::String(name.to_string())), ("Pos".to_string(), Tag::List(at)), ("UUID".to_string(), Tag::IntArray(vec![0, 0, 0, *id]))]))
                };
                let root = Compound::from([
                    ("DataVersion".to_string(), Tag::Int(version)),
                    ("Position".to_string(), Tag::IntArray(vec![x as i32, 0])),
                    ("Entities".to_string(), Tag::List(List::from_tags(TagType::Compound, mobs.iter().map(mob).collect()).unwrap())),
                ]);
                builder.set(x, 0, Some(RawChunk::encode(&NamedTag { name: String::new(), tag: Tag::Compound(root) }, ChunkCompression::Zlib, 0).unwrap()));
            }
            std::fs::create_dir_all(dir).unwrap();
            builder.write(dir, pos).unwrap();
        };
        // The cows were inside older chunks and are written already. The pigs come from the files of the newer ones, and one was left inside too.
        file(&out, 3465, &[("minecraft:cow", 1), ("minecraft:pig", 2)], [1, 3]);
        file(&src, 2975, &[("minecraft:pig", 2)], [2, 3]);
        let map = ReplacementMap::default();
        let t = JavaTarget::for_version(mctk_registry::builtin::java("1.20.1").unwrap()).unwrap();
        let ctx = Ctx { target: &t, map: &map, data_version: 3465, to_form: t.form, tiles: true, mobs: true, ticks: true, depth: Default::default(), min_dv: 0 };
        convert_entity_regions(&src, &out, &HashSet::from([pos.file_name()]), 64, &ctx, &mut JavaReport::default()).unwrap();
        let region = Region::open(out.join(pos.file_name())).unwrap();
        let read = |x: usize| {
            let chunk = region.raw_chunk(x, 0).unwrap().unwrap().nbt().unwrap();
            let mob = |e: &Tag| (e.get("id").and_then(Tag::as_str).unwrap().to_string(), e.get("Pos").and_then(Tag::as_list).and_then(|l| l.get(1)?.as_f64()).unwrap());
            (chunk.tag.get("DataVersion").and_then(Tag::as_i64).unwrap(), chunk.tag.get("Entities").and_then(Tag::as_list).unwrap().iter().map(mob).collect::<Vec<_>>())
        };
        let (cow, pig) = (|| ("minecraft:cow".to_string(), -20.0), |y: f64| ("minecraft:pig".to_string(), y));
        assert_eq!(read(1), (3465, vec![cow(), pig(-20.0)]));
        assert_eq!(read(2), (2975, vec![pig(44.0)]));
        assert_eq!(read(3), (2975, vec![pig(44.0), cow()]));
        drop(region);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_bed_of_the_newest_game_is_seen_in_the_older_ones() {
        let map = ReplacementMap::default();
        for (version, wanted) in [("1.20.1", 2), ("1.12.2", 2), ("1.11.2", 0), ("26.3", 0)] {
            let t = JavaTarget::for_version(mctk_registry::builtin::java(version).unwrap()).unwrap();
            let ctx = Ctx { target: &t, map: &map, data_version: t.data_version().unwrap(), to_form: t.form, tiles: true, mobs: true, ticks: true, depth: Default::default(), min_dv: 0 };
            let mut blocks = PalettedContainer::filled(BlockState::air(), 4096);
            let half = |part: &str| BlockState::new("minecraft:blue_bed").with("facing", "north").with("occupied", "false").with("part", part);
            blocks.set(mctk_java::block_index(3, 5, 9), half("foot"));
            blocks.set(mctk_java::block_index(3, 5, 8), half("head"));
            let section = mctk_java::Section::new(4, Some(BlockStorage::Palette(blocks)), None);
            let chunk = Chunk::new_modern(-2, 1, 5023, PaletteStyle::IdString, Compound::new(), vec![section]);
            let Converted::Done(out, _) = convert_chunk(chunk.to_nbt(), &ctx, None, &mut JavaReport::default()).unwrap() else { panic!() };
            let tiles = out.tag.get("block_entities").or_else(|| out.tag.get("Level")?.get("TileEntities")).and_then(Tag::as_list);
            let beds: Vec<_> = tiles.into_iter().flat_map(List::iter).map(|t| ["x", "y", "z"].map(|k| t.get(k).and_then(Tag::as_i64).unwrap())).collect();
            assert_eq!(beds.len(), wanted, "{version}");
            assert!(wanted == 0 || beds == [[-29, 69, 24], [-29, 69, 25]], "{version}: {beds:?}");
            if version == "1.12.2" {
                let color = tiles.and_then(|l| l.get(0)).and_then(|t| t.get("color")).and_then(Tag::as_i64);
                assert_eq!(color, Some(11));
            }
        }
    }

    #[test]
    fn replaced_blocks_merge_into_one_palette_entry_and_are_reported() {
        let t = target();
        let map = ReplacementMap::default();
        let ctx = Ctx { target: &t, map: &map, data_version: 3465, to_form: Form::Classic, tiles: true, mobs: true, ticks: true, depth: Default::default(), min_dv: 0 };

        // Palette: air, short_grass (renamed to grass), grass (already target name).
        let mut container = PalettedContainer::filled(BlockState::air(), 4096);
        container.palette.push(BlockState::new("minecraft:short_grass"));
        container.palette.push(BlockState::new("minecraft:grass"));
        container.indices[0] = 1;
        container.indices[1] = 1;
        container.indices[2] = 2;
        let section = mctk_java::Section::new(0, Some(BlockStorage::Palette(container)), None);
        let chunk = Chunk::new_modern(
            0,
            0,
            5023,
            PaletteStyle::IdString,
            mctk_nbt::Compound::new(),
            vec![section],
        );
        let mut report = JavaReport::default();
        let Converted::Done(out, _) = convert_chunk(chunk.to_nbt(), &ctx, None, &mut report).unwrap() else {
            panic!("chunk should convert")
        };
        assert_eq!(report.replaced["minecraft:short_grass"].blocks, 2);
        assert_eq!(report.replaced["minecraft:short_grass"].to, "minecraft:grass");
        assert_eq!(out.tag.get("DataVersion").and_then(Tag::as_i64), Some(3465));
        assert_eq!(out.tag.get("isLightOn").and_then(Tag::as_i64), Some(0));

        let back = Chunk::from_nbt(out).unwrap();
        let Some(BlockStorage::Palette(p)) = &back.sections[0].blocks else { panic!() };
        // short_grass and grass collapsed into one palette entry: air + grass.
        assert_eq!(p.palette.len(), 2);
        assert_eq!(p.indices[0], p.indices[2]);
        assert_eq!(back.palette_style, PaletteStyle::NameProperties);
    }
}
