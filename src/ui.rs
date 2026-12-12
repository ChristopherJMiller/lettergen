use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use eframe::egui;

use crate::args::LetterParams;
use crate::generate::{Progress, generate_letters};

/// Opens the Letter Gen window and blocks until it is closed.
pub fn run() -> eframe::Result {
  let options = eframe::NativeOptions {
    viewport: egui::ViewportBuilder::default()
      .with_title("Letter Gen")
      .with_inner_size([480.0, 310.0])
      .with_resizable(false),
    ..Default::default()
  };
  eframe::run_native("Letter Gen", options, Box::new(|_| Ok(Box::new(LetterApp::default()))))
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

struct LetterApp {
  csv: Option<PathBuf>,
  letter_width: String,
  letter_height: String,
  output: String,
  font: String,
  status: Arc<Mutex<JobStatus>>,
}

impl Default for LetterApp {
  fn default() -> Self {
    Self {
      csv: None,
      letter_width: String::new(),
      letter_height: String::new(),
      output: String::new(),
      font: "font.ttf".to_string(),
      status: Arc::default(),
    }
  }
}

impl LetterApp {
  /// The job the form describes, or `None` while anything is missing or not a valid size.
  fn params(&self) -> Option<LetterParams> {
    let size = |text: &str| text.trim().parse::<f32>().ok().filter(|v| v.is_finite() && *v > 0.0);
    let output = self.output.trim();
    if output.is_empty() {
      return None;
    }
    Some(LetterParams {
      csv: self.csv.as_ref()?.to_string_lossy().into_owned(),
      letter_width: size(&self.letter_width)?,
      letter_height: size(&self.letter_height)?,
      font: self.font.clone(),
      output: with_pdf_extension(output),
    })
  }

  fn start(&self, params: LetterParams, ctx: egui::Context) {
    let progress = WindowProgress {
      status: self.status.clone(),
      ctx,
    };
    progress.set(JobStatus::Drawing { done: 0, total: 0 });
    thread::spawn(move || {
      let outcome = match generate_letters(&params, &progress) {
        Ok(()) => JobStatus::Finished(params.output),
        Err(e) => JobStatus::Failed(e),
      };
      progress.set(outcome);
    });
  }
}

impl eframe::App for LetterApp {
  fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
    let status = self.status.lock().unwrap().clone();
    let busy = matches!(status, JobStatus::Drawing { .. } | JobStatus::Saving);

    egui::CentralPanel::default().show(ui, |ui| {
      ui.heading(egui::RichText::new("Letter Gen").size(36.0));
      ui.add_space(16.0);

      ui.label("Address Book File:");
      ui.horizontal(|ui| {
        if ui.button("Choose File").clicked()
          && let Some(path) = rfd::FileDialog::new()
            .set_title("Select your input file of recipients")
            .add_filter("Comma Separated Values File", &["csv"])
            .pick_file()
        {
          self.csv = Some(path);
        }
        match &self.csv {
          Some(path) => ui.label(path.display().to_string()),
          None => ui.weak("No file chosen"),
        };
      });
      ui.add_space(8.0);

      ui.horizontal(|ui| {
        ui.label("Letter Size:");
        ui.add(
          egui::TextEdit::singleline(&mut self.letter_width)
            .hint_text("Width")
            .desired_width(60.0),
        );
        ui.label("in. x");
        ui.add(
          egui::TextEdit::singleline(&mut self.letter_height)
            .hint_text("Height")
            .desired_width(60.0),
        );
        ui.label("in.");
      });
      ui.add_space(8.0);

      ui.horizontal(|ui| {
        ui.label("Output File Name:");
        ui.text_edit_singleline(&mut self.output);
      });
      ui.add_space(12.0);

      let params = self.params().filter(|_| !busy);
      ui.add_enabled_ui(params.is_some(), |ui| {
        let generate = ui.add_sized([ui.available_width(), 28.0], egui::Button::new("Generate Letters"));
        if generate.clicked()
          && let Some(params) = params
        {
          self.start(params, ui.ctx().clone());
        }
      });
      ui.add_space(4.0);

      let fraction = match status {
        JobStatus::Drawing { done, total } if total > 0 => done as f32 / total as f32,
        JobStatus::Saving | JobStatus::Finished(_) => 1.0,
        _ => 0.0,
      };
      ui.add(egui::ProgressBar::new(fraction));

      match status {
        JobStatus::Idle => {},
        JobStatus::Drawing { done, total } => {
          ui.label(format!("Drawing letter {done} of {total}…"));
        },
        JobStatus::Saving => {
          ui.label("Saving PDF…");
        },
        JobStatus::Finished(path) => {
          ui.label(format!("Saved {path}"));
        },
        JobStatus::Failed(error) => {
          ui.colored_label(ui.visuals().error_fg_color, error);
        },
      }
    });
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

/// Adds `.pdf` when the name has no extension.
fn with_pdf_extension(output: &str) -> String {
  if Path::new(output).extension().is_some() {
    output.to_string()
  } else {
    PathBuf::from(output)
      .with_extension("pdf")
      .to_string_lossy()
      .into_owned()
  }
}
