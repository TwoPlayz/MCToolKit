//! The Save dialog of an Xbox 360 world: as `savegame.dat`, or as a `.bin` package with the name the console
//! lists it by and the profile, storage device and console it belongs to (which can be imported from a save or
//! profile of the user's). The title name is the game's and is not asked for.

use std::path::{Path, PathBuf};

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
        return Err(format!("{what} is {} hex digits", N * 2));
    }
    for (i, b) in id.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).map_err(|_| format!("{what} is {} hex digits", N * 2))?;
    }
    Ok(Some(id))
}

/// The start of a package, which holds its details.
fn header_of(file: &Path) -> Result<PackageDetails, String> {
    let mut header = Vec::new();
    std::fs::File::open(file)
        .and_then(|f| std::io::Read::read_to_end(&mut std::io::Read::take(f, 0x2000), &mut header))
        .map_err(|e| e.to_string())?;
    mctk_console::package_details(&header).map_err(|e| e.to_string())
}

/// The newest `.bin` of a Minecraft saved game in `folder`.
fn newest_save(folder: &Path) -> Option<PathBuf> {
    let is_save = |p: &Path| {
        let mut header = [0u8; 0x364];
        std::fs::File::open(p).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut header)).is_ok()
            && mctk_console::is_package(&header)
            && header[0x344..0x348] == 1u32.to_be_bytes()
            && header[0x360..0x364] == 0x5841_11F7u32.to_be_bytes()
    };
    std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("bin")) && is_save(&e.path()))
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
        .map(|e| e.path())
}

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
                    details.profile = unhex(stem, "Profile ID").ok().flatten();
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
            profile: unhex(&self.profile, "Profile ID")?,
            device: unhex(&self.device, "Device ID")?,
            console: unhex(&self.console, "Console ID")?,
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
            ui.painter().text(bar.left_center() + vec2(16.0, 0.0), Align2::LEFT_CENTER, "Save Xbox 360 World", theme::regular(16.0), theme::text());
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
                    widgets::segmented(ui, &mut kind, &["savegame.dat", ".bin package"], inner, true);
                    self.bin = kind == 1;
                    if self.bin {
                        widgets::labeled_text(ui, "Display Name", &mut self.name, label_w, inner, "");
                        while self.name.encode_utf16().count() > 63 {
                            self.name.pop();
                        }
                        for (label, value, digits) in [("Profile ID", &mut self.profile, 16), ("Device ID", &mut self.device, 40), ("Console ID", &mut self.console, 10)] {
                            widgets::labeled_text(ui, label, value, label_w, inner, &"0".repeat(digits));
                            value.retain(|c| c.is_ascii_hexdigit());
                            value.truncate(digits);
                        }
                        let import = widgets::primary(ui, "Import from .bin or Profile\u{2026}", vec2(inner, 38.0), true)
                            .on_hover_text("Fill in Profile ID, Device ID and Console ID from a save or a profile off your console.");
                        if import.clicked() {
                            let mut dialog = rfd::FileDialog::new().set_title("Pick an Xbox 360 save or profile");
                            if Path::new(&settings.xbox_worlds).is_dir() {
                                dialog = dialog.set_directory(&settings.xbox_worlds);
                            }
                            // (A profile has no extension.)
                            if let Some(file) = dialog.pick_file() {
                                self.import(&file);
                            }
                        }
                        if let Some(name) = &self.imported {
                            ui.label(RichText::new(format!("Imported from: {name}")).size(12.5).color(theme::text_muted()));
                        }
                        let signing = if mctk_console::keyvault::exists() {
                            "Signed with the built-in keyvault."
                        } else {
                            "No keyvault available: the .bin is left unsigned, which a retail console rejects."
                        };
                        ui.label(RichText::new(signing).size(12.5).color(theme::text_muted()));
                    }
                    if let Some(note) = note {
                        ui.label(RichText::new(note).size(12.5).color(theme::text_muted()));
                    }
                    if let Some(e) = &self.error {
                        ui.label(RichText::new(e).size(12.5).color(theme::YELLOW));
                    }
                    if widgets::primary(ui, "Save", vec2(inner, 38.0), true).clicked() {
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