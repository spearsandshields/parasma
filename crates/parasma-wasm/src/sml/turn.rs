//! Text that stands turned in its cell (§18.8.1 `@textRotation`).
//!
//! A turned text is laid out as a level one, in a box of its own that is turned into the
//! cell ([`Bed`]). So it wraps, stands at a side and has lines under it as any other text.
//!
//! The standard says by how much a text turns, and nothing of where it stands then. What
//! Excel does was not seen but for the height of a row, so all rules here are declared,
//! not measured, and each has one place:
//! - the side of the cell that a value stands at by itself ([`Turn::own_side`]),
//! - what an alignment is for, across the cell and down it ([`Turn::sides`]),
//! - the room that a quarter turned number is fitted to, and where a slanted text stands
//!   ([`Turn::bed`]),
//! - how high a row has to be ([`Turn::height`]).
//!
//! A quarter turned text is cut at its cell. A slanted one runs over the cells beside it,
//! empty or not, as the headings of narrow columns need it, and is cut at its row and at the
//! edge of the page. So a number that is slanted shows in full, and only the line breaks of
//! the file end a line, in a cell that wraps.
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
//! Declared too: an indent (§18.8.1 `@indent`) does nothing in turned text, a text does not
//! fill its cell over and over (§18.18.40 `fill`), and the words of a line are not spread
//! over the height of the cell (§18.18.88 `distributed`), as they are not over the width of
//! one for level text. "Shrink to fit" (§18.8.1 `@shrinkToFit`) is for quarter turned text
//! alone. The borders and the fill of a cell stay upright whatever its text does.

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

    /// The side of the cell at which a value stands that stands at `own` in level text, if
    /// the file has no alignment for it: the same one, as the standard has these sides for any
    /// text (§18.18.40 `general`). Letters below each other are in the middle, as seen in
    /// Excel for Mac.
    pub(super) fn own_side(self, own: HAlign) -> HAlign {
        if self == Turn::Stacked { HAlign::Center } else { own }
    }

    /// Where a turned text stands in its [`Bed`], if it is at `across` in its cell from left to
    /// right and at `down` from top to bottom. The two change their roles. Lines go from left
    /// to right in text that reads upwards, and from right to left in one that reads
    /// downwards.
    ///
    /// The bed of a slanted text is as high as its lines, so only the first counts for one: at
    /// the foot of its cell a text that reads upwards is held at its start.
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
    /// That of a quarter turned text is as wide as the cell is high, `size`. So that is the
    /// room for a number, which has fewer digits or is pound signs if it needs more
    /// ([`super::fit`]).
    ///
    /// That of a slanted text is as large as the text. The upright box around it stands at the
    /// `sides` of the cell. If the row is too low for it, only the part counts that the row has
    /// room for, from where the text is held ([`Self::sides`]): the rest is cut at the row, and
    /// what shows begins at the cell.
    pub(super) fn bed(self, size: (f64, f64), cell: Xywh, sides: (HAlign, VAlign), view: Xywh) -> Bed {
        let (sin, cos) = self.slope();
        let up = if let Turn::By(1..) = self { sin } else { -sin };
        let turn = Mat { a: cos, b: -up, c: up, d: cos, e: 0.0, f: 0.0 };
        let shown = ((cell.3 - size.1 * cos) / sin).max(0.0).min(size.0);
        let from = match self.sides(sides.0, sides.1).0 {
            HAlign::Left => 0.0,
            HAlign::Center => (size.0 - shown) / 2.0,
            HAlign::Right => size.0 - shown,
        };
        let (x, y, w, h) = turn.bounds((from, 0.0, shown, size.1));
        let left = match sides.0 {
            HAlign::Left => 0.0,
            HAlign::Center => (cell.2 - w) / 2.0,
            HAlign::Right => cell.2 - w,
        };
        let (top, _) = stack_lines(cell.3, h, h, 1, sides.1);
        let turn = Mat { e: cell.0 + left - x, f: cell.1 + top - y, ..turn };
        let (x0, y0, across, down) = turn.inverse().bounds(view);
        let view = Rect { x0, y0, x1: x0 + across, y1: y0 + down };
        Bed { origin: (0.0, 0.0), x: 0.0, y: 0.0, w: size.0, h: size.1, view, turn: Some(turn) }
    }

    /// How much of a slanted line shows at most in a row `high` pixels high, if its text has
    /// `thick` pixels from its first line to its last.
    pub(super) fn shown(self, high: f64, thick: f64) -> f64 {
        (high + thick) / self.slope().0
    }

    /// The pixels that a row needs for a text whose longest line is `length` pixels long and
    /// whose lines have `thick` pixels together, each as much as a row of one line. The length
    /// has the margin that a column has for the same text, as Excel wrote it in public files
    /// for quarter turns.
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
    /// The upright box around the bed on the page.
    pub(super) fn around(&self) -> Xywh {
        self.turn.unwrap_or(Mat::IDENTITY).bounds((self.origin.0 + self.x, self.origin.1 + self.y, self.w, self.h))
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
