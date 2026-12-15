//! Envelope size, font, and where the addresses go.

use std::sync::mpsc::{self, Receiver};
use std::thread;

use eframe::egui::{self, DragValue, PopupCloseBehavior, RichText, ScrollArea, TextEdit};

use super::{Dialog, LetterApp};
use crate::layout::{ENVELOPE_PRESETS, EnvelopeSize, FontChoice, Layout, RecipientStyle, ReturnAddress};

/// A face installed on the system, as listed in the font picker.
#[derive(Clone)]
pub(super) struct FontFace {
  label: String,
  choice: FontChoice,
}

/// The system's fonts, listed on a background thread the first time the editor is shown.
#[derive(Default)]
pub(super) struct SystemFonts {
  loading: Option<Receiver<Vec<FontFace>>>,
  faces: Option<Vec<FontFace>>,
  filter: String,
}

impl SystemFonts {
  fn poll(&mut self, ctx: &egui::Context) {
    if self.faces.is_some() {
      return;
    }
    match &self.loading {
      None => {
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
          sender.send(list_system_fonts()).ok();
          ctx.request_repaint();
        });
        self.loading = Some(receiver);
      },
      Some(receiver) => {
        if let Ok(faces) = receiver.try_recv() {
          self.faces = Some(faces);
          self.loading = None;
        }
      },
    }
  }
}

fn list_system_fonts() -> Vec<FontFace> {
  let mut db = fontdb::Database::new();
  db.load_system_fonts();
  let mut faces: Vec<FontFace> = db
    .faces()
    .filter_map(|face| {
      let path = match &face.source {
        fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => path.clone(),
        fontdb::Source::Binary(_) => return None,
      };
      let family = face.families.first()?.0.clone();
      let weight = match face.weight.0 {
        0..=149 => "Thin",
        150..=249 => "ExtraLight",
        250..=349 => "Light",
        350..=449 => "",
        450..=549 => "Medium",
        550..=649 => "SemiBold",
        650..=749 => "Bold",
        750..=849 => "ExtraBold",
        _ => "Black",
      };
      let italic = if face.style == fontdb::Style::Normal {
        ""
      } else {
        "Italic"
      };
      let label = [family.as_str(), weight, italic]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
      Some(FontFace {
        choice: FontChoice {
          path,
          index: face.index,
          family: label.clone(),
        },
        label,
      })
    })
    .collect();
  faces.sort_by_key(|face| face.label.to_lowercase());
  faces.dedup_by(|a, b| a.label == b.label);
  faces
}

/// Inches, edited by dragging or typing.
fn inches(value: &mut f32, range: std::ops::RangeInclusive<f32>) -> DragValue<'_> {
  DragValue::new(value)
    .speed(0.01)
    .range(range)
    .fixed_decimals(2)
    .suffix(" in")
}

fn points(value: &mut f32) -> DragValue<'_> {
  DragValue::new(value)
    .speed(0.1)
    .range(6.0..=48.0)
    .max_decimals(1)
    .suffix(" pt")
}

fn section(ui: &mut egui::Ui, title: &str) {
  ui.add_space(10.0);
  ui.label(RichText::new(title).strong());
  ui.separator();
}

pub(super) fn show(app: &mut LetterApp, ui: &mut egui::Ui) {
  app.system_fonts.poll(ui.ctx());
  ScrollArea::vertical().show(ui, |ui| {
    ui.add_space(6.0);
    envelope(&mut app.settings.layout, ui);
    font(app, ui);
    let layout = &mut app.settings.layout;
    return_address(layout, ui);
    recipient(layout, ui);
    spacing(layout, ui);

    ui.add_space(14.0);
    let reset = ui
      .button("Reset positions, sizes and spacing")
      .on_hover_text("Keeps the envelope size, font and return address text");
    if reset.clicked() {
      *layout = Layout {
        envelope: layout.envelope.clone(),
        font: layout.font.clone(),
        return_address: layout.return_address,
        return_text: layout.return_text.clone(),
        ..Layout::default()
      };
    }
    ui.add_space(6.0);
  });
}

