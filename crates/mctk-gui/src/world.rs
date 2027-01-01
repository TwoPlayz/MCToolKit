//! Top-down map rendering; edition detection and chunk lists come from `mctk-world`.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use mctk_anvil::{Region, RegionPos};
use mctk_bedrock::{BedrockWorld, ChunkTag, Key, SubChunk, SubChunkBody};
use mctk_console::{ConsoleChunk, console_block_index};
use mctk_nbt::Tag;
use mctk_java::{BlockStorage, Chunk, JavaWorld};
#[cfg(test)]
pub use mctk_world::detect;
pub use mctk_world::Edition;

use crate::tile_cache::Shards;

mod top_blocks;
#[cfg(test)]
pub(crate) use top_blocks::tests as made_chunks;
pub(crate) use top_blocks::{Known, MOST_KNOWN};

/// Approximate map color for a block name (no game textures are used).
pub fn block_color(name: &str) -> [u8; 3] {
    let n = name.trim_start_matches("minecraft:");
    const TABLE: &[(&str, [u8; 3])] = &[
        ("water", [63, 118, 228]),
        ("dried_kelp", [50, 58, 38]),
        ("kelp", [63, 118, 228]),
        ("seagrass", [63, 118, 228]),
        ("lava", [207, 92, 15]),
        ("magma", [140, 60, 20]),
        ("grass_block", [124, 189, 107]),
        ("short_grass", [110, 170, 90]),
        ("tall_grass", [110, 170, 90]),
        ("fern", [100, 160, 80]),
        ("moss", [90, 130, 50]),
        ("leaves", [60, 140, 50]),
        ("vine", [60, 130, 40]),
        ("lily_pad", [50, 130, 50]),
        ("mycelium", [111, 99, 105]),
        ("podzol", [122, 87, 48]),
        ("red_sand", [190, 102, 33]),
        ("sandstone", [216, 203, 155]),
        ("sand", [219, 207, 163]),
        ("gravel", [136, 126, 126]),
        ("powder_snow", [248, 253, 253]),
        ("snow", [249, 254, 254]),
        ("packed_ice", [140, 180, 250]),
        ("ice", [160, 190, 255]),
        ("clay", [160, 166, 179]),
        ("mud", [60, 57, 60]),
        ("terracotta", [152, 94, 67]),
        ("dirt", [134, 96, 67]),
        ("farmland", [110, 75, 45]),
        ("_log", [102, 81, 51]),
        ("_wood", [102, 81, 51]),
        ("planks", [162, 130, 78]),
        ("cactus", [85, 127, 43]),
        ("pumpkin", [198, 118, 24]),
        ("melon", [111, 145, 30]),
        ("netherrack", [111, 54, 52]),
        ("nylium", [130, 30, 30]),
        ("soul_sand", [81, 62, 50]),
        ("soul_soil", [81, 62, 50]),
        ("basalt", [80, 80, 85]),
        ("blackstone", [42, 36, 41]),
        ("end_stone", [219, 222, 158]),
        ("obsidian", [20, 18, 30]),
        ("bedrock", [85, 85, 85]),
        ("deepslate", [80, 80, 82]),
        ("tuff", [108, 109, 102]),
        ("calcite", [223, 224, 220]),
        ("granite", [149, 103, 85]),
        ("diorite", [188, 188, 188]),
        ("andesite", [136, 136, 136]),
        ("stone", [125, 125, 125]),
        ("cobblestone", [122, 122, 122]),
        ("ore", [130, 130, 130]),
        ("flower", [200, 80, 120]),
        ("poppy", [200, 40, 40]),
        ("dandelion", [230, 210, 40]),
        ("glass", [200, 220, 230]),
        ("wool", [220, 220, 220]),
        ("concrete", [180, 180, 180]),
        ("brick", [150, 97, 83]),
    ];
    TABLE
        .iter()
        .find(|(k, _)| n.contains(k))
        .map(|(_, c)| *c)
        .unwrap_or_else(|| {
            // Stable muted color for anything else.
            let h = n
                .bytes()
                .fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
            [
                90 + (h % 90) as u8,
                90 + (h / 90 % 90) as u8,
                90 + (h / 8100 % 90) as u8,
            ]
        })
}

/// Names for the common pre-1.13 numeric ids (console and old Java chunks).
pub(crate) fn legacy_name(id: u16) -> &'static str {
    match id {
        1 => "stone",
        2 => "grass_block",
        3 => "dirt",
        4 => "cobblestone",
        5 => "planks",
        7 => "bedrock",
        // Flowing water and lava (8, 10), level not known: drawn as flowing halfway.
        8 => "water#4",
        9 => "water",
        10 => "lava#4",
        11 => "lava",
        12 => "sand",
        13 => "gravel",
        14..=16 | 21 | 56 | 73 | 129 => "ore",
        17 | 162 => "_log",
        18 | 161 => "leaves",
        20 => "glass",
        24 => "sandstone",
        31 => "short_grass",
        32 => "dead_bush",
        35 => "wool",
        37 | 38 | 175 => "flower",
        45 => "brick",
        49 => "obsidian",
        78 | 80 => "snow",
        79 => "ice",
        81 => "cactus",
        82 => "clay",
        86 => "pumpkin",
        87 => "netherrack",
        88 => "soul_sand",
        110 => "mycelium",
        111 => "lily_pad",
        121 => "end_stone",
        159 | 172 => "terracotta",
        174 => "packed_ice",
        _ => "unknown",
    }
}

/// What kind of thing a block is for the map: ground, something that grows on it (shown over the
/// ground beneath), leaves (which are see-through), or water.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Solid,
    Plant,
    Leaves,
    Water,
}

/// A block name worked out once: its number on the map, its color and its kind.
#[derive(Clone, Copy)]
struct Resolved {
    id: u16,
    rgb: [u8; 3],
    kind: Kind,
    cover: f32,
    /// Water itself (a source or flowing), not something growing in it.
    liquid: bool,
}

/// One block column of a chunk as the map sees it: the color, how high it is, how deep the water
/// over it is, the block it shows and (for a plant or leaves) the ground showing through below.
#[derive(Clone, Copy)]
struct Column {
    rgb: [u8; 3],
    y: i32,
    water: i32,
    /// The block drawn at the bottom: the top block, or the ground under a plant or leaves.
    base: u16,
    /// A plant or leaves drawn over `base`; 0 when there is none.
    over: u16,
    /// The height of `base` (the ground, or the bottom under water) and of `over`.
    gy: i32,
    oy: i32,
}

/// Names of the blocks on the map, shared by every chunk drawn; id 0 is "nothing here".
static NAMES: std::sync::LazyLock<Mutex<(Vec<String>, std::collections::HashMap<String, u16>)>> =
    std::sync::LazyLock::new(|| Mutex::new((Vec::new(), std::collections::HashMap::new())));

/// The number a block name is known by on the map (the same name always gets the same number).
pub(crate) fn intern(name: &str) -> u16 {
    let n = name.trim_start_matches("minecraft:");
    let mut g = NAMES.lock().expect("block names");
    if let Some(i) = g.1.get(n) {
        return *i;
    }
    g.0.push(n.to_string());
    let id = g.0.len() as u16;
    g.1.insert(n.to_string(), id);
    id
}

/// Every block name and biome name given a number so far, in number order (the first is number 1).
pub(crate) fn name_tables() -> (Vec<String>, Vec<String>) {
    let blocks = NAMES.lock().map(|g| g.0.clone()).unwrap_or_default();
    let biomes = BIOME_NAMES.lock().map(|g| g.0.clone()).unwrap_or_default();
    (blocks, biomes)
}

/// The block name a map number stands for.
pub fn block_name(id: u16) -> Option<String> {
    let g = NAMES.lock().ok()?;
    g.0.get((id as usize).checked_sub(1)?).cloned()
}

/// The block states (`facing=east,half=bottom`) of numbers given out by [`intern_state`].
static STATES: std::sync::LazyLock<Mutex<std::collections::HashMap<u16, std::sync::Arc<str>>>> = std::sync::LazyLock::new(Default::default);

/// The number for a block name with its full block state (`props` as `key=value` pairs joined
/// by commas, in any order): a number of its own, whose [`block_name`] is `name` as usual and
/// whose [`block_props`] are the state. For the 3D view, which draws every state as the game does.
/// (Once numbers run short, the name alone.)
pub(crate) fn intern_state(name: &str, props: &str) -> u16 {
    if props.is_empty() {
        return intern(name);
    }
    let n = name.trim_start_matches("minecraft:");
    let key = format!("{n}\u{1}{props}");
    let mut g = NAMES.lock().expect("block names");
    if let Some(i) = g.1.get(&key) {
        return *i;
    }
    if g.0.len() >= 64_000 {
        drop(g);
        return intern(name);
    }
    g.0.push(n.to_string());
    let id = g.0.len() as u16;
    g.1.insert(key, id);
    drop(g);
    STATES.lock().expect("block states").insert(id, props.into());
    id
}

/// The block state a number was given with (see [`intern_state`]), if any.
pub(crate) fn block_props(id: u16) -> Option<std::sync::Arc<str>> {
    STATES.lock().ok()?.get(&id).cloned()
}

/// What the game multiplies a block's tinted faces by (0 to 1 a channel): its biome's grass or
/// leaf color, water's blue, redstone dust's red by its power, a stem's color by its age.
/// `name` is the map name (with the biome after `@` for grass and leaves).
pub(crate) fn block_tint(name: &str, props: &str) -> [f32; 3] {
    let n = name.trim_start_matches("minecraft:");
    let plain = bare(n);
    let biome = n.split_once('@').map(|(_, b)| b);
    let (grass, foliage) = biome.map_or(([145.0, 189.0, 89.0], [119.0, 171.0, 47.0]), biome_colors);
    let prop = |k: &str| props.split(',').find_map(|p| p.strip_prefix(k)?.strip_prefix('=')).and_then(|v| v.parse::<f32>().ok());
    let hex = |c: u32| [(c >> 16) as f32, ((c >> 8) & 255) as f32, (c & 255) as f32];
    let rgb = match plain {
        "birch_leaves" => hex(0x80A755),
        "spruce_leaves" => hex(0x619961),
        "lily_pad" => hex(0x208030),
        "water" | "flowing_water" | "water_cauldron" | "bubble_column" => {
            if biome.is_some_and(|b| b.contains("swamp")) { hex(0x617B64) } else { hex(0x3F76E4) }
        }
        "redstone_wire" => {
            let f = prop("power").unwrap_or(0.0) / 15.0;
            let r = if f > 0.0 { f * 0.6 + 0.4 } else { 0.3 };
            return [r, (f * f * 0.7 - 0.5).max(0.0), (f * f * 0.6 - 0.7).max(0.0)];
        }
        "melon_stem" | "pumpkin_stem" => {
            let a = prop("age").unwrap_or(0.0);
            [a * 32.0, 255.0 - a * 8.0, a * 4.0]
        }
        "attached_melon_stem" | "attached_pumpkin_stem" => hex(0xE0C71C),
        "oak_leaves" | "jungle_leaves" | "acacia_leaves" | "dark_oak_leaves" | "mangrove_leaves" | "vine" => foliage,
        "grass_block" | "short_grass" | "tall_grass" | "fern" | "large_fern" | "potted_fern" | "sugar_cane" | "bush" | "pink_petals" | "wildflowers" | "leaf_litter" => grass,
        // Only the blocks the game gives a color are tinted: a tinted face of any other (the
        // stonecutter's saw) is drawn as it is.
        _ => [255.0; 3],
    };
    rgb.map(|c| c / 255.0)
}

/// Whether a block grows on the ground rather than being the ground: flowers, grass, ferns...
pub(crate) fn is_plant(n: &str) -> bool {
    const EXACT: &[&str] = &[
        "short_grass", "tall_grass", "fern", "large_fern", "dead_bush", "vine", "lily_pad", "sugar_cane",
        "flower", "hanging_roots", "glow_lichen", "sweet_berry_bush", "brown_mushroom", "red_mushroom",
        "crimson_roots", "warped_roots", "nether_sprouts", "crimson_fungus", "warped_fungus",
        "spore_blossom", "pink_petals", "leaf_litter", "wildflowers", "bush", "firefly_bush",
        "cactus_flower", "torchflower", "pitcher_plant", "small_dripleaf", "poppy", "dandelion",
        "blue_orchid", "allium", "azure_bluet", "oxeye_daisy", "cornflower", "lily_of_the_valley",
        "wither_rose", "sunflower", "lilac", "rose_bush", "peony", "eyeblossom", "open_eyeblossom",
        "closed_eyeblossom", "seagrass_top", "fire", "snow_layer",
    ];
    EXACT.contains(&n) || n.ends_with("_sapling") || n.ends_with("_tulip") || n.starts_with("potted_")
}

/// A block name without its axis ("#x") or biome ("@swamp") suffix.
fn bare(n: &str) -> &str {
    n.split(['#', '@']).next().unwrap_or(n)
}

fn kind_of(name: &str) -> Kind {
    // A name may carry an axis ("oak_log#x" for a log lying along x): the kind is the block's.
    let n = bare(name.trim_start_matches("minecraft:"));
    if is_water(n) {
        Kind::Water
    } else if n.ends_with("_leaves") || n == "leaves" {
        Kind::Leaves
    } else if is_plant(n) {
        Kind::Plant
    } else {
        Kind::Solid
    }
}

thread_local! {
    /// Block names already worked out on this thread, so the shared tables are not touched for
    /// every column.
    static RESOLVED: std::cell::RefCell<std::collections::HashMap<String, Resolved>> = Default::default();
}

fn resolve(name: &str) -> Resolved {
    RESOLVED.with(|r| {
        let mut r = r.borrow_mut();
        if let Some(x) = r.get(name) {
            return *x;
        }
        let n = name.trim_start_matches("minecraft:");
        let kind = kind_of(n);
        let texture = texture_info(n.split('@').next().unwrap_or(n));
        // How much of its square a plant or leaves covers (the rest shows the ground).
        let cover = texture.map_or(if kind == Kind::Leaves { 0.8 } else { 0.3 }, |(_, c)| c);
        let liquid = matches!(bare(n), "water" | "flowing_water");
        let res = Resolved { id: intern(n), rgb: tinted_color(n, texture.map(|(c, _)| c)), kind, cover, liquid };
        r.insert(name.to_string(), res);
        res
    })
}

/// Works out a column from the blocks `each` reports from the top down (`each` calls the closure
/// with a name and a height for every block that is not air, and stops when it returns false).
/// A plant or leaves is shown over the ground beneath it; water over what is beneath, deeper
/// the more of it there is.
fn make_column(each: impl FnOnce(&mut dyn FnMut(&str, i32) -> bool)) -> Option<Column> {
    build_column(|visit| {
        each(&mut |name, y| {
            // Blocks that cannot be seen (barriers, light blocks, structure voids) are left out, as
            // the game shows them: a world floored with them reads as the void it looks like.
            let bare = name.trim_start_matches("minecraft:");
            let bare = bare.split(['#', '@', '[']).next().unwrap_or(bare);
            if matches!(bare, "barrier" | "light" | "structure_void" | "air" | "cave_air" | "void_air" | "moving_piston") {
                return true;
            }
            visit(resolve(name), y)
        })
    })
}

