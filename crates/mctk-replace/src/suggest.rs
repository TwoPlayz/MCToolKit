//! Smart defaults: the best replacement we can propose for a block state the target version
//! cannot represent exactly. The user can always override a suggestion.

use indexmap::IndexMap;
use mctk_java::BlockState;
use mctk_registry::{BlockCheck, Registry, Renames};

/// What to put in the target world instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Replace(BlockState),
    /// Use this block instead and carry the properties over (rotation, half, ...) wherever the
    /// new block has them.
    Block(String),
    /// Remove the block (air).
    Air,
    /// Write the state unchanged even though the target does not know it.
    Keep,
}

/// Why a suggestion was made, in decreasing order of confidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The block exists but some properties or values did not; they were adapted.
    AdaptedState,
    /// The block was renamed between the versions.
    Renamed,
    /// A block of the same shape in a different material (e.g. `pale_oak_stairs` ->
    /// `oak_stairs`).
    SameShape,
    /// Nothing comparable exists.
    NoEquivalent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub action: Action,
    pub reason: Reason,
}

/// Materials tried, in order, when only the shape of a block (its trailing words) can be
/// matched. Stone-like shapes prefer stone, everything else oak.
fn materials_for(suffix: &str) -> &'static [&'static str] {
    match suffix {
        "slab" | "stairs" | "wall" | "bricks" | "brick_slab" | "brick_stairs" | "brick_wall" => {
            &["stone", "cobblestone", "oak"]
        }
        _ => &["oak", "stone"],
    }
}

/// `state` with the properties `target` knows for `name`: unknown properties dropped, values
/// the version does not allow replaced by the default. `None` if `name` does not exist.
pub(crate) fn adapt(state: &BlockState, name: &str, target: &Registry) -> Option<BlockState> {
    let def = target.blocks.get(name)?;
    let mut out = BlockState::new(name);
    for (k, v) in &state.properties {
        if let Some(allowed) = def.properties.get(k) {
            // (A wall's side was there or not until 1.15. Since then it says how high it is.)
            let then = match v.as_str() {
                "low" | "tall" => "true",
                "none" => "false",
                "true" => "low",
                "false" => "none",
                other => other,
            };
            if let Some(v) = [v.as_str(), then].into_iter().find(|v| allowed.iter().any(|a| a == v)) {
                out.properties.insert(k.clone(), v.to_string());
            }
        }
    }
    Some(out)
}

/// Proposes a replacement for `state`, or `None` when it is already exact in `target`.
pub fn suggest(state: &BlockState, target: &Registry, renames: &Renames) -> Option<Suggestion> {
    let props = || state.properties.iter().map(|(k, v)| (k.as_str(), v.as_str()));
    match target.check_block(&state.name, props()) {
        BlockCheck::Exact => return None,
        BlockCheck::BadState(_) => {
            // A double slab the target has no state for is a full block of the same material.
            if state.properties.get("type").is_some_and(|t| t == "double") {
                if let Some(base) = state.name.strip_suffix("_slab") {
                    for full in [base.to_string(), format!("{base}s"), format!("{base}_planks"), format!("{base}_block")] {
                        if target.has_block(&full) {
                            if let Some(s) = adapt(state, &full, target) {
                                return Some(Suggestion { action: Action::Replace(s), reason: Reason::SameShape });
                            }
                        }
                    }
                }
            }
            return Some(Suggestion {
                action: Action::Replace(adapt(state, &state.name, target)?),
                reason: Reason::AdaptedState,
            });
        }
        BlockCheck::UnknownBlock => {}
    }

    if let Some(other) = renames.counterpart(&state.name) {
        if let Some(s) = adapt(state, other, target) {
            return Some(Suggestion {
                action: Action::Replace(s),
                reason: Reason::Renamed,
            });
        }
    }

    if let Some(s) = nearest(state, target) {
        return Some(Suggestion { action: Action::Replace(s), reason: Reason::SameShape });
    }

    if let Some(s) = same_family(state, target) {
        return Some(Suggestion { action: Action::Replace(s), reason: Reason::SameShape });
    }

    // Same shape, other material: keep the last one or two words and swap the material.
    let bare = state.name.strip_prefix("minecraft:").unwrap_or(&state.name);
    let words: Vec<&str> = bare.split('_').collect();
    for take in [2usize, 1] {
        if words.len() <= take {
            continue;
        }
        let suffix = words[words.len() - take..].join("_");
        for material in materials_for(&suffix) {
            let candidate = format!("minecraft:{material}_{suffix}");
            if let Some(s) = adapt(state, &candidate, target) {
                return Some(Suggestion {
                    action: Action::Replace(s),
                    reason: Reason::SameShape,
                });
            }
        }
    }

    // Coloured solid blocks a version lacks stand in as wool of the same colour.
    for tail in ["_glazed_terracotta", "_concrete_powder", "_terracotta", "_concrete"] {
        if let Some(colour) = bare.strip_suffix(tail) {
            for wool in [format!("minecraft:{colour}_wool"), "minecraft:white_wool".to_string()] {
                if let Some(s) = adapt(state, &wool, target) {
                    return Some(Suggestion { action: Action::Replace(s), reason: Reason::SameShape });
                }
            }
        }
    }

    Some(Suggestion {
        action: Action::Air,
        reason: Reason::NoEquivalent,
    })
}

