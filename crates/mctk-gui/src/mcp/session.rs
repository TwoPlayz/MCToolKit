//! The AI server's own state and the tools that are not about one world's contents: listing,
//! opening, saving and closing worlds, undo, backups, names of blocks and items, settings and
//! the command line (converter, pruner, NBT files, console saves).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use super::tools::{self, text};
use super::{live, safety};
use crate::edit::states;
use crate::edit::tools::Clipboard;
use crate::settings::Settings;
use crate::workspace::{Workspace, copy_dir};
use crate::world_picker::UiEdition;

/// The most text one command's output is given back as.
const OUTPUT: usize = 30_000;
const EDITIONS: [(&str, UiEdition); 5] =
    [("java", UiEdition::Java), ("bedrock", UiEdition::Bedrock), ("xbox360", UiEdition::Xbox360), ("ps3", UiEdition::Ps3), ("wiiu", UiEdition::WiiU)];

pub fn edition_name(edition: UiEdition) -> &'static str {
    EDITIONS.iter().find(|e| e.1 == edition).map_or("java", |e| e.0)
}

pub fn edition_named(name: &str) -> Result<UiEdition, String> {
    EDITIONS.iter().find(|e| e.0 == name).map(|e| e.1).ok_or_else(|| format!("unknown edition '{name}' (java, bedrock, xbox360, ps3 or wiiu)"))
}

/// Which edition's screen a world at `path` opens in.
fn edition_of(path: &Path) -> Result<UiEdition, String> {
    match mctk_world::detect(path) {
        Some(mctk_world::Edition::Java) => Ok(UiEdition::Java),
        Some(mctk_world::Edition::Bedrock) => Ok(UiEdition::Bedrock),
        Some(mctk_world::Edition::Console) => match mctk_console::ConsoleSave::peek(path).map_err(|e| e.to_string())?.platform {
            mctk_console::Platform::Xbox360 => Ok(UiEdition::Xbox360),
            mctk_console::Platform::Ps3 => Ok(UiEdition::Ps3),
            mctk_console::Platform::WiiU => Ok(UiEdition::WiiU),
            other => Err(format!("{other:?} saves cannot be opened")),
        },
        None => Err(format!("{} is not a world this app knows (a Java or Bedrock folder, a .mcworld, or a console save)", path.display())),
    }
}

/// Everything a save of `ws` writes: the world itself and, for a console save kept elsewhere
/// (an Xbox 360 `.bin`), the file taken out of it.
pub fn written_by_save(ws: &Workspace) -> Vec<PathBuf> {
    let mut all = vec![ws.original.clone()];
    if let Some(file) = ws.console_file()
        && !safety::overlaps(&file, &ws.original)
    {
        all.push(file);
    }
    all
}

fn stamp_of(ws: &Workspace) -> u64 {
    written_by_save(ws).iter().fold(0, |h, p| h.rotate_left(17) ^ safety::stamp(p))
}

/// Whether `ws` was unpacked from an Xbox 360 `.bin`: saving writes the unpacked copy, which is in
/// the temporary folder, so the result has to be copied out.
fn unpacked(ws: &Workspace) -> bool {
    written_by_save(ws).len() > 1
}

/// Bedrock's Optimize on Save, when `save_world` asks for it.
pub(super) fn ask_optimize(ws: &mut Workspace, args: &Value) -> Result<(), String> {
    if args["optimize"].as_bool() == Some(true) {
        if ws.bedrock.is_none() {
            return Err("`optimize` compacts a Bedrock world's database; other worlds have none".into());
        }
        ws.optimize_on_save = true;
    }
    Ok(())
}

