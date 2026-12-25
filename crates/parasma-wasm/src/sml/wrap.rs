//! How wide the text of a cell is, and the lines it takes in a cell that wraps
//! it (§18.8.1 `@wrapText`) or puts its letters below each other. Nothing here
//! draws, so a row can ask how high its texts are.
//!
//! The breakers of the other formats do not serve. Word's packs runs of many
//! styles around tab stops and floats, by rules that were measured in Word. The
//! one of slides never cuts a word, and shapes each by itself. A cell has a box and
//! mostly one font, and shares with them what they stand on: UAX #14 for the
//! places where a line can end, and the shaper for the widths.
//!
//! Parts of a text can have fonts of their own (§18.4.4). The [`Ruler`] knows them, and says how
//! wide each letter is. So a line ends where it would in one font, and a word of two
//! stays one word. Letters of two fonts are not shaped together, as they are not drawn together:
//! no kerning is between them, and Arabic ones do not join. The last is declared.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::iter::once;
use std::ops::Range;
use std::rc::Rc;

use ooxml_sml::types::UnderlineStyle;
use unicode_bidi::{BidiInfo, Level};
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};

use crate::engine::bidi::visual_order;
use crate::engine::fonts::{
    font_metrics, font_slot_class, resolve_font_with_fallbacks, text_has_complex, FaceCache, FontCache, FontSlot, LoadedFont,
};
use crate::engine::paint::{VertAlign, SCRIPT_SCALE, SECOND_LINE_PX, STRIKE_RISE, UNDERLINE_DROP};
use crate::engine::units::pt_to_px;

use super::format::CellFont;
use super::heights::one_line_px;
use super::model::{CellText, HAlign};

