# Asnoryn

A modular Rust SDK for backend services: configuration, logging, distributed tracing, database and cache behind one entry point, with Laravel-style facades for quick access.

```rust
use asnoryn::prelude::*;

#[tokio::main]
async fn main() -> asnoryn::Result<()> {
    Asnoryn::from_env()?.boot().await?;

    Log::info("app booted");
    Cache::set("greeting", "hello", None).await?;
    DB::ping().await?;

    Asnoryn::shutdown().await;
    Ok(())
}
```

## Roadmap

### Implemented

- [x] **Core:** shared `AsnorynError` / `Result` types
- [x] **Context:** request-scoped values readable anywhere in the request (`context::insert` / `context::get`), carried into spawned tasks with `in_current_context`, the fixed `Mandatory` headers read on every request and forwarded on every call, and typed values of your own built from request headers (`ContextLayer::extract`)
- [x] **Config**
  - [x] Bind env vars into any `serde::Deserialize` struct (`Config::load`, `Config::load_prefixed`)
  - [x] Required, optional (`Option<T>`) and defaulted (`#[serde(default)]`) fields
  - [x] Single-value helpers (`Config::get`, `Config::require`)
  - [x] `.env` loading, with a custom file path through `ENV_FILE`
- [x] **Logging**
  - [x] Built on `tracing`, configurable through `LOG_LEVEL` and `LOG_FORMAT`
  - [x] `pretty`, `compact` and flat `json` output (fields at the top level, plus the span list)
  - [x] Per-module filters (`info,sqlx=warn`)
- [x] **Tracing** (`otel` feature)
  - [x] Export spans over OTLP/HTTP to Grafana Tempo, Jaeger or an OpenTelemetry collector
  - [x] W3C `traceparent` propagation, parent-based ratio sampling, `service.name` / `service.version`
  - [x] Buffered spans flushed on `shutdown()`
- [x] **Database** (`DatabaseConnection` trait)
  - [x] PostgreSQL driver (sqlx)
  - [x] MySQL driver (sqlx)
  - [x] Noop driver
  - [x] Pool settings: max/min connections, acquire timeout
- [x] **Cache** (`CacheStore` trait)
  - [x] Redis driver (auto-reconnect)
  - [x] Memcached driver
  - [x] Noop driver
  - [x] `get` / `set` with TTL / `expire` / `delete` / `ping`
- [x] **Facades:** `Config`, `Log`, `DB`, `Cache`, plus the `Asnoryn` bootstrapper
- [x] **HTTP middleware** (tower layers, works with axum / tonic / hyper)
  - [x] HTTP tracing: one server span per request named after its route, OpenTelemetry semantic fields, status and latency log, 5xx marked as errors
  - [x] Request ID: keeps the client's `x-request-id` or fills it with a UUID v4, and adds it to every log of that request
  - [x] Require user ID: rejects requests without `x-user-id` with `401 Unauthorized`, and adds `user_id` to every log of that request
- [x] **HTTP response format:** standard JSON envelope, pagination metadata, `HttpError` trait for app errors, `validator` integration
- [x] **HTTP client:** `HttpClient` for calling other services, carrying `x-request-id` and `traceparent` so both services share one request id and one trace
- [x] **HTTP requests:** `ValidJson` / `ValidPath` / `ValidQuery` axum extractors that parse and validate in one step, rejecting bad input with `400` in the standard format
- [x] **Examples** for every component
- [x] **Macros**
  - [x] `#[remember]` / `#[forget]`: cache a function's result, or clear cache keys after it succeeds
- [x] **Queue** (`QueueDriver` trait)
  - [x] RabbitMQ driver: publisher confirms, retry with a delay through a retry queue and DLX, DLQ with the error after the last attempt
  - [x] Noop driver
  - [x] The publishing request's Mandatory values (`x-request-id`, `x-user-id`, ...) restored in the consumer, and with `otel` its trace continued, so Tempo shows HTTP request, publish and process in one trace
- [x] **Scheduler:** cron jobs (5 or 6 fields) in a configurable timezone, schedules overridable or disabled per job from env, timeouts, no overlapping runs, graceful shutdown, each run with its own request id and trace

### Planned

- [ ] **More queue drivers**
- [ ] **Scheduler:** a lock so only one replica runs each job
- [ ] **More HTTP middleware**
- [ ] **More macros**

## Crates

