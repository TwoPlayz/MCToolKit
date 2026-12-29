//! The game's assets (textures, models, blockstates, item definitions...) for the latest
//! release, from mcasset.cloud: each file downloaded the first time it is wanted and kept in
//! MCToolKit's own resource pack folder, laid out as a resource pack (`assets/minecraft/...`),
//! so it is read from disk after that. When a newer release comes out the kept files are
//! cleared and fetched again as they are wanted.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const BASE: &str = "https://assets.mcasset.cloud/latest";

struct State {
    /// The folder files are kept in (MCToolKit's own resource pack).
    root: Option<PathBuf>,
    /// The root the version was checked for.
    checked: Option<PathBuf>,
    /// Files the server does not have (so they are not asked for again).
    missing: HashSet<String>,
    /// Files that could not be had, and when that was: they are left alone for a moment (see [`AGAIN_AFTER`]). And whether it was
    /// the window's thread that asked: that gives up at once, so the others ask all the same.
    failed: std::collections::HashMap<String, (Instant, bool)>,
    /// The server could not be reached: only what is kept is used.
    offline: bool,
    /// Each folder's files, from its listing (`_list.json`, kept beside them), so a file the
    /// game lacks is known without asking for it.
    lists: std::collections::HashMap<String, Option<std::sync::Arc<HashSet<String>>>>,
}

/// How long a file that could not be had is not asked for again. (Each time costs some seconds, and a menu asks for its
/// pictures at every frame. Those of the lists are made again after `icons::RETRY`, which is longer.)
const AGAIN_AFTER: Duration = Duration::from_secs(8);

/// Whether the last request got no answer to go by: the connection is gone, or the server refuses. (That a file is not there is an
/// answer.)
static GONE: AtomicBool = AtomicBool::new(false);

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    // (Tests share one folder, whichever runs first.)
    let root = if cfg!(test) { Some(std::env::temp_dir().join("mctk-snapshot-pack")) } else { None };
    Mutex::new(State { root, checked: None, missing: HashSet::new(), failed: Default::default(), offline: false, lists: Default::default() })
});

/// The files in a folder of the assets (`assets/minecraft/textures/item`), from its listing.
fn listing(root: &Path, dir: &str, offline: bool) -> Option<std::sync::Arc<HashSet<String>>> {
    let offline = offline || cannot_wait();
    if let Some(l) = STATE.lock().ok()?.lists.get(dir) {
        return l.clone();
    }
    let kept = root.join(dir).join("_list.json");
    let text = std::fs::read_to_string(&kept).ok().or_else(|| {
        if offline {
            return None;
        }
        let t = ask(&format!("{dir}/_list.json")).ok()??.into_string().ok()?;
        let _ = std::fs::create_dir_all(root.join(dir));
        let _ = std::fs::write(&kept, &t);
        Some(t)
    });
    let list = text.and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).map(|v| {
        let names = |k: &str| v[k].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(str::to_string)).collect::<Vec<_>>();
        std::sync::Arc::new(names("files").into_iter().chain(names("directories")).collect::<HashSet<String>>())
    });
    // (Not remembered when it could not be had, offline, so it is tried again later.)
    if list.is_some() || !offline && !cannot_wait() {
        STATE.lock().ok()?.lists.insert(dir.to_string(), list.clone());
    }
    list
}

/// The files a folder of the assets holds (`assets/minecraft/textures/item`), by name.
pub fn list(dir: &str) -> Vec<String> {
    let Some(root) = root() else { return Vec::new() };
    let offline = {
        let Ok(mut s) = STATE.lock() else { return Vec::new() };
        check(&mut s, &root);
        s.offline
    };
    listing(&root, dir.trim_end_matches('/'), offline).map_or(Vec::new(), |l| l.iter().cloned().collect())
}

/// The one agent for every request: a connection is used for file after file (as many are kept open as `prefetch` has
/// threads), where a new one for each cost longer than the file itself.
fn agent() -> ureq::Agent {
    static AGENT: LazyLock<ureq::Agent> =
        LazyLock::new(|| ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(6)).timeout(Duration::from_secs(20)).max_idle_connections_per_host(16).build());
    AGENT.clone()
}

