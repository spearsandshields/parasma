//! The tables of a sheet (§18.5.1.2) and which cells each part of their styles is for. Its pivot
//! tables ([`pivot`](super::pivot)) are among them, as their styles are of the same kind.

use std::collections::HashMap;
use std::rc::Rc;

use crate::engine::opc;
use crate::engine::raw_xml::decode_char_refs;

use super::filter::{Filter, Filters};
use super::heights::RowHeights;
use super::index::{attr_bool_on, attr_val, next_tag, tag_name, SheetIndex};
use super::look::Dxf;
use super::merges::{by_first_row, parse_merge_ref, MergeRegion, Walk};
use super::names::NamedTable;
use super::pivot::{page_spot, PageColumn, Pivot, PivotPart};
use super::sign::Sign;
use super::table_styles::TableStyles;
use super::WorkbookPart;

/// Relationship type of a table part (sheet rels → `xl/tables/tableN.xml`).
const REL_TABLE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/table";
/// That of a pivot table part (sheet rels → `xl/pivotTables/pivotTableN.xml`).
const REL_PIVOT_TABLE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/pivotTable";

/// The most tables and pivot tables of a workbook that are read, where each page field counts
/// too, and the most bytes of their parts. Any number of sheets can lead to one part. Declared:
/// the cells of those after that show their own formats alone.
const MOST_TABLES: usize = 4096;
const MOST_BYTES: usize = 64 << 20;

/// What a table style can have a format for (§18.18.77). Each goes over those before it.
///
/// The standard has one order for tables and one for pivot tables (§18.8.41), and this is both.
/// They differ in one element, `lastColumn`: the last column of a table is below its header,
/// and the grand total column of a pivot table over nearly all. It has two places here.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Element {
    WholeTable,
    PageFieldLabels,
    PageFieldValues,
    FirstColumnStripe,
    SecondColumnStripe,
    FirstRowStripe,
    SecondRowStripe,
    LastColumn,
    FirstColumn,
    HeaderRow,
    FirstHeaderCell,
    FirstSubtotalColumn,
    SecondSubtotalColumn,
    ThirdSubtotalColumn,
    BlankRow,
    FirstSubtotalRow,
    SecondSubtotalRow,
    ThirdSubtotalRow,
    FirstColumnSubheading,
    SecondColumnSubheading,
    ThirdColumnSubheading,
    FirstRowSubheading,
    SecondRowSubheading,
    ThirdRowSubheading,
    GrandTotalColumn,
    TotalRow,
    LastHeaderCell,
    FirstTotalCell,
    LastTotalCell,
}

pub(super) const ELEMENTS: usize = Element::LastTotalCell as usize + 1;

/// A table style (§18.8.40).
#[derive(Debug, PartialEq)]
pub(super) struct TableStyle {
    /// The formats of its [`Element`]s.
    pub(super) looks: [Option<Rc<Dxf>>; ELEMENTS],
    /// How many columns or rows each of the four stripes has (§18.8.41 `@size`), one or more.
    pub(super) stripes: [u32; 4],
}

/// For each element of a [`TableStyle`] that is for a cell, which sides of the cell are at
/// the left, the right, the top and the bottom of the cells that the element takes as one
/// range. Cells for which this is the same get the same from the style.
pub(super) type Spot = [Option<[bool; 4]>; ELEMENTS];

/// Finds the [`Spot`] of a cell.
pub(super) struct Spotter {
    row: u32,
    col: u32,
    pub(super) spot: Spot,
}

impl Spotter {
    pub(super) fn new(row: u32, col: u32) -> Self {
        Spotter { row, col, spot: [None; ELEMENTS] }
    }

    pub(super) fn sides(&mut self, element: Element, sides: [bool; 4]) {
        self.spot[element as usize] = Some(sides);
    }

