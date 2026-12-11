//! One flat JSON object per line:
//!
//! ```json
//! {"timestamp":"…","level":"INFO","message":"delete topic","target":"app",
//!  "request_id":"7d44…","trace_id":"1aea…","topic_id":1,
//!  "span":"http.request > usecase.topic.Create > usecase.topic.Delete"}
//! ```

use std::fmt;

use serde::ser::SerializeMap;
use serde::{Serialize, Serializer as _};
use tracing::{Event, Subscriber};
use tracing_subscriber::fmt::format::{JsonFields, Writer};
use tracing_subscriber::fmt::{FmtContext, FormatEvent};
use tracing_subscriber::registry::LookupSpan;

use super::Record;

/// Keys every line has; a field with the same name is written as `field.<name>`.
const RESERVED: [&str; 5] = ["timestamp", "level", "message", "target", "span"];

pub(crate) struct Json;

impl<S> FormatEvent<S, JsonFields> for Json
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
        let (ids, fields) = record.ids_and_fields();

        let mut line = Vec::new();
        let mut serializer = serde_json::Serializer::new(&mut line);
        let mut map = serializer.serialize_map(None).map_err(|_| fmt::Error)?;

        entry(&mut map, "timestamp", &record.timestamp)?;
        entry(&mut map, "level", record.level.as_str())?;
        if let Some(message) = &record.message {
            entry(&mut map, "message", message)?;
        }
        entry(&mut map, "target", record.target)?;

        for (key, value) in ids.iter().chain(&fields) {
            if RESERVED.contains(&key.as_str()) {
                entry(&mut map, &format!("field.{key}"), value)?;
            } else {
                entry(&mut map, key, value)?;
            }
        }
        if let Some(path) = record.span_path() {
            entry(&mut map, "span", &path)?;
        }
        map.end().map_err(|_| fmt::Error)?;

        let line = std::str::from_utf8(&line).map_err(|_| fmt::Error)?;
        writeln!(writer, "{line}")
    }
}

fn entry<M: SerializeMap>(map: &mut M, key: &str, value: &(impl Serialize + ?Sized)) -> fmt::Result {
    map.serialize_entry(key, value).map_err(|_| fmt::Error)
}
