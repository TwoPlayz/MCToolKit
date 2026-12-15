//! A 3D picture of a place in a world, so the AI can look at what is there and what it built.
//! Rays are cast through the blocks themselves (unsaved edits included) on the CPU, so it
//! works with no window. Blocks are drawn in their map colors with simple shapes (slabs,
//! stairs, posts...), and entities as colored boxes.

use std::collections::HashMap;

use mctk_java::BlockState;
use mctk_nbt::{Compound, Tag};
use serde_json::{Value, json};

use super::tools::{base64, dimension, position, read};
use crate::edit::blocks::ChunkEdit;
use crate::workspace::Workspace;

type V = [f32; 3];

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Empty,
    Solid,
    Water,
    Glass,
}

/// One kind of block: its color and the boxes it fills within its cell.
struct Kind {
    look: Look,
    color: [u8; 3],
    boxes: Vec<(V, V)>,
}

const FULL: (V, V) = ([0.0; 3], [1.0; 3]);

/// Half a block on the side named.
fn half_toward(side: &str, lo: f32, hi: f32) -> (V, V) {
    match side {
        "north" => ([0.0, lo, 0.0], [1.0, hi, 0.5]),
        "south" => ([0.0, lo, 0.5], [1.0, hi, 1.0]),
        "west" => ([0.0, lo, 0.0], [0.5, hi, 1.0]),
        _ => ([0.5, lo, 0.0], [1.0, hi, 1.0]),
    }
}

fn kind(state: &BlockState) -> Kind {
    let n = state.name.trim_start_matches("minecraft:");
    let prop = |k: &str| state.properties.get(k).map_or("", String::as_str);
    let color = crate::world::block_color(&state.name);
    let top = prop("half") == "top";
    let small = |r: f32, h: f32| vec![([0.5 - r, 0.0, 0.5 - r], [0.5 + r, h, 0.5 + r])];
    let (look, boxes) = if state.is_air() || matches!(n, "structure_void" | "barrier" | "light") {
        (Look::Empty, vec![])
    } else if matches!(n, "water" | "bubble_column") {
        (Look::Water, vec![([0.0; 3], [1.0, 0.89, 1.0])])
    } else if n.ends_with("glass") {
        (Look::Glass, vec![FULL])
    } else if n.ends_with("glass_pane") {
        (Look::Glass, small(0.1, 1.0))
    } else if n.ends_with("_slab") {
        let b = match prop("type") {
            "double" => FULL,
            "top" => ([0.0, 0.5, 0.0], [1.0; 3]),
            _ => ([0.0; 3], [1.0, 0.5, 1.0]),
        };
        (Look::Solid, vec![b])
    } else if n.ends_with("_stairs") {
        let slab = if top { ([0.0, 0.5, 0.0], [1.0; 3]) } else { ([0.0; 3], [1.0, 0.5, 1.0]) };
        let (lo, hi) = if top { (0.0, 0.5) } else { (0.5, 1.0) };
        (Look::Solid, vec![slab, half_toward(prop("facing"), lo, hi)])
    } else if n.ends_with("trapdoor") {
        let b = if prop("open") == "true" { half_toward(prop("facing"), 0.0, 1.0) } else if top { ([0.0, 0.81, 0.0], [1.0; 3]) } else { ([0.0; 3], [1.0, 0.19, 1.0]) };
        (Look::Solid, vec![b])
    } else if n.ends_with("_door") {
        // A shut door stands on the side behind the way it faces; an open one swings aside.
        let b = match (prop("facing"), prop("open") == "true") {
            ("north", false) | ("east", true) => ([0.0, 0.0, 0.81], [1.0; 3]),
            ("south", false) | ("west", true) => ([0.0; 3], [1.0, 1.0, 0.19]),
            ("west", false) | ("north", true) => ([0.81, 0.0, 0.0], [1.0; 3]),
            _ => ([0.0; 3], [0.19, 1.0, 1.0]),
        };
        (Look::Solid, vec![b])
    } else if n.ends_with("carpet") || n.ends_with("pressure_plate") || n.ends_with("rail") || matches!(n, "redstone_wire" | "lily_pad") {
        (Look::Solid, vec![([0.0; 3], [1.0, 0.07, 1.0])])
    } else if n == "snow" {
        let h = prop("layers").parse::<f32>().unwrap_or(1.0) / 8.0;
        (Look::Solid, vec![([0.0; 3], [1.0, h, 1.0])])
    } else if n.ends_with("_bed") {
        (Look::Solid, vec![([0.0; 3], [1.0, 0.56, 1.0])])
    } else if n.ends_with("chest") {
        (Look::Solid, small(0.44, 0.88))
    } else if n.ends_with("_fence") || n.ends_with("_wall") || n.ends_with("fence_gate") || matches!(n, "iron_bars" | "chain" | "end_rod" | "lightning_rod" | "bamboo") {
        (Look::Solid, small(0.19, 1.0))
    } else if n.ends_with("torch") || n.ends_with("lantern") && n != "sea_lantern" && n != "jack_o_lantern" || n.ends_with("candle") || n.ends_with("button") || n == "lever" {
        (Look::Solid, small(0.12, 0.6))
    } else if n.ends_with("sapling") || n.ends_with("tulip") || n.ends_with("_sign") || n.ends_with("mushroom") || n.ends_with("_banner")
        || matches!(n, "short_grass" | "grass" | "tall_grass" | "fern" | "large_fern" | "dandelion" | "poppy" | "blue_orchid" | "allium" | "azure_bluet" | "oxeye_daisy" | "cornflower" | "lily_of_the_valley" | "dead_bush" | "wheat" | "carrots" | "potatoes" | "beetroots" | "sugar_cane" | "seagrass" | "tall_seagrass" | "kelp" | "kelp_plant" | "vine" | "cobweb")
    {
        (Look::Solid, small(0.2, 0.75))
    } else {
        (Look::Solid, vec![FULL])
    };
    Kind { look, color, boxes }
}

