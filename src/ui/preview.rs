//! The envelope as it will print, with guides, and dragging to move the address blocks.

use eframe::egui::{
  self, Align2, Color32, CursorIcon, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Vec2,
};

use super::LetterApp;
use crate::generate::{custom_return_lines, return_address};
use crate::layout::{Layout, RectIn, ReturnAddress, usps};
use crate::render::{Block, render_envelope, safe_area};

pub(super) struct Preview {
  texture: Option<egui::TextureHandle>,
  /// What the texture was drawn from, to redraw only when something changes.
  drawn_from: String,
  blocks: Vec<(Block, RectIn)>,
  warnings: Vec<String>,
  dragging: Option<Block>,
  show_usps: bool,
  show_margins: bool,
}

impl Default for Preview {
  fn default() -> Self {
    Self {
      texture: None,
      drawn_from: String::new(),
      blocks: Vec::new(),
      warnings: Vec::new(),
      dragging: None,
      show_usps: true,
      show_margins: true,
    }
  }
}

const SAMPLE_SENDER: [&str; 3] = ["Your Name", "1 Home Street", "Hometown, ST 12345"];
const SAMPLE_RECIPIENT: [&str; 3] = ["A. Recipient", "123 Any Street", "Springfield, IL 62704"];

impl LetterApp {
  /// Entries that can be previewed: those with an address, other than the sender.
  fn previewable(&self) -> Vec<usize> {
    let Some(book) = &self.book else {
      return Vec::new();
    };
    let sender = return_address(book, &self.settings.layout).1;
    (0..book.entries.len())
      .filter(|&i| Some(i) != sender && book.entries[i].address.is_some())
      .collect()
  }

  /// The return address and recipient lines to preview, and a caption saying whose they are.
  pub(super) fn preview_lines(&self) -> (Option<Vec<String>>, Vec<String>, String) {
    let layout = &self.settings.layout;
    let sample = |lines: &[&str]| lines.iter().map(|line| line.to_string()).collect::<Vec<_>>();
    let Some(book) = &self.book else {
      let sender = match layout.return_address {
        ReturnAddress::FirstRow => Some(sample(&SAMPLE_SENDER)),
        ReturnAddress::Custom => custom_return_lines(layout),
        ReturnAddress::None => None,
      };
      return (sender, sample(&SAMPLE_RECIPIENT), "Sample address".to_string());
    };
    let sender = return_address(book, layout).0;
    let previewable = self.previewable();
    let shown = self
      .focused
      .filter(|i| previewable.contains(i))
      .or(previewable.first().copied());
    match shown {
      Some(i) => {
        let entry = &book.entries[i];
        let address = entry.address.as_ref().expect("previewable entries have addresses");
        (
          sender,
          address.lines(layout.line_style()),
          format!("Row {} · {}", entry.row, entry.name),
        )
      },
      None => (sender, sample(&SAMPLE_RECIPIENT), "Sample address".to_string()),
    }
  }

  fn step_preview(&mut self, forward: bool) {
    let previewable = self.previewable();
    if previewable.is_empty() {
      return;
    }
    let position = self
      .focused
      .and_then(|focused| previewable.iter().position(|&i| i == focused));
    let next = match (position, forward) {
      (None, _) => 0,
      (Some(p), true) => (p + 1) % previewable.len(),
      (Some(p), false) => (p + previewable.len() - 1) % previewable.len(),
    };
    self.focused = Some(previewable[next]);
  }
}

