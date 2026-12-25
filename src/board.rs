//! Board geometry, tile/number/dock generation, and precomputed analytics.
//!
//! Hexes are pointy-top, laid out in rows of 3-4-5-4-3 (3-4-5-6-5-4-3 on the large
//! board). Every hex centre gets an integer *screen* coordinate (column, row) on the
//! character grid used by the renderer; corners and edges are derived from those
//! coordinates, so vertex identity is simply "same screen cell".

use std::collections::{BTreeSet, HashMap};

use crate::constants::{
    BADLANDS, BEGINNER_DOCKS, BEGINNER_TILES, DOCK_BAG, DockKind, LARGE_DOCK_BAG, LARGE_NUMBER_BAG,
    LARGE_TILE_BAG, NUMBER_BAG, RES_NAMES, TILE_BAG, pips,
};
use crate::game::Layout;
use crate::rng::{PyRandom, Seed};

pub const HEX_DX: i32 = 12;
pub const HEX_DY: i32 = 6;
pub const MARGIN_X: i32 = 14;
pub const MARGIN_Y: i32 = 6;

/// Corner offsets from hex center: N, NE, SE, S, SW, NW.
pub const CORNER_OFFSETS: [(i32, i32); 6] = [(0, -4), (6, -2), (6, 2), (0, 4), (-6, 2), (-6, -2)];

/// Axial neighbor offsets (exact order matches Python `AXIAL_NEIGHBORS`).
pub const AXIAL_NEIGHBORS: [(i32, i32); 6] = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, -1), (-1, 1)];

/// Hex letters skip every single-key terminal command (b, d, e, h, q, r, t).
pub const HEX_LETTERS: &str = "ACFGIJKLMNOPSUVWXYZ";

/// All 38 hex labels (`A`..`Z` minus terminal keys, then `AA`, `AC`, `AF`, ...).
pub fn hex_labels() -> Vec<String> {
    let mut labels: Vec<String> = HEX_LETTERS.chars().map(|c| c.to_string()).collect();
    for c in HEX_LETTERS.chars() {
        labels.push(format!("A{c}"));
    }
    labels
}

/// Hex centres row by row: 3-4-5-4-3, or 3-4-5-6-5-4-3 on the large board.
pub fn axial_coords(large: bool) -> Vec<(i32, i32)> {
    let mut coords = Vec::new();
    if large {
        for r in -3..=3 {
            let q_min = (-3).max(-3 - r);
            let q_max = 2.min(2 - r);
            for q in q_min..=q_max {
                coords.push((q, r));
            }
        }
    } else {
        for r in -2i32..=2 {
            for q in -2i32..=2 {
                if (q + r).abs() <= 2 {
                    coords.push((q, r));
                }
            }
        }
    }
    coords
}

/// Immutable (after generation) hex board topology and layout.
#[derive(Debug, Clone)]
pub struct Board {
    pub large: bool,
    pub uniform: bool,
    pub layout: Layout,
    pub coords: Vec<(i32, i32)>,
    pub hex_xy: Vec<(i32, i32)>,
    pub width: usize,
    pub height: usize,
    pub vertex_xy: Vec<(i32, i32)>,
    pub hex_vertices: Vec<[usize; 6]>,
    pub vertex_hexes: Vec<Vec<usize>>,
    pub edge_vertices: Vec<(usize, usize)>,
    pub edge_id: HashMap<(usize, usize), usize>,
    pub vertex_edges: Vec<Vec<usize>>,
    pub vertex_neighbors: Vec<Vec<usize>>,
    pub edge_hexes: Vec<Vec<usize>>,
    pub hex_neighbors: Vec<Vec<usize>>,
    pub hex_resource: Vec<usize>,
    pub hex_number: Vec<u8>,
    pub badlands_hexes: Vec<usize>,
    pub badlands: usize,
    pub center: (f64, f64),
    pub docks: Vec<(usize, DockKind)>,
    pub vertex_dock: Vec<Option<DockKind>>,
    pub hex_pips: Vec<u8>,
    pub vertex_total_pips: Vec<u8>,
    pub scarcity: [f64; 5],
}

