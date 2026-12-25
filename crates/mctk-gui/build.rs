//! Lists the vector icons in `assets/icons/` for the app to embed, and embeds the exe's icon
//! on Windows.

use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());

    // Every `assets/icons/NAME.svg` becomes ("NAME", its text).
    let dir = manifest_dir.join("assets/icons");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("assets/icons")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "svg"))
        .collect();
    files.sort();
    let mut code = String::from("pub const SVGS: &[(&str, &str)] = &[\n");
    for f in &files {
        println!("cargo:rerun-if-changed={}", f.display());
        let name = f.file_stem().unwrap().to_string_lossy();
        code.push_str(&format!("    ({name:?}, include_str!({:?})),\n", f.display().to_string()));
    }
    code.push_str("];\n");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("icon_list.rs");
    std::fs::write(out, code).unwrap();

    // The exe's icon (Explorer, taskbar, Alt-Tab), from the same mark used for the
    // in-app title bar and the runtime window icon (see `examples/gen_logo.rs`), its manifest
    // and the version its file's properties show.
    let assets = manifest_dir.join("assets");
    for file in ["icon.rc", "logo.ico", "app.manifest"] {
        println!("cargo:rerun-if-changed={}", assets.join(file).display());
    }
    // Direct3D 12's shader compiler is loaded when it is first used: a Windows 7 that was never updated lacks it,
    // and would not start the program at all.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:d3dcompiler_47.dll");
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let part = |name: &str| std::env::var(format!("CARGO_PKG_VERSION_{name}")).unwrap();
        let numbers = format!("{},{},{},0", part("MAJOR"), part("MINOR"), part("PATCH"));
        let rc = std::fs::read_to_string(assets.join("icon.rc"))
            .expect("assets/icon.rc")
            .replace("@ASSETS@", &assets.display().to_string().replace('\\', "/"))
            .replace("@VERSION_NUMBERS@", &numbers)
            .replace("@VERSION@", &std::env::var("CARGO_PKG_VERSION").unwrap());
        let icon_rc = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("icon.rc");
        std::fs::write(&icon_rc, rc).unwrap();
        if let Err(e) = embed_resource::compile(&icon_rc, embed_resource::NONE).manifest_optional()
        {
            println!("cargo:warning=could not embed the exe icon: {e}");
        }
    }
}
