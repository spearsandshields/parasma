//! The links of a workbook: those of cells (`hyperlinks`, §18.3.1.48, and the formula
//! `HYPERLINK`, §18.17.7.142), and the places that links lead to, whether a cell, a shape or a
//! picture has them.
//!
//! A sheet can have a link on each of its cells, and one link can be on a million cells. So
//! the links stay in the markup of the sheet, and only their areas are listed, once the
//! pointer is over the sheet for the first time. Nothing of it is asked for by a frame, and
//! the formula of a cell is read in the markup once the pointer is over it.
//!
//! Deviations, declared:
//! - `HYPERLINK` makes a link if it is all of the formula, not within another function, and
//!   if its first argument comes to a text by what [`Formula`] knows. Where the sheet gives the
//!   cell a link too, that one counts; it is not known which one does in Excel.
//! - Its tip (`@tooltip`) does not show.
//! - A place on a hidden sheet is no place, as the reader could not see it. It is not known
//!   here what Excel does with one.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::rc::Rc;

use ooxml_sml::types::SheetState;

use super::formula::{folded, quoted, Formula};
use super::index::{attr_val, next_tag, tag_name, SheetIndex};
use super::merges::MergeRegion;
use super::model::{parse_a1, CellValue, MAX_ADDRESSABLE_COL, MAX_ADDRESSABLE_ROW};
use super::reads::Reads;
use super::{grid, SmlRenderer, WorkbookPart};
use crate::engine::fonts::FontCache;
use crate::engine::link::{link_of, link_target, link_to};
use crate::engine::opc;
use crate::engine::raw_xml::decode_char_refs;

/// Relationship type of a link (sheet or drawing rels → anywhere).
pub(super) const REL_HYPERLINK: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink";

/// How many names are followed that each stand for the next.
const MOST_NAMES: usize = 8;

/// The links of the cells of a sheet.
#[derive(Default)]
pub(crate) struct CellLinks {
    /// The targets of the relationships that are links, by their ids.
    targets: HashMap<Box<str>, Box<str>>,
    /// The cells of each link, and where its element begins in the part of the sheet.
    list: OnceCell<Box<[(MergeRegion, u32)]>>,
    shared: OnceCell<Shared>,
}

/// The formulas that begin with `HYPERLINK` and are for several cells (§18.3.1.40), by their
/// numbers: the cell of each and where its text begins in the part of the sheet.
type Shared = HashMap<Box<str>, ((u32, u32), usize)>;

/// The link that the formula of a cell of a sheet makes, if any.
pub(super) struct Made {
    sheet: usize,
    cell: (u32, u32),
    link: Option<Rc<str>>,
}

impl CellLinks {
    /// Gives the sheets of `book` that have an index the targets of their links.
    pub(super) fn read_targets(pkg: &mut opc::OpcPackage<'_>, book: &WorkbookPart, indexes: &mut [SheetIndex]) {
        for index in indexes {
            let Some(sheet) = book.sheet_part(pkg, index.place) else { continue };
            let rels = pkg.rels(&sheet);
            let links = rels.get_all_by_type(REL_HYPERLINK);
            index.links.targets = links.map(|rel| (rel.id.as_str().into(), rel.target.as_str().into())).collect();
        }
    }

    /// The link of the cell at (`row`, `col`) of the sheet `index`, as its file says it.
    /// Declared: of two that share a cell the first counts. The standard does not say, and
    /// it is not known what Excel does.
    fn at(index: &SheetIndex, (row, col): (u32, u32)) -> Option<Rc<str>> {
        let CellLinks { targets, list, .. } = &index.links;
        let list = list.get_or_init(|| areas(&index.xml, index.sheet_data.end));
        let &(_, from) = list.iter().find(|(cells, _)| cells.contains(row, col))?;
        let (start, end) = next_tag(&index.xml, from as usize)?;
        let tag = std::str::from_utf8(&index.xml[start..=end]).ok()?;
        let target = attr_val(tag, "id").filter(|id| !id.is_empty());
        let target = match target {
            Some(id) => Some(&**targets.get(id)?),
            None => None,
        };
        link_to(target, attr_val(tag, "location"))
    }
}

