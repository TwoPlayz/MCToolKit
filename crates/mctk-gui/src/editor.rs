//! The NBT Editor page.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Color32, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};

use crate::ctx_menu;
use crate::heads;
use crate::icons::{self, Icon};
use crate::nbt_view::NbtTree;
use crate::settings::Settings;
use crate::theme;
use crate::widgets;
use crate::workspace::{self, DocSource, InTheWay, Workspace};
use crate::world_picker::UiEdition;

pub const LEFT_PANEL: f32 = 242.0;

#[derive(Default)]
pub struct EditorPage {
    pub workspaces: Vec<Workspace>,
    pub current: usize,
    /// Showing the "Select a World to Edit" chooser while worlds are open ("+").
    pub choosing: bool,
    more_open: bool,
    /// Where the list of the world's files ended in the last frame.
    list_end: f32,
    confirm_close: bool,
    /// The "Save changes?" dialog is up.
    confirm_save: bool,
    /// Something else wrote to what is about to be saved, or has it open: whether to save all the same is asked first.
    in_the_way: Option<InTheWay>,
    /// That was answered with yes.
    sure: bool,
    /// The dialogs of the worlds that are also asked what to save them as.
    xbox_save: Option<crate::xbox_save::XboxDialog>,
    ps3_save: Option<crate::ps3_save::Ps3Dialog>,
    bedrock_save: Option<crate::bedrock_save::BedrockDialog>,
    /// That dialog is up because the app is closing.
    saving_to_quit: bool,
    /// How it then ended (saved, or not), for the app to act on.
    pub quit_answer: Option<bool>,
    /// A dialog with one OK button: icon, title and message.
    notice: Option<(Icon, String, String)>,
    pub status: String,
    /// A world being opened on a thread of its own (so a big one does not freeze the window): what it is called, and
    /// where it will arrive.
    opening: Option<(String, std::sync::mpsc::Receiver<Result<Workspace, String>>)>,
    /// The messages showing in the top-right corner, oldest first.
    toasts: crate::toasts::Toasts,
    /// The World Explorer's Prune tools (the Pruner's shapes, with no world of their own: they
    /// work on the open one).
    prune: crate::pruner::PruneTools,
}

/// A row of buttons in the middle of the dialog; the index of the one clicked.
fn centered_buttons(ui: &mut Ui, buttons: &[(Option<Icon>, &str)]) -> Option<usize> {
    const GAP: f32 = 8.0;
    // All one width, wider when a label (in some languages) needs it.
    let width = buttons.iter().fold(116.0_f32, |w, (icon, label)| {
        let text = ui.painter().layout_no_wrap(label.to_string(), theme::regular(14.0 * theme::ui_scale()), theme::text()).size().x;
        w.max(text + if icon.is_some() { 50.0 } else { 24.0 })
    });
    let total = buttons.len() as f32 * width + buttons.len().saturating_sub(1) as f32 * GAP;
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
        for (i, (icon, label)) in buttons.iter().enumerate() {
            if widgets::button(ui, *icon, label, width, true).clicked() {
                picked = Some(i);
            }
        }
    });
    picked
}

/// A dialog with a centerd title, message lines (`true` = dimmed) and a centerd row of buttons.
/// `Some(Some(i))` when button `i` was picked (Enter picks the first when `enter_first`),
/// `Some(None)` when it was dismissed (Esc or a click outside), `None` while it is still up.
pub(crate) fn dialog(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    lines: &[(String, bool)],
    buttons: &[(Option<Icon>, &str)],
    enter_first: bool,
) -> Option<Option<usize>> {
    let mut picked = None;
    let shown = crate::motion::modal(ctx, egui::Id::new(id)).show(ctx, |ui| {
        ui.set_width(340.0);
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(title).size(18.0).color(theme::strong()));
            ui.add_space(4.0);
            for (text, dim) in lines {
                let text = egui::RichText::new(text);
                ui.label(if *dim { text.color(theme::text_muted()) } else { text });
            }
            ui.add_space(10.0);
            picked = centered_buttons(ui, buttons);
            if enter_first && picked.is_none() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                picked = Some(0);
            }
        });
    });
    if picked.is_some() {
        Some(picked)
    } else if shown.should_close() {
        Some(None)
    } else {
        None
    }
}

/// "Save over newer changes?", for a world or file that something else wrote to since it was opened (or has open): whether to, once
/// answered.
fn save_over(ctx: &egui::Context, why: InTheWay, name: &str, backup: &str) -> Option<bool> {
    let (title, text) = match why {
        InTheWay::Newer => (t!("editor.save_over"), t!("editor.save_over_text", name = name)),
        InTheWay::InGame => (t!("editor.open_in_game"), t!("editor.open_in_game_text").into()),
    };
    let lines = [(text, false), (backup.into(), true)];
    let buttons = [(Some(Icon::Save), t!("editor.save_anyway")), (None, t!("common.cancel"))];
    dialog(ctx, "save-over", title, &lines, &buttons, false).map(|answer| answer == Some(0))
}

/// Saves a world where it was opened from, as its save dialog does when nothing is changed in that.
fn save_where_it_was(ws: &mut Workspace) -> Result<(), String> {
    // (One set of backups, of what was there before all of this.)
    let _stamp = mctk_console::pin_backup_stamp();
    if let Some(package) = ws.from_package.clone() {
        let details = crate::xbox_save::XboxDialog::new(ws.name.clone(), ws.package().as_deref(), "").details()?;
        let keyvault = crate::xbox_save::keyvault().map_err(|e| t!("common.keyvault", e = e))?;
        ws.save()?;
        return ws.pack_into(&package, &details, keyvault.as_deref());
    }
    ws.save()?;
    if let Some(file) = ws.console_file().filter(|_| ws.is_ps3()) {
        let dialog = crate::ps3_save::Ps3Dialog::for_save(ws.name.clone(), &file);
        if dialog.keeps_folder() {
            dialog.update_folder()?;
        }
    }
    Ok(())
}

/// The dialog shown after a save: success, nothing to do, or the error.
fn saved_notice(result: Result<String, String>, name: &str) -> (Icon, String, String) {
    match result {
        Ok(s) if s == t!("common.nothing_to_save") => (
            Icon::Info,
            t!("common.nothing_to_save").into(),
            t!("editor.there_were_no_changes_to_write").into(),
        ),
        Ok(s) => {
            let mut said = t!("editor.in", s = s, name = name);
            // (Put into a file of that name, it is named already: only the end of the sentence is still to come.)
            if s.contains(name) {
                said = s.trim_end_matches(',').chars().chain(said.chars().last()).collect();
            }
            (Icon::Check, t!("editor.save_successful").into(), said)
        }
        Err(e) => (Icon::Close, t!("editor.save_failed").into(), e),
    }
}

/// Whether two paths are the same file or folder, however they were spelled.
pub fn same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// What the page asks the app to do.
pub enum EditorRequest {
    None,
    PickWorld(UiEdition),
}

/// The centerd "Select a World to â€¦" card with the five edition tiles. Returns the
/// edition clicked; `more` draws the optional "More âŒ„" menu (NBT Editor only).
pub fn edition_chooser(
    ui: &mut Ui,
    title: &str,
    more: Option<&mut dyn FnMut(&mut Ui)>,
) -> Option<UiEdition> {
    let mut picked = None;
    let card = vec2(680.0, 202.0);
    let rect = Rect::from_center_size(ui.max_rect().center(), card);
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        widgets::card(ui, 19, |ui| {
            ui.set_width(card.x - 40.0);
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new(title).size(20.0).color(theme::strong()));
            });
            if let Some(more) = more {
                let r = Rect::from_min_size(
                    pos2(rect.right() - 80.0, rect.top() + 18.0),
                    vec2(60.0, 22.0),
                );
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
                more(&mut child);
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                for e in UiEdition::ALL {
                    if widgets::tile(ui, e.icon(), e.label(), vec2(120.0, 120.0), false, true, false)
                        .clicked()
                    {
                        picked = Some(e);
                    }
                }
            });
        });
    });
    crate::season::on_card(ui.painter(), rect, 2);
    picked
}

impl EditorPage {
    /// The worlds open in this page (not single NBT files).
    pub fn open_worlds(&self) -> Vec<(String, PathBuf)> {
        self.workspaces
            .iter()
            .filter(|w| !w.is_single_file())
            .map(|w| (w.edition.subject(&w.name), w.original.clone()))
            .collect()
    }

    /// Whether the page is a plain one: the choice of a world to edit, or the word that one is being opened.
    pub fn shows_no_world(&self) -> bool {
        self.opening.is_some() || self.workspaces.is_empty() || self.choosing
    }

    /// Whether the world open is shown in 3D.
    pub fn shows_3d(&self) -> bool {
        self.workspaces.get(self.current).is_some_and(|ws| ws.show_explorer && ws.map.draws_blocks())
    }

    /// Switches to the open workspace for `found` and says it was already open.
    fn already_open(&mut self, found: usize, what: &str) {
        self.current = found;
        self.choosing = false;
        self.notice = Some((
            Icon::Info,
            t!("editor.already_open").into(),
            t!("editor.is_already_open_in_the_nbt_editor_so_it", what = what),
        ));
    }

    /// For development: shows the open world's World Explorer, with the map placed by `preset`
    /// (see `MapView::dev_preset`).
    pub fn dev_show_explorer(&mut self, preset: Option<&str>) {
        if let Some(ws) = self.workspaces.get_mut(self.current) {
            ws.show_explorer = true;
            // MCTK_DEV_NBT: the world's level.dat open in the NBT editor instead.
            if std::env::var("MCTK_DEV_NBT").is_ok() {
                ws.show_explorer = false;
                let _ = ws.open_doc(DocSource::File(ws.path.join("level.dat")));
                return;
            }
            if let Some(p) = preset {
                ws.map.dev_preset(p);
            }
            // MCTK_DEV_FOLD=0|1|2: a control on the view folded out (search, view, dimension).
            if let Some(n) = std::env::var("MCTK_DEV_FOLD").ok().and_then(|s| s.parse().ok()) {
                ws.map.dev_fold(n);
            }
            // MCTK_DEV_LOCATE=x,y,z: as "Locate in Explorer" on something there.
            if let Ok(spec) = std::env::var("MCTK_DEV_LOCATE") {
                let v: Vec<f64> = spec.split(&[',', ';'][..]).filter_map(|s| s.trim().parse().ok()).collect();
                if let [x, y, z] = v[..] {
                    ws.map.locate(None, [x, y, z]);
                }
            }
            // MCTK_DEV_FIND=<name>: Search finds it. MCTK_DEV_PRUNE=x,z,w,h: a Prune box drawn.
            if let Ok(q) = std::env::var("MCTK_DEV_FIND") {
                ws.map.dev_find(&q);
            }
            if let Ok(spec) = std::env::var("MCTK_DEV_PRUNE") {
                ws.map.task = crate::map_view::Task::Prune;
                let v: Vec<f64> = spec.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                if let [x, z, w, h] = v[..] {
                    self.prune.dev_box(x, z, w, h);
                }
            }
            // MCTK_DEV_TOOL=rules|glide: a game rule box tool in hand (see `grf_boxes::dev_tool`).
            #[cfg(debug_assertions)]
            if let Ok(spec) = std::env::var("MCTK_DEV_TOOL") {
                crate::grf_boxes::dev_tool(ws, &spec);
            }
            // MCTK_DEV_EDIT=x0,y0,z0,x1,y1,z1;blocks|entities: selects a box and runs a tool on it
            // (for checking the edit tools in the real app).
            if let Ok(spec) = std::env::var("MCTK_DEV_EDIT") {
                let (coords, tool) = spec.split_once(';').unwrap_or((&spec, "blocks"));
                let v: Vec<i32> = coords.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                if tool == "chunks" {
                    ws.map.selected = v.chunks_exact(2).map(|c| (c[0], c[1])).collect();
                    let r = ws.run_edit(crate::workspace::EditTool::DeleteChunks);
                    eprintln!("dev edit: {r:?}");
                } else if v.len() == 6 {
                    ws.map.sel_box = Some(([v[0], v[1], v[2]], [v[3], v[4], v[5]]));
                    // `brush`: painting gold, a ball of 3 (shown where the pointer is).
                    if tool == "brush" {
                        ws.map.choose_block(crate::edit::states::default_state("minecraft:gold_block"));
                        ws.map.brush = Some(crate::map_view::BrushMode { radius: 3, ..Default::default() });
                        ws.map.sel_box = None;
                        return;
                    }
                    // `box`: just selected, in Box Select (its handles showing), or for the tool
                    // MCTK_DEV_TOOL says (see `explorer_ui::dev_tool`).
                    if tool == "box" {
                        ws.map.box_mode = true;
                        if let Ok(spec) = std::env::var("MCTK_DEV_TOOL") {
                            crate::explorer_ui::dev_tool(ws, &spec);
                        }
                        return;
                    }
                    // `copy`: copied, and placing it (the copy follows the pointer).
                    if tool == "copy" {
                        let r = ws.copy_box(false);
                        ws.map.paste = Some(crate::map_view::PasteMode { at: Some([v[0] + 18, v[1], v[2]]), ..Default::default() });
                        eprintln!("dev edit: {r:?}");
                        return;
                    }
                    let tool = match tool.strip_prefix("fill:") {
                        Some(block) => crate::workspace::EditTool::Fill(vec![crate::edit::states::default_state(block)]),
                        None if tool == "entities" => crate::workspace::EditTool::DeleteEntities,
                        None => crate::workspace::EditTool::DeleteBlocks,
                    };
                    let r = ws.run_edit(tool);
                    eprintln!("dev edit: {r:?}");
                }
            }
            if let Ok(spec) = std::env::var("MCTK_DEV_TOOL") {
                crate::explorer_ui::dev_tool(ws, &spec);
            }
        }
    }

    /// For screenshots (developer builds): puts the open world's map where a preset says (see `MapView::dev_preset`).
    #[cfg(debug_assertions)]
    pub fn dev_view(&mut self, preset: &str) {
        if let Some(ws) = self.workspaces.get_mut(self.current) {
            ws.map.dev_preset(preset);
        }
    }

    /// For screenshots (developer builds): the open console world's first game rules file in the
    /// GRF editor.
    #[cfg(debug_assertions)]
    pub fn dev_show_grf(&mut self) {
        let Some(ws) = self.workspaces.get_mut(self.current) else { return };
        let entries = ws.console.iter().flat_map(|s| s.archive.entries.iter().map(|e| e.name.clone()));
        let Some(name) = entries.into_iter().find(|n| workspace::is_grf_name(n)) else {
            eprintln!("dev grf: the world has no game rules file");
            return;
        };
        if let Err(e) = edit_grf(ws, DocSource::ConsoleEntry(name)) {
            eprintln!("dev grf: {e}");
        }
    }

