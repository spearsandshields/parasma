//! Kashida (§17.18.44 ST_Jc): a justified line lengthens the joins between
//! the letters of its Arabic words, with tatweels (U+0640), before it widens
//! the spaces between its words.
//!
//! A tatweel is drawn and never text. An item keeps its source text and its
//! place in the paragraph's; the letter before the join widens by the
//! tatweels' advance, and the string the canvas draws has them in it
//! (`Item::drawn_text`).

use std::cmp::Reverse;
use std::ops::Range;

use unicode_bidi::{bidi_class, BidiClass};

use crate::engine::fonts::{FaceCache, FontCache, ShapedRun};
use crate::engine::units::pt_to_px;
use crate::wml::linebreak::{measure_item_text, BreakAfter, Item, CHAR_START_SENTINEL};

const TATWEEL: char = '\u{0640}';

/// The most tatweels a line takes. A line is as wide as its paragraph's
/// indents make it, which is a number the document names, and the string the
/// canvas draws must not grow with it. Declared, not measured in Word: a
/// thousand of the bundled faces' fill a line of Word's widest page, 22 in,
/// at 6 points; what a wider line has left goes to its spaces.
const MAX_TATWEELS: usize = 1000;

/// How far justified lines lengthen their joins (§17.18.44): `lowKashida`
/// "to a slightly longer length", which `both` also applies to Arabic text,
/// `mediumKashida` "to a medium length determined by the consumer", and
/// `highKashida` "to its widest possible length".
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kashida {
    Low,
    Medium,
    High,
}

impl Kashida {
    /// The part of its Arabic words' slack that a line gives their joins; the
    /// spaces take the rest. Declared, not measured in Word: the spec gives
    /// the levels no lengths.
    fn share(self) -> f64 {
        match self {
            Self::Low => 1.0 / 3.0,
            Self::Medium => 2.0 / 3.0,
            Self::High => 1.0,
        }
    }
}

/// The join of a word that a justified line lengthens.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Join {
    /// Its rank among the joins of any word, 0 the best ([`rank`]).
    rank: u8,
    /// Where its tatweels go in the word: the byte the letter after it starts
    /// at.
    at: usize,
    /// How much wider the first tatweel makes the word, which its face may
    /// set otherwise beside one, and how much each tatweel after it does, px.
    first: f64,
    more: f64,
    /// How many tatweels its line gave it.
    tatweels: usize,
}

impl Join {
    /// How much wider one more tatweel makes the word.
    fn step(&self) -> f64 {
        if self.tatweels == 0 {
            self.first
        } else {
            self.more
        }
    }

    /// How much wider the tatweels it has make the word.
    fn added(&self) -> f64 {
        match self.tatweels {
            0 => 0.0,
            n => self.first + self.more * (n - 1) as f64,
        }
    }

    /// `text`, the word's, with the tatweels in it.
    pub(crate) fn draw(&self, mut text: String) -> String {
        text.insert_str(self.at, &String::from(TATWEEL).repeat(self.tatweels));
        text
    }

    /// The join of the part of the word at bytes `part`, when both its letters
    /// are in it.
    pub(crate) fn within(&self, part: &Range<usize>) -> Option<Self> {
        (part.start < self.at && self.at < part.end).then(|| Self {
            at: self.at - part.start,
            ..self.clone()
        })
    }
}

/// Find the one join of each word of a justified paragraph that its lines may
/// lengthen, its best ([`best_join`]). A word whose letters do not connect, or
/// whose face has no tatweel, has none.
///
/// Declared: a word set in two runs is two words here, each with a join of its
/// own, and the join between the runs is not lengthened.
pub(crate) fn find_joins<'f>(items: &mut [Item], font_cache: &'f FontCache, faces: &FaceCache<'f>) {
    for it in items
        .iter_mut()
        .filter(|it| it.char_start != CHAR_START_SENTINEL)
    {
        let Some(run) = it.shaped.as_ref().filter(|run| has_arabic(&run.text)) else {
            continue;
        };
        let Some((rank, at)) = best_join(run) else {
            continue;
        };
        let mut join = Join {
            rank,
            at,
            first: 0.0,
            more: 0.0,
            tatweels: 1,
        };
        let (width, _, Some(long)) =
            measure_item_text(&join.draw(run.text.clone()), &mut it.style, font_cache, faces)
        else {
            continue;
        };
        let tatweel = long
            .glyphs
            .iter()
            .filter(|g| g.cluster as usize == at)
            .map(|g| g.x_advance);
        (join.first, join.more, join.tatweels) = (width - run.total_advance, tatweel.sum(), 0);
        // One next to nothing wide would take tatweels without end.
        if join.first.min(join.more) > pt_to_px(it.style.font_pt) * 0.02 {
            it.join = Some(Box::new(join));
        }
    }
}

