//! Nine-slice stretch metadata for sprite and dynamically provided icons.

use serde::{Deserialize, Serialize};

/// The sprite fields that let an icon stretch to fit its text, in image pixels.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IconStretch {
    /// Column ranges that grow; empty when the icon does not stretch horizontally.
    pub stretch_x: Vec<[f32; 2]>,
    /// Row ranges that grow; empty when the icon does not stretch vertically.
    pub stretch_y: Vec<[f32; 2]>,
    /// The area, `[left, top, right, bottom]`, that the text is fitted to.
    pub content: Option<[f32; 4]>,
    /// How the content area follows the text horizontally.
    pub text_fit_width: Option<TextFit>,
    /// How the content area follows the text vertically.
    pub text_fit_height: Option<TextFit>,
}

/// The `textFitWidth` and `textFitHeight` sprite values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextFit {
    /// The content area may stretch or shrink to the text.
    StretchOrShrink,
    /// The content area may only stretch.
    StretchOnly,
    /// The content area keeps its aspect ratio.
    Proportional,
}
