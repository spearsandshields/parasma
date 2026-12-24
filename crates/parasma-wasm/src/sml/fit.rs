//! What a number, a truth value or an error shows in a cell that is too narrow
//! for it. Text runs over the cells beside it or is cut; a number that did so
//! would read as another number.
//!
//! "The optimal method of display is based on the available cell width. If the
//! number cannot be displayed using any of these formats in the available width,
//! the application shall show "#" across the width of the cell" (§18.8.30). So a
//! number in General has as many characters as there is room for digits, and any
//! other shows in full or not at all. It is decided from the width of the cell
//! before any zoom, on the grid as on paper. What a reader copies, searches or
//! sees in the formula bar is always the number ([`super::model::CellText::get`]).
//!
//! The width of a column is a count of digits in whole pixels (§18.3.1.13), and
//! so is that of a text here: each character has the whole pixels next to its
//! advance, in digits as wide as those of the file's font, whatever stands in for
//! it. In public files the columns that Excel fitted to their numbers are 7 pixels
//! wider than that or more, but for a few that have less.
//!
//! Declared, not measured in Excel:
//!  - Pound signs show only where the number has not even the margin of the cell
//!    for itself. One that is drawn wider than it counts is drawn smaller.
//!  - A truth value and an error show in full or as pound signs. The standard
//!    speaks of numbers alone; a part of `#DIV/0!` or `FALSE` says nothing.
//!  - The indent of a cell (§18.8.1 `@indent`) takes no room, as it is not drawn.
//!  - A merged cell that a page break cuts has the width that is on its page.

use std::borrow::Cow;

use crate::engine::numfmt::{written, RawValue, GENERAL_CHARS};

use super::format::{CellFormat, Narrow};
use super::grid::PageCell;
use super::model::HAlign;
use super::wrap::{room, Ruler, SHORT_TEXT};

/// The most pound signs in a row, more than a window shows.
const MOST_POUNDS: usize = 1024;

/// What `cell`, which holds no text, shows in `width` pixels, and the size of its
/// font in points. The `ruler` is for `format`, that of the cell.
pub(super) fn shown<'c>(cell: &'c PageCell, width: f64, format: &CellFormat, ruler: &Ruler) -> (Cow<'c, str>, f64) {
    let size = ruler.font_pt;
    let within = room(width);
    // Without its margin, but off the gridlines.
    let inside = width - 2.0;
    // Without a font each width is a guess. The characters that are narrow in most
    // fonts have none then, so that no guess turns a number to pound signs.
    let advances = |text: &str| {
        let mut advances = ruler.advances(text, false);
        if ruler.font.is_none() {
            text.match_indices(|c: char| !c.is_alphanumeric()).for_each(|(at, _)| advances[at] = 0.0);
        }
        advances
    };
    let drawn = |text: &str| advances(text).iter().sum::<f64>();
    let whole = cell.text.drawn().filter(|text| text.len() <= SHORT_TEXT);
    let shrinks = format.narrow == Narrow::Shrinks;
    let (text, limit) = match whole {
        Some(text) if drawn(&text) <= within => return (text, size),
        Some(text) if shrinks => (text, within.max(1.0)),
        whole => {
            let digit = drawn("0").max(0.01);
            let scale = format.font.face.known_digit_px().map_or(1.0, |known| known / digit);
            let has = |text: &str, room: f64| {
                let advances = advances(text);
                let counted: f64 = advances.iter().map(|advance| (advance * scale).round()).sum();
                counted.min(advances.iter().sum()) <= room + 0.01
            };
            let shorter = || {
                let general = |n: f64| format.num_fmt.as_ref().is_none_or(|f| f.has_general(n));
                let n = cell.raw.parse().ok().filter(|n| cell.align == HAlign::Right && general(*n))?;
                let most = (within / (digit * scale).round().max(1.0)) as usize;
                let most = most.saturating_sub(usize::from(n < 0.0)).min(GENERAL_CHARS);
                let written = |chars| written(&RawValue::Number(n), format.num_fmt.as_deref(), chars);
                [within, width].into_iter().find_map(|room| (1..=most).rev().filter_map(written).find(|text| has(text, room)))
            };
            let text = whole.and_then(|whole| {
                if has(&whole, within) {
                    return Some(whole);
                }
                shorter().map(Cow::Owned).or_else(|| Some(whole).filter(|whole| has(whole, width)))
            });
            let pounds = || {
                let one = drawn("#").max(digit);
                "#".repeat(((inside / one) as usize).min(MOST_POUNDS)).into()
            };
            (text.unwrap_or_else(pounds), inside.max(1.0))
        }
    };
    let drawn = drawn(&text);
    let size = if drawn > limit { size * limit / drawn } else { size };
    (text, size)
}
