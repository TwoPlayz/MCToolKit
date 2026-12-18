//! Data files downloaded after the app was built. The app names a folder that mirrors the
//! repository (`crates/mctk-registry/data/...`), and a file found there is used in place of the
//! one built in. Downloading them is the app's job; this only finds and reads them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

include!(concat!(env!("OUT_DIR"), "/built.rs"));

/// The shape of the data this build reads. Raise it in `data/format.txt` together with a code
/// change that older builds could not read newer data without: they then wait for an app update.
pub const FORMAT: &str = include_str!("../data/format.txt");
pub const FORMAT_PATH: &str = "crates/mctk-registry/data/format.txt";

/// The downloaded files read so far (none for a path with no download).
type Files = HashMap<String, Option<&'static [u8]>>;

static FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// Uses the files under `folder` from now on. Call it once, before any table is read: a table
/// already read stays as it was.
pub fn use_folder(folder: PathBuf) {
    let _ = FOLDER.set(folder);
}

/// The app's own folder: `%APPDATA%\MCToolKit` (`~/.config/MCToolKit` elsewhere).
pub fn app_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("MCToolKit")
}

/// The commit downloaded into `root` and when it was made, as `current.txt` there says.
pub fn current(root: &Path) -> Option<(String, u64)> {
    let text = std::fs::read_to_string(root.join("current.txt")).ok()?;
    let (commit, at) = text.trim().split_once(' ')?;
    commit.chars().all(|c| c.is_ascii_hexdigit()).then_some(())?;
    Some((commit.to_string(), at.parse().ok()?))
}

/// The downloaded files in `root` to use, when they are newer than this build.
pub fn installed(root: &Path) -> Option<PathBuf> {
    let (commit, _) = current(root).filter(|c| c.1 > BUILT_AT)?;
    let folder = root.join(commit);
    // A later app may have been run since and downloaded data this one cannot read.
    let format = std::fs::read_to_string(folder.join(FORMAT_PATH)).ok();
    format.is_none_or(|f| f.trim() == FORMAT.trim()).then_some(folder)
}

/// Uses what the app has downloaded, from the working folder its settings name: for a program that downloads
/// nothing itself. Like [`use_folder`], call it before any table is read.
pub fn use_app_downloads() {
    let settings = std::fs::read_to_string(app_dir().join("settings.json")).ok();
    let working = settings
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|v| v.get("working_dir")?.as_str().map(PathBuf::from))
        .unwrap_or_else(app_dir);
    if let Some(folder) = installed(&working.join("mappings")) {
        use_folder(folder);
    }
}

/// The downloaded text of `path` (from the repository's root), else `builtin`.
pub fn text(path: &str, builtin: &'static str) -> &'static str {
    downloaded(path).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or(builtin)
}

/// The downloaded bytes of `path`, else `builtin`.
pub fn bytes(path: &str, builtin: &'static [u8]) -> &'static [u8] {
    downloaded(path).unwrap_or(builtin)
}

/// The downloaded file, read once and kept for as long as the app runs.
pub fn downloaded(path: &str) -> Option<&'static [u8]> {
    static READ: OnceLock<Mutex<Files>> = OnceLock::new();
    let folder = FOLDER.get()?;
    let mut read = READ.get_or_init(Default::default).lock().expect("downloaded files");
    *read.entry(path.to_string()).or_insert_with(|| std::fs::read(folder.join(path)).ok().map(|b| &*b.leak()))
}

/// The names of downloaded files in `folder` (from the repository's root) that the build has not.
pub fn added(folder: &str) -> Vec<String> {
    let Some(root) = FOLDER.get() else { return Vec::new() };
    let mut names: Vec<String> = std::fs::read_dir(root.join(folder))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| !BUILT.iter().any(|(path, _)| path.strip_prefix(folder).is_some_and(|p| p.strip_prefix('/') == Some(name))))
        .collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_knows_its_data_files() {
        let id = |path: &str| BUILT.iter().find(|b| b.0 == path).map(|b| b.1.len());
        assert_eq!(id(FORMAT_PATH), Some(40));
        assert_eq!(id("crates/mctk-mapping/data/mappings.nbt.gz"), Some(40));
        const _: () = assert!(BUILT_AT > 1_700_000_000);
        // Nothing is downloaded in a test run.
        assert_eq!(text("crates/mctk-registry/data/format.txt", FORMAT), FORMAT);
        assert!(added("crates/mctk-registry/data/java").is_empty());
    }
}
