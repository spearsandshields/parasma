//! The formats of a workbook's cells: the list `cellXfs` (§18.8.10), which a
//! cell names a place of (§18.3.1.4 `@s`).
//!
//! It is read once, when the workbook opens, and all sheets and pages share it.
//! What several formats name, a font, a set of borders, a number format, is
//! there once. So a cell costs the same whatever its format holds.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ooxml_sml::ext::{
    BorderExt, BorderPropertiesExt, CellAlignmentExt, FillExt, FontExt, FormatExt, PatternFillExt,
};
use ooxml_sml::types::{
    BooleanProperty, Border, BorderProperties, BorderStyle, CellAlignment, Color, Fill, Font, Format, Stylesheet,
    UnderlineStyle, VerticalAlignRun, VerticalAlignment,
};

use crate::engine::border::Edge;
use crate::engine::numfmt::{self, NumberFormat};
use crate::engine::paint::VertAlign;
use crate::engine::raw_xml::decode_char_refs;

use super::model::{section_color, ColorCtx, HAlign, SheetFont};
use super::wrap::BrokenLines;

/// The automatic colour of text and of borders, "system color dependent"
/// (§18.8.3 `@auto`): that of text in a window, black. One that the file does not
/// name is automatic too.
const AUTOMATIC: &str = "#000000";

/// A `<font>` record (§18.8.22).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CellFont {
    pub(crate) face: SheetFont,
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    pub(crate) strikethrough: bool,
    /// §18.4.13. A `<u/>` without `@val` is a single one.
    pub(crate) underline: UnderlineStyle,
    /// §18.4.14.
    pub(crate) vert_align: VertAlign,
    /// `#RRGGBB`.
    pub(crate) color: String,
}

impl CellFont {
    /// What the record leaves out is as in the `normal` font. Declared, not
    /// measured in Excel: the standard says that a file may leave out a face
    /// and a size, and not what they are then.
    ///
    /// §18.8.2: `<b/>` without `@val` means bold. The parser's own `is_bold`
    /// takes it for the opposite.
    fn read(font: &Font, normal: &SheetFont, colors: &ColorCtx) -> Self {
        let on = |prop: &Option<Box<BooleanProperty>>| prop.as_ref().is_some_and(|p| p.value.unwrap_or(true));
        CellFont {
            face: SheetFont::read(font, normal),
            bold: on(&font.b),
            italic: on(&font.i),
            strikethrough: on(&font.strike),
            underline: font.u.as_ref().map_or(UnderlineStyle::None, |u| u.value.unwrap_or(UnderlineStyle::Single)),
            vert_align: match font.vert_align.as_ref().map(|v| v.value) {
                Some(VerticalAlignRun::Superscript) => VertAlign::Superscript,
                Some(VerticalAlignRun::Subscript) => VertAlign::Subscript,
                _ => VertAlign::Baseline,
            },
            color: color_or_automatic(font.font_color(), colors),
        }
    }
}

/// The left, right, top and bottom border of a cell (§18.8.4), `None` for one
/// that is not drawn.
pub(crate) type CellBorders = [Option<Edge>; 4];

/// Where in its height a cell's text stands (§18.18.88).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum VAlign {
    Top,
    Middle,
    Bottom,
    /// The lines spread over the height.
    Spread,
}

/// What an `<xf>` of `cellXfs` (§18.8.45) gives a cell.
#[derive(Debug, Clone, PartialEq)]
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
    pub(crate) v_align: VAlign,
    /// Whether text is broken into lines inside the cell (§18.8.1 `@wrapText`).
    pub(crate) wrap: bool,
    pub(crate) narrow: Narrow,
}

/// What becomes of a number in a cell that is too narrow for it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Narrow {
    /// Pound signs show in its place (§18.8.30).
    Pounds,
    /// It is drawn smaller: "the displayed text in the cell should be shrunk to
    /// fit the cell width" (§18.8.1 `@shrinkToFit`). So is one with a
    /// `@textRotation`, which is not turned yet and often stands in a column as
    /// wide as it is high.
    Shrinks,
    /// It runs over the cells beside it, among which it is centred (§18.18.40
    /// `centerContinuous`).
    Spills,
}

