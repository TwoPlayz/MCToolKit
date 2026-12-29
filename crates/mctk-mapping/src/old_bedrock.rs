//! Old Bedrock worlds: blocks, items and mobs that are numbers, and those with a name of then.
//!
//! Up to 1.2.12 a block was a number below 256 with a data value of four bits, and up to 1.12 a name with such a value. Items
//! went the same way. As long as one name stood for several blocks (`planks`, `red_flower`), a stack says which of them it is
//! by the block it places. What the numbers are is read back from a real server that brought a world of them up to date (see
//! [`crate::legacy`]); here is what its rows do not tell, and what is no block.

use std::collections::HashMap;
use std::sync::OnceLock;

use mctk_nbt::{Compound, Tag};

use crate::legacy::{legacy, legacy_bedrock_block};
use crate::{BedrockBlock, block_version, downgraded, mappings, older};

/// The numbers below 198 that were another block than Java's, with the names they had. (All others there had Java's names.)
const OWN: [(u16, &str); 14] = [
    (34, "pistonArmCollision"), (36, "element_0"), (95, "invisibleBedrock"), (125, "dropper"), (126, "activator_rail"), (132, "tripWire"),
    (157, "double_wooden_slab"), (158, "wooden_slab"), (169, "seaLantern"), (188, "repeating_command_block"), (189, "chain_command_block"),
    (190, "hard_glass_pane"), (191, "hard_stained_glass_pane"), (192, "chemical_heat"),
];

/// The blocks from number 198 on, where Bedrock went its own way.
const FROM_198: [&str; 58] = [
    "grass_path", "frame", "chorus_flower", "purpur_block", "colored_torch_rg", "purpur_stairs", "colored_torch_bp", "undyed_shulker_box",
    "end_bricks", "frosted_ice", "end_rod", "end_gateway", "allow", "deny", "border_block", "magma", "nether_wart_block", "red_nether_brick",
    "bone_block", "structure_void", "shulker_box", "purple_glazed_terracotta", "white_glazed_terracotta", "orange_glazed_terracotta",
    "magenta_glazed_terracotta", "light_blue_glazed_terracotta", "yellow_glazed_terracotta", "lime_glazed_terracotta", "pink_glazed_terracotta",
    "gray_glazed_terracotta", "silver_glazed_terracotta", "cyan_glazed_terracotta", "", "blue_glazed_terracotta", "brown_glazed_terracotta",
    "green_glazed_terracotta", "red_glazed_terracotta", "black_glazed_terracotta", "concrete", "concretePowder", "chemistry_table",
    "underwater_torch", "chorus_plant", "stained_glass", "camera", "podzol", "beetroot", "stonecutter", "glowingobsidian", "netherreactor",
    "info_update", "info_update2", "movingBlock", "observer", "structure_block", "hard_glass", "hard_stained_glass", "reserved6",
];

/// A name without what changed about names over the versions: `seaLantern` is `sea_lantern`.
fn plain(name: &str) -> String {
    name.strip_prefix("minecraft:").unwrap_or(name).chars().filter(|c| *c != '_').map(|c| c.to_ascii_lowercase()).collect()
}

/// The number that a block had, by the name of then.
pub(crate) fn number_of(name: &str) -> Option<u16> {
    static NAMES: OnceLock<HashMap<String, u16>> = OnceLock::new();
    let names = NAMES.get_or_init(|| {
        let later = (198..).zip(FROM_198).filter(|(_, name)| !name.is_empty());
        OWN.into_iter().chain(later).map(|(id, name)| (plain(name), id)).collect()
    });
    let javas = || legacy().block_number(name).filter(|id| *id < 198 && OWN.iter().all(|(own, _)| own != id));
    names.get(&plain(name)).copied().or_else(javas)
}

/// The name that a block's number had.
fn name_of_number(id: u16) -> Option<String> {
    let own = OWN.iter().find(|(own, _)| *own == id).map(|(_, name)| *name);
    let later = || id.checked_sub(198).and_then(|i| FROM_198.get(usize::from(i)).copied()).filter(|name| !name.is_empty());
    let javas = || legacy().block_name(id).filter(|_| id < 198 && id != 166).map(str::to_string);
    own.or_else(later).map(|name| format!("minecraft:{name}")).or_else(javas)
}

