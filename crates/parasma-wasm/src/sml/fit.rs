//! What a number, a truth value or an error shows in its cell, and above all in
//! one that is too narrow for it. Text runs over the cells beside it, is cut or is
//! [`shrunk`]; a number that ran over or was cut would read as another number.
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
//! The blanks that a format sets beside a number (`_x`) count as a part of it. In
//! public files the columns that Excel fitted to such numbers have the room for
//! them too. A filling (`*x`) takes what is left and needs nothing.
//!
//! Declared, not measured in Excel:
//!  - Pound signs show only where the number has not even the margin of the cell
//!    for itself, nor the room of those blanks, which say nothing: it goes without
//!    them then. One that is drawn wider than it counts is drawn smaller.
//!  - They have the colour of the number, a red one also shows red signs.
//!  - An error shows in full or as pound signs, as a truth value does, which was
//!    measured in Excel for Mac. The standard speaks of numbers alone; a part of
//!    `#DIV/0!` or `FALSE` says nothing.
//!  - The indent of a cell (§18.8.1 `@indent`) takes its room from the number. Only
//!    pound signs go across the whole cell.
//!  - A merged cell that a page break cuts has the width that is on its page.

use crate::engine::numfmt::{formatted, Formatted, Part, RawValue, GENERAL_CHARS};

use super::format::CellFormat;
use super::grid::PageCell;
use super::model::{CellText, CellValue, HAlign};
use super::wrap::{room, shown_part, Ends, Ruler, SHORT_TEXT};

/// The most pound signs or characters of a filling in a cell, more than a window
/// shows.
const MOST_SIGNS: usize = 1024;

/// All that `cell` shows if it has the room, in the parts that its `format` asks
/// for. `None` for a number that the format has no text for.
pub(super) fn whole(cell: &PageCell, format: &CellFormat) -> Option<Formatted> {
    whole_of(&cell.value, &cell.text, format)
}

/// The same of a cell that holds `value` with the text `text`.
pub(super) fn whole_of(value: &CellValue, text: &CellText, format: &CellFormat) -> Option<Formatted> {
    match (value.input(), &format.num_fmt) {
        (Some(input), Some(num_fmt)) if num_fmt.has_parts => num_fmt.apply(&input.value(), GENERAL_CHARS),
        _ => text.drawn().map(|text| Formatted::plain(text.into_owned())),
    }
}

/// What `cell`, which holds no text, shows in `width` pixels, `indent` of which stay
/// blank, and the size of its font in points. The `ruler` is for `format`, that of the
/// cell.
pub(super) fn shown(cell: &PageCell, width: f64, indent: f64, format: &CellFormat, ruler: &Ruler) -> (Formatted, f64) {
    let size = ruler.font_pt;
    // Without its margin, but off the gridlines.
    let across = width - 2.0;
    let width = width - indent;
    let within = room(width);
    let whole = whole(cell, format);
    let color = whole.as_ref().and_then(|whole| whole.color);
    let whole = whole.filter(|whole| whole.with_pads(|c| c).len() <= SHORT_TEXT);
    let (shown, limit) = match whole {
        Some(whole) if wide(&whole, ruler, None) <= within => return (whole, size),
        Some(whole) if format.shrinks => (whole, within.max(1.0)),
        whole => {
            let digit = wide(&Formatted::plain("0".into()), ruler, None).max(0.01);
            let scale = format.font.face.known_digit_px().map_or(1.0, |known| known * ruler.scale / digit);
            let has = |shown: &Formatted, room: f64| wide(shown, ruler, Some(scale)) <= room + 0.01;
            let shorter = || {
                let CellValue::Number(n) = cell.value else { return None };
                format.num_fmt.as_ref().is_none_or(|f| f.has_general(n)).then_some(())?;
                let most = (within / (digit * scale).round().max(1.0)) as usize;
                let most = most.saturating_sub(usize::from(n < 0.0)).min(GENERAL_CHARS);
                let formatted = |chars| formatted(&RawValue::Number(n), format.num_fmt.as_deref(), chars);
                [within, width].into_iter().find_map(|room| (1..=most).rev().filter_map(formatted).find(|shown| has(shown, room)))
            };
            let shown = whole.and_then(|mut whole| {
                if has(&whole, within) {
                    return Some(whole);
                }
                shorter().or_else(|| {
                    if !has(&whole, width) {
                        whole.parts.retain(|part| !matches!(part, Part::Pad(_)));
                    }
                    has(&whole, width).then_some(whole)
                })
            });
            let pounds = || {
                let one = wide(&Formatted::plain("#".into()), ruler, None).max(digit);
                let signs = "#".repeat(((across / one) as usize).min(MOST_SIGNS));
                (Formatted { color, ..Formatted::plain(signs) }, across.max(1.0))
            };
            shown.map_or_else(pounds, |shown| (shown, (width - 2.0).max(1.0)))
        }
    };
    let drawn = wide(&shown, ruler, None);
    let size = if drawn > limit { size * limit / drawn } else { size };
    (shown, size)
}

