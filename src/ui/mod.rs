//! The Letter Gen window: address book on the left, live preview in the middle, layout on the right.

mod addresses;
mod layout_editor;
mod preview;
#[cfg(unix)]
mod printer;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ab_glyph::FontArc;
use eframe::egui;
use jiff::civil::Date;

use crate::address::{AddressBook, export_stem, latest_export};
use crate::generate::{Progress, export_pdf, return_address};
use crate::history::{History, today};
use crate::layout::FontChoice;
use crate::render::{fallback_font, load_font};
use crate::settings::Settings;

/// Opens the Letter Gen window and blocks until it is closed.
pub fn run() -> eframe::Result {
  let options = eframe::NativeOptions {
    viewport: egui::ViewportBuilder::default()
      .with_title("Letter Gen")
      .with_inner_size([1280.0, 800.0])
      .with_min_inner_size([900.0, 560.0])
      .with_maximized(true),
    ..Default::default()
  };
  eframe::run_native("Letter Gen", options, Box::new(|_| Ok(Box::new(LetterApp::new()))))
}

/// What the background job is doing. Shared between it and the window.
#[derive(Clone, Default)]
enum JobStatus {
  #[default]
  Idle,
  Drawing {
    done: u32,
    total: u32,
  },
  Saving,
  Finished(String),
  Failed(String),
}

/// A file dialog running on its own thread (it blocks until closed, which would freeze the window).
struct Dialog(Receiver<Option<PathBuf>>);

impl Dialog {
  fn open(dialog: rfd::FileDialog, save: bool, ctx: &egui::Context) -> Self {
    let (sender, receiver) = mpsc::channel();
    let ctx = ctx.clone();
    thread::spawn(move || {
      let picked = if save { dialog.save_file() } else { dialog.pick_file() };
      sender.send(picked).ok();
      ctx.request_repaint();
    });
    Self(receiver)
  }

  /// `Some(choice)` once the dialog has closed (`choice` is `None` if it was cancelled).
  fn poll(slot: &mut Option<Dialog>) -> Option<Option<PathBuf>> {
    let result = match slot.as_ref()?.0.try_recv() {
      Ok(picked) => Some(picked),
      Err(TryRecvError::Disconnected) => Some(None),
      Err(TryRecvError::Empty) => return None,
    };
    *slot = None;
    result
  }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RightTab {
  Layout,
  #[cfg(unix)]
  Printer,
}

pub(crate) struct LetterApp {
  settings: Settings,
  /// The settings as last written to disk, and when they started differing.
  saved_settings: Settings,
  changed_at: Option<Instant>,

  book: Option<AddressBook>,
  /// Entries chosen for the next print or export (indices into `book.entries`).
  selection: BTreeSet<usize>,
  /// Entry shown in the preview.
  focused: Option<usize>,
  /// Last checkbox clicked, for shift-click ranges.
  anchor: Option<usize>,
  range_text: String,
  range_error: Option<String>,
  notice: Option<String>,
  history: History,
  today: Date,

  font: FontArc,
  font_for: Option<Option<FontChoice>>,
  font_error: Option<String>,
  system_fonts: layout_editor::SystemFonts,
  preview: preview::Preview,
  right_tab: RightTab,
  #[cfg(unix)]
  printing: printer::Printing,

  csv_dialog: Option<Dialog>,
  font_dialog: Option<Dialog>,
  pdf_dialog: Option<Dialog>,
  job: Arc<Mutex<JobStatus>>,
}

impl LetterApp {
  fn new() -> Self {
    let settings = Settings::load();
    let mut app = Self {
      saved_settings: settings.clone(),
      settings,
      changed_at: None,
      book: None,
      selection: BTreeSet::new(),
      focused: None,
      anchor: None,
      range_text: String::new(),
      range_error: None,
      notice: None,
      history: History::load(),
      today: today(),
      font: fallback_font(),
      font_for: None,
      font_error: None,
      system_fonts: Default::default(),
      preview: Default::default(),
      right_tab: RightTab::Layout,
      #[cfg(unix)]
      printing: Default::default(),
      csv_dialog: None,
      font_dialog: None,
      pdf_dialog: None,
      job: Arc::default(),
    };
    if let Some(path) = app.settings.last_csv.clone().filter(|path| path.exists()) {
      app.open_book(path);
    }
    app
  }

  fn open_book(&mut self, path: PathBuf) {
    match AddressBook::load(&path) {
      Ok(book) => {
        self.book = Some(book);
        self.select_unprinted();
        self.focused = self.selection.first().copied();
        self.anchor = None;
        self.notice = None;
        self.range_error = None;
        self.settings.last_csv = Some(path);
      },
      Err(e) => self.notice = Some(e),
    }
  }

