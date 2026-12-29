//! MCToolKit desktop app: a frameless dark window, an app picker, and a sidebar with the NBT
//! Editor (its World Explorer prunes too), the Converter and Settings. Long tasks run on background threads.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// Tuples of a few fields and UI helpers with many parameters read better here than a type alias or a parameter struct for each.
#![allow(clippy::type_complexity, clippy::too_many_arguments)]

#[macro_use]
mod i18n;
mod renderer;
#[cfg(windows)]
mod dx11;
#[cfg(windows)]
mod pace;
/// (Only on Windows does the app see to it that a window's size and its picture keep together.)
#[cfg(not(windows))]
mod pace {
    pub fn uncovered() -> u32 {
        0
    }
    pub fn coming() -> Option<[u32; 2]> {
        None
    }
    pub fn dark() -> bool {
        false
    }
    pub fn loses(_: bool) {}
}
#[cfg(windows)]
mod vulkan;
mod presence;
mod rich_text;
mod text_edit;
mod console_open;
mod array_view;
mod atlas;
mod box_jobs;
mod tile_cache;
mod cleanup;
mod heads;
mod splash;
mod hex_editor;
mod info;
mod chunk_preview;
mod cloud;
mod cursor;
mod converter;
mod db_browser;
mod ctx_menu;
mod edit;
mod effects;
mod explorer_ui;
mod enchant;
mod assets;
mod bedrock_save;
mod entities;
mod mobs;
mod gpu_world;
mod grf_boxes;
mod grf_icons;
mod grf_view;
mod models;
mod naming;
mod mob_edit;
mod item_edit;
mod trades;
mod inventory;
mod item_picker;
#[cfg(debug_assertions)]
mod dev_shot;
mod editor;
mod icons;
mod jobs;
mod keys;
mod map_view;
mod mapping_update;
mod mcp;
mod motion;
mod nbt_view;
mod number;
mod outline;
mod pruner;
mod ps3_save;
mod resource_pack;
mod rules_view;
mod season;
mod settings;
#[cfg(test)]
mod snapshot;
mod street_view;
mod theme;
mod toasts;
mod tool_panel;
mod tool_picker;
mod update;
mod update_ui;
mod widgets;
mod workspace;
mod world;
mod xbox_save;
mod world_picker;
mod wiiu_ftp;
mod wiiu_save;

use eframe::egui::{
    self, Align2, Color32, CursorIcon, Rect, ResizeDirection, Sense, Stroke, Vec2, ViewportCommand,
    pos2, vec2,
};

use icons::Icon;
use settings::Settings;
use world_picker::{Picked, UiEdition, WorldPicker};

const TITLE_BAR: f32 = 38.0;
const SIDEBAR: f32 = 70.0;
/// Sidebar, the editor/pruner left panel and a map wide enough for the Locate bar, the
/// dimension buttons and Slicer on one row.
/// The smallest window.
const MIN_WIDTH: f32 = 800.0;
const MIN_HEIGHT: f32 = 490.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Editor,
    Converter,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Editor,
    Converter,
}

/// How far closing the app has come (see [`App::go_on_leaving`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Leaving {
    /// It is not being closed.
    #[default]
    No,
    /// Whether to stop what the Converter does, or to lose what it made, is asked.
    Converter,
    /// Whether to save the worlds with changes is asked.
    Worlds,
    /// The worlds that ask how to save them are going through their save dialogs.
    Saving,
    /// It closes, and nothing is asked any more.
    Ending,
}

struct App {
    page: Option<Page>,
    settings: Settings,
    editor: editor::EditorPage,
    converter: converter::ConverterPage,
    picker: Option<(WorldPicker, Purpose)>,
    /// The list of keyboard shortcuts is showing.
    keys_sheet: bool,
    log: Vec<String>,
    /// The messages in the corner for the pages other than the NBT editor (which has its own).
    toasts: toasts::Toasts,
    last_statuses: [String; 4],
    zoom: f32,
    updates: update_ui::Updates,
    /// How much work the frames are (see `season`).
    work: season::Work,
    /// The screen shown while the app starts (see `splash`).
    splash: Option<splash::Splash>,
    leaving: Leaving,
    /// The window was to be closed while something was typed in a box: that has been left, and closing goes on with this frame.
    box_left: bool,
    /// The scaling of the screen the window's smallest size was last set for.
    scale: f32,
    /// Opening: the window's size as last seen and how many frames it has kept it (the window may
    /// be resized as it comes up, say to open maximized), and the frames so far. Until it has
    /// held still only the plain background is drawn, so that resize is not seen as a flash.
    opening: Option<(Vec2, u32, u32)>,
    /// The AI server's way into this window (see `mcp::live`).
    ai: mcp::live::Live,
    /// What Discord shows (see `presence`).
    presence: presence::Presence,
    presence_key: Option<(bool, Option<u8>, Option<(usize, bool, u8)>)>,
    presence_lang: String,
    /// Developer builds: a picture of the window asked for (`MCTK_DEV_SHOT`).
    #[cfg(debug_assertions)]
    shot: Option<dev_shot::Shot>,
}

impl App {
    /// What Discord is told: the kind of work and the edition, nothing about a world itself.
    fn update_presence(&mut self) {
        // (Every frame: only a change of what is shown builds any text.)
        let key = (self.settings.discord_presence, self.page.map(|p| p as u8), self.editor.workspaces.get(self.editor.current).map(|ws| (self.editor.current, ws.show_explorer, ws.edition as u8)));
        if self.presence_key.as_ref() == Some(&key) && self.presence_lang == self.settings.language {
            return;
        }
        self.presence_key = Some(key);
        self.presence_lang.clone_from(&self.settings.language);
        let activity = self.settings.discord_presence.then(|| {
            let (details, state) = match self.page {
                Some(Page::Converter) => (t!("presence.converting"), String::new()),
                Some(Page::Settings) => (t!("presence.settings"), String::new()),
                _ => match self.editor.workspaces.get(self.editor.current) {
                    Some(ws) => {
                        let edition = match ws.edition {
                            world_picker::UiEdition::Java => "Java Edition",
                            world_picker::UiEdition::Bedrock => "Bedrock Edition",
                            world_picker::UiEdition::Xbox360 => "Xbox 360",
                            world_picker::UiEdition::Ps3 => "PlayStation 3",
                            world_picker::UiEdition::WiiU => "Wii U",
                        };
                        (if ws.show_explorer { t!("presence.exploring") } else { t!("presence.editing") }, edition.to_string())
                    }
                    None => (t!("presence.browsing"), String::new()),
                },
            };
            presence::Activity { details: details.to_string(), state }
        });
        self.presence.show(activity);
    }

