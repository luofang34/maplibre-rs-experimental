use super::*;
use crate::{
    io::source_client::{ImageRequest, ImageResolution, StyleImageProvider},
    sdf::assets::{IconStretch, TextFit},
};

const AVIATION_VOR_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48">
  <defs><title>VOR</title></defs>
  <g transform="translate(24,24) rotate(0)">
    <polygon points="0,-18 16,-9 16,9 0,18 -16,9 -16,-9" fill="none" stroke="#0055aa" stroke-width="3" stroke-linejoin="round"/>
    <circle cx="0" cy="0" r="4" fill="#0055aa"/>
  </g>
</svg>"##;

const SHIELD_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 480" width="100%" height="100%">
  <rect x="16" y="16" width="608" height="448" rx="48" ry="48" fill="#1d4ed8" stroke="white" stroke-width="24"/>
  <path d="M 100 120 H 540 V 180 H 100 Z" fill="rgb(220, 38, 38)"/>
</svg>"##;

const SDF_BADGE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">
  <circle cx="16" cy="16" r="10" fill="black"/>
</svg>"##;

const EVENODD_RING_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 40">
  <path fill="#ff0000" fill-rule="evenodd" d="M20,4 A16,16 0 1,1 19.99,4 Z M20,12 A8,8 0 1,1 19.99,12 Z"/>
</svg>"##;

const CURVES_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 40">
  <path fill="navy" d="M4 20 C4 10 14 10 20 20 S36 30 36 20 Q28 36 20 28 T4 20 Z   "/>
  <ellipse cx="20" cy="20" rx="6" ry="3" fill="#22cc66" fill-opacity="0.8"/>
  <line x1="2" y1="2" x2="38" y2="38" stroke="orange" stroke-width="2" stroke-linecap="round"/>
  <polyline points="2,38 10,30 18,38" fill="none" stroke="purple" stroke-width="2"/>
</svg>"##;

#[test]
fn rasterizes_aviation_vor_symbol_with_stroke_and_center_dot() -> Result<(), String> {
    let img = rasterize_svg(AVIATION_VOR_SVG, 2.0, &SvgSpriteOptions::default())
        .map_err(|err| err.to_string())?;
    assert_eq!((img.width, img.height), (96, 96));
    assert!((img.pixel_ratio - 2.0).abs() < 1e-4);
    assert!(!img.sdf);
    let center = (48 * 96 + 48) * 4;
    assert_eq!(img.data.get(center + 3).copied(), Some(255));
    assert!(img.data.get(center + 2).copied().unwrap_or(0) > 140);
    assert_eq!(img.data.get(center).copied(), Some(0));
    let corner_alpha = img.data.get(3).copied().unwrap_or(255);
    assert_eq!(corner_alpha, 0);
    Ok(())
}

#[test]
fn logical_size_scales_aspect_ratio_across_dprs_and_clamps_to_1024() -> Result<(), String> {
    let opts = SvgSpriteOptions {
        size: Some(36),
        sdf: false,
        stretch: None,
    };
    for (dpr, expected_w, expected_h) in [(1.0_f32, 36, 27), (2.0, 72, 54), (3.0, 108, 81)] {
        let img =
            rasterize_svg(SHIELD_SVG, dpr, &opts).map_err(|err| format!("dpr {dpr}: {err}"))?;
        assert_eq!((img.width, img.height), (expected_w, expected_h));
        assert!((img.width as f32 / img.pixel_ratio - 36.0).abs() < 0.01);
        assert!((img.height as f32 / img.pixel_ratio - 27.0).abs() < 0.01);
    }
    let big = SvgSpriteOptions {
        size: Some(512),
        sdf: false,
        stretch: None,
    };
    let clamped = rasterize_svg(SHIELD_SVG, 3.0, &big).map_err(|err| err.to_string())?;
    assert_eq!(clamped.width, 1024);
    assert_eq!(clamped.height, 768);
    assert!((clamped.width as f32 / clamped.pixel_ratio - 512.0).abs() < 1.0);
    Ok(())
}

#[test]
fn generates_sdf_distance_field_for_icon_tinting() -> Result<(), String> {
    let opts = SvgSpriteOptions {
        size: Some(32),
        sdf: true,
        stretch: None,
    };
    let img = style_image_from_svg(SDF_BADGE_SVG, 1.0, &opts).map_err(|err| err.to_string())?;
    assert!(img.sdf);
    assert_eq!((img.width, img.height), (32, 32));
    let center_a = img.data.get((16 * 32 + 16) * 4 + 3).copied().unwrap_or(0);
    let edge_a = img.data.get((16 * 32 + 26) * 4 + 3).copied().unwrap_or(0);
    let corner_a = img.data.get(3).copied().unwrap_or(255);
    assert!(
        center_a > 210,
        "expected interior SDF > 210, got {center_a}"
    );
    assert!(
        edge_a > 120 && edge_a < 235,
        "expected edge SDF near 191, got {edge_a}"
    );
    assert!(corner_a < 40, "expected exterior SDF < 40, got {corner_a}");
    Ok(())
}

