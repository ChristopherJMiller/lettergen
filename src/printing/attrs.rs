//! Turns IPP attribute groups into the module's plain structs. Nothing here does I/O, so it is all unit tested
//! against hand-built attributes.

use std::collections::BTreeMap;

use ipp::attribute::IppAttributeGroup;
use ipp::value::{IppName, IppValue};

use super::{Capabilities, CustomRange, JobState, JobStatus, Margins, Media, PrinterInfo, PrinterState};

/// Two sizes within this many hundredths of a millimetre count as the same paper. PPD-derived sizes are rounded
/// to whole points, so CUPS reports A4 as 20990x29704 next to the `iso_a4_210x297mm` keyword.
const SAME_SIZE_HMM: i32 = 100;

/// A size decoded from a PWG 5101.1 self-describing media keyword such as `na_letter_8.5x11in`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PwgSize {
  Fixed { width_hmm: i32, height_hmm: i32 },
  CustomMin { width_hmm: i32, height_hmm: i32 },
  CustomMax { width_hmm: i32, height_hmm: i32 },
}

/// Decodes the dimensions of a PWG media keyword: `class_name_WxHin` or `class_name_WxHmm`. Keywords with a
/// `custom` class and a `min` or `max` name bound the custom size range.
pub(super) fn parse_pwg_keyword(keyword: &str) -> Option<PwgSize> {
  let mut parts = keyword.split('_');
  let class = parts.next()?;
  let name = parts.next()?;
  // The dimensions are normally the third part, but a size name never parses as dimensions, so scanning also
  // accepts the non-standard two-part `oe_4x6in` form.
  let (width_hmm, height_hmm) = std::iter::once(name).chain(parts).find_map(parse_dimensions)?;
  Some(match (class, name) {
    ("custom", "min") => PwgSize::CustomMin { width_hmm, height_hmm },
    ("custom", "max") => PwgSize::CustomMax { width_hmm, height_hmm },
    _ => PwgSize::Fixed { width_hmm, height_hmm },
  })
}

/// Parses `8.5x11in` or `210x297mm` into hundredths of a millimetre.
fn parse_dimensions(dims: &str) -> Option<(i32, i32)> {
  let (numbers, hmm_per_unit) = match dims.strip_suffix("in") {
    Some(n) => (n, 2540.0),
    None => (dims.strip_suffix("mm")?, 100.0),
  };
  let (width, height) = numbers.split_once('x')?;
  Some((parse_length(width, hmm_per_unit)?, parse_length(height, hmm_per_unit)?))
}

fn parse_length(number: &str, hmm_per_unit: f64) -> Option<i32> {
  // f64::from_str also takes "inf", "1e3" and signs; PWG lengths are plain decimals.
  if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
    return None;
  }
  let hmm = (number.parse::<f64>().ok()? * hmm_per_unit).round();
  (hmm > 0.0 && hmm <= f64::from(i32::MAX)).then_some(hmm as i32)
}

/// Whether a keyword names a borderless variant, as CUPS derives from PPD names like `4x6.bl` or `A4.Borderless`.
fn is_borderless_keyword(keyword: &str) -> bool {
  let keyword = keyword.to_ascii_lowercase();
  [".bl", "borderless", ".fb", "fullbleed"]
    .iter()
    .any(|marker| keyword.contains(marker))
}

/// The values of an attribute: an array's elements, or the single value itself. `IppValue::into_iter` is no use
/// here because it walks a lone collection's members instead of yielding the collection.
pub(super) fn values(value: &IppValue) -> &[IppValue] {
  match value {
    IppValue::Array(items) => items,
    single => std::slice::from_ref(single),
  }
}

pub(super) fn text(value: &IppValue) -> Option<&str> {
  match value {
    IppValue::TextWithoutLanguage(s) => Some(s),
    IppValue::TextWithLanguage { text, .. } => Some(text),
    IppValue::NameWithoutLanguage(s) | IppValue::Keyword(s) | IppValue::MimeMediaType(s) => Some(s),
    IppValue::NameWithLanguage { name, .. } => Some(name),
    IppValue::Uri(s) => Some(s),
    _ => None,
  }
}

pub(super) fn integer(value: &IppValue) -> Option<i32> {
  match value {
    IppValue::Integer(i) | IppValue::Enum(i) => Some(*i),
    _ => None,
  }
}

