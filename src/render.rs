//! Draws an envelope's artwork into a greyscale bitmap, from a [`Layout`] in physical units at any
//! resolution. The same renderer feeds the on-screen preview, PDF export and printing.

use ab_glyph::{Font, FontArc, FontVec, Glyph, GlyphId, PxScale, ScaleFont, point};

use crate::layout::{FontChoice, Layout, RecipientStyle, RectIn, usps};

/// How close to the edge text may come before most printers clip it.
pub const SAFE_EDGE_IN: f32 = 0.15;

/// An 8-bit greyscale image, white until text is drawn onto it.
#[derive(Clone)]
pub struct Bitmap {
  pub pixels: Vec<u8>,
  pub width: usize,
  pub height: usize,
}

impl Bitmap {
  pub fn new(width: usize, height: usize) -> Self {
    Self {
      pixels: vec![255; width * height],
      width,
      height,
    }
  }

  /// Darkens a pixel towards black by `coverage` (0.0 leaves it alone, 1.0 makes it black).
  pub fn darken(&mut self, x: usize, y: usize, coverage: f32) {
    if x >= self.width || y >= self.height {
      return;
    }
    // Quantise coverage to an 8-bit alpha before blending, as the original renderer did.
    let alpha = f32::from((255.0 * coverage) as u8) / 255.0;
    let pixel = &mut self.pixels[y * self.width + x];
    *pixel = (f32::from(*pixel) - f32::from(*pixel) * alpha) as u8;
  }

  /// Draws laid-out glyphs with the top-left of the line at `(left, top)`.
  fn draw_text(&mut self, font: &impl Font, glyphs: &[Glyph], (left, top): (f32, f32)) {
    for glyph in glyphs {
      let Some(outline) = font.outline_glyph(glyph.clone()) else {
        continue;
      };
      let bounds = outline.px_bounds();
      outline.draw(|x, y, coverage| {
        let x = left.round() as i64 + bounds.min.x as i64 + i64::from(x);
        let y = top.round() as i64 + bounds.min.y as i64 + i64::from(y);
        if x >= 0 && y >= 0 {
          self.darken(x as usize, y as usize, coverage);
        }
      });
    }
  }

  /// The image turned clockwise by `quarter_turns` × 90°.
  pub fn rotated(&self, quarter_turns: u8) -> Bitmap {
    let (w, h) = (self.width, self.height);
    match quarter_turns % 4 {
      0 => self.clone(),
      2 => Bitmap {
        pixels: self.pixels.iter().rev().copied().collect(),
        width: w,
        height: h,
      },
      turns => {
        let mut out = Bitmap::new(h, w);
        for y in 0..h {
          for x in 0..w {
            // Clockwise: (x, y) -> (h-1-y, x). Counter-clockwise: (x, y) -> (y, w-1-x).
            let (nx, ny) = if turns == 1 { (h - 1 - y, x) } else { (y, w - 1 - x) };
            out.pixels[ny * h + nx] = self.pixels[y * w + x];
          }
        }
        out
      },
    }
  }
}

/// Simple drawing for test pages. Coordinates are pixels and may fall outside the bitmap.
impl Bitmap {
  /// Sets every pixel in `[x0, x1) × [y0, y1)` to `value`.
  pub fn fill(&mut self, (x0, y0): (i64, i64), (x1, y1): (i64, i64), value: u8) {
    let clamp_x = |x: i64| x.clamp(0, self.width as i64) as usize;
    let clamp_y = |y: i64| y.clamp(0, self.height as i64) as usize;
    let (x0, x1, y0, y1) = (clamp_x(x0), clamp_x(x1), clamp_y(y0), clamp_y(y1));
    for y in y0..y1 {
      self.pixels[y * self.width + x0..y * self.width + x1].fill(value);
    }
  }

