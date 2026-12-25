//! HTTP client for calling other services, on top of `reqwest`.
//!
//! Every call carries the current request's ids to the other service, so its logs
//! and spans join the same request:
//!
//! - `x-request-id`, from [`RequestId::current`], when `RequestIdLayer` is running;
//! - the [`Mandatory`] headers stored by `ContextLayer` (`accept-language`,
//!   `x-user-id`, `x-platform`, `x-app-version`), and no other incoming header;
//! - `traceparent` (W3C trace context), with the `otel` feature, so the other
//!   service's `HttpTraceLayer` continues the same trace.
//!
//! ```ignore
//! let users = HttpClient::builder().base_url("http://user-service").build()?;
//!
//! let user: User = users
//!     .get(format!("/users/{id}"))
//!     .send()
//!     .await?
//!     .error_for_status()?
//!     .json()
//!     .await?;
//! ```

use std::fmt::{self, Display};
use std::time::{Duration, Instant};

use http::{HeaderMap, HeaderName, HeaderValue, Method};
use reqwest::{Request, Response};
use serde::{Deserialize, Serialize};
use tracing::field::Empty;
use tracing::{Instrument, Span};

pub use reqwest;

use asnoryn_core::mandatory::Mandatory;

use crate::middleware::{REQUEST_ID_HEADER, RequestId};

const DEFAULT_TIMEOUT_SECS: u64 = 30;

/// Can be bound from env, e.g. `Config::load_prefixed::<HttpClientConfig>("USER_SERVICE_")`
/// reads `USER_SERVICE_BASE_URL`, `USER_SERVICE_TIMEOUT_SECS` and
/// `USER_SERVICE_FORWARD_HEADERS`.
#[derive(Clone, Deserialize)]
pub struct HttpClientConfig {
    /// Prepended to relative paths, e.g. `http://user-service:8080`.
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    /// See [`HttpClientBuilder::forward_headers`]; `false` for third-party APIs.
    #[serde(default = "default_forward_headers")]
    pub forward_headers: bool,
}

/// Hides `base_url`, which may carry credentials (`http://user:password@host`).
impl fmt::Debug for HttpClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpClientConfig")
            .field("base_url", &redacted(&self.base_url))
            .field("timeout_secs", &self.timeout_secs)
            .field("forward_headers", &self.forward_headers)
            .finish()
    }
}

/// Still shows whether a URL is set.
fn redacted(url: &Option<String>) -> Option<&'static str> {
    url.as_ref().map(|_| "<redacted>")
}

fn default_timeout_secs() -> u64 {
    DEFAULT_TIMEOUT_SECS
}

fn default_forward_headers() -> bool {
    true
}

/// Cheap to clone: clones share one connection pool, so build one per target
/// service and reuse it.
///
/// Or build one shared client and derive a client per endpoint from it with
/// [`with_base_url`](Self::with_base_url), [`with_timeout`](Self::with_timeout)
/// and [`with_forward_headers`](Self::with_forward_headers), like
/// `WebClientFactory.Create(option)` in Go: the derived clients keep the shared
/// connection pool, so building one on every call costs only a clone.
#[derive(Clone)]
pub struct HttpClient {
    inner: reqwest::Client,
    base_url: Option<String>,
    forward_headers: bool,
    /// Per-call timeout set by `with_timeout`; otherwise the pool's own applies.
    timeout: Option<Duration>,
}

