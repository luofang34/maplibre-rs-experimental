//! Pluggable URL scheme handlers executed by [`SharedLoader`].

use std::sync::Arc;

use async_trait::async_trait;

use super::SharedLoader;
use crate::io::source_client::{HttpRequest, HttpResponse, NetworkStatus, SourceFetchError};

/// Intercepts requests for a custom URL scheme prefix on [`SharedLoader`].
#[cfg_attr(not(feature = "thread-safe-futures"), async_trait(?Send))]
#[cfg_attr(feature = "thread-safe-futures", async_trait)]
pub trait ResourceSchemeHandler: Send + Sync + 'static {
    /// Leading URL scheme prefix (for example `"myscheme://"`) handled by this extension.
    fn scheme_prefix(&self) -> &str;

    /// Handles `req` when applicable; returns `Ok(None)` to fall through to default loading.
    async fn fetch(
        &self,
        loader: &SharedLoader,
        req: &HttpRequest,
        status: NetworkStatus,
    ) -> Result<Option<HttpResponse>, SourceFetchError>;
}

pub(super) fn default_scheme_handlers() -> Vec<Arc<dyn ResourceSchemeHandler>> {
    #[cfg(all(not(target_arch = "wasm32"), feature = "chartpack"))]
    {
        vec![Arc::new(
            crate::io::chartpack::ChartpackSchemeHandler::default(),
        )]
    }
    #[cfg(not(all(not(target_arch = "wasm32"), feature = "chartpack")))]
    {
        Vec::new()
    }
}
