//! What of a sheet is on paper by the names that Excel gives (§18.2.5): the areas that are
//! printed, and the rows and columns that each page has once more.

use std::cell::RefCell;

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::sml::grid::{self, SheetPage};
use crate::sml::{render, SmlRenderer};

use super::calibri_font_cache;
use super::look_tests::NS;
use super::tab_tests::open;
use super::window_tests::run_layout_native;
use super::STYLES;

/// Cells that each hold a number of their own, all as wide: 100 more than the row, and the column
/// after the point.
fn cells(rows: impl Iterator<Item = u32>, cols: u32) -> String {
    let cell = |row: u32, col: u32| format!(r#"<c r="{}{row}"><v>{}.{col:02}</v></c>"#, grid::col_letters(col), row + 100);
    rows.map(|row| format!(r#"<row r="{row}">{}</row>"#, (1..=cols).map(|col| cell(row, col)).collect::<String>())).collect()
}

/// A workbook of one sheet for each of `sheets`, with `names`, each of them for the sheet at a place.
fn book(sheets: &[String], names: &[(&str, &str, &str)]) -> SmlRenderer {
    let listed: String = (1..=sheets.len()).map(|n| format!(r#"<sheet name="S{n}" sheetId="{n}" r:id="rId{n}"/>"#)).collect();
    let names: String = names.iter().map(|(name, of, text)| format!(r#"<definedName name="_xlnm.{name}" {of}>{text}</definedName>"#)).collect();
    let book = format!(
        r#"<workbook xmlns="{NS}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{listed}</sheets><definedNames>{names}</definedNames></workbook>"#
    );
    let sheets: Vec<_> = sheets.iter().map(|xml| format!(r#"<worksheet xmlns="{NS}">{xml}</worksheet>"#)).collect();
    open(&book, STYLES, &sheets, &[])
}

const FIRST: &str = r#"localSheetId="0""#;

/// A sheet of 20 columns and 120 rows, which is 3 pages high and 2 wide.
fn printed(names: &[(&str, &str)]) -> SmlRenderer {
    let names: Vec<_> = names.iter().map(|(name, text)| (*name, FIRST, *text)).collect();
    book(&[format!("<sheetData>{}</sheetData>", cells(1..=120, 20))], &names)
}

/// The pages as the app has them: each is filled when it is first shown.
fn pages(r: &SmlRenderer) -> RefCell<Vec<SheetPage>> {
    let fc = calibri_font_cache();
    let (count, pages) = run_layout_native(r, &fc);
    for page in 0..count {
        r.ensure_page(page as usize, &pages);
    }
    let whole = r.paginate_all(&fc);
    assert_eq!(grid::geometry_hash(&pages.borrow()), grid::geometry_hash(&whole), "one way to make pages is as good as the other");
    pages
}

/// The texts on a page and where they stand.
fn drawn(page: &SheetPage) -> Vec<(String, f64, f64)> {
    let rec = RecordingPainter::new();
    render::paint_sheet_page(&rec, page, 0.0, 0.0, 816.0, 1056.0, &calibri_font_cache(), &Default::default(), &Default::default(), None).expect("paper");
    let text = |cmd| match cmd {
        DrawCmd::FillText { text, x, y } => Some((text, x, y)),
        _ => None,
    };
    rec.take().into_iter().filter_map(text).collect()
}

/// The names of the columns and the rows at the edges of a page, in the order of their places.
fn headings(page: &SheetPage) -> (String, Vec<u32>) {
    let mut texts = drawn(page);
    texts.sort_by(|a, b| a.1.total_cmp(&b.1));
    let cols = texts.iter().filter(|(text, ..)| text.chars().all(|c| c.is_ascii_uppercase())).map(|(text, ..)| &**text).collect();
    texts.sort_by(|a, b| a.2.total_cmp(&b.2));
    (cols, texts.iter().filter_map(|(text, ..)| text.parse().ok()).collect())
}

/// Those of each page: its columns, the first two of its rows and the last.
fn on_paper(r: &SmlRenderer) -> Vec<(String, u32, u32, u32)> {
    let of_page = |page: &SheetPage| {
        let (cols, rows) = headings(page);
        (cols, rows[0], rows[1.min(rows.len() - 1)], rows[rows.len() - 1])
    };
    pages(r).borrow().iter().map(of_page).collect()
}

fn page(cols: &str, first: u32, second: u32, last: u32) -> (String, u32, u32, u32) {
    (cols.to_string(), first, second, last)
}

// ─── Areas ───────────────────────────────────────────────────────────────────

#[test]
fn only_the_area_that_the_workbook_names_is_on_paper() {
    let whole = on_paper(&printed(&[]));
    assert_eq!(whole.len(), 6);
    assert_eq!([&whole[0], &whole[5]], [&page("ABCDEFGHIJKL", 1, 2, 52), &page("MNOPQRST", 105, 106, 120)]);
    let r = printed(&[("Print&#95;Area", "S1!$C$5:$E$9")]);
    assert_eq!(on_paper(&r), [page("CDE", 5, 6, 9)]);
    let texts = drawn(&pages(&r).borrow()[0]);
    assert!(texts.iter().any(|(text, ..)| text == "105.03") && !texts.iter().any(|(text, ..)| text == "105.02" || text == "110.03"), "{texts:?}");
}

#[test]
fn each_area_begins_a_page() {
    let r = printed(&[("Print_Area", "S1!$P$100:$Q$101, 'S1'!$A$1:$B$60,S1!$C$7")]);
    let all = [page("PQ", 100, 101, 101), page("AB", 1, 2, 52), page("AB", 53, 54, 60), page("C", 7, 7, 7)];
    assert_eq!(on_paper(&r), all, "in the order of the list");
    let fc = calibri_font_cache();
    let page_of = |row, col| r.locate_cell_rect(0, row, col, &fc).map(|(page, ..)| page);
    assert_eq!([page_of(101, 17), page_of(60, 1), page_of(7, 3)], [Some(0), Some(2), Some(3)]);
    assert_eq!([page_of(8, 3), page_of(61, 1)], [None, None], "on no page");
}

#[test]
fn an_area_of_whole_columns_ends_with_the_sheet() {
    assert_eq!(on_paper(&printed(&[("Print_Area", "S1!$B:$C")])), [page("BC", 1, 2, 52), page("BC", 53, 54, 104), page("BC", 105, 106, 120)]);
    assert_eq!(on_paper(&printed(&[("Print_Area", "S1!$3:$4")])), [page("ABCDEFGHIJKLM", 3, 4, 4), page("NOPQRST", 3, 4, 4)]);
    // One that is given by its cells is there as it is given, also where nothing is.
    assert_eq!(on_paper(&printed(&[("Print_Area", "S1!$X$130:$Y$140")])), [page("XY", 130, 131, 140)]);
}

#[test]
fn a_name_is_for_one_sheet_and_the_first_counts() {
    let sheets = ["<sheetData/>".to_string(), format!("<sheetData>{}</sheetData>", cells(1..=3, 3))];
    let of = |names: &[(&str, &str, &str)]| on_paper(&book(&sheets, names)).split_off(1);
    let whole = [page("ABC", 1, 2, 3)];
    assert_eq!(of(&[]), whole);
    assert_eq!(of(&[("Print_Area", FIRST, "S2!$A$1")]), whole, "for the other sheet");
    assert_eq!(of(&[("Print_Area", "", "S2!$A$1")]), whole, "for no sheet");
    let second = r#"localSheetId="1""#;
    assert_eq!(of(&[("print_area", second, "S2!$A$2:$B$3"), ("Print_Area", second, "S2!$C$1")]), [page("AB", 2, 3, 3)]);
}

#[test]
fn an_area_that_cannot_be_read_leaves_the_whole_sheet() {
    let whole = on_paper(&printed(&[]));
    for text in ["OFFSET(S1!$A$1,0,0,2,2)", "S1!#REF!", "S1!$A$1:$B$2,S1!#REF!", "Other", "", "'S1!$A$1", "S1!$A$1,", "S1!$XFE$1", "S1!$A$0:$A$2"] {
        assert_eq!(on_paper(&printed(&[("Print_Area", text)])), whole, "{text}");
    }
}

// ─── Titles ──────────────────────────────────────────────────────────────────

#[test]
fn title_rows_are_on_each_page_after_them() {
    let r = printed(&[("Print_Titles", "S1!$1:$2")]);
    let all = on_paper(&r);
    assert_eq!(all[..3], [page("ABCDEFGHIJKL", 1, 2, 52), page("ABCDEFGHIJKL", 1, 2, 102), page("ABCDEFGHIJKL", 1, 2, 120)]);
    assert_eq!(all[3], page("MNOPQRST", 1, 2, 52));
    let pages = pages(&r);
    let (_, rows) = headings(&pages.borrow()[1]);
    assert_eq!(rows[..4], [1, 2, 53, 54], "a page has two rows less of its own");
    let height = |page: usize, cell: &str| drawn(&pages.borrow()[page]).into_iter().find(|(text, ..)| text == cell).map(|(.., y)| y.round());
    let title = height(0, "102.01").expect("a title");
    assert_eq!([height(1, "102.01"), height(1, "153.01")], [Some(title), Some(title + 20.0)], "at the top, and the page below it");
}

#[test]
fn title_columns_are_on_each_page_beside_them() {
    let r = printed(&[("Print_Titles", "S1!$A:$B,S1!$1:$1")]);
    let all = on_paper(&r);
    assert_eq!(all.len(), 6);
    assert_eq!([&all[0], &all[4]], [&page("ABCDEFGHIJKL", 1, 2, 52), &page("ABMNOPQRST", 1, 53, 103)]);
    let texts = drawn(&pages(&r).borrow()[4]);
    let place = |cell: &str| texts.iter().find(|(text, ..)| text == cell).map(|(_, x, y)| (*x, *y)).unwrap_or_else(|| panic!("{cell}"));
    let ((corner_x, corner_y), (x, y)) = (place("101.02"), place("153.13"));
    assert_eq!([place("101.13"), place("153.02")], [(x, corner_y), (corner_x, y)], "the rows above and the columns beside");
    assert!(texts.iter().all(|(text, ..)| text != "101.03" && text != "102.01"));
}

#[test]
fn a_title_is_not_before_its_own_page() {
    let all = on_paper(&printed(&[("Print_Titles", "S1!$60:$61")]));
    assert_eq!(all[..3], [page("ABCDEFGHIJKL", 1, 2, 52), page("ABCDEFGHIJKL", 53, 54, 104), page("ABCDEFGHIJKL", 60, 61, 120)]);
    let r = printed(&[("Print_Titles", "S1!$3:$4"), ("Print_Area", "S1!$C$2:$D$3,S1!$C$90:$D$91")]);
    assert_eq!(on_paper(&r), [page("CD", 2, 3, 3), page("CD", 3, 4, 91)], "also from outside the area");
}

#[test]
fn titles_that_leave_no_room_are_left_out() {
    let whole = on_paper(&printed(&[]));
    for text in ["S1!$1:$53", "S1!$A:$N", "S1!$1:$1048576", "S1!$A$1:$B$2"] {
        assert_eq!(on_paper(&printed(&[("Print_Titles", text)])), whole, "{text}");
    }
}

#[test]
fn a_title_is_the_cell_that_it_repeats() {
    let r = printed(&[("Print_Titles", "S1!$A:$A,S1!$1:$1")]);
    let (pages, fc) = (pages(&r), calibri_font_cache());
    let (left, top) = grid::gutter_dims(&pages.borrow()[4]);
    let at = |x: f64, y: f64| SmlRenderer::cell_at(&pages, 4, left + x, top + y).expect("a cell").0;
    assert_eq!([at(5.0, 5.0), at(70.0, 5.0), at(5.0, 25.0), at(70.0, 25.0)], ["A1", "M1", "A53", "M53"]);
    let (page, x, y, w, h) = r.locate_cell_rect(0, 53, 13, &fc).expect("a place");
    assert_eq!((page, x, y, w, h), (4, left + 61.0, top + 20.0, 61.0, 20.0));
    assert_eq!(r.locate_cell_rect(0, 1, 1, &fc).map(|(page, ..)| page), Some(0), "where it is at home");
}

// ─── Limits ──────────────────────────────────────────────────────────────────

#[test]
fn many_areas_are_no_more_than_a_sheet() {
    let sheet = r#"<sheetData><row r="1048576"><c r="XFD1048576"><v>1</v></c></row></sheetData>"#.to_string();
    let count = |area: &str, titles: &str| {
        let names = [("Print_Area", FIRST, &*vec![area; 8_000 / (area.len() + 1)].join(",")), ("Print_Titles", FIRST, titles)];
        run_layout_native(&book(&[sheet.clone()], &names), &calibri_font_cache()).0
    };
    assert_eq!(count("A:A", ""), 1_048_576u32.div_ceil(52), "the first has as many rows as there are");
    assert_eq!(count("XFD9", "$XFA:$XFB,$1:$40"), 1_600);
}

/// A page has its cells between the margins of the paper, and no cell is on none.
#[test]
fn all_cells_are_on_the_paper() {
    let xml = format!(r#"<worksheet xmlns="{NS}"><sheetData>{}</sheetData></worksheet>"#, cells(1..=120, 20));
    let book = format!(r#"<workbook xmlns="{NS}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#);
    let r = SmlRenderer::from_xlsx(super::tab_tests::package(&book, STYLES, &[xml], &[])).expect("a workbook");
    let pages = r.paginate_all(&calibri_font_cache());
    for page in &pages {
        let (beside, above) = grid::gutter_dims(page);
        let (w, h) = page.size();
        assert!(2.0 * grid::MARGIN + beside + w <= grid::PAPER.0, "{w} wide");
        assert!(2.0 * grid::MARGIN + above + h <= grid::PAPER.1, "{h} high");
    }
    assert_eq!(pages.iter().map(|page| page.cells.len()).sum::<usize>(), 120 * 20);
}