impl Board {
    /// Build a new board matching Python's `Board(seed=seed, large=large, layout=layout, uniform=uniform)`.
    pub fn new(seed: Option<&Seed>, large: bool, layout: Layout, uniform: bool) -> Self {
        let mut rng = match seed {
            Some(s) => PyRandom::from_seed(s),
            None => PyRandom::from_os(),
        };
        let eff_layout = if large { Layout::Random } else { layout };
        let coords = axial_coords(large);
        let h_count = coords.len();

        let xs: Vec<i32> = coords.iter().map(|&(q, r)| HEX_DX * q + 6 * r).collect();
        let min_x = xs.iter().copied().min().unwrap_or(0);
        let max_x = xs.iter().copied().max().unwrap_or(0);
        let r0 = coords.iter().map(|&(_, r)| r).min().unwrap_or(0);
        let r_max = coords.iter().map(|&(_, r)| r).max().unwrap_or(0);

        let hex_xy: Vec<(i32, i32)> = xs
            .iter()
            .zip(coords.iter())
            .map(|(&x, &(_, r))| (MARGIN_X + x - min_x, MARGIN_Y + HEX_DY * (r - r0)))
            .collect();
        let width = (MARGIN_X * 2 + max_x - min_x + 1) as usize;
        let height = (MARGIN_Y * 2 + HEX_DY * (r_max - r0) + 1) as usize;

        // ---- vertices (sorted by (y, x))
        let mut raw_vertices: BTreeSet<(i32, i32)> = BTreeSet::new();
        for &(cx, cy) in &hex_xy {
            for &(dx, dy) in &CORNER_OFFSETS {
                // Store as (y, x) in BTreeSet for automatic sorting by (y, x).
                raw_vertices.insert((cy + dy, cx + dx));
            }
        }
        let vertex_xy: Vec<(i32, i32)> = raw_vertices.into_iter().map(|(y, x)| (x, y)).collect();
        let vid: HashMap<(i32, i32), usize> =
            vertex_xy.iter().enumerate().map(|(i, &p)| (p, i)).collect();
        let v_count = vertex_xy.len();

        let mut hex_vertices = Vec::with_capacity(h_count);
        let mut vertex_hexes = vec![Vec::new(); v_count];
        for (h, &(cx, cy)) in hex_xy.iter().enumerate() {
            let mut vs = [0usize; 6];
            for (i, &(dx, dy)) in CORNER_OFFSETS.iter().enumerate() {
                let v = vid[&(cx + dx, cy + dy)];
                vs[i] = v;
                vertex_hexes[v].push(h);
            }
            hex_vertices.push(vs);
        }

        // ---- edges (sorted by midpoint (y, x))
        let mut epairs: BTreeSet<(usize, usize)> = BTreeSet::new();
        for vs in &hex_vertices {
            for i in 0..6 {
                let a = vs[i];
                let b = vs[(i + 1) % 6];
                epairs.insert((a.min(b), a.max(b)));
            }
        }
        let mut edge_vertices: Vec<(usize, usize)> = epairs.into_iter().collect();
        edge_vertices.sort_by_key(|&(a, b)| {
            let (x1, y1) = vertex_xy[a];
            let (x2, y2) = vertex_xy[b];
            (y1 + y2, x1 + x2)
        });
        let e_count = edge_vertices.len();
        let edge_id: HashMap<(usize, usize), usize> = edge_vertices
            .iter()
            .enumerate()
            .map(|(i, &pr)| (pr, i))
            .collect();

        let mut vertex_edges = vec![Vec::new(); v_count];
        let mut vertex_neighbors = vec![Vec::new(); v_count];
        for (e, &(a, b)) in edge_vertices.iter().enumerate() {
            vertex_edges[a].push(e);
            vertex_edges[b].push(e);
            vertex_neighbors[a].push(b);
            vertex_neighbors[b].push(a);
        }
        let edge_hexes: Vec<Vec<usize>> = edge_vertices
            .iter()
            .map(|&(a, b)| {
                vertex_hexes[a]
                    .iter()
                    .copied()
                    .filter(|h| vertex_hexes[b].contains(h))
                    .collect()
            })
            .collect();

        // ---- hex adjacency
        let coord_index: HashMap<(i32, i32), usize> =
            coords.iter().enumerate().map(|(i, &c)| (c, i)).collect();
        let hex_neighbors: Vec<Vec<usize>> = coords
            .iter()
            .map(|&(q, r)| {
                AXIAL_NEIGHBORS
                    .iter()
                    .filter_map(|&(dq, dr)| coord_index.get(&(q + dq, r + dr)).copied())
                    .collect()
            })
            .collect();

        // ---- tiles and numbers
        let (hex_resource, hex_number) = if eff_layout == Layout::Beginner {
            let tiles = BEGINNER_TILES.iter().map(|&(t, _)| t).collect();
            let numbers = BEGINNER_TILES.iter().map(|&(_, n)| n).collect();
            (tiles, numbers)
        } else if large {
            Self::generate_large_tiles(&mut rng, h_count, &hex_neighbors, uniform)
        } else {
            Self::generate_standard_tiles(&mut rng, &hex_neighbors)
        };
        let badlands_hexes: Vec<usize> = hex_resource
            .iter()
            .enumerate()
            .filter_map(|(h, &t)| (t == BADLANDS).then_some(h))
            .collect();
        let badlands = badlands_hexes[0];

        // ---- docks
        let mut coastal: Vec<usize> = (0..e_count).filter(|&e| edge_hexes[e].len() == 1).collect();
        let cx = hex_xy.iter().map(|&(x, _)| x as f64).sum::<f64>() / h_count as f64;
        let cy = hex_xy.iter().map(|&(_, y)| y as f64).sum::<f64>() / h_count as f64;
        let center = (cx, cy);

        coastal.sort_by(|&e1, &e2| {
            let ang = |e: usize| -> f64 {
                let (a, b) = edge_vertices[e];
                let (x1, y1) = vertex_xy[a];
                let (x2, y2) = vertex_xy[b];
                let dy = ((y1 + y2) as f64 / 2.0 - cy) * 2.0;
                let dx = (x1 + x2) as f64 / 2.0 - cx;
                dy.atan2(dx)
            };
            ang(e1).total_cmp(&ang(e2))
        });

        let (start, gaps, kinds): (usize, Vec<usize>, Vec<DockKind>) =
            if eff_layout == Layout::Beginner {
                (4, vec![3, 4, 3, 3, 3, 4, 3, 4, 3], BEGINNER_DOCKS.to_vec())
            } else if large {
                let start = rng.randrange(coastal.len());
                let mut kinds = LARGE_DOCK_BAG.to_vec();
                let each = coastal.len() / kinds.len();
                let extra = coastal.len() % kinds.len();
                let mut gaps = Vec::with_capacity(kinds.len());
                gaps.extend(std::iter::repeat_n(each + 1, extra));
                gaps.extend(std::iter::repeat_n(each, kinds.len() - extra));
                rng.shuffle(&mut gaps);
                rng.shuffle(&mut kinds);
                (start, gaps, kinds)
            } else {
                let start = rng.randrange(coastal.len());
                let mut gaps = vec![3, 3, 4, 3, 3, 4, 3, 3, 4];
                rng.shuffle(&mut gaps);
                let mut kinds = DOCK_BAG.to_vec();
                rng.shuffle(&mut kinds);
                (start, gaps, kinds)
            };

        let mut docks = Vec::with_capacity(gaps.len());
        let mut idx = start;
        for (i, g) in gaps.into_iter().enumerate() {
            docks.push((coastal[idx % coastal.len()], kinds[i]));
            idx += g;
        }
        let mut vertex_dock = vec![None; v_count];
        for &(e, kind) in &docks {
            let (a, b) = edge_vertices[e];
            vertex_dock[a] = Some(kind);
            vertex_dock[b] = Some(kind);
        }

        // ---- analytics
        let hex_pips: Vec<u8> = hex_number.iter().map(|&n| pips(n)).collect();
        let vertex_total_pips: Vec<u8> = vertex_hexes
            .iter()
            .map(|hs| hs.iter().map(|&h| hex_pips[h]).sum())
            .collect();
        let mut tot = [0u32; 5];
        for h in 0..h_count {
            if hex_resource[h] != BADLANDS {
                tot[hex_resource[h]] += hex_pips[h] as u32;
            }
        }
        let avg = tot.iter().sum::<u32>() as f64 / 5.0;
        let mut scarcity = [0.0f64; 5];
        for r in 0..5 {
            let raw = if tot[r] > 0 {
                (avg / tot[r] as f64).sqrt()
            } else {
                1.35
            };
            scarcity[r] = raw.clamp(0.8, 1.35);
        }

        Self {
            large,
            uniform,
            layout: eff_layout,
            coords,
            hex_xy,
            width,
            height,
            vertex_xy,
            hex_vertices,
            vertex_hexes,
            edge_vertices,
            edge_id,
            vertex_edges,
            vertex_neighbors,
            edge_hexes,
            hex_neighbors,
            hex_resource,
            hex_number,
            badlands_hexes,
            badlands,
            center,
            docks,
            vertex_dock,
            hex_pips,
            vertex_total_pips,
            scarcity,
        }
    }