    /// An element takes these rows and columns, given by the first and the last, as one range.
    pub(super) fn range(&mut self, element: Element, rows: (u32, u32), cols: (u32, u32)) {
        if let Some(sides) = self.within(rows, cols) {
            self.sides(element, sides);
        }
    }

    fn within(&self, rows: (u32, u32), cols: (u32, u32)) -> Option<[bool; 4]> {
        let Spotter { row, col, .. } = *self;
        let is_in = rows.0 <= row && row <= rows.1 && cols.0 <= col && col <= cols.1;
        is_in.then_some([col == cols.0, col == cols.1, row == rows.0, row == rows.1])
    }

    /// The column stripes over these rows and columns. Each is a range of its own.
    pub(super) fn column_stripes(&mut self, sizes: [u32; 4], rows: (u32, u32), cols: (u32, u32)) {
        if let Some([_, right, top, bottom]) = self.within(rows, cols) {
            let (first, [begins, ends]) = stripe(self.col - cols.0, sizes[0], sizes[1]);
            let element = if first { Element::FirstColumnStripe } else { Element::SecondColumnStripe };
            self.sides(element, [begins, ends || right, top, bottom]);
        }
    }

    /// The row stripes over these rows and columns. The rows `hidden` do not count.
    pub(super) fn row_stripes(&mut self, sizes: [u32; 4], hidden: &[u32], rows: (u32, u32), cols: (u32, u32)) {
        if let Some([left, right, _, bottom]) = self.within(rows, cols) {
            let above = |row: u32| hidden.partition_point(|&hidden| hidden < row) as u32;
            let place = self.row - rows.0 - (above(self.row) - above(rows.0));
            let (first, [begins, ends]) = stripe(place, sizes[2], sizes[3]);
            let element = if first { Element::FirstRowStripe } else { Element::SecondRowStripe };
            self.sides(element, [left, right, begins, ends || bottom]);
        }
    }
}

/// Of two stripes that take turns, of the sizes given, whether the place `at` is in the first,
/// and whether it is the first and the last place of its stripe.
fn stripe(at: u32, first: u32, second: u32) -> (bool, [bool; 2]) {
    let at = at % (first + second);
    let (from, to) = if at < first { (0, first) } else { (first, first + second) };
    (at < first, [at == from, at + 1 == to])
}

/// Cells that a style is for.
#[derive(Debug, PartialEq)]
struct Area {
    cells: MergeRegion,
    style: Rc<TableStyle>,
    of: Of,
}

/// What an [`Area`] is.
#[derive(Debug, PartialEq)]
enum Of {
    Table(Table),
    PivotTable(Box<Pivot>),
    /// A column of the page fields of a pivot table.
    PageFields,
}

/// A table whose style is known.
#[derive(Debug, PartialEq)]
struct Table {
    /// How many of its rows are header rows (§18.5.1.2 `@headerRowCount`), and how many
    /// total rows (`@totalsRowCount`).
    header: u32,
    total: u32,
    // What it shows of its style (§18.5.1.5).
    first_column: bool,
    last_column: bool,
    row_stripes: bool,
    column_stripes: bool,
}

