//! The settings of the tool in hand, in the World Explorer's panel, and the button under them that
//! does it. Every tool goes the same way: what to work on, then what to put in (the picker under the
//! settings, see [`crate::tool_picker`]), then the button; nothing changes before that.

use std::time::Duration;

use eframe::egui::{self, Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use crate::explorer_ui::{Act, mode};
use crate::icons::{self, Icon};
use crate::item_picker::display_name;
use crate::keys::Cmd;
use crate::map_view::{BRUSH_MOST, MapView};
use crate::theme;
use crate::widgets;
use crate::workspace::Workspace;

/// How tall a tool's main button is.
pub const GO: f32 = 42.0;
/// The gaps between the rows of a panel, and the height of a row.
const GAP: f32 = 5.0;
const ROW: f32 = 26.0;

/// The name of the tool in hand with, at the right, how many blocks are selected and the cross that
/// puts the tool down. Gives whether that was clicked.
pub fn title(ui: &mut Ui, ws: &Workspace, name: &str, closes: bool) -> bool {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width().max(0.0), 24.0), Sense::hover());
    let mut right = r.right();
    let mut closed = false;
    if closes {
        let b = Rect::from_center_size(pos2(right - 11.0, r.center().y), vec2(22.0, 22.0));
        let resp = ui.interact(b, ui.id().with("tool-done"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(t!("explorer_ui.done_esc"));
        if resp.hovered() {
            ui.painter().rect_filled(b, theme::radius(4), theme::button_hover());
        }
        icons::paint(ui.painter(), b.shrink(6.0), Icon::Close, if resp.hovered() { theme::strong() } else { theme::text_muted() });
        closed = resp.clicked();
        right = b.left() - 4.0;
    }
    let font = theme::bold(16.0);
    let name = widgets::elide(ui, name, &font, right - r.left());
    let used = ui.painter().text(r.left_center(), Align2::LEFT_CENTER, name, font, theme::strong());
    // (The tools with a button of their own say it there.)
    if let (Some(b), Act::Select | Act::BoxSelect) = (ws.map.whole_box(), mode(ws)) {
        let small = theme::regular(12.0);
        let count = crate::i18n::counted(volume(b), "block");
        if ui.painter().layout_no_wrap(count.clone(), small.clone(), theme::text()).size().x + 10.0 < right - used.right() {
            ui.painter().text(pos2(right, r.center().y + 1.0), Align2::RIGHT_CENTER, count, small, theme::text_muted());
        }
    }
    closed
}

/// How many blocks a box is.
pub fn volume((lo, hi): ([i32; 3], [i32; 3])) -> usize {
    (0..3).map(|a| (hi[a] - lo[a] + 1).max(0) as usize).product()
}

/// Text that says what to do, over as many lines as it needs.
fn hint(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(egui::RichText::new(text).size(13.0).color(theme::text_muted())).wrap());
}

/// A setting: its name at the left, then what sets it.
fn setting<R>(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        let w = (ui.available_width() * 0.34).clamp(56.0, 90.0);
        let (r, resp) = ui.allocate_exact_size(vec2(w, ROW), Sense::hover());
        let font = theme::regular(13.0);
        let short = widgets::elide(ui, name, &font, w);
        if short != name {
            resp.on_hover_text(name);
        }
        ui.painter().text(r.left_center(), Align2::LEFT_CENTER, short, font, theme::text_muted());
        add(ui)
    })
    .inner
}

