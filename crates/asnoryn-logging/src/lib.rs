//! Logger setup on top of `tracing`, plus OpenTelemetry trace export with the `otel` feature.

#[cfg(feature = "otel")]
mod tracer;

use std::fmt;
use std::str::FromStr;

use asnoryn_core::error::{AsnorynError, Result};
use serde::{Deserialize, Deserializer};
use tracing::Subscriber;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

pub use tracing::{debug, error, info, instrument, trace, warn};

#[cfg(feature = "otel")]
pub use crate::tracer::{Tracer, TracingConfig};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Format {
    /// Multi-line, colored; for local development.
    #[default]
    Pretty,
    /// One line per event.
    Compact,
    /// One flat JSON object per line; for log collectors in production.
    Json,
}

impl FromStr for Format {
    type Err = String;

    /// Case-insensitive: `json`, `JSON` and `Json` all work.
    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "pretty" => Ok(Self::Pretty),
            "compact" => Ok(Self::Compact),
            "json" => Ok(Self::Json),
            _ => Err(format!(
                "unknown log format `{value}`, expected one of `pretty`, `compact`, `json`"
            )),
        }
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Pretty => "pretty",
            Self::Compact => "compact",
            Self::Json => "json",
        })
    }
}

impl<'de> Deserialize<'de> for Format {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// Can be bound from env, e.g. `Config::load_prefixed::<LoggingConfig>("LOG_")`
/// reads `LOG_LEVEL` and `LOG_FORMAT`. Every field has a default.
#[derive(Debug, Clone, Deserialize)]
pub struct LoggingConfig {
    /// A level (`info`) or per-module filter (`info,sqlx=warn,my_app=debug`);
    /// `off` disables logging. With the `otel` feature it also decides which spans
    /// are exported.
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
    tracing_subscriber::registry()
        .with(filter(config)?)
        .with(fmt_layer(config.format, std::io::stdout))
        .try_init()
        .map_err(|e| AsnorynError::Logging(e.to_string()))
}

/// Same as [`init`], and also exports spans over OTLP/HTTP (Tempo, Jaeger, an
/// OpenTelemetry collector) when `tracing.enabled` is set.
///
/// Keep the returned [`Tracer`] and call [`Tracer::shutdown`] before the program
/// exits, so spans still in the buffer are sent.
#[cfg(feature = "otel")]
pub fn init_with_tracing(config: &LoggingConfig, tracing: &TracingConfig) -> Result<Tracer> {
    let filter = filter(config)?;
    let tracer = Tracer::new(tracing)?;

    let installed = tracing_subscriber::registry()
        .with(filter)
        .with(fmt_layer(config.format, std::io::stdout))
        .with(tracer.layer())
        .try_init();

    if let Err(e) = installed {
        let _ = tracer.shutdown();
        return Err(AsnorynError::Logging(e.to_string()));
    }

    tracer.set_global();
    Ok(tracer)
}

fn filter(config: &LoggingConfig) -> Result<EnvFilter> {
    EnvFilter::try_new(&config.level)
        .map_err(|e| AsnorynError::Logging(format!("Invalid log level {:?}: {e}", config.level)))
}

fn fmt_layer<S, W>(format: Format, writer: W) -> Box<dyn Layer<S> + Send + Sync>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    W: for<'w> MakeWriter<'w> + Send + Sync + 'static,
{
    let layer = tracing_subscriber::fmt::layer().with_writer(writer);
    match format {
        Format::Pretty => layer.pretty().boxed(),
        Format::Compact => layer.compact().boxed(),
        // `message` and event fields sit next to `timestamp`/`level`/`target`, so log
        // collectors can query them without a `fields.` prefix. `span` is the innermost
        // span, `spans` every span from the root, e.g. one carrying `request_id`.
        Format::Json => layer
            .json()
            .flatten_event(true)
            .with_current_span(true)
            .with_span_list(true)
            .boxed(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};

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

    #[test]
    fn level_is_case_insensitive() {
        let config = LoggingConfig {
            level: "INFO,my_app=DEBUG".to_string(),
            ..Default::default()
        };
        assert!(filter(&config).is_ok());
    }

    #[test]
    fn format_is_case_insensitive() {
        assert_eq!("JSON".parse(), Ok(Format::Json));
        assert_eq!("Compact".parse(), Ok(Format::Compact));
        assert!("xml".parse::<Format>().is_err_and(|e| e.contains("pretty")));
    }

    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().write(buf)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn json_is_flat_and_carries_spans() {
        let logs = Captured::default();
        let writer = logs.clone();
        let subscriber =
            tracing_subscriber::registry().with(fmt_layer(Format::Json, move || writer.clone()));

        tracing::subscriber::with_default(subscriber, || {
            let _request = tracing::info_span!("request", request_id = "abc-123").entered();
            let _handler = tracing::info_span!("handler").entered();
            tracing::info!(user_id = 7, "user found");
        });

        let line = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
        let log: Value = serde_json::from_str(line.trim()).unwrap();

        assert_eq!(log["level"], "INFO");
        assert_eq!(log["message"], "user found");
        assert_eq!(log["user_id"], 7);
        assert!(log.get("fields").is_none(), "{log}");
        assert_eq!(log["span"], json!({ "name": "handler" }));
        assert_eq!(
            log["spans"],
            json!([{ "name": "request", "request_id": "abc-123" }, { "name": "handler" }])
        );
    }
}
