//! The filters of a sheet, its own (§18.3.1.2), those of its tables (§18.5.1.2) and those that its
//! pivot tables have on their fields, and the small buttons in the cells above them that say so.
//! The grid shows these and paper does not, and they do nothing.

use std::rc::Rc;

use crate::cull::Rect;
use crate::engine::paint::Painter;
use crate::engine::transform::Xywh;

use super::grid::{visible_bands, PageCell, SheetPage};
use super::index::{attr_bool_on, attr_val, next_tag, tag_name, SheetIndex};
use super::merges::{parse_merge_ref, MergeRegion, Merges};
use super::model::parse_a1;
use super::render::{frame_box, GRIDLINE_PX};

/// Whether a filter is set where there is a button, and `None` where there is none.
pub(super) type Button = Option<bool>;

/// The columns that a filter is for, and the row with their buttons.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Filter {
    row: u32,
    /// The first and the last.
    cols: (u32, u32),
    /// The columns whose button is not that of one without a filter set, from left to right.
    others: Vec<(u32, Button)>,
}

impl Filter {
    /// The one whose `<autoFilter>` stands at the start of `xml`. The buttons are in the first
    /// row of `cells`. Declared: of two records for one column (§18.3.2.7) the first counts.
    pub(super) fn read(xml: &[u8], cells: MergeRegion) -> Self {
        let mut others: Vec<(u32, Button)> = Vec::new();
        let mut from = 0;
        while let Some((start, end)) = next_tag(xml, from) {
            from = end + 1;
            let Ok(tag) = std::str::from_utf8(&xml[start..from]) else { break };
            match tag_name(tag.as_bytes()) {
                (b"autoFilter", ends) if ends || tag.ends_with("/>") => break,
                (b"filterColumn", false) => {
                    let place = attr_val(tag, "colId").and_then(|place| place.parse::<u32>().ok());
                    // A value that is no boolean hides no button.
                    let hides = attr_bool_on(tag, "hiddenButton") || matches!(attr_val(tag, "showButton"), Some("0" | "false"));
                    others.push((cells.min_col.saturating_add(place.unwrap_or(u32::MAX)), (!hides).then_some(false)));
                }
                // One of these stands in the record of a column with a filter set.
                (b"filters" | b"top10" | b"customFilters" | b"dynamicFilter" | b"colorFilter" | b"iconFilter", false) => {
                    if let Some((_, Some(is_set))) = others.last_mut() {
                        *is_set = true;
                    }
                }
                _ => {}
            }
        }
        others.retain(|(col, _)| *col <= cells.max_col);
        others.sort_by_key(|(col, _)| *col);
        others.dedup_by_key(|(col, _)| *col);
        Filter { row: cells.min_row, cols: (cells.min_col, cells.max_col), others }
    }

    /// The one with these buttons in the cells of `row` from `col` on, if there is one.
    pub(super) fn with_buttons(row: u32, col: u32, buttons: &[Button]) -> Option<Self> {
        let last = (col..).zip(buttons).filter(|(_, button)| button.is_some()).last()?.0;
        let others = (col..=last).zip(buttons.iter().copied()).filter(|(_, button)| *button != Some(false)).collect();
        Some(Filter { row, cols: (col, last), others })
    }

    /// A sheet's own, in what follows its rows.
    fn of_sheet(xml: &[u8]) -> Option<Self> {
        let mut from = 0;
        while let Some((start, end)) = next_tag(xml, from) {
            from = end + 1;
            match tag_name(&xml[start..from]) {
                (b"autoFilter", false) => {
                    let tag = std::str::from_utf8(&xml[start..from]).ok()?;
                    return Some(Filter::read(&xml[start..], parse_merge_ref(attr_val(tag, "ref")?)?));
                }
                // What comes after it (§18.3.1.99) can be long, and a saved view has a filter
                // of its own.
                (b"customSheetViews" | b"mergeCells" | b"conditionalFormatting" | b"dataValidations" | b"hyperlinks", false) => return None,
                _ => {}
            }
        }
        None
    }

    /// Whether it has a button where `other` could have one.
    pub(super) fn meets(&self, other: &Filter) -> bool {
        self.row == other.row && self.cols.0 <= other.cols.1 && other.cols.0 <= self.cols.1
    }

    /// The one button for its columns from the first to the last of `cols`. A filter is set
    /// there if it is in one of them.
    fn button(&self, cols: (u32, u32)) -> Button {
        let (first, last) = (cols.0.max(self.cols.0), cols.1.min(self.cols.1));
        let others = &self.others[self.others.partition_point(|(col, _)| *col < first)..];
        let others = &others[..others.partition_point(|(col, _)| *col <= last)];
        let plain = (last + 1).saturating_sub(first) > others.len() as u32;
        others.iter().map(|(_, button)| *button).chain([plain.then_some(false)]).max().flatten()
    }
}

/// The filters of a sheet, from top to bottom.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Filters {
    list: Vec<Filter>,
    /// The merged regions of the sheet.
    merges: Rc<Merges>,
}

