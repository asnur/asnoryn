//! Its own test binary on purpose. `tracing` caches whether a span is enabled per
//! callsite, and the unit tests hit `RequestIdLayer` without any subscriber: when one
//! of them reaches the `request` span first, it can cache it as disabled while this
//! test's subscriber is being installed, and the log loses `request_id`. Here every
//! test installs its subscriber before touching the layer.

use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use asnoryn_http::middleware::RequestIdLayer;
use http::{Request, Response};
use tower::{ServiceBuilder, ServiceExt, service_fn};

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Logs without knowing the request id, like a service called by a handler.
async fn nested_work() {
    tracing::info!("nested work done");
}

#[tokio::test]
async fn logs_inside_request_carry_request_id() {
    let logs = Captured::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let service = service_fn(|_req: Request<()>| async {
        nested_work().await;
        Ok::<_, Infallible>(Response::new(String::new()))
    });
    ServiceBuilder::new()
        .layer(RequestIdLayer::new())
        .service(service)
        .oneshot(
            Request::builder()
                .header("x-request-id", "abc-123")
                .body(())
                .unwrap(),
        )
        .await
        .unwrap();

    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("nested work done"), "{logs}");
    assert!(logs.contains("request_id=\"abc-123\""), "{logs}");
}
