//! The borders of cells (§18.8.4) in the line styles of §18.18.3, on the grid and on
//! paper, at any zoom and wherever the sheet is scrolled to.

use std::collections::HashMap;

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::sml::{grid, render, SmlRenderer};

use super::calibri_font_cache;
use super::look_tests::open;
use super::seam_tests::{color_of, filled, painted, pixel, GRIDLINE, PAPER};

const RED: &str = "#FF0000";
const BLUE: &str = "#0000FF";

/// One side of a border, such as `("left", "thin", RED)`.
type Side<'a> = (&'a str, &'a str, &'a str);

/// The record of a border. Its sides stand in the order of the standard.
fn border(sides: &[Side], attributes: &str) -> String {
    let side = |(name, style, color): &Side| format!(r#"<{name} style="{style}"><color rgb="FF{}"/></{name}>"#, &color[1..]);
    format!("<border {attributes}>{}</border>", sides.iter().map(side).collect::<String>())
}

fn boxed<'a>(style: &'a str, color: &'a str) -> [Side<'a>; 4] {
    ["left", "right", "top", "bottom"].map(|name| (name, style, color))
}

/// A sheet whose format n has border n of `borders`, with `xml` for what it holds.
/// Rows are 19.2 pixels high.
fn sheet(borders: &[String], xml: &str) -> SmlRenderer {
    let formats: String = (0..borders.len()).map(|n| format!(r#"<xf borderId="{}"/>"#, n + 1)).collect();
    let styles = format!(
        r#"<fonts><font><sz val="11"/><name val="Calibri"/></font></fonts><borders><border/>{}</borders><cellXfs><xf/>{formats}</cellXfs>"#,
        borders.concat()
    );
    open(&styles, &format!(r#"<sheetFormatPr defaultRowHeight="14.4"/>{xml}"#))
}

/// The cells `(row, column, format)` of a sheet, in its order.
fn cells(list: &[(u32, u32, usize)]) -> String {
    let rows: String = list
        .chunk_by(|a, b| a.0 == b.0)
        .map(|row| {
            let cell = |&(r, c, s): &(u32, u32, usize)| format!(r#"<c r="{}{r}" s="{s}"/>"#, grid::col_letters(c));
            format!(r#"<row r="{}">{}</row>"#, row[0].0, row.iter().map(cell).collect::<String>())
        })
        .collect();
    format!("<sheetData>{rows}</sheetData>")
}

/// The device pixels round a corner of the grid, counted in cells: `#` for a border,
/// `+` for a gridline.
fn around(r: &SmlRenderer, scale: f64, corner: (f64, f64), before: i32, after: i32) -> Vec<String> {
    let (boxes, (x, y)) = (painted(r, scale, (0.0, 0.0)), pixel(r, scale, (0.0, 0.0), corner));
    let look = |dx: i32, dy: i32| match color_of(&boxes, (x + f64::from(dx), y + f64::from(dy))) {
        PAPER => '.',
        GRIDLINE => '+',
        _ => '#',
    };
    (-before..=after).map(|dy| (-before..=after).map(|dx| look(dx, dy)).collect()).collect()
}

/// The pictures of the styles in the standard, where the dashes begin anywhere. No
/// gridline shows between them.
#[test]
fn a_style_has_the_dashes_of_its_picture() {
    let looks = [
        ("hair", 1, "#."),
        ("dotted", 1, "##.."),
        ("dashed", 1, "###."),
        ("dashDot", 1, "#########...###..."),
        ("dashDotDot", 1, "#########...###...###..."),
        ("mediumDashed", 2, "#########..."),
        ("mediumDashDot", 2, "#########...###..."),
        ("mediumDashDotDot", 2, "#########...###...###..."),
        ("slantDashDot", 2, "##########..####.."),
        ("thin", 1, "#"),
        ("medium", 2, "#"),
        ("thick", 3, "#"),
    ];
    for (style, wide, dashes) in looks {
        let r = sheet(&[border(&[("top", style, BLUE)], "")], &cells(&[(2, 1, 1), (2, 2, 1), (2, 3, 1)]));
        let boxes = painted(&r, 1.0, (0.0, 0.0));
        let (x, y) = pixel(&r, 1.0, (0.0, 0.0), (0.0, 1.0));
        let line = |dy: i32| -> String {
            (0..180).map(|dx| match color_of(&boxes, (x + f64::from(dx), y + f64::from(dy))) { BLUE => '#', PAPER => '.', _ => '+' }).collect()
        };
        // The first pixel is the line beside the row numbers.
        assert_eq!(line(0)[1..], dashes.repeat(180)[1..180], "{style}");
        let lines = (-3..=3).filter(|&dy| line(dy) == line(0)).count();
        assert_eq!(lines, wide, "{style}");
    }
}

/// The answers of Excel for Mac to two cells that ask for different lines at the edge
/// between them. The same is inferred for one cell above the other.
#[test]
fn the_heavier_line_shows_and_of_two_alike_the_later_one() {
    let asked = [
        (Some("thin"), Some("thick"), BLUE, 3),
        (Some("thick"), Some("thin"), RED, 3),
        (Some("double"), Some("medium"), RED, 2),
        (Some("thin"), Some("thin"), BLUE, 1),
        (None, Some("thick"), BLUE, 3),
        (Some("medium"), None, RED, 2),
        (Some("hair"), Some("dotted"), BLUE, 1),
    ];
    for (one, other, color, wide) in asked {
        for (names, at, place) in [(["right", "left"], (2, 3), (2.0, 1.5)), (["bottom", "top"], (3, 2), (1.5, 2.0))] {
            let side = |n: usize, style: Option<&str>, color| border(&style.map(|style| (names[n], style, color)).into_iter().collect::<Vec<_>>(), "");
            let r = sheet(&[side(0, one, RED), side(1, other, BLUE)], &cells(&[(2, 2, 1), (at.0, at.1, 2)]));
            let boxes = painted(&r, 1.0, (0.0, 0.0));
            let (x, y) = pixel(&r, 1.0, (0.0, 0.0), place);
            let across = (-3..=3).map(|d| if at.0 == 2 { (x + f64::from(d), y) } else { (x, y + f64::from(d)) });
            let shown: Vec<_> = across.map(|at| color_of(&boxes, at)).filter(|color| [RED, BLUE].contains(color)).collect();
            let shown = shown.iter().filter(|_| shown[0] == color).count();
            // Of a dotted line there is a dash or a gap here.
            assert!(shown == wide || one == Some("hair"), "{one:?} and {other:?} at {names:?}");
        }
    }
}

/// The picture of the style in §18.18.3: a box in a box.
#[test]
fn a_double_box_is_closed_twice() {
    let r = sheet(&[border(&boxed("double", BLUE), "")], &cells(&[(2, 2, 1)]));
    assert_eq!(around(&r, 1.0, (1.0, 1.0), 2, 3), ["..+...", ".#####", "+#....", ".#.###", ".#.#..", ".#.#.."], "left and top");
    assert_eq!(around(&r, 1.0, (2.0, 2.0), 3, 2), ["..#.#.", "..#.#.", "###.#.", "....#+", "#####.", "...+.."], "right and bottom");
    for scale in [1.25, 1.5, 2.0] {
        let boxes = painted(&r, scale, (0.0, 0.0));
        let (x, y) = pixel(&r, scale, (0.0, 0.0), (1.0, 1.5));
        let across: Vec<_> = (-6..=6).map(|dx| color_of(&boxes, (x + f64::from(dx), y)) == BLUE).collect();
        let parts: Vec<_> = across.chunk_by(|a, b| a == b).map(|part| part[0]).collect();
        assert_eq!(parts, [false, true, false, true, false], "two lines at {scale}");
    }
}

/// Lines of other styles stop at a double one, or go on to its outer line where both
/// end.
#[test]
fn a_thin_line_meets_a_double_one() {
    let foot = border(&[("bottom", "double", BLUE), ("right", "thin", RED)], "");
    let r = sheet(&[foot], &cells(&[(2, 1, 1), (2, 2, 1)]));
    assert_eq!(around(&r, 1.0, (1.0, 2.0), 2, 2), ["..#..", "#####", ".....", "#####", "..+.."], "it passes");
    assert_eq!(around(&r, 1.0, (2.0, 2.0), 2, 2), ["..#..", "###..", "..#++", "###..", "..+.."], "it ends");
}

/// Two lines that end at a corner, and one that ends at another that goes on.
#[test]
fn corners_of_any_two_widths_have_no_notch() {
    let styles = ["thin", "medium", "thick"];
    let sides = [("left", "top"), ("right", "top"), ("left", "bottom"), ("right", "bottom")];
    let mut borders = Vec::new();
    let mut corners = Vec::new();
    for (down, across) in styles.iter().flat_map(|a| styles.iter().map(move |b| (*a, *b))) {
        for (side, end) in sides {
            let row = 2 + 2 * (corners.len() / 6) as u32;
            let col = 2 + 3 * (corners.len() % 6) as u32;
            corners.push((format!("{down} and {across} at {side} {end}"), row, col, side, end));
            borders.push(border(&[(side, down, BLUE), (end, across, BLUE)], ""));
            borders.push(border(&[(end, across, BLUE)], ""));
        }
    }
    let ends: Vec<_> = corners.iter().enumerate().map(|(n, c)| (c.1, c.2, 1 + 2 * n)).collect();
    // The neighbour at the side has the line across too.
    let passes = corners.iter().enumerate().flat_map(|(n, c)| {
        let next = if c.3 == "left" { c.2 - 1 } else { c.2 + 1 };
        let mut both = [(c.1, c.2, 1 + 2 * n), (c.1, next, 2 + 2 * n)];
        both.sort_unstable();
        both
    });
    for (list, goes_on) in [(ends.clone(), false), (passes.collect(), true)] {
        let r = sheet(&borders, &cells(&list));
        for scale in [1.0, 1.1, 1.25, 1.5, 2.0, 2.5] {
            let boxes = painted(&r, scale, (0.0, 0.0));
            for (name, row, col, side, end) in &corners {
                let (left, top) = (*side == "left", *end == "top");
                let (x, y) = pixel(&r, scale, (0.0, 0.0), (f64::from(col - u32::from(left)), f64::from(row - u32::from(top))));
                let shown = |dx: i32, dy: i32| color_of(&boxes, (x + f64::from(dx), y + f64::from(dy))) == BLUE;
                // How each line looks away from the corner, across itself.
                let (far_x, far_y) = (if left { 12 } else { -12 }, if top { 8 } else { -8 });
                for (dx, dy) in (-8..=8).flat_map(|dx| (-6..=6).map(move |dy| (dx, dy))) {
                    let inside = shown(dx, far_y) && shown(far_x, dy);
                    assert!(!inside || shown(dx, dy), "{name} at {scale}, goes on: {goes_on}, {dx} {dy}");
                }
            }
        }
    }
}

/// The dashes belong to the sheet, not to the window, and so does the line that wins
/// at the rim of it.
#[test]
fn dashes_stand_still_while_the_sheet_scrolls() {
    let list: Vec<_> = (1..=40).flat_map(|row| (1..=30).map(move |col| (row, col, 1 + (row + col) as usize % 3))).collect();
    let borders = [border(&boxed("dashDotDot", BLUE), ""), border(&boxed("mediumDashed", RED), ""), border(&boxed("double", BLUE), "")];
    let r = sheet(&borders, &cells(&list));
    for (scale, scroll) in [(1.0, (61.0, 19.2 * 5.0 - 1.0)), (1.25, (120.0, 80.0)), (2.0, (33.5, 100.5)), (0.5, (62.0, 38.0))] {
        let (by_x, by_y): (f64, f64) = (scroll.0 * scale, scroll.1 * scale);
        assert_eq!((by_x.fract(), by_y.fract()), (0.0, 0.0), "whole pixels");
        let (x, y) = pixel(&r, scale, scroll, (scroll.0 / 61.0, scroll.1 / 19.2));
        // What shows in 150 by 60 pixels.
        let seen = |scroll: (f64, f64), (x, y): (f64, f64)| {
            let mut boxes = painted(&r, scale, scroll);
            boxes.retain(|(_, [x0, y0, x1, y1])| *x1 > x && *x0 < x + 150.0 && *y1 > y && *y0 < y + 60.0);
            let places = (0..150).flat_map(|dx| (0..60).map(move |dy| (x + f64::from(dx), y + f64::from(dy))));
            places.map(|at| color_of(&boxes, at).to_string()).collect::<Vec<_>>()
        };
        let (still, moved) = (seen((0.0, 0.0), (x + 3.0 + by_x, y + 3.0 + by_y)), seen(scroll, (x + 3.0, y + 3.0)));
        assert!(still.iter().any(|color| [RED, BLUE].contains(&&**color)) && still == moved, "at {scale} from {scroll:?}");
    }
}

fn grid_of(r: &SmlRenderer) -> Vec<DrawCmd> {
    grid_at(r, 1.0)
}

fn grid_at(r: &SmlRenderer, zoom: f64) -> Vec<DrawCmd> {
    let list = RecordingPainter::new();
    r.paint_grid_into(&list, 0, 0.0, 0.0, 1200.0, 600.0, zoom, &calibri_font_cache(), &Default::default(), None, None, None).expect("grid");
    list.take()
}

fn lines_of(cmds: &[DrawCmd]) -> usize {
    cmds.iter().filter(|cmd| matches!(cmd, DrawCmd::DashOnPixels { .. })).count()
}

/// Nothing is drawn for each cell of it, nor for those that do not show.
#[test]
fn one_stroke_goes_along_a_line_however_long_it_is() {
    let dashed = border(&[("bottom", "dashed", BLUE)], "");
    let row = |row: u32| (1..=16_384).map(move |col| (row, col, 1));
    let written = sheet(&[dashed.clone()], &cells(&row(1).chain(row(2)).collect::<Vec<_>>()));
    assert_eq!(lines_of(&grid_of(&written)), 2);
    let as_a_whole = sheet(&[dashed], r#"<cols><col min="1" max="3" width="9" style="1"/></cols><sheetData><row r="7" s="1" customFormat="1"/></sheetData>"#);
    let rows = lines_of(&grid_of(&as_a_whole));
    assert!((29..=33).contains(&rows), "one in each row that shows: {rows}");
}

#[test]
fn a_hidden_column_leaves_one_edge_between_the_others() {
    let borders = [border(&[("right", "thin", RED)], ""), border(&boxed("thick", BLUE), ""), border(&[("left", "medium", RED)], "")];
    let hidden = r#"<cols><col min="3" max="3" width="9" hidden="1"/></cols>"#;
    let r = sheet(&borders, &(hidden.to_string() + &cells(&[(2, 2, 1), (2, 3, 2), (2, 4, 3)])));
    let boxes = painted(&r, 1.0, (0.0, 0.0));
    let (x, y) = pixel(&r, 1.0, (0.0, 0.0), (2.0, 1.5));
    let shown: Vec<_> = (-2..=2).map(|dx| color_of(&boxes, (x + f64::from(dx), y))).collect();
    assert_eq!(shown, [PAPER, RED, RED, PAPER, PAPER], "the medium one of D2");
}

/// Seen in Excel for Mac for a text that runs to the right over the thin border of its
/// own cell. The rest follows the gridlines, which end there too.
#[test]
fn no_border_goes_down_through_a_text_that_crosses_it() {
    // Box beside box from A to G. The text in D2 is as long as two cells and a part of
    // a third, the one in D3 has room.
    let row = |r: u32, words: &str| {
        let cell = |c| if c == 'D' { format!(r#"<c r="D{r}" s="1" t="str"><v>{words}</v></c>"#) } else { format!(r#"<c r="{c}{r}" s="1"/>"#) };
        format!(r#"<row r="{r}">{}</row>"#, ('A'..='G').map(cell).collect::<String>())
    };
    let rows = row(2, "a text of over two cells") + &row(3, "short");
    for style in ["thin", "medium", "dashed", "double"] {
        for (side, crossed) in [("left", [4, 5]), ("right", [2, 3]), ("center", [3, 4])] {
            let styles = format!(
                r#"<fonts><font><sz val="11"/><name val="Calibri"/></font></fonts><borders><border/>{}</borders><cellXfs><xf/><xf borderId="1"><alignment horizontal="{side}"/></xf></cellXfs>"#,
                border(&boxed(style, BLUE), "")
            );
            let r = open(&styles, &format!(r#"<sheetFormatPr defaultRowHeight="14.4"/><sheetData>{rows}</sheetData>"#));
            let boxes = painted(&r, 1.0, (0.0, 0.0));
            // Whether there is blue in the 25 pixels round a place.
            let line = |place: (f64, f64)| {
                let (x, y) = pixel(&r, 1.0, (0.0, 0.0), place);
                (0..25).any(|i| color_of(&boxes, (x + f64::from(i / 5 - 2), y + f64::from(i % 5 - 2))) == BLUE)
            };
            for column in 1..=7 {
                let at = f64::from(column);
                assert_eq!(line((at, 1.5)), !crossed.contains(&column), "{style} {side}: line {column} of the long text");
                assert!(line((at, 2.5)), "{style} {side}: line {column} of the short text");
                assert!(column == 7 || line((at + 0.5, 1.0)) && line((at + 0.5, 2.0)), "{style} {side}: above and below {column}");
            }
        }
    }
}

/// The lines that go neither down nor across, as `(from, to)`.
fn slants(cmds: &[DrawCmd]) -> Vec<((f64, f64), (f64, f64))> {
    let ends = cmds.windows(2).filter_map(|two| match two {
        [DrawCmd::MoveTo { x, y }, DrawCmd::LineTo { x: x1, y: y1 }] if x != x1 && y != y1 => Some(((*x, *y), (*x1, *y1))),
        _ => None,
    });
    ends.collect()
}

#[test]
fn diagonals_go_from_corner_to_corner_of_a_cell_or_a_region() {
    let line: [Side; 1] = [("diagonal", "thin", BLUE)];
    let borders = [r#"diagonalUp="1""#, r#"diagonalDown="1""#, r#"diagonalUp="1" diagonalDown="1""#, ""].map(|which| border(&line, which));
    let merged = r#"<mergeCells><mergeCell ref="B4:D6"/></mergeCells>"#;
    let r = sheet(&borders, &(cells(&[(1, 1, 1), (1, 2, 2), (1, 4, 4), (4, 2, 3)]) + merged));
    let corner = (grid::row_gutter_width_for_max_row(6), grid::COL_GUTTER_H);
    let paper = RecordingPainter::new();
    let fc = calibri_font_cache();
    render::paint_sheet_page(&paper, &r.paginate_all(&fc)[0], 0.0, 0.0, 816.0, 1056.0, &fc, &HashMap::new(), &Default::default(), None).expect("paper");
    for cmds in [grid_of(&r), paper.take()] {
        let round = |v: f64| (v * 10.0).round() / 10.0;
        let shown: Vec<_> = slants(&cmds).iter().map(|(a, b)| [a.0 - corner.0, a.1 - corner.1, b.0 - corner.0, b.1 - corner.1].map(round)).collect();
        let expected = [[0.0, 19.2, 61.0, 0.0], [61.0, 0.0, 122.0, 19.2], [61.0, 115.2, 244.0, 57.6], [61.0, 57.6, 244.0, 115.2]];
        assert_eq!(shown, expected, "none in D1, which names no direction");
    }
}

/// A region can be as long as the sheet, and a column can have diagonals in each cell.
#[test]
fn a_view_draws_only_the_diagonals_that_show() {
    let dashed = [border(&[("diagonal", "hair", BLUE)], r#"diagonalDown="1""#)];
    let r = sheet(&dashed, &(cells(&[(1, 1, 1)]) + r#"<mergeCells><mergeCell ref="A1:C1048576"/></mergeCells>"#));
    let [((_, from), (_, to))] = slants(&grid_of(&r))[..] else { panic!("one line") };
    assert!(from >= 0.0 && to - from < 40_000.0, "from {from} to {to}");
    let columns = sheet(&dashed, r#"<cols><col min="1" max="2" width="9" style="1"/></cols><sheetData/>"#);
    let shown = slants(&grid_of(&columns)).len();
    assert!((60..=66).contains(&shown), "two in each row: {shown}");
    // Cells without one do not count to the most that are drawn.
    let borders = [dashed[0].clone(), border(&boxed("thin", BLUE), "")];
    let boxes = sheet(&borders, &(r#"<cols><col min="1" max="190" width="9" style="2"/></cols>"#.to_string() + &cells(&[(250, 3, 1)])));
    assert_eq!(slants(&grid_at(&boxes, 0.1)).len(), 1);
}

#[test]
fn paper_has_the_lines_of_the_grid() {
    let borders = ["mediumDashDot", "double", "thick", "hair"].map(|style| border(&boxed(style, BLUE), ""));
    let r = sheet(&borders, &(cells(&[(1, 1, 1), (1, 2, 2), (2, 1, 3), (2, 2, 4), (4, 1, 2), (4, 2, 2)]) + r#"<mergeCells><mergeCell ref="A4:B5"/></mergeCells>"#));
    let fc = calibri_font_cache();
    let paper = RecordingPainter::new();
    render::paint_sheet_page(&paper, &r.paginate_all(&fc)[0], 0.0, 0.0, 816.0, 1056.0, &fc, &HashMap::new(), &Default::default(), None).expect("paper");
    let (on_grid, on_paper) = (filled(grid_of(&r), 1.0), filled(paper.take(), 1.0));
    let corner = (grid::row_gutter_width_for_max_row(5) + 1.0, grid::COL_GUTTER_H + 1.0);
    for at in (0..120).flat_map(|dx| (0..94).map(move |dy| (corner.0 + f64::from(dx), corner.1 + f64::from(dy)))) {
        assert_eq!(color_of(&on_grid, at), color_of(&on_paper, at), "{at:?}");
    }
}