/// The formulas in `xml`, some of the rows of a sheet after the row `row`: the cell of each,
/// its tag and where its text begins ([`text_at`]). A row or a cell that does not say where it
/// is comes after the one before it (§18.3.1.73, §18.3.1.4).
fn formulas(xml: &[u8], mut row: u32) -> impl Iterator<Item = ((u32, u32), &str, usize)> {
    let (mut col, mut at) = (0, 0);
    std::iter::from_fn(move || loop {
        let (start, end) = next_tag(xml, at)?;
        at = end + 1;
        let (name @ (b"row" | b"c" | b"f"), false) = tag_name(&xml[start..]) else { continue };
        let Ok(tag) = std::str::from_utf8(&xml[start..=end]) else { continue };
        let own = attr_val(tag, "r");
        match name {
            b"row" => (row, col) = (own.and_then(|row| row.parse().ok()).unwrap_or(row.saturating_add(1)), 0),
            b"c" => (col, row) = own.and_then(parse_a1).unwrap_or((col + 1, row)),
            _ => return Some(((row, col), tag, at)),
        }
    })
}

/// The formula of a cell of `index`, and the cell that it is written for.
fn formula_of(index: &SheetIndex, cell: (u32, u32)) -> Option<(String, (u32, u32))> {
    let xml = index.row_xml(cell.0);
    let (_, tag, at) = formulas(xml, cell.0 - 1).find(|(own, ..)| *own == cell)?;
    let own = text_at(xml, at).filter(|text| !text.trim().is_empty());
    if own.is_some() {
        return own.zip(Some(cell));
    }
    let shared = index.links.shared.get_or_init(|| {
        let from = index.sheet_data.start;
        let mut shared = Shared::new();
        for (cell, tag, at) in formulas(&index.xml[from..index.sheet_data.end], 0) {
            let is_link = index.xml[from + at..].trim_ascii_start().get(..9).is_some_and(|name| name.eq_ignore_ascii_case(b"HYPERLINK"));
            if let Some(number) = attr_val(tag, "si").filter(|_| is_link) {
                shared.entry(number.into()).or_insert((cell, from + at));
            }
        }
        shared
    });
    let &(first, at) = shared.get(attr_val(tag, "si")?)?;
    Some((text_at(&index.xml, at)?, first))
}

/// The areas of the links in the markup of a sheet, which come after its cells at `at`.
fn areas(xml: &[u8], mut at: usize) -> Box<[(MergeRegion, u32)]> {
    let mut list = Vec::new();
    while let Some((start, end)) = next_tag(xml, at) {
        at = end + 1;
        match tag_name(&xml[start..]) {
            (b"hyperlink", false) => {
                let tag = std::str::from_utf8(&xml[start..=end]).ok();
                let cells = tag.and_then(|tag| area(attr_val(tag, "ref")?));
                list.extend(cells.map(|cells| (cells, start as u32)));
            }
            (b"hyperlinks", true) => break,
            _ => {}
        }
    }
    list.into()
}

/// The area that `text` names: a cell, a range of them, or whole columns or rows
/// (§18.17.2.3), absolute or not.
pub(super) fn area(text: &str) -> Option<MergeRegion> {
    let text = text.trim().replace('$', "");
    let (first, last) = text.split_once(':').unwrap_or((&text, &text));
    let whole = text.contains(':');
    // What a column or a row lacks to be a cell is the first of the others, or the last.
    let cell = |word: &str, row: u32, col: u32| {
        let is = |of: fn(&char) -> bool| whole && !word.is_empty() && word.chars().all(|c| of(&c));
        if is(char::is_ascii_alphabetic) {
            parse_a1(&format!("{word}{row}"))
        } else if is(char::is_ascii_digit) {
            parse_a1(&format!("{}{word}", grid::col_letters(col)))
        } else {
            parse_a1(word)
        }
    };
    let ((c0, r0), (c1, r1)) = (cell(first, 1, 1)?, cell(last, MAX_ADDRESSABLE_ROW, MAX_ADDRESSABLE_COL)?);
    Some(MergeRegion { min_row: r0.min(r1), min_col: c0.min(c1), max_row: r0.max(r1), max_col: c0.max(c1) })
}

/// A place in a workbook.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Goal {
    pub(crate) sheet: usize,
    /// None on a chart sheet, which has none.
    pub(crate) cells: Option<MergeRegion>,
}

/// Where a [`Goal`] is.
pub(crate) struct Located {
    pub(crate) goal: Goal,
    /// The page and the point on it from its margins, those of the first page of the sheet
    /// for a cell that no page has.
    pub(crate) on_page: (usize, f64, f64),
    /// The point of the content of the grid. A column past its last one is that one.
    pub(crate) in_grid: (f64, f64),
    /// What the formula bar says of the first of its cells ([`SmlRenderer::readout`]).
    pub(crate) cell: Option<(String, String, String)>,
}

