//! How high a row is that the file gives no height, on the grid and on paper.

use crate::engine::fonts::{FaceCache, FontCache};
use crate::sml::wrap::{extent, Ends, Ruler};
use crate::sml::SmlRenderer;

use super::calibri_font_cache;
use super::look_tests::{open, views};
use super::window_tests::run_layout_native;

/// Formats: 1 wraps, 2 is Calibri 22, 3 is Arial 11, 4 wraps in Calibri 22, 5 wraps
/// from the top.
const STYLES: &str = r#"<fonts><font><sz val="11"/><name val="Calibri"/></font><font><sz val="22"/><name val="Calibri"/></font><font><sz val="11"/><name val="Arial"/></font></fonts><cellXfs><xf/><xf><alignment wrapText="1"/></xf><xf fontId="1"/><xf fontId="2"/><xf fontId="1"><alignment wrapText="1"/></xf><xf><alignment wrapText="1" vertical="top"/></xf></cellXfs>"#;

/// Three lines in a column of the default width.
const THREE: &str = "one two three four five";

/// The pixels of a row of one line in the test font at 11 and at 22 points: its
/// line is 16.87 or 33.73, and two more, in whole pixels.
const LINE: f64 = 19.0;
const LARGE: f64 = 36.0;

/// A sheet with `rows`, then one that says "end" in column G. `before` and `after`
/// stand around its rows.
fn sheet(before: &str, rows: &str, after: &str) -> SmlRenderer {
    let rows = format!(r#"{rows}<row><c r="G9" t="inlineStr"><is><t>end</t></is></c></row>"#);
    let rows: Vec<_> = rows.split("<row").collect();
    let rows: String = rows.iter().enumerate().skip(1).map(|(r, row)| format!(r#"<row r="{r}"{row}"#)).collect();
    open(STYLES, &format!("{before}<sheetData>{rows}</sheetData>{after}"))
}

/// How high `rows` are together, which is the same on the grid and on paper.
fn height(before: &str, rows: &str, after: &str) -> f64 {
    let fc = calibri_font_cache();
    let end = |r: &SmlRenderer| views(r, &fc).map(|view| view.texts.iter().find(|t| t.text == "end").expect("end").y);
    let (there, alone) = (end(&sheet(before, rows, after)), end(&sheet(before, "", "")));
    let [grid, paper] = [there[0] - alone[0], there[1] - alone[1]];
    assert!((grid - paper).abs() < 1e-6, "{grid} on the grid, {paper} on paper");
    grid.round()
}

fn inline(at: &str, format: usize, text: &str) -> String {
    format!(r#"<c r="{at}" s="{format}" t="inlineStr"><is><t>{text}</t></is></c>"#)
}

fn row(cells: &str) -> String {
    format!("<row>{cells}</row>")
}

#[test]
fn a_row_is_as_high_as_the_text_that_wraps_in_it() {
    let three = inline("A1", 1, THREE);
    assert_eq!(height("", &row(&three), ""), 3.0 * LINE);
    assert_eq!(height("", &row(&(inline("B1", 0, "x") + &three + &inline("C1", 1, "one two three"))), ""), 3.0 * LINE, "the highest cell");
    assert_eq!(height("", &(row("") + &row(&three) + &row("")), ""), 40.0 + 3.0 * LINE, "no other row moves");
    assert_eq!(height(r#"<cols><col min="1" max="1" width="40"/></cols>"#, &row(&three), ""), 20.0, "one line in a wide column");
    assert_eq!(height("", &row(&inline("A1", 1, &"word ".repeat(200))), ""), 546.0, "the most that Excel gives");

    for view in views(&sheet("", &row(&three), ""), &calibri_font_cache()) {
        let lines: Vec<_> = view.texts.iter().filter(|t| t.x < 61.0).collect();
        assert_eq!(lines.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["one two", "three", "four five"]);
        assert!(lines[0].y > 10.0 && lines[2].y < 3.0 * LINE, "all of them show: {lines:?}");
    }
}

/// So a text at the foot of its row stands where one at the top does. Lines as
/// close as the font asks would leave two pixels for each at the other end.
#[test]
fn the_lines_of_a_text_fill_the_row_that_they_need() {
    let ten = ["word"; 10].join("\n");
    let cells = inline("A1", 1, &ten) + &inline("B1", 5, &ten);
    let starts = |attributes: &str| {
        let r = sheet("", &format!("<row {attributes}>{cells}</row>"), "");
        views(&r, &calibri_font_cache()).map(|view| {
            let y: Vec<f64> = view.texts.iter().filter(|t| t.text == "word").map(|t| t.y).collect();
            (y[0] - y[10], y[19] - y[10])
        })
    };
    for (lower, height) in starts("") {
        assert!((0.0..3.0).contains(&lower) && (height - 9.0 * LINE).abs() < 0.1, "{lower} lower, {height} high");
    }
    // A row of 180 pixels has less room for them, but as much as the font asks.
    for (lower, height) in starts(r#"ht="135""#) {
        assert!(lower.abs() < 0.01 && height > 163.0 && height < 164.0, "{lower} lower, {height} high");
    }
}

/// §18.3.1.4: a text is in the table of the workbook, in the cell, or what a
/// formula gives. A number, a truth value and an error have one line.
#[test]
fn every_kind_of_text_counts_and_nothing_else() {
    let cell = |rest: &str| height("", &row(&format!(r#"<c r="A1" s="1" {rest}</c>"#)), "");
    assert_eq!(cell(r#"t="s"><v>1</v>"#), 16.0 * LINE, "eight words, each wider than the cell");
    assert_eq!(cell(&format!(r#"t="str"><f>B1</f><v>{THREE}</v>"#)), 3.0 * LINE);
    assert_eq!(cell(r#"t="inlineStr"><is><r><t>one two </t></r><r><t>three &amp; five</t></r></is>"#), 3.0 * LINE);
    assert_eq!(cell("t=\"str\"><v>one\ntwo</v>"), 2.0 * LINE);
    assert_eq!(cell(r#"t="inlineStr"><is><t xml:space="preserve">one two &lt; three </t></is>"#), 2.0 * LINE);
    assert_eq!(cell(r#"t="inlineStr"><is><t/></is>"#), 20.0);
    for one_line in [r#"><v>1234567890.12345</v>"#, r#"t="b"><v>1</v>"#, r#"t="e"><v>#DIV/0! and more of it</v>"#, r#"t="s"><v>99</v>"#, ">"] {
        assert_eq!(cell(one_line), 20.0, "{one_line}");
    }
}

#[test]
fn a_larger_font_raises_its_row() {
    assert_eq!(height("", &row(r#"<c r="A1" s="2"><v>5</v></c>"#), ""), LARGE);
    assert_eq!(height("", &row(r#"<c r="A1" s="2"/>"#), ""), LARGE, "an empty cell too");
    assert_eq!(height("", r#"<row s="2" customFormat="1"/>"#, ""), LARGE, "and a row that is empty altogether");
    assert_eq!(height("", r#"<row s="2"/>"#, ""), 20.0, "its format does not count without the flag");
    assert_eq!(height("", &row(&inline("A1", 4, "one two")), ""), 2.0 * LARGE, "two lines of it");
    assert_eq!(height("", &row(r#"<c r="A1" s="3"><v>5</v></c>"#), ""), 20.0, "another font of the same size does not");
}

#[test]
fn a_height_that_the_file_gives_stays() {
    let cells = inline("A1", 1, THREE) + r#"<c r="B1" s="2"/>"#;
    let one = |attributes: &str| height("", &format!("<row {attributes}>{cells}</row>"), "");
    assert_eq!(one(""), 3.0 * LINE, "without one");
    assert_eq!(one(r#"ht="22.5""#), 30.0);
    assert_eq!(one(r#"ht="22.5" customHeight="1""#), 30.0);
    assert_eq!(one(r#"hidden="1""#), 0.0);
    assert_eq!(height("", r#"<row hidden="1"/>"#, ""), 0.0, "without cells too");
    // §18.3.1.81: rows as high as a height set by hand need not say so.
    assert_eq!(height(r#"<sheetFormatPr defaultRowHeight="18" customHeight="1"/>"#, &row(&cells), ""), 24.0);
    assert_eq!(height(r#"<sheetFormatPr defaultRowHeight="60"/>"#, &row(&cells), ""), 80.0, "never less than the default");
}

/// Of a row that is there twice the last one counts, and one that no sheet has
/// does not.
#[test]
fn rows_out_of_order_have_their_heights_too() {
    let end = |rows: &str| {
        let r = open(STYLES, &format!(r#"<sheetData>{rows}<row r="9"><c r="A9"><v>5</v></c></row></sheetData>"#));
        views(&r, &calibri_font_cache())[0].texts.iter().find(|t| t.text == "5").expect("the last cell").y
    };
    let rows = r#"<row r="7" ht="30"/><row r="2" ht="60"/><row r="4000000000" ht="60"/><row r="4"/><row r="2" ht="45"/>"#;
    assert!((end(rows) - end("") - 20.0 - 40.0).abs() < 1e-6);
}

#[test]
fn hidden_columns_and_merged_cells_do_not_raise_a_row_by_their_lines() {
    let merge = |region: &str| format!(r#"<mergeCells><mergeCell ref="C5:D5"/><mergeCell ref="{region}"/></mergeCells>"#);
    let wrapped = row(&inline("A1", 1, THREE));
    let large = row(r#"<c r="A1" s="2"/><c r="B1" s="2"/>"#);
    assert_eq!(height(r#"<cols><col min="1" max="1" width="9" hidden="1"/></cols>"#, &wrapped, ""), 20.0);
    assert_eq!(height("", &wrapped, &merge("A1:B1")), 20.0);
    assert_eq!(height("", &wrapped, &merge("A1")), 3.0 * LINE, "one cell is not merged");
    assert_eq!(height("", &wrapped, &merge("B1:C4")), 3.0 * LINE, "nor is one beside the region");
    assert_eq!(height("", &large, &merge("A1:B1")), LARGE, "the font of a title counts");
    assert_eq!(height("", &large, &merge("A1:B2")), 20.0, "but not if it can go into the next row");
}

/// The rows are measured in the fonts that are there when a layout starts.
#[test]
fn rows_are_measured_anew_with_other_fonts() {
    let text = inline("A1", 1, "will it still fill in");
    let r = sheet("", &row(&text), "");
    let end = |fc: &FontCache| r.grid_extent(0, fc).expect("extent").1;
    let guessed = end(&FontCache::new());
    let fc = calibri_font_cache();
    assert_eq!(end(&fc), guessed, "no row moves while one reads");
    run_layout_native(&r, &fc);
    assert_ne!(end(&fc), guessed);
    assert_eq!(end(&fc), sheet("", &row(&text), "").grid_extent(0, &fc).expect("extent").1, "as if the font was there from the start");
}

/// Past the time there is, the lines of a text are a guess by its length. No more of it is
/// read than is enough.
#[test]
fn a_text_that_nobody_has_time_for_still_has_lines() {
    let faces = FaceCache::new();
    let ruler = Ruler { font: None, font_pt: 15.0, faces: &faces, scale: 1.0, foot: 0.0 };
    let text = "0123456789 ".repeat(100);
    let count = |mut left: usize, most: usize| (extent(&text, Ends::At(110.0), &ruler, &|extent| extent.lines >= most, &mut left).lines, left);
    assert_eq!(count(10_000, 1000), (100, 10_000 - 256 - 1024 - 1100));
    assert_eq!(count(300, 1000), (100, 0));
    assert_eq!(count(10_000, 7), (24, 10_000 - 256));
}