/// Whether a block name is one the map leaves out (see [`make_column`]).
fn hidden_block(name: &str) -> bool {
    let bare = name.trim_start_matches("minecraft:");
    let bare = bare.split(['#', '@', '[']).next().unwrap_or(bare);
    matches!(bare, "barrier" | "light" | "structure_void" | "air" | "cave_air" | "void_air" | "moving_piston")
}

/// [`make_column`] over blocks already worked out (hidden ones are not reported at all).
fn build_column(each: impl FnOnce(&mut dyn FnMut(Resolved, i32) -> bool)) -> Option<Column> {
    let mut column = ColumnSoFar::default();
    each(&mut |r, y| column.add(r, y));
    column.done()
}

/// A column as far as it was looked at, from the top down.
#[derive(Default)]
struct ColumnSoFar {
    top: Option<(Resolved, i32)>,
    ground: Option<(Resolved, i32)>,
    water: i32,
    below: i32,
}

impl ColumnSoFar {
    /// Adds the next block down that shows at all; false when nothing under it does any more.
    fn add(&mut self, r: Resolved, y: i32) -> bool {
        let Some((t, _)) = self.top else {
            self.top = Some((r, y));
            if r.kind == Kind::Water {
                self.water = 1;
            }
            return r.kind != Kind::Solid;
        };
        self.below += 1;
        if t.kind == Kind::Water {
            if r.kind == Kind::Water && self.water < 80 {
                self.water += 1;
                return true;
            }
            // What is under the water shows through it.
            if r.kind != Kind::Water {
                self.ground = Some((r, y));
            }
            return false;
        }
        if matches!(r.kind, Kind::Plant | Kind::Leaves) {
            return self.below < 40;
        }
        self.ground = Some((r, y));
        false
    }

    fn done(self) -> Option<Column> {
        let (t, y) = self.top?;
        Some(match (t.kind, self.ground) {
            (Kind::Plant | Kind::Leaves, Some((g, gy))) => {
                // Leaves hide most of what is under them; a flower only a little.
                let k = t.cover.clamp(0.1, 0.9);
                let rgb = [0, 1, 2].map(|i| (g.rgb[i] as f32 * (1.0 - k) + t.rgb[i] as f32 * k) as u8);
                // A flower does not change the lie of the land; a canopy stands a little above it.
                let relief = if t.kind == Kind::Leaves { gy + 3 } else { gy };
                Column { rgb, y: relief, water: 0, base: g.id, over: t.id, gy, oy: y }
            }
            // Water is always drawn as water (even over kelp), deeper the more of it there is.
            (Kind::Water, g) => {
                let gy = g.map_or(y - self.water, |(_, gy)| gy);
                // The water block itself (a source, or flowing at some level); kelp and the like
                // under the surface are drawn as water.
                static WATER: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
                let base = if t.liquid { t.id } else { *WATER.get_or_init(|| intern("water")) };
                Column { rgb: g.map_or(t.rgb, |(g, _)| g.rgb), y, water: self.water, base, over: 0, gy, oy: y }
            }
            _ => Column { rgb: t.rgb, y, water: 0, base: t.id, over: 0, gy: y, oy: y },
        })
    }
}

/// A drawn chunk: its pixels (lit as far as the chunk itself allows, for showing while the rest is
/// still being drawn) and what is needed to light it properly and to draw it in detail. (All in one piece: the window
/// lets go of thousands of these as they come in, and with a list for each part that took it a quarter of the time.)
#[derive(Clone)]
#[cfg_attr(test, derive(PartialEq))]
pub struct Painted {
    /// 16 x 16 RGBA.
    pub px: [u8; 1024],
    /// The block at the bottom of each column, and the plant or leaves over it (0 for none).
    pub base: [u16; 256],
    pub over: [u16; 256],
    /// The unlit color of each column (RGB), its height for lighting, and its water depth.
    pub albedo: [u8; 768],
    pub y: [i16; 256],
    pub water: [u8; 256],
    /// The height of the ground block, of the plant or leaves over it (see [`MapImage`]), and the
    /// biome the column stands in (see [`biome_name`]; 0 when the save does not say).
    pub ground: [i16; 256],
    pub top: [i16; 256],
    pub biome: [u16; 256],
}

impl Painted {
    /// One with nothing drawn in it.
    pub fn empty() -> Box<Painted> {
        Box::new(Painted { px: [0; 1024], base: [0; 256], over: [0; 256], albedo: [0; 768], y: [0; 256], water: [0; 256], ground: [0; 256], top: [0; 256], biome: [0; 256] })
    }
}

/// Names of the biomes on the map, as for blocks; id 0 is "not known".
static BIOME_NAMES: std::sync::LazyLock<Mutex<(Vec<String>, std::collections::HashMap<String, u16>)>> =
    std::sync::LazyLock::new(|| Mutex::new((Vec::new(), std::collections::HashMap::new())));

thread_local! {
    static BIOME_CACHE: std::cell::RefCell<std::collections::HashMap<String, u16>> = Default::default();
}

/// The number a biome name is known by on the map.
pub(crate) fn intern_biome(name: &str) -> u16 {
    let n = name.trim_start_matches("minecraft:");
    BIOME_CACHE.with(|c| {
        if let Some(i) = c.borrow().get(n) {
            return *i;
        }
        let id = {
            let mut g = BIOME_NAMES.lock().expect("biome names");
            match g.1.get(n) {
                Some(i) => *i,
                None => {
                    g.0.push(n.to_string());
                    let id = g.0.len() as u16;
                    g.1.insert(n.to_string(), id);
                    id
                }
            }
        };
        c.borrow_mut().insert(n.to_string(), id);
        id
    })
}

/// The number a biome name is known by on the map (for patching the picture after biome edits).
pub(crate) fn map_biome(name: &str) -> u16 {
    intern_biome(name)
}

/// The biome name a map number stands for (without "minecraft:").
pub fn biome_name(id: u16) -> Option<String> {
    let g = BIOME_NAMES.lock().ok()?;
    g.0.get((id as usize).checked_sub(1)?).cloned()
}

/// Biome names by numeric id: Bedrock's own where known, else the legacy (console and pre-1.13
/// Java) numbering, which Bedrock kept for the older biomes.
fn numeric_biome(id: i32) -> Option<&'static str> {
    static TABLE: std::sync::LazyLock<std::collections::HashMap<i32, &'static str>> = std::sync::LazyLock::new(|| {
        let mut m = std::collections::HashMap::new();
        for l in mctk_registry::builtin::legacy_biomes_text().lines().filter(|l| !l.starts_with('#')) {
            if let Some((id, name)) = l.split_once('\t') {
                if let Ok(id) = id.trim().parse() {
                    m.insert(id, name.trim());
                }
            }
        }
        for (name, id) in mctk_registry::builtin::bedrock_biome_ids("1.26.61.1") {
            m.insert(id, name);
        }
        m
    });
    TABLE.get(&id).copied()
}

/// The color of a column once lit. Ground is lit from the north-west, as on a vanilla map: lighter
/// where it is higher than the columns north and west of it, darker where lower, and a touch
/// lighter the higher it is. Water goes from clear shallows to deep blue and is not lit by slope.
/// `soften` (1 for single blocks) weakens the slope when each column stands for several.
pub fn lit(albedo: [u8; 3], y: i32, water: i32, north: Option<i32>, west: Option<i32>, soften: f32) -> [u8; 3] {
    if water > 0 {
        // Water of the color its depth gives over the bottom, which shows more the shallower it is.
        let t = (water as f32 / 24.0).clamp(0.0, 1.0);
        let (shallow, deep) = ([70.0, 120.0, 225.0], [24.0, 46.0, 128.0]);
        let opaque = 0.4 + 0.55 * (1.0 - (-(water as f32) / 7.0).exp());
        return [0, 1, 2].map(|k| {
            let w = shallow[k] + (deep[k] - shallow[k]) * t;
            (w * opaque + albedo[k] as f32 * 0.8 * (1.0 - opaque)) as u8
        });
    }
    let d = 0.6 * north.map_or(0, |n| y - n) as f32 + 0.4 * west.map_or(0, |w| y - w) as f32;
    let light = 1.0 + (d * soften).clamp(-5.0, 5.0) * 0.09 + ((y as f32 - 62.0) / 220.0).clamp(-0.22, 0.3);
    albedo.map(|c| (c as f32 * light).clamp(0.0, 255.0) as u8)
}

/// The chunk's 16 x 16 columns made into a [`Painted`].
/// `biome_at(x, z, y)` gives the biome number at a column's surface.
fn paint(cols: &[Option<Column>; 256], mut biome_at: impl FnMut(usize, usize, i32) -> u16) -> Box<Painted> {
    let mut p = Painted::empty();
    for z in 0..16 {
        for x in 0..16 {
            let Some(c) = cols[z * 16 + x] else { continue };
            let n = (z > 0).then(|| cols[(z - 1) * 16 + x]).flatten().map(|c| c.y);
            let w = (x > 0).then(|| cols[z * 16 + x - 1]).flatten().map(|c| c.y);
            let rgb = lit(c.rgb, c.y, c.water, n, w, 1.0);
            let k = z * 16 + x;
            p.px[k * 4..k * 4 + 3].copy_from_slice(&rgb);
            p.px[k * 4 + 3] = 255;
            p.base[k] = c.base;
            p.over[k] = c.over;
            p.albedo[k * 3..k * 3 + 3].copy_from_slice(&c.rgb);
            p.y[k] = c.y.clamp(-32768, 32767) as i16;
            p.water[k] = c.water.clamp(0, 255) as u8;
            p.ground[k] = c.gy.clamp(-32768, 32767) as i16;
            p.top[k] = c.oy.clamp(-32768, 32767) as i16;
            // The biome where the column meets the air (the surface of water, the ground of land).
            p.biome[k] = biome_at(x, z, if c.water > 0 { c.y } else { c.gy });
        }
    }
    p
}
/// The average color of a block's texture in the resource pack, if the pack has one. Worked
/// out once per name. (While a world comes in, a dozen threads want the same ones at the same time: when each worked out all of
/// them for itself, it took them longer than to read the chunks.)
fn texture_info(name: &str) -> Option<([u8; 3], f32)> {
    type Averages = Arc<crate::models::Once<String, Option<([u8; 3], f32)>>>;
    /// The folder of the pack, and a file of it if it is there.
    type Pack = (Option<std::path::PathBuf>, Option<std::path::PathBuf>);
    static CACHE: std::sync::LazyLock<Mutex<(Pack, Averages)>> = std::sync::LazyLock::new(Default::default);
    let folder = crate::assets::root();
    {
        let cache = CACHE.lock().ok()?;
        // (What came out of a texture stays right while the folder is the same. Whether the pack is there is looked up on
        // the disk: done for every block on every thread, it took a fifth of the time a map needs to be drawn.)
        if let Some(found @ Some(_)) = cache.1.known(name).filter(|_| cache.0.0 == folder) {
            return found;
        }
    }
    let pack = (folder, crate::icons::pack_texture("block/stone.png"));
    let averages = {
        let mut cache = CACHE.lock().ok()?;
        if cache.0 != pack {
            *cache = (pack, Averages::default());
        }
        cache.1.clone()
    };
    averages.get(name, || average_of(name))
}

/// See [`texture_info`].
fn average_of(name: &str) -> Option<([u8; 3], f32)> {
    // "oak_log#x": a block on its side, seen from above as its side texture.
    let (base, sided) = name.split_once('#').map_or((name, false), |(b, _)| (b, true));
    texture_files(base, sided)
        .iter()
        .find_map(|f| crate::icons::pack_texture(f))
        .and_then(|f| image::open(f).ok())
        .and_then(|img| {
            let img = img.to_rgba8();
            let (mut sum, mut n) = ([0u64; 3], 0u64);
            for p in img.pixels().filter(|p| p[3] > 128) {
                for k in 0..3 {
                    sum[k] += p[k] as u64;
                }
                n += 1;
            }
            let cover = n as f32 / img.pixels().len().max(1) as f32;
            (n > 0).then(|| ([0, 1, 2].map(|k| (sum[k] / n) as u8), cover))
        })
}

/// The pack files a block's top might be drawn from, best first (a block on its side shows its
/// side; stairs, slabs and the like show the block they are made of).
pub fn texture_files(base: &str, sided: bool) -> Vec<String> {
    let mut f = Vec::new();
    let mut add = |n: String| f.push(format!("block/{n}.png"));
    if sided {
        add(base.to_string());
        add(format!("{base}_side"));
        return f;
    }
    for suffix in ["_top", "", "_still", "_side", "_front", "_0"] {
        add(format!("{base}{suffix}"));
    }
    // Blocks whose picture is filed under another name.
    match base {
        "magma_block" => add("magma".into()),
        "chest" | "trapped_chest" | "ender_chest" | "barrel" => add("oak_planks".into()),
        _ => {}
    }
    for suffix in ["_stage3", "_up_tip", "_log", "_log_lit", "_planks", "_bottom"] {
        add(format!("{base}{suffix}"));
    }
    for tail in ["_stairs", "_slab", "_wall", "_fence_gate", "_fence", "_button", "_pressure_plate", "_carpet", "_pane"] {
        if let Some(m) = base.strip_suffix(tail) {
            // Carpets are their wool.
            for n in [format!("{m}_top"), m.to_string(), format!("{m}_planks"), format!("{m}s"), format!("{m}_block"), format!("{m}_wool"), format!("{m}_side")] {
                add(n);
            }
        }
    }
    f
}

/// The average color of a block's texture, if the pack has one.
fn texture_average(name: &str) -> Option<[u8; 3]> {
    texture_info(name).map(|(c, _)| c)
}

/// The grass and foliage colors a biome gives (vanilla's, close enough for a map).
fn biome_colors(biome: &str) -> ([f32; 3], [f32; 3]) {
    let b = biome.trim_start_matches("minecraft:");
    let c = |g: u32, f: u32| ([(g >> 16) as f32, ((g >> 8) & 255) as f32, (g & 255) as f32], [(f >> 16) as f32, ((f >> 8) & 255) as f32, (f & 255) as f32]);
    if b.contains("dappled") { c(0xFF7D2D, 0xF0641E) }
    else if b.contains("mangrove") { c(0x8DB127, 0x8DB127) }
    else if b.contains("swamp") { c(0x6A7039, 0x6A7039) }
    else if b.contains("jungle") || b.contains("bamboo") { c(0x59C93C, 0x30BB0B) }
    else if b.contains("mushroom") { c(0x55C93F, 0x2BBB0F) }
    else if b.contains("wooded_badlands") || b.contains("eroded") || b.contains("badlands") { c(0x90814D, 0x9E814D) }
    else if b.contains("desert") || b.contains("savanna") { c(0xBFB755, 0xAEA42A) }
    else if b.contains("snowy") || b.contains("frozen") || b.contains("ice") || b.contains("grove") && !b.contains("cherry") || b.contains("cold") { c(0x80B497, 0x60A17B) }
    else if b.contains("cherry") { c(0xB6DB61, 0x9EDE36) }
    else if b.contains("pale_garden") { c(0x778272, 0x878D76) }
    else if b.contains("meadow") { c(0x83BB6D, 0x63A948) }
    else if b.contains("taiga") { c(0x86B783, 0x68A464) }
    else if b.contains("dark_forest") { c(0x507A32, 0x59AE30) }
    else if b.contains("birch") { c(0x88BB67, 0x6BA941) }
    else if b.contains("flower_forest") || b == "forest" { c(0x79C05A, 0x59AE30) }
    else if b.contains("windswept") || b.contains("hills") || b.contains("peaks") || b.contains("stony") || b.contains("gravelly") { c(0x8AB689, 0x6DA36B) }
    else if b.contains("ocean") || b.contains("river") || b.contains("beach") { c(0x8EB971, 0x71A74D) }
    else { c(0x91BD59, 0x77AB2F) }
}

