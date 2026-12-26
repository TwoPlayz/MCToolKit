//! What the tool in hand puts into the world, docked under its settings in the World Explorer's
//! panel and always in the same place: the palette of blocks (Fill, Replace, the brush), the one
//! thing Place puts down, the biome, a cloud's effects, or what is on the clipboard. Each has its
//! list right there, to be searched and clicked; where the window is too low for a list, the choice
//! itself and a button that opens one.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Once, OnceLock};

use eframe::egui::{self, Align2, Color32, Id, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use crate::ctx_menu;
use crate::edit::states;
use crate::icons::{self, Icon};
use crate::item_picker::{self, Choice, display_name};
use crate::map_view::MapView;
use crate::theme;
use crate::widgets;
use crate::workspace::{EditTool, Workspace};
use crate::world_picker::UiEdition;

/// The side of a tile of what is chosen, and the least side of a cell in a grid.
const TILE: f32 = 34.0;
const CELL: f32 = 32.0;
/// A row of a list with names.
const ROW: f32 = 26.0;
/// Under this much room for the settings and the picker together there is no list.
const LOW: f32 = 330.0;

/// How tall the picker is when it and the tool's settings share `room`: a little under half, and in a
/// tall window all that the settings do not need. In the same place for every tool.
pub fn height(room: f32) -> f32 {
    if room < LOW { TILE } else { (room * 0.43).max(room - 380.0).clamp(180.0, 620.0) }
}

/// What is chosen here now.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Blocks,
    Place,
    Biome,
    Effects,
    Copy,
}

fn kind(ws: &Workspace) -> Kind {
    let m = &ws.map;
    if m.paste.is_some() {
        Kind::Copy
    } else if m.place.is_some() {
        Kind::Place
    } else if m.biome_tool() {
        Kind::Biome
    } else if m.cloud.is_some() || m.sel_entity.as_ref().is_some_and(|e| crate::cloud::is_cloud(e)) {
        Kind::Effects
    } else {
        Kind::Blocks
    }
}

/// Draws the picker in `r` (see [`height`]).
pub fn show(ui: &mut Ui, ws: &mut Workspace, r: Rect, status: &mut String) {
    crate::lap!("tool picker");
    // (Nothing fits in a window of hardly any size, as one is while it is minimized.)
    if r.width() <= 80.0 {
        return;
    }
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::top_down(egui::Align::LEFT)));
    child.set_clip_rect(r.expand(3.0));
    let ui = &mut child;
    ui.spacing_mut().item_spacing = vec2(4.0, 5.0);
    let low = r.height() < 100.0;
    let lists = item_picker::prepared(ui.ctx());
    match kind(ws) {
        // (Right after the program's start: they take a moment, for which the window does not stand still.)
        Kind::Blocks | Kind::Place | Kind::Biome if !lists => widgets::waiting(ui, r, "lists"),
        Kind::Blocks => blocks(ui, &mut ws.map, low),
        Kind::Place => place(ui, &mut ws.map, low),
        Kind::Biome => biomes(ui, ws, low),
        Kind::Effects => effects(ui, ws, low, status),
        Kind::Copy => copy(ui, ws, low),
    }
    if lists {
        ahead();
    }
}

/// Has every picture of the lists made ahead, once, as soon as one of them is seen: what is on screen comes first, then
/// the blocks, the items, the mobs and the effects. So they are there when a list is scrolled or another is opened.
fn ahead() {
    static ASKED: Once = Once::new();
    // (The world that comes in goes before them, and so does one that is just about to.)
    if !ASKED.is_completed() || crate::gpu_world::STATS.uploaded.load(Relaxed) > 0 {
        icons::hold_back();
    }
    ASKED.call_once(|| {
        item_picker::pictures_ahead(item_picker::blocks().iter().chain(item_picker::things()).chain(item_picker::mobs()).map(|c| &c.2));
        item_picker::pictures_ahead(crate::effects::cloud_effect_names().iter().map(|id| crate::effects::icon_texture(id)));
    });
}

/// Takes up what is under the pointer as the tool's choice, as the game's middle click does: the
/// biome there for the Biome tool, else the block (with its state) for whatever puts blocks in.
pub fn take_under_pointer(ws: &mut Workspace) {
    let Some(at) = ws.map.pointed_at else { return };
    match kind(ws) {
        Kind::Biome => {
            if let Some(id) = biome_here(ws, None) {
                ws.map.biome.id = id;
            }
        }
        Kind::Place => {
            if let (Some(s), Some(m)) = (ws.map.block_state_at(at), ws.map.place.as_mut()) {
                (m.pick, m.turns) = (s.name, 0);
            }
        }
        Kind::Blocks => {
            if let Some(s) = ws.map.block_state_at(at) {
                ws.map.choose_block(s);
            }
        }
        Kind::Effects | Kind::Copy => {}
    }
}

// ---------------------------------------------------------------------------------------------
// The parts every picker is made of
// ---------------------------------------------------------------------------------------------

/// Air's picture: nothing, crossed out.
fn air_picture(ui: &Ui, r: Rect) {
    let r = r.shrink(r.width() * 0.14);
    let ink = Stroke::new(1.5_f32, theme::text_muted());
    ui.painter().rect_stroke(r, theme::radius(3), ink, StrokeKind::Inside);
    ui.painter().line_segment([r.left_bottom() + vec2(2.0, -2.0), r.right_top() + vec2(-2.0, 2.0)], ink);
}

