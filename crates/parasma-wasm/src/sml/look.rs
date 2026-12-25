//! What is laid over the format of a cell: the differential formats of a table's style and
//! of the rules that are for the cell.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use ooxml_sml::ext::BorderExt;
use ooxml_sml::types::{BooleanProperty, DifferentialFormat, Font, UnderlineStyle, VerticalAlignRun};

use crate::engine::border::Edge;
use crate::engine::color::rgb_hex;
use crate::engine::numfmt::NumberFormat;
use crate::engine::paint::VertAlign;

use super::fill::CellFill;
use super::format::{border_edge, CellBorders, CellFont, CellFormat, CellFormats, NumberFormats, AUTOMATIC};
use super::model::{face_name, font_size, ColorCtx};
use super::rules::{Rules, Says, Shown};
use super::table::{Spot, Tables};

/// Something that a differential format says of the look of a range of cells.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Part {
    /// The colour of text, `#RRGGBB`.
    Color(String),
    Bold(bool),
    Italic(bool),
    Strikethrough(bool),
    Underline(UnderlineStyle),
    VertAlign(VertAlign),
    Family(String),
    /// In points.
    Size(f64),
    NumFmt(Rc<NumberFormat>),
    /// `None` takes the cell's fill away.
    Fill(Option<Rc<CellFill>>),
    /// The line at the left (0), the right, the top or the bottom of the range, or the one
    /// down (4, §18.8.44) or across (5, §18.8.25) between its cells.
    Line(usize, Edge),
}

impl Part {
    // What is there once in a cell has a bit each. The lowest four are its sides.
    pub(super) const COLOR: u32 = 1 << 4;
    pub(super) const BOLD: u32 = 1 << 5;
    pub(super) const FILL: u32 = 1 << 6;
    pub(super) const ITALIC: u32 = 1 << 7;
    pub(super) const STRIKETHROUGH: u32 = 1 << 8;
    pub(super) const UNDERLINE: u32 = 1 << 9;
    pub(super) const VERT_ALIGN: u32 = 1 << 10;
    pub(super) const FAMILY: u32 = 1 << 11;
    pub(super) const SIZE: u32 = 1 << 12;
    pub(super) const NUM_FMT: u32 = 1 << 13;

    /// The bit of what this is about in a cell that is a range of its own. No line is between
    /// the cells of such a range.
    fn bit(&self) -> u32 {
        match self {
            Part::Color(_) => Part::COLOR,
            Part::Bold(_) => Part::BOLD,
            Part::Fill(_) => Part::FILL,
            Part::Italic(_) => Part::ITALIC,
            Part::Strikethrough(_) => Part::STRIKETHROUGH,
            Part::Underline(_) => Part::UNDERLINE,
            Part::VertAlign(_) => Part::VERT_ALIGN,
            Part::Family(_) => Part::FAMILY,
            Part::Size(_) => Part::SIZE,
            Part::NumFmt(_) => Part::NUM_FMT,
            Part::Line(side @ 0..4, _) => 1 << side,
            Part::Line(..) => 0,
        }
    }

    /// What a `<font>` (§18.8.22) says.
    ///
    /// §18.8.2: `<b/>` without `@val` means bold. The parser's own `is_bold` takes it for the
    /// opposite.
    pub(super) fn of_font(font: &Font, colors: &ColorCtx) -> impl Iterator<Item = Part> {
        let on = |prop: &Option<Box<BooleanProperty>>| prop.as_ref().map(|prop| prop.value.unwrap_or(true));
        let parts = [
            font.color.as_deref().map(|color| Part::Color(colors.or(Some(color), AUTOMATIC))),
            on(&font.b).map(Part::Bold),
            on(&font.i).map(Part::Italic),
            on(&font.strike).map(Part::Strikethrough),
            font.u.as_ref().map(|u| Part::Underline(u.value.unwrap_or(UnderlineStyle::Single))),
            font.vert_align.as_ref().map(|v| {
                Part::VertAlign(match v.value {
                    VerticalAlignRun::Superscript => VertAlign::Superscript,
                    VerticalAlignRun::Subscript => VertAlign::Subscript,
                    VerticalAlignRun::Baseline => VertAlign::Baseline,
                })
            }),
            face_name(font).map(|name| Part::Family(name.to_string())),
            font_size(font).map(Part::Size),
        ];
        parts.into_iter().flatten()
    }
}

/// A differential format (§18.8.14): what it says, each thing once.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct Dxf(pub(super) Vec<Part>);

impl Dxf {
    /// A record of the file. `patterns` is as in [`CellFill::read`].
    ///
    /// Measured in Excel for Mac: a rule gives a cell the face and the size of its font, and
    /// a number format of its own. That a table's style does too is inferred.
    ///
    /// Declared: a side of the border without a line says nothing, as such a format is "on
    /// top of or in addition to" the one below (§18.8.15). What Excel makes of it was not
    /// seen. Diagonal lines and the protection are not read, and nor is the alignment, which
    /// Excel does not use either.
    pub(super) fn read(dxf: &DifferentialFormat, colors: &ColorCtx, patterns: &Cell<usize>, codes: &mut NumberFormats) -> Self {
        let mut parts: Vec<Part> = dxf.font.iter().flat_map(|font| Part::of_font(font, colors)).collect();
        parts.extend(dxf.num_fmt.as_ref().and_then(|format| codes.read(&format.format_code)).map(Part::NumFmt));
        parts.extend(dxf.fill.as_ref().and_then(|fill| CellFill::read_dxf(fill, colors, patterns)).map(|fill| Part::Fill(fill.map(Rc::new))));
        if let Some(border) = &dxf.border {
            let sides = [border.left_border(), border.right_border(), border.top_border(), border.bottom_border()];
            let lines = sides.into_iter().chain([border.vertical.as_deref(), border.horizontal.as_deref()]);
            parts.extend(lines.enumerate().filter_map(|(place, line)| Some(Part::Line(place, border_edge(line?, colors)?))));
        }
        Dxf(parts)
    }