fn texts(value: Option<&IppValue>) -> Vec<String> {
  value
    .map(values)
    .unwrap_or_default()
    .iter()
    .filter_map(text)
    .map(str::to_owned)
    .collect()
}

/// State reasons without the `none` placeholder, so an empty list means nothing to report.
fn reasons(value: Option<&IppValue>) -> Vec<String> {
  texts(value).into_iter().filter(|r| r != "none").collect()
}

fn get<'a>(group: &'a IppAttributeGroup, name: &str) -> Option<&'a IppValue> {
  group.get(name).map(|attr| attr.value())
}

fn first_text(group: &IppAttributeGroup, name: &str) -> Option<String> {
  get(group, name)
    .and_then(|v| values(v).iter().find_map(text))
    .map(str::to_owned)
}

pub(super) fn printer_info(group: &IppAttributeGroup, fallback_uri: &str) -> PrinterInfo {
  let uris = texts(get(group, "printer-uri-supported"));
  // CUPS and IPP Everywhere printers often list an ipps:// twin; this client speaks plain IPP only.
  let uri = uris.iter().find(|u| u.starts_with("ipp://")).or(uris.first()).cloned();
  PrinterInfo {
    name: first_text(group, "printer-name").unwrap_or_default(),
    uri: uri.unwrap_or_else(|| fallback_uri.to_owned()),
    info: first_text(group, "printer-info").unwrap_or_default(),
    make_model: first_text(group, "printer-make-and-model").unwrap_or_default(),
    uuid: first_text(group, "printer-uuid"),
    state: get(group, "printer-state")
      .and_then(integer)
      .map_or(PrinterState::Idle, PrinterState::from_ipp),
    reasons: reasons(get(group, "printer-state-reasons")),
    message: first_text(group, "printer-state-message").unwrap_or_default(),
    accepting: !matches!(get(group, "printer-is-accepting-jobs"), Some(IppValue::Boolean(false))),
  }
}

pub(super) fn job_status(group: &IppAttributeGroup) -> Result<JobStatus, String> {
  let state = get(group, "job-state")
    .and_then(integer)
    .ok_or("the reply has no job-state")?;
  Ok(JobStatus {
    state: JobState::from_ipp(state).ok_or_else(|| format!("unknown job-state {state}"))?,
    reasons: reasons(get(group, "job-state-reasons")),
    message: first_text(group, "job-state-message").unwrap_or_default(),
  })
}

pub(super) fn capabilities(group: &IppAttributeGroup) -> Capabilities {
  let keywords = texts(get(group, "media-supported"));
  let (database, db_custom) = media_col_database(get(group, "media-col-database"));
  let media = merge_keywords(dedupe(database), &keywords);

  let mut resolutions_dpi: Vec<u32> = get(group, "printer-resolution-supported")
    .map(values)
    .unwrap_or_default()
    .iter()
    .filter_map(resolution_dpi)
    .collect();
  resolutions_dpi.sort_unstable();
  resolutions_dpi.dedup();

  Capabilities {
    default_media: default_media(group, &media),
    custom: db_custom.or_else(|| keyword_custom_range(&keywords)),
    media,
    resolutions_dpi,
    media_sources: texts(get(group, "media-source-supported")),
    media_types: texts(get(group, "media-type-supported")),
  }
}

fn resolution_dpi(value: &IppValue) -> Option<u32> {
  match *value {
    IppValue::Resolution {
      cross_feed, units: 3, ..
    } => u32::try_from(cross_feed).ok(),
    // Dots per centimetre.
    IppValue::Resolution {
      cross_feed, units: 4, ..
    } => Some((f64::from(cross_feed) * 2.54).round() as u32),
    _ => None,
  }
}

/// One media-col collection: a fixed size, or a custom range when either dimension is a rangeOfInteger.
enum MediaCol {
  Fixed(Media),
  Custom(CustomRange),
}

fn member<'a>(col: &'a BTreeMap<IppName, IppValue>, name: &str) -> Option<&'a IppValue> {
  col.get(name)
}

