//! Where a backup of a file or folder goes before it is written over: `<name>_MCTBackup_<date>_<time>`,
//! by this computer's clock (such as `level.dat_MCTBackup_2026-12-19_23-45-12`), so every save keeps
//! what it replaced, the names sort by when they were made, and none is ever written over.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

thread_local! {
    /// The time one whole save is stamped with (see `pin_backup_stamp`).
    static PINNED: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The local date and time as year, month, day, hour, minute, second.
#[cfg(windows)]
pub fn local_now() -> [u32; 6] {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: GetLocalTime only fills in the SYSTEMTIME it is given.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    };
    [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond].map(u32::from)
}

#[cfg(unix)]
pub fn local_now() -> [u32; 6] {
    // SAFETY: `time` and `localtime_r` only write to the values they are given.
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return utc_now();
        }
        tm
    };
    [tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec].map(|v| v.max(0) as u32)
}

#[cfg(not(any(windows, unix)))]
pub fn local_now() -> [u32; 6] {
    utc_now()
}

/// The date and time in UTC, where the local time cannot be had.
#[cfg_attr(windows, allow(dead_code))]
fn utc_now() -> [u32; 6] {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    // Days since 1970-01-01 to a date (Howard Hinnant's civil_from_days).
    let z = secs.div_euclid(86_400) + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let t = secs.rem_euclid(86_400);
    [y, m, d, t / 3600, t % 3600 / 60, t % 60].map(|v| v as u32)
}

/// `2026-12-19_23-45-12`: sorts by time, and has no character a file name cannot hold.
fn stamp_of(t: [u32; 6]) -> String {
    format!("{:04}-{:02}-{:02}_{:02}-{:02}-{:02}", t[0], t[1], t[2], t[3], t[4], t[5])
}

/// The stamp backups made now are named with: the pinned one during a save, else the time now.
pub fn backup_stamp() -> String {
    PINNED.with(|p| p.borrow().clone()).unwrap_or_else(|| stamp_of(local_now()))
}

/// Keeps one time for every backup made on this thread until it is dropped, so all the files one
/// save replaces carry the same name.
pub struct PinnedStamp(bool);

impl Drop for PinnedStamp {
    fn drop(&mut self) {
        if self.0 {
            PINNED.with(|p| *p.borrow_mut() = None);
        }
    }
}

/// Pins the time now for the backups of one save (a save within a save keeps the outer one).
pub fn pin_backup_stamp() -> PinnedStamp {
    PINNED.with(|p| {
        let mut p = p.borrow_mut();
        if p.is_some() {
            return PinnedStamp(false);
        }
        *p = Some(stamp_of(local_now()));
        PinnedStamp(true)
    })
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

/// The backup name for `path` now, with `suffix` (such as `_MCTBackup`, or `_MCTBackup.zip`,
/// where the time goes before the extension). Should that name be taken (two saves in one second),
/// `_2`, `_3`... follows the time.
pub fn fresh_backup_path(path: &Path, suffix: &str) -> PathBuf {
    backup_path_at(path, suffix, &backup_stamp())
}

fn backup_path_at(path: &Path, suffix: &str, stamp: &str) -> PathBuf {
    let (stem, ext) = suffix.split_once('.').map_or((suffix, String::new()), |(s, e)| (s, format!(".{e}")));
    let first = with_suffix(path, &format!("{stem}_{stamp}{ext}"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| with_suffix(path, &format!("{stem}_{stamp}_{n}{ext}")))
        .find(|p| !p.exists())
        .expect("a free name")
}

/// Copies the file at `path` (when there is one) to its backup name.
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
    fn backups_are_named_by_date_and_time_and_never_written_over() {
        let dir = std::env::temp_dir().join(format!("mctk-backup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let name = |p: PathBuf| p.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(stamp_of([2026, 12, 9, 3, 4, 5]), "2026-12-09_03-04-05");
        let file = dir.join("GAMEDATA");
        let stamp = "2026-12-19_23-45-12";
        assert_eq!(name(backup_path_at(&file, "_MCTBackup", stamp)), "GAMEDATA_MCTBackup_2026-12-19_23-45-12");
        std::fs::write(backup_path_at(&file, "_MCTBackup", stamp), b"").unwrap();
        assert_eq!(name(backup_path_at(&file, "_MCTBackup", stamp)), "GAMEDATA_MCTBackup_2026-12-19_23-45-12_2");
        let world = dir.join("My World");
        assert_eq!(name(backup_path_at(&world, "_MCTBackup.zip", stamp)), "My World_MCTBackup_2026-12-19_23-45-12.zip");
        std::fs::write(backup_path_at(&world, "_MCTBackup.zip", stamp), b"").unwrap();
        assert_eq!(name(backup_path_at(&world, "_MCTBackup.zip", stamp)), "My World_MCTBackup_2026-12-19_23-45-12_2.zip");
        // Every copy of the same file in one pinned save is kept.
        std::fs::write(&file, b"1").unwrap();
        {
            let _pin = pin_backup_stamp();
            let inner = pin_backup_stamp();
            back_up_file(&file).unwrap();
            drop(inner);
            back_up_file(&file).unwrap();
        }
        let made: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("GAMEDATA_MCTBackup_") && !n.contains(stamp)).collect();
        assert_eq!(made.len(), 2, "{made:?}");
        let pinned = made.iter().map(|n| &n["GAMEDATA_MCTBackup_".len()..][..19]).collect::<Vec<_>>();
        assert_eq!(pinned[0], pinned[1], "one save, one time: {made:?}");
        assert_eq!(utc_now()[0] >= 2024, local_now()[0] >= 2024);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
