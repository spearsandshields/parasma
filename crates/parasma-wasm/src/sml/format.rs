//! The formats of a workbook's cells: the list `cellXfs` (§18.8.10), which a
//! cell names a place of (§18.3.1.4 `@s`).
//!
//! It is read once, when the workbook opens, and all sheets and pages share it.
//! What several formats name, a font, a set of borders, a number format, is
//! there once. So a cell costs the same whatever its format holds.

use std::collections::HashMap;
use std::rc::Rc;

use ooxml_sml::ext::{
    BorderExt, BorderPropertiesExt, CellAlignmentExt, FillExt, FontExt, FormatExt, PatternFillExt,
};
use ooxml_sml::types::{BooleanProperty, Border, BorderProperties, BorderStyle, Fill, Font, Format, Stylesheet};

use crate::engine::border::Edge;
use crate::engine::numfmt::{self, NumberFormat};
use crate::engine::raw_xml::decode_char_refs;

use super::model::{face_name, ColorCtx, HAlign};

/// A `<font>` record (§18.8.22).
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct CellFont {
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    pub(crate) strikethrough: bool,
    /// In points, or `None` for the size of [`super::model::SheetFont::plain`].
    pub(crate) size_pt: Option<f64>,
    /// The face, or `None` for that of [`super::model::SheetFont::plain`].
    pub(crate) family: Option<String>,
    /// `#RRGGBB`, or `None` for the default colour of text.
    pub(crate) color: Option<String>,
}

impl CellFont {
    /// §18.8.2: `<b/>` without `@val` means bold. The parser's own `is_bold`
    /// takes it for the opposite.
    fn read(font: &Font, colors: &ColorCtx) -> Self {
        let on = |prop: &Option<Box<BooleanProperty>>| prop.as_ref().is_some_and(|p| p.value.unwrap_or(true));
        CellFont {
            bold: on(&font.b),
            italic: on(&font.i),
            strikethrough: on(&font.strike),
            size_pt: font.font_size(),
            family: face_name(font).map(str::to_string),
            color: font.font_color().and_then(|c| colors.resolve(c)),
        }
    }
}

/// The left, right, top and bottom border of a cell (§18.8.4), `None` for one
/// that is not drawn.
pub(crate) type CellBorders = [Option<Edge>; 4];

/// What an `<xf>` of `cellXfs` (§18.8.45) gives a cell.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct CellFormat {
    /// `None` for General (§18.8.30).
    pub(crate) num_fmt: Option<Rc<NumberFormat>>,
    pub(crate) font: Rc<CellFont>,
    /// The colour of a solid fill, `#RRGGBB`.
    pub(crate) fill: Option<Rc<str>>,
    /// `None` where no side has a border.
    pub(crate) borders: Option<Rc<CellBorders>>,
    /// `None` where the value decides ([`super::model::CellModel::align`]).
    pub(crate) h_align: Option<HAlign>,
}

impl CellFormat {
    /// Whether an empty cell with this format shows.
    pub(crate) fn has_ink(&self) -> bool {
        self.fill.is_some() || self.borders.is_some()
    }

    /// Fold every field into the geometry hash `h` via the caller's FNV
    /// closures. The destructuring without `..` makes a new field fail to
    /// compile until it is folded here.
    pub(crate) fn hash_into(
        &self,
        byte: &impl Fn(&mut u64, u8),
        feed_f: &impl Fn(&mut u64, f64),
        feed_s: &impl Fn(&mut u64, &str),
        h: &mut u64,
    ) {
        let CellFormat { num_fmt, font, fill, borders, h_align } = self;
        let CellFont { bold, italic, strikethrough, size_pt, family, color } = &**font;
        feed_s(h, num_fmt.as_ref().map_or("", |f| f.code()));
        byte(h, *bold as u8);
        byte(h, *italic as u8);
        byte(h, *strikethrough as u8);
        feed_f(h, size_pt.unwrap_or(0.0));
        feed_s(h, family.as_deref().unwrap_or(""));
        feed_s(h, color.as_deref().unwrap_or(""));
        feed_s(h, fill.as_deref().unwrap_or(""));
        for edge in borders.as_deref().unwrap_or(&Default::default()) {
            match edge {
                Some(e) => {
                    byte(h, 1);
                    feed_f(h, e.width_px);
                    feed_s(h, &e.color);
                }
                None => byte(h, 0),
            }
        }
        match h_align {
            Some(a) => {
                byte(h, 1);
                byte(h, *a as u8);
            }
            None => byte(h, 0),
        }
    }
}

