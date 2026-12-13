//! Printing through CUPS, or any IPP printer, over plain IPP: list queues, read a printer's paper sizes and
//! margins, submit a PDF, and watch or cancel the job.
//!
//! Every call blocks on the network, so callers run them on a worker thread. Errors are sentences meant for
//! the user.

mod attrs;
#[cfg(test)]
pub(crate) mod live_tests;

use std::collections::BTreeMap;
use std::fmt;
use std::io::{Cursor, ErrorKind};
use std::time::Duration;

use ipp::attribute::{IppAttribute, IppAttributeName};
use ipp::error::IppError;
use ipp::model::{DelimiterTag, IppVersion, Operation};
use ipp::operation::IppOperation;
use ipp::prelude::{IppClient, IppOperationBuilder, IppPayload, IppRequestResponse, Uri};
use ipp::value::{IppKeyword, IppKeywordLiteral, IppName, IppNameLiteral, IppValue};

const LOCAL_CUPS: &str = "ipp://localhost:631";
/// Status and capability queries; CUPS answers these in milliseconds.
const QUERY_TIMEOUT: Duration = Duration::from_secs(30);
/// Print-Job returns once the whole document has been spooled.
const PRINT_TIMEOUT: Duration = Duration::from_secs(120);

/// Printer attributes `printers()` and `printer()` read into a `PrinterInfo`.
const PRINTER_INFO_ATTRS: &[&str] = &[
  "printer-name",
  "printer-uri-supported",
  "printer-info",
  "printer-make-and-model",
  "printer-uuid",
  "printer-state",
  "printer-state-reasons",
  "printer-state-message",
  "printer-is-accepting-jobs",
];

/// Printer attributes `printer()` reads into `Capabilities`. CUPS leaves media-col-database out of "all", so it
/// has to be named.
const CAPABILITY_ATTRS: &[&str] = &[
  "media-supported",
  "media-col-database",
  "media-default",
  "media-col-default",
  "media-source-supported",
  "media-type-supported",
  "printer-resolution-supported",
];

const JOB_STATUS_ATTRS: &[&str] = &["job-state", "job-state-reasons", "job-state-message"];

/// A connection to CUPS, or to a single IPP printer. Holds no open sockets; each call makes its own request.
#[derive(Clone, Debug)]
pub struct CupsClient {
  /// Where CUPS-Get-Printers goes: the CUPS server, e.g. `ipp://localhost:631`.
  base_uri: String,
}

/// A print queue and its current state.
#[derive(Clone, Debug, PartialEq)]
pub struct PrinterInfo {
  /// The queue name, e.g. `Canon_TS300`.
  pub name: String,
  /// The printer URI to pass to the other calls, e.g. `ipp://localhost:631/printers/Canon_TS300`.
  pub uri: String,
  /// The human-readable description (printer-info).
  pub info: String,
  pub make_model: String,
  pub uuid: Option<String>,
  pub state: PrinterState,
  /// printer-state-reasons keywords such as `media-empty-error`, without the `none` placeholder.
  pub reasons: Vec<String>,
  pub message: String,
  pub accepting: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrinterState {
  Idle,
  Processing,
  Stopped,
}

/// What a printer can print on.
#[derive(Clone, Debug, PartialEq)]
pub struct Capabilities {
  /// Fixed sizes, one per paper size, in the printer's order.
  pub media: Vec<Media>,
  /// The custom size range, when the printer takes arbitrary sizes.
  pub custom: Option<CustomRange>,
  pub resolutions_dpi: Vec<u32>,
  /// media-source keywords such as `main` or `by-pass-tray`.
  pub media_sources: Vec<String>,
  /// media-type keywords such as `stationery` or `envelope`.
  pub media_types: Vec<String>,
  pub default_media: Option<Media>,
}

/// A paper size with the printer's unprintable margins.
#[derive(Clone, Debug, PartialEq)]
pub struct Media {
  /// The PWG keyword, e.g. `na_letter_8.5x11in`, when the printer names the size.
  pub keyword: Option<String>,
  /// Hundredths of a millimetre, portrait as IPP reports.
  pub width_hmm: i32,
  pub height_hmm: i32,
  /// Zero when unknown.
  pub margins_hmm: Margins,
}

/// Unprintable margins in hundredths of a millimetre.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Margins {
  pub top: i32,
  pub right: i32,
  pub bottom: i32,
  pub left: i32,
}

