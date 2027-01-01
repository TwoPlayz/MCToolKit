//! The World Explorer's frame around the map, laid out as an editor: the tabs on top, a rail of
//! tools down the left, a panel on the right and a status bar along the bottom. The panel has the
//! settings of the tool in hand (see [`crate::tool_panel`]) or of the mob selected, under them what
//! the tool puts in (see [`crate::tool_picker`]), and the view's buttons at its foot. The Prune
//! tab's shapes are in the same panel.

use eframe::egui::{self, Rect, Ui, Vec2, pos2, vec2};

use crate::ctx_menu;
use crate::grf_boxes::RuleTool;
use crate::icons::Icon;
use crate::keys::Cmd;
use crate::theme;
use crate::widgets;
use crate::map_view::{BoxTool, Task};
use crate::workspace::{EditTool, Workspace};

/// Something a toolbar button asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Act {
    Select,
    BoxSelect,
    /// The boxes of a console world's game rules, and those of its Glide mini game.
    GameRules,
    Glide,
    Brush,
    Biome,
    Cloud,
    Place,
    Paste,
    OpenChunks,
    Fill,
    Replace,
    DeleteEntities,
    Copy,
    Cut,
    Import,
    Export,
    /// Puts down the tool in hand.
    Done,
    /// The main button of the tool in hand: does it.
    Go,
}

/// The tool in hand: selecting (a click selects), making a box for something, painting, pasting.
pub(crate) fn mode(ws: &Workspace) -> Act {
    if ws.map.paste.is_some() {
        Act::Paste
    } else if ws.map.brush.is_some() {
        Act::Brush
    } else if ws.map.cloud.is_some() {
        Act::Cloud
    } else if ws.map.place.is_some() {
        Act::Place
    } else if let Some(tool) = ws.grf_boxes.tool {
        match tool {
            RuleTool::Rules => Act::GameRules,
            RuleTool::Glide => Act::Glide,
        }
    } else if ws.map.box_mode {
        match ws.map.box_tool {
            BoxTool::Select => Act::BoxSelect,
            BoxTool::Fill => Act::Fill,
            BoxTool::Replace => Act::Replace,
            BoxTool::Biome => Act::Biome,
        }
    } else {
        Act::Select
    }
}

/// Whether the tools that select and change blocks are there: in 3D. (On the flat map and in Top-down one
/// in hand waits, with its settings, for the view to come back to 3D.)
fn edits_blocks(ws: &Workspace) -> bool {
    ws.map.in_3d()
}

/// A toolbar button: an icon, and its name when there is room (`text` empty: the icon alone);
/// lit when `on`. Gives its response (with `tip` on hover).
fn button(ui: &mut Ui, icon: Icon, text: &str, enabled: bool, on: bool, tip: &str) -> egui::Response {
    let resp = widgets::button(ui, Some(icon), text, if text.is_empty() { 36.0 * theme::ui_scale() } else { 0.0 }, enabled).on_hover_text(tip);
    if on {
        ui.painter().rect_stroke(resp.rect, theme::radius(4), egui::Stroke::new(1.5_f32, theme::accent()), egui::StrokeKind::Inside);
    }
    resp
}

/// One button of the rail: what it does, its icon, its name, whether it can
/// be used, whether it is lit, its tooltip.
struct Tool {
    act: Act,
    icon: Icon,
    name: &'static str,
    enabled: bool,
    on: bool,
    tip: &'static str,
}

/// The rail's tools as they are now, in groups.
fn tools(ws: &Workspace) -> Vec<Vec<Tool>> {
    // (Prune has its own tools, on the left, and picks no chunks by clicking.)
    if ws.map.task == Task::Prune {
        return Vec::new();
    }
    let mut all = block_tools(ws);
    // On the flat map and in Top-down only chunks are picked: the block tools come with 3D. (The
    // game rules' boxes show there too.)
    if !edits_blocks(ws) {
        for group in &mut all {
            group.retain(|t| matches!(t.act, Act::OpenChunks | Act::GameRules | Act::Glide));
        }
        all.retain(|group| !group.is_empty());
    }
    all
}

/// Every tool there is in 3D, in groups.
fn block_tools(ws: &Workspace) -> Vec<Vec<Tool>> {
    let boxed = ws.map.whole_box().is_some();
    let m = mode(ws);
    let t = |act: Act, icon, name, enabled, tip| Tool { on: act == m, act, icon, name, enabled, tip };
    let mut select = vec![
        t(Act::Select, Icon::Pointer, t!("common.select"), true, t!("explorer_ui.select_click_a_block_plant_or_mob_in_3d")),
        t(Act::BoxSelect, Icon::ShapeBox, t!("common.box_select"), true, t!("explorer_ui.box_select_click_the_first_block_move_for")),
    ];
    // (Only the consoles' worlds have such boxes.)
    if ws.console.is_some() {
        select.push(t(Act::GameRules, Icon::RuleBoxes, t!("grf_boxes.game_rule_boxes"), true, t!("grf_boxes.game_rule_boxes_tip")));
        select.push(t(Act::Glide, Icon::Glide, t!("grf_boxes.glide"), true, t!("grf_boxes.glide_tip")));
    }
    vec![
        vec![
            t(Act::OpenChunks, Icon::Folder, t!("common.open_chunks"), ws.map.can_open_chunks(), t!("explorer_ui.open_the_selected_chunks_data_in_tabs")),
            t(Act::Import, Icon::File, t!("explorer_ui.schematic"), true, t!("explorer_ui.import_a_schematic_to_paste_or_export_the")),
        ],
        select,
        vec![
            t(Act::Fill, Icon::Fill, t!("common.fill"), true, t!("explorer_ui.fill_the_selection_with_the_block")),
            t(Act::Replace, Icon::Refresh, t!("common.replace"), true, t!("explorer_ui.replace_pick_one_of_the_blocks_in_the")),
            t(Act::Place, Icon::Place, t!("common.place"), true, t!("explorer_ui.place_one_block_mob_or_item_choose_which")),
            t(Act::Brush, Icon::Rename, t!("common.brush"), true, t!("explorer_ui.paint_a_ball_or_cube_of_the_block_by")),
            t(Act::Biome, Icon::Biome, t!("common.biome"), true, t!("explorer_ui.paint_a_biome_by_clicking_the_game_keeps")),
            t(Act::DeleteEntities, Icon::MobRemove, t!("common.delete_entities"), boxed, t!("explorer_ui.remove_the_mobs_items_minecarts_frames_in")),
            t(Act::Cloud, Icon::Particles, t!("common.potion_cloud"), true, t!("explorer_ui.place_a_lingering_potion_cloud_choose_its")),
        ],
        vec![
            t(Act::Copy, Icon::Copy, t!("common.copy"), boxed, t!("explorer_ui.copy_the_selection_blocks_chest_contents")),
            t(Act::Cut, Icon::Cut, t!("common.cut"), boxed, t!("explorer_ui.copy_the_selection_then_clear_it")),
            t(Act::Paste, Icon::Paste, t!("common.paste"), ws.map.clipboard.is_some(), t!("explorer_ui.place_the_copy_it_follows_the_pointer")),
        ],
    ]
}

/// The key of a tool's button.
fn tool_key(act: &Act) -> Option<Cmd> {
    Some(match act {
        Act::Select => Cmd::ToolSelect,
        Act::BoxSelect => Cmd::ToolBox,
        Act::GameRules => Cmd::ToolRules,
        Act::Glide => Cmd::ToolGlide,
        Act::Fill => Cmd::ToolFill,
        Act::Replace => Cmd::ToolReplace,
        Act::Place => Cmd::ToolPlace,
        Act::Brush => Cmd::ToolBrush,
        Act::Biome => Cmd::ToolBiome,
        Act::DeleteEntities => Cmd::ToolEntities,
        Act::Cloud => Cmd::ToolCloud,
        Act::Import => Cmd::ToolSchematic,
        Act::OpenChunks => Cmd::ToolOpen,
        _ => return None,
    })
}

/// Draws a tool (with its menu for Schematic, opened too by `open`, its key); gives what it asks for.
fn tool_ui(ui: &mut Ui, ws: &Workspace, tool: &Tool, open: bool) -> Option<Act> {
    let key = tool_key(&tool.act).map(crate::keys::label).or_else(|| match tool.act {
        Act::Copy => Some("Ctrl+C".into()),
        Act::Cut => Some("Ctrl+X".into()),
        Act::Paste => Some("Ctrl+V".into()),
        _ => None,
    }).filter(|k| !k.is_empty());
    let tip = key.as_ref().map_or_else(|| tool.tip.to_string(), |k| format!("{} ({k})", tool.tip));
    let resp = button(ui, tool.icon, "", tool.enabled, tool.on, &tip);
    // A one-letter key is shown in the button's corner.
    if let Some(k) = key.filter(|k| k.chars().count() == 1) {
        ui.painter().text(resp.rect.right_bottom() - vec2(3.0, 1.0), egui::Align2::RIGHT_BOTTOM, k, theme::regular(9.5 * theme::ui_scale()), theme::text_muted());
    }
    match &tool.act {
        Act::Import => {
            let (mut import, mut export) = (false, false);
            ctx_menu::dropdown_or(ui, &resp, open && tool.enabled, |ui, _| {
                ctx_menu::widen(ui, 330.0);
                import = ctx_menu::item(ui, Icon::File, t!("common.import"), ".schem .nbt .mcstructure .schematic", true);
                export = ctx_menu::item(ui, Icon::Save, t!("explorer_ui.export_selection"), "", ws.map.whole_box().is_some());
            });
            if import {
                Some(Act::Import)
            } else if export {
                Some(Act::Export)
            } else {
                None
            }
        }
        a => resp.clicked().then_some(*a),
    }
}

/// Takes up a tool; the one in hand already (its button lit) is put down, back to Select. What is
/// selected stays selected: a tool that works on a box takes it over. Select itself, taken up again,
/// lets go of it.
fn take_up(ws: &mut Workspace, tool: Act) {
    let on = mode(ws) == tool;
    ws.grf_boxes.tool = None;
    let map = &mut ws.map;
    let boxes = match tool {
        Act::BoxSelect => Some(BoxTool::Select),
        Act::Fill => Some(BoxTool::Fill),
        Act::Replace => Some(BoxTool::Replace),
        Act::Biome => Some(BoxTool::Biome),
        _ => None,
    };
    if on && tool == Act::Select {
        map.clear_selection();
    } else if on || tool == Act::Select {
        map.put_tools_down();
    } else {
        if let Some(b) = boxes {
            map.start_box_tool(b);
            return;
        }
        map.put_tools_down();
        // A tool that paints or places is not for the mob that was selected: it is let go.
        map.sel_entity = None;
        map.cloud_edit = None;
        match tool {
            Act::Brush => map.brush = Some(map.last_brush.clone()),
            Act::Cloud => map.cloud = Some(crate::map_view::CloudMode { cloud: map.last_cloud.clone(), at: None }),
            Act::Place => map.place = Some(map.last_place.clone()),
            Act::Paste => map.paste = Some(Default::default()),
            Act::GameRules => ws.grf_boxes.tool = Some(RuleTool::Rules),
            Act::Glide => ws.grf_boxes.tool = Some(RuleTool::Glide),
            _ => {}
        }
    }
}

/// Does what the tool in hand is for, as its main button says (nothing while there is nothing to do
/// it to).
fn go(ws: &mut Workspace) -> Option<Result<String, String>> {
    let to = ws.map.block_palette.clone();
    match mode(ws) {
        Act::Paste => {
            // (Where it shows; run_view_requests puts it there.)
            ws.map.paste_request = ws.map.paste.as_ref().and_then(|p| p.at.map(|at| (at, p.place)));
            None
        }
        _ if ws.map.whole_box().is_none() => None,
        Act::Fill => Some(ws.run_edit(EditTool::Fill(to))),
        // (As its button: only once the blocks of this box were looked through.)
        Act::Replace if crate::tool_panel::to_replace(ws) > 0 => {
            // (Air is listed as one: whichever of the game's airs it is.)
            let mut from = ws.map.replace_from.clone();
            if from.iter().any(|f| f == "minecraft:air") {
                from.extend(["minecraft:cave_air".into(), "minecraft:void_air".into()]);
            }
            Some(ws.run_edit(EditTool::Replace { from, to, keep: true }))
        }
        // (One being set goes on: starting again would do the rest of it at once, and hold the window up.)
        Act::Biome if ws.biome_progress().is_none() => ws.start_biome_job().err().map(Err),
        _ => None,
    }
}

