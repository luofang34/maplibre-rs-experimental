//! Remembers whether the engine warned, because it warns when it leaves something out.

use std::{
    fmt::Debug,
    sync::{Arc, OnceLock},
};

use tracing::{
    field::{Field, Visit},
    level_filters::LevelFilter,
    Event, Subscriber,
};
use tracing_subscriber::{
    filter::filter_fn,
    layer::{Context, Layer},
    registry::LookupSpan,
};

/// The first warning or error of the engine since the program started.
#[derive(Clone, Default)]
pub struct EngineWarnings(Arc<OnceLock<String>>);

impl EngineWarnings {
    pub fn first(&self) -> Option<&str> {
        self.0.get().map(String::as_str)
    }

    /// The part of the log that fills this in. Graphics libraries warn about the machine, not
    /// about the map, so they do not count.
    pub fn layer<S: Subscriber + for<'a> LookupSpan<'a>>(&self) -> impl Layer<S> {
        let from_engine = filter_fn(|metadata| {
            *metadata.level() <= LevelFilter::WARN && metadata.target().starts_with("maplibre")
        });
        Recorder(self.clone()).with_filter(from_engine.with_max_level_hint(LevelFilter::WARN))
    }
}

struct Recorder(EngineWarnings);

impl<S: Subscriber> Layer<S> for Recorder {
    fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
        let EngineWarnings(first) = &self.0;
        first.get_or_init(|| {
            let mut text = Text(event.metadata().target().to_owned());
            event.record(&mut text);
            text.0
        });
    }
}

struct Text(String);

impl Visit for Text {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.0.push_str(&format!(" {}={value:?}", field.name()));
    }
}
