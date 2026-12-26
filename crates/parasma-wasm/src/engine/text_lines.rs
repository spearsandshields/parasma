//! The lines of a drawing's text ([`super::text_body`]): where its letters stand, what a point of
//! it and a part of it cover, and how it is painted. Slides with their tables have it, and the
//! shapes on sheets.
//!
//! A letter is known by its paragraph and the byte that it has in the text of that, as it was
//! typed ([`BodyParagraph::text`]). What looks for words, selects them, copies them or follows
//! their links uses these bytes. What is drawn can be other letters: capitals, or the signs of a
//! symbol font.
//!
//! Deviations, declared: a word that is wider than its box is not broken. A line is as wide as
//! its words, whatever `just` and `dist` say, and tabs all stand left. Text runs from left to
//! right.

use std::ops::Range;
use std::rc::Rc;

use unicode_linebreak::{break_property, linebreaks, BreakClass};
use wasm_bindgen::JsValue;

use super::fonts::{css_font, font_metrics, font_slot_class, text_has_complex, FaceCache, FontCache, FontMetrics, FontSlot, LoadedFont, DEFAULT_FONT_FAMILY};
use super::paint::{GlyphFeatures, Kerning, Painter, SECOND_LINE_PX, STRIKE_RISE, UNDERLINE_DROP};
use super::text_body::{slot_of, BodyParagraph, BodyRun, ParaAlign, VAnchor, WrapMode, BREAK};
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
    /// Lines that begin below this are left out.
    pub(crate) foot: f64,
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
}

pub(crate) struct LaidLine {
    pub(crate) top: f64,
    pub(crate) height: f64,
    pub(crate) baseline: f64,
    /// Its pieces from left to right, at least one. Each begins where the one before it ends.
    pub(crate) pieces: Vec<Piece>,
}

/// Letters of one run in one face, or a tab, or the end of a line.
pub(crate) struct Piece {
    /// The place of its run in the paragraph.
    pub(crate) run: usize,
    pub(crate) bytes: Range<usize>,
    slot: FontSlot,
    pub(crate) x0: f64,
    pub(crate) x1: f64,
    /// Where its last letter ends. The blanks after it hang over the end of a line that goes
    /// on in the next one.
    solid: f64,
}

impl LaidLine {
    pub(crate) fn bytes(&self) -> Range<usize> {
        self.pieces.first().map_or(0, |piece| piece.bytes.start)..self.pieces.last().map_or(0, |piece| piece.bytes.end)
    }

    fn ends(&self) -> (f64, f64) {
        (self.pieces.first().map_or(0.0, |piece| piece.x0), self.pieces.last().map_or(0.0, |piece| piece.x1))
    }

    fn band(&self, (x0, x1): (f64, f64)) -> Xywh {
        (x0, self.top, x1 - x0, self.height)
    }
}

// ─── Letters ───────────────────────────────────────────────────────────────────

/// Says how wide letters are.
struct Ruler<'f> {
    fonts: &'f FontCache,
    faces: FaceCache<'f>,
}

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

/// Whether `c` stands on the letter before it, or shows nothing: it has no width of its own.
fn is_mark(c: char) -> bool {
    matches!(break_property(c as u32), BreakClass::CombiningMark | BreakClass::ZeroWidthJoiner | BreakClass::WordJoiner | BreakClass::ZeroWidthSpace)
}

impl<'f> Ruler<'f> {
    fn new(fonts: &'f FontCache) -> Self {
        Ruler { fonts, faces: FaceCache::new() }
    }

