//! The three log line formats. They read span fields stored as JSON (`JsonFields`)
//! and collect them the same way:
//!
//! - fields of every active span and of the event are merged; an inner span or
//!   the event wins over an outer span;
//! - `request_id`, `trace_id` and `user_id` come first;
//! - `otel.*` fields are left out: they only matter to trace exporters.

mod compact;
mod json;
mod pretty;

use std::borrow::Cow;
use std::fmt;

use serde_json::{Map, Value};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::fmt::format::{JsonFields, Writer};
use tracing_subscriber::fmt::time::{FormatTime, SystemTime};
use tracing_subscriber::fmt::{FmtContext, FormattedFields};
use tracing_subscriber::registry::LookupSpan;

pub(crate) use self::compact::Compact;
pub(crate) use self::json::Json;
pub(crate) use self::pretty::Pretty;

/// The ids used to follow a request; every format shows them first, in this order.
const IDS: [&str; 3] = ["request_id", "trace_id", "user_id"];

/// Event fields naming the real caller, set by wrappers such as the `asnoryn`
/// `Log` facade; they replace the event's own file and line.
const CALLER_FILE: &str = "code.filepath";
const CALLER_LINE: &str = "code.lineno";

type Fields = Vec<(String, Value)>;

fn is_hidden(key: &str) -> bool {
    key.starts_with("otel.") || key.starts_with("log.") || key.starts_with("code.")
}

struct SpanRecord {
    name: &'static str,
    fields: Fields,
}

/// Everything a format needs from one event.
struct Record {
    timestamp: String,
    level: Level,
    target: &'static str,
    message: Option<String>,
    location: Option<(String, u32)>,
    event_fields: Fields,
    /// From the root span inward.
    spans: Vec<SpanRecord>,
}

impl Record {
    fn new<S>(ctx: &FmtContext<'_, S, JsonFields>, event: &Event<'_>) -> Result<Self, fmt::Error>
    where
        S: Subscriber + for<'a> LookupSpan<'a>,
    {
        let mut spans = Vec::new();
        if let Some(scope) = ctx.event_scope() {
            for span in scope.from_root() {
                let mut fields = Fields::new();
                if let Some(formatted) = span.extensions().get::<FormattedFields<JsonFields>>() {
                    // Empty for a span without fields.
                    if let Ok(map) = serde_json::from_str::<Map<String, Value>>(formatted) {
                        fields.extend(map.into_iter().filter(|(key, _)| !is_hidden(key)));
                    }
                }
                spans.push(SpanRecord {
                    name: span.name(),
                    fields,
                });
            }
        }

        let mut visitor = EventVisitor::default();
        event.record(&mut visitor);

        let metadata = event.metadata();
        let location = match (visitor.caller_file, visitor.caller_line) {
            (Some(file), Some(line)) => Some((file, line)),
            _ => metadata.file().zip(metadata.line()).map(|(f, l)| (f.to_string(), l)),
        };

        let mut timestamp = String::new();
        SystemTime.format_time(&mut Writer::new(&mut timestamp))?;

        Ok(Self {
            timestamp,
            level: *metadata.level(),
            target: metadata.target(),
            message: visitor.message,
            location,
            event_fields: visitor.fields,
            spans,
        })
    }

    /// All span and event fields, split into the request ids and the rest.
    fn ids_and_fields(&self) -> (Fields, Fields) {
        let all = self.spans.iter().flat_map(|span| &span.fields);
        let mut fields = merge(all.chain(&self.event_fields));
        let ids = take_ids(&mut fields);
        (ids, fields)
    }

    fn span_path(&self) -> Option<String> {
        let names: Vec<_> = self.spans.iter().map(|span| span.name).collect();
        (!names.is_empty()).then(|| names.join(" > "))
    }
}

/// Keeps first-seen order; a later value for the same key replaces the earlier one.
fn merge<'a>(fields: impl Iterator<Item = &'a (String, Value)>) -> Fields {
    let mut merged = Fields::new();
    for (key, value) in fields {
        match merged.iter_mut().find(|(existing, _)| existing == key) {
            Some((_, existing)) => *existing = value.clone(),
            None => merged.push((key.clone(), value.clone())),
        }
    }
    merged
}

/// Removes the `IDS` from `fields` and returns them in `IDS` order.
fn take_ids(fields: &mut Fields) -> Fields {
    IDS.iter()
        .filter_map(|id| {
            let index = fields.iter().position(|(key, _)| key == id)?;
            Some(fields.remove(index))
        })
        .collect()
}

/// A value as plain text: strings without quotes, everything else as JSON.
fn text(value: &Value) -> Cow<'_, str> {
    match value {
        Value::String(text) => Cow::Borrowed(text),
        other => Cow::Owned(other.to_string()),
    }
}

/// Wraps text in an ANSI style when the writer supports colors.
struct Paint<'a, T: fmt::Display + ?Sized> {
    style: &'static str,
    text: &'a T,
    ansi: bool,
}

fn paint<'a, T: fmt::Display + ?Sized>(ansi: bool, style: &'static str, text: &'a T) -> Paint<'a, T> {
    Paint { style, text, ansi }
}

impl<T: fmt::Display + ?Sized> fmt::Display for Paint<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ansi {
            write!(f, "\x1b[{}m{}\x1b[0m", self.style, self.text)
        } else {
            write!(f, "{}", self.text)
        }
    }
}

const BOLD: &str = "1";
const DIM: &str = "2";
const ITALIC: &str = "3";

fn level_style(level: Level) -> &'static str {
    match level {
        Level::TRACE => "35",
        Level::DEBUG => "34",
        Level::INFO => "32",
        Level::WARN => "33",
        Level::ERROR => "31",
    }
}

#[derive(Default)]
struct EventVisitor {
    message: Option<String>,
    caller_file: Option<String>,
    caller_line: Option<u32>,
    fields: Fields,
}

impl EventVisitor {
    fn add(&mut self, field: &Field, value: Value) {
        match field.name() {
            "message" => self.message = Some(text(&value).into_owned()),
            CALLER_FILE => self.caller_file = Some(text(&value).into_owned()),
            CALLER_LINE => self.caller_line = value.as_u64().and_then(|line| line.try_into().ok()),
            name if is_hidden(name) => {}
            name => self.fields.push((name.to_string(), value)),
        }
    }
}

impl Visit for EventVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.add(field, Value::from(value));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.add(field, Value::from(value));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.add(field, Value::from(value));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.add(field, Value::from(value));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.add(field, Value::from(value));
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.add(field, Value::from(value.to_string()));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.add(field, Value::from(format!("{value:?}")));
    }
}
