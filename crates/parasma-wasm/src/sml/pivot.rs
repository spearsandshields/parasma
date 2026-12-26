//! Pivot tables (§18.10.1.73), and which cells each part of their styles is for.
//!
//! The sheet has the values of all their cells and what is a cell's own: the indent of a label,
//! and the formats that a person gave it. The part of the pivot table says which row and which
//! column is what. So nothing is computed here, and `formats` (§18.10.1.36) is not read.
//!
//! It also says which cells have the button of a field, and so `pivotButton` (§18.8.45), which
//! marks some of them in the sheet, is not read. Declared: a field that is sorted has no other
//! sign on its button.
//!
//! Declared, as not drawn: the frames of the classic layout (`@gridDropZones`). Labels are not
//! repeated on each printed page (`@itemPrintTitles`, `@fieldPrintTitles`).

use super::filter::{Button, Filter};
use super::index::{attr_bool, attr_bool_on, attr_val, next_tag, tag_name};
use super::merges::{parse_merge_ref, MergeRegion};
use super::model::MAX_ADDRESSABLE_COL;
use super::sign::Sign;
use super::table::Element::{self, *};
use super::table::{Spot, Spotter};

/// What is read of a part at most: the fields of an axis, and the page fields.
const MOST_FIELDS: usize = 1 << 14;
const MOST_PAGE_FIELDS: usize = 256;

/// What a row or a column with values is (§18.18.43).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Item,
    Subtotal,
    Blank,
    Grand,
}

/// A row below the header or a column right of the labels (§18.10.1.44 `<i>`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Line {
    kind: Kind,
    /// The first and the last of the fields of its axis, by their places from 0, that it names
    /// an item of. It is in the same items as the line before it of the fields up to there.
    first: u8,
    last: u8,
}

/// A field on rows or on columns.
#[derive(Debug, PartialEq)]
struct AxisField {
    /// The column with its items, or for one on columns the row.
    place: u32,
    /// Whether an item has a row of its own above those inside it. In the tabular form it shares
    /// the row of the first of them.
    outline: bool,
    /// How many fields before it have their items in the same place, if one of all that do has
    /// signs.
    level: Option<u8>,
    /// Whether its items have a sign.
    has_signs: bool,
}

/// A pivot table without its page fields.
#[derive(Debug, PartialEq)]
pub(super) struct Pivot {
    /// The first row below its header, and the first column right of its labels.
    first_row: u32,
    first_col: u32,
    /// The row with the items of the first column field.
    first_items: u32,
    rows: Vec<Line>,
    cols: Vec<Line>,
    row_fields: Vec<AxisField>,
    column_fields: Vec<AxisField>,
    /// Whether the signs are on paper too (§18.10.1.73 `@printDrill`). Declared, not seen in
    /// Excel: the labels have no room for them there if they are not.
    pub(super) prints_signs: bool,
    // What it shows of its style (§18.10.1.74).
    row_headers: bool,
    column_headers: bool,
    row_stripes: bool,
    column_stripes: bool,
    last_column: bool,
}

/// What the part of a pivot table says.
pub(super) struct PivotPart {
    pub(super) cells: MergeRegion,
    pub(super) pivot: Pivot,
    /// The name of its style.
    pub(super) style: Option<String>,
    pub(super) filters: Vec<Filter>,
    pub(super) pages: Vec<PageColumn>,
}

/// A column of page fields, and their filters.
pub(super) struct PageColumn {
    pub(super) cells: MergeRegion,
    pub(super) filters: Vec<Filter>,
}

/// A field of the source (§18.10.1.69).
#[derive(Clone, Copy)]
struct Field {
    /// As [`AxisField`] has it.
    outline: bool,
    /// Whether its items share a column with those of the field after it.
    compact: bool,
    /// Its button. The field of the values has none.
    button: Button,
}

/// The fields of the source, and that of the values, which has no place among them.
struct Fields {
    list: Vec<Field>,
    values: Field,
}

impl Fields {
    /// The one that a part names by `field`. A negative number is for the values.
    fn get(&self, field: i32) -> Field {
        usize::try_from(field).map_or(self.values, |place| self.list.get(place).copied().unwrap_or(Field { outline: true, compact: true, button: Some(false) }))
    }

    /// For each field of an axis, how many columns after the first of them its items are, and
    /// the button in each of those columns.
    fn columns(&self, axis: &[i32]) -> (Vec<u32>, Vec<Button>) {
        let (mut places, mut buttons) = (Vec::new(), Vec::new());
        let mut shares = false;
        for field in axis.iter().map(|&field| self.get(field)) {
            match buttons.last_mut() {
                // One stands for all fields of its column.
                Some(button) if shares => *button = field.button.max(*button),
                _ => buttons.push(field.button),
            }
            places.push(buttons.len() as u32 - 1);
            shares = field.compact;
        }
        (places, buttons)
    }

