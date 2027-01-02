//! Scene files of the shared native comparison: parsing, checking and hashing.

use std::path::{Component, Path, PathBuf, Prefix};

use serde::Deserialize;
use sha2::{Digest, Sha256};

const SCENE_VERSION: u32 = 1;

/// The order of the numbers of a pose.
const POSE_ORDER: [&str; 5] = ["lon", "lat", "zoom", "bearing", "pitch"];

/// Stands for the address of the fixtures directory in a style.
const FIXTURES: &str = "{fixtures}";

/// A scene file. A member this driver does not know is an error, because the scene may need it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    scene_version: u32,
    pub name: String,
    #[serde(rename = "description")]
    _description: String,
    /// Logical pixels.
    pub width: u32,
    pub height: u32,
    /// Physical pixels for each logical pixel.
    pub pixel_ratio: f64,
    pub msaa: u32,
    pub frame_interval_ns: u64,
    /// `None` for a style that reads no files.
    fixture: Option<Fixture>,
    style: StyleSource,
    /// What the engine must be able to draw, such as `layer:hillshade`.
    pub requires: Vec<String>,
    pub warmup_laps: u32,
    /// Whether every lap starts without the tiles that the first frame does not show.
    pub evict_tiles_before_lap: bool,
    pub measured_laps: u32,
    /// Frames to save as images, counted from 0.
    pub save_frames: Vec<usize>,
    pose: Vec<String>,
    pub frames: Vec<Pose>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    snapshot: String,
    /// The SHA-256 of the snapshot's manifest, which also names its directory.
    manifest_sha256: String,
}

/// A style file, relative to the scene file, or the style itself.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
enum StyleSource {
    Path(String),
    Inline(serde_json::Map<String, serde_json::Value>),
}

/// The camera of one frame, with angles in degrees and the zoom of 512 pixel tiles.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(from = "[f64; 5]")]
pub struct Pose {
    pub lon: f64,
    pub lat: f64,
    pub zoom: f64,
    pub bearing: f64,
    pub pitch: f64,
}

impl From<[f64; 5]> for Pose {
    fn from([lon, lat, zoom, bearing, pitch]: [f64; 5]) -> Self {
        Self {
            lon,
            lat,
            zoom,
            bearing,
            pitch,
        }
    }
}

impl Scene {
    /// The first thing wrong with the scene, if any.
    fn problem(&self) -> Option<&'static str> {
        let in_name = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        let rising = |pair: &[usize]| matches!(pair, [a, b] if a < b);
        [
            (
                self.scene_version != SCENE_VERSION,
                "scene_version is not 1",
            ),
            (
                self.name.is_empty() || !self.name.chars().all(in_name),
                "name must be a-z, 0-9 or -",
            ),
            (self.width == 0 || self.height == 0, "the view is empty"),
            (
                !self.pixel_ratio.is_finite() || self.pixel_ratio <= 0.0,
                "pixel_ratio must be above 0",
            ),
            (self.msaa == 0, "msaa must be at least 1"),
            (
                self.frame_interval_ns == 0,
                "frame_interval_ns must be above 0",
            ),
            (self.measured_laps == 0, "measured_laps must be at least 1"),
            (
                self.pose != POSE_ORDER,
                "pose is not [lon, lat, zoom, bearing, pitch]",
            ),
            (self.frames.is_empty(), "frames is empty"),
            (
                self.save_frames
                    .iter()
                    .any(|frame| *frame >= self.frames.len()),
                "save_frames is past the last frame",
            ),
            (
                !self.save_frames.windows(2).all(rising),
                "save_frames must rise",
            ),
            (
                self.frames.iter().any(|pose| pose.lat.abs() > 85.0),
                "a latitude is past 85 degrees",
            ),
            (
                self.frames
                    .iter()
                    .any(|pose| !(0.0..90.0).contains(&pose.pitch)),
                "a pitch is outside 0 to 90",
            ),
        ]
        .into_iter()
        .find_map(|(wrong, problem)| wrong.then_some(problem))
    }

    /// Width and height of the picture in physical pixels.
    pub fn physical_size(&self) -> (u32, u32) {
        let physical = |logical: u32| (f64::from(logical) * self.pixel_ratio).round() as u32;
        (physical(self.width), physical(self.height))
    }
}