impl SmlRenderer {
    /// The link of a cell of the sheet `sheet`, ready for the host. A cell in a merged
    /// region has that of the first one.
    pub(super) fn link_of_cell(&self, sheet: usize, (row, col): (u32, u32)) -> Option<Rc<str>> {
        let index = self.with_cells(sheet)?;
        let cell = index.merges.at(row, col).map_or((row, col), |region| region.first());
        self.settled(sheet, CellLinks::at(index, cell).or_else(|| self.link_of_formula(sheet, cell))?)
    }

    /// The link that the formula of a cell of the sheet `sheet` makes.
    fn link_of_formula(&self, sheet: usize, cell: (u32, u32)) -> Option<Rc<str>> {
        if let Some(made) = self.last_made.borrow().as_ref().filter(|made| (made.sheet, made.cell) == (sheet, cell)) {
            return made.link.clone();
        }
        let address = || {
            let (formula, first) = formula_of(&self.indexes[sheet], cell)?;
            let names: Vec<_> = self.indexes.iter().map(|index| index.name.clone()).collect();
            let address = Formula::read(&formula, sheet, first, &names)?.address()?;
            Some(address.value(cell, &Reads::new(sheet, &|_| None, self, self.formats.date1904)).0)
        };
        let link = if let Some(CellValue::Text(text)) = address() { link_of(Some(text.to_string()), None) } else { None };
        *self.last_made.borrow_mut() = Some(Made { sheet, cell, link: link.clone() });
        link
    }

    /// `link`, found on the sheet `sheet`, ready for the host: a place in the workbook with
    /// the name of its sheet, `None` if there is no such place.
    pub(super) fn settled(&self, sheet: usize, link: Rc<str>) -> Option<Rc<str>> {
        let Some(place) = link.strip_prefix("anchor:") else { return Some(link) };
        let goal = self.place_of(sheet, place)?;
        let name = format!("'{}'!", self.indexes[goal.sheet].name.replace('\'', "''"));
        let Some(cells) = goal.cells else { return link_target("anchor", &name) };
        let cell = |row, col| format!("{}{row}", grid::col_letters(col));
        let first = cell(cells.min_row, cells.min_col);
        let last = Some(cell(cells.max_row, cells.max_col)).filter(|last| *last != first);
        link_target("anchor", &format!("{name}{first}{}", last.map_or(String::new(), |last| format!(":{last}"))))
    }

    /// The place that `text` names for the sheet `from`: cells (`'My Sheet'!B7`, on `from`
    /// if it names no sheet), or a defined name (§18.2.5) that stands for some. A program
    /// can have written it with its `%20`.
    ///
    /// Declared: of a name for several areas the first counts, and one whose formula has to
    /// be worked out (`OFFSET`) is no place, nor is a table by its name.
    pub(crate) fn place_of(&self, from: usize, text: &str) -> Option<Goal> {
        if let Some((_, _, goal)) = self.last_place.borrow().as_ref().filter(|(sheet, last, _)| (*sheet, &**last) == (from, text)) {
            return *goal;
        }
        let decoded = || percent_decoded(text).and_then(|text| self.cells_of(from, &text));
        let goal = self.cells_of(from, text).or_else(decoded).filter(|goal| self.sheet_state(goal.sheet) == SheetState::Visible);
        *self.last_place.borrow_mut() = Some((from, text.to_string(), goal));
        goal
    }

    /// Where `goal` is on the pages of the document and in the grid of its sheet. Whole
    /// columns and rows end with what is written on the sheet there, as they do for a
    /// reader who selects them by their headings.
    pub(crate) fn locate(&self, goal: Goal, fonts: &FontCache) -> Option<Located> {
        let Goal { sheet, cells } = goal;
        let first_page = (self.first_page(sheet), 0.0, 0.0);
        let Some(cells) = cells else { return Some(Located { goal, on_page: first_page, in_grid: (0.0, 0.0), cell: None }) };
        let (_, _, last_row, last_col) = self.content_bounds(sheet)?;
        let cells = cells.to_the_end(last_row, last_col);
        let goal = Goal { sheet, cells: Some(cells) };
        let (row, col) = cells.first();
        let on_page = self.locate_cell_rect(sheet, row, col, fonts).map(|(page, x, y, ..)| (page, x, y));
        let gs = self.ensure_geom(sheet, fonts)?;
        let col_in_grid = col.clamp(gs.geom.min_col, gs.geom.max_col.max(gs.geom.min_col));
        let in_grid = (gs.geom.col_left(col_in_grid), gs.geom.row_top(row.max(gs.geom.min_row)));
        Some(Located { goal, on_page: on_page.unwrap_or(first_page), in_grid, cell: self.readout(sheet, (row, col)) })
    }

