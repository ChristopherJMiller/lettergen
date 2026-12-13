//! The address book table: who's getting an envelope, and who already has one this season.

use std::ops::RangeInclusive;

use eframe::egui::{self, Align, Key, Layout, RichText, Sense, TextEdit};
use egui_extras::{Column, TableBuilder};
use jiff::civil::Date;

use super::LetterApp;
use crate::generate::return_address;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Status {
  /// The return address row.
  Sender,
  NeedsAddress,
  Printed(Date),
  Ready {
    last_printed: Option<Date>,
  },
}

impl Status {
  fn selectable(self) -> bool {
    !matches!(self, Status::Sender | Status::NeedsAddress)
  }
}

impl LetterApp {
  /// The status of every entry in the open book.
  pub(super) fn statuses(&self) -> Vec<Status> {
    let Some(book) = &self.book else {
      return Vec::new();
    };
    let sender = return_address(book, &self.settings.layout).1;
    book
      .entries
      .iter()
      .enumerate()
      .map(|(i, entry)| match &entry.address {
        _ if Some(i) == sender => Status::Sender,
        None => Status::NeedsAddress,
        Some(address) => match self.history.printed_this_season(address, self.today) {
          Some(print) => Status::Printed(print.date),
          None => Status::Ready {
            last_printed: self.history.last_printed(address).map(|print| print.date),
          },
        },
      })
      .collect()
  }

  /// Selects everyone with an address who hasn't been printed this season.
  pub(super) fn select_unprinted(&mut self) {
    let statuses = self.statuses();
    self.selection = (0..statuses.len())
      .filter(|&i| matches!(statuses[i], Status::Ready { .. }))
      .collect();
  }

  fn select_rows(&mut self, ranges: &[RangeInclusive<usize>]) {
    let Some(book) = &self.book else {
      return;
    };
    let statuses = self.statuses();
    let in_range = |i: usize| ranges.iter().any(|range| range.contains(&book.entries[i].row));
    self.selection = (0..statuses.len())
      .filter(|&i| in_range(i) && statuses[i].selectable())
      .collect();
    let skipped = (0..statuses.len())
      .filter(|&i| in_range(i) && !statuses[i].selectable())
      .count();
    self.range_error = (skipped > 0).then(|| match skipped {
      1 => "1 row in that range has no address (or is the return address)".to_string(),
      n => format!("{n} rows in that range have no address (or are the return address)"),
    });
    self.focused = self.selection.first().copied().or(self.focused);
  }
}

/// Parses spreadsheet row numbers like "5-12, 20".
pub(super) fn parse_ranges(text: &str) -> Result<Vec<RangeInclusive<usize>>, String> {
  let number = |part: &str| {
    part
      .trim()
      .parse::<usize>()
      .map_err(|_| format!("\"{}\" isn't a row number or a range like 5-12", part.trim()))
  };
  text
    .replace(['–', '—'], "-")
    .split([',', ';'])
    .filter(|part| !part.trim().is_empty())
    .map(|part| match part.split_once('-') {
      Some((from, to)) => {
        let (from, to) = (number(from)?, number(to)?);
        Ok(from.min(to)..=from.max(to))
      },
      None => number(part).map(|row| row..=row),
    })
    .collect()
}

