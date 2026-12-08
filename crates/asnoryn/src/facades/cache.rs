use std::time::Duration;

use asnoryn_cache::CacheStore;
use asnoryn_core::error::Result;

use super::not_booted;
use crate::app::CACHE;

/// `Cache::get("key").await?`
pub struct Cache;

impl Cache {
    /// The underlying store, e.g. to pass it into your own services.
    pub fn store() -> Result<&'static dyn CacheStore> {
        CACHE
            .get()
            .map(|cache| cache.as_ref())
            .ok_or_else(|| not_booted("Cache"))
    }

    pub async fn ping() -> Result<()> {
        Self::store()?.ping().await
    }

    pub async fn get(key: &str) -> Result<Option<String>> {
        Self::store()?.get(key).await
    }

    /// `ttl: None` keeps the value until it is deleted or evicted.
    pub async fn set(key: &str, value: &str, ttl: Option<Duration>) -> Result<()> {
        Self::store()?.set(key, value, ttl).await
    }

    pub async fn delete(key: &str) -> Result<()> {
        Self::store()?.delete(key).await
    }
}
