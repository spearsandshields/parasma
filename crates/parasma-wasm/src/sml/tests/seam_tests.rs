//! The boxes and lines of a sheet stand on whole device pixels, at any zoom and
//! wherever the sheet is scrolled to: where one ends the next begins.

use std::collections::HashMap;

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::engine::paint::on_pixels;
use crate::engine::transform::Mat;
use crate::sml::{grid, SmlRenderer};

use super::calibri_font_cache;
use super::look_tests::open;

const YELLOW: &str = "#FFFF00";
const GREEN: &str = "#00FF00";
const BLUE: &str = "#0000FF";
const GRIDLINE: &str = "#d4d4d4";
const PAPER: &str = "#ffffff";
/// A device pixel that a box covers only in part.
const SEAM: &str = "a seam";

/// Format 1 is yellow, 2 green, and 3 has a thin blue box. Rows are 19.2 pixels
/// high.
fn sheet(xml: &str) -> SmlRenderer {
    let solid = |rgb: &str| format!(r#"<fill><patternFill patternType="solid"><fgColor rgb="{rgb}"/></patternFill></fill>"#);
    let blue = ["left", "right", "top", "bottom"].map(|s| format!(r#"<{s} style="thin"><color rgb="FF0000FF"/></{s}>"#)).concat();
    let (yellow, green) = (solid("FFFFFF00"), solid("FF00FF00"));
    let styles = format!(
        r#"<fonts><font><sz val="11"/><name val="Calibri"/></font></fonts><fills><fill/><fill/>{yellow}{green}</fills><borders><border/><border>{blue}</border></borders><cellXfs><xf/><xf fillId="2"/><xf fillId="3"/><xf borderId="1"/></cellXfs>"#
    );
    open(&styles, &format!(r#"<sheetFormatPr defaultRowHeight="14.4"/>{xml}"#))
}

/// The colours that show along a line of device pixels through the grid, each with
/// how many pixels it has: down the middle of a column, or across the middle of a
/// row, both counted from 0, on a canvas of `scale` that is scrolled to `scroll`.
fn colours(r: &SmlRenderer, scale: f64, scroll: (f64, f64), column: Option<usize>, row: usize, pixels: usize) -> Vec<(String, usize)> {
    let fc = calibri_font_cache();
    let rec = RecordingPainter::new();
    r.paint_grid_into(&rec, 0, scroll.0, scroll.1, 1200.0, 600.0, 1.0, &fc, &HashMap::new(), None, None, None).expect("grid");
    let canvas = Some(Mat::scale_translate(scale, scale, 0.0, 0.0));
    let (mut fill, mut boxes) = (String::new(), Vec::new());
    for cmd in rec.take() {
        match cmd {
            DrawCmd::SetFillStyle(color) => fill = color,
            DrawCmd::FillOnPixels { x0, y0, x1, y1, width } => {
                let (x, y, w, h) = on_pixels(canvas, x0, y0, x1, y1, width);
                boxes.push((fill.clone(), [x, y, x + w, y + h].map(|edge| edge * scale)));
            }
            _ => {}
        }
    }
    let geom = &r.ensure_geom(0, &fc).expect("geometry").geom;
    let x = grid::row_gutter_width_for_max_row(geom.max_row) - scroll.0 + (column.unwrap_or(0) as f64 + 0.5) * 61.0;
    let y = grid::COL_GUTTER_H - scroll.1 + (row as f64 + 0.5) * 19.2;
    let start = ((x * scale).floor() + 0.5, (y * scale).floor() + 0.5);
    let mut shown: Vec<(String, usize)> = Vec::new();
    for k in 0..pixels {
        let (px, py) = if column.is_some() { (start.0, start.1 + k as f64) } else { (start.0 + k as f64, start.1) };
        // How much of the pixel a box covers. One that is covered in part lets
        // what lies below show through.
        let part = |from: f64, to: f64, at: f64| to.min(at + 0.5) - from.max(at - 0.5);
        let covered = |[x0, y0, x1, y1]: [f64; 4]| part(x0, x1, px).min(part(y0, y1, py));
        let top = boxes.iter().rev().find(|(_, b)| covered(*b) > 1e-6);
        let color = top.map_or(PAPER, |(color, b)| if covered(*b) > 1.0 - 1e-6 { color } else { SEAM });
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
