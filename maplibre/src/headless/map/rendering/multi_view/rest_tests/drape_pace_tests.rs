//! The drapes of a still view take the time that a view moving in the same frame leaves them.

use super::*;
use crate::terrain::DrapeBudget;

#[test]
fn a_still_view_beside_a_moving_one_draws_its_drapes_in_the_time_of_a_moving_frame() {
    crate::headless::map::test_async::run_async_multi_thread(async {
        let mut host = Host::with_slots(2).await;
        let pitched = SlotView::Camera {
            center: HERE,
            zoom: Zoom::new(11.0),
            bearing_deg: 0.0,
            pitch_deg: 45.0,
        };
        host.rest(&[chart(HERE), pitched]).await;

        // No time at all still lets each view draw one drape.
        let budget = host.map.world_mut().resources.get_mut::<DrapeBudget>();
        budget.expect("budget").moving_time = Duration::ZERO;
        host.map
            .mutate_style(|style| style.set_layout_property("ortho", "visibility", "none".into()))
            .expect("every drape changes");
        let mut moving = HERE;
        for _ in 0..2 {
            moving.longitude += 1e-4;
            host.draw(&[chart(moving), pitched]).await;
            assert_eq!(host.map.last_frame_stats().drape_redraws, 2);
        }
        host.draw(&[chart(moving), pitched]).await;
        let redraws = host.map.last_frame_stats().drape_redraws;
        assert!(redraws > 2, "{redraws} drapes once both views are still");
    })
}