/// Does what a button asked for.
fn run(ws: &mut Workspace, act: Act, status: &mut String) {
    let say = |status: &mut String, r: Result<String, String>| {
        *status = match r {
            Ok(m) | Err(m) => m,
        };
    };
    match act {
        Act::Select | Act::BoxSelect | Act::Fill | Act::Replace | Act::Brush | Act::Biome | Act::Paste | Act::Cloud | Act::Place | Act::GameRules | Act::Glide => take_up(ws, act),
        Act::Done => {
            ws.grf_boxes.tool = None;
            ws.map.put_tools_down();
        }
        Act::Go => {
            if let Some(said) = go(ws) {
                say(status, said);
            }
        }
        Act::OpenChunks => {
            let chunks = ws.map.chunks_to_open();
            crate::editor::open_chunks(ws, &chunks, status);
        }
        Act::DeleteEntities => say(status, ws.run_edit(EditTool::DeleteEntities)),
        Act::Copy => say(status, ws.copy_box(false)),
        Act::Cut => say(status, ws.copy_box(true)),
        Act::Import => {
            let picked = rfd::FileDialog::new().set_title(t!("explorer_ui.import_a_schematic")).add_filter(t!("explorer_ui.schematics"), &["schem", "nbt", "mcstructure", "schematic"]).pick_file();
            if let Some(p) = picked {
                say(status, ws.import_schematic(&p));
            }
        }
        Act::Export => {
            use crate::edit::schematic::Format;
            let first = match ws.edition {
                crate::world_picker::UiEdition::Java => Format::Sponge,
                crate::world_picker::UiEdition::Bedrock => Format::McStructure,
                _ => Format::Legacy,
            };
            let mut d = rfd::FileDialog::new().set_title(t!("explorer_ui.export_the_selection")).set_file_name(format!("selection.{}", first.extension())).add_filter(first.name(), &[first.extension()]);
            for f in Format::ALL.into_iter().filter(|f| *f != first) {
                d = d.add_filter(f.name(), &[f.extension()]);
            }
            if let Some(p) = d.save_file() {
                say(status, ws.export_selection(&p));
            }
        }
    }
}

fn muted(ui: &mut Ui, text: impl Into<String>) {
    ui.label(egui::RichText::new(text.into()).color(theme::text_muted()));
}

/// The mob selected, or the cloud: what it is, and its settings.
fn context_row(ui: &mut Ui, ws: &mut Workspace, roomy: bool, status: &mut String) {
    let edition = ws.edition;
    let map = &mut ws.map;
    let mut run_tool: Option<EditTool> = None;
    if let Some((e, pos)) = map.sel_entity.clone().and_then(|e| crate::map_view::tag_pos(&e).map(|p| (e, p))).filter(|(e, _)| crate::cloud::is_cloud(e)) {
        // A cloud selected: its settings, changed as they are set (as the ones for a new cloud; its
        // effects are in the picker).
        let key = [(pos[0] * 1000.0) as i64, (pos[1] * 1000.0) as i64, (pos[2] * 1000.0) as i64];
        if map.cloud_edit.as_ref().map(|c| c.0) != Some(key) {
            map.cloud_edit = crate::cloud::Cloud::from_entity(&e).map(|c| (key, c, false));
        }
        ui.label(egui::RichText::new(t!("explorer_ui.potion_cloud_selected")).color(theme::text()));
        ui.end_row();
        if let Some((_, working, edited)) = map.cloud_edit.as_mut() {
            let before = working.clone();
            ui.vertical(|ui| crate::tool_panel::cloud_rows(ui, working));
            if *working != before {
                run_tool = Some(EditTool::UpdateCloud { at: pos, cloud: working.clone(), stroke: *edited });
                *edited = true;
            }
        }
        ui.end_row();
        if ui.button(t!("explorer_ui.deselect")).on_hover_text(t!("explorer_ui.esc")).clicked() {
            map.clear_selection();
        }
    } else if let Some(e) = map.sel_entity.clone() {
        // (Only looked at: a player's data can be thousands of tags, and this is done in every frame.)
        let none = mctk_nbt::Compound::new();
        let c = e.as_compound().unwrap_or(&none);
        let id = mctk_convert::view::java_entity_id(c).unwrap_or_default();
        let name = crate::naming::mob_name(c);
        let kind = crate::item_picker::display_name(&id);
        let pos: Vec<f64> = c.get("Pos").and_then(mctk_nbt::Tag::as_list).map(|l| l.iter().filter_map(mctk_nbt::Tag::as_f64).collect()).unwrap_or_default();
        ui.label(egui::RichText::new(match &name { Some(n) => format!("{n} ({kind})"), None => kind }).color(theme::text()));
        if pos.len() == 3 && roomy {
            muted(ui, t!("explorer_ui.at", value = format!("{:.1}", pos[0]), value2 = format!("{:.1}", pos[1]), value3 = format!("{:.1}", pos[2])));
        }
        // Everything about it is changed in the NBT editor, which opens at it.
        if ui.button(edit_label(&e)).clicked() {
            map.edit_request = Some(e.clone());
        }
        if let Some(t) = delete_tool(edition, &e) {
            if ui.button(t!("common.delete")).on_hover_text(t!("explorer_ui.remove_it_undo_brings_it_back")).clicked() {
                run_tool = Some(t);
                map.clear_selection();
            }
        }
        if ui.button(t!("explorer_ui.deselect")).clicked() {
            map.clear_selection();
        }
    }
    if let Some(t) = run_tool {
        // (Changes to a cloud come as its settings are dragged: only what went wrong is said.)
        let quiet = matches!(t, EditTool::UpdateCloud { .. });
        match ws.run_edit(t) {
            Ok(_) if quiet => {}
            Ok(m) | Err(m) => *status = m,
        }
    }
}

/// Requests the view makes (a paste placed, the brush clicked, a mob's Delete...) run here.
fn run_view_requests(ws: &mut Workspace, status: &mut String) {
    let mut tool = None;
    // A box being moved (not a copy pasted): it is cleared where it was as it is placed.
    let mut box_moved = None;
    if let Some((origin, place)) = ws.map.paste_request.take() {
        let with_air = ws.map.paste.as_ref().is_some_and(|p| p.with_air);
        tool = Some(match ws.map.paste.as_ref().and_then(|p| p.move_from) {
            Some(from) => {
                box_moved = Some((from, origin, place));
                EditTool::MoveBox { from, origin, place, with_air: true }
            }
            None => EditTool::Paste { origin, place, with_air },
        });
    }
    if let Some(p) = ws.map.entity_delete_request.take() {
        tool = Some(EditTool::DeleteEntity(p));
    }
    // A mob or player picked to be edited opens in a tab of the NBT editor.
    if let Some(e) = ws.map.edit_request.take() {
        edit_entity(ws, &e, status);
    }
    if let Some((center, stroke)) = ws.map.brush_request.take() {
        if let Some(b) = &ws.map.brush {
            tool = Some(EditTool::Brush { center, radius: b.radius, sphere: b.sphere, palette: ws.map.block_palette.clone(), only: b.only, stroke });
        }
    }
    // A middle click (or its key): the block or biome there is what the tool puts in.
    if std::mem::take(&mut ws.map.pick_request) {
        crate::tool_picker::take_under_pointer(ws);
    }
    if let Some((at, cloud)) = ws.map.cloud_request.take() {
        tool = Some(EditTool::PlaceCloud { at, cloud });
    }
    if let Some((mount, path, rider)) = ws.map.ride_request.take() {
        tool = Some(EditTool::MountMob { mount, path, rider });
    }
    // One block, mob or item put down by the Place tool, standing in the block clicked.
    let mut placed = None;
    if let Some((kind, at)) = ws.map.place_request.take() {
        use crate::map_view::PlaceKind;
        let m = ws.map.place.clone().unwrap_or_default();
        if kind == PlaceKind::Block {
            placed = Some(crate::item_picker::display_name(&m.block().name));
        }
        let stands = [at[0] as f64 + 0.5, at[1] as f64, at[2] as f64 + 0.5];
        tool = Some(match kind {
            PlaceKind::Block => EditTool::SetBlock(at, m.block()),
            PlaceKind::Mob => EditTool::PlaceMob { at: stands, id: m.id().to_string() },
            PlaceKind::Entity => EditTool::PlaceEntity { cell: at, id: m.id().to_string(), facing: m.facing },
        });
    }
    // What was put down after Move: the mob or block goes there, and the selection with it.
    let mut moved = None;
    if let Some(o) = ws.map.move_request.take() {
        use crate::map_view::MoveOrder;
        tool = Some(match &o {
            MoveOrder::Entity { from, to } => EditTool::MoveEntity(*from, *to),
            MoveOrder::Block { from, to } => EditTool::MoveBlock(*from, *to),
        });
        moved = Some(o);
    }
    // The turn handle: a mob turned with it, or the block or box facing the nearest way it can to the pointer.
    // (A box turns on while the handle moves: it says nothing, or it would fill the corner with messages; only what went
    // wrong is said.)
    let mut quiet = false;
    let mut turned = None;
    if let Some(o) = ws.map.rotate_request.take() {
        use crate::map_view::RotateOrder;
        quiet = true;
        tool = match o {
            // A player is not in a chunk: turning them changes their own file (as an edit in its tab).
            RotateOrder::Entity { who, yaw } if who.get("MctkPlayer").is_some() => {
                let done = turn_player(ws, &who, yaw, false);
                ws.map.turned(&who, done.is_ok());
                if let Err(m) = done {
                    *status = m;
                }
                tool
            }
            RotateOrder::Entity { who, yaw } => {
                let t = turn_mob(&who, yaw);
                turned = Some(who);
                t
            }
            RotateOrder::Block { at, key, value } => Some(EditTool::BlockProps(at, vec![(key.to_string(), value)])),
            RotateOrder::Group { from, turns, stroke } => Some(EditTool::TurnBox { from, turns, stroke }),
        };
    }
    if let Some(t) = tool {
        let group = match &t {
            EditTool::TurnBox { from, turns, .. } => Some((*from, *turns)),
            _ => None,
        };
        let result = ws.run_edit(t);
        if let Some((from, turns)) = group {
            ws.map.box_turned(from, turns, result.is_ok());
        }
        if let Some(who) = &turned {
            // (Not found there is an answer too: then it is as it was, and that is said.)
            quiet = result.as_ref().is_ok_and(|m| m.as_str() != t!("workspace.it_was_not_found_there"));
            ws.map.turned(who, quiet);
        }
        if let (Ok(m), Some(o)) = (&result, &moved) {
            // (Not when it could not go there: then it is where it was.)
            if !m.starts_with(t!("workspace.it_was_not_found_there")) {
                ws.map.moved(o);
            }
        }
        // A box that was moved is where it went, selected, and the moving is over.
        if let (Ok(_), Some((from, origin, place))) = (&result, box_moved) {
            let size = place.size(std::array::from_fn(|k| from.1[k] - from.0[k] + 1));
            ws.map.sel_box = Some((origin, [origin[0] + size[0] - 1, origin[1] + size[1] - 1, origin[2] + size[2] - 1]));
            ws.map.box_changed();
            ws.map.paste = None;
        }
        match result {
            Ok(_) if quiet => {}
            // (A block put down is not one changed into another.)
            Ok(m) => *status = placed.filter(|b| m == t!("workspace.made_it", value = b)).map_or(m, |b| t!("workspace.placed", value = b)),
            Err(m) => *status = m,
        }
    }
}

/// `Beacon â–¸`: its primary and secondary power (any effect). The same effect in both is level II: the game works that
/// out itself, so there is nothing more to set. Shared by the World Explorer's menu and the NBT tree's. Gives the change.
pub(crate) fn beacon_submenu(ui: &mut Ui, cx: &mut ctx_menu::Cx, c: &mctk_nbt::Compound) -> Option<crate::mob_edit::MobEdit> {
    use crate::mob_edit::MobEdit;
    let (primary, secondary) = crate::mob_edit::beacon_powers(c);
    ctx_menu::submenu_painted(ui, cx, ctx_menu::item_icon("beacon"), t!("common.beacon"), 260.0, 160.0, |ui| {
        let old = ctx_menu::set_row_width(ui.ctx(), 260.0);
        let mut inner = ctx_menu::Cx::default();
        let mut got = None;
        if let Some(effect) = beacon_power_menu(ui, &mut inner, false, &primary) {
            got = Some(MobEdit::BeaconPower { secondary: false, effect });
        }
        if let Some(effect) = beacon_power_menu(ui, &mut inner, true, &secondary) {
            got = Some(MobEdit::BeaconPower { secondary: true, effect });
        }
        // The game gives the first effect at level I; the same effect in both slots makes it level II.
        ctx_menu::separator(ui);
        // (Wrapped inside the menu's width: a long line would only make the menu wide.)
        ui.scope(|ui| {
            ui.set_max_width(236.0);
            ui.add(egui::Label::new(egui::RichText::new(t!("explorer_ui.effects_are_level_i_the_same_effect_as")).size(12.0).color(theme::text_dim())).wrap());
        });
        ctx_menu::set_row_width(ui.ctx(), old);
        got
    })
}
/// `Primary Power â–¸` or `Secondary Power â–¸` of a beacon: every effect there is, in one list, the one it has
/// ticked, and none. Gives the one chosen (`Some(None)`: none).
fn beacon_power_menu(ui: &mut Ui, cx: &mut ctx_menu::Cx, secondary: bool, now: &Option<String>) -> Option<Option<String>> {
    let shown = now.as_deref().map_or_else(|| t!("explorer_ui.none").to_string(), crate::item_picker::display_name);
    let label = format!("{}: {shown}", if secondary { t!("explorer_ui.secondary_power") } else { t!("explorer_ui.primary_power") });
    let icon_of = now.clone();
    let icon = move |p: &egui::Painter, r: Rect, ink: egui::Color32| match &icon_of {
        Some(e) => crate::effects::paint_effect(p, r, e, true, ink),
        None => crate::icons::paint(p, r, Icon::Rename, ink),
    };
    ctx_menu::submenu_painted(ui, cx, icon, &label, 240.0, 380.0, |ui| {
        let old = ctx_menu::set_row_width(ui.ctx(), 240.0);
        let mut got = None;
        if ctx_menu::item(ui, Icon::Trash, t!("explorer_ui.none"), if now.is_none() { "\u{2713}" } else { "" }, true) && now.is_some() {
            got = Some(None);
        }
        ctx_menu::separator(ui);
        egui::ScrollArea::vertical().max_height(330.0).show(ui, |ui| {
            for effect in crate::effects::cloud_effect_names() {
                let on = now.as_deref() == Some(*effect);
                let id = (*effect).to_string();
                let clicked = ctx_menu::painted(ui, &crate::item_picker::display_name(effect), if on { "\u{2713}" } else { "" }, true, move |p, r, ink| {
                    crate::effects::paint_effect(p, r, &id, false, ink)
                });
                if clicked && !on {
                    got = Some(Some((*effect).to_string()));
                }
            }
        });
        ctx_menu::set_row_width(ui.ctx(), old);
        got
    })
}

