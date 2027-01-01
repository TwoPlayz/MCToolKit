//! The Converter page: INPUT -> OUTPUT -> OPTIONS -> CONVERT -> SAVE.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use eframe::egui::{self, Align2, Color32, Rect, RichText, Sense, Ui, Vec2, pos2, vec2};
use mctk_convert::route::{self, fmt_int, world_name, world_thumbnail};
use mctk_convert::{ConvertOptions, Progress};
pub(crate) use mctk_convert::route::{default_png, default_ps3_icon, read_case_insensitive};
#[cfg(test)]
use mctk_convert::route::utc_stamp;
use mctk_registry::Registry;
use mctk_replace::{Choice, Plan, ReplacementMap};

use crate::editor::edition_chooser;
use crate::icons::{self, Icon};
use crate::jobs::Job;
use crate::settings::Settings;
use crate::theme;
use crate::widgets;
use crate::workspace::copy_dir;
use crate::world_picker::UiEdition;

/// A card of `size` centerd in the page, never starting above it. The card is as tall as its
/// content turned out to be last time (`ConverterPage::ui` measures it), if that is more than
/// `size`, so a card taller than expected is still centerd and not pushed off the bottom.
fn centered(ui: &Ui, size: Vec2) -> Rect {
    let area = ui.max_rect();
    let real: f32 = ui.ctx().data(|d| d.get_temp(egui::Id::new("converter-real-height"))).unwrap_or(0.0);
    let mut r = Rect::from_center_size(area.center(), vec2(size.x, size.y.max(real)));
    if r.top() < area.top() {
        r = r.translate(vec2(0.0, area.top() - r.top()));
    }
    // Where the card starts, so its own height is measured (not the room above it as well,
    // which made every card count as tall as the page, and drawn at its top).
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("converter-card-top"), r.top()));
    r
}

fn steps() -> [&'static str; 5] {
    [t!("converter.input"), t!("converter.output"), t!("converter.options"), t!("converter.convert"), t!("converter.save")]
}
/// Java to Java adds a step where the user reviews what the target version cannot hold.
fn steps_java() -> [&'static str; 6] {
    [t!("converter.input"), t!("converter.output"), t!("converter.options"), t!("converter.replace"), t!("converter.convert"), t!("converter.save")]
}

/// A dimension's chunks, for the conversion's picture: being read, read, or not readable.
enum Footprint {
    Reading(Job<Vec<(i32, i32)>>),
    Ready(Arc<Vec<(i32, i32)>>),
    Failed,
}

/// What the REPLACE step scanned: the plan and the registry its block search runs on.
struct Scanned {
    plan: Plan,
    registry: Registry,
}

/// Whether the banner under the stepper (the "early and untested" notice, or another message to
/// give in future) is shown.
const SHOW_BANNER: bool = false;

/// Which Bedrock version the version list has chosen (an index into the built-in versions, newest first).
static BEDROCK_INDEX: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub struct ConverterPage {
    step: usize,
    pub input: Option<(PathBuf, UiEdition)>,
    output: Option<UiEdition>,
    /// Index into the built-in Java versions chosen as the output.
    java_version: usize,
    /// The scan of the input world against the chosen Java version, and its background job.
    scanned: Option<Scanned>,
    scan_job: Option<Job<Scanned>>,
    scan_error: Option<String>,
    /// What the scan was made for, so it is redone when either changes.
    scan_for: Option<(PathBuf, usize, u8, String)>,
    /// Search text of the open replacement picker.
    search: String,
    dims: [bool; 3],
    skip_partial: bool,
    /// The Java account's UUID as typed, for Bedrock worlds converted to Java.
    java_uuid: String,
    tiles: bool,
    mobs: bool,
    ticks: bool,
    older_chunks: bool,
    depth: usize,
    game_mode: usize,
    difficulty: usize,
    center: (f64, f64),
    center_spawn: bool,
    progress: Option<Arc<Progress>>,
    job: Option<Job<String>>,
    started: Option<Instant>,
    elapsed: f64,
    out_dir: Option<PathBuf>,
    result: Option<Result<String, String>>,
    /// Room each step needed last time beyond its nominal card (see `ui`), so a step whose
    /// content grew (a long list of notes) is scaled to fit.
    real_height: [f32; 6],
    /// How wide the step cards are (wider in a wide window, so their text can be bigger without
    /// making them taller), and the height a step has before it scrolls.
    card_w: f32,
    room_h: f32,
    /// The height the REPLACE step's list was given last time (the rest of its card is what the
    /// card measured beyond it).
    replace_list_h: Option<f32>,
    replace_card_h: f32,
    /// The same for the Convert step's list of what was left out.
    notes_h: Option<f32>,
    convert_card_h: f32,
    /// The world's chunks by dimension, for the conversion's picture (see ootprint).
    footprints: std::collections::HashMap<String, Footprint>,
    /// For development: start the conversion as soon as the Convert step shows.
    dev_start: bool,
    /// The conversion's picture, as a texture (see chunk_preview::image).
    preview_tex: Option<egui::TextureHandle>,
    /// What that picture was last made of (the dimension, where its chunks start, how many are converted and how many
    /// there are, whether it was converting, and the color), and when.
    preview_of: Option<((String, usize, usize, Option<usize>, bool, Color32), Instant)>,
    /// What the finished conversion was made from and for (see `choice_key`).
    converted_for: Option<String>,
    /// When the world being converted last changed on disk (checked now and then), so a result made
    /// from it before is not taken for the world as it is.
    /// The Save dialog of a PlayStation 3 world, while it is open.
    ps3_dialog: Option<crate::ps3_save::Ps3Dialog>,
    xbox_dialog: Option<crate::xbox_save::XboxDialog>,
    bedrock_dialog: Option<crate::bedrock_save::BedrockDialog>,
    wiiu_dialog: Option<crate::wiiu_save::WiiUDialog>,
    /// A world being sent to a Wii U.
    wiiu_send: Option<Job<String>>,
    /// The dialog for choosing what a block becomes, while it is open.
    replace_dialog: Option<ReplaceDialog>,
    /// How far the REPLACE list is scrolled (kept here, so the wheel works in the scaled page).
    replace_scroll: f32,
    /// The same for the Convert step's list of what was left out.
    notes_scroll: f32,
    /// The converted world has been saved (the Save step shows its tick).
    saved: bool,
    /// The first dimension converted, as the picture shows it once the conversion is done.
    pic_first: Option<(String, Vec<(i32, i32)>)>,
    source_stamp: Option<(PathBuf, std::time::SystemTime)>,
    stamp_checked: Option<Instant>,
    pub status: String,
}

/// What would be lost if the app were closed now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    /// A world is being converted.
    Converting,
    /// The converted world has not been saved.
    NotSaved,
    /// It is being sent to a Wii U.
    Sending,
}

pub enum ConverterRequest {
    None,
    PickWorld(UiEdition),
}

impl ConverterPage {
    pub fn new(settings: &Settings) -> Self {
        let c = if settings.remember_conversion_options {
            settings.conversion
        } else {
            Settings::default().conversion
        };
        ConverterPage {
            step: 0,
            input: None,
            output: None,
            java_version: 0,
            scanned: None,
            scan_job: None,
            scan_error: None,
            scan_for: None,
            search: String::new(),
            dims: [c[0] != 0, c[1] != 0, c[2] != 0],
            skip_partial: c[3] != 0,
            java_uuid: String::new(),
            tiles: true,
            mobs: true,
            ticks: true,
            older_chunks: true,
            depth: 0,
            game_mode: c[4].clamp(0, 3) as usize,
            difficulty: c[5].clamp(0, 4) as usize,
            center: (0.0, 0.0),
            center_spawn: false,
            progress: None,
            job: None,
            started: None,
            elapsed: 0.0,
            out_dir: None,
            result: None,
            real_height: [0.0; 6],
            card_w: 680.0,
            room_h: 470.0,
            replace_list_h: None,
            replace_card_h: 0.0,
            notes_h: None,
            convert_card_h: 0.0,
            footprints: Default::default(),
            dev_start: false,
            preview_tex: None,
            preview_of: None,
            converted_for: None,
            ps3_dialog: None,
            xbox_dialog: None,
            bedrock_dialog: None,
            wiiu_dialog: None,
            wiiu_send: None,
            replace_dialog: None,
            replace_scroll: 0.0,
            notes_scroll: 0.0,
            saved: false,
            pic_first: None,
            source_stamp: None,
            stamp_checked: None,
            status: String::new(),
        }
    }

    /// The world, edition and version a conversion is made from and for.
    fn choice_key(&self) -> String {
        format!(
            "{:?}|{:?}|{}|{}",
            self.input,
            self.output,
            self.java_version,
            BEDROCK_INDEX.load(std::sync::atomic::Ordering::Relaxed)
        )
    }

    /// For development: a Java world to convert to an older Java version, at its REPLACE step.
    pub fn dev_replace(&mut self, path: PathBuf, version: &str, step: usize) {
        self.input = Some((path, UiEdition::Java));
        self.output = Some(UiEdition::Java);
        self.java_version = Self::java_versions().iter().position(|v| *v == version).unwrap_or(0);
        self.step = step;
        // 6: the Convert step, started at once (a real conversion, to watch its picture).
        if step == 6 {
            self.step = 4;
            self.dev_start = true;
            return;
        }
        // The Save step: a finished conversion with a list of what was left out (a sample).
        if step >= 5 {
            let mut text = "4830".to_string();
            for (n, what) in [(3613, "partially generated chunks"), (73, "entities: minecraft:item"), (66, "entities: minecraft:falling_block"), (49, "block entities: minecraft:potent_sulfur"), (6, "block entities: minecraft:creaking_heart"), (4, "entities: minecraft:marker"), (2, "block entities: minecraft:test_block")] {
                text.push_str(&format!("\n{n}\u{d7} left out: {what}"));
            }
            self.result = Some(Ok(text));
            self.converted_for = Some(self.choice_key());
        }
    }

    /// For screenshots (developer builds): a finished conversion's Save step with the save dialog
    /// of `edition` open.
    #[cfg(debug_assertions)]
    pub fn dev_save(&mut self, path: PathBuf, edition: UiEdition, settings: &Settings) {
        let name = world_name(&path);
        self.input = Some((path, UiEdition::Java));
        self.output = Some(edition);
        self.step = self.convert_idx() + 1;
        self.result = Some(Ok("4830".to_string()));
        self.converted_for = Some(self.choice_key());
        match edition {
            UiEdition::Ps3 => self.ps3_dialog = Some(crate::ps3_save::Ps3Dialog::new(name)),
            UiEdition::WiiU => self.wiiu_dialog = Some(crate::wiiu_save::WiiUDialog::new(name, settings.wiiu_ip.clone())),
            UiEdition::Xbox360 => {
                let mut dialog = crate::xbox_save::XboxDialog::new(name, None, &settings.xbox_worlds);
                // (The package, with what it asks for.)
                dialog.bin = true;
                self.xbox_dialog = Some(dialog);
            }
            _ => self.bedrock_dialog = Some(crate::bedrock_save::BedrockDialog::converted(name)),
        }
    }

    /// Notices when the world to convert was changed (saved in the NBT editor, played in the game)
    /// after a conversion or a scan of it: they are forgotten, so the next one is of the world as
    /// it is now.
    fn watch_source(&mut self) {
        let Some((path, _)) = self.input.clone() else {
            self.source_stamp = None;
            return;
        };
        if self.job.is_some() || self.wiiu_send.is_some() || self.stamp_checked.is_some_and(|t| t.elapsed().as_secs_f32() < 1.0) {
            return;
        }
        self.stamp_checked = Some(Instant::now());
        let Some(now) = crate::cleanup::newest(&path) else { return };
        match &self.source_stamp {
            Some((p, then)) if *p == path && *then != now => {
                self.result = None;
                self.progress = None;
                self.elapsed = 0.0;
                self.converted_for = None;
                self.real_height = [0.0; 6];
                self.scanned = None;
                self.scan_for = None;
                self.scan_error = None;
                self.status = t!("converter.the_world_changed_since_it_was_last").into();
            }
            _ => {}
        }
        self.source_stamp = Some((path, now));
    }

    /// Whether a conversion is running.
    pub fn converting(&self) -> bool {
        self.job.is_some()
    }

    /// What closing the app would stop or lose, if anything.
    pub fn busy(&self) -> Option<Busy> {
        if self.wiiu_send.is_some() {
            Some(Busy::Sending)
        } else if self.job.is_some() {
            Some(Busy::Converting)
        } else {
            (matches!(self.result, Some(Ok(_))) && !self.saved).then_some(Busy::NotSaved)
        }
    }

    /// What the app's sudden end does to that, as a text.
    pub fn cut_off(&self) -> Option<String> {
        Some(match self.busy()? {
            Busy::Converting => t!("converter.leave_converting_text").into(),
            Busy::Sending => t!("converter.leave_sending_text").into(),
            Busy::NotSaved => t!("converter.leave_not_saved_folder", value = self.out_dir.as_deref()?.display()),
        })
    }

    /// Takes in what is done of the work in the background. To be called every frame, also of those that do not show the page.
    pub fn poll(&mut self) {
        if let Some(r) = self.job.as_ref().and_then(Job::take) {
            self.job = None;
            self.elapsed = self.started.map_or(0.0, |s| s.elapsed().as_secs_f64());
            if r.is_ok() {
                self.step = self.convert_idx() + 1;
            }
            self.result = Some(r);
        }
        if let Some(r) = self.wiiu_send.as_ref().and_then(Job::take) {
            self.wiiu_send = None;
            match r {
                Ok(at) => {
                    self.saved = matches!(self.result, Some(Ok(_)));
                    self.status = t!("wiiu_save.sent", value = at);
                }
                Err(e) => self.status = e,
            }
            crate::jobs::finished();
        }
    }

    /// Lets go of the world: back to choosing one. Not while it is being converted, or sent to a Wii U (which reads it from where
    /// it was converted to).
    pub fn reset(&mut self) -> bool {
        if self.job.is_some() || self.wiiu_send.is_some() {
            return false;
        }
        self.step = 0;
        self.input = None;
        self.output = None;
        self.result = None;
        self.progress = None;
        self.scanned = None;
        self.scan_for = None;
        self.scan_error = None;
        self.converted_for = None;
        self.saved = false;
        self.pic_first = None;
        self.real_height = [0.0; 6];
        true
    }

