//! Shapes and structures turned into a list of blocks to set, for the AI server's `build` tool.

use serde_json::Value;

/// The most blocks one call may write.
pub const MOST: usize = 500_000;

/// What a write may replace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Any,
    /// Only air.
    Keep,
    /// Only blocks of these names.
    Only(Vec<String>),
}

#[derive(Debug, Default)]
pub struct Plan {
    /// Palettes of block specs (one block, or several mixed evenly).
    pub palettes: Vec<Vec<String>>,
    pub modes: Vec<Mode>,
    /// (position, palette, mode), in the order written (later ones win).
    pub writes: Vec<([i32; 3], u32, u32)>,
}

pub fn point(v: &Value, what: &str) -> Result<[i32; 3], String> {
    let a = v.as_array().filter(|a| a.len() == 3).ok_or_else(|| format!("{what} must be [x, y, z]"))?;
    let n = |i: usize| a[i].as_f64().filter(|n| n.abs() <= 3.0e7).map(|n| n.floor() as i32).ok_or_else(|| format!("{what} must be [x, y, z] numbers inside the world"));
    Ok([n(0)?, n(1)?, n(2)?])
}

/// A box from two corners, lowest first.
pub fn corners(a: [i32; 3], b: [i32; 3]) -> ([i32; 3], [i32; 3]) {
    ([a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])], [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])])
}

/// How many blocks a box holds.
pub fn volume(b: ([i32; 3], [i32; 3])) -> u64 {
    (0..3).map(|i| (i64::from(b.1[i]) - i64::from(b.0[i]) + 1).max(0) as u64).fold(1u64, u64::saturating_mul)
}

fn blocks(v: &Value) -> Result<Vec<String>, String> {
    match v {
        Value::String(s) => Ok(vec![s.clone()]),
        Value::Array(a) if !a.is_empty() => a.iter().map(|b| b.as_str().map(str::to_string).ok_or_else(|| "a palette is a list of block names".to_string())).collect(),
        _ => Err("each operation needs `block`: a block name, or a list of them to mix".into()),
    }
}

impl Plan {
    fn palette(&mut self, p: Vec<String>) -> u32 {
        let i = self.palettes.iter().position(|q| *q == p).unwrap_or_else(|| {
            self.palettes.push(p);
            self.palettes.len() - 1
        });
        i as u32
    }

    fn mode(&mut self, m: Mode) -> u32 {
        let i = self.modes.iter().position(|q| *q == m).unwrap_or_else(|| {
            self.modes.push(m);
            self.modes.len() - 1
        });
        i as u32
    }

    fn put(&mut self, p: [i32; 3], block: u32, mode: u32) -> Result<(), String> {
        if self.writes.len() >= MOST {
            return Err(format!("more than {MOST} blocks in one call: split it into several"));
        }
        self.writes.push((p, block, mode));
        Ok(())
    }