    /// Opens a world without holding the window up: read on a thread of its own, it joins the open worlds when it is
    /// ready (see [`EditorPage::poll_open`]).
    pub fn open_world_in_background(&mut self, path: &Path, edition: UiEdition, settings: &Settings, ctx: &egui::Context) {
        if self.opening.is_some() {
            return;
        }
        if let Some(i) = self.workspaces.iter().position(|w| !w.is_single_file() && same_path(&w.original, path)) {
            // (The one something is being asked about stays in front.)
            if !self.asking() {
                let name = self.workspaces[i].edition.subject(&self.workspaces[i].name);
                self.already_open(i, &name);
            }
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let (p, settings, ctx2) = (path.to_path_buf(), settings.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Workspace::open(&p, edition, &settings, false, false));
            ctx2.request_repaint();
        });
        let name = path.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        self.opening = Some((name, rx));
        ctx.request_repaint();
    }

    /// Takes in the world being opened once it is ready (and says it is being opened while it is not).
    pub fn poll_open(&mut self, ctx: &egui::Context, settings: &Settings) {
        let Some((_, rx)) = &self.opening else { return };
        // (It does not come in front of a world that something is being asked about.)
        if self.asking() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        match rx.try_recv() {
            Ok(Ok(ws)) => {
                heads::prefetch(&settings.working_dir().join("heads"), ws.players().into_iter().map(|(label, _)| label));
                self.status.clear();
                self.workspaces.push(ws);
                self.current = self.workspaces.len() - 1;
                self.choosing = false;
                self.opening = None;
            }
            Ok(Err(e)) => {
                self.status = t!("editor.could_not_open_the_world", e = e);
                self.opening = None;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.opening = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
        }
    }
    pub fn open_world(&mut self, path: &Path, edition: UiEdition, settings: &Settings) {
        if let Some(i) = self
            .workspaces
            .iter()
            .position(|w| !w.is_single_file() && same_path(&w.original, path))
        {
            let name = self.workspaces[i].edition.subject(&self.workspaces[i].name);
            self.already_open(i, &name);
            return;
        }
        match Workspace::open(
            path,
            edition,
            settings,
            false,
            false,
        ) {
            Ok(ws) => {
                // Player names and heads are ready before the world shows.
                heads::prefetch(
                    &settings.working_dir().join("heads"),
                    ws.players().into_iter().map(|(label, _)| label),
                );
                self.status.clear();
                self.workspaces.push(ws);
                self.current = self.workspaces.len() - 1;
                self.choosing = false;
            }
            Err(e) => self.status = t!("editor.could_not_open_the_world", e = e),
        }
    }

    fn open_file(&mut self, path: PathBuf, new: bool) {
        if let Some(i) = self.workspaces.iter().position(|w| {
            w.is_single_file()
                && w.docs
                    .iter()
                    .any(|d| matches!(&d.source, DocSource::File(p) if same_path(p, &path)))
        }) {
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
            self.already_open(i, &name);
            return;
        }
        let tree = if new && workspace::is_grf_name(&path.to_string_lossy()) {
            Ok(NbtTree::new(mctk_console::grf_new(mctk_console::Platform::Ps3).1))
        } else if new {
            Ok(NbtTree::new(mctk_nbt::NamedTag {
                name: String::new(),
                tag: mctk_nbt::Tag::Compound(Default::default()),
            }))
        } else {
            std::fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|b| crate::nbt_view::load(&b))
                .map(|(_, root)| NbtTree::new(root))
        };
        match tree {
            Ok(mut tree) => {
                if new {
                    tree.mark_unsaved();
                }
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let mut ws = Workspace::for_file(&path, &name);
                if let Err(e) = ws.open_doc(DocSource::File(path.clone())) {
                    if !new {
                        self.status = e;
                        return;
                    }
                    ws.push_new_doc(path, tree);
                }
                self.workspaces.push(ws);
                self.current = self.workspaces.len() - 1;
                self.choosing = false;
            }
            Err(e) => self.status = t!("editor.could_not_open", path = path.display(), e = e),
        }
    }

    /// A message with an OK button, in the color of its icon.
    fn show_notice(&mut self, ctx: &egui::Context) {
        let Some((icon, title, body)) = self.notice.clone() else {
            return;
        };
        let color = match icon {
            Icon::Check => Color32::from_rgb(0x4C, 0xAF, 0x50),
            Icon::Close => Color32::from_rgb(0xE5, 0x57, 0x57),
            _ => theme::BLUE,
        };
        let mut done = false;
        let pop = crate::motion::enter(ctx, egui::Id::new("notice-pop"), (&title, &body));
        let shown = crate::motion::modal(ctx, egui::Id::new("editor-notice")).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.vertical_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(48.0), Sense::hover());
                // (The mark grows into place: what was done, seen to be done.)
                let size = 0.5 + 0.5 * pop;
                ui.painter().circle_filled(r.center(), 24.0 * size, color.gamma_multiply(0.18));
                icons::paint(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(24.0 * size)), icon, color);
                ui.add_space(6.0);
                ui.label(egui::RichText::new(&title).size(18.0).color(theme::strong()));
                ui.add_space(2.0);
                ui.label(egui::RichText::new(&body).color(theme::text_muted()));
                ui.add_space(10.0);
                if centered_buttons(ui, &[(None, t!("editor.ok"))]).is_some()
                    || ui.input(|i| i.key_pressed(egui::Key::Enter))
                {
                    done = true;
                }
            });
        });
        if done || shown.should_close() {
            self.notice = None;
        }
    }

    /// Shows `status` as a message in the top-right corner (see `toasts`).
    fn show_toast(&mut self, ctx: &egui::Context) {
        if !self.status.is_empty() {
            let text = std::mem::take(&mut self.status);
            self.toasts.push(ctx, text);
        }
        self.toasts.show(ctx);
    }
    pub fn ui(&mut self, ui: &mut Ui, settings: &mut Settings) -> EditorRequest {
        let mut request = EditorRequest::None;
        heads::set_cache(settings.working_dir().join("heads"));
        self.show_notice(ui.ctx());
        self.show_toast(ui.ctx());
        // A world being opened: only that is shown (not the chooser it was picked from).
        if let Some((name, _)) = self.opening.as_ref().filter(|_| !self.asking()) {
            let area = ui.max_rect();
            let label = t!("main.opening", path = name);
            ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_center_size(area.center(), egui::vec2(320.0, 40.0))), |ui| {
                ui.centered_and_justified(|ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new());
                        ui.label(label);
                    });
                });
            });
            return request;
        }
        if self.workspaces.is_empty() || self.choosing {
            // Shown across the whole page, as when no world is open yet.
            let area = ui.max_rect();
            let mut more_open = self.more_open;
            let mut file_action: Option<bool> = None;
            let mut new_name = "new.dat";
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
            let mut more = |ui: &mut Ui| {
                // One click target for the word and its arrow. Both turn white while the
                // pointer is over it or the menu is open, and the arrow points up while open.
                let (area, r) = ui.allocate_exact_size(vec2(60.0, 22.0), Sense::click());
                let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
                let color = if more_open || r.hovered() {
                    theme::strong()
                } else {
                    theme::text_muted()
                };
                ui.painter().text(
                    area.left_center(),
                    Align2::LEFT_CENTER,
                    t!("editor.more"),
                    theme::regular(13.5),
                    color,
                );
                let text_width = ui
                    .painter()
                    .layout_no_wrap(t!("editor.more").into(), theme::regular(13.5), color)
                    .size()
                    .x;
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(
                        pos2(area.left() + text_width + 11.0, area.center().y + 1.0),
                        Vec2::splat(9.0),
                    ),
                    if more_open { Icon::ChevronUp } else { Icon::ChevronDown },
                    color,
                );                if r.clicked() {
                    more_open = !more_open;
                }
                if more_open {
                    egui::Area::new(egui::Id::new("more-menu"))
                        .fixed_pos(r.rect.left_bottom() + vec2(-70.0, 6.0))
                        .order(egui::Order::Foreground)
                        .show(ui.ctx(), |ui| {
                            egui::Frame::new()
                                .fill(theme::deep())
                                .corner_radius(theme::radius(4))
                                .inner_margin(egui::Margin::same(6))
                                .show(ui, |ui| {
                                    if widgets::button(
                                        ui,
                                        Some(Icon::File),
                                        t!("editor.open_nbt_file"),
                                        150.0,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        file_action = Some(false);
                                    }
                                    if widgets::button(
                                        ui,
                                        Some(Icon::File),
                                        t!("editor.new_nbt_file"),
                                        150.0,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        file_action = Some(true);
                                    }
                                    if widgets::button(ui, Some(Icon::File), t!("editor.new_grf_file"), 150.0, true)
                                        .on_hover_text(t!("editor.a_console_game_rules_file_grf"))
                                        .clicked()
                                    {
                                        file_action = Some(true);
                                        new_name = "requiredGameRules.grf";
                                    }
                                });
                        });
                }
            };
            if let Some(e) = edition_chooser(&mut child, t!("editor.select_a_world_to_edit"), Some(&mut more))
            {
                request = EditorRequest::PickWorld(e);
            }
            self.more_open = more_open && file_action.is_none();
            if !self.workspaces.is_empty() {
                // Changed their mind: back to the world that was open.
                let r = Rect::from_min_size(area.left_top() + vec2(16.0, 16.0), vec2(110.0, 32.0));
                let mut back = ui.new_child(egui::UiBuilder::new().max_rect(r));
                if widgets::button(&mut back, Some(Icon::Close), t!("common.cancel"), 110.0, true).clicked() {
                    self.choosing = false;
                }
            }
            match file_action {
                Some(false) => {
                    if let Some(p) = settings.dialog(t!("editor.open_nbt_file_2")).pick_file() {
                        settings.visited(&p);
                        self.open_file(p, false);
                    }
                }
                Some(true) => {
                    if let Some(p) = settings
                        .dialog(if workspace::is_grf_name(new_name) { t!("editor.new_grf_file") } else { t!("editor.new_nbt_file") })
                        .set_file_name(new_name)
                        .save_file()
                    {
                        settings.visited(&p);
                        self.open_file(p, true);
                    }
                }
                None => {}
            }
            return request;
        }
        // Another world or another view of it arrives as a page does. (Tabs fade, in `tabs`.)
        let shown = self.workspaces.get(self.current).map(|ws| (self.current, ws.show_explorer));
        let arriving = crate::motion::changed(ui.ctx(), egui::Id::new("editor-enter"), shown);
        self.left_panel(ui, settings);
        self.keep_up(ui.ctx(), settings);
        let full = ui.max_rect();
        // (Never inside out, in a window narrower than the panel.)
        let area = Rect::from_min_max(pos2((full.left() + LEFT_PANEL).min(full.right()), full.top()), full.max);
        let full_precision = settings.full_precision;
        let Some(ws) = self.workspaces.get_mut(self.current) else {
            return request;
        };
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area.translate(crate::motion::rise(arriving))));
        child.set_clip_rect(area.intersect(ui.clip_rect()));
        if ws.show_explorer {
            // The view's options are the app's: taken from the settings, and saved when changed.
            if ws.map.options_seen.as_ref() != Some(&settings.view) {
                ws.map.set_view_options(&settings.view);
                ws.map.options_seen = Some(settings.view.clone());
            }
            let before = ws.map.view_options();
            crate::explorer_ui::show(&mut child, ws, &mut self.status, &mut self.prune);
            let after = ws.map.view_options();
            if after != before {
                settings.view = after;
                settings.save();
                ws.map.options_seen = Some(settings.view.clone());
            }
        } else {
            tabs(&mut child, ws, full_precision, settings, &mut self.status);
        }
        crate::season::veil(ui.painter(), area, area, arriving);
        request
    }

    /// Whether something is being asked about the world in front, which then stays that.
    pub fn asking(&self) -> bool {
        self.confirm_save || self.confirm_close || self.workspaces.get(self.current).is_some_and(|w| w.pending_close.is_some())
    }

    /// Save was asked for: the question comes up, if there is anything to save.
    fn ask_to_save(&mut self) {
        let Some(ws) = self.workspaces.get_mut(self.current) else { return };
        ws.take_in_text();
        if ws.dirty() {
            (self.confirm_save, self.in_the_way, self.sure) = (true, ws.in_the_way(), false);
        } else {
            self.status = t!("common.nothing_to_save").into();
        }
    }

    /// Before the app is closed: what is being written in the tabs of its worlds counts as written.
    pub fn take_in_text(&mut self) {
        self.workspaces.iter_mut().for_each(Workspace::take_in_text);
    }

    /// Saves the world in front, and says how that went.
    fn save_now(&mut self) {
        let Some(ws) = self.workspaces.get_mut(self.current) else {
            self.save_dialog_done(false);
            return;
        };
        let (name, result) = (ws.name.clone(), ws.save());
        self.save_dialog_saved(result, &name);
    }

    /// Before closing: the question about the next world with changes that has one, on how to save it (Xbox 360, PS3, Bedrock) or
    /// whether to save over what something else wrote. Whether there was one.
    pub fn save_before_quit(&mut self) -> bool {
        (self.confirm_save, self.confirm_close, self.in_the_way, self.sure) = (false, false, None, false);
        self.workspaces.iter_mut().for_each(|w| w.pending_close = None);
        let Some(i) = self.workspaces.iter().position(|w| w.dirty() && w.asks_before_saving()) else {
            return false;
        };
        self.in_the_way = self.workspaces[i].in_the_way();
        self.current = i;
        self.choosing = false;
        self.notice = None;
        self.xbox_save = None;
        self.ps3_save = None;
        self.bedrock_save = None;
        self.confirm_save = true;
        self.saving_to_quit = true;
        true
    }

    /// The window can show nothing any more, as the graphics card was lost, and is about to start again. What is not saved is asked
    /// about with `ask` (a text, and whether it is a question; the answer is whether it was yes, or `None` when it could not be shown),
    /// and saved where it was opened from.
    pub fn rescue(&mut self, mut ask: impl FnMut(String, bool) -> Option<bool>) {
        self.take_in_text();
        let names: Vec<&str> = self.workspaces.iter().filter(|w| w.dirty()).map(|w| w.name.as_str()).collect();
        let which = match names.as_slice() {
            [] => return,
            [one] => one.to_string(),
            many => t!("main.worlds", many = many.len(), value = many.join(", ")),
        };
        let (why, what) = (t!("editor.graphics_card_reset"), t!("main.has_changes_that_are_not_saved", which = which));
        // (Where nobody could be asked it is saved: every save keeps what was there before.)
        if ask(format!("{why}\n\n{what}\n{}", t!("main.save_changes_before_closing")), true) == Some(false) {
            return;
        }
        for ws in self.workspaces.iter_mut().filter(|w| w.dirty()) {
            let why = ws.in_the_way().map(|why| match why {
                InTheWay::Newer => t!("editor.save_over_text", name = ws.name),
                InTheWay::InGame => format!("{}: {}\n\n{}", ws.name, t!("editor.open_in_game"), t!("editor.open_in_game_text")),
            });
            if why.is_some_and(|why| ask(format!("{why}\n\n{}", t!("editor.save_all_the_same")), true) != Some(true)) {
                continue;
            }
            if let Err(e) = save_where_it_was(ws) {
                ask(t!("common.could_not_save", name = ws.name, e = e), false);
            }
        }
    }

    /// The save dialog is done with: `saved`, or given up on.
    fn save_dialog_done(&mut self, saved: bool) {
        self.confirm_save = false;
        (self.xbox_save, self.ps3_save, self.bedrock_save) = (None, None, None);
        if std::mem::take(&mut self.saving_to_quit) {
            self.quit_answer = Some(saved);
        }
    }

    /// The outcome of a save from a dialog, said and counted.
    fn save_dialog_saved(&mut self, result: Result<String, String>, name: &str) {
        crate::jobs::finished();
        if let Some(ws) = self.workspaces.get_mut(self.current) {
            // (The save itself may have gone through, and what came after it not: then the world is still to be saved.)
            ws.world_changed |= result.is_err();
        }
        let saved = result.is_ok();
        self.notice = Some(saved_notice(result, name));
        self.save_dialog_done(saved);
    }

    /// The Save dialog of a PlayStation 3 world: its save folder brought up to date, or a new one.
    fn ps3_save_ui(&mut self, ctx: &egui::Context, settings: &Settings) {
        let Some(ws) = self.workspaces.get_mut(self.current) else {
            self.confirm_save = false;
            return;
        };
        let mut dialog = self.ps3_save.take().unwrap_or_else(|| match ws.console_file() {
            Some(file) => crate::ps3_save::Ps3Dialog::for_save(ws.name.clone(), &file),
            None => crate::ps3_save::Ps3Dialog::new(ws.name.clone()),
        });
        let answer = dialog.show(ctx, settings);
        // (The game may have written it while this was up.)
        if !self.sure && matches!(answer, crate::ps3_save::Answer::Save) {
            self.in_the_way = ws.in_the_way();
        }
        match answer {
            crate::ps3_save::Answer::Open => self.ps3_save = Some(dialog),
            crate::ps3_save::Answer::Cancel => self.save_dialog_done(false),
            crate::ps3_save::Answer::Save if self.in_the_way.is_some() => self.ps3_save = Some(dialog),
            crate::ps3_save::Answer::Save => {
                // (One set of backups, of what was there before all of this.)
                let _stamp = mctk_console::pin_backup_stamp();
                let name = ws.name.clone();
                let result = ws.save().and_then(|saved| {
                    if dialog.keeps_folder() {
                        let updated = dialog.update_folder();
                        // (That was written from here too. What the game writes while a window for the new one is up is not.)
                        ws.note_on_disk();
                        updated?;
                        return Ok(t!("editor.and_signed_the_save_folder_again", saved = saved));
                    }
                    // (A loose GAMEDATA saved as such is already saved.)
                    let Some(file) = ws.console_file().filter(|_| !dialog.gamedata_only) else { return Ok(saved) };
                    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
                    let new = dialog.write_new(bytes, settings)?;
                    Ok(match new {
                        Some(done) => crate::i18n::two_sentences(&saved, &done),
                        None => t!("editor.no_new_save_folder_was_picked", saved = saved),
                    })
                });
                self.save_dialog_saved(result, &name);
            }
        }
    }

    /// The Save dialog of a Bedrock world: its name, and the other form of it to save as well.
    fn bedrock_save_ui(&mut self, ctx: &egui::Context, settings: &Settings, note: &str) {
        let Some(ws) = self.workspaces.get_mut(self.current) else {
            self.confirm_save = false;
            return;
        };
        let mut dialog = self.bedrock_save.take().unwrap_or_else(|| crate::bedrock_save::BedrockDialog::edited(ws.name.clone(), &ws.original));
        let answer = dialog.show(ctx, Some(note));
        if !self.sure && matches!(answer, crate::bedrock_save::Answer::Save) {
            self.in_the_way = ws.in_the_way();
        }
        match answer {
            crate::bedrock_save::Answer::Open => self.bedrock_save = Some(dialog),
            crate::bedrock_save::Answer::Cancel => self.save_dialog_done(false),
            crate::bedrock_save::Answer::Save if self.in_the_way.is_some() => self.bedrock_save = Some(dialog),
            crate::bedrock_save::Answer::Save => {
                let rename = dialog.name() != ws.name;
                let renamed = if rename { ws.rename_bedrock(dialog.name()) } else { Ok(()) };
                let result = renamed.and_then(|()| ws.save()).and_then(|mut saved| {
                    if rename && saved == t!("common.nothing_to_save") {
                        saved = t!("common.saved_your_changes").into();
                    }
                    Ok(match dialog.export(&ws.path, settings)? {
                        Some(done) if done.is_empty() => saved,
                        Some(done) => crate::i18n::two_sentences(&saved, &done),
                        None => t!("editor.no_place_for_the_copy_was_picked", saved = saved),
                    })
                });
                let name = ws.name.clone();
                self.save_dialog_saved(result, &name);
            }
        }
    }

    /// The Save dialog of an Xbox 360 world: `savegame.dat`, or that put into a `.bin` as well.
    fn xbox_save_ui(&mut self, ctx: &egui::Context, settings: &mut Settings, note: &str) {
        let Some(ws) = self.workspaces.get_mut(self.current) else {
            self.confirm_save = false;
            return;
        };
        let dialog = self.xbox_save.get_or_insert_with(|| crate::xbox_save::XboxDialog::new(ws.name.clone(), ws.package().as_deref(), &settings.xbox_worlds));
        let mut saved = false;
        // (The emulator may have written the world while this was up, or a window to pick a file in.)
        let sure = self.sure;
        let in_the_way = |ws: &Workspace| ws.in_the_way().filter(|_| !sure);
        match dialog.show(ctx, settings, Some(note)) {
            crate::xbox_save::Answer::Open => return,
            crate::xbox_save::Answer::Cancel => {}
            crate::xbox_save::Answer::Save => {
                self.in_the_way = in_the_way(ws);
                if self.in_the_way.is_some() {
                    return;
                }
                let name = ws.name.clone();
                let newer = ws.changed_on_disk();
                let result = if dialog.xenia {
                    let dialog: &crate::xbox_save::XboxDialog = dialog;
                    ws.save().and_then(|_| ws.save_to_xenia(dialog)).inspect(|_| {
                        settings.xenia_dir = dialog.xenia_folder().unwrap_or_default();
                        settings.save();
                    })
                } else if dialog.bin {
                    // The package the world came from, else a new one where the user says.
                    let package = ws.package().or_else(|| {
                        settings.dialog(t!("common.save_the_bin_as")).set_file_name(format!("{name}.bin")).add_filter(t!("common.xbox_360_package"), &["bin"]).save_file()
                    });
                    // (Not picked: the dialog stays.)
                    let Some(package) = package else { return };
                    self.in_the_way = in_the_way(ws);
                    if self.in_the_way.is_some() {
                        return;
                    }
                    dialog.details().and_then(|details| {
                        let keyvault = crate::xbox_save::keyvault().map_err(|e| t!("common.keyvault", e = e))?;
                        let saved = ws.save()?;
                        ws.pack_into(&package, &details, keyvault.as_deref())?;
                        let into = package.file_name().unwrap_or_default().to_string_lossy().to_string();
                        let how = if keyvault.is_some() { t!("common.signed") } else { t!("common.unsigned") };
                        Ok(if saved == t!("common.nothing_to_save") { t!("editor.put_the_world_into", into = into, how = how) } else { t!("editor.and_put_the_world_into", saved = saved, into = into, how = how) })
                    })
                } else if let Some(package) = ws.from_package.clone() {
                    // Opened from a .bin (there still or not), so the user has no savegame.dat yet: where it goes is asked.
                    let mut pick = settings.dialog(t!("editor.save_savegame_dat_as")).set_file_name("savegame.dat");
                    if let Some(folder) = package.parent().filter(|f| f.is_dir()) {
                        pick = pick.set_directory(folder);
                    }
                    // (Not picked: the dialog stays.)
                    let Some(dest) = pick.save_file() else { return };
                    self.in_the_way = in_the_way(ws);
                    if self.in_the_way.is_some() {
                        return;
                    }
                    ws.save().and_then(|_| ws.copy_save_to(&dest)).map(|()| t!("editor.saved_the_world_to", dest = dest.display()))
                } else {
                    ws.save()
                };
                crate::jobs::finished();
                // (When it failed, what something else wrote is asked about again.)
                if result.is_ok() || !newer {
                    ws.note_on_disk();
                }
                // (Into the package it did not go, say: then the world is still to be saved.)
                if result.is_err() {
                    ws.still_unsaved();
                }
                saved = result.is_ok();
                self.notice = Some(saved_notice(result, &name));
            }
        }
        self.save_dialog_done(saved);
    }

    /// The left side: which world, its buttons, and the list of its files.
    fn left_panel(&mut self, ui: &mut Ui, settings: &mut Settings) {
        let full = ui.max_rect();
        let panel = Rect::from_min_size(full.min, vec2(LEFT_PANEL, full.height()));
        ui.painter().rect_filled(panel, 0.0, theme::bg());
        // (Its texts end where the list does, as that was in the last frame.)
        crate::season::behind(ui.painter(), panel, panel.with_max_y(self.list_end), 1.0);
        // Inside the panel's last pixel column, so the page beside it does not cover half of it.
        ui.painter().line_segment(
            [panel.right_top() - vec2(0.5, 0.0), panel.right_bottom() - vec2(0.5, 0.0)],
            Stroke::new(1.0_f32, theme::separator()),
        );
        let mut child =
            ui.new_child(egui::UiBuilder::new().max_rect(panel.shrink(6.0).with_max_y(panel.bottom() - crate::season::ROOM)));
        child.set_clip_rect(panel.intersect(ui.clip_rect()));
        let ui = &mut child;
        // World selector and "+".
        ui.horizontal(|ui| {
            let names: Vec<(String, Icon)> = self
                .workspaces
                .iter()
                .map(|w| (w.name.clone(), w.edition.icon()))
                .collect();
            let (rect, resp) =
                ui.allocate_exact_size(vec2(LEFT_PANEL - 12.0, 30.0), Sense::click());
            let popup = ui.make_persistent_id("world-switch");
            let open = widgets::dropdown_open(ui, popup);
            ui.painter().rect_filled(
                rect,
                widgets::dropdown_corners(open),
                if resp.hovered() {
                    theme::button_hover()
                } else {
                    theme::button()
                },
            );
            if let Some((name, icon)) = names.get(self.current) {
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(rect.left_center() + vec2(14.0, 0.0), Vec2::splat(16.0)),
                    *icon,
                    theme::text_muted(),
                );
                let font = theme::regular(14.0);
                let name = widgets::elide(ui, name, &font, rect.width() - 52.0);
                ui.painter().text(
                    rect.left_center() + vec2(28.0, 0.0),
                    Align2::LEFT_CENTER,
                    name,
                    theme::regular(14.0),
                    theme::text(),
                );
            }
            icons::paint(
                ui.painter(),
                Rect::from_center_size(rect.right_center() - vec2(12.0, 0.0), Vec2::splat(10.0)),
                if open { Icon::ChevronUp } else { Icon::ChevronDown },
                theme::text_muted(),
            );
            if resp.clicked() {
                ui.memory_mut(|m| m.toggle_popup(popup));
            }
            let current = self.current;
            let mut switch_to = None;
            let mut open_other = false;
            widgets::dropdown_pinned(
                ui,
                popup,
                &resp,
                theme::button(),
                None,
                |ui, inner| {
                    for (i, (name, icon)) in names.iter().enumerate() {
                        let (row, resp) =
                            ui.allocate_exact_size(vec2(inner, 28.0), Sense::click());
                        if resp.hovered() {
                            ui.painter().rect_filled(row, 0.0, theme::button_hover());
                        } else if i == current {
                            ui.painter().rect_filled(row, 0.0, theme::wash(14));
                        }
                        icons::paint(
                            ui.painter(),
                            Rect::from_center_size(
                                row.left_center() + vec2(14.0, 0.0),
                                Vec2::splat(16.0),
                            ),
                            *icon,
                            theme::text_muted(),
                        );
                        let font = theme::regular(14.0);
                        let name = widgets::elide(ui, name, &font, row.width() - 40.0);
                        ui.painter().text(
                            row.left_center() + vec2(28.0, 0.0),
                            Align2::LEFT_CENTER,
                            name,
                            font,
                            theme::text(),
                        );
                        if resp.clicked() {
                            switch_to = Some(i);
                        }
                    }
                },
                28.0,
                |ui, inner| {
                    let (row, resp) =
                        ui.allocate_exact_size(vec2(inner, 28.0), Sense::click());
                    if resp.hovered() {
                        // The last row follows the list's rounded bottom corners.
                        let corners = egui::CornerRadius { nw: 0, ne: 0, sw: 4, se: 4 };
                        ui.painter().rect_filled(row, corners, theme::button_hover());
                    }
                    icons::paint(
                        ui.painter(),
                        Rect::from_center_size(row.left_center() + vec2(14.0, 0.0), Vec2::splat(14.0)),
                        Icon::Plus,
                        theme::text_muted(),
                    );
                    ui.painter().text(
                        row.left_center() + vec2(28.0, 0.0),
                        Align2::LEFT_CENTER,
                        t!("editor.open_another_world"),
                        theme::regular(14.0),
                        theme::text(),
                    );
                    if resp.clicked() {
                        open_other = true;
                    }
                },
            );
            if let Some(i) = switch_to {
                self.current = i;
                self.choosing = false;
            }
            if open_other {
                self.choosing = true;
            }
        });
        ui.add_space(4.0);
        let half = (LEFT_PANEL - 20.0) / 2.0;
        // (A text that is still being written is saved with the rest.)
        let dirty = self.workspaces.get(self.current).is_some_and(|w| w.dirty() || w.is_written_in());
        ui.horizontal(|ui| {
            if widgets::button(ui, Some(Icon::Close), t!("editor.close"), half, true).clicked() {
                let unsaved = self.workspaces.get_mut(self.current).is_some_and(|w| {
                    w.take_in_text();
                    w.dirty()
                });
                if unsaved {
                    self.confirm_close = true;
                } else {
                    self.close_current();
                }
            }
            // Grayed out until there is something to write.
            if widgets::button(ui, Some(Icon::Save), t!("common.save"), half, dirty).clicked() {
                self.ask_to_save();
            }
        });
        // Undo and Redo, under Close and Save: the open tab's tag edits and the file changes on
        // the left (deleting, renaming), whichever came last.
        ui.add_space(4.0);
        if let Some(ws) = self.workspaces.get_mut(self.current) {
            ws.sync_clock();
        }
        let (can_undo, can_redo) = self
            .workspaces
            .get(self.current)
            .map_or((false, false), |w| (w.can_undo_any(), w.can_redo_any()));
        // In the World Explorer the steps are named: shown on the buttons, and listed (right-click)
        // to go back or forward to any of them at once.
        let (done, undone) = self
            .workspaces
            .get(self.current)
            .filter(|w| w.show_explorer && w.grf_boxes.tool.is_none())
            .and_then(|w| w.map.edits.read().ok().map(|l| l.history()))
            .unwrap_or_default();
        let mut jump: Option<(bool, usize)> = None;
        ui.horizontal(|ui| {
            let next = done.first().map_or(String::new(), |l| format!(": {l}"));
            let undo = widgets::button(ui, Some(Icon::Undo), t!("common.undo"), half, can_undo)
                .on_hover_text(t!("editor.undo_right_click_for_the_steps", next = next, value = ctx_menu::shortcut("Z")));
            let next = undone.first().map_or(String::new(), |l| format!(": {l}"));
            let redo = widgets::button(ui, Some(Icon::Redo), t!("common.redo"), half, can_redo).on_hover_text(
                t!("editor.redo_or", next = next, value = ctx_menu::shortcut("Y"), value2 = ctx_menu::shortcut("Shift+Z")),
            );
            for (button, redo_side, steps) in [(&undo, false, &done), (&redo, true, &undone)] {
                if steps.is_empty() {
                    continue;
                }
                ctx_menu::context(ui, button, |ui, _| {
                    for (i, label) in steps.iter().take(12).enumerate() {
                        if ctx_menu::item(ui, if redo_side { Icon::Redo } else { Icon::Undo }, label, "", true) {
                            jump = Some((redo_side, i + 1));
                        }
                    }
                });
            }
            if undo.clicked() || redo.clicked() {
                if let Some(ws) = self.workspaces.get_mut(self.current) {
                    let result = if undo.clicked() { ws.undo_any() } else { ws.redo_any() };
                    match result {
                        Ok(note) if !note.is_empty() => self.status = note,
                        Err(e) => self.status = e,
                        _ => {}
                    }
                }
            }
        });
        if let (Some((redo_side, n)), Some(ws)) = (jump, self.workspaces.get_mut(self.current)) {
            for _ in 0..n {
                let result = if redo_side { ws.redo_any() } else { ws.undo_any() };
                match result {
                    Ok(note) if !note.is_empty() => self.status = note,
                    Err(e) => {
                        self.status = e;
                        break;
                    }
                    _ => {}
                }
            }
        }
        let Some(ws) = self.workspaces.get_mut(self.current) else {
            return;
        };
        ui.add_space(4.0);
        ui.painter().line_segment(
            [
                pos2(panel.left(), ui.cursor().top()),
                pos2(panel.right(), ui.cursor().top()),
            ],
            Stroke::new(1.0_f32, theme::border()),
        );
        ui.add_space(6.0);
        self.list_end = ui.cursor().top();
        if ws.is_single_file() {
            return;
        }
        let big = |ui: &mut Ui, icon: Icon, text: &str, active: bool| -> bool {
            let (rect, resp) =
                ui.allocate_exact_size(vec2(LEFT_PANEL - 12.0, 40.0), Sense::click());
            ui.painter().rect_filled(
                rect,
                theme::radius(4),
                if resp.hovered() {
                    theme::button_hover()
                } else {
                    theme::tile()
                },
            );
            if active {
                ui.painter().rect_stroke(
                    rect,
                    theme::radius(4),
                    Stroke::new(1.2_f32, theme::accent()),
                    egui::StrokeKind::Inside,
                );
            }
            icons::paint(
                ui.painter(),
                Rect::from_center_size(rect.left_center() + vec2(52.0, 0.0), Vec2::splat(22.0)),
                icon,
                theme::text(),
            );
            ui.painter().text(
                rect.left_center() + vec2(84.0, 0.0),
                Align2::LEFT_CENTER,
                text,
                theme::regular(16.0),
                theme::text(),
            );
            crate::season::on_card(ui.painter(), rect, 3);
            resp.clicked()
        };
        if big(ui, Icon::ChunkGrid, t!("editor.world_explorer"), ws.show_explorer) {
            ws.show_explorer = true;
        }
        ui.add_space(6.0);
        // The rows drawn last frame are what a range or drag selection works from.
        ws.file_rows_prev = std::mem::take(&mut ws.file_rows);
        ws.entry_rows_prev = std::mem::take(&mut ws.entry_rows);
        let rows_top = std::cell::Cell::new(egui::Pos2::ZERO);
        // Dragging picks rows (a box over them) instead of scrolling; the wheel and bar scroll.
        let scrolled = egui::ScrollArea::vertical()
            .auto_shrink(false)
            .drag_to_scroll(false)
            .show(ui, |ui| {
                rows_top.set(ui.max_rect().min);
                ui.spacing_mut().item_spacing.y = 0.0;
                for (key, title) in [
                    ("level", t!("editor.world_settings")),
                    ("players", t!("editor.players")),
                    ("maps", t!("editor.maps")),
                    ("grf", t!("editor.grf")),
                    ("database", t!("editor.database")),
                    ("files", t!("editor.all_files")),
                ] {
                    if key == "database" && ws.bedrock.is_none() {
                        continue;
                    }
                    // (Game rules files are the consoles'.)
                    if key == "grf" && ws.console.is_none() {
                        continue;
                    }
                    let open = ws.expanded.contains(key);
                    if widgets::section_header(ui, title, open).clicked() {
                        if open {
                            ws.expanded.remove(key);
                        } else {
                            ws.expanded.insert(key.to_string());
                        }
                    }
                    if !open {
                        continue;
                    }
                    let mut clicked = None;
                    match key {
                        "level" => {
                            let src = ws.level_source();
                            let resp = file_row_img(ui, 1, None, Icon::Level, "level.dat", None);
                            match &src {
                                DocSource::File(p) => file_ctx(ui, ws, &resp, p, false),
                                other => entry_ctx(ui, ws, &resp, other),
                            }
                            if resp.clicked() {
                                clicked = Some(src);
                            }
                            // The world's settings and game rules as switches (Java and Bedrock; a console save has its game rules file).
                            if ws.console.is_none() {
                                let rules = file_row_img(ui, 1, None, Icon::Level, t!("rules_view.row"), None);
                                row_ctx(ui, ws, &rules, "rules");
                                if rules.clicked() {
                                    let modern = ws.path.join("data/minecraft/game_rules.dat");
                                    let source = if ws.edition == crate::world_picker::UiEdition::Java && modern.is_file() { DocSource::File(modern) } else { ws.level_source() };
                                    if let Err(e) = edit_rules(ws, source) {
                                        self.status = e;
                                    }
                                }
                            }
                        }
                        "players" => {
                            for (label, src) in ws.players() {
                                // A player's UUID is shown as their name and skin head once
                                // the profile service has been asked about it.
                                let profile = heads::profile(&settings.working_dir().join("heads"), &label, ui.ctx());
                                let img = profile.as_ref().and_then(|p| p.head.clone());
                                // A console save's players are named after the account or file; the
                                // UUID inside the file is what they are shown as (read once).
                                let inside = match &src {
                                    DocSource::ConsoleEntry(entry) => console_uuid(ui, ws, entry),
                                    _ => None,
                                };
                                let shown = inside.as_deref().unwrap_or_else(|| profile.as_ref().map_or(label.as_str(), |p| p.name.as_str()));
                                let mut resp =
                                    file_row_img(ui, 1, img.as_deref(), Icon::User, shown, None);
                                // The file itself, which the row no longer names.
                                if let DocSource::ConsoleEntry(entry) = &src {
                                    resp = resp.on_hover_text(entry.rsplit('/').next().unwrap_or(entry));
                                }
                                match &src {
                                    DocSource::File(p) => file_ctx(ui, ws, &resp, p, false),
                                    other => entry_ctx(ui, ws, &resp, other),
                                }
                                if resp.clicked() {
                                    clicked = Some(src);
                                }
                            }
                        }
                        "maps" => {
                            let img = icons::pack_texture("item/filled_map.png");
                            for (label, src) in ws.maps() {
                                let resp =
                                    file_row_img(ui, 1, img.as_deref(), Icon::File, &label, None);
                                match &src {
                                    DocSource::File(p) => file_ctx(ui, ws, &resp, p, false),
                                    other => entry_ctx(ui, ws, &resp, other),
                                }
                                if resp.clicked() {
                                    clicked = Some(src);
                                }
                            }
                        }
                        "database" => clicked = crate::db_browser::ui(ui, ws, entry_ctx),
                        "grf" => clicked = grf_rows(ui, ws),
                        _ => clicked = all_files(ui, ws, settings),
                    }
                    if let Some(src) = clicked {
                        match ws.open_doc(src.clone()) {
                            // (A file's row shows its tags: the settings screen over them has a row of its own.)
                            Ok(()) => ws.docs.iter_mut().filter(|d| d.source == src).for_each(|d| d.tree.close_rules_editor()),
                            Err(e) => self.status = e,
                        }
                    }
                }
            });
        self.list_end = rows_top.get().y + scrolled.content_size.y;
        file_select(ui, ws, scrolled.inner_rect, rows_top.get());
        sidebar_shortcuts(ui, ws);
    }

    /// The keys for undoing, the questions before saving and closing, and what was asked for in the lists of files (another name,
    /// deleting).
    fn keep_up(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        // Ctrl+Z and Ctrl+Y (Ctrl+Shift+Z) for the open tab, as the buttons on the left.
        // In the World Explorer, for its tools (unless a box is being typed in).
        let in_explorer = self.workspaces.get(self.current).is_some_and(|w| w.show_explorer);
        let typing = if in_explorer {
            ctx.wants_keyboard_input()
        } else {
            // (Also in a window over the tags, or in a menu's box.)
            crate::keys::are_taken(ctx)
                || self
                    .workspaces
                    .get(self.current)
                    .and_then(|w| w.active.and_then(|i| w.docs.get(i)))
                    .is_some_and(|d| d.tree.is_typing())
        };
        let (mut undo, mut redo) = (false, false);
        // (Nor behind a question or dialog, whichever it is.)
        let idle = !typing && self.notice.is_none() && !ctx.memory(|m| m.top_modal_layer().is_some());
        if idle {
            use crate::keys::{Cmd, consume};
            ctx.input_mut(|i| {
                redo |= consume(i, Cmd::RedoToo) || consume(i, Cmd::Redo);
                undo |= consume(i, Cmd::Undo);
            });
        }
        if undo || redo {
            if let Some(ws) = self.workspaces.get_mut(self.current) {
                let result = if redo && !undo { ws.redo_any() } else { ws.undo_any() };
                match result {
                    Ok(note) if !note.is_empty() => self.status = note,
                    Err(e) => self.status = e,
                    _ => {}
                }
            }
        }
        if self.confirm_save {
            let (name, copied) = self
                .workspaces
                .get(self.current)
                .map(|w| (w.name.clone(), w.copied))
                .unwrap_or_default();
            let backup = if copied {
                t!("editor.the_original_is_backed_up_to_a_mctbackup")
            } else {
                t!("editor.each_file_is_backed_up_the_first_time_it")
            };
            let ws = self.workspaces.get(self.current);
            let (xbox, ps3, bedrock) = (ws.is_some_and(|w| w.is_xbox360()), ws.is_some_and(|w| w.is_ps3()), ws.is_some_and(|w| w.bedrock.is_some()));
            if let Some(why) = self.in_the_way {
                let answer = save_over(ctx, why, &name, backup);
                (self.in_the_way, self.sure) = (answer.is_none().then_some(why), answer == Some(true));
                match answer {
                    // (Those that are asked how to save them are asked that next.)
                    Some(true) if !(xbox || ps3 || bedrock) => self.save_now(),
                    Some(false) => self.save_dialog_done(false),
                    _ => {}
                }
            } else if xbox {
                self.xbox_save_ui(ctx, settings, backup);
            } else if ps3 {
                self.ps3_save_ui(ctx, settings);
            } else if bedrock {
                self.bedrock_save_ui(ctx, settings, backup);
            } else {
                let lines = [(t!("editor.your_edits_to_will_be_written_to_disk", name = name), false), (backup.into(), true)];
                let answer = dialog(ctx, "confirm-save", t!("editor.save_changes"), &lines, &[(Some(Icon::Save), t!("common.save")), (None, t!("common.cancel"))], true);
                // (Something else may have written to it while this was up.)
                if answer == Some(Some(0)) {
                    self.in_the_way = self.workspaces.get(self.current).and_then(Workspace::in_the_way);
                }
                match answer {
                    Some(Some(0)) if self.in_the_way.is_some() => {}
                    Some(Some(0)) => self.save_now(),
                    Some(_) => self.save_dialog_done(false),
                    None => {}
                }
            }
        }
        if self.confirm_close {
            let answer = dialog(
                ctx,
                "confirm-close",
                t!("editor.close_this_world"),
                &[(t!("editor.it_has_unsaved_changes").into(), false)],
                &[(Some(Icon::Close), t!("editor.close_anyway")), (None, t!("common.cancel"))],
                false,
            );
            if let Some(a) = answer {
                self.confirm_close = false;
                if a == Some(0) {
                    self.close_current();
                }
            }
        }
        self.close_tab_dialog(ctx);
        // (A single file has no list to rename or delete anything in.)
        let Some(ws) = self.workspaces.get_mut(self.current).filter(|w| !w.is_single_file()) else {
            return;
        };
        file_rename_dialog(ctx, ws);
        // Deleting is reversible until the save (Undo on the row), so it asks for nothing.
        let doomed = std::mem::take(&mut ws.pending_delete);
        if !doomed.is_empty() {
            let note = match doomed.as_slice() {
                [one] => t!("common.deleted", value = crate::workspace::source_name(one)),
                many => t!("editor.deleted_items", many = many.len()),
            };
            ws.begin_batch();
            for source in doomed {
                ws.mark_deleted(source);
            }
            ws.end_batch();
            ws.file_note = note;
        }
        if !ws.file_note.is_empty() {
            self.status = std::mem::take(&mut ws.file_note);
        }
    }

    /// "Save changes to <tab>?" for a tab with unsaved edits that was closed.
    fn close_tab_dialog(&mut self, ctx: &egui::Context) {
        let Some(ws) = self.workspaces.get_mut(self.current) else {
            return;
        };
        let Some(uid) = ws.pending_close else {
            return;
        };
        let Some(i) = ws.docs.iter().position(|d| d.uid == uid) else {
            ws.pending_close = None;
            return;
        };
        let title = tab_title(&ws.docs[i]);
        let note = if ws.copied {
            t!("editor.the_worlds_working_copy_is_written_back")
        } else {
            t!("editor.the_file_is_backed_up_the_first_time_it")
        };
        let answer = if let Some(why) = self.in_the_way {
            save_over(ctx, why, &title, note).map(|yes| Some(if yes { 0 } else { 2 }))
        } else {
            dialog(
                ctx,
                "confirm-close-tab",
                &t!("editor.save_changes_to", title = title),
                &[
                    (t!("editor.your_edits_will_be_lost_if_you_dont_save").into(), false),
                    (note.into(), true),
                ],
                &[(Some(Icon::Save), t!("common.save")), (None, t!("common.dont_save")), (None, t!("common.cancel"))],
                true,
            )
        };
        let sure = self.in_the_way.is_some();
        match answer {
            Some(Some(0)) if !sure => self.in_the_way = ws.in_the_way(),
            Some(_) => self.in_the_way = None,
            None => {}
        }
        match answer {
            Some(Some(0)) if self.in_the_way.is_some() => {}
            Some(Some(0)) => {
                ws.pending_close = None;
                let result = ws.save_doc(i);
                crate::jobs::finished();
                let saved = result.is_ok();
                self.notice = Some(saved_notice(result, &title));
                if saved {
                    ws.close_doc(i);
                }
            }
            Some(Some(1)) => {
                ws.pending_close = None;
                ws.close_doc(i);
            }
            Some(_) => ws.pending_close = None,
            None => {}
        }
    }

    fn close_current(&mut self) {
        if self.current < self.workspaces.len() {
            self.workspaces.remove(self.current);
            self.current = self.current.saturating_sub(1);
        }
    }
}