fn parse_media_col(col: &BTreeMap<IppName, IppValue>) -> Option<MediaCol> {
  let size = member(col, "media-size")?.as_collection()?;
  let (x, y) = (member(size, "x-dimension")?, member(size, "y-dimension")?);
  match (x, y) {
    (IppValue::Integer(width_hmm), IppValue::Integer(height_hmm)) => {
      let margin = |name| member(col, name).and_then(integer).unwrap_or(0).max(0);
      Some(MediaCol::Fixed(Media {
        keyword: member(col, "media-size-name").and_then(text).map(str::to_owned),
        width_hmm: *width_hmm,
        height_hmm: *height_hmm,
        margins_hmm: Margins {
          top: margin("media-top-margin"),
          right: margin("media-right-margin"),
          bottom: margin("media-bottom-margin"),
          left: margin("media-left-margin"),
        },
      }))
    },
    _ => {
      let bounds = |v: &IppValue| match *v {
        IppValue::Integer(i) => Some((i, i)),
        IppValue::RangeOfInteger { min, max } => Some((min, max)),
        _ => None,
      };
      let ((min_width_hmm, max_width_hmm), (min_height_hmm, max_height_hmm)) = (bounds(x)?, bounds(y)?);
      Some(MediaCol::Custom(CustomRange {
        min_width_hmm,
        max_width_hmm,
        min_height_hmm,
        max_height_hmm,
      }))
    },
  }
}

/// Splits media-col-database into fixed sizes (in printer order) and the union of any custom ranges.
fn media_col_database(value: Option<&IppValue>) -> (Vec<Media>, Option<CustomRange>) {
  let mut media = Vec::new();
  let mut custom: Option<CustomRange> = None;
  for col in value
    .map(values)
    .unwrap_or_default()
    .iter()
    .filter_map(IppValue::as_collection)
  {
    match parse_media_col(col) {
      Some(MediaCol::Fixed(m)) => media.push(m),
      Some(MediaCol::Custom(range)) => {
        custom = Some(match custom {
          None => range,
          Some(c) => CustomRange {
            min_width_hmm: c.min_width_hmm.min(range.min_width_hmm),
            max_width_hmm: c.max_width_hmm.max(range.max_width_hmm),
            min_height_hmm: c.min_height_hmm.min(range.min_height_hmm),
            max_height_hmm: c.max_height_hmm.max(range.max_height_hmm),
          },
        })
      },
      None => {},
    }
  }
  (media, custom)
}

fn same_size(a: &Media, width_hmm: i32, height_hmm: i32) -> bool {
  (a.width_hmm - width_hmm).abs() <= SAME_SIZE_HMM && (a.height_hmm - height_hmm).abs() <= SAME_SIZE_HMM
}

/// Keeps one entry per paper size, in first-seen order. Printers list a bordered and a borderless entry for the
/// same size; the bordered one wins, since its margins are what the layout must respect.
pub(super) fn dedupe(entries: Vec<Media>) -> Vec<Media> {
  let mut out: Vec<Media> = Vec::with_capacity(entries.len());
  for entry in entries {
    match out.iter_mut().find(|m| same_size(m, entry.width_hmm, entry.height_hmm)) {
      None => out.push(entry),
      Some(kept) if kept.margins_hmm.is_zero() && !entry.margins_hmm.is_zero() => {
        let keyword = kept.keyword.take();
        *kept = Media {
          keyword: entry.keyword.or(keyword),
          ..entry
        };
      },
      Some(kept) => {
        if kept.keyword.is_none() {
          kept.keyword = entry.keyword;
        }
      },
    }
  }
  out
}

/// Names unnamed sizes after a matching media-supported keyword and appends keywords the database lacked.
fn merge_keywords(mut media: Vec<Media>, keywords: &[String]) -> Vec<Media> {
  let fixed: Vec<(&str, i32, i32)> = keywords
    .iter()
    .filter_map(|k| match parse_pwg_keyword(k)? {
      PwgSize::Fixed { width_hmm, height_hmm } => Some((k.as_str(), width_hmm, height_hmm)),
      _ => None,
    })
    .collect();

  for m in media.iter_mut().filter(|m| m.keyword.is_none()) {
    let borderless = m.margins_hmm.is_zero();
    m.keyword = fixed
      .iter()
      .filter(|(_, w, h)| same_size(m, *w, *h))
      .min_by_key(|(k, w, h)| {
        let distance = (m.width_hmm - w).abs() + (m.height_hmm - h).abs();
        (is_borderless_keyword(k) != borderless, distance)
      })
      .map(|(k, ..)| (*k).to_owned());
  }

  for (keyword, width_hmm, height_hmm) in fixed {
    if !media.iter().any(|m| same_size(m, width_hmm, height_hmm)) {
      media.push(Media {
        keyword: Some(keyword.to_owned()),
        width_hmm,
        height_hmm,
        margins_hmm: Margins::default(),
      });
    }
  }
  media
}

