//! Records what the built-in data files are, so a later copy of the repository can be compared
//! with them (see `src/updates.rs`): each file's git blob id, and when this build's commit was made.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use sha1::{Digest, Sha1};

/// The folders of data that can be updated without a new release, from the repository's root.
const FOLDERS: [&str; 3] = ["crates/mctk-registry/data", "crates/mctk-mapping/data", "crates/mctk-convert/data"];

fn files(folder: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// The id git gives a file's contents. Text is stored with `\n` line ends, whatever the checkout has.
fn blob_id(mut bytes: Vec<u8>) -> String {
    if !bytes.contains(&0) {
        let mut plain = Vec::with_capacity(bytes.len());
        for (i, b) in bytes.iter().enumerate() {
            if *b != b'\r' || bytes.get(i + 1) != Some(&b'\n') {
                plain.push(*b);
            }
        }
        bytes = plain;
    }
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", bytes.len()));
    hash.update(&bytes);
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut built = String::from("pub const BUILT: &[(&str, &str)] = &[\n");
    for folder in FOLDERS {
        println!("cargo::rerun-if-changed={}", root.join(folder).display());
        let mut found = Vec::new();
        files(&root.join(folder), &mut found);
        found.sort();
        for path in found {
            let name = path.strip_prefix(&root).expect("under the root").to_string_lossy().replace('\\', "/");
            let id = blob_id(std::fs::read(&path).expect("readable data"));
            writeln!(built, "    ({name:?}, {id:?}),").expect("writes to a string");
        }
    }
    built.push_str("];\n");
    // The commit's time, or now for a copy without git.
    // (In a linked worktree `.git` is a file that says where its folder is. A path that is not there would have cargo
    // build this, and all that uses it, again every time.)
    let git = std::fs::read_to_string(root.join(".git")).ok();
    let git = root.join(git.as_deref().and_then(|s| s.strip_prefix("gitdir:")).map_or(".git", str::trim));
    let log = git.join("logs/HEAD");
    if log.is_file() {
        println!("cargo::rerun-if-changed={}", log.display());
    }
    let commit = std::process::Command::new("git")
        .args(["log", "-1", "--format=%ct"])
        .current_dir(&root)
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    let at = commit.unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()));
    writeln!(built, "pub const BUILT_AT: u64 = {at};").expect("writes to a string");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("set by cargo"));
    std::fs::write(out.join("built.rs"), built).expect("writes to the build folder");
}
