//! The formats of a workbook's cells: the list `cellXfs` (§18.8.10), which a
//! cell names a place of (§18.3.1.4 `@s`).
//!
//! It is read once, when the workbook opens, and all sheets and pages share it.
//! What several formats name, a font, a set of borders, a number format, is
//! there once. So a cell costs the same whatever its format holds.

use std::cell::Cell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use ooxml_sml::ext::{
    BorderExt, BorderPropertiesExt, CellAlignmentExt, FontExt, FormatExt,
};
use ooxml_sml::types::{
    Border, BorderProperties, BorderStyle, CellAlignment, Font, Format, HorizontalAlignment,
    Stylesheet, UnderlineStyle, VerticalAlignment,
};

use crate::engine::border::{Edge, LineStyle};
use crate::engine::fonts::{resolve_font_with_fallbacks, FaceCache, FontCache};
use crate::engine::numfmt::{self, NumberFormat};
use crate::engine::paint::VertAlign;
use crate::engine::units::pt_to_px;

use super::fill::{CellFill, MOST_PATTERNS};
use super::look::{Dxf, Part};
use super::model::{normal_xf, section_color, CellValue, ColorCtx, HAlign, SheetFont};
use super::runs::{theme_faces, RunFonts};
use super::slant;
use super::turn::Turn;
use super::wrap::{BrokenLines, Ruler};

/// The automatic colour of text and of borders, "system color dependent"
/// (§18.8.3 `@auto`): that of text in a window, black. One that the file does not
/// name is automatic too.
pub(super) const AUTOMATIC: &str = "#000000";

/// A `<font>` record (§18.8.22), or what a run says of its font (§18.4.7).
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
    pub(super) fn read(font: &Font, normal: &SheetFont, colors: &ColorCtx) -> Self {
        let mut read = CellFont {
            face: normal.clone(),
            bold: false,
            italic: false,
            strikethrough: false,
            underline: UnderlineStyle::None,
            vert_align: VertAlign::Baseline,
            color: AUTOMATIC.to_string(),
        };
        Part::of_font(font, colors).for_each(|part| read.set(&part));
        read
    }
}

impl CellFont {
    /// Whether a line with this font for a part of its text can be higher than one in the
    /// `normal` font, for which the default height of a row is made.
    pub(super) fn raises(&self, normal: &SheetFont) -> bool {
        self.face.size_pt > normal.size_pt || self.vert_align != VertAlign::Baseline
    }
}

/// Its size is a number always ([`font_size`](super::model::font_size)).
impl Eq for CellFont {}

impl Hash for CellFont {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let CellFont { face: SheetFont { family, size_pt }, bold, italic, strikethrough, underline, vert_align, color } = self;
        (family, size_pt.to_bits(), color).hash(state);
        (bold, italic, strikethrough, *underline as u8, *vert_align as u8).hash(state);
    }
}

/// The left, right, top and bottom border of a cell (§18.8.4) and its diagonals, up
/// and down from the left, `None` for one that is not drawn.
pub(crate) type CellBorders = [Option<Edge>; 6];

/// Where in its height a cell's text stands (§18.18.88).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum VAlign {
    Top,
    Middle,
    Bottom,
    /// The lines spread over the height, and a single one stands at the top
    /// (`justify`).
    Spread,
    /// They spread as well, and a single one stands in the middle (`distributed`): seen
    /// in Excel for Mac, both.
    SpreadMiddle,
}

/// What an `<xf>` of `cellXfs` (§18.8.45) gives a cell.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CellFormat {
    /// `None` for General (§18.8.30).
    pub(crate) num_fmt: Option<Rc<NumberFormat>>,
    pub(crate) font: Rc<CellFont>,
    /// `None` where the cell shows what is below it.
    pub(crate) fill: Option<Rc<CellFill>>,
    /// `None` where no side has a border.
    pub(crate) borders: Option<Rc<CellBorders>>,
    /// The lines of a table's style, where the cell is in one ([`super::look`]). They show
    /// where neither this cell nor the one beside it has a border of its own.
    pub(crate) table_lines: Option<Rc<CellBorders>>,
    /// §18.18.40, as the file has it ([`Self::side`]).
    pub(crate) horizontal: HorizontalAlignment,
    /// The steps that a text stands away from its side of the cell (§18.8.1
    /// `@indent`), none where the alignment has no such side.
    pub(crate) indent: u8,
    pub(crate) v_align: VAlign,
    /// Whether text is broken into lines inside the cell (§18.8.1 `@wrapText`).
    pub(crate) wrap: bool,
    /// "The displayed text in the cell should be shrunk to fit the cell width" (§18.8.1
    /// `@shrinkToFit`). A text that wraps is not: "Not applicable when a cell contains
    /// multiple lines of text".
    pub(crate) shrinks: bool,
    /// §18.8.1 `@textRotation`, `None` for level text.
    pub(crate) turn: Option<Turn>,
    /// How far the cell slants with its text, `None` if it stands upright ([`slant::lean`]).
    pub(crate) lean: Option<f64>,
}