/// The color the game tints grass with for a block's map name ("grass_block@plains"): its
/// biome's, or the plains' when the name gives none.
pub(crate) fn grass_color(name: &str) -> [f32; 3] {
    name.split_once('@').map_or([145.0, 189.0, 89.0], |(_, b)| biome_colors(b).0)
}

/// The color a block's top is drawn with: its texture's average when the pack has the texture
/// (tinted green for grass and leaves, which the pack draws gray), else a table's guess.
pub fn surface_color(name: &str) -> [u8; 3] {
    let n = name.trim_start_matches("minecraft:");
    tinted_color(n, texture_average(n.split('@').next().unwrap_or(n)))
}

/// [`surface_color`] of a block (without "minecraft:") whose texture's average is known.
fn tinted_color(n: &str, average: Option<[u8; 3]>) -> [u8; 3] {
    let plain = bare(n);
    let biome = n.split_once('@').map(|(_, b)| b);
    let tinted = plain == "grass_block"
        || plain.ends_with("grass") && !plain.ends_with("seagrass")
        || plain.ends_with("fern")
        || plain == "vine"
        || plain == "lily_pad"
        || matches!(plain, "oak_leaves" | "jungle_leaves" | "acacia_leaves" | "dark_oak_leaves" | "mangrove_leaves" | "birch_leaves" | "spruce_leaves" | "leaves");
    if let Some(t) = average {
        if tinted {
            // The pack draws these gray; the game multiplies them by the biome's color.
            let leaves = plain.ends_with("_leaves") || plain == "vine";
            let (g, f) = biome.map_or(([145.0, 189.0, 89.0], [119.0, 171.0, 47.0]), biome_colors);
            let tint = match plain {
                "birch_leaves" => [128.0, 167.0, 85.0],
                "spruce_leaves" => [97.0, 153.0, 97.0],
                _ if leaves => f,
                _ => g,
            };
            return [0, 1, 2].map(|k| (t[k] as f32 * tint[k] / 255.0).clamp(0.0, 255.0) as u8);
        }
        return t;
    }
    // Leaves the pack has no picture of (autumn trees...) go by the color in their name.
    if plain.ends_with("_leaves") {
        for (word, rgb) in [("red", [150, 40, 28]), ("orange", [200, 100, 25]), ("yellow", [200, 165, 40]), ("brown", [120, 80, 40])] {
            if plain.contains(word) {
                return rgb;
            }
        }
    }
    block_color(plain)
}
/// A rendered map: one pixel per block column, origin at chunk (`min_x`, `min_z`).
pub struct MapImage {
    pub min_x: i32,
    pub min_z: i32,
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    /// The block at the bottom of each column (see `block_name`), 0 where nothing was drawn.
    pub blocks: Vec<u16>,
    /// The plant or leaves drawn over it, 0 for none.
    pub over: Vec<u16>,
    /// The unlit color of each column (RGB), its height for lighting, and its water depth.
    pub albedo: Vec<u8>,
    pub heights: Vec<i16>,
    pub water: Vec<u8>,
    /// The true height of the ground block and of the plant or leaves over it (for the street
    /// view), and the biome of each column (0 when not known).
    pub ground: Vec<i16>,
    pub top: Vec<i16>,
    pub biome: Vec<u16>,
}

impl MapImage {
    /// An empty picture of the given size.
    pub fn blank(min_x: i32, min_z: i32, width: usize, height: usize) -> Self {
        let n = width * height;
        MapImage {
            min_x,
            min_z,
            width,
            height,
            rgba: vec![0; n * 4],
            blocks: vec![0; n],
            over: vec![0; n],
            albedo: vec![0; n * 3],
            heights: vec![0; n],
            water: vec![0; n],
            ground: vec![0; n],
            top: vec![0; n],
            biome: vec![0; n],
        }
    }

    /// The same with all of its memory there already. (The system hands it out a page at a time as each is first written to,
    /// and for a large picture that takes longer than putting the chunks in.)
    fn ready(at: &Extent) -> Self {
        fn touch<T: Default>(v: &mut [T]) {
            for i in (0..v.len()).step_by(4096 / size_of::<T>()) {
                v[i] = std::hint::black_box(T::default());
            }
        }
        let (across, down) = at.size();
        let mut img = MapImage::blank(at.min_x, at.min_z, across as usize * 16, down as usize * 16);
        for v in [&mut img.rgba, &mut img.albedo, &mut img.water] {
            touch(v);
        }
        for v in [&mut img.blocks, &mut img.over, &mut img.biome] {
            touch(v);
        }
        for v in [&mut img.heights, &mut img.ground, &mut img.top] {
            touch(v);
        }
        img
    }

    /// Copies a drawn chunk into the picture, and lights where it meets the chunks beside it: each was lit by its own
    /// columns alone, and the slopes are to carry across the borders without seams. (Whatever order the chunks come in,
    /// the picture is in the end as if it had been lit all at once.)
    pub fn put(&mut self, cx: i32, cz: i32, p: &Painted) {
        let w = self.width;
        let (gx, gz) = ((cx - self.min_x) as usize * 16, (cz - self.min_z) as usize * 16);
        for row in 0..16 {
            let dst = ((gz + row) * w + gx) * 4;
            self.rgba[dst..dst + 64].copy_from_slice(&p.px[row * 64..row * 64 + 64]);
            let b = (gz + row) * w + gx;
            let r = row * 16..row * 16 + 16;
            self.blocks[b..b + 16].copy_from_slice(&p.base[r.clone()]);
            self.over[b..b + 16].copy_from_slice(&p.over[r.clone()]);
            self.albedo[b * 3..(b + 16) * 3].copy_from_slice(&p.albedo[row * 48..row * 48 + 48]);
            self.heights[b..b + 16].copy_from_slice(&p.y[r.clone()]);
            self.water[b..b + 16].copy_from_slice(&p.water[r.clone()]);
            self.ground[b..b + 16].copy_from_slice(&p.ground[r.clone()]);
            self.top[b..b + 16].copy_from_slice(&p.top[r.clone()]);
            self.biome[b..b + 16].copy_from_slice(&p.biome[r]);
        }
        // Its own first row and column (lit as they are to be where nothing is beside them), and those of the chunks south
        // and east of it.
        for k in 0..16 {
            if gz > 0 && self.blocks[(gz - 1) * w + gx + k] != 0 {
                self.relight(gx + k, gz);
            }
            if gx > 0 && self.blocks[(gz + k) * w + gx - 1] != 0 {
                self.relight(gx, gz + k);
            }
            if gz + 16 < self.height {
                self.relight(gx + k, gz + 16);
            }
            if gx + 16 < w {
                self.relight(gx + 16, gz + k);
            }
        }
    }

    /// Puts the biomes painted in a chunk in: one for each column, row by row, 0 where it stays as it is.
    pub fn put_biomes(&mut self, cx: i32, cz: i32, ids: &[u16]) {
        if !self.extent().holds(cx, cz) {
            return;
        }
        let first = (cz - self.min_z) as usize * 16 * self.width + (cx - self.min_x) as usize * 16;
        for (i, id) in ids.iter().enumerate().take(256).filter(|(_, id)| **id != 0) {
            self.biome[first + i / 16 * self.width + i % 16] = *id;
        }
    }

    /// Lights a column by the ones north and west of it, as they are in the picture now.
    fn relight(&mut self, x: usize, z: usize) {
        let (w, i) = (self.width, z * self.width + x);
        // (Water is not lit by slope.)
        if self.blocks[i] == 0 || self.water[i] > 0 {
            return;
        }
        let north = (z > 0 && self.blocks[i - w] != 0).then(|| self.heights[i - w] as i32);
        let west = (x > 0 && self.blocks[i - 1] != 0).then(|| self.heights[i - 1] as i32);
        let albedo = [self.albedo[i * 3], self.albedo[i * 3 + 1], self.albedo[i * 3 + 2]];
        let rgb = lit(albedo, self.heights[i] as i32, self.water[i] as i32, north, west, 1.0);
        self.rgba[i * 4..i * 4 + 3].copy_from_slice(&rgb);
    }

    /// Whether something of a chunk is drawn in it.
    fn has(&self, cx: i32, cz: i32) -> bool {
        self.extent().holds(cx, cz) && {
            let first = (cz - self.min_z) as usize * 16 * self.width + (cx - self.min_x) as usize * 16;
            (0..16).any(|row| self.blocks[first + row * self.width..][..16].iter().any(|b| *b != 0))
        }
    }

    /// The chunks it has room for.
    pub fn extent(&self) -> Extent {
        let last = |min: i32, len: usize| min + (len / 16) as i32 - 1;
        Extent { min_x: self.min_x, min_z: self.min_z, max_x: last(self.min_x, self.width), max_z: last(self.min_z, self.height) }
    }

    /// Copies what a picture of another part of the same world has of this one.
    fn copy_from(&mut self, old: &MapImage) {
        let (a, b) = (self.extent(), old.extent());
        let (min_x, min_z) = (a.min_x.max(b.min_x), a.min_z.max(b.min_z));
        let across = i64::from(a.max_x.min(b.max_x)) - i64::from(min_x) + 1;
        let down = i64::from(a.max_z.min(b.max_z)) - i64::from(min_z) + 1;
        if across <= 0 || down <= 0 {
            return;
        }
        let n = across as usize * 16;
        let first = |img: &MapImage| (min_z - img.min_z) as usize * 16 * img.width + (min_x - img.min_x) as usize * 16;
        let (to, from) = (first(self), first(old));
        for row in 0..down as usize * 16 {
            let (to, from) = (to + row * self.width, from + row * old.width);
            self.rgba[to * 4..][..n * 4].copy_from_slice(&old.rgba[from * 4..][..n * 4]);
            self.albedo[to * 3..][..n * 3].copy_from_slice(&old.albedo[from * 3..][..n * 3]);
            self.water[to..][..n].copy_from_slice(&old.water[from..][..n]);
            for (to_list, from_list) in [(&mut self.blocks, &old.blocks), (&mut self.over, &old.over), (&mut self.biome, &old.biome)] {
                to_list[to..][..n].copy_from_slice(&from_list[from..][..n]);
            }
            for (to_list, from_list) in [(&mut self.heights, &old.heights), (&mut self.ground, &old.ground), (&mut self.top, &old.top)] {
                to_list[to..][..n].copy_from_slice(&from_list[from..][..n]);
            }
        }
    }
}

/// Largest map rendered at one pixel per block, in chunks across and down: of a world that takes up more than that, the
/// part around the view is.
pub const MAX_CHUNKS_ACROSS: i32 = 256;

/// A world whose chunks cover no more than this many (as a box) is drawn whole, however wide (a long, low world).
pub const MAX_CHUNKS_AREA: i32 = MAX_CHUNKS_ACROSS * MAX_CHUNKS_ACROSS;

/// A box of chunks: the lowest and the highest x and z in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    pub min_x: i32,
    pub min_z: i32,
    pub max_x: i32,
    pub max_z: i32,
}

impl Extent {
    /// The box all of these are in.
    fn of(chunks: impl Iterator<Item = (i32, i32)>) -> Option<Extent> {
        chunks.map(|(x, z)| Extent { min_x: x, min_z: z, max_x: x, max_z: z }).reduce(|a, b| Extent {
            min_x: a.min_x.min(b.min_x),
            min_z: a.min_z.min(b.min_z),
            max_x: a.max_x.max(b.max_x),
            max_z: a.max_z.max(b.max_z),
        })
    }

    pub fn holds(&self, x: i32, z: i32) -> bool {
        (self.min_x..=self.max_x).contains(&x) && (self.min_z..=self.max_z).contains(&z)
    }

    /// How many chunks across and down. (A save can say anything about where its chunks are: more than an `i32` holds.)
    fn size(&self) -> (i64, i64) {
        let len = |lo: i32, hi: i32| i64::from(hi) - i64::from(lo) + 1;
        (len(self.min_x, self.max_x), len(self.min_z, self.max_z))
    }

    fn middle(&self) -> (i32, i32) {
        let mid = |lo: i32, hi: i32| ((i64::from(lo) + i64::from(hi)) >> 1) as i32;
        (mid(self.min_x, self.max_x), mid(self.min_z, self.max_z))
    }

    /// The part of a world its picture shows: all of it, or of one too large for that what is around the chunk `at` (up to
    /// the world's sides, and not beyond them). That is of whole regions, so that the disk cache gets each of them whole.
    pub fn picture(&self, at: (i32, i32)) -> Extent {
        let (across, down) = self.size();
        if across.saturating_mul(down) <= i64::from(MAX_CHUNKS_AREA) {
            return *self;
        }
        let side = |lo: i32, hi: i32, at: i32| {
            let (lo, hi, most) = (i64::from(lo) & !31, i64::from(hi) | 31, i64::from(MAX_CHUNKS_ACROSS));
            let from = ((i64::from(at) - most / 2 + 16) & !31).min(hi + 1 - most).max(lo);
            (from as i32, (from + most - 1).min(hi) as i32)
        };
        let ((min_x, max_x), (min_z, max_z)) = (side(self.min_x, self.max_x, at.0), side(self.min_z, self.max_z, at.1));
        Extent { min_x, min_z, max_x, max_z }
    }
}

/// The most cells across the overview of a world too large for one picture (each of several chunks beyond that), so a
/// world of any size costs at most this squared.
const OVERVIEW_CELLS: i64 = 1024;

/// Pixels across one cell of the overview (each cell's chunk, 16 across, shrunk to this many by averaging).
pub const OVERVIEW_CELL: usize = 4;

/// The pixels of a cell, row by row: transparent where there is nothing.
type CellPixels = [[u8; 4]; OVERVIEW_CELL * OVERVIEW_CELL];

/// A coarse picture of a whole world too big to draw block by block: a cell of `OVERVIEW_CELL` pixels across per
/// `scale` × `scale` chunks, drawn from one of the chunks in it (transparent where there is none).
pub struct Overview {
    pub min_x: i32,
    pub min_z: i32,
    pub scale: i32,
    /// Pixels across and down (cells times `OVERVIEW_CELL`).
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    /// The parts drawn since the UI last took them: the first pixel of each, and how many across and down.
    pub changed: Vec<((i32, i32), (i32, i32))>,
}

