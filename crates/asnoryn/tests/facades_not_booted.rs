use asnoryn::prelude::*;

#[tokio::test]
async fn facades_fail_before_boot() {
    assert!(DB::connection().is_err_and(|e| e.to_string().contains("Database is not available")));
    assert!(Cache::get("key").await.is_err_and(|e| e.to_string().contains("Cache is not available")));
}
