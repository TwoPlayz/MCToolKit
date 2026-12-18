//! Updates: asks GitHub for the latest release and, when it is newer than the running version and
//! the user says so (see `update_ui`), downloads the Windows build from that release and puts it in the place
//! of the running one (the old file is kept beside it until the next start, then removed), so the
//! app restarts as the new version. Where that cannot be done (another system, a folder the
//! user cannot write to) the release page is offered instead.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value;

/// `owner/name` of the GitHub repository that publishes MCToolKit releases.
pub const REPO: &str = "TwoPlayz/MCToolKit";

#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub version: String,
    pub url: String,
    /// The release's Windows build (a zip with `MCToolKit.exe`): where to get it and its size.
    pub asset: Option<(String, u64)>,
}

/// How far a download has come (for the dialog).
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
}

pub fn releases_url() -> String {
    format!("https://github.com/{REPO}/releases/latest")
}

/// Whether this build can replace itself with `u`'s download.
pub fn can_install(u: &Update) -> bool {
    cfg!(windows) && u.asset.is_some()
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(8)).timeout_read(Duration::from_secs(30)).build()
}

/// The newest release when it is newer than this build, `None` when up to date.
pub fn check() -> Result<Option<Update>, String> {
    // Developer builds: MCTK_FAKE_UPDATE=<version> finds that release, to see the dialog and the
    // banner. Its download does not exist, so nothing is installed.
    #[cfg(debug_assertions)]
    if let Ok(version) = std::env::var("MCTK_FAKE_UPDATE") {
        let asset = format!("https://github.com/{REPO}/releases/download/v{version}/none.zip");
        return Ok(Some(Update { version, url: releases_url(), asset: Some((asset, 0)) }));
    }
    let body = agent()
        .get(&format!("https://api.github.com/repos/{REPO}/releases/latest"))
        .set("User-Agent", concat!("MCToolKit/", env!("CARGO_PKG_VERSION")))
        .set("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(8))
        .call()
        .map_err(|e| e.to_string())?
        .into_string()
        .map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let tag = v.get("tag_name").and_then(Value::as_str).ok_or(t!("update.the_release_has_no_tag"))?;
    let url = v.get("html_url").and_then(Value::as_str).map_or_else(releases_url, str::to_string);
    Ok(is_newer(tag, env!("CARGO_PKG_VERSION")).then(|| Update { version: tag.trim_start_matches(['v', 'V']).to_string(), url, asset: pick_asset(&v) }))
}

/// How this build's release zip is named at its end: `MCToolKit-v1.2.3-<this>.zip`. The 64-bit
/// build is `windows-x64`, the 32-bit one `win32-x86` (not "windows", so a program from before
/// there were two never takes it for its own update). `None` where releases have no build for
/// this kind of computer (it is told to use the release page).
fn asset_tag() -> Option<&'static str> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some("windows-x64")
    } else if cfg!(all(windows, target_arch = "x86")) {
        Some("win32-x86")
    } else {
        None
    }
}

/// The release's zip for this kind of computer, from its `assets`.
fn pick_asset(release: &Value) -> Option<(String, u64)> {
    pick_asset_for(release, asset_tag()?)
}

fn pick_asset_for(release: &Value, tag: &str) -> Option<(String, u64)> {
    release.get("assets")?.as_array()?.iter().find_map(|a| {
        let name = a.get("name")?.as_str()?.to_lowercase();
        if !name.ends_with(&format!("-{tag}.zip")) {
            return None;
        }
        Some((a.get("browser_download_url")?.as_str()?.to_string(), a.get("size").and_then(Value::as_u64).unwrap_or(0)))
    })
}

/// The folder in the system's temp folder where an update is downloaded and unpacked. Nothing is
/// created beside the running program until the new build puts itself there.
fn staging_dir() -> PathBuf {
    std::env::temp_dir().join("mctk-update")
}

/// The running program's file, and where the new build is unpacked (it keeps the program's file name).
fn files() -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let name = exe.file_name().ok_or(t!("update.no_program_name"))?.to_owned();
    let dir = staging_dir();
    let staged = dir.join(name);
    Ok((exe, dir.join("update.zip"), staged))
}

