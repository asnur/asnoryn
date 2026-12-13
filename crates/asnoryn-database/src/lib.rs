mod mysql;
mod noop;
mod postgres;

use std::fmt;
use std::sync::Arc;

use asnoryn_core::error::Result;
use async_trait::async_trait;
use serde::Deserialize;
use sqlx::{MySqlPool, PgPool};

pub use crate::mysql::MysqlDatabase;
pub use crate::noop::NoopDatabase;
pub use crate::postgres::PostgresDatabase;
pub use sqlx;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Driver {
    #[serde(alias = "postgresql", alias = "pg")]
    Postgres,
    Mysql,
    Noop,
}

/// Can be bound from env, e.g. `Config::load_prefixed::<DatabaseConfig>("DB_")`
/// reads `DB_DRIVER`, `DB_URL`, `DB_MAX_CONNECTIONS`, ...
#[derive(Clone, Deserialize)]
pub struct DatabaseConfig {
    pub driver: Driver,
    /// Not needed for the `noop` driver.
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_max_connections")]
    pub max_connections: u32,
    #[serde(default)]
    pub min_connections: u32,
    #[serde(default = "default_acquire_timeout_secs")]
    pub acquire_timeout_secs: u64,
}

/// Hides `url`, which usually carries the password.
impl fmt::Debug for DatabaseConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DatabaseConfig")
            .field("driver", &self.driver)
            .field("url", &"<redacted>")
            .field("max_connections", &self.max_connections)
            .field("min_connections", &self.min_connections)
            .field("acquire_timeout_secs", &self.acquire_timeout_secs)
            .finish()
    }
}

fn default_max_connections() -> u32 {
    10
}

fn default_acquire_timeout_secs() -> u64 {
    30
}

/// Implement this to add a custom database driver.
#[async_trait]
pub trait DatabaseConnection: Send + Sync {
    /// Driver name, e.g. `"postgres"`.
    fn name(&self) -> &'static str;

    async fn ping(&self) -> Result<()>;

    async fn close(&self);

    /// The sqlx pool for running queries, only on the Postgres driver.
    fn postgres(&self) -> Option<&PgPool> {
        None
    }

    /// The sqlx pool for running queries, only on the Mysql driver.
    fn mysql(&self) -> Option<&MySqlPool> {
        None
    }
}

pub type Database = Arc<dyn DatabaseConnection>;

pub async fn connect(config: &DatabaseConfig) -> Result<Database> {
    Ok(match config.driver {
        Driver::Postgres => Arc::new(PostgresDatabase::connect(config).await?),
        Driver::Mysql => Arc::new(MysqlDatabase::connect(config).await?),
        Driver::Noop => Arc::new(NoopDatabase),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(driver: Driver, url: &str) -> DatabaseConfig {
        DatabaseConfig {
            driver,
            url: url.to_string(),
            max_connections: 1,
            min_connections: 0,
            acquire_timeout_secs: 1,
        }
    }

    #[tokio::test]
    async fn connect_fails_with_invalid_url() {
        let result = connect(&config(Driver::Postgres, "not-a-url")).await;
        assert!(result.is_err_and(|e| e.to_string().contains("Postgres")));
    }

    #[test]
    fn debug_hides_url() {
        let debug = format!(
            "{:?}",
            config(Driver::Postgres, "postgres://app:s3cret@db/app")
        );
        assert!(!debug.contains("s3cret"), "{debug}");
    }

    #[tokio::test]
    async fn connect_noop_without_url() {
        let db = connect(&config(Driver::Noop, "")).await.unwrap();
        assert_eq!(db.name(), "noop");
        assert!(db.postgres().is_none() && db.mysql().is_none());
        db.ping().await.unwrap();
        db.close().await;
    }

    #[tokio::test]
    async fn connect_postgres_from_env() {
        let Ok(url) = std::env::var("TEST_POSTGRES_URL") else {
            return;
        };

        let db = connect(&config(Driver::Postgres, &url)).await.unwrap();
        assert_eq!(db.name(), "postgres");
        assert!(db.postgres().is_some());
        db.ping().await.unwrap();
        db.close().await;
    }

    #[tokio::test]
    async fn connect_mysql_from_env() {
        let Ok(url) = std::env::var("TEST_MYSQL_URL") else {
            return;
        };

        let db = connect(&config(Driver::Mysql, &url)).await.unwrap();
        assert_eq!(db.name(), "mysql");
        assert!(db.mysql().is_some());
        db.ping().await.unwrap();
        db.close().await;
    }
}
