//! [`ResourceSchemeHandler`] adapter serving `chartpack://` requests through [`SharedLoader`].

use async_trait::async_trait;

use super::{ChartpackReader, ChartpackUrl, SCHEME};
use crate::io::{
    resource_loader::{ResourceSchemeHandler, SharedLoader},
    source_client::{HttpRequest, HttpResponse, NetworkStatus, SourceFetchError},
};

/// Serves `chartpack://` TileJSON and tile requests over byte-range fetches via [`SharedLoader`].
#[derive(Default)]
pub struct ChartpackSchemeHandler(ChartpackReader);

#[cfg_attr(not(feature = "thread-safe-futures"), async_trait(?Send))]
#[cfg_attr(feature = "thread-safe-futures", async_trait)]
impl ResourceSchemeHandler for ChartpackSchemeHandler {
    fn scheme_prefix(&self) -> &str {
        SCHEME
    }

    async fn fetch(
        &self,
        loader: &SharedLoader,
        req: &HttpRequest,
        status: NetworkStatus,
    ) -> Result<Option<HttpResponse>, SourceFetchError> {
        if req.range.is_some() {
            return Ok(None);
        }
        let Some(chart_req) = ChartpackUrl::parse(&req.url) else {
            return Ok(None);
        };
        self.0
            .fetch_with_context(loader, req, status, chart_req)
            .await
            .map(HttpResponse::from_bytes)
            .map(Some)
    }
}