pub(crate) fn file_row(
    ui: &mut Ui,
    depth: usize,
    icon: Icon,
    label: &str,
    open: Option<bool>,
) -> egui::Response {
    file_row_img(ui, depth, None, icon, label, open)
}

/// A file row whose icon is an image file when `image` is given.
fn file_row_img(
    ui: &mut Ui,
    depth: usize,
    image: Option<&std::path::Path>,
    icon: Icon,
    label: &str,
    open: Option<bool>,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::card());
    }
    let x = rect.left() + 8.0 + depth as f32 * 14.0;
    if let Some(o) = open {
        icons::paint(
            ui.painter(),
            Rect::from_center_size(pos2(x, rect.center().y), Vec2::splat(9.0)),
            if o {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            },
            theme::text_muted(),
        );
    }
    let color = if icon == Icon::Folder {
        theme::YELLOW
    } else if icon == Icon::File && theme::is_light() {
        // A plain file is a quiet gray on the light theme, not as heavy as the names.
        theme::text_muted()
    } else {
        theme::text()
    };
    let ir = Rect::from_center_size(pos2(x + 16.0, rect.center().y), Vec2::splat(16.0));
    if !image.is_some_and(|p| icons::file_image(ui.painter(), ir, p)) {
        icons::paint(ui.painter(), ir, icon, color);
    }
    let font = theme::regular(14.0);
    let shown = widgets::elide(ui, label, &font, rect.right() - x - 36.0);
    let cut = shown != label;
    ui.painter().text(
        pos2(x + 30.0, rect.center().y),
        Align2::LEFT_CENTER,
        shown,
        theme::regular(14.0),
        theme::text(),
    );
    // A name that did not fit is shown whole while the pointer is on it.
    if cut {
        resp.on_hover_text(label)
    } else {
        resp
    }
}

