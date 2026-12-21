use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use asnoryn_core::context::{self, Scoped};
use http::header::CONTENT_TYPE;
use http::{HeaderName, HeaderValue, Request, Response, StatusCode};
use pin_project_lite::pin_project;
use tower_layer::Layer;
use tower_service::Service;
use tracing::Span;

use super::{is_valid, request_context, span_for};
use crate::response::{HttpError, JsonResponse};

pub const USER_ID_HEADER: HeaderName = HeaderName::from_static("x-user-id");

/// The authenticated user's id, stored in request extensions and in the request
/// [`Context`](asnoryn_core::context::Context).
///
/// In axum: `async fn handler(Extension(user): Extension<UserId>)`, or
/// `UserId::current()` from anywhere the request is being handled.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UserId(String);

impl UserId {
    /// The user of the request being handled, without passing it down. `None`
    /// outside a request behind `RequireUserIdLayer`.
    pub fn current() -> Option<Self> {
        context::get()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Rejects requests without a valid `x-user-id` header with `401 Unauthorized`
/// in the standard JSON format; otherwise stores [`UserId`] in request extensions
/// and runs the request inside an `auth` span carrying `user_id`. Inside
/// [`HttpTraceLayer`](super::HttpTraceLayer), `user_id` goes on its span instead.
///
/// It only checks that the header is present: put it behind a gateway that
/// authenticates the user and sets the header, and strips it from client requests.
///
/// Add it after `RequestIdLayer` so 401 responses also get `metadata.request_id`:
/// `.layer(RequireUserIdLayer::new()).layer(RequestIdLayer::new())`.
#[derive(Debug, Clone)]
pub struct RequireUserIdLayer {
    header: HeaderName,
}

impl RequireUserIdLayer {
    pub fn new() -> Self {
        Self::with_header(USER_ID_HEADER)
    }

    /// Use another header, e.g. `x-account-id`.
    pub fn with_header(header: HeaderName) -> Self {
        Self { header }
    }
}

impl Default for RequireUserIdLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> Layer<S> for RequireUserIdLayer {
    type Service = RequireUserIdService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        RequireUserIdService {
            inner,
            header: self.header.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RequireUserIdService<S> {
    inner: S,
    header: HeaderName,
}

impl<S, ReqBody, ResBody> Service<Request<ReqBody>> for RequireUserIdService<S>
where
    S: Service<Request<ReqBody>, Response = Response<ResBody>>,
    ResBody: From<Vec<u8>>,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = AuthFuture<S::Future, ResBody>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut req: Request<ReqBody>) -> Self::Future {
        let user_id = req
            .headers()
            .get(&self.header)
            .filter(|value| is_valid(value))
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);

        let Some(user_id) = user_id else {
            tracing::debug!(header = %self.header, "rejected request without user id");
            return AuthFuture::Rejected {
                response: Some(unauthorized(&self.header)),
            };
        };

        let span = span_for(
            "user_id",
            &user_id,
            || tracing::info_span!("auth", user_id = %user_id),
        );
        let user_id = UserId(user_id);
        req.extensions_mut().insert(user_id.clone());

        let context = request_context();
        context.insert(user_id);
        let future = context.enter(|| span.in_scope(|| self.inner.call(req)));

        AuthFuture::Authorized {
            future: context.scope(future),
            span,
        }
    }
}

pin_project! {
    #[project = AuthFutureProj]
    pub enum AuthFuture<F, B> {
        Authorized {
            #[pin]
            future: Scoped<F>,
            span: Span,
        },
        Rejected {
            response: Option<Response<B>>,
        },
    }
}

impl<F, B, E> Future for AuthFuture<F, B>
where
    F: Future<Output = Result<Response<B>, E>>,
{
    type Output = Result<Response<B>, E>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match self.project() {
            AuthFutureProj::Authorized { future, span } => {
                let _entered = span.enter();
                future.poll(cx)
            }
            AuthFutureProj::Rejected { response } => {
                let response = response.take().expect("polled after completion");
                Poll::Ready(Ok(response))
            }
        }
    }
}

struct MissingUserId<'a>(&'a HeaderName);

impl fmt::Display for MissingUserId<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("err_unauthorized")
    }
}

impl HttpError for MissingUserId<'_> {
    fn status_code(&self) -> StatusCode {
        StatusCode::UNAUTHORIZED
    }

    fn message(&self) -> String {
        format!("Missing or invalid {} header.", self.0)
    }
}

fn unauthorized<B: From<Vec<u8>>>(header: &HeaderName) -> Response<B> {
    let body = JsonResponse::error(&MissingUserId(header))
        .to_json()
        .expect("the error envelope always serializes");

    let mut response = Response::new(B::from(body));
    *response.status_mut() = StatusCode::UNAUTHORIZED;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use serde_json::{Value, json};
    use tower::{ServiceBuilder, ServiceExt, service_fn};

    use super::*;

    async fn handler(req: Request<()>) -> Result<Response<Vec<u8>>, Infallible> {
        let user = req.extensions().get::<UserId>().unwrap();
        Ok(Response::new(user.to_string().into_bytes()))
    }

    async fn send(layer: RequireUserIdLayer, header: Option<(&str, &str)>) -> Response<Vec<u8>> {
        let mut builder = Request::builder();
        if let Some((name, value)) = header {
            builder = builder.header(name, value);
        }

        ServiceBuilder::new()
            .layer(layer)
            .service(service_fn(handler))
            .oneshot(builder.body(()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn passes_user_id_to_handler() {
        let response = send(RequireUserIdLayer::new(), Some(("x-user-id", "42"))).await;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body(), b"42");
    }

    #[tokio::test]
    async fn rejects_missing_header_with_standard_error() {
        let response = send(RequireUserIdLayer::new(), None).await;

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.headers()[CONTENT_TYPE], "application/json");

        let body: Value = serde_json::from_slice(response.body()).unwrap();
        assert_eq!(
            body,
            json!({
                "data": null,
                "error": {
                    "message_title": "Unauthorized",
                    "message": "Missing or invalid x-user-id header.",
                    "code": 401,
                    "error_code": "err_unauthorized",
                },
                "success": false,
                "metadata": {},
            })
        );
    }

    #[tokio::test]
    async fn rejects_empty_or_too_long_header() {
        for value in ["", &"x".repeat(129)] {
            let response = send(RequireUserIdLayer::new(), Some(("x-user-id", value))).await;
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{value:?} was accepted"
            );
        }
    }

    #[tokio::test]
    async fn rejection_carries_request_id_behind_request_id_layer() {
        use crate::middleware::RequestIdLayer;

        let response = ServiceBuilder::new()
            .layer(RequestIdLayer::new())
            .layer(RequireUserIdLayer::new())
            .service(service_fn(handler))
            .oneshot(
                Request::builder()
                    .header("x-request-id", "abc-123")
                    .body(())
                    .unwrap(),
            )
            .await
            .unwrap();

        let body: Value = serde_json::from_slice(response.body()).unwrap();
        assert_eq!(body["metadata"], json!({ "request_id": "abc-123" }));
    }

    #[tokio::test]
    async fn custom_header() {
        let layer = RequireUserIdLayer::with_header(HeaderName::from_static("x-account-id"));

        assert_eq!(
            send(layer.clone(), Some(("x-account-id", "7")))
                .await
                .body(),
            b"7"
        );
        assert_eq!(
            send(layer, Some(("x-user-id", "7"))).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
}
