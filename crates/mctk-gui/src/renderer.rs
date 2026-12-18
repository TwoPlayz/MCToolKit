//! Which graphics API the window is drawn with, and what is tried when one does not start.
//!
//! The choice comes from (first found wins) `--renderer <name>` on the command line, the
//! `MCTK_RENDERER` environment variable, then the Graphics setting. The names are `auto`,
//! `dx12`, `vulkan`, `metal` and `gl` (OpenGL, drawn without wgpu). Whatever is chosen, the
//! others follow as fallbacks when it cannot start, ending with OpenGL.

use eframe::egui_wgpu::wgpu;

/// The values the setting and the switches take, in the order the Settings page lists them.
pub const NAMES: [&str; 4] = ["auto", "vulkan", "dx12", "gl"];

/// One thing to try: wgpu over these APIs, or the OpenGL drawing (no wgpu).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attempt {
    Wgpu(wgpu::Backends),
    OpenGl,
}

/// The name as typed, or None when it is not one of the known names (case and `gles`/`opengl`
/// spellings are forgiven).
pub fn parse(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "" | "auto" | "default" => Some("auto"),
        "vulkan" | "vk" => Some("vulkan"),
        "dx12" | "d3d12" | "directx" | "directx12" => Some("dx12"),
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
            eprintln!("Unknown renderer '{g}' (use auto, vulkan, dx12, metal or gl); choosing automatically");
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
        // Windows' software WARP); the software renderer comes last.
        if real_dx12() {
            vec![Attempt::Wgpu(B::VULKAN), Attempt::Wgpu(B::DX12), Attempt::Wgpu(B::VULKAN | B::DX12)]
        } else {
            vec![Attempt::Wgpu(B::VULKAN), Attempt::Wgpu(B::VULKAN | B::DX12)]
        }
    } else if cfg!(target_os = "macos") {
        vec![Attempt::Wgpu(B::METAL)]
    } else {
        vec![Attempt::Wgpu(B::VULKAN)]
    };
    match choice {
        "gl" => {}
        "vulkan" => push(Attempt::Wgpu(B::VULKAN)),
        "dx12" => push(Attempt::Wgpu(B::DX12)),
        "metal" => push(Attempt::Wgpu(B::METAL)),
        _ => {}
    }
    if choice != "gl" {
        natively.into_iter().for_each(&mut push);
    }
    push(Attempt::OpenGl);
    list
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
    fn switch_is_found() {
        let a = |s: &[&str]| from_args(s.iter().map(|s| s.to_string()));
        assert_eq!(a(&["--renderer", "gl"]), Some("gl".into()));
        assert_eq!(a(&["x", "--renderer=vulkan"]), Some("vulkan".into()));
        assert_eq!(a(&["x"]), None);
    }

    #[test]
    fn every_choice_ends_in_opengl_and_forced_comes_first() {
        for c in ["auto", "vulkan", "dx12", "gl"] {
            assert_eq!(attempts(c, || true).last(), Some(&Attempt::OpenGl), "{c}");
        }
        assert_eq!(attempts("gl", || true), vec![Attempt::OpenGl]);
        assert_eq!(attempts("vulkan", || true)[0], Attempt::Wgpu(B::VULKAN));
        assert_eq!(attempts("dx12", || false)[0], Attempt::Wgpu(B::DX12));
        // Automatic on Windows tries Vulkan before Direct3D 12.
        if cfg!(windows) {
            assert_eq!(attempts("auto", || true)[..2], [Attempt::Wgpu(B::VULKAN), Attempt::Wgpu(B::DX12)]);
        }
        // No duplicates.
        let l = attempts("vulkan", || true);
        assert!(l.iter().enumerate().all(|(i, a)| !l[..i].contains(a)));
    }
}