/// Blocks later versions added, and the older blocks that look and behave most like them
/// (the first the target has is used): deepslate is stone to an older world, not air.
const NEAREST: &[(&str, &[&str])] = &[
    ("deepslate", &["stone"]),
    ("cobbled_deepslate", &["cobblestone"]),
    ("polished_deepslate", &["polished_andesite", "stone"]),
    ("deepslate_bricks", &["stone_bricks"]),
    ("cracked_deepslate_bricks", &["cracked_stone_bricks", "stone_bricks"]),
    ("deepslate_tiles", &["stone_bricks"]),
    ("cracked_deepslate_tiles", &["cracked_stone_bricks", "stone_bricks"]),
    ("chiseled_deepslate", &["chiseled_stone_bricks", "stone_bricks"]),
    ("reinforced_deepslate", &["obsidian"]),
    ("infested_deepslate", &["infested_stone", "stone"]),
    ("tuff", &["andesite", "stone"]),
    ("calcite", &["diorite", "stone"]),
    ("dripstone_block", &["granite", "stone"]),
    ("smooth_basalt", &["basalt", "stone"]),
    ("basalt", &["stone"]),
    ("polished_basalt", &["stone"]),
    ("blackstone", &["cobblestone"]),
    ("gilded_blackstone", &["cobblestone"]),
    ("amethyst_block", &["purpur_block", "purple_wool"]),
    ("budding_amethyst", &["purpur_block", "purple_wool"]),
    ("moss_block", &["green_wool", "grass_block"]),
    ("pale_moss_block", &["light_gray_wool", "grass_block"]),
    ("rooted_dirt", &["coarse_dirt", "dirt"]),
    ("mud", &["dirt"]),
    ("packed_mud", &["coarse_dirt", "dirt"]),
    ("mud_bricks", &["bricks"]),
    ("muddy_mangrove_roots", &["dirt"]),
    ("mangrove_roots", &["oak_log"]),
    ("raw_iron_block", &["iron_block"]),
    ("raw_gold_block", &["gold_block"]),
    ("raw_copper_block", &["copper_block", "orange_terracotta"]),
    ("copper_ore", &["stone"]),
    ("sculk", &["black_wool", "obsidian"]),
    ("powder_snow", &["snow_block"]),
    ("tinted_glass", &["black_stained_glass", "glass"]),
    ("blue_ice", &["packed_ice", "ice"]),
    ("dried_kelp_block", &["green_terracotta", "green_wool"]),
    ("tube_coral_block", &["blue_wool"]),
    ("brain_coral_block", &["pink_wool"]),
    ("bubble_coral_block", &["magenta_wool"]),
    ("fire_coral_block", &["red_wool"]),
    ("horn_coral_block", &["yellow_wool"]),
    ("dead_tube_coral_block", &["stone"]),
    ("dead_brain_coral_block", &["stone"]),
    ("dead_bubble_coral_block", &["stone"]),
    ("dead_fire_coral_block", &["stone"]),
    ("dead_horn_coral_block", &["stone"]),
    ("deprecated_purpur_block_1", &["purpur_block"]),
    ("deprecated_purpur_block_2", &["purpur_block"]),
    ("crying_obsidian", &["obsidian"]),
    ("netherite_block", &["obsidian"]),
    ("ancient_debris", &["netherrack"]),
    ("crimson_nylium", &["netherrack"]),
    ("warped_nylium", &["netherrack"]),
    ("soul_soil", &["soul_sand"]),
    ("shroomlight", &["glowstone"]),
    ("honey_block", &["slime_block"]),
    ("honeycomb_block", &["yellow_wool"]),
    ("target", &["hay_block"]),
    ("lodestone", &["stone"]),
    ("glow_lichen", &["vine"]),
    ("azalea", &["oak_sapling"]),
    ("flowering_azalea", &["oak_sapling"]),
    ("azalea_leaves", &["oak_leaves"]),
    ("flowering_azalea_leaves", &["oak_leaves"]),
    ("torchflower", &["poppy"]),
    ("bamboo_block", &["oak_log"]),
    ("stripped_bamboo_block", &["stripped_oak_log", "oak_log"]),
    ("bamboo_mosaic", &["oak_planks"]),
    ("suspicious_sand", &["sand"]),
    ("suspicious_gravel", &["gravel"]),
    ("trial_spawner", &["spawner"]),
    ("crafter", &["dropper"]),
    ("creaking_heart", &["oak_log"]),
    ("resin_block", &["orange_terracotta", "orange_wool"]),
    ("resin_bricks", &["bricks"]),
    ("deepslate_copper_ore", &["stone"]),
    ("barrel", &["chest"]),
    ("smoker", &["furnace"]),
    ("blast_furnace", &["furnace"]),
    ("lectern", &["bookshelf"]),
    ("chiseled_bookshelf", &["bookshelf"]),
    ("loom", &["crafting_table"]),
    ("fletching_table", &["crafting_table"]),
    ("cartography_table", &["crafting_table"]),
    ("smithing_table", &["crafting_table"]),
    ("composter", &["cauldron"]),
    ("grindstone", &["smooth_stone_slab", "stone_slab"]),
    ("stonecutter", &["smooth_stone_slab", "stone_slab"]),
    ("bell", &["gold_block"]),
    ("bee_nest", &["oak_planks"]),
    ("beehive", &["oak_planks"]),
    ("respawn_anchor", &["obsidian"]),
    ("campfire", &["glowstone"]),
    ("soul_campfire", &["glowstone"]),
    ("soul_fire", &["fire"]),
    ("ochre_froglight", &["glowstone"]),
    ("verdant_froglight", &["glowstone"]),
    ("pearlescent_froglight", &["glowstone"]),
    ("cornflower", &["blue_orchid"]),
    ("lily_of_the_valley", &["azure_bluet", "oxeye_daisy"]),
    ("wither_rose", &["poppy"]),
    ("open_eyeblossom", &["oxeye_daisy"]),
    ("sweet_berry_bush", &["fern"]),
    ("bush", &["fern"]),
    ("firefly_bush", &["fern"]),
    ("short_dry_grass", &["dead_bush"]),
    ("tall_dry_grass", &["dead_bush"]),
    ("bamboo", &["sugar_cane"]),
    ("crimson_stem", &["acacia_log"]),
    ("crimson_hyphae", &["acacia_wood", "acacia_log"]),
    ("stripped_crimson_stem", &["stripped_acacia_log", "acacia_log"]),
    ("stripped_crimson_hyphae", &["stripped_acacia_log", "acacia_log"]),
    ("warped_stem", &["dark_oak_log"]),
    ("warped_hyphae", &["dark_oak_wood", "dark_oak_log"]),
    ("stripped_warped_stem", &["stripped_dark_oak_log", "dark_oak_log"]),
    ("stripped_warped_hyphae", &["stripped_dark_oak_log", "dark_oak_log"]),
    ("crimson_fungus", &["red_mushroom"]),
    ("warped_fungus", &["brown_mushroom"]),
    ("warped_wart_block", &["dark_prismarine", "prismarine"]),
    ("pointed_dripstone", &["cobblestone_wall"]),
    ("chain", &["iron_bars"]),
    ("iron_chain", &["iron_bars"]),
    ("moss_carpet", &["green_carpet"]),
    ("pale_moss_carpet", &["light_gray_carpet"]),
    ("mangrove_propagule", &["oak_sapling"]),
    ("vault", &["iron_block"]),
    ("lava_cauldron", &["cauldron"]),
    ("powder_snow_cauldron", &["cauldron"]),
    ("cinnabar", &["red_terracotta"]),
    ("polished_cinnabar", &["red_terracotta"]),
    ("chiseled_cinnabar", &["red_terracotta"]),
    ("sulfur", &["yellow_terracotta"]),
    ("polished_sulfur", &["yellow_terracotta"]),
    ("chiseled_sulfur", &["yellow_terracotta"]),
    ("potent_sulfur", &["yellow_terracotta"]),
    ("chiseled_tuff", &["andesite", "stone"]),
    ("chiseled_polished_blackstone", &["chiseled_stone_bricks", "stone_bricks"]),
    ("sculk_catalyst", &["black_wool", "obsidian"]),
    ("water_cauldron", &["cauldron"]),
    ("dirt_path", &["dirt"]),
    ("stone_slab", &["smooth_stone_slab"]),
    ("pumpkin", &["carved_pumpkin"]),
    // (Plants that only grow in water.)
    ("kelp", &["water"]),
    ("kelp_plant", &["water"]),
    ("seagrass", &["water"]),
    ("tall_seagrass", &["water"]),
    ("bubble_column", &["water"]),
];