/// Removes what an update left behind: its folder in the temp folder, and the files an older
/// version's updater put beside the program (the replaced file, a half download).
pub fn clean_up() {
    let _ = std::fs::remove_dir_all(staging_dir());
    if let Ok(exe) = std::env::current_exe() {
        for ext in ["download", "new", "old"] {
            let _ = std::fs::remove_file(exe.with_extension(ext));
        }
    }
}

/// Downloads `u`'s build and unpacks it in the temp folder. The running program is not touched:
/// [`relaunch`] starts the new build from there, and it puts itself in the old one's place once the
/// old one has closed.
pub fn install(u: &Update, progress: &Progress) -> Result<(), String> {
    if !cfg!(windows) {
        return Err(t!("update.updates_are_installed_on_windows").into());
    }
    let (url, size) = u.asset.clone().ok_or(t!("update.the_release_has_no_windows_download"))?;
    let (exe, zip_path, staged) = files()?;
    // Only from this project's own releases.
    if !url.starts_with(&format!("https://github.com/{REPO}/releases/download/")) {
        return Err(t!("update.the_download_is_not_from_the_projects").into());
    }
    // Found out now, not after the program has closed: the new build must be able to write over this one.
    check_writable(&exe)?;
    let _ = std::fs::remove_dir_all(staging_dir());
    std::fs::create_dir_all(staging_dir()).map_err(|e| t!("update.could_not_save_the_download_beside_the", e = e))?;
    let response = agent().get(&url).set("User-Agent", concat!("MCToolKit/", env!("CARGO_PKG_VERSION"))).call().map_err(|e| t!("update.could_not_download_it", e = e))?;
    let total = response.header("Content-Length").and_then(|s| s.parse().ok()).unwrap_or(size);
    progress.total.store(total, Ordering::Relaxed);
    let mut reader = response.into_reader();
    let mut file = std::fs::File::create(&zip_path).map_err(|e| t!("update.could_not_save_the_download_beside_the", e = e))?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|e| t!("update.the_download_stopped", e = e))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        progress.done.fetch_add(n as u64, Ordering::Relaxed);
    }
    drop(file);
    let result = unpack(&exe, &zip_path, &staged);
    let _ = std::fs::remove_file(&zip_path);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(staging_dir());
    }
    result
}

/// Whether a file can be created in the program's folder (a new build has to be written there). The
/// test file is removed at once.
fn check_writable(exe: &std::path::Path) -> Result<(), String> {
    let dir = exe.parent().ok_or(t!("update.no_program_name"))?;
    let probe = dir.join(format!(".mctk-write-test-{}", std::process::id()));
    let made = std::fs::File::create(&probe).map(|_| ());
    let _ = std::fs::remove_file(&probe);
    made.map_err(|e| t!("update.could_not_replace_the_program_is_it_in_a", e = e))
}

fn unpack(exe: &std::path::Path, zip_path: &std::path::Path, new_path: &std::path::Path) -> Result<(), String> {
    let name = exe.file_name().and_then(|n| n.to_str()).ok_or(t!("update.no_program_name"))?.to_lowercase();
    let mut archive = zip::ZipArchive::new(std::fs::File::open(zip_path).map_err(|e| e.to_string())?).map_err(|e| t!("update.the_download_is_not_a_zip", e = e))?;
    let mut found = false;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let is_exe = entry.name().rsplit(['/', '\\']).next().is_some_and(|n| n.to_lowercase() == name);
        if !is_exe {
            continue;
        }
        let mut out = std::fs::File::create(new_path).map_err(|e| t!("update.could_not_write_the_new_program_beside", e = e))?;
        std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        found = true;
        break;
    }
    if !found {
        return Err(t!("update.the_download_has_no_program_in_it").into());
    }
    // A program, and not a stub: the right start and a sensible size.
    let mut head = [0u8; 2];
    let size = std::fs::metadata(new_path).map(|m| m.len()).unwrap_or(0);
    if size < 1_000_000 || std::fs::File::open(new_path).and_then(|mut f| f.read_exact(&mut head)).is_err() || &head != b"MZ" {
        return Err(t!("update.the_downloaded_program_looks_damaged").into());
    }
    Ok(())
}