impl Narrow {
    fn read(alignment: &CellAlignment) -> Self {
        use ooxml_sml::types::HorizontalAlignment as H;
        let turned = alignment.text_rotation.as_ref().is_some_and(|r| r != "0");
        match alignment.horizontal_alignment() {
            _ if turned || alignment.shrink_to_fit == Some(true) => Narrow::Shrinks,
            Some(H::CenterContinuous) => Narrow::Spills,
            _ => Narrow::Pounds,
        }
    }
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
        let CellFormat { num_fmt, font, fill, borders, h_align, v_align, wrap, narrow } = self;
        let CellFont { face: SheetFont { family, size_pt }, bold, italic, strikethrough, underline, vert_align, color } = &**font;
        feed_s(h, num_fmt.as_ref().map_or("", |f| f.code()));
        byte(h, *bold as u8);
        byte(h, *italic as u8);
        byte(h, *strikethrough as u8);
        feed_f(h, *size_pt);
        feed_s(h, family);
        feed_s(h, color);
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
        byte(h, *v_align as u8);
        if *wrap {
            byte(h, 1);
        }
        if *narrow != Narrow::Pounds {
            byte(h, 2 + *narrow as u8);
        }
        if *underline != UnderlineStyle::None {
            byte(h, 8 + *underline as u8);
        }
        if *vert_align != VertAlign::Baseline {
            byte(h, 16 + *vert_align as u8);
        }
    }
}

/// The most formats, fonts, fills and borders that are read, each. Excel has
/// 65,490 cell formats at most. What names a later one names none that is there.
const MAX_RECORDS: usize = 1 << 16;

/// The most bytes of number format codes that are read. A code can take thirty
/// times its length, and each format can name a long one of its own. A number
/// whose code comes after so many is written as in General.
const MAX_CODES: usize = 1 << 20;

/// The formats of a workbook, by their place in the file. There is at least
/// one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CellFormats {
    list: Vec<CellFormat>,
    /// [`ColorCtx::indexed`].
    palette: Vec<String>,
    /// Where the shared strings are in memory whose parts have fonts of their own.
    mixed: HashSet<usize>,
    /// The size of the Normal style's font.
    normal_pt: f64,
    /// All pages have the formats at hand, and so the lines of texts in them.
    pub(super) broken: BrokenLines,
}

impl CellFormats {
    /// Read `cellXfs`. `normal` is the font of the workbook's Normal style.
    ///
    /// A record counts as it stands: "a single xf element describes all of the
    /// formatting for a cell" (§18.8.45). A part whose id it leaves out is the
    /// first of its list, as with the id 0. DEVIATION, declared and not
    /// measured in Excel: the `apply*` flags, which say whether a part "should
    /// be applied", are not looked at, and nor is the record of the cell's
    /// style (`cellStyleXfs`). The standard has no value for a flag that is not
    /// there, and most programs leave them out of formats they mean to be seen.
    pub(crate) fn read(stylesheet: &Stylesheet, normal: &SheetFont, colors: &ColorCtx) -> Self {
        let fonts = shared(stylesheet.fonts.as_ref().map(|l| &l.font), |f| Some(Rc::new(CellFont::read(f, normal, colors))));
        let fills = shared(stylesheet.fills.as_ref().map(|l| &l.fill), |f| solid_fill(f, colors).map(Rc::from));
        let borders = shared(stylesheet.borders.as_ref().map(|l| &l.border), |b| cell_borders(b, colors).map(Rc::new));
        let mut codes = NumberFormats::new(stylesheet);
        let normal_pt = normal.size_pt;
        let normal = Rc::new(CellFont::read(&Font::default(), normal, colors));
        let mut format = |xf: &Format| CellFormat {
            num_fmt: codes.get(xf.number_format_id()),
            font: named(&fonts, xf.font_id()).unwrap_or_else(|| normal.clone()),
            fill: named(&fills, xf.fill_id()),
            borders: named(&borders, xf.border_id()),
            h_align: xf.alignment().and_then(|a| a.horizontal_alignment()).and_then(halign_from_sml),
            v_align: valign_from_sml(xf.alignment().and_then(|a| a.vertical_alignment())),
            wrap: xf.alignment().is_some_and(wraps),
            narrow: xf.alignment().map_or(Narrow::Pounds, Narrow::read),
        };
        let xfs = stylesheet.cell_xfs.iter().flat_map(|l| &l.xf);
        let mut list: Vec<_> = xfs.take(MAX_RECORDS).map(&mut format).collect();
        if list.is_empty() {
            list.push(format(&Format::default()));
        }
        CellFormats { list, palette: colors.indexed.clone(), mixed: HashSet::new(), normal_pt, broken: BrokenLines::default() }
    }

    /// The place of the format a cell names with `@s`, which is 0 where it
    /// names none (§18.3.1.4), or none that is there.
    pub(crate) fn place(&self, s: Option<u32>) -> u16 {
        s.filter(|&s| (s as usize) < self.list.len()).and_then(|s| s.try_into().ok()).unwrap_or(0)
    }

    pub(crate) fn get(&self, place: u16) -> &CellFormat {
        &self.list[usize::from(place)]
    }

    /// The colour at a place that a section of a number format names. It goes
    /// before the colour of the font: "To set the text color for a section of the
    /// format" (§18.8.31), so it is for some of the values, and the font's for all.
    /// Declared, not measured in Excel.
    pub(super) fn section_color(&self, place: u8) -> Option<&str> {
        section_color(place, &self.palette)
    }

