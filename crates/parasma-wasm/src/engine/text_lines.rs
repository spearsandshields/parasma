//! The lines of a drawing's text ([`super::text_body`]): where its letters stand, what a point of
//! it and a part of it cover, and how it is painted. Slides with their tables have it, and the
//! shapes on sheets.
//!
//! A letter is known by its paragraph and the byte that it has in the text of that, as it was
//! typed ([`BodyParagraph::text`]). What looks for words, selects them, copies them or follows
//! their links uses these bytes. What is drawn can be other letters: capitals, or the signs of a
//! symbol font.
//!
//! Where the standard says that something is to be and not how, the rule is guessed, and says so
//! where it stands. Deviations, declared:
//! - `pPr@latinLnBrk` (§21.1.2.2.7) is not read. Where nothing says it, words are to be broken
//!   at the end of each line, which none of the programs that write such files means. They are
//!   broken only if they are wider than a line ([`Fill::put`]).
//! - `@eaLnBrk` and `@hangingPunct` are not read. East Asian text ends its lines by UAX #14,
//!   which knows the signs that begin none and end none, and a full stop does not hang out.
//! - `a:rtl` in a run (§21.1.2.2.8) is not read. Its letters say which way they run.

use std::borrow::Cow;
use std::ops::Range;
use std::rc::Rc;

use ooxml_dml::types::{STTextFontAlignType as FontAlign, STTextTabAlignType as TabAlign};
use unicode_linebreak::{break_property, linebreaks, BreakClass};
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};
use wasm_bindgen::JsValue;

use super::bidi;
use super::fonts::{css_font, font_metrics, font_slot_class, text_has_complex, FaceCache, FontCache, FontMetrics, FontSlot, LoadedFont, DEFAULT_FONT_FAMILY};
use super::paint::{GlyphFeatures, Kerning, Painter, SECOND_LINE_PX, STRIKE_RISE, UNDERLINE_DROP};
use super::text_body::{BodyParagraph, BodyRun, Flow, ParaAlign, TabStop, Upright, VAnchor, WrapMode, BREAK};
use super::transform::Xywh;
use super::units::pt_to_px;

/// Where a text is laid, and what its host decides of its lines.
#[derive(Debug, Clone)]
pub(crate) struct Room {
    /// The box, px. The text can be larger than it.
    pub(crate) frame: Xywh,
    pub(crate) anchor: VAnchor,
    /// Whether the lines stand in the middle of the box, all together (`bodyPr@anchorCtr`,
    /// §21.1.2.1.1).
    pub(crate) is_centred: bool,
    pub(crate) wrap: WrapMode,
    /// How high a line is by the size of its largest letters, `None` for as high as their face
    /// is.
    pub(crate) em_line: Option<f64>,
    /// Whether the first paragraph has its space before and the last its space after
    /// (`bodyPr@spcFirstLastPara`).
    pub(crate) keeps_outer: bool,
    /// Whether a text that is too high begins at the top of the box, wherever it is held.
    pub(crate) keeps_top: bool,
    /// Lines that begin below this are left out, where the text has one column.
    pub(crate) foot: f64,
    pub(crate) flow: Flow,
}

/// A text in lines.
pub(crate) struct Laid<'p> {
    /// Its paragraphs, but for those that begin below [`Room::foot`].
    pub(crate) paragraphs: Vec<LaidParagraph<'p>>,
    /// What its lines cover.
    pub(crate) covered: Xywh,
}

pub(crate) struct LaidParagraph<'p> {
    pub(crate) of: &'p BodyParagraph,
    /// Where its bullet begins.
    bullet_x: f64,
    pub(crate) lines: Vec<LaidLine>,
    upright: Upright,
}

pub(crate) struct LaidLine {
    pub(crate) top: f64,
    pub(crate) height: f64,
    pub(crate) baseline: f64,
    /// Its pieces in the order in which they are read, at least one. In a text from left to
    /// right each begins where the one before it ends.
    pub(crate) pieces: Vec<Piece>,
    /// Where its column begins and ends. The only one has no sides.
    column: (f64, f64),
}

/// Letters of one run in one face, or a tab, or the end of a line.
pub(crate) struct Piece {
    /// The place of its run in the paragraph.
    pub(crate) run: usize,
    pub(crate) bytes: Range<usize>,
    pub(crate) x0: f64,
    pub(crate) x1: f64,
    /// How wide it is without the blanks after its last letter, which hang over the end of a
    /// line that goes on in the next one.
    solid: f64,
    /// Which way it runs, by its level: from the right if that is odd (UAX #9). `None` in a
    /// text that all runs from the left. A piece that has one is a word or the blanks after it.
    level: Option<u8>,
    /// What is after each of its letters besides [`BodyRun::spacing`], where they are spread
    /// over their line.
    apart: f64,
    /// How far they stand above the baseline of their line besides [`BodyRun::rise`].
    rise: f64,
}

impl Piece {
    /// The letters `bytes` of the run `run`, `wide` px wide, at the beginning of a line.
    fn of(run: usize, bytes: Range<usize>, wide: f64, solid: f64) -> Self {
        Piece { run, bytes, x0: 0.0, x1: wide, solid, level: None, apart: 0.0, rise: 0.0 }
    }

    fn wide(&self) -> f64 {
        self.x1 - self.x0
    }

    fn move_by(&mut self, right: f64) {
        self.x0 += right;
        self.x1 += right;
    }

    fn is_rtl(&self) -> bool {
        self.level.is_some_and(|level| level % 2 == 1)
    }

    /// Where a letter stands that is `ahead` px after the first one.
    fn x_of(&self, ahead: f64) -> f64 {
        if self.is_rtl() { self.x1 - ahead } else { self.x0 + ahead }
    }

    /// Its run, in `of`, with its letters as far apart and as high as they are in it.
    fn run_in<'p>(&self, of: &'p BodyParagraph) -> Cow<'p, BodyRun> {
        let run = &of.runs[self.run];
        if (self.apart, self.rise) == (0.0, 0.0) {
            return Cow::Borrowed(run);
        }
        Cow::Owned(BodyRun { spacing: run.spacing + self.apart, rise: run.rise + self.rise, ..run.clone() })
    }
}

impl LaidLine {
    pub(crate) fn bytes(&self) -> Range<usize> {
        self.pieces.first().map_or(0, |piece| piece.bytes.start)..self.pieces.last().map_or(0, |piece| piece.bytes.end)
    }

    /// How far to the left and to the right it goes.
    fn ends(&self) -> (f64, f64) {
        self.pieces.iter().map(|piece| (piece.x0, piece.x1)).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))).unwrap_or_default()
    }

    fn band(&self, (x0, x1): (f64, f64)) -> Xywh {
        (x0, self.top, x1 - x0, self.height)
    }

    fn move_by(&mut self, right: f64, down: f64) {
        self.top += down;
        self.baseline += down;
        self.pieces.iter_mut().for_each(|piece| piece.move_by(right));
    }
}

// ─── Letters ───────────────────────────────────────────────────────────────────

/// Says how wide letters are.
struct Ruler<'f> {
    fonts: &'f FontCache,
    faces: FaceCache<'f>,
    upright: Upright,
}

