//! Tests against live IPP servers, ignored by default. Run them with `cargo test printing -- --ignored`.
//!
//! Job tests go to a throwaway `ippeveprinter` started on a free port, never to the system CUPS: a real
//! printer is attached there. The CUPS test only reads. Set `LETTERGEN_IPPEVEPRINTER` to pick the binary;
//! otherwise it comes from `PATH` or `/run/current-system/sw/bin`.

use std::fs;
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use ipp::attribute::IppAttributeGroup;
use printpdf::{Mm, PdfDocument, PdfPage, PdfSaveOptions};

use super::*;

/// ippeveprinter's built-in media lacks a custom range and media-col in job-creation-attributes-supported,
/// so it gets its own: Letter (bordered and borderless), #10, A4 (keyword only) and 3x5in to 8.5x14in custom.
/// `-a` and `-f` are mutually exclusive, so the document formats live here too.
const EVE_ATTRIBUTES: &str = r#"
ATTR mimeMediaType document-format-supported application/pdf,application/octet-stream
ATTR keyword media-supported na_letter_8.5x11in,na_number-10_4.125x9.5in,iso_a4_210x297mm,custom_min_76.2x127mm,custom_max_215.9x355.6mm
ATTR keyword media-default na_letter_8.5x11in
ATTR collection media-col-database {
  MEMBER collection media-size { MEMBER integer x-dimension 21590 MEMBER integer y-dimension 27940 }
  MEMBER keyword media-size-name na_letter_8.5x11in
  MEMBER integer media-top-margin 0 MEMBER integer media-bottom-margin 0
  MEMBER integer media-left-margin 0 MEMBER integer media-right-margin 0
},{
  MEMBER collection media-size { MEMBER integer x-dimension 21590 MEMBER integer y-dimension 27940 }
  MEMBER keyword media-size-name na_letter_8.5x11in
  MEMBER integer media-top-margin 423 MEMBER integer media-bottom-margin 423
  MEMBER integer media-left-margin 318 MEMBER integer media-right-margin 318
},{
  MEMBER collection media-size { MEMBER integer x-dimension 10477 MEMBER integer y-dimension 24130 }
  MEMBER keyword media-size-name na_number-10_4.125x9.5in
  MEMBER integer media-top-margin 300 MEMBER integer media-bottom-margin 300
  MEMBER integer media-left-margin 300 MEMBER integer media-right-margin 300
},{
  MEMBER collection media-size { MEMBER rangeOfInteger x-dimension 7620-21590 MEMBER rangeOfInteger y-dimension 12700-35560 }
  MEMBER integer media-top-margin 300 MEMBER integer media-bottom-margin 300
  MEMBER integer media-left-margin 300 MEMBER integer media-right-margin 300
}
ATTR collection media-col-default {
  MEMBER collection media-size { MEMBER integer x-dimension 21590 MEMBER integer y-dimension 27940 }
  MEMBER keyword media-size-name na_letter_8.5x11in
  MEMBER integer media-top-margin 423 MEMBER integer media-bottom-margin 423
  MEMBER integer media-left-margin 318 MEMBER integer media-right-margin 318
  MEMBER keyword media-source main
  MEMBER keyword media-type stationery
}
ATTR collection media-size-supported {
  MEMBER integer x-dimension 21590 MEMBER integer y-dimension 27940
},{
  MEMBER integer x-dimension 10477 MEMBER integer y-dimension 24130
},{
  MEMBER integer x-dimension 21000 MEMBER integer y-dimension 29700
},{
  MEMBER rangeOfInteger x-dimension 7620-21590 MEMBER rangeOfInteger y-dimension 12700-35560
}
ATTR keyword media-source-supported auto,main,manual,envelope
ATTR keyword media-type-supported auto,stationery,envelope,cardstock
ATTR integer media-top-margin-supported 0,300,423
ATTR integer media-bottom-margin-supported 0,300,423
ATTR integer media-left-margin-supported 0,300,318
ATTR integer media-right-margin-supported 0,300,318
ATTR keyword print-scaling-supported auto,auto-fit,fill,fit,none
ATTR keyword print-scaling-default auto
ATTR resolution printer-resolution-supported 300dpi,600dpi
ATTR resolution printer-resolution-default 600dpi
ATTR enum orientation-requested-supported 3,4,5,6
ATTR enum orientation-requested-default 3
ATTR rangeOfInteger copies-supported 1-99
ATTR integer copies-default 1
ATTR keyword job-creation-attributes-supported copies,job-name,media,media-col,orientation-requested,print-scaling,printer-resolution
ATTR text printer-make-and-model "Lettergen Test Printer"
"#;

