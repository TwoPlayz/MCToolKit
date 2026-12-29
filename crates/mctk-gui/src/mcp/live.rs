//! The link between the AI server and the running app, so that an AI's changes are made in the
//! window: the user watches them and can undo them. Off until the user turns it on in Settings.
//! It listens on this computer only, and a caller must give the token the app wrote to its own
//! data folder.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use eframe::egui;
use serde_json::{Value, json};

use super::{safety, session, tools};
use crate::edit::tools::Clipboard;
use crate::editor::{EditorPage, same_path};
use crate::settings::Settings;

/// The largest message either side reads.
const MOST: u64 = 64 << 20;
/// How long a caller waits for the app to do what it asked.
const WAIT: Duration = Duration::from_secs(180);

fn read_line(stream: &TcpStream) -> std::io::Result<String> {
    let mut line = String::new();
    BufReader::new(stream.take(MOST)).read_line(&mut line)?;
    Ok(line)
}

/// The arguments of a call about the world at `path`, for the app: it knows its worlds by their paths, not by the AI server's
/// names. (That goes in `world`: `path` is the tool's own, a tag's.)
pub fn for_world(path: &Path, args: &Value) -> Value {
    let mut args = if args.is_object() { args.clone() } else { json!({}) };
    args["world"] = path.display().to_string().into();
    args
}

/// Asks the app at `link` (its port and token) to run a tool.
///
/// Some computers reset a few local connections (antivirus and network filters do), so a
/// broken one is tried again under the same request number: the app answers a repeat with what
/// it did the first time, and nothing is done twice.
pub fn request(link: &(u16, String), tool: &str, args: &Value) -> Result<Value, String> {
    let mut message = json!({"token": link.1, "id": new_token(), "tool": tool, "args": args}).to_string();
    message.push('\n');
    let mut tries = 0;
    let reply = loop {
        match exchange(link.0, &message) {
            Ok(reply) => break reply,
            // (A slow answer is not a broken connection: asking again would only wait longer.)
            Err(e) if tries < 4 && !matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => tries += 1,
            Err(e) => return Err(format!("the app did not answer ({e}); is it still running, and not stopped at a dialog?")),
        }
    };
    match reply.get("error").and_then(Value::as_str) {
        Some(why) => Err(why.to_string()),
        None => Ok(reply["ok"].clone()),
    }
}

/// One connection: the message sent and the app's answer read.
fn exchange(port: u16, message: &str) -> std::io::Result<Value> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))?;
    stream.set_read_timeout(Some(WAIT))?;
    stream.write_all(message.as_bytes())?;
    serde_json::from_str(&read_line(&stream)?).map_err(|_| std::io::Error::new(ErrorKind::UnexpectedEof, "it sent no answer"))
}

/// The answers to the latest requests, by their numbers: a slot is locked while its request
/// runs, so that a repeat of it waits for the one answer.
#[derive(Default)]
struct Answered {
    slots: HashMap<String, Arc<Mutex<Option<String>>>>,
    order: VecDeque<String>,
}

impl Answered {
    fn slot(&mut self, id: &str) -> Arc<Mutex<Option<String>>> {
        if !self.slots.contains_key(id) {
            self.order.push_back(id.to_string());
            if self.order.len() > 32 && let Some(old) = self.order.pop_front() {
                self.slots.remove(&old);
            }
        }
        self.slots.entry(id.to_string()).or_default().clone()
    }
}
struct Call {
    tool: String,
    args: Value,
    reply: Sender<Result<Value, String>>,
}

