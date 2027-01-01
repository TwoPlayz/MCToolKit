//! The game rules (GRF) editor: a screen over the tags of a `.grf` file, as the map and
//! inventory screens are over theirs. It edits the tree `mctk_console::grf_read` gives:
//! `Rules`, a list of `{Name, Parameters, Rules}`, and `Files`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Color32, Rect, Sense, Ui, Vec2, pos2, vec2};
use mctk_console::Loc;
use mctk_nbt::{Compound, List, NamedTag, Tag, TagType};

use crate::nbt_view::NbtTree;

use crate::icons::{self, Icon};
use crate::{ctx_menu, theme, widgets};

/// The rules the game knows (from the GRF documentation).
const RULES: &[&str] = &[
    "MapOptions", "ApplySchematic", "GenerateStructure", "GenerateBox", "PlaceBlock", "PlaceContainer", "PlaceSpawner", "BiomeOverride", "StartFeature", "AddItem", "AddEnchantment", "WeighedTreasureItem", "RandomItemSet", "DistributeItems", "WorldPosition", "LevelRules", "NamedArea", "ActiveChunkArea", "TargetArea", "ScoreRing", "ThermalArea", "PlayerBoundsVolume", "Killbox", "BlockLayer", "UseBlock", "CollectItem", "CompleteAll", "UpdatePlayer", "OnGameStartSpawnPositions", "OnInitializeWorld", "SpawnPositionSet", "PopulateContainer", "DegradationSequence", "RandomDissolveDegrade", "DirectionalDegrade", "GrantPermissions", "AllowIn", "LayerGeneration", "LayerAsset", "AnyCombinationOf", "CombinationDefinition", "Variations", "BlockDef", "LayerSize", "UniformSize", "RandomizeSize", "LinearBlendSize", "LayerShape", "BasicShape", "StarShape", "PatchyShape", "RingShape", "SpiralShape", "LayerFill", "BasicLayerFill", "CurvedLayerFill", "WarpedLayerFill", "LayerTheme", "NullTheme", "FilterTheme", "ShaftsTheme", "BasicPatchesTheme", "BlockStackTheme", "RainbowTheme", "TerracottaTheme", "FunctionPatchesTheme", "SimplePatchesTheme", "CarpetTrapTheme", "MushroomBlockTheme", "TextureTheme", "SchematicTheme", "BlockCollisionException", "Powerup", "Checkpoint", "CustomBeacon", "ActiveViewArea",
];

/// The parameters each rule is known to take (seen in the game's own files).
fn known_parameters(rule: &str) -> &'static [&'static str] {
    match rule {
        "MapOptions" => &["seed", "spawnX", "spawnY", "spawnZ", "flatworld", "mapSize", "themeId", "texturePackId", "saveName", "worldName", "displayName", "worldDescription", "baseSaveName", "worldPreviewImage"],
        "LevelRules" => &["ruleType"],
        "UpdatePlayer" => &["spawnX", "spawnY", "spawnZ", "yRot", "xRot", "health", "food", "descriptionName", "promptName", "dataTag"],
        "AddItem" => &["itemId", "quantity", "auxValue", "slot", "dataTag"],
        "CompleteAll" => &["goalType", "descriptionName", "promptName"],
        "CollectItem" => &["itemId", "quantity", "dataTag"],
        "NamedArea" => &["name", "x0", "y0", "z0", "x1", "y1", "z1", "dataTag"],
        "Killbox" => &["name", "x0", "y0", "z0", "x1", "y1", "z1", "descriptionName"],
        // (The boosts and updrafts of the Glide mini game: see `grf_boxes`.)
        "ThermalArea" => &["name", "x0", "y0", "z0", "x1", "y1", "z1", "speedBoost", "boostDirection", "staticLift", "targetHeight", "liftForceModifier", "condition_type", "condition_value_0", "condition_value_1", "dataTag", "descriptionName", "promptName"],
        "StartFeature" => &["chunkX", "chunkZ", "feature"],
        "BlockDef" => &["blockId", "blockAux"],
        "LayerAsset" => &["filename", "name", "size"],
        "LayerGeneration" => &["align", "dY", "target"],
        "AllowIn" => &["target", "type"],
        "BasicShape" | "BasicLayerFill" | "FilterTheme" | "AnyCombinationOf" => &["type"],
        "UniformSize" => &["size"],
        "StarShape" => &["points"],
        "RingShape" => &["holeSize"],
        "CurvedLayerFill" => &["dY", "thickness", "type"],
        "WarpedLayerFill" => &["dY", "scale", "thickness"],
        "LayerTheme" => &["pass"],
        "MushroomBlockTheme" => &["blockId"],
        "SimplePatchesTheme" => &["blockId", "freq", "scale"],
        "BasicPatchesTheme" => &["freq", "scale", "startHeight"],
        "ShaftsTheme" => &["color", "startHeight"],
        _ => &[],
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Page {
    World,
    #[default]
    Player,
    Messages,
    Advanced,
}

/// What the screen remembers from one frame to the next.
#[derive(Default)]
pub struct State {
    page: Page,
    /// The rule picked on the Advanced page, as indices from the top list down.
    picked: Vec<usize>,
    /// The rules whose insides are shown.
    open: HashSet<Vec<usize>>,
    /// The message picked on the Messages page, and the language its words are shown in.
    message: Vec<usize>,
    language: usize,
    new_parameter: String,
    note: String,
    /// The player's items as the inventory screen's own document, and what they were made from.
    inventory: Option<(Tag, Box<NbtTree>)>,
    /// Where the file is, when it is one on disk (to find the pack's words beside it).
    pub file: Option<PathBuf>,
    words: Option<Words>,
    /// Whether the words have been looked for.
    looked: bool,
    /// The drag or text box whose changes are one undo step (kept by the tree).
    pub group: Option<egui::Id>,
}

impl State {
    pub fn new(file: Option<PathBuf>) -> State {
        State { file, ..Default::default() }
    }
}

/// Whether a document's top tag is a game rules file's.
pub fn is_grf(tag: &Tag) -> bool {
    tag.as_compound().is_some_and(|c| matches!(c.get("Rules"), Some(Tag::List(_))) && matches!(c.get("Compression"), Some(Tag::String(_))))
}

// ---- the rule tree

pub(crate) fn name_of(rule: &Compound) -> &str {
    rule.get("Name").and_then(Tag::as_str).unwrap_or("?")
}

pub(crate) fn new_rule(name: &str, parameters: &[(&str, &str)]) -> Tag {
    let mut c = Compound::default();
    c.insert("Name".into(), Tag::String(name.into()));
    c.insert("Parameters".into(), Tag::Compound(parameters.iter().map(|(k, v)| (k.to_string(), Tag::String(v.to_string()))).collect()));
    c.insert("Rules".into(), Tag::List(List::new(TagType::Compound)));
    Tag::Compound(c)
}

/// The list of rules inside `c` (a rule, or the top tag).
pub(crate) fn children(c: &Compound) -> Option<&List> {
    match c.get("Rules") {
        Some(Tag::List(l)) => Some(l),
        _ => None,
    }
}

/// The same to change, made if it is not there.
pub(crate) fn children_mut(c: &mut Compound) -> Option<&mut List> {
    let list = c.entry("Rules".into()).or_insert_with(|| Tag::List(List::new(TagType::Compound)));
    match list {
        Tag::List(l) => Some(l),
        _ => None,
    }
}

fn find(c: &Compound, name: &str) -> Option<usize> {
    children(c)?.iter().position(|r| r.as_compound().is_some_and(|r| name_of(r) == name))
}

fn child<'a>(c: &'a Compound, name: &str) -> Option<&'a Compound> {
    children(c)?.get(find(c, name)?)?.as_compound()
}

/// The rule `name` inside `c`, added when there is none.
fn child_or_new<'a>(c: &'a mut Compound, name: &str) -> Option<&'a mut Compound> {
    let at = find(c, name);
    let list = children_mut(c)?;
    let at = match at {
        Some(i) => i,
        None => {
            list.push(new_rule(name, &[])).ok()?;
            list.len() - 1
        }
    };
    list.get_mut(at)?.as_compound_mut()
}

fn remove_child(c: &mut Compound, name: &str) {
    if let (Some(i), Some(list)) = (find(c, name), children_mut(c)) {
        list.remove(i);
    }
}

fn at<'a>(root: &'a Compound, path: &[usize]) -> Option<&'a Compound> {
    path.iter().try_fold(root, |c, &i| children(c)?.get(i)?.as_compound())
}

fn at_mut<'a>(root: &'a mut Compound, path: &[usize]) -> Option<&'a mut Compound> {
    path.iter().try_fold(root, |c, &i| children_mut(c)?.get_mut(i)?.as_compound_mut())
}

pub(crate) fn get(rule: &Compound, key: &str) -> Option<String> {
    let value = rule.get("Parameters")?.as_compound()?.get(key)?;
    value.as_str().map(str::to_string).or_else(|| value.as_i64().map(|v| v.to_string()))
}

pub(crate) fn set(rule: &mut Compound, key: &str, value: Option<String>) {
    let parameters = rule.entry("Parameters".into()).or_insert_with(|| Tag::Compound(Compound::default()));
    let Some(parameters) = parameters.as_compound_mut() else { return };
    match value {
        Some(v) => {
            parameters.insert(key.into(), Tag::String(v));
        }
        None => {
            parameters.shift_remove(key);
        }
    }
}

/// A parameter as a number, or `or` where it is missing or is none.
pub(crate) fn number(rule: &Compound, key: &str, or: f64) -> f64 {
    get(rule, key).and_then(|v| v.parse().ok()).unwrap_or(or)
}

/// A number as the game writes it: a whole one without a point.
pub(crate) fn written(v: f64) -> String {
    if v.fract() == 0.0 { format!("{}", v as i64) } else { format!("{v}") }
}

// ---- small widgets

fn muted(ui: &mut Ui, text: impl Into<String>) {
    ui.label(egui::RichText::new(text.into()).color(theme::text_muted()));
}

fn heading(ui: &mut Ui, text: &str) {
    ui.label(egui::RichText::new(text).font(theme::bold(15.0)).color(theme::strong()));
}

fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let out = widgets::card(ui, 10, add);
    ui.add_space(8.0);
    out
}

/// A numeric parameter: drag or type it.
fn number_box(ui: &mut Ui, rule: &mut Compound, key: &str, label: &str, range: std::ops::RangeInclusive<f64>, or: f64) {
    muted(ui, label);
    let mut v = number(rule, key, or);
    // (A number of the file beyond that range stays as it is.)
    if crate::number::show(ui, &mut v, false, |b| b.range(range).clamp_existing_to_range(false).speed(0.25).max_decimals(2)).changed() {
        set(rule, key, Some(written(v)));
    }
}

/// A [`number_box`] of a fixed size.
fn angle_box(ui: &mut Ui, rule: &mut Compound, key: &str, label: &str, color: Color32, range: std::ops::RangeInclusive<f64>) {
    ui.label(egui::RichText::new(label).color(color));
    let mut v = number(rule, key, 0.0);
    if ui.add_sized(vec2(56.0, 20.0), |ui: &mut Ui| crate::number::show(ui, &mut v, false, |b| b.range(range).clamp_existing_to_range(false).speed(0.25).max_decimals(2))).changed() {
        set(rule, key, Some(written(v)));
    }
}

/// Which items count for a message: every type of the item, or only the ones carrying a tag (the
/// number an `AddItem` rule puts on what it hands out, as the tutorial's goals do).
fn collect_match(ui: &mut Ui, item: &mut Compound, row: usize) {
    fn any_type() -> &'static str {
    t!("grf_view.any_type")
}
    fn only_tagged() -> &'static str {
    t!("grf_view.only_with_tag")
}
    let was = get(item, "dataTag").is_some();
    let mut tagged = was;
    egui::ComboBox::from_id_salt(("grf-match", row))
        .width(110.0)
        .selected_text(if tagged { only_tagged() } else { any_type() })
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut tagged, false, any_type()).on_hover_text(t!("grf_view.every_type_of_this_item_counts"));
            ui.selectable_value(&mut tagged, true, only_tagged()).on_hover_text(t!("grf_view.only_the_item_carrying_this_tag_number"));
        });
    if tagged != was {
        set(item, "dataTag", tagged.then(|| "1".to_string()));
        if !tagged {
            set(item, "auxValue", None);
        }
    }
    if tagged {
        number_box(ui, item, "dataTag", t!("grf_view.tag"), 0.0..=32767.0, 1.0);
    }
}