/// The most formats, fonts, fills and borders that are read, each. Excel has
/// 65,490 cell formats at most. What names a later one names none.
const MAX_RECORDS: usize = 1 << 16;

/// The most bytes of number format codes that are read. A code can take thirty
/// times its length, and each format can name a long one of its own. A number
/// whose code comes after so many is written as in General.
const MAX_CODES: usize = 1 << 20;

/// The formats of a workbook, by their place in the file.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct CellFormats {
    list: Vec<CellFormat>,
    /// The format of a cell that names none.
    plain: CellFormat,
}

impl CellFormats {
    /// Read `cellXfs`.
    ///
    /// A font, fill or border applies when its id is not 0 or its `apply*` flag
    /// is on, a number format when its id is not 0, and an alignment when
    /// `applyAlignment` is on.
    pub(crate) fn read(stylesheet: &Stylesheet, colors: &ColorCtx) -> Self {
        let fonts = shared(stylesheet.fonts.as_ref().map(|l| &l.font), |f| Some(Rc::new(CellFont::read(f, colors))));
        let fills = shared(stylesheet.fills.as_ref().map(|l| &l.fill), |f| solid_fill(f, colors).map(Rc::from));
        let borders = shared(stylesheet.borders.as_ref().map(|l| &l.border), |b| cell_borders(b, colors).map(Rc::new));
        let mut codes = NumberFormats::new(stylesheet);
        let plain = CellFormat::default();
        let mut format = |xf: &Format| CellFormat {
            num_fmt: codes.get(xf.number_format_id()),
            font: named(&fonts, xf.font_id(), xf.apply_font()).unwrap_or_else(|| plain.font.clone()),
            fill: named(&fills, xf.fill_id(), xf.apply_fill()),
            borders: named(&borders, xf.border_id(), xf.apply_border()),
            h_align: xf
                .alignment()
                .filter(|_| xf.apply_alignment())
                .and_then(|a| a.horizontal_alignment())
                .and_then(halign_from_sml),
        };
        let xfs = stylesheet.cell_xfs.iter().flat_map(|l| &l.xf);
        CellFormats { list: xfs.take(MAX_RECORDS).map(&mut format).collect(), plain }
    }

    /// The place of the format a cell names with `@s`, `None` where it names
    /// none that is there.
    pub(crate) fn place(&self, s: Option<u32>) -> Option<u16> {
        s.filter(|&s| (s as usize) < self.list.len()).and_then(|s| s.try_into().ok())
    }

    pub(crate) fn get(&self, place: Option<u16>) -> &CellFormat {
        place.and_then(|i| self.list.get(usize::from(i))).unwrap_or(&self.plain)
    }

    /// Whether `format` is the one of a cell that names none.
    pub(crate) fn is_plain(&self, format: &CellFormat) -> bool {
        *format == self.plain
    }
}

/// What each of `records` holds, for the formats to share.
fn shared<T, U: ?Sized>(records: Option<&Vec<T>>, read: impl Fn(&T) -> Option<Rc<U>>) -> Vec<Option<Rc<U>>> {
    records.into_iter().flatten().take(MAX_RECORDS).map(read).collect()
}

/// The record that a format names with `id`, if the format applies it.
fn named<U: ?Sized>(records: &[Option<Rc<U>>], id: u32, apply: bool) -> Option<Rc<U>> {
    records.get(id as usize).filter(|_| id != 0 || apply)?.clone()
}