struct Server {
    port: u16,
    token: String,
    calls: Receiver<Call>,
    stop: Arc<AtomicBool>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// 32 hex digits no other program on the computer can guess.
fn new_token() -> String {
    // (The standard library seeds each of these from the system's random numbers.)
    let random = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!("{:016x}{:016x}", random(), random())
}

fn start(ctx: egui::Context) -> std::io::Result<Server> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let token = new_token();
    let (send, calls) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    let (stopping, expected) = (stop.clone(), token.clone());
    let answered: Arc<Mutex<Answered>> = Arc::default();
    std::thread::spawn(move || {
        while !stopping.load(Ordering::Relaxed) {
            let Ok((stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            let (send, expected, ctx, answered) = (send.clone(), expected.clone(), ctx.clone(), answered.clone());
            std::thread::spawn(move || serve(stream, &expected, &send, &ctx, &answered));
        }
    });
    Ok(Server { port, token, calls, stop })
}

/// One connection: one call and its answer.
fn serve(mut stream: TcpStream, token: &str, calls: &Sender<Call>, ctx: &egui::Context, answered: &Mutex<Answered>) {
    if stream.set_nonblocking(false).is_err() || stream.set_read_timeout(Some(Duration::from_secs(10))).is_err() {
        return;
    }
    let Ok(line) = read_line(&stream) else { return };
    let Ok(message) = serde_json::from_str::<Value>(&line) else { return };
    // Anything without the token gets nothing back.
    if message["token"].as_str() != Some(token) {
        return;
    }
    let Ok(slot) = answered.lock().map(|mut a| a.slot(message["id"].as_str().unwrap_or_default())) else { return };
    let text = {
        let Ok(mut done) = slot.lock() else { return };
        if done.is_none() {
            let (reply, answer) = channel();
            let call = Call { tool: message["tool"].as_str().unwrap_or("").to_string(), args: message["args"].clone(), reply };
            if calls.send(call).is_err() {
                return;
            }
            ctx.request_repaint();
            let out = match answer.recv_timeout(WAIT) {
                Ok(Ok(v)) => json!({"ok": v}),
                Ok(Err(e)) => json!({"error": e}),
                Err(_) => json!({"error": "the app did not get to it in time"}),
            };
            *done = Some(format!("{out}\n"));
        }
        done.clone().unwrap_or_default()
    };
    let _ = stream.write_all(text.as_bytes());
}

/// What a call did that the app should show the user.
pub enum Shown {
    /// Bring the editor to the front.
    Opened,
    /// A change was made: the tool's name and the world's.
    Changed(String, String),
    Saved(String),
    /// A setting was changed (the app applies the language itself).
    Settings,
}

pub struct Live {
    app_dir: PathBuf,
    presence: safety::Presence,
    server: Option<Server>,
    /// Set when listening failed, so it is not tried again every frame.
    failed: bool,
    backups: HashMap<String, Vec<PathBuf>>,
    clipboard: Option<Clipboard>,
}

impl Live {
    pub fn new(app_dir: PathBuf) -> Live {
        Live { presence: safety::Presence::new(&app_dir), app_dir, server: None, failed: false, backups: HashMap::new(), clipboard: None }
    }

    /// Run once a frame: starts or stops listening as the setting says, and records which worlds
    /// the app has open (also while off: the AI server must not write them).
    pub fn keep(&mut self, ctx: &egui::Context, on: bool, editor: &EditorPage) -> Option<String> {
        let mut problem = None;
        if !on {
            self.server = None;
            self.failed = false;
        } else if self.server.is_none() && !self.failed {
            match start(ctx.clone()) {
                Ok(s) => self.server = Some(s),
                Err(e) => {
                    self.failed = true;
                    problem = Some(e.to_string());
                }
            }
        }
        let mut seen = HashSet::new();
        let worlds: Vec<PathBuf> = editor.open_worlds().into_iter().map(|w| w.1).filter(|p| seen.insert(p.clone())).collect();
        self.presence.set(true, self.server.as_ref().map(|s| (s.port, s.token.as_str())), &worlds);
        problem
    }

    /// Does what has been asked since the last frame. `open` opens a world as the picker does.
    pub fn run(
        &mut self,
        editor: &mut EditorPage,
        settings: &mut Settings,
        mut open: impl FnMut(&mut EditorPage, &Settings, PathBuf, &str) -> Result<(), String>,
    ) -> Vec<Shown> {
        let mut shown = Vec::new();
        let calls: Vec<Call> = self.server.as_ref().map(|s| s.calls.try_iter().collect()).unwrap_or_default();
        for call in calls {
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.one(&call.tool, &call.args, editor, settings, &mut open, &mut shown)));
            let out = run.unwrap_or_else(|_| Err("the app hit an error running that".into()));
            let _ = call.reply.send(out);
        }
        shown
    }