/// The block of a number, from the server's rows (`row`) and with what these do not tell: in the world they were read from the crops grew, leaves and
/// snow went, and what was powered or lit went out.
pub(crate) fn numbered(id: u16, data: u8, row: impl Fn(u16, u8) -> Option<BedrockBlock>) -> Option<BedrockBlock> {
    let data = data & 15;
    let bit = |n: u8| Tag::Byte((data >> n & 1) as i8);
    let number = |n: u8| Tag::Int(n.into());
    let mut block = match id {
        6 | 29 | 33 => row(id, data & 7),
        18 | 161 => row(id, data & 3),
        60 | 78 | 81 | 200 => row(id, 0),
        74 => row(id, 4),
        75 => row(76, data),
        83 => row(id, 5),
        94 => row(93, data),
        // A block that a piston moves has no row.
        250 => Some(BedrockBlock { name: "minecraft:moving_block".into(), states: Compound::new() }),
        _ => row(id, data),
    }?;
    if let Some((_, name)) = [(75, "unlit_redstone_torch"), (94, "powered_repeater"), (124, "lit_redstone_lamp")].iter().find(|(n, _)| *n == id) {
        block.name = format!("minecraft:{name}");
    }
    let states = match id {
        6 => vec![("age_bit", bit(3))],
        18 | 161 => vec![("update_bit", bit(2)), ("persistent_bit", bit(3))],
        23 | 125 => vec![("triggered_bit", bit(3))],
        27 | 126 => vec![("rail_data_bit", bit(3))],
        55 | 151 | 178 => vec![("redstone_signal", number(data))],
        59 | 104 | 105 | 141 | 142 | 244 => vec![("growth", number(data & 7))],
        60 => vec![("moisturized_amount", number(data & 7))],
        78 => vec![("height", number(data & 7)), ("covered_bit", bit(3))],
        81 | 83 => vec![("age", number(data))],
        115 | 207 => vec![("age", number(data & 3))],
        117 => vec![("brewing_stand_slot_a_bit", bit(0)), ("brewing_stand_slot_b_bit", bit(1)), ("brewing_stand_slot_c_bit", bit(2))],
        127 => vec![("direction", number(data & 3)), ("age", number((data >> 2).min(2)))],
        131 => vec![("powered_bit", bit(3))],
        154 => vec![("toggle_bit", bit(3))],
        200 => vec![("age", number(data.min(5)))],
        _ => Vec::new(),
    };
    block.states.extend(states.into_iter().map(|(key, value)| (key.to_string(), value)));
    Some(block)
}

/// What a part of a data value counts.
#[derive(Clone, Copy)]
enum Of {
    Bit,
    UpTo(u16),
    One(&'static [&'static str]),
}

/// The blocks that came after number 255, whose names say how many there are: what each part of the data value is, the lowest bits first.
fn parts(name: &str) -> &'static [(&'static str, Of)] {
    use Of::{Bit, One, UpTo};
    const CORAL: Of = One(&["blue", "pink", "purple", "red", "yellow"]);
    const ATTACHED: Of = One(&["standing", "hanging", "side", "multiple"]);
    const AXIS: Of = One(&["y", "x", "z"]);
    match name {
        "wood" => &[("wood_type", One(&["oak", "spruce", "birch", "jungle", "acacia", "dark_oak"])), ("stripped_bit", Bit), ("pillar_axis", AXIS)],
        "coral" | "coral_block" => &[("coral_color", CORAL), ("dead_bit", Bit)],
        "coral_fan" | "coral_fan_dead" => &[("coral_color", CORAL), ("coral_fan_direction", UpTo(1))],
        "coral_fan_hang" | "coral_fan_hang2" | "coral_fan_hang3" => &[("coral_hang_type_bit", Bit), ("dead_bit", Bit), ("coral_direction", UpTo(3))],
        "kelp" => &[("kelp_age", UpTo(25))],
        "seagrass" => &[("sea_grass_type", One(&["default", "double_top", "double_bot"]))],
        "sea_pickle" => &[("cluster_count", UpTo(3)), ("dead_bit", Bit)],
        "turtle_egg" => &[
            ("turtle_egg_count", One(&["one_egg", "two_egg", "three_egg", "four_egg"])),
            ("cracked_state", One(&["no_cracks", "cracked", "max_cracked"])),
        ],
        "bamboo" => &[
            ("bamboo_stalk_thickness", One(&["thin", "thick"])),
            ("bamboo_leaf_size", One(&["no_leaves", "small_leaves", "large_leaves"])),
            ("age_bit", Bit),
        ],
        "scaffolding" => &[("stability", UpTo(7)), ("stability_check", Bit)],
        "bell" => &[("direction", UpTo(3)), ("attachment", ATTACHED), ("toggle_bit", Bit)],
        "grindstone" => &[("direction", UpTo(3)), ("attachment", ATTACHED)],
        "lectern" => &[("direction", UpTo(3)), ("powered_bit", Bit)],
        "campfire" => &[("direction", UpTo(3)), ("extinguished", Bit)],
        "carved_pumpkin" | "loom" => &[("direction", UpTo(3))],
        "lantern" => &[("hanging", Bit)],
        "composter" => &[("composter_fill_level", UpTo(8))],
        "sweet_berry_bush" => &[("growth", UpTo(7))],
        "bubble_column" => &[("drag_down", Bit)],
        "light_block" => &[("block_light_level", UpTo(15))],
        "barrel" => &[("facing_direction", UpTo(5)), ("open_bit", Bit)],
        "smoker" | "lit_smoker" | "blast_furnace" | "lit_blast_furnace" | "stonecutter_block" | "jigsaw" => &[("facing_direction", UpTo(5))],
        "stone_slab3" | "double_stone_slab3" => &[
            ("stone_slab_type_3", One(&["end_stone_brick", "smooth_red_sandstone", "polished_andesite", "andesite", "diorite", "polished_diorite", "granite", "polished_granite"])),
            ("top_slot_bit", Bit),
        ],
        "stone_slab4" | "double_stone_slab4" => &[
            ("stone_slab_type_4", One(&["mossy_stone_brick", "smooth_quartz", "stone", "cut_sandstone", "cut_red_sandstone"])),
            ("top_slot_bit", Bit),
        ],
        _ if name.starts_with("stripped_") => &[("pillar_axis", AXIS)],
        _ if name.ends_with("_stairs") => &[("weirdo_direction", UpTo(3)), ("upside_down_bit", Bit)],
        _ if name.ends_with("_trapdoor") => &[("direction", UpTo(3)), ("upside_down_bit", Bit), ("open_bit", Bit)],
        _ if name.ends_with("_button") => &[("facing_direction", UpTo(5)), ("button_pressed_bit", Bit)],
        _ if name.ends_with("_pressure_plate") => &[("redstone_signal", UpTo(15))],
        _ if name.ends_with("_standing_sign") => &[("ground_sign_direction", UpTo(15))],
        _ if name.ends_with("_wall_sign") => &[("facing_direction", UpTo(5))],
        _ => &[],
    }
}