impl Margins {
  pub fn is_zero(&self) -> bool {
    *self == Margins::default()
  }
}

/// The range of custom sizes a printer accepts, in hundredths of a millimetre.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CustomRange {
  pub min_width_hmm: i32,
  pub max_width_hmm: i32,
  pub min_height_hmm: i32,
  pub max_height_hmm: i32,
}

/// How to print a document. The page size is sent as media-col, so it need not be one of the printer's names.
#[derive(Clone, Debug, PartialEq)]
pub struct JobOptions {
  pub title: String,
  pub width_hmm: i32,
  pub height_hmm: i32,
  /// A media-source keyword from `Capabilities::media_sources`; `None` leaves it to the printer.
  pub media_source: Option<String>,
  /// A media-type keyword from `Capabilities::media_types`; `None` leaves it to the printer.
  pub media_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct JobStatus {
  pub state: JobState,
  /// job-state-reasons keywords such as `job-printing`, without the `none` placeholder.
  pub reasons: Vec<String>,
  pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState {
  Pending,
  Held,
  Processing,
  Stopped,
  Canceled,
  Aborted,
  Completed,
}

impl PrinterState {
  /// Maps the printer-state enum; values outside the standard three count as stopped.
  fn from_ipp(value: i32) -> PrinterState {
    match value {
      3 => PrinterState::Idle,
      4 => PrinterState::Processing,
      _ => PrinterState::Stopped,
    }
  }
}

impl fmt::Display for PrinterState {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(match self {
      PrinterState::Idle => "idle",
      PrinterState::Processing => "printing",
      PrinterState::Stopped => "stopped",
    })
  }
}

impl JobState {
  /// Maps the job-state enum (RFC 8011 section 5.3.7).
  fn from_ipp(value: i32) -> Option<JobState> {
    Some(match value {
      3 => JobState::Pending,
      4 => JobState::Held,
      5 => JobState::Processing,
      6 => JobState::Stopped,
      7 => JobState::Canceled,
      8 => JobState::Aborted,
      9 => JobState::Completed,
      _ => return None,
    })
  }

  /// Whether the job has reached a final state and will not change again.
  pub fn is_finished(&self) -> bool {
    matches!(self, JobState::Canceled | JobState::Aborted | JobState::Completed)
  }
}

impl fmt::Display for JobState {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(match self {
      JobState::Pending => "waiting",
      JobState::Held => "held",
      JobState::Processing => "printing",
      JobState::Stopped => "stopped",
      JobState::Canceled => "canceled",
      JobState::Aborted => "aborted",
      JobState::Completed => "completed",
    })
  }
}

impl CupsClient {
  /// The CUPS server on this machine.
  pub fn local() -> Self {
    Self::with_uri(LOCAL_CUPS)
  }

  /// A client for another server, or for a single IPP printer (such as `ippeveprinter`) addressed directly.
  /// Only `printers()` uses this URI; the other calls go to the printer URI they are given.
  pub fn with_uri(uri: &str) -> Self {
    CupsClient {
      base_uri: uri.trim().to_owned(),
    }
  }

  /// Lists the queues CUPS knows about (CUPS-Get-Printers). Works against a CUPS server only.
  pub fn printers(&self) -> Result<Vec<PrinterInfo>, String> {
    const ACTION: &str = "list printers";
    let uri = parse_uri(&self.base_uri, ACTION)?;
    let mut request = IppRequestResponse::new(IppVersion::v1_1(), Operation::CupsGetPrinters, None)
      .map_err(|e| format!("Couldn't {ACTION}: {e}"))?;
    add_operation_attribute(&mut request, requested_attributes(PRINTER_INFO_ATTRS));
    add_operation_attribute(&mut request, requesting_user_name());
    let response = match send(&uri, request, ACTION, QUERY_TIMEOUT) {
      Ok(response) => response,
      // CUPS answers client-error-not-found when no queues are set up.
      Err(IppFailure::Status(0x0406, _)) => return Ok(Vec::new()),
      Err(e) => return Err(e.into_message()),
    };
    Ok(
      response
        .attributes()
        .groups_of(DelimiterTag::PrinterAttributes)
        .map(|group| attrs::printer_info(group, ""))
        .filter(|info| !info.name.is_empty() || !info.uri.is_empty())
        .collect(),
    )
  }

