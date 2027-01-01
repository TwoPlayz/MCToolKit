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
    // (Not in tests, which fetch only what they draw.)
    #[cfg(not(test))]
    {
        // What the chests, heads and the like and the effects are drawn with in the lists to choose from, the sky and the particles
        // in 3D, and the empty slots, hearts and food: a few files, which are not to wait for the thousands below. (Each folder by itself, for the ones in it
        // are not looked into.)
        std::thread::spawn(|| {
            crate::assets::prefetch(&[
                "assets/minecraft/textures/mob_effect",
                "assets/minecraft/textures/entity",
                "assets/minecraft/textures/entity/chest",
                "assets/minecraft/textures/entity/shulker",
                "assets/minecraft/textures/entity/banner",
                "assets/minecraft/textures/entity/bell",
                "assets/minecraft/textures/entity/conduit",
                "assets/minecraft/textures/entity/decorated_pot",
                "assets/minecraft/textures/entity/copper_golem",
                "assets/minecraft/textures/entity/skeleton",
                "assets/minecraft/textures/entity/zombie",
                "assets/minecraft/textures/entity/creeper",
                "assets/minecraft/textures/entity/piglin",
                "assets/minecraft/textures/entity/enderdragon",
                "assets/minecraft/textures/entity/player/wide",
                "assets/minecraft/textures/entity/shield",
                "assets/minecraft/textures/environment",
                "assets/minecraft/textures/environment/celestial",
                "assets/minecraft/textures/environment/celestial/moon",
                "assets/minecraft/textures/particle",
                "assets/minecraft/textures/gui/sprites/container/slot",
                "assets/minecraft/textures/gui/sprites/hud",
                "assets/minecraft/textures/gui/sprites/hud/heart",
            ]);
        });
        // What the 3D view draws every block and item with.
        crate::assets::prefetch(&[
            "assets/minecraft/blockstates",
            "assets/minecraft/models/block",
            "assets/minecraft/models/item",
            "assets/minecraft/items",
            "assets/minecraft/textures/block",
            "assets/minecraft/textures/item",
        ]);
    }
    crate::assets::fetch(WORLD_ICON);
}
