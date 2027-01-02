use std::path::{Path, PathBuf};

use image::RgbaImage;
use maplibre::io::source_client::HttpClient;
use serde_json::{json, Value};
use tracing_subscriber::layer::SubscriberExt;

use super::{
    file::{directory_url, empty_directory, scene_hash, LoadedScene},
    measure, measured_report, missing,
    player::NoNetwork,
    stamp::{self, lto_name, profile_setting},
    straighten_alpha, unsupported_report, EngineWarnings, Measured,
};

/// The example scene of the contract, byte for byte.
const SMALL: &str = include_str!("tests/small.json");

/// An empty directory that goes away with the test.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("maplibre-scene-{name}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&path));
        std::fs::create_dir_all(&path).expect("scratch directory");
        Self(path)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, text).expect("scratch file");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

/// The example scene with one member replaced.
fn small_with(member: &str, value: Value) -> String {
    let mut scene: Value = serde_json::from_str(SMALL).expect("example scene");
    scene[member] = value;
    scene.to_string()
}

fn error_of(name: &str, text: &str) -> String {
    let scratch = Scratch::new(name);
    LoadedScene::load(&scratch.write("scene.json", text)).expect_err("a broken scene")
}

#[test]
fn hashes_are_those_of_the_contract() {
    let (first, second) = (b"{\"a\":1}\n".as_slice(), b"{\"b\":2}\n".as_slice());
    assert_eq!(
        scene_hash(&[first]),
        "bf82daac7c251c238da2ae43d81d0b3aa18e85457b22fb192f7c21b1904cee5a"
    );
    assert_eq!(
        scene_hash(&[first, second]),
        "9a7db1cebdbe9d4c9fcd6ceb0f6b0f5701b714b8f365c69610d9c65e682ee249"
    );
    assert_eq!(
        scene_hash(&[b"{\"a\":1}\r\n"]),
        scene_hash(&[first]),
        "line endings do not count"
    );
    let scratch = Scratch::new("hash");
    let loaded = LoadedScene::load(&scratch.write("small.json", SMALL)).expect("example scene");
    assert_eq!(
        loaded.sha256,
        "032fbe7eba7342ece516300e9b15c1b9e0138d97445c65d45cda24b2cd6f181e"
    );
}

#[test]
fn the_hash_covers_a_style_file() {
    let scratch = Scratch::new("style-file");
    let scene = small_with("style", json!("style.json"));
    let path = scratch.write("scene.json", &scene);
    let error = LoadedScene::load(&path).expect_err("a style that is not there");
    assert!(error.contains("style.json"), "{error}");
    scratch.write("style.json", "{}");
    let loaded = LoadedScene::load(&path).expect("scene with a style file");
    assert_eq!(loaded.sha256, scene_hash(&[scene.as_bytes(), b"{}"]));
}

#[test]
fn broken_scenes_say_what_is_wrong() {
    for (member, value, message) in [
        ("surprise", json!(1), "unknown field `surprise`"),
        ("scene_version", json!(2), "scene_version is not 1"),
        ("name", json!("Small"), "name must be"),
        ("width", json!(0), "the view is empty"),
        ("width", json!("wide"), "invalid type"),
        ("pixel_ratio", json!(0), "pixel_ratio"),
        ("msaa", json!(0), "msaa"),
        ("frame_interval_ns", json!(0), "frame_interval_ns"),
        ("measured_laps", json!(0), "measured_laps"),
        ("pose", json!(["lat", "lon"]), "pose is not"),
        ("frames", json!([]), "frames is empty"),
        ("frames", json!([[0, 0, 1, 0]]), "invalid length 4"),
        (
            "frames",
            json!([[0, 0, 1, 0, 0], [0, 86, 1, 0, 0]]),
            "latitude",
        ),
        (
            "frames",
            json!([[0, 0, 1, 0, 0], [0, 0, 1, 0, 90]]),
            "pitch",
        ),
        ("save_frames", json!([2]), "past the last frame"),
        ("save_frames", json!([1, 0]), "must rise"),
        (
            "style",
            json!({"glyphs": "{fixtures}/x"}),
            "names no fixture",
        ),
    ] {
        let error = error_of("broken", &small_with(member, value.clone()));
        assert!(error.contains(message), "{member} = {value}: {error}");
    }
    assert!(error_of("cut", &SMALL[..40]).contains("EOF"));
}

#[test]
fn a_style_reads_only_the_snapshot_the_scene_names() {
    let scratch = Scratch::new("fixture");
    let mut scene: Value = serde_json::from_str(SMALL).expect("example scene");
    scene["fixture"] = json!({"snapshot": "one", "manifest_sha256": "abc"});
    scene["style"] = json!({"glyphs": "{fixtures}/glyphs/{fontstack}/{range}.pbf"});
    let loaded = LoadedScene::load(&scratch.write("scene.json", &scene.to_string()))
        .expect("scene with a fixture");

    let error = loaded
        .style_json(&scratch.0.join("abd"))
        .expect_err("another snapshot");
    assert!(error.contains("snapshot one (abc)"), "{error}");

    let fixtures = scratch.0.join("abc");
    let url = directory_url(&fixtures).expect("file URL");
    let style = loaded.style_json(&fixtures).expect("the right snapshot");
    assert!(
        style.contains(&format!("\"{url}/glyphs/{{fontstack}}/{{range}}.pbf\"")),
        "{style}"
    );
}

