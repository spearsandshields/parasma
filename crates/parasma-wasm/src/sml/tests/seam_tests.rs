//! The boxes and lines of a sheet stand on whole device pixels, at any zoom and
//! wherever the sheet is scrolled to: where one ends the next begins.

use std::collections::HashMap;

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::engine::paint::{dashes_on_pixels, on_pixels};
use crate::engine::transform::Mat;
use crate::sml::{grid, SmlRenderer};

use super::calibri_font_cache;
use super::look_tests::open;

const YELLOW: &str = "#FFFF00";
const GREEN: &str = "#00FF00";
const BLUE: &str = "#0000FF";
pub(super) const GRIDLINE: &str = "#d4d4d4";
pub(super) const PAPER: &str = "#ffffff";
/// A device pixel that a box covers only in part.
const SEAM: &str = "a seam";

/// Format 1 is yellow, 2 green, 3 has a thin blue box, and 4 a medium one. Rows
/// are 19.2 pixels high.
fn sheet(xml: &str) -> SmlRenderer {
    let solid = |rgb: &str| format!(r#"<fill><patternFill patternType="solid"><fgColor rgb="{rgb}"/></patternFill></fill>"#);
    let blue = |style: &str| ["left", "right", "top", "bottom"].map(|s| format!(r#"<{s} style="{style}"><color rgb="FF0000FF"/></{s}>"#)).concat();
    let (thin, medium) = (blue("thin"), blue("medium"));
    let (yellow, green) = (solid("FFFFFF00"), solid("FF00FF00"));
    let styles = format!(
        r#"<fonts><font><sz val="11"/><name val="Calibri"/></font></fonts><fills><fill/><fill/>{yellow}{green}</fills><borders><border/><border>{thin}</border><border>{medium}</border></borders><cellXfs><xf/><xf fillId="2"/><xf fillId="3"/><xf borderId="1"/><xf borderId="2"/></cellXfs>"#
    );
    open(&styles, &format!(r#"<sheetFormatPr defaultRowHeight="14.4"/>{xml}"#))
}

/// What the grid fills on a canvas of `scale` that is scrolled to `scroll`, in
/// device pixels, the last on top.
pub(super) fn painted(r: &SmlRenderer, scale: f64, scroll: (f64, f64)) -> Vec<(String, [f64; 4])> {
    let rec = RecordingPainter::new();
    r.paint_grid_into(&rec, 0, scroll.0, scroll.1, 1200.0, 600.0, 1.0, &calibri_font_cache(), &HashMap::new(), None, None, None).expect("grid");
    filled(rec.take(), scale)
}

/// The boxes, lines and dashes that `cmds` fill on such a canvas.
pub(super) fn filled(cmds: Vec<DrawCmd>, scale: f64) -> Vec<(String, [f64; 4])> {
    let canvas = Some(Mat::scale_translate(scale, scale, 0.0, 0.0));
    let (mut fill, mut stroke, mut boxes) = (String::new(), String::new(), Vec::new());
    for cmd in cmds {
        match cmd {
            DrawCmd::SetFillStyle(color) => fill = color,
            DrawCmd::SetStrokeStyle(color) => stroke = color,
            DrawCmd::DashOnPixels { x0, y0, x1, y1, width, start, dash } => {
                let (x, y, w, h) = on_pixels(canvas, x0, y0, x1, y1, width, 1.0);
                let (down, end) = (x0 == x1, [x + w, y + h]);
                let (dashes, offset) = dashes_on_pixels(canvas, down, if down { y0 } else { x0 }, start, &dash);
                let mut at = if down { y } else { x } - offset;
                for (n, part) in dashes.iter().cycle().enumerate() {
                    let (from, to) = (at.max(if down { y } else { x }), (at + part).min(end[usize::from(down)]));
                    if at >= end[usize::from(down)] - 1e-9 {
                        break;
                    }
                    if n % 2 == 0 && to > from + 1e-9 {
                        let dash = if down { [x, from, x + w, to] } else { [from, y, to, y + h] };
                        boxes.push((stroke.clone(), dash.map(|edge| edge * scale)));
                    }
                    at += part;
                }
            }
            DrawCmd::FillOnPixels { x0, y0, x1, y1, width, ends } => {
                let (x, y, w, h) = on_pixels(canvas, x0, y0, x1, y1, width, ends);
                boxes.push((fill.clone(), [x, y, x + w, y + h].map(|edge| edge * scale)));
            }
            _ => {}
        }
    }
    boxes
}

/// The device pixel that holds the place `(column, row)` of the grid, both
/// counted from 0 and in cells: `(1.5, 0.5)` is the middle of B1.
pub(super) fn pixel(r: &SmlRenderer, scale: f64, scroll: (f64, f64), (column, row): (f64, f64)) -> (f64, f64) {
    let geom = &r.ensure_geom(0, &calibri_font_cache()).expect("geometry").geom;
    let x = grid::row_gutter_width_for_max_row(geom.max_row) - scroll.0 + column * 61.0;
    let y = grid::COL_GUTTER_H - scroll.1 + row * 19.2;
    ((x * scale + 1e-6).floor(), (y * scale + 1e-6).floor())
}

/// The colour of a device pixel. Where a box covers it only in part, what lies
/// below shows through.
pub(super) fn color_of(boxes: &[(String, [f64; 4])], (x, y): (f64, f64)) -> &str {
    let part = |from: f64, to: f64, at: f64| to.min(at + 1.0) - from.max(at);
    let covered = |[x0, y0, x1, y1]: [f64; 4]| part(x0, x1, x).min(part(y0, y1, y));
    let top = boxes.iter().rev().find(|(_, b)| covered(*b) > 1e-6);
    top.map_or(PAPER, |(color, b)| if covered(*b) > 1.0 - 1e-6 { color } else { SEAM })
}

/// The colours that show along a line of device pixels through the grid, each with
/// how many pixels it has: down the middle of a column, or across the middle of a
/// row, both counted from 0.
fn colours(r: &SmlRenderer, scale: f64, scroll: (f64, f64), column: Option<usize>, row: usize, pixels: usize) -> Vec<(String, usize)> {
    let boxes = painted(r, scale, scroll);
    let (x, y) = pixel(r, scale, scroll, (column.unwrap_or(0) as f64 + 0.5, row as f64 + 0.5));
    let mut shown: Vec<(String, usize)> = Vec::new();
    for k in 0..pixels {
        let color = color_of(&boxes, if column.is_some() { (x, y + k as f64) } else { (x + k as f64, y) });
        match shown.last_mut() {
            Some((last, n)) if last == color => *n += 1,
            _ => shown.push((color.to_string(), 1)),
        }
    }
    shown
}

fn names(shown: &[(String, usize)]) -> Vec<&str> {
    shown.iter().map(|(color, _)| color.as_str()).collect()
}

const PLACES: [(f64, (f64, f64)); 7] = [
    (1.0, (0.0, 0.0)),
    (1.0, (0.3, 7.7)),
    (1.25, (0.0, 0.0)),
    (1.25, (3.2, 5.6)),
    (1.65, (1.1, 0.4)),
    (2.0, (0.5, 10.5)),
    (0.8, (2.5, 3.75)),
];

#[test]
fn nothing_shows_between_coloured_cells_or_where_they_end() {
    let rows: String = (1..=9).map(|r| format!(r#"<row r="{r}"><c r="A{r}" s="{0}"/><c r="B{r}" s="1"/><c r="C{r}" s="2"/><c r="D{r}" s="1"/></row>"#, 1 + r % 2)).collect();
    let r = sheet(&format!("<sheetData>{rows}</sheetData>"));
    for (scale, scroll) in PLACES {
        let down = colours(&r, scale, scroll, Some(0), 5, (4.0 * 19.2 * scale) as usize);
        assert_eq!(names(&down), [YELLOW, GREEN, YELLOW, GREEN, GRIDLINE, PAPER], "down at {scale} from {scroll:?}");
        let across = colours(&r, scale, scroll, None, 2, (4.0 * 61.0 * scale) as usize);
        assert_eq!(names(&across), [GREEN, YELLOW, GREEN, YELLOW, GRIDLINE, PAPER], "across at {scale} from {scroll:?}");
    }
}

#[test]
fn a_border_stands_where_its_cell_ends() {
    let r = sheet(r#"<sheetData><row r="2"><c r="B2" s="1"/><c r="C2" s="3"/><c r="D2" s="2"/></row></sheetData>"#);
    for (scale, scroll) in PLACES {
        let across = colours(&r, scale, scroll, None, 1, (4.0 * 61.0 * scale) as usize);
        assert_eq!(names(&across), [PAPER, YELLOW, BLUE, PAPER, BLUE, GREEN, GRIDLINE, PAPER], "at {scale} from {scroll:?}");
    }
}

#[test]
fn a_wide_border_closes_its_corners_and_does_not_pass_a_thin_one() {
    // At a scale of 1 a medium line lies one pixel on either side of its edge.
    let around = |r: &SmlRenderer, corner: (f64, f64)| {
        let (boxes, (x, y)) = (painted(r, 1.0, (0.0, 0.0)), pixel(r, 1.0, (0.0, 0.0), corner));
        [-2.0, -1.0, 0.0, 1.0].map(|dy| {
            [-2.0, -1.0, 0.0, 1.0].map(|dx| if color_of(&boxes, (x + dx, y + dy)) == BLUE { '#' } else { '.' }).iter().collect::<String>()
        })
    };
    let boxed = sheet(r#"<sheetData><row r="2"><c r="B2" s="4"/></row></sheetData>"#);
    assert_eq!(around(&boxed, (1.0, 1.0)), ["....", ".###", ".###", ".##."], "left and top");
    assert_eq!(around(&boxed, (2.0, 2.0)), [".##.", "###.", "###.", "...."], "right and bottom");
    // B2 has a medium line at its left, which begins at the thin foot of B1.
    let side = r#"<border><left style="medium"><color rgb="FF0000FF"/></left></border>"#;
    let foot = r#"<border><bottom style="thin"><color rgb="FF0000FF"/></bottom></border>"#;
    let styles = format!(
        r#"<fonts><font><sz val="11"/><name val="Calibri"/></font></fonts><borders><border/>{side}{foot}</borders><cellXfs><xf/><xf borderId="1"/><xf borderId="2"/></cellXfs>"#
    );
    let met = open(
        &styles,
        r#"<sheetFormatPr defaultRowHeight="14.4"/><sheetData><row r="1"><c r="A1" s="2"/><c r="B1" s="2"/></row><row r="2"><c r="B2" s="1"/></row></sheetData>"#,
    );
    assert_eq!(around(&met, (1.0, 1.0)), ["....", "....", "####", ".##."], "where it begins");
}

#[test]
fn a_merged_region_has_one_line_at_each_side() {
    let merged = |views: &str| {
        sheet(&format!(
            r#"{views}<sheetData><row r="2"><c r="B2"><v>1</v></c></row><row r="5"><c r="E5"><v>1</v></c></row></sheetData><mergeCells><mergeCell ref="B2:C3"/></mergeCells>"#
        ))
    };
    let r = merged("");
    for (scale, scroll) in PLACES {
        let across = colours(&r, scale, scroll, None, 2, (4.0 * 61.0 * scale) as usize);
        assert_eq!(names(&across), [PAPER, GRIDLINE, PAPER, GRIDLINE, PAPER, GRIDLINE, PAPER], "at {scale} from {scroll:?}");
        assert!([1, 3, 5].iter().all(|&line| across[line].1 == f64::max(1.0, (scale + 1e-6).round()) as usize), "{across:?}");
    }
    let off = merged(r#"<sheetViews><sheetView showGridLines="0" workbookViewId="0"/></sheetViews>"#);
    assert_eq!(names(&colours(&off, 1.0, (0.0, 0.0), None, 2, 240)), [PAPER], "nor one where gridlines are off");
}
