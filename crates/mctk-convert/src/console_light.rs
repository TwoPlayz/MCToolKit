//! Sky and block light for console chunks, worked out as the game itself does (the console games
//! keep the light they are given: a chunk with wrong light stays wrong until its blocks change).
//! Light reaches at most 15 blocks, so a chunk and its eight neighbours are all that one chunk's
//! light depends on.

use mctk_console::console_block_index;

/// A cell as the light reads it, in the value layout of a Version 12 chunk: `(id << 4) | data`, with bit 15
/// set when the cell holds water.
pub const WET: u16 = 0x8000;

fn id_of(value: u16) -> u16 {
    (value >> 4) & 0x7ff
}

/// How much light a cell takes away: 15 lets none through. Stairs, slabs and farmland take it all too; the
/// game draws them with the light of the blocks around. Fitted to the light in a world the game saved.
pub fn opacity(value: u16) -> u8 {
    let block = match id_of(value) {
        0 | 6 | 20 | 26..=29 | 31..=34 | 36..=40 | 50..=52 | 54 | 55 | 59 | 63..=66 | 68..=72 | 75..=78 | 81 | 83 | 85 | 90 | 92..=96
        | 101 | 102 | 104..=107 | 111 | 113 | 115..=120 | 122 | 127 | 130..=132 | 138..=151 | 154 | 157 | 160 | 165..=167 | 171
        | 175..=178 | 183..=200 | 207 | 209 | 217 | 219..=234 => 0,
        // The newer blocks under ids above 255: conduit, kelp, corals and fans, sea plants, trapdoors, turtle
        // eggs, pressure plates and buttons.
        256 | 258 | 263..=268 | 270..=272 | 274..=279 | 301..=310 => 0,
        18 | 30 | 161 => 1,
        // Water and ice as the console game dims them (Java takes 3 for water).
        8 | 9 => 2,
        79 | 212 => 3,
        _ => 15,
    };
    if value & WET != 0 { block.max(2) } else { block }
}

/// The light a cell gives.
pub fn emitted(value: u16) -> u8 {
    match id_of(value) {
        10 | 11 | 51 | 89 | 91 | 119 | 124 | 138 | 169 | 256 => 15,
        50 | 198 => 14,
        62 => 13,
        90 => 11,
        74 | 94 | 150 => 9,
        76 | 130 => 7,
        // Blue ice glows in the console game.
        273 => 4,
        213 => 3,
        // Sea pickles, by how many there are, and only under water.
        271 if value & WET != 0 => 6 + 3 * (value & 3) as u8,
        39 | 117 | 120 | 122 => 1,
        _ => 0,
    }
}
const SIDE: usize = 48;
const LAYER: usize = SIDE * SIDE;

/// Spreads light from where it is to the blocks around, a step dimmer each block (`takes`: what each
/// cell takes from the light coming into it, 15 or more being all of it).
fn spread(light: &mut [u8], takes: &[u8]) {
    let h = light.len() / LAYER;
    let mut queue = std::collections::VecDeque::<u32>::new();
    // Only the lit cells that have a neighbor to brighten: most are open sky among open sky.
    for y in 0..h {
        for z in 0..SIDE {
            for x in 0..SIDE {
                let i = y * LAYER + z * SIDE + x;
                let here = light[i];
                if here <= 1 {
                    continue;
                }
                let brightens = |at: usize| here.saturating_sub(takes[at]) > light[at];
                if (x > 0 && brightens(i - 1))
                    || (x + 1 < SIDE && brightens(i + 1))
                    || (z > 0 && brightens(i - SIDE))
                    || (z + 1 < SIDE && brightens(i + SIDE))
                    || (y > 0 && brightens(i - LAYER))
                    || (y + 1 < h && brightens(i + LAYER))
                {
                    queue.push_back(i as u32);
                }
            }
        }
    }
    while let Some(i) = queue.pop_front() {
        let i = i as usize;
        let here = light[i];
        let (x, z, y) = (i % SIDE, i / SIDE % SIDE, i / LAYER);
        let mut reach = |at: usize| {
            let v = here.saturating_sub(takes[at]);
            if v > light[at] {
                light[at] = v;
                if v > 1 {
                    queue.push_back(at as u32);
                }
            }
        };
        if x > 0 {
            reach(i - 1);
        }
        if x + 1 < SIDE {
            reach(i + 1);
        }
        if z > 0 {
            reach(i - SIDE);
        }
        if z + 1 < SIDE {
            reach(i + SIDE);
        }
        if y > 0 {
            reach(i - LAYER);
        }
        if y + 1 < h {
            reach(i + LAYER);
        }
    }
}

