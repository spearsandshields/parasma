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
use std::iter::once;
use std::ops::Range;
use std::rc::Rc;

use ooxml_sml::types::UnderlineStyle;

use crate::engine::fonts::{font_metrics, font_slot_class, text_has_complex, FaceCache, FontCache, FontSlot, LoadedFont};
use crate::engine::paint::{VertAlign, SCRIPT_SCALE, SECOND_LINE_PX, STRIKE_RISE, UNDERLINE_DROP};
use crate::engine::units::pt_to_px;

use super::format::CellFont;
use super::model::{CellText, HAlign};

/// Measures text in the font of a cell.
pub(super) struct Ruler<'r, 'f> {
    pub(super) font: Option<&'f LoadedFont>,
    /// The size that the text is drawn in.
    pub(super) font_pt: f64,
    pub(super) faces: &'r FaceCache<'f>,
    /// `font_pt` as a share of what the font has, less than 1 for raised or lowered
    /// text (§18.4.14).
    pub(super) scale: f64,
    /// The pixels under the font for an accounting underline ([`Self::rules`]).
    pub(super) foot: f64,
}

impl<'r, 'f> Ruler<'r, 'f> {
    /// `family` is the one that is loaded for that of `font`.
    pub(super) fn new(font: &CellFont, family: &str, fonts: &'f FontCache, faces: &'r FaceCache<'f>) -> Self {
        let weight = if font.bold { 700 } else { 400 };
        let scale = if font.vert_align == VertAlign::Baseline { 1.0 } else { SCRIPT_SCALE };
        let foot = match font.underline {
            UnderlineStyle::SingleAccounting => 1.0,
            UnderlineStyle::DoubleAccounting => 1.0 + SECOND_LINE_PX,
            _ => 0.0,
        };
        Ruler { font: fonts.resolve(family, weight, font.italic), font_pt: font.face.size_pt * scale, faces, scale, foot }
    }

    /// Tells the font from others, 0 as long as it is not loaded.
    pub(super) fn font_id(&self) -> usize {
        self.font.map_or(0, |font| font.id)
    }

    /// The line of the font above and below its baseline, about that of Calibri
    /// as long as the font is not loaded. Raised and lowered text has that of the
    /// size that its font has otherwise.
    pub(super) fn line(&self) -> (f64, f64) {
        let size = self.font_pt / self.scale;
        let (above, below) = match self.font.map(|font| font_metrics(font, size)) {
            Some(m) => (m.line_gap + m.ascent, m.descent),
            None => (0.95 * pt_to_px(size), 0.27 * pt_to_px(size)),
        };
        (above, below + self.foot)
    }

    /// How far below the baseline of a line its text stands, and the lines under and
    /// through it that `font` asks for, each a pixel thick and whether it is an
    /// accounting one.
    ///
    /// A single and a double underline are "drawn through the descenders of
    /// characters such as g and p", the accounting ones "under the descenders"
    /// (§18.18.85). These stand below all that the font may draw, so the text makes
    /// room for them at the foot of its cell. Strike goes "through the horizontal
    /// middle of the text" (§18.4.10).
    pub(super) fn rules(&self, font: &CellFont) -> (f64, Vec<(f64, bool)>) {
        let em = pt_to_px(self.font_pt);
        let drop = -em * font.vert_align.rise();
        let accounting = self.foot > 0.0;
        let under = if accounting { self.line().1 - self.foot + 0.5 } else { drop + em * UNDERLINE_DROP };
        let mut rules = Vec::new();
        if font.underline != UnderlineStyle::None {
            rules.push((under, accounting));
        }
        if matches!(font.underline, UnderlineStyle::Double | UnderlineStyle::DoubleAccounting) {
            rules.push((under + SECOND_LINE_PX, accounting));
        }
        if font.strikethrough {
            rules.push((drop - em * STRIKE_RISE, false));
        }
        (drop, rules)
    }

