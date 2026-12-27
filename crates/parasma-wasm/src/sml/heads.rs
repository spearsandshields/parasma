//! The headers and footers of a sheet (§18.3.1.46): texts with codes in them, and the pictures that
//! the code `&G` asks for. Each picture is a shape of the VML drawing that `legacyDrawingHF` names
//! (Part 4 §15.4.1.2). On paper it lies below all that the page has, as the standard says ("as
//! background"): so a workbook makes a watermark. The texts lie above all.
//!
//! Declared:
//! - A date and a time are those at which the workbook was opened, as for `TODAY` in a cell. A
//!   viewer prints at no time, and the one of the last printing is not in the file. They look as
//!   in cells with the formats 14 and 18.
//! - The path of the file (`&Z`) shows nothing, as a browser is not told it, and neither does its
//!   name (`&F`) if the app does not say it.
//! - Superscript, subscript, shadow and outline (`&X`, `&Y`, `&H`, `&O`) do not show, and a double
//!   line below a text is a single one.
//! - Of a font type only the words of the standard count: regular, bold and italic. Others, in the
//!   language of the program, are left out, as the standard asks for.
//! - The last three digits of a theme colour (`&K04-024`) are its tint in percent. The standard has
//!   no unit for them.
//! - The text has the font of the Normal style where it names none.
//! - Each section is as wide as the header, so that long ones run over each other, and a line that
//!   is longer goes on below.
//! - A picture is where it would be without any text beside or above it.
//! - The standard has no names for the shapes. Those here are the ones that Excel gives: `LH` is
//!   the one at the left of the header and `CF` the one in the middle of the footer. Those for
//!   the first page and for even pages have `FIRST` and `EVEN` behind that.
//! - The pages of each sheet count from 1, or from `pageSetup@firstPageNumber`.

use std::rc::Rc;

use ooxml_sml::types::{Color, UnderlineStyle, Worksheet};
use ooxml_xml::RawXmlElement;
use wasm_bindgen::JsValue;

use super::format::CellFont;
use super::model::MAX_NAME;
use super::page_setup::{OnPaper, PER_INCH};
use super::reads::Book;
use super::runs::RunFonts;
use super::shape_text::{Held, Holder, Piece, ShapeText};
use super::text;
use crate::engine::fonts::FontCache;
use crate::engine::images::{draw_picture, PictureStyle};
use crate::engine::numfmt::{text_of, NumberFormat, RawValue};
use crate::engine::paint::Painter;
use crate::engine::raw_xml::{first_chars, raw_attr};
use crate::engine::text_body::BodyTheme;
use crate::engine::vml::{imagedata_rel_id, VmlKind, VmlShape, VmlShapeTypes};

/// How far a header is from the edge of the paper, in inches, if the sheet does not say it
/// (§18.3.1.62), and the farthest that it can be.
const DISTANCE: f64 = 0.3;
const FARTHEST: f64 = 100.0;

/// How far the headers of a sheet are from the sides of the paper that do not go by its margins
/// (`@alignWithMargins`), in inches. Declared: the standard says that they go by the edges, and not
/// how far from them. These are the margins of a new workbook.
const FROM_SIDE: f64 = 0.7;

/// The most letters that are read of a header, and that a section of it has on a page. Excel takes
/// 255.
const MOST_LETTERS: usize = 1_024;

/// What the names of the shapes for the pages end in: for the first one, the odd ones and the even
/// ones.
const ENDS: [&str; 3] = ["FIRST", "", "EVEN"];

/// The most shapes that there are for one sheet: three in each header and footer.
pub(super) const MOST_HEADS: usize = 6 * ENDS.len();

/// The headers and footers of a sheet.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Heads {
    /// Those of the first page, of the odd ones and of the even ones, and whether the first page
    /// has others than those with its number.
    of: [Vec<Head>; 3],
    is_first_other: bool,
    /// The number of the first page.
    first_number: i64,
    /// How far the header and the footer are from the edge of the paper, px.
    from_edge: [f64; 2],
    /// Whether they are between the margins, and as large as the cells are scaled.
    is_aligned: bool,
    is_scaled: bool,
}

/// One of the three sections of a header or a footer.
#[derive(Debug, Clone, PartialEq)]
struct Head {
    /// Whether it is at the left (0), in the middle (1) or at the right (2).
    across: usize,
    is_foot: bool,
    /// The name of the shape that is its picture.
    shape: String,
    parts: Vec<(Shows, Rc<CellFont>)>,
    picture: Option<Picture>,
}

/// What a part of a section shows.
#[derive(Debug, Clone, PartialEq)]
enum Shows {
    Text(String),
    /// The number of the page and this one.
    Page(i64),
    Pages,
    Date,
    Time,
    File,
    Sheet,
    Picture,
}