/// How long the place of a letter is that stands below another one, by its size. Guessed: as
/// high as a line of a slide.
const STACKED: f64 = 1.2;

/// The letters of a piece as they are drawn, and where each typed one stands.
struct Shown {
    text: String,
    /// For each typed letter its byte in the piece, its byte in `text`, and how far from the
    /// left it begins. The last one is the end.
    stops: Vec<(usize, usize, f64)>,
}

impl Shown {
    fn width(&self) -> f64 {
        self.stops.last().map_or(0.0, |stop| stop.2)
    }

    fn x_at(&self, byte: usize) -> f64 {
        self.stops[self.stops.partition_point(|stop| stop.0 < byte).min(self.stops.len() - 1)].2
    }
}

/// The bytes of each letter of `text`, or of nothing if it has none. A blank is one, and so
/// is a line break. What stays with the character before it is a part of the letter: an
/// accent, a joiner and what it joins, the colour of an emoji's skin, the second half of a flag,
/// the later parts of a Korean syllable. Those are the grapheme clusters of UAX #29.
/// Declared: a joiner joins any two characters, and what stands before a letter (`Prepend`)
/// is one of its own.
pub(crate) fn letters(text: &str) -> Vec<Range<usize>> {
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

/// The characters after which a line must end (UAX #14, the classes BK, CR, LF
/// and NL).
pub(crate) fn is_line_break(c: char) -> bool {
    matches!(c, '\n'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// Whether `c` stands on the letter before it, or shows nothing: it has no width of its own.
fn is_mark(c: char) -> bool {
    matches!(break_property(c as u32), BreakClass::CombiningMark | BreakClass::ZeroWidthJoiner | BreakClass::WordJoiner | BreakClass::ZeroWidthSpace)
        // The marks of Thai and its neighbours are of another class there.
        || c > '\u{2ff}' && c.general_category_group() == GeneralCategoryGroup::Mark
}

impl<'f> Ruler<'f> {
    fn new(fonts: &'f FontCache, upright: Upright) -> Self {
        Ruler { fonts, faces: FaceCache::new(), upright }
    }

    fn face(&self, run: &BodyRun, family: &str) -> Option<&'f LoadedFont> {
        let weight = if run.bold { 700 } else { 400 };
        self.fonts.resolve(family, weight, run.italic).or_else(|| self.fonts.resolve(DEFAULT_FONT_FAMILY, 400, false))
    }

    /// `text` as `run` shows it, all of it in the face of its first letter, and how far along
    /// the line each letter is.
    fn show(&self, run: &BodyRun, text: &str) -> Shown {
        let mut shown = self.across(run, text);
        if let (Upright::All, Some(first)) = (self.upright, text.chars().next()) {
            let step = (pt_to_px(run.look(first).1) * STACKED + run.spacing).max(0.0);
            let mut letters = letters(text).into_iter().map(|letter| letter.start).peekable();
            let mut x = 0.0;
            for stop in &mut shown.stops {
                stop.2 = x;
                x += if letters.next_if_eq(&stop.0).is_some() { step } else { 0.0 };
            }
        }
        shown
    }

    /// The same in a line across. A letter that the face does not have is taken for as wide as
    /// those of most faces are: 1 em for an East Asian one, else half of that.
    fn across(&self, run: &BodyRun, text: &str) -> Shown {
        let mut shown = Shown { text: String::with_capacity(text.len()), stops: Vec::with_capacity(text.len() + 1) };
        for (at, c) in text.char_indices() {
            shown.stops.push((at, shown.text.len(), 0.0));
            run.show(c, &mut shown.text);
        }
        shown.stops.push((text.len(), shown.text.len(), 0.0));
        let Some(first) = text.chars().next() else { return shown };

        let (family, font_pt) = run.look(first);
        let missing = |c: char| match c {
            _ if is_mark(c) => 0.0,
            _ if font_slot_class(c) == FontSlot::EastAsia => pt_to_px(font_pt),
            _ => pt_to_px(font_pt) * 0.5,
        };
        let spacing = spacing_of(run, text);
        // Letters that stand apart are no ligature.
        let features = GlyphFeatures::new(Kerning::HostDefault, spacing == 0.0);
        let mut clusters = match self.face(run, family) {
            Some(face) => self.faces.clusters(&shown.text, face, font_pt, features, missing),
            None => shown.text.char_indices().map(|(at, c)| (at, missing(c))).collect(),
        };
        clusters.push((shown.text.len(), 0.0));

        // The letters of a ligature have equal parts of it.
        let letters: Vec<char> = text.chars().collect();
        let (mut x, mut at) = (0.0, 0);
        for pair in clusters.windows(2) {
            let ((_, wide), (end, _)) = (pair[0], pair[1]);
            let to = at + shown.stops[at..letters.len()].partition_point(|stop| stop.1 < end);
            let stands = |i: usize| i == at || !is_mark(letters[i]);
            let count = (at..to).filter(|&i| stands(i)).count().max(1);
            // A letter that shows as several has all of them, one cluster after the other.
            if to == at {
                x += wide;
                continue;
            }
            // Nothing is between a letter and a mark on it.
            let part = (wide / count as f64 + if is_mark(letters[at]) { 0.0 } else { spacing }).max(0.0);
            for i in at..to {
                shown.stops[i].2 = x;
                x += if stands(i) { part } else { 0.0 };
            }
            at = to;
        }
        for stop in &mut shown.stops[at..] {
            stop.2 = x;
        }
        shown
    }

    /// How far the baseline of the letter `c` of `run` is below the top of its line, and how high the
    /// line is before the paragraph changes it. A letter of a face for another script counts
    /// with that and with the Latin one. A sign of a symbol font counts as the letters of the
    /// run around it.
    fn line_of(&self, run: &BodyRun, c: char, em_line: Option<f64>) -> (f64, f64) {
        let of = |family: &str| self.face(run, family).map(|face| font_metrics(face, run.line_pt));
        let own = run.family_of(c);
        let (latin, other) = (of(&run.family), (*own != run.family).then(|| of(own)).flatten());
        let most = |get: fn(&FontMetrics) -> f64| latin.iter().chain(&other).map(get).reduce(f64::max);
        let em = pt_to_px(run.line_pt);
        let (ascent, descent) = most(|m| m.ascent).zip(most(|m| m.descent)).unwrap_or((em * 0.8, em * 0.4));
        let height = ascent + descent;
        match em_line {
            Some(share) if height > 0.0 => (em * share * ascent / height, em * share),
            _ => (ascent, height),
        }
    }
}

/// How much `run` puts between the letters of `text` (`rPr@spc`, §21.1.2.3.9), px. Declared: it
/// puts none between those of scripts whose letters join or stand over each other.
fn spacing_of(run: &BodyRun, text: &str) -> f64 {
    if text_has_complex(text) { 0.0 } else { run.spacing }
}

// ─── Lines ─────────────────────────────────────────────────────────────────────

/// `text` lies in its box, `paragraphs` one below the other.
pub(crate) fn lay<'p>(paragraphs: &'p [BodyParagraph], room: &Room, fonts: &FontCache) -> Laid<'p> {
    let ruler = Ruler::new(fonts, room.flow.upright);
    let (x, y, w, h) = room.frame;
    let columns = Columns::of(room);
    let one = columns.as_ref().map(|columns| Room { frame: (x, y, columns.wide, h), foot: f64::INFINITY, ..room.clone() });
    let one = one.as_ref().unwrap_or(room);
    let mut laid = Vec::with_capacity(paragraphs.len());
    let mut at = y;
    for (n, of) in paragraphs.iter().enumerate() {
        if at >= one.foot {
            break;
        }
        let (is_first, is_last) = (n == 0, n + 1 == paragraphs.len());
        let text = of.text();
        let mut fill = Fill::new(of, &text, one, &ruler, at);
        fill.has_space_before = !is_first || room.keeps_outer;
        let (paragraph, foot, full) = fill.lines();
        laid.push(paragraph);
        at = foot + if is_last && !room.keeps_outer { 0.0 } else { of.after.of(full) };
    }
    if let Some(columns) = columns {
        at = columns.fill(&mut laid, room, at);
    }

    let lines = || laid.iter().flat_map(|p| &p.lines);
    let (near, far) = lines().map(LaidLine::ends).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))).unwrap_or((x, x));
    let free = h - (at - y);
    let down = match room.anchor {
        VAnchor::Top => 0.0,
        VAnchor::Center => free / 2.0,
        VAnchor::Bottom => free,
    };
    let down = if room.keeps_top { down.max(0.0) } else { down };
    let right = if room.is_centred { x + (w - near - far) / 2.0 } else { 0.0 };
    for paragraph in &mut laid {
        paragraph.bullet_x += right;
        for line in &mut paragraph.lines {
            // The first line of a text that goes upwards is as far from the foot of its box as
            // it would be from the top.
            let up = if room.flow.is_upwards { 2.0 * (y - line.top - down) + h - line.height } else { 0.0 };
            line.move_by(right, down + up);
        }
    }
    let top = if room.flow.is_upwards { 2.0 * y + h - at - down } else { y + down };
    Laid { paragraphs: laid, covered: (near + right, top, far - near, at - y) }
}