/// The blocks of a box, as indexes into `kinds` (0 is nothing).
struct Grid {
    lo: [i32; 3],
    size: [usize; 3],
    cells: Vec<u16>,
    kinds: Vec<Kind>,
}

impl Grid {
    fn at(&self, p: [i32; 3]) -> Option<usize> {
        let [x, y, z] = [0, 1, 2].map(|i| (p[i] - self.lo[i]) as usize);
        (x < self.size[0] && y < self.size[1] && z < self.size[2]).then(|| (y * self.size[2] + z) * self.size[0] + x)
    }
}

/// An entity as a box in the picture.
struct Thing {
    lo: V,
    hi: V,
    color: [u8; 3],
}

/// Where a ray enters and leaves a box, and the axis of the face it enters by.
fn slab(o: V, inv: V, lo: V, hi: V) -> Option<(f32, f32, usize)> {
    let (mut near, mut far, mut axis) = (f32::MIN, f32::MAX, 1);
    for i in 0..3 {
        let (a, b) = ((lo[i] - o[i]) * inv[i], (hi[i] - o[i]) * inv[i]);
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        if a > near {
            (near, axis) = (a, i);
        }
        far = far.min(b);
    }
    (near <= far && far > 0.0).then_some((near.max(0.0), far, axis))
}

fn shade(color: [u8; 3], axis: usize, dir: V) -> [f32; 3] {
    let light = match axis {
        1 if dir[1] < 0.0 => 1.0,
        1 => 0.5,
        0 => 0.66,
        _ => 0.82,
    };
    color.map(|c| f32::from(c) * light)
}

fn mix(under: [f32; 3], over: [f32; 3], alpha: f32) -> [f32; 3] {
    [0, 1, 2].map(|i| under[i] * (1.0 - alpha) + over[i] * alpha)
}

