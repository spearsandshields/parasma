//! The notes and the threads of a sheet: what is read of them, which cells have a mark, and what
//! is at a point of the grid.

use std::cell::Cell;
use std::collections::HashMap;

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::engine::opc::OpcPackage;
use crate::sml::model::parse_a1;
use crate::sml::{grid, index_sheets, notes, render, SmlRenderer, WorkbookPart};
use crate::test_clock::processor_seconds;
use crate::{LoadedDoc, Viewer};

use super::calibri_font_cache;
use super::look_tests::NS;
use super::object_tests::{COL, ROW};
use super::tab_tests::{package, rels};
use super::window_tests::poll_ready;
use super::STYLES;

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
pub(super) const COMMENTS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments";
pub(super) const THREADS: &str = "http://schemas.microsoft.com/office/2017/10/relationships/threadedComment";
const RED: &str = "#ff0000";
const VIOLET: &str = "#7f4ab5";

/// A sheet: the attributes of its entry in the workbook, its part, and the types and paths of the
/// parts that it is related to.
pub(super) type Sheet<'a> = (&'a str, String, &'a [(&'a str, &'a str)]);

pub(super) fn file(sheets: &[Sheet], parts: &[(&str, &str)]) -> Vec<u8> {
    let listed: String = (sheets.iter().zip(1..)).map(|((attributes, ..), n)| format!(r#"<sheet name="S{n}" {attributes} sheetId="{n}" r:id="rId{n}"/>"#)).collect();
    let book = format!(r#"<workbook xmlns="{NS}" xmlns:r="{REL}"><sheets>{listed}</sheets></workbook>"#);
    let related = |(_, _, related): &Sheet| -> String {
        rels(&(related.iter().zip(1..)).map(|((kind, path), n)| format!(r#"<Relationship Id="rId{n}" Type="{kind}" Target="/{path}"/>"#)).collect::<String>())
    };
    let related: Vec<_> = (sheets.iter().zip(1..)).map(|(sheet, n)| (format!("xl/worksheets/_rels/sheet{n}.xml.rels"), related(sheet))).collect();
    let mut all: Vec<_> = related.iter().map(|(path, xml)| (&**path, &**xml)).collect();
    all.extend(parts);
    let sheets: Vec<_> = sheets.iter().map(|(_, xml, _)| xml.clone()).collect();
    package(&book, STYLES, &sheets, &all)
}

pub(super) fn opened(sheets: &[Sheet], parts: &[(&str, &str)]) -> SmlRenderer {
    SmlRenderer::from_xlsx(file(sheets, parts)).expect("a workbook")
}

/// A sheet that is written as far as H30, with `views` before its cells and `rest` after them.
pub(super) fn sheet(views: &str, rest: &str) -> String {
    let cells = r#"<row r="1"><c r="A1"><v>1</v></c></row><row r="30"><c r="H30"><v>1</v></c></row>"#;
    format!(r#"<worksheet xmlns="{NS}" xmlns:r="{REL}">{views}<sheetData>{cells}</sheetData>{rest}</worksheet>"#)
}

pub(super) fn notes_part(authors: &str, notes: &str) -> String {
    format!(r#"<comments xmlns="{NS}"><authors>{authors}</authors><commentList>{notes}</commentList></comments>"#)
}

/// A note on each of `cells`, by Ann.
pub(super) fn notes_on(cells: &str) -> String {
    let notes: String = cells.split_whitespace().map(|cell| format!(r#"<comment ref="{cell}" authorId="0"><text><t>on {cell}</t></text></comment>"#)).collect();
    notes_part("<author>Ann</author>", &notes)
}

pub(super) fn threads_part(comments: &str) -> String {
    format!(r#"<ThreadedComments xmlns="http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments">{comments}</ThreadedComments>"#)
}

const NOTES: &[(&str, &str)] = &[(COMMENTS, "xl/comments1.xml")];
const BOTH: &[(&str, &str)] = &[(COMMENTS, "xl/comments1.xml"), (THREADS, "xl/threadedComments/threadedComment1.xml")];

/// One sheet with the notes of the part `notes`.
fn noted(views: &str, rest: &str, notes: &str) -> SmlRenderer {
    opened(&[("", sheet(views, rest), NOTES)], &[("xl/comments1.xml", notes)])
}

/// Each note of the workbook as one line: its number, its cell, who wrote it, and what.
fn said(r: &SmlRenderer) -> Vec<String> {
    let line = |note: notes::Placed| {
        let (row, col) = note.note.cell;
        let to = note.answers.map_or(String::new(), |to| format!(" to {to}"));
        let date = note.note.date.as_deref().map_or(String::new(), |date| format!(" on {date}"));
        format!("{}{to} {}!{}{row} {}{date}: {}", note.id, note.sheet, grid::col_letters(col), note.note.author, &*note.note.text)
    };
    r.notes().into_iter().map(line).collect()
}

// ─── What they say ───────────────────────────────────────────────────────────

#[test]
fn a_note_has_its_author_and_its_text() {
    let notes = [
        r#"<comment ref="C3" authorId="1"><text><r><rPr><b/></rPr><t>Bob &amp; Al:</t></r><r><t xml:space="preserve">&#10;two lines </t></r></text></comment>"#,
        r#"<comment ref="D5" authorId="0"><text><t> &#233;&#x1F600;&#60;b&#62; &#38;amp; &#xD800;&#x;</t></text></comment>"#,
        "<comment ref=\"A1\" authorId=\"0\"><text><t>one\r\ntwo</t></text></comment>",
        r#"<comment ref="A1" authorId="1"><text><t>a second one on the cell</t></text></comment>"#,
        r#"<comment ref="B1"/>"#,
        r#"<comment ref="B2" authorId="7"><text/></comment>"#,
        r#"<comment ref="nowhere" authorId="0"><text><t>lost</t></text></comment>"#,
        r#"<comment ref="D4" authorId="2"><text><t>&lt;img src=x onerror=alert(1)&gt;</t></text></comment>"#,
    ];
    let r = noted("", "", &notes_part("<author>Ann</author><author>Bob &amp; Al</author><author/>", &notes.concat()));
    let expected = [
        "0 0!A1 Ann: one\ntwo",
        "1 0!B1 : ",
        "2 0!B2 : ",
        "3 0!C3 Bob & Al: Bob & Al:\ntwo lines ",
        "4 0!D4 : <img src=x onerror=alert(1)>",
        "5 0!D5 Ann: \u{e9}\u{1f600}<b> &amp; ",
    ];
    assert_eq!(said(&r), expected);
}

/// XML 1.0 §2.7: what stands in CDATA is text too.
#[test]
fn notes_and_threads_can_stand_in_cdata() {
    let notes = notes_part("<author><![CDATA[Ann & Co]]></author>", r#"<comment ref="A1" authorId="0"><text><t>a <![CDATA[<b> &amp;]]> c</t></text></comment>"#);
    assert_eq!(said(&noted("", "", &notes)), ["0 0!A1 Ann & Co: a <b> &amp; c"]);
    let thread = threads_part(r#"<threadedComment ref="A1" id="{a}"><text>x<![CDATA[ < ]]>y</text></threadedComment>"#);
    let r = opened(&[("", sheet("", ""), BOTH)], &[("xl/comments1.xml", &notes_on("A1")), ("xl/threadedComments/threadedComment1.xml", &thread)]);
    assert_eq!(said(&r), ["0 0!A1 : x < y"]);
}

#[test]
fn a_thread_stands_in_place_of_its_note() {
    let threads = [
        r#"<threadedComment ref="B2" dT="2026-01-02T03:04:05.67" personId="{1}" id="{a}"><text>is this right?</text></threadedComment>"#,
        r#"<threadedComment ref="A1" personId="{9}" id="{b}" done="1"><text>of nobody</text></threadedComment>"#,
        r#"<threadedComment ref="B2" dT="2026-01-03T00:00:00.00" personId="{2}" id="{c}" parentId="{a}"><text>yes &amp; no</text><mentions/></threadedComment>"#,
        r#"<threadedComment ref="B2" personId="{1}" id="{d}" parentId="{c}"><text>an answer to the answer</text></threadedComment>"#,
        r#"<threadedComment ref="C3" personId="{1}" id="{e}" parentId="{gone}"/>"#,
    ];
    let notes = notes_on("A1 B2 D4");
    let persons = r#"<personList xmlns="http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments"><person displayName="Ann" id="{1}" userId="u" providerId="None"/><person displayName="Bob &amp; Al" id="{2}"/></personList>"#;
    let parts = [("xl/comments1.xml", &*notes), ("xl/threadedComments/threadedComment1.xml", &*threads_part(&threads.concat())), ("xl/persons/person.xml", persons)];
    let r = opened(&[("", sheet("", ""), BOTH)], &parts);
    let expected = [
        "0 0!A1 : of nobody",
        "1 0!B2 Ann on 2026-01-02T03:04:05.67: is this right?",
        "2 to 1 0!B2 Bob & Al on 2026-01-03T00:00:00.00: yes & no",
        "3 to 1 0!B2 Ann: an answer to the answer",
        "4 0!C3 Ann: ",
        "5 0!D4 Ann: on D4",
    ];
    assert_eq!(said(&r), expected);
    assert_eq!(marks(&r, (0.0, 0.0)), [(RED, "D4".into()), (VIOLET, "A1".into()), (VIOLET, "B2".into()), (VIOLET, "C3".into())]);
}

/// The numbers count those of hidden sheets too, so that they are the same whatever is asked.
#[test]
fn those_of_hidden_sheets_are_not_told() {
    let sheets = [("", sheet("", ""), NOTES), (r#"state="hidden""#, sheet("", ""), NOTES), (r#"state="veryHidden""#, sheet("", ""), NOTES), ("", sheet("", ""), &[]), ("", sheet("", ""), NOTES)];
    let mut viewer = Viewer::new().expect("viewer");
    viewer.font_cache = calibri_font_cache();
    viewer.load_xlsx(file(&sheets, &[("xl/comments1.xml", &notes_on("A1 B2"))])).expect("a workbook");
    let LoadedDoc::Sml(book) = &viewer.loaded else { panic!("a workbook") };
    poll_ready(book.run_layout(&viewer.sml_pages, &Cell::new(0), &viewer.font_cache, |_| Ok(()))).expect("layout");
    assert_eq!(said(book), ["0 0!A1 Ann: on A1", "1 0!B2 Ann: on B2", "6 4!A1 Ann: on A1", "7 4!B2 Ann: on B2"]);
    let pages: Vec<_> = book.notes().iter().map(|note| note.page).collect();
    assert_eq!(pages[..2], [0, 0]);
    assert!(pages[2] > 0 && pages[2] == pages[3], "the first page of the last sheet: {pages:?}");
    assert_eq!(at(book, 4, (0.0, 0.0), "B2").expect("a note").0, 7..8);
}

// ─── The marks ───────────────────────────────────────────────────────────────

/// The colour of each mark among `cmds`, and the corner that it stands in, from `corner` on.
fn drawn(cmds: &[DrawCmd], corner: (f64, f64)) -> Vec<(&str, f64, f64, f64)> {
    let (mut found, mut fill, mut path) = (Vec::new(), "", Vec::new());
    for cmd in cmds {
        match *cmd {
            DrawCmd::SetFillStyle(ref color) => fill = color,
            DrawCmd::BeginPath => path.clear(),
            DrawCmd::MoveTo { x, y } | DrawCmd::LineTo { x, y } => path.push((x, y)),
            DrawCmd::Fill if [RED, VIOLET].contains(&fill) => {
                for corners in path.chunks(3) {
                    let [(left, top), (x, y), (right, foot)] = *corners else { panic!("three corners") };
                    assert!(top == y && right == x && x - left == foot - y, "a mark in the upper right corner: {corners:?}");
                    found.push((fill, x - corner.0, y - corner.1, x - left));
                }
            }
            _ => {}
        }
    }
    found
}

fn on_grid(r: &SmlRenderer, scroll: (f64, f64)) -> Vec<DrawCmd> {
    let rec = RecordingPainter::new();
    r.paint_grid_into(&rec, 0, scroll.0, scroll.1, 600.0, 400.0, 1.0, &calibri_font_cache(), &Default::default(), None, None, None).expect("grid");
    rec.take()
}

/// The marks of the first sheet's grid: the colour of each, and the cell of the view that it
/// stands in, all being of one size.
fn marks(r: &SmlRenderer, scroll: (f64, f64)) -> Vec<(&'static str, String)> {
    let corner = r.ensure_geom(0, &calibri_font_cache()).expect("a grid").geom.gutters();
    let cell = |x: f64, y: f64| format!("{}{}", grid::col_letters((x / COL as f64).round() as u32), (y / ROW as f64).round() + 1.0);
    let cmds = on_grid(r, scroll);
    let found = drawn(&cmds, corner);
    found.into_iter().map(|(color, x, y, side)| {
        assert_eq!(side, 6.0);
        (if color == RED { RED } else { VIOLET }, cell(x, y))
    }).collect()
}

fn red(cells: &[&str]) -> Vec<(&'static str, String)> {
    cells.iter().map(|cell| (RED, cell.to_string())).collect()
}

#[test]
fn a_cell_with_a_note_has_a_mark_in_its_corner() {
    let r = noted("", "", &notes_on("B2 C2 H30 XFD1048576"));
    assert_eq!(marks(&r, (0.0, 0.0)), red(&["B2", "C2"]));
    let scroll = |cols: i64, rows: i64| ((cols * COL) as f64, (rows * ROW) as f64);
    assert_eq!(marks(&r, scroll(1, 1)), red(&["A1", "B1"]));
    assert_eq!(marks(&r, scroll(2, 1)), red(&["A1"]));
    assert_eq!(marks(&r, scroll(4, 20)), red(&["D10"]));
    // The grid goes on as far as there is something to read.
    let extent = &r.ensure_geom(0, &calibri_font_cache()).expect("a grid").geom;
    assert_eq!(extent.max_row, 1_048_576);
}

#[test]
fn a_merged_region_has_its_mark_in_its_own_corner() {
    let merged = r#"<mergeCells count="2"><mergeCell ref="B2:D4"/><mergeCell ref="F2:H9"/></mergeCells>"#;
    // The second note is on a cell that the first region covers, and two are on the second one.
    let r = noted("", merged, &notes_on("B2 C3 G5 H8"));
    assert_eq!(marks(&r, (0.0, 0.0)), red(&["D2", "H2"]));
    assert_eq!(said(&r).len(), 4, "all of them can be read");
}

#[test]
fn a_mark_is_not_larger_than_its_cell() {
    let columns = r#"<cols><col min="1" max="1" width="0.2" customWidth="1"/><col min="2" max="2" hidden="1" width="9"/></cols>"#;
    let rows = r#"<sheetData><row r="1" ht="3" customHeight="1"/><row r="2" hidden="1"/></sheetData>"#;
    let sheet = format!(r#"<worksheet xmlns="{NS}">{columns}{rows}</worksheet>"#);
    let r = opened(&[("", sheet, NOTES)], &[("xl/comments1.xml", &notes_on("A3 B3 C1 C2"))]);
    let corner = r.ensure_geom(0, &calibri_font_cache()).expect("a grid").geom.gutters();
    let cmds = on_grid(&r, (0.0, 0.0));
    let sides: Vec<_> = drawn(&cmds, corner).iter().map(|mark| mark.3).collect();
    assert_eq!(sides.len(), 2, "a hidden row and a hidden column have none: {sides:?}");
    assert_eq!(sides[0], 4.0, "3 points high");
    assert!(sides[1] < 6.0, "a narrow column");
}

#[test]
fn a_mark_lies_over_the_filter_button_and_under_no_text() {
    let r = noted("", r#"<autoFilter ref="B2:C9"/>"#, &notes_on("B2"));
    let cmds = on_grid(&r, (0.0, 0.0));
    let last = |found: &dyn Fn(&DrawCmd) -> bool| cmds.iter().rposition(found).expect("drawn");
    let fill = |color: &'static str| move |cmd: &DrawCmd| matches!(cmd, DrawCmd::SetFillStyle(fill) if **fill == *color);
    assert!(last(&fill("#fafafa")) < last(&fill(RED)), "a button is drawn first");
}

#[test]
fn a_frozen_cell_keeps_its_mark() {
    let views = r#"<sheetViews><sheetView workbookViewId="0"><pane xSplit="1" ySplit="1" topLeftCell="B2" state="frozen"/></sheetView></sheetViews>"#;
    let r = noted(views, "", &notes_on("A1 C1 A5 D6"));
    let mut found = marks(&r, (2.0 * COL as f64, 4.0 * ROW as f64));
    found.sort();
    // Two columns and four rows further, B2 of the view shows D6.
    assert_eq!(found, red(&["A1", "B2"]));
    let mut found = marks(&r, (COL as f64, 3.0 * ROW as f64));
    found.sort();
    assert_eq!(found, red(&["A1", "A2", "B1", "C3"]));
}

#[test]
fn paper_has_no_marks() {
    let r = noted("", "", &notes_on("A1 B2"));
    let fonts = calibri_font_cache();
    let pages = r.paginate_all(&fonts);
    let rec = RecordingPainter::new();
    render::paint_sheet_page(&rec, &pages[0], 0.0, 0.0, 816.0, 1056.0, &fonts, &HashMap::new(), &Default::default(), None).expect("paper");
    assert!(drawn(&rec.take(), (0.0, 0.0)).is_empty());
}

// ─── What is at a point ──────────────────────────────────────────────────────

type Found = (std::ops::Range<usize>, (f64, f64, f64, f64));

/// The notes at a point in the cell of the view that `cell` names, and the box of theirs from the
/// corner of the first one.
pub(super) fn at(r: &SmlRenderer, sheet: usize, scroll: (f64, f64), cell: &str) -> Option<Found> {
    let fonts = calibri_font_cache();
    let (left, top) = r.ensure_geom(sheet, &fonts).expect("a grid").geom.gutters();
    let (col, row) = parse_a1(cell).expect("a cell");
    let point = (left + ((col as i64 - 1) * COL + 9) as f64, top + ((row as i64 - 1) * ROW + 9) as f64);
    let (ids, (x, y, w, h)) = r.grid_notes_at(sheet, point, scroll, &fonts)?;
    Some((ids, (x - left, y - top, w, h)))
}

fn cells(col: i64, row: i64, cols: i64, rows: i64) -> (f64, f64, f64, f64) {
    ((col * COL) as f64, (row * ROW) as f64, (cols * COL) as f64, (rows * ROW) as f64)
}

#[test]
fn the_notes_at_a_point_are_those_of_its_cell() {
    let merged = r#"<mergeCells count="1"><mergeCell ref="D4:F6"/></mergeCells>"#;
    let r = noted("", merged, &notes_on("B2 C2 E5 D4 H30"));
    let none = (0.0, 0.0);
    assert_eq!(at(&r, 0, none, "B2"), Some((0..1, cells(1, 1, 1, 1))));
    assert_eq!(at(&r, 0, none, "C2"), Some((1..2, cells(2, 1, 1, 1))));
    assert_eq!(at(&r, 0, none, "B3"), None);
    assert_eq!(at(&r, 0, none, "F6"), Some((2..4, cells(3, 3, 3, 3))), "all of a merged region is one cell");
    let scrolled = ((7 * COL) as f64, (28 * ROW) as f64);
    assert_eq!(at(&r, 0, scrolled, "A2"), Some((4..5, cells(0, 1, 1, 1))));
    assert_eq!(at(&r, 0, ((4 * COL) as f64, (4 * ROW) as f64), "A1"), Some((2..4, cells(-1, -1, 3, 3))), "it begins before the view");
    let fonts = calibri_font_cache();
    assert_eq!(r.grid_notes_at(0, (2.0, 2.0), none, &fonts), None, "the headings");
    assert_eq!(r.grid_notes_at(9, (99.0, 99.0), none, &fonts), None, "no such sheet");
}

#[test]
fn a_point_of_a_frozen_cell_finds_what_shows_there() {
    let views = r#"<sheetViews><sheetView workbookViewId="0"><pane xSplit="1" ySplit="1" topLeftCell="B2" state="frozen"/></sheetView></sheetViews>"#;
    let r = noted(views, "", &notes_on("A1 D6"));
    let scroll = ((2 * COL) as f64, (4 * ROW) as f64);
    assert_eq!(at(&r, 0, scroll, "A1"), Some((0..1, cells(0, 0, 1, 1))));
    assert_eq!(at(&r, 0, scroll, "B2"), Some((1..2, cells(1, 1, 1, 1))));
    assert_eq!(at(&r, 0, scroll, "D6"), None);
}

// ─── Files that are made to do harm ──────────────────────────────────────────

/// Each case would take minutes if it were read again for each of its notes.
#[test]
fn a_part_with_very_many_notes_takes_little_time() {
    let open = r#"<comment ref="A1">"#.repeat(200_000);
    let texts = r#"<comment ref="A1"><text>"#.repeat(200_000);
    let started = processor_seconds();
    assert_eq!(said(&noted("", "", &notes_part("", &open))), ["0 0!A1 : "]);
    assert_eq!(said(&noted("", "", &notes_part("", &texts))).len(), 1);
    let took = processor_seconds() - started;
    assert!(took < 20.0, "{took} s");
}

#[test]
fn a_workbook_has_only_so_many_notes() {
    let row = |row: usize| format!(r#"<comment ref="A{row}" authorId="0"><text><t>a</t></text></comment>"#);
    let author = format!("<author>{}</author>", "n".repeat(1_000_000));
    let many = notes_part(&author, &(1..=notes::MAX_NOTES - 5).map(row).collect::<String>());
    let sheets = [("", sheet("", ""), NOTES), ("", sheet("", ""), NOTES), ("", sheet("", ""), NOTES)];
    let r = opened(&sheets, &[("xl/comments1.xml", &many)]);
    let notes = r.notes();
    assert_eq!(notes.len(), notes::MAX_NOTES);
    assert_eq!(notes.last().map(|note| (note.sheet, note.note.cell)), Some((1, (5, 1))));
    assert_eq!(notes[0].note.author.len(), 255);
}

#[test]
fn answers_count_like_other_notes() {
    let answer = |row: usize| format!(r#"<threadedComment ref="A{row}" id="{{{row}}}" parentId="{{1}}"><text>a</text></threadedComment>"#);
    let threads = threads_part(&(1..=notes::MAX_NOTES + 5).map(answer).collect::<String>());
    let sheets = [("", sheet("", ""), BOTH), ("", sheet("", ""), NOTES)];
    let r = opened(&sheets, &[("xl/comments1.xml", &notes_on("B2")), ("xl/threadedComments/threadedComment1.xml", &threads)]);
    assert_eq!(r.notes().len(), notes::MAX_NOTES);
}

/// The first sheet's reading of a part is free, and each other one counts.
#[test]
fn a_part_of_many_sheets_is_read_only_so_often() {
    let bytes = file(&[(); 4].map(|_| ("", sheet("", ""), NOTES)), &[("xl/comments1.xml", &notes_on("A1"))]);
    let sheets_with_notes = |most: usize| {
        let package = &mut OpcPackage::open(&bytes).expect("a package");
        let book = WorkbookPart::read(package).expect("a workbook");
        let names = (1..=4).map(|n| format!("S{n}").into()).collect();
        let (mut indexes, _) = index_sheets(names, |_| Ok(sheet("", "").into_bytes()), &Default::default(), &[], usize::MAX);
        notes::Notes::read(package, &book, &mut indexes, &|_| "".into(), most);
        indexes.iter().filter(|index| !index.notes.list.is_empty()).count()
    };
    assert_eq!(sheets_with_notes(usize::MAX), 4);
    assert_eq!(sheets_with_notes(0), 2);
}
