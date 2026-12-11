use std::collections::HashMap;
use std::result::Result; // the prelude's `Result` is asnoryn's one-argument alias
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use asnoryn::cache::{Cache as CacheHandle, CacheStore};
use asnoryn::prelude::*;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

#[derive(Default)]
struct Memory(Mutex<HashMap<String, String>>);

impl Memory {
    fn keys(&self) -> Vec<String> {
        let mut keys: Vec<_> = self.0.lock().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    }
}

#[async_trait]
impl CacheStore for Memory {
    fn name(&self) -> &'static str {
        "memory"
    }

    async fn ping(&self) -> asnoryn::Result<()> {
        Ok(())
    }

    async fn get(&self, key: &str) -> asnoryn::Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }

    async fn set(&self, key: &str, value: &str, _ttl: Option<Duration>) -> asnoryn::Result<()> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }

    async fn delete(&self, key: &str) -> asnoryn::Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Topic {
    id: u64,
    name: String,
}

#[derive(Debug, PartialEq)]
enum AppError {
    NotFound,
    Repository(String),
}

impl From<std::num::ParseIntError> for AppError {
    fn from(e: std::num::ParseIntError) -> Self {
        Self::Repository(e.to_string())
    }
}

// ---- a free function, cached in a static store ----

static STORE: LazyLock<Memory> = LazyLock::new(Memory::default);
static LOADS: AtomicUsize = AtomicUsize::new(0);

#[remember(key = "topic:{id}", ttl = 60, store = STORE)]
async fn find_topic(id: u64) -> Result<Topic, AppError> {
    LOADS.fetch_add(1, Ordering::SeqCst);
    if id == 0 {
        return Err(AppError::NotFound);
    }
    let parsed: u64 = "42".parse()?; // `?` converts into the function's error type
    Ok(Topic { id, name: format!("topic-{parsed}") })
}

#[tokio::test]
async fn remember_on_a_function_loads_once_and_skips_errors() {
    let first = find_topic(1).await;
    let second = find_topic(1).await;
    assert_eq!(first, second);
    assert_eq!(first, Ok(Topic { id: 1, name: "topic-42".into() }));

    assert_eq!(find_topic(0).await, Err(AppError::NotFound));
    assert_eq!(find_topic(0).await, Err(AppError::NotFound));

    assert_eq!(LOADS.load(Ordering::SeqCst), 3); // 1 for id 1, 2 for the uncached error
    assert_eq!(STORE.keys(), ["topic:1"]);
}

// ---- `#[async_trait]` usecase with `#[instrument]`, like rust-archetype ----

#[async_trait]
trait TopicUsecase: Send + Sync {
    async fn get(&self, id: u64) -> Result<Topic, AppError>;
    async fn update(&self, id: u64, name: String) -> Result<Topic, AppError>;
}

struct UcTopic {
    cache: CacheHandle,
    loads: AtomicUsize,
}

#[async_trait]
impl TopicUsecase for UcTopic {
    #[remember(key = "topic:{id}", ttl = Duration::from_secs(30), store = self.cache)]
    #[tracing::instrument(name = "usecase.topic.Get", skip_all, fields(topic_id = id))]
    async fn get(&self, id: u64) -> Result<Topic, AppError> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        Ok(Topic { id, name: "rust".into() })
    }

    #[forget(key = "topic:{id}", key = "topics", store = self.cache)]
    async fn update(&self, id: u64, name: String) -> Result<Topic, AppError> {
        if name.is_empty() {
            return Err(AppError::Repository("empty name".into()));
        }
        Ok(Topic { id, name })
    }
}

#[tokio::test]
async fn async_trait_methods_remember_and_forget() {
    let memory = Arc::new(Memory::default());
    let uc = Arc::new(UcTopic {
        cache: memory.clone(),
        loads: AtomicUsize::new(0),
    });
    let usecase: Arc<dyn TopicUsecase> = uc.clone();
    memory.set("topics", "[]", None).await.unwrap();

    usecase.get(1).await.unwrap();
    usecase.get(1).await.unwrap();
    assert_eq!(memory.keys(), ["topic:1", "topics"]);

    // A failed update keeps the cache.
    assert!(usecase.update(1, String::new()).await.is_err());
    assert_eq!(memory.keys(), ["topic:1", "topics"]);

    // A successful one deletes every listed key, so the next get loads again.
    usecase.update(1, "go".into()).await.unwrap();
    assert!(memory.keys().is_empty());
    usecase.get(1).await.unwrap();

    assert_eq!(uc.loads.load(Ordering::SeqCst), 2);
}

// ---- the facade, never booted in this test binary ----

static FACADE_LOADS: AtomicUsize = AtomicUsize::new(0);

#[remember(key = format!("count:{}", 1))]
async fn count() -> Result<usize, String> {
    Ok(FACADE_LOADS.fetch_add(1, Ordering::SeqCst))
}

#[forget(key = "count:1")]
async fn reset() -> Result<(), String> {
    Ok(())
}

#[tokio::test]
async fn facade_without_cache_falls_back_to_the_function() {
    assert_eq!(count().await, Ok(0));
    assert_eq!(count().await, Ok(1));
    assert_eq!(reset().await, Ok(()));
}