/// A text parameter with a line saying what it is; clearing the box takes it away.
fn text_row(ui: &mut Ui, rule: &mut Compound, key: &str, label: &str, about: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.add_sized(vec2(130.0, 20.0), egui::Label::new(egui::RichText::new(label).color(theme::text_muted())));
        let mut v = get(rule, key).unwrap_or_default();
        let width = ui.available_width().clamp(160.0, 340.0);
        if ui.add(egui::TextEdit::singleline(&mut v).desired_width(width).id_salt(("grf", key))).changed() {
            set(rule, key, (!v.is_empty()).then_some(v));
        }
    });
    if !about.is_empty() {
        ui.add(egui::Label::new(egui::RichText::new(about).color(theme::text_muted()).size(11.5)).wrap());
    }
}

const SPAWN: [(&str, &str); 3] = [("spawnX", "0"), ("spawnY", "64"), ("spawnZ", "0")];

fn spawn_boxes(ui: &mut Ui, rule: &mut Compound) {
    ui.horizontal_wrapped(|ui| {
        number_box(ui, rule, "spawnX", "X", -30_000_000.0..=30_000_000.0, 0.0);
        number_box(ui, rule, "spawnY", "Y", 0.0..=256.0, 64.0);
        number_box(ui, rule, "spawnZ", "Z", -30_000_000.0..=30_000_000.0, 0.0);
    });
}

fn spawn_of(rule: Option<&Compound>) -> Option<[String; 3]> {
    let rule = rule?;
    Some([get(rule, "spawnX")?, get(rule, "spawnY")?, get(rule, "spawnZ")?])
}

fn set_spawn(rule: &mut Compound, at: [String; 3]) {
    for ((key, _), value) in SPAWN.iter().zip(at) {
        set(rule, key, Some(value));
    }
}

/// A switch over a group of parameters: off takes them out, on puts `defaults` in.
fn group_switch(ui: &mut Ui, rule: &mut Compound, label: &str, defaults: &[(&str, &str)]) -> bool {
    let mut on = defaults.iter().any(|(k, _)| get(rule, k).is_some());
    if widgets::toggle(ui, &mut on, label, true).changed() {
        for (k, v) in defaults {
            set(rule, k, on.then(|| v.to_string()));
        }
    }
    on
}

/// Draws the screen; false when it is left.
pub fn show(ui: &mut Ui, root: &mut Tag, state: &mut State, title: &str) -> bool {
    let Some(root) = root.as_compound_mut() else { return false };
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, theme::bg());
    let mut open = true;

    let bar = Rect::from_min_size(full.min, vec2(full.width(), 38.0));
    ui.painter().rect_filled(bar, 0.0, theme::deep());
    ui.painter().text(bar.left_center() + vec2(14.0, 0.0), Align2::LEFT_CENTER, t!("grf_view.grf_editor", title = title), theme::bold(15.0), theme::strong());
    let cross = Rect::from_center_size(bar.right_center() - vec2(22.0, 0.0), Vec2::splat(28.0));
    if crate::editor::close_button(ui, cross, ui.id().with("grf-close")).on_hover_text(t!("common.back_to_the_tags")).clicked() {
        open = false;
    }

    let narrow = full.width() < 640.0;
    let nav = Rect::from_min_max(pos2(full.left(), bar.bottom()), pos2(full.left() + if narrow { 46.0 } else { 160.0 }, full.bottom()));
    ui.painter().rect_filled(nav, 0.0, theme::deep());
    let mut y = nav.top() + 6.0;
    for (page, icon, label) in [(Page::World, Icon::ChunkGrid, t!("grf_view.world")), (Page::Player, Icon::User, t!("grf_view.player_defaults")), (Page::Messages, Icon::File, t!("grf_view.messages")), (Page::Advanced, Icon::Level, t!("grf_view.advanced"))] {
        let row = Rect::from_min_size(pos2(nav.left() + 6.0, y), vec2(nav.width() - 12.0, 34.0));
        let resp = ui.interact(row, ui.id().with(("grf-nav", label)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        if state.page == page || resp.hovered() {
            ui.painter().rect_filled(row, theme::radius(4), if state.page == page { theme::button() } else { theme::button_hover() });
        }
        let at = if narrow { row.center() } else { row.left_center() + vec2(16.0, 0.0) };
        icons::paint(ui.painter(), Rect::from_center_size(at, Vec2::splat(16.0)), icon, theme::text());
        let resp = if narrow {
            resp.on_hover_text(label)
        } else {
            ui.painter().text(row.left_center() + vec2(32.0, 0.0), Align2::LEFT_CENTER, label, theme::regular(14.0), theme::text());
            resp
        };
        if resp.clicked() {
            state.page = page;
        }
        y += 38.0;
    }

    let body = Rect::from_min_max(pos2(nav.right() + 10.0, bar.bottom() + 10.0), full.max - vec2(8.0, crate::season::ROOM));
    crate::season::below(ui.painter(), full, body);
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(body));
    inner.set_clip_rect(body);
    let cards = egui::ScrollArea::vertical().id_salt(("grf-page", state.page as u8)).auto_shrink(false).show(&mut inner, |ui| {
        ui.set_max_width(body.width() - 12.0);
        match state.page {
            Page::World => world_page(ui, root),
            Page::Player => player_page(ui, root, state),
            Page::Messages => messages_page(ui, root, state),
            Page::Advanced => advanced_page(ui, root, state),
        }
    });
    crate::season::fall_beside(ui.painter(), Rect::from_min_max(nav.right_top(), full.max), vec![crate::season::scrolled(&cards)]);
    open
}

// ---- World

fn world_page(ui: &mut Ui, root: &mut Compound) {
    if find(root, "MapOptions").is_none() {
        muted(ui, t!("grf_view.this_file_has_no_mapoptions_rule_the"));
        if widgets::button(ui, Some(Icon::Plus), t!("grf_view.add_mapoptions"), 0.0, true).clicked() {
            child_or_new(root, "MapOptions");
        }
        return;
    }
    let player = spawn_of(child(root, "LevelRules").and_then(|l| child(l, "UpdatePlayer")));
    let Some(rule) = child_or_new(root, "MapOptions") else { return };
    card(ui, |ui| {
        if group_switch(ui, rule, t!("grf_view.world_spawn"), &SPAWN) {
            spawn_boxes(ui, rule);
            if let Some(at) = player.clone() {
                if ui.button(t!("grf_view.copy_the_player_start")).clicked() {
                    set_spawn(rule, at);
                }
            }
        }
        muted(ui, t!("grf_view.the_worlds_own_spawn_point_compasses"));
    });
    card(ui, |ui| {
        heading(ui, t!("grf_view.world"));
        text_row(ui, rule, "seed", t!("grf_view.seed"), t!("grf_view.the_number_the_world_was_generated_from"));
        let mut flat = get(rule, "flatworld").is_some_and(|v| v == "true");
        if widgets::toggle(ui, &mut flat, t!("grf_view.flat_world"), true).changed() {
            set(rule, "flatworld", Some(flat.to_string()));
        }
    });
    egui::CollapsingHeader::new(t!("grf_view.pack_settings_only_for_texture_mash_up")).id_salt("grf-pack").show(ui, |ui| {
        card(ui, |ui| {
            text_row(ui, rule, "baseSaveName", t!("grf_view.base_world"), t!("grf_view.the_mcs_world_file_in_the_pack_that_new"));
            text_row(ui, rule, "texturePackId", t!("grf_view.texture_pack_id"), t!("grf_view.the_number_of_the_texture_pack_the_world"));
            text_row(ui, rule, "themeId", t!("grf_view.theme_id"), t!("grf_view.the_minigame_maps_theme_number"));
            text_row(ui, rule, "mapSize", t!("grf_view.map_size"), t!("grf_view.the_minigame_maps_size_number_0_is_small"));
        });
        card(ui, |ui| {
            muted(ui, t!("grf_view.these_are_keys_into_the_packs_language"));
            text_row(ui, rule, "worldName", t!("grf_view.world_name"), "");
            text_row(ui, rule, "displayName", t!("grf_view.display_name"), "");
            text_row(ui, rule, "worldDescription", t!("grf_view.description"), "");
            text_row(ui, rule, "saveName", t!("grf_view.save_name"), "");
            text_row(ui, rule, "worldPreviewImage", t!("grf_view.preview_picture"), t!("grf_view.where_the_menus_picture_of_the_map_is"));
        });
    });
}

// ---- Player Defaults

/// The width of the facing card's column.
const FACING: f32 = 240.0;

/// Where the game puts the empty map it gives a new player (the first slot above the hotbar), and
/// the map's number. An item given in that slot takes its place.
const MAP_SLOT: i64 = 9;
const EMPTY_MAP: i64 = 395;

fn player_page(ui: &mut Ui, root: &mut Compound, state: &mut State) {
    let mut on = child(root, "LevelRules").is_some_and(|l| find(l, "UpdatePlayer").is_some());
    if widgets::toggle_bold(ui, &mut on, t!("grf_view.player_defaults")).changed() {
        if on {
            if let Some(level) = child_or_new(root, "LevelRules") {
                child_or_new(level, "UpdatePlayer");
            }
        } else if let Some(level) = child_or_new(root, "LevelRules") {
            remove_child(level, "UpdatePlayer");
        }
    }
    ui.add_space(6.0);
    if !on {
        muted(ui, t!("grf_view.turn_on_to_set_what_a_player_starts_with"));
        return;
    }
    let world = spawn_of(child(root, "MapOptions"));
    let Some(player) = child_or_new(root, "LevelRules").and_then(|l| child_or_new(l, "UpdatePlayer")) else { return };

    let left = |ui: &mut Ui, player: &mut Compound| {
        card(ui, |ui| {
            if group_switch(ui, player, t!("grf_view.player_start"), &SPAWN) {
                spawn_boxes(ui, player);
                if let Some(at) = world.clone() {
                    if ui.button(t!("grf_view.same_as_world_spawn")).clicked() {
                        set_spawn(player, at);
                    }
                }
            }
        });
        card(ui, |ui| {
            if group_switch(ui, player, t!("grf_view.health_and_food"), &[("health", "20"), ("food", "20")]) {
                // The game reads these the other way round from their names (seen in game): `food`
                // sets the hearts and `health` the drumsticks.
                meter(ui, player, "food", t!("grf_view.health"), "gui/sprites/hud/heart/", ["container", "half", "full"]);
                meter(ui, player, "health", t!("grf_view.food"), "gui/sprites/hud/", ["food_empty", "food_half", "food_full"]);
            }
        });
    };
    let right = |ui: &mut Ui, player: &mut Compound| {
        card(ui, |ui| {
            if group_switch(ui, player, t!("grf_view.facing"), &[("yRot", "0"), ("xRot", "0")]) {
                head(ui, player);
                // Boxes of one size, so the card does not move as the numbers change.
                egui::Grid::new("grf-angles").min_col_width(0.0).show(ui, |ui| {
                    angle_box(ui, player, "yRot", t!("grf_view.turn_angle"), TURN_COLOR, -360.0..=360.0);
                    angle_box(ui, player, "xRot", t!("grf_view.tilt"), TILT_COLOR, -90.0..=90.0);
                });
            }
        });
    };
    if ui.available_width() >= 530.0 {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(270.0);
                left(ui, player);
            });
            ui.vertical(|ui| {
                ui.set_width(FACING);
                right(ui, player);
            });
        });
    } else {
        left(ui, player);
        right(ui, player);
    }
    inventory(ui, player, state);
}

/// Ten hearts or drumsticks: click or drag along them to set the value (0 to 20).
fn meter(ui: &mut Ui, rule: &mut Compound, key: &str, label: &str, folder: &str, pictures: [&str; 3]) {
    let size = 20.0;
    let (r, resp) = ui.allocate_exact_size(vec2(size * 10.0, size), Sense::click_and_drag());
    if let Some(p) = resp.interact_pointer_pos() {
        let v = ((p.x - r.left()) / (size / 2.0)).ceil().clamp(0.0, 20.0);
        if v != number(rule, key, 20.0) as f32 {
            set(rule, key, Some(written(f64::from(v))));
        }
    }
    let v = number(rule, key, 20.0);
    for i in 0..10 {
        let cell = Rect::from_min_size(pos2(r.left() + i as f32 * size, r.top()), Vec2::splat(size)).shrink(1.0);
        let filled = v - f64::from(i) * 2.0;
        // (One still to come counts as drawn.)
        let draw = |name: &str| icons::texture_ready(ui.painter(), cell, &format!("{folder}{name}.png")) != Some(false);
        let empty = draw(pictures[0]);
        if filled >= 2.0 {
            draw(pictures[2]);
        } else if filled >= 1.0 {
            draw(pictures[1]);
        }
        if !empty {
            let color = if filled >= 1.0 { theme::accent() } else { theme::button() };
            ui.painter().circle_filled(cell.center(), size * 0.35, color);
        }
    }
    resp.on_hover_text(format!("{label}: {}", written(v)));
}