    fn new(cc: &eframe::CreationContext) -> Self {
        theme::install(&cc.egui_ctx);
        icons::install_textures(&cc.egui_ctx);
        gpu_world::install(cc);
        // (The window drawn with Direct3D 11 does so itself: `cc` has none then.)
        #[cfg(windows)]
        {
            let (free, ahead) = gpu_world::frames(cc);
            pace::start(cc, free, ahead);
        }
        let settings = Settings::load();
        // A replaced program from an update is removed now it is not running; and what earlier
        // runs left behind (see `cleanup`).
        update::clean_up();
        {
            let working = settings.working_dir();
            std::thread::spawn(move || {
                let n = cleanup::working_folder(&working, cleanup::KEEP) + cleanup::temp_folders();
                if n > 0 {
                    eprintln!("cleanup: removed {n} old temporary folders");
                }
            });
        }
        // MCToolKit's own resource pack keeps the latest release's assets, fetched as they are
        // wanted (and again only when a newer release comes out). The splash screen checks it and
        // the release; the development switches (MCTK_DEV_*) skip the screen.
        let pack = resource_pack::default_dir(&settings.working_dir());
        assets::set_root(pack.clone());
        assets::this_thread_draws();
        let developing = std::env::vars().any(|(k, _)| k.starts_with("MCTK_DEV_"));
        let splash = (!developing).then(|| splash::Splash::new(&cc.egui_ctx, &settings, pack.clone()));
        // Downloaded mappings, before anything reads a table (the splash screen may fetch newer ones).
        if developing {
            use_mappings(&settings);
            // (Checked before a world is opened, as the splash screen does: how long things take is then as it is for
            // everyone.)
            resource_pack::prepare(&pack);
            get_ready();
        }
        let page = match settings.default_app {
            1 => Some(Page::Editor),
            2 => Some(Page::Converter),
            _ => None,
        };
        let mut updates = update_ui::Updates::default();
        if settings.check_updates && developing {
            updates.check(&cc.egui_ctx);
        }
        let mut app = App {
            page,
            updates,
            work: Default::default(),
            splash,
            converter: converter::ConverterPage::new(&settings),
            settings,
            editor: Default::default(),
            picker: None,
            keys_sheet: false,
            log: vec![t!("main.mctoolkit_started", value = env!("CARGO_PKG_VERSION"))],
            last_statuses: Default::default(),
            toasts: Default::default(),
            zoom: 0.0,
            opening: Some((Vec2::ZERO, 0, 0)),
            leaving: Leaving::No,
            box_left: false,
            scale: 0.0,
            ai: mcp::live::Live::new(settings::app_dir()),
            presence: presence::Presence::start(),
            presence_key: None,
            presence_lang: String::new(),
            #[cfg(debug_assertions)]
            shot: dev_shot::Shot::from_env(),
        };
        // It closed by crashing last time: say so, and where the details are.
        if std::env::args().any(|a| a == "--updated") {
            let text = t!("main.mctoolkit_was_updated_to_version", value = env!("CARGO_PKG_VERSION"));
            app.log.push(text.clone());
            app.toasts.push(&cc.egui_ctx, text);
        }
        let (log, pending) = crash_files();
        if pending.exists() {
            let _ = std::fs::remove_file(&pending);
            let text = t!("main.mctoolkit_closed_unexpectedly_last_time", log = log.display());
            app.log.push(text.clone());
            app.toasts.push(&cc.egui_ctx, text);
        }
        // For development and automated checks: MCTK_DEV_OPEN opens a Java world straight in the
        // World Explorer, and MCTK_DEV_MAP places its map (see `MapView::dev_preset`).
        if let Ok(path) = std::env::var("MCTK_DEV_OPEN") {
            app.page = Some(Page::Editor);
            // MCTK_DEV_EDITION=xbox|ps3|wiiu|bedrock: the world is of that edition (Java when not set).
            let edition = match std::env::var("MCTK_DEV_EDITION").as_deref() {
                Ok("xbox") => world_picker::UiEdition::Xbox360,
                Ok("ps3") => world_picker::UiEdition::Ps3,
                Ok("wiiu") => world_picker::UiEdition::WiiU,
                Ok("bedrock") => world_picker::UiEdition::Bedrock,
                _ => world_picker::UiEdition::Java,
            };
            app.editor.open_world(std::path::Path::new(&path), edition, &app.settings);
            app.editor.dev_show_explorer(std::env::var("MCTK_DEV_MAP").ok().as_deref());
            // MCTK_DEV_QUIT: the "Save changes before closing?" question up (as on closing).
            if std::env::var("MCTK_DEV_QUIT").is_ok() && !app.unsaved_worlds().is_empty() {
                app.leaving = Leaving::Worlds;
            }
        }
        // MCTK_DEV_THEME=dark|light: that theme (for this run; not saved unless settings change).
        match std::env::var("MCTK_DEV_THEME").as_deref() {
            Ok("dark") => app.settings.theme = 1,
            Ok("light") => app.settings.theme = 2,
            _ => {}
        }
        // MCTK_DEV_CONVERT=<java world>;<older java version>: the converter at its REPLACE step.
        if let Ok(spec) = std::env::var("MCTK_DEV_CONVERT") {
            let parts: Vec<&str> = spec.split(';').collect();
            if let [path, version, rest @ ..] = parts.as_slice() {
                let step = rest.first().and_then(|s| s.parse().ok()).unwrap_or(3);
                app.converter.dev_replace(std::path::PathBuf::from(path), version, step);
                app.page = Some(Page::Converter);
            }
        }
        // Developer builds, for screenshots. MCTK_DEV_SAVE=<java world>;xbox|ps3|wiiu|bedrock: the
        // converter's save dialog for that edition. MCTK_DEV_GRF=<console save>;xbox|ps3: that
        // world's game rules in the GRF editor.
        #[cfg(debug_assertions)]
        {
            let spec = |name: &str| {
                let value = std::env::var(name).ok()?;
                let (path, edition) = value.split_once(';')?;
                let edition = match edition {
                    "xbox" => world_picker::UiEdition::Xbox360,
                    "ps3" => world_picker::UiEdition::Ps3,
                    "wiiu" => world_picker::UiEdition::WiiU,
                    _ => world_picker::UiEdition::Bedrock,
                };
                Some((std::path::PathBuf::from(path), edition))
            };
            // MCTK_DEV_PICKER=wiiu|ps3|xbox: that edition's Open a World window, in the Editor.
            if let Ok(which) = std::env::var("MCTK_DEV_PICKER") {
                let edition = match which.as_str() {
                    "xbox" => world_picker::UiEdition::Xbox360,
                    "ps3" => world_picker::UiEdition::Ps3,
                    "wiiu" => world_picker::UiEdition::WiiU,
                    "bedrock" => world_picker::UiEdition::Bedrock,
                    _ => world_picker::UiEdition::Java,
                };
                app.page = Some(Page::Editor);
                app.open_picker(&cc.egui_ctx, edition, Purpose::Editor);
            }
            if let Some((path, edition)) = spec("MCTK_DEV_SAVE") {
                app.converter.dev_save(path, edition, &app.settings);
                app.page = Some(Page::Converter);
            }
            if let Some((path, edition)) = spec("MCTK_DEV_GRF") {
                app.page = Some(Page::Editor);
                app.editor.open_world(&path, edition, &app.settings);
                app.editor.dev_show_grf();
            }
        }
        // MCTK_DEV_PAGE=home|settings|converter|editor: the page shown at start.
        if let Ok(p) = std::env::var("MCTK_DEV_PAGE") {
            app.page = match p.as_str() {
                "settings" => Some(Page::Settings),
                "converter" => Some(Page::Converter),
                "editor" => Some(Page::Editor),
                _ => None,
            };
        }
        app
    }

