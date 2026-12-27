//! The marks on the text of a cell: lines under it (§18.4.13) and through it
//! (§18.4.10), and raised or lowered text (§18.4.14). On the grid and on paper.

use crate::engine::fonts::{font_metrics, FaceCache, FontCache};
use crate::engine::paint::{SCRIPT_SCALE, STRIKE_RISE, UNDERLINE_DROP};
use crate::sml::SmlRenderer;

use super::fit_tests::fonts;
use super::look_tests::{open, views, Text, NS};
use super::{build_xlsx, CONTENT_TYPES, ROOT_RELS, WORKBOOK, WORKBOOK_RELS};

/// The marks of the fonts 1 to 9, which the formats 1 to 9 name. Font 0 has none.
const MARKS: [&str; 9] = [
    "<u/>",
    r#"<u val="double"/>"#,
    r#"<u val="singleAccounting"/>"#,
    r#"<u val="doubleAccounting"/>"#,
    "<strike/>",
    r#"<vertAlign val="superscript"/>"#,
    r#"<vertAlign val="subscript"/>"#,
    r#"<strike/><u/><vertAlign val="superscript"/>"#,
    r#"<strike val="0"/><u val="none"/><vertAlign val="baseline"/>"#,
];

/// Calibri 11 is so many pixels high.
const EM: f64 = 11.0 * 96.0 / 72.0;

