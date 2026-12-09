# Asnoryn

A modular Rust SDK for backend services: configuration, logging, database and cache behind one entry point, with Laravel-style facades for quick access.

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
- [x] **Config**
  - [x] Bind env vars into any `serde::Deserialize` struct (`Config::load`, `Config::load_prefixed`)
  - [x] Required, optional (`Option<T>`) and defaulted (`#[serde(default)]`) fields
  - [x] Single-value helpers (`Config::get`, `Config::require`)
  - [x] `.env` loading, with a custom file path through `ENV_FILE`
- [x] **Logging**
  - [x] Built on `tracing`, configurable through `LOG_LEVEL` and `LOG_FORMAT`
  - [x] `pretty`, `compact` and `json` output
  - [x] Per-module filters (`info,sqlx=warn`)
- [x] **Database** (`DatabaseConnection` trait)
  - [x] PostgreSQL driver (sqlx)
  - [x] MySQL driver (sqlx)
  - [x] Noop driver
  - [x] Pool settings: max/min connections, acquire timeout
- [x] **Cache** (`CacheStore` trait)
  - [x] Redis driver (auto-reconnect)
  - [x] Memcached driver
  - [x] Noop driver
  - [x] `get` / `set` with TTL / `delete` / `ping`
- [x] **Facades:** `Config`, `Log`, `DB`, `Cache`, plus the `Asnoryn` bootstrapper
- [x] **HTTP middleware** (tower layers, works with axum / tonic / hyper)
  - [x] Request ID: keeps the client's `x-request-id` or fills it with a UUID v4, and adds it to every log of that request
  - [x] Require user ID: rejects requests without `x-user-id` with `401 Unauthorized`, and adds `user_id` to every log of that request
- [x] **HTTP response format:** standard JSON envelope, pagination metadata, `HttpError` trait for app errors, `validator` integration
- [x] **Examples** for every component

### Planned

- [ ] **Queue:** background jobs
- [ ] **Scheduler:** recurring tasks
- [ ] **More HTTP middleware**
- [ ] **Macros**

## Crates

| Crate | Purpose |
|---|---|
| [`asnoryn`](crates/asnoryn) | Main entry point: re-exports every crate, the `Asnoryn` bootstrapper and facades |
| [`asnoryn-core`](crates/asnoryn-core) | Shared error and result types |
| [`asnoryn-config`](crates/asnoryn-config) | Env and `.env` loading into structs |
| [`asnoryn-logging`](crates/asnoryn-logging) | Logger setup on top of `tracing` |
| [`asnoryn-database`](crates/asnoryn-database) | PostgreSQL / MySQL / noop connections |
| [`asnoryn-cache`](crates/asnoryn-cache) | Redis / Memcached / noop cache stores |
| [`asnoryn-http`](crates/asnoryn-http) | HTTP middleware as tower layers, standard JSON response format |

Each crate can be used on its own. Most apps only need `asnoryn`.

## Installation

Asnoryn is not published to crates.io yet. Add it as a path or git dependency:

```toml
[dependencies]
asnoryn = { path = "../asnoryn/crates/asnoryn" }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
serde = { version = "1", features = ["derive"] } # only if you bind your own config structs
```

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
| `LOG_FORMAT` | `pretty`, `compact`, `json` | `pretty` |
| `DB_DRIVER` | `postgres`, `mysql`, `noop` | required |
| `DB_URL` | e.g. `postgres://user:pass@host:5432/db` | required unless `noop` |
| `DB_MAX_CONNECTIONS` | number | `10` |
| `DB_MIN_CONNECTIONS` | number | `0` |
| `DB_ACQUIRE_TIMEOUT_SECS` | seconds | `30` |
| `CACHE_DRIVER` | `redis`, `memcached`, `noop` | required |
| `CACHE_URL` | `redis://host:6379` or `tcp://host:11211` | required unless `noop` |

See [`crates/asnoryn/examples/.env.example`](crates/asnoryn/examples/.env.example) for a complete file.

## Usage

### Booting

`Asnoryn::from_env()` enables logging, database and cache from the variables above. To enable only some components, build it yourself:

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

Prefer the macros when you need structured fields or the caller's module in the output. The `Log` facade logs under the `app` target.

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
Cache::delete("user:1").await?;
```

Values are strings; serialize structured data yourself, e.g. with `serde_json`.

The Memcached driver uses a single connection shared through a lock, so it can become a bottleneck under heavy concurrency.

### HTTP middleware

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

Each request also runs inside a `request` tracing span with `request_id`, `method` and `path`, much like Go's `context`. Every log written while handling the request includes them, even from functions that never see the request:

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

The example env file uses the `noop` drivers, so every example runs without any server. Switch the drivers in that file to try a real backend.

## Development

```bash
cargo test --workspace
cargo clippy --workspace --all-targets
```

Tests against real backends are skipped unless these variables are set:

```bash
TEST_POSTGRES_URL=postgres://... TEST_MYSQL_URL=mysql://... cargo test -p asnoryn-database
TEST_REDIS_URL=redis://127.0.0.1:6379 TEST_MEMCACHED_URL=tcp://127.0.0.1:11211 cargo test -p asnoryn-cache
```

## License

MIT
