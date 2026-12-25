#[derive(Debug, thiserror::Error)]
pub enum AsnorynError {
    #[error("Configuration error: {0}")]
    Config(String),

    #[error("Database error: {0}")]
    Database(String),

    #[error("Cache error: {0}")]
    Cache(String),

    #[error("Logging error: {0}")]
    Logging(String),

    #[error("Queue error: {0}")]
    Queue(String),
}

pub type Result<T> = std::result::Result<T, AsnorynError>;
