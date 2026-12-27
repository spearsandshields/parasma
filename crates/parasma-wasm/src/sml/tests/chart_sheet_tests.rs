//! Chart sheets (§18.3.1.12): their tab, their page, and what a reader can do on them.

use std::cell::Cell;

use crate::engine::displaylist::DrawCmd;
use crate::engine::fragment::SelRect;
use crate::engine::selected::{ObjectHit, SelectedObject};
use crate::sml::grid::sheet_spans;
use crate::sml::select::CellRange;
use crate::sml::SheetWarning;
use crate::{LoadedDoc, SearchOpts, Viewer};

use super::chart_tests::CHART_PART;
use super::look_tests::NS;
use super::object_tests::{marks, rect, Mark, CHART, RED, THEME};
use super::tab_tests::{package, rel, rels};
use super::window_tests::poll_ready;
use super::STYLES;

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
/// The size of the page of a chart sheet that asks for none, and where its room begins and
/// how large that is.
const LYING: [i64; 6] = [1056, 816, 67, 72, 922, 672];

/// The part of a chart sheet with `setup` in its place.
pub(super) fn chart_sheet(setup: &str) -> String {
    format!(r#"<?xml version="1.0"?><chartsheet xmlns="{NS}" xmlns:r="{REL}"><sheetPr/><sheetViews><sheetView zoomToFit="1" workbookViewId="0"/></sheetViews>{setup}<drawing r:id="rId1"/></chartsheet>"#)
}

fn work_sheet(cells: &str) -> String {
    format!(r#"<worksheet xmlns="{NS}"><sheetData>{cells}</sheetData></worksheet>"#)
}

/// `what` at a place of its own, px.
pub(super) fn at([x, y, w, h]: [i64; 4], what: &str) -> String {
    let [x, y, w, h] = [x, y, w, h].map(|px| px * 9525);
    format!(r#"<xdr:absoluteAnchor><xdr:pos x="{x}" y="{y}"/><xdr:ext cx="{w}" cy="{h}"/>{what}<xdr:clientData/></xdr:absoluteAnchor>"#)
}

/// A workbook of `sheets` with their attributes, laid out. On each of its chart sheets
/// `anchors` are drawn.
pub(super) fn opened(tab: usize, sheets: &[(&str, String)], anchors: &str) -> Viewer {
    let listed: String = (sheets.iter().zip(1..)).map(|((attributes, _), n)| format!(r#"<sheet name="S{n}" sheetId="{n}" r:id="rId{n}" {attributes}/>"#)).collect();
    let book = format!(r#"<workbook xmlns="{NS}" xmlns:r="{REL}"><bookViews><workbookView activeTab="{tab}"/></bookViews><sheets>{listed}</sheets></workbook>"#);
    let drawing = format!(r#"<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="{REL}">{anchors}</xdr:wsDr>"#);
    let of_sheet = rels(&rel("rId1", "drawing", "../drawings/drawing1.xml"));
    let names: Vec<_> = (1..=sheets.len()).map(|n| format!("xl/chartsheets/_rels/sheet{n}.xml.rels")).collect();
    let mut parts = vec![
        ("xl/theme/theme1.xml", THEME),
        ("xl/drawings/drawing1.xml", &*drawing),
        ("xl/charts/chart1.xml", CHART_PART),
    ];
    let of_drawing = rels(&rel("rId2", "chart", "../charts/chart1.xml"));
    parts.push(("xl/drawings/_rels/drawing1.xml.rels", &of_drawing));
    parts.extend(names.iter().map(|name| (&**name, &*of_sheet)));
    let sheets: Vec<_> = sheets.iter().map(|(_, xml)| xml.clone()).collect();
    let mut viewer = Viewer::new().expect("viewer");
    viewer.load_xlsx(package(&book, STYLES, &sheets, &parts)).expect("a workbook");
    poll_ready(sheet(&viewer).run_layout(&viewer.sml_pages, &Cell::new(0), &viewer.font_cache, |_| Ok(()))).expect("layout");
    viewer
}

fn sheet(viewer: &Viewer) -> &crate::sml::SmlRenderer {
    let LoadedDoc::Sml(renderer) = &viewer.loaded else { panic!("a workbook") };
    renderer
}

/// A workbook of one chart sheet.
fn alone(setup: &str, anchors: &str) -> Viewer {
    opened(0, &[("", chart_sheet(setup))], anchors)
}

/// The charts and shapes in a window of 2000 by 1500 px on a chart sheet, from its corner,
/// and those on its page. The lines are those of the charts themselves.
fn seen(viewer: &Viewer) -> [Vec<Mark>; 2] {
    let room = viewer.sml_pages.borrow()[0].on_paper.setup.room;
    let on_grid = viewer.record_grid(0, 0.0, 0.0, 2000.0, 1500.0, 1.0).expect("grid");
    let on_paper = viewer.record_page(0, None).expect("page");
    let filled = |cmds: &[DrawCmd], corner| marks(cmds, corner).into_iter().filter(|(what, _)| !what.starts_with("line")).collect();
    [filled(&on_grid, (0.0, 0.0)), filled(&on_paper, (room.0, room.1))]
}

fn chart(at: [i64; 4]) -> Mark {
    ("chart".to_string(), at)
}

/// The names of the sheets with the numbers of their first pages.
fn tabs(viewer: &Viewer) -> Vec<(String, usize, usize)> {
    sheet_spans(&viewer.sml_pages.borrow()).iter().map(|span| (span.name.to_string(), span.first_page, span.page_count)).collect()
}

#[test]
fn a_chart_sheet_has_its_tab_among_the_others() {
    let long = work_sheet(r#"<row r="1"><c r="A1"><v>1</v></c></row><row r="60"><c r="A60"><v>1</v></c></row>"#);
    let colored = chart_sheet("").replace("<sheetPr/>", r#"<sheetPr><tabColor theme="5"/></sheetPr>"#);
    let sheets = [("", long.clone()), ("", colored), (r#"state="hidden""#, chart_sheet("")), ("", long)];
    let viewer = opened(1, &sheets, &at([0, 0, 300, 200], CHART));
    let tab = |name: &str, first, pages| (name.to_string(), first, pages);
    assert_eq!(tabs(&viewer), [tab("S1", 0, 2), tab("S2", 2, 1), tab("S3", 3, 1), tab("S4", 4, 2)]);
    let book = sheet(&viewer);
    assert_eq!(book.active_sheet(), 1, "the one that it was saved on");
    assert_eq!((0..4).map(|sheet| book.sheet_state(sheet).to_string()).collect::<Vec<_>>(), ["visible", "visible", "hidden", "visible"]);
    assert_eq!([0, 1, 2].map(|sheet| book.tab_color(sheet)), [None, Some("#ED7D31".to_string()), None]);
    assert_eq!((0..6).map(|page| viewer.page_px(page)).collect::<Vec<_>>(), [(816.0, 1056.0), (816.0, 1056.0), (1056.0, 816.0), (1056.0, 816.0), (816.0, 1056.0), (816.0, 1056.0)]);
    // The number of the last sheet still leads to its cells.
    assert_eq!(book.grid_cell_at(3, 30.0, 20.0, 0.0, 0.0, &viewer.font_cache), Some(("A1".to_string(), "1".to_string(), "1".to_string())));
}

#[test]
fn a_workbook_can_have_a_chart_sheet_alone() {
    let viewer = alone("", &at([0, 0, 300, 200], CHART));
    assert_eq!(tabs(&viewer), [("S1".to_string(), 0, 1)]);
    assert_eq!(sheet(&viewer).active_sheet(), 0);
}

/// The size in the anchor does not count, and the page has the shape that the file asks
/// for, on its side if it asks for none: as seen in Excel.
#[test]
fn the_chart_is_as_large_as_its_page_inside_the_margins() {
    let margins = |left: &str, right: &str, top: &str, bottom: &str| format!(r#"<pageMargins left="{left}" right="{right}" top="{top}" bottom="{bottom}" header="0.3" footer="0.3"/>"#);
    let setup = |attributes: &str| format!("<pageSetup {attributes}/>");
    let standing = [816, 1056, 67, 72, 682, 912];
    let a4 = [1123, 794, 67, 72, 988, 650];
    let pages = [
        (String::new(), LYING),
        (setup(r#"orientation="landscape""#), LYING),
        (setup(r#"orientation="default""#), LYING),
        (setup(r#"orientation="portrait""#), standing),
        (setup(r#"paperSize="9" orientation="landscape" horizontalDpi="-3" verticalDpi="0""#), a4),
        (setup(r#"paperSize="9" orientation="portrait""#), [794, 1123, 67, 72, 659, 979]),
        (setup(r#"paperSize="4""#), [1632, 1056, 67, 72, 1498, 912]),
        (setup(r#"paperSize="1" paperHeight="210mm" paperWidth="29.7cm""#), a4),
        (setup(r#"paperSize="9" paperHeight="999999in" paperWidth="1mm""#), a4),
        (setup(r#"paperSize="4294967295""#), LYING),
        (margins("0", "0", "0", "0"), [1056, 816, 0, 0, 1056, 816]),
        (margins("1", "2", "0.5", "1.5"), [1056, 816, 96, 48, 768, 624]),
        // Margins that leave nothing, or more than there is.
        (margins("6", "5", "9", "9"), LYING),
        (margins("-5", "0", "NaN", "0"), LYING),
        (margins("0", "-5", "0", "-inf"), LYING),
        // Those of another view are not those of the page.
        (format!(r#"<customSheetViews><customSheetView guid="{{0}}">{}</customSheetView></customSheetViews>"#, margins("2", "2", "2", "2")), LYING),
    ];
    for (setup, [w, h, x, y, room_w, room_h]) in pages {
        let viewer = alone(&setup, &at([500, 400, 300, 200], CHART));
        let page = viewer.page_px(0);
        assert_eq!((page.0.round() as i64, page.1.round() as i64), (w, h), "{setup}");
        let own = viewer.sml_pages.borrow()[0].on_paper.setup.room;
        assert_eq!((own.0.round() as i64, own.1.round() as i64), (x, y), "{setup}");
        let all = vec![chart([0, 0, room_w, room_h])];
        assert_eq!(seen(&viewer), [all.clone(), all], "{setup}");
    }
}

#[test]
fn several_charts_share_the_page_and_a_shape_keeps_its_place_to_them() {
    let [w, h] = [LYING[4], LYING[5]];
    let two = [at([100, 50, 100, 200], CHART), at([200, 50, 300, 200], CHART), at([200, 150, 100, 100], &rect(RED))].concat();
    let shared = vec![chart([0, 0, 230, h]), chart([230, 0, 691, h]), ("fill #ff0000".to_string(), [230, 336, 230, 336])];
    assert_eq!(seen(&alone("", &two)), [shared.clone(), shared]);
    // One without a size has the whole page, and without a chart nothing grows.
    let whole = vec![chart([0, 0, w, h])];
    assert_eq!(seen(&alone("", &at([0, 0, 0, 0], CHART))), [whole.clone(), whole]);
    let shape = vec![("fill #ff0000".to_string(), [20, 10, 30, 40])];
    assert_eq!(seen(&alone("", &at([20, 10, 30, 40], &rect(RED)))), [shape.clone(), shape]);
}

/// Nothing of the sheet's page is drawn beside it, and no heading and no gridline at all.
#[test]
fn the_window_shows_the_page_alone_on_a_ground() {
    let viewer = alone("", &at([0, 0, 300, 200], CHART));
    let window = |scroll: (f64, f64), zoom| viewer.record_grid(0, scroll.0, scroll.1, 1200.0, 900.0, zoom).expect("grid");
    let fills = |cmds: &[DrawCmd]| {
        let mut style = String::new();
        let mut fills = Vec::new();
        for cmd in cmds {
            match cmd {
                DrawCmd::SetFillStyle(own) => style.clone_from(own),
                DrawCmd::FillRect { x, y, w, h } => fills.push((style.clone(), [x, y, w, h].map(|px| px.round() as i64))),
                _ => {}
            }
        }
        fills.truncate(2);
        fills
    };
    let ground = |size: [i64; 2]| ("#d0d0d0".to_string(), [0, 0, size[0], size[1]]);
    let page = |at| ("#ffffff".to_string(), at);
    assert_eq!(fills(&window((0.0, 0.0), 1.0)), [ground([1200, 900]), page([0, 0, 922, 672])]);
    // An app that has the page in the middle scrolls to before its corner.
    assert_eq!(fills(&window((-139.0, -114.0), 1.0)), [ground([1200, 900]), page([139, 114, 922, 672])]);
    assert_eq!(fills(&window((100.0, 50.0), 2.0)), [ground([600, 450]), page([0, 0, 600, 450])]);
    let away = window((5000.0, 0.0), 1.0);
    assert_eq!(fills(&away), [ground([1200, 900])]);
    assert_eq!(away.len(), 2, "the ground and its colour");
    assert_eq!(sheet(&viewer).grid_extent(0, &viewer.font_cache).map(|(w, h)| (w.round(), h.round())), Some((922.0, 672.0)));
}

#[test]
fn a_chart_sheet_has_no_cells() {
    let viewer = alone("", &at([0, 0, 300, 200], CHART));
    let (book, fonts) = (sheet(&viewer), &viewer.font_cache);
    for (x, y) in [(0.0, 0.0), (5.0, 5.0), (400.0, 300.0), (2000.0, 2000.0)] {
        assert_eq!(book.grid_cell_at(0, x, y, 0.0, 0.0, fonts), None);
        assert!(book.grid_hit_test(0, x, y, 0.0, 0.0, fonts).is_none());
        assert_eq!(crate::sml::SmlRenderer::cell_at(&viewer.sml_pages, 0, x, y), None);
    }
    assert_eq!(book.content_bounds(0), None);
    assert!(book.extract_cell_range(0, CellRange::new(1, 1, 5, 5), fonts).is_none());
    assert!(book.search_sheet(0, "a", SearchOpts::default(), fonts).is_empty());
    assert_eq!(book.locate_cell_rect(0, 1, 1, fonts), None);
    assert!(book.grid_pane_info(0, fonts).is_none());
    assert_eq!(book.ensure_geom(0, fonts).expect("geometry").geom.max_row, 0);
}

/// An app can say that cells are selected there, or a search be under way.
#[test]
fn a_selection_of_cells_does_nothing_on_a_chart_sheet() {
    let viewer = alone("", &at([0, 0, 300, 200], CHART));
    let plain = viewer.record_grid(0, 0.0, 0.0, 800.0, 600.0, 1.0).expect("grid");
    viewer.doc_set_selection_core(Some(crate::select_dispatch::DocSelectionArg::Cells {
        sheet: 0,
        range: CellRange::new(1, 1, 9, 9),
        anchor_row: 3,
        anchor_col: 3,
    }));
    assert_eq!(viewer.record_grid(0, 0.0, 0.0, 800.0, 600.0, 1.0).expect("grid"), plain);
}

#[test]
fn the_chart_of_a_chart_sheet_is_selected_as_a_whole() {
    let viewer = alone("", &at([0, 0, 300, 200], CHART));
    let (book, fonts) = (sheet(&viewer), &viewer.font_cache);
    let hit = |x, y, scroll| book.grid_object_hit(0, x, y, scroll, scroll, fonts);
    let ObjectHit { key, index, rect: SelRect { x, y, w, h }, .. } = hit(10.0, 10.0, 0.0).expect("the chart");
    assert_eq!((x, y, w.round(), h.round()), (0.0, 0.0, 922.0, 672.0));
    assert_eq!(hit(10.0, 10.0, -20.0), None, "beside a page in the middle of the window");
    assert_eq!(book.chart_display_px(&key, fonts), Some((w, h)), "a copy has the size that shows");
    let blue = |viewer: &Viewer| {
        let cmds = viewer.record_grid(0, -50.0, -50.0, 1200.0, 900.0, 1.0).expect("grid");
        cmds.iter().filter(|cmd| matches!(cmd, DrawCmd::SetStrokeStyle(style) if style == "#3B82F6")).count()
    };
    assert_eq!(blue(&viewer), 0);
    viewer.doc_set_selected_object_core(Some(SelectedObject { surface: 0, key, index }));
    assert_eq!(blue(&viewer), 1);
}

/// What cannot be read is left out, as a worksheet is, and the numbers of the others are
/// those of their tabs all the same.
#[test]
fn a_damaged_chart_sheet_does_no_harm() {
    let good = chart_sheet("");
    let cut = good[..good.len() - 30].to_string();
    let dialog = format!(r#"<dialogsheet xmlns="{NS}"><sheetViews><sheetView workbookViewId="0"/></sheetViews></dialogsheet>"#);
    let sheets = [("", dialog), ("", cut), ("", "<chartsheet/>".to_string()), ("", work_sheet("")), ("", good)];
    let viewer = opened(4, &sheets, &at([0, 0, 300, 200], CHART));
    let book = sheet(&viewer);
    let dropped: Vec<_> = book.warnings().iter().map(|SheetWarning::SheetDropped { sheet, .. }| *sheet).collect();
    assert_eq!(dropped, [0, 1]);
    assert_eq!(tabs(&viewer).iter().map(|tab| &*tab.0).collect::<Vec<_>>(), ["S3", "S4", "S5"]);
    assert_eq!(book.active_sheet(), 2);
    // One without a drawing is a white page, as is the empty one above.
    let bare = opened(0, &[("", chart_sheet("").replace(r#"<drawing r:id="rId1"/>"#, ""))], "");
    assert_eq!(seen(&bare), [vec![], vec![]]);
    assert_eq!(bare.page_px(0), (1056.0, 816.0));
}
