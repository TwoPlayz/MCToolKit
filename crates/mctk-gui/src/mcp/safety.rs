//! What keeps a world safe from the AI (MCP) server: knowing when the game or the app has it
//! open, noticing that it changed on disk since it was read, and backups before writing.

use std::hash::{Hash, Hasher};
#[cfg(windows)]
use std::io::Read;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// Seconds since 1970.
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// A path as compared between the app and the server.
pub fn normal(path: &Path) -> String {
    let p = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = p.to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/");
    let s = s.trim_end_matches('/').to_string();
    if cfg!(windows) { s.to_lowercase() } else { s }
}

/// Whether two paths are the same world, or one is inside the other.
pub fn overlaps(a: &Path, b: &Path) -> bool {
    let (a, b) = (normal(a), normal(b));
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

/// Whether another program holds `file` open for itself (Windows: sharing or byte-range locks;
/// elsewhere this cannot be seen with the standard library).
fn held(file: &Path) -> bool {
    if !file.is_file() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        match std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(file) {
            // Java locks the bytes of `session.lock`: opening works, reading them does not.
            Ok(mut f) => {
                let mut b = [0u8; 1];
                f.read(&mut b).is_err()
            }
            // 32: in use by another process, 33: locked.
            Err(e) => matches!(e.raw_os_error(), Some(32 | 33)),
        }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Why `path` must not be written now because a game has it open, if one does.
pub fn game_has_open(path: &Path) -> Option<String> {
    let why = |who: &str| Some(format!("{who} has this world open ({}). Close the world in it first.", path.display()));
    if path.is_dir() {
        if held(&path.join("session.lock")) {
            return why("Minecraft Java Edition (or a server)");
        }
        if held(&path.join("db").join("LOCK")) {
            return why("Minecraft Bedrock Edition (or a server)");
        }
        if held(&path.join("GAMEDATA")) {
            return why("An emulator or another program");
        }
    } else if held(path) {
        return why("Another program");
    }
    None
}

/// A fingerprint of a world's files (their names, sizes and times): it changes when anything
/// writes to the world.
pub fn stamp(path: &Path) -> u64 {
    /// Lock files, logs the game writes on opening, and our own backups are not the world they are in.
    fn is_part(path: &Path) -> bool {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        !(name == "session.lock" || name == "LOCK" || name == "LOG" || name == "LOG.old" || name.contains("_MCTBackup"))
    }
    fn walk(path: &Path, h: &mut std::collections::hash_map::DefaultHasher) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let Ok(m) = std::fs::metadata(path) else { return };
        if m.is_dir() {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| e.path()).collect();
            entries.sort();
            for e in entries.iter().filter(|e| is_part(e)) {
                walk(e, h);
            }
        } else {
            name.hash(h);
            m.len().hash(h);
            m.modified().ok().hash(h);
        }
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    walk(path, &mut h);
    h.finish()
}

/// Where backups made for the AI server are kept.
pub fn backup_dir(app_dir: &Path) -> PathBuf {
    app_dir.join("mcp-backups")
}

/// A copy of the whole world as it is now: a `.zip` of a folder, or a copy of a single file.
/// A PS3 save's `GAMEDATA` takes its save folder with it (its signature files must match).
pub fn back_up(app_dir: &Path, world: &Path, name: &str) -> Result<PathBuf, String> {
    let e = |e: std::io::Error| format!("could not back up {}: {e}", world.display());
    let dir = backup_dir(app_dir);
    std::fs::create_dir_all(&dir).map_err(e)?;
    let mut source = world.to_path_buf();
    if world.is_file() {
        if let Some(folder) = world.parent().filter(|p| p.join("PARAM.SFO").is_file()) {
            source = folder.to_path_buf();
        }
    }
    let safe: String = name.chars().map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { '_' }).collect();
    let safe = if safe.trim().is_empty() { "world".to_string() } else { safe.trim().to_string() };
    let extension = if source.is_dir() { "zip".to_string() } else { source.extension().map_or("bak".to_string(), |x| x.to_string_lossy().to_string()) };
    let t = now();
    // (Named with the local date and time; `time` in the note beside it orders them.)
    let stamp = mctk_console::backup_stamp();
    let mut dest = dir.join(format!("{safe}-{stamp}.{extension}"));
    for n in 2.. {
        if !dest.exists() {
            break;
        }
        dest = dir.join(format!("{safe}-{stamp}-{n}.{extension}"));
    }
    if source.is_dir() {
        crate::workspace::zip_dir(&source, &dest).map_err(e)?;
    } else {
        std::fs::copy(&source, &dest).map_err(e)?;
    }
    // Beside it, where it came from (for `list_backups` and restoring).
    let mut note = dest.as_os_str().to_os_string();
    note.push(".json");
    let _ = std::fs::write(note, json!({"world": source.display().to_string(), "name": name, "time": t}).to_string());
    Ok(dest)
}