    pub fn set_input(&mut self, path: PathBuf, edition: UiEdition) {
        crate::workspace::db_back(&path);
        self.input = Some((path, edition));
        self.output = None;
        self.step = 1;
    }

    /// Java to Java: the one route with a REPLACE step and a choice of output version.
    #[cfg(test)]
    fn java_to_java(&self) -> bool {
        self.input.as_ref().map(|i| i.1) == Some(UiEdition::Java) && self.output == Some(UiEdition::Java)
    }

    /// Java worlds converted to Java or Bedrock, and Bedrock worlds converted to Java, get a
    /// REPLACE step for what the target cannot hold.
    fn has_replace_step(&self) -> bool {
        // Bedrock worlds go through a Java world to a Bedrock version or a console game, and
        // what that one cannot hold is chosen against the Java world. (The step is in the
        // stepper from the start, before an output is chosen.)
        matches!(self.input.as_ref().map(|i| i.1), Some(UiEdition::Java | UiEdition::Bedrock))
    }

    /// The console game version the writer produces saves for.
    fn console_version() -> &'static str {
    t!("converter.tu73_latest")
}

    /// The Bedrock version chosen in the version list (0 is the newest).
    fn bedrock_version() -> &'static str {
        let v = mctk_registry::builtin::bedrock_versions();
        v[BEDROCK_INDEX.load(std::sync::atomic::Ordering::Relaxed).min(v.len() - 1)]
    }

    /// Index of the CONVERT step; SAVE follows it.
    fn convert_idx(&self) -> usize {
        if self.has_replace_step() { 4 } else { 3 }
    }

    fn java_versions() -> Vec<&'static str> {
        mctk_registry::builtin::java_versions()
    }

    fn java_version_name(&self) -> &'static str {
        let v = Self::java_versions();
        v[self.java_version.min(v.len() - 1)]
    }

    /// Label under the output tile: the chosen Java version, or the newest Bedrock one.
    fn version_label(&self, edition: UiEdition) -> String {
        match edition {
            UiEdition::Java if self.java_version == 0 => t!("converter.latest", value = self.java_version_name()),
            UiEdition::Java => self.java_version_name().to_string(),
            UiEdition::Bedrock if BEDROCK_INDEX.load(std::sync::atomic::Ordering::Relaxed) == 0 => t!("converter.latest", value = Self::bedrock_version()),
            UiEdition::Bedrock => Self::bedrock_version().to_string(),
            _ => Self::console_version().to_string(),
        }
    }

    /// Output editions this build can write. Any input reaches Java or Bedrock: a route with no
    /// direct converter goes through a temporary Java world on the way (see `start`), console saves included.
    fn supported(&self, _out: UiEdition) -> bool {
        self.input.is_some()
    }

    fn options(&self) -> ConvertOptions {
        let mut offset = (0, 0);
        if let Some((path, ed)) = &self.input {
            let (cx, cz) = if self.center_spawn {
                route::spawn_of(path, kind(*ed)).unwrap_or((0, 0))
            } else {
                (self.center.0 as i32, self.center.1 as i32)
            };
            offset = (-(cx.div_euclid(16)), -(cz.div_euclid(16)));
        }
        ConvertOptions {
            overworld: self.dims[0],
            nether: self.dims[1],
            the_end: self.dims[2],
            skip_partial_chunks: self.skip_partial,
            tile_entities: self.tiles,
            entities: self.mobs,
            ticks: self.ticks,
            older_chunks: self.older_chunks,
            depth: match self.depth {
                1 => mctk_convert::depth::DepthMode::Clip,
                2 => mctk_convert::depth::DepthMode::Raise,
                _ => mctk_convert::depth::DepthMode::ClipBedrock,
            },
            game_mode: self.game_mode.checked_sub(1).map(|g| g as i32),
            difficulty: self.difficulty.checked_sub(1).map(|d| d as i32),
            offset,
            // The console version offered (the latest game) is the current save format, in the
            // classic 54-chunk world.
            console_format: mctk_convert::ConsoleFormat::Current,
            classic_world_size: true,
            java_account: mctk_convert::parse_uuid(&self.java_uuid),
            console_accounts: None,
        }
    }

    fn start(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        let Some((src, ed)) = self.input.clone() else {
            return;
        };
        let Some(out_ed) = self.output else { return };
        // (The last one is still being sent, out of the folder that is removed below.)
        if self.wiiu_send.is_some() {
            self.status = t!("wiiu_save.sending").into();
            return;
        }
        let name = route::display_name(&src);
        // The last conversion (not saved, or it would have been looked at by now) is replaced.
        if let Some(old) = self.out_dir.take() {
            let _ = std::fs::remove_dir_all(old);
        }
        let out = match settings.new_workspace("CONVERTER", &name) {
            Ok(p) => p,
            Err(e) => {
                self.status = t!("converter.could_not_create_the_working_folder", e = e);
                return;
            }
        };
        if settings.remember_conversion_options {
            settings.conversion = [
                self.dims[0] as i64,
                self.dims[1] as i64,
                self.dims[2] as i64,
                self.skip_partial as i64,
                self.game_mode as i64,
                self.difficulty as i64,
            ];
            settings.save();
        }
        let options = self.options();
        let progress = Arc::new(Progress::default());
        let p = Arc::clone(&progress);
        let target = out.clone();
        let java_version = self.java_version_name();
        let replacements =self.scanned.as_ref().map(|s| s.plan.to_map()).unwrap_or_default();
        // The user's saves of the console converted to, for the account a player file is named after.
        let accounts = match out_ed {
            UiEdition::Xbox360 => &settings.xbox_worlds,
            UiEdition::Ps3 => &settings.ps3_worlds,
            UiEdition::WiiU => &settings.wiiu_worlds,
            _ => "",
        };
        let mut accounts = Some(PathBuf::from(accounts)).filter(|p| p.is_dir());
        if out_ed == UiEdition::Xbox360 && accounts.is_none() {
            accounts = crate::xbox_save::xenia_accounts(&settings.xenia_dir);
        }
        self.job = Some(Job::spawn_notifying(t!("converter.converting"), ctx, move || {
            route_job(ed, out_ed, &src, &target, java_version, &replacements, &options, accounts.as_deref(), &p)
        }));
        self.converted_for = Some(self.choice_key());
        self.progress = Some(progress);
        self.saved = false;
        self.pic_first = None;
        self.started = Some(Instant::now());
        self.out_dir = Some(out);
        self.result = None;
    }

    pub fn ui(&mut self, ui: &mut Ui, settings: &mut Settings) -> ConverterRequest {
        let mut request = ConverterRequest::None;
        if let Some(r) = self.scan_job.as_ref().and_then(Job::take) {
            self.scan_job = None;
            match r {
                Ok(s) => self.scanned = Some(s),
                Err(e) => self.scan_error = Some(e),
            }
        }
        // The REPLACE step needs a scan of this world against this version.
        if self.has_replace_step() && self.step == 3 {
            self.ensure_scan(ui.ctx());
        }
        // (Only as the user does something or comes back to the window. Frames are drawn all the time while snow falls behind
        // the page, and going through a big world's files again and again for those would hold the window up.)
        if ui.input(|i| !i.events.is_empty()) {
            self.watch_source();
        }
        // A finished conversion stays while the user looks back at the steps. It is forgotten when
        // they choose another world to convert, or another edition or version to convert to.
        if self.job.is_none() && self.result.is_some() && self.converted_for.as_deref() != Some(self.choice_key().as_str()) {
            self.result = None;
            self.progress = None;
            self.elapsed = 0.0;
            self.converted_for = None;
            self.real_height = [0.0; 6];
        }
        let full = ui.max_rect();
        // A short window scales the stepper and the banner down.
        let k = (full.height() / 640.0).clamp(0.6, 1.0);
        // Stepper band.
        let band = Rect::from_min_size(full.min, vec2(full.width(), 112.0 * k));
        ui.painter().rect_filled(band, 0.0, theme::card());
        ui.painter().line_segment(
            [band.left_bottom(), band.right_bottom()],
            egui::Stroke::new(1.0_f32, theme::border()),
        );
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(band.shrink2(vec2(0.0, 8.0 * k))));
        let reachable = match (&self.input, &self.output) {
            (None, _) => 0,
            (Some(_), None) => 1,
            (Some(_), Some(_)) if self.step >= 3 => self.step,
            _ => 2,
        };
        let running = self.job.is_some();
        let convert_idx = self.convert_idx();
        // The REPLACE step is shown from the start (every input but a console save has one).
        let input_ed = self.input.as_ref().map(|i| i.1);
        let labels: &[&str] = if matches!(input_ed, None | Some(UiEdition::Java | UiEdition::Bedrock)) { &steps_java() } else { &steps() };
        // Once the conversion has started the steps before it are closed (Start Over begins again).
        let locked = running || matches!(self.result, Some(Ok(_)));
        // On the Save step the Convert step is closed too.
        let lowest = if !locked {
            0
        } else if self.step > convert_idx {
            convert_idx + 1
        } else {
            convert_idx
        };
        // Once the world is saved every step shows its tick, the Save step's too.
        let shown = if self.saved { labels.len() } else { self.step };
        if let Some(s) = widgets::stepper(
            &mut child,
            labels,
            shown,
            lowest,
            if running { self.step } else { reachable.min(convert_idx) },
            k,
        ) {
            self.step = s;
        }
        let arrow = |ui: &mut Ui, x: f32, icon: Icon, id: &str| -> bool {
            let r = Rect::from_center_size(pos2(x, band.top() + 60.0 * k), Vec2::splat(28.0 * k));
            let resp = ui.interact(r, ui.id().with(id), Sense::click());
            if resp.hovered() {
                ui.painter()
                    .rect_filled(r, theme::radius(4), theme::wash(28));
            }
            icons::paint(
                ui.painter(),
                r.shrink(6.0 * k),
                icon,
                if resp.hovered() {
                    theme::strong()
                } else {
                    theme::text_muted()
                },
            );
            resp.clicked()
        };
        let cx = band.center().x;
        // Beyond the first and last step buttons, whatever the number of steps.
        let reach = (60.0 * (labels.len() - 1) as f32 + 48.0) * k;
        if self.step > lowest
            && !running
            && self.step <= convert_idx
            && arrow(ui, cx - reach, Icon::ChevronLeft, "back")
        {
            self.step -= 1;
        }
        if self.step < reachable.min(convert_idx)
            && !running
            && arrow(ui, cx + reach, Icon::ChevronRight, "fwd")
        {
            self.step += 1;
        }
        // Conversion is new and has not been tried in the games yet. The banner sits in its
        // own strip under the stepper, so it never covers the step's content.
        let text = t!("converter.early_and_untested_world_conversion_has");
        let font = theme::regular(13.0 * k);
        let invite = vec2(150.0, 26.0) * k;
        let margin = 16.0 * k;
        // The banner spans the page between equal margins; the text wraps inside it and the
        // button always sits centerd underneath, so nothing jumps while the window resizes.
        let width = (full.width() - 2.0 * margin).max(200.0);
        let galley = ui
            .painter()
            .layout(text.into(), font, theme::YELLOW, width - 28.0 * k);
        // (Hidden, it takes no room: the content starts right under the stepper.)
        let banner_h = if SHOW_BANNER { galley.size().y + invite.y + 36.0 * k } else { 0.0 };
        let banner = Rect::from_min_size(pos2(full.center().x - width / 2.0, band.bottom() + margin), vec2(width, banner_h));
        // The same margin all round: below the banner and under the content.
        let body = Rect::from_min_max(
            pos2(full.left(), banner.bottom() + margin),
            pos2(full.right(), full.bottom() - margin),
        );
        // A step taller than the window scrolls instead of being cut off.
        let need: f32 = match self.step {
            0 => 0.0,
            1 => 300.0,
            2 => 396.0,
            // (Its list gives up height to fit: at the least, the list's shortest.)
            3 if self.has_replace_step() => 470.0 - 262.0 + 60.0,
            _ if self.job.is_some() || self.result.is_some() => 420.0,
            _ => 278.0,
        };
        // A step that does not fit the window is scaled down to fit (to 55% at the most; below
        // that it scrolls). It is drawn in a layer of its own that carries the scale, so
        // everything in it, and the drop-downs hung from it, shrink together.
        // The card is as tall as it came out last time, if that is more than the table says.
        let real = self.real_height[self.step.min(5)];
        let need = if need > 0.0 { need.max(real) } else { need };
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("converter-real-height"), real));
        let scale = if need > 0.0 {
            // Scaled down to fit the window (never so small it cannot be read); what still does not fit scrolls.
            (body.height() / need).min(body.width() / 720.0).clamp(0.6, 1.0)
        } else {
            1.0
        };
        let transform = egui::emath::TSTransform::new(body.min.to_vec2(), scale);
        let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::new("converter-step"));
        let ctx = ui.ctx().clone();
        ctx.set_transform_layer(layer, transform);
        widgets::set_page_transform(&ctx, Some(transform));
        let inner = Rect::from_min_size(egui::Pos2::ZERO, body.size() / scale);
        // How wide the cards are follows the window's width only, not how tall it is (a short
        // window scales the page down, which would widen them).
        // The card is as wide on the screen as the window's width alone makes it: when the page is
        // scaled down to the height, it is made that much wider in the page's own units.
        let width_scale = (body.width() / 720.0).clamp(0.6, 1.0);
        let on_screen = (body.width() / width_scale - 48.0).clamp(680.0, 980.0) * width_scale;
        self.card_w = (on_screen / scale).min(inner.width() - 8.0).max(680.0);
        self.room_h = inner.height();
        let mut measured: Option<(usize, f32)> = None;
        // Each step fades and rises into place (the page is a layer of its own).
        let arriving = crate::motion::enter(&ctx, egui::Id::new("converter-enter"), self.step);
        egui::Area::new(egui::Id::new("converter-step"))
            .order(egui::Order::Middle)
            .fixed_pos(egui::Pos2::ZERO)
            .constrain(false)
            .movable(false)
            .show(&ctx, |ui| {
                ui.set_clip_rect(inner);
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner.translate(crate::motion::rise(arriving))));
                child.set_clip_rect(inner);
                child.multiply_opacity(arriving);
                // A step taller than the window scrolls; its bar is always in view then, so a card
                // that runs past the bottom is seen to continue.
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .show(&mut child, |ui| {
                        let (area, _) = ui.allocate_exact_size(
                            vec2(inner.width(), inner.height().max(need)),
                            Sense::hover(),
                        );
                        let mut page = ui.new_child(egui::UiBuilder::new().max_rect(area));
                        let step = self.step;
                        match self.step {
                            0 => {
                                if let Some(e) =
                                    edition_chooser(&mut page, t!("converter.select_a_world_to_convert"), None)
                                {
                                    request = ConverterRequest::PickWorld(e);
                                }
                            }
                            1 => self.output_step(&mut page),
                            2 => self.options_step(&mut page),
                            3 if self.has_replace_step() => self.replace_step(&mut page),
                            _ => self.convert_step(&mut page, settings),
                        }
                        // The card's own height: from where it starts (see `centered`) down.
                        let top: Option<f32> = page.ctx().data(|d| d.get_temp(egui::Id::new("converter-card-top")));
                        let from = top.unwrap_or(page.min_rect().top()).max(page.min_rect().top());
                        measured = Some((step, page.min_rect().bottom() - from));
                        page.ctx().data_mut(|d| d.remove::<f32>(egui::Id::new("converter-card-top")));
                    });
            });
        widgets::set_page_transform(&ctx, None);
        // (Outside the scaled page, or its drop-down lists would be placed as if it were scaled.)
        self.ps3_dialog_ui(&ctx, settings);
        self.xbox_dialog_ui(&ctx, settings);
        self.bedrock_dialog_ui(&ctx, settings);
        self.wiiu_dialog_ui(&ctx, settings);
        self.replace_dialog_ui(&ctx);
        if let Some((step, height)) = measured {
            self.real_height[step.min(5)] = height;
        }
        if !SHOW_BANNER {
            return request;
        }
        ui.painter().rect_filled(banner, 6.0, theme::card());
        ui.painter().rect_stroke(
            banner,
            6.0,
            egui::Stroke::new(1.0_f32, theme::YELLOW),
            egui::StrokeKind::Inside,
        );
        ui.painter().galley(
            pos2(banner.left() + 14.0 * k, banner.top() + 12.0 * k),
            galley,
            theme::YELLOW,
        );
        let button = Rect::from_center_size(
            pos2(banner.center().x, banner.bottom() - 12.0 * k - invite.y / 2.0),
            invite,
        );
        let resp = ui
            .interact(button, ui.id().with("discord"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(t!("converter.join_the_mctoolkit_discord_to_report"));
        ui.painter().rect_filled(
            button,
            theme::radius(4),
            if resp.hovered() { theme::button_hover() } else { theme::button() },
        );
        ui.painter().text(
            button.center(),
            Align2::CENTER_CENTER,
            t!("converter.report_on_discord"),
            theme::regular(13.0 * k),
            theme::text(),
        );
        if resp.clicked() {
            widgets::open_discord(ui);
        }
        request
    }

    /// Starts scanning the input world against the chosen Java version, unless that scan is
    /// already done or running.
    fn ensure_scan(&mut self, ctx: &egui::Context) {
        let Some((src, _)) = self.input.clone() else {
            return;
        };
        // 0: Java to Java, 1: Java to Bedrock, 2: Bedrock to Java.
        // 3: Java to a console game.
        // 4: Bedrock to Bedrock and 5: Bedrock to a console game, which are scanned in the Java
        // world the conversion goes through.
        let mode: u8 = match (self.input.as_ref().map(|i| i.1), self.output) {
            (Some(UiEdition::Bedrock), Some(UiEdition::Bedrock)) => 4,
            (Some(UiEdition::Bedrock), Some(UiEdition::Xbox360 | UiEdition::Ps3 | UiEdition::WiiU)) => 5,
            (Some(UiEdition::Bedrock), _) => 2,
            (_, Some(UiEdition::Bedrock)) => 1,
            (_, Some(UiEdition::Xbox360 | UiEdition::Ps3 | UiEdition::WiiU)) => 3,
            _ => 0,
        };
        // A console save holds only the classic 54-chunk world (moved to the new center, in the
        // dimensions chosen), so only those chunks are scanned: what lies beyond is left out.
        let options = self.options();
        let console = matches!(mode, 3 | 5);
        // A Bedrock world that goes through Java is scanned as these options convert it.
        let area = match mode {
            4 | 5 => format!("{options:?}"),
            _ if console => format!("{:?}{:?}", options.offset, self.dims),
            _ => String::new(),
        };
        let key = (src.clone(), self.java_version + 1000 * BEDROCK_INDEX.load(std::sync::atomic::Ordering::Relaxed), mode, area);
        if self.scan_for.as_ref() == Some(&key) {
            return;
        }
        self.scan_for = Some(key);
        self.scanned = None;
        self.scan_error = None;
        let (Some(from), Some(to)) = (self.input.as_ref().map(|i| i.1), self.output.or(Some(UiEdition::Java))) else { return };
        let version = self.java_version_name();
        self.scan_job = Some(Job::spawn(t!("converter.scanning"), ctx, move || {
            let found = route::replace_plan(kind(from), kind(to), &src, version, Self::bedrock_version(), &options)?;
            found.map(|(plan, registry)| Scanned { plan, registry }).ok_or_else(|| t!("converter.nothing_to_replace_in_a_console_save").into())
        }));
    }

    /// The REPLACE step: every block the output version cannot hold, each with a suggested
    /// replacement the user can change.
    fn replace_step(&mut self, ui: &mut Ui) {
        let card = vec2(self.card_w, 470.0);
        let rect = centered(ui, card);
        let version: String = if self.output == Some(UiEdition::Bedrock) {
            t!("converter.bedrock", value = Self::bedrock_version())
        } else if matches!(self.output, Some(UiEdition::Xbox360 | UiEdition::Ps3 | UiEdition::WiiU)) {
            t!("converter.the_console_game").to_string()
        } else if self.input.as_ref().map(|i| i.1) == Some(UiEdition::Bedrock) {
            Self::java_versions()[0].to_string()
        } else {
            self.java_version_name().to_string()
        };
        let ctx = ui.ctx().clone();
        let mut scanned = self.scanned.take();
        let (mut next, mut retry) = (false, false);
        let drawn = ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            widgets::card(ui, 19, |ui| {
                ui.set_width(card.x - 40.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(t!("converter.blocks_to_replace")).size(20.0).color(theme::strong()))
                });
                ui.add_space(8.0);
                match (&mut scanned, &self.scan_error) {
                    (None, Some(err)) => {
                        ui.label(RichText::new(t!("converter.scan_failed", err = err)).color(theme::YELLOW));
                        ui.add_space(12.0);
                        retry = widgets::big_button(ui, t!("converter.try_again"), vec2(160.0, 40.0)).clicked();
                    }
                    (None, None) => {
                        ui.horizontal(|ui| {
                            let (mark, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                            crate::motion::spinner(ui.painter(), mark, theme::text_muted());
                            ui.label(
                                RichText::new(t!("converter.scanning_the_world_for_blocks_cannot_hold", version = version))
                                    .color(theme::text_muted()),
                            );
                        });
                        crate::motion::go_on(&ctx, std::time::Duration::from_millis(150));
                    }
                    (Some(s), _) if s.plan.is_empty() => {
                        ui.add_space(40.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new(t!("converter.every_block_in_this_world_exists_in", version = version))
                                    .size(15.0)
                                    .color(theme::text()),
                            );
                            ui.label(RichText::new(t!("converter.nothing_needs_to_be_replaced")).color(theme::text_muted()));
                            ui.add_space(40.0);
                            next = widgets::primary(ui, t!("converter.next"), vec2(160.0, 50.0), true).clicked();
                        });
                    }
                    (Some(s), _) => {
                        let total: u64 = s.plan.groups.iter().map(|g| g.total()).sum();
                        ui.label(
                            RichText::new(t!("converter.kinds_of_blocks_blocks_dont_exist_in_as", groups = s.plan.groups.len(), value = fmt_int(total as usize), version = version))
                            .size(14.5)
                            .color(theme::text_muted()),
                        );
                        ui.add_space(8.0);
                        let Scanned { plan, .. } = s;
                        // The list takes exactly the height the rest of the card leaves in the
                        // window (as the card came out last time; it scrolls), so the card fits.
                        let rest = match self.replace_list_h {
                            Some(last) if self.replace_card_h > last => self.replace_card_h - last,
                            _ => 470.0 - 262.0,
                        };
                        let list_h = (self.room_h - rest - 12.0).clamp(60.0, 520.0).floor();
                        self.replace_list_h = Some(list_h);
                        let extra = (card.x - 680.0).max(0.0);
                        let mut scroll = self.replace_scroll;
                        let mut open: Option<usize> = None;
                        // The count column holds the longest count (a very big world's have nine digits and more),
                        // so the rows line up. Each digit is measured as "0": not every row is made to measure it.
                        let most = plan.groups.iter().map(|g| g.total()).max().unwrap_or(0);
                        let widest = fmt_int(most as usize).replace(|c: char| c.is_ascii_digit(), "0");
                        let count_w = widgets::text_width(ui, &widest, &theme::regular(15.0)).ceil().max(80.0);
                        // Only the rows in view are made (each has two pictures to look up and lay out: with hundreds of kinds of blocks,
                        // making them all at once froze the window when the scan finished). Rows are about the same height; it is measured.
                        let (seen_at, n_groups) = (scroll, plan.groups.len());
                        let row_h_id = egui::Id::new("replace-row-height");
                        let row_h: f32 = ui.ctx().data(|d| d.get_temp(row_h_id)).unwrap_or(36.0);
                        let first = ((seen_at / row_h) as usize).saturating_sub(2).min(n_groups);
                        let last = (((seen_at + list_h) / row_h).ceil() as usize + 2).min(n_groups);
                        widgets::scroll_list(ui, "replace-list", list_h, &mut scroll, |ui| {
                            let gap = ui.spacing().item_spacing.y;
                            if first > 0 {
                                ui.add_space((first as f32 * row_h - gap).max(0.0));
                            }
                            let mut tops: Vec<f32> = Vec::new();
                            for i in first..last {
                                tops.push(ui.cursor().top());
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let g = &plan.groups[i];
                                    let name = g.name.trim_start_matches("minecraft:").to_string();
                                    let count = fmt_int(g.total() as usize);
                                    let font = theme::regular(15.0);
                                    let shown = widgets::elide(ui, &name, &font, 190.0 + extra * 0.5);
                                    block_icon(ui, &RowIcon::Block(g.name.clone()), 26.0);
                                    ui.add_sized(
                                        [count_w, 28.0],
                                        egui::Label::new(RichText::new(count).font(font.clone()).color(theme::text_muted())),
                                    );
                                    ui.add_sized(
                                        [190.0 + extra * 0.5, 28.0],
                                        egui::Label::new(RichText::new(shown).font(font).color(theme::text())),
                                    );
                                    ui.label(RichText::new("\u{2192}").color(theme::text_dim()));
                                    // What it becomes: its picture, and the button that opens the choice.
                                    let (icon, label) = match &g.choice {
                                        Choice::Suggested => match suggested_block(g) {
                                            Some(b) => (RowIcon::Block(b.clone()), b.trim_start_matches("minecraft:").to_string()),
                                            None => (RowIcon::Glyph(Icon::Trash), t!("common.remove").to_string()),
                                        },
                                        Choice::Air => (RowIcon::Glyph(Icon::Trash), t!("common.remove").into()),
                                        Choice::Keep => (RowIcon::Block(g.name.clone()), t!("converter.keep_as_is").into()),
                                        Choice::Block(b) => (RowIcon::Block(b.clone()), b.trim_start_matches("minecraft:").to_string()),
                                    };
                                    block_icon(ui, &icon, 26.0);
                                    let label = widgets::elide(ui, &label, &theme::regular(14.0), 175.0 + extra * 0.45);
                                    if widgets::button(ui, None, &label, 210.0 + extra * 0.45, true).clicked() {
                                        open = Some(i);
                                    }
                                });
                            }
                            if tops.len() >= 2 {
                                let measured = (tops[tops.len() - 1] - tops[0]) / (tops.len() - 1) as f32;
                                if measured > 8.0 {
                                    ui.ctx().data_mut(|d| d.insert_temp(row_h_id, measured));
                                }
                            }
                            if last < n_groups {
                                ui.add_space(((n_groups - last) as f32 * row_h - gap).max(0.0));
                            }
                        });
                        self.replace_scroll = scroll;
                        if let Some(i) = open {
                            self.search.clear();
                            self.replace_dialog = Some(ReplaceDialog { group: i, sel: plan.groups[i].choice.clone(), scroll: 0.0 });
                        }
                        ui.add_space(8.0);
                        let removed = plan.blocks_removed();
                        let line = if removed > 0 {
                            t!("converter.blocks_will_be_removed", value = fmt_int(removed as usize))
                        } else {
                            t!("converter.no_blocks_will_be_removed").to_string()
                        };
                        ui.label(RichText::new(line).size(14.0).color(theme::text_muted()));
                        ui.add_space(6.0);
                        // The choices' buttons share a row with Next, which sits at its right.
                        ui.horizontal(|ui| {
                            if widgets::button(ui, None, t!("converter.accept_all_suggestions"), 0.0, plan.changed() > 0).clicked() {
                                plan.reset();
                            }
                            if widgets::button(ui, None, t!("converter.save_choices"), 0.0, true).clicked() {
                                if let Some(path) = rfd::FileDialog::new()
                                    .add_filter(t!("converter.replacement_choices"), &["tsv"])
                                    .set_file_name("replacements.tsv")
                                    .save_file()
                                {
                                    self.status = match std::fs::write(&path, plan.to_map().to_text()) {
                                        Ok(()) => t!("converter.saved_choices_to", path = path.display()),
                                        Err(e) => t!("converter.could_not_save", e = e),
                                    };
                                }
                            }
                            if widgets::button(ui, None, t!("converter.load_choices"), 0.0, true).clicked() {
                                if let Some(path) = rfd::FileDialog::new().add_filter(t!("converter.replacement_choices"), &["tsv"]).pick_file() {
                                    self.status = match std::fs::read_to_string(&path)
                                        .map_err(|e| e.to_string())
                                        .and_then(|t| ReplacementMap::from_text(&t).map_err(|e| e.to_string()))
                                    {
                                        Ok(map) => {
                                            plan.apply_map(&map);
                                            t!("converter.loaded_choices_from", path = path.display())
                                        }
                                        Err(e) => t!("converter.could_not_load", e = e),
                                    };
                                }
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                next = widgets::primary(ui, t!("converter.next"), vec2(120.0, 36.0), true).clicked();
                            });
                        });
                    }
                }
            });
        });
        // How tall the card came out (its list's height is fitted to the window from it).
        self.replace_card_h = drawn.response.rect.height();
        self.scanned = scanned;
        if retry {
            self.scan_for = None;
        }
        if next {
            self.step = 4;
        }
    }

    /// The dialog for choosing what a kind of block becomes: the block with its picture, then the
    /// ways out (the suggestion, remove it, keep it) and every block the target has, searchable, each
    /// with its picture. Apply writes the choice; Cancel or the cross leaves it as it was.
    fn replace_dialog_ui(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.replace_dialog.take() else { return };
        let Some(Scanned { plan, registry, .. }) = self.scanned.as_mut() else { return };
        if d.group >= plan.groups.len() {
            return;
        }
        let (mut close, mut apply) = (false, false);
        let modal = crate::motion::modal(ctx, egui::Id::new("replace-dialog")).frame(
            egui::Frame::new()
                .fill(theme::card())
                .stroke(egui::Stroke::new(1.0_f32, theme::border()))
                .corner_radius(theme::radius(6)),
        );
        let width = 460.0;
        // The list of blocks takes what height the window leaves after the rest of the dialog, so
        // the dialog fits the smallest window.
        let list_h = (ctx.screen_rect().height() - 410.0).clamp(48.0, 210.0).floor();
        let g = &plan.groups[d.group];
        let suggested = suggested_block(g);
        modal.show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(6.0, 10.0);
            let (bar, _) = ui.allocate_exact_size(vec2(width, 38.0), Sense::hover());
            ui.painter().text(bar.left_center() + vec2(16.0, 0.0), Align2::LEFT_CENTER, t!("converter.replace_block"), theme::regular(16.0), theme::text());
            let cross = Rect::from_center_size(bar.right_center() - vec2(22.0, 0.0), Vec2::splat(28.0));
            if crate::editor::close_button(ui, cross, egui::Id::new("replace-close")).clicked() {
                close = true;
            }
            let inner = width - 32.0;
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    // The block being replaced.
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        block_icon(ui, &RowIcon::Block(g.name.clone()), 40.0);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(RichText::new(g.name.trim_start_matches("minecraft:")).size(18.0).color(theme::strong()));
                            ui.label(
                                RichText::new(t!("converter.blocks_in_kinds_of_state", value = fmt_int(g.total() as usize), states = g.states.len()))
                                    .size(13.0)
                                    .color(theme::text_muted()),
                            );
                        });
                    });
                    ui.label(RichText::new(t!("converter.replace_with")).size(13.0).color(theme::text_muted()));
                    let (sug_icon, sug_label) = match &suggested {
                        Some(b) => (RowIcon::Block(b.clone()), t!("converter.suggested", value = b.trim_start_matches("minecraft:"))),
                        None => (RowIcon::Glyph(Icon::Trash), t!("converter.suggested_remove").to_string()),
                    };
                    if choice_row(ui, inner, &sug_icon, &sug_label, "", d.sel == Choice::Suggested).clicked() {
                        d.sel = Choice::Suggested;
                    }
                    if choice_row(ui, inner, &RowIcon::Glyph(Icon::Trash), t!("converter.remove_leave_air"), "", d.sel == Choice::Air).clicked() {
                        d.sel = Choice::Air;
                    }
                    if choice_row(ui, inner, &RowIcon::Block(g.name.clone()), t!("converter.keep_as_is"), t!("converter.may_not_load"), d.sel == Choice::Keep).clicked() {
                        d.sel = Choice::Keep;
                    }
                    ui.add_space(2.0);
                    widgets::labeled_text(ui, t!("converter.search"), &mut self.search, 80.0, inner, t!("converter.another_block"));
                    let found = mctk_replace::candidates(registry, &self.search, 80);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    widgets::scroll_list(ui, "replace-candidates", list_h, &mut d.scroll, |ui| {
                        if found.is_empty() {
                            ui.label(RichText::new(t!("converter.no_block_matches")).size(13.5).color(theme::text_dim()));
                        }
                        for c in found {
                            let short = c.trim_start_matches("minecraft:").to_string();
                            let on = d.sel == Choice::Block(c.clone());
                            if choice_row(ui, inner - 14.0, &RowIcon::Block(c.clone()), &short, "", on).clicked() {
                                d.sel = Choice::Block(c);
                            }
                        }
                    });
                    // The two buttons side by side, centered under the list.
                    ui.horizontal(|ui| {
                        ui.add_space(((inner - 306.0) / 2.0).max(0.0));
                        if widgets::big_button(ui, t!("common.cancel"), vec2(150.0, 38.0)).clicked() {
                            close = true;
                        }
                        ui.add_space(6.0);
                        if widgets::primary(ui, t!("common.apply"), vec2(150.0, 38.0), true).clicked() {
                            apply = true;
                        }
                    });
                    ui.add_space(2.0);
                });
            });
        });
        if apply {
            plan.groups[d.group].choice = d.sel.clone();
            return;
        }
        if !close {
            self.replace_dialog = Some(d);
        }
    }

    fn output_step(&mut self, ui: &mut Ui) {
        let card = vec2(self.card_w, 300.0);
        let rect = centered(ui, card);
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            widgets::card(ui, 19, |ui| {
                ui.set_width(card.x - 40.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(t!("converter.select_an_output_version"))
                            .size(20.0)
                            .color(theme::strong()),
                    )
                });
                ui.add_space(12.0);
                // The tiles share the card's width (wider in a wide window), centered.
                let inner = card.x - 40.0;
                let n = UiEdition::ALL.len() as f32;
                let tile_w = ((inner - 10.0 * (n - 1.0)) / n).clamp(120.0, 170.0).floor();
                let row_w = tile_w * n + 10.0 * (n - 1.0);
                ui.horizontal(|ui| {
                    ui.add_space(((inner - row_w) / 2.0).max(0.0));
                    ui.spacing_mut().item_spacing.x = 10.0;
                    for e in UiEdition::ALL {
                        let ok = self.supported(e);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let resp = widgets::tile(
                                ui,
                                e.icon(),
                                e.label(),
                                vec2(tile_w, 120.0),
                                self.output == Some(e),
                                ok,
                                true,
                            );
                            let resp = if ok {
                                resp
                            } else {
                                resp.on_hover_text(t!("converter.not_available_in_mctoolkit_yet"))
                            };
                            if resp.clicked() {
                                self.output = Some(e);
                            }
                            let version = self.version_label(e);
                            // The strip under a tile picks the output version: clicking it chooses
                            // the edition too and lists the versions it can be written as.
                            let (r, vresp) = ui.allocate_exact_size(
                                vec2(tile_w, 30.0),
                                if ok { Sense::click() } else { Sense::hover() },
                            );
                            let popup = ui.id().with(("version-popup", e as u8));
                            let open = ok && widgets::dropdown_open(ui, popup);
                            // The strip takes the color of its tile: green once the edition is chosen.
                            let chosen = self.output == Some(e);
                            let (base, lit, tint) = if chosen {
                                // A shade darker than the tile, so the strip is told apart from it.
                                let strip = theme::accent_dark();
                                (strip, theme::accent_hover(), (theme::button_hover(), strip))
                            } else {
                                (
                                    theme::tile(),
                                    theme::button_hover(),
                                    (theme::button_hover(), theme::wash(14)),
                                )
                            };
                            let edge = egui::Stroke::new(1.0_f32, theme::border());
                            ui.painter().rect_filled(
                                r,
                                egui::CornerRadius {
                                    nw: 0,
                                    ne: 0,
                                    sw: if open { 0 } else { 5 },
                                    se: if open { 0 } else { 5 },
                                },
                                if ok && vresp.hovered() { lit } else { base },
                            );
                            // The same outline as the tile, with the seam between them painted
                            // over so the two read as one piece.
                            ui.painter().rect_stroke(
                                r,
                                egui::CornerRadius {
                                    nw: 0,
                                    ne: 0,
                                    sw: if open { 0 } else { 5 },
                                    se: if open { 0 } else { 5 },
                                },
                                edge,
                                egui::StrokeKind::Inside,
                            );
                            ui.painter().rect_filled(
                                Rect::from_min_max(
                                    pos2(r.left() + 1.0, r.top() - 1.0),
                                    pos2(r.right() - 1.0, r.top() + 1.0),
                                ),
                                0.0,
                                base,
                            );
                            if open {
                                // Joined to the list below: no line between them.
                                ui.painter().rect_filled(
                                    Rect::from_min_max(
                                        pos2(r.left() + 1.0, r.bottom() - 1.0),
                                        pos2(r.right() - 1.0, r.bottom()),
                                    ),
                                    0.0,
                                    base,
                                );
                            }
                            let font = theme::regular(14.5);
                            let version = widgets::elide(ui, &version, &font, r.width() - 34.0);
                            ui.painter().text(
                                r.left_center() + vec2(7.0, 0.0),
                                Align2::LEFT_CENTER,
                                version,
                                font,
                                if ok { theme::text() } else { theme::text_dim() },
                            );
                            icons::paint(
                                ui.painter(),
                                Rect::from_center_size(
                                    r.right_center() - vec2(12.0, 0.0),
                                    Vec2::splat(9.0),
                                ),
                                if open { Icon::ChevronUp } else { Icon::ChevronDown },
                                if chosen { theme::strong() } else { theme::text_muted() },
                            );
                            if ok {
                                if vresp.clicked() {
                                    self.output = Some(e);
                                    ui.memory_mut(|m| m.toggle_popup(popup));
                                }
                                widgets::dropdown(
                                    ui,
                                    popup,
                                    &vresp,
                                    theme::tile(),
                                    Some(edge),
                                    |ui, _| {
                                        match e {
                                            UiEdition::Java => {
                                                let count = Self::java_versions().len();
                                                for (i, v) in Self::java_versions().iter().enumerate() {
                                                    let last = i + 1 == count;
                                                    if widgets::dropdown_item(ui, self.java_version == i, last, tint, v).clicked() {
                                                        self.java_version = i;
                                                    }
                                                }
                                            }
                                            UiEdition::Bedrock => {
                                                let count = mctk_registry::builtin::bedrock_versions().len();
                                                for (i, v) in mctk_registry::builtin::bedrock_versions().iter().enumerate() {
                                                    let label = if i == 0 { t!("converter.latest_2", v = v) } else { v.to_string() };
                                                    let chosen = BEDROCK_INDEX.load(std::sync::atomic::Ordering::Relaxed) == i;
                                                    if widgets::dropdown_item(ui, chosen, i + 1 == count, tint, &label).clicked() {
                                                        BEDROCK_INDEX.store(i, std::sync::atomic::Ordering::Relaxed);
                                                    }
                                                }
                                            }
                                            _ => {
                                                widgets::dropdown_item(ui, true, true, tint, Self::console_version());
                                            }
                                        }
                                    },
                                );
                            }                        });
                    }
                });
                ui.add_space(20.0);
                ui.vertical_centered(|ui| {
                    if widgets::primary(ui, t!("converter.next"), vec2(160.0, 50.0), self.output.is_some())
                        .clicked()
                    {
                        self.step = 2;
                    }
                });
            });
        });
    }

    fn options_step(&mut self, ui: &mut Ui) {
        let card = vec2(self.card_w, 372.0);
        let rect = centered(ui, card);
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            widgets::card(ui, 19, |ui| {
                ui.set_width(card.x - 40.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(t!("converter.conversion_options"))
                            .size(20.0)
                            .color(theme::strong()),
                    )
                });
                ui.add_space(14.0);
                // Two columns that share the card's width (wider in a wide window), centered.
                let inner = card.x - 40.0;
                let col = ((inner - 26.0) / 2.0).clamp(310.0, 430.0).floor();
                ui.horizontal_top(|ui| {
                    ui.add_space(((inner - (2.0 * col + 26.0)) / 2.0).max(0.0));
                    ui.vertical(|ui| {
                        ui.set_width(col);
                        ui.horizontal(|ui| {
                            widgets::toggle(ui, &mut self.dims[0], t!("common.overworld"), true);
                            widgets::toggle(ui, &mut self.dims[1], t!("common.nether"), true);
                            widgets::toggle(ui, &mut self.dims[2], t!("common.the_end"), true);
                        });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            widgets::toggle(ui, &mut self.tiles, t!("converter.tile_entities"), true)
                                .on_hover_text(t!("converter.chests_signs_furnaces_and_the_other"));
                            widgets::toggle(ui, &mut self.mobs, t!("converter.entities"), true)
                                .on_hover_text(t!("converter.mobs_paintings_items_on_the_ground_and"));
                            widgets::toggle(ui, &mut self.ticks, t!("converter.ticks"), true)
                                .on_hover_text(t!("converter.keep_scheduled_block_and_fluid_ticks_java"));
                        });
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(t!("converter.game_mode"))
                                .size(15.0)
                                .color(theme::text_muted()),
                        );
                        widgets::segmented(
                            ui,
                            &mut self.game_mode,
                            &[t!("converter.no_change"), t!("common.survival"), t!("common.creative"), t!("common.adventure")],
                            col,
                            true,
                        );
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(t!("converter.difficulty"))
                                .size(15.0)
                                .color(theme::text_muted()),
                        );
                        widgets::segmented(
                            ui,
                            &mut self.difficulty,
                            &[t!("converter.no_change"), t!("common.peaceful"), t!("common.easy"), t!("common.normal"), t!("common.hard")],
                            col,
                            true,
                        );
                    });
                    let x = ui.cursor().left();
                    ui.painter().line_segment(
                        [
                            pos2(x + 2.0, ui.cursor().top()),
                            pos2(x + 2.0, ui.cursor().top() + 160.0),
                        ],
                        egui::Stroke::new(1.0_f32, theme::border()),
                    );
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.set_width(col);
                        widgets::toggle(
                            ui,
                            &mut self.skip_partial,
                            t!("converter.skip_partially_generated_chunks"),
                            true,
                        )
                        .on_hover_text(t!("converter.leave_out_chunks_the_game_had_not"));
                        ui.add_space(6.0);
                        widgets::toggle(ui, &mut self.older_chunks, t!("converter.allow_older_chunk_versions"), true)
                            .on_hover_text(t!("converter.off_leaves_out_chunks_saved_by_a_version"));
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            // The label itself explains the option when hovered.
                            ui.label(RichText::new(t!("converter.depth_fixer")).size(15.0).color(theme::text_muted())).on_hover_text(
                                t!("converter.worlds_built_for_the_newer_game_versions"),
                            );
                        });
                        widgets::segmented(ui, &mut self.depth, &[t!("converter.clip_bedrock"), t!("converter.clip"), t!("converter.raise")], col - 20.0, true);
                        if self.input.as_ref().is_some_and(|(_, ed)| *ed == UiEdition::Bedrock) && self.output == Some(UiEdition::Java) {
                            ui.add_space(8.0);
                            ui.label(RichText::new(t!("converter.your_java_uuid_optional")).size(15.0).color(theme::text_muted())).on_hover_text(
                                t!("converter.makes_the_bedrock_players_inventory_and"),
                            );
                            ui.add(egui::TextEdit::singleline(&mut self.java_uuid).desired_width(col - 20.0));
                            if !self.java_uuid.trim().is_empty() && mctk_convert::parse_uuid(&self.java_uuid).is_none() {
                                ui.label(RichText::new(t!("converter.that_is_not_a_uuid_32_hex_digits")).size(12.0).color(theme::text_muted()));
                            }
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(t!("converter.new_world_center")).size(15.0).color(theme::text_muted())).on_hover_text(
                                t!("converter.moves_the_converted_world_so_that_this"),
                            );
                        });
                        ui.horizontal(|ui| {
                            // The typed coordinates only count in Coords mode.
                            ui.add_enabled_ui(!self.center_spawn, |ui| {
                                widgets::labeled_number(ui, t!("converter.x"), &mut self.center.0, 40.0, 1.0);
                                widgets::labeled_number(ui, t!("converter.z"), &mut self.center.1, 40.0, 1.0);
                            });
                            let mut mode = self.center_spawn as usize;
                            if widgets::segmented(
                                ui,
                                &mut mode,
                                &[t!("converter.coords"), t!("converter.spawn_point")],
                                150.0,
                                true,
                            ) {
                                self.center_spawn = mode == 1;
                            }
                        });
                    });
                });
                ui.add_space(18.0);
                ui.vertical_centered(|ui| {
                    let any = self.dims.iter().any(|d| *d);
                    if widgets::primary(ui, t!("converter.next"), vec2(160.0, 50.0), any).clicked() {
                        self.step = 3;
                    }
                });
            });
        });
    }

    fn convert_step(&mut self, ui: &mut Ui, settings: &mut Settings) {
        if std::mem::take(&mut self.dev_start) && self.job.is_none() {
            let ctx = ui.ctx().clone();
            self.start(&ctx, settings);
        }
        let running = self.job.is_some();
        let done = matches!(self.result, Some(Ok(_)));
        let tall = running || self.result.is_some();
        // The Convert step shows the conversion; once it is done, Next goes to the Save step,
        // which offers Save World and Start Over.
        let save_idx = self.convert_idx() + 1;
        let save_step = self.step >= save_idx;
        let card = vec2(self.card_w, if tall { 420.0 } else { 278.0 });
        let rect = centered(ui, card);
        let ctx = ui.ctx().clone();
        let drawn = ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            widgets::card(ui, 19, |ui| {
                ui.set_width(card.x - 40.0);
                // Source -> target.
                let (r, _) = ui.allocate_exact_size(vec2(card.x - 40.0, 92.0), Sense::hover());
                let (src, dst) = (self.input.as_ref().map(|i| i.1), self.output);
                let p = ui.painter();
                if let (Some(s), Some(d)) = (src, dst) {
                    let c = r.center();
                    icons::paint(
                        p,
                        Rect::from_center_size(c - vec2(80.0, 20.0), Vec2::splat(40.0)),
                        s.icon(),
                        theme::text(),
                    );
                    p.text(
                        c - vec2(80.0, -16.0),
                        Align2::CENTER_CENTER,
                        s.label(),
                        theme::regular(14.0),
                        theme::text(),
                    );
                    icons::paint(
                        p,
                        Rect::from_center_size(c - vec2(0.0, 20.0), Vec2::splat(64.0)),
                        Icon::ArrowRight,
                        theme::text(),
                    );
                    icons::paint(
                        p,
                        Rect::from_center_size(c + vec2(80.0, -20.0), Vec2::splat(40.0)),
                        d.icon(),
                        theme::text(),
                    );
                    p.text(
                        c + vec2(80.0, 16.0),
                        Align2::CENTER_CENTER,
                        d.label(),
                        theme::regular(14.0),
                        theme::text(),
                    );
                    let v = self.version_label(d);
                    p.text(
                        c + vec2(80.0, 33.0),
                        Align2::CENTER_CENTER,
                        v,
                        theme::regular(13.0),
                        theme::text_dim(),
                    );
                }
                let prog = self.progress.clone();
                let (n, total) = prog.as_ref().map_or((0, 0), |p| {
                    (
                        p.chunks_done.load(Ordering::Relaxed),
                        p.chunks_total.load(Ordering::Relaxed),
                    )
                });
                let headline = match (&self.result, running) {
                    (_, true) if total > 0 => t!("converter.converted_of_chunks", value = fmt_int(n), value2 = fmt_int(total)),
                    (_, true) => t!("converter.reading_the_world").into(),
                    (Some(Ok(c)), _) => t!("converter.conversion_successful_chunks_converted", value = fmt_int(c.lines().next().unwrap_or("").parse().unwrap_or(n))),
                    (Some(Err(e)), _) if e.contains("conversion stopped") => t!("converter.conversion_stopped").into(),
                    (Some(Err(e)), _) => t!("converter.conversion_failed", e = e),
                    (None, false) => t!("converter.ready_to_convert").into(),
                };
                // Lines after the count: what could not be carried over (Java to Java).
                let notes: Vec<String> = match &self.result {
                    Some(Ok(c)) => c.lines().skip(1).map(String::from).collect(),
                    _ => Vec::new(),
                };
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(headline).size(15.5).color(theme::text()));
                });
                // What was left out: a list in the height the rest of the card leaves in the
                // window (as the card came out last time), scrolling when longer.
                if !notes.is_empty() {
                    let rest = match self.notes_h {
                        Some(last) if self.convert_card_h > last => self.convert_card_h - last,
                        _ => 420.0,
                    };
                    let want = notes.len() as f32 * 20.0;
                    let notes_h = (self.room_h - rest - 12.0).clamp(40.0, want.max(40.0)).floor();
                    self.notes_h = Some(notes_h);
                    let mut scroll = self.notes_scroll;
                    widgets::scroll_list(ui, "convert-notes", notes_h, &mut scroll, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            for line in &notes {
                                ui.label(RichText::new(line).size(13.5).color(theme::text_muted()));
                            }
                        });
                    });
                    self.notes_scroll = scroll;
                } else {
                    self.notes_h = None;
                }
                ui.add_space(6.0);
                let frac = if done {
                    1.0
                } else if total > 0 {
                    n as f32 / total as f32
                } else {
                    0.0
                };
                widgets::progress_bar(ui, frac, card.x - 40.0);
                ui.add_space(14.0);
                // (Once done, in a short window, the stats give way so the buttons fit.)
                if tall {
                    self.stats(ui, card.x - 40.0, running);
                    ui.add_space(20.0);
                }
                ui.vertical_centered(|ui| {
                    if running {
                        if widgets::stop_button(ui, t!("converter.stop_conversion"), vec2(200.0, 50.0)).clicked() {
                            if let Some(p) = &self.progress {
                                p.cancel();
                            }
                        }
                        // (Its end brings a frame of its own.)
                        crate::motion::go_on(&ctx, std::time::Duration::from_millis(200));
                    } else if done && !save_step {
                        // The conversion is finished; the Save step is next.
                        if widgets::primary(ui, t!("converter.next"), vec2(160.0, 50.0), true).clicked() {
                            self.step = save_idx;
                        }
                    } else if done {
                        ui.horizontal(|ui| {
                            // (Being sent to a Wii U, the world is read from where it was converted to: that has to be there still.)
                            if self.wiiu_send.is_some() {
                                ui.disable();
                            }
                            ui.add_space((card.x - 40.0 - 420.0) / 2.0);
                            if widgets::big_button(ui, t!("converter.start_over"), vec2(200.0, 50.0)).on_disabled_hover_text(t!("wiiu_save.sending")).clicked() {
                                self.reset();
                            }
                            ui.add_space(20.0);
                            if widgets::primary(ui, t!("converter.save_world"), vec2(200.0, 50.0), true).on_disabled_hover_text(t!("wiiu_save.sending")).clicked()
                            {
                                // The name the world gives itself, else the folder it is in.
                                let name = self.input.as_ref().map_or(t!("converter.my_converted_world").into(), |i| route::world_title(&i.0).unwrap_or_else(|| world_name(&i.0)));
                                if self.output == Some(UiEdition::Ps3) {
                                    let dialog = crate::ps3_save::Ps3Dialog::new(name);
                                    self.ps3_dialog = Some(match self.input.as_ref() { Some(i) => dialog.with_world(i.0.clone()), None => dialog });
                                } else if self.output == Some(UiEdition::Xbox360) {
                                    let package = self.input.as_ref().and_then(|i| mctk_console::package_of(&i.0));
                                    self.xbox_dialog = Some(crate::xbox_save::XboxDialog::new(name, package.as_deref(), &settings.xbox_worlds));
                                } else if self.output == Some(UiEdition::WiiU) {
                                    self.wiiu_dialog = Some(crate::wiiu_save::WiiUDialog::new(name, settings.wiiu_ip.clone()));
                                } else if self.output == Some(UiEdition::Bedrock) {
                                    // (The converted world has a name of its own; the input's is the fallback.)
                                    let own = self.out_dir.as_ref().and_then(|o| std::fs::read_to_string(o.join("levelname.txt")).ok());
                                    let name = own.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or(name);
                                    self.bedrock_dialog = Some(crate::bedrock_save::BedrockDialog::converted(name));
                                } else {
                                    self.save(settings);
                                }
                            }
                        });
                    } else if matches!(self.result, Some(Err(_))) {
                        // Stopped or failed: back to the start, as the Save step has.
                        if widgets::big_button(ui, t!("converter.start_over"), vec2(200.0, 50.0)).clicked() {
                            self.reset();
                        }
                    } else if widgets::primary(ui, t!("converter.start_conversion"), vec2(200.0, 50.0), true)
                        .clicked()
                    {
                        self.start(&ctx, settings);
                    }
                });
            });
        });
        // How tall the card came out (its list of what was left out is fitted from it).
        self.convert_card_h = drawn.response.rect.height();
    }

    /// Every chunk of the world's dimension `dim` the conversion will go through, read in the
    /// background the first time it is asked for (`None` until then, and when the output is
    /// moved to a new center, where the converted chunks are not where they were).
    fn footprint(&mut self, ctx: &egui::Context, dim: &str) -> Option<Arc<Vec<(i32, i32)>>> {
        if self.center_spawn || self.center != (0.0, 0.0) || dim.is_empty() {
            return None;
        }
        let (path, edition) = self.input.clone()?;
        let key = format!("{}|{dim}", path.display());
        if let Some(Footprint::Reading(job)) = self.footprints.get(&key) {
            if let Some(r) = job.take() {
                let done = match r {
                    Ok(v) => Footprint::Ready(Arc::new(v)),
                    Err(_) => Footprint::Failed,
                };
                self.footprints.insert(key.clone(), done);
            }
        }
        match self.footprints.get(&key) {
            Some(Footprint::Ready(v)) => return Some(v.clone()),
            Some(_) => return None,
            None => {}
        }
        let java_dim = match dim {
            "minecraft:the_nether" => -1,
            "minecraft:the_end" => 1,
            _ => 0,
        };
        let job = Job::spawn(t!("converter.reading_the_worlds_chunks"), ctx, move || {
            let chunks = match edition {
                UiEdition::Java => mctk_prune::chunk_times_java(&path, java_dim, false),
                UiEdition::Bedrock => mctk_prune::chunk_times_bedrock(&path, if java_dim == 0 { 0 } else if java_dim == -1 { 1 } else { 2 }),
                _ => mctk_prune::chunk_times_console(&path, java_dim, false),
            }
            .map_err(|e| e.to_string())?;
            Ok(chunks.into_keys().collect())
        });
        self.footprints.insert(key, Footprint::Reading(job));
        None
    }

    fn stats(&mut self, ui: &mut Ui, width: f32, running: bool) {
        // The picture is one size (never so big that the three columns of numbers beside it would not
        // fit the card).
        let side = 104.0_f32.min(width - 54.0 - 3.0 * 150.0).max(80.0);
        let col_w = ((width - 54.0 - side) / 3.0).clamp(130.0, 166.0);
        let (r, _) = ui.allocate_exact_size(vec2(width, side + 26.0), Sense::hover());
        let dim_now = self.progress.as_ref().map(|p| p.dimension.lock().expect("progress lock").clone()).unwrap_or_default();
        let all = self.footprint(ui.ctx(), &dim_now);
        let p = ui.painter();
        p.rect_filled(r, theme::radius(4), theme::bg());
        // The world being converted (the dimension now), filling in as its chunks are done.
        let pv = Rect::from_min_size(r.min + vec2(16.0, 13.0), Vec2::splat(side));
        let frame = Color32::from_rgb(0x0F, 0x11, 0x16);
        p.rect_filled(pv, theme::radius(3), frame);
        let Some(prog) = self.progress.clone() else {
            return;
        };
        {
            let pts = prog.converted.lock().expect("progress lock");
            let start = prog.dimension_start.load(Ordering::Relaxed).min(pts.len());
            // Made again only when there is something new to show, and a few times a second at most while converting: the
            // page is drawn far more often than that while snow falls behind it, and in a huge world going through every
            // chunk takes long enough to hold up the conversion, which waits for this lock.
            let of = (dim_now.clone(), start, pts.len(), all.as_ref().map(|v| v.len()), running, theme::accent());
            if self.preview_of.as_ref().is_none_or(|(was, at)| *was != of && (!running || at.elapsed().as_millis() >= 150)) {
                self.preview_of = Some((of, Instant::now()));
                let colors = crate::chunk_preview::Colors {
                    frame,
                    chunk: theme::accent(),
                    fresh: Color32::from_rgb(0xE6, 0x9A, 0x2E),
                    todo: Color32::from_rgb(0x30, 0x35, 0x3F),
                };
                // A picture, a pixel a chunk, scaled up with sharp edges (so it stays whole however
                // the page is scaled).
                // While converting: the dimension now. Done: the first one converted (the last may be
                // empty), kept from while it was converting.
                if running {
                    match &mut self.pic_first {
                        Some((name, v)) if *name == dim_now => *v = pts[start..].to_vec(),
                        None if !dim_now.is_empty() => self.pic_first = Some((dim_now.clone(), pts[start..].to_vec())),
                        _ => {}
                    }
                }
                let kept = (!running).then(|| self.pic_first.as_ref().map(|(_, v)| v.as_slice())).flatten();
                let shown: &[(i32, i32)] = kept.unwrap_or(&pts[start..]);
                let img = crate::chunk_preview::image(shown, all.as_deref().map(|v| v.as_slice()), running, &colors, 256);
                match &mut self.preview_tex {
                    Some(t) => t.set(img, egui::TextureOptions::NEAREST),
                    None => self.preview_tex = Some(ui.ctx().load_texture("conversion-picture", img, egui::TextureOptions::NEAREST)),
                }
            }
            drop(pts);
            if let Some(tex) = &self.preview_tex {
                let inner = pv.shrink(3.0);
                ui.painter().image(tex.id(), inner, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
        }
        let p = ui.painter();        let elapsed = if running {
            self.started.map_or(0.0, |s| s.elapsed().as_secs_f64())
        } else {
            self.elapsed
        };
        let n = prog.chunks_done.load(Ordering::Relaxed);
        let total = prog.chunks_total.load(Ordering::Relaxed);
        let rate = if elapsed > 0.0 {
            n as f64 / elapsed
        } else {
            0.0
        };
        let remaining = if running && rate > 0.0 {
            format!("~{}", clock((total.saturating_sub(n)) as f64 / rate))
        } else {
            String::new()
        };
        let cores = std::thread::available_parallelism().map_or(1, |c| c.get());
        let ram = if running {
            memory_mb().map_or("—".into(), |m| t!("converter.mb", m = m))
        } else {
            String::new()
        };
        let dim = if running {
            prog.dimension
                .lock()
                .expect("progress lock")
                .trim_start_matches("minecraft:")
                .replace('_', " ")
        } else {
            String::new()
        };
        let cols = [
            [
                (t!("converter.elapsed_time"), clock(elapsed)),
                (t!("converter.remaining_time"), remaining),
                (t!("converter.avg_chunks_sec"), format!("{}", rate.round() as i64)),
            ],
            [
                (
                    t!("converter.sections"),
                    format!(
                        "{}/{}",
                        prog.regions_done.load(Ordering::Relaxed),
                        prog.regions_total.load(Ordering::Relaxed)
                    ),
                ),
                (t!("converter.ram_usage"), ram),
                (
                    t!("converter.invalid_chunks"),
                    prog.invalid_chunks.load(Ordering::Relaxed).to_string(),
                ),
            ],
            [
                (t!("converter.core_count"), cores.to_string()),
                (t!("converter.dimension"), title_case(&dim)),
                // Java and Bedrock worlds are lit by the game as they load (Java's chunks are
                // marked for it); a console save's light is worked out in the conversion.
                (
                    t!("converter.relighting"),
                    match self.output {
                        Some(UiEdition::Java | UiEdition::Bedrock) => t!("converter.no").into(),
                        Some(_) => t!("converter.yes").into(),
                        None => String::new(),
                    },
                ),
            ],
        ];
        for (ci, col) in cols.iter().enumerate() {
            for (ri, (k, v)) in col.iter().enumerate() {
                let pos = pos2(
                    r.left() + 16.0 + side + 22.0 + ci as f32 * col_w,
                    r.top() + 27.0 + ri as f32 * 34.0,
                );
                let kg = p.layout_no_wrap(k.to_string(), theme::regular(14.0), theme::text_muted());
                let w = kg.size().x;
                p.galley(pos - vec2(0.0, 8.0), kg, theme::text_muted());
                p.text(
                    pos + vec2(w + 4.0, 0.0),
                    Align2::LEFT_CENTER,
                    v,
                    theme::bold(13.0),
                    theme::strong(),
                );
            }
        }
    }

    fn ps3_dialog_ui(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        let Some(mut d) = self.ps3_dialog.take() else { return };
        match d.show(ctx, settings) {
            crate::ps3_save::Answer::Open => self.ps3_dialog = Some(d),
            crate::ps3_save::Answer::Cancel => {}
            crate::ps3_save::Answer::Save => {
                if !self.save_ps3(&d, settings) {
                    self.ps3_dialog = Some(d);
                }
            }
        }
    }

    /// Writes the converted PlayStation 3 world. Whether the dialog is done with (not when the place to save
    /// into was not picked).
    fn save_ps3(&mut self, d: &crate::ps3_save::Ps3Dialog, settings: &Settings) -> bool {
        let Some(out) = self.out_dir.clone() else { return false };
        let gamedata = out.join("GAMEDATA");
        if !gamedata.is_file() {
            self.status = t!("converter.the_converted_world_has_no_gamedata").into();
            return false;
        }
        match std::fs::read(&gamedata).map_err(|e| e.to_string()).and_then(|bytes| d.write_new(bytes, settings)) {
            Ok(None) => false,
            Ok(Some(done)) => {
                self.saved = true;
                self.status = done;
                true
            }
            Err(e) => {
                self.status = t!("converter.save_failed", e = e);
                false
            }
        }
    }
    fn xbox_dialog_ui(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        let Some(mut d) = self.xbox_dialog.take() else { return };
        match d.show(ctx, settings, None) {
            crate::xbox_save::Answer::Open => self.xbox_dialog = Some(d),
            crate::xbox_save::Answer::Cancel => {}
            crate::xbox_save::Answer::Save if d.xenia => {
                let Some(out) = self.out_dir.clone() else { return };
                let picture = self.input.as_ref().map(|i| world_thumbnail(&i.0));
                let result = std::fs::read(out.join("savegame.dat")).map_err(|e| e.to_string()).and_then(|bytes| d.save_to_xenia(&bytes, picture.as_deref()));
                crate::jobs::finished();
                self.status = match result {
                    Ok(done) => {
                        self.saved = true;
                        settings.xenia_dir = d.xenia_folder().unwrap_or_default();
                        settings.save();
                        done
                    }
                    Err(e) => t!("converter.save_failed", e = e),
                };
            }
            crate::xbox_save::Answer::Save if !d.bin => self.save(settings),
            crate::xbox_save::Answer::Save => {
                if !self.save_bin(&d, settings) {
                    self.xbox_dialog = Some(d);
                }
            }
        }
    }

    /// Writes the converted Xbox 360 world as a `.bin` package. Whether the dialog is done with (not when no
    /// file to save as was picked).
    fn save_bin(&mut self, d: &crate::xbox_save::XboxDialog, settings: &Settings) -> bool {
        let Some(out) = self.out_dir.clone() else { return false };
        let name = self.input.as_ref().map_or(t!("converter.converted_world").into(), |i| route::world_title(&i.0).unwrap_or_else(|| world_name(&i.0)));
        let mut dialog = rfd::FileDialog::new().set_title(t!("common.save_the_bin_as")).set_file_name(t!("converter.bin", name = name)).add_filter(t!("common.xbox_360_package"), &["bin"]);
        if std::path::Path::new(&settings.xbox_worlds).is_dir() {
            dialog = dialog.set_directory(&settings.xbox_worlds);
        }
        let Some(path) = dialog.save_file() else { return false };
        // The console's picture of it: the world's own, if it has one.
        let picture = self.input.as_ref().map(|i| world_thumbnail(&i.0));
        let result = d.details().and_then(|details| {
            let keyvault = crate::xbox_save::keyvault().map_err(|e| t!("common.keyvault", e = e))?;
            let keys = keyvault.as_deref().map(|b| mctk_console::KeyVault::parse(b).map_err(|e| e.to_string())).transpose()?;
            let bytes = std::fs::read(out.join("savegame.dat")).map_err(|e| e.to_string())?;
            mctk_console::write_package(&path, &bytes, &details, picture.as_deref(), keys.as_ref()).map_err(|e| e.to_string())?;
            Ok(if keys.is_some() { t!("common.signed") } else { t!("common.unsigned") })
        });
        crate::jobs::finished();
        self.status = match result {
            Ok(how) => {
                self.saved = true;
                t!("converter.saved_a_bin_to", how = how, path = path.display())
            }
            Err(e) => t!("converter.save_failed", e = e),
        };
        true
    }

    fn wiiu_dialog_ui(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        let Some(mut d) = self.wiiu_dialog.take() else { return };
        match d.show(ctx) {
            crate::wiiu_save::Answer::Open => self.wiiu_dialog = Some(d),
            crate::wiiu_save::Answer::Cancel => {}
            crate::wiiu_save::Answer::Save => {
                let Some(out) = self.out_dir.clone() else { return };
                // The converted save is the one `.wii` file in the output folder.
                let wii = std::fs::read_dir(&out).ok().and_then(|rd| rd.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("wii"))));
                let Some(wii) = wii else {
                    self.status = t!("converter.save_failed", e = "no Wii U save was written");
                    return;
                };
                let picture = mctk_console::read_wiiu_ext(&wii).map(|x| x.thumbnail).or_else(|| self.input.as_ref().map(|i| world_thumbnail(&i.0))).unwrap_or_default();
                if d.to_console() {
                    let ip = d.ip.trim().to_string();
                    if ip.is_empty() {
                        self.status = t!("wiiu_ftp.enter_the_wii_u_address").into();
                        self.wiiu_dialog = Some(d);
                        return;
                    }
                    let Some(target) = d.target().cloned() else {
                        self.status = t!("wiiu_save.find_first").into();
                        self.wiiu_dialog = Some(d);
                        return;
                    };
                    settings.wiiu_ip = ip.clone();
                    settings.save();
                    let ext = mctk_console::build_wiiu_ext(d.name(), &picture);
                    self.status = t!("wiiu_save.sending").into();
                    self.wiiu_send = Some(Job::spawn("wii u send", ctx, move || crate::wiiu_ftp::upload(&ip, &wii, &ext, &target)));
                    return;
                }
                match d.export(&wii, &picture, settings) {
                    Ok(Some(done)) => {
                        self.saved = true;
                        self.status = done;
                        crate::jobs::finished();
                    }
                    // No place picked: the dialog stays.
                    Ok(None) => self.wiiu_dialog = Some(d),
                    Err(e) => {
                        self.status = t!("converter.save_failed", e = e);
                        self.wiiu_dialog = Some(d);
                    }
                }
            }
        }
    }

    fn bedrock_dialog_ui(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        let Some(mut d) = self.bedrock_dialog.take() else { return };
        match d.show(ctx, None) {
            crate::bedrock_save::Answer::Open => self.bedrock_dialog = Some(d),
            crate::bedrock_save::Answer::Cancel => {}
            crate::bedrock_save::Answer::Save => {
                let Some(out) = self.out_dir.clone() else { return };
                match crate::bedrock_save::set_world_name(&out, d.name()).and_then(|()| d.export(&out, settings)) {
                    Ok(Some(done)) => {
                        self.saved = true;
                        self.status = done;
                        crate::jobs::finished();
                    }
                    // No place picked: the dialog stays.
                    Ok(None) => self.bedrock_dialog = Some(d),
                    Err(e) => self.status = t!("converter.save_failed", e = e),
                }
            }
        }
    }

    fn save(&mut self, settings: &mut Settings) {
        let Some(out) = self.out_dir.clone() else {
            return;
        };
        let Some(out_ed) = self.output else { return };
        let default_dir = match out_ed {
            UiEdition::Java => &settings.java_worlds,
            UiEdition::Xbox360 => &settings.xbox_worlds,
            _ => &settings.bedrock_worlds,
        };
        let mut dialog = rfd::FileDialog::new().set_title(t!("converter.save_the_converted_world_into"));
        if std::path::Path::new(default_dir).is_dir() {
            dialog = dialog.set_directory(default_dir);
        }
        let Some(dest_parent) = dialog.pick_folder() else {
            return;
        };
        let name = self
            .input
            .as_ref()
            .map_or(t!("converter.converted_world").into(), |i| route::display_name(&i.0));
        let mut dest = dest_parent.join(&name);
        let mut n = 2;
        while dest.exists() {
            dest = dest_parent.join(format!("{name} ({n})"));
            n += 1;
        }
        self.status = match copy_dir(&out, &dest) {
            Ok(()) => {
                self.saved = true;
                t!("converter.saved_to", dest = dest.display())
            }
            Err(e) => t!("converter.save_failed", e = e),
        };
        crate::jobs::finished();
    }
}