    /// The name of `path` and the tool that has it open, when a tool other than `purpose`'s does.
    fn open_elsewhere(&self, path: &std::path::Path, purpose: Purpose) -> Option<(String, &'static str)> {
        let converter = self.converter.input.iter().map(|(p, edition)| {
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
            (edition.subject(&name), p.clone())
        });
        let tools: [(Purpose, &'static str, Vec<(String, std::path::PathBuf)>); 2] = [
            (Purpose::Editor, t!("main.nbt_editor"), self.editor.open_worlds()),
            (Purpose::Converter, t!("main.converter"), converter.collect()),
        ];
        tools
            .into_iter()
            .filter(|(p, _, _)| *p != purpose)
            .find_map(|(_, tool, worlds)| {
                worlds
                    .into_iter()
                    .find(|(_, open)| editor::same_path(open, path))
                    .map(|(name, _)| (name, tool))
            })
    }

    /// Does what an AI connected over MCP has asked of this window, and says what it changed.
    fn serve_ai(&mut self, ctx: &egui::Context) {
        if let Some(e) = self.ai.keep(ctx, self.settings.mcp_live, &self.editor) {
            let text = t!("main.ai_link_could_not_start", e = e);
            self.log.push(text.clone());
            self.toasts.push(ctx, text);
        }
        // (Not before the start-up screen is done with the block tables, nor once the window closes: what is changed then is lost.)
        if self.splash.is_some() || self.leaving == Leaving::Ending {
            return;
        }
        let (converter, leaving) = (&self.converter, self.leaving != Leaving::No);
        let shown = self.ai.run(&mut self.editor, &mut self.settings, |editor, settings, path, edition| {
            if converter.input.iter().any(|(p, _)| editor::same_path(p, &path)) {
                return Err("the app's Converter page has this world; close it there first".into());
            }
            if leaving {
                return Err("the app is being closed; try again if the user keeps it open".into());
            }
            editor.open_world(&path, mcp::edition_named(edition)?, settings);
            Ok(())
        });
        for what in shown {
            let text = match what {
                mcp::live::Shown::Opened => {
                    self.page = Some(Page::Editor);
                    self.picker = None;
                    continue;
                }
                mcp::live::Shown::Changed(tool, world) => t!("main.ai_changed", tool = tool, world = world),
                mcp::live::Shown::Saved(world) => t!("main.ai_saved", world = world),
                mcp::live::Shown::Settings => {
                    i18n::set_language(&self.settings.language);
                    continue;
                }
            };
            self.log.push(text.clone());
            self.toasts.push(ctx, text);
        }
    }

    fn open_picker(&mut self, ctx: &egui::Context, edition: UiEdition, purpose: Purpose) {
        let mut p = WorldPicker::new(edition);
        p.refresh(ctx, &self.settings);
        self.picker = Some((p, purpose));
    }

    fn title_bar(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let rect = Rect::from_min_size(ui.max_rect().min, vec2(ui.max_rect().width(), TITLE_BAR));
        let drag = ui.interact(rect, egui::Id::new("title-bar"), Sense::click_and_drag());
        let p = ui.painter();
        p.rect_filled(rect, 0.0, theme::bg());
        season::behind(p, rect, Rect::NOTHING, 0.8);
        // Inside the bar's last pixel row, so the page drawn after it does not cover half of it.
        p.line_segment(
            [rect.left_bottom() - vec2(0.0, 0.5), rect.right_bottom() - vec2(0.0, 0.5)],
            Stroke::new(1.0_f32, theme::separator()),
        );
        let logo = Rect::from_center_size(rect.left_center() + vec2(22.0, 0.0), Vec2::splat(20.0));
        icons::paint(p, logo, Icon::Logo, Color32::WHITE);
        season::on_logo(p, logo);
        let name = p.text(
            rect.left_center() + vec2(42.0, 0.0),
            Align2::LEFT_CENTER,
            "MCToolKit",
            theme::regular(17.0),
            theme::strong(),
        );
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let mut x = rect.right();
        for (icon, id) in [
            (Icon::Close, "close"),
            (
                if maximized {
                    Icon::Restore
                } else {
                    Icon::Maximize
                },
                "max",
            ),
            (Icon::Minimize, "min"),
        ] {
            let r = Rect::from_min_size(pos2(x - 46.0, rect.top()), vec2(46.0, TITLE_BAR - 1.0));
            x -= 46.0;
            let resp = ui.interact(r, egui::Id::new(("win", id)), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(
                    r,
                    0.0,
                    if id == "close" {
                        Color32::from_rgb(0xC4, 0x2B, 0x1C)
                    } else {
                        theme::button_hover()
                    },
                );
            }
            icons::paint(
                ui.painter(),
                Rect::from_center_size(r.center(), Vec2::splat(18.0)),
                icon,
                theme::strong(),
            );
            if resp.clicked() {
                match id {
                    "close" => ctx.send_viewport_cmd(ViewportCommand::Close),
                    "max" => ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized)),
                    _ => ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                }
            }
        }
        // While there is a newer release, a banner left of the window's buttons opens the dialog. (Blue on every page: it is
        // the app's, not the page's.)
        if let Some(u) = self.updates.available() {
            let text = t!("update.banner", version = u.version);
            let galley = ui.painter().layout_no_wrap(text, theme::regular(13.0), Color32::WHITE);
            let size = vec2(galley.size().x + 24.0, 24.0);
            let r = Rect::from_min_size(pos2(x - 8.0 - size.x, rect.center().y - size.y / 2.0), size);
            let resp = ui.interact(r, egui::Id::new("update-banner"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            let fill = if resp.hovered() { theme::BLUE_HOVER } else { theme::BLUE };
            ui.painter().rect_filled(r, theme::radius(12), fill);
            ui.painter().galley(r.center() - galley.size() / 2.0, galley, Color32::WHITE);
            if resp.clicked() {
                self.updates.ask();
            }
            x = r.left();
        }
        season::lights(ui.painter(), egui::Rangef::new(name.right() + 14.0, x - 14.0), rect.top());
        if drag.double_clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        } else if drag.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
    }