    /// Convenience constructor for a standard (3-4p, random, non-uniform) board from a seed.
    pub fn from_seed(seed: impl Into<Seed>) -> Self {
        let s = seed.into();
        Self::new(Some(&s), false, Layout::Random, false)
    }

    fn is_fair(hex_neighbors: &[Vec<usize>], numbers: &[u8]) -> bool {
        for (h, nbrs) in hex_neighbors.iter().enumerate() {
            let nh = numbers[h];
            for &n in nbrs {
                let nn = numbers[n];
                if (nh == 6 || nh == 8) && (nn == 6 || nn == 8) {
                    return false;
                }
                if nh != 0 && nh == nn {
                    return false;
                }
            }
        }
        true
    }

    /// True if no 6/8 touches another 6/8 and no identical numbers touch.
    pub fn fair_numbers(&self, numbers: &[u8]) -> bool {
        Self::is_fair(&self.hex_neighbors, numbers)
    }

    fn generate_standard_tiles(
        rng: &mut PyRandom,
        hex_neighbors: &[Vec<usize>],
    ) -> (Vec<usize>, Vec<u8>) {
        let mut tiles = Vec::new();
        let mut numbers = Vec::new();
        for _ in 0..10_000 {
            tiles = TILE_BAG.to_vec();
            rng.shuffle(&mut tiles);
            let mut nums = NUMBER_BAG.to_vec();
            rng.shuffle(&mut nums);
            let mut it = nums.into_iter();
            numbers = tiles
                .iter()
                .map(|&t| if t == BADLANDS { 0 } else { it.next().unwrap() })
                .collect();
            if Self::is_fair(hex_neighbors, &numbers) {
                break;
            }
        }
        (tiles, numbers)
    }

