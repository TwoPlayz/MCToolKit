//! MCToolKit's own resource pack folder (`<working dir>/resource_packs/default`): the game's
//! assets for the latest release, fetched from mcasset.cloud as they are wanted and kept here
//! (see `assets`), among them the game's picture for worlds without one.
//!
//! The textures are Mojang's artwork, so MCToolKit does not bundle them.

use std::path::{Path, PathBuf};

/// `<working dir>/resource_packs/default`.
pub fn default_dir(working_dir: &Path) -> PathBuf {
    working_dir.join("resource_packs").join("default")
}

/// Makes `pack` the folder the latest assets are kept in and checks they are current (on this
/// thread: call it from a background one). The quick part of [`ensure`], which the splash
/// screen waits for.
pub fn prepare(pack: &Path) {
    crate::assets::set_root(pack.to_path_buf());
    crate::assets::prepare();
}

/// The picture the game's world list shows for a world without an icon.
pub const WORLD_ICON: &str = "assets/minecraft/textures/misc/unknown_server.png";

/// All of it, in the background: [`prepare`], then the files the 3D view draws with, and
/// [`WORLD_ICON`].
pub fn ensure(pack: &Path) {
    prepare(pack);
    fetch_rest();
}

/// The files fetched ahead of use (see [`ensure`]), after [`prepare`].
pub fn fetch_rest() {
    // What the 3D view draws every block and item with, ahead of first use (not in tests,
    // which fetch only what they draw).
    #[cfg(not(test))]
    crate::assets::prefetch(&[
        "assets/minecraft/blockstates",
        "assets/minecraft/models/block",
        "assets/minecraft/models/item",
        "assets/minecraft/items",
        "assets/minecraft/textures/block",
        "assets/minecraft/textures/item",
    ]);
    crate::assets::fetch(WORLD_ICON);
}