  /// A rectangle outline `thickness` pixels wide, inside `(x0, y0)`–`(x1, y1)`, optionally dashed
  /// with dashes and gaps `dash` pixels long.
  pub fn outline(&mut self, (x0, y0): (i64, i64), (x1, y1): (i64, i64), thickness: i64, dash: Option<i64>) {
    let on = |t: i64| dash.is_none_or(|dash| (t / dash) % 2 == 0);
    for x in x0..x1 {
      if on(x - x0) {
        self.fill((x, y0), (x + 1, y0 + thickness), 0);
        self.fill((x, y1 - thickness), (x + 1, y1), 0);
      }
    }
    for y in y0..y1 {
      if on(y - y0) {
        self.fill((x0, y), (x0 + thickness, y + 1), 0);
        self.fill((x1 - thickness, y), (x1, y + 1), 0);
      }
    }
  }

  /// Copies `other` with its top-left corner at `(left, top)`, keeping the darker of each pixel.
  pub fn draw_bitmap(&mut self, other: &Bitmap, (left, top): (i64, i64)) {
    for y in 0..other.height {
      let ty = top + y as i64;
      if ty < 0 || ty >= self.height as i64 {
        continue;
      }
      for x in 0..other.width {
        let tx = left + x as i64;
        if tx >= 0 && tx < self.width as i64 {
          let target = &mut self.pixels[ty as usize * self.width + tx as usize];
          *target = (*target).min(other.pixels[y * other.width + x]);
        }
      }
    }
  }

  /// Writes one line of text at `size_pt` with its top-left corner at `(left, top)` pixels, and
  /// returns its width in pixels.
  pub fn draw_label(&mut self, font: &impl Font, size_pt: f32, dpi: f32, text: &str, (left, top): (f32, f32)) -> f32 {
    let glyphs = layout_line(font, scale_for(font, size_pt, dpi), text);
    self.draw_text(font, &glyphs, (left, top));
    line_width(font, &glyphs)
  }
}

/// Width in pixels of `text` at `size_pt`.
pub fn label_width(font: &impl Font, size_pt: f32, dpi: f32, text: &str) -> f32 {
  line_width(font, &layout_line(font, scale_for(font, size_pt, dpi), text))
}

/// Loads the layout's font, or the built-in fallback when none is chosen.
pub fn load_font(choice: Option<&FontChoice>) -> Result<FontArc, String> {
  let Some(choice) = choice else {
    return Ok(fallback_font());
  };
  let shown = choice.path.display();
  let data = std::fs::read(&choice.path).map_err(|e| format!("Could not open font {shown}: {e}"))?;
  let font = FontVec::try_from_vec_and_index(data, choice.index)
    .map_err(|_| format!("{shown} is not a TrueType or OpenType font"))?;
  Ok(FontArc::new(font))
}

pub fn fallback_font() -> FontArc {
  FontArc::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT).expect("bundled font is valid")
}

/// Lays out one line of text with kerning, its top edge at y = 0.
fn layout_line(font: &impl Font, scale: PxScale, text: &str) -> Vec<Glyph> {
  let font = font.as_scaled(scale);
  let mut caret = 0.0;
  let mut previous: Option<GlyphId> = None;
  text
    .chars()
    .map(|c| {
      let id = font.glyph_id(c);
      if let Some(previous) = previous {
        caret += font.kern(previous, id);
      }
      previous = Some(id);
      let glyph = id.with_scale_and_position(scale, point(caret, font.ascent()));
      caret += font.h_advance(id);
      glyph
    })
    .collect()
}

/// Width in pixels from the left edge of the first glyph's ink to the right edge of the last.
fn line_width(font: &impl Font, glyphs: &[Glyph]) -> f32 {
  let (Some(first), Some(last)) = (glyphs.first(), glyphs.last()) else {
    return 0.0;
  };
  let min_x = match font.outline_glyph(first.clone()) {
    Some(outline) => outline.px_bounds().min.x,
    None => first.position.x,
  };
  let max_x = match font.outline_glyph(last.clone()) {
    Some(outline) => outline.px_bounds().max.x,
    None => last.position.x + font.as_scaled(last.scale).h_advance(last.id),
  };
  (max_x - min_x).max(0.0)
}