/// The app's edition as the shared conversion routes name it.
fn kind(e: UiEdition) -> route::Edition {
    match e {
        UiEdition::Java => route::Edition::Java,
        UiEdition::Bedrock => route::Edition::Bedrock,
        UiEdition::Xbox360 => route::Edition::Xbox360,
        UiEdition::Ps3 => route::Edition::Ps3,
        UiEdition::WiiU => route::Edition::WiiU,
    }
}

/// [`route::route`] to the Bedrock version picked in the version list.
#[allow(clippy::too_many_arguments)]
fn route_job(
    ed: UiEdition,
    out_ed: UiEdition,
    src: &std::path::Path,
    target: &std::path::Path,
    java_version: &str,
    replacements: &ReplacementMap,
    options: &ConvertOptions,
    accounts: Option<&std::path::Path>,
    p: &Progress,
) -> Result<String, String> {
    route::route(kind(ed), kind(out_ed), src, target, java_version, ConverterPage::bedrock_version(), replacements, options, accounts, p)
}
/// The choice dialog of the REPLACE step (see `ConverterPage::replace_dialog_ui`).
struct ReplaceDialog {
    /// Which group of the plan it is for.
    group: usize,
    /// What is picked now (applied with Apply).
    sel: Choice,
    scroll: f32,
}

