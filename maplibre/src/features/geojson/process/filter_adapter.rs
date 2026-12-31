//! Direct `&serde_json::Value` feature filtering adapter avoiding intermediate `FeatureCollection` clones.

use geozero::{FeatureProcessor, GeomProcessor, PropertyProcessor};

use super::super::{index, value_reader};
use crate::{
    io::source_client::geojson::feature_passes,
    style::{
        expression::FeatureProperties,
        filter::{FeatureContext, Filter, GeometryType},
    },
};

pub(super) enum FilteredSelection {
    All {
        source_ids: Vec<Option<u64>>,
    },
    Empty,
    Subset {
        passing: Vec<bool>,
        source_ids: Vec<Option<u64>>,
    },
}

impl FilteredSelection {
    pub(super) fn into_ids(self) -> Vec<Option<u64>> {
        match self {
            Self::All { source_ids } | Self::Subset { source_ids, .. } => source_ids,
            Self::Empty => Vec::new(),
        }
    }
}

pub(super) fn select_filtered_features(
    source_value: &serde_json::Value,
    filter: Option<&Filter>,
    zoom: f64,
    promoted: Option<&str>,
    generate_id: bool,
) -> FilteredSelection {
    let Some(filter) = filter else {
        return FilteredSelection::All {
            source_ids: index::feature_ids_with(source_value, promoted, generate_id),
        };
    };
    match source_value.get("type").and_then(serde_json::Value::as_str) {
        Some("FeatureCollection") => {
            select_collection(source_value, filter, zoom, promoted, generate_id)
        }
        Some("Feature") => {
            if feature_passes(source_value, filter, zoom) {
                FilteredSelection::All {
                    source_ids: index::feature_ids_with(source_value, promoted, generate_id),
                }
            } else {
                FilteredSelection::Empty
            }
        }
        Some(_) => {
            if bare_geometry_passes(source_value, filter, zoom) {
                FilteredSelection::All {
                    source_ids: index::feature_ids_with(source_value, promoted, generate_id),
                }
            } else {
                FilteredSelection::Empty
            }
        }
        None => FilteredSelection::All {
            source_ids: index::feature_ids_with(source_value, promoted, generate_id),
        },
    }
}

fn select_collection(
    source_value: &serde_json::Value,
    filter: &Filter,
    zoom: f64,
    promoted: Option<&str>,
    generate_id: bool,
) -> FilteredSelection {
    let Some(features) = source_value
        .get("features")
        .and_then(serde_json::Value::as_array)
    else {
        return FilteredSelection::Empty;
    };
    let mut passing = Vec::with_capacity(features.len());
    let mut source_ids = Vec::new();
    let mut all_pass = true;
    let mut any_pass = false;
    for feature in features {
        let ok = feature_passes(feature, filter, zoom);
        passing.push(ok);
        if ok {
            any_pass = true;
            let generated = generate_id.then_some(source_ids.len());
            source_ids.push(feature_id(feature, promoted, generated));
        } else {
            all_pass = false;
        }
    }
    if !any_pass {
        FilteredSelection::Empty
    } else if all_pass {
        FilteredSelection::All { source_ids }
    } else {
        FilteredSelection::Subset {
            passing,
            source_ids,
        }
    }
}

fn bare_geometry_passes(geometry: &serde_json::Value, filter: &Filter, zoom: f64) -> bool {
    let geometry_type = geometry
        .get("type")
        .and_then(serde_json::Value::as_str)
        .map_or(GeometryType::Unknown, GeometryType::from_geojson);
    let empty_props = FeatureProperties::default();
    filter.evaluate(&FeatureContext {
        properties: &empty_props,
        geometry_type,
        id: None,
        zoom,
    })
}

fn feature_id(
    feature: &serde_json::Value,
    promoted: Option<&str>,
    generated: Option<usize>,
) -> Option<u64> {
    if let Some(name) = promoted {
        return feature
            .get("properties")
            .and_then(|props| props.get(name))
            .and_then(integer_id);
    }
    if let Some(index) = generated {
        return Some(index as u64);
    }
    feature.get("id").and_then(integer_id)
}

