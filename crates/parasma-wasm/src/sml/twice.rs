//! The rules for what a range holds more than once, and for what it holds once (§18.18.12,
//! `duplicateValues` and `uniqueValues`).

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use super::formula::{fifteen_digits, folded};
use super::model::CellValue;

/// The longest text that is read again for each cell that holds it. Any other of the workbook's
/// table is read once, so that a few of them in very many cells take no time.
const SHORT: usize = 64;

/// Two cells that hold the same have the same key.
///
/// Measured in Excel for Mac: the number 1 and the text "1" are the same, and so are texts that
/// differ in their case, two empty texts and two equal errors. Declared, not measured: what
/// shows alike in the formula bar is the same, and nothing else is. So numbers go by the 15
/// digits that Excel has of them, and TRUE is the text "TRUE" as well, but the text "007" is
/// neither the text "7" nor the number.
///
/// Declared: in Excel the text "a*" is there twice beside "a", as `*` stands for any letters
/// where it counts them. Here it is not, as no one who reads the two would say so.
///
/// Declared: a key has 64 bits. Of two million texts that all differ, two have the same one by
/// a chance of one to ten million, and show as if they were the same.
fn key(value: &CellValue) -> u64 {
    let number = match value {
        CellValue::Number(number) => Some(*number),
        CellValue::Text(text) => {
            let number = text.parse().ok();
            number.filter(|number| CellValue::Number(*number).bar_text().eq_ignore_ascii_case(text))
        }
        _ => None,
    };
    match number {
        // Of the two zeros the one without a sign.
        Some(number) => fifteen_digits(number + 0.0).to_bits(),
        None => {
            let mut hasher = DefaultHasher::new();
            folded(&value.bar_text()).for_each(|letter| letter.hash(&mut hasher));
            hasher.finish()
        }
    }
}

/// The [`key`]s of the long texts that a pass over a sheet has read, by where they are.
#[derive(Default)]
pub(super) struct Keys(HashMap<*const u8, u64>);

impl Keys {
    /// The key of `value`.
    pub(super) fn of(&mut self, value: &CellValue) -> u64 {
        // One that no other has a share in is only in this cell, and is gone after the row.
        let kept = match value {
            CellValue::Text(text) if text.len() > SHORT && Rc::strong_count(&text.letters) > 1 => Some(text.as_ptr()),
            _ => None,
        };
        kept.map_or_else(|| key(value), |at| *self.0.entry(at).or_insert_with(|| key(value)))
    }
}

/// A cell in a row and a column as one number.
pub(super) fn place((row, col): (u32, u32)) -> u64 {
    u64::from(row) << 32 | u64::from(col)
}

/// The cells of a range that hold what another one of them holds as well.
#[derive(Debug, PartialEq)]
pub(crate) struct Twice {
    /// Their [`place`]s, in order.
    places: Box<[u64]>,
    /// Whether there can be cells in the range of which nothing is known.
    lacks_one: bool,
}

impl Twice {
    /// Those among `cells`, each a key and a [`place`].
    pub(super) fn among(mut cells: Vec<(u64, u64)>, lacks_one: bool) -> Self {
        cells.sort_unstable();
        let same = cells.chunk_by(|one, other| one.0 == other.0).filter(|same| same.len() > 1);
        let mut places: Vec<_> = same.flatten().map(|cell| cell.1).collect();
        places.sort_unstable();
        Twice { places: places.into(), lacks_one }
    }

    /// Whether the cell in a row and a column, one that holds something, is among them. `None`
    /// if that is not known: a cell of which nothing is known could hold the same as one that
    /// is there once, and changes nothing for the others.
    pub(super) fn has(&self, at: (u32, u32)) -> Option<bool> {
        let is_there = self.places.binary_search(&place(at)).is_ok();
        (is_there || !self.lacks_one).then_some(is_there)
    }
}
