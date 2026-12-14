//! The Save dialog of a PlayStation 3 world, for one being converted or edited: its name, the game it is for
//! (Region, which names the save folder), the account, console and user it belongs to (Account ID, PSID, User ID,
//! which can be imported from a save of the game), and how it is saved. Signed on the way out unless it is saved
//! unencrypted for an emulator.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Rect, RichText, Sense, Vec2, vec2};

use mctk_console::{Ps3Random, Ps3Region};

use crate::converter::{default_png, default_ps3_icon, read_case_insensitive, utc_stamp};
use crate::settings::Settings;
use crate::{theme, widgets};

pub enum Answer {
    Open,
    Cancel,
    Save,
}
pub struct Ps3Dialog {
    region: usize,
    /// The tab shown: Region, Account ID, PSID or User ID.
    tab: usize,
    /// A save of the game imported from: its `ICON0.png` and `THUMB` become the new save's images.
    metadata: Option<PathBuf>,
    /// Shown by the console as the save's sub-title.
    world_name: String,
    account_id: String,
    psid: String,
    user_id: String,
    /// For an emulator: plain `METADATA`, no `PARAM.PFD`.
    unencrypted: bool,
    /// Only the `GAMEDATA` file, not a save folder.
    pub gamedata_only: bool,
    error: Option<String>,
    /// The save folder of an edited world, with the name and region it had.
    folder: Option<(PathBuf, String, usize)>,
}

impl Ps3Dialog {
    pub fn new(world_name: String) -> Self {
        Ps3Dialog {
            region: 0,
            tab: 0,
            metadata: None,
            world_name,
            account_id: "0".repeat(16),
            psid: "0".repeat(32),
            user_id: "00000001".into(),
            unencrypted: false,
            gamedata_only: false,
            error: None,
            folder: None,
        }
    }

    fn ids(&self) -> mctk_console::Ps3Ids {
        // All zeros is no account or console at all.
        let none = |s: &str| if s.bytes().all(|b| b == b'0') { String::new() } else { s.to_string() };
        mctk_console::Ps3Ids { account_id: none(&self.account_id), psid: none(&self.psid), user_id: self.user_id.parse().unwrap_or(0) }
    }
}

