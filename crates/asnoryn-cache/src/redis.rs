use std::time::Duration;

use asnoryn_core::error::{AsnorynError, Result};
use async_trait::async_trait;
use redis::aio::ConnectionManager;
use redis::{AsyncCommands, SetExpiry, SetOptions};

use crate::{CacheStore, cache_error};

/// Reconnects automatically.
#[derive(Clone)]
pub struct RedisCache {
    conn: ConnectionManager,
}

impl RedisCache {
    pub async fn connect(url: &str) -> Result<Self> {
        let connect = async {
            let client = redis::Client::open(url)?;
            client.get_connection_manager().await
        };

        let conn = connect
            .await
            .map_err(|e| AsnorynError::Cache(format!("Failed to connect to Redis: {e}")))?;
        Ok(Self { conn })
    }
}

#[async_trait]
impl CacheStore for RedisCache {
    fn name(&self) -> &'static str {
        "redis"
    }

    async fn ping(&self) -> Result<()> {
        redis::cmd("PING")
            .query_async::<String>(&mut self.conn.clone())
            .await
            .map(|_| ())
            .map_err(cache_error)
    }

    async fn get(&self, key: &str) -> Result<Option<String>> {
        self.conn
            .clone()
            .get::<_, Option<String>>(key)
            .await
            .map_err(cache_error)
    }

    async fn set(&self, key: &str, value: &str, ttl: Option<Duration>) -> Result<()> {
        let mut conn = self.conn.clone();
        match ttl {
            // One command, so a lost connection cannot leave the key without its TTL.
            // Milliseconds, so a TTL under 1s is not rounded to 0, which Redis rejects.
            Some(ttl) => {
                let options = SetOptions::default().with_expiration(SetExpiry::PX(ttl_millis(ttl)));
                conn.set_options::<_, _, ()>(key, value, options).await
            }
            None => conn.set::<_, _, ()>(key, value).await,
        }
        .map_err(cache_error)
    }

    async fn expire(&self, key: &str, ttl: Duration) -> Result<bool> {
        let ttl = i64::try_from(ttl_millis(ttl)).unwrap_or(i64::MAX);
        self.conn
            .clone()
            .pexpire::<_, bool>(key, ttl)
            .await
            .map_err(cache_error)
    }

    async fn delete(&self, key: &str) -> Result<()> {
        self.conn
            .clone()
            .del::<_, ()>(key)
            .await
            .map_err(cache_error)
    }
}

/// At least 1ms: Redis rejects an expire time of 0.
fn ttl_millis(ttl: Duration) -> u64 {
    u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ttl_under_a_second_is_kept() {
        assert_eq!(ttl_millis(Duration::from_millis(500)), 500);
        assert_eq!(ttl_millis(Duration::from_secs(60)), 60_000);
        assert_eq!(ttl_millis(Duration::ZERO), 1);
    }
}
