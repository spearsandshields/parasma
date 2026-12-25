//! Text that stands turned in its cell (§18.8.1 `@textRotation`).
//!
//! A turned text is laid out as a level one, in a box of its own that is turned into the
//! cell ([`Bed`]). So it wraps, stands at a side and has lines under it as any other text.
//!
//! The standard says by how much a text turns, and next to nothing of where it stands then.
//! So the rules here are those of Excel for Mac, as far as they were seen or measured there,
//! and each has one place:
//! - the side of the cell that a value stands at by itself ([`Turn::own_side`]),
//! - what an alignment is for, across the cell and down it ([`Turn::sides`]),
//! - where the text stands in its cell ([`Turn::bed`]),
//! - the room that a number is fitted to ([`Turn::room`]),
//! - how high a row has to be ([`Turn::height`]).
//!
//! A text that has no room shows its beginning, wherever it is aligned to. A quarter turned one
//! is cut at its cell. A slanted one runs over the cells beside it, empty or not, and there
//! are no gridlines between those. It is cut at its row and at the edge of the page.
//! Declared, not seen: only the line breaks of the file end a line of a slanted text, in a
//! cell that wraps.
//!
//! Letters below each other are not turned. They are laid out as wrapped text is, with a
//! letter to a line, and are cut at their cell. As seen in Excel for Mac, they stand centred
//! over each other in a column that is aligned as one, and a cell that wraps its text has
//! some of them, from the left ([`columns`](super::wrap::columns)). A blank and a line break
//! take the place of a letter. Declared: a column begins as far from the one before it as
//! from the next cell, columns that have no room across are held at the left, and a number
//! shows all its digits, where Excel for Mac has fewer in a row that is too low, but no pound
//! signs.
//!
//! Declared too: an indent (§18.8.1 `@indent`) is for quarter turned text alone, and so is
//! "shrink to fit" (`@shrinkToFit`). A turned text does not fill its cell over and over
//! (§18.18.40 `fill`), and the words of a line are not spread over the height of the cell
//! (§18.18.88 `distributed`), as they are not over the width of one for level text.
//!
//! A cell with a slanted text can stand slanted too, with its fill and its borders
//! ([`super::slant`]).

use std::iter::once;
use std::ops::Range;

use ooxml_sml::types::CellAlignment;

use crate::cull::Rect;
use crate::engine::transform::{Mat, Xywh};
use crate::engine::units::pt_to_px;

use super::format::VAlign;
use super::model::HAlign;
use super::render::{stack_lines, CELL_TEXT_INSET_PX};
use super::wrap::{self, Line, MARGIN_PX};

/// How a cell turns its text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Turn {
    /// By so many degrees from level, 1 to 90 for one that reads upwards and -1 to -90 for
    /// one that reads downwards.
    By(i8),
    /// Not at all, with its letters below each other.
    Stacked,
}

impl Turn {
    /// "For 0 - 90, the value represents degrees above horizon. For 91-180 the degrees below
    /// the horizon is calculated as [degrees below horizon] = 90 - textRotation" (§18.8.1).
    /// 255 puts the letters below each other: the text of the standard does not have it, but
    /// the type that its transitional schema has for this does (`ST_TextRotation`).
    /// Declared: with any other value the text is level.
    pub(super) fn read(alignment: &CellAlignment) -> Option<Self> {
        match alignment.text_rotation.as_deref()?.trim().parse::<u8>().ok()? {
            up @ 1..=90 => Some(Turn::By(up as i8)),
            down @ 91..=180 => Some(Turn::By(-((down - 90) as i8))),
            255 => Some(Turn::Stacked),
            _ => None,
        }
    }

    /// Whether the text stands upright.
    pub(super) fn is_quarter(self) -> bool {
        matches!(self, Turn::By(90 | -90))
    }

    /// The sine and the cosine of how far the text is from level, up or down.
    fn slope(self) -> (f64, f64) {
        match self {
            Turn::By(90 | -90) => (1.0, 0.0),
            Turn::By(degrees) => f64::from(degrees).abs().to_radians().sin_cos(),
            Turn::Stacked => (0.0, 1.0),
        }
    }

    /// How far a slanted text goes to the right for each pixel up, or to the left if that is
    /// negative. `None` for any other.
    pub(super) fn run(self) -> Option<f64> {
        match self {
            Turn::By(degrees) if !self.is_quarter() => Some(f64::from(degrees).to_radians().tan().recip()),
            _ => None,
        }
    }

