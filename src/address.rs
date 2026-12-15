use std::ops::Range;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// A row of the address book CSV, as exported from the sheet. Any column may be blank, and
/// unknown columns (such as "Date Collected") are ignored.
#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "PascalCase")]
struct Row {
  #[serde(rename = "Recipient Name")]
  name: Option<String>,
  #[serde(rename = "Street Address")]
  street: Option<String>,
  city: Option<String>,
  state: Option<String>,
  #[serde(rename = "Zip Code")]
  zip_code: Option<String>,
}

/// A complete mailing address.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
  pub name: String,
  pub street: String,
  pub city: String,
  pub state: String,
  pub zip: String,
}

/// How address lines are written on the envelope.
#[derive(Clone, Copy, Debug, Default)]
pub struct LineStyle {
  pub uppercase: bool,
  /// Space Canadian postal codes as "A1A 1A1" and add a "CANADA" last line.
  pub canada_line: bool,
}

impl Address {
  /// The lines printed on the envelope: name, street, "City, ST ZIP", and a country line for
  /// Canadian addresses when enabled.
  pub fn lines(&self, style: LineStyle) -> Vec<String> {
    let canadian = style.canada_line && canadian_postal_code(&self.zip).is_some();
    let zip = match canadian_postal_code(&self.zip) {
      Some(code) if style.canada_line => code,
      _ => self.zip.trim().to_string(),
    };
    let mut lines = vec![
      self.name.trim().to_string(),
      self.street.trim().to_string(),
      format!("{}, {} {}", self.city.trim(), self.state.trim(), zip),
    ];
    if canadian {
      lines.push("CANADA".to_string());
    }
    if style.uppercase {
      for line in &mut lines {
        *line = line.to_uppercase();
      }
    }
    lines
  }

  /// Identifies an address across yearly re-exports: name, street and postal code, lowercased with
  /// whitespace and punctuation removed.
  pub fn key(&self) -> String {
    let squash = |s: &str| {
      s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect::<String>()
    };
    format!("{}|{}|{}", squash(&self.name), squash(&self.street), squash(&self.zip))
  }
}

/// A Canadian postal code (A1A 1A1, with or without the space) in canonical form.
fn canadian_postal_code(zip: &str) -> Option<String> {
  let compact: Vec<char> = zip.chars().filter(|c| !c.is_whitespace()).collect();
  let pattern_ok = compact.len() == 6
    && compact.iter().enumerate().all(|(i, c)| {
      if i % 2 == 0 {
        c.is_ascii_alphabetic()
      } else {
        c.is_ascii_digit()
      }
    });
  pattern_ok.then(|| {
    let upper: String = compact.iter().collect::<String>().to_ascii_uppercase();
    format!("{} {}", &upper[..3], &upper[3..])
  })
}

/// The whitespace before a ZIP code or Canadian postal code that ends a line, such as the space in
/// "Portland, OR 97201" or before "V8W 1A1", as a byte range. Lets the layout widen that gap.
pub fn postal_code_gap(line: &str) -> Option<Range<usize>> {
  let line = line.trim_end();
  let bytes = line.as_bytes();
  // 9 is any digit and A any letter. The patterns are ASCII, so a match starts on a char boundary.
  let ends_with = |pattern: &str| {
    bytes.len() >= pattern.len()
      && bytes[bytes.len() - pattern.len()..]
        .iter()
        .zip(pattern.bytes())
        .all(|(&c, p)| match p {
          b'9' => c.is_ascii_digit(),
          b'A' => c.is_ascii_alphabetic(),
          p => c == p,
        })
  };
  let code = ["99999-9999", "99999", "A9A 9A9", "A9A9A9"]
    .into_iter()
    .find(|pattern| ends_with(pattern))?;
  let code_start = line.len() - code.len();
  let text_end = line[..code_start].trim_end().len();
  (text_end > 0 && text_end < code_start).then_some(text_end..code_start)
}

/// One person in the address book. `address` is `None` while the address hasn't been collected yet.
#[derive(Clone, Debug)]
pub struct Entry {
  /// Row number as the spreadsheet shows it (the header is row 1).
  pub row: usize,
  pub name: String,
  pub address: Option<Address>,
}

#[derive(Clone, Debug)]
pub struct AddressBook {
  pub path: PathBuf,
  pub entries: Vec<Entry>,
}

impl AddressBook {
  /// Reads the CSV. Rows without a name are skipped; rows with a name but an incomplete address
  /// are kept with `address: None`.
  pub fn load(path: &Path) -> Result<Self, String> {
    let shown = path.display();
    let mut csv = csv::Reader::from_path(path).map_err(|e| format!("Could not open {shown}: {e}"))?;
    let mut entries = Vec::new();
    for (i, row) in csv.deserialize::<Row>().enumerate() {
      let row = row.map_err(|e| format!("Could not read {shown}: {e}"))?;
      let field = |value: Option<String>| value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
      let Some(name) = field(row.name) else {
        continue;
      };
      let address = (|| {
        Some(Address {
          name: name.clone(),
          street: field(row.street)?,
          city: field(row.city)?,
          state: field(row.state)?,
          zip: field(row.zip_code)?,
        })
      })();
      entries.push(Entry {
        row: i + 2,
        name,
        address,
      });
    }
    Ok(Self {
      path: path.to_path_buf(),
      entries,
    })
  }