pub(super) fn show(app: &mut LetterApp, ui: &mut egui::Ui) {
  let (sender, recipient, caption) = app.preview_lines();
  ui.add_space(4.0);
  ui.horizontal(|ui| {
    let can_step = app.previewable().len() > 1;
    if ui
      .add_enabled(can_step, egui::Button::new("‹ Prev"))
      .on_hover_text("Previous address (←)")
      .clicked()
    {
      app.step_preview(false);
    }
    if ui
      .add_enabled(can_step, egui::Button::new("Next ›"))
      .on_hover_text("Next address (→)")
      .clicked()
    {
      app.step_preview(true);
    }
    ui.add(egui::Label::new(RichText::new(caption).strong()).truncate());
  });
  if ui.input(|input| input.key_pressed(egui::Key::ArrowRight) || input.key_pressed(egui::Key::PageDown))
    && !ui.ctx().egui_wants_keyboard_input()
  {
    app.step_preview(true);
  }
  if ui.input(|input| input.key_pressed(egui::Key::ArrowLeft) || input.key_pressed(egui::Key::PageUp))
    && !ui.ctx().egui_wants_keyboard_input()
  {
    app.step_preview(false);
  }

  let footer_height = 24.0 + 20.0 * app.preview.warnings.len().max(1) as f32;
  let available = ui.available_size() - Vec2::new(0.0, footer_height + 8.0);
  // The selected printer's reach, or a typical margin when it isn't known.
  #[cfg(unix)]
  let printable = app.printable_area();
  #[cfg(not(unix))]
  let printable: Option<RectIn> = None;
  let layout = &mut app.settings.layout;
  let (width_in, height_in) = (layout.envelope.width_in, layout.envelope.height_in);
  let px_per_in = (available.x / width_in).min(available.y / height_in) * 0.94;
  if px_per_in <= 1.0 {
    return;
  }
  let size = Vec2::new(width_in, height_in) * px_per_in;
  let (outer, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), available.y), Sense::hover());
  let envelope = Rect::from_center_size(outer.center(), size);

  // Draw at the screen's real resolution so the preview is sharp.
  let dpi = (px_per_in * ui.ctx().pixels_per_point()).clamp(20.0, 300.0);
  let drawn_from = format!("{layout:?}|{sender:?}|{recipient:?}|{dpi:.1}|{:?}", app.font_for);
  if app.preview.drawn_from != drawn_from || app.preview.texture.is_none() {
    let rendered = render_envelope(layout, &app.font, sender.as_deref(), &recipient, dpi);
    let image = egui::ColorImage::from_gray([rendered.bitmap.width, rendered.bitmap.height], &rendered.bitmap.pixels);
    match &mut app.preview.texture {
      Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
      None => {
        app.preview.texture = Some(
          ui.ctx()
            .load_texture("envelope preview", image, egui::TextureOptions::LINEAR),
        )
      },
    }
    app.preview.blocks = rendered.blocks;
    app.preview.warnings = rendered.warnings;
    app.preview.drawn_from = drawn_from;
  }

  let to_screen = |rect: RectIn| {
    Rect::from_min_size(
      envelope.min + Vec2::new(rect.left, rect.top) * px_per_in,
      Vec2::new(rect.width, rect.height) * px_per_in,
    )
  };
  let painter = ui.painter_at(outer);
  painter.add(egui::epaint::RectShape::filled(
    envelope.translate(Vec2::new(3.0, 4.0)),
    2.0,
    Color32::from_black_alpha(60),
  ));
  if let Some(texture) = &app.preview.texture {
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    painter.image(texture.id(), envelope, uv, Color32::WHITE);
  }
  painter.rect_stroke(
    envelope,
    0.0,
    Stroke::new(1.0, Color32::from_gray(150)),
    StrokeKind::Outside,
  );

  let small = FontId::proportional(11.0);
  if app.preview.show_usps {
    let read = to_screen(usps::read_area(width_in, height_in));
    let blue = Color32::from_rgb(40, 110, 220);
    dashed_rect(&painter, read, Stroke::new(1.0, blue));
    painter.text(
      read.left_top() + Vec2::new(4.0, 2.0),
      Align2::LEFT_TOP,
      "USPS read area",
      small.clone(),
      blue,
    );
    let clear = to_screen(usps::barcode_clear_zone(width_in, height_in));
    painter.rect_filled(clear, 0.0, Color32::from_rgba_unmultiplied(240, 140, 20, 40));
    painter.text(
      clear.center(),
      Align2::CENTER_CENTER,
      "keep clear: barcode",
      small.clone(),
      Color32::from_rgb(190, 100, 0),
    );
  }
  if app.preview.show_margins {
    let red = Color32::from_rgba_unmultiplied(220, 40, 40, 140);
    dashed_rect(
      &painter,
      to_screen(printable.unwrap_or_else(|| safe_area(width_in, height_in))),
      Stroke::new(1.0, red),
    );
  }

  // Drag the address blocks around.
  let response = ui.interact(envelope, ui.scope_id().with("envelope drag"), Sense::drag());
  let block_at = |pos: Pos2| {
    app
      .preview
      .blocks
      .iter()
      .rev()
      .find(|(_, rect)| to_screen(*rect).expand(6.0).contains(pos))
      .map(|(block, _)| *block)
  };
  let hovered = response.hover_pos().and_then(block_at);
  if response.drag_started() {
    app.preview.dragging = response.interact_pointer_pos().and_then(block_at);
  }
  if let Some(block) = app.preview.dragging {
    let delta = response.drag_delta() / px_per_in;
    move_block(layout, block, delta);
    if response.drag_stopped() {
      app.preview.dragging = None;
      round_positions(layout);
    }
  }
  if let Some(block) = app.preview.dragging.or(hovered) {
    ui.ctx().set_cursor_icon(if app.preview.dragging.is_some() {
      CursorIcon::Grabbing
    } else {
      CursorIcon::Grab
    });
    if let Some((_, rect)) = app.preview.blocks.iter().find(|(b, _)| *b == block) {
      let accent = ui.visuals().selection.stroke.color;
      painter.rect_stroke(
        to_screen(*rect).expand(4.0),
        3.0,
        Stroke::new(1.0, accent),
        StrokeKind::Outside,
      );
    }
  }
  if response.hovered() && app.preview.dragging.is_none() && hovered.is_some() {
    response.on_hover_text("Drag to move");
  }

  ui.add_space(6.0);
  ui.horizontal_wrapped(|ui| {
    ui.label(RichText::new(format!("{width_in} × {height_in} in")).weak());
    ui.separator();
    ui.checkbox(&mut app.preview.show_usps, "USPS zones")
      .on_hover_text("Address read area, and the strip kept clear for the barcode");
    ui.checkbox(&mut app.preview.show_margins, "Print margins")
      .on_hover_text("Inside the red line is what the selected printer can reach");
  });
  if app.preview.warnings.is_empty() {
    ui.label(RichText::new("Drag an address to move it").weak());
  }
  for warning in &app.preview.warnings {
    ui.colored_label(ui.visuals().warn_fg_color, warning);
  }
}