/// Today's block for one without a number, by its name and its data value.
pub(crate) fn later(name: &str, val: u16) -> Option<BedrockBlock> {
    let (mut left, mut states) = (val, Compound::new());
    for (key, of) in parts(name.strip_prefix("minecraft:")?) {
        let top = match of {
            Of::Bit => 1,
            Of::UpTo(n) => *n,
            Of::One(names) => names.len() as u16 - 1,
        };
        let bits = u16::BITS - top.leading_zeros();
        let n = Some(left & ((1 << bits) - 1)).filter(|n| *n <= top).unwrap_or(0);
        left >>= bits;
        states.insert(key.to_string(), match of {
            Of::Bit => Tag::Byte(n as i8),
            Of::UpTo(_) => Tag::Int(n.into()),
            Of::One(names) => Tag::String(names[usize::from(n)].to_string()),
        });
    }
    let then = BedrockBlock { name: name.to_string(), states };
    let now = older::todays(&then, 0).unwrap_or(then);
    mappings().bedrock_to_java(&now.name, &now.states).is_some().then_some(now)
}

/// Bedrock's numbers of items that are not Java's.
const ITEMS: [(i64, &str); 81] = [
    (335, "kelp"), (350, "cooked_fish"), (358, "map"), (389, "frame"), (395, "emptyMap"), (409, "prismarine_shard"), (410, "hopper"), (411, "rabbit"),
    (412, "cooked_rabbit"), (413, "rabbit_stew"), (414, "rabbit_foot"), (415, "rabbit_hide"), (416, "horsearmorleather"), (417, "horsearmoriron"),
    (418, "horsearmorgold"), (419, "horsearmordiamond"), (420, "lead"), (421, "nameTag"), (422, "prismarine_crystals"), (423, "muttonRaw"),
    (424, "muttonCooked"), (425, "armor_stand"), (426, "end_crystal"), (427, "spruce_door"), (428, "birch_door"), (429, "jungle_door"),
    (430, "acacia_door"), (431, "dark_oak_door"), (432, "chorus_fruit"), (433, "chorus_fruit_popped"), (434, "banner_pattern"),
    (437, "dragon_breath"), (438, "splash_potion"), (441, "lingering_potion"), (443, "command_block_minecart"), (444, "elytra"),
    (445, "shulker_shell"), (446, "banner"), (450, "totem"), (452, "iron_nugget"), (455, "trident"), (457, "beetroot"), (458, "beetroot_seeds"),
    (459, "beetroot_soup"), (460, "salmon"), (461, "clownfish"), (462, "pufferfish"), (463, "cooked_salmon"), (464, "dried_kelp"),
    (465, "nautilus_shell"), (466, "appleEnchanted"), (467, "heart_of_the_sea"), (468, "turtle_shell_piece"), (469, "turtle_helmet"),
    (470, "phantom_membrane"), (471, "crossbow"), (472, "spruce_sign"), (473, "birch_sign"), (474, "jungle_sign"), (475, "acacia_sign"),
    (476, "darkoak_sign"), (477, "sweet_berries"), (500, "record_13"), (501, "record_cat"), (502, "record_blocks"), (503, "record_chirp"),
    (504, "record_far"), (505, "record_mall"), (506, "record_mellohi"), (507, "record_stal"), (508, "record_strad"), (509, "record_ward"),
    (510, "record_11"), (511, "record_wait"), (513, "shield"), (720, "campfire"), (734, "suspicious_stew"), (736, "honeycomb"), (737, "honey_bottle"),
    (742, "netherite_ingot"), (752, "netherite_scrap"),
];