/// `Occupation â–¸` of a villager: each job with the block it works at, the one it has ticked.
pub fn profession_menu(ui: &mut Ui, cx: &mut ctx_menu::Cx, now: &str) -> Option<String> {
    let shown = crate::item_picker::display_name(now);
    let job_block = crate::mob_edit::PROFESSIONS.iter().find(|(n, _)| *n == now).map_or("barrier", |(_, b)| *b);
    ctx_menu::submenu_painted(
        ui,
        cx,
        ctx_menu::item_icon(job_block),
        &t!("explorer_ui.occupation", shown = shown),
        230.0,
        20.0 + crate::mob_edit::PROFESSIONS.len() as f32 * 26.0,
        |ui| {
            let old = ctx_menu::set_row_width(ui.ctx(), 230.0);
            let mut got = None;
            for (name, block) in crate::mob_edit::PROFESSIONS {
                let on = name == now;
                if ctx_menu::painted(ui, &crate::item_picker::display_name(name), if on { "\u{2713}" } else { "" }, true, ctx_menu::item_icon(block)) && !on {
                    got = Some(name.to_string());
                }
            }
            ctx_menu::set_row_width(ui.ctx(), old);
            got
        },
    )
}

/// `Lock â–¸` of a container: the name of the key that opens it (an item named so), and unlocking it.
/// Gives the key typed (`""`: unlocked).
fn lock_menu(ui: &mut Ui, cx: &mut ctx_menu::Cx, key: &str) -> Option<String> {
    let label = if key.is_empty() { t!("common.lock").to_string() } else { t!("common.lock_2", key = key) };
    ctx_menu::submenu_painted(ui, cx, ctx_menu::item_icon("tripwire_hook"), &label, 300.0, 80.0, |ui| {
        let old = ctx_menu::set_row_width(ui.ctx(), 300.0);
        let mut got = None;
        if let Some(k) = ctx_menu::text_row(ui, Icon::Rename, t!("common.key_name"), key, t!("common.name_of_the_key_item")) {
            if k.trim() != key {
                got = Some(k.trim().to_string());
            }
        }
        if !key.is_empty() && ctx_menu::item(ui, Icon::Trash, t!("common.unlock"), "", true) {
            got = Some(String::new());
        }
        ctx_menu::set_row_width(ui.ctx(), old);
        got
    })
}

/// What turns a mob to face `yaw`. A rider is saved in its mount: it is reached from the mob at the bottom of its stack.
fn turn_mob(e: &mctk_nbt::Tag, yaw: f32) -> Option<EditTool> {
    use mctk_nbt::Tag;
    let place = |k: &str| {
        let l = e.get(k)?.as_list()?;
        let n = |i: usize| l.get(i).and_then(Tag::as_f64);
        Some([n(0)?, n(1)?, n(2)?])
    };
    Some(match (e.get("MctkPath"), place("MctkRoot")) {
        (Some(Tag::IntArray(path)), Some(at)) if !path.is_empty() => {
            EditTool::Change { at, path: path.iter().map(|v| *v as usize).collect(), change: crate::workspace::EntityChange::Yaw(yaw) }
        }
        _ => EditTool::SetYaw { at: place("Pos")?, yaw, stroke: false },
    })
}

/// The file or record a player shown in the 3D view was read from (named by its `MctkPlayer`).
fn player_source(edition: crate::world_picker::UiEdition, e: &mctk_nbt::Tag) -> Option<crate::workspace::DocSource> {
    use crate::workspace::DocSource;
    let from = e.get("MctkPlayer").and_then(mctk_nbt::Tag::as_str)?;
    Some(match edition {
        crate::world_picker::UiEdition::Java => DocSource::File(std::path::PathBuf::from(from)),
        crate::world_picker::UiEdition::Bedrock => DocSource::BedrockKey(from.as_bytes().to_vec()),
        _ => DocSource::ConsoleEntry(from.to_string()),
    })
}

/// What the way into the NBT editor says for an entity of the 3D view: a player, a mob, or anything else (an armor
/// stand, an item frame, a boat...).
fn edit_label(e: &mctk_nbt::Tag) -> &'static str {
    let c = e.as_compound();
    if e.get("MctkPlayer").is_some() {
        t!("explorer_ui.edit_player")
    } else if c.is_some_and(|c| mctk_convert::view::java_entity_id(c).is_some_and(|id| crate::nbt_view::is_living(c, &id))) {
        t!("explorer_ui.edit_mob")
    } else {
        t!("explorer_ui.edit_entity")
    }
}

/// Where an entity of the 3D view is saved: the place it stands at, or, for a rider, that of the mount at the bottom of
/// its stack and the seats that lead from it to the rider.
pub(crate) fn saved_at(e: &mctk_nbt::Tag) -> Option<([f64; 3], Vec<usize>)> {
    let place = |k: &str| {
        let l = e.get(k)?.as_list()?;
        let n = |i: usize| l.get(i).and_then(mctk_nbt::Tag::as_f64);
        Some([n(0)?, n(1)?, n(2)?])
    };
    match (place("MctkRoot"), e.get("MctkPath")) {
        (Some(root), Some(mctk_nbt::Tag::IntArray(seats))) => Some((root, seats.iter().map(|s| *s as usize).collect())),
        _ => Some((place("Pos")?, Vec::new())),
    }
}

/// The block an entity of the 3D view really is: Bedrock's item frame is one, and what is in it is that block's own data.
fn frame_block(edition: crate::world_picker::UiEdition, e: &mctk_nbt::Tag) -> Option<[i32; 3]> {
    let frame = e.as_compound().and_then(mctk_convert::view::java_entity_id).is_some_and(|id| id.ends_with("item_frame"));
    match e.get("block_pos") {
        Some(mctk_nbt::Tag::IntArray(p)) if frame && edition == crate::world_picker::UiEdition::Bedrock => <[i32; 3]>::try_from(p.as_slice()).ok(),
        _ => None,
    }
}

/// What deletes an entity of the 3D view: a rider (seen on its mount) goes through the mount at the bottom of its stack,
/// anything else by where it stands. (Nothing for a player, who is not in a chunk to be deleted from.)
fn delete_tool(edition: crate::world_picker::UiEdition, e: &mctk_nbt::Tag) -> Option<EditTool> {
    if e.get("MctkPlayer").is_some() {
        return None;
    }
    if let Some(b) = frame_block(edition, e) {
        return Some(EditTool::SetBlock(b, mctk_java::BlockState::air()));
    }
    if let Some((at, seats)) = saved_at(e).filter(|_| e.get("MctkMount").is_some()) {
        if let Some((last, parent)) = seats.split_last() {
            return Some(EditTool::Unmount { mount: at, path: parent.to_vec(), seat: Some(*last), delete: true });
        }
    }
    crate::map_view::tag_pos(e).map(EditTool::DeleteEntity)
}

/// The Delete key with a mob (item, minecart, cloud...) selected deletes it, as Delete in its menu does. (With the pointer over
/// the files on the left the key is for the file chosen there.)
fn delete_key(ui: &Ui, ws: &mut Workspace, status: &mut String) {
    let ctx = ui.ctx();
    if ws.map.esc_taken || ws.map.moving.is_some() || ws.map.pick_rider.is_some() || ctx.wants_keyboard_input() || crate::keys::capturing(ctx) || !crate::keys::pressed(ctx, Cmd::Delete) {
        return;
    }
    if ctx.pointer_latest_pos().is_some_and(|p| p.x < ui.max_rect().left()) {
        return;
    }
    let Some(tool) = ws.map.sel_entity.as_ref().and_then(|e| delete_tool(ws.edition, e)) else { return };
    ws.map.clear_selection();
    *status = match ws.run_edit(tool) {
        Ok(m) | Err(m) => m,
    };
}

/// Opens the NBT editor at exactly this entity of the 3D view, where everything about it can be changed: a player in its
/// own file; anything else in its chunk (with the changes made here, unsaved: see `Workspace::open_doc`), its own tag
/// selected with its options above.
pub(crate) fn edit_entity(ws: &mut Workspace, e: &mctk_nbt::Tag, status: &mut String) {
    if let Some(source) = player_source(ws.edition, e) {
        if let Err(m) = ws.open_doc(source) {
            *status = m;
        }
        return;
    }
    let Some((at, seats)) = saved_at(e) else { return };
    let chunk = ((at[0].floor() as i32).div_euclid(16), (at[2].floor() as i32).div_euclid(16));
    let source = ws.chunk_source(chunk.0, chunk.1);
    crate::editor::open_chunks(ws, &[chunk], status);
    // (That says why if the chunk did not open.)
    let Some(doc) = ws.active.and_then(|i| ws.docs.get_mut(i)).filter(|d| Some(&d.source) == source.as_ref()) else { return };
    // Bedrock's item frame is a block: what is in it is that block's own data.
    let block = match e.get("block_pos") {
        Some(mctk_nbt::Tag::IntArray(p)) if ws.edition == crate::world_picker::UiEdition::Bedrock => <[i32; 3]>::try_from(p.as_slice()).ok(),
        _ => None,
    };
    // (A painting hangs on a block too, but is an entity: what is not that block's own data is looked for among them.)
    let found = block.is_some_and(|b| doc.tree.reveal_block_entity(b)) || doc.tree.reveal_entity(e.as_compound(), at, &seats);
    if !found {
        *status = t!("workspace.it_was_not_found_there").into();
    }
}

/// Whether something stands at a place of the dimension shown, as the tools see it.
fn someone_at(ws: &crate::workspace::Workspace, at: [f64; 3]) -> bool {
    let dim = ws.map.dimension.clone();
    let (Ok(base), Ok(mut layer)) = (ws.edit_base(&dim), ws.map.edits.write()) else { return false };
    let ed = crate::edit::chunks::Editor { layer: &mut layer, base, dim, notes: Vec::new() };
    crate::edit::tools::standing_at(&ed, at).is_some()
}

/// Turns a player to face `yaw`: in the document of their own file (opened behind the Explorer
/// if it is not open), where it can be undone and saved, and on the map at once.
fn turn_player(ws: &mut crate::workspace::Workspace, e: &mctk_nbt::Tag, yaw: f32, stroke: bool) -> Result<(), String> {
    use mctk_nbt::{List, Tag, TagType};
    let source = player_source(ws.edition, e).ok_or_else(|| t!("explorer_ui.edit_player").to_string())?;
    let (active, show) = (ws.active, ws.show_explorer);
    ws.open_doc(source.clone())?;
    ws.active = active;
    ws.show_explorer = show;
    let i = ws.docs.iter().position(|d| d.source == source).ok_or_else(|| t!("explorer_ui.edit_player").to_string())?;
    let mut root = ws.docs[i].tree.root.tag.clone();
    // (A world's `level.dat` keeps its player under Data.)
    let holder = if root.get("Pos").is_some() {
        Some(&mut root)
    } else {
        match &mut root {
            Tag::Compound(c) => c.get_mut("Data").and_then(Tag::as_compound_mut).and_then(|d| d.get_mut("Player")),
            _ => None,
        }
    };
    let Some(Tag::Compound(p)) = holder else { return Ok(()) };
    let look = |i: usize| p.get("Rotation").and_then(Tag::as_list).and_then(|l| l.get(i)).and_then(Tag::as_f64).unwrap_or(0.0) as f32;
    let (before, pitch) = (look(0), look(1));
    let list = List::from_tags(TagType::Float, vec![Tag::Float(yaw), Tag::Float(pitch)]).map_err(|e| e.to_string())?;
    p.insert("Rotation".into(), Tag::List(list));
    // (Turned again with nothing done in between: one more step for Undo. A turn that goes on is the same one.)
    let had = ws.player_turn.as_ref().filter(|_| ws.turned_player() == Some(i)).map_or(0, |t| t.steps);
    let steps = if stroke { had.max(1) } else { had + 1 };
    ws.docs[i].tree.replace_tag(root, stroke);
    if let Some(at) = e.get("Pos").and_then(Tag::as_list).map(|l| l.iter().filter_map(Tag::as_f64).collect::<Vec<_>>()).filter(|v| v.len() == 3) {
        let at = [at[0], at[1], at[2]];
        if let (Some(from), Ok(mut l)) = (e.get("MctkPlayer").and_then(Tag::as_str), ws.map.edits.write()) {
            l.turns.insert(from.to_string(), (yaw, at));
        }
        ws.map.player_turned(at);
        // (A step of their own tab: the next Undo here is for it, not for what was done before.)
        if let Some(who) = e.get("MctkPlayer").and_then(Tag::as_str).filter(|_| before != yaw) {
            let tools = ws.map.edits.read().map_or(0, |l| l.generation);
            let doc = &ws.docs[i];
            ws.player_turn = Some(crate::workspace::PlayerTurn { doc: doc.uid, tree: doc.tree.generation, tools, who: who.to_string(), at, steps });
        }
    }
    Ok(())
}

