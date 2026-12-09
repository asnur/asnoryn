use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Instant;

use http::{Request, Response};
use pin_project_lite::pin_project;
use tower_layer::Layer;
use tower_service::Service;
use tracing::Span;
use tracing::field::Empty;

/// Opens one `http.request` span per request, named `"{METHOD} {route}"` in the trace
/// backend (e.g. `GET /topics/{id}`), with OpenTelemetry HTTP semantic convention
/// fields, and logs `request finished` with `status` and `latency_ms`. 5xx responses
/// are logged at `ERROR` and mark the span as failed.
///
/// With the `otel` feature the span joins the caller's trace from the `traceparent`
/// header, and `trace_id` is added to every log of the request. Spans are only exported
/// when the logger was set up with `asnoryn_logging::init_with_tracing`.
///
/// Make it the outermost layer. `RequestIdLayer` and `RequireUserIdLayer` inside it
/// then put `request_id` and `user_id` on this span instead of opening their own:
///
/// ```ignore
/// let app = Router::new()
///     .route("/topics/{id}", get(show))
///     .layer(RequestIdLayer::new())
///     .layer(HttpTraceLayer::new()); // added last = runs first
/// ```
///
/// In axum, the route template comes from `MatchedPath`, which exists only for layers
/// added with `Router::layer` / `route_layer`. Without it the span is named after the
/// method alone, so raw paths with ids do not create one span name per id.
#[derive(Debug, Clone, Default)]
pub struct HttpTraceLayer {
    _private: (),
}

impl HttpTraceLayer {
    pub fn new() -> Self {
        Self::default()
    }
}

impl<S> Layer<S> for HttpTraceLayer {
    type Service = HttpTraceService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        HttpTraceService { inner }
    }
}

#[derive(Debug, Clone)]
pub struct HttpTraceService<S> {
    inner: S,
}

impl<S, ReqBody, ResBody> Service<Request<ReqBody>> for HttpTraceService<S>
where
    S: Service<Request<ReqBody>, Response = Response<ResBody>>,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = TraceFuture<S::Future>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request<ReqBody>) -> Self::Future {
        let span = make_span(&req);
        let start = Instant::now();
        let inner = span.in_scope(|| self.inner.call(req));

        TraceFuture { inner, span, start }
    }
}

pin_project! {
    pub struct TraceFuture<F> {
        #[pin]
        inner: F,
        span: Span,
        start: Instant,
    }
}

impl<F, B, E> Future for TraceFuture<F>
where
    F: Future<Output = Result<Response<B>, E>>,
{
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        let _entered = this.span.enter();
        let result = ready!(this.inner.poll(cx));
        let latency_ms = u64::try_from(this.start.elapsed().as_millis()).unwrap_or(u64::MAX);

        match &result {
            Ok(response) => {
                let status = response.status().as_u16();
                this.span.record("http.response.status_code", status);
                if response.status().is_server_error() {
                    this.span.record("otel.status_code", "ERROR");
                    tracing::error!(status, latency_ms, "request finished");
                } else {
                    tracing::info!(status, latency_ms, "request finished");
                }
            }
            Err(_) => {
                this.span.record("otel.status_code", "ERROR");
                tracing::error!(latency_ms, "request failed");
            }
        }

        Poll::Ready(result)
    }
}

fn make_span<B>(req: &Request<B>) -> Span {
    let method = req.method();
    let route = route(req);
    let name = match route {
        Some(route) => format!("{method} {route}"),
        None => method.to_string(),
    };

    let span = tracing::info_span!(
        "http.request",
        otel.name = name,
        otel.kind = "server",
        otel.status_code = Empty,
        http.request.method = %method,
        http.route = route,
        url.path = req.uri().path(),
        http.response.status_code = Empty,
        trace_id = Empty,
        request_id = Empty,
        user_id = Empty,
    );

    #[cfg(feature = "otel")]
    join_remote_trace(&span, req.headers());

    span
}

#[cfg(feature = "axum")]
fn route<B>(req: &Request<B>) -> Option<&str> {
    req.extensions()
        .get::<axum::extract::MatchedPath>()
        .map(|path| path.as_str())
}

#[cfg(not(feature = "axum"))]
fn route<B>(_req: &Request<B>) -> Option<&str> {
    None
}