    /// Resize handles along the edges of the frameless window.
    fn resize_edges(ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
            return;
        }
        let r = ctx.screen_rect();
        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
            return;
        };
        let m = 5.0;
        let (l, rt, t, b) = (
            pos.x - r.left() < m,
            r.right() - pos.x < m,
            pos.y - r.top() < m,
            r.bottom() - pos.y < m,
        );
        let dir = match (l, rt, t, b) {
            (true, _, true, _) => Some((ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest)),
            (_, true, true, _) => Some((ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast)),
            (true, _, _, true) => Some((ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest)),
            (_, true, _, true) => Some((ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast)),
            (true, ..) => Some((ResizeDirection::West, CursorIcon::ResizeWest)),
            (_, true, ..) => Some((ResizeDirection::East, CursorIcon::ResizeEast)),
            (_, _, true, _) => Some((ResizeDirection::North, CursorIcon::ResizeNorth)),
            (.., true) => Some((ResizeDirection::South, CursorIcon::ResizeSouth)),
            _ => None,
        };
        if let Some((d, cursor)) = dir {
            ctx.set_cursor_icon(cursor);
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(ViewportCommand::BeginResize(d));
                // (Windows has the mouse from here on. The release it hands back after that is no click on what lies at the edge.)
                ctx.input_mut(|i| i.pointer = Default::default());
            }
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let full = ui.max_rect();
        let rect = Rect::from_min_size(full.min, vec2(SIDEBAR, full.height()));
        ui.painter().rect_filled(rect, 0.0, theme::bg());
        // (Its texts are at both ends: the pages, and Settings with the version's number under it.)
        let version = pos2(rect.center().x, rect.bottom() - 14.0);
        let (upper, lower) = rect.split_top_bottom_at_fraction(0.5);
        season::behind(ui.painter(), upper, upper.with_max_y(rect.top() + 128.0), 1.0);
        season::behind(ui.painter(), lower, lower.with_min_y(rect.bottom() - 94.0).with_max_y(version.y + 5.0), 1.0);
        ui.painter().line_segment(
            [rect.right_top() - vec2(0.5, 0.0), rect.right_bottom() - vec2(0.5, 0.0)],
            Stroke::new(1.0_f32, theme::separator()),
        );
        let item = |ui: &mut egui::Ui,
                    top: f32,
                    icon: Icon,
                    label: &str,
                    page: Page,
                    accent: Color32,
                    current: Option<Page>|
         -> bool {
            let r = Rect::from_min_size(pos2(rect.left(), top), vec2(SIDEBAR, 64.0));
            let resp = ui.interact(r, egui::Id::new(("side", label)), Sense::click());
            let selected = current == Some(page);
            let hover = motion::hover(ui.ctx(), &resp);
            let lit = motion::glide(ui.ctx(), resp.id.with("selected"), if selected { 1.0 } else { 0.0 });
            let p = ui.painter();
            if !selected {
                p.rect_filled(r, 0.0, theme::card().gamma_multiply(hover));
            }
            if lit > 0.0 {
                p.rect_filled(r, 0.0, theme::deep().gamma_multiply(lit));
                // (The mark at the edge grows out from the middle.)
                p.rect_filled(
                    Rect::from_center_size(pos2(r.left() + 1.25, r.center().y), vec2(2.5, r.height() * lit)),
                    0.0,
                    accent,
                );
            }
            let ic = if selected { accent } else { theme::text_muted() };
            icons::paint(
                p,
                Rect::from_center_size(r.center() - vec2(0.0, 9.0), Vec2::splat(30.0)),
                icon,
                ic,
            );
            let tc = if selected {
                theme::strong()
            } else {
                theme::text_muted()
            };
            let mut font = if selected {
                theme::bold(10.5)
            } else {
                theme::regular(10.5)
            };
            // (A longer name, in some languages, is drawn smaller to stay in the bar.)
            let wide = p.layout_no_wrap(label.to_string(), font.clone(), tc).size().x;
            font.size *= ((SIDEBAR - 4.0) / wide).min(1.0);
            p.text(
                r.center() + vec2(0.0, 18.0),
                Align2::CENTER_CENTER,
                label,
                font,
                tc,
            );
            resp.clicked()
        };
        let current = self.page;
        let top = rect.top();
        for (i, (icon, label, page, accent, _)) in [
            (
                Icon::AppEditor,
                t!("common.nbt_editor"),
                Page::Editor,
                theme::EDITOR_ACCENT,
                t!("main.view_and_edit_the_raw_saved_data_of_a"),
            ),
            (
                Icon::AppConverter,
                t!("common.converter"),
                Page::Converter,
                theme::CONVERTER_ACCENT,
                t!("main.convert_a_minecraft_world_to_a_different"),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            if item(
                ui,
                top + i as f32 * 64.0,
                icon,
                label,
                page,
                accent,
                current,
            ) {
                self.page = Some(page);
            }
        }
        let bottom = rect.bottom() - 30.0;
        if item(
            ui,
            bottom - 64.0,
            Icon::Gear,
            t!("main.settings"),
            Page::Settings,
            theme::strong(),
            current,
        ) {
            self.page = Some(Page::Settings);
        }
        ui.painter().text(
            version,
            Align2::CENTER_CENTER,
            env!("CARGO_PKG_VERSION"),
            theme::regular(11.5),
            theme::text_muted(),
        );
    }

    fn home(&mut self, ui: &mut egui::Ui) {
        let c = ui.max_rect().center();
        ui.painter().text(
            c - vec2(0.0, 128.0),
            Align2::CENTER_CENTER,
            t!("main.select_an_app"),
            theme::regular(20.0),
            theme::strong(),
        );
        // The hovered app's description under the cards.
        let mut description = "";
        for (i, (icon, label, page, accent, about)) in [
            (
                Icon::AppEditor,
                t!("common.nbt_editor"),
                Page::Editor,
                theme::EDITOR_ACCENT,
                t!("main.view_and_edit_the_raw_saved_data_of_a"),
            ),
            (
                Icon::AppConverter,
                t!("common.converter"),
                Page::Converter,
                theme::CONVERTER_ACCENT,
                t!("main.convert_a_minecraft_world_to_a_different"),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            // (Two cards, side by side about the middle.)
            let r = Rect::from_center_size(
                c + vec2((i as f32 - 0.5) * 212.0, 10.0),
                vec2(192.0, 192.0),
            );
            let resp = ui
                .interact(r, egui::Id::new(("home", label)), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let hover = motion::hover(ui.ctx(), &resp);
            let face = motion::pressed(ui.ctx(), &resp, r);
            let p = ui.painter();
            p.rect_filled(face, theme::radius(6), motion::mix(theme::card(), theme::button_hover(), hover));
            p.rect_stroke(
                face,
                theme::radius(6),
                Stroke::new(1.0_f32, motion::mix(theme::border(), theme::chip(), hover)),
                egui::StrokeKind::Inside,
            );
            season::on_card(p, face, i as u32);
            // (The picture lifts a little under the pointer; not with Reduce Motion.)
            let lift = if motion::reduced() { 0.0 } else { 3.0 * hover };
            icons::paint(
                p,
                Rect::from_center_size(r.center() - vec2(0.0, 18.0 + lift), Vec2::splat(80.0)),
                icon,
                accent,
            );
            p.text(
                r.center() + vec2(0.0, 54.0),
                Align2::CENTER_CENTER,
                label,
                theme::regular(15.0),
                theme::text(),
            );
            if resp.hovered() {
                description = about;
            }
            if resp.clicked() {
                self.page = Some(page);
            }
        }
        ui.painter().text(
            c + vec2(0.0, 140.0),
            Align2::CENTER_CENTER,
            description,
            theme::regular(15.0),
            theme::text_muted(),
        );
    }

    /// The graphics card was lost, and the app is about to start again: says what that stops, and asks about what is not saved.
    fn rescue(&mut self) {
        // (Closed just then, it was asked already.)
        if CLOSES.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        if let Some(what) = self.converter.cut_off() {
            say_outside(format!("{}\n\n{what}", t!("editor.graphics_card_reset")), false);
        }
        self.editor.rescue(say_outside);
    }

    /// Whether something would be lost if the app ended now.
    fn loses(&self) -> bool {
        self.converter.busy().is_some() || self.editor.workspaces.iter().any(|w| w.dirty() || w.is_written_in())
    }

    /// The names of the open worlds with changes not saved.
    fn unsaved_worlds(&self) -> Vec<String> {
        self.editor.workspaces.iter().filter(|w| w.dirty()).map(|w| w.name.clone()).collect()
    }

    /// While the app is being closed: asks about what would be lost by it, one thing after the other, and closes it once there is
    /// nothing (more) to ask.
    fn go_on_leaving(&mut self, ctx: &egui::Context) {
        if self.leaving == Leaving::Converter {
            match self.converter.busy() {
                Some(busy) => self.ask_to_stop(ctx, busy),
                None => self.leaving = Leaving::Worlds,
            }
        }
        if self.leaving == Leaving::Worlds {
            if self.unsaved_worlds().is_empty() {
                self.leave(ctx);
            } else {
                self.ask_to_save(ctx);
            }
        }
        // (A world was saved through its dialog; or that was cancelled, or failed.)
        match self.editor.quit_answer.take() {
            Some(true) => self.leave_after_saving(),
            Some(false) => self.stay(),
            None => {}
        }
    }

    /// What the Converter is doing is stopped when the app is closed, and a converted world not saved yet is gone.
    fn ask_to_stop(&mut self, ctx: &egui::Context, busy: converter::Busy) {
        // (A question of its own for each: when a conversion ends while it is asked about, the click for that is none for the
        // world it made.)
        let (id, title, text) = match busy {
            converter::Busy::Converting => ("leave-converting", t!("converter.leave_converting"), t!("converter.leave_converting_text")),
            converter::Busy::NotSaved => ("leave-not-saved", t!("converter.leave_not_saved"), t!("converter.leave_not_saved_text")),
            converter::Busy::Sending => ("leave-sending", t!("converter.leave_sending"), t!("converter.leave_sending_text")),
        };
        let buttons = [(Some(Icon::Close), t!("editor.close_anyway")), (None, t!("common.cancel"))];
        match editor::dialog(ctx, id, title, &[(text.into(), false)], &buttons, false) {
            // (It goes on until the app really closes: that can still be called off.)
            Some(Some(0)) => self.leaving = Leaving::Worlds,
            Some(_) => self.stay(),
            None => {}
        }
    }

    /// "Save changes before closing?": Save writes every world with changes and closes (unless
    /// one fails, which is said and the app stays open); Don't Save closes; Cancel stays.
    fn ask_to_save(&mut self, ctx: &egui::Context) {
        let names = self.unsaved_worlds();
        let which = match names.as_slice() {
            [] => String::new(),
            [one] => one.clone(),
            many => t!("main.worlds", many = many.len(), value = many.join(", ")),
        };
        let answer = editor::dialog(
            ctx,
            "confirm-quit",
            t!("main.save_changes_before_closing"),
            &[(t!("main.has_changes_that_are_not_saved", which = which), false), (t!("main.closing_without_saving_loses_them").into(), true)],
            &[(Some(Icon::Save), t!("common.save")), (None, t!("common.dont_save")), (None, t!("common.cancel"))],
            true,
        );
        match answer {
            Some(Some(0)) => {
                let mut failed = None;
                // (Worlds saved through a dialog, or that something else wrote to, are asked about one by one, after the others.)
                for ws in self.editor.workspaces.iter_mut().filter(|w| w.dirty() && !w.asks_before_saving()) {
                    if let Err(e) = ws.save() {
                        failed = Some(t!("common.could_not_save", name = ws.name, e = e));
                        break;
                    }
                }
                match failed {
                    Some(e) => {
                        self.stay();
                        self.log.push(e.clone());
                        self.toasts.push(ctx, e);
                    }
                    None => self.leave_after_saving(),
                }
            }
            Some(Some(1)) => self.leave(ctx),
            Some(_) => self.stay(),
            None => {}
        }
    }

    /// Closes the app, once every world that asks how to save it has been through its save dialog.
    fn leave_after_saving(&mut self) {
        if self.editor.save_before_quit() {
            (self.leaving, self.page) = (Leaving::Saving, Some(Page::Editor));
        } else {
            // (One of them may have changed again while another was in its dialog: the AI works on.)
            self.leaving = Leaving::Worlds;
        }
    }

    fn leave(&mut self, ctx: &egui::Context) {
        self.end();
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    /// The window closes now: there is nothing (more) to ask.
    fn end(&mut self) {
        self.leaving = Leaving::Ending;
        // (Not for good when a new build of it is to start.)
        CLOSES.store(!self.updates.restart, std::sync::atomic::Ordering::Relaxed);
    }

    /// The app is not closed after all (nor to start again as a new build).
    fn stay(&mut self) {
        (self.leaving, self.updates.restart) = (Leaving::No, false);
    }

    /// Collects page status messages into the debug log.
    fn collect_log(&mut self, ctx: &egui::Context) {
        // The editor shows and takes its own messages; the other pages' go to the corner here.
        let s = &self.editor.status;
        if !s.is_empty() && *s != self.last_statuses[0] {
            self.log.push(s.clone());
            self.last_statuses[0] = s.clone();
        }
        let status = &mut self.converter.status;
        if !status.is_empty() {
            let text = std::mem::take(status);
            self.log.push(text.clone());
            self.toasts.push(ctx, text);
        }
        if self.log.len() > 500 {
            self.log.drain(..100);
        }
    }
}

impl eframe::App for App {
    /// Before each frame. While the window is made smaller, one is drawn for the size it is about to take (see `pace`).
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        // (Minimized, it has Windows' own size for that, 160 x 28. What is drawn then, for a box that is left, keeps the size it had.)
        if input.viewport().minimized == Some(true) {
            input.screen_rect = Some(ctx.screen_rect());
        }
        if let Some([w, h]) = pace::coming() {
            // (The screen's scaling as it is now: `ctx` still has the last frame's, which the window may have been dragged from.)
            let scale = ctx.zoom_factor() * input.viewport().native_pixels_per_point.unwrap_or(1.0);
            input.screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(w as f32, h as f32) / scale));
        }
        // Developer builds: the clicks made for a picture (see `dev_shot`).
        #[cfg(debug_assertions)]
        if let Some(shot) = &mut self.shot {
            shot.click(input);
            if let Some(view) = shot.view.take() {
                self.editor.dev_view(&view);
            }
        }
    }

    /// What is behind everything: the app's own background, so a part of the window that nothing is drawn on yet looks like
    /// the rest of it.
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        theme::bg().to_normalized_gamma_f32()
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        // (By now a frame has been drawn and shown: egui goes over one twice at most.)
        if ctx.cumulative_pass_nr() >= 2 {
            STARTED.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        // The graphics card was lost: from here on nothing would be drawn. The window ends as it does where wgpu is first to find out,
        // and the app starts again (see `window`, and `Drop` for what is not saved).
        #[cfg(debug_assertions)]
        gpu_world::dev_lose(ctx, frame);
        if gpu_world::lost() && frame.wgpu_render_state().is_some() {
            std::panic::resume_unwind(Box::new("the graphics card was lost"));
        }
        gpu_world::tidy(frame);
        self.editor.poll_open(ctx, &self.settings);
        let converting = self.converter.converting();
        self.converter.poll();
        // (It failed while whether to stop it was being asked: the page has the reason, so that is shown.)
        if converting && self.leaving == Leaving::Converter && self.converter.busy().is_none() {
            self.stay();
            self.page = Some(Page::Converter);
        }
        theme::follow_language(ctx);
        #[cfg(debug_assertions)]
        let _timer = gpu_world::UpdateTimer::start();
        #[cfg(debug_assertions)]
        gpu_world::STATS.cpu_us.store((frame.info().cpu_usage.unwrap_or(0.0) * 1e6) as u32, std::sync::atomic::Ordering::Relaxed);
        #[cfg(debug_assertions)]
        if let Some(shot) = &mut self.shot {
            shot.tick(ctx);
        }
        if self.zoom == 0.0 {
            round_corners(frame);
        }
        // Anything that is only clicked (buttons, close crosses, list rows, ...) shows the
        // pointing hand. Widgets that want another cursor set theirs later and win.
        let hovered: Vec<egui::Id> = ctx.interaction_snapshot(|s| s.hovered.iter().copied().collect());
        let over_button = hovered.into_iter().any(|id| {
            ctx.read_response(id)
                .is_some_and(|r| r.enabled() && r.sense.senses_click() && !r.sense.senses_drag())
        });
        if over_button {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        // (A key being chosen is given up on leaving Settings.)
        if !matches!(self.page, Some(Page::Settings)) {
            keys::stop_capture(ctx);
        }
        // The shortcut sheet: its key opens and closes it, Esc closes it.
        if self.splash.is_some() {
            self.keys_sheet = false;
        } else if !ctx.wants_keyboard_input() && !keys::capturing(ctx) {
            if keys::pressed(ctx, keys::Cmd::Help) {
                self.keys_sheet = !self.keys_sheet;
            } else if self.keys_sheet && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.keys_sheet = false;
            }
        }
        if self.keys_sheet && keys::sheet(ctx, &mut self.keys_sheet) {
            self.page = Some(Page::Settings);
        }
        // Each page has its own accent color for highlights, buttons and switches.
        let accent = match self.page {
            Some(Page::Editor) => theme::Accent::Green,
            _ => theme::Accent::Blue,
        };
        theme::set_accent(accent);
        ctx.style_mut(|s| s.visuals.selection.bg_fill = theme::accent());
        motion::apply(ctx, self.settings.reduce_motion);
        self.update_presence();
        toasts::set_only_warnings(self.settings.hide_messages);
        // The theme the settings ask for (System: as Windows is set, followed while running).
        let light = match self.settings.theme {
            1 => false,
            2 => true,
            _ => theme::system_is_light(ctx),
        };
        if light != theme::is_light() {
            theme::set_light(ctx, light);
        }
        // (The app is drawn at one size.)
        if self.zoom != 1.0 {
            self.zoom = 1.0;
            ctx.set_zoom_factor(self.zoom);
        }
        // Closing with something that would be lost by it (what the Converter does or made, changes in a world): not yet, first
        // ask (from the taskbar too, so before the minimized window's early return; it is brought back up to ask).
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let asked = ctx.input(|i| i.viewport().close_requested());
        let goes_on = std::mem::take(&mut self.box_left);
        // What is typed in a box counts once that is left: this frame takes it in, and when it is to be closed the next sees what there
        // is to ask. So too when it is minimized: a box that is no longer drawn loses the focus without a word. (Once only, as a box may
        // take the focus back.)
        let left = ctx.memory(|m| m.focused()).filter(|_| !goes_on && self.leaving != Leaving::Ending && (asked || minimized));
        if let Some(id) = left {
            ctx.memory_mut(|m| m.surrender_focus(id));
        }
        if (asked || goes_on) && self.leaving != Leaving::Ending {
            if left.is_some() {
                self.box_left = true;
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                ctx.request_repaint();
            } else {
                self.editor.take_in_text();
                if self.converter.busy().is_some() || !self.unsaved_worlds().is_empty() {
                    if asked {
                        ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                    }
                    if minimized {
                        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    }
                    // (While a world is being saved, its dialog is up. Were it gone without an answer, it starts over.)
                    if self.leaving == Leaving::No || self.leaving == Leaving::Saving && !self.editor.asking() {
                        self.leaving = Leaving::Converter;
                    }
                } else if goes_on {
                    self.leave(ctx);
                } else {
                    self.end();
                }
            }
        }
        // A finished conversion, prune or save blinks the taskbar button when the window is
        // in the background (or minimized); Windows stops it once the window is focused again.
        if jobs::take_finished() && !ctx.input(|i| i.focused) {
            ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Critical,
            ));
        }
        {
            lap!("serve_ai");
            self.serve_ai(ctx);
        }
        // Minimized: nothing to draw, but once more for a box that was just left (and the window's place and size then are Windows' own,
        // far off screen and of no size, not to be remembered).
        if minimized && left.is_none() {
            pace::loses(self.loses());
            return;
        }
        // The window's smallest size is kept in pixels, so on a screen with another scaling it is another one.
        let scale = ctx.pixels_per_point();
        if self.scale != scale {
            if self.scale != 0.0 {
                ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(vec2(MIN_WIDTH, MIN_HEIGHT)));
            }
            self.scale = scale;
        }
        // Opening: nothing but the background until the window has stopped changing size (it
        // may be placed, or maximized, after its first frame), or at most a moment.
        if let Some((seen, still, frames)) = self.opening {
            let size = ctx.input(|i| i.screen_rect().size());
            let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            // Opened where it was maximized: now it is up, it becomes so (nothing seen to change).
            let want_max = self.settings.remember_position && self.settings.window_maximized && std::env::var_os("MCTK_DEV_SIZE").is_none();
            if want_max && !maximized && frames == 2 {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
            }
            let still = if size == seen { still + 1 } else { 0 };
            if (still >= 3 && (maximized || !want_max || frames < 2)) || frames >= 45 {
                self.opening = None;
            } else {
                self.opening = Some((size, still, frames + 1));
                egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::bg())).show(ctx, |_| {});
                ctx.request_repaint();
                return;
            }
        }
        if self.settings.remember_position && !minimized {
            // Closed maximized, it opens maximized (over the size it goes back to).
            let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            if self.settings.window_maximized != maximized {
                self.settings.window_maximized = maximized;
            }
            if let Some(r) = ctx.input(|i| i.viewport().outer_rect) {
                let w = [r.left(), r.top(), r.width(), r.height()];
                let sane = r.left() > -10_000.0 && r.top() > -10_000.0 && r.width() >= 200.0 && r.height() >= 150.0;
                let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                if sane && self.settings.window != Some(w) && !max {
                    self.settings.window = Some(w);
                }
                // (Where it was maximized: the next start opens there before being maximized.)
                if sane && max && self.settings.window_full != Some(w) {
                    self.settings.window_full = Some(w);
                }
            }
            if ctx.input(|i| i.viewport().close_requested()) {
                self.settings.save();
            }
        }
        // The start-up screen: its checks run, and the app opens when they are done.
        if let Some(sp) = self.splash.as_mut() {
            match sp.step(ctx) {
                splash::Outcome::Waiting => {}
                splash::Outcome::Ready(found, checking, notes) => {
                    use_mappings(&self.settings);
                    self.log.extend(notes);
                    if let Some(u) = found {
                        self.updates.found(u);
                    }
                    if let Some(check) = checking {
                        self.updates.wait_for(check);
                    }
                    self.splash = None;
                    get_ready();
                }
            }
        }
        if let Some(line) = self.updates.poll() {
            self.log.push(line);
        }
        // (Leaves and snow fall behind the pages that show no world, and behind the start-up screen. The editor with a world
        // has them beside it, but not while that is drawn in 3D or is a lot of work.)
        let plain = self.splash.is_some() || self.page != Some(Page::Editor) || self.editor.shows_no_world();
        season::step(ctx, self.settings.seasonal, plain || !self.editor.shows_3d() && !self.work.a_lot());
        Self::resize_edges(ctx);
        self.go_on_leaving(ctx);
        // The new build is downloaded: close as usual (so unsaved worlds are asked about first).
        if self.splash.is_none() && self.leaving == Leaving::No && self.updates.show(ctx, self.converter.converting()) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        {
            lap!("log+toasts");
            self.collect_log(ctx);
            self.toasts.show(ctx);
        }
        let began = std::time::Instant::now();
        egui::CentralPanel::default()
            // Windows draws the rounded outline (see `round_corners`).
            .frame(egui::Frame::new().fill(theme::bg()))
            .show(ctx, |ui| {
                lap!("central panel");
                {
                    lap!("title bar");
                    self.title_bar(ctx, ui);
                }
                let full = ui.max_rect();
                let mut body =
                    Rect::from_min_max(pos2(full.left(), full.top() + TITLE_BAR), full.max);
                if let Some(sp) = &self.splash {
                    season::behind(ui.painter(), body, Rect::NOTHING, 1.0);
                    sp.draw(ui, body);
                    return;
                }
                // Each page fades and rises into place as it is come to (from the splash screen too).
                let arriving = motion::enter(ui.ctx(), egui::Id::new("page-enter"), self.page.map(|p| p as u8));
                let Some(page) = self.page else {
                    season::behind(ui.painter(), body, Rect::NOTHING, 1.0);
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body.translate(motion::rise(arriving))));
                    self.home(&mut child);
                    season::veil(ui.painter(), body, Rect::NOTHING, arriving);
                    return;
                };
                let mut side = ui.new_child(egui::UiBuilder::new().max_rect(body));
                {
                    lap!("sidebar");
                    self.sidebar(&mut side);
                }
                body.min.x += SIDEBAR;
                if self.settings.show_log {
                    let (log_rect, rest) = if self.settings.log_right {
                        let x = body.right() - 300.0;
                        (
                            Rect::from_min_max(pos2(x, body.top()), body.max),
                            Rect::from_min_max(body.min, pos2(x, body.bottom())),
                        )
                    } else {
                        let y = body.bottom() - 130.0;
                        (
                            Rect::from_min_max(pos2(body.left(), y), body.max),
                            Rect::from_min_max(body.min, pos2(body.right(), y)),
                        )
                    };
                    ui.painter().rect_filled(log_rect, 0.0, theme::deep());
                    let lines = log_rect.shrink(6.0).with_max_y(log_rect.bottom() - season::ROOM);
                    season::below(ui.painter(), log_rect, lines);
                    let mut child =
                        ui.new_child(egui::UiBuilder::new().id_salt("debug-log").max_rect(lines));
                    egui::ScrollArea::vertical()
                        .stick_to_bottom(true)
                        .auto_shrink(false)
                        .show(&mut child, |ui| {
                            for line in &self.log {
                                ui.label(
                                    egui::RichText::new(line)
                                        .monospace()
                                        .size(12.0)
                                        .color(theme::text_muted()),
                                );
                            }
                        });
                    body = rest;
                }
                // (Each child needs its own id, or their scroll areas share one state.)
                let mut child = ui.new_child(egui::UiBuilder::new().id_salt("page").max_rect(body.translate(motion::rise(arriving))));
                child.set_clip_rect(body);
                // (The texts of Settings lie right on the page; the other pages have theirs on cards.)
                let texts = if page == Page::Settings { settings::texts(body) } else { Rect::NOTHING };
                if plain {
                    season::behind(ui.painter(), body, texts, 1.0);
                }
                match page {
                    Page::Editor => {
                        lap!("editor page");
                        if let editor::EditorRequest::PickWorld(e) =
                            self.editor.ui(&mut child, &mut self.settings)
                        {
                            self.open_picker(ctx, e, Purpose::Editor);
                        }
                    }
                    Page::Converter => {
                        if let converter::ConverterRequest::PickWorld(e) =
                            self.converter.ui(&mut child, &mut self.settings)
                        {
                            self.open_picker(ctx, e, Purpose::Converter);
                        }
                    }
                    Page::Settings => {
                        settings::page(&mut child, &mut self.settings, &mut self.updates);
                    }
                }
                season::veil(ui.painter(), body, texts, arriving);
            });
        self.work.took(began.elapsed());
        pace::loses(self.loses());
        if let Some((picker, purpose)) = &mut self.picker {
            match picker.show(ctx, &mut self.settings) {
                Picked::Nothing => {}
                Picked::Cancelled => self.picker = None,
                Picked::Open(path) => {
                    let (edition, purpose) = (picker.edition, *purpose);
                    self.picker = None;
                    // A world is open in one place at a time, or one tool would work on a file
                    // the other has since changed.
                    if let Some((name, tool)) = self.open_elsewhere(&path, purpose) {
                        // The converter gives way: a conversion is a series of steps that can be
                        // started again, and the NBT editor and the pruner are for working on a
                        // world. (Not while it is being converted, nor before what came of it is saved.)
                        let converter_lets_go = tool == t!("main.converter") && purpose != Purpose::Converter && self.converter.busy().is_none() && self.converter.reset();
                        let text = if converter_lets_go {
                            t!("main.was_closed_in_the_converter", name = name)
                        } else {
                            t!("main.is_already_open_in_the_so_it_was_not", name = name, tool = tool)
                        };
                        self.log.push(text.clone());
                        self.toasts.push(ctx, text);
                        if !converter_lets_go {
                            return;
                        }
                    }
                    self.log.push(t!("main.opening", path = path.display()));
                    match purpose {
                        Purpose::Editor => self.editor.open_world_in_background(&path, edition, &self.settings, ctx),
                        Purpose::Converter => self.converter.set_input(path, edition),
                    }
                }
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.settings.save();
        if self.updates.restart {
            update::relaunch();
        }
    }
}

