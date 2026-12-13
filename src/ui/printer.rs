//! Printing from the window: choosing a printer, how envelopes sit in it, test prints, and printing
//! the selected addresses a trayful at a time.

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use ab_glyph::FontArc;
use eframe::egui::{self, Color32, DragValue, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};

use super::LetterApp;
use crate::calibration::{self, MEASURE_AT_MM};
use crate::generate::{Progress, render_all};
use crate::layout::{EnvelopeSize, Layout, RectIn};
use crate::placement::{Align, Profile, full_page_pdf, placed_pdf};
use crate::printing::{Capabilities, CupsClient, JobOptions, JobState, JobStatus, Margins, PrinterInfo, PrinterState};
use crate::render::render_envelope;
use crate::settings::profile_key;

/// How often the selected printer's status is refreshed while nothing is printing.
const STATUS_EVERY: Duration = Duration::from_secs(4);
/// How often a running job is checked.
const JOB_EVERY: Duration = Duration::from_secs(1);
/// Test pages don't need the printer's full resolution.
const TEST_DPI: f32 = 300.0;

/// A printer's status and what it can do.
type PrinterDetails = (PrinterInfo, Capabilities);

/// A result coming back from a worker thread.
struct Pending<T>(Receiver<Result<T, String>>);

impl<T: Send + 'static> Pending<T> {
  fn spawn(ctx: &egui::Context, work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Self {
    let (sender, receiver) = mpsc::channel();
    let ctx = ctx.clone();
    thread::spawn(move || {
      sender.send(work()).ok();
      ctx.request_repaint();
    });
    Self(receiver)
  }

  fn poll(&self) -> Option<Result<T, String>> {
    match self.0.try_recv() {
      Ok(result) => Some(result),
      Err(TryRecvError::Empty) => None,
      Err(TryRecvError::Disconnected) => Some(Err("The background task stopped unexpectedly".to_string())),
    }
  }
}

struct NoProgress;

impl Progress for NoProgress {
  fn started(&self, _total: u32) {}
  fn letter_drawn(&self, _done: u32) {}
  fn saving(&self) {}
}

pub(super) struct Printing {
  client: CupsClient,
  printers: Option<Result<Vec<PrinterInfo>, String>>,
  printers_pending: Option<Pending<Vec<PrinterInfo>>>,
  /// The selected printer's status and abilities, by queue name.
  details: Option<(String, Result<PrinterDetails, String>)>,
  details_pending: Option<(String, Pending<PrinterDetails>)>,
  details_at: Option<Instant>,
  test_job: Option<Pending<i32>>,
  test_message: Option<Result<String, String>>,
  measured_left_mm: f32,
  measured_top_mm: f32,
  pub(super) session: Option<Session>,
}

impl Default for Printing {
  fn default() -> Self {
    Self {
      client: CupsClient::local(),
      printers: None,
      printers_pending: None,
      details: None,
      details_pending: None,
      details_at: None,
      test_job: None,
      test_message: None,
      measured_left_mm: MEASURE_AT_MM,
      measured_top_mm: MEASURE_AT_MM,
      session: None,
    }
  }
}

impl Printing {
  fn refresh_printers(&mut self, ctx: &egui::Context) {
    let client = self.client.clone();
    self.printers_pending = Some(Pending::spawn(ctx, move || client.printers()));
  }

  fn printer_uri(&self, name: &str) -> String {
    self
      .printers
      .as_ref()
      .and_then(|list| list.as_ref().ok())
      .and_then(|list| list.iter().find(|printer| printer.name == name))
      .map(|printer| printer.uri.clone())
      .unwrap_or_else(|| format!("ipp://localhost:631/printers/{name}"))
  }

  fn details_for(&self, name: &str) -> Option<&PrinterDetails> {
    match &self.details {
      Some((for_name, Ok(details))) if for_name == name => Some(details),
      _ => None,
    }
  }
}

/// The profile to start from for a printer that hasn't been set up for this envelope size: the
/// envelope's exact size if the printer takes custom sizes or lists it, otherwise Letter with the
/// envelope against one edge.
pub(super) fn default_profile(caps: &Capabilities, envelope: &EnvelopeSize) -> Profile {
  let exact = Profile::exact(envelope);
  let (width, height) = (exact.page_width_hmm, exact.page_height_hmm);
  let near = |a: i32, b: i32| (a - b).abs() <= 100;
  let fits = caps.custom.is_some_and(|range| {
    (range.min_width_hmm..=range.max_width_hmm).contains(&width)
      && (range.min_height_hmm..=range.max_height_hmm).contains(&height)
  });
  let listed = caps
    .media
    .iter()
    .find(|media| near(media.width_hmm, width) && near(media.height_hmm, height));
  let mut profile = if fits {
    exact
  } else if let Some(media) = listed {
    Profile {
      page_width_hmm: media.width_hmm,
      page_height_hmm: media.height_hmm,
      media_keyword: media.keyword.clone(),
      ..exact
    }
  } else {
    let letter = caps
      .media
      .iter()
      .find(|media| media.keyword.as_deref().is_some_and(|k| k.starts_with("na_letter")));
    match letter.or(caps.default_media.as_ref()).or(caps.media.first()) {
      Some(page) => Profile {
        page_width_hmm: page.width_hmm,
        page_height_hmm: page.height_hmm,
        media_keyword: page.keyword.clone(),
        ..Profile::default()
      },
      None => Profile::default(),
    }
  };
  profile.loading_note = profile.suggested_loading_note(envelope);
  profile
}