  /// Records (or forgets, for a spoiled envelope) this season's print of the given entries.
  fn mark_printed(&mut self, entries: &[usize], printed: bool, printer: &str) {
    let Some(book) = &self.book else {
      return;
    };
    for address in entries.iter().filter_map(|&i| book.entries.get(i)?.address.as_ref()) {
      if printed {
        self.history.record(address, self.today, printer);
      } else {
        self.history.unrecord_season(address, self.today);
      }
    }
    if let Err(e) = self.history.save() {
      self.notice = Some(e);
    }
  }

  /// The newest download of the last export, e.g. "Address Book - Sheet1(4).csv".
  fn latest_export(&self) -> Option<PathBuf> {
    let last = self.settings.last_csv.as_ref()?;
    latest_export(last.parent()?, &export_stem(last))
  }

  /// Envelope lines for the selected entries, in sheet order, with the return address.
  fn selected_lines(&self) -> (Option<Vec<String>>, Vec<Vec<String>>) {
    let Some(book) = &self.book else {
      return (None, Vec::new());
    };
    let layout = &self.settings.layout;
    let (sender, sender_entry) = return_address(book, layout);
    let recipients = self
      .selection
      .iter()
      .filter(|&&i| Some(i) != sender_entry)
      .filter_map(|&i| book.entries.get(i)?.address.as_ref())
      .map(|address| address.lines(layout.line_style()))
      .collect();
    (sender, recipients)
  }

  fn start_export(&self, output: PathBuf, ctx: &egui::Context) {
    let (sender, recipients) = self.selected_lines();
    let layout = self.settings.layout.clone();
    let font = self.font.clone();
    let progress = WindowProgress {
      status: self.job.clone(),
      ctx: ctx.clone(),
    };
    progress.set(JobStatus::Drawing { done: 0, total: 0 });
    thread::spawn(move || {
      let outcome = match export_pdf(&layout, &font, sender.as_deref(), &recipients, &output, &progress) {
        Ok(()) => JobStatus::Finished(format!("Saved {}", output.display())),
        Err(e) => JobStatus::Failed(e),
      };
      progress.set(outcome);
    });
  }

  /// Loads the layout's font when it changes; keeps the previous one if the new one fails.
  fn sync_font(&mut self) {
    let wanted = self.settings.layout.font.clone();
    if self.font_for.as_ref() == Some(&wanted) {
      return;
    }
    match load_font(wanted.as_ref()) {
      Ok(font) => {
        self.font = font;
        self.font_error = None;
      },
      Err(e) => self.font_error = Some(e),
    }
    self.font_for = Some(wanted);
  }

  fn poll_dialogs(&mut self, ctx: &egui::Context) {
    if let Some(Some(path)) = Dialog::poll(&mut self.csv_dialog) {
      self.open_book(path);
    }
    if let Some(Some(path)) = Dialog::poll(&mut self.font_dialog) {
      self.settings.layout.font = Some(FontChoice {
        family: path
          .file_stem()
          .map(|s| s.to_string_lossy().into_owned())
          .unwrap_or_default(),
        path,
        index: 0,
      });
    }
    if let Some(Some(path)) = Dialog::poll(&mut self.pdf_dialog) {
      self.start_export(path.with_extension("pdf"), ctx);
    }
  }

  fn choose_csv(&mut self, ctx: &egui::Context) {
    let mut dialog = rfd::FileDialog::new()
      .set_title("Open your address book")
      .add_filter("Comma Separated Values File", &["csv"]);
    if let Some(dir) = self.settings.last_csv.as_ref().and_then(|p| p.parent()) {
      dialog = dialog.set_directory(dir);
    }
    self.csv_dialog = Some(Dialog::open(dialog, false, ctx));
  }

  /// Writes settings half a second after the last change, so dragging a value doesn't hammer the disk.
  fn autosave(&mut self, ctx: &egui::Context) {
    if self.settings == self.saved_settings {
      self.changed_at = None;
      return;
    }
    let changed_at = *self.changed_at.get_or_insert_with(Instant::now);
    let wait = Duration::from_millis(500).saturating_sub(changed_at.elapsed());
    if wait.is_zero() {
      self.save_settings();
    } else {
      ctx.request_repaint_after(wait);
    }
  }

  fn save_settings(&mut self) {
    match self.settings.save() {
      Ok(()) => self.saved_settings = self.settings.clone(),
      Err(e) => log::warn!("{e}"),
    }
    self.changed_at = None;
  }

