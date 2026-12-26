//! What people wrote about the cells of a sheet: its notes (`comments`, §18.7), one to a cell,
//! and its threads of comments, each a comment with the answers to it. A sheet has its threads
//! in a part of their own (MS-XLSX §2.1.45 `threadedComments`), and for each of them a note too,
//! whose text is for programs that know no threads.
//!
//! Here is what they say and at which cells. A mark in the corner of a cell says that there is
//! something to read.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ooxml_sml::types::RichString;

use super::grid::{visible_bands, SheetPage};
use super::index::{attr_val, next_tag, starts_text, tag_name, SheetIndex};
use super::merges::Merges;
use super::model::parse_a1;
use super::text::{self, CellString};
use super::{SmlRenderer, WorkbookPart};
use crate::cull::Rect;
use crate::engine::fonts::FontCache;
use crate::engine::numfmt::MAX_CELL_CHARS;
use crate::engine::opc;
use crate::engine::paint::Painter;
use crate::engine::raw_xml::{decode_char_refs, first_chars};
use crate::engine::transform::Xywh;
use crate::engine::typed_xml::read_first;

const REL_COMMENTS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments";
const REL_THREADS: &str = "http://schemas.microsoft.com/office/2017/10/relationships/threadedComment";
const REL_PERSONS: &str = "http://schemas.microsoft.com/office/2017/10/relationships/person";

/// The most notes that a workbook has, answers among them. Each is an object in the page.
/// Declared: those after them are left out.
pub(crate) const MAX_NOTES: usize = 100_000;

/// The most letters of the name of an author, which each of their notes has with it. Declared:
/// those after them are left out.
const MAX_NAME: usize = 255;

/// A note, a comment that begins a thread, or an answer in one.
///
/// Deviation, declared: a thread that is marked as done (`threadedComment@done`) looks like any
/// other.
#[derive(Debug, PartialEq)]
pub(crate) struct Note {
    /// Row and column, from 1. Of a merged region it is the first cell.
    pub(crate) cell: (u32, u32),
    pub(crate) author: Rc<str>,
    pub(crate) text: CellString,
    pub(crate) is_thread: bool,
    /// When it was written, as the file says it. Of a note that is not known.
    pub(crate) date: Option<Box<str>>,
    /// Which note of the sheet it answers.
    pub(crate) answers: Option<u32>,
    /// Whether its box lies on the sheet, and not only under the pointer ([`Notes::show`]).
    shown: Cell<bool>,
}

/// The notes of a sheet, row by row. The answers to one come right after it.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Notes {
    pub(crate) list: Vec<Note>,
    /// The merged regions of the sheet.
    merges: Rc<Merges>,
}

/// A tag of a part: its name, whether it is an end tag, itself, and where it begins and ends.
pub(super) struct Tag<'a> {
    pub(super) name: &'a [u8],
    pub(super) ends: bool,
    pub(super) text: &'a str,
    pub(super) at: usize,
    pub(super) after: usize,
}

impl<'a> Tag<'a> {
    /// The cell that `@ref` names, as row and column.
    fn cell(&self) -> Option<(u32, u32)> {
        parse_a1(self.attr("ref")?).map(|(col, row)| (row, col))
    }

    pub(super) fn attr(&self, name: &str) -> Option<&'a str> {
        attr_val(self.text, name)
    }

    /// What `xml` has from the tag to the next one, at most `most` letters of it.
    pub(super) fn content(&self, xml: &[u8], most: usize) -> String {
        if self.text.ends_with("/>") {
            return String::new();
        }
        let text = xml[self.after..].split(|&b| b == b'<').next().unwrap_or_default();
        decoded(std::str::from_utf8(text).unwrap_or_default(), most)
    }
}

fn decoded(text: &str, most: usize) -> String {
    first_chars(&decode_char_refs(text), most).to_string()
}

/// Hands `take` each tag of `xml`.
pub(super) fn tags<'a>(xml: &'a [u8], take: &mut dyn FnMut(Tag<'a>)) {
    let mut from = 0;
    while let Some((at, end)) = next_tag(xml, from) {
        from = end + 1;
        let (name, ends) = tag_name(&xml[at..]);
        if let Ok(text) = std::str::from_utf8(&xml[at..from]) {
            take(Tag { name, ends, text, at, after: from });
        }
    }
}