/// Where the head and its rings are seen from: a little to the side and above.
const CAMERA: (f32, f32) = (30.0, 20.0);
/// The picture of the head, and how many points of it one block is (see `icons::render_fixed`).
const PICTURE: f32 = 230.0;
const BLOCK: f32 = PICTURE * 0.625 * 1.05;
/// The rings' radii, in blocks, and their colors (an editor's green for turning, red for tipping).
const RINGS: [f32; 2] = [0.55, 0.47];
const TURN_COLOR: Color32 = Color32::from_rgb(0x5C, 0xB8, 0x3C);
const TILT_COLOR: Color32 = Color32::from_rgb(0xE0, 0x52, 0x4A);

/// A ring being dragged: which one, the way along it that was grabbed, and the angle so far.
#[derive(Clone, Copy)]
struct Held {
    ring: usize,
    along: Vec2,
    angle: f32,
}

/// The point at `angle` degrees of a ring (0 turns, 1 tips), from the head's middle, as the
/// camera sees it: right, down, and how near.
fn ring_point(ring: usize, angle: f32, yaw: f32) -> (Vec2, f32) {
    let (sa, ca) = angle.to_radians().sin_cos();
    let (sy, cy) = yaw.to_radians().sin_cos();
    let r = RINGS[ring];
    let (x, y, z) = if ring == 0 { (-sa * r, 0.0, ca * r) } else { (-ca * sy * r, -sa * r, ca * cy * r) };
    let (sv, cv) = CAMERA.0.to_radians().sin_cos();
    let (su, cu) = CAMERA.1.to_radians().sin_cos();
    let (x, z) = (x * cv + z * sv, -x * sv + z * cv);
    let (y, z) = (y * cu - z * su, y * su + z * cu);
    (vec2(x, -y) * BLOCK, z)
}

/// The ring under `at` (measured from the head's middle), with the angle there.
fn ring_at(at: Vec2, yaw: f32) -> Option<(usize, f32)> {
    let mut best: Option<(f32, f32, usize, f32)> = None;
    for ring in 0..2 {
        for step in 0..180 {
            let angle = step as f32 * 2.0;
            let (p, near) = ring_point(ring, angle, yaw);
            let far = (p - at).length();
            // Where two are as close, the one in front.
            if far <= 8.0 && best.is_none_or(|(d, z, ..)| far < d - 2.0 || (far < d + 2.0 && near > z)) {
                best = Some((far, near, ring, angle));
            }
        }
    }
    best.map(|(_, _, ring, angle)| (ring, angle))
}

/// One half of the rings: what is behind the head is drawn before it, faint.
fn paint_rings(painter: &egui::Painter, middle: egui::Pos2, yaw: f32, pitch: f32, front: bool, lit: Option<usize>) {
    for (ring, color) in [TURN_COLOR, TILT_COLOR].into_iter().enumerate() {
        let width = if lit == Some(ring) { 4.0 } else { 2.0 };
        let color = if front { color } else { color.gamma_multiply(0.35) };
        for step in 0..72 {
            let (a, near_a) = ring_point(ring, step as f32 * 5.0, yaw);
            let (b, near_b) = ring_point(ring, (step + 1) as f32 * 5.0, yaw);
            if (near_a + near_b >= 0.0) == front {
                painter.line_segment([middle + a, middle + b], egui::Stroke::new(width, color));
            }
        }
        // The knob: where the player looks.
        let (at, near) = ring_point(ring, if ring == 0 { yaw } else { pitch }, yaw);
        if (near >= 0.0) == front {
            painter.circle_filled(middle + at, width + 2.5, color);
        }
    }
}

/// Which way the player faces, as a head to turn (0 is south, as in the game): drag a ring to
/// turn or tilt alone, or the head for both.
fn head(ui: &mut Ui, rule: &mut Compound) {
    let (r, resp) = ui.allocate_exact_size(vec2(FACING - 24.0, 180.0), Sense::click_and_drag());
    let middle = r.center() - vec2(0.0, 8.0);
    let (mut yaw, mut pitch) = (number(rule, "yRot", 0.0), number(rule, "xRot", 0.0));
    let wrap = |v: f64| (v + 180.0).rem_euclid(360.0) - 180.0;
    let id = ui.id().with("grf-ring");
    let mut held: Option<Held> = ui.data(|d| d.get_temp(id));
    if resp.drag_started() {
        let pressed = ui.input(|i| i.pointer.press_origin());
        held = pressed.and_then(|p| ring_at(p - middle, yaw as f32)).map(|(ring, angle)| {
            let along = ring_point(ring, angle + 1.0, yaw as f32).0 - ring_point(ring, angle - 1.0, yaw as f32).0;
            Held { ring, along: along.normalized(), angle: if ring == 0 { yaw as f32 } else { pitch as f32 } }
        });
    }
    if resp.dragged() {
        let d = resp.drag_delta();
        if d != Vec2::ZERO {
            match &mut held {
                Some(h) => {
                    h.angle += (d.dot(h.along) / (RINGS[h.ring] * BLOCK)).to_degrees();
                    if h.ring == 0 {
                        yaw = wrap(f64::from(h.angle));
                        set(rule, "yRot", Some(written(yaw.round())));
                    } else {
                        h.angle = h.angle.clamp(-90.0, 90.0);
                        pitch = f64::from(h.angle);
                        set(rule, "xRot", Some(written(pitch.round())));
                    }
                }
                None => {
                    yaw = wrap(yaw - f64::from(d.x) * 1.5);
                    pitch = (pitch + f64::from(d.y)).clamp(-90.0, 90.0);
                    set(rule, "yRot", Some(written(yaw.round())));
                    set(rule, "xRot", Some(written(pitch.round())));
                }
            }
        }
    }
    if resp.drag_stopped() {
        held = None;
    }
    ui.data_mut(|d| match held {
        Some(h) => d.insert_temp(id, h),
        None => d.remove::<Held>(id),
    });
    let lit = held.map(|h| h.ring).or_else(|| resp.hover_pos().and_then(|p| ring_at(p - middle, yaw as f32)).map(|(ring, _)| ring));
    ui.painter().rect_filled(r, theme::radius(4), theme::deep());
    let painter = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
    paint_rings(&painter, middle, yaw as f32, pitch as f32, false, lit);
    paint_head(ui, r, middle, yaw as f32, pitch as f32);
    paint_rings(&painter, middle, yaw as f32, pitch as f32, true, lit);
    let side = [t!("grf_view.south"), t!("grf_view.south_west"), t!("grf_view.west"), t!("grf_view.north_west"), t!("grf_view.north"), t!("grf_view.north_east"), t!("grf_view.east"), t!("grf_view.south_east")];
    let facing = side[((yaw.rem_euclid(360.0) / 45.0).round() as usize) % 8];
    ui.painter().text(r.center_bottom() - vec2(0.0, 4.0), Align2::CENTER_BOTTOM, t!("grf_view.facing_2", facing = facing), theme::regular(12.0), theme::text_muted());
    let cursor = if held.is_some() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab };
    resp.on_hover_cursor(cursor).on_hover_text(t!("grf_view.drag_to_turn_and_tilt_the_head"));
}

