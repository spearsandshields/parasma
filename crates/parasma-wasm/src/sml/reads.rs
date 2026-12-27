//! The cells that the rules of a page read, and how much of that there can be.
//!
//! Most of them are in the rows of the page, which are at hand. The others can be in any row
//! of any sheet. Each of those rows is read alone and once for a page, and the workbook keeps
//! the last ones ([`Kept`]) for the next frame. They have a place of their own there, so that
//! a rule cannot drive out the rows that the pages themselves are made of.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use super::formula::{Cells, Totals};
use super::merges::MergeRegion;
use super::model::{CellValue, RowData, MAX_ADDRESSABLE_COL};
use super::points::Points;
use super::twice::Twice;

/// How many steps may go into finding the rules that are for the cells of one page and into
/// working out their formulas, and how many into reading the letters of texts and the rows
/// that are not on the page, each a tenth of a second or two. Declared: past them it is not
/// known whether a cell meets a rule. What a page shows does not hang on which pages were
/// seen before, as a row that is kept costs as much as one that is not.
const MOST_STEPS: usize = 1 << 22;
const MOST_LETTERS: usize = 1 << 25;

/// What it costs in letters to look for a row, to begin to read one, and to read a byte of it.
const LOOKED_FOR: usize = 64;
const BEGUN: usize = 4096;
const READ: usize = 8;

/// The most values that a workbook keeps of rows that rules have read, more than there can
/// be in those of one page.
const MOST_KEPT: usize = 1 << 19;

/// What the cells of a row hold, each with its column, from left to right. Those that hold
/// nothing are left out.
pub(crate) type Values = Rc<[(u32, CellValue)]>;

/// What a rule goes by of the cells in its areas.
#[derive(Debug, PartialEq)]
pub(crate) enum Found {
    Points(Points),
    Twice(Twice),
}

/// That of all rules of a sheet that go by any, each at the place of its rule.
pub(crate) type AllFound = Rc<[Option<Found>]>;

/// What the rules and the sparklines of a page read of its workbook besides the rows at hand.
pub(crate) trait Book {
    /// How many bytes the file has for a row of the sheet at a place, 0 if it does not
    /// write it.
    fn row_size(&self, sheet: usize, row: u32) -> usize;

    fn row_values(&self, sheet: usize, row: u32) -> Values;

    /// What the rules of a sheet go by.
    fn found(&self, sheet: usize) -> AllFound;

    /// The serial number of the time now, if that is known.
    fn now(&self) -> Option<f64>;

    /// The name of its file, empty if that is not known.
    fn file_name(&self) -> &str {
        ""
    }

    /// Finds out what the sparklines of a sheet show, if that is not known yet.
    fn work_out_sparks(&self, sheet: usize);
}

/// None at all, for a sheet that is alone.
impl Book for () {
    fn row_size(&self, _: usize, _: u32) -> usize {
        0
    }

    fn row_values(&self, _: usize, _: u32) -> Values {
        Rc::default()
    }

    fn found(&self, _: usize) -> AllFound {
        Rc::default()
    }

    fn now(&self) -> Option<f64> {
        None
    }

    fn work_out_sparks(&self, _: usize) {}
}

/// The rows that the rules of a workbook have read last.
#[derive(Default)]
pub(crate) struct Kept {
    rows: HashMap<(usize, u32), Values>,
    /// How many values and rows there are in all.
    size: usize,
}

impl Kept {
    pub(crate) fn get_or_read(&mut self, place: (usize, u32), read: impl FnOnce() -> Values) -> Values {
        if let Some(values) = self.rows.get(&place) {
            return values.clone();
        }
        let values = read();
        self.size += 1 + values.len();
        if self.size > MOST_KEPT {
            self.rows.clear();
            self.size = 1 + values.len();
        }
        self.rows.insert(place, values.clone());
        values
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }
}

