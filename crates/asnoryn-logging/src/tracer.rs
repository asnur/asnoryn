use std::fmt;
use std::time::Duration;

use asnoryn_core::error::{AsnorynError, Result};
use opentelemetry::KeyValue;
use opentelemetry::global;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::{Protocol, SpanExporter, WithExportConfig};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{Sampler, SdkTracerProvider};
use serde::Deserialize;
use tracing::Subscriber;
use tracing_subscriber::Layer;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::registry::LookupSpan;

/// Can be bound from env, e.g. `Config::load_prefixed::<TracingConfig>("TRACING_")`
/// reads `TRACING_ENABLED`, `TRACING_ENDPOINT`, `TRACING_SERVICE_NAME`, ...
/// Every field has a default, and export is off unless `enabled` is set.
#[derive(Clone, Deserialize)]
pub struct TracingConfig {
    #[serde(default)]
    pub enabled: bool,
    /// OTLP/HTTP base URL, e.g. `http://localhost:4318`; `/v1/traces` is appended
    /// when missing. Plain HTTP only.
    #[serde(default = "default_endpoint")]
    pub endpoint: String,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    /// Share of new traces to keep, `0.0` to `1.0`. Requests with a `traceparent`
    /// header follow the caller's sampling decision instead.
    #[serde(default = "default_sample_rate")]
    pub sample_rate: f64,
    /// `service.name` in the trace backend; `unknown_service` when empty.
    #[serde(default)]
    pub service_name: String,
    /// `service.version` in the trace backend; left out when empty.
    #[serde(default)]
    pub service_version: String,
}

/// Hides `endpoint`, which may carry credentials (`http://user:password@host`).
impl fmt::Debug for TracingConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TracingConfig")
            .field("enabled", &self.enabled)
            .field("endpoint", &"<redacted>")
            .field("timeout_secs", &self.timeout_secs)
            .field("sample_rate", &self.sample_rate)
            .field("service_name", &self.service_name)
            .field("service_version", &self.service_version)
            .finish()
    }
}

fn default_endpoint() -> String {
    "http://localhost:4318".to_string()
}

fn default_timeout_secs() -> u64 {
    10
}

fn default_sample_rate() -> f64 {
    1.0
}

impl Default for TracingConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: default_endpoint(),
            timeout_secs: default_timeout_secs(),
            sample_rate: default_sample_rate(),
            service_name: String::new(),
            service_version: String::new(),
        }
    }
}

impl TracingConfig {
    /// The full OTLP traces URL.
    pub fn traces_endpoint(&self) -> String {
        let base = self.endpoint.trim_end_matches('/');
        if base.ends_with("/v1/traces") {
            base.to_string()
        } else {
            format!("{base}/v1/traces")
        }
    }
}

/// Handle to the span exporter started by
/// [`init_with_tracing`](crate::init_with_tracing). Cheap to clone; when tracing is
/// disabled every method is a no-op.
#[derive(Debug, Clone, Default)]
pub struct Tracer {
    provider: Option<SdkTracerProvider>,
}

impl Tracer {
    pub(crate) fn new(config: &TracingConfig) -> Result<Self> {
        // W3C `traceparent`, so a request joins the caller's trace. Set even when
        // export is off, so this service still forwards the header it received.
        global::set_text_map_propagator(TraceContextPropagator::new());

        if !config.enabled {
            return Ok(Self::default());
        }

        if !(0.0..=1.0).contains(&config.sample_rate) {
            return Err(AsnorynError::Config(format!(
                "Invalid tracing sample rate {}: expected 0.0 to 1.0",
                config.sample_rate
            )));
        }

        let exporter = SpanExporter::builder()
            .with_http()
            .with_protocol(Protocol::HttpBinary)
            .with_endpoint(config.traces_endpoint())
            .with_timeout(Duration::from_secs(config.timeout_secs))
            .build()
            .map_err(|e| AsnorynError::Logging(format!("Failed to build span exporter: {e}")))?;

        let service_name = match config.service_name.as_str() {
            "" => "unknown_service",
            name => name,
        };
        let mut resource = Resource::builder().with_service_name(service_name.to_string());
        if !config.service_version.is_empty() {
            resource = resource.with_attribute(KeyValue::new(
                "service.version",
                config.service_version.clone(),
            ));
        }

        let provider = SdkTracerProvider::builder()
            .with_batch_exporter(exporter)
            .with_sampler(Sampler::ParentBased(Box::new(Sampler::TraceIdRatioBased(
                config.sample_rate,
            ))))
            .with_resource(resource.build())
            .build();

        Ok(Self {
            provider: Some(provider),
        })
    }

