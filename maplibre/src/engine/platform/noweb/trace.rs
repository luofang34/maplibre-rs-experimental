//! Optional process-wide Tracy tracing subscriber installation.

/// The layer that sends spans and events to Tracy, for a host that installs its own subscriber.
#[cfg(feature = "trace")]
pub fn tracy_layer() -> tracing_tracy::TracyLayer {
    tracing_tracy::TracyLayer::default()
}

/// Installs a Tracy layer as the process-wide tracing subscriber.
///
/// Logs a warning and leaves the existing subscriber intact if a global subscriber is already
/// installed. Such a host adds [`tracy_layer`] to its subscriber instead.
#[cfg(feature = "trace")]
pub fn enable_tracing() {
    use tracing_subscriber::{layer::SubscriberExt, Registry};

    let subscriber = Registry::default().with(tracy_layer());

    if let Err(error) = tracing::subscriber::set_global_default(subscriber) {
        log::warn!("failed to install global Tracy tracing subscriber: {error}");
    }
}
