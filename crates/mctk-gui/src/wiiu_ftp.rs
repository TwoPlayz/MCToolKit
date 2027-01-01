//! Reaching a Wii U over the network: lists the Minecraft saves on it, downloads one, and sends a new one.
//!
//! The console runs an FTP server from homebrew (FTPiiU, "ftpiiu everywhere", …), usually on port 21 with no
//! password. A Wii U Edition save is two files in the game's save folder, `<id>` (the archive) and `<id>.ext`
//! (its name and picture), where the id looks like a time stamp (`261215160000`) and the real name of the world
//! is only inside the `.ext`. Sending never replaces a save already on the console: it always adds a new id.

use std::io::Cursor;
use std::net::ToSocketAddrs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use suppaftp::FtpStream;

/// Where the console's FTP server shows its internal storage, which depends on the homebrew.
const ROOTS: [&str; 3] = ["/storage_mlc/usr/save/00050000", "/vol/storage_mlc01/usr/save/00050000", "/storage_mlc01/usr/save/00050000"];
/// The game's title ids by region. The world itself is the same everywhere; the region only says which copy of
/// the game on the console (they keep their saves apart) the save belongs to.
const TITLES: [(&str, &str); 3] = [("101d9d00", "USA"), ("101d7500", "Europe"), ("101dbe00", "Japan")];

/// A world on the console.
#[derive(Clone, Debug)]
pub struct RemoteSave {
    /// The file name (the time stamp the game gave it).
    pub id: String,
    /// The folder it is in.
    pub dir: String,
    pub size: u64,
    /// Which player's saves it is in.
    pub user: String,
    /// The game's region it is a save of.
    pub region: &'static str,
    /// The world's name and its picture (a PNG), from the `.ext`.
    pub name: String,
    pub thumbnail: Vec<u8>,
}

fn connect(ip: &str) -> Result<FtpStream, String> {
    let ip = ip.trim();
    if ip.is_empty() {
        return Err(t!("wiiu_ftp.enter_the_wii_u_address").into());
    }
    let (host, port) = match ip.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => (h, p.parse::<u16>().unwrap_or(21)),
        _ => (ip, 21),
    };
    let addr = (host, port).to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or_else(|| t!("wiiu_ftp.no_such_address", value = ip))?;
    let mut ftp = FtpStream::connect_timeout(addr, Duration::from_secs(6)).map_err(|e| t!("wiiu_ftp.cannot_connect", value = ip, e = e))?;
    ftp.get_ref().set_read_timeout(Some(Duration::from_secs(30))).ok();
    ftp.login("anonymous", "anonymous").map_err(|e| e.to_string())?;
    // (Binary: in text mode servers refuse SIZE, and may change line ends inside a save.)
    ftp.transfer_type(suppaftp::types::FileType::Binary).map_err(|e| e.to_string())?;
    Ok(ftp)
}

/// The last part of a path a server listed (some give whole paths, some bare names).
fn leaf(s: &str) -> &str {
    s.trim_end_matches('/').rsplit('/').next().unwrap_or(s)
}

/// A listing of a folder, tried again once when it fails: a busy console (or a Wi-Fi hiccup) sometimes refuses a
/// data connection that the next one gets.
fn nlst(ftp: &mut FtpStream, dir: &str) -> Option<Vec<String>> {
    for _ in 0..3 {
        if let Ok(list) = ftp.nlst(Some(dir)) {
            return Some(list);
        }
    }
    None
}

/// A place on the console worlds are kept: one region's game, one player.
#[derive(Clone, Debug)]
pub struct Target {
    pub region: &'static str,
    pub user: String,
    pub dir: String,
}

impl Target {
    pub fn label(&self) -> String {
        format!("{} \u{b7} {}", self.region, user_label(&self.user))
    }
}

/// A player as the console numbers them: `80000001` is the first account made on it.
pub fn user_label(user: &str) -> String {
    match user.strip_prefix("8000000").and_then(|n| n.parse::<u32>().ok()) {
        Some(n) => format!("{} {n} ({user})", t!("wiiu_ftp.player")),
        None if user == "common" => t!("wiiu_ftp.shared").into(),
        None => user.to_string(),
    }
}

struct Folder {
    target: Target,
    names: Vec<String>,
}

/// Every save folder the console has, with its listing.
fn folders(ftp: &mut FtpStream) -> Vec<Folder> {
    let mut found = Vec::new();
    for root in ROOTS {
        for (title, region) in TITLES {
            let users_dir = format!("{root}/{title}/user");
            let Some(users) = nlst(ftp, &users_dir) else { continue };
            for user in users.iter().map(|u| leaf(u)).filter(|u| !u.is_empty() && !u.contains('.')) {
                let dir = format!("{users_dir}/{user}");
                // (An empty folder may list as an error: it is still a place to put a world.)
                let names = nlst(ftp, &dir).map(|l| l.iter().map(|n| leaf(n).to_string()).collect()).unwrap_or_default();
                found.push(Folder { target: Target { region, user: user.to_string(), dir }, names });
            }
        }
        if !found.is_empty() {
            break;
        }
    }
    found
}