impl CellFormat {
    /// The side of the cell at which a value stands that by itself stands at `own`
    /// ([`CellValue::side`]).
    ///
    /// Declared: with `justify` and `distributed` it stands where it does by itself,
    /// and the words of a line are not spread over its width.
    pub(super) fn side(&self, own: HAlign) -> HAlign {
        use HorizontalAlignment as H;
        match self.horizontal {
            H::Left | H::Fill => HAlign::Left,
            H::Right => HAlign::Right,
            H::Center | H::CenterContinuous => HAlign::Center,
            H::General | H::Justify | H::Distributed => own,
        }
    }

    /// The pixels that stay blank at the left and at the right of a value that stands at
    /// `side`, with a `step` of an indent as [`CellFormats::indent_px`] has it: "both the
    /// left and right side of the cell are padded by the indent value" where the text is
    /// `distributed` (§18.18.40). A quarter turned text has it at the side of its bed that it
    /// is held at: in Excel for Mac the row is higher by it. Any other turned one has none.
    pub(super) fn indents(&self, side: HAlign, step: impl Fn() -> f64) -> [f64; 2] {
        let both = self.horizontal == HorizontalAlignment::Distributed;
        let indents = self.indent > 0 && self.turn.is_none_or(Turn::is_quarter);
        let at = |at| if indents && (both || side == at) { f64::from(self.indent) * step() } else { 0.0 };
        [at(HAlign::Left), at(HAlign::Right)]
    }

    /// Whether the empty cells after a cell have a part in its text, if they have the
    /// same alignment (§18.18.40). Declared: a text that wraps has its own cell alone,
    /// the one that its row is as high for. So has a turned one with `fill`, which it
    /// fills none with.
    pub(super) fn goes_on(&self) -> bool {
        !self.wrap && (self.fills() || self.horizontal == HorizontalAlignment::CenterContinuous)
    }

    /// Whether the text fills the cell over and over (§18.18.40 `fill`).
    pub(super) fn fills(&self) -> bool {
        self.horizontal == HorizontalAlignment::Fill && self.turn.is_none()
    }