/// The ALL FILES tree; returns a document to open.
fn all_files(ui: &mut Ui, ws: &mut Workspace, settings: &Settings) -> Option<DocSource> {
    if ws.console.is_some() {
        let names: Vec<String> = ws
            .console
            .as_ref()
            .map(|s| s.archive.entries.iter().map(|e| e.name.clone()).collect())
            .unwrap_or_default();
        return console_rows(ui, ws, settings, &names, "", 1);
    }    let root = ws.path.clone();
    dir_rows(ui, ws, settings, &root, 1)
}

/// The entries of a console save under `prefix`, shown as folders like a Java world's.
fn console_rows(
    ui: &mut Ui,
    ws: &mut Workspace,
    settings: &Settings,
    names: &[String],
    prefix: &str,
    depth: usize,
) -> Option<DocSource> {
    let mut folders: Vec<String> = Vec::new();
    let mut files: Vec<&String> = Vec::new();
    for name in names {
        let Some(rest) = name.strip_prefix(prefix) else {
            continue;
        };
        match rest.split_once('/') {
            Some((dir, _)) => {
                if !folders.iter().any(|f| f == dir) {
                    folders.push(dir.to_string());
                }
            }
            None => files.push(name),
        }
    }
    folders.sort_by_key(|f| f.to_lowercase());
    files.sort_by_key(|f| f.to_lowercase());
    let mut out = None;
    for dir in folders {
        let path = format!("{prefix}{dir}/");
        let key = format!("console-dir:{path}");
        let open = ws.expanded.contains(&key);
        let resp = file_row(ui, depth, Icon::Folder, &dir, Some(open));
        row_ctx(ui, ws, &resp, &key);
        if resp.clicked() {
            if open {
                ws.expanded.remove(&key);
            } else {
                ws.expanded.insert(key);
            }
        }
        if open {
            if let Some(s) = console_rows(ui, ws, settings, names, &path, depth + 1) {
                out = Some(s);
            }
        }
    }
    for name in files {
        let base = name.rsplit('/').next().unwrap_or(name);
        if name.ends_with(".mcr") {
            let key = format!("console:{name}");
            let open = ws.expanded.contains(&key);
            let resp = file_row(ui, depth, Icon::ChunkGrid, base, Some(open));
            entry_ctx(ui, ws, &resp, &DocSource::ConsoleEntry(name.clone()));
            if resp.clicked() {
                if open {
                    ws.expanded.remove(&key);
                } else {
                    ws.expanded.insert(key.clone());
                }
            }
            if open {
                let chunks = ws
                    .console
                    .as_ref()
                    .map(|s| workspace::console_region_chunks(s, name))
                    .unwrap_or_default();
                for (x, z) in chunks {
                    let resp = file_row(ui, depth + 2, Icon::File, &t!("common.chunk", x = x, z = z), None);
                    row_ctx(ui, ws, &resp, &format!("{key}:{x}:{z}"));
                    if resp.clicked() {
                        out = Some(DocSource::ConsoleChunk { entry: name.clone(), x, z });
                    }
                }
            }
        } else {
            let is_player = mctk_console::is_player_entry(name);
            let (img, icon) = kind_icon(ui, settings, name, is_player);
            // A player's file is listed by the UUID inside it (as in the player list); hovering
            // shows the file.
            let inside = if is_player { console_uuid(ui, ws, name) } else { None };
            let mut resp = file_row_img(ui, depth, img.as_deref(), icon, inside.as_deref().unwrap_or(base), None);
            if inside.is_some() {
                resp = resp.on_hover_text(base);
            }
            let source = DocSource::ConsoleEntry(name.clone());
            entry_ctx(ui, ws, &resp, &source);
            if resp.clicked() {
                out = Some(source);
            }
        }
    }
    out
}

/// The `UUID` inside a console save's player file, read once and kept.
fn console_uuid(ui: &Ui, ws: &Workspace, entry: &str) -> Option<String> {
    let id = egui::Id::new(("console-player-uuid", &ws.path, entry));
    if let Some(found) = ui.ctx().data(|d| d.get_temp::<Option<String>>(id)) {
        return found;
    }
    let found = ws.console_player_uuid(entry);
    ui.ctx().data_mut(|d| d.insert_temp(id, found.clone()));
    found
}

/// The icon of a file in ALL FILES: a map or a player gets the picture used in its own section.
fn kind_icon(
    ui: &Ui,
    settings: &Settings,
    name: &str,
    in_players: bool,
) -> (Option<PathBuf>, Icon) {
    let base = name.rsplit('/').next().unwrap_or(name);
    if base == "level.dat" || base == "level.dat_old" {
        return (None, Icon::Level);
    }
    if base.starts_with("map_") && base.ends_with(".dat") {
        return (icons::pack_texture("item/filled_map.png"), Icon::File);
    }
    if in_players || base.starts_with("P_") {
        let stem = base.split('.').next().unwrap_or(base);
        let head = heads::profile(&settings.working_dir().join("heads"), stem, ui.ctx())
            .and_then(|p| p.head);
        return (head, Icon::User);
    }
    (None, Icon::File)
}

fn dir_rows(
    ui: &mut Ui,
    ws: &mut Workspace,
    settings: &Settings,
    dir: &Path,
    depth: usize,
) -> Option<DocSource> {
    let mut entries: Vec<(String, PathBuf, bool)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| {
            (
                e.file_name().to_string_lossy().to_string(),
                e.path(),
                e.path().is_dir(),
            )
        })
        .collect();
    entries.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
    });
    let mut out = None;
    for (name, path, is_dir) in entries {
        let key = path.display().to_string();
        let region = name.ends_with(".mca");
        if is_dir || region {
            let open = ws.expanded.contains(&key);
            let icon = if is_dir {
                Icon::Folder
            } else {
                Icon::ChunkGrid
            };
            let resp = file_row(ui, depth, icon, &name, Some(open));
            file_ctx(ui, ws, &resp, &path, is_dir);
            if resp.clicked() {
                if open {
                    ws.expanded.remove(&key);
                } else {
                    ws.expanded.insert(key.clone());
                }
            }
            if open {
                if is_dir {
                    if let Some(s) = dir_rows(ui, ws, settings, &path, depth + 1) {
                        out = Some(s);
                    }
                } else {
                    for (x, z) in workspace::region_chunks(&path) {
                        let resp = file_row(ui, depth + 2, Icon::File, &t!("common.chunk", x = x, z = z), None);
                        row_ctx(ui, ws, &resp, &format!("{key}:{x}:{z}"));
                        if resp.clicked() {
                            out = Some(DocSource::JavaChunk { region: path.clone(), x, z });
                        }
                    }
                }
            }
        } else {
            // A player's data and its backup are listed under their name, with their head,
            // once those are known.
            let (img, icon) = kind_icon(ui, settings, &name, is_player_file(&name));
            let shown = player_label(&name).unwrap_or_else(|| name.clone());
            let resp = file_row_img(ui, depth, img.as_deref(), icon, &shown, None);
            file_ctx(ui, ws, &resp, &path, false);
            if resp.clicked() {
                out = Some(DocSource::File(path));
            }
        }
    }
    out
}

/// A bar on the left of a side-panel row: red and the row faded when it is deleted but still
/// waiting for the save, green when it is new since the last save.
fn row_marker(ui: &Ui, rect: Rect, gone: bool, fresh: bool, edited: bool) {
    if !gone && !fresh && !edited {
        return;
    }
    if gone {
        ui.painter()
            .rect_filled(rect, 0.0, Color32::from_rgba_premultiplied(34, 14, 16, 150));
    }
    ui.painter().rect_filled(
        Rect::from_min_size(rect.min, vec2(3.0, rect.height())),
        0.0,
        if gone {
            theme::RED
        } else if fresh {
            theme::EDITOR_ACCENT
        } else {
            crate::nbt_view::EDITED
        },
    );
}

/// The right-click menu of a deleted row: it can only be brought back.
fn restore_menu(ui: &Ui, ws: &mut Workspace, resp: &egui::Response, source: &DocSource) {
    let root = ws.gone_root(source);
    crate::ctx_menu::context(ui, resp, |ui, _| {
        if root.is_some() && crate::nbt_view::white_item(ui, Icon::Undo, t!("common.undo")) {
            if let Some(root) = &root {
                ws.restore_deleted(root);
                ws.file_note = t!("common.restored", value = crate::workspace::source_name(root));
            }
        }
    });
}

/// A click on a side-panel row: Ctrl adds or removes it, Shift takes everything from the last
/// pick, a right-click inside the selection leaves it alone, anything else picks just this row.
fn pick_file(ws: &mut Workspace, path: &Path, command: bool, shift: bool, secondary: bool) {
    let inside = ws.selected_files.iter().any(|p| p == path);
    if secondary && inside {
        return;
    }
    if command && !secondary {
        if let Some(i) = ws.selected_files.iter().position(|p| p == path) {
            ws.selected_files.remove(i);
            ws.selected_file = ws.selected_files.last().cloned();
        } else {
            ws.selected_files.push(path.to_path_buf());
            ws.selected_file = Some(path.to_path_buf());
        }
        return;
    }
    if shift && !secondary {
        let at = |p: &Path| ws.file_rows_prev.iter().position(|(q, _)| q == p);
        if let (Some(a), Some(b)) = (ws.selected_file.as_deref().and_then(at), at(path)) {
            let (lo, hi) = (a.min(b), a.max(b));
            ws.selected_files = ws.file_rows_prev[lo..=hi].iter().map(|(p, _)| p.clone()).collect();
            return;
        }
    }
    ws.selected_files = vec![path.to_path_buf()];
    ws.selected_file = Some(path.to_path_buf());
}

/// Selection and highlight of a side-panel row that is neither a file nor a record, known by `key`: a click picks it
/// alone, and the panel's shortcuts no longer act on what was picked before.
fn row_ctx(ui: &Ui, ws: &mut Workspace, resp: &egui::Response, key: &str) {
    if resp.clicked() {
        (ws.selected_file, ws.selected_entry) = (None, None);
        ws.selected_files.clear();
        ws.selected_entries.clear();
        ws.selected_row = Some(key.to_string());
    }
    if ws.selected_row.as_deref() == Some(key) {
        ui.painter().rect_filled(resp.rect, 0.0, theme::accent_alpha(40));
    }
}

/// Starts renaming a file or folder, with its name ready to be replaced.
fn start_rename(ws: &mut Workspace, path: &Path) {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
    ws.renaming_file = Some((path.to_path_buf(), name));
}

