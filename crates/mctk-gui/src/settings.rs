//! Persisted settings (`%APPDATA%\MCToolKit\settings.json`) and the Settings page.

use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText, Ui};
use serde_json::{Value, json};

use crate::i18n::{AUTOMATIC, LANGUAGES, set_language, system_language};
use crate::theme;
use crate::widgets;

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// 0 none, 1 NBT Editor, 2 Converter (3, the Pruner, was folded into the NBT Editor).
    pub default_app: usize,
    /// The look: 0 as Windows is set (light or dark), 1 dark, 2 light.
    pub theme: usize,
    /// Falling leaves in the fall, snow in the winter and lights in December (see `season`).
    pub seasonal: bool,
    /// No animations: pages, dialogs, messages and the map's glide all change at once.
    pub reduce_motion: bool,
    /// Show what the app is being used for on the user's Discord profile (see `presence`).
    pub discord_presence: bool,
    /// The graphics API: "auto", "vulkan", "dx12", "dx11" or "gl" (see renderer). Used from the next start.
    pub renderer: String,
    /// The code of the language the app is shown in (`i18n::LANGUAGES`), or `i18n::AUTOMATIC`.
    pub language: String,
    pub remember_position: bool,
    /// Outer window position and size.
    pub window: Option<[f32; 4]>,
    /// The window was maximized when the app was last closed (`window` is then the size it
    /// goes back to).
    pub window_maximized: bool,
    /// Where the maximized window was (so the next start can open there, hidden, and only then be
    /// maximized: a window maximized as it is made shows for a moment first).
    pub window_full: Option<[f32; 4]>,
    pub remember_dirs: bool,
    pub last_dir: Option<PathBuf>,
    pub java_worlds: String,
    pub bedrock_worlds: String,
    pub wiiu_worlds: String,
    /// The address of a Wii U running an FTP server, whose worlds the Wii U picker lists.
    pub wiiu_ip: String,
    pub xbox_worlds: String,
    /// The folder of the Xenia emulator last saved into.
    pub xenia_dir: String,
    pub ps3_worlds: String,
    pub working_dir: String,
    pub show_log: bool,
    /// Show only the messages that report a problem (the red ones).
    pub hide_messages: bool,
    pub log_right: bool,
    pub full_precision: bool,
    pub remember_conversion_options: bool,
    /// Last conversion options: overworld, nether, end, skip partial, game mode, difficulty.
    pub conversion: [i64; 6],
    /// Look for a newer release on GitHub when the app starts.
    pub check_updates: bool,
    /// Let an AI connected over MCP work in the running window (see `mcp::live`).
    pub mcp_live: bool,
    /// The World Explorer's view options (chunk grid, overview...), as last left.
    pub view: Vec<(String, i64)>,
    /// Keyboard shortcuts changed from the ones they start on (name, keys).
    pub keys: Vec<(String, String)>,
}

pub(crate) use mctk_registry::updates::app_dir;

/// `…\Minecraft Bedrock\Users\<id>\games\com.mojang\minecraftWorlds`, or the older UWP path.
fn default_bedrock_worlds() -> String {
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
    if let Some(users) = appdata
        .as_ref()
        .map(|a| a.join("Minecraft Bedrock").join("Users"))
    {
        if let Ok(entries) = std::fs::read_dir(&users) {
            for e in entries.flatten() {
                let p = e
                    .path()
                    .join("games")
                    .join("com.mojang")
                    .join("minecraftWorlds");
                if p.is_dir() {
                    return p.display().to_string();
                }
            }
        }
    }
    std::env::var_os("LOCALAPPDATA")
        .map(|l| {
            PathBuf::from(l)
                .join(r"Packages\Microsoft.MinecraftUWP_8wekyb3d8bbwe\LocalState\games\com.mojang\minecraftWorlds")
                .display()
                .to_string()
        })
        .unwrap_or_default()
}