#[test]
fn supports_evenodd_arcs_curves_and_transforms() -> Result<(), String> {
    let ring = rasterize_svg(EVENODD_RING_SVG, 1.0, &SvgSpriteOptions::default())
        .map_err(|err| err.to_string())?;
    let center_a = ring
        .data
        .get((20 * 40 + 20) * 4 + 3)
        .copied()
        .unwrap_or(255);
    let band_a = ring.data.get((20 * 40 + 8) * 4 + 3).copied().unwrap_or(0);
    assert_eq!(center_a, 0, "evenodd hole must stay transparent");
    assert_eq!(band_a, 255, "evenodd ring band must be opaque");

    let curves = rasterize_svg(CURVES_SVG, 1.0, &SvgSpriteOptions::default())
        .map_err(|err| err.to_string())?;
    let opaque = curves
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[3] > 0)
        .count();
    assert!(opaque > 100);
    Ok(())
}

#[test]
fn rejects_malformed_svgs_and_bad_sizes_without_panicking() {
    let cases = [
        "",
        "not xml",
        "<rect width='10' height='10'/>",
        "<svg viewBox='0 0 10 10'><g></svg>",
        "<svg viewBox='0 0 0 10'></svg>",
        "<svg viewBox='0 0 10 10'><path d='M 10'/></svg>",
        "<svg viewBox='0 0 10 10'><path d='Q 1 2 3'/></svg>",
        "<svg viewBox='0 0 10 10'><path d='A 1 2 0 x y 3 4'/></svg>",
        "<svg viewBox='0 0 10 10'><rect fill='not-a-color' width='5' height='5'/></svg>",
        "<svg viewBox='0 0 10 10' transform='skewX(10)'></svg>",
        "<svg viewBox='0 0 10 10'><!-- unclosed",
    ];
    for bad in cases {
        assert!(
            rasterize_svg(bad, 1.0, &SvgSpriteOptions::default()).is_err(),
            "expected error for {bad:?}"
        );
    }
    let bad_zero = SvgSpriteOptions {
        size: Some(0),
        ..Default::default()
    };
    let bad_huge = SvgSpriteOptions {
        size: Some(1025),
        ..Default::default()
    };
    assert!(rasterize_svg(SDF_BADGE_SVG, 1.0, &bad_zero).is_err());
    assert!(rasterize_svg(SDF_BADGE_SVG, 1.0, &bad_huge).is_err());
    assert!(rasterize_svg(SDF_BADGE_SVG, f32::NAN, &SvgSpriteOptions::default()).is_err());
}

#[test]
fn provider_bumps_generation_and_forwards_sdf_and_stretch() -> Result<(), String> {
    let provider = SvgSpriteProvider::new();
    assert!(provider.is_empty());
    assert_eq!(provider.generation(), "0");

    let stretch = IconStretch {
        stretch_x: vec![[8.0, 24.0]],
        stretch_y: vec![],
        content: Some([6.0, 4.0, 26.0, 20.0]),
        text_fit_width: Some(TextFit::StretchOnly),
        text_fit_height: None,
    };
    provider.insert(
        "i287",
        SHIELD_SVG,
        SvgSpriteOptions {
            size: Some(32),
            sdf: false,
            stretch: Some(stretch.clone()),
        },
    );
    assert_eq!(provider.len(), 1);
    assert_eq!(provider.generation(), "1");

    let req = ImageRequest {
        name: "svg:i287".into(),
        id: "i287".into(),
        pixel_ratio: 2.0,
    };
    let res = futures::executor::block_on(provider.provide(req)).map_err(|err| err.to_string())?;
    let ImageResolution::Image(img) = res else {
        return Err("expected ImageResolution::Image".into());
    };
    assert!(!img.sdf);
    assert_eq!(img.stretch, Some(stretch));
    assert_eq!((img.image.width, img.image.height), (64, 48));

    let missing = ImageRequest {
        name: "svg:nope".into(),
        id: "nope".into(),
        pixel_ratio: 1.0,
    };
    assert_eq!(
        futures::executor::block_on(provider.provide(missing)),
        Ok(ImageResolution::Absent)
    );
    provider.insert(
        "i287",
        SDF_BADGE_SVG,
        SvgSpriteOptions {
            sdf: true,
            ..Default::default()
        },
    );
    assert_eq!(provider.generation(), "2");
    assert!(provider.remove("i287"));
    assert!(!provider.remove("i287"));
    assert_eq!(provider.generation(), "3");
    assert!(provider.is_empty());
    provider.clear();
    assert_eq!(provider.generation(), "3");
    Ok(())
}
