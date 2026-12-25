use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use asnoryn_cache::{Cache, CacheConfig};
use asnoryn_config::Config;
use asnoryn_core::error::{AsnorynError, Result};
use asnoryn_database::{Database, DatabaseConfig};
use asnoryn_logging::LoggingConfig;
#[cfg(feature = "otel")]
use asnoryn_logging::{Tracer, TracingConfig};

pub(crate) static DATABASE: OnceLock<Database> = OnceLock::new();
pub(crate) static CACHE: OnceLock<Cache> = OnceLock::new();
#[cfg(feature = "otel")]
static TRACER: OnceLock<Tracer> = OnceLock::new();
/// Set while a boot runs, and for good once one published a database or cache.
static BOOTED: AtomicBool = AtomicBool::new(false);
/// Set when a boot installed the global logger but has not finished, so a retry
/// keeps that logger instead of failing to install another.
static LOGGER: AtomicBool = AtomicBool::new(false);

/// Boots the components you enable, so the facades can reach them.
///
/// A component that is not enabled stays unavailable: its facade returns an error.
#[derive(Debug, Default)]
pub struct Asnoryn {
    logging: Option<LoggingConfig>,
    #[cfg(feature = "otel")]
    tracing: Option<TracingConfig>,
    database: Option<DatabaseConfig>,
    cache: Option<CacheConfig>,
}

impl Asnoryn {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enable every component from env: `LOG_*`, `DB_*` and `CACHE_*`, plus
    /// `TRACING_*` with the `otel` feature.
    /// Fails if a required var such as `DB_DRIVER` or `CACHE_DRIVER` is missing.
    pub fn from_env() -> Result<Self> {
        let app = Self::new()
            .with_logging(Config::load_prefixed("LOG_")?)
            .with_database(Config::load_prefixed("DB_")?)
            .with_cache(Config::load_prefixed("CACHE_")?);

        #[cfg(feature = "otel")]
        let app = app.with_tracing(Config::load_prefixed("TRACING_")?);

        Ok(app)
    }

    pub fn with_logging(mut self, config: LoggingConfig) -> Self {
        self.logging = Some(config);
        self
    }

    /// Export spans over OTLP/HTTP when `config.enabled`. Logs use the logging
    /// config, or its defaults when logging was not enabled.
    #[cfg(feature = "otel")]
    pub fn with_tracing(mut self, config: TracingConfig) -> Self {
        self.tracing = Some(config);
        self
    }

    pub fn with_database(mut self, config: DatabaseConfig) -> Self {
        self.database = Some(config);
        self
    }

    pub fn with_cache(mut self, config: CacheConfig) -> Self {
        self.cache = Some(config);
        self
    }

    /// Logging starts first, so connection attempts are logged. Succeeds once; after
    /// a failure, or when cancelled (e.g. by a timeout), nothing is left connected,
    /// so it can be called again.
    pub async fn boot(self) -> Result<()> {
        if BOOTED.swap(true, Ordering::SeqCst) {
            return Err(already_booted());
        }

        let unfinished = UnfinishedBoot;
        self.connect_all().await?;
        LOGGER.store(false, Ordering::SeqCst);

        // A logging-only boot may be followed by one that connects the components.
        if DATABASE.get().is_some() || CACHE.get().is_some() {
            std::mem::forget(unfinished);
        }
        Ok(())
    }

    /// Connects everything first and publishes to the facades only when all succeeded.
    async fn connect_all(self) -> Result<()> {
        self.init_logging()?;

        let database = match &self.database {
            Some(config) => {
                let database = asnoryn_database::connect(config).await?;
                tracing::info!(driver = database.name(), "database connected");
                Some(database)
            }
            None => None,
        };

        let cache = match &self.cache {
            Some(config) => match asnoryn_cache::connect(config).await {
                Ok(cache) => {
                    tracing::info!(driver = cache.name(), "cache connected");
                    Some(cache)
                }
                Err(e) => {
                    if let Some(database) = &database {
                        database.close().await;
                    }
                    return Err(e);
                }
            },
            None => None,
        };

        // `BOOTED` guarantees these are still empty.
        if let Some(database) = database {
            DATABASE.set(database).map_err(|_| already_booted())?;
        }
        if let Some(cache) = cache {
            CACHE.set(cache).map_err(|_| already_booted())?;
        }
        Ok(())
    }

    /// The logger is global and cannot be removed, so a retried boot keeps the one
    /// installed by the failed attempt.
    fn init_logging(&self) -> Result<()> {
        if LOGGER.load(Ordering::SeqCst) {
            return Ok(());
        }

        #[cfg(feature = "otel")]
        if let Some(tracing) = &self.tracing {
            let logging = self.logging.clone().unwrap_or_default();
            let tracer = asnoryn_logging::init_with_tracing(&logging, tracing)?;
            LOGGER.store(true, Ordering::SeqCst);
            return TRACER.set(tracer).map_err(|_| already_booted());
        }

        if let Some(config) = &self.logging {
            asnoryn_logging::init(config)?;
            LOGGER.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    /// Close database connections and send the spans still buffered; call before
    /// the program exits.
    pub async fn shutdown() {
        if let Some(database) = DATABASE.get() {
            database.close().await;
        }

        #[cfg(feature = "otel")]
        if let Some(Err(e)) = TRACER.get().map(Tracer::shutdown) {
            tracing::warn!("{e}");
        }
    }
}

/// Clears `BOOTED` when dropped: the boot failed, its future was cancelled, or it
/// only set up logging.
struct UnfinishedBoot;

impl Drop for UnfinishedBoot {
    fn drop(&mut self) {
        BOOTED.store(false, Ordering::SeqCst);
    }
}

fn already_booted() -> AsnorynError {
    AsnorynError::Config("Asnoryn is already booted".to_string())
}
