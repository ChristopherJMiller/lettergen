//! Where an envelope lands on the page sent to a printer, and building those pages.
//!
//! Printers feed envelopes as if they were small sheets of paper, often sideways, and often against
//! one guide of the tray. A [`Profile`] records, per printer and envelope size, the paper size to
//! ask for, how the envelope's artwork is turned on it, and where it sits. Pages are always built at
//! exactly that paper size and sent with scaling off, so nothing between here and the printer moves
//! them.

use printpdf::{Mm, Op, PdfDocument, PdfPage, PdfSaveOptions, Pt, XObjectTransform};
use serde::{Deserialize, Serialize};

use crate::generate::grey_image;
use crate::layout::{EnvelopeSize, RectIn};
use crate::render::Bitmap;

const HMM_PER_IN: f32 = 2540.0;

/// Which part of the page width the envelope lines up with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Align {
  Left,
  #[default]
  Center,
  Right,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
  /// The paper size requested from the printer, portrait, in hundredths of a millimetre (IPP's unit).
  pub page_width_hmm: i32,
  pub page_height_hmm: i32,
  /// The printer's name for that size, if it's one of its standard sizes. (A missing value means none,
  /// not the default profile's Letter: TOML can't write `None`, so it's left out.)
  #[serde(default)]
  pub media_keyword: Option<String>,
  pub media_source: Option<String>,
  pub media_type: Option<String>,
  /// How far the envelope's artwork is turned clockwise on the page, in quarter turns.
  pub quarter_turns: u8,
  pub align: Align,
  /// Fine adjustment, in millimetres: positive moves the print right and down on the page.
  pub offset_x_mm: f32,
  pub offset_y_mm: f32,
  /// Envelopes loaded at a time.
  pub batch_size: u32,
  /// Shown before each batch: how to put the envelopes in.
  pub loading_note: String,
}

impl Default for Profile {
  fn default() -> Self {
    Self {
      page_width_hmm: 21590,
      page_height_hmm: 27940,
      media_keyword: Some("na_letter_8.5x11in".to_string()),
      media_source: None,
      media_type: None,
      quarter_turns: 1,
      align: Align::Left,
      offset_x_mm: 0.0,
      offset_y_mm: 0.0,
      batch_size: 5,
      loading_note: String::new(),
    }
  }
}

impl Profile {
  /// A profile that asks for paper exactly the envelope's size, fed short edge first.
  pub fn exact(envelope: &EnvelopeSize) -> Self {
    Self {
      page_width_hmm: (envelope.height_in * HMM_PER_IN).round() as i32,
      page_height_hmm: (envelope.width_in * HMM_PER_IN).round() as i32,
      media_keyword: None,
      align: Align::Center,
      ..Self::default()
    }
  }

  pub fn page_in(&self) -> (f32, f32) {
    (
      self.page_width_hmm as f32 / HMM_PER_IN,
      self.page_height_hmm as f32 / HMM_PER_IN,
    )
  }

  /// The envelope's footprint on the page once turned.
  pub fn placed_size_in(&self, envelope: &EnvelopeSize) -> (f32, f32) {
    if self.quarter_turns % 2 == 1 {
      (envelope.height_in, envelope.width_in)
    } else {
      (envelope.width_in, envelope.height_in)
    }
  }

  /// Top-left corner of the envelope's footprint, in inches from the page's top-left corner. The
  /// envelope's leading edge is the page's top edge.
  pub fn origin_in(&self, envelope: &EnvelopeSize) -> (f32, f32) {
    let (page_width, _) = self.page_in();
    let (width, _) = self.placed_size_in(envelope);
    let x = match self.align {
      Align::Left => 0.0,
      Align::Center => (page_width - width) / 2.0,
      Align::Right => page_width - width,
    };
    (x + self.offset_x_mm / 25.4, self.offset_y_mm / 25.4)
  }

  /// Where a point of the envelope (inches from its top-left as it's read) lands on the page.
  pub fn to_page(&self, envelope: &EnvelopeSize, (u, v): (f32, f32)) -> (f32, f32) {
    let (w, h) = (envelope.width_in, envelope.height_in);
    let (r, s) = match self.quarter_turns % 4 {
      0 => (u, v),
      1 => (h - v, u),
      2 => (w - u, h - v),
      _ => (v, w - u),
    };
    let (x, y) = self.origin_in(envelope);
    (x + r, y + s)
  }

  /// Where a point of the page lands on the envelope, as it's read.
  pub fn from_page(&self, envelope: &EnvelopeSize, (x, y): (f32, f32)) -> (f32, f32) {
    let (w, h) = (envelope.width_in, envelope.height_in);
    let (ox, oy) = self.origin_in(envelope);
    let (r, s) = (x - ox, y - oy);
    match self.quarter_turns % 4 {
      0 => (r, s),
      1 => (s, h - r),
      2 => (w - r, h - s),
      _ => (w - s, r),
    }
  }