fn envelope(layout: &mut Layout, ui: &mut egui::Ui) {
  section(ui, "Envelope");
  let size = &mut layout.envelope;
  egui::ComboBox::from_id_salt("envelope")
    .width(ui.available_width().min(260.0))
    .selected_text(size.name.as_str())
    .show_ui(ui, |ui| {
      for (i, (name, ..)) in ENVELOPE_PRESETS.iter().enumerate() {
        if ui.selectable_label(size.name == *name, *name).clicked() {
          *size = EnvelopeSize::preset(i);
        }
      }
      if ui.selectable_label(size.name == "Custom", "Custom").clicked() {
        size.name = "Custom".to_string();
      }
    });
  if size.name == "Custom" {
    ui.horizontal(|ui| {
      ui.add(inches(&mut size.width_in, 3.0..=15.0));
      ui.label("×");
      ui.add(inches(&mut size.height_in, 3.0..=12.0));
    });
    if size.height_in > size.width_in {
      std::mem::swap(&mut size.width_in, &mut size.height_in);
    }
  }
}

fn font(app: &mut LetterApp, ui: &mut egui::Ui) {
  section(ui, "Font");
  let current = match &app.settings.layout.font {
    Some(choice) if !choice.family.is_empty() => choice.family.clone(),
    Some(choice) => choice.path.display().to_string(),
    None => "Built-in (Ubuntu Light)".to_string(),
  };
  let mut picked: Option<Option<FontChoice>> = None;
  ui.horizontal(|ui| {
    let fonts = &mut app.system_fonts;
    egui::ComboBox::from_id_salt("font")
      .width((ui.available_width() - 60.0).clamp(120.0, 260.0))
      .selected_text(current)
      .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
      .show_ui(ui, |ui| {
        ui.add(
          TextEdit::singleline(&mut fonts.filter)
            .hint_text("Search fonts")
            .desired_width(f32::INFINITY),
        );
        if ui
          .selectable_label(app.settings.layout.font.is_none(), "Built-in (Ubuntu Light)")
          .clicked()
        {
          picked = Some(None);
          ui.close();
        }
        let Some(faces) = &fonts.faces else {
          ui.horizontal(|ui| {
            ui.spinner();
            ui.label("Finding fonts…");
          });
          return;
        };
        let filter = fonts.filter.to_lowercase();
        let matching: Vec<&FontFace> = faces
          .iter()
          .filter(|face| face.label.to_lowercase().contains(&filter))
          .collect();
        let row_height = ui.text_style_height(&egui::TextStyle::Button);
        ScrollArea::vertical()
          .max_height(320.0)
          .show_rows(ui, row_height, matching.len(), |ui, rows| {
            for face in &matching[rows] {
              let selected = app.settings.layout.font.as_ref() == Some(&face.choice);
              if ui.selectable_label(selected, &face.label).clicked() {
                picked = Some(Some(face.choice.clone()));
                ui.close();
              }
            }
          });
      });
    let choose = ui.add_enabled(app.font_dialog.is_none(), egui::Button::new("File…"));
    if choose.on_hover_text("Use a .ttf or .otf file").clicked() {
      let dialog = rfd::FileDialog::new()
        .set_title("Choose a font")
        .add_filter("Fonts", &["ttf", "otf", "ttc", "otc"]);
      app.font_dialog = Some(Dialog::open(dialog, false, ui.ctx()));
    }
  });
  if let Some(choice) = picked {
    app.settings.layout.font = choice;
  }
  if let Some(error) = &app.font_error {
    ui.colored_label(ui.visuals().error_fg_color, error);
  }
}

fn return_address(layout: &mut Layout, ui: &mut egui::Ui) {
  section(ui, "Return address");
  ui.horizontal(|ui| {
    ui.radio_value(&mut layout.return_address, ReturnAddress::FirstRow, "Sheet's first row")
      .on_hover_text("The first complete row of the address book is you");
    ui.radio_value(&mut layout.return_address, ReturnAddress::Custom, "Custom");
    ui.radio_value(&mut layout.return_address, ReturnAddress::None, "None");
  });
  if layout.return_address == ReturnAddress::Custom {
    ui.add(
      TextEdit::multiline(&mut layout.return_text)
        .hint_text("Name\nStreet\nCity, ST ZIP")
        .desired_rows(3)
        .desired_width(f32::INFINITY),
    );
  }
  if layout.return_address != ReturnAddress::None {
    egui::Grid::new("return grid")
      .num_columns(2)
      .spacing([8.0, 6.0])
      .show(ui, |ui| {
        ui.label("From left");
        ui.add(inches(&mut layout.return_left_in, 0.0..=4.0));
        ui.end_row();
        ui.label("From top");
        ui.add(inches(&mut layout.return_top_in, 0.0..=3.0));
        ui.end_row();
        ui.label("Size");
        ui.add(points(&mut layout.return_size_pt));
        ui.end_row();
      });
  }
}