    fn face(&self, run: &BodyRun, family: &str) -> Option<&'f LoadedFont> {
        let weight = if run.bold { 700 } else { 400 };
        self.fonts.resolve(family, weight, run.italic).or_else(|| self.fonts.resolve(DEFAULT_FONT_FAMILY, 400, false))
    }

    /// `text` as `run` shows it, all of it in the face of its first letter. A letter that the
    /// face does not have is taken for as wide as those of most faces are: 1 em for an East
    /// Asian one, else half of that.
    fn show(&self, run: &BodyRun, text: &str) -> Shown {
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
            let part = (wide / count as f64 + spacing).max(0.0);
            // A letter that shows as several has all of them, one cluster after the other.
            if to == at {
                x += wide;
                continue;
            }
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

    /// How far the baseline of a letter of `run` is below the top of its line, and how high the
    /// line is before the paragraph changes it. A letter of a face for another script counts
    /// with that and with the Latin one. A sign of a symbol font counts as the letters of the
    /// run around it.
    fn line_of(&self, run: &BodyRun, slot: FontSlot, em_line: Option<f64>) -> (f64, f64) {
        let of = |family: &str| self.face(run, family).map(|face| font_metrics(face, run.line_pt));
        let own = run.family_of(slot);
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
    let ruler = Ruler::new(fonts);
    let (x, y, w, h) = room.frame;
    let mut laid = Vec::with_capacity(paragraphs.len());
    let mut at = y;
    for (n, of) in paragraphs.iter().enumerate() {
        if at >= room.foot {
            break;
        }
        let (is_first, is_last) = (n == 0, n + 1 == paragraphs.len());
        let mut fill = Fill::new(of, room, &ruler, at);
        fill.has_space_before = !is_first || room.keeps_outer;
        let (paragraph, foot, full) = fill.lines();
        laid.push(paragraph);
        at = foot + if is_last && !room.keeps_outer { 0.0 } else { of.after.of(full) };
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
            line.top += down;
            line.baseline += down;
            for piece in &mut line.pieces {
                piece.x0 += right;
                piece.x1 += right;
                piece.solid += right;
            }
        }
    }
    Laid { paragraphs: laid, covered: (near + right, y + down, far - near, at - y) }
}

/// Fills the lines of a paragraph, from its first word to its last.
struct Fill<'p, 'r, 'f> {
    of: &'p BodyParagraph,
    room: &'r Room,
    ruler: &'r Ruler<'f>,
    wraps: bool,
    has_space_before: bool,
    /// Where the next line begins, and how high the last one is before `a:lnSpc`.
    at: f64,
    full: f64,
    /// How far from the left of the box the lines after the first one begin, and where the next
    /// letter goes.
    rest: f64,
    pen: f64,
    pieces: Vec<Piece>,
    laid: LaidParagraph<'p>,
}

/// Whether `c` is a blank that a line can end with.
fn is_blank(c: char) -> bool {
    c.is_whitespace() && !matches!(c, '\u{a0}' | '\u{202f}')
}

/// Room that a word may lack, px: widths are sums of many parts.
const SLACK: f64 = 0.01;

impl<'p, 'r, 'f> Fill<'p, 'r, 'f> {
    fn new(of: &'p BodyParagraph, room: &'r Room, ruler: &'r Ruler<'f>, at: f64) -> Self {
        let wide = room.frame.2;
        let wraps = room.wrap == WrapMode::Square && wide > 0.0;
        // A line has some room, however far in it is to begin.
        let inside = |x: f64| if wraps { x.clamp(0.0, wide) } else { x.max(0.0) };
        let (first, rest) = (inside(of.indent_first_px), inside(of.indent_rest_px));
        // A bullet stands where the line would begin, and the text at the further of the two
        // (measured in PowerPoint). Guessed: one that does not end before that pushes it on.
        let (first, bullet) = match &of.bullet {
            Some(bullet) => (first.max(rest).max(first.min(rest) + ruler.width(&bullet.run)), first.min(rest)),
            None => (first, first),
        };
        // The way from the bullet to the text, until the first line has its place.
        let laid = LaidParagraph { of, bullet_x: bullet - first, lines: Vec::new() };
        Fill { of, room, ruler, wraps, has_space_before: false, at, full: 0.0, rest, pen: first, pieces: Vec::new(), laid }
    }

