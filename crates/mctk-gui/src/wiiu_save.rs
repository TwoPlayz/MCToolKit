//! The Save dialog of a converted Wii U world: its name, and whether it is saved as a save folder (`name.wii`
//! with its `name.ext` companion) or sent to a Wii U over the network.

use std::path::Path;

use eframe::egui::{self, Align2, Rect, RichText, Sense, Vec2, vec2};

use crate::bedrock_save::{file_name, unused};
use crate::jobs::Job;
use crate::settings::Settings;
use crate::{theme, widgets};

pub enum Answer {
    Open,
    Cancel,
    Save,
}

pub struct WiiUDialog {
    name: String,
    /// 0: save folder, 1: sent to a Wii U over the network.
    kind: usize,
    /// The address of the Wii U to send to.
    pub ip: String,
    /// Where on it the world can go (once looked up), the one picked, and the lookup under way.
    targets: Vec<crate::wiiu_ftp::Target>,
    target: usize,
    finding: Option<Job<Vec<crate::wiiu_ftp::Target>>>,
    error: Option<String>,
}

impl WiiUDialog {
    pub fn new(world_name: String, ip: String) -> Self {
        WiiUDialog { name: world_name, kind: 0, ip, targets: Vec::new(), target: 0, finding: None, error: None }
    }

    /// The place on the console picked, once they were looked up.
    pub fn target(&self) -> Option<&crate::wiiu_ftp::Target> {
        self.targets.get(self.target)
    }

    fn find(&mut self, ctx: &egui::Context) {
        let ip = self.ip.trim().to_string();
        if ip.is_empty() {
            self.error = Some(t!("wiiu_ftp.enter_the_wii_u_address").into());
            return;
        }
        self.error = None;
        self.targets.clear();
        self.finding = Some(Job::spawn("wii u find", ctx, move || crate::wiiu_ftp::targets(&ip)));
    }

    /// Whether the world is to be sent to a console, rather than saved to a file.
    pub fn to_console(&self) -> bool {
        self.kind == 1
    }

    pub fn name(&self) -> &str {
        if self.name.trim().is_empty() { t!("common.my_world") } else { self.name.trim() }
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Answer {
        let mut answer = Answer::Open;
        if let Some(r) = self.finding.as_ref().and_then(Job::take) {
            self.finding = None;
            match r {
                Ok(found) => {
                    // The first player's own saves of the first region found are the likely place.
                    self.target = found.iter().position(|t| t.user == "80000001").unwrap_or(0);
                    self.targets = found;
                }
                Err(e) => self.error = Some(e),
            }
        }
        let modal = crate::motion::modal(ctx, egui::Id::new("wiiu-save-dialog")).frame(
            egui::Frame::new()
                .fill(theme::card())
                .stroke(egui::Stroke::new(1.0_f32, theme::border()))
                .corner_radius(theme::radius(6)),
        );
        let width = 460.0;
        modal.show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(6.0, 10.0);
            let (bar, _) = ui.allocate_exact_size(vec2(width, 38.0), Sense::hover());
            ui.painter().text(bar.left_center() + vec2(16.0, 0.0), Align2::LEFT_CENTER, t!("wiiu_save.save_wii_u_world"), theme::regular(16.0), theme::text());
            let cross = Rect::from_center_size(bar.right_center() - vec2(22.0, 0.0), Vec2::splat(28.0));
            if crate::editor::close_button(ui, cross, egui::Id::new("wiiu-save-close")).clicked() {
                answer = Answer::Cancel;
            }
            let inner = width - 32.0;
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    widgets::labeled_text(ui, t!("common.world_name"), &mut self.name, 100.0, inner, "");
                    widgets::segmented(ui, &mut self.kind, &[t!("wiiu_save.save_folder"), t!("wiiu_save.send_to_console")], inner, true);
                    if self.kind == 1 {
                        ui.horizontal(|ui| {
                            let field = widgets::labeled_text(ui, t!("wiiu_ftp.address"), &mut self.ip, 130.0, inner - 96.0, "192.168.1.50");
                            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            ui.add_space(6.0);
                            if (widgets::button(ui, None, t!("wiiu_ftp.find"), 90.0, self.finding.is_none()).clicked() || enter) && self.finding.is_none() {
                                self.find(ctx);
                            }
                        });
                        if self.finding.is_some() {
                            ui.label(RichText::new(t!("wiiu_ftp.looking")).size(12.5).color(theme::text_muted()));
                        } else if !self.targets.is_empty() {
                            let labels: Vec<String> = self.targets.iter().map(|x| x.label()).collect();
                            let shown: Vec<&str> = labels.iter().map(String::as_str).collect();
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(t!("wiiu_save.send_to")).color(theme::text()));
                                if let Some(i) = widgets::choice_wide(ui, "wiiu-target", self.target, &shown, 280.0) {
                                    self.target = i;
                                }
                            });
                        }
                        if let Some(e) = &self.error {
                            ui.colored_label(theme::RED, e);
                        }
                    }
                    let note = if self.kind == 1 { t!("wiiu_save.send_note") } else { t!("wiiu_save.note") };
                    ui.label(RichText::new(note).size(12.5).color(theme::text_muted()));
                    let ready = self.kind == 0 || !self.targets.is_empty();
                    if widgets::primary(ui, t!("common.save"), vec2(inner, 38.0), ready).clicked() {
                        answer = Answer::Save;
                    }
                    ui.add_space(6.0);
                });
            });
        });
        answer
    }

    /// Saves the converted world's archive file `wii` as a save folder somewhere the user picks, with
    /// `thumbnail` (a PNG) for the folder's `.ext`. `Ok(None)` when nothing was picked.
    /// (Not for a world sent to a console: see `to_console`.)
    pub fn export(&self, wii: &Path, thumbnail: &[u8], settings: &Settings) -> Result<Option<String>, String> {
        let e = |e: std::io::Error| e.to_string();
        let name = file_name(self.name());
        let mut dialog = rfd::FileDialog::new();
        if Path::new(&settings.wiiu_worlds).is_dir() {
            dialog = dialog.set_directory(&settings.wiiu_worlds);
        }
        let Some(parent) = dialog.set_title(t!("wiiu_save.save_the_folder_into")).pick_folder() else { return Ok(None) };
        let dest = unused(&parent, &name, "");
        std::fs::create_dir_all(&dest).map_err(e)?;
        let save = dest.join(format!("{name}.wii"));
        std::fs::copy(wii, &save).map_err(e)?;
        mctk_console::write_wiiu_ext(&save, self.name(), thumbnail).map_err(|e| e.to_string())?;
        Ok(Some(t!("wiiu_save.saved_to", value = crate::i18n::list(&[dest.display().to_string()]))))
    }
}
