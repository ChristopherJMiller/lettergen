//! Who has had an envelope printed, kept in `~/.local/share/lettergen/history.json` so the
//! address book can show it across yearly re-exports.

use std::collections::BTreeMap;
use std::path::PathBuf;

use jiff::ZonedDateTime;
use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::address::Address;
use crate::settings::data_dir;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Printed {
  pub date: Date,
  pub printer: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct History {
  /// Keyed by [`Address::key`], oldest first.
  printed: BTreeMap<String, Vec<Printed>>,
}

/// The first day of the card season containing `today`. Seasons run July to June, so envelopes
/// finished on the 2nd of January still count as this season's.
pub fn season_start(today: Date) -> Date {
  let year = if today.month() >= 7 {
    today.year()
  } else {
    today.year() - 1
  };
  Date::new(year, 7, 1).expect("1 July exists")
}

pub fn today() -> Date {
  ZonedDateTime::now().date()
}

impl History {
  fn path() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join("history.json"))
  }

  pub fn load() -> Self {
    let Some(path) = Self::path() else {
      return Self::default();
    };
    match std::fs::read_to_string(&path) {
      Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
        // Keep the unreadable file for inspection rather than overwriting it on the next save.
        let backup = path.with_extension("json.unreadable");
        log::warn!(
          "Could not read {}: {e}; moved it to {}",
          path.display(),
          backup.display()
        );
        std::fs::rename(&path, backup).ok();
        Self::default()
      }),
      Err(_) => Self::default(),
    }
  }

  pub fn save(&self) -> Result<(), String> {
    let path = Self::path().ok_or("No data directory for print history")?;
    let shown = path.display();
    if let Some(dir) = path.parent() {
      std::fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(self).map_err(|e| format!("Could not encode history: {e}"))?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, text).map_err(|e| format!("Could not write {shown}: {e}"))?;
    std::fs::rename(&temp, &path).map_err(|e| format!("Could not write {shown}: {e}"))
  }

  pub fn record(&mut self, address: &Address, date: Date, printer: &str) {
    self.printed.entry(address.key()).or_default().push(Printed {
      date,
      printer: printer.to_string(),
    });
  }

  /// Forgets this season's prints of `address` (for a jammed or smudged envelope).
  pub fn unrecord_season(&mut self, address: &Address, today: Date) {
    let start = season_start(today);
    if let Some(prints) = self.printed.get_mut(&address.key()) {
      prints.retain(|print| print.date < start);
      if prints.is_empty() {
        self.printed.remove(&address.key());
      }
    }
  }

  pub fn last_printed(&self, address: &Address) -> Option<&Printed> {
    self.printed.get(&address.key())?.last()
  }

  /// When `address` was printed this season, if it was.
  pub fn printed_this_season(&self, address: &Address, today: Date) -> Option<&Printed> {
    self
      .last_printed(address)
      .filter(|print| print.date >= season_start(today))
  }
}

#[cfg(test)]
mod tests {
  use jiff::civil::date;

  use super::*;

  fn address() -> Address {
    Address {
      name: "A Person".into(),
      street: "1 Main St".into(),
      city: "Town".into(),
      state: "WA".into(),
      zip: "98101".into(),
    }
  }

  #[test]
  fn seasons_run_july_to_june() {
    assert_eq!(season_start(date(2026, 12, 12)), date(2026, 7, 1));
    assert_eq!(season_start(date(2027, 1, 3)), date(2026, 7, 1));
    assert_eq!(season_start(date(2027, 7, 1)), date(2027, 7, 1));
  }

  #[test]
  fn prints_count_for_their_season_only() {
    let mut history = History::default();
    history.record(&address(), date(2025, 12, 10), "Canon_TS300");
    assert!(history.printed_this_season(&address(), date(2026, 1, 2)).is_some());
    assert!(history.printed_this_season(&address(), date(2026, 12, 12)).is_none());
    assert_eq!(history.last_printed(&address()).unwrap().date, date(2025, 12, 10));

    history.record(&address(), date(2026, 12, 12), "Canon_TS300");
    assert!(history.printed_this_season(&address(), date(2026, 12, 13)).is_some());
    history.unrecord_season(&address(), date(2026, 12, 13));
    assert!(history.printed_this_season(&address(), date(2026, 12, 13)).is_none());
    assert_eq!(history.last_printed(&address()).unwrap().date, date(2025, 12, 10));
  }

  #[test]
  fn history_round_trips_through_json() {
    let mut history = History::default();
    history.record(&address(), date(2026, 12, 12), "Canon_TS300");
    let text = serde_json::to_string(&history).unwrap();
    assert!(text.contains("2026-12-12"));
    assert_eq!(serde_json::from_str::<History>(&text).unwrap(), history);
  }
}