/// The columns of a text that has more than one (`bodyPr@numCol`, `@spcCol` and `@rtlCol`,
/// §21.1.2.1.1): how wide each is, and how far one begins from the one before it.
struct Columns {
    count: usize,
    wide: f64,
    step: f64,
}

impl Columns {
    /// Declared: a gap is at most as wide as a column would be without one, so that the columns
    /// have some room and stay in their box.
    fn of(room: &Room) -> Option<Self> {
        let (_, _, w, _) = room.frame;
        let count = room.flow.columns;
        if count < 2 || w <= 0.0 || room.wrap != WrapMode::Square {
            return None;
        }
        let step = (w + room.flow.gap.clamp(0.0, w / count as f64)) / count as f64;
        Some(Columns { count, wide: w - step * (count - 1) as f64, step })
    }

    /// Put the lines of `laid`, which are all below each other down to `foot`, in these columns.
    /// Gives how far down the longest of them goes.
    ///
    /// The standard has a column take what "will fill" it, and the next what is left. Guessed:
    /// it is full where a line would end below the box, and has one line at least. The last one
    /// takes all that is left, and runs over. The space before a paragraph is left out where it
    /// begins a column.
    fn fill(&self, laid: &mut [LaidParagraph], room: &Room, foot: f64) -> f64 {
        let (x, y, _, h) = room.frame;
        let (mut n, mut up, mut deepest) = (0, 0.0, y);
        let mut is_empty = true;
        for paragraph in laid {
            for (i, line) in paragraph.lines.iter_mut().enumerate() {
                if !is_empty && n + 1 < self.count && line.top + line.height - up > y + h + SLACK {
                    (n, up) = (n + 1, line.top - y);
                }
                is_empty = false;
                let right = self.step * if room.flow.from_right { self.count - 1 - n } else { n } as f64;
                line.move_by(right, -up);
                line.column = (x + right, x + right + self.wide);
                deepest = deepest.max(line.top + line.height);
                if i == 0 {
                    paragraph.bullet_x += right;
                }
            }
        }
        deepest.max(foot - up)
    }
}

/// Fills the lines of a paragraph, from its first word to its last. Until a line is full its
/// letters are measured from the side where it begins, one after the other as they are read.
/// [`Self::end_line`] puts them where they stand.
struct Fill<'p, 'r, 'f> {
    of: &'p BodyParagraph,
    /// All of its letters.
    text: &'r str,
    room: &'r Room,
    ruler: &'r Ruler<'f>,
    wraps: bool,
    has_space_before: bool,
    /// Where the next line begins, and how high the last one is before `a:lnSpc`.
    at: f64,
    full: f64,
    /// How far into the box the lines after the first one begin, and where the next letter goes.
    rest: f64,
    pen: f64,
    /// How wide the bullet is.
    bullet: f64,
    /// The level of each byte of `text` ([`Piece::level`]).
    levels: Option<Vec<u8>>,
    pieces: Vec<Piece>,
    /// The place in `pieces` of a tab whose text is not at its stop yet ([`Self::close_tab`]).
    open: Option<(usize, TabStop)>,
    laid: LaidParagraph<'p>,
}

/// Whether `c` is a blank that a line can end with.
fn is_blank(c: char) -> bool {
    c.is_whitespace() && !matches!(c, '\u{a0}' | '\u{202f}')
}

/// Room that a word may lack, px: widths are sums of many parts.
const SLACK: f64 = 0.01;

impl<'p, 'r, 'f> Fill<'p, 'r, 'f> {
    fn new(of: &'p BodyParagraph, text: &'r str, room: &'r Room, ruler: &'r Ruler<'f>, at: f64) -> Self {
        let wide = room.frame.2;
        let wraps = room.wrap == WrapMode::Square && wide > 0.0;
        // A line has some room, however far in it is to begin.
        let inside = |x: f64| if wraps { x.clamp(0.0, wide) } else { x.max(0.0) };
        let (first, rest) = (inside(of.indent_first_px), inside(of.indent_rest_px));
        // A bullet stands where the line would begin, and the text at the further of the two
        // (measured in PowerPoint). Guessed: one that does not end before that pushes it on.
        let (first, begin, bullet) = match &of.bullet {
            Some(bullet) => {
                let (wide, begin) = (ruler.width(&bullet.run), first.min(rest));
                (first.max(rest).max(begin + wide), begin, wide)
            }
            None => (first, first, 0.0),
        };
        // The way from the bullet to the text, until the first line has its place.
        let laid = LaidParagraph { of, bullet_x: begin - first, lines: Vec::new(), upright: ruler.upright };
        let levels = bidi::levels(text, of.is_rtl);
        Fill { of, text, room, ruler, wraps, has_space_before: false, at, full: 0.0, rest, pen: first, bullet, levels, pieces: Vec::new(), open: None, laid }
    }