/// The blocks after number 255 of the time when a stack still had a number: theirs is 255 less that of the block, so the first is -2.
const BELOW_ZERO: [&str; 10] = [
    "prismarine_stairs", "dark_prismarine_stairs", "prismarine_bricks_stairs", "stripped_spruce_log", "stripped_birch_log", "stripped_jungle_log",
    "stripped_acacia_log", "stripped_dark_oak_log", "stripped_oak_log", "blue_ice",
];
/// The same from -130 on.
const BELOW_ZERO_130: [&str; 37] = [
    "seagrass", "coral", "coral_block", "coral_fan", "coral_fan_dead", "coral_fan_hang", "coral_fan_hang2", "coral_fan_hang3", "kelp",
    "dried_kelp_block", "acacia_button", "birch_button", "dark_oak_button", "jungle_button", "spruce_button", "acacia_trapdoor",
    "birch_trapdoor", "dark_oak_trapdoor", "jungle_trapdoor", "spruce_trapdoor", "acacia_pressure_plate", "birch_pressure_plate",
    "dark_oak_pressure_plate", "jungle_pressure_plate", "spruce_pressure_plate", "carved_pumpkin", "sea_pickle", "conduit", "", "turtle_egg",
    "bubble_column", "barrier", "stone_slab3", "bamboo", "bamboo_sapling", "scaffolding", "stone_slab4",
];

/// The items that one name stood for, by the data value. (Written as [`plain`] has them.)
const KINDS: [(&str, &[&str]); 8] = [
    ("dye", &[
        "ink_sac", "red_dye", "green_dye", "cocoa_beans", "lapis_lazuli", "purple_dye", "cyan_dye", "light_gray_dye", "gray_dye", "pink_dye",
        "lime_dye", "yellow_dye", "light_blue_dye", "magenta_dye", "orange_dye", "bone_meal", "black_dye", "brown_dye", "blue_dye", "white_dye",
    ]),
    ("boat", &["oak_boat", "spruce_boat", "birch_boat", "jungle_boat", "acacia_boat", "dark_oak_boat", "mangrove_boat", "bamboo_raft"]),
    ("chestboat", &[
        "oak_chest_boat", "spruce_chest_boat", "birch_chest_boat", "jungle_chest_boat", "acacia_chest_boat", "dark_oak_chest_boat",
        "mangrove_chest_boat", "bamboo_chest_raft",
    ]),
    ("bucket", &[
        "bucket", "milk_bucket", "cod_bucket", "salmon_bucket", "tropical_fish_bucket", "pufferfish_bucket", "", "", "water_bucket", "", "lava_bucket",
    ]),
    ("coal", &["coal", "charcoal"]),
    ("skull", &["skeleton_skull", "wither_skeleton_skull", "zombie_head", "player_head", "creeper_head", "dragon_head", "piglin_head"]),
    ("bannerpattern", &[
        "creeper_banner_pattern", "skull_banner_pattern", "flower_banner_pattern", "mojang_banner_pattern", "field_masoned_banner_pattern",
        "bordure_indented_banner_pattern", "piglin_banner_pattern", "globe_banner_pattern",
    ]),
    // (What it leads to is not carried over.)
    ("lodestonecompass", &["compass"]),
];

/// The items that have another name today, by the one of then as [`plain`] has it.
const RENAMED: [(&str, &str); 28] = [
    ("appleenchanted", "enchanted_golden_apple"), ("carrotonastick", "carrot_on_a_stick"), ("chorusfruitpopped", "popped_chorus_fruit"),
    ("clownfish", "tropical_fish"), ("cookedfish", "cooked_cod"), ("darkoaksign", "dark_oak_sign"), ("emptymap", "empty_map"), ("fireball", "fire_charge"),
    ("fireworkcharge", "firework_star"), ("fireworks", "firework_rocket"), ("fireworkscharge", "firework_star"), ("fish", "cod"),
    ("horsearmordiamond", "diamond_horse_armor"), ("horsearmorgold", "golden_horse_armor"), ("horsearmoriron", "iron_horse_armor"),
    ("horsearmorleather", "leather_horse_armor"), ("map", "filled_map"), ("melon", "melon_slice"), ("muttoncooked", "cooked_mutton"),
    ("muttonraw", "mutton"), ("nametag", "name_tag"), ("netherstar", "nether_star"), ("reeds", "sugar_cane"), ("scute", "turtle_scute"),
    ("sign", "oak_sign"), ("speckledmelon", "glistering_melon_slice"), ("totem", "totem_of_undying"), ("turtleshellpiece", "turtle_scute"),
];

