//! Settings kept between runs in `~/.config/lettergen/settings.toml` (or the platform's equivalent).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::layout::{EnvelopeSize, FontChoice, Layout};
use crate::placement::Profile;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
  pub layout: Layout,
  /// The address book opened last; "Open latest export" looks next to it for newer downloads.
  pub last_csv: Option<PathBuf>,
  /// The CUPS queue printed to last.
  pub printer: Option<String>,
  /// How envelopes sit in each printer, keyed by [`profile_key`].
  pub profiles: BTreeMap<String, Profile>,
}

/// Profiles are tuned per printer queue and envelope size.
pub fn profile_key(printer: &str, envelope: &EnvelopeSize) -> String {
  format!("{printer} {:.3}x{:.3}in", envelope.width_in, envelope.height_in)
}

pub fn config_dir() -> Option<PathBuf> {
  directories::ProjectDirs::from("", "", "lettergen").map(|dirs| dirs.config_dir().to_path_buf())
}

pub fn data_dir() -> Option<PathBuf> {
  directories::ProjectDirs::from("", "", "lettergen").map(|dirs| dirs.data_dir().to_path_buf())
}

impl Settings {
  fn path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("settings.toml"))
  }

  /// Saved settings, or defaults on first run (adopting a `font.ttf` in the working directory, as
  /// older versions expected one there).
  pub fn load() -> Self {
    let Some(path) = Self::path() else {
      return Self::default();
    };
    match std::fs::read_to_string(&path) {
      Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
        log::warn!("Ignoring unreadable settings in {}: {e}", path.display());
        Self::default()
      }),
      Err(_) => Self::first_run(Path::new("font.ttf")),
    }
  }

  fn first_run(legacy_font: &Path) -> Self {
    let mut settings = Self::default();
    if let Ok(path) = legacy_font.canonicalize() {
      settings.layout.font = Some(FontChoice {
        family: path
          .file_stem()
          .map(|s| s.to_string_lossy().into_owned())
          .unwrap_or_default(),
        path,
        index: 0,
      });
    }
    settings
  }

  pub fn save(&self) -> Result<(), String> {
    let path = Self::path().ok_or("No config directory for settings")?;
    let shown = path.display();
    if let Some(dir) = path.parent() {
      std::fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    }
    let text = toml::to_string_pretty(self).map_err(|e| format!("Could not encode settings: {e}"))?;
    // Write then rename, so a crash mid-write never leaves a truncated file.
    let temp = path.with_extension("toml.tmp");
    std::fs::write(&temp, text).map_err(|e| format!("Could not write {shown}: {e}"))?;
    std::fs::rename(&temp, &path).map_err(|e| format!("Could not write {shown}: {e}"))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn first_run_adopts_a_legacy_font_file() {
    let dir = std::env::temp_dir().join(format!("lettergen-settings-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let font = dir.join("font.ttf");
    std::fs::write(&font, b"not really a font").unwrap();
    let settings = Settings::first_run(&font);
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(settings.layout.font.unwrap().family, "font");
    assert!(
      Settings::first_run(Path::new("/nonexistent/font.ttf"))
        .layout
        .font
        .is_none()
    );
  }

  #[test]
  fn settings_round_trip() {
    let envelope = EnvelopeSize::default();
    let exact = Profile {
      offset_x_mm: -1.5,
      loading_note: "Face up, flap left".into(),
      ..Profile::exact(&envelope)
    };
    let letter = Profile {
      media_source: Some("rear".into()),
      ..Profile::default()
    };
    let settings = Settings {
      last_csv: Some("/home/me/Downloads/Address Book - Sheet1.csv".into()),
      printer: Some("Canon_TS300".into()),
      profiles: BTreeMap::from([
        (profile_key("Canon_TS300_IPP", &envelope), exact),
        (profile_key("Canon_TS300", &envelope), letter),
      ]),
      ..Default::default()
    };
    let text = toml::to_string_pretty(&settings).unwrap();
    assert_eq!(toml::from_str::<Settings>(&text).unwrap(), settings);
  }
}