    /// The paragraph in lines, where it ends, and how high its last line is before `a:lnSpc`.
    fn lines(mut self) -> (LaidParagraph<'p>, f64, f64) {
        let text = self.of.text();
        // Where a line may end (UAX #14), and the ends of the lines that [`BREAK`] makes.
        // No other letter ends one.
        let mut may_end = self.wraps.then(|| linebreaks(&text).map(|(at, _)| at)).into_iter().flatten().peekable();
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
                        self.pieces.push(Piece { run: n, bytes: from..to, slot: FontSlot::Ascii, x0: self.pen, x1: self.pen, solid: self.pen });
                        self.end_line(true);
                        ink_end = last_letter(to);
                    }
                    from = to;
                } else {
                    while may_end.next_if(|&end| end <= from).is_some() {}
                    let end = may_end.peek().copied().unwrap_or(run_end).min(run_end);
                    let look = run.look(c);
                    let other = letters.find(|&(at, c)| from + at >= end || matches!(c, '\t' | BREAK) || run.look(c) != look);
                    let to = other.map_or(end, |(at, _)| from + at);
                    let shown = self.ruler.show(run, &text[from..to]);
                    // As far from the pen as it is in the piece.
                    let solid = shown.x_at(text[from..to].trim_end_matches(is_blank).len());
                    word.push(Piece { run: n, bytes: from..to, slot: slot_of(c), x0: 0.0, x1: shown.width(), solid });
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
                self.pieces.push(Piece { run: n, bytes: from..from, slot: FontSlot::Ascii, x0: self.pen, x1: self.pen, solid: self.pen });
            }
        }
        self.put(&mut word);
        if !self.pieces.is_empty() {
            self.end_line(true);
        }
        (self.laid, self.at, self.full)
    }

    /// Put `word` in the line, or in the next one if it has no room for its letters. The blanks
    /// at its end need none.
    fn put(&mut self, word: &mut Vec<Piece>) {
        let last = word.iter().rposition(|piece| piece.solid > 0.0);
        let solid = last.map_or(0.0, |last| word[..last].iter().map(|piece| piece.x1).sum::<f64>() + word[last].solid);
        if self.wraps && solid > 0.0 && !self.pieces.is_empty() && self.pen + solid > self.room.frame.2 + SLACK {
            self.end_line(false);
        }
        for mut piece in word.drain(..) {
            let wide = piece.x1;
            (piece.x0, piece.x1, piece.solid) = (self.pen, self.pen + wide, self.pen + piece.solid);
            self.pen += wide;
            self.pieces.push(piece);
        }
    }

    /// Put a tab: up to the next stop of the paragraph, then to where the text of its other
    /// lines begins, then to the next of the stops that all paragraphs have. They are counted
    /// from the left of the box (`a:tab@pos`, §21.1.2.2.13, and `pPr@defTabSz`, §21.1.2.2.7).
    ///
    /// Guessed: where that is past the end of the line, the tab goes to the next one if
    /// letters follow it.
    fn put_tab(&mut self, run: usize, at: usize, letters_follow: bool) {
        let (of, rest) = (self.of, self.rest);
        // A stop that the pen has reached is behind it.
        let next = |pen: f64| {
            let own = of.tabs.iter().copied().chain([rest]).filter(|stop| *stop > pen + 0.5);
            own.reduce(f64::min).unwrap_or_else(|| ((pen + 0.5) / of.tab_every).floor() * of.tab_every + of.tab_every)
        };
        let mut stop = next(self.pen);
        if self.wraps && letters_follow && !self.pieces.is_empty() && stop > self.room.frame.2 + SLACK {
            self.end_line(false);
            stop = next(self.pen);
        }
        self.pieces.push(Piece { run, bytes: at..at + 1, slot: FontSlot::Ascii, x0: self.pen, x1: stop, solid: stop });
        self.pen = stop;
    }

    /// The line is full, or `is_last` of those that belong together.
    fn end_line(&mut self, is_last: bool) {
        let (x, _, wide, _) = self.room.frame;
        let mut pieces = std::mem::take(&mut self.pieces);
        // The blanks at the end of a line that goes on hang out of it, and do not count.
        // Guessed: at the end of a paragraph they do.
        let hangs = if is_last { pieces.len() } else { pieces.iter().rposition(|piece| piece.solid > piece.x0).unwrap_or(0) };
        let end = pieces.get(hangs).map_or(self.pen, |piece| piece.solid);
        for (n, piece) in pieces.iter_mut().enumerate() {
            if n < hangs {
                piece.solid = piece.x1;
            } else {
                piece.x1 = piece.x1.min(wide.max(piece.solid));
            }
        }
        let right = x + match self.of.align {
            ParaAlign::Center => (wide - end) / 2.0,
            ParaAlign::Right => wide - end,
            ParaAlign::Left | ParaAlign::Justify => 0.0,
        };
        for piece in &mut pieces {
            piece.x0 += right;
            piece.x1 += right;
            piece.solid += right;
        }

        // A break has the size of the letters before it, and counts where there are none.
        let is_end = |piece: &Piece| piece.bytes.is_empty() || self.of.runs[piece.run].text.starts_with(BREAK);
        let has_letters = !pieces.iter().all(is_end);
        let (mut ascent, mut full) = (0.0_f64, 0.0_f64);
        let mut before = None;
        for piece in pieces.iter().filter(|piece| !(has_letters && is_end(piece))) {
            let kind = Some((piece.run, piece.slot));
            if kind != before {
                let (a, h) = self.ruler.line_of(&self.of.runs[piece.run], piece.slot, self.room.em_line);
                (ascent, full, before) = (ascent.max(a), full.max(h), kind);
            }
        }
        if self.laid.lines.is_empty() {
            self.laid.bullet_x += pieces.first().map_or(0.0, |piece| piece.x0);
            if self.has_space_before {
                self.at += self.of.before.of(full);
            }
        }
        // The letters keep their place in a line that is higher or lower than they are, as
        // measured in PowerPoint below 100 %. Guessed above it, and for an exact height.
        let height = self.of.line.of(full);
        let ascent = if full > 0.0 { ascent * height / full } else { 0.0 };
        self.laid.lines.push(LaidLine { top: self.at, height, baseline: self.at + ascent, pieces });
        self.at += height;
        self.full = full;
        self.pen = self.rest;
    }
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
        Stops { of, text: of.of.text(), ruler: Ruler::new(fonts), last: None }
    }

    fn shown(&mut self, piece: &Piece) -> &Shown {
        if self.last.as_ref().is_none_or(|(at, _)| *at != piece.bytes.start) {
            let shown = self.ruler.show(&self.of.of.runs[piece.run], &self.text[piece.bytes.clone()]);
            self.last = Some((piece.bytes.start, shown));
        }
        &self.last.as_ref().expect("the last piece").1
    }

    /// Where the letter at `byte`, which is in `line` or at its end, begins.
    fn x_at(&mut self, line: &LaidLine, byte: usize) -> f64 {
        let n = line.pieces.partition_point(|piece| piece.bytes.end <= byte);
        let Some(piece) = line.pieces.get(n) else { return line.ends().1 };
        if byte <= piece.bytes.start {
            return piece.x0;
        }
        (piece.x0 + self.shown(piece).x_at(byte - piece.bytes.start)).min(piece.x1)
    }

    /// The boxes of the letters `bytes`, one in each line.
    fn boxes(&mut self, bytes: &Range<usize>) -> Vec<Xywh> {
        let first = self.of.lines.partition_point(|line| line.bytes().end <= bytes.start);
        let lines = self.of.lines[first..].iter().take_while(|line| line.bytes().start < bytes.end);
        let boxes = lines.map(|line| {
            let own = line.bytes();
            line.band((self.x_at(line, bytes.start.max(own.start)), self.x_at(line, bytes.end.min(own.end))))
        });
        boxes.filter(|found| found.2 > 0.0).collect()
    }
}