/// Writes the world, after backing it up the first time (`backed_up` remembers that).
/// `export_to` (Xbox 360 only) also writes the saved `savegame.dat` to that new file.
pub fn save_workspace(app_dir: &Path, ws: &mut Workspace, backed_up: &mut Vec<PathBuf>, export_to: Option<&str>) -> Result<Value, String> {
    if let Some(to) = export_to {
        if !ws.is_xbox360() {
            return Err("export_to is for Xbox 360 saves; other editions save to the world itself (use open_world with copy_to to work on a copy)".into());
        }
        if Path::new(to).exists() {
            return Err(format!("{to} already exists"));
        }
    } else if unpacked(ws) {
        return Err("this world is inside an Xbox 360 .bin, which is not written here: give export_to, a new savegame.dat file for the changed save (the user packs it into the .bin with the app's Save dialog)".into());
    }
    for target in written_by_save(ws) {
        if let Some(why) = safety::game_has_open(&target) {
            return Err(why);
        }
    }
    // (A `.bin` stays as it was, so it needs no backup.)
    if backed_up.is_empty() && !unpacked(ws) {
        for target in written_by_save(ws) {
            backed_up.push(safety::back_up(app_dir, &target, &ws.name)?);
        }
    }
    let message = ws.save()?;
    let mut out = json!({"saved": message});
    if !backed_up.is_empty() {
        out["backup"] = backed_up.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().into();
    }
    if let Some(to) = export_to {
        if let Some(parent) = Path::new(to).parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        ws.copy_save_to(Path::new(to))?;
        out["exported_to"] = to.into();
    }
    if ws.package().is_some() {
        out["note"] = "this world came out of an Xbox 360 .bin package, which is unchanged: put the saved savegame.dat into it with the app's Save dialog".into();
    }
    Ok(out)
}

struct Local {
    ws: Box<Workspace>,
    /// What the files were like when read or last written.
    stamp: u64,
    backed_up: Vec<PathBuf>,
}

enum Held {
    Local(Local),
    /// Open in the running app, which does the work.
    App { path: PathBuf, edition: &'static str },
}

impl Held {
    fn path(&self) -> &Path {
        match self {
            Held::Local(l) => &l.ws.original,
            Held::App { path, .. } => path,
        }
    }
}

pub struct Session {
    app_dir: PathBuf,
    settings: Settings,
    worlds: Vec<(String, Held)>,
    next: u32,
    clipboard: Option<Clipboard>,
    presence: safety::Presence,
}

impl Session {
    pub fn new(app_dir: PathBuf, settings: Settings) -> Session {
        let presence = safety::Presence::new(&app_dir);
        Session { app_dir, settings, worlds: Vec::new(), next: 1, clipboard: None, presence }
    }

    /// Runs one tool.
    pub fn call(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        let out = if tools::WORLD_TOOLS.contains(&name) { self.world_tool(name, args) } else { self.app_tool(name, args) };
        let open: Vec<PathBuf> = self.worlds.iter().filter(|&w| matches!(w.1, Held::Local(_))).map(|w| w.1.path().to_path_buf()).collect();
        self.presence.set(false, None, &open);
        out
    }

    fn app_tool(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        match name {
            "list_worlds" => self.list_worlds(args),
            "open_world" => self.open_world(args),
            "open_worlds" => Ok(self.open_worlds()),
            "close_world" => self.close_world(args),
            "save_world" => self.save_world(args),
            "undo" => self.undo(args, false),
            "redo" => self.undo(args, true),
            "list_backups" => Ok(json!({"backups": safety::backups(&self.app_dir)})),
            "restore_backup" => {
                let (backup, to) = (PathBuf::from(text(args, "backup")?), PathBuf::from(text(args, "to")?));
                safety::restore(&self.app_dir, &backup, &to)?;
                Ok(json!({"restored_to": to.display().to_string()}))
            }
            "list_blocks" => Ok(list_blocks(args)),
            "block_info" => block_info(args),
            "list_items" => Ok(list_items(args)),
            "list_entities" => Ok(list_entities(args)),
            "list_biomes" => Ok(filtered(mctk_mapping::mappings().java_biome_names().map(str::to_string), args)),
            "get_settings" => Ok(self.get_settings()),
            "set_setting" => self.set_setting(args),
            "run_command" => self.run_command(args),
            "check_for_updates" => check_for_updates(),
            "install_update" => install_update(args),
            "update_mappings" => {
                let line = crate::mapping_update::check(&self.settings.working_dir().join("mappings"))?;
                if let Some(folder) = crate::mapping_update::installed(&self.settings.working_dir().join("mappings")) {
                    mctk_registry::updates::use_folder(folder);
                }
                Ok(json!({"mappings": line}))
            }
            "resource_pack" => Ok(resource_pack(&self.settings.working_dir(), args["download"].as_bool() == Some(true))),
            _ => Err(format!("there is no tool named '{name}'")),
        }
    }