/// The backups there are, newest first.
pub fn backups(app_dir: &Path) -> Vec<Value> {
    let mut out: Vec<(u64, Value)> = std::fs::read_dir(backup_dir(app_dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let backup = p.to_string_lossy().strip_suffix(".json")?.to_string();
            let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&p).ok()?).ok()?;
            v["backup"] = Value::from(backup.clone());
            v["bytes"] = Value::from(std::fs::metadata(&backup).ok()?.len());
            Some((v["time"].as_u64().unwrap_or(0), v))
        })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.0));
    out.into_iter().map(|(_, v)| v).collect()
}

/// Puts a backup back as a new world at `to` (which must not be there): nothing is written over.
pub fn restore(app_dir: &Path, backup: &Path, to: &Path) -> Result<(), String> {
    let e = |e: std::io::Error| e.to_string();
    if !overlaps(backup, &backup_dir(app_dir)) || !backup.is_file() {
        return Err("not one of the backups list_backups gives".into());
    }
    if to.exists() {
        return Err(format!("{} already exists; restoring never writes over anything", to.display()));
    }
    if !backup.extension().is_some_and(|x| x == "zip") {
        std::fs::copy(backup, to).map_err(e)?;
        return Ok(());
    }
    let mut zip = zip::ZipArchive::new(std::fs::File::open(backup).map_err(e)?).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(to).map_err(e)?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = entry.enclosed_name() else { continue };
        let out = to.join(rel);
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(e)?;
        }
        let mut f = std::fs::File::create(out).map_err(e)?;
        std::io::copy(&mut entry, &mut f).map_err(e)?;
    }
    Ok(())
}

// --- Who has what open: the app and the server tell each other ----------------------------

/// One running app (or server) as it describes itself in `open/<pid>.json`.
#[derive(Clone, Debug)]
pub struct Instance {
    pub app: bool,
    /// Port and token of the app's live link, when the user turned it on.
    pub live: Option<(u16, String)>,
    pub worlds: Vec<PathBuf>,
}

/// This process's entry, held open while it runs (so others can tell it is alive).
pub struct Presence {
    path: PathBuf,
    file: Option<std::fs::File>,
    last: String,
}

impl Presence {
    pub fn new(app_dir: &Path) -> Presence {
        Presence { path: app_dir.join("open").join(format!("{}.json", std::process::id())), file: None, last: String::new() }
    }