/// "waterlogged" as "Waterlogged".
pub(crate) fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().collect::<String>() + c.as_str()).replace('_', " ")
}

/// The right-click menu in 3D. A block's: move it, set its states, make it another,
/// open its chunk, delete it. A mob's: edit it (all its options are in the NBT editor, which opens at it), move it, put
/// a rider on it or take one off, delete it. A player's: edit it.
fn view_menu(ui: &Ui, ws: &mut Workspace, resp: &egui::Response, status: &mut String) {
    use crate::map_view::MenuTarget;
    if resp.secondary_clicked() {
        // (No menu on letting go of the button the camera was flown with.)
        let menu = edits_blocks(ws) && !ws.map.flew;
        ws.map.menu_target = if menu { ws.map.pointed() } else { None };
        // The menu is for what is selected: a right-click selects what it is on (a block already
        // inside the box selected keeps the box).
        match ws.map.menu_target.clone() {
            Some(MenuTarget::Entity(e, _)) => {
                ws.map.sel_box = None;
                ws.map.sel_entity = Some(e);
                ws.map.selected.clear();
            }
            Some(MenuTarget::Block(p, ..)) => {
                // (The menu is for the block, or the box selected: the Biome tool's is of whole cells.)
                if ws.map.biome_tool() {
                    ws.map.put_tools_down();
                }
                let inside = ws.map.sel_box.is_some_and(|(lo, hi)| (0..3).all(|k| lo[k] <= p[k] && p[k] <= hi[k]));
                if !inside || ws.map.sel_entity.is_some() {
                    ws.map.sel_entity = None;
                    ws.map.sel_box = Some((p, p));
                    ws.map.box_changed();
                }
            }
            None => {}
        }
    }
    let Some(target) = ws.map.menu_target.clone() else { return };
    let edition = ws.edition;
    let mut tool: Option<EditTool> = None;
    let mut open: Option<(i32, i32)> = None;
    let mut start_move: Option<crate::map_view::MoveWhat> = None;
    let mut start_rider: Option<std::sync::Arc<mctk_nbt::Tag>> = None;
    let mut move_box = false;
    // A container whose inventory is to be opened (its block's position).
    let mut edit_inventory: Option<[i32; 3]> = None;
    // A mob or player to open in the NBT editor.
    let mut edit: Option<std::sync::Arc<mctk_nbt::Tag>> = None;
    ctx_menu::context(ui, resp, |ui, cx| {
        ctx_menu::widen(ui, 220.0);
        let title = |ui: &mut Ui, t: String| {
            ui.label(egui::RichText::new(t).color(theme::text_muted()));
        };
        match &target {
            // A lingering cloud is not a mob: it moves and goes, and its settings are in the toolbar.
            MenuTarget::Entity(e, pos) if crate::cloud::is_cloud(e) => {
                title(ui, t!("explorer_ui.potion_cloud").into());
                if ctx_menu::item(ui, Icon::ArrowRight, t!("common.move"), "", true) {
                    start_move = Some(crate::map_view::MoveWhat::Entity(e.clone()));
                }
                if ctx_menu::item(ui, Icon::Folder, t!("explorer_ui.open_chunk"), "", true) {
                    open = Some(((pos[0].floor() as i32).div_euclid(16), (pos[2].floor() as i32).div_euclid(16)));
                }
                ctx_menu::separator(ui);
                if ctx_menu::item(ui, Icon::MobRemove, t!("common.delete"), t!("common.del"), true) {
                    tool = Some(EditTool::DeleteEntity(*pos));
                }
            }
            // A player is not in any chunk: it is shown where it was saved, and changed in its own file.
            MenuTarget::Entity(e, _) if e.get("MctkPlayer").is_some() => {
                title(ui, crate::item_picker::display_name("minecraft:player"));
                if ctx_menu::item(ui, Icon::User, edit_label(e), "", true) {
                    edit = Some(e.clone());
                }
            }
            MenuTarget::Entity(e, pos) => {
                let none = mctk_nbt::Compound::new();
                let c = e.as_compound().unwrap_or(&none);
                let id = mctk_convert::view::java_entity_id(c).unwrap_or_default();
                let kind = crate::item_picker::display_name(&id);
                title(ui, crate::naming::mob_name(c).map_or(kind.clone(), |n| format!("{n} ({kind})")));
                // All that can be set about it is in the NBT editor, which opens at it.
                if ctx_menu::painted(ui, edit_label(e), "", true, ctx_menu::item_icon(&crate::nbt_view::entity_icon(c))) {
                    edit = Some(e.clone());
                }
                // (Bedrock's item frame is a block, and one Java has no equal of: it is deleted as one. Nothing rides it.)
                if frame_block(edition, e).is_some() {
                    ctx_menu::separator(ui);
                    if ctx_menu::item(ui, Icon::Trash, t!("common.delete"), t!("common.del"), true) {
                        tool = delete_tool(edition, e);
                    }
                    return;
                }
                // A rider (seen on its mount) is moved and removed through the mount at the bottom of its stack: where
                // that stands, and the seats that lead from it to this rider (as deep as the stack goes).
                let on_mount = c.contains_key("MctkMount");
                let (at, rpath) = saved_at(e).filter(|_| on_mount).unwrap_or((*pos, Vec::new()));
                let editable = !on_mount || !rpath.is_empty();
                if on_mount {
                    if let Some((last, parent)) = rpath.split_last() {
                        if ctx_menu::item(ui, Icon::ArrowRight, t!("common.unmount"), "", true) {
                            tool = Some(EditTool::Unmount { mount: at, path: parent.to_vec(), seat: Some(*last), delete: false });
                        }
                    }
                } else if ctx_menu::item(ui, Icon::ArrowRight, t!("common.move"), "", true) {
                    start_move = Some(crate::map_view::MoveWhat::Entity(e.clone()));
                }
                if editable {
                    let riders = ["Passengers", "LinksTag"].iter().filter_map(|k| c.get(*k).and_then(mctk_nbt::Tag::as_list)).map(|l| l.len()).sum::<usize>() + usize::from(c.contains_key("Riding"));
                    if riders > 0 && ctx_menu::item(ui, Icon::ArrowRight, if riders > 1 { t!("explorer_ui.unmount_riders") } else { t!("explorer_ui.unmount_rider") }, "", true) {
                        tool = Some(EditTool::Unmount { mount: at, path: rpath.clone(), seat: None, delete: false });
                    }
                    // (A seat holds one rider: two in a boat or on a camel.) A rider can carry one too.
                    if riders < crate::gpu_world::seats(&id) {
                        // A new mob of the kind picked, riding this one; or (first in the list) one
                        // already in the world.
                        let mut pick_one = false;
                        let got = ctx_menu::submenu_wide(ui, cx, Icon::Plus, t!("explorer_ui.add_rider"), crate::item_picker::WIDTH, crate::item_picker::HEIGHT + 40.0, |ui| {
                            // (The header is as wide as the list under it.)
                            let old = ctx_menu::set_row_width(ui.ctx(), crate::item_picker::WIDTH);
                            if ctx_menu::item(ui, Icon::ArrowRight, t!("explorer_ui.pick_a_rider_in_the_world"), "", true) {
                                pick_one = true;
                            }
                            ctx_menu::separator(ui);
                            ctx_menu::set_row_width(ui.ctx(), old);
                            crate::item_picker::show_mobs(ui, None)
                        });
                        if let Some(m) = got {
                            tool = Some(if on_mount {
                                EditTool::Change { at, path: rpath.clone(), change: crate::workspace::EntityChange::AddRider(m) }
                            } else {
                                EditTool::Ride(*pos, m)
                            });
                        }
                        if pick_one {
                            start_rider = Some(e.clone());
                        }
                    }
                    ctx_menu::separator(ui);
                    if ctx_menu::item(ui, Icon::MobRemove, t!("common.delete"), t!("common.del"), true) {
                        tool = delete_tool(edition, e);
                    }
                }
            }
            MenuTarget::Block(p, name, props) => {
                title(ui, t!("explorer_ui.at_2", value = crate::item_picker::display_name(name), value2 = p[0], value3 = p[1], value4 = p[2]));
                // (A block saved with no state is in its usual one: that is what is shown.)
                let full = crate::edit::states::full_properties(name, props);
                let prop = |k: &str| full.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone());
                // One block follows the pointer; a box of several is placed like a paste (turn with
                // R, mirror with M, nudge with the arrows) and cleared from where it was.
                let single = ws.map.sel_box.is_none_or(|(lo, hi)| lo == hi);
                if ctx_menu::item(ui, Icon::ArrowRight, t!("common.move"), "", true) {
                    if single {
                        start_move = Some(crate::map_view::MoveWhat::Block(*p));
                    } else {
                        move_box = true;
                    }
                }
                // What the block holds in its block entity: a beacon's powers, a container's lock.
                let held = if single {
                    ws.map.block_entity_at(*p).as_ref().and_then(|b| b.as_compound().cloned()).or_else(|| {
                        // A beacon or container put down here has no block entity yet: an empty one is
                        // shown, and made when something is set (Java worlds).
                        if ws.edition == crate::world_picker::UiEdition::Bedrock {
                            return (name.trim_start_matches("minecraft:") == "beacon").then(|| crate::mob_edit::new_bedrock_beacon(*p));
                        }
                        if ws.edition != crate::world_picker::UiEdition::Java {
                            return None;
                        }
                        let bare = name.trim_start_matches("minecraft:");
                        let id = if bare.ends_with("shulker_box") { "shulker_box" } else { bare };
                        let mut be = mctk_nbt::Compound::new();
                        be.insert("id".into(), mctk_nbt::Tag::String(format!("minecraft:{id}")));
                        (crate::mob_edit::is_beacon(&be) || crate::mob_edit::lockable(&be)).then_some(be)
                    })
                } else {
                    None
                };
                if let Some(c) = &held {
                    use crate::mob_edit::MobEdit;
                    let mut any = false;
                    if crate::mob_edit::is_beacon(c) {
                        any = true;
                        if let Some(edit) = beacon_submenu(ui, cx, c) {
                            tool = Some(EditTool::BlockEntity(*p, edit));
                        }
                    }
                    // A container with items in it: its inventory, as the game's screen shows it.
                    if matches!(c.get("Items"), Some(mctk_nbt::Tag::List(_))) && ctx_menu::painted(ui, t!("common.edit_inventory"), "", true, ctx_menu::item_icon("chest")) {
                        edit_inventory = Some(*p);
                    }
                    if crate::mob_edit::lockable(c) {
                        any = true;
                        if let Some(key) = lock_menu(ui, cx, &crate::mob_edit::lock(c)) {
                            tool = Some(EditTool::BlockEntity(*p, MobEdit::Lock(key)));
                        }
                    }
                    if any {
                        ctx_menu::separator(ui);
                    }
                }
                // A group is turned as one (here, and by the handle under it).
                if !single {
                    let turn = ctx_menu::submenu(ui, cx, Icon::Refresh, t!("common.turn"), |ui| {
                        let mut pick = None;
                        for (label, n) in [(t!("explorer_ui.90_clockwise"), 1u8), ("180\u{b0}", 2), (t!("explorer_ui.90_counter_clockwise"), 3)] {
                            if ctx_menu::item(ui, Icon::Refresh, label, "", true) {
                                pick = Some(n);
                            }
                        }
                        pick
                    });
                    if let (Some(n), Some(from)) = (turn, ws.map.sel_box) {
                        tool = Some(EditTool::TurnBox { from, turns: n, stroke: false });
                    }
                }
                // The block's states, one list of values each: what only commands change in the
                // game (a fence's sides, a stair's shape, a door's hinge...).
                let states = crate::edit::states::properties(name);
                if !states.is_empty() {
                    ctx_menu::separator(ui);
                }
                for (key, values) in states {
                    let now = prop(key);
                    let shown = now.as_deref().unwrap_or("?");
                    let label = format!("{}: {shown}", capitalized(key));
                    let got = ctx_menu::submenu(ui, cx, Icon::Rename, &label, |ui| {
                        let mut pick = None;
                        for v in values {
                            let current = now.as_deref() == Some(v.as_str());
                            let on = |p: &egui::Painter, r: Rect, ink: egui::Color32| {
                                if current {
                                    crate::icons::paint(p, r, Icon::Check, ink);
                                }
                            };
                            if ctx_menu::painted(ui, v, "", true, on) {
                                pick = Some((key.clone(), v.clone()));
                            }
                        }
                        pick
                    });
                    if let Some(kv) = got {
                        // (Of a group: every block of it that has the property.)
                        tool = Some(match ws.map.sel_box {
                            Some(bounds) if !single => EditTool::BoxProps { bounds, props: vec![kv] },
                            _ => EditTool::BlockProps(*p, vec![kv]),
                        });
                    }
                }
                if !states.is_empty() {
                    ctx_menu::separator(ui);
                }
                let got = ctx_menu::submenu(ui, cx, Icon::Rename, t!("explorer_ui.change_to"), |ui| crate::item_picker::show_blocks(ui, name));
                if let Some(b) = got {
                    tool = Some(EditTool::SetBlock(*p, crate::edit::states::default_state(&b)));
                }
                if ctx_menu::item(ui, Icon::Folder, t!("explorer_ui.open_chunk"), "", true) {
                    open = Some((p[0].div_euclid(16), p[2].div_euclid(16)));
                }
                ctx_menu::separator(ui);
                if ctx_menu::item(ui, Icon::Trash, t!("common.delete"), t!("explorer_ui.make_it_air"), true) {
                    tool = Some(EditTool::SetBlock(*p, mctk_java::BlockState::air()));
                }
            }
        }
    });
    if let Some(w) = start_move {
        ws.map.start_move(w);
    }
    if let Some(m) = start_rider {
        ws.map.start_pick_rider(m);
    }
    if move_box {
        // (The copy it places is made now: Paste's own copy is replaced.)
        let from = ws.map.sel_box;
        match ws.copy_box(false) {
            Ok(_) => {
                ws.map.put_tools_down();
                ws.map.paste = Some(crate::map_view::PasteMode { move_from: from, ..Default::default() });
                *status = t!("explorer_ui.click_where_to_put_it_r_turns_m_mirrors").into();
            }
            Err(m) => *status = m,
        }
    }
    if let Some(t) = tool {
        // (What is deleted is not selected any more: Bedrock's item frame, which goes as the block it is, and a rider, too.)
        let gone = match &t {
            EditTool::DeleteEntity(_) | EditTool::Unmount { delete: true, .. } => true,
            EditTool::SetBlock(..) => ws.map.sel_entity.is_some(),
            _ => false,
        };
        if gone {
            ws.map.sel_entity = None;
        }
        // A group that was turned from the menu is where it ended up, selected (or where it was, if it could not be).
        let group = match &t {
            EditTool::TurnBox { from, turns, .. } => Some((*from, *turns)),
            _ => None,
        };
        // A rider taken off its mount stands beside it, and is picked up to be put somewhere.
        let freed = match &t {
            EditTool::Unmount { mount, delete: false, seat: Some(_), .. } => ws.map.sel_entity.as_ref().and_then(|s| s.as_compound().cloned()).map(|mut c| {
                for k in ["MctkMount", "MctkSeat", "MctkDepth", "MctkRoot", "MctkPath"] {
                    c.shift_remove(k);
                }
                crate::edit::tools::set_entity_pos(&mut c, [mount[0] + 1.5, mount[1], mount[2]]);
                c
            }),
            _ => None,
        };
        let said = ws.run_edit(t);
        if let Some((from, turns)) = group {
            ws.map.box_turned(from, turns, said.is_ok());
        }
        if let (Some(mut c), true) = (freed, said.as_ref().is_ok_and(|m| m.as_str() != t!("workspace.no_rider_was_found_there"))) {
            // (With no chunk stored beside its mount it was set down where that stands.)
            if let Some(p) = crate::edit::tools::entity_pos(&c).filter(|p| !someone_at(ws, *p)) {
                crate::edit::tools::set_entity_pos(&mut c, [p[0] - 1.5, p[1], p[2]]);
            }
            let tag = std::sync::Arc::new(mctk_nbt::Tag::Compound(c));
            ws.map.sel_entity = Some(tag.clone());
            ws.map.start_move(crate::map_view::MoveWhat::Entity(tag));
        }
        *status = match said {
            Ok(m) | Err(m) => m,
        };
    }
    if let Some(e) = edit {
        edit_entity(ws, &e, status);
    }
    if let Some(c) = open {
        crate::editor::open_chunks(ws, &[c], status);
    }
    // Its chunk opens (the changes made here saved first), then the inventory in it.
    if let Some(p) = edit_inventory {
        crate::editor::open_chunks(ws, &[(p[0].div_euclid(16), p[2].div_euclid(16))], status);
        let opened = ws.active.and_then(|i| ws.docs.get_mut(i)).is_some_and(|d| d.tree.open_block_inventory(p));
        if !opened {
            *status = t!("explorer_ui.that_blocks_inventory_could_not_be_opened").into();
        }
    }
}