/// The margins the printer can't print in on a page of this size. For a size it doesn't list (a custom
/// size), printers report no margins or zeros, which plain stock can't really have, so this takes the
/// widest margins among the sizes it does list.
pub(super) fn page_margins(caps: &Capabilities, width_hmm: i32, height_hmm: i32) -> Margins {
  let near = |a: i32, b: i32| (a - b).abs() <= 100;
  match caps
    .media
    .iter()
    .find(|media| near(media.width_hmm, width_hmm) && near(media.height_hmm, height_hmm))
  {
    Some(media) => media.margins_hmm,
    None => caps.media.iter().fold(Margins::default(), |widest, media| Margins {
      top: widest.top.max(media.margins_hmm.top),
      right: widest.right.max(media.margins_hmm.right),
      bottom: widest.bottom.max(media.margins_hmm.bottom),
      left: widest.left.max(media.margins_hmm.left),
    }),
  }
}

/// "Letter · 8.5 × 11 in" from a PWG media keyword and size.
fn media_label(keyword: Option<&str>, width_hmm: i32, height_hmm: i32) -> String {
  let metric = keyword.is_some_and(|k| !k.starts_with("na_") && !k.starts_with("oe_"));
  let number = |value: f32| {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
  };
  let size = if metric {
    format!(
      "{} × {} mm",
      number(width_hmm as f32 / 100.0),
      number(height_hmm as f32 / 100.0)
    )
  } else {
    format!(
      "{} × {} in",
      number(width_hmm as f32 / 2540.0),
      number(height_hmm as f32 / 2540.0)
    )
  };
  let name = keyword
    .and_then(|k| k.split('_').nth(1))
    .map(|name| name.split('.').next().unwrap_or(name))
    .filter(|name| !name.is_empty() && !name.chars().next().is_some_and(|c| c.is_ascii_digit()));
  match name {
    Some(name) => {
      let mut chars = name.chars();
      let first = chars.next().map(|c| c.to_ascii_uppercase()).unwrap_or_default();
      format!("{first}{} · {size}", chars.as_str())
    },
    None => size,
  }
}

/// A printer state reason in plain words, or `None` for ones not worth showing.
fn describe_reason(reason: &str) -> Option<String> {
  let base = ["-error", "-warning", "-report"]
    .iter()
    .find_map(|suffix| reason.strip_suffix(suffix))
    .unwrap_or(reason);
  let text = match base {
    "none" | "cups-waiting-for-job-completed" | "cups-insecure-filter" => return None,
    "media-empty" | "media-needed" | "input-tray-missing" => "Out of paper: load envelopes",
    "media-jam" => "Paper jam",
    "offline" | "connecting-to-device" | "shutdown" | "timed-out" => "Not connected: is it plugged in and on?",
    "paused" | "moving-to-paused" => "The queue is paused: resume it in your printer settings",
    "door-open" | "cover-open" => "A cover is open",
    "marker-supply-low" | "toner-low" => "Ink is low",
    "marker-supply-empty" | "toner-empty" => "Out of ink",
    "cups-missing-filter" => "CUPS can't convert jobs for this printer (a filter is missing)",
    other => return Some(other.replace('-', " ")),
  };
  Some(text.to_string())
}

/// A one-line summary of a printer's state, and whether it needs attention.
fn printer_summary(info: &PrinterInfo) -> (String, bool) {
  let mut parts: Vec<String> = info.reasons.iter().filter_map(|r| describe_reason(r)).collect();
  let state = match info.state {
    PrinterState::Idle => "Ready",
    PrinterState::Processing => "Printing",
    PrinterState::Stopped => "Stopped",
  };
  let message = info.message.trim();
  if !message.is_empty() && !parts.iter().any(|part| part.eq_ignore_ascii_case(message)) {
    parts.push(message.to_string());
  }
  if !info.accepting {
    parts.push("not accepting jobs".to_string());
  }
  let trouble = info.state == PrinterState::Stopped || !parts.is_empty();
  let summary = std::iter::once(state.to_string())
    .chain(parts)
    .collect::<Vec<_>>()
    .join(" · ");
  (summary, trouble)
}

impl LetterApp {
  /// Keeps the printer list and the selected printer's status fresh, and runs any print job.
  pub(super) fn printing_tick(&mut self, ctx: &egui::Context) {
    let printing = &mut self.printing;
    if printing.printers.is_none() && printing.printers_pending.is_none() {
      printing.refresh_printers(ctx);
    }
    if let Some(result) = printing.printers_pending.as_ref().and_then(Pending::poll) {
      printing.printers_pending = None;
      if let Ok(list) = &result {
        let known = |name: &String| list.iter().any(|printer| &printer.name == name);
        if !self.settings.printer.as_ref().is_some_and(known) {
          self.settings.printer = list.first().map(|printer| printer.name.clone());
        }
      }
      printing.printers = Some(result);
    }

    if let Some(name) = self.settings.printer.clone() {
      let stale = printing.details.as_ref().is_none_or(|(for_name, _)| *for_name != name)
        || printing.details_at.is_none_or(|at| at.elapsed() >= STATUS_EVERY);
      // While a job runs, the run polls the printer itself.
      if stale && printing.details_pending.is_none() && printing.session.is_none() {
        let (client, uri) = (printing.client.clone(), printing.printer_uri(&name));
        printing.details_pending = Some((name.clone(), Pending::spawn(ctx, move || client.printer(&uri))));
      }
      ctx.request_repaint_after(STATUS_EVERY);
    }
    if let Some((name, pending)) = &printing.details_pending
      && let Some(result) = pending.poll()
    {
      printing.details = Some((name.clone(), result));
      printing.details_at = Some(Instant::now());
      printing.details_pending = None;
      ctx.request_repaint_after(STATUS_EVERY);
    }

    if let Some(result) = printing.test_job.as_ref().and_then(Pending::poll) {
      printing.test_job = None;
      printing.test_message = Some(result.map(|job| format!("Sent the test page (job {job})")));
    }

    let finished = match &mut printing.session {
      Some(session) => session
        .tick(ctx)
        .into_iter()
        .map(|batch| (batch, session.printer.clone()))
        .collect(),
      None => Vec::new(),
    };
    for (batch, printer) in finished {
      self.mark_printed(&batch, true, &printer);
    }
  }