/// The picture of a block, item or mob, or its name in small letters where the game has none.
pub fn block_picture(ui: &Ui, r: Rect, id: &str) {
    if crate::edit::tools::is_air(id) {
        return air_picture(ui, r);
    }
    match icons::item_icon_ready(ui.painter(), r, id, Color32::WHITE) {
        None => widgets::waiting(ui, r, id),
        Some(true) => {}
        Some(false) => {
            let font = theme::regular(9.0);
            let name = widgets::elide(ui, &display_name(id), &font, r.width() + 4.0);
            ui.painter().text(r.center(), Align2::CENTER_CENTER, name, font, theme::text_muted());
        }
    }
}

/// The name of what is put in: air says what putting it in does.
pub fn block_name(id: &str) -> String {
    if crate::edit::tools::is_air(id) { t!("tool_picker.air_erases").to_string() } else { display_name(id) }
}

/// A tile with the picture of one thing chosen.
fn tile(ui: &mut Ui, id: &str) -> Response {
    let (r, resp) = ui.allocate_exact_size(vec2(TILE, TILE), Sense::click());
    ui.painter().rect_filled(r, theme::radius(4), if resp.hovered() { theme::button_hover() } else { theme::button() });
    block_picture(ui, r.shrink(5.0), id);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A tile in a color (a biome's).
fn swatch(ui: &Ui, r: Rect, biome: &str) {
    let [red, green, blue] = crate::atlas::biome_color(biome);
    ui.painter().rect_filled(r, theme::radius(3), Color32::from_rgb(red, green, blue));
    ui.painter().rect_stroke(r, theme::radius(3), Stroke::new(1.0_f32, theme::wash(60)), StrokeKind::Inside);
}

/// Two lines beside a tile: the name of what is chosen, and something about it.
fn beside(ui: &mut Ui, name: &str, about: &str) {
    let w = ui.available_width().max(10.0);
    let (r, _) = ui.allocate_exact_size(vec2(w, TILE), Sense::hover());
    let (font, small) = (theme::bold(13.5), theme::regular(12.0));
    let name = widgets::elide(ui, name, &font, w - 4.0);
    if about.is_empty() {
        ui.painter().text(pos2(r.left() + 4.0, r.center().y), Align2::LEFT_CENTER, name, font, theme::text());
        return;
    }
    let about = widgets::elide(ui, about, &small, w - 4.0);
    ui.painter().text(pos2(r.left() + 4.0, r.top() + 9.5), Align2::LEFT_CENTER, name, font, theme::text());
    ui.painter().text(pos2(r.left() + 4.0, r.bottom() - 8.5), Align2::LEFT_CENTER, about, small, theme::text_muted());
}

/// The search field over a list: what is typed, and whether Enter was pressed in it (to take the
/// first match). It is never given the keyboard by itself: the tools' keys need it.
fn search(ui: &mut Ui, key: &str, hint: &str) -> (String, bool) {
    let id = Id::new(("tool-picker-search", key));
    let mut query: String = ui.ctx().data(|d| d.get_temp(id)).unwrap_or_default();
    let w = ui.available_width();
    let field = ui.add_sized([w, 28.0], egui::TextEdit::singleline(&mut query).hint_text(egui::RichText::new(hint).color(theme::text_dim())).margin(egui::Margin::symmetric(8, 5)));
    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if !query.is_empty() {
        let r = Rect::from_center_size(pos2(field.rect.right() - 14.0, field.rect.center().y), vec2(20.0, 20.0));
        let clear = ui.interact(r, id.with("clear"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(t!("common.clear"));
        icons::paint(ui.painter(), r.shrink(5.5), Icon::Close, if clear.hovered() { theme::strong() } else { theme::text_muted() });
        if clear.clicked() {
            query.clear();
        }
    }
    ui.ctx().data_mut(|d| d.insert_temp(id, query.clone()));
    (query, entered)
}

/// The places in `list` of what `query` finds (by name or id), kept until the search changes.
fn found(ctx: &egui::Context, key: &str, list: &[Choice], query: &str) -> Arc<Vec<usize>> {
    let id = Id::new(("tool-picker-found", key));
    if let Some((q, found)) = ctx.data(|d| d.get_temp::<(String, Arc<Vec<usize>>)>(id)) {
        if q == query {
            return found;
        }
    }
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_string).collect();
    let found: Arc<Vec<usize>> = Arc::new(list.iter().enumerate().filter(|(_, c)| words.iter().all(|w| c.3.contains(w.as_str()))).map(|(i, _)| i).collect());
    ctx.data_mut(|d| d.insert_temp(id, (query.to_string(), found.clone())));
    found
}

/// A scrolling area for the rest of the picker, back at its top when the search changes.
fn scroll(ui: &Ui, key: &str, query: &str) -> egui::ScrollArea {
    let id = Id::new(("tool-picker-scrolled", key));
    let area = egui::ScrollArea::vertical().id_salt(("tool-picker-list", key)).auto_shrink(false);
    let before: String = ui.ctx().data(|d| d.get_temp(id)).unwrap_or_default();
    if before == query {
        return area;
    }
    ui.ctx().data_mut(|d| d.insert_temp(id, query.to_string()));
    area.vertical_scroll_offset(0.0)
}

fn nothing_found(ui: &mut Ui) {
    ui.add_space(4.0);
    ui.label(egui::RichText::new(t!("item_picker.nothing_matches")).color(theme::text_dim()));
}

/// How a row or cell that can be picked looks: chosen, or under the pointer.
fn lit(ui: &Ui, r: Rect, chosen: bool, hovered: bool) {
    if chosen {
        ui.painter().rect_filled(r, theme::radius(3), theme::accent_wash(0.3));
        ui.painter().rect_stroke(r, theme::radius(3), Stroke::new(1.2_f32, theme::accent()), StrokeKind::Inside);
    } else if hovered {
        ui.painter().rect_filled(r, theme::radius(3), theme::button_hover());
    }
}

/// A row with a picture (drawn by `icon` in the box it is given), a name, and something small at
/// the right.
pub fn row(ui: &mut Ui, chosen: bool, name: &str, right: &str, icon: impl FnOnce(&Ui, Rect)) -> Response {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    if !ui.is_rect_visible(r) {
        return resp;
    }
    lit(ui, r, chosen, resp.hovered());
    icon(ui, Rect::from_center_size(pos2(r.left() + 16.0, r.center().y), vec2(18.0, 18.0)));
    let mut room = r.width() - 38.0;
    if !right.is_empty() {
        let used = ui.painter().text(pos2(r.right() - 8.0, r.center().y), Align2::RIGHT_CENTER, right, theme::regular(12.0), theme::text_muted());
        room -= used.width() + 10.0;
    }
    let font = theme::regular(13.5);
    let name = widgets::elide(ui, name, &font, room);
    ui.painter().text(pos2(r.left() + 32.0, r.center().y), Align2::LEFT_CENTER, name, font, theme::text());
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A list with names, of what `query` finds; gives the id clicked (or the first one, on Enter).
fn rows(ui: &mut Ui, key: &str, list: &[Choice], query: &str, entered: bool, chosen: &str, icon: impl Fn(&Ui, Rect, &Choice)) -> Option<String> {
    let found = found(ui.ctx(), key, list, query);
    if found.is_empty() {
        nothing_found(ui);
        return None;
    }
    let mut picked = found.first().filter(|_| entered && !query.is_empty()).map(|i| list[*i].0.clone());
    // (Set out here: the scrolling reckons with the gap between the rows too.)
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut area = scroll(ui, key, query);
    // What was chosen elsewhere (before, or with a middle click) is scrolled to.
    let seen_id = Id::new(("tool-picker-seen", key));
    if ui.ctx().data(|d| d.get_temp::<String>(seen_id)).as_deref() != Some(chosen) {
        if let Some(at) = found.iter().position(|i| list[*i].0 == chosen) {
            area = area.vertical_scroll_offset((at as f32 * ROW - ui.available_height() / 2.0).max(0.0));
        }
        ui.ctx().data_mut(|d| d.insert_temp(seen_id, chosen.to_string()));
    }
    area.show_rows(ui, ROW, found.len(), |ui, range| {
        ui.set_width((ui.available_width() - 8.0).max(0.0));
        for i in range {
            let c = &list[found[i]];
            if row(ui, c.0 == chosen, &c.1, "", |ui, r| icon(ui, r, c)).clicked() {
                picked = Some(c.0.clone());
            }
        }
    });
    // (One clicked here is in view already: the list stays where it is.)
    if let Some(p) = &picked {
        ui.ctx().data_mut(|d| d.insert_temp(seen_id, p.clone()));
    }
    picked
}

/// A grid of pictures, the names on hover: `first` (air and what was used lately) in a row of its
/// own over all that `query` finds. With `mixes`, each has a + that adds it to what is chosen.
/// Gives the id clicked and whether it is to be added.
fn grid(ui: &mut Ui, key: &str, list: &[Choice], query: &str, entered: bool, first: &[String], chosen: &[&str], mixes: bool) -> Option<(String, bool)> {
    const GAP: f32 = 2.0;
    let found = found(ui.ctx(), key, list, query);
    let width = (ui.available_width() - 8.0).max(CELL);
    let columns = (((width + GAP) / (CELL + GAP)).floor() as usize).max(1);
    let side = (width - GAP * (columns - 1) as f32) / columns as f32;
    let first = &first[..first.len().min(columns)];
    let lead = usize::from(!first.is_empty());
    if found.is_empty() && lead == 0 {
        nothing_found(ui);
        return None;
    }
    let mut picked = found.first().filter(|_| entered && !query.is_empty()).map(|i| (list[*i].0.clone(), false));
    ui.spacing_mut().item_spacing = vec2(GAP, GAP);
    scroll(ui, key, query).show_rows(ui, side, lead + found.len().div_ceil(columns), |ui, range| {
        for at in range {
            ui.horizontal(|ui| {
                let ids: Vec<&str> = if at < lead {
                    first.iter().map(String::as_str).collect()
                } else {
                    found.iter().skip((at - lead) * columns).take(columns).map(|i| list[*i].0.as_str()).collect()
                };
                for id in ids {
                    let (r, resp) = ui.allocate_exact_size(vec2(side, side), Sense::click());
                    lit(ui, r, chosen.contains(&id), resp.hovered());
                    block_picture(ui, r.shrink(4.0), id.trim_start_matches("ent:"));
                    // The + in the corner of the one under the pointer.
                    let plus = Rect::from_min_size(pos2(r.right() - 14.0, r.top()), vec2(14.0, 14.0));
                    let on_plus = mixes && ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| plus.contains(p));
                    if mixes && resp.hovered() {
                        ui.painter().rect_filled(plus, theme::radius(3), if on_plus { theme::accent() } else { theme::chip() });
                        icons::paint(ui.painter(), plus.shrink(3.0), Icon::Plus, if on_plus { Color32::WHITE } else { theme::text() });
                    }
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_ui(|ui| {
                        ui.label(egui::RichText::new(block_name(id)).color(theme::text()));
                        if mixes {
                            ui.label(egui::RichText::new(t!("tool_picker.click_to_use_it_alone_or_mix")).size(12.0).color(theme::text_muted()));
                        }
                    });
                    if resp.clicked() {
                        picked = Some((id.to_string(), mixes && (on_plus || ui.input(|i| i.modifiers.command))));
                    }
                }
            });
            if at < lead && !found.is_empty() {
                // (A line under the first row, in the gap: every row is as tall as the others.)
                let y = ui.cursor().top() - GAP / 2.0;
                ui.painter().hline(ui.min_rect().left()..=ui.min_rect().left() + width, y, Stroke::new(1.0_f32, theme::separator()));
            }
        }
    });
    picked
}

// ---------------------------------------------------------------------------------------------
// The palette
// ---------------------------------------------------------------------------------------------

/// What fills the first row of the blocks until enough were used.
const USUAL: [&str; 11] = ["stone", "dirt", "grass_block", "oak_planks", "cobblestone", "glass", "water", "sand", "oak_log", "stone_bricks", "white_concrete"];

/// The blocks used lately, and the usual ones after them.
fn lately(map: &MapView) -> impl Iterator<Item = String> + '_ {
    let usual = USUAL.iter().map(|b| format!("minecraft:{b}")).filter(|b| !map.recent_blocks.contains(b));
    map.recent_blocks.iter().cloned().chain(usual)
}

/// The states of a block of the palette, each going to its next value on a click, and Remove.
fn block_menu(ui: &mut Ui, state: &mut mctk_java::BlockState, last: bool) -> bool {
    ctx_menu::widen(ui, 230.0);
    ui.label(egui::RichText::new(block_name(&state.name)).font(theme::bold(13.5)).color(theme::text()));
    let props = states::properties(&state.name);
    for (key, values) in props {
        let now = state.properties.get(key).cloned().unwrap_or_default();
        let next = values.iter().position(|v| *v == now).map_or(0, |at| (at + 1) % values.len());
        let turn = |p: &egui::Painter, r: Rect, ink: Color32| icons::paint(p, r, Icon::Rename, ink);
        if ctx_menu::painted_keep(ui, &format!("{}: {now}", crate::explorer_ui::capitalized(key)), "", true, turn) {
            state.properties.insert(key.clone(), values[next].clone());
        }
    }
    if !props.is_empty() {
        ctx_menu::separator(ui);
    }
    ctx_menu::item(ui, Icon::Trash, t!("explorer_ui.remove_from_the_palette"), "", !last)
}

/// A block's state in a few words, for beside its tile ("Facing: north, Half: bottom").
fn state_text(s: &mctk_java::BlockState) -> String {
    s.properties.iter().filter(|(_, v)| *v != "false").map(|(k, v)| format!("{}: {v}", crate::explorer_ui::capitalized(k))).collect::<Vec<_>>().join(", ")
}

/// The blocks put in as tiles: a click opens a block's states, the cross in its corner takes it
/// out of the mix. One alone has its name beside it.
fn palette_tiles(ui: &mut Ui, map: &mut MapView, room: f32) {
    let last = map.block_palette.len() <= 1;
    let mut remove = None;
    let mut tiles = |ui: &mut Ui, palette: &mut Vec<mctk_java::BlockState>| {
        for (i, s) in palette.iter_mut().enumerate() {
            let resp = tile(ui, &s.name);
            let cross = Rect::from_min_size(pos2(resp.rect.right() - 14.0, resp.rect.top()), vec2(14.0, 14.0));
            let on_cross = !last && ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| cross.contains(p));
            if !last && resp.hovered() {
                ui.painter().rect_filled(cross, theme::radius(3), if on_cross { theme::RED } else { theme::chip() });
                icons::paint(ui.painter(), cross.shrink(3.5), Icon::Close, if on_cross { Color32::WHITE } else { theme::text() });
            }
            if on_cross && resp.clicked() {
                remove = Some(i);
                continue;
            }
            ctx_menu::dropdown(ui, &resp, |ui, _| {
                if block_menu(ui, s, last) {
                    remove = Some(i);
                }
            });
            if !ctx_menu::is_open_for(ui.ctx(), &resp) {
                let tip = if last { t!("tool_picker.what_is_put_in_click_for_its_states", name = block_name(&s.name)) } else { t!("tool_picker.mixed_evenly_with_the_others", name = block_name(&s.name)) };
                resp.on_hover_text(tip);
            }
        }
    };
    if last {
        ui.horizontal(|ui| {
            tiles(ui, &mut map.block_palette);
            if let Some(s) = map.block_palette.first() {
                beside(ui, &block_name(&s.name), &state_text(s));
            }
        });
    } else {
        egui::ScrollArea::vertical().id_salt("tool-picker-palette").max_height(room).auto_shrink([false, true]).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                tiles(ui, &mut map.block_palette);
                // (Said where it fits beside them, however long it is in this language.)
                let (n, said) = (map.block_palette.len() as f32, t!("explorer_ui.mixed_evenly"));
                let w = ui.painter().layout_no_wrap(said.to_string(), theme::regular(12.0), theme::text_muted()).size().x;
                if n * (TILE + 4.0) + w + 2.0 < ui.max_rect().width() {
                    ui.label(egui::RichText::new(said).font(theme::regular(12.0)).color(theme::text_muted()));
                }
            });
        });
    }
    if let Some(i) = remove {
        map.unmix_block(i);
    }
}

