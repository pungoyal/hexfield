//! Board geometry, tile/number/dock generation, and precomputed analytics.

use crate::constants::DockKind;

/// Immutable (after generation) hex board topology and layout.
#[derive(Debug, Clone)]
pub struct Board {
    pub large: bool,
    pub uniform: bool,
    pub layout: String,
    pub coords: Vec<(i32, i32)>,
    pub hex_xy: Vec<(i32, i32)>,
    pub width: usize,
    pub height: usize,
    pub vertex_xy: Vec<(i32, i32)>,
    pub hex_vertices: Vec<[usize; 6]>,
    pub vertex_hexes: Vec<Vec<usize>>,
    pub edge_vertices: Vec<(usize, usize)>,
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
