//! Text on its side in table cells and text boxes: where its lines and letters
//! are on the page, how high it makes a row, and what follows it.

use super::page::{PageElement, PagedLine, PagedTableRow};
use super::select::{hit_test_impl, selection_rects_impl, TextPos, ANY_TEXT};
use super::size_tests::{first_page, open};
use crate::engine::displaylist::DrawCmd;
use crate::engine::transform::{Mat, Xywh};
use crate::test_clock::processor_seconds;
use crate::{SearchOpts, Viewer};

/// Each text that `cmds` draws, without the marks that keep its letters apart,
/// with where its left end is on the page and the way it runs there, in degrees
/// to the right.
fn drawn_texts(cmds: &[DrawCmd]) -> Vec<(String, (f64, f64), f64)> {
    let mut now = Mat::IDENTITY;
    let (mut kept, mut out) = (Vec::new(), Vec::new());
    for cmd in cmds {
        let turn = match cmd {
            DrawCmd::Save => {
                kept.push(now);
                continue;
            }
            DrawCmd::Restore => {
                now = kept.pop().expect("as many restores as saves");
                continue;
            }
            DrawCmd::Translate { x, y } => Mat { e: *x, f: *y, ..Mat::IDENTITY },
            DrawCmd::Rotate { angle } => Mat { a: angle.cos(), b: angle.sin(), c: -angle.sin(), d: angle.cos(), e: 0.0, f: 0.0 },
            DrawCmd::FillText { text, x, y } => {
                out.push((text.replace('\u{200c}', "").trim().to_string(), now.apply(*x, *y), now.b.atan2(now.a).to_degrees().round() + 0.0));
                continue;
            }
            _ => continue,
        };
        now = now.compose(&turn);
    }
    out
}

fn text(s: &str) -> String {
    aligned("left", s)
}

