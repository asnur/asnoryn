use std::time::Duration;

use asnoryn_core::error::{AsnorynError, Result};
use async_trait::async_trait;
use redis::AsyncCommands;
use redis::aio::ConnectionManager;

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
            Some(ttl) => conn.set_ex::<_, _, ()>(key, value, ttl.as_secs()).await,
            None => conn.set::<_, _, ()>(key, value).await,
        }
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