  /// Reads a printer's state and capabilities (Get-Printer-Attributes).
  pub fn printer(&self, printer_uri: &str) -> Result<(PrinterInfo, Capabilities), String> {
    const ACTION: &str = "read the printer's settings";
    let uri = parse_uri(printer_uri, ACTION)?;
    let request = IppOperationBuilder::get_printer_attributes(uri.clone())
      .attributes(PRINTER_INFO_ATTRS.iter().chain(CAPABILITY_ATTRS))
      .build()
      .map_err(|e| format!("Couldn't {ACTION}: {e}"))?
      .into_ipp_request();
    let response = send(&uri, request, ACTION, QUERY_TIMEOUT).map_err(IppFailure::into_message)?;
    let group = response
      .attributes()
      .first_of(DelimiterTag::PrinterAttributes)
      .ok_or_else(|| format!("Couldn't {ACTION}: the printer sent no attributes"))?;
    Ok((attrs::printer_info(group, printer_uri), attrs::capabilities(group)))
  }

  /// Submits a PDF (Print-Job) and returns the job id. The page size goes out as media-col with scaling off,
  /// so the printer neither swaps the paper for a named size nor rescales the page.
  pub fn print_pdf(&self, printer_uri: &str, pdf: Vec<u8>, job: &JobOptions) -> Result<i32, String> {
    const ACTION: &str = "send the print job";
    let uri = parse_uri(printer_uri, ACTION)?;
    let (width, height) = (job.width_hmm, job.height_hmm);
    if width <= 0 || height <= 0 {
      return Err(format!("Couldn't {ACTION}: the page size {width}x{height} is invalid"));
    }
    let media_col = media_col(job).map_err(|e| format!("Couldn't {ACTION}: {e}"))?;
    let request = IppOperationBuilder::print_job(uri.clone(), IppPayload::new(Cursor::new(pdf)))
      .user_name(user_name())
      .job_title(truncate(&job.title, IppName::max()))
      .document_format("application/pdf")
      .attribute(IppAttribute::new(attr_name("media-col"), media_col))
      .attribute(IppAttribute::new(attr_name("print-scaling"), IppValue::Keyword(keyword("none"))))
      // 3 is portrait: the PDF page already has the paper's shape.
      .attribute(IppAttribute::new(IppAttributeName::ORIENTATION_REQUESTED, IppValue::Enum(3)))
      .attribute(IppAttribute::new(IppAttributeName::COPIES, IppValue::Integer(1)))
      .build()
      .map_err(|e| format!("Couldn't {ACTION}: {e}"))?
      .into_ipp_request();
    let response = send(&uri, request, ACTION, PRINT_TIMEOUT).map_err(IppFailure::into_message)?;
    response
      .attributes()
      .groups_of(DelimiterTag::JobAttributes)
      .find_map(|group| group.get(IppAttribute::JOB_ID))
      .and_then(|attr| attrs::integer(attr.value()))
      .ok_or_else(|| format!("Couldn't {ACTION}: the printer accepted it but sent no job id"))
  }

  /// Reads a job's state (Get-Job-Attributes).
  pub fn job(&self, printer_uri: &str, job_id: i32) -> Result<JobStatus, String> {
    const ACTION: &str = "check the print job";
    let uri = parse_uri(printer_uri, ACTION)?;
    let mut request = IppOperationBuilder::get_job_attributes(uri.clone(), job_id)
      .user_name(user_name())
      .build()
      .map_err(|e| format!("Couldn't {ACTION}: {e}"))?
      .into_ipp_request();
    add_operation_attribute(&mut request, requested_attributes(JOB_STATUS_ATTRS));
    let response = send(&uri, request, ACTION, QUERY_TIMEOUT).map_err(IppFailure::into_message)?;
    let group = response
      .attributes()
      .first_of(DelimiterTag::JobAttributes)
      .ok_or_else(|| format!("Couldn't {ACTION}: the printer sent no job attributes"))?;
    attrs::job_status(group).map_err(|e| format!("Couldn't {ACTION}: {e}"))
  }