    fn generate_large_tiles(
        rng: &mut PyRandom,
        h_count: usize,
        hex_neighbors: &[Vec<usize>],
        uniform: bool,
    ) -> (Vec<usize>, Vec<u8>) {
        let tries = if uniform { 1_000_000 } else { 10_000 };
        let mut tiles = Vec::new();
        let mut numbers = vec![0u8; h_count];
        for _ in 0..tries {
            tiles = LARGE_TILE_BAG.to_vec();
            rng.shuffle(&mut tiles);
            let mut land: Vec<usize> = tiles
                .iter()
                .enumerate()
                .filter_map(|(h, &t)| (t != BADLANDS).then_some(h))
                .collect();
            rng.shuffle(&mut land);
            let red: Vec<usize> = if uniform {
                let candidate = &land[..6];
                let clash = candidate
                    .iter()
                    .any(|&h| hex_neighbors[h].iter().any(|n| candidate.contains(n)));
                if clash {
                    continue;
                }
                candidate.to_vec()
            } else {
                let mut r = Vec::with_capacity(6);
                for &h in &land {
                    if r.len() < 6 && !hex_neighbors[h].iter().any(|n| r.contains(n)) {
                        r.push(h);
                    }
                }
                if r.len() < 6 {
                    continue;
                }
                r
            };
            numbers.fill(0);
            let red_nums = rng.sample(&[6u8, 6, 6, 8, 8, 8], 6);
            for (&h, n) in red.iter().zip(red_nums) {
                numbers[h] = n;
            }
            let mut rest: Vec<u8> = LARGE_NUMBER_BAG
                .iter()
                .copied()
                .filter(|&n| n != 6 && n != 8)
                .collect();
            rng.shuffle(&mut rest);
            let mut sorted_land = land;
            sorted_land.sort_unstable();
            for (h, n) in sorted_land
                .into_iter()
                .filter(|h| !red.contains(h))
                .zip(rest)
            {
                numbers[h] = n;
            }
            if Self::is_fair(hex_neighbors, &numbers) {
                break;
            }
        }
        (tiles, numbers)
    }

    pub fn hex_count(&self) -> usize {
        self.coords.len()
    }

    pub fn vertex_count(&self) -> usize {
        self.vertex_xy.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edge_vertices.len()
    }

    pub fn edge_between(&self, a: usize, b: usize) -> Option<usize> {
        self.edge_id.get(&(a.min(b), a.max(b))).copied()
    }

    pub fn hex_label(&self, h: usize) -> String {
        let letters: Vec<char> = HEX_LETTERS.chars().collect();
        if h < letters.len() {
            letters[h].to_string()
        } else {
            format!("A{}", letters[h - letters.len()])
        }
    }

    pub fn hex_from_label(&self, s: &str) -> Option<usize> {
        let up = s.trim().to_ascii_uppercase();
        let labels = hex_labels();
        let idx = labels.iter().position(|l| l == &up)?;
        (idx < self.hex_count()).then_some(idx)
    }

    pub fn describe_vertex(&self, v: usize) -> String {
        let mut parts = Vec::new();
        for &h in &self.vertex_hexes[v] {
            let r = self.hex_resource[h];
            if r == BADLANDS {
                parts.push("badlands".to_string());
            } else {
                parts.push(format!("{} {}", self.hex_number[h], RES_NAMES[r]));
            }
        }
        if let Some(dock) = self.vertex_dock[v] {
            match dock {
                DockKind::Any => parts.push("3:1 dock".to_string()),
                DockKind::Resource(r) => parts.push(format!("2:1 {} dock", RES_NAMES[r])),
            }
        }
        parts.join(", ")
    }
}