/// The game's own player head item, turned `yaw` and tipped `pitch` degrees.
fn paint_head(ui: &Ui, r: Rect, middle: egui::Pos2, yaw: f32, pitch: f32) {
    let id = egui::Id::new("grf-head");
    let key = (yaw.round() as i32, pitch.round() as i32);
    let kept: Option<((i32, i32), egui::TextureHandle)> = ui.data(|d| d.get_temp(id));
    let texture = match kept {
        Some((k, t)) if k == key => t,
        _ => {
            let Some(mut quads) = crate::entities::block_entity("player_head", "rotation=8", None) else { return };
            let (sy, cy) = yaw.to_radians().sin_cos();
            let (sp, cp) = pitch.to_radians().sin_cos();
            for q in &mut quads {
                for p in &mut q.pos {
                    let (x, y, z) = (p[0] - 0.5, p[1] - 0.25, p[2] - 0.5);
                    let (y, z) = (y * cp - z * sp, y * sp + z * cp);
                    let (x, z) = (x * cy - z * sy, x * sy + z * cy);
                    *p = [x + 0.5, y + 0.5, z + 0.5];
                }
            }
            let Some(picture) = icons::render_fixed_from(&quads, PICTURE as usize, CAMERA) else { return };
            let t = ui.ctx().load_texture("grf-head", picture, egui::TextureOptions::LINEAR);
            ui.data_mut(|d| d.insert_temp(id, (key, t.clone())));
            t
        }
    };
    let area = Rect::from_center_size(middle, Vec2::splat(PICTURE));
    ui.painter().with_clip_rect(r.intersect(ui.clip_rect())).image(texture.id(), area, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
}

/// The player's items as the inventory screen keeps them. Armor is slots 36 to 39 (boots first)
/// in the rules, 100 to 103 on the screen; `GrfRule` remembers which rule a stack came from.
fn stacks(player: &Compound) -> Tag {
    let mut out = List::new(TagType::Compound);
    for (i, rule) in children(player).into_iter().flat_map(List::iter).enumerate() {
        let Some(rule) = rule.as_compound().filter(|r| name_of(r) == "AddItem") else { continue };
        let Some(slot) = get(rule, "slot").and_then(|s| s.parse::<i64>().ok()) else { continue };
        let slot = if (36..=39).contains(&slot) { slot + 64 } else { slot };
        let mut c = Compound::default();
        c.insert("id".into(), Tag::Short(number(rule, "itemId", 0.0) as i16));
        c.insert("Damage".into(), Tag::Short(number(rule, "auxValue", 0.0) as i16));
        c.insert("Count".into(), Tag::Byte(number(rule, "quantity", 1.0).clamp(1.0, 127.0) as i8));
        c.insert("Slot".into(), Tag::Byte(slot as i8));
        c.insert("GrfRule".into(), Tag::Int(i as i32));
        let mut enchantments = List::new(TagType::Compound);
        for e in children(rule).into_iter().flat_map(List::iter).filter_map(Tag::as_compound).filter(|e| name_of(e) == "AddEnchantment") {
            let mut c = Compound::default();
            c.insert("id".into(), Tag::Short(number(e, "enchantmentId", 0.0) as i16));
            c.insert("lvl".into(), Tag::Short(number(e, "enchantmentLevel", 1.0) as i16));
            let _ = enchantments.push(Tag::Compound(c));
        }
        if !enchantments.is_empty() {
            c.insert("tag".into(), Tag::Compound([("ench".to_string(), Tag::List(enchantments))].into_iter().collect()));
        }
        let _ = out.push(Tag::Compound(c));
    }
    // The game's own map, shown so that it is known about; it is not a rule.
    if !out.iter().filter_map(Tag::as_compound).any(|c| c.get("Slot").and_then(Tag::as_i64) == Some(MAP_SLOT)) {
        let mut c = Compound::default();
        c.insert("id".into(), Tag::Short(EMPTY_MAP as i16));
        c.insert("Damage".into(), Tag::Short(0));
        c.insert("Count".into(), Tag::Byte(1));
        c.insert("Slot".into(), Tag::Byte(MAP_SLOT as i8));
        c.insert("GrfDefault".into(), Tag::Byte(1));
        let _ = out.push(Tag::Compound(c));
    }
    Tag::List(out)
}

/// Whether a stack is still the game's own map, as [`stacks`] added it (moved or not).
fn is_default_map(stack: &Compound) -> bool {
    let is = |k: &str, v: i64| stack.get(k).and_then(Tag::as_i64) == Some(v);
    stack.contains_key("GrfDefault") && is("id", EMPTY_MAP) && is("Count", 1) && is("Damage", 0) && !stack.contains_key("tag")
}

/// The slot the screen shows the game's own map in, if it does.
fn default_map_slot(stacks: &Tag) -> Option<i64> {
    let Tag::List(stacks) = stacks else { return None };
    stacks.iter().filter_map(Tag::as_compound).find(|c| is_default_map(c)).and_then(|c| c.get("Slot").and_then(Tag::as_i64))
}

/// Writes the screen's stacks back as `AddItem` rules.
fn put_stacks(player: &mut Compound, stacks: &Tag) {
    let old: Vec<Tag> = children(player).map(|l| l.iter().cloned().collect()).unwrap_or_default();
    let slotted = |r: &Tag| r.as_compound().is_some_and(|r| name_of(r) == "AddItem" && get(r, "slot").is_some());
    let mut rules: Vec<Tag> = old.iter().filter(|r| !slotted(r)).cloned().collect();
    let Tag::List(stacks) = stacks else { return };
    for stack in stacks.iter().filter_map(Tag::as_compound).filter(|s| !is_default_map(s)) {
        let id = match stack.get("id") {
            Some(Tag::String(s)) => mctk_mapping::legacy::legacy().numeric_item(s).map(|(n, _)| i64::from(n)),
            other => other.and_then(Tag::as_i64),
        };
        let Some(id) = id else { continue };
        let number_of = |k: &str| stack.get(k).and_then(Tag::as_i64);
        let slot = number_of("Slot").unwrap_or(0);
        let slot = if (100..=103).contains(&slot) { slot - 64 } else { slot };
        // The rule it came from keeps whatever else it had.
        let mut rule = number_of("GrfRule")
            .and_then(|i| old.get(i as usize))
            .filter(|r| slotted(r))
            .and_then(Tag::as_compound)
            .cloned()
            .unwrap_or_else(|| match new_rule("AddItem", &[]) {
                Tag::Compound(c) => c,
                _ => Compound::default(),
            });
        set(&mut rule, "itemId", Some(id.to_string()));
        set(&mut rule, "quantity", Some(number_of("Count").or_else(|| number_of("count")).unwrap_or(1).to_string()));
        set(&mut rule, "auxValue", number_of("Damage").filter(|&d| d != 0).map(|d| d.to_string()));
        set(&mut rule, "slot", Some(slot.to_string()));
        let mut inside: Vec<Tag> = children(&rule).map(|l| l.iter().filter(|e| e.as_compound().is_none_or(|e| name_of(e) != "AddEnchantment")).cloned().collect()).unwrap_or_default();
        for (name, level) in crate::enchant::read(stack) {
            if let Some(n) = crate::enchant::to_number(&name, false) {
                inside.push(new_rule("AddEnchantment", &[("enchantmentId", &n.to_string()), ("enchantmentLevel", &level.to_string())]));
            }
        }
        let mut list = List::new(TagType::Compound);
        for r in inside {
            let _ = list.push(r);
        }
        rule.insert("Rules".into(), Tag::List(list));
        rules.push(Tag::Compound(rule));
    }
    let mut list = List::new(TagType::Compound);
    for r in rules {
        let _ = list.push(r);
    }
    player.insert("Rules".into(), Tag::List(list));
}

/// The items the player is given, on the same screen a player's own inventory is edited on.
fn inventory(ui: &mut Ui, player: &mut Compound, state: &mut State) {
    let now = stacks(player);
    if state.inventory.as_ref().is_none_or(|(from, _)| *from != now) {
        // New, or changed from elsewhere (Undo): the screen starts from it again.
        let root = NamedTag { name: String::new(), tag: Tag::Compound([("Inventory".to_string(), now.clone())].into_iter().collect()) };
        let mut tree = NbtTree::new(root);
        tree.open_items_only();
        state.inventory = Some((now.clone(), Box::new(tree)));
    }
    let Some((from, tree)) = state.inventory.as_mut() else { return };
    heading(ui, t!("common.inventory"));
    let width = ui.available_width().min(520.0);
    let height = crate::inventory::height_for(crate::inventory::Kind::Player, width);
    let (area, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt("grf-inventory").max_rect(area));
    child.set_clip_rect(area.intersect(ui.clip_rect()));
    tree.inventory_screen(&mut child);
    // (What it marks deleted goes at once.)
    tree.purge_deleted();
    if !tree.status.is_empty() {
        state.note = std::mem::take(&mut tree.status);
    }
    if let Some(after) = tree.root.tag.get("Inventory") {
        if *after != now {
            put_stacks(player, after);
            *from = stacks(player);
            // The map was moved, removed or has made way for an item: the screen starts again.
            if default_map_slot(after) != default_map_slot(from) {
                state.inventory = None;
                ui.ctx().request_repaint();
            }
        }
    }
    if !state.note.is_empty() {
        muted(ui, state.note.clone());
    }
    muted(ui, t!("grf_view.the_game_gives_an_empty_map"));
    let loose = children(player).map_or(0, |l| l.iter().filter_map(Tag::as_compound).filter(|r| name_of(r) == "AddItem" && get(r, "slot").is_none()).count());
    if loose > 0 {
        muted(ui, t!("grf_view.more_given_without_a_slot_see_advanced", loose = loose));
    }
}

// ---- Messages

/// The setting a rule's message is under, and what it holds. (The game's files write both settings,
/// empty, on many rules that say nothing.)
fn said(rule: &Compound) -> Option<(&'static str, String)> {
    ["descriptionName", "promptName"].into_iter().find_map(|k| get(rule, k).filter(|v| !v.is_empty()).map(|v| (k, v)))
}

/// A rule's name as the message list calls it.
fn kind_of(label: &str) -> &str {
    match label.split(':').next().unwrap_or("") {
        "CompleteAll" => t!("grf_view.goal"),
        "CollectItem" => t!("grf_view.collect"),
        "Killbox" => t!("common.kill_zone"),
        "UpdatePlayer" => t!("grf_view.player_start"),
        "NamedArea" => t!("common.area"),
        other => other,
    }
}

/// The pictures the game's own messages show by name, with the item each one looks like.
/// (`StructuresIcon` and `ToolsIcon` have no item of their own: stand-ins.)
fn pictures() -> [(&'static str, &'static str, &'static str); 23] {
    [
    ("CraftingTableIcon", t!("grf_view.crafting_table"), "crafting_table"),
    ("FurnaceIcon", t!("common.furnace"), "furnace"),
    ("SticksIcon", t!("grf_view.sticks"), "stick"),
    ("PlanksIcon", t!("grf_view.planks"), "oak_planks"),
    ("StoneIcon", t!("grf_view.stone"), "stone"),
    ("WoodenShovelIcon", t!("grf_view.wooden_shovel"), "wooden_shovel"),
    ("WoodenHatchetIcon", t!("grf_view.wooden_axe"), "wooden_axe"),
    ("WoodenPickaxeIcon", t!("grf_view.wooden_pickaxe"), "wooden_pickaxe"),
    ("WoodenDoorIcon", t!("grf_view.wooden_door"), "oak_door"),
    ("TorchIcon", t!("grf_view.torch"), "torch"),
    ("BoatIcon", t!("grf_view.boat"), "oak_boat"),
    ("MinecartIcon", t!("grf_view.minecart"), "minecart"),
    ("RailIcon", t!("grf_view.rail"), "rail"),
    ("PoweredRailIcon", t!("grf_view.powered_rail"), "powered_rail"),
    ("FishingRodIcon", t!("grf_view.fishing_rod"), "fishing_rod"),
    ("FishIcon", t!("grf_view.fish"), "cod"),
    ("PistonIcon", t!("grf_view.piston"), "piston"),
    ("SlimeBlockIcon", t!("grf_view.slime_block"), "slime_block"),
    ("BlazePowderIcon", t!("grf_view.blaze_powder"), "blaze_powder"),
    ("BannerIcon", t!("grf_view.banner"), "white_banner"),
    ("ElytraIcon", t!("grf_view.elytra"), "elytra"),
    ("StructuresIcon", t!("grf_view.structures"), "bricks"),
    ("ToolsIcon", t!("common.tools"), "iron_pickaxe"),
]
}

/// The symbols the game draws among a message's words: code, the character standing for it in
/// the preview, its name, its picture.
fn symbols() -> [(&'static str, char, &'static str, &'static str); 3] {
    [
    ("ICON_SHANK_01", '\u{E000}', t!("common.hunger"), "gui/sprites/hud/food_full.png"),
    ("ICON_SHANK_03", '\u{E001}', t!("grf_view.hunger_second_kind"), "gui/sprites/hud/food_full.png"),
    ("ICON_ARMOR_01", '\u{E002}', t!("grf_view.armor"), "gui/sprites/hud/armor_full.png"),
]
}

/// Text colors (`{*C0*}` to `{*CF*}` are the game's sixteen), headings, and their ends. The
/// heading colors are only near what the game shows.
fn colors() -> [(&'static str, &'static str, u32); 23] {
    [
    ("C0", t!("grf_view.black"), 0x000000), ("C1", t!("grf_view.dark_blue"), 0x0000AA), ("C2", t!("grf_view.dark_green"), 0x00AA00), ("C3", t!("grf_view.dark_aqua"), 0x00AAAA),
    ("C4", t!("grf_view.dark_red"), 0xAA0000), ("C5", t!("grf_view.dark_purple"), 0xAA00AA), ("C6", t!("grf_view.orange"), 0xFFAA00), ("C7", t!("grf_view.gray"), 0xAAAAAA),
    ("C8", t!("grf_view.dark_gray"), 0x555555), ("C9", t!("grf_view.blue"), 0x5555FF), ("CA", t!("grf_view.green"), 0x55FF55), ("CB", t!("grf_view.light_blue"), 0x55FFFF),
    ("CC", t!("grf_view.red"), 0xFF5555), ("CD", t!("grf_view.pink"), 0xFF55FF), ("CE", t!("grf_view.yellow"), 0xFFFF55), ("CF", t!("grf_view.white"), 0xFFFFFF),
    ("T1", t!("grf_view.heading_1"), 0xFFFF55), ("T2", t!("grf_view.heading_2"), 0xFFAA00), ("T3", t!("grf_view.heading_3"), 0x55FFFF), ("COLOR_0", t!("grf_view.color_0"), 0xFFFFFF),
    ("COLOR_1", t!("grf_view.color_1"), 0xFFFFFF), ("ETW", t!("grf_view.back_to_white"), 0xFFFFFF), ("EF", t!("grf_view.end_of_color"), 0xFFFFFF),
]
}

/// Controller buttons, by the button or by what it does.
const BUTTONS: [&str; 40] = [
    "CONTROLLER_VK_A", "CONTROLLER_VK_B", "CONTROLLER_VK_X", "CONTROLLER_VK_Y", "CONTROLLER_VK_LB", "CONTROLLER_VK_RB", "CONTROLLER_VK_LT", "CONTROLLER_VK_RT",
    "CONTROLLER_VK_LS", "CONTROLLER_VK_RS", "CONTROLLER_VK_BACK", "CONTROLLER_VK_START", "BACK_BUTTON", "CONTROLLER_MENU_NAVIGATE",
    "CONTROLLER_ACTION_MOVE", "CONTROLLER_ACTION_LOOK", "CONTROLLER_ACTION_LOOK_BEHIND", "CONTROLLER_ACTION_JUMP", "CONTROLLER_ACTION_SNEAK", "CONTROLLER_ACTION_USE",
    "CONTROLLER_ACTION_ACTION", "CONTROLLER_ACTION_DISMOUNT", "CONTROLLER_ACTION_DROP", "CONTROLLER_ACTION_INVENTORY", "CONTROLLER_ACTION_CRAFTING", "CONTROLLER_ACTION_CAMERA",
    "CONTROLLER_ACTION_PICKBLOCK", "CONTROLLER_ACTION_LEFT_SCROLL", "CONTROLLER_ACTION_RIGHT_SCROLL", "CONTROLLER_ACTION_DPAD_UP", "CONTROLLER_ACTION_DPAD_DOWN", "CONTROLLER_ACTION_DPAD_LEFT",
    "CONTROLLER_ACTION_DPAD_RIGHT", "CONTROLLER_ACTION_MENU_PAGEDOWN", "CONTROLLER_ACTION_READY", "CONTROLLER_ACTION_VOTESELECT", "CONTROLLER_ACTION_RESTART_RACE", "CONTROLLER_ACTION_RESTART_SECTION",
    "CONTROLLER_ACTION_SPECTATE_NEXT", "CONTROLLER_ACTION_SPECTATE_PREV",
];

/// Things the game writes in for itself.
const VALUES: [&str; 38] = [
    "progress", "goal", "PLAYER", "PLAYER2", "ITEM", "QUANTITY", "COUNT", "MAX_COUNT", "NUMBER", "COST", "LEVEL", "DAMAGE", "SOURCE",
    "CREATURE", "OBJECT", "BLOCKS", "JUMPS", "MINUTES", "SECONDS", "ROUNDS", "TEAM", "TARGETS", "DESTINATION", "DIFFICULTY", "MODE", "SIZE",
    "DELTA", "EVENT", "MEDAL", "VILLAGER_TYPE", "CUSTOM_FISH", "PLATFORM_NAME", "KICK_PLAYER_DESCRIPTION", "DISABLES_ACHIEVEMENTS",
    "NOISE", "EXIT_PICTURE", "CONTROLLER_ACTION_SPECTATE_CANCEL", "CONTROLLER_ACTION_SPECTATE_NOISE",
];

/// A code's name in words.
fn code_name(code: &str) -> String {
    let ps3 = [("A", t!("grf_view.cross")), ("B", t!("grf_view.circle_button")), ("X", t!("grf_view.square")), ("Y", t!("grf_view.triangle")), ("LB", "L1"), ("RB", "R1"), ("LT", "L2"), ("RT", "R2"), ("LS", "L3"), ("RS", "R3"), ("BACK", "SELECT"), ("START", t!("grf_view.start"))];
    if let Some(button) = code.strip_prefix("CONTROLLER_VK_") {
        return ps3.iter().find(|p| p.0 == button).map_or(button, |p| p.1).to_string();
    }
    let bare = code.strip_prefix("CONTROLLER_ACTION_").or_else(|| code.strip_prefix("CONTROLLER_")).unwrap_or(code);
    let mut words = bare.trim_end_matches("Icon").replace('_', " ").to_lowercase();
    if let Some(first) = words.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    words
}

/// The item a `{*ICON*}id:data{*/ICON*}` picture shows.
fn numbered_item(inside: &str) -> Option<&'static str> {
    let (id, data) = inside.split_once(':').unwrap_or((inside, "0"));
    mctk_mapping::legacy::legacy().item(id.trim().parse().ok()?, data.trim().parse().ok()?)
}

/// A message's words as the preview draws them (symbols and color changes as private
/// characters) and the picture that goes under them.
fn shown(text: &str) -> (String, Option<&'static str>) {
    let (mut out, mut picture, mut rest) = (String::new(), None, text);
    while let Some(at) = rest.find("{*") {
        let Some(length) = rest[at + 2..].find("*}") else { break };
        out.push_str(&rest[..at]);
        let code = &rest[at + 2..at + 2 + length];
        let whole = &rest[at..at + length + 4];
        rest = &rest[at + length + 4..];
        if code == "ICON" {
            if let Some(end) = rest.find("{*/ICON*}") {
                picture = picture.or_else(|| numbered_item(&rest[..end]));
                rest = &rest[end + "{*/ICON*}".len()..];
            }
        } else if let Some((_, _, item)) = pictures().iter().find(|p| p.0 == code) {
            picture = picture.or(Some(*item));
        } else if let Some(symbol) = symbols().iter().find(|s| s.0 == code) {
            out.push(symbol.1);
        } else if let Some(i) = colors().iter().position(|c| c.0 == code) {
            out.push(char::from_u32(0xE100 + i as u32).unwrap_or(' '));
        } else if code == "B" {
            out.push('\n');
        } else if let Some(i) = BUTTONS.iter().position(|b| *b == code) {
            match crate::grf_icons::button(code) {
                Some(_) => out.push(char::from_u32(0xE200 + i as u32).unwrap_or(' ')),
                None => out.push_str(&format!("({})", code_name(code))),
            }
        } else if VALUES.contains(&code) {
            match code {
                "progress" => out.push('1'),
                "goal" => out.push('5'),
                "PLAYER" => out.push_str("Steve"),
                "NOISE" => out.push_str("#&%"),
                _ => out.push_str(&format!("[{}]", code_name(code))),
            }
        } else {
            out.push_str(whole);
        }
    }
    out.push_str(rest);
    (out, picture)
}

/// The words alone, for the message list.
fn plain(text: &str) -> String {
    shown(text).0.chars().filter(|c| !('\u{E000}'..'\u{E300}').contains(c)).map(|c| if c == '\n' { ' ' } else { c }).collect()
}

/// The codes for a picture under the message: a named one, or an item by its number.
fn without_pictures(text: &str) -> String {
    let mut out = pictures().iter().fold(text.to_string(), |t, p| t.replace(&format!("{{*{}*}}", p.0), ""));
    while let Some(start) = out.find("{*ICON*}") {
        let Some(end) = out[start..].find("{*/ICON*}") else { break };
        out.replace_range(start..start + end + "{*/ICON*}".len(), "");
    }
    out
}

/// What an insert menu asked for.
enum Insert {
    /// A code, put where the cursor is.
    Code(String),
    /// The picture under the message (there is only ever one); `None` takes it away.
    Picture(Option<String>),
}

/// The menus that put a code into the message.
fn insert_menus(ui: &mut Ui) -> Option<Insert> {
    let mut picked = None;
    muted(ui, t!("grf_view.add_to_the_text"));
    ui.horizontal_wrapped(|ui| {
        let tag = |code: &str| format!("{{*{code}*}}");
        let groups: [(&str, Vec<(String, String)>); 4] = [
            (t!("common.color"), colors().iter().map(|c| (c.1.to_string(), tag(c.0))).collect()),
            (t!("grf_view.symbol"), symbols().iter().map(|s| (s.2.to_string(), tag(s.0))).collect()),
            (t!("grf_view.button"), BUTTONS.iter().map(|b| (code_name(b), tag(b))).collect()),
            (t!("grf_view.game_value"), VALUES.iter().map(|v| (code_name(v), tag(v))).collect()),
        ];
        for (group, entries) in &groups {
            let open = widgets::button(ui, None, group, 0.0, true);
            ctx_menu::dropdown(ui, &open, |ui, _| {
                egui::ScrollArea::vertical().id_salt(("grf-codes", *group)).max_height(260.0).show(ui, |ui| {
                    ui.set_min_width(180.0);
                    for (label, code) in entries {
                        if ui.selectable_label(false, label).on_hover_text(code).clicked() {
                            picked = Some(Insert::Code(code.clone()));
                            ui.memory_mut(|m| m.close_popup());
                        }
                    }
                });
            });
        }
        let open = widgets::button(ui, None, t!("grf_view.picture"), 0.0, true);
        ctx_menu::dropdown(ui, &open, |ui, _| {
            ui.set_width(250.0);
            muted(ui, t!("grf_view.the_games_own"));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
                for (name, label, id) in pictures() {
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                    if resp.hovered() {
                        ui.painter().rect_filled(r, theme::radius(4), theme::button_hover());
                    }
                    icons::item_icon(ui.painter(), r.shrink(3.0), id, Color32::WHITE);
                    if resp.on_hover_text(label).clicked() {
                        picked = Some(Insert::Picture(Some(tag(name))));
                        ui.memory_mut(|m| m.close_popup());
                    }
                }
            });
            if ui.button(t!("grf_view.no_picture")).clicked() {
                picked = Some(Insert::Picture(None));
                ui.memory_mut(|m| m.close_popup());
            }
            muted(ui, t!("grf_view.or_any_item"));
            if let Some((id, data)) = crate::item_picker::show(ui, "", crate::mob_edit::StackForm::Numeric).and_then(|m| mctk_mapping::legacy::legacy().numeric_item(&m)) {
                let data = if data == 0 { String::new() } else { format!(":{data}") };
                picked = Some(Insert::Picture(Some(format!("{{*ICON*}}{id}{data}{{*/ICON*}}"))));
                ui.memory_mut(|m| m.close_popup());
            }
        });
    });
    picked
}