/// A throwaway ippeveprinter; dropping it kills the process and removes its directory, unless the test failed.
pub(crate) struct EvePrinter {
  child: Child,
  dir: PathBuf,
  pub(crate) uri: String,
}

impl EvePrinter {
  /// Starts a printer whose jobs each take `job_seconds` to "print" and are kept in the spool directory.
  pub(crate) fn start(name: &str, job_seconds: u32) -> EvePrinter {
    static STARTED: AtomicUsize = AtomicUsize::new(0);
    let n = STARTED.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("lettergen-ippeveprinter-{}-{n}", std::process::id()));
    fs::create_dir_all(dir.join("spool")).unwrap();
    fs::write(dir.join("attributes.conf"), EVE_ATTRIBUTES).unwrap();
    // ippeveprinter runs this with the spooled file and holds the job in processing until it exits.
    let command = dir.join("print.sh");
    fs::write(&command, format!("#!/bin/sh\nsleep {job_seconds}\n")).unwrap();
    fs::set_permissions(&command, fs::Permissions::from_mode(0o755)).unwrap();

    let port = free_port();
    let child = Command::new(ippeveprinter())
      .args(["-r", "off", "-n", "localhost", "-k", "-v", "-p", &port.to_string()])
      .arg("-d")
      .arg(dir.join("spool"))
      .arg("-a")
      .arg(dir.join("attributes.conf"))
      .arg("-c")
      .arg(&command)
      .arg(name)
      .stdin(Stdio::null())
      .stdout(Stdio::null())
      .stderr(fs::File::create(dir.join("ippeveprinter.log")).unwrap())
      .spawn()
      .expect("couldn't start ippeveprinter; set LETTERGEN_IPPEVEPRINTER");
    let mut printer = EvePrinter {
      child,
      dir,
      uri: format!("ipp://localhost:{port}/ipp/print"),
    };
    assert!(!printer.uri.contains(":631/"), "refusing to test against the CUPS port");

    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(("localhost", port)).is_err() {
      if let Some(status) = printer.child.try_wait().unwrap() {
        panic!("ippeveprinter exited with {status}: {}", printer.log());
      }
      assert!(
        Instant::now() < deadline,
        "ippeveprinter didn't start listening: {}",
        printer.log()
      );
      sleep(Duration::from_millis(50));
    }
    printer
  }

  fn log(&self) -> String {
    fs::read_to_string(self.dir.join("ippeveprinter.log")).unwrap_or_default()
  }

  /// The spooled PDF of a job: ippeveprinter names it `<job-id>-<job-name>.pdf`, next to a `.prn` holding the
  /// print command's output.
  pub(crate) fn spooled_pdf(&self, job_id: i32) -> Option<PathBuf> {
    let prefix = format!("{job_id}-");
    fs::read_dir(self.dir.join("spool"))
      .unwrap()
      .map(|entry| entry.unwrap().path())
      .find(|path| {
        path.extension().is_some_and(|ext| ext == "pdf")
          && path.file_name().unwrap().to_string_lossy().starts_with(&prefix)
      })
  }
}

impl Drop for EvePrinter {
  fn drop(&mut self) {
    let _ = self.child.kill();
    let _ = self.child.wait();
    if std::thread::panicking() {
      eprintln!("ippeveprinter files kept in {}", self.dir.display());
    } else {
      let _ = fs::remove_dir_all(&self.dir);
    }
  }
}

fn ippeveprinter() -> PathBuf {
  if let Some(path) = std::env::var_os("LETTERGEN_IPPEVEPRINTER") {
    return path.into();
  }
  std::env::var_os("PATH")
    .iter()
    .flat_map(std::env::split_paths)
    .map(|dir| dir.join("ippeveprinter"))
    .find(|path| path.is_file())
    .unwrap_or_else(|| "/run/current-system/sw/bin/ippeveprinter".into())
}

