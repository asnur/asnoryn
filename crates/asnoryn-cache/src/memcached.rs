use std::time::Duration;

use asnoryn_core::error::{AsnorynError, Result};
use async_memcached::{AsciiProtocol, Client, Error, Status};
use async_trait::async_trait;
use tokio::sync::{Mutex, MutexGuard};

use crate::{CacheStore, cache_error};

/// A single memcached connection, reopened on the next call once it closes.
pub struct MemcachedCache {
    url: String,
    client: Mutex<Client>,
}

impl MemcachedCache {
    pub async fn connect(url: &str) -> Result<Self> {
        let client = Client::new(url)
            .await
            .map_err(|e| AsnorynError::Cache(format!("Failed to connect to Memcached: {e}")))?;

        Ok(Self {
            url: url.to_string(),
            client: Mutex::new(client),
        })
    }

    async fn client(&self) -> Result<MutexGuard<'_, Client>> {
        let mut client = self.client.lock().await;
        if client.is_closed() {
            *client = Client::new(&self.url).await.map_err(cache_error)?;
        }
        Ok(client)
    }
}

#[async_trait]
impl CacheStore for MemcachedCache {
    fn name(&self) -> &'static str {
        "memcached"
    }

    async fn ping(&self) -> Result<()> {
        let mut client = self.client().await?;
        client.version().await.map(|_| ()).map_err(cache_error)
    }

    async fn get(&self, key: &str) -> Result<Option<String>> {
        let mut client = self.client().await?;
        let value = client.get(key).await.map_err(cache_error)?;
        value
            .and_then(|v| v.data)
            .map(|data| String::from_utf8(data).map_err(cache_error))
            .transpose()
    }

    async fn set(&self, key: &str, value: &str, ttl: Option<Duration>) -> Result<()> {
        let ttl = ttl.map(|ttl| ttl.as_secs() as i64);
        let mut client = self.client().await?;
        client.set(key, value, ttl, None).await.map_err(cache_error)
    }

    async fn delete(&self, key: &str) -> Result<()> {
        let mut client = self.client().await?;
        match client.delete(key).await {
            Ok(()) | Err(Error::Protocol(Status::NotFound)) => Ok(()),
            Err(e) => Err(cache_error(e)),
        }
    }
}
