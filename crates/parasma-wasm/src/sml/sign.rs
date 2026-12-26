//! The signs in front of the items of a pivot table (§18.10.1.73 `@showDrill`): a small box with a
//! minus where an item has others inside, and with a plus where these do not show. They show how
//! the table stands and do nothing.
//!
//! Measured in pictures of Excel for Mac, in a font of 11 points: how large a box is, how far
//! before the text it stands, and how far the label of an item is moved to the right for it. Excel
//! does not write that room into the indent of the cell. The label of a column has it too, and a
//! number that stands at the right stays there, with the box before it.
//!
//! The colours are those of the pictures of the standard, which are close to what was seen there.
//!
//! Declared, not seen in Excel:
//!  - A box and the room for it are as large in any font. Its middle is that of the digits of the
//!    first line, as in the pictures of the standard, also in a high row.
//!  - A label in the middle is in that of the rest of its cell.
//!  - Before a turned text it stands at the left of the cell and in the middle of its height.
//!  - It lies in its own cell, and does not show where that is too small. The label is moved all
//!    the same.
//!  - A number needs no more room for it, so that none turns into pound signs for a box.

use crate::engine::paint::Painter;
use crate::engine::transform::Xywh;

/// The side of a box, and how far its left edge is before the text.
const SIDE_PX: f64 = 9.0;
const BEFORE_PX: f64 = 13.0;

const FACE: &str = "#e3e8f0";
const EDGE: &str = "#8a9ebf";
const SIGN: &str = "#3d4e7c";

/// What an item has in front of its label.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Sign {
    /// How many fields before its own have their items in the same column.
    pub(super) level: u8,
    /// Whether the items inside it show. An item that has none has no box, and only moves with the
    /// others of its column.
    pub(super) is_open: Option<bool>,
}

impl Sign {
    /// How far the label is moved, besides its indent.
    pub(super) fn room(self) -> f64 {
        16.0 + 4.0 * f64::from(self.level)
    }
}

/// A box on a page: its left and upper edge, and whether it has a minus.
#[derive(Debug, Clone, Copy)]
pub(super) struct PlacedSign {
    x: f64,
    y: f64,
    is_open: bool,
}

impl PlacedSign {
    /// The box of `sign` before a text that begins at `x` and has its middle at `y`, if it has room
    /// in the `cell`.
    pub(super) fn new(sign: Sign, (x, y): (f64, f64), cell: Xywh) -> Option<Self> {
        let (x, y) = (x - BEFORE_PX, y - SIDE_PX / 2.0);
        let has_room = x > cell.0 && x + SIDE_PX < cell.0 + cell.2 && y > cell.1 && y + SIDE_PX < cell.1 + cell.3;
        sign.is_open.filter(|_| has_room).map(|is_open| PlacedSign { x, y, is_open })
    }

    pub(super) fn paint(self, p: &dyn Painter) {
        // From one of its nine pixels to another, down or across.
        let line = |from: (f64, f64), to: (f64, f64)| p.fill_on_pixels(self.x + from.0, self.y + from.1, self.x + to.0, self.y + to.1, 1.0, 1.0);
        let (end, middle) = (SIDE_PX - 1.0, (SIDE_PX - 1.0) / 2.0);
        // Without its corners it looks round. The face goes under the lines at its left and its top,
        // so that no zoom leaves a gap there.
        p.set_fill_style_str(FACE);
        for (left, top) in [(0.0, 1.0), (1.0, 0.0)] {
            p.fill_on_pixels(self.x + left, self.y + top, self.x + end, self.y + end, 0.0, 0.0);
        }
        p.set_fill_style_str(EDGE);
        for at in [0.0, end] {
            line((1.0, at), (end - 1.0, at));
            line((at, 1.0), (at, end - 1.0));
        }
        p.set_fill_style_str(SIGN);
        line((2.0, middle), (end - 2.0, middle));
        if !self.is_open {
            line((middle, 2.0), (middle, end - 2.0));
        }
    }
}