/// The least size in points that a text shrinks to. Declared, not measured in Excel: it
/// is the least that one can choose there. A text that is still too long is cut off.
const LEAST_PT: f64 = 1.0;

/// The share of its size in which `text` has room on one line of `room` pixels, as drawn
/// with the `ruler`: all, or less (§18.8.1 `@shrinkToFit`). Of a long text no more is
/// read than has room in the least size.
///
/// The sizes of a text in several fonts keep their proportion, as seen in Excel for Mac.
/// Declared: the largest of them has [`LEAST_PT`] at least.
pub(super) fn shrunk(text: &str, room: f64, ruler: &Ruler) -> f64 {
    let least = LEAST_PT / ruler.largest_pt();
    let (_, lines) = shown_part(text, HAlign::Left, Ends::Never, ruler, &|lines| lines[0].advance * least >= room);
    (room / lines[0].advance).max(least).min(1.0)
}

/// `shown` as often as it has room in `room` pixels, and at least once: "The value of
/// the cell should be filled across the entire width of the cell" (§18.18.40 `fill`),
/// of which "only whole values" show. It takes from what is `left` for fillings, as
/// they do in [`pieces`].
pub(super) fn filled(shown: Formatted, room: f64, left: &mut usize, ruler: &Ruler) -> Formatted {
    let once = shown.with_pads(|_| ' ');
    let advance: f64 = ruler.advances(&once, true).iter().sum();
    let fits = if advance > 0.0 { (room / advance) as usize } else { 1 };
    let count = fits.min(MOST_SIGNS.min(*left) / once.len().max(1)).max(1);
    *left = left.saturating_sub(count * once.len());
    Formatted { color: shown.color, ..Formatted::plain(once.repeat(count)) }
}

/// How wide `shown` is drawn, with nothing filled. Or what it counts, if that is
/// less: whole pixels for each character, which has `scale` times its advance.
///
/// Without a font each width is a guess. The characters that are narrow in most
/// fonts have none then, so that no guess turns a number to pound signs.
#[inline(never)] // It is called from many places, and small in the binary so.
fn wide(shown: &Formatted, ruler: &Ruler, scale: Option<f64>) -> f64 {
    let text = shown.with_pads(|c| c);
    let mut advances = ruler.advances(&text, false);
    if ruler.font.is_none() {
        text.match_indices(|c: char| !c.is_alphanumeric()).for_each(|(at, _)| advances[at] = 0.0);
    }
    let drawn = advances.iter().sum();
    scale.map_or(drawn, |scale| advances.iter().map(|advance| (advance * scale).round()).sum::<f64>().min(drawn))
}

/// A part of a line that stands in it by itself: the text that is drawn there, or
/// `None` for what is skipped, and how wide it is.
pub(super) type Piece = (Option<String>, f64);

/// The parts of a line in a cell with `room` pixels for it, from left to right. A
/// filling has all that the others leave (§18.8.31), so that the line has the whole
/// room then and it does not matter which side the text is held at. What is too
/// little for one more of its characters is blank, at its end.
///
/// Declared: a filling has at most [`MOST_SIGNS`] characters, and those of a view
/// no more than are `left`. One without a width does not show.
pub(super) fn pieces(shown: Formatted, room: f64, left: &mut usize, ruler: &Ruler) -> Vec<Piece> {
    let one = |c: char| ruler.advances(c.encode_utf8(&mut [0; 4]), false).iter().sum::<f64>();
    let mut rest = room;
    let mut filling = None;
    let mut pieces = Vec::new();
    for part in shown.parts {
        let (text, advance) = match part {
            Part::Text(text) => {
                let advance = ruler.advances(&text, true).iter().sum();
                (Some(text), advance)
            }
            Part::Pad(c) => (None, one(c)),
            Part::Fill(c) => {
                filling = Some((pieces.len(), c));
                (Some("".into()), 0.0)
            }
        };
        rest -= advance;
        pieces.push((text, advance));
    }
    if let Some((at, c)) = filling.filter(|_| rest > 0.0) {
        let one = one(c);
        let count = if one > 0.0 && !c.is_whitespace() { (rest / one) as usize } else { 0 };
        let count = count.min(MOST_SIGNS).min(*left);
        *left -= count;
        pieces[at] = (Some(c.to_string().repeat(count)), rest);
    }
    pieces
}
