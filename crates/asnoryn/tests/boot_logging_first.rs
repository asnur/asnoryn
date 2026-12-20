use asnoryn::cache::{CacheConfig, Driver};
use asnoryn::prelude::*;

fn cache_app() -> Asnoryn {
    Asnoryn::new().with_cache(CacheConfig {
        driver: Driver::Noop,
        url: String::new(),
    })
}

#[tokio::test]
async fn logging_can_be_booted_before_the_other_components() {
    let logging = || Asnoryn::new().with_logging(Default::default());
    logging().boot().await.unwrap();

    // The logger of a finished boot is not silently kept for another config.
    assert!(
        logging()
            .boot()
            .await
            .is_err_and(|e| matches!(e, AsnorynError::Logging(_)))
    );

    cache_app().boot().await.unwrap();
    assert_eq!(Cache::store().unwrap().name(), "noop");
    assert!(
        cache_app()
            .boot()
            .await
            .is_err_and(|e| e.to_string().contains("already booted"))
    );
}
