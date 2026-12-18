//! The app's side of updates (see `update`): the checks, the "Update Now / Later" dialog the title
//! bar's banner also opens, and the download. "Later" is not remembered: the next start asks again.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use eframe::egui;

use crate::jobs::Job;
use crate::{editor, theme, update};

/// What the last check found, for its line in Settings.
enum Checked {
    UpToDate,
    Available,
    Failed(String),
}

#[derive(Default)]
pub struct Updates {
    /// A newer release than this build; the title bar shows its banner while there is one.
    available: Option<update::Update>,
    check: Option<Job<Option<update::Update>>>,
    checked: Option<Checked>,
    /// The dialog is up.
    asking: bool,
    install: Option<(Job<()>, Arc<update::Progress>)>,
    /// Why the download did not work.
    error: Option<String>,
    /// The new build is downloaded: once the app has closed, it replaces this one and starts.
    pub restart: bool,
}

impl Updates {
    pub fn available(&self) -> Option<&update::Update> {
        self.available.as_ref()
    }

    /// Asks GitHub for the newest release (unless that is already being asked).
    pub fn check(&mut self, ctx: &egui::Context) {
        if self.check.is_none() {
            self.check = Some(Job::spawn(t!("common.update_check"), ctx, update::check));
        }
    }

    /// Takes over a check that was still running when the start-up screen closed.
    pub fn wait_for(&mut self, check: Job<Option<update::Update>>) {
        self.check = Some(check);
    }

    /// A newer release was found: the banner goes up and the dialog asks about it.
    pub fn found(&mut self, u: update::Update) {
        self.available = Some(u);
        self.checked = Some(Checked::Available);
        self.asking = true;
    }

    /// Opens the dialog again (the banner was clicked).
    pub fn ask(&mut self) {
        self.asking = true;
    }

    /// Takes a finished check's answer; what to write in the log.
    pub fn poll(&mut self) -> Option<String> {
        let result = self.check.as_ref().and_then(Job::take)?;
        self.check = None;
        Some(match result {
            Ok(Some(u)) => {
                let line = t!("main.mctoolkit_is_available", version = u.version, url = u.url);
                self.found(u);
                line
            }
            Ok(None) => {
                self.available = None;
                self.checked = Some(Checked::UpToDate);
                t!("common.mctoolkit_is_up_to_date").into()
            }
            Err(e) => {
                let line = t!("common.update_check_failed", e = e);
                self.checked = Some(Checked::Failed(e));
                line
            }
        })
    }

    /// Settings' "Check for Updates" button, with what it found beside it.
    pub fn settings_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if crate::widgets::button(ui, None, t!("settings.check_for_updates"), 0.0, self.check.is_none()).clicked() {
                self.check(ui.ctx());
            }
            let said = match (&self.check, &self.checked, &self.available) {
                (Some(_), ..) => t!("splash.checking_for_updates").to_string(),
                (None, Some(Checked::UpToDate), _) => t!("common.mctoolkit_is_up_to_date").to_string(),
                (None, Some(Checked::Available), Some(u)) => t!("splash.update_v_is_available", version = u.version),
                (None, Some(Checked::Failed(e)), _) => t!("common.update_check_failed", e = e),
                _ => return,
            };
            ui.add_space(6.0);
            ui.label(egui::RichText::new(said).size(13.5).color(theme::text_muted()));
        });
    }

    /// The dialog, or the download's progress. `converting`: a conversion is running, which a
    /// restart would cut off. True once, when the new build is ready and the app should close.
    pub fn show(&mut self, ctx: &egui::Context, converting: bool) -> bool {
        if let Some(result) = self.install.as_ref().and_then(|(job, _)| job.take()) {
            self.install = None;
            match result {
                Ok(()) => {
                    self.asking = false;
                    self.restart = true;
                    return true;
                }
                Err(e) => self.error = Some(e),
            }
        }
        let Some(u) = self.available.clone() else { return false };
        if !self.asking {
            return false;
        }
        if let Some((_, progress)) = &self.install {
            download_dialog(ctx, &u, progress);
            return false;
        }
        // Without a download this build can use (or after one failed), the release page is offered.
        let by_hand = !update::can_install(&u) || self.error.is_some();
        let mut lines = vec![(t!("update.is_available_you_have", version = u.version, current = env!("CARGO_PKG_VERSION")), false)];
        if let Some(e) = &self.error {
            lines.push((t!("update.the_update_was_not_installed", e = e), true));
        } else if !by_hand {
            let after = if converting { t!("update.a_conversion_is_running") } else { t!("update.restarts_to_finish") };
            lines.push((after.into(), true));
        }
        let now = if by_hand { t!("update.open_download_page") } else { t!("update.update_now") };
        let later = (None, t!("update.later"));
        let waits = converting && !by_hand;
        let buttons = if waits { vec![later] } else { vec![(None, now), later] };
        let answer = editor::dialog(ctx, "update", t!("update.update_available"), &lines, &buttons, false);
        match answer {
            Some(Some(0)) if !waits && by_hand => {
                ctx.open_url(egui::OpenUrl::new_tab(&u.url));
                self.close();
            }
            Some(Some(0)) if !waits => {
                let progress = Arc::new(update::Progress::default());
                let (wanted, shared) = (u.clone(), progress.clone());
                let job = Job::spawn(t!("common.update_check"), ctx, move || update::install(&wanted, &shared));
                self.install = Some((job, progress));
            }
            Some(_) => self.close(),
            None => {}
        }
        false
    }

    /// "Later": the banner stays, and the next try starts afresh.
    fn close(&mut self) {
        self.asking = false;
        self.error = None;
    }
}

/// How far the download has come; it cannot be dismissed.
fn download_dialog(ctx: &egui::Context, u: &update::Update, progress: &update::Progress) {
    ctx.request_repaint_after(std::time::Duration::from_millis(50));
    let (done, total) = (progress.done.load(Ordering::Relaxed), progress.total.load(Ordering::Relaxed));
    let megabytes = |n: u64| format!("{:.1}", n as f64 / 1_048_576.0);
    crate::motion::modal(ctx, egui::Id::new("update-download")).show(ctx, |ui| {
        ui.set_width(340.0);
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(t!("update.update_available")).size(18.0).color(theme::strong()));
            ui.add_space(4.0);
            ui.label(t!("update.downloading_v_of_mb", version = u.version, value = megabytes(done), value2 = megabytes(total)));
            ui.add_space(10.0);
            let fraction = if total > 0 { done as f32 / total as f32 } else { 0.0 };
            ui.add(egui::ProgressBar::new(fraction.clamp(0.0, 1.0)).desired_height(6.0).fill(theme::accent()));
        });
    });
}