fn integer_id(value: &serde_json::Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        let number = value.as_f64()?;
        (number >= 0.0 && number.fract() == 0.0 && number < 9.0e15).then_some(number as u64)
    })
}

pub(super) fn stream_filtered<P: FeatureProcessor>(
    source_value: &serde_json::Value,
    passing: Option<&[bool]>,
    processor: &mut P,
) -> Result<(), geozero::error::GeozeroError> {
    match passing {
        None => value_reader::process_geojson_value(source_value, processor),
        Some(mask) => {
            let mut adapter = FeatureFilterAdapter {
                inner: processor,
                passing: mask,
                skipping: false,
                out_idx: 0,
            };
            value_reader::process_geojson_value(source_value, &mut adapter)
        }
    }
}

struct FeatureFilterAdapter<'a, P> {
    inner: &'a mut P,
    passing: &'a [bool],
    skipping: bool,
    out_idx: u64,
}

impl<P: GeomProcessor> GeomProcessor for FeatureFilterAdapter<'_, P> {
    fn xy(&mut self, x: f64, y: f64, idx: usize) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.xy(x, y, idx)
        }
    }
    fn point_begin(&mut self, idx: usize) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.point_begin(idx)
        }
    }
    fn point_end(&mut self, idx: usize) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.point_end(idx)
        }
    }
    fn multipoint_begin(&mut self, size: usize, idx: usize) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.multipoint_begin(size, idx)
        }
    }
    fn multipoint_end(&mut self, idx: usize) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.multipoint_end(idx)
        }
    }
    fn linestring_begin(
        &mut self,
        tagged: bool,
        size: usize,
        idx: usize,
    ) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.linestring_begin(tagged, size, idx)
        }
    }
    fn linestring_end(&mut self, tagged: bool, idx: usize) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.linestring_end(tagged, idx)
        }
    }
    fn multilinestring_begin(&mut self, size: usize, idx: usize) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.multilinestring_begin(size, idx)
        }
    }
    fn multilinestring_end(&mut self, idx: usize) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.multilinestring_end(idx)
        }
    }
    fn polygon_begin(
        &mut self,
        tagged: bool,
        size: usize,
        idx: usize,
    ) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.polygon_begin(tagged, size, idx)
        }
    }
    fn polygon_end(&mut self, tagged: bool, idx: usize) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.polygon_end(tagged, idx)
        }
    }
    fn multipolygon_begin(&mut self, size: usize, idx: usize) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.multipolygon_begin(size, idx)
        }
    }
    fn multipolygon_end(&mut self, idx: usize) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.multipolygon_end(idx)
        }
    }
    fn geometrycollection_begin(&mut self, size: usize, idx: usize) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.geometrycollection_begin(size, idx)
        }
    }
    fn geometrycollection_end(&mut self, idx: usize) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.geometrycollection_end(idx)
        }
    }
}

impl<P: PropertyProcessor> PropertyProcessor for FeatureFilterAdapter<'_, P> {
    fn property(
        &mut self,
        idx: usize,
        name: &str,
        value: &geozero::ColumnValue,
    ) -> geozero::error::Result<bool> {
        // Returning `true` short-circuits remaining properties on filtered-out features.
        if self.skipping {
            Ok(true)
        } else {
            self.inner.property(idx, name, value)
        }
    }
}

