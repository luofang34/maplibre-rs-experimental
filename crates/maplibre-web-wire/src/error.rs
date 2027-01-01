//! Browser worker transport and wire protocol errors shared across `web` and `web-tile-worker`.

use std::borrow::Cow;

use js_sys::TypeError;
use maplibre::io::apc::{CallError, ProcedureError};
use thiserror::Error;
use wasm_bindgen::{JsCast, JsValue};

/// Browser worker and transport error shared by tile workers and the main renderer.
#[derive(Error, Debug)]
pub enum WebError {
    /// Unrecognized JavaScript error value.
    #[error("JS error type is unknown")]
    UnknownErrorType,
    /// Returned if the message is not valid, e.g. if it is not valid UTF-8.
    #[error("message string in error is invalid")]
    InvalidMessage,
    /// JavaScript `TypeError`.
    #[error("JavaScript type error: {0}")]
    TypeError(Cow<'static, str>),
    /// Browser fetch failure.
    #[error("fetching data failed: {0}")]
    FetchError(Cow<'static, str>),
    /// The server has no resource at the URL.
    #[error("no resource at {0}")]
    NotFound(String),
    /// Any other JavaScript `Error`.
    #[error("JavaScript error: {0}")]
    GenericError(Cow<'static, str>),
    /// The kernel configuration sent to the tile workers could not be encoded.
    #[error("encoding the tile workers' kernel configuration failed")]
    KernelConfigEncoding(#[source] serde_json::Error),
    /// A tile worker received a kernel configuration it cannot decode.
    #[error("decoding the tile worker's kernel configuration failed")]
    KernelConfigDecoding(#[source] serde_json::Error),
    /// A tile worker received a style it cannot decode.
    #[error("decoding the tile worker's style failed")]
    StyleDecoding(#[source] serde_json::Error),
    /// A call names a style revision the tile worker no longer keeps.
    #[error("the tile worker has no style revision {0}")]
    StyleRevisionMissing(u64),
    /// The worker's `procedure_tag` byte was unrecognized.
    #[error("unknown worker procedure tag {0}")]
    UnknownProcedureTag(u8),
    /// A worker message arrived while the map was reading earlier ones.
    #[error("worker results are being received; the message cannot be stored")]
    ReceivedBusy,
}

impl From<JsValue> for WebError {
    fn from(value: JsValue) -> Self {
        if let Some(error) = value.dyn_ref::<TypeError>() {
            let Some(message) = error.message().as_string() else {
                return WebError::InvalidMessage;
            };

            WebError::TypeError(message.into())
        } else if let Some(error) = value.dyn_ref::<js_sys::Error>() {
            let Some(message) = error.message().as_string() else {
                return WebError::InvalidMessage;
            };

            WebError::GenericError(message.into())
        } else {
            WebError::UnknownErrorType
        }
    }
}

/// Errors returned to JavaScript from render-free tile-worker entrypoints.
#[derive(Error, Debug)]
pub enum WorkerJsError {
    /// Worker procedure execution failed.
    #[error(transparent)]
    Procedure(#[from] ProcedureError),
    /// Worker call decoding or admission failed.
    #[error(transparent)]
    Call(#[from] CallError),
    /// Browser worker transport error.
    #[error(transparent)]
    Web(#[from] WebError),
}

impl From<WorkerJsError> for JsValue {
    /// The message names every cause, since JavaScript sees only this string.
    fn from(val: WorkerJsError) -> Self {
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