/// A button with a picture and a name, lit while it is what is chosen.
fn option(ui: &mut Ui, icon: Icon, name: &str, w: f32, on: bool, enabled: bool, tip: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(w, ROW + 2.0), if enabled { Sense::click() } else { Sense::hover() });
    let fill = if on { theme::accent_wash(0.3) } else if resp.hovered() && enabled { theme::button_hover() } else { theme::button() };
    ui.painter().rect_filled(r, theme::radius(4), fill);
    if on {
        ui.painter().rect_stroke(r, theme::radius(4), Stroke::new(1.2_f32, theme::accent()), StrokeKind::Inside);
    }
    let ink = if enabled { theme::text() } else { theme::text_dim() };
    // (In a small window the name needs all the room there is.)
    let start = if w < 100.0 { 8.0 } else { 28.0 };
    if start > 8.0 {
        icons::paint(ui.painter(), Rect::from_center_size(pos2(r.left() + 15.0, r.center().y), vec2(15.0, 15.0)), icon, ink);
    }
    let font = theme::regular(13.0);
    let name = widgets::elide(ui, name, &font, w - start - 6.0);
    ui.painter().text(pos2(r.left() + start, r.center().y), Align2::LEFT_CENTER, name, font, ink);
    let resp = if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    resp.on_hover_text(tip).clicked()
}

/// Whether the panel is as narrow as a small window makes it: a setting's row has only what it needs.
fn narrow(ui: &Ui) -> bool {
    ui.available_width() < 200.0
}

/// Half the width of a row of two.
fn half(ui: &Ui) -> f32 {
    ((ui.available_width() - GAP) / 2.0).max(0.0)
}

/// The settings of the tool in hand. Gives what one of its buttons asks for.
pub fn settings(ui: &mut Ui, ws: &mut Workspace) -> Option<Act> {
    ui.spacing_mut().item_spacing = vec2(GAP, GAP);
    // (As tall as the number fields come out: with less, the first of a row sits higher than the rest.)
    ui.spacing_mut().interact_size.y = ROW;
    match mode(ws) {
        Act::Fill => {
            box_rows(ui, &mut ws.map, true);
            None
        }
        Act::Replace => {
            box_rows(ui, &mut ws.map, false);
            replace_list(ui, ws);
            None
        }
        Act::Biome => {
            biome_rows(ui, &mut ws.map);
            None
        }
        Act::Brush => {
            brush_rows(ui, &mut ws.map);
            None
        }
        Act::Place => {
            place_rows(ui, &mut ws.map);
            None
        }
        Act::Paste => {
            paste_rows(ui, &mut ws.map);
            None
        }
        Act::Cloud => {
            if let Some(m) = ws.map.cloud.as_mut() {
                cloud_rows(ui, &mut m.cloud);
            }
            hint(ui, t!("explorer_ui.click_a_block_to_place_it"));
            None
        }
        // (Select and Box Select: what is selected, and what can be done with it.)
        _ => selected_rows(ui, &mut ws.map),
    }
}

