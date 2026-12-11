use asnoryn::prelude::*;

#[tokio::test]
async fn facades_fail_before_boot() {
    assert!(DB::connection().is_err_and(|e| e.to_string().contains("Database is not available")));
    assert!(Cache::get("key").await.is_err_and(|e| e.to_string().contains("Cache is not available")));
}

#[tokio::test]
async fn remember_falls_back_to_load_before_boot() {
    let value = Cache::remember("key", None, || async { Ok::<_, String>(vec![1, 2]) }).await;
    assert_eq!(value, Ok(vec![1, 2]));
}