impl Overview {
    fn blank(world: &Extent) -> Overview {
        let (across, down) = world.size();
        let scale = (across.max(down) + OVERVIEW_CELLS - 1) / OVERVIEW_CELLS;
        let pixels = |len: i64| ((len + scale - 1) / scale) as usize * OVERVIEW_CELL;
        let (width, height) = (pixels(across), pixels(down));
        Overview { min_x: world.min_x, min_z: world.min_z, scale: scale as i32, width, height, rgba: vec![0; width * height * 4], changed: Vec::new() }
    }

    /// Puts cells in, each at its place across and down; `rough` ones only where nothing is drawn yet.
    fn put(&mut self, cells: &[((usize, usize), CellPixels)], rough: bool) {
        let (mut from, mut to) = ((usize::MAX, usize::MAX), (0, 0));
        for ((x, z), cell) in cells {
            let (x, z) = (x * OVERVIEW_CELL, z * OVERVIEW_CELL);
            for (n, px) in cell.iter().enumerate() {
                let i = ((z + n / OVERVIEW_CELL) * self.width + x + n % OVERVIEW_CELL) * 4;
                if !rough || self.rgba[i + 3] == 0 {
                    self.rgba[i..i + 4].copy_from_slice(px);
                }
            }
            from = (from.0.min(x), from.1.min(z));
            to = (to.0.max(x + OVERVIEW_CELL), to.1.max(z + OVERVIEW_CELL));
        }
        if !cells.is_empty() {
            self.changed.push(((from.0 as i32, from.1 as i32), ((to.0 - from.0) as i32, (to.1 - from.1) as i32)));
        }
    }
}

/// The mean color of the pixels something is drawn in, transparent when there are none.
fn mean<'a>(pixels: impl Iterator<Item = &'a [u8]>) -> [u8; 4] {
    let (mut sum, mut n) = ([0u32; 3], 0u32);
    for px in pixels.filter(|px| px[3] > 0) {
        sum.iter_mut().zip(px).for_each(|(s, v)| *s += u32::from(*v));
        n += 1;
    }
    if n == 0 {
        return [0; 4];
    }
    let [r, g, b] = sum.map(|s| (s / n) as u8);
    [r, g, b, 255]
}

/// A drawn chunk shrunk to one cell: each pixel the mean color of the columns it covers.
fn average_cell(p: &Painted) -> CellPixels {
    const K: usize = 16 / OVERVIEW_CELL;
    std::array::from_fn(|n| {
        let (x, y) = (n % OVERVIEW_CELL * K, n / OVERVIEW_CELL * K);
        mean((y..y + K).flat_map(|y| p.px[(y * 16 + x) * 4..][..K * 4].chunks_exact(4)))
    })
}

/// Progress of a map render, read by the UI while worker threads fill it in.
#[derive(Default)]
pub struct MapProgress {
    pub done: AtomicUsize,
    /// Chunks to draw; 0 while the world is still being scanned.
    pub total: AtomicUsize,
    /// Set once nobody waits for it any more (see [`Wanted`]).
    pub cancelled: AtomicBool,
    /// The chunk the picture of a world too large for one is drawn around (the middle of its chunks when `None`).
    pub around: Option<(i32, i32)>,
    /// Draws all of such a world instead, for the overview of it and the disk cache (see [`draw_overview`]).
    pub whole: bool,
    /// The box the chunks of the world are in, once known.
    pub world: Mutex<Option<Extent>>,
    /// Where the picture sits, once known.
    pub picture: Mutex<Option<Extent>>,
    /// The picture the UI has, when it is of another part of the same world: what it has of this one is not drawn again.
    pub have: Mutex<Option<Arc<MapImage>>>,
    /// The picture to put the chunks in, with what the one before had of it: made while the first of them are drawn.
    pub blank: Mutex<Option<MapImage>>,
    /// The chunks of the picture drawn since the UI last took them: it puts them in as they come, so the map fills in
    /// while it renders.
    pub fresh: Mutex<Vec<Tile>>,
    /// The chunk the view is over: the chunks nearest it are drawn first (set by the UI, so it
    /// follows panning; the middle of the world until then).
    pub focus: Mutex<Option<(i32, i32)>>,
    /// The overview, as far as it is drawn.
    pub overview: Mutex<Option<Overview>>,
    /// A console save's time of day, read here while the save is open (opening it again on the
    /// interface thread stalled the first 3D frame).
    pub console_time: std::sync::OnceLock<Option<i64>>,
}

impl MapProgress {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.load(Ordering::Relaxed);
        (total > 0).then(|| (self.done.load(Ordering::Relaxed) as f32 / total as f32).min(1.0))
    }
}

/// The progress of a render somebody waits for: it stops once this is dropped.
pub struct Wanted(pub Arc<MapProgress>);

impl Drop for Wanted {
    fn drop(&mut self) {
        self.0.cancelled.store(true, Ordering::Relaxed);
    }
}

impl std::ops::Deref for Wanted {
    type Target = MapProgress;

    fn deref(&self) -> &MapProgress {
        &self.0
    }
}

/// One rendered chunk: 16 Ã— 16 RGBA pixels (transparent where nothing was drawn) and the block
/// each column shows.
pub type Tile = (i32, i32, Box<Painted>);

/// When the 3D view last said it was waiting for chunks (see [`blocks_loading`]).
static BLOCKS_LOADING: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// Said by the 3D view on every frame it still waits for chunks: drawing the flat map and filling the disk cache hold
/// back for it. (They took every core, and the view zoomed into right after opening a world came in last of all.)
pub fn blocks_loading() {
    if let Ok(mut at) = BLOCKS_LOADING.lock() {
        *at = Some(std::time::Instant::now());
    }
}

/// Whether the 3D view is waiting for chunks. (Said again each frame, so a view that is closed or hidden stops counting
/// by itself.)
pub fn give_way() -> bool {
    BLOCKS_LOADING.lock().is_ok_and(|at| at.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(300)))
}

/// Has this thread go before the app's others: the one that draws the window, so that it stays smooth however many of them
/// a world comes in on. (They run as any program's do. Set below that, they stood still whenever something else kept the
/// processors busy, a render or a game's server, and the view took a minute to come in.)
pub fn window_thread() {
    #[cfg(windows)]
    // SAFETY: sets the priority of this thread only.
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

/// Runs `f` over `items` on every available core; results come back in no fixed order.
fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> Vec<R> + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads.min(items.len()).max(1))
            .map(|_| {
                s.spawn(|| {
                    let mut out = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(i) else { break };
                        out.extend(f(item));
                    }
                    out
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap_or_default())
            .collect()
    })
}

/// Renders the top block of every column; with `max_y` (the Slicer), blocks above that height are ignored.
#[cfg(test)]
pub fn render_map(
    path: &Path,
    edition: Edition,
    dimension: &str,
    max_y: Option<i32>,
) -> Result<MapImage, String> {
    let progress = MapProgress::default();
    render_map_with(path, edition, dimension, max_y, i32::MIN, &progress)?;
    Ok(picture(&progress))
}

/// The picture of the chunks a render has handed over (the map view puts them in as they come).
#[cfg(test)]
pub(crate) fn picture(progress: &MapProgress) -> MapImage {
    let mut img = progress.blank.lock().unwrap().take().expect("a picture to put them in");
    assert_eq!(Some(img.extent()), *progress.picture.lock().unwrap());
    for (cx, cz, p) in progress.fresh.lock().unwrap().drain(..) {
        img.put(cx, cz, &p);
    }
    img
}

/// How a render ends. (The picture's chunks are handed over one by one before that, in [`MapProgress::fresh`].)
type Drawn = Result<(), String>;

/// A chunk of a save: its x, its z, and what is needed to read it.
type Stored<T> = (i32, i32, T);

/// A save the chunks of a map are read from.
trait Save<T>: Sync {
    /// Draws a chunk, `None` when it cannot be read.
    fn draw(&self, c: &Stored<T>) -> Option<Box<Painted>>;

    /// Reads what the chunks of a square (see [`square_of`]) are drawn from, so that it is there when they are.
    fn read_ahead(&self, _square: (i32, i32)) {}

    /// Lets go of that again: the last of those chunks is drawn.
    fn leave(&self, _square: (i32, i32)) {}
}

/// (One that is all in memory: nothing is to be read ahead.)
impl<T, F: Fn(&Stored<T>) -> Option<Box<Painted>> + Sync> Save<T> for F {
    fn draw(&self, c: &Stored<T>) -> Option<Box<Painted>> {
        self(c)
    }
}

/// The region files of a Java dimension: each is read when the first of its chunks is asked for, or a little ahead of that,
/// and let go of when the last one is drawn. (All of a large world's take more memory than many computers have.)
struct Regions {
    dir: std::path::PathBuf,
    /// Those there are, by place (the inner `None` is for one that cannot be read).
    files: HashMap<(i32, i32), Mutex<Option<Option<Arc<Region>>>>>,
    /// The highest and lowest block drawn.
    heights: (i32, i32),
}

impl Regions {
    fn get(&self, (x, z): (i32, i32)) -> Option<Arc<Region>> {
        let mut file = self.files.get(&(x, z))?.lock().ok()?;
        file.get_or_insert_with(|| Region::open(self.dir.join(RegionPos { x, z }.file_name())).ok().map(Arc::new)).clone()
    }
}

impl Save<()> for Regions {
    fn draw(&self, &(cx, cz, ()): &Stored<()>) -> Option<Box<Painted>> {
        let region = self.get(square_of(cx, cz))?;
        top_blocks::paint_chunk(&region, (cx & 31) as usize, (cz & 31) as usize, self.heights.0, self.heights.1)
    }

    fn read_ahead(&self, square: (i32, i32)) {
        self.get(square);
    }

    fn leave(&self, square: (i32, i32)) {
        if let Some(Ok(mut file)) = self.files.get(&square).map(Mutex::lock) {
            *file = None;
        }
    }
}

/// The square of 32 × 32 chunks (a Java region, a shard of the disk cache) a chunk is in.
fn square_of(cx: i32, cz: i32) -> (i32, i32) {
    (cx >> 5, cz >> 5)
}

/// A chunk from the disk cache if it is there, else drawn from the save (and put in the cache). `meanwhile`: see
/// [`Shards::take`].
fn through<T>(c: &Stored<T>, shards: Option<&Shards>, save: &impl Save<T>, meanwhile: &dyn Fn() -> bool) -> Option<Box<Painted>> {
    let (square, chunk) = (square_of(c.0, c.1), (c.0, c.1));
    if let Some(p) = shards.and_then(|s| s.take(square, chunk, meanwhile)) {
        return Some(p);
    }
    let p = save.draw(c)?;
    if let Some(s) = shards {
        s.put(square, chunk, &p);
    }
    Some(p)
}

/// Says that all that is wanted of a square is drawn.
fn leave<T>(square: (i32, i32), shards: Option<&Shards>, save: &impl Save<T>) {
    save.leave(square);
    if let Some(s) = shards {
        s.leave(square);
    }
}

/// The cache of a save by squares, for the chunks in `coords`.
fn grid_shards(base: &crate::tile_cache::Key, coords: impl Iterator<Item = (i32, i32)>) -> Shards {
    let mut counts: BTreeMap<(i32, i32), usize> = BTreeMap::new();
    for (x, z) in coords {
        *counts.entry(square_of(x, z)).or_default() += 1;
    }
    Shards::new(counts.into_iter().map(|(at, n)| (at, base.shard(at.0, at.1), n)).collect())
}

/// A save whose chunks are all in the disk cache, drawn without opening it at all. `None` when they are not: it is to be opened
/// and drawn then.
fn from_manifest(base: &Option<crate::tile_cache::Key>, dimension: &str, progress: &MapProgress, console: bool) -> Option<Drawn> {
    let base = base.as_ref()?;
    let (extra, chunks) = crate::tile_cache::load_manifest(base)?;
    let shards = grid_shards(base, chunks.iter().copied());
    if !shards.all_on_disk() {
        return None;
    }
    if console {
        let _ = progress.console_time.set((extra != i64::MIN).then_some(extra));
    }
    let all: Vec<Stored<()>> = chunks.iter().map(|&(x, z)| (x, z, ())).collect();
    // (A file that is there may still not be readable. Every chunk of it would be missing, each time the save is opened.)
    let missing = AtomicBool::new(false);
    let r = draw_chunks(&all, dimension, progress, Some(&shards), &|_: &Stored<()>| {
        missing.store(true, Ordering::Relaxed);
        None
    });
    if missing.into_inner() {
        crate::tile_cache::drop_manifest(base);
        return progress.is_cancelled().then_some(r);
    }
    Some(r)
}

/// Once every chunk of a save is in the cache, writes the list of them (see `from_manifest`).
fn finish_manifest<T>(base: &Option<crate::tile_cache::Key>, shards: &Option<Shards>, extra: i64, all: &[Stored<T>]) {
    if let (Some(base), Some(true)) = (base, shards.as_ref().map(Shards::complete)) {
        let chunks: Vec<(i32, i32)> = all.iter().map(|c| (c.0, c.1)).collect();
        crate::tile_cache::store_manifest(base, extra, &chunks);
    }
}

/// How many threads run at once.
fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

/// Sets a flag when it goes.
struct Ended<'a>(&'a AtomicBool);

impl Drop for Ended<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// How many pictures are being drawn right now, in all of the worlds open.
static PICTURES: AtomicUsize = AtomicUsize::new(0);

/// One of [`PICTURES`], as long as it is there.
struct Drawing;

impl Drawing {
    fn begin() -> Drawing {
        PICTURES.fetch_add(1, Ordering::Relaxed);
        Drawing
    }
}

