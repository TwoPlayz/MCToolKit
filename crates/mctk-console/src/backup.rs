//! Where a backup of a file or folder goes before it is written over: `<name>_MCTBackup` the first
//! time, then `<name>_MCTBackup_2`, `_MCTBackup_3`... so every save keeps what it replaced and the
//! first backup, the world as it was, is never written over.

use std::path::{Path, PathBuf};

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

/// The next free backup name for `path`, with `suffix` (such as `_MCTBackup`, or
/// `_MCTBackup.zip`, where the number goes before the extension).
pub fn fresh_backup_path(path: &Path, suffix: &str) -> PathBuf {
    let first = with_suffix(path, suffix);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = suffix.split_once('.').map_or((suffix, String::new()), |(s, e)| (s, format!(".{e}")));
    (2..)
        .map(|n| with_suffix(path, &format!("{stem}_{n}{ext}")))
        .find(|p| !p.exists())
        .expect("a free name")
}

/// Copies the file at `path` (when there is one) to its next free `_MCTBackup` name.
pub fn back_up_file(path: &Path) -> std::io::Result<()> {
    if path.is_file() {
        std::fs::copy(path, fresh_backup_path(path, "_MCTBackup"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_backup_gets_a_name_of_its_own() {
        let dir = std::env::temp_dir().join(format!("mctk-backup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("GAMEDATA");
        std::fs::write(&file, b"1").unwrap();
        for _ in 0..3 {
            back_up_file(&file).unwrap();
        }
        let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["GAMEDATA", "GAMEDATA_MCTBackup", "GAMEDATA_MCTBackup_2", "GAMEDATA_MCTBackup_3"]);
        assert_eq!(fresh_backup_path(&dir.join("World"), "_MCTBackup.zip").file_name().unwrap(), "World_MCTBackup.zip");
        std::fs::write(dir.join("World_MCTBackup.zip"), b"").unwrap();
        assert_eq!(fresh_backup_path(&dir.join("World"), "_MCTBackup.zip").file_name().unwrap(), "World_MCTBackup_2.zip");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
