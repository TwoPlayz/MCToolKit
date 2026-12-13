//! Mapping updates: at start the app looks at the repository's data files and downloads the ones
//! that changed since this build, so block tables and new versions arrive without a release.
//! Pushing the files to `main` is all that publishing them takes.
//!
//! They are kept in `<working dir>/mappings/<commit>/`, and `current.txt` there names the commit.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use mctk_registry::updates::{BUILT, BUILT_AT, FORMAT_PATH};
use serde_json::Value;
use sha1::{Digest, Sha1};

use crate::update::REPO;

const BRANCH: &str = "main";
/// Nothing in the data folders comes near this.
const LARGEST: u64 = 32 * 1024 * 1024;

/// What `current.txt` holds: the commit downloaded and when it was made.
struct Installed {
    commit: String,
    at: u64,
}

fn read_current(root: &Path) -> Option<Installed> {
    let text = std::fs::read_to_string(root.join("current.txt")).ok()?;
    let (commit, at) = text.trim().split_once(' ')?;
    commit.chars().all(|c| c.is_ascii_hexdigit()).then_some(())?;
    Some(Installed { commit: commit.to_string(), at: at.parse().ok()? })
}

/// The downloaded files to use, when they are newer than this build.
pub fn installed(root: &Path) -> Option<PathBuf> {
    let current = read_current(root).filter(|c| c.at > BUILT_AT)?;
    let folder = root.join(current.commit);
    // A later app may have been run since and downloaded data this one cannot read.
    let format = std::fs::read_to_string(folder.join(FORMAT_PATH)).ok();
    format.is_none_or(|f| f.trim() == mctk_registry::updates::FORMAT.trim()).then_some(folder)
}