/// Puts edited words into the language file. While every language still says the same, they all
/// change; once they differ, only the one being shown does.
fn say(loc: &mut Loc, language: usize, key: &str, text: &str) {
    let all: Vec<String> = (0..loc.languages.len()).map(|i| loc.text(i, key).unwrap_or("").to_string()).collect();
    loc.set(language, key, text);
    if all.windows(2).all(|w| w[0] == w[1]) {
        for i in 0..all.len() {
            loc.set(i, key, text);
        }
    }
}

/// Every rule that shows the player words: its path, its name and the two keys.
fn messages(c: &Compound, path: &mut Vec<usize>, out: &mut Vec<(Vec<usize>, String)>) {
    for (i, rule) in children(c).into_iter().flat_map(List::iter).enumerate() {
        let Some(rule) = rule.as_compound() else { continue };
        path.push(i);
        if rule.contains_key("Parameters") && (get(rule, "descriptionName").is_some() || get(rule, "promptName").is_some()) {
            let key = said(rule).map(|(_, k)| k).unwrap_or_default();
            out.push((path.clone(), format!("{}: {key}", name_of(rule))));
        }
        messages(rule, path, out);
        path.pop();
    }
}

/// The pack's words: its `languages.loc`, on its own or inside the pack file.
pub struct Words {
    path: PathBuf,
    pack: Option<Vec<u8>>,
    loc: Loc,
    changed: bool,
    /// Kept inside the game rules file itself (a saved world's): these are its bytes.
    embedded: Option<Vec<i8>>,
}

fn load_words(path: &Path) -> Result<Words, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let is_pack = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pck"));
    let (data, pack) = if is_pack {
        let (_, range) = mctk_console::pck_find(&bytes, "languages.loc").map_err(|e| e.to_string())?;
        (bytes[range].to_vec(), Some(bytes))
    } else {
        (bytes, None)
    };
    let loc = Loc::parse(&data).map_err(|e| e.to_string())?;
    Ok(Words { path: path.to_path_buf(), pack, loc, changed: false, embedded: None })
}

/// The words beside a `.grf`: a pack keeps its rules in `Data` and its words a folder up.
fn words_beside(file: &Path) -> Option<Words> {
    let data = file.parent()?;
    let up = data.parent()?;
    [data.join("languages.loc"), up.join("TexturePack.pck"), up.join("languages.loc")].iter().find_map(|p| load_words(p).ok())
}

/// The bytes of the pack's words beside a `.grf`, to take into a world with it.
pub(crate) fn words_bytes_beside(file: &Path) -> Option<Vec<u8>> {
    words_beside(file).map(|w| w.loc.encode())
}

fn save_words(words: &mut Words) -> Result<(), String> {
    let data = words.loc.encode();
    let out = match &words.pack {
        Some(pack) => mctk_console::pck_replace(pack, "languages.loc", &data).map_err(|e| e.to_string())?,
        None => data,
    };
    mctk_console::back_up_file(&words.path).map_err(|e| e.to_string())?;
    std::fs::write(&words.path, &out).map_err(|e| e.to_string())?;
    if words.pack.is_some() {
        words.pack = Some(out);
    }
    words.changed = false;
    Ok(())
}

fn english(loc: &Loc) -> usize {
    loc.languages.iter().position(|l| l.name == "en-EN").unwrap_or(0)
}

/// A name no message has yet, to file new words under.
fn free_key(root: &Compound, words: Option<&Words>) -> String {
    let mut used = Vec::new();
    messages(root, &mut Vec::new(), &mut used);
    (1..10_000)
        .map(|i| format!("IDS_MCTK_MESSAGE_{i}"))
        .find(|k| !used.iter().any(|(_, label)| label.ends_with(k.as_str())) && words.is_none_or(|w| !w.loc.keys.contains(k)))
        .unwrap_or_default()
}

/// A new message: the kinds of rule the game's own files put words on.
fn add_message(root: &mut Compound, state: &mut State, kind: &str) {
    let key = free_key(root, state.words.as_ref());
    let key = if state.words.is_some() { key } else { "New message".to_string() };
    let rule = match kind {
        "Killbox" => new_rule("Killbox", &[("name", "Killbox"), ("x0", "-10"), ("x1", "10"), ("y0", "0"), ("y1", "10"), ("z0", "-10"), ("z1", "10"), ("descriptionName", &key)]),
        _ => new_rule("CompleteAll", &[("goalType", "1"), ("descriptionName", &key)]),
    };
    if child_or_new(root, "LevelRules").is_none() {
        return;
    }
    let Some(level) = find(root, "LevelRules") else { return };
    let Some(list) = at_mut(root, &[level]).and_then(children_mut) else { return };
    if list.push(rule).is_ok() {
        state.message = vec![level, list.len() - 1];
        if let Some(words) = state.words.as_mut() {
            words.loc.set(0, &key, "New message");
            words.changed = true;
        }
    }
}

/// The game's font picture, kept sharp.
fn font_texture(ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
    let id = egui::Id::new(("grf-font", path));
    if let Some(kept) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(kept);
    }
    let img = image::open(path).ok()?.to_rgba8();
    let color = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
    let texture = ctx.load_texture("grf-font", color, egui::TextureOptions::NEAREST);
    ctx.data_mut(|d| d.insert_temp(id, texture.clone()));
    Some(texture)
}