/// Continue the caller's trace when it sent `traceparent`, and put the trace id in logs.
#[cfg(feature = "otel")]
fn join_remote_trace(span: &Span, headers: &http::HeaderMap) {
    use opentelemetry::trace::{TraceContextExt, TraceId};
    use opentelemetry_http::HeaderExtractor;
    use tracing_opentelemetry::OpenTelemetrySpanExt;

    let parent =
        opentelemetry::global::get_text_map_propagator(|p| p.extract(&HeaderExtractor(headers)));
    // Fails only when no OpenTelemetry layer is installed; the span then stays local.
    let _ = span.set_parent(parent);

    let trace_id = span.context().span().span_context().trace_id();
    if trace_id != TraceId::INVALID {
        span.record("trace_id", trace_id.to_string());
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::sync::{Arc, Mutex};

    use http::StatusCode;
    use serde_json::Value;
    use tower::{ServiceBuilder, ServiceExt, service_fn};
    use tracing_subscriber::layer::SubscriberExt;

    use super::*;
    use crate::middleware::{RequestIdLayer, RequireUserIdLayer};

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

    impl Captured {
        /// Every JSON log line written so far.
        fn lines(&self) -> Vec<Value> {
            String::from_utf8(self.0.lock().unwrap().clone())
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }
    }

    /// Captures JSON logs on this thread until the guard is dropped.
    fn json_logs() -> (Captured, tracing::subscriber::DefaultGuard) {
        let logs = Captured::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .json()
                .flatten_event(true)
                .with_span_list(true)
                .with_writer(move || writer.clone()),
        );
        (logs, tracing::subscriber::set_default(subscriber))
    }

    async fn handler(req: Request<()>) -> Result<Response<Vec<u8>>, Infallible> {
        tracing::info!("handling");
        let status = match req.uri().path() {
            "/boom" => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::OK,
        };
        let mut response = Response::new(Vec::new());
        *response.status_mut() = status;
        Ok(response)
    }

    #[tokio::test]
    async fn logs_finished_request_with_status_and_latency() {
        let (logs, _guard) = json_logs();

        ServiceBuilder::new()
            .layer(HttpTraceLayer::new())
            .service(service_fn(handler))
            .oneshot(Request::get("/boom").body(()).unwrap())
            .await
            .unwrap();

        let finished = logs.lines().pop().unwrap();
        assert_eq!(finished["message"], "request finished");
        assert_eq!(finished["level"], "ERROR");
        assert_eq!(finished["status"], 500);
        assert!(finished["latency_ms"].is_u64());

        let span = &finished["spans"][0];
        assert_eq!(span["name"], "http.request");
        assert_eq!(span["http.request.method"], "GET");
        assert_eq!(span["url.path"], "/boom");
    }

    #[tokio::test]
    async fn request_and_user_id_go_on_the_http_span() {
        let (logs, _guard) = json_logs();

        ServiceBuilder::new()
            .layer(HttpTraceLayer::new())
            .layer(RequestIdLayer::new())
            .layer(RequireUserIdLayer::new())
            .service(service_fn(handler))
            .oneshot(
                Request::get("/me")
                    .header("x-request-id", "abc-123")
                    .header("x-user-id", "42")
                    .body(())
                    .unwrap(),
            )
            .await
            .unwrap();

        let handling = logs
            .lines()
            .into_iter()
            .find(|log| log["message"] == "handling")
            .unwrap();
        let spans = handling["spans"].as_array().unwrap();
        assert_eq!(spans.len(), 1, "no extra request/auth span: {spans:?}");
        assert_eq!(spans[0]["request_id"], "abc-123");
        assert_eq!(spans[0]["user_id"], "42");
    }

    #[cfg(feature = "axum")]
    #[tokio::test]
    async fn names_span_after_axum_route() {
        use axum::{Router, routing::get};

        let (logs, _guard) = json_logs();

        let app = Router::new()
            .route("/topics/{id}", get(|| async { "ok" }))
            .layer(HttpTraceLayer::new());
        app.oneshot(
            Request::get("/topics/7")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

        let span = &logs.lines().pop().unwrap()["spans"][0];
        assert_eq!(span["otel.name"], "GET /topics/{id}");
        assert_eq!(span["http.route"], "/topics/{id}");
        assert_eq!(span["url.path"], "/topics/7");
    }

    #[cfg(feature = "otel")]
    #[tokio::test]
    async fn continues_traceparent_and_exports_server_span() {
        use opentelemetry::trace::{SpanKind, TracerProvider as _};
        use opentelemetry_sdk::propagation::TraceContextPropagator;
        use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};

        const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
        const PARENT_SPAN_ID: &str = "00f067aa0ba902b7";

        opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let subscriber = tracing_subscriber::registry()
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));
        let _guard = tracing::subscriber::set_default(subscriber);

        let traced_handler = |_req: Request<()>| async {
            let _span = tracing::info_span!("usecase").entered();
            Ok::<_, Infallible>(Response::new(Vec::<u8>::new()))
        };
        ServiceBuilder::new()
            .layer(HttpTraceLayer::new())
            .layer(RequestIdLayer::new())
            .service(service_fn(traced_handler))
            .oneshot(
                Request::get("/topics/7")
                    .header("traceparent", format!("00-{TRACE_ID}-{PARENT_SPAN_ID}-01"))
                    .body(())
                    .unwrap(),
            )
            .await
            .unwrap();

        let spans = exporter.get_finished_spans().unwrap();
        let server = spans.iter().find(|s| s.name == "GET").unwrap();
        assert_eq!(server.span_kind, SpanKind::Server);
        assert_eq!(server.span_context.trace_id().to_string(), TRACE_ID);
        assert_eq!(server.parent_span_id.to_string(), PARENT_SPAN_ID);

        let usecase = spans.iter().find(|s| s.name == "usecase").unwrap();
        assert_eq!(usecase.parent_span_id, server.span_context.span_id());
        assert!(
            spans.iter().all(|s| s.name != "request"),
            "request id span not exported"
        );
    }
}
