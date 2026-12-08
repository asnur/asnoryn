use std::time::Duration;

use asnoryn_core::error::{AsnorynError, Result};
use async_trait::async_trait;
use sqlx::postgres::{PgPool, PgPoolOptions};

use crate::{DatabaseConfig, DatabaseConnection};

#[derive(Debug, Clone)]
pub struct PostgresDatabase {
    pool: PgPool,
}

impl PostgresDatabase {
    pub async fn connect(config: &DatabaseConfig) -> Result<Self> {
        let pool = PgPoolOptions::new()
            .max_connections(config.max_connections)
            .min_connections(config.min_connections)
            .acquire_timeout(Duration::from_secs(config.acquire_timeout_secs))
            .connect(&config.url)
            .await
            .map_err(|e| AsnorynError::Database(format!("Failed to connect to Postgres: {e}")))?;

        Ok(Self { pool })
    }

    /// The underlying pool, for running queries with sqlx.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

#[async_trait]
impl DatabaseConnection for PostgresDatabase {
    fn name(&self) -> &'static str {
        "postgres"
    }

    async fn ping(&self) -> Result<()> {
        sqlx::query("SELECT 1")
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(|e| AsnorynError::Database(e.to_string()))
    }

    async fn close(&self) {
        self.pool.close().await;
    }

    fn postgres(&self) -> Option<&PgPool> {
        Some(&self.pool)
    }
}