fn aligned(jc: &str, s: &str) -> String {
    format!(r#"<w:p><w:pPr><w:jc w:val="{jc}"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="Arimo" w:hAnsi="Arimo"/><w:sz w:val="20"/></w:rPr><w:t xml:space="preserve">{s}</w:t></w:r></w:p>"#)
}

/// A cell `width` twips wide that stands by `direction`, with more `props`.
fn cell(width: i64, direction: &str, props: &str, content: &str) -> String {
    format!(r#"<w:tc><w:tcPr><w:tcW w:w="{width}" w:type="dxa"/>{props}<w:textDirection w:val="{direction}"/></w:tcPr>{content}</w:tc>"#)
}

fn row(height: &str, cells: &[String]) -> String {
    format!("<w:tr><w:trPr>{height}</w:trPr>{}</w:tr>", cells.concat())
}

/// A table of a fixed layout, its columns `widths` twips wide, with no margins.
fn table(widths: &[i64], rows: &[String]) -> String {
    let grid: String = widths.iter().map(|w| format!(r#"<w:gridCol w:w="{w}"/>"#)).collect();
    let borders: String = ["top", "left", "bottom", "right", "insideH", "insideV"].map(|side| format!(r#"<w:{side} w:val="single" w:sz="8" w:space="0" w:color="000000"/>"#)).concat();
    let margins: String = ["left", "right"].map(|side| format!(r#"<w:{side} w:w="0" w:type="dxa"/>"#)).concat();
    format!(r#"<w:tbl><w:tblPr><w:tblBorders>{borders}</w:tblBorders><w:tblLayout w:type="fixed"/><w:tblCellMar>{margins}</w:tblCellMar></w:tblPr><w:tblGrid>{grid}</w:tblGrid>{}</w:tbl><w:p/>"#, rows.concat())
}

const AT_LEAST_100PX: &str = r#"<w:trHeight w:val="1500"/>"#;

fn laid(body: &str) -> Viewer {
    let viewer = open(body, &[]);
    viewer.run_layout_native().expect("layout");
    viewer
}

fn rows(viewer: &Viewer) -> Vec<Vec<PagedTableRow>> {
    let pages = viewer.pages.borrow();
    pages.iter().map(|page| page.elements.iter().filter_map(|e| match e {
        PageElement::TableRow(row) => Some(row.clone()),
        PageElement::Line(_) => None,
    }).collect()).collect()
}

fn text_of(line: &PagedLine) -> String {
    line.segments.iter().flat_map(|s| &s.items).map(|i| i.text.as_str()).collect::<String>().trim().to_string()
}

fn is_in((x, y, w, h): Xywh, (ox, oy, ow, oh): Xywh) -> bool {
    x >= ox - 0.01 && y >= oy - 0.01 && x + w <= ox + ow + 0.01 && y + h <= oy + oh + 0.01
}

/// The boxes of the lines of the first cell of `row`, and the cell's.
fn cell_of(row: &PagedTableRow) -> (Vec<(String, Xywh)>, Xywh) {
    let cell = &row.cells[0];
    (cell.lines.iter().map(|l| (text_of(l), l.box_on_page())).collect(), (cell.x, row.y_top, cell.width_px, cell.height_px))
}

fn first_cell(viewer: &Viewer) -> (Vec<(String, Xywh)>, Xywh) {
    cell_of(&rows(viewer)[0][0])
}

/// How high the first row is where its first cell, 1,500 twips wide, holds
/// `content` that stands by `direction`.
fn row_height(height: &str, direction: &str, content: &str) -> f64 {
    let viewer = laid(&table(&[1500, 3000], &[row(height, &[cell(1500, direction, "", content), cell(3000, "lrTb", "", &text("beside"))])]));
    let height = rows(&viewer)[0][0].height_px;
    height
}

#[test]
fn the_lines_of_a_cell_run_down_or_up_it() {
    for (direction, angle) in [("tbRl", 90.0), ("rl", 90.0), ("btLr", -90.0), ("lr", -90.0), ("lrTb", 0.0)] {
        let viewer = open(&table(&[1500, 1500], &[row(AT_LEAST_100PX, &[cell(1500, direction, "", &(text("one") + &text("two"))), cell(1500, "lrTb", "", &text("beside"))])]), &[]);
        let texts = drawn_texts(&first_page(&viewer));
        let of = |s: &str| texts.iter().find(|(text, ..)| text == s).unwrap_or_else(|| panic!("{s} in {direction}: {texts:?}")).clone();
        let ((one, two), beside) = ((of("one"), of("two")), of("beside"));
        assert_eq!([one.2, two.2, beside.2], [angle, angle, 0.0], "{direction}");
        let (lines, cell) = first_cell(&viewer);
        assert!((100.0..102.0).contains(&cell.3), "{direction}: the least height of the row: {cell:?}");
        for (text, line) in &lines {
            assert!(is_in(*line, cell), "{direction}: {text} at {line:?} in {cell:?}");
        }
        // The first line is at the right of a text that goes down, at the left of one that goes up.
        match angle as i32 {
            90 => assert!(one.1 .0 > two.1 .0 && one.1 .1 < cell.1 + 2.0, "{one:?} {two:?}"),
            -90 => assert!(one.1 .0 < two.1 .0 && one.1 .1 > cell.1 + cell.3 - 2.0, "{one:?} {two:?}"),
            _ => assert!(one.1 .1 < two.1 .1),
        }
    }
}

#[test]
fn a_direction_comes_from_the_table_style_too() {
    let style = r#"<w:style w:type="table" w:styleId="Up"><w:tcPr><w:textDirection w:val="btLr"/></w:tcPr></w:style>"#;
    let body = format!(
        r#"<w:tbl><w:tblPr><w:tblStyle w:val="Up"/></w:tblPr><w:tblGrid><w:gridCol w:w="1500"/><w:gridCol w:w="1500"/></w:tblGrid>{}</w:tbl><w:p/>"#,
        row(AT_LEAST_100PX, &[format!("<w:tc>{}</w:tc>", text("up")), cell(1500, "lrTb", "", &text("across"))]),
    );
    let texts = drawn_texts(&first_page(&open(&body, &[("styles", style)])));
    let angles: Vec<(&str, f64)> = texts.iter().map(|(text, _, angle)| (text.as_str(), *angle)).collect();
    assert_eq!(angles, [("up", -90.0), ("across", 0.0)], "the cell's own direction wins");
}

#[test]
fn paragraphs_and_the_cell_align_in_the_turned_frame() {
    // The middle of the only line, as a share of the cell's width and height.
    let middle = |direction: &str, jc: &str, v_align: &str| {
        let content = aligned(jc, "word");
        let viewer = laid(&table(&[1500], &[row(AT_LEAST_100PX, &[cell(1500, direction, &format!(r#"<w:vAlign w:val="{v_align}"/>"#), &content)])]));
        let rows = rows(&viewer);
        let (row, cell) = (&rows[0][0], &rows[0][0].cells[0]);
        let line = &cell.lines[0];
        let item = &line.segments[0];
        let width: f64 = item.items.iter().map(|i| i.width).sum();
        let (x, y, w, h) = line.on_page((item.x_start, line.top(), width, line.line_height));
        let share = |at: f64| if at < 0.4 { -1 } else if at > 0.6 { 1 } else { 0 };
        (share((x + w / 2.0 - cell.x) / cell.width_px), share((y + h / 2.0 - row.y_top) / cell.height_px))
    };
    // The lines go up, the first at the left.
    assert_eq!(middle("btLr", "left", "top"), (-1, 1));
    assert_eq!(middle("btLr", "center", "center"), (0, 0));
    assert_eq!(middle("btLr", "right", "bottom"), (1, -1));
    // They go down, the first at the right.
    assert_eq!(middle("tbRl", "left", "top"), (1, -1));
    assert_eq!(middle("tbRl", "center", "center"), (0, 0));
    assert_eq!(middle("tbRl", "right", "bottom"), (-1, 1));
}

#[test]
fn a_row_is_as_high_as_its_turned_text_needs() {
    let across = row_height("", "lrTb", &text("a"));
    assert!(row_height("", "btLr", &text("a")) < across + 2.0, "one letter asks for no more than a line");
    let word = row_height("", "btLr", &text("Incomprehensibility"));
    assert!((100.0..160.0).contains(&word), "the longest word stays whole: {word}");
    assert!((row_height("", "btLr", &text("Incomprehensibility of it")) - word).abs() < 0.01, "and lines that fit the width ask for no more");
    // Far more than fits in 100 px across lines as long as a word.
    let long = "Incomprehensibility and more of it ".repeat(12);
    let high = row_height("", "btLr", &text(&long));
    assert!(high > word * 1.5, "{high}");
    let exact = row_height(r#"<w:trHeight w:val="600" w:hRule="exact"/>"#, "btLr", &text(&long));
    assert!((39.0..43.0).contains(&exact), "an exact height stays: {exact}");
    // A cell too narrow for a line gets as high as its text is long, and that is
    // one line.
    let viewer = laid(&table(&[150], &[row("", &[cell(150, "btLr", "", &text("three short words"))])]));
    let (lines, narrow) = first_cell(&viewer);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(narrow.2 < 12.0 && (80.0..130.0).contains(&narrow.3), "{narrow:?}");
    // All lines are in the cell.
    let viewer = laid(&table(&[1500], &[row("", &[cell(1500, "tbRl", "", &text(&long))])]));
    let (lines, cell) = first_cell(&viewer);
    assert!(lines.len() > 2, "{lines:?}");
    for (text, line) in &lines {
        assert!(is_in(*line, cell), "{text} at {line:?} in {cell:?}");
    }
}

#[test]
fn a_column_fitted_to_its_content_is_as_wide_as_the_turned_lines_are_deep() {
    let body = |direction: &str| {
        let cells = [cell(0, direction, "", &(text("a heading of some length") + &text("two"))).replace(r#"<w:tcW w:w="0" w:type="dxa"/>"#, ""), cell(0, "lrTb", "", &text("x")).replace(r#"<w:tcW w:w="0" w:type="dxa"/>"#, "")];
        format!(r#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/></w:tblPr><w:tblGrid><w:gridCol w:w="900"/><w:gridCol w:w="900"/></w:tblGrid>{}</w:tbl><w:p/>"#, row("", &cells))
    };
    let width = |direction: &str| first_cell(&laid(&body(direction))).1 .2;
    let (turned, across) = (width("btLr"), width("lrTb"));
    assert!(turned < 60.0 && across > 120.0, "turned {turned}, across {across}");
}

#[test]
fn a_turned_text_stands_in_all_the_rows_its_cell_is_merged_over() {
    let merge = |start: bool| if start { r#"<w:vMerge w:val="restart"/>"# } else { "<w:vMerge/>" };
    let body = |content: &str| {
        let rows: Vec<String> = (0..3).map(|r| row("", &[
            cell(600, "btLr", merge(r == 0), &if r == 0 { aligned("center", content) } else { text("") }),
            cell(3000, "lrTb", "", &(text("one") + &text("two"))),
        ])).collect();
        table(&[600, 3000], &rows)
    };
    let short = rows(&laid(&body("merged")));
    let (top, bottom) = (short[0][0].y_top, short[0][2].y_top + short[0][2].height_px);
    let (lines, _) = cell_of(&short[0][0]);
    let (_, y, _, h) = lines[0].1;
    assert!((y + h / 2.0 - (top + bottom) / 2.0).abs() < 2.0, "in the middle of all three: {lines:?} from {top} to {bottom}");
    // What the text needs more than the three rows have goes to the last.
    let long = rows(&laid(&body("Incomprehensibility-of-incomprehensibility")));
    let heights = |rows: &[Vec<PagedTableRow>]| rows[0].iter().map(|r| r.height_px).collect::<Vec<f64>>();
    let (a, b) = (heights(&short), heights(&long));
    assert!((a[0] - b[0]).abs() < 0.01 && (a[1] - b[1]).abs() < 0.01 && b[2] > a[2] + 10.0, "{a:?} {b:?}");
}

#[test]
fn a_page_does_not_cut_a_turned_text() {
    let long: String = (0..90).map(|i| text(&format!("line {i}"))).collect();
    let merge = |start: bool| if start { r#"<w:vMerge w:val="restart"/>"# } else { "<w:vMerge/>" };
    let split_row = table(&[600, 3000], &[row("", &[cell(600, "btLr", "", &text("whole")), cell(3000, "lrTb", "", &long)])]);
    let merged = table(&[600, 3000], &(0..90).map(|r| row("", &[
        cell(600, "btLr", merge(r == 0), &text(if r == 0 { "whole" } else { "" })),
        cell(3000, "lrTb", "", &text(&format!("line {r}"))),
    ])).collect::<Vec<_>>());
    for (what, body) in [("a row", split_row), ("merged rows", merged)] {
        let pages = rows(&laid(&body));
        assert!(pages.len() > 1, "{what}");
        let lines: Vec<(usize, Xywh)> = pages.iter().enumerate().flat_map(|(page, rows)| rows.iter().flat_map(move |r| r.cells[0].lines.iter().map(move |l| (page, l))))
            .filter(|(_, line)| text_of(line) == "whole").map(|(page, line)| (page, line.box_on_page())).collect();
        let [(page, (_, y, _, h))] = lines[..] else { panic!("{what}: once: {lines:?}") };
        let bottom = pages[page].iter().map(|r| r.y_top + r.height_px).fold(0.0, f64::max);
        assert_eq!(page, 0, "{what}");
        assert!((y + h - bottom).abs() < 3.0, "{what}: its start is at the foot of the part on that page: {} {bottom}", y + h);
    }
}

#[test]
fn a_table_in_a_turned_cell_turns_with_its_text() {
    let inner = format!(
        r#"<w:tbl><w:tblPr><w:tblBorders><w:top w:val="single" w:sz="24" w:color="FF0000"/></w:tblBorders><w:tblLayout w:type="fixed"/></w:tblPr><w:tblGrid><w:gridCol w:w="700"/><w:gridCol w:w="700"/></w:tblGrid><w:tr>{}{}</w:tr></w:tbl>"#,
        cell(700, "lrTb", r#"<w:shd w:val="clear" w:color="auto" w:fill="00FF00"/>"#, &text("in")),
        cell(700, "tbRl", "", &text("on")),
    );
    let viewer = laid(&table(&[2000], &[row(AT_LEAST_100PX, &[cell(2000, "btLr", "", &(inner + &text("after")))])]));
    let rows = rows(&viewer);
    let host = &rows[0][0];
    let (lines, cell) = cell_of(host);
    for (text, line) in &lines {
        assert!(is_in(*line, cell), "{text} at {line:?} in {cell:?}");
    }
    let nested = &host.cells[0].nested;
    let green = nested.iter().find(|r| r.cells[0].fill_color.is_some()).expect("the shaded cell");
    let shaded = (green.cells[0].x, green.y_top, green.cells[0].width_px, green.cells[0].height_px);
    let inside = lines.iter().find(|(text, _)| text == "in").expect("its text").1;
    assert!(is_in(inside, shaded), "{inside:?} in {shaded:?}");
    assert!((shaded.3 - 700.0 / 15.0).abs() < 0.1, "as high as its column is wide: {shaded:?}");
    let red = nested.iter().flat_map(|r| &r.cells).find(|c| c.border_left.as_ref().is_some_and(|b| b.color.contains("FF0000") || b.color.contains("ff0000")));
    assert!(red.is_some_and(|c| c.border_top.is_none()), "the top border is at the left of a text that goes up");
    // A quarter to the left and one to the right.
    let angle = |s: &str| drawn_texts(&first_page(&viewer)).into_iter().find(|(text, ..)| text == s).expect("drawn").2;
    assert_eq!((angle("in"), angle("on"), angle("after")), (-90.0, 0.0, -90.0));
}

#[test]
fn borders_and_shading_do_not_turn() {
    let shaded = r#"<w:shd w:val="clear" w:color="auto" w:fill="FFEE00"/>"#;
    let drawn = |direction: &str| {
        let body = table(&[1500, 1500], &[row(r#"<w:trHeight w:val="1500" w:hRule="exact"/>"#, &[cell(1500, direction, shaded, &text("one")), cell(1500, "lrTb", "", &text("beside"))])]);
        let cmds = first_page(&open(&body, &[]));
        cmds.into_iter().filter(|c| matches!(c, DrawCmd::FillRect { .. } | DrawCmd::FillOnPixels { .. } | DrawCmd::SetFillStyle(_))).collect::<Vec<_>>()
    };
    let across = drawn("lrTb");
    assert!(across.len() > 3);
    assert_eq!(drawn("tbRl"), across);
    assert_eq!(drawn("btLr"), across);
}

#[test]
fn east_asian_letters_stand_upright_where_the_direction_says_so() {
    let shown = |direction: &str| {
        let viewer = open(&table(&[1500], &[row(AT_LEAST_100PX, &[cell(1500, direction, "", &text("ab日本"))])]), &[]);
        let texts = drawn_texts(&first_page(&viewer));
        texts.into_iter().map(|(text, _, angle)| (text, angle)).collect::<Vec<_>>()
    };
    let one = |text: &str, angle: f64| (text.to_string(), angle);
    let all_turned = shown("tbRl");
    assert!(all_turned.iter().all(|(_, angle)| *angle == 90.0), "{all_turned:?}");
    assert_eq!(shown("tbRlV"), [one("ab", 90.0), one("日", 0.0), one("本", 0.0)]);
    assert_eq!(shown("tbLrV"), [one("ab", 90.0), one("日", 0.0), one("本", 0.0)]);
    assert_eq!(shown("lrTbV"), [one("ab", 0.0), one("日", -90.0), one("本", -90.0)]);
}

#[test]
fn the_lines_of_tb_lr_v_go_from_left_to_right() {
    let viewer = laid(&table(&[1500], &[row(AT_LEAST_100PX, &[cell(1500, "tbLrV", "", &(text("one") + &text("two")))])]));
    let (lines, cell) = first_cell(&viewer);
    assert!(lines[0].1 .0 < lines[1].1 .0, "{lines:?}");
    assert!((lines[0].1 .0 - cell.0) < 2.0, "from the left side of the cell: {lines:?} {cell:?}");
}

#[test]
fn a_shape_in_a_turned_line_stays_upright() {
    let shape = r#"<w:p><w:r><w:t>a</w:t></w:r><w:r><w:pict><v:rect xmlns:v="urn:schemas-microsoft-com:vml" style="width:45pt;height:15pt" fillcolor="red"/></w:pict></w:r><w:r><w:t>b</w:t></w:r></w:p>"#;
    for direction in ["btLr", "tbRl"] {
        let viewer = laid(&table(&[1500], &[row(AT_LEAST_100PX, &[cell(1500, direction, "", shape)])]));
        let rows = rows(&viewer);
        let line = &rows[0][0].cells[0].lines[0];
        let (item, frame, turn) = line.drawings().next().expect("the shape");
        assert_eq!((frame.2, frame.3), (60.0, 20.0), "{direction}");
        assert_eq!(turn.angle(), 0, "{direction}: it does not turn");
        assert_eq!(item.width, 20.0, "{direction}: and takes its height of the line");
        let line = line.box_on_page();
        assert!(is_in(frame, line), "{direction}: {frame:?} in {line:?}");
        let cmds = first_page(&viewer);
        let turns = cmds.iter().filter(|c| matches!(c, DrawCmd::Rotate { .. })).count();
        assert_eq!(turns, 2, "{direction}: the line's, and back for the shape");
    }
}

/// The middle of `rect`.
fn middle((x, y, w, h): Xywh) -> (f64, f64) {
    (x + w / 2.0, y + h / 2.0)
}

#[test]
fn a_point_a_selection_and_a_match_are_where_the_turned_letters_are() {
    for direction in ["tbRl", "btLr", "tbLrV"] {
        let link = r#"<w:p><w:hyperlink w:anchor="there"><w:r><w:t>link</w:t></w:r></w:hyperlink></w:p>"#;
        let viewer = laid(&table(&[1500, 1500], &[row(AT_LEAST_100PX, &[cell(1500, direction, "", &(text("alpha beta") + &text("gamma") + link)), cell(1500, "lrTb", "", &text("beside"))])]));
        let page = viewer.pages.borrow()[0].clone();
        let (_, cell) = first_cell(&viewer);
        let para = |s: &str| viewer.para_meta.borrow().iter().find(|m| m.logical_text.contains(s)).expect("captured").para_id;
        for (word, holder, at) in [("beta", "alpha beta", 6), ("gamma", "gamma", 0)] {
            let hits = viewer.collect_search_rects(0, &page, word, SearchOpts::default());
            let [found] = &hits[0].rects[..] else { panic!("{direction}: one place for {word}") };
            let found = (found.x, found.y, found.w, found.h);
            assert!(is_in(found, cell) && found.3 > found.2, "{direction}: {word} on end at {found:?} in {cell:?}");
            let pos = |byte: usize| TextPos::new(para(holder), byte as u32);
            let selected = selection_rects_impl(&page, pos(at), pos(at + word.len()));
            let [tint] = &selected[..] else { panic!("{direction}: one tint") };
            assert!([(tint.x, found.0), (tint.y, found.1), (tint.w, found.2), (tint.h, found.3)].iter().all(|(a, b)| (a - b).abs() < 0.01), "{direction}: {found:?}");
            // Its first letter is at the end where the lines start.
            let (x, _) = middle(found);
            let (first, last) = (found.1 + 1.0, found.1 + found.3 - 1.0);
            let (first, last) = if direction == "btLr" { (last, first) } else { (first, last) };
            assert_eq!(hit_test_impl(&page, x, first, &ANY_TEXT), Some(pos(at)), "{direction}: {word}");
            assert_eq!(hit_test_impl(&page, x, last, &ANY_TEXT), Some(pos(at + word.len())), "{direction}: {word}");
        }
        let links = page.link_rects();
        let [link] = &links[..] else { panic!("{direction}: one link") };
        assert!(link.h > link.w && is_in((link.x, link.y, link.w, link.h), cell), "{direction}");
    }
}

#[test]
fn a_document_of_many_turned_cells_in_one_another_stays_small() {
    // Each table is on its side in the cell of the one round it.
    let mut inner = text(&"deep words ".repeat(20));
    for depth in 0..14 {
        let direction = ["btLr", "tbRl", "tbLrV"][depth % 3];
        inner = format!(r#"<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="4000"/></w:tblGrid>{}</w:tbl><w:p/>"#, row("", &[cell(4000, direction, "", &(inner + &text("x")))]));
    }
    let started = processor_seconds();
    let viewer = laid(&inner);
    assert!(!viewer.pages.borrow().is_empty());
    let took = processor_seconds() - started;
    assert!(took < 20.0, "{took} s");
}

#[test]
fn a_turned_cell_of_no_width_or_no_height_or_no_end_is_laid_out() {
    let long = text(&"word ".repeat(20_000));
    for (width, height, content) in [
        (0, "", text("word")),
        (0, r#"<w:trHeight w:val="0" w:hRule="exact"/>"#, text("word")),
        (1500, r#"<w:trHeight w:val="31680"/>"#, text("word")),
        (300, "", long.clone()),
        (1500, r#"<w:trHeight w:val="1" w:hRule="exact"/>"#, long.clone()),
        (1500, "", text("") + &text("")),
        (1500, "", text(&"x".repeat(20_000))),
    ] {
        for direction in ["btLr", "tbRlV"] {
            let viewer = laid(&table(&[width, 1500], &[row(height, &[cell(width, direction, "", &content), cell(1500, "lrTb", "", &text("beside"))])]));
            let pages = rows(&viewer);
            assert!(pages.len() < 40, "{width} {height}: {} pages", pages.len());
            for line in pages.iter().flatten().flat_map(|r| &r.cells).flat_map(|c| &c.lines) {
                let (x, y, w, h) = line.box_on_page();
                assert!([x, y, w, h].iter().all(|v| v.is_finite()), "{width} {height}");
            }
        }
    }
}

/// A DrawingML text box `w` by `h` px in a line of its own, with the attributes
/// `body` of its `bodyPr`, no inner margins and `content`.
fn text_box(w: u32, h: u32, wsp: &str, body: &str, content: &str) -> String {
    let emu = |px: u32| px * 9525;
    format!(
        r#"<w:p><w:r><w:drawing><wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="1" name="b"/><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" {wsp}><wps:cNvSpPr/><wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr><wps:txbx><w:txbxContent>{content}</w:txbxContent></wps:txbx><wps:bodyPr lIns="0" tIns="0" rIns="0" bIns="0" {body}/></wps:wsp></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#,
        cx = emu(w), cy = emu(h),
    )
}

/// A VML text box, 150 by 75 pt unless `shape` says more, with `textbox` in the
/// style of its text.
fn vml_box(shape: &str, textbox: &str, content: &str) -> String {
    format!(r#"<w:p><w:r><w:pict><v:rect xmlns:v="urn:schemas-microsoft-com:vml" style="width:150pt;height:75pt;{shape}"><v:textbox style="{textbox}" inset="0,0,0,0"><w:txbxContent>{content}</w:txbxContent></v:textbox></v:rect></w:pict></w:r></w:p>"#)
}

/// The frame of the first drawing of the first page.
fn first_box(viewer: &Viewer) -> Xywh {
    let pages = viewer.pages.borrow();
    let frame = pages[0].elements.iter().find_map(|e| match e {
        PageElement::Line(line) => line.drawings().next().map(|(_, frame, _)| frame),
        PageElement::TableRow(_) => None,
    });
    frame.expect("a box")
}

/// Where a text stands: at which side of `frame` its first line is, and the way
/// it runs.
fn stands(viewer: &Viewer, s: &str) -> (&'static str, f64) {
    let (x, y, w, h) = first_box(viewer);
    let texts = drawn_texts(&first_page(viewer));
    let (_, at, angle) = texts.iter().find(|(text, ..)| text == s).unwrap_or_else(|| panic!("{s}: {texts:?}")).clone();
    let near = |a: f64, b: f64| (a - b).abs() < 20.0;
    let side = match (near(at.0, x), near(at.0, x + w), near(at.1, y), near(at.1, y + h)) {
        (true, _, true, _) => "top left",
        (_, true, true, _) => "top right",
        (true, _, _, true) => "bottom left",
        _ => "elsewhere",
    };
    (side, angle)
}

#[test]
fn the_text_of_a_box_runs_as_its_properties_say() {
    let content = text("one") + &text("two");
    for (body, wanted) in [
        ("", ("top left", 0.0)),
        (r#"vert="horz""#, ("top left", 0.0)),
        (r#"vert="vert""#, ("top right", 90.0)),
        (r#"vert="eaVert""#, ("top right", 90.0)),
        (r#"vert="vert270""#, ("bottom left", -90.0)),
        (r#"vert="vert270" upright="1""#, ("bottom left", -90.0)),
        (r#"vert="mongolianVert""#, ("top left", 90.0)),
        (r#"vert="wordArtVertRtl""#, ("top right", 90.0)),
    ] {
        assert_eq!(stands(&laid(&text_box(200, 100, "", body, &content)), "one"), wanted, "{body}");
    }
    for (style, wanted) in [
        ("", ("top left", 0.0)),
        ("layout-flow:vertical", ("top right", 90.0)),
        ("layout-flow:vertical-ideographic", ("top right", 90.0)),
        ("layout-flow:vertical;mso-layout-flow-alt:bottom-to-top", ("bottom left", -90.0)),
        ("mso-layout-flow-alt:bottom-to-top", ("bottom left", -90.0)),
        ("layout-flow:horizontal-ideographic", ("top left", 0.0)),
    ] {
        assert_eq!(stands(&laid(&vml_box("", style, &content)), "one"), wanted, "{style}");
    }
}

#[test]
fn letters_of_a_box_stand_upright_where_it_says_so() {
    let shown = |wsp: &str, body: &str| {
        let texts = drawn_texts(&first_page(&laid(&text_box(200, 100, wsp, body, &text("ab日本")))));
        texts.into_iter().map(|(text, _, angle)| format!("{text}{angle}")).collect::<Vec<_>>()
    };
    assert_eq!(shown("", r#"vert="eaVert""#), ["ab90", "日0", "本0"]);
    assert_eq!(shown("", r#"vert="mongolianVert""#), ["ab90", "日0", "本0"]);
    // Whatever `vert` says, the text flows as `tbV` does.
    assert_eq!(shown(r#"normalEastAsianFlow="1""#, r#"vert="vert""#), ["ab0", "日-90", "本-90"]);
}

#[test]
fn turned_text_in_a_box_wraps_at_its_height_and_aligns_across_its_width() {
    let long = "words that need more than a line ".repeat(4);
    let viewer = laid(&text_box(200, 100, "", r#"vert="vert""#, &text(&long)));
    let frame = first_box(&viewer);
    let texts = drawn_texts(&first_page(&viewer));
    assert!(texts.len() > 4, "{texts:?}");
    assert!(texts.iter().all(|(_, (x, y), _)| is_in((*x, *y, 0.0, 0.0), frame)), "{texts:?} in {frame:?}");
    // `anchor` goes across the lines: `b` is the left of a text that goes down.
    let across = |anchor: &str| {
        let viewer = laid(&text_box(200, 100, "", &format!(r#"vert="vert" anchor="{anchor}""#), &text("one")));
        let at = drawn_texts(&first_page(&viewer)).into_iter().find(|(text, ..)| text == "one").expect("drawn").1;
        at.0 - first_box(&viewer).0
    };
    let (top, middle, bottom) = (across("t"), across("ctr"), across("b"));
    assert!(top > 180.0 && (90.0..110.0).contains(&middle) && bottom < 20.0, "{top} {middle} {bottom}");
}

#[test]
fn the_margins_of_a_box_stay_on_their_sides() {
    let viewer = laid(&text_box(200, 100, "", r#"vert="vert270""#, &text("one")).replace(r#"lIns="0""#, r#"lIns="381000""#).replace(r#"bIns="0""#, r#"bIns="190500""#));
    let (x, y, _, h) = first_box(&viewer);
    let (_, at, _) = drawn_texts(&first_page(&viewer)).into_iter().find(|(text, ..)| text == "one").expect("drawn");
    assert!((y + h - at.1 - 20.0).abs() < 0.01, "the lines start 20 px above the foot: {at:?}");
    assert!((50.0..60.0).contains(&(at.0 - x)), "the first baseline is an ascent from 40 px in: {at:?}");
}

#[test]
fn a_box_on_its_end_with_vertical_text_shows_it_as_it_says() {
    for turn in ["rotation:-90", "rotation:270"] {
        let viewer = laid(&vml_box(turn, "layout-flow:vertical;mso-layout-flow-alt:bottom-to-top", &text("one")));
        let texts = drawn_texts(&first_page(&viewer));
        assert_eq!(texts[0].2, -90.0, "{turn}: not on its head: {texts:?}");
    }
}

#[test]
fn a_table_and_a_shape_in_a_box_stand_with_its_text() {
    let shape = r#"<w:p><w:r><w:pict><v:rect xmlns:v="urn:schemas-microsoft-com:vml" style="width:45pt;height:15pt" fillcolor="red"/></w:pict></w:r></w:p>"#;
    let inner = table(&[700, 700], &[row("", &[
        cell(700, "lrTb", r#"<w:shd w:val="clear" w:color="auto" w:fill="00FF00"/>"#, &text("in")), cell(700, "tbRl", "", &text("on")),
    ])]);
    let viewer = laid(&text_box(200, 150, "", r#"vert="vert""#, &(inner + shape + &text("after"))));
    let frame = first_box(&viewer);
    let pages = viewer.pages.borrow();
    let PageElement::Line(line) = &pages[0].elements[0] else { panic!("the line of the box") };
    let story = line.segments[0].items[0].text_box.as_ref().expect("its text");
    let host = &story.rows[0].cells[0];
    assert_eq!((host.width_px, host.height_px), (200.0, 150.0), "one cell holds the table");
    let green = host.nested.iter().find(|r| r.cells[0].fill_color.is_some()).expect("the shaded cell");
    assert!((green.height_px - 700.0 / 15.0).abs() < 0.1, "as high as its column is wide");
    let (item, held, turn) = story.lines.iter().flat_map(|l| l.drawings()).next().expect("the shape");
    assert_eq!((held.2, held.3, turn.angle(), item.width), (60.0, 20.0, 0, 20.0));
    drop(pages);
    let angle = |s: &str| drawn_texts(&first_page(&viewer)).into_iter().find(|(text, ..)| text == s).unwrap_or_else(|| panic!("{s}"));
    assert_eq!((angle("in").2, angle("on").2, angle("after").2), (90.0, 180.0, 90.0));
    for s in ["in", "on", "after"] {
        let (x, y) = angle(s).1;
        assert!(is_in((x, y, 0.0, 0.0), frame), "{s} at {x} {y} in {frame:?}");
    }
}

#[test]
fn a_match_and_a_link_in_a_box_are_where_its_letters_are() {
    let link = r#"<w:p><w:hyperlink w:anchor="there"><w:r><w:t>link</w:t></w:r></w:hyperlink></w:p>"#;
    for body in [r#"vert="vert""#, r#"vert="vert270""#] {
        let viewer = laid(&text_box(200, 100, "", body, &(text("alpha beta") + link)));
        let frame = first_box(&viewer);
        let page = viewer.pages.borrow()[0].clone();
        let hits = viewer.collect_search_rects(0, &page, "beta", SearchOpts::default());
        let [found] = &hits[0].rects[..] else { panic!("one place") };
        let links = page.link_rects();
        let [link] = &links[..] else { panic!("one link") };
        for (what, rect) in [("the match", (found.x, found.y, found.w, found.h)), ("the link", (link.x, link.y, link.w, link.h))] {
            assert!(rect.3 > rect.2 && is_in(rect, frame), "{body}: {what} at {rect:?} in {frame:?}");
        }
        let at = drawn_texts(&first_page(&viewer)).into_iter().find(|(text, ..)| text.contains("beta")).expect("drawn").1;
        assert!((found.x..found.x + found.w).contains(&at.0), "{body}: its baseline {at:?} is in {:?}", (found.x, found.w));
    }
}

#[test]
fn a_story_goes_on_from_one_box_with_vertical_text_to_the_next() {
    let long = "words of a story in two boxes ".repeat(8);
    let content = |n: u32| if n == 0 { format!(r#"<wps:txbx id="1"><w:txbxContent>{}</w:txbxContent></wps:txbx>"#, text(&long)) } else { r#"<wps:linkedTxbx id="1" seq="1"/>"#.to_string() };
    let boxes: String = (0..2).map(|n| {
        text_box(60, 100, "", r#"vert="vert""#, "@").replace(r#"<wps:txbx><w:txbxContent>@</w:txbxContent></wps:txbx>"#, &content(n))
    }).collect();
    let texts = drawn_texts(&first_page(&laid(&boxes)));
    assert!(texts.iter().all(|(_, _, angle)| *angle == 90.0), "{texts:?}");
    let highest = texts.iter().map(|(_, (_, y), _)| *y).fold(f64::INFINITY, f64::min);
    assert!(texts.iter().any(|(_, (_, y), _)| *y > highest + 99.0), "both boxes have some: {texts:?}");
}

#[test]
fn a_box_of_no_size_with_vertical_text_is_laid_out() {
    let long = text(&"word ".repeat(2_000));
    for (w, h) in [(0, 0), (0, 100), (200, 0), (30_000, 1)] {
        for body in [r#"vert="vert""#, r#"vert="mongolianVert" anchor="ctr""#, r#"vert="vert270" lIns="9525000" tIns="9525000""#] {
            let viewer = laid(&text_box(w, h, "", body, &(long.clone() + &text_box(5, 5, "", body, &long))));
            first_page(&viewer);
        }
    }
}
