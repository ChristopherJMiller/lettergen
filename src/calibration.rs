//! Test prints for lining envelopes up with a printer.
//!
//! 1. A plain-paper page showing where the profile expects the envelope (dashed outline), how it's
//!    turned (the address drawn in it) and which edge feeds first. Laid over a real envelope against
//!    a light, it shows at once whether the turn and side are right.
//! 2. One envelope with a line exactly 1 in from its left edge and another 1 in from its top edge.
//!    Measuring where they really landed gives the correction in one step.

use ab_glyph::Font;

use crate::layout::EnvelopeSize;
use crate::placement::Profile;
use crate::render::{Bitmap, label_width};

/// Where the measuring lines go on the envelope test, in inches from the left and top edges.
pub const MEASURE_AT_IN: f32 = 1.0;
pub const MEASURE_AT_MM: f32 = MEASURE_AT_IN * 25.4;

fn px(inches: f32, dpi: f32) -> i64 {
  (inches * dpi).round() as i64
}

/// The plain-paper test: a whole page with the envelope's outline and artwork where they'd print.
pub fn plain_paper_test(
  profile: &Profile,
  envelope: &EnvelopeSize,
  art: &Bitmap,
  font: &impl Font,
  dpi: f32,
) -> Bitmap {
  let (page_width, page_height) = profile.page_in();
  let mut page = Bitmap::new(px(page_width, dpi) as usize, px(page_height, dpi) as usize);
  let (x, y) = profile.origin_in(envelope);
  let (width, height) = profile.placed_size_in(envelope);
  let (x0, y0, x1, y1) = (px(x, dpi), px(y, dpi), px(x + width, dpi), px(y + height, dpi));

  page.draw_bitmap(&art.rotated(profile.quarter_turns), (x0, y0));
  let line = px(0.012, dpi).max(1);
  page.outline((x0, y0), (x1, y1), line, Some(px(0.08, dpi)));

  // A heavy bracket in the corner where the return address goes.
  let (cx, cy) = profile.to_page(envelope, (0.0, 0.0));
  let (cx, cy) = (px(cx, dpi), px(cy, dpi));
  let arm = px(0.6, dpi);
  let thick = px(0.04, dpi).max(2);
  let towards = |from: i64, centre: i64| if centre > from { 1 } else { -1 };
  let (sx, sy) = (towards(cx, (x0 + x1) / 2), towards(cy, (y0 + y1) / 2));
  let span = |start: i64, sign: i64, length: i64| (start.min(start + sign * length), start.max(start + sign * length));
  let (hx0, hx1) = span(cx, sx, arm);
  let (hy0, hy1) = span(cy, sy, thick);
  page.fill((hx0, hy0), (hx1, hy1), 0);
  let (vx0, vx1) = span(cx, sx, thick);
  let (vy0, vy1) = span(cy, sy, arm);
  page.fill((vx0, vy0), (vx1, vy1), 0);

  // An arrow pointing at the edge that feeds first (the page's top).
  let mid = (x0 + x1) / 2;
  let tip = y0 + px(0.35, dpi);
  let head = px(0.18, dpi);
  for row in 0..head {
    let half = row * 2 / 3;
    page.fill((mid - half, tip + row), (mid + half + 1, tip + row + 1), 0);
  }
  page.fill(
    (mid - thick / 2, tip + head),
    (mid + thick / 2 + 1, tip + head + px(0.5, dpi)),
    0,
  );
  let label = "feeds in first";
  let size = 10.0;
  let label_px = label_width(font, size, dpi, label);
  page.draw_label(
    font,
    size,
    dpi,
    label,
    (mid as f32 - label_px / 2.0, (tip + head + px(0.58, dpi)) as f32),
  );
  page
}

/// The one-envelope test, drawn as the envelope is read: lines 1 in from the left and top edges.
pub fn envelope_test(envelope: &EnvelopeSize, font: &impl Font, dpi: f32) -> Bitmap {
  let (width, height) = (envelope.width_in, envelope.height_in);
  let mut art = Bitmap::new(px(width, dpi) as usize, px(height, dpi) as usize);
  let line = px(0.008, dpi).max(1);
  let at = px(MEASURE_AT_IN, dpi);
  let inset = px(0.4, dpi);
  // The vertical line, measured from the left edge, and the horizontal one, from the top edge.
  art.fill((at, inset), (at + line, px(height, dpi) - inset), 0);
  art.fill((inset, at), (px(width, dpi) - inset, at + line), 0);

  let size = 9.0;
  let gap = px(0.12, dpi) as f32;
  art.draw_label(
    font,
    size,
    dpi,
    &format!("Left edge to this line: {MEASURE_AT_MM:.1} mm"),
    (at as f32 + gap, px(1.6, dpi) as f32),
  );
  art.draw_label(
    font,
    size,
    dpi,
    &format!("Top edge to this line: {MEASURE_AT_MM:.1} mm"),
    (px(1.6, dpi) as f32, at as f32 + gap),
  );
  art.draw_label(
    font,
    size,
    dpi,
    "Measure both and type them into lettergen.",
    (px(1.6, dpi) as f32, px(2.0, dpi) as f32),
  );
  art
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::render::fallback_font;

  fn ink(bitmap: &Bitmap, x: usize, y: usize) -> bool {
    bitmap.pixels[y * bitmap.width + x] < 128
  }

  #[test]
  fn envelope_test_lines_are_an_inch_in() {
    let art = envelope_test(&EnvelopeSize::default(), &fallback_font(), 100.0);
    assert_eq!((art.width, art.height), (725, 525));
    assert!(ink(&art, 100, 300) && !ink(&art, 98, 300));
    assert!(ink(&art, 300, 100) && !ink(&art, 300, 98));
  }

  #[test]
  fn plain_paper_test_outlines_the_envelope_where_the_profile_puts_it() {
    let envelope = EnvelopeSize::default();
    let profile = Profile::default(); // Letter, quarter turn, left edge
    let art = Bitmap::new(725, 525);
    let page = plain_paper_test(&profile, &envelope, &art, &fallback_font(), 100.0);
    assert_eq!((page.width, page.height), (850, 1100));
    // The outline's right side is 5.25 in across; nothing is drawn beyond it.
    assert!((0..725).any(|y| ink(&page, 524, y)));
    assert!((0..1100).all(|y| !ink(&page, 600, y)));
    // The return-address bracket is at the top-right of the footprint.
    assert!(ink(&page, 520, 2) && ink(&page, 470, 2));
  }
}