    /// The fonts of a cell with this format that holds `value`: where in its text the part with
    /// each ends, and the font. There is more than one only if runs have fonts of their own.
    ///
    /// Seen in Excel for Mac: a text that fills its cell over and over, and one whose number
    /// format has a part for texts, are in one font, that of the cell. Declared, not seen: a
    /// format that has `@` alone there leaves a text as it is, and so its fonts.
    pub(super) fn fonts<'a>(&'a self, value: &'a CellValue) -> Vec<(usize, &'a Rc<CellFont>)> {
        let keeps = |format: &Rc<NumberFormat>| format.keeps_text() && format.text_color().is_none();
        match value {
            CellValue::Text(text) if !self.fills() && self.num_fmt.as_ref().is_none_or(keeps) => text.parts(&self.font),
            _ => vec![(usize::MAX, &self.font)],
        }
    }

    /// Whether an empty cell with this format shows.
    pub(crate) fn has_ink(&self) -> bool {
        self.fill.is_some() || self.borders.is_some() || self.table_lines.is_some()
    }

    /// Whether an empty cell with this format is a part of what is printed: it shows, or the text
    /// of a cell before it goes on in it.
    pub(super) fn prints_empty(&self) -> bool {
        self.has_ink() || matches!(self.horizontal, HorizontalAlignment::Fill | HorizontalAlignment::CenterContinuous)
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
        let CellFormat { num_fmt, font, fill, borders, table_lines, horizontal, indent, v_align, wrap, shrinks, turn, lean } = self;
        let CellFont { face: SheetFont { family, size_pt }, bold, italic, strikethrough, underline, vert_align, color } = &**font;
        feed_s(h, num_fmt.as_ref().map_or("", |f| f.code()));
        byte(h, *bold as u8);
        byte(h, *italic as u8);
        byte(h, *strikethrough as u8);
        feed_f(h, *size_pt);
        feed_s(h, family);
        feed_s(h, color);
        match fill.as_deref() {
            None => feed_s(h, ""),
            Some(CellFill::Solid(color)) => feed_s(h, color),
            Some(CellFill::Pattern(pixels, front, back)) => {
                feed_f(h, f64::from(*pixels));
                feed_s(h, front);
                feed_s(h, back);
            }
            Some(CellFill::Linear(stops, degree)) => {
                feed_f(h, *degree);
                for (position, color) in stops {
                    feed_f(h, *position);
                    feed_s(h, color);
                }
            }
        }
        for (side, edge) in borders.as_deref().unwrap_or(&Default::default()).iter().enumerate() {
            match edge {
                Some(Edge { width_px, color, dash, style }) => {
                    byte(h, 1 + side as u8 / 4);
                    feed_f(h, *width_px);
                    feed_s(h, color);
                    dash.iter().flatten().for_each(|part| feed_f(h, *part));
                    if *style == LineStyle::Double {
                        byte(h, 3);
                    }
                }
                None if side < 4 => byte(h, 0),
                None => {}
            }
        }
        for (side, edge) in table_lines.iter().flat_map(|lines| lines.iter().enumerate()) {
            if let Some(Edge { width_px, color, style, .. }) = edge {
                byte(h, 32 + side as u8);
                feed_f(h, *width_px);
                feed_s(h, color);
                byte(h, (*style == LineStyle::Double) as u8);
            }
        }
        byte(h, *horizontal as u8);
        byte(h, *v_align as u8);
        if *wrap {
            byte(h, 1);
        }
        if *shrinks {
            byte(h, 3);
        }
        if let Some(turn) = turn {
            byte(h, 5);
            byte(h, if let Turn::By(degrees) = turn { *degrees as u8 } else { 0 });
        }
        if lean.is_some() {
            byte(h, 6);
        }
        if *indent > 0 {
            byte(h, 4);
            byte(h, *indent);
        }
        if *underline != UnderlineStyle::None {
            byte(h, 8 + *underline as u8);
        }
        if *vert_align != VertAlign::Baseline {
            byte(h, 16 + *vert_align as u8);
        }
    }
}

/// The most formats, fonts, fills, borders and differential formats that are read, each. Excel has
/// 65,490 cell formats at most. What names a later one names none that is there.
pub(super) const MAX_RECORDS: usize = 1 << 16;

/// The most bytes of number format codes that are read. A code can take thirty
/// times its length, and each format can name a long one of its own. A number
/// whose code comes after so many is written as in General.
const MAX_CODES: usize = 1 << 20;