/// Lengthen the joins of a justified line's Arabic words by their part of its
/// `slack` at `level`, and return how much wider that makes the line: no more
/// than `slack`, and nothing where no word has a join ([`find_joins`]).
///
/// Declared, not measured in Word: the slack is shared by words, so one
/// Arabic word among Latin ones is not drawn out by the room they all leave;
/// whole tatweels are dealt a word at a time, the best joins first, up to
/// [`MAX_TATWEELS`] to a line; and the only word of a line is left as it is.
/// A word set in two faces is one word here, and one whose characters take
/// two directions is two.
pub(crate) fn lengthen(items: &mut [Item], slack: f64, level: Kashida) -> f64 {
    // Letters an override (§17.3.2.3) sets left to right do not connect.
    let stretches = |it: &Item| it.join.is_some() && it.shaped.as_ref().is_some_and(|run| run.rtl);
    if !items.iter().any(stretches) {
        return 0.0;
    }
    // The items stand as they are drawn, the parts of a word as they read.
    let mut parts: Vec<&Item> = items
        .iter()
        .filter(|it| it.char_start != CHAR_START_SENTINEL)
        .collect();
    parts.sort_by_key(|it| it.char_start);
    let is_word = |word: &&[&Item]| {
        word.iter()
            .any(|it| it.tab.is_none() && !it.is_only_whitespace())
    };
    let in_words = || {
        parts
            .chunk_by(|part, _| part.break_after == BreakAfter::Never)
            .filter(is_word)
    };
    let words = in_words().count();
    if words < 2 {
        return 0.0;
    }
    let arabic = in_words()
        .filter(|word| word.iter().any(|it| has_arabic(&it.text)))
        .count();
    let budget = slack * level.share() * arabic as f64 / words as f64;

    let mut joins: Vec<(u32, &mut Join)> = items
        .iter_mut()
        .filter(|it| stretches(it))
        .filter_map(|it| Some((it.char_start, it.join.as_deref_mut()?)))
        .collect();
    joins.sort_by_key(|(start, join)| (join.rank, *start));
    let (mut left, mut tatweels) = (budget, MAX_TATWEELS);
    while !joins.is_empty() {
        // What is left only shrinks, so a word its next tatweel does not fit
        // is done.
        joins.retain_mut(|(_, join)| {
            let fits = tatweels > 0 && join.step() <= left;
            if fits {
                left -= join.step();
                join.tatweels += 1;
                tatweels -= 1;
            }
            fits
        });
    }
    items.iter_mut().map(widen_letter).sum()
}

/// Widen the letter before the item's join by the tatweels its line gave it,
/// and return by how much. The width is its last glyph's advance, as character
/// spacing's is (§17.3.2.35), so a selection of the letter covers its
/// tatweels.
fn widen_letter(item: &mut Item) -> f64 {
    let Some((at, wider)) = item
        .join
        .as_ref()
        .filter(|join| join.tatweels > 0)
        .map(|join| (join.at, join.added()))
    else {
        return 0.0;
    };
    if let Some(run) = &mut item.shaped {
        let before = run.glyphs.iter_mut().filter(|g| (g.cluster as usize) < at);
        if let Some(g) = before.max_by_key(|g| g.cluster) {
            g.x_advance += wider;
        }
        run.total_advance += wider;
        run.is_simple = false;
    }
    item.width += wider;
    item.content_width += wider;
    wider
}