/// Hides `base_url`, like [`HttpClientConfig`].
impl fmt::Debug for HttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpClient")
            .field("inner", &self.inner)
            .field("base_url", &redacted(&self.base_url))
            .field("forward_headers", &self.forward_headers)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl HttpClient {
    /// No base URL, 30 second timeout. Panics if TLS cannot be set up, like
    /// `reqwest::Client::new`; use [`builder`](Self::builder) to handle that error.
    pub fn new() -> Self {
        Self::builder()
            .build()
            .expect("failed to build the HTTP client")
    }

    pub fn builder() -> HttpClientBuilder {
        HttpClientBuilder {
            inner: reqwest::Client::builder().timeout(Duration::from_secs(DEFAULT_TIMEOUT_SECS)),
            base_url: None,
            forward_headers: true,
        }
    }

    pub fn from_config(config: &HttpClientConfig) -> reqwest::Result<Self> {
        let builder = Self::builder()
            .timeout(Duration::from_secs(config.timeout_secs))
            .forward_headers(config.forward_headers);
        match &config.base_url {
            Some(base_url) => builder.base_url(base_url).build(),
            None => builder.build(),
        }
    }

    /// Wrap a client you configured yourself; calls still carry the request ids.
    pub fn from_reqwest(client: reqwest::Client) -> Self {
        Self {
            inner: client,
            base_url: None,
            forward_headers: true,
            timeout: None,
        }
    }

    /// The same client with another base URL; shares the connection pool.
    pub fn with_base_url(&self, base_url: impl Into<String>) -> Self {
        Self {
            base_url: Some(base_url.into()),
            ..self.clone()
        }
    }

    /// The same client with another timeout for each call (including reading the
    /// response body); shares the connection pool.
    pub fn with_timeout(&self, timeout: Duration) -> Self {
        Self {
            timeout: Some(timeout),
            ..self.clone()
        }
    }

    /// The same client with [`forward_headers`](HttpClientBuilder::forward_headers)
    /// on or off; shares the connection pool.
    pub fn with_forward_headers(&self, forward: bool) -> Self {
        Self {
            forward_headers: forward,
            ..self.clone()
        }
    }

    pub fn get(&self, url: impl AsRef<str>) -> RequestBuilder {
        self.request(Method::GET, url)
    }

    pub fn post(&self, url: impl AsRef<str>) -> RequestBuilder {
        self.request(Method::POST, url)
    }

    pub fn put(&self, url: impl AsRef<str>) -> RequestBuilder {
        self.request(Method::PUT, url)
    }

    pub fn patch(&self, url: impl AsRef<str>) -> RequestBuilder {
        self.request(Method::PATCH, url)
    }

    pub fn delete(&self, url: impl AsRef<str>) -> RequestBuilder {
        self.request(Method::DELETE, url)
    }

    /// `url` is a full URL, or a path joined to the base URL.
    pub fn request(&self, method: Method, url: impl AsRef<str>) -> RequestBuilder {
        let url = join(self.base_url.as_deref(), url.as_ref());
        let mut inner = self.inner.request(method, url);
        if let Some(timeout) = self.timeout {
            inner = inner.timeout(timeout);
        }
        RequestBuilder {
            inner,
            forward_headers: self.forward_headers,
        }
    }
}

impl Default for HttpClient {
    fn default() -> Self {
        Self::new()
    }
}

pub struct HttpClientBuilder {
    inner: reqwest::ClientBuilder,
    base_url: Option<String>,
    forward_headers: bool,
}

impl HttpClientBuilder {
    pub fn base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = Some(base_url.into());
        self
    }

    /// Whether calls carry this service's request headers: `x-request-id`, the
    /// [`Mandatory`] headers and, with `otel`, `traceparent`. On by default, for
    /// calls between your own services.
    ///
    /// Turn it off for a third-party API, which should not see internal values such
    /// as `x-user-id`. Each call can override it with
    /// [`RequestBuilder::forward_headers`]. Headers you set yourself are always
    /// sent, and the `http.client` span and `call finished` log stay either way.
    pub fn forward_headers(mut self, forward: bool) -> Self {
        self.forward_headers = forward;
        self
    }

    /// For the whole call, including reading the response body. Default 30 seconds.
    pub fn timeout(self, timeout: Duration) -> Self {
        self.map(|b| b.timeout(timeout))
    }

    pub fn connect_timeout(self, timeout: Duration) -> Self {
        self.map(|b| b.connect_timeout(timeout))
    }

    /// Sent on every call, e.g. an API key for the other service.
    pub fn default_headers(self, headers: HeaderMap) -> Self {
        self.map(|b| b.default_headers(headers))
    }

    /// Any other `reqwest::ClientBuilder` setting.
    pub fn map(mut self, f: impl FnOnce(reqwest::ClientBuilder) -> reqwest::ClientBuilder) -> Self {
        self.inner = f(self.inner);
        self
    }

    pub fn build(self) -> reqwest::Result<HttpClient> {
        Ok(HttpClient {
            inner: self.inner.build()?,
            base_url: self.base_url,
            forward_headers: self.forward_headers,
            timeout: None,
        })
    }
}

#[must_use = "a request does nothing until `.send().await`"]
pub struct RequestBuilder {
    inner: reqwest::RequestBuilder,
    forward_headers: bool,
}

impl RequestBuilder {
    /// Overrides the client's [`forward_headers`](HttpClientBuilder::forward_headers)
    /// for this call: `false` sends no `x-request-id`, [`Mandatory`] headers or
    /// `traceparent`, `true` sends them even from a client that does not.
    pub fn forward_headers(mut self, forward: bool) -> Self {
        self.forward_headers = forward;
        self
    }

    pub fn header<K, V>(self, key: K, value: V) -> Self
    where
        HeaderName: TryFrom<K>,
        <HeaderName as TryFrom<K>>::Error: Into<http::Error>,
        HeaderValue: TryFrom<V>,
        <HeaderValue as TryFrom<V>>::Error: Into<http::Error>,
    {
        self.map(|b| b.header(key, value))
    }