/// The stand-ins for families of newer blocks, told apart by their names and states (see [`nearest`]):
/// lights, candles, potted plants and copper.
fn family_stand_ins(state: &BlockState, bare: &str) -> Vec<&'static str> {
    let prop = |k: &str| state.properties.get(k).map(String::as_str);
    if bare.starts_with("potted_") {
        return vec!["flower_pot"];
    }
    if bare.ends_with("lantern") && !matches!(bare, "sea_lantern" | "jack_o_lantern") {
        // A hanging lantern has nothing under it to stand a torch on.
        return if prop("hanging") == Some("true") { vec!["glowstone"] } else { vec!["torch"] };
    }
    if bare.ends_with("_torch") && !bare.contains("redstone") {
        return if bare.ends_with("wall_torch") { vec!["wall_torch"] } else { vec!["torch"] };
    }
    if bare.ends_with("_wall_hanging_sign") {
        return vec!["oak_wall_sign"];
    }
    if bare.ends_with("candle_cake") {
        return vec!["cake"];
    }
    if bare.ends_with("candle") {
        return vec!["torch"];
    }
    if !(bare.contains("copper") || bare.ends_with("lightning_rod")) {
        return Vec::new();
    }
    let mut base = bare.strip_prefix("waxed_").unwrap_or(bare);
    let mut green = false;
    for (stage, turned) in [("exposed_", false), ("weathered_", true), ("oxidized_", true)] {
        if let Some(rest) = base.strip_prefix(stage) {
            (base, green) = (rest, turned);
        }
    }
    match base {
        "copper" | "copper_block" | "chiseled_copper" | "copper_grate" | "copper_bulb" => {
            if green {
                vec!["prismarine", "green_terracotta"]
            } else {
                vec!["orange_terracotta", "orange_wool"]
            }
        }
        "cut_copper" => vec![if green { "prismarine_bricks" } else { "bricks" }, "bricks"],
        "cut_copper_stairs" => vec![if green { "prismarine_brick_stairs" } else { "brick_stairs" }, "brick_stairs"],
        "cut_copper_slab" => vec![if green { "prismarine_brick_slab" } else { "brick_slab" }, "brick_slab"],
        "copper_door" => vec!["iron_door"],
        "copper_trapdoor" => vec!["iron_trapdoor"],
        "copper_bars" | "copper_chain" => vec!["iron_bars"],
        "copper_chest" => vec!["chest"],
        "lightning_rod" => vec!["end_rod"],
        _ => Vec::new(),
    }
}

