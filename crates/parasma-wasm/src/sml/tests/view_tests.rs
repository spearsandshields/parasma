//! What a view of a sheet leaves out (§18.3.1.87): the zeros, and the headings of
//! its rows and columns.

use std::collections::HashMap;

use crate::engine::displaylist::RecordingPainter;
use crate::sml::select::{CellRange, CellSelection, GridZone};
use crate::sml::{grid, SmlRenderer};
use crate::SearchOpts;

use super::calibri_font_cache;
use super::look_tests::{self, drawn, views, Drawn};

/// Two rows of numbers and text, in a sheet with `view` for its `sheetView`. Format
/// 1 has two decimals, format 2 is centred.
fn sheet(view: &str) -> SmlRenderer {
    let text = |at: &str, text: &str| format!(r#"<c r="{at}" t="inlineStr"><is><t>{text}</t></is></c>"#);
    let long = text("A2", &"long ".repeat(30));
    look_tests::open(
        r#"<fonts><font><sz val="11"/><name val="Calibri"/></font></fonts><cellXfs><xf/><xf numFmtId="2" applyNumberFormat="1"/><xf applyAlignment="1"><alignment horizontal="center"/></xf></cellXfs>"#,
        &format!(
            r#"<sheetViews><sheetView {view} workbookViewId="0"/></sheetViews><sheetData><row r="1"><c r="A1"><v>0</v></c><c r="B1" s="1"><v>0</v></c><c r="C1" s="2"><v>-0</v></c><c r="D1" s="1"><v>0.001</v></c><c r="E1" t="b"><v>0</v></c>{}</row><row r="2">{long}<c r="C2"><v>0</v></c></row></sheetData>"#,
            text("F1", "0"),
        ),
    )
}

#[test]
fn a_zero_is_blank_where_the_sheet_does_not_show_zeros() {
    let fc = calibri_font_cache();
    let row = |view: &Drawn| -> Vec<String> { view.texts.iter().filter(|t| t.y < 20.0).map(|t| t.text.clone()).collect() };
    let long = |view: &Drawn| view.at(2.5 * 61.0, 20.0 + 3.0).to_string();
    let shown = views(&sheet(""), &fc);
    let blank = views(&sheet(r#"showZeros="0""#), &fc);
    for (shown, blank) in shown.iter().zip(&blank) {
        assert_eq!(row(shown), ["0", "0.00", "0", "0.00", "FALSE", "0"]);
        assert_eq!(row(blank), ["0.00", "FALSE", "0"], "a little more than zero, a truth value and a text stay");
        assert_eq!(shown.marks, blank.marks, "the lines around a blank zero stay, no text runs over it");
        assert_eq!(long(shown), long(blank));
    }
}

#[test]
fn a_blank_zero_is_still_there_to_read_and_to_find() {
    let fc = calibri_font_cache();
    let [shown, blank] = [sheet(""), sheet(r#"showZeros="0""#)].map(|r| {
        let bar = r.grid_cell_at(0, 61.0 + 30.0, 20.0, 0.0, 0.0, &fc);
        let whole = SearchOpts { case_sensitive: false, whole_word: true, workbook: false };
        let found: Vec<_> = r.search_sheet(0, "0", whole, &fc).into_iter().map(|hit| hit.ref_a1).collect();
        let copy = r.extract_cell_range(0, CellRange { r0: 1, c0: 1, r1: 1, c1: 3 }, &fc).expect("a copy");
        let copied: Vec<_> = copy.rows[0].iter().map(|cell| cell.display.to_string()).collect();
        (bar, found, copied)
    });
    assert_eq!(blank, shown);
    assert_eq!(blank.0, Some(("B1".into(), "0".into(), "0.00".into())));
    assert_eq!(blank.2, ["0", "0.00", "0"]);
}

/// What the grid draws, headings too, in a view of 300 by 200.
fn frame(r: &SmlRenderer, selected: Option<CellSelection>) -> Drawn {
    let rec = RecordingPainter::new();
    r.paint_grid_into(&rec, 0, 0.0, 0.0, 300.0, 200.0, 1.0, &calibri_font_cache(), &HashMap::new(), None, None, selected)
        .expect("grid");
    drawn(rec.take(), (0.0, 0.0))
}

#[test]
fn a_grid_without_headings_begins_at_its_corner() {
    let fc = calibri_font_cache();
    let [with, without] = [sheet(""), sheet(r#"showRowColHeaders="0""#)];
    let corner = (grid::row_gutter_width_for_max_row(2), grid::COL_GUTTER_H);
    let size = |r: &SmlRenderer| r.grid_extent(0, &fc).expect("extent");
    assert_eq!(size(&with), (size(&without).0 + corner.0, size(&without).1 + corner.1));

    // The same cells, without the bands before them.
    let words = |r: &SmlRenderer| frame(r, None).texts;
    let named = words(&with);
    assert!(["A", "B", "1", "2"].iter().all(|name| named.iter().any(|t| t.text == *name)));
    let bare = words(&without);
    assert!(bare.iter().all(|t| !["A", "B", "1", "2"].contains(&&*t.text)), "{bare:?}");
    let first = |texts: &[look_tests::Text]| texts.iter().find(|t| t.text == "0").cloned().expect("A1");
    let (a1, bare_a1) = (first(&named), first(&bare));
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
    assert!(near(a1.x, bare_a1.x + corner.0) && near(a1.y, bare_a1.y + corner.1), "{a1:?}, {bare_a1:?}");

    let hit = |r: &SmlRenderer, x: f64, y: f64| {
        let hit = r.grid_hit_test(0, x, y, 0.0, 0.0, &fc).expect("a hit");
        (hit.zone, hit.row, hit.col)
    };
    assert_eq!(hit(&with, 2.0, 2.0), (GridZone::Corner, 1, 1));
    assert_eq!(hit(&without, 2.0, 2.0), (GridZone::Cell, 1, 1));
    assert_eq!(hit(&without, 62.0, 21.0), (GridZone::Cell, 2, 2));
    assert_eq!(with.grid_cell_at(0, 2.0, 2.0, 0.0, 0.0, &fc), None);
    assert_eq!(without.grid_cell_at(0, 2.0, 2.0, 0.0, 0.0, &fc).map(|cell| cell.0), Some("A1".into()));

    let range = CellRange { r0: 1, c0: 1, r1: 1, c1: 1 };
    let selected = CellSelection { sheet: 0, range, anchor_row: 1, anchor_col: 1 };
    let [tinted, plain] = [&with, &without].map(|r| frame(r, Some(selected)).marks.len() - frame(r, None).marks.len());
    assert_eq!(tinted, plain + 2, "a row number and a column letter to tint, or none");
}

#[test]
fn paper_keeps_its_headings_where_the_grid_has_none() {
    // What paper has is not for the view to say (§18.3.1.70 `@headings`).
    let fc = calibri_font_cache();
    let [with, without] = [sheet(""), sheet(r#"showRowColHeaders="0""#)].map(|r| r.paginate_all(&fc));
    assert_eq!(grid::gutter_dims(&with[0]), grid::gutter_dims(&without[0]));
    assert_eq!(grid::geometry_hash(&with), grid::geometry_hash(&without));
}

#[test]
fn a_frozen_pane_without_headings_holds_its_rows_at_the_top() {
    let fc = calibri_font_cache();
    let xml = |view: &str| {
        let rows: String = (1..=60).map(|n| format!(r#"<row r="{n}"><c r="A{n}"><v>{n}</v></c><c r="B{n}"><v>{n}</v></c></row>"#)).collect();
        look_tests::open(
            r#"<fonts><font><sz val="11"/><name val="Calibri"/></font></fonts>"#,
            &format!(r#"<sheetViews><sheetView {view} workbookViewId="0"><pane xSplit="1" ySplit="1" topLeftCell="B2" activePane="bottomRight" state="frozen"/></sheetView></sheetViews><sheetData>{rows}</sheetData>"#),
        )
    };
    let without = xml(r#"showRowColHeaders="0""#);
    let rec = RecordingPainter::new();
    without
        .paint_grid_into(&rec, 0, 0.0, 200.0, 300.0, 200.0, 1.0, &fc, &HashMap::new(), None, None, None)
        .expect("grid");
    let view = drawn(rec.take(), (0.0, 0.0));
    let line = |text: &str| view.texts.iter().find(|t| t.text == text).map(|t| t.y);
    assert!(line("1").is_some_and(|y| y < 20.0), "the frozen row: {:?}", view.texts);
    assert!(line("12").is_some_and(|y| (20.0..40.0).contains(&y)), "ten rows down, just below it");
    let row = |y: f64| without.grid_hit_test(0, 5.0, y, 0.0, 200.0, &fc).map(|hit| hit.row);
    assert_eq!([row(5.0), row(25.0)], [Some(1), Some(12)], "and a click agrees");
}
