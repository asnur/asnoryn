//! Boot everything once, then reach it anywhere through the facades.
//!
//! ENV_FILE=crates/asnoryn/examples/.env.example cargo run -p asnoryn --example facades

use std::time::Duration;

use asnoryn::database::sqlx;
use asnoryn::prelude::*;

#[tokio::main]
async fn main() -> asnoryn::Result<()> {
    // Reads LOG_*, DB_* and CACHE_*; fails if DB_DRIVER or CACHE_DRIVER is missing.
    Asnoryn::from_env()?.boot().await?;

    // Pick components yourself instead:
    // Asnoryn::new()
    //     .with_logging(Config::load_prefixed("LOG_")?)
    //     .with_cache(Config::load_prefixed("CACHE_")?)
    //     .boot()
    //     .await?;

    Log::info("app booted");

    let greeting = cached_greeting().await?;
    Log::info(format!("greeting: {greeting}"));

    report_database().await?;

    Asnoryn::shutdown().await;
    Ok(())
}

/// No cache handle passed in: the facade finds the booted one.
async fn cached_greeting() -> asnoryn::Result<String> {
    if let Some(value) = Cache::get("greeting").await? {
        return Ok(value);
    }

    let value = "hello from asnoryn".to_string();
    Cache::set("greeting", &value, Some(Duration::from_secs(300))).await?;
    Ok(value)
}

async fn report_database() -> asnoryn::Result<()> {
    DB::ping().await?;

    match DB::postgres() {
        Ok(pool) => {
            let now: String = sqlx::query_scalar("SELECT now()::text")
                .fetch_one(pool)
                .await
                .map_err(|e| AsnorynError::Database(e.to_string()))?;
            Log::info(format!("postgres time: {now}"));
        }
        Err(e) => Log::warn(format!("skipping query: {e}")),
    }

    Ok(())
}