impl Drop for Drawing {
    fn drop(&mut self) {
        PICTURES.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Takes the square of 32 × 32 chunks nearest to the chunk `view` out of `left`.
fn take_nearest(left: &mut Vec<(i32, i32)>, view: (i32, i32)) -> Option<(i32, i32)> {
    // How far the view is from the nearest chunk of a square.
    let off = |v: i32, s: i32| u64::from(v.abs_diff(v.clamp(s * 32, s * 32 + 31))).pow(2);
    let nearest = (0..left.len()).min_by_key(|&i| off(view.0, left[i].0).saturating_add(off(view.1, left[i].1)))?;
    Some(left.swap_remove(nearest))
}

/// The chunks still to draw, by number: the nearest to the view is taken first.
struct Queue {
    /// The last `sorted` of these are the nearest ones, the very nearest at the end (they are taken from there). The others
    /// are in no order.
    left: Vec<usize>,
    sorted: usize,
    /// How many to sort next. (Not all of them: every thread waits meanwhile, and the view may move on right after.)
    batch: usize,
    /// Where the view was when they were sorted, in steps of 4 chunks (so not every small move sorts them again).
    at: Option<(i32, i32)>,
}

impl Queue {
    const FIRST_BATCH: usize = 4096;

    fn new(n: usize) -> Queue {
        Queue { left: (0..n).collect(), sorted: 0, batch: Queue::FIRST_BATCH, at: None }
    }

    /// The next chunk to draw with the view over the chunk `view`; `place` tells where each one is.
    fn take(&mut self, view: (i32, i32), place: impl Fn(usize) -> (i32, i32)) -> Option<usize> {
        let at = (view.0 >> 2, view.1 >> 2);
        if self.at != Some(at) {
            (self.at, self.sorted, self.batch) = (Some(at), 0, Queue::FIRST_BATCH);
        }
        if self.sorted == 0 {
            self.sort(at, place);
        }
        self.sorted = self.sorted.saturating_sub(1);
        self.left.pop()
    }

    /// Sorts the next batch: of the chunks left, those nearest to `at`.
    fn sort(&mut self, at: (i32, i32), place: impl Fn(usize) -> (i32, i32)) {
        // (Far out, the square of a distance is more than an `i32` holds.)
        let off = |a: i32, b: i32| u64::from(a.abs_diff(b * 4 + 2)).pow(2);
        let nearest_last = |i: &usize| {
            let (x, z) = place(*i);
            std::cmp::Reverse(off(x, at.0).saturating_add(off(z, at.1)))
        };
        let from = self.left.len().saturating_sub(self.batch);
        if from > 0 {
            self.left.select_nth_unstable_by_key(from, nearest_last);
        }
        self.left[from..].sort_unstable_by_key(nearest_last);
        self.sorted = self.left.len() - from;
        self.batch = self.batch.saturating_mul(2);
    }
}

/// Draws the chunks in `all`: those of the picture, or with [`MapProgress::whole`] all of them.
fn draw_chunks<T: Sync>(all: &[Stored<T>], dimension: &str, progress: &MapProgress, shards: Option<&Shards>, save: &impl Save<T>) -> Drawn {
    let Some(world) = Extent::of(all.iter().map(|c| (c.0, c.1))) else {
        return Err(t!("world.no_chunks_in", dimension = dimension));
    };
    *progress.world.lock().expect("map world") = Some(world);
    if progress.whole {
        draw_overview(all, &world, progress, shards, save);
    } else {
        draw_picture(all, &world, progress, shards, save);
    }
    if progress.is_cancelled() { Err(t!("world.cancelled").into()) } else { Ok(()) }
}

/// Draws the picture on every core, the chunks nearest the view first.
fn draw_picture<T: Sync>(all: &[Stored<T>], world: &Extent, progress: &MapProgress, shards: Option<&Shards>, save: &impl Save<T>) {
    let _drawing = Drawing::begin();
    // Around the chunk asked for (else the one nearest the middle of them all: of a world in a few places far apart, there may
    // be nothing in the middle itself).
    let middle = progress.around.unwrap_or_else(|| {
        let median = |mut v: Vec<i32>| *v.select_nth_unstable(all.len() / 2).1;
        let (x, z) = (median(all.iter().map(|c| c.0).collect()), median(all.iter().map(|c| c.1).collect()));
        let off = |a: i32, b: i32| u64::from(a.abs_diff(b)).pow(2);
        all.iter().map(|c| (c.0, c.1)).min_by_key(|c| off(c.0, x).saturating_add(off(c.1, z))).unwrap_or((x, z))
    });
    let picture = world.picture(middle);
    let have = progress.have.lock().expect("map picture").take();
    let wanted = |c: &&Stored<T>| picture.holds(c.0, c.1) && !have.as_ref().is_some_and(|old| old.has(c.0, c.1));
    let jobs: Vec<&Stored<T>> = all.iter().filter(wanted).collect();
    progress.done.store(0, Ordering::Relaxed);
    progress.total.store(jobs.len(), Ordering::Relaxed);
    // (It has been drawn before when not all of the save was in the cache: what is missing goes into the same picture.)
    let begun = progress.picture.lock().expect("map picture").replace(picture).is_some();
    // How many chunks of each square are still to draw.
    let mut squares: HashMap<(i32, i32), AtomicUsize> = HashMap::new();
    for c in &jobs {
        *squares.entry(square_of(c.0, c.1)).or_default().get_mut() += 1;
    }
    let view = || progress.focus.lock().expect("map focus").unwrap_or(middle);
    // A few threads go ahead and get the squares into memory, the nearest to the view first. (The ones that draw are all
    // at the same few squares: each of them stood still while one was read, and so the squares came in one after another.)
    let ahead: Mutex<Vec<(i32, i32)>> = Mutex::new(squares.keys().copied().collect());
    // Gets the next one; false when that has to wait, `None` when there is none left.
    let fetch_next = || -> Option<bool> {
        if give_way() {
            return Some(false);
        }
        let square = take_nearest(&mut ahead.lock().expect("map squares"), view())?;
        let cached = shards.map_or(Some(false), |s| s.fetch(square));
        match cached {
            Some(true) => {}
            Some(false) => save.read_ahead(square),
            None => ahead.lock().expect("map squares").push(square),
        }
        Some(cached.is_some())
    };
    let over = AtomicBool::new(false);
    let help = || {
        while !over.load(Ordering::Relaxed) && !progress.is_cancelled() {
            match fetch_next() {
                None => return,
                Some(true) => {}
                Some(false) => std::thread::sleep(std::time::Duration::from_millis(2)),
            }
        }
    };
    let queue = Mutex::new(Queue::new(jobs.len()));
    let work = |first: bool| {
        while !progress.is_cancelled() {
            // While the 3D view waits for its chunks one thread goes on with the picture under it, the rest stand by
            // (till there is nothing left to draw: the picture is done then, whatever the 3D view waits for).
            if !first && progress.done.load(Ordering::Relaxed) < jobs.len() && give_way() {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            }
            let at = view();
            let Some(i) = queue.lock().expect("map queue").take(at, |i| (jobs[i].0, jobs[i].1)) else { break };
            let c = jobs[i];
            if let Some(p) = through(c, shards, save, &|| fetch_next() == Some(true)) {
                progress.fresh.lock().expect("map tiles").push((c.0, c.1, p));
            }
            let square = square_of(c.0, c.1);
            if squares[&square].fetch_sub(1, Ordering::Relaxed) == 1 {
                leave(square, shards, save);
            }
            progress.done.fetch_add(1, Ordering::Relaxed);
        }
    };
    let make_blank = || {
        let mut blank = MapImage::ready(&picture);
        if let Some(old) = have {
            blank.copy_from(&old);
        }
        *progress.blank.lock().expect("map picture") = Some(blank);
    };
    std::thread::scope(|s| {
        if !begun {
            s.spawn(make_blank);
        }
        let helpers: Vec<_> = (0..(threads() / 4).clamp(2, 4)).map(|_| s.spawn(help)).collect();
        // (Set however the drawing ends: the helpers go on until then.)
        let ended = Ended(&over);
        let workers: Vec<_> = (0..threads()).map(|n| s.spawn(move || work(n == 0))).collect();
        workers.into_iter().for_each(|w| drop(w.join()));
        drop(ended);
        helpers.into_iter().for_each(|h| drop(h.join()));
    });
}

/// Draws all of a world too large for one picture, for the overview of it and to fill the disk cache (so that it is quick
/// all over, not just where it was looked at). Each thread does one square of 32 × 32 chunks after another, those nearest
/// the view first. A square that is not in the cache is drawn roughly to begin with, a chunk here and there, so that all of
/// the world is there soon.
fn draw_overview<T: Sync>(all: &[Stored<T>], world: &Extent, progress: &MapProgress, shards: Option<&Shards>, save: &impl Save<T>) {
    /// How many cells across and down one chunk stands for to begin with.
    const ROUGH: usize = 4;
    /// The most chunks of a world put in the cache, where they take about a kilobyte each. (Of a larger one no more than
    /// is looked at: it would push all of the others out.)
    const MOST_KEPT: usize = 1 << 20;
    let overview = Overview::blank(world);
    let scale = i64::from(overview.scale);
    let cell = |c: &Stored<T>| {
        let at = |c: i32, min: i32| ((i64::from(c) - i64::from(min)) / scale) as usize;
        (at(c.0, world.min_x), at(c.1, world.min_z))
    };
    *progress.overview.lock().expect("map overview") = Some(overview);
    let put = |cells: &[((usize, usize), CellPixels)], rough: bool| {
        if let Some(o) = progress.overview.lock().expect("map overview").as_mut() {
            o.put(cells, rough);
        }
    };
    let mut squares: HashMap<(i32, i32), Vec<&Stored<T>>> = HashMap::new();
    for c in all {
        squares.entry(square_of(c.0, c.1)).or_default().push(c);
    }
    // (Nobody waits for it: it stands still while the 3D view or a picture comes in.)
    let go_on = || {
        while !progress.is_cancelled() && (give_way() || PICTURES.load(Ordering::Relaxed) > 0) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        !progress.is_cancelled()
    };
    // Every chunk of a square by way of the cache, or without one a chunk for each cell.
    let wholly = |square: (i32, i32), shards: Option<&Shards>| {
        let mut cells: HashMap<(usize, usize), CellPixels> = HashMap::new();
        for c in &squares[&square] {
            let at = cell(c);
            if shards.is_none() && cells.contains_key(&at) || !go_on() {
                continue;
            }
            if let Some(p) = through(c, shards, save, &|| false) {
                cells.entry(at).or_insert_with(|| average_cell(&p));
            }
        }
        put(&cells.into_iter().collect::<Vec<_>>(), false);
        leave(square, shards, save);
    };
    // One chunk for every few cells, all of them in its color.
    let roughly = |square: (i32, i32)| {
        let group = |c: &Stored<T>| (cell(c).0 / ROUGH, cell(c).1 / ROUGH);
        let mut colors: HashMap<(usize, usize), [u8; 4]> = HashMap::new();
        for c in &squares[&square] {
            if !colors.contains_key(&group(c)) && go_on() {
                colors.insert(group(c), save.draw(c).map_or([0; 4], |p| mean(p.px.chunks_exact(4))));
            }
        }
        let cells = squares[&square].iter().filter_map(|c| Some((cell(c), [*colors.get(&group(c))?; OVERVIEW_CELL * OVERVIEW_CELL])));
        put(&cells.collect::<Vec<_>>(), true);
        save.leave(square);
    };
    // Does something with each square there is in `left`.
    let each = |left: Vec<(i32, i32)>, threads: usize, work: &(dyn Fn((i32, i32)) + Sync)| {
        let left = Mutex::new(left);
        let next = || {
            let view = progress.focus.lock().expect("map focus").unwrap_or(world.middle());
            take_nearest(&mut left.lock().expect("map squares"), view)
        };
        let run = || {
            while let Some(square) = go_on().then(next).flatten() {
                work(square);
            }
        };
        std::thread::scope(|s| {
            let workers: Vec<_> = (0..threads).map(|_| s.spawn(run)).collect();
            workers.into_iter().for_each(|w| drop(w.join()));
        });
    };
    let rest = Mutex::new(Vec::new());
    each(squares.keys().copied().collect(), threads(), &|square| {
        if shards.is_some_and(|s| s.on_disk(square)) {
            return wholly(square, shards);
        }
        rest.lock().expect("map squares").push(square);
        roughly(square);
    });
    let kept = shards.filter(|_| all.len() <= MOST_KEPT);
    each(rest.into_inner().expect("map squares"), (threads() / 2).max(1), &|square| wholly(square, kept));
}

/// A Bedrock world, the same one for all that is drawn from it at a time: the picture around one place and then another, the
/// overview, and the 3D view. (It is read whole each time it is opened.)
pub fn open_bedrock(path: &Path) -> Result<Arc<BedrockWorld>, String> {
    /// A world as long as it is in use. Its lock is held while it is read, so two that ask at once read it once.
    type Place = Arc<Mutex<std::sync::Weak<BedrockWorld>>>;
    static OPEN: Mutex<Vec<(std::path::PathBuf, (u64, u64), Place)>> = Mutex::new(Vec::new());
    let read = || BedrockWorld::open(path).map(Arc::new).map_err(|e| e.to_string());
    // (Its files are as they were for as long as their stamp is the same.)
    let Some(stamp) = crate::tile_cache::save_stamp(path) else { return read() };
    let place = {
        let mut open = OPEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // (One that only this list has is not being read: its lock is free.)
        open.retain(|(.., place)| Arc::strong_count(place) > 1 || place.lock().is_ok_and(|world| world.strong_count() > 0));
        let there = open.iter().find(|(p, s, _)| p == path && *s == stamp).map(|(.., place)| Arc::clone(place));
        there.unwrap_or_else(|| {
            let place = Place::default();
            open.push((path.to_path_buf(), stamp, Arc::clone(&place)));
            place
        })
    };
    let mut place = place.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(world) = place.upgrade() {
        return Ok(world);
    }
    let world = read()?;
    *place = Arc::downgrade(&world);
    Ok(world)
}

/// Draws the top block of every column on all cores, handing the chunks over through `progress` as they are done and
/// stopping when it is cancelled. The Slicer keeps only the blocks from `min_y` up to `max_y`.
pub fn render_map_with(
    path: &Path,
    edition: Edition,
    dimension: &str,
    max_y: Option<i32>,
    min_y: i32,
    progress: &MapProgress,
) -> Drawn {
    let max_y = max_y.unwrap_or(i32::MAX);
    let sliced = max_y != i32::MAX || min_y != i32::MIN;
    progress.done.store(0, Ordering::Relaxed);
    progress.total.store(0, Ordering::Relaxed);
    match edition {
        Edition::Java => {
            let world = JavaWorld::open(path).map_err(|e| e.to_string())?;
            let dim = world.dimension(dimension).ok_or(t!("common.no_such_dimension"))?;
            let dir = dim.region_dir();
            let rpositions: Vec<_> = dim.regions().map_err(|e| e.to_string())?.into_iter().collect();
            // Only each region's table of chunks is read to start with (a big world's whole
            // files took long before anything showed); a region is read in full when the first
            // chunk of it is drawn, or a little ahead of that.
            let headers: Vec<(RegionPos, Region, Option<crate::tile_cache::Key>)> = par_map(&rpositions, |rpos| {
                let file = dir.join(rpos.file_name());
                let key = crate::tile_cache::Key::new(path, dimension, &file, sliced);
                let mut table = vec![0u8; 2 * mctk_anvil::SECTOR];
                std::fs::File::open(file)
                    .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut table))
                    .ok()
                    .and_then(|()| Region::from_bytes(table).ok())
                    .map(|r| (*rpos, r, key))
                    .into_iter()
                    .collect()
            });
            let mut all: Vec<Stored<()>> = Vec::new();
            for (rpos, header, _) in &headers {
                all.extend(header.chunks().map(|(lx, lz)| rpos.chunk(lx, lz)).map(|c| (c.x, c.z, ())));
            }
            // Chunks drawn before are read back from the disk cache (see `tile_cache`), a region at
            // a time; what is drawn here is written to it once a whole region is done.
            let shards = (!sliced).then(|| {
                let shards = headers.iter().filter_map(|(r, h, key)| Some(((r.x, r.z), key.clone()?, h.chunks().count())));
                Shards::new(shards.collect())
            });
            let files = headers.iter().map(|(r, ..)| ((r.x, r.z), Default::default())).collect();
            draw_chunks(&all, dimension, progress, shards.as_ref(), &Regions { dir, files, heights: (max_y, min_y) })
        }
        Edition::Bedrock => {
            let key = crate::tile_cache::Key::for_save(path, dimension, sliced);
            if let Some(r) = from_manifest(&key, dimension, progress, false) {
                return r;
            }
            let world = open_bedrock(path)?;
            let dim_id = match dimension {
                "minecraft:the_nether" => 1,
                "minecraft:the_end" => 2,
                _ => 0,
            };
            // Subchunks grouped per chunk, highest first so the first block found is the top.
            let mut by_chunk: BTreeMap<(i32, i32), Vec<(i8, &Vec<u8>)>> = BTreeMap::new();
            let mut data3d: HashMap<(i32, i32), &Vec<u8>> = Default::default();
            for (k, v) in &world.db.entries {
                if let Key::Chunk(c) = Key::decode(k) {
                    if c.tag == ChunkTag::SubChunkPrefix && c.dimension.id() == dim_id {
                        by_chunk
                            .entry((c.x, c.z))
                            .or_default()
                            .push((c.subchunk.unwrap_or(0), v));
                    } else if c.tag == ChunkTag::Data3D && c.dimension.id() == dim_id {
                        data3d.insert((c.x, c.z), v);
                    }
                }
            }
            /// A chunk's subchunks, by height, and its record of heights and biomes.
            type Records<'a> = (Vec<(i8, &'a Vec<u8>)>, Option<&'a Vec<u8>>);
            let all: Vec<Stored<Records>> = by_chunk
                .into_iter()
                .map(|((cx, cz), mut subs)| {
                    subs.sort_by_key(|(sy, _)| std::cmp::Reverse(*sy));
                    (cx, cz, (subs, data3d.get(&(cx, cz)).copied()))
                })
                .collect();
            // The overworld's biome storages start at y = -64; the other dimensions' at 0.
            let biome_floor = if dim_id == 0 { -64 } else { 0 };
            let shards = key.as_ref().map(|k| grid_shards(k, all.iter().map(|c| (c.0, c.1))));
            let r = draw_chunks(&all, dimension, progress, shards.as_ref(), &|(_, _, (subs, d3)): &Stored<Records>| {
                let d3 = d3.and_then(|raw| mctk_bedrock::Data3D::parse(raw).ok());
                Some(paint(&bedrock_columns(subs, max_y, min_y), |x, z, y| d3.as_ref().map_or(0, |d| bedrock_biome(d, biome_floor, x, z, y))))
            });
            if r.is_ok() {
                finish_manifest(&key, &shards, i64::MIN, &all);
            }
            r
        }
        Edition::Console => {
            let key = crate::tile_cache::Key::for_save(path, dimension, sliced);
            if let Some(r) = from_manifest(&key, dimension, progress, true) {
                return r;
            }
            let save = crate::console_open::open(path)?;
            let _ = progress.console_time.set(save.time);
            let want = match dimension {
                "minecraft:the_nether" => -1,
                "minecraft:the_end" => 1,
                _ => 0,
            };
            let mut all: Vec<Stored<(&mctk_console::ConsoleRegion, usize, usize)>> = Vec::new();
            for (&(_, rx, rz), region) in save.regions.range((want, i32::MIN, i32::MIN)..=(want, i32::MAX, i32::MAX)) {
                all.extend(region.chunks().map(|(lx, lz)| (rx * 32 + lx as i32, rz * 32 + lz as i32, (region, lx, lz))));
            }
            let shards = key.as_ref().map(|k| grid_shards(k, all.iter().map(|c| (c.0, c.1))));
            let r = draw_chunks(&all, dimension, progress, shards.as_ref(), &|&(_, _, (region, lx, lz)): &Stored<(&mctk_console::ConsoleRegion, usize, usize)>| {
                let raw = region.raw_chunk(lx, lz).ok()??;
                let chunk = ConsoleChunk::from_nbt(raw.nbt().ok()?).ok()?;
                // The block array is looked up once; `ConsoleChunk::block` would search the
                // NBT tree for it on every call.
                let Some(Tag::ByteArray(blocks)) = chunk.to_nbt().tag.get("Level")?.get("Blocks")
                else {
                    return None;
                };
                // One legacy biome number per column, z-major.
                let biomes: Option<Vec<u8>> = match chunk.to_nbt().tag.get("Level")?.get("Biomes") {
                    Some(Tag::ByteArray(b)) => Some(b.iter().map(|v| *v as u8).collect()),
                    _ => None,
                };
                let data = match chunk.to_nbt().tag.get("Level")?.get("Data") {
                    Some(Tag::ByteArray(d)) => d.clone(),
                    _ => Vec::new(),
                };
                // (`None`: not drawn.)
                let mut met: HashMap<(u8, u8), Option<Resolved>> = Default::default();
                let top_y = chunk.height.min(max_y.max(-1).saturating_add(1) as usize);
                let mut cols = [None; 256];
                for z in 0..16 {
                    for x in 0..16 {
                        cols[z * 16 + x] = build_column(|visit| {
                            for y in (0..top_y).rev().take_while(|y| *y as i32 >= min_y) {
                                let i = console_block_index(x, y, z);
                                let id = blocks.get(i).map_or(0, |b| *b as u8);
                                if id == 0 {
                                    continue;
                                }
                                let d = data.get(i / 2).map_or(0, |b| if i % 2 == 0 { *b as u8 & 15 } else { *b as u8 >> 4 });
                                let block = *met.entry((id, d)).or_insert_with(|| {
                                    let name = java_map_name(&legacy_java_state(id as u16, mctk_console::java_data(id, d)), None);
                                    (!hidden_block(&name)).then(|| resolve(&name))
                                });
                                if block.is_some_and(|r| !visit(r, y as i32)) {
                                    break;
                                }
                            }
                        });
                    }
                }
                Some(paint(&cols, |x, z, _| {
                    biomes.as_ref().and_then(|b| b.get(z * 16 + x)).map(|id| mctk_convert::console_biome_str(*id)).map_or(0, intern_biome)
                }))
            });
            if r.is_ok() {
                finish_manifest(&key, &shards, save.time.unwrap_or(i64::MIN), &all);
            }
            r
        }
    }
}

