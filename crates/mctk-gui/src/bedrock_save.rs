//! The Save dialog of a Bedrock world, for one being converted or edited: its name, and whether it is saved as
//! a world folder, a `.mcworld` file, or both. A world being edited is always updated where it is, and the
//! other form can be saved beside it.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Rect, RichText, Sense, Vec2, vec2};

use crate::settings::Settings;
use crate::workspace::{copy_dir, zip_dir};
use crate::{theme, widgets};

pub enum Answer {
    Open,
    Cancel,
    Save,
}

pub struct BedrockDialog {
    name: String,
    /// The world being edited is a `.mcworld` file (`Some(true)`) or a folder; `None` when converting.
    original_is_file: Option<bool>,
    /// Converting: folder, file, or both. Editing: only the world, or the other form as well.
    kind: usize,
}

/// A world's name as a file or folder name.
pub fn file_name(name: &str) -> String {
    let safe: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    let safe = safe.trim().trim_end_matches('.').trim();
    if safe.is_empty() { t!("common.my_world").into() } else { safe.into() }
}

/// `name` in `parent` (with `ext`), numbered when that is taken.
pub fn unused(parent: &Path, name: &str, ext: &str) -> PathBuf {
    let mut path = parent.join(format!("{name}{ext}"));
    let mut n = 2;
    while path.exists() {
        path = parent.join(format!("{name} ({n}){ext}"));
        n += 1;
    }
    path
}

/// Writes a world's name into its folder: `levelname.txt` and `level.dat`.
pub fn set_world_name(world: &Path, name: &str) -> Result<(), String> {
    let e = |e: std::io::Error| e.to_string();
    let level = world.join("level.dat");
    let mut dat = mctk_bedrock::LevelDat::parse(&std::fs::read(&level).map_err(e)?).map_err(|e| e.to_string())?;
    if let Some(c) = dat.root.tag.as_compound_mut() {
        c.insert("LevelName".into(), mctk_nbt::Tag::String(name.into()));
    }
    std::fs::write(&level, dat.encode().map_err(|e| e.to_string())?).map_err(e)?;
    std::fs::write(world.join("levelname.txt"), name).map_err(e)
}

impl BedrockDialog {
    pub fn converted(world_name: String) -> Self {
        BedrockDialog { name: world_name, original_is_file: None, kind: 0 }
    }

    pub fn edited(world_name: String, original: &Path) -> Self {
        BedrockDialog { name: world_name, original_is_file: Some(original.is_file()), kind: 0 }
    }

    pub fn name(&self) -> &str {
        if self.name.trim().is_empty() { t!("common.my_world") } else { self.name.trim() }
    }

    /// Whether a world folder, and a `.mcworld` file, are to be written somewhere new.
    fn wants(&self) -> (bool, bool) {
        match self.original_is_file {
            None => (self.kind != 1, self.kind != 0),
            Some(true) => (self.kind == 1, false),
            Some(false) => (false, self.kind == 1),
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, note: Option<&str>) -> Answer {
        let mut answer = Answer::Open;
        let modal = crate::motion::modal(ctx, egui::Id::new("bedrock-save-dialog")).frame(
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
            ui.painter().text(bar.left_center() + vec2(16.0, 0.0), Align2::LEFT_CENTER, t!("bedrock_save.save_bedrock_world"), theme::regular(16.0), theme::text());
            let cross = Rect::from_center_size(bar.right_center() - vec2(22.0, 0.0), Vec2::splat(28.0));
            if crate::editor::close_button(ui, cross, egui::Id::new("bedrock-save-close")).clicked() {
                answer = Answer::Cancel;
            }
            let inner = width - 32.0;
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    widgets::labeled_text(ui, t!("common.world_name"), &mut self.name, 100.0, inner, "");
                    let kinds: &[&str] = match self.original_is_file {
                        None => &[t!("bedrock_save.world_folder"), t!("bedrock_save.mcworld_file"), t!("bedrock_save.both")],
                        Some(true) => &[t!("bedrock_save.mcworld_file"), t!("bedrock_save.also_a_world_folder")],
                        Some(false) => &[t!("bedrock_save.world_folder"), t!("bedrock_save.also_a_mcworld_file")],
                    };
                    widgets::segmented(ui, &mut self.kind, kinds, inner, true);
                    if let Some(note) = note {
                        ui.label(RichText::new(note).size(12.5).color(theme::text_muted()));
                    }
                    if widgets::primary(ui, t!("common.save"), vec2(inner, 38.0), true).clicked() {
                        answer = Answer::Save;
                    }
                    ui.add_space(6.0);
                });
            });
        });
        answer
    }

    /// Saves the world folder `world` as the dialog says, somewhere the user picks. `Ok(None)` when nothing was
    /// picked; `Ok(Some(""))` when nothing new was asked for.
    pub fn export(&self, world: &Path, settings: &Settings) -> Result<Option<String>, String> {
        let (folder, file) = self.wants();
        if !folder && !file {
            return Ok(Some(String::new()));
        }
        let name = file_name(self.name());
        let mut dialog = rfd::FileDialog::new();
        if Path::new(&settings.bedrock_worlds).is_dir() {
            dialog = dialog.set_directory(&settings.bedrock_worlds);
        }
        let mut saved = Vec::new();
        let pack = |into: &Path| zip_dir(world, into).map_err(|e| e.to_string());
        if folder {
            let Some(parent) = dialog.set_title(t!("bedrock_save.save_the_world_folder_into")).pick_folder() else { return Ok(None) };
            let dest = unused(&parent, &name, "");
            copy_dir(world, &dest).map_err(|e| e.to_string())?;
            saved.push(dest.display().to_string());
            if file {
                let dest = unused(&parent, &name, ".mcworld");
                pack(&dest)?;
                saved.push(dest.display().to_string());
            }
        } else {
            let picked = dialog
                .set_title(t!("bedrock_save.save_the_mcworld_file_as"))
                .set_file_name(format!("{name}.mcworld"))
                .add_filter(t!("bedrock_save.bedrock_world"), &["mcworld"])
                .save_file();
            let Some(dest) = picked else { return Ok(None) };
            pack(&dest)?;
            saved.push(dest.display().to_string());
        }
        Ok(Some(t!("bedrock_save.saved_to", value = crate::i18n::list(&saved))))
    }
}
