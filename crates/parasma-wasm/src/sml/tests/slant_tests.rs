//! Cells that stand slanted with their text (§18.8.1 `@textRotation`, §18.8.4), on the grid
//! and on paper.

use std::collections::HashMap;

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::engine::paint::on_pixels;
use crate::sml::{grid, render, SmlRenderer};

use super::calibri_font_cache;
use super::look_tests::{open, painted};
use super::pane_tests::paint_ops;
use super::seam_tests::{GRIDLINE, PAPER};
use super::table_tests;
use super::turn_tests::{number, seen, text, COLUMN, FONTS, LINE};

const YELLOW: &str = "#FFFF00";
const GREEN: &str = "#00FF00";
const BLUE: &str = "#0000FF";
const RED: &str = "#FF0000";
/// Where the second row begins, below the line of the headings.
const TOP: f64 = 20.0;
/// How high it is, with 67.5 points. So far a cell at 45 degrees leans.
const HIGH: f64 = 90.0;

/// What a view shows, each place counted from the corner of a cell.
struct Shown {
    cmds: Vec<DrawCmd>,
    corner: (f64, f64),
}

impl Shown {
    /// The colour of a point, where no letter is.
    fn at(&self, x: f64, y: f64) -> String {
        let (x, y) = (x + self.corner.0, y + self.corner.1);
        type Path = Vec<Vec<(f64, f64)>>;
        // A point is in a shape if a ray from it crosses its outline an odd number of times.
        let within = |path: &Path| {
            let sides = path.iter().flat_map(|shape| shape.iter().zip(shape.iter().cycle().skip(1)));
            let crossed = sides.filter(|((x0, y0), (x1, y1))| (*y0 > y) != (*y1 > y) && x < (x1 - x0) * (y - y0) / (y1 - y0) + x0);
            crossed.count() % 2 == 1
        };
        let on_line = |path: &Path, width: f64| {
            path.iter().any(|line| {
                let ((x0, y0), (x1, y1)) = (line[0], line[1]);
                let len = (x1 - x0).hypot(y1 - y0);
                let (along, across) = (((x - x0) * (x1 - x0) + (y - y0) * (y1 - y0)) / len, ((x - x0) * (y1 - y0) - (y - y0) * (x1 - x0)) / len);
                (0.0..=len).contains(&along) && across.abs() <= width / 2.0
            })
        };
        let in_box = |(left, top, w, h): (f64, f64, f64, f64)| (left..left + w).contains(&x) && (top..top + h).contains(&y);
        let (mut path, mut open, mut saved): (Path, bool, Vec<bool>) = (Vec::new(), true, Vec::new());
        let (mut fill, mut stroke, mut width) = (String::new(), String::new(), 1.0);
        let mut color = PAPER.to_string();
        for cmd in &self.cmds {
            match cmd {
                DrawCmd::Save => saved.push(open),
                DrawCmd::Restore => open = saved.pop().expect("a state"),
                DrawCmd::BeginPath => path.clear(),
                DrawCmd::MoveTo { x, y } => path.push(vec![(*x, *y)]),
                DrawCmd::LineTo { x, y } => path.last_mut().expect("a start").push((*x, *y)),
                DrawCmd::Rect { x, y, w, h } => path.push(vec![(*x, *y), (x + w, *y), (x + w, y + h), (*x, y + h)]),
                DrawCmd::Clip => open &= within(&path),
                DrawCmd::SetFillStyle(style) => fill.clone_from(style),
                DrawCmd::SetStrokeStyle(style) => stroke.clone_from(style),
                DrawCmd::SetLineWidth(w) => width = *w,
                DrawCmd::Fill if open && within(&path) => color.clone_from(&fill),
                DrawCmd::Stroke if open && on_line(&path, width) => color = format!("{stroke} in dashes"),
                &DrawCmd::FillOnPixels { x0, y0, x1, y1, width, ends } if open && in_box(on_pixels(None, x0, y0, x1, y1, width, ends)) => {
                    color.clone_from(&fill);
                }
                &DrawCmd::DashOnPixels { x0, y0, x1, y1, width, .. } if open && in_box(on_pixels(None, x0, y0, x1, y1, width, 1.0)) => {
                    color = format!("{stroke} in dashes");
                }
                _ => {}
            }
        }
        color
    }

