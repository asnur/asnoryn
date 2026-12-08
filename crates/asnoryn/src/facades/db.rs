use asnoryn_core::error::{AsnorynError, Result};
use asnoryn_database::DatabaseConnection;
use asnoryn_database::sqlx::{MySqlPool, PgPool};

use super::not_booted;
use crate::app::DATABASE;

/// `sqlx::query("...").fetch_all(DB::postgres()?).await?`
pub struct DB;

impl DB {
    pub fn connection() -> Result<&'static dyn DatabaseConnection> {
        DATABASE
            .get()
            .map(|database| database.as_ref())
            .ok_or_else(|| not_booted("Database"))
    }

    /// Fails if the booted driver is not Postgres.
    pub fn postgres() -> Result<&'static PgPool> {
        let connection = Self::connection()?;
        connection
            .postgres()
            .ok_or_else(|| wrong_driver("postgres", connection.name()))
    }

    /// Fails if the booted driver is not Mysql.
    pub fn mysql() -> Result<&'static MySqlPool> {
        let connection = Self::connection()?;
        connection
            .mysql()
            .ok_or_else(|| wrong_driver("mysql", connection.name()))
    }

    pub async fn ping() -> Result<()> {
        Self::connection()?.ping().await
    }
}

fn wrong_driver(wanted: &str, actual: &str) -> AsnorynError {
    AsnorynError::Database(format!("Requested {wanted} pool, but the driver is {actual}"))
}