/// The Java block state for a Bedrock palette entry (`{name, states}`, or `{name, val}` from
/// older worlds), as the converter maps it; a block with no Java match keeps its Bedrock name.
pub(crate) fn bedrock_java_state(entry: &mctk_nbt::NamedTag) -> mctk_java::BlockState {
    let Some(b) = mctk_mapping::BedrockBlock::from_nbt(entry) else { return mctk_java::BlockState::air() };
    match mctk_mapping::mappings().bedrock_to_java(&b.name, &b.states) {
        Some(j) => j.clone(),
        // A Bedrock-only block (item frames are blocks there): its states kept as properties,
        // numbers marked with their type, so it is written back as it was.
        None => {
            let mut s = mctk_java::BlockState::new(&b.name);
            for (k, v) in &b.states {
                let text = match v {
                    mctk_nbt::Tag::Byte(n) => format!("b:{n}"),
                    mctk_nbt::Tag::Short(n) => format!("s:{n}"),
                    mctk_nbt::Tag::Int(n) => format!("i:{n}"),
                    mctk_nbt::Tag::String(t) => t.clone(),
                    _ => continue,
                };
                s.properties.insert(k.clone(), text);
            }
            s
        }
    }
}

/// The Bedrock palette entry for a Java block state; a Bedrock-only block (see
/// [`bedrock_java_state`]) as it was. `None` where Bedrock has no such block. (As the newest version has it, also
/// while a conversion to an older one runs.)
pub(crate) fn java_bedrock_state(state: &mctk_java::BlockState) -> Option<mctk_nbt::NamedTag> {
    mctk_mapping::in_newest(|| bedrock_state_of(state))
}

fn bedrock_state_of(state: &mctk_java::BlockState) -> Option<mctk_nbt::NamedTag> {
    let m = mctk_mapping::mappings();
    if let Some(b) = m.java_to_bedrock(state) {
        return Some(b.to_nbt());
    }
    if m.is_known_java(&mctk_java::BlockState::new(state.name.clone())) {
        return None;
    }
    let mut states = mctk_nbt::Compound::new();
    for (k, v) in &state.properties {
        let tag = match v.split_once(':') {
            Some(("b", n)) => n.parse().ok().map(mctk_nbt::Tag::Byte),
            Some(("s", n)) => n.parse().ok().map(mctk_nbt::Tag::Short),
            Some(("i", n)) => n.parse().ok().map(mctk_nbt::Tag::Int),
            _ => Some(mctk_nbt::Tag::String(v.clone())),
        };
        if let Some(t) = tag {
            states.insert(k.clone(), t);
        }
    }
    Some(mctk_mapping::BedrockBlock { name: state.name.clone(), states }.to_nbt())
}

/// The Java block state for a numeric id and data value (console worlds and Java chunks from
/// before 1.13), from the game's own upgrade tables; the rough name table when it has no entry.
pub(crate) fn legacy_java_state(id: u16, data: u8) -> mctk_java::BlockState {
    match mctk_mapping::legacy::legacy().block(id, data) {
        Some(s) => s.clone(),
        None => mctk_java::BlockState::new(legacy_name(id)),
    }
}

/// Whether a block name is water or grows in it, so the map shows water over it.
pub(crate) fn is_water(name: &str) -> bool {
    let n = name.trim_start_matches("minecraft:");
    n == "water" || n == "flowing_water" || n == "bubble_column" || n.contains("kelp") && n != "dried_kelp_block" || n.contains("seagrass")
}

/// The map's name for a Java block: its id, with the states the map draws by ("oak_log#x" for a
/// log lying along x, "water#3" for flowing liquid; falling liquid is 8 and up) and, for grass
/// and leaves, the biome whose color they take ("grass_block@plains").
pub(crate) fn java_map_name(b: &mctk_java::BlockState, biome: Option<&str>) -> String {
    // Logs and pillars lying on their side look different.
    if let Some(a) = b.properties.get("axis").map(String::as_str).filter(|a| *a != "y") {
        return format!("{}#{a}", b.name);
    }
    if matches!(b.name.as_str(), "minecraft:water" | "minecraft:lava") {
        if let Some(level) = b.properties.get("level").filter(|l| *l != "0") {
            return format!("{}#{level}", b.name);
        }
    }
    let n = b.name.trim_start_matches("minecraft:");
    let tinted = matches!(n, "grass_block" | "short_grass" | "tall_grass" | "fern" | "large_fern" | "vine" | "sugar_cane")
        || matches!(n, "oak_leaves" | "jungle_leaves" | "acacia_leaves" | "dark_oak_leaves" | "mangrove_leaves");
    match biome.filter(|_| tinted) {
        Some(bm) => format!("{n}@{}", bm.trim_start_matches("minecraft:")),
        None => b.name.clone(),
    }
}

/// A Java chunk drawn from all of its NBT: any version, and whatever [`top_blocks`] does not know.
fn paint_whole(nbt: &[u8], max_y: i32, min_y: i32) -> Option<Box<Painted>> {
    let root = mctk_nbt::from_bytes(nbt, mctk_nbt::Flavor::Java).ok()?;
    let chunk = Chunk::from_nbt_read_only(root).ok()?;
    let mut cols = [None; 256];
    let view = JavaView::new(&chunk, max_y, min_y);
    for z in 0..16 {
        for x in 0..16 {
            cols[z * 16 + x] = match &view {
                Some(v) => v.column(x, z, max_y, min_y),
                None => make_column(|visit| java_visit(&chunk, x, z, max_y, min_y, visit)),
            };
        }
    }
    Some(paint(&cols, |x, z, y| java_biome(&chunk, x, z, y)))
}

/// The biome of a Java chunk at a column and height (1.18 and later keep one per 4 x 4 x 4 cell).
fn java_biome(chunk: &Chunk, x: usize, z: usize, y: i32) -> u16 {
    let sy = y.div_euclid(16);
    let Some(bm) = chunk.sections.iter().find(|s| s.y as i32 == sy).and_then(|s| s.biomes.as_ref()) else {
        return 0;
    };
    let ly = y.rem_euclid(16) as usize;
    intern_biome(bm.get((ly / 4) * 16 + (z / 4) * 4 + x / 4))
}

/// The biome of a Bedrock chunk at a column and height, from its `Data3D` record.
fn bedrock_biome(d: &mctk_bedrock::Data3D, floor: i32, x: usize, z: usize, y: i32) -> u16 {
    bedrock_biome_name(d, floor, x, z, y).map_or(0, intern_biome)
}

/// A Bedrock subchunk as the map reads it.
struct BedrockView {
    blocks: mctk_bedrock::BlockStorage,
    /// What each block of its palette is to the map, worked out once a column shows it (`None`: not drawn).
    cells: Vec<std::cell::OnceCell<Option<Resolved>>>,
}

impl BedrockView {
    fn new(raw: &[u8]) -> Option<Self> {
        let SubChunkBody::Palettized(storages) = SubChunk::parse(raw).ok()?.body else { return None };
        let blocks = storages.into_iter().next()?;
        let cells = vec![Default::default(); blocks.palette.len()];
        Some(BedrockView { blocks, cells })
    }

    fn at(&self, i: usize) -> Option<Resolved> {
        let k = self.blocks.indices[i] as usize;
        *self.cells[k].get_or_init(|| {
            // (By its Java name: Bedrock spells many differently, `deadbush`, `tallgrass`...)
            let name = bedrock_java_state(&self.blocks.palette[k]).name;
            (!hidden_block(&name)).then(|| resolve(&name))
        })
    }
}

/// The columns of a Bedrock chunk, from its subchunks (the highest first). Each is read once a column gets down to it: most
/// of them lie under the ground.
fn bedrock_columns(subs: &[(i8, &Vec<u8>)], max_y: i32, min_y: i32) -> [Option<Column>; 256] {
    let views: Vec<std::cell::OnceCell<Option<BedrockView>>> = subs.iter().map(|_| Default::default()).collect();
    std::array::from_fn(|k| {
        let (x, z) = (k % 16, k / 16);
        build_column(|visit| {
            for ((sy, raw), view) in subs.iter().zip(&views) {
                let heights = (0..16).rev().map(|y| (y, i32::from(*sy) * 16 + y as i32)).filter(|(_, by)| (min_y..=max_y).contains(by));
                for (y, by) in heights {
                    let Some(view) = view.get_or_init(|| BedrockView::new(raw)) else { break };
                    if view.at(mctk_bedrock::block_index(x, y, z)).is_some_and(|r| !visit(r, by)) {
                        return;
                    }
                }
            }
        })
    })
}

