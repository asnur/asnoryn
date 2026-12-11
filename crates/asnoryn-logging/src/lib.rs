//! Logger setup on top of `tracing`, plus OpenTelemetry trace export with the `otel` feature.

mod format;
#[cfg(feature = "otel")]
mod tracer;

use std::fmt;
use std::io::IsTerminal;
use std::str::FromStr;

use asnoryn_core::error::{AsnorynError, Result};
use serde::{Deserialize, Deserializer};
use tracing::Subscriber;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::JsonFields;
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
        .with(stdout_layer(config.format))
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
        .with(stdout_layer(config.format))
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

/// Colors only when stdout is a terminal, so files and log collectors get plain text.
fn stdout_layer<S>(format: Format) -> Box<dyn Layer<S> + Send + Sync>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fmt_layer(format, std::io::stdout, std::io::stdout().is_terminal())
}

fn fmt_layer<S, W>(format: Format, writer: W, ansi: bool) -> Box<dyn Layer<S> + Send + Sync>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    W: for<'w> MakeWriter<'w> + Send + Sync + 'static,
{
    // Every format reads span fields as JSON, see `format/mod.rs`.
    let layer = tracing_subscriber::fmt::layer()
        .with_writer(writer)
        .with_ansi(ansi)
        .fmt_fields(JsonFields::new());

    match format {
        Format::Pretty => layer.event_format(format::Pretty).boxed(),
        Format::Compact => layer.event_format(format::Compact).boxed(),
        Format::Json => layer.event_format(format::Json).boxed(),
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

    /// Runs `f` with the logger in `format`, without colors, and returns its output.
    fn output(format: Format, f: impl FnOnce()) -> String {
        let logs = Captured::default();
        let writer = logs.clone();
        let subscriber =
            tracing_subscriber::registry().with(fmt_layer(format, move || writer.clone(), false));
        tracing::subscriber::with_default(subscriber, f);

        String::from_utf8(logs.0.lock().unwrap().clone()).unwrap()
    }

    fn json_line(f: impl FnOnce()) -> String {
        output(Format::Json, f).trim().to_string()
    }

    /// The shape of a request: an HTTP span with `otel.*` fields and a `trace_id`
    /// recorded after creation, then nested usecase spans.
    fn request_scenario() {
        let http = tracing::info_span!(
            "http.request",
            otel.kind = "server",
            http.route = "/topic",
            request_id = "7d44",
            trace_id = tracing::field::Empty,
        )
        .entered();
        http.record("trace_id", "1aea");

        let _create = tracing::info_span!("usecase.topic.Create").entered();
        let _delete = tracing::info_span!("usecase.topic.Delete", topic_id = 1).entered();
        tracing::info!(target: "app", "delete topic");
    }

    fn log_inside_request() -> String {
        json_line(request_scenario)
    }

    /// Drops the leading timestamp, which differs on every run.
    fn without_timestamp(line: &str) -> &str {
        line.trim_start().split_once(' ').unwrap().1.trim_start()
    }

    #[test]
    fn compact_puts_ids_first_and_span_path_last() {
        let output = output(Format::Compact, request_scenario);

        assert_eq!(
            without_timestamp(output.trim_end()),
            r#"INFO app: delete topic request_id=7d44 trace_id=1aea http.route=/topic topic_id=1 span="http.request > usecase.topic.Create > usecase.topic.Delete""#
        );
    }

    #[test]
    fn pretty_shows_ids_on_their_own_line_without_otel_fields() {
        let output = output(Format::Pretty, request_scenario);
        let lines: Vec<&str> = output.lines().collect();

        assert_eq!(without_timestamp(lines[0]), "INFO app: delete topic");
        assert_eq!(lines[1], "    request_id: 7d44, trace_id: 1aea");
        assert!(lines[2].starts_with("    at ") && lines[2].contains("src/lib.rs:"), "{output}");
        assert_eq!(
            &lines[3..],
            [
                "    in usecase.topic.Delete with topic_id: 1",
                "    in usecase.topic.Create",
                "    in http.request with http.route: /topic",
                "", // separates events
            ]
        );
    }

    #[test]
    fn caller_fields_replace_the_location() {
        let output = output(Format::Pretty, || {
            tracing::info!(code.filepath = "src/usecase.rs", code.lineno = 22, user_id = 7, "done");
        });
        let lines: Vec<&str> = output.lines().collect();

        assert_eq!(without_timestamp(lines[0]), "INFO asnoryn_logging::tests: done");
        assert_eq!(lines[1], "    user_id: 7");
        assert_eq!(lines[2], "    at src/usecase.rs:22");
    }

    #[test]
    fn json_merges_span_fields_into_top_level() {
        let log: Value = serde_json::from_str(&log_inside_request()).unwrap();

        assert_eq!(
            log,
            json!({
                "timestamp": log["timestamp"],
                "level": "INFO",
                "message": "delete topic",
                "target": "app",
                "request_id": "7d44",
                "trace_id": "1aea",
                "http.route": "/topic",
                "topic_id": 1,
                "span": "http.request > usecase.topic.Create > usecase.topic.Delete",
            })
        );
    }

    #[test]
    fn json_puts_request_ids_first() {
        let line = log_inside_request();
        let position = |key: &str| line.find(&format!("\"{key}\"")).unwrap();

        let order = ["timestamp", "level", "message", "target", "request_id", "trace_id", "topic_id", "span"];
        assert!(order.windows(2).all(|pair| position(pair[0]) < position(pair[1])), "{line}");
    }

    #[test]
    fn json_inner_values_win_and_reserved_keys_are_renamed() {
        let line = json_line(|| {
            let _outer = tracing::info_span!("outer", status = "outer", level = "custom").entered();
            let _inner = tracing::info_span!("inner", status = "inner").entered();
            tracing::info!(user_id = 7, "done");
        });
        let log: Value = serde_json::from_str(&line).unwrap();

        assert_eq!(log["status"], "inner");
        assert_eq!(log["level"], "INFO");
        assert_eq!(log["field.level"], "custom");
        assert_eq!(log["user_id"], 7);
    }

    #[test]
    fn json_without_spans_has_no_span_key() {
        let log: Value = serde_json::from_str(&json_line(|| tracing::warn!("boot"))).unwrap();

        assert_eq!(log["message"], "boot");
        assert!(log.get("span").is_none(), "{log}");
    }
}
