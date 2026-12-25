use asnoryn::cache::{CacheConfig, Driver as CacheDriver};
use asnoryn::database::{DatabaseConfig, Driver as DatabaseDriver};
use asnoryn::prelude::*;

fn app(cache_driver: CacheDriver, cache_url: &str) -> Asnoryn {
    Asnoryn::new()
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
async fn failed_or_cancelled_boot_leaves_nothing_behind_and_can_be_retried() {
    let failed = app(CacheDriver::Redis, "not-a-url").boot().await;
    assert!(failed.is_err_and(|e| e.to_string().contains("Redis")));

    // The database connected before the cache failed, but is not published.
    assert!(DB::connection().is_err());
    assert!(Cache::store().is_err());
    // That attempt had no logging, so a retry that enables it must still install it.
    assert!(!tracing::dispatcher::has_been_set());

    // A server that accepts and never answers; the boot is dropped while it waits,
    // like `tokio::time::timeout` does.
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("redis://{}", server.local_addr().unwrap());
    tokio::select! {
        result = app(CacheDriver::Redis, &url).with_logging(Default::default()).boot() => panic!("boot finished: {result:?}"),
        accepted = server.accept() => { accepted.unwrap(); }
    }
    assert!(DB::connection().is_err());

    assert!(tracing::dispatcher::has_been_set());

    // The logger is already installed, which must not fail the retry.
    app(CacheDriver::Noop, "")
        .with_logging(Default::default())
        .boot()
        .await
        .unwrap();
    assert_eq!(DB::connection().unwrap().name(), "noop");
    assert_eq!(Cache::store().unwrap().name(), "noop");

    Asnoryn::shutdown().await;
}
