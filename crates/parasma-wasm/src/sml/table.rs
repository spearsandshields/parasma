//! The tables of a sheet (§18.5.1.2) and which cells each part of their styles is for.

use std::rc::Rc;

use crate::engine::opc;

use super::filter::{Filter, Filters};
use super::heights::RowHeights;
use super::index::{attr_bool_on, attr_val, next_tag, tag_name, SheetIndex};
use super::look::Dxf;
use super::merges::{parse_merge_ref, MergeRegion};
use super::table_styles::TableStyles;
use super::WorkbookPart;

/// Relationship type of a table part (sheet rels → `xl/tables/tableN.xml`).
const REL_TABLE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/table";

/// The most tables of a workbook that show their styles and the buttons of their filters, and
/// the most bytes of their parts that are read. Any number of sheets can lead to one part.
/// Declared: the cells of the tables after that show their own formats alone.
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

/// For each of two stripes in turn, of the sizes given, whether the place `at` is the first
/// one in it and the last, if it is in it at all.
fn stripes(at: u32, first: u32, second: u32) -> [Option<[bool; 2]>; 2] {
    let at = at % (first + second);
    let within = |from: u32, to: u32| (from <= at && at < to).then_some([at == from, at + 1 == to]);
    [within(0, first), within(first, first + second)]
}

/// A table whose style is known.
#[derive(Debug, Clone, PartialEq)]
struct Table {
    cells: MergeRegion,
    /// How many of its rows are header rows (§18.5.1.2 `@headerRowCount`), and how many
    /// total rows (`@totalsRowCount`).
    header: u32,
    total: u32,
    // What it shows of its style (§18.5.1.5).
    first_column: bool,
    last_column: bool,
    row_stripes: bool,
    column_stripes: bool,
    style: Rc<TableStyle>,
}

impl Table {
    /// The table of a part, if `styles` has the style that it names, and its filter, if it
    /// has one. The buttons of that are in the first row, if this is a header row.
    ///
    /// DEVIATION: a table without a style, or with one that nobody knows, shows none, as measured
    /// in Excel for Mac. The standard gives it the workbook's default style (§18.5.1.5
    /// `@name`), which in most files is not the look that they were left with.
    ///
    /// Measured there too: the formats that the part itself names for the header, the data
    /// and the total row (§18.5.1.2 `@headerRowDxfId` and its like) do not show. That those of
    /// a column (§18.5.1.3) do not either is inferred from that.
    fn read(xml: &[u8], styles: &mut TableStyles) -> (Option<Self>, Option<Filter>) {
        let (mut from, mut range, mut filter) = (0, None, None);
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
                }
                ((b"autoFilter", false), Some((cells, 1.., _))) => filter = Some(Filter::read(&xml[start..], cells)),
                ((b"tableStyleInfo", false), Some((cells, header, total))) => {
                    let table = attr_val(tag, "name").and_then(|name| styles.get(name)).map(|style| Table {
                        cells,
                        header,
                        total,
                        first_column: attr_bool_on(tag, "showFirstColumn"),
                        last_column: attr_bool_on(tag, "showLastColumn"),
                        row_stripes: attr_bool_on(tag, "showRowStripes"),
                        column_stripes: attr_bool_on(tag, "showColumnStripes"),
                        style,
                    });
                    return (table, filter);
                }
                _ => {}
            }
        }
        (None, filter)
    }

    /// What the style looks at in a cell of the table, on a sheet whose rows `hidden` do
    /// not show.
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
    fn spot(&self, hidden: &[u32], row: u32, col: u32) -> Spot {
        let MergeRegion { min_row, min_col, max_row, max_col } = self.cells;
        let (rows, cols) = ((min_row, max_row), (min_col, max_col));
        let data = (min_row + self.header, max_row - self.total);
        let is_data = data.0 <= row && row <= data.1;
        let within = |shows: bool, rows: (u32, u32), cols: (u32, u32)| {
            let in_range = rows.0 <= row && row <= rows.1 && cols.0 <= col && col <= cols.1;
            (shows && in_range).then_some([col == cols.0, col == cols.1, row == rows.0, row == rows.1])
        };
        let sizes = self.style.stripes;
        let [first_columns, second_columns] = if self.column_stripes && is_data { stripes(col - min_col, sizes[0], sizes[1]) } else { [None; 2] };
        let [first_rows, second_rows] = if self.row_stripes && is_data {
            let above = |row: u32| hidden.partition_point(|&hidden| hidden < row) as u32;
            stripes(row - data.0 - (above(row) - above(data.0)), sizes[2], sizes[3])
        } else {
            [None; 2]
        };
        let columns = |stripe: Option<[bool; 2]>| stripe.map(|[left, right]| [left, right || col == max_col, row == data.0, row == data.1]);
        let bands = |stripe: Option<[bool; 2]>| stripe.map(|[top, bottom]| [col == min_col, col == max_col, top, bottom || row == data.1]);
        let (header, total) = ((min_row, data.0 - 1), (data.1 + 1, max_row));
        let (first, last) = ((min_col, min_col), (max_col, max_col));
        let mut spot = [None; ELEMENTS];
        for (element, sides) in [
            (Element::WholeTable, within(true, rows, cols)),
            (Element::FirstColumnStripe, columns(first_columns)),
            (Element::SecondColumnStripe, columns(second_columns)),
            (Element::FirstRowStripe, bands(first_rows)),
            (Element::SecondRowStripe, bands(second_rows)),
            (Element::LastColumn, within(self.last_column, rows, last)),
            (Element::FirstColumn, within(self.first_column, rows, first)),
            (Element::HeaderRow, within(true, header, cols)),
            (Element::TotalRow, within(true, total, cols)),
            (Element::FirstHeaderCell, within(self.first_column, header, first)),
            (Element::LastHeaderCell, within(self.last_column, header, last)),
            (Element::FirstTotalCell, within(self.first_column, total, first)),
            (Element::LastTotalCell, within(self.last_column, total, last)),
        ] {
            spot[element as usize] = sides;
        }
        spot
    }
}

