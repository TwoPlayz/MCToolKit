//! Which graphics API the window is drawn with, and what is tried when one does not start.
//!
//! The choice comes from (first found wins) `--renderer <name>` on the command line, the
//! `MCTK_RENDERER` environment variable, then the Graphics setting. The names are `auto`,
//! `dx12`, `dx11` (drawn without wgpu, see `dx11`), `vulkan`, `metal` and `gl` (OpenGL: through
//! wgpu, or without it on older drivers). Whatever is chosen, the others follow as fallbacks when it cannot start.

use eframe::egui_wgpu::wgpu;

/// The values the setting and the switches take, in the order the Settings page lists them.
pub const NAMES: [&str; 5] = ["auto", "vulkan", "dx12", "dx11", "gl"];

/// One thing to try: wgpu over these APIs, or the Direct3D 11 or plain OpenGL drawing (no wgpu).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attempt {
    Wgpu(wgpu::Backends),
    /// On a graphics card, or with Windows' software renderer (Windows only).
    Dx11 { software: bool },
    OpenGl,
}

/// The name as typed, or None when it is not one of the known names (case and `gles`/`opengl`
/// spellings are forgiven).
pub fn parse(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "" | "auto" | "default" => Some("auto"),
        "vulkan" | "vk" => Some("vulkan"),
        "dx12" | "d3d12" | "directx" | "directx12" => Some("dx12"),
        "dx11" | "d3d11" | "directx11" => Some("dx11"),
        "metal" => Some("metal"),
        "gl" | "opengl" | "gles" | "mesa" => Some("gl"),
        _ => None,
    }
}

/// `--renderer x` or `--renderer=x` among the arguments.
pub fn from_args(args: impl IntoIterator<Item = String>) -> Option<String> {
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        if a == "--renderer" {
            return args.next();
        }
        if let Some(v) = a.strip_prefix("--renderer=") {
            return Some(v.to_string());
        }
    }
    None
}

/// The wanted API: the switch, else the environment, else the setting. An unknown name is
/// reported and treated as `auto`.
pub fn wanted(setting: &str) -> &'static str {
    let given = from_args(std::env::args().skip(1)).or_else(|| std::env::var("MCTK_RENDERER").ok());
    match given {
        Some(g) => parse(&g).unwrap_or_else(|| {
            eprintln!("Unknown renderer '{g}' (use auto, vulkan, dx12, dx11, metal or gl); choosing automatically");
            "auto"
        }),
        None => parse(setting).unwrap_or("auto"),
    }
}

/// The APIs to try for a choice, in order. `real_dx12` says whether Direct3D 12 shows a real
/// graphics card (not just Windows' software WARP); it is only looked at on Windows.
pub fn attempts(choice: &str, real_dx12: impl FnOnce() -> bool) -> Vec<Attempt> {
    use wgpu::Backends as B;
    let mut list: Vec<Attempt> = Vec::new();
    let mut push = |a: Attempt| {
        if !list.contains(&a) {
            list.push(a);
        }
    };
    let natively = if cfg!(windows) {
        // Vulkan first: it runs on more cards and drivers than Direct3D 12 (it reaches back to cards
        // that have no Direct3D 12 driver). Direct3D 12 follows where it has a real card (not just
        // Windows' software WARP), then Direct3D 11 on cards too old for both. Without any card it is
        // the software renderers: Direct3D 11's, which every Windows has and old processors run, then Direct3D 12's.
        let mut list = vec![Attempt::Wgpu(B::VULKAN)];
        if real_dx12() {
            list.push(Attempt::Wgpu(B::DX12));
        }
        list.extend([Attempt::Dx11 { software: false }, Attempt::Dx11 { software: true }, Attempt::Wgpu(B::VULKAN | B::DX12)]);
        list
    } else if cfg!(target_os = "macos") {
        vec![Attempt::Wgpu(B::METAL)]
    } else {
        vec![Attempt::Wgpu(B::VULKAN)]
    };
    match choice {
        "gl" => {
            push(Attempt::Wgpu(B::GL));
            push(Attempt::OpenGl);
        }
        "dx11" if cfg!(windows) => {
            push(Attempt::Dx11 { software: false });
            push(Attempt::Dx11 { software: true });
        }
        "vulkan" => push(Attempt::Wgpu(B::VULKAN)),
        "dx12" => push(Attempt::Wgpu(B::DX12)),
        "metal" => push(Attempt::Wgpu(B::METAL)),
        _ => {}
    }
    natively.into_iter().for_each(&mut push);
    // OpenGL through wgpu has the 3D world on the graphics card; the plain one runs on older drivers too.
    push(Attempt::Wgpu(B::GL));
    push(Attempt::OpenGl);
    list
}

