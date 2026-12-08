//! Use a cache directly, without the facade; the driver comes from `CACHE_*`.
//!
//! ENV_FILE=crates/asnoryn/examples/.env.example cargo run -p asnoryn --example cache
//! CACHE_DRIVER=redis CACHE_URL=redis://127.0.0.1:6379 cargo run -p asnoryn --example cache

use std::time::Duration;

use asnoryn::cache::{self, Cache, CacheConfig};
use asnoryn::config::Config;

/// Services take the trait object, so any driver (or a test double) fits.
struct UserService {
    cache: Cache,
}

impl UserService {
    async fn find_name(&self, id: u64) -> asnoryn::Result<String> {
        let key = format!("user:{id}:name");

        if let Some(name) = self.cache.get(&key).await? {
            println!("cache hit  {key}");
            return Ok(name);
        }

        println!("cache miss {key}");
        let name = format!("user-{id}"); // pretend this came from the database
        self.cache
            .set(&key, &name, Some(Duration::from_secs(60)))
            .await?;
        Ok(name)
    }
}

#[tokio::main]
async fn main() -> asnoryn::Result<()> {
    let config: CacheConfig = Config::load_prefixed("CACHE_")?;
    let cache = cache::connect(&config).await?;
    println!("driver: {}", cache.name());

    let users = UserService { cache };
    users.find_name(1).await?; // miss
    users.find_name(1).await?; // hit, except with the noop driver

    users.cache.delete("user:1:name").await?;
    Ok(())
}
