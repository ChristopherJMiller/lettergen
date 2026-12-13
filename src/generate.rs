use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use ab_glyph::FontArc;
use printpdf::{
  Mm, Op, PdfDocument, PdfPage, PdfSaveOptions, RawImage, RawImageData, RawImageFormat, XObjectTransform,
};
use rayon::prelude::*;

use crate::address::AddressBook;
use crate::args::LetterParams;
use crate::layout::{EnvelopeSize, FontChoice, Layout, ReturnAddress};
use crate::render::{Bitmap, load_font, render_envelope};
use crate::settings::Settings;

/// Resolution of exported PDFs, in dots per inch.
pub const EXPORT_DPI: f32 = 300.0;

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

/// The return address lines `layout` asks for, and the book entry they came from (which is then
/// not addressed as a recipient).
pub fn return_address(book: &AddressBook, layout: &Layout) -> (Option<Vec<String>>, Option<usize>) {
  match layout.return_address {
    ReturnAddress::FirstRow => match book.first_complete() {
      Some(i) => (
        book.entries[i].address.as_ref().map(|a| a.lines(layout.line_style())),
        Some(i),
      ),
      None => (None, None),
    },
    ReturnAddress::Custom => (custom_return_lines(layout), None),
    ReturnAddress::None => (None, None),
  }
}

/// The saved return address text as lines, or `None` if it's blank.
pub fn custom_return_lines(layout: &Layout) -> Option<Vec<String>> {
  let lines: Vec<String> = layout
    .return_text
    .lines()
    .map(str::trim)
    .filter(|line| !line.is_empty())
    .map(|line| {
      if layout.uppercase {
        line.to_uppercase()
      } else {
        line.to_string()
      }
    })
    .collect();
  (!lines.is_empty()).then_some(lines)
}

/// Renders envelopes in parallel at `dpi`.
pub fn render_all(
  layout: &Layout,
  font: &FontArc,
  sender: Option<&[String]>,
  recipients: &[Vec<String>],
  dpi: f32,
  progress: &impl Progress,
) -> Vec<Bitmap> {
  progress.started(recipients.len() as u32);
  let drawn = AtomicU32::new(0);
  recipients
    .par_iter()
    .map(|lines| {
      let envelope = render_envelope(layout, font, sender, lines, dpi).bitmap;
      progress.letter_drawn(drawn.fetch_add(1, Ordering::Relaxed) + 1);
      envelope
    })
    .collect()
}

/// Saves one envelope-sized page per recipient as a PDF.
pub fn export_pdf(
  layout: &Layout,
  font: &FontArc,
  sender: Option<&[String]>,
  recipients: &[Vec<String>],
  output: &Path,
  progress: &impl Progress,
) -> Result<(), String> {
  let envelopes = render_all(layout, font, sender, recipients, EXPORT_DPI, progress);
  progress.saving();
  let pdf = envelope_pdf(envelopes, (layout.envelope.width_in, layout.envelope.height_in));
  std::fs::write(output, pdf).map_err(|e| format!("Could not write {}: {e}", output.display()))
}

/// The CLI: one envelope per complete row after the sender, using the saved layout with the
/// size and font given on the command line.
pub fn generate_letters(params: &LetterParams, progress: &impl Progress) -> Result<(), String> {
  let mut layout = Settings::load().layout;
  layout.envelope = EnvelopeSize::custom(params.letter_width, params.letter_height);
  layout.font = Some(FontChoice {
    path: params.font.clone().into(),
    index: 0,
    family: String::new(),
  });
  let font = load_font(layout.font.as_ref())?;

  let book = AddressBook::load(Path::new(&params.csv))?;
  let (sender, sender_entry) = return_address(&book, &layout);
  let recipients: Vec<Vec<String>> = book
    .entries
    .iter()
    .enumerate()
    .filter(|(i, _)| Some(*i) != sender_entry)
    .filter_map(|(_, entry)| entry.address.as_ref())
    .map(|address| address.lines(layout.line_style()))
    .collect();
  if recipients.is_empty() {
    return Err(format!("{} has no complete rows to address", params.csv));
  }
  export_pdf(
    &layout,
    &font,
    sender.as_deref(),
    &recipients,
    Path::new(&params.output),
    progress,
  )
}

/// A PDF with each bitmap as a full page of `size` inches.
fn envelope_pdf(envelopes: Vec<Bitmap>, (width_in, height_in): (f32, f32)) -> Vec<u8> {
  let mut doc = PdfDocument::new("Letters");
  let pages = envelopes
    .into_iter()
    .map(|envelope| {
      let dpi = envelope.width as f32 / width_in;
      let id = doc.add_image(&grey_image(envelope));
      let place = Op::UseXobject {
        id,
        transform: XObjectTransform {
          dpi: Some(dpi),
          ..Default::default()
        },
      };
      PdfPage::new(Mm(width_in * 25.4), Mm(height_in * 25.4), vec![place])
    })
    .collect();
  doc.with_pages(pages).save(&PdfSaveOptions::default(), &mut Vec::new())
}

pub fn grey_image(bitmap: Bitmap) -> RawImage {
  RawImage {
    pixels: RawImageData::U8(bitmap.pixels),
    width: bitmap.width,
    height: bitmap.height,
    data_format: RawImageFormat::R8,
    tag: Vec::new(),
  }
}