/// The notes of the part `xml` (§18.7.6). Declared: a second note on a cell is left out.
fn read_notes(mut xml: Vec<u8>, read: &dyn Fn(&RichString) -> CellString, most: usize) -> Vec<Note> {
    // Of a line that ends in two characters XML keeps the second (XML 1.0 §2.11).
    xml.dedup_by(|now, before| {
        let is_one = (*before, *now) == (b'\r', b'\n');
        *before = if is_one { b'\n' } else { *before };
        is_one
    });
    let mut from = 0;
    while let Some((at, end)) = next_tag(&xml, from) {
        from = end + 1;
        if starts_text(&xml[at..]) {
            text::trim(&mut xml, at, end);
            // The tag can be longer now.
            let end = next_tag(&xml, at).map_or(end, |(_, end)| end);
            text::write_characters(&mut xml, at, end);
        }
    }
    let (mut authors, mut list) = (Vec::<Rc<str>>::new(), Vec::new());
    // Whether the last comment can still have a text, and where that begins.
    let (mut is_open, mut begins) = (false, None);
    tags(&xml, &mut |tag| match (tag.name, tag.ends) {
        (b"author", false) => authors.push(tag.content(&xml, MAX_NAME).into()),
        (b"comment", false) => {
            (is_open, begins) = (false, None);
            let Some(cell) = tag.cell().filter(|_| list.len() < most) else { return };
            let author = tag.attr("authorId").and_then(|id| authors.get(id.parse::<usize>().ok()?)).cloned();
            list.push(Note { cell, author: author.unwrap_or_default(), text: "".into(), is_thread: false, date: None, answers: None, shown: Cell::default() });
            is_open = true;
        }
        (b"text", false) if is_open => begins = Some(tag.at),
        (b"text", true) => {
            let (Some(from), Some(note)) = (begins.take(), list.last_mut()) else { return };
            if let Some(string) = read_first::<RichString>(&xml[from..tag.after]) {
                note.text = read(&string);
            }
            is_open = false;
        }
        _ => {}
    });
    let mut seen = HashSet::new();
    list.retain(|note| seen.insert(note.cell));
    list
}

/// The comments of the threads in the part `xml`, each with its answers after it. `persons` has
/// the names of those who wrote them.
fn read_threads(xml: &[u8], persons: &HashMap<String, Rc<str>>, most: usize) -> Vec<Note> {
    let mut threads: Vec<Vec<Note>> = Vec::new();
    // The thread of each comment, and that of the last one until its text is read.
    let (mut thread_of, mut last) = (HashMap::new(), None);
    let mut left = most;
    tags(xml, &mut |tag| match (tag.name, tag.ends) {
        (b"threadedComment", false) => {
            last = None;
            let Some(cell) = tag.cell().filter(|_| left > 0) else { return };
            left -= 1;
            let parent = tag.attr("parentId").and_then(|id| thread_of.get(id).copied());
            let thread = parent.unwrap_or(threads.len());
            if parent.is_none() {
                threads.push(Vec::new());
            }
            if let Some(id) = tag.attr("id") {
                thread_of.insert(id, thread);
            }
            let author = tag.attr("personId").and_then(|id| persons.get(id)).cloned().unwrap_or_default();
            let date = tag.attr("dT").map(|date| decoded(date, MAX_NAME).into());
            threads[thread].push(Note { cell, author, text: "".into(), is_thread: true, date, answers: None, shown: Cell::default() });
            last = Some(thread);
        }
        (b"text", false) => {
            if let Some(note) = last.take().and_then(|thread: usize| threads[thread].last_mut()) {
                note.text = tag.content(xml, MAX_CELL_CHARS).as_str().into();
            }
        }
        _ => {}
    });
    for thread in &mut threads {
        let cell = thread[0].cell;
        // Which one they answer is known once the notes of the sheet are in their order.
        thread[1..].iter_mut().for_each(|note| (note.cell, note.answers) = (cell, Some(0)));
    }
    threads.into_iter().flatten().collect()
}

