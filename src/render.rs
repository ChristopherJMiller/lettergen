//! Draws an envelope's artwork into a greyscale bitmap, from a [`Layout`] in physical units at any
//! resolution. The same renderer feeds the on-screen preview, PDF export and printing.

use std::ops::Range;

use ab_glyph::{Font, FontArc, FontVec, Glyph, GlyphId, PxScale, PxScaleFont, ScaleFont, point};
use harfrust::{Feature, ShapeOptions, ShaperFont, Tag};

use crate::address::postal_code_gap;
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
  fn draw_text(&mut self, font: &FontArc, glyphs: &[Glyph], (left, top): (f32, f32)) {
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
  pub fn draw_label(&mut self, face: &Typeface, size_pt: f32, dpi: f32, text: &str, (left, top): (f32, f32)) -> f32 {
    let glyphs = layout_line(
      face,
      scale_for(&face.font, size_pt, dpi),
      text,
      &Spacing::default(),
      None,
    );
    self.draw_text(&face.font, &glyphs, (left, top));
    line_width(&face.font, &glyphs)
  }
}

/// Width in pixels of `text` at `size_pt`.
pub fn label_width(face: &Typeface, size_pt: f32, dpi: f32, text: &str) -> f32 {
  let scale = scale_for(&face.font, size_pt, dpi);
  line_width(&face.font, &layout_line(face, scale, text, &Spacing::default(), None))
}

/// A font, loaded both for drawing glyphs and for shaping text. Shaping applies the font's kerning
/// and ligatures from its OpenType tables, where most fonts keep them.
#[derive(Clone)]
pub struct Typeface {
  font: FontArc,
  /// `None` if the shaper can't read the font; lines are then laid out a character at a time.
  shaping: Option<harfrust::Font>,
}

/// Loads the layout's font, or the built-in fallback when none is chosen.
pub fn load_font(choice: Option<&FontChoice>) -> Result<Typeface, String> {
  let Some(choice) = choice else {
    return Ok(fallback_font());
  };
  let shown = choice.path.display();
  let data = std::fs::read(&choice.path).map_err(|e| format!("Could not open font {shown}: {e}"))?;
  let shaping = harfrust::Font::new(data.clone(), choice.index);
  let font = FontVec::try_from_vec_and_index(data, choice.index)
    .map_err(|_| format!("{shown} is not a TrueType or OpenType font"))?;
  Ok(Typeface {
    font: FontArc::new(font),
    shaping,
  })
}

pub fn fallback_font() -> Typeface {
  let data = epaint_default_fonts::UBUNTU_LIGHT;
  Typeface {
    font: FontArc::try_from_slice(data).expect("bundled font is valid"),
    shaping: harfrust::Font::new(data, 0),
  }
}

/// How letters, words and postal codes are spaced, from the layout's settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spacing {
  pub kerning: bool,
  /// Extra space after each letter, in ems.
  pub letter_em: f32,
  /// Multiplier on the width of a space.
  pub word: f32,
  /// The gap before a postal code, in (adjusted) spaces.
  pub postal_spaces: f32,
}

impl Default for Spacing {
  fn default() -> Self {
    Self {
      kerning: true,
      letter_em: 0.0,
      word: 1.0,
      postal_spaces: 1.0,
    }
  }
}

impl Spacing {
  pub fn of(layout: &Layout) -> Self {
    Self {
      kerning: layout.kerning,
      letter_em: layout.letter_spacing_pct / 100.0,
      word: layout.word_spacing_pct / 100.0,
      postal_spaces: layout.postal_gap_spaces,
    }
  }
}

/// A glyph placed by shaping, in pixels, before spacing is adjusted.
struct Shaped {
  id: GlyphId,
  /// Byte offset of the text it came from.
  cluster: usize,
  advance: f32,
  x_offset: f32,
  y_offset: f32,
}