    pub fn is_enabled(&self) -> bool {
        self.provider.is_some()
    }

    /// Turns `tracing` spans into OpenTelemetry spans; `None` when disabled.
    pub(crate) fn layer<S>(&self) -> Option<Box<dyn Layer<S> + Send + Sync>>
    where
        S: Subscriber + for<'a> LookupSpan<'a> + Send + Sync,
    {
        let provider = self.provider.as_ref()?;
        let layer = tracing_opentelemetry::layer()
            .with_tracer(provider.tracer("asnoryn"))
            // The exporter's HTTP client emits spans while sending a batch; exporting
            // those would start another send, in a loop.
            .with_filter(filter_fn(|metadata| !is_exporter_target(metadata.target())));
        Some(layer.boxed())
    }

    /// For libraries that create spans through `opentelemetry::global`.
    pub(crate) fn set_global(&self) {
        if let Some(provider) = &self.provider {
            global::set_tracer_provider(provider.clone());
        }
    }

    /// Send the spans still buffered and stop the exporter; call once before exit.
    /// Blocks for up to `timeout_secs` while sending.
    pub fn shutdown(&self) -> Result<()> {
        match &self.provider {
            Some(provider) => provider
                .shutdown()
                .map_err(|e| AsnorynError::Logging(format!("Failed to shut down tracer: {e}"))),
            None => Ok(()),
        }
    }
}

fn is_exporter_target(target: &str) -> bool {
    let krate = target.split("::").next().unwrap_or(target);
    matches!(krate, "hyper" | "hyper_util" | "h2" | "reqwest") || krate.starts_with("opentelemetry")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traces_endpoint_appends_path_once() {
        let mut config = TracingConfig::default();
        assert_eq!(config.traces_endpoint(), "http://localhost:4318/v1/traces");

        config.endpoint = "http://tempo:4318/v1/traces/".to_string();
        assert_eq!(config.traces_endpoint(), "http://tempo:4318/v1/traces");
    }

    #[test]
    fn disabled_tracer_is_noop() {
        let tracer = Tracer::new(&TracingConfig::default()).unwrap();
        assert!(!tracer.is_enabled());
        tracer.shutdown().unwrap();
    }

    #[test]
    fn debug_hides_endpoint() {
        let config = TracingConfig {
            endpoint: "http://app:s3cret@collector:4318".to_string(),
            ..Default::default()
        };
        let debug = format!("{config:?}");
        assert!(!debug.contains("s3cret"), "{debug}");
    }

    #[test]
    fn rejects_invalid_sample_rate() {
        let config = TracingConfig {
            enabled: true,
            sample_rate: 1.5,
            ..Default::default()
        };
        assert!(Tracer::new(&config).is_err_and(|e| e.to_string().contains("sample rate")));
    }

    #[test]
    fn exporter_targets_are_filtered() {
        assert!(is_exporter_target("hyper_util::client::legacy"));
        assert!(is_exporter_target("opentelemetry_sdk::trace"));
        assert!(is_exporter_target("reqwest"));
        assert!(!is_exporter_target("my_app::handlers"));
        assert!(!is_exporter_target("hyperion"));
    }
}
