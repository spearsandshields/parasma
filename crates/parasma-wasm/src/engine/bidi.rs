//! The order in which text of both directions stands (UAX #9), and how a canvas is told it.

use unicode_bidi::{bidi_class, BidiClass, BidiInfo, Level};

/// Whether a character sets text right to left: a letter or a mark (U+200F)
/// that is strong right to left, an Arabic number, or a code that opens a
/// right-to-left embedding, override or isolate. None is below the Hebrew
/// block, which spares most text the class lookup.
pub(crate) fn is_right_to_left(c: char) -> bool {
    use BidiClass::*;
    c >= '\u{0590}' && matches!(bidi_class(c), R | AL | AN | RLE | RLO | RLI)
}

/// The embedding level of each byte of a paragraph, before rule L1. `None` if all of it goes
/// from left to right.
pub(crate) fn levels(text: &str, is_rtl: bool) -> Option<Vec<u8>> {
    if !is_rtl && (text.is_ascii() || !text.chars().any(is_right_to_left)) {
        return None;
    }
    let base = if is_rtl { Level::rtl() } else { Level::ltr() };
    Some(BidiInfo::new(text, Some(base)).levels.iter().map(Level::number).collect())
}

/// `text`, all of one level, as a canvas draws it in that direction, whatever comes first in it:
/// a parenthesis in Hebrew, a blank at its end.
pub(crate) fn directed(text: &str, is_rtl: bool) -> String {
    if is_rtl {
        // A blank at the very end would go to the right of it (L1).
        format!("\u{202e}{text}\u{200f}\u{202c}")
    } else {
        format!("\u{202d}{text}\u{202c}")
    }
}

/// UAX #9 rule L2 over the embedding levels of what stands in a line, one for each piece → the
/// visual order of the pieces, by their indices. Reverses the pieces next to each other from the
/// highest level down to the lowest odd one.
pub(crate) fn visual_order(levels: &[u8]) -> Vec<usize> {
    let n = levels.len();
    let mut order: Vec<usize> = (0..n).collect();
    if n < 2 { return order; }
    let highest = *levels.iter().max().unwrap();
    let lowest_odd = levels.iter().copied().filter(|l| l % 2 == 1).min().unwrap_or(highest + 1);
    let mut level = highest;
    while level >= lowest_odd && level >= 1 {
        let mut i = 0;
        while i < n {
            if levels[order[i]] >= level {
                let start = i;
                while i < n && levels[order[i]] >= level { i += 1; }
                order[start..i].reverse();
            } else { i += 1; }
        }
        level -= 1;
    }
    order
}
