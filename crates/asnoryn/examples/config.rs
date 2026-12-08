//! Bind env vars into your own struct.
//!
//! ENV_FILE=crates/asnoryn/examples/.env.example cargo run -p asnoryn --example config

use asnoryn::config::Config;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct AppConfig {
    /// Required: fails if `APP_NAME` is missing.
    name: String,
    /// Converted from text; fails if `APP_PORT` is not a number.
    port: u16,
    /// Optional: `None` if `APP_DEBUG` is missing.
    debug: Option<bool>,
    /// Falls back to a default if `APP_TIMEZONE` is missing.
    #[serde(default = "default_timezone")]
    timezone: String,
}

fn default_timezone() -> String {
    "Asia/Jakarta".to_string()
}

fn main() -> asnoryn::Result<()> {
    // Field `port` reads `APP_PORT`, because of the `APP_` prefix.
    let app: AppConfig = Config::load_prefixed("APP_")?;
    println!("{} on port {} ({})", app.name, app.port, app.timezone);
    println!("debug: {:?}", app.debug);

    // A single value, without a struct.
    let log_level = Config::get("LOG_LEVEL").unwrap_or_else(|| "info".into());
    println!("LOG_LEVEL = {log_level}");

    Ok(())
}
