//! How wide the text of a cell is, and the lines it takes in a cell that wraps
//! it (§18.8.1 `@wrapText`). Nothing here draws, so a row can ask how high its
//! texts are.
//!
//! The breakers of the other formats do not serve. Word's packs runs of many
//! styles around tab stops and floats, by rules that were measured in Word. The
//! one of slides never cuts a word, and shapes each by itself. A cell has one
//! style and a box, and shares with them what they stand on: UAX #14 for the
//! places where a line can end, and the shaper for the widths.

use std::borrow::Cow;
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use crate::engine::fonts::{font_slot_class, FaceCache, FontSlot, LoadedFont};
use crate::engine::units::pt_to_px;

use super::model::{CellText, HAlign};

/// Measures text in the font of a cell.
pub(super) struct Ruler<'r, 'f> {
    pub(super) font: Option<&'f LoadedFont>,
    pub(super) font_pt: f64,
    pub(super) faces: &'r FaceCache<'f>,
}

impl Ruler<'_, '_> {
    /// The advance of each cluster of `text`, at the byte where it begins, and 0
    /// at all others: of the text as the canvas draws it, which puts a space for
    /// a line break or a tab.
    ///
    /// A character that the font lacks comes from a font of the browser. It is
    /// about as wide as high in the East Asian scripts, and half that in others.
    /// So is each one as long as there is no font at all.
    fn advances(&self, text: &str) -> Vec<f64> {
        let em = pt_to_px(self.font_pt);
        let guess = |c| if font_slot_class(c) == FontSlot::EastAsia { em } else { em / 2.0 };
        let Some(font) = self.font else {
            let mut advances = vec![0.0; text.len()];
            text.char_indices().for_each(|(at, c)| advances[at] = guess(c));
            return advances;
        };
        let text = match text.contains(|c: char| c.is_ascii_control()) {
            true => Cow::Owned(text.replace(|c: char| c.is_ascii_control(), " ")),
            false => Cow::Borrowed(text),
        };
        self.faces.advances(&text, font, self.font_pt, guess)
    }
}

/// A line of a text: its bytes, without the blanks and the line break at its
/// end, and its advance.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Line {
    pub(super) text: Range<usize>,
    pub(super) advance: f64,
}

/// The lines of `text` where a line has `room` pixels, or its only line in a cell
/// that does not wrap, where `room` is `None`.
///
/// A line ends at a line break of the text, at the last place before the edge
/// where UAX #14 lets it end, and inside a word only if the word alone has more
/// than the room. It has at least one cluster. The blanks at its end do not
/// count, and a line break at the end of the text opens one more line.
///
/// Declared, not measured in Excel: all of that. The standard only says that
/// "the text in a cell should be line-wrapped within the cell".
pub(super) fn lines(text: &str, room: Option<f64>, ruler: &Ruler) -> Vec<Line> {
    let advances = ruler.advances(text);
    let advance = |part: Range<usize>| advances[part].iter().sum::<f64>();
    let Some(room) = room else { return vec![Line { text: 0..text.len(), advance: advance(0..text.len()) }] };
    let room = room + 0.01;

    let mut lines = Vec::new();
    let mut line = Line { text: 0..0, advance: 0.0 };
    // How far the line goes, with the blanks after its last word.
    let mut width = 0.0;
    let mut from = 0;
    for (end, _) in unicode_linebreak::linebreaks(text) {
        let word_end = from + text[from..end].trim_end_matches(is_blank).len();
        let word_width = advance(from..word_end);
        if line.text.start < from && width + word_width > room {
            lines.push(std::mem::replace(&mut line, Line { text: from..from, advance: 0.0 }));
            width = 0.0;
        }
        if word_width > room {
            for (at, &advance) in (from..word_end).zip(&advances[from..]) {
                if at > line.text.start && advance > 0.0 && width + advance > room {
                    lines.push(Line { text: line.text.start..at, advance: width });
                    line.text.start = at;
                    width = 0.0;
                }
                width += advance;
            }
        } else {
            width += word_width;
        }
        if word_end > from {
            line = Line { text: line.text.start..word_end, advance: width };
        }
        width += advance(word_end..end);
        if text[..end].ends_with(is_line_break) {
            lines.push(std::mem::replace(&mut line, Line { text: end..end, advance: 0.0 }));
            width = 0.0;
        }
        from = end;
    }
    lines.push(line);
    lines
}