  /// The part of the envelope the printer can reach, given the page's unprintable margins
  /// (top, right, bottom, left, in inches). `None` if the envelope is entirely off the printable
  /// area.
  pub fn printable_on_envelope(&self, envelope: &EnvelopeSize, margins_in: [f32; 4]) -> Option<RectIn> {
    let (page_width, page_height) = self.page_in();
    let [top, right, bottom, left] = margins_in;
    let a = self.from_page(envelope, (left, top));
    let b = self.from_page(envelope, (page_width - right, page_height - bottom));
    let rect = RectIn {
      left: a.0.min(b.0).max(0.0),
      top: a.1.min(b.1).max(0.0),
      width: 0.0,
      height: 0.0,
    };
    let right_edge = a.0.max(b.0).min(envelope.width_in);
    let bottom_edge = a.1.max(b.1).min(envelope.height_in);
    (right_edge > rect.left && bottom_edge > rect.top).then_some(RectIn {
      width: right_edge - rect.left,
      height: bottom_edge - rect.top,
      ..rect
    })
  }

  /// Moves the print by `(right_mm, down_mm)` as seen on the envelope, whichever way it's turned on
  /// the page.
  pub fn nudge_on_envelope(&mut self, right_mm: f32, down_mm: f32) {
    let (x, y) = match self.quarter_turns % 4 {
      0 => (right_mm, down_mm),
      1 => (-down_mm, right_mm),
      2 => (-right_mm, -down_mm),
      _ => (down_mm, -right_mm),
    };
    let round = |value: f32| (value * 10.0).round() / 10.0;
    self.offset_x_mm = round(self.offset_x_mm + x);
    self.offset_y_mm = round(self.offset_y_mm + y);
  }

  /// Whether the envelope sticks out past the page (a sign of a wrong paper size or offset).
  pub fn overhangs(&self, envelope: &EnvelopeSize) -> bool {
    let (page_width, page_height) = self.page_in();
    let (x, y) = self.origin_in(envelope);
    let (width, height) = self.placed_size_in(envelope);
    x < -0.01 || y < -0.01 || x + width > page_width + 0.01 || y + height > page_height + 0.01
  }

  /// Loading instructions for a rear tray fed print side towards you, as on most inkjets with a
  /// rear tray: seen from the front, the page's left edge is at the tray's right-hand guide.
  pub fn suggested_loading_note(&self, envelope: &EnvelopeSize) -> String {
    let (width, _) = self.placed_size_in(envelope);
    let (page_width, _) = self.page_in();
    let shape = if self.quarter_turns % 2 == 1 {
      "Portrait (short edge first)"
    } else {
      "Landscape (long edge first)"
    };
    let position = if (page_width - width).abs() < 0.1 {
      "with the guides closed up to it"
    } else {
      match self.align {
        Align::Left => "against the right-hand guide",
        Align::Center => "centred between the guides",
        Align::Right => "against the left-hand guide",
      }
    };
    let first = match self.quarter_turns % 4 {
      0 => "flap edge going in first",
      1 => "flap edge on your left and the return-address end going in first",
      2 => "flap edge going in last",
      _ => "flap edge on your right and the return-address end going in last",
    };
    format!("{shape}, print side facing you, {position}, {first}.")
  }
}

/// One page per envelope at the profile's paper size, each envelope bitmap (drawn as it's read)
/// turned and placed on it.
pub fn placed_pdf(envelopes: Vec<Bitmap>, profile: &Profile, envelope: &EnvelopeSize) -> Vec<u8> {
  let mut doc = PdfDocument::new("Envelopes");
  let pages = envelopes
    .into_iter()
    .map(|bitmap| {
      let dpi = bitmap.width as f32 / envelope.width_in;
      let ops = vec![place(
        &mut doc,
        bitmap.rotated(profile.quarter_turns),
        dpi,
        profile,
        envelope,
      )];
      page(profile, ops)
    })
    .collect();
  doc.with_pages(pages).save(&PdfSaveOptions::default(), &mut Vec::new())
}

/// A page with `bitmap` covering the whole page (for test pages drawn at page size).
pub fn full_page_pdf(pages: Vec<Bitmap>, profile: &Profile) -> Vec<u8> {
  let mut doc = PdfDocument::new("Test page");
  let (page_width, _) = profile.page_in();
  let pages = pages
    .into_iter()
    .map(|bitmap| {
      let dpi = bitmap.width as f32 / page_width;
      let id = doc.add_image(&grey_image(bitmap));
      let op = Op::UseXobject {
        id,
        transform: XObjectTransform {
          dpi: Some(dpi),
          ..Default::default()
        },
      };
      page(profile, vec![op])
    })
    .collect();
  doc.with_pages(pages).save(&PdfSaveOptions::default(), &mut Vec::new())
}

fn page(profile: &Profile, ops: Vec<Op>) -> PdfPage {
  PdfPage::new(
    Mm(profile.page_width_hmm as f32 / 100.0),
    Mm(profile.page_height_hmm as f32 / 100.0),
    ops,
  )
}

