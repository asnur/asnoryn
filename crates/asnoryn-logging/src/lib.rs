use asnoryn_core::error::{AsnorynError, Result};
use serde::Deserialize;
use tracing_subscriber::EnvFilter;

pub use tracing::{debug, error, info, instrument, trace, warn};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// Multi-line, colored; for local development.
    #[default]
    Pretty,
    /// One line per event.
    Compact,
    /// One JSON object per line; for log collectors in production.
    Json,
}

/// Can be bound from env, e.g. `Config::load_prefixed::<LoggingConfig>("LOG_")`
/// reads `LOG_LEVEL` and `LOG_FORMAT`. Every field has a default.
#[derive(Debug, Clone, Deserialize)]
pub struct LoggingConfig {
    /// A level (`info`) or per-module filter (`info,sqlx=warn,my_app=debug`);
    /// `off` disables logging.
    #[serde(default = "default_level")]
    pub level: String,
    #[serde(default)]
    pub format: Format,
}

fn default_level() -> String {
    "info".to_string()
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: default_level(),
            format: Format::default(),
        }
    }
}

/// Install the global logger; fails if one is already installed.
pub fn init(config: &LoggingConfig) -> Result<()> {
    let filter = EnvFilter::try_new(&config.level).map_err(|e| {
        AsnorynError::Logging(format!("Invalid log level {:?}: {e}", config.level))
    })?;

    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    let result = match config.format {
        Format::Pretty => builder.pretty().try_init(),
        Format::Compact => builder.compact().try_init(),
        Format::Json => builder.json().try_init(),
    };

    result.map_err(|e| AsnorynError::Logging(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_rejects_invalid_level() {
        let config = LoggingConfig {
            level: "info,=[".to_string(),
            ..Default::default()
        };
        assert!(init(&config).is_err_and(|e| e.to_string().contains("Invalid log level")));
    }

    #[test]
    fn init_only_once() {
        init(&LoggingConfig::default()).unwrap();
        assert!(init(&LoggingConfig::default()).is_err());
    }
}