/// The formats of a workbook, by their place in the file. There is at least
/// one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CellFormats {
    list: Vec<(Rc<CellFormat>, u32)>,
    /// The differential formats (§18.8.15), which the rules of the sheets name.
    pub(super) dxfs: Vec<Rc<Dxf>>,
    /// [`ColorCtx::indexed`].
    palette: Vec<String>,
    /// The font of the Normal style.
    pub(super) normal: Rc<CellFont>,
    pub(super) run_fonts: RunFonts,
    /// The furthest that a cell slants to either side for each pixel up, 0 if none does.
    pub(super) furthest_lean: f64,
    /// Whether the dates of the workbook count from 1904 (§18.2.28).
    pub(super) date1904: bool,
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
    ///
    /// With each goes which of its parts are its own ([`Self::shared`]): those that are not
    /// as in the Normal style. Measured in Excel for Mac: a cell in a table keeps them and
    /// takes the others from the table's style. The colour of its text is told by how the file
    /// writes it, not by what it comes to: black as `@rgb` is the cell's own where the
    /// Normal style has the theme's black. `<b val="0"/>` is as no `<b>` at all. That was seen
    /// of the colour, bold text and the fill, and the other parts are inferred from it.
    ///
    /// The dates of the workbook count from 1904 if `date1904` (§18.2.28).
    ///
    /// `theme` is the theme part, or nothing.
    pub(crate) fn read(stylesheet: &Stylesheet, normal: &SheetFont, colors: &ColorCtx, theme: &str, date1904: bool) -> Self {
        let run_fonts = RunFonts::new(normal, colors, theme_faces(theme));
        let fonts = shared(stylesheet.fonts.as_ref().map(|l| &l.font), |f| Some(Rc::new(CellFont::read(f, normal, colors))));
        let patterns = Cell::new(MOST_PATTERNS);
        let fills = shared(stylesheet.fills.as_ref().map(|l| &l.fill), |f| CellFill::read(f, colors, &patterns).map(Rc::new));
        let borders = shared(stylesheet.borders.as_ref().map(|l| &l.border), |b| cell_borders(b, colors).map(Rc::new));
        let mut codes = NumberFormats::new(stylesheet, date1904);
        let normal = Rc::new(CellFont::read(&Font::default(), normal, colors));
        let not_aligned = CellAlignment::default();
        let mut format = |xf: &Format| {
            let alignment = xf.alignment().unwrap_or(&not_aligned);
            let borders = named(&borders, xf.border_id());
            let turn = Turn::read(alignment);
            CellFormat {
                num_fmt: codes.get(xf.number_format_id()),
                font: named(&fonts, xf.font_id()).unwrap_or_else(|| normal.clone()),
                fill: named(&fills, xf.fill_id()),
                lean: slant::lean(turn, borders.as_deref()),
                borders,
                table_lines: None,
                horizontal: alignment.horizontal.unwrap_or(HorizontalAlignment::General),
                indent: indent(alignment),
                v_align: valign_from_sml(alignment.vertical_alignment()),
                wrap: wraps(alignment),
                shrinks: alignment.shrink_to_fit == Some(true),
                turn,
            }
        };
        // The colour of text as the file writes it, if the font is there that is to say it.
        let color = |xf: &Format| {
            let font = stylesheet.fonts.as_ref()?.font.get(xf.font_id() as usize)?;
            Some(font.font_color().map(|c| (c.auto, c.indexed, &c.rgb, c.theme, c.tint)))
        };
        let no_xf = Format::default();
        let normal_xf = normal_xf(stylesheet).unwrap_or(&no_xf);
        let (usual, usual_color) = (format(normal_xf), color(normal_xf).flatten());
        let mut record = |xf: &Format| {
            let format = format(xf);
            let (font, usual_font) = (&format.font, &usual.font);
            let own = [
                (Part::COLOR, color(xf).is_some_and(|color| color != usual_color)),
                (Part::BOLD, font.bold != usual_font.bold),
                (Part::ITALIC, font.italic != usual_font.italic),
                (Part::STRIKETHROUGH, font.strikethrough != usual_font.strikethrough),
                (Part::UNDERLINE, font.underline != usual_font.underline),
                (Part::VERT_ALIGN, font.vert_align != usual_font.vert_align),
                (Part::FAMILY, font.face.family != usual_font.face.family),
                (Part::SIZE, font.face.size_pt != usual_font.face.size_pt),
                (Part::NUM_FMT, format.num_fmt != usual.num_fmt),
                (Part::FILL, format.fill != usual.fill),
            ];
            (Rc::new(format), own.into_iter().filter(|(_, is_own)| *is_own).map(|(bit, _)| bit).sum())
        };
        let xfs = stylesheet.cell_xfs.iter().flat_map(|l| &l.xf);
        let mut list: Vec<_> = xfs.take(MAX_RECORDS).map(&mut record).collect();
        if list.is_empty() {
            list.push(record(&no_xf));
        }
        let dxfs = stylesheet.dxfs.iter().flat_map(|l| &l.dxf).take(MAX_RECORDS);
        let dxfs = dxfs.map(|dxf| Rc::new(Dxf::read(dxf, colors, &patterns, &mut codes))).collect();
        let furthest_lean = list.iter().filter_map(|(format, _)| format.lean).fold(0.0, |far: f64, lean| far.max(lean.abs()));
        CellFormats { list, dxfs, furthest_lean, palette: colors.indexed.clone(), normal, run_fonts, date1904, broken: BrokenLines::default() }
    }

    /// The place of the format a cell names with `@s`, which is 0 where it
    /// names none (§18.3.1.4), or none that is there.
    pub(crate) fn place(&self, s: Option<u32>) -> u16 {
        s.filter(|&s| (s as usize) < self.list.len()).and_then(|s| s.try_into().ok()).unwrap_or(0)
    }

    pub(crate) fn get(&self, place: u16) -> &CellFormat {
        &self.shared(place).0
    }

    /// The format, and the bits ([`Part`]) of what in it is its own.
    pub(super) fn shared(&self, place: u16) -> &(Rc<CellFormat>, u32) {
        &self.list[usize::from(place)]
    }

    /// The colour at a place that a section of a number format names. It goes
    /// before the colour of the font: "To set the text color for a section of the
    /// format" (§18.8.31), so it is for some of the values, and the font's for all.
    /// Declared, not measured in Excel.
    pub(super) fn section_color(&self, place: u8) -> Option<&str> {
        section_color(place, &self.palette)
    }

    /// Whether the font of a format is larger than that of the Normal style, for
    /// which the default height of a row is made.
    pub(super) fn is_large(&self, place: u16) -> bool {
        self.get(place).font.face.size_pt > self.normal.face.size_pt
    }

    /// The pixels of one step of an indent: "3 space widths (of the normal style
    /// font)" (§18.8.1). A space counts in whole pixels here, as a digit does for the
    /// width of a column. So the pictures in the standard have it (§18.18.40), where a
    /// step is 9 pixels in Calibri 11.
    pub(super) fn indent_px<'f>(&self, fonts: &'f FontCache, faces: &FaceCache<'f>) -> f64 {
        let family = resolve_font_with_fallbacks(&self.normal.face.family, fonts);
        let ruler = Ruler::new(&self.normal, &family, fonts, faces);
        // About that of most fonts as long as none is loaded.
        let space = if ruler.font.is_some() { ruler.advances(" ", false)[0] } else { pt_to_px(ruler.font_pt) / 4.0 };
        3.0 * space.round()
    }

    /// Whether a cell of a format can need a row that is higher than the default.
    pub(super) fn can_raise(&self, place: u16) -> bool {
        let format = self.get(place);
        format.wrap || format.turn.is_some() || self.is_large(place)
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
        Self::read(&Stylesheet::default(), &SheetFont::default(), &ColorCtx::default(), "", false)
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
pub(super) struct NumberFormats<'a> {
    /// The codes of the file by `numFmtId` (§18.8.30), the first where two have
    /// the same.
    codes: HashMap<u32, &'a str>,
    by_id: HashMap<u32, Option<Rc<NumberFormat>>>,
    /// How many bytes of codes are still read ([`MAX_CODES`]).
    left: usize,
    date1904: bool,
}

