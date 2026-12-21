use std::time::Instant;

use asnoryn_core::context::Context;
use asnoryn_core::mandatory::Mandatory;
use tracing::field::Empty;
use tracing::{Instrument, Span};
use uuid::Uuid;

use crate::Scheduled;

/// One run in a `scheduler.run` span (a root span: its own trace) and in a request
/// context whose fresh request id reaches logs, `HttpClient` calls and queue messages.
pub(crate) async fn run_once(job: &Scheduled) {
    let request_id = Uuid::new_v4().to_string();
    let span = run_span(job, &request_id);
    #[cfg(feature = "otel")]
    record_trace_id(&span);

    let context = Context::new();
    context.insert(Mandatory {
        request_id: Some(request_id),
        ..Default::default()
    });

    let run = context.enter(|| (job.handler)());
    let run = context.scope(run).instrument(span.clone());
    let start = Instant::now();

    // Its own task, so a panic fails this run instead of the scheduler.
    let mut task = tokio::spawn(run);
    let result = match job.timeout {
        None => (&mut task).await,
        Some(timeout) => match tokio::time::timeout(timeout, &mut task).await {
            Ok(result) => result,
            Err(_) => {
                task.abort();
                Ok(Err(format!("timed out after {timeout:?}")))
            }
        },
    };

    let latency_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    let _entered = span.enter();
    match result {
        Ok(Ok(())) => tracing::info!(latency_ms, "job finished"),
        Ok(Err(e)) => fail(&span, latency_ms, &e),
        Err(e) if e.is_panic() => fail(&span, latency_ms, "panicked"),
        Err(_) => fail(&span, latency_ms, "cancelled"),
    }
}

fn fail(span: &Span, latency_ms: u64, error: &str) {
    span.record("otel.status_code", "ERROR");
    tracing::error!(latency_ms, "job failed: {error}");
}

/// Named `"{job} run"` in the trace backend.
fn run_span(job: &Scheduled, request_id: &str) -> Span {
    let name = format!("{} run", job.name);
    tracing::info_span!(
        parent: None,
        "scheduler.run",
        otel.name = name.as_str(),
        otel.kind = "internal",
        otel.status_code = Empty,
        job = job.name.as_str(),
        schedule = job.schedule.as_str(),
        request_id,
        trace_id = Empty,
    )
}

#[cfg(feature = "otel")]
fn record_trace_id(span: &Span) {
    use opentelemetry::trace::{TraceContextExt, TraceId};
    use tracing_opentelemetry::OpenTelemetrySpanExt;

    let trace_id = span.context().span().span_context().trace_id();
    if trace_id != TraceId::INVALID {
        span.record("trace_id", trace_id.to_string());
    }
}