  /// Cancels a job (Cancel-Job). CUPS's default policy demands a password for this over TCP, which shows up
  /// as an authentication error.
  pub fn cancel(&self, printer_uri: &str, job_id: i32) -> Result<(), String> {
    const ACTION: &str = "cancel the print job";
    let uri = parse_uri(printer_uri, ACTION)?;
    let request = IppOperationBuilder::cancel_job(uri.clone(), job_id)
      .user_name(user_name())
      .build()
      .map_err(|e| format!("Couldn't {ACTION}: {e}"))?
      .into_ipp_request();
    match send(&uri, request, ACTION, QUERY_TIMEOUT) {
      Ok(_) => Ok(()),
      // CUPS's own `cancel` authenticates as this user over the local socket, which the default policy
      // accepts without a password.
      Err(_) if is_local_cups(&uri) && cancel_with_cups_command(job_id) => {
        log::info!("Cancel-Job over IPP failed, cancelled with the cancel command instead");
        Ok(())
      },
      Err(failure) => Err(failure.into_message()),
    }
  }
}

fn is_local_cups(uri: &Uri) -> bool {
  matches!(uri.host(), Some("localhost" | "127.0.0.1" | "[::1]" | "::1"))
    && uri.port_u16().is_none_or(|port| port == 631)
}

/// Runs `cancel <job-id>`; true if it succeeded.
fn cancel_with_cups_command(job_id: i32) -> bool {
  std::process::Command::new("cancel")
    .arg(job_id.to_string())
    .stdin(std::process::Stdio::null())
    .output()
    .is_ok_and(|output| output.status.success())
}

fn attr_name(name: &'static str) -> IppName {
  IppNameLiteral::const_new(name).into()
}

fn keyword(value: &'static str) -> IppKeyword {
  IppKeywordLiteral::const_new(value).into()
}

/// media-col = {media-size = {x-dimension, y-dimension}, media-source?, media-type?}.
fn media_col(job: &JobOptions) -> Result<IppValue, String> {
  let size = BTreeMap::from([
    (attr_name("x-dimension"), IppValue::Integer(job.width_hmm)),
    (attr_name("y-dimension"), IppValue::Integer(job.height_hmm)),
  ]);
  let mut col = BTreeMap::from([(attr_name("media-size"), IppValue::Collection(size))]);
  for (name, value) in [("media-source", &job.media_source), ("media-type", &job.media_type)] {
    if let Some(value) = value {
      let value = IppKeyword::new(value.as_str()).map_err(|e| format!("bad {name} {value:?}: {e}"))?;
      col.insert(attr_name(name), IppValue::Keyword(value));
    }
  }
  Ok(IppValue::Collection(col))
}

