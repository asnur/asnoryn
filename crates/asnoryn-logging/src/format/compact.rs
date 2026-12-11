//! One line per event, `key=value` style:
//!
//! ```text
//! 2026-12-10T11:21:15.723521Z  INFO app: delete topic request_id=7d44… trace_id=1aea… topic_id=1 span="http.request > usecase.topic.Delete"
//! ```

use std::borrow::Cow;
use std::fmt;

use tracing::{Event, Subscriber};
use tracing_subscriber::fmt::format::{JsonFields, Writer};
use tracing_subscriber::fmt::{FmtContext, FormatEvent};
use tracing_subscriber::registry::LookupSpan;

use super::{DIM, ITALIC, Record, level_style, paint, text};

pub(crate) struct Compact;

impl<S> FormatEvent<S, JsonFields> for Compact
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

        write!(
            writer,
            "{} {} {}:",
            paint(ansi, DIM, &record.timestamp),
            paint(ansi, level_style(record.level), &level),
            paint(ansi, DIM, record.target),
        )?;
        if let Some(message) = &record.message {
            write!(writer, " {message}")?;
        }

        let (ids, fields) = record.ids_and_fields();
        for (key, value) in ids.iter().chain(&fields) {
            write!(writer, " {}={}", paint(ansi, ITALIC, key), quote(&text(value)))?;
        }
        if let Some(path) = record.span_path() {
            write!(writer, " {}={}", paint(ansi, ITALIC, "span"), quote(&path))?;
        }
        writeln!(writer)
    }
}

/// Quotes a value only when it would otherwise be ambiguous.
fn quote(value: &str) -> Cow<'_, str> {
    let plain = !value.is_empty()
        && !value.chars().any(|c| c.is_whitespace() || c == '"' || c == '=');
    if plain {
        Cow::Borrowed(value)
    } else {
        Cow::Owned(format!("{value:?}"))
    }
}
