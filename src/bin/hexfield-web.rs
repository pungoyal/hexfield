//! Hexfield web server binary (and backup / healthcheck sub-modes).

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    hexfield::web::server::run().await
}
