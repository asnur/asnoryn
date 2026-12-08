use asnoryn_core::error::Result;
use async_trait::async_trait;

use crate::DatabaseConnection;

/// No real connection; useful for tests or running without a database.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopDatabase;

#[async_trait]
impl DatabaseConnection for NoopDatabase {
    fn name(&self) -> &'static str {
        "noop"
    }

    async fn ping(&self) -> Result<()> {
        Ok(())
    }

    async fn close(&self) {}
}