    /// The fields of an axis with the `places` of their items. An item has a sign if another
    /// field is inside its own. Declared: that of the values is none, as their rows and columns
    /// stay where all else is closed. Neither has an item of it a sign (guessed, not seen in
    /// Excel).
    fn axis(&self, axis: &[i32], places: impl Iterator<Item = u32>, shows_signs: bool) -> Vec<AxisField> {
        let is_other = |field: &i32| *field >= 0;
        let innermost = axis.iter().rposition(is_other).filter(|_| shows_signs).unwrap_or(0);
        let mut of_axis: Vec<AxisField> = (0..).zip(axis).zip(places).map(|((n, field), place)| {
            AxisField { place, outline: self.get(*field).outline, level: None, has_signs: n < innermost && is_other(field) }
        }).collect();
        for alike in of_axis.chunk_by_mut(|one, next| one.place == next.place) {
            if alike.iter().any(|field| field.has_signs) {
                // No line names a field after these.
                (0..=u8::MAX).zip(alike).for_each(|(n, field)| field.level = Some(n));
            }
        }
        of_axis
    }
}

impl PivotPart {
    /// Declared: a pivot table of one cell is none. Excel has yet to fill it, and nothing of it
    /// is in the file.
    pub(super) fn read(xml: &[u8]) -> Option<Self> {
        let mut pivot = None;
        let mut style = None;
        let mut fields = Fields { list: Vec::new(), values: Field { outline: false, compact: false, button: None } };
        // The numbers of those on rows and on columns, and of those above the table with whether
        // one item is chosen.
        let (mut row_fields, mut column_fields, mut page_fields) = (Vec::new(), Vec::new(), Vec::new());
        let (mut page_rows, mut page_cols, mut over_then_down) = (0, 0, false);
        let (mut show_headers, mut signs) = (true, (true, false));
        let (mut from, mut in_extensions, mut on_rows) = (0, 0u32, false);
        while let Some((start, end)) = next_tag(xml, from) {
            from = end + 1;
            let Ok(tag) = std::str::from_utf8(&xml[start..from]) else { break };
            let number = |name| attr_val(tag, name).and_then(|value| value.parse::<u32>().ok());
            let field = |name| attr_val(tag, name).and_then(|value| value.parse::<i32>().ok()).unwrap_or(-1);
            let is_empty = tag.ends_with("/>");
            let set_filter = |field: Option<&mut Field>| field.into_iter().for_each(|field| field.button = Some(true));
            match (tag_name(tag.as_bytes()), &mut pivot) {
                // Newer parts of a field and of the table are in here, called as the older ones.
                ((b"extLst", false), _) if !is_empty => in_extensions += 1,
                ((b"extLst", true), _) => in_extensions = in_extensions.saturating_sub(1),
                ((_, true), _) => {}
                _ if in_extensions > 0 => {}
                ((b"pivotTableDefinition", _), _) => {
                    over_then_down = attr_bool_on(tag, "pageOverThenDown");
                    show_headers = attr_bool(tag, "showHeaders", true);
                    signs = (attr_bool(tag, "showDrill", true), attr_bool_on(tag, "printDrill"));
                    let outline = attr_bool_on(tag, "outlineData");
                    fields.values = Field { outline, compact: outline && attr_bool(tag, "compactData", true), button: None };
                }
                ((b"location", _), None) => {
                    let cells = parse_merge_ref(attr_val(tag, "ref")?).filter(|cells| cells.first() != (cells.max_row, cells.max_col))?;
                    let first_row = cells.min_row + number("firstDataRow")?.min(cells.max_row - cells.min_row + 1);
                    (page_rows, page_cols) = (number("rowPageCount").unwrap_or(0), number("colPageCount").unwrap_or(0));
                    pivot = Some((cells, Pivot {
                        first_row,
                        first_col: cells.min_col + number("firstDataCol")?.min(cells.max_col - cells.min_col + 1),
                        first_items: (cells.min_row.saturating_add(number("firstHeaderRow")?)).min(first_row),
                        rows: Vec::new(),
                        cols: Vec::new(),
                        row_fields: Vec::new(),
                        column_fields: Vec::new(),
                        prints_signs: signs.1,
                        row_headers: false,
                        column_headers: false,
                        row_stripes: false,
                        column_stripes: false,
                        last_column: false,
                    }));
                }
                ((b"pivotField", _), _) => {
                    let outline = attr_bool(tag, "outline", true);
                    fields.list.push(Field { outline, compact: outline && attr_bool(tag, "compact", true), button: Some(false) });
                }
                ((b"item", _), _) if attr_bool_on(tag, "h") => set_filter(fields.list.last_mut()),
                ((b"filter", _), _) => set_filter(fields.list.get_mut(field("fld") as usize)),
                ((name @ (b"rowFields" | b"colFields"), _), _) => on_rows = name == b"rowFields",
                ((b"field", _), _) => {
                    let axis = if on_rows { &mut row_fields } else { &mut column_fields };
                    if axis.len() < MOST_FIELDS {
                        axis.push(field("x"));
                    }
                }
                ((b"rowItems", _), Some((cells, pivot))) if !is_empty => {
                    pivot.rows = lines(xml, &mut from, (cells.max_row + 1 - pivot.first_row) as usize);
                }
                ((b"colItems", _), Some((cells, pivot))) if !is_empty => {
                    pivot.cols = lines(xml, &mut from, (cells.max_col + 1 - pivot.first_col) as usize);
                }
                ((b"pageField", _), _) if page_fields.len() < MOST_PAGE_FIELDS => page_fields.push((field("fld"), attr_val(tag, "item").is_some())),
                ((b"pivotTableStyleInfo", _), Some((_, pivot))) => {
                    style = attr_val(tag, "name").map(str::to_string);
                    pivot.row_headers = attr_bool_on(tag, "showRowHeaders");
                    pivot.column_headers = attr_bool_on(tag, "showColHeaders");
                    pivot.row_stripes = attr_bool_on(tag, "showRowStripes");
                    pivot.column_stripes = attr_bool_on(tag, "showColStripes");
                    pivot.last_column = attr_bool_on(tag, "showLastColumn");
                }
                _ => {}
            }
        }

        let (cells, mut pivot) = pivot?;
        let (places, mut row_buttons) = fields.columns(&row_fields);
        let (_, mut column_buttons) = fields.columns(&column_fields);
        pivot.row_fields = fields.axis(&row_fields, places.into_iter().map(|place| cells.min_col + place), signs.0);
        // Those on columns have a row each, whatever their form.
        pivot.column_fields = fields.axis(&column_fields, pivot.first_items.., signs.0);

        // The captions of the row fields are in the last row of the header, and those of the
        // column fields above the first items.
        let mut filters = Vec::new();
        if show_headers {
            row_buttons.truncate((pivot.first_col - cells.min_col) as usize);
            column_buttons.truncate((cells.max_col + 1 - pivot.first_col) as usize);
            if pivot.first_row > cells.min_row {
                filters.extend(Filter::with_buttons(pivot.first_row - 1, cells.min_col, &row_buttons));
            }
            if pivot.first_items > cells.min_row && pivot.first_items < pivot.first_row {
                filters.extend(Filter::with_buttons(pivot.first_items - 1, pivot.first_col, &column_buttons));
            }
        }
        let page_buttons = page_fields.iter().map(|&(field, is_chosen)| fields.get(field).button.max(Some(is_chosen)));
        let pages = page_columns(cells, (page_rows, page_cols), over_then_down, page_buttons);
        Some(PivotPart { cells, pivot, style, filters, pages })
    }
}