impl Table {
    /// The table of a part, if `styles` has the style that it names, and its filter, if it
    /// has one. The buttons of that are in the first row, if this is a header row. With them go
    /// the cells that its name stands for on the sheet at the place `sheet`, if it has any.
    ///
    /// DEVIATION: a table without a style, or with one that nobody knows, shows none, as measured
    /// in Excel for Mac. The standard gives it the workbook's default style (§18.5.1.5
    /// `@name`), which in most files is not the look that they were left with.
    ///
    /// Measured there too: the formats that the part itself names for the header, the data
    /// and the total row (§18.5.1.2 `@headerRowDxfId` and its like) do not show. That those of
    /// a column (§18.5.1.3) do not either is inferred from that.
    fn read(xml: &[u8], sheet: usize, styles: &mut TableStyles) -> (Option<Area>, Option<Filter>, Option<NamedTable>) {
        let (mut from, mut filter, mut named) = (0, None, None::<NamedTable>);
        // Its cells, and how many of its rows are header rows and total rows.
        let mut range: Option<(MergeRegion, u32, u32)> = None;
        while let Some((start, end)) = next_tag(xml, from) {
            from = end + 1;
            let Ok(tag) = std::str::from_utf8(&xml[start..from]) else { break };
            match (tag_name(tag.as_bytes()), range) {
                ((b"table", false), _) => {
                    range = attr_val(tag, "ref").and_then(parse_merge_ref).map(|cells| {
                        let rows = cells.max_row - cells.min_row + 1;
                        let count = |name| attr_val(tag, name).and_then(|count| count.parse::<u32>().ok());
                        let header = count("headerRowCount").unwrap_or(1).min(rows);
                        (cells, header, count("totalsRowCount").unwrap_or(0).min(rows - header))
                    });
                    let name = attr_val(tag, "displayName").map(decode_char_refs);
                    named = name.zip(range).filter(|(_, (cells, header, total))| cells.min_row + header + total <= cells.max_row).map(|(name, (cells, header, total))| {
                        let cells = MergeRegion { min_row: cells.min_row + header, max_row: cells.max_row - total, ..cells };
                        NamedTable { sheet, name, cells, columns: Vec::new() }
                    });
                }
                ((b"tableColumn", false), Some((cells, ..))) => {
                    if let Some(named) = named.as_mut().filter(|named| named.columns.len() <= (cells.max_col - cells.min_col) as usize) {
                        named.columns.push(attr_val(tag, "name").map(decode_char_refs).unwrap_or_default());
                    }
                }
                ((b"autoFilter", false), Some((cells, 1.., _))) => filter = Some(Filter::read(&xml[start..], cells)),
                ((b"tableStyleInfo", false), Some((cells, header, total))) => {
                    let area = attr_val(tag, "name").and_then(|name| styles.get(name)).map(|style| {
                        let table = Table {
                            header,
                            total,
                            first_column: attr_bool_on(tag, "showFirstColumn"),
                            last_column: attr_bool_on(tag, "showLastColumn"),
                            row_stripes: attr_bool_on(tag, "showRowStripes"),
                            column_stripes: attr_bool_on(tag, "showColumnStripes"),
                        };
                        Area { cells, style, of: Of::Table(table) }
                    });
                    return (area, filter, named);
                }
                _ => {}
            }
        }
        (None, filter, named)
    }

    /// What the style looks at in a cell of the table, which has the cells `cells`, on a sheet
    /// whose rows `hidden` do not show. The stripes of the style have these `sizes`.
    ///
    /// Measured in Excel for Mac: which cells each element is for, and that the stripes
    /// count the rows that show. They begin below the header and end above the total row. The
    /// elements for a corner cell are for none where the table does not show its first or
    /// last column in a way of its own.
    ///
    /// Read in the standard, not seen in Excel: an element draws its outer lines around its
    /// range and the inner ones in it (§18.8.44, §18.8.25), and each stripe is a range of
    /// its own. Declared, and not seen either: the range ends with its last row and column
    /// of the file, whether they show or not, so a hidden one takes its line along. Hidden
    /// columns count in the stripes.
    fn spot(&self, cells: MergeRegion, sizes: [u32; 4], hidden: &[u32], row: u32, col: u32) -> Spot {
        let MergeRegion { min_row, min_col, max_row, max_col } = cells;
        let (rows, cols) = ((min_row, max_row), (min_col, max_col));
        let data = (min_row + self.header, max_row - self.total);
        let (header, total) = ((min_row, data.0 - 1), (data.1 + 1, max_row));
        let mut at = Spotter::new(row, col);
        at.range(Element::WholeTable, rows, cols);
        at.range(Element::HeaderRow, header, cols);
        at.range(Element::TotalRow, total, cols);
        if self.column_stripes {
            at.column_stripes(sizes, data, cols);
        }
        if self.row_stripes {
            at.row_stripes(sizes, hidden, data, cols);
        }
        if self.first_column {
            let first = (min_col, min_col);
            at.range(Element::FirstColumn, rows, first);
            at.range(Element::FirstHeaderCell, header, first);
            at.range(Element::FirstTotalCell, total, first);
        }
        if self.last_column {
            let last = (max_col, max_col);
            at.range(Element::LastColumn, rows, last);
            at.range(Element::LastHeaderCell, header, last);
            at.range(Element::LastTotalCell, total, last);
        }
        at.spot
    }
}