/// Keeps the files a save folder is signed with, as they first were, beside them.
fn back_up(folder: &Path) -> Result<(), String> {
    for file in ["PARAM.SFO", "PARAM.PFD", "METADATA"] {
        let (from, backup) = (folder.join(file), folder.join(format!("{file}_MCTBackup")));
        if from.is_file() && !backup.exists() {
            std::fs::copy(from, backup).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Signs a world's save folder again after its `GAMEDATA` was written, leaving an unencrypted one unencrypted.
/// A `GAMEDATA` on its own, not in a save folder, needs nothing.
pub fn resign_after_change(gamedata: &Path) -> Result<(), String> {
    let Some(folder) = gamedata.parent() else { return Ok(()) };
    let is_save = gamedata.file_name().is_some_and(|n| n.eq_ignore_ascii_case("GAMEDATA"))
        && ["PARAM.SFO", "METADATA", "THUMB"].iter().all(|f| folder.join(f).is_file());
    if !is_save {
        return Ok(());
    }
    let signed = folder.join("PARAM.PFD").is_file();
    back_up(folder)?;
    mctk_console::resign_save_folder(folder).map_err(|e| e.to_string())?;
    if !signed {
        mctk_console::unprotect_save_folder(folder).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Names of the regions, in the order of `mctk_console::Ps3Region::ALL`.
const PS3_REGION_NAMES: [&str; 5] = ["US Digital", "US Disc", "EU Digital", "EU Disc", "JP Digital"];

impl Ps3Dialog {
    pub fn show(&mut self, ctx: &egui::Context, settings: &Settings) -> Answer {
        let d = self;
        let (mut close, mut save) = (false, false);
        // The frame, title bar and close cross of the open-a-world dialogs.
        let modal = egui::Modal::new(egui::Id::new("ps3-save-dialog")).frame(
            egui::Frame::new()
                .fill(theme::card())
                .stroke(egui::Stroke::new(1.0_f32, theme::border()))
                .corner_radius(theme::radius(6)),
        );
        let width = 420.0;
        modal.show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(6.0, 10.0);
            let (bar, _) = ui.allocate_exact_size(vec2(width, 38.0), Sense::hover());
            ui.painter().text(
                bar.left_center() + vec2(16.0, 0.0),
                Align2::LEFT_CENTER,
                "Save PlayStation 3 World",
                theme::regular(16.0),
                theme::text(),
            );
            let cross = Rect::from_center_size(bar.right_center() - vec2(22.0, 0.0), Vec2::splat(28.0));
            if crate::editor::close_button(ui, cross, egui::Id::new("ps3-save-close")).clicked() {
                close = true;
            }
            let label_w = 100.0;
            let inner = width - 32.0;
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    widgets::labeled_text(ui, "World Name", &mut d.world_name, label_w, inner, "");
                    // The console's sub-title holds at most 127 UTF-8 bytes.
                    while d.world_name.len() > 127 {
                        d.world_name.pop();
                    }
                    let imported = widgets::primary(ui, "Import Metadata\u{2026}", vec2(inner, 38.0), true)
                        .on_hover_text("Fill in Region, Account ID, PSID and User ID from a save of the game that you have (a folder under PS3/SAVEDATA), and take its icon for this save.");
                    if imported.clicked() {
                        let mut dialog = rfd::FileDialog::new().set_title("Pick a PlayStation 3 save folder of the game");
                        if std::path::Path::new(&settings.ps3_worlds).is_dir() {
                            dialog = dialog.set_directory(&settings.ps3_worlds);
                        }
                        if let Some(folder) = dialog.pick_folder() {
                            match read_case_insensitive(&folder, "PARAM.SFO") {
                                Some(sfo) => {
                                    d.take_ids(&folder, &sfo);
                                    d.error = None;
                                }
                                None => d.error = Some("That folder has no PARAM.SFO".into()),
                            }
                            d.metadata = Some(folder);
                        }
                    }
                    if let Some(n) = d.metadata.as_ref().and_then(|m| m.file_name()).map(|n| n.to_string_lossy().to_string()) {
                        ui.label(RichText::new(format!("Imported from: {n}")).size(12.5).color(theme::text_muted()));
                    }
                    // One tab for each thing the save records; the field of the one chosen shows below.
                    widgets::segmented(ui, &mut d.tab, &["Region", "Account ID", "PSID", "User ID"], inner, true);
                    match d.tab {
                        0 => {
                            let names: Vec<String> = PS3_REGION_NAMES.iter().zip(Ps3Region::ALL).map(|(n, r)| format!("{n} ({})", r.title_id())).collect();
                            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
                            if let Some(i) = widgets::choice_wide(ui, "ps3-region", d.region, &refs, inner) {
                                d.region = i;
                            }
                        }
                        1 => {
                            widgets::labeled_text(ui, "Account ID", &mut d.account_id, label_w, inner, &"0".repeat(16));
                            d.account_id.retain(|c| c.is_ascii_hexdigit());
                            d.account_id.truncate(16);
                        }
                        2 => {
                            widgets::labeled_text(ui, "PSID", &mut d.psid, label_w, inner, &"0".repeat(32));
                            d.psid.retain(|c| c.is_ascii_hexdigit());
                            d.psid.truncate(32);
                        }
                        _ => {
                            widgets::labeled_text(ui, "User ID", &mut d.user_id, label_w, inner, "00000001");
                            d.user_id.retain(|c| c.is_ascii_digit());
                            d.user_id.truncate(8);
                        }
                    }
                    widgets::toggle(ui, &mut d.unencrypted, "Save unencrypted (for emulators)", !d.gamedata_only)
                        .on_hover_text("For an emulator such as RPCS3, which cannot read a console's protected files: METADATA is plain and there is no PARAM.PFD. Pick the emulator's dev_hdd0/home/00000001/savedata folder. A real PlayStation 3 will not accept it.");
                    widgets::toggle(ui, &mut d.gamedata_only, "Save GAMEDATA only", true)
                        .on_hover_text("Save just the GAMEDATA file, not a whole save folder.");
                    if let Some(e) = &d.error {
                        ui.label(RichText::new(e).size(12.5).color(theme::YELLOW));
                    }
                    if widgets::primary(ui, "Save", vec2(inner, 38.0), true).clicked() {
                        match d.ids().check() {
                            Ok(()) => save = true,
                            Err(e) => d.error = Some(e.to_string()),
                        }
                    }
                    ui.add_space(6.0);
                });
            });
        });
        if close {
            Answer::Cancel
        } else if save {
            Answer::Save
        } else {
            Answer::Open
        }
    }

    /// The dialog for a world already saved as one, filled with what its folder says.
    pub fn for_save(world_name: String, gamedata: &Path) -> Self {
        let mut d = Ps3Dialog::new(world_name);
        let Some(folder) = gamedata.parent() else { return d };
        let Some(sfo) = read_case_insensitive(folder, "PARAM.SFO") else {
            d.gamedata_only = true;
            return d;
        };
        if let Some(name) = mctk_console::read_sfo_title(&sfo) {
            d.world_name = name;
        }
        d.take_ids(folder, &sfo);
        d.unencrypted = read_case_insensitive(folder, "PARAM.PFD").is_none();
        d.folder = Some((folder.to_path_buf(), d.world_name.clone(), d.region));
        d.metadata = Some(folder.to_path_buf());
        d
    }

    /// Region, Account ID, PSID and User ID as a save folder has them.
    fn take_ids(&mut self, folder: &Path, sfo: &[u8]) {
        let ids = mctk_console::read_sfo_ids(sfo);
        self.account_id = if ids.account_id.is_empty() { "0".repeat(16) } else { ids.account_id };
        self.psid = if ids.psid.is_empty() { "0".repeat(32) } else { ids.psid };
        self.user_id = format!("{:08}", ids.user_id);
        let title = folder.file_name().and_then(|n| n.to_str()).and_then(|n| n.split("--").next()).and_then(Ps3Region::from_title_id);
        if let Some(i) = title.and_then(|r| Ps3Region::ALL.iter().position(|x| *x == r)) {
            self.region = i;
        }
    }

    fn name(&self) -> &str {
        if self.world_name.trim().is_empty() { "My World" } else { self.world_name.trim() }
    }

    /// Writes `gamedata` as the dialog says, somewhere the user picks: alone, or in a save folder (named for the
    /// game and the time, as the console names them). `None` when nothing was picked.
    pub fn write_new(&self, gamedata: Vec<u8>, settings: &Settings) -> Result<Option<String>, String> {
        if self.gamedata_only {
            let Some(path) = rfd::FileDialog::new().set_title("Save GAMEDATA as").set_file_name("GAMEDATA").save_file() else { return Ok(None) };
            std::fs::write(&path, gamedata).map_err(|e| e.to_string())?;
            return Ok(Some(format!("Saved GAMEDATA to {}", path.display())));
        }
        let mut dialog = rfd::FileDialog::new().set_title("Save the PlayStation 3 save into\u{2026}");
        if Path::new(&settings.ps3_worlds).is_dir() {
            dialog = dialog.set_directory(&settings.ps3_worlds);
        }
        let Some(parent) = dialog.pick_folder() else { return Ok(None) };
        // PARAM.SFO, METADATA and PARAM.PFD are generated and signed here, so no save of the game is needed to
        // copy them from.
        let region = Ps3Region::ALL[self.region.min(Ps3Region::ALL.len() - 1)];
        // The menu icon (320x176) and the world thumbnail (64x64) are two images; take both from the save
        // imported, else the default logo image at each size.
        let icon = self.metadata.as_ref().and_then(|m| read_case_insensitive(m, "ICON0.png")).unwrap_or_else(default_ps3_icon);
        let thumb = self.metadata.as_ref().and_then(|m| read_case_insensitive(m, "THUMB")).unwrap_or_else(|| default_png(64, 64));
        let ids = self.ids();
        let stamp = utc_stamp(std::time::SystemTime::now());
        let folder = if self.unencrypted {
            mctk_console::build_save_folder_unencrypted(gamedata, icon, thumb, region, self.name(), &stamp).and_then(|mut f| {
                mctk_console::apply_ids(&mut f, &ids, None)?;
                Ok(f)
            })
        } else {
            let random = Ps3Random::generate();
            mctk_console::build_save_folder(gamedata, icon, thumb, region, self.name(), &stamp, &random).and_then(|mut f| {
                mctk_console::apply_ids(&mut f, &ids, Some(&random))?;
                Ok(f)
            })
        };
        let dest = folder.and_then(|f| mctk_console::write_save_folder(&parent, &f)).map_err(|e| e.to_string())?;
        let how = if self.unencrypted { "an unencrypted save for an emulator" } else { "a signed save" };
        Ok(Some(format!("Saved {how} to {}", dest.display())))
    }

    /// Whether saving can update the world's own folder: it has one, and it stays the same game.
    pub fn keeps_folder(&self) -> bool {
        !self.gamedata_only && self.folder.as_ref().is_some_and(|(_, _, region)| *region == self.region)
    }

    /// Brings the world's own save folder up to date with its new `GAMEDATA`: the name and identifiers, then
    /// signed again (or left unencrypted). What they were is kept beside them.
    pub fn update_folder(&self) -> Result<(), String> {
        let Some((folder, was, _)) = &self.folder else { return Err("the world has no save folder".into()) };
        let e = |e: std::io::Error| e.to_string();
        let mctk = |e: mctk_console::Error| e.to_string();
        back_up(folder)?;
        let mut sfo = read_case_insensitive(folder, "PARAM.SFO").ok_or("the save folder has no PARAM.SFO")?;
        mctk_console::patch_sfo_ids(&mut sfo, &self.ids()).map_err(mctk)?;
        if self.name() != was {
            mctk_console::patch_sfo_title(&mut sfo, self.name()).map_err(mctk)?;
        }
        std::fs::write(folder.join("PARAM.SFO"), sfo).map_err(e)?;
        mctk_console::resign_save_folder(folder).map_err(mctk)?;
        if self.unencrypted {
            mctk_console::unprotect_save_folder(folder).map_err(mctk)?;
        }
        Ok(())
    }
}