fn keyword_custom_range(keywords: &[String]) -> Option<CustomRange> {
  let (mut min, mut max) = (None, None);
  for keyword in keywords {
    match parse_pwg_keyword(keyword) {
      Some(PwgSize::CustomMin { width_hmm, height_hmm }) => min = Some((width_hmm, height_hmm)),
      Some(PwgSize::CustomMax { width_hmm, height_hmm }) => max = Some((width_hmm, height_hmm)),
      _ => {},
    }
  }
  let ((min_width_hmm, min_height_hmm), (max_width_hmm, max_height_hmm)) = (min?, max?);
  Some(CustomRange {
    min_width_hmm,
    max_width_hmm,
    min_height_hmm,
    max_height_hmm,
  })
}

/// media-col-default when the printer gives one, otherwise the media-default keyword looked up in `media`.
fn default_media(group: &IppAttributeGroup, media: &[Media]) -> Option<Media> {
  let keyword = first_text(group, "media-default");
  let col = get(group, "media-col-default")
    .and_then(IppValue::as_collection)
    .and_then(parse_media_col);
  if let Some(MediaCol::Fixed(mut m)) = col {
    if m.keyword.is_none() {
      let matches_default = keyword
        .as_deref()
        .and_then(parse_pwg_keyword)
        .is_some_and(|size| match size {
          PwgSize::Fixed { width_hmm, height_hmm } => same_size(&m, width_hmm, height_hmm),
          _ => false,
        });
      m.keyword = if matches_default {
        keyword
      } else {
        media
          .iter()
          .find(|k| same_size(k, m.width_hmm, m.height_hmm))
          .and_then(|k| k.keyword.clone())
      };
    }
    return Some(m);
  }
  let keyword = keyword?;
  if let Some(m) = media.iter().find(|m| m.keyword.as_deref() == Some(keyword.as_str())) {
    return Some(m.clone());
  }
  match parse_pwg_keyword(&keyword)? {
    PwgSize::Fixed { width_hmm, height_hmm } => Some(
      media
        .iter()
        .find(|m| same_size(m, width_hmm, height_hmm))
        .cloned()
        .unwrap_or(Media {
          keyword: Some(keyword),
          width_hmm,
          height_hmm,
          margins_hmm: Margins::default(),
        }),
    ),
    _ => None,
  }
}

#[cfg(test)]
mod tests {
  use ipp::attribute::IppAttribute;
  use ipp::model::DelimiterTag;
  use ipp::value::IppNameLiteral;

  use super::*;

  fn name(s: &'static str) -> IppName {
    IppNameLiteral::const_new(s).into()
  }

  fn keyword(s: &str) -> IppValue {
    IppValue::new_keyword(s).unwrap()
  }

  fn keywords(list: &[&str]) -> IppValue {
    IppValue::Array(list.iter().map(|k| keyword(k)).collect())
  }

  fn size(x: IppValue, y: IppValue) -> IppValue {
    IppValue::Collection(BTreeMap::from([(name("x-dimension"), x), (name("y-dimension"), y)]))
  }

  /// A media-col-database entry; margins are top, right, bottom, left.
  fn col(size_name: Option<&str>, x: i32, y: i32, [t, r, b, l]: [i32; 4]) -> IppValue {
    let mut col = BTreeMap::from([
      (name("media-size"), size(IppValue::Integer(x), IppValue::Integer(y))),
      (name("media-top-margin"), IppValue::Integer(t)),
      (name("media-right-margin"), IppValue::Integer(r)),
      (name("media-bottom-margin"), IppValue::Integer(b)),
      (name("media-left-margin"), IppValue::Integer(l)),
    ]);
    if let Some(n) = size_name {
      col.insert(name("media-size-name"), keyword(n));
    }
    IppValue::Collection(col)
  }