  /// Index of the first entry with a complete address: the sender, in the sheet's layout.
  pub fn first_complete(&self) -> Option<usize> {
    self.entries.iter().position(|entry| entry.address.is_some())
  }
}

/// The newest CSV in `dir` whose name starts with `stem`, e.g. "Address Book - Sheet1" also matches
/// "Address Book - Sheet1(3).csv", the name a browser gives repeated downloads.
pub fn latest_export(dir: &Path, stem: &str) -> Option<PathBuf> {
  std::fs::read_dir(dir)
    .ok()?
    .filter_map(Result::ok)
    .filter(|entry| {
      let name = entry.file_name().to_string_lossy().to_lowercase();
      name.starts_with(&stem.to_lowercase()) && name.ends_with(".csv")
    })
    .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
    .max_by_key(|(modified, _)| *modified)
    .map(|(_, path)| path)
}

/// The part of an export's file name shared by repeated downloads: "Address Book - Sheet1(2).csv"
/// becomes "Address Book - Sheet1".
pub fn export_stem(path: &Path) -> String {
  let stem = path
    .file_stem()
    .map(|s| s.to_string_lossy().into_owned())
    .unwrap_or_default();
  match stem.rfind('(') {
    Some(open) if stem.ends_with(')') && stem[open + 1..stem.len() - 1].chars().all(|c| c.is_ascii_digit()) => {
      stem[..open].trim_end().to_string()
    },
    _ => stem,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn finds_the_gap_before_a_postal_code() {
    fn gap(line: &str) -> Option<&str> {
      postal_code_gap(line).map(|range| &line[range])
    }
    assert_eq!(gap("Portland, OR 97201"), Some(" "));
    assert_eq!(gap("Portland, OR  97201-1234 "), Some("  "));
    assert_eq!(gap("Victoria, BC V8W 1A1"), Some(" "));
    assert_eq!(gap("VICTORIA BC V8W1A1"), Some(" "));
    assert_eq!(gap("Montréal, QC h2x 1y4"), Some(" "));
    assert_eq!(gap("CANADA"), None);
    assert_eq!(gap("97201"), None);
    assert_eq!(gap("Order 123456"), None);
    assert_eq!(gap("22 Road Ave"), None);
  }

  fn address(zip: &str) -> Address {
    Address {
      name: "A Person".into(),
      street: "1 Main St, Apt 2".into(),
      city: "Town".into(),
      state: "ON".into(),
      zip: zip.into(),
    }
  }

  #[test]
  fn canadian_codes_get_spaced_and_a_country_line() {
    let style = LineStyle {
      canada_line: true,
      ..Default::default()
    };
    assert_eq!(address("k1a0b1").lines(style)[2], "Town, ON K1A 0B1");
    assert_eq!(address("K1A 0B1").lines(style).last().unwrap(), "CANADA");
    assert_eq!(address("90210").lines(style).len(), 3);
    assert_eq!(address("k1a0b1").lines(LineStyle::default()).len(), 3);
  }

  #[test]
  fn uppercase_applies_to_every_line() {
    let style = LineStyle {
      uppercase: true,
      canada_line: true,
    };
    let lines = address("K1A0B1").lines(style);
    assert_eq!(lines[0], "A PERSON");
    assert_eq!(lines[3], "CANADA");
  }

  #[test]
  fn keys_ignore_case_spacing_and_punctuation() {
    let mut other = address("K1A 0B1");
    other.name = "a  person".into();
    other.street = "1 main st apt 2".into();
    assert_eq!(address("k1a0b1").key(), other.key());
  }

  #[test]
  fn export_stem_drops_download_counters() {
    assert_eq!(
      export_stem(Path::new("/d/Address Book - Sheet1(12).csv")),
      "Address Book - Sheet1"
    );
    assert_eq!(
      export_stem(Path::new("/d/Address Book - Sheet1.csv")),
      "Address Book - Sheet1"
    );
    assert_eq!(export_stem(Path::new("/d/list (draft).csv")), "list (draft)");
  }

  #[test]
  fn loads_an_export_shaped_csv() {
    let dir = std::env::temp_dir().join(format!("lettergen-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("book.csv");
    std::fs::write(
      &path,
      "Recipient Name,Date Collected,Street Address,City,State,Zip Code,,\n\
       Sender,1/1/2024,1 Home St,Here,WA,98101,,\n\
       Waiting On Address,,,,,,note,\n\
       ,,,,,,,\n\
       \"Smith, Jr.\",2/2/2024,\"5 Oak Ave, Unit 3\",There,ON,K1A0B1,,\n",
    )
    .unwrap();
    let book = AddressBook::load(&path).unwrap();
    std::fs::remove_dir_all(&dir).ok();

    assert_eq!(book.entries.len(), 3);
    assert_eq!(book.first_complete(), Some(0));
    assert_eq!(book.entries[1].row, 3);
    assert!(book.entries[1].address.is_none());
    let smith = book.entries[2].address.as_ref().unwrap();
    assert_eq!(book.entries[2].row, 5);
    assert_eq!(smith.name, "Smith, Jr.");
    assert_eq!(smith.street, "5 Oak Ave, Unit 3");
  }
}
