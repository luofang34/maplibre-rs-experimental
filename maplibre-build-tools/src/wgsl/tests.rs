#![allow(clippy::expect_used, clippy::panic)]
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use super::load_wgsl;

struct WgslFixture {
    root: PathBuf,
}

impl WgslFixture {
    fn new() -> io::Result<Self> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "maplibre-wgsl-include-{}-{:?}-{nonce}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&root)?;
        Ok(Self { root })
    }

    fn write(&self, name: &str, source: &str) -> io::Result<PathBuf> {
        let path = self.root.join(name);
        fs::write(&path, source)?;
        Ok(path)
    }
}

impl Drop for WgslFixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).ok();
    }
}

#[test]
fn expands_relative_includes() {
    let fixture = WgslFixture::new().expect("temporary fixture should be created");
    fixture
        .write("shared.wgsl", "const VALUE: f32 = 1.0;\n")
        .expect("shared shader should be written");
    let entry = fixture
        .write(
            "entry.wgsl",
            "// @include shared.wgsl\nfn read() -> f32 { return VALUE; }\n",
        )
        .expect("entry shader should be written");

    let expanded =
        load_wgsl(&entry, &mut HashSet::new()).expect("relative include should be expanded");

    assert!(expanded.contains("const VALUE: f32 = 1.0;"));
    assert!(expanded.contains("fn read() -> f32"));
}

#[test]
fn rejects_include_cycles() {
    let fixture = WgslFixture::new().expect("temporary fixture should be created");
    let first = fixture
        .write("first.wgsl", "// @include second.wgsl\n")
        .expect("first shader should be written");
    fixture
        .write("second.wgsl", "// @include first.wgsl\n")
        .expect("second shader should be written");

    let error = load_wgsl(Path::new(&first), &mut HashSet::new())
        .expect_err("include cycle should be rejected");

    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn invalid_shader_returns_its_path_and_parser_error() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = WgslFixture::new()?;
    let path = fixture.write("broken.wgsl", "this is not a shader")?;
    let result = super::validate_directory_blocking(&fixture.root, &mut Vec::new());
    assert!(matches!(result, Err(super::WgslError::Parse { path: p, .. }) if p == path));
    Ok(())
}

#[test]
fn a_local_hiding_a_used_module_name_is_a_minifier_error() -> Result<(), Box<dyn std::error::Error>>
{
    const HIDING: &str =
        "const shade = 0.5; fn f() -> f32 { let shade = shade * 2.0; return shade; }";
    let minify_error = |source: &str| -> io::Result<_> {
        let fixture = WgslFixture::new()?;
        let path = fixture.write("hiding.wgsl", source)?;
        match super::validate_directory_blocking(&fixture.root, &mut Vec::new()) {
            Err(super::WgslError::Minified { path: p, source }) if p == path => Ok(source),
            other => panic!("expected a minifier error, got {other:?}"),
        }
    };
    let invalid = minify_error(HIDING)?;
    assert!(matches!(
        invalid.as_deref(),
        Some(super::WgslError::Parse { .. })
    ));
    let other_meaning = minify_error(&format!("const a = 3.0; {HIDING}"))?;
    assert!(other_meaning.is_none());
    Ok(())
}

#[test]
fn missing_directory_returns_a_walk_error() {
    let result = super::validate_directory_blocking(
        Path::new("/nonexistent-shader-source-directory"),
        &mut Vec::new(),
    );
    assert!(matches!(result, Err(super::WgslError::Walk(_))));
}

#[test]
fn rewritten_shaders_differ_by_what_they_do_but_not_by_local_names() -> Result<(), super::WgslError>
{
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    let mut rewritten =
        |source: &str| super::rewritten(&mut validator, Path::new("test.wgsl"), source);
    let original = rewritten(
        "fn f(left: f32, right: f32) -> f32 { let half = left * 0.5; return half - right; }",
    )?;
    assert_eq!(
        rewritten("fn f(a:f32,b:f32)->f32{let c=a*0.5;return c-b;}")?,
        original
    );
    assert_ne!(
        rewritten("fn f(a:f32,b:f32)->f32{let c=a*0.5;return c-a;}")?,
        original
    );
    Ok(())
}

#[test]
fn a_derivative_that_some_pixels_skip_is_an_error_about_the_file_that_skips_it(
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = WgslFixture::new()?;
    fixture.write(
        "shadow.wgsl.part",
        "fn shadow(depth: f32) -> f32 { return fwidth(depth); }\n",
    )?;
    fixture.write(
        "line.wgsl",
        "// @include shadow.wgsl.part
        @fragment fn main(@location(0) flag: f32) -> @location(0) vec4<f32> {
            if flag > 0.5 { return vec4<f32>(shadow(flag)); }
            return vec4<f32>(1.0);
        }",
    )?;
    let error = super::validate_directory_blocking(&fixture.root, &mut Vec::new())
        .expect_err("some pixels skip the derivative")
        .to_string();
    for part in ["line.wgsl", "`fwidth(depth); }` in main -> shadow"] {
        assert!(error.contains(part), "{part} is missing from: {error}");
    }
    Ok(())
}

#[test]
fn a_shader_may_switch_the_check_of_derivatives_off() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = WgslFixture::new()?;
    fixture.write(
        "line.wgsl",
        "@diagnostic(off, derivative_uniformity)
        @fragment fn main(@location(0) flag: f32) -> @location(0) vec4<f32> {
            if flag > 0.5 { return vec4<f32>(fwidth(flag)); }
            return vec4<f32>(1.0);
        }",
    )?;
    super::validate_directory_blocking(&fixture.root, &mut Vec::new())?;
    Ok(())
}
