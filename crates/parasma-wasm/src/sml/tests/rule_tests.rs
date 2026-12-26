//! The rules of a sheet (§18.3.1.10): which cells meet those that go by what the cell itself
//! holds, in which order they count, and what their formats (§18.8.14) give a cell.

use std::fmt::Write;

use crate::engine::fonts::FontCache;
use crate::sml::grid::SheetPage;
use crate::sml::reads::Reads;
use crate::sml::SmlRenderer;
use crate::SearchOpts;

use super::calibri_font_cache;
use super::look_tests::{open, views, Drawn};

/// The size of a cell where the file names none.
const CELL: (f64, f64) = (61.0, 20.0);
pub(super) const PAPER: &str = "#ffffff";
pub(super) const YELLOW: &str = "#FFFF00";
pub(super) const RED: &str = "#FF0000";
pub(super) const GREEN: &str = "#00FF00";

/// What a style sheet has. Format 1 has a yellow fill, 2 a thin blue box, and 3 two decimal
/// places. The differential formats are 0, a red fill, 1, a green fill with blue text, 2, bold
/// text, and then `dxfs`.
pub(super) fn styles(dxfs: &str) -> String {
    let box_ = ["left", "right", "top", "bottom"].map(|side| format!(r#"<{side} style="thin"><color rgb="FF0000FF"/></{side}>"#)).concat();
    let fill = |color: &str| format!(r#"<fill><patternFill><bgColor rgb="FF{color}"/></patternFill></fill>"#);
    let first = format!(r#"<dxf>{}</dxf><dxf><font><color rgb="FF0000FF"/></font>{}</dxf><dxf><font><b/></font></dxf>"#, fill("FF0000"), fill("00FF00"));
    format!(
        r#"<fonts><font><sz val="11"/><name val="Calibri"/></font></fonts><fills><fill/><fill/><fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/></patternFill></fill></fills><borders><border/><border>{box_}</border></borders><cellXfs><xf/><xf fillId="2"/><xf borderId="1"/><xf numFmtId="2"/></cellXfs><dxfs>{first}{dxfs}</dxfs>"#
    )
}

fn book(dxfs: &str, sheet: &str) -> SmlRenderer {
    open(&styles(dxfs), sheet)
}

/// A `<conditionalFormatting>` with one rule.
pub(super) fn rule(sqref: &str, attributes: &str, formulas: &[&str]) -> String {
    let formulas: String = formulas.iter().map(|formula| format!("<formula>{formula}</formula>")).collect();
    format!(r#"<conditionalFormatting sqref="{sqref}"><cfRule {attributes}>{formulas}</cfRule></conditionalFormatting>"#)
}

/// The rules that stand in the part that Excel 2010 added, each block with its cells.
pub(super) fn newer_rules(blocks: &[(&str, &str)]) -> String {
    let blocks: String = blocks.iter().map(|(sqref, rules)| format!("<x14:conditionalFormatting>{rules}<xm:sqref>{sqref}</xm:sqref></x14:conditionalFormatting>")).collect();
    format!(
        r#"<extLst><ext xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main" xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main"><x14:conditionalFormattings>{blocks}</x14:conditionalFormattings></ext></extLst>"#
    )
}

/// The cells from A on that are to be in a row, as the file has them: their type and value, or
/// what stands in the place of a value from an `<f` on. `None` is not there.
pub(super) fn cells(row: usize, contents: &[Option<(&str, &str)>]) -> String {
    let mut xml = format!(r#"<row r="{row}">"#);
    for (column, content) in ('A'..).zip(contents) {
        let Some((kind, content)) = content else { continue };
        let content = match *kind {
            "inlineStr" => format!(r#"<is><t xml:space="preserve">{content}</t></is>"#),
            _ if content.starts_with("<f") => content.to_string(),
            _ => format!("<v>{content}</v>"),
        };
        write!(xml, r#"<c r="{column}{row}" t="{kind}">{content}</c>"#).expect("a string");
    }
    xml + "</row>"
}

/// What shows in a cell, away from its text and its edges.
pub(super) fn ground(view: &Drawn, column: u32, row: u32) -> &str {
    view.at((f64::from(column) - 0.5) * CELL.0, (f64::from(row) - 0.8) * CELL.1)
}

/// Checks on the grid and on paper which cells of each row a rule of its own colours.
/// `rules` has the attributes of each, its formulas and the cells that meet it.
pub(super) fn check(contents: &[Option<(&str, &str)>], rules: &[(&str, &[&str], &str)]) {
    let fc = calibri_font_cache();
    let last = ('A'..).nth(contents.len() - 1).expect("a column");
    let mut sheet = String::from("<sheetData>");
    let mut blocks = String::new();
    for (row, (attributes, formulas, _)) in (1..).zip(rules) {
        sheet += &cells(row, contents);
        let formulas: Vec<_> = formulas.iter().map(|formula| formula.replace("$", &row.to_string())).collect();
        let formulas: Vec<_> = formulas.iter().map(String::as_str).collect();
        blocks += &rule(&format!("A{row}:{last}{row}"), &format!(r#"dxfId="0" priority="{row}" {attributes}"#), &formulas);
    }
    let r = book("", &format!("{sheet}</sheetData>{blocks}"));
    for (view, name) in views(&r, &fc).iter().zip(["grid", "paper"]) {
        for (row, (attributes, formulas, expected)) in (1..).zip(rules) {
            let met: String = (1..=contents.len() as u32).map(|column| if ground(view, column, row) == RED { '#' } else { '.' }).collect();
            assert_eq!(met, *expected, "{attributes} {formulas:?} on {name}");
        }
    }
}

pub(super) fn text(text: &str) -> Option<(&str, &str)> {
    Some(("inlineStr", text))
}

/// As Excel for Mac has it: a number is less than a text and a text less than a truth value,
/// an error meets nothing, and an empty cell is 0, no text or FALSE.
#[test]
fn a_comparison_goes_by_what_a_cell_holds() {
    let contents = [
        Some(("n", "1")), Some(("n", "5")), Some(("n", "9")), text("a"), text("B"), text("c"),
        Some(("b", "0")), Some(("b", "1")), Some(("e", "#N/A")), None, Some(("n", "7e300")),
    ];
    let is = |operator: &str| format!(r#"type="cellIs" operator="{operator}""#);
    let names = ["lessThan", "lessThanOrEqual", "equal", "notEqual", "greaterThanOrEqual", "greaterThan", "between", "notBetween"];
    let [less, at_most, equal, other, at_least, more, between, outside] = &names.map(is);
    check(&contents, &[
        (less, &["5"], "#........#."),
        (at_most, &["5"], "##.......#."),
        (equal, &["5"], ".#........."),
        (other, &["5"], "#.######.##"),
        (at_least, &["5"], ".#######..#"),
        (more, &["5"], "..######..#"),
        (between, &["5", "9"], ".##........"),
        (between, &["9", "5"], ".##........"),
        (outside, &["9", "5"], "#..#####.##"),
        (less, &["\"b\""], "####.....##"),
        (equal, &["\"b\""], "....#......"),
        (other, &["\"b\""], "####.###.##"),
        (more, &["\"b\""], ".....###..."),
        (between, &["\"b\"", "\"A\""], "...##......"),
        (between, &["5", "\"b\""], ".####.....#"),
        (equal, &["FALSE"], "......#..#."),
        (equal, &["true"], ".......#..."),
        (less, &["TRUE"], "#######..##"),
        (equal, &["0"], ".........#."),
        (equal, &["\"\""], ".........#."),
        (more, &["-1.5E+1"], "########.##"),
    ]);
}

/// As Excel for Mac has it: `*`, `?` and `~` count where a text is looked for anywhere and
/// not at its start or its end, and an error is no text and is not blank.
#[test]
fn a_text_is_looked_for_in_what_a_cell_reads() {
    let contents = [
        text("Apple pie"), text("pineapple"), text("a*b"), text("axxb"), text(""), Some(("n", "123")),
        Some(("b", "1")), Some(("e", "#N/A")), None, text("  "), text("&quot;"),
    ];
    let is = |kind: &str| format!(r#"type="{kind}" text="xxb""#);
    let names = ["containsText", "notContainsText", "beginsWith", "endsWith", "containsBlanks", "notContainsBlanks", "containsErrors", "notContainsErrors"];
    let [has, has_not, begins, ends, blank, not_blank, error, no_error] = &names.map(is);
    check(&contents, &[
        // What the formula says counts, not `@text`.
        (has, &["NOT(ISERROR(SEARCH(\"apple\",A$)))"], "##........."),
        (has, &["NOT(ISERROR(SEARCH(\"a*b\",A$)))"], "..##......."),
        (has, &["NOT(ISERROR(SEARCH(\"a~*b\",A$)))"], "..#........"),
        (has, &["NOT(ISERROR(SEARCH(\"p?e*e\",A$)))"], "#.........."),
        (has, &["NOT(ISERROR(SEARCH(\"?\",A$)))"], "####.##..##"),
        (has, &["NOT(ISERROR(SEARCH(\"2\",A$)))"], ".....#....."),
        (has, &["NOT(ISERROR(SEARCH(\"ru\",A$)))"], "......#...."),
        (has, &["NOT(ISERROR(SEARCH(\"\"\"\",A$)))"], "..........#"),
        (has_not, &["ISERROR(SEARCH(\"apple\",A$))"], "..#########"),
        (begins, &["LEFT(A$,LEN(\"APPLE\"))=\"APPLE\""], "#.........."),
        (begins, &["LEFT(A$,2)=\"a*\""], "..#........"),
        (begins, &["LEFT(A$, 1)=&#34;1&#34;"], ".....#....."),
        (ends, &["RIGHT(A$,LEN(\"B\"))=\"B\""], "..##......."),
        (ends, &["RIGHT(A$,3)=\"ple\""], ".#........."),
        (blank, &["LEN(TRIM(A$))=0"], "....#...##."),
        (not_blank, &["LEN(TRIM(A$))&gt;0"], "####.###..#"),
        (error, &["ISERROR(A$)"], ".......#..."),
        (no_error, &["NOT(ISERROR(A$))"], "#######.###"),
        // Without a formula there is only `@text`. Excel for Mac shows no such rule.
        (has, &[], "...#......."),
    ]);
}

/// Nobody can say whether a formula whose result the file does not store meets a rule. One
/// that has an empty text for a result does as any empty text.
#[test]
fn a_formula_without_a_stored_result_meets_no_rule() {
    let contents = [
        Some(("n", "<f>B1</f>")), Some(("str", "<f>B1</f>")), Some(("n", "<f>B1</f><v/>")), Some(("n", "<f>B1</f><v></v>")),
        Some(("n", r#"<f t="shared" ref="A1:E1" si="0">B1</f>"#)), Some(("n", r#"<f t="shared" si="0"/>"#)),
        Some(("n", r#"<f t="array" ref="G1">B1</f>"#)), Some(("e", "<f>B1</f>")),
        Some(("str", "<f>B1</f><v></v>")), None, Some(("n", "<f>B1</f><v>0</v>")),
    ];
    let is = |operator: &str| format!(r#"type="cellIs" operator="{operator}""#);
    let [equal, less, more, other] = &["equal", "lessThan", "greaterThan", "notEqual"].map(is);
    check(&contents, &[
        (equal, &["0"], ".........##"),
        (less, &["50"], ".........##"),
        (more, &["-1"], "........###"),
        (other, &["7"], "........###"),
        (equal, &["\"\""], "........##."),
        (r#"type="containsBlanks""#, &["LEN(TRIM(A$))=0"], "........##."),
        (r#"type="notContainsBlanks""#, &["LEN(TRIM(A$))&gt;0"], "..........#"),
        (r#"type="notContainsErrors""#, &["NOT(ISERROR(A$))"], "........###"),
        (r#"type="notContainsText""#, &["ISERROR(SEARCH(\"a\",A$))"], "........###"),
        (r#"type="beginsWith""#, &["LEFT(A$,1)=\"0\""], "..........#"),
    ]);

    // The rule that says to stop could be met, or the weaker one. Of a merged region it is the
    // first cell that counts.
    let stops = rule("A1:D3", r#"type="cellIs" operator="equal" dxfId="2" priority="1" stopIfTrue="1""#, &["7"]);
    let blocks = stops + &rule("A1:D3", r#"type="notContainsErrors" dxfId="0" priority="2""#, &[]);
    let sheet = r#"<sheetData><row r="1"><c r="A1"><f>B1</f></c><c r="B1"><f>C1</f><v>5</v></c></row><row r="2"><c r="B2"><f>C1</f></c></row><row r="3"><c r="C3"><v>5</v></c></row></sheetData><mergeCells><mergeCell ref="B2:C3"/></mergeCells>"#;
    let fc = calibri_font_cache();
    for view in views(&book("", &format!("{sheet}{blocks}")), &fc) {
        let row = |row| [1, 2, 3].map(|column| ground(&view, column, row));
        assert_eq!([row(1), row(2), row(3)], [[PAPER, RED, RED], [RED, PAPER, PAPER], [RED, PAPER, PAPER]]);
    }
}

#[test]
fn numbers_are_compared_by_fifteen_digits() {
    let contents = [Some(("n", "0.30000000000000004")), Some(("n", "0.3000000000001")), Some(("n", "1234567890123456"))];
    check(&contents, &[
        (r#"type="cellIs" operator="equal""#, &["0.3"], "#.."),
        (r#"type="cellIs" operator="greaterThan""#, &["0.3"], ".##"),
        (r#"type="cellIs" operator="equal""#, &["1234567890123457"], "..#"),
    ]);
}

/// The fill, the colour of the text and whether it is bold, of cells in column A that hold 5.
fn looks(dxfs: &str, blocks: &str, rows: usize) -> Vec<(String, String, bool)> {
    let fc = calibri_font_cache();
    let rows: String = (1..=rows).map(|row| format!(r#"<row r="{row}"><c r="A{row}" s="1"><v>5</v></c></row>"#)).collect();
    let r = book(dxfs, &format!("<sheetData>{rows}</sheetData>{blocks}"));
    let look = |view: &Drawn| -> Vec<_> {
        let look = |(row, text): (u32, &super::look_tests::Text)| (ground(view, 1, row).to_string(), text.color.clone(), text.font.contains("bold"));
        (1..).zip(view.texts.iter().filter(|text| text.text == "5")).map(look).collect()
    };
    let [grid, paper] = views(&r, &fc).map(|view| look(&view));
    assert_eq!(grid, paper);
    grid
}

/// The rules of a cell by their priority, whatever their place in the file: each gives the
/// parts that no stronger one has, until one that is met says to stop.
#[test]
fn stronger_rules_go_first_and_part_by_part() {
    let is = |row: usize, dxf: &str, priority: i32, more: &str| {
        rule(&format!("A{row}"), &format!(r#"type="cellIs" operator="equal" {dxf} priority="{priority}" {more}"#), &["5"])
    };
    let (red, green, bold) = (r#"dxfId="0""#, r#"dxfId="1""#, r#"dxfId="2""#);
    let blocks = [
        is(1, green, 20, "") + &is(1, red, 10, "") + &is(1, bold, 30, ""),
        is(2, green, 2, "") + &is(2, red, 3, ""),
        // The first of two in the file, as in Excel for Mac.
        is(3, red, 1, "") + &is(3, green, 1, ""),
        is(4, red, 0, "") + &is(4, green, -1, ""),
        // To stop is for the weaker ones, and only if the rule is met. It needs no format.
        is(5, bold, 1, r#"stopIfTrue="1""#) + &is(5, red, 2, ""),
        rule("A6", r#"type="cellIs" operator="equal" dxfId="2" priority="1" stopIfTrue="1""#, &["6"]) + &is(6, red, 2, ""),
        is(7, "", 1, r#"stopIfTrue="true""#) + &is(7, red, 2, ""),
        // A format that is not there says nothing.
        is(8, r#"dxfId="77""#, 1, "") + &is(8, red, 2, ""),
    ];
    let looks = looks("", &blocks.concat(), 8);
    let expected = [
        (RED, "#0000FF", true),
        (GREEN, "#0000FF", false),
        (RED, "#0000FF", false),
        (GREEN, "#0000FF", false),
        (YELLOW, "#000000", true),
        (RED, "#000000", false),
        (YELLOW, "#000000", false),
        (RED, "#000000", false),
    ];
    for (row, (look, expected)) in (1..).zip(looks.iter().zip(expected)) {
        assert_eq!((look.0.as_str(), look.1.as_str(), look.2), expected, "row {row}");
    }
}

/// A rule that lacks what it needs shows nothing, as a comparison without a formula does in
/// Excel for Mac, and stops no weaker one.
#[test]
fn a_rule_that_lacks_something_harms_nothing() {
    let lacking: [(&str, &[&str]); 9] = [
        (r#"type="cellIs" operator="equal""#, &[]),
        (r#"type="cellIs" operator="notEqual""#, &[" "]),
        (r#"type="cellIs""#, &["5"]),
        (r#"type="cellIs" operator="between""#, &["1"]),
        (r#"type="cellIs" operator="notBetween""#, &["", "9"]),
        (r#"type="expression""#, &[]),
        (r#"type="containsText""#, &[]),
        (r#"type="endsWith""#, &[""]),
        ("", &["TRUE"]),
    ];
    let weaker = |row: usize| rule(&format!("A{row}"), r#"type="cellIs" operator="equal" dxfId="1" priority="2""#, &["5"]);
    let first = r#"dxfId="0" priority="1" stopIfTrue="1""#;
    let blocks: String = (1..)
        .zip(lacking)
        .map(|(row, (attributes, formulas))| rule(&format!("A{row}"), &format!("{first} {attributes}"), formulas) + &weaker(row))
        .collect();
    for ((attributes, formulas), look) in lacking.iter().zip(looks("", &blocks, lacking.len())) {
        assert_eq!(look, (GREEN.to_string(), "#0000FF".to_string(), false), "{attributes} {formulas:?}");
    }
    // The text that is meant is enough.
    let by_text = rule("A1", &format!(r#"{first} type="endsWith" text="5""#), &[]) + &weaker(1);
    assert_eq!(looks("", &by_text, 1)[0].0, RED);
}

/// Weaker rules keep off what a rule that is not known would say something about, and all of
/// them if it says to stop. What the cell has of its own stays.
#[test]
fn a_rule_that_is_not_known_keeps_weaker_ones_from_its_parts() {
    let unknown = |row: usize, attributes: &str, formula: &str| {
        let all = r#"type="cellIs" operator="equal" priority="8" dxfId="1""#;
        let bold = r#"type="cellIs" operator="equal" priority="9" dxfId="2""#;
        let area = format!("A{row}");
        rule(&area, &format!(r#"priority="1" {attributes}"#), &[formula]) + &rule(&area, all, &["5"]) + &rule(&area, bold, &["5"])
    };
    let blocks = [
        unknown(1, r#"type="expression" dxfId="0""#, "COUNT(A1:A2)=0"),
        unknown(2, r#"type="cellIs" operator="lessThan" dxfId="0""#, "Total"),
        unknown(3, r#"type="expression" dxfId="0" stopIfTrue="1""#, "COUNT(A3)&gt;0"),
        unknown(4, r#"type="somethingNew" dxfId="0""#, "1"),
        unknown(5, r#"type="containsText" dxfId="0" text="5""#, "NOT(ISERROR(SEARCH(Total,A5)))"),
        // A scale without points is none, and icons say nothing of a format.
        unknown(6, r#"type="colorScale" dxfId="0" stopIfTrue="1""#, "1"),
        unknown(7, r#"type="iconSet" dxfId="0""#, "1"),
        // One that a stronger rule stands before takes nothing from that.
        unknown(8, r#"type="timePeriod" timePeriod="today" dxfId="0""#, "1").replace(r#"priority="1""#, r#"priority="10""#),
        // Without a format there is nothing to keep off, and with no weaker one it does nothing.
        unknown(9, r#"type="timePeriod" timePeriod="today""#, "1"),
        rule("A10", r#"type="timePeriod" timePeriod="today" priority="1" dxfId="0" stopIfTrue="1""#, &[]),
        unknown(11, r#"type="iconSet""#, "1"),
        // A line between the cells of a range says nothing of one.
        unknown(12, r#"type="expression" dxfId="3""#, "Total"),
        newer_rules(&[(
            "A11 C3",
            r#"<x14:cfRule type="expression" priority="1"><xm:f>Total</xm:f><x14:dxf/></x14:cfRule><x14:cfRule type="cellIs" priority="2" operator="equal"><xm:f>Total</xm:f><x14:dxf><font><color rgb="FF123456"/></font></x14:dxf></x14:cfRule>"#,
        )]),
    ];
    let between = ["vertical", "horizontal"].map(|side| format!(r#"<{side} style="thin"/>"#)).concat();
    let looks = looks(&format!("<dxf><border>{between}</border></dxf>"), &blocks.concat(), 12);
    let (kept, all) = ((YELLOW, "#0000FF", true), (GREEN, "#0000FF", true));
    let nothing = (YELLOW, "#000000", false);
    let expected = [kept, kept, nothing, kept, kept, all, all, all, all, nothing, (GREEN, "#000000", true), all];
    for (row, (look, expected)) in (1..).zip(looks.iter().zip(expected)) {
        assert_eq!((look.0.as_str(), look.1.as_str(), look.2), expected, "row {row}");
    }
}

/// What a differential format can say of a fill, as Excel for Mac reads it. The cells are
/// yellow by themselves.
#[test]
fn the_fill_of_a_rule_is_read_in_its_own_way() {
    let (front, ground) = (r#"<fgColor rgb="FF00FF00"/>"#, r#"<bgColor rgb="FFFF0000"/>"#);
    let fills = [
        (r#"<patternFill><bgColor rgb="FFFF0000"/></patternFill>"#.to_string(), RED),
        (format!(r#"<patternFill patternType="solid">{front}{ground}</patternFill>"#), RED),
        (format!(r#"<patternFill patternType="solid">{front}</patternFill>"#), YELLOW),
        (format!("<patternFill>{front}</patternFill>"), YELLOW),
        ("<patternFill/>".to_string(), YELLOW),
        (r#"<patternFill patternType="none"/>"#.to_string(), PAPER),
        (format!(r#"<patternFill patternType="none">{front}{ground}</patternFill>"#), PAPER),
        (String::new(), YELLOW),
    ];
    let dxfs: String = fills.iter().map(|(fill, _)| format!("<dxf><fill>{fill}</fill></dxf>")).collect();
    let blocks: String = (1..=fills.len())
        .map(|row| rule(&format!("A{row}"), &format!(r#"type="cellIs" operator="equal" dxfId="{}" priority="1""#, row + 2), &["5"]))
        .collect();
    for ((fill, expected), (color, ..)) in fills.iter().zip(looks(&dxfs, &blocks, fills.len())) {
        assert_eq!(color, *expected, "{fill}");
    }
}

fn first_page(r: &SmlRenderer, fc: &FontCache) -> SheetPage {
    r.paginate_all(fc).swap_remove(0)
}

/// The number format of a rule makes the text anew, and its font can be another one. The row
/// stays as high, and so does what the formula bar says the cell holds.
#[test]
fn a_rule_can_change_the_number_format_and_the_font() {
    let fc = calibri_font_cache();
    let dxfs = r#"<dxf><font><i/><strike/><u/><sz val="20"/><name val="Courier New"/></font><numFmt numFmtId="2" formatCode="0.000&quot;x&quot;"/></dxf><dxf><font><b val="0"/><i val="0"/><u val="none"/></font></dxf>"#;
    let block = rule("A1:B2", r#"type="cellIs" operator="lessThan" dxfId="3" priority="1""#, &["2"]);
    let r = book(
        dxfs,
        &format!(r#"<cols><col min="1" max="2" width="20"/></cols><sheetData><row r="1"><c r="A1" s="3"><v>1.5</v></c><c r="B1" s="3"><v>2.5</v></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>a</t></is></c></row></sheetData>{block}"#),
    );
    let page = first_page(&r, &fc);
    let [ruled, plain, text] = &page.cells[..] else { panic!("{:?}", page.cells) };
    assert_eq!((ruled.text.get().into_owned(), plain.text.get().into_owned(), text.text.get().into_owned()), ("1.500x".into(), "2.50".into(), "a".into()));
    let font = &ruled.look.font;
    assert_eq!((font.face.family.as_str(), font.face.size_pt), ("Courier New", 20.0));
    assert!(font.italic && font.strikethrough && !font.bold && font.underline != ooxml_sml::types::UnderlineStyle::None);
    assert_eq!((ruled.h, plain.look.font.face.size_pt), (CELL.1, 11.0));
    assert!(r.font_families().iter().any(|name| name == "Courier New"), "it is asked for with the fonts of cells");

    let bar = r.grid_cell_at(0, 60.0, 20.0, 0.0, 0.0, &fc).expect("a cell");
    assert_eq!(bar, ("A1".into(), "1.5".into(), "1.500x".into()), "what it holds and what it shows");
    let any_case = SearchOpts { case_sensitive: false, whole_word: false, workbook: false };
    assert_eq!((r.search_sheet(0, "1.50", any_case, &fc).len(), r.search_sheet(0, "1.500x", any_case, &fc).len()), (1, 0));
}

/// A rule for the first cell of a merged region is for all of it, lines and all, and one for
/// the cells under it is for none.
#[test]
fn a_merged_region_asks_the_rules_of_its_first_cell() {
    let fc = calibri_font_cache();
    let line = r#"<dxf><border><left style="thin"><color rgb="FF00FF00"/></left><right/><top/><bottom style="thin"><color rgb="FF00FF00"/></bottom></border></dxf>"#;
    let blocks = rule("B2 F2", r#"type="containsBlanks" dxfId="0" priority="1""#, &[])
        + &rule("B2 F2", r#"type="containsBlanks" dxfId="3" priority="2""#, &[])
        + &rule("C3", r#"type="containsBlanks" dxfId="1" priority="3""#, &[]);
    let r = book(
        line,
        &format!(r#"<sheetData><row r="1"><c r="A1"/></row><row r="2"><c r="F2" s="2"/></row><row r="6"><c r="G6"><v>1</v></c></row></sheetData><mergeCells><mergeCell ref="B2:C3"/></mergeCells>{blocks}"#),
    );
    for view in views(&r, &fc) {
        let at = |x: f64, y: f64| view.at(x * CELL.0, y * CELL.1).to_string();
        assert_eq!([at(1.5, 1.5), at(2.5, 2.5), at(3.5, 1.5)], [RED, RED, PAPER]);
        // The left and the bottom side, all along.
        for (x, y) in [(1.0, 1.3), (1.0, 2.7), (1.3, 3.0), (2.7, 3.0)] {
            assert_eq!(at(x + 0.002, y + 0.002), GREEN, "at {x} {y}");
        }
        // One alone keeps the sides of its own border that the rule says nothing of.
        assert_eq!([at(5.002, 1.5), at(5.5, 1.002), at(6.002, 1.5)], [GREEN, "#0000FF", "#0000FF"]);
        assert_eq!(at(5.5, 2.002), GREEN);
    }
}

#[test]
fn a_rule_over_a_whole_column_is_a_few_rectangles() {
    let fc = calibri_font_cache();
    let blocks = rule("B1:B1048576", r#"type="containsBlanks" dxfId="0" priority="1""#, &[])
        + &rule("D5:D1048576 C700010", r#"type="cellIs" operator="equal" dxfId="1" priority="2""#, &["0"])
        + &rule("A1:XFD1048576", r#"type="cellIs" operator="equal" dxfId="1" priority="2""#, &["77"]);
    let r = book("", &format!(r#"<sheetData><row r="1"><c r="A1"/></row><row r="3"><c r="B3"><v>1</v></c></row><row r="9"><c r="F9"><v>1</v></c></row></sheetData>{blocks}"#));
    assert_eq!(r.paginate_all(&fc).len(), 1, "it makes no pages");
    for (first, last, most) in [(1, 50, 4), (700_001, 700_050, 5), (1_048_527, 1_048_576, 2)] {
        let page = r.window_page(0, &fc, first, last, 1200.0).expect("a window");
        assert!(page.blanks.len() <= most, "{:?}", page.blanks);
    }
    let [grid, paper] = views(&r, &fc);
    for view in [&grid, &paper] {
        let column = |column| [2, 3, 4, 5, 9].map(|row| ground(view, column, row).to_string());
        assert_eq!(column(2), [RED, PAPER, RED, RED, RED], "a cell with a number is not blank");
        assert_eq!(column(4), [PAPER, PAPER, PAPER, GREEN, GREEN], "an empty cell is 0");
        assert_eq!(column(1), [PAPER; 5]);
    }
    assert_eq!([ground(&grid, 2, 20), ground(&paper, 2, 20)], [RED, PAPER], "paper ends with what the sheet writes");
}

/// The rules that a row of a page has are those that each cell of it has.
#[test]
fn the_rules_of_a_page_are_those_of_its_cells() {
    // Areas of all sizes that lie over each other, from numbers without a pattern.
    let mut seed = 7_u32;
    let mut next = |below: u32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        1 + (seed >> 16) % below
    };
    let blocks: String = (1..=60)
        .map(|priority| {
            let mut area = || {
                let (col, row) = (next(16), next(16));
                let (to_col, to_row) = ((col + next(5) * next(2) - 1).min(26), row + next(6) - 1);
                let name = |col: u32, row: u32| format!("{}{row}", crate::sml::grid::col_letters(col));
                format!("{}:{}", name(col, row), name(to_col, to_row))
            };
            rule(&format!("{} {}", area(), area()), &format!(r#"type="notContainsErrors" dxfId="{}" priority="{priority}""#, priority % 3), &[])
        })
        .collect();
    let r = book("", &format!("<sheetData/>{blocks}"));
    let rules = &r.indexes[0].rules;
    let mut most = 0;
    for (rows, cols) in [((1, 24), (1, 26)), ((5, 9), (4, 12)), ((12, 12), (16, 16))] {
        let reads = Reads::new(0, &|_| None, &(), false);
        let mut walk = rules.walk(rows, cols, &reads);
        for row in rows.0..=rows.1 {
            walk.go_to(row);
            for col in cols.0..=cols.1 {
                let expected = rules.shown_at((row, col), &reads);
                let (shown, last) = walk.shown(col);
                assert_eq!(shown, expected, "row {row}, column {col}");
                assert_eq!(walk.shown_at((row, col)), expected);
                assert!((col..=cols.1).contains(&last), "none beyond the page");
                assert_eq!(walk.shown(last).0, expected, "row {row}, columns {col} to {last}");
                most = most.max(expected.looks.len());
            }
        }
    }
    assert!(most > 5, "{most} over one cell at most");
}

/// A cell asks the hundred strongest of its rules.
#[test]
fn many_rules_on_one_cell_are_read_and_the_strongest_are_asked() {
    let is = |priority: usize, dxf: usize, number: usize| {
        format!(r#"<cfRule type="cellIs" operator="equal" dxfId="{dxf}" priority="{priority}"><formula>{number}</formula></cfRule>"#)
    };
    // The weakest come first in the file.
    let rules: String = (1..=16_384).rev().map(|n| is(n, if n == 100 { 2 } else { 1 }, if n >= 100 { 5 } else { 6 })).collect();
    let block = format!(r#"<conditionalFormatting sqref="A1">{rules}</conditionalFormatting>"#);
    assert_eq!(looks("", &block, 1), [(YELLOW.to_string(), "#000000".to_string(), true)]);
}

/// Reading through long texts for a hundred rules has an end on a page. Rules that only
/// compare numbers still show after it.
#[test]
fn long_texts_are_read_for_rules_only_so_far() {
    let fc = calibri_font_cache();
    let blank = " ".repeat(32_000);
    let rows: String = (1..=15).map(|row| cells(row, &[text(&blank), Some(("n", "7"))])).collect();
    let compares = rule("B1:B15", r#"type="cellIs" operator="equal" dxfId="0" priority="999""#, &["7"]);
    for kind in ["containsBlanks", "notContainsText"] {
        let reads: String = (1..=100).map(|n| format!(r#"<cfRule type="{kind}" dxfId="1" priority="{n}" text="z"/>"#)).collect();
        let blocks = format!(r#"<conditionalFormatting sqref="A1:A15">{reads}</conditionalFormatting>{compares}"#);
        let r = book("", &format!("<sheetData>{rows}</sheetData>{blocks}"));
        for view in views(&r, &fc) {
            assert_eq!([ground(&view, 1, 1), ground(&view, 1, 15)], [GREEN, PAPER], "{kind}");
            assert_eq!([ground(&view, 2, 1), ground(&view, 2, 15)], [RED, RED], "{kind}");
        }
    }
}