/// A checked scene, the hash that identifies it in reports, and the text of its style.
#[derive(Clone, Debug)]
pub struct LoadedScene {
    pub scene: Scene,
    pub sha256: String,
    /// Still with the fixtures placeholder in it.
    style: String,
}

impl LoadedScene {
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = read(path)?;
        let scene: Scene = serde_json::from_slice(&bytes)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if let Some(problem) = scene.problem() {
            return Err(format!("{}: {problem}", path.display()));
        }
        let (style, sha256) = match &scene.style {
            StyleSource::Inline(style) => (
                serde_json::Value::Object(style.clone()).to_string(),
                scene_hash(&[&bytes]),
            ),
            StyleSource::Path(relative) => {
                let style_path = path.parent().unwrap_or(Path::new(".")).join(relative);
                let style = read(&style_path)?;
                let sha256 = scene_hash(&[&bytes, &style]);
                let style = String::from_utf8(style)
                    .map_err(|error| format!("{}: {error}", style_path.display()))?;
                (style, sha256)
            }
        };
        if scene.fixture.is_none() && style.contains(FIXTURES) {
            return Err(format!(
                "{}: the scene names no fixture, but its style reads one",
                path.display()
            ));
        }
        Ok(Self {
            scene,
            sha256,
            style,
        })
    }

    /// The style as JSON text that reads its files from the snapshot in `fixtures`.
    pub fn style_json(&self, fixtures: &Path) -> Result<String, String> {
        let Some(fixture) = &self.scene.fixture else {
            return Ok(self.style.clone());
        };
        let directory = std::path::absolute(fixtures)
            .map_err(|error| format!("{}: {error}", fixtures.display()))?;
        if directory
            .file_name()
            .is_none_or(|name| *name != *fixture.manifest_sha256)
        {
            return Err(format!(
                "{} is not the directory of snapshot {} ({})",
                directory.display(),
                fixture.snapshot,
                fixture.manifest_sha256
            ));
        }
        Ok(self.style.replace(FIXTURES, &directory_url(&directory)?))
    }
}

/// The SHA-256 of a scene file, and of its style file if it names one. Carriage returns do not
/// count, so a checkout with Windows line endings gives the same hash.
pub fn scene_hash(files: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"maplibre-arena-scene-v1\n");
    for file in files {
        let bytes: Vec<u8> = file.iter().copied().filter(|byte| *byte != b'\r').collect();
        hash.update(format!("{}\n", bytes.len()));
        hash.update(&bytes);
    }
    format!("{:x}", hash.finalize())
}

/// The `file:///` URL of an absolute directory, percent-encoded, without a slash at the end.
pub fn directory_url(directory: &Path) -> Result<String, String> {
    let unsupported = || format!("{} has no file URL", directory.display());
    let mut url = String::from("file://");
    for component in directory.components() {
        let name = match component {
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                    url.push_str(&format!("/{}:", char::from(drive)));
                    continue;
                }
                _ => return Err(unsupported()),
            },
            Component::RootDir => continue,
            other => other.as_os_str().to_str().ok_or_else(unsupported)?,
        };
        url.push('/');
        for byte in name.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    url.push(char::from(byte));
                }
                _ => url.push_str(&format!("%{byte:02X}")),
            }
        }
    }
    Ok(url)
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))
}

/// Checks that `directory` exists and is empty, so no older picture can pass for a new one.
pub fn empty_directory(directory: &Path) -> Result<PathBuf, String> {
    let mut entries = std::fs::read_dir(directory)
        .map_err(|error| format!("image directory {}: {error}", directory.display()))?;
    if entries.next().is_some() {
        return Err(format!(
            "image directory {} is not empty",
            directory.display()
        ));
    }
    Ok(directory.to_owned())
}