#[cfg(windows)]
#[test]
fn directory_urls_are_percent_encoded() {
    assert_eq!(
        directory_url(Path::new(r"C:\My maps\é")).as_deref(),
        Ok("file:///C:/My%20maps/%C3%A9")
    );
    assert!(directory_url(Path::new(r"\\server\maps")).is_err());
}

#[cfg(unix)]
#[test]
fn directory_urls_are_percent_encoded() {
    assert_eq!(
        directory_url(Path::new("/My maps/é")).as_deref(),
        Ok("file:///My%20maps/%C3%A9")
    );
}

#[test]
fn the_image_directory_must_exist_and_be_empty() {
    let scratch = Scratch::new("images");
    assert!(empty_directory(&scratch.0).is_ok());
    assert!(empty_directory(&scratch.0.join("missing")).is_err());
    scratch.write("old.png", "");
    assert!(empty_directory(&scratch.0).is_err());
}

#[test]
fn a_scene_past_the_engine_is_reported_as_unsupported() {
    let scratch = Scratch::new("unsupported");
    let mut scene: Value = serde_json::from_str(SMALL).expect("example scene");
    scene["requires"] = json!(["layer:fill", "layer:sky", "fog", "terrain"]);
    scene["msaa"] = json!(3);
    let loaded =
        LoadedScene::load(&scratch.write("scene.json", &scene.to_string())).expect("scene");
    let missing = missing(&loaded.scene);
    assert_eq!(missing, ["layer:sky", "fog", "msaa"]);
    let report = unsupported_report(&loaded, &json!({"name": "engine"}), &missing);
    assert_eq!(report["status"], "unsupported");
    assert_eq!(report["scene"]["name"], "small");
    assert_eq!(report["missing"], json!(missing));
}

#[test]
fn build_settings_come_from_the_profile_that_was_used() {
    let manifest = "[profile.dev.package.x]\nlto = \"off\"\n\
        [profile.release]\nlto = true # all crates\ncodegen-units = 1\n\
        [profile.quick]\ninherits = \"release\"\ncodegen-units = 16\n";
    let setting = |profile, key| profile_setting(manifest, profile, key);
    assert_eq!(setting("release", "lto"), Some("true"));
    assert_eq!(setting("quick", "lto"), Some("true"));
    assert_eq!(setting("quick", "codegen-units"), Some("16"));
    assert_eq!(setting("dev", "lto"), None);
    assert_eq!(lto_name("true"), "fat");

    let build = stamp::build().expect("the profile of this test");
    assert_eq!(build["debug_assertions"], cfg!(debug_assertions));
    let profile = build["profile"].as_str().expect("profile name");
    assert!(
        ["dev", "release"].contains(&profile)
            || stamp::MANIFEST.contains(&format!("[profile.{profile}]")),
        "{profile}"
    );
    assert!(build["codegen_units"]
        .as_u64()
        .is_some_and(|units| units > 0));
}

#[test]
fn saved_colors_are_not_multiplied_by_their_alpha() {
    let mut pixels = [
        [10, 20, 30, 255],
        [0, 0, 0, 0],
        [64, 128, 0, 128],
        [200, 0, 0, 100],
    ]
    .concat();
    straighten_alpha(&mut pixels);
    let expected = [
        [10, 20, 30, 255],
        [0, 0, 0, 0],
        [128, 255, 0, 128],
        [255, 0, 0, 100],
    ]
    .concat();
    assert_eq!(pixels, expected);
}

/// Measures the example scene over the eastern edge of its square, so that every picture shows
/// the square on its left and the ground on its right.
fn measure_small(scratch: &Scratch) -> (LoadedScene, Measured) {
    let mut scene: Value = serde_json::from_str(SMALL).expect("example scene");
    scene["frames"] = json!([[20, 0, 1, 0, 0], [21, 0, 1, 0, 0]]);
    scene["save_frames"] = json!([0, 1]);
    scene["evict_tiles_before_lap"] = json!(true);
    scene["measured_laps"] = json!(2);
    let loaded =
        LoadedScene::load(&scratch.write("scene.json", &scene.to_string())).expect("scene");
    let style = loaded.style_json(Path::new("unused")).expect("style");
    let images = scratch.0.join("images");
    std::fs::create_dir(&images).expect("image directory");
    let measured = maplibre::platform::run_multithreaded(async {
        measure(&loaded.scene, &style, &images).await
    })
    .expect("runtime")
    .expect("measured scene");
    (loaded, measured)
}

