//! Message headers: the request's Mandatory values, the trace context, and the
//! retry bookkeeping.

use asnoryn_core::mandatory::Mandatory;
use lapin::types::{AMQPValue, FieldTable};
use tracing::Span;

/// 1-based attempt of the delivery; absent on the first one.
pub const ATTEMPT_HEADER: &str = "x-attempt";
/// Why the message ended in the DLQ.
pub const ERROR_HEADER: &str = "x-error";
/// The queue a DLQ message failed in.
pub const ORIGINAL_QUEUE_HEADER: &str = "x-original-queue";

/// Longer errors are cut, so one bad message cannot blow up the DLQ.
const MAX_ERROR_LEN: usize = 1000;

pub(super) fn get_str(headers: &FieldTable, key: &str) -> Option<String> {
    match headers.inner().get(key)? {
        AMQPValue::LongString(value) => String::from_utf8(value.as_bytes().to_vec()).ok(),
        AMQPValue::ShortString(value) => Some(value.as_str().to_string()),
        _ => None,
    }
}

pub(super) fn set_str(headers: &mut FieldTable, key: &str, value: &str) {
    headers.insert(key.into(), AMQPValue::LongString(value.into()));
}

pub(super) fn attempt(headers: &FieldTable) -> u32 {
    let attempt = match headers.inner().get(ATTEMPT_HEADER) {
        Some(AMQPValue::LongLongInt(n)) => u32::try_from(*n).ok(),
        Some(AMQPValue::LongInt(n)) => u32::try_from(*n).ok(),
        Some(AMQPValue::LongUInt(n)) => Some(*n),
        Some(AMQPValue::ShortInt(n)) => u32::try_from(*n).ok(),
        Some(AMQPValue::ShortUInt(n)) => Some(u32::from(*n)),
        _ => None,
    };
    attempt.unwrap_or(1).max(1)
}

pub(super) fn set_attempt(headers: &mut FieldTable, attempt: u32) {
    headers.insert(ATTEMPT_HEADER.into(), AMQPValue::LongLongInt(i64::from(attempt)));
}

pub(super) fn set_error(headers: &mut FieldTable, error: &str) {
    let error = match error.char_indices().nth(MAX_ERROR_LEN) {
        Some((cut, _)) => &error[..cut],
        None => error,
    };
    set_str(headers, ERROR_HEADER, error);
}

/// The Mandatory values a message carries.
pub(super) fn mandatory(headers: &FieldTable) -> Mandatory {
    Mandatory::from_lookup(|name| get_str(headers, name))
}

/// Headers of a new message: the current request's Mandatory values and, with
/// `otel`, the trace context of `span`.
pub(super) fn outgoing(span: &Span) -> FieldTable {
    let mut headers = FieldTable::default();
    if let Some(mandatory) = Mandatory::current() {
        for (name, value) in mandatory.headers() {
            set_str(&mut headers, name, value);
        }
    }

    #[cfg(feature = "otel")]
    trace::inject(span, &mut headers);
    #[cfg(not(feature = "otel"))]
    let _ = span;

    headers
}

#[cfg(feature = "otel")]
pub(super) mod trace {
    use lapin::types::FieldTable;
    use opentelemetry::propagation::{Extractor, Injector};
    use opentelemetry::trace::{TraceContextExt, TraceId};
    use tracing::Span;
    use tracing_opentelemetry::OpenTelemetrySpanExt;

    use super::{get_str, set_str};