    /// The paragraph in lines, where it ends, and how high its last line is before `a:lnSpc`.
    fn lines(mut self) -> (LaidParagraph<'p>, f64, f64) {
        let text = self.text;
        // Where a line may end (UAX #14), and the ends of the lines that [`BREAK`] makes.
        // No other letter ends one.
        let mut may_end = self.wraps.then(|| linebreaks(text).map(|(at, _)| at)).into_iter().flatten().peekable();
        // Where the last letter is before the next `BREAK`.
        let last_letter = |from: usize| from + text[from..].split(BREAK).next().unwrap_or("").trim_end_matches(is_blank).len();
        let mut ink_end = last_letter(0);

        // The pieces since the last place where the line may end.
        let mut word: Vec<Piece> = Vec::new();
        let mut from = 0;
        for (n, run) in self.of.runs.iter().enumerate() {
            let run_end = from + run.text.len();
            while from < run_end {
                let mut letters = text[from..run_end].char_indices();
                let (_, c) = letters.next().unwrap_or_default();
                if matches!(c, '\t' | BREAK) {
                    self.put(&mut word);
                    let to = from + 1;
                    if c == '\t' {
                        self.put_tab(n, from, to < ink_end);
                    } else {
                        self.add(Piece::of(n, from..to, 0.0, 0.0));
                        self.end_line(true);
                        ink_end = last_letter(to);
                    }
                    from = to;
                } else {
                    while may_end.next_if(|&end| end <= from).is_some() {}
                    let end = may_end.peek().copied().unwrap_or(run_end).min(run_end);
                    let look = run.look(c);
                    // Where text runs both ways, a word and the blanks after it can part.
                    let turns = |at, other| self.levels.as_ref().is_some_and(|levels| levels[at] != levels[from] || is_blank(other) != is_blank(c));
                    let other = letters.find(|&(at, c)| from + at >= end || matches!(c, '\t' | BREAK) || run.look(c) != look || turns(from + at, c));
                    let to = other.map_or(end, |(at, _)| from + at);
                    word.push(self.piece(n, from..to));
                    if may_end.peek() == Some(&to) {
                        self.put(&mut word);
                    }
                    from = to;
                }
                if self.at >= self.room.foot {
                    return (self.laid, self.at, self.full);
                }
            }
            if run.text.is_empty() && self.pieces.is_empty() && word.is_empty() {
                self.add(Piece::of(n, from..from, 0.0, 0.0));
            }
        }
        self.put(&mut word);
        if !self.pieces.is_empty() {
            self.end_line(true);
        }
        (self.laid, self.at, self.full)
    }

    /// The letters `bytes` of the run `run`.
    fn piece(&self, run: usize, bytes: Range<usize>) -> Piece {
        let text = &self.text[bytes.clone()];
        let shown = self.ruler.show(&self.of.runs[run], text);
        let solid = shown.x_at(text.trim_end_matches(is_blank).len());
        let level = self.levels.as_ref().map(|levels| levels[bytes.start]);
        Piece { level, ..Piece::of(run, bytes, shown.width(), solid) }
    }

    /// Add `piece` at the end of the line.
    fn add(&mut self, mut piece: Piece) {
        piece.move_by(self.pen);
        self.pen = piece.x1;
        self.pieces.push(piece);
    }

    /// Put `word` in the line, or in the next one if it has no room for its letters. The blanks
    /// at its end need none.
    ///
    /// Guessed: one that is wider than a whole line begins a line, too, and is broken there.
    fn put(&mut self, word: &mut Vec<Piece>) {
        let last = word.iter().rposition(|piece| piece.solid > 0.0);
        let solid = last.map_or(0.0, |last| word[..last].iter().map(|piece| piece.x1).sum::<f64>() + word[last].solid);
        let end = self.room.frame.2 + SLACK;
        if self.wraps && solid > 0.0 && self.pen + solid > end {
            if !self.pieces.is_empty() {
                self.end_line(false);
            }
            if self.pen + solid > end {
                return word.drain(..).for_each(|piece| self.break_up(piece));
            }
        }
        word.drain(..).for_each(|piece| self.add(piece));
    }

    /// Put `piece`, a part of a word that is wider than a line, in as many lines as it takes.
    /// Each has as many letters as it has room for, but at least one.
    fn break_up(&mut self, piece: Piece) {
        let end = self.room.frame.2 + SLACK;
        if self.pen + piece.solid <= end {
            return self.add(piece);
        }
        let text = &self.text[piece.bytes.clone()];
        let shown = self.ruler.show(&self.of.runs[piece.run], text);
        let solid = shown.x_at(text.trim_end_matches(is_blank).len());
        // Where each letter begins.
        let letters: Vec<(usize, f64)> = letters(text).into_iter().map(|letter| (letter.start, shown.x_at(letter.start))).collect();
        let mut first = 0;
        while first < letters.len() && self.at < self.room.foot {
            let (from, x) = letters[first];
            let reach = x + end - self.pen;
            let mut next = letters.len();
            if solid > reach {
                next = letters.partition_point(|letter| letter.1 <= reach).max(first + 1) - 1;
                if next == first && !self.pieces.is_empty() {
                    self.end_line(false);
                    continue;
                }
                next = next.max(first + 1);
            }
            let to = letters.get(next).map_or(text.len(), |letter| letter.0);
            // By itself a part can have another width than in the word.
            self.add(self.piece(piece.run, piece.bytes.start + from..piece.bytes.start + to));
            if next < letters.len() {
                self.end_line(false);
            }
            first = next;
        }
    }

    /// Put a tab: up to the next stop of the paragraph, then to where the text of its other
    /// lines begins, then to the next of the stops that all paragraphs have. They are counted
    /// from the side of the box where the line begins (`a:tab@pos`, §21.1.2.2.13, and
    /// `pPr@defTabSz`, §21.1.2.2.7).
    ///
    /// Guessed: where that is past the end of the line, the tab goes to the next one if
    /// letters follow it. One whose text ends or has its middle at the stop does not.
    fn put_tab(&mut self, run: usize, at: usize, letters_follow: bool) {
        self.close_tab();
        let (of, rest) = (self.of, self.rest);
        let left = |at| TabStop { at, align: TabAlign::L };
        // A stop that the pen has reached is behind it.
        let next = |pen: f64| {
            let own = of.tabs.iter().copied().chain([left(rest)]).filter(|stop| stop.at > pen + 0.5);
            own.reduce(|a, b| if b.at < a.at { b } else { a }).unwrap_or_else(|| left(((pen + 0.5) / of.tab_every).floor() * of.tab_every + of.tab_every))
        };
        let mut stop = next(self.pen);
        if self.wraps && letters_follow && !self.pieces.is_empty() && stop.align == TabAlign::L && stop.at > self.room.frame.2 + SLACK {
            self.end_line(false);
            stop = next(self.pen);
        }
        let wide = if stop.align == TabAlign::L { stop.at - self.pen } else { 0.0 };
        if stop.align != TabAlign::L {
            self.open = Some((self.pieces.len(), stop));
        }
        self.add(Piece::of(run, at..at + 1, wide, wide));
    }

    /// Move what follows the last tab to its stop, if that is not a left one
    /// (§20.1.10.80). Up to here it stands right behind the tab, which is as wide as it has to
    /// be once all of its text is there. In a text from right to left, left and right are
    /// guessed to change sides, as they do in Word documents.
    ///
    /// Guessed: text that has no room before the stop goes past it. Text that would end after
    /// the line ends with it.
    fn close_tab(&mut self) {
        let Some((n, stop)) = self.open.take() else { return };
        let begin = self.pieces[n].x0;
        let before = match stop.align {
            TabAlign::L => 0.0,
            TabAlign::Ctr => (self.pen - begin) / 2.0,
            TabAlign::R => self.pen - begin,
            TabAlign::Dec => self.decimal_sign(n + 1).unwrap_or(self.pen) - begin,
        };
        let free = if self.wraps { (self.room.frame.2 - self.pen).max(0.0) } else { f64::INFINITY };
        let wide = (stop.at - before - begin).clamp(0.0, free);
        let (tab, after) = self.pieces[n..].split_first_mut().expect("the tab");
        (tab.x1, tab.solid) = (tab.x1 + wide, wide);
        after.iter_mut().for_each(|piece| piece.move_by(wide));
        self.pen += wide;
    }