/// The places on the console at `ip` that worlds can be sent to.
pub fn targets(ip: &str) -> Result<Vec<Target>, String> {
    let mut ftp = connect(ip)?;
    let found: Vec<Target> = folders(&mut ftp).into_iter().map(|f| f.target).collect();
    let _ = ftp.quit();
    if found.is_empty() { Err(t!("wiiu_ftp.no_minecraft_saves_folder").into()) } else { Ok(found) }
}

/// The Minecraft saves on the console at `ip`.
pub fn list(ip: &str) -> Result<Vec<RemoteSave>, String> {
    let mut ftp = connect(ip)?;
    let mut saves = Vec::new();
    let folders = folders(&mut ftp);
    if folders.is_empty() {
        let _ = ftp.quit();
        return Err(t!("wiiu_ftp.no_minecraft_saves_folder").into());
    }
    for Folder { target: Target { region, user, dir }, names } in folders {
        for name in &names {
            let Some(id) = name.strip_suffix(".ext") else { continue };
            if id.is_empty() || !names.iter().any(|n| n == id) {
                continue;
            }
            let size = ftp.size(format!("{dir}/{id}")).map(|s| s as u64).unwrap_or(0);
            let ext = ftp.retr_as_buffer(&format!("{dir}/{name}")).ok().and_then(|b| mctk_console::parse_wiiu_ext(&b.into_inner()).ok());
            let shown = ext.as_ref().map(|e| e.name.clone()).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| id.to_string());
            saves.push(RemoteSave { id: id.to_string(), dir: dir.clone(), size, user: user.clone(), region, name: shown, thumbnail: ext.map(|e| e.thumbnail).unwrap_or_default() });
        }
    }
    let _ = ftp.quit();
    Ok(saves)
}

/// When a save was made, from its id (seconds since 1970, in the console's own clock); 0 when the id is not a
/// time stamp.
pub fn id_time(id: &str) -> i64 {
    let n = |a: usize| id.get(a..a + 2).and_then(|s| s.parse::<i64>().ok());
    let (Some(y), Some(m), Some(d), Some(h), Some(mi), Some(s)) = (n(0), n(2), n(4), n(6), n(8), n(10)) else { return 0 };
    if id.len() < 12 || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return 0;
    }
    let y = 2000 + y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe - 719_468) * 86_400 + h * 3600 + mi * 60 + s
}

/// Copies a save from the console into `into` (as `<id>` and `<id>.ext`), or into a folder beside it (see [`keep_copy`]). The
/// path of the `.ext`, which is what the app opens a Wii U save by.
pub fn download(ip: &str, save: &RemoteSave, into: &Path) -> Result<PathBuf, String> {
    let mut ftp = connect(ip)?;
    let mut read = |file: String| {
        let got = ftp.retr_as_buffer(&format!("{}/{file}", save.dir)).map_err(|e| t!("wiiu_ftp.download_failed", value = file, e = e));
        got.map(Cursor::into_inner)
    };
    let (data, ext) = (read(save.id.clone())?, read(format!("{}.ext", save.id))?);
    let _ = ftp.quit();
    keep_copy(into, &save.id, &data, &ext).map_err(|e| e.to_string())
}

/// Puts a save copied from the console into `into`. The world is worked on there and saved there, so one that was changed since
/// is not written over: the console's then goes into `<id> (2)` and so on. One that is the same is left alone.
fn keep_copy(into: &Path, id: &str, data: &[u8], ext: &[u8]) -> std::io::Result<PathBuf> {
    let mut folder = into.to_path_buf();
    for n in 2.. {
        if std::fs::read(folder.join(id)).map_or(true, |there| there == data) {
            break;
        }
        folder = into.with_file_name(format!("{id} ({n})"));
    }
    let companion = folder.join(format!("{id}.ext"));
    if !folder.join(id).is_file() || !companion.is_file() {
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join(id), data)?;
        std::fs::write(&companion, ext)?;
    }
    Ok(companion)
}

/// Stores `from` as `path`. The data connection is closed on our side as soon as the last byte is out (some
/// servers do not answer before they see that).
fn put(ftp: &mut FtpStream, path: &str, from: &mut impl std::io::Read) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| t!("wiiu_ftp.upload_failed", e = e);
    let mut data = ftp.put_with_stream(path).map_err(|e| fail(&e))?;
    data.get_ref().set_nodelay(true).ok();
    std::io::copy(from, &mut data).map_err(|e| fail(&e))?;
    std::io::Write::flush(&mut data).map_err(|e| fail(&e))?;
    data.get_ref().shutdown(std::net::Shutdown::Write).ok();
    ftp.finalize_put_stream(data).map_err(|e| fail(&e))
}

/// A time stamp as the game names its saves: `yyMMddHHmmss`.
fn stamp(now: std::time::SystemTime) -> String {
    let secs = now.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{:02}{month:02}{day:02}{:02}{:02}{:02}", year.rem_euclid(100), rest / 3600, rest % 3600 / 60, rest % 60)
}