/// How wide each letter of the game's font is, read from its picture once.
fn font_widths(path: &Path) -> Option<[u8; 256]> {
    static KEPT: std::sync::Mutex<Option<(PathBuf, [u8; 256])>> = std::sync::Mutex::new(None);
    let mut kept = KEPT.lock().ok()?;
    if let Some((p, w)) = kept.as_ref() {
        if p == path {
            return Some(*w);
        }
    }
    let img = image::open(path).ok()?.to_rgba8();
    let cell = img.width() / 16;
    let mut widths = [0u8; 256];
    for (c, width) in widths.iter_mut().enumerate() {
        let (cx, cy) = (c as u32 % 16 * cell, c as u32 / 16 * cell);
        let last = (0..cell).rev().find(|&x| (0..cell).any(|y| cy + y < img.height() && img.get_pixel(cx + x, cy + y).0[3] > 20));
        *width = last.map_or(cell / 2, |x| x + 2) as u8;
    }
    widths[usize::from(b' ')] = (cell / 2) as u8;
    *kept = Some((path.to_path_buf(), widths));
    Some(widths)
}

/// The message as the game shows it: the dark box, the words in the game's font, the item under.
fn popup(ui: &mut Ui, text: &str, item: Option<&str>) {
    let width = ui.available_width().min(340.0);
    let font = icons::pack_texture("font/ascii.png").and_then(|f| Some((font_texture(ui.ctx(), &f)?, font_widths(&f)?)));
    // Each of the font's pixels is a whole number of the screen's.
    let pixels = ui.ctx().pixels_per_point();
    let scale = (2.0 * pixels).round().max(1.0) / pixels;
    let line_height = 10.0 * scale;
    let widths = font.as_ref().map_or([6u8; 256], |(_, w)| *w);
    let (symbols, colors) = (symbols(), colors());
    let code = |c: char| if (c as u32) < 128 { c as usize } else { usize::from(b'?') };
    let symbol = |c: char| symbols.iter().find(|s| s.1 == c);
    let color = |c: char| (c as u32).checked_sub(0xE100).and_then(|i| colors.get(i as usize)).map(|c| Color32::from_rgb((c.2 >> 16) as u8, (c.2 >> 8) as u8, c.2 as u8));
    let button = |c: char| (c as u32).checked_sub(0xE200).and_then(|i| BUTTONS.get(i as usize));
    let wide = |c: char| if button(c).is_some() { 11.0 * scale } else if color(c).is_some() { 0.0 } else if symbol(c).is_some() { 10.0 * scale } else { f32::from(widths[code(c)]) * scale };
    let length = |s: &str| s.chars().map(wide).sum::<f32>();
    let room = width - 24.0;
    let mut lines: Vec<String> = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let joined = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if length(&joined) <= room {
                line = joined;
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            // A word too long for a line is broken.
            for c in word.chars() {
                if length(&line) + wide(c) > room {
                    lines.push(std::mem::take(&mut line));
                }
                line.push(c);
            }
        }
        lines.push(line);
    }
    let height = 24.0 + lines.len() as f32 * line_height + if item.is_some() { 52.0 } else { 0.0 };
    let (r, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 6.0, Color32::from_rgb(0x10, 0x10, 0x10));
    p.rect_filled(r.shrink(2.0), 5.0, Color32::from_rgb(0x8B, 0x8B, 0x8B));
    p.rect_filled(r.shrink(4.0), 4.0, Color32::from_rgb(0x2B, 0x2B, 0x2B));
    // A color holds until the next code, over line ends too.
    let mut ink = Color32::WHITE;
    for (row, line) in lines.iter().enumerate() {
        let snap = |v: f32| (v * pixels).round() / pixels;
        let top = snap(r.top() + 12.0 + row as f32 * line_height);
        let Some((texture, _)) = &font else {
            p.text(pos2(r.left() + 12.0, top), Align2::LEFT_TOP, line, egui::FontId::monospace(14.0), Color32::WHITE);
            continue;
        };
        let mut x = snap(r.left() + 12.0);
        for c in line.chars() {
            if let Some(found) = color(c) {
                ink = found;
                continue;
            }
            if let Some(code) = button(c) {
                if let Some(t) = crate::grf_icons::button(code).and_then(|f| icons::file_texture(p.ctx(), &f)) {
                    let at = Rect::from_min_size(pos2(x, top - scale), Vec2::splat(10.0 * scale));
                    p.image(t.id(), at, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                }
                x += 11.0 * scale;
                continue;
            }
            if let Some((.., picture)) = symbol(c) {
                if let Some(t) = icons::pack_texture(picture).and_then(|f| icons::file_texture(p.ctx(), &f)) {
                    let at = Rect::from_min_size(pos2(x, top), Vec2::splat(9.0 * scale));
                    p.image(t.id(), at, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                }
                x += 10.0 * scale;
                continue;
            }
            // Letters the game's picture does not have are drawn in the app's font.
            if !c.is_ascii() {
                let drawn = p.text(pos2(x, top), Align2::LEFT_TOP, c, egui::FontId::proportional(8.0 * scale), ink);
                x = drawn.right() + scale;
                continue;
            }
            let n = code(c);
            let uv = Rect::from_min_size(pos2((n % 16) as f32 / 16.0, (n / 16) as f32 / 16.0), Vec2::splat(1.0 / 16.0));
            let at = Rect::from_min_size(pos2(x, top), Vec2::splat(8.0 * scale));
            // Its shadow first, as the game draws it.
            p.image(texture.id(), at.translate(Vec2::splat(scale)), uv, Color32::from_rgb(ink.r() / 4, ink.g() / 4, ink.b() / 4));
            p.image(texture.id(), at, uv, ink);
            x += f32::from(widths[n]) * scale;
        }
    }
    if let Some(item) = item {
        let at = Rect::from_center_size(pos2(r.center().x, r.bottom() - 34.0), Vec2::splat(40.0));
        icons::item_icon(p, at, item, Color32::WHITE);
    }
}

/// A saved world's rules carry their words: the page reads them from the file and puts changes
/// back into it, so they are saved (and undone) with the rules.
fn messages_page(ui: &mut Ui, root: &mut Compound, state: &mut State) {
    let inside = match root.get("Words") {
        Some(Tag::ByteArray(bytes)) => Some(bytes.clone()),
        _ => None,
    };
    if let Some(bytes) = inside {
        state.looked = true;
        if state.words.as_ref().and_then(|w| w.embedded.as_ref()) != Some(&bytes) {
            let raw: Vec<u8> = bytes.iter().map(|&b| b as u8).collect();
            match Loc::parse(&raw) {
                Ok(loc) => {
                    if state.words.is_none() {
                        state.language = english(&loc);
                    }
                    state.words = Some(Words { path: PathBuf::new(), pack: None, loc, changed: false, embedded: Some(bytes) });
                }
                Err(e) => state.note = e.to_string(),
            }
        }
    }
    messages_body(ui, root, state);
    if let Some(words) = state.words.as_mut().filter(|w| w.changed && w.embedded.is_some()) {
        let bytes: Vec<i8> = words.loc.encode().into_iter().map(|b| b as i8).collect();
        root.insert("Words".into(), Tag::ByteArray(bytes.clone()));
        words.embedded = Some(bytes);
        words.changed = false;
    }
}

fn messages_body(ui: &mut Ui, root: &mut Compound, state: &mut State) {
    if !state.looked {
        state.looked = true;
        state.words = state.file.as_deref().and_then(words_beside);
        if let Some(w) = &state.words {
            state.language = english(&w.loc);
        }
    }
    if let Some(words) = state.words.as_mut().filter(|w| w.embedded.is_none()) {
        ui.horizontal_wrapped(|ui| {
            muted(ui, t!("grf_view.words_from", value = words.path.file_name().unwrap_or_default().to_string_lossy()));
            if widgets::button(ui, Some(Icon::Save), t!("grf_view.save_words"), 0.0, words.changed).on_hover_text(t!("grf_view.writes_the_language_file_the_first_time_a")).clicked() {
                state.note = match save_words(words) {
                    Ok(()) => t!("grf_view.words_saved").into(),
                    Err(e) => t!("grf_view.could_not_save_the_words", e = e),
                };
            }
        });
    }
    if !state.note.is_empty() {
        muted(ui, state.note.clone());
    }
    ui.add_space(6.0);
    let mut list = Vec::new();
    messages(root, &mut Vec::new(), &mut list);
    list.sort_by_key(|(path, _)| at(root, path).and_then(said).is_none());
    let spare_key = free_key(root, state.words.as_ref());
    let mut add = None;
    let mut remove = false;
    card(ui, |ui| {
        ui.set_width(ui.available_width());
        heading(ui, t!("grf_view.message"));
        // A short list that scrolls, so the preview stays in sight under it.
        egui::ScrollArea::vertical().id_salt("grf-message-list").max_height(96.0).auto_shrink([false, true]).show(ui, |ui| {
        for (path, label) in &list {
            // The words themselves where they are known, else the key.
            let shown = at(root, path)
                .and_then(said)
                .map(|(_, key)| state.words.as_ref().and_then(|w| w.loc.text(state.language, &key)).map_or_else(|| key.clone(), plain))
                .map_or_else(|| t!("grf_view.empty", value = kind_of(label)), |text| format!("{}: {text}", kind_of(label)));
            if ui.add(egui::SelectableLabel::new(state.message == *path, shown)).clicked() {
                state.message = path.clone();
            }
        }
        });
        if list.is_empty() {
            muted(ui, t!("grf_view.no_messages_yet"));
        }
        let new = widgets::button(ui, Some(Icon::Plus), t!("grf_view.new_message"), 0.0, true);
        ctx_menu::dropdown(ui, &new, |ui, _| {
            if ctx_menu::item(ui, Icon::File, t!("grf_view.goal_message_collect_items"), "", true) {
                add = Some("CompleteAll");
            }
            if ctx_menu::item(ui, Icon::File, t!("grf_view.kill_zone_warning"), "", true) {
                add = Some("Killbox");
            }
        });
    });
    if let Some(kind) = add {
        add_message(root, state, kind);
        return;
    }
    if !list.iter().any(|(p, _)| *p == state.message) {
        return;
    }
    let message = state.message.clone();
    let Some(rule) = at_mut(root, &message) else { return };
    let (key_name, key) = said(rule).unwrap_or(("descriptionName", String::new()));

    let mut preview = |ui: &mut Ui, state: &mut State, rule: &mut Compound| {
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            heading(ui, t!("grf_view.message_preview"));
            if let Some(words) = &state.words {
                let names: Vec<&str> = words.loc.languages.iter().map(|l| l.name.as_str()).collect();
                if names.len() > 1 {
                    egui::ComboBox::from_id_salt("grf-language")
                        .selected_text(names.get(state.language).copied().unwrap_or(""))
                        .show_ui(ui, |ui| {
                            for (i, name) in names.iter().enumerate() {
                                ui.selectable_value(&mut state.language, i, *name);
                            }
                        });
                }
            }
            let text = state.words.as_ref().and_then(|w| w.loc.text(state.language, &key)).map_or_else(|| key.clone(), str::to_string);
            let item = children(rule)
                .and_then(|l| l.iter().filter_map(Tag::as_compound).find(|r| name_of(r) == "CollectItem"))
                .and_then(|r| mctk_mapping::legacy::legacy().item(number(r, "itemId", 0.0) as u16, number(r, "auxValue", 0.0) as u16));
            let (drawn, picture) = shown(&text);
            popup(ui, &drawn, picture.or(item));
            ui.add_space(4.0);
            // The game breaks a line at {*B*}; the box shows that as a new line.
            let mut edited = text.replace("{*B*}", "\n");
            let id = ui.make_persistent_id(("grf-words", state.language, &state.message));
            let boxed = egui::TextEdit::multiline(&mut edited).id(id).desired_rows(3).desired_width(f32::INFINITY).hint_text(t!("grf_view.type_your_message"));
            let mut changed = ui.add(boxed).changed();
            if let Some(insert) = insert_menus(ui) {
                match insert {
                    Insert::Picture(picture) => edited = without_pictures(&edited) + picture.as_deref().unwrap_or(""),
                    Insert::Code(code) => {
                        // Where the cursor was last, else at the end.
                        let mut cursor = egui::widgets::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
                        let at = cursor.cursor.char_range().map_or(usize::MAX, |r| r.primary.index.min(r.secondary.index)).min(edited.chars().count());
                        let byte = edited.char_indices().nth(at).map_or(edited.len(), |(b, _)| b);
                        edited.insert_str(byte, &code);
                        cursor.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(at + code.chars().count()))));
                        cursor.store(ui.ctx(), id);
                    }
                }
                changed = true;
            }
            if !crate::grf_icons::found() && text.contains("{*CONTROLLER") && ui.small_button(t!("grf_view.show_button_images_choose_the_games")).clicked() {
                if let Some(path) = rfd::FileDialog::new().add_filter("MediaPS3.arc", &["arc"]).pick_file() {
                    crate::grf_icons::hint(&path);
                }
            }
            let edited = edited.replace('\n', "{*B*}");
            match state.words.as_mut() {
                Some(words) => {
                    if changed {
                        // An empty slot gets a name for its words as the first are typed.
                        let key = if key.is_empty() { spare_key.clone() } else { key.clone() };
                        set(rule, key_name, Some(key.clone()));
                        say(&mut words.loc, state.language, &key, &edited);
                        words.changed = true;
                    }
                    // A world's own words are filed under names the editor makes up.
                    if words.embedded.is_none() {
                        text_row(ui, rule, key_name, t!("grf_view.key"), t!("grf_view.the_name_the_words_are_filed_under_in_the"));
                    }
                }
                None => {
                    // No language file: the words themselves are the message's name.
                    if changed {
                        set(rule, key_name, Some(edited));
                    }
                    muted(ui, t!("grf_view.no_pack_language_file_so_the_text_is"));
                }
            }
            if state.words.as_ref().is_none_or(|w| w.embedded.is_none()) && ui.small_button(t!("grf_view.use_a_packs_language_file")).clicked() {
                if let Some(path) = rfd::FileDialog::new().add_filter(t!("grf_view.pack_words"), &["pck", "loc"]).pick_file() {
                    match load_words(&path) {
                        Ok(w) => {
                            state.language = english(&w.loc);
                            state.words = Some(w);
                            state.note.clear();
                        }
                        Err(e) => state.note = e,
                    }
                }
            }
            remove = widgets::button(ui, Some(Icon::Trash), t!("grf_view.delete_message"), 0.0, true).clicked();
        });
    };
    let items = |ui: &mut Ui, rule: &mut Compound| {
        if name_of(rule) != "CompleteAll" {
            return;
        }
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            heading(ui, t!("grf_view.message_items"));
            let inside: Vec<usize> = children(rule).map(|l| l.iter().enumerate().filter(|(_, r)| r.as_compound().is_some_and(|r| name_of(r) == "CollectItem")).map(|(i, _)| i).collect()).unwrap_or_default();
            let mut gone = None;
            for i in inside {
                let Some(item) = children_mut(rule).and_then(|l| l.get_mut(i)).and_then(Tag::as_compound_mut) else { continue };
                ui.horizontal_wrapped(|ui| {
                    let before = (get(item, "itemId"), get(item, "auxValue"));
                    item_picker(ui, item, ("grf-collect", i));
                    // A picked variant means nothing while every type counts.
                    if get(item, "dataTag").is_none() && before != (get(item, "itemId"), get(item, "auxValue")) {
                        set(item, "auxValue", None);
                    }
                    number_box(ui, item, "quantity", "x", 1.0..=64.0, 1.0);
                    collect_match(ui, item, i);
                    if widgets::square_icon_button(ui, Icon::Trash, t!("common.remove")).clicked() {
                        gone = Some(i);
                    }
                });
            }
            if let Some(list) = children_mut(rule) {
                if let Some(i) = gone {
                    list.remove(i);
                }
                if widgets::button(ui, Some(Icon::Plus), t!("grf_view.new_item"), 0.0, true).clicked() {
                    let _ = list.push(new_rule("CollectItem", &[("itemId", "1"), ("quantity", "1")]));
                }
            }
        });
    };
    if ui.available_width() >= 560.0 && name_of(rule) == "CompleteAll" {
        ui.columns(2, |c| {
            preview(&mut c[0], state, rule);
            items(&mut c[1], rule);
        });
    } else {
        preview(ui, state, rule);
        items(ui, rule);
    }
    if remove {
        let mut path = message;
        if let Some(i) = path.pop() {
            if let Some(list) = at_mut(root, &path).and_then(children_mut) {
                list.remove(i);
            }
        }
        state.message.clear();
        state.open.clear();
    }
}