impl<'a> NumberFormats<'a> {
    pub(super) fn new(stylesheet: &'a Stylesheet, date1904: bool) -> Self {
        let mut codes = HashMap::new();
        for nf in stylesheet.num_fmts.iter().flat_map(|l| &l.num_fmt) {
            codes.entry(nf.number_format_id).or_insert(nf.format_code.as_str());
        }
        NumberFormats { codes, by_id: HashMap::new(), left: MAX_CODES, date1904 }
    }

    /// `None` for General, and for an id that has no code.
    fn get(&mut self, id: u32) -> Option<Rc<NumberFormat>> {
        if id == 0 {
            return None;
        }
        if let Some(read) = self.by_id.get(&id) {
            return read.clone();
        }
        let code = numfmt::resolve_format_code(id, self.codes.get(&id).map(|code| (id, *code)));
        let format = code.and_then(|code| self.read(&code));
        self.by_id.insert(id, format.clone());
        format
    }

    /// The one with a `code`, unless it is too long to be read.
    pub(super) fn read(&mut self, code: &str) -> Option<Rc<NumberFormat>> {
        self.left = self.left.checked_sub(code.len())?;
        Some(Rc::new(NumberFormat::parse(code).with_1904(self.date1904)))
    }
}

fn cell_borders(border: &Border, colors: &ColorCtx) -> Option<CellBorders> {
    // One line style for both diagonals (§18.8.13). Without a direction there is none,
    // as measured in Excel for Mac.
    let diagonal = |drawn: bool| border.diagonal_border().filter(|_| drawn);
    let (up, down) = (diagonal(border.is_diagonal_up()), diagonal(border.is_diagonal_down()));
    let sides = [border.left_border(), border.right_border(), border.top_border(), border.bottom_border(), up, down];
    let edges = sides.map(|side| side.and_then(|b| border_edge(b, colors)));
    edges.iter().any(Option::is_some).then_some(edges)
}

