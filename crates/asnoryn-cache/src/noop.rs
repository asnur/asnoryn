use std::time::Duration;

use asnoryn_core::error::Result;
use async_trait::async_trait;

use crate::CacheStore;

/// Stores nothing: `get` always misses. Useful to disable caching or in tests.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopCache;

#[async_trait]
impl CacheStore for NoopCache {
    fn name(&self) -> &'static str {
        "noop"
    }

    async fn ping(&self) -> Result<()> {
        Ok(())
    }

    async fn get(&self, _key: &str) -> Result<Option<String>> {
        Ok(None)
    }

    async fn set(&self, _key: &str, _value: &str, _ttl: Option<Duration>) -> Result<()> {
        Ok(())
    }

    async fn expire(&self, _key: &str, _ttl: Duration) -> Result<bool> {
        Ok(false)
    }

    async fn delete(&self, _key: &str) -> Result<()> {
        Ok(())
    }
}