/// Starts the new build from the temp folder (it replaces the old program once this one has exited,
/// then starts it), after an update; the caller then exits. Without a downloaded build it starts
/// this program again.
pub fn relaunch() {
    let Ok((exe, _, staged)) = files() else { return };
    if staged.is_file() {
        let _ = std::process::Command::new(&staged).arg(FINISH).arg(&exe).arg("--start").spawn();
    } else {
        let _ = std::process::Command::new(exe).arg("--updated").spawn();
    }
}

/// For a program with no window to restart (the AI server): the downloaded build replaces this one
/// once it has exited, and does not start it.
pub fn finish_on_exit() {
    let Ok((exe, _, staged)) = files() else { return };
    if staged.is_file() {
        let _ = std::process::Command::new(&staged).arg(FINISH).arg(&exe).spawn();
    }
}

/// The first argument the new build is started with from the temp folder: `--finish-update <the old
/// program> [--start]`.
pub const FINISH: &str = "--finish-update";

/// What the new build does when started with [`FINISH`]: it waits until the old program has closed
/// (Windows will not let a running program be written over), copies itself to its place and, with
/// `start`, starts it from there. Its own folder in the temp folder is removed by that start.
pub fn finish(target: &std::path::Path, start: bool) {
    let Ok(me) = std::env::current_exe() else { return };
    let mut copied = false;
    // Up to two minutes: the old program may still be saving or closing.
    for _ in 0..240 {
        match std::fs::copy(&me, target) {
            Ok(n) if std::fs::metadata(&me).is_ok_and(|m| m.len() == n) => {
                copied = true;
                break;
            }
            _ => std::thread::sleep(Duration::from_millis(500)),
        }
    }
    if copied && start {
        let _ = std::process::Command::new(target).arg("--updated").spawn();
    }
}
/// Numeric `major.minor.patch` comparison; a pre-release suffix is ignored.
fn parse(v: &str) -> Option<Vec<u64>> {
    let core = v.trim().trim_start_matches(['v', 'V']);
    let core = core.split(['-', '+']).next()?;
    core.split('.').map(|p| p.parse().ok()).collect()
}

fn is_newer(latest: &str, current: &str) -> bool {
    match (parse(latest), parse(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{finish, is_newer, pick_asset_for, staging_dir};

    #[test]
    fn the_update_is_staged_in_the_temp_folder() {
        assert!(staging_dir().starts_with(std::env::temp_dir()));
    }

    #[test]
    fn the_new_build_copies_itself_over_the_old_program() {
        let dir = std::env::temp_dir().join(format!("mctk-finish-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("MCToolKit.exe");
        std::fs::write(&target, b"old program").unwrap();
        finish(&target, false);
        let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), me);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compares_versions() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("0.1.1", "0.1.0"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(!is_newer("nightly", "0.1.0"));
    }

    #[test]
    fn the_zip_for_this_kind_of_computer_is_the_download() {
        let release: serde_json::Value = serde_json::from_str(
            r#"{"assets":[{"name":"notes.txt","browser_download_url":"https://x/notes","size":1},
            {"name":"MCToolKit-v0.2.0-windows-x64.zip","browser_download_url":"https://github.com/o/r/releases/download/v0.2.0/a.zip","size":123}]}"#,
        )
        .unwrap();
        assert_eq!(pick_asset_for(&release, "windows-x64"), Some(("https://github.com/o/r/releases/download/v0.2.0/a.zip".into(), 123)));
        assert_eq!(pick_asset_for(&serde_json::json!({"assets": []}), "windows-x64"), None);
        // Each build takes its own zip, whatever the order of the assets.
        let both: serde_json::Value = serde_json::from_str(
            r#"{"assets":[{"name":"MCToolKit-v1.9.1-win32-x86.zip","browser_download_url":"https://x/32","size":1},
            {"name":"MCToolKit-v1.9.1-linux-x64.zip","browser_download_url":"https://x/lin","size":2},
            {"name":"MCToolKit-v1.9.1-windows-x64.zip","browser_download_url":"https://x/64","size":3}]}"#,
        )
        .unwrap();
        assert_eq!(pick_asset_for(&both, "windows-x64").unwrap().0, "https://x/64");
        assert_eq!(pick_asset_for(&both, "win32-x86").unwrap().0, "https://x/32");
        // The old rule (any zip with "windows" in its name) would not have taken the 32-bit one.
        assert!(!"MCToolKit-v1.9.1-win32-x86.zip".contains("windows"));
    }
}