/// Where in the list this run starts (`--renderer-from n`): the app starts itself again with it to try the
/// next one, as a program can have only one window loop, and what failed may have left the old one unusable.
const FROM: &str = "--renderer-from";

pub fn first_attempt(args: impl IntoIterator<Item = String>) -> usize {
    let mut args = args.into_iter().skip_while(|a| a != FROM).skip(1);
    args.next().and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// Starts the app again, as it was started, to try the renderers from this one on.
pub fn start_again(from: usize) -> std::io::Result<()> {
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if let Some(i) = args.iter().position(|a| a == FROM) {
        args.drain(i..(i + 2).min(args.len()));
    }
    std::process::Command::new(std::env::current_exe()?).args(args).arg(FROM).arg(from.to_string()).spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::Backends as B;

    #[test]
    fn names_are_understood() {
        assert_eq!(parse("Vulkan"), Some("vulkan"));
        assert_eq!(parse(" D3D12 "), Some("dx12"));
        assert_eq!(parse("OpenGL"), Some("gl"));
        assert_eq!(parse(""), Some("auto"));
        assert_eq!(parse("glide"), None);
    }

    #[test]
    fn a_restart_says_where_to_go_on() {
        let a = |s: &[&str]| first_attempt(s.iter().map(|s| s.to_string()));
        assert_eq!(a(&["--renderer", "gl", "--renderer-from", "2"]), 2);
        assert_eq!(a(&["--renderer", "gl"]), 0);
        assert_eq!(a(&["--renderer-from"]), 0);
        assert_eq!(from_args(["--renderer-from", "2"].map(String::from)), None);
    }

    #[test]
    fn switch_is_found() {
        let a = |s: &[&str]| from_args(s.iter().map(|s| s.to_string()));
        assert_eq!(a(&["--renderer", "gl"]), Some("gl".into()));
        assert_eq!(a(&["x", "--renderer=vulkan"]), Some("vulkan".into()));
        assert_eq!(a(&["x"]), None);
    }

    #[test]
    fn every_choice_has_fallbacks_and_forced_comes_first() {
        for c in NAMES {
            let l = attempts(c, || true);
            assert!(l.len() > 1 && l.contains(&Attempt::OpenGl), "{c}");
            // On Windows there is always the renderer that needs no graphics card or driver.
            assert_eq!(l.contains(&Attempt::Dx11 { software: true }), cfg!(windows), "{c}");
        }
        assert_eq!(attempts("gl", || true)[..2], [Attempt::Wgpu(B::GL), Attempt::OpenGl]);
        assert_eq!(attempts("vulkan", || true)[0], Attempt::Wgpu(B::VULKAN));
        assert_eq!(attempts("dx12", || false)[0], Attempt::Wgpu(B::DX12));
        // Automatic on Windows tries Vulkan before Direct3D 12.
        if cfg!(windows) {
            assert_eq!(attempts("auto", || true)[..2], [Attempt::Wgpu(B::VULKAN), Attempt::Wgpu(B::DX12)]);
            // A card with neither is used through Direct3D 11, before any software drawing.
            assert_eq!(attempts("auto", || false)[..2], [Attempt::Wgpu(B::VULKAN), Attempt::Dx11 { software: false }]);
            assert_eq!(attempts("dx11", || true)[0], Attempt::Dx11 { software: false });
        }
        // No duplicates.
        let l = attempts("vulkan", || true);
        assert!(l.iter().enumerate().all(|(i, a)| !l[..i].contains(a)));
    }
}
