//! The fonts that parts of a text have of their own (§18.4.4 `r`, §18.4.7 `rPr`).

use std::cell::RefCell;
use std::collections::HashSet;
use std::iter::once;
use std::rc::Rc;

use ooxml_sml::types::{Color, Font, FontScheme, RichString, RichTextRunProperties};

use crate::engine::raw_xml::decode_char_refs;

use super::format::{CellFont, AUTOMATIC, MAX_RECORDS};
use super::index::attr_val;
use super::model::{ColorCtx, SheetFont, MAX_NAME};
use super::text::{read_runs, CellString};
use super::wrap::letters;

/// A part of a text: where it ends, and its font, `None` for that of the cell.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Run {
    pub(super) end: usize,
    pub(super) font: Option<Rc<CellFont>>,
}

/// The runs of a text, one after another.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Runs {
    pub(super) list: Vec<Run>,
    /// Whether one of them can need a row that is higher than the default.
    pub(super) raises: bool,
}

/// The most runs of a text. Declared: one with more is in the font of its cell, all of it.
/// Every few letters of it have another font than those before them.
const MOST_RUNS: usize = 1024;

/// The names that a theme gives a font: that for Latin letters first, then those for the
/// scripts of the world. No more are read than [`MOST_NAMES`]: Office writes about half as many.
type Names = Vec<String>;
const MOST_NAMES: usize = 64;

/// The fonts of a theme part for headings and for the body (§20.1.4.1.24, §20.1.4.1.25).
pub(super) fn theme_faces(theme_xml: &str) -> [Names; 2] {
    ["majorFont", "minorFont"].map(|name| {
        let font = theme_xml.split_once(&format!("<a:{name}")).and_then(|(_, rest)| rest.split(&format!("</a:{name}")).next());
        let names = font.into_iter().flat_map(|font| font.split("typeface=\"").skip(1));
        let names = names.take(MOST_NAMES).filter_map(|rest| rest.split('"').next());
        names.map(|name| if name.len() > MAX_NAME { String::new() } else { decode_char_refs(name) }).collect()
    })
}

/// Reads the runs of the strings of a workbook, and has their fonts, each once.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RunFonts {
    normal: SheetFont,
    colors: ColorCtx,
    theme: [Names; 2],
    /// At most [`MAX_RECORDS`]. Declared: a run with one more has that of its cell.
    known: RefCell<HashSet<Rc<CellFont>>>,
}

impl RunFonts {
    pub(super) fn new(normal: &SheetFont, colors: &ColorCtx, theme: [Names; 2]) -> Self {
        RunFonts { normal: normal.clone(), colors: colors.clone(), theme, known: RefCell::default() }
    }

    /// The names of the theme's font for `scheme` (§18.18.33), if it has one.
    fn names(&self, scheme: FontScheme) -> Option<&Names> {
        let names = match scheme {
            FontScheme::Major => &self.theme[0],
            FontScheme::Minor => &self.theme[1],
            FontScheme::None => return None,
        };
        names.first().is_some_and(|latin| !latin.is_empty()).then_some(names)
    }

    /// The families of all fonts that were read, in no order.
    pub(super) fn families(&self) -> Vec<String> {
        self.known.borrow().iter().map(|font| font.face.family.clone()).collect()
    }

    /// The font of the Normal style, in the automatic colour.
    pub(super) fn plain(&self) -> CellFont {
        CellFont::read(&Font::default(), &self.normal, &self.colors)
    }

    /// The colour `#RRGGBB` that `color` is in this workbook.
    pub(super) fn color(&self, color: &Color) -> String {
        self.colors.or(Some(color), AUTOMATIC)
    }

    /// `font` as one of those that were read.
    pub(super) fn keep(&self, font: CellFont) -> Option<Rc<CellFont>> {
        let mut known = self.known.borrow_mut();
        if !known.contains(&font) && known.len() < MAX_RECORDS {
            known.insert(Rc::new(font.clone()));
        }
        known.get(&font).cloned()
    }

