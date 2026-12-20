//! Off-thread GeoJSON snapshot, preparation, and atomic swap for [`MapEngine`].

use maplibre::geojson::update::{prepare_geojson_bytes_against, SourceUpdateError};

use super::MapEngine;
use crate::types::FfiError;

impl MapEngine {
    /// Parses, indexes, and diffs `geojson_json` off the map worker thread against a snapshot of
    /// `source_id`, then swaps the prepared payload in atomically on the next frame.
    pub fn set_geojson_source_async(
        &self,
        source_id: &str,
        geojson_json: &str,
    ) -> Result<(), FfiError> {
        let source_name = source_id.to_owned();
        let snapshot_source = source_name.clone();
        let snapshot = self
            .runtime
            .handle()
            .call_blocking(move |map| map.geojson_source_snapshot(&snapshot_source))?;
        let Some(snapshot) = snapshot else {
            return Err(FfiError::GeoJsonUpdate(SourceUpdateError::UnknownSource {
                source_name,
            }));
        };

        let bytes = geojson_json.as_bytes().to_vec();
        let prepared = std::thread::spawn(move || prepare_geojson_bytes_against(&bytes, &snapshot))
            .join()
            .map_err(|_| FfiError::Frame("GeoJSON preparation worker panicked".to_owned()))?
            .map_err(|err| FfiError::Frame(err.to_string()))?;

        self.runtime.handle().call_blocking(move |map| {
            map.set_prepared_geojson(&source_name, prepared)
                .map_err(FfiError::from)
        })??;
        Ok(())
    }
}
