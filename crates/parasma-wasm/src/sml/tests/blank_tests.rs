//! Cells the sheet does not write: a row or a column that is formatted as a
//! whole shows its fill and borders there (§18.3.1.73, §18.3.1.13).

use crate::cull::Rect;
use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::sml::{grid, render, SmlRenderer};

use super::calibri_font_cache;
use super::look_tests::{drawn, open, views, Drawn};

const YELLOW: &str = "#FFFF00";
const GREEN: &str = "#00FF00";
const BLUE: &str = "#0000FF";
const PAPER: &str = "#ffffff";
/// The size of a cell where the file names none.
const CELL: (f64, f64) = (61.0, 20.0);

/// Format 0 is plain, 1 yellow, 2 green, and 3 has a thin blue box.
fn sheet(xml: &str) -> SmlRenderer {
    let solid = |rgb: &str| format!(r#"<fill><patternFill patternType="solid"><fgColor rgb="{rgb}"/></patternFill></fill>"#);
    let blue = ["left", "right", "top", "bottom"].map(|s| format!(r#"<{s} style="thin"><color rgb="FF0000FF"/></{s}>"#)).concat();
    open(
        &format!(
            r#"<fonts><font><sz val="11"/><name val="Calibri"/></font></fonts><fills><fill/><fill/>{}{}</fills><borders><border/><border>{blue}</border></borders><cellXfs><xf/><xf fillId="2"/><xf fillId="3"/><xf borderId="1"/></cellXfs>"#,
            solid("FFFFFF00"),
            solid("FF00FF00")
        ),
        xml,
    )
}

/// What shows in the middle of a cell.
fn look(view: &Drawn, column: u32, row: u32) -> &str {
    view.at((f64::from(column) - 0.5) * CELL.0, (f64::from(row) - 0.5) * CELL.1)
}

fn grid_at(r: &SmlRenderer, scroll: (f64, f64)) -> Vec<DrawCmd> {
    let rec = RecordingPainter::new();
    r.paint_grid_into(&rec, 0, scroll.0, scroll.1, 1200.0, 600.0, 1.0, &calibri_font_cache(), &Default::default(), None, None, None)
        .expect("grid");
    rec.take()
}

#[test]
fn a_cell_that_is_not_written_looks_as_its_row_or_else_its_column() {
    let r = sheet(
        r#"<cols><col min="3" max="3" style="1"/></cols><sheetData>
<row r="1"><c r="A1"><v>1</v></c><c r="H1"><v>1</v></c></row>
<row r="3"><c r="B3"/><c r="C3"/><c r="D3" s="2"/></row>
<row r="5" s="2" customFormat="1"><c r="B5"/><c r="D5" s="1"/><c r="F5" t="s"><v>1</v></c></row>
<row r="6" s="2"/>
<row r="7" customFormat="1"/>
<row r="9"><c r="A9"><f>1</f></c></row></sheetData>"#,
    );
    let [on_grid, on_paper] = views(&r, &calibri_font_cache());
    for view in [&on_grid, &on_paper] {
        let row = |row: u32| [1, 2, 3, 4, 8].map(|column| look(view, column, row));
        assert_eq!(row(1), [PAPER, PAPER, YELLOW, PAPER, PAPER], "a column between written cells");
        assert_eq!(row(2), [PAPER, PAPER, YELLOW, PAPER, PAPER], "in a row that is not written");
        assert_eq!(row(3), [PAPER, PAPER, PAPER, GREEN, PAPER], "a written cell has its own look or none");
        assert_eq!(row(5), [GREEN, PAPER, GREEN, YELLOW, GREEN], "a row before a column, and under a long text");
        assert_eq!(row(6), [PAPER, PAPER, YELLOW, PAPER, PAPER], "a row's format without customFormat");
        assert_eq!(row(7), [PAPER; 5], "the plain format is one too");
        assert_eq!(row(9), [PAPER, PAPER, YELLOW, PAPER, PAPER], "the last row");
    }
    assert_eq!(look(&on_grid, 18, 5), GREEN, "right of the last written column");
    assert_eq!([2, 3, 4].map(|column| look(&on_grid, column, 28)), [PAPER, YELLOW, PAPER], "below the last written row");
}

#[test]
fn borders_go_around_each_cell_that_is_not_written() {
    let r = sheet(
        r#"<cols><col min="2" max="3" style="3"/></cols><sheetData><row r="1"><c r="A1"/><c r="F1"><v>1</v></c></row><row r="4" s="3" customFormat="1"/><row r="6"><c r="A6"><f>1</f></c></row></sheetData>"#,
    );
    for view in views(&r, &calibri_font_cache()) {
        for (what, column, row) in [("columns", 2, 2), ("columns", 3, 6), ("a row", 2, 4), ("a row", 6, 4)] {
            let (left, top) = (f64::from(column - 1) * CELL.0, f64::from(row - 1) * CELL.1);
            let (x, y) = (left + 30.0, top + 10.0);
            let sides = [(left + 0.5, y), (left + CELL.0 + 0.5, y), (x, top + 0.5), (x, top + CELL.1 + 0.5)];
            assert_eq!(sides.map(|(x, y)| view.at(x, y)), [BLUE; 4], "{what}");
            assert_eq!(view.at(x, y), PAPER, "{what}");
        }
        assert_ne!(view.at(4.0 * CELL.0 + 0.5, 30.0), BLUE, "no border beside the columns");
    }
}

#[test]
fn what_is_hidden_shows_no_format() {
    let r = sheet(
        r#"<cols><col min="2" max="2" hidden="1" style="3"/><col min="4" max="4" style="1"/></cols><sheetData><row r="1"><c r="A1"/><c r="F1"><v>1</v></c></row><row r="3" hidden="1" s="2" customFormat="1"/><row r="5" s="2" customFormat="1"/><row r="6"><c r="A6"><f>1</f></c></row></sheetData>"#,
    );
    for view in views(&r, &calibri_font_cache()) {
        // Column D is the third to be seen, and row 5 the fourth.
        assert_eq!([1, 2, 3, 4].map(|column| look(&view, column, 1)), [PAPER, PAPER, YELLOW, PAPER]);
        assert_eq!([2, 3, 4, 5].map(|row| look(&view, 3, row)), [YELLOW, YELLOW, GREEN, YELLOW]);
        assert_ne!(view.at(CELL.0 + 0.5, 10.0), BLUE, "the border of a hidden column");
    }
}

#[test]
fn frozen_rows_and_columns_show_their_formats() {
    let r = sheet(
        r#"<sheetViews><sheetView workbookViewId="0"><pane xSplit="1" ySplit="2" topLeftCell="B3" state="frozen"/></sheetView></sheetViews><cols><col min="1" max="1" style="1"/><col min="8" max="8" style="1"/></cols><sheetData><row r="1"><c r="B1"><v>1</v></c></row><row r="2" s="2" customFormat="1"/><row r="40"><c r="A40"/><c r="Z40"><v>1</v></c></row></sheetData>"#,
    );
    let corner = (grid::row_gutter_width_for_max_row(40), grid::COL_GUTTER_H);
    // Five columns and ten rows to the right and down.
    let view = drawn(grid_at(&r, (5.0 * CELL.0, 10.0 * CELL.1)), corner);
    assert_eq!([1, 2, 3, 4].map(|column| look(&view, column, 1)), [YELLOW, PAPER, YELLOW, PAPER], "a frozen row");
    assert_eq!([1, 2, 3, 4].map(|column| look(&view, column, 2)), [GREEN; 4], "a frozen row with a format");
    assert_eq!([1, 2, 3, 4].map(|column| look(&view, column, 3)), [YELLOW, PAPER, YELLOW, PAPER], "a row that moves");
}

#[test]
fn a_merged_region_looks_as_its_first_cell_would() {
    let r = sheet(
        r#"<cols><col min="2" max="2" style="1"/></cols><sheetData><row r="1"><c r="A1"/><c r="F1"><v>1</v></c></row><row r="5" s="2" customFormat="1"/><row r="8"><c r="F8"/></row></sheetData><mergeCells><mergeCell ref="B2:C3"/><mergeCell ref="C5:D6"/><mergeCell ref="A7:B8"/></mergeCells>"#,
    );
    for view in views(&r, &calibri_font_cache()) {
        let rows = [1, 2, 3, 4, 5, 6, 7, 8].map(|row| [1, 2, 3, 4].map(|column| look(&view, column, row)));
        assert_eq!(rows[1..3], [[PAPER, YELLOW, YELLOW, PAPER]; 2], "one that begins in the column");
        assert_eq!(rows[4..6], [[GREEN; 4], [PAPER, YELLOW, GREEN, GREEN]], "one that begins in the row");
        assert_eq!(rows[6..8], [[PAPER; 4]; 2], "one that begins beside the column");
    }
    // One that begins above what shows, and one beyond the last written cell.
    let r = sheet(
        r#"<cols><col min="2" max="2" style="1"/><col min="8" max="9" style="2"/></cols><sheetData><row r="1"><c r="A1"/></row><row r="52" hidden="1" s="2" customFormat="1"/><row r="60"><c r="D60"/></row></sheetData><mergeCells><mergeCell ref="B2:C50"/><mergeCell ref="H30:I70"/><mergeCell ref="A52:B54"/></mergeCells>"#,
    );
    let corner = (grid::row_gutter_width_for_max_row(60), grid::COL_GUTTER_H);
    let view = drawn(grid_at(&r, (0.0, 40.0 * CELL.1)), corner);
    assert_eq!([1, 10, 11].map(|row| [2, 3].map(|column| look(&view, column, row))), [[YELLOW, YELLOW], [YELLOW, YELLOW], [YELLOW, PAPER]]);
    assert_eq!([1, 2].map(|column| look(&view, column, 12)), [GREEN; 2], "one whose first row is hidden");
    assert_eq!([1, 25].map(|row| [8, 9].map(|column| look(&view, column, row))), [[GREEN, GREEN]; 2]);
}

/// §18.3.1.35: what is formatted is not used, so the sheet ends where it did.
#[test]
fn a_format_makes_a_sheet_no_larger() {
    let of = |col: &str, row: &str| {
        sheet(&format!(
            r#"<cols><col min="1" max="16384" width="9"{col}/></cols><sheetData><row r="1"{row}><c r="A1"><v>1</v></c></row><row r="70"{row}><c r="C70"><v>1</v></c></row></sheetData>"#
        ))
    };
    let (plain, formatted) = (of("", ""), of(r#" style="1""#, r#" s="2" customFormat="1""#));
    let fc = calibri_font_cache();
    assert_eq!(formatted.grid_extent(0, &fc), plain.grid_extent(0, &fc));
    let pages = |r: &SmlRenderer| r.paginate_all(&fc).iter().map(|p| (p.content_w, p.content_h)).collect::<Vec<_>>();
    assert_eq!(pages(&formatted), pages(&plain));
    let [on_grid, _] = views(&formatted, &fc);
    assert_eq!([1, 2].map(|row| look(&on_grid, 15, row)), [GREEN, YELLOW], "but what shows of the rest has its format");
}

/// However much of a sheet has a format, a view draws one rectangle for cells
/// that look alike.
#[test]
fn a_view_draws_formats_as_large_rectangles() {
    let of = |cols: &str, row: &str| {
        let row = |r: u32| format!(r#"<row r="{r}"{row}><c r="A{r}"><v>1</v></c><c r="XFD{r}"><v>1</v></c></row>"#);
        sheet(&format!("<cols>{cols}</cols><sheetData>{}{}</sheetData>", row(1), row(1_000_000)))
    };
    let whole = r#"<col min="1" max="16384" style="1"/>"#;
    let each: String = (1..=16_384).map(|c| format!(r#"<col min="{c}" max="{c}" style="{}"/>"#, 1 + c % 2)).collect();
    let fills = |r: &SmlRenderer| {
        let cmds = grid_at(r, (400_000.0, 9_000_000.0));
        cmds.iter().filter(|c| matches!(c, DrawCmd::FillOnPixels { width: 0.0, .. })).count()
    };
    let none = fills(&of("", ""));
    assert_eq!(fills(&of(whole, "")), none + 1);
    let columns_in_view = 1200 / CELL.0 as usize + 2;
    let drawn = fills(&of(&each, "")) - none;
    assert!((columns_in_view - 2..=columns_in_view).contains(&drawn), "{drawn}");
    // On paper too, for the part of it that is looked at.
    let r = sheet(&format!(r#"<cols>{whole}</cols><sheetData><row r="1"/><row r="50"><c r="E50"/></row></sheetData>"#));
    let rec = RecordingPainter::new();
    let window = Rect { x0: 100.0, y0: 400.0, x1: 300.0, y1: 500.0 };
    let page = &r.paginate_all(&calibri_font_cache())[0];
    render::paint_sheet_page_clipped(&rec, page, &calibri_font_cache(), &Default::default(), Some(&window), None, None).expect("paper");
    let tallest = rec.take().iter().fold(0.0, |tallest, cmd| match cmd {
        DrawCmd::FillOnPixels { y0, y1, .. } if *y0 > 300.0 => (y1 - y0).max(tallest),
        _ => tallest,
    });
    assert!((100.0..=100.0 + 2.0 * CELL.1).contains(&tallest), "{tallest}");
}

#[test]
fn of_two_records_over_a_column_one_counts() {
    let r = sheet(
        r#"<cols><col min="4" max="6" style="2"/><col min="3" max="4" style="1"/><col min="9" max="8" style="1"/><col min="0" max="1" style="1"/></cols><sheetData><row r="1"><c r="A1"><v>1</v></c><c r="I1"><v>1</v></c></row><row r="2"><c r="G2"><f>1</f></c></row></sheetData>"#,
    );
    for view in views(&r, &calibri_font_cache()) {
        let row = [1, 2, 3, 4, 5, 6, 7, 8, 9].map(|column| look(&view, column, 2));
        assert_eq!(row, [YELLOW, PAPER, YELLOW, GREEN, GREEN, GREEN, PAPER, PAPER, PAPER]);
    }
}

/// The last column and the last row on paper.
fn printed(rows: &str) -> (u32, u32) {
    let pages = sheet(&format!("<sheetData>{rows}</sheetData>")).paginate_all(&calibri_font_cache());
    let col = pages.iter().map(|page| page.first_col + page.col_rails.len() as u32 - 2).max();
    (col.unwrap_or(0), pages.iter().flat_map(|page| &page.row_numbers).copied().max().unwrap_or(0))
}

#[test]
fn an_empty_cell_is_on_paper_only_if_it_shows() {
    let with = |far: &str| printed(&format!(r#"<row r="1"><c r="A1"><v>1</v></c>{far}</row><row r="2"><c r="B2"><v>1</v></c></row>"#));
    assert_eq!(with(r#"<c r="T1"/>"#), (2, 2));
    assert_eq!(with(r#"<c r="T1" s="0"></c>"#), (2, 2), "one with an end tag");
    assert_eq!(with(r#"<c r="T1" s="1"/>"#), (20, 2), "a fill");
    assert_eq!(with(r#"<c r="T1" s="3"/>"#), (20, 2), "a border");
    assert_eq!(with(r#"<c r="T1"><v>0</v></c>"#), (20, 2), "a value");
    assert_eq!(with(r#"<c r="T1"><f>A1</f></c>"#), (20, 2), "a formula without one");
    assert_eq!(with(r#"<c r="T1" t="inlineStr"><is><t>x</t></is></c>"#), (20, 2), "a text of its own");
    let below = |cell: &str| printed(&format!(r#"<row r="1"><c r="B1"><v>1</v></c></row><row r="30">{cell}</row>"#));
    assert_eq!(below(r#"<c r="A30"/>"#), (2, 1));
    assert_eq!(below(r#"<c r="A30" s="1"/>"#), (2, 30));
    assert_eq!(printed(r#"<row r="1"><c r="B1"/></row><row r="3"><c r="A3"/></row>"#), (2, 3), "a sheet with nothing to show");
}

#[test]
fn a_text_goes_on_beside_the_last_column_up_to_the_margin() {
    let long = "A title that is much longer than its column";
    let end = |rest: &str| {
        let r = sheet(&format!(r#"<sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>{long}</t></is></c>{rest}</row></sheetData>"#));
        let pages = r.paginate_all(&calibri_font_cache());
        let rec = RecordingPainter::new();
        render::paint_sheet_page_clipped(&rec, &pages[0], &calibri_font_cache(), &Default::default(), None, None, None).expect("a page");
        let drawn = rec.take();
        assert!(drawn.iter().any(|cmd| format!("{cmd:?}").contains("much longer")), "the text is there");
        drawn.windows(2).find_map(|cmds| match cmds {
            [DrawCmd::Rect { x, w, .. }, DrawCmd::Clip] => Some(x + w),
            _ => None,
        })
    };
    // These pages are Letter without margins.
    assert_eq!(end(""), Some(816.0));
    assert_eq!(end(r#"<c r="B1"/>"#), end(""));
    let first = grid::row_gutter_width_for_max_row(1) + CELL.0;
    assert_eq!(end(r#"<c r="B1"><v>1</v></c>"#), Some(first), "a cell with a value ends it");
}
