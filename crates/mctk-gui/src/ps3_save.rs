//! The Save dialog of a PlayStation 3 world, for one being converted or edited: its name, the game it is for
//! (Region, which names the save folder), the account, console and user it belongs to (Account ID, PSID, User ID,
//! which can be imported from a save of the game), and how it is saved. Signed on the way out unless it is saved
//! unencrypted for an emulator.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Rect, RichText, Sense, Vec2, vec2};

use mctk_console::Ps3Region;

use crate::converter::{default_png, default_ps3_icon, read_case_insensitive};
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
    /// The world being converted, whose own picture is the save's thumbnail.
    world: Option<PathBuf>,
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
            world: None,
        }
    }

    /// The world the save is made from.
    pub fn with_world(mut self, world: PathBuf) -> Self {
        self.world = Some(world);
        self
    }

    fn ids(&self) -> mctk_console::Ps3Ids {
        // All zeros is no account or console at all.
        let none = |s: &str| if s.bytes().all(|b| b == b'0') { String::new() } else { s.to_string() };
        mctk_console::Ps3Ids { account_id: none(&self.account_id), psid: none(&self.psid), user_id: self.user_id.parse().unwrap_or(0) }
    }
}

use mctk_convert::route::back_up_signing as back_up;
pub use mctk_convert::route::resign_after_change;

/// Names of the regions, in the order of `mctk_console::Ps3Region::ALL`.
fn ps3_region_names() -> [&'static str; 5] {
    [t!("ps3_save.us_digital"), t!("ps3_save.us_disc"), t!("ps3_save.eu_digital"), t!("ps3_save.eu_disc"), t!("ps3_save.jp_digital")]
}