    /// The side of the cell at which a value stands that stands at `own` in level text, if
    /// the file has no alignment for it. `leans` if the cell is slanted too.
    ///
    /// The standard has the same side for any text: "Text data is left-aligned. Numbers, dates,
    /// and times are rightaligned. Boolean types are centered" (§18.18.40 `general`). This
    /// deviates from it and follows Excel for Mac, as seen there: text and numbers stand at the
    /// right if they are turned upwards, at the left if downwards, and the other way round if
    /// they are slanted. Letters below each other are in the middle. Most headings have no
    /// alignment, and whoever made the file saw them there. In a cell that is slanted too they
    /// stand as quarter turned ones do. That was seen of text at 45 degrees up, and the others
    /// are inferred from it.
    pub(super) fn own_side(self, own: HAlign, leans: bool) -> HAlign {
        match self {
            _ if own == HAlign::Center => own,
            Turn::Stacked => HAlign::Center,
            Turn::By(degrees) if (degrees > 0) == (self.is_quarter() || leans) => HAlign::Right,
            Turn::By(_) => HAlign::Left,
        }
    }

    /// Where a turned text stands in its [`Bed`], if it is at `across` in its cell from left to
    /// right and at `down` from top to bottom. The two change their roles. Lines go from left
    /// to right in text that reads upwards, and from right to left in one that reads
    /// downwards.
    ///
    /// The bed of a slanted text is as high as its lines, so only the first counts for one: of
    /// some lines at the foot of a cell those that read upwards start next to each other.
    pub(super) fn sides(self, across: HAlign, down: VAlign) -> (HAlign, VAlign) {
        let up = matches!(self, Turn::By(1..));
        let along = match down {
            VAlign::Middle => HAlign::Center,
            VAlign::Top if up => HAlign::Right,
            VAlign::Bottom if !up => HAlign::Right,
            _ => HAlign::Left,
        };
        let lines = match across {
            HAlign::Center => VAlign::Middle,
            HAlign::Left if up => VAlign::Top,
            HAlign::Right if !up => VAlign::Top,
            _ => VAlign::Bottom,
        };
        (along, lines)
    }

    /// The bed of a text whose cell has the box `cell`, of which `view` shows.
    ///
    /// That of a quarter turned text is as wide as the cell is high, `size`.
    ///
    /// That of a slanted text is as large as the text. The upright box around it stands at the
    /// `sides` of the cell. If the row is too low for it, only the part counts that the row has
    /// room for, from the start of the text: the rest is cut at the row, and what shows begins
    /// at the cell. Declared: Excel for Mac shows a slightly later part of one at the top.
    ///
    /// If the cell slants too, by `lean` ([`super::slant::lean`]), the text is parallel to its
    /// sides and stands between them, at the height that it has in an upright cell: at the one
    /// side, at the other or in the middle. The side that the letters stand on keeps the distance
    /// of a level text from its cell, so that none touches the line there. That comes close to
    /// Excel for Mac. There, of a text at 45 degrees up in cells 36 by 100 pixels large, a centred
    /// one stood 2 pixels right of one at the left, and one without an alignment 8. Declared: here
    /// it is 5 and 9.
    pub(super) fn bed(self, size: (f64, f64), cell: Xywh, sides: (HAlign, VAlign), lean: Option<f64>, view: Xywh) -> Bed {
        let (sin, cos) = self.slope();
        let up = if let Turn::By(1..) = self { sin } else { -sin };
        let turn = Mat { a: cos, b: -up, c: up, d: cos, e: 0.0, f: 0.0 };
        let shown = ((cell.3 - size.1 * cos) / sin).max(0.0).min(size.0);
        let (x, y, w, h) = turn.bounds((0.0, 0.0, shown, size.1));
        let at_side = |wide: f64| match sides.0 {
            HAlign::Left => 0.0,
            HAlign::Center => (cell.2 - wide) / 2.0,
            HAlign::Right => cell.2 - wide,
        };
        let (top, _) = stack_lines(cell.3, h, h, 1, sides.1);
        let f = cell.1 + top - y;
        let e = match lean {
            // The corner that the first line begins at is on the left side of the text if it reads
            // upwards, and on the right one if downwards.
            Some(run) => {
                let wide = size.1 / sin + CELL_TEXT_INSET_PX;
                cell.0 + at_side(wide) + if up > 0.0 { 0.0 } else { wide } + (cell.1 + cell.3 - f) * run
            }
            None => cell.0 + at_side(w) - x,
        };
        let turn = Mat { e, f, ..turn };
        let (x0, y0, across, down) = turn.inverse().bounds(view);
        let view = Rect { x0, y0, x1: x0 + across, y1: y0 + down };
        Bed { origin: (0.0, 0.0), x: 0.0, y: 0.0, w: size.0, h: size.1, view, turn: Some(turn) }
    }

