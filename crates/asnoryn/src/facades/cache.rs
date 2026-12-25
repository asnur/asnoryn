use std::future::Future;
use std::time::Duration;

use asnoryn_cache::CacheStore;
use asnoryn_core::error::Result;
use serde::Serialize;
use serde::de::DeserializeOwned;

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

    /// Replace the time to live of an existing key; `false` if the key does not exist.
    pub async fn expire(key: &str, ttl: Duration) -> Result<bool> {
        Self::store()?.expire(key, ttl).await
    }

    pub async fn delete(key: &str) -> Result<()> {
        Self::store()?.delete(key).await
    }

    /// Any `serde` type, stored as JSON: `Cache::get_json::<Topic>("topic:1").await?`
    pub async fn get_json<T: DeserializeOwned>(key: &str) -> Result<Option<T>> {
        Self::store()?.get_json(key).await
    }

    /// `ttl: None` keeps the value until it is deleted or evicted.
    pub async fn set_json<T: Serialize + ?Sized>(
        key: &str,
        value: &T,
        ttl: Option<Duration>,
    ) -> Result<()> {
        Self::store()?.set_json(key, value, ttl).await
    }

    /// Cache-aside: the cached value, or the result of `load`, which is then cached.
    /// Cache failures, including a cache that was not booted, are logged and fall
    /// back to `load`, so the cache never breaks a request.
    pub async fn remember<T, E, F, Fut>(
        key: &str,
        ttl: Option<Duration>,
        load: F,
    ) -> std::result::Result<T, E>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce() -> Fut,
        Fut: Future<Output = std::result::Result<T, E>>,
    {
        match Self::store() {
            Ok(store) => store.remember(key, ttl, load).await,
            Err(e) => {
                tracing::warn!(key, "{e}");
                load().await
            }
        }
    }
}
