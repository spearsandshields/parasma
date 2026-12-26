//! The text of a shape on a sheet (`xdr:txBody`, §20.5.2.34): what the file says, and
//! the same laid in the shape, ready to be painted. `engine::text_body` does the reading
//! and the lines.

use std::borrow::Cow;
use std::rc::Rc;

use ooxml_dml::types::{
    CTTextBodyProperties, EGTextRun, STTextHorzOverflowType, STTextVertOverflowType, ShapeStyle, TextBody,
};
use ooxml_sml::types::UnderlineStyle;
use ooxml_xml::RawXmlElement;
use quick_xml::escape::escape;
use wasm_bindgen::JsValue;

use crate::engine::fonts::FontCache;
use crate::engine::geom::Insets;
use crate::engine::paint::Painter;
use crate::engine::numfmt::MAX_CELL_CHARS;
use crate::engine::raw_xml::{child, first_chars};
use crate::engine::text_body::{
    self, read_paragraphs, BodyParagraph, BodyRules, BodyTheme, Flow, TextStyleChain, ThemeFontScheme, VAnchor,
};
use crate::engine::text_lines::{lay, paint_found, Letters, Room};
use crate::engine::transform::{Transform, Xywh};
use crate::engine::typed_xml::{parse_as, read_first};
use crate::engine::units::EMU_PER_PX;
use crate::SearchOpts;

use super::format::CellFont;

/// The most letters that a text has, as many as a cell. Declared: those after them are
/// left out.
pub(crate) const MAX_LETTERS: usize = MAX_CELL_CHARS;

/// How a text on a sheet is read. One that names no size has 11 points, as seen in Excel.
/// Declared: one that is to shrink to its box does not, and a field with the number of a slide
/// shows what it had when the file was saved.
const RULES: BodyRules = BodyRules { default_pt: 11.0, shows_links: false, scale: None, tighter: 0.0, number: None };

/// The theme part `xml` as the texts of a workbook use it. A workbook has no colour
/// mapping of its own, so that the names of text and background are the first four slots.
pub(crate) fn text_theme(xml: &str) -> BodyTheme {
    let mapped = [("tx1", "dk1"), ("bg1", "lt1"), ("tx2", "dk2"), ("bg2", "lt2")];
    BodyTheme {
        scheme: crate::engine::fonts::theme_colors(xml),
        clrmap: mapped.map(|(name, slot)| (name.to_string(), slot.to_string())).into(),
        fonts: ThemeFontScheme::read(xml),
    }
}

/// A text as the file has it.
///
/// Deviation, declared: in a shape that is linked to a cell (`xdr:sp@textlink`,
/// §20.5.2.29) it is the text of the cell when the file was saved. As seen in Excel, it
/// reads the cell again as it opens the file. The two differ only if a program wrote one
/// without the other.
#[derive(Debug)]
pub(crate) struct ShapeText {
    body: TextBody,
    /// How many it has, each line and paragraph after the first counting for one.
    pub(crate) letters: usize,
}

/// A part of a text in one font, of a note or of the caption of a control.
pub(crate) struct Piece<'a> {
    pub(crate) text: Cow<'a, str>,
    pub(crate) face: Cow<'a, str>,
    pub(crate) size_pt: f64,
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    pub(crate) underline: bool,
    pub(crate) strike: bool,
    /// `#RRGGBB`, that of a text in the theme if there is none.
    pub(crate) color: Option<Cow<'a, str>>,
}

impl<'a> Piece<'a> {
    pub(crate) fn of(text: &'a str, font: &'a CellFont) -> Self {
        Piece {
            text: text.into(),
            face: (&*font.face.family).into(),
            size_pt: font.face.size_pt,
            bold: font.bold,
            italic: font.italic,
            underline: font.underline != UnderlineStyle::None,
            strike: font.strikethrough,
            color: Some((&*font.color).into()),
        }
    }
}

