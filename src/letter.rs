use ab_glyph::{Font, Glyph, GlyphId, PxScale, ScaleFont, point};

use crate::entry::Recipient;

/// Resolution the letters are rendered at, in dots per inch.
pub const DPI: f32 = 300.0;

/// The letter is split into this many rows; one row is the height of a line of text.
const LETTER_ROWS: usize = 20;
/// Row the recipient's address starts on.
const RECIPIENT_START_ROW: usize = 8;
const X_MARGIN: usize = 15;
const Y_MARGIN: usize = 10;

/// An 8-bit greyscale image, white until text is drawn onto it.
pub struct Bitmap {
  pub pixels: Vec<u8>,
  pub width: usize,
  pub height: usize,
}

impl Bitmap {
  fn new(width: usize, height: usize) -> Self {
    Self {
      pixels: vec![255; width * height],
      width,
      height,
    }
  }

  /// Darkens a pixel towards black by `coverage` (0.0 leaves it alone, 1.0 makes it black).
  fn darken(&mut self, x: usize, y: usize, coverage: f32) {
    if x >= self.width || y >= self.height {
      return;
    }
    // Quantise coverage to an 8-bit alpha before blending, as the renderer this replaced did.
    let alpha = f32::from((255.0 * coverage) as u8) / 255.0;
    let pixel = &mut self.pixels[y * self.width + x];
    *pixel = (f32::from(*pixel) - f32::from(*pixel) * alpha) as u8;
  }

  /// Draws laid-out glyphs with the top-left of the line at `(left, top)`.
  fn draw_text(&mut self, font: &impl Font, glyphs: &[Glyph], (left, top): (usize, usize)) {
    for glyph in glyphs {
      let Some(outline) = font.outline_glyph(glyph.clone()) else {
        continue;
      };
      let bounds = outline.px_bounds();
      outline.draw(|x, y, coverage| {
        let x = left as i64 + bounds.min.x as i64 + i64::from(x);
        let y = top as i64 + bounds.min.y as i64 + i64::from(y);
        if x >= 0 && y >= 0 {
          self.darken(x as usize, y as usize, coverage);
        }
      });
    }
  }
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
fn line_width(font: &impl Font, glyphs: &[Glyph]) -> usize {
  let (Some(first), Some(last)) = (glyphs.first(), glyphs.last()) else {
    return 0;
  };
  let min_x = match font.outline_glyph(first.clone()) {
    Some(outline) => outline.px_bounds().min.x as i32,
    None => first.position.x as i32,
  };
  let max_x = match font.outline_glyph(last.clone()) {
    Some(outline) => outline.px_bounds().max.x as i32,
    None => (last.position.x + font.as_scaled(last.scale).h_advance(last.id)) as i32,
  };
  (max_x - min_x).max(0) as usize
}

fn row_y(row: usize, row_height: f32) -> usize {
  (row as f32 * row_height).floor() as usize
}

fn centered_x(page_width: usize, text_width: usize) -> usize {
  (page_width as f32 / 2.0) as usize - ((text_width as f32 / 2.0).round() as usize).min(page_width / 2)
}

/// Renders one letter: the sender's return address in the top left and the recipient's address
/// centred below it.
pub fn draw_letter(
  font: &impl Font,
  (letter_width, letter_height): (f32, f32),
  sender: &Recipient,
  recipient: &Recipient,
) -> Bitmap {
  let width = (letter_width * DPI).floor() as usize;
  let height = (letter_height * DPI).floor() as usize;
  let row_height = height as f32 / LETTER_ROWS as f32;
  let scale = PxScale::from(row_height);
  let mut bitmap = Bitmap::new(width, height);

  for (row, line) in sender.lines().iter().enumerate() {
    let glyphs = layout_line(font, scale, line);
    bitmap.draw_text(font, &glyphs, (X_MARGIN, row_y(row, row_height) + Y_MARGIN));
  }

  for (row, line) in recipient.lines().iter().enumerate() {
    let glyphs = layout_line(font, scale, line);
    let left = centered_x(width, line_width(font, &glyphs));
    let top = row_y(RECIPIENT_START_ROW + row, row_height) + Y_MARGIN;
    bitmap.draw_text(font, &glyphs, (left, top));
  }

  bitmap
}
