#![allow(clippy::expect_used)]
use std::time::Duration;

use proptest::prelude::*;

use super::*;
use crate::{
    euclid::{Box2D, Point2D},
    render::resource::OverAlignedVertexBuffer,
    sdf::SymbolLayerData,
};

/// A label of a shared text: tile column and row, zoom, anchor in tile units and feature ID.
type Label = (i32, i32, u8, [f32; 2], Option<u64>);

fn feature([x, y]: [f32; 2], id: Option<u64>) -> Feature {
    Feature {
        parts: [None; 3],
        data: crate::sdf::SymbolFeatureData {
            id,
            ..Default::default()
        },
        bbox: Box2D::new(Point2D::new(0.0, 0.0), Point2D::new(1.0, 1.0)),
        indices: 0..0,
        text_anchor: Point2D::new(x, y),
        anchor_shifts: Vec::new(),
        text_sets: Vec::new(),
        anchor_sets: Vec::new(),
        text_colors: Vec::new(),
        fallback: false,
        repeat_key: None,
        polygon: None,
        str: "NAME".into(),
        line: None,
    }
}

fn coords((x, y, z, _, _): Label) -> WorldTileCoords {
    WorldTileCoords { x, y, z: z.into() }
}

fn state(label: Label) -> State {
    let layer = SymbolLayerData {
        atlas: None,
        coords: coords(label),
        source_layer: "centroids".into(),
        style_layer_id: "labels".into(),
        buffer: OverAlignedVertexBuffer::empty(),
        features: Vec::new(),
    };
    State::new_for_target(
        &layer,
        &feature(label.3, label.4),
        [true, false],
        Duration::ZERO,
        0.0,
        false,
        0,
    )
}

/// Labels near the antimeridian of a small world, in all its copies, so lookups have matches
/// across zooms and across the seam.
fn label() -> impl Strategy<Value = Label> {
    (0_u8..=3).prop_flat_map(|z| {
        let count = 1_i32 << z;
        (
            -count..2 * count,
            0..count,
            Just(z),
            (
                prop_oneof![0.0_f32..200.0, 3896.0_f32..4096.0, 0.0_f32..4096.0],
                0.0_f32..200.0,
            )
                .prop_map(|(x, y)| [x, y]),
            prop_oneof![Just(None), (0_u64..3).prop_map(Some)],
        )
    })
}

/// Every lookup must give the state that a scan from the start gives, also when the first
/// matching state is not accepted.
fn lookups_agree_with_a_scan(bucket: &StateBucket, queries: &[Label]) -> Result<(), TestCaseError> {
    prop_assert_eq!(bucket.columns.is_some(), bucket.states.len() > SCAN_LIMIT);
    for &query in queries {
        let (tile, feature) = (coords(query), feature(query.3, query.4));
        let accepts: [&dyn Fn(&State) -> bool; 2] =
            [&|_| true, &|state| !state.is_claimed_by_tile(1, tile)];
        for accept in accepts {
            let scanned = bucket
                .states
                .iter()
                .position(|state| state.matches(tile, &feature) && accept(state));
            prop_assert_eq!(bucket.position_of(tile, &feature, accept), scanned);
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn an_indexed_bucket_finds_the_state_a_scan_finds(
        labels in prop::collection::vec(label(), 1..80),
        moves in prop::collection::vec((any::<prop::sample::Index>(), label()), 0..40),
        dropped in any::<u64>(),
        queries in prop::collection::vec(label(), 1..40),
    ) {
        let mut bucket = StateBucket::default();
        for label in labels {
            bucket.push(state(label));
        }
        lookups_agree_with_a_scan(&bucket, &queries)?;
        for (index, label) in moves {
            let index = index.index(bucket.states.len());
            bucket.update(index, |state| {
                state.claim_for_frame(
                    [true, false],
                    Duration::ZERO,
                    1,
                    coords(label),
                    &feature(label.3, label.4),
                );
            });
        }
        lookups_agree_with_a_scan(&bucket, &queries)?;
        let mut place = 0_u32;
        bucket.retain(|_| {
            place += 1;
            (dropped >> (place % 64)) & 1 == 0
        });
        lookups_agree_with_a_scan(&bucket, &queries)?;
    }
}

#[test]
fn a_lookup_among_many_labels_of_one_text_compares_few_states() {
    let mut bucket = StateBucket::default();
    for row in 0..64_u16 {
        for col in 0..64_u16 {
            bucket.push(state((
                i32::from(col / 16),
                i32::from(row / 16),
                2,
                [f32::from(col % 16) * 256.0, f32::from(row % 16) * 256.0],
                Some(u64::from(row) * 64 + u64::from(col)),
            )));
        }
    }
    let columns = bucket.columns.as_ref().expect("a long bucket is indexed");
    for (zoom, most) in [(2, 64), (3, 192)] {
        let mut compared = 0;
        columns.visit_near(0.5, zoom, |_| compared += 1);
        assert!(
            (1..=most).contains(&compared),
            "{compared} of {} states compared at zoom {zoom}",
            bucket.states.len()
        );
    }
}