/// Font scale for a size in points at `dpi`, measured on the em square like other apps.
fn scale_for(font: &impl Font, size_pt: f32, dpi: f32) -> PxScale {
  let px_per_em = size_pt / 72.0 * dpi;
  let em_to_height = font.units_per_em().map_or(1.0, |upem| font.height_unscaled() / upem);
  PxScale::from(px_per_em * em_to_height)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
  ReturnAddress,
  Recipient,
}

/// A rendered envelope, with where each block landed and anything that needs the user's attention.
pub struct Rendered {
  pub bitmap: Bitmap,
  pub blocks: Vec<(Block, RectIn)>,
  pub warnings: Vec<String>,
}

/// Draws an envelope at `dpi` dots per inch: the return address (if any) in the top-left corner and
/// the recipient's lines in the read area.
pub fn render_envelope(
  layout: &Layout,
  font: &impl Font,
  sender: Option<&[String]>,
  recipient: &[String],
  dpi: f32,
) -> Rendered {
  let (width_in, height_in) = (layout.envelope.width_in, layout.envelope.height_in);
  let mut bitmap = Bitmap::new((width_in * dpi).round() as usize, (height_in * dpi).round() as usize);
  let mut blocks = Vec::new();
  let mut warnings = Vec::new();
  let line_advance = |scale: PxScale| {
    let scaled = font.as_scaled(scale);
    (scaled.height() + scaled.line_gap()) * layout.line_spacing
  };

  if let Some(lines) = sender.filter(|lines| !lines.is_empty()) {
    let scale = scale_for(font, layout.return_size_pt, dpi);
    let advance = line_advance(scale);
    let (left, top) = (layout.return_left_in * dpi, layout.return_top_in * dpi);
    let mut widest: f32 = 0.0;
    for (i, line) in lines.iter().enumerate() {
      let glyphs = layout_line(font, scale, line);
      widest = widest.max(line_width(font, &glyphs));
      bitmap.draw_text(font, &glyphs, (left, top + i as f32 * advance));
    }
    let rect = RectIn {
      left: layout.return_left_in,
      top: layout.return_top_in,
      width: widest / dpi,
      height: lines.len() as f32 * advance / dpi,
    };
    if !safe_area(width_in, height_in).contains(&rect) {
      warnings.push(format!(
        "The return address comes within {SAFE_EDGE_IN} in of the edge, where printers usually clip"
      ));
    }
    blocks.push((Block::ReturnAddress, rect));
  }

  let base = scale_for(font, layout.recipient_size_pt, dpi);
  let advance = line_advance(base);
  let read_area = usps::read_area(width_in, height_in);
  let max_width = read_area.width * dpi;
  let laid_out: Vec<(Vec<Glyph>, f32)> = recipient
    .iter()
    .map(|line| {
      let glyphs = layout_line(font, base, line);
      let width = line_width(font, &glyphs);
      if width <= max_width {
        return (glyphs, width);
      }
      warnings.push(format!("\"{line}\" was shrunk to fit the envelope"));
      // Ink width doesn't scale exactly linearly (side bearings round to whole pixels), so
      // tighten until it fits.
      let (mut glyphs, mut width, mut scale) = (glyphs, width, base.y);
      for _ in 0..4 {
        if width <= max_width {
          break;
        }
        scale *= max_width / width * 0.995;
        glyphs = layout_line(font, PxScale::from(scale), line);
        width = line_width(font, &glyphs);
      }
      (glyphs, width)
    })
    .collect();
  let block_width = laid_out.iter().map(|(_, width)| *width).fold(0.0, f32::max);
  let centre = bitmap.width as f32 / 2.0 + layout.recipient_shift_in * dpi;
  let top = layout.recipient_top() * dpi;
  for (i, (glyphs, width)) in laid_out.iter().enumerate() {
    let left = match layout.recipient_style {
      RecipientStyle::Centered => centre - width / 2.0,
      RecipientStyle::Block => centre - block_width / 2.0,
    };
    bitmap.draw_text(font, glyphs, (left, top + i as f32 * advance));
  }
  let rect = RectIn {
    left: (centre - block_width / 2.0) / dpi,
    top: top / dpi,
    width: block_width / dpi,
    height: laid_out.len() as f32 * advance / dpi,
  };
  if !read_area.contains(&rect) {
    warnings.push("The recipient's address extends outside the USPS read area".to_string());
  }
  blocks.push((Block::Recipient, rect));

  Rendered {
    bitmap,
    blocks,
    warnings,
  }
}