/// A text of so many bytes is not long.
pub(super) const SHORT_TEXT: usize = 256;

/// The part of a long `text` that a cell shows, as its bytes, and its [`lines`]:
/// as much as is `enough`, from where `align` holds the text. That is the start
/// of a text on the left, the end of one on the right. For lines above each
/// other, left is the top and right the foot. Declared: of a centred text it is
/// the part around the middle character, which need not be in the middle of the
/// line; and of one that reads from right to left it is the start as well, where
/// the whole line would show its end.
pub(super) fn shown_part(
    text: &str,
    align: HAlign,
    room: Option<f64>,
    ruler: &Ruler,
    enough: &dyn Fn(&[Line]) -> bool,
) -> (Range<usize>, Rc<[Line]>) {
    let boundary = |at: usize| (at..text.len()).find(|&i| text.is_char_boundary(i)).unwrap_or(text.len());
    let mut len = SHORT_TEXT;
    loop {
        let rest = text.len().saturating_sub(len);
        let start = match align {
            HAlign::Left => 0,
            HAlign::Right => rest,
            HAlign::Center => rest / 2,
        };
        let part = boundary(start)..boundary(start + len);
        let lines = lines(&text[part.clone()], room, ruler);
        if rest == 0 || enough(&lines) {
            return (part, lines.into());
        }
        len *= 4;
    }
}

/// The lines of the texts that were broken last. A view is placed anew each time
/// it scrolls a little, with most of its texts in it again.
#[derive(Debug, Default)]
pub(super) struct BrokenLines(RefCell<Kept>);

#[derive(Debug, Default)]
struct Kept {
    /// Each has its place by where its text is in memory and by the rest that
    /// its lines depend on. Of two that share a place the later one is there.
    places: Vec<Option<Broken>>,
    /// About how many bytes the texts and the lines take.
    bytes: usize,
}

#[derive(Debug)]
struct Broken {
    /// Kept, so that no other text can take its place in memory.
    text: Rc<str>,
    /// What else the lines depend on: the font, its size, and the room.
    by: (usize, f64, f64),
    lines: Rc<[Line]>,
}

impl Broken {
    fn bytes(&self) -> usize {
        self.text.len() + size_of_val(&*self.lines)
    }
}

/// The most texts to keep, some times those of a window. It is a prime number,
/// so that their places are not all the same few.
const MOST_KEPT: usize = 4093;

/// The most bytes of them. With more than that, all go.
const MOST_KEPT_BYTES: usize = 4 << 20;

impl BrokenLines {
    /// The [`lines`] of the whole of `text`.
    pub(super) fn of(&self, text: &CellText, room: Option<f64>, ruler: &Ruler) -> Rc<[Line]> {
        let (CellText::Plain(text), Some(width)) = (text, room) else { return lines(&text.get(), room, ruler).into() };
        let by = (ruler.font.map_or(0, |font| font.id), ruler.font_pt, width);
        let mut kept = self.0.borrow_mut();
        if kept.places.is_empty() || kept.bytes > MOST_KEPT_BYTES {
            *kept = Kept { places: std::iter::repeat_with(|| None).take(MOST_KEPT).collect(), bytes: 0 };
        }
        let place = text.as_ptr() as u64 ^ by.1.to_bits() ^ width.to_bits().rotate_left(16) ^ ((by.0 as u64) << 40);
        let place = (place % MOST_KEPT as u64) as usize;
        if let Some(broken) = kept.places[place].as_ref().filter(|b| Rc::ptr_eq(&b.text, text) && b.by == by) {
            return broken.lines.clone();
        }
        let broken = Broken { text: text.clone(), by, lines: lines(text, room, ruler).into() };
        let lines = broken.lines.clone();
        kept.bytes += broken.bytes();
        let before = kept.places[place].replace(broken);
        kept.bytes -= before.map_or(0, |b| b.bytes());
        lines
    }
}

/// What is kept is no part of what a workbook says.
impl PartialEq for BrokenLines {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Clone for BrokenLines {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// The characters after which a line must end (UAX #14, the classes BK, CR, LF
/// and NL).
fn is_line_break(c: char) -> bool {
    matches!(c, '\n'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// White space that a line can end at.
fn is_blank(c: char) -> bool {
    c.is_whitespace() && !matches!(c, '\u{a0}' | '\u{2007}' | '\u{202f}')
}