  fn group(attrs: Vec<(&'static str, IppValue)>) -> IppAttributeGroup {
    let mut group = IppAttributeGroup::new(DelimiterTag::PrinterAttributes);
    group
      .attributes_mut()
      .extend(attrs.into_iter().map(|(n, v)| IppAttribute::new(name(n), v)));
    group
  }

  fn media(keyword: Option<&str>, width_hmm: i32, height_hmm: i32, [top, right, bottom, left]: [i32; 4]) -> Media {
    Media {
      keyword: keyword.map(str::to_owned),
      width_hmm,
      height_hmm,
      margins_hmm: Margins {
        top,
        right,
        bottom,
        left,
      },
    }
  }

  #[test]
  fn pwg_keywords() {
    let fixed = |width_hmm, height_hmm| Some(PwgSize::Fixed { width_hmm, height_hmm });
    assert_eq!(parse_pwg_keyword("na_letter_8.5x11in"), fixed(21590, 27940));
    assert_eq!(parse_pwg_keyword("iso_a4_210x297mm"), fixed(21000, 29700));
    assert_eq!(parse_pwg_keyword("na_index-4x6_4x6in"), fixed(10160, 15240));
    assert_eq!(parse_pwg_keyword("om_postcard.bl_99.84x148.17mm"), fixed(9984, 14817));
    assert_eq!(parse_pwg_keyword("na_number-10_4.125x9.5in"), fixed(10478, 24130));
    assert_eq!(
      parse_pwg_keyword("custom_min_88.9x127mm"),
      Some(PwgSize::CustomMin {
        width_hmm: 8890,
        height_hmm: 12700
      })
    );
    assert_eq!(
      parse_pwg_keyword("custom_max_215.9x676mm"),
      Some(PwgSize::CustomMax {
        width_hmm: 21590,
        height_hmm: 67600
      })
    );
    assert_eq!(parse_pwg_keyword("oe_4x6in"), fixed(10160, 15240));
    for bad in [
      "",
      "letter",
      "na_letter",
      "na_letter_8.5x11",
      "na_x_8.5xin",
      "na_x_-1x2in",
      "na_x_1e3x2mm",
      "na_x_0x0mm",
    ] {
      assert_eq!(parse_pwg_keyword(bad), None, "{bad}");
    }
  }

  #[test]
  fn job_states() {
    let expected = [
      (3, JobState::Pending, false),
      (4, JobState::Held, false),
      (5, JobState::Processing, false),
      (6, JobState::Stopped, false),
      (7, JobState::Canceled, true),
      (8, JobState::Aborted, true),
      (9, JobState::Completed, true),
    ];
    for (value, state, finished) in expected {
      assert_eq!(JobState::from_ipp(value), Some(state));
      assert_eq!(state.is_finished(), finished, "{state:?}");
    }
    assert_eq!(JobState::from_ipp(2), None);
    assert_eq!(JobState::from_ipp(10), None);

    let mut job = IppAttributeGroup::new(DelimiterTag::JobAttributes);
    job.attributes_mut().extend([
      IppAttribute::new(name("job-state"), IppValue::Enum(6)),
      IppAttribute::new(name("job-state-reasons"), keywords(&["job-printing", "media-empty"])),
      IppAttribute::new(
        name("job-state-message"),
        IppValue::new_text_without_language("Out of paper").unwrap(),
      ),
    ]);
    let status = job_status(&job).unwrap();
    assert_eq!(status.state, JobState::Stopped);
    assert_eq!(status.reasons, ["job-printing", "media-empty"]);
    assert_eq!(status.message, "Out of paper");

    let mut job = IppAttributeGroup::new(DelimiterTag::JobAttributes);
    job
      .attributes_mut()
      .push(IppAttribute::new(name("job-state"), IppValue::Enum(9)));
    job
      .attributes_mut()
      .push(IppAttribute::new(name("job-state-reasons"), keyword("none")));
    let status = job_status(&job).unwrap();
    assert_eq!((status.state, status.reasons.len()), (JobState::Completed, 0));
  }

  #[test]
  fn dedupe_prefers_bordered() {
    let entries = vec![
      media(None, 10160, 15240, [0; 4]),
      media(None, 21590, 27940, [300, 630, 500, 640]),
      media(Some("na_index-4x6_4x6in"), 10160, 15240, [300, 341, 500, 340]),
      media(None, 21590, 27940, [0; 4]),
      media(None, 8890, 12700, [0; 4]),
    ];
    assert_eq!(
      dedupe(entries),
      [
        media(Some("na_index-4x6_4x6in"), 10160, 15240, [300, 341, 500, 340]),
        media(None, 21590, 27940, [300, 630, 500, 640]),
        media(None, 8890, 12700, [0; 4]),
      ]
    );
  }

  /// Mirrors what CUPS 2.4 reports for the Canon TS300 PPD: no size names in the database, PPD-rounded sizes,
  /// borderless twins, and borderless keywords in media-supported.
  #[test]
  fn cups_ppd_media() {
    let caps = capabilities(&group(vec![
      (
        "media-supported",
        keywords(&[
          "na_letter_8.5x11in",
          "iso_a4_210x297mm",
          "na_index-4x6_4x6in",
          "oe_4x-6.bl_4x6in",
          "jpn_hagaki_100x148mm",
          "om_postcard.bl_99.84x148.17mm",
          "na_legal_8.5x14in",
        ]),
      ),
      (
        "media-col-database",
        IppValue::Array(vec![
          col(None, 21590, 27940, [300, 630, 500, 640]),
          col(None, 20990, 29704, [300, 330, 507, 340]),
          col(None, 10160, 15240, [300, 341, 500, 340]),
          col(None, 10160, 15240, [0; 4]),
          col(None, 9984, 14817, [0; 4]),
          col(None, 9984, 14817, [300, 326, 517, 340]),
        ]),
      ),
      ("media-default", keyword("na_letter_8.5x11in")),
      (
        "printer-resolution-supported",
        IppValue::Resolution {
          cross_feed: 600,
          feed: 600,
          units: 3,
        },
      ),
    ]));
    assert_eq!(
      caps.media,
      [
        media(Some("na_letter_8.5x11in"), 21590, 27940, [300, 630, 500, 640]),
        media(Some("iso_a4_210x297mm"), 20990, 29704, [300, 330, 507, 340]),
        media(Some("na_index-4x6_4x6in"), 10160, 15240, [300, 341, 500, 340]),
        media(Some("jpn_hagaki_100x148mm"), 9984, 14817, [300, 326, 517, 340]),
        media(Some("na_legal_8.5x14in"), 21590, 35560, [0; 4]),
      ]
    );
    assert_eq!(caps.default_media, Some(caps.media[0].clone()));
    assert_eq!(caps.resolutions_dpi, [600]);
    assert_eq!(caps.custom, None);
  }

  #[test]
  fn custom_ranges() {
    let range = |min, max| IppValue::RangeOfInteger { min, max };
    let custom_col = |x, y| IppValue::Collection(BTreeMap::from([(name("media-size"), size(x, y))]));
    let caps = capabilities(&group(vec![
      (
        "media-supported",
        keywords(&["na_letter_8.5x11in", "custom_min_88.9x127mm", "custom_max_215.9x676mm"]),
      ),
      (
        "media-col-database",
        IppValue::Array(vec![
          col(Some("na_letter_8.5x11in"), 21590, 27940, [423, 318, 423, 318]),
          custom_col(range(7620, 21590), range(12700, 35560)),
          custom_col(IppValue::Integer(30480), range(10000, 90000)),
        ]),
      ),
    ]));
    let expected = CustomRange {
      min_width_hmm: 7620,
      max_width_hmm: 30480,
      min_height_hmm: 10000,
      max_height_hmm: 90000,
    };
    assert_eq!(caps.custom, Some(expected));
    assert_eq!(
      caps.media,
      [media(Some("na_letter_8.5x11in"), 21590, 27940, [423, 318, 423, 318])]
    );

    // Without range entries in the database, the custom_min/custom_max keywords supply the range.
    let caps = capabilities(&group(vec![(
      "media-supported",
      keywords(&["custom_max_215.9x676mm", "na_letter_8.5x11in", "custom_min_88.9x127mm"]),
    )]));
    let expected = CustomRange {
      min_width_hmm: 8890,
      max_width_hmm: 21590,
      min_height_hmm: 12700,
      max_height_hmm: 67600,
    };
    assert_eq!(caps.custom, Some(expected));
    assert_eq!(caps.media, [media(Some("na_letter_8.5x11in"), 21590, 27940, [0; 4])]);
    assert_eq!(caps.default_media, None);
  }

  #[test]
  fn single_valued_attributes() {
    // One-element 1setOf values arrive unwrapped, which must not be mistaken for a collection's members.
    let caps = capabilities(&group(vec![
      ("media-supported", keyword("na_number-10_4.125x9.5in")),
      (
        "media-col-database",
        col(Some("na_number-10_4.125x9.5in"), 10477, 24130, [635; 4]),
      ),
      ("media-source-supported", keyword("by-pass-tray")),
      ("media-type-supported", keywords(&["stationery", "envelope"])),
      (
        "printer-resolution-supported",
        IppValue::Array(vec![
          IppValue::Resolution {
            cross_feed: 600,
            feed: 600,
            units: 3,
          },
          IppValue::Resolution {
            cross_feed: 118,
            feed: 118,
            units: 4,
          },
          IppValue::Resolution {
            cross_feed: 600,
            feed: 1200,
            units: 3,
          },
        ]),
      ),
    ]));
    assert_eq!(
      caps.media,
      [media(Some("na_number-10_4.125x9.5in"), 10477, 24130, [635; 4])]
    );
    assert_eq!(caps.media_sources, ["by-pass-tray"]);
    assert_eq!(caps.media_types, ["stationery", "envelope"]);
    assert_eq!(caps.resolutions_dpi, [300, 600]);
  }

  #[test]
  fn default_media_from_media_col_default() {
    let mut default = col(None, 21590, 27940, [423, 318, 423, 318]);
    if let IppValue::Collection(c) = &mut default {
      c.insert(name("media-source"), keyword("main"));
    }
    let caps = capabilities(&group(vec![
      ("media-supported", keywords(&["iso_a4_210x297mm", "na_letter_8.5x11in"])),
      ("media-col-default", default),
      ("media-default", keyword("na_letter_8.5x11in")),
    ]));
    assert_eq!(
      caps.default_media,
      Some(media(Some("na_letter_8.5x11in"), 21590, 27940, [423, 318, 423, 318]))
    );
  }

  #[test]
  fn printer_info_fields() {
    let info = printer_info(
      &group(vec![
        (
          "printer-name",
          IppValue::new_name_without_language("Canon_TS300").unwrap(),
        ),
        (
          "printer-uri-supported",
          IppValue::Array(vec![
            IppValue::new_uri("ipps://localhost:631/printers/Canon_TS300").unwrap(),
            IppValue::new_uri("ipp://localhost:631/printers/Canon_TS300").unwrap(),
          ]),
        ),
        (
          "printer-info",
          IppValue::new_text_without_language("Canon PIXMA TS300").unwrap(),
        ),
        (
          "printer-make-and-model",
          IppValue::new_text_without_language("Canon TS300 series").unwrap(),
        ),
        (
          "printer-uuid",
          IppValue::new_uri("urn:uuid:3d98aad8-7738-3ca1-446f-47a3400acf69").unwrap(),
        ),
        ("printer-state", IppValue::Enum(5)),
        ("printer-state-reasons", keywords(&["paused", "media-empty-warning"])),
        (
          "printer-state-message",
          IppValue::new_text_without_language("Paused").unwrap(),
        ),
        ("printer-is-accepting-jobs", IppValue::Boolean(false)),
      ]),
      "ipp://fallback/",
    );
    assert_eq!(info.name, "Canon_TS300");
    assert_eq!(info.uri, "ipp://localhost:631/printers/Canon_TS300");
    assert_eq!(info.info, "Canon PIXMA TS300");
    assert_eq!(info.make_model, "Canon TS300 series");
    assert_eq!(
      info.uuid.as_deref(),
      Some("urn:uuid:3d98aad8-7738-3ca1-446f-47a3400acf69")
    );
    assert_eq!(info.state, PrinterState::Stopped);
    assert_eq!(info.reasons, ["paused", "media-empty-warning"]);
    assert_eq!(info.message, "Paused");
    assert!(!info.accepting);

    let bare = printer_info(&group(vec![]), "ipp://fallback/");
    assert_eq!(
      (bare.uri.as_str(), bare.state, bare.accepting),
      ("ipp://fallback/", PrinterState::Idle, true)
    );
  }
}