impl Default for Settings {
    fn default() -> Self {
        let java = std::env::var_os("APPDATA")
            .map(|a| {
                PathBuf::from(a)
                    .join(".minecraft")
                    .join("saves")
                    .display()
                    .to_string()
            })
            .unwrap_or_default();
        Settings {
            default_app: 0,
            theme: 0,
            seasonal: true,
            reduce_motion: false,
            discord_presence: true,
            renderer: "auto".into(),
            language: AUTOMATIC.into(),
            remember_position: true,
            window: None,
            window_maximized: false,
            window_full: None,
            remember_dirs: true,
            last_dir: None,
            java_worlds: java,
            bedrock_worlds: default_bedrock_worlds(),
            wiiu_worlds: String::new(),
            wiiu_ip: String::new(),
            xbox_worlds: String::new(),
            xenia_dir: String::new(),
            ps3_worlds: String::new(),
            working_dir: app_dir().display().to_string(),
            show_log: false,
            hide_messages: false,
            log_right: false,
            full_precision: false,
            remember_conversion_options: true,
            conversion: [1, 1, 1, 1, 0, 0],
            check_updates: true,
            mcp_live: false,
            view: Vec::new(),
            keys: Vec::new(),
        }
    }
}

impl Settings {
    fn file() -> PathBuf {
        app_dir().join("settings.json")
    }