impl Ps3Dialog {
    pub fn show(&mut self, ctx: &egui::Context, settings: &Settings) -> Answer {
        let d = self;
        let (mut close, mut save) = (false, false);
        // The frame, title bar and close cross of the open-a-world dialogs.
        let modal = crate::motion::modal(ctx, egui::Id::new("ps3-save-dialog")).frame(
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
                t!("ps3_save.save_playstation_3_world"),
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
                    widgets::labeled_text(ui, t!("common.world_name"), &mut d.world_name, label_w, inner, "");
                    // The console's sub-title holds at most 127 UTF-8 bytes.
                    while d.world_name.len() > 127 {
                        d.world_name.pop();
                    }
                    let imported = widgets::primary(ui, t!("ps3_save.import_metadata"), vec2(inner, 38.0), true)
                        .on_hover_text(t!("ps3_save.fill_in_region_account_id_psid_and_user"));
                    if imported.clicked() {
                        let mut dialog = rfd::FileDialog::new().set_title(t!("ps3_save.pick_a_playstation_3_save_folder_of_the"));
                        if std::path::Path::new(&settings.ps3_worlds).is_dir() {
                            dialog = dialog.set_directory(&settings.ps3_worlds);
                        }
                        if let Some(folder) = dialog.pick_folder() {
                            match read_case_insensitive(&folder, "PARAM.SFO") {
                                Some(sfo) => {
                                    d.take_ids(&folder, &sfo);
                                    d.error = None;
                                }
                                None => d.error = Some(t!("ps3_save.that_folder_has_no_param_sfo").into()),
                            }
                            d.metadata = Some(folder);
                        }
                    }
                    if let Some(n) = d.metadata.as_ref().and_then(|m| m.file_name()).map(|n| n.to_string_lossy().to_string()) {
                        ui.label(RichText::new(t!("ps3_save.imported_from", n = n)).size(12.5).color(theme::text_muted()));
                    }
                    // One tab for each thing the save records; the field of the one chosen shows below.
                    widgets::segmented(ui, &mut d.tab, &[t!("ps3_save.region"), t!("ps3_save.account_id"), t!("ps3_save.psid"), t!("ps3_save.user_id")], inner, true);
                    match d.tab {
                        0 => {
                            let names: Vec<String> = ps3_region_names().iter().zip(Ps3Region::ALL).map(|(n, r)| format!("{n} ({})", r.title_id())).collect();
                            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
                            if let Some(i) = widgets::choice_wide(ui, "ps3-region", d.region, &refs, inner) {
                                d.region = i;
                            }
                        }
                        1 => {
                            widgets::labeled_text(ui, t!("ps3_save.account_id"), &mut d.account_id, label_w, inner, &"0".repeat(16));
                            d.account_id.retain(|c| c.is_ascii_hexdigit());
                            d.account_id.truncate(16);
                        }
                        2 => {
                            widgets::labeled_text(ui, t!("ps3_save.psid"), &mut d.psid, label_w, inner, &"0".repeat(32));
                            d.psid.retain(|c| c.is_ascii_hexdigit());
                            d.psid.truncate(32);
                        }
                        _ => {
                            widgets::labeled_text(ui, t!("ps3_save.user_id"), &mut d.user_id, label_w, inner, "00000001");
                            d.user_id.retain(|c| c.is_ascii_digit());
                            d.user_id.truncate(8);
                        }
                    }
                    widgets::toggle(ui, &mut d.unencrypted, t!("ps3_save.save_unencrypted_for_emulators"), !d.gamedata_only)
                        .on_hover_text(t!("ps3_save.for_an_emulator_such_as_rpcs3_which"));
                    widgets::toggle(ui, &mut d.gamedata_only, t!("ps3_save.save_gamedata_only"), true)
                        .on_hover_text(t!("ps3_save.save_just_the_gamedata_file_not_a_whole"));
                    if let Some(e) = &d.error {
                        ui.label(RichText::new(e).size(12.5).color(theme::YELLOW));
                    }
                    if widgets::primary(ui, t!("common.save"), vec2(inner, 38.0), true).clicked() {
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
        if self.world_name.trim().is_empty() { t!("common.my_world") } else { self.world_name.trim() }
    }

    /// Writes `gamedata` as the dialog says, somewhere the user picks: alone, or in a save folder (named for the
    /// game and the time, as the console names them). `None` when nothing was picked.
    pub fn write_new(&self, gamedata: Vec<u8>, settings: &Settings) -> Result<Option<String>, String> {
        if self.gamedata_only {
            let Some(path) = rfd::FileDialog::new().set_title(t!("ps3_save.save_gamedata_as")).set_file_name("GAMEDATA").save_file() else { return Ok(None) };
            std::fs::write(&path, gamedata).map_err(|e| e.to_string())?;
            return Ok(Some(t!("ps3_save.saved_gamedata_to", path = path.display())));
        }
        let mut dialog = rfd::FileDialog::new().set_title(t!("ps3_save.save_the_playstation_3_save_into"));
        if Path::new(&settings.ps3_worlds).is_dir() {
            dialog = dialog.set_directory(&settings.ps3_worlds);
        }
        let Some(parent) = dialog.pick_folder() else { return Ok(None) };
        // PARAM.SFO, METADATA and PARAM.PFD are generated and signed here, so no save of the game is needed to
        // copy them from.
        let region = Ps3Region::ALL[self.region.min(Ps3Region::ALL.len() - 1)];
        // The menu icon (320x176) and the world thumbnail (64x64) are two images: MCToolKit's logo at each size.
        // Importing a save is for its account, region and console; it does not replace them with the images of the
        // save imported.
        // (An edited world saved again as a new folder gets them too: whatever picture it had, it is MCToolKit's now.)
        let icon = default_ps3_icon();
        let thumb = self.world.as_deref().map(mctk_convert::route::world_thumbnail).unwrap_or_else(|| default_png(64, 64));
        // The players take the names of the imported save's accounts: the game reads only its own console's.
        let gamedata = match self.metadata.as_deref().map(|m| mctk_convert::rename_ps3_players(&gamedata, m)) {
            Some(Ok(Some((renamed, _)))) => renamed,
            _ => gamedata,
        };
        let save = mctk_convert::route::Ps3Save { ids: self.ids(), unencrypted: self.unencrypted };
        let folder = mctk_convert::route::ps3_save_folder(gamedata, icon, thumb, region, self.name(), &save);
        let dest = folder.and_then(|f| mctk_console::write_save_folder(&parent, &f)).map_err(|e| e.to_string())?;
        let how = if self.unencrypted { t!("ps3_save.an_unencrypted_save_for_an_emulator") } else { t!("ps3_save.a_signed_save") };
        Ok(Some(t!("ps3_save.saved_to", how = how, dest = dest.display())))
    }

    /// Whether saving can update the world's own folder: it has one, and it stays the same game.
    pub fn keeps_folder(&self) -> bool {
        !self.gamedata_only && self.folder.as_ref().is_some_and(|(_, _, region)| *region == self.region)
    }

    /// Brings the world's own save folder up to date with its new `GAMEDATA`: the name and identifiers, then
    /// signed again (or left unencrypted). What they were is kept beside them.
    pub fn update_folder(&self) -> Result<(), String> {
        let Some((folder, was, _)) = &self.folder else { return Err(t!("ps3_save.the_world_has_no_save_folder").into()) };
        let e = |e: std::io::Error| e.to_string();
        let mctk = |e: mctk_console::Error| e.to_string();
        // (The save just before this has kept them already: what lies there now is that save's own work.)
        if !folder.join(format!("PARAM.SFO_MCTBackup_{}", mctk_console::backup_stamp())).exists() {
            back_up(folder)?;
        }
        let mut sfo = read_case_insensitive(folder, "PARAM.SFO").ok_or(t!("ps3_save.the_save_folder_has_no_param_sfo"))?;
        mctk_console::patch_sfo_ids(&mut sfo, &self.ids()).map_err(mctk)?;
        mctk_console::patch_sfo_detail(&mut sfo, mctk_console::PS3_DETAIL).map_err(mctk)?;
        if self.name() != was {
            mctk_console::patch_sfo_title(&mut sfo, self.name()).map_err(mctk)?;
        }
        std::fs::write(folder.join("PARAM.SFO"), sfo).map_err(e)?;
        mctk_convert::route::put_ps3_logos(folder)?;
        mctk_console::resign_save_folder(folder).map_err(mctk)?;
        if self.unencrypted {
            mctk_console::unprotect_save_folder(folder).map_err(mctk)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Saving a world into its own save folder keeps each of its files once, as it was before: put back, they are a whole save.
    #[test]
    fn a_save_folder_is_kept_once_and_whole() {
        let dir = std::env::temp_dir().join(format!("mctk-ps3-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let made = mctk_convert::route::ps3_save_folder(vec![7; 5000], default_ps3_icon(), default_png(32, 32), Ps3Region::ALL[0], "World", &Default::default());
        let folder = mctk_console::write_save_folder(&dir, &made.unwrap()).unwrap();
        let gamedata = folder.join("GAMEDATA");
        {
            // (As the Save dialog does it: the world, then its folder.)
            let _stamp = mctk_console::pin_backup_stamp();
            mctk_console::back_up_file(&gamedata).unwrap();
            std::fs::write(&gamedata, vec![8; 6000]).unwrap();
            resign_after_change(&gamedata).unwrap();
            Ps3Dialog::for_save("World".into(), &gamedata).update_folder().unwrap();
        }
        assert_eq!(mctk_console::verify_save_folder(&folder).unwrap(), 6000);
        let back = dir.join("back");
        std::fs::create_dir_all(&back).unwrap();
        for e in std::fs::read_dir(&folder).unwrap().flatten() {
            if let Some((name, _)) = e.file_name().to_string_lossy().split_once("_MCTBackup_") {
                assert!(!back.join(name).exists(), "{name} is there twice");
                std::fs::copy(e.path(), back.join(name)).unwrap();
            }
        }
        assert_eq!(mctk_console::verify_save_folder(&back).unwrap(), 5000);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