/// Measures text in the font of a cell, or in the fonts of its parts.
#[derive(Clone)]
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
    /// The pixels above and below its line that raised or lowered text asks for in a row.
    more: (f64, f64),
    /// Where each part of the text ends, and the ruler for its font. None if all of it is in
    /// one font, that of this one.
    parts: Vec<(usize, Ruler<'r, 'f>)>,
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
        let script = SCRIPT_ROOM * pt_to_px(font.face.size_pt);
        let more = match font.vert_align {
            VertAlign::Superscript => (script, 0.0),
            VertAlign::Subscript => (0.0, script),
            VertAlign::Baseline => (0.0, 0.0),
        };
        Ruler { scale, foot, more, ..Self::of(fonts.resolve(family, weight, font.italic), font.face.size_pt * scale, faces) }
    }

    /// For a `font` as it is.
    pub(super) fn of(font: Option<&'f LoadedFont>, font_pt: f64, faces: &'r FaceCache<'f>) -> Self {
        Ruler { font, font_pt, faces, scale: 1.0, foot: 0.0, more: (0.0, 0.0), parts: Vec::new() }
    }

    /// The rulers for the fonts of the text, one after another.
    pub(super) fn each(&self) -> impl Iterator<Item = &Self> {
        self.over(0..usize::MAX).map(|(_, ruler)| ruler)
    }

    /// Which of the fonts of the text its byte `at` has. What comes after the end has the last one.
    pub(super) fn place(&self, at: usize) -> usize {
        self.parts.partition_point(|(end, _)| *end <= at).min(self.parts.len().saturating_sub(1))
    }

    /// The bytes of `text` by the parts that they are in, each with its ruler. Of nothing it is
    /// the part that begins there.
    fn over(&self, text: Range<usize>) -> impl Iterator<Item = (Range<usize>, &Self)> {
        let own = self.parts.is_empty().then_some((text.clone(), self));
        let first = self.place(text.start);
        let mut from = Some(text.start);
        let parts = self.parts[first..].iter().map_while(move |(end, ruler)| {
            let start = from?;
            let end = (*end).min(text.end).max(start);
            from = (end < text.end).then_some(end);
            Some((start..end, ruler))
        });
        own.into_iter().chain(parts)
    }

    /// The ruler for what comes after the byte `start` of the text. Each font keeps its place.
    pub(super) fn after(&self, start: usize) -> Self {
        let parts = self.parts.iter().map(|(end, ruler)| (end.saturating_sub(start), ruler.clone())).collect();
        Ruler { parts, ..*self }
    }

    /// The largest size that text is drawn in.
    pub(super) fn largest_pt(&self) -> f64 {
        self.each().map(|ruler| ruler.font_pt).fold(0.0, f64::max)
    }

    /// Makes the text smaller, all its fonts by the same `share`.
    pub(super) fn shrink(&mut self, share: f64) {
        self.font_pt *= share;
        self.parts.iter_mut().for_each(|(_, ruler)| ruler.font_pt *= share);
    }

    /// Tells what it measures from what others do: the fonts, their sizes, and where each ends.
    pub(super) fn look(&self) -> u64 {
        let id = self.font.map_or(0, |font| font.id as u64);
        let own = [id, self.font_pt.to_bits(), self.scale.to_bits(), self.foot.to_bits(), self.more.0.to_bits()];
        mix(own.into_iter().chain(self.parts.iter().flat_map(|(end, ruler)| [*end as u64, ruler.look()])))
    }

    /// How far a line goes above its baseline and below it, with all of the text in it.
    pub(super) fn line(&self) -> (f64, f64) {
        self.line_of(0..usize::MAX)
    }

    /// The same for a line with the bytes of `text`: it is as high as the highest font in it.
    /// All share one baseline, as seen in Excel for Mac.
    pub(super) fn line_of(&self, text: Range<usize>) -> (f64, f64) {
        let lines = self.over(text).map(|(_, ruler)| ruler.own_line());
        lines.reduce(|line, own| (line.0.max(own.0), line.1.max(own.1))).expect("a text has a font")
    }

    /// The pixels that a line with the bytes of `text` takes in the height of a row.
    pub(super) fn px_of(&self, text: Range<usize>) -> f64 {
        let mixed = !self.parts.is_empty();
        let lines = self.over(text).map(|(_, ruler)| (ruler.own_line(), if mixed { ruler.more } else { (0.0, 0.0) }));
        let (above, below) = lines.fold((0.0, 0.0), |line: (f64, f64), (own, more)| (line.0.max(own.0 + more.0), line.1.max(own.1 + more.1)));
        one_line_px(above + below)
    }

    /// The line of the one font that this is for, about that of Calibri as long as the font
    /// is not loaded. Raised and lowered text has that of the size that its font has otherwise.
    fn own_line(&self) -> (f64, f64) {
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
        let under = if accounting { self.own_line().1 - self.foot + 0.5 } else { drop + em * UNDERLINE_DROP };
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
        if !self.parts.is_empty() {
            return self.over(0..text.len()).flat_map(|(part, ruler)| ruler.advances(&text[part], shaped)).collect();
        }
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

/// One number for some. Each multiplication spreads what came before over the upper bits.
pub(super) fn mix(parts: impl IntoIterator<Item = u64>) -> u64 {
    parts.into_iter().fold(0, |mix: u64, part| (mix.rotate_left(29) ^ part).wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

/// How much more than its line a raised or lowered part of a text asks for in a row, as a share
/// of the size that it has otherwise. Measured in Excel for Mac for the sizes 11, 16, 24 and 36
/// beside words in the same font: 2 points, 3 or 4, 4, and 7 or 6. Declared, not measured: a cell
/// whose text is all raised, or lowered, has a row of its line, and one with both has room for
/// both.
const SCRIPT_ROOM: f64 = 0.18;

/// The rulers for the fonts of cells, each font looked up once. All of them have to be there as
/// long as this is.
pub(super) struct Rulers<'r, 'f> {
    fonts: &'f FontCache,
    faces: &'r FaceCache<'f>,
    known: HashMap<*const CellFont, (String, Ruler<'r, 'f>)>,
}

impl<'r, 'f> Rulers<'r, 'f> {
    pub(super) fn new(fonts: &'f FontCache, faces: &'r FaceCache<'f>) -> Self {
        Rulers { fonts, faces, known: HashMap::new() }
    }

    /// The face that is loaded for the family of a font of the file (Carlito for Calibri), and
    /// the ruler for it. The canvas knows it by that name, and the text is measured in it.
    pub(super) fn of(&mut self, font: &Rc<CellFont>) -> &(String, Ruler<'r, 'f>) {
        self.known.entry(Rc::as_ptr(font)).or_insert_with(|| {
            let family = resolve_font_with_fallbacks(&font.face.family, self.fonts);
            let ruler = Ruler::new(font, &family, self.fonts, self.faces);
            (family, ruler)
        })
    }

    /// The ruler for a text in `fonts`, as [`super::format::CellFormat::fonts`] has them.
    pub(super) fn of_text(&mut self, fonts: &[(usize, &Rc<CellFont>)]) -> Ruler<'r, 'f> {
        let mut ruler = self.of(fonts[0].1).1.clone();
        if fonts.len() > 1 {
            ruler.parts = fonts.iter().map(|(end, font)| (*end, self.of(font).1.clone())).collect();
        }
        ruler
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
    /// Its parts, from left to right. None if all of the text is in one font, or it is a letter.
    pub(super) parts: Vec<Part>,
}

/// A part of a line that is drawn by itself, in one font.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Part {
    pub(super) text: Range<usize>,
    pub(super) advance: f64,
    /// Whether it is read from right to left. `None` in a line in which nothing is.
    pub(super) rtl: Option<bool>,
}

impl Part {
    /// This part of `text` as the canvas gets it. The marks make it stand as it does in its
    /// line, whatever comes first in it: a parenthesis in Hebrew, a blank at its end.
    pub(super) fn drawn(&self, text: &str) -> String {
        let text = drawn(&text[self.text.clone()]);
        match self.rtl {
            None => text,
            Some(false) => format!("\u{202d}{text}\u{202c}"),
            // A blank at the very end would go to the right of it (UAX #9, L1).
            Some(true) => format!("\u{202e}{text}\u{200f}\u{202c}"),
        }
    }
}

/// The parts of a `line` of `text` in the order in which they stand (UAX #9), whose letters have
/// these `advances`. The text goes from left to right, and Hebrew or Arabic letters in it the
/// other way, as the canvas has it for a line in one font. So Excel for Mac shows them.
fn parts(text: &str, line: &Range<usize>, advances: &[f64], ruler: &Ruler) -> Vec<Part> {
    let part = |text: Range<usize>, rtl| Part { advance: advances[text.clone()].iter().sum(), text, rtl };
    let in_one_font = ruler.over(line.clone()).map(|(part, _)| part);
    let written = &text[line.clone()];
    if !written.is_ascii() {
        // A line break is a blank here.
        let spaced = written.replace(|c: char| c.is_ascii_control(), " ");
        let levels = BidiInfo::new(&spaced, Some(Level::ltr())).levels;
        if levels.iter().any(Level::is_rtl) {
            // Each in one font and of one level.
            let mut stretches = Vec::new();
            for Range { mut start, end } in in_one_font {
                for alike in levels[start - line.start..end - line.start].chunk_by(PartialEq::eq) {
                    stretches.push((start..start + alike.len(), alike[0]));
                    start += alike.len();
                }
            }
            let order = visual_order(&stretches.iter().map(|(_, level)| level.number()).collect::<Vec<_>>());
            return order.into_iter().map(|i| part(stretches[i].0.clone(), Some(stretches[i].1.is_rtl()))).collect();
        }
    }
    in_one_font.map(|text| part(text, None)).collect()
}

/// What ends a line of a text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Ends {
    /// Nothing, in a cell that does not wrap.
    Never,
    /// So many pixels that a line has ([`split`]).
    At(f64),
    /// As few pixels as so many lines can do with ([`narrowest`]).
    Within(usize),
    /// Each of its letters ([`letters`]), which stand below each other in one column. Or in
    /// some `columns` ([`columns`]), in a cell that wraps.
    Letter { columns: bool },
}

impl Ends {
    /// Tells one from others.
    pub(super) fn bits(self) -> u64 {
        match self {
            Ends::Never => 0,
            Ends::At(room) => room.to_bits(),
            Ends::Letter { columns } => 1 + u64::from(columns),
            Ends::Within(lines) => 3 + lines as u64,
        }
    }
}

/// The lines of `text`, at least one.
pub(super) fn lines(text: &str, ends: Ends, ruler: &Ruler) -> Vec<Line> {
    let of_letters = matches!(ends, Ends::Letter { .. });
    let advances = ruler.advances(text, !of_letters);
    let by_itself = of_letters && text.len() <= SHORT_TEXT && joins(text);
    let line = |line: Range<usize>| {
        let advance = if by_itself {
            // A letter has another shape than beside the others.
            ruler.over(line.clone()).flat_map(|(part, ruler)| ruler.advances(&text[part], true)).sum()
        } else if of_letters {
            // It is as wide as the widest of its characters.
            advances[line.clone()].iter().copied().fold(0.0, f64::max)
        } else {
            advances[line.clone()].iter().sum()
        };
        // All of a letter is in one font.
        let in_one = of_letters || ruler.parts.is_empty();
        let parts = if in_one { Vec::new() } else { parts(text, &line, &advances, ruler) };
        Line { text: line, advance, parts }
    };
    let ended = match ends {
        Ends::At(_) | Ends::Within(_) => ended(text, ends, &ruler.advances(text, false)),
        Ends::Never | Ends::Letter { .. } => ended(text, ends, &[]),
    };
    ended.into_iter().map(line).collect()
}

/// The bytes of each line of `text`, whose letters have these `advances` without kerning.
fn ended(text: &str, ends: Ends, advances: &[f64]) -> Vec<Range<usize>> {
    match ends {
        Ends::Never => once(0..text.len()).collect(),
        Ends::At(room) => split(text, room, advances),
        Ends::Within(lines) => split(text, narrowest(text, lines, advances), advances),
        Ends::Letter { .. } => letters(text),
    }
}

/// The bytes of each letter of `text`, or of nothing if it has none. A blank is one, and so
/// is a line break. What stays with the character before it is a part of the letter: an
/// accent, a joiner and what it joins, the colour of an emoji's skin, the second half of a flag,
/// the later parts of a Korean syllable. Those are the grapheme clusters of UAX #29.
/// Declared: a joiner joins any two characters, and what stands before a letter (`Prepend`)
/// is one of its own.
pub(super) fn letters(text: &str) -> Vec<Range<usize>> {
    let mut letters: Vec<Range<usize>> = Vec::new();
    let mut before = None;
    // How many halves of flags stand next to each other here.
    let mut halves = 0;
    for (at, c) in text.char_indices() {
        halves = if matches!(c, '\u{1f1e6}'..='\u{1f1ff}') { halves + 1 } else { 0 };
        let stays = c.general_category_group() == GeneralCategoryGroup::Mark
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{1f3fb}'..='\u{1f3ff}' | '\u{e0020}'..='\u{e007f}')
            || matches!(c, '\u{1160}'..='\u{11ff}' | '\u{ff9e}' | '\u{ff9f}')
            || before == Some('\u{200d}')
            || (before, c) == (Some('\r'), '\n')
            || halves > 0 && halves % 2 == 0;
        let end = at + c.len_utf8();
        match letters.last_mut() {
            Some(letter) if stays && (c == '\n' || !before.is_some_and(is_line_break)) => letter.end = end,
            _ => letters.push(at..end),
        }
        before = Some(c);
    }
    if letters.is_empty() {
        letters.push(0..0);
    }
    letters
}

/// Which of the `letters` of `text` each of its columns has, if one has room for `most`: a
/// column is a [`split`] line whose letters are all as long as each other. So a line break
/// begins a new one, and a word goes on in the next one only if it has no room in a whole
/// one. The last is declared, not seen in Excel.
pub(super) fn columns(text: &str, letters: &[Line], most: usize) -> Vec<Range<usize>> {
    let mut advances = vec![0.0; text.len()];
    for letter in letters.iter().filter(|letter| !letter.text.is_empty()) {
        advances[letter.text.start] = 1.0;
    }
    let before = |at: usize| letters.partition_point(|letter| letter.text.start < at);
    split(text, most as f64, &advances).into_iter().map(|line| before(line.start)..before(line.end)).collect()
}

/// How many lines a text takes, the advance of the longest without kerning, and the pixels that
/// they take in the height of a row, each as many as [`Ruler::px_of`] has. For letters below
/// each other those are what the longest column has, and no advance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Extent {
    pub(super) lines: usize,
    pub(super) length: f64,
    pub(super) thick: f64,
}

/// The extent of the [`lines`] of `text`. Of a long text no more is read than is
/// `enough`.
///
/// `left` is for how much text there is still time, in bytes, and one of a script
/// whose letters join takes that of [`SHAPING`]. After that the extent is a guess:
/// each byte takes half as much room as the font is high. A part in a font of its own takes the
/// time of [`FONT_TIME`] bytes.
pub(super) fn extent(text: &str, ends: Ends, ruler: &Ruler, enough: &dyn Fn(Extent) -> bool, left: &mut usize) -> Extent {
    let mut len = SHORT_TEXT;
    let highest = ruler.px_of(0..usize::MAX);
    // Of the lines that begin so many bytes after the start of the text.
    let thick = |lines: &[Range<usize>], start: usize| match ruler.parts.is_empty() {
        true => lines.len() as f64 * highest,
        false => lines.iter().map(|line| ruler.px_of(start + line.start..start + line.end)).sum(),
    };
    loop {
        let part = &text[..boundary(text, len)];
        let time = part.len() * if joins(part) { SHAPING } else { 1 } * if let Ends::Within(_) = ends { TRIALS } else { 1 };
        let time = time + ruler.parts.partition_point(|(end, _)| *end < part.len()) * FONT_TIME;
        if time > *left {
            *left = 0;
            let one = pt_to_px(ruler.font_pt) / 2.0;
            let width = text.len() as f64 * one;
            let (lines, length) = match ends {
                Ends::Never => (1, width),
                Ends::At(room) => (((width / room).ceil() as usize).max(1), width.min(room)),
                Ends::Within(lines) => (lines, width / lines as f64),
                Ends::Letter { .. } => (text.len().max(1), 0.0),
            };
            return Extent { lines, length, thick: lines as f64 * highest };
        }
        *left -= time;
        let extent = if let Ends::Letter { columns } = ends {
            let columns = part.split(|c| columns && is_line_break(c)).map(|column| {
                let letters = letters(column);
                let start = column.as_ptr() as usize - part.as_ptr() as usize;
                Extent { lines: letters.len(), length: 0.0, thick: thick(&letters, start) }
            });
            columns.reduce(|most, next| if next.thick > most.thick { next } else { most }).expect("a column, if of nothing")
        } else {
            let advances = ruler.advances(part, false);
            let lines = ended(part, ends, &advances);
            let length = lines.iter().map(|line| advances[line.clone()].iter().sum()).fold(0.0, f64::max);
            Extent { lines: lines.len(), length, thick: thick(&lines, 0) }
        };
        // The last line of a part can go on after it.
        if part.len() == text.len() || enough(extent) {
            return extent;
        }
        len *= 4;
    }
}

/// How many times longer it takes to shape a text than to add up its letters.
const SHAPING: usize = 64;

/// How many letters are added up while one more font is asked for, about.
pub(super) const FONT_TIME: usize = 64;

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

/// How often [`narrowest`] breaks a text, about.
const TRIALS: usize = 16;

/// The least room, to a pixel, in which `text` takes no more than `lines` lines, or no more
/// than it has by its own line breaks. No word is broken for it.
fn narrowest(text: &str, lines: usize, advances: &[f64]) -> f64 {
    let advance = |part: Range<usize>| advances[part].iter().sum::<f64>();
    let mut from = 0;
    let words = unicode_linebreak::linebreaks(text).map(|(end, _)| {
        let word = from + text[from..end].trim_end_matches(is_blank).len();
        advance(std::mem::replace(&mut from, end)..word)
    });
    let takes = |room: f64| split(text, room, advances).len();
    let (mut short, mut long) = (words.fold(0.0, f64::max), advance(0..text.len()));
    let lines = lines.max(takes(long));
    if takes(short) <= lines {
        return short;
    }
    while long - short > 1.0 {
        let room = (short + long) / 2.0;
        *(if takes(room) <= lines { &mut long } else { &mut short }) = room;
    }
    long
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
    ends: Ends,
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
        let lines = lines(&text[part.clone()], ends, &ruler.after(part.start));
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
    /// What else the lines depend on: [`Ruler::look`], and what ends a line.
    by: (u64, Ends),
    lines: Rc<[Line]>,
}

impl Broken {
    fn bytes(&self) -> usize {
        let parts: usize = self.lines.iter().map(|line| size_of_val(&*line.parts)).sum();
        self.text.len() + size_of_val(&*self.lines) + parts
    }
}

/// The most texts to keep, some times those of a window. It is a prime number,
/// so that their places are not all the same few.
const MOST_KEPT: usize = 4093;

/// The most bytes of them. With more than that, all go.
const MOST_KEPT_BYTES: usize = 4 << 20;

impl BrokenLines {
    /// The [`lines`] of the whole of `text`.
    pub(super) fn of(&self, text: &CellText, ends: Ends, ruler: &Ruler) -> Rc<[Line]> {
        let CellText::Plain(text) = text else { return lines(&text.get(), ends, ruler).into() };
        let by = (ruler.look(), ends);
        let mut kept = self.0.borrow_mut();
        if kept.places.is_empty() || kept.bytes > MOST_KEPT_BYTES {
            *kept = Kept { places: std::iter::repeat_with(|| None).take(MOST_KEPT).collect(), bytes: 0 };
        }
        // Texts that stand close together in memory, as those of a window do, have no place in common.
        let place = (text.as_ptr() as u64).wrapping_add(mix([by.0, ends.bits()]));
        let place = (place % MOST_KEPT as u64) as usize;
        if let Some(broken) = kept.places[place].as_ref().filter(|b| Rc::ptr_eq(&b.text, text) && b.by == by) {
            return broken.lines.clone();
        }
        let broken = Broken { text: text.clone(), by, lines: lines(text, ends, ruler).into() };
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
