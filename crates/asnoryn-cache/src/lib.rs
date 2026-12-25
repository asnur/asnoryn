mod memcached;
mod noop;
mod redis;
mod typed;

use std::sync::Arc;
use std::time::Duration;

use asnoryn_core::error::{AsnorynError, Result};
use async_trait::async_trait;
use serde::Deserialize;

pub use crate::memcached::MemcachedCache;
pub use crate::noop::NoopCache;
pub use crate::redis::RedisCache;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Driver {
    Redis,
    Memcached,
    Noop,
}

/// Can be bound from env, e.g. `Config::load_prefixed::<CacheConfig>("CACHE_")`
/// reads `CACHE_DRIVER` and `CACHE_URL`.
///
/// URL format: `redis://127.0.0.1:6379` or `tcp://127.0.0.1:11211` (memcached).
#[derive(Clone, Deserialize)]
pub struct CacheConfig {
    pub driver: Driver,
    /// Not needed for the `noop` driver.
    #[serde(default)]
    pub url: String,
}

/// Hides `url`, which may carry the password.
impl std::fmt::Debug for CacheConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CacheConfig")
            .field("driver", &self.driver)
            .field("url", &"<redacted>")
            .finish()
    }
}

/// Implement this to add a custom cache driver.
#[async_trait]
pub trait CacheStore: Send + Sync {
    /// Driver name, e.g. `"redis"`.
    fn name(&self) -> &'static str;

    async fn ping(&self) -> Result<()>;

    async fn get(&self, key: &str) -> Result<Option<String>>;

    /// `ttl: None` keeps the value until it is deleted or evicted.
    async fn set(&self, key: &str, value: &str, ttl: Option<Duration>) -> Result<()>;

    /// Replace the time to live of an existing key; `false` if the key does not exist.
    /// Memcached counts whole seconds, so a fraction is rounded up there.
    ///
    /// The default returns an error, so custom drivers written before this method
    /// existed still compile.
    async fn expire(&self, _key: &str, _ttl: Duration) -> Result<bool> {
        Err(AsnorynError::Cache(format!(
            "the {} driver does not support expire",
            self.name()
        )))
    }

    /// Deleting a missing key is not an error.
    async fn delete(&self, key: &str) -> Result<()>;
}

pub type Cache = Arc<dyn CacheStore>;

pub async fn connect(config: &CacheConfig) -> Result<Cache> {
    Ok(match config.driver {
        Driver::Redis => Arc::new(RedisCache::connect(&config.url).await?),
        Driver::Memcached => Arc::new(MemcachedCache::connect(&config.url).await?),
        Driver::Noop => Arc::new(NoopCache),
    })
}

pub(crate) fn cache_error(e: impl std::fmt::Display) -> AsnorynError {
    AsnorynError::Cache(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(driver: Driver, url: &str) -> CacheConfig {
        CacheConfig {
            driver,
            url: url.to_string(),
        }
    }

    #[tokio::test]
    async fn connect_fails_with_invalid_url() {
        let result = connect(&config(Driver::Redis, "not-a-url")).await;
        assert!(result.is_err_and(|e| e.to_string().contains("Redis")));
    }

    #[test]
    fn debug_hides_url() {
        let debug = format!(
            "{:?}",
            config(Driver::Redis, "redis://:s3cret@127.0.0.1:6379")
        );
        assert!(!debug.contains("s3cret"), "{debug}");
    }

    #[tokio::test]
    async fn noop_never_stores() {
        let cache = connect(&config(Driver::Noop, "")).await.unwrap();
        assert_eq!(cache.name(), "noop");
        cache.ping().await.unwrap();

        cache.set("asnoryn:test", "hello", None).await.unwrap();
        assert_eq!(cache.get("asnoryn:test").await.unwrap(), None);
        let ttl = Duration::from_secs(1);
        assert!(!cache.expire("asnoryn:test", ttl).await.unwrap());
        cache.delete("asnoryn:test").await.unwrap();
    }

    async fn roundtrip(driver: Driver, url: &str, name: &str) {
        let cache = connect(&config(driver, url)).await.unwrap();
        assert_eq!(cache.name(), name);
        cache.ping().await.unwrap();

        cache
            .set("asnoryn:test", "hello", Some(Duration::from_secs(60)))
            .await
            .unwrap();
        assert_eq!(
            cache.get("asnoryn:test").await.unwrap().as_deref(),
            Some("hello")
        );

        cache.delete("asnoryn:test").await.unwrap();
        assert_eq!(cache.get("asnoryn:test").await.unwrap(), None);
        cache.delete("asnoryn:test").await.unwrap();

        let ttl = Duration::from_millis(500);
        assert!(!cache.expire("asnoryn:test", ttl).await.unwrap());
        cache.set("asnoryn:test", "hello", None).await.unwrap();
        assert!(cache.expire("asnoryn:test", ttl).await.unwrap());
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert_eq!(cache.get("asnoryn:test").await.unwrap(), None);
    }

    #[tokio::test]
    async fn redis_roundtrip_from_env() {
        if let Ok(url) = std::env::var("TEST_REDIS_URL") {
            roundtrip(Driver::Redis, &url, "redis").await;
        }
    }

    #[tokio::test]
    async fn memcached_roundtrip_from_env() {
        if let Ok(url) = std::env::var("TEST_MEMCACHED_URL") {
            roundtrip(Driver::Memcached, &url, "memcached").await;
        }
    }
}