/// The lines of the `<rowItems>` or the `<colItems>` whose content begins at `from`, and at
/// most `most` of them. Puts `from` after what it read.
fn lines(xml: &[u8], from: &mut usize, most: usize) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut items = 0u8;
    while let Some((start, end)) = next_tag(xml, *from) {
        let Ok(tag) = std::str::from_utf8(&xml[start..=end]) else { break };
        match tag_name(tag.as_bytes()) {
            (b"i", false) if lines.len() < most => {
                let kind = match attr_val(tag, "t") {
                    None | Some("data") => Kind::Item,
                    Some("grand") => Kind::Grand,
                    Some("blank") => Kind::Blank,
                    // The others name the function of a subtotal.
                    _ => Kind::Subtotal,
                };
                let first = attr_val(tag, "r").and_then(|first| first.parse::<u32>().ok()).unwrap_or(0).min(u8::MAX.into()) as u8;
                lines.push(Line { kind, first, last: first });
                items = 0;
            }
            (b"x", false) => {
                if let Some(line) = lines.last_mut() {
                    line.last = line.first.saturating_add(items);
                }
                items = items.saturating_add(1);
            }
            (b"i" | b"x", true) => {}
            _ => break,
        }
        *from = end + 1;
    }
    lines
}

/// The columns of the page fields above a pivot table that have these `buttons`, in `rows` rows
/// and `cols` columns of fields. One empty row is below them. Declared: a field has a cell for
/// its label and one for its value, where the button is, and one column is free before the next
/// (guessed, not seen in Excel). Those that do not fit above the table or on the sheet are not
/// there.
fn page_columns(table: MergeRegion, (rows, cols): (u32, u32), over_then_down: bool, buttons: impl Iterator<Item = Button>) -> Vec<PageColumn> {
    let mut columns: Vec<PageColumn> = Vec::new();
    let Some(top) = table.min_row.checked_sub(rows.saturating_add(1)).filter(|top| *top > 0 && rows > 0 && cols > 0) else { return columns };
    for (field, button) in (0..).zip(buttons) {
        let (row, col) = if over_then_down { (field / cols, field % cols) } else { (field % rows, field / rows) };
        let (row, col) = (top + row, table.min_col + 3 * col);
        if row >= top + rows || col >= MAX_ADDRESSABLE_COL {
            break;
        }
        let filter = Filter::with_buttons(row, col + 1, &[button]);
        match columns.iter_mut().find(|column| column.cells.min_col == col) {
            Some(column) => {
                column.cells.max_row = row;
                column.filters.extend(filter);
            }
            None => {
                let cells = MergeRegion { min_row: row, min_col: col, max_row: row, max_col: col + 1 };
                columns.push(PageColumn { cells, filters: filter.into_iter().collect() });
            }
        }
    }
    columns
}