/// The name of the biome of a Bedrock chunk at a column and height (see [`bedrock_biome`]).
pub(crate) fn bedrock_biome_name(d: &mctk_bedrock::Data3D, floor: i32, x: usize, z: usize, y: i32) -> Option<&'static str> {
    use mctk_bedrock::BiomeStorage;
    if d.biomes.is_empty() {
        return None;
    }
    let section = ((y - floor).div_euclid(16)).clamp(0, d.biomes.len() as i32 - 1) as usize;
    // A "same as below" storage repeats the nearest one beneath it.
    let found = (0..=section).rev().find_map(|i| match &d.biomes[i] {
        BiomeStorage::Palettized { palette, indices, .. } => Some((palette, indices)),
        BiomeStorage::CopyPrevious => None,
    });
    let (palette, indices) = found?;
    let i = mctk_bedrock::block_index(x, y.rem_euclid(16) as usize, z);
    // Under its Java name (Bedrock's `roofed_forest` is Java's `dark_forest`).
    let id = *indices.get(i).and_then(|k| palette.get(*k as usize))?;
    mctk_mapping::mappings().bedrock_biome_to_java(id).or_else(|| numeric_biome(id))
}

/// What a palette entry of a Java section is to the map, worked out once for the chunk.
#[derive(Clone, Copy)]
enum Cell {
    Air,
    /// Not drawn (a barrier and the like).
    Hidden,
    /// Worked out (in `SectionView::plain`) only if a column shows it.
    Plain,
    /// Grass, leaves and the like, whose color depends on the biome (resolved per biome).
    Tinted,
}

/// What a block state is to the map, and the name it has there when no biome is known.
fn cell_of(b: &mctk_java::BlockState) -> (Cell, String) {
    if b.is_air() {
        return (Cell::Air, String::new());
    }
    let name = java_map_name(b, None);
    let cell = if java_map_name(b, Some("x")).contains('@') {
        Cell::Tinted
    } else if hidden_block(&name) {
        Cell::Hidden
    } else {
        Cell::Plain
    };
    (cell, name)
}

struct SectionView<'a> {
    y: i32,
    blocks: &'a mctk_java::PalettedContainer<mctk_java::BlockState>,
    biomes: Option<&'a mctk_java::PalettedContainer<String>>,
    cells: Vec<Cell>,
    plain: Vec<(String, std::cell::OnceCell<Resolved>)>,
    /// Tinted blocks as met, by (palette entry, biome palette entry).
    tinted: std::cell::RefCell<std::collections::HashMap<(u16, u16), Option<Resolved>>>,
}

/// A Java chunk's blocks ready for reading columns from, without working out each block's name
/// again for every column.
struct JavaView<'a>(Vec<SectionView<'a>>);

impl<'a> JavaView<'a> {
    /// `None` when a section is in the pre-1.13 format (read the slow way).
    fn new(chunk: &'a Chunk, max_y: i32, min_y: i32) -> Option<Self> {
        let mut secs = Vec::new();
        for s in chunk.sections.iter().rev().filter(|s| s.y as i32 * 16 <= max_y && s.y as i32 * 16 + 15 >= min_y) {
            match &s.blocks {
                Some(BlockStorage::Palette(p)) => {
                    if p.palette.iter().all(|b| b.is_air()) {
                        continue;
                    }
                    let mut plain = Vec::with_capacity(p.palette.len());
                    let cells = p
                        .palette
                        .iter()
                        .map(|b| {
                            let (cell, name) = cell_of(b);
                            plain.push((name, std::cell::OnceCell::new()));
                            cell
                        })
                        .collect::<Vec<_>>();
                    secs.push(SectionView { y: s.y as i32, blocks: p, biomes: s.biomes.as_ref(), cells, plain, tinted: Default::default() });
                }
                Some(BlockStorage::Legacy { .. }) => return None,
                None => {}
            }
        }
        Some(JavaView(secs))
    }

    /// The column at `x`, `z` (as [`java_visit`] and [`make_column`] make it).
    fn column(&self, x: usize, z: usize, max_y: i32, min_y: i32) -> Option<Column> {
        build_column(|visit| {
            for s in &self.0 {
                for y in (0..16usize).rev() {
                    let by = s.y * 16 + y as i32;
                    if by < min_y || by > max_y {
                        continue;
                    }
                    let i = mctk_java::block_index(x, y, z);
                    let k = s.blocks.indices[i];
                    let r = match s.cells[k as usize] {
                        Cell::Air | Cell::Hidden => continue,
                        Cell::Plain => {
                            let (name, once) = &s.plain[k as usize];
                            *once.get_or_init(|| resolve(name))
                        }
                        Cell::Tinted => {
                            let bi = s.biomes.map(|bm| (bm.indices[(y / 4) * 16 + (z / 4) * 4 + x / 4], bm));
                            let key = (k, bi.map_or(u16::MAX, |b| b.0));
                            let cached = s.tinted.borrow().get(&key).copied();
                            match cached {
                                Some(Some(r)) => r,
                                Some(None) => continue,
                                None => {
                                    let name = java_map_name(&s.blocks.palette[k as usize], bi.map(|(j, bm)| bm.palette[j as usize].as_str()));
                                    let r = (!hidden_block(&name)).then(|| resolve(&name));
                                    s.tinted.borrow_mut().insert(key, r);
                                    match r {
                                        Some(r) => r,
                                        None => continue,
                                    }
                                }
                            }
                        }
                    };
                    if !visit(r, by) {
                        return;
                    }
                }
            }
        })
    }
}

