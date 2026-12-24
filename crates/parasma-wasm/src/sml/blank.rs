//! The cells a sheet does not write, as far as they have a look: which format
//! each has, and where they lie on a page.
//!
//! A row or a column that is formatted as a whole says so in its own record
//! (§18.3.1.73, §18.3.1.13) and writes none of its cells. They are kept and
//! drawn as rectangles, so that a view costs no more than the cells written in
//! it and the `<col>` records over it, however far the format reaches.

use super::format::CellFormats;
use super::model::{CellModel, ColRun, RowData, MAX_ADDRESSABLE_COL};

/// The format of the cell of a row in column `col` where the sheet does not
/// write it, as its place in `formats`, and the last column up to which all have
/// it for the same reason. It is the row's own format, if it has one (`@s` with
/// `@customFormat`, §18.3.1.73), else that of the `<col>` over the cell
/// (`@style`, §18.3.1.13), else the first of the workbook, as for a cell that
/// names none (§18.3.1.4).
///
/// Measured in Excel for Mac: that the row goes before the column, and the first
/// format after both, so that its fill goes to the last cell of the sheet. The grid
/// shows it as far as one scrolls. Declared: on paper it ends with the cells that the
/// sheet has something in, and asks for no page of its own.
pub(crate) fn blank_format(row: Option<u16>, columns: &[ColRun], formats: &CellFormats, col: u32) -> (u16, u32) {
    if let Some(format) = row {
        return (format, MAX_ADDRESSABLE_COL);
    }
    match columns.get(columns.partition_point(|run| run.max < col)) {
        Some(run) if run.min <= col => (formats.place(run.style), run.max),
        Some(run) => (0, run.min - 1),
        None => (0, MAX_ADDRESSABLE_COL),
    }
}

/// The cells of `row` that the sheet writes, from left to right: none if it does
/// not write the row.
pub(crate) fn written(row: Option<&RowData>) -> &[CellModel] {
    row.map_or(&[], |row| &row.cells)
}

/// The format of the cell of `row` in column `col`, written or not, and the last
/// column up to which all have it for the same reason.
pub(crate) fn format_at(row: Option<&RowData>, columns: &[ColRun], formats: &CellFormats, col: u32) -> (u16, u32) {
    let cells = written(row);
    match cells.get(cells.partition_point(|cell| cell.col < col)) {
        Some(cell) if cell.col == col => (cell.format, col),
        next => {
            let (format, last) = blank_format(row.and_then(|row| row.format), columns, formats, col);
            (format, next.map_or(last, |cell| last.min(cell.col - 1)))
        }
    }
}

/// Cells next to each other that the sheet does not write, in rows of a page
/// that follow each other.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Blank {
    /// The first and the last of the page's rows.
    pub(crate) rows: (usize, usize),
    /// The first and the last column, 1-based.
    pub(crate) cols: (u32, u32),
    /// The format of their row, if it has one of its own ([`blank_format`]).
    pub(crate) row_format: Option<u16>,
}

/// Collects the [`Blank`]s of a page row by row, those that have a look.
pub(crate) struct Blanks<'a> {
    formats: &'a CellFormats,
    cols: (u32, u32),
    /// Whether a cell shows its column's format somewhere in `cols`.
    columns_show: bool,
    found: Vec<Blank>,
    /// Those of `found` in the last row that was added, from left to right.
    last_row: Vec<usize>,
}

impl<'a> Blanks<'a> {
    pub(crate) fn new(columns: &[ColRun], formats: &'a CellFormats, cols: (u32, u32)) -> Self {
        let mut next = cols.0;
        let mut columns_show = false;
        while next <= cols.1 && !columns_show {
            let (format, last) = blank_format(None, columns, formats, next);
            columns_show = formats.get(format).has_ink();
            next = last + 1;
        }
        Blanks { formats, cols, columns_show, found: Vec::new(), last_row: Vec::new() }
    }

    /// Whether `row` can have a cell to add: `None` is a row the sheet does not write.
    pub(crate) fn show(&self, row: Option<&RowData>) -> bool {
        row.and_then(|row| row.format).map_or(self.columns_show, |format| self.formats.get(format).has_ink())
    }

    /// Add cells of the row that is number `place` of the page and has the format
    /// `row_format`, if any: all but those `taken`, which the sheet writes or a
    /// merged region covers.
    pub(crate) fn add(&mut self, place: usize, row_format: Option<u16>, taken: &[bool]) {
        let above = std::mem::take(&mut self.last_row);
        let mut next = self.cols.0;
        for same in taken.chunk_by(|a, b| a == b) {
            let cols = (next, next + same.len() as u32 - 1);
            next = cols.1 + 1;
            if same[0] {
                continue;
            }
            // The same cells of the row above are one rectangle with these.
            let one = above.binary_search_by_key(&cols.0, |&blank| self.found[blank].cols.0).ok().map(|i| above[i]);
            let goes_on = |blank: &usize| {
                let blank = &self.found[*blank];
                blank.cols == cols && blank.row_format == row_format && blank.rows.1 + 1 == place
            };
            let blank = one.filter(goes_on).unwrap_or_else(|| {
                self.found.push(Blank { rows: (place, place), cols, row_format });
                self.found.len() - 1
            });
            self.found[blank].rows.1 = place;
            self.last_row.push(blank);
        }
    }

    pub(crate) fn found(self) -> Vec<Blank> {
        self.found
    }
}