    /// The same as `text` has it, on a hidden sheet too.
    pub(super) fn cells_of(&self, from: usize, text: &str) -> Option<Goal> {
        self.look_up(from, text, MOST_NAMES)
    }

    /// The same, following so many `names`. Each look for one goes over all that the workbook
    /// defines.
    pub(super) fn look_up(&self, from: usize, text: &str, names: usize) -> Option<Goal> {
        let text = text.trim_start_matches(['=', '#', ' ']).trim_end();
        let (name, rest) = if text.starts_with('\'') {
            let (name, rest) = quoted(text)?;
            (Some(name), rest.strip_prefix('!')?)
        } else {
            text.split_once('!').map_or((None, text), |(name, rest)| (Some(name.to_string()), rest))
        };
        let sheet = match &name {
            Some(name) => self.indexes.iter().position(|index| folded(&index.name).eq(folded(name)))?,
            None => from,
        };
        let index = self.indexes.get(sheet)?;
        if index.view.chart.is_some() && name.is_some() {
            return Some(Goal { sheet, cells: None });
        }
        if let Some(cells) = rest.split(',').next().and_then(area) {
            return index.view.chart.is_none().then_some(Goal { sheet, cells: Some(cells) });
        }
        let names = names.checked_sub(1)?;
        self.look_up(sheet, &self.book.stands_for(rest, index.place)?, names)
    }
}

impl WorkbookPart {
    /// What the defined name `name` stands for on the sheet at `place` in the workbook: one
    /// that is defined for that sheet goes before one for all (§18.2.5 `@localSheetId`).
    fn stands_for(&self, name: &str, place: usize) -> Option<String> {
        let mut for_all = None;
        for (tag, at) in defined_names(&self.after_sheets) {
            let own = attr_val(tag, "name").map(decode_char_refs);
            // Those that Excel gives by itself, such as a print area, have a prefix that
            // no reader sees (§18.2.5).
            let is_it = own.is_some_and(|own| folded(own.strip_prefix("_xlnm.").unwrap_or(&own)).eq(folded(name)));
            let sheet = attr_val(tag, "localSheetId");
            if !is_it || sheet.is_some_and(|sheet| sheet.parse() != Ok(place)) {
                continue;
            }
            let text = text_at(&self.after_sheets, at);
            if sheet.is_some() {
                return text;
            }
            for_all = for_all.or(text);
        }
        for_all
    }
}

/// The names in the markup after the sheets of a workbook (§18.2.6): the tag of each, and where
/// the text begins that it stands for ([`text_at`]).
pub(super) fn defined_names(xml: &[u8]) -> impl Iterator<Item = (&str, usize)> {
    let mut at = 0;
    std::iter::from_fn(move || loop {
        let (start, end) = next_tag(xml, at)?;
        at = end + 1;
        match tag_name(&xml[start..]) {
            (b"definedName", false) => {}
            (b"definedNames", true) => return None,
            _ => continue,
        }
        if let Ok(tag) = std::str::from_utf8(&xml[start..=end]) {
            return Some((tag, at));
        }
    })
}

/// The text in `xml` from `at` to the next tag.
pub(super) fn text_at(xml: &[u8], at: usize) -> Option<String> {
    let text = xml[at..].split(|&b| b == b'<').next().and_then(|text| std::str::from_utf8(text).ok());
    text.map(decode_char_refs)
}

/// `text` with the bytes that it has as `%20`, `None` if it has none or they are no text.
fn percent_decoded(text: &str) -> Option<String> {
    let mut parts = text.split('%');
    let mut bytes = parts.next()?.as_bytes().to_vec();
    let before = bytes.len();
    for part in parts {
        match part.get(..2).and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
            Some(byte) => bytes.extend(std::iter::once(byte).chain(part[2..].bytes())),
            None => bytes.extend(std::iter::once(b'%').chain(part.bytes())),
        }
    }
    (bytes.len() > before).then(|| String::from_utf8(bytes).ok()).flatten().filter(|decoded| decoded != text)
}