/// Whether a dialog is open over the view: the keys are its own then (Enter answers it, Esc closes it).
fn dialog_open(ctx: &egui::Context) -> bool {
    ctx.memory(|m| m.top_modal_layer().is_some())
}

/// The tools asked for with their keys: the ones to do now, and the one whose menu to open.
fn key_acts(ui: &Ui, ws: &Workspace) -> (Vec<Act>, Option<Act>) {
    let (mut acts, mut menu) = (Vec::new(), None);
    let ctx = ui.ctx();
    // (Nor while a menu or a dialog is open: Enter answers that.)
    if ws.map.task == Task::Prune || ws.map.esc_taken || ctx.wants_keyboard_input() || crate::keys::capturing(ctx) || dialog_open(ctx) {
        return (acts, menu);
    }
    let tools = tools(ws);
    // (Ctrl+C, X and V arrive as the clipboard's own events.)
    let (copy, cut, paste) = ctx.input(|i| {
        let has = |f: fn(&egui::Event) -> bool| i.events.iter().any(f);
        (has(|e| matches!(e, egui::Event::Copy)), has(|e| matches!(e, egui::Event::Cut)), has(|e| matches!(e, egui::Event::Paste(_))))
    });
    // (Held down it counts once: a copy's mobs would be pasted again and again. Nor does a tool that waits for 3D do
    // anything.)
    if edits_blocks(ws) && crate::keys::pressed_once(ctx, Cmd::Confirm) {
        acts.push(Act::Go);
    }
    for t in tools.iter().flatten().filter(|t| t.enabled) {
        let asked = match t.act {
            Act::Copy => copy,
            Act::Cut => cut,
            Act::Paste => paste,
            _ => tool_key(&t.act).is_some_and(|c| crate::keys::pressed(ctx, c)),
        };
        if !asked {
            continue;
        }
        match t.act {
            Act::Import => menu = Some(t.act),
            a => acts.push(a),
        }
    }
    // (The system gives a paste only when its clipboard holds text, so a copy puts some there.)
    if acts.iter().any(|a| matches!(a, Act::Copy | Act::Cut)) {
        ctx.copy_text("MCToolKit selection".to_string());
    }
    (acts, menu)
}

/// What a click does now, for the status bar.
fn click_hint(ws: &Workspace) -> &'static str {
    if ws.map.task == Task::Prune {
        return t!("explorer_ui.draw_shapes_with_the_tools_on_the_left_to");
    }
    if let Some(hint) = crate::grf_boxes::hint(ws) {
        return hint;
    }
    if !edits_blocks(ws) {
        return t!("explorer_ui.zoom_in_to_edit_blocks_or_click_chunks_to");
    }
    match mode(ws) {
        Act::Brush => t!("explorer_ui.click_paints_alt_drag_paints_along_esc"),
        Act::Cloud => t!("explorer_ui.click_places_the_cloud_esc_stops"),
        Act::Place => t!("explorer_ui.click_places_it_esc_stops"),
        Act::Paste => t!("explorer_ui.click_pastes_r_turns_m_mirrors_esc_stops"),
        Act::BoxSelect | Act::Fill | Act::Replace | Act::Biome => ws.map.box_hint().unwrap_or(t!("explorer_ui.drag_a_handle_to_size_the_box_arrow_keys")),
        _ => ws.map.box_hint().unwrap_or(t!("explorer_ui.click_a_block_or_mob_to_select_it")),
    }
}

/// The status bar: what is under the pointer on the left; what is selected (a box in 3D, where it shows) and
/// what a click does on the right.
fn status_bar(ui: &Ui, ws: &Workspace, r: Rect) {
    let p = ui.painter_at(r);
    p.rect_filled(r, 0.0, theme::deep());
    let font = theme::regular(12.5 * theme::ui_scale());
    let line = Rect::from_center_size(r.center(), vec2(r.width(), ui.fonts(|f| f.row_height(&font))));
    crate::season::below(&p, r, line);
    let chosen = match (ws.map.sel_box.filter(|_| edits_blocks(ws)), ws.map.selected.len()) {
        _ if ws.map.task == Task::Prune => String::new(),
        (Some((lo, hi)), _) => t!("explorer_ui.selection", value = hi[0] - lo[0] + 1, value2 = hi[1] - lo[1] + 1, value3 = hi[2] - lo[2] + 1),
        (None, 0) => String::new(),
        (None, 1) => t!("explorer_ui.1_chunk_selected").to_string(),
        (None, n) => t!("explorer_ui.chunks_selected", n = n),
    };
    let right = widgets::elide(ui, &format!("{chosen}{}", click_hint(ws)), &font, (r.width() * 0.62).max(0.0));
    let used = p.text(pos2(r.right() - 10.0, r.center().y), egui::Align2::RIGHT_CENTER, right, font.clone(), theme::text_muted());
    let left = widgets::elide(ui, ws.map.info.as_deref().unwrap_or(""), &font, (used.left() - r.left() - 30.0).max(0.0));
    p.text(pos2(r.left() + 10.0, r.center().y), egui::Align2::LEFT_CENTER, left, font, theme::text());
}

/// The panel on the right: the name of the tool in hand and its settings (or those of what is
/// selected), and under them the button that does what the tool is for.
fn properties(ui: &mut Ui, ws: &mut Workspace, r: Rect, name: &str, status: &mut String) {
    // (Nothing fits in a window of hardly any size, as one is while it is minimized.)
    if r.width() <= 100.0 {
        return;
    }
    let mut inner = r.shrink2(vec2(10.0, 8.0));
    let blocks = edits_blocks(ws);
    let mut asked = None;
    // The tool's main button stays at the foot, over what it puts in, however long its settings are.
    let go = (blocks && crate::tool_panel::has_go(ws) && inner.height() > crate::tool_panel::GO + 60.0).then(|| {
        let go = Rect::from_min_max(pos2(inner.left(), inner.bottom() - crate::tool_panel::GO), inner.max);
        inner.max.y = go.top() - 6.0;
        go
    });
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    child.set_clip_rect(inner);
    egui::ScrollArea::vertical().id_salt("explorer-properties").auto_shrink(false).show(&mut child, |ui| {
        ui.set_width(inner.width() - 6.0);
        let closes = mode(ws) != Act::Select && (blocks || ws.grf_boxes.tool.is_some());
        if crate::tool_panel::title(ui, ws, name, closes) {
            asked = Some(Act::Done);
        }
        ui.add_space(4.0);
        if crate::grf_boxes::panel(ui, ws, status) {
            return;
        }
        if blocks && mode(ws) == Act::Select && ws.map.sel_entity.is_some() {
            ui.horizontal_wrapped(|ui| context_row(ui, ws, true, status));
        } else if blocks {
            asked = asked.or(crate::tool_panel::settings(ui, ws));
        } else {
            let text = match ws.map.selected.len() {
                0 => t!("explorer_ui.zoom_in_to_edit_blocks_or_click_chunks_to_2").to_string(),
                1 => t!("explorer_ui.1_chunk_selected_2").to_string(),
                n => t!("explorer_ui.chunks_selected_2", n = n),
            };
            ui.add(egui::Label::new(egui::RichText::new(text).color(theme::text_muted())).wrap());
        }
    });
    if go.is_some_and(|go| crate::tool_panel::go_button(ui, ws, go)) {
        asked = Some(Act::Go);
    }
    if let Some(a) = asked {
        // (A copy by its button: see key_acts.)
        if matches!(a, Act::Copy | Act::Cut) {
            ui.ctx().copy_text("MCToolKit selection".to_string());
        }
        run(ws, a, status);
    }
}