    struct Headers<'a>(&'a mut FieldTable);

    impl Injector for Headers<'_> {
        fn set(&mut self, key: &str, value: String) {
            set_str(self.0, key, &value);
        }
    }

    struct ReadHeaders(Vec<(String, String)>);

    impl Extractor for ReadHeaders {
        fn get(&self, key: &str) -> Option<&str> {
            self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
        }

        fn keys(&self) -> Vec<&str> {
            self.0.iter().map(|(k, _)| k.as_str()).collect()
        }
    }

    /// Writes `traceparent` pointing at `span`.
    pub(in crate::rabbitmq) fn inject(span: &Span, headers: &mut FieldTable) {
        let context = span.context();
        opentelemetry::global::get_text_map_propagator(|propagator| {
            propagator.inject_context(&context, &mut Headers(headers));
        });
        record_trace_id(span);
    }

    /// Continues the publisher's trace when the message carries `traceparent`.
    pub(in crate::rabbitmq) fn join(span: &Span, headers: &FieldTable) {
        let pairs = headers
            .inner()
            .keys()
            .filter_map(|key| Some((key.as_str().to_string(), get_str(headers, key.as_str())?)))
            .collect();
        let pairs = ReadHeaders(pairs);
        let parent =
            opentelemetry::global::get_text_map_propagator(|propagator| propagator.extract(&pairs));
        // Fails only when no OpenTelemetry layer is installed; the span then stays local.
        let _ = span.set_parent(parent);
        record_trace_id(span);
    }

    fn record_trace_id(span: &Span) {
        let trace_id = span.context().span().span_context().trace_id();
        if trace_id != TraceId::INVALID {
            span.record("trace_id", trace_id.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use asnoryn_core::context::Context;

    use super::*;

    #[test]
    fn attempt_defaults_to_one_and_reads_any_integer() {
        let mut headers = FieldTable::default();
        assert_eq!(attempt(&headers), 1);

        set_attempt(&mut headers, 3);
        assert_eq!(attempt(&headers), 3);

        headers.insert(ATTEMPT_HEADER.into(), AMQPValue::LongInt(2));
        assert_eq!(attempt(&headers), 2);

        headers.insert(ATTEMPT_HEADER.into(), AMQPValue::LongInt(-5));
        assert_eq!(attempt(&headers), 1);
    }

    #[test]
    fn errors_are_cut() {
        let mut headers = FieldTable::default();
        set_error(&mut headers, &"é".repeat(MAX_ERROR_LEN + 50));
        assert_eq!(get_str(&headers, ERROR_HEADER).unwrap().chars().count(), MAX_ERROR_LEN);
    }

    #[test]
    fn mandatory_values_travel_in_headers() {
        let context = Context::new();
        context.insert(Mandatory {
            request_id: Some("abc-123".into()),
            user_id: Some("42".into()),
            ..Default::default()
        });

        let headers = context.enter(|| outgoing(&Span::none()));
        assert_eq!(get_str(&headers, "x-request-id").as_deref(), Some("abc-123"));

        let restored = mandatory(&headers);
        assert_eq!(restored.request_id.as_deref(), Some("abc-123"));
        assert_eq!(restored.user_id.as_deref(), Some("42"));
        assert_eq!(restored.platform, None);
    }

    #[cfg(feature = "otel")]
    #[test]
    fn consumer_span_continues_the_publisher_trace() {
        use opentelemetry::trace::{TraceContextExt, TracerProvider as _};
        use opentelemetry_sdk::propagation::TraceContextPropagator;
        use opentelemetry_sdk::trace::SdkTracerProvider;
        use tracing_opentelemetry::OpenTelemetrySpanExt;
        use tracing_subscriber::layer::SubscriberExt;

        opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
        let provider = SdkTracerProvider::builder().build();
        let subscriber = tracing_subscriber::registry()
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));
        let _guard = tracing::subscriber::set_default(subscriber);

        let publish = tracing::info_span!("queue.publish", trace_id = tracing::field::Empty);
        let headers = outgoing(&publish);
        let traceparent = get_str(&headers, "traceparent").expect("traceparent written");

        let process = tracing::info_span!("queue.process", trace_id = tracing::field::Empty);
        trace::join(&process, &headers);

        let published = publish.context().span().span_context().clone();
        let processed = process.context().span().span_context().clone();
        assert_eq!(processed.trace_id(), published.trace_id(), "{traceparent}");
        assert!(traceparent.contains(&published.span_id().to_string()));
    }

    #[test]
    fn outside_a_request_no_mandatory_headers() {
        let headers = outgoing(&Span::none());
        assert!(mandatory(&headers) == Mandatory::default());
    }
}