/// Removes downloaded folders other than the one in use (not one still being downloaded).
pub fn clean_up(root: &Path, in_use: Option<&Path>) {
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        let part = path.extension().is_some_and(|e| e == "part");
        if path.is_dir() && !part && in_use != Some(path.as_path()) {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

fn get(url: &str) -> Result<Vec<u8>, String> {
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(8)).timeout_read(Duration::from_secs(30)).build();
    let response = agent.get(url).set("User-Agent", concat!("MCToolKit/", env!("CARGO_PKG_VERSION"))).call().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    response.into_reader().take(LARGEST).read_to_end(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn json(url: &str) -> Result<Value, String> {
    serde_json::from_slice(&get(url)?).map_err(|e| e.to_string())
}

fn blob_id(bytes: &[u8]) -> String {
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", bytes.len()));
    hash.update(bytes);
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Seconds since 1970 of a `2026-12-13T18:05:00Z` time.
fn seconds(time: &str) -> Option<u64> {
    let mut parts = time.strip_suffix('Z')?.split(['-', 'T', ':']).map(|p| p.parse::<i64>().ok());
    let mut next = || parts.next().flatten();
    let (y, m, d, h, min, s) = (next()?, next()?, next()?, next()?, next()?, next()?);
    // Days since 1970, counting a year from March so that the leap day ends it.
    let y = if m <= 2 { y - 1 } else { y };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * ((m + 9) % 12) + 2) / 5 + d - 719_469;
    u64::try_from(days * 86_400 + h * 3600 + min * 60 + s).ok()
}

/// The data files of a repository tree that differ from the build's: `(path, blob id)`.
fn changed(tree: &[(String, String)]) -> Vec<(String, String)> {
    let built: HashMap<&str, &str> = BUILT.iter().copied().collect();
    let data = |p: &str| {
        ["crates/mctk-registry/data/", "crates/mctk-mapping/data/", "crates/mctk-convert/data/"].iter().any(|d| p.starts_with(d))
            && p.split('/').all(|part| !part.is_empty() && part != ".." && !part.contains(['\\', ':']))
    };
    tree.iter().filter(|(path, id)| data(path) && built.get(path.as_str()) != Some(&id.as_str())).cloned().collect()
}

/// Whether a downloaded file is one the app can read.
fn readable(path: &str, bytes: &[u8]) -> bool {
    if path.ends_with(".nbt.gz") {
        return mctk_nbt::decompress(bytes).is_ok_and(|(_, raw)| mctk_nbt::from_bytes(&raw, mctk_nbt::Flavor::Java).is_ok());
    }
    let Ok(text) = std::str::from_utf8(bytes) else { return false };
    if text.starts_with("#mctk-registry") {
        return mctk_registry::Registry::from_text(text).is_ok();
    }
    !text.trim().is_empty()
}

/// Looks for newer data and downloads it. The line to show on the splash screen.
pub fn check(root: &Path) -> Result<String, String> {
    let current = "Block mappings are up to date".to_string();
    let head = json(&format!("https://api.github.com/repos/{REPO}/commits/{BRANCH}"))?;
    let commit = head.get("sha").and_then(Value::as_str).ok_or("no commit")?.to_string();
    let at = head.pointer("/commit/committer/date").and_then(Value::as_str).and_then(seconds).ok_or("no commit date")?;
    if at <= BUILT_AT || read_current(root).is_some_and(|c| c.commit == commit && root.join(&c.commit).is_dir()) {
        return Ok(current);
    }
    let tree = json(&format!("https://api.github.com/repos/{REPO}/git/trees/{commit}?recursive=1"))?;
    let tree: Vec<(String, String)> = tree
        .get("tree")
        .and_then(Value::as_array)
        .ok_or("no file list")?
        .iter()
        .filter(|f| f.get("type").and_then(Value::as_str) == Some("blob"))
        .filter_map(|f| Some((f.get("path")?.as_str()?.to_string(), f.get("sha")?.as_str()?.to_string())))
        .collect();
    let changed = changed(&tree);
    if changed.iter().any(|(path, _)| path == FORMAT_PATH) {
        return Ok("Newer block mappings need an app update".into());
    }
    if changed.is_empty() {
        return Ok(current);
    }
    // Into a folder of its own, put in place only once every file is there and readable.
    let part = root.join(format!("{commit}.part"));
    let _ = std::fs::remove_dir_all(&part);
    for (path, id) in &changed {
        let bytes = get(&format!("https://raw.githubusercontent.com/{REPO}/{commit}/{path}"))?;
        if blob_id(&bytes) != *id || !readable(path, &bytes) {
            return Err(format!("the download of {path} is damaged"));
        }
        let file = part.join(path);
        std::fs::create_dir_all(file.parent().ok_or("bad path")?).map_err(|e| e.to_string())?;
        std::fs::write(file, bytes).map_err(|e| e.to_string())?;
    }
    let folder = root.join(&commit);
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::rename(&part, &folder).map_err(|e| e.to_string())?;
    std::fs::write(root.join("current.txt"), format!("{commit} {at}")).map_err(|e| e.to_string())?;
    Ok("Block mappings were updated".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_changed_data_files_are_fetched() {
        let (path, id) = BUILT[0];
        let tree = |p: &str, id: &str| (p.to_string(), id.to_string());
        let found = changed(&[
            tree(path, id),
            tree("crates/mctk-registry/data/java/99.tsv", "ab"),
            tree("crates/mctk-gui/src/main.rs", "cd"),
            tree("crates/mctk-mapping/data/../../../x", "ef"),
        ]);
        assert_eq!(found, [tree("crates/mctk-registry/data/java/99.tsv", "ab")]);
    }

    #[test]
    fn times_and_ids_are_read_as_git_writes_them() {
        assert_eq!(seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds("2026-12-13T18:05:00Z"), Some(1_797_185_100));
        assert_eq!(seconds("2024-03-01T00:00:00Z"), Some(1_709_251_200));
        assert_eq!(blob_id(b"hello\n"), "ce013625030ba8dba906f756967f9e9ca394464a");
    }

    #[test]
    fn downloaded_data_is_used_only_when_newer_than_the_build() {
        let root = std::env::temp_dir().join(format!("mctk-mappings-{}", std::process::id()));
        std::fs::create_dir_all(root.join("ab12")).unwrap();
        std::fs::write(root.join("current.txt"), format!("ab12 {}", BUILT_AT + 1)).unwrap();
        assert_eq!(installed(&root), Some(root.join("ab12")));
        std::fs::write(root.join("current.txt"), format!("ab12 {BUILT_AT}")).unwrap();
        assert_eq!(installed(&root), None);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