/// The box selected: its size along each way (the lowest corner stays where it is), and with
/// `heights` the heights it reaches and what sets it on all of them. Without a box, or while it is
/// being made, what to do next.
fn box_rows(ui: &mut Ui, map: &mut MapView, heights: bool) {
    let Some((lo, hi)) = map.whole_box() else {
        hint(ui, map.box_hint().unwrap_or(t!("explorer_ui.click_a_block_or_mob_to_select_it_box")));
        return;
    };
    let cell = if map.biome_tool() { 4 } else { 1 };
    let every = map.biome_tool() && map.biome.every_height();
    let (bottom, top) = map.heights;
    let mut to = hi;
    let mut from = lo;
    let w = ((ui.available_width() - GAP * 2.0) / 3.0).max(0.0);
    ui.horizontal(|ui| {
        for (a, name) in ["X", "Y", "Z"].into_iter().enumerate() {
            let mut n = hi[a] - lo[a] + 1;
            // (A box drawn wider than that stays as wide: the field would cut it to its own most.)
            let most = if a == 1 { top - lo[1] + 1 } else { n.max(4096) };
            let tip = [t!("tool_panel.blocks_from_west_to_east"), t!("tool_panel.blocks_from_bottom_to_top"), t!("tool_panel.blocks_from_north_to_south")][a];
            let tip = if cell == 4 { format!("{tip}. {}", t!("tool_panel.in_steps_of_4")) } else { tip.to_string() };
            let field = egui::DragValue::new(&mut n).range(cell..=most.max(cell)).speed(0.12 * f64::from(cell)).prefix(format!("{name}  "));
            let changed = ui.add_enabled_ui(!(a == 1 && every), |ui| ui.add_sized([w, ROW], field).on_hover_text(tip).changed()).inner;
            if changed {
                to[a] = lo[a] + (n + cell - 1) / cell * cell - 1;
            }
        }
    });
    if heights {
        setting(ui, t!("tool_panel.heights"), |ui| {
            let w = ((ui.available_width() - GAP * 2.0 - 16.0) / 2.0).max(0.0);
            ui.add_sized([w, ROW], egui::DragValue::new(&mut from[1]).range(bottom..=to[1]).speed(0.12)).on_hover_text(t!("tool_panel.the_lowest_block"));
            ui.add_sized([16.0, ROW], egui::Label::new(egui::RichText::new("\u{2013}").color(theme::text_muted())));
            ui.add_sized([w, ROW], egui::DragValue::new(&mut to[1]).range(from[1]..=top).speed(0.12)).on_hover_text(t!("tool_panel.the_highest_block"));
        });
        ui.horizontal(|ui| {
            let w = half(ui);
            if option(ui, Icon::ShapeBox, t!("explorer_ui.full_height"), w, (from[1], to[1]) == (bottom, top), true, t!("explorer_ui.from_the_bottom_of_the_world_to_the_top")) {
                (from[1], to[1]) = (bottom, top);
            }
            if option(ui, Icon::Close, t!("common.clear"), w, false, true, t!("explorer_ui.esc")) {
                map.clear_selection();
            }
        });
    }
    if map.sel_box.is_some() && (from, to) != (lo, hi) {
        map.set_box((from, to));
    }
}

/// Select and Box Select: the box (or block) selected and what to do with it, else how to select.
fn selected_rows(ui: &mut Ui, map: &mut MapView) -> Option<Act> {
    if let Some((lo, _)) = map.whole_box().filter(|(lo, hi)| lo == hi) {
        let name = map.block_name_at(lo).unwrap_or_else(|| t!("common.block").into());
        ui.add(egui::Label::new(egui::RichText::new(t!("explorer_ui.at_2", value = name, value2 = lo[0], value3 = lo[1], value4 = lo[2])).color(theme::text())).wrap());
    }
    box_rows(ui, map, true);
    map.whole_box()?;
    let mut asked = None;
    for pair in [
        [(Act::Fill, Icon::Fill, t!("common.fill"), t!("explorer_ui.fill_the_selection_with_the_block")), (Act::Replace, Icon::Refresh, t!("common.replace"), t!("explorer_ui.replace_pick_one_of_the_blocks_in_the"))],
        [(Act::Copy, Icon::Copy, t!("common.copy"), t!("explorer_ui.copy_the_selection_blocks_chest_contents")), (Act::Cut, Icon::Cut, t!("common.cut"), t!("explorer_ui.copy_the_selection_then_clear_it"))],
    ] {
        ui.horizontal(|ui| {
            let w = half(ui);
            for (act, icon, name, tip) in pair {
                if option(ui, icon, name, w, false, true, tip) {
                    asked = Some(act);
                }
            }
        });
    }
    let w = ui.available_width();
    if option(ui, Icon::MobRemove, t!("common.delete_entities"), w, false, true, t!("explorer_ui.remove_the_mobs_items_minecarts_frames_in")) {
        asked = Some(Act::DeleteEntities);
    }
    asked
}