/// The palette: the blocks put in as tiles, and every block to choose from.
fn blocks(ui: &mut Ui, map: &mut MapView, low: bool) {
    if low {
        // No room for the list: the tiles, and a button that opens it.
        ui.horizontal(|ui| {
            let open = widgets::button(ui, Some(Icon::Palette), "", 36.0, true).on_hover_text(t!("tool_picker.choose_another_block"));
            ctx_menu::dropdown(ui, &open, |ui, _| {
                if let Some(id) = item_picker::show_blocks(ui, "") {
                    map.choose_block(states::default_state(&id));
                }
            });
            palette_tiles(ui, map, TILE);
        });
        return;
    }
    palette_tiles(ui, map, TILE * 2.0 + 4.0);
    let (query, entered) = search(ui, "blocks", t!("tool_picker.search_blocks"));
    // Air first, then what was used lately (the usual ones until then); a search has them only when
    // it finds them.
    let words = query.trim().to_lowercase();
    let first: Vec<String> = if words.is_empty() {
        std::iter::once("minecraft:air".to_string()).chain(lately(map)).collect()
    } else if format!("minecraft:air {}", t!("tool_picker.air_erases").to_lowercase()).contains(&words) {
        vec!["minecraft:air".to_string()]
    } else {
        Vec::new()
    };
    let chosen: Vec<&str> = map.block_palette.iter().map(|s| s.name.as_str()).collect();
    let picked = grid(ui, "blocks", item_picker::blocks(), &query, entered, &first, &chosen, true);
    if let Some((id, mix)) = picked {
        let state = states::default_state(&id);
        if mix {
            map.mix_block(state);
        } else {
            map.choose_block(state);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Place
// ---------------------------------------------------------------------------------------------

/// The one thing Place puts down: a block, an item that stands on its own, or a mob, each in a list
/// of its own.
fn place(ui: &mut Ui, map: &mut MapView, low: bool) {
    use crate::map_view::PlaceKind;
    let mut first: Vec<String> = lately(map).collect();
    let Some(m) = map.place.as_mut() else { return };
    let mut picked: Option<String> = None;
    if low {
        ui.horizontal(|ui| {
            let resp = tile(ui, &pick_picture(m)).on_hover_text(t!("tool_picker.choose_what_to_put_down"));
            ctx_menu::dropdown(ui, &resp, |ui, _| picked = item_picker::show_placeable(ui, &m.pick));
            beside(ui, &display_name(m.id()), "");
        });
    } else {
        // The tab: of what is picked, until another is looked at (a middle click may have picked it).
        let tab_id = Id::new("tool-picker-place-tab");
        let own = match m.kind() {
            PlaceKind::Block => 0usize,
            PlaceKind::Entity => 1,
            PlaceKind::Mob => 2,
        };
        let (tab, of) = ui.ctx().data(|d| d.get_temp::<(usize, String)>(tab_id)).unwrap_or_default();
        let mut tab = if of == m.pick { tab } else { own };
        let w = ui.available_width();
        widgets::segmented(ui, &mut tab, &[t!("common.block"), t!("common.item"), t!("tool_picker.mob")], w, true);
        let hint = [t!("tool_picker.search_blocks"), t!("tool_picker.search_items"), t!("tool_picker.search_mobs")][tab.min(2)];
        let (query, entered) = search(ui, ["place-blocks", "place-items", "place-mobs"][tab.min(2)], hint);
        picked = match tab {
            0 => {
                // (What is picked is always in the first row, so it is seen.)
                let columns = 5;
                if own == 0 && !first.iter().take(columns).any(|b| *b == m.pick) {
                    first.insert(0, m.pick.clone());
                }
                let first = if query.trim().is_empty() { first.as_slice() } else { &[] };
                grid(ui, "place-blocks", item_picker::blocks(), &query, entered, first, &[m.pick.as_str()], false).map(|(id, _)| id)
            }
            1 => rows(ui, "place-items", item_picker::things(), &query, entered, &m.pick, |ui, r, c| block_picture(ui, r, &c.2)),
            _ => rows(ui, "place-mobs", item_picker::mobs(), &query, entered, m.pick.trim_start_matches("mob:"), |ui, r, c| block_picture(ui, r, &c.2)).map(|id| format!("mob:{id}")),
        };
        let of = picked.clone().unwrap_or_else(|| m.pick.clone());
        ui.ctx().data_mut(|d| d.insert_temp(tab_id, (tab, of)));
    }
    if let Some(key) = picked {
        m.turns = 0;
        m.pick = key.clone();
        if m.kind() == PlaceKind::Block {
            map.used_block(&key);
        }
    }
}

/// What pictures the thing Place puts down (a mob: its spawn egg).
pub fn pick_picture(m: &crate::map_view::PlaceMode) -> String {
    if m.pick.starts_with("mob:") {
        item_picker::mobs().iter().find(|c| c.0 == m.id()).map_or_else(|| m.id().to_string(), |c| c.2.clone())
    } else {
        m.id().to_string()
    }
}

// ---------------------------------------------------------------------------------------------
// Biomes
// ---------------------------------------------------------------------------------------------

/// The biome where the pointer is (or last was). From the picture of the map on the land; well
/// under it, where caves have biomes of their own, from the chunk, read again when the pointer goes
/// to another cell of 4 blocks or the world changes.
fn biome_here(ws: &Workspace, ctx: Option<&egui::Context>) -> Option<String> {
    let at = ws.map.pointed_at?;
    let deep = ws.map.surface_y(at[0], at[2]).is_some_and(|y| at[1] < y - 8);
    if !deep {
        if let Some(b) = ws.map.image_biome(at[0], at[2]) {
            return Some(if b.contains(':') { b } else { format!("minecraft:{b}") });
        }
    }
    let Some(ctx) = ctx else { return ws.biome_at(at) };
    // (The same cell of another world or dimension has a biome of its own.)
    type Key = (std::path::PathBuf, String, [i32; 3], u64);
    let key: Key = (ws.path.clone(), ws.map.dimension.clone(), at.map(|v| v.div_euclid(4)), ws.map.edits.read().map_or(0, |l| l.generation));
    let id = Id::new("tool-picker-biome-here");
    if let Some((k, v)) = ctx.data(|d| d.get_temp::<(Key, Option<String>)>(id)) {
        if k == key {
            return v;
        }
    }
    let v = ws.biome_at(at);
    ctx.data_mut(|d| d.insert_temp(id, (key, v.clone())));
    v
}

/// The biomes a world of this edition can hold (the console games and Bedrock have not every one of the
/// newest Java's), and what their list is called.
fn held(edition: UiEdition) -> (&'static str, &'static [Choice]) {
    static CONSOLE: OnceLock<Vec<Choice>> = OnceLock::new();
    static BEDROCK: OnceLock<Vec<Choice>> = OnceLock::new();
    let only = |keeps: fn(&str) -> bool| item_picker::biomes().iter().filter(|c| keeps(&c.0)).cloned().collect::<Vec<_>>();
    match edition {
        UiEdition::Java => ("biomes", item_picker::biomes()),
        UiEdition::Bedrock => ("biomes-bedrock", BEDROCK.get_or_init(|| only(|b| mctk_mapping::mappings().java_biome_to_bedrock(b).is_some()))),
        _ => ("biomes-console", CONSOLE.get_or_init(|| only(|b| mctk_convert::console_biome_id(b).is_some()))),
    }
}

/// The biome set, the one under the pointer with a click (or its key) to take it, and all of them.
fn biomes(ui: &mut Ui, ws: &mut Workspace, low: bool) {
    let here = biome_here(ws, Some(ui.ctx()));
    let mut picked: Option<String> = None;
    let id = ws.map.biome.id.clone();
    let (key, list) = held(ws.edition);
    ui.horizontal(|ui| {
        let (r, resp) = ui.allocate_exact_size(vec2(TILE, TILE), if low { Sense::click() } else { Sense::hover() });
        ui.painter().rect_filled(r, theme::radius(4), if low && resp.hovered() { theme::button_hover() } else { theme::button() });
        swatch(ui, r.shrink(6.0), &id);
        if low {
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(t!("explorer_ui.the_biome_to_paint_click_to_choose_search"));
            ctx_menu::dropdown(ui, &resp, |ui, _| picked = item_picker::show_biomes(ui, key, list, Some(&id)));
        }
        beside_biome(ui, &id, here.as_deref(), &mut picked);
    });
    if !low {
        let (query, entered) = search(ui, "biomes", t!("tool_picker.search_biomes"));
        picked = picked.or(rows(ui, key, list, &query, entered, &id, |ui, r, c| swatch(ui, r.shrink(1.0), &c.0)));
    }
    if let Some(id) = picked {
        ws.map.biome.id = id;
    }
}

/// Beside the biome's tile: its name, and under it the biome under the pointer, which a click takes.
fn beside_biome(ui: &mut Ui, id: &str, here: Option<&str>, picked: &mut Option<String>) {
    let w = ui.available_width().max(10.0);
    let (r, _) = ui.allocate_exact_size(vec2(w, TILE), Sense::hover());
    let (font, small) = (theme::bold(13.5), theme::regular(12.0));
    let name = widgets::elide(ui, &display_name(id), &font, w - 4.0);
    ui.painter().text(pos2(r.left() + 4.0, r.top() + 9.5), Align2::LEFT_CENTER, name, font, theme::text());
    let line = Rect::from_min_max(pos2(r.left(), r.top() + 18.0), r.max);
    let resp = ui.interact(line, ui.id().with("biome-here"), Sense::click());
    let can = here.is_some_and(|h| h != id);
    if can && resp.hovered() {
        ui.painter().rect_filled(line, theme::radius(3), theme::button_hover());
    }
    let text = t!("explorer_ui.here", here = here.map_or_else(|| "-".to_string(), display_name));
    let key = crate::keys::label(crate::keys::Cmd::ToolPick);
    let text = if can && !key.is_empty() { format!("{text} ({key})") } else { text };
    let text = widgets::elide(ui, &text, &small, w - 8.0);
    ui.painter().text(pos2(line.left() + 4.0, line.center().y), Align2::LEFT_CENTER, text, small, if can && resp.hovered() { theme::text() } else { theme::text_muted() });
    if can {
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(t!("tool_picker.the_biome_under_the_pointer_take_it"));
        if resp.clicked() {
            *picked = here.map(str::to_string);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// A cloud's effects
// ---------------------------------------------------------------------------------------------

/// The effects of the cloud about to be placed, or of the one selected (changed in the world as
/// they are set).
fn effects(ui: &mut Ui, ws: &mut Workspace, low: bool, status: &mut String) {
    if let Some(m) = ws.map.cloud.as_mut() {
        effect_list(ui, &mut m.cloud, low);
        return;
    }
    let Some(pos) = ws.map.sel_entity.as_ref().and_then(|e| crate::map_view::tag_pos(e)) else { return };
    let mut change = None;
    if let Some((_, working, edited)) = ws.map.cloud_edit.as_mut() {
        let before = working.clone();
        effect_list(ui, working, low);
        if *working != before {
            change = Some(EditTool::UpdateCloud { at: pos, cloud: working.clone(), stroke: *edited });
            *edited = true;
        }
    }
    // (Changes come as the numbers are dragged: only what went wrong is said.)
    if let Some(Err(e)) = change.map(|t| ws.run_edit(t)) {
        *status = e;
    }
}

fn effect_picture(ui: &Ui, r: Rect, id: &str) {
    if icons::texture_ready(ui.painter(), r, &crate::effects::icon_texture(id)).is_none() {
        widgets::waiting(ui, r, id);
    }
}

/// The effects a cloud has, each with its strength and time, and the ones it can be given.
fn effect_list(ui: &mut Ui, cloud: &mut crate::cloud::Cloud, low: bool) {
    let mut add: Option<String> = None;
    let mut remove = None;
    if low {
        ui.horizontal(|ui| {
            let open = widgets::button(ui, Some(Icon::Plus), t!("explorer_ui.add_an_effect"), 0.0, true);
            ctx_menu::dropdown(ui, &open, |ui, _| {
                ctx_menu::widen(ui, 230.0);
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    for id in crate::effects::cloud_effect_names() {
                        let has = cloud.effects.iter().position(|e| e.id == *id);
                        if row(ui, has.is_some(), &display_name(id), "", |ui, r| effect_picture(ui, r, id)).clicked() {
                            match has {
                                Some(i) => remove = Some(i),
                                None => add = Some((*id).to_string()),
                            }
                        }
                    }
                });
            });
            ui.label(egui::RichText::new(cloud.effects.iter().map(|e| display_name(&e.id)).collect::<Vec<_>>().join(", ")).color(theme::text_muted()));
        });
    } else {
        let (query, entered) = search(ui, "effects", t!("tool_picker.search_effects"));
        let words = query.to_lowercase();
        let mut entered = entered && !words.is_empty();
        scroll(ui, "effects", &query).show(ui, |ui| {
            ui.set_width((ui.available_width() - 8.0).max(0.0));
            ui.spacing_mut().item_spacing.y = 1.0;
            for (i, e) in cloud.effects.iter_mut().enumerate() {
                let resp = row(ui, true, &display_name(&e.id), "    ", |ui, r| effect_picture(ui, r, &e.id));
                let cross = Rect::from_center_size(pos2(resp.rect.right() - 13.0, resp.rect.center().y), vec2(9.0, 9.0));
                icons::paint(ui.painter(), cross, Icon::Close, if resp.hovered() { theme::strong() } else { theme::text_muted() });
                if resp.on_hover_text(t!("explorer_ui.remove_this_effect")).clicked() {
                    remove = Some(i);
                }
                // Its strength and time, on one line.
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.add(egui::DragValue::new(&mut e.level).range(1..=255).prefix(format!("{} ", t!("common.level")))).on_hover_text(t!("explorer_ui.strength_i_is_level_1_ii_is_level_2"));
                    ui.add_enabled(!e.forever, egui::DragValue::new(&mut e.seconds).range(1..=1_000_000).suffix(" s")).on_hover_text(t!("explorer_ui.how_long_the_effect_lasts_on_whoever_it"));
                    if ui.selectable_label(e.forever, "\u{221e}").on_hover_text(t!("explorer_ui.it_never_wears_off")).clicked() {
                        e.forever = !e.forever;
                    }
                });
                ui.add_space(3.0);
            }
            for id in crate::effects::cloud_effect_names() {
                let name = display_name(id);
                if cloud.effects.iter().any(|e| e.id == *id) || !(words.is_empty() || name.to_lowercase().contains(&words) || id.contains(&words)) {
                    continue;
                }
                if row(ui, false, &name, "", |ui, r| effect_picture(ui, r, id)).on_hover_text(t!("explorer_ui.add_an_effect")).clicked() || std::mem::take(&mut entered) {
                    add = Some((*id).to_string());
                }
            }
        });
    }
    if let Some(i) = remove {
        cloud.effects.remove(i);
    }
    if let Some(id) = add {
        cloud.effects.push(crate::cloud::CloudEffect::new(&id));
    }
}

// ---------------------------------------------------------------------------------------------
// The clipboard
// ---------------------------------------------------------------------------------------------

/// The kinds of block in what was copied, most first (kept until something else is copied).
fn copied(ctx: &egui::Context, clip: &crate::edit::tools::Clipboard) -> Arc<Vec<(String, usize)>> {
    let id = Id::new("tool-picker-copied");
    let key = (clip.blocks.as_ptr() as usize, clip.blocks.len());
    if let Some((k, list)) = ctx.data(|d| d.get_temp::<((usize, usize), Arc<Vec<(String, usize)>>)>(id)) {
        if k == key {
            return list;
        }
    }
    let mut per = vec![0usize; clip.palette.len()];
    for b in &clip.blocks {
        if let Some(n) = per.get_mut(*b as usize) {
            *n += 1;
        }
    }
    let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
    for (s, n) in clip.palette.iter().zip(per).filter(|(s, n)| *n > 0 && !crate::edit::tools::is_air(&s.name)) {
        *counts.entry(&s.name).or_default() += n;
    }
    let mut list: Vec<(String, usize)> = counts.into_iter().map(|(k, n)| (k.to_string(), n)).collect();
    list.sort_by(|a, b| b.1.cmp(&a.1));
    let list = Arc::new(list);
    ctx.data_mut(|d| d.insert_temp(id, (key, list.clone())));
    list
}

/// What is about to be pasted: its size, and the blocks in it.
fn copy(ui: &mut Ui, ws: &Workspace, low: bool) {
    let Some(clip) = &ws.map.clipboard else { return };
    let list = copied(ui.ctx(), clip);
    let s = clip.size;
    let total: usize = list.iter().map(|(_, n)| n).sum();
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(TILE, TILE), Sense::hover());
        ui.painter().rect_filled(r, theme::radius(4), theme::button());
        match list.first() {
            Some((id, _)) => block_picture(ui, r.shrink(5.0), id),
            None => air_picture(ui, r.shrink(5.0)),
        }
        beside(ui, t!("tool_picker.on_the_clipboard"), &format!("{} \u{d7} {} \u{d7} {}, {}", s[0], s[1], s[2], crate::i18n::counted(total, "block")));
    });
    if low {
        return;
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    scroll(ui, "copied", "").show_rows(ui, ROW, list.len(), |ui, range| {
        ui.set_width((ui.available_width() - 8.0).max(0.0));
        for (id, n) in &list[range] {
            row(ui, false, &display_name(id), &n.to_string(), |ui, r| block_picture(ui, r, id)).on_hover_cursor(egui::CursorIcon::Default);
        }
    });
}