/// The best join of a word to lengthen: its rank ([`rank`]), and the byte of
/// the letter after it, which the tatweels go before, so they follow the
/// marks of the letter before. Of two with one rank it is the later one. A
/// join is between two letters that connect, neither inside one ligature,
/// which one cluster of the run's glyphs draws, nor a lam and its alef, which
/// always stand as one shape, whatever glyphs a face draws them with.
fn best_join(run: &ShapedRun) -> Option<(u8, usize)> {
    let letters: Vec<(usize, char)> = run
        .text
        .char_indices()
        .filter(|(_, c)| bidi_class(*c) != BidiClass::NSM)
        .collect();
    let connect = |i: usize| {
        letters
            .get(i + 1)
            .is_some_and(|(_, next)| connects(letters[i].1, *next))
    };
    let starts = run.cluster_starts();
    (1..letters.len())
        .filter(|&i| connect(i - 1))
        .filter(|&i| starts.binary_search(&letters[i].0).is_ok())
        .filter(|&i| !(letters[i - 1].1 == '\u{0644}' && is_alef(letters[i].1)))
        .map(|i| {
            let ends = !connect(i);
            let next = letters.get(i + 1).filter(|_| !ends && !connect(i + 1));
            (
                rank(letters[i - 1].1, letters[i].1, ends, next.map(|(_, c)| *c)),
                letters[i].0,
            )
        })
        .min_by_key(|&(rank, at)| (rank, Reverse(at)))
}

/// The rank of the join between two letters, 0 the best to lengthen. `ends`
/// when `after` is in its final form, ending its joined letters, and `next`
/// is the letter after it when that one is.
///
/// Declared, not measured in Word: the order is the customary one of Arabic
/// typesetting; the spec gives none.
fn rank(before: char, after: char, ends: bool, next: Option<char>) -> u8 {
    match (before as u32, after as u32) {
        // At a tatweel the author typed.
        _ if before == TATWEEL || after == TATWEEL => 0,
        // After seen, sheen, sad and dad.
        (0x0633..=0x0636, _) => 1,
        // Before a final teh marbuta, dal, thal or heh.
        (_, 0x0629 | 0x062F | 0x0630) => 2,
        (_, 0x0647) if ends => 2,
        // Before a final alef, tah, zah, lam, kaf or gaf.
        _ if is_alef(after) => 3,
        (_, 0x0637 | 0x0638 | 0x0643 | 0x0644 | 0x06A9 | 0x06AF) if ends => 3,
        // Before a beh, teh, theh, noon or peh and the final reh, zain, alef
        // maksura or yeh it leads to.
        (_, 0x0628 | 0x062A | 0x062B | 0x0646 | 0x067E)
            if matches!(
                next.map(u32::from),
                Some(0x0631 | 0x0632 | 0x0649 | 0x064A | 0x06CC)
            ) =>
        {
            4
        }
        // Before a final waw, ain, ghain, qaf or feh.
        (_, 0x0624 | 0x0648) => 5,
        (_, 0x0639 | 0x063A | 0x0641 | 0x0642) if ends => 5,
        _ => 6,
    }
}

/// Alef, alone or with its madda or hamza: the letters a lam forms its
/// ligature with.
fn is_alef(c: char) -> bool {
    matches!(c as u32, 0x0622 | 0x0623 | 0x0625 | 0x0627)
}

/// How a letter connects to its neighbours, its Unicode `Joining_Type`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Joining {
    /// To the letter before it and the one after: `Dual_Joining`, and the
    /// tatweel's `Join_Causing`.
    Both,
    /// To the letter before it only: `Right_Joining`.
    Before,
}

/// Whether `text` has a letter that connects to another.
fn has_arabic(text: &str) -> bool {
    text.chars().any(|c| joining(c).is_some())
}

/// Whether two letters in a row connect.
fn connects(before: char, after: char) -> bool {
    joining(before) == Some(Joining::Both) && joining(after).is_some()
}

