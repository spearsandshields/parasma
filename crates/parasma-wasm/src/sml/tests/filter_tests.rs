//! The buttons in the cells above filters (§18.3.1.2, §18.3.2.7): in which cells the grid shows
//! one, where in the cell, and with which sign.

use std::collections::HashMap;

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::sml::{grid, render, SmlRenderer};

use super::calibri_font_cache;
use super::table_tests::{open, table};

/// The size of a cell where the file names none.
const CELL: (f64, f64) = (61.0, 20.0);

/// A button: the right and the lower edge of it from the corner of the first cell, its side, and
/// whether its sign is that of a filter that is set.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Button {
    x: f64,
    y: f64,
    side: f64,
    is_set: bool,
}

fn drawn(cmds: &[DrawCmd], corner: (f64, f64)) -> Vec<Button> {
    let (mut found, mut fill, mut corners): (Vec<Button>, &str, _) = (Vec::new(), "", 0);
    for cmd in cmds {
        match cmd {
            DrawCmd::SetFillStyle(color) => fill = color,
            DrawCmd::FillOnPixels { x0, x1, y1, width: 0.0, .. } if fill == "#fafafa" => {
                found.push(Button { x: x1 - corner.0, y: y1 - corner.1, side: x1 - x0, is_set: false });
            }
            DrawCmd::BeginPath => corners = 0,
            DrawCmd::MoveTo { .. } | DrawCmd::LineTo { .. } => corners += 1,
            // The arrow has three corners, and the funnel more.
            DrawCmd::Fill if fill == "#757575" => found.last_mut().expect("a button").is_set = corners > 3,
            _ => {}
        }
    }
    found
}

fn grid_of(r: &SmlRenderer, scroll: (f64, f64)) -> Vec<DrawCmd> {
    let rec = RecordingPainter::new();
    r.paint_grid_into(&rec, 0, scroll.0, scroll.1, 1200.0, 600.0, 1.0, &calibri_font_cache(), &Default::default(), None, None, None).expect("grid");
    rec.take()
}

/// Those that the grid draws, scrolled so far.
fn on_grid(r: &SmlRenderer, scroll: (f64, f64)) -> Vec<Button> {
    let corner = r.ensure_geom(0, &calibri_font_cache()).expect("a grid").geom.gutters();
    drawn(&grid_of(r, scroll), corner)
}

/// The cells of the grid that have a button, with a star after those where a filter is set.
pub(super) fn cells(r: &SmlRenderer) -> String {
    let name = |button: &Button| {
        let (col, row) = ((button.x / CELL.0).ceil() as u32, (button.y / CELL.1).ceil());
        format!("{}{row}{}", grid::col_letters(col), if button.is_set { "*" } else { "" })
    };
    on_grid(r, (0.0, 0.0)).iter().map(name).collect::<Vec<_>>().join(" ")
}

