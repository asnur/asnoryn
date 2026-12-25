use std::time::{Duration, SystemTime, UNIX_EPOCH};

use asnoryn_core::error::{AsnorynError, Result};
use async_memcached::{AsciiProtocol, Client, Error, MetaProtocol, Status};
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
        let ttl = ttl.map(exptime);
        let mut client = self.client().await?;
        client.set(key, value, ttl, None).await.map_err(cache_error)
    }

    async fn expire(&self, key: &str, ttl: Duration) -> Result<bool> {
        let set_ttl = format!("T{}", exptime(ttl));
        let mut client = self.client().await?;
        // `t` returns the remaining TTL: without a returned flag the client reports a
        // hit as `None`, the same as a miss.
        client
            .meta_get(key, false, None, Some(&[&set_ttl, "t"]))
            .await
            .map(|hit| hit.is_some())
            .map_err(cache_error)
    }

    async fn delete(&self, key: &str) -> Result<()> {
        let mut client = self.client().await?;
        match client.delete(key).await {
            Ok(()) | Err(Error::Protocol(Status::NotFound)) => Ok(()),
            Err(e) => Err(cache_error(e)),
        }
    }
}

/// Memcached counts whole seconds, reads 0 as "never expires" and anything over 30
/// days as a unix timestamp.
fn exptime(ttl: Duration) -> i64 {
    const MAX_RELATIVE: u64 = 30 * 24 * 60 * 60;

    let round_up = u64::from(ttl.subsec_nanos() > 0);
    let mut seconds = ttl.as_secs().saturating_add(round_up).max(1);
    if seconds > MAX_RELATIVE {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        seconds = seconds.saturating_add(now.as_secs());
    }
    i64::try_from(seconds).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exptime_never_becomes_no_expiry_or_a_past_timestamp() {
        const DAY: u64 = 24 * 60 * 60;

        assert_eq!(exptime(Duration::ZERO), 1);
        assert_eq!(exptime(Duration::from_millis(500)), 1);
        assert_eq!(exptime(Duration::from_millis(1500)), 2);
        assert_eq!(exptime(Duration::from_secs(60)), 60);
        assert_eq!(exptime(Duration::from_secs(30 * DAY)), 30 * DAY as i64);

        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let expected = (now.as_secs() + 31 * DAY) as i64;
        let actual = exptime(Duration::from_secs(31 * DAY));
        assert!((expected..=expected + 5).contains(&actual), "{actual}");
    }
}
