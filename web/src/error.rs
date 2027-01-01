//! Browser map initialization and worker errors.

use maplibre::io::apc::{CallError, ProcedureError};
pub use maplibre_web_wire::WebError;
use thiserror::Error;
use wasm_bindgen::JsValue;

/// Errors returned to JavaScript by map startup and worker execution.
#[derive(Error, Debug)]
pub enum JSError {
    #[error("map kernel configuration failed")]
    Kernel(#[from] maplibre::kernel::KernelBuildError),
    #[error(transparent)]
    Procedure(#[from] ProcedureError),
    #[error(transparent)]
    Call(#[from] CallError),
    #[error(transparent)]
    Web(#[from] WebError),
    #[cfg(feature = "renderer")]
    #[error("invalid map style: {0}")]
    InvalidStyle(#[source] serde_json::Error),
    #[cfg(feature = "renderer")]
    #[error(transparent)]
    Map(#[from] maplibre::map::MapError),
    #[cfg(feature = "winit-window")]
    #[error(transparent)]
    Host(#[from] maplibre_winit::WinitHostError),
    #[cfg(feature = "winit-window")]
    #[error("event loop closed before map initialization completed")]
    ClosedBeforeReady,
    /// The map stopped before it applied a command.
    #[cfg(feature = "renderer")]
    #[error(transparent)]
    Closed(#[from] maplibre::map::handle::MapClosed),
    /// A method of the map was called with an argument it cannot read.
    #[cfg(feature = "renderer")]
    #[error(transparent)]
    Argument(#[from] ArgumentError),
    /// A celestial input (sun/moon vector, twilight band, or disc radius) was invalid.
    #[cfg(feature = "renderer")]
    #[error(transparent)]
    Celestial(#[from] maplibre::celestial::CelestialError),
}

/// Why an argument passed from JavaScript, or a result returned to it, could not cross.
#[cfg(feature = "renderer")]
#[derive(Error, Debug)]
pub enum ArgumentError {
    /// The value has no JSON form, such as a function or a cyclic object.
    #[error("the {what} cannot be represented as JSON")]
    NotJson {
        /// What the argument is.
        what: &'static str,
    },
    /// The value is JSON of the wrong shape.
    #[error("invalid {what}")]
    Invalid {
        /// What the argument is.
        what: &'static str,
        #[source]
        source: serde_json::Error,
    },
    /// A result could not be encoded.
    #[error("encoding a result for JavaScript failed")]
    Unencodable(#[source] serde_json::Error),
}

impl From<JSError> for JsValue {
    /// The message names every cause, since JavaScript sees only this string.
    fn from(val: JSError) -> Self {
        let mut message = val.to_string();
        let mut source = std::error::Error::source(&val);
        while let Some(cause) = source {
            let cause_message = cause.to_string();
            if !message.contains(&cause_message) {
                message.push_str(": ");
                message.push_str(&cause_message);
            }
            source = cause.source();
        }
        JsValue::from_str(&message)
    }
}
