//! Kashida (§17.18.44 ST_Jc): `mediumKashida` and `highKashida` lengthen one
//! join between the letters of each Arabic word, with tatweels (U+0640).
//!
//! The length is part of the word before the paragraph is broken into lines,
//! and the lines that are not stretched give it back ([`set_as_last`]).
//!
//! A tatweel is drawn and never text. An item keeps its source text and its
//! place in the paragraph's; the letter before the join widens by the
//! tatweels' advance, and the string the canvas draws has them in it
//! (`Item::drawn_text`).

use std::cmp::Reverse;
use std::ops::Range;

use ooxml_wml::types::STJc;
use unicode_bidi::{bidi_class, BidiClass};

use crate::engine::fonts::{FaceCache, FontCache, ShapedRun};
use crate::wml::linebreak::{
    measure_item_text, resolve_tab, tab_lookaheads, BreakAfter, Item, CHAR_START_SENTINEL,
};
use crate::wml::paragraph::ResolvedTabStops;

const TATWEEL: char = '\u{0640}';

/// How many tatweels of its face longer a paragraph aligned `jc` makes one
/// join of each Arabic word, if it does. MEASURED IN WORD in Arial and Times
/// New Roman, at 12 and 24 points: the length follows the size of the text
/// and not the room its line has left.
///
/// DEVIATION, declared: §17.18.44 has `lowKashida` lengthen them "to a
/// slightly longer length", and `both` apply it to Arabic text. Word lengthens
/// none under either. The spec leaves the medium length to the consumer, and
/// calls the high one the "widest possible".
pub(crate) fn tatweels(jc: STJc) -> Option<f64> {
    match jc {
        STJc::MediumKashida => Some(1.0),
        STJc::HighKashida => Some(2.25),
        _ => None,
    }
}

/// The join of a word that its paragraph lengthens.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Join {
    /// Where its tatweels go in the word: the byte the letter after it starts
    /// at.
    at: usize,
    /// How much wider it makes the word, px.
    wider: f64,
    /// How many tatweels are drawn there, whole ones.
    drawn: usize,
    /// How much wider than the string with those in it the word is, px.
    short: f64,
}

impl Join {
    /// `text`, the word's, with the tatweels in it.
    pub(crate) fn draw(&self, mut text: String) -> String {
        text.insert_str(self.at, &String::from(TATWEEL).repeat(self.drawn));
        text
    }

    /// How far the drawn string is stretched to be as wide as the word with
    /// its join, `letters` px, where it is not.
    ///
    /// Declared, not what Word draws: a length that is not a whole number of
    /// tatweels, the high one, is drawn with the whole ones it holds, and the
    /// string stretched over the rest, one or two hundredths of a word's
    /// width, its letters with it. So the stroke has no gap and no bump.
    pub(crate) fn stretch(&self, letters: f64) -> Option<f64> {
        (self.short.abs() > 1e-3).then(|| letters / (letters - self.short))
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

/// Make the best join ([`best_join`]) of each word of a paragraph `tatweels`
/// tatweels longer. A word whose letters do not connect, or whose face has no
/// tatweel, is left as it is. The items are in logical order, the explicit
/// codes they start under settled (`bidi::carry_explicits`).
///
/// Declared, not measured in Word: a word set in two runs is two words here,
/// each with a join of its own, and the join between the runs is not
/// lengthened.
pub(crate) fn lengthen<'f>(
    items: &mut [Item],
    tatweels: f64,
    font_cache: &'f FontCache,
    faces: &FaceCache<'f>,
) {
    for word in items.chunk_by_mut(|part, _| part.break_after == BreakAfter::Never) {
        let joins = word.iter().enumerate().filter_map(|(i, it)| {
            let (rank, at) = best_join(joined_letters(it)?)?;
            // Letters an override (§17.3.2.3) sets left to right do not
            // connect.
            let connect = !it.explicit.after(&it.text[..at]).override_ltr();
            connect.then_some((rank, Reverse((i, at))))
        });
        if let Some((_, Reverse((i, at)))) = joins.min() {
            lengthen_at(&mut word[i], at, tatweels, font_cache, faces);
        }
    }
}

/// The glyphs of an item of paragraph text with letters that connect.
fn joined_letters(item: &Item) -> Option<&ShapedRun> {
    let run = item.shaped.as_ref()?;
    (item.char_start != CHAR_START_SENTINEL && has_arabic(&run.text)).then_some(run)
}

/// Make the join of `item` before byte `at` `tatweels` tatweels longer, where
/// its face has one.
fn lengthen_at<'f>(
    item: &mut Item,
    at: usize,
    tatweels: f64,
    font_cache: &'f FontCache,
    faces: &FaceCache<'f>,
) {
    let mut join = Join {
        at,
        wider: 0.0,
        drawn: tatweels as usize,
        short: 0.0,
    };
    let Some(text) = item.shaped.as_ref().map(|run| join.draw(run.text.clone())) else {
        return;
    };
    let (_, letters, Some(long)) = measure_item_text(&text, &mut item.style, font_cache, faces)
    else {
        return;
    };
    let tatweel = long.glyphs.iter().filter(|g| g.cluster as usize == at);
    join.wider = tatweels * tatweel.map(|g| g.x_advance).sum::<f64>();
    join.short = item.content_width + join.wider - letters;
    widen_letter(item, at, join.wider);
    item.join = Some(Box::new(join));
}