/// (When the graphics card is lost a panic ends the window, wgpu's or the one in `update`. The worlds in it are still whole.)
impl Drop for App {
    fn drop(&mut self) {
        if gpu_world::lost() && std::thread::panicking() {
            // (Another panic while this one is under way would end the program.)
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.rescue()));
        }
    }
}

/// Asks Windows 11 to round the corners of the frameless window (and give it the system
/// outline and shadow). Older Windows ignores the request.
#[cfg(windows)]
fn round_corners(frame: &impl raw_window_handle::HasWindowHandle) {
    use raw_window_handle::RawWindowHandle;
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(hwnd: isize, attribute: u32, value: *const u32, size: u32) -> i32;
    }
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_ROUND: u32 = 2;
    let Ok(handle) = frame.window_handle() else {
        return;
    };
    if let RawWindowHandle::Win32(w) = handle.as_raw() {
        // SAFETY: a documented DWM call on our own top-level window with a u32 argument.
        unsafe {
            DwmSetWindowAttribute(
                w.hwnd.get(),
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &DWMWCP_ROUND,
                4,
            );
        }
    }
}

#[cfg(not(windows))]
fn round_corners(_frame: &impl raw_window_handle::HasWindowHandle) {}

/// The app's icon (taskbar/Alt-Tab/window decoration), matching `Icon::Logo` and the exe
/// icon embedded by `build.rs` (see `examples/gen_logo.rs`).
fn window_icon() -> egui::IconData {
    let bytes = include_bytes!("../assets/logo.png");
    let img = image::load_from_memory(bytes)
        .expect("assets/logo.png")
        .to_rgba8();
    let (width, height) = img.dimensions();
    egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    }
}