fn recipient(layout: &mut Layout, ui: &mut egui::Ui) {
  section(ui, "Recipient");
  ui.horizontal(|ui| {
    ui.radio_value(&mut layout.recipient_style, RecipientStyle::Centered, "Centred lines");
    ui.radio_value(&mut layout.recipient_style, RecipientStyle::Block, "Aligned block")
      .on_hover_text("Lines share a left edge, as the Postal Service prefers");
  });
  egui::Grid::new("recipient grid")
    .num_columns(2)
    .spacing([8.0, 6.0])
    .show(ui, |ui| {
      ui.label("From top");
      ui.horizontal(|ui| {
        let mut auto = layout.recipient_top_in.is_none();
        if ui
          .checkbox(&mut auto, "Auto")
          .on_hover_text("Top of the USPS read area")
          .changed()
        {
          layout.recipient_top_in = if auto { None } else { Some(layout.recipient_top()) };
        }
        if let Some(top) = &mut layout.recipient_top_in {
          ui.add(inches(top, 0.0..=10.0));
        }
      });
      ui.end_row();
      ui.label("Shift right");
      ui.add(inches(&mut layout.recipient_shift_in, -4.0..=4.0));
      ui.end_row();
      ui.label("Size");
      ui.add(points(&mut layout.recipient_size_pt));
      ui.end_row();
    });
  ui.checkbox(&mut layout.uppercase, "ALL CAPITALS");
  ui.checkbox(&mut layout.canada_line, "Add CANADA under Canadian addresses")
    .on_hover_text("Also spaces postal codes as A1A 1A1");
}

/// Spacing for both addresses.
fn spacing(layout: &mut Layout, ui: &mut egui::Ui) {
  section(ui, "Spacing");
  ui.checkbox(&mut layout.kerning, "Use the font's kerning")
    .on_hover_text("Tucks together pairs like \"To\" and \"Wa\" as the font's designer set them");
  egui::Grid::new("spacing grid")
    .num_columns(2)
    .spacing([8.0, 6.0])
    .show(ui, |ui| {
      ui.label("Letters");
      ui.add(
        DragValue::new(&mut layout.letter_spacing_pct)
          .speed(0.1)
          .range(-10.0..=40.0)
          .max_decimals(1)
          .suffix(" %"),
      )
      .on_hover_text("Extra space after each letter, as a percentage of the font size");
      ui.end_row();
      ui.label("Words");
      ui.add(
        DragValue::new(&mut layout.word_spacing_pct)
          .speed(1.0)
          .range(25.0..=400.0)
          .max_decimals(0)
          .suffix(" %"),
      )
      .on_hover_text("The width of a space, compared with the font's own");
      ui.end_row();
      ui.label("Before postal code");
      ui.add(
        DragValue::new(&mut layout.postal_gap_spaces)
          .speed(0.05)
          .range(0.5..=8.0)
          .custom_formatter(|n, _| {
            let n = (n * 10.0).round() / 10.0;
            if n == 1.0 {
              "1 space".to_string()
            } else {
              format!("{n} spaces")
            }
          })
          .custom_parser(|text| text.split_whitespace().next()?.parse().ok()),
      )
      .on_hover_text(
        "The gap between the state or province and the ZIP or postal code. Canada Post asks for two spaces.",
      );
      ui.end_row();
      ui.label("Lines");
      ui.add(
        DragValue::new(&mut layout.line_spacing)
          .speed(0.01)
          .range(0.7..=2.5)
          .fixed_decimals(2)
          .suffix("×"),
      )
      .on_hover_text("Multiplies the font's own line height");
      ui.end_row();
    });
}
