//! What of a sheet its workbook wants on paper, by two names that Excel gives (§18.2.5): the
//! areas that are printed (`_xlnm.Print_Area`), and the rows and columns that are on every page
//! once more (`_xlnm.Print_Titles`). With it go the pictures around them ([`super::heads`]).
//!
//! The standard has no more than these two names. What stands here is what they are for in Excel,
//! and nothing of it was compared with Excel. Declared:
//! - A name whose text is not a list of areas counts as if it were not there: one that has to be
//!   worked out (`OFFSET`), one for another name, and one that lost an area (`#REF!`).
//! - The sheet that an area names is not looked at. The name says which sheet it is for.
//! - Of whole columns or rows, what is printed ends where the sheet has something last.

use std::collections::HashMap;
use std::rc::Rc;

use crate::engine::raw_xml::decode_char_refs;

use super::formula::{quoted, LONGEST};
use super::heads::Head;
use super::index::{attr_val, text_at};
use super::links::{area, defined_names};
use super::merges::MergeRegion;
use super::model::{MAX_ADDRESSABLE_COL, MAX_ADDRESSABLE_ROW};
use super::page_setup::PageSetup;

/// The most rows or columns that are on every page once more. Declared: with more there are none.
/// Each page has them anew, also where they are hidden and take no room.
const MOST_REPEATED: u32 = 1_000;

/// The first and the last of some rows or columns.
pub(super) type Stretch = (u32, u32);

/// What a workbook says of the pages of a sheet.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Prints {
    /// What the sheet says itself.
    pub(crate) setup: Rc<PageSetup>,
    /// Each begins a page. If there are none, all of the sheet is printed.
    pub(super) areas: Vec<MergeRegion>,
    /// The rows and the columns that each page after them has once more.
    pub(super) rows: Option<Stretch>,
    pub(super) cols: Option<Stretch>,
    /// The pictures in the headers and footers of the first page, of the odd ones and of the
    /// even ones. Set by `SmlRenderer::read_attached`: they are in a part of their own.
    pub(super) heads: [Rc<[Head]>; 3],
}

impl Prints {
    /// Those of a sheet that no name is for.
    pub(super) fn of(setup: PageSetup) -> Self {
        Prints { setup: Rc::new(setup), ..Prints::default() }
    }

    /// What the names say of the sheets, by their places in the workbook. `names` is the markup after the list
    /// of sheets. Of two names for the same the first counts.
    pub(super) fn read(names: &[u8]) -> HashMap<usize, Prints> {
        let mut found: HashMap<usize, Prints> = HashMap::new();
        for (tag, at) in defined_names(names) {
            let name = decode_char_refs(attr_val(tag, "name").unwrap_or(""));
            let Some(name) = name.strip_prefix("_xlnm.") else { continue };
            let is_area = name.eq_ignore_ascii_case("Print_Area");
            if !is_area && !name.eq_ignore_ascii_case("Print_Titles") {
                continue;
            }
            let sheet = attr_val(tag, "localSheetId").and_then(|sheet| sheet.parse().ok());
            let areas = areas(&text_at(names, at));
            let (Some(sheet), Some(areas)) = (sheet, areas) else { continue };
            let prints = found.entry(sheet).or_default();
            if !is_area {
                for area in areas {
                    let is_all = [(area.min_col, area.max_col) == (1, MAX_ADDRESSABLE_COL), (area.min_row, area.max_row) == (1, MAX_ADDRESSABLE_ROW)];
                    let (kept, titles) = match is_all {
                        [true, false] => (&mut prints.rows, (area.min_row, area.max_row)),
                        [false, true] => (&mut prints.cols, (area.min_col, area.max_col)),
                        _ => continue,
                    };
                    *kept = kept.or(Some(titles).filter(|(first, last)| last - first < MOST_REPEATED));
                }
            } else if prints.areas.is_empty() {
                prints.areas = areas;
            }
        }
        found
    }

    /// The pictures of the page at the place `page_no`, from 0 on.
    pub(super) fn heads_of(&self, page_no: usize) -> Rc<[Head]> {
        self.heads[if page_no == 0 { 0 } else { 1 + page_no % 2 }].clone()
    }

    /// The areas that are printed of a sheet that has something last in the row and the column
    /// `last`.
    ///
    /// Declared: together they have at most as many rows, and as many columns, as a sheet. Those
    /// after that are left out.
    pub(super) fn printed(&self, last: (u32, u32)) -> Vec<MergeRegion> {
        if self.areas.is_empty() {
            return vec![MergeRegion { min_row: 1, min_col: 1, max_row: last.0, max_col: last.1 }];
        }
        let (mut rows, mut cols) = (MAX_ADDRESSABLE_ROW, MAX_ADDRESSABLE_COL);
        let mut fits = |area: &MergeRegion| {
            let left = rows.checked_sub(area.max_row - area.min_row + 1).zip(cols.checked_sub(area.max_col - area.min_col + 1));
            (rows, cols) = left.unwrap_or((rows, cols));
            left.is_some()
        };
        self.areas.iter().map(|area| area.to_the_end(last.0, last.1)).take_while(|area| fits(area)).collect()
    }
}

/// What of `titles` a page has once more that begins with the row or the column `first`: those
/// that come before it.
pub(super) fn before(titles: Option<Stretch>, first: u32) -> Option<Stretch> {
    titles.filter(|(from, _)| *from < first).map(|(from, to)| (from, to.min(first - 1)))
}

/// The areas in a list such as `'My Sheet'!$A$1:$B$9,'My Sheet'!$D:$D`. `None` if something else
/// is in it.
fn areas(text: &str) -> Option<Vec<MergeRegion>> {
    let mut rest = Some(text).filter(|text| text.len() <= LONGEST)?.trim();
    let mut areas = Vec::new();
    loop {
        let of_sheet = if rest.starts_with('\'') { Some(quoted(rest)?.1.strip_prefix('!')?) } else { None };
        rest = of_sheet.unwrap_or(rest);
        let end = rest.find(',').unwrap_or(rest.len());
        let one = rest[..end].split_once('!').filter(|_| of_sheet.is_none()).map_or(&rest[..end], |(_, area)| area);
        areas.push(area(one)?);
        match rest.get(end + 1..) {
            Some(after) => rest = after.trim_start(),
            None => return Some(areas),
        }
    }
}
