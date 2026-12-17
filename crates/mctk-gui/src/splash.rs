//! The splash screen: shown over the window while the app starts. It checks for a newer release
//! (the app then asks about it, see `update_ui`), downloads newer block mappings, and checks the
//! game's assets are current; the app opens once these are done (and the screen has been up long enough to read).

use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, Rect, Vec2, pos2, vec2};

use crate::icons::{self, Icon};
use crate::jobs::Job;
use crate::{theme, update};

/// The least time it stays up, so the steps can be read.
const SHOWN_AT_LEAST: Duration = Duration::from_millis(1500);
/// The most it waits for the network; the app opens anyway and tries again next start.
const GIVE_UP: Duration = Duration::from_secs(12);

pub enum Outcome {
    Waiting,
    /// Done: the newer release found, the check for one if it is still waiting for its answer,
    /// and the notes for the log.
    Ready(Option<update::Update>, Option<Job<Option<update::Update>>>, Vec<String>),
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Skipped,
    Running,
    Done,
}

pub struct Splash {
    started: Instant,
    updates: Option<Job<Option<update::Update>>>,
    updates_step: Step,
    resources: Option<Job<()>>,
    resources_step: Step,
    mappings: Option<Job<String>>,
    mappings_line: Option<String>,
    found: Option<update::Update>,
    notes: Vec<String>,
    /// What the update check said, for its line on the screen.
    updates_line: Option<String>,
}

impl Splash {
    pub fn new(ctx: &egui::Context, settings: &crate::settings::Settings, pack: std::path::PathBuf) -> Self {
        let updates = settings.check_updates.then(|| Job::spawn(t!("common.update_check"), ctx, update::check));
        let resources = Job::spawn(t!("splash.resources"), ctx, move || {
            crate::resource_pack::prepare(&pack);
            Ok(())
        });
        let root = settings.working_dir().join("mappings");
        let mappings = settings.check_updates.then(|| Job::spawn(t!("splash.mapping_check"), ctx, move || crate::mapping_update::check(&root)));
        Splash {
            mappings,
            mappings_line: None,
            started: Instant::now(),
            updates_step: if updates.is_some() { Step::Running } else { Step::Skipped },
            updates,
            resources: Some(resources),
            resources_step: Step::Running,
            found: None,
            notes: Vec::new(),
            updates_line: None,
        }
    }

    pub fn step(&mut self, ctx: &egui::Context) -> Outcome {
        ctx.request_repaint_after(Duration::from_millis(33));
        if let Some(r) = self.updates.as_ref().and_then(Job::take) {
            self.updates = None;
            self.updates_step = Step::Done;
            match r {
                Ok(Some(u)) => {
                    self.notes.push(t!("splash.mctoolkit_is_available", version = u.version));
                    self.updates_line = Some(t!("splash.update_v_is_available", version = u.version));
                    self.found = Some(u);
                }
                Ok(None) => {
                    self.notes.push(t!("common.mctoolkit_is_up_to_date").into());
                    self.updates_line = Some(t!("common.mctoolkit_is_up_to_date").into());
                }
                Err(e) => {
                    self.notes.push(t!("common.update_check_failed", e = e));
                    self.updates_line = Some(t!("splash.could_not_check_for_updates").into());
                }
            }
        }
        if let Some(r) = self.mappings.as_ref().and_then(Job::take) {
            self.mappings = None;
            let line = match r {
                Ok(line) => {
                    self.notes.push(line.clone());
                    line
                }
                Err(e) => {
                    self.notes.push(t!("splash.mapping_check_failed", e = e));
                    t!("splash.could_not_check_for_new_mappings").into()
                }
            };
            self.mappings_line = Some(line);
        }
        if self.resources.as_ref().and_then(Job::take).is_some() {
            self.resources = None;
            self.resources_step = Step::Done;
        }
        let t = self.started.elapsed();
        let idle = self.updates_step != Step::Running && self.resources_step != Step::Running && self.mappings.is_none();
        if (idle && t >= SHOWN_AT_LEAST) || t >= GIVE_UP {
            return Outcome::Ready(self.found.take(), self.updates.take(), std::mem::take(&mut self.notes));
        }
        Outcome::Waiting
    }

    /// Draws the screen in `body` (below the title bar).
    pub fn draw(&self, ui: &mut egui::Ui, body: Rect) {
        let p = ui.painter();
        p.rect_filled(body, 0.0, theme::bg());
        let c = pos2(body.center().x, body.center().y - 36.0);
        icons::paint(p, Rect::from_center_size(c - vec2(0.0, 50.0), Vec2::splat(96.0)), Icon::Logo, Color32::WHITE);
        p.text(c + vec2(0.0, 26.0), Align2::CENTER_CENTER, "MCToolKit", theme::regular(32.0), theme::strong());
        p.text(c + vec2(0.0, 56.0), Align2::CENTER_CENTER, t!("splash.version", value = env!("CARGO_PKG_VERSION")), theme::regular(14.0), theme::text_muted());
        // The bar: a stretch of it passing along.
        let bar = Rect::from_center_size(c + vec2(0.0, 96.0), vec2(320.0, 6.0));
        p.rect_filled(bar, 3.0, theme::button());
        let t = ui.input(|i| i.time) as f32;
        let seg = 100.0;
        // (Reduce Motion: it rests in the middle.)
        let along = if crate::motion::reduced() { 0.5 } else { (t * 0.9).rem_euclid(1.0) };
        let x = along * (bar.width() + seg) - seg;
        let r = Rect::from_min_max(pos2(bar.left() + x.max(0.0), bar.top()), pos2(bar.left() + (x + seg).min(bar.width()), bar.bottom()));
        if r.width() > 0.0 {
            p.rect_filled(r, 3.0, theme::accent());
        }
        // What it is doing, a line each.
        let mut lines: Vec<(Step, String)> = Vec::new();
        match self.updates_step {
            Step::Running => lines.push((Step::Running, t!("splash.checking_for_updates").into())),
            Step::Done => lines.push((Step::Done, self.updates_line.clone().unwrap_or_default())),
            Step::Skipped => {}
        }
        match (&self.mappings, &self.mappings_line) {
            (Some(_), _) => lines.push((Step::Running, t!("splash.checking_for_new_mappings").into())),
            (None, Some(line)) => lines.push((Step::Done, line.clone())),
            (None, None) => {}
        }
        lines.push(match self.resources_step {
            Step::Done => (Step::Done, t!("splash.game_resources_are_ready").into()),
            _ => (Step::Running, t!("splash.checking_game_resources").into()),
        });
        let top = bar.bottom() + 26.0;
        for (i, (step, text)) in lines.iter().enumerate() {
            let y = top + i as f32 * 24.0;
            let galley = ui.painter().layout_no_wrap(text.clone(), theme::regular(14.0), theme::text());
            let width = galley.size().x + 26.0;
            let left = body.center().x - width / 2.0;
            let mark = Rect::from_center_size(pos2(left + 7.0, y), Vec2::splat(14.0));
            if *step == Step::Done {
                icons::paint(ui.painter(), mark, Icon::Check, theme::accent());
            } else {
                crate::motion::spinner(ui, mark, theme::accent());
            }
            ui.painter().galley(pos2(left + 26.0, y - galley.size().y / 2.0), galley, theme::text());
        }
    }
}