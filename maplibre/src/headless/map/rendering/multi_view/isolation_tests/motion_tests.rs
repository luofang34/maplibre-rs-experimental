//! A camera counts as moving when a view was drawn somewhere else than before, not when the
//! views of a frame look at different places.

use super::{
    own_view_tests::{eye, plain_map, through},
    *,
};
use crate::{
    render::{frame_signals::camera_moved, memory_budget::FrameUploads},
    vector::{DefaultVectorTransferables, VectorPlugin},
};

/// One pass of a view: whether the uploads were paced for a moving camera, and whether the
/// camera of this view moved.
type Pass = (bool, bool);

const STILL: Pass = (false, false);
const BESIDE_A_MOVING_VIEW: Pass = (true, false);
const MOVING: Pass = (true, true);

#[derive(Default)]
struct Passes(Vec<Pass>);

fn record_pass(
    MapContext {
        world, view_state, ..
    }: &mut MapContext,
) -> SystemResult {
    let uploads = world.resources.get::<FrameUploads>();
    let pass = (
        uploads.is_some_and(FrameUploads::is_moving),
        camera_moved(world, view_state),
    );
    world.resources.get_or_init_mut::<Passes>().0.push(pass);
    Ok(())
}

/// How many camera changes a frame counted, and its passes.
type Motion = (u64, Vec<Pass>);

struct Host {
    map: HeadlessMap,
    frame: u32,
}

impl Host {
    async fn new() -> Self {
        let mut map = plain_map().await;
        map.schedule
            .add_system_to_stage(RenderStageLabel::PhaseSort, record_pass)
            .expect("stage");
        Self { map, frame: 0 }
    }

    fn motion_of(&mut self, draw: impl FnOnce(&mut HeadlessMap, u32)) -> Motion {
        self.frame += 1;
        let before = self.map.context().camera_revision();
        draw(&mut self.map, self.frame);
        let passes = self.map.world_mut().resources.get_or_init_mut::<Passes>();
        let passes = std::mem::take(&mut passes.0);
        (self.map.context().camera_revision() - before, passes)
    }

    fn draw_slots(&mut self, views: &[ViewSlotEntry]) -> Motion {
        self.motion_of(|map, frame| draw(map, frame, views).expect("slot frame"))
    }

    fn draw_own(&mut self) -> Motion {
        self.motion_of(|map, frame| {
            map.frame_input_mut().timestamp = Duration::from_millis(16) * frame;
            map.run_frame().expect("own frame");
        })
    }

    /// A chart, a second eye on it, and an eye of the host over another place.
    fn three_views(&mut self) -> [ViewSlotEntry; 3] {
        let [left, right, sensor] = [(); 3].map(|()| slot(&mut self.map, 64));
        [
            chart(left, 2.0),
            ViewSlotEntry {
                policy: CoveringPolicy::StereoReuse(left),
                ..chart(right, 2.5)
            },
            through(sensor, eye(9_000.0)),
        ]
    }
}

#[test]
fn still_views_of_different_places_are_no_moving_camera() {
    crate::headless::map::test_async::run_async(async {
        let mut host = Host::new().await;
        let views = host.three_views();
        host.draw_slots(&views);
        for drawn in [&views[..], &views[..1], &views[2..], &views[..]] {
            assert_eq!(host.draw_slots(drawn), (0, vec![STILL; drawn.len()]));
        }
    })
}

#[test]
fn a_frame_in_which_views_move_counts_one_camera_change() {
    crate::headless::map::test_async::run_async(async {
        let mut host = Host::new().await;
        let mut views = host.three_views();
        host.draw_slots(&views);
        for moving in 0..views.len() {
            for step in 1..4 {
                views[moving].view = chart(views[moving].slot, 3.0 + 0.1 * f64::from(step)).view;
                let mut passes = vec![BESIDE_A_MOVING_VIEW; views.len()];
                passes[moving] = MOVING;
                assert_eq!(host.draw_slots(&views), (1, passes), "view {moving}");
            }
        }
        let together = views.map(|view| ViewSlotEntry {
            view: chart(view.slot, 4.0).view,
            ..view
        });
        assert_eq!(host.draw_slots(&together), (1, vec![MOVING; 3]));
        assert_eq!(host.draw_slots(&together), (0, vec![STILL; 3]));
    })
}

/// The pose a host's tracking reports for a head at rest is not the same to the last bit.
#[test]
fn the_noise_of_a_resting_eye_does_not_pace_uploads() {
    crate::headless::map::test_async::run_async(async {
        let mut host = Host::new().await;
        let [chart, _, sensor] = host.three_views();
        host.draw_slots(&[chart, sensor]);
        let noisy = through(sensor.slot, eye(9_000.000_001));
        assert_eq!(
            host.draw_slots(&[chart, noisy]),
            (1, vec![STILL, (false, true)])
        );
    })
}

#[test]
fn a_frame_of_slots_does_not_move_the_own_view() {
    crate::headless::map::test_async::run_async(async {
        let mut host = Host::new().await;
        let [.., view] = host.three_views();
        host.draw_own();
        host.draw_slots(&[view]);
        for _ in 0..2 {
            assert_eq!(host.draw_own(), (0, vec![STILL]));
            assert!(!host.map.needs_redraw());
            assert_eq!(host.draw_slots(&[view]), (0, vec![STILL]));
            assert!(!host.map.needs_redraw());
        }
        host.motion_of(|map, frame| fail(map, frame, view));
        assert_eq!(host.draw_own(), (0, vec![STILL]));

        host.map.map_context.view_state.update_zoom(Zoom::new(3.0));
        assert!(host.map.redraw_reasons().camera_moved);
        assert_eq!(host.draw_slots(&[view]), (0, vec![STILL]));
        assert_eq!(host.draw_own(), (1, vec![MOVING]));
    })
}

/// A tile both views show has the paint of one zoom at a time. While the camera counts as moving
/// it may lag behind, and the map asks for frames until it has caught up.
#[test]
fn still_views_of_nearly_the_same_zoom_come_to_rest() {
    crate::headless::map::test_async::run_async_multi_thread(async {
        let style = serde_json::json!({"version": 8,
            "sources": {"area": {"type": "geojson", "data": {"type": "Feature",
                "properties": {"opacity": 0.5},
                "geometry": {"type": "Polygon", "coordinates":
                    [[[-60, -60], [60, -60], [60, 60], [-60, 60], [-60, -60]]]}}}},
            "layers": [{"id": "area", "type": "fill", "source": "area", "paint": {
                "fill-opacity": ["interpolate", ["linear"], ["zoom"], 0, ["get", "opacity"], 8, 1]}}]});
        let plugin = VectorPlugin::<DefaultVectorTransferables>::default();
        let mut map = map_with(style, vec![Box::new(plugin)]).await;
        let views = [3.1, 3.2].map(|zoom| chart(slot(&mut map, 64), zoom));
        for frame in 1..200 {
            draw(&mut map, frame, &views).expect("slot frame");
            if !map.needs_redraw() {
                for view in views {
                    let drawn = pixels(&map, map.view_slot_color_texture(view.slot));
                    assert_ne!(drawn[0], [0; 4], "the area is drawn");
                }
                return;
            }
            crate::headless::map::test_async::yield_to_workers(Duration::from_millis(2)).await;
        }
        panic!("the views never rest: {:?}", map.redraw_reasons());
    })
}