/// Newer materials inside longer names, and the older material put in their place (in order:
/// the longer first), so a deepslate brick stair becomes a stone brick stair.
const MATERIALS: &[(&str, &str)] = &[
    ("cobbled_deepslate", "cobblestone"),
    ("polished_deepslate", "polished_andesite"),
    ("deepslate_tile", "stone_brick"),
    ("deepslate_brick", "stone_brick"),
    ("deepslate", "stone"),
    ("polished_tuff", "polished_andesite"),
    ("tuff_brick", "stone_brick"),
    ("tuff", "andesite"),
    ("polished_blackstone_brick", "stone_brick"),
    ("polished_blackstone", "polished_andesite"),
    ("blackstone", "cobblestone"),
    ("mud_brick", "brick"),
    ("resin_brick", "brick"),
    ("bamboo_mosaic", "oak"),
    ("smooth_red_sandstone_", "red_sandstone_"),
    ("smooth_sandstone_", "sandstone_"),
    ("smooth_quartz_", "quartz_"),
    ("mossy_stone_brick_", "stone_brick_"),
    ("mossy_cobblestone_", "cobblestone_"),
    ("red_nether_brick_", "nether_brick_"),
    ("end_stone_brick_", "sandstone_"),
    ("wall_hanging_sign", "wall_sign"),
    ("hanging_sign", "sign"),
];

