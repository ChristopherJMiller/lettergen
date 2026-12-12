use serde::Deserialize;

/// A row of the address book CSV. Any column may be blank.
#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "PascalCase")]
pub struct RecipientEntry {
  #[serde(rename = "Recipient Name")]
  name: Option<String>,
  #[serde(rename = "Street Address")]
  street: Option<String>,
  city: Option<String>,
  state: Option<String>,
  #[serde(rename = "Zip Code")]
  zip_code: Option<String>,
}

impl RecipientEntry {
  /// The complete address, or `None` if any column is blank.
  pub fn into_recipient(self) -> Option<Recipient> {
    Some(Recipient {
      name: self.name?,
      street: self.street?,
      city: self.city?,
      state: self.state?,
      zip_code: self.zip_code?,
    })
  }
}

#[derive(Debug)]
pub struct Recipient {
  name: String,
  street: String,
  city: String,
  state: String,
  zip_code: String,
}

impl Recipient {
  /// The address as it is printed: name, street, then "City, ST 12345".
  pub fn lines(&self) -> [String; 3] {
    [
      self.name.clone(),
      self.street.clone(),
      format!("{}, {} {}", self.city, self.state, self.zip_code),
    ]
  }
}
