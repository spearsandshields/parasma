//! The pages that a sheet asks for (§18.3.1.62 to §18.3.1.65), and that what is on them is found
//! where it is drawn.

use std::cell::Cell;

use crate::engine::displaylist::DrawCmd;
use crate::sml::grid::{col_letters, sheet_spans};
use crate::sml::model::parse_a1;
use crate::sml::SmlRenderer;
use crate::{LoadedDoc, Viewer};

use super::calibri_font_cache;
use super::look_tests::NS;
use super::tab_tests::package;
use super::window_tests::poll_ready;
use super::STYLES;

/// The part of a sheet that has a text of its own in each of so many rows and columns, which says
/// them. A click on any of them goes to B2.
fn sheet(rows: u32, cols: u32, rest: &str) -> String {
    let cell = |row: u32, col: u32| format!(r#"<c r="{}{row}" t="str"><v>{row}|{col}</v></c>"#, col_letters(col));
    let rows: String = (1..=rows).map(|row| format!(r#"<row r="{row}">{}</row>"#, (1..=cols).map(|col| cell(row, col)).collect::<String>())).collect();
    let links = r#"<hyperlinks><hyperlink ref="A1:XFD1048576" location="S1!B2"/></hyperlinks>"#;
    format!(r#"<worksheet xmlns="{NS}"><sheetData>{rows}</sheetData>{links}{rest}</worksheet>"#)
}

fn margins([left, right, top, bottom]: [&str; 4]) -> String {
    format!(r#"<pageMargins left="{left}" right="{right}" top="{top}" bottom="{bottom}" header="0.3" footer="0.3"/>"#)
}

/// A workbook of these sheets, laid out as an app shows it.
fn opened(sheets: &[String]) -> Viewer {
    let listed: String = (1..=sheets.len()).map(|n| format!(r#"<sheet name="S{n}" sheetId="{n}" r:id="rId{n}"/>"#)).collect();
    let book = format!(r#"<workbook xmlns="{NS}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{listed}</sheets></workbook>"#);
    let mut viewer = Viewer::new().expect("viewer");
    viewer.font_cache = calibri_font_cache();
    viewer.load_xlsx(package(&book, STYLES, sheets, &[])).expect("a workbook");
    poll_ready(sml(&viewer).run_layout(&viewer.sml_pages, &Cell::new(0), &viewer.font_cache, |_| Ok(()))).expect("layout");
    viewer
}

fn sml(viewer: &Viewer) -> &SmlRenderer {
    let LoadedDoc::Sml(renderer) = &viewer.loaded else { panic!("a workbook") };
    renderer
}

/// What is drawn on a page, each with where on the paper its zero is and at what scale.
fn drawn(viewer: &Viewer, page: u32) -> Vec<(DrawCmd, (f64, f64, f64))> {
    let (mut now, mut kept) = ((0.0, 0.0, 1.0), Vec::new());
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
    viewer.record_page(page, None).expect("a page").into_iter().map(|cmd| (cmd.clone(), place(&cmd))).collect()
}

/// The texts on a page and where they are on its paper.
fn texts(viewer: &Viewer, page: u32) -> Vec<(String, f64, f64)> {
    let text = |(cmd, (left, top, scale))| match cmd {
        DrawCmd::FillText { text, x, y } => Some((text, left + x * scale, top + y * scale)),
        _ => None,
    };
    drawn(viewer, page).into_iter().filter_map(text).collect()
}

/// The cells that the texts of a page are those of, by row and column, with their places.
fn cells(viewer: &Viewer, page: u32) -> Vec<((u32, u32), (f64, f64))> {
    let cell = |text: &str| {
        let (row, col) = text.split_once('|')?;
        Some((row.parse().ok()?, col.parse().ok()?))
    };
    texts(viewer, page).iter().filter_map(|(text, x, y)| Some((cell(text)?, (*x, *y)))).collect()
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
    let viewer = opened(&[sheet(60, 20, &(margins(["0.25", "1.5", "2", "0.25"]) + r#"<pageSetup paperSize="9"/>"#))]);
    let (col, row) = parse_a1("P52").expect("a cell");
    *viewer.search_query.borrow_mut() = "52|16".to_string();
    let hits = sml(&viewer).search_sheet(0, "52|16", Default::default(), &viewer.font_cache);
    let (page, x, y, w, h) = sml(&viewer).locate_cell_rect(0, row, col, &viewer.font_cache).expect("a place");
    assert_eq!(hits.iter().map(|hit| hit.flat_page).collect::<Vec<_>>(), [page]);
    let mut fill = String::new();
    let mut marks = drawn(&viewer, page as u32);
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