/// The light of the middle chunk of `near` (`near[dz + 1][dx + 1]`, each 65,536 cell values in
/// console order; None where the world has no chunk) as nibbles in console order: sky, then
/// block. `sky` is false in the Nether.
pub fn light_chunk(near: &[[Option<&[u16]>; 3]; 3], sky: bool) -> (Vec<u8>, Vec<u8>) {
    let mut top = 0;
    for cells in near.iter().flatten().flatten() {
        for column in cells.chunks(128).enumerate() {
            let (n, column) = column;
            let base = (n / 256) * 128;
            if let Some(y) = column.iter().rposition(|&v| v != 0) {
                top = top.max(base + y + 1);
            }
        }
    }
    let h = (top + 16).min(256);
    // A chunk that is not there lets nothing through.
    let mut ids = vec![7u16 << 4; LAYER * h];
    for (dz, row) in near.iter().enumerate() {
        for (dx, chunk) in row.iter().enumerate() {
            let Some(chunk) = chunk else { continue };
            for y in 0..h {
                for z in 0..16 {
                    for x in 0..16 {
                        ids[y * LAYER + (dz * 16 + z) * SIDE + dx * 16 + x] = chunk[console_block_index(x, y, z)];
                    }
                }
            }
        }
    }
    // Looked up by block id: most cells are asked about.
    let by_id: [u8; 2048] = std::array::from_fn(|id| opacity((id as u16) << 4));
    let mut takes: Vec<u8> = ids
        .iter()
        .map(|&c| {
            let t = by_id[id_of(c) as usize];
            if c & WET != 0 { t.max(2) } else { t.max(1) }
        })
        .collect();
    let mut lamp: Vec<u8> = ids.iter().map(|&id| emitted(id)).collect();
    // A block that glows takes light from around it even when it is solid (for the block light only).
    let mut glowing = Vec::new();
    for (i, &v) in lamp.iter().enumerate() {
        if v > 0 && takes[i] >= 15 {
            glowing.push((i, takes[i]));
            takes[i] = 1;
        }
    }
    if lamp.iter().any(|&v| v > 1) {
        spread(&mut lamp, &takes);
    }
    for (i, t) in glowing {
        takes[i] = t;
    }
    // Above the highest block all is open sky: one layer of it is enough to work from.
    let day_h = (top + 1).min(h);
    let mut day = vec![0u8; LAYER * day_h];
    if sky {
        for column in 0..LAYER {
            let mut light = 15u8;
            for y in (0..day_h).rev() {
                let at = y * LAYER + column;
                // Open air lets the sky through undimmed; once dimmed, the light loses a step each block on
                // the way down too.
                let open = opacity(ids[at]) == 0 && light == 15;
                light = light.saturating_sub(if open { 0 } else { takes[at] });
                if light == 0 {
                    break;
                }
                day[at] = light;
            }
        }
        spread(&mut day, &takes[..LAYER * day_h]);
    }
    let pack = |values: &[u8], above: u8| {
        let mut out = vec![0u8; 32768];
        for y in 0..256 {
            for z in 0..16 {
                for x in 0..16 {
                    let v = values.get(y * LAYER + (16 + z) * SIDE + 16 + x).copied().unwrap_or(above);
                    let i = console_block_index(x, y, z);
                    out[i / 2] |= v << (4 * (i % 2));
                }
            }
        }
        out
    };
    (pack(&day, if sky { 15 } else { 0 }), pack(&lamp, 0))
}

/// The console's height map: per column (`z * 16 + x`), the layer above the highest block that
/// takes away light.
pub fn height_map(cells: &[u16]) -> Vec<i8> {
    (0..256)
        .map(|c| {
            let (x, z) = (c % 16, c / 16);
            (0..256usize).rev().find(|&y| opacity(cells[console_block_index(x, y, z)]) > 0).map_or(0, |y| (y + 1).min(255)) as u8 as i8
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(nibbles: &[u8], x: usize, y: usize, z: usize) -> u8 {
        let i = console_block_index(x, y, z);
        nibbles[i / 2] >> (4 * (i % 2)) & 15
    }

    #[test]
    fn light_crosses_into_the_next_chunk() {
        // Stone everywhere up to y = 20, with a tunnel along x at y = 10 that opens upwards in the chunk to the west.
        let mut middle = vec![0u16; 65536];
        for x in 0..16 {
            for z in 0..16 {
                for y in 0..20 {
                    middle[console_block_index(x, y, z)] = 1 << 4;
                }
            }
        }
        let mut west = middle.clone();
        for x in 0..16 {
            middle[console_block_index(x, 10, 8)] = 0;
            west[console_block_index(x, 10, 8)] = 0;
        }
        for y in 10..20 {
            west[console_block_index(15, y, 8)] = 0;
        }
        let near = [[None, None, None], [Some(&west[..]), Some(&middle[..]), None], [None, None, None]];
        let (sky, block) = light_chunk(&near, true);
        assert_eq!(value(&sky, 0, 10, 8), 14);
        assert_eq!(value(&sky, 5, 10, 8), 9);
        assert_eq!(value(&sky, 15, 10, 8), 0);
        assert_eq!(value(&sky, 3, 25, 3), 15);
        assert_eq!(value(&sky, 3, 5, 3), 0);
        assert_eq!(value(&block, 0, 10, 8), 0);
    }
}