  fn selected_capabilities(&self) -> Option<&Capabilities> {
    let name = self.settings.printer.as_ref()?;
    self.printing.details_for(name).map(|(_, caps)| caps)
  }

  /// The selected printer's profile for this envelope size, if it's known what the printer can do.
  pub(super) fn profile(&self) -> Option<Profile> {
    let name = self.settings.printer.as_ref()?;
    let envelope = &self.settings.layout.envelope;
    match self.settings.profiles.get(&profile_key(name, envelope)) {
      Some(profile) => Some(profile.clone()),
      None => Some(default_profile(self.selected_capabilities()?, envelope)),
    }
  }

  fn profile_mut(&mut self) -> Option<&mut Profile> {
    let name = self.settings.printer.clone()?;
    let envelope = self.settings.layout.envelope.clone();
    let default = default_profile(self.selected_capabilities()?, &envelope);
    Some(
      self
        .settings
        .profiles
        .entry(profile_key(&name, &envelope))
        .or_insert(default),
    )
  }

  /// The part of the envelope the selected printer can reach, from its paper margins.
  pub(super) fn printable_area(&self) -> Option<RectIn> {
    let profile = self.profile()?;
    let caps = self.selected_capabilities()?;
    let margins = page_margins(caps, profile.page_width_hmm, profile.page_height_hmm);
    let inches = |hmm: i32| hmm as f32 / 2540.0;
    let margins = [margins.top, margins.right, margins.bottom, margins.left].map(inches);
    profile.printable_on_envelope(&self.settings.layout.envelope, margins)
  }

  /// Resolution to print at: the printer's best, up to 600 dpi.
  fn print_dpi(&self) -> f32 {
    self
      .selected_capabilities()
      .and_then(|caps| caps.resolutions_dpi.iter().copied().filter(|&dpi| dpi <= 600).max())
      .map_or(300.0, |dpi| dpi as f32)
  }

  fn send_test(&mut self, ctx: &egui::Context, on_envelope: bool) {
    let (Some(name), Some(profile)) = (self.settings.printer.clone(), self.profile()) else {
      return;
    };
    let uri = self.printing.printer_uri(&name);
    let client = self.printing.client.clone();
    let layout = self.settings.layout.clone();
    let font = self.font.clone();
    let (sender, recipient, _) = self.preview_lines();
    self.printing.test_message = None;
    self.printing.test_job = Some(Pending::spawn(ctx, move || {
      let envelope = &layout.envelope;
      let (pdf, title) = if on_envelope {
        let art = calibration::envelope_test(envelope, &font, TEST_DPI);
        (
          placed_pdf(vec![art], &profile, envelope),
          "lettergen: envelope measuring test",
        )
      } else {
        let art = render_envelope(&layout, &font, sender.as_deref(), &recipient, TEST_DPI).bitmap;
        let page = calibration::plain_paper_test(&profile, envelope, &art, &font, TEST_DPI);
        (full_page_pdf(vec![page], &profile), "lettergen: plain paper test")
      };
      client.print_pdf(&uri, pdf, &job_options(&profile, title.to_string()))
    }));
  }

  /// Starts printing the selected addresses.
  pub(super) fn start_printing(&mut self) {
    let (Some(name), Some(profile)) = (self.settings.printer.clone(), self.profile()) else {
      return;
    };
    let (sender, _) = self.selected_lines();
    let Some(book) = &self.book else {
      return;
    };
    let layout = &self.settings.layout;
    let sender_entry = crate::generate::return_address(book, layout).1;
    let queue: VecDeque<(usize, Vec<String>)> = self
      .selection
      .iter()
      .filter(|&&i| Some(i) != sender_entry)
      .filter_map(|&i| Some((i, book.entries.get(i)?.address.as_ref()?.lines(layout.line_style()))))
      .collect();
    if queue.is_empty() {
      return;
    }
    self.printing.session = Some(Session::new(SessionSetup {
      client: self.printing.client.clone(),
      uri: self.printing.printer_uri(&name),
      printer: name,
      profile,
      layout: layout.clone(),
      font: self.font.clone(),
      sender,
      dpi: self.print_dpi(),
      queue,
    }));
  }

  /// The main print button, for the bottom bar.
  pub(super) fn print_button(&mut self, ui: &mut egui::Ui, count: usize) {
    let printer = self.settings.printer.clone();
    let ready = printer.is_some() && self.profile().is_some();
    let label = match &printer {
      Some(name) => format!("Print {count} on {name}"),
      None => "Print".to_string(),
    };
    let button = egui::Button::new(RichText::new(label).strong()).min_size(Vec2::new(0.0, 28.0));
    let response = ui.add_enabled(ready && count > 0 && self.printing.session.is_none(), button);
    let response = if printer.is_none() {
      response.on_disabled_hover_text("No printer found: is CUPS running?")
    } else {
      response.on_hover_text("Prints a trayful at a time and records who's done")
    };
    if response.clicked() {
      self.start_printing();
    }
  }
}

fn job_options(profile: &Profile, title: String) -> JobOptions {
  JobOptions {
    title,
    width_hmm: profile.page_width_hmm,
    height_hmm: profile.page_height_hmm,
    media_source: profile.media_source.clone(),
    media_type: profile.media_type.clone(),
  }
}