/// A sheet whose first cell has a text, with `more` after its rows.
fn sheet(more: &str) -> SmlRenderer {
    open(&format!(r#"<sheetData><row r="1"><c r="A1" t="str"><v>head</v></c></row><row r="30"><c r="H30"><v>1</v></c></row></sheetData>{more}"#), &[])
}

#[test]
fn the_first_row_of_a_filter_has_the_buttons() {
    let columns = |records: &str| format!(r#"<autoFilter ref="B2:E9">{records}</autoFilter>"#);
    let set = |filter: &str| columns(&format!(r#"<filterColumn colId="1">{filter}</filterColumn>"#));
    let cases = [
        (r#"<autoFilter ref="B2:E9"/>"#.into(), "B2 C2 D2 E2"),
        (r#"<x:autoFilter xmlns:x="a" ref="B2:C9"></x:autoFilter>"#.into(), "B2 C2"),
        (columns(r#"<filterColumn colId="0" hiddenButton="1"/><filterColumn colId="2" showButton="0"/>"#), "C2 E2"),
        (columns(r#"<filterColumn colId="0" hiddenButton="false"/><filterColumn colId="2" showButton="true"/><filterColumn colId="3" showButton="false"/>"#), "B2 C2 D2"),
        (columns(r#"<filterColumn colId="3"><filters><filter val="a"/></filters></filterColumn><filterColumn colId="0"></filterColumn>"#), "B2 C2 D2 E2*"),
        (columns(r#"<filterColumn colId="1" showButton="0"><filters blank="1"/></filterColumn>"#), "B2 D2 E2"),
        (set(r#"<top10 val="3"/>"#), "B2 C2* D2 E2"),
        (set(r#"<customFilters><customFilter val="3"/></customFilters>"#), "B2 C2* D2 E2"),
        (set(r#"<dynamicFilter type="today"/>"#), "B2 C2* D2 E2"),
        (set(r#"<colorFilter dxfId="0"/>"#), "B2 C2* D2 E2"),
        (set(r#"<iconFilter iconSet="3Arrows"/>"#), "B2 C2* D2 E2"),
        // It is sorted, and no filter is set.
        (columns(r#"<sortState ref="B3:E9"><sortCondition ref="B3:B9"/></sortState>"#), "B2 C2 D2 E2"),
        // Records for no column of it, and two for one.
        (columns(r#"<filterColumn colId="4"><filters/></filterColumn><filterColumn colId="4294967295" showButton="0"/><filterColumn><filters/></filterColumn>"#), "B2 C2 D2 E2"),
        (columns(r#"<filterColumn colId="0" showButton="0"/><filterColumn colId="0"/>"#), "C2 D2 E2"),
        ("<autoFilter/>".into(), ""),
        (r#"<autoFilter ref="B2:"/>"#.into(), ""),
        // That of a saved view is not the sheet's.
        (r#"<customSheetViews><customSheetView guid="a"><autoFilter ref="B2:E9"/></customSheetView></customSheetViews>"#.into(), ""),
        (String::new(), ""),
    ];
    for (xml, expected) in cases {
        assert_eq!(cells(&sheet(&xml)), expected, "{xml}");
    }
}

#[test]
fn a_table_with_a_filter_has_buttons_in_its_header() {
    let of = |attributes: &str, style: &str, filter: &str| table(attributes, style).replace("<tableColumns", &format!("{filter}<tableColumns"));
    let (style, filter) = (r#"name="TableStyleMedium2""#, r#"<autoFilter ref="B2:D5"><filterColumn colId="1"><filters/></filterColumn></autoFilter>"#);
    let at = r#"ref="B2:D6" totalsRowCount="1""#;
    let whole = of(at, style, filter);
    let cases = [
        (vec![whole.clone()], "B2 C2* D2"),
        (vec![table(at, style)], ""),
        (vec![of(r#"ref="B2:D6" headerRowCount="0""#, style, filter)], ""),
        (vec![of(at, r#"name="Unknown""#, filter)], "B2 C2* D2"),
        (vec![of(at, "", filter).replace("tableStyleInfo", "other")], "B2 C2* D2"),
        (vec![of("", style, filter)], ""),
        (vec![whole.clone(), of(r#"ref="F4:G6""#, style, r#"<autoFilter ref="F4:G6"/>"#), of(r#"ref="D2:G3""#, style, r#"<autoFilter ref="D2:G3"/>"#)], "B2 C2* D2 F4 G4"),
        (vec![String::new(), whole[..whole.len() - 40].into()], "B2 C2* D2"),
    ];
    for (tables, expected) in cases {
        let r = open(r#"<sheetData><row r="1"><c r="A1"/></row></sheetData>"#, &tables.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(cells(&r), expected, "{tables:?}");
    }
    // A sheet can have a filter of its own beside its tables.
    let r = open(r#"<sheetData><row r="1"><c r="A1"/></row></sheetData><autoFilter ref="F1:G9"/>"#, &[&whole]);
    assert_eq!(cells(&r), "F1 G1 B2 C2* D2");
}

/// They cover what is below them and move nothing of it.
#[test]
fn buttons_are_on_the_grid_alone_and_over_the_text() {
    let fc = calibri_font_cache();
    let (with, without) = (sheet(r#"<autoFilter ref="A1:C9"/>"#), sheet(""));
    let texts = |r: &SmlRenderer| grid_of(r, (0.0, 0.0)).into_iter().filter(|cmd| matches!(cmd, DrawCmd::FillText { .. })).collect::<Vec<_>>();
    assert_eq!(texts(&with), texts(&without));
    let cmds = grid_of(&with, (0.0, 0.0));
    let last_text = cmds.iter().position(|cmd| matches!(cmd, DrawCmd::FillText { text, .. } if text == "head")).expect("the text");
    assert_eq!(drawn(&cmds[last_text..], (0.0, 0.0)).len(), 3, "after the text of their cells");

    let paper = |r: &SmlRenderer| {
        let rec = RecordingPainter::new();
        let page = &r.paginate_all(&fc)[0];
        render::paint_sheet_page(&rec, page, 0.0, 0.0, 816.0, 1056.0, &fc, &HashMap::new(), &Default::default(), None).expect("paper");
        rec.take()
    };
    assert_eq!(paper(&with), paper(&without));
}

#[test]
fn a_button_stands_at_the_foot_of_its_cell_and_is_no_larger() {
    // Widths and heights of cells in pixels, and the side of the button that has room there.
    let cases = [(61.0, 20.0, 16.0), (300.0, 80.0, 16.0), (61.0, 12.0, 9.0), (14.0, 20.0, 11.0), (9.0, 20.0, 6.0), (8.0, 20.0, 0.0), (61.0, 8.0, 0.0), (0.0, 20.0, 0.0), (61.0, 0.0, 0.0)];
    for (w, h, side) in cases {
        let (width, height) = (w / 7.0, h * 0.75);
        let r = open(
            &format!(r#"<cols><col min="1" max="1" width="{width}" customWidth="1"/></cols><sheetData><row r="1" ht="{height}" customHeight="1"/><row r="5"><c r="A5"/></row></sheetData><autoFilter ref="A1:A5"/>"#),
            &[],
        );
        let expected = (side > 0.0).then_some(Button { x: w - 1.0, y: h - 1.0, side, is_set: false });
        assert_eq!(on_grid(&r, (0.0, 0.0)), Vec::from_iter(expected), "a cell of {w} x {h}");
    }
}

/// As Excel writes a merged header: only the last of its columns has a button, or the first.
#[test]
fn a_merged_region_has_one_button() {
    let hide = |ids: &[u32]| ids.iter().map(|id| format!(r#"<filterColumn colId="{id}" showButton="0"/>"#)).collect::<String>();
    let set = r#"<filterColumn colId="1"><filters/></filterColumn>"#;
    let cases = [
        (hide(&[0, 1]), "A1:C1", "C1 D1"),
        (hide(&[1, 2]), "A1:C1", "C1 D1"),
        (hide(&[0, 1, 2]), "A1:C1", "D1"),
        (hide(&[0]) + set, "A1:C1", "C1* D1"),
        (String::new(), "A1:B3", "B3 C1 D1"),
        (String::new(), "D1:F2", "F2 A1 B1 C1"),
    ];
    for (records, region, expected) in cases {
        let r = sheet(&format!(r#"<autoFilter ref="A1:D9">{records}</autoFilter><mergeCells><mergeCell ref="{region}"/></mergeCells>"#));
        assert_eq!(cells(&r), expected, "{records} {region}");
    }
    // Its foot is still there when the row of the filter is scrolled away.
    let r = open(
        r#"<sheetData><row r="1"><c r="A1"/></row><row r="2000"><c r="H2000"/></row></sheetData><autoFilter ref="A1:B2000"/><mergeCells><mergeCell ref="A1:A900"/></mergeCells>"#,
        &[],
    );
    assert_eq!(on_grid(&r, (0.0, 17_800.0)), [Button { x: 60.0, y: 199.0, side: 16.0, is_set: false }]);
}

#[test]
fn a_frozen_header_keeps_its_buttons() {
    let r = open(
        r#"<sheetViews><sheetView workbookViewId="0"><pane xSplit="1" ySplit="1" topLeftCell="B2" state="frozen"/></sheetView></sheetViews><sheetData><row r="1"><c r="A1"/></row><row r="900"><c r="AZ900"/></row></sheetData><autoFilter ref="A1:AZ900"/>"#,
        &[],
    );
    let (start, down) = (on_grid(&r, (0.0, 0.0)), on_grid(&r, (0.0, 5_000.0)));
    assert_eq!(start.len(), 20, "each once: {start:?}");
    assert_eq!(down, start, "scrolled down");
    let right = on_grid(&r, (610.0, 5_000.0));
    let [mut places, scrolled] = [&start, &right].map(|buttons| buttons.iter().map(|button| (button.x, button.y)).collect::<Vec<_>>());
    assert!(scrolled.contains(&(60.0, 19.0)), "that of the frozen column: {right:?}");
    places.retain(|place| !scrolled.contains(place));
    assert_eq!(places, [], "whole columns further on");
}

#[test]
fn a_filter_over_all_columns_costs_no_more_than_its_view() {
    let r = open(r#"<sheetData><row r="1"><c r="A1"/></row></sheetData><autoFilter ref="A1:XFD1048576"/>"#, &[]);
    assert_eq!(on_grid(&r, (0.0, 0.0)).len(), 20);
    assert_eq!(on_grid(&r, (0.0, 600.0)).len(), 0);
}