fn move_block(layout: &mut Layout, block: Block, delta: Vec2) {
  match block {
    Block::ReturnAddress => {
      layout.return_left_in = (layout.return_left_in + delta.x).max(0.0);
      layout.return_top_in = (layout.return_top_in + delta.y).max(0.0);
    },
    Block::Recipient => {
      layout.recipient_shift_in += delta.x;
      layout.recipient_top_in = Some((layout.recipient_top() + delta.y).max(0.0));
    },
  }
}

/// Snaps dragged positions to hundredths of an inch, so the editor shows tidy numbers.
fn round_positions(layout: &mut Layout) {
  let round = |value: f32| (value * 100.0).round() / 100.0;
  layout.return_left_in = round(layout.return_left_in);
  layout.return_top_in = round(layout.return_top_in);
  layout.recipient_shift_in = round(layout.recipient_shift_in);
  layout.recipient_top_in = layout.recipient_top_in.map(round);
}

fn dashed_rect(painter: &egui::Painter, rect: Rect, stroke: Stroke) {
  let corners = [
    rect.left_top(),
    rect.right_top(),
    rect.right_bottom(),
    rect.left_bottom(),
    rect.left_top(),
  ];
  painter.extend(Shape::dashed_line(&corners, stroke, 6.0, 4.0));
}
