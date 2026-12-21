use std::sync::Arc;
use std::task::{Context, Poll};

use asnoryn_core::context::{self, Scoped};
use http::{HeaderMap, HeaderName, Request};
use tower_layer::Layer;
use tower_service::Service;

use super::request_context;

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
/// `RequestIdLayer` and `RequireUserIdLayer` open the context too, so this layer
/// is only needed without them, or to forward headers.
#[derive(Debug, Clone, Default)]
pub struct ContextLayer {
    forward: Arc<[HeaderName]>,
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
}

impl<S> Layer<S> for ContextLayer {
    type Service = ContextService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        ContextService {
            inner,
            forward: self.forward.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ContextService<S> {
    inner: S,
    forward: Arc<[HeaderName]>,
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
        assert!(context::Context::current().is_none(), "cleared after the request");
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
}
