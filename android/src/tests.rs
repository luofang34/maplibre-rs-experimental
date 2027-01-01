use maplibre::{projection::ProjectionType, render::settings::Backends};

use crate::{AndroidMapOptions, AndroidSdkError};

#[test]
fn options_resolve_custom_style_globe_and_pitch() {
    let opts = AndroidMapOptions::default()
        .with_style_json(r#"{"version":8,"name":"Mobile","sources":{},"layers":[]}"#)
        .with_cache_dir("/data/user/0/org.maplibre_rs/cache")
        .with_backends(Backends::VULKAN)
        .with_max_pitch_deg(78.0)
        .with_globe(true);

    let style = opts.resolve_style().unwrap();
    assert_eq!(style.name.as_deref(), Some("Mobile"));
    assert_eq!(
        style.projection.as_ref().map(|p| &p.projection_type),
        Some(&ProjectionType::Globe)
    );

    let headed = opts.headed_options().unwrap();
    assert!((headed.max_pitch_degrees - 78.0).abs() < f64::EPSILON);
    assert_eq!(opts.wgpu_settings().backends, Some(Backends::VULKAN));

    let bad = AndroidMapOptions::default().with_style_json("{broken");
    assert!(matches!(bad.resolve_style(), Err(AndroidSdkError::Ffi(_))));

    let nan_pitch = AndroidMapOptions::default().with_max_pitch_deg(f64::NAN);
    assert!(nan_pitch.headed_options().is_err());
}
