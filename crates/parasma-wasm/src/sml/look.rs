//! What is laid over the format of a cell: a differential format, and what of the cell's
//! own it leaves alone.

use std::collections::HashMap;
use std::rc::Rc;

use crate::engine::border::Edge;

use super::fill::CellFill;
use super::format::{CellFormat, CellFormats};
use super::table::{Spot, Tables};

/// A differential format (§18.8.14): the parts that it has, of the look of a range of
/// cells.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct Dxf {
    /// The colour of text.
    pub(super) color: Option<String>,
    pub(super) bold: Option<bool>,
    pub(super) fill: Option<Rc<CellFill>>,
    /// The lines at the left, the right, the top and the bottom of the range, then those
    /// down (§18.8.44) and across (§18.8.25) between its cells.
    pub(super) lines: [Option<Edge>; 6],
}

/// Which parts of a format are its own, not those of the workbook's Normal style
/// ([`CellFormats::read`]).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct Own {
    pub(super) color: bool,
    pub(super) bold: bool,
    pub(super) fill: bool,
}

impl CellFormat {
    /// Lays an element `dxf` of a table's style over this format, all but the parts that are
    /// the cell's `own`. `rim` says which sides of the cell are at the left, the right, the
    /// top and the bottom of the range that the element is for.
    fn lay(&mut self, dxf: &Dxf, rim: [bool; 4], own: &Own) {
        if let (Some(color), false) = (&dxf.color, own.color) {
            Rc::make_mut(&mut self.font).color.clone_from(color);
        }
        if let (Some(bold), false) = (dxf.bold, own.bold) {
            Rc::make_mut(&mut self.font).bold = bold;
        }
        if let (Some(fill), false) = (&dxf.fill, own.fill) {
            self.fill = Some(fill.clone());
        }
        for (side, at_rim) in rim.into_iter().enumerate() {
            let line = &dxf.lines[if at_rim { side } else { 4 + side / 2 }];
            if line.is_some() {
                Rc::make_mut(self.table_lines.get_or_insert_default())[side].clone_from(line);
            }
        }
    }
}

/// Makes the looks of the cells in a part of a sheet. Those that are alike share one.
pub(super) struct Looks<'a> {
    formats: &'a CellFormats,
    tables: &'a Tables,
    made: HashMap<(u16, u16, Spot), Rc<CellFormat>>,
}

impl<'a> Looks<'a> {
    pub(super) fn new(formats: &'a CellFormats, tables: &'a Tables) -> Self {
        Looks { formats, tables, made: HashMap::new() }
    }

    /// The look of the cell in a row and a column that has the format at the place
    /// `format`, and the number `table` of the table that it is in, if any.
    pub(super) fn of(&mut self, format: u16, table: Option<u16>, (row, col): (u32, u32)) -> Rc<CellFormat> {
        let (plain, own) = self.formats.shared(format);
        let Some(number) = table else { return plain.clone() };
        let (spot, style) = (self.tables.spot(number, row, col), self.tables.style(number));
        let make = || {
            let mut look = CellFormat::clone(plain);
            for (dxf, rim) in style.iter().zip(spot) {
                if let (Some(dxf), Some(rim)) = (dxf, rim) {
                    look.lay(dxf, rim, own);
                }
            }
            Rc::new(look)
        };
        self.made.entry((format, number, spot)).or_insert_with(make).clone()
    }
}