/// Replace: the blocks found in the box with how many there are of each, those to be taken out lit.
fn replace_list(ui: &mut Ui, ws: &mut Workspace) {
    if ws.map.whole_box().is_none() {
        return;
    }
    let list = match ws.blocks_in_box(Duration::from_millis(7)) {
        Ok(list) => list,
        Err(so_far) => {
            hint(ui, t!("tool_panel.looking_through_the_blocks"));
            let w = ui.available_width();
            widgets::progress_bar(ui, so_far, w);
            ui.ctx().request_repaint();
            return;
        }
    };
    if ws.counting() {
        ui.ctx().request_repaint();
    }
    hint(ui, t!("tool_panel.replace_which_blocks"));
    ui.spacing_mut().item_spacing.y = 1.0;
    let from = &mut ws.map.replace_from;
    for (id, n) in list.iter() {
        let at = from.iter().position(|f| f == id);
        let name = if crate::edit::tools::is_air(id) { t!("tool_panel.air").to_string() } else { display_name(id) };
        let resp = crate::tool_picker::row(ui, at.is_some(), &name, &grouped(*n), |ui, r| crate::tool_picker::block_picture(ui, r, id));
        if resp.on_hover_text(t!("tool_panel.click_to_choose_it_more_than_one_can_be")).clicked() {
            match at {
                Some(i) => {
                    from.remove(i);
                }
                None => from.push(id.clone()),
            }
        }
    }
}

/// A count with its thousands apart (`12 345`), so a long one is read at a glance.
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push('\u{2009}');
        }
        out.push(d);
    }
    out
}

/// How many blocks Replace would change as things are chosen.
pub(crate) fn to_replace(ws: &Workspace) -> usize {
    ws.counts().map_or(0, |list| list.iter().filter(|(id, _)| ws.map.replace_from.contains(id)).map(|(_, n)| n).sum())
}

/// The Biome tool: the box, in the game's steps of 4 blocks, and whether it is on every height.
fn biome_rows(ui: &mut Ui, map: &mut MapView) {
    box_rows(ui, map, false);
    let columns = map.biome.columns;
    ui.horizontal(|ui| {
        let whole = map.whole_box().is_some();
        let w = if whole { half(ui) } else { ui.available_width() };
        let tip = if columns { t!("tool_panel.this_world_has_one_biome_a_column") } else { t!("explorer_ui.every_height_from_the_bottom_of_the_world") };
        if option(ui, Icon::ShapeBox, t!("explorer_ui.full_height"), w, map.biome.every_height(), !columns, tip) {
            map.biome.full = !map.biome.full;
            if let Some((mut lo, mut hi)) = map.sel_box {
                // (Off again: as high as the land there, not the whole world.)
                if !map.biome.full {
                    (lo[1], hi[1]) = map.land_between((lo[0], lo[2]), (hi[0], hi[2])).unwrap_or((lo[1], hi[1]));
                }
                map.sel_box = Some(map.fitted((lo, hi)));
            }
        }
        if whole && option(ui, Icon::Close, t!("common.clear"), w, false, true, t!("explorer_ui.esc")) {
            map.clear_selection();
        }
    });
    hint(ui, if columns { t!("tool_panel.this_world_has_one_biome_a_column") } else { t!("tool_panel.the_game_keeps_biomes_in_cells_of_4") });
}