fn place(doc: &mut PdfDocument, turned: Bitmap, dpi: f32, profile: &Profile, envelope: &EnvelopeSize) -> Op {
  let (_, page_height) = profile.page_in();
  let (x, y) = profile.origin_in(envelope);
  let (_, height) = profile.placed_size_in(envelope);
  let id = doc.add_image(&grey_image(turned));
  Op::UseXobject {
    id,
    transform: XObjectTransform {
      // PDF measures up from the bottom-left corner, in points.
      translate_x: Some(Pt(x * 72.0)),
      translate_y: Some(Pt((page_height - y - height) * 72.0)),
      dpi: Some(dpi),
      ..Default::default()
    },
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn a7() -> EnvelopeSize {
    EnvelopeSize::default()
  }

  fn close(a: (f32, f32), b: (f32, f32)) -> bool {
    (a.0 - b.0).abs() < 1e-4 && (a.1 - b.1).abs() < 1e-4
  }

  #[test]
  fn exact_size_profile_is_the_envelope_turned_portrait() {
    let profile = Profile::exact(&a7());
    assert_eq!((profile.page_width_hmm, profile.page_height_hmm), (13335, 18415));
    assert!(close(profile.origin_in(&a7()), (0.0, 0.0)));
    assert!(!profile.overhangs(&a7()));
  }

  #[test]
  fn letter_profile_puts_the_envelope_against_the_left_edge() {
    let profile = Profile::default();
    // A quarter turn clockwise: the envelope's top-left corner ends up at the top-right of its
    // footprint, and its top-right corner at the bottom-right.
    assert!(close(profile.to_page(&a7(), (0.0, 0.0)), (5.25, 0.0)));
    assert!(close(profile.to_page(&a7(), (7.25, 0.0)), (5.25, 7.25)));
    assert!(close(profile.to_page(&a7(), (0.0, 5.25)), (0.0, 0.0)));
    let right = Profile {
      align: Align::Right,
      ..Profile::default()
    };
    assert!(close(right.origin_in(&a7()), (8.5 - 5.25, 0.0)));
  }

  #[test]
  fn page_and_envelope_points_round_trip_for_every_turn() {
    for quarter_turns in 0..4 {
      let profile = Profile {
        quarter_turns,
        align: Align::Center,
        offset_x_mm: 3.0,
        offset_y_mm: -2.0,
        ..Profile::default()
      };
      for point in [(0.0, 0.0), (1.5, 2.0), (7.25, 5.25)] {
        let back = profile.from_page(&a7(), profile.to_page(&a7(), point));
        assert!(close(back, point), "{quarter_turns}: {point:?} came back as {back:?}");
      }
    }
  }

  #[test]
  fn offsets_move_the_print_right_and_down() {
    let profile = Profile {
      offset_x_mm: 25.4,
      offset_y_mm: 12.7,
      ..Profile::default()
    };
    assert!(close(profile.origin_in(&a7()), (1.0, 0.5)));
  }

  #[test]
  fn nudges_on_the_envelope_move_it_that_way_on_the_envelope() {
    for quarter_turns in 0..4 {
      let mut profile = Profile {
        quarter_turns,
        ..Profile::default()
      };
      let before = profile.to_page(&a7(), (1.0, 1.0));
      profile.nudge_on_envelope(25.4, 12.7);
      let after = profile.to_page(&a7(), (1.0, 1.0));
      // The same page point now holds what used to be 1 in left and ½ in up on the envelope.
      let moved = profile.from_page(&a7(), before);
      assert!(close(moved, (0.0, 0.5)), "{quarter_turns}: {moved:?}");
      assert!(!close(before, after));
    }
  }

  #[test]
  fn printable_area_follows_the_turn() {
    // Exact-size page with margins top 0.12, right 0.14, bottom 0.2, left 0.14 in: turned a
    // quarter clockwise, the page's left margin is the envelope's bottom, and the page's top
    // margin is the envelope's left.
    let profile = Profile::exact(&a7());
    let area = profile.printable_on_envelope(&a7(), [0.12, 0.14, 0.2, 0.14]).unwrap();
    assert!((area.left - 0.12).abs() < 1e-4);
    assert!((area.top - 0.14).abs() < 1e-4);
    assert!((7.25 - area.right() - 0.2).abs() < 1e-4);
    assert!((5.25 - area.bottom() - 0.14).abs() < 1e-4);
  }

  #[test]
  fn placed_pdfs_have_one_page_per_envelope() {
    let profile = Profile::exact(&a7());
    let envelopes = vec![Bitmap::new(725, 525), Bitmap::new(725, 525)];
    let pdf = placed_pdf(envelopes, &profile, &a7());
    assert!(pdf.starts_with(b"%PDF"));
    let doc = printpdf::PdfDocument::parse(&pdf, &Default::default(), &mut Vec::new()).unwrap();
    assert_eq!(doc.pages.len(), 2);
  }
}
