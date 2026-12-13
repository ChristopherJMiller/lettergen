use std::env;
use std::process::ExitCode;

use clap::Parser;
use indicatif::{ProgressBar, ProgressStyle};

use crate::args::LetterParams;
use crate::generate::{Progress, generate_letters};

pub mod address;
pub mod args;
pub mod calibration;
pub mod generate;
pub mod history;
pub mod layout;
pub mod placement;
#[cfg(unix)]
pub mod printing;
pub mod render;
pub mod settings;
pub mod ui;

fn main() -> ExitCode {
  // Libraries such as rfd and eframe report failures only through `log`; show warnings and errors
  // on stderr. RUST_LOG overrides the level.
  env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

  if env::args().len() <= 1 {
    return match ui::run() {
      Ok(()) => ExitCode::SUCCESS,
      Err(e) => {
        eprintln!("error: could not open the window: {e}");
        ExitCode::FAILURE
      },
    };
  }

  let params = LetterParams::parse();
  let progress = CliProgress(
    ProgressBar::no_length()
      .with_style(ProgressStyle::with_template("{msg} {wide_bar} {pos}/{len}").unwrap())
      .with_message("Generating Letters"),
  );
  match generate_letters(&params, &progress) {
    Ok(()) => ExitCode::SUCCESS,
    Err(e) => {
      progress.0.abandon();
      eprintln!("error: {e}");
      ExitCode::FAILURE
    },
  }
}

struct CliProgress(ProgressBar);

impl Progress for CliProgress {
  fn started(&self, total: u32) {
    self.0.set_length(total.into());
  }

  fn letter_drawn(&self, _done: u32) {
    self.0.inc(1);
  }

  fn saving(&self) {
    self.0.finish_and_clear();
    println!("Saving PDF to Disk...");
  }
}