/// The brush: how big it is, its shape, and what it paints over.
fn brush_rows(ui: &mut Ui, map: &mut MapView) {
    use crate::edit::tools::BrushOnly;
    let Some(b) = &mut map.brush else { return };
    let mut across = b.radius * 2 + 1;
    let key = |c: Cmd| crate::keys::label(c);
    let tip = t!("tool_panel.how_many_blocks_across_it_is", smaller = key(Cmd::BrushSmaller), bigger = key(Cmd::BrushBigger));
    let number = |ui: &mut Ui| {
        let field = egui::DragValue::new(&mut across).range(1..=BRUSH_MOST * 2 + 1).speed(0.12);
        ui.add_sized([48.0, ROW], field).on_hover_text(&tip);
        // (Cut short where it is too long: a row wider than the panel takes all under it along.)
        ui.add(egui::Label::new(egui::RichText::new(t!("tool_panel.blocks_across")).size(13.0).color(theme::text_muted())).truncate());
    };
    if narrow(ui) { ui.horizontal(number).inner } else { setting(ui, t!("explorer_ui.size"), number) }
    // (Finer for the small sizes, which are the ones used most.)
    ui.spacing_mut().slider_width = ui.available_width();
    ui.add(egui::Slider::new(&mut across, 1..=BRUSH_MOST * 2 + 1).step_by(2.0).logarithmic(true).show_value(false)).on_hover_text(&tip);
    b.radius = (across - 1) / 2;
    ui.horizontal(|ui| {
        let w = half(ui);
        if option(ui, Icon::BrushBall, t!("tool_panel.ball"), w, b.sphere, true, t!("explorer_ui.ball_paint_a_ball_around_the_block")) {
            b.sphere = true;
        }
        if option(ui, Icon::BrushCube, t!("tool_panel.cube"), w, !b.sphere, true, t!("explorer_ui.cube_paint_a_cube_around_the_block")) {
            b.sphere = false;
        }
    });
    let w = ui.available_width();
    for (only, icon, name, tip) in [
        (BrushOnly::Anywhere, Icon::PaintAnywhere, t!("tool_panel.build_anywhere"), t!("explorer_ui.build_anywhere_paint_every_block_in_the")),
        (BrushOnly::Terrain, Icon::PaintExisting, t!("tool_panel.only_on_blocks"), t!("explorer_ui.existing_blocks_only_change_only_blocks")),
        (BrushOnly::TerrainBelow, Icon::PaintBelow, t!("tool_panel.only_on_blocks_below"), t!("explorer_ui.below_the_pointer_only_like_existing")),
    ] {
        if option(ui, icon, name, w, b.only == only, true, tip) {
            b.only = only;
        }
    }
    if option(ui, Icon::BrushChunk, t!("tool_panel.center_on_chunks"), w, b.snap, true, t!("explorer_ui.chunk_center_paint_around_the_middle_of")) {
        b.snap = !b.snap;
    }
}

/// Place: how what is put down is turned, where it can be.
fn place_rows(ui: &mut Ui, map: &mut MapView) {
    let Some(m) = &mut map.place else { return };
    ui.label(egui::RichText::new(display_name(m.id())).font(theme::bold(14.0)).color(theme::text()));
    if m.turnable() {
        let now = m.block();
        let way = ["axis", "facing", "rotation"].iter().find_map(|k| now.properties.get(*k)).cloned().unwrap_or_default();
        let w = ui.available_width();
        let key = crate::keys::label(Cmd::Rotate);
        if option(ui, Icon::Refresh, &format!("{}: {way}", t!("tool_panel.turned")), w, false, true, &t!("tool_panel.turn_it_with", key = key)) {
            m.turns += 1;
        }
    }
    hint(ui, t!("explorer_ui.click_a_block_to_put_it_on_top"));
}

/// Paste: which way round the copy goes, and whether its air goes too.
fn paste_rows(ui: &mut Ui, map: &mut MapView) {
    let Some(p) = &mut map.paste else { return };
    ui.horizontal(|ui| {
        let w = half(ui);
        if option(ui, Icon::Refresh, t!("explorer_ui.turn", value = u32::from(p.place.turns) * 90).as_str(), w, p.place.turns != 0, true, &crate::keys::label(Cmd::Rotate)) {
            p.place.turns = (p.place.turns + 1) % 4;
        }
        if option(ui, Icon::Mirror, t!("common.mirror"), w, p.place.mirror, true, &crate::keys::label(Cmd::Mirror)) {
            p.place.mirror = !p.place.mirror;
        }
    });
    // (A box being moved takes its air along anyway.)
    if p.move_from.is_none() {
        widgets::toggle(ui, &mut p.with_air, t!("explorer_ui.paste_air"), true).on_hover_text(t!("explorer_ui.also_clear_what_is_where_the_copy_has_air"));
    }
    hint(ui, t!("explorer_ui.click_to_place_arrows_page_up_down_nudge"));
}

