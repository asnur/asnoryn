use std::fmt;
use std::sync::Arc;
use std::task::{Context, Poll};

use asnoryn_core::context::{self, Context as RequestContext, Scoped};
use http::{HeaderMap, HeaderName, Request};
use tower_layer::Layer;
use tower_service::Service;

use super::request_context;

/// Builds one typed value from the request headers and stores it in the context.
type Extractor = Arc<dyn Fn(&HeaderMap, &RequestContext) + Send + Sync>;

/// Headers captured from the incoming request by
/// [`ContextLayer::forward_headers`]; `HttpClient` sends them on every call.
#[derive(Debug, Clone, Default)]
pub struct ForwardedHeaders(HeaderMap);

impl ForwardedHeaders {
    pub fn current() -> Option<Self> {
        context::get()
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.0
    }
}

/// Opens the request [`Context`](asnoryn_core::context::Context), so handlers,
/// usecases and repositories can share values for the rest of the request:
///
/// ```ignore
/// asnoryn::context::insert(TenantId(tenant));           // e.g. in a handler
/// let tenant = asnoryn::context::get::<TenantId>();     // anywhere later on
/// ```
///
/// It also fills the context from the incoming headers, in one place:
///
/// ```ignore
/// ContextLayer::new()
///     .forward_headers(["x-user-id", "accept-language"]) // sent on by `HttpClient`
///     .extract(Locale::from_headers)                     // read with context::get::<Locale>()
/// ```
///
/// `RequestIdLayer` and `RequireUserIdLayer` open the context too, so this layer
/// is only needed without them, to forward headers, or to extract values.
#[derive(Clone, Default)]
pub struct ContextLayer {
    forward: Arc<[HeaderName]>,
    extract: Vec<Extractor>,
}

impl fmt::Debug for ContextLayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ContextLayer")
            .field("forward", &self.forward)
            .field("extract", &self.extract.len())
            .finish()
    }
}

impl ContextLayer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Captures these headers from the incoming request; `HttpClient` then sends
    /// them on every call to another service, like `x-request-id`:
    /// `.forward_headers(["x-user-id", "accept-language"])`.
    ///
    /// Panics on a name that is not a valid header name.
    pub fn forward_headers<I>(mut self, names: I) -> Self
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        self.forward = names
            .into_iter()
            .map(|name| {
                let name = name.as_ref();
                HeaderName::from_bytes(name.as_bytes())
                    .unwrap_or_else(|_| panic!("invalid header name: {name:?}"))
            })
            .collect();
        self
    }

    /// Stores `f(headers)` in the request context before the handler runs, so
    /// handlers, usecases and repositories read it with `context::get::<T>()`
    /// instead of parsing headers again: `.extract(Locale::from_headers)`.
    ///
    /// Call it once per type; for the same type, the last extractor wins.
    /// Independent of [`forward_headers`](Self::forward_headers): a header can be
    /// extracted without being sent on to other services, and the other way round.
    pub fn extract<T, F>(mut self, f: F) -> Self
    where
        T: Send + Sync + 'static,
        F: Fn(&HeaderMap) -> T + Send + Sync + 'static,
    {
        self.extract
            .push(Arc::new(move |headers, context| context.insert(f(headers))));
        self
    }
}

impl<S> Layer<S> for ContextLayer {
    type Service = ContextService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        ContextService {
            inner,
            forward: self.forward.clone(),
            extract: self.extract.iter().cloned().collect(),
        }
    }
}

#[derive(Clone)]
pub struct ContextService<S> {
    inner: S,
    forward: Arc<[HeaderName]>,
    extract: Arc<[Extractor]>,
}

impl<S: fmt::Debug> fmt::Debug for ContextService<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ContextService")
            .field("inner", &self.inner)
            .field("forward", &self.forward)
            .field("extract", &self.extract.len())
            .finish()
    }
}