| Crate | Purpose |
|---|---|
| [`asnoryn`](crates/asnoryn) | Main entry point: re-exports every crate, the `Asnoryn` bootstrapper and facades |
| [`asnoryn-core`](crates/asnoryn-core) | Shared error and result types |
| [`asnoryn-config`](crates/asnoryn-config) | Env and `.env` loading into structs |
| [`asnoryn-logging`](crates/asnoryn-logging) | Logger setup on top of `tracing`, OpenTelemetry span export |
| [`asnoryn-database`](crates/asnoryn-database) | PostgreSQL / MySQL / noop connections |
| [`asnoryn-cache`](crates/asnoryn-cache) | Redis / Memcached / noop cache stores |
| [`asnoryn-http`](crates/asnoryn-http) | HTTP middleware as tower layers (tracing, request id, auth), standard JSON response format |
| [`asnoryn-scheduler`](crates/asnoryn-scheduler) | Cron jobs, configurable from env |
| [`asnoryn-queue`](crates/asnoryn-queue) | RabbitMQ / noop queues with retry, DLX/DLQ, request and trace propagation |
| [`asnoryn-macros`](macros) | `#[remember]` and `#[forget]` caching attributes, used through `asnoryn` |

Each crate can be used on its own. Most apps only need `asnoryn`.

## Installation

```toml
[dependencies]
asnoryn = { version = "0.4", features = ["otel"] } # features are optional, see below
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
serde = { version = "1", features = ["derive"] }   # only if you bind your own config structs
```

