use clap::Parser;

#[derive(Parser, Debug, Clone, Default)]
#[command(name = "Letter Gen")]
#[command(author = "Chris M. <hello@chrismiller.xyz>")]
#[command(version = "1.0")]
#[command(about = "Formats a CSV of addresses to be printed onto letters.")]
#[command(after_help = "Run with no arguments to open the window instead.")]
pub struct LetterParams {
  /// File Path to CSV
  pub csv: String,

  /// Width of Physical Letter
  pub letter_width: f32,

  /// Height of Physical Letter
  pub letter_height: f32,

  /// File Path to Font to Use
  pub font: String,

  /// File Path to Output PDF
  pub output: String,
}
