//! The grid and the printed pages begin at A1, however far on the first cell of a
//! sheet is, and go as far as its cells do, merged ones too.

use std::collections::HashMap;

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::sml::select::{CellRange, CellSelection};
use crate::sml::{grid, SmlRenderer};
use crate::SearchOpts;

use super::calibri_font_cache;
use super::look_tests::{drawn, open, views};
use super::window_tests::run_layout_native;

/// Its first cell is C5, "plain". Column A is 35 pixels wide and yellow, B is
/// hidden, and C is 61 wide. Row 2 is 40 pixels high, 3 is hidden, and the
/// others are 20.
fn sheet(before: &str) -> SmlRenderer {
    let fills = r#"<fills><fill/><fill/><fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/></patternFill></fill></fills>"#;
    open(
        &format!(r#"<fonts><font><sz val="11"/><name val="Calibri"/></font></fonts>{fills}<borders><border/></borders><cellXfs><xf/><xf fillId="2"/></cellXfs>"#),
        &format!(
            r#"{before}<cols><col min="1" max="1" width="5" customWidth="1" style="1"/><col min="2" max="2" hidden="1"/></cols><sheetData><row r="2" ht="30"/><row r="3" hidden="1"/><row r="5"><c r="C5" t="s"><v>0</v></c></row><row r="40"><c r="H40"><v>7</v></c></row></sheetData>"#
        ),
    )
}

fn grid_at(r: &SmlRenderer, scroll: (f64, f64)) -> Vec<DrawCmd> {
    let rec = RecordingPainter::new();
    r.paint_grid_into(&rec, 0, scroll.0, scroll.1, 1200.0, 600.0, 1.0, &calibri_font_cache(), &HashMap::new(), None, None, None)
        .expect("grid");
    rec.take()
}

/// The texts that a view draws, headings and cells, and where.
fn texts(cmds: &[DrawCmd]) -> Vec<(&str, f64, f64)> {
    cmds.iter()
        .filter_map(|cmd| match cmd {
            DrawCmd::FillText { text, x, y } => Some((text.as_str(), *x, *y)),
            _ => None,
        })
        .collect()
}

#[test]
fn the_rows_and_columns_before_the_first_cell_are_there() {
    let r = sheet("");
    let fc = calibri_font_cache();
    let corner = (grid::row_gutter_width_for_max_row(40), grid::COL_GUTTER_H);
    let cmds = grid_at(&r, (0.0, 0.0));
    let names: Vec<&str> = texts(&cmds).iter().map(|t| t.0).collect();
    assert_eq!(names[..2], ["plain", "A"], "the first cell and the first heading");
    assert!(!names.contains(&"B") && !names.contains(&"3"), "what is hidden stays so");
    let row_1 = names.iter().position(|n| *n == "1").expect("row 1");
    assert_eq!(names[row_1..row_1 + 4], ["1", "2", "4", "5"]);
    // Two rows of 20 pixels and one of 40 are above the cell, 35 pixels beside it.
    let (_, x, y) = texts(&cmds)[0];
    assert!((35.0..45.0).contains(&(x - corner.0)) && (80.0..100.0).contains(&(y - corner.1)), "{x} {y}");
    assert_eq!(drawn(cmds, corner).at(17.0, 30.0), "#FFFF00", "a column's own format");

    let at = |x: f64, y: f64| r.grid_cell_at(0, corner.0 + x, corner.1 + y, 0.0, 0.0, &fc).expect("a cell");
    assert_eq!(at(5.0, 5.0), ("A1".into(), "".into(), "".into()));
    assert_eq!(at(40.0, 85.0).0, "C5");
    assert_eq!(r.grid_extent(0, &fc), Some((corner.0 + 35.0 + 6.0 * 61.0, corner.1 + 40.0 + 37.0 * 20.0 + 20.0)));
}

#[test]
fn paper_has_the_rows_and_columns_before_the_first_cell_too() {
    let r = sheet("");
    let fc = calibri_font_cache();
    let [grid, paper] = views(&r, &fc);
    assert_eq!(paper.texts[0], grid.texts[0], "the first cell");
    assert_eq!(paper.at(17.0, 30.0), "#FFFF00", "a column's own format");
}

/// Of a sheet with one cell, in `row` and `col`: the number of its pages, the one that a
/// search says the cell is on, counted from 0, and the first cell of that page.
fn page_of_a_cell(row: u32, col: u32) -> (u32, usize, String) {
    let name = |row: u32, col: u32| format!("{}{row}", grid::col_letters(col));
    let cell = name(row, col);
    let r = open("", &format!(r#"<sheetData><row r="{row}"><c r="{cell}" t="s"><v>0</v></c></row></sheetData>"#));
    let fc = calibri_font_cache();
    let (count, pages) = run_layout_native(&r, &fc);
    let found = r.search_sheet(0, "plain", SearchOpts::default(), &fc)[0].flat_page;
    r.ensure_page(found, &pages);
    let page = &pages.borrow()[found];
    assert!(page.cells.iter().any(|there| there.ref_a1 == cell), "{cell} is there");
    assert_eq!(r.locate_cell_rect(0, row, col, &fc).expect("a place on paper").0, found);
    (count, found, name(page.row_numbers[0], page.first_col))
}

/// Pages have 52 rows and 13 columns here.
#[test]
fn empty_pages_come_before_a_cell_that_is_far_on() {
    assert_eq!(page_of_a_cell(52, 13), (1, 0, "A1".into()));
    assert_eq!(page_of_a_cell(53, 13), (2, 1, "A53".into()));
    assert_eq!(page_of_a_cell(53, 14), (4, 3, "N53".into()), "the pages below A1 come before those beside it");
}

#[test]
fn a_million_empty_pages_do_not() {
    assert_eq!(page_of_a_cell(52_001, 1), (1_001, 1_000, "A52001".into()));
    assert_eq!(page_of_a_cell(52_053, 1), (1, 0, "A52053".into()));
    // The page of the last cell begins where it would after all the others.
    assert_eq!(page_of_a_cell(1_048_576, 16_384), (1, 0, grid::col_letters(1_260 * 13 + 1) + "1048529"));
}

#[test]
fn what_finds_a_cell_agrees_on_where_it_is() {
    let r = sheet("");
    let fc = calibri_font_cache();
    let options = SearchOpts { case_sensitive: false, whole_word: false, workbook: false };
    let found = &r.search_sheet(0, "plain", options, &fc)[0];
    assert_eq!((found.grid_x, found.grid_y), (35.0, 80.0));
    let selection = CellSelection { sheet: 0, range: CellRange::new(5, 3, 5, 3), anchor_row: 5, anchor_col: 3 };
    let geom = &r.ensure_geom(0, &fc).expect("geometry").geom;
    let box_of = crate::sml::select::cell_sel_paint(geom, &Default::default(), &selection);
    assert_eq!([box_of.x0, box_of.y0, box_of.x1, box_of.y1], [35.0, 80.0, 96.0, 100.0]);
}

#[test]
fn rows_and_columns_before_the_first_cell_can_be_frozen() {
    let (r, fc) = (sheet(
        r#"<sheetViews><sheetView workbookViewId="0"><pane xSplit="1" ySplit="2" topLeftCell="D6" state="frozen"/></sheetView></sheetViews>"#,
    ), calibri_font_cache());
    let (_, bands, x, y) = r.grid_pane_info(0, &fc).expect("a pane");
    assert_eq!((bands.band_w, bands.band_h), (35.0, 60.0), "column A and rows 1 and 2");
    assert_eq!((x, y), (61.0, 40.0), "scrolled past column C and rows 4 and 5");
    let cmds = grid_at(&r, (x, y));
    for there in ["A", "D", "1", "2", "6"] {
        assert!(texts(&cmds).iter().any(|(text, ..)| *text == there), "{there}");
    }
    let corner = (grid::row_gutter_width_for_max_row(40), grid::COL_GUTTER_H);
    let at = |to: (f64, f64)| r.grid_cell_at(0, corner.0 + to.0, corner.1 + to.1, x, y, &fc).expect("a cell").0;
    assert_eq!([(34.0, 59.0), (36.0, 59.0), (34.0, 61.0), (36.0, 61.0)].map(at), ["A2", "D2", "A6", "D6"]);
}

#[test]
fn a_picture_before_the_first_cell_shows() {
    let bytes = super::drawing_tests::xlsx_with_drawing_in(
        super::drawing_tests::DRAWING_TWO_CELL,
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><cols><col min="1" max="1" width="5" customWidth="1"/></cols><sheetData><row r="9"><c r="D9"><v>7</v></c></row></sheetData><drawing r:id="rId1"/></worksheet>"#,
    );
    let mut r = SmlRenderer::from_xlsx(bytes).expect("from_xlsx");
    let key = r.take_images()[0].0.clone();
    let cmds = grid_at(&r, (0.0, 0.0));
    let at = cmds.iter().find_map(|cmd| match cmd {
        DrawCmd::DrawImage { key: k, dx, dy, .. } if *k == key => Some((*dx, *dy)),
        _ => None,
    });
    // One pixel into column B and two into row 2.
    let gutter = grid::row_gutter_width_for_max_row(9);
    assert_eq!(at, Some((gutter + 35.0 + 1.0, grid::COL_GUTTER_H + 20.0 + 2.0)));
}

/// The last cell there is, alone in its sheet: a view of it, and one of A1, draw
/// what they show and no more.
#[test]
fn a_view_costs_what_it_shows_wherever_the_first_cell_is() {
    let at = |cell: &str, row: u32| {
        open("", &format!(r#"<sheetData><row r="{row}"><c r="{cell}"><v>7</v></c></row></sheetData>"#))
    };
    let (near, far) = (at("A1", 1), at("XFD1048576", 1_048_576));
    let fc = calibri_font_cache();
    let (width, height) = far.grid_extent(0, &fc).expect("extent");
    assert!(width > 900_000.0 && height > 20_000_000.0);
    let first = grid_at(&far, (0.0, 0.0));
    assert!(first.len() <= grid_at(&near, (0.0, 0.0)).len(), "{}", first.len());
    let last = grid_at(&far, (width - 1200.0, height - 600.0));
    assert!(last.len() < 2 * first.len(), "{}", last.len());
    assert!(["7", "XFD", "1048576"].iter().all(|there| texts(&last).iter().any(|(text, ..)| text == there)));
}

/// A title in A1 that is merged over six columns of 61 pixels, five of them
/// empty, and a region that ends in row 9, below the last cell.
#[test]
fn a_merged_title_has_its_whole_width() {
    let r = open(
        r#"<cellXfs><xf/><xf><alignment horizontal="center"/></xf></cellXfs>"#,
        r#"<sheetData><row r="1"><c r="A1" s="1" t="s"><v>0</v></c></row><row r="3"><c r="A3"><v>7</v></c></row></sheetData><mergeCells><mergeCell ref="A1:F1"/><mergeCell ref="A5:B9"/></mergeCells>"#,
    );
    let fc = calibri_font_cache();
    let [grid, paper] = views(&r, &fc);
    let title = |view: &super::look_tests::Drawn| view.texts.iter().find(|t| t.text == "plain").expect("a title").x;
    assert!((150.0..183.0).contains(&title(&grid)), "about the middle, at 183: {}", title(&grid));
    assert_eq!(title(&grid), title(&paper));
    let gutter = grid::row_gutter_width_for_max_row(9);
    assert_eq!(r.grid_extent(0, &fc), Some((gutter + 6.0 * 61.0, grid::COL_GUTTER_H + 9.0 * 20.0)));
}

/// All cells of a sheet merged into one, as Excel writes it for "select all,
/// merge": a view shows one box, and no more of it than fits.
#[test]
fn a_merge_over_the_whole_sheet_costs_what_shows_of_it() {
    let one = r#"<sheetData><row r="1"><c r="A1"><v>7</v></c><c r="B1"><v>8.5</v></c></row></sheetData>"#;
    let whole = open("", &format!(r#"{one}<mergeCells><mergeCell ref="A1:XFD1048576"/></mergeCells>"#));
    let fc = calibri_font_cache();
    let (width, height) = whole.grid_extent(0, &fc).expect("extent");
    let plain = grid_at(&open("", one), (0.0, 0.0)).len();
    for scroll in [(0.0, 0.0), (width / 2.0, height / 2.0), (width - 1200.0, height - 600.0)] {
        let cmds = grid_at(&whole, scroll);
        assert!(!texts(&cmds).iter().any(|(text, ..)| *text == "8.5"), "B1 is covered");
        assert!(cmds.len() < 2 * plain, "{} at {scroll:?}", cmds.len());
    }
}
