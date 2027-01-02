//! Unified MLT v1 (`Tag01`) and v2 (`Tag02`) layer dispatch separating 2D vector layers from
//! v2 `Meshes` (`0xE`) layers.

use mlt_core::{Decoder, GeometryLayout, Layer};

use super::{
    mesh::DecodedMeshLayer,
    stream::{decode_columnar_layer, decode_columnar_parsed, ColumnarLayer},
};

/// Decoded MLT layer, routed either to the traditional 2D vector tessellator or the 3D mesh pipeline.
pub(crate) enum DecodedMltLayer<'a> {
    Vector(ColumnarLayer<'a>),
    Mesh(DecodedMeshLayer<'a>),
}

/// Decodes a raw MLT `Tag01` or `Tag02` layer into its columnar representation.
/// Unknown future tags return `Ok(None)` so decoders skip unrecognized extensions cleanly.
pub(crate) fn decode_mlt_layer<'a>(
    layer: Layer<'a>,
    decoder: &mut Decoder,
) -> Result<Option<DecodedMltLayer<'a>>, Box<dyn std::error::Error + Send + Sync>> {
    match layer {
        Layer::Tag01(layer01) => {
            let col = decode_columnar_layer(layer01, decoder)?;
            Ok(Some(DecodedMltLayer::Vector(col)))
        }
        Layer::Tag02(layer02) => {
            let parsed02 = layer02.decode_all(decoder)?;
            if parsed02.layer().geometry_values().layout() == GeometryLayout::Meshes {
                let mesh = DecodedMeshLayer::from_parsed(parsed02)?;
                Ok(Some(DecodedMltLayer::Mesh(mesh)))
            } else {
                let col = decode_columnar_parsed(parsed02.into_layer())?;
                Ok(Some(DecodedMltLayer::Vector(col)))
            }
        }
        _ => Ok(None),
    }
}

/// Returns `true` when any MLT v2 (`Tag02`) non-mesh layer in `data` carries a `z_axis` stream.
pub(crate) fn mlt_has_z_axis(data: &[u8]) -> bool {
    let Ok(layers) = mlt_core::Parser::default().parse_layers(data) else {
        return false;
    };
    let mut decoder = Decoder::default();
    for layer in layers {
        let Layer::Tag02(layer02) = layer else {
            continue;
        };
        if let Ok(parsed02) = layer02.decode_all(&mut decoder) {
            let geom = parsed02.layer().geometry_values();
            if geom.layout() != GeometryLayout::Meshes && geom.z_axis().is_some() {
                return true;
            }
        }
    }
    false
}
