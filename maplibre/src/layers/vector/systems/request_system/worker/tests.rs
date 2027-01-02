#![allow(clippy::expect_used)]

use super::prioritize_remote_sources;
use crate::{
    io::{
        source_type::{GeoJsonTileSource, SourceType, TessellateSource},
        tile_sources::SourceLayerGroup,
    },
    style::source::GeoJsonSource,
};

fn group(name: &str, source: SourceType) -> SourceLayerGroup {
    SourceLayerGroup {
        source_name: Some(name.to_owned()),
        source,
        layers: Vec::new(),
        min_zoom: None,
        max_zoom: None,
        bounds: None,
    }
}

#[test]
fn prioritize_remote_sources_orders_remote_before_geojson() {
    let geojson: GeoJsonSource = serde_json::from_value(serde_json::json!({
        "type": "geojson",
        "data": { "type": "FeatureCollection", "features": [] }
    }))
    .expect("valid geojson source");
    let mut groups = vec![
        group(
            "sensors",
            SourceType::GeoJson(Box::new(GeoJsonTileSource {
                name: "sensors".into(),
                source: geojson,
            })),
        ),
        group(
            "openmaptiles",
            SourceType::Tessellate(TessellateSource::default()),
        ),
    ];

    prioritize_remote_sources(&mut groups);
    let ordered: Vec<_> = groups
        .iter()
        .filter_map(|g| g.source_name.as_deref())
        .collect();
    assert_eq!(ordered, vec!["openmaptiles", "sensors"]);
}

#[cfg(feature = "native-io")]
mod cancelled {
    use std::{
        sync::{mpsc, Arc},
        time::Duration,
    };

    use futures::FutureExt as _;

    use crate::{
        io::{
            apc::{Context, IntoMessage, SendError},
            source_client::limiter::{acquire_heavy_tile_slot, current_heavy_tile_limit},
        },
        vector::{
            process_vector::DecodedVectorTile, request_system::worker::tessellate,
            DefaultVectorTransferables, VectorTileRequest,
        },
    };

    /// Stops the work at its first reply until the test lets it go on.
    struct StopsAtReply(mpsc::Sender<()>, mpsc::Receiver<()>);

    impl Context for StopsAtReply {
        fn send_back<T: IntoMessage>(&self, _: T) -> Result<(), SendError> {
            self.0.send(()).expect("test waits for the reply");
            self.1.recv().expect("test lets the work go on");
            Ok(())
        }
    }

    fn all_slots_are_free() -> bool {
        let free: Vec<_> =
            std::iter::from_fn(|| acquire_heavy_tile_slot().now_or_never()).collect();
        free.len() >= current_heavy_tile_limit()
    }

    #[tokio::test]
    async fn a_cancelled_tile_holds_its_slot_until_its_work_ends() {
        let (replies, replying) = mpsc::channel();
        let (go_on, may_go_on) = mpsc::channel();
        let layer = serde_json::from_value(serde_json::json!({
            "id": "roads", "type": "line", "source": "v", "source-layer": "roads"
        }))
        .expect("layer");
        let request = VectorTileRequest {
            coords: Default::default(),
            layers: [layer].into_iter().collect(),
            projection: Default::default(),
            overscaled_zoom: 0,
        };
        let tile = Arc::new(DecodedVectorTile::Mvt(Default::default()));
        let call = tokio::spawn(async move {
            tessellate::<DefaultVectorTransferables, _>(
                StopsAtReply(replies, may_go_on),
                &mut Some(acquire_heavy_tile_slot().await),
                (false, false, false),
                (tile, request),
                (None, None),
                Default::default(),
            )
            .await
        });
        tokio::task::spawn_blocking(move || replying.recv())
            .await
            .expect("join")
            .expect("the work replies");

        call.abort();
        assert!(call.await.expect_err("aborted").is_cancelled());
        assert!(!all_slots_are_free(), "the work still runs");
        go_on.send(()).expect("the work waits");
        // Tiles of tests running beside this one may hold slots for a while, too.
        tokio::time::timeout(Duration::from_secs(30), async {
            while !all_slots_are_free() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the slot is free once the work ended");
    }
}