/// A picture for a row: a block's, a glyph of the app's, or none.
enum RowIcon {
    Block(String),
    Glyph(Icon),
}

/// The block a group's suggestion puts in its place (`None` when the suggestion is to remove it).
fn suggested_block(g: &mctk_replace::PlanGroup) -> Option<String> {
    let t = g.suggestion_text();
    t.starts_with("minecraft:").then_some(t)
}

/// Draws a row's picture in a `size` square.
fn block_icon(ui: &mut Ui, icon: &RowIcon, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    match icon {
        RowIcon::Block(id) => {
            icons::item_icon(ui.painter(), rect.shrink(size * 0.04), id, Color32::WHITE);
        }
        RowIcon::Glyph(g) => icons::paint(ui.painter(), rect.shrink(size * 0.2), *g, theme::text_dim()),
    }
}

/// A selectable row of the choice dialog: picture, name, a few words at the right.
fn choice_row(ui: &mut Ui, width: f32, icon: &RowIcon, label: &str, note: &str, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
    let fill = if selected {
        theme::accent().gamma_multiply(0.35)
    } else if resp.hovered() {
        theme::wash(14)
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, theme::radius(5), fill);
    let pic = Rect::from_min_size(rect.min + vec2(6.0, 4.0), Vec2::splat(26.0));
    match icon {
        RowIcon::Block(id) => {
            icons::item_icon(ui.painter(), pic.shrink(1.0), id, Color32::WHITE);
        }
        RowIcon::Glyph(g) => icons::paint(ui.painter(), pic.shrink(5.0), *g, theme::text_dim()),
    }
    ui.painter().text(rect.left_center() + vec2(42.0, 0.0), Align2::LEFT_CENTER, label, theme::regular(14.5), theme::text());
    if !note.is_empty() {
        ui.painter().text(rect.right_center() - vec2(10.0, 0.0), Align2::RIGHT_CENTER, note, theme::regular(12.5), theme::text_dim());
    }
    resp
}

fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn title_case(s: &str) -> String {
    s.split(' ')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Working set of this process in MB (Windows).
#[cfg(windows)]
fn memory_mb() -> Option<u64> {
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        cb: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        quota_peak_paged: usize,
        quota_paged: usize,
        quota_peak_nonpaged: usize,
        quota_nonpaged: usize,
        pagefile: usize,
        peak_pagefile: usize,
    }
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            counters: *mut Counters,
            cb: u32,
        ) -> i32;
    }
    let mut c = Counters {
        cb: std::mem::size_of::<Counters>() as u32,
        ..Default::default()
    };
    // SAFETY: plain Win32 call filling a correctly sized struct for the current process.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    (ok != 0).then_some(c.working_set as u64 / (1024 * 1024))
}

#[cfg(not(windows))]
fn memory_mb() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    /// A console save converted to the newest Java, to an older Java and to Bedrock, each through
    /// the route the converter picks (skipped without `MCTK_TEST_CONSOLE_SAVE`).
    #[test]
    fn console_save_routes_to_every_target() {
        let Ok(save) = std::env::var("MCTK_TEST_CONSOLE_SAVE") else {
            return;
        };
        let base = std::env::temp_dir().join(format!("mctk-route-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let run = |name: &str, out: UiEdition, version: &str| {
            let target = base.join(name);
            let text = route_job(
                UiEdition::Xbox360,
                out,
                std::path::Path::new(&save),
                &target,
                version,
                &ReplacementMap::default(),
                &ConvertOptions::default(),
                None,
                &Progress::default(),
            )
            .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(!target.with_extension("java-stage").exists(), "{name}: the temporary world is removed");
            (target, text)
        };
        let newest = mctk_registry::builtin::java_versions()[0];
        let (latest, text) = run("latest", UiEdition::Java, newest);
        assert!(text.lines().next().and_then(|n| n.parse::<usize>().ok()).is_some_and(|n| n > 100), "{text}");
        assert!(latest.join("dimensions/minecraft/overworld/region").is_dir());
        let (old, _) = run("old", UiEdition::Java, "1.20.1");
        assert!(old.join("level.dat").is_file() && old.join("region").is_dir());
        let (bedrock, _) = run("bedrock", UiEdition::Bedrock, newest);
        assert!(bedrock.join("db").is_dir() && bedrock.join("level.dat").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Every input reaches Java and Bedrock (through a temporary Java world where there is no
    /// direct converter); console outputs are written too.
    #[test]
    fn every_input_reaches_java_and_bedrock() {
        let settings = Settings::default();
        for input in UiEdition::ALL {
            let mut page = ConverterPage::new(&settings);
            assert!(!page.supported(UiEdition::Java), "no input yet");
            page.set_input(PathBuf::from("world"), input);
            assert!(page.supported(UiEdition::Java) && page.supported(UiEdition::Bedrock), "{input:?}");
            assert!(page.supported(UiEdition::Xbox360) && page.supported(UiEdition::Ps3), "{input:?}");
            assert!(page.supported(UiEdition::WiiU), "{input:?}");
        }
    }

    use super::*;

    /// A finished conversion with many notes needs a taller card than the nominal one; the page
    /// notices (it measures how far the card overflows) and settles on a size that holds it.
    #[test]
    fn a_step_taller_than_its_card_settles_on_a_scale_that_holds_it() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        icons::install_textures(&ctx);
        let mut settings = Settings::default();
        let mut page = ConverterPage::new(&settings);
        page.set_input(PathBuf::from("world"), UiEdition::Xbox360);
        page.output = Some(UiEdition::Java);
        let notes = (0..9).map(|i| format!("\n{i}\u{00D7} something that could not be carried over")).collect::<String>();
        page.result = Some(Ok(format!("1273{notes}")));
        page.step = page.convert_idx() + 1;
        page.converted_for = Some(page.choice_key());
        let mut last = [0.0; 6];
        for _ in 0..8 {
            frame(&ctx, &mut page, &mut settings);
            last = page.real_height;
        }
        let before = last;
        frame(&ctx, &mut page, &mut settings);
        assert!(page.real_height[page.step] > 430.0, "{:?}", page.real_height);
        assert!(
            (page.real_height[page.step] - before[page.step]).abs() < 1.0,
            "still changing: {before:?} -> {:?}",
            page.real_height
        );
        // Looking back at the steps keeps the finished conversion; another output forgets it.
        page.converted_for = Some(page.choice_key());
        page.step = 1;
        frame(&ctx, &mut page, &mut settings);
        assert!(page.result.is_some());
        page.output = Some(UiEdition::Bedrock);
        frame(&ctx, &mut page, &mut settings);
        assert!(page.result.is_none() && page.progress.is_none());
    }

    /// A very big world's counts are wider than the usual column: the rows still line up.
    #[test]
    fn replace_rows_line_up_however_big_the_counts_are() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        icons::install_textures(&ctx);
        let mut settings = Settings::default();
        let mut page = ConverterPage::new(&settings);
        page.set_input(PathBuf::from("world"), UiEdition::Java);
        page.output = Some(UiEdition::Java);
        page.step = 3;
        // The first frame starts a scan of the world; a very big world's plan stands in for it.
        frame(&ctx, &mut page, &mut settings);
        let group = |name: &str, count: u64| {
            let gone = mctk_replace::Suggestion { action: mctk_replace::Action::Air, reason: mctk_replace::Reason::NoEquivalent };
            let name = format!("minecraft:{name}");
            mctk_replace::PlanGroup { states: vec![(mctk_java::BlockState::new(name.clone()), count, gone)], name, choice: Choice::Suggested }
        };
        page.scan_job = None;
        page.scan_error = None;
        page.scanned = Some(Scanned {
            plan: Plan { groups: vec![group("deepslate", 3_203_832_250), group("tuff", 4)] },
            registry: mctk_registry::builtin::java("1.20.1").unwrap(),
        });
        frame(&ctx, &mut page, &mut settings);

        // Where the middle of each text drawn is.
        fn texts(shape: &egui::Shape, found: &mut Vec<(String, f32)>) {
            match shape {
                egui::Shape::Text(t) => found.push((t.galley.text().to_string(), t.visual_bounding_rect().center().x)),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| texts(s, found)),
                _ => {}
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 820.0))),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                page.ui(ui, &mut settings);
            });
        });
        let mut found = Vec::new();
        out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
        let middle = |text: &str| found.iter().find(|(t, _)| t == text).unwrap_or_else(|| panic!("no {text}: {found:?}")).1;
        assert!((middle("deepslate") - middle("tuff")).abs() < 1.0, "{found:?}");
    }

    /// Frames drawn only for what falls behind the page: they do not go through the world's files, nor make the
    /// conversion's picture again. Both happen when there is a reason to.
    #[test]
    fn frames_with_nothing_new_leave_the_world_and_the_picture_alone() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        icons::install_textures(&ctx);
        let mut settings = Settings::default();
        let world = std::env::temp_dir().join(format!("mctk-watch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&world);
        std::fs::create_dir_all(world.join("region")).unwrap();
        let mut page = ConverterPage::new(&settings);
        page.set_input(world.clone(), UiEdition::Xbox360);
        page.output = Some(UiEdition::Java);
        // A finished conversion, at its Save step.
        let progress = Arc::new(Progress::default());
        progress.converted.lock().unwrap().extend([(0, 0), (1, 0)]);
        page.progress = Some(progress.clone());
        page.result = Some(Ok("2".into()));
        page.step = page.convert_idx() + 1;
        page.converted_for = Some(page.choice_key());
        for _ in 0..3 {
            frame(&ctx, &mut page, &mut settings);
        }
        let made = page.preview_of.as_ref().expect("the picture is made").1;
        frame(&ctx, &mut page, &mut settings);
        assert_eq!(page.preview_of.as_ref().unwrap().1, made, "nothing new: the same picture");
        progress.converted.lock().unwrap().push((2, 0));
        frame(&ctx, &mut page, &mut settings);
        assert!(page.preview_of.as_ref().unwrap().1 > made, "another chunk: another picture");

        // The user is not there: the files are left alone. The mouse moves: they are looked at.
        assert!(page.stamp_checked.is_none() && page.source_stamp.is_none());
        let moved = || vec![egui::Event::PointerMoved(pos2(5.0, 5.0))];
        frame_with(&ctx, &mut page, &mut settings, moved());
        assert!(page.source_stamp.is_some() && page.result.is_some());
        // The world has changed since: the conversion of it as it was is forgotten, once the user is back.
        std::thread::sleep(std::time::Duration::from_millis(30));
        std::fs::write(world.join("region").join("r.0.0.mca"), b"x").unwrap();
        page.stamp_checked = None;
        frame(&ctx, &mut page, &mut settings);
        assert!(page.result.is_some());
        frame_with(&ctx, &mut page, &mut settings, moved());
        let _ = std::fs::remove_dir_all(&world);
        assert!(page.result.is_none() && page.progress.is_none());
    }

    /// What closing the app would stop or lose. A world that is being sent to a Wii U is not let go of, nor converted over.
    #[test]
    fn what_closing_would_stop_or_lose() {
        let ctx = egui::Context::default();
        let settings = Settings::default();
        let nap = || std::thread::sleep(std::time::Duration::from_millis(10));
        let mut page = ConverterPage::new(&settings);
        assert_eq!(page.busy(), None);
        page.result = Some(Err("no".into()));
        assert_eq!(page.busy(), None, "nothing came of it");
        page.result = Some(Ok("1".into()));
        assert_eq!(page.busy(), Some(Busy::NotSaved));
        page.out_dir = Some("where it is".into());
        assert!(page.cut_off().is_some_and(|t| t.contains("where it is")));
        page.out_dir = None;
        page.wiiu_send = Some(Job::spawn("test", &ctx, || Ok("there".into())));
        assert_eq!(page.busy(), Some(Busy::Sending));
        assert!(page.cut_off().is_some());
        assert!(!page.reset() && page.result.is_some(), "it is read from there while it is sent");
        (page.input, page.output) = (Some(("a world".into(), UiEdition::Java)), Some(UiEdition::WiiU));
        page.start(&ctx, &mut Settings::default());
        assert!(page.job.is_none() && page.result.is_some() && !page.status.is_empty());
        while page.wiiu_send.is_some() {
            nap();
            page.poll();
        }
        assert!(page.busy().is_none() && page.saved, "sent is saved");
        assert!(page.reset() && page.result.is_none());
        // (Not removed while it was still written to: the file written last would have brought no folder back, but failed.)
    }

    /// Runs one frame of the page and returns the clipped shapes drawn.
    fn frame(ctx: &egui::Context, page: &mut ConverterPage, settings: &mut Settings) -> usize {
        frame_with(ctx, page, settings, Vec::new())
    }

    /// The same, with what the user did since the frame before.
    fn frame_with(ctx: &egui::Context, page: &mut ConverterPage, settings: &mut Settings, events: Vec<egui::Event>) -> usize {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 820.0))),
            events,
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                page.ui(ui, settings);
            });
        });
        out.shapes.len()
    }

    /// `MCTK_TEST_JAVA_WORLD`: a Java world newer than 1.20.1, so a 1.20.1 target has things
    /// to replace. Drives the real page: scan, render the REPLACE step, open a picker, choose a
    /// replacement, and convert with the resulting choices.
    /// A Bedrock world gets a REPLACE step on every route out of it, and converts with the
    /// choices made there. Needs `MCTK_TEST_BEDROCK_WORLD` (a Bedrock world folder or .mcworld).
    #[test]
    fn bedrock_routes_have_a_replace_step_and_convert() {
        let Ok(world) = std::env::var("MCTK_TEST_BEDROCK_WORLD") else {
            return;
        };
        let ctx = egui::Context::default();
        theme::install(&ctx);
        icons::install_textures(&ctx);
        let mut settings = Settings::default();
        let bedrock_old = mctk_registry::builtin::bedrock_versions().iter().position(|v| *v == "1.19.50.02").expect("1.19.50.02");
        for (out, index) in [(UiEdition::Bedrock, bedrock_old), (UiEdition::Xbox360, 0)] {
            let mut page = ConverterPage::new(&settings);
            page.set_input(PathBuf::from(&world), UiEdition::Bedrock);
            page.output = Some(out);
            BEDROCK_INDEX.store(index, std::sync::atomic::Ordering::Relaxed);
            assert!(page.has_replace_step(), "{out:?}");
            page.step = 3;
            let start = Instant::now();
            while page.scanned.is_none() && page.scan_error.is_none() {
                frame(&ctx, &mut page, &mut settings);
                assert!(start.elapsed().as_secs() < 180, "scan did not finish");
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            assert!(page.scan_error.is_none(), "{out:?}: {:?}", page.scan_error);
            let plan = &page.scanned.as_ref().unwrap().plan;
            eprintln!("{out:?}: {} kinds of blocks to replace", plan.groups.len());
            let dst = std::env::temp_dir().join(format!("mctk-gui-bedrock-{out:?}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dst);
            let text = route_job(
                UiEdition::Bedrock,
                out,
                std::path::Path::new(&world),
                &dst,
                "26.3",
                &page.scanned.as_ref().unwrap().plan.to_map(),
                &ConvertOptions::default(),
                None,
                &Progress::default(),
            )
            .unwrap_or_else(|e| panic!("{out:?}: {e}"));
            eprintln!("{out:?}: {}", text.lines().next().unwrap_or(""));
            let _ = std::fs::remove_dir_all(&dst);
        }
        BEDROCK_INDEX.store(0, std::sync::atomic::Ordering::Relaxed);
    }

    #[test]
    fn replace_step_scans_renders_and_feeds_the_converter() {
        let Ok(world) = std::env::var("MCTK_TEST_JAVA_WORLD") else {
            return;
        };
        let ctx = egui::Context::default();
        theme::install(&ctx);
        icons::install_textures(&ctx);
        let mut settings = Settings::default();
        let mut page = ConverterPage::new(&settings);
        page.set_input(PathBuf::from(&world), UiEdition::Java);
        page.output = Some(UiEdition::Java);
        page.java_version = ConverterPage::java_versions().iter().position(|v| *v == "1.20.1").unwrap();
        page.step = 3;
        assert!(page.java_to_java() && page.convert_idx() == 4);

        // The scan runs on a worker thread; keep drawing frames until it lands.
        let start = Instant::now();
        while page.scanned.is_none() && page.scan_error.is_none() {
            assert!(frame(&ctx, &mut page, &mut settings) > 0);
            assert!(start.elapsed().as_secs() < 60, "scan did not finish");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(page.scan_error.is_none(), "{:?}", page.scan_error);
        let plan = &page.scanned.as_ref().unwrap().plan;
        assert!(plan.groups.iter().any(|g| g.name == "minecraft:short_grass"), "{:?}", plan.groups.iter().map(|g| &g.name).collect::<Vec<_>>());
        assert!(plan.groups.iter().any(|g| g.name == "minecraft:leaf_litter"));
        frame(&ctx, &mut page, &mut settings);

        // The user turns leaf litter into grass instead of removing it.
        let i = page.scanned.as_ref().unwrap().plan.groups.iter().position(|g| g.name == "minecraft:leaf_litter").unwrap();
        page.scanned.as_mut().unwrap().plan.groups[i].choice = Choice::Block("minecraft:grass".into());
        frame(&ctx, &mut page, &mut settings);

        let map = page.scanned.as_ref().unwrap().plan.to_map();
        let dst = std::env::temp_dir().join(format!("mctk-gui-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dst);
        let text = route::java_to_java_job(
            std::path::Path::new(&world),
            &dst,
            "1.20.1",
            &map,
            &ConvertOptions::default(),
            &Progress::default(),
        )
        .unwrap();
        assert!(text.lines().next().unwrap().parse::<usize>().unwrap() > 0, "{text}");

        // Scan the converted world: leaf litter must now be grass, and nothing unsupported left.
        let target = mctk_registry::builtin::java("1.20.1").unwrap();
        let scan = mctk_replace::Scan::java_world(&dst).unwrap();
        let _ = std::fs::remove_dir_all(&dst);
        assert!(scan.unsupported(&target).is_empty());
        assert!(!scan.blocks.keys().any(|b| b.name == "minecraft:leaf_litter"));
    }

    /// The Bedrock route: the scan uses the Java-side view of Bedrock, an override reaches the
    /// converter, and the Bedrock world that comes out holds the block that was chosen.
    #[test]
    fn bedrock_replace_step_scans_and_the_choice_reaches_the_world() {
        let Ok(world) = std::env::var("MCTK_TEST_JAVA_WORLD") else {
            return;
        };
        let ctx = egui::Context::default();
        theme::install(&ctx);
        icons::install_textures(&ctx);
        let mut settings = Settings::default();
        let mut page = ConverterPage::new(&settings);
        page.set_input(PathBuf::from(&world), UiEdition::Java);
        page.output = Some(UiEdition::Bedrock);
        page.step = 3;
        assert!(page.has_replace_step() && !page.java_to_java() && page.convert_idx() == 4);

        let start = Instant::now();
        while page.scanned.is_none() && page.scan_error.is_none() {
            frame(&ctx, &mut page, &mut settings);
            assert!(start.elapsed().as_secs() < 90, "scan did not finish");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(page.scan_error.is_none(), "{:?}", page.scan_error);
        let plan = &mut page.scanned.as_mut().unwrap().plan;
        let i = plan
            .groups
            .iter()
            .position(|g| g.name == "minecraft:black_wool_slab")
            .expect("a double wool slab needs a decision on Bedrock");
        // The smart default is the full block; the user picks concrete instead.
        assert_eq!(plan.groups[i].suggestion_text(), "minecraft:black_wool");
        plan.groups[i].choice = Choice::Block("minecraft:black_concrete".into());
        frame(&ctx, &mut page, &mut settings);

        let map = page.scanned.as_ref().unwrap().plan.to_map();
        let dst = std::env::temp_dir().join(format!("mctk-gui-bedrock-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dst);
        let text = route::java_to_bedrock_job(std::path::Path::new(&world), &dst, ConverterPage::bedrock_version(), &map, &ConvertOptions::default(), &Progress::default()).unwrap();
        assert!(text.lines().next().unwrap().parse::<usize>().unwrap() > 0, "{text}");
        assert!(text.contains("replaced: minecraft:black_wool_slab"), "{text}");

        let converted = mctk_bedrock::BedrockWorld::open(&dst).unwrap();
        let mut names = std::collections::BTreeSet::new();
        for (key, bytes) in &converted.db.entries {
            if let mctk_bedrock::Key::Chunk(ck) = mctk_bedrock::Key::decode(key) {
                if ck.tag == mctk_bedrock::ChunkTag::SubChunkPrefix {
                    if let Some(s) = mctk_bedrock::SubChunk::parse(bytes).ok().as_ref().and_then(mctk_bedrock::SubChunk::blocks) {
                        names.extend(s.palette.iter().filter_map(|e| e.tag.get("name").and_then(|n| n.as_str()).map(str::to_string)));
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dst);
        assert!(names.contains("minecraft:black_concrete"), "the chosen block is in the world");
        assert!(!names.contains("minecraft:black_wool_double_slab"));
    }
    /// The Bedrock input route: the scan finds the Bedrock-only blocks, an override reaches the
    /// converter, and the Java world that comes out holds the chosen block.
    #[test]
    fn bedrock_input_replace_step_scans_and_the_choice_reaches_the_world() {
        let Ok(world) = std::env::var("MCTK_TEST_BEDROCK_WORLD") else {
            return;
        };
        let ctx = egui::Context::default();
        theme::install(&ctx);
        icons::install_textures(&ctx);
        let mut settings = Settings::default();
        let mut page = ConverterPage::new(&settings);
        page.set_input(PathBuf::from(&world), UiEdition::Bedrock);
        page.output = Some(UiEdition::Java);
        page.step = 3;
        assert!(page.has_replace_step() && !page.java_to_java() && page.convert_idx() == 4);
        assert_eq!(page.java_version_name(), mctk_registry::builtin::java_versions()[0], "Bedrock goes to the newest Java only");

        let start = Instant::now();
        while page.scanned.is_none() && page.scan_error.is_none() {
            frame(&ctx, &mut page, &mut settings);
            assert!(start.elapsed().as_secs() < 90, "scan did not finish");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(page.scan_error.is_none(), "{:?}", page.scan_error);
        let plan = &mut page.scanned.as_mut().unwrap().plan;
        let i = plan.groups.iter().position(|g| g.name == "minecraft:invisible_bedrock").expect("a Bedrock-only block needs a decision");
        assert_eq!(plan.groups[i].suggestion_text(), "remove");
        let default_map = plan.to_map();
        plan.groups[i].choice = Choice::Block("minecraft:bedrock".into());
        frame(&ctx, &mut page, &mut settings);
        let chosen_map = page.scanned.as_ref().unwrap().plan.to_map();

        let count_bedrock = |map: &ReplacementMap, tag: &str| -> u64 {
            let dst = std::env::temp_dir().join(format!("mctk-gui-b2j-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dst);
            let text = route::bedrock_to_java_job(std::path::Path::new(&world), &dst, map, &ConvertOptions::default(), &Progress::default()).unwrap();
            assert!(text.lines().next().unwrap().parse::<usize>().unwrap() > 0, "{text}");
            let scan = mctk_replace::Scan::java_world(&dst).unwrap();
            let _ = std::fs::remove_dir_all(&dst);
            scan.blocks.iter().filter(|(b, _)| b.name == "minecraft:bedrock").map(|(_, n)| *n).sum()
        };
        let (before, after) = (count_bedrock(&default_map, "default"), count_bedrock(&chosen_map, "chosen"));
        assert_eq!(after, before + 1, "the chosen block replaced the one block, nothing else");
    }

    /// A Bedrock world edited in the NBT editor, saved and closed, converts as it was saved (not as
    /// it was before the edit).
    #[test]
    fn saves_are_named_as_the_console_names_them() {
        // The user's own save: NPUB31419--131226152509 is 2013-12-26 15:25:09 UTC.
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_388_071_509);
        assert_eq!(utc_stamp(t), "131226152509");
        assert_eq!(utc_stamp(std::time::UNIX_EPOCH), "700101000000");
    }

    #[test]
    fn a_saved_edit_to_a_bedrock_world_is_in_its_conversion() {
        use crate::world_picker::UiEdition;
        let Ok(world) = std::env::var("MCTK_SNAPSHOT_WORLD") else { return };
        let base = std::env::temp_dir().join(format!("mctk-edit-convert-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let bedrock = base.join("bedrock");
        mctk_convert::java_to_bedrock(std::path::Path::new(&world), &bedrock).expect("to Bedrock");
        let settings = crate::settings::Settings::default();
        let convert = |tag: &str| -> Vec<((i32, i32), usize)> {
            let dst = base.join(tag);
            route::bedrock_to_java_job(&bedrock, &dst, &ReplacementMap::default(), &ConvertOptions::default(), &Progress::default()).unwrap();
            let mut found = Vec::new();
            for cx in -40..40 {
                for cz in -40..40 {
                    let n = crate::gpu_world::entity_places(&dst, mctk_world::Edition::Java, &Default::default(), cx, cz).len();
                    if n > 0 {
                        found.push(((cx, cz), n));
                    }
                }
            }
            found
        };
        let before = convert("before");
        eprintln!("entities by chunk before: {before:?}");
        assert!(!before.is_empty(), "the world has entities to take away");
        // Open the world in the editor (in place), take every entity out of the chunk that has
        // them, save, and close.
        let mut ws = crate::workspace::Workspace::open(&bedrock, UiEdition::Bedrock, &settings, false, false).expect("opens");
        let mut status = String::new();
        // The world's own settings too: its name, in level.dat.
        ws.open_doc(crate::workspace::DocSource::File(bedrock.join("level.dat"))).expect("level.dat opens");
        let level_doc = ws.docs.len() - 1;
        if let Some(c) = ws.docs[level_doc].tree.root.tag.as_compound_mut() {
            c.insert("LevelName".into(), mctk_nbt::Tag::String("Edited Name".into()));
        }
        ws.docs[level_doc].tree.dirty = true;
        let chunks: Vec<(i32, i32)> = before.iter().take(3).map(|(c, _)| *c).collect();
        crate::editor::open_chunks(&mut ws, &chunks, &mut status);
        eprintln!("opened {} tabs: {status}", ws.docs.len());
        for d in ws.docs.iter_mut() {
            if let Some(mctk_nbt::Tag::List(l)) = d.tree.root.tag.as_compound_mut().and_then(|c| c.get_mut("Entities")) {
                *l = mctk_nbt::List::new(mctk_nbt::TagType::Compound);
                d.tree.dirty = true;
            }
        }
        ws.save().expect("saves");
        drop(ws);
        let after = convert("after");
        eprintln!("entities by chunk after: {} chunks (before {})", after.len(), before.len());
        let name = mctk_java::JavaWorld::open(base.join("after")).map(|w| w.level.name).unwrap_or_default();
        eprintln!("level name in the converted world: {name:?}");
        let _ = std::fs::remove_dir_all(&base);
        assert!(after.len() < before.len(), "the chunk edits are in the conversion");
        assert_eq!(name, "Edited Name", "the level.dat edit is in the conversion");
    }}