/// The Printer tab: which printer, how envelopes sit in it, and lining them up.
pub(super) fn show_panel(app: &mut LetterApp, ui: &mut egui::Ui) {
  egui::ScrollArea::vertical().show(ui, |ui| {
    ui.add_space(6.0);
    printer_choice(app, ui);
    if app.settings.printer.is_none() {
      return;
    }
    let caps = app.selected_capabilities().cloned();
    let envelope = app.settings.layout.envelope.clone();
    let Some(caps) = caps else {
      if let Some((_, Err(error))) = &app.printing.details {
        ui.colored_label(ui.visuals().error_fg_color, error);
      } else {
        ui.horizontal(|ui| {
          ui.spinner();
          ui.label("Asking the printer what it can do…");
        });
      }
      return;
    };
    let Some(profile) = app.profile_mut() else {
      return;
    };
    paper_and_position(profile, &caps, &envelope, ui);
    calibrate(app, ui);
    ui.add_space(6.0);
  });
}

fn section(ui: &mut egui::Ui, title: &str) {
  ui.add_space(10.0);
  ui.label(RichText::new(title).strong());
  ui.separator();
}

fn printer_choice(app: &mut LetterApp, ui: &mut egui::Ui) {
  let names: Vec<(String, String)> = match &app.printing.printers {
    Some(Ok(list)) => list
      .iter()
      .map(|printer| {
        let label = if printer.info.is_empty() || printer.info == printer.name {
          printer.name.clone()
        } else {
          format!("{} ({})", printer.name, printer.info)
        };
        (printer.name.clone(), label)
      })
      .collect(),
    _ => Vec::new(),
  };
  ui.horizontal(|ui| {
    let selected = app.settings.printer.clone().unwrap_or_else(|| "None".to_string());
    egui::ComboBox::from_id_salt("printer")
      .width((ui.available_width() - 80.0).clamp(120.0, 260.0))
      .selected_text(selected)
      .show_ui(ui, |ui| {
        for (name, label) in &names {
          let chosen = app.settings.printer.as_ref() == Some(name);
          if ui.selectable_label(chosen, label).clicked() {
            app.settings.printer = Some(name.clone());
          }
        }
      });
    let busy = app.printing.printers_pending.is_some();
    if ui.add_enabled(!busy, egui::Button::new("Refresh")).clicked() {
      app.printing.refresh_printers(ui.ctx());
      app.printing.details_at = None;
    }
  });
  match &app.printing.printers {
    Some(Err(error)) => {
      ui.colored_label(ui.visuals().error_fg_color, error);
    },
    Some(Ok(list)) if list.is_empty() => {
      ui.label("CUPS has no printers. Add one in your system's printer settings.");
    },
    _ => {},
  }
  if let Some(name) = &app.settings.printer
    && let Some((info, _)) = app.printing.details_for(name)
  {
    let (summary, trouble) = printer_summary(info);
    let color = if trouble {
      ui.visuals().warn_fg_color
    } else {
      ui.visuals().weak_text_color()
    };
    ui.colored_label(color, summary);
  }
}

fn paper_and_position(profile: &mut Profile, caps: &Capabilities, envelope: &EnvelopeSize, ui: &mut egui::Ui) {
  section(ui, "Paper and position");
  let exact = Profile::exact(envelope);
  let custom_fits = caps.custom.is_some_and(|range| {
    (range.min_width_hmm..=range.max_width_hmm).contains(&exact.page_width_hmm)
      && (range.min_height_hmm..=range.max_height_hmm).contains(&exact.page_height_hmm)
  });
  let current = media_label(
    profile.media_keyword.as_deref(),
    profile.page_width_hmm,
    profile.page_height_hmm,
  );
  egui::Grid::new("paper grid")
    .num_columns(2)
    .spacing([8.0, 6.0])
    .show(ui, |ui| {
      ui.label("Paper");
      egui::ComboBox::from_id_salt("paper")
        .width((ui.available_width()).clamp(120.0, 240.0))
        .selected_text(if profile.media_keyword.is_none() {
          format!("Envelope size · {current}")
        } else {
          current
        })
        .show_ui(ui, |ui| {
          if custom_fits {
            let chosen = profile.media_keyword.is_none()
              && profile.page_width_hmm == exact.page_width_hmm
              && profile.page_height_hmm == exact.page_height_hmm;
            let label = format!(
              "Envelope size · {}",
              media_label(None, exact.page_width_hmm, exact.page_height_hmm)
            );
            if ui.selectable_label(chosen, label).clicked() {
              profile.page_width_hmm = exact.page_width_hmm;
              profile.page_height_hmm = exact.page_height_hmm;
              profile.media_keyword = None;
              profile.align = Align::Center;
            }
          }
          for media in &caps.media {
            let chosen = profile.media_keyword == media.keyword
              && profile.page_width_hmm == media.width_hmm
              && profile.page_height_hmm == media.height_hmm;
            let label = media_label(media.keyword.as_deref(), media.width_hmm, media.height_hmm);
            if ui.selectable_label(chosen, label).clicked() {
              profile.page_width_hmm = media.width_hmm;
              profile.page_height_hmm = media.height_hmm;
              profile.media_keyword = media.keyword.clone();
            }
          }
        });
      ui.end_row();

      ui.label("Turned");
      let turns = [
        "Not turned",
        "Quarter turn clockwise",
        "Upside down",
        "Quarter turn anticlockwise",
      ];
      egui::ComboBox::from_id_salt("turned")
        .width((ui.available_width()).clamp(120.0, 240.0))
        .selected_text(turns[usize::from(profile.quarter_turns % 4)])
        .show_ui(ui, |ui| {
          for (i, label) in turns.iter().enumerate() {
            ui.selectable_value(&mut profile.quarter_turns, i as u8, *label);
          }
        });
      ui.end_row();

      ui.label("Page side");
      ui.horizontal(|ui| {
        ui.selectable_value(&mut profile.align, Align::Left, "Left");
        ui.selectable_value(&mut profile.align, Align::Center, "Centre");
        ui.selectable_value(&mut profile.align, Align::Right, "Right");
      });
      ui.end_row();

      ui.label("Nudge");
      ui.horizontal(|ui| {
        ui.add(
          DragValue::new(&mut profile.offset_x_mm)
            .speed(0.1)
            .range(-50.0..=50.0)
            .fixed_decimals(1)
            .suffix(" mm right"),
        );
        ui.add(
          DragValue::new(&mut profile.offset_y_mm)
            .speed(0.1)
            .range(-50.0..=50.0)
            .fixed_decimals(1)
            .suffix(" mm down"),
        );
      })
      .response
      .on_hover_text("Moves the print on the page: right and down");
      ui.end_row();

      ui.label("Per load");
      ui.add(
        DragValue::new(&mut profile.batch_size)
          .range(1..=50)
          .suffix(" envelopes"),
      );
      ui.end_row();
    });

  ui.add_space(6.0);
  diagram(profile, envelope, ui);
  if profile.overhangs(envelope) {
    ui.colored_label(ui.visuals().warn_fg_color, "The envelope hangs off this paper size");
  }

  ui.add_space(6.0);
  ui.horizontal(|ui| {
    ui.label("How to load");
    if ui
      .small_button("Suggest")
      .on_hover_text("Describe this position for a rear tray")
      .clicked()
    {
      profile.loading_note = profile.suggested_loading_note(envelope);
    }
  });
  ui.add(
    egui::TextEdit::multiline(&mut profile.loading_note)
      .desired_rows(2)
      .desired_width(f32::INFINITY)
      .hint_text("Shown before each batch"),
  );
}

