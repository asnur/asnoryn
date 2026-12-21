//! Asnoryn SDK: config, logging, database and cache behind one entry point.
//!
//! ```no_run
//! use asnoryn::prelude::*;
//!
//! # async fn run() -> asnoryn::Result<()> {
//! Asnoryn::from_env()?.boot().await?;
//!
//! Log::info("booted");
//! Cache::set("greeting", "hello", None).await?;
//! DB::ping().await?;
//!
//! Asnoryn::shutdown().await;
//! # Ok(())
//! # }
//! ```

#[doc(hidden)]
pub mod __private;
mod app;
pub mod facades;

pub use asnoryn_cache as cache;
pub use asnoryn_config as config;
/// Request-scoped values, readable anywhere the request is handled:
/// `context::insert(TenantId(..))`, then `context::get::<TenantId>()`.
pub use asnoryn_core::context;
pub use asnoryn_core::error::{AsnorynError, Result};
/// Values every request carries in fixed headers (`x-request-id`, `accept-language`,
/// `x-user-id`, `x-platform`, `x-app-version`): `Mandatory::current()`.
pub use asnoryn_core::mandatory::Mandatory;
pub use asnoryn_database as database;
pub use asnoryn_http as http;
pub use asnoryn_logging as logging;
/// Caching attributes: `#[remember(key = "topic:{id}", ttl = 60)]` and
/// `#[forget(key = "topic:{id}")]`.
pub use asnoryn_macros::{forget, remember};
/// Message queues (RabbitMQ, noop) with retry and a dead letter queue.
#[cfg(feature = "queue")]
pub use asnoryn_queue as queue;
/// Cron jobs, configurable from env.
#[cfg(feature = "scheduler")]
pub use asnoryn_scheduler as scheduler;

pub use crate::app::Asnoryn;

pub mod prelude {
    pub use crate::context::{Context, ContextExt};
    pub use crate::facades::{Cache, Config, DB, Log};
    pub use crate::{Asnoryn, AsnorynError, Mandatory, Result, forget, remember};
}