/// The names of the persons of a workbook, by their ids.
fn read_persons(pkg: &mut opc::OpcPackage<'_>, book: &WorkbookPart) -> HashMap<String, Rc<str>> {
    let mut names = HashMap::new();
    let parts: HashSet<String> = pkg.related(&book.path, REL_PERSONS).into_iter().collect();
    for path in parts {
        let xml = pkg.read_part(&path).unwrap_or_default();
        tags(&xml, &mut |tag| {
            if let (b"person", Some(id), Some(name)) = (tag.name, tag.attr("id"), tag.attr("displayName")) {
                names.insert(id.to_string(), decoded(name, MAX_NAME).into());
            }
        });
    }
    names
}

impl Notes {
    /// Gives the sheets of `book` that have an index their notes. A part that was read before
    /// counts towards `most_repeated` bytes, and once those are spent it is left out.
    pub(super) fn read(pkg: &mut opc::OpcPackage<'_>, book: &WorkbookPart, indexes: &mut [SheetIndex], read: &dyn Fn(&RichString) -> CellString, most_repeated: usize) {
        let mut persons = None;
        let (mut seen, mut repeated, mut left) = (HashSet::new(), 0, MAX_NOTES);
        for index in indexes {
            if left == 0 {
                break;
            }
            let Some(sheet) = book.sheet_part(pkg, index.place) else { continue };
            let mut part = |pkg: &mut opc::OpcPackage<'_>, kind| {
                let path = pkg.related(&sheet, kind).into_iter().next()?;
                let again = !seen.insert(path.clone());
                if again && repeated > most_repeated {
                    return None;
                }
                let xml = pkg.read_part(&path)?;
                repeated += if again { xml.len() } else { 0 };
                Some(xml)
            };
            let (threads, notes) = (part(pkg, REL_THREADS), part(pkg, REL_COMMENTS));
            let mut list = threads.map_or(Vec::new(), |xml| {
                read_threads(&xml, persons.get_or_insert_with(|| read_persons(pkg, book)), left)
            });
            let threaded: HashSet<_> = list.iter().map(|note| note.cell).collect();
            let notes = notes.map_or(Vec::new(), |xml| read_notes(xml, read, left - list.len()));
            list.extend(notes.into_iter().filter(|note| !threaded.contains(&note.cell)));
            left -= list.len();
            if !list.is_empty() {
                index.notes = Rc::new(Notes::of(list, index.merges.clone()));
            }
        }
    }

    /// Those of `list` in their order, on a sheet with the regions `merges`.
    fn of(mut list: Vec<Note>, merges: Rc<Merges>) -> Self {
        for note in &mut list {
            note.cell = merges.at(note.cell.0, note.cell.1).map_or(note.cell, |region| region.first());
        }
        list.sort_by_key(|note| note.cell);
        let mut first = 0;
        for (i, note) in list.iter_mut().enumerate() {
            match &mut note.answers {
                Some(to) => *to = first,
                None => first = i as u32,
            }
        }
        Notes { list, merges }
    }

    /// The text of the note at `cell`, whose box lies on the sheet from now on. There is none if
    /// it does so already, and a thread has no box.
    pub(super) fn show(&self, (row, col): (u32, u32)) -> Option<CellString> {
        let cell = self.merges.at(row, col).map_or((row, col), |region| region.first());
        let note = self.within(cell, cell).1.first()?;
        (!note.is_thread && !note.shown.replace(true)).then(|| note.text.clone())
    }

    /// Those at a cell from `first` to `last`, row by row, and the place of the first of them.
    fn within(&self, first: (u32, u32), last: (u32, u32)) -> (usize, &[Note]) {
        let from = self.list.partition_point(|note| note.cell < first);
        let to = self.list.partition_point(|note| note.cell <= last);
        (from, &self.list[from..to.max(from)])
    }

    /// Marks the cells of `page` that have notes and lie in `view`, the corner of the page being
    /// at `(ox, oy)`. A merged region is one cell and has its mark in its own corner.
    pub(super) fn paint(p: &dyn Painter, page: &SheetPage, view: Rect, (ox, oy): (f64, f64)) {
        let notes = &*page.notes;
        if notes.list.is_empty() {
            return;
        }
        let (top, bottom) = visible_bands(&page.row_rails, view.y0, view.y1);
        let (Some(&first), Some(&last)) = (page.row_numbers.get(top), page.row_numbers[..bottom].last()) else { return };
        let in_rows = notes.within((first, 0), (last, u32::MAX)).1;
        for (is_thread, color) in [(false, NOTE_MARK), (true, THREAD_MARK)] {
            p.set_fill_style_str(color);
            p.begin_path();
            // The first note at a cell says how that is marked.
            let cells = in_rows.chunk_by(|a, b| a.cell == b.cell).map(|of_cell| &of_cell[0]);
            for &Note { cell: (row, col), .. } in cells.filter(|note| note.is_thread == is_thread) {
                let (last_row, last_col) = notes.merges.at(row, col).map_or((row, col), |region| (region.max_row, region.max_col));
                // Where a row or a column begins, and one that is past those of the page ends.
                let at = |rails: &[f64], first: u32, number: u32| rails[(number.saturating_sub(first) as usize).min(rails.len() - 1)];
                let (left, right) = (at(&page.col_rails, page.first_col, col), at(&page.col_rails, page.first_col, last_col + 1));
                let first_row = page.row_numbers[0];
                let (y, foot) = (at(&page.row_rails, first_row, row), at(&page.row_rails, first_row, last_row + 1));
                let side = MARK_PX.min(right - left).min(foot - y);
                if side <= 0.0 || right <= view.x0 || right - side >= view.x1 {
                    continue;
                }
                let (x, y) = (ox + right, oy + y);
                p.move_to(x - side, y);
                p.line_to(x, y);
                p.line_to(x, y + side);
                p.close_path();
            }
            p.fill();
        }
    }
}