pub(super) fn border_edge(side: &BorderProperties, colors: &ColorCtx) -> Option<Edge> {
    line(side.border_style()?, colors.or(side.border_color(), AUTOMATIC))
}

/// One line of a border: how wide it is, and how long its dashes and the gaps between
/// them are, in the pixels of the pictures in §18.18.3. A double line is two of a pixel
/// with one between them.
///
/// Declared: the dashes of `slantDashDot` are cut straight. A hair line is as thin as
/// the screen can draw it, so on a finer one it is thinner than a thin line.
pub(super) fn line(style: BorderStyle, color: String) -> Option<Edge> {
    use BorderStyle as B;
    let (width_px, dash): (f64, &[f64]) = match style {
        B::None => return None,
        B::Hair => (0.5, &[1.0, 1.0]),
        B::Thin | B::Double => (1.0, &[]),
        B::Dotted => (1.0, &[2.0, 2.0]),
        B::Dashed => (1.0, &[3.0, 1.0]),
        B::DashDot => (1.0, &[9.0, 3.0, 3.0, 3.0]),
        B::DashDotDot => (1.0, &[9.0, 3.0, 3.0, 3.0, 3.0, 3.0]),
        B::Medium => (2.0, &[]),
        B::MediumDashed => (2.0, &[9.0, 3.0]),
        B::MediumDashDot => (2.0, &[9.0, 3.0, 3.0, 3.0]),
        B::MediumDashDotDot => (2.0, &[9.0, 3.0, 3.0, 3.0, 3.0, 3.0]),
        B::SlantDashDot => (2.0, &[10.0, 2.0, 4.0, 2.0]),
        B::Thick => (3.0, &[]),
    };
    let style = if style == B::Double { LineStyle::Double } else { LineStyle::Single };
    let dash = (!dash.is_empty()).then(|| dash.to_vec());
    Some(Edge { width_px, color, dash, style })
}

/// [`CellFormat::indent`]. "Only left, right, and distributed horizontal alignments
/// are supported" (§18.8.1). Excel for Mac keeps that of a cell in General too, as
/// measured. Declared, as it was not seen how that is drawn: such a value goes in from
/// the side it stands at. A program that writes an indent and no alignment means it to
/// be seen. More steps than a byte holds, 2,300 pixels, count as so many.
fn indent(alignment: &CellAlignment) -> u8 {
    use HorizontalAlignment as H;
    match alignment.horizontal {
        Some(H::Center | H::CenterContinuous | H::Fill | H::Justify) => 0,
        _ => alignment.indent.unwrap_or(0).min(255) as u8,
    }
}

/// Whether a cell with this alignment breaks its text into lines. What spreads
/// the lines of a text does so too, without `@wrapText`: `justify` is about
/// "each line of the wrapped text in a cell" and `distributed` about "each line
/// of text inside the cell" (§18.18.40, §18.18.88). Declared, not measured in
/// Excel.
fn wraps(alignment: &CellAlignment) -> bool {
    use HorizontalAlignment as H;
    use VerticalAlignment as V;
    alignment.wrap_text.unwrap_or(false)
        || matches!(alignment.horizontal_alignment(), Some(H::Justify | H::Distributed))
        || matches!(alignment.vertical_alignment(), Some(V::Justify | V::Distributed))
}

/// §18.18.88: at the foot of the cell where the file says nothing.
fn valign_from_sml(v: Option<VerticalAlignment>) -> VAlign {
    use VerticalAlignment as V;
    match v {
        None | Some(V::Bottom) => VAlign::Bottom,
        Some(V::Center) => VAlign::Middle,
        Some(V::Top) => VAlign::Top,
        Some(V::Justify) => VAlign::Spread,
        Some(V::Distributed) => VAlign::SpreadMiddle,
    }
}
