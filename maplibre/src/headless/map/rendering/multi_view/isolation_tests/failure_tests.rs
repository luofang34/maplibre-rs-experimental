//! A frame that fails leaves some of its views undrawn, so the map asks for another one.

use super::*;
use crate::render::frame_signals::{defer_uploads, RedrawReasons};

fn put_uploads_off(MapContext { world, .. }: &mut MapContext) -> SystemResult {
    defer_uploads(world);
    Ok(())
}

#[test]
fn a_frame_of_slots_that_fails_asks_for_another() {
    crate::headless::map::test_async::run_async(async {
        let mut map = own_view_tests::plain_map().await;
        let [first, second] = [2.0, 3.0].map(|zoom| chart(slot(&mut map, 64), zoom));
        map.run_frame().expect("own frame");
        draw(&mut map, 0, &[first, second]).expect("slot frame");
        assert!(!map.needs_redraw());

        fail_after(&mut map, 1, &[first], second);
        let undrawn = RedrawReasons {
            changed: true,
            ..RedrawReasons::default()
        };
        assert_eq!(map.redraw_reasons(), undrawn);

        // The second view fails before this runs, so only the first one puts uploads off.
        map.schedule
            .add_system_to_stage(RenderStageLabel::PhaseSort, put_uploads_off)
            .expect("stage");
        fail_after(&mut map, 2, &[first], second);
        let uploads_left = RedrawReasons {
            uploads_deferred: true,
            ..undrawn
        };
        assert_eq!(map.redraw_reasons(), uploads_left);
    })
}