    /// The advance of each cluster of `text`, at the byte where it begins, and 0
    /// at all others: of the text as it is [`drawn`]. Or, unless it is to be `shaped`, that of each
    /// character by itself, but for scripts whose letters join.
    ///
    /// A character that the font lacks comes from a font of the browser. It is
    /// about as wide as high in the East Asian scripts, and half that in others.
    /// So is each one as long as there is no font at all.
    pub(super) fn advances(&self, text: &str, shaped: bool) -> Vec<f64> {
        let em = pt_to_px(self.font_pt);
        let guess = |c| if font_slot_class(c) == FontSlot::EastAsia { em } else { em / 2.0 };
        let Some(font) = self.font else {
            let mut advances = vec![0.0; text.len()];
            text.char_indices().for_each(|(at, c)| advances[at] = guess(c));
            return advances;
        };
        let spaced = match text.contains(|c: char| c.is_ascii_control()) {
            true => Cow::Owned(text.replace(|c: char| c.is_ascii_control(), " ")),
            false => Cow::Borrowed(text),
        };
        let mut advances = if shaped || joins(&spaced) {
            self.faces.advances(&spaced, font, self.font_pt, guess)
        } else {
            self.faces.single_advances(&spaced, font, self.font_pt, guess)
        };
        if let Cow::Owned(_) = spaced {
            text.bytes().zip(&mut advances).filter(|(b, _)| *b == b'\r').for_each(|(_, advance)| *advance = 0.0);
        }
        advances
    }
}

/// `text` as the canvas gets it: a space stands for a line break, which only a cell that
/// wraps its text ends a line at, for a tab, and for any other control character of
/// ASCII, which some fonts have a box for. A carriage return leaves nothing, so that with
/// its line feed it is one break. Declared: what Excel draws for them was not seen.
pub(super) fn drawn(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().filter(|&c| c != '\r') {
        out.push(if c.is_ascii_control() { ' ' } else { c });
    }
    out
}

/// The pixels of a cell that its text does not have: "4 pixels of margin padding (two on
/// each side), plus 1 pixel padding for the gridlines" (§18.3.1.13).
pub(super) const MARGIN_PX: f64 = 5.0;

/// The pixels that a line has in a cell `width` pixels wide, so that a column as wide as
/// its longest text takes that on one line.
pub(super) fn room(width: f64) -> f64 {
    width - MARGIN_PX
}

/// A line of a text: its bytes, without the blanks and the line break at its
/// end, and its advance.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Line {
    pub(super) text: Range<usize>,
    pub(super) advance: f64,
}

/// The lines of `text` where a line has `room` pixels ([`split`]), or its only
/// line in a cell that does not wrap, where `room` is `None`.
pub(super) fn lines(text: &str, room: Option<f64>, ruler: &Ruler) -> Vec<Line> {
    let advances = ruler.advances(text, true);
    let line = |text: Range<usize>| Line { advance: advances[text.clone()].iter().sum(), text };
    match room {
        Some(room) => split(text, room, &ruler.advances(text, false)).into_iter().map(line).collect(),
        None => vec![line(0..text.len())],
    }
}

/// How many lines a text takes, and the advance of the longest without kerning.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Extent {
    pub(super) lines: usize,
    pub(super) length: f64,
}

/// The extent of the [`lines`] of `text`. Of a long text no more is read than is
/// `enough`.
///
/// `left` is for how much text there is still time, in bytes, and one of a script
/// whose letters join takes that of [`SHAPING`]. After that the extent is a guess:
/// each byte takes half as much room as the font is high.
pub(super) fn extent(text: &str, room: Option<f64>, ruler: &Ruler, enough: &dyn Fn(Extent) -> bool, left: &mut usize) -> Extent {
    let mut len = SHORT_TEXT;
    loop {
        let part = &text[..boundary(text, len)];
        let time = part.len() * if joins(part) { SHAPING } else { 1 };
        if time > *left {
            *left = 0;
            let width = text.len() as f64 * pt_to_px(ruler.font_pt) / 2.0;
            let lines = room.map_or(1, |room| (width / room).ceil() as usize);
            return Extent { lines: lines.max(1), length: room.map_or(width, |room| width.min(room)) };
        }
        *left -= time;
        let advances = ruler.advances(part, false);
        let lines = room.map_or_else(|| once(0..part.len()).collect(), |room| split(part, room, &advances));
        let length = lines.iter().map(|line| advances[line.clone()].iter().sum()).fold(0.0, f64::max);
        let extent = Extent { lines: lines.len(), length };
        // The last line of a part can go on after it.
        if part.len() == text.len() || enough(extent) {
            return extent;
        }
        len *= 4;
    }
}