/// The texts and the red lines of row 1, as x, y, width and height, alike in both
/// views. `xf` is what else the formats 1 to 9 have, `row` the attributes and the
/// cells of the row, whose columns are `width` pixels wide. All text is red.
fn drawn(width: f64, xf: &str, row: &str, rest: &str, fc: &FontCache) -> (Vec<Text>, Vec<(f64, f64, f64, f64)>) {
    let font = |marks: &str| format!(r#"<font>{marks}<sz val="11"/><color rgb="FFFF0000"/><name val="Calibri"/></font>"#);
    let formats: String = (1..=9).map(|i| format!(r#"<xf fontId="{i}" {xf}</xf>"#)).collect();
    let styles = format!(
        r#"<numFmts><numFmt numFmtId="170" formatCode="_(&quot;$&quot;* 0_)"/></numFmts><fonts>{}{}</fonts><cellXfs><xf/>{formats}</cellXfs>"#,
        font(""),
        MARKS.map(font).concat()
    );
    let cols = format!(r#"<cols><col min="1" max="9" width="{}" customWidth="1"/></cols>"#, width / 7.0);
    let r = open(&styles, &format!(r#"{cols}<sheetData><row r="1" {row}</row></sheetData>{rest}"#));
    let [grid, paper] = views(&r, fc).map(|view| {
        let red = view.marks.into_iter().filter(|(color, _)| color == "#FF0000").map(|(_, mark)| mark);
        (view.texts, red.collect::<Vec<_>>())
    });
    assert_eq!(grid, paper);
    grid
}

/// A cell with a text or a number in the font `s`.
fn cell(at: &str, s: usize, value: &str) -> String {
    let kind = if value.parse::<f64>().is_ok() { "n" } else { "str" };
    format!(r#"<c r="{at}" s="{s}" t="{kind}"><v>{value}</v></c>"#)
}

/// How wide a text is drawn in Calibri of a size.
fn wide(text: &str, pt: f64, fc: &FontCache) -> f64 {
    FaceCache::new().shape(text, fc.resolve("Calibri", 400, false).expect("the font"), pt).expect("a run").total_advance
}

/// "The underline is drawn through the descenders of characters such as g and p",
/// those for accounting "under the descenders" (§18.18.85), and strike "through the
/// horizontal middle of the text" (§18.4.10).
#[test]
fn lines_stand_where_the_standard_has_them() {
    let fc = fonts();
    let m = font_metrics(fc.resolve("Calibri", 400, false).expect("the font"), 11.0);
    let lines = |s: usize| {
        let (texts, lines) = drawn(80.0, ">", &format!(r#"ht="30">{}"#, cell("A1", s, "gap")), "", &fc);
        let long = if matches!(s, 3 | 4) { 74.0 } else { wide("gap", 11.0, &fc).round() };
        for &(x, _, w, h) in &lines {
            assert_eq!((x, w, h), (3.0, long, 1.0), "as long as the text, those for accounting as the cell");
        }
        (texts[0].y, lines.into_iter().map(|line| line.1).collect::<Vec<_>>())
    };
    let near = |y: f64, line: f64| (y + 0.5 - line).abs() <= 0.51;
    let (base, one) = lines(1);
    assert!(one.len() == 1 && near(one[0], base + UNDERLINE_DROP * EM) && one[0] < base + m.descent, "{base} {one:?}");
    let (base, two) = lines(2);
    assert!(two.len() == 2 && two[0] == one[0] && two[1] == two[0] + 2.0, "{base} {two:?}");
    for (s, count) in [(3, 1), (4, 2)] {
        let (base, under) = lines(s);
        assert_eq!(under.len(), count);
        assert!(under[0] + 0.01 >= (base + m.descent - 0.5) && under[count - 1] + 1.0 <= 40.01, "in the cell: {base} {under:?}");
    }
    let (base, strike) = lines(5);
    assert!(strike.len() == 1 && near(strike[0], base - STRIKE_RISE * EM), "{base} {strike:?}");
    assert_eq!(lines(9).1, [0.0; 0]);
}

/// Seen in Excel for Mac for a text in its cell. A number has it from its sign to its
/// last digit, and a text over other cells under all of it, which was not seen.
#[test]
fn an_accounting_underline_of_a_text_is_as_long_as_its_cell() {
    let fc = fonts();
    let line = |xf: &str, value: &str| {
        let (_, lines) = drawn(80.0, xf, &format!(r#"ht="30">{}"#, cell("A1", 3, value)), "", &fc);
        (lines[0].0, lines[0].0 + lines[0].2)
    };
    assert_eq!(line(r#"><alignment horizontal="right"/>"#, "gap"), (3.0, 77.0));
    assert_eq!(line(r#"><alignment horizontal="center"/>"#, "gap"), (3.0, 77.0));
    assert_eq!(line(">", "12"), (77.0 - wide("12", 11.0, &fc).round(), 77.0));
    let long = "a text for more cells than one";
    assert_eq!(line(">", long), (3.0, 3.0 + wide(long, 11.0, &fc).round()));
}

/// Each line of a text has its own, and no blank at its end.
#[test]
fn lines_follow_the_text() {
    let fc = fonts();
    let row = |s, value| format!(r#"ht="60">{}"#, cell("A1", s, value));
    let (texts, lines) = drawn(50.0, r#"><alignment wrapText="1"/>"#, &row(1, "over three lines"), "", &fc);
    assert_eq!((texts.len(), lines.len()), (3, 3));
    for (text, line) in texts.iter().zip(&lines) {
        assert_eq!((line.0, line.2), (3.0, wide(text.text.trim_end(), 11.0, &fc).round()), "{text:?}");
    }
    // Over the empty cells beside it, and in the middle of a merged one.
    let (_, lines) = drawn(20.0, ">", &row(1, "a text for more cells"), "", &fc);
    assert_eq!(lines[0].2, wide("a text for more cells", 11.0, &fc).round());
    let merge = r#"<mergeCells><mergeCell ref="A1:C1"/></mergeCells>"#;
    let (texts, lines) = drawn(40.0, r#"><alignment horizontal="center"/>"#, &row(1, "title"), merge, &fc);
    assert!((lines[0].0 - texts[0].x).abs() <= 0.5 && texts[0].x > 40.0);
    // Pound signs are a text like others.
    let (texts, lines) = drawn(30.0, r#"numFmtId="1">"#, &row(1, "123456789"), "", &fc);
    assert!(texts[0].text.starts_with("##") && lines.len() == 1, "{texts:?}");
}

/// From the `$` to the last digit without a gap, and not under the blanks that
/// the format leaves at both ends.
#[test]
fn money_has_one_line_under_all_of_it() {
    let fc = fonts();
    let (texts, lines) = drawn(100.0, r#"numFmtId="170">"#, &format!(r#"ht="30">{}"#, cell("A1", 1, "5")), "", &fc);
    assert_eq!(texts.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["$", "5"]);
    let &[(x, _, w, _)] = &lines[..] else { panic!("{lines:?}") };
    assert!((x - texts[0].x).abs() <= 0.5 && (x + w - (97.0 - wide(")", 11.0, &fc))).abs() <= 1.0, "{texts:?} {lines:?}");
}

/// "Shall reduce the font size". The line keeps its height, so that a raised text
/// stands beside others.
#[test]
fn raised_and_lowered_text_is_small_and_off_the_baseline() {
    let fc = fonts();
    let cells = [(0, "x2"), (6, "x2"), (7, "x2"), (8, "x2"), (9, "x2")].into_iter().zip(["A1", "B1", "C1", "D1", "E1"]);
    let row: String = cells.map(|((s, value), at)| cell(at, s, value)).collect();
    let (texts, lines) = drawn(60.0, ">", &format!(r#"ht="30">{row}"#), "", &fc);
    let [plain, up, down, all, none] = &texts[..] else { panic!("{texts:?}") };
    let small = SCRIPT_SCALE * EM;
    assert!(up.font.contains("6.41") && down.font == up.font && all.font == up.font, "{}", up.font);
    assert!((plain.y - up.y - 0.5 * small).abs() < 0.01 && (down.y - plain.y - 0.25 * small).abs() < 0.01);
    assert_eq!((none.y, &none.font), (plain.y, &plain.font));
    // Its lines are those of a small text where it stands.
    let [under, through] = &lines[..] else { panic!("{lines:?}") };
    assert!(under.1 > all.y - 0.5 && through.1 < all.y && under.1 < plain.y, "{all:?} {lines:?}");
    // A raised number needs less room, and has not to give way to pound signs.
    let digits = "1234567890";
    let width = (wide(digits, 11.0 * SCRIPT_SCALE, &fc) + 6.0).ceil();
    let (texts, _) = drawn(width, r#"numFmtId="1">"#, &format!(r#"ht="30">{}{}"#, cell("A1", 6, digits), cell("B1", 1, digits)), "", &fc);
    assert!(texts[0].text == digits && texts[1].text.starts_with("##"), "{texts:?}");
}

/// A footnote whose number alone is raised: its cell has the font of the number,
/// and the words have their own (§18.4.4). They are not raised, nor does a line go
/// under all for one word. Its row is as high as its lines in full size. A note without
/// fonts of its own has the marks of its cell on all of it.
#[test]
fn a_mark_of_the_first_word_is_not_on_the_whole_text() {
    let fc = fonts();
    let note = "(1) a note that takes some lines in its cell";
    let rich = |own: &str| format!(r#"<si><r><t xml:space="preserve">(1) </t></r><r>{own}<t>{}</t></r></si>"#, &note[4..]);
    let strings = format!(r#"<sst xmlns="{NS}">{}{}</sst>"#, rich(r#"<rPr><sz val="11"/><rFont val="Calibri"/></rPr>"#), rich(""));
    let font = r#"<sz val="11"/><name val="Calibri"/></font>"#;
    let styles = format!(
        r#"<styleSheet xmlns="{NS}"><fonts><font>{font}<font><u/><strike/><vertAlign val="superscript"/>{font}</fonts><cellXfs><xf/><xf fontId="1"><alignment wrapText="1"/></xf></cellXfs></styleSheet>"#
    );
    let sheet = format!(
        r#"<worksheet xmlns="{NS}"><cols><col min="1" max="1" width="10" customWidth="1"/></cols><sheetData><row r="1"><c r="A1" s="1" t="s"><v>0</v></c></row><row r="2"><c r="A2" s="1" t="s"><v>1</v></c></row></sheetData></worksheet>"#
    );
    let r = SmlRenderer::from_xlsx(build_xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("xl/workbook.xml", WORKBOOK),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS),
        ("xl/styles.xml", &styles),
        ("xl/sharedStrings.xml", &strings),
        ("xl/worksheets/sheet1.xml", &sheet),
    ]))
    .map(super::as_on_screen)
    .expect("from_xlsx");
    for view in views(&r, &fc) {
        let last = view.texts.iter().rposition(|t| t.font.contains(" 11pt ")).expect("words");
        let (mixed, plain) = view.texts.split_at(last + 1);
        assert!(mixed.len() > plain.len() && !plain.is_empty(), "{:?}", view.texts);
        let words = mixed.iter().map(|t| t.text.trim_end()).collect::<Vec<_>>().join(" ");
        assert_eq!(words, note);
        let [number, first, ..] = mixed else { panic!("{mixed:?}") };
        assert!(number.text == "(1) " && number.font == plain[0].font && number.y < first.y - 3.0, "{mixed:?}");
        assert!(first.y > 12.0 && mixed[1..].iter().all(|t| t.font.contains(" 11pt ")), "its row has room for all lines: {mixed:?}");
        // One under and one through the number, and each line of the second note.
        assert_eq!(view.marks.iter().filter(|(color, _)| color == "#000000").count(), 2 * (1 + plain.len()));
        let below = mixed.iter().map(|t| t.y).fold(0.0, f64::max);
        assert!(plain[0].y > below && below - first.y > 15.0 * (mixed.len() - 2) as f64, "{:?}", view.texts);
    }
}