/// Selection, highlight and right-click menu (cut, copy, paste, rename, delete) of a file or
/// folder row in the side panel. The menu acts on the whole selection when the row is in it.
fn file_ctx(ui: &mut Ui, ws: &mut Workspace, resp: &egui::Response, path: &Path, is_dir: bool) {
    ws.file_rows.push((path.to_path_buf(), resp.rect));
    if resp.clicked() || resp.secondary_clicked() {
        let (command, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        pick_file(ws, path, command, shift, resp.secondary_clicked());
        ws.selected_entry = None;
        ws.selected_entries.clear();
        ws.selected_row = None;
    }
    let source = DocSource::File(path.to_path_buf());
    let gone = ws.is_gone(&source);
    if resp.double_clicked() && !gone {
        start_rename(ws, path);
    }
    if ws.selected_files.iter().any(|p| p == path) || ws.selected_file.as_deref() == Some(path) {
        ui.painter().rect_filled(
            resp.rect,
            0.0,
            theme::accent_alpha(40),
        );
    }
    let fresh = !gone && ws.is_fresh(path);
    row_marker(ui, resp.rect, gone, fresh, !gone && !fresh && ws.is_edited(path));
    if gone {
        restore_menu(ui, ws, resp, &source);
        return;
    }
    let targets: Vec<PathBuf> = if ws.selected_files.iter().any(|p| p == path) {
        ws.selected_files.clone()
    } else {
        vec![path.to_path_buf()]
    };
    let (can_undo, can_redo) = (ws.file_can_undo(path), ws.file_can_redo(path));
    if resp.secondary_clicked() {
        ws.peeked = None;
    }
    ctx_menu::context(ui, resp, |ui, cx| {
        if !is_dir && workspace::is_grf_name(&path.to_string_lossy()) {
            if ctx_menu::item(ui, Icon::File, t!("common.edit_grf"), "", true) {
                if let Err(e) = edit_grf(ws, DocSource::File(path.to_path_buf())) {
                    ws.file_note = e;
                }
            }
            ctx_menu::separator(ui);
        }
        if can_undo && crate::nbt_view::white_item(ui, Icon::Undo, t!("common.undo")) {
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
            ws.file_note = match ws.file_undo(path) {
                Ok(()) => t!("editor.undid_the_last_change_to", name = name),
                Err(e) => e,
            };
        }
        if can_redo && crate::nbt_view::white_item(ui, Icon::Redo, t!("common.redo")) {
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
            ws.file_note = match ws.file_redo(path) {
                Ok(()) => t!("editor.redid_the_change_to", name = name),
                Err(e) => e,
            };
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        // A player's data: straight to their inventory.
        if is_player_file(&name) {
            if ctx_menu::painted(ui, t!("common.edit_inventory"), "", true, ctx_menu::item_icon("chest")) {
                open_player_inventory(ws, DocSource::File(path.to_path_buf()));
            }
            player_locate_menu(ui, ws, &DocSource::File(path.to_path_buf()));
            player_effects_menu(ui, cx, ws, &DocSource::File(path.to_path_buf()));
        }
        if name.starts_with("map_") && name.ends_with(".dat") && ctx_menu::item(ui, Icon::File, t!("common.open_map_editor"), "", true) {
            match ws.open_doc(DocSource::File(path.to_path_buf())) {
                Ok(()) => {
                    let opened = ws.active.and_then(|i| ws.docs.get_mut(i)).is_some_and(|d| d.tree.open_map_editor());
                    if !opened {
                        ws.file_note = t!("editor.that_file_has_no_map_picture").into();
                    }
                }
                Err(e) => ws.file_note = e,
            }
        }
        if ctx_menu::item(ui, Icon::Cut, t!("common.cut"), &ctx_menu::shortcut("X"), true) {
            ws.clip_files(&targets, true);
        }
        if ctx_menu::item(ui, Icon::Copy, t!("common.copy"), &ctx_menu::shortcut("C"), true) {
            ws.clip_files(&targets, false);
        }
        let can_paste = ws.file_clip.is_some();
        if ctx_menu::item(ui, Icon::Paste, t!("common.paste"), &ctx_menu::shortcut("V"), can_paste) {
            paste_beside(ws, path, is_dir);
        }
        if targets.len() == 1 && ctx_menu::item(ui, Icon::Rename, t!("common.rename"), t!("common.double_click"), true) {
            start_rename(ws, path);
        }
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Icon::Trash, t!("common.delete"), t!("common.del"), true) {
            ws.pending_delete = targets.iter().cloned().map(DocSource::File).collect();
        }
    });
}

/// `Status Effects â–¸` for a player's file or record: the effects on them now, read from it, and
/// a change made opens it and is made there (so it can be undone and saved).
/// "Locate in Explorer" for a player's file: the World Explorer at where they stand (in their dimension).
fn player_locate_menu(ui: &mut Ui, ws: &mut Workspace, source: &DocSource) {
    let Some(root) = ws.peek_root(source) else { return };
    // (A world's `level.dat` keeps its player under Data.)
    let p = if root.contains_key("Pos") { Some(&root) } else { root.get("Data").and_then(|d| d.get("Player")).and_then(mctk_nbt::Tag::as_compound) };
    let Some(p) = p else { return };
    let Some(at) = crate::map_view::feet(p) else { return };
    let dim = match (p.get("Dimension"), p.get("DimensionId")) {
        (Some(mctk_nbt::Tag::String(s)), _) => Some(s.trim_start_matches("minecraft:").to_string()),
        (Some(t), _) => t.as_i64().map(|n| if n == -1 { "the_nether" } else if n == 1 { "the_end" } else { "overworld" }.to_string()),
        (None, Some(t)) => t.as_i64().map(|n| if n == 1 { "the_nether" } else if n == 2 { "the_end" } else { "overworld" }.to_string()),
        _ => None,
    };
    if ctx_menu::item(ui, Icon::ChunkGrid, t!("nbt_view.locate_in_explorer"), "", true) {
        ws.map.locate(dim.as_deref(), at);
        ws.show_explorer = true;
    }
}

fn player_effects_menu(ui: &mut Ui, cx: &mut ctx_menu::Cx, ws: &mut Workspace, source: &DocSource) {
    let Some(c) = ws.peek_root(source) else { return };
    let version = c.get("DataVersion").and_then(mctk_nbt::Tag::as_i64);
    let effects = crate::mob_edit::effects(&c);
    let choices = crate::effects::choices(&c, crate::effects::Holder::Mob, version);
    let Some(e) = crate::effects::menu(ui, cx, &format!("{source:?}"), t!("common.status_effects"), &effects, &choices) else { return };
    ws.peeked = None;
    match ws.open_doc(source.clone()) {
        Ok(()) => {
            if let Some(d) = ws.active.and_then(|i| ws.docs.get_mut(i)) {
                d.tree.edit_root(crate::mob_edit::MobEdit::Effect(e));
            }
        }
        Err(e) => ws.file_note = e,
    }
}

/// Drag-select over the side panel's rows, as in a file manager.
fn file_select(ui: &Ui, ws: &mut Workspace, area: Rect, top: egui::Pos2) {
    let (pressed, down, pos, command) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_down(),
            i.pointer.interact_pos(),
            i.modifiers.command,
        )
    });
    // Leave the scrollbar on the right alone.
    let inside = Rect::from_min_max(area.min, pos2(area.right() - 14.0, area.bottom()));
    if pressed {
        ws.file_marquee = None;
        if let Some(p) = pos.filter(|p| inside.contains(*p) && ui.rect_contains_pointer(inside)) {
            ws.file_marquee = Some(workspace::FileMarquee {
                start: p - top,
                base: if command { ws.selected_files.clone() } else { Vec::new() },
                base_entries: if command { ws.selected_entries.clone() } else { Vec::new() },
                active: false,
            });
        }
    }
    if !down {
        ws.file_marquee = None;
        return;
    }
    let (Some(mut m), Some(cur)) = (ws.file_marquee.take(), pos) else {
        return;
    };
    let start = top + m.start;
    if !m.active && start.distance(cur) > 5.0 {
        m.active = true;
    }
    if m.active {
        ws.selected_row = None;
        let rect = Rect::from_two_pos(start, cur);
        let mut picked = m.base.clone();
        for (p, _) in ws.file_rows.iter().filter(|(_, r)| r.intersects(rect)) {
            if !picked.contains(p) {
                picked.push(p.clone());
            }
        }
        // (What was picked before the drag is let go of, unless Ctrl keeps it.)
        let kept = ws.selected_file.take().filter(|p| picked.contains(p));
        ws.selected_file = ws.file_rows.iter().find(|(_, r)| r.intersects(rect)).map(|(p, _)| p.clone()).or(kept);
        ws.selected_files = picked;
        let mut entries = m.base_entries.clone();
        for (s, _) in ws.entry_rows.iter().filter(|(_, r)| r.intersects(rect)) {
            if !entries.contains(s) {
                entries.push(s.clone());
            }
        }
        let kept = ws.selected_entry.take().filter(|s| entries.contains(s));
        ws.selected_entry = ws.entry_rows.iter().find(|(_, r)| r.intersects(rect)).map(|(s, _)| s.clone()).or(kept);
        ws.selected_entries = entries;
        ui.painter().with_clip_rect(area).rect(
            rect,
            0.0,
            theme::accent_alpha(40),
            Stroke::new(1.0_f32, theme::accent()),
            egui::StrokeKind::Inside,
        );
        ui.ctx().request_repaint();
    }
    ws.file_marquee = Some(m);
}

/// The "Rename" window for a file or folder: the old name starts out selected.
fn file_rename_dialog(ctx: &egui::Context, ws: &mut Workspace) {
    let Some((path, mut name)) = ws.renaming_file.take() else {
        return;
    };
    let (mut keep, mut done) = (true, false);
    egui::Window::new(t!("common.rename"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, crate::motion::window_offset(ctx, "file-rename"))
        .show(ctx, |ui| {
            let field = egui::Id::new("file-rename-field");
            let mut edit = egui::TextEdit::singleline(&mut name).id(field).show(ui);
            edit.response.request_focus();
            let seen = egui::Id::new("file-rename-seen");
            let key = path.display().to_string();
            if ui.data(|d| d.get_temp::<String>(seen)).as_deref() != Some(key.as_str()) {
                ui.data_mut(|d| d.insert_temp(seen, key));
                // Without the extension, the name part is what is selected, as in a file manager.
                let len = name.chars().count();
                let stem = if path.is_dir() {
                    len
                } else {
                    name.rfind('.').filter(|i| *i > 0).map_or(len, |i| name[..i].chars().count())
                };
                edit.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(stem),
                )));
                edit.state.store(ui.ctx(), field);
                ui.ctx().request_repaint();
            }
            ui.horizontal(|ui| {
                done = ui.button(t!("common.rename")).clicked()
                    || ui.input(|i| i.key_pressed(egui::Key::Enter));
                keep = !ui.button(t!("common.cancel")).clicked() && !ui.input(|i| i.key_pressed(egui::Key::Escape));
            });
        });
    if done || !keep {
        ctx.data_mut(|d| d.remove::<String>(egui::Id::new("file-rename-seen")));
    }
    if done {
        match ws.rename_file(&path, &name) {
            Ok(note) if !note.is_empty() => ws.file_note = note,
            Ok(_) => {}
            Err(e) => ws.file_note = e,
        }
    } else if keep {
        ws.renaming_file = Some((path, name));
    }
}
/// Selection, highlight and right-click menu of a row that is not a file on disk (a Bedrock
/// database record or a console archive entry); those can only be deleted.
/// Opens a player's file or record and, in it, their inventory screen.
fn open_player_inventory(ws: &mut Workspace, source: DocSource) {
    match ws.open_doc(source) {
        Ok(()) => {
            let opened = ws.active.and_then(|i| ws.docs.get_mut(i)).is_some_and(|d| d.tree.open_player_inventory());
            if !opened {
                ws.file_note = t!("editor.that_player_has_no_inventory_saved").into();
            }
        }
        Err(e) => ws.file_note = e,
    }
}

fn entry_ctx(ui: &mut Ui, ws: &mut Workspace, resp: &egui::Response, source: &DocSource) {
    ws.entry_rows.push((source.clone(), resp.rect));
    if resp.clicked() || resp.secondary_clicked() {
        let (command, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        let inside = ws.selected_entries.contains(source);
        if resp.secondary_clicked() && inside {
            // The menu then acts on everything picked.
        } else if resp.clicked() && command {
            if let Some(i) = ws.selected_entries.iter().position(|s| s == source) {
                ws.selected_entries.remove(i);
            } else {
                ws.selected_entries.push(source.clone());
            }
        } else {
            // (With Shift all from the last one picked to this one, if that one is listed.)
            let at = |s: &DocSource| ws.entry_rows_prev.iter().position(|(q, _)| q == s);
            let last = ws.selected_entry.as_ref().filter(|_| resp.clicked() && shift).and_then(at);
            ws.selected_entries = match last.zip(at(source)) {
                Some((a, b)) => ws.entry_rows_prev[a.min(b)..=a.max(b)].iter().map(|(s, _)| s.clone()).collect(),
                None => vec![source.clone()],
            };
        }
        ws.selected_entry = ws.selected_entries.last().cloned().or_else(|| Some(source.clone()));
        ws.selected_file = None;
        ws.selected_files.clear();
        ws.selected_row = None;
    }
    if ws.selected_entries.contains(source) || ws.selected_entry.as_ref() == Some(source) {
        ui.painter().rect_filled(
            resp.rect,
            0.0,
            theme::accent_alpha(40),
        );
    }
    let gone = ws.is_gone(source);
    row_marker(ui, resp.rect, gone, false, false);
    if gone {
        restore_menu(ui, ws, resp, source);
        return;
    }
    let is_map = match source {
        DocSource::ConsoleEntry(n) => {
            let base = n.rsplit('/').next().unwrap_or(n);
            base.starts_with("map_") && base.ends_with(".dat")
        }
        DocSource::BedrockKey(k) => k.starts_with(b"map_"),
        _ => false,
    };
    let is_player = match source {
        DocSource::ConsoleEntry(n) => mctk_console::is_player_entry(n),
        DocSource::BedrockKey(k) => k.as_slice() == b"~local_player" || k.starts_with(b"player_"),
        _ => false,
    };
    if resp.secondary_clicked() {
        ws.peeked = None;
    }
    ctx_menu::context(ui, resp, |ui, cx| {
        // A player's record: straight to their inventory; their status effects.
        if is_player {
            if ctx_menu::painted(ui, t!("common.edit_inventory"), "", true, ctx_menu::item_icon("chest")) {
                open_player_inventory(ws, source.clone());
            }
            player_locate_menu(ui, ws, source);
            player_effects_menu(ui, cx, ws, source);
            ctx_menu::separator(ui);
        }
        if is_map && ctx_menu::item(ui, Icon::File, t!("common.open_map_editor"), "", true) {
            match ws.open_doc(source.clone()) {
                Ok(()) => {
                    let opened = ws.active.and_then(|i| ws.docs.get_mut(i)).is_some_and(|d| d.tree.open_map_editor());
                    if !opened {
                        ws.file_note = t!("editor.that_entry_has_no_map_picture").into();
                    }
                }
                Err(e) => ws.file_note = e,
            }
        }
        if is_map {
            ctx_menu::separator(ui);
        }
        if let DocSource::ConsoleEntry(name) = source {
            if workspace::is_grf_name(name) {
                grf_menu(ui, ws, name);
            }
        }
        if ctx_menu::item(ui, Icon::Trash, t!("common.delete"), t!("common.del"), true) {
            ws.pending_delete = if ws.selected_entries.contains(source) {
                ws.selected_entries.clone()
            } else {
                vec![source.clone()]
            };
        }
    });
}

fn grf_dialog() -> rfd::FileDialog {
    rfd::FileDialog::new().add_filter(t!("editor.game_rules"), &["grf"])
}

/// Export and Replace, on a console save's game rules file.
fn grf_menu(ui: &mut Ui, ws: &mut Workspace, name: &str) {
    let base = name.rsplit('/').next().unwrap_or(name);
    let mut done: Option<Result<(), String>> = None;
    if ctx_menu::item(ui, Icon::File, t!("common.edit_grf"), "", true) {
        done = Some(edit_grf(ws, DocSource::ConsoleEntry(name.to_string())));
    }
    if ctx_menu::item(ui, Icon::File, t!("editor.export_grf"), "", true) {
        let data = ws.console.as_ref().and_then(|s| s.archive.get(name)).map(|e| e.data.clone());
        if let (Some(data), Some(path)) = (data, grf_dialog().set_file_name(base).save_file()) {
            done = Some(std::fs::write(path, data).map_err(|e| e.to_string()));
        }
    }
    if ctx_menu::item(ui, Icon::File, t!("editor.replace_with_grf_file"), "", true) {
        if let Some(path) = grf_dialog().pick_file() {
            done = Some(std::fs::read(path).map_err(|e| e.to_string()).and_then(|d| ws.put_grf(Some(name.to_string()), d)));
        }
    }
    if let Some(Err(e)) = done {
        ws.file_note = e;
    }
    ctx_menu::separator(ui);
}

/// Opens a world's settings and game rules screen over its level.dat (or, in the newest Java, its game_rules.dat).
fn edit_rules(ws: &mut Workspace, source: DocSource) -> Result<(), String> {
    ws.show_explorer = false;
    ws.open_doc(source)?;
    let opened = ws.active.and_then(|i| ws.docs.get_mut(i)).is_some_and(|d| d.tree.open_rules_editor());
    if opened { Ok(()) } else { Err(t!("rules_view.not_a_world").into()) }
}

/// Opens a game rules file in its editor.
fn edit_grf(ws: &mut Workspace, source: DocSource) -> Result<(), String> {
    ws.show_explorer = false;
    let file = match &source {
        DocSource::File(p) => Some(p.clone()),
        _ => None,
    };
    ws.open_doc(source)?;
    let opened = ws.active.and_then(|i| ws.docs.get_mut(i)).is_some_and(|d| d.tree.open_grf_editor(file));
    if opened { Ok(()) } else { Err(t!("editor.that_is_not_a_game_rules_file").into()) }
}

/// The GRF section of a console save: its game rules files, or buttons to add one.
fn grf_rows(ui: &mut Ui, ws: &mut Workspace) -> Option<DocSource> {
    let names: Vec<String> = ws
        .console
        .as_ref()
        .map(|s| s.archive.entries.iter().map(|e| e.name.clone()).filter(|n| workspace::is_grf_name(n)).collect())
        .unwrap_or_default();
    // (The preview reads button images from the game, found from where the world is.)
    crate::grf_icons::hint(&ws.original);
    let mut clicked = None;
    for name in &names {
        let source = DocSource::ConsoleEntry(name.clone());
        let resp = file_row_img(ui, 1, None, Icon::File, name.rsplit('/').next().unwrap_or(name), None);
        entry_ctx(ui, ws, &resp, &source);
        if resp.clicked() {
            clicked = Some(source);
        }
    }
    if names.is_empty() {
        // One button; the popup asks which way.
        let asking = egui::Id::new("grf-add");
        ui.add_space(4.0);
        if widgets::button(ui, Some(Icon::Plus), t!("common.add"), LEFT_PANEL - 12.0, true).on_hover_text(t!("editor.add_a_game_rules_file_grf_to_this_world")).clicked() {
            ui.ctx().data_mut(|d| d.insert_temp(asking, true));
        }
        ui.add_space(4.0);
        if ui.ctx().data(|d| d.get_temp::<bool>(asking)).unwrap_or(false) {
            let answer = dialog(
                ui.ctx(),
                "grf-add-dialog",
                t!("editor.add_game_rules"),
                &[(t!("editor.start_a_new_requiredgamerules_grf_or").into(), false)],
                &[(Some(Icon::Plus), t!("editor.new_file")), (Some(Icon::File), t!("editor.import")), (None, t!("common.cancel"))],
                false,
            );
            if let Some(picked) = answer {
                ui.ctx().data_mut(|d| d.remove::<bool>(asking));
                let data = match picked {
                    Some(0) => {
                        let platform = ws.console.as_ref().map_or(mctk_console::Platform::Ps3, |s| s.platform);
                        let (packing, root) = mctk_console::grf_new(platform);
                        Some(mctk_console::grf_write(packing, &root).map_err(|e| e.to_string()))
                    }
                    // (A pack's words, when they are beside it, come with its rules.)
                    Some(1) => grf_dialog().pick_file().map(|path| {
                        let data = std::fs::read(&path).map_err(|e| e.to_string())?;
                        mctk_console::grf_for_world(&data, crate::grf_view::words_bytes_beside(&path)).map_err(|e| e.to_string())
                    }),
                    _ => None,
                };
                if let Some(Err(e)) = data.map(|d| d.and_then(|d| ws.put_grf(None, d))) {
                    ws.file_note = e;
                }
            }
        }
    }
    clicked
}
/// Pastes into `path` when it is a folder, else into the folder holding it.
fn paste_beside(ws: &mut Workspace, path: &Path, is_dir: bool) {
    let dir = if is_dir {
        Some(path.to_path_buf())
    } else {
        path.parent().map(Path::to_path_buf)
    };
    if let Some(dir) = dir {
        ws.file_note = ws.paste_file(&dir).unwrap_or_else(|e| e);
    }
}

/// Ctrl+C / X / V / A and Delete on the files picked in the side panel.
fn sidebar_shortcuts(ui: &Ui, ws: &mut Workspace) {
    if !ws.pending_delete.is_empty()
        || ws.renaming_file.is_some()
        || ui.ctx().wants_keyboard_input()
        || !ui.ui_contains_pointer()
    {
        return;
    }
    let Some(sel) = ws.selected_file.clone().or_else(|| ws.selected_files.first().cloned()) else {
        // Rows that are not files (console entries, Bedrock records): select all and delete.
        if ws.selected_entry.is_some() || !ws.selected_entries.is_empty() {
            let (delete, all) = ui.input(|i| {
                (
                    crate::keys::in_input(i, crate::keys::Cmd::Delete),
                    crate::keys::in_input(i, crate::keys::Cmd::SelectAll),
                )
            });
            if all {
                ws.selected_entries = ws.entry_rows_prev.iter().map(|(s, _)| s.clone()).collect();
            }
            if delete {
                ws.pending_delete = if ws.selected_entries.is_empty() {
                    ws.selected_entry.clone().into_iter().collect()
                } else {
                    ws.selected_entries.clone()
                };
            }
        }
        return;
    };
    // (With the World Explorer open in 3D and something to copy or paste there, the clipboard is its.)
    if ws.show_explorer && ws.map.in_3d() && ui.input(|i| i.events.iter().any(|e| match e {
        egui::Event::Copy | egui::Event::Cut => ws.map.sel_box.is_some(),
        egui::Event::Paste(_) => ws.map.clipboard.is_some(),
        _ => false,
    })) {
        return;
    }
    let (mut copy, mut cut, mut paste, mut delete, mut all) = (false, false, false, false, false);
    ui.input(|i| {
        delete |= crate::keys::in_input(i, crate::keys::Cmd::Delete);
        all |= crate::keys::in_input(i, crate::keys::Cmd::SelectAll);
        for e in &i.events {
            match e {
                egui::Event::Copy => copy = true,
                egui::Event::Cut => cut = true,
                egui::Event::Paste(_) => paste = true,
                egui::Event::Key { key, pressed: true, modifiers, .. } => match key {
                    egui::Key::C if modifiers.command => copy = true,
                    egui::Key::X if modifiers.command => cut = true,
                    egui::Key::V if modifiers.command => paste = true,
                    _ => {}
                },
                _ => {}
            }
        }
    });
    let targets: Vec<PathBuf> = if ws.selected_files.is_empty() {
        vec![sel.clone()]
    } else {
        ws.selected_files.clone()
    };
    if all {
        // Everything beside the picked row.
        let parent = sel.parent().map(Path::to_path_buf);
        ws.selected_files = ws
            .file_rows_prev
            .iter()
            .filter(|(p, _)| p.parent().map(Path::to_path_buf) == parent)
            .map(|(p, _)| p.clone())
            .collect();
    }
    if cut {
        ws.clip_files(&targets, true);
    } else if copy {
        ws.clip_files(&targets, false);
    }
    if paste && ws.file_clip.is_some() {
        let is_dir = sel.is_dir();
        paste_beside(ws, &sel, is_dir);
    }
    if delete {
        // (A drag can pick rows that are not files with them: a Bedrock world's players and its level.dat.)
        ws.pending_delete = targets.into_iter().map(DocSource::File).chain(ws.selected_entries.iter().cloned()).collect();
    }
}
/// Works out the notes beside the active document's tags once its edits have settled.
fn refresh_styles(ui: &Ui, ws: &mut Workspace) {
    let ed = ws.style_edition();
    let Some(d) = ws.active.and_then(|i| ws.docs.get_mut(i)) else { return };
    let now = ui.input(|i| i.time);
    if d.seen.0 != d.tree.generation {
        d.seen = (d.tree.generation, now);
    }
    if d.styled == Some(d.tree.generation) {
        return;
    }
    if d.styled.is_some() && now - d.seen.1 < 0.4 {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(400));
        return;
    }
    d.tree.styles = crate::info::style_tree(&d.tree.root.tag, ed, d.file_type());
    d.styled = Some(d.tree.generation);
}
/// Whether a file is named after a player's UUID, as the files kept for a player are.
fn is_player_file(file: &str) -> bool {
    file.split_once('.').is_some_and(|(stem, ext)| {
        heads::normalise(stem).is_some() && matches!(ext, "dat" | "dat_old")
    })
}