/// A button showing a rule's item (`itemId`, `auxValue`), which opens the list to choose one.
fn item_picker(ui: &mut Ui, rule: &mut Compound, salt: impl std::hash::Hash) {
    ui.push_id(salt, |ui| {
        let (id, aux) = (number(rule, "itemId", 0.0) as u16, number(rule, "auxValue", 0.0) as u16);
        let modern = mctk_mapping::legacy::legacy().item(id, aux);
        let label = modern.map_or_else(|| t!("grf_view.item", id = id), crate::item_picker::display_name);
        let (r, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
        if let Some(m) = modern {
            icons::item_icon(ui.painter(), r, m, Color32::WHITE);
        }
        let pick = widgets::button(ui, None, &label, 0.0, true);
        let mut chosen = None;
        ctx_menu::dropdown(ui, &pick, |ui, _| {
            chosen = crate::item_picker::show(ui, modern.unwrap_or(""), crate::mob_edit::StackForm::Numeric);
        });
        if let Some((id, aux)) = chosen.and_then(|m| mctk_mapping::legacy::legacy().numeric_item(&m)) {
            set(rule, "itemId", Some(id.to_string()));
            set(rule, "auxValue", (aux != 0).then(|| aux.to_string()));
        }
    });
}

// ---- Advanced

fn rule_tree(ui: &mut Ui, c: &Compound, path: &mut Vec<usize>, state: &mut State) {
    for (i, rule) in children(c).into_iter().flat_map(List::iter).enumerate() {
        let Some(rule) = rule.as_compound() else { continue };
        path.push(i);
        let has = children(rule).is_some_and(|l| !l.is_empty());
        let open = state.open.contains(path);
        ui.horizontal(|ui| {
            ui.add_space((path.len() - 1) as f32 * 14.0);
            let (r, resp) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::click());
            if has {
                icons::paint(ui.painter(), r.shrink(2.0), if open { Icon::ChevronDown } else { Icon::ChevronRight }, theme::text_muted());
                if resp.clicked() && !state.open.remove(path) {
                    state.open.insert(path.clone());
                }
            }
            let label = ui.selectable_label(state.picked == *path, name_of(rule));
            if label.clicked() {
                state.picked = path.clone();
            }
            if label.double_clicked() && has && !state.open.remove(path) {
                state.open.insert(path.clone());
            }
        });
        if has && state.open.contains(path) {
            rule_tree(ui, rule, path, state);
        }
        path.pop();
    }
}

/// A ready-made rule: its menu name, the rule, where it goes and what it starts with.
struct Preset {
    group: &'static str,
    label: &'static str,
    rule: &'static str,
    inside: &'static [&'static str],
    with: &'static [(&'static str, &'static str)],
}

const BOX: [(&str, &str); 6] = [("x0", "-10"), ("x1", "10"), ("y0", "0"), ("y1", "10"), ("z0", "-10"), ("z1", "10")];

fn presets() -> [Preset; 12] {
    [
    Preset { group: t!("grf_view.world"), label: t!("grf_view.world_settings"), rule: "MapOptions", inside: &[], with: &[("spawnX", "0"), ("spawnY", "64"), ("spawnZ", "0"), ("flatworld", "false")] },
    Preset { group: t!("grf_view.world"), label: t!("grf_view.structure_at_a_chunk"), rule: "StartFeature", inside: &["MapOptions"], with: &[("chunkX", "0"), ("chunkZ", "0"), ("feature", "1")] },
    Preset { group: t!("common.player"), label: t!("grf_view.player_start"), rule: "UpdatePlayer", inside: &["LevelRules"], with: &[("spawnX", "0"), ("spawnY", "64"), ("spawnZ", "0"), ("yRot", "0")] },
    Preset { group: t!("common.player"), label: t!("grf_view.starting_item"), rule: "AddItem", inside: &["LevelRules", "UpdatePlayer"], with: &[("itemId", "1"), ("quantity", "1"), ("slot", "0")] },
    Preset { group: t!("common.player"), label: t!("grf_view.enchantment_inside_a_picked_item"), rule: "AddEnchantment", inside: &["LevelRules", "UpdatePlayer", "AddItem"], with: &[("enchantmentId", "16"), ("enchantmentLevel", "1")] },
    Preset { group: t!("grf_view.goals"), label: t!("grf_view.collect_goal"), rule: "CompleteAll", inside: &["LevelRules"], with: &[("goalType", "1"), ("descriptionName", "IDS_MCTK_GOAL")] },
    Preset { group: t!("grf_view.goals"), label: t!("grf_view.item_to_collect"), rule: "CollectItem", inside: &["LevelRules", "CompleteAll"], with: &[("itemId", "1"), ("quantity", "1")] },
    Preset { group: t!("grf_view.areas"), label: t!("grf_view.keep_players_inside_used_by_the_lobby"), rule: "PlayerBoundsVolume", inside: &["LevelRules"], with: &[BOX[0], BOX[1], BOX[2], BOX[3], BOX[4], BOX[5]] },
    Preset { group: t!("grf_view.areas"), label: t!("common.kill_zone"), rule: "Killbox", inside: &["LevelRules"], with: &[("name", "Killbox"), BOX[0], BOX[1], BOX[2], BOX[3], BOX[4], BOX[5]] },
    Preset { group: t!("grf_view.areas"), label: t!("grf_view.named_area"), rule: "NamedArea", inside: &["LevelRules"], with: &[("name", "Area"), BOX[0], BOX[1], BOX[2], BOX[3], BOX[4], BOX[5]] },
    Preset { group: t!("grf_view.areas"), label: t!("grf_view.glide_boost"), rule: "ThermalArea", inside: &["LevelRules"], with: &[BOX[0], BOX[1], BOX[2], BOX[3], BOX[4], BOX[5], ("speedBoost", "1.5"), ("boostDirection", "omni_plus_x")] },
    Preset { group: t!("grf_view.areas"), label: t!("grf_view.glide_updraft"), rule: "ThermalArea", inside: &["LevelRules"], with: &[BOX[0], BOX[1], BOX[2], BOX[3], BOX[4], BOX[5], ("staticLift", "0.5"), ("targetHeight", "10")] },
]
}

/// Puts a ready-made rule where it belongs: in the picked rule when that is the right kind,
/// else in the first such one, made when there is none.
fn add_preset(root: &mut Compound, state: &mut State, preset: &Preset) {
    let picked_fits = preset.inside.last().is_some_and(|p| !state.picked.is_empty() && at(root, &state.picked).is_some_and(|r| name_of(r) == *p));
    let mut path = if picked_fits { state.picked.clone() } else { Vec::new() };
    if !picked_fits {
        for name in preset.inside {
            let Some(here) = at_mut(root, &path) else { return };
            if child_or_new(here, name).is_none() {
                return;
            }
            let Some(i) = find(here, name) else { return };
            path.push(i);
            state.open.insert(path.clone());
        }
    }
    // (One of these only: pick the one there is.)
    if matches!(preset.rule, "MapOptions" | "UpdatePlayer") {
        if let Some(i) = at(root, &path).and_then(|c| find(c, preset.rule)) {
            path.push(i);
            state.picked = path;
            return;
        }
    }
    let Some(list) = at_mut(root, &path).and_then(children_mut) else { return };
    if list.push(new_rule(preset.rule, preset.with)).is_ok() {
        let new = list.len() - 1;
        state.open.insert(path.clone());
        path.push(new);
        state.picked = path;
    }
}