/// A small picture of the page: where the envelope sits and which corner gets the return address.
fn diagram(profile: &Profile, envelope: &EnvelopeSize, ui: &mut egui::Ui) {
  let (page_width, page_height) = profile.page_in();
  let height = 150.0;
  let scale = height / page_height.max(1.0);
  let (response, painter) = ui.allocate_painter(Vec2::new(ui.available_width(), height + 18.0), Sense::hover());
  let page = Rect::from_min_size(
    Pos2::new(
      response.rect.center().x - page_width * scale / 2.0,
      response.rect.top() + 16.0,
    ),
    Vec2::new(page_width, page_height) * scale,
  );
  let visuals = ui.visuals();
  painter.rect_filled(page, 1.0, Color32::from_gray(235));
  painter.rect_stroke(
    page,
    1.0,
    Stroke::new(1.0, Color32::from_gray(120)),
    StrokeKind::Outside,
  );
  let (x, y) = profile.origin_in(envelope);
  let (width, height_in) = profile.placed_size_in(envelope);
  let footprint = Rect::from_min_size(page.min + Vec2::new(x, y) * scale, Vec2::new(width, height_in) * scale);
  let accent = visuals.selection.bg_fill;
  painter.rect_filled(footprint, 1.0, accent.gamma_multiply(0.35));
  painter.rect_stroke(footprint, 1.0, Stroke::new(1.5, accent), StrokeKind::Inside);
  let (cx, cy) = profile.to_page(envelope, (0.25, 0.25));
  painter.circle_filled(
    page.min + Vec2::new(cx, cy) * scale,
    3.5,
    Color32::from_rgb(200, 40, 40),
  );
  painter.text(
    Pos2::new(page.center().x, response.rect.top()),
    egui::Align2::CENTER_TOP,
    "top edge feeds in first",
    egui::FontId::proportional(11.0),
    visuals.weak_text_color(),
  );
  response.on_hover_text("The page as the printer sees it. The red dot is the return-address corner.");
}

fn calibrate(app: &mut LetterApp, ui: &mut egui::Ui) {
  section(ui, "Line up");
  let sending = app.printing.test_job.is_some();
  ui.label("1. Check the turn and side on plain paper.");
  ui.horizontal(|ui| {
    if ui
      .add_enabled(!sending, egui::Button::new("Print plain-paper test"))
      .clicked()
    {
      app.send_test(ui.ctx(), false);
    }
  });
  ui.label(
    RichText::new(
      "Lay an envelope on the printout as you'd load it and hold both up to a light: it should cover the \
       dashed outline, with the bracket in the return-address corner. If not, change Turned or Page side.",
    )
    .weak(),
  );
  ui.add_space(6.0);
  ui.label("2. Measure on one envelope.");
  if ui
    .add_enabled(!sending, egui::Button::new("Print on one envelope"))
    .clicked()
  {
    app.send_test(ui.ctx(), true);
  }
  egui::Grid::new("measure grid")
    .num_columns(2)
    .spacing([8.0, 6.0])
    .show(ui, |ui| {
      ui.label("Left edge to line");
      ui.add(
        DragValue::new(&mut app.printing.measured_left_mm)
          .speed(0.1)
          .range(0.0..=100.0)
          .fixed_decimals(1)
          .suffix(" mm"),
      );
      ui.end_row();
      ui.label("Top edge to line");
      ui.add(
        DragValue::new(&mut app.printing.measured_top_mm)
          .speed(0.1)
          .range(0.0..=100.0)
          .fixed_decimals(1)
          .suffix(" mm"),
      );
      ui.end_row();
    });
  let (left, top) = (app.printing.measured_left_mm, app.printing.measured_top_mm);
  let changed = (left - MEASURE_AT_MM).abs() > 0.05 || (top - MEASURE_AT_MM).abs() > 0.05;
  ui.horizontal(|ui| {
    if ui.add_enabled(changed, egui::Button::new("Apply correction")).clicked()
      && let Some(profile) = app.profile_mut()
    {
      profile.nudge_on_envelope(MEASURE_AT_MM - left, MEASURE_AT_MM - top);
      app.printing.measured_left_mm = MEASURE_AT_MM;
      app.printing.measured_top_mm = MEASURE_AT_MM;
    }
    if ui
      .button("Reset position")
      .on_hover_text("Back to this printer's starting position")
      .clicked()
      && let Some(caps) = app.selected_capabilities().cloned()
      && let Some(name) = app.settings.printer.clone()
    {
      let envelope = app.settings.layout.envelope.clone();
      app
        .settings
        .profiles
        .insert(profile_key(&name, &envelope), default_profile(&caps, &envelope));
    }
  });
  ui.label(RichText::new(format!("Both lines should be {MEASURE_AT_MM:.1} mm in.")).weak());
  ui.add_space(6.0);
  ui.label("3. Print one real envelope from the list to check.");
  if sending {
    ui.horizontal(|ui| {
      ui.spinner();
      ui.label("Sending the test page…");
    });
  }
  match &app.printing.test_message {
    Some(Ok(message)) => {
      ui.label(message);
    },
    Some(Err(error)) => {
      ui.colored_label(ui.visuals().error_fg_color, error);
    },
    None => {},
  }
}