/// The mobs by their number, which an egg had as its data value too.
const MOBS: &[(u8, &str)] = &[
    (10, "chicken"), (11, "cow"), (12, "pig"), (13, "sheep"), (14, "wolf"), (15, "villager"), (16, "mooshroom"), (17, "squid"), (18, "rabbit"),
    (19, "bat"), (20, "iron_golem"), (21, "snow_golem"), (22, "ocelot"), (23, "horse"), (24, "donkey"), (25, "mule"), (26, "skeleton_horse"),
    (27, "zombie_horse"), (28, "polar_bear"), (29, "llama"), (30, "parrot"), (31, "dolphin"), (32, "zombie"), (33, "creeper"), (34, "skeleton"),
    (35, "spider"), (36, "zombie_pigman"), (37, "slime"), (38, "enderman"), (39, "silverfish"), (40, "cave_spider"), (41, "ghast"),
    (42, "magma_cube"), (43, "blaze"), (44, "zombie_villager"), (45, "witch"), (46, "stray"), (47, "husk"), (48, "wither_skeleton"),
    (49, "guardian"), (50, "elder_guardian"), (51, "npc"), (52, "wither"), (53, "ender_dragon"), (54, "shulker"), (55, "endermite"), (56, "agent"),
    (57, "vindicator"), (58, "phantom"), (59, "ravager"), (61, "armor_stand"), (63, "player"), (64, "item"), (65, "tnt"), (66, "falling_block"),
    (68, "xp_bottle"), (69, "xp_orb"), (70, "eye_of_ender_signal"), (71, "ender_crystal"), (72, "fireworks_rocket"), (73, "thrown_trident"),
    (74, "turtle"), (75, "cat"), (76, "shulker_bullet"), (77, "fishing_hook"), (79, "dragon_fireball"), (80, "arrow"), (81, "snowball"),
    (82, "egg"), (83, "painting"), (84, "minecart"), (85, "fireball"), (86, "splash_potion"), (87, "ender_pearl"), (88, "leash_knot"),
    (89, "wither_skull"), (90, "boat"), (93, "lightning_bolt"), (94, "small_fireball"), (95, "area_effect_cloud"), (96, "hopper_minecart"),
    (97, "tnt_minecart"), (98, "chest_minecart"), (100, "command_block_minecart"), (101, "lingering_potion"), (102, "llama_spit"),
    (103, "evocation_fang"), (104, "evocation_illager"), (105, "vex"), (108, "pufferfish"), (109, "salmon"), (110, "drowned"),
    (111, "tropicalfish"), (112, "cod"), (113, "panda"), (114, "pillager"), (115, "villager_v2"), (116, "zombie_villager_v2"),
    (118, "wandering_trader"), (121, "fox"), (122, "bee"),
];

/// The identifier of a mob that has a number. (Its kind is the lowest byte; the others say what it is like.)
pub fn mob(number: i64) -> Option<String> {
    MOBS.iter().find(|(n, _)| i64::from(*n) == number & 0xff).map(|(_, name)| format!("minecraft:{name}"))
}

/// The name of a stack: as it says, or what its number was called. A number without a name is the number.
pub fn item_name(stack: &Compound) -> Option<String> {
    if let Some(name) = stack.get("Name").and_then(Tag::as_str) {
        return Some(name).filter(|n| !n.is_empty()).map(|n| if n.contains(':') { n.to_string() } else { format!("minecraft:{n}") });
    }
    let number = stack.get("id").and_then(Tag::as_i64)?;
    let from = |names: &'static [&'static str], first: i64| usize::try_from(first - number).ok().and_then(|i| names.get(i)).filter(|n| !n.is_empty());
    let name = match number {
        0 => Some("minecraft:air".to_string()),
        1..=255 => name_of_number(number as u16),
        ..=-1 => from(&BELOW_ZERO, -2).or_else(|| from(&BELOW_ZERO_130, -130)).map(|n| format!("minecraft:{n}")),
        _ => ITEMS.iter().find(|(n, _)| *n == number).map(|(_, n)| format!("minecraft:{n}")).or_else(|| legacy().block_name(u16::try_from(number).ok()?).map(str::to_string)),
    };
    Some(name.unwrap_or_else(|| number.to_string()))
}

/// Today's name of an item that had another, by the one of then and its data value.
pub(crate) fn todays_item(name: &str, data: i16) -> Option<String> {
    let (bare, short) = (name.strip_prefix("minecraft:")?, plain(name));
    let known = |now: &str| Some(format!("minecraft:{now}"));
    if let Some((_, kinds)) = KINDS.iter().find(|(then, _)| *then == short) {
        return known(kinds.get(data.max(0) as usize).filter(|k| !k.is_empty()).unwrap_or(&kinds[0]));
    }
    if short == "spawnegg" {
        let mob = mob(data.into())?;
        let egg = match mob.strip_prefix("minecraft:")? {
            "evocation_illager" => "evoker",
            "tropicalfish" => "tropical_fish",
            other => other.strip_suffix("_v2").unwrap_or(other),
        };
        return known(&format!("{egg}_spawn_egg"));
    }
    if let Some((_, now)) = RENAMED.iter().find(|(then, _)| *then == short) {
        return known(now);
    }
    if let Some(record) = bare.strip_prefix("record_") {
        return known(&format!("music_disc_{record}"));
    }
    let bare_name = || older::todays(&BedrockBlock { name: name.to_string(), states: Compound::new() }, 0);
    legacy_bedrock_block(name, data.max(0) as u16).or_else(bare_name).map(|b| b.name).filter(|now| now != name)
}