    /// Says what this process has open now (written only when it changes).
    pub fn set(&mut self, app: bool, live: Option<(u16, &str)>, worlds: &[PathBuf]) {
        let text = json!({
            "app": app,
            "live": live.map(|(port, token)| json!({"port": port, "token": token})),
            "worlds": worlds.iter().map(|w| w.display().to_string()).collect::<Vec<_>>(),
        })
        .to_string();
        if text == self.last && self.file.is_some() {
            return;
        }
        if self.file.is_none() {
            let _ = std::fs::create_dir_all(self.path.parent().unwrap_or(Path::new(".")));
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(false);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                // Others may read it, not write or delete it.
                options.share_mode(1);
            }
            self.file = options.open(&self.path).ok();
        }
        let Some(f) = &mut self.file else { return };
        let written = f.set_len(0).and_then(|()| f.seek(SeekFrom::Start(0))).and_then(|_| f.write_all(text.as_bytes())).and_then(|()| f.flush());
        if written.is_ok() {
            self.last = text;
        }
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        self.file = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Whether the process that wrote `entry` still runs.
fn alive(entry: &Path, pid: u32) -> bool {
    #[cfg(windows)]
    {
        let _ = pid;
        std::fs::OpenOptions::new().write(true).open(entry).is_err_and(|e| matches!(e.raw_os_error(), Some(32 | 33)))
    }
    #[cfg(not(windows))]
    {
        let _ = entry;
        Path::new("/proc").join(pid.to_string()).exists() || !Path::new("/proc").exists()
    }
}

/// The other running apps and servers.
pub fn instances(app_dir: &Path) -> Vec<Instance> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(app_dir.join("open")).into_iter().flatten().flatten() {
        let p = e.path();
        let Some(pid) = p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse::<u32>().ok()) else { continue };
        if pid == std::process::id() {
            continue;
        }
        if !alive(&p, pid) {
            let _ = std::fs::remove_file(&p);
            continue;
        }
        let Some(v) = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { continue };
        out.push(Instance {
            app: v["app"].as_bool().unwrap_or(false),
            live: v["live"]["port"].as_u64().zip(v["live"]["token"].as_str()).map(|(p, t)| (p as u16, t.to_string())),
            worlds: v["worlds"].as_array().into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from).collect(),
        });
    }
    out
}

/// The running app or server, other than this one, that has `world` open.
pub fn open_by_other(app_dir: &Path, world: &Path) -> Option<Instance> {
    instances(app_dir).into_iter().find(|i| i.worlds.iter().any(|w| overlaps(w, world)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mctk-mcp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn backups_are_listed_and_restored_to_a_new_folder_only() {
        let d = folder("backup");
        let world = d.join("World");
        std::fs::create_dir_all(world.join("region")).unwrap();
        std::fs::write(world.join("level.dat"), b"level").unwrap();
        std::fs::write(world.join("region/r.0.0.mca"), b"region").unwrap();
        let before = stamp(&world);
        let b = back_up(&d, &world, "World").unwrap();
        assert_eq!(backups(&d).len(), 1);
        assert_eq!(stamp(&world), before, "backing up leaves the world as it was");
        std::fs::write(world.join("level.dat"), b"changed!").unwrap();
        assert_ne!(stamp(&world), before);
        assert!(restore(&d, &b, &world).is_err(), "never over a world");
        restore(&d, &b, &d.join("Restored")).unwrap();
        assert_eq!(std::fs::read(d.join("Restored/level.dat")).unwrap(), b"level");
        assert_eq!(std::fs::read(d.join("Restored/region/r.0.0.mca")).unwrap(), b"region");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_world_is_seen_as_open() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = folder("lock");
        std::fs::write(d.join("session.lock"), "\u{2603}").unwrap();
        std::fs::create_dir_all(d.join("db")).unwrap();
        std::fs::write(d.join("db/LOCK"), "").unwrap();
        assert!(game_has_open(&d).is_none(), "lock files left behind are not locks");
        // As Java does: a lock on the bytes of session.lock.
        let java = std::fs::OpenOptions::new().read(true).write(true).open(d.join("session.lock")).unwrap();
        java.lock().unwrap();
        assert!(game_has_open(&d).is_some_and(|m| m.contains("Java")));
        drop(java);
        // As LevelDB does: the LOCK file kept for itself.
        let bedrock = std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(d.join("db/LOCK")).unwrap();
        assert!(game_has_open(&d).is_some_and(|m| m.contains("Bedrock")));
        drop(bedrock);
        assert!(game_has_open(&d).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}
