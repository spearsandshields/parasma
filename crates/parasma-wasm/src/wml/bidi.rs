//! Bidirectional text (§17.3.1.6 `w:bidi`, §17.3.2.8 `w:dir`, §17.3.2.3
//! `w:bdo`, §17.3.2.30 `w:rtl`): the embedding levels of a line's characters
//! (UAX #9) and the line's items in visual order (rule L2).

use unicode_bidi::{bidi_class, BidiClass, BidiInfo, Level};

use crate::Item;

/// An explicit directional code of UAX #9, what a `w:dir` (§17.3.2.8) or a
/// `w:bdo` (§17.3.2.3) element stands for: an embedding (RLE, LRE: X2, X3)
/// or an override (RLO, LRO: X4, X5), closed by a PDF (X7) where the
/// element ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Explicit {
    Lre,
    Rle,
    Lro,
    Rlo,
}

impl Explicit {
    /// What a `w:dir` stands for.
    pub(crate) fn embedding(rtl: bool) -> Self {
        if rtl {
            Self::Rle
        } else {
            Self::Lre
        }
    }

    /// What a `w:bdo` stands for.
    pub(crate) fn override_of(rtl: bool) -> Self {
        if rtl {
            Self::Rlo
        } else {
            Self::Lro
        }
    }

    const ALL: [Self; 4] = [Self::Lre, Self::Rle, Self::Lro, Self::Rlo];

    fn code(self) -> char {
        ['\u{202A}', '\u{202B}', '\u{202D}', '\u{202E}'][self as usize]
    }

    /// The code a character of the text is, if it is one.
    fn of(c: char) -> Option<Self> {
        Self::ALL.into_iter().find(|code| code.code() == c)
    }
}

/// A stack of explicit codes, outermost first: the `w:dir` and `w:bdo`
/// elements a run sits in, or the codes in force where an item's text starts.
/// Fixed in size, so a content walk's context stays `Copy`. DEVIATION,
/// declared: a code nested deeper than `DEPTH` adds nothing, and its content
/// takes the codes around it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Explicits([Option<Explicit>; Explicits::DEPTH]);

impl Explicits {
    const DEPTH: usize = 16;

    /// These codes with `code` inside them.
    pub(crate) fn with(mut self, code: Explicit) -> Self {
        if let Some(slot) = self.0.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(code);
        }
        self
    }

    /// These codes as the explicit formatting characters in `text` leave
    /// them: an embedding or an override opens (X2–X5) and a PDF closes the
    /// innermost one (X7). DEVIATION, declared: an isolate (X5a–X6a) is
    /// followed within `text` only. The codes inside one are passed over, but
    /// one that `text` leaves open does not hold the codes of the text after.
    pub(crate) fn after(mut self, text: &str) -> Self {
        let mut isolates = 0usize;
        for c in text.chars() {
            match c {
                '\u{2066}'..='\u{2068}' => isolates += 1,
                '\u{2069}' => isolates = isolates.saturating_sub(1),
                _ if isolates > 0 => {}
                '\u{202C}' => {
                    if let Some(innermost) = self.0.iter_mut().rev().find(|slot| slot.is_some()) {
                        *innermost = None;
                    }
                }
                c => {
                    if let Some(code) = Explicit::of(c) {
                        self = self.with(code);
                    }
                }
            }
        }
        self
    }

    fn codes(&self) -> impl Iterator<Item = Explicit> + '_ {
        self.0.iter().map_while(|code| *code)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0[0].is_none()
    }

    /// The innermost code is an override: the text takes its direction
    /// whatever the classes of its characters.
    pub(crate) fn overrides(&self) -> bool {
        matches!(self.codes().last(), Some(Explicit::Lro | Explicit::Rlo))
    }

    /// The innermost code is an override left to right: Arabic letters under it
    /// do not connect.
    pub(crate) fn override_ltr(&self) -> bool {
        self.codes().last() == Some(Explicit::Lro)
    }

    /// Write the codes that take a string from `self` to `next`: a PDF for
    /// each code of `self` that `next` does not share, then `next`'s own.
    fn push_change(&self, next: &Self, out: &mut String) {
        let shared = self
            .codes()
            .zip(next.codes())
            .take_while(|(a, b)| a == b)
            .count();
        out.extend(std::iter::repeat_n(
            '\u{202C}',
            self.codes().count() - shared,
        ));
        out.extend(next.codes().skip(shared).map(Explicit::code));
    }
}

/// Stamp each of a paragraph's items, in logical order, with the explicit
/// codes in force where its text starts: those of its run's direction markup,
/// as the explicit formatting characters before it in the paragraph left
/// them. A PDF in the text can close a `w:dir` on the line before the one
/// its element ends on, and a line read on its own would not know (X1–X8 are
/// the paragraph's).
pub(crate) fn carry_explicits(items: &mut [Item]) {
    let (mut markup, mut state) = (Explicits::default(), Explicits::default());
    for it in items {
        if it.explicit != markup {
            let mut change = String::new();
            markup.push_change(&it.explicit, &mut change);
            (markup, state) = (it.explicit, state.after(&change));
        }
        it.explicit = state;
        state = state.after(&it.text);
    }
}