/// The element for a level of fields, of the three that there are. Declared: after the third
/// level the second and the third take turns (guessed, not seen in Excel).
fn level(elements: [Element; 3], field: u8) -> Element {
    elements[if field < 3 { usize::from(field) } else { 2 - usize::from(field % 2) }]
}

/// What the style looks at in a cell of a column of page fields, which has the cells `cells`.
pub(super) fn page_spot(cells: MergeRegion, row: u32, col: u32) -> Spot {
    let MergeRegion { min_row, min_col, max_row, max_col } = cells;
    let mut at = Spotter::new(row, col);
    at.range(WholeTable, (min_row, max_row), (min_col, max_col));
    at.range(PageFieldLabels, (min_row, max_row), (min_col, min_col));
    at.range(PageFieldValues, (min_row, max_row), (max_col, max_col));
    at.spot
}

impl Pivot {
    /// Whether the gridlines of the sheet go on inside it, as those of a pivot table in the
    /// tabular form do in Excel for Mac, and those of one in the compact or the outline form do
    /// not.
    ///
    /// Declared: it is in the tabular form if a field on its rows is, and this is what the field
    /// itself says (§18.10.1.69 `@outline`), or `@outlineData` for that of the values. What the
    /// table says (§18.10.1.73 `@outline`) is only for "new fields". In the files that Excel was
    /// asked about all of them say the same.
    pub(super) fn has_gridlines(&self) -> bool {
        self.row_fields.iter().any(|field| !field.outline)
    }

    /// What is before the label in a cell, if it has that of an item and the "drill indicators are
    /// displayed" (§18.10.1.73 `@showDrill`). Subtotals and totals have nothing there, as seen in
    /// Excel for Mac. Declared, not seen: nor has a label that is repeated in each row of its item.
    ///
    /// An item is closed if the line after it is in no item inside it. In public files these are
    /// those that Excel marks so (§18.10.1.45 `@sd`).
    pub(super) fn sign(&self, row: u32, col: u32) -> Option<Sign> {
        let (lines, line, fields, place) = match (row.checked_sub(self.first_row), col.checked_sub(self.first_col)) {
            (Some(line), None) => (&self.rows, line, &self.row_fields, col),
            (None, Some(line)) => (&self.cols, line, &self.column_fields, row),
            _ => return None,
        };
        let [this, next] = [0, 1].map(|after| lines.get((line + after) as usize));
        let Line { first, last, .. } = *this.filter(|line| line.kind == Kind::Item)?;
        let (n, field) = (first..=last).filter_map(|n| Some((n, fields.get(usize::from(n))?))).find(|(_, field)| field.place == place)?;
        let is_open = n < last || next.is_some_and(|next| next.first > n);
        Some(Sign { level: field.level?, is_open: Some(is_open).filter(|_| field.has_signs) })
    }