/// The areas of a sheet that have a style, by their numbers from 0. No two share a cell.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Tables {
    list: Vec<Area>,
    /// The rows of the sheet that do not show, in order.
    hidden: Vec<u32>,
}

impl Tables {
    /// Those that have a cell in `row` and in the columns from the first to the last of
    /// `cols`, and the columns of each there.
    pub(super) fn over_row(&self, row: u32, cols: (u32, u32)) -> impl Iterator<Item = (u16, (u32, u32))> + '_ {
        let over = (0..).zip(&self.list).filter(move |(_, area)| area.cells.meets((row, row), cols));
        over.map(move |(number, area)| (number, (area.cells.min_col.max(cols.0), area.cells.max_col.min(cols.1))))
    }

    /// The cells of each.
    pub(super) fn areas(&self) -> impl Iterator<Item = MergeRegion> + '_ {
        self.list.iter().map(|area| area.cells)
    }

    /// The one that has a cell.
    pub(super) fn at(&self, row: u32, col: u32) -> Option<u16> {
        self.over_row(row, (col, col)).next().map(|(number, _)| number)
    }

    pub(super) fn spot(&self, number: u16, row: u32, col: u32) -> Spot {
        let Area { cells, style, of } = &self.list[usize::from(number)];
        match of {
            Of::Table(table) => table.spot(*cells, style.stripes, &self.hidden, row, col),
            Of::PivotTable(pivot) => pivot.spot(*cells, style.stripes, &self.hidden, row, col),
            Of::PageFields => page_spot(*cells, row, col),
        }
    }

    pub(super) fn style(&self, number: u16) -> &TableStyle {
        &self.list[usize::from(number)].style
    }

    /// What is before the label in a cell of the one with this number, on the grid or on `paper`.
    pub(super) fn sign(&self, number: u16, (row, col): (u32, u32), paper: bool) -> Option<Sign> {
        match &self.list[usize::from(number)].of {
            Of::PivotTable(pivot) if !paper || pivot.prints_signs => pivot.sign(row, col),
            _ => None,
        }
    }

    /// The cells of each pivot table that has no gridlines in it.
    pub(super) fn without_gridlines(&self) -> impl Iterator<Item = MergeRegion> + '_ {
        self.list.iter().filter(|area| matches!(&area.of, Of::PivotTable(pivot) if !pivot.has_gridlines())).map(|area| area.cells)
    }

    /// The last column up to which the cells of a row after column `col` of an area are at
    /// the same [`Spot`] as the one there. Of a pivot table that is not looked for.
    pub(super) fn alike_to(&self, number: u16, col: u32) -> u32 {
        let Area { cells: MergeRegion { min_col, max_col, .. }, of, .. } = &self.list[usize::from(number)];
        match of {
            Of::Table(table) if !table.column_stripes && col != *min_col && col != *max_col => max_col - 1,
            _ => col,
        }
    }
}

/// Finds what is before the labels of a sheet on the grid, for one row after the other from the
/// top. A sheet can have very many labels and very many pivot tables, so no cell asks each of these.
pub(super) struct Signs<'a> {
    tables: &'a Tables,
    /// The numbers of the pivot tables by their first cells.
    numbers: HashMap<(u32, u32), u16>,
    walk: Walk,
}