/// A parameter in words: its name and what it does.
fn about(key: &str) -> (&str, &'static str) {
    match key {
        "spawnX" => (t!("grf_view.spawn_x"), t!("grf_view.east_west_position_in_blocks")),
        "spawnY" => (t!("grf_view.spawn_y"), t!("grf_view.height_in_blocks")),
        "spawnZ" => (t!("grf_view.spawn_z"), t!("grf_view.north_south_position_in_blocks")),
        "yRot" => (t!("grf_view.turn_angle"), t!("grf_view.which_way_the_player_faces_0_south_90")),
        "xRot" => (t!("grf_view.tilt"), t!("grf_view.looking_up_negative_or_down_positive")),
        // (Swapped in the game: see `player_page`.)
        "health" => (t!("grf_view.food"), t!("grf_view.half_drumsticks_20_is_full")),
        "food" => (t!("grf_view.health"), t!("grf_view.half_hearts_20_is_full")),
        "seed" => (t!("grf_view.seed"), t!("grf_view.the_number_the_world_was_generated_from_2")),
        "flatworld" => (t!("grf_view.flat_world"), t!("grf_view.true_or_false")),
        "itemId" => (t!("common.item"), t!("grf_view.the_item")),
        "quantity" => (t!("common.count"), t!("grf_view.how_many")),
        "auxValue" => (t!("grf_view.data_value"), t!("grf_view.the_variant_or_wear_of_the_item")),
        "slot" => (t!("grf_view.slot"), t!("grf_view.0_8_hotbar_9_35_inventory_36_39_armor")),
        "dataTag" => (t!("grf_view.tag_number"), t!("grf_view.a_number_the_game_tells_this_rule_apart")),
        "enchantmentId" => (t!("grf_view.enchantment"), t!("grf_view.the_enchantments_number_16_is_sharpness")),
        "enchantmentLevel" => (t!("common.level"), t!("grf_view.the_enchantments_level")),
        "goalType" => (t!("grf_view.goal_type"), t!("grf_view.the_kind_of_goal_1_is_collecting")),
        "descriptionName" => (t!("grf_view.message_key"), t!("grf_view.where_the_words_are_in_the_language_file")),
        "promptName" => (t!("grf_view.prompt_key"), t!("grf_view.where_the_prompts_words_are_in_the")),
        "x0" => (t!("grf_view.from_x"), t!("grf_view.one_corner_of_the_box")),
        "y0" => (t!("grf_view.from_y"), t!("grf_view.one_corner_of_the_box")),
        "z0" => (t!("grf_view.from_z"), t!("grf_view.one_corner_of_the_box")),
        "x1" => (t!("grf_view.to_x"), t!("grf_view.the_other_corner")),
        "y1" => (t!("grf_view.to_y"), t!("grf_view.the_other_corner")),
        "z1" => (t!("grf_view.to_z"), t!("grf_view.the_other_corner")),
        "name" => (t!("common.name"), t!("grf_view.what_the_area_or_layer_is_called")),
        "speedBoost" => (t!("grf_boxes.speed"), t!("grf_boxes.speed_tip")),
        "boostDirection" => (t!("grf_boxes.direction"), t!("grf_view.boost_direction_words")),
        "staticLift" => (t!("grf_boxes.lift"), t!("grf_boxes.lift_tip")),
        "targetHeight" => (t!("grf_boxes.stops_at"), t!("grf_view.the_height_where_the_lift_ends")),
        "liftForceModifier" => (t!("grf_boxes.wing_lift"), t!("grf_boxes.wing_lift_tip")),
        "chunkX" => (t!("grf_view.chunk_x"), t!("grf_view.the_chunk_the_structure_starts_in")),
        "chunkZ" => (t!("grf_view.chunk_z"), t!("grf_view.the_chunk_the_structure_starts_in")),
        "feature" => (t!("grf_view.structure"), t!("grf_view.the_structures_number")),
        "filename" => (t!("grf_view.file"), t!("grf_view.a_file_packed_in_this_grf")),
        "blockId" => (t!("common.block"), t!("grf_view.the_blocks_number")),
        "blockAux" => (t!("grf_view.block_data"), t!("grf_view.the_blocks_variant")),
        _ => (key, ""),
    }
}

fn add_menu(ui: &mut Ui, root: &mut Compound, state: &mut State) {
    let add = widgets::button(ui, Some(Icon::Plus), t!("grf_view.add_rule"), 0.0, true);
    let mut preset = None;
    let mut any = None;
    ctx_menu::dropdown(ui, &add, |ui, _| {
        ui.set_min_width(230.0);
        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
            let mut group = "";
            let presets = presets();
    for (i, p) in presets.iter().enumerate() {
                if p.group != group {
                    group = p.group;
                    muted(ui, group);
                }
                if ui.selectable_label(false, p.label).clicked() {
                    preset = Some(i);
                    ui.memory_mut(|m| m.close_popup());
                }
            }
            ui.separator();
            egui::CollapsingHeader::new(t!("grf_view.any_other_rule")).id_salt("grf-any-rule").show(ui, |ui| {
                muted(ui, t!("grf_view.added_empty_inside_the_picked_rule"));
                for name in RULES.iter() {
                    if ui.selectable_label(false, *name).clicked() {
                        any = Some(*name);
                        ui.memory_mut(|m| m.close_popup());
                    }
                }
            });
        });
    });
    if let Some(i) = preset {
        add_preset(root, state, &presets()[i]);
    }
    if let Some(name) = any {
        if let Some(list) = at_mut(root, &state.picked).and_then(children_mut) {
            if list.push(new_rule(name, &[])).is_ok() {
                let new = list.len() - 1;
                state.open.insert(state.picked.clone());
                state.picked.push(new);
            }
        }
    }
}

fn advanced_page(ui: &mut Ui, root: &mut Compound, state: &mut State) {
    if at(root, &state.picked).is_none() {
        state.picked.clear();
    }
    let tree = |ui: &mut Ui, root: &mut Compound, state: &mut State| {
        heading(ui, t!("grf_view.rules"));
        ui.horizontal_wrapped(|ui| {
            add_menu(ui, root, state);
            if widgets::button(ui, Some(Icon::Trash), t!("common.delete"), 0.0, !state.picked.is_empty()).clicked() {
                if let Some(i) = state.picked.pop() {
                    if let Some(list) = at_mut(root, &state.picked).and_then(children_mut) {
                        list.remove(i);
                    }
                    state.open.clear();
                }
            }
            if !state.picked.is_empty() && ui.small_button(t!("grf_view.unpick")).clicked() {
                state.picked.clear();
            }
        });
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::horizontal().id_salt("grf-tree").show(ui, |ui| rule_tree(ui, root, &mut Vec::new(), state));
        });
    };
    let settings = |ui: &mut Ui, root: &mut Compound, state: &mut State| {
        heading(ui, t!("grf_view.details"));
        if state.picked.is_empty() {
            muted(ui, t!("grf_view.pick_a_rule_to_see_its_settings"));
        } else {
            let picked = state.picked.clone();
            if let Some(rule) = at_mut(root, &picked) {
                details(ui, rule, state);
            }
        }
        ui.add_space(8.0);
        files(ui, root, state);
    };
    if ui.available_width() >= 560.0 {
        ui.columns(2, |c| {
            for column in c.iter_mut() {
                let width = column.available_width();
                column.set_max_width(width);
            }
            tree(&mut c[0], root, state);
            settings(&mut c[1], root, state);
        });
    } else {
        tree(ui, root, state);
        settings(ui, root, state);
    }
}

fn details(ui: &mut Ui, rule: &mut Compound, state: &mut State) {
    let name = name_of(rule).to_string();
    let keys: Vec<String> = rule.get("Parameters").and_then(Tag::as_compound).map(|p| p.keys().cloned().collect()).unwrap_or_default();
    card(ui, |ui| {
        ui.set_width(ui.available_width());
        if keys.is_empty() {
            muted(ui, t!("grf_view.no_settings"));
        }
        for key in &keys {
            let (label, hint) = about(key);
            let hint = if hint.is_empty() { key.clone() } else { format!("{hint} ({key})") };
            ui.horizontal(|ui| {
                ui.add_sized(vec2((ui.available_width() * 0.38).min(95.0), 20.0), egui::Label::new(egui::RichText::new(label).color(theme::text_muted())).truncate()).on_hover_text(hint.as_str());
                // The bin first, at the right, and the value in what is left: a row never
                // asks for more than the column has.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::square_icon_button(ui, Icon::Trash, t!("grf_view.remove_the_setting")).clicked() {
                        set(rule, key, None);
                    } else if key == "itemId" {
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| item_picker(ui, rule, ("grf-detail", &state.picked)));
                    } else if key == "flatworld" {
                        let mut on = get(rule, key).is_some_and(|v| v == "true");
                        if widgets::toggle(ui, &mut on, "", true).changed() {
                            set(rule, key, Some(on.to_string()));
                        }
                    } else {
                        let mut v = get(rule, key).unwrap_or_default();
                        let width = (ui.available_width() - 10.0).max(24.0);
                        if ui.add(egui::TextEdit::singleline(&mut v).desired_width(width).id_salt(("grf-value", &state.picked, key))).on_hover_text(hint.as_str()).changed() {
                            set(rule, key, Some(v));
                        }
                    }
                });
            });
        }
    });
    let spare: Vec<&str> = known_parameters(&name).iter().copied().filter(|k| !keys.iter().any(|have| have == k)).collect();
    if !spare.is_empty() {
        muted(ui, t!("grf_view.add_a_setting"));
        ui.horizontal_wrapped(|ui| {
            for key in spare {
                let (label, hint) = about(key);
                if ui.small_button(format!("+ {label}")).on_hover_text(hint).clicked() {
                    set(rule, key, Some(String::new()));
                }
            }
        });
    }
    egui::CollapsingHeader::new(t!("grf_view.a_setting_not_listed")).id_salt("grf-custom").show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut state.new_parameter).desired_width(140.0).hint_text(t!("grf_view.its_exact_name")));
            if widgets::button(ui, Some(Icon::Plus), t!("common.add"), 0.0, !state.new_parameter.is_empty()).clicked() {
                let key = std::mem::take(&mut state.new_parameter);
                if get(rule, &key).is_none() {
                    set(rule, &key, Some(String::new()));
                }
            }
        });
    });
}

/// The files packed inside (schematics): each can be saved out or removed, and others put in.
fn files(ui: &mut Ui, root: &mut Compound, state: &mut State) {
    heading(ui, t!("grf_view.packed_structures"));
    muted(ui, t!("grf_view.schematic_sch_files_stored_inside_this"));
    let files = root.entry("Files".into()).or_insert_with(|| Tag::Compound(Compound::default()));
    let Some(files) = files.as_compound_mut() else { return };
    let mut gone = None;
    card(ui, |ui| {
        ui.set_width(ui.available_width());
        if files.is_empty() {
            muted(ui, t!("grf_view.none"));
        }
        for (name, data) in files.iter() {
            let Tag::ByteArray(data) = data else { continue };
            ui.horizontal(|ui| {
                ui.label(name);
                muted(ui, t!("grf_view.bytes", data = data.len()));
                if ui.small_button(t!("common.export")).clicked() {
                    if let Some(path) = rfd::FileDialog::new().set_file_name(name.as_str()).save_file() {
                        let bytes: Vec<u8> = data.iter().map(|&b| b as u8).collect();
                        state.note = match std::fs::write(&path, bytes) {
                            Ok(()) => t!("grf_view.saved", name = name),
                            Err(e) => t!("common.could_not_save", name = name, e = e),
                        };
                    }
                }
                if widgets::square_icon_button(ui, Icon::Trash, t!("grf_view.remove_the_file")).clicked() {
                    gone = Some(name.clone());
                }
            });
        }
    });
    if let Some(name) = gone {
        files.shift_remove(&name);
    }
    if widgets::button(ui, Some(Icon::Plus), t!("grf_view.add_a_schematic"), 0.0, true).clicked() {
        if let Some(path) = rfd::FileDialog::new().pick_file() {
            match std::fs::read(&path) {
                Ok(bytes) => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
                    files.insert(name, Tag::ByteArray(bytes.into_iter().map(|b| b as i8).collect()));
                }
                Err(e) => state.note = t!("common.could_not_read_the_file", e = e),
            }
        }
    }
    if !state.note.is_empty() {
        muted(ui, state.note.clone());
    }
}

#[cfg(test)]
mod default_map_tests {
    use super::*;

    #[test]
    fn the_games_map_is_shown_but_not_written() {
        let mut player = Compound::default();
        let shown = stacks(&player);
        assert_eq!(default_map_slot(&shown), Some(MAP_SLOT));
        put_stacks(&mut player, &shown);
        assert_eq!(children(&player).map_or(0, |l| l.iter().count()), 0);
    }

    #[test]
    fn an_item_in_its_slot_replaces_it() {
        let mut player = Compound::default();
        let Tag::List(shown) = stacks(&player) else { panic!() };
        // Picked in place: the mark stays on the stack, and the item is still written.
        let mut stack = shown.iter().next().and_then(Tag::as_compound).cloned().unwrap();
        stack.insert("id".into(), Tag::Short(264));
        let mut list = List::new(TagType::Compound);
        list.push(Tag::Compound(stack)).unwrap();
        put_stacks(&mut player, &Tag::List(list));
        let after = stacks(&player);
        assert_eq!(default_map_slot(&after), None);
        let Tag::List(after) = after else { panic!() };
        assert_eq!(after.iter().count(), 1);
    }
}

#[cfg(test)]
mod ring_tests {
    use super::*;

    #[test]
    fn each_ring_is_found_at_its_knob() {
        for (yaw, pitch) in [(0.0, 0.0), (90.0, -45.0), (-135.0, 60.0)] {
            assert_eq!(ring_at(ring_point(0, yaw + 90.0, yaw).0, yaw).map(|(ring, _)| ring), Some(0));
            assert_eq!(ring_at(ring_point(1, pitch - 90.0, yaw).0, yaw).map(|(ring, _)| ring), Some(1));
        }
        assert_eq!(ring_at(vec2(0.0, 0.0) + vec2(200.0, 200.0), 0.0), None);
    }
}