    fn one(
        &mut self,
        tool: &str,
        args: &Value,
        editor: &mut EditorPage,
        settings: &mut Settings,
        open: &mut impl FnMut(&mut EditorPage, &Settings, PathBuf, &str) -> Result<(), String>,
        shown: &mut Vec<Shown>,
    ) -> Result<Value, String> {
        if tool == "set_setting" {
            session::change_setting(settings, args)?;
            settings.save();
            shown.push(Shown::Settings);
            return Ok(json!({"set": args["name"]}));
        }
        let path = PathBuf::from(tools::text(args, "world")?);
        let find = |editor: &EditorPage| editor.workspaces.iter().position(|w| !w.is_single_file() && same_path(&w.original, &path));
        // (A question about a world stays with that world: no other comes in front of it.)
        if matches!(tool, "open_world" | "show_3d") && editor.asking() {
            return Err("the window is asking the user about saving or closing a world; try again once they have answered".into());
        }
        if tool == "open_world" {
            if find(editor).is_none() {
                open(editor, settings, path.clone(), tools::text(args, "edition")?)?;
            }
            let i = find(editor).ok_or_else(|| editor.status.clone())?;
            editor.current = i;
            editor.choosing = false;
            editor.workspaces[i].show_explorer = true;
            shown.push(Shown::Opened);
            return tools::world_tool(&mut editor.workspaces[i], "world_info", &json!({}));
        }
        let i = find(editor).ok_or("that world is not open in the app any more: close_world, then open it again")?;
        let ws = &mut editor.workspaces[i];
        let writes = !tools::READ_ONLY.contains(&tool);
        if writes && let Some(why) = safety::game_has_open(&ws.original) {
            return Err(why);
        }
        match tool {
            "show_3d" => {
                let dim = tools::dimension(args)?;
                let at = tools::position(&args["look_at"], "look_at")?;
                let yaw = args["yaw"].as_f64().unwrap_or(45.0).to_radians();
                let near = (args["distance"].as_f64().unwrap_or(40.0) / 40.0).clamp(0.2, 4.0);
                ws.map.show_at(&dim, &format!("x={};z={};y={};zoom=16;tilt=1;yaw={yaw};pitch=0;dolly={near}", at[0], at[2], at[1]));
                ws.show_explorer = true;
                editor.current = i;
                editor.choosing = false;
                shown.push(Shown::Opened);
                Ok(json!({"showing": at, "note": "the user sees it in the World Explorer; view_3d gives you a picture"}))
            }
            "undo" | "redo" => {
                let out = session::undo_steps(ws, args, tool == "redo")?;
                shown.push(Shown::Changed(tool.to_string(), ws.name.clone()));
                Ok(out)
            }
            "save_world" => {
                session::ask_optimize(ws, args)?;
                if !ws.dirty() {
                    return Err("there is nothing to save".into());
                }
                if ws.changed_on_disk() {
                    return Err("something else (the game or another program) wrote to the world since the app opened it, so nothing was saved. That is the user's to decide: Save in the app asks them whether to save over it".into());
                }
                let backed_up = self.backups.entry(safety::normal(&ws.original)).or_default();
                let out = session::save_workspace(&self.app_dir, ws, backed_up, args["export_to"].as_str())?;
                // (The user's own .bin still has the world as it was: whether that is to change is asked when they save or close it.)
                if ws.from_package.is_some() {
                    ws.still_unsaved();
                }
                shown.push(Shown::Saved(ws.name.clone()));
                Ok(out)
            }
            name if tools::WORLD_TOOLS.contains(&name) => {
                if name == "paste" && self.clipboard.is_some() {
                    ws.map.clipboard = self.clipboard.clone();
                }
                let out = tools::world_tool(ws, name, args);
                if out.is_ok() {
                    if matches!(name, "copy" | "cut" | "import_schematic") {
                        self.clipboard = ws.map.clipboard.clone();
                    }
                    if writes {
                        shown.push(Shown::Changed(name.to_string(), ws.name.clone()));
                    }
                }
                out
            }
            other => Err(format!("the app has no tool named '{other}'")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeated_request_is_done_once() {
        let server = start(egui::Context::default()).unwrap();
        let mut message = json!({"token": server.token, "id": "1", "tool": "build", "args": {}}).to_string();
        message.push('\n');
        let port = server.port;
        // (A reset connection is asked again, as `request` does.)
        let ask = move |m: &str| (0..8).find_map(|_| exchange(port, m).ok()).unwrap();
        let client = std::thread::spawn(move || (ask(&message), ask(&message)));
        let mut ran = 0;
        while !client.is_finished() {
            for call in server.calls.try_iter() {
                ran += 1;
                let _ = call.reply.send(Ok(json!(ran)));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let (first, again) = client.join().unwrap();
        assert_eq!((ran, &first["ok"], &again["ok"]), (1, &json!(1), &json!(1)));
    }

    /// A tag's path gets to the app beside the world's, and is not taken for it.
    #[test]
    fn a_tags_path_goes_to_the_app_beside_the_worlds() {
        use mctk_nbt::{Compound, NamedTag, Tag};
        let dir = std::env::temp_dir().join(format!("mctk-mcp-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data = Compound::from([("DataVersion".to_string(), Tag::Int(3465)), ("GameType".to_string(), Tag::Int(0))]);
        let root = Compound::from([("Data".to_string(), Tag::Compound(data))]);
        let level = mctk_nbt::to_bytes(&NamedTag { name: String::new(), tag: Tag::Compound(root) }, mctk_nbt::Flavor::Java).unwrap();
        std::fs::write(dir.join("level.dat"), level).unwrap();
        let mut settings = Settings { working_dir: dir.join("work").display().to_string(), ..Settings::default() };
        let (mut live, mut editor) = (Live::new(dir.clone()), EditorPage::default());
        let mut call = |tool: &str, args: Value| {
            let mut open = |editor: &mut EditorPage, settings: &Settings, path: PathBuf, edition: &str| {
                editor.open_world(&path, session::edition_named(edition)?, settings);
                Ok(())
            };
            live.one(tool, &for_world(&dir, &args), &mut editor, &mut settings, &mut open, &mut Vec::new())
        };
        call("open_world", json!({"edition": "java"})).unwrap();
        let tag = json!({"document": "level", "path": "Data/GameType"});
        assert_eq!(call("nbt_get", tag.clone()).unwrap()["snbt"], "0");
        call("nbt_set", json!({"document": "level", "path": "Data/GameType", "value": "1"})).unwrap();
        assert_eq!(call("nbt_get", tag).unwrap()["snbt"], "1");
        assert_eq!(call("nbt_get", json!({"document": "level"})).unwrap()["keys"], json!(["Data"]), "and nothing beside it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The app's side of the link without a window, on a copy of a Java world:
    /// `MCTK_MCP_WORLD=<folder> cargo test -p mctk-gui live_link -- --ignored`.
    #[test]
    #[ignore = "needs a world to copy"]
    fn live_link_edits_and_saves_a_world() {
        let dir = std::env::temp_dir().join(format!("mctk-mcp-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let world = dir.join("World");
        crate::workspace::copy_dir(std::path::Path::new(&std::env::var("MCTK_MCP_WORLD").unwrap()), &world).unwrap();
        let settings = Settings { working_dir: dir.join("work").display().to_string(), ..Settings::default() };
        let ctx = egui::Context::default();
        let mut live = Live::new(dir.clone());
        let mut editor = EditorPage::default();
        assert!(live.keep(&ctx, true, &editor).is_none());
        let link = live.server.as_ref().map(|s| (s.port, s.token.clone())).unwrap();
        assert!(request(&(link.0, "wrong".into()), "world_info", &json!({})).is_err(), "no answer without the token");

        let (path, finished) = (world.display().to_string(), Arc::new(AtomicBool::new(false)));
        let done = finished.clone();
        let client = std::thread::spawn(move || {
            let call = |tool: &str, mut args: Value| {
                args["world"] = path.clone().into();
                request(&link, tool, &args)
            };
            let info = call("open_world", json!({"edition": "java"})).unwrap();
            let at = json!([info["spawn"][0], 200, info["spawn"][2]]);
            call("build", json!({"operations": [{"op": "set", "pos": at.clone(), "block": "minecraft:gold_block"}]})).unwrap();
            let seen = call("view_3d", json!({"look_at": at.clone(), "width": 64, "height": 64})).unwrap();
            assert!(seen["image_png_base64"].as_str().is_some_and(|d| !d.is_empty()));
            call("show_3d", json!({"look_at": at.clone()})).unwrap();
            call("undo", json!({})).unwrap();
            assert_eq!(call("get_block", json!({"pos": at.clone()})).unwrap()["block"], "minecraft:air");
            call("redo", json!({})).unwrap();
            call("save_world", json!({})).unwrap();
            assert_eq!(call("get_block", json!({"pos": at})).unwrap()["block"], "minecraft:gold_block");
            assert!(call("save_world", json!({})).is_err(), "nothing left to save");
            done.store(true, Ordering::Relaxed);
        });
        let (mut settings, mut shown) = (settings, 0);
        while !finished.load(Ordering::Relaxed) && !client.is_finished() {
            live.keep(&ctx, true, &editor);
            shown += live
                .run(&mut editor, &mut settings, |editor, settings, path, edition| {
                    editor.open_world(&path, session::edition_named(edition)?, settings);
                    Ok(())
                })
                .len();
            std::thread::sleep(Duration::from_millis(5));
        }
        client.join().unwrap();
        assert!(shown >= 4, "the app is told what to show");
        // Others are told the world is open here.
        assert_eq!(std::fs::read_dir(dir.join("open")).unwrap().count(), 1);
        drop(live);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
