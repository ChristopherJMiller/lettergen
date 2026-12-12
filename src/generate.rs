use std::sync::atomic::{AtomicU32, Ordering};

use ab_glyph::FontRef;
use csv::Reader;
use printpdf::{
  Mm, Op, PdfDocument, PdfPage, PdfSaveOptions, RawImage, RawImageData, RawImageFormat, XObjectTransform,
};
use rayon::prelude::*;

use crate::args::LetterParams;
use crate::entry::{Recipient, RecipientEntry};
use crate::letter::{Bitmap, DPI, draw_letter};

/// Receives progress while letters are generated.
pub trait Progress: Sync {
  /// `total` letters are about to be drawn.
  fn started(&self, total: u32);
  /// `done` letters have been drawn so far. Called from several threads, so calls can arrive
  /// slightly out of order.
  fn letter_drawn(&self, done: u32);
  /// Every letter is drawn and the PDF is being compressed and written.
  fn saving(&self);
}

/// Reads the address book, draws one letter per recipient with the sender's return address, and
/// saves them as a PDF with one letter per page.
pub fn generate_letters(params: &LetterParams, progress: &impl Progress) -> Result<(), String> {
  let font_data = std::fs::read(&params.font).map_err(|e| format!("Could not open font {}: {e}", params.font))?;
  let font =
    FontRef::try_from_slice(&font_data).map_err(|_| format!("{} is not a TrueType or OpenType font", params.font))?;

  let mut recipients = get_recipients(&params.csv)?;
  if recipients.is_empty() {
    return Err(format!(
      "{} has no complete rows; the first one must be the sender",
      params.csv
    ));
  }
  let sender = recipients.remove(0);
  let size = (params.letter_width, params.letter_height);

  progress.started(recipients.len() as u32);
  let drawn = AtomicU32::new(0);
  let letters: Vec<_> = recipients
    .par_iter()
    .map(|recipient| {
      let letter = draw_letter(&font, size, &sender, recipient);
      progress.letter_drawn(drawn.fetch_add(1, Ordering::Relaxed) + 1);
      letter
    })
    .collect();

  progress.saving();
  std::fs::write(&params.output, build_pdf(letters, size))
    .map_err(|e| format!("Could not write {}: {e}", params.output))
}

/// Reads the address book. Rows with a blank column are skipped; the first complete row is the
/// sender.
fn get_recipients(csv_path: &str) -> Result<Vec<Recipient>, String> {
  let mut csv = Reader::from_path(csv_path).map_err(|e| format!("Could not open {csv_path}: {e}"))?;
  let mut recipients = Vec::new();
  for row in csv.deserialize::<RecipientEntry>() {
    let row = row.map_err(|e| format!("Could not read {csv_path}: {e}"))?;
    recipients.extend(row.into_recipient());
  }
  Ok(recipients)
}

/// Places each letter as a full-page image, one per page.
fn build_pdf(letters: Vec<Bitmap>, (width, height): (f32, f32)) -> Vec<u8> {
  let (page_width, page_height) = (Mm(width * 25.4), Mm(height * 25.4));
  let mut doc = PdfDocument::new("Letters");
  let pages = letters
    .into_iter()
    .map(|letter| {
      let id = doc.add_image(&RawImage {
        pixels: RawImageData::U8(letter.pixels),
        width: letter.width,
        height: letter.height,
        data_format: RawImageFormat::R8,
        tag: Vec::new(),
      });
      let place = Op::UseXobject {
        id,
        transform: XObjectTransform {
          dpi: Some(DPI),
          ..Default::default()
        },
      };
      PdfPage::new(page_width, page_height, vec![place])
    })
    .collect();
  doc.with_pages(pages).save(&PdfSaveOptions::default(), &mut Vec::new())
}
