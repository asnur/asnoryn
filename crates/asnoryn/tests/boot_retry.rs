use asnoryn::cache::{CacheConfig, Driver as CacheDriver};
use asnoryn::database::{DatabaseConfig, Driver as DatabaseDriver};
use asnoryn::prelude::*;

fn app(cache_driver: CacheDriver, cache_url: &str) -> Asnoryn {
    Asnoryn::new()
        .with_logging(Default::default())
        .with_database(DatabaseConfig {
            driver: DatabaseDriver::Noop,
            url: String::new(),
            max_connections: 1,
            min_connections: 0,
            acquire_timeout_secs: 1,
        })
        .with_cache(CacheConfig {
            driver: cache_driver,
            url: cache_url.to_string(),
        })
}

#[tokio::test]
async fn failed_boot_leaves_nothing_behind_and_can_be_retried() {
    let failed = app(CacheDriver::Redis, "not-a-url").boot().await;
    assert!(failed.is_err_and(|e| e.to_string().contains("Redis")));

    // The database connected before the cache failed, but is not published.
    assert!(DB::connection().is_err());
    assert!(Cache::store().is_err());

    app(CacheDriver::Noop, "").boot().await.unwrap();
    assert_eq!(DB::connection().unwrap().name(), "noop");
    assert_eq!(Cache::store().unwrap().name(), "noop");

    Asnoryn::shutdown().await;
}