    fn list_worlds(&mut self, args: &Value) -> Result<Value, String> {
        self.settings = Settings::load();
        let wanted = args["edition"].as_str().map(edition_named).transpose()?;
        let mut out = Vec::new();
        for (name, edition) in EDITIONS {
            if wanted.is_some_and(|w| w != edition) {
                continue;
            }
            for (world, path, played) in crate::world_picker::installed(&self.settings, edition) {
                out.push(json!({"name": world, "edition": name, "path": path.display().to_string(), "last_played_unix": played, "open_in_a_game": safety::game_has_open(&path).is_some()}));
            }
        }
        let in_app: Vec<String> = safety::instances(&self.app_dir).iter().filter(|i| i.app).flat_map(|i| i.worlds.iter().map(|w| w.display().to_string())).collect();
        Ok(json!({"worlds": out, "open_in_the_app": in_app, "note": "from the worlds folders in the app's Settings; open_world also takes any other path"}))
    }

    /// The running app's live link, when the user turned it on.
    fn app_link(&self) -> Option<(u16, String)> {
        safety::instances(&self.app_dir).into_iter().filter(|i| i.app).find_map(|i| i.live)
    }

    fn add(&mut self, held: Held) -> String {
        let id = format!("w{}", self.next);
        self.next += 1;
        self.worlds.push((id.clone(), held));
        id
    }

