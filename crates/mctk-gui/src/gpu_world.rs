//! The world viewer's 3D drawn on the GPU with wgpu: the chunks around the camera are read as
//! real blocks (caves, overhangs and the insides of buildings included), made into meshes of
//! the block faces that touch air on worker threads, kept on the GPU, and drawn with a depth
//! buffer each frame. Nothing is built or sent again while the camera only moves, and nothing
//! needs sorting.
//!
//! On Windows PCs without Vulkan and Direct3D 12 the same meshes are drawn with Direct3D 11
//! (see `dx11_world`). The map view falls back to its own drawing (see `street_view`) when the
//! app draws with neither (its plain OpenGL drawing).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Pos2, Rect};
use eframe::egui_wgpu::{self, wgpu};
use wgpu::util::DeviceExt;

use crate::street_view::{Atlas, Camera, Face, Form, Hit, Slot, form_of, liquid_height};
use crate::world::{self, Edition};

/// The same drawing with Direct3D 11.
#[cfg(windows)]
#[path = "dx11_world.rs"]
pub mod dx11;

/// How many chunks around the camera are drawn as blocks (the user can choose more).
pub const RADIUS: i32 = 32;

// ---------------------------------------------------------------------------------------------
// Setting up wgpu
// ---------------------------------------------------------------------------------------------

/// Whether Direct3D 12 shows a real graphics card (not only Windows' software WARP). On Windows a real card seen
/// through Direct3D 12 is all that is asked of: looking through Vulkan as well loads that driver too (about 50 MB of
/// memory for the one card).
pub fn real_dx12() -> bool {
    if !cfg!(windows) {
        return false;
    }
    let probe = wgpu::Instance::new(&wgpu::InstanceDescriptor { backends: wgpu::Backends::DX12, flags: wgpu::InstanceFlags::empty(), ..Default::default() });
    probe.enumerate_adapters(wgpu::Backends::DX12).iter().any(|a| a.get_info().device_type != wgpu::DeviceType::Cpu)
}

/// Whether wgpu was last set up to show frames as they come (see `wgpu_options`).
#[cfg(windows)]
static RUNS_FREE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// How the window's frames are shown, for `pace`: whether they are as they come, so that the app has to keep in step with the
/// screen itself; and whether one can be drawn ahead of the window's size. (Not with Direct3D 12, where Windows stretches the
/// picture to the window, nor with plain OpenGL, where each waits for the screen.)
#[cfg(windows)]
pub fn frames(cc: &eframe::CreationContext) -> (bool, bool) {
    let Some(state) = &cc.wgpu_render_state else { return (false, false) };
    let waits = RUNS_FREE.load(std::sync::atomic::Ordering::Relaxed);
    // (Developer builds: with MCTK_DEV_UNPACED frames come as fast as they can, to see what one costs.)
    #[cfg(debug_assertions)]
    let waits = waits && std::env::var_os("MCTK_DEV_UNPACED").is_none();
    (waits, state.adapter.get_info().backend != wgpu::Backend::Dx12)
}

/// eframe's wgpu settings: any adapter will do, a real GPU before the software one (Windows'
/// WARP), which the default choice would pass over.
pub fn wgpu_options(backends: wgpu::Backends) -> egui_wgpu::WgpuConfiguration {
    let mut options = egui_wgpu::WgpuConfiguration::default();
    if let egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_setup {
        setup.instance_descriptor.backends = backends;
        // A developer build would switch the graphics driver's debug layer on (every call checked, a good
        // part slower than a release build, which is not what is being tested). MCTK_GPU_DEBUG=1 brings it back.
        #[cfg(debug_assertions)]
        if std::env::var_os("MCTK_GPU_DEBUG").is_none() {
            setup.instance_descriptor.flags = wgpu::InstanceFlags::empty();
        }
        // One command for a run of chunks, where the card does it (else one for each, see `Paint::paint`).
        let base = setup.device_descriptor.clone();
        setup.device_descriptor = Arc::new(move |adapter: &wgpu::Adapter| {
            let mut d = base(adapter);
            d.required_features |= adapter.features() & wgpu::Features::MULTI_DRAW_INDIRECT;
            d
        });
        setup.native_adapter_selector = Some(Arc::new(|adapters: &[wgpu::Adapter], surface: Option<&wgpu::Surface<'_>>| {
            let rank = |a: &wgpu::Adapter| match a.get_info().device_type {
                wgpu::DeviceType::DiscreteGpu => 0,
                wgpu::DeviceType::IntegratedGpu => 1,
                wgpu::DeviceType::VirtualGpu => 2,
                wgpu::DeviceType::Other => 3,
                wgpu::DeviceType::Cpu => 4,
            };
            // The same card through Direct3D 12 before Vulkan on Windows (minimizing the window
            // is handled better there).
            let backend = |a: &wgpu::Adapter| u8::from(!(cfg!(windows) && a.get_info().backend == wgpu::Backend::Dx12));
            adapters
                .iter()
                .filter(|a| surface.is_none_or(|s| a.is_surface_supported(s)))
                // (An OpenGL driver too old for the meshes: the plain OpenGL drawing is used instead.)
                .filter(|a| a.get_downlevel_capabilities().flags.contains(wgpu::DownlevelFlags::BASE_VERTEX))
                .min_by_key(|a| (rank(a), backend(a)))
                .cloned()
                .ok_or_else(|| t!("gpu_world.none_of_the_graphics_adapters_can_draw_to", adapters = adapters.len()))
        }));
        // (On Windows Vulkan is started here, with the same choices: see `vulkan`. Where that does not work, by wgpu.)
        #[cfg(windows)]
        if backends == wgpu::Backends::VULKAN {
            match crate::vulkan::start(setup) {
                Ok((made, show)) => (options.wgpu_setup, options.present_mode) = (made.into(), show),
                Err(e) => eprintln!("Vulkan is started by wgpu: {e}"),
            }
        }
    }
    // (With vsync a few frames wait in line for the screen, and a window that is resized is ahead of them. With OpenGL the
    // newest is shown instead, and the app keeps in step itself: see `pace`. With Vulkan it goes by the card: see `vulkan`.)
    #[cfg(windows)]
    {
        if backends == wgpu::Backends::GL {
            options.present_mode = wgpu::PresentMode::AutoNoVsync;
        }
        RUNS_FREE.store(options.present_mode != wgpu::PresentMode::AutoVsync, std::sync::atomic::Ordering::Relaxed);
    }
    options
}

/// Whether the graphics card was taken from under the window: its driver was reset or replaced, or it is gone.
static LOST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the graphics card was lost: nothing is drawn any more, and wgpu panics where it finds that out.
pub fn lost() -> bool {
    LOST.load(std::sync::atomic::Ordering::Relaxed)
}

/// Developer builds: MCTK_DEV_LOST=5 is as if the graphics card were lost that many seconds after the start (once: not in the app it
/// starts again).
#[cfg(debug_assertions)]
pub fn dev_lose(ctx: &egui::Context, frame: &eframe::Frame) {
    static WHEN: std::sync::LazyLock<Option<std::time::Instant>> = std::sync::LazyLock::new(|| {
        let after = std::env::var("MCTK_DEV_LOST").ok()?.parse().ok()?;
        (!std::env::args().any(|a| a.starts_with("--renderer-from"))).then(|| std::time::Instant::now() + std::time::Duration::from_secs_f32(after))
    });
    let Some(when) = *WHEN else { return };
    ctx.request_repaint_after(when.saturating_duration_since(std::time::Instant::now()));
    if when <= std::time::Instant::now() && !LOST.swap(true, std::sync::atomic::Ordering::Relaxed)
        && let Some(rs) = frame.wgpu_render_state()
    {
        rs.device.destroy();
    }
}

/// Marks in egui's memory that the GPU world can be drawn, so the map view uses it.
#[derive(Clone)]
pub struct GpuReady;

/// Sets the GPU world up when the app draws with wgpu: its pipelines and block texture, kept
/// with egui's renderer for the paint callbacks.
pub fn install(cc: &eframe::CreationContext) {
    let Some(rs) = cc.wgpu_render_state.as_ref() else { return };
    let info = rs.adapter.get_info();
    eprintln!("drawing with wgpu: {} ({:?}, {:?})", info.name, info.backend, info.device_type);
    // A GPU error (one frame drawn wrong: a window shrunk to nothing, a size the driver does
    // not take) is written down, not the end of the app (wgpu's own handler panics).
    rs.device.on_uncaptured_error(Box::new(|e| {
        eprintln!("GPU error (frame skipped): {e}");
        crate::crash_note(&t!("gpu_world.gpu_error_frame_skipped", e = e));
    }));
    // (Said once, when that is found out: see `App::update`.)
    rs.device.set_device_lost_callback(|why, _| {
        if why == wgpu::DeviceLostReason::Unknown {
            LOST.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
    let indirect = rs.adapter.get_downlevel_capabilities().flags.contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION);
    // (Developer builds: MCTK_DEV_DIRECT draws as on an OpenGL driver that has no indirect drawing.)
    let indirect = indirect && !(cfg!(debug_assertions) && std::env::var_os("MCTK_DEV_DIRECT").is_some());
    let res = Res::new(&rs.device, rs.target_format, indirect);
    rs.renderer.write().callback_resources.insert(res);
    set_ready(&cc.egui_ctx);
}

/// Before each frame: a closed world's meshes go from the graphics card (see [`Gpu::let_go_closed`]; what draws with
/// Direct3D 11 does so itself), and so does what wgpu still has of the pictures no longer shown.
pub fn tidy(frame: &eframe::Frame) {
    let Some(rs) = frame.wgpu_render_state() else { return };
    let mut clear = false;
    if let Some(res) = rs.renderer.write().callback_resources.get_mut::<Res>() {
        ByWgpu { res, device: &rs.device, queue: &rs.queue }.let_go_closed();
        clear = res.clear_up.due(std::time::Instant::now());
    }
    // (It keeps a note of every one until it is asked to look, which nothing else does: the map goes through thousands.)
    if clear {
        rs.device.poll(wgpu::Maintain::Poll);
    }
}

/// When wgpu is asked to clear up: once a second, but only while the frames follow one another. (After a pause the graphics
/// driver may have been reset meanwhile. That is for the drawing to find out, which can deal with it: this can not.)
struct ClearUp {
    frame: std::time::Instant,
    last: std::time::Instant,
}

impl ClearUp {
    fn due(&mut self, now: std::time::Instant) -> bool {
        let follows = now.duration_since(std::mem::replace(&mut self.frame, now)).as_millis() < 100;
        let due = follows && now.duration_since(self.last).as_secs() >= 1;
        if due {
            self.last = now;
        }
        due
    }
}

/// Says that what draws the window draws the GPU world too.
fn set_ready(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("gpu-world"), GpuReady));
}

/// Whether the GPU world can be used.
pub fn ready(ctx: &egui::Context) -> Option<GpuReady> {
    ctx.data(|d| d.get_temp::<GpuReady>(egui::Id::new("gpu-world")))
}

// ---------------------------------------------------------------------------------------------
// The time of day
// ---------------------------------------------------------------------------------------------

/// The time of day the world was saved at (game ticks, 0 sunrise, 6000 noon, 18000 midnight),
/// from its level.dat; `None` when it does not say.
pub fn world_time(path: &std::path::Path, edition: Edition) -> Option<i64> {
    let day = |t: &mctk_nbt::Tag| t.as_i64();
    match edition {
        Edition::Java => {
            let (_, root) = mctk_nbt::read_file(path.join("level.dat"), mctk_nbt::Flavor::Java).ok()?;
            day(root.tag.get("Data")?.get("DayTime")?)
        }
        Edition::Bedrock => {
            let bytes = std::fs::read(path.join("level.dat")).ok()?;
            let level = mctk_bedrock::LevelDat::parse(&bytes).ok()?;
            day(level.root.tag.get("Time")?)
        }
        Edition::Console => crate::console_open::open(path).ok()?.time,
    }
}

/// [`world_time`] of a console save already open.
pub fn console_time(save: &mctk_console::ConsoleSave) -> Option<i64> {
    let entry = save.archive.get("level.dat")?;
    let root = mctk_nbt::from_bytes(&entry.data, mctk_nbt::Flavor::Java).ok()?;
    root.tag.get("Data")?.get("DayTime")?.as_i64()
}

/// How bright the sky's light is at a time of day (1 by day, about a quarter at night, as the
/// game dims it), easing through dusk and dawn.
pub fn daylight(time: i64) -> f32 {
    let t = time.rem_euclid(24000) as f32;
    let night = 4.0 / 15.0;
    let ease = |a: f32, b: f32, x: f32| a + (b - a) * (x * x * (3.0 - 2.0 * x));
    match t {
        t if t < 12000.0 => 1.0,
        t if t < 13800.0 => ease(1.0, night, (t - 12000.0) / 1800.0),
        t if t < 22200.0 => night,
        t => ease(night, 1.0, (t - 22200.0) / 1800.0),
    }
}

// ---------------------------------------------------------------------------------------------
// Reading chunks
// ---------------------------------------------------------------------------------------------

/// A chunk's blocks as the map's block numbers (see `world::block_name`; 0 is air), section by
/// section from `min_section` up, each 16 x 16 x 16 in y, z, x order.
pub struct Blocks {
    min_section: i32,
    sections: Vec<Option<Section>>,
    /// The saved data of its block entities (banner patterns, pot sherds...), by the block's
    /// place in the chunk (x, y, z).
    extras: HashMap<(u8, i32, u8), Arc<mctk_nbt::Tag>>,
    /// The entities saved in it (item frames, armor stands, items, paintings, mobs...).
    entities: Vec<Arc<mctk_nbt::Tag>>,
    /// Where its barrier blocks are (world places): never drawn as blocks, shown by their
    /// icon as the game does (see `World::barriers_near`).
    barriers: Vec<[i32; 3]>,
    /// What the viewer asks of its entities every frame, worked out once (see [Blocks::seen]).
    seen: std::sync::OnceLock<Seen>,
    /// How high its columns stand, once a camera asked (see [Blocks::tops]).
    tops: std::sync::OnceLock<Box<Tops>>,
}

/// The entities in a list of them (an `Entities` tag), those within the Slicer's heights.
/// Whether a ray from `eye` along `dir` (ahead of the eye) passes through the box `lo`..`hi`.
fn ray_hits_box(eye: [f32; 3], dir: [f32; 3], lo: [f32; 3], hi: [f32; 3]) -> bool {
    let (mut near, mut far) = (0.0f32, f32::INFINITY);
    for k in 0..3 {
        if dir[k].abs() < 1e-9 {
            if eye[k] < lo[k] || eye[k] > hi[k] {
                return false;
            }
            continue;
        }
        let (a, b) = ((lo[k] - eye[k]) / dir[k], (hi[k] - eye[k]) / dir[k]);
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    near <= far
}

fn entity_list(list: Option<&mctk_nbt::Tag>, keep: &dyn Fn(i32) -> bool) -> Vec<Arc<mctk_nbt::Tag>> {
    let Some(list) = list.and_then(mctk_nbt::Tag::as_list) else { return Vec::new() };
    list.iter()
        .filter(|e| {
            let y = e.get("Pos").and_then(mctk_nbt::Tag::as_list).and_then(|p| p.get(1)).and_then(mctk_nbt::Tag::as_f64);
            y.is_none_or(|y| keep(y.floor() as i32))
        })
        .map(|e| Arc::new(e.clone()))
        .collect()
}

/// A Java chunk's block entities' data, by place in the chunk.
fn block_entities(root: &mctk_nbt::Tag) -> HashMap<(u8, i32, u8), Arc<mctk_nbt::Tag>> {
    by_place(root.get("block_entities").or_else(|| root.get("Level")?.get("TileEntities")))
}

/// The block entities in a list of them, by place in their chunk.
fn by_place(list: Option<&mctk_nbt::Tag>) -> HashMap<(u8, i32, u8), Arc<mctk_nbt::Tag>> {
    let mut out = HashMap::new();
    for e in list.and_then(mctk_nbt::Tag::as_list).into_iter().flat_map(|l| l.iter()) {
        let n = |k: &str| e.get(k).and_then(mctk_nbt::Tag::as_i64);
        if let (Some(x), Some(y), Some(z)) = (n("x"), n("y"), n("z")) {
            out.insert((x.rem_euclid(16) as u8, y as i32, z.rem_euclid(16) as u8), Arc::new(e.clone()));
        }
    }
    out
}

/// One 16 x 16 x 16 section's block numbers, kept small: nearly every section has fewer than 256 kinds of block, so each
/// block is a byte into the section's own list of them (a section of one kind is just that), half the memory of a
/// number each (the viewer holds thousands of chunks).
#[derive(Clone, PartialEq)]
enum Section {
    One(u16),
    Small { kinds: Box<[u16]>, at: Box<[u8]> },
    Wide(Box<[u16]>),
}

impl Section {
    /// The blocks (4096, in y, z, x order) as a section.
    fn pack(ids: &[u16]) -> Section {
        let first = ids[0];
        if ids.iter().all(|&i| i == first) {
            return Section::One(first);
        }
        let mut kinds: Vec<u16> = Vec::new();
        let mut at = vec![0u8; ids.len()];
        let (mut last, mut last_at) = (u16::MAX, 0u8);
        for (slot, &id) in at.iter_mut().zip(ids) {
            if id != last || kinds.is_empty() {
                let k = match kinds.iter().position(|&x| x == id) {
                    Some(k) => k,
                    None if kinds.len() < 256 => {
                        kinds.push(id);
                        kinds.len() - 1
                    }
                    None => return Section::Wide(ids.into()),
                };
                (last, last_at) = (id, k as u8);
            }
            *slot = last_at;
        }
        Section::Small { kinds: kinds.into(), at: at.into() }
    }

    fn get(&self, i: usize) -> u16 {
        match self {
            Section::One(v) => *v,
            Section::Small { kinds, at } => kinds[at[i] as usize],
            Section::Wide(w) => w[i],
        }
    }

    /// The kinds of block in it (each once, unless it is a plain list).
    fn kinds(&self) -> &[u16] {
        match self {
            Section::One(v) => std::slice::from_ref(v),
            Section::Small { kinds, .. } => kinds,
            Section::Wide(w) => w,
        }
    }

    /// All 4096 blocks as a list (made in `buf` when the section is packed).
    fn unpack<'a>(&'a self, buf: &'a mut [u16; 4096]) -> &'a [u16] {
        match self {
            Section::One(v) => {
                buf.fill(*v);
                buf
            }
            Section::Small { kinds, at } => {
                for (slot, &k) in buf.iter_mut().zip(at.iter()) {
                    *slot = kinds[k as usize];
                }
                buf
            }
            Section::Wide(w) => w,
        }
    }

    /// Sets one block (making the section a plain list: only the paste preview does this).
    fn set(&mut self, i: usize, id: u16) {
        if !matches!(self, Section::Wide(_)) {
            let mut buf = [0u16; 4096];
            *self = Section::Wide(self.unpack(&mut buf).into());
        }
        if let Section::Wide(w) = self {
            w[i] = id;
        }
    }
}

/// In place of a chunk that is not saved: one with nothing in it, open to the sky. (As beside one just not read, the wall where
/// the land ends was black, and lit further out. It begins far down, so the light is not worked out further up for it.)
fn no_blocks() -> Arc<Blocks> {
    static NONE: std::sync::LazyLock<Arc<Blocks>> = std::sync::LazyLock::new(|| Arc::new(Blocks { min_section: -(1 << 16), sections: Vec::new(), extras: HashMap::new(), entities: Vec::new(), barriers: Vec::new(), seen: Default::default(), tops: Default::default() }));
    NONE.clone()
}

impl Blocks {
    fn get(&self, x: usize, y: i32, z: usize) -> u16 {
        let s = y.div_euclid(16) - self.min_section;
        if s < 0 || s as usize >= self.sections.len() {
            return 0;
        }
        match &self.sections[s as usize] {
            Some(b) => b.get((y.rem_euclid(16) as usize) * 256 + z * 16 + x),
            None => 0,
        }
    }

    /// The section at a height (counted in sections, not from the chunk's lowest), if anything is in it.
    fn section(&self, sy: i32) -> Option<&Section> {
        let s = usize::try_from(sy - self.min_section).ok()?;
        self.sections.get(s)?.as_ref().filter(|s| **s != Section::One(0))
    }

    /// The height (in sections) just above its highest section with anything in it.
    fn end_section(&self) -> i32 {
        let used = self.sections.iter().rposition(|s| s.as_ref().is_some_and(|s| *s != Section::One(0)));
        self.min_section + used.map_or(0, |s| s as i32 + 1)
    }

    /// Which of the chunks beside this one (west, east, north, south) may look different now that its blocks are not
    /// `old`'s any more: those whose light (it reaches `LIGHT_PAD` blocks in) or faces a changed block can touch.
    fn sides_changed(&self, old: &Blocks) -> [bool; 4] {
        if self.min_section != old.min_section || self.sections.len() != old.sections.len() {
            return [true; 4];
        }
        let mut sides = [false; 4];
        let (mut a, mut b) = ([0u16; 4096], [0u16; 4096]);
        for (new, old) in self.sections.iter().zip(&old.sections) {
            if new == old {
                continue;
            }
            let air = Section::One(0);
            let new = new.as_ref().unwrap_or(&air).unpack(&mut a);
            let old = old.as_ref().unwrap_or(&air).unpack(&mut b);
            for (i, _) in new.iter().zip(old).enumerate().filter(|(_, (n, o))| n != o) {
                let (x, z) = ((i % 16) as i32, ((i / 16) % 16) as i32);
                sides[0] |= x < LIGHT_PAD;
                sides[1] |= x >= 16 - LIGHT_PAD;
                sides[2] |= z < LIGHT_PAD;
                sides[3] |= z >= 16 - LIGHT_PAD;
            }
        }
        sides
    }
}

/// How many region files are kept. (Chunks are read ring by ring around the view, and the furthest ring there can be goes
/// through about thirty.)
const REGIONS_KEPT: usize = 48;
/// How long a region file nothing is read from is kept once all there is to read is here.
const REGION_UNUSED: std::time::Duration = std::time::Duration::from_secs(5);

/// A region file, once it is read (`None`: there is none).
type RegionFile = Arc<std::sync::OnceLock<Option<Arc<mctk_anvil::Region>>>>;

/// Region files by place, and when each was last used. A worker reads one while the others go on with those they have: only
/// those that want the same file wait for it. Only the ones used last are kept. (Each is held whole: with all of them kept,
/// a flight over a large world took more and more memory.)
#[derive(Default)]
struct Regions(Mutex<HashMap<(i32, i32), (std::time::Instant, RegionFile)>>);

impl Regions {
    fn get(&self, dir: &std::path::Path, x: i32, z: i32) -> Option<Arc<mctk_anvil::Region>> {
        let (file, gone) = {
            let mut files = self.0.lock().ok()?;
            let now = std::time::Instant::now();
            let there = files.entry((x, z)).or_insert_with(|| (now, RegionFile::default()));
            there.0 = now;
            let file = there.1.clone();
            let oldest = if files.len() > REGIONS_KEPT { files.iter().filter(|(k, _)| **k != (x, z)).min_by_key(|(_, f)| f.0).map(|(k, _)| *k) } else { None };
            (file, oldest.and_then(|k| files.remove(&k)))
        };
        // (With the table free for the others again: giving back the memory of a whole file takes a while.)
        drop(gone);
        file.get_or_init(|| mctk_anvil::Region::open(dir.join(mctk_anvil::RegionPos { x, z }.file_name())).ok().map(Arc::new)).clone()
    }

    /// Lets go of one file that was not used for so long. (One a frame: giving back the memory of many takes longer than
    /// that.)
    fn let_go_unused(&self, after: std::time::Duration) {
        let gone = self.0.lock().ok().and_then(|mut files| {
            let unused = files.iter().find(|(_, f)| f.0.elapsed() >= after).map(|(k, _)| *k)?;
            files.remove(&unused)
        });
        drop(gone);
    }
}

/// Where chunks are read from, opened once.
enum Source {
    Java {
        dir: PathBuf,
        regions: Regions,
        /// The entities' own region files (1.17 and later keep them apart from the blocks).
        ent_dir: PathBuf,
        ent_regions: Regions,
        /// The players that were in this dimension, as entities.
        players: Vec<Arc<mctk_nbt::Tag>>,
    },
    Bedrock { world: Arc<mctk_bedrock::BedrockWorld>, dim: mctk_bedrock::Dimension, players: Vec<Arc<mctk_nbt::Tag>> },
    /// `dim` is the console dimension number (0, -1 the Nether, 1 the End).
    Console { save: Arc<crate::console_open::Opened>, dim: i32, players: Vec<Arc<mctk_nbt::Tag>> },
}

/// A player saved with the world as an entity standing where they were, if they were in
/// `dimension` (`Dimension` as a name, or a number: the game's own).
/// It carries all the player's own data (inventory, health...) and `MctkPlayer`, which names the
/// file or record it came from, so what is changed in it can be written back there.
fn player_entity(root: &mctk_nbt::Tag, from: &str, dimension: &str, bedrock: bool) -> Option<Arc<mctk_nbt::Tag>> {
    use mctk_nbt::{Compound, List, Tag, TagType};
    let want = dimension.trim_start_matches("minecraft:");
    let here = match root.get(if bedrock { "DimensionId" } else { "Dimension" }) {
        Some(Tag::String(s)) => s.trim_start_matches("minecraft:") == want,
        Some(t) => {
            let n = t.as_i64()?;
            let name = match (bedrock, n) {
                (true, 1) | (false, -1) => "the_nether",
                (true, 2) | (false, 1) => "the_end",
                _ => "overworld",
            };
            name == want
        }
        None => want == "overworld",
    };
    if !here {
        return None;
    }
    let pos = crate::map_view::feet(root.as_compound()?)?;
    let rot: Vec<f32> = root.get("Rotation").and_then(Tag::as_list).map(|l| l.iter().filter_map(|v| v.as_f64().map(|f| f as f32)).collect()).unwrap_or_default();
    let mut c: Compound = root.as_compound().cloned().unwrap_or_else(Compound::new);
    c.insert("id".into(), Tag::String("minecraft:player".into()));
    c.insert("Pos".into(), Tag::List(List::from_tags(TagType::Double, pos.map(Tag::Double).to_vec()).ok()?));
    c.insert("Rotation".into(), Tag::List(List::from_tags(TagType::Float, vec![Tag::Float(rot.first().copied().unwrap_or(0.0)), Tag::Float(rot.get(1).copied().unwrap_or(0.0))]).ok()?));
    c.insert("MctkPlayer".into(), Tag::String(from.into()));
    // The card names the player (for display only: the player's file is not changed by this).
    if let Some(name) = player_name(root, from) {
        c.insert("CustomName".into(), Tag::String(name));
    }
    Some(Arc::new(Tag::Compound(c)))
}

/// A player's name: what the lookup cache knows for their UUID (from the file's name or the
/// `UUID` inside), or, on a console, the name the save keeps as `UUID`.
fn player_name(root: &mctk_nbt::Tag, from: &str) -> Option<String> {
    use mctk_nbt::Tag;
    if let Some(Tag::String(s)) = root.get("UUID") {
        if !s.is_empty() && crate::heads::normalise(s).is_none() {
            return Some(s.clone());
        }
    }
    let stem = std::path::Path::new(from).file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let inner = match root.get("UUID") {
        Some(Tag::IntArray(v)) if v.len() == 4 => Some(v.iter().map(|n| format!("{:08x}", *n as u32)).collect::<String>()),
        Some(Tag::String(s)) => Some(s.clone()),
        _ => None,
    };
    [Some(stem.to_string()), inner]
        .into_iter()
        .flatten()
        .find_map(|id| crate::heads::cached_name(&id))
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
}

/// The players among `roots` (each with where it came from) that were in `dimension`, one for
/// each place (a one-player world has its player twice: in `level.dat` and in `playerdata`).
fn players_in(roots: Vec<(String, mctk_nbt::Tag)>, dimension: &str, bedrock: bool) -> Vec<Arc<mctk_nbt::Tag>> {
    let mut out: Vec<Arc<mctk_nbt::Tag>> = Vec::new();
    for (from, r) in &roots {
        if let Some(p) = player_entity(r, from, dimension, bedrock) {
            if !out.iter().any(|o| entity_pos(o) == entity_pos(&p)) {
                out.push(p);
            }
        }
    }
    out
}

fn open_source(path: &std::path::Path, edition: Edition, dimension: &str) -> Result<Source, String> {
    match edition {
        Edition::Java => {
            let w = mctk_java::JavaWorld::open(path).map_err(|e| e.to_string())?;
            let dim = w.dimension(dimension).ok_or(t!("common.no_such_dimension"))?;
            // The players: each file in the world's player folders, and the one in `level.dat`.
            let mut roots: Vec<(String, mctk_nbt::Tag)> = Vec::new();
            for (_, src) in crate::workspace::java_players(path) {
                if let crate::workspace::DocSource::File(p) = src {
                    if let Ok((_, root)) = std::fs::read(&p).map_err(|e| e.to_string()).and_then(|b| crate::nbt_view::load(&b)) {
                        roots.push((p.display().to_string(), root.tag));
                    }
                }
            }
            let level = path.join("level.dat");
            if let Ok((_, root)) = std::fs::read(&level).map_err(|e| e.to_string()).and_then(|b| crate::nbt_view::load(&b)) {
                if let Some(p) = root.tag.get("Data").and_then(|d| d.get("Player")) {
                    roots.push((level.display().to_string(), p.clone()));
                }
            }
            let players = players_in(roots, dimension, false);
            Ok(Source::Java { dir: dim.region_dir(), regions: Regions::default(), ent_dir: dim.entities_dir(), ent_regions: Regions::default(), players })
        }
        Edition::Bedrock => {
            let world = world::open_bedrock(path)?;
            let dim = match dimension {
                "minecraft:the_nether" => mctk_bedrock::Dimension::Nether,
                "minecraft:the_end" => mctk_bedrock::Dimension::End,
                _ => mctk_bedrock::Dimension::Overworld,
            };
            let roots: Vec<(String, mctk_nbt::Tag)> = world
                .db
                .entries
                .iter()
                .filter(|(k, _)| crate::workspace::is_bedrock_player_key(k))
                .map(|(k, v)| (String::from_utf8_lossy(k).to_string(), crate::db_browser::read_record(v).0.tag))
                .collect();
            let players = players_in(roots, dimension, true);
            Ok(Source::Bedrock { world, dim, players })
        }
        Edition::Console => {
            let dim = match dimension {
                "minecraft:the_nether" => -1,
                "minecraft:the_end" => 1,
                _ => 0,
            };
            let save = crate::console_open::open(path)?;
            let roots = save.players.iter().map(|(name, p)| (name.clone(), p.tag.clone())).collect();
            let players = players_in(roots, dimension, false);
            Ok(Source::Console { save, dim, players })
        }
    }
}

thread_local! {
    /// Block names already turned into numbers on this thread.
    static IDS: std::cell::RefCell<HashMap<String, u16>> = Default::default();
}

/// The map's number for a block name in a full state (`props`, see `world::intern_state`).
fn id_of_state(name: &str, props: &str) -> u16 {
    let n = name.trim_start_matches("minecraft:");
    // (Barriers are kept: never drawn as blocks, but shown by their icon and pickable.)
    if matches!(n, "air" | "cave_air" | "void_air" | "structure_void" | "light") {
        // (A light block standing in water is water to look at: as air it was a dry hole in it.)
        return if n == "light" && props.split(',').any(|p| p == "waterlogged=true") { id_of_state("water", "") } else { 0 };
    }
    IDS.with(|c| {
        let key = if props.is_empty() { n.to_string() } else { format!("{n}[{props}]") };
        if let Some(i) = c.borrow().get(&key) {
            return *i;
        }
        let id = world::intern_state(n, props);
        c.borrow_mut().insert(key, id);
        id
    })
}

thread_local! {
    /// Block states already named on this thread (by name and properties as saved): their number with no biome, and
    /// whether a biome colors them (see [`named`]).
    static NAMED: std::cell::RefCell<HashMap<String, (u16, bool)>> = Default::default();
    /// Blocks a biome colors, by their number with no biome and then the biome (see [`in_biome`]).
    static IN_BIOME: std::cell::RefCell<HashMap<u16, HashMap<String, u16>>> = Default::default();
}

/// The map's number for a Java block state with no biome (0 for air), and whether a biome colors it. Worked out once a
/// state: a chunk's sections list the same few hundred again and again, and naming them each time was most of what
/// reading a chunk took.
fn named(b: &mctk_java::BlockState) -> (u16, bool) {
    if b.is_air() {
        return (0, false);
    }
    let mut key = String::with_capacity(96);
    let _ = state_key(&mut key, &b.name, b.properties.iter().map(|(k, v)| (k, Some(v.as_str()))));
    NAMED.with(|c| {
        if let Some(&n) = c.borrow().get(&key) {
            return n;
        }
        let n = (id_of_state(&world::java_map_name(b, None), &state_props(b)), world::java_map_name(b, Some("x")).contains('@'));
        c.borrow_mut().insert(key, n);
        n
    })
}

/// Writes a block state in `key` as the one text [`NAMED`] has it by; `None` when a property's value is no text.
fn state_key<'a>(key: &mut String, name: &str, props: impl Iterator<Item = (&'a String, Option<&'a str>)>) -> Option<()> {
    key.clear();
    key.push_str(name);
    for (k, v) in props {
        for part in ["|", k, "=", v?] {
            key.push_str(part);
        }
    }
    Some(())
}

/// As [`named`], for a block as a section's list has it saved (`None` when it is none), with no block state made of it: that
/// took longer than all else. `key` is a text to work with.
fn named_as_saved(saved: &mctk_nbt::Tag, key: &mut String) -> Option<(u16, bool)> {
    use mctk_nbt::Tag;
    // (Every way the game has written them: see `mctk_java::BlockState::from_palette_entry`.)
    let own = saved.get("").unwrap_or(saved);
    let (name, props) = match own {
        Tag::String(name) => (name.as_str(), None),
        _ => (own.get("id").or_else(|| own.get("Name"))?.as_str()?, own.get("properties").or_else(|| own.get("Properties")).and_then(Tag::as_compound)),
    };
    state_key(key, name, props.into_iter().flatten().map(|(k, v)| (k, v.as_str())))?;
    if matches!(name, "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air") {
        return Some((0, false));
    }
    let known = NAMED.with(|c| c.borrow().get(key.as_str()).copied());
    known.or_else(|| Some(named(&mctk_java::BlockState::from_palette_entry(saved)?)))
}

/// The number of a block a biome colors (`plain` without one, see [`named`]) in that biome; `state` makes its block state.
fn in_biome(plain: u16, state: impl FnOnce() -> mctk_java::BlockState, biome: &str) -> u16 {
    if let Some(id) = IN_BIOME.with(|c| c.borrow().get(&plain)?.get(biome).copied()) {
        return id;
    }
    let b = state();
    let id = id_of_state(&world::java_map_name(&b, Some(biome)), &state_props(&b));
    IN_BIOME.with(|c| c.borrow_mut().entry(plain).or_default().insert(biome.to_string(), id));
    id
}

/// The map's number for a Java block state, with its biome for grass and leaves (0 for air).
fn id_of_java(b: &mctk_java::BlockState, biome: Option<&str>) -> u16 {
    let (plain, colored) = named(b);
    match biome {
        Some(biome) if colored => in_biome(plain, || b.clone(), biome),
        _ => plain,
    }
}

/// The map's number for a numeric block id and data value (console worlds, Java before 1.13).
fn id_of_legacy(id: u16, data: u8) -> u16 {
    thread_local! {
        static LEGACY: std::cell::RefCell<HashMap<(u16, u8), u16>> = Default::default();
    }
    if let Some(n) = LEGACY.with(|c| c.borrow().get(&(id, data)).copied()) {
        return n;
    }
    let n = id_of_java(&world::legacy_java_state(id, data), None);
    LEGACY.with(|c| c.borrow_mut().insert((id, data), n));
    n
}

/// A list of kinds (blocks, or biomes) as a section has it since 1.16, with the place in it of each of its blocks (or of each
/// 4 x 4 x 4 of them): packed into numbers, as many in each as fit whole.
struct Packed<'a> {
    kinds: &'a mctk_nbt::List,
    /// The bits a place takes (0: all are the first kind).
    bits: u32,
    data: &'a [i64],
}

impl<'a> Packed<'a> {
    /// `None` when it is not as the game writes it for `size` places of at least `least` bits.
    fn new(kinds: Option<&'a mctk_nbt::Tag>, data: Option<&'a mctk_nbt::Tag>, size: usize, least: u32) -> Option<Self> {
        let kinds = kinds?.as_list().filter(|k| (1..=4096).contains(&k.len()))?;
        let data = match data {
            Some(mctk_nbt::Tag::LongArray(d)) => d.as_slice(),
            _ => &[],
        };
        let bits = mctk_java::bits_for(kinds.len(), least);
        (bits == 0 || data.len() == size.div_ceil(64 / bits as usize)).then_some(Packed { kinds, bits, data })
    }

    /// Each one's place in the list; `None` when one is not in it.
    fn places<const N: usize>(&self) -> Option<[u16; N]> {
        let mut places = [0u16; N];
        if self.bits > 0 {
            let mask = (1u64 << self.bits) - 1;
            for (places, &number) in places.chunks_mut(64 / self.bits as usize).zip(self.data) {
                let mut number = number as u64;
                for place in places {
                    *place = (number & mask) as u16;
                    number >>= self.bits;
                }
            }
        }
        let last = places.iter().fold(0, |last, &p| p.max(last));
        (usize::from(last) < self.kinds.len()).then_some(places)
    }
}

/// The blocks of a section saved as `blocks`, in its biomes, at the heights `keep` allows (`Some(None)`: all air); `None` as
/// for [`sections_as_saved`].
fn section_as_saved(sy: i32, blocks: &Packed, biomes: Option<&Packed>, keep: &dyn Fn(i32) -> bool) -> Option<Option<Section>> {
    let mut key = String::with_capacity(96);
    let kinds = blocks.kinds.iter().map(|k| named_as_saved(k, &mut key)).collect::<Option<Vec<_>>>()?;
    let places = blocks.places::<4096>()?;
    let biomes = match biomes {
        Some(b) => Some((b.kinds.iter().map(|k| k.get("").unwrap_or(k).as_str()).collect::<Option<Vec<_>>>()?, b.places::<64>()?)),
        None => None,
    };
    if kinds.iter().all(|k| k.0 == 0) {
        return Some(None);
    }
    let (names, cells) = biomes.filter(|_| kinds.iter().any(|k| k.1)).unzip();
    let names = names.unwrap_or_default();
    let state = |k: usize| mctk_java::BlockState::from_palette_entry(blocks.kinds.get(k)?);
    let colored = |k: usize, b: usize| in_biome(kinds[k].0, || state(k).unwrap_or_else(mctk_java::BlockState::air), names[b]);
    section_of(sy, &kinds, &places, cells.map(|c| (c, names.len())), colored, keep).map(Some)
}

/// A section's blocks at the heights `keep` allows: `kinds` is what each in its list is (see [`named`]), and `places` where in
/// the list each block is. `biomes`, when a biome colors any of them: the place of each 4 x 4 x 4 blocks in the list of biomes,
/// and how many there are in it; `colored` gives the number of a kind in a biome (by their places in the lists). `None` when
/// there are more kinds than a byte counts.
fn section_of(sy: i32, kinds: &[(u16, bool)], places: &[u16], biomes: Option<([u16; 64], usize)>, colored: impl Fn(usize, usize) -> u16, keep: &dyn Fn(i32) -> bool) -> Option<Section> {
    // Grass and leaves take their biome: where there are any, each kind is looked up once for each of the biomes.
    let mut looked_up = vec![None::<u8>; kinds.len() * biomes.map_or(1, |b| b.1)];
    let (mut found, mut at) = (Vec::<u16>::new(), vec![0u8; 4096]);
    let mut put = |id: u16| {
        let k = found.iter().position(|&f| f == id).unwrap_or_else(|| {
            found.push(id);
            found.len() - 1
        });
        u8::try_from(k).ok()
    };
    // Where in `looked_up` the biome of each column of a layer begins (the same for four of them).
    let mut part = [0usize; 256];
    for (y, (layer, places)) in at.chunks_exact_mut(256).zip(places.chunks_exact(256)).enumerate() {
        if let (0, Some((cells, _))) = (y % 4, &biomes) {
            part = std::array::from_fn(|j| usize::from(cells[y * 4 + j / 64 * 4 + j % 16 / 4]) * kinds.len());
        }
        if !keep(sy * 16 + y as i32) {
            layer.fill(put(0)?);
            continue;
        }
        for ((at, &k), &part) in layer.iter_mut().zip(places).zip(&part) {
            let k = usize::from(k);
            let known = &mut looked_up[part + k];
            *at = match *known {
                Some(v) => v,
                None => {
                    let (id, tinted) = kinds[k];
                    *known.insert(put(if tinted && biomes.is_some() { colored(k, part / kinds.len()) } else { id })?)
                }
            };
        }
    }
    Some(if let [one] = found[..] { Section::One(one) } else { Section::Small { kinds: found.into(), at: at.into() } })
}

/// The sections of a Java chunk of 1.16 or later (from the lowest up, and which that is) straight from its saved data, only
/// blocks at heights `keep` allows. `None` for one written in any other way, see [`sections_of`]. (A list of block states and
/// a list of every block's place in it, made for each section first, was most of what reading a chunk took.)
fn sections_as_saved(root: &mctk_nbt::Tag, keep: &dyn Fn(i32) -> bool) -> Option<(i32, Vec<Option<Section>>)> {
    use mctk_nbt::Tag;
    let current = root.get("sections").is_some();
    let body = if current { root } else { root.get("Level").filter(|_| root.get("DataVersion").and_then(Tag::as_i64).is_some_and(|v| (2527..2844).contains(&v)))? };
    // (A chunk that does not say where it is counts as damaged.)
    body.get("xPos")?.as_i64().and(body.get("zPos")?.as_i64())?;
    let mut read: Vec<(i32, Option<Section>)> = Vec::new();
    for s in body.get(if current { "sections" } else { "Sections" })?.as_list()?.iter() {
        let sy = i32::from(s.get("Y")?.as_i64()? as i8);
        let part = |k: &str| s.get(k).filter(|t| current && t.as_compound().is_some());
        let biomes = match part("biomes") {
            Some(b) => Some(Packed::new(b.get("palette"), b.get("data"), 64, 1)?),
            None => None,
        };
        let blocks = match part("block_states") {
            Some(b) => Some(Packed::new(b.get("palette"), b.get("data"), 4096, 4)?),
            None if current || (s.get("Palette").is_none() && s.get("Blocks").is_none()) => None,
            None => Some(Packed::new(s.get("Palette"), s.get("BlockStates"), 4096, 4)?),
        };
        read.push((sy, match blocks {
            Some(blocks) => section_as_saved(sy, &blocks, biomes.as_ref(), keep)?,
            None => None,
        }));
    }
    let (min, max) = (read.iter().map(|s| s.0).min()?, read.iter().map(|s| s.0).max()?);
    let mut sections = vec![None; (max - min + 1) as usize];
    for (sy, s) in read {
        sections[(sy - min) as usize] = s;
    }
    Some((min, sections))
}

/// A Java chunk's blocks (and those of a console chunk once made a Java one), with its block
/// entities and entities; only blocks at heights `keep` allows.
fn java_blocks(root: mctk_nbt::NamedTag, extras: HashMap<(u8, i32, u8), Arc<mctk_nbt::Tag>>, entities: Vec<Arc<mctk_nbt::Tag>>, keep: &dyn Fn(i32) -> bool) -> Option<Blocks> {
    let (min_section, sections) = match sections_as_saved(&root.tag, keep) {
        Some(read) => read,
        None => sections_of(&mctk_java::Chunk::from_nbt_read_only(root).ok()?, keep)?,
    };
    Some(Blocks { min_section, sections, extras, entities, barriers: Vec::new(), seen: Default::default(), tops: Default::default() })
}

/// What a thread that reads Java chunks keeps from one to the next: room for their bytes, and what the blocks and biomes in
/// their lists are.
#[derive(Default)]
struct Reader {
    unpacker: mctk_anvil::Unpacker,
    found: mctk_java::ScanBuffer,
    names: Names,
}

thread_local! {
    static READER: std::cell::RefCell<Reader> = Default::default();
}

/// See [`Reader`].
#[derive(Default)]
struct Names {
    /// The numbers of the blocks (see [`named`]) and the names of the biomes.
    blocks: world::Known<(u16, bool)>,
    biomes: world::Known<String>,
    /// Of the section at hand: what each kind in its list is, and where in the list each block is.
    kinds: Vec<(u16, bool)>,
    places: Vec<u16>,
}

/// A chunk read from its region file.
enum Stored {
    /// Its blocks and the data of its block entities.
    Blocks(Blocks),
    /// All its tags.
    Tags(mctk_nbt::NamedTag),
}

impl Reader {
    /// Reads a chunk's blocks and block entities straight from its bytes (`land`: only the blocks the land further out shows of
    /// it). One from before 1.18, or with something unusual about it, is given as its tags. (Those were made of every chunk, and
    /// took most of the time: nearly all that is saved with one is for the game alone.)
    fn read(&mut self, stored: &mctk_anvil::StoredChunk, land: bool, keep: &dyn Fn(i32) -> bool) -> Option<Stored> {
        let Reader { unpacker, found, names } = self;
        let bytes = unpacker.unpack(stored).ok()?;
        if let Some(blocks) = found.scan(bytes).and_then(|chunk| names.blocks(&chunk, land, keep)) {
            return Some(Stored::Blocks(blocks));
        }
        mctk_nbt::from_bytes(bytes, mctk_nbt::Flavor::Java).ok().map(Stored::Tags)
    }
}

impl Names {
    /// See [`Reader::read`]. `None` for a chunk with no sections, or with a section of more kinds than a byte counts.
    fn blocks(&mut self, chunk: &mctk_java::ChunkScan, land: bool, keep: &dyn Fn(i32) -> bool) -> Option<Blocks> {
        if self.blocks.list.len().max(self.biomes.list.len()) > world::MOST_KNOWN {
            (self.blocks, self.biomes) = Default::default();
        }
        // (They come lowest first.)
        let (low, high) = (i32::from(chunk.sections.first()?.y), i32::from(chunk.sections.last()?.y));
        let mut sections = vec![None; (high - low + 1) as usize];
        let (mut columns, mut last) = (Columns::new(low * 16), None);
        for s in chunk.sections.iter().rev() {
            let sy = i32::from(s.y);
            // (Of two at the same height the one saved last counts.)
            if last.replace(sy) == Some(sy) {
                continue;
            }
            // (No column is looked at further down, see [`Land::new`].)
            if land && columns.open.is_empty() && sy * 16 + 15 < columns.lowest() - CLIFF - UNDER - FURTHER {
                break;
            }
            let section = self.section(chunk, s, keep)?;
            if let (true, Some(section)) = (land && !columns.open.is_empty(), &section) {
                columns.go_down(section, sy * 16, is_bed);
            }
            sections[(sy - low) as usize] = section;
        }
        // (But the lowest with ground in it is: how far down the land goes is seen where it ends.)
        if land {
            for s in chunk.sections.chunk_by(|a, b| a.y == b.y).filter_map(<[_]>::last) {
                let at = (i32::from(s.y) - low) as usize;
                if sections[at].is_none() {
                    sections[at] = self.section(chunk, s, keep)?;
                }
                if sections[at].as_ref().is_some_and(has_ground) {
                    break;
                }
            }
        }
        let extras = if land { HashMap::new() } else { by_place(chunk.block_entities().as_ref()) };
        Some(Blocks { min_section: low, sections, extras, entities: Vec::new(), barriers: Vec::new(), seen: Default::default(), tops: Default::default() })
    }

    /// As [`section_as_saved`].
    fn section(&mut self, chunk: &mctk_java::ChunkScan, s: &mctk_java::SectionScan, keep: &dyn Fn(i32) -> bool) -> Option<Option<Section>> {
        let Names { blocks, biomes, kinds, places } = self;
        let Some(list) = &s.blocks else { return Some(None) };
        kinds.clear();
        kinds.extend(listed(blocks, chunk, list));
        if kinds.iter().all(|k| k.0 == 0) {
            return Some(None);
        }
        places.resize(4096, 0);
        chunk.unpack(list, places);
        let colors = s.biomes.as_ref().filter(|_| kinds.iter().any(|k| k.1));
        let names: Vec<usize> = colors.map_or_else(Vec::new, |b| chunk.entries(b).map(|e| biomes.number(e, || e.biome())).collect());
        let cells = colors.map(|b| {
            let mut cells = [0u16; 64];
            chunk.unpack(b, &mut cells);
            (cells, names.len())
        });
        let state = |k: usize| chunk.entries(list).nth(k).map_or_else(mctk_java::BlockState::air, |e| e.block());
        let colored = |k: usize, b: usize| in_biome(kinds[k].0, || state(k), &biomes.list[names[b]]);
        section_of(i32::from(s.y), kinds, places, cells, colored, keep).map(Some)
    }
}

/// What the kinds in a section's list of blocks are (see [`named`]).
fn listed(known: &mut world::Known<(u16, bool)>, chunk: &mctk_java::ChunkScan, list: &mctk_java::PaletteScan) -> impl Iterator<Item = (u16, bool)> {
    chunk.entries(list).map(|e| {
        let n = known.number(e, || named(&e.block()));
        known.list[n]
    })
}

/// The sections of a Java chunk of any version, from the lowest up, and which that is.
fn sections_of(chunk: &mctk_java::Chunk, keep: &dyn Fn(i32) -> bool) -> Option<(i32, Vec<Option<Section>>)> {
    let min = chunk.sections.iter().map(|s| s.y as i32).min()?;
    let max = chunk.sections.iter().map(|s| s.y as i32).max()?;
    let mut sections: Vec<Option<Section>> = vec![None; (max - min + 1) as usize];
    for s in &chunk.sections {
        let sy = s.y as i32;
        let ids: Option<Section> = match &s.blocks {
            Some(mctk_java::BlockStorage::Palette(p)) => {
                if p.palette.iter().all(|b| b.is_air()) {
                    None
                } else {
                    // Each palette entry named once; grass and leaves take their biome, so those are named once for each
                    // of the section's biomes as well.
                    let kinds: Vec<(u16, bool)> = p.palette.iter().map(named).collect();
                    let biomes = s.biomes.as_ref().filter(|_| kinds.iter().any(|k| k.1));
                    let across = biomes.map_or(0, |bm| bm.palette.len());
                    let mut colored = vec![None::<u16>; kinds.len() * across];
                    let mut out = vec![0u16; 4096];
                    for (y, layer) in out.chunks_exact_mut(256).enumerate() {
                        if !keep(sy * 16 + y as i32) {
                            continue;
                        }
                        for ((j, slot), &k) in layer.iter_mut().enumerate().zip(&p.indices[y * 256..]) {
                            let k = k as usize;
                            let (id, tinted) = kinds[k];
                            *slot = match biomes {
                                Some(bm) if tinted => {
                                    let b = bm.indices[(y / 4) * 16 + (j / 64) * 4 + (j % 16) / 4] as usize;
                                    *colored[k * across + b].get_or_insert_with(|| in_biome(id, || p.palette[k].clone(), &bm.palette[b]))
                                }
                                _ => id,
                            };
                        }
                    }
                    Some(Section::pack(&out))
                }
            }
            Some(mctk_java::BlockStorage::Legacy { ids, data }) => {
                let mut out = vec![0u16; 4096];
                for (i, slot) in out.iter_mut().enumerate() {
                    if ids[i] != 0 && keep(sy * 16 + (i / 256) as i32) {
                        *slot = id_of_legacy(ids[i], data.get(i).copied().unwrap_or(0));
                    }
                }
                Some(Section::pack(&out))
            }
            None => None,
        };
        sections[(sy - min) as usize] = ids;
    }
    Some((min, sections))
}

/// Whether an entity stands at a height `keep` allows (one with no position is kept).
fn entity_kept(e: &mctk_nbt::Tag, keep: &dyn Fn(i32) -> bool) -> bool {
    let y = e.get("Pos").and_then(mctk_nbt::Tag::as_list).and_then(|p| p.get(1)).and_then(mctk_nbt::Tag::as_f64);
    y.is_none_or(|y| keep(y.floor() as i32))
}

/// The NBT compounds stored one after another in a Bedrock record (block entities, old entities).
fn bedrock_compounds(raw: Option<&[u8]>) -> Vec<mctk_nbt::Compound> {
    let mut out = Vec::new();
    let mut s = raw.unwrap_or(&[]);
    while !s.is_empty() {
        let Ok(root) = mctk_nbt::read_root(&mut s, mctk_nbt::Flavor::Bedrock) else { break };
        if let mctk_nbt::Tag::Compound(c) = root.tag {
            out.push(c);
        }
    }
    out
}

/// One Bedrock subchunk as Java sees it: the Java states of its palette, each block's palette
/// slot (in this file's y, z, x order), whether each block stands in water (empty when none
/// does) and, for palette slots that are item frames, the Bedrock frame block.
struct BedrockSection {
    states: Vec<mctk_java::BlockState>,
    idx: Vec<u16>,
    wet: Vec<bool>,
    frames: Vec<Option<(String, mctk_nbt::Compound)>>,
}

impl BedrockSection {
    /// From a section's layers: its blocks, and the water they stand in.
    fn of(storages: &[mctk_bedrock::BlockStorage]) -> Option<BedrockSection> {
        use mctk_nbt::Tag;
        let st = storages.first()?;
        let mut idx = vec![0u16; 4096];
        for (i, slot) in idx.iter_mut().enumerate() {
            *slot = st.indices.get(mctk_bedrock::block_index(i % 16, i / 256, (i / 16) % 16)).copied().unwrap_or(0);
        }
        // A second layer holds the water a block stands in (Java's `waterlogged`).
        let wet = storages.get(1).map_or_else(Vec::new, |w| {
            let water: Vec<bool> = w.palette.iter().map(|p| matches!(p.tag.get("name").and_then(Tag::as_str), Some("minecraft:water" | "minecraft:flowing_water"))).collect();
            if !water.iter().any(|f| *f) {
                return Vec::new();
            }
            (0..4096)
                .map(|i| w.indices.get(mctk_bedrock::block_index(i % 16, i / 256, (i / 16) % 16)).is_some_and(|k| water.get(*k as usize).copied().unwrap_or(false)))
                .collect()
        });
        let frames = st
            .palette
            .iter()
            .map(|p| mctk_mapping::BedrockBlock::from_nbt(p).filter(|b| mctk_convert::view::is_frame_block(&b.name)).map(|b| (b.name, b.states)))
            .collect();
        // Bedrock's names and states differ from Java's (`deadbush`, `tallgrass`,
        // `pillar_axis`...): each palette entry goes through the converter's table.
        let states = st.palette.iter().map(world::bedrock_java_state).collect();
        Some(BedrockSection { states, idx, wet, frames })
    }
}

/// A kelp or vine block that more of the plant grows on from (up for kelp and twisting vines,
/// down for weeping and cave vines) as Java has it: its stem (`kelp_plant`...), which Bedrock
/// does not tell apart from the tip.
fn stem_of<'a>(state: &mctk_java::BlockState, at: impl Fn(i32) -> Option<&'a mctk_java::BlockState>) -> Option<mctk_java::BlockState> {
    let (family, dy) = match state.name.as_str() {
        "minecraft:kelp" => ("minecraft:kelp", 1),
        "minecraft:twisting_vines" => ("minecraft:twisting_vines", 1),
        "minecraft:weeping_vines" => ("minecraft:weeping_vines", -1),
        "minecraft:cave_vines" => ("minecraft:cave_vines", -1),
        _ => return None,
    };
    let next = at(dy)?;
    if next.name != family && next.name != format!("{family}_plant") {
        return None;
    }
    let mut stem = mctk_java::BlockState::new(format!("{family}_plant"));
    if let Some(b) = state.properties.get("berries") {
        stem.properties.insert("berries".into(), b.clone());
    }
    Some(stem)
}

/// Reads a Bedrock chunk: its blocks (under their Java names and states), its block entities
/// and the changes they make to their blocks (bed colors, chest halves, skulls, pots), its
/// entities and its item frames (blocks in Bedrock, entities in Java).
fn bedrock_blocks<'a>(get: &dyn Fn(&[u8]) -> Option<&'a [u8]>, dim: mctk_bedrock::Dimension, cx: i32, cz: i32, keep: &dyn Fn(i32) -> bool) -> Option<Blocks> {
    use mctk_bedrock::{ChunkKey, ChunkTag, SubChunkBody};
    use mctk_nbt::Tag;
    let key = |tag: ChunkTag, subchunk: Option<i8>| ChunkKey { x: cx, z: cz, dimension: dim, tag, subchunk }.encode();
    let (lo, hi) = if dim == mctk_bedrock::Dimension::Overworld { (-4, 19) } else { (0, 15) };
    let mut secs: Vec<Option<BedrockSection>> = (lo..=hi).map(|_| None).collect();
    let mut any = false;
    for sy in lo..=hi {
        let Some(raw) = get(&key(ChunkTag::SubChunkPrefix, Some(sy as i8))) else { continue };
        any = true;
        let Ok(sub) = mctk_bedrock::SubChunk::parse(raw) else { continue };
        // (Chunks from before 1.2.13 have a number for each block.)
        let sec = match sub.body {
            SubChunkBody::Palettized(storages) => BedrockSection::of(&storages),
            SubChunkBody::Legacy(body) => BedrockSection::of(&[mctk_convert::view::numbered_subchunk(&body)]),
        };
        secs[(sy - lo) as usize] = sec;
    }
    // Chunks from before subchunks keep all their blocks in one record.
    if !any {
        if let Some(raw) = get(&key(ChunkTag::LegacyTerrain, None)) {
            for (sy, blocks) in mctk_convert::view::numbered_terrain(raw) {
                if let Some(slot) = secs.get_mut((sy as i32 - lo) as usize) {
                    *slot = BedrockSection::of(&[blocks]);
                    any = true;
                }
            }
        }
    }
    if !any {
        return None;
    }
    let state_at = |x: usize, y: i32, z: usize| -> Option<&mctk_java::BlockState> {
        let s = secs.get((y.div_euclid(16) - lo) as usize)?.as_ref()?;
        s.states.get(*s.idx.get(y.rem_euclid(16) as usize * 256 + z * 16 + x)? as usize)
    };

    // Block entities, and the blocks they change.
    let m = mctk_mapping::mappings();
    let mut extras = HashMap::new();
    let mut changed: HashMap<(usize, i32, usize), mctk_java::BlockState> = HashMap::new();
    let mut frame_items: HashMap<(i32, i32, i32), mctk_nbt::Compound> = HashMap::new();
    for be in bedrock_compounds(get(&key(ChunkTag::BlockEntity, None))) {
        let n = |k: &str| be.get(k).and_then(Tag::as_i64);
        let (Some(bx), Some(by), Some(bz)) = (n("x"), n("y"), n("z")) else { continue };
        let (lx, y, lz) = (bx.rem_euclid(16) as usize, by as i32, bz.rem_euclid(16) as usize);
        if !keep(y) {
            continue;
        }
        if matches!(be.get("id").and_then(Tag::as_str), Some("ItemFrame" | "GlowItemFrame")) {
            frame_items.insert((bx as i32, y, bz as i32), be);
            continue;
        }
        let block = state_at(lx, y, lz).map(|s| m.complete_java(s));
        let Some(mut j) = mctk_convert::view::bedrock_block_entity(&be, block.as_ref()) else { continue };
        if let Some(nbt) = j.nbt.take() {
            extras.insert((lx as u8, y, lz as u8), Arc::new(Tag::Compound(nbt)));
        }
        // Only to a block Java has (a plant may have no potted form).
        if j.rename.as_ref().is_some_and(|r| !m.is_known_java(&mctk_java::BlockState::new(r.clone()))) {
            j.rename = None;
        }
        if let (Some(mut s), true) = (block, j.rename.is_some() || !j.props.is_empty()) {
            j.apply(&mut s);
            changed.insert((lx, y, lz), m.strip_java_defaults(&s));
        }
    }

    // Entities: listed per chunk (`digp`) and stored apart since 1.18.30, in the chunk before.
    let mut actors = bedrock_compounds(get(&key(ChunkTag::Entity, None)));
    if let Some(list) = get(&mctk_bedrock::Key::ActorDigest { x: cx, z: cz, dimension: dim }.encode()) {
        for uid in list.chunks_exact(8) {
            let Some(raw) = get(&mctk_bedrock::Key::Actor(uid.to_vec()).encode()) else { continue };
            if let Ok(mctk_nbt::NamedTag { tag: Tag::Compound(c), .. }) = mctk_nbt::from_bytes(raw, mctk_nbt::Flavor::Bedrock) {
                actors.push(c);
            }
        }
    }
    let mut entities: Vec<Arc<Tag>> = actors
        .iter()
        .filter_map(mctk_convert::view::bedrock_actor)
        .map(Tag::Compound)
        .filter(|e| entity_kept(e, keep))
        .map(Arc::new)
        .collect();

    // Biomes (for grass and leaf colors), one per block.
    let d3 = get(&key(ChunkTag::Data3D, None)).and_then(|raw| mctk_bedrock::Data3D::parse(raw).ok());
    let biome_floor = lo * 16;
    let mut sections: Vec<Option<Section>> = vec![None; secs.len()];
    for (si, sec) in secs.iter().enumerate() {
        let Some(sec) = sec else { continue };
        let sy = lo + si as i32;
        let mut ids: HashMap<(u16, bool, Option<&str>), u16> = HashMap::new();
        // Whether a biome colors each palette entry (once an entry, not once a block).
        let tinted: Vec<bool> = sec.states.iter().map(|s| named(s).1).collect();
        let mut out = vec![0u16; 4096];
        for (i, slot) in out.iter_mut().enumerate() {
            let (x, y, z) = (i % 16, (i / 256) as i32, (i / 16) % 16);
            let wy = sy * 16 + y;
            if !keep(wy) {
                continue;
            }
            let k = sec.idx[i];
            if let Some((name, states)) = sec.frames.get(k as usize).and_then(Option::as_ref) {
                let tile = (cx * 16 + x as i32, wy, cz * 16 + z as i32);
                let frame = mctk_convert::view::bedrock_frame(name, states, tile, frame_items.get(&tile));
                entities.push(Arc::new(Tag::Compound(frame)));
                continue;
            }
            let soaked = sec.wet.get(i).copied().unwrap_or(false)
                && sec.states.get(k as usize).is_some_and(|s| s.properties.get("waterlogged").is_some_and(|v| v == "false"));
            if let Some(s) = changed.get(&(x, wy, z)) {
                *slot = if soaked {
                    let mut s = s.clone();
                    s.properties.insert("waterlogged".into(), "true".into());
                    id_of_java(&s, None)
                } else {
                    id_of_java(s, None)
                };
                continue;
            }
            let Some(state) = sec.states.get(k as usize) else { continue };
            if state.is_air() {
                continue;
            }
            if let Some(s) = stem_of(state, |dy| state_at(x, wy + dy, z)) {
                *slot = id_of_java(&s, None);
                continue;
            }
            let biome = if tinted[k as usize] {
                d3.as_ref().and_then(|d| world::bedrock_biome_name(d, biome_floor, x, z, wy))
            } else {
                None
            };
            *slot = *ids.entry((k, soaked, biome)).or_insert_with(|| {
                let mut s = state.clone();
                if soaked {
                    s.properties.insert("waterlogged".into(), "true".into());
                }
                id_of_java(&s, biome)
            });
        }
        sections[si] = Some(Section::pack(&out));
    }
    Some(Blocks { min_section: lo, sections, extras, entities, barriers: Vec::new(), seen: Default::default(), tops: Default::default() })
}

/// The most blocks the paste preview draws (a bigger copy shows as its box only).
const GHOST_MOST: usize = 300_000;

/// The blocks a paste would put down, by the chunk they would be in: the clipboard placed with
/// its lowest north-west corner at `origin`, turned and mirrored. None for a copy too big to
/// show.
pub fn ghost_chunks(clip: &crate::edit::tools::Clipboard, origin: [i32; 3], place: crate::edit::transform::Placement) -> Vec<(Key, Blocks)> {
    if clip.solid() > GHOST_MOST {
        return Vec::new();
    }
    let ids: Vec<u16> = clip.palette.iter().map(|s| if s.is_air() { 0 } else { id_of_java(&place.state(s), None) }).collect();
    let mut out: HashMap<Key, Blocks> = HashMap::new();
    for y in 0..clip.size[1] {
        for z in 0..clip.size[2] {
            for x in 0..clip.size[0] {
                let id = ids[clip.blocks[((y * clip.size[2] + z) * clip.size[0] + x) as usize] as usize];
                if id == 0 {
                    continue;
                }
                let t = place.pos(clip.size, [x, y, z]);
                let (wx, wy, wz) = (origin[0] + t[0], origin[1] + t[1], origin[2] + t[2]);
                let key = (wx.div_euclid(16), wz.div_euclid(16));
                let b = out.entry(key).or_insert_with(|| Blocks { min_section: wy.div_euclid(16), sections: Vec::new(), extras: HashMap::new(), entities: Vec::new(), barriers: Vec::new(), seen: Default::default(), tops: Default::default() });
                let sy = wy.div_euclid(16);
                // Sections from the lowest to the highest used.
                if sy < b.min_section {
                    let more = (b.min_section - sy) as usize;
                    let mut s: Vec<Option<Section>> = vec![None; more];
                    s.append(&mut b.sections);
                    b.sections = s;
                    b.min_section = sy;
                }
                let i = (sy - b.min_section) as usize;
                if i >= b.sections.len() {
                    b.sections.resize(i + 1, None);
                }
                let sec = b.sections[i].get_or_insert(Section::One(0));
                sec.set(wy.rem_euclid(16) as usize * 256 + wz.rem_euclid(16) as usize * 16 + wx.rem_euclid(16) as usize, id);
            }
        }
    }
    out.into_iter().collect()
}

/// The paste preview's chunks made into meshes (each with its neighbors in the preview, so the
/// faces between them are left out), all drawn see-through.
fn ghost_meshes(chunks: &[(Key, Arc<Blocks>)], atlas: &Mutex<Atlas>, known: &mut Known) -> Vec<(Key, MeshData)> {
    let by: HashMap<Key, Arc<Blocks>> = chunks.iter().cloned().collect();
    chunks
        .iter()
        .map(|(k, b)| {
            let near = BESIDE.map(|(dx, dz)| Some(by.get(&(k.0 + dx, k.1 + dz)).cloned().unwrap_or_else(no_blocks)));
            let mut m = mesh(k.0, k.1, b, &near, atlas, known);
            let mut all = std::mem::take(&mut m.solid);
            all.append(&mut m.water);
            m.water = all;
            m.spots.clear();
            (*k, m)
        })
        .collect()
}

/// A mob with status effects, for drawing the particles around it (see `World::effect_mobs_near`).
#[derive(Clone)]
pub struct MobEffectsView {
    pub pos: [f32; 3],
    pub radius: f32,
    pub height: f32,
    pub color: [u8; 3],
}

/// How high above its feet a mount carries its rider: where the seat is (horses, a pig's back,
/// a strider's saddle, a boat's or minecart's floor...), else about three quarters of its height.
pub fn seat_height(id: &str, height: f32) -> f32 {
    let bare = id.trim_start_matches("minecraft:");
    match bare {
        "horse" | "donkey" | "mule" | "skeleton_horse" | "zombie_horse" => 1.1,
        "pig" => 0.7,
        "strider" => 1.45,
        "camel" | "camel_husk" => 1.9,
        "spider" | "cave_spider" => 0.5,
        "ravager" => 2.0,
        "chicken" => 0.4,
        _ if bare.ends_with("boat") || bare.ends_with("raft") || bare.ends_with("minecart") => 0.2,
        _ => height,
    }
}

/// How many riders a mount carries: two in a boat or on a camel, else one.
pub fn seats(id: &str) -> usize {
    let bare = id.trim_start_matches("minecraft:");
    if bare.ends_with("boat") || bare.ends_with("raft") || bare.starts_with("camel") { 2 } else { 1 }
}

/// Whether an entity (as the view has it) is a rider, seated on a mount (see [`with_riders`]).
pub fn is_rider(e: &mctk_nbt::Tag) -> bool {
    e.get("MctkMount").is_some()
}

/// The entities of a chunk and their riders: a rider is saved inside its mount's data
/// (`Passengers`), so each is made an entity of its own standing on the mount's seat, to be drawn
/// and pointed at. Riders of riders too. A rider is marked (`MctkMount`: where its mount stands;
/// `MctkSeat`: which passenger it is; `MctkDepth`: 1 for a rider of something in the world), which
/// are in the view's copy only.
fn with_riders(list: &[Arc<mctk_nbt::Tag>]) -> std::borrow::Cow<'_, [Arc<mctk_nbt::Tag>]> {
    // (Nothing rides, mostly: then the list is used as it is, with no copy.)
    if !list.iter().any(|e| e.get("Passengers").is_some()) {
        return std::borrow::Cow::Borrowed(list);
    }
    fn add(e: &Arc<mctk_nbt::Tag>, out: &mut Vec<Arc<mctk_nbt::Tag>>, depth: u8) {
        out.push(e.clone());
        if depth > 60 {
            return;
        }
        let (Some(pos), Some(riders)) = (entity_pos(e), e.get("Passengers").and_then(mctk_nbt::Tag::as_list)) else { return };
        let (_, height) = entity_size(e);
        let mount_id = e.get("id").and_then(mctk_nbt::Tag::as_str).unwrap_or("").to_string();
        let seat = seat_height(&mount_id, height);
        for (i, rider) in riders.iter().enumerate() {
            let Some(c) = rider.as_compound() else { continue };
            let mut c = c.clone();
            // Its feet hang below the seat (it sits, hips on it): by about the length of its legs,
            // except in a boat or a minecart, where the seat is the floor it sits on.
            let (_, rider_h) = entity_size(&Arc::new(mctk_nbt::Tag::Compound(c.clone())));
            let hang = if mount_id.ends_with("boat") || mount_id.ends_with("raft") || mount_id.ends_with("minecart") { rider_h * 0.1 } else { (rider_h * 0.38).min(0.75) };
            crate::edit::tools::set_entity_pos(&mut c, [pos[0] as f64, (pos[1] + seat - hang) as f64, pos[2] as f64]);
            c.insert("MctkMount".into(), mctk_nbt::Tag::List(mctk_nbt::List::from_tags(mctk_nbt::TagType::Double, pos.iter().map(|v| mctk_nbt::Tag::Double(*v as f64)).collect()).expect("numbers")));
            c.insert("MctkSeat".into(), mctk_nbt::Tag::Int(i as i32));
            // Where the mount at the bottom of the stack stands and which seats lead from it to this rider, for editing it.
            let root = e.get("MctkRoot").and_then(mctk_nbt::Tag::as_list).map(|l| l.iter().filter_map(mctk_nbt::Tag::as_f64).collect::<Vec<_>>()).unwrap_or_else(|| pos.iter().map(|v| *v as f64).collect());
            let mut path: Vec<i32> = match e.get("MctkPath") { Some(mctk_nbt::Tag::IntArray(p)) => p.clone(), _ => Vec::new() };
            path.push(i as i32);
            c.insert("MctkRoot".into(), mctk_nbt::Tag::List(mctk_nbt::List::from_tags(mctk_nbt::TagType::Double, root.into_iter().map(mctk_nbt::Tag::Double).collect()).expect("numbers")));
            c.insert("MctkPath".into(), mctk_nbt::Tag::IntArray(path));
            c.insert("MctkDepth".into(), mctk_nbt::Tag::Int(i32::from(depth) + 1));
            add(&Arc::new(mctk_nbt::Tag::Compound(c)), out, depth + 1);
        }
    }
    let mut out = Vec::with_capacity(list.len());
    for e in list {
        add(e, &mut out, 0);
    }
    std::borrow::Cow::Owned(out)
}

/// A lingering potion cloud in the world, for drawing its particles (see `World::clouds_near`).
#[derive(Clone)]
pub struct CloudView {
    pub pos: [f32; 3],
    pub radius: f32,
    pub color: [u8; 3],
    pub visible: bool,
}

/// Something the search found: what it is, where, how far from where the search was made, and
/// (for an entity) the entity as the 3D view has it.
#[derive(Clone, Debug)]
pub struct Found {
    pub name: String,
    pub pos: [f64; 3],
    pub dist: f32,
    pub entity: Option<Arc<mctk_nbt::Tag>>,
}

/// The most results a search keeps (the nearest).
const FOUND_MOST: usize = 500;

/// Searches the world around `center` (within `radius` blocks) for blocks and/or entities whose
/// name or id holds `query` (a Display Name too, for entities), reading every chunk in range
/// (nearest first) through the editing tools' changes; with `center`'s height NaN, only the
/// distance across counts. `progress` counts the chunks done of the
/// total it is set to; `stop` ends it early. The nearest results first.
#[allow(clippy::too_many_arguments)]
pub fn search(
    path: &std::path::Path,
    edition: Edition,
    dim: &str,
    edits: &std::sync::RwLock<crate::edit::EditLayer>,
    center: [f32; 3],
    radius: f32,
    query: &str,
    blocks: bool,
    entities: bool,
    progress: &std::sync::atomic::AtomicUsize,
    total: &std::sync::atomic::AtomicUsize,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<Vec<Found>, String> {
    use std::sync::atomic::Ordering;
    let source = open_source(path, edition, dim)?;
    let q = query.trim().to_lowercase().replace(' ', "_");
    // "minecraft:<id>" asks for exactly that block or entity; other text for any whose name holds it.
    let exact = q.starts_with("minecraft:");
    let q = q.trim_start_matches("minecraft:").to_string();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let hits = |name: &str| if exact { name == q } else { name.contains(&q) };
    let (ccx, ccz) = ((center[0] / 16.0).floor() as i32, (center[2] / 16.0).floor() as i32);
    let reach = (radius / 16.0).ceil() as i32 + 1;
    let mut chunks: Vec<(i32, Key)> = Vec::new();
    for dz in -reach..=reach {
        for dx in -reach..=reach {
            // Only chunks some part of which is within the radius (across).
            let (x0, z0) = ((ccx + dx) as f32 * 16.0, (ccz + dz) as f32 * 16.0);
            let nx = center[0].clamp(x0, x0 + 16.0) - center[0];
            let nz = center[2].clamp(z0, z0 + 16.0) - center[2];
            if nx * nx + nz * nz <= radius * radius {
                chunks.push((dx * dx + dz * dz, (ccx + dx, ccz + dz)));
            }
        }
    }
    chunks.sort_unstable();
    total.store(chunks.len(), Ordering::Relaxed);
    let mut out: Vec<Found> = Vec::new();
    let mut matches: HashMap<u16, Option<String>> = HashMap::new();
    for (_, (cx, cz)) in chunks {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let b = {
            let layer = edits.read().map_err(|_| t!("common.the_edits_are_locked"))?;
            load(&source, cx, cz, None, &layer, dim)
        };
        progress.fetch_add(1, Ordering::Relaxed);
        let Some(b) = b else { continue };
        // (A height that isn't a number: only the distance across counts, as on the flat map.)
        let near = |p: [f32; 3]| {
            let dy = if center[1].is_nan() { 0.0 } else { p[1] - center[1] };
            let d = ((p[0] - center[0]).powi(2) + dy * dy + (p[2] - center[2]).powi(2)).sqrt();
            (d <= radius).then_some(d)
        };
        if blocks {
            for (si, sec) in b.sections.iter().enumerate() {
                let Some(sec) = sec else { continue };
                let sy = (b.min_section + si as i32) * 16;
                let mut buf = [0u16; 4096];
                for (i, &id) in sec.unpack(&mut buf).iter().enumerate() {
                    if id == 0 {
                        continue;
                    }
                    let name = matches.entry(id).or_insert_with(|| {
                        let n = world::block_name(id)?;
                        let bare = n.split(['#', '@']).next().unwrap_or(&n).trim_start_matches("minecraft:").to_string();
                        hits(&bare).then_some(bare)
                    });
                    let Some(name) = name else { continue };
                    let (x, y, z) = (cx * 16 + (i % 16) as i32, sy + (i / 256) as i32, cz * 16 + ((i / 16) % 16) as i32);
                    if let Some(d) = near([x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5]) {
                        out.push(Found { name: crate::item_picker::display_name(name), pos: [x as f64, y as f64, z as f64], dist: d, entity: None });
                    }
                }
            }
        }
        if entities {
            for e in &b.entities {
                let Some(c) = e.as_compound() else { continue };
                let id = mctk_convert::view::java_entity_id(c).unwrap_or_default();
                let custom = crate::naming::mob_name(c);
                let hit = hits(id.trim_start_matches("minecraft:")) || (!exact && custom.as_ref().is_some_and(|n| n.to_lowercase().replace(' ', "_").contains(&q)));
                let Some(p) = entity_pos(e).filter(|_| hit) else { continue };
                if let Some(d) = near(p) {
                    let kind = crate::item_picker::display_name(&id);
                    let name = match custom {
                        Some(n) => format!("{n} ({kind})"),
                        None => kind,
                    };
                    out.push(Found { name, pos: [p[0] as f64, p[1] as f64, p[2] as f64], dist: d, entity: Some(e.clone()) });
                }
            }
        }
        if out.len() > FOUND_MOST * 8 {
            out.sort_by(|a, b| a.dist.total_cmp(&b.dist));
            out.truncate(FOUND_MOST);
        }
    }
    out.sort_by(|a, b| a.dist.total_cmp(&b.dist));
    out.truncate(FOUND_MOST);
    Ok(out)
}

/// For tests: where the entities in a chunk stand, as the 3D view shows them.
#[cfg(test)]
pub(crate) fn entity_places(path: &std::path::Path, edition: Edition, edits: &crate::edit::EditLayer, cx: i32, cz: i32) -> Vec<[f64; 3]> {
    let dim = "minecraft:overworld";
    let Ok(source) = open_source(path, edition, dim) else { return Vec::new() };
    let Some(b) = load(&source, cx, cz, None, edits, dim) else { return Vec::new() };
    b.entities.iter().filter_map(|e| entity_pos(e)).map(|p| [p[0] as f64, p[1] as f64, p[2] as f64]).collect()
}

/// For tests: where the entities in a chunk stand and which way (yaw) each faces, as the 3D view has them.
#[cfg(test)]
pub(crate) fn entity_facings(path: &std::path::Path, edition: Edition, edits: &crate::edit::EditLayer, cx: i32, cz: i32) -> Vec<([f64; 3], f32)> {
    let dim = "minecraft:overworld";
    let Ok(source) = open_source(path, edition, dim) else { return Vec::new() };
    let Some(b) = load(&source, cx, cz, None, edits, dim) else { return Vec::new() };
    b.entities
        .iter()
        .filter_map(|e| {
            let p = entity_pos(e)?;
            let yaw = e.get("Rotation").and_then(mctk_nbt::Tag::as_list).and_then(|l| l.get(0)).and_then(mctk_nbt::Tag::as_f64).unwrap_or(0.0) as f32;
            Some(([p[0] as f64, p[1] as f64, p[2] as f64], yaw))
        })
        .collect()
}

/// For tests: what the 3D view reads in a box of a world (through `edits`): its solid blocks,
/// the entities standing in it, and how many of its chunks exist.
#[cfg(test)]
pub(crate) fn read_box(path: &std::path::Path, edition: Edition, edits: &crate::edit::EditLayer, lo: [i32; 3], hi: [i32; 3]) -> (usize, usize, usize) {
    let dim = "minecraft:overworld";
    let Ok(source) = open_source(path, edition, dim) else { return (0, 0, 0) };
    let (mut solid, mut ents, mut chunks) = (0, 0, 0);
    for cz in lo[2].div_euclid(16)..=hi[2].div_euclid(16) {
        for cx in lo[0].div_euclid(16)..=hi[0].div_euclid(16) {
            let Some(b) = load(&source, cx, cz, None, edits, dim) else { continue };
            chunks += 1;
            for y in lo[1]..=hi[1] {
                for z in lo[2].max(cz * 16)..=hi[2].min(cz * 16 + 15) {
                    for x in lo[0].max(cx * 16)..=hi[0].min(cx * 16 + 15) {
                        solid += usize::from(b.get((x - cx * 16) as usize, y, (z - cz * 16) as usize) != 0);
                    }
                }
            }
            ents += b.entities.iter().filter(|e| entity_pos(e).is_some_and(|p| (0..3).all(|i| p[i].floor() as i32 >= lo[i] && p[i].floor() as i32 <= hi[i]))).count();
        }
    }
    (solid, ents, chunks)
}

/// Reads one chunk's blocks; with `slicer` only those between its heights. What the World
/// Explorer changed (`edits`, in dimension `dim`) is read instead of what is saved.
fn load(source: &Source, cx: i32, cz: i32, slicer: Option<(i32, i32)>, edits: &crate::edit::EditLayer, dim: &str) -> Option<Blocks> {
    let mut b = load_raw(source, cx, cz, slicer, edits, dim)?;
    // Where its barriers are, found once here (they are drawn by their icon, not meshed).
    for (si, sec) in b.sections.iter().enumerate() {
        let Some(sec) = sec.as_ref().filter(|s| s.kinds().iter().any(|&id| id != 0 && is_barrier(id))) else { continue };
        let sy = (b.min_section + si as i32) * 16;
        let mut buf = [0u16; 4096];
        for (i, &id) in sec.unpack(&mut buf).iter().enumerate() {
            if id != 0 && is_barrier(id) {
                b.barriers.push([cx * 16 + (i % 16) as i32, sy + (i / 256) as i32, cz * 16 + ((i / 16) % 16) as i32]);
            }
        }
    }
    Some(b)
}

/// Whether a block number is a barrier (in any state), worked out once each.
pub(crate) fn is_barrier(id: u16) -> bool {
    thread_local! {
        static SEEN: std::cell::RefCell<HashMap<u16, bool>> = Default::default();
    }
    SEEN.with(|s| {
        *s.borrow_mut().entry(id).or_insert_with(|| world::block_name(id).is_some_and(|n| n.trim_start_matches("minecraft:").split(['#', '@', '[']).next() == Some("barrier")))
    })
}

/// The player, turned as the Explorer last turned them (`turns`: see [`crate::edit::EditLayer`]).
fn turned(p: &Arc<mctk_nbt::Tag>, turns: &HashMap<String, (f32, [f64; 3])>) -> Arc<mctk_nbt::Tag> {
    use mctk_nbt::{List, Tag, TagType};
    let Some(yaw) = p.get("MctkPlayer").and_then(Tag::as_str).and_then(|f| turns.get(f)).map(|t| t.0) else { return p.clone() };
    let Some(mut c) = p.as_compound().cloned() else { return p.clone() };
    let pitch = c.get("Rotation").and_then(Tag::as_list).and_then(|l| l.get(1)).and_then(Tag::as_f64).unwrap_or(0.0) as f32;
    if let Ok(l) = List::from_tags(TagType::Float, vec![Tag::Float(yaw), Tag::Float(pitch)]) {
        c.insert("Rotation".into(), Tag::List(l));
    }
    Arc::new(Tag::Compound(c))
}

/// A chunk's blocks and entities, with the players that stood in it.
fn load_raw(source: &Source, cx: i32, cz: i32, slicer: Option<(i32, i32)>, edits: &crate::edit::EditLayer, dim: &str) -> Option<Blocks> {
    let mut b = load_chunk(source, cx, cz, slicer, edits, dim, false)?;
    let (Source::Java { players, .. } | Source::Bedrock { players, .. } | Source::Console { players, .. }) = source;
    for p in players {
        if let Some(at) = entity_pos(p) {
            let keep = slicer.is_none_or(|(lo, hi)| (at[1].floor() as i32) >= lo && (at[1].floor() as i32) <= hi);
            if keep && (at[0] / 16.0).floor() as i32 == cx && (at[2] / 16.0).floor() as i32 == cz {
                b.entities.push(turned(p, &edits.turns));
            }
        }
    }
    Some(b)
}

/// A chunk's blocks with its block entities and entities (`land`: for the land further out, where only the blocks that show
/// there are sure to be in it).
fn load_chunk(source: &Source, cx: i32, cz: i32, slicer: Option<(i32, i32)>, edits: &crate::edit::EditLayer, dim: &str, land: bool) -> Option<Blocks> {
    let keep = |y: i32| slicer.is_none_or(|(lo, hi)| y >= lo && y <= hi);
    let id = (dim.to_string(), cx, cz);
    match source {
        Source::Java { dir, regions, ent_dir, ent_regions, .. } => {
            let (rx, rz) = (cx.div_euclid(32), cz.div_euclid(32));
            let (lx, lz) = (cx.rem_euclid(32) as usize, cz.rem_euclid(32) as usize);
            let edited = edits.java.get(&id);
            let read = match edited {
                Some(e) => Stored::Tags(e.root.clone()?),
                None => {
                    let file = regions.get(dir, rx, rz)?;
                    let stored = file.stored_chunk(lx, lz).ok()??;
                    READER.with_borrow_mut(|r| r.read(&stored, land, &keep))?
                }
            };
            let mut blocks = match read {
                Stored::Blocks(blocks) => blocks,
                Stored::Tags(root) if land => return java_blocks(root, HashMap::new(), Vec::new(), &keep),
                Stored::Tags(root) => {
                    let (extras, entities) = (block_entities(&root.tag), entity_list(root.tag.get("Level").and_then(|l| l.get("Entities")), &keep));
                    java_blocks(root, extras, entities, &keep)?
                }
            };
            if land {
                return Some(blocks);
            }
            // Entities: in the chunk itself (before 1.17), else in their own region file (or as
            // edited).
            if let Some(Some(record)) = edited.and_then(|e| e.entities.as_ref()).filter(|_| blocks.entities.is_empty()) {
                blocks.entities = entity_list(record.tag.get("Entities"), &keep);
            } else if blocks.entities.is_empty() && edited.is_none_or(|e| e.entities.is_none()) {
                if let Some(er) = ent_regions.get(ent_dir, rx, rz) {
                    if let Ok(Some(e)) = er.read_chunk(lx, lz) {
                        blocks.entities = entity_list(e.tag.get("Entities"), &keep);
                    }
                }
            }
            Some(blocks)
        }
        Source::Bedrock { world, dim, .. } => {
            let get = |k: &[u8]| -> Option<&[u8]> {
                match edits.bedrock.get(k) {
                    Some(v) => v.as_deref(),
                    None => world.db.get(k),
                }
            };
            bedrock_blocks(&get, *dim, cx, cz, &keep)
        }
        Source::Console { save, dim, .. } => {
            let root = match edits.console.get(&id) {
                Some(r) => r.clone()?,
                None => {
                    let (rx, rz) = (cx.div_euclid(32), cz.div_euclid(32));
                    let region = save.regions.get(&(*dim, rx, rz))?;
                    let raw = region.raw_chunk(cx.rem_euclid(32) as usize, cz.rem_euclid(32) as usize).ok()??;
                    raw.nbt().ok()?
                }
            };
            let chunk = mctk_console::ConsoleChunk::from_nbt(root).ok()?;
            // Made a current Java chunk by the converter's own code: block states from their
            // neighbors (doors, fences, stairs, chests), skulls, pots and beds from their block
            // entities, and the block entities and entities upgraded.
            let (root, list) = mctk_convert::view::console_chunk(&chunk, *dim)?;
            let extras = block_entities(&root.tag);
            let entities = list.into_iter().filter(|e| entity_kept(e, &keep)).map(Arc::new).collect();
            java_blocks(root, extras, entities, &keep)
        }
    }
}

// ---------------------------------------------------------------------------------------------
// What each block is drawn as
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Air,
    /// A full-width block this tall.
    Cube(f32),
    /// Water (see-through) or lava.
    Liquid { water: bool },
    /// Two crossed pictures (plants).
    Cross,
    /// A narrow upright piece: half its width, its height.
    Post(f32, f32),
    /// Lying flat on the block below (rails).
    Decal,
}

#[derive(Clone, Copy)]
struct Info {
    shape: Shape,
    /// Hides the faces of the blocks beside it (a whole, opaque block); it also stops light.
    solid: bool,
    /// Faces between two blocks of the same group are hidden (water against water, glass
    /// against glass); 0 for none.
    group: u16,
    /// Its bottom shows dirt (grass, podzol...).
    dirt_bottom: bool,
    /// Lying along x (1) or z (2), with `ends` the block as drawn standing (for its end faces).
    axis: u8,
    ends: u16,
    /// Light passing through it fades a step more (water, leaves).
    dims: bool,
    /// The light it gives (0 to 15), as the game's glowing blocks.
    glow: u8,
    /// Pointed dripstone: drawn by its place in a stack (tip, frustum, middle, base).
    drip: bool,
    /// A plant growing in water (seagrass, kelp): drawn as water with the plant standing in it.
    sea_plant: bool,
    /// Drawn from the game's own model for its state (see `models`).
    model: bool,
    /// Waterlogged: water fills the rest of its block.
    wet: bool,
    /// Drawn in code, as the game draws it (chests, banners, heads...; see `entities`).
    entity: bool,
    /// Per side (up, down, north, south, west, east) how high its own faces on the block's edge cover it, in sixteenths
    /// (a door's, the back of stairs, a path's side): water beside it no higher than that leaves its own face out.
    fills: [u8; 6],
    /// Its picture has gaps (leaves, a trapdoor): the water in it is seen through its own faces.
    gaps: bool,
    /// A liquid's height in its block with none of it above (see [`liquid_height`]).
    level: f32,
    /// Tall seagrass: two blocks high, its top's picture not its bottom's.
    tall: bool,
    /// Laid down where the view looks down on it (see [`lying`]), and whether it is the upper half of a plant two blocks
    /// high.
    lies: Option<bool>,
}

/// The game's models for a block's state, by map number (once worked out).
fn baked_of(id: u16) -> Option<Arc<crate::models::Baked>> {
    static BY_ID: std::sync::LazyLock<crate::models::Once<u16, Option<Arc<crate::models::Baked>>>> = std::sync::LazyLock::new(Default::default);
    BY_ID.get(&id, || {
        let name = world::block_name(id)?;
        let base = name.split(['#', '@']).next().unwrap_or(&name).to_string();
        let props = world::block_props(id);
        crate::models::baked(&base, props.as_deref().unwrap_or(""))
    })
}

/// What a block is drawn as: the game's model for its state where there is one (with how much
/// of its block it fills, for hiding its neighbors' faces and stopping light), else a shape
/// guessed from its name.
fn info_of(id: u16) -> Info {
    let mut i = info_guess(id);
    if matches!(i.shape, Shape::Air | Shape::Liquid { .. }) {
        return i;
    }
    let base = world::block_name(id).map(|n| n.split(['#', '@']).next().unwrap_or(&n).to_string()).unwrap_or_default();
    if crate::entities::is_block_entity(&base) {
        i.entity = true;
        i.solid = false;
        i.wet = world::block_props(id).is_some_and(|p| p.split(',').any(|x| x == "waterlogged=true"));
        return i;
    }
    if let Some(b) = baked_of(id) {
        i.model = true;
        i.drip = false;
        // A whole block's model makes it solid even when its name looks like a part of one (a
        // double slab): the water beside it must not draw over its faces.
        if b.full && i.group == 0 && !i.dims && matches!(i.shape, Shape::Cube(_)) {
            i.solid = true;
        } else {
            i.solid &= b.full;
        }
        i.fills = b.fills;
        i.gaps = base.ends_with("_leaves") || base.ends_with("trapdoor") || base == "scaffolding";
        let props = world::block_props(id);
        let has = |kv: &str| props.as_deref().is_some_and(|p| p.split(',').any(|x| x == kv));
        // Corals are waterlogged unless they say otherwise (a default a saved state leaves out).
        i.wet = has("waterlogged=true") || (is_coral(&base) && !has("waterlogged=false"));
        // A block that fills its cell has no room for water in it.
        if i.solid {
            i.wet = false;
        }
        i.dims |= i.wet;
        i.lies = lies_down(&base, &b).then(|| has("half=upper"));
        // Lit or not, by its state (furnaces, lamps, campfires, candles...).
        if has("lit=false") {
            i.glow = 0;
        } else if has("lit=true") && i.glow == 0 {
            let lamp = world::block_name(id).is_some_and(|n| n.contains("lamp"));
            i.glow = if lamp { 15 } else { 13 };
        }
    }
    i
}

/// Whether a block is a coral that grows on another block (not a whole block of it).
fn is_coral(base: &str) -> bool {
    ["_coral", "_coral_fan", "_coral_wall_fan"].iter().any(|end| base.ends_with(end))
}

/// Whether a block is made only of pictures standing about its middle, as plants are.
fn lies_down(base: &str, b: &crate::models::Baked) -> bool {
    // (A pot goes with what is in it, and a stalk with its leaves.)
    if base.starts_with("potted_") || matches!(base, "bamboo" | "pitcher_crop") {
        return true;
    }
    // (Not fire, the pieces of something longer that stands or hangs, or one under a leaf that stays as it is.)
    if matches!(base, "fire" | "soul_fire" | "nether_portal" | "icicle" | "small_dripleaf") || ["chain", "dripstone", "spike"].iter().any(|n| base.ends_with(n)) {
        return false;
    }
    let crossed = |p: &[[f32; 3]; 4]| {
        let edge = |k: usize| [0, 1, 2].map(|a| p[k][a] - p[0][a]);
        let (a, b) = (edge(1), edge(3));
        let n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        // (A face of no width, as a pitcher plant has, is not seen.)
        let upright = n[1].powi(2) * 4.0 <= n.iter().map(|v| v * v).sum::<f32>();
        // (Vines on two walls are about the middle together, but none of them is.)
        upright && [0, 2].iter().all(|&k| ((p[0][k] + p[2][k]) * 0.5 - 0.5).abs() < 0.4)
    };
    [0, 2].iter().all(|&k| (b.lo[k] + b.hi[k] - 1.0).abs() < 0.2) && b.alts.iter().flat_map(|(m, _)| &m.quads).all(|q| crossed(&q.pos))
}

/// Blocks' [`Info`] by map number, worked out once each (lists by number: looked up a dozen
/// times a face, a hash map was a good part of meshing).
#[derive(Default)]
struct Infos {
    infos: Vec<Info>,
    /// What is asked of nearly every block (see [`SOLID`]), and what each lets through of the light with the light it
    /// gives itself, four times (see [`LightGrid::fill`]). [`NOT_MET`] for a block not worked out yet.
    bits: Vec<u8>,
    light: Vec<u8>,
}

/// What meshing asks of nearly every block and its six neighbors, as bits: it is solid; it is water and nothing else
/// (no plant stands in it); it is lava; water beside it shows no face there; lava beside it shows none; something of it
/// is drawn. (What joins a liquid is two bits above the liquid's own: see [`Cells::showing`].)
const SOLID: u8 = 1;
const PLAIN_WATER: u8 = 2;
const LAVA: u8 = 4;
const JOINS_WATER: u8 = PLAIN_WATER << 2;
const JOINS_LAVA: u8 = LAVA << 2;
const DRAWN: u8 = 32;
const NOT_MET: u8 = u8::MAX;

impl Infos {
    /// Whether a block's is worked out already.
    fn met(&self, id: u16) -> bool {
        self.bits.get(id as usize).is_some_and(|b| *b != NOT_MET)
    }

    /// Works out a block's, unless it is already.
    fn meet(&mut self, id: u16) {
        if self.met(id) {
            return;
        }
        let i = id as usize;
        if i >= self.bits.len() {
            self.infos.resize(i + 1, info_guess(0));
            self.bits.resize(i + 1, NOT_MET);
            self.light.resize(i + 1, NOT_MET);
        }
        let info = info_of(id);
        // (Whole see-through blocks of another kind, ice and glass, have the face between them and a liquid.)
        let clear = info.group > 1 && !info.solid;
        let bits = [
            (SOLID, info.solid),
            (PLAIN_WATER, info.group == 1 && !info.sea_plant),
            (LAVA, info.group == 2),
            (JOINS_WATER, info.group == 1 || info.wet || clear),
            (JOINS_LAVA, clear),
            (DRAWN, info.shape != Shape::Air),
        ];
        self.bits[i] = bits.iter().map(|(bit, on)| if *on { *bit } else { 0 }).sum();
        self.light[i] = (if info.solid { 0 } else if info.dims { 2 } else { 1 }) | (info.glow << 2);
        self.infos[i] = info;
    }

    /// A block's, met before.
    fn get(&self, id: u16) -> &Info {
        &self.infos[id as usize]
    }

    fn bits(&mut self, id: u16) -> u8 {
        self.meet(id);
        self.bits[id as usize]
    }

    fn light(&mut self, id: u16) -> u8 {
        self.meet(id);
        self.light[id as usize]
    }
}

/// A block state's properties as the map keeps them: `key=value` pairs joined by commas.
fn state_props(b: &mctk_java::BlockState) -> String {
    // A converted chunk leaves out the properties a block has by default (a door's `half=lower`, a coral's
    // `waterlogged=true`): the model is picked by the whole state, so they are put back.
    let full = mctk_mapping::newest_java().and_then(|r| r.complete_state(&b.name, b.properties.iter().map(|(k, v)| (k.as_str(), v.as_str()))));
    let props: Vec<(&String, &String)> = match &full {
        Some(f) => f.iter().collect(),
        None => b.properties.iter().collect(),
    };
    let mut out = String::new();
    for (k, v) in props {
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(k);
        out.push('=');
        out.push_str(v);
    }
    out
}

/// The light a block gives, as in the game (0 for none).
fn glow_of(base: &str) -> u8 {
    match base {
        "lava" | "flowing_lava" | "glowstone" | "sea_lantern" | "jack_o_lantern" | "lantern" | "campfire" | "fire" | "shroomlight" | "beacon" | "conduit"
        | "end_portal" | "ochre_froglight" | "verdant_froglight" | "pearlescent_froglight" | "lit_pumpkin" => 15,
        "torch" | "wall_torch" | "end_rod" => 14,
        "soul_torch" | "soul_wall_torch" | "soul_lantern" | "soul_campfire" | "soul_fire" | "crying_obsidian" => 10,
        "redstone_torch" | "redstone_wall_torch" | "glow_lichen" | "sculk_catalyst" => 7,
        "magma_block" | "candle" | "brewing_stand" => 3,
        _ if base.ends_with("_candle") => 3,
        _ => 0,
    }
}

fn info_guess(id: u16) -> Info {
    let air = Info { shape: Shape::Air, solid: false, group: 0, dirt_bottom: false, axis: 0, ends: id, dims: false, glow: 0, drip: false, sea_plant: false, model: false, wet: false, entity: false, fills: [0; 6], gaps: false, level: 0.875, tall: false, lies: None };
    if id == 0 {
        return air;
    }
    let Some(name) = world::block_name(id) else { return air };
    let plain = name.split('@').next().unwrap_or(&name).to_string();
    let (base, suffix) = plain.split_once('#').map_or((plain.as_str(), None), |(b, s)| (b, Some(s)));
    let mut info = Info { shape: Shape::Cube(1.0), solid: true, group: 0, dirt_bottom: false, axis: 0, ends: id, dims: false, glow: glow_of(base), drip: false, sea_plant: false, model: false, wet: false, entity: false, fills: [0; 6], gaps: false, level: liquid_height(&name).unwrap_or(0.875), tall: base == "tall_seagrass", lies: None };
    if base == "pointed_dripstone" {
        return Info { shape: Shape::Cross, solid: false, drip: true, ..info };
    }
    // Barriers are not drawn as blocks (their icon shows them), hide nothing and let light by.
    if base == "barrier" {
        return air;
    }
    info.dirt_bottom = matches!(base, "grass_block" | "podzol" | "mycelium" | "dirt_path" | "farmland");
    match suffix {
        Some("x") => info.axis = 1,
        Some("z") => info.axis = 2,
        _ => {}
    }
    if info.axis != 0 {
        info.ends = world::intern(base);
    }
    let upper = || world::block_props(id).is_some_and(|p| p.split(',').any(|x| x == "half=upper"));
    if matches!(base, "water" | "flowing_water" | "bubble_column") || world::is_water(base) {
        let sea_plant = !matches!(base, "water" | "flowing_water" | "bubble_column");
        return Info { shape: Shape::Liquid { water: true }, solid: false, group: 1, dims: true, sea_plant, lies: sea_plant.then(upper), ..info };
    }
    if matches!(base, "lava" | "flowing_lava") {
        return Info { shape: Shape::Liquid { water: false }, solid: false, group: 2, ..info };
    }
    // Leaves have gaps: every face is drawn, the ones behind seen through the gaps.
    if base.ends_with("_leaves") || base == "leaves" {
        return Info { solid: false, dims: true, ..info };
    }
    if world::is_plant(base) {
        return Info { shape: Shape::Cross, solid: false, lies: (base != "fire").then(upper), ..info };
    }
    match form_of(&name) {
        Form::Cross => return Info { shape: Shape::Cross, solid: false, lies: Some(false), ..info },
        Form::Post(w, h) => return Info { shape: Shape::Post(w, h), solid: false, ..info },
        Form::Decal => return Info { shape: Shape::Decal, solid: false, ..info },
        Form::Cube(h) if h < 1.0 => return Info { shape: Shape::Cube(h), solid: false, ..info },
        _ => {}
    }
    // See-through whole blocks hide only their own kind.
    if base.contains("glass") || matches!(base, "ice" | "frosted_ice" | "slime_block" | "honey_block" | "spawner") {
        return Info { solid: false, group: id, ..info };
    }
    info
}

// ---------------------------------------------------------------------------------------------
// Light
// ---------------------------------------------------------------------------------------------

/// The light in each cell of a chunk (0 to 15): the brighter of the sky's and the glowing
/// blocks'. The sky lights everything above the land and comes down undimmed through air,
/// spreading sideways a step dimmer at a time (into overhangs and cave mouths); glowing blocks
/// light around them the same way. Worked out over the chunk and a border of `LIGHT_PAD` blocks
/// of the chunks beside it, so light coming in across a side (under a tree just over the edge,
/// into an overhang) is right where faces meet the next chunk.
#[derive(Default)]
struct LightGrid {
    min_y: i32,
    /// How high it goes: above that there is only open sky.
    h: i32,
    /// The sky's light and the glowing blocks' (kept apart: the time of day dims only the sky), with a layer of
    /// closed cells all around (see [`LightGrid::fill`]).
    sky: Vec<u8>,
    lamp: Vec<u8>,
    /// What each cell lets through, and the cells light has yet to spread from (kept for the next chunk's).
    pass: Vec<u8>,
    queue: Vec<u32>,
}

/// How far into the chunks beside it a chunk's light is worked out.
const LIGHT_PAD: i32 = 6;
/// The light grid's width: the chunk and its border.
const LIGHT_W: i32 = 16 + 2 * LIGHT_PAD;
/// The cells in a row and in a layer of the light grid, the closed ones around it included.
const LIGHT_ROW: usize = LIGHT_W as usize + 2;
const LIGHT_LAYER: usize = LIGHT_ROW * LIGHT_ROW;
/// The steps to the cells beside one, as [`NORMALS`] lists them.
const LIGHT_STEPS: [isize; 6] = [LIGHT_LAYER as isize, -(LIGHT_LAYER as isize), -(LIGHT_ROW as isize), LIGHT_ROW as isize, -1, 1];

/// What a section's blocks let through of the light: all the same, by its list of its kinds, or as each block's number says.
enum Lets<'a> {
    One(u8),
    Small([u8; 256], &'a [u8]),
    Wide(&'a [u16]),
}

impl LightGrid {
    /// The sky's light and the glowing blocks' in a cell.
    fn at(&self, x: i32, y: i32, z: i32) -> (u8, u8) {
        if y >= self.min_y + self.h {
            return (15, 0);
        }
        if y < self.min_y {
            return (0, 0);
        }
        self.held(self.place(x.clamp(-LIGHT_PAD, LIGHT_W - LIGHT_PAD - 1), y, z.clamp(-LIGHT_PAD, LIGHT_W - LIGHT_PAD - 1)))
    }

    /// The place of a cell in the lists: of the chunk or its border, from one under the lowest up to one over the highest.
    fn place(&self, x: i32, y: i32, z: i32) -> usize {
        (y - self.min_y + 1) as usize * LIGHT_LAYER + (z + LIGHT_PAD + 1) as usize * LIGHT_ROW + (x + LIGHT_PAD + 1) as usize
    }

    /// [`LightGrid::at`] for a place in the lists.
    fn held(&self, i: usize) -> (u8, u8) {
        (self.sky[i], self.lamp[i])
    }

    /// Works out the light in the chunk `me` with those beside it.
    fn fill(&mut self, me: &Blocks, near: &[Option<Arc<Blocks>>; 4], infos: &mut Infos) {
        let LightGrid { min_y, h, sky, lamp, pass, queue } = self;
        let glow = light_ways(me, near, infos, pass);
        (*min_y, *h) = (me.min_section * 16, (pass.len() / LIGHT_LAYER) as i32 - 2);
        for list in [&mut *sky, &mut *lamp] {
            list.clear();
            list.resize(pass.len(), 0);
        }
        // (The cells all around are closed, so spreading light never has to look where the grid ends.)
        open_sky(pass, sky, queue);
        spread_light(pass, sky, queue, true);
        for (c, g) in glow {
            lamp[c as usize] = g;
            queue.push(c);
        }
        spread_light(pass, lamp, queue, false);
        // Above it all is open sky.
        sky[pass.len() - LIGHT_LAYER..].fill(15);
    }
}

/// The columns of a layer of the light grid (without the closed cells around it).
fn light_columns() -> impl Iterator<Item = usize> {
    (1..=LIGHT_W as usize).flat_map(|gz| (gz * LIGHT_ROW + 1)..=(gz * LIGHT_ROW + LIGHT_W as usize))
}

/// The sky's light where nothing is over it: full above the land in each column, down to its highest block that stops it.
/// Puts in `queue` the cells it may spread from.
fn open_sky(pass: &[u8], sky: &mut [u8], queue: &mut Vec<u32>) {
    let h = pass.len() / LIGHT_LAYER - 2;
    // Whether each column is still open (all bits, or none), and how far down it was.
    let (mut open, mut deep) = ([0u8; LIGHT_LAYER], [0u16; LIGHT_LAYER]);
    light_columns().for_each(|c| open[c] = u8::MAX);
    for y in (0..h).rev() {
        let layer = (y + 1) * LIGHT_LAYER..(y + 2) * LIGHT_LAYER;
        let mut any = 0;
        for ((o, s), p) in open.iter_mut().zip(&mut sky[layer.clone()]).zip(&pass[layer]) {
            *o &= if *p == 1 { u8::MAX } else { 0 };
            *s = *o & 15;
            any |= *o;
        }
        if any == 0 {
            break;
        }
        for (d, o) in deep.iter_mut().zip(&open) {
            *d += u16::from(*o & 1);
        }
    }
    // The block it stops at in each column (-1 where none does).
    let mut tops = [i32::MIN; LIGHT_LAYER];
    light_columns().for_each(|c| tops[c] = h as i32 - 1 - i32::from(deep[c]));
    // Only open sky that can spread sideways into shade needs spreading: at most as high as a
    // neighboring column's top (open sky above every neighbor only meets more open sky).
    // (Spreading every open cell made lighting most of the time a chunk took.)
    for c in light_columns() {
        let reach = [c - 1, c + 1, c - LIGHT_ROW, c + LIGHT_ROW].iter().fold(tops[c], |r, &j| r.max(tops[j]));
        for y in (tops[c] + 1)..(reach + 2).min(h as i32) {
            queue.push(((y as usize + 1) * LIGHT_LAYER + c) as u32);
        }
    }
}

/// Spreads light from the cells in `queue` (emptied) through those that let it by.
fn spread_light(pass: &[u8], light: &mut [u8], queue: &mut Vec<u32>, sky: bool) {
    let mut next = 0;
    while let Some(&c) = queue.get(next) {
        next += 1;
        let c = c as usize;
        let l = light[c];
        if l <= 1 {
            continue;
        }
        // The sky comes straight down undimmed through clear air; every other step fades
        // it by one (through water and leaves too, as in the game: they only stop the
        // sky's full light coming straight down).
        let below = c - LIGHT_LAYER;
        let v = if sky && l == 15 && pass[below] == 1 { 15 } else { l - 1 };
        if pass[below] != 0 && v > light[below] {
            light[below] = v;
            queue.push(below as u32);
        }
        for j in [c + LIGHT_LAYER, c - 1, c + 1, c - LIGHT_ROW, c + LIGHT_ROW] {
            if pass[j] != 0 && l - 1 > light[j] {
                light[j] = l - 1;
                queue.push(j as u32);
            }
        }
    }
    queue.clear();
}

/// What each cell of the light grid lets through, in `pass`: 0 stops light, 1 passes it, 2 dims it a step more (the cells
/// all around are closed). Gives those that glow, with their light.
fn light_ways(me: &Blocks, near: &[Option<Arc<Blocks>>; 4], infos: &mut Infos, pass: &mut Vec<u8>) -> Vec<(u32, u8)> {
    const PAD: usize = LIGHT_PAD as usize;
    const W: usize = LIGHT_W as usize;
    let parts: [Option<&Blocks>; 5] = [Some(me), near[0].as_deref(), near[1].as_deref(), near[2].as_deref(), near[3].as_deref()];
    // Up to the highest block of them all and a section more (as far up as a glowing block's light goes): above that is
    // only open sky.
    let end = parts.iter().flatten().map(|b| b.end_section()).max().unwrap_or(me.min_section);
    let sections = (end + 1 - me.min_section).clamp(0, me.sections.len() as i32) as usize;
    let layer_at = |y: usize| (y + 1) * LIGHT_LAYER;
    pass.clear();
    pass.resize((sections * 16 + 2) * LIGHT_LAYER, 0);

    // Where each row of the grid comes from: its two borders and its middle, each a part of the chunks (0 this one, then
    // those beside it) and a place in the section's layer; `true`: that one block all along. Beside the chunk are the
    // blocks of the chunk there; its own edge goes on where there is none (missing, or a corner).
    let rows: [[(usize, usize, bool); 3]; W] = std::array::from_fn(|gz| {
        let z = gz as i32 - LIGHT_PAD;
        if (0..16).contains(&z) {
            let row = z as usize * 16;
            [
                if parts[1].is_some() { (1, row + 16 - PAD, false) } else { (0, row, true) },
                (0, row, false),
                if parts[2].is_some() { (2, row, false) } else { (0, row + 15, true) },
            ]
        } else {
            let (side, there, edge) = if z < 0 { (3, (z + 16) as usize * 16, 0) } else { (4, (z - 16) as usize * 16, 15 * 16) };
            [(0, edge, true), if parts[side].is_some() { (side, there, false) } else { (0, edge, false) }, (0, edge + 15, true)]
        }
    });

    let mut glow: Vec<(u32, u8)> = Vec::new();
    for s in 0..sections {
        // Each part's blocks in this section as what they let through (and the light they give, four times).
        let mut glows = false;
        let lets = parts.map(|part| match part.and_then(|b| b.section(me.min_section + s as i32)) {
            None => Lets::One(1),
            Some(Section::Wide(ids)) => {
                glows |= ids.iter().any(|&id| infos.light(id) > 3);
                Lets::Wide(ids)
            }
            Some(Section::One(id)) => {
                glows |= infos.light(*id) > 3;
                Lets::One(infos.light(*id))
            }
            Some(Section::Small { kinds, at }) => {
                let mut table = [0u8; 256];
                for (t, &id) in table.iter_mut().zip(kinds.iter()) {
                    *t = infos.light(id);
                    glows |= *t > 3;
                }
                Lets::Small(table, at)
            }
        });
        for ly in 0..16 {
            for (gz, row) in rows.iter().enumerate() {
                let mut at = layer_at(s * 16 + ly) + (gz + 1) * LIGHT_ROW + 1;
                for (&(k, from, same), len) in row.iter().zip([PAD, 16, PAD]) {
                    let to = &mut pass[at..at + len];
                    let from = ly * 256 + from;
                    match &lets[k] {
                        Lets::One(v) => to.fill(*v),
                        Lets::Small(table, kinds) if same => to.fill(table[kinds[from] as usize]),
                        Lets::Small(table, kinds) => to.iter_mut().zip(&kinds[from..from + len]).for_each(|(t, &k)| *t = table[k as usize]),
                        Lets::Wide(ids) if same => to.fill(infos.light(ids[from])),
                        Lets::Wide(ids) => to.iter_mut().zip(&ids[from..from + len]).for_each(|(t, &id)| *t = infos.light(id)),
                    }
                    at += len;
                }
            }
        }
        if glows {
            let first = layer_at(s * 16);
            for (i, c) in pass[first..first + 16 * LIGHT_LAYER].iter_mut().enumerate().filter(|(_, c)| **c > 3) {
                glow.push(((first + i) as u32, *c >> 2));
                *c &= 3;
            }
        }
    }
    glow
}

/// For saving console chunks the editing tools changed: each one's light worked out again (the
/// sky's and the glowing blocks', as the 3D view lights them) and written into its `SkyLight`
/// and `BlockLight`, with the chunks beside each (whose light near the edit changes too). The
/// console games keep the light as saved, so it has to be right in the file. Gives each chunk
/// (x, z) relit, as it is now.
pub fn console_relight(save: &std::path::Path, dim: &str, edits: &crate::edit::EditLayer, chunks: &[(i32, i32)]) -> Vec<((i32, i32), mctk_nbt::NamedTag)> {
    let Ok(source) = open_source(save, Edition::Console, dim) else { return Vec::new() };
    let Source::Console { save: world, dim: number, .. } = &source else { return Vec::new() };
    // The chunk as it is now: edited, or as saved.
    let root_of = |cx: i32, cz: i32| -> Option<mctk_nbt::NamedTag> {
        if let Some(r) = edits.console.get(&(dim.to_string(), cx, cz)) {
            return r.clone();
        }
        let (rx, rz) = (cx.div_euclid(32), cz.div_euclid(32));
        let region = world.regions.get(&(*number, rx, rz))?;
        region.raw_chunk(cx.rem_euclid(32) as usize, cz.rem_euclid(32) as usize).ok()??.nbt().ok()
    };
    let mut todo: Vec<(i32, i32)> = Vec::new();
    for &(x, z) in chunks {
        for k in [(x, z), (x - 1, z), (x + 1, z), (x, z - 1), (x, z + 1)] {
            if !todo.contains(&k) {
                todo.push(k);
            }
        }
    }
    let mut cache: HashMap<Key, Option<Arc<Blocks>>> = HashMap::new();
    let mut blocks = |k: Key| -> Option<Arc<Blocks>> { cache.entry(k).or_insert_with(|| load(&source, k.0, k.1, None, edits, dim).map(Arc::new)).clone() };
    let (mut infos, mut grid) = (Infos::default(), LightGrid::default());
    let mut out = Vec::new();
    for (cx, cz) in todo {
        let Some(mut root) = root_of(cx, cz) else { continue };
        let Some(me) = blocks((cx, cz)) else { continue };
        let near = [(-1, 0), (1, 0), (0, -1), (0, 1)].map(|(dx, dz)| blocks((cx + dx, cz + dz)));
        grid.fill(&me, &near, &mut infos);
        let Some(level) = root.tag.as_compound_mut().and_then(|c| c.get_mut("Level")).and_then(mctk_nbt::Tag::as_compound_mut) else { continue };
        let height = match level.get("Blocks") {
            Some(mctk_nbt::Tag::ByteArray(b)) => b.len() / 256,
            _ => continue,
        };
        let mut sky = vec![0i8; height * 128];
        let mut lamp = vec![0i8; height * 128];
        let put = |arr: &mut Vec<i8>, i: usize, v: u8| {
            let b = arr[i / 2] as u8;
            arr[i / 2] = if i % 2 == 0 { (b & 0xf0) | (v & 0x0f) } else { (b & 0x0f) | (v << 4) } as i8;
        };
        for y in 0..height {
            for z in 0..16 {
                for x in 0..16 {
                    let (s, l) = grid.at(x as i32, y as i32, z as i32);
                    let i = mctk_console::console_block_index(x, y, z);
                    put(&mut sky, i, s);
                    put(&mut lamp, i, l);
                }
            }
        }
        level.insert("SkyLight".into(), mctk_nbt::Tag::ByteArray(sky));
        level.insert("BlockLight".into(), mctk_nbt::Tag::ByteArray(lamp));
        out.push(((cx, cz), root));
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Making meshes
// ---------------------------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Vert {
    pos: [f32; 3],
    /// The place in the atlas, 0 to 65535 for its width and height (see [uv16]): a float each took a seventh of the
    /// vertex, and there are millions of vertices.
    uv: [u16; 2],
    color: [u8; 4],
    /// The sky's light and the glowing blocks' at the corner (0 to 255 for 0 to 15), how
    /// open the corner is (0 to 255: tucked into a corner of blocks to out in the open), and
    /// where in its block a plant's is (see [`lying`]; 0 for everything else).
    light: [u8; 4],
}

/// The parts of a plant, as they are laid down (see [`lying`]).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    /// In its own block: all of one a block high, and the lower half of one of two.
    Low,
    /// The upper half: beyond the lower one.
    High,
    /// A sunflower's head, which faces east: in the upper half, and turned to the viewer.
    Head,
}

/// Where in its block a plant's corner is, so the GPU can lay the plant down where the view looks down on it (see `laid` in
/// [`SHADER`], and [`Camera::lay`]). One number, 1 to 252: its height in sixteenths, 0 to 20, from 12 below the block's middle
/// up; 21 more on the far side of the middle in x and 42 more in z; and 84 more for each part after the first.
fn lying([x, y, z]: [f32; 3], part: Part) -> u8 {
    let up = ((y - 0.5) * 16.0).round().clamp(-12.0, 8.0) as i32 + 12;
    (1 + up + 21 * (i32::from(x > 0.5) + 2 * i32::from(z > 0.5) + 4 * part as i32)) as u8
}

fn uv16(u: f32, v: f32) -> [u16; 2] {
    [(u.clamp(0.0, 1.0) * 65535.0).round() as u16, (v.clamp(0.0, 1.0) * 65535.0).round() as u16]
}

/// The color that marks a line to be drawn inverted over what is behind it (the chunk under
/// the pointer), as the game's crosshair is.
pub const INVERT_LINE: egui::Color32 = egui::Color32::from_rgba_premultiplied(254, 254, 254, 254);

/// Full light and an open corner: for what has no light of its own (the low-detail land,
/// lines).
const LIT: [u8; 4] = [255, 0, 255, 0];

/// A chunk's mesh: its corners, the faces drawn solid (with see-through holes cut out) and then
/// the see-through ones (water), and how high it reaches (for leaving out what is off screen).
pub struct MeshData {
    /// The faces drawn solid and the see-through ones (water): four corners a face, drawn as two triangles by one
    /// list of indices shared by every mesh (see [quad_indices]), so a mesh keeps none of its own.
    solid: Vec<Vert>,
    water: Vec<Vert>,
    lo: f32,
    hi: f32,
    /// The block each see-through face belongs to, for drawing them farthest first (see [`Clear`]). Empty where their
    /// order cannot matter: nothing but the tops of water, one beside the other.
    spots: Vec<Spot>,
    /// Where the faces of its mobs are, for turning one without making the mesh again (see [`World::pose`]).
    parts: Vec<EntPart>,
    /// Of a tile of the land further out: how many corners its solid faces and its water have up to the end of each of its
    /// chunks (empty for a chunk's mesh).
    ends: Vec<[u32; 2]>,
}

/// A block of a chunk: x and z in the chunk, and its height.
type Spot = [i16; 3];

/// A mob in its chunk's mesh: its saved data as drawn, where its faces are among the solid and the see-through ones (the
/// first corner and how many), the light on it, and the place of each face's picture (and whether it is see-through).
struct EntPart {
    e: Arc<mctk_nbt::Tag>,
    solid: (usize, usize),
    clear: (usize, usize),
    light: [u8; 3],
    slots: Vec<Option<(Slot, bool)>>,
}

impl EntPart {
    /// The corners of its faces, solid and see-through, with the mob as `e` says: only when they fit where they are.
    fn corners(&self, chunk: Key, e: &mctk_nbt::Tag) -> Option<(Vec<Vert>, Vec<Vert>)> {
        let origin = corner_of(chunk);
        let (quads, _) = crate::entities::entity(e, origin)?;
        let made = entity_corners(&quads, &self.slots, origin, self.light);
        (quads.len() == self.slots.len() && made.0.len() == self.solid.1 && made.1.len() == self.clear.1).then_some(made)
    }
}

/// A chunk's lowest corner in the world.
fn corner_of(chunk: Key) -> [f32; 3] {
    [(chunk.0 * 16) as f32, 0.0, (chunk.1 * 16) as f32]
}

/// The corners of an entity's faces, the solid ones' and the see-through ones', by where each one's picture is.
fn entity_corners(quads: &[crate::entities::EQuad], slots: &[Option<(Slot, bool)>], origin: [f32; 3], light: [u8; 3]) -> (Vec<Vert>, Vec<Vert>) {
    let (mut solid, mut clear) = (Vec::with_capacity(quads.len() * 4), Vec::new());
    for (q, slot) in quads.iter().zip(slots) {
        let Some((s, see_through)) = *slot else { continue };
        let uvs = q.uv.map(|[u, v]| egui::pos2(s.uv.min.x + u * s.uv.width(), s.uv.min.y + v * s.uv.height()));
        let p = q.pos.map(|c| [c[0] + origin[0], c[1], c[2] + origin[2]]);
        if see_through { &mut clear } else { &mut solid }.extend(face(p, uvs, q.tint.map(|c| c * q.shade), 1.0, [light; 4]));
    }
    (solid, clear)
}

/// The block the middle of each of these faces is in (for a mob's, which stand in no block).
fn spots_of(faces: &[Vert], origin: [f32; 3]) -> Vec<Spot> {
    faces.chunks_exact(4).map(middle).map(|m| [0, 1, 2].map(|k| (m[k] - origin[k]).floor() as i16)).collect()
}

/// The middle of a face.
fn middle(corners: &[Vert]) -> [f32; 3] {
    [0, 1, 2].map(|k| corners.iter().map(|v| v.pos[k]).sum::<f32>() / corners.len() as f32)
}

/// A face's corners as the GPU takes them: their places, their places in the picture, the color over it and their light.
fn face(p: [[f32; 3]; 4], uvs: [egui::Pos2; 4], rgb: [f32; 3], alpha: f32, light: [[u8; 3]; 4]) -> [Vert; 4] {
    let color = [rgb[0], rgb[1], rgb[2], alpha].map(|c| (c.clamp(0.0, 1.0) * 255.0) as u8);
    // Split along the brighter diagonal, so the shading of a corner does not streak: the shared indices split
    // from the first corner, so the corners are started one on for the other diagonal.
    let sum = |a: usize, b: usize| (0..3).map(|q| light[a][q] as u32 + light[b][q] as u32).sum::<u32>();
    let order = if sum(0, 2) < sum(1, 3) { [1, 2, 3, 0] } else { [0, 1, 2, 3] };
    order.map(|k| Vert { pos: p[k], uv: uv16(uvs[k].x, uvs[k].y), color, light: [light[k][0], light[k][1], light[k][2], 0] })
}

impl MeshData {
    fn new() -> Self {
        MeshData { solid: Vec::new(), water: Vec::new(), lo: f32::MAX, hi: f32::MIN, spots: Vec::new(), parts: Vec::new(), ends: Vec::new() }
    }

    fn is_empty(&self) -> bool {
        self.solid.is_empty() && self.water.is_empty()
    }
}

/// How many indices draw `corners` corners of faces.
fn index_count(corners: usize) -> u32 {
    (corners / 4 * 6) as u32
}

/// The indices that draw up to `faces` faces of four corners each: every face's two triangles.
fn quad_indices(faces: u32) -> Vec<u32> {
    (0..faces).flat_map(|f| [0, 1, 2, 0, 2, 3].map(|k| f * 4 + k)).collect()
}

fn quad_buffer(device: &wgpu::Device, faces: u32) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("gpu-world-indices"), contents: bytemuck::cast_slice(&quad_indices(faces)), usage: wgpu::BufferUsages::INDEX })
}

/// Light on each face, as the game shades them.
const SHADE: [f32; 6] = [1.0, 0.5, 0.8, 0.8, 0.6, 0.6];

/// Each face's outward direction and the two directions across it (top, bottom, north, south,
/// west, east).
const NORMALS: [[i32; 3]; 6] = [[0, 1, 0], [0, -1, 0], [0, 0, -1], [0, 0, 1], [-1, 0, 0], [1, 0, 0]];
const ACROSS: [[usize; 2]; 6] = [[0, 2], [0, 2], [0, 1], [0, 1], [2, 1], [2, 1]];

/// What a worker keeps from one chunk to the next: how each block is drawn and where its pictures are in the block
/// texture (worked out afresh for every chunk, out of tables all the workers share, this was most of what meshing took),
/// and the lists it works with, which are big enough already then.
#[derive(Default)]
struct Known {
    infos: Infos,
    pictures: Pictures,
    cells: Cells,
    light: LightGrid,
    solid: Vec<Vert>,
    spare: Arc<Spare>,
}

/// Lists of corners the GPU has taken a copy of, for the next meshes: every new one is memory the system must clear first,
/// and giving one back took the window's thread longer than sending what was in it.
#[derive(Default)]
struct Spare(Mutex<Vec<Vec<Vert>>>);

impl Spare {
    /// A list of its own of these corners.
    fn copy(&self, corners: &[Vert]) -> Vec<Vert> {
        let mut list = self.0.lock().ok().and_then(|mut lists| lists.pop()).unwrap_or_default();
        list.clear();
        list.extend_from_slice(corners);
        list
    }

    /// Takes back a list no longer needed, or gives it back (only as many are kept, and as big ones, as come in handy).
    fn give(&self, list: Vec<Vert>) -> Option<Vec<Vert>> {
        let mut lists = self.0.lock().ok().filter(|lists| lists.len() < 48 && (1..1 << 16).contains(&list.capacity()));
        match &mut lists {
            Some(lists) => lists.push(list),
            None => return Some(list),
        }
        None
    }

    /// Lets go of them all.
    fn clear(&self) {
        if let Some(mut lists) = self.0.lock().ok().filter(|lists| !lists.is_empty()) {
            let_go(std::mem::take(&mut *lists));
        }
    }
}

impl Known {
    /// Before a chunk: the kinds of block in it this worker has not met are worked out, with their models and pictures;
    /// first those no other worker has begun with, then what is left. (A world's first chunks are made by all the workers
    /// at the same time, and are much alike: met block by block, each worker waited for the same ones.)
    fn learn(&mut self, me: &Blocks, atlas: &Mutex<Atlas>) {
        let kinds = me.sections.iter().flatten().flat_map(|s| s.kinds());
        let mut new: Vec<u16> = kinds.copied().filter(|&id| !self.infos.met(id)).collect();
        new.sort_unstable();
        new.dedup();
        while !new.is_empty() {
            let free = atlas.lock().ok().and_then(|mut a| new.iter().position(|&id| a.begun.insert(id)));
            let id = new.swap_remove(free.unwrap_or(0));
            self.infos.meet(id);
            let info = self.infos.get(id);
            if info.model {
                self.pictures.model_of(atlas, id);
            } else if matches!(info.shape, Shape::Liquid { .. }) {
                self.pictures.slot(atlas, id, Face::Top);
            }
        }
    }
}

/// The models of blocks and where their pictures are in the block texture, as far as a worker has met them.
#[derive(Default)]
struct Pictures {
    slots: HashMap<(u16, u8), Option<Slot>>,
    files: HashMap<Arc<str>, Option<(Slot, bool)>>,
    models: Vec<Option<Option<Rc<ChunkModel>>>>,
    /// Some picture could not be had (a download that failed): it is asked for again with the next chunk.
    missed: bool,
}

impl Pictures {
    /// Before a chunk: what could not be had for the last one is forgotten, to be asked for again.
    fn next_chunk(&mut self) {
        if !std::mem::take(&mut self.missed) {
            return;
        }
        self.files.retain(|_, s| s.is_some());
        for m in &mut self.models {
            if m.as_ref().is_some_and(|m| m.as_ref().is_some_and(|m| m.missed)) {
                *m = None;
            }
        }
    }

    fn slot(&mut self, atlas: &Mutex<Atlas>, id: u16, face: Face) -> Option<Slot> {
        let k = match face {
            Face::Top => 0,
            Face::Side => 1,
            Face::Under => 2,
            Face::Extra => 3,
        };
        *self.slots.entry((id, k)).or_insert_with(|| crate::street_view::slot_shared(atlas, id, face))
    }

    /// A block's models with their faces as they go in a mesh (once a worker: the shared tables are
    /// locked once per kind of block, not once per block).
    fn model_of(&mut self, atlas: &Mutex<Atlas>, id: u16) -> Option<Rc<ChunkModel>> {
        if let Some(m) = self.models.get(id as usize).and_then(Option::as_ref) {
            return m.clone();
        }
        let made = baked_of(id).map(|baked| {
            let lies = info_of(id).lies;
            let name = world::block_name(id).unwrap_or_default();
            let tint = world::block_tint(&name, world::block_props(id).as_deref().unwrap_or(""));
            let (mut faces, mut missed) = (Vec::with_capacity(baked.alts.len()), false);
            for (m, _) in &baked.alts {
                let mut stamps = Vec::with_capacity(m.quads.len());
                for q in &m.quads {
                    match self.file_slot(atlas, &q.tex) {
                        Some(slot) => {
                            // (A sunflower's stalk stands crossed, from corner to corner. Its head does not.)
                            let part = lies.map(|upper| match upper {
                                true if name.starts_with("sunflower") && (q.pos[0][0] - q.pos[1][0]).abs() < 1e-3 => Part::Head,
                                true => Part::High,
                                false => Part::Low,
                            });
                            stamps.push(Stamp::new(q, slot, tint, m.ao, part));
                        }
                        None => missed = true,
                    }
                }
                faces.push(stamps);
            }
            Rc::new(ChunkModel { baked, faces, missed, clear: whole_clear(id) })
        });
        if self.models.len() <= id as usize {
            self.models.resize(id as usize + 1, None);
        }
        self.models[id as usize] = Some(made.clone());
        made
    }

    /// A texture file's place in the block texture, and whether it is partly see-through (once
    /// looked up).
    fn file_slot(&mut self, atlas: &Mutex<Atlas>, file: &str) -> Option<(Slot, bool)> {
        if let Some(s) = self.files.get(file) {
            return *s;
        }
        let found = crate::street_view::file_slot(atlas, file);
        self.missed |= found.is_none();
        self.files.insert(file.into(), found);
        found
    }
}

/// A chunk's blocks with one more all around them (the edges of the chunks beside it; air at the four corners), and for
/// each what meshing asks of it most (see [`SOLID`]).
#[derive(Default)]
struct Cells {
    /// The lowest height held, one under the chunk's, and how many are.
    low: i32,
    h: i32,
    ids: Vec<u16>,
    bits: Vec<u8>,
}

/// The cells in a row and in a layer of [`Cells`].
const CELL_ROW: usize = 18;
const CELL_LAYER: usize = CELL_ROW * CELL_ROW;
/// The steps to the cells beside one, as [`NORMALS`] lists them, and to the next one along x, y and z.
const CELL_STEPS: [isize; 6] = [CELL_LAYER as isize, -(CELL_LAYER as isize), -(CELL_ROW as isize), CELL_ROW as isize, -1, 1];
const CELL_AXES: [isize; 3] = [1, CELL_LAYER as isize, CELL_ROW as isize];

/// For each side of a block, the steps to the eight cells around the one its face there looks into, in the face's plane:
/// before and after it along the first direction across the face (see [`ACROSS`]), along the second one, and before,
/// after and so on along both.
const AROUND: [[isize; 8]; 6] = {
    let mut all = [[0; 8]; 6];
    let mut k = 0;
    while k < 6 {
        let (f, a, b) = (CELL_STEPS[k], CELL_AXES[ACROSS[k][0]], CELL_AXES[ACROSS[k][1]]);
        all[k] = [f - a, f + a, f - b, f + b, f - a - b, f + a - b, f - a + b, f + a + b];
        k += 1;
    }
    all
};

/// How open each corner of a face is, from 0 (tucked into a corner of blocks) to 255 (out in the open), by which of the
/// eight cells of [`AROUND`] are whole blocks (a bit each). A corner's number: one if it is at the far end of the face's
/// first direction, and two if at that of the second.
const OPEN: [[u8; 4]; 256] = {
    let mut all = [[0; 4]; 256];
    let mut around = 0;
    while around < 256 {
        let mut c = 0;
        while c < 4 {
            let (one, other, both) = (around >> (c & 1) & 1, around >> (2 + (c >> 1)) & 1, around >> (4 + c) & 1);
            all[around][c] = if one + other == 2 { 0 } else { (3 - one - other - both) as u8 * 85 };
            c += 1;
        }
        around += 1;
    }
    all
};

/// Which corner of its block's side `k` a place in the block is nearest to, as [`OPEN`] numbers them.
fn corner_at(k: usize, p: [f32; 3]) -> usize {
    let [a, b] = ACROSS[k];
    let far = |t: usize| usize::from(!matches!(p[t].partial_cmp(&0.5), Some(std::cmp::Ordering::Less)));
    far(a) + 2 * far(b)
}

/// A place in a list, a step from another.
fn step(from: usize, by: isize) -> usize {
    (from as isize + by) as usize
}

impl Cells {
    /// The place of a cell in the lists (x and z from -1 to 16, at a height held).
    fn place(&self, x: i32, y: i32, z: i32) -> usize {
        (y - self.low) as usize * CELL_LAYER + (z + 1) as usize * CELL_ROW + (x + 1) as usize
    }

    fn id(&self, x: i32, y: i32, z: i32) -> u16 {
        if y < self.low || y >= self.low + self.h { 0 } else { self.ids[self.place(x, y, z)] }
    }

    fn solid(&self, x: i32, y: i32, z: i32) -> bool {
        y >= self.low && y < self.low + self.h && self.bits[self.place(x, y, z)] & SOLID != 0
    }

    /// Which of the cells around the one the face on side `k` of the block at `c` looks into are whole blocks (see [`AROUND`]).
    fn around(&self, c: usize, k: usize) -> usize {
        AROUND[k].iter().enumerate().fold(0, |all, (i, by)| all | usize::from(self.bits[step(c, *by)] & SOLID) << i)
    }

    /// Which of the 16 blocks of a row from `c` on may have something to show: a byte each, 1 for those. Most have nothing:
    /// whole ones shut in by whole ones, water in water. (Looked at all 16 together; one by one it took as long as all else.)
    fn showing(&self, c: usize) -> u128 {
        let row = |c: usize| self.bits[c..c + 16].try_into().map_or(0, u128::from_le_bytes);
        let every = |bits: u8| u128::from_le_bytes([bits; 16]);
        let me = row(c);
        let around = CELL_STEPS.iter().fold(u128::MAX, |all, by| all & row(step(c, *by)));
        // (Shut in, a whole block has the first of the bits left, a liquid that of what joins it.)
        let shut = (me & around & every(SOLID)) | ((me & every(PLAIN_WATER | LAVA)) << 2 & around);
        (me >> DRAWN.trailing_zeros()) & !(shut | shut >> JOINS_WATER.trailing_zeros() | shut >> JOINS_LAVA.trailing_zeros()) & every(1)
    }

    fn fill(&mut self, me: &Blocks, near: &[Option<Arc<Blocks>>; 4], infos: &mut Infos) {
        let end = me.end_section();
        self.low = me.min_section * 16 - 1;
        self.h = (end - me.min_section) * 16 + 2;
        self.ids.clear();
        self.ids.resize(self.h as usize * CELL_LAYER, 0);
        self.bits.clear();
        self.bits.resize(self.ids.len(), infos.bits(0));
        for sy in me.min_section..end {
            let Some(sec) = me.section(sy) else { continue };
            let first = self.place(0, sy * 16, 0);
            let rows = (0..256).map(|row| first + row / 16 * CELL_LAYER + row % 16 * CELL_ROW);
            match sec {
                Section::One(id) => {
                    let bits = infos.bits(*id);
                    for to in rows {
                        self.ids[to..to + 16].fill(*id);
                        self.bits[to..to + 16].fill(bits);
                    }
                }
                Section::Small { kinds, at } => {
                    let mut table = [(0u16, 0u8); 256];
                    for (t, &id) in table.iter_mut().zip(kinds.iter()) {
                        *t = (id, infos.bits(id));
                    }
                    for (to, row) in rows.zip(at.chunks_exact(16)) {
                        for ((id, bits), &k) in self.ids[to..to + 16].iter_mut().zip(&mut self.bits[to..to + 16]).zip(row) {
                            (*id, *bits) = table[k as usize];
                        }
                    }
                }
                Section::Wide(ids) => {
                    for (to, row) in rows.zip(ids.chunks_exact(16)) {
                        self.ids[to..to + 16].copy_from_slice(row);
                        self.bits[to..to + 16].iter_mut().zip(row).for_each(|(bits, &id)| *bits = infos.bits(id));
                    }
                }
            }
        }
        // The chunks beside it, one block deep: where that is in a layer of theirs, and here.
        let sides: [(usize, usize, i32, i32, usize); 4] = [(15, 16, -1, 0, CELL_ROW), (0, 16, 16, 0, CELL_ROW), (15 * 16, 1, 0, -1, 1), (0, 1, 0, 16, 1)];
        for (b, (from, step, x, z, along)) in near.iter().zip(sides) {
            let Some(b) = b else { continue };
            for sy in me.min_section - 1..=end {
                let Some(sec) = b.section(sy) else { continue };
                for y in (0..16).filter(|y| (self.low..self.low + self.h).contains(&(sy * 16 + y))) {
                    let to = self.place(x, sy * 16 + y, z);
                    for k in 0..16 {
                        let id = sec.get(y as usize * 256 + from + k * step);
                        (self.ids[to + k * along], self.bits[to + k * along]) = (id, infos.bits(id));
                    }
                }
            }
        }
    }
}

/// The map's number for still water.
fn water_id() -> u16 {
    static ID: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
    *ID.get_or_init(|| world::intern("water"))
}

struct Mesher<'a> {
    atlas: &'a Mutex<Atlas>,
    pictures: &'a mut Pictures,
    out: MeshData,
    /// The block being meshed; whether what it adds is the top of a liquid; and whether any see-through face so far was
    /// something else (their order matters then, see [`MeshData::spots`]).
    spot: Spot,
    surface: bool,
    mixed: bool,
}

/// A block's models as the mesher uses them: the models, and each one's faces as they go in a mesh.
struct ChunkModel {
    baked: Arc<crate::models::Baked>,
    faces: Vec<Vec<Stamp>>,
    /// Some face's picture could not be had: it is not among them.
    missed: bool,
    /// See [`whole_clear`].
    clear: bool,
}

/// A face of a model with all of it that is the same wherever the block stands, worked out once: its corners as the GPU takes
/// them, their places from the block's lowest corner. (Worked out for each block it was half of what a mesh took.)
struct Stamp {
    corners: [Vert; 4],
    lo: f32,
    hi: f32,
    see_through: bool,
    /// The side whose neighbor hides it (a bit for each side), if one does.
    hidden_by: u8,
    lit: Lit,
}

/// Where the light on a face of a model comes from: its own cell; the cell beyond the side it lies on; or that cell, darkened
/// in its corners: which corner of the side each of its own is nearest to (see [`corner_at`]). `None` for one so near the
/// middle that rounding decides, by where the block stands.
enum Lit {
    Own,
    Beside(usize),
    Corners(usize, Option<[usize; 4]>),
}

impl Stamp {
    fn new(q: &crate::models::Quad, (s, see_through): (Slot, bool), tint: [f32; 3], ao: bool, lies: Option<Part>) -> Self {
        let uvs = q.uv.map(|[u, v]| egui::pos2(s.uv.min.x + u * s.uv.width(), s.uv.min.y + v * s.uv.height()));
        let rgb = if q.tint { tint } else { [1.0; 3] }.map(|c| c * q.shade);
        let lit = match (q.face, q.on_side) {
            (Some(k), true) if ao => {
                let sure = |v: f32| (v - 0.5).abs() > 0.05 || (v * 16.0).fract() == 0.0;
                let sure = q.pos.iter().all(|p| ACROSS[k].iter().all(|&t| sure(p[t])));
                Lit::Corners(k, sure.then(|| q.pos.map(|p| corner_at(k, p))))
            }
            (Some(k), true) => Lit::Beside(k),
            _ => Lit::Own,
        };
        let mut corners = face(q.pos, uvs, rgb, 1.0, [[0; 3]; 4]);
        if let Some(part) = lies {
            corners.iter_mut().for_each(|v| v.light[3] = lying(v.pos, part));
        }
        // (Laid down it takes its whole block.)
        let whole = if lies.is_some() { (0.0, 1.0) } else { (f32::MAX, f32::MIN) };
        Stamp {
            corners,
            lo: q.pos.iter().fold(whole.0, |lo, p| lo.min(p[1])),
            hi: q.pos.iter().fold(whole.1, |hi, p| hi.max(p[1])),
            see_through,
            hidden_by: q.cull.map_or(0, |k| 1 << k),
            lit,
        }
    }
}

impl Mesher<'_> {
    fn slot(&mut self, id: u16, face: Face) -> Option<Slot> {
        self.pictures.slot(self.atlas, id, face)
    }

    fn file_slot(&mut self, file: &str) -> Option<(Slot, bool)> {
        self.pictures.file_slot(self.atlas, file)
    }

    /// A four-cornered face (corners top-left, top-right, bottom-right, bottom-left as seen),
    /// with part of a picture and each corner's light.
    fn quad(&mut self, p: [[f32; 3]; 4], uv: Rect, rgb: [f32; 3], alpha: f32, water: bool, light: [[u8; 3]; 4]) {
        self.quad_uvs(p, [uv.left_top(), uv.right_top(), uv.right_bottom(), uv.left_bottom()], rgb, alpha, water, light);
    }

    /// As [`Mesher::quad`], with each corner's place in the picture given.
    fn quad_uvs(&mut self, p: [[f32; 3]; 4], uvs: [egui::Pos2; 4], rgb: [f32; 3], alpha: f32, water: bool, light: [[u8; 3]; 4]) {
        let corners = face(p, uvs, rgb, alpha, light);
        let (lo, hi) = corners.iter().fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v.pos[1]), hi.max(v.pos[1])));
        self.add(&corners, (lo, hi), water);
    }

    /// Adds a face, solid or see-through, that reaches from one height to another.
    fn add(&mut self, corners: &[Vert; 4], (lo, hi): (f32, f32), water: bool) {
        self.out.lo = self.out.lo.min(lo);
        self.out.hi = self.out.hi.max(hi);
        if water {
            self.out.water.extend_from_slice(corners);
            self.out.spots.push(self.spot);
            self.mixed |= !self.surface;
        } else {
            self.out.solid.extend_from_slice(corners);
        }
    }

    /// A face of a model of the block standing at `at`, in the sky's light and the glowing blocks', its corners as open as `open`.
    fn stamp(&mut self, f: &Stamp, at: [f32; 3], (sky, lamp): (u8, u8), open: [u8; 4]) {
        // (Split along the brighter diagonal, as [`face`] does.)
        let turned = usize::from(u16::from(open[0]) + u16::from(open[2]) < u16::from(open[1]) + u16::from(open[3]));
        let corners = [0, 1, 2, 3].map(|k| {
            let k = (k + turned) % 4;
            let v = &f.corners[k];
            Vert { pos: [at[0] + v.pos[0], at[1] + v.pos[1], at[2] + v.pos[2]], light: [sky, lamp, open[k], v.light[3]], ..*v }
        });
        self.add(&corners, (at[1] + f.lo, at[1] + f.hi), f.see_through);
    }

    /// The water a waterlogged block stands in: a box of it, without its sides against water, whole blocks or whole
    /// see-through ones, or behind a face that covers them (the block's own, as the back of stairs, or the one beside's).
    fn water_box(&mut self, at: [f32; 3], own: &Info, beside: [Info; 6], light: &dyn Fn(usize, [f32; 3]) -> [u8; 3]) {
        let Some(s) = self.slot(water_id(), Face::Top) else { return };
        let top = if beside[0].group == 1 || beside[0].wet { 1.0 } else { 0.875 };
        let show = [0, 1, 2, 3, 4, 5].map(|k: usize| {
            let n = &beside[k];
            let high = if k < 2 { 16.0 } else { top * 16.0 };
            let covered = (!own.gaps && f32::from(own.fills[k]) >= high) || (k > 0 && f32::from(n.fills[k ^ 1]) >= high);
            !(n.solid || n.wet || n.group != 0 || covered)
        });
        // A hair inside the block, so its own faces at its sides never fight the water's.
        let e = 0.002;
        let [x, y, z] = at;
        self.boxed([x + e, y + e, z + e], [x + 1.0 - e, y + top - e, z + 1.0 - e], show, [Some(s); 6], 1.0, true, light);
    }

    /// The faces of a box from `lo` to `hi`, those in `show` (top, bottom, north, south, west,
    /// east), each with its picture (a picture's part matching the face's size), and each
    /// corner's light from `light` (given the face and the corner).
    #[allow(clippy::too_many_arguments)]
    fn boxed(&mut self, lo: [f32; 3], hi: [f32; 3], show: [bool; 6], pics: [Option<Slot>; 6], alpha: f32, water: bool, light: &dyn Fn(usize, [f32; 3]) -> [u8; 3]) {
        let (x0, y0, z0) = (lo[0], lo[1], lo[2]);
        let (x1, y1, z1) = (hi[0], hi[1], hi[2]);
        let (w, h, d) = (x1 - x0, y1 - y0, z1 - z0);
        let faces: [[[f32; 3]; 4]; 6] = [
            [[x0, y1, z0], [x1, y1, z0], [x1, y1, z1], [x0, y1, z1]],
            [[x0, y0, z1], [x1, y0, z1], [x1, y0, z0], [x0, y0, z0]],
            [[x1, y1, z0], [x0, y1, z0], [x0, y0, z0], [x1, y0, z0]],
            [[x0, y1, z1], [x1, y1, z1], [x1, y0, z1], [x0, y0, z1]],
            [[x0, y1, z0], [x0, y1, z1], [x0, y0, z1], [x0, y0, z0]],
            [[x1, y1, z1], [x1, y1, z0], [x1, y0, z0], [x1, y0, z1]],
        ];
        for k in 0..6 {
            if !show[k] {
                continue;
            }
            let Some(s) = pics[k] else { continue };
            // The part of the picture as big as the face: tops by width and depth, sides by
            // width and height (the bottom part of the picture for a shorter block).
            let (u, v) = match k {
                0 | 1 => (w, d),
                2 | 3 => (w, h),
                _ => (d, h),
            };
            let (u0, u1) = (0.5 - u.min(1.0) * 0.5, 0.5 + u.min(1.0) * 0.5);
            let uv = if k < 2 { s.part(u0, u1, 0.5 - v.min(1.0) * 0.5, 0.5 + v.min(1.0) * 0.5) } else { s.part(u0, u1, 1.0 - v.min(1.0), 1.0) };
            let lights = faces[k].map(|c| light(k, c));
            self.quad(faces[k], uv, s.tint.map(|c| c * SHADE[k]), alpha, water, lights);
        }
    }

    /// Two crossed pictures (a plant), each seen the right way round from both sides, as in the game (laid down, a front and a
    /// back lie on one another). `lies`: see [`Info::lies`].
    fn cross(&mut self, [x, y, z]: [f32; 3], s: Slot, light: [u8; 3], lies: Option<bool>) {
        let uvs = [s.uv.left_top(), s.uv.right_top(), s.uv.right_bottom(), s.uv.left_bottom()];
        for (a, b) in [([x, z], [x + 1.0, z + 1.0]), ([x + 1.0, z], [x, z + 1.0]), ([x + 1.0, z + 1.0], [x, z]), ([x, z + 1.0], [x + 1.0, z])] {
            let p = [[a[0], y + 1.0, a[1]], [b[0], y + 1.0, b[1]], [b[0], y, b[1]], [a[0], y, a[1]]];
            let mut corners = face(p, uvs, s.tint.map(|c| c * 0.9), 1.0, [light; 4]);
            if let Some(upper) = lies {
                let part = if upper { Part::High } else { Part::Low };
                corners.iter_mut().for_each(|v| v.light[3] = lying([v.pos[0] - x, v.pos[1] - y, v.pos[2] - z], part));
            }
            self.add(&corners, (y, y + 1.0), false);
        }
    }
}

/// Whether a block is a whole cube you can see through (ice, glass, slime...): water does not fill it.
fn whole_clear(id: u16) -> bool {
    let Some(name) = world::block_name(id) else { return false };
    let base = name.split(['#', '@']).next().unwrap_or(&name);
    let base = base.trim_start_matches("minecraft:");
    matches!(base, "ice" | "frosted_ice" | "glass" | "tinted_glass" | "slime_block" | "honey_block") || base.ends_with("_stained_glass")
}

/// Makes a chunk's mesh: the faces of its blocks that touch air (or see-through blocks of
/// another kind), each corner with its light and how tucked in among blocks it is. `near` are
/// the chunks to the west, east, north and south, for the faces at its edges (a chunk not read
/// yet counts as air there, but as dark as it is within this one's edge; for one not saved see [`no_blocks`]).
fn mesh(cx: i32, cz: i32, me: &Blocks, near: &[Option<Arc<Blocks>>; 4], atlas: &Mutex<Atlas>, known: &mut Known) -> MeshData {
    known.pictures.next_chunk();
    known.learn(me, atlas);
    let Known { infos, pictures, cells, light, solid: list, spare } = known;
    cells.fill(me, near, infos);
    let lit_at = std::time::Instant::now();
    light.fill(me, near, infos);
    profile(2, lit_at);
    let (infos, cells, grid) = (&*infos, &*cells, &*light);
    let info = |id: u16| infos.get(id);
    let at = |x: i32, y: i32, z: i32| cells.id(x, y, z);
    let solid = |x: i32, y: i32, z: i32| cells.solid(x, y, z);
    // The signs among its block entities, for the words on them.
    let signs: HashMap<_, _> = me.extras.iter().filter(|(_, e)| e.as_compound().is_some_and(crate::rich_text::is_sign)).collect();
    // How near the start of the world corners are told apart as exactly as they are here (see [`Stamp::lit`]).
    let exact = cx.unsigned_abs().max(cz.unsigned_abs()) < (1 << 15) - 1;
    let mut m = Mesher { atlas, pictures, out: MeshData::new(), spot: [0; 3], surface: false, mixed: false };
    list.clear();
    m.out.solid = std::mem::take(list);
    for sy in me.min_section..me.end_section() {
        if me.section(sy).is_none() {
            continue;
        }
        // Its blocks with something to show, row by row.
        let shown = (0..256).flat_map(|row| {
            let (ly, lz) = (row / 16, row % 16);
            let mut left = cells.showing(cells.place(0, sy * 16 + ly, lz));
            std::iter::from_fn(move || {
                let lx = (left.trailing_zeros() / 8) as i32;
                left &= left.wrapping_sub(1);
                (lx < 16).then_some((lx, ly, lz))
            })
        });
        for (lx, ly, lz) in shown {
            let y = sy * 16 + ly;
            let (c, lit) = (cells.place(lx, y, lz), grid.place(lx, y, lz));
            let id = cells.ids[c];
            let inf = infos.get(id);
            let (wx, wy, wz) = ((cx * 16 + lx) as f32, y as f32, (cz * 16 + lz) as f32);
            m.spot = [lx, y, lz].map(|v| v as i16);
            // (The brighter of what comes to a cell and what the block itself gives.)
            let shine = |(sky, lamp): (u8, u8)| (sky * 17, lamp.max(inf.glow) * 17);
            // The light a face gets is that of the cell it faces; each corner is darkened the
            // more it is tucked in among the blocks around it (the game's smooth shading).
            let corner = |k: usize, p: [f32; 3]| corner_at(k, [p[0] - (cx * 16) as f32 - lx as f32, p[1] - wy, p[2] - (cz * 16) as f32 - lz as f32]);
            let corner_light = |k: usize, p: [f32; 3]| -> [u8; 3] {
                let (sky, lamp) = shine(grid.held(step(lit, LIGHT_STEPS[k])));
                [sky, lamp, OPEN[cells.around(c, k)][corner(k, p)]]
            };
            let (sky, lamp) = shine(grid.held(lit));
            let own = [sky, lamp, 255];
            // A liquid's faces take the brighter light of its own cell and the one above it (its underside: of the one
            // below and its own), not shaded in the corners: as the game lights them.
            let liquid_light = |k: usize, _: [f32; 3]| -> [u8; 3] {
                let low = if k == 1 { lit - LIGHT_LAYER } else { lit };
                let (a, b) = (grid.held(low), grid.held(low + LIGHT_LAYER));
                let (sky, lamp) = shine((a.0.max(b.0), a.1.max(b.1)));
                [sky, lamp, 255]
            };
            let beside = || NORMALS.map(|d| *info(at(lx + d[0], y + d[1], lz + d[2])));
            // The words on a sign (the board comes from its model below).
            if let Some(extra) = signs.get(&(lx as u8, y, lz as u8)) {
                let name = world::block_name(id).unwrap_or_default();
                let base = name.split(['#', '@']).next().unwrap_or(&name);
                let props = world::block_props(id);
                for q in crate::entities::sign_text(base, props.as_deref().unwrap_or(""), extra) {
                    let Some((s, _)) = m.file_slot(&q.tex) else { continue };
                    let uvs = q.uv.map(|[u, v]| egui::pos2(s.uv.min.x + u * s.uv.width(), s.uv.min.y + v * s.uv.height()));
                    let p = q.pos.map(|c| [wx + c[0], wy + c[1], wz + c[2]]);
                    // (Letters have clear pixels round them: blended, not cut out.)
                    m.quad_uvs(p, uvs, q.tint, 1.0, true, [own; 4]);
                }
            }
            // Drawn in code as the game does (chests, banners, heads...), lit by its own cell.
            if inf.entity {
                let name = world::block_name(id).unwrap_or_default();
                let base = name.split(['#', '@']).next().unwrap_or(&name);
                let props = world::block_props(id);
                let extra = me.extras.get(&(lx as u8, y, lz as u8));
                if let Some(quads) = crate::entities::block_entity(base, props.as_deref().unwrap_or(""), extra.map(|e| e.as_ref())) {
                    for q in quads {
                        let Some((s, see_through)) = m.file_slot(&q.tex) else { continue };
                        let uvs = q.uv.map(|[u, v]| egui::pos2(s.uv.min.x + u * s.uv.width(), s.uv.min.y + v * s.uv.height()));
                        let p = q.pos.map(|c| [wx + c[0], wy + c[1], wz + c[2]]);
                        m.quad_uvs(p, uvs, q.tint.map(|c| c * q.shade), 1.0, see_through, [own; 4]);
                    }
                }
                if inf.wet {
                    m.water_box([wx, wy, wz], inf, beside(), &liquid_light);
                }
                continue;
            }
            // The game's own model for the block's state.
            if let Some(cm) = inf.model.then(|| m.pictures.model_of(atlas, id)).flatten() {
                // The sides (a bit each) its faces are hidden on: against a whole block (or its own kind of see-through block).
                let hidden = (0..6).fold(0u8, |all, k| {
                    let n = step(c, CELL_STEPS[k]);
                    let hides = cells.bits[n] & SOLID != 0 || inf.group != 0 && {
                        let n = info(cells.ids[n]);
                        // (Its underside against water is left out as well: the water's own face is, so no two layers share the plane.)
                        n.group == inf.group || (inf.group > 1 && k == 1 && (n.group == 1 || n.wet))
                    };
                    all | u8::from(hides) << k
                });
                let alt = cm.baked.pick_index(cx * 16 + lx, y, cz * 16 + lz);
                for f in cm.faces[alt].iter().filter(|f| f.hidden_by & hidden == 0) {
                    // On the block's side: the light beyond it (shaded in the corners where
                    // the model is); inside the block: its own.
                    let (from, open) = match f.lit {
                        Lit::Own => (lit, [255; 4]),
                        Lit::Beside(k) => (step(lit, LIGHT_STEPS[k]), [255; 4]),
                        Lit::Corners(k, corners) => {
                            let open = &OPEN[cells.around(c, k)];
                            let there = || f.corners.map(|v| corner(k, [wx + v.pos[0], wy + v.pos[1], wz + v.pos[2]]));
                            (step(lit, LIGHT_STEPS[k]), corners.filter(|_| exact).unwrap_or_else(there).map(|n| open[n]))
                        }
                    };
                    m.stamp(f, [wx, wy, wz], shine(grid.held(from)), open);
                }
                // Waterlogged: water around it, where no water or whole block is beside. (Not inside a whole
                // see-through block, ice or glass: it cannot hold water, and a water box in it would lie on the
                // same planes as its own faces, two see-through layers blending in whatever order.)
                if inf.wet && !cm.clear {
                    m.water_box([wx, wy, wz], inf, beside(), &liquid_light);
                }
                continue;
            }
            match inf.shape {
                Shape::Liquid { water } => {
                    // The height of the same liquid in a cell (full with more of it above), or
                    // `None` for anything else.
                    let level = |x: i32, y: i32, z: i32| -> Option<f32> {
                        let n = at(x, y, z);
                        if water && info(n).wet {
                            return Some(if info(at(x, y + 1, z)).group == inf.group { 1.0 } else { 0.875 });
                        }
                        if info(n).group != inf.group {
                            return None;
                        }
                        if info(at(x, y + 1, z)).group == inf.group {
                            return Some(1.0);
                        }
                        Some(info(n).level)
                    };
                    let full = info(at(lx, y + 1, lz)).group == inf.group;
                    // Each top corner: the mean height of the liquid in the four cells meeting
                    // there (full where any has the liquid above it), so neighbors join in one
                    // sloping surface. Corners in order: north-west, north-east, south-east,
                    // south-west.
                    let corner = |i: i32, j: i32| -> f32 {
                        if full {
                            return 1.0;
                        }
                        let (mut sum, mut n) = (0.0, 0.0);
                        for (dx, dz) in [(i - 1, j - 1), (i, j - 1), (i - 1, j), (i, j)] {
                            if info(at(lx + dx, y + 1, lz + dz)).group == inf.group {
                                return 1.0;
                            }
                            if let Some(h) = level(lx + dx, y, lz + dz) {
                                sum += h;
                                n += 1.0;
                            }
                        }
                        if n > 0.0 { sum / n } else { 0.875 }
                    };
                    let hs = [corner(0, 0), corner(1, 0), corner(1, 1), corner(0, 1)];
                    // Seagrass and kelp stand in the water, upright.
                    if inf.sea_plant {
                        // Tall seagrass is two blocks, each with a picture of its own.
                        let upper = inf.lies == Some(true);
                        let half = inf.tall.then_some(if upper { "block/tall_seagrass_top.png" } else { "block/tall_seagrass_bottom.png" });
                        let pic = half.and_then(|f| m.file_slot(f)).map(|(s, _)| s).or_else(|| m.slot(id, Face::Side));
                        if let Some(p) = pic {
                            m.cross([wx, wy, wz], p, own, Some(upper));
                        }
                    }
                    let id = if inf.sea_plant { water_id() } else { id };
                    let mut show = [false; 6];
                    for (k, d) in NORMALS.iter().enumerate() {
                        let n = info(at(lx + d[0], y + d[1], lz + d[2]));
                        // (Against see-through blocks of another kind, ice and glass, it is left to them: two see-through layers on one plane blend in whatever order they were made.)
                        let same = n.group == inf.group || (water && n.wet) || (n.group > 1 && !n.solid);
                        // Behind a whole block, or a face of the neighbor's own on the shared edge as high as the liquid (a
                        // door's, the back of stairs, a path's side): it would fight that face, or lie over it as a darker
                        // patch seen through the surface.
                        let high = [1.0, 1.0, hs[0].max(hs[1]), hs[2].max(hs[3]), hs[0].max(hs[3]), hs[1].max(hs[2])][k];
                        let hidden = n.solid || f32::from(n.fills[k ^ 1]) >= high * 16.0 - 0.01;
                        show[k] = !same && (!hidden || (k == 0 && hs.iter().any(|&h| h < 1.0)));
                    }
                    if show == [false; 6] {
                        continue;
                    }
                    let Some(s) = m.slot(id, Face::Top) else { continue };
                    // Water as see-through as its own picture makes it (as the game draws it:
                    // the blue shows, and what lies under shallow water).
                    let alpha = 1.0;
                    let (x0, x1, y0, z0, z1) = (wx, wx + 1.0, wy, wz, wz + 1.0);
                    let [nw, ne, se, sw] = hs.map(|h| wy + h);
                    let faces: [([[f32; 3]; 4], f32); 6] = [
                        ([[x0, nw, z0], [x1, ne, z0], [x1, se, z1], [x0, sw, z1]], 1.0),
                        ([[x0, y0, z1], [x1, y0, z1], [x1, y0, z0], [x0, y0, z0]], 1.0),
                        ([[x1, ne, z0], [x0, nw, z0], [x0, y0, z0], [x1, y0, z0]], hs[0].max(hs[1])),
                        ([[x0, sw, z1], [x1, se, z1], [x1, y0, z1], [x0, y0, z1]], hs[2].max(hs[3])),
                        ([[x0, nw, z0], [x0, sw, z1], [x0, y0, z1], [x0, y0, z0]], hs[0].max(hs[3])),
                        ([[x1, se, z1], [x1, ne, z0], [x1, y0, z0], [x1, y0, z1]], hs[1].max(hs[2])),
                    ];
                    // Which way the liquid runs on top: down the slope of its surface. The
                    // flowing picture moves down itself as it plays, so it is turned to point
                    // that way (a little of its middle taken when turned at a slant, so it
                    // stays inside its own picture).
                    let (sx, sz) = ((hs[1] + hs[2]) - (hs[0] + hs[3]), (hs[2] + hs[3]) - (hs[0] + hs[1]));
                    let top_uvs = (sx.abs() + sz.abs() > 0.01).then(|| {
                        let len = (sx * sx + sz * sz).sqrt();
                        let (fx, fz) = (-sx / len, -sz / len);
                        let k = 1.0 / (fx.abs() + fz.abs());
                        [(-0.5f32, -0.5f32), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(ox, oz)| {
                            let (u, v) = ((ox * fz - oz * fx) * k, (ox * fx + oz * fz) * k);
                            s.uv.min + egui::vec2((0.5 + u) * s.uv.width(), (0.5 + v) * s.uv.height())
                        })
                    });
                    for (k, (mut p, tall)) in faces.into_iter().enumerate() {
                        if !show[k] {
                            continue;
                        }
                        // Against a part-block (a door's top, a stair's step) the water's face is moved a hair
                        // into its own cell, so it does not fight the block's own face on the same plane.
                        let d = NORMALS[k];
                        let n = info(at(lx + d[0], y + d[1], lz + d[2]));
                        if n.model || n.entity {
                            for c in p.iter_mut() {
                                for a in 0..3 {
                                    c[a] -= d[a] as f32 * 0.002;
                                }
                            }
                        }
                        let lights = [liquid_light(k, p[0]); 4];
                        m.surface = k == 0;
                        if let (0, Some(uvs)) = (k, top_uvs) {
                            m.quad_uvs(p, uvs, s.tint.map(|c| c * SHADE[k]), alpha, water, lights);
                        } else {
                            let uv = if k < 2 { s.uv } else { s.part(0.0, 1.0, 1.0 - tall.min(1.0), 1.0) };
                            m.quad(p, uv, s.tint.map(|c| c * SHADE[k]), alpha, water, lights);
                        }
                        m.surface = false;
                    }
                }
                Shape::Cube(_) => {
                    let liquid = matches!(inf.shape, Shape::Liquid { .. });
                    let water = matches!(inf.shape, Shape::Liquid { water: true });
                    // How tall: a partial block its own height; a liquid its level, or full
                    // with more of it above.
                    let h = match inf.shape {
                        Shape::Cube(h) => h,
                        _ if info(at(lx, y + 1, lz)).group == inf.group => 1.0,
                        _ => inf.level,
                    };
                    let mut show = [false; 6];
                    for (k, d) in NORMALS.iter().enumerate() {
                        let n = info(at(lx + d[0], y + d[1], lz + d[2]));
                        let same = inf.group != 0 && n.group == inf.group;
                        // A lower top (a slab, a liquid's surface) is always seen.
                        show[k] = (k == 0 && h < 1.0 && !same) || !(n.solid || same);
                    }
                    if show == [false; 6] {
                        continue;
                    }
                    let (top, side) = if liquid { (m.slot(id, Face::Top), m.slot(id, Face::Top)) } else { (m.slot(id, Face::Top), m.slot(id, Face::Side)) };
                    let bottom = if inf.dirt_bottom { m.slot(id, Face::Under) } else { top };
                    // A log lying down shows its ends at its two ends, its bark elsewhere.
                    let (end, bark) = if inf.axis != 0 { (m.slot(inf.ends, Face::Top), m.slot(inf.ends, Face::Side)) } else { (top, side) };
                    let mut pics = match inf.axis {
                        1 => [bark, bark, bark, bark, end, end],
                        2 => [bark, bark, end, end, bark, bark],
                        _ => [top, bottom, side, side, side, side],
                    };
                    // A block with no picture found (a name the pack does not know) is still
                    // drawn, plain in its map color: left out, it would leave a hole in the land
                    // (its neighbors' faces toward it are hidden).
                    if pics.iter().any(Option::is_none) {
                        let flat = world::block_name(id).map_or([128; 3], |n| world::surface_color(&n));
                        let plain = Slot { uv: Atlas::white(), tint: flat.map(|c| c as f32 / 255.0) };
                        for p in &mut pics {
                            p.get_or_insert(plain);
                        }
                    }
                    let alpha = if water { 0.72 } else { 1.0 };
                    m.boxed([wx, wy, wz], [wx + 1.0, wy + h, wz + 1.0], show, pics, alpha, water, &corner_light);
                    if !liquid {
                        if let Some(fire) = m.slot(id, Face::Extra) {
                            m.cross([wx, wy + h, wz], fire, [255, 255, 255], None);
                        }
                    }
                }
                Shape::Cross if inf.drip => {
                    // A stack of dripstone tapers from its thick base where it hangs (or stands)
                    // to its tip: which way it points, and how far along this one is, from the
                    // stack around it.
                    let is_drip = |y: i32| info(at(lx, y, lz)).drip;
                    let (mut top, mut bottom) = (y, y);
                    while is_drip(top + 1) {
                        top += 1;
                    }
                    while is_drip(bottom - 1) {
                        bottom -= 1;
                    }
                    let hung = solid(lx, top + 1, lz);
                    let stood = solid(lx, bottom - 1, lz);
                    let down = hung && !stood;
                    // From the tip (0) toward the base, and the stack's length.
                    let (from_tip, len) = (if down { y - bottom } else { top - y }, top - bottom + 1);
                    let part = match from_tip {
                        0 => "tip",
                        1 => "frustum",
                        k if k == len - 1 => "base",
                        _ => "middle",
                    };
                    let file = format!("block/pointed_dripstone_{}_{part}.png", if down { "down" } else { "up" });
                    let s = m.file_slot(&file).map(|(s, _)| s).or_else(|| m.slot(id, Face::Side));
                    if let Some(s) = s {
                        m.cross([wx, wy, wz], s, own, None);
                    }
                }
                Shape::Cross => {
                    if let Some(s) = m.slot(id, Face::Side) {
                        m.cross([wx, wy, wz], s, own, inf.lies);
                    }
                }
                Shape::Post(w, h) => {
                    let pics = [m.slot(id, Face::Top), None, m.slot(id, Face::Side), m.slot(id, Face::Side), m.slot(id, Face::Side), m.slot(id, Face::Side)];
                    m.boxed([wx + 0.5 - w, wy, wz + 0.5 - w], [wx + 0.5 + w, wy + h, wz + 0.5 + w], [true, false, true, true, true, true], pics, 1.0, false, &|_, _| own);
                }
                Shape::Decal => {
                    if let Some(s) = m.slot(id, Face::Top) {
                        let y = wy + 0.03;
                        m.quad([[wx, y, wz], [wx + 1.0, y, wz], [wx + 1.0, y, wz + 1.0], [wx, y, wz + 1.0]], s.uv, s.tint, 1.0, false, [own; 4]);
                    }
                }
                Shape::Air => {}
            }
        }
    }
    // Its entities (item frames, armor stands, items on the ground, paintings), lit by the
    // light where each is.
    let origin = corner_of((cx, cz));
    // (With the riders, which are saved inside their mounts, each drawn standing on its own.)
    for e in with_riders(&me.entities).iter() {
        let Some((quads, at)) = crate::entities::entity(e, origin) else { continue };
        // (One saved far out of its chunk, in a damaged world, is lit as the chunk's side is.)
        let (lx, ly, lz) = ((at[0].floor() as i32).saturating_sub(cx * 16), at[1].floor() as i32, (at[2].floor() as i32).saturating_sub(cz * 16));
        let (sky, lamp) = grid.at(lx, ly, lz);
        let light = [sky * 17, lamp * 17, 255];
        let slots: Vec<_> = quads.iter().map(|q| m.file_slot(&q.tex)).collect();
        let (solid, clear) = entity_corners(&quads, &slots, origin, light);
        for v in solid.iter().chain(&clear) {
            m.out.lo = m.out.lo.min(v.pos[1]);
            m.out.hi = m.out.hi.max(v.pos[1]);
        }
        if turns(e) {
            m.out.parts.push(EntPart { e: e.clone(), solid: (m.out.solid.len(), solid.len()), clear: (m.out.water.len(), clear.len()), light, slots });
        }
        m.mixed |= !clear.is_empty();
        m.out.spots.extend(spots_of(&clear, origin));
        m.out.solid.extend(solid);
        m.out.water.extend(clear);
    }
    if !m.mixed {
        m.out.spots = Vec::new();
    }
    // (Made in a list kept from chunk to chunk, and given out in one of its own size: grown step by step, each mesh's was
    // copied a dozen times, and held twice the room while it waited to be sent.)
    let mut made = m.out;
    *list = std::mem::take(&mut made.solid);
    made.solid = spare.copy(list);
    made
}

/// Whether an entity faces the way its saved `Rotation` says (a mob, a player, an armor stand...), so it can be turned:
/// not what hangs on a wall, lies on the ground or looks the same from every side.
pub fn turns(e: &mctk_nbt::Tag) -> bool {
    has_front(e.get("id").and_then(mctk_nbt::Tag::as_str).unwrap_or(""))
}

/// [`turns`] for a kind of entity (its Java id).
pub fn has_front(id: &str) -> bool {
    !matches!(
        id.trim_start_matches("minecraft:"),
        "item" | "item_frame" | "glow_item_frame" | "painting" | "leash_knot" | "experience_orb" | "area_effect_cloud" | "falling_block" | "tnt" | "end_crystal" | "marker" | "interaction" | "text_display" | "item_display" | "block_display"
    )
}

/// Whether two of these are the same entity, whatever way it faces or was changed: its kind, its place and its own number.
/// (A chunk read again gives every entity in it anew.)
pub fn same_one(a: &mctk_nbt::Tag, b: &mctk_nbt::Tag) -> bool {
    ["id", "Pos", "UUID", "UUIDMost", "UUIDLeast", "UniqueID", "MctkPlayer", "MctkPath"].iter().all(|k| a.get(k) == b.get(k))
}

// ---------------------------------------------------------------------------------------------
// The low-detail land further out
// ---------------------------------------------------------------------------------------------

/// Chunks across a low-detail tile, how far out (in chunks) low-detail land is drawn, and the
/// blocks across one of its cells.
pub const LOD_TILE: i32 = 4;
/// Levels of the block texture: 16 pixels a picture down to 1.
const MIPS: u32 = 5;
pub const LOD_REACH: i32 = 64;
/// The low-detail water's color, and how much of what is under it it hides: as the real water looks from afar (its gray picture
/// in the game's blue, half see-through), so the two meet without a seam.
const WATER: ([u8; 3], u8) = ([44, 82, 158], 128);

/// The blocks across a low-detail cell at a distance (in chunks) past the real blocks' edge:
/// single blocks next to them, coarser further out.
fn lod_cell(past: f32) -> usize {
    if past < 4.0 {
        1
    } else if past < 12.0 {
        2
    } else if past < 28.0 {
        4
    } else {
        8
    }
}

/// How far out the low-detail land goes (in chunks) around blocks that reach `radius` chunks out.
fn lod_reach(radius: i32) -> i32 {
    LOD_REACH.max(radius + 48)
}

/// The low-detail tile a chunk is in, and its place in it.
fn tile_of(chunk: Key) -> (Key, usize) {
    let place = chunk.1.rem_euclid(LOD_TILE) * LOD_TILE + chunk.0.rem_euclid(LOD_TILE);
    ((chunk.0.div_euclid(LOD_TILE), chunk.1.div_euclid(LOD_TILE)), place as usize)
}

/// The chunk at a place in a low-detail tile.
fn chunk_in(tile: Key, place: usize) -> Key {
    let place = place as i32;
    (tile.0 * LOD_TILE + place % LOD_TILE, tile.1 * LOD_TILE + place / LOD_TILE)
}

/// One of the chunks beside a low-detail tile: `LOD_TILE` along each of its sides, these in the order of [`BESIDE`].
fn beside_tile(tile: Key, i: usize) -> Key {
    let ((x, z), along) = (chunk_in(tile, 0), i as i32 % LOD_TILE);
    match BESIDE[i / LOD_TILE as usize] {
        (0, dz) => (x + along, if dz < 0 { z - 1 } else { z + LOD_TILE }),
        (dx, _) => (if dx < 0 { x - 1 } else { x + LOD_TILE }, z + along),
    }
}

/// The chunk at the middle of a low-detail tile.
fn mid_chunk(tile: Key) -> Key {
    (tile.0 * LOD_TILE + LOD_TILE / 2, tile.1 * LOD_TILE + LOD_TILE / 2)
}

/// How far the middle of a low-detail tile is from a chunk (in chunks).
fn tile_off(tile: Key, from: Key) -> f32 {
    let mid = mid_chunk(tile);
    let (x, z) = ((mid.0 - from.0) as f32, (mid.1 - from.1) as f32);
    (x * x + z * z).sqrt()
}

/// Whether a low-detail tile `off` chunks away is wanted: in reach, and not wholly inside the circle of the real blocks.
fn tile_wanted(off: f32, radius: i32) -> bool {
    off + LOD_TILE as f32 * 0.75 >= radius as f32 && off <= lod_reach(radius) as f32
}

/// One run of blocks up a low-detail column, from `lo` up to (not including) `hi`: its color, and whether it is water. One that
/// is only cut off at `lo`, with more ground under it, has its `foot` further down: where that ends, or [`FURTHER`] blocks down
/// (`i16::MIN` for water, which goes on down to the ground).
#[derive(Clone, Copy, PartialEq)]
struct Run {
    lo: i16,
    hi: i16,
    foot: i16,
    rgb: [u8; 3],
    water: bool,
    /// Ground further down than its column shows by itself, under a gap (a cave's mouth or a window in a high wall): seen only
    /// from where the land beside it is lower.
    under: bool,
}

/// How high the ground of a column goes without a gap from where it is cut off: under trees and what else hangs over it.
fn ground_of(runs: &[Run]) -> i16 {
    let mut top = i16::MIN;
    for r in runs.iter().filter(|r| !r.under) {
        if r.water || top > i16::MIN && r.lo != top {
            break;
        }
        top = r.hi;
    }
    top
}

/// How high the water goes that stands on a column's ground. (The block a waterfall falls from hangs over a gap: the cliff
/// behind the fall was as dark as at the bottom of a sea.)
fn sea_of(runs: &[Run]) -> Option<i16> {
    let stands = |i: usize| runs[i].foot == i16::MIN || i > 0 && runs[i - 1].hi == runs[i].lo;
    (0..runs.len()).rev().find(|&i| runs[i].water && stands(i)).map(|i| runs[i].hi)
}

/// The low-detail land's chunks in a tile, and those beside one (see [`beside_tile`]).
const TILE_CHUNKS: usize = (LOD_TILE * LOD_TILE) as usize;
const TILE_BESIDE: usize = 4 * LOD_TILE as usize;

/// How far under the lowest land around it a column of the low-detail land goes on, and how much lower than it the land beside
/// its chunk is taken to be (which is not looked at).
const UNDER: i32 = 3;
const CLIFF: i32 = 16;
/// How much further down its sides go, if its ground does, where the ground beside them is not known: at the edge of its tile,
/// and beside a hollow under other ground. (Else they go down to that ground. For its columns at the edge see [`Land::deep`].)
const FURTHER: i32 = 32;

/// How high a gap is at least that is no cave in the ground, but the open under a roof (the Nether's) or under floating land.
const CAVERN: i32 = 16;

/// In place of how many blocks a run of a [`Land`] has: one, in the color of the plant on it.
const GROWN: u16 = 1 << 15;

/// A chunk boiled down for the low-detail land (after the way Distant Horizons keeps distant land): its columns, each from the
/// highest block that shows down to just below where the land around can be seen from (through water too). One is good for
/// cells of every size: read anew for each of them, a chunk was read three or four times as the view came nearer and moved
/// away again.
struct Land {
    /// Where it begins, and its lowest block of ground (`i16::MAX` where it has none). That is often higher: many chunks are
    /// saved with a section under the world that has only light in it.
    low: i32,
    bottom: i16,
    /// The highest block that shows in each column (one below its lowest where none does).
    tops: [i16; 256],
    /// The column that stands for each cell of 2 blocks, then of 4, then of 8 (cells z-major).
    picks: [u8; 84],
    /// Each column's blocks from the top down are `runs[starts[c]..starts[c + 1]]`: a block, and how many that look the same
    /// (or are left out, see [`lod_kind`]) follow one another. One of ground with something growing on it under water is that
    /// plant and [`GROWN`]. What follows further down (see [`Land::deep`]) is only told apart as ground (in the look of its
    /// highest block) and gaps: up to the first gap, and in a column at the chunk's edge under it too.
    starts: [u16; 257],
    runs: Box<[(u16, u16)]>,
}

/// A chunk's cells of one size: the runs of each (bottom up) are `runs[starts[i]..starts[i + 1]]`, cells z-major.
struct LodCells {
    starts: Vec<u32>,
    runs: Vec<Run>,
    /// How high the ground goes in each without a gap from where it is cut off, where it goes on under that for as far as is
    /// known: what is lower beside it is hidden. (`i16::MIN` where it is not.)
    hides: Vec<i16>,
    /// How far down the sides of each go where there is nothing beside it: where it goes on under what is known of it, as far as
    /// any ground in the chunk. (Also over a cave, but see [`CAVERN`].)
    feet: Vec<i16>,
}

impl LodCells {
    fn at(&self, i: usize) -> &[Run] {
        &self.runs[self.starts[i] as usize..self.starts[i + 1] as usize]
    }
}

impl Land {
    fn new(b: &Blocks) -> Self {
        let (surface, ground) = (highest_of(b, |id| lod_kind(id).is_some()), highest_of(b, is_bed));
        let bottom = b.sections.iter().zip(b.min_section..).find_map(|(section, sy)| {
            let section = section.as_ref().filter(|s| has_ground(s))?;
            (0..4096).find(|&i| is_ground(section.get(i))).map(|i| (sy * 16 + (i / 256) as i32) as i16)
        });
        let mut land = Land { low: b.min_section * 16, bottom: bottom.unwrap_or(i16::MAX), tops: surface.map(|y| y as i16), picks: [0; 84], starts: [0; 257], runs: Box::default() };
        // How far down each column is wanted, for all the cells it stands for, and whether one of them is at the chunk's edge.
        let mut floors: [(i32, bool); 256] = std::array::from_fn(|c| land.floor(&ground, c, 1));
        let mut in_cell = Vec::with_capacity(64);
        let mut n = 0;
        for cell in [2usize, 4, 8] {
            for (z0, x0) in (0..16).step_by(cell).flat_map(|z| (0..16).step_by(cell).map(move |x| (z, x))) {
                // The column of middle height stands for the cell (not an average: the land keeps
                // whole-block steps and real colors).
                in_cell.clear();
                in_cell.extend((0..cell * cell).map(|i| (x0 + i % cell, z0 + i / cell)).map(|(x, z)| (surface[z * 16 + x], x, z)));
                let (_, &mut (_, x, z), _) = in_cell.select_nth_unstable(cell * cell / 2);
                let c = z * 16 + x;
                land.picks[n] = c as u8;
                let (floor, edge) = land.floor(&ground, c, cell);
                floors[c] = (floors[c].0.min(floor), floors[c].1 || edge);
                n += 1;
            }
        }
        let mut runs: Vec<(u16, u16)> = Vec::with_capacity(1024);
        let lowest = lowest(&ground);
        // Of the sections under the floors, which blocks are ground.
        let mut solids: Vec<Option<[u16; 256]>> = vec![None; b.sections.len()];
        for c in 0..256 {
            let first = runs.len();
            land.starts[c] = first as u16;
            let (mut look, mut above) = (None, 0);
            let (floor, edge) = floors[c];
            // (With the block under it, which says whether it goes on there.)
            let end = (floor - 1).max(land.low);
            for y in (end..=surface[c]).rev() {
                let id = b.get(c % 16, y, c / 16);
                // (More of the same, as most of it is.)
                if let (true, true, Some(run)) = (id == above, look.is_some(), runs.last_mut()) {
                    run.1 += 1;
                    continue;
                }
                let (kind, _, bed) = look_of(id);
                if let (true, Some(run)) = (look == Some((kind, bed)), runs.last_mut()) {
                    run.1 += 1;
                } else if runs.len() - first >= 255 {
                    // (So many come in no real land: what is lower is left out.)
                    look = None;
                    break;
                } else if is_ground(id) && grown_color(above).is_some() {
                    runs.push((above, GROWN));
                    look = None;
                } else {
                    runs.push((id, 1));
                    look = Some((kind, bed));
                }
                above = id;
            }
            let mut solid = look.map(|(kind, _)| matches!(kind, Some((_, false))));
            if !edge && solid != Some(true) {
                continue;
            }
            let (deep, mut y) = (land.deep(floor, edge, lowest), end);
            while y > deep {
                // (The block under `y`, its section, and how many of that are at its height or lower.)
                let (s, left) = (((y - 1 - land.low) / 16) as usize, (y - 1 - land.low) % 16 + 1);
                let column = solids[s].get_or_insert_with(|| solid_in(b.sections[s].as_ref()))[c] << (16 - left);
                let is = column.leading_ones() > 0;
                let same = column.leading_ones().max(column.leading_zeros()) as i32;
                let many = same.min(left).min(y - deep) as u16;
                let full = runs.len() - first >= 255;
                match runs.last_mut() {
                    Some(run) if solid == Some(is) => run.1 += many,
                    _ if !edge || full => break,
                    _ => {
                        solid = Some(is);
                        runs.push((if is { b.get(c % 16, y - 1, c / 16) } else { 0 }, many));
                    }
                }
                y -= i32::from(many);
            }
        }
        land.starts[256] = runs.len() as u16;
        land.runs = runs.into();
        land
    }

    /// How far down a column shows where it stands for a cell of this size: to a little below the lowest ground around (lower
    /// than that it is hidden by the land around, unless it is a cliff into the neighboring chunk: further there). `ground` is
    /// the highest block of each column that is no water and no ice. And whether it is such a cell, at the chunk's edge.
    fn floor(&self, ground: &[i32; 256], c: usize, cell: usize) -> (i32, bool) {
        let (own, x, z) = (ground[c], (c % 16) as i32, (c / 16) as i32);
        let around = BESIDE.map(|(dx, dz)| {
            let (x, z) = (x + dx * cell as i32, z + dz * cell as i32);
            ((0..16).contains(&x) && (0..16).contains(&z)).then(|| ground[(z * 16 + x) as usize])
        });
        let lowest = around.iter().map(|high| high.unwrap_or(own - CLIFF)).fold(own, i32::min);
        ((lowest - UNDER).max(self.low), around.contains(&None))
    }

    /// How far down what is under such a floor is known: [`FURTHER`], and at the chunk's edge (`edge`) at least to a little below
    /// its lowest ground, as the land beside it is hardly much lower. (A high wall just there ended in the air.)
    fn deep(&self, floor: i32, edge: bool, lowest: i32) -> i32 {
        let deep = floor - FURTHER;
        (if edge { deep.min(lowest - UNDER) } else { deep }).max(self.low)
    }

    /// Whether nothing in it shows. (The game keeps chunks it has only begun, with no blocks yet, around the land it has made.)
    fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    /// The highest block of each column that shows and is no water and no ice (one below its lowest where there is none).
    fn ground(&self) -> [i32; 256] {
        std::array::from_fn(|c| {
            let mut y = i32::from(self.tops[c]);
            for &(id, many) in &self.runs[usize::from(self.starts[c])..usize::from(self.starts[c + 1])] {
                if many == GROWN || is_bed(id) {
                    return y;
                }
                y -= i32::from(many);
            }
            self.low - 1
        })
    }

    /// Its cells of one size (1, 2, 4 or 8 blocks across).
    fn cells(&self, cell: usize) -> LodCells {
        let n = 16 / cell;
        let picks = match cell {
            2 => &self.picks[..64],
            4 => &self.picks[64..80],
            _ => &self.picks[80..],
        };
        let mut cells = LodCells { starts: Vec::with_capacity(n * n + 1), runs: Vec::with_capacity(n * n * 4), hides: Vec::with_capacity(n * n), feet: Vec::with_capacity(n * n) };
        let ground = self.ground();
        let lowest = lowest(&ground);
        for i in 0..n * n {
            let c = if cell == 1 { i } else { usize::from(picks[i]) };
            let (first, (floor, edge)) = (cells.runs.len(), self.floor(&ground, c, cell));
            let deep = self.deep(floor, edge, lowest);
            cells.starts.push(first as u32);
            let (mut hi, mut goes_on) = (i32::from(self.tops[c]) + 1, false);
            for &(id, many) in &self.runs[usize::from(self.starts[c])..usize::from(self.starts[c + 1])] {
                let (many, look) = if many == GROWN { (1, grown_color(id).map(|rgb| (rgb, false))) } else { (many, lod_kind(id)) };
                let lo = hi - i32::from(many);
                if let Some((rgb, water)) = look.filter(|_| hi > floor) {
                    let lo = lo.max(floor);
                    let foot = if water && lo == floor { i16::MIN } else { lo as i16 };
                    cells.runs.push(Run { lo: lo as i16, hi: hi as i16, foot, rgb, water, under: false });
                }
                if lo < floor {
                    // Under its floor what follows ground is one with it, whatever its color.
                    let (solid, foot) = (look.filter(|(_, water)| !water), lo.max(deep) as i16);
                    match (solid, cells.runs[first..].last_mut()) {
                        (Some(_), Some(r)) if !r.water && i32::from(r.foot) == hi.min(floor) => {
                            r.foot = foot;
                            r.lo = if r.under { foot } else { r.lo };
                        }
                        _ if !edge => break,
                        (Some((rgb, _)), _) => cells.runs.push(Run { lo: foot, hi: hi as i16, foot, rgb, water: false, under: true }),
                        _ => {}
                    }
                    if lo <= deep {
                        goes_on = solid.is_some();
                        break;
                    }
                }
                hi = lo;
            }
            let ends = |r: &Run| !goes_on && i32::from(r.foot) - deep >= CAVERN;
            let cut_off = |r: &Run| (r.under || i32::from(r.lo) <= floor) && deep > i32::from(self.bottom) && !ends(r);
            cells.feet.push(cells.runs[first..].last().map_or(0, |r| if cut_off(r) { self.bottom } else { r.foot }));
            // Bottom up.
            cells.runs[first..].reverse();
            let mut hides = i16::MIN;
            for r in cells.runs[first..].iter().filter(|_| goes_on) {
                if r.water || hides > i16::MIN && r.lo != hides {
                    break;
                }
                hides = r.hi;
            }
            cells.hides.push(hides);
        }
        cells.starts.push(cells.runs.len() as u32);
        cells
    }
}

/// How a block shows in the low-detail land: `None` where it is left out (air, plants, rails,
/// thin posts and the like, too small to see from afar; in water they are water), else its color and whether it is water.
fn lod_kind(id: u16) -> Option<([u8; 3], bool)> {
    look_of(id).0
}

/// The color a plant (or coral) in water gives the ground it grows on in the low-detail land: `None` for any other block.
fn grown_color(id: u16) -> Option<[u8; 3]> {
    look_of(id).1
}

/// How a block looks in the low-detail land: its [`lod_kind`] and [`grown_color`], and whether it [`is_bed`].
type Look = (Option<([u8; 3], bool)>, Option<[u8; 3]>, bool);

fn look_of(id: u16) -> Look {
    // (Air is most of what is asked about, and each worker keeps its own list: one shared under a lock had them all
    // waiting for each other.)
    if id == 0 {
        return (None, None, false);
    }
    thread_local! {
        static KINDS: std::cell::RefCell<Vec<Option<Look>>> = Default::default();
    }
    if let Some(k) = KINDS.with(|k| k.borrow().get(id as usize).copied().flatten()) {
        return k;
    }
    let made = world::block_name(id).map_or((None, None, false), |name| {
        let (info, coral) = (info_of(id), is_coral(&name));
        let water = Some((WATER.0, true));
        let kind = match info.shape {
            // (With the plants that grow in it. Falling water is a thin thing: what stands behind it was as dark as at the
            // bottom of a sea.)
            Shape::Liquid { water: true } => water.filter(|_| info.level < 1.0),
            _ if coral => water.filter(|_| info.wet),
            Shape::Air | Shape::Cross | Shape::Decal => water.filter(|_| info.wet),
            Shape::Post(w, _) if w < 0.3 => water.filter(|_| info.wet),
            Shape::Cube(h) if h < 0.4 => water.filter(|_| info.wet),
            // (The trunk of a tree is seen from the side: its bark, not its rings.)
            _ if name.ends_with("_log") || name.ends_with("_stem") => Some((world::surface_color(&format!("{name}#x")), false)),
            _ => Some((world::surface_color(&name), false)),
        };
        let grows = info.sea_plant || info.wet && (coral || matches!(info.shape, Shape::Cross));
        let bed = kind.is_some_and(|(_, water)| !water) && !matches!(&*name, "ice" | "packed_ice" | "blue_ice" | "frosted_ice" | "snow_block");
        (kind, grows.then(|| world::surface_color(&name)), bed)
    });
    KINDS.with(|k| {
        let mut k = k.borrow_mut();
        if k.len() <= id as usize {
            k.resize(id as usize + 1, None);
        }
        k[id as usize] = Some(made);
    });
    made
}

/// Whether a block shows in the low-detail land and is no water.
fn is_ground(id: u16) -> bool {
    lod_kind(id).is_some_and(|(_, water)| !water)
}

/// Whether it is that and no ice, nor the snow on that: ice lies on water, and the ground is further down (the sky was seen
/// under it).
fn is_bed(id: u16) -> bool {
    look_of(id).2
}

/// Whether a section has any block that [`is_ground`].
fn has_ground(section: &Section) -> bool {
    section.kinds().iter().any(|&id| is_ground(id))
}

/// Which blocks of each column of a section are ground (see [`is_ground`]): its lowest in the lowest bit. (To go down a column
/// block by block took most of the time a chunk of the far land needed.)
fn solid_in(section: Option<&Section>) -> [u16; 256] {
    let mut columns = [0u16; 256];
    match section {
        None => {}
        Some(Section::One(id)) => columns.fill(if is_ground(*id) { u16::MAX } else { 0 }),
        Some(Section::Small { kinds, at }) => {
            let mut solid = [0u16; 256];
            for (solid, &id) in solid.iter_mut().zip(kinds) {
                *solid = is_ground(id).into();
            }
            for (y, layer) in at.chunks_exact(256).enumerate() {
                for (column, &k) in columns.iter_mut().zip(layer) {
                    *column |= solid[usize::from(k)] << y;
                }
            }
        }
        Some(Section::Wide(ids)) => {
            for (i, &id) in ids.iter().enumerate() {
                columns[i % 256] |= u16::from(is_ground(id)) << (i / 256);
            }
        }
    }
    columns
}

/// The highest block in each column of a chunk that counts (one below its lowest where none does). Looked for a section at a
/// time from the top: most of them have nothing that counts, and are passed over whole.
fn highest_of(b: &Blocks, counts: impl Fn(u16) -> bool) -> [i32; 256] {
    let mut columns = Columns::new(b.min_section * 16);
    for (s, section) in b.sections.iter().enumerate().rev() {
        if columns.open.is_empty() {
            break;
        }
        if let Some(section) = section {
            columns.go_down(section, (b.min_section + s as i32) * 16, &counts);
        }
    }
    columns.highest
}

/// The lowest of a chunk's columns.
fn lowest(highest: &[i32; 256]) -> i32 {
    highest.iter().copied().fold(i32::MAX, i32::min)
}

/// The columns of a chunk, gone down from the top a section at a time, each till the first block that counts.
struct Columns {
    /// How high that is (one below the chunk's lowest where there was none so far).
    highest: [i32; 256],
    /// The columns where there was none so far.
    open: Vec<u8>,
}

impl Columns {
    fn new(bottom: i32) -> Self {
        Columns { highest: [bottom - 1; 256], open: (0..=255).collect() }
    }

    /// The lowest of them all.
    fn lowest(&self) -> i32 {
        lowest(&self.highest)
    }

    /// Goes on down through a section with its lowest blocks at `foot`.
    fn go_down(&mut self, section: &Section, foot: i32, counts: impl Fn(u16) -> bool) {
        let shows: Vec<bool> = section.kinds().iter().map(|&id| counts(id)).collect();
        if !shows.contains(&true) {
            return;
        }
        for ly in (0..16usize).rev() {
            self.open.retain(|&c| {
                let at = ly * 256 + usize::from(c);
                let kind = match section {
                    Section::One(_) => 0,
                    Section::Small { at: kinds, .. } => usize::from(kinds[at]),
                    // (Its list of kinds is that of its blocks.)
                    Section::Wide(_) => at,
                };
                if shows[kind] {
                    self.highest[usize::from(c)] = foot + ly as i32;
                }
                !shows[kind]
            });
        }
    }
}

/// What a block is to a camera that must not come into it.
#[derive(Clone, Copy, PartialEq)]
enum Stands {
    /// Nothing: air, and what is walked through or not drawn as a block.
    No,
    Leaves,
    /// Narrow, standing on the ground beneath it (a fence, a chain).
    Post,
    /// The ground, or water.
    Ground,
}

/// See [`Stands`] (worked out once for each number).
fn stands(id: u16) -> Stands {
    if id == 0 {
        return Stands::No;
    }
    thread_local! {
        static KINDS: std::cell::RefCell<Vec<Option<Stands>>> = Default::default();
    }
    if let Some(k) = KINDS.with(|k| k.borrow().get(id as usize).copied().flatten()) {
        return k;
    }
    let name = world::block_name(id).unwrap_or_default();
    let made = match info_of(id).shape {
        Shape::Liquid { .. } => Stands::Ground,
        Shape::Air => Stands::No,
        _ if crate::street_view::walked_through(&name) => Stands::No,
        _ if crate::street_view::leaves(&name) => Stands::Leaves,
        _ if matches!(form_of(&name), Form::Post(..)) => Stands::Post,
        _ => Stands::Ground,
    };
    KINDS.with(|k| {
        let mut k = k.borrow_mut();
        if k.len() <= id as usize {
            k.resize(id as usize + 1, None);
        }
        k[id as usize] = Some(made);
    });
    made
}

/// The highest block of each column of a chunk (z * 16 + x) that a camera must not come into: of the ground, of all that is
/// no leaves, and of all; one below the chunk's lowest where there is none. And the highest of the whole chunk.
struct Tops {
    ground: [i32; 256],
    solid: [i32; 256],
    any: [i32; 256],
    highest: i32,
}

impl Blocks {
    /// See [`Tops`]. (Worked out when a camera first comes near: of most chunks nobody asks.)
    fn tops(&self) -> &Tops {
        self.tops.get_or_init(|| {
            let any = highest_of(self, |id| stands(id) != Stands::No);
            Box::new(Tops {
                ground: highest_of(self, |id| stands(id) == Stands::Ground),
                solid: highest_of(self, |id| matches!(stands(id), Stands::Ground | Stands::Post)),
                highest: any.iter().copied().max().unwrap_or(0),
                any,
            })
        })
    }
}

/// What there is beside a cell of the low-detail land.
#[derive(Clone, Copy)]
enum Beside<'a> {
    /// A column: its runs (none where it is all air), and what it hides (see [`LodCells::hides`]).
    Column(&'a [Run], i16),
    /// A column of another tile: what is in it is not known.
    Unknown,
    /// No chunk is saved there, or one with nothing in it.
    Nothing,
}

impl<'a> Beside<'a> {
    fn runs(self) -> (&'a [Run], i16) {
        if let Beside::Column(runs, hides) = self { (runs, hides) } else { (&[], i16::MIN) }
    }
}

/// A low-detail tile's mesh, from its chunks (`LOD_TILE` x `LOD_TILE`, by place in the tile;
/// `None` where nothing is saved; `edge`: which of those beside the tile have nothing in them, see
/// [`World::edge_of`]): each cell's runs as boxes, with only the faces that can be
/// seen (tops, the undersides of overhangs and canopies, and sides where the next column does not
/// cover them), in each block's color, shaded by face as the game shades blocks, with a little
/// variation from block to block so wide land does not look painted. Water goes in see-through, and
/// what lies under it gets less light the deeper it is, as in the game (with none under it the sky shone through the sea).
/// The faces of one chunk after another, so each can be left out (see [`MeshData::ends`]).
fn lod_mesh(tile: Key, cell: usize, chunks: &[Option<Arc<Land>>; TILE_CHUNKS], edge: u16, known: &mut Known) -> MeshData {
    let mut out = MeshData::new();
    known.solid.clear();
    out.solid = std::mem::take(&mut known.solid);
    let white = { let c = Atlas::white().center(); uv16(c.x, c.y) };
    let per = 16 / cell;
    let n = LOD_TILE as usize * per;
    let cells = chunks.each_ref().map(|c| c.as_ref().filter(|c| !c.is_empty()).map(|c| c.cells(cell)));
    // (Asked for each cell five times.)
    let by = per.trailing_zeros();
    let at = |cx: i32, cz: i32| -> Beside {
        if cx < 0 || cz < 0 || cx >= n as i32 || cz >= n as i32 {
            let (side, along) = if cx < 0 { (0, cz) } else if cx >= n as i32 { (1, cz) } else if cz < 0 { (2, cx) } else { (3, cx) };
            return if edge >> (side * LOD_TILE as usize + (along as usize >> by)) & 1 == 0 { Beside::Unknown } else { Beside::Nothing };
        }
        let (cx, cz) = (cx as usize, cz as usize);
        let i = ((cz & (per - 1)) << by) + (cx & (per - 1));
        cells[(cz >> by) * LOD_TILE as usize + (cx >> by)].as_ref().map_or(Beside::Nothing, |c| Beside::Column(c.at(i), c.hides[i]))
    };
    let (x0, z0) = ((tile.0 * LOD_TILE * 16) as f32, (tile.1 * LOD_TILE * 16) as f32);
    let s = cell as f32;
    for place in 0..TILE_CHUNKS as i32 {
        // (`sea`: how high the water it lies under goes.)
        let mut quad = |p: [[f32; 3]; 4], rgb: [u8; 3], shade: f32, sky: u8, sea: Option<i16>, water: bool| {
            // A little lighter or darker block to block (the same each time it is built).
            let h = (p[0][0] as i32).wrapping_mul(73_856_093) ^ (p[0][1] as i32).wrapping_mul(19_349_663) ^ (p[0][2] as i32).wrapping_mul(83_492_791);
            let vary = 0.94 + (h.rem_euclid(1000) as f32 / 1000.0) * 0.12;
            let k = shade * if water { 1.0 } else { vary };
            let color = [(rgb[0] as f32 * k).min(255.0) as u8, (rgb[1] as f32 * k).min(255.0) as u8, (rgb[2] as f32 * k).min(255.0) as u8, if water { WATER.1 } else { 255 }];
            let list = if water { &mut out.water } else { &mut out.solid };
            for v in p {
                // (Each block of water takes one of the light's 15 steps.)
                let sky = sea.map_or(sky, |sea| (f32::from(sky) - (f32::from(sea) - v[1]).max(0.0) * 17.0) as u8);
                list.push(Vert { pos: v, uv: white, color, light: [sky, 0, 255, 0] });
                out.lo = out.lo.min(v[1]);
                out.hi = out.hi.max(v[1]);
            }
        };
        let (px, pz, per) = (place % LOD_TILE * per as i32, place / LOD_TILE * per as i32, per as i32);
        for (i, (cz, cx)) in (pz..pz + per).flat_map(|cz| (px..px + per).map(move |cx| (cz, cx))).enumerate() {
            let (col, own) = at(cx, cz).runs();
            if col.is_empty() {
                continue;
            }
            let beside = [(0i32, -1i32, SHADE[2]), (0, 1, SHADE[3]), (-1, 0, SHADE[4]), (1, 0, SHADE[5])].map(|(dx, dz, shade)| (dx, dz, shade, at(cx + dx, cz + dz)));
            // How high the land beside it is, where it has gaps that are seen only from lower land, and the lowest of these. (Most
            // are caves in the ground. At the edge of the tile only what is under them is drawn.)
            let (tops, lowest) = if col[0].under {
                let tops = beside.map(|(.., next)| ground_of(next.runs().0));
                (tops, tops.into_iter().zip(&beside).filter(|(_, b)| !matches!(b.3, Beside::Unknown)).map(|(top, _)| top).min().unwrap_or(i16::MAX))
            } else {
                ([i16::MIN; 4], i16::MIN)
            };
            let (xa, za) = (x0 + cx as f32 * s, z0 + cz as f32 * s);
            let (xb, zb) = (xa + s, za + s);
            for (j, r) in col.iter().enumerate() {
                let (y0, y1) = (r.foot as f32, r.hi as f32);
                let above = col.get(j + 1);
                let below = j.checked_sub(1).map(|b| col[b]);
                // (Water is only its surface, seen from above.)
                if r.water {
                    if above.is_none_or(|a| a.lo > r.hi) {
                        let y = y1 - 0.125;
                        quad([[xa, y, za], [xb, y, za], [xb, y, zb], [xa, y, zb]], r.rgb, 1.0, 255, None, true);
                    }
                    continue;
                }
                // The top, unless a solid block sits right on it.
                if above.is_none_or(|a| (a.foot > r.hi || a.water) && !(r.under && lowest >= if a.water { a.lo } else { a.foot })) {
                    let sea = above.filter(|a| a.water && a.foot <= r.hi).map(|a| a.hi);
                    quad([[xa, y1, za], [xb, y1, za], [xb, y1, zb], [xa, y1, zb]], r.rgb, SHADE[0], 255, sea, false);
                }
                // The underside of an overhang or a canopy (air below it, not the cut-off bottom).
                if below.is_some_and(|b| b.hi < r.foot && !(b.under && lowest >= r.foot)) {
                    quad([[xa, y0, zb], [xb, y0, zb], [xb, y0, za], [xa, y0, za]], r.rgb, SHADE[1], 150, None, false);
                }
                // Sides, where the next column's solid runs do not cover this one.
                for (&(dx, dz, shade, there), &top) in beside.iter().zip(&tops) {
                    let (next, hides) = there.runs();
                    if r.hi <= hides || r.under && r.hi <= top {
                        continue;
                    }
                    // The water beside it (its own where that is not known).
                    let sea = sea_of(if matches!(there, Beside::Unknown) { col } else { next });
                    let mut open = |a: i16, b: i16| {
                        // (Cut where the water beside it ends.)
                        let cut = sea.map_or(a, |sea| sea.clamp(a, b));
                        for (a, b, sea) in [(a, cut, sea), (cut, b, None)].into_iter().filter(|(a, b, _)| a < b) {
                            let (ya, yb) = (a as f32, b as f32);
                            let p = match (dx, dz) {
                                (0, -1) => [[xb, yb, za], [xa, yb, za], [xa, ya, za], [xb, ya, za]],
                                (0, _) => [[xa, yb, zb], [xb, yb, zb], [xb, ya, zb], [xa, ya, zb]],
                                (-1, _) => [[xa, yb, za], [xa, yb, zb], [xa, ya, zb], [xa, ya, za]],
                                _ => [[xb, yb, zb], [xb, yb, za], [xb, ya, za], [xb, ya, zb]],
                            };
                            quad(p, r.rgb, shade, 230, sea, false);
                        }
                    };
                    // (One that goes on under its foot goes down to the ground beside it: where the land falls off steeply, there
                    // was a hole between the two. Where there is nothing beside it, it goes down as far as the real blocks do.)
                    let mut y = match there {
                        Beside::Nothing if j == 0 => cells[place as usize].as_ref().map_or(r.foot, |c| c.feet[i]),
                        _ if j > 0 || own == i16::MIN => r.foot.max(hides),
                        _ if hides > i16::MIN => hides,
                        _ => next.iter().find(|q| !q.water && q.hi <= r.foot).map_or(r.foot, |q| q.hi),
                    };
                    for q in next.iter().filter(|q| !q.water && q.foot < r.hi) {
                        if q.foot > y {
                            open(y, q.foot);
                        }
                        y = y.max(q.hi);
                    }
                    if y < r.hi {
                        open(y, r.hi);
                    }
                }
            }
        }
        out.ends.push([out.solid.len() as u32, out.water.len() as u32]);
    }
    // (As a chunk's, see `mesh`.)
    known.solid = std::mem::take(&mut out.solid);
    out.solid = known.spare.copy(&known.solid);
    out
}

// ---------------------------------------------------------------------------------------------
// Loading chunks around the camera
// ---------------------------------------------------------------------------------------------

type Key = (i32, i32);

/// The chunks beside one, in the order they are always listed: west, east, north, south.
const BESIDE: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];

/// How far out of range (in chunks) a chunk is still kept, so moving back and forth does not read it again.
const MARGIN: i32 = 3;

/// How much further a chunk is still drawn while the land further out is not there yet in its place. (That is there two or
/// three frames after it was asked for. At top speed the view comes four to six chunks on in a frame of a tenth of a second.)
const LEFT_BEHIND: i32 = 16;

/// The chunk a place (in blocks) is in.
fn chunk_at(at: (f32, f32)) -> Key {
    ((at.0 / 16.0).floor() as i32, (at.1 / 16.0).floor() as i32)
}

/// How far one chunk is from another (squared, in chunks).
fn apart(a: Key, b: Key) -> i64 {
    (i64::from(a.0) - i64::from(b.0)).pow(2) + (i64::from(a.1) - i64::from(b.1)).pow(2)
}

/// Whether a chunk is no more than `reach` chunks from another.
fn within(chunk: Key, from: Key, reach: i32) -> bool {
    apart(chunk, from) <= i64::from(reach).pow(2)
}

/// The hasher of the tables by chunk or tile: some thousand places are looked up in every frame, and the standard one, made
/// to withstand keys chosen to slow it down, takes several times as long.
#[derive(Default)]
struct PlaceHash(u64);

impl std::hash::Hasher for PlaceHash {
    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|&b| self.write_i32(i32::from(b)));
    }

    fn write_i32(&mut self, v: i32) {
        self.0 = (self.0.rotate_left(26) ^ u64::from(v as u32)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }

    fn finish(&self) -> u64 {
        // (A table goes by the lowest bits, which the multiplying mixes least.)
        self.0 ^ (self.0 >> 32)
    }
}

type ByPlace<V, K = Key> = HashMap<K, V, std::hash::BuildHasherDefault<PlaceHash>>;
type Places = HashSet<Key, std::hash::BuildHasherDefault<PlaceHash>>;

enum Job {
    Load(Key),
    Mesh { key: Key, version: u32, me: Arc<Blocks>, near: [Option<Arc<Blocks>>; 4] },
    /// A chunk already here that an edit changed: read again and made into its mesh in one go, so the edit shows a frame
    /// or two sooner.
    Again { key: Key, version: u32, near: [Option<Arc<Blocks>>; 4] },
    /// A tile of the low-detail land: its chunks boiled down and made into a mesh.
    Far(FarTile),
    /// The blocks a paste would put down, made into see-through meshes (by its version).
    Ghost(u64, Vec<(Key, Arc<Blocks>)>),
}

/// What a job does, the soonest wanted first: what the user is changing, the meshes of chunks already read, chunks to read,
/// and last the land further out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Kind {
    Ghost,
    Again,
    Mesh,
    Load,
    Far,
}

/// A job by what it does and its chunk or tile: no two that are the same wait, a newer one takes the older one's place.
type JobId = (Kind, Key);

impl Job {
    fn id(&self) -> JobId {
        match self {
            Job::Ghost(..) => (Kind::Ghost, (0, 0)),
            Job::Again { key, .. } => (Kind::Again, *key),
            Job::Mesh { key, .. } => (Kind::Mesh, *key),
            Job::Load(key) => (Kind::Load, *key),
            Job::Far(tile) => (Kind::Far, tile.key),
        }
    }
}

/// The chunks of a low-detail tile boiled down, by place in it: `None` for one that is not yet, `Some(None)` where nothing
/// is saved.
type LodParts = [Option<Option<Arc<Land>>>; TILE_CHUNKS];

/// A low-detail tile on its way to be made into a mesh.
struct FarTile {
    key: Key,
    /// Which asking for a tile this is (counted): of an older one for the same tile only the chunks it read are taken, not its
    /// mesh.
    number: u64,
    /// The blocks across its cells.
    cell: usize,
    parts: LodParts,
    /// Where the land was known to end beside it as it was asked for (see [`World::edge_of`]).
    edge: u16,
    /// Nothing is drawn of it yet.
    bare: bool,
}

impl FarTile {
    /// Reads its chunks and boils them down one by one, those that are not yet, till all are (true) or there is something else
    /// to do first.
    fn boil_down(&mut self, shared: &Shared, stop: impl Fn() -> bool) -> bool {
        for (i, part) in self.parts.iter_mut().enumerate().filter(|(_, part)| part.is_none()) {
            if stop() {
                return false;
            }
            let started = std::time::Instant::now();
            *part = Some(shared.load(chunk_in(self.key, i), true).map(|b| Arc::new(Land::new(&b))));
            profile(3, started);
        }
        true
    }

    fn mesh(&self, known: &mut Known) -> MeshData {
        let started = std::time::Instant::now();
        let made = lod_mesh(self.key, self.cell, &self.parts.each_ref().map(|part| part.clone().flatten()), self.edge, known);
        profile(4, started);
        made
    }
}

/// The jobs waiting for a worker, which takes the one wanted soonest and then the nearest to the view, wherever that is by
/// then. (Taken in the order they were asked for, an edit, or the chunks under a view just moved, waited behind everything
/// still coming in.)
#[derive(Default)]
struct Jobs {
    waiting: Mutex<Waiting>,
    more: std::sync::Condvar,
}

/// When a job is taken: by its kind, then (the land further out) by whether something is drawn there already, then by how far
/// it is from the view.
type Turn = std::cmp::Reverse<(Kind, bool, i64, Key)>;

/// How long after a view was last on the screen the workers stand by. (Longer than a slow frame takes.)
const LEFT_AFTER: std::time::Duration = std::time::Duration::from_secs(1);

/// The view flies when it comes to the next chunk again within this time, and for a second after.
const FLIES: std::time::Duration = std::time::Duration::from_millis(500);

/// How much longer the workers may have been at the one than at the other of the real blocks and the land further out, for
/// that to be made up for (in microseconds).
const OWED: i64 = 50_000;

#[derive(Default)]
struct Waiting {
    jobs: ByPlace<Job, JobId>,
    /// The next one is on top: of the real blocks and what the user is changing, and of the land further out. (A mesh an edit
    /// made pointless is still in here, and passed over.)
    order: [std::collections::BinaryHeap<Turn>; 2],
    /// The chunk the view is at, when it came there, and when it last flew.
    at: Key,
    came: Option<std::time::Instant>,
    flew: Option<std::time::Instant>,
    /// How much longer the workers were at the real blocks than at the land further out (up to [`OWED`]).
    owed: i64,
    /// How many workers there are, how many jobs they are at, and how many of these are the land further out.
    workers: usize,
    in_hand: usize,
    far_in_hand: usize,
    /// The world is closed: the workers end.
    closed: bool,
    /// When the view was last on the screen, and when with the land further out (see [`Jobs::looked_at`]).
    seen: [Option<std::time::Instant>; 2],
}

impl Waiting {
    /// Whether the jobs of a kind are to be done now: only while what they are for is looked at.
    fn wanted(&self, kind: Kind) -> bool {
        self.seen[usize::from(kind == Kind::Far)].is_some_and(|t| t.elapsed() < LEFT_AFTER)
    }

    fn flies(&self) -> bool {
        self.flew.is_some_and(|t| t.elapsed() < LEFT_AFTER)
    }

    /// How many workers may be at the land further out while real blocks wait. (A tile can take twenty times as long as a
    /// chunk: till the first was done, and its time counted, all of them were at tiles.)
    fn most_far(&self) -> usize {
        (self.workers / 2).max(1)
    }

    fn turn_of(&self, id: JobId) -> Turn {
        let at = if id.0 == Kind::Far { mid_chunk(id.1) } else { id.1 };
        let drawn = matches!(self.jobs.get(&id), Some(Job::Far(tile)) if !tile.bare);
        std::cmp::Reverse((id.0, drawn, apart(at, self.at), id.1))
    }

    fn put(&mut self, job: Job) {
        let id = job.id();
        // (A chunk read again after an edit gets its new mesh with that.)
        if id.0 == Kind::Again {
            self.jobs.remove(&(Kind::Mesh, id.1));
        }
        if self.jobs.insert(id, job).is_none() {
            let turn = self.turn_of(id);
            self.order[usize::from(id.0 == Kind::Far)].push(turn);
        }
    }

    /// The land further out comes last, but for where nothing of it is drawn while the view flies: then half the time is for
    /// that. (The real blocks came in all the while, and where they had not come yet, or were gone again, was sky.)
    fn next(&mut self) -> Option<Job> {
        let first = |order: &std::collections::BinaryHeap<Turn>| order.peek().map(|turn| turn.0);
        let edit = first(&self.order[0]).is_some_and(|turn| turn.0 < Kind::Mesh);
        let bare = first(&self.order[1]).is_some_and(|turn| !turn.1);
        let far_first = self.owed > 0 && self.far_in_hand < self.most_far() && !edit && bare && self.flies();
        for far in [far_first, !far_first] {
            while let Some(&std::cmp::Reverse((kind, _, _, key))) = self.order[usize::from(far)].peek() {
                if !self.wanted(kind) {
                    break;
                }
                self.order[usize::from(far)].pop();
                if let Some(job) = self.jobs.remove(&(kind, key)) {
                    return Some(job);
                }
            }
        }
        None
    }
}

impl Jobs {
    fn waiting(&self) -> std::sync::MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Adds jobs, each in place of an older one it makes pointless.
    fn add(&self, jobs: impl IntoIterator<Item = Job>) {
        let mut w = self.waiting();
        let n = jobs.into_iter().map(|job| w.put(job)).count();
        drop(w);
        match n {
            0 => {}
            1 => self.more.notify_one(),
            _ => self.more.notify_all(),
        }
    }

    /// Puts a tile back that is not finished, unless it was asked for again meanwhile. (Two workers can be at the same tile,
    /// as it was asked for first and last: whichever puts it back sooner, the last is the one waited for. With the other in
    /// its place it never came, and nor did any of the land behind it.)
    fn put_back(&self, tile: FarTile) {
        let mut w = self.waiting();
        let newer = matches!(w.jobs.get(&(Kind::Far, tile.key)), Some(Job::Far(there)) if there.number > tile.number);
        if !newer {
            w.put(Job::Far(tile));
        }
    }

    /// The view is on the screen, with the land further out when `far`: the jobs for it go on. (All there is to do is asked
    /// for at once: the workers went on with thousands of chunks after the view was left for the flat map, another page or
    /// another world, and kept those waiting.)
    fn looked_at(&self, far: bool) {
        let mut w = self.waiting();
        let on = w.wanted(if far { Kind::Far } else { Kind::Load });
        w.seen[usize::from(far)] = Some(std::time::Instant::now());
        drop(w);
        if !on {
            self.more.notify_all();
        }
    }

    /// The next job, once there is one to be done; `None` when the world is closed. `done` says that the one taken before is
    /// finished, whether it was the land further out, and how long it took.
    fn take(&self, done: Option<(bool, std::time::Duration)>) -> Option<Job> {
        let mut w = self.waiting();
        if let Some((far, took)) = done {
            w.in_hand -= 1;
            w.far_in_hand -= usize::from(far);
            let took = took.as_micros() as i64;
            w.owed = (w.owed + if far { -took } else { took }).clamp(-OWED, OWED);
        }
        loop {
            if w.closed {
                return None;
            }
            if let Some(job) = w.next() {
                w.in_hand += 1;
                w.far_in_hand += usize::from(matches!(job, Job::Far(_)));
                return Some(job);
            }
            w = self.more.wait(w).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Whether any job is worked at, or waits to be done now. (A job's result is sent before it counts as done: when none
    /// is, all the results are there. The land further out that waits till it is looked at again does not count: the flat map
    /// asked for a frame after every frame for it.)
    fn busy(&self) -> bool {
        let w = self.waiting();
        let far = w.wanted(Kind::Far);
        w.in_hand > 0 || w.jobs.keys().any(|id| far || id.0 != Kind::Far)
    }

    /// Whether the land further out is to be left for now: something waits that goes before it, or nobody looks at it. (While
    /// the view flies only an edit goes before a tile once begun, unless more workers are at tiles than may be then.)
    fn sooner_than_far(&self) -> bool {
        let w = self.waiting();
        let before = if w.flies() && w.far_in_hand <= w.most_far() { Kind::Mesh } else { Kind::Far };
        w.closed || !w.wanted(Kind::Far) || w.order[0].peek().is_some_and(|turn| turn.0.0 < before)
    }

    /// The view is at the chunk `at` now: the jobs not `wanted` there any more are given up, and those left are taken by how
    /// near it they are. Gives those given up.
    fn look_from(&self, at: Key, wanted: impl Fn(JobId) -> bool) -> Vec<JobId> {
        let mut w = self.waiting();
        if std::mem::replace(&mut w.at, at) != at {
            let now = std::time::Instant::now();
            if w.came.replace(now).is_some_and(|before| now - before < FLIES) {
                w.flew = Some(now);
            }
        }
        let gone: Vec<JobId> = w.jobs.keys().copied().filter(|&id| !wanted(id)).collect();
        for id in &gone {
            w.jobs.remove(id);
        }
        w.order = [false, true].map(|far| w.jobs.keys().filter(|id| (id.0 == Kind::Far) == far).map(|&id| w.turn_of(id)).collect());
        gone
    }
}

enum Done {
    /// A chunk that was read (`None`: nothing is saved there), and what the land further out shows of it.
    Loaded(Key, Option<(Blocks, Arc<Land>)>),
    /// A chunk's mesh, and the blocks it was made from.
    Meshed(Key, u32, Arc<Blocks>, MeshData),
    /// A chunk read again after an edit, with its new mesh.
    Again(Key, u32, Arc<Blocks>, Arc<Land>, MeshData),
    Far(FarTile, MeshData),
    Ghost(u64, Vec<(Key, MeshData)>),
}

/// What the GPU is to take on its next frame: meshes to add (or replace), chunks to drop, or
/// everything to drop (a new world or Slicer).
#[derive(Default)]
pub struct Uploads {
    clear: bool,
    /// The chunks' new meshes, and whether an edit is waited for on one.
    add: ByPlace<(bool, MeshData)>,
    remove: Places,
    /// The low-detail land further out (by tile of `LOD_TILE` chunks), and whether nothing of it is drawn there yet.
    lod_add: ByPlace<(bool, MeshData)>,
    lod_remove: Places,
    /// The paste preview's meshes, all at once (Some(empty): none any more).
    ghost: Option<Vec<(Key, MeshData)>>,
    /// Where the lists of the meshes sent go.
    spare: Arc<Spare>,
}

impl Uploads {
    /// A chunk's new mesh, in place of an older one still waiting. (What is said last about a chunk counts: while nothing
    /// is drawn both lists fill up, and a chunk gone and back again was taken away for good.)
    /// With `soon` it goes before the others waiting.
    fn put(&mut self, key: Key, mesh: MeshData, soon: bool) {
        self.remove.remove(&key);
        let soon = soon || self.add.get(&key).is_some_and(|(soon, _)| *soon);
        self.add.insert(key, (soon, mesh));
    }

    /// A chunk to be drawn no more.
    fn drop_chunk(&mut self, key: Key) {
        self.add.remove(&key);
        self.remove.insert(key);
    }

    /// As [`Uploads::put`] and [`Uploads::drop_chunk`], for a tile of the land further out.
    fn put_tile(&mut self, key: Key, mesh: MeshData, bare: bool) {
        let gone = self.lod_remove.remove(&key);
        let bare = bare || gone || self.lod_add.get(&key).is_some_and(|(bare, _)| *bare);
        self.lod_add.insert(key, (bare, mesh));
    }

    fn drop_tile(&mut self, key: Key) {
        self.lod_add.remove(&key);
        self.lod_remove.insert(key);
    }

    /// The chunks (false) and tiles (true) whose meshes wait, in the order they are to go: those an edit is waited for on, the
    /// tiles where nothing is drawn yet, the other chunks, and last the tiles something is drawn of already. Of each the nearest
    /// first. (All the tiles take far less to send than the chunks. Behind the chunks nearer to the view they came
    /// too late when the frames were long: what the view had left behind was gone by then, and there was sky.)
    fn in_order(&self, far: impl Fn(Key) -> i64) -> Vec<(bool, Key)> {
        let chunks = self.add.iter().map(|(&k, (soon, _))| (if *soon { 0 } else { 2 }, far(k), false, k));
        let tiles = self.lod_add.iter().map(|(&k, (bare, _))| (if *bare { 1 } else { 3 }, far(mid_chunk(k)), true, k));
        let mut all: Vec<_> = chunks.chain(tiles).collect();
        all.sort_unstable();
        all.into_iter().map(|(.., tile, k)| (tile, k)).collect()
    }
}

struct Shared {
    path: PathBuf,
    edition: Edition,
    dimension: String,
    slicer: Option<(i32, i32)>,
    /// The world opened (again, after an edit: see [`World::reload_chunks`]).
    source: Mutex<Option<Arc<Result<Source, String>>>>,
    atlas: Arc<Mutex<Atlas>>,
    /// The World Explorer's unsaved edits, read before the world.
    edits: Arc<std::sync::RwLock<crate::edit::EditLayer>>,
}

impl Shared {
    /// One chunk, as edited when the World Explorer changed it (`land`: see [`load_chunk`]).
    fn load(&self, key: Key, land: bool) -> Option<Blocks> {
        let source = self.source();
        let source = source.as_ref().as_ref().ok()?;
        let read = |edits: &crate::edit::EditLayer| {
            if land {
                load_chunk(source, key.0, key.1, self.slicer, edits, &self.dimension, true)
            } else {
                load(source, key.0, key.1, self.slicer, edits, &self.dimension)
            }
        };
        // Only what was changed in this chunk is taken from the edits, and they are let go before it is read: held all
        // the while, the next stroke of a brush had to wait for every chunk being read.
        let mut own = crate::edit::EditLayer::default();
        {
            let edits = self.edits.read().unwrap_or_else(|e| e.into_inner());
            own.turns = edits.turns.clone();
            let id = (self.dimension.clone(), key.0, key.1);
            match source {
                Source::Java { .. } => {
                    if let Some(c) = edits.java.get(&id) {
                        own.java.insert(id, c.clone());
                    }
                }
                Source::Console { .. } => {
                    if let Some(c) = edits.console.get(&id) {
                        own.console.insert(id, c.clone());
                    }
                }
                // (A Bedrock chunk is many records, looked up as it is read.)
                Source::Bedrock { .. } if !edits.bedrock.is_empty() => return read(&edits),
                Source::Bedrock { .. } => {}
            }
        }
        read(&own)
    }

    fn source(&self) -> Arc<Result<Source, String>> {
        let mut s = self.source.lock().unwrap_or_else(|e| e.into_inner());
        s.get_or_insert_with(|| {
            // (The players' names are taken once, here.)
            crate::heads::settle();
            Arc::new(open_source(&self.path, self.edition, &self.dimension))
        })
        .clone()
    }
}

/// With `MCTK_PROFILE` set: how long reading (0), meshing (1) and lighting (2) chunks take on
/// average, reading those of the land further out (3) and making a tile of it (4), printed every 50 of each.
fn profile(kind: usize, started: std::time::Instant) {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("MCTK_PROFILE").is_some());
    static SUMS: Mutex<[(u32, f64); 5]> = Mutex::new([(0, 0.0); 5]);
    if !*ON {
        return;
    }
    if let Ok(mut s) = SUMS.lock() {
        let e = &mut s[kind];
        e.0 += 1;
        e.1 += started.elapsed().as_secs_f64() * 1000.0;
        if e.0 % 50 == 0 {
            eprintln!("profile: {} x{} avg {:.1} ms", ["read", "mesh", "light", "far read", "far mesh"][kind], e.0, e.1 / e.0 as f64);
        }
    }
}

/// The chunks around the camera: read and made into meshes on worker threads, nearest first,
/// and handed to the GPU; those that fall out of range dropped again.
pub struct World {
    shared: Arc<Shared>,
    jobs: Arc<Jobs>,
    rx: Receiver<Done>,
    loaded: ByPlace<Arc<Blocks>>,
    /// Counts every change to the chunks loaded (so what was worked out from them can be kept
    /// while it stays the same).
    pub rev: u64,
    absent: Places,
    /// The chunks asked for and not back yet.
    loading: Places,
    /// The chunk the view was at last and how far it reached: only when that changes, or a chunk was let go of (`None`),
    /// are the chunks in range gone through for those to ask for.
    looked: Option<(Key, i32)>,
    /// Some chunk in range is not drawn yet (see [`World::unfinished`]).
    unfinished: bool,
    /// How many chunks in range are still to be read or meshed.
    todo: usize,
    /// Chunks waiting to be meshed (until their neighbors are read, or they come into range).
    pending: Places,
    /// How many meshes were asked for, and which of these was the last of each chunk in range.
    versions: u32,
    gens: ByPlace<u32>,
    infos: HashMap<u16, Info>,
    /// Barriers shown (by their icon) and pointed at; else passed through as air.
    pub show_barriers: bool,
    /// The box around each block's shape, for pointing at it (see `shape_box`).
    shapes: HashMap<u16, Option<([f32; 3], [f32; 3])>>,
    /// The low-detail tiles asked for, or with a chunk that was read, and how many ever were asked for.
    lods: ByPlace<Tile>,
    asked: u64,
    /// As `looked`, for the low-detail land.
    lod_looked: Option<(Key, i32)>,
    /// How many low-detail tiles are still to come (as of the last `update_lod`).
    far_left: usize,
    /// The low-detail land is looked at (set by `update_lod` for the next `update`).
    far_on: bool,
    /// The chunks out of range that are still drawn, and the low-detail tiles wholly under the real blocks that are: each till
    /// what comes in its place is there (see [`World::change_places`]).
    left: Places,
    inside: Places,
    /// How far the real blocks reached where the first of `left` were left behind.
    left_reach: i32,
    /// Lines in the world for this frame (the block outline, chunk walls, the selection), drawn
    /// by the GPU among the blocks.
    lines: Arc<Mutex<Vec<([f32; 3], [f32; 3], egui::Color32)>>>,
    pub uploads: Arc<Mutex<Uploads>>,
    atlas: Arc<Mutex<Atlas>>,
    /// This world's number among those made (for the GPU to tell whose chunks it holds), and
    /// set by the GPU when it dropped them for another world's.
    id: u64,
    lost: Arc<std::sync::atomic::AtomicBool>,
    /// The paste preview asked for last (older meshes coming in are not taken), and what it is of (`None`: there is none, or
    /// another world was drawn since).
    ghost_version: u64,
    pub ghost: Option<u64>,
    /// Chunks changed by the editing tools, to be read again (see refresh_chunks).
    reread: Places,
    /// The window's context, to ask for a frame when an edit has chunks to read again.
    wake: Option<egui::Context>,
    /// The chunk data each mesh handed on was made from (so the mob outlined is the mob as drawn, not as just edited).
    shown_src: ByPlace<Arc<Blocks>>,
    /// The mesh version on the GPU for each chunk (a newer one is taken as it comes).
    shown: ByPlace<u32>,
    /// The mob being turned (see [`World::pose`]).
    posed: Option<Posed>,
    spare: Arc<Spare>,
}

/// A tile of the low-detail land, as far as the world has it.
#[derive(Default)]
struct Tile {
    /// The blocks across the cells of what is drawn of it (0: nothing is), and whether that is out of date.
    drawn: usize,
    old: bool,
    /// Which asking for it is still to be answered (see [`FarTile::number`]), and the blocks across its cells.
    asked: Option<(u64, usize)>,
    /// Its chunks boiled down, for cells of any size: only what changed is read again.
    parts: LodParts,
    /// The last asking (for any tile) before one of its chunks changed: what was read for that or an older one is not taken.
    changed: u64,
}

impl Tile {
    /// The blocks across its cells once all of it asked for is there (0: it is to be asked for).
    fn coming(&self) -> usize {
        self.asked.map_or(if self.old { 0 } else { self.drawn }, |a| a.1)
    }

    /// Nothing of it is drawn, nor asked for.
    fn start_again(&mut self) {
        (self.drawn, self.old, self.asked) = (0, false, None);
    }

    /// Whether one of its chunks is known to have nothing in it.
    fn has_nothing(&self, place: usize) -> bool {
        matches!(&self.parts[place], Some(land) if land.as_ref().is_none_or(|land| land.is_empty()))
    }
}

/// Lets go of what is not needed any more, on a thread for that alone: giving back the memory of the chunks a view left
/// behind, or of the lists of corners once all was sent, took the window longer than a frame.
fn let_go(left: impl Send + 'static) {
    type Left = Box<dyn Send>;
    static THREAD: std::sync::LazyLock<Option<std::sync::mpsc::Sender<Left>>> = std::sync::LazyLock::new(|| {
        let (send, left) = channel::<Left>();
        std::thread::Builder::new().spawn(move || left.into_iter().for_each(drop)).ok().map(|_| send)
    });
    // (Where no thread is to be had it goes here.)
    if let Some(to) = &*THREAD {
        let _ = to.send(Box::new(left));
    }
}

/// A mob shown another way than its chunk's mesh has it: the mob as it is shown, the chunk it is saved in, and, once the
/// turn was made in the save, the version of that chunk's mesh that has it so.
struct Posed {
    e: Arc<mctk_nbt::Tag>,
    key: Key,
    until: Option<u32>,
}

impl World {
    pub fn new(path: PathBuf, edition: Edition, dimension: &str, slicer: Option<(i32, i32)>, edits: Arc<std::sync::RwLock<crate::edit::EditLayer>>) -> Self {
        // Leaves keep their gaps here (the depth buffer shows the leaves behind), as the game's
        // Fancy leaves.
        let atlas = Arc::new(Mutex::new({
            let mut a = Atlas::new();
            a.solid_leaves = false;
            a
        }));
        let shared = Arc::new(Shared { path, edition, dimension: dimension.to_string(), slicer, source: Mutex::new(None), atlas: atlas.clone(), edits });
        let (jobs, spare) = (Arc::new(Jobs::default()), Arc::new(Spare::default()));
        let (done, rx) = channel::<Done>();
        // Three quarters of the logical processors: the rest are the drawing's (which goes before them, see
        // `world::window_thread`) and the driver's.
        let workers = (std::thread::available_parallelism().map_or(4, |n| n.get()) * 3 / 4).clamp(1, 12);
        #[cfg(debug_assertions)]
        let workers = std::env::var("MCTK_DEV_WORKERS").ok().and_then(|n| n.parse().ok()).unwrap_or(workers);
        jobs.waiting().workers = workers;
        for _ in 0..workers {
            let (jobs, done, shared, spare) = (jobs.clone(), done.clone(), shared.clone(), spare.clone());
            std::thread::spawn(move || {
                let mut known = Known { spare, ..Default::default() };
                let mut before = None;
                while let Some(job) = jobs.take(before.map(|(far, started): (bool, std::time::Instant)| (far, started.elapsed()))) {
                    let started = std::time::Instant::now();
                    before = Some((matches!(job, Job::Far(_)), started));
                    let result = match job {
                        Job::Load(key) => {
                            let read = shared.load(key, false).map(|b| {
                                // The entities' summary the view asks for every frame is made here, off the
                                // interface's thread (else the first frame to ask makes it, for every new chunk).
                                b.seen();
                                // (Made while its blocks are at hand: the land further out reads none of the chunks that were here.)
                                let land = Arc::new(Land::new(&b));
                                (b, land)
                            });
                            profile(0, started);
                            Done::Loaded(key, read)
                        }
                        Job::Mesh { key, version, me, near } => {
                            let m = mesh(key.0, key.1, &me, &near, &shared.atlas, &mut known);
                            profile(1, started);
                            Done::Meshed(key, version, me, m)
                        }
                        Job::Again { key, version, near } => match shared.load(key, false).map(Arc::new) {
                            Some(me) => {
                                me.seen();
                                let m = mesh(key.0, key.1, &me, &near, &shared.atlas, &mut known);
                                let land = Arc::new(Land::new(&me));
                                Done::Again(key, version, me, land, m)
                            }
                            None => Done::Loaded(key, None),
                        },
                        // (A chunk at a time: an edit never waits for a whole tile, nor do the real blocks while the view stands.)
                        Job::Far(mut tile) => {
                            if !tile.boil_down(&shared, || jobs.sooner_than_far()) {
                                jobs.put_back(tile);
                                continue;
                            }
                            let m = tile.mesh(&mut known);
                            Done::Far(tile, m)
                        }
                        Job::Ghost(version, chunks) => Done::Ghost(version, ghost_meshes(&chunks, &shared.atlas, &mut known)),
                    };
                    if done.send(result).is_err() {
                        return;
                    }
                }
            });
        }
        let uploads = Arc::new(Mutex::new(Uploads { clear: true, spare: spare.clone(), ..Default::default() }));
        World {
            shared,
            jobs,
            rx,
            loaded: Default::default(),
            rev: 0,
            absent: Default::default(),
            loading: Default::default(),
            looked: None,
            unfinished: true,
            todo: 0,
            pending: Default::default(),
            versions: 0,
            gens: Default::default(),
            infos: HashMap::new(),
            show_barriers: true,
            shapes: HashMap::new(),
            lods: Default::default(),
            asked: 0,
            lod_looked: None,
            far_left: 0,
            far_on: false,
            left: Default::default(),
            inside: Default::default(),
            left_reach: 0,
            lines: Arc::new(Mutex::new(Vec::new())),
            uploads,
            atlas,
            id: {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
            lost: Arc::default(),
            ghost_version: 0,
            ghost: None,
            reread: Default::default(),
            wake: None,
            shown_src: Default::default(),
            shown: Default::default(),
            posed: None,
            spare,
        }
    }

    /// After the GPU dropped this world's chunks for another's: its pictures and every chunk and
    /// low-detail tile it had sent, sent again.
    fn resend_if_lost(&mut self) {
        if !self.lost.swap(false, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        if let Ok(mut a) = self.atlas.lock() {
            a.resend_all();
        }
        // (What waited is made again with the rest, and what of it the GPU took in the frame that told so goes again: a chunk
        // deleted before its new mesh was there stayed drawn.)
        if let Ok(mut up) = self.uploads.lock() {
            let_go(std::mem::replace(&mut *up, Uploads { clear: true, spare: self.spare.clone(), ..Default::default() }));
        }
        // (Those not drawn yet come as they would have.)
        let drawn: Vec<Key> = self.shown.drain().map(|(k, _)| k).collect();
        self.remesh(&drawn);
        (self.left, self.inside) = Default::default();
        // Asked for again by `update_lod` (their chunks are still at hand).
        self.lods.values_mut().for_each(Tile::start_again);
        self.lod_looked = None;
        // (One still being made is not to be shown either: it may have been put away by now.)
        self.set_ghost(None, Vec::new());
    }

    /// The entity standing at `pos` as it is drawn now (one changed a moment ago is drawn as it was till its chunk's new
    /// mesh arrives: its outline follows what is drawn).
    pub fn drawn_entity(&self, pos: [f64; 3]) -> Option<Arc<mctk_nbt::Tag>> {
        let here = |e: &Arc<mctk_nbt::Tag>| entity_pos(e).is_some_and(|p| (0..3).all(|i| (p[i] as f64 - pos[i]).abs() < 0.01));
        if let Some(p) = self.posed.as_ref().filter(|p| here(&p.e)) {
            return Some(p.e.clone());
        }
        let key = ((pos[0] / 16.0).floor() as i32, (pos[2] / 16.0).floor() as i32);
        // (Of several in the very same place the one an edit changes: see `standing_at` in edit/tools.rs.)
        self.shown_src.get(&key)?.seen().all.iter().map(|(e, ..)| e).rfind(|e| here(e)).cloned()
    }

    /// Shows a mob as `e` has it, turned, from the next frame on: its faces are put over those in its chunk's mesh, with
    /// nothing read or meshed. (Changing the save and making the chunk's mesh again for every degree of a turn, the mob
    /// came round well after the pointer.) Till [`World::pose_end`].
    pub fn pose(&mut self, e: Arc<mctk_nbt::Tag>) {
        // (A rider is saved in the mob at the bottom of its stack.)
        let root = e.get("MctkRoot").or_else(|| e.get("Pos")).and_then(mctk_nbt::Tag::as_list);
        let at = |i: usize| root.and_then(|l| l.get(i)).and_then(mctk_nbt::Tag::as_f64).map(|v| (v / 16.0).floor() as i32);
        let (Some(x), Some(z)) = (at(0), at(2)) else { return };
        self.posed = Some(Posed { e, key: (x, z), until: None });
    }

    /// The mob shown turned was turned in the save (`kept`), or is not to be: it is shown as its chunk has it, once the
    /// chunk's next mesh is here when that is on its way.
    pub fn pose_end(&mut self, kept: bool) {
        let Some(p) = &mut self.posed else { return };
        let again = self.reread.contains(&p.key);
        if kept && (again || self.loading.contains(&p.key)) {
            // (One not asked for yet will have a higher number than all there are.)
            p.until = Some(if again { self.versions + 1 } else { self.gens.get(&p.key).copied().unwrap_or(0) });
        } else {
            self.posed = None;
        }
    }

    /// For tests: the yaws of the entities of a chunk as the world holds it now, and the version of its mesh
    /// that was last handed on.
    #[cfg(test)]
    pub(crate) fn test_state(&self, key: Key) -> (Option<Vec<f32>>, Option<u32>) {
        let yaws = self.loaded.get(&key).map(|b| b.entities.iter().map(|e| e.get("Rotation").and_then(mctk_nbt::Tag::as_list).and_then(|l| l.get(0)).and_then(mctk_nbt::Tag::as_f64).unwrap_or(0.0) as f32).collect());
        (yaws, self.shown.get(&key).copied())
    }

    /// Whether this was made for the same world, dimension and Slicer.
    pub fn is_for(&self, path: &std::path::Path, dimension: &str, slicer: Option<(i32, i32)>) -> bool {
        self.shared.path == path && self.shared.dimension == dimension && self.shared.slicer == slicer
    }

    /// The chunks beside one, those that are here or known not to be saved.
    fn beside(&self, key: Key) -> [Option<Arc<Blocks>>; 4] {
        BESIDE.map(|(dx, dz)| {
            let k = (key.0 + dx, key.1 + dz);
            self.loaded.get(&k).cloned().or_else(|| self.not_saved(k).then(no_blocks))
        })
    }

    /// Whether a chunk is known not to be saved.
    fn not_saved(&self, key: Key) -> bool {
        let (tile, place) = tile_of(key);
        self.absent.contains(&key) || self.lods.get(&tile).is_some_and(|t| matches!(t.parts[place], Some(None)))
    }

    /// A number for a chunk's next mesh, higher than all before: one still on its way never passes for newer than those after
    /// it.
    fn next_version(&mut self, key: Key) -> u32 {
        self.versions += 1;
        self.gens.insert(key, self.versions);
        self.versions
    }

    /// Takes in a chunk that was read. Those beside it are to be meshed again where it may change how they look (their
    /// faces toward it, and the light that comes in from it).
    fn take_in(&mut self, key: Key, blocks: Arc<Blocks>) {
        let old = self.loaded.insert(key, blocks.clone());
        self.rev += 1;
        let changed = old.map_or([true; 4], |old| blocks.sides_changed(&old));
        for ((dx, dz), changed) in BESIDE.into_iter().zip(changed) {
            let k = (key.0 + dx, key.1 + dz);
            if changed && self.loaded.contains_key(&k) {
                self.pending.insert(k);
            }
        }
    }

    /// For tests: the chunks from `lo` to `hi` as if they had been read, from y 0 to 319 of the blocks `at` says.
    #[cfg(test)]
    pub(crate) fn take_in_all(&mut self, lo: Key, hi: Key, at: impl Fn(i32, i32, i32) -> u16) {
        for (cx, cz) in (lo.0..=hi.0).flat_map(|cx| (lo.1..=hi.1).map(move |cz| (cx, cz))) {
            self.take_in((cx, cz), Arc::new(tests::chunk(0, 20, |x, y, z| at(cx * 16 + x as i32, y, cz * 16 + z as i32))));
        }
    }

    /// A chunk's new mesh, made from `src`, on to the GPU (unless a newer one went before it).
    /// `soon`: one an edit is waited for on.
    fn hand_on(&mut self, key: Key, version: u32, data: MeshData, src: Arc<Blocks>, soon: bool) {
        if !self.loaded.contains_key(&key) || self.shown.get(&key).is_some_and(|v| version <= *v) {
            return;
        }
        self.shown.insert(key, version);
        self.left.remove(&key);
        // (Its mob turned is as it is shown now: the two change places in one frame.)
        self.posed = self.posed.take().filter(|p| p.key != key || p.until.is_none_or(|until| version < until));
        self.shown_src.insert(key, src);
        if let Ok(mut up) = self.uploads.lock() {
            up.put(key, data, soon);
        }
    }

    /// Has the chunks the editing tools changed read again (each once a read of it already going on is back).
    fn read_again(&mut self) {
        let again: Vec<Key> = self.reread.iter().copied().filter(|k| !self.loading.contains(k)).collect();
        for key in again {
            self.reread.remove(&key);
            // (A read from before the edit may have found none there: it is looked for again.)
            self.absent.remove(&key);
            // (One that is neither here nor drawn is read as any other, once it is in range. One deleted is drawn, with nothing
            // in it: put back a little out of range, it stayed a hole.)
            if self.loaded.contains_key(&key) || self.shown.contains_key(&key) {
                self.loading.insert(key);
                self.pending.remove(&key);
                let version = self.next_version(key);
                let near = self.beside(key);
                self.jobs.add([Job::Again { key, version, near }]);
            } else {
                self.looked = None;
            }
        }
    }

    /// After chunks were changed on disk (an edit saved): the world opened afresh and those
    /// chunks read again (their old meshes drawn till the new ones come).
    pub fn reload_chunks(&mut self, keys: &[Key]) {
        if let Ok(mut s) = self.shared.source.lock() {
            *s = None;
        }
        for k in keys {
            self.loaded.remove(k);
            self.rev += 1;
            self.absent.remove(k);
            self.pending.remove(k);
            // A mesh of the old chunk still in the works is not taken.
            self.next_version(*k);
            self.far_changed(*k);
        }
        self.looked = None;
    }

    /// A chunk was changed: the tile of the land further out it is in is made again (drawn as it was till then), with only this
    /// chunk of it to be read. And if it had nothing in it, the tile beside it, which ended there. (Deleted and put back, it left
    /// the sea floor beside it as light as a wall in the open.)
    fn far_changed(&mut self, key: Key) {
        let (tile, place) = tile_of(key);
        let ended = self.lods.get(&tile).is_some_and(|t| t.has_nothing(place));
        let beside = BESIDE.into_iter().filter(|_| ended).map(|(dx, dz)| tile_of((key.0 + dx, key.1 + dz)).0);
        for tile in std::iter::once(tile).chain(beside) {
            if let Some(t) = self.lods.get_mut(&tile) {
                (t.old, t.asked, t.changed) = (true, None, self.asked);
            }
        }
        if let Some(t) = self.lods.get_mut(&tile) {
            t.parts[place] = None;
        }
        self.lod_looked = None;
    }

    /// Shows (or, with none, takes away) the paste preview: these blocks, see-through (`of`: a number for what it is of). Made
    /// into meshes on a worker; a newer preview asked for meanwhile wins.
    pub fn set_ghost(&mut self, of: Option<u64>, chunks: Vec<(Key, Blocks)>) {
        self.ghost = of;
        self.ghost_version += 1;
        if chunks.is_empty() {
            if let Ok(mut up) = self.uploads.lock() {
                up.ghost = Some(Vec::new());
            }
            return;
        }
        let chunks = chunks.into_iter().map(|(k, b)| (k, Arc::new(b))).collect();
        self.jobs.add([Job::Ghost(self.ghost_version, chunks)]);
    }

    /// After the World Explorer changed chunks in memory: those chunks read again through its
    /// edits (the world stays open), and the low-detail land over them made again.
    pub fn refresh_chunks(&mut self, keys: &[Key]) {
        // Read again, while what is drawn stays till the new mesh comes (a brush stroke
        // changes a chunk again and again: each newer mesh is shown as it comes). A chunk being
        // read already is read once more after.
        for k in keys {
            self.absent.remove(k);
            self.reread.insert(*k);
            self.far_changed(*k);
        }
        self.looked = None;
        self.read_again();
        self.unfinished = true;
        // (Nothing else may draw a frame after an edit, and the chunks are read again in one.)
        if let Some(c) = &self.wake {
            c.request_repaint();
        }
    }

    /// Asks for new meshes of these chunks, as they are now.
    fn remesh(&mut self, keys: &[Key]) {
        let mut jobs = Vec::with_capacity(keys.len());
        for &key in keys {
            let Some(me) = self.loaded.get(&key).cloned() else { continue };
            let version = self.next_version(key);
            jobs.push(Job::Mesh { key, version, me, near: self.beside(key) });
        }
        self.jobs.add(jobs);
    }

    /// Some chunk in range is still to be read or meshed (the flat map is left under the view
    /// till then, so it never shows holes).
    pub fn unfinished(&self) -> bool {
        self.unfinished
    }

    /// How many chunks in range are still to be read or drawn (a few on a small move, hundreds
    /// when a whole view is coming in).
    pub fn todo(&self) -> usize {
        self.todo
    }

    /// How many tiles of the low-detail land are still to come (developer builds time the loading by it).
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    pub fn far_left(&self) -> usize {
        self.far_left
    }

    /// Developer builds, for the log of a run's frames: the tiles of the land further out still to come, the jobs waiting (to
    /// read a chunk, to make its mesh, the land further out) and those at work, and with `MCTK_DEV_HOLES` the saved chunks in
    /// reach for which nothing is drawn (-1: not counted).
    #[cfg(debug_assertions)]
    pub fn dev_left(&self) -> [i32; 6] {
        static HOLES: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("MCTK_DEV_HOLES").is_some());
        let mut n = [self.far_left as i32, 0, 0, 0, 0, -1];
        {
            let w = self.jobs.waiting();
            for id in w.jobs.keys() {
                n[match id.0 { Kind::Load => 1, Kind::Far => 3, _ => 2 }] += 1;
            }
            n[4] = w.in_hand as i32;
        }
        if let (true, Some((view, radius)), Ok(up)) = (*HOLES, self.looked, self.uploads.lock()) {
            let reach = lod_reach(radius) - LOD_TILE;
            let near = (-reach..=reach).flat_map(|dz| (-reach..=reach).map(move |dx| (view.0 + dx, view.1 + dz))).filter(|k| within(*k, view, reach));
            n[5] = near
                .filter(|k| {
                    let tile = tile_of(*k).0;
                    let t = self.lods.get(&tile);
                    let blocks = self.left.contains(k) || self.shown.contains_key(k) && !up.add.contains_key(k);
                    let land = t.is_some_and(|t| t.drawn > 0) && !up.lod_add.get(&tile).is_some_and(|(bare, _)| *bare);
                    !self.not_saved(*k) && !blocks && !land
                })
                .count() as i32;
        }
        n
    }

    /// The chunks whose blocks are meshed and on the GPU already (not waiting to be sent).
    pub fn on_gpu(&self) -> std::collections::HashSet<Key> {
        let Ok(up) = self.uploads.lock() else { return Default::default() };
        // (Not those deleted, which are drawn with nothing in them.)
        self.shown.keys().copied().filter(|k| !up.add.contains_key(k) && !self.absent.contains(k)).collect()
    }

    /// Takes in what the workers finished and asks for the chunks within `radius` of `at` (in
    /// blocks) not read yet, nearest first; drops those well out of range. Asks egui to draw
    /// again while there is work going on.
    pub fn update(&mut self, ctx: &egui::Context, at: (f32, f32), radius: i32) {
        self.wake.get_or_insert_with(|| ctx.clone());
        self.resend_if_lost();
        let view = chunk_at(at);
        // (Where the land further out is not looked at, nothing comes in the place of what was left behind.)
        let far = std::mem::take(&mut self.far_on);
        if let (false, false, Ok(mut up)) = (far, self.left.is_empty(), self.uploads.lock()) {
            self.left.drain().for_each(|k| up.drop_chunk(k));
        }
        if self.looked != Some((view, radius)) {
            crate::lap!("world: leave behind");
            self.leave_behind(view, radius, far);
        }
        self.jobs.looked_at(false);
        // (Asked before the results are taken in: what is finished after that brings another frame.)
        let busy = self.jobs.busy();
        {
            crate::lap!("world: results");
            while let Ok(done) = self.rx.try_recv() {
                self.take_result(done, view, radius);
            }
        }
        // Chunks the editing tools changed: read again.
        self.read_again();
        {
            crate::lap!("world: ask");
            self.mesh_settled(view, radius);
            if self.looked.replace((view, radius)) != Some((view, radius)) {
                self.ask_for_chunks(view, radius);
            }
        }
        // (Not those around the edge, which are only read.)
        let near = |k: &&Key| within(**k, view, radius);
        let waits = self.pending.iter().filter(near).count();
        self.todo = waits + self.loading.iter().filter(near).count() + self.loaded.keys().filter(|k| near(k) && !self.shown.contains_key(k)).count();
        self.unfinished = self.todo > 0;
        // (Chunks still waiting to be sent to the GPU, see UPLOAD_BUDGET, need frames too.)
        let unsent = self.uploads.lock().is_ok_and(|up| !up.add.is_empty() || !up.lod_add.is_empty());
        if busy || unsent || waits > 0 || self.jobs.busy() {
            ctx.request_repaint();
        } else {
            self.spare.clear();
            self.rest();
        }
    }

    /// For each frame in which nothing is read, as all is here or nobody looks at it: lets go of the region files not used
    /// for a while.
    pub fn rest(&self) {
        let source = self.shared.source.try_lock().ok().and_then(|s| s.clone());
        if let Some(Ok(Source::Java { regions, ent_regions, .. })) = source.as_deref() {
            regions.let_go_unused(REGION_UNUSED);
            ent_regions.let_go_unused(REGION_UNUSED);
        }
    }

    /// The view is somewhere else: the chunks out of range there are dropped (with a margin, so moving back and forth does not
    /// read them again; with the land further out, `far`, they are drawn till that is there), and the work still waiting for
    /// them is given up. (It went before all that is in view now: a chunk read is made into its mesh before the next one is
    /// read.)
    fn leave_behind(&mut self, view: Key, radius: i32, far: bool) {
        let given_up = self.jobs.look_from(view, |(kind, key)| match kind {
            Kind::Ghost => true,
            Kind::Far => tile_wanted(tile_off(key, view), radius),
            Kind::Again => within(key, view, radius + MARGIN),
            Kind::Mesh => within(key, view, radius),
            Kind::Load => within(key, view, radius + 1),
        });
        for (kind, key) in given_up {
            match kind {
                Kind::Again | Kind::Load => {
                    self.loading.remove(&key);
                }
                // (For when it comes into range again.)
                Kind::Mesh => {
                    self.pending.insert(key);
                }
                Kind::Far => {
                    if let Some(t) = self.lods.get_mut(&key) {
                        t.asked = None;
                    }
                    self.lod_looked = None;
                }
                Kind::Ghost => {}
            }
        }
        // (With a smaller Distance set, all that is out of it now is left behind: gone at once, there was a ring of sky.)
        let reached = self.looked.map_or(radius, |(_, before)| before.max(radius));
        self.left_reach = if self.left.is_empty() { reached } else { self.left_reach.max(reached) };
        // (One saved just now is not loaded, but still drawn as it was.)
        let gone: Places = self.loaded.keys().chain(self.shown.keys()).copied().filter(|k| !within(*k, view, radius + MARGIN)).collect();
        if let (false, Ok(mut up)) = (gone.is_empty(), self.uploads.lock()) {
            for &k in &gone {
                if far && (self.shown.contains_key(&k) || self.left.contains(&k)) {
                    up.add.remove(&k);
                    self.left.insert(k);
                } else {
                    up.drop_chunk(k);
                }
            }
        }
        // (A good deal further than `look_far` keeps them: it is not looked at here. Back where it was looked at last, it is gone
        // through again: those let go of on the flat map in between stayed away.)
        self.drop_tiles(view, lod_reach(radius) + 32);
        self.lod_looked = self.lod_looked.filter(|looked| *looked == (view, radius));
        let mut left = Vec::with_capacity(gone.len() * 2);
        for &k in &gone {
            left.extend(self.loaded.remove(&k));
            left.extend(self.shown_src.remove(&k));
            self.rev += 1;
            self.shown.remove(&k);
            self.pending.remove(&k);
            self.posed = self.posed.take().filter(|p| p.key != k);
        }
        if !left.is_empty() {
            let_go(left);
        }
        self.absent.retain(|k| within(*k, view, radius + MARGIN));
        self.gens.retain(|k, _| within(*k, view, radius + MARGIN));
    }

    /// Takes in what a worker finished.
    fn take_result(&mut self, done: Done, view: Key, radius: i32) {
        match done {
            // (Out of range by now: it would be dropped again, and the chunks beside it made anew for nothing.)
            Done::Loaded(key, _) | Done::Again(key, ..) if !within(key, view, radius + MARGIN) => {
                self.loading.remove(&key);
            }
            Done::Loaded(key, Some((blocks, land))) => {
                self.loading.remove(&key);
                self.keep_land(key, Some(land));
                self.take_in(key, Arc::new(blocks));
                self.pending.insert(key);
            }
            Done::Again(key, version, blocks, land, mesh) => {
                self.loading.remove(&key);
                self.keep_land(key, Some(land));
                // (Gone out of range and wanted again meanwhile: the chunks beside it may have changed unseen.)
                let dropped = !self.loaded.contains_key(&key);
                self.take_in(key, blocks.clone());
                // (A mesh asked for meanwhile is of the chunk as it was.)
                if dropped || self.gens.get(&key) != Some(&version) {
                    self.pending.insert(key);
                }
                self.hand_on(key, version, mesh, blocks, true);
            }
            Done::Loaded(key, None) => {
                self.loading.remove(&key);
                self.absent.insert(key);
                self.keep_land(key, None);
                // A chunk that was drawn and is gone now (deleted): its mesh goes, and its
                // neighbors' faces toward it show again.
                self.rev += 1;
                // (Or it was gone while the view was elsewhere, and is drawn still.)
                if let (true, Ok(mut up)) = (self.left.remove(&key), self.uploads.lock()) {
                    up.drop_chunk(key);
                }
                self.loaded.remove(&key);
                self.shown_src.remove(&key);
                // (There is nothing there now: a mesh with nothing in it. With none, the land further out would be drawn there
                // as it was.)
                if let (true, Ok(mut up)) = (self.shown.contains_key(&key), self.uploads.lock()) {
                    up.put(key, MeshData::new(), true);
                }
                // (Also if it was out of range when it was deleted: one beside it that was still drawn had no side there.)
                for (dx, dz) in BESIDE {
                    let k = (key.0 + dx, key.1 + dz);
                    if self.loaded.contains_key(&k) {
                        self.pending.insert(k);
                    }
                }
            }
            Done::Ghost(version, meshes) => {
                if version == self.ghost_version {
                    if let Ok(mut up) = self.uploads.lock() {
                        up.ghost = Some(meshes);
                    }
                }
            }
            Done::Far(tile, mesh) => self.take_tile(tile, mesh, view, radius),
            Done::Meshed(key, version, blocks, mesh) => self.hand_on(key, version, mesh, blocks, false),
        }
    }

    /// Asks for the meshes of the chunks in range to be meshed (again): each once all its neighbors have been read or found
    /// empty, those out of range too, so a chunk is meshed once. (Made without the neighbors out of range, those at the edge had
    /// a wall down to the bottom of the world there, and were made again a chunk further on: of all the view flew over there
    /// were twice as many meshes, and three times the faces. One being read again gets its new mesh with that. Those further out
    /// that a chunk still drawn there lies beside are not waited for: they are not read.)
    fn mesh_settled(&mut self, view: Key, radius: i32) {
        if self.pending.is_empty() {
            return;
        }
        // (Out of range only what is drawn already, and was changed.)
        let wanted = |k: Key| within(k, view, radius) || self.shown.contains_key(&k);
        let settled = |k: Key| self.loaded.contains_key(&k) || self.absent.contains(&k) || !within(k, view, radius + 1);
        let ready: Vec<Key> = self.pending.iter().copied().filter(|k| wanted(*k) && !self.loading.contains(k) && BESIDE.iter().all(|(dx, dz)| settled((k.0 + dx, k.1 + dz)))).collect();
        for k in &ready {
            self.pending.remove(k);
        }
        self.remesh(&ready);
        self.pending.retain(|k| self.loaded.contains_key(k));
    }

    /// Asks for all the chunks in range that are not read yet, and those around the edge, at once: the workers take the nearest
    /// first, wherever the view has gone meanwhile. (Handed out some for each frame, a long frame left them with nothing to do.)
    fn ask_for_chunks(&mut self, view: Key, radius: i32) {
        let radius = radius + 1;
        let mut jobs = Vec::new();
        for dz in -radius..=radius {
            for dx in -radius..=radius {
                let key = (view.0 + dx, view.1 + dz);
                if dx * dx + dz * dz > radius * radius || self.loaded.contains_key(&key) || self.absent.contains(&key) {
                    continue;
                }
                if self.loading.insert(key) {
                    jobs.push(Job::Load(key));
                }
            }
        }
        self.jobs.add(jobs);
    }

    /// The low-detail land from `radius` chunks out to [`lod_reach`]: the chunks there read and boiled down on the workers (when
    /// they are not busy with the real blocks; as the view flies, half the time while they are), nearest first, coarser further
    /// out; each tile of `LOD_TILE` x `LOD_TILE` chunks made into a mesh once all its chunks are in (the old mesh stays drawn
    /// till then); those out of reach dropped. The chunks there as real blocks are left out of it on the GPU.
    pub fn update_lod(&mut self, at: (f32, f32), radius: i32) {
        let view = chunk_at(at);
        self.far_on = true;
        if self.lod_looked.replace((view, radius)) != Some((view, radius)) {
            crate::lap!("world: look far");
            self.look_far(view, radius);
        }
        self.jobs.looked_at(true);
        crate::lap!("world: change places");
        self.change_places(view);
        self.far_left = self.lods.values().filter(|t| t.asked.is_some()).count();
    }

    /// Where the real blocks and the land further out change places, what is drawn there goes once the other is on the GPU: a
    /// chunk left behind when its tile is, and a tile wholly in range when all its chunks are. (Gone at once, there was sky till
    /// the other came.)
    fn change_places(&mut self, view: Key) {
        if self.left.is_empty() && self.inside.is_empty() {
            return;
        }
        let Ok(mut up) = self.uploads.lock() else { return };
        let (up, lods, shown, absent) = (&mut *up, &mut self.lods, &self.shown, &self.absent);
        let reach = self.left_reach + MARGIN + LEFT_BEHIND;
        self.left.retain(|&k| {
            let tile = tile_of(k).0;
            // (No tile: it is out of reach. One with nothing in it is drawn too, and one out of date shows the land as it was.)
            let waits = lods.get(&tile).is_some_and(|t| t.drawn == 0 || t.old) || up.lod_add.contains_key(&tile);
            let stays = waits && within(k, view, reach);
            if !stays {
                up.drop_chunk(k);
            }
            stays
        });
        self.inside.retain(|&tile| {
            let there = |k: Key| absent.contains(&k) || shown.contains_key(&k) && !up.add.contains_key(&k);
            let covered = (0..TILE_CHUNKS).all(|i| there(chunk_in(tile, i)));
            if covered {
                up.drop_tile(tile);
                if let Some(t) = lods.get_mut(&tile) {
                    t.start_again();
                }
            }
            !covered
        });
    }

    /// Drops the low-detail tiles more than so many chunks away.
    fn drop_tiles(&mut self, view: Key, reach: i32) {
        let gone: Vec<Key> = self.lods.keys().copied().filter(|k| tile_off(*k, view) > reach as f32).collect();
        if let (false, Ok(mut up)) = (gone.is_empty(), self.uploads.lock()) {
            gone.iter().for_each(|k| up.drop_tile(*k));
        }
        if !gone.is_empty() {
            let_go(gone.iter().filter_map(|k| self.lods.remove(k)).collect::<Vec<_>>());
        }
    }

    /// Goes through the tiles in reach of the view and asks for those that are not there in the detail wanted (the workers take
    /// the nearest first), and drops those out of reach (with a margin).
    fn look_far(&mut self, view: Key, radius: i32) {
        let reach = lod_reach(radius);
        self.drop_tiles(view, reach + LOD_TILE * 2);
        let (middle, across) = (tile_of(view).0, reach / LOD_TILE + 1);
        let mut jobs = Vec::new();
        for key in (-across..=across).flat_map(|dz| (-across..=across).map(move |dx| (middle.0 + dx, middle.1 + dz))) {
            let off = tile_off(key, view);
            if !tile_wanted(off, radius) {
                continue;
            }
            let (past, coming) = (off - radius as f32, self.lods.entry(key).or_default().coming());
            // Kept at its detail near the line between two, so a tile on the line does not flip back and forth. (But in single
            // blocks wherever it lies beside the real ones, those left behind too: larger cells left holes a block high there.)
            let (cell, nearer) = (lod_cell(past), lod_cell(past - MARGIN as f32));
            let coarser = if cell == 1 { 1 } else { lod_cell(past + 2.0) };
            if [cell, coarser, nearer].contains(&coming) {
                continue;
            }
            // (Asked for anew among those left behind, after an edit or with a smaller Distance set, it has them too.)
            let cell = if nearer == 1 && self.blocks_beside(key) { 1 } else { cell };
            let edge = self.edge_of(key);
            self.asked += 1;
            let t = self.lods.entry(key).or_default();
            t.asked = Some((self.asked, cell));
            jobs.push(Job::Far(FarTile { key, number: self.asked, cell, parts: t.parts.clone(), edge, bare: t.drawn == 0 }));
        }
        let inside = |off: f32| off < radius as f32 && !tile_wanted(off, radius);
        self.inside = self.lods.iter().filter(|(k, t)| t.drawn > 0 && inside(tile_off(**k, view))).map(|(k, _)| *k).collect();
        if let (false, Some(c)) = (jobs.is_empty(), &self.wake) {
            c.request_repaint();
        }
        self.jobs.add(jobs);
    }

    /// Whether real blocks are drawn in a low-detail tile, or right beside it.
    fn blocks_beside(&self, tile: Key) -> bool {
        (0..TILE_CHUNKS).map(|i| chunk_in(tile, i)).chain((0..TILE_BESIDE).map(|i| beside_tile(tile, i))).any(|k| self.shown.contains_key(&k))
    }

    /// What the land further out shows of a chunk that was read just now (`None`: nothing is saved there), so it is not read
    /// for that. (Not if it was changed since: it is read once more.)
    fn keep_land(&mut self, key: Key, land: Option<Arc<Land>>) {
        if !self.reread.contains(&key) {
            self.know_land(key, land);
        }
    }

    /// What the land further out has of a chunk from now on. Where that is nothing, the tile beside it ends there: drawn before
    /// that was known, it is made anew. (Its walls there were as dark as the sea is deep, and did not go down to the bottom.)
    fn know_land(&mut self, key: Key, land: Option<Arc<Land>>) {
        let (tile, place) = tile_of(key);
        let t = self.lods.entry(tile).or_default();
        if t.parts[place].replace(land).is_some() || !t.has_nothing(place) {
            return;
        }
        for (beside, place) in BESIDE.map(|(dx, dz)| tile_of((key.0 + dx, key.1 + dz))) {
            if let Some(t) = self.lods.get_mut(&beside).filter(|t| beside != tile && t.drawn > 0 && !t.has_nothing(place)) {
                t.old = true;
                self.lod_looked = None;
            }
        }
    }

    /// Which of the chunks beside a tile (a bit for each, see [`beside_tile`]) are known to have nothing in them. (Not where the
    /// tile's own chunk has nothing either.)
    fn edge_of(&self, tile: Key) -> u16 {
        let nothing = |k: Key| {
            let (tile, place) = tile_of(k);
            self.lods.get(&tile).is_some_and(|t| t.has_nothing(place))
        };
        let ends = |i: &usize| {
            let (beside, (dx, dz)) = (beside_tile(tile, *i), BESIDE[*i / LOD_TILE as usize]);
            nothing(beside) && !nothing((beside.0 - dx, beside.1 - dz))
        };
        (0..TILE_BESIDE).filter(ends).fold(0, |edge, i| edge | 1 << i)
    }

    /// Takes in a tile a worker finished: what was read of it, and its mesh if it is the one asked for last and still wanted.
    /// Where nothing is drawn of the tile yet it is taken all the same, if it is in reach. (As the view flew on, it was asked for
    /// in another size, or was wholly in range by then: thrown away, that left sky ahead till the next one or the blocks came.)
    fn take_tile(&mut self, tile: FarTile, mesh: MeshData, view: Key, radius: i32) {
        let Some(t) = self.lods.get(&tile.key) else { return };
        let as_it_is = tile.number > t.changed;
        if as_it_is {
            let news = tile.parts.into_iter().enumerate().filter(|(i, _)| t.parts[*i].is_none());
            for (i, land) in news.filter_map(|(i, land)| Some((i, land?))).collect::<Vec<_>>() {
                self.know_land(chunk_in(tile.key, i), land);
            }
        }
        // (That the land ends beside it was found out while it was made: it is made once more.)
        let old = self.edge_of(tile.key) & !tile.edge != 0;
        let Some(t) = self.lods.get_mut(&tile.key) else { return };
        let last = t.asked.is_some_and(|(number, _)| number == tile.number);
        if last {
            t.asked = None;
        }
        let (off, bare) = (tile_off(tile.key, view), t.drawn == 0);
        let wanted = tile_wanted(off, radius);
        if !(last && wanted || bare && as_it_is && off <= lod_reach(radius) as f32) {
            return;
        }
        // (It goes once all its chunks are there.)
        if !wanted {
            self.inside.insert(tile.key);
        }
        (t.drawn, t.old) = (tile.cell, old);
        if old {
            self.lod_looked = None;
        }
        let Ok(mut up) = self.uploads.lock() else { return };
        if mesh.is_empty() {
            up.drop_tile(tile.key);
        } else {
            up.put_tile(tile.key, mesh, bare);
        }
    }

    /// The lines in the world for this frame (see `street_view::gather_lines`).
    pub fn set_lines(&self, lines: Vec<([f32; 3], [f32; 3], egui::Color32)>) {
        if let Ok(mut l) = self.lines.lock() {
            *l = lines;
        }
    }

    /// The block (as a map block number) at a spot, where its chunk is loaded.
    pub fn block_at(&self, x: i32, y: i32, z: i32) -> Option<u16> {
        let b = self.loaded.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        Some(b.get(x.rem_euclid(16) as usize, y, z.rem_euclid(16) as usize))
    }

    /// A chunk's blocks: as they are now (what was changed and is not saved too), or as they are drawn still, while one that
    /// was saved is read again.
    fn there(&self, chunk: Key) -> Option<&Arc<Blocks>> {
        self.loaded.get(&chunk).or_else(|| self.shown_src.get(&chunk))
    }

    /// How high a column stands by the blocks there (see [`World::there`]): `None` where its chunk is not read in, and in it
    /// (or where there is no chunk) `None` where there is nothing.
    pub(crate) fn column(&mut self, x: i32, z: i32) -> Option<Option<crate::street_view::Column>> {
        let key = (x.div_euclid(16), z.div_euclid(16));
        let Some(b) = self.there(key).cloned() else { return self.absent.contains(&key).then_some(None) };
        let (cx, cz) = (x.rem_euclid(16) as usize, z.rem_euclid(16) as usize);
        let (t, i) = (b.tops(), cz * 16 + cx);
        if t.any[i] < b.min_section * 16 {
            return Some(None);
        }
        let mut top = |y: i32| {
            let id = b.get(cx, y, cz);
            let info = *self.infos.entry(id).or_insert_with(|| info_of(id));
            y as f32 + if matches!(info.shape, Shape::Liquid { .. }) { info.level } else { self.shape_box(id).map_or(1.0, |(_, hi)| hi[1]) }
        };
        let any = top(t.any[i]);
        let solid = if t.solid[i] == t.any[i] { any } else { top(t.solid[i]) };
        // (Leaves over nothing are the ground there, as in the picture of the map.)
        let ground = if t.ground[i] < b.min_section * 16 { any } else if t.ground[i] == t.solid[i] { solid } else { top(t.ground[i]) };
        Some(Some(crate::street_view::Column { ground, solid, top: any }))
    }

    /// The highest block in a chunk that a camera must not come into, where it is read in.
    pub(crate) fn highest_in(&self, chunk: Key) -> Option<i32> {
        self.there(chunk).map(|b| b.tops().highest)
    }

    /// The box around a block's shape, in the block (0 to 1 a side; `None` for air and water):
    /// the game's model's box, the box around what is drawn for a chest, head or the like, else
    /// the shape guessed from its name. Once worked out per block.
    fn shape_box(&mut self, id: u16) -> Option<([f32; 3], [f32; 3])> {
        if let Some(b) = self.shapes.get(&id) {
            return *b;
        }
        let info = *self.infos.entry(id).or_insert_with(|| info_of(id));
        let found = shape_box_of(id, info);
        self.shapes.insert(id, found);
        found
    }
}

/// See [`World::shape_box`].
fn shape_box_of(id: u16, info: Info) -> Option<([f32; 3], [f32; 3])> {
    if matches!(info.shape, Shape::Air | Shape::Liquid { .. }) {
        return None;
    }
    // Drawn in code (chests, heads, banners...): the box around what is drawn.
    if info.entity {
        let drawn = world::block_name(id).and_then(|name| {
            let base = name.split(['#', '@']).next().unwrap_or(&name).to_string();
            crate::entities::block_entity(&base, world::block_props(id).as_deref().unwrap_or(""), None)
        });
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for q in drawn.iter().flatten() {
            for c in q.pos {
                for k in 0..3 {
                    lo[k] = lo[k].min(c[k]);
                    hi[k] = hi[k].max(c[k]);
                }
            }
        }
        if lo[0] <= hi[0] {
            return Some((lo.map(|v| v.clamp(-1.0, 2.0)), hi.map(|v| v.clamp(-1.0, 2.0))));
        }
    }
    // The game's model for its state (signs keep a block entity for their text but are drawn
    // from their model, so whatever `info` says).
    if let Some(b) = baked_of(id) {
        if b.lo[0] <= b.hi[0] {
            return Some((b.lo, [b.hi[0], b.hi[1].max(b.lo[1] + 0.02), b.hi[2]]));
        }
    }
    match info.shape {
        Shape::Air | Shape::Liquid { .. } => None,
        Shape::Cross => Some(([0.2, 0.0, 0.2], [0.8, 0.8, 0.8])),
        Shape::Post(w, h) => Some(([0.5 - w, 0.0, 0.5 - w], [0.5 + w, h, 0.5 + w])),
        Shape::Decal => Some(([0.0; 3], [1.0, 0.06, 1.0])),
        Shape::Cube(h) => Some(([0.0; 3], [1.0, h, 1.0])),
    }
}

/// Where along a ray from `eye` along `dir` it enters the box `lo`..`hi` (`None`: it misses).
fn ray_box_t(eye: [f32; 3], dir: [f32; 3], lo: [f32; 3], hi: [f32; 3]) -> Option<f32> {
    let (mut near, mut far) = (0.0f32, f32::INFINITY);
    for k in 0..3 {
        if dir[k].abs() < 1e-9 {
            if eye[k] < lo[k] || eye[k] > hi[k] {
                return None;
            }
            continue;
        }
        let (a, b) = ((lo[k] - eye[k]) / dir[k], (hi[k] - eye[k]) / dir[k]);
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    (near <= far).then_some(near)
}

/// An entity's box, as the game sizes it: half its width and its height (blocks), roughly.
pub fn entity_size(e: &mctk_nbt::Tag) -> (f32, f32) {
    let id = e.get("id").and_then(mctk_nbt::Tag::as_str).unwrap_or("").trim_start_matches("minecraft:");
    let baby = e.get("IsBaby").and_then(mctk_nbt::Tag::as_i64).unwrap_or(0) != 0 || e.get("Age").and_then(mctk_nbt::Tag::as_i64).is_some_and(|a| a < 0);
    let (w, h): (f32, f32) = match id {
        "zombie" | "husk" | "drowned" | "skeleton" | "stray" | "bogged" | "parched" | "zombified_piglin" | "piglin" | "piglin_brute" | "player" | "villager" | "zombie_villager" | "wandering_trader" | "witch" | "pillager" | "vindicator" | "evoker" | "illusioner" | "creaking" => (0.6, 1.95),
        "wither_skeleton" => (0.7, 2.4),
        "enderman" => (0.6, 2.9),
        "creeper" => (0.6, 1.7),
        "armor_stand" => (0.5, 1.975),
        "iron_golem" => (1.4, 2.7),
        "snow_golem" => (0.7, 1.9),
        "cow" | "mooshroom" | "pig" | "sheep" | "goat" => (0.9, 1.4),
        "horse" | "donkey" | "mule" | "skeleton_horse" | "zombie_horse" | "camel" => (1.4, 1.6),
        "chicken" | "parrot" => (0.4, 0.7),
        "cat" | "ocelot" | "rabbit" | "fox" | "wolf" | "armadillo" => (0.6, 0.85),
        "spider" => (1.4, 0.9),
        "cave_spider" => (0.7, 0.5),
        "cod" | "salmon" | "pufferfish" | "tropical_fish" | "bat" | "bee" | "allay" | "vex" | "silverfish" | "endermite" | "frog" | "tadpole" | "axolotl" => (0.5, 0.5),
        "slime" | "magma_cube" => {
            let s = (e.get("Size").and_then(mctk_nbt::Tag::as_i64).unwrap_or(0) + 1) as f32 * 0.52;
            (s, s)
        }
        "ghast" | "happy_ghast" => (4.0, 4.0),
        "item" => (0.25, 0.25),
        _ => (0.8, 1.2),
    };
    let k = if baby { 0.5 } else { 1.0 };
    (w * k / 2.0, h * k)
}

impl World {
    /// The saved data of the block entity at a spot (a chest's items...), where loaded.
    pub fn block_entity_at(&self, x: i32, y: i32, z: i32) -> Option<Arc<mctk_nbt::Tag>> {
        let b = self.loaded.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        b.extras.get(&(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)).cloned()
    }

    /// The entity under a point on the screen, nearer than `before` blocks along the pointer's
    /// ray (the block it is on), with how far it is. (Riders are pointed at where they sit.)
    pub fn pick_entity(&self, cam: &Camera, at: Pos2, before: f32) -> Option<Arc<mctk_nbt::Tag>> {
        let (eye, dir) = cam.ray(at);
        let mut best: Option<(f32, &Arc<mctk_nbt::Tag>)> = None;
        for b in self.loaded.values() {
            for (e, p, r, h) in &b.seen().all {
                if let Some(t) = ray_box_t(eye, dir, [p[0] - r, p[1], p[2] - r], [p[0] + r, p[1] + h, p[2] + r]) {
                    if t < before && best.as_ref().is_none_or(|(bt, _)| t < *bt) {
                        best = Some((t, e));
                    }
                }
            }
        }
        // (Of several in the very same place the one an edit changes: see `standing_at` in edit/tools.rs. Riders go by their
        // seat, players by their file.)
        let (_, e) = best?;
        let own = |e: &mctk_nbt::Tag| !is_rider(e) && e.get("MctkPlayer").is_none();
        let last = entity_pos(e).filter(|_| own(e)).and_then(|at| {
            let b = self.loaded.get(&((at[0] / 16.0).floor() as i32, (at[2] / 16.0).floor() as i32))?;
            b.seen().all.iter().map(|(o, ..)| o).rfind(|o| own(o) && entity_pos(o) == Some(at))
        });
        Some(last.unwrap_or(e).clone())
    }

    /// The barriers within `reach` blocks of `at` that can be seen from `eye` (nothing but air,
    /// see-through blocks and other barriers between: a barrier shows through a barrier, as
    /// glass does), nearest last (so the nearest is drawn on top). At most `most`.
    pub fn barriers_near(&mut self, eye: [f32; 3], at: [f32; 3], reach: f32, most: usize) -> Vec<[i32; 3]> {
        let mut found: Vec<(f32, [i32; 3])> = Vec::new();
        let (cx, cz) = ((at[0] / 16.0).floor() as i32, (at[2] / 16.0).floor() as i32);
        let r = (reach / 16.0).ceil() as i32;
        for dz in -r..=r {
            for dx in -r..=r {
                let Some(b) = self.loaded.get(&(cx + dx, cz + dz)) else { continue };
                for p in &b.barriers {
                    let c = [p[0] as f32 + 0.5, p[1] as f32 + 0.5, p[2] as f32 + 0.5];
                    let d2 = (0..3).map(|k| (c[k] - at[k]).powi(2)).sum::<f32>();
                    if d2 <= reach * reach {
                        found.push(((0..3).map(|k| (c[k] - eye[k]).powi(2)).sum::<f32>(), *p));
                    }
                }
            }
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found.truncate(most * 2);
        let mut seen = Vec::new();
        for (_, p) in found {
            if seen.len() >= most {
                break;
            }
            if self.clear_between(eye, [p[0] as f32 + 0.5, p[1] as f32 + 0.5, p[2] as f32 + 0.5], p) {
                seen.push(p);
            }
        }
        seen.reverse();
        seen
    }

    /// Whether nothing that hides what is behind it (a whole, opaque block) is between `from`
    /// and the block `to` (whose middle is `end`).
    pub fn clear_between(&mut self, from: [f32; 3], end: [f32; 3], to: [i32; 3]) -> bool {
        let d = [end[0] - from[0], end[1] - from[1], end[2] - from[2]];
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let steps = (len * 3.0).ceil() as i32;
        let mut last = [i32::MIN; 3];
        for s in 1..steps {
            let t = s as f32 / steps as f32;
            let q = [(from[0] + d[0] * t).floor() as i32, (from[1] + d[1] * t).floor() as i32, (from[2] + d[2] * t).floor() as i32];
            if q == last || q == to {
                continue;
            }
            last = q;
            if let Some(id) = self.block_at(q[0], q[1], q[2]) {
                if id != 0 && self.infos.entry(id).or_insert_with(|| info_of(id)).solid {
                    return false;
                }
            }
        }
        true
    }

    /// The lingering potion clouds within `reach` blocks of `at` (those in loaded chunks), as
    /// the game would show them: where, how wide, the color of their particles, and whether the
    /// particles are shown.
    pub fn clouds_near(&self, at: [f32; 3], reach: f32) -> Vec<CloudView> {
        let mut out = Vec::new();
        let (cx, cz) = ((at[0] / 16.0).floor() as i32, (at[2] / 16.0).floor() as i32);
        let r = (reach / 16.0).ceil() as i32;
        for dz in -r..=r {
            for dx in -r..=r {
                let Some(b) = self.loaded.get(&(cx + dx, cz + dz)) else { continue };
                out.extend(b.seen().clouds.iter().filter(|c| (0..3).map(|k| (c.pos[k] - at[k]).powi(2)).sum::<f32>() <= reach * reach).cloned());
            }
        }
        out
    }

    /// The mobs with status effects within `reach` blocks of `at`, whose effects show particles
    /// (as the game shows the swirls around them): where each stands, its size and the mix of
    /// its effects' colors.
    pub fn effect_mobs_near(&self, at: [f32; 3], reach: f32) -> Vec<MobEffectsView> {
        let mut out = Vec::new();
        let (cx, cz) = ((at[0] / 16.0).floor() as i32, (at[2] / 16.0).floor() as i32);
        let r = (reach / 16.0).ceil() as i32;
        for dz in -r..=r {
            for dx in -r..=r {
                let Some(b) = self.loaded.get(&(cx + dx, cz + dz)) else { continue };
                out.extend(b.seen().effects.iter().filter(|m| (0..3).map(|k| (m.pos[k] - at[k]).powi(2)).sum::<f32>() <= reach * reach).cloned());
            }
        }
        out
    }

    /// The entities with names in view (where their names show), and the names.
    pub fn named_entities(&self) -> Vec<([f32; 3], String)> {
        self.loaded.values().flat_map(|b| b.seen().named.iter().cloned()).collect()
    }
}

/// What the viewer asks of a chunk's entities every frame, worked out once from the chunk's
/// (riders included): each entity with where it stands and its size (for pointing at), the named
/// ones, the potion clouds and the mobs with effect particles.
#[derive(Default)]
struct Seen {
    all: Vec<(Arc<mctk_nbt::Tag>, [f32; 3], f32, f32)>,
    named: Vec<([f32; 3], String)>,
    clouds: Vec<CloudView>,
    effects: Vec<MobEffectsView>,
}

impl Blocks {
    /// Its entities as the viewer uses them (see [`Seen`]), worked out when first wanted.
    fn seen(&self) -> &Seen {
        self.seen.get_or_init(|| {
            let mut s = Seen::default();
            for e in with_riders(&self.entities).iter() {
                let Some(pos) = entity_pos(e) else { continue };
                let (radius, height) = entity_size(e);
                s.all.push((e.clone(), pos, radius, height));
                let Some(c) = e.as_compound() else { continue };
                if let Some(name) = crate::naming::mob_name(c) {
                    s.named.push(([pos[0], pos[1] + height + 0.3, pos[2]], name));
                }
                if c.get("id").and_then(mctk_nbt::Tag::as_str) == Some("minecraft:area_effect_cloud") {
                    let rad = e.get("Radius").and_then(mctk_nbt::Tag::as_f64).unwrap_or(3.0) as f32;
                    // Its effects, in either layout (named or numbered).
                    let list = e.get("potion_contents").and_then(|c| c.get("custom_effects")).or_else(|| e.get("Effects")).and_then(mctk_nbt::Tag::as_list);
                    let effects: Vec<(String, i64)> = list
                        .map(|l| {
                            l.iter()
                                .filter_map(|t| {
                                    let id = match t.get("id").or_else(|| t.get("Id"))? {
                                        mctk_nbt::Tag::String(s) => s.clone(),
                                        n => crate::effects::java_effect_name(n.as_i64()?)?.to_string(),
                                    };
                                    let amp = t.get("amplifier").or_else(|| t.get("Amplifier")).and_then(mctk_nbt::Tag::as_i64).unwrap_or(0);
                                    Some((id, amp + 1))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let color = crate::cloud::mixed_color(effects.iter().map(|(id, level)| (id.as_str(), *level)));
                    s.clouds.push(CloudView { pos, radius: rad, color, visible: !crate::cloud::particles_hidden(e) });
                    continue;
                }
                let effects = crate::effects::read(c, crate::effects::Holder::Mob);
                if effects.is_empty() {
                    continue;
                }
                // The stored list, to see which effects show particles (one that does not says so;
                // ambient ones are the beacon's, faint, and left out too).
                let raw = ["active_effects", "ActiveEffects", "mobEffects"].iter().find_map(|k| c.get(*k).and_then(mctk_nbt::Tag::as_list));
                let shown: Vec<(&str, i64)> = effects
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| {
                        let flag = raw.and_then(|l| l.get(*i)).and_then(|t| t.get("show_particles").or_else(|| t.get("ShowParticles"))).and_then(mctk_nbt::Tag::as_i64);
                        flag != Some(0)
                    })
                    .map(|(_, e)| (e.id.as_str(), e.amplifier + 1))
                    .collect();
                if !shown.is_empty() {
                    s.effects.push(MobEffectsView { pos, radius, height, color: crate::cloud::mixed_color(shown.into_iter()) });
                }
            }
            s
        })
    }
}
/// Where an entity stands (its `Pos`).
fn entity_pos(e: &mctk_nbt::Tag) -> Option<[f32; 3]> {
    let l = e.get("Pos")?.as_list()?;
    let n = |i: usize| l.get(i).and_then(mctk_nbt::Tag::as_f64).map(|v| v as f32);
    Some([n(0)?, n(1)?, n(2)?])
}

/// How far along the pointer's ray a block hit is (for an entity to be in front of it or not).
pub fn hit_distance(cam: &Camera, at: Pos2, hit: &Hit) -> f32 {
    let (eye, dir) = cam.ray(at);
    let (x, z) = (hit.x as f32, hit.z as f32);
    ray_box_t(eye, dir, [x + hit.xz[0], hit.y0, z + hit.xz[2]], [x + hit.xz[1], hit.y1, z + hit.xz[3]]).unwrap_or(f32::INFINITY)
}

impl World {
    /// The block under a point on the screen: the first block along the ray from the eye (as a
    /// walk through the blocks), water passed through.
    /// With `liquids`, water and lava stop the ray too (as whole blocks).
    pub fn pick_with(&mut self, cam: &Camera, at: Pos2, liquids: bool) -> Option<Hit> {
        let (eye, dir) = cam.ray(at);
        let mut p = [eye[0].floor() as i32, eye[1].floor() as i32, eye[2].floor() as i32];
        let step = dir.map(|d| if d > 0.0 { 1 } else { -1 });
        let next = |k: usize| {
            if dir[k].abs() < 1e-9 {
                f32::INFINITY
            } else if dir[k] > 0.0 {
                (p[k] as f32 + 1.0 - eye[k]) / dir[k]
            } else {
                (p[k] as f32 - eye[k]) / dir[k]
            }
        };
        let mut t = [next(0), next(1), next(2)];
        let delta = dir.map(|d| if d.abs() < 1e-9 { f32::INFINITY } else { 1.0 / d.abs() });
        for _ in 0..1200 {
            if let Some(id) = self.block_at(p[0], p[1], p[2]) {
                if id != 0 {
                    // Outlined around the block's own shape, which the pointer must be on (past
                    // a button or a head on a wall, the ray goes on to what is behind); water
                    // and lava as whole blocks when they are to be picked too.
                    // Kelp and seagrass are liquid-shaped too, but they are blocks to select even when
                    // water itself is gone through.
                    let (is_liquid, sea_plant) = {
                        let info = self.infos.entry(id).or_insert_with(|| info_of(id));
                        (matches!(info.shape, Shape::Liquid { .. }), info.sea_plant)
                    };
                    let liquid = is_liquid && (liquids || sea_plant);
                    // A barrier, a whole block while barriers are shown.
                    let barrier = is_barrier(id);
                    let shape = if liquid || (barrier && self.show_barriers) {
                        Some(([0.0; 3], [1.0; 3]))
                    } else if barrier {
                        None
                    } else {
                        self.shape_box(id)
                    };
                    if let Some((lo, hi)) = shape {
                        let o = [p[0] as f32, p[1] as f32, p[2] as f32];
                        let (a, b) = ([o[0] + lo[0], o[1] + lo[1], o[2] + lo[2]], [o[0] + hi[0], o[1] + hi[1], o[2] + hi[2]]);
                        if ray_hits_box(eye, dir, a, b) {
                            return Some(Hit { x: p[0], y: p[1], z: p[2], y0: a[1], y1: b[1], xz: [lo[0], hi[0], lo[2], hi[2]] });
                        }
                    }
                }
            }
            let k = if t[0] < t[1] { if t[0] < t[2] { 0 } else { 2 } } else if t[1] < t[2] { 1 } else { 2 };
            p[k] += step[k];
            t[k] += delta[k];
        }
        None
    }

    /// Whether there is room to draw (a window shrunk to nothing, minimized, has none: drawing
    /// into it is what the GPU refuses).
    pub fn can_paint(cam: &Camera) -> bool {
        cam.rect.width() >= 2.0 && cam.rect.height() >= 2.0 && cam.rect.is_finite()
    }

    /// The paint callback for this frame: the camera, and what the GPU is to take on.
    /// With `full_bright` everything is evenly lit (to see into dark places), else lit by the
    /// sky and the glowing blocks. `lie`: how much plants are laid down for the camera (see [`Camera::lay`]).
    pub fn paint(&self, cam: &Camera, lie: f32, time: f64, full_bright: bool, daylight: f32) -> egui::PaintCallback {
        paint_callback(
            cam.rect,
            Paint { owner: self.id, lost: self.lost.clone(), view_proj: cam.view_proj(), lay: cam.lay(lie), uploads: self.uploads.clone(), atlas: self.atlas.clone(), time, lines: self.lines.clone(), full_bright, daylight, only: None, eye: cam.eye(), posed: self.posed.as_ref().map(|p| p.e.clone()) },
        )
    }
}

impl World {
    /// The Prune tab's blocks: only the chunks in `only`, evenly lit as the map is, with no
    /// low-detail land or lines. (With none it draws nothing, and still takes on new chunks.)
    pub fn paint_only(&self, cam: &Camera, time: f64, only: std::collections::HashSet<Key>) -> egui::PaintCallback {
        paint_callback(
            cam.rect,
            Paint { owner: self.id, lost: self.lost.clone(), view_proj: cam.view_proj(), lay: cam.lay(1.0), uploads: self.uploads.clone(), atlas: self.atlas.clone(), time, lines: Default::default(), full_bright: true, daylight: 1.0, only: Some(only), eye: cam.eye(), posed: None },
        )
    }
}

/// The world's drawing as what draws the window takes it.
fn paint_callback(rect: Rect, paint: Paint) -> egui::PaintCallback {
    #[cfg(windows)]
    if dx11::in_use() {
        return egui::PaintCallback { rect, callback: Arc::new(paint) };
    }
    egui_wgpu::Callback::new_paint_callback(rect, paint)
}

impl Drop for World {
    fn drop(&mut self) {
        // What still waits is not wanted any more, and the workers end.
        let mut w = self.jobs.waiting();
        w.closed = true;
        w.jobs.clear();
        w.order = Default::default();
        drop(w);
        self.jobs.more.notify_all();
        let_go(std::mem::take(&mut self.loaded));
        let_go(std::mem::take(&mut self.shown_src));
        let_go(std::mem::take(&mut self.lods));
        // (What it has on the graphics card goes before the next frame: see `Gpu::let_go_closed`.)
        if let Some(c) = &self.wake {
            c.request_repaint();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------------------------

const SHADER: &str = r#"
struct U { view_proj: mat4x4<f32>, look: vec4<f32>, lay: vec4<f32> };
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var pics: texture_2d<f32>;
@group(0) @binding(2) var pick: sampler;

struct V {
    // (The same corners give exactly the same depth in every pipeline: inverted lines rely on it.)
    @builtin(position) @invariant pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) bright: f32,
};

// Seen from straight above a plant is a cross of thin lines: there it lies on its back, the top of it away from the
// viewer, and it stands up as the view tilts (u.lay: the turn's cosine and sine, and the way it lies). `at` says where in
// its block the corner is, for the middle of that (see `lying`); 0 for all that is no plant.
fn laid(p: vec3<f32>, at: f32) -> vec3<f32> {
    let k = u32(round(at * 255.0));
    if (k == 0u || u.lay.y == 0.0) {
        return p;
    }
    let up = f32((k - 1u) % 21u) / 16.0 - 0.75;
    let part = (k - 1u) / 21u;
    // (By the side of the middle it is on: a corner may lie right between two blocks.)
    let side = vec2<f32>(f32(part & 1u), f32((part >> 1u) & 1u)) * 0.5 - 0.25;
    let level = p.xz - floor(p.xz - side) - 0.5;
    // (A sunflower's head faces east: turned to the viewer by u.look.zw.)
    var here = level;
    if (part >= 8u) {
        here = vec2<f32>(level.x * u.look.z - level.y * u.look.w, level.x * u.look.w + level.y * u.look.z);
    }
    let along = dot(here, u.lay.zw);
    // (The upper half of a plant two blocks high lies beyond the lower one.)
    let on = along * u.lay.x + up * u.lay.y - along + select(0.0, u.lay.y, part >= 4u);
    let to = p.xz + (here - level) + u.lay.zw * on;
    return vec3<f32>(to.x, p.y - up + up * u.lay.x - along * u.lay.y, to.y);
}

@vertex
fn vs(@location(0) corner: vec3<f32>, @location(1) uv: vec2<f32>, @location(2) color: vec4<f32>, @location(3) light: vec4<f32>) -> V {
    let p = laid(corner, light.w);
    var o: V;
    o.pos = u.view_proj * vec4<f32>(p, 1.0);
    // The upper half of a plant two blocks high is drawn where it joins the lower one, which lies lower: through the wide
    // lens the two came apart. (It stays as near as it is, or a step beyond it would hide it.)
    if (light.w * 255.0 > 84.5 && o.pos.w > 1.0) {
        let low = u.view_proj * vec4<f32>(p.x, p.y - 1.0 + u.lay.x, p.z, 1.0);
        o.pos = vec4<f32>(low.xy / low.w * o.pos.w, o.pos.zw);
    }
    o.uv = uv;
    o.color = color;
    // How bright the corner is: its light as the game dims it (a step of light about a fifth
    // darker each), unless Full Bright (look.x); and darker the more it is tucked in among blocks.
    // The sky's light dimmed by the time of day (look.y: 1 at noon), the glowing blocks' not.
    let lit = max(light.x * u.look.y, light.y);
    let level = select(pow(0.8, (1.0 - lit) * 15.0), 1.0, u.look.x > 0.5);
    o.bright = max(level, 0.04) * (0.55 + 0.45 * light.z);
    return o;
}

@fragment
fn fs_solid(i: V) -> @location(0) vec4<f32> {
    let t = textureSample(pics, pick, i.uv);
    if (t.a < 0.5) {
        discard;
    }
    return vec4<f32>(t.rgb * i.color.rgb * i.bright, 1.0);
}

@fragment
fn fs_line(i: V) -> @location(0) vec4<f32> {
    return vec4<f32>(i.color.rgb * i.color.a, i.color.a);
}

@fragment
fn fs_lod(i: V) -> @location(0) vec4<f32> {
    // Each block's color, lit as the real blocks (by the time of day too).
    return vec4<f32>(i.color.rgb * i.bright, 1.0);
}

@fragment
fn fs_lod_water(i: V) -> @location(0) vec4<f32> {
    let a = i.color.a;
    return vec4<f32>(i.color.rgb * i.bright * a, a);
}

@fragment
fn fs_ghost(i: V) -> @location(0) vec4<f32> {
    let t = textureSample(pics, pick, i.uv);
    if (t.a < 0.1) { discard; }
    let a = 0.55;
    let c = mix(t.rgb * i.color.rgb, vec3<f32>(0.35, 0.85, 1.0), 0.3);
    return vec4<f32>(c * a, a);
}

@fragment
fn fs_water(i: V) -> @location(0) vec4<f32> {
    let t = textureSample(pics, pick, i.uv);
    let a = i.color.a * t.a;
    return vec4<f32>(t.rgb * i.color.rgb * i.bright * a, a);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniform {
    view_proj: [[f32; 4]; 4],
    /// Full Bright (1) or lit by the light (0), how bright the sky is for the time of day (1 at
    /// noon), and the cosine and sine of the turn that shows sunflowers' heads as they are laid down.
    look: [f32; 4],
    /// How plants are laid down (see [`Camera::lay`]).
    lay: [f32; 4],
}

struct GpuChunk {
    vb: wgpu::Buffer,
    water: u32,
}

/// How long a frame may spend sending new meshes to the GPU: a share of the time between frames, but no less than the first
/// and no more than the second. While a whole view waits (`UPLOAD_CROWD` of them: the sending would be what it waits for) no
/// less than the second and no more than the third. (What comes in as the view flies, some hundred at each chunk's edge, goes
/// evenly over the frames till the next: at once, one frame in twenty came too late for a quick screen.)
const UPLOAD_BUDGET: std::time::Duration = std::time::Duration::from_micros(800);
const UPLOAD_BUDGET_CROWD: std::time::Duration = std::time::Duration::from_micros(3000);
const UPLOAD_BUDGET_SLOW: std::time::Duration = std::time::Duration::from_millis(50);
const UPLOAD_CROWD: usize = 300;
/// About how many corners are sent together, before the time they took is looked at.
const UPLOAD_BATCH: usize = 1 << 16;
const VERT_SIZE: u64 = std::mem::size_of::<Vert>() as u64;
/// The corners there is room for in a page: 32 MB of them. (Chunk meshes share a few such buffers: with a pair of buffers for
/// each, binding them was most of the time a frame took. Vulkan's memory comes in powers of two: of what a page of 24 MB took,
/// a quarter was never used.)
const PAGE_VERTS: u32 = ((32 << 20) / VERT_SIZE) as u32 / 4 * 4;
/// How long a page is kept with nothing in it, for the meshes that may be on their way.
const PAGE_EMPTY: std::time::Duration = std::time::Duration::from_secs(3);

/// The free ranges of a page's vertices or indices, by where they start.
#[derive(Default)]
struct Free(Vec<(u32, u32)>);

impl Free {
    fn new(total: u32) -> Self {
        Free(vec![(0, total)])
    }

    /// A range of `n` (the first that is long enough), or None.
    fn take(&mut self, n: u32) -> Option<u32> {
        let i = self.0.iter().position(|&(_, len)| len >= n)?;
        let (start, len) = self.0[i];
        if len == n {
            self.0.remove(i);
        } else {
            self.0[i] = (start + n, len - n);
        }
        Some(start)
    }

    /// Puts a range back, joined to the free ranges next to it.
    fn give(&mut self, start: u32, n: u32) {
        let i = self.0.partition_point(|&(s, _)| s < start);
        self.0.insert(i, (start, n));
        if i + 1 < self.0.len() && self.0[i].0 + self.0[i].1 == self.0[i + 1].0 {
            self.0[i].1 += self.0[i + 1].1;
            self.0.remove(i + 1);
        }
        if i > 0 && self.0[i - 1].0 + self.0[i - 1].1 == self.0[i].0 {
            self.0[i - 1].1 += self.0[i].1;
            self.0.remove(i);
        }
    }
}

/// The room in a page: what of it is free, how much it has (none: the page was let go of), and since when nothing is in it.
#[derive(Default)]
struct PageSpace {
    verts: Free,
    size: u32,
    empty: Option<std::time::Instant>,
}

type Spaces = Arc<Mutex<Vec<PageSpace>>>;

/// Puts something in its place in a list, which gets longer for it if need be.
fn put_at<T: Default>(list: &mut Vec<T>, at: usize, it: T) {
    if list.len() <= at {
        list.resize_with(at + 1, T::default);
    }
    list[at] = it;
}

/// A mesh in a page: its corners from `vbase`, the solid faces' then the water's. Its room is given back when it is
/// dropped.
struct Placed {
    spaces: Spaces,
    page: usize,
    vbase: u32,
    vlen: u32,
    solid: u32,
    water: u32,
    lo: f32,
    hi: f32,
    clear: Option<Clear>,
    parts: Vec<EntPart>,
    /// See [`MeshData::ends`].
    ends: Vec<[u32; 2]>,
}

/// A chunk's see-through faces, kept here as well where one may be seen through another (glass, slime, water in front of
/// other water): they are sent again farthest first as the eye moves from block to block, as the game does it. In the
/// order they were made, water below or behind was painted over what was in front of it.
struct Clear {
    corners: Vec<Vert>,
    spots: Vec<Spot>,
    /// The block of the eye they were last put in order for, no more than one outside the chunk (further off, the order
    /// is the same).
    eye: Option<Spot>,
}

/// How long a frame may spend putting see-through faces in order (the nearest chunks first, the rest in the next frames).
const SORT_BUDGET: std::time::Duration = std::time::Duration::from_micros(800);

impl Clear {
    /// Its corners with the farthest faces' first, for an eye at `eye` in the world, unless they were sent so already.
    /// The chunk's lowest corner is `origin`, and its faces reach from the height `lo` to `hi`.
    fn in_order(&mut self, eye: [f32; 3], origin: [f32; 3], (lo, hi): (f32, f32)) -> Option<Vec<Vert>> {
        let held = |v: f32, lo: f32, hi: f32| v.floor().clamp(lo, hi) as i16;
        let near = [held(eye[0] - origin[0], -1.0, 16.0), held(eye[1], lo.floor() - 1.0, hi.ceil() + 1.0), held(eye[2] - origin[2], -1.0, 16.0)];
        if self.eye.replace(near) == Some(near) {
            return None;
        }
        // By how many blocks each one's block is away, step by step along the sides: whatever a look passes through first
        // is fewer steps away. In a block by how far off the middles of its faces are.
        let mut order: Vec<(u32, f32, usize)> = self
            .corners
            .chunks_exact(4)
            .zip(&self.spots)
            .enumerate()
            .map(|(i, (f, s))| {
                let steps = (0..3).map(|k| u32::from(s[k].abs_diff(near[k]))).sum();
                let mid = middle(f);
                (steps, (0..3).map(|k| (mid[k] - eye[k]).powi(2)).sum(), i)
            })
            .collect();
        order.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)));
        Some(order.into_iter().flat_map(|(_, _, i)| self.corners[i * 4..i * 4 + 4].iter().copied()).collect())
    }
}

impl Placed {
    /// Where the water's corners start.
    fn water_base(&self) -> u32 {
        self.vbase + self.solid / 6 * 4
    }

    /// The solid faces (or the water) of a tile of the land further out, but for its chunks that are drawn as real blocks
    /// (`real`, a bit for each by place): the first corner of each run of them, and how many indices it has.
    fn each_run(&self, real: u16, water: bool, mut draw: impl FnMut(u32, u32)) {
        let base = if water { self.water_base() } else { self.vbase };
        let mut run = 0..0;
        for (place, end) in self.ends.iter().enumerate() {
            let end = end[usize::from(water)];
            if real >> place & 1 == 1 {
                if !run.is_empty() {
                    draw(base + run.start, index_count(run.len()));
                }
                run.start = end;
            }
            run.end = end;
        }
        if !run.is_empty() {
            draw(base + run.start, index_count(run.len()));
        }
    }
}

impl Drop for Placed {
    fn drop(&mut self) {
        if let Ok(mut spaces) = self.spaces.lock() {
            if let Some(p) = spaces.get_mut(self.page) {
                p.verts.give(self.vbase, self.vlen);
            }
        }
        // (It may hold the last of a chunk's mobs.)
        if self.clear.is_some() || !self.parts.is_empty() {
            let_go((self.clear.take(), std::mem::take(&mut self.parts)));
        }
    }
}

/// The meshes on the GPU: where each is in the pages.
#[derive(Default)]
struct Held {
    spaces: Spaces,
    chunks: ByPlace<Placed>,
    lods: ByPlace<Placed>,
    /// Which chunks of a tile are here as real blocks (a bit for each by place, also for one with nothing in it): the land
    /// further out is drawn where they are not. (Cut off at the edge of the range instead, there was sky wherever a chunk had
    /// not come yet, or was gone again.)
    real: ByPlace<u16>,
    /// Which world's chunks and pictures these are (see `World::id`): one set is kept for all
    /// open worlds, so another world drawing here takes it over.
    owner: u64,
    /// That world, as long as it is open (its `World::lost`).
    open: std::sync::Weak<std::sync::atomic::AtomicBool>,
    /// The mob shown otherwise than its chunk was made with: its chunk, and which of [`Placed::parts`] it is.
    posed: Option<(Key, usize)>,
    /// When the last frame began, and how long after the one before it.
    last: Option<(std::time::Instant, std::time::Duration)>,
}

impl Held {
    /// How long frames take, for one that begins now: the shorter of the last two gaps between them. (One long gap alone
    /// is a pause, another tab open for a while, not a computer that draws slowly.)
    fn frame_time(&mut self, now: std::time::Instant) -> std::time::Duration {
        let (gap, before) = self.last.map_or_else(Default::default, |(last, before)| (now - last, before));
        self.last = Some((now, gap));
        gap.min(before)
    }

    /// Lets go of all the meshes.
    fn clear(&mut self) {
        (self.chunks, self.lods, self.real) = Default::default();
    }

    /// Notes that a chunk is here as real blocks, or is not any more.
    fn set_real(&mut self, chunk: Key, here: bool) {
        let (tile, place) = tile_of(chunk);
        let bits = self.real.entry(tile).or_default();
        *bits = *bits & !(1 << place) | u16::from(here) << place;
        if *bits == 0 {
            self.real.remove(&tile);
        }
    }

    /// Where a mob is among the meshes: its chunk, and which of its parts.
    fn find(&self, e: &mctk_nbt::Tag) -> Option<(Key, usize)> {
        let at = entity_pos(e)?;
        let (cx, cz) = ((at[0] / 16.0).floor() as i32, (at[2] / 16.0).floor() as i32);
        // (A rider is saved with its mount, which may stand in the chunk beside.)
        [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)].into_iter().find_map(|(dx, dz)| {
            let key = (cx + dx, cz + dz);
            Some((key, self.chunks.get(&key)?.parts.iter().position(|p| same_one(&p.e, e))?))
        })
    }
}

/// What a graphics API does for the world: keeps its meshes and pictures (`Paint::take_on` says which).
trait Gpu {
    fn held(&mut self) -> &mut Held;
    /// Makes a page with room for this many corners: one more, or in the place of one let go of.
    fn new_page(&mut self, page: usize, corners: u32);
    /// Lets go of a page there is nothing in.
    fn drop_page(&mut self, page: usize);
    fn write_page(&mut self, page: usize, at: u32, corners: &[Vert]);
    /// The same for many, each a page, where in it and the corners.
    fn write_pages(&mut self, parts: &[(usize, u32, &[Vert])]) {
        for &(page, at, corners) in parts {
            self.write_page(page, at, corners);
        }
    }
    /// Makes sure the shared indices reach a mesh of `corners` corners.
    fn index_room(&mut self, corners: usize);
    /// Puts pixels in one mip level of the block texture.
    #[allow(clippy::too_many_arguments)]
    fn write_level(&mut self, mip: u32, x: usize, y: usize, w: usize, h: usize, px: &[u8]);
    /// The paste preview's meshes, in place of those before.
    fn set_ghost(&mut self, meshes: Vec<(Key, MeshData)>);
    /// This frame's lines (none when empty), or those drawn inverted.
    fn set_lines(&mut self, inverted: bool, corners: &[Vert]);

    /// A place for `corners` corners: the page and where in it. A page is made when none has room.
    fn room(&mut self, corners: u32) -> (usize, u32) {
        let spaces = self.held().spaces.clone();
        let mut spaces = spaces.lock().unwrap_or_else(|e| e.into_inner());
        let found = spaces.iter_mut().enumerate().find_map(|(page, p)| p.verts.take(corners).map(|at| (page, at)));
        found.unwrap_or_else(|| {
            // (A mesh bigger than a page gets a page of its own size.)
            let size = PAGE_VERTS.max(corners);
            let mut space = PageSpace { verts: Free::new(size), size, empty: None };
            let at = space.verts.take(corners).unwrap_or(0);
            let page = spaces.iter().position(|p| p.size == 0).unwrap_or(spaces.len());
            self.new_page(page, size);
            put_at(&mut spaces, page, space);
            (page, at)
        })
    }

    /// Lets go of the pages that had nothing in them for so long. (The others keep their numbers.)
    fn let_go_pages(&mut self, after: std::time::Duration) {
        let spaces = self.held().spaces.clone();
        let mut spaces = spaces.lock().unwrap_or_else(|e| e.into_inner());
        for (page, p) in spaces.iter_mut().enumerate() {
            if p.verts.0 != [(0, p.size)] {
                p.empty = None;
            } else if p.empty.get_or_insert_with(std::time::Instant::now).elapsed() >= after {
                *p = PageSpace::default();
                self.drop_page(page);
            }
        }
    }

    /// For each frame, before it: once the world whose meshes these are is closed, all of them go. (It is not drawn any more,
    /// so no drawing would notice: they stayed on the graphics card till another world was drawn.)
    fn let_go_closed(&mut self) {
        let held = self.held();
        if held.owner == 0 || held.open.strong_count() > 0 {
            return;
        }
        (held.owner, held.posed) = (0, None);
        held.clear();
        self.set_ghost(Vec::new());
        self.set_lines(false, &[]);
        self.set_lines(true, &[]);
        self.let_go_pages(std::time::Duration::ZERO);
    }

    /// Sends meshes (each its solid faces' corners, then its water's) into pages with room for them, and gives their lists to
    /// `spare`. `None` for those with nothing in them.
    fn place(&mut self, meshes: Vec<MeshData>, spare: &Spare) -> Vec<Option<Placed>> {
        self.index_room(meshes.iter().map(|m| m.solid.len().max(m.water.len())).max().unwrap_or(0));
        let places: Vec<_> = {
            crate::lap!("send: room");
            meshes.iter().map(|m| (!m.is_empty()).then(|| self.room((m.solid.len() + m.water.len()) as u32))).collect()
        };
        let mut parts: Vec<(usize, u32, &[Vert])> = Vec::with_capacity(meshes.len() * 2);
        for (m, &place) in meshes.iter().zip(&places) {
            let Some((page, at)) = place else { continue };
            parts.push((page, at, &m.solid));
            parts.push((page, at + m.solid.len() as u32, &m.water));
        }
        {
            crate::lap!("send: write");
            self.write_pages(&parts);
        }
        crate::lap!("send: placed");
        let spaces = self.held().spaces.clone();
        let mut left = Vec::new();
        let placed = meshes.into_iter().zip(places).map(|(m, place)| {
            let (page, vbase) = place?;
            let (solid, water) = (m.solid.len(), m.water.len());
            left.extend(spare.give(m.solid));
            let clear = if m.spots.is_empty() {
                left.push(m.water);
                None
            } else {
                Some(Clear { corners: m.water, spots: m.spots, eye: None })
            };
            Some(Placed { spaces: spaces.clone(), page, vbase, vlen: (solid + water) as u32, solid: index_count(solid), water: index_count(water), lo: m.lo, hi: m.hi, clear, parts: m.parts, ends: m.ends })
        });
        let placed = placed.collect();
        left.retain(|list| list.capacity() > 0);
        if !left.is_empty() {
            let_go(left);
        }
        placed
    }
}

/// wgpu's side of it, for a frame.
struct ByWgpu<'a> {
    res: &'a mut Res,
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
}

impl ByWgpu<'_> {
    fn buffer(&self, label: &str, corners: &[Vert]) -> wgpu::Buffer {
        self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: bytemuck::cast_slice(corners), usage: wgpu::BufferUsages::VERTEX })
    }
}

impl Gpu for ByWgpu<'_> {
    fn held(&mut self) -> &mut Held {
        &mut self.res.held
    }

    fn new_page(&mut self, page: usize, corners: u32) {
        let made = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("gpu-world-vertices"), size: u64::from(corners) * VERT_SIZE, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        put_at(&mut self.res.pages, page, Some(made));
    }

    fn drop_page(&mut self, page: usize) {
        self.res.pages[page] = None;
    }

    fn write_page(&mut self, page: usize, at: u32, corners: &[Vert]) {
        let Some(vb) = &self.res.pages[page] else { return };
        self.queue.write_buffer(vb, u64::from(at) * VERT_SIZE, bytemuck::cast_slice(corners));
    }

    /// (Those that follow one another in a page go in one write: each write is a buffer of its own to the graphics card, and
    /// making that took longer than filling it.)
    fn write_pages(&mut self, parts: &[(usize, u32, &[Vert])]) {
        let joined = |a: &(usize, u32, &[Vert]), b: &(usize, u32, &[Vert])| a.0 == b.0 && a.1 + a.2.len() as u32 == b.1;
        for run in parts.chunk_by(joined) {
            let (page, at, _) = run[0];
            let corners: usize = run.iter().map(|part| part.2.len()).sum();
            let (Some(size), Some(vb)) = (wgpu::BufferSize::new(corners as u64 * VERT_SIZE), &self.res.pages[page]) else { continue };
            let Some(mut to) = self.queue.write_buffer_with(vb, u64::from(at) * VERT_SIZE, size) else { continue };
            let mut from = 0;
            for (.., corners) in run {
                let bytes: &[u8] = bytemuck::cast_slice(corners);
                to[from..from + bytes.len()].copy_from_slice(bytes);
                from += bytes.len();
            }
        }
    }

    fn index_room(&mut self, corners: usize) {
        let faces = (corners / 4) as u32;
        if faces > self.res.quads_room {
            self.res.quads_room = faces.next_power_of_two();
            self.res.quads = quad_buffer(self.device, self.res.quads_room);
        }
    }

    fn write_level(&mut self, mip: u32, x: usize, y: usize, w: usize, h: usize, px: &[u8]) {
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &self.res.texture, mip_level: mip, origin: wgpu::Origin3d { x: x as u32, y: y as u32, z: 0 }, aspect: wgpu::TextureAspect::All },
            px,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w as u32 * 4), rows_per_image: Some(h as u32) },
            wgpu::Extent3d { width: w as u32, height: h as u32, depth_or_array_layers: 1 },
        );
    }

    fn set_ghost(&mut self, meshes: Vec<(Key, MeshData)>) {
        self.res.ghost = meshes.into_iter().map(|(_, m)| GpuChunk { vb: self.buffer("gpu-world-ghost", &m.water), water: index_count(m.water.len()) }).collect();
    }

    fn set_lines(&mut self, inverted: bool, corners: &[Vert]) {
        let made = (!corners.is_empty()).then(|| (self.buffer("gpu-world-lines", corners), corners.len() as u32));
        if inverted {
            self.res.inverted = made;
        } else {
            self.res.lines = made;
        }
    }
}

/// The GPU world's pipelines, block texture and chunk meshes, kept with egui's renderer.
struct Res {
    held: Held,
    clear_up: ClearUp,
    /// The pages of meshes (`None`: let go of).
    pages: Vec<Option<wgpu::Buffer>>,
    /// The indices every mesh is drawn with (see [quad_indices]), and how many faces they reach.
    quads: wgpu::Buffer,
    quads_room: u32,
    /// This frame's draws of what is in view, as indirect arguments, and the runs of them in one page: one command draws a
    /// whole run.
    args: Option<wgpu::Buffer>,
    args_room: u32,
    /// The same, for a driver that has no indirect drawing (older OpenGL; else empty).
    direct: Option<Vec<[u32; 5]>>,
    /// Whether one command can draw a run (else each chunk of it is drawn by its own).
    multi: bool,
    runs: [Runs; 4],
    solid: wgpu::RenderPipeline,
    water: wgpu::RenderPipeline,
    lod: wgpu::RenderPipeline,
    lod_water: wgpu::RenderPipeline,
    /// The paste preview: see-through blocks.
    ghost_pipe: wgpu::RenderPipeline,
    ghost: Vec<GpuChunk>,
    line: wgpu::RenderPipeline,
    line_mark: wgpu::RenderPipeline,
    line_invert: wgpu::RenderPipeline,
    /// This frame's lines, and how many corners; and those drawn inverted.
    lines: Option<(wgpu::Buffer, u32)>,
    inverted: Option<(wgpu::Buffer, u32)>,
    uniform: wgpu::Buffer,
    texture: wgpu::Texture,
    bind: wgpu::BindGroup,
}

impl Res {
    /// Draws `count` meshes from `first` in the indirect arguments.
    fn draw_run(&self, pass: &mut wgpu::RenderPass<'static>, args: &wgpu::Buffer, first: u32, count: u32) {
        if let Some(direct) = &self.direct {
            for &[count, _, _, base, _] in &direct[first as usize..(first + count) as usize] {
                pass.draw_indexed(0..count, base as i32, 0..1);
            }
        } else if self.multi {
            pass.multi_draw_indexed_indirect(args, u64::from(first) * 20, count);
        } else {
            for k in first..first + count {
                pass.draw_indexed_indirect(args, u64::from(k) * 20);
            }
        }
    }

    fn new(device: &wgpu::Device, format: wgpu::TextureFormat, indirect: bool) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("gpu-world"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gpu-world"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("gpu-world"), bind_group_layouts: &[&layout], push_constant_ranges: &[] });
        let vertex = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vert>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Unorm16x2, 2 => Unorm8x4, 3 => Unorm8x4],
        };
        let depth_format = egui_wgpu::depth_format_from_bits(24, 0).unwrap_or(wgpu::TextureFormat::Depth24Plus);
        let pipeline_masked = |entry: &str, write: bool, blend: Option<wgpu::BlendState>, topology: wgpu::PrimitiveTopology, compare: wgpu::CompareFunction, write_mask: wgpu::ColorWrites| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("gpu-world"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: std::slice::from_ref(&vertex), compilation_options: Default::default() },
                // Faces seen from behind are left out (the land's tops seen from under it, from
                // a camera in a cave); see-through water and lines are seen from both sides.
                primitive: wgpu::PrimitiveState {
                    topology,
                    front_face: wgpu::FrontFace::Cw,
                    cull_mode: matches!(entry, "fs_solid" | "fs_lod").then_some(wgpu::Face::Back),
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: depth_format,
                    depth_write_enabled: write,
                    depth_compare: compare,
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask })],
                    compilation_options: Default::default(),
                }),
                multiview: None,
                cache: None,
            })
        };
        let pipeline_for = |entry: &str, write: bool, blend: Option<wgpu::BlendState>, topology: wgpu::PrimitiveTopology, compare: wgpu::CompareFunction| {
            pipeline_masked(entry, write, blend, topology, compare, wgpu::ColorWrites::ALL)
        };
        let pipeline = |entry: &str, write: bool, blend: Option<wgpu::BlendState>| pipeline_for(entry, write, blend, wgpu::PrimitiveTopology::TriangleList, wgpu::CompareFunction::Less);
        let solid = pipeline("fs_solid", true, None);
        // Lines in the world: hidden behind blocks, drawn on their surfaces.
        let line = pipeline_for("fs_line", false, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), wgpu::PrimitiveTopology::LineList, wgpu::CompareFunction::LessEqual);
        // Lines that show the colors behind them inverted, as the game's crosshair does: seen
        // on any ground, light or dark.
        let invert = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::OneMinusDst, dst_factor: wgpu::BlendFactor::Zero, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent::OVER,
        };
        // Inverting twice gives back what was there, so where lines cross (or meet end to end)
        // they would leave holes: first each pixel's nearest line goes into the depth buffer
        // (nothing drawn), then a pixel is inverted only by the line whose depth is the one kept:
        // once, however many lines cover it.
        let line_mark = pipeline_masked("fs_line", true, None, wgpu::PrimitiveTopology::LineList, wgpu::CompareFunction::LessEqual, wgpu::ColorWrites::empty());
        let line_invert = pipeline_for("fs_line", false, Some(invert), wgpu::PrimitiveTopology::LineList, wgpu::CompareFunction::Equal);
        let water = pipeline("fs_water", false, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING));
        let lod = pipeline("fs_lod", true, None);
        let lod_water = pipeline("fs_lod_water", false, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING));
        let ghost_pipe = pipeline("fs_ghost", false, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING));
        let uniform = device.create_buffer(&wgpu::BufferDescriptor { label: Some("gpu-world"), size: std::mem::size_of::<Uniform>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let size = crate::street_view::SIZE as u32;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gpu-world-blocks"),
            size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
            mip_level_count: MIPS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("gpu-world"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gpu-world"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        let now = std::time::Instant::now();
        Res { held: Held::default(), clear_up: ClearUp { frame: now, last: now }, pages: Vec::new(), quads: quad_buffer(device, PAGE_VERTS / 4), quads_room: PAGE_VERTS / 4, args: None, args_room: 0, direct: (!indirect).then(Vec::new), multi: device.features().contains(wgpu::Features::MULTI_DRAW_INDIRECT), runs: Default::default(), solid, water, lod, lod_water, ghost_pipe, ghost: Vec::new(), line, line_mark, line_invert, lines: None, inverted: None, uniform, texture, bind }
    }
}

/// A picture and its smaller copies (up to [`MIPS`] levels), each half the last across. Colors
/// come from the pixels that show only (the clear ones are black in the game's pictures: mixed
/// in, leaves turned black at a distance), and a cut-out picture keeps as much of itself drawn in
/// every copy as up close (averaged, a sparse one fell under half opaque and vanished at a
/// distance, as dead bushes did).
pub(crate) fn mip_levels(px: &[u8], w: usize, h: usize) -> Vec<(usize, usize, Vec<u8>)> {
    // How much of a picture is drawn (its pixels at least half opaque, as blocks are cut out).
    let covered = |px: &[u8], scale: f32| px.chunks_exact(4).filter(|p| p[3] as f32 * scale >= 127.5).count() as f32 / (px.len() / 4).max(1) as f32;
    let cut_out = px.chunks_exact(4).any(|p| p[3] < 255);
    let coverage = covered(px, 1.0);
    let mut out = vec![(w, h, px.to_vec())];
    let (mut w, mut h) = (w, h);
    for _ in 1..MIPS {
        {
            if w < 2 || h < 2 {
                break;
            }
            let level = &out.last().expect("a level").2;
            let (nw, nh) = (w / 2, h / 2);
            let mut next = vec![0u8; nw * nh * 4];
            for j in 0..nh {
                for i in 0..nw {
                    let four = [(2 * i, 2 * j), (2 * i + 1, 2 * j), (2 * i, 2 * j + 1), (2 * i + 1, 2 * j + 1)].map(|(a, b)| (b * w + a) * 4);
                    // Color from the pixels that show only (the clear ones are black in the
                    // pictures: mixed in, leaves darkened to black at a distance).
                    let alpha: u32 = four.iter().map(|o| level[o + 3] as u32).sum();
                    for c in 0..3 {
                        let weighted = four.iter().map(|o| level[o + c] as u32 * level[o + 3] as u32).sum::<u32>();
                        next[(j * nw + i) * 4 + c] = match weighted.checked_div(alpha) {
                            Some(v) => v as u8,
                            None => (four.iter().map(|o| level[o + c] as u32).sum::<u32>() / 4) as u8,
                        };
                    }
                    next[(j * nw + i) * 4 + 3] = (alpha / 4) as u8;
                }
            }
            // Averaged, a sparse picture's pixels fall under half opaque and it vanished at a
            // distance (dead bushes): its opacity scaled so as much of it is drawn as up close.
            if cut_out && coverage > 0.0 {
                let (mut lo, mut hi) = (0.0f32, 8.0f32);
                for _ in 0..16 {
                    let mid = (lo + hi) * 0.5;
                    if covered(&next, mid) < coverage {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                for p in next.chunks_exact_mut(4) {
                    p[3] = (p[3] as f32 * hi).round().min(255.0) as u8;
                }
            }
            out.push((nw, nh, next));
            (w, h) = (nw, nh);
        }
    }
    out
}

/// What the last frame's drawing did, for the timing readout (F3 in the 3D view of a developer build).
#[cfg_attr(not(debug_assertions), allow(dead_code))]
pub struct Stats {
    /// Chunks on the GPU, of those in view, and the low-detail tiles drawn.
    pub chunks: std::sync::atomic::AtomicU32,
    pub seen: std::sync::atomic::AtomicU32,
    pub lods: std::sync::atomic::AtomicU32,
    /// Draw calls and indices drawn.
    pub draws: std::sync::atomic::AtomicU32,
    pub indices: std::sync::atomic::AtomicU64,
    /// Microseconds spent sending data to the GPU (`prepare`) and recording the drawing (`paint`).
    pub prepare_us: std::sync::atomic::AtomicU32,
    pub paint_us: std::sync::atomic::AtomicU32,
    /// Chunks and tiles sent to the GPU this frame.
    pub uploaded: std::sync::atomic::AtomicU32,
    /// Microseconds the app's thread worked on the last frame (all of it: the windows, the world, the drawing).
    pub cpu_us: std::sync::atomic::AtomicU32,
    /// Indices of the low-detail land drawn (the solid ones, and the water's).
    pub lod_indices: std::sync::atomic::AtomicU64,
    /// Microseconds the app's own update (the windows and the world) took on the last frame.
    pub update_us: std::sync::atomic::AtomicU32,
}

/// Developer builds: the worst time each labeled scope took since the log line was last written.
#[cfg(debug_assertions)]
pub static LAPS: std::sync::Mutex<Vec<(&'static str, u32, u64, u32)>> = std::sync::Mutex::new(Vec::new());

/// Adds one timing (microseconds) under a label: the worst, the sum and the count are kept.
#[cfg(debug_assertions)]
fn lap_add(label: &'static str, us: u32) {
    if let Ok(mut l) = LAPS.lock() {
        match l.iter_mut().find(|e| e.0 == label) {
            Some(e) => {
                e.1 = e.1.max(us);
                e.2 += u64::from(us);
                e.3 += 1;
            }
            None => l.push((label, us, u64::from(us), 1)),
        }
    }
}

/// Times a scope under a label into [`LAPS`]; use `lap!`.
#[cfg(debug_assertions)]
pub struct Lap(&'static str, std::time::Instant);

#[cfg(debug_assertions)]
impl Lap {
    pub fn new(label: &'static str) -> Self {
        Lap(label, std::time::Instant::now())
    }
}

#[cfg(debug_assertions)]
impl Drop for Lap {
    fn drop(&mut self) {
        lap_add(self.0, self.1.elapsed().as_micros() as u32);
    }
}

/// Records the time since the last mark (or the start of the thread's frame) under a label.
#[cfg(debug_assertions)]
pub fn mark(label: &'static str) {
    thread_local! {
        static LAST: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
    }
    let now = std::time::Instant::now();
    if let Some(last) = LAST.with(|l| l.replace(Some(now))) {
        lap_add(label, now.duration_since(last).as_micros() as u32);
    }
}

/// Times the rest of the scope it is written in (developer builds; nothing in a release build).
#[macro_export]
macro_rules! lap {
    ($label:expr) => {
        #[cfg(debug_assertions)]
        let _lap = $crate::gpu_world::Lap::new($label);
    };
}

/// Times a scope into [`STATS`] `update_us` (developer builds).
#[cfg(debug_assertions)]
pub struct UpdateTimer(std::time::Instant);

#[cfg(debug_assertions)]
impl UpdateTimer {
    pub fn start() -> Self {
        UpdateTimer(std::time::Instant::now())
    }
}

#[cfg(debug_assertions)]
impl Drop for UpdateTimer {
    fn drop(&mut self) {
        STATS.update_us.store(self.0.elapsed().as_micros() as u32, std::sync::atomic::Ordering::Relaxed);
    }
}

pub static STATS: Stats = Stats {
    chunks: std::sync::atomic::AtomicU32::new(0),
    seen: std::sync::atomic::AtomicU32::new(0),
    lods: std::sync::atomic::AtomicU32::new(0),
    draws: std::sync::atomic::AtomicU32::new(0),
    indices: std::sync::atomic::AtomicU64::new(0),
    prepare_us: std::sync::atomic::AtomicU32::new(0),
    paint_us: std::sync::atomic::AtomicU32::new(0),
    uploaded: std::sync::atomic::AtomicU32::new(0),
    cpu_us: std::sync::atomic::AtomicU32::new(0),
    lod_indices: std::sync::atomic::AtomicU64::new(0),
    update_us: std::sync::atomic::AtomicU32::new(0),
};
struct Paint {
    /// The world drawing (`World::id`), and where to tell it its chunks were dropped.
    owner: u64,
    lost: Arc<std::sync::atomic::AtomicBool>,
    view_proj: [[f32; 4]; 4],
    lay: [f32; 4],
    uploads: Arc<Mutex<Uploads>>,
    atlas: Arc<Mutex<Atlas>>,
    time: f64,
    lines: Arc<Mutex<Vec<([f32; 3], [f32; 3], egui::Color32)>>>,
    full_bright: bool,
    daylight: f32,
    /// Draw only these chunks (all there are with `None`).
    only: Option<std::collections::HashSet<Key>>,
    /// Where it is all seen from.
    eye: [f32; 3],
    /// The mob being turned, as it is turned now (see [`World::pose`]).
    posed: Option<Arc<mctk_nbt::Tag>>,
}

/// Whether a box is at least partly inside the view (tested against the six sides of the view
/// taken from its matrix).
fn in_view(m: &[[f32; 4]; 4], lo: [f32; 3], hi: [f32; 3]) -> bool {
    let row = |r: usize| [m[0][r], m[1][r], m[2][r], m[3][r]];
    let (r0, r1, r2, r3) = (row(0), row(1), row(2), row(3));
    let planes = [
        [r3[0] + r0[0], r3[1] + r0[1], r3[2] + r0[2], r3[3] + r0[3]],
        [r3[0] - r0[0], r3[1] - r0[1], r3[2] - r0[2], r3[3] - r0[3]],
        [r3[0] + r1[0], r3[1] + r1[1], r3[2] + r1[2], r3[3] + r1[3]],
        [r3[0] - r1[0], r3[1] - r1[1], r3[2] - r1[2], r3[3] - r1[3]],
        [r2[0], r2[1], r2[2], r2[3]],
    ];
    planes.iter().all(|p| {
        // The corner furthest along the plane's normal.
        let x = if p[0] >= 0.0 { hi[0] } else { lo[0] };
        let y = if p[1] >= 0.0 { hi[1] } else { lo[1] };
        let z = if p[2] >= 0.0 { hi[2] } else { lo[2] };
        p[0] * x + p[1] * y + p[2] * z + p[3] >= 0.0
    })
}

/// Draws that follow one another in one page (page, first, how many).
type Runs = Vec<(usize, u32, u32)>;

/// This frame's draws of what is in view, as indirect arguments (index count, 1, 0, first corner, 0), and the runs of them in
/// the order they are drawn: the blocks, the land further out, its water, and the blocks' water.
struct Draws {
    args: Vec<[u32; 5]>,
    runs: [Runs; 4],
}

impl Paint {
    /// Sends the GPU what is new in the world, its pictures and lines, and works out what is in view.
    fn take_on(&self, gpu: &mut impl Gpu) -> Draws {
        let began = std::time::Instant::now();
        let mut uploaded = 0u32;
        // Another world drew here last (an other open world's view): what is on the GPU is its,
        // so it goes, and this world sends its chunks and pictures again. (One that draws for the
        // first time has sent nothing yet: all of its is still waiting.)
        let first = self.uploads.lock().is_ok_and(|up| up.clear);
        let held = gpu.held();
        let frame = held.frame_time(began);
        if held.owner != self.owner {
            held.clear();
            (held.owner, held.open) = (self.owner, Arc::downgrade(&self.lost));
            if !first {
                self.lost.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            gpu.set_ghost(Vec::new());
        }
        let held = gpu.held();
        if let Ok(mut up) = self.uploads.lock() {
            crate::lap!("send: chunks");
            if up.clear {
                held.clear();
                up.clear = false;
            }
            for k in up.remove.drain() {
                held.chunks.remove(&k);
                held.set_real(k, false);
            }
            if let Some(ghost) = up.ghost.take() {
                let mut most = 0;
                gpu.set_ghost(ghost.into_iter().filter(|(_, m)| !m.water.is_empty()).inspect(|(_, m)| most = most.max(m.water.len())).collect());
                gpu.index_room(most);
            }
            for k in up.lod_remove.drain() {
                gpu.held().lods.remove(&k);
            }
            // Only as many as fit in a share of a frame: a crowd of new chunks is sent over a few frames, not in one
            // that stalls (the rest wait in up.add, and World::update asks for another frame).
            let crowd = up.add.len() + up.lod_add.len() > UPLOAD_CROWD;
            let (least, most) = if crowd { (UPLOAD_BUDGET_CROWD, UPLOAD_BUDGET_SLOW) } else { (UPLOAD_BUDGET, UPLOAD_BUDGET_CROWD) };
            let budget = (frame / 6).clamp(least, most);
            let mut order = {
                crate::lap!("send: order");
                up.in_order(|k| self.chunks_off(k)).into_iter().peekable()
            };
            let up = &mut *up;
            while order.peek().is_some() && (uploaded == 0 || began.elapsed() < budget) {
                let (mut keys, mut meshes, mut corners) = (Vec::new(), Vec::new(), 0);
                while corners < UPLOAD_BATCH {
                    let Some((far, k)) = order.next() else { break };
                    let Some((_, mesh)) = (if far { up.lod_add.remove(&k) } else { up.add.remove(&k) }) else { continue };
                    corners += mesh.solid.len() + mesh.water.len();
                    keys.push((far, k));
                    meshes.push(mesh);
                }
                uploaded += keys.len() as u32;
                let placed = gpu.place(meshes, &up.spare);
                let held = gpu.held();
                for ((far, k), placed) in keys.into_iter().zip(placed) {
                    if !far {
                        held.set_real(k, true);
                    }
                    let list = if far { &mut held.lods } else { &mut held.chunks };
                    match placed {
                        Some(placed) => list.insert(k, placed),
                        None => list.remove(&k),
                    };
                }
            }
        }
        gpu.let_go_pages(PAGE_EMPTY);
        self.turn(gpu);
        {
            crate::lap!("send: see-through");
            self.put_in_order(gpu);
        }
        // (The workers hold it for a moment at a time: they read the pictures without it.)
        if let Ok(mut atlas) = self.atlas.lock() {
            atlas.send_new(self.time, &mut |mip, [x, y, w, h], px| gpu.write_level(mip, x, y, w, h, px));
        }
        // This frame's lines in the world.
        if let Ok(lines) = self.lines.lock() {
            let uv = { let c = Atlas::white().center(); uv16(c.x, c.y) };
            // The plain lines, and those drawn inverted (marked by their color).
            for invert in [false, true] {
                let verts: Vec<Vert> = lines
                    .iter()
                    .filter(|(_, _, c)| (*c == INVERT_LINE) == invert)
                    .flat_map(|(a, b, c)| {
                        let color = if invert { [255, 255, 255, 255] } else { c.to_srgba_unmultiplied() };
                        [Vert { pos: *a, uv, color, light: LIT }, Vert { pos: *b, uv, color, light: LIT }]
                    })
                    .collect();
                gpu.set_lines(invert, &verts);
            }
        }
        // What is in view, nearest first: what is in front hides what is behind it from the GPU before it is
        // shaded, and the water, drawn farthest first, blends in the right order. Drawn by indirect arguments,
        // a command for each run of chunks in one page (a command for each chunk cost most of a frame).
        crate::lap!("send: lists");
        let held = gpu.held();
        let mut seen: Vec<(i64, &Placed)> = held.chunks.iter().filter(|(k, g)| self.chunk_in_view(**k, g)).map(|(k, g)| (self.chunks_off(*k), g)).collect();
        seen.sort_unstable_by_key(|s| s.0);
        // The land further out, where the chunks are not here as real blocks. (Not where only some chunks are to be drawn.)
        let far = held.lods.iter().filter(|(k, g)| self.only.is_none() && self.tile_in_view(**k, g));
        let mut far: Vec<(i64, u16, &Placed)> = far.map(|(k, g)| (self.chunks_off(mid_chunk(*k)), held.real.get(k).copied().unwrap_or(0), g)).collect();
        let (mut args, mut runs) = (Vec::<[u32; 5]>::new(), <[Runs; 4]>::default());
        let mut add = |list: usize, g: &Placed, base: u32, count: u32| {
            match runs[list].last_mut() {
                Some(run) if run.0 == g.page => run.2 += 1,
                _ => runs[list].push((g.page, args.len() as u32, 1)),
            }
            args.push([count, 1, 0, base, 0]);
        };
        for (_, g) in seen.iter().filter(|(_, g)| g.solid > 0) {
            add(0, g, g.vbase, g.solid);
        }
        // (By page: its colors take the GPU little to work out, whatever hides them, but each page more is a command.)
        far.sort_unstable_by_key(|f| (f.2.page, f.0));
        for (_, real, g) in &far {
            g.each_run(*real, false, |base, count| add(1, g, base, count));
        }
        far.sort_unstable_by_key(|f| std::cmp::Reverse(f.0));
        for (_, real, g) in &far {
            g.each_run(*real, true, |base, count| add(2, g, base, count));
        }
        for (_, g) in seen.iter().rev().filter(|(_, g)| g.water > 0) {
            add(3, g, g.water_base(), g.water);
        }
        {
            use std::sync::atomic::Ordering::Relaxed;
            STATS.chunks.store(held.chunks.len() as u32, Relaxed);
            STATS.seen.store(seen.len() as u32, Relaxed);
            STATS.lods.store(held.lods.len() as u32, Relaxed);
            STATS.draws.store(args.len() as u32, Relaxed);
            let drawn = |list: usize| runs[list].iter().flat_map(|r| &args[r.1 as usize..(r.1 + r.2) as usize]).map(|a| u64::from(a[0])).sum::<u64>();
            STATS.indices.store(drawn(0) + drawn(3), Relaxed);
            STATS.lod_indices.store(drawn(1) + drawn(2), Relaxed);
        }
        STATS.uploaded.store(uploaded, std::sync::atomic::Ordering::Relaxed);
        STATS.prepare_us.store(began.elapsed().as_micros() as u32, std::sync::atomic::Ordering::Relaxed);
        Draws { args, runs }
    }

    /// How far a chunk is from the one the eye is in (squared, in chunks). In this order, one in front of another as seen
    /// from the eye always comes before it. (From the chunk looked at, as it was, one behind could come first: the sea
    /// far off was painted over what stood in front of it.)
    fn chunks_off(&self, (cx, cz): Key) -> i64 {
        let from = |v: f32, c: i32| ((v / 16.0).floor() as i64 - i64::from(c)).pow(2);
        from(self.eye[0], cx) + from(self.eye[2], cz)
    }

    /// Shows the mob being turned the way it is turned now, its faces put over those of its chunk's mesh; one no longer
    /// turned is shown as its chunk was made with again.
    fn turn(&self, gpu: &mut impl Gpu) {
        let held = gpu.held();
        let now = self.posed.as_ref().and_then(|e| held.find(e));
        let was = std::mem::replace(&mut held.posed, now).filter(|w| Some(*w) != now);
        for (at, e) in [(was, None), (now, self.posed.as_ref())] {
            let Some((key, i)) = at else { continue };
            let Some(p) = gpu.held().chunks.get_mut(&key) else { continue };
            let Some(part) = p.parts.get(i) else { continue };
            let Some((solid, clear)) = part.corners(key, e.unwrap_or(&part.e)) else { continue };
            let (page, to) = (p.page, p.vbase + part.solid.0 as u32);
            if let (Some(c), false) = (&mut p.clear, clear.is_empty()) {
                let at = part.clear.0;
                c.spots[at / 4..(at + clear.len()) / 4].copy_from_slice(&spots_of(&clear, corner_of(key)));
                c.corners[at..at + clear.len()].copy_from_slice(&clear);
                c.eye = None;
            }
            gpu.write_page(page, to, &solid);
        }
    }

    /// Sends the see-through faces of the chunks in view farthest first (see [`Clear`]), the nearest chunks' before the
    /// others', as many as fit in a share of the frame.
    fn put_in_order(&self, gpu: &mut impl Gpu) {
        let mut there: Vec<(i64, Key)> = gpu
            .held()
            .chunks
            .iter()
            .filter(|(k, p)| p.clear.is_some() && self.chunk_in_view(**k, p))
            .map(|(k, _)| (self.chunks_off(*k), *k))
            .collect();
        there.sort_unstable();
        // (From here: finding them all may take that long by itself on a slow computer, and none would ever be sorted.)
        let began = std::time::Instant::now();
        for (_, key) in there {
            if began.elapsed() > SORT_BUDGET {
                break;
            }
            let Some(p) = gpu.held().chunks.get_mut(&key) else { continue };
            let (page, to, reach) = (p.page, p.water_base(), (p.lo, p.hi));
            if let Some(corners) = p.clear.as_mut().and_then(|c| c.in_order(self.eye, corner_of(key), reach)) {
                gpu.write_page(page, to, &corners);
            }
        }
    }

    /// Whether a chunk is among those to draw, and in view.
    fn chunk_in_view(&self, k: Key, g: &Placed) -> bool {
        let [x, _, z] = corner_of(k);
        // (Laid down, a plant two blocks high reaches into the block beside it.)
        let over = self.lay[1];
        self.only.as_ref().is_none_or(|o| o.contains(&k)) && in_view(&self.view_proj, [x - over, g.lo, z - over], [x + 16.0 + over, g.hi, z + 16.0 + over])
    }

    fn uniform(&self) -> Uniform {
        // (From east to the side the viewer sees of what lies, as far as it is laid down.)
        let [cos, sin, x, z] = self.lay;
        let turn = sin.atan2(cos) / std::f32::consts::FRAC_PI_2 * (-z).atan2(-x);
        Uniform { view_proj: self.view_proj, look: [if self.full_bright { 1.0 } else { 0.0 }, self.daylight, turn.cos(), turn.sin()], lay: self.lay }
    }

    /// Whether a tile of the land further out is in view.
    fn tile_in_view(&self, (x, z): Key, g: &Placed) -> bool {
        let span = (LOD_TILE * 16) as f32;
        let (x, z) = (x as f32 * span, z as f32 * span);
        in_view(&self.view_proj, [x, g.lo, z], [x + span, g.hi, z + span])
    }
}

impl egui_wgpu::CallbackTrait for Paint {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &egui_wgpu::ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(res) = resources.get_mut::<Res>() else { return Vec::new() };
        let Draws { args, runs } = self.take_on(&mut ByWgpu { res, device, queue });
        if args.len() as u32 > res.args_room {
            res.args_room = (args.len() as u32 + 512).next_power_of_two();
            // (Asked for as indirect arguments only where there are such things.)
            let usage = if res.direct.is_none() { wgpu::BufferUsages::INDIRECT } else { wgpu::BufferUsages::empty() };
            res.args = Some(device.create_buffer(&wgpu::BufferDescriptor { label: Some("gpu-world-draws"), size: u64::from(res.args_room) * 20, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }));
        }
        if let (Some(buf), false) = (&res.args, args.is_empty()) {
            queue.write_buffer(buf, 0, bytemuck::cast_slice(&args));
        }
        if let Some(direct) = &mut res.direct {
            *direct = args;
        }
        res.runs = runs;
        queue.write_buffer(&res.uniform, 0, bytemuck::bytes_of(&self.uniform()));
        Vec::new()
    }

    fn paint(&self, _info: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &egui_wgpu::CallbackResources) {
        let began = std::time::Instant::now();
        let Some(res) = resources.get::<Res>() else { return };
        pass.set_bind_group(0, &res.bind, &[]);
        pass.set_index_buffer(res.quads.slice(..), wgpu::IndexFormat::Uint32);
        // The blocks and the land further out, then the see-through water, the further land's first.
        if let Some(args) = &res.args {
            for (pipeline, runs) in [&res.solid, &res.lod, &res.lod_water, &res.water].into_iter().zip(&res.runs) {
                pass.set_pipeline(pipeline);
                for &(page, first, count) in runs {
                    let Some(corners) = &res.pages[page] else { continue };
                    pass.set_vertex_buffer(0, corners.slice(..));
                    res.draw_run(pass, args, first, count);
                }
            }
        }
        // The paste preview, see-through, over the world.
        if !res.ghost.is_empty() {
            pass.set_pipeline(&res.ghost_pipe);
            for g in &res.ghost {
                pass.set_vertex_buffer(0, g.vb.slice(..));
                pass.draw_indexed(0..g.water, 0, 0..1);
            }
        }
        if let Some((vb, n)) = &res.lines {
            pass.set_pipeline(&res.line);
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.draw(0..*n, 0..1);
        }
        if let Some((vb, n)) = &res.inverted {
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.set_pipeline(&res.line_mark);
            pass.draw(0..*n, 0..1);
            pass.set_pipeline(&res.line_invert);
            pass.draw(0..*n, 0..1);
        }
        STATS.paint_us.store(began.elapsed().as_micros() as u32, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A packed section gives back every block it was made from, whether it is one kind, a few, more than a byte holds,
    /// or one that was set after.
    #[test]
    fn sections_pack_and_unpack_exactly() {
        let mut buf = [0u16; 4096];
        let one = vec![7u16; 4096];
        assert!(matches!(Section::pack(&one), Section::One(7)));
        let few: Vec<u16> = (0..4096).map(|i| [0u16, 9, 4000, 65535][(i / 5) % 4]).collect();
        let s = Section::pack(&few);
        assert!(matches!(s, Section::Small { .. }));
        assert_eq!(s.unpack(&mut buf), few.as_slice());
        assert!((0..4096).all(|i| s.get(i) == few[i]));
        let many: Vec<u16> = (0..4096).map(|i| (i % 300) as u16 + 1).collect();
        let w = Section::pack(&many);
        assert!(matches!(w, Section::Wide(_)));
        assert_eq!(w.unpack(&mut buf), many.as_slice());
        let mut set = Section::One(0);
        set.set(300, 12);
        assert_eq!((set.get(300), set.get(301), set.get(0)), (12, 0, 0));
        let mut small = Section::pack(&few);
        small.set(5, 123);
        assert_eq!((small.get(5), small.get(6)), (123, few[6]));
    }

    /// A chunk's blocks read straight from its saved data are those its block states say, in each way the game has written
    /// them since 1.16, cut to some heights or not. What is written otherwise is left to the longer way.
    #[test]
    fn saved_sections_read_as_their_block_states() {
        use mctk_java::{BlockState, BlockStorage, Chunk, PaletteStyle, PalettedContainer};
        use mctk_nbt::{Compound, List, NamedTag, Tag, TagType};
        let block = |name: &str| BlockState::new(format!("minecraft:{name}"));
        let section = |y: i8, kinds: Vec<BlockState>, biomes: &[&str], place: &dyn Fn(usize) -> usize| {
            let blocks = PalettedContainer { palette: kinds, indices: (0..4096).map(|i| place(i) as u16).collect() };
            let biomes = PalettedContainer { palette: biomes.iter().map(|b| format!("minecraft:{b}")).collect(), indices: (0..64).map(|i| (i % biomes.len()) as u16).collect() };
            mctk_java::Section::new(y, Some(BlockStorage::Palette(blocks)), Some(biomes))
        };
        let wool = ["white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "cyan", "purple", "blue", "brown", "green", "red", "black"];
        let many: Vec<BlockState> = wool.iter().flat_map(|c| [block(&format!("{c}_wool")), block(&format!("{c}_concrete"))]).collect();
        let sections = vec![
            section(-1, vec![block("stone")], &["plains"], &|_| 0),
            // (Two kinds of air are one, and lava is listed but nowhere in it.)
            section(0, vec![block("cave_air"), block("grass_block"), block("air"), block("oak_log").with("axis", "x"), block("lava")], &["plains", "swamp", "desert"], &|i| i / 3 % 4),
            section(2, vec![block("oak_leaves"), block("dirt")], &["plains"], &|i| usize::from(i % 7 == 0)),
            section(3, many, &["plains"], &|i| i * i % 30),
            section(4, vec![block("air"), block("void_air")], &["plains"], &|i| i % 2),
        ];
        let saved = |style| Chunk::new_modern(3, -2, 3953, style, Compound::new(), sections.clone()).to_nbt();
        // As 1.16 has it: all under `Level`, and no biomes in the sections.
        let before = || {
            let top = saved(PaletteStyle::NameProperties);
            let list = top.tag.get("sections").and_then(Tag::as_list).unwrap().iter().map(|s| {
                let blocks = s.get("block_states").unwrap();
                let mut own = Compound::from([("Y".to_string(), s.get("Y").unwrap().clone()), ("Palette".to_string(), blocks.get("palette").unwrap().clone())]);
                own.extend(blocks.get("data").map(|d| ("BlockStates".to_string(), d.clone())));
                Tag::Compound(own)
            });
            let sections = Tag::List(List::from_tags(TagType::Compound, list.collect()).unwrap());
            let level = Compound::from([("xPos".to_string(), Tag::Int(3)), ("zPos".to_string(), Tag::Int(-2)), ("Sections".to_string(), sections)]);
            NamedTag { name: String::new(), tag: Tag::Compound(Compound::from([("DataVersion".to_string(), Tag::Int(2586)), ("Level".to_string(), Tag::Compound(level))])) }
        };
        let long = |root: NamedTag, keep: &dyn Fn(i32) -> bool| sections_of(&Chunk::from_nbt_read_only(root).ok()?, keep);
        for keep in [&(|_| true) as &dyn Fn(i32) -> bool, &|y| (5..41).contains(&y)] {
            for root in [saved(PaletteStyle::NameProperties), saved(PaletteStyle::IdString), before()] {
                let straight = sections_as_saved(&root.tag, keep);
                assert!(straight.as_ref().is_some_and(|(min, s)| *min == -1 && s.len() == 6));
                assert!(straight == long(root, keep), "not the blocks its block states say");
            }
        }
        // Places of more bits than the list needs, and places outside the list.
        let with = |data: Vec<i64>| {
            let mut root = before();
            let level = root.tag.as_compound_mut().unwrap().get_mut("Level").unwrap().as_compound_mut().unwrap();
            let Some(Tag::List(sections)) = level.get_mut("Sections") else { panic!("no sections") };
            sections.get_mut(2).unwrap().as_compound_mut().unwrap().insert("BlockStates".into(), Tag::LongArray(data));
            root
        };
        for (data, readable) in [(vec![0; 342], true), (vec![-1; 256], false)] {
            assert!(sections_as_saved(&with(data.clone()).tag, &|_| true).is_none());
            assert_eq!(long(with(data), &|_| true).is_some(), readable);
        }
    }

    /// Read straight from its file, a chunk is as its tags say, in all of its heights and in some, and the land further out is
    /// the same though only its top is read. One written in another way is given as its tags.
    #[test]
    fn stored_chunks_read_as_their_tags() {
        use crate::world::made_chunks::{Dice, land, odd_chunk};
        use mctk_anvil::{ChunkCompression, RawChunk, Region, RegionBuilder, RegionPos};
        use mctk_java::{BlockState, BlockStorage, Chunk, PaletteStyle, PalettedContainer};
        use mctk_nbt::{Compound, List, NamedTag, Tag, TagType};
        let mut d = Dice(7);
        let mut roots: Vec<NamedTag> = land().iter().map(Chunk::to_nbt).collect();
        for style in [PaletteStyle::IdString, PaletteStyle::NameProperties] {
            roots.extend((0..40).map(|_| odd_chunk(&mut d, style)));
        }
        // Deep land with a rough top, and some that floats, thick enough to have been taken for such.
        for high in 0..16i8 {
            let kinds = ["stone", "air", "grass_block", "bedrock"].map(|n| BlockState::new(format!("minecraft:{n}")));
            let section = |y: i8| {
                let block = |i: usize| match y {
                    -4 if i < 256 && high < 12 => 3,
                    _ if high >= 12 && y < high - 12 => 1,
                    _ if y < high => 0,
                    _ => d.roll(3) as u16,
                };
                let listed = if y == -4 && high < 12 { 4 } else { 3 };
                let blocks = PalettedContainer { palette: kinds[..listed].to_vec(), indices: (0..4096).map(block).collect() };
                mctk_java::Section::new(y, Some(BlockStorage::Palette(blocks)), Some(PalettedContainer::filled("minecraft:plains".to_string(), 64)))
            };
            roots.push(Chunk::new_modern(0, 0, 5023, PaletteStyle::IdString, Compound::new(), (-4..=high).map(section).collect()).to_nbt());
        }
        let usual = roots.len();
        // With nothing in it, with more kinds in a section than a byte counts, and as 1.17 has them.
        roots.push(Chunk::new_modern(0, 0, 5023, PaletteStyle::IdString, Compound::new(), Vec::new()).to_nbt());
        let many = PalettedContainer { palette: (0..300).map(|n| BlockState::new(format!("mod:kind_{n}"))).collect(), indices: (0..4096).map(|i| i % 300).collect() };
        roots.push(Chunk::new_modern(0, 0, 5023, PaletteStyle::IdString, Compound::new(), vec![mctk_java::Section::new(2, Some(BlockStorage::Palette(many)), None)]).to_nbt());
        let level = Compound::from([("xPos".to_string(), Tag::Int(0)), ("zPos".to_string(), Tag::Int(0)), ("Sections".to_string(), Tag::List(List::new(TagType::Compound)))]);
        roots.push(NamedTag { name: String::new(), tag: Tag::Compound(Compound::from([("DataVersion".to_string(), Tag::Int(2730)), ("Level".to_string(), Tag::Compound(level))])) });

        let entity = |x: i32| Tag::Compound(Compound::from([("x".to_string(), Tag::Int(x)), ("y".to_string(), Tag::Int(-9)), ("z".to_string(), Tag::Int(-1)), ("id".to_string(), Tag::String("minecraft:chest".into()))]));
        let mut b = RegionBuilder::new();
        for (i, root) in roots.iter_mut().enumerate() {
            root.tag.as_compound_mut().unwrap().insert("block_entities".into(), Tag::List(List::from_tags(TagType::Compound, (0..i as i32 % 3).map(entity).collect()).unwrap()));
            b.set(i % 32, i / 32, Some(RawChunk::encode(root, ChunkCompression::Zlib, 0).unwrap()));
        }
        let region = Region::from_bytes(b.build(RegionPos { x: 0, z: 0 }, None).unwrap()).unwrap();
        let (mut reader, mut left_out) = (Reader::default(), 0);
        for keep in [&(|_| true) as &dyn Fn(i32) -> bool, &|y| y < 63, &|y| (19..=41).contains(&y), &|_| false] {
            for (i, root) in roots.iter().enumerate() {
                let stored = region.stored_chunk(i % 32, i / 32).unwrap().unwrap();
                let tags = java_blocks(root.clone(), block_entities(&root.tag), Vec::new(), keep);
                match reader.read(&stored, false, keep) {
                    Some(Stored::Blocks(read)) => {
                        let tags = tags.as_ref().expect("read as well");
                        assert!((read.min_section, &read.sections, &read.extras) == (tags.min_section, &tags.sections, &tags.extras), "chunk {i}");
                        assert_eq!(read.extras.len(), i % 3);
                    }
                    Some(Stored::Tags(read)) => assert!(i >= usual && read == *root, "chunk {i}"),
                    None => panic!("chunk {i} is not read"),
                }
                if let Some(Stored::Blocks(top)) = reader.read(&stored, true, keep) {
                    let tags = tags.as_ref().expect("read as well");
                    left_out += tags.sections.iter().zip(&top.sections).filter(|(all, read)| all != read).count();
                    let (quick, whole) = (Land::new(&top), Land::new(tags));
                    for cell in [1, 2, 4, 8] {
                        let (a, b) = (quick.cells(cell), whole.cells(cell));
                        assert!((&a.starts, &a.runs, &a.hides, &a.feet) == (&b.starts, &b.runs, &b.hides, &b.feet), "the land of chunk {i}, cells of {cell} blocks");
                    }
                    assert_eq!((quick.bottom, quick.is_empty()), (whole.bottom, whole.is_empty()));
                }
            }
        }
        assert!(left_out > 100, "only the top is read: {left_out} sections were not");
    }

    /// A chunk with every section of one block (or air) from section `lo` for `n` sections.
    pub(super) fn chunk(lo: i32, n: usize, fill: impl Fn(usize, i32, usize) -> u16) -> Blocks {
        let sections = (0..n)
            .map(|s| {
                let mut b = vec![0u16; 4096];
                for y in 0..16 {
                    for z in 0..16 {
                        for x in 0..16 {
                            b[y * 256 + z * 16 + x] = fill(x, (lo + s as i32) * 16 + y as i32, z);
                        }
                    }
                }
                Some(Section::pack(&b))
            })
            .collect();
        Blocks { min_section: lo, sections, extras: HashMap::new(), entities: Vec::new(), barriers: Vec::new(), seen: Default::default(), tops: Default::default() }
    }

    /// A cliff face on a chunk's east edge, under a tree's canopy over the border in the chunk
    /// beside it (open sky a few blocks further on): the air it faces is lit from the open side,
    /// not black (as it was when the light beyond a side was taken from the cliff's own blocks).
    /// Far off (in the smaller copies of the pictures) leaves keep their color and a dead bush
    /// stays drawn: the clear pixels' black is not mixed in, and as much of a cut-out picture is
    /// drawn as up close.
    #[test]
    fn distant_pictures_keep_color_and_shape() {
        for (name, rel) in [("mangrove_leaves", "assets/minecraft/textures/block/mangrove_leaves.png"), ("dead_bush", "assets/minecraft/textures/block/dead_bush.png")] {
            let path = crate::assets::fetch(rel).expect("the picture");
            let img = image::open(path).expect("a picture").to_rgba8();
            let (w, h) = (img.width() as usize, img.height() as usize);
            let levels = mip_levels(img.as_raw(), w, h);
            let drawn = |px: &[u8]| px.chunks_exact(4).filter(|p| p[3] >= 128).count() as f32 / (px.len() / 4) as f32;
            let bright = |px: &[u8]| {
                let shown: Vec<&[u8]> = px.chunks_exact(4).filter(|p| p[3] >= 128).collect();
                shown.iter().map(|p| p[0] as f32 + p[1] as f32 + p[2] as f32).sum::<f32>() / shown.len().max(1) as f32
            };
            let (c0, b0) = (drawn(&levels[0].2), bright(&levels[0].2));
            for (k, (lw, _, px)) in levels.iter().enumerate().skip(1) {
                let (c, b) = (drawn(px), bright(px));
                println!("{name} level {k} ({lw} px): drawn {c:.2} (up close {c0:.2}), brightness {b:.0} (up close {b0:.0})");
                if *lw >= 4 {
                    assert!((c - c0).abs() < 0.2, "{name}: as much drawn far off as up close");
                }
                assert!(b > b0 * 0.85, "{name}: not darkened far off");
            }
        }
    }

    /// The test world made a Bedrock world and a console save by the app's own converters reads
    /// back as Java does: the same blocks under their Java names (dead bushes, not cubes named
    /// `deadbush`), and its block entities (chests, signs, banners...), item frames and mobs.
    #[test]
    fn bedrock_and_console_worlds_read_as_java_does() {
        let Ok(src) = std::env::var("MCTK_SNAPSHOT_WORLD") else { return };
        let src = std::path::PathBuf::from(src);
        let tmp = std::env::temp_dir().join(format!("mctk-gpu-editions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let bedrock = tmp.join("bedrock");
        mctk_convert::java_to_bedrock(&src, &bedrock).expect("to Bedrock");
        let console = tmp.join("savegame.dat");
        mctk_convert::java_to_console(&src, &console, mctk_console::Platform::Xbox360, &Default::default(), &Default::default(), &Default::default()).expect("to console");
        let dim = "minecraft:overworld";
        let read = |path: &std::path::Path, ed: Edition| {
            let s = open_source(path, ed, dim).expect("opens");
            let mut names = std::collections::BTreeMap::<String, usize>::new();
            let (mut extras, mut entities) = (std::collections::BTreeMap::<String, usize>::new(), std::collections::BTreeMap::<String, usize>::new());
            for cx in -1..4 {
                for cz in -1..3 {
                    let Some(b) = load(&s, cx, cz, None, &Default::default(), dim) else { continue };
                    for sec in b.sections.iter().flatten() {
                        let mut buf = [0u16; 4096];
                        for id in sec.unpack(&mut buf).iter().filter(|i| **i != 0) {
                            *names.entry(world::block_name(*id).unwrap_or_default()).or_default() += 1;
                        }
                    }
                    for e in b.extras.values() {
                        *extras.entry(e.get("id").and_then(mctk_nbt::Tag::as_str).unwrap_or("?").to_string()).or_default() += 1;
                    }
                    for e in &b.entities {
                        *entities.entry(e.get("id").and_then(mctk_nbt::Tag::as_str).unwrap_or("?").to_string()).or_default() += 1;
                    }
                }
            }
            (names, extras, entities)
        };
        let java = read(&src, Edition::Java);
        for (label, path, ed) in [("Bedrock", bedrock.as_path(), Edition::Bedrock), ("console", console.as_path(), Edition::Console)] {
            let got = read(path, ed);
            let missing: Vec<&String> = java.0.keys().filter(|n| !got.0.contains_key(*n)).collect();
            let unknown: Vec<&String> = got.0.keys().filter(|n| !java.0.contains_key(*n)).collect();
            println!("{label}: {} block kinds ({} in Java); not found {missing:?}; not in Java {unknown:?}", got.0.len(), java.0.len());
            println!("{label}: block entities {:?}
  Java {:?}", got.1, java.1);
            println!("{label}: entities {:?}
  Java {:?}", got.2, java.2);
            assert!(got.0.contains_key("dead_bush"), "{label}: dead bushes by their Java name");
            assert!(!got.0.keys().any(|n| n == "deadbush" || n == "frame" || n == "glow_frame"), "{label}: no Bedrock names left");
            // The console save holds only what the console editions had (no pots, copper,
            // bees...): its block entities are its own.
            if ed == Edition::Bedrock {
                assert_eq!(got.1.keys().collect::<Vec<_>>(), java.1.keys().collect::<Vec<_>>(), "{label}: the same block entities");
            } else {
                assert!(!got.1.is_empty() && got.2.contains_key("minecraft:item"), "{label}: block entities and items");
            }
            assert!(got.2.contains_key("minecraft:item_frame"), "{label}: item frames");
            assert!(got.2.len() >= java.2.len() / 2, "{label}: most kinds of entity");
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Every block the game has a blockstate file for is drawn from its model (with faces), or
    /// in code: none falls back to a guessed shape or to nothing. Lists any that do.
    #[test]
    fn every_block_has_a_model() {
        crate::assets::prefetch(&["assets/minecraft/blockstates", "assets/minecraft/models/block"]);
        let names: Vec<String> = crate::assets::list("assets/minecraft/blockstates").into_iter().filter_map(|f| f.strip_suffix(".json").map(str::to_string)).collect();
        assert!(names.len() > 500, "the game's block list ({} found)", names.len());
        // A state the block can be in, from its blockstate file: the first variant's, or for one
        // built of parts each property's first value its parts are shown for.
        let state_of = |name: &str| -> String {
            let Some(path) = crate::assets::fetch(&format!("assets/minecraft/blockstates/{name}.json")) else { return String::new() };
            let Ok(json) = std::fs::read_to_string(path).map(|t| serde_json::from_str::<serde_json::Value>(&t).unwrap_or_default()) else { return String::new() };
            if let Some(v) = json.get("variants").and_then(|v| v.as_object()) {
                return v.keys().next().cloned().unwrap_or_default();
            }
            let mut props: Vec<(String, String)> = Vec::new();
            let mut add = |when: &serde_json::Value| {
                for (k, v) in when.as_object().into_iter().flatten() {
                    let first = v.as_str().map(|s| s.split('|').next().unwrap_or(s).to_string());
                    if let (Some(first), false) = (first, props.iter().any(|(p, _)| p == k)) {
                        props.push((k.clone(), first));
                    }
                }
            };
            for part in json.get("multipart").and_then(|m| m.as_array()).into_iter().flatten() {
                if let Some(when) = part.get("when") {
                    match when.get("OR").or_else(|| when.get("AND")).and_then(|o| o.as_array()) {
                        Some(list) => list.iter().for_each(&mut add),
                        None => add(when),
                    }
                }
            }
            props.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(",")
        };
        let invisible = ["air", "cave_air", "void_air", "barrier", "light", "structure_void", "moving_piston"];
        let mut missing = Vec::new();
        for name in names.iter().filter(|n| !invisible.contains(&n.as_str())) {
            let id = world::intern_state(name, &state_of(name));
            let info = info_of(id);
            if matches!(info.shape, Shape::Air | Shape::Liquid { .. }) || info.entity {
                continue;
            }
            let ok = info.model && baked_of(id).is_some_and(|b| b.alts.iter().any(|(m, _)| !m.quads.is_empty()));
            if !ok {
                missing.push(name.clone());
            }
        }
        // Whole cubes by their box that do not count as solid (their neighbors' faces against
        // them are drawn, as against air).
        let mut not_solid = Vec::new();
        for name in names.iter().filter(|n| !invisible.contains(&n.as_str())) {
            let id = world::intern_state(name, &state_of(name));
            if let Some(b) = baked_of(id) {
                let cube = b.lo.iter().all(|v| v.abs() < 1e-3) && b.hi.iter().all(|v| (v - 1.0).abs() < 1e-3);
                if cube && !info_of(id).solid && info_guess(id).solid {
                    not_solid.push(name.clone());
                }
            }
        }
        println!("whole cubes not counted solid ({}): {not_solid:?}", not_solid.len());
        println!("{} blocks, {} without a model: {missing:?}", names.len(), missing.len());
        assert!(missing.is_empty(), "blocks not drawn from their model: {missing:?}");
    }

    /// A plant's corner as the GPU moves it (`laid` in [`SHADER`], line for line).
    fn laid(v: &Vert, u: &Uniform) -> [f32; 3] {
        let ([x, y, z], k, lay) = (v.pos, u32::from(v.light[3]), u.lay);
        if k == 0 || lay[1] == 0.0 {
            return v.pos;
        }
        let up = ((k - 1) % 21) as f32 / 16.0 - 0.75;
        let part = (k - 1) / 21;
        let level = [(x, part & 1), (z, (part >> 1) & 1)].map(|(p, side)| p - (p - (side as f32 * 0.5 - 0.25)).floor() - 0.5);
        let here = if part >= 8 { [level[0] * u.look[2] - level[1] * u.look[3], level[0] * u.look[3] + level[1] * u.look[2]] } else { level };
        let along = here[0] * lay[2] + here[1] * lay[3];
        let on = along * lay[0] + up * lay[1] - along + if part >= 4 { lay[1] } else { 0.0 };
        [x + (here[0] - level[0]) + lay[2] * on, y - up + up * lay[0] - along * lay[1], z + (here[1] - level[1]) + lay[3] * on]
    }

    /// Plants and what else is made of pictures standing crossed are laid down for a view from above; nothing else is.
    #[test]
    fn plants_are_laid_down_and_nothing_else() {
        let lies = |name: &str, props: &str| info_of(world::intern_state(name, props)).lies;
        for (name, props) in [
            ("poppy", ""), ("short_grass", ""), ("dead_bush", ""), ("oak_sapling", "stage=0"), ("red_mushroom", ""), ("sugar_cane", "age=0"), ("wheat", "age=7"), ("carrots", "age=3"), ("nether_wart", "age=3"),
            ("melon_stem", "age=5"), ("sweet_berry_bush", "age=2"), ("cobweb", ""), ("crimson_fungus", ""), ("tube_coral", "waterlogged=false"), ("potted_poppy", ""), ("bamboo", "age=0,leaves=large,stage=0"),
            ("amethyst_cluster", "facing=up,waterlogged=false"), ("tall_grass", "half=lower"), ("sunflower", "half=lower"), ("seagrass", ""), ("kelp", "age=1"),
            ("pitcher_plant", "half=lower"), ("tall_seagrass", "half=lower"),
        ] {
            assert_eq!(lies(name, props), Some(false), "{name}[{props}]");
        }
        for (name, props) in [("tall_grass", "half=upper"), ("sunflower", "half=upper"), ("rose_bush", "half=upper"), ("pitcher_crop", "age=4,half=upper"), ("pitcher_plant", "half=upper"), ("tall_seagrass", "half=upper")] {
            assert_eq!(lies(name, props), Some(true), "{name}[{props}]");
        }
        for (name, props) in [
            ("stone", ""), ("oak_leaves", "distance=1,persistent=false,waterlogged=false"), ("vine", "east=false,north=true,south=false,up=false,west=false"), ("lily_pad", ""), ("torch", ""), ("fire", "age=0,east=false,north=false,south=false,up=false,west=false"),
            ("pointed_dripstone", "thickness=tip,vertical_direction=up,waterlogged=false"), ("iron_chain", "axis=y,waterlogged=false"), ("nether_portal", "axis=x"), ("ladder", "facing=north,waterlogged=false"), ("rail", "shape=north_south,waterlogged=false"),
            ("glass_pane", "east=false,north=false,south=false,waterlogged=false,west=false"), ("iron_bars", "east=false,north=false,south=false,waterlogged=false,west=false"), ("tube_coral_fan", "waterlogged=false"), ("azalea", ""),
            ("big_dripleaf", "facing=north,tilt=none,waterlogged=false"), ("small_dripleaf", "facing=north,half=lower,waterlogged=false"), ("amethyst_cluster", "facing=north,waterlogged=false"), ("lantern", "hanging=false,waterlogged=false"), ("cactus", "age=0"), ("water", ""),
            ("vine", "east=false,north=true,south=false,up=false,west=true"), ("glow_lichen", "down=false,east=true,north=false,south=false,up=false,waterlogged=false,west=true"), ("big_dripleaf_stem", "facing=north,waterlogged=false"),
        ] {
            assert_eq!(lies(name, props), None, "{name}[{props}]");
        }
    }

    /// Straight from above a plant is seen from its side, its picture the right way up in its own block (its upper half in
    /// the next), wherever in the world it is and whichever way the view is turned; tilted, it is where it always was.
    #[test]
    fn plants_lie_in_their_block() {
        let seen_as = |lay: [f32; 4]| Paint { lay, ..frame(&Default::default(), [0.0; 3], None) }.uniform();
        let plants = [("poppy", ""), ("wheat", "age=7"), ("tall_grass", "half=lower"), ("tall_grass", "half=upper"), ("seagrass", ""), ("potted_poppy", ""), ("sunflower", "half=upper"), ("sunflower", "half=lower")];
        for (name, props) in plants {
            let id = world::intern_state(name, props);
            let one = |x: usize, y: i32, z: usize| if (x, y, z) == (0, 5, 15) { id } else { 0 };
            for key in [(0, 0), (-1, -1), (-3000, 6000)] {
                let made = mesh(key.0, key.1, &chunk(0, 1, one), &[None, None, None, None], &Mutex::new(Atlas::new()), &mut Known::default());
                let plant: Vec<[Vert; 4]> = made.solid.chunks_exact(4).filter(|f| f[0].light[3] != 0).map(|f| [f[0], f[1], f[2], f[3]]).collect();
                assert!(plant.len() >= 4, "{name} has {} faces that lie", plant.len());
                let mid = [(key.0 * 16) as f32 + 0.5, 5.5, (key.1 * 16 + 15) as f32 + 0.5];
                let turned = |yaw: f32, pitch: f32| Camera { target: mid, yaw, pitch, dist: 20.0, rect: Rect::from_min_size(Pos2::ZERO, egui::vec2(320.0, 320.0)), fov: 0.5 };
                for yaw in [0.0f32, 0.4, 2.5] {
                    let lay = seen_as(turned(yaw, std::f32::consts::FRAC_PI_2).lay(1.0));
                    let (right, away) = ([yaw.cos(), yaw.sin()], [yaw.sin(), -yaw.cos()]);
                    let upper = props == "half=upper";
                    let mut seen = 0.0f32;
                    for f in &plant {
                        // Its corners as seen from above: how far to the right of the middle, and how far up.
                        let p = f.map(|v| laid(&v, &lay));
                        let at = p.map(|p| [p[0] - mid[0], p[2] - mid[2]]).map(|d| [d[0] * right[0] + d[1] * right[1], d[0] * away[0] + d[1] * away[1] - f32::from(u8::from(upper))]);
                        for (c, p) in at.iter().zip(p) {
                            assert!(c[0].abs() < 0.73 && c[1].abs() < 0.6, "{name} at {key:?} reaches out of its block: {at:?}");
                            assert!((p[1] - mid[1]).abs() < 0.73, "{name} at {key:?} lies at {}, not at its own height", p[1]);
                        }
                        // The picture's top is up, for the faces seen (those that face up, as the GPU leaves out the others).
                        let area = 0.5 * ((at[2][0] - at[0][0]) * (at[3][1] - at[1][1]) - (at[2][1] - at[0][1]) * (at[3][0] - at[1][0]));
                        let (top, low) = f.iter().zip(at).fold((f32::MIN, f32::MAX), |(t, l), (v, c)| if v.uv[1] == f.iter().map(|v| v.uv[1]).min().unwrap() { (t.max(c[1]), l) } else { (t, l.min(c[1])) });
                        // (And its left on the left, as two of them lie on one another. The game's own model of a crop has the
                        // picture mirrored on the faces that look inwards.)
                        let left = f.iter().map(|v| v.uv[0]).min().unwrap();
                        let (most_left, right) = f.iter().zip(at).fold((f32::MIN, f32::MAX), |(l, r), (v, c)| if v.uv[0] == left { (l.max(c[0]), r) } else { (l, r.min(c[0])) });
                        if area < -0.05 && !name.starts_with("potted") {
                            assert!(top > low, "{name} lies on its head: {at:?}");
                            assert!(most_left < right || name == "wheat", "{name} is mirrored: {at:?}");
                        }
                        seen = seen.max(-area);
                    }
                    assert!(seen > if name.starts_with("potted") { 0.1 } else { 0.5 }, "{name} at {key:?}, turned {yaw}: {seen} of its block shows");
                    // Tilted, nothing of it has moved.
                    let up = seen_as(turned(yaw, 0.9).lay(1.0));
                    assert!(plant.iter().flatten().all(|v| laid(v, &up) == v.pos));
                    // (And so has a sunflower's head just before that, for the free camera or turned any way.)
                    let nearly = seen_as(turned(yaw, 61f32.to_radians()).lay(1.0));
                    for v in plant.iter().flatten() {
                        let off = [0, 1, 2].map(|k| laid(v, &nearly)[k] - v.pos[k]);
                        assert!(off.iter().all(|d| d.abs() < 0.05), "{name} jumps by {off:?} as it stands up");
                    }
                }
            }
        }
    }

    /// The halves of a plant two blocks high are seen joined, wherever in the view they are and however far they are laid
    /// down.
    #[test]
    fn the_halves_of_a_plant_stay_together() {
        let halves = ["half=lower", "half=upper"].map(|half| world::intern_state("tall_grass", half));
        let made = alone(&chunk(0, 1, |x, y, z| if (x, z) == (8, 8) && (5..7).contains(&y) { halves[y as usize - 5] } else { 0 }));
        // The corners where they meet.
        let (upper, lower): (Vec<Vert>, Vec<Vert>) = made.solid.iter().filter(|v| v.light[3] != 0 && (v.pos[1] - 6.0).abs() < 1e-3).partition(|v| v.light[3] > 84);
        assert!(lower.len() >= 4 && lower.len() == upper.len(), "{} and {}", lower.len(), upper.len());
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let mut without = 0.0f32;
        for (pitch, yaw) in [(90.0f32, 0.0f32), (90.0, 2.0), (82.0, 0.3), (75.0, -1.0), (66.0, 0.3)] {
            for beside in [[0.0, 0.0], [7.0, 0.0], [-6.0, 3.0]] {
                let cam = Camera { target: [8.5 + beside[0], 5.0, 8.5 + beside[1]], yaw, pitch: pitch.to_radians(), dist: 12.0, rect, fov: crate::street_view::FOV_Y };
                let u = Paint { lay: cam.lay(1.0), ..frame(&Default::default(), [0.0; 3], None) }.uniform();
                let seen = |p: [f32; 3]| cam.project(p).expect("in front of the camera").0;
                for v in &lower {
                    let w = upper.iter().find(|w| [0, 2].iter().all(|&k| (w.pos[k] - v.pos[k]).abs() < 1e-3)).expect("one over it");
                    let (low, [x, y, z]) = (seen(laid(v, &u)), laid(w, &u));
                    // (Where `vs` in [`SHADER`] puts it.)
                    let off = seen([x, y - 1.0 + u.lay[0], z]).distance(low);
                    assert!(off < 0.1, "{off} pixels apart at {beside:?} seen from {pitch} degrees");
                    without = without.max(seen([x, y, z]).distance(low));
                }
            }
        }
        assert!(without > 10.0, "they came apart by {without} pixels at most");
    }

    /// The cameras go by what is drawn: a chunk just saved stands as it did while it is read again, and one that is gone does
    /// not. Leaves over nothing are the ground there.
    #[test]
    fn columns_stand_as_high_as_they_are_drawn() {
        let [stone, leaves] = ["stone", "oak_leaves"].map(|name| world::intern_state(name, ""));
        let mut w = World::new(PathBuf::from("no such world"), Edition::Java, "minecraft:overworld", None, Default::default());
        w.take_in_all((0, 0), (0, 0), |x, y, _| if x < 8 && y < 10 { stone } else if (8..12).contains(&x) && y == 20 { leaves } else { 0 });
        let seen = |w: &mut World| ([2, 9, 14].map(|x| w.column(x, 5).map(|c| c.map(|c| (c.ground, c.top)))), w.highest_in((0, 0)));
        let there = ([Some(Some((10.0, 10.0))), Some(Some((21.0, 21.0))), Some(None)], Some(20));
        assert_eq!(seen(&mut w), there);
        let drawn = w.loaded[&(0, 0)].clone();
        w.shown_src.insert((0, 0), drawn);
        w.reload_chunks(&[(0, 0)]);
        assert_eq!(seen(&mut w), there, "saved, and not read again yet");
        w.take_result(Done::Loaded((0, 0), None), (0, 0), 4);
        assert_eq!(seen(&mut w), ([Some(None); 3], None), "gone");
        assert_eq!(w.column(40, 5), None, "not read in");
    }

    /// The box the pointer outlines fits the block's shape: a button on a wall, a sign, a hanging
    /// sign, a head on a wall and a chest are each smaller than the block (and the button and
    /// head sit against the wall they hang on).
    #[test]
    fn outlines_fit_the_block() {
        let shape = |name: &str, props: &str| {
            let id = world::intern_state(name, props);
            let b = shape_box_of(id, info_of(id));
            println!("{name}[{props}]: {b:?}");
            b.expect("a box")
        };
        let thin = |b: ([f32; 3], [f32; 3])| (0..3).any(|k| b.1[k] - b.0[k] < 0.5);
        let button = shape("stone_button", "face=wall,facing=north,powered=false");
        assert!((button.1[0] - button.0[0]) < 0.5 && (button.1[2] - button.0[2]) < 0.2, "a button is small");
        assert!(button.0[2] > 0.8, "a button facing north hangs on the wall to its south");
        assert!(thin(shape("oak_sign", "rotation=0,waterlogged=false")), "a sign is thin");
        assert!(thin(shape("oak_wall_sign", "facing=north,waterlogged=false")), "a wall sign is thin");
        let hanging = shape("oak_hanging_sign", "attached=false,rotation=0,waterlogged=false");
        assert!(thin(hanging), "a hanging sign is thin");
        let head = shape("player_wall_head", "facing=north,powered=false");
        assert!(head.1[1] - head.0[1] < 0.6 && head.0[2] > 0.4, "a head on a wall is small and against the wall");
        let chest = shape("chest", "facing=north,type=single,waterlogged=false");
        assert!(chest.0[0] > 0.0 && chest.1[1] < 1.0, "a chest is a little smaller than the block");
    }

    /// A GPU on paper: only what was written to each page.
    #[derive(Default)]
    struct Paper {
        held: Held,
        pages: Vec<Vec<Vert>>,
        ghost: usize,
        /// How long it takes for the meshes sent together.
        takes: std::time::Duration,
    }

    impl Gpu for Paper {
        fn held(&mut self) -> &mut Held {
            &mut self.held
        }
        fn new_page(&mut self, page: usize, corners: u32) {
            put_at(&mut self.pages, page, vec![bytemuck::Zeroable::zeroed(); corners as usize]);
        }
        fn drop_page(&mut self, page: usize) {
            self.pages[page] = Vec::new();
        }
        fn write_page(&mut self, page: usize, at: u32, corners: &[Vert]) {
            self.pages[page][at as usize..at as usize + corners.len()].copy_from_slice(corners);
        }
        fn index_room(&mut self, _: usize) {
            if !self.takes.is_zero() {
                std::thread::sleep(self.takes);
            }
        }
        fn write_level(&mut self, _: u32, _: usize, _: usize, _: usize, _: usize, _: &[u8]) {}
        fn set_ghost(&mut self, meshes: Vec<(Key, MeshData)>) {
            self.ghost = meshes.len();
        }
        fn set_lines(&mut self, _: bool, _: &[Vert]) {}
    }

    impl Paper {
        /// The solid and the see-through corners of a chunk as they are on the pages now.
        fn chunk(&self, key: Key) -> (&[Vert], &[Vert]) {
            let p = &self.held.chunks[&key];
            let part = |at: u32, indices: u32| &self.pages[p.page][at as usize..][..indices as usize / 6 * 4];
            (part(p.vbase, p.solid), part(p.water_base(), p.water))
        }

        /// The chunks drawn, as blocks and further out.
        fn drawn(&self) -> [HashSet<Key>; 2] {
            let far = self.held.lods.iter().flat_map(|(&tile, g)| {
                let real = self.held.real.get(&tile).copied().unwrap_or(0);
                (0..TILE_CHUNKS).filter(move |&i| real >> i & 1 == 0 && g.ends[i][0] > i.checked_sub(1).map_or(0, |i| g.ends[i][0])).map(move |i| chunk_in(tile, i))
            });
            [self.held.chunks.keys().copied().collect(), far.collect()]
        }
    }

    /// A frame drawn on paper: everything in view, seen from `eye`.
    fn frame(uploads: &Arc<Mutex<Uploads>>, eye: [f32; 3], posed: Option<Arc<mctk_nbt::Tag>>) -> Paint {
        let all = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0e9]];
        Paint { owner: 0, lost: Default::default(), view_proj: all, lay: [1.0, 0.0, 0.0, -1.0], uploads: uploads.clone(), atlas: Arc::new(Mutex::new(Atlas::new())), time: 0.0, lines: Default::default(), full_bright: false, daylight: 1.0, only: None, eye, posed }
    }

    fn bytes(corners: &[Vert]) -> &[u8] {
        bytemuck::cast_slice(corners)
    }

    /// The mesh of one chunk with nothing beside it.
    fn alone(b: &Blocks) -> MeshData {
        mesh(0, 0, b, &[None, None, None, None], &Mutex::new(Atlas::new()), &mut Known::default())
    }

    /// Bedrock saves where a player's eyes are, the others where they stand.
    #[test]
    fn players_stand_on_the_ground_in_every_edition() {
        use mctk_nbt::{List, Tag, TagType};
        let pos = |kind, list| ("Pos".to_string(), Tag::List(List::from_tags(kind, list).unwrap()));
        let java = [("Dimension".to_string(), Tag::String("minecraft:overworld".into())), pos(TagType::Double, [1.5, 64.0, 1.5].map(Tag::Double).to_vec())];
        let bedrock = [("DimensionId".to_string(), Tag::Int(0)), pos(TagType::Float, [1.5, 65.62, 1.5].map(Tag::Float).to_vec())];
        for (tags, is_bedrock) in [(java, false), (bedrock, true)] {
            let there = players_in(vec![("a player".into(), Tag::Compound(tags.into()))], "minecraft:overworld", is_bedrock);
            let at = crate::map_view::tag_pos(&there[0]).unwrap();
            assert!((at[1] - 64.0).abs() < 0.001, "{at:?}");
        }
    }

    /// Being turned, a mob is redrawn in its chunk's mesh just as a new mesh of the chunk would have it, and put back when
    /// the turn is given up. (A turn made the chunk's mesh anew for every degree: the mob lagged behind the pointer.)
    #[test]
    fn a_mob_turned_is_drawn_as_its_new_mesh_would_be() {
        use mctk_nbt::{Compound, List, Tag, TagType};
        let mob = |id: &str, x: f64, yaw: f32| {
            let mut c = Compound::new();
            c.insert("id".into(), Tag::String(id.into()));
            c.insert("Pos".into(), Tag::List(List::from_tags(TagType::Double, vec![Tag::Double(x), Tag::Double(1.0), Tag::Double(8.5)]).unwrap()));
            c.insert("Rotation".into(), Tag::List(List::from_tags(TagType::Float, vec![Tag::Float(yaw), Tag::Float(0.0)]).unwrap()));
            c.insert("Health".into(), Tag::Float(10.0));
            Arc::new(Tag::Compound(c))
        };
        let stone = id_of_state("minecraft:stone", "");
        // (A slime has see-through faces, an armor stand has not.)
        let of = |stand: f32, slime: f32| {
            let mut b = chunk(0, 1, |_, y, _| if y == 0 { stone } else { 0 });
            b.entities = vec![mob("minecraft:cow", 3.5, 0.0), mob("minecraft:armor_stand", 6.5, stand), mob("minecraft:slime", 11.5, slime)];
            alone(&b)
        };
        let (was, stand, slime) = (of(0.0, 0.0), of(77.0, 0.0), of(0.0, 140.0));
        assert_eq!(was.parts.len(), 3);
        assert!(was.parts[1].solid.1 > 0 && was.parts[2].clear.1 > 0, "nothing of them was drawn");
        assert_ne!(bytes(&was.solid), bytes(&stand.solid));
        let uploads = Arc::new(Mutex::new(Uploads::default()));
        let mut paper = Paper::default();
        let eye = [8.0, 30.0, 8.0];
        let (first, first_clear) = (was.solid.clone(), was.water.clone());
        uploads.lock().unwrap().put((0, 0), was, false);
        frame(&uploads, eye, None).take_on(&mut paper);
        assert_eq!(bytes(paper.chunk((0, 0)).0), bytes(&first));
        frame(&uploads, eye, Some(mob("minecraft:armor_stand", 6.5, 77.0))).take_on(&mut paper);
        assert_eq!(bytes(paper.chunk((0, 0)).0), bytes(&stand.solid), "the armor stand is not turned");
        // Another one turned: the first is as it was.
        frame(&uploads, eye, Some(mob("minecraft:slime", 11.5, 140.0))).take_on(&mut paper);
        assert_eq!(bytes(paper.chunk((0, 0)).0), bytes(&slime.solid));
        let sorted = |v: &[Vert]| {
            let mut faces: Vec<Vec<u8>> = v.chunks(4).map(|f| bytes(f).to_vec()).collect();
            faces.sort();
            faces
        };
        assert_eq!(sorted(paper.chunk((0, 0)).1), sorted(&slime.water), "the slime's see-through faces are not turned");
        // Given up: all as it was.
        frame(&uploads, eye, None).take_on(&mut paper);
        assert_eq!(bytes(paper.chunk((0, 0)).0), bytes(&first));
        assert_eq!(sorted(paper.chunk((0, 0)).1), sorted(&first_clear));
        // Kept: the new mesh is there in the frame the turn ends.
        frame(&uploads, eye, Some(mob("minecraft:armor_stand", 6.5, 77.0))).take_on(&mut paper);
        let new = stand.solid.clone();
        uploads.lock().unwrap().put((0, 0), stand, true);
        frame(&uploads, eye, None).take_on(&mut paper);
        assert_eq!(bytes(paper.chunk((0, 0)).0), bytes(&new));
    }

    /// A world drawn for the first time has all it made still waiting to be sent, so none of it is made again; one whose
    /// place on the GPU another world took is told that what it had there is gone, its paste preview too.
    #[test]
    fn only_a_world_another_drew_over_is_sent_again() {
        let lost = |p: &Paint| p.lost.load(std::sync::atomic::Ordering::Relaxed);
        let world = |owner: u64| {
            let uploads = Arc::new(Mutex::new(Uploads { clear: true, ..Default::default() }));
            uploads.lock().unwrap().put((0, 0), alone(&chunk(0, 1, |_, _, _| world::intern("stone"))), false);
            Paint { owner, ..frame(&uploads, [8.0, 30.0, 8.0], None) }
        };
        let (one, other) = (world(1), world(2));
        let clear = MeshData { water: vec![bytemuck::Zeroable::zeroed(); 4], ..MeshData::new() };
        one.uploads.lock().unwrap().ghost = Some(vec![((0, 0), clear)]);
        let mut paper = Paper::default();
        for (w, ghost) in [(&one, 1), (&other, 0)] {
            w.take_on(&mut paper);
            assert_eq!(paper.ghost, ghost, "the preview of world {}", w.owner);
            assert!(!lost(w), "all of it is made again though nothing was lost");
            assert!(paper.held.chunks.contains_key(&(0, 0)));
        }
        one.take_on(&mut paper);
        assert!(lost(&one) && paper.held.chunks.is_empty(), "the other's chunks are drawn as its own");
    }

    /// A page with nothing in it goes after a while and the next one made takes its place, while the meshes in the others stay
    /// where they are; once the world is closed they all go. (None ever went: the graphics card held as much as a flight
    /// had needed at the most till the app was closed.)
    #[test]
    fn pages_are_let_go_of_when_empty_and_when_the_world_is_closed() {
        // (More than half a page each, so none shares one.)
        let mesh = |n: u8| {
            let corner = Vert { color: [n; 4], ..bytemuck::Zeroable::zeroed() };
            MeshData { solid: vec![corner; PAGE_VERTS as usize / 8 * 4 + 4], lo: 0.0, hi: 1.0, ..MeshData::new() }
        };
        let uploads = Arc::new(Mutex::new(Uploads::default()));
        let mut paper = Paper::default();
        let paint = Paint { owner: 7, ..frame(&uploads, [8.0, 30.0, 8.0], None) };
        let send = |paper: &mut Paper, chunks: &[u8]| {
            chunks.iter().for_each(|&n| uploads.lock().unwrap().put((i32::from(n), 0), mesh(n), false));
            while !uploads.lock().unwrap().add.is_empty() {
                paint.take_on(paper);
            }
        };
        let pages = |paper: &Paper| paper.pages.iter().map(|p| !p.is_empty()).collect::<Vec<_>>();
        let whole = |paper: &Paper, chunks: &[u8]| chunks.iter().all(|&n| paper.chunk((i32::from(n), 0)).0.iter().all(|v| v.color == [n; 4]));
        send(&mut paper, &[1, 2, 3]);
        assert_eq!(pages(&paper), [true; 3]);
        uploads.lock().unwrap().drop_chunk((2, 0));
        paint.take_on(&mut paper);
        assert_eq!(pages(&paper), [true; 3], "gone at once, though more may be on its way");
        paper.let_go_pages(std::time::Duration::ZERO);
        assert_eq!(pages(&paper), [true, false, true]);
        assert!(whole(&paper, &[1, 3]));
        send(&mut paper, &[4]);
        assert_eq!(pages(&paper), [true; 3]);
        assert!(whole(&paper, &[1, 3, 4]));
        paper.let_go_closed();
        assert_eq!((paper.held.chunks.len(), pages(&paper)), (3, vec![true; 3]), "gone though the world is open");
        drop(paint);
        paper.let_go_closed();
        assert_eq!((paper.held.chunks.len(), pages(&paper)), (0, vec![false; 3]));
    }

    /// wgpu is asked to clear up once a second while the frames follow one another, never by the first after a pause.
    #[test]
    fn wgpu_clears_up_only_while_drawing() {
        let start = std::time::Instant::now();
        let mut c = ClearUp { frame: start, last: start };
        let mut due = |ms: u64| c.due(start + std::time::Duration::from_millis(ms));
        let drawing: Vec<u64> = (1..=300).map(|n| n * 10).filter(|&ms| due(ms)).collect();
        assert_eq!(drawing, [1000, 2000, 3000]);
        assert!(!due(60_000) && due(60_010) && !due(60_020));
    }

    /// Only the region files used last are held, one in use all the while is not read twice, and at rest they go one by one.
    #[test]
    fn region_files_not_used_are_let_go_of() {
        let dir = std::env::temp_dir().join(format!("mctk-regions-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // (An empty file is a region with no chunks.)
        let last = REGIONS_KEPT as i32 * 3;
        (0..=last).for_each(|x| std::fs::write(dir.join(format!("r.{x}.0.mca")), b"").unwrap());
        let regions = Regions::default();
        let held = || regions.0.lock().unwrap().len();
        let used = regions.get(&dir, 0, 0).unwrap();
        let passed = Arc::downgrade(&regions.get(&dir, 1, 0).unwrap());
        for x in 1..=last {
            let there = regions.get(&dir, x, 0).unwrap();
            assert!(Arc::ptr_eq(&there, &regions.get(&dir, x, 0).unwrap()));
            assert!(Arc::ptr_eq(&used, &regions.get(&dir, 0, 0).unwrap()), "read again though it is in use");
            assert!(held() <= REGIONS_KEPT);
        }
        assert!(passed.upgrade().is_none(), "held long after it was used");
        assert!(regions.get(&dir, 1, 0).is_some() && regions.get(&dir, 0, 1).is_none());
        regions.let_go_unused(std::time::Duration::from_secs(600));
        for left in (0..REGIONS_KEPT).rev() {
            assert_eq!(held(), left + 1);
            regions.let_go_unused(std::time::Duration::ZERO);
        }
        assert_eq!(held(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// One long gap between frames is a pause, after which no frame may take long sending; where all frames come slowly, a
    /// share of the time between them may.
    #[test]
    fn a_pause_is_not_taken_for_slow_frames() {
        let mut held = Held::default();
        let start = std::time::Instant::now();
        let mut after = |ms: u64| held.frame_time(start + std::time::Duration::from_millis(ms)).as_millis();
        assert_eq!([0, 10, 20, 5020, 5030].map(&mut after), [0, 0, 10, 10, 10]);
        assert_eq!([5630, 6230, 6830].map(&mut after), [10, 600, 600]);
    }

    /// Whatever see-through faces a look from the eye passes through, the farther is drawn before the nearer, wherever the
    /// eye is. (Water was painted over slime in front of it.)
    #[test]
    fn see_through_faces_are_drawn_farthest_first() {
        let id = |name: &str| id_of_state(&format!("minecraft:{name}"), "");
        let (stone, water, slime, glass, ice) = (id("stone"), id("water"), id("slime_block"), id("red_stained_glass"), id("ice"));
        // A sea with a raft of slime on it, a glass wall and some ice, over two chunks.
        let of = |cx: usize| {
            chunk(0, 2, move |x, y, z| {
                let x = x + cx * 16;
                match y {
                    0 => stone,
                    1..=5 if (10..14).contains(&x) && z == 4 => 0,
                    1..=5 => water,
                    6 if (3..20).contains(&x) && (5..11).contains(&z) => slime,
                    6..=9 if x == 22 => glass,
                    6 if z == 14 => ice,
                    _ => 0,
                }
            })
        };
        let blocks = [Arc::new(of(0)), Arc::new(of(1))];
        let uploads = Arc::new(Mutex::new(Uploads::default()));
        let (atlas, mut known) = (Mutex::new(Atlas::new()), Known::default());
        for cx in 0..2usize {
            let mut near = [None, None, None, None];
            near[1 - cx] = Some(blocks[1 - cx].clone());
            let m = mesh(cx as i32, 0, &blocks[cx], &if cx == 0 { [None, near[1].take(), None, None] } else { [near[0].take(), None, None, None] }, &atlas, &mut known);
            assert!(!m.spots.is_empty() && m.spots.len() * 4 == m.water.len());
            uploads.lock().unwrap().put((cx as i32, 0), m, false);
        }
        let mut paper = Paper::default();
        let mut crossed = 0;
        for eye in [[-9.0, 14.0, -7.0], [16.2, 20.0, 8.3], [40.0, 7.5, 9.0], [12.4, 3.3, 4.6], [25.0, 9.0, -20.0], [5.5, 7.9, 30.0]] {
            let paint = frame(&uploads, eye, None);
            // (Sorting has a share of each frame: a few frames for all of it.)
            let mut draws = paint.take_on(&mut paper);
            for _ in 0..20 {
                draws = paint.take_on(&mut paper);
            }
            // The see-through faces in the order they are drawn.
            let mut faces: Vec<[[f32; 3]; 4]> = Vec::new();
            for &(page, first, count) in &draws.runs[3] {
                for &[n, _, _, base, _] in &draws.args[first as usize..(first + count) as usize] {
                    faces.extend(paper.pages[page][base as usize..][..n as usize / 6 * 4].chunks(4).map(|f| [0, 1, 2, 3].map(|k| f[k].pos)));
                }
            }
            for step in 0..4000 {
                // Looks spread all round.
                let (a, h) = (step as f32 * 2.399_963, 1.0 - 2.0 * (step as f32 + 0.5) / 4000.0);
                let flat = (1.0 - h * h).sqrt();
                let dir = [a.cos() * flat, h, a.sin() * flat];
                let mut last = f32::INFINITY;
                for f in &faces {
                    let span = |k: usize| f.iter().fold((f32::MAX, f32::MIN), |(lo, hi), c| (lo.min(c[k]), hi.max(c[k])));
                    let sides = [span(0), span(1), span(2)];
                    let Some(k) = (0..3).find(|k| sides[*k].1 - sides[*k].0 < 1e-4) else { continue };
                    let t = (sides[k].0 - eye[k]) / dir[k];
                    let inside = |j: usize| (sides[j].0 + 1e-3..sides[j].1 - 1e-3).contains(&(eye[j] + dir[j] * t));
                    if t > 1e-3 && (0..3).all(|j| j == k || inside(j)) {
                        assert!(t <= last + 0.02, "from {eye:?} along {dir:?}: a face {t} off is drawn over one {last} off");
                        crossed += usize::from(last.is_finite());
                        last = t;
                    }
                }
            }
        }
        assert!(crossed > 2000, "{crossed}");
    }

    /// Water beside or behind a part of a block that covers it has no face of its own there: seen through the surface it was
    /// a dark patch on the bank.
    #[test]
    fn water_has_no_faces_behind_stairs_and_paths() {
        let state = |name: &str, props: &str| id_of_state(&format!("minecraft:{name}"), props);
        let (stone, water, path) = (state("stone", ""), state("water", ""), state("dirt_path", ""));
        let upright = |m: &MeshData| m.water.chunks(4).filter(|f| (f[0].pos[1] - f[2].pos[1]).abs() > 0.1 || (f[1].pos[1] - f[3].pos[1]).abs() > 0.1).count();
        let tops = |m: &MeshData| m.water.chunks(4).filter(|f| f.iter().all(|v| (v.pos[1] - f[0].pos[1]).abs() < 0.2)).count();
        // A canal four wide in stone, with whatever is on its banks at the water's height, and in it.
        let canal = |bank: [u16; 2], bed: u16| {
            chunk(0, 1, move |x, y, z| match y {
                0 => stone,
                1 if z == 5 => bank[0],
                1 if z == 10 => bank[1],
                1 if x == 0 || x == 15 || !(5..=10).contains(&z) => stone,
                1 if (6..10).contains(&z) && x == 8 => bed,
                1 => water,
                _ => 0,
            })
        };
        // (Closed at its ends by stone, so nothing of it faces the chunks beside.)
        let stairs = |facing: &str, wet: bool| state("stone_brick_stairs", &format!("facing={facing},half=bottom,shape=straight,waterlogged={wet}"));
        for (what, b) in [
            ("stone banks", canal([stone, stone], water)),
            ("paths", canal([path, path], water)),
            ("the backs of stairs", canal([stairs("south", false), stairs("north", false)], water)),
            ("waterlogged stairs in it", canal([stone, stone], stairs("north", true))),
            ("waterlogged leaves in it", canal([stone, stone], state("mangrove_leaves", "distance=1,persistent=true,waterlogged=true"))),
        ] {
            let m = alone(&b);
            assert_eq!(upright(&m), 0, "{what}");
            assert!(tops(&m) >= 14 * 4, "{what}: the surface has {} faces", tops(&m));
            // One look all over: the same light and the same clearness on every top.
            assert!(m.water.chunks(4).all(|f| f.iter().all(|v| v.color[3] == 255 && v.light == m.water[0].light)), "{what}: the surface is not even");
        }
        // The steps' side is open: there the water does show its face.
        assert!(upright(&alone(&canal([stairs("north", false), stone], water))) > 0);
        // A light block in the water is not a hole in it.
        assert_eq!(state("light", "level=15,waterlogged=true"), water);
        assert_eq!(state("light", "level=15,waterlogged=false"), 0);
    }

    /// What waits for a worker is taken by how soon it is wanted (an edit, meshes, chunks to read, the land far off), then by
    /// how near the view it is, wherever that is by then; a newer mesh of a chunk takes the older one's place, and what is
    /// not wanted where the view is now is given up.
    #[test]
    fn jobs_are_taken_by_how_soon_they_are_wanted_then_by_distance() {
        let jobs = Jobs::default();
        let blocks = Arc::new(chunk(0, 1, |_, _, _| 0));
        let none = || [None, None, None, None];
        let mesh = |key: Key, version: u32| Job::Mesh { key, version, me: blocks.clone(), near: none() };
        let tile = |number: u64| FarTile { key: (0, 0), number, cell: 2, parts: Default::default(), edge: 0, bare: true };
        jobs.looked_at(false);
        jobs.looked_at(true);
        jobs.add([Job::Far(tile(1)), Job::Load((9, 9)), Job::Load((1, 0)), Job::Load((-4, 0)), Job::Load((30, 0))]);
        // (Of two meshes of one chunk only the newer is made, and none of a chunk that is read again.)
        jobs.add([mesh((6, 6), 1), mesh((-3, 0), 1), mesh((6, 6), 2), mesh((20, 20), 1)]);
        jobs.add([Job::Again { key: (20, 20), version: 2, near: none() }]);
        let next = || match jobs.take(None) {
            Some(Job::Again { key, .. }) => format!("edit {key:?}"),
            Some(Job::Mesh { key, version, .. }) => format!("mesh {key:?} {version}"),
            Some(Job::Load(key)) => format!("read {key:?}"),
            Some(Job::Far(tile)) => format!("far {:?} {}", tile.key, tile.number),
            _ => String::new(),
        };
        assert_eq!([next(), next(), next(), next()], ["edit (20, 20)", "mesh (-3, 0) 1", "mesh (6, 6) 2", "read (1, 0)"]);
        // The view moves on: what is nearest there comes first.
        assert_eq!(jobs.look_from((9, 8), |(_, key)| key != (30, 0)), [(Kind::Load, (30, 0))]);
        assert!(jobs.sooner_than_far());
        assert_eq!([next(), next()], ["read (9, 9)", "read (-4, 0)"]);
        assert!(!jobs.sooner_than_far());
        // A tile not finished is taken up again, unless it was asked for anew.
        assert_eq!(next(), "far (0, 0) 1");
        jobs.put_back(tile(1));
        assert_eq!(next(), "far (0, 0) 1");
        jobs.add([Job::Far(tile(2))]);
        jobs.put_back(tile(1));
        assert_eq!(next(), "far (0, 0) 2");
        for order in [[1, 2], [2, 1]] {
            for number in order {
                jobs.put_back(tile(number));
            }
            assert_eq!(next(), "far (0, 0) 2", "put back in the order {order:?}");
        }
        assert!(jobs.waiting().jobs.is_empty());
        // On the flat map the land further out waits, and asks for no frames, till it is looked at again.
        jobs.add([Job::Far(tile(3)), Job::Load((1, 1))]);
        let leave = |far: bool| jobs.waiting().seen[usize::from(far)] = std::time::Instant::now().checked_sub(LEFT_AFTER);
        leave(true);
        jobs.waiting().in_hand = 0;
        assert!(jobs.busy() && jobs.sooner_than_far());
        assert_eq!(next(), "read (1, 1)");
        jobs.waiting().in_hand = 0;
        assert!(!jobs.busy() && jobs.sooner_than_far());
        let waits = |far: bool| {
            std::thread::scope(|s| {
                let worker = s.spawn(next);
                std::thread::sleep(std::time::Duration::from_millis(60));
                assert!(!worker.is_finished(), "nobody looks at it");
                jobs.looked_at(far);
                worker.join().unwrap()
            })
        };
        assert_eq!(waits(true), "far (0, 0) 3");
        // On another page everything does.
        jobs.add([Job::Load((1, 2))]);
        leave(false);
        assert_eq!(waits(false), "read (1, 2)");
        jobs.waiting().closed = true;
        assert!(jobs.take(None).is_none());
    }

    /// While the view flies, half the workers' time is for the land further out where nothing of it is drawn yet. An edit goes
    /// first all the same, and once the view stands still the real blocks do.
    #[test]
    fn a_flight_leaves_half_the_time_to_bare_land() {
        let jobs = Jobs::default();
        let ms = std::time::Duration::from_millis;
        let fill = |bare: bool| {
            jobs.waiting().jobs.clear();
            jobs.waiting().order = Default::default();
            jobs.add((0..300).map(|x| Job::Load((x, 0))));
            jobs.add((0..100).map(|x| Job::Far(FarTile { key: (x, 0), number: 1, cell: 1, parts: Default::default(), edge: 0, bare })));
            jobs.looked_at(false);
            jobs.looked_at(true);
        };
        // How long workers are at the real blocks and at the land further out in so many jobs (2 and 8 ms each).
        let times = |many: usize| {
            let (mut done, mut spent) = (None, [0u64; 2]);
            for _ in 0..many {
                let far = matches!(jobs.take(done), Some(Job::Far(_)));
                let took = if far { 8 } else { 2 };
                spent[usize::from(far)] += took;
                done = Some((far, ms(took)));
            }
            spent
        };
        fill(true);
        assert_eq!(times(100), [200, 0], "standing still");
        // (It comes to one chunk after another.)
        jobs.look_from((1, 0), |_| true);
        assert!(!jobs.waiting().flies());
        jobs.look_from((2, 0), |_| true);
        assert!(jobs.waiting().flies());
        fill(true);
        let [near, far] = times(200);
        assert!(near.abs_diff(far) <= 2 * OWED as u64 / 1000, "{near} ms and {far} ms");
        jobs.waiting().owed = OWED;
        jobs.add([Job::Again { key: (50, 0), version: 1, near: [None, None, None, None] }]);
        assert!(matches!(jobs.take(None), Some(Job::Again { .. })), "an edit waits");
        // What is drawn already, if not as fine as it is to be, waits for the blocks.
        fill(false);
        assert_eq!(times(100), [200, 0], "for what is drawn already");
        jobs.waiting().flew = std::time::Instant::now().checked_sub(LEFT_AFTER);
        fill(true);
        assert_eq!(times(100), [200, 0], "standing still again");
    }

    /// However many workers there are, and though a tile takes far longer than a chunk (in a world that is slow to read),
    /// half of them stay with the real blocks. (All took a tile at once, and were at tiles most of the time.)
    #[test]
    fn half_the_workers_stay_with_the_real_blocks_in_a_flight() {
        for (workers, read, tile) in [(12, 5, 100), (12, 1, 6), (3, 2, 30)] {
            let jobs = Jobs::default();
            jobs.waiting().workers = workers;
            jobs.add((0..20_000).map(|x| Job::Load((x, 0))));
            jobs.add((0..2000).map(|x| Job::Far(FarTile { key: (x, 0), number: 1, cell: 1, parts: Default::default(), edge: 0, bare: true })));
            jobs.looked_at(false);
            jobs.looked_at(true);
            jobs.look_from((1, 0), |_| true);
            jobs.look_from((2, 0), |_| true);
            // When each worker is done, and with what.
            let mut at = vec![(0, None); workers];
            let mut spent = [0; 2];
            for _ in 0..2000 {
                let w = at.iter_mut().min_by_key(|w| w.0).unwrap();
                let far = matches!(jobs.take(w.1), Some(Job::Far(_)));
                let took = if far { tile } else { read };
                spent[usize::from(far)] += took;
                *w = (w.0 + took, Some((far, std::time::Duration::from_millis(took))));
            }
            let [near, far] = spent;
            assert!(near * 5 >= far * 4 && far * 3 >= near, "{workers} workers: {near} ms and {far} ms");
        }
    }

    /// However the view moves about, each chunk in range is there, found empty or on its way after every frame, none it left
    /// behind is waited for, and all comes in the end, the land further out too.
    #[test]
    fn a_view_that_moves_about_gets_all_its_chunks() {
        let mut w = World::new(PathBuf::from("no such world"), Edition::Java, "minecraft:overworld", None, Default::default());
        let (ctx, radius) = (egui::Context::default(), 5);
        let mut at = (0.0f32, 0.0f32);
        for step in 0..60 {
            at = (at.0 + [3.0, 40.0, -170.0, 700.0, 0.0][step % 5], at.1 + [-9.0, 25.0, 0.0][step % 3]);
            w.update(&ctx, at, radius);
            w.update_lod(at, radius);
            let view = chunk_at(at);
            for (dx, dz) in (-radius..=radius).flat_map(|dx| (-radius..=radius).map(move |dz| (dx, dz))) {
                let key = (view.0 + dx, view.1 + dz);
                let known = w.loading.contains(&key) || w.absent.contains(&key) || w.loaded.contains_key(&key);
                assert!(known || !within(key, view, radius), "{key:?} is not asked for, seen from {view:?}");
            }
            assert!(w.absent.iter().chain(w.gens.keys()).all(|k| within(*k, view, radius + MARGIN)));
        }
        for _ in 0..6000 {
            let idle = !w.jobs.busy();
            w.update(&ctx, at, radius);
            w.update_lod(at, radius);
            if idle && !w.jobs.busy() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!((w.todo(), w.far_left(), w.loading.len()), (0, 0, 0));
        assert!(!w.lods.is_empty() && w.lods.values().all(|t| t.asked.is_none()));
        // The flat map somewhere else lets go of the land further out: back where the view was it is asked for again.
        let there = |w: &World| {
            let (view, across) = (chunk_at(at), lod_reach(radius) / LOD_TILE + 1);
            let around = (-across..=across).flat_map(|dx| (-across..=across).map(move |dz| (dx, dz))).map(|(dx, dz)| (tile_of(view).0.0 + dx, tile_of(view).0.1 + dz));
            around.filter(|k| tile_wanted(tile_off(*k, view), radius)).all(|k| w.lods.get(&k).is_some_and(|t| t.coming() > 0))
        };
        assert!(there(&w));
        w.update(&ctx, (at.0 + 4000.0, at.1), radius);
        assert!(!there(&w));
        w.update(&ctx, at, radius);
        w.update_lod(at, radius);
        assert!(there(&w), "let go of, and not asked for again");
    }

    /// The meshes that wait go to the GPU a few at a time, each to its own place, and those given room again after others
    /// were taken away too: an edit's first, then the land further out where nothing is drawn yet, the nearest blocks, and last
    /// what is drawn already of that land.
    #[test]
    fn meshes_are_sent_each_to_its_place() {
        let names = ["stone", "dirt", "oak_planks", "water", "glass"];
        let made = |key: Key, n: usize| {
            let id = world::intern(names[n % names.len()]);
            mesh(key.0, key.1, &chunk(0, 1, |x, y, z| if (x + y as usize * 3 + z * 7) % (n + 2) == 0 { id } else { 0 }), &[None, None, None, None], &Mutex::new(Atlas::new()), &mut Known::default())
        };
        let uploads = Arc::new(Mutex::new(Uploads::default()));
        let mut paper = Paper::default();
        let eye = [8.0, 100.0, 8.0];
        let mut there: HashMap<Key, (Vec<Vert>, Vec<Vert>)> = HashMap::new();
        for round in 0..4usize {
            for x in 0..6 {
                for z in 0..5 {
                    let key = (x, z);
                    let n = (x * 5 + z) as usize + round * 3;
                    let mut up = uploads.lock().unwrap();
                    match (n * 7 + round) % 4 {
                        0 if round > 0 => {
                            up.drop_chunk(key);
                            there.remove(&key);
                        }
                        1 if round > 0 => {}
                        _ => {
                            let m = made(key, n);
                            there.insert(key, (m.solid.clone(), m.water.clone()));
                            up.put(key, m, false);
                        }
                    }
                }
            }
            let waits = || !uploads.lock().unwrap().add.is_empty();
            while waits() {
                frame(&uploads, eye, None).take_on(&mut paper);
            }
            assert_eq!(paper.held.chunks.len(), there.len());
            for (key, (solid, water)) in &there {
                let sorted = |v: &[Vert]| {
                    let mut faces: Vec<Vec<u8>> = v.chunks(4).map(|f| bytes(f).to_vec()).collect();
                    faces.sort();
                    faces
                };
                assert_eq!(bytes(paper.chunk(*key).0), bytes(solid), "{key:?} in round {round}");
                assert_eq!(sorted(paper.chunk(*key).1), sorted(water), "{key:?} in round {round}");
            }
        }
        let mut up = Uploads::default();
        for (key, soon) in [((4, 0), false), ((9, 9), true), ((0, 1), false)] {
            up.put(key, made(key, 1), soon);
        }
        up.put_tile((0, 0), made((0, 0), 1), false);
        assert_eq!(up.in_order(|k| apart(k, (0, 0))), [(false, (9, 9)), (false, (0, 1)), (false, (4, 0)), (true, (0, 0))]);
        // (Where nothing is drawn yet it goes first: what was left behind there waits for it.)
        up.put_tile((8, 8), made((8, 8), 1), true);
        assert_eq!(up.in_order(|k| apart(k, (0, 0))), [(false, (9, 9)), (true, (8, 8)), (false, (0, 1)), (false, (4, 0)), (true, (0, 0))]);
    }

    /// Hills with trees, overhangs, lakes with ice on them and plants (in the lakes too), another way in every chunk. Some of
    /// them float.
    fn hills(seed: i32) -> Blocks {
        let ids = ["stone", "dirt", "grass_block", "water", "oak_leaves", "oak_log", "short_grass", "snow", "kelp_plant", "ice"].map(|name| id_of_state(&format!("minecraft:{name}"), ""));
        let [stone, dirt, grass, water, leaves, log, plant, snow, kelp, ice] = ids;
        let rand = |a: i32, b: i32, c: i32| (a.wrapping_mul(73_856_093) ^ b.wrapping_mul(19_349_663) ^ c.wrapping_mul(83_492_791) ^ seed.wrapping_mul(6_542_989)).rotate_left(13).wrapping_mul(1_540_483_477).rotate_left(7).rem_euclid(1000);
        chunk(-1, 6, |x, y, z| {
            let (x, z) = (x as i32, z as i32);
            let high = 20 + rand(x / 3, 1, z / 3) % 14 + rand(x / 7, 2, z / 7) % 25;
            match y {
                -16 if seed % 4 == 0 => stone,
                -3..=-1 if seed % 3 == 0 => 0,
                _ if seed % 4 == 1 && y < high - 14 - rand(x / 2, 7, z / 2) % 25 => 0,
                _ if y < high - 3 => if rand(x / 2, y / 3, z / 2) < 150 { 0 } else { stone },
                _ if y < high => dirt,
                _ if y == high => grass,
                31 if rand(x / 4, 8, z / 4) < 200 => ice,
                _ if y < 32 => if rand(x, 6, z) < 150 { kelp } else { water },
                _ if y == high + 1 && rand(x, 3, z) < 200 => plant,
                _ if y == high + 1 && rand(x, 3, z) < 300 => snow,
                _ if y <= high + 6 && rand(x, 4, z) < 40 => log,
                _ if (high + 5..high + 9).contains(&y) && rand(x / 4, 5, z / 4) < 300 => leaves,
                _ => 0,
            }
        })
    }

    /// One reading of a chunk has its cells of every size as they are when read from its blocks for that size alone.
    #[test]
    fn one_reading_has_the_land_in_every_size() {
        // Read for one size, column by column.
        let straight = |b: &Blocks, cell: usize| {
            let (bottom, n) = (b.min_section * 16, 16 / cell as i32);
            let highest = |x: i32, z: i32, or_water: bool| {
                let counts = |id: u16| if or_water { lod_kind(id).is_some() } else { is_bed(id) };
                let shows = |y: &i32| counts(b.get(x as usize, *y, z as usize));
                (bottom..b.end_section() * 16).rev().find(shows).unwrap_or(bottom - 1)
            };
            let lowest = (0..256).map(|c| highest(c % 16, c / 16, false)).min().unwrap();
            let end = (bottom..b.end_section() * 16).find(|&y| (0..256).any(|c| is_ground(b.get(c % 16, y, c / 16))));
            let cells = (0..n * n).map(|i| {
                let c = cell as i32;
                let mut all: Vec<_> = (0..c * c).map(|j| (i % n * c + j % c, i / n * c + j / c)).map(|(x, z)| (highest(x, z, true), x, z)).collect();
                all.sort_unstable();
                let (high, x, z) = all[all.len() / 2];
                let ground = highest(x, z, false);
                let around = [(-c, 0), (c, 0), (0, -c), (0, c)].map(|(dx, dz)| (x + dx, z + dz)).map(|(x, z)| ((0..16).contains(&x) && (0..16).contains(&z)).then(|| highest(x, z, false)));
                let edge = around.contains(&None);
                let low = (around.into_iter().map(|y| y.unwrap_or(ground - CLIFF)).fold(ground, i32::min) - UNDER).max(bottom);
                let mut runs: Vec<Run> = Vec::new();
                for y in low..=high {
                    let Some((rgb, water)) = lod_kind(b.get(x as usize, y, z as usize)) else { continue };
                    // (Ground is in the color of what grows on it in the water.)
                    let grown = grown_color(b.get(x as usize, y + 1, z as usize)).filter(|_| !water);
                    let rgb = grown.unwrap_or(rgb);
                    match runs.last_mut() {
                        Some(r) if grown.is_none() && (r.rgb, r.water, i32::from(r.hi)) == (rgb, water, y) => r.hi += 1,
                        _ => runs.push(Run { lo: y as i16, hi: y as i16 + 1, foot: y as i16, rgb, water, under: false }),
                    }
                }
                // (Water cut off there goes on down.)
                if let Some(r) = runs.first_mut().filter(|r| r.water && i32::from(r.lo) == low) {
                    r.foot = i16::MIN;
                }
                // (And how the ground goes on under that: at the chunk's edge what comes under its gaps too, and as far down as the
                // land in the chunk goes.)
                let deep = if edge { (low - FURTHER).min(lowest - UNDER) } else { low - FURTHER }.max(bottom);
                let at = |y: i32| b.get(x as usize, y, z as usize);
                let solid = |y: i32| is_ground(at(y));
                for y in (deep..low).rev().take_while(|&y| edge || (y..=low).all(solid)).filter(|&y| solid(y)) {
                    let foot = y as i16;
                    match runs.first_mut() {
                        Some(r) if solid(y + 1) => (r.foot, r.lo) = (foot, if r.under { foot } else { r.lo }),
                        _ => runs.insert(0, Run { lo: foot, hi: foot + 1, foot, rgb: lod_kind(at(y)).unwrap().0, water: false, under: true }),
                    }
                }
                let goes_on = low > bottom && solid(deep) && (edge || (deep..=low).all(solid));
                // (Where there is nothing beside it, one cut off at its floor, or known further down, goes down to the end.)
                // (Not if there is a gap so high.)
                let further = |r: &Run| (r.under || i32::from(r.lo) == low) && (goes_on || i32::from(r.foot) < deep + CAVERN);
                let feet = runs.first().map_or(0, |r| end.filter(|&end| end < deep && further(r)).map_or(r.foot, |end| end as i16));
                (runs, goes_on, feet)
            });
            cells.collect::<Vec<_>>()
        };
        // (Some of the ground that is cut off goes on, and some ends further down, with more under it.)
        let (mut all, mut cut, mut under, mut feet) = (0, [0; 2], 0, [0; 2]);
        for seed in 0..24 {
            // (The last has nothing in it.)
            let b = if seed == 23 { chunk(-4, 2, |_, _, _| 0) } else { hills(seed) };
            let land = Land::new(&b);
            for cell in [1usize, 2, 4, 8] {
                let (made, right) = (land.cells(cell), straight(&b, cell));
                assert_eq!(made.starts.len(), right.len() + 1);
                for (i, (runs, goes_on, foot)) in right.iter().enumerate() {
                    assert!(made.at(i) == &runs[..], "chunk {seed}, cell {i} of {cell} blocks");
                    assert_eq!(made.feet[i], *foot, "chunk {seed}, cell {i} of {cell} blocks");
                    all += runs.len();
                    feet[usize::from(runs.first().is_some_and(|r| r.foot > *foot))] += 1;
                    // (And hides what is beside it up to its first gap or water.)
                    let gap = runs.windows(2).position(|w| w[0].hi != w[1].lo || w[1].water).unwrap_or(runs.len().max(1) - 1);
                    assert_eq!(made.hides[i], if *goes_on { runs[gap].hi } else { i16::MIN });
                    cut[usize::from(*goes_on)] += usize::from(runs.iter().any(|r| r.foot < r.lo));
                    under += runs.iter().filter(|r| r.under).count();
                }
            }
        }
        assert!(all > 20_000 && cut.iter().chain(&feet).all(|&n| n > 500) && under > 500, "{all}, {cut:?}, {under}, {feet:?}");
    }

    /// A cliff between two chunks further out is closed down to the ground at its foot, however high it is and whatever it is
    /// made of, and at the edge of a tile a good way down, or to the bottom where nothing is saved. What ends in the air ends
    /// there, however thick it is, and a window or a cave's mouth is all that is open in a wall.
    #[test]
    fn a_cliff_further_out_has_no_hole() {
        let [stone, dirt] = ["stone", "dirt"].map(|name| id_of_state(&format!("minecraft:{name}"), ""));
        let land = |from: i32, to: i32| Some(Arc::new(Land::new(&chunk(0, 6, |_, y, _| match y {
            _ if y < from || y >= to => 0,
            _ if y % 5 == 0 => dirt,
            _ => stone,
        }))));
        // How far down and up the faces between two chunks go, those that meet as one.
        let walls = |far: &MeshData, x: f32, z: f32| {
            let mut faces: Vec<(i32, i32)> = far.solid.chunks(4).filter(|f| f.iter().all(|v| v.pos[0] == x && v.pos[2] >= z) && f.iter().any(|v| v.pos[2] == z)).map(|f| {
                let ys = f.iter().map(|v| v.pos[1] as i32);
                (ys.clone().min().unwrap(), ys.max().unwrap())
            }).collect();
            faces.sort_unstable();
            assert!(faces.windows(2).all(|w| w[0].1 <= w[1].0), "one over the other: {faces:?}");
            faces.dedup_by(|b, a| {
                let meet = a.1 == b.0;
                a.1 = if meet { b.1 } else { a.1 };
                meet
            });
            faces
        };
        let side = |far: &MeshData, x: f32, z: f32| {
            let faces = walls(far, x, z);
            assert!(faces.len() < 2, "a hole: {faces:?}");
            (faces.first().map(|f| f.0), faces.last().map(|f| f.1))
        };
        for cell in [1, 2, 4, 8] {
            for high in [30, 47, 48, 49, 50, 90] {
                let mut parts: [Option<Arc<Land>>; TILE_CHUNKS] = Default::default();
                (parts[0], parts[1], parts[10]) = (land(0, high), land(0, 20), land(high - 8, high));
                let far = lod_mesh((0, 0), cell, &parts, 0, &mut Known::default());
                assert_eq!(side(&far, 16.0, 0.0), (Some(20), Some(high)), "cells of {cell} blocks");
                assert_eq!(side(&far, 0.0, 0.0), (Some((high - 1 - CLIFF - UNDER - FURTHER).max(0)), Some(high)));
                assert_eq!(side(&far, 32.0, 32.0), (Some(high - 8), Some(high)), "what hangs in the air");
                // (Where there is nothing the real blocks have it down to the bottom too.)
                for nothing in [None, land(0, 0)] {
                    parts[1] = nothing;
                    let far = lod_mesh((0, 0), cell, &parts, u16::MAX, &mut Known::default());
                    assert_eq!([(0.0, 0.0), (16.0, 0.0), (32.0, 32.0)].map(|(x, z)| side(&far, x, z).0), [Some(0), Some(0), Some(high - 8)]);
                }
            }
            // (Also over a cave deep down. That is where the ground ends, above an empty section, or as an island. A window is open,
            // and what is high over the ground ends where it does, however thick it is.)
            let over = |air: std::ops::Range<i32>, from: i32| Some(Arc::new(Land::new(&chunk(-2, 8, |_, y, _| if (from..90).contains(&y) && !air.contains(&y) { stone } else { 0 }))));
            let whole = |foot: i32| vec![(foot, 90)];
            for (what, right) in [(over(36..41, 0), whole(0)), (over(30..50, 3), whole(3)), (over(30..56, 3), whole(56)), (over(0..0, 20), whole(20)), (over(60..70, 0), vec![(0, 60), (70, 90)]), (over(10..80, 0), whole(80))] {
                let far = lod_mesh((0, 0), cell, &std::array::from_fn(|i| what.clone().filter(|_| i == 0)), u16::MAX, &mut Known::default());
                assert_eq!([walls(&far, 0.0, 0.0), walls(&far, 16.0, 0.0)], [right.clone(), right], "cells of {cell} blocks");
            }
            // A high wall with windows all the way down, at the edge of a chunk with land in it, goes down to that.
            let wall = Some(Arc::new(Land::new(&chunk(0, 8, |x, y, _| if y < 10 || x >= 12 && y < 124 && y % 6 > 1 { stone } else { 0 }))));
            let far = lod_mesh((0, 0), cell, &std::array::from_fn(|i| if i == 0 { wall.clone() } else { land(0, 10) }), 0, &mut Known::default());
            let open = std::iter::once((10, 12)).chain((2..21).map(|n| (n * 6 + 2, (n * 6 + 6).min(124))));
            assert_eq!(walls(&far, 16.0, 0.0), open.collect::<Vec<_>>(), "cells of {cell} blocks");
            // A hole in a wall, wherever it is, is open and has a wall behind it, and the wall it is in goes on under it, also
            // behind a tree. One in the ground, where nobody sees it, has no floor and no ceiling.
            for (from, to) in [(60, 64), (45, 50), (68, 73), (72, 84), (40, 66)] {
                let holed = Some(Arc::new(Land::new(&chunk(0, 6, |x, y, _| if y < 90 && (x < 12 || !(from..to).contains(&y)) { stone } else { 0 }))));
                let tree = Some(Arc::new(Land::new(&chunk(0, 6, |_, y, _| if y < 20 || (24..30).contains(&y) { stone } else { 0 }))));
                for beside in [land(0, 20), tree] {
                    let mut parts: [Option<Arc<Land>>; TILE_CHUNKS] = Default::default();
                    (parts[0], parts[1]) = (holed.clone(), beside);
                    let far = lod_mesh((0, 0), cell, &parts, 0, &mut Known::default());
                    let mut open = walls(&far, 16.0, 0.0);
                    // (The crown's own sides and what it covers of the wall come to the same.)
                    open.retain(|w| *w != (24, 30));
                    let foot = open.remove(0);
                    assert!(foot.0 == 20 && [24, from].contains(&foot.1), "{foot:?}");
                    assert_eq!(open.last(), Some(&(to, 90)), "cells of {cell} blocks, a hole from {from} to {to}");
                    assert!(open.len() == 1 || open[0] == (30, from), "{open:?}");
                    // (In the last cells before the plain.)
                    let last = (16 - cell) as f32;
                    let flat = |y: i32| far.solid.chunks(4).filter(|f| f.iter().all(|v| v.pos[1] == y as f32 && (last..=16.0).contains(&v.pos[0]))).count();
                    assert_eq!([flat(from), flat(to)], [16 / cell; 2], "its floor and its ceiling, cells of {cell} blocks, a hole from {from} to {to}");
                }
                let far = lod_mesh((0, 0), cell, &std::array::from_fn(|_| holed.clone()), 0, &mut Known::default());
                let flat = far.solid.chunks(4).filter(|f| f.iter().all(|v| v.pos[1] == f[0].pos[1] && v.pos[1] < to as f32 + 0.5) && to < 70);
                assert_eq!(flat.count(), 0, "cells of {cell} blocks, a hole from {from} to {to}");
            }
            for low in [40, 60, 70, 71] {
                // At the edge of the tile, beside nothing, and beside ground far below.
                let mut parts: [Option<Arc<Land>>; TILE_CHUNKS] = Default::default();
                (parts[0], parts[4]) = (land(low, 90), land(0, 20));
                let far = lod_mesh((0, 0), cell, &parts, 0, &mut Known::default());
                assert_eq!([side(&far, 0.0, 0.0), side(&far, 16.0, 0.0)], [(Some(low), Some(90)); 2], "cells of {cell} blocks");
                let south = far.solid.chunks(4).filter(|f| f.iter().all(|v| v.pos[2] == 16.0 && v.pos[1] > 20.0)).flatten();
                assert_eq!(south.map(|v| v.pos[1] as i32).min(), Some(low), "cells of {cell} blocks");
            }
            // Nothing goes down through the air under what stands on posts or hangs over (in the chunk's middle the ground under
            // it is not known).
            for wide in [0..16, 2..14] {
                let deck = chunk(0, 6, |x, y, z| if y < 20 || (30..38).contains(&y) && wide.contains(&x) && wide.contains(&z) { stone } else { 0 });
                let mut parts: [Option<Arc<Land>>; TILE_CHUNKS] = Default::default();
                parts[5] = Some(Arc::new(Land::new(&deck)));
                let far = lod_mesh((0, 0), cell, &parts, 0, &mut Known::default());
                let inside = |f: &&[Vert]| [0, 2].iter().any(|&i| f.iter().all(|v| v.pos[i] == f[0].pos[i])) && f.iter().any(|v| v.pos[1] > 20.0 && v.pos[1] < 30.0 || v.pos[1] == 20.0 && f.iter().any(|v| v.pos[1] >= 30.0));
                assert_eq!(far.solid.chunks(4).filter(inside).count(), 0, "cells of {cell} blocks");
            }
            // A hollow under the edge of a cliff has a wall at its back.
            let hollow = chunk(0, 6, |x, y, _| if y < 20 || y < 60 && (y >= 54 || x < 8) { stone } else { 0 });
            let mut parts: [Option<Arc<Land>>; TILE_CHUNKS] = Default::default();
            (parts[0], parts[1]) = (Some(Arc::new(Land::new(&hollow))), land(0, 20));
            let far = lod_mesh((0, 0), cell, &parts, 0, &mut Known::default());
            // (Cells of 8 blocks are all at the chunk's edge, where the ground under a gap is known.)
            let (z, foot) = if cell == 8 { (0.0, 20) } else { (4.0, 24) };
            assert_eq!(side(&far, 8.0, z), (Some(foot), Some(54)), "cells of {cell} blocks");
        }
    }

    /// A look over the land further out ends where it does at the real blocks: at no wall where there is only air, and hardly
    /// anywhere behind them. (Under what hangs over wide, the ground is left out.)
    #[test]
    fn a_look_over_the_land_further_out_ends_at_its_blocks() {
        let ids = ["stone", "oak_leaves", "oak_log", "water", "ice"].map(|name| id_of_state(&format!("minecraft:{name}"), ""));
        let [stone, leaves, log, water, ice] = ids;
        let made = |i: usize| match i {
            // A tower with windows all the way up, a platform on posts, trees with wide crowns, a cliff with a hollow under it, a
            // deep sea with ice on it, and hills.
            2 => chunk(-1, 6, |x, y, z| if y < 78 && (y < 14 || y % 6 > 2 || (x + z) % 3 == 0 || x.min(z) > 1 && x.max(z) < 12) { stone } else { 0 }),
            5 => chunk(-1, 6, |x, y, z| if y < 12 || (34..42).contains(&y) || y < 34 && x % 10 < 2 && z % 10 < 2 { stone } else { 0 }),
            6 => chunk(-1, 6, |x, y, z| match (x % 8).abs_diff(4).max((z % 8).abs_diff(4)) {
                _ if y < 14 => stone,
                0 if y < 28 => log,
                0..=3 if (26..32).contains(&y) => leaves,
                _ => 0,
            }),
            9 => chunk(-1, 6, |x, y, _| if y < 8 || y < 50 && (y >= 44 || x < 8) { stone } else { 0 }),
            10 => chunk(-1, 6, |x, y, z| match y {
                _ if y < -6 => stone,
                29 if (x / 4 + z / 4) % 2 == 0 => ice,
                _ if y < 30 => water,
                _ => 0,
            }),
            _ => hills(i as i32),
        };
        for cell in [1usize, 2, 4, 8] {
            // (All of a cell as one of its columns, as the land has it.)
            let blocks: [Blocks; TILE_CHUNKS] = std::array::from_fn(|i| {
                let b = made(i);
                chunk(-1, 6, |x, y, z| b.get(x / cell * cell, y, z / cell * cell))
            });
            let n = LOD_TILE as usize * 16 / cell;
            let solid = |i: usize, y: i32| {
                let (x, z) = (i % n * cell, i / n * cell);
                y >= -16 && is_ground(blocks[z / 16 * LOD_TILE as usize + x / 16].get(x % 16, y, z % 16))
            };
            let far = lod_mesh((0, 0), cell, &blocks.each_ref().map(|b| Some(Arc::new(Land::new(b)))), 0, &mut Known::default());
            // The faces of each cell: its tops, and those of its sides (towards -x, +x, -z and +z).
            let (mut tops, mut sides) = (vec![Vec::new(); n * n], vec![[const { Vec::new() }; 4]; n * n]);
            for f in far.solid.chunks(4) {
                let edge = |k: usize| [0, 1, 2].map(|a| f64::from(f[k].pos[a] - f[0].pos[a]));
                let (a, b) = (edge(2), edge(1));
                let out = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]].map(|v| if v == 0.0 { 0.0 } else { v.signum() });
                let [x, z] = [0, 2].map(|k| ((f64::from(middle(f)[k]) - out[k] * 0.5) / cell as f64) as usize);
                let ys = f.iter().map(|v| f64::from(v.pos[1]));
                let (lo, hi) = (ys.clone().fold(f64::MAX, f64::min), ys.fold(f64::MIN, f64::max));
                match out {
                    [0.0, up, 0.0] => if up > 0.0 { tops[z * n + x].push(hi) },
                    [a, _, b] => sides[z * n + x][if a != 0.0 { (a > 0.0) as usize } else { 2 + (b > 0.0) as usize }].push((lo, hi)),
                }
            }
            // How many end at the blocks, before them, behind them, and nowhere.
            let mut ends = [0; 4];
            for k in 0..40_000 {
                let part = |m: f64| (f64::from(k) * m).fract();
                let from = [part(0.754_877_666), part(0.569_840_291)].map(|p| p * n as f64);
                let (sin, cos) = (part(0.618_033_989) * std::f64::consts::TAU).sin_cos();
                let way = [cos, sin];
                // (So many blocks down for each cell's width gone. From above all there is.)
                let (down, high) = ((0.1 + 2.9 * part(0.381_966_011).powi(2)) * cell as f64, 81.5);
                let mut at = from.map(|p| p as i32);
                let (mut y, mut real, mut drawn) = (high, None, None);
                while y > -16.0 && (real.is_none() || drawn.is_none()) {
                    // To where it leaves this cell, and into the next.
                    let i = at[1] as usize * n + at[0] as usize;
                    let gone = [0, 1].map(|k| (f64::from(at[k]) + if way[k] > 0.0 { 1.0 } else { 0.0 } - from[k]) / way[k]);
                    let k = usize::from(gone[1] < gone[0]);
                    let to = high - gone[k] * down;
                    real = real.or_else(|| (to.floor() as i32..=y.floor() as i32).rev().find(|&y| solid(i, y)).map(|b| (f64::from(b) + 1.0).min(y)));
                    drawn = drawn.or_else(|| tops[i].iter().copied().filter(|h| (to..=y).contains(h)).reduce(f64::max));
                    (at[k], y) = (at[k] + way[k].signum() as i32, to);
                    if !(0..n as i32).contains(&at[k]) {
                        break;
                    }
                    let i = at[1] as usize * n + at[0] as usize;
                    real = real.or_else(|| solid(i, y.floor() as i32).then_some(y));
                    drawn = drawn.or_else(|| sides[i][k * 2 + usize::from(way[k] < 0.0)].iter().any(|&(lo, hi)| (lo..=hi).contains(&y)).then_some(y));
                }
                match (real, drawn) {
                    (None, None) => {}
                    (Some(a), Some(b)) if f64::abs(a - b) < 1e-6 => ends[0] += 1,
                    (a, Some(b)) => ends[if a.is_none_or(|a| b > a) { 1 } else { 2 }] += 1,
                    _ => ends[3] += 1,
                }
            }
            println!("cells of {cell} blocks: {} at the blocks, {} before them, {} behind them, {} nowhere", ends[0], ends[1], ends[2], ends[3]);
            assert!(ends[0] > 5000 && ends[1] == 0 && (ends[2] + ends[3]) * 20 < ends[0], "cells of {cell} blocks: {ends:?}");
        }
    }

    /// The sea further out has the floor the near one has, as dark as deep as it lies, and what grows in it is water there.
    #[test]
    fn the_sea_further_out_is_as_the_near_one() {
        let [stone, water, kelp] = ["stone", "water", "kelp_plant"].map(|name| id_of_state(&format!("minecraft:{name}"), ""));
        // A floor with a step, kelp on it, and a shore.
        let sea = |x: usize, y: i32| match y {
            _ if y < [22, 28, 36][x / 5 - x / 15] => stone,
            _ if y < 32 => water,
            _ => 0,
        };
        let b = chunk(0, 3, |x, y, z| if (x, z) == (2, 2) && sea(x, y) == water { kelp } else { sea(x, y) });
        let land = Land::new(&b);
        let cells = land.cells(1);
        // (The ground it grows on has its color.)
        let [grown, bare] = [2, 3].map(|i| cells.at(i * 16 + i));
        let [under, top, over] = grown else { panic!("{} runs", grown.len()) };
        assert!((under.lo, under.hi, under.rgb) == (bare[0].lo, 21, bare[0].rgb) && *over == bare[1] && bare.len() == 2);
        assert!((top.lo, top.hi, top.rgb, top.water) == (21, 22, world::surface_color("kelp_plant"), false));
        let mut parts: [Option<Arc<Land>>; TILE_CHUNKS] = Default::default();
        parts[0] = Some(Arc::new(land));
        let far = lod_mesh((0, 0), 1, &parts, 0, &mut Known::default());
        // How high each face that lies flat is, and the sky's light on it.
        let flat = |faces: &[Vert]| -> std::collections::BTreeSet<(i32, u8)> {
            let flat = faces.chunks(4).filter(|f| f.iter().all(|v| v.pos[1] == f[0].pos[1]) && f[0].pos[1] > 0.0);
            flat.map(|f| (f[0].pos[1] as i32, f[0].light[0])).collect()
        };
        assert_eq!(Vec::from_iter(flat(&far.solid)), [(22, 85), (28, 187), (36, 255)]);
        // (With more of it around: light comes in where nothing is.)
        let more = [Some(0), Some(15), None, None].map(|at| Some(Arc::new(chunk(0, 3, |x, y, _| sea(at.unwrap_or(x), y)))));
        assert_eq!(flat(&far.solid), flat(&mesh(0, 0, &b, &more, &Mutex::new(Atlas::new()), &mut Known::default()).solid));
        // The step's side gets darker downward; the shore's is cut where the water ends. (At the chunk's border they go further down.)
        let side = |x: f32| -> std::collections::BTreeSet<(i32, u8)> {
            let there = far.solid.chunks(4).filter(|f| f.iter().all(|v| v.pos[0] == x && (2.0..14.0).contains(&v.pos[2]))).flatten();
            there.map(|v| (v.pos[1] as i32, v.light[0])).collect()
        };
        assert_eq!(Vec::from_iter(side(5.0)), [(22, 60), (28, 162)]);
        // At the edge of the tile it is as dark as it is on this side. Where nothing is saved light comes in, as at the real blocks.
        let edge = |z: f32, around: bool| -> std::collections::BTreeSet<u8> {
            let far = lod_mesh((0, 0), 1, &parts, if around { 0 } else { u16::MAX }, &mut Known::default());
            far.solid.chunks(4).filter(|f| f.iter().all(|v| v.pos[2] == z && v.pos[0] <= 5.0)).flatten().map(|v| v.light[0]).collect()
        };
        assert!(edge(0.0, true).first() == Some(&0) && edge(0.0, true).last() == Some(&60));
        assert_eq!([edge(0.0, false), edge(16.0, true)].map(Vec::from_iter), [[230]; 2]);
        assert_eq!(Vec::from_iter(side(10.0)), [(28, 162), (32, 230), (36, 230)]);
        // Its surface lies over all of it.
        assert_eq!(far.water.len(), 10 * 16 * 4);
        assert!(far.water.iter().all(|v| v.pos[1] == 31.875 && v.light[0] == 255));
        // What water falls down along is as light as the rest (the highest block of a fall is no falling water).
        let fall = world::intern("water#8");
        let b = chunk(0, 4, |x, y, z| match (x, z) {
            _ if y < 20 || y < 60 && x < 8 => stone,
            (8, 4) if y < 57 => fall,
            (8, 4) if y == 57 => water,
            _ => 0,
        });
        let far = lod_mesh((0, 0), 1, &std::array::from_fn(|i| (i == 0).then(|| Arc::new(Land::new(&b)))), 0, &mut Known::default());
        let behind: Vec<_> = far.solid.chunks(4).filter(|f| f.iter().all(|v| v.pos[0] == 8.0)).flatten().collect();
        assert!(behind.len() >= 16 * 4 && behind.iter().all(|v| v.light[0] == 230));
        assert_eq!(lod_kind(world::intern("water#3")), Some((WATER.0, true)));
        // Under a bridge along a chunk's edge, whose column is not looked at down to there, the sea's floor is as dark as beside it.
        let b = chunk(0, 5, |x, y, _| match y {
            _ if y < 40 || y == 69 && x > 12 => stone,
            _ if y < 63 => water,
            _ => 0,
        });
        let far = lod_mesh((0, 0), 1, &std::array::from_fn(|i| (i == 0).then(|| Arc::new(Land::new(&b)))), 0, &mut Known::default());
        assert_eq!(Vec::from_iter(flat(&far.solid)), [(40, 0), (69, 150), (70, 255)]);
        assert!(far.solid.chunks(4).any(|f| f.iter().all(|v| v.pos[1] == 40.0 && v.pos[0] >= 15.0)));
        // Deep under ice there is its floor too, also with snow on that. A coral on it is water over ground of its color, dry it
        // is left out; a block of dried kelp is a block.
        let [ice, snow, coral, dead, dry, dried] = [("ice", ""), ("snow_block", ""), ("tube_coral", ""), ("dead_fire_coral_fan", "waterlogged=true"), ("tube_coral", "waterlogged=false"), ("dried_kelp_block", "")].map(|(name, props)| id_of_state(name, props));
        let b = chunk(0, 5, |x, y, _| match y {
            _ if y < 30 => stone,
            30 if x == 2 => coral,
            62 if x < 8 => ice,
            63 if x > 2 && x < 7 => snow,
            _ if y < 63 => water,
            _ => 0,
        });
        let cells = Land::new(&b).cells(1);
        let tops = |x: usize| Vec::from_iter(cells.at(5 * 16 + x).iter().map(|r| (r.hi, r.water)));
        assert_eq!([tops(5), tops(1), tops(10)], [vec![(30, false), (62, true), (63, false), (64, false)], vec![(30, false), (62, true), (63, false)], vec![(30, false), (63, true)]]);
        assert!(cells.at(5 * 16 + 2).iter().any(|r| (r.lo, r.hi, r.rgb) == (29, 30, world::surface_color("tube_coral"))));
        assert_eq!([coral, dead, dry].map(lod_kind), [Some((WATER.0, true)), Some((WATER.0, true)), None]);
        assert!(is_bed(dried) && !is_bed(ice) && is_ground(ice) && grown_color(dead).is_some());
    }

    /// The land further out is drawn just where no chunk is here as real blocks, one with nothing in it too, whatever comes and
    /// goes.
    #[test]
    fn land_further_out_is_drawn_where_no_chunk_is() {
        let (grass, water) = (world::intern("grass_block"), world::intern("water"));
        // (One chunk of the tile was never saved.)
        let high = |(x, z): Key| 4 + x + z;
        let parts = std::array::from_fn(|i| (i != 5).then(|| Arc::new(Land::new(&chunk(0, 1, |_, y, _| if y < high(chunk_in((0, 0), i)) { grass } else if y < 6 { water } else { 0 })))));
        let tile = lod_mesh((0, 0), 4, &parts, 0, &mut Known::default());
        assert_eq!(tile.ends.len(), TILE_CHUNKS);
        assert_eq!(tile.ends[TILE_CHUNKS - 1], [tile.solid.len() as u32, tile.water.len() as u32]);
        let uploads = Arc::new(Mutex::new(Uploads::default()));
        let mut paper = Paper::default();
        let up = || uploads.lock().unwrap();
        // How many tops are drawn of each chunk's ground, and of its water.
        let tops = |paper: &mut Paper, paint: &Paint| {
            let draws = paint.take_on(paper);
            let mut tops: std::collections::BTreeMap<Key, [usize; 2]> = Default::default();
            for list in [1, 2] {
                for &(page, first, count) in &draws.runs[list] {
                    for &[n, _, _, base, _] in &draws.args[first as usize..(first + count) as usize] {
                        for f in paper.pages[page][base as usize..][..n as usize / 6 * 4].chunks(4).filter(|f| f.iter().all(|v| v.pos[1] == f[0].pos[1])) {
                            let [x, _, z] = middle(f);
                            tops.entry(chunk_at((x, z))).or_default()[list - 1] += 1;
                        }
                    }
                }
            }
            tops
        };
        let but_for = |real: &[Key]| -> std::collections::BTreeMap<Key, [usize; 2]> {
            let there = (0..TILE_CHUNKS).filter(|&i| i != 5).map(|i| chunk_in((0, 0), i));
            there.filter(|k| !real.contains(k)).map(|k| (k, [16, if high(k) < 6 { 16 } else { 0 }])).collect()
        };
        let paint = Paint { owner: 1, ..frame(&uploads, [30.0, 60.0, 30.0], None) };
        up().put_tile((0, 0), tile, true);
        assert_eq!(tops(&mut paper, &paint), but_for(&[]));
        let some = || alone(&chunk(0, 1, |_, _, _| grass));
        // (Those of the tiles beside do not matter.)
        for (key, mesh) in [((1, 2), some()), ((3, 0), MeshData::new()), ((0, 0), some()), ((4, 1), some()), ((-1, 0), some())] {
            up().put(key, mesh, false);
        }
        assert_eq!(tops(&mut paper, &paint), but_for(&[(1, 2), (3, 0), (0, 0)]));
        up().drop_chunk((1, 2));
        up().drop_chunk((3, 0));
        up().put((3, 3), some(), false);
        assert_eq!(tops(&mut paper, &paint), but_for(&[(0, 0), (3, 3)]));
        // All of it: nothing is left to draw.
        (0..TILE_CHUNKS).for_each(|i| up().put(chunk_in((0, 0), i), MeshData::new(), false));
        assert_eq!(tops(&mut paper, &paint), but_for(&(0..TILE_CHUNKS).map(|i| chunk_in((0, 0), i)).collect::<Vec<_>>()));
        up().drop_chunk((2, 2));
        assert_eq!(tops(&mut paper, &paint).into_keys().collect::<Vec<_>>(), [(2, 2)]);
        // Where only some chunks are to be drawn there is none, and another world has none of these chunks.
        assert!(tops(&mut paper, &Paint { owner: 1, only: Some(Default::default()), ..frame(&uploads, [30.0, 60.0, 30.0], None) }).is_empty());
        frame(&Default::default(), [0.0; 3], None).take_on(&mut paper);
        assert!(paper.held.real.is_empty() && paper.held.lods.is_empty());
    }

    /// Writes a region of a Java world with so many sections of stone in each chunk.
    fn stone_region(dir: &std::path::Path, (x, z): Key, high: impl Fn(Key) -> i8) {
        use mctk_anvil::{ChunkCompression, RawChunk, RegionBuilder, RegionPos};
        use mctk_java::{BlockState, BlockStorage, Chunk, PaletteStyle, PalettedContainer};
        let pos = RegionPos { x, z };
        let mut b = RegionBuilder::new();
        for i in 0..1024 {
            let at = pos.chunk(i % 32, i / 32);
            let section = |y: i8| {
                let blocks = PalettedContainer::filled(BlockState::new("minecraft:stone".to_string()), 4096);
                mctk_java::Section::new(y, Some(BlockStorage::Palette(blocks)), Some(PalettedContainer::filled("minecraft:plains".to_string(), 64)))
            };
            let chunk = Chunk::new_modern(at.x, at.z, 5023, PaletteStyle::IdString, mctk_nbt::Compound::new(), (0..high((at.x, at.z))).map(section).collect());
            b.set(i % 32, i / 32, Some(RawChunk::encode(&chunk.to_nbt(), ChunkCompression::Zlib, 0).unwrap()));
        }
        std::fs::write(dir.join("region").join(pos.file_name()), b.build(pos, None).unwrap()).unwrap();
    }

    /// A frame of a world seen from a chunk, drawn on paper. Whether there is more to come.
    fn frame_at(w: &mut World, ctx: &egui::Context, paper: &mut Paper, at: Key, radius: i32) -> bool {
        let at = ((at.0 * 16 + 8) as f32, (at.1 * 16 + 8) as f32);
        w.update(ctx, at, radius);
        w.update_lod(at, radius);
        Paint { owner: 1, ..frame(&w.uploads, [at.0, 80.0, at.1], None) }.take_on(paper);
        w.todo() > 0 || w.far_left() > 0 || w.jobs.busy() || w.uploads.lock().is_ok_and(|up| !up.add.is_empty() || !up.lod_add.is_empty()) || !w.left.is_empty() || !w.inside.is_empty()
    }

    /// What a flight leaves behind is drawn till the land further out is there, on a graphics card that takes little with each
    /// frame too, while more blocks come than it takes. (That land waited till all the blocks nearer to the view were sent:
    /// what was left behind was gone by then, and there was sky.)
    #[test]
    fn a_flight_leaves_no_gap_behind_on_a_slow_card() {
        let dir = std::env::temp_dir().join(format!("mctk-slow-flight-{}", std::process::id()));
        crate::tile_cache::tests::java_world(&dir, &[]);
        [(-1, -1), (0, -1), (-1, 0), (0, 0)].iter().for_each(|&r| stone_region(&dir, r, |(x, z)| 1 + (x + z).rem_euclid(3) as i8));
        let mut w = World::new(dir.clone(), Edition::Java, "minecraft:overworld", None, Default::default());
        let (ctx, mut paper, radius) = (egui::Context::default(), Paper::default(), 8);
        for frames in 0.. {
            assert!(frames < 20_000, "it never all comes");
            if !frame_at(&mut w, &ctx, &mut paper, (-23, 0), radius) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        paper.takes = std::time::Duration::from_millis(5);
        let (mut before, mut waited) = (HashSet::new(), 0);
        for x in (-23..23).step_by(2) {
            // (All that was asked for is made: only the sending is slow.)
            while w.jobs.busy() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            frame_at(&mut w, &ctx, &mut paper, (x, 0), radius);
            waited = waited.max(w.uploads.lock().unwrap().add.len());
            let now: HashSet<Key> = paper.drawn().into_iter().flatten().collect();
            let gone = before.difference(&now).filter(|k| within(**k, (x, 0), lod_reach(radius) - 4)).count();
            assert_eq!(gone, 0, "chunks gone with nothing in their place, the view at {x}");
            before = now;
        }
        assert!(waited > 50, "the card took all there was: at most {waited} chunks waited");
        drop(w);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With a smaller Distance set, the real blocks that are out of it now are drawn till the land further out is there, however
    /// far out they are. (There was a ring of sky.) That is made of what is known, with no file read again.
    #[test]
    fn a_smaller_distance_leaves_no_gap() {
        let dir = std::env::temp_dir().join(format!("mctk-distance-{}", std::process::id()));
        crate::tile_cache::tests::java_world(&dir, &[]);
        [(-1, -1), (0, -1), (-1, 0), (0, 0)].iter().for_each(|&r| stone_region(&dir, r, |_| 1));
        let mut w = World::new(dir.clone(), Edition::Java, "minecraft:overworld", None, Default::default());
        let (ctx, mut paper) = (egui::Context::default(), Paper::default());
        let source = w.shared.source();
        let Ok(Source::Java { regions, .. }) = source.as_ref() else { panic!("no world") };
        let mut before = HashSet::new();
        for radius in [26, 2] {
            (0..100).for_each(|_| regions.let_go_unused(std::time::Duration::ZERO));
            for frames in 0.. {
                assert!(frames < 20_000, "it never all comes");
                let more = frame_at(&mut w, &ctx, &mut paper, (0, 0), radius);
                let now: HashSet<Key> = paper.drawn().into_iter().flatten().collect();
                assert_eq!(before.difference(&now).count(), 0, "chunks gone with nothing in their place");
                before = now;
                if !more {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_eq!(before.len(), 64 * 64);
            assert!(paper.drawn()[0].iter().all(|k| within(*k, (0, 0), radius + MARGIN)));
            assert_eq!(regions.0.lock().unwrap().is_empty(), radius == 2, "files held at a Distance of {radius}");
            // (Where the world ends is known by now, and nothing is left to be made anew.)
            assert_eq!([(7, 0), (-8, 7), (0, 0)].map(|tile| w.edge_of(tile)), [0x00f0, 0xf00f, 0]);
            assert!(w.lods.values().all(|t| !t.old && t.asked.is_none()));
        }
        drop(w);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The chunks beside a tile are those a step out of it, each once.
    #[test]
    fn the_chunks_beside_a_tile_lie_around_it() {
        for tile in [(0, 0), (-3, 5)] {
            let inside: HashSet<Key> = (0..TILE_CHUNKS).map(|i| chunk_in(tile, i)).collect();
            let around: HashSet<Key> = inside.iter().flat_map(|k| BESIDE.map(|(dx, dz)| (k.0 + dx, k.1 + dz))).filter(|k| !inside.contains(k)).collect();
            assert_eq!((0..TILE_BESIDE).map(|i| beside_tile(tile, i)).collect::<HashSet<_>>(), around);
            // (And the mesh asks for them in the same order: with nothing in one of them, the wall beside it goes to the bottom.)
            for i in 0..TILE_BESIDE {
                let parts = std::array::from_fn(|_| Some(Arc::new(Land::new(&chunk(0, 6, |_, y, _| u16::from(y < 90) * world::intern("stone"))))));
                let far = lod_mesh(tile, 8, &parts, 1 << i, &mut Known::default());
                let deep: HashSet<Key> = far.solid.chunks(4).filter(|f| f.iter().any(|v| v.pos[1] == 0.0)).map(|f| {
                    let ([x, _, z], out) = (middle(f), [0, 2].map(|k| if f.iter().all(|v| v.pos[k] == f[0].pos[k]) { 1.0 } else { 0.0 }));
                    let beside = [-1.0, 1.0].map(|step| chunk_at((x + out[0] * step, z + out[1] * step)));
                    *beside.iter().find(|k| !inside.contains(k)).unwrap()
                }).collect();
                assert_eq!(deep, HashSet::from([beside_tile(tile, i)]));
            }
        }
    }

    /// A tile is made anew once it is known that the land ends beside it, whichever of the two comes first, and only then.
    #[test]
    fn a_tile_learns_that_the_land_ends_beside_it() {
        let land = |id: u16| Some(Arc::new(Land::new(&chunk(0, 1, |_, _, _| id))));
        let (key, view, radius, all) = ((3, 0), (0, 2), 8, std::array::from_fn(|_| land(world::intern("stone"))));
        for (beside, ends) in [(None, true), (land(0), true), (land(world::intern("stone")), false)] {
            let mut w = World::new(PathBuf::from("no such world"), Edition::Java, "minecraft:overworld", None, Default::default());
            w.lods.insert(key, Tile { drawn: 2, parts: all.clone().map(Some), ..Default::default() });
            // (Another tile lies between them, and one with nothing in it does not end.)
            w.lods.insert((5, 0), Tile { drawn: 2, parts: std::array::from_fn(|_| Some(None)), ..Default::default() });
            w.keep_land((16, 1), beside);
            w.keep_land((19, 1), None);
            assert_eq!([key, (5, 0)].map(|k| w.lods[&k].old), [ends, false]);
            // It is asked for again with that known. (The workers take nothing, as nobody looks at it.)
            w.look_far(view, radius);
            let asked = match w.jobs.waiting().jobs.get(&(Kind::Far, key)) {
                Some(Job::Far(tile)) => Some(tile.edge),
                _ => None,
            };
            assert_eq!(asked, ends.then_some(1 << 5));
            for (edge, again) in [(0, ends), (1 << 5, false)] {
                w.lods.get_mut(&key).unwrap().asked = Some((1, 2));
                let mesh = lod_mesh(key, 2, &all, edge, &mut Known::default());
                w.take_tile(FarTile { key, number: 1, cell: 2, parts: Default::default(), edge, bare: false }, mesh, view, radius);
                assert_eq!(w.lods[&key].old, again, "made knowing {edge}, and it ends there: {ends}");
            }
            // Put back, the chunk has it made anew as well: it ends there no longer. (Not if it had been there all along.)
            w.far_changed((16, 1));
            assert_eq!((w.lods[&key].old, w.lods[&(4, 0)].old, w.edge_of(key)), (ends, true, 0));
            // (Where its own chunk there has nothing in it, that changes nothing.)
            w.know_land((16, 1), None);
            assert_eq!(w.edge_of(key), 1 << 5);
            w.lods.get_mut(&key).unwrap().parts[7] = Some(None);
            assert_eq!(w.edge_of(key), 0);
        }
    }

    /// A tile that lies beside the real blocks has single blocks for cells. (Larger ones left holes a block high there.)
    #[test]
    fn beside_the_real_blocks_the_land_is_as_exact() {
        let (key, radius) = ((3, 0), 8);
        // What cells it is asked for in when it is drawn with others.
        let asked_beside = |view: Key, drawn: usize, old: bool, blocks: Option<Key>| {
            let mut w = World::new(PathBuf::from("no such world"), Edition::Java, "minecraft:overworld", None, Default::default());
            w.lods.insert(key, Tile { drawn, old, parts: std::array::from_fn(|_| Some(None)), ..Default::default() });
            w.shown.extend(blocks.map(|k| (k, 1)));
            w.look_far(view, radius);
            w.lods[&key].asked.map(|a| a.1)
        };
        let asked = |view: Key, drawn: usize| asked_beside(view, drawn, false, None);
        // (Its middle is at (14, 2).)
        assert_eq!([(2, 2), (3, 2), (6, 2)].map(|view| asked(view, 2)), [None, Some(1), Some(1)]);
        assert_eq!([(6, 2), (0, 2), (-1, 2)].map(|view| asked(view, 1)), [None, None, Some(2)]);
        // Asked for anew it has them as long as real blocks left behind are in it or right beside it.
        for (drawn, old) in [(0, false), (1, true), (2, true)] {
            let anew = [Some((12, 2)), Some((11, 1)), Some((10, 1)), None].map(|blocks| asked_beside((1, 2), drawn, old, blocks));
            assert_eq!(anew, [Some(1), Some(1), Some(2), Some(2)]);
        }
        // From where it may have larger ones, the real blocks are not beside it, nor those left behind.
        let beside = |view: Key, reach: i32| (0..TILE_BESIDE).map(|i| beside_tile(key, i)).chain((0..TILE_CHUNKS).map(|i| chunk_in(key, i))).any(|k| within(k, view, reach));
        for view in (-20..40).flat_map(|x| (-20..30).map(move |z| (x, z))) {
            let past = tile_off(key, view) - radius as f32;
            assert!(!(past >= 4.0 && beside(view, radius) || past >= 7.0 && beside(view, radius + MARGIN)), "seen from {view:?}");
        }
    }

    /// A tile that comes late, as another size of it was asked for since or it is wholly in range by now, is drawn all the same
    /// where nothing of it is yet. (There was sky ahead of a flight.)
    #[test]
    fn a_tile_that_comes_late_is_drawn_where_there_is_none() {
        let (key, radius) = ((3, 0), 8);
        // (Its middle is at (14, 2): out of range, wholly in range, and out of reach.)
        let [ahead, inside, far_off] = [(0, 2), (12, 2), (90, 2)];
        let land = Arc::new(Land::new(&chunk(0, 1, |_, _, _| world::intern("stone"))));
        let late = |asked: Option<(u64, usize)>, drawn: usize, changed: u64, number: u64, view: Key| {
            let mut w = World::new(PathBuf::from("no such world"), Edition::Java, "minecraft:overworld", None, Default::default());
            w.lods.insert(key, Tile { drawn, asked, changed, ..Default::default() });
            let parts: LodParts = std::array::from_fn(|_| Some(Some(land.clone())));
            let mesh = lod_mesh(key, 2, &std::array::from_fn(|_| Some(land.clone())), 0, &mut Known::default());
            w.take_tile(FarTile { key, number, cell: 2, parts, edge: 0, bare: true }, mesh, view, radius);
            let (t, sent) = (&w.lods[&key], w.uploads.lock().unwrap().lod_add.get(&key).map(|(bare, _)| *bare));
            (t.drawn, t.asked, sent, w.inside.contains(&key))
        };
        assert_eq!(late(Some((1, 2)), 0, 0, 1, ahead), (2, None, Some(true), false), "in time");
        assert_eq!(late(Some((2, 4)), 0, 0, 1, ahead), (2, Some((2, 4)), Some(true), false), "asked for in another size");
        assert_eq!(late(Some((1, 2)), 0, 0, 1, inside), (2, None, Some(true), true), "wholly in range");
        assert_eq!(late(Some((1, 2)), 0, 0, 1, far_off), (0, None, None, false), "out of reach");
        assert_eq!(late(Some((2, 4)), 0, 1, 1, ahead), (0, Some((2, 4)), None, false), "changed since");
        assert_eq!(late(Some((2, 4)), 8, 0, 1, ahead), (8, Some((2, 4)), None, false), "something is drawn already");
        assert_eq!(late(Some((1, 2)), 8, 0, 1, inside), (8, None, None, false), "wholly in range, and drawn");
    }

    /// Land once drawn stays drawn as long as it is in reach, as real blocks or as the land further out, wherever the view
    /// goes: what comes in the place of the other is there before that goes. And each chunk is meshed once. (Flying there was a
    /// ring of sky between the two, and each chunk was meshed twice.)
    #[test]
    fn land_once_drawn_stays_drawn_however_the_view_flies() {
        let dir = std::env::temp_dir().join(format!("mctk-flight-{}", std::process::id()));
        crate::tile_cache::tests::java_world(&dir, &[]);
        let high = |(x, z): Key| 1 + (x + z).rem_euclid(3) as i8;
        let regions = [(-1, -1), (0, -1), (-1, 0), (0, 0)];
        regions.iter().for_each(|&r| stone_region(&dir, r, high));
        let saved = |k: Key| (-32..32).contains(&k.0) && (-32..32).contains(&k.1);
        let mut w = World::new(dir.clone(), Edition::Java, "minecraft:overworld", None, Default::default());
        let (ctx, mut paper, radius) = (egui::Context::default(), Paper::default(), 6);
        let frame_at = |w: &mut World, paper: &mut Paper, at: Key| frame_at(w, &ctx, paper, at, radius);
        let mut flown = HashSet::new();
        let mut before: Option<HashSet<Key>> = None;
        // (No step is longer than what is left behind stays for.)
        for view in [(-22, 4), (-22, -10), (-22, -20), (-18, -20), (-11, -19), (-10, -19), (-6, -13), (1, -10), (2, -9), (3, -8), (3, 0), (6, 6), (6, 14), (-2, 14)] {
            for frames in 0.. {
                assert!(frames < 20_000, "it never all comes");
                let more = frame_at(&mut w, &mut paper, view);
                let [near, far] = paper.drawn();
                assert!(near.is_disjoint(&far));
                let now: HashSet<Key> = near.union(&far).copied().collect();
                for k in before.iter().flatten().filter(|k| within(**k, view, lod_reach(radius) - 4)) {
                    assert!(now.contains(k), "{k:?} is gone, {} chunks from the view at {view:?}", (apart(*k, view) as f32).sqrt());
                }
                before = Some(now);
                if !more {
                    let round = |r: i32| (-r..=r).flat_map(move |dx| (-r..=r).map(move |dz| (view.0 + dx, view.1 + dz))).filter(move |k| within(*k, view, r) && saved(*k));
                    assert!(round(radius).all(|k| near.contains(&k)), "not all is there as blocks at {view:?}");
                    assert!(round(lod_reach(radius) - 4).all(|k| near.contains(&k) || far.contains(&k)), "not all is there at {view:?}");
                    assert!(near.iter().all(|k| within(*k, view, radius + MARGIN)), "chunks far out of range are drawn at {view:?}");
                    flown.extend(round(radius));
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        assert_eq!(w.versions as usize, flown.len(), "meshes made of the chunks flown over");
        // One saved again somewhere further out: the land there is as it is now.
        let (key, view) = ((-20, -20), (-2, 14));
        let height = |paper: &Paper| {
            let (tile, place) = tile_of(key);
            let g = &paper.held.lods[&tile];
            let of = |i: Option<usize>| i.map_or(0, |i| g.ends[i][0]) as usize;
            paper.pages[g.page][g.vbase as usize..][of(place.checked_sub(1))..of(Some(place))].iter().fold(0.0f32, |h, v| h.max(v.pos[1]))
        };
        assert_eq!(height(&paper), f32::from(high(key)) * 16.0);
        stone_region(&dir, (-1, -1), |k| if k == key { 5 } else { high(k) });
        w.reload_chunks(&[key]);
        for _ in 0..20_000 {
            if !frame_at(&mut w, &mut paper, view) && height(&paper) == 80.0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(height(&paper), 80.0);
        drop(w);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A chunk read again draws those beside it again only where it can look different to them: not for a mob in it, and only
    /// on the side a block was changed near. (Every turn of a mob made five meshes.)
    #[test]
    fn only_a_changed_side_has_the_chunk_beside_it_drawn_again() {
        let mut w = World::new(PathBuf::from("no such world"), Edition::Java, "minecraft:overworld", None, Default::default());
        let stone = world::intern("stone");
        let plain = || chunk(0, 1, |_, _, _| stone);
        w.take_in((0, 0), Arc::new(plain()));
        assert!(w.pending.is_empty());
        for key in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            w.take_in(key, Arc::new(plain()));
            assert!(w.pending.remove(&(0, 0)), "not drawn again when {key:?} came in");
        }
        assert!(w.pending.is_empty());
        let mut mob = plain();
        mob.entities.push(Arc::new(mctk_nbt::Tag::Compound(Default::default())));
        w.take_in((0, 0), Arc::new(mob));
        assert!(w.pending.is_empty(), "{:?} drawn again for a mob", w.pending);
        w.take_in((0, 0), Arc::new(chunk(0, 1, |x, y, z| if (x, y, z) == (15, 3, 15) { 0 } else { stone })));
        assert_eq!(w.pending, Places::from_iter([(1, 0), (0, 1)]));
    }

    /// A chunk deleted and put back while it is still being read is read once more, and one that went out of range and came
    /// back goes on counting its meshes, so a new one is never taken for an old one.
    #[test]
    fn a_chunk_put_back_or_come_back_is_read_and_drawn_again() {
        let mut w = World::new(PathBuf::from("no such world"), Edition::Java, "minecraft:overworld", None, Default::default());
        let (ctx, key) = (egui::Context::default(), (0, 0));
        w.take_in(key, Arc::new(chunk(0, 1, |_, _, _| 0)));
        let first = w.next_version(key);
        // (There is no such world: what is read again is found gone, as a deleted chunk is.)
        w.refresh_chunks(&[key]);
        w.refresh_chunks(&[key]);
        for _ in 0..6000 {
            w.update(&ctx, (8.0, 8.0), 1);
            if !w.loaded.contains_key(&key) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!w.loaded.contains_key(&key), "never read again");
        assert!(w.loading.contains(&key), "put back, and not looked for");
        w.take_in(key, Arc::new(chunk(0, 1, |_, _, _| 0)));
        w.update(&ctx, (4000.0, 4000.0), 1);
        assert!(!w.loaded.contains_key(&key) && !w.gens.contains_key(&key), "kept though far out of range");
        assert!(w.next_version(key) > first + 1);
    }

    /// A chunk still drawn a little out of range follows an edit: it is made again when the one beside it changed, though
    /// nothing further out is read, and read again when it is put back after it was deleted.
    #[test]
    fn a_chunk_drawn_out_of_range_follows_an_edit() {
        let mut w = World::new(PathBuf::from("no such world"), Edition::Java, "minecraft:overworld", None, Default::default());
        let (view, radius, key) = ((0, 0), 4, (6, 0));
        let stone = || Arc::new(chunk(0, 1, |_, _, _| world::intern("stone")));
        w.take_in(key, stone());
        w.shown.insert(key, 0);
        w.take_in((5, 0), stone());
        assert!(w.pending.contains(&key));
        w.mesh_settled(view, radius);
        assert!(!w.pending.contains(&key) && w.gens.contains_key(&key), "not made again");
        w.take_result(Done::Loaded(key, None), view, radius);
        assert!(!w.loaded.contains_key(&key) && w.shown.contains_key(&key));
        w.refresh_chunks(&[key]);
        assert!(w.loading.contains(&key), "put back, and not read again");
        // One deleted when it was out of range already: the one beside it that was not gets its side there.
        w.take_in((7, 0), stone());
        w.shown.insert((7, 0), 0);
        w.pending.clear();
        w.take_result(Done::Loaded((8, 0), None), (2, 0), radius);
        assert!(w.pending.contains(&(7, 0)), "it has no side there");
    }

    /// A world another drew over sends all of it again, but for what is gone by then: a chunk deleted before its new mesh is
    /// there, and a preview put away while it was made.
    #[test]
    fn what_went_while_another_world_drew_is_not_sent_again() {
        let mut w = World::new(PathBuf::from("no such world"), Edition::Java, "minecraft:overworld", None, Default::default());
        let (ctx, mut paper, keys) = (egui::Context::default(), Paper::default(), [(0, 0), (1, 0)]);
        let stone = || chunk(0, 1, |_, _, _| world::intern("stone"));
        let draw = |w: &World, paper: &mut Paper| Paint { owner: 1, lost: w.lost.clone(), ..frame(&w.uploads, [8.0, 30.0, 8.0], None) }.take_on(paper);
        let meshed = |w: &mut World| for key in keys {
            let version = w.next_version(key);
            w.hand_on(key, version, alone(&stone()), Arc::new(stone()), false);
        };
        keys.into_iter().for_each(|key| w.take_in(key, Arc::new(stone())));
        meshed(&mut w);
        draw(&w, &mut paper);
        assert_eq!(paper.held.chunks.len(), 2);
        frame(&Default::default(), [0.0; 3], None).take_on(&mut paper);
        assert!(paper.held.chunks.is_empty());
        // Back again: some meshes were still waiting, a preview is asked for and put away again, and one chunk is deleted.
        meshed(&mut w);
        w.set_ghost(Some(3), vec![(keys[0], stone())]);
        draw(&w, &mut paper);
        assert!(w.lost.load(std::sync::atomic::Ordering::Relaxed) && paper.held.chunks.contains_key(&keys[0]));
        w.resend_if_lost();
        assert_eq!(w.ghost, None);
        w.take_result(Done::Loaded(keys[0], None), keys[0], 1);
        for frames in 0.. {
            assert!(frames < 6000, "it never all comes");
            w.update(&ctx, (8.0, 8.0), 1);
            draw(&w, &mut paper);
            if !w.jobs.busy() && w.shown.contains_key(&keys[1]) && w.uploads.lock().unwrap().add.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        w.update(&ctx, (8.0, 8.0), 1);
        draw(&w, &mut paper);
        assert_eq!((paper.held.chunks.keys().copied().collect::<Vec<_>>(), paper.ghost), (vec![keys[1]], 0));
    }

    /// The wall where the land ends is lit all the way down, whether the chunk beside it is saved with nothing in it or not at
    /// all. (It was black beside one not saved.) Beside one that is just not here, the floor of a sea is as dark as further in.
    /// (An edit of the last chunk still drawn behind the view had it lit from there.)
    #[test]
    fn the_wall_where_the_land_ends_is_lit() {
        let stone = world::intern("stone");
        let me = chunk(-1, 4, |x, y, z| if y < 30 && (y < 10 || y > 14 || z > 9 || x < 12) { stone } else { 0 });
        let empty = Some(Arc::new(chunk(-1, 4, |_, _, _| 0)));
        let (atlas, mut known) = (Mutex::new(Atlas::new()), Known::default());
        // (Two were found not to be saved when they were read, the others by the land further out.)
        let mut w = World::new(PathBuf::from("no such world"), Edition::Java, "minecraft:overworld", None, Default::default());
        assert!(w.beside((0, 0)).iter().all(Option::is_none));
        w.absent.extend([(-1, 0), (0, -1)]);
        w.lods.insert((0, 0), Tile { parts: std::array::from_fn(|i| [1, 4].contains(&i).then_some(None)), ..Default::default() });
        let [none, nothing] = [w.beside((0, 0)), std::array::from_fn(|_| empty.clone())].map(|near| mesh(0, 0, &me, &near, &atlas, &mut known).solid);
        assert_eq!(bytes(&none), bytes(&nothing));
        let sea = chunk(-1, 4, |_, y, _| if y < 10 { stone } else if y < 50 { water_id() } else { 0 });
        let floor = |near: &[Option<Arc<Blocks>>; 4], known: &mut Known| {
            let faces = mesh(0, 0, &sea, near, &atlas, known).solid;
            faces.iter().filter(|v| v.pos[1] == 10.0 && v.pos[0] == 0.0).map(|v| v.light[0]).max().unwrap()
        };
        assert!(floor(&Default::default(), &mut known) < 20 && floor(&w.beside((0, 0)), &mut known) > 200);
        for (side, at) in [(0, 0.0), (0, 16.0), (2, 0.0), (2, 16.0)] {
            let wall: Vec<&Vert> = none.chunks(4).filter(|f| f.iter().all(|v| v.pos[side] == at)).flatten().collect();
            let ys = || wall.iter().map(|v| v.pos[1]);
            assert_eq!((ys().fold(f32::MAX, f32::min), ys().fold(f32::MIN, f32::max)), (-16.0, 30.0));
            assert!(wall.iter().all(|v| v.light[0] == 255), "the wall at {at}");
        }
    }

    #[test]
    fn light_comes_in_across_a_chunk_side() {
        let (stone, leaves) = (world::intern("stone"), world::intern("oak_leaves"));
        let me = chunk(4, 1, |x, y, _| if y <= 64 || (x == 15 && y <= 72) { stone } else { 0 });
        let east = chunk(4, 1, |x, y, _| if y <= 64 { stone } else if y == 70 && x < 3 { leaves } else { 0 });
        let near = [None, Some(Arc::new(east)), None, None];
        let mut grid = LightGrid::default();
        grid.fill(&me, &near, &mut Infos::default());
        let (sky, _) = grid.at(16, 66, 8);
        println!("light beside the cliff, under the canopy: {sky}");
        assert!(sky >= 10, "the air under a canopy over the border should be lit from the open sky beside it (got {sky})");
        // Inside the chunk, open sky is full and inside stone is dark.
        assert_eq!(grid.at(8, 70, 8).0, 15);
        assert_eq!(grid.at(8, 60, 8).0, 0);
    }
}
