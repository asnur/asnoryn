use asnoryn::cache::{CacheConfig, Driver as CacheDriver};
use asnoryn::database::{DatabaseConfig, Driver as DatabaseDriver};
use asnoryn::prelude::*;

fn noop_app() -> Asnoryn {
    Asnoryn::new()
        .with_database(DatabaseConfig {
            driver: DatabaseDriver::Noop,
            url: String::new(),
            max_connections: 1,
            min_connections: 0,
            acquire_timeout_secs: 1,
        })
        .with_cache(CacheConfig {
            driver: CacheDriver::Noop,
            url: String::new(),
        })
}

#[tokio::test]
async fn facades_reach_booted_components() {
    noop_app().boot().await.unwrap();

    assert_eq!(DB::connection().unwrap().name(), "noop");
    DB::ping().await.unwrap();
    assert!(DB::postgres().is_err_and(|e| e.to_string().contains("driver is noop")));

    assert_eq!(Cache::store().unwrap().name(), "noop");
    Cache::set("key", "value", None).await.unwrap();
    assert_eq!(Cache::get("key").await.unwrap(), None);
    Cache::set_json("key", &vec![1, 2], None).await.unwrap();
    assert_eq!(Cache::get_json::<Vec<u8>>("key").await.unwrap(), None);
    let remembered = Cache::remember("key", None, || async { Ok::<_, String>(7) }).await;
    assert_eq!(remembered, Ok(7));

    Log::info("works without a logger too");

    assert!(noop_app().boot().await.is_err_and(|e| e.to_string().contains("already booted")));
    Asnoryn::shutdown().await;
}