impl<'a> Signs<'a> {
    pub(super) fn new(tables: &'a Tables) -> Self {
        let pivots = (0..).zip(&tables.list).filter(|(_, area)| matches!(area.of, Of::PivotTable(_)));
        let mut areas: Vec<(MergeRegion, u16)> = pivots.map(|(number, area)| (area.cells, number)).collect();
        by_first_row(&mut areas);
        let numbers = areas.iter().map(|(cells, number)| (cells.first(), *number)).collect();
        Signs { tables, numbers, walk: Walk::new(areas.into_iter().map(|(cells, _)| cells).collect()) }
    }

    pub(super) fn at(&mut self, row: u32, col: u32) -> Option<Sign> {
        let first = self.walk.over(row, col)?.first();
        self.tables.sign(self.numbers[&first], (row, col), false)
    }
}

/// Gives the sheets of `book` that have an index their tables and pivot tables, and all their
/// filters. What cannot be read is no table. Declared: of two that share a cell the one whose
/// part comes first by its name counts, and tables before pivot tables. The standard does not
/// say, and Excel makes no such tables.
///
/// Declared: a pivot table that names no style, or one that nobody knows, has none. The
/// standard does not say; for tables Excel does that ([`Table::read`]).
///
/// Gives what the names of the tables stand for in formulas.
pub(super) fn read_tables(pkg: &mut opc::OpcPackage<'_>, book: &WorkbookPart, mut styles: TableStyles, indexes: &mut [SheetIndex]) -> Vec<NamedTable> {
    let (mut left, mut bytes, mut all_named) = (MOST_TABLES, 0, Vec::new());
    let none = Rc::new(TableStyle { looks: Default::default(), stripes: [1; 4] });
    for (at, index) in indexes.iter_mut().enumerate() {
        let (mut list, mut filters): (Vec<Area>, Vec<Filter>) = Default::default();
        let sheet = book.sheet_part(pkg, index.place);
        for relationship in [REL_TABLE, REL_PIVOT_TABLE] {
            let mut parts = sheet.as_ref().map_or_else(Vec::new, |sheet| pkg.related(sheet, relationship));
            // They are in order, and any number of relationships can lead to one part.
            parts.dedup();
            for part in parts {
                if left == 0 || bytes > MOST_BYTES {
                    break;
                }
                let Some(xml) = pkg.read_part(&part) else { continue };
                left -= 1;
                bytes += xml.len();
                let free = |list: &[Area], cells: MergeRegion| {
                    let MergeRegion { min_row, min_col, max_row, max_col } = cells;
                    !list.iter().any(|other| other.cells.meets((min_row, max_row), (min_col, max_col)))
                };
                if relationship == REL_TABLE {
                    let (area, filter, named) = Table::read(&xml, at, &mut styles);
                    all_named.extend(named);
                    list.extend(area.filter(|area| free(&list, area.cells)));
                    filters.extend(filter.filter(|filter| !filters.iter().any(|other| other.meets(filter))));
                    continue;
                }
                let Some(part) = PivotPart::read(&xml).filter(|part| free(&list, part.cells)) else { continue };
                let PivotPart { cells, pivot, style, filters: buttons, pages } = part;
                filters.extend(buttons);
                let style = style.and_then(|name| styles.get(&name)).unwrap_or_else(|| none.clone());
                list.push(Area { cells, style: style.clone(), of: Of::PivotTable(Box::new(pivot)) });
                for PageColumn { cells, filters: buttons } in pages {
                    if left > 0 && free(&list, cells) {
                        left = left.saturating_sub((cells.max_row - cells.min_row) as usize + 1);
                        filters.extend(buttons);
                        list.push(Area { cells, style: style.clone(), of: Of::PageFields });
                    }
                }
            }
        }
        if !list.is_empty() {
            let hidden = RowHeights::new(index.default_row_height_pt, index.given_heights()).hidden().collect();
            index.tables = Rc::new(Tables { list, hidden });
        }
        Filters::set(index, filters);
    }
    all_named
}
