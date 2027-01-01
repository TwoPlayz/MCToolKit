//! Files that are written whole or not at all.

use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

/// Writes a file as `std::fs::write` does. One that is there already stays as it is until the new one is whole: a full disk, a
/// crash or a power cut half way leaves the old one.
pub fn write_whole(path: impl AsRef<Path>, data: impl AsRef<[u8]>) -> io::Result<()> {
    let (path, data) = (path.as_ref(), data.as_ref());
    if !path.exists() {
        let mut file = File::create(path)?;
        let written = file.write_all(data);
        drop(file);
        // (Half of one is not left there.)
        return written.inspect_err(|_| drop(std::fs::remove_file(path)));
    }
    // (A link stays one: what it leads to is written.)
    let path = if path.is_symlink() { path.canonicalize()? } else { path.to_path_buf() };
    // (What may not be written is not replaced either.)
    let old = OpenOptions::new().write(true).open(&path)?.metadata()?;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push("_mctk_new");
    let new = path.with_file_name(name);
    match File::create(&new) {
        Ok(mut file) => {
            let written = file.write_all(data).and_then(|()| flush(&file));
            let alike = like(&file, &old);
            drop(file);
            let takes_its_place = || {
                // (A virus scanner, say, may have one of the two open for a moment.)
                (0..3).any(|n| {
                    std::thread::sleep(Duration::from_millis(20 * n));
                    std::fs::rename(&new, &path).is_ok()
                })
            };
            if written.is_ok() && alike.is_ok() && takes_its_place() {
                return Ok(());
            }
            let _ = std::fs::remove_file(&new);
            written?;
        }
        Err(e) if e.kind() == io::ErrorKind::StorageFull => return Err(e),
        Err(_) => {}
    }
    // No new file can be made there, or another program keeps the old one open: it is written where it is, and cut to its new
    // length only at the end.
    let mut file = OpenOptions::new().write(true).open(&path)?;
    file.write_all(data)?;
    file.set_len(data.len() as u64)?;
    flush(&file)
}

/// Has the drive write what it still holds back. Where it cannot be told to, it does so when it likes: that is no reason not to
/// save there.
fn flush(file: &File) -> io::Result<()> {
    let done = file.sync_all();
    // (A Mac has the drive empty its own memory too, which few in a network can. The file is at least sent there then: that the
    // drive is full may only be said to that.)
    #[cfg(target_vendor = "apple")]
    let done = done.or_else(|_| send(file));
    match done {
        Err(e) if cannot_flush(&e) => Ok(()),
        done => done,
    }
}

#[cfg(target_vendor = "apple")]
fn send(file: &File) -> io::Result<()> {
    use std::{ffi::c_int, os::fd::AsRawFd};
    unsafe extern "C" {
        safe fn fsync(fd: c_int) -> c_int;
    }
    if fsync(file.as_raw_fd()) == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Whether that is how a drive says that it knows no such thing. (Some on the network do not: a Mac gets 45 from them.)
fn cannot_flush(e: &io::Error) -> bool {
    const SAID: &[i32] = if cfg!(windows) { &[1, 50] } else if cfg!(target_os = "linux") { &[95] } else { &[45, 102] };
    matches!(e.kind(), io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput) || e.raw_os_error().is_some_and(|n| SAID.contains(&n))
}

/// Gives the new file the owner and the rights of the old one (a server's world stays the server's, whoever writes it).
#[cfg(unix)]
fn like(new: &File, old: &Metadata) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, fchown};
    let made = new.metadata()?;
    if (made.uid(), made.gid()) != (old.uid(), old.gid()) {
        fchown(new, Some(old.uid()), Some(old.gid()))?;
    }
    new.set_permissions(old.permissions())
}

#[cfg(not(unix))]
fn like(_: &File, _: &Metadata) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::path::PathBuf;

    /// A folder with one file in it.
    fn folder(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("mctk-whole-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("level.dat");
        write_whole(&file, b"what was there").unwrap();
        (dir, file)
    }

    fn names(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()
    }

    /// The old file is not touched: whoever has it open still reads all of it.
    #[test]
    fn a_new_file_takes_the_place_of_the_old_one() {
        let (dir, file) = folder("new");
        let mut old = File::open(&file).unwrap();
        write_whole(&file, b"new").unwrap();
        let mut was = String::new();
        old.read_to_string(&mut was).unwrap();
        assert_eq!((was.as_str(), std::fs::read(&file).unwrap().as_slice(), names(&dir)), ("what was there", &b"new"[..], vec!["level.dat".to_string()]));
        drop(old);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_may_not_be_written_stays() {
        let (dir, file) = folder("locked");
        let may = std::fs::metadata(&file).unwrap().permissions();
        let mut may_not = may.clone();
        may_not.set_readonly(true);
        std::fs::set_permissions(&file, may_not).unwrap();
        assert!(write_whole(&file, b"new").is_err());
        assert_eq!((std::fs::read(&file).unwrap().as_slice(), names(&dir).len()), (&b"what was there"[..], 1));
        std::fs::set_permissions(&file, may).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// (A full one is a reason.)
    #[test]
    fn a_drive_that_cannot_be_told_to_write_at_once_will_do() {
        let (unknown, full) = if cfg!(windows) { (50, 112) } else if cfg!(target_os = "macos") { (45, 28) } else { (95, 28) };
        assert!(cannot_flush(&io::Error::from_raw_os_error(unknown)) && !cannot_flush(&io::Error::from_raw_os_error(full)));
    }

    /// Where no new file can be made beside it (here something else has that name), it is written where it is.
    #[test]
    fn with_no_room_beside_it_a_file_is_written_in_place() {
        let (dir, file) = folder("no-room");
        std::fs::create_dir(dir.join("level.dat_mctk_new")).unwrap();
        for new in [&b"short"[..], b"longer than what was there"] {
            write_whole(&file, new).unwrap();
            assert_eq!(std::fs::read(&file).unwrap(), new);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The same while a program has it open that does not let it be replaced.
    #[cfg(windows)]
    #[test]
    fn a_file_that_is_kept_open_is_written_in_place() {
        use std::os::windows::fs::OpenOptionsExt;
        let (dir, file) = folder("held");
        let held = OpenOptions::new().read(true).share_mode(3).open(&file).unwrap();
        write_whole(&file, b"short").unwrap();
        drop(held);
        assert_eq!((std::fs::read(&file).unwrap().as_slice(), names(&dir).len()), (&b"short"[..], 1));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