fn free_port() -> u16 {
  TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// A blank one-page PDF of the given size in inches.
fn blank_pdf(width_in: f32, height_in: f32) -> Vec<u8> {
  let page = PdfPage::new(Mm(width_in * 25.4), Mm(height_in * 25.4), Vec::new());
  let mut doc = PdfDocument::new("lettergen test");
  doc
    .with_pages(vec![page])
    .save(&PdfSaveOptions::default(), &mut Vec::new())
}

fn wait_until_finished(client: &CupsClient, uri: &str, job_id: i32) -> JobStatus {
  let deadline = Instant::now() + Duration::from_secs(30);
  loop {
    let status = client.job(uri, job_id).unwrap();
    if status.state.is_finished() {
      return status;
    }
    assert!(Instant::now() < deadline, "job {job_id} never finished: {status:?}");
    sleep(Duration::from_millis(200));
  }
}

/// All of a job's attributes, read with the ipp crate directly.
fn job_attributes(uri: &str, job_id: i32) -> IppAttributeGroup {
  let uri: Uri = uri.parse().unwrap();
  let request = IppOperationBuilder::get_job_attributes(uri.clone(), job_id)
    .user_name(user_name())
    .build()
    .unwrap();
  let response = IppClient::new(uri).send(request).unwrap();
  response
    .attributes()
    .first_of(DelimiterTag::JobAttributes)
    .unwrap()
    .clone()
}

fn envelope_job() -> JobOptions {
  JobOptions {
    title: "lettergen test envelope".to_owned(),
    // 5.25x7.25in: inside the custom range, not a named size.
    width_hmm: 13335,
    height_hmm: 18415,
    media_source: Some("envelope".to_owned()),
    media_type: Some("envelope".to_owned()),
  }
}

#[test]
#[ignore = "starts ippeveprinter; run with --ignored"]
fn ippeveprinter_print_job() {
  let eve = EvePrinter::start("lettergen print test", 1);
  let client = CupsClient::with_uri(&eve.uri);

  let (info, caps) = client.printer(&eve.uri).unwrap();
  assert_eq!(info.name, "lettergen print test");
  assert_eq!(info.uri, eve.uri);
  assert_eq!(info.make_model, "Lettergen Test Printer");
  assert_eq!(info.state, PrinterState::Idle);
  assert!(info.accepting && info.reasons.is_empty(), "{info:?}");
  assert!(
    info.uuid.as_deref().is_some_and(|u| u.starts_with("urn:uuid:")),
    "{info:?}"
  );

  let letter = Media {
    keyword: Some("na_letter_8.5x11in".to_owned()),
    width_hmm: 21590,
    height_hmm: 27940,
    margins_hmm: Margins {
      top: 423,
      right: 318,
      bottom: 423,
      left: 318,
    },
  };
  let envelope = Media {
    keyword: Some("na_number-10_4.125x9.5in".to_owned()),
    width_hmm: 10477,
    height_hmm: 24130,
    margins_hmm: Margins {
      top: 300,
      right: 300,
      bottom: 300,
      left: 300,
    },
  };
  let a4 = Media {
    keyword: Some("iso_a4_210x297mm".to_owned()),
    width_hmm: 21000,
    height_hmm: 29700,
    margins_hmm: Margins::default(),
  };
  assert_eq!(caps.media, [letter.clone(), envelope, a4]);
  assert_eq!(
    caps.custom,
    Some(CustomRange {
      min_width_hmm: 7620,
      max_width_hmm: 21590,
      min_height_hmm: 12700,
      max_height_hmm: 35560
    })
  );
  assert_eq!(caps.resolutions_dpi, [300, 600]);
  assert_eq!(caps.media_sources, ["auto", "main", "manual", "envelope"]);
  assert_eq!(caps.media_types, ["auto", "stationery", "envelope", "cardstock"]);
  assert_eq!(caps.default_media, Some(letter));

  let pdf = blank_pdf(5.25, 7.25);
  let job_id = client.print_pdf(&eve.uri, pdf.clone(), &envelope_job()).unwrap();
  let status = wait_until_finished(&client, &eve.uri, job_id);
  assert_eq!(status.state, JobState::Completed, "{status:?}");

  let spooled = eve.spooled_pdf(job_id).expect("no spooled PDF");
  assert_eq!(
    fs::read(&spooled).unwrap(),
    pdf,
    "{} differs from the PDF sent",
    spooled.display()
  );

  // The job attributes as the printer stored them.
  let job = job_attributes(&eve.uri, job_id);
  let value = |name: &str| {
    job
      .get(name)
      .unwrap_or_else(|| panic!("no {name} in {job:?}"))
      .value()
      .clone()
  };
  let media_col = value("media-col");
  let media_col = media_col.as_collection().unwrap();
  let size = media_col["media-size"].as_collection().unwrap();
  assert_eq!(
    (&size["x-dimension"], &size["y-dimension"]),
    (&IppValue::Integer(13335), &IppValue::Integer(18415))
  );
  assert_eq!(attrs::text(&media_col["media-source"]), Some("envelope"));
  assert_eq!(attrs::text(&media_col["media-type"]), Some("envelope"));
  assert_eq!(attrs::text(&value("print-scaling")), Some("none"));
  assert_eq!(value("orientation-requested"), IppValue::Enum(3));
  assert_eq!(value("copies"), IppValue::Integer(1));
  assert_eq!(attrs::text(&value("job-name")), Some("lettergen test envelope"));
  assert_eq!(
    attrs::text(&value("job-originating-user-name")),
    Some(user_name().as_str())
  );
  assert_eq!(attrs::text(&value("document-format-supplied")), Some("application/pdf"));
}

#[test]
#[ignore = "starts ippeveprinter; run with --ignored"]
fn ippeveprinter_cancel_job() {
  let eve = EvePrinter::start("lettergen cancel test", 4);
  let client = CupsClient::with_uri(&eve.uri);

  let job_id = client
    .print_pdf(&eve.uri, blank_pdf(5.25, 7.25), &envelope_job())
    .unwrap();
  let before = client.job(&eve.uri, job_id).unwrap();
  assert!(
    matches!(before.state, JobState::Pending | JobState::Processing),
    "{before:?}"
  );

  // ippeveprinter takes only one job at a time.
  let busy = client
    .print_pdf(&eve.uri, blank_pdf(5.25, 7.25), &envelope_job())
    .unwrap_err();
  assert!(
    busy.starts_with("Couldn't send the print job: the printer is busy"),
    "{busy}"
  );

  client.cancel(&eve.uri, job_id).unwrap();
  let status = wait_until_finished(&client, &eve.uri, job_id);
  assert_eq!(status.state, JobState::Canceled, "{status:?}");

  let again = client.cancel(&eve.uri, job_id).unwrap_err();
  assert!(again.starts_with("Couldn't cancel the print job: "), "{again}");
  let missing = client.job(&eve.uri, job_id + 100).unwrap_err();
  assert!(
    missing.starts_with("Couldn't check the print job: the printer or job doesn't exist"),
    "{missing}"
  );
  let not_cups = client.printers().unwrap_err();
  assert!(not_cups.starts_with("Couldn't list printers: "), "{not_cups}");
}

#[test]
#[ignore = "reads the local CUPS server (read-only); run with --ignored"]
fn local_cups_read_only() {
  // Only CUPS-Get-Printers and Get-Printer-Attributes: nothing here may touch jobs on the real queue.
  let client = CupsClient::local();
  let printers = client.printers().unwrap();
  let canon = printers
    .iter()
    .find(|p| p.name == "Canon_TS300")
    .unwrap_or_else(|| panic!("{printers:#?}"));
  assert_eq!(canon.uri, "ipp://localhost:631/printers/Canon_TS300");
  assert!(canon.uuid.is_some(), "{canon:?}");

  let (info, caps) = client.printer(&canon.uri).unwrap();
  assert_eq!(info.name, "Canon_TS300");
  assert_eq!(info.uuid, canon.uuid);
  let letter = caps
    .media
    .iter()
    .find(|m| m.keyword.as_deref() == Some("na_letter_8.5x11in"))
    .unwrap_or_else(|| panic!("{caps:#?}"));
  assert_eq!((letter.width_hmm, letter.height_hmm), (21590, 27940));
  assert!(!letter.margins_hmm.is_zero(), "{letter:?}");
  assert!(caps.resolutions_dpi.contains(&600), "{caps:?}");
  eprintln!("{info:#?}\n{caps:#?}");
}