    /// What the style looks at in a cell of the pivot table, which has the cells `cells`, on a
    /// sheet whose rows `hidden` do not show. The stripes of the style have these `sizes`.
    ///
    /// The standard names the elements (§18.18.77) and says which goes over which (§18.8.41), but
    /// not which cells each is for. That is as its pictures of the built-in styles have it: one
    /// field on columns and two on rows, in the compact form. Measured in Excel for Mac:
    /// - The row stripes count the rows that show, as those of a table do.
    /// - Where the row fields have columns of their own, a subheading and a subtotal begin in
    ///   that of their field.
    /// - In the tabular form a subheading is only the cell with its item and the empty ones below
    ///   it, down to the end of the item. In the outline form it is one row.
    ///
    /// Declared, since it is in no picture and was not seen in Excel: the first column has all
    /// columns of labels and their header too. The cells down to the end of an item are one range,
    /// so no line is between them, and a blank row inside the item does not part them.
    pub(super) fn spot(&self, cells: MergeRegion, sizes: [u32; 4], hidden: &[u32], row: u32, col: u32) -> Spot {
        let MergeRegion { min_row, min_col, max_row, max_col } = cells;
        let (rows, cols) = ((min_row, max_row), (min_col, max_col));
        let (header, data) = ((min_row, self.first_row - 1), (self.first_row, max_row));
        let (labels, values) = ((min_col, self.first_col - 1), (self.first_col, max_col));
        let mut at = Spotter::new(row, col);
        at.range(WholeTable, rows, cols);
        if self.column_stripes {
            at.column_stripes(sizes, data, values);
        }
        if self.row_stripes {
            at.row_stripes(sizes, hidden, data, cols);
        }
        if self.row_headers {
            at.range(FirstColumn, rows, labels);
        }
        if self.column_headers {
            at.range(HeaderRow, header, cols);
            if self.row_headers {
                at.range(FirstHeaderCell, (min_row, header.1.saturating_sub(1)), labels);
            }
        }

        if let [Some(line), next] = [0, 1].map(|after| self.cols.get((col + after).checked_sub(self.first_col)? as usize)) {
            let caption = |field: u8| self.first_items + u32::from(field);
            match line.kind {
                Kind::Grand if self.last_column => at.range(GrandTotalColumn, (self.first_items, max_row), (col, col)),
                Kind::Subtotal => {
                    at.range(level([FirstSubtotalColumn, SecondSubtotalColumn, ThirdSubtotalColumn], line.last), (caption(line.last), max_row), (col, col));
                }
                _ => {}
            }
            if self.column_headers && line.kind != Kind::Grand && self.first_items <= row && row < self.first_row {
                // A row for each field, and the last item of a column has the rows below too.
                let field = line.last.min((row - self.first_items).min(u8::MAX.into()) as u8);
                let ends = if field == line.last { header.1 } else { row };
                // The columns of one item are one range.
                let begins = |line: &Line| line.first <= field;
                let sides = [begins(line), next.is_none_or(begins), row == caption(field), row == ends];
                at.sides(level([FirstColumnSubheading, SecondColumnSubheading, ThirdColumnSubheading], field), sides);
            }
        }

        if let [Some(line), next] = [0, 1].map(|after| self.rows.get((row + after).checked_sub(self.first_row)? as usize)) {
            let from = |field: u8| self.row_fields.get(usize::from(field)).map_or(min_col, |field| field.place);
            let subheading = |field: u8| level([FirstRowSubheading, SecondRowSubheading, ThirdRowSubheading], field);
            match line.kind {
                Kind::Grand => at.range(TotalRow, (row, row), cols),
                Kind::Blank => at.range(BlankRow, (row, row), cols),
                Kind::Subtotal => at.range(level([FirstSubtotalRow, SecondSubtotalRow, ThirdSubtotalRow], line.last), (row, row), (from(line.last), max_col)),
                // Those of the last field have none inside.
                Kind::Item if self.row_headers && usize::from(line.last) + 1 < self.row_fields.len() => {
                    at.range(subheading(line.last), (row, row), (from(line.last), max_col));
                }
                Kind::Item => {}
            }
            if self.row_headers {
                // Whether a line is in the item of the one before it, in the tabular form.
                let goes_on = |line: &Line, field: u8| field < line.first && self.row_fields.get(usize::from(field)).is_some_and(|field| !field.outline);
                let has_item = |field: &u8| *field >= line.first && line.kind == Kind::Item;
                for field in (0..line.last).filter(|field| from(*field) == col && (has_item(field) || goes_on(line, *field))) {
                    at.sides(subheading(field), [true, true, !goes_on(line, field), !next.is_some_and(|next| goes_on(next, field))]);
                }
            }
        }
        at.spot
    }
}
