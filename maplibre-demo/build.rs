//! Records which commit and profile the benchmark driver was built from, for its reports.

use std::{env, path::Path, process::Command};

/// Sources of the program besides this package; a change to one can change whether the
/// checkout matches its commit.
const WATCHED: [&str; 6] = [
    "src",
    "Cargo.toml",
    "../Cargo.toml",
    "../crates",
    "../maplibre",
    "../maplibre-winit",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var_os("CARGO_FEATURE_HEADLESS").is_none() {
        return;
    }
    for path in WATCHED {
        println!("cargo:rerun-if-changed={path}");
    }
    record_profile();
    record_commit();
}

/// Cargo tells a build script the optimization level, but the profile only as the directory that
/// holds `build`, and link-time settings only when the environment overrides them.
fn record_profile() {
    let profile = env::var_os("OUT_DIR").and_then(|dir| {
        let build_dir = Path::new(&dir)
            .ancestors()
            .find(|directory| directory.ends_with("build"))?;
        Some(build_dir.parent()?.file_name()?.to_str()?.to_owned())
    });
    let Some(dir) = profile else {
        return;
    };
    let profile = if dir == "debug" { "dev" } else { dir.as_str() };
    println!("cargo:rustc-env=MAPLIBRE_DEMO_PROFILE={profile}");
    if let Ok(level) = env::var("OPT_LEVEL") {
        println!("cargo:rustc-env=MAPLIBRE_DEMO_OPT_LEVEL={level}");
    }
    let prefix = format!("CARGO_PROFILE_{}", profile.to_uppercase().replace('-', "_"));
    for setting in ["LTO", "CODEGEN_UNITS"] {
        let variable = format!("{prefix}_{setting}");
        println!("cargo:rerun-if-env-changed={variable}");
        if let Ok(value) = env::var(variable) {
            println!("cargo:rustc-env=MAPLIBRE_DEMO_{setting}={value}");
        }
    }
}

/// Without git or outside a checkout nothing is recorded, and the driver refuses to report.
fn record_commit() {
    let (Some(revision), Some(changes)) = (
        git(&["rev-parse", "HEAD"]),
        git(&["--no-optional-locks", "status", "--porcelain"]),
    ) else {
        return;
    };
    println!("cargo:rustc-env=MAPLIBRE_DEMO_REVISION={revision}");
    println!(
        "cargo:rustc-env=MAPLIBRE_DEMO_DIRTY={}",
        !changes.is_empty()
    );
    // The log of HEAD grows with every commit and checkout, also when no source file changes.
    for file in ["HEAD", "logs/HEAD"] {
        if let Some(path) = git(&["rev-parse", "--git-path", file]) {
            if Path::new(&path).exists() {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }
}

fn git(arguments: &[&str]) -> Option<String> {
    let output = Command::new("git").args(arguments).output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    output.status.success().then(|| text.trim().to_owned())
}