/// What the formulas of a page read.
pub(crate) struct Reads<'a> {
    /// The place of the sheet in the workbook.
    sheet: usize,
    /// The rows of the sheet that are at hand.
    row_at: &'a dyn Fn(u32) -> Option<&'a RowData>,
    book: &'a dyn Book,
    date1904: bool,
    now: Option<f64>,
    /// The other rows that were asked for, `None` for one that was too much to read.
    others: RefCell<HashMap<(usize, u32), Option<Values>>>,
    /// What the ranges come to that were asked for. Often each cell asks for the same one.
    totals: RefCell<HashMap<(usize, MergeRegion), Result<Totals, CellValue>>>,
    /// What the rules of the sheet go by, once a cell has asked for it.
    found: OnceCell<AllFound>,
    /// What is left of [`MOST_STEPS`] and of [`MOST_LETTERS`].
    steps: Cell<usize>,
    letters: Cell<usize>,
}

impl<'a> Reads<'a> {
    pub(crate) fn new(sheet: usize, row_at: &'a dyn Fn(u32) -> Option<&'a RowData>, book: &'a dyn Book, date1904: bool) -> Self {
        Reads {
            sheet,
            row_at,
            book,
            date1904,
            now: book.now(),
            others: RefCell::default(),
            totals: RefCell::default(),
            found: OnceCell::new(),
            steps: Cell::new(MOST_STEPS),
            letters: Cell::new(MOST_LETTERS),
        }
    }

    fn found(&self, rule: u16) -> Option<&Found> {
        self.found.get_or_init(|| self.book.found(self.sheet)).get(usize::from(rule))?.as_ref()
    }

    /// Where the points are of the rule at a place of the sheet.
    pub(crate) fn points(&self, rule: u16) -> &Points {
        if let Some(Found::Points(points)) = self.found(rule) { points } else { &Err(CellValue::Unknown) }
    }

    /// Whether the cell in a row and a column, one that holds something, does so more than once
    /// in the areas of the rule at a place of the sheet. `None` if that is not known.
    pub(crate) fn is_twice(&self, rule: u16, at: (u32, u32)) -> Option<bool> {
        if let Found::Twice(twice) = self.found(rule)? { twice.has(at) } else { None }
    }
}

/// What is in the column `col` of `cells`, which `of` gives as those of [`Values`] are, as
/// [`Cells::value`] has it.
fn value_at<T>(cells: &[T], col: u32, of: impl Fn(&T) -> (u32, &CellValue)) -> (CellValue, u32) {
    match cells.get(cells.partition_point(|cell| of(cell).0 < col)).map(of) {
        Some((at, value)) if at == col => (value.clone(), col),
        next => (CellValue::Empty, next.map_or(MAX_ADDRESSABLE_COL, |(next, _)| next - 1)),
    }
}

impl Cells for Reads<'_> {
    fn value(&self, sheet: usize, (row, col): (u32, u32)) -> (CellValue, u32) {
        if let Some(row) = Some(row).filter(|_| sheet == self.sheet).and_then(self.row_at) {
            return value_at(&row.cells, col, |cell| (cell.col, &cell.value));
        }
        let mut others = self.others.borrow_mut();
        let values = others.entry((sheet, row)).or_insert_with(|| {
            let size = self.book.row_size(sheet, row);
            let cost = LOOKED_FOR + if size > 0 { BEGUN + READ * size } else { 0 };
            self.spend(0, cost).then(|| if size > 0 { self.book.row_values(sheet, row) } else { Rc::default() })
        });
        match values {
            Some(values) => value_at(values, col, |(at, value)| (*at, value)),
            None => (CellValue::Unknown, MAX_ADDRESSABLE_COL),
        }
    }

    fn now(&self) -> Option<f64> {
        self.now
    }

    fn date1904(&self) -> bool {
        self.date1904
    }

    fn spend(&self, steps: usize, letters: usize) -> bool {
        let left = self.steps.get().checked_sub(steps).zip(self.letters.get().checked_sub(letters));
        if let Some((steps, letters)) = left {
            self.steps.set(steps);
            self.letters.set(letters);
        }
        left.is_some()
    }

    fn totals(&self, sheet: usize, range: MergeRegion) -> Result<Totals, CellValue> {
        if let Some(totals) = self.totals.borrow().get(&(sheet, range)) {
            return totals.clone();
        }
        let totals = Totals::of(self, sheet, range);
        self.totals.borrow_mut().insert((sheet, range), totals.clone());
        totals
    }
}