/// How many times longer it takes to shape a text than to add up its letters.
const SHAPING: usize = 64;

/// Whether letters of `text` can join, so that one by one they have other widths.
fn joins(text: &str) -> bool {
    !text.is_ascii() && text_has_complex(text)
}

/// Where the lines of `text` are if a line has `room` pixels: the bytes of each,
/// without the blanks and the line break at its end. `advances` are those of its
/// letters without kerning.
///
/// A line ends at a line break of the text, at the last place before the edge
/// where UAX #14 lets it end, and inside a word only if the word alone has more
/// than the room. It has at least one cluster. The blanks at its end do not
/// count, and a line break at the end of the text opens one more line.
///
/// Declared, not measured in Excel: all of that. The standard only says that
/// "the text in a cell should be line-wrapped within the cell". The letters
/// count without kerning, which takes a hundredth of the time, and a sheet can
/// ask for the lines of 100,000 texts. The heights that Excel wrote for wrapped
/// texts in public files agree with that as often as with kerned letters.
fn split(text: &str, room: f64, advances: &[f64]) -> Vec<Range<usize>> {
    let advance = |part: Range<usize>| advances[part].iter().sum::<f64>();
    let room = room + 0.01;
    let mut lines = Vec::new();
    if advance(0..text.len()) <= room && !text.contains(is_line_break) {
        lines.push(0..text.trim_end_matches(is_blank).len());
        return lines;
    }

    let mut line = 0..0;
    // How far the line goes, with the blanks after its last word.
    let mut width = 0.0;
    let mut from = 0;
    for (end, _) in unicode_linebreak::linebreaks(text) {
        let word_end = from + text[from..end].trim_end_matches(is_blank).len();
        let word_width = advance(from..word_end);
        if line.start < from && width + word_width > room {
            lines.push(std::mem::replace(&mut line, from..from));
            width = 0.0;
        }
        if word_width > room {
            for (at, &advance) in (from..word_end).zip(&advances[from..]) {
                if at > line.start && advance > 0.0 && width + advance > room {
                    lines.push(line.start..at);
                    line.start = at;
                    width = 0.0;
                }
                width += advance;
            }
        } else {
            width += word_width;
        }
        if word_end > from {
            line.end = word_end;
        }
        width += advance(word_end..end);
        if text[..end].ends_with(is_line_break) {
            lines.push(std::mem::replace(&mut line, end..end));
            width = 0.0;
        }
        from = end;
    }
    lines.push(line);
    lines
}

/// The first place at or after byte `at` of `text` that is between two
/// characters.
fn boundary(text: &str, at: usize) -> usize {
    (at..text.len()).find(|&i| text.is_char_boundary(i)).unwrap_or(text.len())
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
    let mut len = SHORT_TEXT;
    loop {
        let rest = text.len().saturating_sub(len);
        let start = match align {
            HAlign::Left => 0,
            HAlign::Right => rest,
            HAlign::Center => rest / 2,
        };
        let part = boundary(text, start)..boundary(text, start + len);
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
    /// The [`lines`] of the whole of `text` where one has `width` pixels.
    pub(super) fn of(&self, text: &CellText, width: f64, ruler: &Ruler) -> Rc<[Line]> {
        let room = Some(width);
        let CellText::Plain(text) = text else { return lines(&text.get(), room, ruler).into() };
        let by = (ruler.font_id(), ruler.font_pt, width);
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

/// The most lines that `text` can have if only its own line breaks end one, up to `most`.
/// A long text is not looked at.
pub(super) fn most_lines(text: &str, most: usize) -> usize {
    if text.len() > SHORT_TEXT { most } else { most.min(1 + text.matches(is_line_break).count()) }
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