    /// Where the decimal sign is in the pieces from `n` on.
    fn decimal_sign(&self, n: usize) -> Option<f64> {
        let pieces = &self.pieces[n..];
        let bytes = pieces.first()?.bytes.start..pieces.last()?.bytes.end;
        let at = bytes.start + decimal_sign(&self.text[bytes])?;
        let piece = pieces.iter().find(|piece| piece.bytes.end > at)?;
        let shown = self.ruler.show(&self.of.runs[piece.run], &self.text[piece.bytes.clone()]);
        let ahead = shown.x_at(at - piece.bytes.start);
        // A number runs from the left, also where its line does not.
        Some(piece.x0 + if self.of.is_rtl && !piece.is_rtl() { piece.wide() - ahead } else { ahead })
    }

    /// The line is full, or `is_last` of those that belong together.
    ///
    /// The last line of a justified paragraph is not spread, as "sentences which are short" are
    /// not to be (§20.1.10.59), and that of a Thai one is not either (measured in Word). That of
    /// a distributed one is (the same). Guessed: a line that a break ends is a last one.
    fn end_line(&mut self, is_last: bool) {
        self.close_tab();
        let (x, _, wide, _) = self.room.frame;
        let mut pieces = std::mem::take(&mut self.pieces);
        let begin = pieces.first().map_or(0.0, |piece| piece.x0);
        let is_spread = self.wraps
            && match self.of.align {
                ParaAlign::Justify | ParaAlign::DistributeLetters => !is_last,
                ParaAlign::Distribute => true,
                ParaAlign::Left | ParaAlign::Center | ParaAlign::Right => false,
            };
        // The blanks at the end of a line that goes on hang out of it, and do not count.
        // Guessed: at the end of a paragraph they do, but not in a line that is spread.
        let hangs = if is_last && !is_spread { pieces.len() } else { pieces.iter().rposition(|piece| piece.solid > 0.0).unwrap_or(0) };
        let end = pieces.get(hangs).map_or(self.pen, |piece| piece.x0 + piece.solid);
        let is_centred = is_spread && !self.spread(&mut pieces, hangs, wide - end);
        for (n, piece) in pieces.iter_mut().enumerate() {
            if n < hangs {
                piece.solid = piece.wide();
            } else {
                piece.x1 = piece.x1.min(wide.max(piece.x0 + piece.solid));
            }
        }
        if self.levels.is_some() {
            self.order(&mut pieces);
        }
        // Left and right are the margins (§20.1.10.59), whichever way the paragraph runs.
        let is_rtl = self.of.is_rtl;
        let ahead = match self.of.align {
            ParaAlign::Center => (wide - end) / 2.0,
            ParaAlign::Right if !is_rtl => wide - end,
            ParaAlign::Left if is_rtl => wide - end,
            _ if is_centred => (wide - end) / 2.0,
            _ => 0.0,
        };
        if self.laid.lines.is_empty() {
            let ahead = ahead + self.laid.bullet_x + begin;
            self.laid.bullet_x = x + if is_rtl { wide - ahead - self.bullet } else { ahead };
        }
        for piece in &mut pieces {
            piece.move_by(if is_rtl { x + wide - ahead - piece.x0 - piece.x1 } else { x + ahead });
        }

        // A break has the size of the letters before it, and counts where there are none.
        let is_end = |piece: &Piece| piece.bytes.is_empty() || self.of.runs[piece.run].text.starts_with(BREAK);
        let has_letters = !pieces.iter().all(is_end);
        let (mut ascent, mut full) = (0.0_f64, 0.0_f64);
        let mut before = None;
        for piece in pieces.iter().filter(|piece| !(has_letters && is_end(piece))) {
            let c = self.text[piece.bytes.clone()].chars().next().unwrap_or(' ');
            let kind = Some((piece.run, self.of.runs[piece.run].family_of(c)));
            if kind != before {
                let (a, h) = self.ruler.line_of(&self.of.runs[piece.run], c, self.room.em_line);
                (ascent, full, before) = (ascent.max(a), full.max(h), kind);
            }
        }
        let align = match self.of.font_align {
            // In vertical text of upright letters that is the middle (§20.1.10.66). Guessed for a
            // paragraph that has no `@fontAlgn`, where the standard has the baseline (§21.1.2.2.7).
            FontAlign::Auto if self.ruler.upright != Upright::None => FontAlign::Ctr,
            align => align,
        };
        if !matches!(align, FontAlign::Auto | FontAlign::Base) {
            for piece in &mut pieces {
                let c = self.text[piece.bytes.clone()].chars().next().unwrap_or(' ');
                let (a, h) = self.ruler.line_of(&self.of.runs[piece.run], c, self.room.em_line);
                piece.rise = match align {
                    FontAlign::T => ascent - a,
                    FontAlign::B => (h - a) - (full - ascent),
                    _ => (ascent - full / 2.0) - (a - h / 2.0),
                };
            }
        }
        if self.laid.lines.is_empty() && self.has_space_before {
            self.at += self.of.before.of(full);
        }
        // The letters keep their place in a line that is higher or lower than they are, as
        // measured in PowerPoint below 100 %. Guessed above it, and for an exact height.
        let height = self.of.line.of(full);
        let ascent = if full > 0.0 { ascent * height / full } else { 0.0 };
        self.laid.lines.push(LaidLine { top: self.at, height, baseline: self.at + ascent, pieces, column: (f64::NEG_INFINITY, f64::INFINITY) });
        self.at += height;
        self.full = full;
        self.pen = self.rest;
    }

    /// Put the `pieces` of a line, which stand as they are read, in the order in which they are
    /// seen, measured from the same side (UAX #9, rules L1 and L2).
    fn order(&self, pieces: &mut [Piece]) {
        let base = u8::from(self.of.is_rtl);
        // Tabs run as the paragraph does, and so do blanks before them and at the end.
        let mut is_end = true;
        for piece in pieces.iter_mut().rev() {
            let first = self.text[piece.bytes.clone()].chars().next();
            let is_tab = first.is_none_or(|c| matches!(c, '\t' | BREAK));
            is_end = is_tab || is_end && first.is_some_and(is_blank);
            if is_end {
                piece.level = Some(base);
            }
        }
        let levels: Vec<u8> = pieces.iter().map(|piece| piece.level.unwrap_or(base)).collect();
        let mut order = bidi::visual_order(&levels);
        if self.of.is_rtl {
            order.reverse();
        }
        let mut pen = pieces.first().map_or(0.0, |piece| piece.x0);
        for n in order {
            let right = pen - pieces[n].x0;
            pieces[n].move_by(right);
            pen = pieces[n].x1;
        }
    }