    /// Calls `pick` for every block in the box and writes what it gives.
    fn scan(&mut self, b: ([i32; 3], [i32; 3]), mode: u32, pick: impl Fn([i32; 3]) -> Option<u32>) -> Result<(), String> {
        if volume(b) > 8 * MOST as u64 {
            return Err(format!("that shape is too big for one call (more than {MOST} blocks): split it"));
        }
        for y in b.0[1]..=b.1[1] {
            for z in b.0[2]..=b.1[2] {
                for x in b.0[0]..=b.1[0] {
                    if let Some(block) = pick([x, y, z]) {
                        self.put([x, y, z], block, mode)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Adds one operation (see the `build` tool's description).
    pub fn add(&mut self, op: &Value) -> Result<(), String> {
        let kind = op["op"].as_str().ok_or("each operation needs `op`")?;
        let mode = match (op["only"].as_array(), op["keep"].as_bool()) {
            (Some(a), _) => Mode::Only(a.iter().filter_map(Value::as_str).map(str::to_string).collect()),
            (None, Some(true)) => Mode::Keep,
            _ => Mode::Any,
        };
        let mode = self.mode(mode);
        let hollow = op["hollow"].as_bool().unwrap_or(false);
        let size = |key: &str| op[key].as_i64().filter(|n| (0..=256).contains(n)).map(|n| n as i32).ok_or_else(|| format!("`{kind}` needs `{key}` from 0 to 256"));
        match kind {
            "set" => {
                let block = self.palette(blocks(&op["block"])?);
                if let Some(list) = op["positions"].as_array() {
                    for p in list {
                        self.put(point(p, "positions")?, block, mode)?;
                    }
                } else {
                    self.put(point(&op["pos"], "pos")?, block, mode)?;
                }
            }
            "box" | "walls" | "outline" => {
                let block = self.palette(blocks(&op["block"])?);
                let b = corners(point(&op["from"], "from")?, point(&op["to"], "to")?);
                let edges = |p: [i32; 3]| (0..3).filter(|&i| p[i] == b.0[i] || p[i] == b.1[i]).count();
                let side = |p: [i32; 3]| p[0] == b.0[0] || p[0] == b.1[0] || p[2] == b.0[2] || p[2] == b.1[2];
                let air = self.palette(vec!["minecraft:air".into()]);
                self.scan(b, mode, |p| match kind {
                    "walls" => side(p).then_some(block),
                    "outline" => (edges(p) >= 2).then_some(block),
                    _ if hollow => Some(if edges(p) >= 1 { block } else { air }),
                    _ => Some(block),
                })?;
            }
            "sphere" => {
                let block = self.palette(blocks(&op["block"])?);
                let c = point(&op["center"], "center")?;
                let r = size("radius")?;
                let inside = |p: [i32; 3], r: f64| (0..3).map(|i| f64::from(p[i] - c[i]).powi(2)).sum::<f64>() <= r * r;
                let outer = f64::from(r) + 0.5;
                self.scan((c.map(|v| v - r), c.map(|v| v + r)), mode, |p| (inside(p, outer) && !(hollow && inside(p, outer - 1.0))).then_some(block))?;
            }
            "cylinder" => {
                let block = self.palette(blocks(&op["block"])?);
                let c = point(&op["center"], "center")?;
                let (r, h) = (size("radius")?, size("height")?.max(1));
                let inside = |p: [i32; 3], r: f64| f64::from(p[0] - c[0]).powi(2) + f64::from(p[2] - c[2]).powi(2) <= r * r;
                let outer = f64::from(r) + 0.5;
                self.scan(([c[0] - r, c[1], c[2] - r], [c[0] + r, c[1] + h - 1, c[2] + r]), mode, |p| (inside(p, outer) && !(hollow && inside(p, outer - 1.0))).then_some(block))?;
            }
            "line" => {
                let block = self.palette(blocks(&op["block"])?);
                let (a, b) = (point(&op["from"], "from")?, point(&op["to"], "to")?);
                let steps = (0..3).map(|i| (i64::from(b[i]) - i64::from(a[i])).abs()).max().unwrap_or(0);
                if steps > 4096 {
                    return Err("a line may be 4096 blocks long at most".into());
                }
                for s in 0..=steps {
                    let t = if steps == 0 { 0.0 } else { s as f64 / steps as f64 };
                    let p = [0, 1, 2].map(|i| (f64::from(a[i]) + (f64::from(b[i]) - f64::from(a[i])) * t).round() as i32);
                    self.put(p, block, mode)?;
                }
            }
            "layers" => {
                let origin = point(&op["origin"], "origin")?;
                let legend = op["legend"].as_object().ok_or("`layers` needs `legend`: {\"#\": \"stone\", ...}")?;
                let mut keys = std::collections::HashMap::new();
                for (k, v) in legend {
                    let mut chars = k.chars();
                    let (Some(c), None) = (chars.next(), chars.next()) else { return Err(format!("legend key `{k}` must be one character")) };
                    keys.insert(c, self.palette(blocks(v)?));
                }
                let layers = op["layers"].as_array().ok_or("`layers` needs `layers`: a list (bottom to top) of lists of rows")?;
                for (y, layer) in layers.iter().enumerate() {
                    let rows = layer.as_array().ok_or("each layer is a list of strings (rows, north to south)")?;
                    for (z, row) in rows.iter().enumerate() {
                        for (x, c) in row.as_str().ok_or("each row is a string (west to east)")?.chars().enumerate() {
                            // A space leaves what is there.
                            if c == ' ' {
                                continue;
                            }
                            let block = *keys.get(&c).ok_or_else(|| format!("`{c}` is not in the legend"))?;
                            self.put([origin[0] + x as i32, origin[1] + y as i32, origin[2] + z as i32], block, mode)?;
                        }
                    }
                }
            }
            other => return Err(format!("unknown op `{other}` (set, box, walls, outline, sphere, cylinder, line, layers)")),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn count(op: Value) -> usize {
        let mut p = Plan::default();
        p.add(&op).unwrap();
        p.writes.len()
    }

    #[test]
    fn shapes_have_the_right_blocks() {
        assert_eq!(count(json!({"op": "box", "from": [0, 0, 0], "to": [2, 2, 2], "block": "stone"})), 27);
        assert_eq!(count(json!({"op": "walls", "from": [0, 0, 0], "to": [3, 1, 3], "block": "stone"})), 24);
        assert_eq!(count(json!({"op": "outline", "from": [0, 0, 0], "to": [2, 2, 2], "block": "stone"})), 20);
        assert_eq!(count(json!({"op": "sphere", "center": [0, 0, 0], "radius": 0, "block": "stone"})), 1);
        assert_eq!(count(json!({"op": "line", "from": [0, 0, 0], "to": [4, 2, 0], "block": "stone"})), 5);
        assert_eq!(count(json!({"op": "layers", "origin": [0, 0, 0], "legend": {"#": "stone"}, "layers": [["# #", "###"]]})), 5);
        // Hollow: the same blocks, the inside made air.
        let mut p = Plan::default();
        p.add(&json!({"op": "box", "from": [0, 0, 0], "to": [2, 2, 2], "block": "stone", "hollow": true})).unwrap();
        let air = p.palettes.iter().position(|q| q[0] == "minecraft:air").unwrap() as u32;
        assert_eq!(p.writes.iter().filter(|w| w.1 == air).count(), 1);
    }

    #[test]
    fn too_much_is_refused() {
        let mut p = Plan::default();
        assert!(p.add(&json!({"op": "box", "from": [0, 0, 0], "to": [999, 99, 999], "block": "stone"})).is_err());
        assert!(p.add(&json!({"op": "nope"})).is_err());
    }
}