/// Reports a Java chunk column's blocks from the top down (see ``make_column``).
fn java_visit(chunk: &Chunk, x: usize, z: usize, max_y: i32, min_y: i32, visit: &mut dyn FnMut(&str, i32) -> bool) {
    for s in chunk
        .sections
        .iter()
        .rev()
        .filter(|s| s.y as i32 * 16 <= max_y && s.y as i32 * 16 + 15 >= min_y)
    {
        match &s.blocks {
            Some(BlockStorage::Palette(p)) => {
                if p.palette.iter().all(|b| b.is_air()) {
                    continue;
                }
                for y in (0..16)
                    .rev()
                    .filter(|y| (min_y..=max_y).contains(&(s.y as i32 * 16 + *y as i32)))
                {
                    let b = p.get(mctk_java::block_index(x, y, z));
                    if b.is_air() {
                        continue;
                    }
                    let biome = s.biomes.as_ref().map(|bm| bm.get((y / 4) * 16 + (z / 4) * 4 + x / 4).as_str());
                    let name = java_map_name(b, biome);
                    if !visit(&name, s.y as i32 * 16 + y as i32) {
                        return;
                    }
                }
            }
            Some(BlockStorage::Legacy { ids, data }) => {
                for y in (0..16)
                    .rev()
                    .filter(|y| (min_y..=max_y).contains(&(s.y as i32 * 16 + *y as i32)))
                {
                    let i = mctk_java::block_index(x, y, z);
                    let id = ids[i];
                    if id == 0 {
                        continue;
                    }
                    let name = java_map_name(&legacy_java_state(id, data.get(i).copied().unwrap_or(0)), None);
                    if !visit(&name, s.y as i32 * 16 + y as i32) {
                        return;
                    }
                }
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod edition_names {
    use super::*;
    use mctk_nbt::{Compound, NamedTag, Tag};

    fn entry(name: &str, states: &[(&str, Tag)]) -> NamedTag {
        let mut s = Compound::new();
        for (k, v) in states {
            s.insert((*k).into(), v.clone());
        }
        let mut c = Compound::new();
        c.insert("name".into(), Tag::String(name.into()));
        c.insert("states".into(), Tag::Compound(s));
        NamedTag { name: String::new(), tag: Tag::Compound(c) }
    }

    #[test]
    fn bedrock_and_legacy_blocks_get_java_names() {
        assert_eq!(bedrock_java_state(&entry("minecraft:deadbush", &[])).name, "minecraft:dead_bush");
        let log = bedrock_java_state(&entry("minecraft:oak_log", &[("pillar_axis", Tag::String("x".into()))]));
        assert_eq!((log.name.as_str(), log.properties.get("axis").map(String::as_str)), ("minecraft:oak_log", Some("x")));
        // Console / pre-1.13 numeric ids keep their data value.
        assert_eq!(legacy_java_state(32, 0).name, "minecraft:dead_bush");
        assert_eq!(legacy_java_state(31, 1).name, "minecraft:short_grass");
        assert_eq!(legacy_java_state(35, 14).name, "minecraft:red_wool");
        let stairs = legacy_java_state(53, 6);
        assert_eq!(stairs.properties.get("half").map(String::as_str), Some("top"));
    }

    /// The columns of a Bedrock chunk: a plant with the ground under it, water with how deep it is, what nobody can see left
    /// out, and only the heights asked for. A subchunk that cannot be read is passed over.
    #[test]
    fn a_bedrock_column_is_read_from_the_top_down() {
        let sub = |blocks: &[(usize, usize, &str)]| {
            let mut s = mctk_bedrock::BlockStorage::filled(entry("minecraft:air", &[]));
            for &(x, y, name) in blocks {
                s.set(mctk_bedrock::block_index(x, y, 3), &entry(name, &[]));
            }
            SubChunk { version: 9, y: None, body: SubChunkBody::Palettized(vec![s]) }.encode().unwrap()
        };
        let high = sub(&[(0, 3, "minecraft:deadbush"), (0, 2, "minecraft:grass_block"), (1, 9, "minecraft:barrier"), (2, 0, "minecraft:water")]);
        let low = sub(&[(0, 15, "minecraft:stone"), (1, 5, "minecraft:gold_block"), (2, 15, "minecraft:water"), (2, 14, "minecraft:sand")]);
        let (broken, void) = (vec![9, 1, 0, 255], sub(&[]));
        let subs = [(5, &void), (4, &high), (3, &broken), (2, &low), (-4, &void)];
        let name = |id: u16| block_name(id).unwrap_or_default();
        let seen = |max_y: i32, min_y: i32| {
            let cols = bedrock_columns(&subs, max_y, min_y);
            assert!((0..256).all(|k| cols[k].is_some() == (48..51).contains(&k) || k == 49), "three columns of row 3");
            [0, 1, 2].map(|x| cols[48 + x].map(|c| (name(c.over), name(c.base), c.oy, c.gy, c.water)))
        };
        let there = |over: &str, base: &str, oy: i32, gy: i32, water: i32| Some((over.to_string(), base.to_string(), oy, gy, water));
        assert_eq!(seen(i32::MAX, i32::MIN), [there("dead_bush", "grass_block", 67, 66, 0), there("", "gold_block", 37, 37, 0), there("", "water", 64, 46, 2)]);
        assert_eq!(seen(66, 40), [there("", "grass_block", 66, 66, 0), None, there("", "water", 64, 46, 2)]);
        assert_eq!(seen(47, i32::MIN), [there("", "stone", 47, 47, 0), there("", "gold_block", 37, 37, 0), there("", "water", 47, 46, 1)]);
    }
}

#[cfg(test)]
mod drawing_order {
    use super::*;

    /// Chunks strewn over the whole of a world, some of them at its farthest corners.
    fn strewn() -> Vec<(i32, i32)> {
        let step = |i: i32, by: i32, across: i32| (i.wrapping_mul(by) & i32::MAX) % across - across / 2;
        (0..9000).map(|i| (step(i, 7919, 300), step(i, 104_729, 300))).chain([(1_875_000, -1_875_000), (-1_875_000, 60_000), (i32::MAX, i32::MIN), (46_400, 0)]).collect()
    }

    #[test]
    fn the_chunks_nearest_the_view_are_drawn_first() {
        let at = strewn();
        let far = |i: usize, view: (i32, i32)| {
            let off = |a: i32, v: i32| (a as i128 - ((v >> 2) * 4 + 2) as i128).pow(2);
            off(at[i].0, view.0) + off(at[i].1, view.1)
        };
        let mut q = Queue::new(at.len());
        let mut left: std::collections::BTreeSet<usize> = (0..at.len()).collect();
        // (A few from each place the view comes by, then all the rest from the last one.)
        let views = [(0, 0), (1, 3), (-70, 40), (1_874_990, -1_874_990)].into_iter().flat_map(|v| [v; 60]).chain(std::iter::repeat((-3, 5)));
        for view in views {
            let Some(i) = q.take(view, |i| at[i]) else { break };
            assert!(left.remove(&i), "drawn once");
            assert!(left.len() % 50 > 0 || left.iter().all(|o| far(*o, view) >= far(i, view)), "{:?} from {view:?}", at[i]);
        }
        assert!(left.is_empty());
    }

    #[test]
    fn the_squares_nearest_the_view_are_taken_first() {
        let all: Vec<(i32, i32)> = (-4..4).flat_map(|x| (-4..4).map(move |z| (x, z))).collect();
        for (view, first) in [((0, 0), (0, 0)), ((-39, 38), (-2, 1)), ((i32::MAX, i32::MIN), (3, -4))] {
            let mut left = all.clone();
            let taken: Vec<_> = std::iter::from_fn(|| take_nearest(&mut left, view)).collect();
            assert_eq!((taken.len(), taken[0]), (64, first));
            let off = |v: i32, s: i32| (v as i128 - v.clamp(s * 32, s * 32 + 31) as i128).pow(2);
            assert!(taken.is_sorted_by_key(|s| off(view.0, s.0) + off(view.1, s.1)));
        }
    }

    /// A save where a square cannot be read ahead, and which counts what is let go of.
    struct Awkward(Mutex<Vec<(i32, i32)>>);

    impl Save<()> for Awkward {
        fn draw(&self, c: &Stored<()>) -> Option<Box<Painted>> {
            assert!(!self.0.lock().unwrap().contains(&square_of(c.0, c.1)), "let go of too early");
            (c.0 % 60 > 0).then(|| paint(&[None; 256], |_, _, _| 0))
        }

        fn read_ahead(&self, square: (i32, i32)) {
            assert!(square.0 != 1, "a helper breaks down");
        }

        fn leave(&self, square: (i32, i32)) {
            self.0.lock().unwrap().push(square);
        }
    }

    #[test]
    fn helpers_end_with_the_drawing_and_each_square_is_let_go_of_once() {
        let all: Vec<_> = (0..40).map(|i| (i * 20, 0, ())).collect();
        let (progress, save) = (MapProgress::default(), Awkward(Mutex::default()));
        draw_chunks(&all, "test", &progress, None, &save).unwrap();
        assert_eq!(progress.done.load(Ordering::Relaxed), 40);
        // (A third of them could not be read.)
        assert_eq!(progress.fresh.lock().unwrap().len(), 26);
        assert_eq!(picture(&progress).width, 781 * 16);
        let mut left = save.0.into_inner().unwrap();
        left.sort_unstable();
        assert_eq!(left, (0..25).map(|x| (x, 0)).filter(|s| all.iter().any(|c| square_of(c.0, c.1) == *s)).collect::<Vec<_>>());
        // Nothing to draw: said so.
        assert!(draw_chunks(&all[..0], "test", &MapProgress::default(), None, &Awkward(Mutex::default())).is_err());
    }
}

#[cfg(test)]
mod huge_world_window {
    use super::*;

    /// A chunk that is all one color, and which other than those beside it.
    fn tile(cx: i32, cz: i32) -> Box<Painted> {
        let shade = |c: i32| (c.rem_euclid(200) + 20) as u8;
        let rgb = [shade(cx), shade(cz), 9];
        let y = 60 + (cx * 7 + cz * 3).rem_euclid(20);
        paint(&[Some(Column { rgb, y, water: 0, base: intern("stone"), over: 0, gy: y, oy: y }); 256], |_, _, _| 0)
    }

    fn draw(c: &Stored<()>) -> Option<Box<Painted>> {
        Some(tile(c.0, c.1))
    }

    fn around(at: (i32, i32)) -> MapProgress {
        MapProgress { around: Some(at), ..Default::default() }
    }

    /// Whether a picture has the chunk, drawn as it is to be.
    fn shows(img: &MapImage, cx: i32, cz: i32) -> bool {
        let i = (cz - img.min_z) as usize * 16 * img.width + (cx - img.min_x) as usize * 16;
        img.has(cx, cz) && img.albedo[i * 3..i * 3 + 3] == tile(cx, cz).albedo[..3]
    }

    /// A world 1000 chunks across, explored everywhere along two lines (so no chunk set is dense).
    fn world() -> Vec<Stored<()>> {
        (-500..500).flat_map(|i| [(i, 0, ()), (0, if i == 0 { 500 } else { i }, ())]).collect()
    }

    #[test]
    fn the_picture_follows_the_chunk_asked_for() {
        let all = world();
        let picture_at = |p: MapProgress| {
            draw_chunks(&all, "minecraft:overworld", &p, None, &draw).unwrap();
            assert_eq!(*p.world.lock().unwrap(), Some(Extent { min_x: -500, min_z: -500, max_x: 499, max_z: 500 }));
            picture(&p)
        };
        let near = picture_at(MapProgress::default());
        assert!(near.width == MAX_CHUNKS_ACROSS as usize * 16 && shows(&near, 0, 0) && !near.has(450, 0));
        // Far out east: the picture sits there and holds chunks the first one could not.
        let far = picture_at(around((450, 0)));
        assert!(shows(&far, 450, 0) && shows(&far, 340, 0) && !far.has(0, 0));
        // Asked for beyond the world: held to its edge, never an empty or negative picture.
        for at in [9999, i32::MAX] {
            let edge = picture_at(around((at, at)));
            assert!(edge.width == MAX_CHUNKS_ACROSS as usize * 16 && edge.extent().holds(499, 500) && !edge.has(499, 500));
        }
    }

    #[test]
    fn a_picture_of_part_of_a_world_is_of_whole_regions_with_room_around_the_view() {
        let world = Extent { min_x: -333, min_z: 5, max_x: 700, max_z: 401 };
        for at in (-340..710).step_by(7) {
            let e = world.picture((at, 200));
            assert_eq!((e.min_x & 31, e.max_x & 31, e.max_x - e.min_x + 1), (0, 31, MAX_CHUNKS_ACROSS), "{e:?}");
            // (As much room on both sides as makes no picture right beside where it was asked for, or all there is.)
            assert!((at - e.min_x >= 112 || e.min_x <= world.min_x) && (e.max_x - at >= 112 || e.max_x >= world.max_x), "{at}: {e:?}");
        }
        // A side that fits is there whole, and so is a world that fits, however long it is.
        let low = Extent { min_x: 0, min_z: -3, max_x: 1999, max_z: 40 };
        assert_eq!(low.picture((900, 7)), Extent { min_x: 768, min_z: -32, max_x: 1023, max_z: 63 });
        let long = Extent { min_x: 7, min_z: 3, max_x: 30_000, max_z: 4 };
        assert_eq!(long.picture((900, 7)), long);
        // Chunks a save says are at the ends of all numbers.
        let all = Extent { min_x: i32::MIN, min_z: i32::MIN, max_x: i32::MAX, max_z: i32::MAX };
        assert!(all.picture((i32::MIN, i32::MAX)).holds(i32::MIN, i32::MAX));
    }

    /// The picture moves on: what the old one had is copied and the rest drawn, and it is as one drawn afresh there.
    #[test]
    fn a_picture_that_moves_on_is_as_one_drawn_afresh() {
        // (A block of land with holes in it, too wide for one picture.)
        let all: Vec<Stored<()>> = (-40..300).flat_map(|x| (-20..200).map(move |z| (x, z, ()))).filter(|c| (c.0 * 5 + c.1 * 3) % 11 != 0).collect();
        let draws = Mutex::new(Vec::new());
        let counted = |c: &Stored<()>| {
            draws.lock().unwrap().push((c.0, c.1));
            draw(c)
        };
        let picture_at = |p: MapProgress| {
            draw_chunks(&all, "test", &p, None, &counted).unwrap();
            assert_eq!(p.fresh.lock().unwrap().len(), p.total.load(Ordering::Relaxed));
            picture(&p)
        };
        let mut old = picture_at(around((60, 80)));
        // (Not all of it had come in yet when it moved.)
        let lost = [(40, 40), (90, 101), (150, 60)];
        for (cx, cz) in lost {
            let hole = Painted { base: [0; 256], px: [0; 1024], ..*tile(cx, cz) };
            old.put(cx, cz, &hole);
        }
        let (at, old) = (old.extent(), Arc::new(old));
        draws.lock().unwrap().clear();
        let moved = picture_at(MapProgress { have: Mutex::new(Some(old)), ..around((250, 80)) });
        let mut drawn = std::mem::take(&mut *draws.lock().unwrap());
        drawn.sort_unstable();
        let mut want: Vec<(i32, i32)> = all.iter().map(|c| (c.0, c.1)).filter(|c| moved.extent().holds(c.0, c.1) && (!at.holds(c.0, c.1) || lost.contains(c))).collect();
        want.sort_unstable();
        assert!(!want.is_empty() && want.len() < all.len() / 2 && drawn == want, "what the old one had is not drawn again");
        let fresh = picture_at(around((250, 80)));
        assert_eq!(moved.extent(), fresh.extent());
        assert!(moved.blocks == fresh.blocks && moved.heights == fresh.heights && moved.albedo == fresh.albedo && moved.biome == fresh.biome);
        assert!(moved.ground == fresh.ground && moved.top == fresh.top && moved.water == fresh.water && moved.over == fresh.over);
        // (But for the light on its first row and column: the old one had what is beside them.)
        for (i, (a, b)) in moved.rgba.chunks_exact(4).zip(fresh.rgba.chunks_exact(4)).enumerate() {
            assert!(a == b || i < moved.width || i % moved.width == 0, "column {}, {}", i % moved.width, i / moved.width);
        }
    }

    /// The overview has something for every chunk of the world, first roughly and in the end each cell its own chunk.
    #[test]
    fn the_overview_shows_all_of_the_world() {
        for across in [600, 2500] {
            let all: Vec<Stored<()>> = (0..across).flat_map(|i| [(i, i / 3, ()), (i, 700 - i / 4, ()), (i, 9, ())]).collect::<std::collections::HashSet<_>>().into_iter().collect();
            let p = MapProgress { whole: true, ..Default::default() };
            draw_chunks(&all, "test", &p, None, &draw).unwrap();
            assert!(p.fresh.lock().unwrap().is_empty() && p.blank.lock().unwrap().is_none(), "no picture");
            let mut o = p.overview.lock().unwrap().take().expect("overview");
            assert_eq!(o.scale, if across > 1024 { 3 } else { 1 });
            assert!(o.width <= 4096 && o.height <= 4096);
            let mut cells: HashMap<(i32, i32), Vec<[u8; 4]>> = HashMap::new();
            for c in &all {
                cells.entry(((c.0 - o.min_x) / o.scale, (c.1 - o.min_z) / o.scale)).or_default().push(average_cell(&tile(c.0, c.1))[0]);
            }
            for cz in 0..(o.height / OVERVIEW_CELL) as i32 {
                for cx in 0..(o.width / OVERVIEW_CELL) as i32 {
                    let i = (cz as usize * o.width + cx as usize) * OVERVIEW_CELL * 4;
                    let there = [o.rgba[i], o.rgba[i + 1], o.rgba[i + 2], o.rgba[i + 3]];
                    match cells.get(&(cx, cz)) {
                        Some(any) => assert!(any.contains(&there), "cell {cx}, {cz}: {there:?}"),
                        None => assert_eq!(there, [0; 4], "cell {cx}, {cz}"),
                    }
                }
            }
            // The UI is told of all of it.
            let told = std::mem::take(&mut o.changed);
            assert!(cells.keys().all(|c| told.iter().any(|((x, y), (w, h))| (*x..x + w).contains(&(c.0 * 4)) && (*y..y + h).contains(&(c.1 * 4)))));
        }
    }

    /// Put in one by one, in whatever order they come, the chunks are lit as the whole picture is lit at once: there is
    /// no seam where two meet, and none is left where one came in late.
    #[test]
    fn chunks_put_in_in_any_order_leave_no_seams() {
        let mut seed = 7u32;
        let mut random = |below: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) % below
        };
        let (min_x, min_z, across) = (-3, 5, 6);
        // Rough land with water, a hole here and there, and a chunk that was never made.
        let mut chunks: Vec<Tile> = Vec::new();
        for i in (0..across * across).filter(|i| *i != 14) {
            let mut cols: [Option<Column>; 256] = [None; 256];
            for c in &mut cols {
                let y = 60 + random(30) as i32;
                let water = if random(4) == 0 { 1 + random(20) as i32 } else { 0 };
                let rgb = [random(256) as u8, random(256) as u8, random(256) as u8];
                *c = (random(20) > 0).then(|| Column { rgb, y, water, base: intern("stone"), over: 0, gy: y, oy: y });
            }
            chunks.push((min_x + i % across, min_z + i / across, paint(&cols, |_, _, _| 0)));
        }
        for _ in 0..4 {
            for i in (1..chunks.len()).rev() {
                chunks.swap(i, random(i as u32 + 1) as usize);
            }
            let size = across as usize * 16;
            let mut img = MapImage::blank(min_x, min_z, size, size);
            for (cx, cz, p) in &chunks {
                img.put(*cx, *cz, p);
            }
            for i in 0..size * size {
                let (x, z) = (i % size, i / size);
                let there = |i: usize| (img.blocks[i] != 0).then(|| img.heights[i] as i32);
                let albedo = [img.albedo[i * 3], img.albedo[i * 3 + 1], img.albedo[i * 3 + 2]];
                let north = (z > 0).then(|| there(i - size)).flatten();
                let west = (x > 0).then(|| there(i - 1)).flatten();
                let want = there(i).map_or([0; 4], |y| {
                    let [r, g, b] = lit(albedo, y, img.water[i] as i32, north, west, 1.0);
                    [r, g, b, 255]
                });
                assert_eq!(img.rgba[i * 4..i * 4 + 4], want, "column {x}, {z}");
            }
        }
    }

    #[test]
    fn a_world_too_large_for_one_picture_is_cached_whole_with_its_overview() {
        let dir = std::env::temp_dir().join(format!("mctk-shards-test-{}", std::process::id()));
        // (A cross: wide and tall, so the whole of it is more chunks than a picture holds.)
        let coords: Vec<(i32, i32)> = (-2500..2500).flat_map(|i| [(i, 0), (0, if i == 0 { 2500 } else { i })]).collect();
        let all: Vec<Stored<()>> = coords.iter().map(|&(x, z)| (x, z, ())).collect();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("level.dat"), b"x").unwrap();
        let base = crate::tile_cache::Key::for_save(&dir, "test", false).expect("key");
        let draws = AtomicUsize::new(0);
        let counted = |c: &Stored<()>| {
            draws.fetch_add(1, Ordering::Relaxed);
            draw(c)
        };
        // Looked at: only the chunks around the middle are drawn.
        let shards = grid_shards(&base, coords.iter().copied());
        draw_chunks(&all, "test", &MapProgress::default(), Some(&shards), &counted).unwrap();
        assert!(!shards.complete() && draws.load(Ordering::Relaxed) < 1000);
        // The overview draws all the rest (what was drawn already comes out of the cache).
        let shards = grid_shards(&base, coords.iter().copied());
        let whole = || MapProgress { whole: true, ..Default::default() };
        draw_chunks(&all, "test", &whole(), Some(&shards), &counted).unwrap();
        assert!(shards.complete());
        // Opened again (with the manifest): nothing is drawn, anywhere in the world.
        crate::tile_cache::store_manifest(&base, i64::MIN, &coords);
        draws.store(0, Ordering::Relaxed);
        for at in [0, 2400] {
            let p = around((at, 0));
            from_manifest(&Some(base.clone()), "test", &p, false).expect("cached").unwrap();
            assert!(shows(&picture(&p), at, 0));
        }
        let p = whole();
        from_manifest(&Some(base.clone()), "test", &p, false).expect("cached").unwrap();
        assert!(p.overview.lock().unwrap().as_ref().is_some_and(|o| o.rgba.chunks_exact(4).any(|px| px[3] == 255)));
        assert_eq!(draws.load(Ordering::Relaxed), 0);
        // One of its files damaged: the save has to be opened, and what was in that file drawn, in the picture already begun.
        crate::tile_cache::tests::damage(&base.shard(75, 0));
        let p = around((2400, 0));
        assert!(from_manifest(&Some(base.clone()), "test", &p, false).is_none());
        assert!(crate::tile_cache::load_manifest(&base).is_none());
        let begun = p.blank.lock().unwrap().take().expect("a picture");
        draw_chunks(&all, "test", &p, Some(&grid_shards(&base, coords.iter().copied())), &counted).unwrap();
        assert!(draws.load(Ordering::Relaxed) == 32 && p.blank.lock().unwrap().is_none());
        *p.blank.lock().unwrap() = Some(begun);
        let img = picture(&p);
        assert!((2300..2500).all(|x| shows(&img, x, 0)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod big_world_probe {
    /// With MCTK_PROBE_WORLD set to a Bedrock world folder: how the map of it renders and how long it takes.
    #[test]
    fn probe_big_bedrock_world() {
        let Ok(p) = std::env::var("MCTK_PROBE_WORLD") else { return };
        let path = std::path::PathBuf::from(p);
        for whole in [false, true] {
            let t = std::time::Instant::now();
            let prog = super::MapProgress { whole, ..Default::default() };
            super::render_map_with(&path, super::Edition::Bedrock, "minecraft:overworld", None, i32::MIN, &prog).expect("renders");
            let overview = prog.overview.lock().unwrap().as_ref().map(|o| (o.width, o.height));
            println!("render {:?}: overview {overview:?}, picture {:?}, total chunks {}", t.elapsed(), prog.picture.lock().unwrap(), prog.total.load(std::sync::atomic::Ordering::Relaxed));
        }
    }
}

#[cfg(test)]
mod open_probe {
    /// With MCTK_PROBE_MCWORLD set to a .mcworld: how long opening it as a workspace takes.
    #[test]
    fn probe_open_mcworld() {
        let Ok(p) = std::env::var("MCTK_PROBE_MCWORLD") else { return };
        let t = std::time::Instant::now();
        let ws = crate::workspace::Workspace::open(std::path::Path::new(&p), crate::world_picker::UiEdition::Bedrock, &crate::settings::Settings::default(), false, false).expect("opens");
        println!("open took {:?} ({} docs)", t.elapsed(), ws.docs.len());
    }
}