#[test]
fn a_scene_without_files_is_drawn_and_measured_offline() {
    let scratch = Scratch::new("draw");
    let (loaded, measured) = measure_small(&scratch);
    for name in [
        "small-0000-path.png",
        "small-0000-settled.png",
        "small-0001-path.png",
        "small-0001-settled.png",
    ] {
        let image: RgbaImage = image::open(scratch.0.join("images").join(name))
            .expect("saved image")
            .to_rgba8();
        assert_eq!(image.dimensions(), (64, 48), "{name}");
        assert_eq!(image.get_pixel(8, 24).0, [0, 0, 255, 255], "{name}");
        assert_eq!(image.get_pixel(56, 24).0, [128, 128, 128, 255], "{name}");
    }

    let report = measured_report(&loaded, &json!({}), &json!({}), &measured);
    assert_eq!(report["status"], "measured");
    assert_eq!(report["images"].as_array().map(Vec::len), Some(4));
    assert_ne!(report["gpu"]["adapter"], "");
    assert!(report["draw_calls"].as_u64().is_some_and(|draws| draws > 0));
    assert!(report["process_cpu_ms"]
        .as_f64()
        .is_some_and(|ms| ms >= 0.0));
    let laps = report["laps"].as_array().expect("laps");
    assert_eq!(laps.len(), 2);
    for lap in laps {
        let times = |list: &str| -> Vec<f64> {
            let list = lap[list].as_array().expect("one time for each frame");
            list.iter().filter_map(Value::as_f64).collect()
        };
        let (frames, drains) = (times("frame_ms"), times("drain_ms"));
        assert_eq!((frames.len(), drains.len()), (2, 2));
        assert!(frames.iter().all(|ms| *ms > 0.0), "{frames:?}");
        let inside: f64 = frames.iter().chain(&drains).sum();
        assert!(lap["wall_ms"].as_f64().is_some_and(|wall| wall >= inside));
    }
}

/// What is wrong with the example scene when it has another style.
fn error_with_style(scratch: &Scratch, style: Value) -> String {
    let scene = small_with("style", style);
    let loaded = LoadedScene::load(&scratch.write("scene.json", &scene)).expect("scene");
    let style = loaded.style_json(&scratch.0).expect("style");
    maplibre::platform::run_multithreaded(async {
        measure(&loaded.scene, &style, &scratch.0)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    })
    .expect("runtime")
    .expect_err("a style the engine cannot draw")
}

#[test]
fn a_source_that_is_not_there_fails_the_run() {
    let scratch = Scratch::new("no-source");
    let url = directory_url(&scratch.0).expect("file URL");
    let style = json!({
        "version": 8,
        "sources": {"tiles": {"type": "vector", "url": format!("pmtiles://{url}/none.pmtiles")}},
        "layers": []
    });
    assert_eq!(
        error_with_style(&scratch, style),
        "source tiles cannot be read"
    );
}

#[test]
fn a_pattern_the_engine_would_leave_out_fails_the_run() {
    let scratch = Scratch::new("pattern");
    for (kind, paint) in [
        ("background", json!({"background-pattern": "dots"})),
        (
            "fill",
            json!({"fill-color": "#000", "fill-pattern": "dots"}),
        ),
        ("line", json!({"line-pattern": "dots"})),
    ] {
        let mut scene: Value = serde_json::from_str(SMALL).expect("example scene");
        let mut style = scene["style"].take();
        style["layers"][1] =
            json!({"id": "dotted", "type": kind, "source": "square", "paint": paint});
        assert_eq!(
            error_with_style(&scratch, style),
            "the engine would leave out the pattern of layer dotted"
        );
    }
}

#[test]
fn the_first_warning_of_the_engine_is_remembered() {
    let warnings = EngineWarnings::default();
    let log = tracing_subscriber::registry().with(warnings.layer());
    tracing::subscriber::with_default(log, || {
        tracing::warn!(target: "wgpu_hal::vulkan", "about the machine");
        tracing::info!(target: "maplibre::io", "not a warning");
        assert_eq!(warnings.first(), None);
        tracing::warn!(target: "maplibre::io", range = "0-255", "glyphs unavailable");
        tracing::error!(target: "maplibre::render", "later");
    });
    assert_eq!(
        warnings.first(),
        Some("maplibre::io message=glyphs unavailable range=\"0-255\"")
    );
}

#[test]
fn a_request_to_the_network_counts_as_a_warning() {
    let warnings = EngineWarnings::default();
    let log = tracing_subscriber::registry().with(warnings.layer());
    let answer = tracing::subscriber::with_default(log, || {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(NoNetwork.fetch("http://localhost/0/0/0.pbf"))
    });
    assert!(answer.is_err());
    assert!(warnings
        .first()
        .is_some_and(|text| text.ends_with("needs the network for http://localhost/0/0/0.pbf")));
}