impl Filters {
    /// Gives a sheet its own filter and those of its tables and pivot tables.
    pub(super) fn set(index: &mut SheetIndex, of_tables: Vec<Filter>) {
        let mut list = of_tables;
        list.extend(Filter::of_sheet(&index.xml[index.sheet_data.end..]));
        if !list.is_empty() {
            list.sort_by_key(|filter| filter.row);
            index.filters = Rc::new(Filters { list, merges: index.merges.clone() });
        }
    }

    /// Those with their buttons in the rows from the first to the last of `rows`.
    fn within(&self, rows: (u32, u32)) -> &[Filter] {
        let from = &self.list[self.list.partition_point(|filter| filter.row < rows.0)..];
        &from[..from.partition_point(|filter| filter.row <= rows.1)]
    }

    /// Draws the buttons that `view` shows of a page whose corner is at `(ox, oy)`. `cells`
    /// are those that the page has there.
    ///
    /// A merged region is one cell and has one button at most (§18.3.2.7 `@showButton`: "When
    /// a cell containing a filter button is merged with another cell, the filter button can be
    /// hidden").
    pub(super) fn paint(p: &dyn Painter, page: &SheetPage, cells: &[&PageCell], view: Rect, (ox, oy): (f64, f64)) {
        let filters = &*page.filters;
        if filters.list.is_empty() {
            return;
        }
        for cell in cells.iter().filter(|cell| cell.merged.is_some() && cell.is_within(view)) {
            let Some(region) = parse_a1(&cell.ref_a1).and_then(|(col, row)| filters.merges.at(row, col)) else { continue };
            let over = filters.within((region.min_row, region.max_row)).iter();
            if let Some(is_set) = over.filter_map(|filter| filter.button((region.min_col, region.max_col))).max() {
                paint_button(p, (ox + cell.x, oy + cell.y, cell.w, cell.h), is_set);
            }
        }

        let (top, bottom) = visible_bands(&page.row_rails, view.y0, view.y1);
        let (Some(&first), Some(&last)) = (page.row_numbers.get(top), page.row_numbers[..bottom].last()) else { return };
        let (left, right) = visible_bands(&page.col_rails, view.x0, view.x1);
        for filter in filters.within((first, last)) {
            let band = top + (filter.row - first) as usize;
            let (y, h) = (page.row_rails[band], page.row_rails[band + 1] - page.row_rails[band]);
            // A row can have thousands of filters, so each looks at its own columns alone.
            let place = |col: u32| col.saturating_sub(page.first_col) as usize;
            for place in left.max(place(filter.cols.0))..right.min(place(filter.cols.1 + 1)) {
                let (x, w) = (page.col_rails[place], page.col_rails[place + 1] - page.col_rails[place]);
                let col = page.first_col + place as u32;
                if side(w, h).is_none() || filters.merges.at(filter.row, col).is_some() {
                    continue;
                }
                if let Some(is_set) = filter.button((col, col)) {
                    paint_button(p, (ox + x, oy + y, w, h), is_set);
                }
            }
        }
    }
}

// How a button looks: nearly white with a dark rim and a grey arrow, as seen in Excel for Mac. Its size in
// a row of the usual height is as there. Declared: in a high row Excel has a larger one, and the
// sign of a filter that is set was not looked at.

/// The side of a button in pixels, where its cell has the room for it. It stands at the right
/// and at the foot of the cell, over the text there.
const SIDE_PX: f64 = 16.0;
/// What stays free between the button and the edges of the cell.
const GAP_PX: f64 = 1.0;
/// The smallest side at which the sign can be seen. A cell with room for less has no button.
const LEAST_SIDE_PX: f64 = 6.0;
const FACE: &str = "#fafafa";
const FRAME: &str = "#6b6b6b";
const SIGN: &str = "#757575";
/// The corners of the sign, in parts of the side: an arrow down, and a funnel where a filter
/// is set.
const ARROW: [(f64, f64); 3] = [(0.25, 0.375), (0.75, 0.375), (0.5, 0.6875)];
const FUNNEL: [(f64, f64); 6] = [(0.1875, 0.25), (0.8125, 0.25), (0.5625, 0.5625), (0.5625, 0.875), (0.4375, 0.75), (0.4375, 0.5625)];

/// The side of the button in a cell of this size, if it has one.
fn side(w: f64, h: f64) -> Option<f64> {
    let side = SIDE_PX.min(w.min(h) - GRIDLINE_PX - 2.0 * GAP_PX);
    (side >= LEAST_SIDE_PX).then_some(side)
}

fn paint_button(p: &dyn Painter, (x, y, w, h): Xywh, is_set: bool) {
    let Some(side) = side(w, h) else { return };
    let (x1, y1) = (x + w - GAP_PX, y + h - GAP_PX);
    let (x0, y0) = (x1 - side, y1 - side);
    p.set_fill_style_str(FACE);
    p.fill_on_pixels(x0, y0, x1, y1, 0.0, 0.0);
    p.set_fill_style_str(FRAME);
    frame_box(p, (x0, y0, x1, y1));
    p.set_fill_style_str(SIGN);
    p.begin_path();
    let corners: &[(f64, f64)] = if is_set { &FUNNEL } else { &ARROW };
    for (n, (x, y)) in corners.iter().enumerate() {
        let (x, y) = (x0 + x * side, y0 + y * side);
        if n == 0 { p.move_to(x, y) } else { p.line_to(x, y) }
    }
    p.close_path();
    p.fill();
}