| Feature | Adds |
|---|---|
| `otel` | Span export over OTLP/HTTP (`TracingConfig`, `Asnoryn::with_tracing`), and `traceparent` / `trace_id` in `HttpTraceLayer` |
| `validator` | `ErrorField::from_validation` for errors from the `validator` crate, and the [`ValidJson` / `ValidPath` / `ValidQuery`](#http-requests) extractors |
| `client` | [`HttpClient`](#http-client) for calling other services with the same request id (and, with `otel`, the same trace) |
| `queue` | [`asnoryn::queue`](#queue): RabbitMQ and noop drivers |
| `scheduler` | [`asnoryn::scheduler`](#scheduler): cron jobs |

Requires Rust 1.85 or newer (edition 2024).

## Configuration

Settings come from environment variables. On first use, Asnoryn also reads a `.env` file:

1. If `ENV_FILE` is set, that file is read. A missing or unreadable file is an error.
2. Otherwise `.env` is searched from the current directory upward. A missing file is fine.

Variables already set in the environment always win over the file.

| Variable | Values | Default |
|---|---|---|
| `ENV_FILE` | Path to an env file | `.env` lookup |
| `LOG_LEVEL` | `trace`, `debug`, `info`, `warn`, `error`, `off`, or a filter like `info,sqlx=warn` | `info` |
| `LOG_FORMAT` | `pretty`, `compact`, `json` (any case) | `pretty` |
| `TRACING_ENABLED` | `true`, `false` (`otel` feature) | `false` |
| `TRACING_ENDPOINT` | OTLP/HTTP base URL; `/v1/traces` is appended | `http://localhost:4318` |
| `TRACING_SERVICE_NAME` | `service.name` in the trace backend | `unknown_service` |
| `TRACING_SERVICE_VERSION` | `service.version` in the trace backend | not set |
| `TRACING_SAMPLE_RATE` | `0.0` to `1.0`, share of new traces kept | `1.0` |
| `TRACING_TIMEOUT_SECS` | seconds per export | `10` |
| `DB_DRIVER` | `postgres`, `mysql`, `noop` | required |
| `DB_URL` | e.g. `postgres://user:pass@host:5432/db` | required unless `noop` |
| `DB_MAX_CONNECTIONS` | number | `10` |
| `DB_MIN_CONNECTIONS` | number | `0` |
| `DB_ACQUIRE_TIMEOUT_SECS` | seconds | `30` |
| `CACHE_DRIVER` | `redis`, `memcached`, `noop` | required |
| `CACHE_URL` | `redis://host:6379` or `tcp://host:11211` | required unless `noop` |
| `QUEUE_DRIVER` | `rabbitmq`, `noop` | required with the `queue` feature |
| `QUEUE_URL` | e.g. `amqp://guest:guest@host:5672/%2f` | required unless `noop` |
| `SCHEDULER_TIMEZONE` | IANA name, e.g. `Asia/Jakarta` | `UTC` |
| `SCHEDULER_ENABLED` | `true`, `false` | `true` |
| `SCHEDULER_JOB_<NAME>` | a cron expression replacing the job's schedule, or `off` | the schedule in code |

See [`crates/asnoryn/examples/.env.example`](crates/asnoryn/examples/.env.example) for a complete file.

## Usage

### Booting

`Asnoryn::from_env()` enables logging, database and cache from the variables above, plus tracing with the `otel` feature. To enable only some components, build it yourself:

```rust
Asnoryn::new()
    .with_logging(Config::load_prefixed("LOG_")?)
    .with_cache(Config::load_prefixed("CACHE_")?)
    .boot()
    .await?;
```

`boot()` can be called once per process. A facade whose component was not enabled returns an error instead of panicking.

### Config

```rust
use asnoryn::config::Config;
use serde::Deserialize;

#[derive(Deserialize)]
struct AppConfig {
    name: String,          // APP_NAME, required
    port: u16,             // APP_PORT, parsed as a number
    debug: Option<bool>,   // APP_DEBUG, optional
    #[serde(default)]
    workers: usize,        // APP_WORKERS, defaults to 0
}

let app: AppConfig = Config::load_prefixed("APP_")?;
let secret = Config::require("JWT_SECRET")?;
```

A missing required field fails with a message naming it, e.g. `missing value for field port (env prefix APP_)`.

### Logging

```rust
use asnoryn::logging;
use asnoryn::prelude::*;

logging::info!(user_id = 42, "user created"); // structured fields
Log::warn("plain message");                   // facade
```

Prefer the macros when you need structured fields or the caller's module as the target. The `Log` facade logs under the `app` target; its file and line still point at the code calling it.

All three `LOG_FORMAT`s show the same information in the same order: the message, then `request_id`, `trace_id` and `user_id` from the [HTTP middleware](#http-middleware), then the other fields of the event and of every active span, then the path of active spans.

`json`, one flat object per line, for log collectors. They query `request_id` directly instead of digging into nested objects:

```json
{"timestamp":"…","level":"INFO","message":"delete topic","target":"app","request_id":"7d4407a4-…","trace_id":"1aea9a9a…","topic_id":1,"span":"http.request > usecase.topic.Create > usecase.topic.Delete"}
```

`compact`, one line per event:

```text
2026-12-10T11:27:46.868163Z  INFO app: delete topic request_id=7d4407a4-… trace_id=1aea9a9a… topic_id=1 span="http.request > usecase.topic.Create > usecase.topic.Delete"
```

`pretty`, the default, several lines per event for reading in a terminal:

```text
  2026-12-10T11:27:46.871910Z  INFO app: delete topic
    request_id: 7d4407a4-…, trace_id: 1aea9a9a…
    at src/internal/usecases/topic/delete.rs:22
    in usecase.topic.Delete with topic_id: 1
    in usecase.topic.Create
    in http.request with http.route: /topic
```

- When an inner span or the event sets a field an outer span also has, the inner value wins.
- `otel.*` fields are left out of logs; they are only exported with traces.
- In `json`, a field named `timestamp`, `level`, `message`, `target` or `span` is written as `field.<name>`.
- Colors are used only when stdout is a terminal, so files and log collectors get plain text.

### Tracing

With the `otel` feature, spans are exported over OTLP/HTTP to Grafana Tempo, Jaeger or an OpenTelemetry collector. `#[instrument]` functions become child spans of the request span from [`HttpTraceLayer`](#http-middleware), all in one trace:

```rust
Asnoryn::new()
    .with_logging(Config::load_prefixed("LOG_")?)
    .with_tracing(Config::load_prefixed("TRACING_")?) // TRACING_ENABLED=true to export
    .boot()
    .await?;

// ... serve requests ...

Asnoryn::shutdown().await; // sends the spans still buffered
```

Without facades, `logging::init_with_tracing(&log_config, &tracing_config)?` sets up the same logger and returns a `Tracer`; call `tracer.shutdown()` before exiting.

`LOG_LEVEL` decides which spans exist, so `LOG_LEVEL=warn` exports no `info` spans either. Requests that carry a `traceparent` header keep the caller's sampling decision; `TRACING_SAMPLE_RATE` applies to traces that start in this service. The exporter speaks plain HTTP; put a collector next to the service for TLS endpoints.

### Database

```rust
use asnoryn::database::sqlx;
use asnoryn::prelude::*;

let users: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM users")
    .fetch_all(DB::postgres()?)
    .await
    .map_err(|e| AsnorynError::Database(e.to_string()))?;
```

`DB::postgres()` and `DB::mysql()` return the sqlx pool for the booted driver, and an error for any other driver. `sqlx` is re-exported so your queries use the same version as the SDK.

### Cache

```rust
use std::time::Duration;
use asnoryn::prelude::*;

Cache::set("user:1", "asnur", Some(Duration::from_secs(60))).await?;
let name: Option<String> = Cache::get("user:1").await?;
Cache::expire("user:1", Duration::from_secs(300)).await?; // new TTL; false if the key is missing
Cache::delete("user:1").await?;
```

Any `serde` type, such as your own structs, is stored as JSON with the `_json` methods:

```rust
#[derive(Serialize, Deserialize)]
struct Topic { id: u64, name: String }

Cache::set_json("topic:1", &topic, Some(Duration::from_secs(60))).await?;
let topic: Option<Topic> = Cache::get_json("topic:1").await?;
```

`remember` does cache-aside in one call: it returns the cached value, or runs the closure, caches what it returns and returns it.

```rust
let topic = Cache::remember("topic:1", Some(Duration::from_secs(60)), || async {
    repository.find(1).await // Result<Topic, AppError>
})
.await?;
```

- `remember` returns the closure's own error type, so it fits your `AppError` as-is.
- Errors from the closure are not cached.
- If the cache fails (server down, a value stored in an older shape of the struct, or a cache that was not booted), `remember` logs a warning and uses the closure instead, so the cache never breaks a request.
- `get_json` returns an error for a value in another shape; delete the key or change the key name when a cached struct changes shape.

The same methods exist on the `Cache` store (`cache.get_json(..)`, `cache.remember(..)`) when you use it without the facade, and they work with custom drivers too.

#### Caching attributes

`#[remember]` caches what a function returns, and `#[forget]` deletes cache keys after a function succeeds. They work on plain `async fn`s, on methods and on `#[async_trait]` methods:

```rust
use asnoryn::prelude::*;

#[async_trait]
impl TopicUsecase for UcTopic {
    #[remember(key = "topic:{id}", ttl = 60)]
    #[instrument(name = "usecase.topic.Get", skip_all)]
    async fn get(&self, id: u64) -> Result<Topic, AppError> {
        self.repository.find(id).await // runs only on a cache miss
    }

    #[forget(key = "topic:{id}", key = "topics")]
    async fn update(&self, id: u64, input: UpdateTopic) -> Result<Topic, AppError> {
        self.repository.update(id, input).await // keys are deleted only if this is Ok
    }
}
```

| Option | Meaning |
|---|---|
| `key` | A string with `{arg}` placeholders (`"topic:{id}"`), or any expression producing a string (`format!("topic:{}", req.id)`). `#[forget]` takes several. |
| `ttl` | `#[remember]` only. Seconds (`60`) or a `Duration` (`Duration::from_secs(60)`). Omit to keep the value until it is deleted or evicted. |
| `store` | A cache store to use instead of the `Cache` facade, e.g. `store = self.cache` for a store injected into your usecase. |

- The function must return `Result<T, E>`, and `T` must be `Serialize + Deserialize`. Only `Ok` values are cached.
- `#[remember]` behaves like `Cache::remember`: a cache failure is logged and the function runs instead.
- A failed delete in `#[forget]` is logged, never returned.
- With `#[instrument]`, put the caching attribute above it, so the cache lookup is inside the span too.
- The prelude exports `asnoryn::Result`, a one-argument alias. If you import the prelude and write `Result<T, AppError>`, add `use std::result::Result;`.

The Memcached driver uses a single connection shared through a lock, so it can become a bottleneck under heavy concurrency.

### HTTP middleware

`HttpTraceLayer` opens one `http.request` span per request, named after the method and route (`GET /topics/{id}`) with OpenTelemetry HTTP fields (`http.request.method`, `http.route`, `url.path`, `http.response.status_code`), and logs `request finished` with `status` and `latency_ms`. 5xx responses are logged at `ERROR` and mark the span as failed. With the `otel` feature it also joins the caller's trace from `traceparent` and adds `trace_id` to every log of the request.

Make it the outermost layer. `RequestIdLayer` and `RequireUserIdLayer` inside it then record `request_id` and `user_id` on its span instead of opening spans of their own, so each log carries one request span:

```rust
use asnoryn::http::middleware::{HttpTraceLayer, RequestIdLayer};

let app = Router::new()
    .route("/topics/{id}", get(show_topic))
    .layer(RequestIdLayer::new())
    .layer(HttpTraceLayer::new()); // added last = runs first
```

The route comes from axum's `MatchedPath`, which only layers added with `Router::layer` or `route_layer` can see. Elsewhere, and for unmatched paths, the span is named after the method alone, so ids in raw paths do not create one span name each.

`RequestIdLayer` keeps the client's `x-request-id`, or generates a UUID v4 when the header is missing, empty, longer than 128 characters or not visible ASCII. The id is set on the request headers (to forward to other services), in request extensions, and in `metadata.request_id` of every [`JsonResponse`](#http-responses). It is not added as a response header. Anywhere inside the request, including usecases and repositories, `RequestId::current()` returns it without passing it down:

```rust
use asnoryn::http::middleware::{RequestId, RequestIdLayer};
use axum::{Extension, Router, routing::get};

async fn hello(Extension(id): Extension<RequestId>) -> String {
    format!("request id: {id}")
}

let app = Router::new()
    .route("/", get(hello))
    .layer(RequestIdLayer::new()); // or RequestIdLayer::with_header(...)
```

Without `HttpTraceLayer`, each request runs inside a `request` tracing span with `request_id`, `method` and `path`, much like Go's `context`. Every log written while handling the request includes them, even from functions that never see the request:

```
INFO request: app: user found request_id="abc-123" method=GET path="/users/7"
```

Work moved to `tokio::spawn` leaves the span; wrap it with `.in_current_span()` from `tracing::Instrument` to keep the id.

`RequireUserIdLayer` rejects requests without a valid `x-user-id` header with `401 Unauthorized` in the [standard response format](#http-responses). Accepted requests get a `UserId` in request extensions and `user_id` in every log:

```rust
use asnoryn::http::middleware::{RequestIdLayer, RequireUserIdLayer, UserId};

async fn me(Extension(user): Extension<UserId>) -> JsonResponse<String> {
    JsonResponse::ok(user.to_string())
}

let protected = Router::new()
    .route("/me", get(me))
    .route_layer(RequireUserIdLayer::new()); // only routes above it

let app = Router::new()
    .route("/health", get(health))           // public
    .merge(protected)
    .layer(RequestIdLayer::new());           // outermost, so 401s get metadata.request_id too
```

`RequireUserIdLayer` only checks that the header is present; it does not verify who the user is. Use it behind a gateway that authenticates the user, sets `x-user-id`, and strips any `x-user-id` sent by clients. Otherwise anyone can claim any user id.

### HTTP responses

Every response uses one envelope:

```json
{ "data": { "id": 1 }, "error": null, "success": true, "metadata": { "request_id": "3afb5923-..." } }
{ "data": [...], "error": null, "success": true, "metadata": { "page": 1, "limit": 10, "total_data": 25, "total_page": 3, "request_id": "3afb5923-..." } }
{ "data": null, "error": { "message_title": "Topic Not Found", "message": "The requested topic does not exist.", "code": 404, "error_code": "err_topic_not_found" }, "success": false, "metadata": { "request_id": "3afb5923-..." } }
```

`metadata.request_id` is filled automatically behind `RequestIdLayer`, and left out without it.

With axum, handlers return `JsonResponse` directly:

```rust
use asnoryn::http::response::{JsonResponse, Metadata};

async fn list() -> JsonResponse<Vec<Topic>> {
    JsonResponse::ok(topics).with_metadata(Metadata::paginate(page, limit, total))
}

async fn create() -> Result<JsonResponse<Topic>, AppError> {
    Ok(JsonResponse::created(topic))
}
```

Your error type stays in your app. Implement `HttpError` to map it to the envelope:

```rust
use asnoryn::http::response::{ErrorField, HttpError, JsonResponse};

impl HttpError for AppError {
    fn status_code(&self) -> StatusCode { /* NOT_FOUND, BAD_REQUEST, ... */ }
    fn message(&self) -> String { /* message for the client */ }
    // optional: title(), error_code() (defaults to Display), fields()
    fn fields(&self) -> Vec<ErrorField> {
        match self {
            AppError::Validation(errors) => ErrorField::from_validation(errors),
            _ => Vec::new(),
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        JsonResponse::error(&self).into_response()
    }
}
```

When `fields()` is not empty, the first reason becomes `message`. `ErrorField::from_validation` needs the `validator` feature: `asnoryn = { version = "...", features = ["validator"] }`.

`AsnorynError` already implements `HttpError` as a generic `500` (`err_internal_server`) that hides the internal details, so an app error can wrap it: `AppError::Internal(e) => e.status_code()`. Log the error before responding, since the details are not in the response.

### HTTP requests

With the `validator` feature, `ValidJson`, `ValidPath` and `ValidQuery` replace axum's `Json`, `Path` and `Query`: they deserialize, then run the `#[validate(...)]` rules, so a handler only runs with valid input:

```rust
use asnoryn::http::request::{ValidJson, ValidPath, ValidQuery};
use serde::Deserialize;
use validator::Validate;

#[derive(Deserialize, Validate)]
struct CreateTopic {
    #[validate(length(min = 1, max = 100, message = "name must be 1-100 characters"))]
    name: String,
}

async fn create(ValidJson(req): ValidJson<CreateTopic>) -> JsonResponse<Topic> { /* ... */ }
async fn show(ValidPath(path): ValidPath<TopicPath>) -> JsonResponse<Topic> { /* ... */ }
async fn list(ValidQuery(query): ValidQuery<ListQuery>) -> JsonResponse<Vec<Topic>> { /* ... */ }
```

Bad input is rejected with `400 Bad Request` in the [standard format](#http-responses), through `RequestRejection`:

| Cause | `error_code` | `message` | `errors` |
|---|---|---|---|
| Body, path or query cannot be parsed (bad JSON, wrong type, missing field) | `err_bad_request` | the parser's reason | none |
| A validation rule fails | `err_validation` | the first rule's message | one entry per failed rule |

### Context

The request context shares values for the rest of a request, like Go's `context.Context` but without passing it down. Store a value once, usually in a middleware or a handler, and read it in usecases, repositories or the HTTP client:

```rust
use asnoryn::context;

#[derive(Clone)]
struct TenantId(String);

// in a handler
context::insert(TenantId(tenant));

// anywhere later in the same request, no parameter needed
let tenant: Option<TenantId> = context::get();
```

The SDK keeps its own values there too: `RequestId::current()` and `UserId::current()` read the context.

#### Mandatory

Every request carries a fixed set of headers, like `archetypeMandatory` in Go services. `ContextLayer` reads them into a `Mandatory` on each request, and `HttpClient` sends them on every call to another service, so the whole chain of services sees the same values:

| Header | Field |
|---|---|
| `x-request-id` | `request_id` (the generated id when the client sent none) |
| `accept-language` | `accept_language` |
| `x-user-id` | `user_id` |
| `x-platform` | `platform` |
| `x-app-version` | `app_version` |

```rust
use asnoryn::Mandatory;
use asnoryn::http::middleware::{ContextLayer, RequestIdLayer};

let app = Router::new()
    .route("/orders/{id}", get(show_order))
    .layer(ContextLayer::new())
    .layer(RequestIdLayer::new());

// anywhere in the request: handler, usecase, repository
let language = Mandatory::current().and_then(|m| m.accept_language);
```

The list is fixed: no other incoming header is read into `Mandatory` or forwarded. For values of your own, `ContextLayer::extract` stores what its function builds from the request headers (`.extract(Tenant::from_headers)`, read with `context::get::<Tenant>()`); those headers are not forwarded.

- `RequestIdLayer`, `RequireUserIdLayer` and `ContextLayer` all open the context; without any of them, `context::insert` returns `false` and stores nothing. Only `ContextLayer` fills `Mandatory`.
- Values are keyed by type, one value per type: wrap plain values in your own type (`TenantId` rather than `String`). Read values must be `Clone`.
- The context follows the request across `.await`. A `tokio::spawn`ed task runs elsewhere; carry the context (and the log span) along:

  ```rust
  use asnoryn::prelude::*;   // ContextExt
  use tracing::Instrument;

  tokio::spawn(send_email(user).in_current_context().in_current_span());
  ```

### HTTP client

With the `client` feature, `HttpClient` calls other services. Every call carries the current request's ids, so the other service's logs and spans belong to the same request:

- `x-request-id` from [`RequestId::current()`](#http-middleware), unless you set the header yourself;
- the [`Mandatory`](#mandatory) headers (`accept-language`, `x-user-id`, `x-platform`, `x-app-version`), with `ContextLayer`; `x-user-id` lets a service behind `RequireUserIdLayer` accept the call;
- with `otel`, a `traceparent` header, so the other service's `HttpTraceLayer` continues the same trace.

No other incoming header is forwarded, so tokens such as `authorization` never reach another service. A header you set on the request yourself always wins.

For a third-party API, which should not see internal values such as `x-user-id`, turn forwarding off: then none of the headers above are added. Do it for the whole client, or for one call; the `http.client` span and `call finished` log stay either way:

```rust
// every call of this client (or from env: PAYMENT_FORWARD_HEADERS=false)
let payments = HttpClient::builder()
    .base_url("https://api.payment.example")
    .forward_headers(false)
    .build()?;

// one call only; `.forward_headers(true)` does the opposite on a silent client
let rates = users.get("https://api.rates.example/today").forward_headers(false).send().await?;
```

To give each endpoint its own options, keep one shared client (one connection pool) and derive a client from it in the endpoint, like `WebClientFactory.Create(option)` in Go. Deriving only clones the client, so it is fine on every call:

```rust
let shared = HttpClient::new(); // e.g. in your resources, built once

// inside an endpoint
let client = shared
    .with_base_url(&config.base_url)
    .with_timeout(Duration::from_secs(2))
    .with_forward_headers(false);
let rates: Rates = client.get("/today").send().await?.json().await?;
```

```rust
use asnoryn::http::client::{HttpClient, HttpClientConfig};

// Once per target service; clones share one connection pool.
let users = HttpClient::builder()
    .base_url("http://user-service:8080")
    .timeout(Duration::from_secs(5))
    .build()?;
// or from env: USER_SERVICE_BASE_URL, USER_SERVICE_TIMEOUT_SECS, USER_SERVICE_FORWARD_HEADERS
let users = HttpClient::from_config(&Config::load_prefixed::<HttpClientConfig>("USER_SERVICE_")?)?;

let user: User = users
    .get(format!("/users/{id}"))
    .bearer_auth(token)
    .send()
    .await?
    .error_for_status()?
    .json()
    .await?;
```

Logs from both services then share `request_id` and `trace_id`, and the call shows up as an `http.client` span between them:

```text
INFO orders: loading buyer           request_id=abc-123 trace_id=4bf92f35… span=http.request
INFO users: loading user             request_id=abc-123 trace_id=4bf92f35… span=http.request
INFO call finished status=200 latency_ms=1 request_id=abc-123 trace_id=4bf92f35… span="http.request > http.client"
```

- `get` / `post` / `put` / `patch` / `delete` take a full URL, or a path joined to the base URL.
- `send()` returns `reqwest::Response`. Like `reqwest`, a 4xx/5xx response is `Ok`; call `error_for_status()` to turn it into an error.
- Each call logs `call finished` with `status` and `latency_ms`, at `ERROR` for 5xx and failed calls. Only the path is logged, never the query string.
- Settings that have no method of their own go through `map`, on both the builder and a request: `.map(|r| r.basic_auth("user", Some("pass")))`. `reqwest` is re-exported as `asnoryn::http::client::reqwest`.
- Inside `tokio::spawn` there is no current request unless the task is wrapped with [`.in_current_context()`](#context).
- Calls use HTTP/1.1.

### Queue

With the `queue` feature, `asnoryn::queue` publishes and consumes messages of any `serde` type, as JSON. The driver comes from `QUEUE_DRIVER`: `rabbitmq`, or `noop` to run without a broker (publishing drops messages, consuming waits forever).

```rust
use asnoryn::queue::{self, ConsumeOptions, Message, QueueConfig};

let queue = queue::connect(&Config::load_prefixed::<QueueConfig>("QUEUE_")?).await?;

// in a request handler
queue.publish("orders.created", &OrderCreated { id: 7 }).await?;

// in the worker; returns only when the connection closes, so run it in its own task
let options = ConsumeOptions::new()
    .max_attempts(5)                      // default 3
    .retry_delay(Duration::from_secs(30)) // default 10 s
    .prefetch(20);                        // messages handled at once, default 10
queue
    .consume("orders.created", options, |message: Message<OrderCreated>| async move {
        send_receipt(message.payload).await // Result<(), E>; Err = retry
    })
    .await?;
```

#### Request id and trace

Each message carries the publishing request's [Mandatory](#context) values (`x-request-id`, `x-user-id`, `accept-language`, `x-platform`, `x-app-version`). The consumer restores them in the request context, so inside the handler:

- `Mandatory::current()` returns them;
- logs carry `request_id`, through the `queue.process` span; a message published outside a request gets a new id;
- `HttpClient` calls forward them, and messages published from the handler carry them on.

With the `otel` feature, the message also carries `traceparent`. The consumer's `"{queue} process"` span continues the trace, so Tempo shows the HTTP request, the `"{queue} publish"` span and every processing attempt in one trace.

#### Retry, DLX and DLQ

For a queue named `orders.created`, the RabbitMQ driver declares:

| Name | Kind | Role |
|---|---|---|
| `orders.created` | queue | What consumers read. Messages it rejects dead-letter to the DLX. |
| `orders.created.retry` | queue | No consumer. A failed message waits there for the retry delay, then dead-letters back to `orders.created`. |
| `orders.created.dlx` | direct exchange | Dead letter exchange, routing to the DLQ. |
| `orders.created.dlq` | queue | Messages that failed every attempt, kept for inspection or replay. |

```
publish ─▶ orders.created ─ Ok ─────────────────────▶ ack
                │  Err, attempt < max_attempts
                ├─▶ orders.created.retry ─(retry_delay)─▶ orders.created
                │  Err on the last attempt, or a payload that is not valid JSON for T
                └─▶ orders.created.dlx ─▶ orders.created.dlq
```

- Each message is processed at least once: the original is acked only after the broker confirmed the retry or DLQ copy. If that copy fails, the message is requeued instead of lost, so handlers should be idempotent.
- `Message::attempt` is 1 on the first delivery; the `x-attempt` header carries it across retries.
- A DLQ message keeps the original body and headers (including `x-request-id` and `traceparent`), plus `x-error` (the handler's error), `x-attempt` and `x-original-queue`.
- A panicking handler counts as a failed attempt.
- The topology's arguments do not depend on consumer settings, so publishers and consumers with different retry delays can both declare it. `queue.declare("orders.created")` creates it at startup; `publish` and `consume` call it too.
- The connection reconnects on its own after a network failure.

Implement `QueueDriver` to add another broker; `publish` and `consume` then work on it unchanged.

### Scheduler

With the `scheduler` feature, `asnoryn::scheduler` runs cron jobs:

```rust
use asnoryn::scheduler::{Job, Scheduler, SchedulerConfig};

let mut scheduler = Scheduler::new(&Config::load_prefixed::<SchedulerConfig>("SCHEDULER_")?)?;
scheduler
    .add(Job::new("cleanup-sessions", "*/5 * * * *", cleanup_sessions))?
    .add(Job::new("daily-report", "0 7 * * *", send_daily_report).timeout(Duration::from_secs(300)))?
    .add(Job::new("heartbeat", "*/10 * * * * *", heartbeat))?; // 6 fields: seconds first

scheduler.run_until(async { let _ = tokio::signal::ctrl_c().await; }).await;
```

A job's handler is any `Fn() -> impl Future<Output = Result<(), E>>`, usually an `async fn`.

#### Configuring from env

Schedules in code are defaults; env changes them without a code change:

| Variable | Effect |
|---|---|
| `SCHEDULER_TIMEZONE=Asia/Jakarta` | Schedules are evaluated in this timezone (default `UTC`). |
| `SCHEDULER_ENABLED=false` | No job runs, e.g. on every replica but the one meant to run them. |
| `SCHEDULER_JOB_DAILY_REPORT="0 9 * * *"` | Replaces the schedule of the `daily-report` job. The name is upper-cased, and characters other than letters and digits become `_`. |
| `SCHEDULER_JOB_DAILY_REPORT=off` | Disables that job (`off`, `disabled` or `false`). |

An invalid schedule or timezone fails `add` / `Scheduler::new` at startup, not at the first run.

#### Runs

- Each run gets a new request id: it is in every log of the run as `request_id`, in `Mandatory::current()`, and so in `HttpClient` calls and queue messages made by the job.
- With the `otel` feature, each run is a root `"{job} run"` span: its own trace in Tempo, with `trace_id` in its logs.
- Each run logs `job finished` with `latency_ms`, or `job failed: <error>` at `ERROR`. A failed, timed-out or panicking run does not stop the job's schedule.
- A run still going when the next one is due makes that next run skip, with a warning. Use `Job::allow_overlap()` to run them side by side.
- `Job::timeout(duration)` cancels a run that takes longer and counts it as failed.
- `run_until(shutdown)` stops starting runs when `shutdown` completes, then waits for the running ones. `run()` runs until the process ends.
- Missed runs (while the process was down) are not caught up.
- Every replica of a service runs every job. Until a distributed lock exists, set `SCHEDULER_ENABLED=false` on all replicas but one, or run the scheduler in its own single-replica deployment.

### Without facades

Every component also works as a plain value you pass around, which suits dependency injection and tests:

```rust
use asnoryn::cache::{self, Cache, CacheConfig};

let cache: Cache = cache::connect(&Config::load_prefixed::<CacheConfig>("CACHE_")?).await?;
```

### Custom drivers

Implement `CacheStore` or `DatabaseConnection` to plug in your own backend:

```rust
use asnoryn::cache::{Cache, CacheStore};

struct MemoryCache { /* ... */ }

#[async_trait::async_trait]
impl CacheStore for MemoryCache { /* name, ping, get, set, delete */ }

let cache: Cache = std::sync::Arc::new(MemoryCache { /* ... */ });
```

Custom drivers are created in code. They cannot be selected through `CACHE_DRIVER` / `DB_DRIVER`.

## Examples

Run from the repository root:

```bash
ENV_FILE=crates/asnoryn/examples/.env.example cargo run -p asnoryn --example facades
```

| Example | Shows |
|---|---|
| [`config`](crates/asnoryn/examples/config.rs) | Binding env vars into a struct |
| [`logging`](crates/asnoryn/examples/logging.rs) | Macros, `#[instrument]` and the `Log` facade |
| [`cache`](crates/asnoryn/examples/cache.rs) | Cache-aside pattern without facades |
| [`database`](crates/asnoryn/examples/database.rs) | Connecting and querying through the pool |
| [`facades`](crates/asnoryn/examples/facades.rs) | Booting once and using every facade |
| [`http_request_id`](crates/asnoryn/examples/http_request_id.rs) | Request ID middleware in an axum server |
| [`http_response`](crates/asnoryn/examples/http_response.rs) | Standard JSON responses, pagination, app and validation errors |
| [`http_auth`](crates/asnoryn/examples/http_auth.rs) | Public and protected routes with `RequireUserIdLayer` |
| [`http_trace`](crates/asnoryn/examples/http_trace.rs) | Request spans exported to Tempo / Jaeger; needs `--features otel` |
| [`scheduler`](crates/asnoryn/examples/scheduler.rs) | Cron jobs with failures, timeouts, skipped overlaps and env overrides; needs `--features scheduler` |
| [`queue`](crates/asnoryn/examples/queue.rs) | Publishing from a request and consuming with retry and DLQ; needs `--features queue` and RabbitMQ |
| [`http_client`](crates/asnoryn/examples/http_client.rs) | One service calling another with the same request id and trace; needs `--features client` (and `otel` for the trace) |

The example env file uses the `noop` drivers, so every example runs without any server. Switch the drivers in that file to try a real backend.

## Development

```bash
cargo test --workspace
cargo test --workspace --all-features
cargo clippy --workspace --all-targets --all-features
```

Tests against real backends are skipped unless these variables are set:

```bash
TEST_POSTGRES_URL=postgres://... TEST_MYSQL_URL=mysql://... cargo test -p asnoryn-database
TEST_REDIS_URL=redis://127.0.0.1:6379 TEST_MEMCACHED_URL=tcp://127.0.0.1:11211 cargo test -p asnoryn-cache
```

## License

MIT
