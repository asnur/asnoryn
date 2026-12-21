use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use asnoryn_core::context::{self, Scoped};
use asnoryn_core::mandatory::Mandatory;
use http::{HeaderName, HeaderValue, Request};
use pin_project_lite::pin_project;
use tower_layer::Layer;
use tower_service::Service;
use tracing::Span;
use uuid::Uuid;

use super::{is_valid, request_context, span_for};

pub const REQUEST_ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");

/// The id of the current request, stored in request extensions and in the
/// request [`Context`](asnoryn_core::context::Context).
///
/// In axum: `async fn handler(Extension(id): Extension<RequestId>)`, or
/// `RequestId::current()` from anywhere the request is being handled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestId(HeaderValue);

impl RequestId {
    /// The id of the request being handled, without passing it down: works in
    /// handlers, usecases and repositories, like the log span. `None` outside a
    /// request, or inside `tokio::spawn` without `in_current_context`.
    pub fn current() -> Option<Self> {
        context::get()
    }

    pub fn as_str(&self) -> &str {
        // Only visible-ASCII values are ever stored, see `is_valid`.
        self.0.to_str().unwrap_or_default()
    }

    pub fn header_value(&self) -> &HeaderValue {
        &self.0
    }

    #[cfg(test)]
    pub(crate) fn from_static(id: &'static str) -> Self {
        Self(HeaderValue::from_static(id))
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Keeps the client's `x-request-id`, or fills it with a new UUID v4 when it is
/// missing or invalid. The id is set on the request headers (to forward to other
/// services), in request extensions, and in `metadata.request_id` of every
/// `JsonResponse`.
///
/// The request runs inside a `request` tracing span carrying `request_id`, `method`
/// and `path`, so every log written while handling it includes them, like Go's
/// `context`. Inside [`HttpTraceLayer`](super::HttpTraceLayer), `request_id` goes on
/// its span instead. Work moved to `tokio::spawn` leaves the span unless wrapped with
/// `tracing::Instrument::in_current_span`.
#[derive(Debug, Clone)]
pub struct RequestIdLayer {
    header: HeaderName,
}

impl RequestIdLayer {
    pub fn new() -> Self {
        Self::with_header(REQUEST_ID_HEADER)
    }

    /// Use another header, e.g. `x-correlation-id`.
    pub fn with_header(header: HeaderName) -> Self {
        Self { header }
    }
}

impl Default for RequestIdLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> Layer<S> for RequestIdLayer {
    type Service = RequestIdService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        RequestIdService {
            inner,
            header: self.header.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RequestIdService<S> {
    inner: S,
    header: HeaderName,
}

impl<S, ReqBody> Service<Request<ReqBody>> for RequestIdService<S>
where
    S: Service<Request<ReqBody>>,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = ResponseFuture<S::Future>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut req: Request<ReqBody>) -> Self::Future {
        let id = req
            .headers()
            .get(&self.header)
            .filter(|value| is_valid(value))
            .cloned()
            .unwrap_or_else(new_id);

        req.headers_mut().insert(self.header.clone(), id.clone());
        let request_id = RequestId(id);
        req.extensions_mut().insert(request_id.clone());

        let span = span_for("request_id", request_id.as_str(), || {
            tracing::info_span!(
                "request",
                request_id = request_id.as_str(),
                method = %req.method(),
                path = req.uri().path(),
            )
        });
        let context = request_context();
        // With ContextLayer outside this layer, Mandatory holds the client's raw
        // header (or none); keep it in sync with the id actually used.
        if let Some(mut mandatory) = context.get::<Mandatory>() {
            mandatory.request_id = Some(request_id.as_str().to_owned());
            context.insert(mandatory);
        }
        context.insert(request_id);
        let inner = context.enter(|| span.in_scope(|| self.inner.call(req)));

        ResponseFuture {
            inner: context.scope(inner),
            span,
        }
    }
}

pin_project! {
    pub struct ResponseFuture<F> {
        #[pin]
        inner: Scoped<F>,
        span: Span,
    }
}

impl<F: Future> Future for ResponseFuture<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        let _entered = this.span.enter();
        this.inner.poll(cx)
    }
}

fn new_id() -> HeaderValue {
    let id = Uuid::new_v4().hyphenated().to_string();
    HeaderValue::from_str(&id).expect("a UUID is a valid header value")
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use http::Response;
    use tower::{ServiceBuilder, ServiceExt, service_fn};

    use super::super::MAX_LEN;
    use super::*;

    /// Echoes the id the handler saw, after checking every way to read it agrees.
    async fn handler(req: Request<()>) -> Result<Response<String>, Infallible> {
        let id = req.extensions().get::<RequestId>().unwrap().clone();
        assert_eq!(req.headers()[REQUEST_ID_HEADER], id.as_str());

        tokio::task::yield_now().await; // still current after resuming
        assert_eq!(RequestId::current(), Some(id.clone()));

        Ok(Response::new(id.to_string()))
    }

    async fn send(req: Request<()>) -> Response<String> {
        ServiceBuilder::new()
            .layer(RequestIdLayer::new())
            .service(service_fn(handler))
            .oneshot(req)
            .await
            .unwrap()
    }

    fn request(id: Option<&str>) -> Request<()> {
        let mut builder = Request::builder();
        if let Some(id) = id {
            builder = builder.header(REQUEST_ID_HEADER, id);
        }
        builder.body(()).unwrap()
    }

    #[tokio::test]
    async fn fills_missing_id_with_uuid() {
        let response = send(request(None)).await;

        assert!(Uuid::parse_str(response.body()).is_ok());
        assert!(!response.headers().contains_key(REQUEST_ID_HEADER));
    }

    #[tokio::test]
    async fn keeps_client_id() {
        let response = send(request(Some("abc-123"))).await;
        assert_eq!(response.body(), "abc-123");
    }

    #[tokio::test]
    async fn replaces_empty_or_too_long_id() {
        for id in ["", &"x".repeat(MAX_LEN + 1)] {
            let response = send(request(Some(id))).await;
            assert!(Uuid::parse_str(response.body()).is_ok(), "{id:?} was kept");
        }
    }

    #[tokio::test]
    async fn current_is_cleared_after_request() {
        send(request(Some("abc-123"))).await;
        assert_eq!(RequestId::current(), None);
    }

    // Log output of the `request` span is tested in tests/request_id_logs.rs.

    #[tokio::test]
    async fn every_request_gets_a_new_id() {
        let first = send(request(None)).await;
        let second = send(request(None)).await;
        assert_ne!(first.body(), second.body());
    }
}
