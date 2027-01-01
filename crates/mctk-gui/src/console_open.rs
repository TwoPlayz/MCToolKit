//! An open console save, held once for everything that reads it: the 2D map, the 3D view, and the editing tools.
//! Only what reading needs is kept (each region's compressed chunks and the world's time). It stays while something
//! uses it and is read afresh once the file on disk changes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::SystemTime;

use mctk_console::{ConsoleRegion, ConsoleSave};

pub struct Opened {
    /// The regions by (dimension, x, z); the dimension is the console's number (0, -1 the Nether, 1 the End).
    pub regions: BTreeMap<(i32, i32, i32), ConsoleRegion>,
    /// The world's time, as the save has it.
    pub time: Option<i64>,
    /// The players' files, read (they say where each stood when the world was saved).
    pub players: Vec<(String, mctk_nbt::NamedTag)>,
}

/// What tells one state of the file from another: when it was written and how long it is.
type Stamp = (Option<SystemTime>, u64);

static OPEN: Mutex<Vec<(PathBuf, Stamp, Weak<Opened>)>> = Mutex::new(Vec::new());

fn stamp(path: &Path) -> Stamp {
    // A PS3 save is a folder; the world is the file inside.
    let file = if path.is_dir() { path.join("GAMEDATA") } else { path.to_path_buf() };
    std::fs::metadata(file).map_or((None, 0), |m| (m.modified().ok(), m.len()))
}

/// The save at `path`: the copy already in use, or read now.
pub fn open(path: &Path) -> Result<Arc<Opened>, String> {
    let now = stamp(path);
    // Held while reading, so two that ask at once read the file once.
    let mut open = OPEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    open.retain(|(_, _, save)| save.strong_count() > 0);
    if let Some(save) = open.iter().find(|(p, s, _)| p == path && *s == now).and_then(|(_, _, save)| save.upgrade()) {
        return Ok(save);
    }
    let mut save = ConsoleSave::open(path).map_err(|e| e.to_string())?;
    let time = crate::gpu_world::console_time(&save);
    let found: Vec<(i32, i32, i32, String)> = save
        .archive
        .regions()
        .into_iter()
        .filter(|(_, _, _, e)| !e.data.is_empty())
        .map(|(d, x, z, e)| (d, x, z, e.name.clone()))
        .collect();
    let players: Vec<(String, mctk_nbt::NamedTag)> = save
        .archive
        .entries
        .iter()
        .filter(|e| mctk_console::is_player_entry(&e.name))
        .filter_map(|e| {
            let (_, raw) = mctk_nbt::decompress(&e.data).ok()?;
            Some((e.name.clone(), mctk_nbt::from_bytes(&raw, mctk_nbt::Flavor::Java).ok()?))
        })
        .collect();
    // The data is moved out of the parsed save (which is dropped here) rather than copied.
    let mut regions = BTreeMap::new();
    for (d, x, z, name) in found {
        if let Some(e) = save.archive.entries.iter_mut().find(|e| e.name == name)
            && let Ok(region) = ConsoleRegion::parse(std::mem::take(&mut e.data))
        {
            regions.insert((d, x, z), region.of_save(save.archive.original_version));
        }
    }
    let save = Arc::new(Opened { regions, time, players });
    open.retain(|(p, _, _)| p != path);
    open.push((path.to_path_buf(), now, Arc::downgrade(&save)));
    Ok(save)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_save_is_read_once_while_in_use() {
        let Ok(path) = std::env::var("MCTK_TEST_CONSOLE_SAVE") else { return };
        let first = super::open(path.as_ref()).unwrap();
        let second = super::open(path.as_ref()).unwrap();
        assert!(std::sync::Arc::ptr_eq(&first, &second));
        assert!(!first.regions.is_empty());
    }
}