    pub fn load() -> Self {
        let Some(v) = std::fs::read_to_string(Self::file()).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()) else {
            return Settings::default();
        };
        let s = Self::read(&v);
        crate::keys::apply(&s.keys);
        s
    }

    /// The settings a file holds: what it does not have (one from an older version) is as it starts out.
    fn read(v: &Value) -> Self {
        let mut s = Settings::default();
        let b = |k: &str, d: bool| v.get(k).and_then(Value::as_bool).unwrap_or(d);
        let st = |k: &str, d: &str| v.get(k).and_then(Value::as_str).unwrap_or(d).to_string();
        s.default_app = v
            .get("default_app")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            // (The Pruner, 3, is now part of the NBT Editor's World Explorer.)
            .min(3) as usize;
        if s.default_app == 3 {
            s.default_app = 1;
        }
        s.theme = v.get("theme").and_then(Value::as_u64).unwrap_or(0).min(2) as usize;
        s.seasonal = b("seasonal", s.seasonal);
        s.reduce_motion = b("reduce_motion", s.reduce_motion);
        s.discord_presence = b("discord_presence", s.discord_presence);
        s.renderer = crate::renderer::parse(&st("renderer", "auto")).unwrap_or("auto").to_string();
        if let Some(code) = v.get("language").and_then(Value::as_str) {
            s.language = code.to_string();
        }
        s.remember_position = b("remember_position", s.remember_position);
        s.window_maximized = b("window_maximized", s.window_maximized);
        s.window = v.get("window").and_then(Value::as_array).and_then(|a| {
            let f: Vec<f32> = a
                .iter()
                .filter_map(|x| x.as_f64().map(|x| x as f32))
                .collect();
            (f.len() == 4).then(|| [f[0], f[1], f[2], f[3]])
        });
        s.window_full = v.get("window_full").and_then(Value::as_array).and_then(|a| {
            let f: Vec<f32> = a.iter().filter_map(|x| x.as_f64().map(|x| x as f32)).collect();
            (f.len() == 4).then(|| [f[0], f[1], f[2], f[3]])
        });
        s.remember_dirs = b("remember_dirs", s.remember_dirs);
        s.last_dir = v.get("last_dir").and_then(Value::as_str).map(PathBuf::from);
        s.java_worlds = st("java_worlds", &s.java_worlds);
        s.bedrock_worlds = st("bedrock_worlds", &s.bedrock_worlds);
        s.wiiu_worlds = st("wiiu_worlds", &s.wiiu_worlds);
        s.wiiu_ip = st("wiiu_ip", &s.wiiu_ip);
        s.xbox_worlds = st("xbox_worlds", &s.xbox_worlds);
        s.xenia_dir = st("xenia_dir", &s.xenia_dir);
        s.ps3_worlds = st("ps3_worlds", &s.ps3_worlds);
        s.working_dir = st("working_dir", &s.working_dir);
        s.check_updates = b("check_updates", s.check_updates);
        s.mcp_live = b("mcp_live", s.mcp_live);
        if let Some(o) = v.get("keys").and_then(Value::as_object) {
            s.keys = o.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string()))).collect();
        }
        if let Some(o) = v.get("view").and_then(Value::as_object) {
            s.view = o.iter().filter_map(|(k, v)| v.as_i64().map(|v| (k.clone(), v))).collect();
        }
        s.show_log = b("show_log", s.show_log);
        s.hide_messages = b("hide_messages", s.hide_messages);
        s.log_right = b("log_right", s.log_right);
        s.full_precision = b("full_precision", s.full_precision);
        s.remember_conversion_options =
            b("remember_conversion_options", s.remember_conversion_options);
        if let Some(a) = v.get("conversion").and_then(Value::as_array) {
            for (i, x) in a.iter().take(6).enumerate() {
                s.conversion[i] = x.as_i64().unwrap_or(s.conversion[i]);
            }
        }
        s
    }

    /// What is written to the file: what `read` reads.
    fn json(&self) -> Value {
        json!({
            "default_app": self.default_app,
            "theme": self.theme,
            "seasonal": self.seasonal,
            "reduce_motion": self.reduce_motion,
            "discord_presence": self.discord_presence,
            "renderer": self.renderer,
            "language": self.language,
            "remember_position": self.remember_position,
            "window": self.window,
            "window_maximized": self.window_maximized,
            "window_full": self.window_full,
            "remember_dirs": self.remember_dirs,
            "last_dir": self.last_dir.as_ref().map(|p| p.display().to_string()),
            "java_worlds": self.java_worlds,
            "bedrock_worlds": self.bedrock_worlds,
            "wiiu_worlds": self.wiiu_worlds,
            "wiiu_ip": self.wiiu_ip,
            "xbox_worlds": self.xbox_worlds,
            "xenia_dir": self.xenia_dir,
            "ps3_worlds": self.ps3_worlds,
            "working_dir": self.working_dir,
            "check_updates": self.check_updates,
            "mcp_live": self.mcp_live,
            "view": self.view.iter().cloned().map(|(k, v)| (k, Value::from(v))).collect::<serde_json::Map<String, Value>>(),
            "keys": self.keys.iter().cloned().map(|(k, v)| (k, Value::String(v))).collect::<serde_json::Map<String, Value>>(),
            "show_log": self.show_log,
            "hide_messages": self.hide_messages,
            "log_right": self.log_right,
            "full_precision": self.full_precision,
            "remember_conversion_options": self.remember_conversion_options,
            "conversion": self.conversion,
        })
    }

    pub fn save(&self) {
        let v = self.json();
        let path = Self::file();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, serde_json::to_string_pretty(&v).unwrap_or_default());
    }

    pub fn working_dir(&self) -> PathBuf {
        PathBuf::from(&self.working_dir)
    }

    /// A new, empty folder under `<working dir>/<app>/workspaces/`.
    pub fn new_workspace(&self, app: &str, name: &str) -> std::io::Result<PathBuf> {
        let safe: String = name
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == ' ' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let base = self.working_dir().join(app).join("workspaces");
        for n in 1.. {
            let p = base.join(format!("{} {n}", safe.trim()));
            if !p.exists() {
                std::fs::create_dir_all(&p)?;
                return Ok(p);
            }
        }
        unreachable!()
    }

    /// A file dialog opened at the last visited directory (when remembered).
    pub fn dialog(&self, title: &str) -> rfd::FileDialog {
        let d = rfd::FileDialog::new().set_title(title);
        match (&self.last_dir, self.remember_dirs) {
            (Some(p), true) if p.is_dir() => d.set_directory(p),
            _ => d,
        }
    }

    pub fn visited(&mut self, path: &Path) {
        if self.remember_dirs {
            // Next time, open beside the chosen file or world folder.
            self.last_dir = Some(path.parent().unwrap_or(path).to_path_buf());
        }
    }
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(14.0);
    ui.label(
        RichText::new(text)
            .font(theme::bold(26.0))
            .color(theme::strong()),
    );
    ui.add_space(14.0);
}