/// A player's file as it is listed: their name, with what kind of file it is when that is not
/// their data itself. `None` until the name is known, or for other files.
fn player_label(file: &str) -> Option<String> {
    let (stem, ext) = file.split_once('.')?;
    let name = heads::cached_name(stem)?;
    let kind = match ext {
        "dat" => t!("editor.current"),
        "dat_old" => t!("editor.backup"),
        _ => return None,
    };
    Some(format!("{name}{kind}"))
}

/// The icon a tab shows: the one its file has in the side panel (a player's head, the level
/// icon, a picture's own thumbnail, ...).
fn tab_icon(ui: &Ui, settings: &Settings, d: &workspace::Doc) -> (Option<PathBuf>, Icon) {
    match &d.source {
        DocSource::File(p) => {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            kind_icon(ui, settings, name, is_player_file(name))
        }
        DocSource::ConsoleEntry(name) => kind_icon(ui, settings, name, mctk_console::is_player_entry(name)),
        DocSource::BedrockKey(k) => {
            let name = String::from_utf8_lossy(k).to_string();
            if name.starts_with("map_") {
                (icons::pack_texture("item/filled_map.png"), Icon::File)
            } else if name == "~local_player" || name.starts_with("player_") {
                kind_icon(ui, settings, &name, true)
            } else {
                (None, Icon::File)
            }
        }
        DocSource::JavaChunk { .. } | DocSource::BedrockChunk { .. } | DocSource::ConsoleChunk { .. } => {
            (None, Icon::ChunkGrid)
        }
    }
}

/// What a tab is called: a player's file shows their name once it is known.
fn tab_title(d: &workspace::Doc) -> String {
    if let DocSource::File(p) = &d.source {
        let file = p.file_name().and_then(|n| n.to_str());
        if let Some(label) = file.and_then(player_label) {
            return label;
        }
    }
    // A console save's player file: the `UUID` inside it, not the account's file name.
    if let DocSource::ConsoleEntry(name) = &d.source {
        if mctk_console::is_player_entry(name) {
            if let Some(mctk_nbt::Tag::String(s)) = d.tree.root.tag.get("UUID") {
                if !s.is_empty() {
                    return s.clone();
                }
            }
        }
    }
    d.title.clone()
}

/// A small X that lights up under the pointer, as on the messages in the corner.
pub fn close_button(ui: &mut Ui, rect: Rect, id: egui::Id) -> egui::Response {
    let resp = ui.interact(rect, id, Sense::click());
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, theme::radius(4), theme::wash(28));
    }
    icons::paint(
        ui.painter(),
        rect.shrink(rect.width() * 0.25),
        Icon::Close,
        if resp.hovered() { theme::strong() } else { theme::text_muted() },
    );
    resp
}

fn tabs(
    ui: &mut Ui,
    ws: &mut Workspace,
    full_precision: bool,
    settings: &Settings,
    status: &mut String,
) {
    refresh_styles(ui, ws);
    let full = ui.max_rect();
    let strip = Rect::from_min_size(full.min, vec2(full.width(), 40.0));
    ui.painter().rect_filled(strip, 0.0, theme::card());
    let ctx = ui.ctx().clone();
    let mut close = None;
    // The tab being dragged (its uid) and where inside it the pointer took hold; kept in egui's
    // memory so it survives the frames in between, and dropped when the button is released.
    let drag_id = egui::Id::new("editor-tab-drag");
    let held: Option<(u64, f32)> = ctx
        .data(|m| m.get_temp(drag_id))
        .filter(|_| ctx.input(|i| i.pointer.primary_down()));
    if held.is_none() {
        ctx.data_mut(|m| m.remove::<(u64, f32)>(drag_id));
    }
    let pointer_x = ctx.input(|i| i.pointer.interact_pos()).map(|p| p.x);
    let titles: Vec<String> = ws
        .docs
        .iter()
        .map(|d| {
            let title = tab_title(d);
            if d.tree.dirty {
                format!("{title}*")
            } else {
                title
            }
        })
        .collect();
    let widths: Vec<f32> = titles
        .iter()
        .map(|t| {
            ui.fonts(|f| {
                f.layout_no_wrap(t.clone(), theme::bold(14.0), Color32::WHITE)
                    .size()
                    .x
            }) + 78.0
        })
        .collect();
    // Where each tab sits when nothing is being dragged.
    let mut slots = Vec::with_capacity(widths.len());
    let mut at = strip.left() + 4.0;
    for w in &widths {
        slots.push(at);
        at += w + 2.0;
    }
    let total = (at - strip.left() - 4.0 - 2.0).max(0.0);
    // When the tabs do not all fit, the strip scrolls and two arrows take the right-hand end.
    let arrow = 24.0;
    let overflow = total > strip.width() - 8.0;
    let view = if overflow {
        Rect::from_min_max(strip.min, pos2(strip.right() - 2.0 * arrow - 4.0, strip.bottom()))
    } else {
        strip
    };
    let view_w = view.width() - 8.0;
    let max_scroll = (total - view_w).max(0.0);
    let held_at = held.and_then(|(uid, _)| ws.docs.iter().position(|d| d.uid == uid));
    let active_uid = ws.active.and_then(|i| ws.docs.get(i)).map(|d| d.uid);
    // Bring the current tab into view when it changes or a tab is added.
    if (active_uid, ws.docs.len()) != ws.tab_seen && held.is_none() {
        if let Some(i) = ws.active.filter(|i| *i < widths.len()) {
            let left = slots[i] - strip.left() - 4.0;
            let right = left + widths[i];
            if left < ws.tab_scroll {
                ws.tab_scroll = left;
            } else if right > ws.tab_scroll + view_w {
                ws.tab_scroll = right - view_w;
            }
        }
        ws.tab_seen = (active_uid, ws.docs.len());
    }
    if overflow && ui.rect_contains_pointer(strip) {
        let wheel = ctx.input(|i| i.smooth_scroll_delta);
        ws.tab_scroll -= wheel.x + wheel.y;
    }
    // Holding a tab near either end of the strip scrolls it, faster the closer to the end.
    if let (true, Some(px)) = (held.is_some() && overflow, pointer_x) {
        let zone = 48.0;
        // Not capped at the strip's edge: the further past it the pointer is, the faster.
        let push = ((zone - (px - view.left())) / zone).clamp(0.0, 8.0)
            - ((zone - (view.right() - px)) / zone).clamp(0.0, 8.0);
        if push != 0.0 {
            let dt = ctx.input(|i| i.stable_dt).min(0.05);
            ws.tab_scroll -= push * 700.0 * dt;
            ctx.request_repaint();
        }
    }
    ws.tab_scroll = ws.tab_scroll.clamp(0.0, max_scroll);
    let off =ctx.animate_value_with_time(egui::Id::new("tab-scroll"), ws.tab_scroll, if held.is_some() { 0.0 } else { crate::motion::secs(0.12) });
    let mut tui = ui.new_child(egui::UiBuilder::new().max_rect(view).id_salt("tab-strip"));
    tui.set_clip_rect(view);
    // The dragged tab is drawn last, over the others.
    let order: Vec<usize> = (0..ws.docs.len())
        .filter(|i| Some(*i) != held_at)
        .chain(held_at)
        .collect();
    for i in order {
        let d = &ws.docs[i];
        let title = titles[i].clone();
        let w = widths[i];
        let is_held = held_at == Some(i);
        let target_x = match (held, pointer_x) {
            // Free to go past either end of the strip; it settles into its place on release.
            (Some((_, grab)), Some(px)) if is_held => px - grab,
            _ => slots[i] - off,
        };
        // The others slide to their new places; the dragged tab follows the pointer at once.
        let x = ctx.animate_value_with_time(
            egui::Id::new(("tab-x", d.uid)),
            target_x,
            if is_held { 0.0 } else { crate::motion::secs(0.12) },
        );
        let r = Rect::from_min_size(pos2(x, strip.top() + 4.0), vec2(w, 36.0));
        // Keyed by the tab, not its position, so a drag keeps hold of it while tabs reorder.
        let resp = tui
            .interact(r, tui.id().with(("tab", d.uid)), Sense::click_and_drag())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.drag_started() {
            ws.active = Some(i);
            if let Some(px) = pointer_x {
                ctx.data_mut(|m| m.insert_temp(drag_id, (d.uid, px - r.left())));
            }
        }
        let active = ws.active == Some(i);
        tui.painter().rect_filled(
            r,
            egui::CornerRadius {
                nw: 4,
                ne: 4,
                sw: 0,
                se: 0,
            },
            if active {
                theme::bg()
            } else if resp.hovered() {
                theme::button()
            } else {
                theme::card()
            },
        );
        if active {
            tui.painter().line_segment(
                [r.left_top(), r.right_top()],
                Stroke::new(2.0_f32, theme::accent()),
            );
        }
        let cr = Rect::from_center_size(r.left_center() + vec2(17.0, 0.0), Vec2::splat(24.0));
        let id = tui.id().with(("tab-close", d.uid));
        let close_resp = close_button(&mut tui, cr, id);
        // The same icon the file has in the side panel, between the X and the name.
        let ir = Rect::from_center_size(r.left_center() + vec2(45.0, 0.0), Vec2::splat(16.0));
        let (picture, icon) = tab_icon(&tui, settings, d);
        if !picture.as_deref().is_some_and(|p| icons::file_image(tui.painter(), ir, p)) {
            icons::paint(
                tui.painter(),
                ir,
                icon,
                if active { theme::strong() } else { theme::text_muted() },
            );
        }
        tui.painter().text(
            r.left_center() + vec2(60.0, 0.0),
            Align2::LEFT_CENTER,
            title,
            theme::bold(14.0),
            if active {
                theme::strong()
            } else {
                theme::text_muted()
            },
        );
        if close_resp.clicked() {
            close = Some(i);
        } else if resp.clicked() {
            ws.active = Some(i);
        }
    }
    if overflow {
        for (n, (glyph, step)) in [("\u{2039}", -180.0_f32), ("\u{203A}", 180.0)].into_iter().enumerate() {
            let r = Rect::from_min_size(
                pos2(strip.right() - 2.0 * arrow - 2.0 + n as f32 * arrow, strip.top() + 4.0),
                vec2(arrow, 36.0),
            );
            let resp = ui.interact(r, ui.id().with(("tab-arrow", n)), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(r, 0.0, theme::button());
            }
            ui.painter().text(
                r.center(),
                Align2::CENTER_CENTER,
                glyph,
                theme::bold(18.0),
                theme::text(),
            );
            if resp.clicked() {
                ws.tab_scroll = (ws.tab_scroll + step).clamp(0.0, max_scroll);
            }
        }
    }
    if let Some(i) = close {
        // Unsaved edits, or something being written there: ask first (the dialog is in `keep_up`, next to the others).
        ws.docs[i].tree.take_in_text();
        if ws.docs[i].tree.dirty && !ws.docs[i].tree.read_only {
            ws.pending_close = Some(ws.docs[i].uid);
        } else {
            ws.close_doc(i);
        }
    } else if let (Some(i), Some(_), Some(px)) = (held_at, held, pointer_x) {
        // The dragged tab goes after every other tab whose middle is left of the pointer.
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        // The pointer decides, not the dragged tab's own middle: a wide tab's middle can never
        // get left of a narrow first tab's.
        let middle = px;
        let mut left = strip.left() + 4.0 - off;
        let mut target = 0;
        for (j, w) in widths.iter().enumerate() {
            if j != i {
                target += (middle > left + w / 2.0) as usize;
                left += w + 2.0;
            }
        }
        if target != i {
            let doc = ws.docs.remove(i);
            ws.docs.insert(target, doc);
            ws.active = Some(target);
        }
    }
    let body = Rect::from_min_max(pos2(full.left(), strip.bottom()), full.max);
    // Each tab's tree has ids of its own, so it keeps its place while another is looked at.
    let salt = ws.active.and_then(|i| ws.docs.get(i)).map(|d| d.uid);
    // Another tab's tree fades in (not on a reorder: the tab is the same one). One clock per
    // world, so going to another world is only the page's arrival, not this as well.
    let arriving = crate::motion::changed(ui.ctx(), egui::Id::new(("tab-enter", &ws.path)), salt);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt(("doc", salt)));
    let mut map_request = None;
    let mut locate = None;
    let mut texts = body;
    match ws.active.and_then(|i| ws.docs.get_mut(i)) {
        Some(d) => {
            crate::season::below(ui.painter(), body, texts);
            d.tree.deletable = matches!(
                d.source,
                DocSource::File(_) | DocSource::BedrockKey(_) | DocSource::ConsoleEntry(_)
            ) && !d.tree.read_only;
            d.tree.ui(&mut child, full_precision);
            if !d.tree.status.is_empty() {
                *status = std::mem::take(&mut d.tree.status);
            }
            if std::mem::take(&mut d.tree.delete_requested) {
                ws.pending_delete = vec![d.source.clone()];
            }
            map_request = d.tree.open_map_request.take();
            locate = d.tree.locate_request.take();
        }
        None => {
            let hint = ui.painter().layout_no_wrap(t!("editor.open_level_dat_a_player_a_map_or_any_file").into(), theme::regular(14.0), theme::text_dim());
            texts = Rect::from_center_size(body.center(), hint.size());
            crate::season::behind(ui.painter(), body, texts, 1.0);
            child.painter().galley(texts.min, hint, theme::text_dim());
        }
    }
    crate::season::veil(ui.painter(), body, texts, arriving);
    // "Locate in Explorer": the World Explorer opens at that place, in the dimension of the chunk it is in (the map may
    // show another by now).
    if let Some((dimension, at)) = locate {
        let chunk = ws.active.and_then(|i| ws.docs.get(i)).and_then(|d| ws.tab_chunk(&d.source));
        ws.map.locate(dimension.or(chunk.map(|c| c.0)).as_deref(), at);
        ws.show_explorer = true;
        // (What was changed in this tab shows there once it is saved: said as the tools there say it.)
        if let Some(d) = ws.active.and_then(|i| ws.docs.get(i)).filter(|d| d.tree.dirty && !d.tree.only_adopted()) {
            *status = t!("workspace.save_or_close_the_tab_first_it_has", title = d.title);
        }
    }
    // A map item asked for its map: the file in this world named after it.
    if let Some(name) = map_request {
        let found = ws.maps().into_iter().find(|(n, _)| n.trim_end_matches(".dat") == name);
        match found {
            Some((_, source)) => match ws.open_doc(source) {
                Ok(()) => {
                    let opened = ws.active.and_then(|i| ws.docs.get_mut(i)).is_some_and(|d| d.tree.open_map_editor());
                    if !opened {
                        *status = t!("editor.that_map_has_no_picture").into();
                    }
                }
                Err(e) => *status = e,
            },
            None => *status = t!("editor.this_world_has_no_file", name = name),
        }
    }
}

#[cfg(test)]
fn explorer(ui: &mut Ui, ws: &mut Workspace, status: &mut String) {
    crate::explorer_ui::show(ui, ws, status, &mut crate::pruner::PruneTools::default());
}