impl Laid<'_> {
    /// The paragraph and the byte in it of the letter that begins nearest to a point: in the
    /// line that is there, or in the nearest one above or below.
    pub(crate) fn byte_at(&self, (x, y): (f64, f64), fonts: &FontCache) -> (usize, usize) {
        let away = |line: &LaidLine| (line.top - y).max(y - (line.top + line.height)).max(0.0);
        let lines = self.paragraphs.iter().enumerate().flat_map(|(n, p)| p.lines.iter().map(move |line| (n, line)));
        // The line that begins where the one above ends has the point between them.
        let Some((n, line)) = lines.reduce(|a, b| if away(b.1) <= away(a.1) { b } else { a }) else { return (0, 0) };
        let Some(piece) = line.pieces.iter().find(|piece| x < piece.x1) else {
            // The end of a line is before what ends it.
            let last = line.pieces.last().filter(|piece| self.paragraphs[n].of.runs[piece.run].text.starts_with(BREAK));
            return (n, last.map_or(line.bytes().end, |piece| piece.bytes.start));
        };
        let mut stops = Stops::new(&self.paragraphs[n], fonts);
        let nearest = if stops.text[piece.bytes.clone()].starts_with('\t') {
            if x - piece.x0 < piece.x1 - x { 0 } else { 1 }
        } else {
            let away = |stop: &(usize, usize, f64)| (piece.x0 + stop.2 - x).abs();
            stops.shown(piece).stops.iter().reduce(|a, b| if away(b) < away(a) { b } else { a }).map_or(0, |stop| stop.0)
        };
        (n, piece.bytes.start + nearest)
    }

    /// The boxes of the letters `bytes` of the paragraph `n`, one in each line.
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
    /// another one. They are counted through all shapes and then through all cells, as
    /// `search_pml_slide` does.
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
    lines: Vec<Line>,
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