impl Typeface {
  /// Shapes `text` with the font's own features, kerning included unless turned off.
  fn shape(&self, scaled: &PxScaleFont<&FontArc>, text: &str, spacing: &Spacing) -> Option<Vec<Shaped>> {
    let font = self.shaping.as_ref()?;
    let mut buffer = harfrust::Buffer::new();
    buffer.push_str(text);
    buffer.guess_segment_properties();
    let off = |tag: &[u8; 4]| Feature::new(Tag::new(tag), 0, ..);
    let mut features = Vec::new();
    if !spacing.kerning {
      features.push(off(b"kern"));
    }
    if spacing.letter_em != 0.0 {
      // A ligature would hold together letters that letter spacing should spread apart.
      features.extend([off(b"liga"), off(b"clig")]);
    }
    harfrust::shape(
      &ShaperFont::new(font),
      &mut buffer,
      ShapeOptions::new().features(&features),
    )
    .ok()?;
    // Shaping works in font units.
    let (x, y) = (scaled.h_scale_factor(), scaled.v_scale_factor());
    buffer
      .glyph_infos()
      .iter()
      .zip(buffer.glyph_positions())
      .map(|(info, position)| {
        Some(Shaped {
          id: GlyphId(u16::try_from(info.glyph_id).ok()?),
          cluster: info.cluster as usize,
          advance: position.x_advance as f32 * x,
          x_offset: position.x_offset as f32 * x,
          y_offset: position.y_offset as f32 * y,
        })
      })
      .collect()
  }
}

/// A character at a time, with kerning only from the font's legacy `kern` table: the fallback when
/// the shaper can't read the font.
fn unshaped(scaled: &PxScaleFont<&FontArc>, text: &str, spacing: &Spacing) -> Vec<Shaped> {
  let mut glyphs: Vec<Shaped> = Vec::new();
  for (cluster, c) in text.char_indices() {
    let id = scaled.glyph_id(c);
    if let Some(previous) = glyphs.last_mut().filter(|_| spacing.kerning) {
      previous.advance += scaled.kern(previous.id, id);
    }
    glyphs.push(Shaped {
      id,
      cluster,
      advance: scaled.h_advance(id),
      x_offset: 0.0,
      y_offset: 0.0,
    });
  }
  glyphs
}

/// Lays out one line of text, its top edge at y = 0. `postal_gap` is the byte range of the
/// whitespace before a postal code, which becomes `spacing.postal_spaces` spaces wide.
fn layout_line(
  face: &Typeface,
  scale: PxScale,
  text: &str,
  spacing: &Spacing,
  postal_gap: Option<Range<usize>>,
) -> Vec<Glyph> {
  let scaled = face.font.as_scaled(scale);
  let shaped = face
    .shape(&scaled, text, spacing)
    .unwrap_or_else(|| unshaped(&scaled, text, spacing));
  let em = face.font.units_per_em().unwrap_or(1000.0) * scaled.h_scale_factor();
  let space = scaled.h_advance(scaled.glyph_id(' ')) * spacing.word;
  let mut caret = 0.0;
  let mut gap_placed = false;
  let mut glyphs = Vec::with_capacity(shaped.len());
  for (i, glyph) in shaped.iter().enumerate() {
    let position = point(caret + glyph.x_offset, scaled.ascent() - glyph.y_offset);
    glyphs.push(glyph.id.with_scale_and_position(scale, position));
    let mut advance = if postal_gap.as_ref().is_some_and(|gap| gap.contains(&glyph.cluster)) {
      // However many spaces were typed, the gap is the set width.
      let width = if gap_placed { 0.0 } else { space * spacing.postal_spaces };
      gap_placed = true;
      width
    } else if text[glyph.cluster..].starts_with(char::is_whitespace) {
      glyph.advance * spacing.word
    } else {
      glyph.advance
    };
    // Between letters, not between the glyphs of one letter (an accent, say) or after the last.
    if shaped.get(i + 1).is_some_and(|next| next.cluster != glyph.cluster) {
      advance += spacing.letter_em * em;
    }
    caret += advance;
  }
  glyphs
}

