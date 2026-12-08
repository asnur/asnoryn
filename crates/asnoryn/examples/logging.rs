//! Set up logging, then log with macros (structured) or the `Log` facade (plain).
//!
//! cargo run -p asnoryn --example logging
//! LOG_FORMAT=json LOG_LEVEL=debug cargo run -p asnoryn --example logging

use asnoryn::config::Config;
use asnoryn::logging::{self, LoggingConfig};
use asnoryn::prelude::*;

#[logging::instrument]
fn create_user(id: u64) {
    // Logged inside a span carrying `id`.
    logging::info!("creating user");
}

fn main() -> asnoryn::Result<()> {
    // Every field has a default, so this works without any LOG_* var.
    let config: LoggingConfig = Config::load_prefixed("LOG_")?;
    logging::init(&config)?;

    logging::info!(port = 8080, "server started");
    logging::debug!("only shown with LOG_LEVEL=debug");
    logging::warn!(retry = 3, "slow response");

    create_user(42);

    Log::info("plain message through the facade");
    Log::error(format!("something failed: {}", "timeout"));

    Ok(())
}