/// `text`, or the one in `before` if it is the same.
fn shared(text: &str, before: Option<&Rc<str>>) -> Rc<str> {
    before.filter(|before| ***before == *text).cloned().unwrap_or_else(|| text.into())
}

impl Letters {
    pub(crate) fn of(laid: &Laid, fonts: &FontCache) -> Self {
        let ruler = Ruler::new(fonts);
        let mut letters = Letters::default();
        for LaidParagraph { of, bullet_x, lines } in &laid.paragraphs {
            if let (Some(bullet), Some(line)) = (&of.bullet, lines.first()) {
                let mut x = *bullet_x;
                for piece in pieces_of(&bullet.run) {
                    x += letters.add(&bullet.run, piece, (x, line.baseline), &ruler);
                }
            }
            let text = of.text();
            for line in lines {
                for piece in &line.pieces {
                    let (run, own) = (&of.runs[piece.run], &text[piece.bytes.clone()]);
                    letters.add(run, own, (piece.x0, line.baseline), &ruler);
                    letters.add_lines(run, piece, line.baseline);
                }
            }
        }
        letters
    }

    /// Add `text`, which `run` has in one face, from `x` on. Gives how wide it is.
    fn add(&mut self, run: &BodyRun, text: &str, (x, baseline): (f64, f64), ruler: &Ruler) -> f64 {
        let Some(first) = text.chars().next().filter(|_| !text.trim().is_empty()) else { return 0.0 };
        let (family, font_pt) = run.look(first);
        let font = shared(&css_font(run.italic, run.bold, font_pt, family), self.words.last().map(|word| &word.font));
        let color = shared(&run.color, self.words.last().map(|word| &word.color));
        let baseline = baseline - run.rise;
        let mut word = |x, text: &str| self.words.push(Word { font: font.clone(), color: color.clone(), x, baseline, text: text.to_string() });
        let shown = ruler.show(run, text);
        if spacing_of(run, text) == 0.0 {
            word(x, &shown.text);
            return shown.width();
        }
        // Each letter by itself, with the marks on it.
        let mut from = 0;
        for (n, c) in text.chars().enumerate().skip(1).chain([(shown.stops.len() - 1, ' ')]) {
            if n + 1 < shown.stops.len() && is_mark(c) {
                continue;
            }
            let ((_, begin, left), (_, end, _)) = (shown.stops[from], shown.stops[n]);
            if !shown.text[begin..end].trim().is_empty() {
                word(x + left, &shown.text[begin..end]);
            }
            from = n;
        }
        shown.width()
    }

    /// Add the lines under and through `piece` (`rPr@u` and `@strike`, §21.1.2.3.9).
    fn add_lines(&mut self, run: &BodyRun, piece: &Piece, baseline: f64) {
        let wide = piece.solid - piece.x0;
        if wide <= 0.0 {
            return;
        }
        let under = (0..run.lines_under).map(|n| pt_to_px(run.line_pt) * UNDERLINE_DROP + f64::from(n) * SECOND_LINE_PX);
        let through = (0..run.lines_through).map(|n| f64::from(n) * SECOND_LINE_PX - pt_to_px(run.font_pt) * STRIKE_RISE - run.rise);
        for drop in under.chain(through) {
            let line = Line { color: shared(&run.color, self.words.last().map(|word| &word.color)), x: piece.x0, y: baseline + drop, w: wide };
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
        let mut before: Option<&Word> = None;
        for word in &self.words {
            if before.is_none_or(|before| before.font != word.font) {
                p.set_font(&word.font);
            }
            if before.is_none_or(|before| before.color != word.color) {
                p.set_fill_style_str(&word.color);
            }
            p.fill_text(&word.text, left + word.x, top + word.baseline)?;
            before = Some(word);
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