    /// Parts of the shared string `text` have fonts of their own (§18.4.7).
    pub(super) fn mix(&mut self, text: &Rc<str>) {
        self.mixed.insert(text.as_ptr() as usize);
    }

    /// The font for a cell with `format` that holds `text`.
    ///
    /// Where parts of a text have fonts of their own, that of the cell is for the
    /// others, often for the first word alone. Declared: such a text is drawn in one
    /// font still, that of its cell, but with no line under or through it, and not
    /// raised or lowered. What is meant for a footnote's number would be on all of
    /// the note. A string that stands in its cell (`inlineStr`) is not told apart.
    /// Owned only if the font had such a mark.
    pub(super) fn font_for<'f>(&self, format: &'f CellFormat, text: &str) -> Cow<'f, CellFont> {
        let font = &*format.font;
        let (underline, vert_align) = (UnderlineStyle::None, VertAlign::Baseline);
        let marked = font.strikethrough || font.underline != underline || font.vert_align != vert_align;
        if !marked || !self.mixed.contains(&(text.as_ptr() as usize)) {
            return Cow::Borrowed(font);
        }
        Cow::Owned(CellFont { strikethrough: false, underline, vert_align, ..font.clone() })
    }

    /// Whether the font of a format is larger than that of the Normal style, for
    /// which the default height of a row is made.
    pub(super) fn is_large(&self, place: u16) -> bool {
        self.get(place).font.face.size_pt > self.normal_pt
    }

    /// Whether a cell of a format can need a row that is higher than the default.
    pub(super) fn can_raise(&self, place: u16) -> bool {
        self.get(place).wrap || self.is_large(place)
    }

    /// Whether [`Self::can_raise`] is so for any format.
    pub(super) fn any_can_raise(&self) -> bool {
        (0..self.list.len()).any(|place| self.can_raise(place as u16))
    }
}

/// The formats of a workbook without a style sheet.
#[cfg(test)]
impl Default for CellFormats {
    fn default() -> Self {
        Self::read(&Stylesheet::default(), &SheetFont::default(), &ColorCtx::default())
    }
}

/// What each of `records` holds, for the formats to share.
fn shared<T, U: ?Sized>(records: Option<&Vec<T>>, read: impl Fn(&T) -> Option<Rc<U>>) -> Vec<Option<Rc<U>>> {
    records.into_iter().flatten().take(MAX_RECORDS).map(read).collect()
}

/// The record that a format names with `id`.
fn named<U: ?Sized>(records: &[Option<Rc<U>>], id: u32) -> Option<Rc<U>> {
    records.get(id as usize)?.clone()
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

/// `color`, black where it is automatic or not named.
fn color_or_automatic(color: Option<&Color>, colors: &ColorCtx) -> String {
    color.and_then(|c| colors.resolve(c)).unwrap_or_else(|| AUTOMATIC.to_string())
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

/// One side of a border. SIMPLIFICATION: a line style (§18.18.3) is a solid
/// line of its weight, also a dashed or a double one.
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
    let color = color_or_automatic(side.border_color(), colors);
    Some(Edge { width_px, color, dash: None, ..Default::default() })
}

/// §18.8.1, §18.18.40. `None` keeps the side the value has in General
/// alignment. Declared: so do `fill`, `justify` and `distributed`, and the words
/// of a line are not spread over its width.
fn halign_from_sml(h: ooxml_sml::types::HorizontalAlignment) -> Option<HAlign> {
    use ooxml_sml::types::HorizontalAlignment as H;
    match h {
        H::Left => Some(HAlign::Left),
        H::Right => Some(HAlign::Right),
        H::Center | H::CenterContinuous => Some(HAlign::Center),
        _ => None,
    }
}

/// Whether a cell with this alignment breaks its text into lines. What spreads
/// the lines of a text does so too, without `@wrapText`: `justify` is about
/// "each line of the wrapped text in a cell" and `distributed` about "each line
/// of text inside the cell" (§18.18.40, §18.18.88). Declared, not measured in
/// Excel.
fn wraps(alignment: &CellAlignment) -> bool {
    use ooxml_sml::types::HorizontalAlignment as H;
    use VerticalAlignment as V;
    alignment.wrap_text.unwrap_or(false)
        || matches!(alignment.horizontal_alignment(), Some(H::Justify | H::Distributed))
        || matches!(alignment.vertical_alignment(), Some(V::Justify | V::Distributed))
}

/// §18.18.88: at the foot of the cell where the file says nothing. Declared, not
/// measured: a single line that is to spread over the height stands at the top.
fn valign_from_sml(v: Option<VerticalAlignment>) -> VAlign {
    use VerticalAlignment as V;
    match v {
        None | Some(V::Bottom) => VAlign::Bottom,
        Some(V::Center) => VAlign::Middle,
        Some(V::Top) => VAlign::Top,
        Some(V::Justify | V::Distributed) => VAlign::Spread,
    }
}