fn describe(ui: &mut Ui, text: &str) {
    ui.add_space(2.0);
    ui.add(egui::Label::new(RichText::new(text).size(13.5).color(theme::text_muted())).wrap());
    ui.add_space(20.0);
}

fn titled(ui: &mut Ui, title: &str, text: &str) {
    ui.label(
        RichText::new(title)
            .font(theme::bold(16.0))
            .color(theme::text()),
    );
    describe(ui, text);
}

fn folder_row(ui: &mut Ui, settings: &mut Settings, which: usize, title: &str, text: &str) -> bool {
    ui.label(RichText::new(title).font(theme::bold(16.0)));
    ui.add(egui::Label::new(
        RichText::new(text).size(13.5).color(theme::text_muted()),
    ));
    let mut changed = false;
    ui.horizontal(|ui| {
        let value = match which {
            0 => &mut settings.java_worlds,
            1 => &mut settings.bedrock_worlds,
            2 => &mut settings.wiiu_worlds,
            5 => &mut settings.xbox_worlds,
            6 => &mut settings.ps3_worlds,
            _ => &mut settings.working_dir,
        };
        changed |= widgets::text_field(ui, value, 510.0f32.min(ui.available_width() - 88.0)).changed();
        if widgets::button(ui, None, t!("settings.browse"), 80.0, true).clicked() {
            if let Some(p) = rfd::FileDialog::new().set_title(title).pick_folder() {
                *value = p.display().to_string();
                changed = true;
            }
        }
    });
    ui.add_space(20.0);
    changed
}

const LGPL_TEXT: &str = include_str!("../../../LICENSE");
const LATO_LICENSE: &str = include_str!("../assets/fonts/OFL.txt");
/// `name<TAB>version<TAB>license<TAB>repository`, one Rust dependency per line (generated
/// from `cargo metadata`; see `THIRD_PARTY_LICENSES.md`).
const RUST_DEPENDENCIES: &str = include_str!("../assets/rust-dependencies.tsv");

/// Non-Rust code, data and assets MCToolKit builds on: (name, what it is used for, license,
/// link, license text when it ships with the app).
fn external() -> [(&'static str, &'static str, &'static str, &'static str, Option<&'static str>); 1] {
    [(
    t!("settings.lato_font"),
    t!("settings.the_apps_typeface_by_ukasz_dziedzic"),
    "SIL Open Font License 1.1",
    "https://www.latofonts.com",
    Some(LATO_LICENSE),
)]
}

fn license_text(ui: &mut Ui, id: &str, text: &str) {
    ui.add_space(4.0);
    egui::ScrollArea::vertical()
        .id_salt(id)
        .drag_to_scroll(false)
        .max_height(240.0)
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(text.trim())
                        .monospace()
                        .size(11.5)
                        .color(theme::text_muted()),
                )
                .wrap(),
            );
        });
    ui.add_space(6.0);
}