    fn open_world(&mut self, args: &Value) -> Result<Value, String> {
        self.settings = Settings::load();
        let asked = args["edition"].as_str().map(edition_named).transpose()?;
        let mut path = match args["path"].as_str().filter(|p| !p.is_empty()) {
            Some(p) => PathBuf::from(p),
            None => {
                let name = text(args, "name").map_err(|_| "give `path`, or the `name` list_worlds shows".to_string())?;
                let found: Vec<PathBuf> = EDITIONS
                    .iter()
                    .filter(|e| asked.is_none_or(|a| a == e.1))
                    .flat_map(|e| crate::world_picker::installed(&self.settings, e.1))
                    .filter(|w| w.0.eq_ignore_ascii_case(name))
                    .map(|w| w.1)
                    .collect();
                match found.len() {
                    1 => found[0].clone(),
                    0 => return Err(format!("no world named '{name}' in the worlds folders")),
                    _ => return Err(format!("more than one world is named '{name}'; give `path`: {}", found.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "))),
                }
            }
        };
        if !path.exists() {
            return Err(format!("{} does not exist", path.display()));
        }
        if let Some(to) = args["copy_to"].as_str().filter(|p| !p.is_empty()) {
            path = copy_world(&path, Path::new(to))?;
        }
        let edition = match asked {
            Some(e) => e,
            None => edition_of(&path)?,
        };
        if let Some((id, _)) = self.worlds.iter().find(|w| safety::normal(w.1.path()) == safety::normal(&path)) {
            return Err(format!("that world is already open as {id}"));
        }
        let holder = safety::open_by_other(&self.app_dir, &path);
        let in_app = match args["in_app"].as_bool() {
            Some(asked) => asked,
            None => holder.as_ref().is_some_and(|h| h.app && h.live.is_some()),
        };
        if in_app {
            let link = self.app_link().ok_or("the app is not running with its AI link on: start MCToolKit and turn on Settings > AI assistant > Let AI work in this window")?;
            let mut out = live::request(&link, "open_world", &json!({"path": path.display().to_string(), "edition": edition_name(edition)}))?;
            let id = self.add(Held::App { path, edition: edition_name(edition) });
            out["world"] = id.into();
            out["where"] = "in the running app: the user sees changes as they are made".into();
            return Ok(out);
        }
        let mut ws = Workspace::open(&path, edition, &self.settings, false, false)?;
        let stamp = stamp_of(&ws);
        let mut out = tools::world_tool(&mut ws, "world_info", &json!({}))?;
        let id = self.add(Held::Local(Local { ws: Box::new(ws), stamp, backed_up: Vec::new() }));
        out["world"] = id.into();
        if let Some(why) = safety::game_has_open(&path) {
            out["warning"] = format!("{why} Reading may show old data, and writing is refused until then.").into();
        }
        if let Some(h) = holder {
            let who = if h.app { "The MCToolKit app" } else { "Another AI server" };
            out["warning"] = format!("{who} also has this world open: writing is refused while it does").into();
        }
        Ok(out)
    }

    fn open_worlds(&self) -> Value {
        let worlds: Vec<Value> = self
            .worlds
            .iter()
            .map(|(id, held)| match held {
                Held::Local(l) => json!({"world": id, "name": l.ws.name, "edition": edition_name(l.ws.edition), "path": l.ws.original.display().to_string(), "unsaved": l.ws.dirty()}),
                Held::App { path, edition } => json!({"world": id, "edition": edition, "path": path.display().to_string(), "in_app": true}),
            })
            .collect();
        json!({"worlds": worlds})
    }

    fn index(&self, args: &Value) -> Result<usize, String> {
        match args["world"].as_str() {
            Some(id) => self.worlds.iter().position(|w| w.0 == id).ok_or_else(|| format!("no open world '{id}' (see open_worlds)")),
            None if self.worlds.len() == 1 => Ok(0),
            None if self.worlds.is_empty() => Err("no world is open: use open_world first".into()),
            None => Err("more than one world is open: give `world`".into()),
        }
    }

    /// Sends a call for a world that is open in the running app to it.
    fn forward(&self, path: &Path, name: &str, args: &Value) -> Result<Value, String> {
        let link = self.app_link().ok_or("the app is no longer running with its AI link on; close_world, then open it again")?;
        let mut args = args.clone();
        if !args.is_object() {
            args = json!({});
        }
        args["path"] = path.display().to_string().into();
        live::request(&link, name, &args)
    }

    fn close_world(&mut self, args: &Value) -> Result<Value, String> {
        let i = self.index(args)?;
        if let Held::Local(l) = &self.worlds[i].1
            && l.ws.dirty()
            && args["discard"].as_bool() != Some(true)
        {
            return Err("there are unsaved changes: save_world first, or pass discard: true to throw them away".into());
        }
        let (id, held) = self.worlds.remove(i);
        let note = if matches!(held, Held::App { .. }) { "it stays open in the app" } else { "closed" };
        Ok(json!({"world": id, "result": note}))
    }

    fn save_world(&mut self, args: &Value) -> Result<Value, String> {
        let i = self.index(args)?;
        let app_dir = self.app_dir.clone();
        if let Held::App { path, .. } = &self.worlds[i].1 {
            return self.forward(path, "save_world", args);
        }
        let Held::Local(l) = &mut self.worlds[i].1 else { unreachable!() };
        ask_optimize(&mut l.ws, args)?;
        if !l.ws.dirty() {
            return Err("there is nothing to save".into());
        }
        if let Some(other) = safety::open_by_other(&app_dir, &l.ws.original) {
            let who = if other.app { "The MCToolKit app" } else { "Another AI server" };
            return Err(format!("{who} has this world open; close it there first (or open it with in_app: true)"));
        }
        if stamp_of(&l.ws) != l.stamp {
            return Err("the world changed on disk since it was opened (a game or another program wrote to it): close_world with discard: true, open it again and redo the changes".into());
        }
        let out = save_workspace(&app_dir, &mut l.ws, &mut l.backed_up, args["export_to"].as_str())?;
        l.stamp = stamp_of(&l.ws);
        Ok(out)
    }

    fn undo(&mut self, args: &Value, redo: bool) -> Result<Value, String> {
        let i = self.index(args)?;
        if let Held::App { path, .. } = &self.worlds[i].1 {
            return self.forward(path, if redo { "redo" } else { "undo" }, args);
        }
        let Held::Local(l) = &mut self.worlds[i].1 else { unreachable!() };
        undo_steps(&mut l.ws, args, redo)
    }

    fn world_tool(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        let i = self.index(args)?;
        if let Held::App { path, .. } = &self.worlds[i].1 {
            return self.forward(path, name, args);
        }
        let app_dir = self.app_dir.clone();
        let Held::Local(l) = &mut self.worlds[i].1 else { unreachable!() };
        if !tools::READ_ONLY.contains(&name) {
            if let Some(why) = safety::game_has_open(&l.ws.original) {
                return Err(why);
            }
            if safety::open_by_other(&app_dir, &l.ws.original).is_some() {
                return Err("the app or another AI server has this world open: close it there, or open it with in_app: true".into());
            }
        }
        // The clipboard is one for all open worlds, so blocks can be carried between them.
        if name == "paste" {
            l.ws.map.clipboard = self.clipboard.clone();
        }
        let out = tools::world_tool(&mut l.ws, name, args);
        if out.is_ok() && matches!(name, "copy" | "cut" | "import_schematic") {
            self.clipboard = l.ws.map.clipboard.clone();
        }
        out
    }

    fn get_settings(&mut self) -> Value {
        self.settings = Settings::load();
        let s = &self.settings;
        json!({
            "java_worlds": s.java_worlds, "bedrock_worlds": s.bedrock_worlds, "xbox_worlds": s.xbox_worlds,
            "ps3_worlds": s.ps3_worlds, "wiiu_worlds": s.wiiu_worlds, "wiiu_ip": s.wiiu_ip, "working_dir": s.working_dir,
            "language": s.language, "theme": s.theme, "seasonal": s.seasonal, "reduce_motion": s.reduce_motion, "discord_presence": s.discord_presence, "renderer": s.renderer, "show_log": s.show_log, "check_updates": s.check_updates,
            "key_bindings": crate::keys::list(&s.keys).into_iter().map(|(command, key, group)| json!({"command": command, "key": key, "group": group})).collect::<Vec<_>>(),
        })
    }

    fn set_setting(&mut self, args: &Value) -> Result<Value, String> {
        // A running app holds the settings and writes them again itself.
        if safety::instances(&self.app_dir).iter().any(|i| i.app) {
            let link = self.app_link().ok_or("the app is running: change the setting there, or turn on its AI link")?;
            return live::request(&link, "set_setting", args);
        }
        self.settings = Settings::load();
        change_setting(&mut self.settings, args)?;
        self.settings.save();
        Ok(self.get_settings())
    }

    fn run_command(&mut self, args: &Value) -> Result<Value, String> {
        let given: Vec<String> = args["args"]
            .as_array()
            .ok_or("`args` is needed: the words after `mctk`, one per item")?
            .iter()
            .map(|a| a.as_str().map(str::to_string).ok_or("every item of `args` is text"))
            .collect::<Result<_, _>>()?;
        const FIRST: [&str; 8] = ["convert", "prune", "nbt", "console", "world", "bedrock", "region", "help"];
        if !given.first().is_some_and(|f| FIRST.contains(&f.as_str()) || f == "--help") {
            return Err("the first item of `args` is one of convert, prune, nbt, console, world, bedrock or region (add --help for its options)".into());
        }
        if given.iter().any(|a| names_keyvault(a)) {
            return Err("the signing keyvault is private and no tool reads it".into());
        }
        let writes = mctk_cli::inspect(std::iter::once(OsString::from("mctk")).chain(given.iter().map(OsString::from)));
        if writes.signs_package {
            return Err("writing an Xbox 360 .bin signs it with the app's private keyvault, which the AI server does not use: write savegame.dat instead (leave out --bin), or pack the .bin in the app".into());
        }
        if writes.named_folder {
            return Err("leave out --timestamp, so that no save folder is written over".into());
        }
        let ours: Vec<PathBuf> = self.worlds.iter().map(|w| w.1.path().to_path_buf()).collect();
        for out in &writes.outputs {
            let taken = out.is_file() || std::fs::read_dir(out).is_ok_and(|mut d| d.next().is_some());
            if taken {
                return Err(format!("{} already exists; give a new name (nothing is written over)", out.display()));
            }
        }
        for path in writes.outputs.iter().chain(&writes.into) {
            if ours.iter().any(|w| safety::overlaps(w, path) && w.is_dir() && safety::normal(path).starts_with(&safety::normal(w))) {
                return Err(format!("{} is inside a world that is open here; write somewhere else", path.display()));
            }
            if let Some(why) = safety::game_has_open(path) {
                return Err(why);
            }
        }
        let mut backups = Vec::new();
        for path in &writes.in_place {
            if let Some(why) = safety::game_has_open(path) {
                return Err(why);
            }
            if ours.iter().any(|w| safety::overlaps(w, path)) || safety::open_by_other(&self.app_dir, path).is_some() {
                return Err(format!("{} belongs to a world that is open; close it first", path.display()));
            }
        }
        for path in &writes.in_place {
            if path.exists() {
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                backups.push(safety::back_up(&self.app_dir, path, &name)?.display().to_string());
            }
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let out = Command::new(exe).arg("--cli").args(&given).stdin(Stdio::null()).output().map_err(|e| format!("could not run the command: {e}"))?;
        let mut printed = String::from_utf8_lossy(&out.stdout).into_owned();
        printed.push_str(&String::from_utf8_lossy(&out.stderr));
        if printed.len() > OUTPUT {
            let mut cut = OUTPUT;
            while !printed.is_char_boundary(cut) {
                cut -= 1;
            }
            printed.truncate(cut);
            printed.push_str("\n... (cut off)");
        }
        if !out.status.success() {
            return Err(printed);
        }
        let mut result = json!({"output": printed});
        if !backups.is_empty() {
            result["backup"] = backups.into();
        }
        Ok(result)
    }
}

/// Whether a command-line word points at the signing keyvault.
fn names_keyvault(word: &str) -> bool {
    let word = word.rsplit_once('=').map_or(word, |w| w.1);
    let name = |p: &Path| p.file_name().is_some_and(|n| n.to_string_lossy().trim_end_matches(['.', ' ']).eq_ignore_ascii_case("kv.bin"));
    name(Path::new(word)) || std::fs::canonicalize(word).is_ok_and(|p| name(&p))
}

/// A copy of the world at `from` as `to` (which must not be there); returns what to open.
fn copy_world(from: &Path, to: &Path) -> Result<PathBuf, String> {
    let e = |e: std::io::Error| format!("could not copy the world: {e}");
    // A world in one file (a .mcworld) is told by its extension: a copy named without one keeps it.
    let named;
    let to = match from.extension().filter(|_| from.is_file() && to.extension().is_none()) {
        Some(ext) => {
            named = to.with_extension(ext);
            named.as_path()
        }
        None => to,
    };
    if to.exists() {
        return Err(format!("{} already exists; give a new name for the copy", to.display()));
    }
    if safety::overlaps(from, to) {
        return Err("the copy cannot be inside the world".into());
    }
    if from.is_dir() {
        copy_dir(from, to).map_err(e)?;
        return Ok(to.to_path_buf());
    }
    // A PS3 save's GAMEDATA is one file of its save folder, and is signed along with the rest.
    if let Some(folder) = from.parent().filter(|p| p.join("PARAM.SFO").is_file()) {
        copy_dir(folder, to).map_err(e)?;
        return Ok(to.join(from.file_name().unwrap_or_default()));
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(e)?;
    }
    std::fs::copy(from, to).map_err(e)?;
    Ok(to.to_path_buf())
}

pub fn undo_steps(ws: &mut Workspace, args: &Value, redo: bool) -> Result<Value, String> {
    let steps = args["steps"].as_u64().unwrap_or(1).clamp(1, 100);
    let behind = |ws: &Workspace| ws.map.edits.read().map_or(0, |l| l.history().0.len());
    let mut done = Vec::new();
    for _ in 0..steps {
        let before = behind(ws);
        let Some(said) = ws.undo_edit(redo) else { break };
        // (A chunk's tab with changes of its own is in the way: that was said, and nothing undone.)
        if behind(ws) == before {
            if done.is_empty() {
                return Err(said);
            }
            break;
        }
        done.push(said);
    }
    if done.is_empty() {
        return Err(if redo { "there is nothing to redo" } else { "there is nothing to undo (undo covers world edits not yet saved and earlier this session; NBT changes are dropped with nbt_revert)" }.into());
    }
    Ok(json!({(if redo { "redone" } else { "undone" }): done, "note": "save_world writes the world as it now is"}))
}

fn check_for_updates() -> Result<Value, String> {
    let now = env!("CARGO_PKG_VERSION");
    Ok(match crate::update::check()? {
        Some(u) => json!({"current": now, "newest": u.version, "page": u.url, "can_install": crate::update::can_install(&u)}),
        None => json!({"current": now, "up_to_date": true}),
    })
}

fn install_update(args: &Value) -> Result<Value, String> {
    if args["confirm"].as_bool() != Some(true) {
        return Err("this downloads the newest release and replaces the program: ask the user, then pass confirm: true".into());
    }
    let u = crate::update::check()?.ok_or("MCToolKit is already up to date")?;
    if !crate::update::can_install(&u) {
        return Err(format!("this build cannot replace itself; get {} from {}", u.version, u.url));
    }
    crate::update::install(&u, &crate::update::Progress::default())?;
    // The new build waits in the temp folder and replaces this program once it has exited.
    crate::update::finish_on_exit();
    Ok(json!({"installed": u.version, "note": "it takes effect when MCToolKit (and this AI connection) is started again"}))
}

/// The pack of game textures the app draws with, and fetching it.
fn resource_pack(working_dir: &Path, download: bool) -> Value {
    let pack = crate::resource_pack::default_dir(working_dir);
    if download {
        crate::resource_pack::ensure(&pack);
    }
    let textures = pack.join("assets/minecraft/textures/block");
    json!({
        "folder": pack.display().to_string(),
        "block_textures": std::fs::read_dir(textures).map_or(0, |d| d.count()),
        "note": "the app's 3D view draws with these; view_3d uses map colors and needs none",
    })
}

/// Changes one of the settings an AI may change.
pub fn change_setting(s: &mut Settings, args: &Value) -> Result<(), String> {
    let name = text(args, "name")?;
    let value = &args["value"];
    let string = || value.as_str().map(str::to_string).ok_or_else(|| format!("{name} takes text"));
    let flag = || value.as_bool().ok_or_else(|| format!("{name} takes true or false"));
    match name {
        "java_worlds" => s.java_worlds = string()?,
        "bedrock_worlds" => s.bedrock_worlds = string()?,
        "xbox_worlds" => s.xbox_worlds = string()?,
        "ps3_worlds" => s.ps3_worlds = string()?,
        "wiiu_worlds" => s.wiiu_worlds = string()?,
        "wiiu_ip" => s.wiiu_ip = string()?,
        "working_dir" => s.working_dir = string()?,
        "language" => s.language = string()?,
        "theme" => s.theme = value.as_u64().filter(|&v| v <= 2).ok_or("theme takes 0, 1 or 2")? as usize,
        "seasonal" => s.seasonal = flag()?,
        "reduce_motion" => s.reduce_motion = flag()?,
        "discord_presence" => s.discord_presence = flag()?,
        "renderer" => s.renderer = crate::renderer::parse(&string()?).ok_or("renderer takes auto, vulkan, dx12, dx11 or gl")?.to_string(),
        "show_log" => s.show_log = flag()?,
        "check_updates" => s.check_updates = flag()?,
        "key_binding" => {
            let command = value["command"].as_str().ok_or("`value` is {\"command\": \"tool_fill\", \"key\": \"G\"} (see get_settings)")?;
            crate::keys::rebind(&mut s.keys, command, value["key"].as_str())?;
        }
        _ => return Err(format!("'{name}' cannot be changed by an AI (java_worlds, bedrock_worlds, xbox_worlds, ps3_worlds, wiiu_worlds, wiiu_ip, working_dir, language, theme, seasonal, reduce_motion, discord_presence, renderer, show_log, check_updates, key_binding)")),
    }
    Ok(())
}

/// The names holding `filter`, a page of them.
fn filtered(names: impl Iterator<Item = String>, args: &Value) -> Value {
    let filter = args["filter"].as_str().unwrap_or("").to_ascii_lowercase();
    let mut all: Vec<String> = names.filter(|n| n.to_ascii_lowercase().contains(&filter)).collect();
    all.sort();
    all.dedup();
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let page: Vec<&String> = all.iter().skip(offset).take(400).collect();
    json!({"total": all.len(), "offset": offset, "names": page})
}

fn list_blocks(args: &Value) -> Value {
    let filter = args["filter"].as_str().unwrap_or("").to_ascii_lowercase();
    filtered(tools::block_names(&filter).into_iter().map(str::to_string), &json!({"offset": args["offset"]}))
}

fn block_info(args: &Value) -> Result<Value, String> {
    let state = tools::parse_block(text(args, "block")?)?;
    let properties: serde_json::Map<String, Value> = states::properties(&state.name).iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    let editions: serde_json::Map<String, Value> = EDITIONS.iter().map(|(n, e)| ((*n).to_string(), tools::holds(*e, &state).into())).collect();
    Ok(json!({"block": state.name, "default": states::default_state(&state.name).to_string(), "properties": properties, "editions_that_can_hold_it": editions}))
}

fn list_items(args: &Value) -> Value {
    let filter = args["filter"].as_str().unwrap_or("").to_ascii_lowercase();
    let found = crate::item_picker::items().iter().filter(|i| i.id.contains(&filter) || i.name.to_ascii_lowercase().contains(&filter));
    filtered(found.map(|i| i.id.clone()), &json!({"offset": args["offset"]}))
}

fn list_entities(args: &Value) -> Value {
    filtered(crate::item_picker::mobs().iter().map(|m| m.0.clone()), args)
}
