use std::sync::OnceLock;

use asnoryn_cache::{Cache, CacheConfig};
use asnoryn_config::Config;
use asnoryn_core::error::{AsnorynError, Result};
use asnoryn_database::{Database, DatabaseConfig};
use asnoryn_logging::LoggingConfig;

pub(crate) static DATABASE: OnceLock<Database> = OnceLock::new();
pub(crate) static CACHE: OnceLock<Cache> = OnceLock::new();

/// Boots the components you enable, so the facades can reach them.
///
/// A component that is not enabled stays unavailable: its facade returns an error.
#[derive(Debug, Default)]
pub struct Asnoryn {
    logging: Option<LoggingConfig>,
    database: Option<DatabaseConfig>,
    cache: Option<CacheConfig>,
}

impl Asnoryn {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enable every component from env: `LOG_*`, `DB_*` and `CACHE_*`.
    /// Fails if a required var such as `DB_DRIVER` or `CACHE_DRIVER` is missing.
    pub fn from_env() -> Result<Self> {
        Ok(Self::new()
            .with_logging(Config::load_prefixed("LOG_")?)
            .with_database(Config::load_prefixed("DB_")?)
            .with_cache(Config::load_prefixed("CACHE_")?))
    }

    pub fn with_logging(mut self, config: LoggingConfig) -> Self {
        self.logging = Some(config);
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

    /// Logging starts first, so connection attempts are logged. Can be called once.
    pub async fn boot(self) -> Result<()> {
        if DATABASE.get().is_some() || CACHE.get().is_some() {
            return Err(already_booted());
        }

        if let Some(config) = &self.logging {
            asnoryn_logging::init(config)?;
        }

        if let Some(config) = &self.database {
            let database = asnoryn_database::connect(config).await?;
            tracing::info!(driver = database.name(), "database connected");
            DATABASE.set(database).map_err(|_| already_booted())?;
        }

        if let Some(config) = &self.cache {
            let cache = asnoryn_cache::connect(config).await?;
            tracing::info!(driver = cache.name(), "cache connected");
            CACHE.set(cache).map_err(|_| already_booted())?;
        }

        Ok(())
    }

    /// Close database connections; call before the program exits.
    pub async fn shutdown() {
        if let Some(database) = DATABASE.get() {
            database.close().await;
        }
    }
}

fn already_booted() -> AsnorynError {
    AsnorynError::Config("Asnoryn is already booted".to_string())
}