    /// Spread the `pieces` of a line, of which `last` is the last one with letters, over `free`
    /// px more than they take. Gives whether that is done, or is not to be. It is not for one
    /// word alone in a distributed paragraph, which stands in the middle, as measured in Word.
    ///
    /// The standard has it between the words of a justified line and of one that is distributed,
    /// and between all letters for Thai (§20.1.10.59). Guessed: each East Asian letter is a
    /// word, and after a tab only what follows the last one is spread.
    fn spread(&self, pieces: &mut [Piece], last: usize, free: f64) -> bool {
        let text = self.text;
        let of = |piece: &Piece| &text[piece.bytes.clone()];
        let first = pieces.iter().rposition(|piece| of(piece).starts_with('\t')).map_or(0, |tab| tab + 1);
        if free <= SLACK || first > last {
            return true;
        }
        // How many of the parts that `free` has are in each piece. Letters that join, or stand
        // over each other, stay together.
        let by_letters = self.of.align == ParaAlign::DistributeLetters;
        let is_east_asian = |c: char| font_slot_class(c) == FontSlot::EastAsia;
        let parts = |n: usize| {
            let own = of(&pieces[n]);
            if by_letters {
                return if text_has_complex(own) { 1 } else { own.chars().filter(|&c| !is_mark(c)).count() };
            }
            let blanks = own.chars().rev().take_while(|&c| is_blank(c)).count();
            blanks.max(usize::from(own.ends_with(is_east_asian) || of(&pieces[n + 1]).starts_with(is_east_asian)))
        };
        let mut parts: Vec<usize> = (first..last).map(parts).collect();
        if by_letters {
            let own = of(&pieces[last]).trim_end_matches(is_blank);
            parts.push(if text_has_complex(own) { 0 } else { own.chars().filter(|&c| !is_mark(c)).count().saturating_sub(1) });
        }
        let all: usize = parts.iter().sum();
        if all == 0 {
            let is_word = first == 0 && self.laid.of.bullet.is_none();
            return self.of.align == ParaAlign::Justify || !is_word;
        }
        let part = free / all as f64;
        let mut right = 0.0;
        for (n, piece) in pieces[first..].iter_mut().enumerate() {
            let more = part * parts.get(n).copied().unwrap_or(0) as f64;
            piece.x0 += right;
            right += more;
            piece.x1 += right;
            if by_letters && !text_has_complex(of(piece)) {
                piece.apart = part;
                piece.solid += more;
            }
        }
        true
    }
}

/// Where the decimal sign of the first number in `text` is, `None` if that has none.
///
/// Guessed, as the standard does not say which sign it is and a slide not which country it is
/// for: the last full stop or comma in the number. It is none if the number has it twice, or
/// if it is a comma before the last three digits, as in 1,234. Those part the thousands.
fn decimal_sign(text: &str) -> Option<usize> {
    let is_sign = |c: char| matches!(c, '.' | ',');
    let digit = text.find(|c: char| c.is_ascii_digit())?;
    let from = text[..digit].trim_end_matches(is_sign).len();
    let number = text[from..].split(|c: char| !c.is_ascii_digit() && !is_sign(c)).next()?.trim_end_matches(is_sign);
    let at = number.rfind(is_sign)?;
    let sign = &number[at..at + 1];
    let parts_thousands = sign == "," && number.len() - at == 4 && !number.starts_with(['0', ',']) && !number.contains('.');
    (number.matches(sign).count() == 1 && !parts_thousands).then_some(from + at)
}

impl Ruler<'_> {
    fn width(&self, run: &BodyRun) -> f64 {
        pieces_of(run).map(|text| self.show(run, text).width()).sum()
    }
}

/// The text of `run` in parts that have one face each.
fn pieces_of(run: &BodyRun) -> impl Iterator<Item = &str> {
    let mut left = run.text.as_str();
    std::iter::from_fn(move || {
        let look = run.look(left.chars().next()?);
        let end = left.char_indices().find(|&(_, c)| run.look(c) != look).map_or(left.len(), |(at, _)| at);
        let (piece, rest) = left.split_at(end);
        left = rest;
        Some(piece)
    })
}

// ─── What a point and a part cover ─────────────────────────────────────────────

/// Says where the letters of a paragraph stand. It keeps the last piece that it was asked for.
struct Stops<'l, 'f> {
    of: &'l LaidParagraph<'l>,
    text: String,
    ruler: Ruler<'f>,
    last: Option<(usize, Shown)>,
}

impl<'l, 'f> Stops<'l, 'f> {
    fn new(of: &'l LaidParagraph<'l>, fonts: &'f FontCache) -> Self {
        Stops { of, text: of.of.text(), ruler: Ruler::new(fonts, of.upright), last: None }
    }

    fn shown(&mut self, piece: &Piece) -> &Shown {
        if self.last.as_ref().is_none_or(|(at, _)| *at != piece.bytes.start) {
            let mut shown = self.ruler.show(&piece.run_in(self.of.of), &self.text[piece.bytes.clone()]);
            // Its last blank is wider in a line that is spread, and narrower at the end of a box.
            let wide = piece.wide();
            shown.stops.iter_mut().for_each(|stop| stop.2 = stop.2.min(wide));
            shown.stops.last_mut().expect("the end").2 = wide;
            self.last = Some((piece.bytes.start, shown));
        }
        &self.last.as_ref().expect("the last piece").1
    }

    /// Where the letter at `byte`, which is in `piece` or at its end, begins.
    fn x_at(&mut self, piece: &Piece, byte: usize) -> f64 {
        let ahead = match byte {
            _ if byte <= piece.bytes.start => 0.0,
            _ if byte >= piece.bytes.end => piece.wide(),
            _ => self.shown(piece).x_at(byte - piece.bytes.start),
        };
        piece.x_of(ahead)
    }

    /// The boxes of the letters `bytes`: one in each line, or more where the text runs both ways.
    fn boxes(&mut self, bytes: &Range<usize>) -> Vec<Xywh> {
        let mut boxes = Vec::new();
        let first = self.of.lines.partition_point(|line| line.bytes().end <= bytes.start);
        for line in self.of.lines[first..].iter().take_while(|line| line.bytes().start < bytes.end) {
            let from = line.pieces.partition_point(|piece| piece.bytes.end <= bytes.start);
            let own = line.pieces[from..].iter().take_while(|piece| piece.bytes.start < bytes.end);
            let mut parts: Vec<(f64, f64)> = own
                .map(|piece| {
                    let (a, b) = (self.x_at(piece, bytes.start), self.x_at(piece, bytes.end));
                    (a.min(b), a.max(b))
                })
                .filter(|part| part.1 > part.0)
                .collect();
            parts.sort_by(|a, b| a.0.total_cmp(&b.0));
            // Those that touch are one.
            parts.dedup_by(|next, one| {
                let touches = next.0 - one.1 < SLACK;
                if touches {
                    one.1 = one.1.max(next.1);
                }
                touches
            });
            boxes.extend(parts.into_iter().map(|part| line.band(part)));
        }
        boxes
    }
}

