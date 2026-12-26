//! Top-down map rendering; edition detection and chunk lists come from `mctk-world`.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use mctk_anvil::Region;
use mctk_bedrock::{BedrockWorld, ChunkTag, Key, SubChunk, SubChunkBody};
use mctk_console::{ConsoleChunk, console_block_index};
use mctk_nbt::Tag;
use mctk_java::{BlockStorage, Chunk, JavaWorld};
#[cfg(test)]
pub use mctk_world::detect;
pub use mctk_world::Edition;

/// Approximate map color for a block name (no game textures are used).
pub fn block_color(name: &str) -> [u8; 3] {
    let n = name.trim_start_matches("minecraft:");
    const TABLE: &[(&str, [u8; 3])] = &[
        ("water", [63, 118, 228]),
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
        // How much of its square a plant or leaves covers (the rest shows the ground).
        let cover = texture_info(n.split('@').next().unwrap_or(n)).map_or(
            if kind == Kind::Leaves { 0.8 } else { 0.3 },
            |(_, c)| c,
        );
        let liquid = matches!(bare(n), "water" | "flowing_water");
        let res = Resolved { id: intern(n), rgb: surface_color(n), kind, cover, liquid };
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
    let mut top: Option<(Resolved, i32)> = None;
    let mut ground: Option<(Resolved, i32)> = None;
    let (mut water, mut below) = (0, 0);
    each(&mut |r, y| {
        match top {
            None => {
                top = Some((r, y));
                if r.kind == Kind::Water {
                    water = 1;
                }
                r.kind != Kind::Solid
            }
            Some((t, _)) => {
                below += 1;
                if t.kind == Kind::Water {
                    if r.kind == Kind::Water && water < 80 {
                        water += 1;
                        return true;
                    }
                    // What is under the water shows through it.
                    if r.kind != Kind::Water {
                        ground = Some((r, y));
                    }
                    return false;
                }
                if matches!(r.kind, Kind::Plant | Kind::Leaves) {
                    return below < 40;
                }
                ground = Some((r, y));
                false
            }
        }
    });
    let (t, y) = top?;
    Some(match (t.kind, ground) {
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
            let gy = g.map_or(y - water, |(_, gy)| gy);
            // The water block itself (a source, or flowing at some level); kelp and the like
            // under the surface are drawn as water.
            let base = if t.liquid { t.id } else { intern("water") };
            Column { rgb: g.map_or(t.rgb, |(g, _)| g.rgb), y, water, base, over: 0, gy, oy: y }
        }
        _ => Column { rgb: t.rgb, y, water: 0, base: t.id, over: 0, gy: y, oy: y },
    })
}