/// The Prune tab's side of the panel: the shapes that pick chunks, their settings, and Prune,
/// which deletes them (one step to undo, written on Save).
fn prune_panel(ui: &mut Ui, ws: &mut Workspace, prune: &mut crate::pruner::PruneTools, r: Rect, status: &mut String) {
    let bedrock = ws.edition == crate::world_picker::UiEdition::Bedrock;
    prune.read_chunks(ui.ctx(), ws);
    let inner = r.shrink2(vec2(10.0, 8.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    child.set_clip_rect(r);
    let ui = &mut child;
    ui.label(egui::RichText::new(t!("common.prune")).font(theme::bold(16.0 * theme::ui_scale())).color(theme::strong()));
    // Bedrock only: the database written again, compacted, when the world is saved.
    if bedrock {
        ui.checkbox(&mut ws.optimize_on_save, t!("explorer_ui.optimize_on_save")).on_hover_text(t!("explorer_ui.when_the_world_is_saved_write_its"));
    }
    ui.add_space(4.0);
    let pressed = prune.tool_panel(ui, inner, bedrock);
    if pressed {
        match prune.picked_chunks(bedrock) {
            None => *status = t!("explorer_ui.still_reading_the_worlds_chunks_try_again").into(),
            Some(v) if v.is_empty() => *status = t!("explorer_ui.draw_a_shape_over_the_chunks_to_delete").into(),
            Some(v) => {
                let n = v.len();
                let picked = std::mem::replace(&mut ws.map.selected, v);
                match ws.run_edit(EditTool::DeleteChunks) {
                    Ok(_) => {
                        *status = tn!("explorer_ui.pruned_chunks", n, n = n);
                        prune.clear_layers();
                        ws.map.selected.clear();
                    }
                    Err(e) => {
                        ws.map.selected = picked;
                        *status = e;
                    }
                }
            }
        }
    }
    let note = prune.take_status();
    if !note.is_empty() {
        *status = note;
    }
}

/// The World Explorer: its toolbars and the map.
pub fn show(ui: &mut Ui, ws: &mut Workspace, status: &mut String, prune: &mut crate::pruner::PruneTools) {
    crate::lap!("explorer show");
    // Esc pressed to leave a text field, a menu, a list or a dialog is not for the tool in hand. (The field has let go
    // of the keyboard by now, so what matters is whether one had it as the last frame ended.)
    let typing_id = egui::Id::new("explorer-was-typing");
    drop_lost_popup(ui.ctx());
    // (So with a menu: one of the panel on the left is closed there, before this is drawn.)
    let menu_id = egui::Id::new("explorer-menu-was-open");
    let any_menu = |ctx: &egui::Context| ctx_menu::any_open(ctx) || ctx.memory(|m| m.any_popup_open());
    let open = any_menu(ui.ctx()) || ui.ctx().data(|d| d.get_temp(menu_id)).unwrap_or(false);
    ws.map.esc_taken = ui.ctx().data(|d| d.get_temp(typing_id)).unwrap_or(false) || open || dialog_open(ui.ctx());
    // Nor is a press that closes one, with the click it ends in.
    let press_id = egui::Id::new("explorer-press-closes-menu");
    if ui.input(|i| i.pointer.any_pressed()) {
        ui.ctx().data_mut(|d| d.insert_temp(press_id, open));
    }
    ws.map.click_taken = ui.ctx().data(|d| d.get_temp(press_id)).unwrap_or(false);
    // The sky follows the biome the camera is in.
    ws.update_sky_biome();
    ws.read_map_biomes(ui.ctx());
    let full = ui.max_rect();
    let k = theme::ui_scale();
    let row_h = 40.0;
    let close_w = 44.0;
    let gap = 10.0;
    let (mut acts, menu) = key_acts(ui, ws);
    let edit = ws.map.task != Task::Prune;
    let bar = Rect::from_min_max(full.min, pos2(full.right(), (full.top() + row_h).min(full.bottom())));
    let foot = Rect::from_min_max(pos2(full.left(), (full.bottom() - 24.0 * k).max(bar.bottom())), full.max);
    ui.painter().rect_filled(bar, 0.0, theme::bg());
    crate::season::behind(ui.painter(), bar, Rect::NOTHING, 1.0);

    // The tabs: Edit or Prune, and after it which camera Edit uses.
    let avail = (full.width() - 16.0 - close_w).max(0.0);
    let tabs = Rect::from_min_size(pos2(full.left() + 8.0, full.top() + 4.0), vec2((170.0 * k).min(avail * 0.45), row_h - 8.0));
    let mut page = usize::from(!edit);
    let mut tabs_ui = ui.new_child(egui::UiBuilder::new().max_rect(tabs));
    if widgets::segmented(&mut tabs_ui, &mut page, &[t!("explorer_ui.edit"), t!("common.prune")], tabs.width(), true) {
        ws.map.set_task(if page == 1 { Task::Prune } else { Task::Edit });
    }
    if edit {
        ui.painter().text(pos2(tabs.right() + gap + 2.0, tabs.center().y), egui::Align2::CENTER_CENTER, "\u{203a}", theme::regular(20.0 * k), theme::text_dim());
        let sub = Rect::from_min_size(pos2(tabs.right() + gap * 2.0 + 4.0, tabs.top()), vec2((200.0 * k).min((avail - tabs.width() - gap * 2.0 - 4.0).max(0.0)), tabs.height()));
        let mut camera = usize::from(ws.map.task == Task::FreeCam);
        let mut sub_ui = ui.new_child(egui::UiBuilder::new().max_rect(sub));
        if widgets::segmented(&mut sub_ui, &mut camera, &[t!("explorer_ui.fixed_cam"), t!("explorer_ui.free_cam")], sub.width(), true) {
            ws.map.set_task(if camera == 1 { Task::FreeCam } else { Task::Edit });
        }
    }

    // The tool rail and the properties panel (Edit only). Their widths stay put between the flat
    // map and the blocks, so zooming does not shift the map.
    let edit = ws.map.task != Task::Prune;
    let (top, bottom) = (bar.bottom(), foot.top());
    let button_w = 36.0 * k;
    // (Two columns where one would not show every tool there is, and the lines between the groups.)
    let every = block_tools(ws);
    let long = every.iter().map(Vec::len).sum::<usize>() as f32 * (32.0 * k + 4.0) + every.len().saturating_sub(1) as f32 * 12.0;
    let columns = if long > bottom - top { 2.0 } else { 1.0 };
    let tools_w = columns * button_w + (columns - 1.0) * 4.0;
    let rail_w = if edit { (tools_w + 12.0).min(full.width() * 0.25) } else { 0.0 };
    // (Both tabs have the panel; in a small window it keeps room enough for its settings.)
    let panel_w = (240.0 * k).min(full.width() * 0.32).max((200.0 * k).min(full.width() * 0.42));
    let body = Rect::from_min_max(pos2(full.left() + rail_w, top), pos2(full.right() - panel_w, bottom.max(top)));
    if edit {
        let rail = Rect::from_min_max(pos2(full.left(), top), pos2(body.left(), bottom));
        ui.painter().rect_filled(rail, 0.0, theme::deep());
        crate::season::behind(ui.painter(), rail, Rect::NOTHING, 1.0);
        let inner = Rect::from_min_max(pos2(rail.left() + 6.0, rail.top() + 6.0), pos2(rail.left() + 6.0 + tools_w, rail.bottom()));
        let groups = tools(ws);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        child.set_clip_rect(rail);
        egui::ScrollArea::vertical()
            .id_salt("explorer-rail")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .auto_shrink(false)
            .show(&mut child, |ui| {
                ui.set_width(tools_w);
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                for (i, g) in groups.iter().enumerate() {
                    if i > 0 {
                        ui.separator();
                    }
                    ui.horizontal_wrapped(|ui| {
                        for t in g {
                            if let Some(a) = tool_ui(ui, ws, t, menu == Some(t.act)) {
                                // (A copy by its button: see key_acts.)
                                if matches!(a, Act::Copy | Act::Cut) {
                                    ui.ctx().copy_text("MCToolKit selection".to_string());
                                }
                                acts.push(a);
                            }
                        }
                    });
                }
            });
    }
    if edit && edits_blocks(ws) {
        ws.learn_shape();
        if ws.grf_boxes.tool.is_none() && !ui.ctx().wants_keyboard_input() && !crate::keys::capturing(ui.ctx()) && !dialog_open(ui.ctx()) && crate::keys::pressed(ui.ctx(), Cmd::ToolPick) {
            ws.map.pick_request = true;
        }
    }
    // (An open list or colour picker of the tool put down goes with it.)
    if !acts.is_empty() {
        ui.ctx().memory_mut(|m| m.close_popup());
    }
    for a in acts {
        run(ws, a, status);
    }
    if edits_blocks(ws) {
        delete_key(ui, ws, status);
    }
    // A biome set on a big box goes on a few chunks each frame.
    if let Some(Ok(said) | Err(said)) = ws.run_biome_job(std::time::Duration::from_millis(12)) {
        *status = said;
    }
    if ws.biome_progress().is_some() {
        ui.ctx().request_repaint();
    }
    let mut panel = Rect::from_min_max(pos2(body.right(), top), pos2(full.right(), bottom));
    ui.painter().rect_filled(panel, 0.0, theme::deep());
    crate::season::behind(ui.painter(), panel, panel, 1.0);
    // The view's buttons at its foot (over the map only when there is no room).
    let width = panel.width() - 20.0;
    let dock_h = ((width - 16.0) / 5.0).min(36.0) + 6.0 + 30.0 * (width / 220.0).clamp(0.8, 1.0);
    let dock = Rect::from_min_max(pos2(panel.left() + 10.0, panel.bottom() - 8.0 - dock_h), panel.max - vec2(10.0, 8.0));
    ws.map.dock = (dock.top() > panel.top() + 120.0).then_some(dock);
    if ws.map.dock.is_some() {
        ui.painter().line_segment([pos2(dock.left(), dock.top() - 7.0), pos2(dock.right(), dock.top() - 7.0)], egui::Stroke::new(1.0_f32, theme::border()));
        // (Lifted off the panel's own dark, which is the buttons' color: else they have no shape.)
        ui.painter().rect_filled(dock.expand(4.0), theme::radius(6), theme::bg());
        crate::season::on_card(ui.painter(), dock.expand(4.0), 4);
        panel.max.y = dock.top() - 10.0;
    }
    // (The wheel over a panel folded out of those buttons is that panel's, not the lists' under it, which are drawn first.)
    let held = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| ws.map.folded_over(p)).then(|| ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta)));
    if edit {
        // What the tool puts in: a block of its own like the view's buttons, in the same place for
        // every tool. (The game rules' boxes put nothing in.)
        let picker = (edits_blocks(ws) && ws.grf_boxes.tool.is_none() && panel.height() > 150.0).then(|| {
            let bottom = panel.bottom() - if ws.map.dock.is_some() { 7.0 } else { 10.0 };
            let r = Rect::from_min_max(pos2(panel.left() + 10.0, bottom - crate::tool_picker::height(panel.height() - 16.0)), pos2(panel.right() - 10.0, bottom));
            ui.painter().line_segment([pos2(r.left(), r.top() - 8.0), pos2(r.right(), r.top() - 8.0)], egui::Stroke::new(1.0_f32, theme::border()));
            ui.painter().rect_filled(r.expand(4.0), theme::radius(6), theme::bg());
            crate::season::on_card(ui.painter(), r.expand(4.0), 5);
            panel.max.y = r.top() - 9.0;
            r
        });
        let none = if edits_blocks(ws) { t!("common.select") } else { t!("explorer_ui.chunks") };
        let name = tools(ws).iter().flatten().find(|t| t.on).map_or(none, |t| t.name);
        properties(ui, ws, panel, name, status);
        if let Some(r) = picker {
            crate::tool_picker::show(ui, ws, r, status);
        }
    } else {
        prune_panel(ui, ws, prune, panel, status);
    }
    run_view_requests(ws, status);
    let cr = Rect::from_center_size(pos2(full.right() - 20.0, full.top() + row_h / 2.0), Vec2::splat(28.0));
    if crate::editor::close_button(ui, cr, ui.id().with("explorer-close")).clicked() {
        ws.show_explorer = false;
    }
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body));
    // (A shape tool is the Prune tab's: put down with it, so clicks pick again.)
    if ws.map.task != Task::Prune {
        prune.drop_tool();
    }
    // A Prune shape tool chosen (on the left) has the map's clicks; the shapes are drawn on the
    // flat map (only when there are any: they animate).
    ws.map.selectable = ws.map.task != Task::Prune;
    // The flat map and Top-down stay north-up (as the Pruner's); only 3D turns, and its turn
    // unwinds on the way back down.
    ws.map.can_rotate = false;
    // (A drag that starts on a shape's dot is the dot's, not the map's.)
    let on_dot = ws.map.hide_hover && ws.map.task == Task::Prune;
    let shown = ws.map.task != Task::Prune;
    {
        crate::lap!("grf sync");
        crate::grf_boxes::sync(&child, ws, shown);
    }
    let frame = ws.map.show_map(&mut child, prune.map_pans() && !on_dot);
    if ws.map.task == Task::Prune && !frame.street && prune.has_shapes() {
        prune.overlay(&mut child, ws, &frame);
    } else {
        ws.map.hide_hover = false;
    }
    {
        crate::lap!("view menu");
        view_menu(&child, ws, &frame.response, status);
    }
    {
        crate::lap!("show chrome");
        if let Some(wheel) = held {
            ui.input_mut(|i| i.smooth_scroll_delta = wheel);
        }
        ws.map.show_chrome(&mut child, &frame);
    }
    {
        crate::lap!("status bar");
        status_bar(ui, ws, foot);
    }
    let (typing, menu) = (ui.ctx().wants_keyboard_input(), any_menu(ui.ctx()));
    ui.ctx().data_mut(|d| {
        d.insert_temp(typing_id, typing);
        d.insert_temp(menu_id, menu);
    });
}

/// Lets go of a list or colour picker that is not drawn any more. egui closes one only while it draws it: one whose page or
/// tool was left by the very click that should have closed it would count as open for ever, and every click and key on the
/// map would be taken for closing it.
fn drop_lost_popup(ctx: &egui::Context) {
    if !ctx.memory(|m| m.areas().visible_layer_ids().iter().any(|l| l.order == egui::Order::Foreground)) {
        ctx.memory_mut(|m| m.close_popup());
    }
}