pub(super) fn show(app: &mut LetterApp, ui: &mut egui::Ui) {
  ui.add_space(6.0);
  let Some(book) = &app.book else {
    ui.vertical_centered(|ui| {
      ui.add_space(60.0);
      ui.label(RichText::new("No address book open").heading());
      ui.add_space(8.0);
      ui.label("Open a CSV with the columns Recipient Name, Street Address, City, State and Zip Code.");
      ui.label(RichText::new("The first complete row is used as your return address.").weak());
    });
    return;
  };
  let rows: Vec<(usize, String, String)> = book
    .entries
    .iter()
    .map(|entry| {
      let place = match &entry.address {
        Some(address) => format!("{}, {}", address.city, address.state),
        None => String::new(),
      };
      (entry.row, entry.name.clone(), place)
    })
    .collect();
  let statuses = app.statuses();
  let selectable = statuses.iter().filter(|status| status.selectable()).count();
  let printed = statuses
    .iter()
    .filter(|status| matches!(status, Status::Printed(_)))
    .count();

  ui.horizontal(|ui| {
    ui.strong(format!("{} of {selectable} selected", app.selection.len()));
    ui.label(RichText::new(format!("· {printed} printed this season")).weak());
  });
  ui.horizontal(|ui| {
    ui.label("Select");
    if ui
      .button("Unprinted")
      .on_hover_text("Everyone not printed yet this season")
      .clicked()
    {
      app.select_unprinted();
    }
    if ui.button("All").clicked() {
      app.selection = (0..statuses.len()).filter(|&i| statuses[i].selectable()).collect();
    }
    if ui.button("None").clicked() {
      app.selection.clear();
    }
  });
  ui.horizontal(|ui| {
    ui.label("Rows");
    let edit = ui.add(
      TextEdit::singleline(&mut app.range_text)
        .hint_text("e.g. 5-12, 20")
        .desired_width(140.0),
    );
    let entered = edit.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
    if ui.button("Select").clicked() || entered {
      match parse_ranges(&app.range_text) {
        Ok(ranges) => app.select_rows(&ranges),
        Err(e) => app.range_error = Some(e),
      }
    }
  });
  if let Some(error) = &app.range_error {
    ui.colored_label(ui.visuals().warn_fg_color, error);
  }
  ui.add_space(4.0);

  let mut toggled: Option<(usize, bool)> = None;
  let mut history_change: Option<(usize, bool)> = None;
  let shift = ui.input(|input| input.modifiers.shift);
  let weak = ui.visuals().weak_text_color();
  TableBuilder::new(ui)
    .striped(true)
    .sense(Sense::click())
    .cell_layout(Layout::left_to_right(Align::Center))
    .column(Column::exact(22.0))
    .column(Column::exact(34.0))
    .column(Column::remainder().at_least(90.0).clip(true))
    .column(Column::remainder().at_least(60.0).clip(true))
    .column(Column::exact(104.0))
    .header(20.0, |mut header| {
      header.col(|_| {});
      header.col(|ui| {
        ui.strong("Row");
      });
      header.col(|ui| {
        ui.strong("Name");
      });
      header.col(|ui| {
        ui.strong("Where");
      });
      header.col(|ui| {
        ui.strong("Status");
      });
    })
    .body(|body| {
      body.rows(22.0, rows.len(), |mut row| {
        let i = row.index();
        let (sheet_row, name, place) = &rows[i];
        let status = statuses[i];
        row.set_selected(app.focused == Some(i));
        row.col(|ui| {
          let mut checked = app.selection.contains(&i);
          let checkbox = ui.add_enabled(status.selectable(), egui::Checkbox::without_text(&mut checked));
          if checkbox.changed() {
            toggled = Some((i, checked));
          }
        });
        row.col(|ui| {
          ui.label(RichText::new(sheet_row.to_string()).color(weak));
        });
        row.col(|ui| {
          let text = RichText::new(name);
          ui.label(if status.selectable() { text } else { text.color(weak) });
        });
        row.col(|ui| {
          ui.label(place);
        });
        row.col(|ui| match status {
          Status::Sender => {
            ui.label(RichText::new("Return address").color(weak));
          },
          Status::NeedsAddress => {
            ui.label(RichText::new("Needs address").color(ui.visuals().warn_fg_color));
          },
          Status::Printed(date) => {
            let color = ui.visuals().selection.bg_fill;
            ui.label(RichText::new(format!("Printed {}", date.strftime("%b %-d"))).color(color));
          },
          Status::Ready { last_printed } => {
            let label = ui.label("Ready");
            if let Some(date) = last_printed {
              label.on_hover_text(format!("Last printed {}", date.strftime("%B %-d, %Y")));
            }
          },
        });
        let response = row.response();
        if response.clicked() {
          app.focused = Some(i);
        }
        if status.selectable() {
          response.context_menu(|ui| {
            if matches!(status, Status::Printed(_)) {
              if ui.button("Mark not printed").clicked() {
                history_change = Some((i, false));
              }
            } else if ui.button("Mark printed").clicked() {
              history_change = Some((i, true));
            }
          });
        }
      });
    });

  if let Some((i, checked)) = toggled {
    // Shift-click applies the same state to the whole range from the last box clicked.
    let range = match app.anchor {
      Some(anchor) if shift => anchor.min(i)..=anchor.max(i),
      _ => i..=i,
    };
    for j in range.filter(|&j| statuses[j].selectable()) {
      if checked {
        app.selection.insert(j);
      } else {
        app.selection.remove(&j);
      }
    }
    app.anchor = Some(i);
    app.focused = Some(i);
  }
  if let Some((i, printed)) = history_change {
    app.mark_printed(&[i], printed, "marked by hand");
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn row_ranges() {
    assert_eq!(parse_ranges("5-12, 20").unwrap(), vec![5..=12, 20..=20]);
    assert_eq!(parse_ranges(" 12 – 5 ;3,").unwrap(), vec![5..=12, 3..=3]);
    assert!(parse_ranges("5-x").unwrap_err().contains("\"x\""));
    assert!(parse_ranges("").unwrap().is_empty());
  }
}