/// Adds the save `file` (the archive) with the name and picture in `ext` to the console, as a new world.
/// What was added, as the console shows it.
pub fn upload(ip: &str, file: &Path, ext: &[u8], to: &Target) -> Result<String, String> {
    let mut ftp = connect(ip)?;
    let dir = &to.dir;
    let names: Vec<String> = nlst(&mut ftp, dir).map(|l| l.iter().map(|n| leaf(n).to_string()).collect()).unwrap_or_default();
    let mut id = stamp(std::time::SystemTime::now());
    let mut n = 0;
    while names.iter().any(|x| x == &id || x == &format!("{id}.ext")) {
        n += 1;
        id = format!("{}{:02}", &stamp(std::time::SystemTime::now())[..10], n % 100);
    }
    let mut data = std::fs::File::open(file).map_err(|e| e.to_string())?;
    let sent = put(&mut ftp, &format!("{dir}/{id}"), &mut data)
        // (The companion last: a save is listed once it has one, so a stopped upload leaves nothing showing.)
        .and_then(|()| put(&mut ftp, &format!("{dir}/{id}.ext"), &mut Cursor::new(ext.to_vec())));
    if let Err(e) = sent {
        // A half-sent world is taken off again where the console lets us.
        if let Ok(mut again) = connect(ip) {
            let _ = again.rm(format!("{dir}/{id}"));
            let _ = again.rm(format!("{dir}/{id}.ext"));
        }
        return Err(e);
    }
    let _ = ftp.quit();
    Ok(format!("{dir}/{id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_look_like_the_games() {
        // 2026-12-15 16:00:00 UTC.
        let t = std::time::UNIX_EPOCH + Duration::from_secs(1_797_350_400);
        assert_eq!(stamp(t), "261215160000");
        assert_eq!(stamp(std::time::UNIX_EPOCH), "700101000000");
    }

    #[test]
    fn a_world_worked_on_is_not_written_over_by_the_consoles() {
        let dir = std::env::temp_dir().join(format!("mctk-keep-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (into, id) = (dir.join("261215160000"), "261215160000");
        let get = || keep_copy(&into, id, b"console's", b"ext").unwrap();
        let first = get();
        assert_eq!(first, into.join("261215160000.ext"));
        assert_eq!(get(), first, "the same world");
        std::fs::write(into.join(id), b"mine").unwrap();
        let second = get();
        assert_eq!(second, dir.join("261215160000 (2)").join("261215160000.ext"));
        assert!(std::fs::read(into.join(id)).unwrap() == b"mine" && std::fs::read(second.with_extension("")).unwrap() == b"console's");
        assert_eq!(get(), second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn id_times_invert_stamps() {
        assert_eq!(id_time("261215160000"), 1_797_350_400);
        assert_eq!(id_time("nonsense"), 0);
    }

    /// Against a real or fake console: `MCTK_FTP_TEST=127.0.0.1:2121 cargo test -p mctk-gui wiiu_ftp -- --ignored`.
    /// Lists, copies a world off, sends it back as a new one and checks it is listed beside the first.
    #[test]
    #[ignore]
    fn round_trip_against_a_console() {
        let ip = std::env::var("MCTK_FTP_TEST").expect("MCTK_FTP_TEST=<address>");
        let before = list(&ip).expect("list");
        assert!(!before.is_empty(), "the console shows no saves");
        let first = &before[0];
        let dir = std::env::temp_dir().join("mctk-ftp-test");
        let _ = std::fs::remove_dir_all(&dir);
        let ext = download(&ip, first, &dir).expect("download");
        assert!(ext.is_file());
        let data = dir.join(&first.id);
        assert_eq!(std::fs::metadata(&data).unwrap().len(), first.size);
        let added = upload(&ip, &data, &std::fs::read(&ext).unwrap(), &targets(&ip).expect("targets").into_iter().find(|t| t.dir == first.dir).expect("target")).expect("upload");
        let after = list(&ip).expect("list again");
        assert_eq!(after.len(), before.len() + 1, "{added}");
        assert!(after.iter().any(|s| added.ends_with(&s.id) && s.name == first.name && s.size == first.size));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Against a console with more than one game region and player: they are all found, and named.
    #[test]
    #[ignore]
    fn finds_every_place() {
        let ip = std::env::var("MCTK_FTP_TEST").expect("MCTK_FTP_TEST=<address>");
        let found = targets(&ip).expect("targets");
        eprintln!("{:?}", found.iter().map(Target::label).collect::<Vec<_>>());
        assert!(found.len() >= 3);
        assert!(found.iter().any(|t| t.region == "Europe" && t.user == "80000002"));
    }

    #[test]
    fn users_are_named() {
        assert_eq!(user_label("80000002"), "Player 2 (80000002)");
        assert_eq!(user_label("common"), "Shared");
        assert_eq!(user_label("abc"), "abc");
    }

    #[test]
    fn leaves() {
        assert_eq!(leaf("/a/b/261215160000.ext"), "261215160000.ext");
        assert_eq!(leaf("261215160000"), "261215160000");
    }
}
