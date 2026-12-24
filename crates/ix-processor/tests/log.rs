use std::sync::{Arc, Mutex};

use tracing::{Event, Level, Subscriber, field::Field};
use tracing_subscriber::{
    EnvFilter, Layer, Registry,
    layer::{Context, SubscriberExt},
    registry::LookupSpan,
    reload,
};

#[link(name = "ix_test", kind = "static")]
unsafe extern "C" {
    /// Logs with the levels info and debug. Returns how often the debug argument was evaluated.
    fn ix_test_log() -> u32;
    /// Logs a warning with 2000 characters.
    fn ix_test_log_long();
}

#[derive(Clone, Debug)]
struct Record {
    level: Level,
    target: String,
    file: String,
    line: u32,
    span: Option<String>,
    message: String,
}

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<Record>>>);

impl Capture {
    fn take(&self) -> Vec<Record> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for Capture {
    fn on_event(&self, event: &Event<'_>, context: Context<'_, S>) {
        let mut message = String::new();
        event.record(&mut |field: &Field, value: &dyn std::fmt::Debug| {
            assert_eq!(field.name(), "message");
            message = format!("{value:?}");
        });
        let metadata = event.metadata();
        self.0.lock().unwrap().push(Record {
            level: *metadata.level(),
            target: metadata.target().into(),
            file: metadata.file().unwrap().into(),
            line: metadata.line().unwrap(),
            span: context.lookup_current().map(|span| span.name().into()),
            message,
        });
    }
}

// One test, because the subscriber and the handler exist once per process.
#[test]
fn native_log_statements_are_tracing_events() {
    let capture = Capture::default();
    let (filter, filter_handle) = reload::Layer::new(EnvFilter::new("info"));
    tracing::subscriber::set_global_default(Registry::default().with(filter).with(capture.clone())).unwrap();
    ix_processor::forward_to_tracing();

    let evaluated = tracing::info_span!("loop").in_scope(|| unsafe { ix_test_log() });
    assert_eq!(evaluated, 0, "the arguments of a disabled statement are not evaluated");
    let records = capture.take();
    let [record] = records.as_slice() else { panic!("{records:?}") };
    assert_eq!(record.level, Level::INFO);
    assert_eq!(record.target, "ix_native::test");
    assert_eq!(record.message, "value 42");
    assert_eq!(record.span.as_deref(), Some("loop"));
    assert_eq!(record.file, "native/test/log.cpp");
    assert!(record.line > 0);

    // A new filter also changes statements that are already registered.
    filter_handle.reload(EnvFilter::new("error,ix_native::test=debug")).unwrap();
    assert_eq!(unsafe { ix_test_log() }, 1);
    let levels: Vec<Level> = capture.take().iter().map(|record| record.level).collect();
    assert_eq!(levels, [Level::INFO, Level::DEBUG]);

    filter_handle.reload(EnvFilter::new("trace,ix_native=off")).unwrap();
    assert_eq!(unsafe { ix_test_log() }, 0);
    assert!(capture.take().is_empty());

    filter_handle.reload(EnvFilter::new("info")).unwrap();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| (0..100).for_each(|_| unsafe { ix_test_log_long() }));
        }
    });
    let records = capture.take();
    assert_eq!(records.len(), 800);
    assert!(records.iter().all(|record| record.message == "x".repeat(1024)));
}