/// The settings of a lingering potion cloud about to be placed, or of the one selected (its effects
/// are in the picker): its size, how long it lingers or that it never goes, the color of its
/// particles and whether they show.
pub fn cloud_rows(ui: &mut Ui, cloud: &mut crate::cloud::Cloud) {
    setting(ui, t!("common.radius"), |ui| {
        ui.add_sized([64.0, ROW], egui::DragValue::new(&mut cloud.radius).range(0.5..=32.0).speed(0.1).fixed_decimals(1)).on_hover_text(t!("explorer_ui.blocks_from_the_middle_to_the_edge_a"));
    });
    let forever = |ui: &mut Ui, on: &mut bool| {
        ui.checkbox(on, t!("explorer_ui.forever")).on_hover_text(t!("explorer_ui.the_cloud_never_goes"));
    };
    let under = narrow(ui);
    setting(ui, t!("explorer_ui.lasts"), |ui| {
        ui.add_enabled_ui(!cloud.forever, |ui| ui.add_sized([64.0, ROW], egui::DragValue::new(&mut cloud.lasts).range(1..=36_000).suffix(" s"))).inner.on_hover_text(t!("explorer_ui.how_long_the_cloud_lingers"));
        if !under {
            forever(ui, &mut cloud.forever);
        }
    });
    if under {
        forever(ui, &mut cloud.forever);
    }
    // The particles' color: the effects' own mix, or one chosen.
    ui.horizontal(|ui| {
        let mut custom = cloud.color.is_some();
        if ui.checkbox(&mut custom, t!("common.color")).on_hover_text(t!("explorer_ui.color_the_particles_yourself_instead_of")).changed() {
            cloud.color = custom.then(|| cloud.color());
        }
        if let Some(rgb) = cloud.color.as_mut() {
            ui.color_edit_button_srgb(rgb);
        }
    });
    ui.checkbox(&mut cloud.particles, t!("explorer_ui.particles")).on_hover_text(t!("explorer_ui.show_the_clouds_particles_in_the_game_the"));
    ui.checkbox(&mut cloud.shrinks, t!("explorer_ui.shrinks")).on_hover_text(t!("explorer_ui.as_a_thrown_potions_cloud_does_as_it_ages"));
}

/// Whether the tool in hand has a main button.
pub fn has_go(ws: &Workspace) -> bool {
    matches!(mode(ws), Act::Fill | Act::Replace | Act::Biome | Act::Paste)
}