    /// What a colour scale can say: the fill of a cell.
    pub(super) fn of_scale() -> Self {
        Dxf(vec![Part::Fill(None)])
    }

    /// The bits of what it has a part for.
    fn bits(&self) -> u32 {
        self.0.iter().fold(0, |bits, part| bits | part.bit())
    }
}

impl CellFont {
    /// Makes it as `part` says, if that is about a font.
    pub(super) fn set(&mut self, part: &Part) {
        match part {
            Part::Color(color) => self.color.clone_from(color),
            Part::Bold(on) => self.bold = *on,
            Part::Italic(on) => self.italic = *on,
            Part::Strikethrough(on) => self.strikethrough = *on,
            Part::Underline(style) => self.underline = *style,
            Part::VertAlign(align) => self.vert_align = *align,
            Part::Family(name) => self.face.family.clone_from(name),
            Part::Size(size) => self.face.size_pt = *size,
            Part::NumFmt(_) | Part::Fill(_) | Part::Line(..) => {}
        }
    }
}

impl CellFormat {
    /// The lines at the sides of a cell with this look that are not those of its `plain`
    /// format: what rules have laid over it.
    pub(super) fn ruled_lines(&self, plain: &CellFormat) -> [Option<Edge>; 4] {
        let line = |format: &CellFormat, side: usize| format.borders.as_ref().and_then(|borders| borders[side].clone());
        std::array::from_fn(|side| line(self, side).filter(|_| line(self, side) != line(plain, side)))
    }

    /// Lays `dxf` over this format, all but the parts whose bits are `closed`, and closes
    /// those that it has. So the strongest one is laid first. `rim` says which sides of the
    /// cell are at the left, the right, the top and the bottom of the range that it is for,
    /// and `lines` where its lines go.
    fn lay(&mut self, dxf: &Dxf, rim: [bool; 4], closed: &mut u32, lines: fn(&mut Self) -> &mut Option<Rc<CellBorders>>) {
        for part in &dxf.0 {
            if let Part::Line(place, edge) = part {
                for (side, at_rim) in rim.into_iter().enumerate() {
                    if *place == (if at_rim { side } else { 4 + side / 2 }) && *closed >> side & 1 == 0 {
                        *closed |= 1 << side;
                        Rc::make_mut(lines(self).get_or_insert_default())[side] = Some(edge.clone());
                    }
                }
            } else if *closed & part.bit() == 0 {
                *closed |= part.bit();
                match part {
                    Part::NumFmt(format) => self.num_fmt = Some(format.clone()),
                    Part::Fill(fill) => self.fill.clone_from(fill),
                    part => Rc::make_mut(&mut self.font).set(part),
                }
            }
        }
    }
}

/// Looks by the format of a cell and its place in a table.
type ByFormat = HashMap<(u16, Option<(u16, Spot)>), Rc<CellFormat>>;

/// Makes the looks of the cells in a part of a sheet. Those that are alike share one.
pub(super) struct Looks<'a> {
    formats: &'a CellFormats,
    tables: &'a Tables,
    rules: &'a Rules,
    /// By the rules that show.
    made: HashMap<Vec<Shown>, ByFormat>,
}

impl<'a> Looks<'a> {
    pub(super) fn new(formats: &'a CellFormats, tables: &'a Tables, rules: &'a Rules) -> Self {
        Looks { formats, tables, rules, made: HashMap::new() }
    }

    /// The look of the cell in a row and a column that has the format at the place
    /// `format`, and the number `table` of the table that it is in, if any. `ruled` are the
    /// rules that show in it.
    ///
    /// Measured in Excel for Mac: a rule goes over the table and over what is the cell's own.
    /// Of several each gives the parts that no stronger one has.
    pub(super) fn of(&mut self, format: u16, table: Option<u16>, ruled: &[Shown], (row, col): (u32, u32)) -> Rc<CellFormat> {
        let (plain, own) = self.formats.shared(format);
        if table.is_none() && ruled.is_empty() {
            return plain.clone();
        }
        let place = table.map(|number| (number, self.tables.spot(number, row, col)));
        let make = || {
            let mut look = CellFormat::clone(plain);
            if let Some((number, spot)) = place {
                let mut closed = *own;
                for (dxf, rim) in self.tables.style(number).looks.iter().zip(spot).rev() {
                    if let (Some(dxf), Some(rim)) = (dxf, rim) {
                        look.lay(dxf, rim, &mut closed, |look| &mut look.table_lines);
                    }
                }
            }
            let mut closed = 0;
            for &(rule, says) in ruled {
                let dxf = self.rules.format(rule);
                let mut lay = |dxf: &Dxf| look.lay(dxf, [true; 4], &mut closed, |look| &mut look.borders);
                match says {
                    Says::Met => lay(dxf),
                    Says::Ground(color) => {
                        let [red, green, blue] = color.map(f64::from);
                        lay(&Dxf(vec![Part::Fill(Some(Rc::new(CellFill::Solid(rgb_hex(red, green, blue)))))]));
                    }
                    Says::Unknown => closed |= dxf.bits(),
                }
            }
            Rc::new(look)
        };
        let made = match self.made.get_mut(ruled) {
            Some(made) => made,
            None => self.made.entry(ruled.to_vec()).or_default(),
        };
        made.entry((format, place)).or_insert_with(make).clone()
    }
}