/// The tables of a sheet that have a style, by their numbers from 0. No two share a cell.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Tables {
    list: Vec<Table>,
    /// The rows of the sheet that do not show, in order.
    hidden: Vec<u32>,
}

impl Tables {
    /// Those that have a cell in `row` and in the columns from the first to the last of
    /// `cols`, and the columns of each there.
    pub(super) fn over_row(&self, row: u32, cols: (u32, u32)) -> impl Iterator<Item = (u16, (u32, u32))> + '_ {
        let over = (0..).zip(&self.list).filter(move |(_, table)| table.cells.meets((row, row), cols));
        over.map(move |(number, table)| (number, (table.cells.min_col.max(cols.0), table.cells.max_col.min(cols.1))))
    }

    /// The one that has a cell.
    pub(super) fn at(&self, row: u32, col: u32) -> Option<u16> {
        self.over_row(row, (col, col)).next().map(|(number, _)| number)
    }

    pub(super) fn spot(&self, number: u16, row: u32, col: u32) -> Spot {
        self.list[usize::from(number)].spot(&self.hidden, row, col)
    }

    pub(super) fn style(&self, number: u16) -> &TableStyle {
        &self.list[usize::from(number)].style
    }

    /// The last column up to which the cells of a row after column `col` of a table are at
    /// the same [`Spot`] as the one there.
    pub(super) fn alike_to(&self, number: u16, col: u32) -> u32 {
        let table = &self.list[usize::from(number)];
        let MergeRegion { min_col, max_col, .. } = table.cells;
        if table.column_stripes || col == min_col || col == max_col { col } else { max_col - 1 }
    }
}

/// Gives the sheets of `book` that have an index their tables and all their filters. What
/// cannot be read is no table. Declared: of two that share a cell the one whose part comes
/// first by its name counts. The standard does not say, and Excel makes no such tables.
pub(super) fn read_tables(pkg: &mut opc::OpcPackage<'_>, book: &WorkbookPart, mut styles: TableStyles, indexes: &mut [SheetIndex]) {
    let (mut tables, mut bytes) = (0, 0);
    for index in indexes {
        let (mut list, mut filters): (Vec<Table>, Vec<Filter>) = Default::default();
        let parts = book.sheet_part(pkg, index.place).map(|sheet| pkg.related(&sheet, REL_TABLE));
        for part in parts.into_iter().flatten() {
            if tables == MOST_TABLES || bytes > MOST_BYTES {
                break;
            }
            let Some(xml) = pkg.read_part(&part) else { continue };
            bytes += xml.len();
            let (mut table, mut filter) = Table::read(&xml, &mut styles);
            table.take_if(|table| {
                let MergeRegion { min_row, min_col, max_row, max_col } = table.cells;
                list.iter().any(|other| other.cells.meets((min_row, max_row), (min_col, max_col)))
            });
            filter.take_if(|filter| filters.iter().any(|other| other.meets(filter)));
            tables += usize::from(table.is_some() || filter.is_some());
            list.extend(table);
            filters.extend(filter);
        }
        if !list.is_empty() {
            let hidden = RowHeights::new(index.default_row_height_pt, index.given_heights()).hidden().collect();
            index.tables = Rc::new(Tables { list, hidden });
        }
        Filters::set(index, filters);
    }
}
