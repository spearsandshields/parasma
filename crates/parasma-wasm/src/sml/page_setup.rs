//! What a sheet says of its pages (§18.3.1.62 to §18.3.1.65): the paper, and what the margins
//! leave of it for the cells of a worksheet or for the chart of a chart sheet.
//!
//! Declared:
//! - Without `pageMargins` the margins are those of a new workbook in Excel: the standard has
//!   none for that. So they are if the ones of the file leave nothing.
//! - Paper with a side of less than 2 or more than 100 inches is Letter. The standard has no
//!   limit, and so a file could ask for a page of any size.
//! - So is paper whose number has no size in the standard: that of the printer (above 118), and
//!   some Japanese envelopes.

use std::ops::RangeInclusive;
use std::rc::Rc;

use ooxml_sml::types::{PageSetup as Setup, STOrientation, Worksheet};

use crate::engine::transform::Xywh;
use crate::engine::units::length_px;

/// Pixels to the inch.
pub(super) const PER_INCH: f64 = 96.0;
/// The margins of a sheet that names none: left and right, top and bottom.
const MARGINS: (f64, f64) = (0.7 * PER_INCH, 0.75 * PER_INCH);
/// How long a side of the paper can be.
const SIDES: RangeInclusive<f64> = 2.0 * PER_INCH..=100.0 * PER_INCH;
const LETTER: (f64, f64) = (8.5 * PER_INCH, 11.0 * PER_INCH);

/// The pages that a sheet asks for, px.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PageSetup {
    /// How wide and high the paper is.
    pub(crate) paper: (f64, f64),
    /// What the margins leave of it, from its corner.
    pub(crate) room: Xywh,
}

impl Default for PageSetup {
    fn default() -> Self {
        PageSetup::of(&Worksheet::default(), false)
    }
}

impl PageSetup {
    /// What the part of a sheet says. A chart sheet has the same elements (§18.3.1.64).
    ///
    /// Paper stands if `orientation` (§18.18.50) says `portrait`, and lies if it says
    /// `landscape`. If it says nothing, the paper of a worksheet is as its size is given. That of
    /// a chart sheet lies then, as seen in Excel. Declared, and not seen: so it does where the
    /// file says `default`.
    pub(super) fn of(sheet: &Worksheet, is_chart_sheet: bool) -> Self {
        let setup = sheet.page_setup.as_deref();
        let (a, b) = setup.map_or(LETTER, paper);
        let paper = match setup.and_then(|setup| setup.orientation) {
            Some(STOrientation::Portrait) => (a.min(b), a.max(b)),
            Some(STOrientation::Landscape) => (a.max(b), a.min(b)),
            _ if is_chart_sheet => (a.max(b), a.min(b)),
            _ => (a, b),
        };
        let margins = sheet.page_margins.as_deref();
        let (x, w) = between(paper.0, margins.map(|m| (m.left, m.right)), MARGINS.0);
        let (y, h) = between(paper.1, margins.map(|m| (m.top, m.bottom)), MARGINS.1);
        PageSetup { paper, room: (x, y, w, h) }
    }
}

/// Where a page has its content, which is its headings and its cells.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct OnPaper {
    pub(crate) setup: Rc<PageSetup>,
    /// Its corner on the paper.
    pub(crate) at: (f64, f64),
}

impl OnPaper {
    pub(super) fn new(setup: &Rc<PageSetup>) -> Self {
        OnPaper { setup: setup.clone(), at: (setup.room.0, setup.room.1) }
    }

    /// Where in the content a point of the paper is.
    pub(crate) fn inside(&self, (x, y): (f64, f64)) -> (f64, f64) {
        (x - self.at.0, y - self.at.1)
    }

    /// Where on the paper a box of the content is.
    pub(crate) fn outside(&self, (x, y, w, h): Xywh) -> Xywh {
        (self.at.0 + x, self.at.1 + y, w, h)
    }
}

/// The two sides of the paper: `paperWidth` and `paperHeight`, or else the size that has the
/// number `paperSize`.
fn paper(setup: &Setup) -> (f64, f64) {
    let length = |side: &Option<String>| side.as_deref().and_then(length_px);
    let own = length(&setup.paper_width).zip(length(&setup.paper_height));
    let numbered = || {
        let &(w, h) = SIZES.get(setup.paper_size?.checked_sub(1)? as usize)?;
        Some((f64::from(w) / UNITS * PER_INCH, f64::from(h) / UNITS * PER_INCH))
    };
    let fits = |(a, b): &(f64, f64)| SIDES.contains(a) && SIDES.contains(b);
    own.filter(fits).or_else(|| numbered().filter(fits)).unwrap_or(LETTER)
}

