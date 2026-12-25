//! The rules for what a range holds more than once and for what it holds once (§18.18.12,
//! `duplicateValues` and `uniqueValues`).

use std::time::Instant;

use crate::sml::SmlRenderer;

use super::calibri_font_cache;
use super::look_tests::open_with;
use super::rule_tests::{check, newer_rules, rule, styles, text, GREEN, PAPER, RED};
use super::scale_tests::{block_of_numbers, grounds, known, numbers, sheet, workbook};

const TWICE: &str = r#"type="duplicateValues""#;
const ONCE: &str = r#"type="uniqueValues""#;

/// Checks which cells of a row are there twice, and that those are the ones of the others that
/// are there once and hold something.
fn check_twice(contents: &[Option<(&str, &str)>], twice: &str) {
    let once: String = contents.iter().zip(twice.chars()).map(|(cell, met)| if cell.is_some() && met == '.' { '#' } else { '.' }).collect();
    check(contents, &[(TWICE, &[], twice), (ONCE, &[], &once)]);
}

/// As Excel for Mac has it: whatever its case a text is the same, a number is the text of its
/// digits, two empty texts and two equal errors are each the same, and an empty cell is none.
#[test]
fn what_is_there_twice() {
    check_twice(&[text("a"), text("A"), text("b"), Some(("n", "1")), text("1"), Some(("n", "2")), Some(("n", "2.0")), Some(("b", "1")), Some(("b", "1"))], "##.######");
    check_twice(&[text("z"), None, None, text(""), text(""), Some(("e", "#N/A")), Some(("e", "#N/A")), Some(("e", "#REF!"))], "...####.");
    check_twice(&[text(""), None, Some(("n", "0")), Some(("b", "0"))], "....");
}

/// Declared, not measured in Excel but for the wildcard: only what reads the same is the same.
#[test]
fn what_reads_differently_is_not_the_same() {
    check_twice(&[text("a*"), text("a"), text("?"), text("x"), text("~"), text("a ")], "......");
    check_twice(&[Some(("n", "7")), text("007"), text("7.0"), text(" 7"), text("+7"), text("7e0")], "......");
    check_twice(&[Some(("b", "1")), text("true"), Some(("e", "#N/A")), text("#n/a"), Some(("str", "<f>B1</f><v>TRUE</v>"))], "#####");
    check_twice(&[text("straße"), text("STRASSE"), text("Σας"), text("σΑΣ"), text("nan"), text("NaN"), text("inf"), text("Inf")], "..######");
}

/// By the 15 digits that Excel has of a number, but by all characters of a text.
#[test]
fn numbers_are_the_same_by_fifteen_digits() {
    check_twice(&numbers(["0.3", "0.30000000000000004", "0.300000000000001", "1234567890123456", "1234567890123457", "1234567890123467"]), "##.##.");
    check_twice(&numbers(["-0", "0", "1e300", "1.0000000000000001e300", "-5", "5"]), "####..");
    check_twice(&[text("1234567890123456"), text("1234567890123457"), text("1E+20"), Some(("n", "1e20")), text("1e+20"), text("0.3"), Some(("n", "0.30000000000000004"))], "..#####");
}

