//! What the names in a formula stand for: the sheets of a workbook, what it defines under a name
//! (§18.2.5), and the columns of its tables (§18.5.1.3).

use std::cell::Cell;
use std::rc::Rc;

use super::formula::folded;
use super::index::SheetIndex;
use super::merges::MergeRegion;
use super::WorkbookPart;

/// How many names are followed that each stand for the next.
pub(super) const MOST_NAMES: usize = 8;

/// The most letters that the formulas of all rules read in what names stand for, and what it
/// costs to look for one. A few names can grow into a formula without end if each asks for the
/// next one often. Declared: past them it is not known what a name stands for.
const MOST_LETTERS: usize = 1 << 20;
const LOOKED_FOR: usize = 64;

/// The cells of a table that its name stands for in a formula.
pub(super) struct NamedTable {
    /// The place of its sheet among those of [`Names`].
    pub(super) sheet: usize,
    /// The one that formulas have (§18.5.1.2 `@displayName`).
    pub(super) name: String,
    /// Those between its header and its total rows.
    pub(super) cells: MergeRegion,
    /// The names of its columns from the left.
    pub(super) columns: Vec<String>,
}

pub(super) struct Names<'a> {
    /// The name of each sheet, and its place in the workbook.
    sheets: Vec<(Rc<str>, usize)>,
    book: Option<&'a WorkbookPart>,
    tables: &'a [NamedTable],
    letters: Cell<usize>,
}

impl<'a> Names<'a> {
    /// Those of a workbook that has the sheets `indexes`.
    pub(super) fn new(indexes: &[SheetIndex], book: &'a WorkbookPart, tables: &'a [NamedTable]) -> Self {
        Names { book: Some(book), tables, ..Names::of_sheets(indexes.iter().map(|index| (index.name.clone(), index.place)).collect()) }
    }

    /// Those of sheets alone.
    pub(super) fn of_sheets(sheets: Vec<(Rc<str>, usize)>) -> Self {
        Names { sheets, book: None, tables: &[], letters: Cell::new(MOST_LETTERS) }
    }

    fn spend(&self, letters: usize) -> Option<()> {
        self.letters.set(self.letters.get().checked_sub(letters)?);
        Some(())
    }

    /// The place of the sheet with a name among those that have an index.
    pub(super) fn sheet(&self, name: &str) -> Option<usize> {
        self.sheets.iter().position(|(sheet, _)| folded(sheet).eq(folded(name)))
    }

    /// The formula that is defined under a name for the sheet at the place `sheet` of these.
    pub(super) fn defined(&self, name: &str, sheet: usize) -> Option<String> {
        self.spend(LOOKED_FOR)?;
        let formula = self.book?.stands_for(name, self.sheets.get(sheet)?.1)?;
        self.spend(formula.len())?;
        Some(formula)
    }

    /// The cells of a column of a table, and the place of their sheet.
    pub(super) fn column(&self, table: &str, column: &str) -> Option<(usize, MergeRegion)> {
        self.spend(LOOKED_FOR + self.tables.len())?;
        let table = self.tables.iter().find(|other| folded(&other.name).eq(folded(table)))?;
        self.spend(table.columns.len())?;
        let at = (table.cells.min_col..).zip(&table.columns).find(|(_, name)| folded(name).eq(folded(column)))?.0;
        Some((table.sheet, MergeRegion { min_col: at, max_col: at, ..table.cells }))
    }
}
