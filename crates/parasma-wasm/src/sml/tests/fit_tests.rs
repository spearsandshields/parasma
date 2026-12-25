//! Numbers in cells that are too narrow for them (§18.8.30, §18.8.31), on the
//! grid and on paper.

use std::collections::HashMap;

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::engine::fonts::{FaceCache, FontCache};
use crate::sml::select::CellRange;
use crate::sml::SmlRenderer;
use crate::SearchOpts;

use super::look_tests::{open, views, Text};

/// Fonts as a browser has them: one with the digits of the file's, and one
/// whose digits are a fifth wider.
pub(super) fn fonts() -> FontCache {
    let mut fc = FontCache::new();
    for (family, file) in [("Calibri", "Carlito-Regular"), ("Arial Narrow", "Arimo-Regular")] {
        let bytes = std::fs::read(format!("{}/test-fonts/{file}.ttf", env!("CARGO_MANIFEST_DIR"))).expect("a test font");
        fc.insert(family, bytes, 400, false).expect("a font");
    }
    fc
}

/// A workbook in Calibri 11, whose digits count 7 pixels. Its columns A to H are
/// `width` pixels wide, `cells` are those of row 1, and `xfs` the formats from 1 on.
fn sheet(width: f64, xfs: &[&str], cells: &str, rest: &str) -> SmlRenderer {
    let codes = ["General&quot; kg&quot;", "[&lt;1]0;[&gt;9]0"];
    let codes: String = codes.iter().zip(170..).map(|(code, id)| format!(r#"<numFmt numFmtId="{id}" formatCode="{code}"/>"#)).collect();
    let fonts = r#"<font><sz val="11"/><name val="Calibri"/></font><font><sz val="11"/><name val="Arial Narrow"/></font>"#;
    let styles = format!("<numFmts>{codes}</numFmts><fonts>{fonts}</fonts><cellXfs><xf/>{}</cellXfs>", xfs.concat());
    let cols = format!(r#"<cols><col min="1" max="8" width="{}" customWidth="1"/></cols>"#, width / 7.0);
    open(&styles, &format!(r#"{cols}<sheetData><row r="1">{cells}</row></sheetData>{rest}"#))
}

fn numbers(cells: &[(&str, usize, &str)]) -> String {
    cells.iter().map(|(at, format, v)| format!(r#"<c r="{at}" s="{format}"><v>{v}</v></c>"#)).collect()
}

fn said(texts: &[Text]) -> Vec<&str> {
    texts.iter().map(|t| t.text.as_str()).collect()
}

/// What the first cells of row 1 show, one after the other, the same in both views.
fn shown(width: f64, xfs: &[&str], values: &[(usize, &str)]) -> Vec<String> {
    let cells: Vec<_> = ["A1", "B1", "C1", "D1", "E1", "F1", "G1", "H1"].into_iter().zip(values).map(|(at, (s, v))| (at, *s, *v)).collect();
    let [grid, paper] = views(&sheet(width, xfs, &numbers(&cells), ""), &fonts()).map(|view| said(&view.texts).join(" "));
    assert_eq!(grid, paper);
    grid.split(' ').map(str::to_string).collect()
}

const MONEY: &str = r#"<xf numFmtId="4"/>"#;
const DATE: &str = r#"<xf numFmtId="14"/>"#;

#[test]
fn a_number_in_general_has_the_digits_that_fit() {
    let values = [(0, "0.33333333333333331"), (0, "-0.33333333333333331"), (0, "3.1415926535897931"), (0, "123456789"), (0, "1.2345E-5"), (0, "12345678")];
    // Eight characters, as in a column that no one has touched.
    assert_eq!(shown(64.0, &[], &values), ["0.333333", "-0.33333", "3.141593", "1.23E+08", "1.23E-05", "12345678"]);
    assert_eq!(shown(40.0, &[], &values), ["0.333", "-0.33", "3.142", "1E+08", "1E-05", "1E+07"]);
    assert_eq!(shown(20.0, &[], &values), ["##", "##", "3", "##", "##", "##"], "never 0 for what is not");
}

/// Neither the alignment nor a neighbour matters, and nothing wraps.
#[test]
fn a_number_with_a_code_shows_in_full_or_as_pound_signs() {
    let xfs = [MONEY, DATE, r#"<xf numFmtId="4"><alignment horizontal="left"/></xf>"#, r#"<xf numFmtId="4"><alignment horizontal="center" wrapText="1"/></xf>"#];
    let values = [(1, "123.5"), (1, "12345.678"), (2, "45292"), (2, "45657"), (3, "-12345.678"), (4, "12345.678")];
    assert_eq!(shown(55.0, &xfs, &values), ["123.50", "#######", "1/1/2024", "#######", "#######", "#######"]);
}

#[test]
fn a_code_with_general_in_it_gives_up_digits_too() {
    let xfs = [r#"<xf numFmtId="170"/>"#];
    let cells = numbers(&[("A1", 1, "0.33333333333333331"), ("C1", 1, "123456789")]);
    for view in views(&sheet(64.0, &xfs, &cells, ""), &fonts()) {
        assert_eq!(said(&view.texts), ["0.3333 kg", "1E+08 kg"]);
    }
}

/// Of a value that its format has no text for (§18.8.31) no width shows more.
#[test]
fn a_value_without_a_text_is_pound_signs_in_any_width() {
    let values = [(1, "-1"), (2, "5"), (1, "1")];
    assert_eq!(shown(212.0, &[DATE, r#"<xf numFmtId="171"/>"#], &values), ["#".repeat(28), "#".repeat(28), "1/1/1900".to_string()]);
}

/// The widths that Excel gave columns for their widest number, in public files:
/// 7 pixels more than its digits. One of 11 digits is drawn over its margin.
#[test]
fn a_column_fitted_to_its_numbers_shows_them() {
    let cases = [(56.0, 0, "1234567", "1234567"), (64.0, 1, "1148", "1,148.00"), (68.0, 2, "41788", "5/29/2014"), (84.0, 0, "18474075.5625", "18474075.56"), (84.0, 0, "12345678901", "12345678901")];
    for (width, format, value, text) in cases {
        assert_eq!(shown(width, &[MONEY, DATE], &[(format, value), (0, "1")]), [text, "1"]);
    }
}

/// The stand-in for a narrow font is wider. The number shows as it did in the
/// file's font, and inside its cell.
#[test]
fn a_number_in_a_wider_font_than_the_files_is_drawn_smaller() {
    let cells = numbers(&[("A1", 1, "1234567"), ("B1", 0, "1")]);
    for view in views(&sheet(56.0, &[r#"<xf fontId="1"/>"#], &cells, ""), &fonts()) {
        assert_eq!(said(&view.texts), ["1234567", "1"]);
        let (number, size) = (&view.texts[0], 11.0 * 54.0 / (7.0 * 1139.0 / 2048.0 * 11.0 * 96.0 / 72.0));
        assert!((number.x - 1.0).abs() < 0.01 && number.font.contains(&format!("{size:.4}")), "{number:?} {size}");
    }
}

#[test]
fn a_number_that_shrinks_or_is_centred_over_cells_is_no_pound_signs() {
    let xfs = ["shrinkToFit=\"1\"", "textRotation=\"255\"", "horizontal=\"centerContinuous\"", "textRotation=\"0\""];
    let xfs = xfs.map(|a| format!(r#"<xf numFmtId="4"><alignment {a}/></xf>"#));
    let xfs: Vec<_> = xfs.iter().map(String::as_str).collect();
    let cells = numbers(&[("A1", 1, "1234567.5"), ("B1", 2, "1234567.5"), ("D1", 3, "1234567.5"), ("F1", 4, "1234567.5"), ("G1", 3, "1234567.5")]);
    for view in views(&sheet(40.0, &xfs, &cells, ""), &fonts()) {
        let full = "1,234,567.50";
        assert_eq!(said(&view.texts), [full, full, full, "#####", "#####"], "one between two others has no more room");
        assert!((0.0..40.0).contains(&view.texts[0].x) && (40.0..80.0).contains(&view.texts[1].x) && view.texts[2].x < 120.0);
    }
}

/// The texts of row 1 in columns 60 pixels wide, all in the format with `alignment`, and
/// where each ends in the font it is drawn in.
fn shrinking(alignment: &str, values: &[&str]) -> Vec<(Text, f64, f64)> {
    let fc = fonts();
    let format = format!(r#"<xf><alignment {alignment}/></xf>"#);
    let cells = values.iter().zip(["A1", "B1", "C1", "D1"]).map(|(v, at)| format!(r#"<c r="{at}" s="1" t="str"><v>{v}</v></c>"#));
    let r = sheet(60.0, &[&format], &cells.collect::<String>(), "");
    let [grid, paper] = views(&r, &fc).map(|view| view.texts);
    assert_eq!(grid, paper);
    let font = fc.resolve("Calibri", 400, false).expect("the font");
    let measured = grid.into_iter().map(|text| {
        let size = text.font.split("pt ").next().and_then(|s| s.rsplit(' ').next()).expect("a size").parse().expect("a number");
        let end = text.x + FaceCache::new().shape(&text.text, font, size).map_or(0.0, |run| run.total_advance);
        (text, size, end)
    });
    measured.collect()
}

/// "The displayed text in the cell should be shrunk to fit the cell width" (§18.8.1).
#[test]
fn a_text_that_shrinks_stays_in_its_cell() {
    let long = "a text that is much longer than its column";
    for side in ["left", "right", "center"] {
        let shown = shrinking(&format!(r#"shrinkToFit="1" horizontal="{side}""#), &["short", long]);
        let [(short, full, _), (text, size, end)] = &shown[..] else { panic!("two texts: {shown:?}") };
        assert_eq!((short.text.as_str(), *full), ("short", 11.0));
        assert!(text.text == long && *size < 4.0, "{text:?}");
        assert!(text.x >= 61.9 && *end <= 118.1 && end - text.x > 54.9, "it fills the cell: {} to {end}", text.x);
    }
    // One of 32,000 characters has a size that a canvas can draw, and is cut off.
    let (_, size, end) = shrinking(r#"shrinkToFit="1""#, &[&"far too long ".repeat(2500)]).remove(0);
    assert!(size == 1.0 && end > 60.0);
}

/// "Not applicable when a cell contains multiple lines of text" (§18.8.1). Letters
/// below each other are drawn level as yet, in a column that is as wide as one of them.
#[test]
fn a_text_that_wraps_or_is_stacked_does_not_shrink() {
    for other in [r#"wrapText="1""#, r#"vertical="justify""#, r#"textRotation="255""#] {
        let shown = shrinking(&format!(r#"shrinkToFit="1" {other}"#), &["more than its column has"]);
        assert!(shown.iter().all(|(_, size, _)| *size == 11.0), "{other}: {shown:?}");
        assert_eq!(shown.len() > 1, !other.starts_with("text"), "{other}");
    }
}

#[test]
fn a_merged_cell_has_the_room_of_all_its_columns() {
    let cells = numbers(&[("A1", 1, "1234567.5"), ("C1", 1, "1234567.5")]);
    let merge = r#"<mergeCells><mergeCell ref="A1:B1"/></mergeCells>"#;
    for view in views(&sheet(45.0, &[MONEY], &cells, merge), &fonts()) {
        assert_eq!(said(&view.texts), ["1,234,567.50", "#####"]);
    }
}

/// Declared, the standard speaks of numbers: a truth value and an error are whole
/// too, or pound signs. A text of digits is a text.
#[test]
fn truth_values_and_errors_are_not_cut_and_text_is() {
    let cells = r#"<c r="A1" t="b"><v>0</v></c><c r="B1" t="e"><v>#DIV/0!</v></c><c r="C1" t="str"><v>123456789</v></c><c r="D1" t="b"><v>1</v></c>"#;
    for view in views(&sheet(34.0, &[], cells, ""), &fonts()) {
        assert_eq!(said(&view.texts), ["####", "####", "123456789", "TRUE"]);
    }
}

#[test]
fn a_column_without_room_for_one_sign_is_empty() {
    assert_eq!(shown(5.0, &[], &[(0, "12")]), [""]);
    let hidden = r#"<c r="A1"><v>12</v></c>"#;
    for view in views(&sheet(0.0, &[], hidden, ""), &fonts()) {
        assert!(view.texts.is_empty());
    }
}

/// The digits that show are the same at each zoom.
#[test]
fn zoom_does_not_change_a_number() {
    let cells = numbers(&[("A1", 0, "0.33333333333333331"), ("B1", 1, "12345.678")]);
    let (r, fc) = (sheet(55.0, &[MONEY], &cells, ""), fonts());
    for zoom in [0.25, 0.9, 1.0, 1.37, 8.0] {
        let rec = RecordingPainter::new();
        r.paint_grid_into(&rec, 0, 0.0, 0.0, 1200.0, 600.0, zoom, &fc, &HashMap::new(), None, None, None).expect("grid");
        let texts: Vec<_> = rec.take().into_iter().filter_map(|c| if let DrawCmd::FillText { text, .. } = c { Some(text) } else { None }).collect();
        assert!(texts.contains(&"0.33333".to_string()) && texts.contains(&"#######".to_string()), "{texts:?}");
    }
}

/// Before a font is there, no guess of its width makes pound signs.
#[test]
fn a_guessed_width_hides_no_number() {
    let r = sheet(64.0, &[MONEY], &numbers(&[("A1", 1, "1148"), ("B1", 1, "12345678")]), "");
    for view in views(&r, &FontCache::new()) {
        assert_eq!(said(&view.texts), ["1,148.00", "########"]);
    }
}

/// Pound signs are only drawn. A copy, a search and the readout have the number.
#[test]
fn what_is_copied_searched_and_read_out_is_the_number() {
    let cells = numbers(&[("A1", 1, "1234567.5"), ("B1", 0, "0.30000000000000004"), ("C1", 0, "0.33333333333333331"), ("D1", 2, "-1")]);
    let (r, fc) = (sheet(26.0, &[MONEY, DATE], &cells, ""), fonts());
    assert_eq!(said(&views(&r, &fc)[0].texts), ["###", "0.3", "0.3", "###"]);
    let copy = r.extract_cell_range(0, CellRange { r0: 1, c0: 1, r1: 1, c1: 4 }, &fc).expect("a copy");
    let copied: Vec<_> = copy.rows[0].iter().map(|c| &*c.display).collect();
    assert_eq!(copied, ["1,234,567.50", "0.3", "0.333333333", "-1"]);
    let any_case = SearchOpts { case_sensitive: false, whole_word: false, workbook: false };
    let found = |needle| r.search_sheet(0, needle, any_case, &fc).len();
    assert_eq!((found("567.50"), found("0.33333"), found("#")), (1, 1, 0));
    let read = |x: f64| r.grid_cell_at(0, x, 25.0, 0.0, 0.0, &fc).expect("a cell");
    assert_eq!(read(35.0), ("A1".into(), "1234567.5".into(), "1,234,567.50".into()));
    assert_eq!(read(35.0 + 52.0), ("C1".into(), "0.333333333333333".into(), "0.333333333".into()));
}
