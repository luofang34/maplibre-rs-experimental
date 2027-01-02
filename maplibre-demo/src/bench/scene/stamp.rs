//! Which engine commit and which build settings this program was made with.

use serde_json::{json, Value};

/// The workspace manifest of this build, for settings cargo does not pass to a build script.
pub const MANIFEST: &str = include_str!("../../../../Cargo.toml");

const ENGINE: &str = "maplibre-rs-experimental";

/// The engine entry of a report, or why this build cannot make one.
pub fn engine() -> Result<Value, String> {
    let revision = option_env!("MAPLIBRE_DEMO_REVISION");
    let dirty = option_env!("MAPLIBRE_DEMO_DIRTY").and_then(|dirty| dirty.parse::<bool>().ok());
    match (revision, dirty) {
        (Some(revision), Some(dirty)) => Ok(json!({
            "name": ENGINE,
            "revision": revision,
            "dirty": dirty,
        })),
        _ => Err("this program was built without git, so its commit is not known".to_owned()),
    }
}

/// The build entry of a report. Settings given to cargo as `--config` arguments are not seen.
pub fn build() -> Result<Value, String> {
    let (Some(profile), Some(opt_level)) = (
        option_env!("MAPLIBRE_DEMO_PROFILE"),
        option_env!("MAPLIBRE_DEMO_OPT_LEVEL"),
    ) else {
        return Err("the cargo profile of this program is not known".to_owned());
    };
    let lto = option_env!("MAPLIBRE_DEMO_LTO")
        .or_else(|| profile_setting(MANIFEST, profile, "lto"))
        .unwrap_or("false");
    let codegen_units = option_env!("MAPLIBRE_DEMO_CODEGEN_UNITS")
        .or_else(|| profile_setting(MANIFEST, profile, "codegen-units"))
        .unwrap_or(default_codegen_units(MANIFEST, profile));
    let codegen_units: u32 = codegen_units
        .parse()
        .map_err(|error| format!("codegen-units of profile {profile}: {error}"))?;
    Ok(json!({
        "profile": profile,
        "opt_level": opt_level,
        "lto": lto_name(lto),
        "codegen_units": codegen_units,
        "debug_assertions": cfg!(debug_assertions),
    }))
}

/// What cargo means by the value: `true` is `fat`, and `false` still optimizes across the
/// codegen units of one crate.
pub fn lto_name(value: &str) -> &str {
    match value {
        "true" => "fat",
        "false" => "thin-local",
        other => other,
    }
}

/// Cargo's own value: 256 for profiles made for incremental builds, 16 for the others.
fn default_codegen_units(manifest: &str, profile: &str) -> &'static str {
    match profile {
        "dev" | "test" => "256",
        "release" | "bench" => "16",
        custom => match setting(manifest, custom, "inherits") {
            Some(parent) if parent != custom => default_codegen_units(manifest, parent),
            _ => "16",
        },
    }
}

/// A setting of a profile in the manifest, or of the profile it inherits from.
pub fn profile_setting<'a>(manifest: &'a str, profile: &str, key: &str) -> Option<&'a str> {
    setting(manifest, profile, key).or_else(|| {
        let parent = match profile {
            "test" => "dev",
            "bench" => "release",
            custom => setting(manifest, custom, "inherits").filter(|parent| *parent != custom)?,
        };
        profile_setting(manifest, parent, key)
    })
}

fn setting<'a>(manifest: &'a str, profile: &str, key: &str) -> Option<&'a str> {
    let header = format!("[profile.{profile}]");
    manifest
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != header)
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .find(|(name, _)| name.trim() == key)
        .and_then(|(_, value)| value.split('#').next())
        .map(|value| value.trim().trim_matches(['"', '\'']))
}