/// Widen the letter before byte `at` of the item. The width is its last
/// glyph's advance, as character spacing's is (§17.3.2.35), so a selection of
/// the letter covers its tatweels.
fn widen_letter(item: &mut Item, at: usize, wider: f64) {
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
}

/// Give back what the words of a line were lengthened by, and set its tabs
/// again: a paragraph's last line has no kashida (seen in Word). `items` are
/// the line's, in logical order, and `x` is where they start from its
/// paragraph's leading edge; no tab reaches past `room` from there.
///
/// Declared, not measured in Word: a line that a page or column break ends is
/// set as the last (`BreakAfter::sets_as_last`) and has none either; and the
/// lines are broken with the lengths, so a last word that has room only
/// without them still stands on a line of its own.
pub(crate) fn set_as_last(items: &mut [Item], x: f64, room: f64, tab_stops: &ResolvedTabStops) {
    let mut shorter = false;
    for item in items.iter_mut() {
        if let Some(join) = item.join.take() {
            widen_letter(item, join.at, -join.wider);
            shorter = true;
        }
    }
    if !shorter {
        return;
    }
    let looks = tab_lookaheads(items);
    let mut at = 0.0;
    for (item, look) in items.iter_mut().zip(looks) {
        if item.tab.is_some() {
            resolve_tab(item, x + at, look, tab_stops);
            item.keep_tab_within(room - at);
        }
        at += item.width;
    }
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
/// The spec gives no order. This is the customary one of Arabic typesetting,
/// with a last place for the joins of a heh inside its joined letters: it takes
/// the joins that Word was seen to take in 49 words, in Arial and Times New
/// Roman. Declared: what those words do not settle, such as a tatweel the
/// author typed, is the custom's and not Word's.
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
        // Beside a heh that goes on to another letter.
        (_, 0x0647) | (0x0647, _) => 7,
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
            Some((_, at)) => Join {
                at,
                wider: 5.0,
                drawn: 1,
                short: 0.0,
            }
            .draw(word.into()),
            None => word.into(),
        }
    }

    /// The join of each word that Word lengthens, seen in Word in Arial and
    /// Times New Roman: `ـ` marks it. The one word it left alone, "أن", has
    /// none.
    #[test]
    fn a_word_is_lengthened_at_the_join_word_takes() {
        let seen = "يولـد جميـع النـاس أحـرارا متسـاوين فـي الكرامـة والحقـوق \
            وقـد وهبـوا عقـلا وضـميرا وعلـيهم يعامـل بعضـهم بعضـا بـروح الإخـاء \
            ولكـل إنسـان حـق التمتـع بكافـة والحريـات الـواردة هـذا الإعـلان \
            بسـم سلسـلة كتـاب مكتبـة محمـد شـمس نهـر بيـت طويـل كبيـر صـغير \
            مدينـة جديـدة قلـم لغـة عربيـة سـيارة طفـل حليـب عنـب تفـاح مشـمش \
            أن";
        let ours: Vec<String> = seen
            .split_whitespace()
            .map(|word| drawn(&word.replace(TATWEEL, ""), ""))
            .collect();
        assert_eq!(ours, seen.split_whitespace().collect::<Vec<_>>());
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
            at,
            wider: 5.0,
            drawn: 1,
            short: 0.0,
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