/// The nearest older block for one a later version added (see [`NEAREST`] and [`MATERIALS`]).
fn nearest(state: &BlockState, target: &Registry) -> Option<BlockState> {
    let bare = state.name.strip_prefix("minecraft:").unwrap_or(&state.name);
    // (A stem that leans to its pumpkin was a full grown one like any other until 1.12.)
    if let Some(stem) = bare.strip_prefix("attached_") {
        return adapt(&BlockState::new(state.name.clone()).with("age", "7"), &format!("minecraft:{stem}"), target);
    }
    if let Some((_, older)) = NEAREST.iter().find(|(n, _)| *n == bare) {
        // (How full a composter is says nothing of the water in a cauldron.)
        let empty = (bare == "composter").then(|| BlockState::new(state.name.clone()));
        for o in *older {
            if let Some(s) = adapt(empty.as_ref().unwrap_or(state), &format!("minecraft:{o}"), target) {
                return Some(s);
            }
        }
    }
    for o in family_stand_ins(state, bare) {
        if let Some(s) = adapt(state, &format!("minecraft:{o}"), target) {
            return Some(s);
        }
    }
    for (newer, older) in MATERIALS {
        if bare.contains(newer) {
            let swapped = format!("minecraft:{}", bare.replacen(newer, older, 1));
            if let Some(s) = adapt(state, &swapped, target) {
                return Some(s);
            }
        }
    }
    None
}

/// Materials and colours preferred, in order, when several blocks of the target share a shape.
const PREFERRED: &[&str] = &["oak", "red", "white", "stone", "cobblestone", "spruce", "birch", "dark_oak", "black"];

const WOODS: &[&str] = &["oak", "spruce", "birch", "jungle", "acacia", "dark_oak", "mangrove", "cherry", "pale_oak", "bamboo", "crimson", "warped"];

/// One-word shapes (the last word of a block name) that are safe to match across materials.
const SHAPES: &[&str] = &[
    "stairs", "slab", "wall", "fence", "door", "trapdoor", "button", "log", "wood", "planks", "leaves", "sapling",
    "bed", "banner", "carpet", "wool", "candle", "concrete", "terracotta", "glass", "pane", "bricks", "sign",
    "head", "skull", "coral", "fan", "lantern", "torch", "boat", "plate", "gate",
];

