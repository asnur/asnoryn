use std::fmt;
use std::sync::Arc;
use std::task::{Context, Poll};

use asnoryn_core::context::{Context as RequestContext, Scoped};
use asnoryn_core::mandatory::Mandatory;
use http::{HeaderMap, Request};
use tower_layer::Layer;
use tower_service::Service;

use super::request_context;

/// Builds one typed value from the request headers and stores it in the context.
type Extractor = Arc<dyn Fn(&HeaderMap, &RequestContext) + Send + Sync>;

/// Opens the request [`Context`](asnoryn_core::context::Context), so handlers,
/// usecases and repositories can share values for the rest of the request:
///
/// ```ignore
/// asnoryn::context::insert(TenantId(tenant));           // e.g. in a handler
/// let tenant = asnoryn::context::get::<TenantId>();     // anywhere later on
/// ```
///
/// On every request it also stores [`Mandatory`], read from the fixed headers in
/// [`Mandatory::HEADERS`] (`x-request-id`, `accept-language`, `x-user-id`,
/// `x-platform`, `x-app-version`). `HttpClient` sends those same headers on every
/// call to another service, and no other incoming header.
///
/// ```ignore
/// let app = Router::new()
///     .route("/orders/{id}", get(show_order))
///     .layer(ContextLayer::new())       // Mandatory::current() anywhere in the request
///     .layer(RequestIdLayer::new());
/// ```
#[derive(Clone, Default)]
pub struct ContextLayer {
    extract: Vec<Extractor>,
}

impl fmt::Debug for ContextLayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ContextLayer")
            .field("extract", &self.extract.len())
            .finish()
    }
}

impl ContextLayer {
    pub fn new() -> Self {
        Self::default()
    }

    /// For values of your own besides [`Mandatory`]: stores `f(headers)` in the
    /// request context before the handler runs, so handlers, usecases and
    /// repositories read it with `context::get::<T>()`: `.extract(Tenant::from_headers)`.
    ///
    /// Call it once per type; for the same type, the last extractor wins. Extracted
    /// headers are not sent on to other services.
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
            extract: self.extract.iter().cloned().collect(),
        }
    }
}

#[derive(Clone)]
pub struct ContextService<S> {
    inner: S,
    extract: Arc<[Extractor]>,
}

impl<S: fmt::Debug> fmt::Debug for ContextService<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ContextService")
            .field("inner", &self.inner)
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

        context.insert(Mandatory::from_lookup(|name| {
            let value = req.headers().get(name)?.to_str().ok()?;
            Some(value.to_owned())
        }));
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

    use asnoryn_core::context;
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
    async fn stores_mandatory_from_the_fixed_headers_only() {
        let handler = service_fn(|_req: Request<()>| async {
            Ok::<_, Infallible>(Response::new(Mandatory::current()))
        });
        let service = ServiceBuilder::new()
            .layer(ContextLayer::new())
            .service(handler);

        let request = Request::builder()
            .header("x-request-id", "abc-123")
            .header("accept-language", "id")
            .header("x-user-id", "42")
            .header("x-platform", "android")
            .header("x-app-version", "1.4.2")
            .header("authorization", "Bearer secret")
            .body(())
            .unwrap();
        let mandatory = service.oneshot(request).await.unwrap().into_body().unwrap();

        assert_eq!(
            mandatory,
            Mandatory {
                request_id: Some("abc-123".into()),
                accept_language: Some("id".into()),
                user_id: Some("42".into()),
                platform: Some("android".into()),
                app_version: Some("1.4.2".into()),
            }
        );
    }

    #[tokio::test]
    async fn generated_request_id_reaches_mandatory_in_either_layer_order() {
        let handler = service_fn(|_req: Request<()>| async {
            let mandatory = Mandatory::current().and_then(|m| m.request_id);
            let generated = RequestId::current().map(|id| id.to_string());
            Ok::<_, Infallible>(Response::new((mandatory, generated)))
        });
        // No x-request-id from the client: RequestIdLayer generates one.
        let request = || Request::builder().body(()).unwrap();

        let request_id_outside = ServiceBuilder::new()
            .layer(RequestIdLayer::new())
            .layer(ContextLayer::new())
            .service(handler);
        let (mandatory, generated) = request_id_outside
            .oneshot(request())
            .await
            .unwrap()
            .into_body();
        assert!(generated.is_some());
        assert_eq!(mandatory, generated, "RequestIdLayer outside");

        let context_outside = ServiceBuilder::new()
            .layer(ContextLayer::new())
            .layer(RequestIdLayer::new())
            .service(handler);
        let (mandatory, generated) = context_outside
            .oneshot(request())
            .await
            .unwrap()
            .into_body();
        assert!(generated.is_some());
        assert_eq!(mandatory, generated, "ContextLayer outside");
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
