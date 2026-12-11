//! Several lines per event, for reading in a terminal:
//!
//! ```text
//!   2026-12-10T11:21:15.727037Z  INFO app: delete topic
//!     request_id: 7d44…, trace_id: 1aea…
//!     at src/internal/usecases/topic/delete.rs:22
//!     in usecase.topic.Delete with topic_id: 1
//!     in usecase.topic.Create
//!     in http.request with http.route: /topic
//! ```

use std::fmt;

use tracing::{Event, Subscriber};
use tracing_subscriber::fmt::format::{JsonFields, Writer};
use tracing_subscriber::fmt::{FmtContext, FormatEvent};
use tracing_subscriber::registry::LookupSpan;

use super::{BOLD, DIM, Fields, IDS, ITALIC, Record, level_style, paint, text};

pub(crate) struct Pretty;

impl<S> FormatEvent<S, JsonFields> for Pretty
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, JsonFields>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let record = Record::new(ctx, event)?;
        let ansi = writer.has_ansi_escapes();
        let level = format!("{:>5}", record.level);
        let not_id = |(key, _): &&(String, serde_json::Value)| !IDS.contains(&key.as_str());

        write!(
            writer,
            "  {} {} {}:",
            paint(ansi, DIM, &record.timestamp),
            paint(ansi, level_style(record.level), &level),
            paint(ansi, DIM, record.target),
        )?;
        if let Some(message) = &record.message {
            write!(writer, " {}", paint(ansi, BOLD, message))?;
        }
        let event_fields: Fields = record.event_fields.iter().filter(not_id).cloned().collect();
        if !event_fields.is_empty() {
            write!(writer, ", ")?;
            write_fields(&mut writer, ansi, &event_fields)?;
        }
        writeln!(writer)?;

        let (ids, _) = record.ids_and_fields();
        if !ids.is_empty() {
            write!(writer, "    ")?;
            write_fields(&mut writer, ansi, &ids)?;
            writeln!(writer)?;
        }

        if let Some((file, line)) = &record.location {
            writeln!(writer, "    {} {file}:{line}", paint(ansi, DIM, "at"))?;
        }

        for span in record.spans.iter().rev() {
            write!(writer, "    {} {}", paint(ansi, DIM, "in"), paint(ansi, BOLD, span.name))?;
            let fields: Fields = span.fields.iter().filter(not_id).cloned().collect();
            if !fields.is_empty() {
                write!(writer, " {} ", paint(ansi, DIM, "with"))?;
                write_fields(&mut writer, ansi, &fields)?;
            }
            writeln!(writer)?;
        }

        writeln!(writer)
    }
}

fn write_fields(writer: &mut Writer<'_>, ansi: bool, fields: &Fields) -> fmt::Result {
    for (index, (key, value)) in fields.iter().enumerate() {
        if index > 0 {
            write!(writer, ", ")?;
        }
        write!(writer, "{}: {}", paint(ansi, ITALIC, key), text(value))?;
    }
    Ok(())
}