/// What a print run needs, captured when it starts so later edits don't change it midway.
pub(super) struct SessionSetup {
  client: CupsClient,
  printer: String,
  uri: String,
  profile: Profile,
  layout: Layout,
  font: FontArc,
  sender: Option<Vec<String>>,
  dpi: f32,
  queue: VecDeque<(usize, Vec<String>)>,
}

enum Stage {
  /// Waiting for the user to load the batch.
  Load,
  Sending(Pending<i32>),
  Printing {
    job: i32,
    status: Option<JobStatus>,
    printer: Option<Box<PrinterInfo>>,
    error: Option<String>,
    poll: Option<Pending<(JobStatus, Option<PrinterInfo>)>>,
    polled_at: Instant,
    cancel: Option<Pending<()>>,
  },
  Failed(String),
  Finished,
}

/// Printing the selection a trayful at a time.
pub(super) struct Session {
  setup: SessionSetup,
  pub(super) printer: String,
  batch: Vec<(usize, Vec<String>)>,
  last_batch: Vec<(usize, Vec<String>)>,
  printed: usize,
  total: usize,
  stage: Stage,
}

pub(super) enum SessionEnd {
  Close,
}

impl Session {
  fn new(setup: SessionSetup) -> Self {
    let total = setup.queue.len();
    let mut session = Self {
      printer: setup.printer.clone(),
      setup,
      batch: Vec::new(),
      last_batch: Vec::new(),
      printed: 0,
      total,
      stage: Stage::Load,
    };
    session.next_batch();
    session
  }

  fn next_batch(&mut self) {
    let size = self.setup.profile.batch_size.max(1) as usize;
    let take = size.min(self.setup.queue.len());
    self.batch = self.setup.queue.drain(..take).collect();
    self.stage = if self.batch.is_empty() {
      Stage::Finished
    } else {
      Stage::Load
    };
  }

  fn send(&mut self, ctx: &egui::Context) {
    let setup = &self.setup;
    let (client, uri, profile, layout, font) = (
      setup.client.clone(),
      setup.uri.clone(),
      setup.profile.clone(),
      setup.layout.clone(),
      setup.font.clone(),
    );
    let (sender, dpi) = (setup.sender.clone(), setup.dpi);
    let lines: Vec<Vec<String>> = self.batch.iter().map(|(_, lines)| lines.clone()).collect();
    let first = self.printed + 1;
    let title = format!(
      "lettergen: envelopes {first}-{} of {}",
      first + lines.len() - 1,
      self.total
    );
    self.stage = Stage::Sending(Pending::spawn(ctx, move || {
      let envelopes = render_all(&layout, &font, sender.as_deref(), &lines, dpi, &NoProgress);
      let pdf = placed_pdf(envelopes, &profile, &layout.envelope);
      client.print_pdf(&uri, pdf, &job_options(&profile, title))
    }));
  }

  /// Advances the run; returns entries whose envelopes just finished printing.
  fn tick(&mut self, ctx: &egui::Context) -> Vec<Vec<usize>> {
    let mut printed = Vec::new();
    match &mut self.stage {
      Stage::Sending(pending) => match pending.poll() {
        Some(Ok(job)) => {
          self.stage = Stage::Printing {
            job,
            status: None,
            printer: None,
            error: None,
            poll: None,
            polled_at: Instant::now() - JOB_EVERY,
            cancel: None,
          };
        },
        Some(Err(error)) => self.stage = Stage::Failed(error),
        None => {},
      },
      Stage::Printing {
        job,
        status,
        printer,
        error,
        poll,
        polled_at,
        cancel,
      } => {
        if let Some(Err(cancel_error)) = cancel.as_ref().and_then(Pending::poll) {
          *error = Some(cancel_error);
          *cancel = None;
        }
        match poll.as_ref().and_then(Pending::poll) {
          Some(Ok((job_status, printer_info))) => {
            *poll = None;
            *error = None;
            *printer = printer_info.map(Box::new);
            *status = Some(job_status);
          },
          Some(Err(poll_error)) => {
            *poll = None;
            *error = Some(poll_error);
          },
          None => {},
        }
        if poll.is_none() && polled_at.elapsed() >= JOB_EVERY {
          let (client, uri, job) = (self.setup.client.clone(), self.setup.uri.clone(), *job);
          *poll = Some(Pending::spawn(ctx, move || {
            let status = client.job(&uri, job)?;
            Ok((status, client.printer(&uri).ok().map(|(info, _)| info)))
          }));
          *polled_at = Instant::now();
        }
        ctx.request_repaint_after(JOB_EVERY);
        let finished = status.as_ref().filter(|status| status.state.is_finished()).cloned();
        if let Some(status) = finished {
          if status.state == JobState::Completed {
            printed.push(self.batch.iter().map(|(entry, _)| *entry).collect());
            self.printed += self.batch.len();
            self.last_batch = std::mem::take(&mut self.batch);
            self.next_batch();
          } else {
            let reasons: Vec<String> = status.reasons.iter().filter_map(|r| describe_reason(r)).collect();
            let detail = [status.message.clone(), reasons.join(", ")]
              .into_iter()
              .filter(|text| !text.is_empty())
              .collect::<Vec<_>>()
              .join(": ");
            let what = if status.state == JobState::Canceled {
              "was cancelled"
            } else {
              "stopped"
            };
            self.stage = Stage::Failed(if detail.is_empty() {
              format!("The job {what}. These envelopes weren't marked as printed.")
            } else {
              format!("The job {what} ({detail}). These envelopes weren't marked as printed.")
            });
          }
        }
      },
      Stage::Load | Stage::Failed(_) | Stage::Finished => {},
    }
    printed
  }

