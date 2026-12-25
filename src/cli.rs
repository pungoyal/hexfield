//! Terminal game UI, command parser, interactive play, replays, saved games list, and coach stats.

use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "hexfield",
    version = crate::VERSION,
    about = "Hex-board settling and trading game vs. tough bots"
)]
pub struct CliArgs {}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let _args = CliArgs::parse();
    Ok(())
}
