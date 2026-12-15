//! What goes where on the envelope, in physical units (inches and points), independent of printer
//! and resolution.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::address::LineStyle;

/// Envelope dimensions with the long side as the width, as it's read when addressed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EnvelopeSize {
  pub name: String,
  pub width_in: f32,
  pub height_in: f32,
}

/// Common envelope sizes, long side first.
pub const ENVELOPE_PRESETS: &[(&str, f32, f32)] = &[
  ("A7 (7¼ × 5¼ in)", 7.25, 5.25),
  ("A2 (5¾ × 4⅜ in)", 5.75, 4.375),
  ("A6 (6½ × 4¾ in)", 6.5, 4.75),
  ("A9 (8¾ × 5¾ in)", 8.75, 5.75),
  ("#10 (9½ × 4⅛ in)", 9.5, 4.125),
  ("6 × 9 in", 9.0, 6.0),
  ("DL (220 × 110 mm)", 8.661, 4.331),
  ("C6 (162 × 114 mm)", 6.378, 4.488),
  ("C5 (229 × 162 mm)", 9.016, 6.378),
];

impl EnvelopeSize {
  pub fn preset(index: usize) -> Self {
    let (name, width_in, height_in) = ENVELOPE_PRESETS[index];
    Self {
      name: name.to_string(),
      width_in,
      height_in,
    }
  }

  pub fn custom(width_in: f32, height_in: f32) -> Self {
    Self {
      name: "Custom".to_string(),
      width_in: width_in.max(height_in),
      height_in: width_in.min(height_in),
    }
  }
}

impl Default for EnvelopeSize {
  fn default() -> Self {
    Self::preset(0)
  }
}

/// A font file, and the face within it for collections (.ttc).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FontChoice {
  pub path: PathBuf,
  #[serde(default)]
  pub index: u32,
  /// Name shown in the font picker.
  #[serde(default)]
  pub family: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ReturnAddress {
  /// The sheet's first complete row is the sender (and isn't addressed as a recipient).
  #[default]
  FirstRow,
  /// The saved `return_text`.
  Custom,
  /// Nothing (pre-printed envelopes).
  None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum RecipientStyle {
  /// Every line centred on its own (the classic lettergen look).
  #[default]
  Centered,
  /// Lines share a left edge and the block is centred (what USPS prefers).
  Block,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
  pub envelope: EnvelopeSize,
  /// `None` uses a regular system sans font.
  pub font: Option<FontChoice>,

  pub return_address: ReturnAddress,
  /// Return address lines for [`ReturnAddress::Custom`], kept when switching away from it.
  pub return_text: String,
  pub return_left_in: f32,
  pub return_top_in: f32,
  pub return_size_pt: f32,

  pub recipient_style: RecipientStyle,
  /// Top of the recipient block. `None` places it at the top of the USPS read zone.
  pub recipient_top_in: Option<f32>,
  /// Horizontal shift of the recipient block from the envelope's centre.
  pub recipient_shift_in: f32,
  pub recipient_size_pt: f32,

  /// Multiplier on the font's natural line height.
  pub line_spacing: f32,
  /// Apply the font's own kerning (and ligatures).
  pub kerning: bool,
  /// Extra space after each letter, as a percentage of the font size.
  pub letter_spacing_pct: f32,
  /// The width of a space, as a percentage of the font's own.
  pub word_spacing_pct: f32,
  /// The gap between the state or province and a ZIP or postal code that ends a line, in spaces.
  pub postal_gap_spaces: f32,
  pub uppercase: bool,
  pub canada_line: bool,
}

impl Default for Layout {
  fn default() -> Self {
    Self {
      envelope: EnvelopeSize::default(),
      font: None,
      return_address: ReturnAddress::FirstRow,
      return_text: String::new(),
      return_left_in: 0.3,
      return_top_in: 0.3,
      return_size_pt: 13.0,
      recipient_style: RecipientStyle::Centered,
      recipient_top_in: None,
      recipient_shift_in: 0.0,
      recipient_size_pt: 16.0,
      line_spacing: 1.0,
      kerning: true,
      letter_spacing_pct: 0.0,
      word_spacing_pct: 100.0,
      // Canada Post asks for two spaces between the province and the postal code.
      postal_gap_spaces: 2.0,
      uppercase: false,
      canada_line: true,
    }
  }
}

/// A rectangle in inches from the envelope's top-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectIn {
  pub left: f32,
  pub top: f32,
  pub width: f32,
  pub height: f32,
}

impl RectIn {
  pub fn right(&self) -> f32 {
    self.left + self.width
  }

  pub fn bottom(&self) -> f32 {
    self.top + self.height
  }

  pub fn contains(&self, other: &RectIn) -> bool {
    other.left >= self.left - 0.001
      && other.top >= self.top - 0.001
      && other.right() <= self.right() + 0.001
      && other.bottom() <= self.bottom() + 0.001
  }
}

/// USPS letter-mail zones (DMM 202): the delivery address belongs in the OCR read area, and the
/// barcode clear zone must stay blank.
pub mod usps {
  use super::RectIn;

  /// ½ in from the left and right edges, between ⅝ in and 2¾ in above the bottom.
  pub fn read_area(width_in: f32, height_in: f32) -> RectIn {
    let top = (height_in - 2.75).max(0.0);
    RectIn {
      left: 0.5,
      top,
      width: width_in - 1.0,
      height: (height_in - 0.625) - top,
    }
  }

  /// The bottom ⅝ in of the rightmost 4¾ in.
  pub fn barcode_clear_zone(width_in: f32, height_in: f32) -> RectIn {
    RectIn {
      left: (width_in - 4.75).max(0.0),
      top: height_in - 0.625,
      width: width_in.min(4.75),
      height: 0.625,
    }
  }
}

impl Layout {
  pub fn line_style(&self) -> LineStyle {
    LineStyle {
      uppercase: self.uppercase,
      canada_line: self.canada_line,
    }
  }

  /// Top of the recipient block, in inches from the envelope's top edge.
  pub fn recipient_top(&self) -> f32 {
    self
      .recipient_top_in
      .unwrap_or_else(|| usps::read_area(self.envelope.width_in, self.envelope.height_in).top + 0.1)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn usps_zones_on_an_a7() {
    let read = usps::read_area(7.25, 5.25);
    assert_eq!(
      (read.left, read.top, read.right(), read.bottom()),
      (0.5, 2.5, 6.75, 4.625)
    );
    let clear = usps::barcode_clear_zone(7.25, 5.25);
    assert_eq!((clear.left, clear.top, clear.right()), (2.5, 4.625, 7.25));
  }

  #[test]
  fn custom_sizes_are_stored_long_side_first() {
    let size = EnvelopeSize::custom(5.25, 7.25);
    assert_eq!((size.width_in, size.height_in), (7.25, 5.25));
  }

  #[test]
  fn layouts_round_trip_through_toml_and_fill_missing_fields() {
    let layout = Layout {
      return_address: ReturnAddress::Custom,
      return_text: "Me\n1 Home St".into(),
      ..Default::default()
    };
    let text = toml::to_string(&layout).unwrap();
    assert_eq!(toml::from_str::<Layout>(&text).unwrap(), layout);
    let partial: Layout = toml::from_str("uppercase = true").unwrap();
    assert!(partial.uppercase);
    assert_eq!(partial.envelope, EnvelopeSize::default());
  }
}
