//! WGSL validation with relative include expansion.
use std::{
    collections::HashSet,
    env,
    io::{self, Write},
    path::{Path, PathBuf},
};

use naga::{
    back,
    front::wgsl,
    valid::{Capabilities, ValidationError, ValidationFlags, Validator},
};
use walkdir::WalkDir;

mod minify;
mod uniformity;

pub use minify::minify_wgsl;
pub use uniformity::{check_derivatives, NonUniformDerivative};

/// A shader build failure with its path and original cause.
#[derive(Debug, thiserror::Error)]
pub enum WgslError {
    /// An included file could not be read or expanded.
    #[error("loading shader {}: {source}", path.display())]
    Io {
        /// Shader file path.
        path: PathBuf,
        /// Underlying I/O failure.
        #[source]
        source: io::Error,
    },
    /// WGSL syntax is invalid.
    #[error("parsing shader {}: {source}", path.display())]
    Parse {
        /// Shader entry path.
        path: PathBuf,
        /// Parser diagnostics, including source spans.
        #[source]
        source: wgsl::ParseError,
    },
    /// A parsed shader violates WGSL validation rules.
    #[error("validating shader {}: {source}", path.display())]
    Validation {
        /// Shader entry path.
        path: PathBuf,
        /// Validation diagnostics, including source spans.
        #[source]
        source: Box<naga::WithSpan<ValidationError>>,
    },
    /// Browsers may refuse the shader although naga accepts it.
    #[error("checking shader {}: {source}", path.display())]
    NonUniform {
        /// Shader entry path.
        path: PathBuf,
        /// The function, and the operation in it that some pixels may skip.
        #[source]
        source: NonUniformDerivative,
    },
    /// A valid shader could not be written out to compare it with its minified form.
    #[error("rewriting shader {}: {source}", path.display())]
    Rewrite {
        /// Shader entry path.
        path: PathBuf,
        /// What the writer does not support.
        #[source]
        source: back::wgsl::Error,
    },
    /// The minified shader does something else than its source, or is not valid.
    #[error(
        "minifying shader {} changed its meaning: a function may use a module-level name that \
         one of its parameters or variables also has; rename the local one",
        path.display()
    )]
    Minified {
        /// Shader entry path.
        path: PathBuf,
        /// Why the minified shader is not valid, if it is not. Spans refer to the minified text.
        #[source]
        source: Option<Box<WgslError>>,
    },
    /// Cargo did not supply a usable manifest directory.
    #[error("reading CARGO_MANIFEST_DIR: {0}")]
    Manifest(#[from] env::VarError),
    /// A directory entry could not be inspected.
    #[error("walking shader sources: {0}")]
    Walk(#[from] walkdir::Error),
    /// Cargo build instructions could not be written.
    #[error("writing cargo shader instructions: {0}")]
    Output(#[source] io::Error),
}

fn validate_wgsl(validator: &mut Validator, path: &Path) -> Result<(), WgslError> {
    let shader = load_wgsl(path, &mut HashSet::new()).map_err(|source| WgslError::Io {
        path: path.into(),
        source,
    })?;
    let original = rewritten(validator, path, &shader)?;
    let source = match rewritten(validator, path, &minify_wgsl(&shader)) {
        Ok(minified) if minified == original => return Ok(()),
        Ok(_) => None,
        Err(source) => Some(Box::new(source)),
    };
    Err(WgslError::Minified {
        path: path.into(),
        source,
    })
}

/// The shader as naga writes it once it is valid, without the names of parameters and variables.
fn rewritten(validator: &mut Validator, path: &Path, shader: &str) -> Result<String, WgslError> {
    let mut module = wgsl::parse_str(shader).map_err(|source| WgslError::Parse {
        path: path.into(),
        source,
    })?;
    let entry_points = module.entry_points.iter_mut();
    for function in entry_points
        .map(|entry| &mut entry.function)
        .chain(module.functions.iter_mut().map(|(_, function)| function))
    {
        for argument in &mut function.arguments {
            argument.name = None;
        }
        for (_, variable) in function.local_variables.iter_mut() {
            variable.name = None;
        }
        function
            .named_expressions
            .values_mut()
            .for_each(String::clear);
    }
    let info = validator
        .validate(&module)
        .map_err(|source| WgslError::Validation {
            path: path.into(),
            source: Box::new(source),
        })?;
    check_derivatives(&module, shader).map_err(|source| WgslError::NonUniform {
        path: path.into(),
        source,
    })?;
    back::wgsl::write_string(&module, &info, back::wgsl::WriterFlags::EXPLICIT_TYPES).map_err(
        |source| WgslError::Rewrite {
            path: path.into(),
            source,
        },
    )
}

fn load_wgsl(path: &Path, active: &mut HashSet<PathBuf>) -> io::Result<String> {
    let path = path.to_path_buf();
    if !active.insert(path.clone()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("cyclic WGSL include at {}", path.display()),
        ));
    }

    let source = std::fs::read_to_string(&path)?;
    let mut expanded = String::new();
    for line in source.lines() {
        if let Some(relative_path) = line.strip_prefix("// @include ") {
            let include_path = path
                .parent()
                .unwrap_or_else(|| Path::new(""))
                .join(relative_path.trim());
            expanded.push_str(&load_wgsl(&include_path, active)?);
        } else {
            expanded.push_str(line);
            expanded.push('\n');
        }
    }
    active.remove(&path);
    Ok(expanded)
}

/// Validates shaders below Cargo's manifest directory and emits rebuild instructions.
///
/// Errors retain shader paths and parser, validation, or filesystem diagnostics.
pub fn validate_project_wgsl_blocking() -> Result<(), WgslError> {
    let root = env::var("CARGO_MANIFEST_DIR")?;
    validate_directory_blocking(Path::new(&root), &mut io::stdout().lock())
}

fn validate_directory_blocking(root: &Path, output: &mut impl Write) -> Result<(), WgslError> {
    let mut validator = Validator::new(ValidationFlags::all(), Capabilities::all());
    for entry in WalkDir::new(root) {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type().is_file() && path.extension().is_some_and(|ext| ext == "wgsl") {
            writeln!(output, "cargo:rerun-if-changed={}", path.display())
                .map_err(WgslError::Output)?;
            validate_wgsl(&mut validator, path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
