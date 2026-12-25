//! A chart sheet (§18.3.1.12): a sheet that has a chart as large as its page, and no
//! cells.
//!
//! As seen in Excel, the chart has the shape of the printed page inside its margins and
//! is laid out anew in it. The size that its anchor names does not count. The window
//! shows that part of the page alone, in its real size.
//!
//! Declared:
//! - `sheetView@zoomToFit` (§18.3.1.86) is not followed, as the zoom is the reader's.
//! - The header and the footer are not on the page, as on that of a worksheet.

use std::ops::RangeInclusive;

use ooxml_sml::types::{PageSetup, STOrientation, Worksheet};

use super::index::{next_tag, tag_name};
use crate::engine::transform::Xywh;
use crate::engine::units::length_px;

/// The page of a chart sheet, px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ChartPage {
    /// How wide and high the paper is.
    pub(crate) paper: (f64, f64),
    /// What the margins leave of it, from its corner.
    pub(crate) room: Xywh,
}

/// Pixels to the inch.
const PER_INCH: f64 = 96.0;
/// The margins of a sheet that names none (§18.3.1.62): left and right, top and bottom.
const MARGINS: (f64, f64) = (0.7 * PER_INCH, 0.75 * PER_INCH);
/// How long a side of the paper can be. The standard has no limit. Declared: paper with
/// another is read as Letter, or a file could ask for a page of any size.
const SIDES: RangeInclusive<f64> = 2.0 * PER_INCH..=100.0 * PER_INCH;

/// The part of a chart sheet as one of a worksheet without cells, `None` if `xml` is no
/// chart sheet. All that is read of it, its `sheetPr`, `sheetViews`, `pageMargins` and
/// `pageSetup`, a worksheet has by the same names (§A.2). So one parser reads both, and
/// it asks for `sheetData`.
pub(super) fn as_worksheet(xml: &[u8]) -> Option<Vec<u8>> {
    let (tag, end) = next_tag(xml, 0)?;
    let is_chart_sheet = tag_name(&xml[tag..]) == (b"chartsheet", false);
    is_chart_sheet.then(|| [&xml[..=end], b"<sheetData/>", &xml[end + 1..]].concat())
}

impl ChartPage {
    /// The page that the part of a chart sheet asks for.
    ///
    /// As seen in Excel, it lies on its side, and stands if `orientation` (§18.18.50) says
    /// `portrait`. Declared, and not seen: it lies too where that says `default`.
    pub(super) fn of(sheet: &Worksheet) -> Self {
        let setup = sheet.page_setup.as_deref();
        let (a, b) = setup.map_or(LETTER, paper);
        let stands = setup.is_some_and(|setup| setup.orientation == Some(STOrientation::Portrait));
        let paper = if stands { (a.min(b), a.max(b)) } else { (a.max(b), a.min(b)) };
        let margins = sheet.page_margins.as_deref();
        let (x, w) = between(paper.0, margins.map(|m| (m.left, m.right)), MARGINS.0);
        let (y, h) = between(paper.1, margins.map(|m| (m.top, m.bottom)), MARGINS.1);
        ChartPage { paper, room: (x, y, w, h) }
    }
}

const LETTER: (f64, f64) = (8.5 * PER_INCH, 11.0 * PER_INCH);

/// The two sides of the paper (§18.3.1.64): `paperWidth` and `paperHeight`, or else the
/// size that has the number `paperSize`. Declared: of these numbers, those of envelopes
/// and of sizes that are rare are read as Letter.
fn paper(setup: &PageSetup) -> (f64, f64) {
    let length = |side: &Option<String>| side.as_deref().and_then(length_px);
    let own = length(&setup.paper_width).zip(length(&setup.paper_height));
    let mm = |w: f64, h: f64| Some((w / 25.4 * PER_INCH, h / 25.4 * PER_INCH));
    let named = || match setup.paper_size? {
        3 | 4 | 17 => Some((11.0 * PER_INCH, 17.0 * PER_INCH)),
        5 => Some((8.5 * PER_INCH, 14.0 * PER_INCH)),
        7 => Some((7.25 * PER_INCH, 10.5 * PER_INCH)),
        8 => mm(297.0, 420.0),
        9 | 10 => mm(210.0, 297.0),
        11 => mm(148.0, 210.0),
        12 | 42 => mm(250.0, 353.0),
        13 => mm(176.0, 250.0),
        66 => mm(420.0, 594.0),
        _ => None,
    };
    let fits = |(a, b): &(f64, f64)| SIDES.contains(a) && SIDES.contains(b);
    own.filter(fits).or_else(named).unwrap_or(LETTER)
}

/// Where the part of a side begins that two margins, in inches, leave of it, and how long
/// that is. If they leave nothing, or are none, both are `other`.
fn between(side: f64, margins: Option<(f64, f64)>, other: f64) -> (f64, f64) {
    let room = |(near, far): (f64, f64)| (near * PER_INCH, side - (near + far) * PER_INCH);
    let left = margins.map(room).filter(|&(at, long)| at >= 0.0 && long >= 1.0 && at + long <= side);
    left.unwrap_or((other, side - 2.0 * other))
}