/// A block of the target that shares the end of `state`'s name, nearest first (a coloured bed
/// the version lacks becomes the red bed, a waxed oxidised copper stair its plain cut-copper
/// stair), with the properties the new block has carried over.
fn same_family(state: &BlockState, target: &Registry) -> Option<BlockState> {
    let bare = state.name.strip_prefix("minecraft:").unwrap_or(&state.name);
    let words: Vec<&str> = bare.split('_').collect();
    for take in (1..words.len()).rev() {
        let suffix = words[words.len() - take..].join("_");
        if take == 1 && !SHAPES.contains(&suffix.as_str()) {
            continue;
        }
        let tail = format!("_{suffix}");
        // Wooden things stay wooden; stone-like shapes prefer stone.
        let wooden = WOODS.iter().any(|w| bare.starts_with(&format!("{w}_")));
        let first: &[&str] = if wooden { &["oak", "spruce", "birch"] } else { materials_for(&suffix) };
        let order: Vec<&str> = first.iter().chain(PREFERRED).copied().collect();
        let mut best: Option<((usize, usize), &String)> = None;
        // (The head of a piston is no head like the others.)
        for name in target.blocks.keys().filter(|n| bare != "piston_head" && *n != "minecraft:piston_head") {
            let nb = name.strip_prefix("minecraft:").unwrap_or(name);
            let rank = if nb == suffix {
                0
            } else if let Some(material) = nb.strip_suffix(&tail) {
                1 + order.iter().position(|p| *p == material).unwrap_or(order.len())
            } else {
                continue;
            };
            let key = (rank, nb.len());
            if best.is_none_or(|(b, n)| key < b || (key == b && name < n)) {
                best = Some((key, name));
            }
        }
        if let Some((_, name)) = best {
            if let Some(s) = adapt(state, name, target) {
                return Some(s);
            }
        }
    }
    None
}