impl Laid<'_> {
    /// The paragraph and the byte in it of the letter that begins nearest to a point: in the
    /// line that is there, or in the nearest one above or below, in the nearest column.
    pub(crate) fn byte_at(&self, (x, y): (f64, f64), fonts: &FontCache) -> (usize, usize) {
        let past = |at: f64, (from, to): (f64, f64)| (from - at).max(at - to).max(0.0);
        let away = |line: &LaidLine| (past(x, line.column), past(y, (line.top, line.top + line.height)));
        let lines = self.paragraphs.iter().enumerate().flat_map(|(n, p)| p.lines.iter().map(move |line| (n, line)));
        // The line that begins where the one above ends has the point between them.
        let Some((n, line)) = lines.reduce(|a, b| if away(b.1) <= away(a.1) { b } else { a }) else { return (0, 0) };
        let mut stops = Stops::new(&self.paragraphs[n], fonts);
        // The end of a line is before what ends it.
        let ends = |piece: &Piece| stops.text[piece.bytes.clone()].starts_with(BREAK);
        let away = |piece: &Piece| (ends(piece), past(x, (piece.x0, piece.x1)));
        let piece = line.pieces.iter().reduce(|a, b| if away(b) <= away(a) { b } else { a }).expect("a piece");
        let nearest = if ends(piece) {
            0
        } else if stops.text[piece.bytes.clone()].starts_with('\t') {
            usize::from((x - piece.x_of(0.0)).abs() >= piece.wide() / 2.0)
        } else {
            let away = |stop: &(usize, usize, f64)| (piece.x_of(stop.2) - x).abs();
            stops.shown(piece).stops.iter().reduce(|a, b| if away(b) <= away(a) { b } else { a }).map_or(0, |stop| stop.0)
        };
        (n, piece.bytes.start + nearest)
    }

    /// The boxes of the letters `bytes` of the paragraph `n`, as [`Stops::boxes`] has them.
    pub(crate) fn boxes(&self, n: usize, bytes: &Range<usize>, fonts: &FontCache) -> Vec<Xywh> {
        self.paragraphs.get(n).map(|p| Stops::new(p, fonts).boxes(bytes)).unwrap_or_default()
    }

    /// The boxes of the letters that are links, and where these lead.
    pub(crate) fn links(&self) -> Vec<(Xywh, Rc<str>)> {
        let mut links = Vec::new();
        for (of, line) in self.paragraphs.iter().flat_map(|p| p.lines.iter().map(move |line| (p.of, line))) {
            let pieces = line.pieces.iter().filter(|piece| piece.x1 > piece.x0);
            links.extend(pieces.filter_map(|piece| Some((line.band((piece.x0, piece.x1)), of.runs[piece.run].link.clone()?))));
        }
        links
    }
}

// ─── Search ────────────────────────────────────────────────────────────────────

/// What a search colours, by [`paint_text`].
pub(crate) struct BodyHighlight<'a> {
    pub needle: &'a str,
    pub opts: crate::SearchOpts,
    pub fill: &'a str,
    pub alpha: f64,
    /// Which of the places on the slide is the one that the search is at, `None` if it is on
    /// another one. They are counted through its objects in their order, as `search_pml_slide`
    /// does.
    pub active: Option<usize>,
}

/// How many places in `paragraphs` have what `search` looks for. A text that is not painted is
/// counted, too, for the places after it to have their numbers.
pub(crate) fn count_places(paragraphs: &[BodyParagraph], search: Option<&BodyHighlight>) -> usize {
    let Some(search) = search else { return 0 };
    paragraphs.iter().map(|p| crate::find_matches(&p.text(), search.needle, search.opts).len()).sum()
}

impl LaidParagraph<'_> {
    /// The boxes of each place that has `needle`, in the order that `find_matches` has them
    /// in. A bullet or a number is no part of the text, as in Word and PowerPoint.
    pub(crate) fn find(&self, needle: &str, opts: crate::SearchOpts, fonts: &FontCache) -> Vec<Vec<Xywh>> {
        let mut stops = Stops::new(self, fonts);
        let places = crate::find_matches(&stops.text, needle, opts);
        places.into_iter().map(|(from, to)| stops.boxes(&(from..to))).collect()
    }
}

/// Lay the colour of a found place over the box `found`.
pub(crate) fn paint_found(p: &dyn Painter, (x, y, w, h): Xywh, fill: &str, alpha: f64) {
    p.save();
    p.set_global_alpha(alpha);
    p.set_fill_style_str(fill);
    p.fill_rect(x, y, w, h);
    p.restore();
}

// ─── Paint ─────────────────────────────────────────────────────────────────────

/// What a text draws: its words, and the lines under and through them.
#[derive(Debug, Default)]
pub(crate) struct Letters {
    words: Vec<Word>,
    /// The letters that stand upright in lines that go down, where they are once the whole text
    /// is turned back by a quarter about its corner.
    upright: Vec<Word>,
    lines: Vec<Line>,
    /// What is behind the words.
    marks: Vec<(String, Xywh)>,
}

#[derive(Debug)]
struct Word {
    /// The canvas font and the colour, shared with the words before it.
    font: Rc<str>,
    color: Rc<str>,
    x: f64,
    baseline: f64,
    text: String,
}

#[derive(Debug)]
struct Line {
    color: Rc<str>,
    x: f64,
    y: f64,
    w: f64,
}

/// Which way letters run, where that is not left to the canvas.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    Right,
    Left,
    /// As those of a text of their own that runs from right to left.
    Around,
}

/// `text`, or the one in `before` if it is the same.
fn shared(text: &str, before: Option<&Rc<str>>) -> Rc<str> {
    before.filter(|before| ***before == *text).cloned().unwrap_or_else(|| text.into())
}

impl Letters {
    pub(crate) fn of(laid: &Laid, fonts: &FontCache) -> Self {
        let mut ruler = Ruler::new(fonts, Upright::None);
        let mut letters = Letters::default();
        for LaidParagraph { of, bullet_x, lines, upright } in &laid.paragraphs {
            ruler.upright = *upright;
            if let (Some(bullet), Some(line)) = (&of.bullet, lines.first()) {
                // The number 1. runs from the right in such a paragraph, and its full stop is at
                // the left of it, as in Word.
                let way = of.is_rtl.then_some(Way::Around);
                let wide = if of.is_rtl { ruler.width(&bullet.run) } else { 0.0 };
                let mut x = *bullet_x;
                for text in pieces_of(&bullet.run) {
                    let own = ruler.show(&bullet.run, text).width();
                    let at = if of.is_rtl { 2.0 * *bullet_x + wide - x - own } else { x };
                    letters.add(&bullet.run, text, (at, line), way, &ruler);
                    x += own;
                }
            }
            let text = of.text();
            for line in lines {
                for piece in &line.pieces {
                    let run = piece.run_in(of);
                    let way = piece.level.map(|_| if piece.is_rtl() { Way::Left } else { Way::Right });
                    letters.add(&run, &text[piece.bytes.clone()], (piece.x0, line), way, &ruler);
                }
                let mut seen: Vec<&Piece> = line.pieces.iter().filter(|piece| of.runs[piece.run].has_lines()).collect();
                seen.sort_by(|a, b| a.x0.total_cmp(&b.x0));
                for piece in seen {
                    let run = piece.run_in(of);
                    letters.add_lines(&run, piece, line.baseline);
                    letters.add_mark(&run, line.band((piece.x0, piece.x0 + piece.solid)));
                }
            }
        }
        letters
    }

