//! The search in the texts of shapes: what it finds, in which order, and what a reader
//! sees marked.

use std::cell::Cell;

use crate::engine::displaylist::{landed, transform_at_each_cmd, DrawCmd};
use crate::{LoadedDoc, SearchMatch, SearchOpts, Viewer, SEARCH_ACTIVE_COLOR, SEARCH_FILL_COLOR};

use super::chart_sheet_tests::{at, chart_sheet, opened};
use super::object_tests::{between, cells, emu_box, group, shape, workbook, COL, RECT, ROW};
use super::shape_text_tests::{fonts, holds, paragraphs, run, text_body};
use super::window_tests::poll_ready;

/// `lines` in a shape, a paragraph each.
fn says(lines: &[&str]) -> String {
    holds(&text_body("", "", &paragraphs(lines)))
}

/// Cells of texts, by their references.
fn texts(all: &[(&str, &str)]) -> String {
    let row = |at: &str| at.trim_start_matches(char::is_alphabetic).to_string();
    let cell = |(at, text): &(&str, &str)| format!(r#"<row r="{}"><c r="{at}" t="inlineStr"><is><t>{text}</t></is></c></row>"#, row(at));
    format!("<sheetData>{}</sheetData>", all.iter().map(cell).collect::<String>())
}

/// A workbook of one sheet, laid out as an app shows it.
fn view(data: &str, anchors: &str) -> Viewer {
    let mut viewer = Viewer::new().expect("viewer");
    viewer.font_cache = fonts();
    viewer.load_xlsx(workbook(data, anchors)).expect("a workbook");
    let LoadedDoc::Sml(book) = &viewer.loaded else { panic!("a workbook") };
    poll_ready(book.run_layout(&viewer.sml_pages, &Cell::new(0), &viewer.font_cache, |_| Ok(()))).expect("layout");
    viewer
}

/// The search of a whole sheet by its first page.
fn search(viewer: &Viewer, query: &str) -> Vec<SearchMatch> {
    viewer.search_sml_sheet(0, query, SearchOpts::default(), None, None)
}

/// The cells of matches.
fn found(matches: &[SearchMatch]) -> Vec<&str> {
    matches.iter().map(|m| m.cell_ref.as_deref().expect("a cell")).collect()
}

/// Do as the search of the app does when it goes to the match `at` of `matches`.
fn go_to(viewer: &Viewer, query: &str, matches: &[SearchMatch], at: usize) {
    let now = &matches[at];
    let before = matches[..at].iter().filter(|m| (m.page, &m.cell_ref) == (now.page, &now.cell_ref)).count();
    *viewer.search_query.borrow_mut() = query.to_string();
    *viewer.search_active_cell.borrow_mut() = now.cell_ref.clone().map(|cell| (now.page, cell));
    viewer.find_active_shape(before as i32);
}

/// A box of the colour of a match, whole pixels, and whether it is the one that the reader is at.
type Marked = ([i64; 4], bool);

fn marked(cmds: &[DrawCmd], corner: (f64, f64)) -> Vec<Marked> {
    let (mut fill, mut saved) = (String::new(), Vec::new());
    let mut out = Vec::new();
    for (cmd, m) in transform_at_each_cmd(cmds) {
        let (from, to) = match cmd {
            DrawCmd::Save => {
                saved.push(fill.clone());
                continue;
            }
            DrawCmd::Restore => {
                fill = saved.pop().unwrap_or_default();
                continue;
            }
            DrawCmd::SetFillStyle(now) => {
                fill.clone_from(now);
                continue;
            }
            DrawCmd::FillRect { x, y, w, h } => ((*x, *y), (x + w, y + h)),
            DrawCmd::FillOnPixels { x0, y0, x1, y1, .. } => ((*x0, *y0), (*x1, *y1)),
            _ => continue,
        };
        if [SEARCH_FILL_COLOR, SEARCH_ACTIVE_COLOR].contains(&&*fill) {
            let ((x0, y0), (x1, y1)) = (landed(&m, from), landed(&m, to));
            let place = [x0.min(x1) - corner.0, y0.min(y1) - corner.1, (x1 - x0).abs(), (y1 - y0).abs()];
            out.push((place.map(|px| px.round() as i64), fill == SEARCH_ACTIVE_COLOR));
        }
    }
    out
}

/// The marks on the grid from its corner on.
fn on_grid(viewer: &Viewer) -> Vec<Marked> {
    let LoadedDoc::Sml(book) = &viewer.loaded else { panic!("a workbook") };
    let gutters = book.ensure_geom(0, &viewer.font_cache).expect("geometry").geom.gutters();
    marked(&viewer.record_grid(0, 0.0, 0.0, 1600.0, 900.0, 1.0).expect("grid"), gutters)
}

/// The marks on the first page of paper.
fn on_paper(viewer: &Viewer) -> Vec<Marked> {
    marked(&viewer.record_page(0, None).expect("page"), (0.0, 0.0))
}

// ─── What is found ───────────────────────────────────────────────────────────

#[test]
fn the_text_of_a_shape_is_found_once_where_the_shape_lies() {
    let twice = says(&["Fig one", "and a fig"]);
    let viewer = view(&cells("H30"), &between((2, 4), (6, 8), &twice));
    let matches = search(&viewer, "fig");
    assert_eq!(found(&matches), ["C5"]);
    let [hit] = &matches[..] else { panic!("one match") };
    assert_eq!((hit.grid_x, hit.grid_y), (2.0 * COL as f64, 4.0 * ROW as f64));
    assert_eq!((hit.page, hit.sheet.as_deref()), (0, Some("S")));
    assert!(search(&viewer, "figs").is_empty());
}

#[test]
fn a_shape_is_searched_with_the_options_of_the_reader() {
    let viewer = view(&cells("H30"), &between((0, 0), (4, 4), &says(&["Figure ΟΔΟΣ"])));
    let count = |query: &str, case_sensitive, whole_word| {
        viewer.search_sml_sheet(0, query, SearchOpts { case_sensitive, whole_word, workbook: false }, None, None).len()
    };
    assert_eq!([count("figure", false, false), count("figure", true, false), count("Figure", true, false)], [1, 0, 1]);
    assert_eq!([count("fig", false, true), count("figure", false, true)], [0, 1]);
    assert_eq!(count("οδος", false, false), 1, "folded as other text is");
    let workbook = SearchOpts { workbook: true, ..SearchOpts::default() };
    assert_eq!(viewer.search_sml_sheet(0, "figure", workbook, None, None).len(), 1);
}

/// As one reads the sheet, row by row. A shape comes before the cell that it begins in.
#[test]
fn matches_go_down_the_sheet_with_the_shapes_between_the_cells() {
    let fig = says(&["fig"]);
    let anchors = [between((3, 20), (5, 22), &fig), between((1, 4), (3, 6), &fig), between((1, 4), (2, 5), &fig), between((0, 1), (2, 3), &fig)];
    let data = texts(&[("A1", "fig"), ("B5", "fig"), ("A12", "fig"), ("Z30", "none")]);
    assert_eq!(found(&search(&view(&data, &anchors.concat()), "fig")), ["A1", "A2", "B5", "B5", "B5", "A12", "D21"]);
}

/// The app asks for so many rows at a time.
#[test]
fn a_search_in_pieces_finds_each_shape_once() {
    let fig = says(&["fig"]);
    let anchors: String = (0..40).map(|n| between((n % 5, n), (n % 5 + 1, n + 3), &fig)).collect();
    let viewer = view(&texts(&[("A7", "fig"), ("A60", "fig")]), &anchors);
    let whole = search(&viewer, "fig");
    assert_eq!(whole.len(), 42);
    for size in [1, 7, 60, 2048] {
        let pieces = (1..=60).step_by(size as usize);
        let matches: Vec<_> = pieces.flat_map(|row| viewer.search_sml_sheet(0, "fig", SearchOpts::default(), Some(row), Some(row + size))).collect();
        assert_eq!(found(&matches), found(&whole), "{size} rows at a time");
    }
}

#[test]
fn what_does_not_show_is_not_found() {
    let fig = says(&["fig"]);
    let hidden = fig.replacen("<xdr:cNvPr ", r#"<xdr:cNvPr hidden="1" "#, 1);
    let own = (0, 0, 100, 100);
    let in_group = |x: i64, name: &str| shape(&format!("<a:xfrm>{}</a:xfrm>{RECT}", emu_box(x, 50, 50, 50)), &text_body("", "", &paragraphs(&[name])));
    let members = [in_group(0, "fig one"), in_group(50, "fig two").replacen("<xdr:cNvPr ", r#"<xdr:cNvPr hidden="1" "#, 1)].concat();
    let anchors = [between((0, 0), (2, 2), &hidden), between((2, 2), (4, 4), &group(own, 0, own, "", &members))].concat();
    // The one in the group is found where it lies itself: in the lower half of its group.
    assert_eq!(found(&search(&view(&cells("H30"), &anchors), "fig")), ["C4"]);
    let rows = r#"<sheetData><row r="1"><c r="A1"><v>1</v></c></row><row r="2" hidden="1"/><row r="9"><c r="H9"><v>1</v></c></row></sheetData>"#;
    assert!(search(&view(rows, &between((0, 1), (2, 2), &fig)), "fig").is_empty(), "in a hidden row");
}

/// A shape can be higher than the window, and its corner then says little about the word.
#[test]
fn a_large_shape_is_found_at_the_word() {
    let mut lines = vec!["other"; 60];
    lines[50] = "a fig";
    let viewer = view(&cells("H200"), &between((1, 1), (5, 101), &says(&lines)));
    let matches = search(&viewer, "fig");
    let line = (matches[0].grid_y - ROW as f64) / 50.0;
    assert!((12.0..25.0).contains(&line), "fifty lines down: {}", matches[0].grid_y);
    assert!(matches[0].grid_x > COL as f64 + 10.0, "after the letter before it");
    let row: u32 = found(&matches)[0].trim_start_matches(char::is_alphabetic).parse().expect("a row");
    assert_eq!(row, matches[0].grid_y as u32 / ROW as u32 + 1);
}

#[test]
fn a_shape_on_a_chart_sheet_is_found() {
    let mut viewer = opened(0, &[("", chart_sheet(""))], &at([100, 50, 200, 100], &says(&["fig"])));
    viewer.font_cache = fonts();
    let matches = search(&viewer, "fig");
    assert_eq!(found(&matches), ["A1"]);
    go_to(&viewer, "fig", &matches, 0);
    let on_screen = marked(&viewer.record_grid(0, 0.0, 0.0, 1200.0, 900.0, 1.0).expect("grid"), (0.0, 0.0));
    assert!(matches!(on_screen[..], [(_, true)]), "{on_screen:?}");
    assert!(matches!(on_paper(&viewer)[..], [(_, true)]));
}

// ─── What is marked ──────────────────────────────────────────────────────────

/// The word is marked, and not the shape or the letters around it.
#[test]
fn the_found_word_is_marked_on_the_grid_and_on_paper() {
    let viewer = view(&cells("H30"), &between((1, 1), (5, 5), &says(&["a fig", "none", "fig"])));
    *viewer.search_query.borrow_mut() = "fig".to_string();
    let [(first, false), (second, false)] = on_grid(&viewer)[..] else { panic!("two words: {:?}", on_grid(&viewer)) };
    let line = second[3];
    assert!((15..22).contains(&line), "as high as its line: {line}");
    assert!((second[1] - first[1] - 2 * line).abs() <= 1, "two lines below");
    assert_eq!(first[2], second[2], "as wide as the word");
    assert!(first[0] > second[0], "after the letter before it");
    let paper: Vec<_> = on_paper(&viewer).iter().map(|(at, _)| (at[2], at[3])).collect();
    assert_eq!(paper, [(first[2], first[3]), (second[2], second[3])]);
    viewer.search_query.borrow_mut().clear();
    assert!(on_grid(&viewer).is_empty() && on_paper(&viewer).is_empty());
}

#[test]
fn a_mark_turns_with_its_text() {
    let turned = |turn: i64| {
        let what = shape(&format!(r#"<a:xfrm rot="{}"/>{RECT}"#, turn * 60_000), &text_body("", "", &paragraphs(&["fig"])));
        let viewer = view(&cells("H40"), &between((1, 1), (5, 13), &what));
        *viewer.search_query.borrow_mut() = "fig".to_string();
        on_grid(&viewer)[0].0
    };
    let ([_, _, w, h], [_, _, on_end_w, on_end_h]) = (turned(0), turned(90));
    assert_eq!((on_end_w, on_end_h), (h, w));
}

/// A word can be in several runs, and a line can break in it.
#[test]
fn a_match_goes_on_over_runs_and_lines() {
    let text = [run("", "one two"), run(r#"b="1""#, " three")].concat();
    let narrow = holds(&text_body(r#"lIns="0" rIns="0""#, "", &format!("<a:p>{text}</a:p>")));
    let viewer = view(&cells("H30"), &between((1, 1), (2, 9), &narrow));
    assert_eq!(search(&viewer, "two three").len(), 1);
    *viewer.search_query.borrow_mut() = "two three".to_string();
    let marks = on_grid(&viewer);
    let lines: std::collections::BTreeSet<_> = marks.iter().map(|(at, _)| at[1]).collect();
    assert_eq!(lines.len(), 2, "{marks:?}");
}

/// Two shapes and a cell are found in B5. The reader goes from one to the next.
#[test]
fn only_the_match_that_the_reader_is_at_stands_out() {
    let fig = says(&["fig"]);
    let anchors = [between((1, 4), (3, 6), &fig), between((1, 4), (2, 7), &says(&["", "", "fig"]))].concat();
    let viewer = view(&texts(&[("B5", "fig"), ("A12", "fig")]), &anchors);
    let matches = search(&viewer, "fig");
    assert_eq!(found(&matches), ["B5", "B5", "B5", "A12"]);
    let mut seen = Vec::new();
    for now in 0..matches.len() {
        go_to(&viewer, "fig", &matches, now);
        let marks = on_grid(&viewer);
        assert_eq!(marks.len(), 4);
        let out: Vec<_> = marks.iter().filter(|(_, stands_out)| *stands_out).collect();
        let [(at, _)] = out[..] else { panic!("one stands out: {marks:?}") };
        assert_eq!(on_paper(&viewer).iter().filter(|(_, stands_out)| *stands_out).count(), 1);
        seen.push(*at);
    }
    assert_eq!(seen.iter().collect::<std::collections::BTreeSet<_>>().len(), 4, "another each time: {seen:?}");
    // A search for something else is at none of them.
    *viewer.search_query.borrow_mut() = "nothing".to_string();
    viewer.find_active_shape(-1);
    assert!(on_grid(&viewer).is_empty());
}