/// Where a crash is written down (`crash.log` in the app's settings folder), and the mark left
/// for the next start to say so.
fn crash_files() -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = settings::app_dir();
    (dir.join("crash.log"), dir.join("crash_pending"))
}

/// Adds a line to `crash.log` (something that went wrong without closing the app).
pub fn crash_note(text: &str) {
    use std::io::Write;
    let (log, _) = crash_files();
    let _ = std::fs::create_dir_all(log.parent().unwrap_or(std::path::Path::new(".")));
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&log) {
        let _ = writeln!(f, "[{secs}] {text}");
    }
}

/// On a crash: what happened, where, and the call stack, written to `crash.log`, and a mark for
/// the next start to tell the user.
fn install_crash_log() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
        let trace = std::backtrace::Backtrace::force_capture();
        crash_note(&format!("MCToolKit {} crashed on thread '{thread}': {info}\n{trace}", env!("CARGO_PKG_VERSION")));
        // Only the main thread's crash closes the app (a worker's is caught where it is used).
        if thread == "main" {
            let _ = std::fs::write(crash_files().1, b"1");
        }
        default(info);
    }));
}

/// Fetches the rest of the game files ahead of use, in the background. The lists to choose blocks, items and mobs from are
/// made there too, so that the window does not stand still when they are first opened. (Not for an AI's server as well: it
/// may still be told to fetch newer tables than they are made of.)
fn get_ready() {
    std::thread::spawn(resource_pack::fetch_rest);
    std::thread::spawn(item_picker::prepare);
}