/// The tiles beside a tool's main button: what a press of it puts in (at most `most`, then how
/// many more). Gives how wide they are.
pub fn put_in(ui: &Ui, r: Rect, ws: &Workspace, most: usize) -> f32 {
    let side = r.height();
    let at = |i: usize| Rect::from_min_size(pos2(r.left() + i as f32 * (side * 0.62), r.top()), vec2(side, side));
    if ws.map.biome_tool() {
        swatch(ui, at(0).shrink(side * 0.2), &ws.map.biome.id);
        return side;
    }
    let palette = &ws.map.block_palette;
    let shown = palette.len().min(most.max(1));
    // (Overlapping, the first on top.)
    for i in (0..shown).rev() {
        let r = at(i).shrink(3.0);
        ui.painter().rect_filled(r, theme::radius(4), theme::button());
        ui.painter().rect_stroke(r, theme::radius(4), Stroke::new(1.0_f32, theme::deep()), StrokeKind::Outside);
        block_picture(ui, r.shrink(3.0), &palette[i].name);
    }
    side + (shown - 1) as f32 * side * 0.62
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A console world is offered only biomes it has a number for, Java every one there is.
    #[test]
    fn only_biomes_the_world_can_hold_are_listed() {
        let has = |edition, id: &str| held(edition).1.iter().any(|c| c.0 == format!("minecraft:{id}"));
        assert!(has(UiEdition::Java, "deep_dark") && has(UiEdition::Java, "desert"));
        assert!(!has(UiEdition::Ps3, "deep_dark") && !has(UiEdition::Ps3, "cherry_grove"));
        assert!(has(UiEdition::Ps3, "desert") && has(UiEdition::Ps3, "plains"));
    }
}