/// How a text of [`Piece`]s is held in its shape, which cuts off what it has no room for.
pub(crate) struct Held {
    /// `a:pPr@algn` (§21.1.2.2.7) and `a:bodyPr@anchor` (§21.1.2.1.1).
    pub(crate) across: &'static str,
    pub(crate) down: &'static str,
    pub(crate) insets: Insets,
    /// Whether a line that is too long goes on in the next one (`a:bodyPr@wrap`).
    pub(crate) wraps: bool,
}

impl ShapeText {
    /// `pieces` as the text of a shape.
    ///
    /// It is written as the text of a shape and read like one, so that there is one way to lay a
    /// text in a shape, to look for words in it and to limit it.
    pub(crate) fn of(pieces: &[Piece], &Held { across, down, insets: Insets { left, top, right, bottom }, wraps }: &Held) -> Option<Self> {
        let [left, top, right, bottom] = [left, top, right, bottom].map(|px| (px * EMU_PER_PX).round());
        let wrap = if wraps { "square" } else { "none" };
        let paragraph = format!(r#"<a:p><a:pPr algn="{across}"/>"#);
        let mut xml = format!(r#"<txBody><a:bodyPr anchor="{down}" wrap="{wrap}" lIns="{left}" tIns="{top}" rIns="{right}" bIns="{bottom}" vertOverflow="clip" horzOverflow="clip"/>{paragraph}"#);
        let mut left = MAX_LETTERS;
        for Piece { text, face, size_pt, bold, italic, underline, strike, color } in pieces {
            let [bold, italic] = [bold, italic].map(|&on| u8::from(on));
            let (line, through) = (if *underline { "sng" } else { "none" }, if *strike { "sngStrike" } else { "noStrike" });
            let size = (size_pt * 100.0).round();
            let color = color.iter().map(|color| format!(r#"<a:solidFill><a:srgbClr val="{}"/></a:solidFill>"#, escape(&color[1..])));
            let format = format!(r#"sz="{size}" b="{bold}" i="{italic}" u="{line}" strike="{through}">{}<a:latin typeface="{}"/>"#, color.collect::<String>(), escape(&**face));
            let text = first_chars(text, left);
            left -= text.chars().count();
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    xml += &format!(r#"<a:endParaRPr {format}</a:endParaRPr></a:p>{paragraph}"#);
                }
                if !line.is_empty() {
                    xml += &format!("<a:r><a:rPr {format}</a:rPr><a:t>{}</a:t></a:r>", escape(line));
                }
            }
        }
        xml += "</a:p></txBody>";
        ShapeText::of_body(read_first(xml.as_bytes())?, &|_| None)
    }

    /// The text of `shape`, `None` if there is nothing to be seen of it. `link` has the link
    /// that a relationship id leads to.
    pub(crate) fn read(shape: &RawXmlElement, link: &dyn Fn(&str) -> Option<Rc<str>>) -> Option<Self> {
        ShapeText::of_body(parse_as(child(shape, "txBody")?)?, link)
    }

    fn of_body(mut body: TextBody, link: &dyn Fn(&str) -> Option<Rc<str>>) -> Option<Self> {
        // The first paragraph does not begin after another.
        let mut left = MAX_LETTERS + 1;
        let mut blank = true;
        body.p.retain_mut(|p| {
            let is_kept = left > 0;
            left = left.saturating_sub(1);
            p.text_run.retain_mut(|run| {
                let text = match run {
                    EGTextRun::R(run) => &mut run.t,
                    EGTextRun::Fld(field) => field.t.get_or_insert_default(),
                    EGTextRun::Br(_) => {
                        let is_kept = left > 0;
                        left = left.saturating_sub(1);
                        return is_kept;
                    }
                };
                text.truncate(first_chars(text, left).len());
                left -= text.chars().count();
                blank &= text.trim().is_empty();
                !text.is_empty()
            });
            is_kept
        });
        if blank {
            return None;
        }
        text_body::settle_links(&mut body.p, &|click| link(click.id.as_deref()?));
        Some(ShapeText { body, letters: MAX_LETTERS - left })
    }

    /// What it has where its runs say nothing: its own list style, then the font and the
    /// colour that the style of its shape names (`a:fontRef`, §20.1.4.1.17), and without
    /// one the minor font of the theme and `tx1`.
    ///
    /// The minor font was seen in Excel where nothing names one, and it is not that of
    /// the Normal style.
    fn chain(&self, style: Option<&ShapeStyle>) -> TextStyleChain<'_> {
        let own = self.body.lst_style.as_deref().map(Cow::Borrowed);
        TextStyleChain { layers: own.into_iter().chain(style.map(|style| Cow::Owned(text_body::named_by(&style.font_ref)))).collect() }
    }

    /// Hands `add` the name of each face that its letters ask for.
    pub(crate) fn faces(&self, style: Option<&ShapeStyle>, theme: &BodyTheme, add: impl FnMut(String)) {
        text_body::faces_of(&self.body.p, &RULES, &self.chain(style), theme, add);
    }

    /// Whether one of its paragraphs has `needle`. A line break is no space, as it is
    /// none in a cell.
    pub(crate) fn has(&self, needle: &str, opts: SearchOpts) -> bool {
        self.body.p.iter().any(|p| {
            let text: String = RULES.runs(p).into_iter().map(|(_, text)| text).collect();
            crate::find_matches_any(&text, needle, opts)
        })
    }

    /// The boxes of the words that hold `needle` when the text is laid as in
    /// [`Self::lay`], px from the corner of the frame, before the text turns.
    pub(crate) fn find(&self, style: Option<&ShapeStyle>, theme: &BodyTheme, shape: &Holder, fonts: &FontCache, (needle, opts): (&str, SearchOpts)) -> Vec<Xywh> {
        let (paragraphs, at) = (self.paragraphs(style, theme, fonts), TextBox::of(&self.body.body_pr, shape));
        let laid = lay(&paragraphs, &self.room(&at, false), fonts);
        laid.paragraphs.iter().flat_map(|p| p.find(needle, opts, fonts)).flatten().collect()
    }

    /// Lay it in `shape`.
    pub(crate) fn lay(&self, style: Option<&ShapeStyle>, theme: &BodyTheme, shape: &Holder, fonts: &FontCache) -> LaidText {
        let (paragraphs, at) = (self.paragraphs(style, theme, fonts), TextBox::of(&self.body.body_pr, shape));
        let laid = lay(&paragraphs, &self.room(&at, true), fonts);
        let covered = laid.covered;
        let frame = (0.0, 0.0, shape.size.0, shape.size.1);
        LaidText {
            letters: Letters::of(&laid, fonts),
            links: laid.links(),
            turn: at.turn,
            cut: at.cut(covered),
            reach: past(at.turn.bounds_in(frame, covered), shape.turn.bounds(frame)),
            covered,
            line: laid.paragraphs.iter().flat_map(|p| &p.lines).next().map_or(0.0, |line| line.height),
        }
    }

    fn paragraphs(&self, style: Option<&ShapeStyle>, theme: &BodyTheme, fonts: &FontCache) -> Vec<BodyParagraph> {
        read_paragraphs(&self.body.p, &RULES, &self.chain(style), theme, fonts)
    }

    /// Where its lines go in the box `at`. If `ends`, lines that are cut off below are left
    /// out where the rest does not stand elsewhere for them.
    ///
    /// As seen in Excel, a line is as high as its face is, and a text that is higher than its
    /// box runs over its foot, over both of its ends or over its top, by where it is held
    /// (`bodyPr@anchor`).
    fn room(&self, at: &TextBox, ends: bool) -> Room {
        let body = &*self.body.body_pr;
        let anchor = text_body::text_anchor(body.anchor);
        let is_centred = body.anchor_ctr.unwrap_or(false);
        let flow = Flow::of(body);
        let ends = ends && at.cuts.1 && !is_centred && !flow.is_upwards && matches!(anchor, VAnchor::Top);
        Room {
            frame: at.inner,
            anchor,
            is_centred,
            wrap: text_body::text_wrap(body),
            em_line: None,
            keeps_outer: body.spc_first_last_para.unwrap_or(false),
            keeps_top: false,
            foot: if ends { at.outer.1 + at.outer.3 } else { f64::INFINITY },
            flow,
        }
    }
}

/// The shape that a text stands in.
pub(crate) struct Holder {
    pub(crate) size: (f64, f64),
    pub(crate) turn: Transform,
    /// How far in from each side of its frame its outline has room for the text
    /// ([`ShapePaint::text`]).
    ///
    /// [`ShapePaint::text`]: crate::engine::shape::ShapePaint::text
    pub(crate) room: Insets,
}

/// Where a text is laid, px from the corner of the frame of its shape, before it turns
/// about the middle of the frame.
struct TextBox {
    /// The text rectangle of the outline, and what the insets leave of it.
    outer: Xywh,
    inner: Xywh,
    turn: Transform,
    /// Whether a text that is too wide or too high is cut at `outer`.
    cuts: (bool, bool),
}

impl TextBox {
    /// The box in `shape`.
    ///
    /// - An outline that is no rectangle has a smaller one inside it for its text, which
    ///   its definition names (`a:rect`, §20.1.9.22), as seen in Excel. Not seen: that the
    ///   text is cut at it.
    /// - Vertical text (`bodyPr@vert`) is laid in the box stood on its end. Its insets are
    ///   those of the shape, as seen in Excel.
    /// - Upright text (`bodyPr@upright`) stands, whatever its shape does. As seen in Excel
    ///   for a quarter turn, its box is then the one that the shape takes on the sheet.
    ///   Declared, and not seen: at other angles it is that of the nearest quarter.
    /// - A flipped shape does not mirror it ([`Transform::text`]).
    /// - A box that is to fit its text (`a:spAutoFit`) is as large as in the file, as seen
    ///   in Excel.
    ///
    /// Deviations, declared:
    /// - Text that is to shrink to its box (`a:normAutofit`) does not.
    /// - A text that ends in an ellipsis where it is cut (`@vertOverflow`) has none.
    fn of(body: &CTTextBodyProperties, &Holder { size, turn: shape_turn, room }: &Holder) -> Self {
        let upright = body.upright.unwrap_or(false);
        let on_end = upright && shape_turn.on_end();
        let (w, h) = if on_end { (size.1, size.0) } else { size };
        let turn = shape_turn.text(body.rot.map(i64::from), upright);
        let frame = (0.0, 0.0, size.0, size.1);
        let room = room.for_text(&shape_turn.matrix(frame), &turn.matrix(frame), on_end);
        let cuts_x = body.horz_overflow == Some(STTextHorzOverflowType::Clip);
        let cuts_y = matches!(body.vert_overflow, Some(STTextVertOverflowType::Clip | STTextVertOverflowType::Ellipsis));
        // As one reads it: its size, what is around it and where it is cut.
        let (quarter, stood) = text_body::text_quarter(body).unwrap_or((0, |i| i));
        let ((w, h), cuts) = if quarter == 0 { ((w, h), (cuts_x, cuts_y)) } else { ((h, w), (cuts_y, cuts_x)) };
        let inside = |(x, y, w, h): Xywh, i: Insets| (x + i.left, y + i.top, w - i.left - i.right, h - i.top - i.bottom);
        let frame = ((size.0 - w) / 2.0, (size.1 - h) / 2.0, w, h);
        let insets = stood(text_body::text_insets(body));
        TextBox {
            outer: inside(frame, stood(room)),
            inner: inside(frame, insets.inside(stood(room), w)),
            turn: Transform::of(Some(turn.angle() + quarter), false, false),
            cuts,
        }
    }

    /// What a text that covers `covered` is cut to, `None` if nothing of it is cut off.
    fn cut(&self, covered: Xywh) -> Option<Xywh> {
        // Room for what letters draw past their own box where nothing cuts them.
        const FREE: f64 = 100.0;
        let side = |cuts: bool, (from, len): (f64, f64), (text, text_len): (f64, f64)| {
            let sticks_out = text < from || text + text_len > from + len;
            let free = (from.min(text) - FREE, (from + len).max(text + text_len) + FREE);
            if cuts { (from, from + len, sticks_out) } else { (free.0, free.1, false) }
        };
        let ((x, y, w, h), (cx, cy, cw, ch)) = (self.outer, covered);
        let (x0, x1, over_x) = side(self.cuts.0, (x, w), (cx, cw));
        let (y0, y1, over_y) = side(self.cuts.1, (y, h), (cy, ch));
        (over_x || over_y).then_some((x0, y0, x1 - x0, y1 - y0))
    }
}

/// How far `inner` reaches past `outer`, on the side where it does most.
fn past(inner: Xywh, outer: Xywh) -> f64 {
    let ends = |(x, y, w, h): Xywh| (x, y, x + w, y + h);
    let ((x0, y0, x1, y1), (left, top, right, bottom)) = (ends(inner), ends(outer));
    [left - x0, top - y0, x1 - right, y1 - bottom].into_iter().fold(0.0, f64::max)
}

/// A text laid in its shape, px from the corner of the frame.
#[derive(Debug)]
pub(crate) struct LaidText {
    letters: Letters,
    /// The boxes of the words that are a link.
    links: Vec<(Xywh, Rc<str>)>,
    /// How it turns about the middle of the frame.
    turn: Transform,
    /// What it is cut to, before it turns.
    cut: Option<Xywh>,
    /// How far it reaches past the box that its shape takes on the sheet.
    pub(crate) reach: f64,
    /// What its lines cover, px from the corner of the frame, and how high the first one is that
    /// has a letter.
    pub(crate) covered: Xywh,
    pub(crate) line: f64,
}

impl LaidText {
    /// Paint it in the shape whose frame is `frame`.
    pub(crate) fn paint(&self, p: &dyn Painter, frame: Xywh) -> Result<(), JsValue> {
        self.inside(p, frame, || self.letters.paint(p, (frame.0, frame.1)))
    }

    /// Lay the colour of found words over those in `found` ([`ShapeText::find`]).
    pub(crate) fn paint_found(&self, p: &dyn Painter, frame: Xywh, found: &[Xywh], (fill, alpha): (&str, f64)) -> Result<(), JsValue> {
        self.inside(p, frame, || {
            for &(x, y, w, h) in found {
                paint_found(p, (frame.0 + x, frame.1 + y, w, h), fill, alpha);
            }
            Ok(())
        })
    }

    /// The upright box that `found`, one of [`ShapeText::find`], covers on the sheet.
    pub(crate) fn box_of(&self, frame: Xywh, (x, y, w, h): Xywh) -> Xywh {
        self.turn.bounds_in(frame, (frame.0 + x, frame.1 + y, w, h))
    }

    /// The link of the words at the point (`x`, `y`) of the sheet.
    pub(crate) fn link_at(&self, frame: Xywh, (x, y): (f64, f64)) -> Option<Rc<str>> {
        let (x, y) = self.turn.matrix(frame).inverse().apply(x, y);
        let has = |(left, top, w, h): Xywh| {
            let (left, top) = (frame.0 + left, frame.1 + top);
            x >= left && x < left + w && y >= top && y < top + h
        };
        let is_cut_off = self.cut.is_some_and(|cut| !has(cut));
        self.links.iter().filter(|_| !is_cut_off).find(|(words, _)| has(*words)).map(|(_, link)| link.clone())
    }

    /// Run `draw`, which paints in the shape as if the text did not turn, with its turn and
    /// cut as it is.
    fn inside(&self, p: &dyn Painter, frame: Xywh, draw: impl FnOnce() -> Result<(), JsValue>) -> Result<(), JsValue> {
        self.turn.paint(p, frame, || {
            let Some((x, y, w, h)) = self.cut else { return draw() };
            p.save();
            p.begin_path();
            p.rect(frame.0 + x, frame.1 + y, w, h);
            p.clip();
            let painted = draw();
            p.restore();
            painted
        })
    }
}