/// A drawn chunk: its pixels (lit as far as the chunk itself allows, for showing while the rest is
/// still being drawn) and what is needed to light it properly and to draw it in detail.
#[derive(Clone)]
pub struct Painted {
    /// 16 x 16 RGBA.
    pub px: Vec<u8>,
    /// The block at the bottom of each column, and the plant or leaves over it (0 for none).
    pub base: Vec<u16>,
    pub over: Vec<u16>,
    /// The unlit color of each column (RGB), its height for lighting, and its water depth.
    pub albedo: Vec<u8>,
    pub y: Vec<i16>,
    pub water: Vec<u8>,
    /// The height of the ground block, of the plant or leaves over it (see [`MapImage`]), and the
    /// biome the column stands in (see [`biome_name`]; 0 when the save does not say).
    pub ground: Vec<i16>,
    pub top: Vec<i16>,
    pub biome: Vec<u16>,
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
fn paint(cols: &[Option<Column>; 256], biome_at: impl Fn(usize, usize, i32) -> u16) -> Painted {
    let mut px = vec![0u8; 16 * 16 * 4];
    let (mut base, mut over) = (vec![0u16; 256], vec![0u16; 256]);
    let (mut albedo, mut ys, mut water) = (vec![0u8; 768], vec![0i16; 256], vec![0u8; 256]);
    let (mut ground, mut top, mut biome) = (vec![0i16; 256], vec![0i16; 256], vec![0u16; 256]);
    for z in 0..16 {
        for x in 0..16 {
            let Some(c) = cols[z * 16 + x] else { continue };
            let n = (z > 0).then(|| cols[(z - 1) * 16 + x]).flatten().map(|c| c.y);
            let w = (x > 0).then(|| cols[z * 16 + x - 1]).flatten().map(|c| c.y);
            let rgb = lit(c.rgb, c.y, c.water, n, w, 1.0);
            let i = (z * 16 + x) * 4;
            px[i..i + 3].copy_from_slice(&rgb);
            px[i + 3] = 255;
            let k = z * 16 + x;
            base[k] = c.base;
            over[k] = c.over;
            albedo[k * 3..k * 3 + 3].copy_from_slice(&c.rgb);
            ys[k] = c.y.clamp(-32768, 32767) as i16;
            water[k] = c.water.clamp(0, 255) as u8;
            ground[k] = c.gy.clamp(-32768, 32767) as i16;
            top[k] = c.oy.clamp(-32768, 32767) as i16;
            // The biome where the column meets the air (the surface of water, the ground of land).
            biome[k] = biome_at(x, z, if c.water > 0 { c.y } else { c.gy });
        }
    }
    Painted { px, base, over, albedo, y: ys, water, ground, top, biome }
}
/// The average color of a block's texture in the resource pack, if the pack has one. Worked
/// out once per name (the decoding is done without holding the shared list).
fn texture_info(name: &str) -> Option<([u8; 3], f32)> {
    type Averages = std::collections::HashMap<String, Option<([u8; 3], f32)>>;
    static CACHE: std::sync::LazyLock<Mutex<(Option<std::path::PathBuf>, Averages)>> =
        std::sync::LazyLock::new(|| Mutex::new((None, Averages::new())));
    let pack = crate::icons::pack_texture("block/stone.png");
    {
        let mut cache = CACHE.lock().ok()?;
        if cache.0 != pack {
            *cache = (pack.clone(), Averages::new());
        }
        if let Some(c) = cache.1.get(name) {
            return *c;
        }
    }
    // "oak_log#x": a block on its side, seen from above as its side texture.
    let (base, sided) = name.split_once('#').map_or((name, false), |(b, _)| (b, true));
    let files = texture_files(base, sided);
    let found = files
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
        });
    CACHE.lock().ok()?.1.insert(name.to_string(), found);
    found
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
    let plain = bare(n);
    let biome = n.split_once('@').map(|(_, b)| b);
    let tinted = plain == "grass_block"
        || plain.ends_with("grass")
        || plain.ends_with("fern")
        || plain == "vine"
        || plain == "lily_pad"
        || matches!(plain, "oak_leaves" | "jungle_leaves" | "acacia_leaves" | "dark_oak_leaves" | "mangrove_leaves" | "birch_leaves" | "spruce_leaves" | "leaves");
    if let Some(t) = texture_average(n.split('@').next().unwrap_or(n)) {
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
    fn ready(min_x: i32, min_z: i32, width: usize, height: usize) -> Self {
        fn touch<T: Default>(v: &mut [T]) {
            for i in (0..v.len()).step_by(4096 / size_of::<T>()) {
                v[i] = std::hint::black_box(T::default());
            }
        }
        let mut img = MapImage::blank(min_x, min_z, width, height);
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

    /// Lights a column by the ones north and west of it, as they are in the picture now.
    fn relight(&mut self, x: usize, z: usize) {
        let (w, i) = (self.width, z * self.width + x);
        if self.blocks[i] == 0 {
            return;
        }
        let north = (z > 0 && self.blocks[i - w] != 0).then(|| self.heights[i - w] as i32);
        let west = (x > 0 && self.blocks[i - 1] != 0).then(|| self.heights[i - 1] as i32);
        let albedo = [self.albedo[i * 3], self.albedo[i * 3 + 1], self.albedo[i * 3 + 2]];
        let rgb = lit(albedo, self.heights[i] as i32, self.water[i] as i32, north, west, 1.0);
        self.rgba[i * 4..i * 4 + 3].copy_from_slice(&rgb);
    }
}

/// Largest map rendered at one pixel per block; bigger areas are capped around the
/// densest region of chunks.
pub const MAX_CHUNKS_ACROSS: i32 = 256;

/// A world whose chunks cover no more than this many (as a box) is drawn whole, however wide (a long, low world).
pub const MAX_CHUNKS_AREA: i32 = MAX_CHUNKS_ACROSS * MAX_CHUNKS_ACROSS;

/// The most pixels across the overview of a world wider than that (a cell of several chunks per
/// pixel beyond it), so a world of any size costs at most this squared.
const OVERVIEW_PIXELS: i32 = 1024;

/// Pixels across one cell of the overview (each cell's chunk, 16 across, shrunk to this many by averaging).
pub const OVERVIEW_CELL: usize = 4;

/// A coarse picture of a whole world too big to draw block by block: a cell of `OVERVIEW_CELL` pixels across per
/// `scale` × `scale` chunks, drawn from the chunk at hand in each (transparent where there is none).
pub struct Overview {
    pub min_x: i32,
    pub min_z: i32,
    pub scale: i32,
    /// Pixels across and down (cells times `OVERVIEW_CELL`).
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// A chunk's drawn columns shrunk to `OVERVIEW_CELL` pixels across: each the mean color of the columns it covers
/// (None where there are none).
fn average_cell(p: &Painted) -> Option<Vec<Option<[u8; 3]>>> {
    let k = 16 / OVERVIEW_CELL;
    let mut out = vec![None; OVERVIEW_CELL * OVERVIEW_CELL];
    let mut any = false;
    for cy in 0..OVERVIEW_CELL {
        for cx in 0..OVERVIEW_CELL {
            let (mut sum, mut n) = ([0u32; 3], 0u32);
            for y in cy * k..(cy + 1) * k {
                for x in cx * k..(cx + 1) * k {
                    let px = &p.px[(y * 16 + x) * 4..(y * 16 + x) * 4 + 4];
                    if px[3] > 0 {
                        for c in 0..3 {
                            sum[c] += px[c] as u32;
                        }
                        n += 1;
                    }
                }
            }
            if n > 0 {
                out[cy * OVERVIEW_CELL + cx] = Some([(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8]);
                any = true;
            }
        }
    }
    any.then_some(out)
}

/// Where a picture sits: its first chunk (x, z), and its width and height in pixels.
pub type Layout = (i32, i32, usize, usize);

/// Progress of a map render, read by the UI while worker threads fill it in.
#[derive(Default)]
pub struct MapProgress {
    pub done: AtomicUsize,
    /// Chunks to draw; 0 while the world is still being scanned.
    pub total: AtomicUsize,
    cancelled: AtomicBool,
    /// Where the picture sits, once known.
    pub layout: Mutex<Option<Layout>>,
    /// Where the picture the UI has already sits: its chunks are drawn over when they are the same.
    pub have: Mutex<Option<Layout>>,
    /// Else the picture to put the chunks in, made empty while the first of them are drawn.
    pub blank: Mutex<Option<MapImage>>,
    /// The chunks of the picture drawn since the UI last took them: it puts them in as they come, so the map fills in
    /// while it renders.
    pub fresh: Mutex<Vec<Tile>>,
    /// The chunk the view is over: the chunks nearest it are drawn first (set by the UI, so it
    /// follows panning; the middle of the world until then).
    pub focus: Mutex<Option<(i32, i32)>>,
    /// The chunk a world bigger than [`MAX_CHUNKS_ACROSS`] is drawn around (the middle of its
    /// chunks when `None`); the UI moves it as the view pans out of the picture.
    pub around: Mutex<Option<(i32, i32)>>,
    /// Set when the overview of a big world is already made (drawing the picture around a new
    /// place does not read the rest of the world again).
    pub skip_overview: AtomicBool,
    /// Draws every chunk of the world only to fill the disk cache (no picture), on `threads` cores
    /// (0: all of them).
    pub cache_only: AtomicBool,
    pub threads: AtomicUsize,
    /// A console save's time of day, read here while the save is open (opening it again on the
    /// interface thread stalled the first 3D frame).
    pub console_time: std::sync::OnceLock<Option<i64>>,
}

impl MapProgress {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.load(Ordering::Relaxed);
        (total > 0).then(|| (self.done.load(Ordering::Relaxed) as f32 / total as f32).min(1.0))
    }
}

/// One rendered chunk: 16 Ã— 16 RGBA pixels (transparent where nothing was drawn) and the block
/// each column shows.
pub type Tile = (i32, i32, Painted);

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
fn give_way() -> bool {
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
fn picture(progress: &MapProgress) -> MapImage {
    let (min_x, min_z, width, height) = progress.layout.lock().unwrap().expect("where the picture is");
    let mut img = progress.blank.lock().unwrap().take().expect("a picture to put them in");
    assert_eq!((img.min_x, img.min_z, img.width, img.height), (min_x, min_z, width, height));
    for (cx, cz, p) in progress.fresh.lock().unwrap().drain(..) {
        img.put(cx, cz, &p);
    }
    img
}

/// How a render ends: with the overview of a world wider than the picture. (The picture's chunks are handed over one by
/// one before that, in [`MapProgress::fresh`].)
type Drawn = Result<Option<std::sync::Arc<Overview>>, String>;

/// A chunk from the disk cache if it is there, else drawn by `make` (and put in the cache).
fn through(shards: &Option<crate::tile_cache::Shards>, shard: (i32, i32), chunk: (i32, i32), make: impl FnOnce() -> Option<Painted>) -> Option<Painted> {
    if let Some(s) = shards {
        if let Some(p) = s.take(shard, chunk) {
            return Some(p);
        }
    }
    let p = make()?;
    if let Some(s) = shards {
        s.put(shard, chunk, &p);
    }
    Some(p)
}

/// The shard (32 × 32 chunks, like a Java region) a chunk of a save without region files is in.
fn grid_shard(cx: i32, cz: i32) -> (i32, i32) {
    (cx >> 5, cz >> 5)
}

/// The cache of a save by blocks of 32 × 32 chunks, for the chunks in `coords`.
fn grid_shards(base: &crate::tile_cache::Key, coords: impl Iterator<Item = (i32, i32)>) -> crate::tile_cache::Shards {
    let mut counts: BTreeMap<(i32, i32), usize> = BTreeMap::new();
    for (x, z) in coords {
        *counts.entry(grid_shard(x, z)).or_default() += 1;
    }
    crate::tile_cache::Shards::new(counts.into_iter().map(|(at, n)| (at, base.shard(at.0, at.1), n)).collect())
}

/// A save whose chunks are all in the disk cache, drawn without opening it at all.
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
    let all: Vec<(i32, i32, (i32, i32))> = chunks.iter().map(|&(x, z)| (x, z, (x, z))).collect();
    let shards = Some(shards);
    let r = draw_chunks(&all, dimension, progress, |&(cx, cz)| through(&shards, grid_shard(cx, cz), (cx, cz), || None));
    if shards.as_ref().is_some_and(|s| s.broken()) {
        crate::tile_cache::drop_manifest(base);
    }
    Some(r)
}

/// Once every chunk of a save is in the cache, writes the list of them (see `from_manifest`).
fn finish_manifest(base: &Option<crate::tile_cache::Key>, shards: &Option<crate::tile_cache::Shards>, extra: i64, coords: impl Iterator<Item = (i32, i32)>) {
    if let (Some(base), Some(shards)) = (base, shards) {
        if shards.complete() {
            let chunks: Vec<(i32, i32)> = coords.collect();
            crate::tile_cache::store_manifest(base, extra, &chunks);
        }
    }
}
/// Draws the chunks in `all` (chunk x, chunk z, what is needed to read it) on every core.
/// `draw` returns a chunk's 16 Ã— 16 RGBA pixels, or `None` when it cannot be read.
fn draw_chunks<T: Sync>(
    all: &[(i32, i32, T)],
    dimension: &str,
    progress: &MapProgress,
    draw: impl Fn(&T) -> Option<Painted> + Sync,
) -> Drawn {
    if all.is_empty() {
        return Err(t!("world.no_chunks_in", dimension = dimension));
    }
    // Only to fill the disk cache: every chunk drawn (and put in it by draw), no picture.
    if progress.cache_only.load(Ordering::Relaxed) {
        let threads = match progress.threads.load(Ordering::Relaxed) {
            0 => std::thread::available_parallelism().map_or(4, |n| n.get()),
            n => n,
        };
        progress.done.store(0, Ordering::Relaxed);
        progress.total.store(all.len(), Ordering::Relaxed);
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| {
                    while !progress.is_cancelled() {
                        // (Nobody is waiting for the cache: it stands still while the 3D view comes in.)
                        if give_way() {
                            std::thread::sleep(std::time::Duration::from_millis(50));
                            continue;
                        }
                        let Some(c) = all.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
                        let _ = draw(&c.2);
                        progress.done.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
        });
        return if progress.is_cancelled() { Err(t!("world.cancelled").into()) } else { Ok(None) };
    }
    let (mut xs, mut zs): (Vec<i32>, Vec<i32>) = all.iter().map(|c| (c.0, c.1)).unzip();
    xs.sort_unstable();
    zs.sort_unstable();
    // Center on the chunk asked for (else the median chunk) and cap the extent.
    let (mut mx, mut mz) = (xs[xs.len() / 2], zs[zs.len() / 2]);
    if let Some((ax, az)) = *progress.around.lock().expect("map around") {
        mx = ax.clamp(xs[0], xs[xs.len() - 1]);
        mz = az.clamp(zs[0], zs[zs.len() - 1]);
    }
    let half = MAX_CHUNKS_ACROSS / 2;
    let (span_x, span_z) = (xs[xs.len() - 1] - xs[0] + 1, zs[zs.len() - 1] - zs[0] + 1);
    let whole = (span_x as i64) * (span_z as i64) <= MAX_CHUNKS_AREA as i64;
    let (min_x, max_x, min_z, max_z) = if whole {
        (xs[0], xs[xs.len() - 1], zs[0], zs[zs.len() - 1])
    } else {
        (xs[0].max(mx - half), xs[xs.len() - 1].min(mx + half - 1), zs[0].max(mz - half), zs[zs.len() - 1].min(mz + half - 1))
    };
    let wanted: Vec<&(i32, i32, T)> = all
        .iter()
        .filter(|c| c.0 >= min_x && c.0 <= max_x && c.1 >= min_z && c.1 <= max_z)
        .collect();

    let (w, h) = (
        ((max_x - min_x + 1) * 16) as usize,
        ((max_z - min_z + 1) * 16) as usize,
    );
    // A world wider than the picture also gets a coarse overview of all of it (one chunk, per
    // cell of `scale` chunks across, stands for the cell), so no part of it is out of reach.
    let (x0, z0) = (xs[0], zs[0]);
    let across = (xs[xs.len() - 1] - x0 + 1).max(zs[zs.len() - 1] - z0 + 1);
    let want_overview = !whole && across > MAX_CHUNKS_ACROSS && !progress.skip_overview.load(Ordering::Relaxed);
    let scale = (across + OVERVIEW_PIXELS - 1) / OVERVIEW_PIXELS;
    let cell = |cx: i32, cz: i32| ((cx - x0).div_euclid(scale.max(1)), (cz - z0).div_euclid(scale.max(1)));
    let mut jobs: Vec<&(i32, i32, T)> = wanted.clone();
    if want_overview {
        let mut seen: std::collections::HashSet<(i32, i32)> = wanted.iter().map(|c| cell(c.0, c.1)).collect();
        for c in all {
            if (c.0 < min_x || c.0 > max_x || c.1 < min_z || c.1 > max_z) && seen.insert(cell(c.0, c.1)) {
                jobs.push(c);
            }
        }
    }
    let in_picture = wanted.len();
    progress.done.store(0, Ordering::Relaxed);
    progress.total.store(jobs.len(), Ordering::Relaxed);
    *progress.layout.lock().expect("map layout") = Some((min_x, min_z, w, h));
    // Nearest the view first: the chunks left, farthest first (taken from the end), and the
    // spot (in 4-chunk steps) they were sorted around; sorted again when the view moves on.
    let queue = Mutex::new(((0..jobs.len()).collect::<Vec<usize>>(), None::<(i32, i32)>));
    let take = || {
        let at = progress.focus.lock().expect("map focus").unwrap_or((mx, mz));
        let at = (at.0 >> 2, at.1 >> 2);
        let mut q = queue.lock().expect("map queue");
        if q.1 != Some(at) {
            q.1 = Some(at);
            let (x, z) = (at.0 * 4 + 2, at.1 * 4 + 2);
            q.0.sort_unstable_by_key(|&i| std::cmp::Reverse((jobs[i].0 - x).pow(2) as i64 + (jobs[i].1 - z).pow(2) as i64));
        }
        q.0.pop()
    };
    let threads: Vec<usize> = (0..std::thread::available_parallelism().map_or(4, |n| n.get())).collect();
    let make_blank = || {
        let blank = MapImage::ready(min_x, min_z, w, h);
        *progress.blank.lock().expect("map picture") = Some(blank);
    };
    let work = |&thread: &usize| {
        let mut out = Vec::new();
        while !progress.is_cancelled() {
            // While the 3D view waits for its chunks one thread goes on with the picture under it, the rest stand by
            // (till there is nothing left to draw: the picture is done then, whatever the 3D view waits for).
            if thread > 0 && progress.done.load(Ordering::Relaxed) < jobs.len() && give_way() {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            }
            let Some(i) = take() else { break };
            let c = jobs[i];
            if let Some(p) = draw(&c.2) {
                if let Some(px) = want_overview.then(|| average_cell(&p)).flatten() {
                    out.push((c.0, c.1, px));
                }
                if i < in_picture {
                    progress.fresh.lock().expect("map tiles").push((c.0, c.1, p));
                }
            }
            progress.done.fetch_add(1, Ordering::Relaxed);
        }
        out
    };
    let cells: Vec<(i32, i32, Vec<Option<[u8; 3]>>)> = std::thread::scope(|s| {
        if *progress.have.lock().expect("map picture") != Some((min_x, min_z, w, h)) {
            s.spawn(make_blank);
        }
        par_map(&threads, work)
    });
    if progress.is_cancelled() {
        return Err(t!("world.cancelled").into());
    }
    if !want_overview {
        return Ok(None);
    }
    let (ow, oh) = (
        ((xs[xs.len() - 1] - x0) / scale + 1) as usize * OVERVIEW_CELL,
        ((zs[zs.len() - 1] - z0) / scale + 1) as usize * OVERVIEW_CELL,
    );
    let mut rgba = vec![0u8; ow * oh * 4];
    for (cx, cz, px) in &cells {
        let (ox, oz) = cell(*cx, *cz);
        for (n, rgb) in px.iter().enumerate() {
            let Some(rgb) = rgb else { continue };
            let (x, z) = (ox as usize * OVERVIEW_CELL + n % OVERVIEW_CELL, oz as usize * OVERVIEW_CELL + n / OVERVIEW_CELL);
            let i = (z * ow + x) * 4;
            rgba[i..i + 3].copy_from_slice(rgb);
            rgba[i + 3] = 255;
        }
    }
    Ok(Some(std::sync::Arc::new(Overview { min_x: x0, min_z: z0, scale, width: ow, height: oh, rgba })))
}

/// Draws all of a world in the background, only to fill the disk cache (so the next time it is opened
/// it is quick all over, not just around where it was looked at). Uses half the cores; stop it with
/// [`MapProgress::cancel`].
pub fn warm_cache(path: &Path, edition: Edition, dimension: &str) -> std::sync::Arc<MapProgress> {
    let progress = std::sync::Arc::new(MapProgress::default());
    progress.cache_only.store(true, Ordering::Relaxed);
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    progress.threads.store((cores / 2).max(1), Ordering::Relaxed);
    let (path, dimension, shared) = (path.to_path_buf(), dimension.to_string(), std::sync::Arc::clone(&progress));
    std::thread::spawn(move || {
        let _ = render_map_with(&path, edition, &dimension, None, i32::MIN, &shared);
    });
    progress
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
            // chunk of it is drawn.
            let headers: Vec<(_, Region)> = par_map(&rpositions, |rpos| {
                let mut table = vec![0u8; 2 * mctk_anvil::SECTOR];
                std::fs::File::open(dir.join(rpos.file_name()))
                    .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut table))
                    .ok()
                    .and_then(|()| Region::from_bytes(table).ok())
                    .map(|r| (*rpos, r))
                    .into_iter()
                    .collect()
            });
            let full: Vec<std::sync::OnceLock<Option<Region>>> = headers.iter().map(|_| Default::default()).collect();
            let mut all = Vec::new();
            for (ri, (rpos, header)) in headers.iter().enumerate() {
                for (lx, lz) in header.chunks() {
                    let pos = rpos.chunk(lx, lz);
                    all.push((pos.x, pos.z, (ri, lx, lz)));
                }
            }
            // Chunks drawn before are read back from the disk cache (see `tile_cache`), a region at
            // a time; what is drawn here is written to it once a whole region is done.
            let sliced = max_y != i32::MAX || min_y != i32::MIN;
            crate::tile_cache::trim();
            let shards: Option<crate::tile_cache::Shards> = (!sliced).then(|| {
                crate::tile_cache::Shards::new(
                    headers
                        .iter()
                        .enumerate()
                        .filter_map(|(ri, (r, h))| {
                            let key = crate::tile_cache::Key::new(path, dimension, &dir.join(r.file_name()), false)?;
                            Some(((ri as i32, 0), key, h.chunks().count()))
                        })
                        .collect(),
                )
            });
            draw_chunks(&all, dimension, progress, |&(ri, lx, lz)| {
                through(&shards, (ri as i32, 0), (lx as i32, lz as i32), || {
                    let region = full[ri].get_or_init(|| Region::open(dir.join(headers[ri].0.file_name())).ok()).as_ref()?;
                    let root = region.read_chunk(lx, lz).ok()??;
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
                })
            })
        }        Edition::Bedrock => {
            let sliced = max_y != i32::MAX || min_y != i32::MIN;
            let key = crate::tile_cache::Key::for_save(path, dimension, sliced);
            if let Some(r) = from_manifest(&key, dimension, progress, false) {
                return r;
            }
            let world = BedrockWorld::open(path).map_err(|e| e.to_string())?;
            let dim_id = match dimension {
                "minecraft:the_nether" => 1,
                "minecraft:the_end" => 2,
                _ => 0,
            };
            // Subchunks grouped per chunk, highest first so the first block found is the top.
            let mut by_chunk: BTreeMap<(i32, i32), Vec<(i8, &Vec<u8>)>> = BTreeMap::new();
            let mut data3d: std::collections::HashMap<(i32, i32), &Vec<u8>> = Default::default();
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
            let all: Vec<_> = by_chunk
                .into_iter()
                .map(|((cx, cz), mut subs)| {
                    subs.sort_by_key(|(sy, _)| std::cmp::Reverse(*sy));
                    (cx, cz, ((cx, cz), subs, data3d.get(&(cx, cz)).copied()))
                })
                .collect();
            // The overworld's biome storages start at y = -64; the other dimensions' at 0.
            let biome_floor = if dim_id == 0 { -64 } else { 0 };
            crate::tile_cache::trim();
            let shards = key.as_ref().map(|k| grid_shards(k, all.iter().map(|c| (c.0, c.1))));
            let r = draw_chunks(&all, dimension, progress, |((cx, cz), subs, d3)| {
                through(&shards, grid_shard(*cx, *cz), (*cx, *cz), || {
                let d3 = d3.and_then(|raw| mctk_bedrock::Data3D::parse(raw).ok());
                // Each subchunk's blocks with their palette under the Java names (Bedrock spells
                // many differently: `deadbush`, `tallgrass`...).
                let parsed: Vec<(i32, Vec<String>, Vec<u16>)> = subs
                    .iter()
                    .filter_map(|(sy, raw)| {
                        let SubChunkBody::Palettized(storages) = SubChunk::parse(raw).ok()?.body else { return None };
                        let s = storages.into_iter().next()?;
                        let names = s.palette.iter().map(|p| bedrock_java_state(p).name).collect();
                        Some((*sy as i32, names, s.indices))
                    })
                    .collect();
                let mut cols = [None; 256];
                for z in 0..16 {
                    for x in 0..16 {
                        cols[z * 16 + x] = make_column(|visit| {
                            'column: for (sy, names, indices) in &parsed {
                                for y in (0..16).rev() {
                                    let by = sy * 16 + y as i32;
                                    if by > max_y || by < min_y {
                                        continue;
                                    }
                                    let k = indices.get(mctk_bedrock::block_index(x, y, z)).copied().unwrap_or(0) as usize;
                                    let name = names.get(k).map_or("minecraft:air", String::as_str);
                                    if !matches!(name, "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air") && !visit(name, by) {
                                        break 'column;
                                    }
                                }
                            }
                        });
                    }
                }
                Some(paint(&cols, |x, z, y| d3.as_ref().map_or(0, |d| bedrock_biome(d, biome_floor, x, z, y))))
                })
            });
            if r.is_ok() {
                finish_manifest(&key, &shards, i64::MIN, all.iter().map(|c| (c.0, c.1)));
            }
            r
        }
        Edition::Console => {
            let sliced = max_y != i32::MAX || min_y != i32::MIN;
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
            let mut all = Vec::new();
            for (&(_, rx, rz), region) in save.regions.range((want, i32::MIN, i32::MIN)..=(want, i32::MAX, i32::MAX)) {
                for (lx, lz) in region.chunks() {
                    let (cx, cz) = (rx * 32 + lx as i32, rz * 32 + lz as i32);
                    all.push((cx, cz, ((cx, cz), region, lx, lz)));
                }
            }
            crate::tile_cache::trim();
            let shards = key.as_ref().map(|k| grid_shards(k, all.iter().map(|c| (c.0, c.1))));
            let r = draw_chunks(&all, dimension, progress, |((cx, cz), region, lx, lz)| {
                through(&shards, grid_shard(*cx, *cz), (*cx, *cz), || {
                let raw = region.raw_chunk(*lx, *lz).ok()??;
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
                let mut named: std::collections::HashMap<(u8, u8), String> = Default::default();
                let top_y = chunk.height.min(max_y.max(-1).saturating_add(1) as usize);
                let mut cols = [None; 256];
                for z in 0..16 {
                    for x in 0..16 {
                        cols[z * 16 + x] = make_column(|visit| {
                            for y in (0..top_y).rev().take_while(|y| *y as i32 >= min_y) {
                                let i = console_block_index(x, y, z);
                                let id = blocks.get(i).map_or(0, |b| *b as u8);
                                if id == 0 {
                                    continue;
                                }
                                let d = data.get(i / 2).map_or(0, |b| if i % 2 == 0 { *b as u8 & 15 } else { *b as u8 >> 4 });
                                let name = named.entry((id, d)).or_insert_with(|| java_map_name(&legacy_java_state(id as u16, d), None)).clone();
                                if !visit(&name, y as i32) {
                                    break;
                                }
                            }
                        });
                    }
                }
                Some(paint(&cols, |x, z, _| {
                    biomes.as_ref().and_then(|b| b.get(z * 16 + x)).map(|id| mctk_convert::console_biome_str(*id)).map_or(0, intern_biome)
                }))
                })
            });
            if r.is_ok() {
                finish_manifest(&key, &shards, save.time.unwrap_or(i64::MIN), all.iter().map(|c| (c.0, c.1)));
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
/// [`bedrock_java_state`]) as it was. `None` where Bedrock has no such block.
pub(crate) fn java_bedrock_state(state: &mctk_java::BlockState) -> Option<mctk_nbt::NamedTag> {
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
    n == "water" || n == "flowing_water" || n == "bubble_column" || n.contains("kelp") || n.contains("seagrass")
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
                            if b.is_air() {
                                plain.push((String::new(), std::cell::OnceCell::new()));
                                return Cell::Air;
                            }
                            let name = java_map_name(b, None);
                            let cell = if java_map_name(b, Some("x")).contains('@') {
                                Cell::Tinted
                            } else if hidden_block(&name) {
                                Cell::Hidden
                            } else {
                                Cell::Plain
                            };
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
}

#[cfg(test)]
mod huge_world_window {
    use super::*;

    fn tile() -> Painted {
        Painted {
            px: vec![255; 16 * 16 * 4],
            base: vec![intern("stone"); 256],
            over: vec![0; 256],
            albedo: vec![100; 256 * 3],
            y: vec![64; 256],
            water: vec![0; 256],
            ground: vec![64; 256],
            top: vec![64; 256],
            biome: vec![0; 256],
        }
    }

    /// A world 1000 chunks across, explored everywhere along two lines (so no chunk set is dense).
    fn world() -> Vec<(i32, i32, ())> {
        let mut all = Vec::new();
        for i in -500..500 {
            all.push((i, 0, ()));
            all.push((0, i, ()));
        }
        all
    }

    #[test]
    fn the_picture_follows_the_chunk_asked_for() {
        let all = world();
        let around = |at: Option<(i32, i32)>| {
            let p = MapProgress { around: std::sync::Mutex::new(at), ..Default::default() };
            let overview = draw_chunks(&all, "minecraft:overworld", &p, |_| Some(tile())).unwrap();
            (picture(&p), overview)
        };
        let (near, overview) = around(None);
        assert!(near.width <= MAX_CHUNKS_ACROSS as usize * 16);
        // Far out east: the picture sits there and holds chunks the first one could not.
        let (far, far_overview) = around(Some((450, 0)));
        assert!(far.min_x >= 450 - 128 && far.min_x + (far.width / 16) as i32 > 450);
        let at = |img: &MapImage, cx: i32| img.blocks[(0 - img.min_z) as usize * 16 * img.width + (cx - img.min_x) as usize * 16] != 0;
        assert!(at(&far, 450) && !near.blocks.is_empty() && (near.min_x + (near.width / 16) as i32) < 450);
        // Asked for beyond the world: held to its edge, never an empty or negative picture.
        let (edge, edge_overview) = around(Some((9999, 0)));
        assert!(edge.width > 0 && edge.height > 0 && at(&edge, 499));
        // The whole 1000-chunk world is there, coarsely, whatever the picture holds.
        let ov = overview.expect("overview");
        assert!((ov.width / OVERVIEW_CELL) as i32 * ov.scale >= 1000 && ov.width <= 4096 && ov.rgba.chunks(4).any(|p| p[3] == 255));
        assert!(far_overview.is_some() && edge_overview.is_some());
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
    fn a_world_wider_than_the_picture_is_cached_whole_by_the_background_pass() {
        let dir = std::env::temp_dir().join(format!("mctk-shards-test-{}", std::process::id()));
        let base = crate::tile_cache::Key::for_save(&dir, "test", false);
        // (A folder that does not exist has no key: build the shards over keys of our own.)
        let _ = base;
        // (A cross: wide and tall, so the whole of it is more chunks than a picture holds.)
        let coords: Vec<(i32, i32)> = (-2500..2500).flat_map(|i| [(i, 0), (0, if i == 0 { 2500 } else { i })]).collect();
        let all: Vec<(i32, i32, (i32, i32))> = coords.iter().map(|&(x, z)| (x, z, (x, z))).collect();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("level.dat"), b"x").unwrap();
        let base = crate::tile_cache::Key::for_save(&dir, "test", false).expect("key");
        let shards = Some(grid_shards(&base, coords.iter().copied()));
        let draws = std::sync::atomic::AtomicUsize::new(0);
        let draw = |&(cx, cz): &(i32, i32)| {
            through(&shards, grid_shard(cx, cz), (cx, cz), || {
                draws.fetch_add(1, Ordering::Relaxed);
                Some(tile())
            })
        };
        // Looked at: only the chunks around the middle are drawn.
        draw_chunks(&all, "test", &MapProgress::default(), draw).unwrap();
        assert!(!shards.as_ref().unwrap().complete());
        // The background pass (a pass of its own) draws all the rest.
        let shards = Some(grid_shards(&base, coords.iter().copied()));
        let draw = |&(cx, cz): &(i32, i32)| {
            through(&shards, grid_shard(cx, cz), (cx, cz), || {
                draws.fetch_add(1, Ordering::Relaxed);
                Some(tile())
            })
        };
        let warm = MapProgress::default();
        warm.cache_only.store(true, Ordering::Relaxed);
        draw_chunks(&all, "test", &warm, draw).unwrap();
        assert!(shards.as_ref().unwrap().complete());
        // Opened again (with the manifest): nothing is drawn, anywhere in the world.
        crate::tile_cache::store_manifest(&base, i64::MIN, &coords);
        draws.store(0, Ordering::Relaxed);
        let near = MapProgress::default();
        from_manifest(&Some(base.clone()), "test", &near, false).expect("cached").unwrap();
        assert!(picture(&near).width > 0);
        let far = MapProgress { around: std::sync::Mutex::new(Some((2400, 0))), ..Default::default() };
        from_manifest(&Some(base), "test", &far, false).expect("cached").unwrap();
        let img = picture(&far);
        assert!(img.min_x >= 2400 - 128 && img.blocks.iter().any(|b| *b != 0));
        assert_eq!(draws.load(Ordering::Relaxed), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }}

#[cfg(test)]
mod big_world_probe {
    /// With MCTK_PROBE_WORLD set to a Bedrock world folder: how the map of it renders and how long it takes.
    #[test]
    fn probe_big_bedrock_world() {
        let Ok(p) = std::env::var("MCTK_PROBE_WORLD") else { return };
        let path = std::path::PathBuf::from(p);
        let t = std::time::Instant::now();
        let prog = super::MapProgress::default();
        let overview = super::render_map_with(&path, super::Edition::Bedrock, "minecraft:overworld", None, i32::MIN, &prog).expect("renders");
        println!("render {:?}: overview {:?}, layout {:?}, total chunks {}", t.elapsed(), overview.as_ref().map(|o| (o.width, o.height)), prog.layout.lock().unwrap(), prog.total.load(std::sync::atomic::Ordering::Relaxed));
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