//! The PS3 controller button images, read out of the player's own copy of the game (never
//! shipped with the app) and kept beside the downloaded game files.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The pictures wanted, by their place in `skinPS3.fui` (all 30 by 30 there).
const WANTED: [usize; 18] = [13, 63, 65, 67, 69, 71, 73, 77, 78, 80, 82, 84, 86, 88, 90, 92, 94, 96];

/// Where to look from, and whether looking there has already failed.
static HINT: Mutex<(Option<PathBuf>, bool)> = Mutex::new((None, false));

/// A path the game may be found from: a world's save (inside the emulator), or the game's
/// `MediaPS3.arc` itself.
pub fn hint(path: &Path) {
    let mut hint = HINT.lock().expect("game hint");
    if hint.0.as_deref() != Some(path) {
        *hint = (Some(path.to_path_buf()), false);
    }
}

/// The picture a button code shows, going by the game's default controls; `None` for one whose
/// button is not known.
pub fn button(code: &str) -> Option<PathBuf> {
    let index = match code.trim_start_matches("CONTROLLER_") {
        "VK_A" | "ACTION_JUMP" => 90,
        "VK_X" | "ACTION_CRAFTING" => 92,
        "VK_B" | "BACK_BUTTON" | "ACTION_DROP" => 94,
        "VK_Y" | "ACTION_INVENTORY" => 96,
        "VK_LB" | "ACTION_LEFT_SCROLL" => 84,
        "VK_RB" | "ACTION_RIGHT_SCROLL" => 82,
        "VK_LT" | "ACTION_USE" => 80,
        "VK_RT" | "ACTION_ACTION" => 78,
        "VK_LS" | "ACTION_CAMERA" => 71,
        "VK_RS" | "ACTION_SNEAK" | "ACTION_DISMOUNT" => 73,
        "VK_BACK" => 86,
        "VK_START" => 88,
        "MENU_NAVIGATE" | "ACTION_MOVE" => 77,
        "ACTION_LOOK" => 13,
        "ACTION_DPAD_DOWN" => 63,
        "ACTION_DPAD_UP" => 65,
        "ACTION_DPAD_RIGHT" => 67,
        "ACTION_DPAD_LEFT" => 69,
        _ => return None,
    };
    picture(index)
}

/// Whether the game's pictures can be shown.
pub fn found() -> bool {
    picture(90).is_some()
}

fn picture(index: usize) -> Option<PathBuf> {
    let dir = crate::assets::root()?.join("mctk-ps3-buttons");
    let file = dir.join(format!("{index:03}.png"));
    if file.is_file() {
        return Some(file);
    }
    let mut hint = HINT.lock().expect("game hint");
    if hint.1 {
        return None;
    }
    let from = hint.0.clone()?;
    if find(&from).and_then(|arc| extract(&arc, &dir)).is_none() {
        hint.1 = true;
    }
    file.is_file().then_some(file)
}

/// The game's `MediaPS3.arc`, from a path near it.
fn find(from: &Path) -> Option<PathBuf> {
    if from.is_file() && from.extension().is_some_and(|e| e.eq_ignore_ascii_case("arc")) {
        return Some(from.to_path_buf());
    }
    const MEDIA: &str = "Common/Media/MediaPS3.arc";
    from.ancestors().find_map(|a| {
        if a.join(MEDIA).is_file() {
            return Some(a.join(MEDIA));
        }
        // The emulator's drive holds saves under `home` and games under `game`.
        std::fs::read_dir(a.join("game")).ok()?.flatten().map(|g| g.path().join("USRDIR").join(MEDIA)).find(|p| p.is_file())
    })
}

/// Writes the wanted button pictures of `arc`'s PS3 skin into `dir`.
fn extract(arc: &Path, dir: &Path) -> Option<()> {
    let data = std::fs::read(arc).ok()?;
    let number = |at: usize| Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize);
    let mut at = 4;
    let skin = (0..number(0)?).find_map(|_| {
        let length = usize::from(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?));
        let name = data.get(at + 2..at + 2 + length)?;
        at += 2 + length + 8;
        (name == b"skinPS3.fui").then(|| data.get(number(at - 8)?..)?.get(..number(at - 4)?))?
    })?;
    // The pictures are whole PNG files, one after another inside.
    let mut rest = skin;
    let mut index = 0;
    std::fs::create_dir_all(dir).ok()?;
    while let Some(start) = rest.windows(4).position(|w| w == b"\x89PNG") {
        let png = &rest[start..];
        let end = png.windows(4).position(|w| w == b"IEND")? + 8;
        let png = png.get(..end)?;
        // A different build of the game could order them otherwise: check the size.
        if WANTED.contains(&index) && png.get(16..24) == Some(&[0, 0, 0, 30, 0, 0, 0, 30][..]) {
            std::fs::write(dir.join(format!("{index:03}.png")), png).ok()?;
        }
        rest = &rest[start + end..];
        index += 1;
    }
    Some(())
}