impl<P: FeatureProcessor> FeatureProcessor for FeatureFilterAdapter<'_, P> {
    fn dataset_begin(&mut self, name: Option<&str>) -> geozero::error::Result<()> {
        self.inner.dataset_begin(name)
    }
    fn dataset_end(&mut self) -> geozero::error::Result<()> {
        self.inner.dataset_end()
    }
    fn feature_begin(&mut self, idx: u64) -> geozero::error::Result<()> {
        let keep = self.passing.get(idx as usize).copied().unwrap_or(false);
        self.skipping = !keep;
        if keep {
            self.inner.feature_begin(self.out_idx)?;
        }
        Ok(())
    }
    fn properties_begin(&mut self) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.properties_begin()
        }
    }
    fn properties_end(&mut self) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.properties_end()
        }
    }
    fn geometry_begin(&mut self) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.geometry_begin()
        }
    }
    fn geometry_end(&mut self) -> geozero::error::Result<()> {
        if self.skipping {
            Ok(())
        } else {
            self.inner.geometry_end()
        }
    }
    fn feature_end(&mut self, _idx: u64) -> geozero::error::Result<()> {
        if !self.skipping {
            self.inner.feature_end(self.out_idx)?;
            self.out_idx += 1;
        }
        self.skipping = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geojson::filter_geojson;

    type RecordedFeature = (u64, Vec<String>, Vec<(i64, i64)>);

    #[derive(Default, Debug, PartialEq)]
    struct Recorder {
        features: Vec<RecordedFeature>,
        cur_idx: u64,
        cur_props: Vec<String>,
        cur_coords: Vec<(i64, i64)>,
    }

    impl GeomProcessor for Recorder {
        fn xy(&mut self, x: f64, y: f64, _idx: usize) -> geozero::error::Result<()> {
            self.cur_coords.push((x.round() as i64, y.round() as i64));
            Ok(())
        }
    }

    impl PropertyProcessor for Recorder {
        fn property(
            &mut self,
            _idx: usize,
            name: &str,
            value: &geozero::ColumnValue,
        ) -> geozero::error::Result<bool> {
            self.cur_props.push(format!("{name}={value:?}"));
            Ok(false)
        }
    }

    impl FeatureProcessor for Recorder {
        fn feature_begin(&mut self, idx: u64) -> geozero::error::Result<()> {
            self.cur_idx = idx;
            self.cur_props.clear();
            self.cur_coords.clear();
            Ok(())
        }
        fn feature_end(&mut self, idx: u64) -> geozero::error::Result<()> {
            assert_eq!(self.cur_idx, idx);
            self.features.push((
                idx,
                std::mem::take(&mut self.cur_props),
                std::mem::take(&mut self.cur_coords),
            ));
            Ok(())
        }
    }

    #[test]
    fn zero_clone_filter_adapter_matches_filter_geojson() {
        let collection = serde_json::json!({
            "type": "FeatureCollection",
            "features": [
                {"type": "Feature", "id": 10, "properties": {"kind": "a"}, "geometry": {"type": "Point", "coordinates": [1, 2]}},
                {"type": "Feature", "id": 20, "properties": {"kind": "b"}, "geometry": {"type": "Point", "coordinates": [3, 4]}},
                {"type": "Feature", "id": 30, "properties": {"kind": "a"}, "geometry": {"type": "Point", "coordinates": [5, 6]}}
            ]
        });
        let filter = Filter::parse(&serde_json::json!(["==", ["get", "kind"], "a"])).unwrap();
        let filtered_json = filter_geojson(&collection, &filter, 3.0);
        let mut ref_rec = Recorder::default();
        value_reader::process_geojson_value(&filtered_json, &mut ref_rec).unwrap();

        let selection = select_filtered_features(&collection, Some(&filter), 3.0, None, false);
        let FilteredSelection::Subset {
            passing,
            source_ids,
        } = selection
        else {
            panic!("expected subset selection");
        };
        assert_eq!(source_ids, vec![Some(10), Some(30)]);
        let mut got_rec = Recorder::default();
        stream_filtered(&collection, Some(&passing), &mut got_rec).unwrap();
        assert_eq!(got_rec, ref_rec);

        let gen_sel = select_filtered_features(&collection, Some(&filter), 3.0, None, true);
        assert_eq!(gen_sel.into_ids(), vec![Some(0), Some(1)]);
    }
}
