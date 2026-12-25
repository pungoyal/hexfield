//! Hexfield: a hex-board settling and trading game with tough bots and a coach.

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod ai;
pub mod backup;
pub mod board;
pub mod cli;
pub mod constants;
pub mod game;
pub mod match_runner;
pub mod record;
pub mod render;
pub mod rng;
pub mod store;
pub mod web;
