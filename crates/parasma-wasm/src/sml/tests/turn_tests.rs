//! Text that stands turned in its cell (§18.8.1 `@textRotation`), on the grid and on
//! paper.

use crate::engine::displaylist::{transform_at_each_cmd, DrawCmd};
use crate::engine::fonts::{font_metrics, FaceCache};
use crate::engine::numfmt::MAX_CELL_CHARS;
use crate::engine::transform::{Mat, Xywh};
use crate::sml::render::FULL_TEXT;
use crate::sml::wrap::{lines, Ends, Ruler};
use crate::sml::SmlRenderer;

use super::calibri_font_cache;
use super::look_tests::{drawn, open, painted};
use super::pane_tests::paint_ops;

/// The width of a column that the file gives none.
pub(super) const COLUMN: f64 = 61.0;
/// A line of the test font at 11 points.
pub(super) const LINE: f64 = 16.865;

/// A sheet with `cells` in its first row, which has `height` in points, or none of its own.
/// Each of `formats` is one, from 1 on: a font from `FONTS` and an alignment.
fn sheet(formats: &[(usize, &str)], height: Option<f64>, cells: &str, rest: &str) -> SmlRenderer {
    let xfs = formats.iter().map(|(font, a)| format!(r#"<xf numFmtId="4" fontId="{font}"><alignment {a}/></xf>"#));
    let styles = format!("{FONTS}<cellXfs><xf/>{}</cellXfs>", xfs.collect::<String>());
    let height = height.map_or(String::new(), |ht| format!(r#"ht="{ht}" customHeight="1""#));
    open(&styles, &format!(r#"<sheetData><row r="1" {height}>{cells}</row></sheetData>{rest}"#))
}

pub(super) const FONTS: &str = r#"<fonts><font><sz val="11"/><name val="Calibri"/></font><font><u/><sz val="11"/><name val="Calibri"/></font><font><strike/><sz val="11"/><name val="Calibri"/></font><font><vertAlign val="superscript"/><sz val="11"/><name val="Calibri"/></font><font><u val="singleAccounting"/><sz val="11"/><name val="Calibri"/></font></fonts>"#;

pub(super) fn text(at: &str, format: usize, text: &str) -> String {
    format!(r#"<c r="{at}" s="{format}" t="inlineStr"><is><t xml:space="preserve">{text}</t></is></c>"#)
}

pub(super) fn number(at: &str, format: usize, value: &str) -> String {
    format!(r#"<c r="{at}" s="{format}"><v>{value}</v></c>"#)
}

fn width(text: &str) -> f64 {
    let (fc, faces) = (calibri_font_cache(), FaceCache::new());
    let ruler = Ruler { font: fc.resolve("Calibri", 400, false), font_pt: 11.0, faces: &faces, scale: 1.0, foot: 0.0 };
    lines(text, Ends::Never, &ruler)[0].advance
}

/// A line of text on a page.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Seen {
    text: String,
    /// Of its font, in points.
    size: f64,
    /// By how many degrees it reads upwards.
    up: f64,
    /// The upright box around it, from the corner of the first cell.
    pub(super) around: Xywh,
    /// What it is cut at, from the same corner.
    pub(super) cut: Xywh,
}

/// The lines of text that a sheet draws, on the grid and on its first page.
pub(super) fn seen(r: &SmlRenderer) -> [Vec<Seen>; 2] {
    let fc = calibri_font_cache();
    let metrics = font_metrics(fc.resolve("Calibri", 400, false).expect("the font"), 11.0);
    let (above, below) = (metrics.line_gap + metrics.ascent, metrics.descent);
    let (views, corner) = painted(r, &fc);
    let from_corner = |(x, y, w, h): Xywh| (x - corner.0, y - corner.1, w, h);
    views.map(|cmds| {
        let (mut rect, mut cuts, mut out) = ((0.0, 0.0, 0.0, 0.0), vec![(0.0, 0.0, 0.0, 0.0)], Vec::new());
        let mut size = 0.0;
        for (cmd, [a, b, c, d, e, f]) in transform_at_each_cmd(&cmds) {
            match cmd {
                DrawCmd::Save => cuts.push(*cuts.last().expect("a state")),
                DrawCmd::Restore => drop(cuts.pop()),
                DrawCmd::Rect { x, y, w, h } => rect = (*x, *y, *w, *h),
                DrawCmd::Clip => *cuts.last_mut().expect("a state") = rect,
                DrawCmd::SetFont(font) => {
                    let points = font.split("pt ").next().and_then(|font| font.rsplit(' ').next());
                    size = points.and_then(|points| points.parse().ok()).unwrap_or(0.0);
                }
                // Left of the corner and above it are the headings, which are level.
                DrawCmd::FillText { text, x, y } if b != 0.0 || *x > corner.0 && *y > corner.1 => {
                    let around = Mat { a, b, c, d, e, f }.bounds((*x, y - above, width(text), above + below));
                    let up = (-b).atan2(a).to_degrees();
                    out.push(Seen { text: text.clone(), size, up, around: from_corner(around), cut: from_corner(cuts[cuts.len() - 1]) });
                }
                _ => {}
            }
        }
        out
    })
}

fn near(a: Xywh, b: Xywh) -> bool {
    [(a.0, b.0), (a.1, b.1), (a.2, b.2), (a.3, b.3)].iter().all(|(a, b)| (a - b).abs() < 0.02)
}

fn said(seen: &[Seen]) -> Vec<&str> {
    seen.iter().map(|seen| seen.text.as_str()).collect()
}

/// §18.8.1: 90 is the horizon turned up, and 180 is 90 degrees below it.
#[test]
fn a_quarter_turned_text_stands_where_its_alignment_puts_it() {
    let sides = ["left", "center", "right"].iter().flat_map(|h| ["top", "center", "bottom"].map(|v| (h, v)));
    let long = width("one");
    for turn in [90, 180] {
        let formats: Vec<_> = sides.clone().map(|(h, v)| format!(r#"textRotation="{turn}" horizontal="{h}" vertical="{v}""#)).collect();
        let formats: Vec<_> = formats.iter().map(|a| (0, a.as_str())).collect();
        let cells: String = ('A'..='I').enumerate().map(|(i, col)| text(&format!("{col}1"), i + 1, "one")).collect();
        for view in seen(&sheet(&formats, Some(67.5), &cells, "")) {
            assert_eq!(view.len(), 9);
            for (i, line) in view.iter().enumerate() {
                let x = COLUMN * i as f64 + [0.0, (COLUMN - LINE) / 2.0, COLUMN - LINE][i / 3];
                let y = [3.0, (90.0 - long) / 2.0, 87.0 - long][i % 3];
                assert!(near(line.around, (x, y, LINE, long)), "{turn} {}: {line:?}", formats[i].1);
                assert!((line.up - if turn == 90 { 90.0 } else { -90.0 }).abs() < 1e-6, "{line:?}");
            }
        }
    }
}

/// Seen in Excel for Mac: text and numbers stand at the right if they are turned up, at the
/// left if down, and the other way round if they are slanted. Truth values are in the
/// middle. The foot of the cell is the start of a text that reads upwards, and the end of
/// one that reads down.
#[test]
fn without_an_alignment_the_turn_says_the_side() {
    for (turn, right) in [(90, true), (180, false), (45, false), (135, true), (89, false), (179, true)] {
        let cells = text("A1", 1, "one") + &number("B1", 1, "5") + r#"<c r="C1" s="1" t="b"><v>1</v></c>"#;
        let at = |alignment: &str| seen(&sheet(&[(0, &format!(r#"textRotation="{turn}" {alignment}"#))], Some(67.5), &cells, ""));
        let side = at(&format!(r#"horizontal="{}""#, if right { "right" } else { "left" }));
        for ((itself, side), middle) in at("").iter().zip(&side).zip(&at(r#"horizontal="center""#)) {
            assert_eq!(said(itself), ["one", "5.00", "TRUE"]);
            assert!(itself[..2] == side[..2] && itself[2] == middle[2] && itself[0] != middle[0], "{turn}: {itself:?}");
        }
    }
}

#[test]
fn any_other_angle_is_level() {
    for turn in ["0", "181", "200", "254", "256", "-1", "-90", "90.5", "x", ""] {
        let format = format!(r#"textRotation="{turn}""#);
        let r = sheet(&[(0, &format)], Some(67.5), &(text("A1", 1, "one two three four") + &number("G1", 1, "123456789")), "");
        for view in seen(&r) {
            assert_eq!(said(&view), ["one two three four", "#######"], "{turn}");
            assert!(view.iter().all(|line| line.up == 0.0) && view[0].around.0 == 3.0, "{turn}: {view:?}");
        }
    }
    let r = sheet(&[(0, r#"textRotation=" 090 ""#)], Some(67.5), &text("A1", 1, "one"), "");
    assert!(seen(&r)[0][0].up > 89.0, "blanks and zeros do not matter to a number");
}

/// It breaks by the height of the cell. The first line is at the left for one that reads
/// upwards, and at the right for one that reads downwards.
#[test]
fn a_turned_text_that_wraps_breaks_by_the_height_of_its_cell() {
    let formats = [(0, r#"textRotation="90" wrapText="1" horizontal="left""#), (0, r#"textRotation="180" wrapText="1" horizontal="right""#)];
    let words = "one two three four";
    for view in seen(&sheet(&formats, Some(67.5), &(text("A1", 1, words) + &text("C1", 2, words)), "")) {
        assert_eq!(said(&view), ["one two", "three four", "one two", "three four"]);
        let x = [0.0, 19.0, 3.0 * COLUMN - LINE, 3.0 * COLUMN - LINE - 19.0];
        assert!(view.iter().zip(x).all(|(line, x)| (line.around.0 - x).abs() < 0.02), "{view:?}");
        assert!(view.iter().all(|line| (line.around.1 + line.around.3 - 87.0).abs() < 0.02), "each begins or ends at the foot: {view:?}");
    }
}

/// The room of a turned number is the height of its cell, as that of a level one is its
/// width.
#[test]
fn a_turned_number_is_fitted_to_the_height_of_its_cell() {
    let formats = [(0, r#"textRotation="90""#), (0, r#"textRotation="180""#), (0, "")];
    let row = |height: f64| {
        let cells = number("A1", 1, "1234567.5") + &number("B1", 2, "1234567.5") + &number("C1", 3, "1234567.5");
        let [grid, paper] = seen(&sheet(&formats, Some(height), &cells, "")).map(|view| said(&view).join(" "));
        assert_eq!(grid, paper);
        grid
    };
    assert_eq!(row(67.5), "1,234,567.50 1,234,567.50 #######", "90 pixels of height, and 61 of width");
    assert_eq!(row(30.0), "#### #### #######");
}

/// Seen in Excel for Mac: one that is too long shows its beginning, whatever its alignment.
#[test]
fn a_turned_text_stays_in_its_cell() {
    let words = "a text that is longer than its cell is high";
    let formats = [(0, r#"textRotation="90" vertical="top""#), (0, r#"textRotation="180" vertical="center""#), (0, r#"textRotation="90" shrinkToFit="1""#)];
    let cells = text("A1", 1, words) + &text("C1", 2, words) + &text("E1", 3, words);
    for view in seen(&sheet(&formats, Some(67.5), &cells, "")) {
        for (line, col) in view[..2].iter().zip([0.0, 2.0]) {
            assert!(near(line.cut, (col * COLUMN, 0.0, COLUMN, 90.0)), "{line:?}");
        }
        let (up, down) = (view[0].around, view[1].around);
        assert!((up.1 + up.3 - 87.0).abs() < 0.02 && (down.1 - 3.0).abs() < 0.02, "{up:?} {down:?}");
        let shrunk = 11.0 * 85.0 / width(words);
        assert!(view[0].size == 11.0 && (view[2].size - shrunk).abs() < 0.05, "§18.8.1 `@shrinkToFit`: {} {shrunk}", view[2].size);
    }
}

/// A line in a column that is narrower than the line stands in its middle, and is cut.
#[test]
fn a_turned_text_in_a_narrow_column_is_cut_at_its_sides() {
    let cols = r#"<cols><col min="1" max="1" width="1.43" customWidth="1"/></cols>"#;
    let xf = r#"<cellXfs><xf/><xf><alignment textRotation="90"/></xf></cellXfs>"#;
    let r = open(&format!("{FONTS}{xf}"), &format!(r#"{cols}<sheetData><row r="1" ht="67.5">{}</row></sheetData>"#, text("A1", 1, "one")));
    for view in seen(&r) {
        let (line, column) = (&view[0], view[0].cut.2);
        assert!(column < LINE && near(line.cut, (0.0, 0.0, column, 90.0)), "{line:?}");
        assert!((line.around.0 - (column - LINE) / 2.0).abs() < 0.02, "{line:?}");
    }
}

#[test]
fn a_merged_region_is_one_cell_for_turned_text() {
    let sheet_of = |merge: &str| {
        let rows = format!(r#"<row r="1" ht="67.5">{}</row><row r="2" ht="67.5"/>"#, text("A1", 1, "one"));
        let xf = r#"<cellXfs><xf/><xf><alignment textRotation="90" horizontal="center" vertical="center"/></xf></cellXfs>"#;
        open(&format!("{FONTS}{xf}"), &format!("<sheetData>{rows}</sheetData>{merge}"))
    };
    let long = width("one");
    for view in seen(&sheet_of(r#"<mergeCells><mergeCell ref="A1:B2"/></mergeCells>"#)) {
        assert!(near(view[0].around, (COLUMN - LINE / 2.0, 90.0 - long / 2.0, LINE, long)), "{view:?}");
    }
}

/// An indent moves the text from the end of the cell that it is held at, as Excel for Mac
/// makes the row higher by it. Declared: `fill` shows the text once, by itself, and one
/// centred over cells is in the middle of them.
#[test]
fn what_a_turned_text_does_with_other_alignments() {
    let formats = [
        (0, r#"textRotation="90" horizontal="left" indent="3""#),
        (0, r#"textRotation="90" horizontal="fill""#),
        (0, r#"textRotation="90" horizontal="centerContinuous""#),
    ];
    let cells = text("A1", 1, "one") + &text("B1", 2, "two") + r#"<c r="C1" s="2"/>"# + &text("D1", 3, "six") + r#"<c r="E1" s="3"/>"#;
    for view in seen(&sheet(&formats, Some(67.5), &cells, "")) {
        assert_eq!(said(&view), ["one", "two", "six"]);
        let x = [0.0, COLUMN, 4.0 * COLUMN - LINE / 2.0];
        assert!(view.iter().zip(x).all(|(line, x)| (line.around.0 - x).abs() < 0.02), "{view:?}");
        let foot = |line: &Seen| line.around.1 + line.around.3;
        assert!((foot(&view[1]) - 87.0).abs() < 0.02 && (foot(&view[0]) - 87.0 + indent(3)).abs() < 0.02, "{view:?}");
    }
}

/// The pixels of so many steps of an indent, from a level text.
fn indent(steps: usize) -> f64 {
    let level = sheet(&[(0, &format!(r#"horizontal="left" indent="{steps}""#))], None, &text("A1", 1, "one"), "");
    seen(&level)[0][0].around.0 - 3.0
}

/// The lines under and through a text turn with it, and lie on whole pixels as those of a
/// level text do.
#[test]
fn lines_under_a_turned_text_stand_beside_it() {
    let turned = |turn| [1, 2, 4].map(|font| (font, turn));
    let cells = ["A1", "B1", "C1"].iter().enumerate().map(|(i, at)| text(at, i + 1, "one")).collect::<String>();
    let long = width("one");
    let marks = |turn| {
        let r = sheet(&turned(turn), Some(67.5), &cells, "");
        let (views, corner) = painted(&r, &calibri_font_cache());
        views.map(|cmds| {
            let black = drawn(cmds, corner).marks.into_iter().filter(|(color, _)| color == "#000000");
            black.map(|(_, mark)| mark).collect::<Vec<_>>()
        })
    };
    // Below the baseline is right of it for one that reads upwards.
    let views = marks(r#"textRotation="90""#).into_iter().zip(marks(r#"textRotation="180""#));
    for (up, down) in views {
        assert!(up.len() == 3 && down.len() == 3, "{up:?} {down:?}");
        for (i, (up, down)) in up.iter().zip(&down).enumerate() {
            assert!(up.2 == 1.0 && down.2 == 1.0 && up.0.fract() == 0.0 && down.0.fract() == 0.0, "{up:?} {down:?}");
            let (above, height) = if i == 2 { (3.0, 84.0) } else { (87.0 - long, long) };
            for mark in [up, down] {
                assert!((mark.1 - above).abs() <= 1.0 && (mark.3 - height).abs() <= 1.0, "{mark:?}");
            }
        }
        // The first line of the one is at the left of its cell, and that of the other as well.
        let place = |mark: &Xywh, col: f64| mark.0 - col * COLUMN;
        assert!(place(&up[0], 0.0) > place(&up[1], 1.0) && place(&down[0], 0.0) < place(&down[1], 1.0), "{up:?} {down:?}");
    }
}

/// Raised text is nearer to the top of its letters: to the left of one that reads upwards.
#[test]
fn raised_letters_are_raised_the_way_that_a_text_stands() {
    let baseline = |font: usize, turn: usize| {
        let r = sheet(&[(font, &format!(r#"textRotation="{turn}""#))], Some(67.5), &text("A1", 1, "one"), "");
        let (views, _) = painted(&r, &calibri_font_cache());
        views.map(|cmds| {
            let texts = transform_at_each_cmd(&cmds).into_iter().filter_map(|(cmd, m)| match cmd {
                DrawCmd::FillText { text, y, .. } if text == "one" => Some(m[2] * y + m[4]),
                _ => None,
            });
            texts.last().expect("the text")
        })
    };
    assert!(baseline(3, 90).iter().zip(baseline(0, 90)).all(|(raised, plain)| raised < &(plain - 2.0)));
    assert!(baseline(3, 180).iter().zip(baseline(0, 180)).all(|(raised, plain)| raised > &(plain + 2.0)));
}

/// The icon keeps its place at the left, and the text has the rest of the cell.
#[test]
fn an_icon_takes_its_part_of_the_cell_from_a_turned_number() {
    let points: String = [0, 33, 67].iter().map(|at| format!(r#"<cfvo type="percent" val="{at}"/>"#)).collect();
    let rule = format!(r#"<conditionalFormatting sqref="A1"><cfRule type="iconSet" priority="1"><iconSet>{points}</iconSet></cfRule></conditionalFormatting>"#);
    let format = [(0, r#"textRotation="90" horizontal="center""#)];
    let [with, without] = [rule.as_str(), ""].map(|rest| seen(&sheet(&format, Some(67.5), &number("A1", 1, "5"), rest)));
    for (with, without) in with.iter().zip(&without) {
        let moved = with[0].around.0 - without[0].around.0;
        assert!(moved > 5.0 && moved < 10.0 && with[0].around.1 == without[0].around.1, "{with:?} {without:?}");
    }
}

/// The upright box around the turned text is at the sides of the cell, with the margin of a
/// level text at both ends of the line.
#[test]
fn a_slanted_text_stands_where_its_alignment_puts_it() {
    let sides = ["left", "center", "right"].iter().flat_map(|h| ["top", "center", "bottom"].map(|v| (h, v)));
    for (turn, up) in [(45, 45.0), (135, -45.0), (1, 1.0), (91, -1.0), (89, 89.0), (179, -89.0), (30, 30.0)] {
        let formats: Vec<_> = sides.clone().map(|(h, v)| format!(r#"textRotation="{turn}" horizontal="{h}" vertical="{v}""#)).collect();
        let formats: Vec<_> = formats.iter().map(|a| (0, a.as_str())).collect();
        let cells: String = ('A'..='I').enumerate().map(|(i, col)| text(&format!("{col}1"), i + 1, "one")).collect();
        let (sin, cos) = f64::to_radians(up).abs().sin_cos();
        let (w, h) = ((width("one") + 6.0) * cos + LINE * sin, (width("one") + 6.0) * sin + LINE * cos);
        for view in seen(&sheet(&formats, Some(67.5), &cells, "")) {
            assert_eq!(view.len(), 9);
            for (i, line) in view.iter().enumerate() {
                let x = COLUMN * i as f64 + [0.0, (COLUMN - w) / 2.0, COLUMN - w][i / 3];
                let y = [0.0, (90.0 - h) / 2.0, 90.0 - h][i % 3];
                let around = (x + 3.0 * cos, y + 3.0 * sin, w - 6.0 * cos, h - 6.0 * sin);
                assert!(near(line.around, around) && (line.up - up).abs() < 1e-6, "{}: {line:?} {around:?}", formats[i].1);
            }
        }
    }
}

/// Seen in Excel for Mac: it is cut at its row alone, what shows of it is its beginning,
/// and there are no gridlines between the cells that it runs over.
#[test]
fn a_slanted_text_runs_over_the_cells_beside_it() {
    let words = "a text that is longer than its row is high and its cell is wide";
    let formats = [(0, r#"textRotation="45""#), (0, r#"textRotation="135" horizontal="left""#), (0, r#"textRotation="45" vertical="top""#)];
    let cells = text("A1", 1, words) + &number("B1", 0, "5") + &text("D1", 2, words) + &text("G1", 3, words) + &text("Z1", 0, "z");
    let r = sheet(&formats, Some(67.5), &cells, "");
    let [grid, _] = seen(&r);
    assert_eq!(said(&grid), [words, "5", words, words, "z"]);
    for line in [&grid[0], &grid[2], &grid[3]] {
        assert!(line.cut.0 <= 0.0 && line.cut.1 == 0.0 && line.cut.2 > 1000.0 && line.cut.3 == 90.0, "{line:?}");
    }
    let inset = 3.0 * 0.5_f64.sqrt();
    let (up, down, top) = (grid[0].around, grid[2].around, grid[3].around);
    assert!((up.0 - inset).abs() < 0.02 && (up.1 + up.3 - 90.0 + inset).abs() < 0.02, "it starts at the foot of its cell: {up:?}");
    assert!((down.0 - 3.0 * COLUMN - inset).abs() < 0.02 && (down.1 - inset).abs() < 0.02, "it starts at the top: {down:?}");
    assert!((top.0 - 6.0 * COLUMN - inset).abs() < 0.02 && (top.1 + top.3 - 90.0 + inset).abs() < 0.02, "it starts at the foot: {top:?}");
    // 90 pixels of the row show as many of the lower edge of a text, and some more of the
    // upper one. The gridline at the left of its cell stays, and so do those after it.
    let (views, corner) = painted(&r, &calibri_font_cache());
    for cmds in views {
        let view = drawn(cmds, corner);
        for (col, there) in [(0, true), (1, false), (2, true), (3, true), (4, false), (5, true), (6, true), (7, false), (8, true)] {
            let color = if there { "#d4d4d4" } else { "#ffffff" };
            assert_eq!(view.at(COLUMN * f64::from(col) + 0.5, 45.5), color, "the gridline at the left of column {col}");
        }
        assert_eq!([0.5, 90.5].map(|y| view.at(COLUMN + 0.5, y)), ["#d4d4d4"; 2], "those above and below the text");
    }
}

/// Declared: the borders of the cells that a slanted text runs over stay.
#[test]
fn a_slanted_text_opens_no_border() {
    let styles = format!(r#"{FONTS}<borders><border/><border><left style="thin"><color rgb="FF112233"/></left></border></borders><cellXfs><xf/><xf><alignment textRotation="45"/></xf><xf borderId="1"/></cellXfs>"#);
    let r = open(&styles, &format!(r#"<sheetData><row r="1" ht="67.5">{}<c r="B1" s="2"/></row></sheetData>"#, text("A1", 1, "a text that is longer")));
    let (views, corner) = painted(&r, &calibri_font_cache());
    for cmds in views {
        assert_eq!(drawn(cmds, corner).at(COLUMN + 0.5, 45.5), "#112233");
    }
}

/// A column of a window can be left of all that it shows, and the text of its cell not.
#[test]
fn a_slanted_text_shows_where_its_cell_does_not() {
    let words = "a text that is longer than its cell";
    let rows = format!(r#"<row r="1" ht="300">{}</row>"#, text("A1", 1, words) + &text("Z1", 0, "z"));
    let xf = r#"<cellXfs><xf/><xf><alignment textRotation="30"/></xf></cellXfs>"#;
    let r = open(&format!("{FONTS}{xf}"), &format!("<sheetData>{rows}</sheetData>"));
    let shows = |scroll: f64| {
        let cmds = paint_ops(&r, &calibri_font_cache(), scroll, 0.0, 400.0, 500.0, None);
        cmds.iter().any(|cmd| matches!(cmd, DrawCmd::FillText { text, .. } if text == words))
    };
    let end = (width(words) + 6.0) * 30_f64.to_radians().cos() + LINE / 2.0;
    assert!(end > 2.0 * COLUMN && shows(0.0) && shows(end - 5.0) && !shows(end + 5.0));
}

/// Measured in Excel for Mac: a slanted number is fitted to the height of its row, not to
/// its width. Declared: a text that wraps has a line for each of the file.
#[test]
fn what_a_slanted_cell_shows() {
    let formats = [(0, r#"textRotation="60""#), (0, r#"textRotation="60" wrapText="1""#), (0, r#"textRotation="60" shrinkToFit="1""#)];
    let high = sheet(&formats, Some(90.0), &number("A1", 1, "123456789"), "");
    assert!(seen(&high).iter().all(|view| said(view) == ["123,456,789.00"]) && width("123,456,789.00") > COLUMN);
    let cells = number("A1", 1, "123456789") + &text("C1", 2, "one two three four five\nsix") + &text("E1", 1, "one\ntwo") + &text("G1", 3, "one two three four five");
    for view in seen(&sheet(&formats, Some(30.0), &cells, "")) {
        assert_eq!(said(&view), ["#####", "one two three four five", "six", "one two", "one two three four five"]);
        assert!(view.iter().all(|line| line.size == 11.0), "{view:?}");
        // The second line is below the first, across the way that they read.
        let (sin, cos) = 60_f64.to_radians().sin_cos();
        let start = |line: &Seen| (line.around.0, line.around.1 + line.around.3);
        let (first, second) = (start(&view[1]), start(&view[2]));
        assert!((second.0 - first.0 - 19.0 * sin).abs() < 0.02 && (second.1 - first.1 - 19.0 * cos).abs() < 0.02, "{first:?} {second:?}");
    }
}

/// The line under a slanted text slants with it.
#[test]
fn a_line_under_a_slanted_text_is_drawn_turned() {
    let r = sheet(&[(1, r#"textRotation="45""#)], Some(67.5), &text("A1", 1, "one"), "");
    let (views, _) = painted(&r, &calibri_font_cache());
    for cmds in views {
        let rects: Vec<_> = transform_at_each_cmd(&cmds).into_iter().filter(|(_, m)| m[1] != 0.0).collect();
        let long = |cmd: &DrawCmd| matches!(cmd, DrawCmd::FillRect { w, h, .. } if (w - width("one")).abs() < 0.01 && *h == 1.0);
        assert_eq!(rects.iter().filter(|(cmd, _)| long(cmd)).count(), 1, "{rects:?}");
    }
}

/// 255 puts the letters below each other, as far apart as rows of one line. Seen in Excel for
/// Mac: they are centred over each other, and stand in the middle of their cell without an
/// alignment.
#[test]
fn stacked_letters_stand_below_each_other() {
    let stacked = r#"textRotation="255""#;
    let formats = [(0, stacked), (0, r#"textRotation="255" horizontal="left" vertical="top""#), (0, r#"textRotation="255" horizontal="right" vertical="center""#)];
    let widest = width("W");
    let cells = text("A1", 1, "Wil") + &text("B1", 2, "Wil") + &text("C1", 3, "Wil");
    for view in seen(&sheet(&formats, Some(67.5), &cells, "")) {
        assert_eq!(said(&view), ["W", "i", "l"].repeat(3));
        for (i, lines) in view.chunks(3).enumerate() {
            let top = [90.0 - 2.0 * 19.0 - LINE, 0.0, (90.0 - 2.0 * 19.0 - LINE) / 2.0][i];
            for (n, line) in lines.iter().enumerate() {
                let one = width(&line.text);
                let column = [(COLUMN - widest) / 2.0, 3.0, COLUMN - 3.0 - widest][i];
                let x = COLUMN * i as f64 + column + (widest - one) / 2.0;
                assert!(near(line.around, (x, top + 19.0 * n as f64, one, LINE)) && line.up == 0.0, "{line:?}");
            }
        }
    }
}

/// An accent, a joined emoji and a flag are one letter. A blank and a line break are one
/// each.
#[test]
fn what_a_stacked_letter_is() {
    let shown = |text_of: &str| {
        let r = sheet(&[(0, r#"textRotation="255""#)], Some(400.0), &text("A1", 1, text_of), "");
        let [grid, paper] = seen(&r).map(|view| said(&view).join("|"));
        assert_eq!(grid, paper);
        grid
    };
    assert_eq!(shown("e\u{301}a\u{323}\u{302}o"), "e\u{301}|a\u{323}\u{302}|o");
    assert_eq!(shown("a\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}b"), "a|\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}|b");
    assert_eq!(shown("\u{1f44d}\u{1f3fd}\u{2764}\u{fe0f}1\u{fe0f}\u{20e3}"), "\u{1f44d}\u{1f3fd}|\u{2764}\u{fe0f}|1\u{fe0f}\u{20e3}");
    assert_eq!(shown("\u{1f1e8}\u{1f1ed}\u{1f1eb}\u{1f1f7}"), "\u{1f1e8}\u{1f1ed}|\u{1f1eb}\u{1f1f7}", "two flags");
    assert_eq!(shown("\u{0e01}\u{0e34}\u{0e19}"), "\u{0e01}\u{0e34}|\u{0e19}", "a vowel of Thai");
    assert_eq!(shown("\u{1112}\u{1161}\u{11ab}\u{ae00}"), "\u{1112}\u{1161}\u{11ab}|\u{ae00}", "a syllable of Korean in parts, and a whole one");
    assert_eq!(shown("a b\n\u{301}c&#13;\nd"), "a| |b| |\u{301}|c| |d", "an accent does not go over a line break");
    assert_eq!(shown("中文"), "中|文");
}

/// Declared: a number shows in full, and no indent, shrinking or filling does anything.
#[test]
fn what_a_stacked_cell_shows() {
    let formats = [(0, r#"textRotation="255""#), (0, r#"textRotation="255" horizontal="center" indent="2""#), (0, r#"textRotation="255" shrinkToFit="1" horizontal="fill""#)];
    let cells = number("A1", 1, "-1234") + &text("B1", 2, "ab cd") + &text("C1", 3, "ab") + r#"<c r="D1" s="1" t="b"><v>1</v></c>"#;
    for view in seen(&sheet(&formats, Some(150.0), &cells, "")) {
        assert_eq!(said(&view).join(""), "-1,234.00ab cdabTRUE");
        assert!(view.iter().all(|line| line.size == 11.0), "{view:?}");
        let middle = |line: &Seen| line.around.0 + line.around.2 / 2.0;
        assert!(view[..9].iter().all(|line| (middle(line) - COLUMN / 2.0).abs() < 0.02), "{view:?}");
        assert!(view[9..14].iter().all(|line| (middle(line) - 1.5 * COLUMN).abs() < 0.02), "{view:?}");
        assert!(view[14..16].iter().all(|line| (line.around.0 - 2.0 * COLUMN - 3.0).abs() < 0.02), "`fill` begins at the left: {view:?}");
    }
}

/// Seen in Excel for Mac: in a cell that wraps, each line of the text has a column, and so
/// has what the row has no room for. They go from the left. Declared: words stay together.
#[test]
fn stacked_letters_that_wrap_stand_in_columns() {
    let columns = |text_of: &str, rest: &str| {
        let r = sheet(&[(0, &format!(r#"textRotation="255" wrapText="1" {rest}"#))], Some(75.0), &text("A1", 1, text_of), "");
        let [grid, paper] = seen(&r).map(|view| {
            let mut columns: Vec<(f64, f64, String)> = Vec::new();
            for line in &view {
                let (middle, top) = (line.around.0 + line.around.2 / 2.0, line.around.1);
                match columns.last_mut() {
                    Some((x, _, column)) if (*x - middle).abs() < 0.02 => column.push_str(&line.text),
                    _ => columns.push((middle, top, line.text.clone())),
                }
            }
            columns
        });
        assert_eq!(grid.len(), paper.len());
        grid
    };
    let said = |columns: &[(f64, f64, String)]| columns.iter().map(|column| column.2.as_str()).collect::<Vec<_>>().join("|");
    let two = columns("ab\nabc", r#"vertical="top""#);
    assert_eq!(said(&two), "ab|abc");
    let (b, c) = (width("b"), width("b").max(width("a")));
    assert!((two[0].0 - 3.0 - b / 2.0).abs() < 0.02 && (two[1].0 - 9.0 - b - c / 2.0).abs() < 0.02, "{two:?}");
    assert!(two[0].1.abs() < 0.02 && two[1].1.abs() < 0.02, "each begins at the top: {two:?}");
    let foot = columns("ab\nabc", "");
    assert!((foot[0].1 - foot[1].1 - 19.0).abs() < 0.02, "each ends at the foot: {foot:?}");
    // The row has room for five letters.
    assert_eq!(said(&columns("ab cd ef", "")), "ab cd|ef");
    assert_eq!(said(&columns("abcdefg", "")), "abcde|fg");
    assert_eq!(said(&columns("ab", "")), "ab");
    let right = columns("ab\nabc", r#"horizontal="right""#);
    assert!((right[1].0 + c / 2.0 - COLUMN + 3.0).abs() < 0.02, "aligned as one: {right:?}");
    assert_eq!(said(&columns(&"MMMMM ".repeat(9), r#"horizontal="right""#)), "MMMMM|MMMMM|MMMMM|MMMMM", "cut at the cell, and held at the left");
}

#[test]
fn stacked_letters_without_room_are_cut_at_their_cell() {
    let formats = [(0, r#"textRotation="255""#), (0, r#"textRotation="255" vertical="top""#)];
    let word = "incomprehensibilities";
    for view in seen(&sheet(&formats, Some(67.5), &(text("A1", 1, word) + &text("B1", 2, word)), "")) {
        let (foot, top): (Vec<_>, Vec<_>) = view.iter().partition(|line| line.around.0 < COLUMN);
        assert!(word.ends_with(&foot.iter().map(|line| line.text.as_str()).collect::<String>()), "{foot:?}");
        assert!(word.starts_with(&top.iter().map(|line| line.text.as_str()).collect::<String>()), "{top:?}");
        assert!(foot.len() == 6 && top.len() == 6, "no more than show: {view:?}");
        assert!(near(foot[0].cut, (0.0, 0.0, COLUMN, 90.0)) && near(top[0].cut, (COLUMN, 0.0, COLUMN, 90.0)), "{view:?}");
    }
}

/// The height of the first row, on the grid and on paper, where the file gives none.
fn fitted(formats: &[(usize, &str)], cells: &str, rest: &str) -> f64 {
    let xfs: String = formats.iter().map(|(font, a)| format!(r#"<xf numFmtId="4" fontId="{font}"><alignment {a}/></xf>"#)).collect();
    let rows = format!(r#"<row r="1">{cells}</row><row r="2">{}</row>"#, text("H2", 0, "end"));
    let r = open(&format!("{FONTS}<cellXfs><xf/>{xfs}</cellXfs>"), &format!("<sheetData>{rows}</sheetData>{rest}"));
    let [grid, paper] = seen(&r).map(|view| view.last().expect("end").around.1);
    assert!((grid - paper).abs() < 1e-6, "{grid} on the grid, {paper} on paper");
    // The line stands at the foot of a row of 20 pixels.
    (grid - 20.0 + LINE).round()
}

/// As Excel wrote it in public files: as high as a column is wide that is fitted to the
/// text. Measured in Excel for Mac: an indent counts. A text that wraps has as many lines
/// as its column has room for, here three of 19 pixels in 61, and its row is as low as
/// they allow.
#[test]
fn a_row_is_as_high_as_its_turned_text_is_long() {
    let up = [(0, r#"textRotation="90""#), (0, r#"textRotation="180" wrapText="1" vertical="top""#), (0, r#"textRotation="90" shrinkToFit="1" indent="2""#)];
    let words = "one two three four five";
    let need = |words: &str| (width(words) + 5.0).ceil();
    assert_eq!(fitted(&up, &text("A1", 1, words), ""), need(words));
    assert_eq!(fitted(&up, &text("A1", 2, words), ""), need("four five"), "one two, three, four five");
    assert_eq!(fitted(&up, &text("A1", 2, "one\ntwo three four"), ""), need("two three"), "one, two three, four");
    assert_eq!(fitted(&up, &text("A1", 2, "1\n2\n3\n4\nfour five"), ""), need("four five"), "no more than its own lines");
    assert_eq!(fitted(&up, &text("A1", 2, "incomprehensibilities"), ""), need("incomprehensibilities"), "no word is broken for it");
    assert_eq!(fitted(&up, &text("A1", 1, "one two three\nfour five"), ""), need("one two three four five"), "one line if it does not wrap");
    assert_eq!(fitted(&up, &text("A1", 3, words), ""), (width(words) + 5.0 + indent(2)).ceil());
    assert_eq!(fitted(&up, &(text("A1", 1, words) + &text("B1", 1, "one")), ""), need(words), "the longest one");
    assert_eq!(fitted(&up, &text("A1", 1, "o"), ""), 20.0, "never less than the default");
    assert_eq!(fitted(&up, &text("A1", 1, &"word ".repeat(200)), ""), 546.0, "the most that Excel gives");
    assert_eq!(fitted(&up, &text("A1", 1, words), r#"<mergeCells><mergeCell ref="A1:B1"/></mergeCells>"#), 20.0, "a merged one does not count");
}

/// As high as the box around the turned lines, each as much as a row of one line.
#[test]
fn a_row_is_as_high_as_its_slanted_text_needs() {
    let need = |words: &str, lines: f64, degrees: f64| {
        let (sin, cos) = degrees.to_radians().sin_cos();
        ((width(words) + 5.0) * sin + 19.0 * lines * cos).ceil()
    };
    let turned = |turn: u32, wrap: u32| format!(r#"textRotation="{turn}" wrapText="{wrap}""#);
    let words = "one two three\nfour five";
    let (up, down, wraps) = (turned(45, 0), turned(120, 0), turned(45, 1));
    let formats = [(0, up.as_str()), (0, down.as_str()), (0, wraps.as_str())];
    assert_eq!(fitted(&formats, &text("A1", 1, words), ""), need("one two three four five", 1.0, 45.0));
    assert_eq!(fitted(&formats, &text("A1", 2, words), ""), need("one two three four five", 1.0, 30.0));
    assert_eq!(fitted(&formats, &text("A1", 3, words), ""), need("one two three", 2.0, 45.0));
    assert_eq!(fitted(&formats, &number("A1", 1, "1234567.5"), ""), need("1,234,567.50", 1.0, 45.0));
    // The whole text shows in the row that it makes.
    for view in seen(&sheet(&formats, None, &text("A1", 3, words), "")) {
        let (top, foot) = view.iter().fold((f64::MAX, 0.0_f64), |(top, foot), line| (top.min(line.around.1), foot.max(line.around.1 + line.around.3)));
        assert!(top > 0.0 && foot < need("one two three", 2.0, 45.0), "{view:?}");
    }
}

/// Measured in Excel for Mac: a line for each letter, and 2 points.
#[test]
fn a_row_has_a_line_for_each_stacked_letter() {
    let formats = [(0, r#"textRotation="255""#), (0, r#"textRotation="255" wrapText="1""#)];
    let high = |lines: f64| (lines * 19.0 + 2.0 / 0.75).ceil();
    assert_eq!(fitted(&formats, &text("A1", 1, "Wide"), ""), high(4.0));
    assert_eq!(fitted(&formats, &text("A1", 1, "a b\ncd"), ""), high(6.0), "a blank and a line break have one each");
    assert_eq!(fitted(&formats, &text("A1", 2, "one\ntwo t"), ""), high(5.0), "in a cell that wraps each line has a column");
    assert_eq!(fitted(&formats, &number("A1", 1, "12.5"), ""), high(5.0));
    assert_eq!(fitted(&formats, &text("A1", 1, "e\u{301}"), ""), high(1.0));
    assert_eq!(fitted(&formats, &text("A1", 1, &"letters".repeat(100)), ""), 546.0);
}

/// A number is as long as where it is fitted to its cell, so its row does not turn it to
/// pound signs.
#[test]
fn a_turned_number_has_the_room_that_its_row_makes() {
    for value in ["1234567.5", "-98765.4321", "2222222222"] {
        let cells = number("A1", 1, value);
        let height = fitted(&[(0, r#"textRotation="90""#)], &cells, "");
        let [grid, paper] = seen(&sheet(&[(0, r#"textRotation="90""#)], None, &cells, ""));
        assert!(!grid[0].text.contains('#') && grid[0].text == paper[0].text, "{grid:?}");
        assert_eq!(height, (width(&grid[0].text) + 5.0).ceil(), "{value}");
    }
}

/// Ten cells with the longest text there is are more than one paint reads in full.
#[test]
fn of_very_long_turned_texts_a_part_is_drawn() {
    let long = "word ".repeat(MAX_CELL_CHARS / 5);
    assert!(9 * long.len() > FULL_TEXT, "the tenth is over the limit");
    for v in ["top", "bottom"] {
        let format = format!(r#"textRotation="90" vertical="{v}""#);
        let cells: String = ('A'..='J').map(|col| text(&format!("{col}1"), 1, &long)).collect();
        let [view, _] = seen(&sheet(&[(0, &format)], Some(67.5), &cells, ""));
        let (first, last) = (&view[0], &view[9]);
        assert!(first.text.len() > 32_000 && last.text.len() < 1024, "{}", last.text.len());
        let held = |line: &Seen| line.around.1 + line.around.3;
        assert!((held(first) - held(last)).abs() < 0.02 && last.around.3 > 90.0, "{} {}", held(first), held(last));
    }
}

/// No row shows much of a text that is slanted, however long it is, nor many of its lines.
#[test]
fn of_very_long_slanted_texts_a_part_is_drawn() {
    let long = "word ".repeat(MAX_CELL_CHARS / 5);
    for v in ["top", "center", "bottom"] {
        let format = format!(r#"textRotation="45" vertical="{v}""#);
        let cells: String = ('A'..='J').map(|col| text(&format!("{col}1"), 1, &long)).collect();
        let [view, _] = seen(&sheet(&[(0, &format)], Some(67.5), &cells, ""));
        let (first, last) = (&view[0], &view[9]);
        assert!(first.text.len() > 32_000 && last.text.len() < 1024, "{}", last.text.len());
        // The start stands at the same place in its cell.
        let held = |line: &Seen| (line.around.0, line.around.1 + line.around.3);
        let (a, b) = (held(first), held(last));
        assert!((b.0 - a.0 - 9.0 * COLUMN).abs() < 0.02 && (b.1 - a.1).abs() < 0.02 && last.around.3 > 90.0, "{v}: {a:?} {b:?}");
    }
    // Almost level, or in a cell that wraps: no more than a window or a line shows.
    for format in [r#"textRotation="1""#, r#"textRotation="91" horizontal="left""#, r#"textRotation="45" wrapText="1""#] {
        let cells: String = ('A'..='J').map(|col| text(&format!("{col}1"), 1, &long)).collect();
        let [view, _] = seen(&sheet(&[(0, format)], Some(67.5), &cells, ""));
        assert!(view[0].text.len() > 32_000 && view[9].text.len() <= 1024, "{format}: {}", view[9].text.len());
    }
    let lines = "word\n".repeat(MAX_CELL_CHARS / 5);
    let cells: String = ('A'..='J').map(|col| text(&format!("{col}1"), 1, &lines)).collect();
    let [view, _] = seen(&sheet(&[(0, r#"textRotation="45" wrapText="1""#)], Some(67.5), &cells, ""));
    assert!((10..=640).contains(&view.len()), "{}", view.len());
}

/// The last ones of ten cells with very long texts show the same letters as the first ones.
#[test]
fn of_very_long_stacked_texts_the_same_letters_show() {
    let long: String = "0123456789 ".chars().cycle().take(MAX_CELL_CHARS).collect();
    for v in ["top", "bottom"] {
        let cells: String = ('A'..='J').map(|col| text(&format!("{col}1"), 1, long.trim_end())).collect();
        let [view, _] = seen(&sheet(&[(0, &format!(r#"textRotation="255" vertical="{v}""#))], Some(67.5), &cells, ""));
        let column = |i: usize| view.iter().filter(|line| (line.around.0 / COLUMN) as usize == i).map(|line| line.text.as_str()).collect::<String>();
        assert!(column(0).len() == 6 && column(0) == column(9), "{v}: {} and {}", column(0), column(9));
    }
}