/// "About & Licenses": the MCToolKit license, then everything external it uses.
fn licenses(ui: &mut Ui) {
    ui.label(RichText::new(t!("settings.about_licenses")).font(theme::bold(16.0)));
    ui.add_space(8.0);
    ui.label(RichText::new(t!("settings.mctoolkit", value = env!("CARGO_PKG_VERSION"))).color(theme::text()));
    ui.label(
        RichText::new(t!("settings.minecraft_is_a_trademark_of_mojang"))
            .color(theme::text_dim()),
    );
    ui.add_space(14.0);

    ui.label(RichText::new(t!("settings.mctoolkit_license")).font(theme::bold(14.0)));
    ui.add(
        egui::Label::new(
            RichText::new(t!("settings.mctoolkit_is_free_software_under_the_gnu"))
                .size(13.5)
                .color(theme::text_muted()),
        )
        .wrap(),
    );
    egui::CollapsingHeader::new(t!("settings.full_license_text"))
        .id_salt("license-lgpl")
        .show(ui, |ui| license_text(ui, "license-lgpl-text", LGPL_TEXT));
    ui.add_space(14.0);

    ui.label(RichText::new(t!("settings.external_licenses")).font(theme::bold(14.0)));
    ui.add(
        egui::Label::new(
            RichText::new(t!("settings.mctoolkit_builds_on_the_following_work"))
                .size(13.5)
                .color(theme::text_muted()),
        )
        .wrap(),
    );
    ui.add_space(6.0);
    for (name, what, license, url, text) in external() {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(name).font(theme::bold(13.5)).color(theme::text()));
            ui.label(RichText::new(format!("\u{2014} {license}")).size(13.5).color(theme::text_muted()));
            ui.hyperlink_to(RichText::new(t!("settings.link")).size(13.0), url);
        });
        ui.add(egui::Label::new(RichText::new(what).size(13.0).color(theme::text_dim())).wrap());
        if let Some(text) = text {
            egui::CollapsingHeader::new(t!("settings.license_text"))
                .id_salt(("license", name))
                .show(ui, |ui| license_text(ui, name, text));
        }
        ui.add_space(6.0);
    }

    let deps: Vec<[&str; 4]> = RUST_DEPENDENCIES
        .lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            Some([f.next()?, f.next()?, f.next()?, f.next().unwrap_or("")])
        })
        .collect();
    egui::CollapsingHeader::new(
        RichText::new(t!("settings.rust_dependencies", deps = deps.len())).font(theme::bold(13.5)),
    )
    .id_salt("license-rust")
    .show(ui, |ui| {
        ui.add(
            egui::Label::new(
                RichText::new(t!("settings.crates_compiled_into_mctoolkit_with_the"))
                    .size(13.0)
                    .color(theme::text_dim()),
            )
            .wrap(),
        );
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .id_salt("license-rust-list")
            .drag_to_scroll(false)
            .max_height(300.0)
            .show(ui, |ui| {
                for [name, version, license, repo] in &deps {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if repo.is_empty() {
                            ui.label(RichText::new(format!("{name} {version}")).size(12.5).color(theme::text()));
                        } else {
                            ui.hyperlink_to(RichText::new(format!("{name} {version}")).size(12.5), *repo);
                        }
                        ui.label(RichText::new(*license).size(12.5).color(theme::text_muted()));
                    });
                }
            });
    });
}

/// Copies what an AI app needs to start this program as its MCP server.
fn ai_setup(ui: &mut Ui) {
    let exe = std::env::current_exe().map_or_else(|_| "MCToolKit".to_string(), |p| p.display().to_string());
    if widgets::button(ui, None, t!("settings.copy_mcp_configuration"), 0.0, true).clicked() {
        let config = json!({"mcpServers": {"mctoolkit": {"command": exe, "args": ["--mcp"]}}});
        ui.ctx().copy_text(serde_json::to_string_pretty(&config).unwrap_or_default());
    }
}

/// The space beside the page's texts, and how wide they are at most.
const BESIDE: i8 = 20;
const WIDE: f32 = 640.0;

/// Where on the Settings page its texts lie.
pub fn texts(page: egui::Rect) -> egui::Rect {
    page.with_max_x(page.left() + f32::from(BESIDE) + WIDE)
}