  /// The run's window. Returns `Some` when it should close.
  pub(super) fn show(&mut self, ui: &mut egui::Ui) -> Option<SessionEnd> {
    let mut end = None;
    ui.set_width(440.0);
    let n = self.batch.len();
    let plural = |n: usize| if n == 1 { "envelope" } else { "envelopes" };
    ui.horizontal(|ui| {
      ui.heading(format!("Printing on {}", self.printer));
      ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.label(RichText::new(format!("{} of {} done", self.printed, self.total)).weak());
      });
    });
    ui.add(egui::ProgressBar::new(self.printed as f32 / self.total.max(1) as f32));
    ui.add_space(8.0);
    let ctx = ui.ctx().clone();
    match &mut self.stage {
      Stage::Load => {
        ui.label(RichText::new(format!("Load {n} {}", plural(n))).strong().size(18.0));
        let note = if self.setup.profile.loading_note.trim().is_empty() {
          self.setup.profile.suggested_loading_note(&self.setup.layout.envelope)
        } else {
          self.setup.profile.loading_note.clone()
        };
        ui.label(note);
        ui.add_space(4.0);
        let names: Vec<&str> = self
          .batch
          .iter()
          .filter_map(|(_, lines)| lines.first().map(String::as_str))
          .collect();
        ui.label(RichText::new(format!("In order: {}", names.join(", "))).weak());
        ui.add_space(8.0);
        ui.horizontal(|ui| {
          if ui.button(RichText::new(format!("Print {n}")).strong()).clicked() {
            self.send(&ctx);
          }
          if !self.last_batch.is_empty()
            && ui
              .button(format!("Reprint last {}", self.last_batch.len()))
              .on_hover_text("For envelopes that jammed or smudged")
              .clicked()
          {
            for item in std::mem::take(&mut self.batch).into_iter().rev() {
              self.setup.queue.push_front(item);
            }
            self.batch = self.last_batch.clone();
          }
          if ui.button("Stop").clicked() {
            end = Some(SessionEnd::Close);
          }
        });
      },
      Stage::Sending(_) => {
        ui.horizontal(|ui| {
          ui.spinner();
          ui.label(format!("Preparing and sending {n} {}…", plural(n)));
        });
      },
      Stage::Printing {
        job,
        status,
        printer,
        error,
        cancel,
        ..
      } => {
        ui.horizontal(|ui| {
          ui.spinner();
          let state = status
            .as_ref()
            .map_or("Sent".to_string(), |status| status.state.to_string());
          ui.label(format!("Printing {n} {} · job {job} · {state}", plural(n)));
        });
        let mut troubles: Vec<String> = Vec::new();
        if let Some(info) = printer {
          let (summary, trouble) = printer_summary(info);
          if trouble {
            troubles.push(summary);
          }
        }
        if let Some(status) = status
          && !status.message.trim().is_empty()
        {
          troubles.push(status.message.trim().to_string());
        }
        for trouble in troubles {
          ui.colored_label(ui.visuals().warn_fg_color, trouble);
        }
        if let Some(error) = error {
          ui.colored_label(ui.visuals().error_fg_color, error.as_str());
        }
        ui.add_space(8.0);
        let cancelling = cancel.is_some();
        if ui.add_enabled(!cancelling, egui::Button::new("Cancel job")).clicked() {
          let (client, uri, job) = (self.setup.client.clone(), self.setup.uri.clone(), *job);
          *cancel = Some(Pending::spawn(&ctx, move || client.cancel(&uri, job)));
        }
      },
      Stage::Failed(error) => {
        ui.colored_label(ui.visuals().error_fg_color, error.as_str());
        ui.add_space(8.0);
        ui.horizontal(|ui| {
          if ui.button(format!("Try these {n} again")).clicked() {
            self.stage = Stage::Load;
          }
          if ui.button("Stop").clicked() {
            end = Some(SessionEnd::Close);
          }
        });
      },
      Stage::Finished => {
        ui.label(
          RichText::new(format!("Printed {} {}.", self.printed, plural(self.printed)))
            .strong()
            .size(18.0),
        );
        ui.label("They're marked as printed for this season.");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
          if ui.button(RichText::new("Done").strong()).clicked() {
            end = Some(SessionEnd::Close);
          }
          if !self.last_batch.is_empty() && ui.button(format!("Reprint last {}", self.last_batch.len())).clicked() {
            self.batch = self.last_batch.clone();
            self.stage = Stage::Load;
          }
        });
      },
    }
    end
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::printing::{CustomRange, Media};

  fn media(keyword: &str, width_hmm: i32, height_hmm: i32) -> Media {
    Media {
      keyword: Some(keyword.to_string()),
      width_hmm,
      height_hmm,
      margins_hmm: Margins::default(),
    }
  }

  fn caps(media: Vec<Media>, custom: Option<CustomRange>) -> Capabilities {
    Capabilities {
      media,
      custom,
      resolutions_dpi: vec![600],
      media_sources: Vec::new(),
      media_types: Vec::new(),
      default_media: None,
    }
  }

  #[test]
  fn default_profiles_prefer_the_exact_envelope_size() {
    let a7 = EnvelopeSize::default();
    let canon_ppd = caps(
      vec![
        media("iso_a4_210x297mm", 21000, 29700),
        media("na_letter_8.5x11in", 21590, 27940),
      ],
      None,
    );
    let profile = default_profile(&canon_ppd, &a7);
    assert_eq!(profile.media_keyword.as_deref(), Some("na_letter_8.5x11in"));
    assert_eq!((profile.align, profile.quarter_turns), (Align::Left, 1));
    assert!(profile.loading_note.contains("right-hand guide"));

    let range = CustomRange {
      min_width_hmm: 8890,
      max_width_hmm: 21590,
      min_height_hmm: 12700,
      max_height_hmm: 67600,
    };
    let driverless = caps(vec![media("na_letter_8.5x11in", 21590, 27940)], Some(range));
    let profile = default_profile(&driverless, &a7);
    assert_eq!(
      (profile.page_width_hmm, profile.page_height_hmm, profile.media_keyword),
      (13335, 18415, None)
    );

    let lists_a7 = caps(vec![media("na_a7_5.25x7.25in", 13335, 18415)], None);
    assert_eq!(
      default_profile(&lists_a7, &a7).media_keyword.as_deref(),
      Some("na_a7_5.25x7.25in")
    );
  }

  #[test]
  fn custom_sizes_take_the_widest_listed_margins() {
    let bordered = |keyword: &str, w, h, [top, right, bottom, left]: [i32; 4]| Media {
      margins_hmm: Margins {
        top,
        right,
        bottom,
        left,
      },
      ..media(keyword, w, h)
    };
    let caps = caps(
      vec![
        bordered("iso_a4_210x297mm", 21000, 29700, [500, 340, 500, 340]),
        bordered("na_letter_8.5x11in", 21590, 27940, [500, 630, 500, 640]),
        media("oe_photo-l_3.5x5in", 8890, 12700),
      ],
      None,
    );
    let letter = page_margins(&caps, 21590, 27940);
    assert_eq!((letter.right, letter.left), (630, 640));
    assert!(page_margins(&caps, 8890, 12700).is_zero());
    let a7 = page_margins(&caps, 13335, 18415);
    assert_eq!((a7.top, a7.right, a7.bottom, a7.left), (500, 630, 500, 640));
  }

  #[test]
  fn media_labels() {
    assert_eq!(
      media_label(Some("na_letter_8.5x11in"), 21590, 27940),
      "Letter · 8.5 × 11 in"
    );
    assert_eq!(media_label(Some("iso_a4_210x297mm"), 21000, 29700), "A4 · 210 × 297 mm");
    assert_eq!(
      media_label(Some("na_index-4x6_4x6in"), 10160, 15240),
      "Index-4x6 · 4 × 6 in"
    );
    assert_eq!(media_label(None, 13335, 18415), "5.25 × 7.25 in");
  }

  /// A whole run against a throwaway ippeveprinter: two batches, each rendered, placed, sent,
  /// polled to completion and reported as printed.
  #[test]
  #[ignore = "starts ippeveprinter; run with --ignored"]
  fn print_run_against_ippeveprinter() {
    use crate::printing::live_tests::EvePrinter;

    let eve = EvePrinter::start("lettergen-session", 1);
    let ctx = egui::Context::default();
    let client = CupsClient::local();
    let (_, caps) = client.printer(&eve.uri).unwrap();
    let envelope = EnvelopeSize::default();
    let mut profile = default_profile(&caps, &envelope);
    assert_eq!((profile.page_width_hmm, profile.page_height_hmm), (13335, 18415));
    profile.batch_size = 2;
    let queue = (0..3)
      .map(|i| {
        (
          i,
          vec![
            format!("Person {i}"),
            "1 Road".to_string(),
            "Town, ST 12345".to_string(),
          ],
        )
      })
      .collect();
    let mut session = Session::new(SessionSetup {
      client,
      printer: "eve".to_string(),
      uri: eve.uri.clone(),
      profile,
      layout: Layout::default(),
      font: crate::render::fallback_font(),
      sender: Some(vec!["Me".to_string()]),
      dpi: 150.0,
      queue,
    });

    let mut printed = Vec::new();
    let mut jobs = Vec::new();
    for _ in 0..2 {
      assert!(matches!(session.stage, Stage::Load));
      session.send(&ctx);
      let deadline = Instant::now() + Duration::from_secs(60);
      loop {
        if let Stage::Printing { job, .. } = &session.stage
          && jobs.last() != Some(job)
        {
          jobs.push(*job);
        }
        let done = session.tick(&ctx);
        if !done.is_empty() {
          printed.extend(done);
          break;
        }
        if let Stage::Failed(error) = &session.stage {
          panic!("{error}");
        }
        assert!(Instant::now() < deadline, "the job didn't finish");
        thread::sleep(Duration::from_millis(50));
      }
    }
    assert_eq!(printed, vec![vec![0, 1], vec![2]]);
    assert!(matches!(session.stage, Stage::Finished));
    assert_eq!(session.printed, 3);

    // The first job holds two pages exactly the envelope's size, each image filling it.
    let pdf = std::fs::read(eve.spooled_pdf(jobs[0]).expect("spooled job")).unwrap();
    let doc = printpdf::PdfDocument::parse(&pdf, &Default::default(), &mut Vec::new()).unwrap();
    assert_eq!(doc.pages.len(), 2);
    let media = &doc.pages[0].media_box;
    assert!((media.width.0 - 5.25 * 72.0).abs() < 0.5 && (media.height.0 - 7.25 * 72.0).abs() < 0.5);
  }

  #[test]
  fn reasons_in_plain_words() {
    assert_eq!(
      describe_reason("media-empty-error").unwrap(),
      "Out of paper: load envelopes"
    );
    assert!(describe_reason("offline-report").unwrap().starts_with("Not connected"));
    assert_eq!(describe_reason("none"), None);
    assert_eq!(
      describe_reason("com.example-thing-warning").unwrap(),
      "com.example thing"
    );
  }
}
