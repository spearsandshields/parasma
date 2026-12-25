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
//! - the room that a quarter turned number is fitted to ([`Turn::bed`]),
//! - how high a row has to be ([`Turn::height`]).
//!
//! Declared too: an indent (§18.8.1 `@indent`) does nothing in turned text, a text does not
//! fill its cell over and over (§18.18.40 `fill`), and the words of a line are not spread
//! over the height of the cell (§18.18.88 `distributed`), as they are not over the width of
//! one for level text. Slanted text and letters below each other are drawn level as yet.

use ooxml_sml::types::CellAlignment;

use crate::cull::Rect;
use crate::engine::transform::{Mat, Xywh};

use super::format::VAlign;
use super::model::HAlign;
use super::wrap::MARGIN_PX;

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

    /// The side of the cell at which a value stands that stands at `own` in level text, if
    /// the file has no alignment for it: the same one. The standard has these sides for any
    /// text (§18.18.40 `general`).
    pub(super) fn own_side(self, own: HAlign) -> HAlign {
        own
    }

    /// Where a quarter turned text stands in its [`Bed`], if it is at `across` in its cell
    /// from left to right and at `down` from top to bottom. The two change their roles.
    /// Lines go from left to right in text that reads upwards, and from right to left in one
    /// that reads downwards.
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

    /// The bed of a quarter turned text whose cell has the box `cell`, of which `view` shows.
    /// It is as wide as the cell is high. So that is the room for a number, which has fewer
    /// digits or is pound signs if it needs more ([`super::fit`]).
    pub(super) fn bed(self, (x, y, w, h): Xywh, view: Xywh) -> Bed {
        let turn = match self {
            Turn::By(1..) => Mat { a: 0.0, b: -1.0, c: 1.0, d: 0.0, e: x, f: y + h },
            _ => Mat { a: 0.0, b: 1.0, c: -1.0, d: 0.0, e: x + w, f: y },
        };
        let (x0, y0, across, down) = turn.inverse().bounds(view);
        let view = Rect { x0, y0, x1: x0 + across, y1: y0 + down };
        Bed { origin: (0.0, 0.0), x: 0.0, y: 0.0, w: h, h: w, view, turn: Some(turn) }
    }

    /// The pixels that a row needs for a quarter turned text whose longest line is `length`
    /// pixels long: as much as a column for the same text, as Excel
    /// wrote it in public files.
    pub(super) fn height(self, length: f64) -> f64 {
        (length + MARGIN_PX - 0.01).ceil()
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