thread_local! {
    /// How many files this thread could not get, though the game may well have them (see [`unreached`]).
    static UNREACHED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Whether the window is drawn on this thread.
    static DRAWS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Says that the window is drawn on this thread. It stands still while it waits for the server, so it does not wait long.
pub fn this_thread_draws() {
    DRAWS.set(true);
}

/// Whether this is the window's thread, and the server gives no answer: then it is not asked from here.
fn cannot_wait() -> bool {
    DRAWS.get() && GONE.load(Relaxed)
}

/// How many files this thread could not get for want of an answer from the server (or of room to keep them), not
/// because the game has no such file. What was made while it grew is worth making again later.
pub fn unreached() -> u64 {
    UNREACHED.get()
}

pub(crate) fn note_unreached() {
    UNREACHED.set(UNREACHED.get() + 1);
}

/// Whether this is the window's thread, which waits for nothing that may take long.
pub fn draws() -> bool {
    DRAWS.get()
}

/// Whether the window's thread got less than it wanted since `before` (see [`unreached`]). It gives up at once, so what it made then
/// is not to be kept. (What the others made is: they tried for a while, and would work out each block over and over while the
/// connection is gone.)
pub fn gave_up(before: u64) -> bool {
    draws() && unreached() != before
}

/// Sets the folder the assets are kept in.
pub fn set_root(root: PathBuf) {
    if let Ok(mut s) = STATE.lock() {
        if s.root.as_ref() != Some(&root) {
            s.root = Some(root);
            s.checked = None;
            s.missing.clear();
            s.failed.clear();
            s.lists.clear();
            s.offline = false;
        }
    }
}

/// Checks the kept files are for the latest release (clearing them if not); for a background
/// thread at start, so the first files wanted do not wait on it.
pub fn prepare() {
    if let Ok(mut s) = STATE.lock() {
        if let Some(root) = s.root.clone() {
            check(&mut s, &root);
        }
    }
}

/// Fetches every file of some folders not kept yet (sixteen at a time), so the 3D view does not
/// wait on them one by one the first time. For a background thread.
pub fn prefetch(dirs: &[&str]) {
    let mut want: Vec<String> = Vec::new();
    for dir in dirs {
        for f in list(dir) {
            if f.contains('.') && f != "_list.json" {
                want.push(format!("{dir}/{f}"));
            }
        }
    }
    let Some(root) = root() else { return };
    want.retain(|rel| !root.join(rel).is_file());
    if want.is_empty() {
        return;
    }
    eprintln!("assets: fetching {} files", want.len());
    let queue = Mutex::new(want);
    std::thread::scope(|s| {
        for _ in 0..16 {
            s.spawn(|| {
                while let Some(rel) = queue.lock().ok().and_then(|mut q| q.pop()) {
                    fetch(&rel);
                }
            });
        }
    });
    eprintln!("assets: fetched");
}

/// The folder the assets are kept in, if set.
pub fn root() -> Option<PathBuf> {
    STATE.lock().ok()?.root.clone()
}

/// Once per folder: whether the kept files are for the latest release (else they are
/// cleared), and the list of files the server lacks.
fn check(s: &mut State, root: &Path) {
    if s.checked.as_deref() == Some(root) {
        return;
    }
    s.checked = Some(root.to_path_buf());
    // The release kept: its name and when it came out (`26.3`, `2026-09-15T11:23:02+00:00`).
    let mark = root.join("mcasset_version.txt");
    let kept = std::fs::read_to_string(&mark).ok().and_then(|t| {
        let mut l = t.lines();
        Some((l.next()?.trim().to_string(), l.next().map(|x| x.trim().to_string())))
    });
    // One small request a launch: which release the server has now.
    let latest = agent()
        .get(&format!("{BASE}/version.json"))
        .call()
        .ok()
        .and_then(|r| r.into_string().ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| Some((v["id"].as_str()?.to_string(), v["releaseTime"].as_str()?.to_string())));
    match (latest, kept) {
        (None, _) => s.offline = true,
        // Only a newer release replaces the kept files (the same one, or an older one the
        // server may briefly offer, never does).
        (Some((_, at)), Some((_, Some(kept_at)))) if release_order(&at) <= release_order(&kept_at) => {}
        // Kept from before release times were noted: the same release is kept as it is.
        (Some((id, at)), Some((kept_id, None))) if kept_id == id => {
            let _ = std::fs::write(&mark, format!("{id}\n{at}\n"));
        }
        (Some((id, at)), _) => {
            let _ = std::fs::remove_dir_all(root.join("assets"));
            let _ = std::fs::remove_file(root.join("mcasset_missing.txt"));
            let _ = std::fs::create_dir_all(root);
            let _ = std::fs::write(&mark, format!("{id}\n{at}\n"));
            eprintln!("assets: Minecraft {id} from mcasset.cloud");
        }
    }
    if let Ok(t) = std::fs::read_to_string(root.join("mcasset_missing.txt")) {
        s.missing.extend(t.lines().map(str::to_string));
    }
}

/// A release time (`2026-09-15T11:23:02+00:00`) as seconds-ish for ordering (UTC times as the
/// server gives them; the offset is taken into account).
fn release_order(t: &str) -> i64 {
    let n = |a: usize, b: usize| t.get(a..b).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
    let (y, mo, d, h, mi, s) = (n(0, 4), n(5, 7), n(8, 10), n(11, 13), n(14, 16), n(17, 19));
    let off = match t.get(19..20) {
        Some(sign @ ("+" | "-")) => (n(20, 22) * 60 + n(23, 25)) * if sign == "+" { 1 } else { -1 },
        _ => 0,
    };
    ((((y * 12 + mo) * 31 + d) * 24 + h) * 60 + mi - off) * 60 + s
}

/// The release the kept assets are for (`26.3`), once known.
pub fn version() -> Option<String> {
    let root = root()?;
    std::fs::read_to_string(root.join("mcasset_version.txt")).ok().and_then(|v| v.lines().next().map(|l| l.trim().to_string()))
}

#[cfg(test)]
thread_local! {
    /// Another server for this thread to ask, in a test.
    static ELSEWHERE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn address(rel: &str) -> String {
    #[cfg(test)]
    if let Some(server) = ELSEWHERE.with_borrow(Clone::clone) {
        return format!("{server}/{rel}");
    }
    format!("{BASE}/{rel}")
}

/// Asks the server for a file: its answer, `None` if it has no such file. A failure that is not that (a dropped
/// connection, too many at once) is tried again a few times. (The window does not wait for that, and never long for an answer.)
fn ask(rel: &str) -> Result<Option<ureq::Response>, String> {
    let mut tries = 0;
    loop {
        let mut request = agent().get(&address(rel));
        if DRAWS.get() {
            request = request.timeout(Duration::from_secs(3));
        }
        let answer = request.call();
        let gone = !matches!(answer, Ok(_) | Err(ureq::Error::Status(404, _)));
        if !gone {
            GONE.store(false, Relaxed);
        }
        match answer {
            Ok(r) => return Ok(Some(r)),
            Err(ureq::Error::Status(404, _)) => return Ok(None),
            Err(e) if tries >= 3 || gone && DRAWS.get() => {
                GONE.store(gone, Relaxed);
                return Err(e.to_string());
            }
            Err(_) => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(250 << tries));
            }
        }
    }
}

