//! What a number format gives a number besides its characters (§18.8.31): blanks
//! as wide as a character, a character that fills the cell, and a colour. On the
//! grid and on paper.

use crate::engine::fonts::{FaceCache, FontCache};
use crate::sml::select::CellRange;
use crate::sml::SmlRenderer;
use crate::SearchOpts;

use super::fit_tests::fonts;
use super::look_tests::{open, views, Text};

/// A workbook in Calibri 11. Its columns A to H are `width` pixels wide, `cells`
/// are those of row 1. Format 1 has the first of `codes`, format 2 the second,
/// each with the `alignment` there.
pub(super) fn sheet(width: f64, codes: &[(&str, &str)], cells: &str, rest: &str) -> SmlRenderer {
    let escaped = |code: &str| code.replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;");
    let list = |one: &dyn Fn(usize, &(&str, &str)) -> String| codes.iter().enumerate().map(|(i, code)| one(i + 170, code)).collect::<String>();
    let styles = format!(
        r#"<numFmts>{}</numFmts><fonts><font><sz val="11"/><name val="Calibri"/></font></fonts><cellXfs><xf/>{}</cellXfs>"#,
        list(&|id, (code, _)| format!(r#"<numFmt numFmtId="{id}" formatCode="{}"/>"#, escaped(code))),
        list(&|id, (_, alignment)| format!(r#"<xf numFmtId="{id}"><alignment {alignment}/></xf>"#)),
    );
    let cols = format!(r#"<cols><col min="1" max="8" width="{}" customWidth="1"/></cols>"#, width / 7.0);
    open(&styles, &format!(r#"{cols}<sheetData><row r="1">{cells}</row></sheetData>{rest}"#))
}

/// A cell of row 1 with a number, or with a text.
pub(super) fn cell(at: &str, format: usize, value: &str) -> String {
    let kind = if value.parse::<f64>().is_ok() { "n" } else { "str" };
    format!(r#"<c r="{at}" s="{format}" t="{kind}"><v>{value}</v></c>"#)
}

/// How wide the canvas draws `text` in Calibri 11.
pub(super) fn wide(text: &str, fc: &FontCache) -> f64 {
    let font = fc.resolve("Calibri", 400, false).expect("the font");
    FaceCache::new().shape(text, font, 11.0).expect("a run").total_advance
}

/// The texts that both views draw, alike.
pub(super) fn texts(r: &SmlRenderer, fc: &FontCache) -> Vec<Text> {
    let [grid, paper] = views(r, fc).map(|view| view.texts);
    assert_eq!(grid, paper);
    grid
}

pub(super) fn said(texts: &[Text]) -> Vec<&str> {
    texts.iter().map(|t| t.text.as_str()).collect()
}

pub(super) fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.01
}

/// The built-in format 44.
const MONEY: &str = r#"_("$"* #,##0.00_);_("$"* \(#,##0.00\);_("$"* "-"??_);_(@_)"#;

/// "Positive numbers line up correctly with negative numbers that are enclosed in
/// parentheses."
#[test]
fn the_sign_stands_at_the_left_and_the_digits_line_up() {
    let fc = fonts();
    let cells = [cell("A1", 1, "1234.5"), cell("B1", 1, "-1234.5"), cell("C1", 1, "0"), cell("D1", 1, "total")].concat();
    let texts = texts(&sheet(100.0, &[(MONEY, "")], &cells, ""), &fc);
    assert_eq!(said(&texts), ["$", "1,234.50", "$", "(1,234.50)", "$", "-  ", "total"]);
    let bracket = wide("(", &fc);
    for (i, sign) in [0, 2, 4, 6].into_iter().enumerate() {
        assert!(near(texts[sign].x, 100.0 * i as f64 + 3.0 + bracket), "{:?}", texts[sign]);
    }
    let end = |i: usize| texts[i].x + wide(&texts[i].text, &fc);
    assert!(near(end(1), 97.0 - wide(")", &fc)) && near(end(3), 197.0), "{texts:?}");
    assert!(near(texts[1].x + 100.0, texts[3].x + bracket), "the digits line up: {texts:?}");
}

/// A filling takes the whole cell, so that it does not matter where the cell holds
/// its text. Without one the blanks are a part of what is held.
#[test]
fn a_filling_leaves_nothing_to_align_and_a_blank_is_aligned_too() {
    let fc = fonts();
    let codes = [(MONEY, r#"horizontal="center""#), (MONEY, r#"horizontal="left""#), ("0_W", r#"horizontal="center""#), ("_W0", r#"horizontal="left""#)];
    let cells = ["A1", "B1", "C1", "D1"].into_iter().zip(1..).map(|(at, s)| cell(at, s, "7")).collect::<String>();
    let texts = texts(&sheet(80.0, &codes, &cells, ""), &fc);
    assert_eq!(said(&texts), ["$", "7.00", "$", "7.00", "7", "7"]);
    assert!(near(texts[0].x + 80.0, texts[2].x) && near(texts[1].x + 80.0, texts[3].x), "{texts:?}");
    let (digit, blank) = (wide("7", &fc), wide("W", &fc));
    assert!(near(texts[4].x, 160.0 + (80.0 - digit - blank) / 2.0) && near(texts[5].x, 243.0 + blank), "{texts:?}");
}

/// "If the number format is 0*x, and the value 3 is in the cell, the value 3xxxxxx
/// is displayed." What has no room for one more stands before the next part.
#[test]
fn a_character_fills_the_cell() {
    let fc = fonts();
    let codes = [("0*x", ""), ("*-0", ""), (r#"@*."#, ""), ("**;**;**;**", "")];
    let cells = [cell("A1", 1, "3"), cell("B1", 2, "3"), cell("C1", 3, "Part"), cell("D1", 4, "secret")].concat();
    let r = sheet(60.0, &codes, &cells, "");
    let texts = texts(&r, &fc);
    let count = |c: &str, others: &str| ((54.0 - if others.is_empty() { 0.0 } else { wide(others, &fc) }) / wide(c, &fc)) as usize;
    let filled = [&"x".repeat(count("x", "3")), &"-".repeat(count("-", "3")), &".".repeat(count(".", "Part")), &"*".repeat(count("*", ""))];
    assert_eq!(said(&texts), ["3", filled[0], filled[1], "3", "Part", filled[2], filled[3]]);
    assert!(near(texts[0].x, 3.0) && near(texts[2].x, 63.0) && near(texts[3].x + wide("3", &fc), 117.0), "{texts:?}");
    // The words are there without what fills the cell.
    let copy = r.extract_cell_range(0, CellRange { r0: 1, c0: 1, r1: 1, c1: 4 }, &fc).expect("a copy");
    assert_eq!(copy.rows[0].iter().map(|c| &*c.display).collect::<Vec<_>>(), ["3", "3", "Part", "*"]);
}

#[test]
fn a_merged_cell_is_filled_over_all_its_columns() {
    let fc = fonts();
    let merge = r#"<mergeCells><mergeCell ref="A1:C1"/></mergeCells>"#;
    let texts = texts(&sheet(50.0, &[(MONEY, "")], &cell("A1", 1, "5"), merge), &fc);
    assert_eq!(said(&texts), ["$", "5.00"]);
    assert!(texts[0].x < 10.0 && near(texts[1].x + wide("5.00", &fc), 147.0 - wide(")", &fc)), "{texts:?}");
}

/// A cell gives up its margin first, then the blanks, and then the number shows no
/// more. Columns that Excel fitted to such numbers have the room for all: these
/// widths are from public files.
#[test]
fn pound_signs_show_only_where_the_number_itself_has_no_room() {
    let fc = fonts();
    let euro = r#"_-* #,##0\ _€_-;\-* #,##0\ _€_-;_-* "-"??\ _€_-;_-@_-"#;
    for (width, code, value, shown) in [(84.0, euro, "6252068", "6,252,068 "), (91.0, euro, "14247250", "14,247,250 "), (84.0, r##""$"#,##0_);[Red]\("$"#,##0\)"##, "13114909", "$13,114,909")] {
        let texts = texts(&sheet(width, &[(code, "")], &cell("A1", 1, value), ""), &fc);
        assert_eq!(said(&texts), [shown]);
        assert!(texts[0].x + wide(shown, &fc) < width - 5.0, "the blank at the right is there: {texts:?}");
    }
    let show = |width| texts(&sheet(width, &[("_W0.00_W", "")], &(cell("A1", 1, "5") + &cell("B1", 0, "1")), ""), &fc);
    let (digits, blank) = (wide("5.00", &fc), wide("W", &fc));
    let end = |texts: &[Text]| texts[0].x + digits;
    assert!(near(end(&show(66.0)), 63.0 - blank));
    let bare = show(30.0);
    assert_eq!(said(&bare), ["5.00", "1"]);
    assert!(near(end(&bare), 27.0), "without the blanks: {bare:?}");
    assert_eq!(said(&show(23.0)), ["##", "1"]);
}

/// A text has the blanks of its format too, where it stands on one line. Declared:
/// where it wraps, each is a space in its first and in its last line.
#[test]
fn a_text_has_the_blanks_of_its_format() {
    let fc = fonts();
    let codes = [("0;0;0;_W@_W", ""), ("0;0;0;_W@_W", r#"horizontal="right""#), ("0;0;0;_W@_W", r#"wrapText="1""#)];
    let cells = [cell("A1", 1, "over the next"), cell("D1", 2, "end"), cell("F1", 3, "word")].concat();
    let texts = texts(&sheet(50.0, &codes, &cells, ""), &fc);
    assert_eq!(said(&texts), ["over the next", "end", " word"]);
    let blank = wide("W", &fc);
    assert!(near(texts[0].x, 3.0 + blank) && near(texts[1].x + wide("end", &fc), 197.0 - blank), "{texts:?}");
}

/// "[Red][<=100];[Blue][>100]". The colour of a section goes before that of the
/// font, and a section without one leaves it.
#[test]
fn a_section_has_its_own_colour() {
    let fc = fonts();
    let styles = r##"<numFmts>
        <numFmt numFmtId="170" formatCode="0;[Red]-0;0;[Blue]@"/><numFmt numFmtId="171" formatCode="[Color3]0;[Color 4]-0;[Color57]0"/>
        <numFmt numFmtId="172" formatCode="[Magenta][&lt;=100]0;[Cyan][&gt;100]0"/></numFmts>
      <fonts><font><sz val="11"/><color rgb="FF123456"/><name val="Calibri"/></font></fonts>
      <cellXfs><xf/><xf numFmtId="170"/><xf numFmtId="170"><alignment wrapText="1"/></xf><xf numFmtId="171"/><xf numFmtId="172"/></cellXfs>
      <colors><indexedColors>COLORS</indexedColors></colors>"##;
    // Its own colour for each place, so that 2, a red by name, is another one.
    let colors: String = (0..64).map(|i| format!(r#"<rgbColor rgb="FF0000{i:02X}"/>"#)).collect();
    let cells = [
        ("A1", 1, "5"), ("B1", 1, "-5"), ("C1", 1, "text"), ("D1", 2, "wraps"), ("E1", 3, "1"), ("F1", 3, "-1"), ("G1", 3, "0"),
        ("H1", 4, "100"), ("I1", 4, "101"), ("J1", 1, "-123456789012"),
    ];
    let cells: String = cells.into_iter().map(|(at, s, v)| cell(at, s, v)).collect();
    let r = open(&styles.replace("COLORS", &colors), &format!(r#"<sheetData><row r="1">{cells}</row></sheetData>"#));
    let texts = texts(&r, &fc);
    let colors: Vec<_> = texts.iter().map(|t| (t.text.as_str(), t.color.as_str())).collect();
    let (font, red, blue) = ("#123456", "#FF0000", "#0000FF");
    assert_eq!(colors[..4], [("5", font), ("-5", red), ("text", blue), ("wraps", blue)]);
    assert_eq!(colors[4..7], [("1", "#00000A"), ("-1", "#00000B"), ("0", font)]);
    assert_eq!(colors[7..9], [("100", "#FF00FF"), ("101", "#00FFFF")]);
    assert!(colors[9].0.starts_with("##") && colors[9].1 == red, "{colors:?}");
}

/// Widths and codes come from files. Nothing takes long or much memory.
#[test]
fn an_odd_filling_is_harmless() {
    let fc = fonts();
    let merge = r#"<mergeCells><mergeCell ref="A1:XFD1"/></mergeCells>"#;
    let wide_col = r#"<c r="A1" s="1"><v>3</v></c>"#;
    let most = |code: &str| {
        let views = views(&sheet(1780.0, &[(code, "")], wide_col, merge), &fc);
        views.into_iter().flat_map(|view| view.texts).map(|t| t.text.chars().count()).max()
    };
    assert_eq!(most("0*."), Some(1024));
    for none in ["0*\u{200b}", "0* ", "0*\u{a0}"] {
        assert_eq!(most(none), Some(1), "{none:?}");
    }
    assert_eq!(most(&format!("0{}", "_W".repeat(200))), Some(1));
    assert_eq!(most("_W_W;;;"), None, "blanks alone draw nothing");
    // And as a text that runs over the next cells.
    let r = sheet(10.0, &[("0;0;0;_W_W", "")], &cell("A1", 1, "gone"), "");
    assert!(texts(&r, &fc).is_empty());
}

/// Copied, searched and read out as before: a space for a blank.
#[test]
fn what_is_copied_searched_and_read_out_stays_readable() {
    let (r, fc) = (sheet(100.0, &[(MONEY, "")], &cell("A1", 1, "-1234.5"), ""), fonts());
    let copy = r.extract_cell_range(0, CellRange { r0: 1, c0: 1, r1: 1, c1: 1 }, &fc).expect("a copy");
    assert_eq!(&*copy.rows[0][0].display, " $(1,234.50)");
    let any_case = SearchOpts { case_sensitive: false, whole_word: false, workbook: false };
    assert_eq!(r.search_sheet(0, "$(1,234", any_case, &fc).len(), 1);
    assert_eq!(r.grid_cell_at(0, 35.0, 25.0, 0.0, 0.0, &fc).expect("a cell").1, "-1234.5");
}