/// Width in pixels from the left edge of the first glyph's ink to the right edge of the last.
fn line_width(font: &FontArc, glyphs: &[Glyph]) -> f32 {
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
fn scale_for(font: &FontArc, size_pt: f32, dpi: f32) -> PxScale {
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
  face: &Typeface,
  sender: Option<&[String]>,
  recipient: &[String],
  dpi: f32,
) -> Rendered {
  let font = &face.font;
  let spacing = Spacing::of(layout);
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
    let gaps = postal_gaps(lines);
    for (i, (line, gap)) in lines.iter().zip(gaps).enumerate() {
      let glyphs = layout_line(face, scale, line, &spacing, gap);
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
    .zip(postal_gaps(recipient))
    .map(|(line, gap)| {
      let glyphs = layout_line(face, base, line, &spacing, gap.clone());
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
        glyphs = layout_line(face, PxScale::from(scale), line, &spacing, gap.clone());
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

/// The gap before the postal code, on the last line of a block that ends in one (the city line;
/// a street line like "PO Box 12345" above it is left alone).
fn postal_gaps(lines: &[String]) -> Vec<Option<Range<usize>>> {
  let mut gaps = vec![None; lines.len()];
  if let Some(i) = lines.iter().rposition(|line| postal_code_gap(line).is_some()) {
    gaps[i] = postal_code_gap(&lines[i]);
  }
  gaps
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

  /// Ink width in pixels of one line at 100 px per em.
  fn width(face: &Typeface, text: &str, spacing: Spacing) -> f32 {
    let scale = scale_for(&face.font, 72.0, 100.0);
    let gap = postal_gaps(&[text.to_string()]).remove(0);
    line_width(&face.font, &layout_line(face, scale, text, &spacing, gap))
  }

  #[test]
  fn shaping_applies_the_fonts_kerning() {
    // The bundled font, like most, keeps its kerning in GPOS, which only shaping reads.
    let face = fallback_font();
    let kerned = width(&face, "AVATAR WAVE", Spacing::default());
    let unkerned = width(
      &face,
      "AVATAR WAVE",
      Spacing {
        kerning: false,
        ..Default::default()
      },
    );
    assert!(kerned < unkerned - 10.0, "{kerned} vs {unkerned}");
    // The fallback layout agrees on unkerned widths.
    let scaled = face.font.as_scaled(scale_for(&face.font, 72.0, 100.0));
    let simple: f32 = unshaped(
      &scaled,
      "AVATAR",
      &Spacing {
        kerning: false,
        ..Default::default()
      },
    )
    .iter()
    .map(|glyph| glyph.advance)
    .sum();
    let shaped = face
      .shape(
        &scaled,
        "AVATAR",
        &Spacing {
          kerning: false,
          ..Default::default()
        },
      )
      .unwrap();
    assert!((shaped.iter().map(|glyph| glyph.advance).sum::<f32>() - simple).abs() < 1.0);
  }

  #[test]
  fn spacing_widens_lines_by_what_was_asked() {
    let face = fallback_font();
    let scaled = face.font.as_scaled(scale_for(&face.font, 72.0, 100.0));
    let space = scaled.h_advance(scaled.glyph_id(' '));
    let line = "Portland, OR  97201";
    let one = width(&face, line, Spacing::default());
    let three = width(
      &face,
      line,
      Spacing {
        postal_spaces: 3.0,
        ..Default::default()
      },
    );
    // Two typed spaces still make a one-space gap, then three.
    assert!((three - one - 2.0 * space).abs() < 1.5, "{one} {three} {space}");
    assert!((width(&face, "Portland, OR 97201", Spacing::default()) - one).abs() < 0.5);

    let words = width(
      &face,
      line,
      Spacing {
        word: 2.0,
        ..Default::default()
      },
    );
    // The space after the comma, and the postal gap, which is counted in widened spaces.
    assert!((words - one - 2.0 * space).abs() < 1.5, "{one} {words}");

    let letters = width(
      &face,
      "ABCDE",
      Spacing {
        letter_em: 0.1,
        ..Default::default()
      },
    );
    let plain = width(&face, "ABCDE", Spacing::default());
    assert!((letters - plain - 4.0 * 10.0).abs() < 1.5, "{plain} {letters}");
  }

  #[test]
  fn only_the_last_postal_line_gets_the_gap() {
    let gaps = postal_gaps(&lines(&["A Friend", "PO Box 12345", "Portland, OR 97201", "CANADA"]));
    assert_eq!(gaps, [None, None, Some(12..13), None]);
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