/// A file of the assets by its path in a resource pack (`assets/minecraft/textures/block/stone.png`):
/// the kept copy, downloaded first if need be. `None` if the game has no such file (or it
/// cannot be fetched now).
pub fn fetch(rel: &str) -> Option<PathBuf> {
    get(rel, false)
}

/// What the window's thread could not get is asked for again on a thread of its own, one file after the other.
fn get_later(rel: &str) {
    /// The files, the first of them being asked for, and whether the thread is there.
    static LEFT: Mutex<(Vec<String>, bool)> = Mutex::new((Vec::new(), false));
    let Ok(mut left) = LEFT.lock() else { return };
    if !left.0.iter().any(|r| r == rel) {
        left.0.push(rel.to_string());
    }
    if std::mem::replace(&mut left.1, true) {
        return;
    }
    std::thread::spawn(|| {
        let next = || {
            let mut left = LEFT.lock().ok()?;
            let next = left.0.first().cloned();
            left.1 = next.is_some();
            next
        };
        while let Some(rel) = next() {
            get(&rel, true);
            if let Ok(mut left) = LEFT.lock() {
                left.0.retain(|r| *r != rel);
            }
        }
    });
}

/// See [`fetch`]. With `again`, also when it could not be had just now.
fn get(rel: &str, again: bool) -> Option<PathBuf> {
    let (root, lacking, failed) = {
        let mut s = STATE.lock().ok()?;
        let root = s.root.clone()?;
        check(&mut s, &root);
        (root, s.offline || s.missing.contains(rel) || rel.contains(".."), !again && s.failed.get(rel).is_some_and(|(at, window)| at.elapsed() < AGAIN_AFTER && (draws() || !window)))
    };
    // (Looked for with nothing locked: many threads ask for many files while a world comes in.)
    let kept = root.join(rel);
    if kept.is_file() {
        return Some(kept);
    }
    if lacking {
        return None;
    }
    if failed {
        note_unreached();
        return None;
    }
    // Not in its folder's listing: the game has no such file.
    if let Some((dir, name)) = rel.rsplit_once('/') {
        if listing(&root, dir, false).is_some_and(|l| !l.contains(name)) {
            return None;
        }
    }
    let answer = if cannot_wait() { Err("no answer from the server".to_string()) } else { ask(rel) };
    let why = match answer {
        Ok(Some(resp)) => match keep(resp, kept) {
            Some(kept) => return Some(kept),
            None => "it broke off, or could not be written".to_string(),
        },
        Ok(None) => {
            if let Ok(mut s) = STATE.lock() {
                if s.missing.insert(rel.to_string()) {
                    use std::io::Write;
                    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(root.join("mcasset_missing.txt")) {
                        let _ = writeln!(f, "{rel}");
                    }
                }
            }
            return None;
        }
        Err(e) => e,
    };
    eprintln!("assets: could not fetch {rel}: {why}");
    if let Ok(mut s) = STATE.lock() {
        s.failed.insert(rel.to_string(), (Instant::now(), draws()));
    }
    if DRAWS.get() {
        get_later(rel);
    }
    note_unreached();
    None
}