    /// The family of a run that names `family` and a `scheme`.
    ///
    /// Measured in Excel for Mac: the theme's font counts then, and not the name beside it.
    /// Declared, not measured: a name that the theme has for another script stays. A program
    /// in Japanese writes that one, and the text is in the font of the cells around it so,
    /// whose scheme is not read.
    fn family<'a>(&'a self, family: &'a str, scheme: FontScheme) -> &'a str {
        match self.names(scheme) {
            Some(names) if !names.iter().any(|name| name == family) => &names[0],
            _ => family,
        }
    }

    /// The font that `properties` give a run. What they leave out is as in the Normal style, and
    /// not as in the font of the cell, as measured in Excel for Mac: a run without a colour is
    /// black in a red cell.
    fn font(&self, properties: &RichTextRunProperties) -> Option<Rc<CellFont>> {
        let record = Font {
            name: properties.r_font.clone(),
            b: properties.b.clone(),
            i: properties.i.clone(),
            strike: properties.strike.clone(),
            color: properties.color.clone(),
            sz: properties.sz.clone(),
            u: properties.u.clone(),
            vert_align: properties.vert_align.clone(),
            ..Font::default()
        };
        let mut font = CellFont::read(&record, &self.normal, &self.colors);
        if let Some(scheme) = &properties.scheme {
            font.face.family = self.family(&font.face.family, scheme.value).to_string();
        }
        self.keep(font)
    }

    /// A shared or an inline string (§18.4.8, §18.3.1.53) with its runs.
    ///
    /// Neighbours in one font are one run, so a text that only looks mixed is not. A run ends
    /// where a letter does: an accent has the font of its letter, and an emoji of several
    /// characters that of the first.
    pub(super) fn read(&self, string: &RichString) -> CellString {
        let (text, ends) = read_runs(string);
        let plain = CellString::from(text.clone());
        if string.reference.iter().all(|run| run.r_pr.is_none()) {
            return plain;
        }
        let letters = if text.is_ascii() { Vec::new() } else { letters(&text) };
        let mut runs: Vec<Run> = Vec::new();
        let properties = once(None).chain(string.reference.iter().map(|run| run.r_pr.as_ref()));
        for (end, properties) in ends.into_iter().zip(properties) {
            let letter = letters.get(letters.partition_point(|letter| letter.end < end));
            let end = letter.map_or(end, |letter| letter.end).min(text.len());
            if end <= runs.last().map_or(0, |run| run.end) {
                continue;
            }
            let font = properties.and_then(|properties| self.font(properties));
            if let Some(last) = runs.last_mut().filter(|last| last.font == font) {
                last.end = end;
            } else if runs.len() < MOST_RUNS {
                runs.push(Run { end, font });
            } else {
                return plain;
            }
        }
        let mut fonts = runs.iter().filter_map(|run| run.font.as_ref()).peekable();
        if fonts.peek().is_none() {
            return plain;
        }
        let raises = fonts.any(|font| font.raises(&self.normal));
        CellString { runs: Some(Rc::new(Runs { list: runs, raises })), ..plain }
    }
}

/// Collects the families that the runs of the inline strings in a sheet name, from its tags in
/// the order of the file. The strings themselves are read when their rows are seen, and the fonts
/// have to be there by then. A name with a scheme beside it is among them.
///
/// Declared: more than [`MOST_FAMILIES`] of a sheet are not asked for.
pub(super) struct RunFamilies<'a> {
    fonts: &'a RunFonts,
    /// Each once.
    pub(super) found: Vec<String>,
}

const MOST_FAMILIES: usize = 256;

impl<'a> RunFamilies<'a> {
    pub(super) fn new(fonts: &'a RunFonts) -> Self {
        RunFamilies { fonts, found: Vec::new() }
    }

    /// The next `tag`, which has the local name `name`.
    pub(super) fn tag(&mut self, name: &[u8], tag: &[u8]) {
        let value = || attr_val(std::str::from_utf8(tag).ok()?, "val");
        let family = match name {
            b"rFont" => ooxml_xml::unescape(value().unwrap_or("")),
            b"scheme" => value().and_then(|scheme| self.fonts.names(scheme.parse().ok()?)).map_or("", |names| &names[0]).into(),
            _ => return,
        };
        let family = family.trim();
        let is_name = !family.is_empty() && family.len() <= MAX_NAME;
        if is_name && self.found.len() < MOST_FAMILIES && !self.found.iter().any(|found| found == family) {
            self.found.push(family.to_string());
        }
    }
}
