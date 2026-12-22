//! The parts of a word that no one face sets (§17.3.2.26): Noto Sans Arabic
//! has no parentheses, and Arimo no Arabic, so `(كبير)` takes both.
//!
//! Declared: the spec names no face for a character the face of its slot
//! lacks, and leaves the choice to the consumer.

use std::ops::Range;

use unicode_bidi::{bidi_class, BidiClass};

use crate::engine::fonts::{font_slot_class, script_face, FontSlot};

/// The parts of `word`, each its bytes and the face that sets it:
/// the first of `faces` that `sets` it, and for Hebrew or Arabic characters
/// the script's own face after the first two of them. Letters stay together, with
/// their marks ([`units`]), and what no face sets is a part in the first, so
/// that the rest is measured.
pub(crate) fn parts_by_face<'a>(
    word: &str,
    faces: [&'a str; 3],
    sets: impl Fn(&str, &str) -> bool,
) -> Vec<(Range<usize>, &'a str)> {
    let [first, second, last] = faces;
    let mut parts: Vec<(Range<usize>, &str, bool)> = Vec::new();
    for bytes in units(word) {
        let unit = &word[bytes.clone()];
        let tried = [
            Some(first),
            Some(second),
            unit.chars().find_map(script_face),
            Some(last),
        ];
        let found = tried.into_iter().flatten().find(|face| sets(face, unit));
        let (face, set) = (found.unwrap_or(first), found.is_some());
        match parts.last_mut() {
            Some(part) if (part.1, part.2) == (face, set) => part.0.end = bytes.end,
            _ => parts.push((bytes, face, set)),
        }
    }
    parts
        .into_iter()
        .map(|(bytes, face, _)| (bytes, face))
        .collect()
}

/// The units of `word`, the stretches one face has to set, for their letters
/// join and their marks stand on them: letters in a row, those of a
/// complex script with its digits and punctuation, and any other character
/// alone. Letters with different faces of their own ([`script_face`]) never
/// join; a digit or a punctuation mark stays with either. A mark, a joiner or non-joiner, an emoji's skin tone and a space stay
/// with the character before them, and a joiner between two pictures makes
/// them one emoji.
fn units(word: &str) -> Vec<Range<usize>> {
    let complex = |c: char| font_slot_class(c) == FontSlot::ComplexScript;
    let together = |before: char, c: char| {
        let letters = complex(before) || (before.is_alphabetic() && c.is_alphabetic());
        let own_face = |c: char| script_face(c).filter(|_| c.is_alphabetic());
        let own_faces = own_face(before).zip(own_face(c));
        complex(before) == complex(c) && letters && own_faces.is_none_or(|(a, b)| a == b)
    };
    let mut units: Vec<Range<usize>> = Vec::new();
    let mut last: Option<char> = None;
    for (at, c) in word.char_indices() {
        let follows = matches!(c, ' ' | '\u{1f3fb}'..='\u{1f3ff}')
            || matches!(bidi_class(c), BidiClass::NSM | BidiClass::BN);
        let joined = word[..at].ends_with('\u{200d}');
        let one_emoji = |before: char| joined && !before.is_alphanumeric() && !c.is_alphanumeric();
        let end = at + c.len_utf8();
        match units.last_mut() {
            Some(unit)
                if follows
                    || last.is_some_and(|before| together(before, c) || one_emoji(before)) =>
            {
                unit.end = end
            }
            _ => units.push(at..end),
        }
        if !follows {
            last = Some(c);
        }
    }
    units
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(word: &str) -> Vec<&str> {
        units(word).into_iter().map(|unit| &word[unit]).collect()
    }

    /// Letters that join are never cut apart, whatever stands among them, and
    /// a mark stays on its letter.
    #[test]
    fn joined_letters_and_their_marks_are_one_unit() {
        assert_eq!(cut("(كَبِيرٌ)"), ["(", "كَبِيرٌ", ")"]);
        assert_eq!(cut("می\u{200c}خواهم"), ["می\u{200c}خواهم"], "a non-joiner");
        assert_eq!(cut("ك\u{200d}/"), ["ك\u{200d}", "/"], "a joiner");
        assert_eq!(
            cut("كـبير،٣"),
            ["كـبير،٣"],
            "a tatweel, a comma and a digit"
        );
        assert_eq!(cut("abcكبيرdef"), ["abc", "كبير", "def"]);
        assert_eq!(cut("cafe\u{301}s"), ["cafe\u{301}s"]);
        assert_eq!(cut("שלוםكبير"), ["שלום", "كبير"], "two scripts");
        assert_eq!(cut("كبير )"), ["كبير ", ")"], "a space inside");
        assert_eq!(cut("(हिन्दी)"), ["(", "हिन्दी", ")"]);
        assert_eq!(cut(""), [""; 0]);
    }

    /// Pictures that a joiner makes one emoji are never cut apart, nor is one
    /// from its skin tone.
    #[test]
    fn an_emoji_sequence_is_one_unit() {
        for emoji in [
            "🤷\u{200d}♂\u{fe0f}",
            "👨\u{200d}👩\u{200d}👧",
            "🏳\u{fe0f}\u{200d}🌈",
            "⛹🏽\u{200d}♂\u{fe0f}",
        ] {
            assert_eq!(cut(&format!("{emoji}שלום")), [emoji, "שלום"]);
            assert_eq!(cut(&format!("كبير{emoji}")), ["كبير", emoji]);
        }
        assert_eq!(cut("🙂🙂ש"), ["🙂", "🙂", "ש"], "no joiner between them");
    }
}
