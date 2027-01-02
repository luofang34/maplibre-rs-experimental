# Font Rendering

Text is drawn from signed distance fields (SDF). Each glyph is a small image whose pixels say how far they
are from the outline. The shader turns the distance into a sharp edge at any size and draws halos from the
same image.

A glyph comes from one of three places:

* **Glyph ranges**: the `glyphs` URL of a style serves finished distance fields, 256 characters at a time.
* **Font files**: with the `font-shaping` feature, the renderer reads the fonts of the style's
  `font-faces`, fonts the host registers, and on native targets the fonts of the system. `harfrust`
  shapes the text, and `skrifa` and `ab_glyph_rasterizer` turn each outline into a distance field.
* **The browser**: a web build draws Chinese, Japanese and Korean characters, and text whose glyph ranges
  are missing, on a canvas and turns the result into distance fields.

Glyphs and icons are packed into shared atlas textures.

The [link collection](../appendix/link-collection.md#font-rendering) lists articles and projects about
distance fields and about other methods.