/// Keeps a file the server gave as `p`.
fn keep(resp: ureq::Response, p: PathBuf) -> Option<PathBuf> {
    let mut bytes = Vec::new();
    resp.into_reader().take(64 << 20).read_to_end(&mut bytes).ok()?;
    std::fs::create_dir_all(p.parent()?).ok()?;
    // Written beside it first (under a name of its own: two threads may fetch the same
    // file at once), so a half-written file is never read.
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = p.with_extension(format!("part{}-{n}", std::process::id()));
    std::fs::write(&tmp, &bytes).ok()?;
    if std::fs::rename(&tmp, &p).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    p.is_file().then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server that refuses is as good as gone: the window asks it once, too.
    #[test]
    fn the_window_does_not_wait_for_a_server_that_refuses() {
        use std::io::Write;
        use std::sync::{Arc, atomic::AtomicUsize};
        let (server, calls) = (std::net::TcpListener::bind("127.0.0.1:0").unwrap(), Arc::new(AtomicUsize::new(0)));
        let (at, taken) = (server.local_addr().unwrap(), calls.clone());
        std::thread::spawn(move || {
            for mut call in server.incoming().flatten() {
                taken.fetch_add(1, Relaxed);
                let _ = call.read(&mut [0; 2048]);
                let _ = call.write_all(b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        std::thread::spawn(move || {
            ELSEWHERE.set(Some(format!("http://{at}")));
            this_thread_draws();
            let began = Instant::now();
            assert!(ask("a file").is_err());
            assert!(calls.load(Relaxed) == 1 && began.elapsed() < Duration::from_secs(2), "{} calls, {:?}", calls.load(Relaxed), began.elapsed());
        })
        .join()
        .unwrap();
    }

    /// Where the server gives no answer, the window's thread asks once, and then nothing more until another one got an answer.
    #[test]
    fn the_window_does_not_wait_for_a_server_that_is_gone() {
        use std::sync::{Arc, atomic::AtomicUsize};
        // (It takes the call, and hangs up.)
        let (server, calls) = (std::net::TcpListener::bind("127.0.0.1:0").unwrap(), Arc::new(AtomicUsize::new(0)));
        let (at, taken) = (server.local_addr().unwrap(), calls.clone());
        std::thread::spawn(move || {
            for call in server.incoming() {
                taken.fetch_add(1, Relaxed);
                drop(call);
            }
        });
        std::thread::spawn(move || {
            ELSEWHERE.set(Some(format!("http://{at}")));
            this_thread_draws();
            let began = Instant::now();
            assert!(ask("a file").is_err());
            assert!(calls.load(Relaxed) == 1 && began.elapsed() < Duration::from_secs(2), "{} calls, {:?}", calls.load(Relaxed), began.elapsed());
            let asks_nothing = || {
                let before = calls.load(Relaxed);
                GONE.store(true, Relaxed);
                let listed = listing(Path::new("no such folder"), "assets/of_a_test", false);
                GONE.swap(false, Relaxed) && listed.is_none() && calls.load(Relaxed) == before && !STATE.lock().unwrap().lists.contains_key("assets/of_a_test")
            };
            // (Whether there was an answer is known to all threads: one that another test got may come in between.)
            assert!((0..5).any(|_| asks_nothing()));
        })
        .join()
        .unwrap();
    }
}