/// The number formats of a workbook, each read when a cell format first names
/// it.
struct NumberFormats<'a> {
    /// The codes of the file by `numFmtId` (§18.8.30), the first where two have
    /// the same.
    codes: HashMap<u32, &'a str>,
    read: HashMap<u32, Option<Rc<NumberFormat>>>,
    /// How many bytes of codes are still read ([`MAX_CODES`]).
    left: usize,
}

impl<'a> NumberFormats<'a> {
    fn new(stylesheet: &'a Stylesheet) -> Self {
        let mut codes = HashMap::new();
        for nf in stylesheet.num_fmts.iter().flat_map(|l| &l.num_fmt) {
            codes.entry(nf.number_format_id).or_insert(nf.format_code.as_str());
        }
        NumberFormats { codes, read: HashMap::new(), left: MAX_CODES }
    }

    /// `None` for General, and for an id that has no code.
    fn get(&mut self, id: u32) -> Option<Rc<NumberFormat>> {
        if id == 0 {
            return None;
        }
        if let Some(read) = self.read.get(&id) {
            return read.clone();
        }
        let code = numfmt::resolve_format_code(id, self.codes.get(&id).map(|code| (id, *code)));
        let format = code.filter(|code| code.len() <= self.left).map(|code| {
            self.left -= code.len();
            // The parser hands an attribute over as the file has it, a quote as
            // `&quot;` and perhaps a euro sign as `&#8364;`. Both end in the
            // character that parts the sections.
            Rc::new(NumberFormat::parse(&decode_char_refs(&code)))
        });
        self.read.insert(id, format.clone());
        format
    }
}

/// The colour of a fill (§18.8.20) with the pattern `solid`, which is its
/// `fgColor` (§18.8.32). Declared: other patterns and gradients are not drawn.
fn solid_fill(fill: &Fill, colors: &ColorCtx) -> Option<String> {
    let pattern = fill.pattern_fill()?;
    if pattern.pattern_type() != Some(ooxml_sml::types::PatternType::Solid) {
        return None;
    }
    colors.resolve(pattern.foreground_color()?)
}

fn cell_borders(border: &Border, colors: &ColorCtx) -> Option<CellBorders> {
    let sides = [border.left_border(), border.right_border(), border.top_border(), border.bottom_border()];
    let edges = sides.map(|side| side.and_then(|b| border_edge(b, colors)));
    edges.iter().any(Option::is_some).then_some(edges)
}

/// One side of a border, gray where it names no colour. SIMPLIFICATION: a line
/// style (§18.18.3) is a solid line of its weight, also a dashed or a double
/// one.
fn border_edge(side: &BorderProperties, colors: &ColorCtx) -> Option<Edge> {
    let width_px = match side.border_style()? {
        BorderStyle::None => return None,
        BorderStyle::Hair => 0.5,
        BorderStyle::Thin | BorderStyle::Dashed | BorderStyle::Dotted | BorderStyle::DashDot
        | BorderStyle::DashDotDot => 1.0,
        BorderStyle::Medium
        | BorderStyle::MediumDashed
        | BorderStyle::MediumDashDot
        | BorderStyle::MediumDashDotDot
        | BorderStyle::SlantDashDot
        | BorderStyle::Double => 2.0,
        BorderStyle::Thick => 3.0,
    };
    let color = side.border_color().and_then(|c| colors.resolve(c)).unwrap_or_else(|| "#808080".to_string());
    Some(Edge { width_px, color, dash: None, ..Default::default() })
}

/// §18.8.1, §18.18.40. `None` keeps the side the value has in General
/// alignment. Declared: so do `fill`, `justify` and `distributed`.
fn halign_from_sml(h: ooxml_sml::types::HorizontalAlignment) -> Option<HAlign> {
    use ooxml_sml::types::HorizontalAlignment as H;
    match h {
        H::Left => Some(HAlign::Left),
        H::Right => Some(HAlign::Right),
        H::Center | H::CenterContinuous => Some(HAlign::Center),
        _ => None,
    }
}