/// All areas of a rule are one range, in which each cell counts once. So do hidden ones.
#[test]
fn the_areas_of_such_a_rule_are_one() {
    let shown = |sqref: &str| {
        let rows: [&[_]; 2] = [&numbers(["1", "2", "3"]), &numbers(["3", "2", "4"])];
        grounds(&workbook(&[sheet(&rows, &rule(sqref, &format!(r#"{TWICE} dxfId="0" priority="1""#), &[]))]), 3, 2).concat()
    };
    assert_eq!(shown("A1:C2"), [PAPER, RED, RED, RED, RED, PAPER]);
    assert_eq!(shown("A1:C1 B1:C2"), [PAPER, RED, PAPER, PAPER, RED, PAPER], "the first 3 is in the range alone");
    assert_eq!(shown("A1:C1 A1:C1"), [PAPER; 6]);
    assert_eq!(shown("C1 A2"), [PAPER, PAPER, RED, RED, PAPER, PAPER]);
    let hidden = r#"<sheetData><row r="1"><c r="A1"><v>1</v></c></row><row r="900000" hidden="1"><c r="C900000"><v>1</v></c></row></sheetData>"#;
    let r = workbook(&[hidden.to_string() + &rule("A1:XFD1048576", &format!(r#"{TWICE} dxfId="0" priority="1""#), &[])]);
    assert_eq!(filled(&r, 1, 9), ["A1"]);
}

/// The cells of some rows that have a fill.
fn filled(r: &SmlRenderer, first: u32, last: u32) -> Vec<String> {
    let page = r.window_page(0, &calibri_font_cache(), first, last, 0.0).expect("a window");
    page.cells.iter().filter(|cell| cell.look.fill.is_some()).map(|cell| cell.ref_a1.clone()).collect()
}

/// Such a rule counts with the others by its priority, in whichever part of the file it
/// stands, and stops weaker ones where a cell meets it.
#[test]
fn such_a_rule_counts_with_the_others() {
    let weaker = rule("A1:D1", r#"type="containsBlanks" dxfId="1" priority="7""#, &[]) + &rule("A1:D1", r#"type="notContainsBlanks" dxfId="1" priority="8""#, &[]);
    let look = |blocks: String| grounds(&workbook(&[sheet(&[&[text("a"), text("a"), None, text("b")]], &blocks)]), 4, 1).remove(0);
    let twice = |kind: &str, more: &str| rule("A1:D1", &format!("{kind} {more}"), &[]);
    assert_eq!(look(weaker.clone() + &twice(TWICE, r#"dxfId="0" priority="1""#)), [RED, RED, GREEN, GREEN]);
    assert_eq!(look(weaker.clone() + &twice(ONCE, r#"dxfId="0" priority="1""#)), [GREEN, GREEN, GREEN, RED]);
    assert_eq!(look(weaker.clone() + &twice(TWICE, r#"dxfId="0" priority="9""#)), [GREEN; 4]);
    assert_eq!(look(weaker.clone() + &twice(TWICE, r#"stopIfTrue="1" priority="1""#)), [PAPER, PAPER, GREEN, GREEN]);
    let dxf = r#"<x14:dxf><fill><patternFill><bgColor rgb="FF00FFFF"/></patternFill></fill></x14:dxf>"#;
    let newer = newer_rules(&[("A1:D1", &format!(r#"<x14:cfRule type="uniqueValues" priority="1">{dxf}</x14:cfRule>"#))]);
    assert_eq!(look(weaker + &newer), [GREEN, GREEN, GREEN, "#00FFFF"]);
}

/// A formula without a result in the file could hold what any other cell does. What is there
/// twice without it still is.
#[test]
fn a_cell_that_is_not_known_can_be_the_same_as_any_other() {
    let row = [text("a"), text("a"), text(""), None, Some(("n", "<f>A1</f>")), Some(("n", "<f>A1</f>"))];
    let weaker = rule("A1:F1", r#"type="notContainsErrors" dxfId="1" priority="9""#, &[]);
    let look = |kind: &str| {
        let first = rule("A1:F1", &format!(r#"{kind} dxfId="0" priority="1""#), &[]);
        grounds(&workbook(&[sheet(&[&row], &(first + &weaker))]), 6, 1).remove(0)
    };
    assert_eq!(look(TWICE), [RED, RED, PAPER, GREEN, PAPER, PAPER]);
    assert_eq!(look(ONCE), [GREEN, GREEN, PAPER, GREEN, PAPER, PAPER]);
}

/// What a cell holds takes the room of two numbers in the pass. The rules past the limit are
/// not known, and one that is small enough still is.
#[test]
fn a_pass_keeps_only_so_many_cells() {
    let most = (1 << 23) / 20_000;
    let many = |count: usize, sqref: &str| {
        let rules: String = (1..=count).map(|n| format!(r#"<cfRule {TWICE} dxfId="0" priority="{n}"/>"#)).collect();
        format!(r#"<conditionalFormatting sqref="{sqref}">{rules}</conditionalFormatting>"#)
    };
    let found = known(&block_of_numbers(&many(most + 5, "A1:J1000")));
    assert_eq!((found.len(), found.iter().take_while(|known| **known).count()), (most + 5, most));
    assert!(found[most..].iter().all(|known| !known));
    // In the place of such a rule nothing shows where a cell holds something.
    let weaker = rule("A1:L1000", r#"type="notContainsErrors" dxfId="1" priority="999""#, &[]);
    let small = many(1, "A1:J2").replace(r#"priority="1""#, r#"priority="998""#);
    let r = block_of_numbers(&(many(most, "A1:J1000") + &rule("A1:L1000", &format!(r#"{ONCE} dxfId="0" priority="0""#), &[]) + &weaker + &small));
    assert_eq!(known(&r).iter().filter(|known| **known).count(), most + 1);
    assert_eq!(filled(&r, 1, 1), Vec::<String>::new());
}

/// The letters of a text are read once, however many cells and rules it is for.
#[test]
fn long_texts_in_many_cells_take_no_time() {
    let fc = calibri_font_cache();
    let rules: String = (1..=50).map(|n| format!(r#"<cfRule {TWICE} dxfId="0" priority="{n}"/>"#)).collect();
    let rules = format!(r#"<conditionalFormatting sqref="A1:B1048576">{rules}</conditionalFormatting>"#);
    // Texts of 32,000 letters that differ in the last ones: a few of the table in 40,000 cells,
    // and one in each of 100 cells.
    let long = "é".repeat(32_000);
    let table: Vec<_> = (0..5).map(|n| format!("{long}{n}")).collect();
    let table: Vec<_> = table.iter().map(String::as_str).collect();
    let shared: String = (0..40_000).map(|row| format!(r#"<row><c t="s"><v>{}</v></c></row>"#, if row < 5 { row } else { 1 + row % 4 })).collect();
    let own: String = (0..100).map(|n| format!(r#"<row><c/><c t="inlineStr"><is><t>{long}-{}</t></is></c></row>"#, n.min(98))).collect();
    let r = open_with(&table, &styles(""), &format!("<sheetData>{shared}{own}</sheetData>{rules}"));
    let before = Instant::now();
    let page = r.window_page(0, &fc, 1, 6, 0.0).expect("a window");
    let filled: Vec<_> = page.cells.iter().filter(|cell| cell.look.fill.is_some()).map(|cell| cell.ref_a1.as_str()).collect();
    assert_eq!(filled, ["A2", "A3", "A4", "A5", "A6"]);
    assert!(before.elapsed().as_secs() < 20, "{:?}", before.elapsed());
    assert_eq!(self::filled(&r, 40_095, 40_100), ["B40099", "B40100"]);
}