/// For development (MCTK_DEV_TOOL): takes up a tool as its button does, and sets it up, as in
/// `fill;blocks=stone,dirt`, `replace;from=stone;blocks=glass`, `biome;biome=desert;full=1`,
/// `brush;radius=4;at=8,70,8`, `place;pick=mob:minecraft:pig;at=8,70,8`, `paste;at=20,70,8`. `at` is the
/// block where the pointer would be (there is none in a picture).
pub fn dev_tool(ws: &mut Workspace, spec: &str) {
    let mut parts = spec.split(';');
    let tool = match parts.next().unwrap_or("") {
        "box" => Act::BoxSelect,
        "fill" => Act::Fill,
        "replace" => Act::Replace,
        "biome" => Act::Biome,
        "brush" => Act::Brush,
        "place" => Act::Place,
        "paste" => Act::Paste,
        "cloud" => Act::Cloud,
        // (The tools for the game rules' boxes are set up by `grf_boxes::dev_tool`.)
        "rules" | "glide" => return,
        _ => Act::Select,
    };
    if tool == Act::Paste {
        let r = ws.copy_box(false);
        eprintln!("dev tool: {r:?}");
    }
    if mode(ws) != tool {
        take_up(ws, tool);
    }
    let id = |s: &str| if s.contains(':') { s.to_string() } else { format!("minecraft:{s}") };
    for (key, v) in parts.filter_map(|p| p.split_once('=')) {
        let map = &mut ws.map;
        match key {
            "blocks" => map.block_palette = v.split(',').map(|b| crate::edit::states::default_state(&id(b))).collect(),
            "from" => map.replace_from = v.split(',').map(id).collect(),
            "biome" => map.biome.id = id(v),
            "full" => {
                map.biome.full = v == "1";
                map.sel_box = map.sel_box.map(|b| map.fitted(b));
            }
            "radius" => map.brush.iter_mut().for_each(|b| b.radius = v.parse().unwrap_or(2)),
            "pick" => map.place.iter_mut().for_each(|p| p.pick = v.to_string()),
            "turns" => map.place.iter_mut().for_each(|p| p.turns = v.parse().unwrap_or(0)),
            "at" => {
                let n: Vec<i32> = v.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                if let [x, y, z] = n[..] {
                    let at = Some([x, y, z]);
                    (map.pointed_at, map.brush_at) = (at, at.filter(|_| map.brush.is_some()));
                    map.place.iter_mut().for_each(|p| p.at = at);
                    map.paste.iter_mut().for_each(|p| p.at = at);
                    map.cloud.iter_mut().for_each(|c| c.at = at);
                }
            }
            _ => eprintln!("dev tool: no setting {key}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mctk_nbt::{Compound, List, NamedTag, Tag, TagType};
    use std::time::Duration;

    const OVERWORLD: &str = "minecraft:overworld";

    /// A Java world in a folder of its own whose one chunk, at 0, 0, is all plains, stone from y 0
    /// to 15 and air for the rest.
    fn world(name: &str) -> Workspace {
        let compound = |entries: Vec<(&str, Tag)>| -> Compound { entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect() };
        let list = |kind: TagType, tags: Vec<Tag>| Tag::List(List::from_tags(kind, tags).unwrap());
        let named = |c: Compound| NamedTag { name: String::new(), tag: Tag::Compound(c) };
        let dir = std::env::temp_dir().join(format!("mctk-tools-{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("region")).unwrap();
        let level = named(compound(vec![("Data", Tag::Compound(compound(vec![("DataVersion", Tag::Int(3465))])))]));
        std::fs::write(dir.join("level.dat"), mctk_nbt::to_bytes(&level, mctk_nbt::Flavor::Java).unwrap()).unwrap();
        let section = |y: i8| {
            let block = compound(vec![("Name", Tag::String(if y == 0 { "minecraft:stone" } else { "minecraft:air" }.into()))]);
            let states = compound(vec![("palette", list(TagType::Compound, vec![Tag::Compound(block)]))]);
            let biomes = compound(vec![("palette", list(TagType::String, vec![Tag::String("minecraft:plains".into())]))]);
            Tag::Compound(compound(vec![("Y", Tag::Byte(y)), ("block_states", Tag::Compound(states)), ("biomes", Tag::Compound(biomes))]))
        };
        let chunk = compound(vec![
            ("DataVersion", Tag::Int(3465)),
            ("xPos", Tag::Int(0)),
            ("zPos", Tag::Int(0)),
            ("Status", Tag::String("minecraft:full".into())),
            ("sections", list(TagType::Compound, (-4..20).map(section).collect())),
        ]);
        let ws = Workspace::for_file(&dir.join("level.dat"), name);
        ws.map.edits.write().unwrap().java.insert((OVERWORLD.into(), 0, 0), crate::edit::layer::JavaChunk { root: Some(named(chunk)), entities: None });
        ws
    }

    /// The blocks in the box, as Replace lists them.
    fn blocks(ws: &mut Workspace) -> Vec<(String, usize)> {
        let list = ws.blocks_in_box(Duration::from_secs(20)).expect("counted");
        list.iter().map(|(id, n)| (id.trim_start_matches("minecraft:").to_string(), *n)).collect()
    }

    fn steps(ws: &Workspace) -> usize {
        ws.map.edits.read().unwrap().history().0.len()
    }

    fn done(ws: &Workspace) {
        let _ = std::fs::remove_dir_all(&ws.path);
    }

    /// Whether something stands at a place, as the tools see it.
    fn stands(ws: &Workspace, at: [f64; 3]) -> bool {
        someone_at(ws, at)
    }

    /// The Biome tool grows a selection to the game's cells; the tool taken up after it has the box as it was selected.
    /// (One made or sized with the Biome tool in hand is meant as it is.)
    #[test]
    fn the_biome_tool_gives_a_selection_back() {
        let (mut ws, mut said) = (world("grown"), String::new());
        let own = Some(([1, 3, 5], [6, 5, 5]));
        ws.map.sel_box = own;
        run(&mut ws, Act::Biome, &mut said);
        assert_eq!(ws.map.sel_box, Some(([0, 0, 4], [7, 7, 7])));
        run(&mut ws, Act::Fill, &mut said);
        assert_eq!(ws.map.sel_box, own, "as it was selected");
        run(&mut ws, Act::Biome, &mut said);
        run(&mut ws, Act::Biome, &mut said);
        assert_eq!((mode(&ws), ws.map.sel_box), (Act::Select, own), "put down, too");
        run(&mut ws, Act::Biome, &mut said);
        ws.map.set_box(([0, 0, 0], [3, 3, 3]));
        run(&mut ws, Act::Fill, &mut said);
        assert_eq!(ws.map.sel_box, Some(([0, 0, 0], [3, 3, 3])));
        // On every height and off it again with the tool in hand: still the box as it was selected.
        ws.map.sel_box = own;
        run(&mut ws, Act::Biome, &mut said);
        ws.map.switch_full_height();
        let (lo, hi) = ws.map.sel_box.unwrap();
        assert!(ws.map.biome.full && hi[1] - lo[1] > 100 && (lo[0], lo[2], hi[0], hi[2]) == (0, 4, 7, 7));
        ws.map.switch_full_height();
        assert_eq!(ws.map.sel_box, Some(([0, 0, 4], [7, 7, 7])));
        ws.map.switch_full_height();
        run(&mut ws, Act::Fill, &mut said);
        assert_eq!(ws.map.sel_box, own);
        ws.map.biome.full = false;
        // Cleared, it is forgotten: a box made in the same place after that is meant as it is.
        run(&mut ws, Act::Biome, &mut said);
        let grown = ws.map.sel_box.unwrap();
        ws.map.clear_selection();
        ws.map.set_box(grown);
        run(&mut ws, Act::Fill, &mut said);
        assert_eq!(ws.map.sel_box, Some(grown));
        done(&ws);
    }

    /// A list (or colour picker) whose page or tool was left while it was open is let go of; one that shows is not.
    #[test]
    fn a_list_that_is_not_drawn_any_more_is_not_open() {
        let ctx = egui::Context::default();
        let id = egui::Id::new("a list");
        let frame = |drawn: bool| {
            let mut open = false;
            let _ = ctx.run(Default::default(), |ctx| {
                if drawn {
                    egui::Area::new(id).order(egui::Order::Foreground).show(ctx, |ui| ui.label("a row"));
                }
                drop_lost_popup(ctx);
                open = ctx.memory(|m| m.any_popup_open());
            });
            open
        };
        ctx.memory_mut(|m| m.open_popup(id));
        assert!(frame(true) && frame(true));
        frame(false);
        assert!(!frame(false));
    }

    /// A box taken up to be moved belongs to its dimension: with the selection the move ends (another dimension shown, or
    /// Select pressed), and what is at that place in the other one stays. A plain copy can still be pasted there.
    #[test]
    fn a_move_ends_with_its_selection() {
        let mut ws = world("moving");
        let b = ([0, 0, 0], [3, 3, 3]);
        ws.map.sel_box = Some(b);
        ws.copy_box(false).unwrap();
        let taken = |from| Some(crate::map_view::PasteMode { move_from: from, ..Default::default() });
        ws.map.paste = taken(Some(b));
        // (A player's file names the dimension with or without the game's own prefix.)
        ws.map.locate(Some("the_nether"), [8.0, 64.0, 8.0]);
        assert_eq!(ws.map.dimension, "minecraft:the_nether");
        assert!(ws.map.paste.is_none() && ws.map.moving.is_none());
        ws.map.paste = taken(None);
        ws.map.locate(Some(OVERWORLD), [8.0, 64.0, 8.0]);
        assert!(ws.map.paste.is_some(), "a copy stays in hand");
        done(&ws);
    }

    /// A box is moved as it is now and as big as it was, whatever was copied since.
    #[test]
    fn a_move_takes_what_is_there_now() {
        let mut ws = world("moved");
        ws.map.sel_box = Some(([0, 0, 0], [0, 0, 0]));
        ws.copy_box(false).unwrap();
        let from = ([4, 14, 4], [5, 15, 5]);
        let turned = crate::edit::transform::Placement { turns: 0, mirror: false };
        ws.run_edit(EditTool::MoveBox { from, origin: [8, 20, 8], place: turned, with_air: true }).unwrap();
        ws.map.sel_box = Some(([8, 20, 8], [9, 21, 9]));
        assert_eq!(blocks(&mut ws), [("stone".to_string(), 8)]);
        ws.map.sel_box = Some(from);
        assert_eq!(blocks(&mut ws), [("air".to_string(), 8)]);
        done(&ws);
    }

    /// A biome being set goes on in the dimension its box is in, whichever is shown by then.
    #[test]
    fn a_biome_being_set_stays_in_its_dimension() {
        let (mut ws, mut said) = (world("elsewhere"), String::new());
        let nether = "minecraft:the_nether";
        std::fs::create_dir_all(ws.path.join("DIM-1/region")).unwrap();
        {
            let mut layer = ws.map.edits.write().unwrap();
            let chunk = layer.java[&(OVERWORLD.to_string(), 0, 0)].clone();
            layer.java.insert((nether.into(), 0, 0), chunk);
        }
        // (More chunks than are done at a time; the only one that is there comes last.)
        ws.map.sel_box = Some(([-48, 0, -48], [15, 3, 15]));
        run(&mut ws, Act::Biome, &mut said);
        ws.map.biome.id = "minecraft:desert".into();
        run(&mut ws, Act::Go, &mut said);
        assert!(ws.run_biome_job(Duration::ZERO).is_none(), "there is more to do");
        ws.map.dimension = nether.into();
        ws.finish_biome_job().unwrap();
        assert_eq!((ws.map.dimension.as_str(), ws.map.shown.as_deref()), (nether, None), "what is shown stays");
        assert_eq!(ws.biome_at([1, 1, 1]).as_deref(), Some("minecraft:plains"));
        ws.map.dimension = OVERWORLD.into();
        assert_eq!(ws.biome_at([1, 1, 1]).as_deref(), Some("minecraft:desert"));
        // One that something else came in between is not said to be done.
        ws.map.biome.id = "minecraft:savanna".into();
        run(&mut ws, Act::Go, &mut said);
        assert!(ws.run_biome_job(Duration::ZERO).is_none(), "there is more to do");
        ws.map.edits.write().unwrap().generation += 1;
        assert_eq!(ws.finish_biome_job(), Err(t!("workspace.the_biome_was_stopped_the_world_changed").into()));
        done(&ws);
    }

    /// A mob that cannot go somewhere stays where it is: where no chunk is stored, on itself, or on a seat that is not there.
    #[test]
    fn a_mob_that_cannot_go_there_stays() {
        let mut ws = world("stays");
        let (pig, cow) = ([4.5, 16.0, 4.5], [8.5, 16.0, 4.5]);
        ws.run_edit(EditTool::PlaceMob { at: pig, id: "minecraft:pig".into() }).unwrap();
        ws.run_edit(EditTool::PlaceMob { at: cow, id: "minecraft:cow".into() }).unwrap();
        let _ = ws.run_edit(EditTool::MoveEntity(pig, [40.5, 16.0, 4.5]));
        assert!(stands(&ws, pig), "no chunk there");
        let _ = ws.run_edit(EditTool::MountMob { mount: pig, path: Vec::new(), rider: pig });
        assert!(stands(&ws, pig), "on itself");
        let _ = ws.run_edit(EditTool::MountMob { mount: pig, path: vec![2], rider: cow });
        assert!(stands(&ws, pig) && stands(&ws, cow), "no such seat");
        // (One taken off a mount at the edge of what is stored stands where that is.)
        let edge = [15.5, 16.0, 4.5];
        ws.run_edit(EditTool::MoveEntity(pig, edge)).unwrap();
        ws.run_edit(EditTool::MountMob { mount: edge, path: Vec::new(), rider: cow }).unwrap();
        assert!(!stands(&ws, cow));
        ws.run_edit(EditTool::Unmount { mount: edge, path: Vec::new(), seat: None, delete: false }).unwrap();
        let mut gone = 0;
        while stands(&ws, edge) {
            ws.run_edit(EditTool::DeleteEntity(edge)).unwrap();
            gone += 1;
        }
        assert_eq!(gone, 2, "both stand there");
        done(&ws);
    }

    /// An undo that puts the selected mob somewhere else lets go of it; one still where it was selected stays so.
    #[test]
    fn an_undo_lets_go_of_a_mob_that_is_not_there() {
        let mut ws = world("let-go");
        let (at, to) = ([4.5, 16.0, 4.5], [8.5, 16.0, 4.5]);
        let selected = |at: [f64; 3]| {
            let mut c = Compound::new();
            c.insert("id".into(), Tag::String("minecraft:pig".into()));
            c.insert("Pos".into(), Tag::List(List::from_tags(TagType::Double, at.map(Tag::Double).to_vec()).unwrap()));
            Some(std::sync::Arc::new(Tag::Compound(c)))
        };
        ws.run_edit(EditTool::PlaceMob { at, id: "minecraft:pig".into() }).unwrap();
        ws.run_edit(EditTool::MoveEntity(at, to)).unwrap();
        ws.run_edit(EditTool::SetYaw { at: to, yaw: 90.0, stroke: false }).unwrap();
        ws.map.sel_entity = selected(to);
        ws.undo_edit(false);
        assert!(ws.map.sel_entity.is_some(), "turned back, it stands there still");
        ws.undo_edit(false);
        assert!(ws.map.sel_entity.is_none(), "it is where it came from");
        done(&ws);
    }

    /// Turning a player is a step of the tab of their own file. The next Undo here is for all of that turn, however many
    /// moves of the handle it was, and what was done before it is next.
    #[test]
    fn undo_turns_a_player_back() {
        let (mut ws, mut said) = (world("player"), String::new());
        let numbers = |kind: TagType, tags: Vec<Tag>| Tag::List(List::from_tags(kind, tags).unwrap());
        let at = numbers(TagType::Double, vec![Tag::Double(4.5), Tag::Double(16.0), Tag::Double(4.5)]);
        let mut p = Compound::new();
        p.insert("Pos".into(), at.clone());
        p.insert("Rotation".into(), numbers(TagType::Float, vec![Tag::Float(10.0), Tag::Float(0.0)]));
        let file = ws.path.join("player.dat");
        std::fs::write(&file, mctk_nbt::to_bytes(&NamedTag { name: String::new(), tag: Tag::Compound(p) }, mctk_nbt::Flavor::Java).unwrap()).unwrap();
        ws.show_explorer = true;
        ws.map.sel_box = Some(([0, 0, 0], [3, 3, 3]));
        run(&mut ws, Act::Fill, &mut said);
        ws.map.choose_block(mctk_java::BlockState::new("minecraft:gold_block"));
        run(&mut ws, Act::Go, &mut said);
        assert_eq!(steps(&ws), 1);
        let mut shown = Compound::new();
        shown.insert("MctkPlayer".into(), Tag::String(file.to_string_lossy().into_owned()));
        shown.insert("Pos".into(), at);
        let shown = Tag::Compound(shown);
        turn_player(&mut ws, &shown, 40.0, false).unwrap();
        turn_player(&mut ws, &shown, 90.0, true).unwrap();
        // (Let go, and turned once more.)
        turn_player(&mut ws, &shown, 120.0, false).unwrap();
        turn_player(&mut ws, &shown, 130.0, true).unwrap();
        let yaw = |ws: &Workspace| ws.docs[0].tree.root.tag.get("Rotation").and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(Tag::as_f64);
        assert_eq!(yaw(&ws), Some(130.0));
        ws.undo_any().unwrap();
        assert_eq!((yaw(&ws), steps(&ws)), (Some(90.0), 1), "the last turn only");
        assert!(ws.can_undo_any());
        ws.undo_any().unwrap();
        assert_eq!((yaw(&ws), steps(&ws)), (Some(10.0), 1), "the player only");
        ws.undo_any().unwrap();
        assert_eq!(steps(&ws), 0, "then the fill");
        // Turned again, and that taken back in their own tab, or that tab closed without saving it: so it is in the view too.
        let faces = |ws: &mut Workspace| {
            ws.sync_clock();
            ws.map.edits.read().unwrap().turns.get(&*file.to_string_lossy()).map(|t| t.0)
        };
        turn_player(&mut ws, &shown, 70.0, false).unwrap();
        assert_eq!(faces(&mut ws), Some(70.0));
        ws.docs[0].tree.undo();
        assert_eq!(faces(&mut ws), Some(10.0));
        ws.docs[0].tree.redo();
        assert_eq!(faces(&mut ws), Some(70.0));
        ws.close_doc(0);
        assert_eq!(faces(&mut ws), Some(10.0));
        done(&ws);
    }

    /// Fill taken up over a selection, its blocks chosen: nothing changes till its button is pressed.
    /// Then the box is filled in one step, and stays selected.
    #[test]
    fn fill_changes_nothing_until_it_is_asked() {
        let (mut ws, mut said) = (world("fill"), String::new());
        let b = Some(([0, 0, 0], [3, 3, 3]));
        ws.map.sel_box = b;
        run(&mut ws, Act::Fill, &mut said);
        ws.map.choose_block(mctk_java::BlockState::new("minecraft:gold_block"));
        assert_eq!((mode(&ws), ws.map.sel_box, steps(&ws)), (Act::Fill, b, 0), "taken up over the selection, nothing changed");
        assert_eq!(blocks(&mut ws), [("stone".to_string(), 64)]);
        run(&mut ws, Act::Go, &mut said);
        assert_eq!(blocks(&mut ws), [("gold_block".to_string(), 64)], "{said}");
        assert_eq!((mode(&ws), ws.map.sel_box, steps(&ws)), (Act::Fill, b, 1), "one step, and the box is still there");
        // Without a box there is nothing to do it to.
        ws.map.clear_selection();
        run(&mut ws, Act::Go, &mut said);
        assert_eq!(steps(&ws), 1);
        done(&ws);
    }

    /// Replace's list has the kinds of block in the box and follows every edit, and what is replaced
    /// is what was chosen (more than one kind at once, air too).
    #[test]
    fn replace_lists_what_is_there_now() {
        let (mut ws, mut said) = (world("replace"), String::new());
        ws.map.sel_box = Some(([0, 14, 0], [15, 17, 15]));
        run(&mut ws, Act::Replace, &mut said);
        assert_eq!(blocks(&mut ws), [("stone".to_string(), 512), ("air".to_string(), 512)], "air last");
        run(&mut ws, Act::Go, &mut said);
        assert_eq!(steps(&ws), 0, "nothing chosen, nothing replaced");
        ws.map.choose_block(mctk_java::BlockState::new("minecraft:glass"));
        ws.map.replace_from = vec!["minecraft:stone".into()];
        run(&mut ws, Act::Go, &mut said);
        assert_eq!(blocks(&mut ws), [("glass".to_string(), 512), ("air".to_string(), 512)], "{said}");
        assert!(ws.map.replace_from.is_empty(), "no stone is left to replace");
        ws.map.replace_from = vec!["minecraft:air".into(), "minecraft:glass".into()];
        ws.map.choose_block(mctk_java::BlockState::new("minecraft:dirt"));
        run(&mut ws, Act::Go, &mut said);
        assert_eq!(blocks(&mut ws), [("dirt".to_string(), 1024)]);
        ws.undo_edit(false);
        assert_eq!(blocks(&mut ws), [("glass".to_string(), 512), ("air".to_string(), 512)], "undone in one step");
        done(&ws);
    }

    /// The Biome tool takes a selection over in the game's cells of 4 blocks (below zero too), and
    /// sets the biome in all of it as one step, however many turns that takes.
    #[test]
    fn a_biome_is_set_on_whole_cells() {
        let (mut ws, mut said) = (world("biome"), String::new());
        ws.map.sel_box = Some(([1, -3, 5], [6, 5, 5]));
        run(&mut ws, Act::Biome, &mut said);
        assert_eq!(ws.map.sel_box, Some(([0, -4, 4], [7, 7, 7])));
        ws.map.biome.id = "minecraft:desert".into();
        let set = |ws: &mut Workspace, said: &mut String| {
            run(ws, Act::Go, said);
            for _ in 0..100 {
                if let Some(r) = ws.run_biome_job(Duration::ZERO) {
                    return r.unwrap();
                }
            }
            panic!("never done");
        };
        assert_eq!(steps(&ws), 0);
        set(&mut ws, &mut said);
        assert_eq!(steps(&ws), 1);
        for (at, want) in [([0, -4, 4], "desert"), ([7, 7, 7], "desert"), ([8, 7, 7], "plains"), ([0, 8, 4], "plains"), ([0, -5, 4], "plains"), ([0, 0, 3], "plains")] {
            assert_eq!(ws.biome_at(at).as_deref(), Some(format!("minecraft:{want}").as_str()), "{at:?}");
        }
        // The same again has nothing to change, and makes no step.
        let again = set(&mut ws, &mut said);
        assert_eq!((steps(&ws), again.as_str()), (1, t!("workspace.it_is_all_that_biome_already", biome = "Desert").as_str()));
        done(&ws);
    }

    /// Enter presses the tool's button once, however long it is held, and not at all under a dialog:
    /// there it answers the dialog.
    #[test]
    fn enter_is_for_the_tool_once_and_never_under_a_dialog() {
        let mut ws = world("dialog");
        ws.map.dev_preset("tilt=1");
        let ctx = egui::Context::default();
        let enter = |pressed| vec![egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Default::default() }];
        for dialog in [false, true] {
            let mut asked = 0;
            // (One frame for the dialog to open; then Enter is pressed, held and let go.)
            for events in [Vec::new(), enter(true), enter(true), enter(false)] {
                let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| asked += key_acts(ui, &ws).0.iter().filter(|a| **a == Act::Go).count());
                    if dialog {
                        egui::Modal::new(egui::Id::new("dialog")).show(ctx, |ui| ui.label("?"));
                    }
                });
            }
            assert_eq!(asked, usize::from(!dialog));
        }
        done(&ws);
    }

    /// On the flat map and in Top-down only chunks are picked: no tool for blocks is offered there, and one in hand waits
    /// (neither its keys nor Enter nor Esc do anything to it, or to its box) for the view to be in 3D again.
    #[test]
    fn the_tools_are_there_in_3d_only() {
        let (mut ws, mut said) = (world("from-above"), String::new());
        let b = Some(([0, 0, 0], [3, 3, 3]));
        ws.map.sel_box = b;
        run(&mut ws, Act::Fill, &mut said);
        ws.map.choose_block(mctk_java::BlockState::new("minecraft:gold_block"));
        let offered = |ws: &Workspace| tools(ws).into_iter().flatten().map(|t| t.act).collect::<Vec<_>>();
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut time = 0.0;
        let mut press = |ws: &mut Workspace, key: egui::Key| {
            let event = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
            for events in [Vec::new(), vec![event(true)], vec![event(false)]] {
                time += 0.05;
                let screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 700.0)));
                let _ = ctx.run(egui::RawInput { events, screen_rect, time: Some(time), ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| show(ui, ws, &mut String::new(), &mut Default::default()));
                });
            }
        };
        for above in ["x=8;z=8;zoom=0.5;tilt=0", "x=8;z=8;zoom=12;tilt=0"] {
            ws.map.dev_preset(above);
            assert_eq!(offered(&ws), [Act::OpenChunks], "{above}");
            ws.map.selected = vec![(0, 0)];
            // (B is the Brush's key.)
            for key in [egui::Key::B, egui::Key::Enter, egui::Key::Escape, egui::Key::Escape, egui::Key::Escape] {
                press(&mut ws, key);
            }
            assert_eq!((mode(&ws), ws.map.sel_box, steps(&ws)), (Act::Fill, b, 0), "{above}: it waits");
            assert!(ws.map.selected.is_empty(), "{above}: Esc is for the chunks picked");
        }
        ws.map.dev_preset("x=8;z=8;zoom=16;tilt=1");
        assert_eq!(offered(&ws), block_tools(&ws).into_iter().flatten().map(|t| t.act).collect::<Vec<_>>());
        press(&mut ws, egui::Key::Enter);
        assert_eq!((mode(&ws), ws.map.sel_box, steps(&ws)), (Act::Fill, b, 1), "and goes on in 3D");
        press(&mut ws, egui::Key::Escape);
        assert_eq!((mode(&ws), ws.map.sel_box), (Act::Fill, None), "Esc lets go of the box");
        done(&ws);
    }

    /// Every tool is put down by its lit button, and what was selected stays selected.
    #[test]
    fn a_lit_tool_pressed_again_is_put_down() {
        let (mut ws, mut said) = (world("lit"), String::new());
        let b = Some(([0, 0, 0], [3, 3, 3]));
        ws.map.sel_box = b;
        ws.copy_box(false).unwrap();
        for tool in [Act::BoxSelect, Act::Fill, Act::Replace, Act::Biome, Act::Brush, Act::Place, Act::Paste, Act::Cloud, Act::GameRules, Act::Glide] {
            run(&mut ws, tool, &mut said);
            assert_eq!(mode(&ws), tool);
            // (From one to the next, too: only one is ever in hand.)
            run(&mut ws, Act::Brush, &mut said);
            if tool != Act::Brush {
                assert_eq!(mode(&ws), Act::Brush);
                run(&mut ws, tool, &mut said);
                run(&mut ws, tool, &mut said);
            }
            assert_eq!((mode(&ws), ws.map.sel_box), (Act::Select, b), "{tool:?}");
        }
        done(&ws);
    }
}
