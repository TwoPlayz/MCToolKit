//! The Save dialog of an Xbox 360 world: as `savegame.dat`, or as a `.bin` package with the name the console
//! lists it by and the profile, storage device and console it belongs to (which can be imported from a save or
//! profile of the user's). The title name is the game's and is not asked for.

use std::path::Path;

use eframe::egui::{self, Align2, Rect, RichText, Sense, Vec2, vec2};

use mctk_console::PackageDetails;

use crate::settings::Settings;
use crate::{theme, widgets};

pub struct XboxDialog {
    /// A `.bin` package, rather than `savegame.dat`.
    pub bin: bool,
    name: String,
    profile: String,
    device: String,
    console: String,
    imported: Option<String>,
    error: Option<String>,
}

pub enum Answer {
    Open,
    Cancel,
    Save,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

/// An identifier typed as hex: empty (or all zeros) is "as it is", anything else must be whole.
fn unhex<const N: usize>(text: &str, what: &str) -> Result<Option<[u8; N]>, String> {
    if text.bytes().all(|b| b == b'0') {
        return Ok(None);
    }
    let mut id = [0u8; N];
    if text.len() != N * 2 || !text.is_ascii() {
        return Err(t!("xbox_save.is_hex_digits", what = what, value = N * 2));
    }
    for (i, b) in id.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).map_err(|_| t!("xbox_save.is_hex_digits", what = what, value = N * 2))?;
    }
    Ok(Some(id))
}

use mctk_convert::route::{newest_minecraft_package as newest_save, package_details_of as header_of};

impl XboxDialog {
    /// `package` is the `.bin` the world came from, whose details fill the fields. Without one, the
    /// identifiers are those of the newest Minecraft `.bin` in `folder` (the user's Xbox 360 worlds).
    pub fn new(world_name: String, package: Option<&Path>, folder: &str) -> Self {
        let mut dialog = XboxDialog {
            bin: package.is_some(),
            name: world_name,
            profile: String::new(),
            device: String::new(),
            console: String::new(),
            imported: None,
            error: None,
        };
        if let Some(details) = package.and_then(|p| header_of(p).ok()) {
            if let Some(name) = details.name.clone() {
                dialog.name = name;
            }
            dialog.take_ids(&details);
        } else if let Some(other) = newest_save(Path::new(folder)) {
            dialog.import(&other);
        }
        dialog
    }

    fn take_ids(&mut self, details: &PackageDetails) {
        if let Some(id) = details.profile {
            self.profile = hex(&id);
        }
        if let Some(id) = details.device {
            self.device = hex(&id);
        }
        if let Some(id) = details.console {
            self.console = hex(&id);
        }
    }

    /// The identifiers of a save (`.bin`) or a profile picked by the user.
    fn import(&mut self, file: &Path) {
        match header_of(file) {
            Ok(mut details) => {
                // A profile is a file named by its identifier.
                if details.profile.is_none() {
                    let stem = file.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                    details.profile = unhex(stem, t!("xbox_save.profile_id")).ok().flatten();
                }
                self.take_ids(&details);
                self.imported = file.file_name().map(|n| n.to_string_lossy().to_string());
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    pub fn details(&self) -> Result<PackageDetails, String> {
        Ok(PackageDetails {
            name: Some(self.name.trim().to_string()).filter(|n| !n.is_empty()),
            profile: unhex(&self.profile, t!("xbox_save.profile_id"))?,
            device: unhex(&self.device, t!("xbox_save.device_id"))?,
            console: unhex(&self.console, t!("xbox_save.console_id"))?,
        })
    }

    pub fn show(&mut self, ctx: &egui::Context, settings: &Settings, note: Option<&str>) -> Answer {
        let mut answer = Answer::Open;
        let modal = egui::Modal::new(egui::Id::new("xbox-save-dialog")).frame(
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
            ui.painter().text(bar.left_center() + vec2(16.0, 0.0), Align2::LEFT_CENTER, t!("xbox_save.save_xbox_360_world"), theme::regular(16.0), theme::text());
            let cross = Rect::from_center_size(bar.right_center() - vec2(22.0, 0.0), Vec2::splat(28.0));
            if crate::editor::close_button(ui, cross, egui::Id::new("xbox-save-close")).clicked() {
                answer = Answer::Cancel;
            }
            let label_w = 100.0;
            let inner = width - 32.0;
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    let mut kind = usize::from(self.bin);
                    widgets::segmented(ui, &mut kind, &["savegame.dat", t!("xbox_save.bin_package")], inner, true);
                    self.bin = kind == 1;
                    if self.bin {
                        widgets::labeled_text(ui, t!("common.display_name"), &mut self.name, label_w, inner, "");
                        while self.name.encode_utf16().count() > 63 {
                            self.name.pop();
                        }
                        for (label, value, digits) in [(t!("xbox_save.profile_id"), &mut self.profile, 16), (t!("xbox_save.device_id"), &mut self.device, 40), (t!("xbox_save.console_id"), &mut self.console, 10)] {
                            widgets::labeled_text(ui, label, value, label_w, inner, &"0".repeat(digits));
                            value.retain(|c| c.is_ascii_hexdigit());
                            value.truncate(digits);
                        }
                        let import = widgets::primary(ui, t!("xbox_save.import_from_bin_or_profile"), vec2(inner, 38.0), true)
                            .on_hover_text(t!("xbox_save.fill_in_profile_id_device_id_and_console"));
                        if import.clicked() {
                            let mut dialog = rfd::FileDialog::new().set_title(t!("xbox_save.pick_an_xbox_360_save_or_profile"));
                            if Path::new(&settings.xbox_worlds).is_dir() {
                                dialog = dialog.set_directory(&settings.xbox_worlds);
                            }
                            // (A profile has no extension.)
                            if let Some(file) = dialog.pick_file() {
                                self.import(&file);
                            }
                        }
                        if let Some(name) = &self.imported {
                            ui.label(RichText::new(t!("xbox_save.imported_from", name = name)).size(12.5).color(theme::text_muted()));
                        }
                        let signing = if mctk_console::keyvault::exists() {
                            t!("xbox_save.signed_with_the_built_in_keyvault")
                        } else {
                            t!("xbox_save.no_keyvault_available_the_bin_is_left")
                        };
                        ui.label(RichText::new(signing).size(12.5).color(theme::text_muted()));
                    }
                    if let Some(note) = note {
                        ui.label(RichText::new(note).size(12.5).color(theme::text_muted()));
                    }
                    if let Some(e) = &self.error {
                        ui.label(RichText::new(e).size(12.5).color(theme::YELLOW));
                    }
                    if widgets::primary(ui, t!("common.save"), vec2(inner, 38.0), true).clicked() {
                        match self.details() {
                            Err(e) if self.bin => self.error = Some(e),
                            _ => answer = Answer::Save,
                        }
                    }
                    ui.add_space(6.0);
                });
            });
        });
        answer
    }
}

/// The built-in keyvault. `None` (there is none) leaves a `.bin` unsigned.
pub fn keyvault() -> Result<Option<Vec<u8>>, String> {
    mctk_console::keyvault::load()
}