/// The block that a stack places, as it is today, when that has another name than the stack. (One name stood for several, and this says which.)
pub(crate) fn block_of(stack: &Compound, name: &str) -> Option<BedrockBlock> {
    let block = stack.get("Block").and_then(Tag::as_compound).filter(|b| b.get("name").and_then(Tag::as_str) == Some(name))?;
    // (A head says by its data value what it is of.)
    let told = KINDS.iter().all(|(then, _)| *then != plain(name));
    BedrockBlock::from_compound(block).filter(|b| told && b.name != name)
}

/// The number of 1.20.80, the first with `turtle_scute`.
const FIRST_TURTLE_SCUTE: i32 = 18_108_416;

/// How the version being written calls an item that has another name there: that name, its data value, and the block it places where the name
/// stands for several.
pub fn item_of_then(name: &str) -> Option<(String, i16, Option<BedrockBlock>)> {
    match name {
        "minecraft:turtle_scute" if block_version() < FIRST_TURTLE_SCUTE => return Some(("minecraft:scute".into(), 0, None)),
        // (One with lava was a block of its own. The item was not.)
        "minecraft:cauldron" => return None,
        _ => {}
    }
    let m = mappings();
    let plainest = m.bedrock_by_name.get(name)?.iter().min_by_key(|id| m.rank[**id as usize])?;
    let then = downgraded(&m.bedrock[*plainest as usize]).filter(|then| then.name != name)?;
    if then.name == "minecraft:skull" {
        let heads = KINDS.iter().find(|(n, _)| *n == "skull").map_or(&[][..], |(_, kinds)| kinds);
        let kind = heads.iter().position(|k| name.strip_prefix("minecraft:") == Some(*k))?;
        return Some((then.name.clone(), kind as i16, None));
    }
    Some((then.name.clone(), 0, Some(then.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item_mappings;
    use crate::legacy::legacy_bedrock_numeric;

    fn state(b: &BedrockBlock) -> String {
        let s = b.to_state();
        let list: Vec<_> = s.properties.iter().map(|(k, v)| format!("{k}={v}")).collect();
        format!("{}|{}", s.name.trim_start_matches("minecraft:"), list.join(","))
    }

    fn java(b: &BedrockBlock) -> Option<String> {
        let mut s = mappings().bedrock_to_java(&b.name, &b.states)?.clone();
        s.name = s.name.replace("minecraft:", "");
        Some(s.to_string())
    }

    /// Where both had the same number, Bedrock's block is Java's of that number, but for what the two said otherwise.
    #[test]
    fn a_number_that_both_had_is_the_same_block() {
        use std::collections::{BTreeMap, BTreeSet};
        let of = |s: Option<&mctk_java::BlockState>| {
            let full = s.map(|s| mappings().complete_java(s)).unwrap_or(mctk_java::BlockState::new("nothing"));
            full.properties.into_iter().chain([("block".to_string(), full.name)]).collect::<BTreeMap<_, _>>()
        };
        let mut other = BTreeMap::<String, BTreeSet<u16>>::new();
        for id in (1..198u16).filter(|id| OWN.iter().all(|(own, _)| own != id)) {
            for data in (0..16).filter(|d| legacy().has_exact_block(id, *d)) {
                let b = legacy_bedrock_numeric(id, data);
                let (now, java) = (of(b.as_ref().and_then(|b| mappings().bedrock_to_java(&b.name, &b.states))), of(legacy().block(id, data)));
                for (key, _) in now.iter().filter(|(key, value)| java.get(*key).unwrap_or(*value) != *value) {
                    other.entry(key.clone()).or_default().insert(id);
                }
            }
        }
        let other: Vec<_> = other.iter().map(|(key, ids)| format!("{key} {}", ids.iter().map(u16::to_string).collect::<Vec<_>>().join(" "))).collect();
        // Other kinds or another order of them, and what a block entity says (of beds, banners, heads and pots). The sides of pistons, buttons and
        // trapdoors, the bits of leaves, trapdoors and gates, and the halves of doors. The rest are data values that only one of the two had, and what is
        // told by the blocks around it.
        let doors = "193 194 195 196 197";
        let (gates, joined) = ("107 183 184 185 186 187", ["down", "east", "north", "south"].map(|side| format!("{side} 99 100")));
        let [down, east, north, south] = &joined;
        assert_eq!(other, [
            "age 59 104 105 115 127 141 142", "axis 162 170",
            "block 3 24 26 31 38 43 44 46 85 86 118 139 140 144 145 155 162 166 168 175 176 177 179 181 182",
            "conditional 137", down, east, "enabled 154", "extended 29 33", "face 77 143", &format!("facing 26 29 33 50 61 62 64 71 75 76 77 96 127 143 167 {doors}"),
            &format!("half 96 167 175 {doors}"), "has_bottle_0 117", "has_bottle_1 117", "has_bottle_2 117", "has_record 84", &format!("hinge 64 71 {doors}"),
            &format!("in_wall {gates}"), "layers 78", "level 118", "moisture 60", north, "occupied 26", &format!("open 96 167 {doors}"), "persistent 18 161",
            &format!("powered 27 28 64 70 71 72 77 {} 143 149 150 {} {doors}", &gates[..3], &gates[4..]), south, "stage 6", "triggered 23", "type 182", "up 99 100 106 139",
            "west 99 100 160",
        ]);
    }

    /// The server's rows know the blocks by the numbers whose names these are.
    #[test]
    fn every_name_of_then_is_the_block_of_its_number() {
        for (id, name) in OWN.into_iter().chain((198..).zip(FROM_198)).filter(|(id, name)| !name.is_empty() && *id != 250) {
            let name = format!("minecraft:{name}");
            assert_eq!((number_of(&name), name_of_number(id)), (Some(id), Some(name.clone())));
            let now = BedrockBlock::from_compound(&Compound::from([("name".to_string(), Tag::String(name.clone())), ("val".to_string(), Tag::Short(0))])).unwrap();
            assert_eq!(Some(&now), legacy_bedrock_numeric(id, 0).as_ref(), "{name}");
        }
        assert_eq!(number_of("minecraft:planks"), Some(5));
        assert_eq!([number_of("minecraft:sea_lantern"), number_of("minecraft:stained_glass"), number_of("minecraft:smooth_stone")], [Some(169), Some(241), None]);
    }

    #[test]
    fn a_block_keeps_what_its_data_value_said() {
        let said = |id, data| state(&legacy_bedrock_numeric(id, data).unwrap());
        assert_eq!(said(6, 2), "birch_sapling|age_bit=b:0");
        assert_eq!(said(18, 5), "spruce_leaves|persistent_bit=b:0,update_bit=b:1");
        assert_eq!(said(161, 9), "dark_oak_leaves|persistent_bit=b:1,update_bit=b:0");
        assert_eq!(said(78, 3), "snow_layer|covered_bit=b:0,height=i:3");
        assert_eq!(said(75, 1), "unlit_redstone_torch|torch_facing_direction=s:west");
        assert_eq!(said(99, 10).split('|').next(), Some("mushroom_stem"));
        assert_eq!(said(250, 0), "moving_block|");
        assert!(legacy_bedrock_numeric(0, 0).is_none() && legacy_bedrock_numeric(230, 0).is_none());
        // By name: those that Bedrock had at another number, and those that never had one.
        let named = |name: &str, val: i16| java(&BedrockBlock::from_compound(&Compound::from([("name".to_string(), Tag::String(format!("minecraft:{name}"))), ("val".to_string(), Tag::Short(val))])).unwrap()).unwrap();
        for (name, val, now) in [
            ("stained_glass", 14, "red_stained_glass"), ("concrete", 3, "light_blue_concrete"), ("concretePowder", 15, "black_concrete_powder"),
            ("wheat", 7, "wheat[age=7]"), ("shulker_box", 10, "purple_shulker_box[facing=up]"), ("silver_glazed_terracotta", 2, "light_gray_glazed_terracotta[facing=north]"),
            ("stripped_oak_log", 1, "stripped_oak_log[axis=x]"), ("coral_block", 8 | 3, "dead_fire_coral_block"), ("sea_pickle", 2, "sea_pickle[pickles=3,waterlogged=true]"),
            ("wood", 8 | 2, "stripped_birch_wood[axis=y]"), ("smooth_stone", 0, "smooth_stone"), ("stone_slab4", 8 | 2, "stone_slab[type=top,waterlogged=false]"),
            ("turtle_egg", 4 | 1, "turtle_egg[eggs=2,hatch=1]"),
        ] {
            assert_eq!(named(name, val), now, "{name}:{val}");
        }
    }

    /// Each data value of a block that had no number is one that 1.17.41, the oldest version with a table, has too, and a block of Java.
    #[test]
    fn a_block_that_had_no_number_has_the_states_it_has_in_the_oldest_table() {
        let oldest = mctk_registry::builtin::bedrock("1.17.41.01").unwrap();
        let mut seen = 0;
        for name in oldest.blocks.keys().filter(|n| number_of(n).is_none()) {
            let parts = parts(name.trim_start_matches("minecraft:"));
            let bits: u32 = parts.iter().map(|(_, of)| match of { Of::Bit => 1, Of::UpTo(n) => u16::BITS - n.leading_zeros(), Of::One(l) => usize::BITS - (l.len() - 1).leading_zeros() }).sum();
            for val in (0..1u16 << bits).filter(|_| !parts.is_empty()) {
                let now = later(name, val).unwrap_or_else(|| panic!("{name}:{val}"));
                assert!(java(&now).is_some(), "{name}:{val} is {}", state(&now));
                seen += 1;
            }
            let def = &oldest.blocks[name];
            for (key, of) in parts {
                let has = |v: String| def.properties.get(*key).is_some_and(|l| l.contains(&v));
                assert!(match of { Of::Bit => has("b:1".into()), Of::UpTo(n) => has(format!("i:{n}")), Of::One(l) => l.iter().all(|v| has(format!("s:{v}"))) }, "{name} {key}");
            }
        }
        assert!(seen > 900, "{seen}");
    }

    #[test]
    fn an_item_of_then_is_what_it_is_today() {
        let of = |name: &str, data| item_mappings().bedrock_to_java(&format!("minecraft:{name}"), data).map(|n| n.trim_start_matches("minecraft:"));
        for (name, data, now) in [
            ("stone", 0, "stone"), ("stone", 1, "granite"), ("planks", 1, "spruce_planks"), ("wool", 14, "red_wool"), ("dye", 4, "lapis_lazuli"), ("dye", 0, "ink_sac"),
            ("coal", 0, "coal"), ("coal", 1, "charcoal"), ("bucket", 8, "water_bucket"), ("bucket", 0, "bucket"), ("skull", 4, "creeper_head"), ("boat", 2, "birch_boat"),
            ("red_flower", 0, "poppy"), ("double_plant", 4, "rose_bush"), ("grass", 0, "grass_block"), ("tallgrass", 2, "fern"), ("quartz_block", 1, "chiseled_quartz_block"),
            ("log2", 1, "dark_oak_log"), ("wood", 9, "stripped_spruce_wood"), ("anvil", 4, "chipped_anvil"), ("concretePowder", 5, "lime_concrete_powder"), ("map", 0, "filled_map"),
            ("emptyMap", 0, "map"), ("record_wait", 0, "music_disc_wait"), ("horsearmoriron", 0, "iron_horse_armor"), ("sign", 0, "oak_sign"), ("fish", 0, "cod"), ("melon", 0, "melon_slice"),
            ("spawn_egg", 36, "zombified_piglin_spawn_egg"), ("spawn_egg", 104, "evoker_spawn_egg"), ("bed", 14, "red_bed"), ("reeds", 0, "sugar_cane"), ("stone_block_slab", 0, "smooth_stone_slab"),
            ("seaLantern", 0, "sea_lantern"), ("fireworksCharge", 0, "firework_star"), ("diamond_sword", 12, "diamond_sword"), ("lodestonecompass", 0, "compass"), ("scute", 0, "turtle_scute"),
        ] {
            assert_eq!(of(name, data), Some(now), "{name}:{data}");
        }
        assert_eq!(item_mappings().bedrock_to_java("mod:planks", 1), None);
    }

    #[test]
    fn a_stack_says_what_it_is_by_its_block_or_by_a_number() {
        let block = Compound::from([
            ("name".to_string(), Tag::String("minecraft:red_flower".into())),
            ("states".to_string(), Tag::Compound(Compound::from([("flower_type".to_string(), Tag::String("allium".into()))]))),
            ("version".to_string(), Tag::Int(18_100_737)),
        ]);
        let flower = Compound::from([("Name".to_string(), Tag::String("minecraft:red_flower".into())), ("Damage".to_string(), Tag::Short(0)), ("Block".to_string(), Tag::Compound(block))]);
        assert_eq!(item_mappings().stack_to_java(&flower), Some("minecraft:allium"));
        let numbered = |id: i16, data: i16| {
            let stack = Compound::from([("id".to_string(), Tag::Short(id)), ("Damage".to_string(), Tag::Short(data)), ("Count".to_string(), Tag::Byte(1))]);
            item_mappings().stack_to_java(&stack).map_or_else(|| format!("? {}", item_name(&stack).unwrap()), |n| n.replace("minecraft:", ""))
        };
        for (id, data, now) in [
            (5, 2, "birch_planks"), (54, 0, "chest"), (241, 14, "red_stained_glass"), (125, 0, "dropper"), (158, 1, "spruce_slab"), (276, 40, "diamond_sword"), (351, 15, "bone_meal"),
            (325, 10, "lava_bucket"), (358, 0, "filled_map"), (395, 0, "map"), (397, 1, "wither_skeleton_skull"), (383, 32, "zombie_spawn_egg"), (444, 0, "elytra"), (446, 15, "white_banner"),
            (425, 0, "armor_stand"), (466, 0, "enchanted_golden_apple"), (500, 0, "music_disc_13"), (-2, 0, "prismarine_stairs"), (-132, 1, "brain_coral_block"), (-159, 0, "turtle_egg"),
            (-166, 2, "stone_slab"), (355, 14, "red_bed"), (349, 0, "cod"), (389, 0, "item_frame"), (999, 0, "? 999"),
        ] {
            assert_eq!(numbered(id, data), now, "{id}:{data}");
        }
        assert_eq!([mob(0x130a), mob(32), mob(1)], [Some("minecraft:chicken".to_string()), Some("minecraft:zombie".to_string()), None]);
    }
}