/// Reads tables from the downloaded mappings from now on, if there are newer ones.
fn use_mappings(settings: &Settings) {
    let root = settings.working_dir().join("mappings");
    let folder = mapping_update::installed(&root);
    // What earlier downloads left is removed now, while nothing is reading it.
    mapping_update::clean_up(&root, folder.as_deref());
    if let Some(folder) = folder {
        mctk_registry::updates::use_folder(folder);
    }
}

#[global_allocator]
static MEMORY: mctk_par::memory::Memory = mctk_par::memory::Memory;

fn main() -> std::process::ExitCode {
    mctk_par::memory::tend();
    let mut args = std::env::args_os().skip(1);
    match args.next() {
        // The AI server, on standard input and output: no window (see `mcp`).
        Some(a) if a == "--mcp" => {
            mcp::run(Settings::load());
            return std::process::ExitCode::SUCCESS;
        }
        // A new build started from the temp folder after an update: it replaces the old program (see `update`).
        Some(a) if a == update::FINISH => {
            if let Some(target) = args.next() {
                let start = args.next().is_some_and(|a| a == "--start");
                update::finish(std::path::Path::new(&target), start);
            }
            return std::process::ExitCode::SUCCESS;
        }
        // The command line, as `mctk` takes it (the AI server runs it this way).
        Some(a) if a == "--cli" => return mctk_cli::main_from(std::iter::once("mctk".into()).chain(args)),
        _ => {}
    }
    match window() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            say_not_opened(&e);
            std::process::ExitCode::FAILURE
        }
    }
}

/// Tells the user that no window could be opened, and why: on Windows the app has no terminal to say it in, and
/// it looked as if nothing had happened.
fn say_not_opened(error: &str) {
    #[cfg(windows)]
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("MCToolKit")
        .set_description(t!("settings.could_not_open", file = crash_files().0.display(), error = error))
        .show();
    #[cfg(not(windows))]
    let _ = error;
}

/// A message or a question in a window of the system's own, when the app's can show nothing any more: whether the answer was yes, and
/// `None` when it could not be shown.
fn say_outside(text: String, question: bool) -> Option<bool> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MessageBoxW};
        let show = move || {
            let [text, title] = [text.as_str(), "MCToolKit"].map(|s| s.encode_utf16().chain([0]).collect::<Vec<u16>>());
            let style = MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST | if question { MB_YESNO } else { MB_OK };
            // SAFETY: two texts with a zero at their end, there until it is answered.
            unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), style) }
        };
        // (On a thread of its own: on this one it would get the messages of the app's window as well, which no longer takes them.)
        std::thread::spawn(show).join().ok().filter(|answer| *answer != 0).map(|answer| answer == IDYES)
    }
    #[cfg(not(windows))]
    {
        let buttons = if question { rfd::MessageButtons::YesNo } else { rfd::MessageButtons::Ok };
        match rfd::MessageDialog::new().set_level(rfd::MessageLevel::Warning).set_title("MCToolKit").set_description(text).set_buttons(buttons).show() {
            // (What rfd says on a Linux without zenity, the program that shows it. A no is `No`.)
            rfd::MessageDialogResult::Cancel => None,
            answer => Some(answer == rfd::MessageDialogResult::Yes),
        }
    }
}

/// The renderer being started and how many there are, for `renderer_crashed` (the first plus one: 0 is none).
#[cfg(windows)]
static STARTING: [std::sync::atomic::AtomicUsize; 2] = [const { std::sync::atomic::AtomicUsize::new(0) }; 2];

/// Windows calls this when the program is about to be ended by a crash that is not Rust's own, as inside an old
/// graphics driver. During a renderer's start the next one is tried, in a new process.
#[cfg(windows)]
unsafe extern "system" fn renderer_crashed(info: *const windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    use std::sync::atomic::Ordering::SeqCst;
    let at = STARTING[0].swap(0, SeqCst);
    if at == 0 || STARTED.load(SeqCst) {
        return 0; // (Windows goes on as without this.)
    }
    // SAFETY: Windows hands over a valid record of the crash.
    let code = unsafe { info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) }.map_or(0, |r| r.ExceptionCode);
    let error = format!("the graphics driver crashed ({code:#010x})");
    crash_note(&format!("renderer {} could not start: {error}", at - 1));
    if at >= STARTING[1].load(SeqCst) || renderer::start_again(at).is_err() {
        say_not_opened(&error);
    }
    std::process::exit(1)
}