fn trace(g: &Grid, things: &[Thing], eye: V, dir: V) -> [u8; 3] {
    let inv = dir.map(|d| 1.0 / if d.abs() < 1e-6 { 1e-6 } else { d });
    let up = dir[1].clamp(0.0, 1.0);
    let sky = [185.0 - 75.0 * up, 210.0 - 50.0 * up, 245.0];
    let thing = things.iter().filter_map(|t| slab(eye, inv, t.lo, t.hi).map(|h| (h.0, h.2, t.color))).min_by(|a, b| a.0.total_cmp(&b.0));
    let lo = g.lo.map(|v| v as f32);
    let hi = [0, 1, 2].map(|i| lo[i] + g.size[i] as f32);
    // What lies between the eye and the first thing solid: tints over whatever is behind.
    let mut tints: Vec<([f32; 3], f32)> = Vec::new();
    let finish = |mut c: [f32; 3], tints: &[([f32; 3], f32)]| {
        for &(t, a) in tints.iter().rev() {
            c = mix(c, t, a);
        }
        c.map(|v| v.clamp(0.0, 255.0) as u8)
    };
    let behind = |tints: &[([f32; 3], f32)]| match thing {
        Some((_, axis, color)) => finish(shade(color, axis, dir), tints),
        None => finish(sky, tints),
    };
    let Some((start, end, mut axis)) = slab(eye, inv, lo, hi) else { return behind(&tints) };
    let entry = [0, 1, 2].map(|i| eye[i] + dir[i] * (start + 1e-4));
    let mut cell = entry.map(|v| v.floor() as i32);
    let step = dir.map(|d| if d < 0.0 { -1 } else { 1 });
    let delta = inv.map(f32::abs);
    let mut next = [0, 1, 2].map(|i| {
        let edge = cell[i] as f32 + if dir[i] < 0.0 { 0.0 } else { 1.0 };
        (edge - eye[i]) * inv[i]
    });
    let mut t = start;
    // An eye inside the ground sees past it, to the first open space (a cut-away).
    let mut buried = start <= 0.0 && g.at(cell).is_some_and(|i| g.kinds[g.cells[i] as usize].look == Look::Solid && g.kinds[g.cells[i] as usize].boxes == [FULL]);
    let mut through = Look::Empty;
    while t <= end {
        if thing.is_some_and(|h| h.0 <= t) {
            break;
        }
        let Some(index) = g.at(cell) else { break };
        let k = &g.kinds[g.cells[index] as usize];
        if buried {
            buried = k.look == Look::Solid;
        } else if k.look != Look::Empty {
            let base = cell.map(|v| v as f32);
            let hit = k
                .boxes
                .iter()
                .filter_map(|(a, b)| slab(eye, inv, [0, 1, 2].map(|i| base[i] + a[i]), [0, 1, 2].map(|i| base[i] + b[i])).map(|h| (h, a, b)))
                .min_by(|a, b| a.0.0.total_cmp(&b.0.0));
            if let Some(((at, _, face), a, b)) = hit {
                if thing.is_some_and(|h| h.0 <= at) {
                    break;
                }
                let face = if at <= start { axis } else { face };
                let mut color = shade(k.color, face, dir);
                // A thin darker line round each face tells blocks of one color apart.
                let edge = (0..3).filter(|&i| i != face).any(|i| {
                    let f = eye[i] + dir[i] * at - base[i];
                    f - a[i] < 0.03 || b[i] - f < 0.03
                });
                if edge && at < 80.0 {
                    color = color.map(|v| v * 0.8);
                }
                match k.look {
                    Look::Solid => return finish(color, &tints),
                    Look::Water => {
                        if through != Look::Water {
                            tints.push((color, 0.55));
                        }
                    }
                    _ => {
                        if edge || through != Look::Glass {
                            tints.push((color, if edge { 0.6 } else { 0.18 }));
                        }
                    }
                }
            }
        }
        through = k.look;
        let i = if next[0] < next[1] && next[0] < next[2] { 0 } else if next[1] < next[2] { 1 } else { 2 };
        t = next[i];
        next[i] += delta[i];
        cell[i] += step[i];
        axis = i;
    }
    behind(&tints)
}

fn entity_things(list: &[Compound]) -> (Vec<Thing>, Vec<Value>) {
    let mut things = Vec::new();
    let mut legend: HashMap<String, [u8; 3]> = HashMap::new();
    for e in list {
        let Some(pos) = crate::edit::tools::entity_pos(e) else { continue };
        let id = e.get("identifier").or_else(|| e.get("id")).and_then(Tag::as_str).unwrap_or("?").to_string();
        let mut named = e.clone();
        named.insert("id".into(), Tag::String(id.clone()));
        let (half, height) = crate::gpu_world::entity_size(&Tag::Compound(named));
        // Bright colors that differ from one kind to the next.
        let h = id.bytes().fold(2_166_136_261u32, |h, b| (h ^ u32::from(b)).wrapping_mul(16_777_619));
        let color = [[230, 40, 40], [240, 150, 20], [230, 220, 30], [40, 200, 60], [30, 200, 220], [50, 80, 230], [150, 50, 220], [240, 60, 170]][h as usize % 8];
        let p = pos.map(|v| v as f32);
        things.push(Thing { lo: [p[0] - half, p[1], p[2] - half], hi: [p[0] + half, p[1] + height, p[2] + half], color });
        legend.insert(id, color);
    }
    let legend = legend.into_iter().map(|(id, c)| json!({"type": id, "color": format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])})).collect();
    (things, legend)
}