    /// Add `text`, which `run` has in one face, to `line`, from `x` on to the right. It runs that
    /// `way`, or as the canvas has it.
    fn add(&mut self, run: &BodyRun, text: &str, (x, line): (f64, &LaidLine), way: Option<Way>, ruler: &Ruler) {
        let Some(first) = text.chars().next().filter(|_| !text.trim().is_empty()) else { return };
        let (family, font_pt) = run.look(first);
        let font = shared(&css_font(run.italic, run.bold, font_pt, family), self.words.last().map(|word| &word.font));
        let color = shared(&run.color, self.words.last().map(|word| &word.color));
        let baseline = line.baseline - run.rise;
        let shown = ruler.show(run, text);
        if text.contains(|c| ruler.upright.has(c)) {
            // How far above the baseline the middle of these letters is.
            let (ascent, height) = ruler.line_of(run, first, Some(STACKED));
            let down = ascent - height / 2.0;
            let middle = baseline - down;
            let close = if run.spacing == 0.0 { Cow::Borrowed(run) } else { Cow::Owned(BodyRun { spacing: 0.0, ..run.clone() }) };
            for letter in letters(text) {
                let (begin, end) = (shown.x_at(letter.start), shown.x_at(letter.end));
                let (own, c) = (&text[letter.clone()], text[letter].chars().next().unwrap_or(' '));
                let own = ruler.across(&close, own);
                let (font, color) = (font.clone(), color.clone());
                if own.text.trim().is_empty() {
                    continue;
                }
                if !ruler.upright.has(c) {
                    self.words.push(Word { font, color, x: x + begin, baseline, text: own.text });
                    continue;
                }
                // A full stop and a comma stand at the foot of their square, on the left, and in
                // a text that goes down at its head, on the right.
                let aside = if matches!(c, '、' | '。' | '，' | '．') { pt_to_px(font_pt) * 0.6 } else { 0.0 };
                let place = (x + (begin + end - run.spacing) / 2.0 + down - aside, -middle - own.width() / 2.0 + aside);
                self.upright.push(Word { font, color, x: place.1, baseline: place.0, text: own.text });
            }
            return;
        }
        let mut word = |x, text: &str| {
            let text = match way {
                None => text.to_string(),
                Some(Way::Around) => format!("\u{2067}{text}\u{2069}"),
                Some(way) => bidi::directed(text, way == Way::Left),
            };
            self.words.push(Word { font: font.clone(), color: color.clone(), x, baseline, text });
        };
        if spacing_of(run, text) == 0.0 {
            return word(x, &shown.text);
        }
        // Each letter by itself, with the marks on it.
        let mut from = 0;
        for (n, c) in text.chars().enumerate().skip(1).chain([(shown.stops.len() - 1, ' ')]) {
            if n + 1 < shown.stops.len() && is_mark(c) {
                continue;
            }
            let ((_, begin, left), (_, end, right)) = (shown.stops[from], shown.stops[n]);
            if !shown.text[begin..end].trim().is_empty() {
                word(x + if way == Some(Way::Left) { shown.width() - right } else { left }, &shown.text[begin..end]);
            }
            from = n;
        }
    }

    /// Add the colour behind the letters that `run` has in the box `own`. Guessed: it is as high
    /// as their line.
    fn add_mark(&mut self, run: &BodyRun, own: Xywh) {
        let Some(color) = run.mark.as_ref().filter(|_| own.2 > 0.0) else { return };
        match self.marks.last_mut() {
            Some((before, (x, y, w, _))) if before == color && *y == own.1 && (*x + *w - own.0).abs() < SLACK => *w += own.2,
            _ => self.marks.push((color.clone(), own)),
        }
    }

    /// Add the lines under and through `piece` (`rPr@u` and `@strike`, §21.1.2.3.9).
    fn add_lines(&mut self, run: &BodyRun, piece: &Piece, baseline: f64) {
        let wide = piece.solid;
        if wide <= 0.0 {
            return;
        }
        let under = (0..run.lines_under).map(|n| pt_to_px(run.line_pt) * UNDERLINE_DROP + f64::from(n) * SECOND_LINE_PX);
        let through = (0..run.lines_through).map(|n| f64::from(n) * SECOND_LINE_PX - pt_to_px(run.font_pt) * STRIKE_RISE - run.rise);
        for drop in under.chain(through) {
            let line = Line { color: shared(&run.color, self.lines.last().map(|line| &line.color)), x: piece.x0, y: baseline + drop, w: wide };
            // One that goes on under the next word is one line, without a seam.
            let ends_here = |before: &&mut Line| before.y == line.y && before.color == line.color && (before.x + before.w - line.x).abs() < 0.01;
            match self.lines.iter_mut().rev().take(4).find(ends_here) {
                Some(before) => before.w += line.w,
                None => self.lines.push(line),
            }
        }
    }

    /// Paint them, moved by (`left`, `top`).
    pub(crate) fn paint(&self, p: &dyn Painter, (left, top): (f64, f64)) -> Result<(), JsValue> {
        let words = |words: &[Word], (left, top): (f64, f64)| -> Result<(), JsValue> {
            let mut before: Option<&Word> = None;
            for word in words {
                if before.is_none_or(|before| before.font != word.font) {
                    p.set_font(&word.font);
                }
                if before.is_none_or(|before| before.color != word.color) {
                    p.set_fill_style_str(&word.color);
                }
                p.fill_text(&word.text, left + word.x, top + word.baseline)?;
                before = Some(word);
            }
            Ok(())
        };
        for (color, (x, y, w, h)) in &self.marks {
            p.set_fill_style_str(color);
            p.fill_rect(left + x, top + y, *w, *h);
        }
        words(&self.words, (left, top))?;
        if !self.upright.is_empty() {
            p.save();
            p.rotate(-std::f64::consts::FRAC_PI_2)?;
            let painted = words(&self.upright, (-top, left));
            p.restore();
            painted?;
        }
        for line in &self.lines {
            p.set_fill_style_str(&line.color);
            p.fill_rect(left + line.x, top + line.y - 0.5, line.w, 1.0);
        }
        Ok(())
    }
}

/// Paint `laid` with what `search` finds in it. `seen` is how many places the texts before it
/// have. Gives how many this one has.
pub(crate) fn paint_text(p: &dyn Painter, laid: &Laid, fonts: &FontCache, search: Option<&BodyHighlight>, seen: usize) -> Result<usize, JsValue> {
    Letters::of(laid, fonts).paint(p, (0.0, 0.0))?;
    let Some(search) = search else { return Ok(0) };
    let places: Vec<_> = laid.paragraphs.iter().flat_map(|p| p.find(search.needle, search.opts, fonts)).collect();
    for (n, boxes) in places.iter().enumerate() {
        let is_active = search.active == Some(seen + n);
        let (fill, alpha) = if is_active { (crate::SEARCH_ACTIVE_COLOR, crate::SEARCH_ACTIVE_ALPHA) } else { (search.fill, search.alpha) };
        boxes.iter().for_each(|&found| paint_found(p, found, fill, alpha));
    }
    Ok(places.len())
}

#[cfg(test)]
mod tests;
