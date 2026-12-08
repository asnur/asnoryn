//! Use a database directly, without the facade; the driver comes from `DB_*`.
//!
//! ENV_FILE=crates/asnoryn/examples/.env.example cargo run -p asnoryn --example database
//! DB_DRIVER=postgres DB_URL=postgres://postgres:secret@127.0.0.1:5432/postgres \
//!     cargo run -p asnoryn --example database

use asnoryn::config::Config;
use asnoryn::database::{self, DatabaseConfig, sqlx};

#[tokio::main]
async fn main() -> asnoryn::Result<()> {
    let config: DatabaseConfig = Config::load_prefixed("DB_")?;
    let db = database::connect(&config).await?;
    println!("driver: {}", db.name());

    db.ping().await?;

    // Queries go through the sqlx pool of the matching driver.
    let version = if let Some(pool) = db.postgres() {
        Some(sqlx::query_scalar::<_, String>("SELECT version()").fetch_one(pool).await)
    } else if let Some(pool) = db.mysql() {
        Some(sqlx::query_scalar::<_, String>("SELECT VERSION()").fetch_one(pool).await)
    } else {
        None
    };

    match version {
        Some(version) => {
            let version = version.map_err(|e| asnoryn::AsnorynError::Database(e.to_string()))?;
            println!("server version: {version}");
        }
        None => println!("noop driver: no queries to run"),
    }

    db.close().await;
    Ok(())
}