impl<S, ReqBody> Service<Request<ReqBody>> for ContextService<S>
where
    S: Service<Request<ReqBody>>,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Scoped<S::Future>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request<ReqBody>) -> Self::Future {
        let context = request_context();

        if !self.forward.is_empty() {
            let mut headers = HeaderMap::new();
            for name in self.forward.iter() {
                for value in req.headers().get_all(name) {
                    headers.append(name.clone(), value.clone());
                }
            }
            context.insert(ForwardedHeaders(headers));
        }

        for extractor in self.extract.iter() {
            extractor(req.headers(), &context);
        }

        let future = context.enter(|| self.inner.call(req));
        context.scope(future)
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use http::Response;
    use tower::{ServiceBuilder, ServiceExt, service_fn};

    use super::*;
    use crate::middleware::{RequestId, RequestIdLayer, RequireUserIdLayer, UserId};

    #[derive(Debug, Clone, PartialEq)]
    struct TenantId(String);

    /// A repository deep in the call stack: no request, no parameters.
    async fn repository() -> (Option<TenantId>, Option<RequestId>, Option<UserId>) {
        tokio::task::yield_now().await;
        (context::get(), RequestId::current(), UserId::current())
    }

    #[tokio::test]
    async fn values_set_in_a_handler_reach_the_repository() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
        let sink = seen.clone();
        let handler = service_fn(move |req: Request<()>| {
            let sink = sink.clone();
            async move {
                let tenant = req.headers()["x-tenant"].to_str().unwrap().to_string();
                assert!(context::insert(TenantId(tenant)));
                *sink.lock().unwrap() = Some(repository().await);
                Ok::<_, Infallible>(Response::new(Vec::<u8>::new()))
            }
        });
        let service = ServiceBuilder::new()
            .layer(ContextLayer::new())
            .layer(RequestIdLayer::new())
            .layer(RequireUserIdLayer::new())
            .service(handler);

        let request = Request::builder()
            .header("x-tenant", "acme")
            .header("x-request-id", "abc-123")
            .header("x-user-id", "42")
            .body(())
            .unwrap();
        service.oneshot(request).await.unwrap();
        let (tenant, request_id, user_id) = seen.lock().unwrap().take().unwrap();

        assert_eq!(tenant, Some(TenantId("acme".into())));
        assert_eq!(request_id.unwrap().as_str(), "abc-123");
        assert_eq!(user_id.unwrap().as_str(), "42");
        assert!(
            context::Context::current().is_none(),
            "cleared after the request"
        );
    }

    #[tokio::test]
    async fn captures_only_the_listed_headers() {
        let handler = service_fn(|_req: Request<()>| async {
            Ok::<_, Infallible>(Response::new(ForwardedHeaders::current()))
        });
        let service = ServiceBuilder::new()
            .layer(ContextLayer::new().forward_headers(["X-User-Id", "accept-language"]))
            .service(handler);

        let request = Request::builder()
            .header("x-user-id", "42")
            .header("accept-language", "id")
            .header("authorization", "Bearer secret")
            .body(())
            .unwrap();
        let forwarded = service.oneshot(request).await.unwrap().into_body().unwrap();

        assert_eq!(forwarded.headers()["x-user-id"], "42");
        assert_eq!(forwarded.headers()["accept-language"], "id");
        assert!(!forwarded.headers().contains_key("authorization"));
    }

    #[derive(Debug, Clone, PartialEq)]
    struct Locale(String);

    impl Locale {
        fn from_headers(headers: &HeaderMap) -> Self {
            let language = headers
                .get("accept-language")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("en");
            Self(language.to_string())
        }
    }

    #[tokio::test]
    async fn extracted_values_reach_the_repository() {
        let handler = service_fn(|_req: Request<()>| async {
            let (_, request_id, _) = repository().await;
            Ok::<_, Infallible>(Response::new((context::get::<Locale>(), request_id)))
        });
        let service = ServiceBuilder::new()
            .layer(ContextLayer::new().extract(Locale::from_headers))
            .layer(RequestIdLayer::new())
            .service(handler);

        let request = Request::builder()
            .header("accept-language", "id")
            .header("x-request-id", "abc-123")
            .body(())
            .unwrap();
        let (locale, request_id) = service.oneshot(request).await.unwrap().into_body();

        assert_eq!(locale, Some(Locale("id".into())));
        // One context shared with RequestIdLayer, which runs inside this layer.
        assert_eq!(request_id.unwrap().as_str(), "abc-123");
    }

    #[tokio::test]
    async fn extract_works_alone_and_without_forwarding() {
        let handler = service_fn(|_req: Request<()>| async {
            Ok::<_, Infallible>(Response::new((
                context::get::<Locale>(),
                ForwardedHeaders::current(),
            )))
        });
        // The only layer: it opens the context itself.
        let service = ServiceBuilder::new()
            .layer(ContextLayer::new().extract(Locale::from_headers))
            .service(handler);

        let (locale, forwarded) = service
            .oneshot(Request::builder().body(()).unwrap())
            .await
            .unwrap()
            .into_body();

        assert_eq!(
            locale,
            Some(Locale("en".into())),
            "built even without the header"
        );
        assert!(forwarded.is_none(), "nothing forwarded unless listed");
    }

    #[tokio::test]
    async fn last_extractor_of_a_type_wins() {
        let handler = service_fn(|_req: Request<()>| async {
            Ok::<_, Infallible>(Response::new(context::get::<Locale>()))
        });
        let service = ServiceBuilder::new()
            .layer(
                ContextLayer::new()
                    .extract(|_| Locale("first".into()))
                    .extract(|_| Locale("second".into())),
            )
            .service(handler);

        let locale = service
            .oneshot(Request::builder().body(()).unwrap())
            .await
            .unwrap()
            .into_body();

        assert_eq!(locale, Some(Locale("second".into())));
    }
}