/// UAX#9 rule L2 over a per-item embedding-level array → the visual order
/// (item indices). Reverse contiguous item runs from the highest level down to
/// the lowest odd level. `bidi_reorder_line` splits items where their level
/// changes, so each item here has one level.
pub(crate) fn bidi_l2_order(levels: &[u8]) -> Vec<usize> {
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

/// Could rule L2 permute this run of items?
///
/// The negation of `bidi_reorder_line`'s fast path, hoisted so the two cannot
/// drift: an LTR paragraph with nothing right to left in its text, no explicit
/// code and no `rtl` mark is left in logical order, and only paragraphs for which
/// this is TRUE need their pristine logical item order preserved for the re-pack
/// sites (`ParagraphCache::logical_items`).
/// Over-approximate by design — a paragraph can satisfy this and still not
/// permute — because the cost of a false positive is one `Vec<Item>` clone on a
/// bidi document, and the cost of a false negative is silent corruption.
pub(crate) fn may_reorder(items: &[Item], base_rtl: bool) -> bool {
    base_rtl
        || items
            .iter()
            .any(|it| it.rtl_run || !it.explicit.is_empty() || it.text.chars().any(is_right_to_left))
}

/// Whether a character sets text right to left: a letter or a mark (U+200F)
/// that is strong right to left, an Arabic number, or a code that opens a
/// right-to-left embedding, override or isolate. None is below the Hebrew
/// block, which spares most text the class lookup.
fn is_right_to_left(c: char) -> bool {
    use BidiClass::*;
    c >= '\u{0590}' && matches!(bidi_class(c), R | AL | AN | RLE | RLO | RLI)
}

/// Which characters a run's `rtl` mark (§17.3.2.30) turns right to left,
/// given the classes of the line's characters: the neutral and the weak ones,
/// except a number (EN, AN) and a separator or terminator that is part of one
/// (W4, W5). A stretch of one class is one answer: a separator is part of a
/// number only alone between two digits, and terminators all are where a digit
/// stands at either end of them.
///
/// DEVIATION, declared: neither are the characters the algorithm sets apart,
/// a nonspacing mark (it takes its base's class, W1), a boundary neutral
/// (removed, X9), a segment or paragraph separator (reset to the paragraph's
/// level, L1). The spec leaves open whether "part of a number" bounds the
/// terminator and common separator exceptions as it does the European
/// separator one; it is read as bounding all three, in every script.
fn turned_by_rtl_mark(classes: &[BidiClass]) -> Vec<bool> {
    use BidiClass::*;
    let mut turned = Vec::with_capacity(classes.len());
    let mut before = None;
    for stretch in classes.chunk_by(|a, b| a == b) {
        let end = turned.len() + stretch.len();
        let after = classes.get(end).copied();
        let alone = stretch.len() == 1;
        let turns = match stretch[0] {
            WS | ON => true,
            ES => !(alone && before == Some(EN) && after == Some(EN)),
            CS => !(alone && before == after && matches!(before, Some(EN | AN))),
            ET => before != Some(EN) && after != Some(EN),
            _ => false,
        };
        turned.resize(end, turns);
        before = Some(stretch[0]);
    }
    turned
}

/// The text UAX #9 reads for a line of items: each item's text, with the
/// explicit codes it starts under (§17.3.2.8, §17.3.2.3, `carry_explicits`)
/// inserted where they differ from those the text before left, and each character an `rtl`
/// mark turns right to left (§17.3.2.30) replaced by U+200F, a strong
/// right-to-left character. `at[i][k]` is where item `i`'s `k`th character
/// stands in it. The items' own text never changes. A list number's is not
/// in it, so it has no such place.
///
/// DEVIATION, declared: a list number (§17.9) is read apart from the text it
/// stands before, at the paragraph's level, as an isolate is (X5a-X5c). The
/// format names no direction for it. With a tab as its suffix (§17.9.28) it
/// is a segment of the line of its own (L1), and this reads every number of a
/// list alike, whatever its suffix and the text after it. In one text with
/// them the period of "a." would take the side its neighbours give it, and
/// the "1." before a "2024" would join it into one number. Not measured in
/// Word.
struct Analysis {
    text: String,
    at: Vec<Vec<usize>>,
}

impl Analysis {
    fn of(items: &[Item]) -> Self {
        let is_text = |it: &&Item| it.list_number.is_none();
        let classes: Vec<BidiClass> = items
            .iter()
            .filter(is_text)
            .flat_map(|it| it.text.chars())
            .map(bidi_class)
            .collect();
        let mut turned = turned_by_rtl_mark(&classes).into_iter();
        let mut text = String::new();
        let mut at = Vec::with_capacity(items.len());
        let mut codes = Explicits::default();
        for it in items {
            if !is_text(&it) {
                at.push(Vec::new());
                continue;
            }
            codes.push_change(&it.explicit, &mut text);
            codes = it.explicit.after(&it.text);
            let mut item_at = Vec::with_capacity(it.text.len());
            for (c, turned) in it.text.chars().zip(&mut turned) {
                item_at.push(text.len());
                text.push(if it.rtl_run && turned { '\u{200F}' } else { c });
            }
            at.push(item_at);
        }
        Analysis { text, at }
    }
}

/// Reorder a line's items into UAX #9 visual order (rule L2) for display,
/// with the paragraph's base direction from `<w:bidi/>` (§17.3.1.6, HL1).
///
/// The levels come from one pass of the algorithm over the line's
/// [`Analysis`], its explicit codes and `rtl` marks applied there, so an
/// item's text and byte span never change and search, copy and selection
/// read the source text. An item whose characters resolve to more than one
/// level is split where the level changes: "1. " before Hebrew in a
/// right-to-left paragraph is drawn as "1" and ". ", each at its own level.
/// Only plain text with its own glyphs splits ([`Item::split`]). Each
/// item is stamped with its place in the text (`Item.line_order`) and its
/// level's parity (`Item.rtl`), and a shaped one stores its glyphs in that
/// direction, which its script did not give a run of neutrals at a
/// right-to-left level, or an overridden run.
///
/// Returns how many items the splits added. A line with nothing right to left
/// in its text, no explicit code and no `rtl` mark in a left-to-right paragraph
/// is left as it is ([`may_reorder`]). The explicit levels are the paragraph's
/// ([`carry_explicits`]). DEVIATION, declared: the weak and neutral types are
/// resolved per line, not over the paragraph's isolating run sequences, and
/// rule L1 is not applied.
pub(crate) fn bidi_reorder_line(items: &mut Vec<Item>, base_rtl: bool) -> usize {
    if !may_reorder(items, base_rtl) {
        return 0;
    }
    let base = if base_rtl { Level::rtl() } else { Level::ltr() };
    let analysis = Analysis::of(items);
    let info = BidiInfo::new(&analysis.text, Some(base));
    let level_at = |byte: usize| info.levels[byte].number();
    let n = items.len();
    let mut pieces: Vec<(Item, u8)> = Vec::with_capacity(n);
    for (it, at) in std::mem::take(items).into_iter().zip(&analysis.at) {
        let Some(&first) = at.first() else {
            pieces.push((it, base.number()));
            continue;
        };
        let mut level = level_at(first);
        let (mut cuts, mut cut_levels) = (Vec::new(), vec![level]);
        let mut points = None;
        for ((byte, _), &a) in it.text.char_indices().zip(at).skip(1) {
            if level_at(a) == level {
                continue;
            }
            let points = points.get_or_insert_with(|| it.split_points());
            if points.binary_search(&byte).is_ok() {
                level = level_at(a);
                cuts.push(byte);
                cut_levels.push(level);
            }
        }
        if cuts.is_empty() {
            pieces.push((it, level));
        } else {
            pieces.extend(it.split(&cuts).into_iter().zip(cut_levels));
        }
    }
    let levels: Vec<u8> = pieces.iter().map(|(_, level)| *level).collect();
    let mut placed: Vec<Option<Item>> = pieces
        .into_iter()
        .zip(0..)
        .map(|((mut it, level), place)| {
            it.line_order = place;
            it.rtl = level % 2 == 1;
            // A number of right-to-left letters keeps its glyphs in their
            // order in a left-to-right paragraph: it is drawn as one string.
            if let Some(run) = it
                .shaped
                .as_mut()
                .filter(|_| it.rtl || it.list_number.is_none())
            {
                run.store(it.rtl);
            }
            Some(it)
        })
        .collect();
    items.extend(
        bidi_l2_order(&levels)
            .into_iter()
            .filter_map(|i| placed[i].take()),
    );
    // The parts of an equation are read left to right, whatever is beside it.
    let goes_on = |after: &Item, before: &Item| {
        before.math.as_ref().is_some_and(|m| m.goes_on())
            && before.line_order + 1 == after.line_order
    };
    items.chunk_by_mut(goes_on).for_each(<[Item]>::reverse);
    items.len() - n
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In a run marked `rtl`, "." turns a space or a mark right to left and
    /// "-" leaves a character its class: a number whole, a separator alone
    /// between its digits, and every terminator beside one.
    #[test]
    fn an_rtl_mark_turns_neutrals_and_leaves_numbers_whole() {
        for (text, want) in [
            ("ab c!", "--.-."),
            ("1,000", "-----"),
            ("1+2 1++2", "---.-..-"),
            ("1,,2 a,2", "-..-.-.-"),
            ("٣,٤ ٣,4", "---.-.-"),
            ("##12## #,", "------..."),
        ] {
            let classes: Vec<BidiClass> = text.chars().map(bidi_class).collect();
            let turned: String = turned_by_rtl_mark(&classes)
                .into_iter()
                .map(|t| if t { '.' } else { '-' })
                .collect();
            assert_eq!(turned, want, "{text:?}");
        }
    }
}