#[derive(Debug, Clone, PartialEq)]
struct Picture {
    key: String,
    style: Option<Box<PictureStyle>>,
    size: (f64, f64),
}

impl Default for Heads {
    fn default() -> Self {
        Heads { of: Default::default(), is_first_other: false, first_number: 1, from_edge: [DISTANCE * PER_INCH; 2], is_aligned: true, is_scaled: true }
    }
}

impl Heads {
    /// Those that the part of a sheet has.
    pub(super) fn read(sheet: &Worksheet, fonts: &RunFonts) -> Self {
        let (setup, margins, given) = (sheet.page_setup.as_deref(), sheet.page_margins.as_deref(), sheet.header_footer.as_deref());
        let is_set = |flag: Option<bool>, default: bool| flag.unwrap_or(default);
        let mut of: [Vec<Head>; 3] = Default::default();
        if let Some(given) = given {
            let odd = [&given.odd_header, &given.odd_footer];
            // An even page that has none of its own has the one of the odd pages (§18.3.1.39).
            let even = if is_set(given.different_odd_even, false) { [given.even_header.as_ref(), given.even_footer.as_ref()] } else { [None; 2] };
            for foot in 0..2 {
                let (odd, name) = (odd[foot].as_ref(), ["H", "F"][foot]);
                let of_first = ([&given.first_header, &given.first_footer][foot].as_ref(), ENDS[0]);
                let of_even = even[foot].map_or((odd, ENDS[1]), |even| (Some(even), ENDS[2]));
                for (heads, (text, end)) in of.iter_mut().zip([of_first, (odd, ENDS[1]), of_even]) {
                    let sections = text.map(|text| sections(text, fonts)).unwrap_or_default();
                    let heads_of = sections.into_iter().enumerate().filter(|(_, parts)| !parts.is_empty());
                    heads.extend(heads_of.map(|(across, parts)| {
                        let shape = format!("{}{name}{end}", ["L", "C", "R"][across]);
                        Head { across, is_foot: foot == 1, shape, parts, picture: None }
                    }));
                }
            }
        }
        let numbered = setup.filter(|setup| is_set(setup.use_first_page_number, false)).and_then(|setup| setup.first_page_number);
        let distance = |given: Option<f64>| given.filter(|inches| (0.0..=FARTHEST).contains(inches)).unwrap_or(DISTANCE) * PER_INCH;
        Heads {
            of,
            is_first_other: is_set(given.and_then(|given| given.different_first), false),
            first_number: numbered.map_or(1, i64::from),
            from_edge: [distance(margins.map(|margins| margins.header)), distance(margins.map(|margins| margins.footer))],
            is_aligned: is_set(given.and_then(|given| given.align_with_margins), true),
            is_scaled: is_set(given.and_then(|given| given.scale_with_doc), true),
        }
    }

    /// Takes the pictures that they ask for from `shapes`. `key` gives the key of the picture that
    /// a relationship leads to.
    pub(super) fn take_pictures(&mut self, shapes: &[RawXmlElement], types: &VmlShapeTypes, key: &mut dyn FnMut(&str) -> Option<String>) {
        for head in self.of.iter_mut().flatten().filter(|head| head.parts.iter().any(|(shows, _)| *shows == Shows::Picture)) {
            head.picture = shapes.iter().find(|shape| raw_attr(shape, "id") == Some(&head.shape)).and_then(|shape| {
                let look = VmlShape::read(shape, types);
                let VmlKind::Picture(image) = look.kind else { return None };
                let (Some(w), Some(h)) = look.style.size else { return None };
                let is_there = !look.style.hidden && w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite();
                let key = key(imagedata_rel_id(image).filter(|_| is_there)?)?;
                Some(Picture { key, style: look.picture_style(), size: (w, h) })
            });
        }
    }

    /// Those of the page at the place `page_no`, from 0 on, of `count` pages of the sheet with the
    /// name `sheet`.
    pub(super) fn on_page(self: &Rc<Self>, page_no: usize, count: usize, sheet: &str, book: &dyn Book) -> PageHeads {
        let number = self.first_number + page_no as i64;
        let pages = if page_no == 0 && self.is_first_other { 0 } else if number % 2 == 0 { 2 } else { 1 };
        let time = |code: &str| book.now().map_or(String::new(), |now| text_of(&RawValue::Number(now), &NumberFormat::parse(code)));
        let texts = self.of[pages].iter().map(|head| {
            let mut left = MOST_LETTERS;
            let shown = head.parts.iter().map(|(shows, font)| {
                let text = match shows {
                    Shows::Text(text) => text.clone(),
                    Shows::Page(more) => (number + more).to_string(),
                    Shows::Pages => count.to_string(),
                    Shows::Date => time("m/d/yyyy"),
                    Shows::Time => time("h:mm AM/PM"),
                    Shows::File => book.file_name().to_string(),
                    Shows::Sheet => sheet.to_string(),
                    Shows::Picture => String::new(),
                };
                let text = first_chars(&text, left).to_string();
                left -= text.chars().count();
                (text, font.clone())
            });
            shown.collect()
        });
        PageHeads { texts: texts.collect(), heads: self.clone(), pages }
    }
}

