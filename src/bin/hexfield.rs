//! Hexfield terminal client binary.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    hexfield::cli::run()
}