fn window() -> Result<(), String> {
    install_crash_log();
    world::window_thread();
    let settings = Settings::load();
    i18n::set_language(&settings.language);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("MCToolKit")
        .with_icon(window_icon())
        .with_decorations(false)
        .with_inner_size([1250.0, 686.0])
        .with_min_inner_size([MIN_WIDTH, MIN_HEIGHT]);
    // (A place saved while minimized, far off screen, is not used.)
    if let (true, Some([x, y, w, h])) = (settings.remember_position, settings.window.filter(|w| w[0] > -10_000.0 && w[1] > -10_000.0)) {
        viewport = viewport.with_position([x, y]).with_inner_size([w.max(MIN_WIDTH), h.max(MIN_HEIGHT)]);
    }
    // Opening maximized: Windows shows a window the moment it is made maximized, even one made
    // hidden, so it flashed at the wrong size first. The window is made hidden where its maximized
    // self was (no flash), and maximized once it is up (see `App::opening`), when nothing changes.
    let dev_size = std::env::var_os("MCTK_DEV_SIZE").is_some();
    if dev_size {
        // (A picture run opens the size it asks for, below.)
    } else if let (true, true, Some([x, y, w, h])) = (settings.remember_position, settings.window_maximized, settings.window_full.filter(|r| r[0] > -10_000.0 && r[1] > -10_000.0 && r[2] >= 200.0 && r[3] >= 150.0)) {
        viewport = viewport.with_position([x, y]).with_inner_size([w, h]);
    } else if settings.remember_position && settings.window_maximized {
        // (The first time, with no such place saved yet.)
        viewport = viewport.with_maximized(true);
    }
    // For development: MCTK_DEV_SIZE=w,h opens the window that size (for screenshots).
    if let Some((w, h)) = std::env::var("MCTK_DEV_SIZE").ok().and_then(|s| s.split_once(',').and_then(|(w, h)| Some((w.trim().parse::<f32>().ok()?, h.trim().parse::<f32>().ok()?)))) {
        viewport = viewport.with_position([0.0, 0.0]).with_inner_size([w, h]);
    }
    // Developer builds, for screenshots: MCTK_DEV_POS=x,y puts the window there (another monitor,
    // say), and it opens without taking the keyboard from what is being worked on.
    #[cfg(debug_assertions)]
    if let Some((x, y)) = std::env::var("MCTK_DEV_POS").ok().and_then(|s| s.split_once(',').and_then(|(x, y)| Some((x.trim().parse::<f32>().ok()?, y.trim().parse::<f32>().ok()?)))) {
        viewport = viewport.with_position([x, y]).with_active(false);
    }
    // Drawn so the world viewer's 3D runs on the GPU too, with a depth buffer for it. The API is chosen
    // by --renderer, MCTK_RENDERER or the Graphics setting (see `renderer`); each one that cannot start is
    // followed by the next, down to Windows' software Direct3D 11 and plain OpenGL, both drawn without wgpu.
    let choice = renderer::wanted(&settings.renderer);
    let attempts = renderer::attempts(choice, gpu_world::real_dx12);
    // Developer builds, for trying the fallbacks: MCTK_DEV_OLD_PC=1 leaves Direct3D 12 out, as on a PC without it
    // (VK_LOADER_DRIVERS_DISABLE=* does the same for Vulkan); =crash makes each wgpu start crash instead,
    // =driver crashes it as a bad driver does, and =none lets nothing start.
    #[cfg(debug_assertions)]
    let old_pc = std::env::var("MCTK_DEV_OLD_PC").ok();
    #[cfg(debug_assertions)]
    let attempts = if old_pc.is_some() { renderer::attempts(choice, || false) } else { attempts };
    #[cfg(debug_assertions)]
    if old_pc.as_deref() == Some("none") {
        return Err("MCTK_DEV_OLD_PC=none".into());
    }
    let first = renderer::first_attempt(std::env::args()).min(attempts.len() - 1);
    let mut last_error = String::new();
    // Whether eframe's window loop was used (a program can have only one, and `dx11` has its own).
    let mut eframe_ran = false;
    // SAFETY: the handler is a function of the program, there until its end.
    #[cfg(windows)]
    unsafe {
        STARTING[1].store(attempts.len(), std::sync::atomic::Ordering::SeqCst);
        windows_sys::Win32::System::Diagnostics::Debug::SetUnhandledExceptionFilter(Some(renderer_crashed));
    }
    for (i, attempt) in attempts.iter().copied().enumerate().skip(first) {
        let own_loop = matches!(attempt, renderer::Attempt::Dx11 { .. });
        if i > first && (own_loop || !eframe_ran) && renderer::start_again(i).is_ok() {
            return Ok(());
        }
        eframe_ran |= !own_loop;
        #[cfg(windows)]
        STARTING[0].store(i + 1, std::sync::atomic::Ordering::SeqCst);
        let (viewport, began) = (viewport.clone(), std::time::Instant::now());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match attempt {
            renderer::Attempt::Wgpu(backends) => {
                #[cfg(debug_assertions)]
                let backends = match old_pc.as_deref() {
                    Some("crash") => panic!("MCTK_DEV_OLD_PC=crash"),
                    // SAFETY: none: the crash is what is asked for.
                    Some("driver") => unsafe {
                        std::ptr::null_mut::<u32>().write_volatile(1);
                        backends
                    },
                    Some(_) => backends - eframe::wgpu::Backends::DX12,
                    None => backends,
                };
                let options = eframe::NativeOptions {
                    viewport,
                    renderer: eframe::Renderer::Wgpu,
                    depth_buffer: 24,
                    wgpu_options: gpu_world::wgpu_options(backends),
                    ..Default::default()
                };
                eframe::run_native("mctoolkit", options, Box::new(|cc| Ok(Box::new(App::new(cc))))).map_err(|e| e.to_string())
            }
            #[cfg(windows)]
            renderer::Attempt::Dx11 { software } => dx11::run(viewport, software),
            #[cfg(not(windows))]
            renderer::Attempt::Dx11 { .. } => Err("Direct3D 11 is only on Windows".to_string()),
            renderer::Attempt::OpenGl => {
                // (Said outright: with wgpu built in, eframe's own default is wgpu.)
                let options = eframe::NativeOptions { viewport, renderer: eframe::Renderer::Glow, ..Default::default() };
                eframe::run_native("mctoolkit", options, Box::new(|cc| Ok(Box::new(App::new(cc))))).map_err(|e| e.to_string())
            }
        }));
        // The graphics card was lost under the open window (its driver was replaced, say): the app starts again. When that was soon, with
        // the next renderer: this one may be what the driver cannot take.
        let started = STARTED.load(std::sync::atomic::Ordering::Relaxed);
        let lost = match &result {
            Ok(Ok(())) => false, // (Closed just then.)
            Ok(Err(_)) => own_loop || gpu_world::lost(),
            Err(_) => gpu_world::lost(),
        };
        if started && lost {
            if CLOSES.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = std::fs::remove_file(crash_files().1);
                return Ok(());
            }
            crash_note("the graphics card was lost; the app starts again");
            let next = i + usize::from(began.elapsed().as_secs() < 60);
            if next < attempts.len() && renderer::start_again(next).is_ok() {
                let _ = std::fs::remove_file(crash_files().1);
                return Ok(());
            }
        }
        match result {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(e)) => {
                eprintln!("{attempt:?} could not start ({e})");
                // (Kept for a report of a window that never opened: which were tried, and why each failed.)
                crash_note(&format!("{attempt:?} could not start: {e}"));
                last_error = e;
            }
            // Up and running, then a crash: that is the app's own, not the renderer's.
            Err(crash) if started => std::panic::resume_unwind(crash),
            // A crash in the renderer's start (written down by the hook): on with the next, in a new process.
            Err(crash) => {
                let _ = std::fs::remove_file(crash_files().1);
                if i + 1 >= attempts.len() || renderer::start_again(i + 1).is_err() {
                    let what = crash.downcast_ref::<String>().cloned().or_else(|| crash.downcast_ref::<&str>().map(|s| s.to_string()));
                    return Err(what.unwrap_or_else(|| "it crashed".into()));
                }
                return Ok(());
            }
        }
    }
    Err(last_error)
}

/// Whether the window has been drawn (a few frames): from then on the renderer works.
static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Whether it was closed: a graphics card that is lost in that moment does not bring it back.
static CLOSES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::world::{self, Edition};

    const WORLDS: &str = r"C:\Users\JustinPC\Desktop\Worlds";

    /// Renders every sample world's overworld map (skipped when the samples are absent).
    #[test]
    fn maps_render_for_sample_worlds() {
        for (rel, edition) in [
            (r"Java\New World", Edition::Java),
            (r"BedrockPC\My World.mcworld", Edition::Bedrock),
            (r"PS3\NPUB31419--131226152509", Edition::Console),
            (r"XBO360\savegame.dat", Edition::Console),
        ] {
            let path = Path::new(WORLDS).join(rel);
            if !path.exists() {
                continue;
            }
            assert_eq!(world::detect(&path), Some(edition), "{rel}");
            let img = world::render_map(&path, edition, "minecraft:overworld", None).unwrap();
            let painted = img.rgba.chunks(4).filter(|p| p[3] == 255).count();
            assert!(painted > 0, "{rel}: nothing painted");
            // The slicer only ever removes blocks from the top.
            let sliced = world::render_map(&path, edition, "minecraft:overworld", Some(0)).unwrap();
            assert_eq!(sliced.width, img.width, "{rel}");
        }
    }
}

