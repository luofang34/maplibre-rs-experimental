//! Errors of a chart pack build. Messages name the file, zip entry or sheet involved; the
//! underlying cause is kept as the error source rather than repeated in the message.

use std::path::PathBuf;

use maplibre_chartpack::{pyramid::PyramidError, reader::ReadError, writer::WriteError};

/// Why a build failed.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    /// The command line is incomplete or malformed.
    #[error("{0}")]
    Usage(String),
    /// A numeric option value does not parse.
    #[error("{flag} takes a number, got {value:?}")]
    Number {
        /// The option.
        flag: String,
        /// The text given.
        value: String,
        /// Why it does not parse.
        #[source]
        source: std::num::ParseIntError,
    },
    /// A file could not be opened, read, created or written.
    #[error("{action} {}", path.display())]
    Io {
        /// What was being done: "reading", "creating", ...
        action: &'static str,
        /// The file or directory.
        path: PathBuf,
        /// The I/O failure.
        #[source]
        source: std::io::Error,
    },
    /// A JSON input (overrides, provenance) does not parse.
    #[error("parsing {}", path.display())]
    JsonParse {
        /// The JSON file.
        path: PathBuf,
        /// The parse failure.
        #[source]
        source: serde_json::Error,
    },
    /// A JSON output could not be serialised.
    #[error("serialising {}", path.display())]
    JsonWrite {
        /// The file it was meant for.
        path: PathBuf,
        /// The serialisation failure.
        #[source]
        source: serde_json::Error,
    },
    /// The source zip cannot be opened as an archive.
    #[error("opening zip {}", path.display())]
    ZipArchive {
        /// The zip file.
        path: PathBuf,
        /// The archive failure.
        #[source]
        source: zip::result::ZipError,
    },
    /// A zip entry cannot be found or read.
    #[error("reading zip entry {entry}")]
    ZipEntry {
        /// The entry name.
        entry: String,
        /// The archive failure.
        #[source]
        source: zip::result::ZipError,
    },
    /// A sheet's GeoTIFF cannot be decoded.
    #[error("reading {entry}")]
    GeoTiff {
        /// The zip entry holding the sheet.
        entry: String,
        /// The decoding failure.
        #[source]
        source: GeoTiffError,
    },
    /// A sheet cannot be placed or prepared.
    #[error("{name}: {reason}")]
    Sheet {
        /// The sheet name.
        name: String,
        /// What is wrong with it.
        reason: String,
    },
    /// Neatline detection on a sheet failed.
    #[error("neatline of {name}: fit collapsed to {bounds:?}")]
    Neatline {
        /// The sheet name.
        name: String,
        /// The collapsed `[west, south, east, north]`.
        bounds: [f64; 4],
    },
    /// A review or crop PNG could not be encoded.
    #[error("writing PNG {}", path.display())]
    Png {
        /// The PNG file.
        path: PathBuf,
        /// The encoding failure.
        #[source]
        source: png::EncodingError,
    },
    /// A sheet's pyramid could not be encoded.
    #[error("encoding the pyramid of {name}")]
    Pyramid {
        /// The sheet name.
        name: String,
        /// The encoding failure.
        #[source]
        source: PyramidError,
    },
    /// A pack could not be written.
    #[error("writing pack {}", path.display())]
    PackWrite {
        /// The pack file.
        path: PathBuf,
        /// The writer failure.
        #[source]
        source: WriteError,
    },
    /// A written pack could not be read back.
    #[error("reading back pack {}", path.display())]
    PackRead {
        /// The pack file.
        path: PathBuf,
        /// The reader failure.
        #[source]
        source: ReadError,
    },
    /// A written pack does not hold what was encoded.
    #[error("pack {}: {reason}", path.display())]
    PackCheck {
        /// The pack file.
        path: PathBuf,
        /// What does not match.
        reason: String,
    },
}

impl BuildError {
    /// Maps an I/O failure on `path` to [`BuildError::Io`].
    pub(crate) fn io(
        action: &'static str,
        path: impl Into<PathBuf>,
    ) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.into();
        move |source| Self::Io {
            action,
            path,
            source,
        }
    }

    /// Maps a PNG encoding failure on `path` to [`BuildError::Png`].
    pub(crate) fn png(path: impl Into<PathBuf>) -> impl FnOnce(png::EncodingError) -> Self {
        let path = path.into();
        move |source| Self::Png { path, source }
    }

    /// A [`BuildError::Sheet`] for sheet `name`.
    pub(crate) fn sheet(name: &str, reason: impl Into<String>) -> Self {
        Self::Sheet {
            name: name.to_owned(),
            reason: reason.into(),
        }
    }
}

/// Why a GeoTIFF sheet cannot be decoded.
#[derive(Debug, thiserror::Error)]
pub enum GeoTiffError {
    /// The TIFF structure or a required tag cannot be read.
    #[error("TIFF decoding failed")]
    Tiff(#[from] tiff::TiffError),
    /// A GeoKey the projection needs is absent.
    #[error("GeoKey {name} ({id}) missing")]
    MissingGeoKey {
        /// The GeoKey name.
        name: String,
        /// The GeoKey id.
        id: u16,
    },
    /// The sheet uses a feature this reader does not support.
    #[error("{0}")]
    Unsupported(String),
    /// The sheet is internally inconsistent or truncated.
    #[error("{0}")]
    Malformed(String),
    /// An LZW strip does not decode.
    #[error("corrupt LZW strip after {written} bytes")]
    Lzw {
        /// Bytes decoded before the failure.
        written: usize,
        /// The LZW failure.
        #[source]
        source: weezl::LzwError,
    },
}
