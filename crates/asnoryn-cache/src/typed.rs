//! Typed values on top of the string store: any `serde` type, stored as JSON.
//!
//! These work on every driver, including custom ones, because they only use
//! `get` and `set` of [`CacheStore`].

use std::future::Future;
use std::time::Duration;

use asnoryn_core::error::{AsnorynError, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::CacheStore;

impl dyn CacheStore {
    /// `None` on a miss; an error if the stored value is not valid JSON for `T`,
    /// e.g. after the struct changed shape.
    pub async fn get_json<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let Some(raw) = self.get(key).await? else {
            return Ok(None);
        };

        serde_json::from_str(&raw)
            .map(Some)
            .map_err(|e| AsnorynError::Cache(format!("Invalid cached value for {key}: {e}")))
    }

    /// `ttl: None` keeps the value until it is deleted or evicted.
    pub async fn set_json<T: Serialize + ?Sized>(
        &self,
        key: &str,
        value: &T,
        ttl: Option<Duration>,
    ) -> Result<()> {
        let raw = serde_json::to_string(value)
            .map_err(|e| AsnorynError::Cache(format!("Failed to serialize value for {key}: {e}")))?;
        self.set(key, &raw, ttl).await
    }

    /// Cache-aside: returns the cached value, or runs `load`, caches what it
    /// returns and returns it.
    ///
    /// The cache never breaks the request: if reading or writing fails (server
    /// down, a value in an old shape), it is logged and `load` is used instead.
    /// An error from `load` is returned as-is and nothing is cached.
    pub async fn remember<T, E, F, Fut>(
        &self,
        key: &str,
        ttl: Option<Duration>,
        load: F,
    ) -> std::result::Result<T, E>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce() -> Fut,
        Fut: Future<Output = std::result::Result<T, E>>,
    {
        match self.get_json(key).await {
            Ok(Some(value)) => return Ok(value),
            Ok(None) => {}
            Err(e) => tracing::warn!(key, "cache read failed, loading instead: {e}"),
        }

        let value = load().await?;
        if let Err(e) = self.set_json(key, &value, ttl).await {
            tracing::warn!(key, "cache write failed: {e}");
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use serde::Deserialize;

    use super::*;

    /// In-memory store; `broken` makes every call fail, like a server that is down.
    #[derive(Default)]
    struct Memory {
        values: Mutex<HashMap<String, String>>,
        broken: bool,
    }

    impl Memory {
        fn check(&self) -> Result<()> {
            match self.broken {
                true => Err(AsnorynError::Cache("connection refused".into())),
                false => Ok(()),
            }
        }
    }

    #[async_trait]
    impl CacheStore for Memory {
        fn name(&self) -> &'static str {
            "memory"
        }

        async fn ping(&self) -> Result<()> {
            self.check()
        }

        async fn get(&self, key: &str) -> Result<Option<String>> {
            self.check()?;
            Ok(self.values.lock().unwrap().get(key).cloned())
        }

        async fn set(&self, key: &str, value: &str, _ttl: Option<Duration>) -> Result<()> {
            self.check()?;
            self.values.lock().unwrap().insert(key.into(), value.into());
            Ok(())
        }

        async fn delete(&self, key: &str) -> Result<()> {
            self.check()?;
            self.values.lock().unwrap().remove(key);
            Ok(())
        }
    }

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    struct Topic {
        id: u64,
        name: String,
        tags: Vec<String>,
    }

    fn topic() -> Topic {
        Topic { id: 1, name: "rust".into(), tags: vec!["lang".into()] }
    }

    #[tokio::test]
    async fn struct_roundtrip() {
        let cache: &dyn CacheStore = &Memory::default();

        assert_eq!(cache.get_json::<Topic>("topic:1").await.unwrap(), None);
        cache.set_json("topic:1", &topic(), None).await.unwrap();
        assert_eq!(cache.get_json::<Topic>("topic:1").await.unwrap(), Some(topic()));

        // Stored as plain JSON, so other services can read it too.
        assert_eq!(
            cache.get("topic:1").await.unwrap().unwrap(),
            r#"{"id":1,"name":"rust","tags":["lang"]}"#
        );
    }

    #[tokio::test]
    async fn value_in_another_shape_is_an_error() {
        let cache: &dyn CacheStore = &Memory::default();
        cache.set("topic:1", r#"{"id":"not a number"}"#, None).await.unwrap();

        let err = cache.get_json::<Topic>("topic:1").await.unwrap_err();
        assert!(err.to_string().contains("Invalid cached value for topic:1"), "{err}");
    }

    #[tokio::test]
    async fn expire_is_an_error_for_a_driver_without_it() {
        let cache: &dyn CacheStore = &Memory::default();

        let err = cache
            .expire("topic:1", Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("memory driver"), "{err}");
    }

    #[tokio::test]
    async fn remember_loads_once_then_hits() {
        let cache: &dyn CacheStore = &Memory::default();
        let loads = AtomicUsize::new(0);
        let load = || async {
            loads.fetch_add(1, Ordering::SeqCst);
            Ok::<_, String>(topic())
        };

        assert_eq!(cache.remember("topic:1", None, load).await, Ok(topic()));
        assert_eq!(cache.remember("topic:1", None, load).await, Ok(topic()));
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn remember_does_not_cache_errors() {
        let cache: &dyn CacheStore = &Memory::default();

        let failed = cache
            .remember("topic:1", None, || async { Err::<Topic, _>("not found") })
            .await;
        assert_eq!(failed, Err("not found"));
        assert_eq!(cache.get("topic:1").await.unwrap(), None);
    }

    #[tokio::test]
    async fn remember_falls_back_to_load_when_cache_is_down() {
        let cache: &dyn CacheStore = &Memory { broken: true, ..Default::default() };

        let value = cache
            .remember("topic:1", None, || async { Ok::<_, String>(topic()) })
            .await;
        assert_eq!(value, Ok(topic()));
    }
}