    pub fn headers(self, headers: HeaderMap) -> Self {
        self.map(|b| b.headers(headers))
    }

    pub fn query<T: Serialize + ?Sized>(self, query: &T) -> Self {
        self.map(|b| b.query(query))
    }

    pub fn json<T: Serialize + ?Sized>(self, body: &T) -> Self {
        self.map(|b| b.json(body))
    }

    pub fn form<T: Serialize + ?Sized>(self, body: &T) -> Self {
        self.map(|b| b.form(body))
    }

    pub fn body(self, body: impl Into<reqwest::Body>) -> Self {
        self.map(|b| b.body(body))
    }

    pub fn bearer_auth(self, token: impl Display) -> Self {
        self.map(|b| b.bearer_auth(token))
    }

    /// Overrides the client's timeout for this call.
    pub fn timeout(self, timeout: Duration) -> Self {
        self.map(|b| b.timeout(timeout))
    }

    /// Any other `reqwest::RequestBuilder` setting.
    pub fn map(
        mut self,
        f: impl FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder,
    ) -> Self {
        self.inner = f(self.inner);
        self
    }

    /// Sends the call inside an `http.client` span, with the request headers added
    /// unless [`forward_headers`](Self::forward_headers) is off, and logs
    /// `call finished` with `status` and `latency_ms`.
    ///
    /// Like `reqwest`, a 4xx/5xx response is `Ok`; use `error_for_status()` to
    /// turn it into an error.
    pub async fn send(self) -> reqwest::Result<Response> {
        let (client, request) = self.inner.build_split();
        let mut request = request?;

        let span = client_span(&request);
        if self.forward_headers {
            propagate(&span, request.headers_mut());
        }

        let start = Instant::now();
        let result = client.execute(request).instrument(span.clone()).await;
        let latency_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);

        let _entered = span.enter();
        match &result {
            Ok(response) => {
                let status = response.status().as_u16();
                span.record("http.response.status_code", status);
                if response.status().is_server_error() {
                    span.record("otel.status_code", "ERROR");
                    tracing::error!(status, latency_ms, "call finished");
                } else {
                    tracing::info!(status, latency_ms, "call finished");
                }
            }
            Err(e) => {
                span.record("otel.status_code", "ERROR");
                tracing::error!(latency_ms, "call failed: {e}");
            }
        }

        result
    }
}

/// One `http.client` span per call, a child of the current request span. Records
/// the path, not the full URL, so query strings with tokens stay out of logs.
fn client_span(request: &Request) -> Span {
    let url = request.url();
    tracing::info_span!(
        "http.client",
        otel.name = %request.method(),
        otel.kind = "client",
        otel.status_code = Empty,
        http.request.method = %request.method(),
        server.address = url.host_str().unwrap_or_default(),
        server.port = url.port_or_known_default(),
        url.path = url.path(),
        http.response.status_code = Empty,
        trace_id = Empty,
    )
}

/// Adds `x-request-id` and the [`Mandatory`] headers (each unless the caller set it)
/// and, with `otel`, `traceparent` pointing at `span`, so the other service's spans
/// become its children.
fn propagate(span: &Span, headers: &mut HeaderMap) {
    if !headers.contains_key(REQUEST_ID_HEADER)
        && let Some(id) = RequestId::current()
    {
        headers.insert(REQUEST_ID_HEADER, id.header_value().clone());
    }

    if let Some(mandatory) = Mandatory::current() {
        for (name, value) in mandatory.headers() {
            if !headers.contains_key(name)
                && let Ok(value) = HeaderValue::from_str(value)
            {
                headers.insert(name, value);
            }
        }
    }

    #[cfg(feature = "otel")]
    {
        use opentelemetry::trace::{TraceContextExt, TraceId};
        use opentelemetry_http::HeaderInjector;
        use tracing_opentelemetry::OpenTelemetrySpanExt;

        let context = span.context();
        opentelemetry::global::get_text_map_propagator(|propagator| {
            propagator.inject_context(&context, &mut HeaderInjector(headers));
        });

        let trace_id = context.span().span_context().trace_id();
        if trace_id != TraceId::INVALID {
            span.record("trace_id", trace_id.to_string());
        }
    }

    #[cfg(not(feature = "otel"))]
    let _ = span;
}

/// A full URL is used as-is; a path is appended to `base_url` with one `/` between.
fn join(base_url: Option<&str>, url: &str) -> String {
    let absolute = url.starts_with("http://") || url.starts_with("https://");
    match base_url {
        Some(base) if !absolute => {
            format!(
                "{}/{}",
                base.trim_end_matches('/'),
                url.trim_start_matches('/')
            )
        }
        _ => url.to_string(),
    }
}

#[cfg(test)]
mod tests;