    /// How long a line can be in a cell `high` pixels high. A number has fewer digits or is
    /// pound signs if it needs more ([`super::fit`]), and its column does not count, as measured
    /// in Excel for Mac. Declared: how much that is for a slanted one. Excel has two pound signs
    /// where this has room for three.
    pub(super) fn room(self, high: f64) -> f64 {
        high / self.slope().0
    }

    /// How much of a slanted line shows at most in a box `wide` pixels wide and `high` pixels
    /// high.
    pub(super) fn shown(self, wide: f64, high: f64) -> f64 {
        let (sin, cos) = self.slope();
        (high / sin).min(wide / cos)
    }

    /// The pixels that a row needs for a text whose longest line is `length` pixels long and
    /// whose lines have `thick` pixels together, each as much as a row of one line. The length
    /// has the margin that a column has for the same text, as Excel wrote it in public files
    /// for quarter turns. Excel for Mac has 2 to 7 points more for 11-point text, as each of its
    /// letters is a whole number of points wide. For slanted text it differs by less than two.
    ///
    /// Letters below each other need 2 points more than their lines, as measured in Excel for
    /// Mac.
    pub(super) fn height(self, length: f64, thick: f64) -> f64 {
        let (sin, cos) = self.slope();
        let more = if self == Turn::Stacked { pt_to_px(2.0) } else { 0.0 };
        ((length + MARGIN_PX) * sin + thick * cos + more - 0.01).ceil()
    }
}

/// The box that the text of a cell is laid out in as if it were level: the cell itself, if
/// the text is.
pub(super) struct Bed {
    /// What a place in the bed is drawn at begins here.
    pub(super) origin: (f64, f64),
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) w: f64,
    pub(super) h: f64,
    /// What shows, by the same places.
    pub(super) view: Rect,
    /// Takes what is drawn to where it stands on the page, if the text is turned.
    pub(super) turn: Option<Mat>,
}

impl Bed {
    /// The upright box on the page around the first `long` pixels of the bed.
    pub(super) fn around(&self, long: f64) -> Xywh {
        self.turn.unwrap_or(Mat::IDENTITY).bounds((self.origin.0 + self.x, self.origin.1 + self.y, self.w.min(long), self.h))
    }
}

/// The columns of a text whose `letters` stand below each other in a cell from `start` on, that
/// is `across` pixels wide: which of the letters each has, where it begins, and how wide it is.
/// One has no more than `most` letters ([`wrap::columns`]). If that is not limited, there is
/// one.
pub(super) fn columns(text: &str, letters: &[Line], most: usize, (start, across): (f64, f64), align: HAlign) -> Vec<(Range<usize>, f64, f64)> {
    let of = if most == usize::MAX { once(0..letters.len()).collect() } else { wrap::columns(text, letters, most) };
    let wide = |column: &Range<usize>| letters[column.clone()].iter().map(|letter| letter.advance).fold(0.0, f64::max) + 2.0 * CELL_TEXT_INSET_PX;
    let free = across - of.iter().map(wide).sum::<f64>();
    let first = match align {
        _ if free < 0.0 && of.len() > 1 => 0.0,
        HAlign::Left => 0.0,
        HAlign::Center => free / 2.0,
        HAlign::Right => free,
    };
    let placed = of.into_iter().scan(start + first, |next, column| {
        let (from, width) = (*next, wide(&column));
        *next += width;
        Some((column, from, width))
    });
    placed.take_while(|&(_, from, _)| from < start + across).collect()
}

/// The most lines of a slanted text that show, twice as many as the highest row has room for.
/// Each line begins further to the side than the one before it, so without a limit a cell far
/// from the window could have one in it.
pub(super) const MOST_SLANTED: usize = 64;