// Declared, not measured in Excel: the size of the mark, and that a thread has another colour.
const MARK_PX: f64 = 6.0;
const NOTE_MARK: &str = "#ff0000";
const THREAD_MARK: &str = "#7f4ab5";

/// A note of a workbook.
pub(crate) struct Placed<'a> {
    /// Its number in the workbook, and that of the one which it answers.
    pub(crate) id: usize,
    pub(crate) answers: Option<usize>,
    pub(crate) sheet: usize,
    /// The first page of its sheet.
    pub(crate) page: usize,
    pub(crate) note: &'a Note,
}

impl SmlRenderer {
    /// How many notes the sheets before the sheet `sheet_idx` have. A note of the workbook has
    /// that and its place on its sheet as its number.
    fn notes_before(&self, sheet_idx: usize) -> usize {
        self.indexes[..sheet_idx].iter().map(|index| index.notes.list.len()).sum()
    }

    /// The notes of the sheets that can be seen.
    pub(crate) fn notes(&self) -> Vec<Placed<'_>> {
        let mut found = Vec::new();
        let mut first = 0;
        for (sheet, index) in self.indexes.iter().enumerate() {
            let list = &index.notes.list;
            if !list.is_empty() && self.sheet_state(sheet) == ooxml_sml::types::SheetState::Visible {
                let page = self.first_page(sheet);
                let numbered = list.iter().enumerate();
                found.extend(numbered.map(|(i, note)| Placed { id: first + i, answers: note.answers.map(|to| first + to as usize), sheet, page, note }));
            }
            first += list.len();
        }
        found
    }

    /// The numbers of the notes at the cell under a point of the grid's view, and where that
    /// cell is in it. A note whose box lies on the sheet is not one of them.
    pub(crate) fn grid_notes_at(&self, sheet_idx: usize, view: (f64, f64), scroll: (f64, f64), fonts: &FontCache) -> Option<(std::ops::Range<usize>, Xywh)> {
        let index = self.with_cells(sheet_idx).filter(|index| !index.notes.list.is_empty())?;
        let gs = self.ensure_geom(sheet_idx, fonts)?;
        let (x, y) = self.grid_point(sheet_idx, &gs.geom, view, scroll, fonts)?;
        let (row, col) = super::grid_cell(&gs.geom, (x, y))?;
        let region = index.merges.at(row, col);
        let first = region.map_or((row, col), |region| region.first());
        let last = region.map_or((row, col), |region| (region.max_row, region.max_col));
        let (from, found) = index.notes.within(first, first);
        if found.first().is_none_or(|note| note.shown.get()) {
            return None;
        }
        let (left, top) = (gs.geom.col_left(first.1), gs.geom.row_top(first.0));
        let size = (gs.geom.col_left(last.1 + 1) - left, gs.geom.row_top(last.0 + 1) - top);
        let from = self.notes_before(sheet_idx) + from;
        Some((from..from + found.len(), (view.0 + left - x, view.1 + top - y, size.0, size.1)))
    }
}