/// The headers and footers of a page, with what their codes stand for there.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct PageHeads {
    heads: Rc<Heads>,
    /// The place of its own among them, and the text of each.
    pages: usize,
    texts: Vec<Vec<(String, Rc<CellFont>)>>,
}

impl PageHeads {
    /// Where they are on `paper` from left to right, and how many pixels of it one of theirs is.
    fn across(&self, paper: &OnPaper) -> (f64, f64, f64) {
        let (left, _, width, _) = paper.setup.room;
        let side = FROM_SIDE * PER_INCH;
        let (left, width) = if self.heads.is_aligned { (left, width) } else { (side, (paper.setup.paper.0 - 2.0 * side).max(1.0)) };
        (left, width, if self.heads.is_scaled { paper.scale } else { 1.0 })
    }

    /// Draws the pictures. One that cannot be drawn is no reason to lose the page.
    pub(super) fn paint_pictures(&self, p: &dyn Painter, paper: &OnPaper) {
        let (left, width, scale) = self.across(paper);
        for head in &self.heads.of[self.pages] {
            let Some(Picture { key, style, size: (w, h) }) = &head.picture else { continue };
            let ((w, h), from_edge) = ((w * scale, h * scale), self.heads.from_edge[usize::from(head.is_foot)]);
            let y = if head.is_foot { paper.setup.paper.1 - from_edge - h } else { from_edge };
            let _ = draw_picture(p, key, (left + (width - w) * head.across as f64 / 2.0, y, w, h), style.as_deref());
        }
    }

    /// Draws the texts. What has no room on the paper is cut off.
    pub(super) fn paint_texts(&self, p: &dyn Painter, paper: &OnPaper, theme: &BodyTheme, fonts: &FontCache) -> Result<(), JsValue> {
        let (left, width, scale) = self.across(paper);
        for (head, text) in self.heads.of[self.pages].iter().zip(&self.texts) {
            let pieces: Vec<Piece> = text.iter().map(|(text, font)| Piece::of(text, font)).collect();
            let down = if head.is_foot { "b" } else { "t" };
            let held = Held { across: ["l", "ctr", "r"][head.across], down, insets: Default::default(), wraps: true };
            let Some(text) = ShapeText::of(&pieces, &held) else { continue };
            // A header goes on down to the end of the paper, and a footer up to it.
            let from_edge = self.heads.from_edge[usize::from(head.is_foot)];
            let size = (width / scale, (paper.setup.paper.1 - from_edge).max(1.0) / scale);
            let laid = text.lay(None, theme, &Holder { size, turn: Default::default(), room: Default::default() }, fonts);
            let top = if head.is_foot { 0.0 } else { from_edge };
            if scale == 1.0 {
                laid.paint(p, (left, top, size.0, size.1))?;
                continue;
            }
            p.save();
            let painted = p.translate(left, top).and_then(|()| p.scale(scale, scale)).and_then(|()| laid.paint(p, (0.0, 0.0, size.0, size.1)));
            p.restore();
            painted?;
        }
        Ok(())
    }
}

/// Whether the name of a shape is one for a header or a footer.
pub(super) fn is_head(name: &str) -> bool {
    let end = name.strip_prefix(['L', 'C', 'R']).and_then(|rest| rest.strip_prefix(['H', 'F']));
    end.is_some_and(|end| ENDS.contains(&end))
}

/// A section as it is read.
struct Section<'a> {
    fonts: &'a RunFonts,
    /// How the next letter looks, and the same as `fonts` have it once there is one.
    font: CellFont,
    kept: Option<Rc<CellFont>>,
    parts: Vec<(Shows, Rc<CellFont>)>,
}

impl Section<'_> {
    fn change(&mut self, change: impl FnOnce(&mut CellFont)) {
        change(&mut self.font);
        self.kept = None;
    }

    fn show(&mut self, shows: Shows) {
        let font = self.kept.get_or_insert_with(|| self.fonts.keep(self.font.clone()).unwrap_or_else(|| Rc::new(self.fonts.plain())));
        match (self.parts.last_mut(), shows) {
            (Some((Shows::Text(text), of)), Shows::Text(more)) if of == font => text.push_str(&more),
            (_, shows) => self.parts.push((shows, font.clone())),
        }
    }
}