/// Suggestions for every state in `states` that needs one, keyed by the state.
pub fn suggest_all<'a>(
    states: impl IntoIterator<Item = &'a BlockState>,
    target: &Registry,
    renames: &Renames,
) -> IndexMap<BlockState, Suggestion> {
    states
        .into_iter()
        .filter_map(|s| suggest(s, target, renames).map(|g| (s.clone(), g)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mctk_registry::BlockDef;

    fn def(props: &[(&str, &[&str])]) -> BlockDef {
        BlockDef {
            properties: props
                .iter()
                .map(|(k, vs)| (k.to_string(), vs.iter().map(|v| v.to_string()).collect()))
                .collect(),
            defaults: props
                .iter()
                .map(|(k, vs)| (k.to_string(), vs[0].to_string()))
                .collect(),
        }
    }

    fn target() -> Registry {
        let mut t = Registry::new(mctk_registry::Edition::Java, "t");
        let facing: &[&str] = &["north", "south"];
        for (name, d) in [
            ("minecraft:grass", def(&[])),
            ("minecraft:oak_stairs", def(&[("facing", facing)])),
            ("minecraft:stone_slab", def(&[])),
            ("minecraft:stone_brick_slab", def(&[])),
            ("minecraft:oak_planks", def(&[])),
            ("minecraft:stone", def(&[])),
        ] {
            t.blocks.insert(name.into(), d);
        }
        t
    }

    fn s(name: &str) -> BlockState {
        BlockState::new(name)
    }

    #[test]
    fn walls_and_stems_are_said_the_way_the_target_says_them() {
        let mut t = target();
        let becomes = |st: BlockState, t: &Registry| match suggest(&st, t, &Renames::default()).map(|g| g.action) {
            Some(Action::Replace(s)) => s,
            other => panic!("{other:?}"),
        };
        let wall = |north: &str, east: &str| s("minecraft:cobblestone_wall").with("north", north).with("east", east);
        let (then, now): (&[&str], &[&str]) = (&["false", "true"], &["none", "low", "tall"]);
        t.blocks.insert("minecraft:cobblestone_wall".into(), def(&[("north", then), ("east", then)]));
        assert_eq!(becomes(wall("tall", "none"), &t), wall("true", "false"));
        assert_eq!(becomes(wall("low", "low"), &t), wall("true", "true"));
        t.blocks.insert("minecraft:cobblestone_wall".into(), def(&[("north", now), ("east", now)]));
        assert_eq!(becomes(wall("true", "false"), &t), wall("low", "none"));
        t.blocks.insert("minecraft:melon_stem".into(), def(&[("age", &["0", "7"])]));
        assert_eq!(becomes(s("minecraft:attached_melon_stem").with("facing", "north"), &t), s("minecraft:melon_stem").with("age", "7"));
    }

    #[test]
    fn missing_colour_becomes_the_nearest_block_of_the_family_not_air() {
        let mut t = target();
        t.blocks.insert("minecraft:red_bed".into(), def(&[("facing", &["north", "south"]), ("part", &["head", "foot"])]));
        t.blocks.insert("minecraft:cut_copper_stairs".into(), def(&[("facing", &["north", "south"])]));
        let bed = s("minecraft:cyan_bed").with("facing", "south").with("part", "head").with("occupied", "false");
        let g = suggest(&bed, &t, &Renames::default()).unwrap();
        assert_eq!(g.action, Action::Replace(s("minecraft:red_bed").with("facing", "south").with("part", "head")));
        let g = suggest(&s("minecraft:waxed_oxidized_cut_copper_stairs").with("facing", "north"), &t, &Renames::default()).unwrap();
        assert_eq!(g.action, Action::Replace(s("minecraft:cut_copper_stairs").with("facing", "north")));
    }

    #[test]
    fn a_piston_head_stands_in_for_no_other_head() {
        let only = |head: &str| {
            let mut t = target();
            t.blocks.insert(head.into(), def(&[]));
            t
        };
        let becomes = |head: &str, t: &Registry| suggest(&s(head), t, &Renames::default()).unwrap().action;
        assert_eq!(becomes("minecraft:creeper_head", &only("minecraft:piston_head")), Action::Air);
        assert_eq!(becomes("minecraft:piston_head", &only("minecraft:creeper_head")), Action::Air);
        assert_eq!(becomes("minecraft:piglin_head", &only("minecraft:creeper_head")), Action::Replace(s("minecraft:creeper_head")));
    }

    #[test]
    fn exact_needs_no_suggestion() {
        assert_eq!(suggest(&s("minecraft:stone"), &target(), &Renames::java_blocks()), None);
    }

    #[test]
    fn renamed_block_is_followed() {
        let g = suggest(&s("minecraft:short_grass"), &target(), &Renames::java_blocks()).unwrap();
        assert_eq!(g.reason, Reason::Renamed);
        assert_eq!(g.action, Action::Replace(s("minecraft:grass")));
    }

    #[test]
    fn state_is_adapted_keeping_valid_properties() {
        let st = s("minecraft:oak_stairs")
            .with("facing", "south")
            .with("half", "top")
            .with("shape", "straight");
        let g = suggest(&st, &target(), &Renames::default()).unwrap();
        assert_eq!(g.reason, Reason::AdaptedState);
        assert_eq!(
            g.action,
            Action::Replace(s("minecraft:oak_stairs").with("facing", "south"))
        );
    }

    #[test]
    fn same_shape_keeps_rotation_and_swaps_material() {
        let st = s("minecraft:pale_oak_stairs").with("facing", "north").with("half", "top");
        let g = suggest(&st, &target(), &Renames::default()).unwrap();
        assert_eq!(g.reason, Reason::SameShape);
        assert_eq!(
            g.action,
            Action::Replace(s("minecraft:oak_stairs").with("facing", "north"))
        );
        // Stone-like shapes prefer stone; two trailing words are tried first.
        let g = suggest(&s("minecraft:cinnabar_brick_slab"), &target(), &Renames::default()).unwrap();
        assert_eq!(g.action, Action::Replace(s("minecraft:stone_brick_slab")));
        let g = suggest(&s("minecraft:poplar_planks"), &target(), &Renames::default()).unwrap();
        assert_eq!(g.action, Action::Replace(s("minecraft:oak_planks")));
    }

    #[test]
    fn unsupported_double_slab_becomes_the_full_block() {
        let mut t = Registry::new(mctk_registry::Edition::Java, "t");
        let types: &[&str] = &["top", "bottom"];
        for (n, d) in [
            ("minecraft:black_wool_slab", def(&[("type", types)])),
            ("minecraft:black_wool", def(&[])),
            ("minecraft:oak_slab", def(&[("type", types)])),
            ("minecraft:oak_planks", def(&[])),
            ("minecraft:brick_slab", def(&[("type", types)])),
            ("minecraft:bricks", def(&[])),
        ] {
            t.blocks.insert(n.into(), d);
        }
        let none = Renames::default();
        for (slab, full) in [("black_wool", "black_wool"), ("oak", "oak_planks"), ("brick", "bricks")] {
            let st = s(&format!("minecraft:{slab}_slab")).with("type", "double");
            let g = suggest(&st, &t, &none).unwrap();
            assert_eq!(g.action, Action::Replace(s(&format!("minecraft:{full}"))), "{slab}");
        }
        // A half slab keeps being a slab.
        let g = suggest(&s("minecraft:oak_slab").with("type", "bottom"), &t, &none);
        assert!(g.is_none());
    }

    /// Newer blocks become what an older world has that is most like them, not air: deepslate
    /// is stone, its walls and stairs stone's, tuff andesite (for a real older version).
    #[test]
    fn newer_blocks_become_their_nearest_older_block() {
        let t = mctk_registry::builtin::java("1.16.5").expect("1.16.5");
        let r = Renames::java_blocks();
        let to = |st: BlockState| match suggest(&st, &t, &r).map(|g| g.action) {
            Some(Action::Replace(s)) => s.name,
            other => format!("{other:?}"),
        };
        assert_eq!(to(s("minecraft:deepslate").with("axis", "y")), "minecraft:stone");
        assert_eq!(to(s("minecraft:cobbled_deepslate")), "minecraft:cobblestone");
        assert_eq!(to(s("minecraft:cobbled_deepslate_wall")), "minecraft:cobblestone_wall");
        assert_eq!(to(s("minecraft:deepslate_brick_stairs").with("facing", "north")), "minecraft:stone_brick_stairs");
        assert_eq!(to(s("minecraft:deepslate_iron_ore")), "minecraft:iron_ore");
        assert_eq!(to(s("minecraft:tuff")), "minecraft:andesite");
        assert_eq!(to(s("minecraft:calcite")), "minecraft:diorite");
        assert_eq!(to(s("minecraft:moss_block")), "minecraft:green_wool");
        // (By the end of its name this was a light, which nobody sees.)
        let b = mctk_registry::builtin::bedrock("1.21.60").or_else(|| mctk_registry::builtin::bedrock(mctk_registry::builtin::bedrock_versions()[0])).expect("a Bedrock version");
        let purpur = suggest(&s("minecraft:deprecated_purpur_block_1").with("pillar_axis", "s:y"), &b, &r).map(|g| g.action);
        assert!(matches!(&purpur, Some(Action::Replace(p)) if p.name == "minecraft:purpur_block"), "{purpur:?}");
        // A floor of blue ice or a reef leaves no hole in a world from before 1.13.
        let t = mctk_registry::builtin::java("1.12.2").expect("1.12.2");
        let was = |name: &str| suggest(&s(name), &t, &r).map(|g| g.action);
        for (now, then) in [("blue_ice", "packed_ice"), ("dried_kelp_block", "green_terracotta"), ("brain_coral_block", "pink_wool"), ("dead_fire_coral_block", "stone")] {
            assert_eq!(was(&format!("minecraft:{now}")), Some(Action::Replace(s(&format!("minecraft:{then}")))), "{now}");
        }
        // A full composter is an empty cauldron, not one with water in it.
        let mut then = Registry::new(mctk_registry::Edition::Java, "then");
        then.blocks.insert("minecraft:cauldron".into(), def(&[("level", &["0", "1", "2", "3"])]));
        let gets = |name: &str| suggest(&s(name).with("level", "3"), &then, &r).map(|g| g.action);
        assert_eq!(gets("minecraft:composter"), Some(Action::Replace(s("minecraft:cauldron"))));
        assert_eq!(gets("minecraft:water_cauldron"), Some(Action::Replace(s("minecraft:cauldron").with("level", "3"))));
    }

    #[test]
    fn nothing_comparable_becomes_air() {
        let g = suggest(&s("minecraft:leaf_litter"), &target(), &Renames::default()).unwrap();
        assert_eq!(g.reason, Reason::NoEquivalent);
        assert_eq!(g.action, Action::Air);
    }
}