fn requested_attributes(names: &[&'static str]) -> IppAttribute {
  let names = names.iter().map(|&n| IppValue::Keyword(keyword(n))).collect();
  IppAttribute::new(IppAttributeName::REQUESTED_ATTRIBUTES, IppValue::Array(names))
}

fn requesting_user_name() -> IppAttribute {
  let name = IppName::new_truncated(truncate(&user_name(), IppName::max()));
  IppAttribute::new(
    IppAttributeName::REQUESTING_USER_NAME,
    IppValue::NameWithoutLanguage(name),
  )
}

fn add_operation_attribute(request: &mut IppRequestResponse, attribute: IppAttribute) {
  request
    .attributes_mut()
    .add(DelimiterTag::OperationAttributes, attribute);
}

/// The login name CUPS records as the job owner.
fn user_name() -> String {
  std::env::var("USER")
    .ok()
    .filter(|u| !u.is_empty())
    .unwrap_or_else(|| "lettergen".to_owned())
}

/// Cuts `s` to at most `max` bytes without splitting a character.
fn truncate(s: &str, max: usize) -> String {
  let mut end = s.len().min(max);
  while !s.is_char_boundary(end) {
    end -= 1;
  }
  s[..end].to_owned()
}

/// Parses an ipp:// or http:// URI. The ipp crate is built without TLS, so ipps:// is refused up front.
fn parse_uri(uri: &str, action: &str) -> Result<Uri, String> {
  let parsed: Uri = uri
    .parse()
    .map_err(|_| format!("Couldn't {action}: {uri:?} isn't a valid printer address"))?;
  match parsed.scheme_str() {
    Some("ipp" | "http") if parsed.host().is_some() => Ok(parsed),
    Some("ipps" | "https") => Err(format!(
      "Couldn't {action}: encrypted printer addresses ({uri}) aren't supported"
    )),
    _ => Err(format!("Couldn't {action}: {uri:?} isn't an ipp:// printer address")),
  }
}

/// `host:port` for messages, with IPP's default port filled in.
fn server(uri: &Uri) -> String {
  let host = uri.host().unwrap_or("localhost");
  let default_port = if uri.scheme_str() == Some("http") { 80 } else { 631 };
  format!("{host}:{}", uri.port_u16().unwrap_or(default_port))
}

enum IppFailure {
  /// The printer answered with an IPP error status; the message is ready for the user.
  Status(u16, String),
  /// The request never got an IPP answer.
  Transport(String),
}

impl IppFailure {
  fn into_message(self) -> String {
    match self {
      IppFailure::Status(_, message) | IppFailure::Transport(message) => message,
    }
  }
}

/// Posts `request` to `target` and checks the IPP status.
fn send(
  target: &Uri,
  request: IppRequestResponse,
  action: &str,
  timeout: Duration,
) -> Result<IppRequestResponse, IppFailure> {
  let client = IppClient::builder(target.clone()).request_timeout(timeout).build();
  let response = client
    .send(request)
    .map_err(|e| IppFailure::Transport(transport_error(target, action, e)))?;
  let status = response.header().operation_or_status as u16;
  // 0x0000-0x00ff are the successful-ok family.
  if status <= 0x00ff {
    return Ok(response);
  }
  let operation = response.attributes().first_of(DelimiterTag::OperationAttributes);
  let detail = operation
    .and_then(|group| group.get(IppAttribute::STATUS_MESSAGE))
    .and_then(|attr| attrs::text(attr.value()))
    .filter(|m| !m.is_empty());
  let mut message = format!("Couldn't {action}: {}", status_text(status));
  if let Some(detail) = detail {
    message.push_str(&format!(" ({detail})"));
  }
  let unsupported: Vec<&str> = response
    .attributes()
    .groups_of(DelimiterTag::UnsupportedAttributes)
    .flat_map(|group| group.attributes())
    .map(|attr| attr.name().as_str())
    .collect();
  if !unsupported.is_empty() {
    message.push_str(&format!(". Unsupported: {}", unsupported.join(", ")));
  }
  Err(IppFailure::Status(status, message))
}

fn transport_error(target: &Uri, action: &str, error: IppError) -> String {
  let server = server(target);
  match error {
    IppError::ClientError(ureq::Error::Io(e)) if e.kind() == ErrorKind::ConnectionRefused => {
      if server.ends_with(":631") {
        format!("CUPS isn't running on {server}")
      } else {
        format!("Nothing is listening on {server} (connection refused)")
      }
    },
    IppError::ClientError(ureq::Error::StatusCode(code)) => format!("Couldn't {action}: {}", http_status_text(code)),
    IppError::ClientError(ureq::Error::HostNotFound) => {
      format!(
        "Couldn't {action}: the printer's host {} wasn't found",
        target.host().unwrap_or_default()
      )
    },
    IppError::ClientError(ureq::Error::Timeout(_)) => format!("Couldn't {action}: {server} took too long to answer"),
    IppError::ClientError(ureq::Error::ConnectionFailed) => format!("Couldn't {action}: couldn't connect to {server}"),
    IppError::ClientError(e) => format!("Couldn't {action}: error talking to {server}: {e}"),
    IppError::ParseError(e) => format!("Couldn't {action}: {server} sent a reply that isn't valid IPP ({e})"),
    e => format!("Couldn't {action}: {e}"),
  }
}

fn http_status_text(code: u16) -> String {
  match code {
    400 => "the server rejected the request (HTTP 400 Bad Request)".to_owned(),
    401 => "the server wants a user name and password for this (HTTP 401)".to_owned(),
    403 => "the server refused (HTTP 403 Forbidden)".to_owned(),
    404 => "there is no such printer (HTTP 404)".to_owned(),
    413 => "the document is too large for the server (HTTP 413)".to_owned(),
    426 => "the server only accepts encrypted connections, which lettergen doesn't support (HTTP 426)".to_owned(),
    500..=599 => format!("the server failed (HTTP {code})"),
    _ => format!("the server answered HTTP {code}"),
  }
}

/// Words for IPP status codes (RFC 8011 appendix B, plus the common extensions).
fn status_text(status: u16) -> String {
  let text = match status {
    0x0400 => "the printer couldn't understand the request",
    0x0401 => "the printer refused the request",
    0x0402 => "the printer wants a user name and password",
    0x0403 => "you aren't allowed to do that on this printer",
    0x0404 => "the printer can't do that right now",
    0x0405 => "the printer timed out waiting for data",
    0x0406 => "the printer or job doesn't exist",
    0x0407 => "the printer or job is gone",
    0x0408 => "the request is too large",
    0x0409 => "a value in the request is too long",
    0x040A => "the printer doesn't accept PDF documents",
    0x040B => "the printer doesn't support the requested options (paper size, tray or paper type)",
    0x040C => "the printer doesn't support that kind of address",
    0x040D => "the printer doesn't support the character set",
    0x040E => "the requested options conflict",
    0x040F | 0x0410 => "the printer couldn't decompress the document",
    0x0411 => "the printer couldn't read the document",
    0x0412 => "the printer couldn't fetch the document",
    0x0500 => "the printer had an internal error",
    0x0501 => "the printer doesn't support this operation",
    0x0502 => "the print service is unavailable",
    0x0503 => "the printer doesn't support this IPP version",
    0x0504 => "the printer reported a device error",
    0x0505 => "the printer had a temporary error; try again",
    0x0506 => "the printer isn't accepting jobs",
    0x0507 => "the printer is busy; try again shortly",
    0x0508 => "the job was canceled",
    0x0509 => "the printer doesn't support multiple-document jobs",
    _ => return format!("the printer answered with IPP error 0x{status:04x}"),
  };
  format!("{text} (IPP status 0x{status:04x})")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parses_printer_uris() {
    assert!(parse_uri("ipp://localhost:631/printers/Canon_TS300", "x").is_ok());
    assert!(parse_uri("http://localhost:8000/ipp/print", "x").is_ok());
    assert!(
      parse_uri("ipps://localhost/printers/x", "x")
        .unwrap_err()
        .contains("encrypted")
    );
    assert!(parse_uri("Canon_TS300", "x").is_err());
    assert!(parse_uri("ipp:///printers/x", "x").is_err());
    assert_eq!(
      server(&parse_uri("ipp://localhost/printers/x", "x").unwrap()),
      "localhost:631"
    );
  }

  #[test]
  fn truncates_on_char_boundaries() {
    assert_eq!(truncate("abc", 5), "abc");
    assert_eq!(truncate("héllo", 2), "h");
    assert_eq!(truncate("héllo", 3), "hé");
  }

  #[test]
  fn media_col_layout() {
    let job = JobOptions {
      title: "t".into(),
      width_hmm: 13335,
      height_hmm: 18415,
      media_source: Some("by-pass-tray".into()),
      media_type: None,
    };
    let IppValue::Collection(col) = media_col(&job).unwrap() else {
      panic!("not a collection")
    };
    assert_eq!(
      col.keys().map(|k| k.as_str()).collect::<Vec<_>>(),
      ["media-size", "media-source"]
    );
    let size = col["media-size"].as_collection().unwrap();
    assert_eq!(size["x-dimension"], IppValue::Integer(13335));
    assert_eq!(size["y-dimension"], IppValue::Integer(18415));
    assert_eq!(col["media-source"], IppValue::Keyword(keyword("by-pass-tray")));
  }

  #[test]
  fn connection_refused_names_cups() {
    // Port 9 (discard) on loopback is closed on any sane machine.
    let err = CupsClient::local()
      .job("ipp://127.0.0.1:9/printers/none", 1)
      .unwrap_err();
    assert_eq!(err, "Nothing is listening on 127.0.0.1:9 (connection refused)");
    let refused = IppError::ClientError(ureq::Error::Io(ErrorKind::ConnectionRefused.into()));
    let target = parse_uri(LOCAL_CUPS, "x").unwrap();
    assert_eq!(
      transport_error(&target, "x", refused),
      "CUPS isn't running on localhost:631"
    );
  }

  #[test]
  fn status_messages() {
    assert_eq!(
      status_text(0x0506),
      "the printer isn't accepting jobs (IPP status 0x0506)"
    );
    assert_eq!(status_text(0x0999), "the printer answered with IPP error 0x0999");
  }
}