/// Opens each of the chunks in its own tab; the last one is left showing.
pub(crate) fn open_chunks(ws: &mut Workspace, chunks: &[(i32, i32)], status: &mut String) {
    // (A chunk the World Explorer changed opens with its changes, unsaved: see `Workspace::open_doc`.)
    let mut missing = 0;
    for &(x, z) in chunks {
        match ws.chunk_source(x, z) {
            Some(s) => {
                if let Err(e) = ws.open_doc(s) {
                    *status = e;
                }
            }
            None => missing += 1,
        }
    }
    if missing > 0 {
        *status = if chunks.len() == 1 {
            t!("editor.that_chunk_is_not_stored").to_string()
        } else {
            t!("editor.of_the_chunks_are_not_stored", missing = missing)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The World Explorer drawn in a window shrunk to nothing (as when it is minimized) and tiny,
    /// in each of its views and with each tool's card showing: no panic.
    #[test]
    fn the_explorer_survives_a_window_of_no_size() {
        let Ok(world) = std::env::var("MCTK_SNAPSHOT_WORLD") else { return };
        let mut ws = Workspace::open(std::path::Path::new(&world), UiEdition::Java, &crate::settings::Settings::default(), false, false).expect("opens");
        ws.show_explorer = true;
        ws.map.sel_box = Some(([20, 63, 2], [27, 70, 9]));
        ws.map.box_mode = true;
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut status = String::new();
        for (k, preset) in ["x=24;z=8;zoom=2;tilt=0;yaw=0;pitch=0;dolly=1", "x=24;z=8;zoom=8;tilt=0;yaw=0;pitch=0;dolly=1", "x=24;z=8;zoom=16;tilt=1;yaw=0.5;pitch=0;dolly=0.7"].into_iter().enumerate() {
            ws.map.dev_preset(preset);
            // The controls on the view folded out.
            ws.map.dev_fold(k as u8);
            // (Narrow and short too: the toolbar wraps onto more rows than the window is tall.)
            let sizes = [(1200.0, 700.0), (0.0, 0.0), (1.0, 1.0), (40.0, 20.0), (300.0, 120.0), (300.0, 500.0), (160.0, 90.0), (240.0, 200.0), (120.0, 400.0), (500.0, 60.0), (0.0, 0.0), (1200.0, 700.0)];
            for tool in ["select", "box", "fill", "replace", "biome", "brush", "place", "cloud", "paste"] {
                crate::explorer_ui::dev_tool(&mut ws, tool);
                for (w, h) in sizes {
                    for _ in 0..3 {
                        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(w, h))), ..Default::default() };
                        let _ = ctx.run(input, |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| explorer(ui, &mut ws, &mut status));
                        });
                    }
                }
            }
        }
    }

    /// A folder of its own with a level.dat in it: both of them.
    fn small_world(name: &str) -> (PathBuf, PathBuf) {
        use mctk_nbt::{Compound, NamedTag, Tag};
        let dir = std::env::temp_dir().join(format!("mctk-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let level = dir.join("level.dat");
        let mut rules = Compound::new();
        rules.insert("keepInventory".into(), Tag::String("false".into()));
        let mut data = Compound::new();
        data.insert("DataVersion".into(), Tag::Int(3465));
        data.insert("LevelName".into(), Tag::String("settings row".into()));
        data.insert("GameRules".into(), Tag::Compound(rules));
        let mut root = Compound::new();
        root.insert("Data".into(), Tag::Compound(data));
        std::fs::write(&level, mctk_nbt::to_bytes(&NamedTag { name: String::new(), tag: Tag::Compound(root) }, mctk_nbt::Flavor::Java).unwrap()).unwrap();
        (dir, level)
    }

    /// A window with nothing but the page in it, gone through frame by frame.
    struct Window {
        ctx: egui::Context,
        settings: Settings,
        time: f64,
        size: Vec2,
    }

    impl Window {
        fn new(width: f32, height: f32) -> Window {
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            crate::icons::install_textures(&ctx);
            Window { ctx, settings: Settings::default(), time: 0.0, size: vec2(width, height) }
        }

        /// One frame: what it drew.
        fn frame(&mut self, page: &mut EditorPage, events: Vec<egui::Event>) -> Vec<egui::Shape> {
            self.time += 0.1;
            let modifiers = events.iter().find_map(|e| if let egui::Event::Key { modifiers, .. } = e { Some(*modifiers) } else { None }).unwrap_or_default();
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, self.size)), time: Some(self.time), events, modifiers, ..Default::default() };
            let out = self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    drop(page.ui(ui, &mut self.settings));
                });
            });
            out.shapes.into_iter().map(|s| s.shape).collect()
        }

        /// Where `text` is once what is there has come to rest: in the dialog, where that and the page both have it.
        fn find(&mut self, page: &mut EditorPage, text: &str) -> Option<egui::Pos2> {
            (0..5).for_each(|_| drop(self.frame(page, vec![])));
            self.frame(page, vec![]).iter().rev().find_map(|s| match s {
                egui::Shape::Text(w) if w.galley.text() == text => Some(w.pos + w.galley.size() / 2.0),
                _ => None,
            })
        }

        fn click(&mut self, page: &mut EditorPage, text: &str) {
            let pos = self.find(page, text).unwrap_or_else(|| panic!("no {text}"));
            self.click_at(page, pos);
        }

        fn click_at(&mut self, page: &mut EditorPage, pos: egui::Pos2) {
            let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            for events in [vec![egui::Event::PointerMoved(pos)], vec![button(true)], vec![button(false)], vec![]] {
                self.frame(page, events);
            }
        }

        /// Save is clicked: whether that asks to save.
        fn save(&mut self, page: &mut EditorPage) -> bool {
            // (A message or question that is gone still counts in the frame after.)
            (0..2).for_each(|_| drop(self.frame(page, vec![])));
            let before = page.confirm_save;
            self.click(page, t!("common.save"));
            !before && page.confirm_save
        }
    }

    /// Save clicked while a tag's value is typed in takes that in, and the tab is saved then. One only looked into is no change.
    #[test]
    fn a_value_being_typed_is_saved() {
        use mctk_nbt::{Compound, NamedTag, Tag};
        let (dir, _) = small_world("value");
        let file = dir.join("values.dat");
        let root = Compound::from([("A".to_string(), Tag::Int(5)), ("B".to_string(), Tag::Int(7))]);
        std::fs::write(&file, mctk_nbt::to_bytes(&NamedTag { name: String::new(), tag: Tag::Compound(root) }, mctk_nbt::Flavor::Java).unwrap()).unwrap();
        let mut ws = Workspace::for_file(&file, "values");
        ws.open_doc(DocSource::File(file)).unwrap();
        let mut page = EditorPage { workspaces: vec![ws], ..Default::default() };
        let mut w = Window::new(1200.0, 800.0);
        let a = |page: &EditorPage| page.workspaces[0].docs[0].tree.root.tag.get("A").and_then(Tag::as_i64);

        w.click(&mut page, "5");
        w.frame(&mut page, vec![]);
        assert!(w.ctx.wants_keyboard_input() && !page.workspaces[0].dirty(), "only looked into");
        w.frame(&mut page, vec![egui::Event::Text("6".into())]);
        assert!(page.workspaces[0].dirty() && a(&page) == Some(6));
        assert!(w.save(&mut page));
        w.click(&mut page, t!("common.save"));
        assert!(page.notice.take().is_some() && !page.workspaces[0].dirty());
        (0..5).for_each(|_| drop(w.frame(&mut page, vec![])));
        assert!(!page.workspaces[0].dirty() && a(&page) == Some(6));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Ctrl+Z while a name is typed in the window over the tags is for that name: the last change of the file stays. With no file
    /// open it takes back what was done in the list of files.
    #[test]
    fn undoing_while_typing_leaves_the_file_alone() {
        use mctk_nbt::{Compound, NamedTag, Tag};
        let (dir, _) = small_world("undo-typing");
        let file = dir.join("values.dat");
        let root = Compound::from([("Count".to_string(), Tag::Int(5)), ("Other".to_string(), Tag::Double(1.5))]);
        std::fs::write(&file, mctk_nbt::to_bytes(&NamedTag { name: String::new(), tag: Tag::Compound(root) }, mctk_nbt::Flavor::Java).unwrap()).unwrap();
        let mut ws = Workspace::for_file(&file, "values");
        ws.open_doc(DocSource::File(file.clone())).unwrap();
        let mut page = EditorPage { workspaces: vec![ws], ..Default::default() };
        let mut w = Window::new(1200.0, 800.0);
        let undo = || vec![egui::Event::Key { key: egui::Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers { ctrl: true, command: true, ..Default::default() } }];
        let value = |page: &EditorPage, name: &str| page.workspaces[0].docs[0].tree.root.tag.get(name).cloned();

        w.click(&mut page, "5");
        w.frame(&mut page, vec![egui::Event::Text("6".into())]);
        // (Decimals with a comma, as many write them.)
        w.click(&mut page, "1.5");
        for c in ["0", ",", "2", "5"] {
            w.frame(&mut page, vec![egui::Event::Text(c.into())]);
        }
        assert_eq!(value(&page, "Other"), Some(Tag::Double(0.25)));
        let pos = w.find(&mut page, "Count").expect("the tag");
        [true, false, true, false].into_iter().for_each(|pressed| {
            let button = egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            w.frame(&mut page, vec![egui::Event::PointerMoved(pos), button]);
        });
        assert!(w.find(&mut page, t!("nbt_view.rename_tag")).is_some());
        w.frame(&mut page, vec![egui::Event::Text("x".into())]);
        w.frame(&mut page, undo());
        assert_eq!((value(&page, "Count"), value(&page, "Other")), (Some(Tag::Int(6)), Some(Tag::Double(0.25))));
        w.click(&mut page, t!("common.cancel"));
        (0..2).for_each(|_| drop(w.frame(&mut page, vec![])));
        w.frame(&mut page, undo());
        assert_eq!((value(&page, "Count"), value(&page, "Other")), (Some(Tag::Int(6)), Some(Tag::Double(1.5))));

        page.workspaces[0].close_doc(0);
        page.workspaces[0].rename_file(&file, "renamed.dat").unwrap();
        w.frame(&mut page, vec![]);
        w.frame(&mut page, undo());
        assert!(file.is_file() && !dir.join("renamed.dat").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The dialog on how to save a world goes with its question. Left there it would be the next world's, with this one's name.
    #[test]
    fn a_save_dialog_is_not_left_for_the_next_world() {
        use mctk_nbt::{Compound, NamedTag, Tag};
        let dir = std::env::temp_dir().join(format!("mctk-left-dialog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        mctk_leveldb::write_db(dir.join("db"), &[(b"player_1".to_vec(), b"x".to_vec())].into(), mctk_leveldb::WriteOptions::default()).unwrap();
        let (level, name) = (dir.join("level.dat"), Compound::from([("LevelName".to_string(), Tag::String("One".into()))]));
        std::fs::write(&level, mctk_bedrock::LevelDat { storage_version: 10, root: NamedTag { name: String::new(), tag: Tag::Compound(name) } }.encode().unwrap()).unwrap();
        let mut ws = Workspace::open(&dir, UiEdition::Bedrock, &Settings::default(), false, false).unwrap();
        ws.open_doc(DocSource::File(level.clone())).unwrap();
        ws.docs[0].tree.mark_unsaved();
        let mut page = EditorPage { workspaces: vec![ws], ..Default::default() };
        let mut w = Window::new(1200.0, 800.0);
        assert!(w.save(&mut page));
        w.frame(&mut page, vec![]);
        assert!(page.bedrock_save.is_some());
        // Something else writes the world while that is up.
        std::fs::write(&level, b"theirs").unwrap();
        w.click(&mut page, t!("common.save"));
        assert!(page.in_the_way.is_some() && std::fs::read(&level).unwrap() == b"theirs");
        w.click(&mut page, t!("common.cancel"));
        assert!(!page.asking() && page.bedrock_save.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The message after a save names the world once.
    #[test]
    fn a_save_message_names_the_world_once() {
        let into = t!("editor.and_put_the_world_into", saved = "Saved", into = "Box.bin", how = "signed");
        assert_eq!(saved_notice(Ok(into.clone()), "Box.bin").2, into.trim_end_matches(',').to_string() + ".");
        assert_eq!(saved_notice(Ok(into.clone()), "World").2, into + " in World.");
    }

    /// Another name for a tag that is being typed counts as given when that is saved, and when its tab or its world is closed:
    /// those are asked about then.
    #[test]
    fn what_is_being_written_is_not_lost() {
        let (dir, level) = small_world("written");
        let mut ws = Workspace::for_file(&level, "written");
        ws.open_doc(DocSource::File(level)).unwrap();
        let mut page = EditorPage { workspaces: vec![ws], ..Default::default() };
        let mut w = Window::new(1200.0, 800.0);
        let rename = |w: &mut Window, page: &mut EditorPage, from: &str, to: &str| {
            let pos = w.find(page, from).unwrap_or_else(|| panic!("no {from}"));
            let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            w.frame(page, vec![egui::Event::PointerMoved(pos)]);
            [true, false, true, false].into_iter().for_each(|pressed| drop(w.frame(page, vec![button(pressed)])));
            assert!(w.find(page, t!("nbt_view.rename_tag")).is_some());
            w.frame(page, vec![egui::Event::Text(to.into())]);
        };
        let has = |page: &EditorPage, name: &str| page.workspaces[0].docs[0].tree.root.tag.get(name).is_some();

        rename(&mut w, &mut page, "Data", "One");
        assert!(w.save(&mut page) && has(&page, "One") && !has(&page, "Data"));
        w.click(&mut page, t!("common.save"));
        assert!(page.notice.take().is_some() && !page.workspaces[0].dirty());

        rename(&mut w, &mut page, "One", "Two");
        // (The X is left of the name in the tab.)
        let title = tab_title(&page.workspaces[0].docs[0]);
        let x = w.frame(&mut page, vec![]).iter().find_map(|s| match s {
            egui::Shape::Text(t) if t.galley.text() == title => Some(t.pos + vec2(-43.0, t.galley.size().y / 2.0)),
            _ => None,
        });
        w.click_at(&mut page, x.expect("the tab"));
        assert!(page.workspaces[0].pending_close.is_some() && has(&page, "Two"));
        w.click(&mut page, t!("common.cancel"));
        page.workspaces[0].docs[0].tree.mark_saved();

        rename(&mut w, &mut page, "Two", "Three");
        page.take_in_text();
        assert!(page.workspaces[0].dirty() && has(&page, "Three"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A world the game has open is not saved before that was asked: from Save, from closing a tab, and from closing the app.
    #[cfg(windows)]
    #[test]
    fn saving_a_world_the_game_has_open_is_asked_about() {
        let (dir, level) = small_world("in-game");
        let lock = std::fs::File::options().read(true).write(true).create(true).truncate(true).open(dir.join("session.lock")).unwrap();
        std::io::Write::write_all(&mut &lock, "\u{2603}".as_bytes()).unwrap();
        lock.lock().unwrap();
        let mut ws = Workspace::open(&dir, UiEdition::Java, &Settings::default(), false, false).unwrap();
        ws.open_doc(DocSource::File(level)).unwrap();
        ws.docs[0].tree.mark_unsaved();
        let mut page = EditorPage { workspaces: vec![ws], ..Default::default() };
        let mut w = Window::new(1200.0, 800.0);
        let question = t!("editor.open_in_game");

        assert!(w.save(&mut page) && w.find(&mut page, question).is_some());
        w.click(&mut page, t!("common.cancel"));
        assert!(!page.asking() && page.workspaces[0].dirty());
        page.workspaces[0].pending_close = Some(page.workspaces[0].docs[0].uid);
        w.click(&mut page, t!("common.save"));
        assert!(w.find(&mut page, question).is_some());
        w.click(&mut page, t!("common.cancel"));
        assert!(page.workspaces[0].dirty() && page.save_before_quit() && w.find(&mut page, question).is_some());
        w.click(&mut page, t!("editor.save_anyway"));
        assert!(page.quit_answer.take() == Some(true) && !page.workspaces[0].dirty() && page.notice.take().is_some());
        // Closed there, it is saved as usual.
        drop(lock);
        page.workspaces[0].docs[0].tree.mark_unsaved();
        assert!(!page.save_before_quit(), "nothing to ask about");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What something else wrote to a file since it was opened here is not saved over before that was asked: from Save, from
    /// closing its tab, and from closing the app.
    #[test]
    fn saving_over_what_something_else_wrote_is_asked_about() {
        let (dir, level) = small_world("newer");
        let file = DocSource::File(level.clone());
        let mut ws = Workspace::for_file(&level, "newer");
        ws.open_doc(file.clone()).unwrap();
        let mut page = EditorPage { workspaces: vec![ws], ..Default::default() };
        let mut w = Window::new(1200.0, 800.0);
        let theirs = || std::fs::write(&level, b"theirs").unwrap();
        let kept = || std::fs::read(&level).unwrap() == b"theirs";
        let question = t!("editor.save_over");

        page.workspaces[0].docs[0].tree.mark_unsaved();
        theirs();
        assert!(w.save(&mut page) && w.find(&mut page, question).is_some());
        w.click(&mut page, t!("common.cancel"));
        assert!(kept() && !page.asking() && w.find(&mut page, question).is_none());
        assert!(w.save(&mut page));
        w.click(&mut page, t!("editor.save_anyway"));
        assert!(!kept() && !page.asking() && !page.workspaces[0].dirty() && page.notice.take().is_some());
        // Now what is there is known, and the question is the usual one.
        page.workspaces[0].docs[0].tree.mark_unsaved();
        assert!(w.save(&mut page) && w.find(&mut page, question).is_none() && w.find(&mut page, t!("editor.save_changes")).is_some());
        w.click(&mut page, t!("common.cancel"));
        // It writes while the usual question is up.
        assert!(w.save(&mut page));
        theirs();
        w.click(&mut page, t!("common.save"));
        assert!(kept() && w.find(&mut page, question).is_some());
        w.click(&mut page, t!("common.cancel"));
        assert!(kept() && !page.asking());

        // Its tab closed: after the question whether to save.
        let close = |page: &mut EditorPage| page.workspaces[0].pending_close = Some(page.workspaces[0].docs[0].uid);
        theirs();
        close(&mut page);
        w.click(&mut page, t!("common.save"));
        assert!(kept() && w.find(&mut page, question).is_some());
        w.click(&mut page, t!("common.cancel"));
        assert!(kept() && !page.asking() && page.workspaces[0].docs.len() == 1);
        close(&mut page);
        w.click(&mut page, t!("common.save"));
        w.click(&mut page, t!("editor.save_anyway"));
        assert!(!kept() && page.workspaces[0].docs.is_empty() && page.notice.take().is_some());

        // The app closed.
        page.workspaces[0].open_doc(file).unwrap();
        page.workspaces[0].docs[0].tree.mark_unsaved();
        assert!(!page.save_before_quit(), "nothing to ask about");
        theirs();
        assert!(page.save_before_quit() && w.find(&mut page, question).is_some());
        w.click(&mut page, t!("common.cancel"));
        assert!(kept() && page.quit_answer.take() == Some(false));
        assert!(page.save_before_quit());
        w.click(&mut page, t!("editor.save_anyway"));
        assert!(!kept() && page.quit_answer.take() == Some(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A world that is ready while something is asked about the one in front waits until that is answered: the question would
    /// be about the new one.
    #[test]
    fn a_world_that_opens_does_not_take_over_a_question() {
        let (dir, level) = small_world("asked");
        let mut ws = Workspace::for_file(&level, "asked");
        ws.open_doc(DocSource::File(level)).unwrap();
        ws.docs[0].tree.mark_unsaved();
        let mut page = EditorPage { workspaces: vec![ws], ..Default::default() };
        let mut w = Window::new(1200.0, 800.0);
        assert!(w.save(&mut page));
        let (tx, rx) = std::sync::mpsc::channel();
        page.opening = Some(("next".into(), rx));
        tx.send(Workspace::open(&dir, UiEdition::Java, &Settings::default(), false, false)).unwrap();
        page.poll_open(&w.ctx, &w.settings);
        assert!(page.workspaces.len() == 1 && page.current == 0 && page.opening.is_some());
        assert!(w.find(&mut page, t!("editor.save_changes")).is_some(), "the question is still there to be answered");
        w.click(&mut page, t!("common.cancel"));
        // (Nor does closing let go of it: that may be called off.)
        page.save_before_quit();
        assert!(page.opening.is_some());
        page.poll_open(&w.ctx, &w.settings);
        assert!(page.workspaces.len() == 2 && page.current == 1 && page.opening.is_none());
        // One picked while something is asked about opens after that; one that is open does not come in front of it.
        page.workspaces[1].docs.clear();
        (page.current, page.confirm_close) = (0, true);
        page.open_world_in_background(&dir, UiEdition::Java, &w.settings, &w.ctx);
        assert!(page.current == 0 && page.opening.is_none());
        page.open_world_in_background(&dir.join("another"), UiEdition::Java, &w.settings, &w.ctx);
        assert!(page.opening.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The graphics card is lost: every world with changes is saved where it was opened from, but for one that something else wrote
    /// to, when the answer to that is no.
    #[test]
    fn a_lost_graphics_card_takes_nothing_along() {
        use mctk_console::Platform::{Ps3, Xbox360};
        let (dir, _) = small_world("rescued");
        let settings = Settings::default();
        let mut c = mctk_nbt::Compound::new();
        c.insert("Level".into(), mctk_nbt::Tag::Int(1));
        let data = mctk_nbt::to_bytes(&mctk_nbt::NamedTag { name: String::new(), tag: mctk_nbt::Tag::Compound(c) }, mctk_nbt::Flavor::Java).unwrap();
        let console = |platform| {
            let entries = ["level.dat", "notes.dat"].map(|n| mctk_console::ArchiveEntry::new(n, data.clone(), 0)).into();
            let archive = mctk_console::SaveArchive::new(9, entries, false);
            mctk_console::ConsoleSave { platform, archive, source: dir.clone(), gamedata_compressed: false }.encode().unwrap()
        };
        let (java, newer, ps3, xbox) = (dir.join("java"), dir.join("newer"), dir.join("GAMEDATA"), dir.join("World.bin"));
        for world in [&java, &newer] {
            std::fs::create_dir_all(world).unwrap();
            std::fs::write(world.join("notes.dat"), &data).unwrap();
            std::fs::copy(dir.join("level.dat"), world.join("level.dat")).unwrap();
        }
        std::fs::write(&ps3, console(Ps3)).unwrap();
        let details = mctk_console::PackageDetails { name: None, profile: None, device: None, console: None };
        mctk_console::write_package(&xbox, &console(Xbox360), &details, None, None).unwrap();
        let open = || {
            let worlds = [(&java, UiEdition::Java), (&newer, UiEdition::Java), (&ps3, UiEdition::Ps3), (&xbox, UiEdition::Xbox360)];
            let worlds = worlds.map(|(path, edition)| {
                let mut ws = Workspace::open(path, edition, &settings, false, false).unwrap();
                let notes = if path.is_dir() { DocSource::File(path.join("notes.dat")) } else { DocSource::ConsoleEntry("notes.dat".into()) };
                ws.open_doc(notes).unwrap();
                ws
            });
            EditorPage { workspaces: worlds.into(), ..Default::default() }
        };
        let levels = |page: &EditorPage| page.workspaces.iter().map(|w| w.docs[0].tree.root.tag.get("Level").and_then(mctk_nbt::Tag::as_i64).unwrap()).collect::<Vec<_>>();
        let changed = |to: i32| {
            let mut page = open();
            for ws in &mut page.workspaces {
                ws.docs[0].tree.replace_tag(mctk_nbt::Tag::Compound([("Level".to_string(), mctk_nbt::Tag::Int(to))].into()), false);
            }
            page
        };
        let mut asked = 0;
        // (Nothing to save, nothing asked; and not saved when that is the answer.)
        open().rescue(|_, _| panic!("nothing is lost"));
        changed(7).rescue(|_, _| {
            asked += 1;
            Some(false)
        });
        assert_eq!((asked, levels(&open())), (1, vec![1; 4]));
        let mut page = changed(7);
        std::fs::write(newer.join("more.dat"), &data).unwrap();
        let mut said = Vec::new();
        page.rescue(|text, question| {
            said.push(question);
            Some(!text.contains(t!("editor.save_all_the_same")))
        });
        assert_eq!((said, levels(&open())), (vec![true, true], vec![7, 1, 7, 7]));
        assert_eq!(page.workspaces.iter().map(Workspace::dirty).collect::<Vec<_>>(), [false, true, false, false]);
        // (Nothing can be shown.)
        let mut page = changed(8);
        std::fs::write(newer.join("even more.dat"), &data).unwrap();
        page.rescue(|_, _| None);
        assert_eq!(levels(&open()), [8, 1, 8, 8]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Settings and game rules clicked in the side panel is the row picked, and level.dat no longer is: neither highlighted
    /// nor what Delete deletes. Then level.dat clicked is, and shows its tags. So too for a row picked by a drag, and for a
    /// folder of a console save.
    #[test]
    fn the_settings_row_is_picked_like_any_other() {
        let (dir, level) = small_world("settings-row");
        let mut ws = Workspace::for_file(&level, "settings row");
        ws.expanded = ["level".to_string()].into();
        let mut page = EditorPage { workspaces: vec![ws], ..Default::default() };
        let (ctx, mut settings, mut time) = (egui::Context::default(), Settings::default(), 0.0);
        crate::theme::install(&ctx);
        let mut frames = |page: &mut EditorPage, frames: Vec<Vec<egui::Event>>| {
            for events in frames {
                time += 0.1;
                let modifiers = events.iter().find_map(|e| if let egui::Event::PointerButton { modifiers, .. } = e { Some(*modifiers) } else { None }).unwrap_or_default();
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))), time: Some(time), events, modifiers, ..Default::default() };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                        page.left_panel(ui, &mut settings);
                        page.keep_up(ctx, &mut settings);
                    });
                });
            }
        };
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        // (Long enough after the click before it not to be the second of a double click.)
        let click = |p: egui::Pos2| vec![vec![egui::Event::PointerMoved(p)], vec![], vec![], vec![], vec![], vec![button(p, true)], vec![button(p, false)], vec![]];
        frames(&mut page, click(pos2(1000.0, 700.0)));
        let row = page.workspaces[0].file_rows.iter().find(|(p, _)| *p == level).expect("level.dat has a row").1;
        let below = row.center() + vec2(0.0, row.height());
        let picked = |page: &EditorPage| {
            let ws = &page.workspaces[0];
            assert_eq!(ws.selected_file.is_some(), !ws.selected_files.is_empty());
            (ws.selected_file.is_some(), ws.selected_row.is_some())
        };
        frames(&mut page, click(row.center()));
        assert_eq!(picked(&page), (true, false));
        frames(&mut page, click(below));
        assert_eq!(picked(&page), (false, true), "the settings row instead: {}", page.status);
        assert!(page.workspaces[0].docs[0].tree.shows_rules());
        let delete = |pressed| vec![egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed, repeat: false, modifiers: Default::default() }];
        frames(&mut page, vec![delete(true), delete(false), vec![]]);
        assert!(page.workspaces[0].gone.is_empty(), "Delete is not for level.dat");
        frames(&mut page, click(row.center()));
        assert_eq!(picked(&page), (true, false));
        assert!(!page.workspaces[0].docs[0].tree.shows_rules(), "its tags show");
        // A drag over nothing that can be deleted lets go of it as well.
        let to = below + vec2(20.0, 4.0);
        frames(&mut page, vec![vec![egui::Event::PointerMoved(below)], vec![button(below, true)], vec![egui::Event::PointerMoved(to)], vec![], vec![button(to, false)], vec![]]);
        assert_eq!(picked(&page).0, false, "not under the drag");
        // Delete takes all that is highlighted: what a drag picked that is not a file (a Bedrock world's player) as well.
        let player = DocSource::BedrockKey(b"~local_player".to_vec());
        let ws = &mut page.workspaces[0];
        (ws.selected_file, ws.selected_files, ws.selected_entries) = (Some(level.clone()), vec![level.clone()], vec![player.clone()]);
        frames(&mut page, vec![delete(true), delete(false), vec![]]);
        assert_eq!(page.workspaces[0].gone, [DocSource::File(level.clone()), player.clone()]);
        // Gone for good, it is not picked any more, and a save does not stop at it. What cannot be deleted goes on waiting.
        let ws = &mut page.workspaces[0];
        ws.delete_file(&level).unwrap();
        assert!(ws.selected_file.is_none() && ws.selected_files.is_empty());
        assert!(ws.save().is_err(), "there is no Bedrock world here");
        assert_eq!(ws.gone, [player]);
        let _ = std::fs::remove_dir_all(&dir);
        // A folder of a console save.
        let entry = |name: &str| DocSource::ConsoleEntry(name.to_string());
        let files = ["data/a.dat", "b.dat", "c.dat"].map(|n| mctk_console::ArchiveEntry::new(n, Vec::new(), 0));
        let mut ws = Workspace::for_file(Path::new("GAMEDATA"), "console");
        ws.console = Some(mctk_console::ConsoleSave {
            platform: mctk_console::Platform::Ps3,
            archive: mctk_console::SaveArchive::new(9, files.into(), false),
            source: "GAMEDATA".into(),
            gamedata_compressed: false,
        });
        ws.expanded = ["files".to_string(), "console-dir:data/".to_string()].into();
        page.workspaces[0] = ws;
        frames(&mut page, vec![vec![], vec![]]);
        let row = |page: &EditorPage, name: &str| page.workspaces[0].entry_rows.iter().find(|(s, _)| *s == entry(name)).expect("a row").1;
        let (inside, file, last) = (row(&page, "data/a.dat"), row(&page, "b.dat"), row(&page, "c.dat"));
        frames(&mut page, click(file.center()));
        assert_eq!(page.workspaces[0].selected_entries, [entry("b.dat")]);
        frames(&mut page, click(inside.center() - vec2(0.0, inside.height())));
        let ws = &mut page.workspaces[0];
        assert!(ws.selected_row.is_some() && ws.selected_entry.is_none() && ws.selected_entries.is_empty());
        // (It folded in, so the others are a row higher now.) With Shift the rows from one to the other are picked, or just
        // the one clicked when the one before is not listed.
        ws.selected_entry = Some(entry("b.dat"));
        let shifted = |pressed| egui::Event::PointerButton { pos: last.center() - vec2(0.0, last.height()), button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::SHIFT };
        let mut again = click(last.center() - vec2(0.0, last.height()));
        (again[5], again[6]) = (vec![shifted(true)], vec![shifted(false)]);
        frames(&mut page, again.clone());
        assert_eq!(page.workspaces[0].selected_entries, [entry("b.dat"), entry("c.dat")]);
        page.workspaces[0].selected_entry = Some(entry("data/a.dat"));
        frames(&mut page, again);
        assert_eq!(page.workspaces[0].selected_entries, [entry("c.dat")]);
    }

    /// In the smallest window, too low for the list of blocks to be shown in the panel, the button
    /// there opens one tall enough to see many.
    #[test]
    fn the_block_list_shows_many_blocks() {
        let Ok(world) = std::env::var("MCTK_SNAPSHOT_WORLD") else { return };
        let mut ws = Workspace::open(std::path::Path::new(&world), UiEdition::Java, &crate::settings::Settings::default(), false, false).expect("opens");
        ws.show_explorer = true;
        ws.map.dev_preset("x=24;z=8;zoom=16;tilt=1;yaw=0;pitch=0;dolly=1");
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut status = String::new();
        // The smallest window at 150% display scaling (in points).
        let size = vec2(800.0 / 1.5, 490.0 / 1.5);
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)), events, ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| explorer(ui, &mut ws, &mut status));
            });
        };
        // (The block tools are there with 3D, whether the map is read yet or not.)
        for _ in 0..3 {
            frame(vec![]);
        }
        let menu = || ctx.memory(|m| m.area_rect(egui::Id::new("mctk-ctx-menu").with("area")));
        let click = |p: egui::Pos2| {
            let b = |pressed| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            vec![egui::Event::PointerMoved(p), b(true), b(false)]
        };
        let mut found = None;
        // (The button is at the left of what the tool puts in, over the view's own buttons.)
        'probe: for y in (150..240).step_by(6) {
            let p = egui::pos2(size.x - 172.0, y as f32);
            frame(vec![egui::Event::PointerMoved(p)]);
            frame(click(p));
            for _ in 0..3 {
                frame(vec![egui::Event::PointerMoved(p)]);
            }
            if let Some(r) = menu() {
                found = Some((y, r));
                break 'probe;
            }
        }
        let (y, r) = found.expect("the block chooser opens a list");
        eprintln!("block chooser at y={y}: list {r:?}");
        assert!(r.height() > 250.0 && r.bottom() <= size.y + 1.0, "the list is tall enough for many blocks, and on screen ({r:?})");
    }

    /// A Java chunk opens with its entities (kept in `entities/` since 1.17) among its tags, as
    /// `Entities`, in the one tab; on saving they go back to their own file and the chunk's
    /// file holds none.
    #[test]
    fn a_chunk_shows_its_entities_and_saves_them_back_apart() {
        let Ok(world) = std::env::var("MCTK_SNAPSHOT_WORLD") else { return };
        // A copy of the world, to save into.
        let tmp = std::env::temp_dir().join(format!("mctk-chunk-entities-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let copy = |from: &std::path::Path, to: &std::path::Path| {
            std::fs::create_dir_all(to).unwrap();
            for d in ["region", "entities"] {
                std::fs::create_dir_all(to.join(d)).unwrap();
                for f in std::fs::read_dir(from.join(d)).unwrap().flatten() {
                    std::fs::copy(f.path(), to.join(d).join(f.file_name())).unwrap();
                }
            }
            std::fs::copy(from.join("level.dat"), to.join("level.dat")).unwrap();
        };
        copy(std::path::Path::new(&world), &tmp);
        let mut ws = Workspace::open(&tmp, UiEdition::Java, &crate::settings::Settings::default(), false, false).expect("opens");
        let mut status = String::new();
        open_chunks(&mut ws, &[(2, 0)], &mut status);
        assert_eq!(ws.docs.len(), 1, "one tab");
        let count = |ws: &Workspace| ws.docs[0].tree.root.tag.get("Entities").and_then(mctk_nbt::Tag::as_list).map_or(0, |l| l.len());
        let n = count(&ws);
        assert!(n >= 40, "the zoo's mobs among the chunk's tags ({n})");
        // Saved: the chunk's own file has no `Entities`, the entities file has them all.
        ws.docs[0].tree.dirty = true;
        ws.save().expect("saves");
        let r = mctk_anvil::Region::open(tmp.join("region").join("r.0.0.mca")).unwrap();
        assert!(r.read_chunk(2, 0).unwrap().unwrap().tag.get("Entities").is_none(), "not in the chunk's file");
        let e = mctk_anvil::Region::open(tmp.join("entities").join("r.0.0.mca")).unwrap();
        let back = e.read_chunk(2, 0).unwrap().unwrap().tag.get("Entities").and_then(mctk_nbt::Tag::as_list).map_or(0, |l| l.len());
        assert_eq!(back, n, "all in the entities file");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A Bedrock chunk opens editable (its block entities, pending ticks and entities in one
    /// tree), its large chest known as one, and saving puts each part back where it came from.
    #[test]
    fn a_bedrock_chunk_edits_and_saves_back() {
        let Ok(world) = std::env::var("MCTK_SNAPSHOT_WORLD") else { return };
        let tmp = std::env::temp_dir().join(format!("mctk-bedrock-chunk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        mctk_convert::java_to_bedrock(std::path::Path::new(&world), &tmp).expect("to Bedrock");
        let settings = crate::settings::Settings::default();
        let open = |status: &mut String| {
            let mut ws = Workspace::open(&tmp, UiEdition::Bedrock, &settings, false, false).expect("opens");
            open_chunks(&mut ws, &[(1, 0)], status);
            ws
        };
        let mut status = String::new();
        let mut ws = open(&mut status);
        assert_eq!(ws.docs.len(), 1, "{status}");
        assert!(!ws.docs[0].tree.read_only, "editable, so its menus (Edit Inventory) are offered");
        let count = |ws: &Workspace, k: &str| ws.docs[0].tree.root.tag.get(k).and_then(mctk_nbt::Tag::as_list).map_or(0, |l| l.len());
        let (blocks, mobs) = (count(&ws, "BlockEntities"), count(&ws, "Entities"));
        // (Bedrock keeps item frames as block entities; armor stands and the painting are entities.)
        assert!(blocks >= 4 && mobs >= 2, "chests, banner, pot, frames; stands, painting ({blocks}, {mobs})");
        assert_eq!(ws.docs[0].tree.find_large_chests().len(), 2, "the large chest's two halves");
        // One entity taken away, and saved: it stays gone, the rest stay.
        if let Some(mctk_nbt::Tag::List(l)) = ws.docs[0].tree.root.tag.as_compound_mut().and_then(|c| c.get_mut("Entities")) {
            let mut kept: Vec<mctk_nbt::Tag> = l.iter().cloned().collect();
            kept.remove(0);
            *l = mctk_nbt::List::from_tags(mctk_nbt::TagType::Compound, kept).unwrap();
        }
        ws.docs[0].tree.dirty = true;
        ws.save().expect("saves");
        drop(ws);
        let ws = open(&mut status);
        assert_eq!((count(&ws, "BlockEntities"), count(&ws, "Entities")), (blocks, mobs - 1), "saved back");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}