/// The envelope minus the margin printers can't reach.
pub fn safe_area(width_in: f32, height_in: f32) -> RectIn {
  RectIn {
    left: SAFE_EDGE_IN,
    top: SAFE_EDGE_IN,
    width: width_in - 2.0 * SAFE_EDGE_IN,
    height: height_in - 2.0 * SAFE_EDGE_IN,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::layout::EnvelopeSize;

  fn lines(text: &[&str]) -> Vec<String> {
    text.iter().map(|s| s.to_string()).collect()
  }

  fn ink_columns(bitmap: &Bitmap) -> (usize, usize) {
    let inked = |x: usize| (0..bitmap.height).any(|y| bitmap.pixels[y * bitmap.width + x] < 128);
    let first = (0..bitmap.width).find(|&x| inked(x)).unwrap();
    let last = (0..bitmap.width).rev().find(|&x| inked(x)).unwrap();
    (first, last)
  }

  #[test]
  fn default_layout_on_a7_fits_without_warnings() {
    let font = fallback_font();
    let out = render_envelope(
      &Layout::default(),
      &font,
      Some(&lines(&["Me", "1 Home St", "Seattle, WA 98101"])),
      &lines(&["A Friend", "22 Road Ave", "Portland, OR 97201"]),
      150.0,
    );
    assert_eq!((out.bitmap.width, out.bitmap.height), (1088, 788));
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
    let recipient = out.blocks.iter().find(|(b, _)| *b == Block::Recipient).unwrap().1;
    assert!(usps::read_area(7.25, 5.25).contains(&recipient));
  }

  #[test]
  fn long_lines_are_shrunk_into_the_read_area() {
    let font = fallback_font();
    let long = "Bartholomew Montgomery-Fitzwilliam and the Entire Extended Family";
    let out = render_envelope(&Layout::default(), &font, None, &lines(&[long]), 100.0);
    assert_eq!(out.warnings.len(), 1);
    let (first, last) = ink_columns(&out.bitmap);
    assert!(first as f32 >= 0.5 * 100.0 - 2.0 && last as f32 <= (7.25 - 0.5) * 100.0 + 2.0);
  }

  #[test]
  fn block_style_shares_a_left_edge() {
    let font = fallback_font();
    let layout = Layout {
      recipient_style: RecipientStyle::Block,
      envelope: EnvelopeSize::preset(4),
      ..Default::default()
    };
    let out = render_envelope(
      &layout,
      &font,
      None,
      &lines(&["Wide line of text here", "Short"]),
      100.0,
    );
    let rows_with_ink = |range: std::ops::Range<usize>| {
      (0..out.bitmap.width)
        .find(|&x| range.clone().any(|y| out.bitmap.pixels[y * out.bitmap.width + x] < 128))
        .unwrap()
    };
    let rect = out.blocks[0].1;
    let line_px = (rect.height / 2.0 * 100.0) as usize;
    let top = (rect.top * 100.0) as usize;
    let first = rows_with_ink(top..top + line_px);
    let second = rows_with_ink(top + line_px..top + 2 * line_px);
    assert!(first.abs_diff(second) <= 3, "{first} vs {second}");
  }

  #[test]
  fn rotation_moves_corners_where_expected() {
    let mut bitmap = Bitmap::new(3, 2);
    bitmap.pixels[0] = 0; // top-left
    let cw = bitmap.rotated(1);
    assert_eq!((cw.width, cw.height), (2, 3));
    assert_eq!(cw.pixels[1], 0); // top-right after a clockwise turn
    let ccw = bitmap.rotated(3);
    assert_eq!(ccw.pixels[2 * 2], 0); // bottom-left after a counter-clockwise turn
    assert_eq!(bitmap.rotated(2).pixels[5], 0); // bottom-right after a half turn
  }
}