/// What the left, the middle and the right section of the `text` of a header show. A section that
/// comes twice goes on, with the look that it had. What comes before the first one is in the middle
/// one, as Excel has it.
fn sections(text: &str, fonts: &RunFonts) -> [Vec<(Shows, Rc<CellFont>)>; 3] {
    let text = text::read(first_chars(text, 7 * MOST_LETTERS)).replace("\r\n", "\n").replace('\r', "\n");
    let mut rest = first_chars(&text, MOST_LETTERS);
    let mut sections = [(); 3].map(|()| Section { fonts, font: fonts.plain(), kept: None, parts: Vec::new() });
    let mut at = 1;
    while !rest.is_empty() {
        let section = &mut sections[at];
        let (plain, code) = rest.split_once('&').unwrap_or((rest, ""));
        if !plain.is_empty() {
            section.show(Shows::Text(plain.to_string()));
        }
        rest = code;
        let Some(code) = rest.chars().next() else { break };
        if code.is_ascii_digit() {
            let size = number(&mut rest).clamp(1, 409);
            section.change(|font| font.face.size_pt = size as f64);
            continue;
        }
        rest = &rest[code.len_utf8()..];
        match code {
            'L' => at = 0,
            'C' => at = 1,
            'R' => at = 2,
            '&' => section.show(Shows::Text("&".into())),
            'P' => {
                let sign = match rest.as_bytes() {
                    [b'+', b'0'..=b'9', ..] => 1,
                    [b'-', b'0'..=b'9', ..] => -1,
                    _ => 0,
                };
                rest = &rest[usize::from(sign != 0)..];
                section.show(Shows::Page(if sign == 0 { 0 } else { sign * number(&mut rest) }));
            }
            'N' => section.show(Shows::Pages),
            'D' => section.show(Shows::Date),
            'T' => section.show(Shows::Time),
            'F' => section.show(Shows::File),
            'A' => section.show(Shows::Sheet),
            'G' => section.show(Shows::Picture),
            'B' => section.change(|font| font.bold ^= true),
            'I' => section.change(|font| font.italic ^= true),
            'S' => section.change(|font| font.strikethrough ^= true),
            // A double line ends with the code of a single one, too.
            'U' => section.change(|font| font.underline = if font.underline == UnderlineStyle::None { UnderlineStyle::Single } else { UnderlineStyle::None }),
            'E' => section.change(|font| font.underline = if font.underline == UnderlineStyle::Double { UnderlineStyle::None } else { UnderlineStyle::Double }),
            'K' => {
                if let Some(color) = rest.get(..6).and_then(color_of) {
                    section.change(|font| font.color = fonts.color(&color));
                    rest = &rest[6..];
                }
            }
            '"' => {
                let (name, after) = rest.split_once('"').unwrap_or((rest, ""));
                section.change(|font| set_face(font, name));
                rest = after;
            }
            _ => {}
        }
    }
    sections.map(|section| section.parts)
}

/// The number that `rest` begins with, of which it loses the digits.
fn number(rest: &mut &str) -> i64 {
    let (digits, after) = rest.split_at(rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len()));
    *rest = after;
    digits.parse().map_or(i64::from(u32::MAX), |number: i64| number.min(i64::from(u32::MAX)))
}

/// `RRGGBB`, or the number of a theme colour and its tint, `TT+NNN`.
fn color_of(code: &str) -> Option<Color> {
    let digits = |from: usize, to: usize| code.get(from..to).filter(|digits| digits.bytes().all(|c| c.is_ascii_digit()));
    if let Some(sign @ (b'+' | b'-')) = code.as_bytes().get(2) {
        let tint = digits(3, 6)?.parse::<f64>().ok()? / 100.0;
        return Some(Color { theme: digits(0, 2)?.parse().ok(), tint: Some(if *sign == b'-' { -tint } else { tint }), ..Color::default() });
    }
    let byte = |at: usize| u8::from_str_radix(code.get(at..at + 2).filter(|hex| !hex.starts_with('+'))?, 16).ok();
    Some(Color { rgb: Some(vec![byte(0)?, byte(2)?, byte(4)?]), ..Color::default() })
}

/// Gives `font` the face and the type of `Arial,Bold Italic`. The face `-` is none.
fn set_face(font: &mut CellFont, name: &str) {
    let (face, kind) = name.split_once(',').unwrap_or((name, ""));
    if !["", "-"].contains(&face) && face.len() <= MAX_NAME {
        font.face.family = face.to_string();
    }
    let kind = kind.to_ascii_lowercase();
    let has = |word: &str| kind.split_whitespace().any(|one| one == word);
    if has("regular") || has("bold") || has("italic") {
        (font.bold, font.italic) = (has("bold"), has("italic"));
    }
}