/// The tool's main button: what it puts in, what it does, to how much, and its key. Gives whether it
/// was clicked. Under a biome being set, how far that is.
pub fn go_button(ui: &mut Ui, ws: &Workspace, r: Rect) -> bool {
    if let Some(done) = ws.biome_progress() {
        ui.painter().rect_filled(r, theme::radius(6), theme::button());
        let bar = Rect::from_min_max(r.min, pos2(r.left() + r.width() * done.clamp(0.0, 1.0), r.bottom()));
        ui.painter().with_clip_rect(bar).rect_filled(r, theme::radius(6), theme::accent());
        ui.painter().text(r.center(), Align2::CENTER_CENTER, format!("{:.0} %", done * 100.0), theme::bold(14.0), theme::strong());
        return false;
    }
    let whole = ws.map.whole_box();
    let m = mode(ws);
    let (text, about, ready) = match (&m, whole) {
        (Act::Paste, _) => match ws.map.paste.as_ref().and_then(|p| p.at) {
            Some(at) => (t!("tool_panel.paste_here"), format!("{}, {}, {}", at[0], at[1], at[2]), true),
            None => (t!("tool_panel.paste_here"), t!("tool_panel.point_at_the_land").to_string(), false),
        },
        (Act::Biome, b) => (t!("tool_panel.set_biome"), b.map_or_else(|| t!("tool_panel.draw_a_box_first").to_string(), sizes), b.is_some()),
        (Act::Replace, b) => {
            let n = to_replace(ws);
            let about = match b {
                None => t!("tool_panel.draw_a_box_first").to_string(),
                Some(_) if ws.map.replace_from.is_empty() => t!("tool_panel.choose_what_to_replace").to_string(),
                Some(_) => crate::i18n::counted(n, "block"),
            };
            (t!("common.replace"), about, b.is_some() && n > 0)
        }
        (_, b) => (t!("common.fill"), b.map_or_else(|| t!("tool_panel.draw_a_box_first").to_string(), |b| crate::i18n::counted(volume(b), "block")), b.is_some()),
    };
    let resp = ui.interact(r, ui.id().with("tool-go"), if ready { Sense::click() } else { Sense::hover() });
    let fill = match (ready, resp.hovered()) {
        (false, _) => theme::button(),
        (true, false) => theme::accent(),
        (true, true) => theme::accent_hover(),
    };
    ui.painter().rect_filled(r, theme::radius(6), fill);
    let (ink, small) = if ready { (Color32::WHITE, Color32::from_white_alpha(200)) } else { (theme::text_muted(), theme::text_dim()) };
    let mut left = r.left() + 6.0;
    if m != Act::Paste {
        let tiles = Rect::from_min_max(pos2(left, r.top() + 4.0), pos2(r.right(), r.bottom() - 4.0));
        left += crate::tool_picker::put_in(ui, tiles, ws, 3) + 4.0;
    } else {
        icons::paint(ui.painter(), Rect::from_center_size(pos2(left + 14.0, r.center().y), vec2(18.0, 18.0)), Icon::Paste, ink);
        left += 32.0;
    }
    // Its key at the right.
    let mut right = r.right() - 8.0;
    let key = crate::keys::label(Cmd::Confirm);
    if ready && !key.is_empty() {
        let g = ui.painter().layout_no_wrap(key, theme::regular(11.5), small);
        if g.size().x < r.width() * 0.3 {
            right -= g.size().x;
            ui.painter().galley(pos2(right, r.center().y - g.size().y / 2.0), g, small);
            right -= 6.0;
        }
    }
    let (font, under) = (theme::bold(15.0), theme::regular(12.0));
    let text = widgets::elide(ui, text, &font, right - left);
    let about = widgets::elide(ui, &about, &under, right - left);
    ui.painter().text(pos2(left, r.center().y - 7.5), Align2::LEFT_CENTER, text, font, ink);
    ui.painter().text(pos2(left, r.center().y + 9.0), Align2::LEFT_CENTER, about, under, small);
    let resp = if ready { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    resp.clicked()
}

/// A box's size in blocks, `12 x 8 x 16`.
fn sizes((lo, hi): ([i32; 3], [i32; 3])) -> String {
    format!("{} \u{d7} {} \u{d7} {}", hi[0] - lo[0] + 1, hi[1] - lo[1] + 1, hi[2] - lo[2] + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The size of a box and how many blocks that is.
    #[test]
    fn a_box_says_its_size_in_blocks() {
        let b = ([-4, 60, 8], [3, 67, 11]);
        assert_eq!(volume(b), 8 * 8 * 4);
        assert_eq!(sizes(b), "8 \u{d7} 8 \u{d7} 4");
        // One cell of the game's biomes is 4 blocks each way, never 1.
        let cell = crate::edit::tools::whole_cells([5, 64, -1], [5, 64, -1]);
        assert_eq!(sizes(cell), "4 \u{d7} 4 \u{d7} 4");
    }

    /// A box drawn wider than its number can be set to is not cut short by being shown.
    #[test]
    fn a_very_wide_box_stays_as_wide() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut map = MapView::new("no-such-world".into(), crate::world::Edition::Java);
        map.sel_box = Some(([-3000, 60, 0], [2999, 70, 9]));
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| box_rows(ui, &mut map, true));
            });
        }
        assert_eq!(map.sel_box, Some(([-3000, 60, 0], [2999, 70, 9])));
    }

    #[test]
    fn long_counts_are_grouped() {
        assert_eq!(grouped(7), "7");
        assert_eq!(grouped(1234), "1\u{2009}234");
        assert_eq!(grouped(1_234_567), "1\u{2009}234\u{2009}567");
    }
}