/// Where the part of a side begins that two margins, in inches, leave of it, and how long
/// that is. If they leave nothing, or are none, both are `other`.
fn between(side: f64, margins: Option<(f64, f64)>, other: f64) -> (f64, f64) {
    let room = |(near, far): (f64, f64)| (near * PER_INCH, side - (near + far) * PER_INCH);
    let left = margins.map(room).filter(|&(at, long)| at >= 0.0 && long >= 1.0 && at + long <= side);
    left.unwrap_or((other, side - 2.0 * other))
}

/// The unit of [`SIZES`], 1/40 mm, to the inch.
const UNITS: f64 = 1016.0;

const fn mm(w: u16, h: u16) -> (u16, u16) {
    (w * 40, h * 40)
}

/// In thousandths of an inch.
const fn inches(w: u32, h: u32) -> (u16, u16) {
    ((w * 1016 / 1000) as u16, (h * 1016 / 1000) as u16)
}

/// One that the standard has only the name of.
const NAMED: (u16, u16) = (0, 0);

/// The sizes of paper by their numbers, from 1 on (§18.3.1.63 `@paperSize`).
#[rustfmt::skip]
const SIZES: [(u16, u16); 118] = [
    // Letter, Tabloid, Ledger, Legal, Statement, Executive, A3, A4
    inches(8500, 11000), inches(8500, 11000), inches(11000, 17000), inches(17000, 11000), inches(8500, 14000),
    inches(5500, 8500), inches(7250, 10500), mm(297, 420), mm(210, 297), mm(210, 297),
    // 11: A5, B4, B5, Folio, Quarto, Standard, Note, #9 envelope, #10
    mm(148, 210), mm(250, 353), mm(176, 250), inches(8500, 13000), mm(215, 275),
    inches(10000, 14000), inches(11000, 17000), inches(8500, 11000), inches(3875, 8875), inches(4125, 9500),
    // 21: envelopes #11 to #14, C, D, E, envelopes DL to C4
    inches(4500, 10375), inches(4750, 11000), inches(5000, 11500), inches(17000, 22000), inches(22000, 34000),
    inches(34000, 44000), mm(110, 220), mm(162, 229), mm(324, 458), mm(229, 324),
    // 31: envelopes C6 to Monarch and 6 3/4, fanfold
    mm(114, 162), mm(114, 229), mm(250, 353), mm(176, 250), mm(176, 125),
    mm(110, 230), inches(3875, 7500), inches(3625, 6500), inches(14875, 11000), inches(8500, 12000),
    // 41: German legal fanfold, ISO B4, Japanese double postcard, Standard, Invite envelope, Letter extra
    inches(8500, 13000), mm(250, 353), mm(200, 148), inches(9000, 11000), inches(10000, 11000),
    inches(15000, 11000), mm(220, 220), NAMED, NAMED, inches(9275, 12000),
    // 51: Legal extra, Tabloid extra, A4 extra, transverse ones, Super A and B, Letter plus, A4 plus
    inches(9275, 15000), inches(11690, 18000), mm(236, 322), inches(8275, 11000), mm(210, 297),
    inches(9275, 12000), mm(227, 356), mm(305, 487), inches(8500, 12690), mm(210, 330),
    // 61: A5 transverse, JIS B5, A3 extra, A5 extra, B5 extra, A2, A3 transverse, Japanese double postcard, A6
    mm(148, 210), mm(182, 257), mm(322, 445), mm(174, 235), mm(201, 276),
    mm(420, 594), mm(297, 420), mm(322, 445), mm(200, 148), mm(105, 148),
    // 71: Japanese envelopes, then Letter, A3, A4, A5, JIS B4 and B5, turned
    NAMED, NAMED, NAMED, NAMED, inches(11000, 8500),
    mm(420, 297), mm(297, 210), mm(210, 148), mm(364, 257), mm(257, 182),
    // 81: Japanese postcards and A6, turned, Japanese envelopes, JIS B6
    mm(148, 100), mm(148, 200), mm(148, 105), NAMED, NAMED,
    NAMED, NAMED, mm(128, 182), mm(182, 128), inches(12000, 11000),
    // 91: Japanese envelopes, PRC 16K, 32K, 32K (Big), envelopes #1 to #5
    NAMED, NAMED, mm(146, 215), mm(97, 151), mm(97, 151),
    mm(102, 165), mm(102, 176), mm(125, 176), mm(110, 208), mm(110, 220),
    // 101: PRC envelopes #6 to #10, and all of PRC, turned
    mm(120, 230), mm(160, 230), mm(120, 309), mm(229, 324), mm(324, 458),
    mm(215, 146), mm(151, 97), mm(151, 97), mm(165, 102), mm(176, 102),
    // 111
    mm(176, 125), mm(208, 110), mm(220, 110), mm(230, 120), mm(230, 160),
    mm(309, 120), mm(324, 229), mm(458, 324),
];
