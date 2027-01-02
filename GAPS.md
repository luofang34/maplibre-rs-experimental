# Gaps

What `maplibre-rs` lacks or only partly has, measured against the MapLibre Style Specification and
against [mln-rs](https://github.com/maplibre/mln-rs), the Rust port of MapLibre Native. Delete an
entry when it is closed.

Render tests that fail are listed with their reasons in
[render-tests/ignores.json](render-tests/ignores.json). Features that `mln-rs` has and this
repository lacks, tracked in
[issue 327](https://github.com/luofang34/maplibre-rs-experimental/issues/327):

- **Color fonts** (`COLR`/`CPAL`): every glyph becomes one distance field, so it has one color.
- **Variable fonts**: a font is always read at its default instance.
- **OpenType features and `text-language`**: shaping uses the defaults of the font.
- **Symbol collision groups**: one switch for the whole map says whether symbols of different sources
  collide.
- **Font glyphs as icons**: icons come from sprites and from images the host adds.
- **Roof shapes for `fill-extrusion`**: an extruded polygon has a flat roof.
- **Heatmaps of lines and areas**: only the vertices of a line or polygon add heat and answer queries.