    /// The colours of the points along a row of pixels, each once until the next one.
    fn along(&self, y: f64, from: f64, to: f64) -> Vec<String> {
        let mut colors: Vec<String> = (0..((to - from) * 4.0) as usize).map(|n| self.at(from + n as f64 / 4.0, y)).collect();
        colors.dedup();
        colors
    }
}

/// The first sheet on the grid and its first page on paper, from the second row on.
fn views(r: &SmlRenderer) -> [Shown; 2] {
    let (views, (left, top)) = painted(r, &calibri_font_cache());
    views.map(|cmds| Shown { cmds, corner: (left, top + TOP) })
}

fn line(sides: &str, style: &str, rgb: &str) -> String {
    let of = |side| format!(r#"<{side} style="{style}"><color rgb="FF{}"/></{side}>"#, &rgb[1..]);
    sides.split_whitespace().map(of).collect()
}

const SIDES: &str = "left right top bottom";

/// A sheet with `rows`, and `rest` after them. A format has the number of its turn, its fill (0
/// for none, 1 yellow, 2 green) and its border, one of `borders` from 1 on.
fn sheet(borders: &[String], formats: &[(&str, usize, usize)], rows: &str, rest: &str) -> SmlRenderer {
    let borders: String = borders.iter().map(|sides| format!(r#"<border diagonalUp="1" diagonalDown="1">{sides}</border>"#)).collect();
    let xfs = formats.iter().map(|(turn, fill, border)| {
        let fill = if *fill == 0 { 0 } else { fill + 1 };
        format!(r#"<xf numFmtId="0" fontId="0" fillId="{fill}" borderId="{border}"><alignment textRotation="{turn}"/></xf>"#)
    });
    let solid = |rgb: &str| format!(r#"<fill><patternFill patternType="solid"><fgColor rgb="FF{}"/></patternFill></fill>"#, &rgb[1..]);
    let styles = format!(
        r#"{FONTS}<fills><fill/><fill/>{}{}</fills><borders><border/>{borders}</borders><cellXfs><xf/>{}</cellXfs><dxfs><dxf><border>{}</border></dxf><dxf><fill><patternFill><bgColor rgb="FF00FF00"/></patternFill></fill></dxf></dxfs>"#,
        solid(YELLOW), solid(GREEN), xfs.collect::<String>(), line(SIDES, "thin", RED)
    );
    open(&styles, &format!("<sheetData>{rows}</sheetData>{rest}"))
}

/// The second row, and a first one with A1 and H1, so that a page begins and ends as the grid does.
fn high(cells: &str) -> String {
    format!(r#"<row r="1">{}</row><row r="2" ht="67.5" customHeight="1">{cells}</row>"#, empty("A1", 0) + r#"<c r="H1"><f>1</f></c>"#)
}

fn empty(at: &str, format: usize) -> String {
    format!(r#"<c r="{at}" s="{format}"/>"#)
}

/// Seen in Excel for Mac: the left and the right line go up from the foot of the cell by the
/// angle of the text, the upper line goes from the end of the one to that of the other, and the
/// fill is between them.
#[test]
fn a_cell_with_a_border_slants_with_its_text() {
    let blue = [line(SIDES, "thin", BLUE)];
    // D1 leans to the right at 45, and to the left at 135. At 60 it goes less far.
    for (turn, run) in [("45", 1.0), ("135", -1.0), ("60", 1.0 / 3.0_f64.sqrt())] {
        for view in views(&sheet(&blue, &[(turn, 1, 1)], &high(&empty("D2", 1)), "")) {
            let left = 3.0 * COLUMN;
            for y in [10.5, 45.5, 80.5] {
                let x = left + 0.5 + (HIGH + 0.5 - y) * run;
                let around = view.along(y, x - 5.0, x + COLUMN + 5.0);
                assert_eq!(around, [PAPER, BLUE, YELLOW, BLUE, PAPER], "{turn} at {y}");
                assert!(view.at(x, y) == BLUE && view.at(x + COLUMN, y) == BLUE, "{turn} at {y}");
            }
            let lean = HIGH * run;
            assert_eq!([left + lean + 3.0, left + lean + COLUMN - 3.0].map(|x| view.at(x, 0.5)), [BLUE; 2], "{turn}: the upper line moves along");
            assert_eq!([left + 3.0, left + COLUMN - 3.0].map(|x| view.at(x, HIGH + 0.5)), [BLUE; 2], "the foot stays");
            let bare = if run > 0.0 { left + 3.0 } else { left + COLUMN - 3.0 };
            assert_eq!((view.at(bare, 0.5), view.at(bare, 3.5)), (GRIDLINE.into(), PAPER.into()), "nothing is left where it stood");
        }
    }
}

/// Seen in Excel for Mac: no gridlines are under a slanted cell. Those beside it stay.
#[test]
fn a_slanted_cell_has_no_gridlines_under_it() {
    for view in views(&sheet(&[line("left right", "thin", BLUE)], &[("45", 0, 1)], &high(&(empty("B2", 1) + &empty("F2", 0))), "")) {
        let at = |rail: f64, y: f64| view.at(rail * COLUMN + 0.5, y);
        assert_eq!([at(1.0, 45.5), at(2.0, 10.5), at(3.0, 60.5)], [GRIDLINE; 3], "outside of its lines");
        assert_eq!([at(2.0, 60.5), at(3.0, 10.5)], [PAPER; 2], "between them");
        assert_eq!([0.5, HIGH + 0.5].map(|y| view.at(2.9 * COLUMN, y)), [GRIDLINE; 2], "above it and at its foot");
    }
}

/// Declared: the fill of a slanted cell covers that of a cell that it leans over. Without one
/// that shows in it.
#[test]
fn a_slanted_cell_leans_over_a_filled_one() {
    let blue = [line(SIDES, "thin", BLUE)];
    for (fill, inside) in [(1, YELLOW), (0, GREEN)] {
        let cells = empty("C2", 1) + &empty("D2", 2);
        for view in views(&sheet(&blue, &[("45", fill, 1), ("0", 2, 0)], &high(&cells), "")) {
            // C2 is over the left part of D2 there.
            let (foot, y) = (2.0 * COLUMN, 45.5);
            let line = foot + COLUMN + HIGH + 0.5 - y;
            assert_eq!([line - 5.0, line, line + 5.0].map(|x| view.at(x, y)), [inside, BLUE, GREEN]);
        }
    }
}

/// Seen in Excel for Mac: a slanted text with a fill alone has an upright cell, and so has a
/// text that is not slanted with a border. Declared: one line at a side of the cell is enough,
/// and it has to be in the format that the file gives the cell.
#[test]
fn a_slanted_text_and_a_line_at_a_side_make_a_cell_slant() {
    let mut borders: Vec<String> = SIDES.split(' ').map(|side| line(side, "thin", BLUE)).collect();
    borders.push(line("diagonal", "thin", BLUE));
    let ruled = r#"<conditionalFormatting sqref="B2"><cfRule type="expression" dxfId="0" priority="1"><formula>TRUE</formula></cfRule></conditionalFormatting>"#;
    let leans = |turn: &str, border: usize, beside: usize, rest: &str| {
        let mut borders = borders.clone();
        borders.push(borders.concat());
        let r = sheet(&borders, &[(turn, 1, border), ("0", 0, 6)], &high(&(empty("A2", beside) + &empty("B2", 1))), rest);
        let [on_grid, on_paper] = views(&r).map(|view| [view.at(COLUMN + 5.0, 30.5), view.at(COLUMN + HIGH, 6.5)].map(|color| color == YELLOW));
        assert_eq!(on_grid, on_paper);
        assert_ne!(on_grid[0], on_grid[1], "it is at one of the two places");
        on_grid[1]
    };
    assert_eq!([1, 2, 3, 4].map(|side| leans("45", side, 0, "")), [true; 4], "each side");
    assert!(!leans("45", 0, 0, ""), "a fill alone");
    assert!(!leans("45", 5, 0, ""), "a diagonal alone");
    assert!(!leans("45", 0, 2, ""), "the lines of the cell beside it");
    assert!(!leans("45", 0, 0, ruled), "the lines of a rule");
    assert_eq!(["0", "90", "180", "255"].map(|turn| leans(turn, 6, 0, "")), [false; 4], "no slanted text");
}

/// Declared: a cell that slants takes what a rule and the style of a table give it with it. A
/// table alone slants none.
#[test]
fn a_rule_and_a_table_go_with_the_cell() {
    let ruled = r#"<conditionalFormatting sqref="B2"><cfRule type="expression" dxfId="1" priority="1"><formula>TRUE</formula></cfRule><cfRule type="expression" dxfId="0" priority="2"><formula>TRUE</formula></cfRule></conditionalFormatting>"#;
    for view in views(&sheet(&[line("left", "thin", BLUE)], &[("45", 1, 1)], &high(&empty("B2", 1)), ruled)) {
        assert_eq!(view.along(45.5, COLUMN + 40.0, 2.0 * COLUMN + 50.0), [PAPER, RED, GREEN, RED, PAPER]);
    }
    let table = table_tests::table(r#"ref="A2:C3" headerRowCount="1""#, r#"name="TableStyleMedium2" showRowStripes="1""#);
    let r = table_tests::open(&format!("<sheetData>{}</sheetData>", high(&empty("A2", 0))), &[&table]);
    for view in views(&r) {
        assert_eq!(view.at(3.0, 3.5), view.at(COLUMN + 3.0, 80.5), "an upright heading");
    }
}

/// Declared: the line between two cells that slant alike is one, the heavier of the two or that
/// of the right cell. A cell that is upright or slants otherwise has its own beside it.
#[test]
fn slanted_cells_next_to_each_other_share_a_line() {
    let borders = [line(SIDES, "thin", BLUE), line(SIDES, "thin", RED), line(SIDES, "thick", GREEN)];
    let formats = [("45", 1, 1), ("45", 1, 2), ("45", 1, 3), ("0", 0, 1), ("60", 1, 1)];
    let cells: String = [("A2", 1), ("B2", 2), ("C2", 1), ("D2", 3), ("E2", 1), ("H2", 4), ("I2", 1), ("K2", 5)].iter().map(|(at, format)| empty(at, *format)).collect();
    for view in views(&sheet(&borders, &formats, &high(&cells), "")) {
        let colors = view.along(45.5, 40.0, 5.0 * COLUMN + 60.0);
        assert_eq!(colors, [PAPER, BLUE, YELLOW, RED, YELLOW, BLUE, YELLOW, GREEN, YELLOW, GREEN, YELLOW, BLUE, PAPER]);
        let width = |at: f64, color: &str| (-100..100).filter(|n| view.at(at + f64::from(*n) / 20.0, 45.5) == color).count() as f64 / 20.0;
        let (thin, thick) = (width(46.0, BLUE), width(3.0 * COLUMN + 46.0, GREEN));
        assert!((thin - 2_f64.sqrt()).abs() < 0.11 && (thick - 3.0 * 2_f64.sqrt()).abs() < 0.11, "one pixel and three across it: {thin} {thick}");
        // H1 is upright, and I1 begins at its foot.
        assert_eq!([8.0 * COLUMN + 0.5, 8.0 * COLUMN + 46.0].map(|x| view.at(x, 45.5)), [BLUE; 2]);
        assert_eq!(view.at(8.0 * COLUMN + 20.0, 45.5), PAPER, "between them");
    }
}

/// The two lines of a double border and the dashes of others slant as well.
#[test]
fn a_slanted_line_keeps_its_style() {
    let borders = [line(SIDES, "double", BLUE), line(SIDES, "mediumDashed", RED), line("left right", "hair", RED)];
    let cells = empty("B2", 1) + &empty("E2", 2) + &empty("H2", 3);
    for view in views(&sheet(&borders, &[("45", 1, 1), ("45", 1, 2), ("45", 1, 3)], &high(&cells), "")) {
        let around = |column: f64| view.along(45.5, column * COLUMN + 40.0, column * COLUMN + 52.0);
        assert_eq!(around(1.0), [PAPER, BLUE, PAPER, YELLOW, BLUE, YELLOW], "the fill begins in the middle of the two");
        assert_eq!(around(4.0), [PAPER, "#FF0000 in dashes", YELLOW]);
        assert_eq!(around(7.0), [PAPER, "#FF0000 in dashes", YELLOW]);
        assert_eq!([-0.5, 0.5, 1.5].map(|y| view.at(COLUMN + HIGH + 30.0, y)), [BLUE, YELLOW, BLUE], "the upper line");
    }
}

/// Declared: the upper line lies over the line that the cells above have there, unless theirs is
/// heavier. That at the foot is settled as it is between upright cells.
#[test]
fn the_level_lines_are_settled_with_the_cells_above_and_below() {
    let borders = [line(SIDES, "thin", BLUE), line("bottom", "thin", RED), line("bottom", "thick", RED), line("top", "thin", RED)];
    let above: String = ["B1", "C1", "D1", "E1"].map(|at| empty(at, if at < "D1" { 2 } else { 3 })).concat();
    let cells = empty("A2", 1) + &empty("B2", 1) + &empty("C2", 1);
    let rows = format!(r#"<row r="1">{above}</row><row r="2" ht="67.5" customHeight="1">{cells}</row><row r="3">{}</row>"#, empty("B3", 4));
    for view in views(&sheet(&borders, &[("45", 1, 1), ("0", 0, 2), ("0", 0, 3), ("0", 0, 4)], &rows, "")) {
        let at = |column: f64| view.at(column * COLUMN, 0.5);
        // Those of A2 to C2 go from the middle of column B to that of E.
        assert_eq!([1.2, 1.8, 2.8, 3.2, 4.2].map(at), [RED, BLUE, BLUE, RED, RED]);
        assert_eq!([0.5, 1.5, 2.5].map(|column| view.at(column * COLUMN, HIGH + 0.5)), [BLUE, RED, BLUE], "of two alike that of the lower cell");
    }
}

/// Seen in Excel for Mac at 45 degrees up: the text moves along so that it stands between the
/// lines, and by itself it is at the right. Declared: at the side of the cell that the letters
/// stand on it keeps the margin of a level text.
#[test]
fn a_text_stands_between_the_slanted_lines() {
    let blue = line(SIDES, "thin", BLUE);
    let at = |turn: u32, across: &str, down: &str| {
        let across = if across.is_empty() { String::new() } else { format!(r#"horizontal="{across}""#) };
        let styles = format!(r#"{FONTS}<borders><border/><border>{blue}</border></borders><cellXfs><xf/><xf borderId="1"><alignment textRotation="{turn}" {across} vertical="{down}"/></xf></cellXfs>"#);
        let r = open(&styles, &format!("<sheetData>{}</sheetData>", high(&text("D2", 1, "one"))));
        let [on_grid, on_paper] = seen(&r).map(|lines| lines[0].around);
        assert!((on_grid.0 - on_paper.0).abs() < 1e-6 && (on_grid.1 - on_paper.1).abs() < 1e-6);
        // Where its left corner and its right one are, from the left side of the cell and from the
        // right one there.
        let (x, y, w, h) = (on_grid.0, on_grid.1 - TOP, on_grid.2, on_grid.3);
        let turned = LINE * f64::from(if turn > 90 { turn - 90 } else { turn }).to_radians().cos();
        let run = if turn > 90 { -1.0 } else { 1.0 };
        let (left, right) = if turn > 90 { (y + turned, y + h - turned) } else { (y + h - turned, y + turned) };
        let side = |y: f64| 3.0 * COLUMN + (HIGH - y) * run;
        (x - side(left), side(right) + COLUMN - (x + w))
    };
    let near = |(a, b): (f64, f64), (c, d): (f64, f64)| (a - c).abs() < 0.02 && (b - d).abs() < 0.02;
    let free = COLUMN - LINE * 2_f64.sqrt() - 3.0;
    for down in ["top", "center", "bottom"] {
        // The letters of one that reads upwards stand on the right line, and else on the left one.
        for (turn, [left, center, right]) in [(45, [(0.0, free + 3.0), (free / 2.0, free / 2.0 + 3.0), (free, 3.0)]), (135, [(3.0, free), (free / 2.0 + 3.0, free / 2.0), (free + 3.0, 0.0)])] {
            for (across, want) in [("left", left), ("center", center), ("right", right), ("", if turn == 45 { right } else { left })] {
                assert!(near(at(turn, across, down), want), "{turn} {across} {down}: {:?} {want:?}", at(turn, across, down));
            }
        }
    }
}

/// The part of a slanted cell that is in the window shows where its foot is not, written or in a
/// row that has the format.
#[test]
fn a_slanted_cell_shows_where_its_foot_does_not() {
    let blue = [line(SIDES, "thin", BLUE)];
    let written = high(&(empty("C2", 1) + &text("Z2", 0, "z")));
    let whole = format!(r#"<row r="2" ht="67.5" customHeight="1" s="1" customFormat="1">{}</row>"#, text("Z2", 0, "z"));
    for (rows, all) in [(written, false), (whole, true)] {
        let r = sheet(&blue, &[("45", 1, 1)], &rows, "");
        let corner = (grid::row_gutter_width_for_max_row(2), grid::COL_GUTTER_H + TOP);
        // The window begins 20 pixels after the foot of C1 and ends before that of F1.
        let scroll = 3.0 * COLUMN + 20.0;
        let view = Shown { cmds: paint_ops(&r, &calibri_font_cache(), scroll, 0.0, 100.0, 300.0, None), corner };
        let at = |x: f64, y: f64| view.at(x - scroll, y);
        assert_eq!(at(3.0 * COLUMN + 46.0, 45.5), BLUE, "its right line");
        assert_eq!(at(3.0 * COLUMN + 30.0, 45.5), YELLOW, "its fill");
        assert_eq!(at(3.0 * COLUMN + 60.0, 45.5), if all { YELLOW } else { PAPER }, "the cell after it");
    }
}

/// Declared: on paper a cell goes on past the last column, and is cut at the first one.
#[test]
fn a_slanted_cell_leaves_the_last_column_and_not_the_first() {
    let blue = [line(SIDES, "thin", BLUE)];
    let [_, right] = views(&sheet(&blue, &[("45", 1, 1)], &high(&empty("B2", 1)), ""));
    assert_eq!((right.at(3.0 * COLUMN, 10.5), right.at(2.0 * COLUMN + HIGH - 3.0, 0.5)), (YELLOW.into(), BLUE.into()));
    // The text of the last column shows as far.
    let last = |border: usize| {
        let r = sheet(&blue, &[("45", 1, border)], &format!(r#"<row r="1" ht="67.5" customHeight="1">{}</row>"#, text("A1", 1, "a long text")), "");
        let [_, on_paper] = seen(&r).map(|lines| lines[0].cut);
        on_paper.0 + on_paper.2
    };
    assert!(last(1) > COLUMN + HIGH && last(0) > COLUMN + HIGH, "{} {}", last(1), last(0));
    let [_, left] = views(&sheet(&blue, &[("135", 1, 1)], &high(&empty("A2", 1)), ""));
    assert_eq!(left.at(3.0, 45.5), YELLOW);
    let heading = left.at(-5.0, 85.5);
    assert!(heading != YELLOW && (10..80).all(|y| left.at(-5.0, f64::from(y) + 0.5) == heading), "the headings of the rows stay");
}

/// A merged region slants as a whole. Declared: over two pages each part does by itself, from its
/// own foot.
#[test]
fn a_merged_region_slants_as_one_cell() {
    let blue = [line(SIDES, "thin", BLUE)];
    let cells = |row: u32| format!(r#"<row r="{row}" ht="300" customHeight="1"><c r="A{row}"/>{}</row>"#, empty(&format!("B{row}"), 1) + &empty(&format!("C{row}"), 1));
    let r = sheet(&blue, &[("60", 1, 1)], &[1, 2, 3].map(cells).concat(), r#"<mergeCells count="1"><mergeCell ref="B1:C3"/></mergeCells>"#);
    let fc = calibri_font_cache();
    let pages = r.paginate_all(&fc);
    assert_eq!(pages.len(), 2, "two rows and one");
    let (run, wide) = (1.0 / 3.0_f64.sqrt(), 2.0 * COLUMN);
    let corner = grid::gutter_dims(&pages[0]);
    // The grid scrolled down to the last row.
    let on_grid = Shown { cmds: paint_ops(&r, &fc, 0.0, 700.0, 1200.0, 600.0, None), corner: (corner.0, corner.1 - 700.0) };
    let on_paper = |number: usize| {
        let rec = RecordingPainter::new();
        render::paint_sheet_page(&rec, &pages[number], 0.0, 0.0, 816.0, 1056.0, &fc, &HashMap::new(), &Default::default(), None).expect("paper");
        Shown { cmds: rec.take(), corner }
    };
    for (view, foot, name) in [(on_grid, 1200.0, "the grid"), (on_paper(0), 800.0, "the first page"), (on_paper(1), 400.0, "the second page")] {
        for up in [390.5, 200.5] {
            let left = COLUMN + 0.5 + (up + 0.5) * run;
            assert_eq!(view.along(foot - up, left - 5.0, left + wide + 5.0), [PAPER, BLUE, YELLOW, BLUE, PAPER], "{name}, {up} pixels up");
        }
    }
}

/// Declared: the diagonals of a slanted cell go from corner to corner of it.
#[test]
fn the_diagonals_of_a_slanted_cell_meet_its_corners() {
    let borders = [line(SIDES, "thin", BLUE) + &line("diagonal", "thick", RED)];
    let r = sheet(&borders, &[("45", 1, 1)], &high(&empty("B2", 1)), "");
    for view in views(&r) {
        for (part, up, down) in [(0.1, 0.1, 0.9), (0.5, 0.5, 0.5), (0.9, 0.9, 0.1)] {
            // So much of the way from the foot to the upper line.
            let (y, left) = (HIGH * (1.0 - part), COLUMN + HIGH * part);
            let color = [up, down].map(|along: f64| view.at(left + COLUMN * along, y));
            assert!(color.iter().all(|color| color.starts_with(RED)), "{part}: {color:?}");
        }
    }
}

fn goes_far(cmds: &[DrawCmd]) -> bool {
    cmds.iter().any(|cmd| matches!(cmd, DrawCmd::LineTo { x, y } | DrawCmd::MoveTo { x, y } if x.abs().max(y.abs()) > 100_000.0))
}

/// Almost level cells in the highest rows go a long way. What is drawn of them is bounded, and
/// stands in numbers that a canvas can tell.
#[test]
fn what_is_drawn_of_almost_level_cells_is_bounded() {
    let borders = [line(SIDES, "hair", BLUE)];
    let rows: String = (1..=3).map(|row| format!(r#"<row r="{row}" ht="409.5" customHeight="1" s="1" customFormat="1">{}</row>"#, text(&format!("XFD{row}"), 0, "z"))).collect();
    for turn in ["1", "91"] {
        let r = sheet(&borders, &[(turn, 1, 1)], &rows, "");
        let cmds = paint_ops(&r, &calibri_font_cache(), 400_000.0, 300.0, 1600.0, 1000.0, None);
        assert!((1_000..200_000).contains(&cmds.len()), "{turn}: {}", cmds.len());
        assert!(!goes_far(&cmds), "{turn}");
        let dashed: f64 = cmds.windows(3).filter_map(|cmds| match cmds {
            [DrawCmd::MoveTo { x: x0, .. }, DrawCmd::LineTo { x: x1, .. }, DrawCmd::Stroke] => Some((x1 - x0).abs()),
            _ => None,
        }).sum();
        assert!(dashed > 1_000.0 && dashed <= 1_000_000.0, "{turn}: {dashed}");
    }
    // A region whose foot is 10,000 pixels below the window and whose upper line 30,000 above it.
    let cells = empty("A1", 1) + &text("XFD1", 0, "z");
    let r = sheet(&[line(SIDES, "thin", BLUE)], &[("1", 1, 1)], &format!(r#"<row r="1">{cells}</row>"#), r#"<mergeCells><mergeCell ref="A1:B2000"/></mergeCells>"#);
    let cmds = paint_ops(&r, &calibri_font_cache(), 572_000.0, 30_000.0, 1600.0, 1000.0, None);
    assert!(cmds.iter().any(|cmd| matches!(cmd, DrawCmd::SetFillStyle(color) if color == YELLOW)) && !goes_far(&cmds));
}

/// A number and an empty cell slant as a text does: the format says it.
#[test]
fn what_a_cell_holds_does_not_matter() {
    let r = sheet(&[line(SIDES, "thin", BLUE)], &[("45", 1, 1)], &high(&(number("A2", 1, "5") + &empty("C2", 1) + &text("E2", 1, "a"))), "");
    for view in views(&r) {
        assert_eq!([0.0, 2.0, 4.0].map(|column| view.at(column * COLUMN + 46.0, 45.5)), [BLUE; 3]);
    }
}