pub fn view_3d(ws: &Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let target = position(&args["look_at"], "look_at")?;
    let eye_given = if args["from"].is_null() { None } else { Some(position(&args["from"], "from")?) };
    let (yaw, pitch, distance) = match eye_given {
        Some(e) => {
            let d = [0, 1, 2].map(|i| target[i] - e[i]);
            let flat = (d[0] * d[0] + d[2] * d[2]).sqrt();
            (d[0].atan2(-d[2]), (-d[1]).atan2(flat), (flat * flat + d[1] * d[1]).sqrt())
        }
        None => (
            args["yaw"].as_f64().unwrap_or(45.0).to_radians(),
            args["pitch"].as_f64().unwrap_or(35.0).clamp(-89.0, 89.0).to_radians(),
            args["distance"].as_f64().unwrap_or(30.0).clamp(1.0, 160.0),
        ),
    };
    let radius = args["radius"].as_i64().map_or((distance * 1.2) as i64 + 16, |r| r).clamp(8, 96) as i32;
    let cut = args["cut_above_y"].as_i64().map_or(i32::MAX, |y| y as i32);
    let width = args["width"].as_u64().unwrap_or(640).clamp(64, 1280) as usize;
    let height = args["height"].as_u64().unwrap_or(400).clamp(64, 800) as usize;
    let center = target.map(|v| v.floor() as i32);

    let (grid, entities) = read(ws, &dim, |ed| {
        let lo = [center[0] - radius, center[1] - 64, center[2] - radius];
        let hi = [center[0] + radius, (center[1] + 96).min(cut), center[2] + radius];
        let size = [0, 1, 2].map(|i| (hi[i] - lo[i] + 1).max(0) as usize);
        let mut grid = Grid { lo, size, cells: vec![0; size[0] * size[1] * size[2]], kinds: vec![kind(&BlockState::air())] };
        let mut seen: HashMap<BlockState, u16> = HashMap::new();
        let mut found = 0;
        for cz in lo[2].div_euclid(16)..=hi[2].div_euclid(16) {
            for cx in lo[0].div_euclid(16)..=hi[0].div_euclid(16) {
                let Some(chunk) = ChunkEdit::load(ed, cx, cz) else { continue };
                found += 1;
                for y in lo[1].max(chunk.ylo)..=hi[1].min(chunk.yhi) {
                    for z in lo[2].max(cz * 16)..=hi[2].min(cz * 16 + 15) {
                        for x in lo[0].max(cx * 16)..=hi[0].min(cx * 16 + 15) {
                            let state = chunk.get((x - cx * 16) as usize, y, (z - cz * 16) as usize);
                            if state.is_air() {
                                continue;
                            }
                            let id = match seen.get(&state) {
                                Some(&id) => id,
                                None => {
                                    let id = u16::try_from(grid.kinds.len()).unwrap_or(0);
                                    if id != 0 {
                                        grid.kinds.push(kind(&state));
                                        seen.insert(state, id);
                                    }
                                    id
                                }
                            };
                            if let Some(i) = grid.at([x, y, z]) {
                                grid.cells[i] = id;
                            }
                        }
                    }
                }
            }
        }
        let entities = if args["entities"].as_bool() == Some(false) { Vec::new() } else { crate::edit::tools::entities_in(ed, (lo, hi)) };
        (found > 0).then_some((grid, entities))
    })?
    .ok_or("no chunk around there has been generated in this world")?;

    let (things, legend) = entity_things(&entities);
    let (yaw, pitch, distance) = (yaw as f32, pitch as f32, distance as f32);
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let fwd = [sy * cp, -sp, -cy * cp];
    let right = [cy, 0.0, sy];
    let up = [right[1] * fwd[2] - right[2] * fwd[1], right[2] * fwd[0] - right[0] * fwd[2], right[0] * fwd[1] - right[1] * fwd[0]];
    let eye: V = [0, 1, 2].map(|i| target[i] as f32 - fwd[i] * distance);
    let focal = height as f32 * 0.5 / (30f32.to_radians()).tan();

    let mut pixels = vec![0u8; width * height * 3];
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let rows = height.div_ceil(threads);
    std::thread::scope(|scope| {
        for (band, out) in pixels.chunks_mut(rows * width * 3).enumerate() {
            let (grid, things) = (&grid, &things);
            scope.spawn(move || {
                for (n, pixel) in out.chunks_mut(3).enumerate() {
                    let (x, y) = (n % width, band * rows + n / width);
                    let sx = (x as f32 + 0.5 - width as f32 * 0.5) / focal;
                    let sy = (height as f32 * 0.5 - y as f32 - 0.5) / focal;
                    let dir = [0, 1, 2].map(|i| fwd[i] + right[i] * sx + up[i] * sy);
                    let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
                    pixel.copy_from_slice(&trace(grid, things, eye, dir.map(|v| v / len)));
                }
            });
        }
    });

    let img = image::RgbImage::from_raw(width as u32, height as u32, pixels).ok_or("the picture could not be made")?;
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(json!({
        "image_png_base64": base64(png.get_ref()),
        "camera": eye.map(|v| (v * 10.0).round() / 10.0),
        "compass_yaw": yaw.to_degrees().round(),
        "pitch_down": pitch.to_degrees().round(),
        "entities": legend,
        "note": "blocks are drawn in their map colors; yaw 0 looks north, 90 east; the view is cut off beyond `radius` blocks of look_at",
    }))
}
