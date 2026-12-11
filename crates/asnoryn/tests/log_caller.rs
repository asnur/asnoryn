use std::sync::{Arc, Mutex};

use asnoryn::prelude::*;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

/// Captures the `code.*` fields of every event.
#[derive(Clone, Default)]
struct Caller(Arc<Mutex<Vec<(String, u64)>>>);

impl<S: Subscriber> Layer<S> for Caller {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        #[derive(Default)]
        struct Visitor(Option<String>, Option<u64>);

        impl Visit for Visitor {
            fn record_str(&mut self, field: &Field, value: &str) {
                if field.name() == "code.filepath" {
                    self.0 = Some(value.to_string());
                }
            }

            fn record_u64(&mut self, field: &Field, value: u64) {
                if field.name() == "code.lineno" {
                    self.1 = Some(value);
                }
            }

            fn record_debug(&mut self, _field: &Field, _value: &dyn std::fmt::Debug) {}
        }

        let mut visitor = Visitor::default();
        event.record(&mut visitor);
        if let (Some(file), Some(line)) = (visitor.0, visitor.1) {
            self.0.lock().unwrap().push((file, line));
        }
    }
}

#[test]
fn log_facade_reports_its_caller() {
    let caller = Caller::default();
    let subscriber = tracing_subscriber::registry().with(caller.clone());

    let line = tracing::subscriber::with_default(subscriber, || {
        Log::info("from the test");
        line!() - 1
    });

    let calls = caller.0.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].0.ends_with("tests/log_caller.rs"), "{:?}", calls[0]);
    assert_eq!(calls[0].1, u64::from(line));
}
