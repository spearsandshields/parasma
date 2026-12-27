//! The pages that a sheet asks for (§18.3.1.62 to §18.3.1.65), and that what is on them is found
//! where it is drawn.

use std::cell::Cell;

use crate::cull::Rect;
use crate::engine::displaylist::DrawCmd;
use crate::sml::grid::{col_letters, gutter_dims, sheet_spans, SheetPage};
use crate::sml::model::parse_a1;
use crate::sml::SmlRenderer;
use crate::{LoadedDoc, Viewer};

use super::calibri_font_cache;
use super::look_tests::NS;
use super::object_tests::THEME;
use super::tab_tests::package;
use super::window_tests::poll_ready;
use super::STYLES;

/// The part of a sheet that has a text of its own in each of so many rows and columns, which says
/// them. A click on any of them goes to B2.
pub(super) fn sheet(rows: u32, cols: u32, rest: &str) -> String {
    let cell = |row: u32, col: u32| format!(r#"<c r="{}{row}" t="str"><v>{row}|{col}</v></c>"#, col_letters(col));
    let rows: String = (1..=rows).map(|row| format!(r#"<row r="{row}">{}</row>"#, (1..=cols).map(|col| cell(row, col)).collect::<String>())).collect();
    let links = r#"<hyperlinks><hyperlink ref="A1:XFD1048576" location="S1!B2"/></hyperlinks>"#;
    format!(r#"<worksheet xmlns="{NS}"><sheetData>{rows}</sheetData>{links}{rest}</worksheet>"#)
}

/// The same with `before` in front of its rows, where `sheetPr` and the columns are.
fn sheet_with(before: &str, rows: u32, cols: u32, rest: &str) -> String {
    sheet(rows, cols, rest).replace("<sheetData>", &format!("{before}<sheetData>"))
}

const FIT: &str = r#"<sheetPr><pageSetUpPr fitToPage="1"/></sheetPr>"#;

pub(super) fn margins([left, right, top, bottom]: [&str; 4]) -> String {
    format!(r#"<pageMargins left="{left}" right="{right}" top="{top}" bottom="{bottom}" header="0.3" footer="0.3"/>"#)
}

/// A workbook of these sheets, laid out as an app shows it.
pub(super) fn opened(sheets: &[String]) -> Viewer {
    let listed: String = (1..=sheets.len()).map(|n| format!(r#"<sheet name="S{n}" sheetId="{n}" r:id="rId{n}"/>"#)).collect();
    let book = format!(r#"<workbook xmlns="{NS}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{listed}</sheets></workbook>"#);
    let mut viewer = Viewer::new().expect("viewer");
    viewer.font_cache = calibri_font_cache();
    viewer.load_xlsx(package(&book, STYLES, sheets, &[("xl/theme/theme1.xml", THEME)])).expect("a workbook");
    poll_ready(sml(&viewer).run_layout(&viewer.sml_pages, &Cell::new(0), &viewer.font_cache, |_| Ok(()))).expect("layout");
    viewer
}

pub(super) fn sml(viewer: &Viewer) -> &SmlRenderer {
    let LoadedDoc::Sml(renderer) = &viewer.loaded else { panic!("a workbook") };
    renderer
}

/// What is drawn on a page, or in a window on it, each with where on the paper its zero is and at
/// what scale.
pub(super) fn drawn(viewer: &Viewer, page: u32, window: Option<&Rect>) -> Vec<(DrawCmd, (f64, f64, f64))> {
    let (mut now, mut kept) = ((window.map_or(0.0, |window| window.x0), window.map_or(0.0, |window| window.y0), 1.0), Vec::new());
    let mut place = |cmd: &DrawCmd| {
        match cmd {
            DrawCmd::Save => kept.push(now),
            DrawCmd::Restore => now = kept.pop().expect("a state"),
            DrawCmd::Translate { x, y } => now = (now.0 + x * now.2, now.1 + y * now.2, now.2),
            DrawCmd::Scale { x, .. } => now.2 *= x,
            _ => {}
        }
        now
    };
    viewer.record_page(page, window).expect("a page").into_iter().map(|cmd| (cmd.clone(), place(&cmd))).collect()
}

/// The texts on a page and where they are on its paper.
fn texts(viewer: &Viewer, page: u32, window: Option<&Rect>) -> Vec<(String, f64, f64)> {
    let text = |(cmd, (left, top, scale))| match cmd {
        DrawCmd::FillText { text, x, y } => Some((text, left + x * scale, top + y * scale)),
        _ => None,
    };
    drawn(viewer, page, window).into_iter().filter_map(text).collect()
}

/// The cells that the texts of a page are those of, by row and column, with their places.
fn cells(viewer: &Viewer, page: u32) -> Vec<((u32, u32), (f64, f64))> {
    cells_in(viewer, page, None)
}

fn cells_in(viewer: &Viewer, page: u32, window: Option<&Rect>) -> Vec<((u32, u32), (f64, f64))> {
    let cell = |text: &str| {
        let (row, col) = text.split_once('|')?;
        Some((row.parse().ok()?, col.parse().ok()?))
    };
    texts(viewer, page, window).iter().filter_map(|(text, x, y)| Some((cell(text)?, (*x, *y)))).collect()
}

/// The paper of the only sheet, and what its margins leave: its corner, and how large it is.
fn paper(rest: &str) -> ([i64; 2], [i64; 4]) {
    let viewer = opened(&[sheet(1, 1, rest)]);
    let (w, h) = viewer.page_px(0);
    let room = viewer.sml_pages.borrow()[0].on_paper.setup.room;
    ([w, h].map(|px| px.round() as i64), [room.0, room.1, room.2, room.3].map(|px| px.round() as i64))
}

const LETTER: [i64; 2] = [816, 1056];
const A4: [i64; 2] = [794, 1123];

#[test]
fn a_sheet_has_the_paper_that_it_asks_for() {
    let setup = |attributes: &str| paper(&format!("<pageSetup {attributes}/>")).0;
    assert_eq!(paper(""), (LETTER, [67, 72, 682, 912]));
    assert_eq!(setup(""), LETTER);
    assert_eq!(setup(r#"orientation="landscape""#), [1056, 816]);
    assert_eq!(setup(r#"paperSize="9""#), A4);
    assert_eq!(setup(r#"paperSize="9" orientation="default""#), A4);
    assert_eq!(setup(r#"paperSize="9" orientation="landscape" horizontalDpi="4294967293""#), [1123, 794]);
    // Paper that is wider than high is so if nothing is said of it.
    assert_eq!([setup(r#"paperSize="4""#), setup(r#"paperSize="4" orientation="portrait""#)], [[1632, 1056], [1056, 1632]]);
    assert_eq!([setup(r#"paperSize="8""#), setup(r#"paperSize="70""#), setup(r#"paperSize="118""#)], [[1123, 1587], [397, 559], [1731, 1225]]);
    assert_eq!(setup(r#"paperSize="8" paperWidth="21cm" paperHeight="297mm""#), A4, "its own size goes before the number");
}

#[test]
fn paper_that_nobody_has_is_letter() {
    let setup = |attributes: &str| paper(&format!("<pageSetup {attributes}/>")).0;
    for size in ["0", "48", "71", "119", "256", "4294967295", "4294967296", "-1", "A4"] {
        assert_eq!(setup(&format!(r#"paperSize="{size}""#)), LETTER, "{size}");
    }
    for (width, height) in [("0in", "11in"), ("1e300in", "11in"), ("8in", "-11in"), ("NaN", "11in"), ("9999999999mm", "9999999999mm"), ("wide", "high"), ("8in", "")] {
        assert_eq!(setup(&format!(r#"paperWidth="{width}" paperHeight="{height}""#)), LETTER, "{width} by {height}");
    }
}

#[test]
fn the_cells_are_between_the_margins_of_the_file() {
    assert_eq!(paper(&margins(["1", "0.5", "2", "0.25"])).1, [96, 192, 672, 840]);
    assert_eq!(paper(&margins(["0"; 4])).1, [0, 0, 816, 1056]);
    for none in [["5", "5", "9", "9"], ["-1", "1", "-1", "1"], ["NaN"; 4], ["inf"; 4], ["1e308"; 4]] {
        assert_eq!(paper(&margins(none)).1, [67, 72, 682, 912], "{none:?}");
    }
    // One side that leaves nothing is no reason to give up the other.
    assert_eq!(paper(&margins(["1", "1", "6", "6"])).1, [96, 72, 624, 912]);

    let viewer = opened(&[sheet(3, 3, &margins(["1", "0.5", "2", "0.25"]))]);
    let all = cells(&viewer, 0);
    let corner = viewer.sml_pages.borrow()[0].on_paper.at;
    assert_eq!((corner, all.len()), ((96.0, 192.0), 9));
    assert!(all.iter().all(|(_, (x, y))| *x > corner.0 && *y > corner.1), "{all:?}");
}

/// How many pages of columns and of rows there are follows from the room.
#[test]
fn sheets_of_one_workbook_can_have_different_paper() {
    let setup = |attributes: &str| format!("{}<pageSetup {attributes}/>", margins(["0.5"; 4]));
    let sheets = [r#"orientation="landscape""#, r#"paperSize="9""#, r#"paperSize="8""#].map(|attributes| sheet(80, 14, &setup(attributes)));
    let viewer = opened(&sheets);
    // The columns are 61 pixels wide and the rows 20 high.
    let counts: Vec<_> = sheet_spans(&viewer.sml_pages.borrow()).iter().map(|span| span.page_count).collect();
    assert_eq!(counts, [3, 4, 2]);
    let papers: Vec<_> = (0..9).map(|page| viewer.page_px(page)).map(|(w, h)| [w.round() as i64, h.round() as i64]).collect();
    let (lying, a3) = ([1056, 816], [1123, 1587]);
    assert_eq!(papers, [lying, lying, lying, A4, A4, A4, A4, a3, a3]);
}

/// Everything that takes a point of a page or gives one, for each cell that is drawn.
#[test]
fn what_is_on_a_page_is_found_where_it_is_drawn() {
    for rest in [
        margins(["0.25", "1.5", "2", "0.25"]),
        margins(["0"; 4]) + r#"<pageSetup paperSize="9" orientation="landscape"/>"#,
        margins(["0.25", "1.5", "2", "0.25"]) + r#"<pageSetup scale="54"/>"#,
        margins(["1"; 4]) + r#"<pageSetup scale="250" pageOrder="overThenDown"/>"#,
        r#"<printOptions horizontalCentered="1" verticalCentered="1"/>"#.to_string() + &margins(["1", "0.5", "1", "0.5"]) + r#"<pageSetup scale="80"/>"#,
    ] {
        let viewer = opened(&[sheet(5, 3, ""), sheet(60, 20, &rest)]);
        let book = sml(&viewer);
        let count = viewer.sml_pages.borrow().len();
        let mut seen = 0;
        for page in 1..count {
            let (w, h) = viewer.page_px(page);
            for ((row, col), (x, y)) in cells(&viewer, page as u32) {
                seen += 1;
                assert!(x < w && y < h, "on the paper");
                let name = format!("{}{row}", col_letters(col));
                let hit = SmlRenderer::cell_at(&viewer.sml_pages, page, x + 1.0, y - 1.0).expect("a cell");
                assert_eq!(hit.0, name, "{rest}");
                let link = viewer.link_under(page, None, (x + 1.0, y - 1.0));
                assert_eq!(link.as_deref(), Some("anchor:'S1'!B2"));
                let (on, left, top, width, height) = book.locate_cell_rect(1, row, col, &viewer.font_cache).expect("a place");
                assert_eq!(on, page, "{name}");
                assert!((left..left + width).contains(&x) && (top..top + height).contains(&y), "{name}");
                let goal = book.place_of(0, &format!("S2!{name}")).expect("a place");
                assert_eq!(book.locate(goal, &viewer.font_cache).expect("located").on_page, (page, left, top));
            }
            assert_eq!(viewer.link_under(page, None, (w - 1.0, h - 1.0)), None);
        }
        assert_eq!(seen, 60 * 20, "each cell is on one page");
    }
}

/// A match stands over its cell on the page too.
#[test]
fn a_match_is_marked_where_its_cell_is() {
    let viewer = opened(&[sheet(60, 20, &(margins(["0.25", "1.5", "2", "0.25"]) + r#"<pageSetup paperSize="9" scale="75"/>"#))]);
    let (col, row) = parse_a1("P52").expect("a cell");
    *viewer.search_query.borrow_mut() = "52|16".to_string();
    let hits = sml(&viewer).search_sheet(0, "52|16", Default::default(), &viewer.font_cache);
    let (page, x, y, w, h) = sml(&viewer).locate_cell_rect(0, row, col, &viewer.font_cache).expect("a place");
    assert_eq!(hits.iter().map(|hit| hit.flat_page).collect::<Vec<_>>(), [page]);
    let mut fill = String::new();
    let mut marks = drawn(&viewer, page as u32, None);
    marks.retain(|(cmd, _)| {
        if let DrawCmd::SetFillStyle(color) = cmd {
            fill.clone_from(color);
        }
        matches!(cmd, DrawCmd::FillOnPixels { .. }) && fill == crate::SEARCH_FILL_COLOR
    });
    let [(DrawCmd::FillOnPixels { x0, y0, x1, y1, .. }, (left, top, scale))] = &marks[..] else { panic!("one mark: {marks:?}") };
    let (mark, cell) = ([left + x0 * scale, top + y0 * scale, left + x1 * scale, top + y1 * scale], [x, y, x + w, y + h]);
    assert!(mark.iter().zip(cell).all(|(a, b)| (a - b).abs() < 0.001), "{mark:?} {cell:?}");
}

/// The columns and the rows of each page of the first sheet, from the first to the last.
pub(super) fn cut(viewer: &Viewer) -> Vec<[(u32, u32); 2]> {
    let count = viewer.sml_pages.borrow().len();
    (0..count).for_each(|page| sml(viewer).ensure_page(page, &viewer.sml_pages));
    let ends = |page: &SheetPage| [(page.first_col, page.first_col + page.col_rails.len() as u32 - 2), (page.row_numbers[0], page.row_numbers[page.row_numbers.len() - 1])];
    viewer.sml_pages.borrow().iter().map(ends).collect()
}

/// The scale of the pages, in percent.
fn percent(viewer: &Viewer) -> i64 {
    cut(viewer);
    (viewer.sml_pages.borrow()[0].on_paper.scale * 100.0).round() as i64
}

/// Half an inch around, which leaves 720 by 960 pixels.
fn half_inch() -> String {
    margins(["0.5"; 4])
}

#[test]
fn a_page_has_as_much_as_its_scale_lets_it() {
    let of = |attributes: &str| cut(&opened(&[sheet(60, 20, &format!("{}<pageSetup {attributes}/>", half_inch()))]));
    let whole = of("");
    assert_eq!(whole, [[(1, 11), (1, 48)], [(1, 11), (49, 60)], [(12, 20), (1, 48)], [(12, 20), (49, 60)]]);
    // Twice the room, and half of it.
    assert_eq!(of(r#"scale="50""#), [[(1, 20), (1, 60)]]);
    assert_eq!(of(r#"scale="200""#)[..3], [[(1, 5), (1, 24)], [(1, 5), (25, 48)], [(1, 5), (49, 60)]]);
    for scale in ["100", "0", "9", "401", "100000", "4294967295", "-50", "half"] {
        assert_eq!(of(&format!(r#"scale="{scale}""#)), whole, "{scale}");
    }
    let sizes = [r#"scale="10""#, r#"scale="400""#].map(|scale| percent(&opened(&[sheet(1, 1, &format!("<pageSetup {scale}/>"))])));
    assert_eq!(sizes, [10, 400]);
}

/// A text has the size of its scale, too.
#[test]
fn the_cells_are_drawn_at_their_scale() {
    let at = |scale: &str| {
        let viewer = opened(&[sheet(2, 2, &format!(r#"{}<pageSetup scale="{scale}"/>"#, margins(["1"; 4])))]);
        let all = cells(&viewer, 0);
        let (first, last) = (all[0].1, all[3].1);
        [first.0 - 96.0, first.1 - 96.0, last.0 - first.0, last.1 - first.1]
    };
    let whole = at("100");
    let is_near = |found: &[f64], wanted: [f64; 2]| found.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 0.001);
    assert!(is_near(&whole[2..], [61.0, 20.0]), "{whole:?}");
    for (scale, by) in [("50", 0.5), ("300", 3.0)] {
        let scaled = at(scale);
        assert!(is_near(&scaled[..2], [whole[0] * by, whole[1] * by]) && is_near(&scaled[2..], [61.0 * by, 20.0 * by]), "{scaled:?}");
    }
}

/// The browser draws the part of a page that shows. It is the same part of a page at any scale.
#[test]
fn a_window_on_a_page_shows_what_is_there() {
    for scale in ["40", "100", "160"] {
        let viewer = opened(&[sheet(60, 20, &format!(r#"{}<pageSetup scale="{scale}"/>"#, half_inch()))]);
        let window = Rect { x0: 100.0, y0: 300.0, x1: 500.0, y1: 420.0 };
        let near = |all: Vec<((u32, u32), (f64, f64))>| -> Vec<_> {
            let round = |px: f64| (px * 100.0).round() as i64;
            all.into_iter().filter(|(_, (x, y))| (110.0..450.0).contains(x) && (310.0..410.0).contains(y)).map(|(cell, (x, y))| (cell, round(x), round(y))).collect()
        };
        let (whole, part) = (cells(&viewer, 0), cells_in(&viewer, 0, Some(&window)));
        assert!(part.len() < whole.len() / 2, "{scale}: {} of {}", part.len(), whole.len());
        let (whole, part) = (near(whole), near(part));
        assert!(whole.len() > 5 && whole == part, "{scale}: {whole:?} {part:?}");
    }
}

/// 60 rows and 20 columns need 1,220 by 1,200 pixels, and 720 by 960 are there.
#[test]
fn a_sheet_is_made_small_enough_for_its_pages() {
    let of = |attributes: &str| {
        let viewer = opened(&[sheet_with(FIT, 60, 20, &format!("{}<pageSetup {attributes}/>", half_inch()))]);
        (percent(&viewer), cut(&viewer).len())
    };
    assert_eq!(of(""), (59, 1), "one page if it says no more");
    assert_eq!(of(r#"fitToHeight="0""#), (59, 1));
    assert_eq!(of(r#"fitToWidth="0""#), (80, 2), "as many as it takes side by side");
    assert_eq!(of(r#"fitToWidth="2""#), (80, 2));
    assert_eq!(of(r#"fitToWidth="0" fitToHeight="0""#), (100, 4));
    assert_eq!(of(r#"fitToWidth="9" fitToHeight="9""#), (100, 4), "never larger");
    assert_eq!(of(r#"scale="20" fitToWidth="32767" fitToHeight="4294967295""#), (100, 4), "the other scale does not count");
    let long = |rest: &str| opened(&[sheet_with(FIT, 1200, 1, rest)]);
    assert_eq!(percent(&long("")), 10, "that is as small as it gets");
    assert!(long("").sml_pages.borrow().len() > 1);
    // It is the property of the sheet that says so, not the numbers.
    let without = opened(&[sheet(60, 20, &format!(r#"{}<pageSetup fitToWidth="1"/>"#, half_inch()))]);
    assert_eq!(percent(&without), 100);
}

fn breaks(rows: &str, cols: &str) -> String {
    format!("{}<rowBreaks>{rows}</rowBreaks><colBreaks>{cols}</colBreaks>", half_inch())
}

fn by_hand(id: u32) -> String {
    format!(r#"<brk id="{id}" max="16383" man="1"/>"#)
}

#[test]
fn a_page_ends_where_the_sheet_breaks_it() {
    let of = |rows: &str, cols: &str| cut(&opened(&[sheet(60, 13, &breaks(rows, cols))]));
    let (first, second) = ((1, 11), (12, 13));
    assert_eq!(of("", ""), [[first, (1, 48)], [first, (49, 60)], [second, (1, 48)], [second, (49, 60)]]);
    // The row 11 is the first one after the break with the number 10.
    assert_eq!(of(&by_hand(10), &by_hand(12)), [[first, (1, 10)], [first, (11, 58)], [first, (59, 60)], [(12, 12), (1, 10)], [(12, 12), (11, 58)], [(12, 12), (59, 60)], [(13, 13), (1, 10)], [(13, 13), (11, 58)], [(13, 13), (59, 60)]]);
    let pivot = r#"<brk id="50" pt="1"/>"#;
    assert_eq!(of(&(pivot.to_string() + &by_hand(20) + &by_hand(20)), "").iter().take(3).map(|page| page[1]).collect::<Vec<_>>(), [(1, 20), (21, 50), (51, 60)], "in any order");
    // One of the program that wrote the file, and some that are nowhere.
    let others = r#"<brk id="30" max="16383"/><brk man="1"/><brk id="x" man="1"/>"#.to_string();
    assert_eq!(of(&(others + &by_hand(0) + &by_hand(60) + &by_hand(4_294_967_295)), &by_hand(16_384)).len(), 4);
}

#[test]
fn a_break_makes_no_page_of_hidden_rows() {
    let hidden = |rows: std::ops::RangeInclusive<u32>, xml: String| rows.fold(xml, |xml, row| xml.replace(&format!(r#"<row r="{row}">"#), &format!(r#"<row r="{row}" hidden="1">"#)));
    let rows = |hide, breaks_at: &[u32]| {
        let marks: String = breaks_at.iter().map(|id| by_hand(*id)).collect();
        cut(&opened(&[hidden(hide, sheet(12, 1, &breaks(&marks, "")))])).iter().map(|page| page[1]).collect::<Vec<_>>()
    };
    assert_eq!(rows(5..=8, &[4, 6, 8]), [(1, 8), (9, 12)]);
    assert_eq!(rows(1..=4, &[2, 4]), [(1, 12)]);
    assert_eq!(rows(9..=12, &[8, 10]), [(1, 12)]);
    let cols = format!(r#"<cols><col min="2" max="3" width="9" hidden="1"/></cols>"#);
    let viewer = opened(&[sheet_with(&cols, 1, 4, &breaks("", &(by_hand(1) + &by_hand(2))))]);
    assert_eq!(cut(&viewer).iter().map(|page| page[0]).collect::<Vec<_>>(), [(1, 3), (4, 4)]);
}

/// What a page has around and between its cells is for the options of printing to say, not for
/// the view, and it takes its room.
#[test]
fn paper_has_headings_and_gridlines_only_if_the_file_says_so() {
    let of = |view: &str, options: &str| {
        let view = format!("<sheetViews><sheetView {view} workbookViewId=\"0\"/></sheetViews>");
        let viewer = opened(&[sheet_with(&view, 60, 20, &format!("<printOptions {options}/>{}", half_inch()))]);
        let all = drawn(&viewer, 0, None);
        let names = texts(&viewer, 0, None).iter().filter(|(text, ..)| !text.contains('|')).count();
        let lines = all.iter().filter(|(cmd, _)| matches!(cmd, DrawCmd::SetFillStyle(colour) | DrawCmd::SetStrokeStyle(colour) if colour == "#d4d4d4")).count();
        (names, lines > 0, cut(&viewer)[0])
    };
    let (plain, with_headings) = ([(1, 11), (1, 48)], [(1, 11), (1, 47)]);
    for view in ["", r#"showGridLines="0" showRowColHeaders="0""#] {
        assert_eq!(of(view, ""), (0, false, plain));
        let (names, _, cells) = of(view, r#"headings="1""#);
        assert_eq!((names, cells), (11 + 47, with_headings));
        assert_eq!(of(view, r#"gridLines="1""#), (0, true, plain));
        assert_eq!(of(view, r#"gridLines="1" gridLinesSet="0""#), (0, false, plain), "both have to say so");
    }
}

/// Declared, not known of Excel.
#[test]
fn breaks_do_not_count_where_a_sheet_is_made_to_fit() {
    let viewer = opened(&[sheet_with(FIT, 60, 13, &breaks(&by_hand(10), &by_hand(5)))]);
    assert_eq!(cut(&viewer), [[(1, 13), (1, 60)]]);
}

#[test]
fn pages_can_go_over_and_then_down() {
    let viewer = opened(&[sheet(60, 20, &format!(r#"{}<pageSetup pageOrder="overThenDown"/>"#, half_inch()))]);
    assert_eq!(cut(&viewer), [[(1, 11), (1, 48)], [(12, 20), (1, 48)], [(1, 11), (49, 60)], [(12, 20), (49, 60)]]);
}

#[test]
fn a_small_sheet_can_be_in_the_middle_of_its_page() {
    let at = |options: &str| {
        let viewer = opened(&[sheet(2, 2, &format!(r#"<printOptions {options}/>{}<pageSetup scale="50"/>"#, margins(["1", "2", "1", "1"])))]);
        cut(&viewer);
        let page = &viewer.sml_pages.borrow()[0];
        let (gutters, size) = (gutter_dims(page), page.size());
        (page.on_paper.at, ((gutters.0 + size.0) / 2.0, (gutters.1 + size.1) / 2.0))
    };
    let (plain, (w, h)) = at("");
    assert_eq!(plain, (96.0, 96.0));
    assert_eq!(at(r#"horizontalCentered="1""#).0, (96.0 + (528.0 - w) / 2.0, 96.0));
    assert_eq!(at(r#"verticalCentered="true""#).0, (96.0, 96.0 + (864.0 - h) / 2.0));
    // One that is larger than its page begins where the room does.
    let wide = opened(&[sheet_with(r#"<cols><col min="1" max="1" width="200"/></cols>"#, 1, 1, r#"<printOptions horizontalCentered="1"/>"#)]);
    cut(&wide);
    assert_eq!(wide.sml_pages.borrow()[0].on_paper.at.0.round(), 67.0);
}

/// The numbers in a file cost no more than the sheet has rows and columns.
#[test]
fn a_file_can_ask_for_anything() {
    let far = |before: &str, rest: &str| {
        let xml = format!(r#"<worksheet xmlns="{NS}">{before}<sheetData><row r="1"><c r="A1"><v>1</v></c></row><row r="1048576"><c r="C1048576"><v>1</v></c></row></sheetData>{}{rest}</worksheet>"#, half_inch());
        let viewer = opened(&[xml]);
        let count = viewer.sml_pages.borrow().len();
        (count, percent(&viewer))
    };
    assert_eq!(far(FIT, r#"<pageSetup fitToWidth="32767" fitToHeight="32767"/>"#), (1_048_576usize.div_ceil(48), 100));
    assert_eq!(far(FIT, r#"<pageSetup fitToHeight="1"/>"#).1, 10);
    let many: String = (1..20_000).map(by_hand).collect();
    let (count, _) = far("", &format!("<rowBreaks>{many}</rowBreaks>"));
    assert_eq!(count, 19_999 + (1_048_576usize - 19_999).div_ceil(48));
}
