//! Use a cache directly, without the facade; the driver comes from `CACHE_*`.
//! Structs are stored as JSON with `get_json` / `set_json` / `remember`.
//!
//! ENV_FILE=crates/asnoryn/examples/.env.example cargo run -p asnoryn --example cache
//! CACHE_DRIVER=redis CACHE_URL=redis://127.0.0.1:6379 cargo run -p asnoryn --example cache

use std::time::Duration;

use asnoryn::cache::{self, Cache, CacheConfig};
use asnoryn::config::Config;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
struct User {
    id: u64,
    name: String,
    roles: Vec<String>,
}

/// Services take the trait object, so any driver (or a test double) fits.
struct UserService {
    cache: Cache,
}

impl UserService {
    /// Cache-aside in one call: the closure runs only on a miss.
    async fn find(&self, id: u64) -> Result<User, String> {
        let key = format!("user:{id}");
        let ttl = Some(Duration::from_secs(60));

        self.cache
            .remember(&key, ttl, || async {
                println!("cache miss {key}, loading from the database");
                Ok(User { id, name: format!("user-{id}"), roles: vec!["admin".into()] })
            })
            .await
    }
}

#[tokio::main]
async fn main() -> asnoryn::Result<()> {
    let config: CacheConfig = Config::load_prefixed("CACHE_")?;
    let cache = cache::connect(&config).await?;
    println!("driver: {}", cache.name());

    let users = UserService { cache };
    println!("{:?}", users.find(1).await); // miss
    println!("{:?}", users.find(1).await); // hit, except with the noop driver

    // Or step by step:
    let user = User { id: 2, name: "asnur".into(), roles: vec![] };
    users.cache.set_json("user:2", &user, None).await?;
    let cached: Option<User> = users.cache.get_json("user:2").await?;
    println!("{cached:?}");

    users.cache.delete("user:1").await?;
    users.cache.delete("user:2").await?;
    Ok(())
}