/// The joining type (Unicode's `ArabicShaping.txt`) of a letter of the Arabic,
/// Arabic Supplement and Arabic Extended-A blocks; `None` for one that does
/// not connect and for any other character.
fn joining(c: char) -> Option<Joining> {
    match c as u32 {
        0x0622..=0x0625
        | 0x0627
        | 0x0629
        | 0x062F..=0x0632
        | 0x0648
        | 0x0671..=0x0673
        | 0x0675..=0x0677
        | 0x0688..=0x0699
        | 0x06C0
        | 0x06C3..=0x06CB
        | 0x06CD
        | 0x06CF
        | 0x06D2..=0x06D3
        | 0x06D5
        | 0x06EE..=0x06EF
        | 0x0759..=0x075B
        | 0x076B..=0x076C
        | 0x0771
        | 0x0773..=0x0774
        | 0x0778..=0x0779
        | 0x08AA..=0x08AC
        | 0x08AE
        | 0x08B1..=0x08B2
        | 0x08B9 => Some(Joining::Before),
        0x0620
        | 0x0626
        | 0x0628
        | 0x062A..=0x062E
        | 0x0633..=0x0647
        | 0x0649..=0x064A
        | 0x066E..=0x066F
        | 0x0678..=0x0687
        | 0x069A..=0x06BF
        | 0x06C1..=0x06C2
        | 0x06CC
        | 0x06CE
        | 0x06D0..=0x06D1
        | 0x06FA..=0x06FC
        | 0x06FF
        | 0x0750..=0x0758
        | 0x075C..=0x076A
        | 0x076D..=0x0770
        | 0x0772
        | 0x0775..=0x0777
        | 0x077A..=0x077F
        | 0x08A0..=0x08A9
        | 0x08AF..=0x08B0
        | 0x08B3..=0x08B8
        | 0x08BA..=0x08C8 => Some(Joining::Both),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::fonts::ShapedGlyph;

    /// `word` with one tatweel at its best join, or as it is with none, from
    /// a face that draws a glyph for each letter and its marks, but one for
    /// the letters of `ligature`.
    fn drawn(word: &str, ligature: &str) -> String {
        let inside = word
            .find(ligature)
            .filter(|_| !ligature.is_empty())
            .map(|at| at + 1..at + ligature.len());
        let glyphs = word
            .char_indices()
            .rev()
            .filter(|(at, c)| {
                bidi_class(*c) != BidiClass::NSM && !inside.as_ref().is_some_and(|r| r.contains(at))
            })
            .map(|(at, _)| ShapedGlyph {
                cluster: at as u32,
                x_advance: 5.0,
                x_offset: 0.0,
                y_offset: 0.0,
                gid: 1,
            })
            .collect();
        let run = ShapedRun {
            glyphs,
            total_advance: 0.0,
            text: word.into(),
            is_simple: false,
            rtl: true,
        };
        match best_join(&run) {
            Some((rank, at)) => Join {
                rank,
                at,
                first: 5.0,
                more: 5.0,
                tatweels: 1,
            }
            .draw(word.into()),
            None => word.into(),
        }
    }

    /// The join a word is lengthened at: after a seen, else before a final
    /// dal, heh or teh marbuta, a final alef or lam, a beh that leads to a
    /// final reh, a final waw, and of equals the last.
    #[test]
    fn a_word_is_lengthened_at_its_best_join() {
        for (word, want) in [
            ("مدرسة", "مدرسـة"),
            ("سلام", "سـلام"),
            ("محمد", "محمـد"),
            ("كتاب", "كتـاب"),
            ("طويل", "طويـل"),
            ("كبر", "كـبر"),
            ("كبير", "كبيـر"),
            ("نحو", "نحـو"),
            ("كتــب", "كتـــب"),
        ] {
            assert_eq!(drawn(word, ""), want);
        }
    }

    /// A word is lengthened only where two letters connect: not after a dal,
    /// a reh, an alef or a waw, not at a hamza, and not in Hebrew or Latin.
    #[test]
    fn a_word_whose_letters_do_not_connect_is_left_as_it_is() {
        for word in ["دار", "ورد", "أرز", "ماء", "و", "שלום", "Word", "123"] {
            let want = if word == "ماء" { "مـاء" } else { word };
            assert_eq!(drawn(word, ""), want);
        }
    }

    /// Tatweels go after a letter's marks, never inside a ligature, and never
    /// between a lam and its alef, though the face draws a glyph for each.
    #[test]
    fn marks_ligatures_and_lam_alef_stay_whole() {
        assert_eq!(drawn("مَدَّ", ""), "مَـدَّ");
        assert_eq!(drawn("بلا", ""), "بـلا");
        assert_eq!(drawn("بِلَا", ""), "بِـلَا");
        assert_eq!(drawn("لا", ""), "لا");
        assert_eq!(drawn("لله", ""), "للـه");
        assert_eq!(drawn("لله", "لله"), "لله");
    }

    /// A word split between two directions keeps its join in the part that
    /// holds both its letters.
    #[test]
    fn a_split_word_keeps_its_join_in_the_part_that_holds_it() {
        let at = |at| Join {
            rank: 6,
            at,
            first: 5.0,
            more: 5.0,
            tatweels: 0,
        };
        for (join, head, tail) in [(2, Some(at(2)), None), (6, None, Some(at(2))), (4, None, None)]
        {
            assert_eq!(
                [0..4, 4..8].map(|part| at(join).within(&part)),
                [head, tail],
                "a join at {join} of a word cut at 4"
            );
        }
    }
}