  fn toolbar(&mut self, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
      ui.heading("Letter Gen");
      ui.separator();
      let open = ui.add_enabled(self.csv_dialog.is_none(), egui::Button::new("Open address book…"));
      if open.clicked() {
        self.choose_csv(ui.ctx());
      }
      if let Some(latest) = self.latest_export() {
        let current = self.book.as_ref().map(|book| &book.path);
        let newer = current != Some(&latest);
        let label = if newer { "Open latest export" } else { "Reload" };
        let hover = format!("Opens {}", latest.display());
        if ui.button(label).on_hover_text(hover).clicked() {
          self.open_book(latest);
        }
      }
      if let Some(book) = &self.book {
        ui.label(egui::RichText::new(book.path.display().to_string()).weak());
      }
    });
  }

  fn status_bar(&mut self, ui: &mut egui::Ui) {
    let status = self.job.lock().unwrap().clone();
    let busy = matches!(status, JobStatus::Drawing { .. } | JobStatus::Saving);
    let count = self.selected_lines().1.len();
    ui.horizontal(|ui| {
      #[cfg(unix)]
      self.print_button(ui, count);
      let label = format!("Save PDF ({count})…");
      let save = ui.add_enabled(
        !busy && count > 0 && self.pdf_dialog.is_none(),
        egui::Button::new(label),
      );
      if save
        .on_hover_text("One envelope-sized page per selected address")
        .clicked()
      {
        let dialog = rfd::FileDialog::new()
          .set_title("Save envelopes as PDF")
          .set_file_name("envelopes.pdf")
          .add_filter("PDF", &["pdf"]);
        self.pdf_dialog = Some(Dialog::open(dialog, true, ui.ctx()));
      }
      ui.separator();
      match &status {
        JobStatus::Drawing { done, total } => {
          let fraction = if *total > 0 { *done as f32 / *total as f32 } else { 0.0 };
          ui.add(egui::ProgressBar::new(fraction).desired_width(200.0));
          ui.label(format!("Drawing envelope {done} of {total}…"));
        },
        JobStatus::Saving => {
          ui.spinner();
          ui.label("Saving PDF…");
        },
        JobStatus::Finished(message) => {
          ui.label(message);
        },
        JobStatus::Failed(error) => {
          ui.colored_label(ui.visuals().error_fg_color, error);
        },
        JobStatus::Idle => {},
      }
      if let Some(notice) = &self.notice {
        ui.colored_label(ui.visuals().error_fg_color, notice);
      }
    });
  }
}

impl eframe::App for LetterApp {
  fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
    let ctx = ui.ctx().clone();
    self.poll_dialogs(&ctx);
    self.sync_font();
    #[cfg(unix)]
    self.printing_tick(&ctx);

    egui::Panel::top("toolbar").show(ui, |ui| {
      ui.add_space(4.0);
      self.toolbar(ui);
      ui.add_space(2.0);
    });
    egui::Panel::bottom("status").show(ui, |ui| {
      ui.add_space(4.0);
      self.status_bar(ui);
      ui.add_space(2.0);
    });
    // Side panels take a share of the window, so the preview keeps room on small or scaled screens.
    let width = ui.available_width();
    egui::Panel::left("addresses")
      .resizable(true)
      .default_size((width * 0.34).clamp(240.0, 480.0))
      .size_range(240.0..=width * 0.5)
      .show(ui, |ui| addresses::show(self, ui));
    egui::Panel::right("layout")
      .resizable(true)
      .default_size((width * 0.24).clamp(230.0, 360.0))
      .size_range(230.0..=width * 0.4)
      .show(ui, |ui| {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
          ui.selectable_value(&mut self.right_tab, RightTab::Layout, "Layout");
          #[cfg(unix)]
          ui.selectable_value(&mut self.right_tab, RightTab::Printer, "Printer");
        });
        ui.separator();
        match self.right_tab {
          RightTab::Layout => layout_editor::show(self, ui),
          #[cfg(unix)]
          RightTab::Printer => printer::show_panel(self, ui),
        }
      });
    egui::CentralPanel::default().show(ui, |ui| preview::show(self, ui));

    #[cfg(unix)]
    if let Some(session) = &mut self.printing.session {
      let modal = egui::Modal::new(egui::Id::unique("print run")).show(&ctx, |ui| session.show(ui));
      if modal.inner.is_some() {
        self.printing.session = None;
      }
    }

    self.autosave(&ctx);
  }

  fn on_exit(&mut self) {
    if self.settings != self.saved_settings {
      self.save_settings();
    }
  }
}

/// Reports progress to the window by updating the shared status and asking for a repaint.
struct WindowProgress {
  status: Arc<Mutex<JobStatus>>,
  ctx: egui::Context,
}

impl WindowProgress {
  fn set(&self, status: JobStatus) {
    *self.status.lock().unwrap() = status;
    self.ctx.request_repaint();
  }
}

impl Progress for WindowProgress {
  fn started(&self, total: u32) {
    self.set(JobStatus::Drawing { done: 0, total });
  }

  fn letter_drawn(&self, done: u32) {
    if let JobStatus::Drawing { done: shown, .. } = &mut *self.status.lock().unwrap() {
      *shown = (*shown).max(done);
    }
    self.ctx.request_repaint();
  }

  fn saving(&self) {
    self.set(JobStatus::Saving);
  }
}
