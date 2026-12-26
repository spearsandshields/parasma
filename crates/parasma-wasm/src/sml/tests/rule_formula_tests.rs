//! The rules of a sheet that go by a formula (§18.3.1.10, `expression`) or compare a cell with
//! one: what they read, on this sheet and on others, and how much of it.

use crate::engine::fonts::FontCache;
use crate::field::DateTime;
use crate::sml::model::{self, CellValue};
use crate::sml::{window, SmlRenderer};
use crate::test_clock::processor_seconds;

use super::calibri_font_cache;
use super::color_ctx_tests::THEME1;
use super::look_tests::{views, Drawn, NS};
use super::rule_tests::{cells, ground, newer_rules, rule, styles, text, GREEN, PAPER, RED};
use super::tab_tests;

/// A workbook of sheets called S1, S2 and so on, with `head` before their list.
pub(super) fn workbook(head: &str, sheets: &[String]) -> SmlRenderer {
    workbook_of(head, sheets, "", &[])
}

/// The same with `tail` after the list, and with `others` among its parts.
pub(super) fn workbook_of(head: &str, sheets: &[String], tail: &str, others: &[(&str, &str)]) -> SmlRenderer {
    let listed: String = (1..=sheets.len()).map(|n| format!(r#"<sheet name="S{n}" sheetId="{n}" r:id="rId{n}"/>"#)).collect();
    let book = format!(
        r#"<workbook xmlns="{NS}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">{head}<sheets>{listed}</sheets>{tail}</workbook>"#
    );
    let sheets: Vec<_> = sheets.iter().map(|sheet| format!(r#"<worksheet xmlns="{NS}">{sheet}</worksheet>"#)).collect();
    let styles = format!(r#"<styleSheet xmlns="{NS}">{}</styleSheet>"#, styles(""));
    tab_tests::open(&book, &styles, &sheets, &[&[("xl/theme/theme1.xml", THEME1)], others].concat())
}

/// A sheet with a number in each of some cells, by their names, and then `more`.
fn sheet(numbers: &[(u32, &str, f64)], more: &str) -> String {
    let rows: String = numbers
        .chunk_by(|a, b| a.0 == b.0)
        .map(|cells| {
            let written: String = cells.iter().map(|(row, col, number)| format!(r#"<c r="{col}{row}"><v>{number}</v></c>"#)).collect();
            format!(r#"<row r="{}">{written}</row>"#, cells[0].0)
        })
        .collect();
    format!("<sheetData>{rows}</sheetData>{more}")
}

/// A rule that makes the cells red that its formula is true of.
fn red(sqref: &str, formula: &str) -> String {
    rule(sqref, r#"type="expression" dxfId="0" priority="1""#, &[formula])
}

/// Which cells are red, row by row from the first one of the sheet.
fn reds(view: &Drawn, cols: u32, rows: u32) -> Vec<String> {
    (1..=rows).map(|row| (1..=cols).map(|col| if ground(view, col, row) == RED { '#' } else { '.' }).collect()).collect()
}

/// The same on the grid and on paper, whose last cell is written.
#[track_caller]
fn check(r: &SmlRenderer, expected: &[&str]) {
    let fc = calibri_font_cache();
    for (view, name) in views(r, &fc).iter().zip(["grid", "paper"]) {
        assert_eq!(reds(view, expected[0].len() as u32, expected.len() as u32), expected, "on {name}");
    }
}

/// Each cell of the areas asks from where it is, those that the sheet does not write as well.
#[test]
fn a_formula_is_worked_out_for_each_cell() {
    let numbers = [(1, "A", 1.0), (1, "D", 9.0), (3, "A", 1.0), (3, "B", 5.0), (3, "C", 4.0), (4, "C", 1.0), (5, "D", 9.0)];
    let ask = |rules: &str, expected: &[&str]| check(&workbook("", &[sheet(&numbers, rules)]), expected);
    // A whole row by one of its cells, and every other row.
    ask(&red("A1:D5", "$A1=1"), &["####", "....", "####", "....", "...."]);
    ask(&red("A1:D5", "MOD(ROW(),2)=0"), &["....", "####", "....", "####", "...."]);
    ask(&red("A1:D5", "MOD(COLUMN(),2)=0"), &[".#.#"; 5]);
    ask(&red("A1:D5", "ISODD(ROW()+COLUMN())"), &[".#.#", "#.#.", ".#.#", "#.#.", ".#.#"]);
    // The next cell, the one above and the one to the right of a cell that is not written.
    ask(&red("A1:D5", "A1&gt;B1"), &["#..#", "....", ".##.", "..#.", "...#"]);
    ask(&red("A2:D5", "A1=9"), &["....", "...#", "....", "....", "...."]);
    ask(&red("A1:D5", "AND(A1=\"\",B1&lt;&gt;\"\")"), &["..#.", "....", "....", ".#..", "..#."]);
    ask(&rule("A1:D5", r#"type="cellIs" operator="greaterThan" dxfId="0" priority="1""#, &["B1"]), &["#..#", "....", ".##.", "..#.", "...#"]);
    ask(&rule("A1:D5", r#"type="cellIs" operator="between" dxfId="0" priority="1""#, &["$A$1", "$B$3-1"]), &["#...", "....", "#.#.", "..#.", "...."]);
}

/// A formula stands for the first row and the first column of all areas together, as measured
/// in Excel for Mac.
#[test]
fn a_formula_is_written_for_the_corner_of_all_its_areas() {
    let numbers = [(1, "B", 7.0), (2, "C", 7.0), (4, "B", 7.0), (5, "A", 0.0), (5, "D", 0.0)];
    let ask = |sqref: &str, formula: &str, expected: &[&str]| check(&workbook("", &[sheet(&numbers, &red(sqref, formula))]), expected);
    ask("C1:C2 A4:B5", "A1=7", &["....", "..#.", "....", ".#..", "...."]);
    ask("C1:C2 A4:B5", "$C2=7", &["..#.", "....", "....", "....", "...."]);
    // The row above the first one is the last one of the sheet, and that is how a file names it.
    ask("A1:B5", "A1048576=7", &["....", ".#..", "....", "....", ".#.."]);
    ask("B1:C5", "A1=7", &["..#.", "....", "....", "..#.", "...."]);
    ask("A1:D5", "XFD1=7", &["..#.", "...#", "....", "..#.", "...."]);
}

/// The rules of the part that Excel 2010 added count with the others, and have formats of
/// their own.
#[test]
fn newer_rules_count_with_the_others() {
    let numbers = [(1, "A", 1.0), (2, "A", 2.0), (3, "A", 3.0), (3, "D", 0.0)];
    let fill = |color: &str| format!(r#"<x14:dxf><fill><patternFill><bgColor rgb="FF{color}"/></patternFill></fill></x14:dxf>"#);
    let newer = |priority: u32, attributes: &str, formulas: &[&str], color: &str| {
        let formulas: String = formulas.iter().map(|formula| format!("<xm:f>{formula}</xm:f>")).collect();
        format!(r#"<x14:cfRule priority="{priority}" {attributes}>{formulas}{}</x14:cfRule>"#, fill(color))
    };
    let is = |operator: &str| format!(r#"type="cellIs" operator="{operator}""#);
    let other = sheet(&[(1, "A", 2.0), (2, "A", 2.0)], "");
    let ask = |rules: &str, expected: &[&str]| check(&workbook("", &[sheet(&numbers, rules), other.clone()]), expected);

    ask(&newer_rules(&[("A1:A3", &newer(1, &is("equal"), &["S2!$A$1"], "FF0000"))]), &["....", "#...", "...."]);
    ask(&newer_rules(&[("A1:D3", &newer(1, r#"type="expression""#, &["$A1&lt;&gt;S2!$A1"], "FF0000"))]), &["####", "....", "####"]);
    ask(&newer_rules(&[("A1:A3", &newer(1, &is("between"), &["'S2'!$A$1", "3"], "FF0000"))]), &["....", "#...", "#..."]);
    let has = newer(1, r#"type="containsText" operator="containsText""#, &["NOT(ISERROR(SEARCH(S2!$A$1,A1)))", "S2!$A$1"], "FF0000");
    ask(&newer_rules(&[("A1:A3", &has)]), &["....", "#...", "...."]);

    // By their priority, whichever part they are in.
    let classic = |priority: u32| rule("A1:B3", &format!(r#"type="expression" dxfId="0" priority="{priority}""#), &["TRUE"]);
    let green = |priority: u32| newer_rules(&[("A1:A2 B3", &newer(priority, r#"type="expression" stopIfTrue="1""#, &["TRUE"], "00FF00"))]);
    ask(&(classic(2) + &green(1)), &[".#..", ".#..", "#..."]);
    ask(&(classic(2) + &green(3)), &["##..", "##..", "##.."]);

    let fc = calibri_font_cache();
    let look = r#"<x14:cfRule type="expression" priority="1"><xm:f>A1=S2!A1</xm:f><x14:dxf><font><b/><color rgb="FF00FF00"/></font><numFmt numFmtId="0" formatCode="0.0&quot;!&quot;"/></x14:dxf></x14:cfRule>"#;
    let r = workbook("", &[sheet(&numbers, &newer_rules(&[("A1:A3", look)])), other]);
    for view in views(&r, &fc) {
        let shown: Vec<_> = view.texts.iter().map(|text| (text.text.as_str(), text.color.as_str(), text.font.contains("bold"))).collect();
        assert_eq!(shown, [("1", "#000000", false), ("2.0!", GREEN, true), ("3", "#000000", false), ("0", "#000000", false)]);
    }
    assert_eq!(r.grid_cell_at(0, 60.0, 45.0, 0.0, 0.0, &fc).expect("a cell"), ("A2".into(), "2".into(), "2.0!".into()));
}

/// Where the answer is not known in some cells, weaker rules keep off in those alone.
#[test]
fn a_rule_can_be_known_in_some_cells_only() {
    let written = |more: &str| {
        let rows = [
            cells(1, &[Some(("n", "1")), text("a")]),
            cells(2, &[Some(("n", "<f>C1</f>")), text("a")]),
            cells(3, &[Some(("e", "#REF!")), text("a")]),
            cells(4, &[None, text("a")]),
        ];
        format!("<sheetData>{}</sheetData>{more}", rows.concat())
    };
    let everywhere = rule("A1:B4", r#"type="expression" dxfId="0" priority="9""#, &["TRUE"]);
    let ask = |attributes: &str, formula: &str, expected: &[&str]| {
        let first = rule("A1:B4", &format!(r#"priority="1" {attributes}"#), &[formula]);
        check(&workbook("", &[written(&(first + &everywhere))]), expected);
    };
    let green = r#"type="expression" dxfId="1""#;
    ask(green, "$A1&gt;1", &["##", "..", "##", "##"]);
    ask(green, "IF($A1=1,SUM(1),FALSE)", &["..", "..", "##", "##"]);
    ask(green, "IF(ROW()=1,SUM(1),FALSE)", &["..", "##", "##", "##"]);
    ask(r#"type="cellIs" operator="equal" dxfId="1""#, "7", &["##", ".#", "##", "##"]);
    // One that has no part of a look to keep off, but says to stop.
    ask(r#"type="expression" stopIfTrue="1""#, "$A1&gt;1", &["##", "..", "##", "##"]);
    ask(r#"type="expression""#, "$A1&gt;1", &["##"; 4]);
    // A stripe is there whatever the cell holds.
    check(&workbook("", &[written(&red("A1:B4", "ISEVEN(ROW())"))]), &["..", "##", "..", "##"]);
}

/// A merged region asks for its first cell, wherever the part of it is that shows.
#[test]
fn a_merged_region_is_asked_for_as_its_first_cell() {
    let numbers = [(1, "A", 1.0), (2, "B", 5.0), (4, "D", 1.0)];
    let more = r#"<mergeCells><mergeCell ref="B2:C3"/></mergeCells>"#;
    check(&workbook("", &[sheet(&numbers, &format!("{more}{}", red("A1:D4", "A1=5")))]), &["....", ".##.", ".##.", "...."]);
    check(&workbook("", &[sheet(&numbers, &format!("{more}{}", red("A1:D4", "ROW()=3")))]), &["....", "....", "#..#", "...."]);
}

/// Sheet S1 with a number in A to C of 1,000 rows, and S2 with the row number in A of as many.
fn long_sheets(rules: &str) -> SmlRenderer {
    let numbers: Vec<_> = (1..=1000).flat_map(|row| ["A", "B", "C"].map(|col| (row, col, f64::from(row % 7)))).collect();
    let others: Vec<_> = (1..=1000).map(|row| (row, "A", f64::from(row))).collect();
    workbook("", &[sheet(&numbers, rules), sheet(&others, "")])
}

fn window(r: &SmlRenderer, fc: &FontCache, first: u32) -> Vec<(String, String)> {
    let page = r.window_page(0, fc, first, first + 40, 0.0).expect("a window");
    let fill = |cell: &crate::sml::grid::PageCell| cell.look.fill.as_ref().map_or(PAPER, |_| RED).to_string();
    page.cells.iter().map(|cell| (cell.ref_a1.clone(), fill(cell))).collect()
}

/// What a rule reads far away is read once, by itself, and takes no place among the rows
/// that pages are made of.
#[test]
fn a_row_that_is_not_on_the_page_is_read_alone() {
    let fc = calibri_font_cache();
    for (formula, kept) in [
        ("$A$1=1", 1),
        ("$A$1&lt;&gt;A700", 42),
        ("A700=A1", 41),
        ("S2!A1=ROW()", 41),
        ("S2!A999999=\"\"", 41),
        ("AND(A1=A1,$A1=A1)", 0),
        ("A2=A1", 0),
    ] {
        let r = long_sheets(&red("A1:C1000", formula));
        // The rows from 257 on are a block that has none of the rows asked for.
        let first = window(&r, &fc, 260);
        assert_eq!((r.chunk_count(), r.any_chunk_loaded(1)), (1, false), "{formula}");
        assert_eq!(r.ruled.borrow().len(), if formula.contains("999999") { 0 } else { kept }, "{formula}");
        assert_eq!(window(&r, &fc, 260), first);
        let plain = long_sheets("");
        window(&plain, &fc, 260);
        assert_eq!(plain.chunk_count(), r.chunk_count());
    }
    let r = long_sheets(&red("A1:C1000", "S2!$A1=300"));
    let reds: Vec<_> = window(&r, &fc, 260).into_iter().filter(|(_, color)| color == RED).map(|(name, _)| name).collect();
    assert_eq!(reds, ["A300", "B300", "C300"]);
}

/// It is read without its cells being made, and holds what they do, to the last bit.
#[test]
fn a_row_that_is_read_alone_holds_what_its_cells_do() {
    let cell = |attributes: &str, inside: &str| format!("<c{attributes}>{inside}</c>");
    let value = |kind: &str, value: &str| cell(&format!(r#" t="{kind}""#), &format!("<v>{value}</v>"));
    let odd = [
        value("n", "0.1"), value("n", "1E-5"), value("n", "-0"), value("n", "0.30000000000000004"), value("n", "1e999"), value("n", "NaN"),
        value("n", " 5 "), value("n", "&#49;2"), value("n", ""), value("n", "5<!-- 6 -->"), value("n", "abc"),
        value("b", "1"), value("b", "0"), value("e", "#N/A"), value("str", "5"), value("str", ""), value("s", "0"), value("s", "99"),
        value("d", "2026-12-25"), value("d", "2026-12-25T06:00:00"), value("d", "no day"), value("other", "3"),
        cell("", "<v>7</v>"), cell(r#" s="1""#, ""), cell("", "<f>A1</f>"), cell("", "<f>A1</f><v>8</v>"), cell("", "<f>A1</f><v/>"), cell(r#" t="str""#, "<f>A1</f>"),
        cell(r#" t="inlineStr""#, "<is><t>5</t></is>"), cell("", "<is><t>5</t></is><v>6</v>"), cell(r#" t="inlineStr""#, "<v>6</v>"),
        cell(r#" r="AK2""#, "<v>9</v>"), cell("", "<v>10</v>"), "<c/>".into(), cell("", "<v>11</v><extLst/>"), cell(r#" t='n'"#, "<v >12</v >"),
    ];
    let rows = [
        format!(r#"<row r="1">{}</row>"#, value("n", "1")),
        format!("<row>{}</row>", odd.concat()),
        r#"<row r="3" hidden="1"><c r="B3"><v>3</v></c></row><row r="5"/>"#.to_string(),
    ];
    for head in ["", r#"<workbookPr date1904="1"/>"#] {
        let r = workbook(head, &[format!("<sheetData>{}</sheetData>", rows.concat())]);
        let shown = r.chunk(0, window::chunk_of(1)).expect("rows");
        for row in shown.iter() {
            let exact = |col: u32, value: &CellValue| (col, format!("{value:?}"), if let CellValue::Number(number) = value { number.to_bits() } else { 0 });
            let of_cells: Vec<_> = row.cells.iter().filter(|cell| cell.value != CellValue::Empty).map(|cell| exact(cell.col, &cell.value)).collect();
            let read = model::row_values(r.indexes[0].row_xml(row.row), &r.shared_strings, r.formats.date1904);
            assert_eq!(read.iter().map(|(col, value)| exact(*col, value)).collect::<Vec<_>>(), of_cells, "row {}", row.row);
        }
        assert!(shown.iter().map(|row| row.cells.len()).sum::<usize>() > 30);
    }
}

/// Each cell asks for another row that is long. So many of them are read as the limit allows,
/// and the cells further down do not know. The next frame says the same, though the rows are at
/// hand then.
#[test]
fn a_page_reads_only_so_much_of_other_sheets() {
    let fc = calibri_font_cache();
    let long = "x".repeat(100_000);
    let rows: String = (1..=60).map(|row| format!(r#"<row r="{row}"><c r="A{row}" t="inlineStr"><is><t>{long}</t></is></c><c r="B{row}"><v>1</v></c></row>"#)).collect();
    let numbers: Vec<_> = (1..=60).map(|row| (row, "A", 1.0)).collect();
    let r = workbook("", &[sheet(&numbers, &red("A1:A60", "S2!B1=1")), format!("<sheetData>{rows}</sheetData>")]);
    let read = |frame: &str| {
        let page = r.window_page(0, &fc, 1, 60, 0.0).expect("a window");
        let met = page.cells.iter().take_while(|cell| cell.look.fill.is_some()).count();
        assert_eq!(page.cells.iter().filter(|cell| cell.look.fill.is_some()).count(), met, "{frame}");
        met
    };
    let met = read("first");
    assert!((20..50).contains(&met), "{met}");
    assert_eq!((read("again"), r.ruled.borrow().len()), (met, met));
}

/// A hundred of the longest formulas on each cell come to an end as well. No weaker rule shows
/// where it is not known what they say.
#[test]
fn a_page_works_out_only_so_many_formulas() {
    let fc = calibri_font_cache();
    let numbers: Vec<_> = (1..=60).map(|row| (row, "J", 1.0)).collect();
    let costly = "1+".repeat(4000) + "A1=0";
    let rules: String = (1..=100).map(|n| format!(r#"<cfRule type="expression" dxfId="2" priority="{n}" stopIfTrue="1"><formula>{costly}</formula></cfRule>"#)).collect();
    let blocks = format!(r#"<conditionalFormatting sqref="A1:J60">{rules}</conditionalFormatting>"#) + &rule("A1:J60", r#"type="expression" dxfId="0" priority="999""#, &["TRUE"]);
    let r = workbook("", &[sheet(&numbers, &blocks)]);
    let before = processor_seconds();
    let page = r.window_page(0, &fc, 1, 60, 0.0).expect("a window");
    let took = processor_seconds() - before;
    assert!(took < 20.0, "{took} s");
    let met = page.cells.iter().filter(|cell| cell.look.fill.is_some()).count();
    assert!(met < 60, "{met}");
    // A formula that is not kept for all of them is not known, and that stops the others.
    assert_eq!(page.cells.len(), 60);
}

/// The day is that of the host, and dates count from the year that the workbook says.
#[test]
fn a_rule_can_ask_what_day_it_is() {
    let blocks = red("A1:A3", "A1=TODAY()") + &red("B1:B3", "B1&lt;NOW()") + &red("C1:C3", "MONTH(C1)=MONTH(TODAY())") + &red("D1:D3", "WEEKDAY(D1)=6");
    for (head, start) in [("", 46_381.0), (r#"<workbookPr date1904="1"/>"#, 44_919.0)] {
        // The 25 December 2026, a Friday, and the days before and after it.
        let numbers: Vec<_> = (1..=3).flat_map(|row| ["A", "B", "C", "D"].map(|col| (row, col, start + f64::from(row) - 2.0))).collect();
        let r = workbook(head, &[sheet(&numbers, &blocks)]);
        check(&r, &["....", "...#", "...."]);
        r.set_now(DateTime { year: 2026, month: 12, day: 25, hour: 13, minute: 0, second: 0 });
        check(&r, &[".##.", "####", "..#."]);
        r.set_now(DateTime { year: 2026, month: 11, day: 1, hour: 0, minute: 0, second: 0 });
        check(&r, &["....", "...#", "...."]);
    }
}

/// A range goes along with the cell as a single one does. All cells can ask for the same one of
/// two thousand rows, but one that is longer is not known.
#[test]
fn a_cell_can_be_compared_with_a_range() {
    let numbers = [(1, "A", 1.0), (1, "B", 8.0), (2, "A", 3.0), (2, "C", -2.0), (3, "B", 5.0), (3, "D", 1.0)];
    let look = |formula| workbook("", &[sheet(&numbers, &red("A1:D3", formula))]);
    check(&look("A1=MAX($A1:$D1)"), &[".#..", "#...", ".#.."]);
    check(&look("AND(A1&lt;&gt;\"\",A1=MIN(A$1:A$3))"), &["#...", "..#.", ".#.#"]);
    check(&look("A1>AVERAGE($A$1:$D$3)"), &[".#..", "#...", ".#.."]);
    check(&look("SUM($A1:A1)>5"), &[".###", "....", "...#"]);

    let long: Vec<_> = (1..=2100).map(|row| (row, "A", f64::from(row))).collect();
    let look = |rows: u32| workbook("", &[sheet(&long, &red("A1:Z60", &format!("A1>MAX($A$1:$A${rows})/100")))]);
    let marked = |rows| views(&look(rows), &calibri_font_cache()).map(|view| (1..=30).filter(|row| ground(&view, 1, *row) == RED).count());
    assert_eq!([marked(2000), marked(2100)], [[10, 10], [0, 0]]);
}