/// The Settings page. Returns true when something changed (and was saved).
pub fn page(ui: &mut Ui, settings: &mut Settings, updates: &mut crate::update_ui::Updates) -> bool {
    let before = settings.clone();
    egui::ScrollArea::vertical().auto_shrink(false).drag_to_scroll(false).show(ui, |ui| {
        ui.add_space(6.0);
        egui::Frame::new().inner_margin(egui::Margin::symmetric(BESIDE, 0)).show(ui, |ui| {
            ui.set_max_width(WIDE.min(ui.available_width()));
            heading(ui, t!("common.general"));
            titled(ui, t!("settings.language"), t!("settings.the_language_the_application_is_shown"));
            ui.add_space(-12.0);
            // Automatic first, then every language there is a file for.
            let automatic = t!("settings.language_automatic", name = LANGUAGES[system_language()].name);
            let mut names = vec![automatic.as_str()];
            names.extend(LANGUAGES.iter().map(|l| l.name));
            let current = LANGUAGES.iter().position(|l| l.code == settings.language).map_or(0, |i| i + 1);
            if let Some(picked) = widgets::choice(ui, "language", current, &names) {
                settings.language = picked.checked_sub(1).map_or(AUTOMATIC, |i| LANGUAGES[i].code).to_string();
                set_language(&settings.language);
            }
            ui.add_space(26.0);
            titled(ui, t!("settings.default_app"), t!("settings.set_the_default_app_to_open_when_the"));
            ui.add_space(-12.0);
            widgets::segmented(ui, &mut settings.default_app, &[t!("settings.no_default"), t!("common.nbt_editor"), t!("common.converter")], 0.0, true);
            ui.add_space(26.0);
            titled(ui, t!("settings.theme"), t!("settings.how_the_application_looks_as_windows_is"));
            ui.add_space(-12.0);
            widgets::segmented(ui, &mut settings.theme, &[t!("settings.system"), t!("settings.dark"), t!("settings.light")], 0.0, true);
            ui.add_space(26.0);
            widgets::toggle_bold(ui, &mut settings.seasonal, t!("settings.seasonal"));
            describe(ui, t!("settings.seasonal_description"));
            widgets::toggle_bold(ui, &mut settings.reduce_motion, t!("settings.reduce_motion"));
            describe(ui, t!("settings.turn_off_animations"));
            widgets::toggle_bold(ui, &mut settings.discord_presence, t!("settings.discord_presence"));
            describe(ui, t!("settings.discord_presence_description"));
            titled(ui, t!("settings.graphics"), t!("settings.graphics_description"));
            ui.add_space(-12.0);
            let mut api = crate::renderer::NAMES.iter().position(|n| *n == settings.renderer).unwrap_or(0);
            if widgets::segmented(ui, &mut api, &[t!("settings.graphics_auto"), "Vulkan", "DirectX 12", "DirectX 11", "OpenGL"], 0.0, true) {
                settings.renderer = crate::renderer::NAMES[api].to_string();
            }
            ui.add_space(26.0);
            widgets::toggle_bold(ui, &mut settings.remember_position, t!("settings.remember_application_position"));
            describe(ui, t!("settings.open_the_application_at_the_same_position"));
            widgets::toggle_bold(ui, &mut settings.remember_dirs, t!("settings.remember_previously_visited_directories"));
            describe(ui, t!("settings.open_browse_dialog_windows_at_the"));
            folder_row(ui, settings, 0, t!("settings.java_worlds_folder"), t!("settings.the_directory_the_world_selection_dialog"));
            folder_row(ui, settings, 1, t!("settings.bedrock_worlds_folder"), t!("settings.the_directory_the_world_selection_dialog_2"));
            folder_row(ui, settings, 5, t!("settings.xbox_360_worlds_folder"), t!("settings.the_directory_and_its_subfolders_the"));
            folder_row(ui, settings, 6, t!("settings.playstation_3_worlds_folder"), t!("settings.the_directory_and_its_subfolders_the_2"));
            folder_row(ui, settings, 2, t!("settings.wii_u_worlds_folder"), t!("settings.the_directory_the_world_selection_dialog_3"));
            folder_row(ui, settings, 3, t!("settings.working_directory"), t!("settings.the_location_where_temporary_files_are"));
            let assets = match crate::assets::version() {
                Some(v) => t!("settings.blocks_items_and_mobs_are_drawn_with", v = v),
                None => t!("settings.blocks_items_and_mobs_are_drawn_with_the").to_string(),
            };
            titled(ui, t!("settings.game_assets"), &assets);
            ui.add_space(20.0);
            widgets::toggle_bold(ui, &mut settings.check_updates, t!("settings.check_for_updates_on_startup"));
            describe(ui, t!("settings.ask_github_for_the_newest_mctoolkit"));
            ui.add_space(-10.0);
            updates.settings_row(ui);
            ui.add_space(20.0);
            widgets::toggle_bold(ui, &mut settings.hide_messages, t!("settings.hide_non_warning_messages"));
            describe(ui, t!("settings.only_show_the_messages_in_the_corner_that"));
            widgets::toggle_bold(ui, &mut settings.show_log, t!("settings.show_debug_log"));
            describe(ui, t!("settings.displays_useful_information_for_finding"));
            titled(ui, t!("settings.debug_log_position"), t!("settings.set_where_the_debug_log_should_be"));
            ui.add_space(-12.0);
            let mut pos = settings.log_right as usize;
            if widgets::segmented(ui, &mut pos, &[t!("settings.bottom"), t!("settings.right")], 0.0, true) {
                settings.log_right = pos == 1;
            }
            ui.add_space(26.0);
            ui.separator();

            heading(ui, t!("common.nbt_editor"));
            describe(ui, t!("settings.nothing_is_changed_on_disk_until_you_save"));
            widgets::toggle_bold(ui, &mut settings.full_precision, t!("settings.full_floating_point_precision"));
            describe(ui, t!("settings.display_full_floating_point_precision_for"));
            ui.separator();

            heading(ui, t!("common.converter"));
            widgets::toggle_bold(ui, &mut settings.remember_conversion_options, t!("settings.remember_conversion_options"));
            describe(ui, t!("settings.remembers_the_conversion_options_for_the"));
            ui.separator();

            heading(ui, t!("settings.ai_assistant"));
            describe(ui, t!("settings.ai_apps_that_speak_mcp_can_use_mctoolkit"));
            ai_setup(ui);
            ui.add_space(12.0);
            widgets::toggle_bold(ui, &mut settings.mcp_live, t!("settings.let_ai_work_in_this_window"));
            describe(ui, t!("settings.the_ai_opens_and_edits_worlds_here"));
            ui.separator();

            // (Long, so folded away until wanted.)
            egui::CollapsingHeader::new(RichText::new(t!("settings.keyboard_shortcuts")).font(theme::bold(26.0)).color(theme::strong())).id_salt("settings-keys").show(ui, |ui| {
                crate::keys::settings_ui(ui, &mut settings.keys);
            });
            ui.separator();

            heading(ui, t!("settings.community"));
            describe(ui, t!("settings.ask_questions_share_worlds_and_report"));
            if widgets::button(ui, None, t!("settings.join_the_community"), 0.0, true).clicked() {
                widgets::open_discord(ui);
            }
            ui.add_space(16.0);
            ui.separator();
            ui.add_space(20.0);
            licenses(ui);
            ui.add_space(30.0);
        });
    });
    let changed = *settings != before;
    if changed {
        settings.save();
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seasonal_themes_are_on_until_turned_off_and_stay_as_set() {
        assert!(Settings::default().seasonal);
        // A file from before there were any, and one with nonsense in its place: on.
        assert!(Settings::read(&json!({"theme": 1, "reduce_motion": true})).seasonal);
        assert!(Settings::read(&json!({"seasonal": "no"})).seasonal);
        assert!(!Settings::read(&json!({"seasonal": false})).seasonal);
        // What is saved is read back as it was, this and the rest.
        for seasonal in [false, true] {
            let set = Settings { seasonal, theme: 2, reduce_motion: true, window: Some([1.0, 2.0, 900.0, 600.0]), keys: vec![("tool_fill".into(), "G".into())], ..Settings::default() };
            assert_eq!(Settings::read(&set.json()), set);
        }
    }
}
