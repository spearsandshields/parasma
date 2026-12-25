//! Colour scales (§18.3.1.16): the ground that each number gets, what its points go by, and how
//! a scale and the other rules of a sheet get on.

use std::rc::Rc;

use crate::engine::fonts::FontCache;
use crate::field::DateTime;
use crate::sml::model::CellValue;
use crate::sml::reads::Found;
use crate::sml::{window, SmlRenderer};

use super::calibri_font_cache;
use super::color_ctx_tests::THEME1;
use super::look_tests::{views, NS};
use super::rule_tests::{cells, ground, newer_rules, rule, styles, text, GREEN, PAPER, RED};
use super::tab_tests;

const LOW: &str = "#F8696B";
const HIGH: &str = "#63BE7B";

/// The inside of a rule: its points, each with a type and a value, and its colours.
fn scale(points: &[(&str, &str)], colors: &[&str]) -> String {
    let points: String = points.iter().map(|(kind, value)| format!(r#"<cfvo type="{kind}" val="{value}"/>"#)).collect();
    let colors: String = colors.iter().map(|color| format!(r#"<color rgb="FF{}"/>"#, &color[1..])).collect();
    format!("<colorScale>{points}{colors}</colorScale>")
}

/// A block with one scale.
fn scaled(sqref: &str, priority: usize, points: &[(&str, &str)], colors: &[&str]) -> String {
    let inside = scale(points, colors);
    format!(r#"<conditionalFormatting sqref="{sqref}"><cfRule type="colorScale" priority="{priority}">{inside}</cfRule></conditionalFormatting>"#)
}

/// From white at the first point to black at the last one.
fn grey(sqref: &str, points: &[(&str, &str)]) -> String {
    scaled(sqref, 1, points, &["#FFFFFF", "#000000"])
}

const ENDS: [(&str, &str); 2] = [("min", "0"), ("max", "0")];

/// A workbook of sheets called S1, S2 and so on.
pub(super) fn workbook(sheets: &[String]) -> SmlRenderer {
    let listed: String = (1..=sheets.len()).map(|n| format!(r#"<sheet name="S{n}" sheetId="{n}" r:id="rId{n}"/>"#)).collect();
    let book = format!(
        r#"<workbook xmlns="{NS}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{listed}</sheets></workbook>"#
    );
    let sheets: Vec<_> = sheets.iter().map(|sheet| format!(r#"<worksheet xmlns="{NS}">{sheet}</worksheet>"#)).collect();
    let styles = format!(r#"<styleSheet xmlns="{NS}">{}</styleSheet>"#, styles(""));
    tab_tests::open(&book, &styles, &sheets, &[("xl/theme/theme1.xml", THEME1)])
}

/// A sheet with a row for each of `rows`, and `more` after them.
pub(super) fn sheet(rows: &[&[Option<(&str, &str)>]], more: &str) -> String {
    let rows: String = (1..).zip(rows).map(|(row, contents)| cells(row, contents)).collect();
    format!("<sheetData>{rows}</sheetData>{more}")
}

/// The ground of the first cells of the first rows, the same on the grid and on paper.
#[track_caller]
pub(super) fn grounds(r: &SmlRenderer, cols: u32, rows: u32) -> Vec<Vec<String>> {
    let fc = calibri_font_cache();
    let [grid, paper] = views(r, &fc).map(|view| -> Vec<Vec<_>> {
        (1..=rows).map(|row| (1..=cols).map(|col| ground(&view, col, row).to_string()).collect()).collect()
    });
    assert_eq!(grid, paper);
    grid
}

/// The ground of the cells of the first row with `contents`.
#[track_caller]
fn row(contents: &[Option<(&str, &str)>], more: &str) -> Vec<String> {
    grounds(&workbook(&[sheet(&[contents], more)]), contents.len() as u32, 1).remove(0)
}

pub(super) fn numbers<'a, const N: usize>(numbers: [&'a str; N]) -> [Option<(&'a str, &'a str)>; N] {
    numbers.map(|number| Some(("n", number)))
}

/// The colour of [`grey`] so many of its 255 steps from white.
fn darker(steps: u8) -> String {
    format!("#{0:02X}{0:02X}{0:02X}", 255 - steps)
}

/// Each row has the colours that Excel for Mac shows for the same numbers.
#[test]
fn a_number_gets_the_colour_between_its_points() {
    const MIDDLE: &str = "#FFEB84";
    let (two, three) = ([LOW, HIGH], [LOW, MIDDLE, HIGH]);
    let given = ["248,105,107", "234,113,108", "211,126,111", "174,147,115", "137,168,119", "99,190,123", "248,105,107", "99,190,123"];
    let scales: [(&[_], &[_], _); 7] = [
        (&[("num", "0"), ("num", "100")], &two, given),
        (&[("num", "0"), ("num", "50"), ("num", "100")], &three, ["248,105,107", "249,131,112", "251,170,119", "255,235,132", "177,213,128", "99,190,123", "248,105,107", "99,190,123"]),
        (&[("min", "0"), ("percentile", "50"), ("max", "0")], &three, ["250,150,115", "251,172,120", "253,206,126", "244,232,132", "219,225,130", "196,218,129", "248,105,107", "99,190,123"]),
        (&[("percent", "10"), ("percent", "90")], &two, ["248,105,107", "242,108,107", "229,116,109", "208,128,111", "187,140,113", "166,152,115", "248,105,107", "99,190,123"]),
        (&[("percentile", "10"), ("percentile", "90")], &two, ["242,108,107", "231,115,108", "215,124,110", "187,140,113", "160,155,116", "132,171,119", "248,105,107", "99,190,123"]),
        // The same colours whichever of its points comes first.
        (&[("num", "100"), ("num", "0")], &two, given),
        (&[("formula", "$A$1"), ("num", "$F$1")], &two, given),
    ];
    let mut contents = numbers(["0", "10", "25", "50", "75", "100", "-20", "200"]).to_vec();
    contents.extend([text("text"), Some(("b", "1")), None]);
    let rows: Vec<&[_]> = vec![&contents; scales.len()];
    let blocks: String = (1..).zip(&scales).map(|(row, (points, colors, _))| scaled(&format!("A{row}:K{row}"), row, points, colors)).collect();
    let found = grounds(&workbook(&[sheet(&rows, &blocks)]), 11, scales.len() as u32);
    for ((points, _, expected), found) in scales.iter().zip(found) {
        let written = |color: &String| {
            let channel = |at: usize| u8::from_str_radix(&color[at..at + 2], 16).expect("a channel");
            format!("{},{},{}", channel(1), channel(3), channel(5))
        };
        let mut found: Vec<_> = found.iter().map(written).collect();
        // Two of the 56 are a step off in one channel, where the line meets a whole number.
        if points[1].0 == "percentile" && points.len() == 3 {
            assert_eq!([&found[3], &found[5]], ["243,232,132", "195,218,129"]);
            (found[3], found[5]) = (expected[3].to_string(), expected[5].to_string());
        }
        assert_eq!(found[..8], expected[..], "{points:?}");
        assert_eq!(found[8..], ["255,255,255"; 3], "no number: {points:?}");
    }
}

/// As Excel for Mac has it: the last colour. So it is from the last point on, also if that is
/// one with another.
#[test]
fn numbers_that_are_all_equal_get_the_last_colour() {
    let sevens = numbers(["7", "7", "7"]);
    for points in [&ENDS[..], &[("percentile", "10"), ("percentile", "90")], &[("percent", "0"), ("percent", "100")]] {
        assert_eq!(row(&sevens, &scaled("A1:C1", 1, points, &[LOW, HIGH])), [HIGH; 3], "{points:?}");
    }
    let meet = scaled("A1:E1", 1, &[("num", "2"), ("num", "3"), ("num", "3")], &["#000000", RED, "#FFFFFF"]);
    assert_eq!(row(&numbers(["1", "2", "2.5", "3", "4"]), &meet), ["#000000", "#000000", "#7F0000", "#FFFFFF", "#FFFFFF"]);
    let far = scaled("A1:C1", 1, &ENDS, &[LOW, HIGH]);
    assert_eq!(row(&numbers(["1.7e308", "-1.7e308", "1.6e308"]), &far), [HIGH, LOW, "#68BB7A"], "so far apart that no number says how far");
}

/// The numbers of all areas count as one, those of a cell in two of them once.
#[test]
fn the_areas_of_a_scale_are_one() {
    let row_1 = numbers(["0", "10", "20", "30", "100"]);
    // The number in the middle is 20 of five, and 10 of the first three.
    for (sqref, middle) in [("A1:E1", 2), ("E1 D1 C1 A1:B1", 2), ("A1:D1 B1:E1 C1 A1:E1", 2), ("A1:E1 C1:D1 E1", 2), ("A1:C1", 1), ("A1:B1 B1:C1 C1", 1)] {
        let found = row(&row_1, &scaled(sqref, 1, &[("min", ""), ("percentile", "50"), ("max", "")], &["#000000", RED, "#FFFFFF"]));
        assert_eq!(found[middle], RED, "{sqref}: {found:?}");
        assert_eq!([&found[0], &found[2 * middle]], ["#000000", "#FFFFFF"], "{sqref}");
    }
    // One below the other, with a row between them that is in none.
    let tens = numbers(["0", "255"]);
    let rows: [&[_]; 4] = [&tens, &numbers(["-999", "999"]), &numbers(["10", "20"]), &tens];
    let found = grounds(&workbook(&[sheet(&rows, &grey("A1:A1 A3:B3 B4 A4", &ENDS))]), 2, 4).concat();
    assert_eq!([&found[1], &found[2], &found[3]], [PAPER; 3]);
    assert_eq!([&found[..1], &found[4..]].concat(), [0, 10, 20, 0, 255].map(darker));
}

/// Numbers count that are not to be seen: in hidden rows, far below, and in cells that a merged
/// region covers. An area can be as large as the sheet.
#[test]
fn all_numbers_of_an_area_count() {
    for sqref in ["A1:XFD1048576", "A1:B1048576", "A1:XFD3 A700000:C800000"] {
        let more = format!(r#"<mergeCells><mergeCell ref="A1:B1"/></mergeCells>{}"#, grey(sqref, &ENDS));
        let of = |hidden: i32, covered: i32, far: i32| {
            let r = workbook(&[format!(
                r#"<sheetData><row r="1"><c r="A1"><v>50</v></c><c r="B1"><v>{covered}</v></c></row><row r="2" hidden="1"><c r="A2"><v>{hidden}</v></c></row><row r="3"><c r="B3"><v>100</v></c></row><row r="700000"><c r="A700000"><v>{far}</v></c></row></sheetData>{more}"#
            )]);
            let page = r.window_page(0, &calibri_font_cache(), 1, 3, 0.0).expect("a window");
            let fill = |name: &str| format!("{:?}", page.cells.iter().find(|cell| cell.ref_a1 == name).expect(name).look.fill);
            [fill("A1"), fill("B3")]
        };
        let solid = |steps: u8| format!("Some(Solid({:?}))", darker(steps));
        assert_eq!(of(50, 50, 50), [solid(0), solid(255)], "{sqref}");
        assert_eq!(of(0, 50, 50), [solid(127), solid(255)], "a hidden row, {sqref}");
        assert_eq!(of(50, 0, 50), [solid(127), solid(255)], "a covered cell, {sqref}");
        assert_eq!(of(50, 50, 0), [solid(127), solid(255)], "far below, {sqref}");
    }
}

/// Texts, truth values and errors are no numbers. A formula without a result in the file could
/// be any number.
#[test]
fn what_is_no_number_has_no_colour() {
    let among = |other| {
        let contents = [Some(("n", "0")), Some(("n", "255")), other];
        row(&contents, &grey("A1:C1", &ENDS))
    };
    for other in [text("1000"), Some(("b", "1")), Some(("e", "#DIV/0!")), Some(("str", "<f>B1</f><v>1000</v>")), None] {
        assert_eq!(among(other), ["#FFFFFF", "#000000", PAPER], "{other:?}");
    }
    assert_eq!(among(Some(("n", "<f>B1</f>"))), [PAPER; 3]);
    // What is no longer known are only the points that it could move.
    let contents = [Some(("n", "0")), Some(("n", "<f>A1</f>"))];
    assert_eq!(row(&contents, &scaled("A1:B1", 1, &[("num", "0"), ("num", "1")], &[LOW, HIGH])), [LOW, PAPER]);
}

/// The part that Excel 2010 added writes the value of a point inside it. A formula can go to
/// another sheet there. Colours are those that cells have.
#[test]
fn a_scale_can_stand_in_the_newer_part() {
    let points = r#"<x14:cfvo type="num"><xm:f>0</xm:f></x14:cfvo><x14:cfvo type="formula"><xm:f>S2!$A$1*2</xm:f></x14:cfvo>"#;
    let newer = |colors: &str| newer_rules(&[("A1:C1", &format!(r#"<x14:cfRule type="colorScale" priority="2"><x14:colorScale>{points}{colors}</x14:colorScale></x14:cfRule>"#))]);
    let ask = |colors: &str| {
        let row_1 = numbers(["0", "100", "200"]);
        let r = workbook(&[sheet(&[&row_1], &newer(colors)), sheet(&[&numbers(["100"])], "")]);
        grounds(&r, 3, 1).remove(0)
    };
    assert_eq!(ask(r#"<x14:color rgb="FFFFFFFF"/><x14:color rgb="FF000000"/>"#), ["#FFFFFF", "#808080", "#000000"]);
    // The first accent, and a darker one; an indexed one, and what stands for none.
    let r = workbook(&[sheet(&[&numbers(["1", "2"])], "")]);
    let resolved = |xml: &str| r.color_ctx.resolve(&crate::engine::typed_xml::read_first(xml.as_bytes()).expect("a colour")).expect("a colour");
    let (accent, darker) = (r#"<color theme="4"/>"#, r#"<color theme="4" tint="-0.25"/>"#);
    assert_ne!(resolved(accent), resolved(darker));
    assert_eq!(ask(&format!("{accent}{darker}"))[0], resolved(accent));
    assert_eq!(ask(&format!("{accent}{darker}"))[2], resolved(darker));
    assert_eq!(ask(r#"<x14:color indexed="10"/><x14:color></x14:color>"#), ["#FF0000", "#FF7F7F", "#FFFFFF"]);
}

/// A scale has a say in the ground alone, in its place among the other rules by priority, in
/// whichever part of the file they stand.
#[test]
fn a_scale_counts_with_the_other_rules() {
    let is = |priority: usize, dxf: usize, more: &str| {
        rule("A1:C1", &format!(r#"type="cellIs" operator="greaterThan" dxfId="{dxf}" priority="{priority}" {more}"#), &["1"])
    };
    let scale_at = |priority: usize| scaled("A1:C1", priority, &[("num", "0"), ("num", "1")], &[LOW, HIGH]);
    let look = |blocks: &str| {
        let r = workbook(&[sheet(&[&[Some(("n", "0")), Some(("n", "5")), text("z")]], blocks)]);
        let page = r.paginate_all(&calibri_font_cache()).swap_remove(0);
        let colors: Vec<_> = page.cells.iter().map(|cell| cell.look.font.color.clone()).collect();
        (grounds(&r, 3, 1).remove(0), colors)
    };
    let (blue, black) = ("#0000FF".to_string(), "#000000".to_string());
    // The text is greater than any number, and the scale says nothing of it.
    assert_eq!(look(&(scale_at(1) + &is(2, 1, ""))), ([LOW, HIGH, GREEN].map(String::from).to_vec(), vec![black.clone(), blue.clone(), blue.clone()]));
    assert_eq!(look(&(scale_at(3) + &is(2, 1, ""))).0, [LOW, GREEN, GREEN]);
    assert_eq!(look(&(is(1, 2, r#"stopIfTrue="1""#) + &scale_at(2))).0, [LOW, PAPER, PAPER]);
    // It cannot stop any itself.
    let stops = scale_at(1).replace("priority", r#"stopIfTrue="1" dxfId="0" priority"#);
    assert_eq!(look(&(stops + &is(2, 1, ""))), look(&(scale_at(1) + &is(2, 1, ""))));
    // Of two scales the stronger one, where it has a colour.
    let two = scaled("A1:A1", 1, &[("num", "0"), ("num", "1")], &[RED, RED]) + &scale_at(2);
    assert_eq!(look(&two).0, [RED, HIGH, PAPER]);
    let newer = r#"<x14:cfRule type="colorScale" priority="1"><x14:colorScale><x14:cfvo type="min"/><x14:cfvo type="max"/><x14:color rgb="FF0000FF"/><x14:color rgb="FF0000FF"/></x14:colorScale></x14:cfRule>"#;
    assert_eq!(look(&(scale_at(2) + &newer_rules(&[("B1", newer)]))).0, [LOW, "#0000FF", PAPER]);
}

/// A scale that is not whole shows nothing and harms nothing. One that asks for what is not
/// known has a say all the same, and only in numbers: weaker rules give them no ground.
#[test]
fn a_scale_that_cannot_be_worked_out_shows_nothing() {
    let weaker = rule("A1:C1", r#"type="cellIs" operator="greaterThan" dxfId="1" priority="9""#, &["1"]);
    let shown = |blocks: &str| {
        let r = workbook(&[sheet(&[&[Some(("n", "2")), Some(("n", "5")), text("z")]], blocks)]);
        let page = r.paginate_all(&calibri_font_cache()).swap_remove(0);
        assert!(page.cells.iter().all(|cell| cell.look.font.color == "#0000FF"), "the weaker rule is met: {blocks}");
        grounds(&r, 3, 1).remove(0)
    };
    let look = |points: &[(&str, &str)], colors: &[&str]| shown(&(scaled("A1:C1", 1, points, colors) + &weaker));
    let two = [LOW, HIGH];
    let broken: [(&[_], &[_]); 6] = [
        (&[], &[]), (&ENDS[..1], &two[..1]), (&ENDS, &two[..1]), (&ENDS[..1], &two), (&ENDS, &[LOW, RED, HIGH]),
        (&[("min", ""), ("num", "3"), ("num", "4"), ("max", "")], &[LOW, RED, RED, HIGH]),
    ];
    for (points, colors) in broken {
        assert_eq!(look(points, colors), [GREEN; 3], "{points:?}");
    }
    // An error is no number to begin with, as in a rule with a formula.
    assert_eq!(look(&[("min", ""), ("formula", "1/0")], &two), [GREEN; 3]);
    for (kind, value) in [
        ("formula", "MAX($A$1:$C$1)"), ("num", "Total"), ("num", ""), ("percent", "101"), ("percent", "-1"), ("percentile", "100.5"), ("percentile", ""),
    ] {
        assert_eq!(look(&[("min", ""), (kind, value)], &two), [PAPER, PAPER, GREEN], "{kind} {value}");
    }
    for point in [r#"<cfvo type="autoMid"/>"#, "<cfvo/>", r#"<cfvo type="num"/>"#] {
        let inside = scale(&ENDS[..1], &two).replace("<color rgb=\"FFF8696B", &format!("{point}<color rgb=\"FFF8696B"));
        let newer = newer_rules(&[("A1:C1", &format!(r#"<x14:cfRule type="colorScale" priority="1">{inside}</x14:cfRule>"#))]);
        assert_eq!(shown(&(weaker.clone() + &newer)), [PAPER, PAPER, GREEN], "{point}");
    }
}

/// The cells of some rows that have a fill.
fn filled(r: &SmlRenderer, fc: &FontCache, first: u32, last: u32) -> Vec<String> {
    let page = r.window_page(0, fc, first, last, 0.0).expect("a window");
    page.cells.iter().filter(|cell| cell.look.fill.is_some()).map(|cell| cell.ref_a1.clone()).collect()
}

/// The rows of a sheet are gone over once, and what comes of it stays when all blocks of rows
/// that were read are let go.
#[test]
fn the_rows_are_gone_over_once() {
    let fc = calibri_font_cache();
    let rows: String = (1..=20_000).map(|row| format!(r#"<row r="{row}"><c r="A{row}"><v>{row}</v></c><c r="B{row}" t="str"><v>x</v></c></row>"#)).collect();
    let scales = grey("A1:B20000", &ENDS) + &scaled("A1:A9", 2, &[("num", "0"), ("formula", "TODAY()")], &[LOW, HIGH]);
    let r = workbook(&[format!("<sheetData>{rows}</sheetData>{scales}"), sheet(&[], "")]);
    let known = || r.found.borrow().get(&0).cloned();
    let points = |points| Some(Found::Points(points));
    let texts = || r.window_page(0, &fc, 30_000, 30_040, 0.0).expect("a window").cells.len();
    assert_eq!((texts(), known()), (0, None), "no number has asked yet");
    assert_eq!(filled(&r, &fc, 1, 2), ["A1", "A2"]);
    let first = known().expect("the points");
    assert_eq!(first[0], points(Ok(vec![1.0, 20_000.0])));
    for block in 0..80 {
        filled(&r, &fc, 1 + block * 256, 2 + block * 256);
    }
    assert_eq!(r.chunk_count(), window::CHUNK_CAPACITY, "the first rows are gone");
    assert!(Rc::ptr_eq(&first, &known().expect("the points")));
    assert_eq!(first[1], points(Err(CellValue::Unknown)), "no one has told the time");
    r.set_now(DateTime { year: 2026, month: 12, day: 25, hour: 13, minute: 0, second: 0 });
    filled(&r, &fc, 1, 2);
    assert_eq!(known().expect("the points")[1], points(Ok(vec![0.0, 46_381.0])));
}

/// A sheet of 1,000 rows with ten numbers in each, and `more`.
pub(super) fn block_of_numbers(more: &str) -> SmlRenderer {
    let row = |row: u32| format!("<row>{}</row>", (1..=10).map(|col| format!("<c><v>{}</v></c>", row * col)).collect::<String>());
    workbook(&[format!("<sheetData>{}</sheetData>{more}", (1..=1000).map(row).collect::<String>())])
}

/// Which rules of a sheet that go by its cells have what they need of them, by their priority.
/// Of the cell B2 it can be said then whether it is there twice.
pub(super) fn known(r: &SmlRenderer) -> Vec<bool> {
    let index = &r.indexes[0];
    let is_known = |found: &Found| match found {
        Found::Points(points) => points.is_ok(),
        Found::Twice(twice) => twice.has((2, 2)).is_some(),
    };
    index.rules.find(index, &r.shared_strings, r, false).iter().flatten().map(is_known).collect()
}

/// `count` scales in a block of their own, the first the strongest.
fn many(count: usize, sqref: &str, points: &[(&str, &str)]) -> String {
    let inside = scale(points, &[LOW, HIGH]);
    let rules: String = (1..=count).map(|n| format!(r#"<cfRule type="colorScale" priority="{n}">{inside}</cfRule>"#)).collect();
    format!(r#"<conditionalFormatting sqref="{sqref}">{rules}</conditionalFormatting>"#)
}

/// The pass looks at so many numbers for all scales of a sheet, which is counted by its rows
/// before one is read. The later scales of the file are not known, whatever their priority, and
/// one that is small enough still is.
#[test]
fn a_pass_looks_at_only_so_many_numbers() {
    // A scale takes 11,000: a row and ten cells for each of a thousand.
    let most = (1 << 26) / 11_000;
    let before = std::time::Instant::now();
    let found = known(&block_of_numbers(&many(most + 100, "A1:XFD1048576", &ENDS)));
    assert_eq!((found.len(), found.iter().take_while(|known| **known).count()), (most + 100, most));
    assert!(found[most..].iter().all(|known| !known));
    // An area over rows that are not there costs nothing, and one over few of them little.
    let small = many(10, "A5000:J90000 A1:J2", &ENDS);
    let found = known(&block_of_numbers(&(many(most, "A1:J1000", &ENDS) + &small)));
    assert_eq!(found.iter().filter(|known| **known).count(), most + 10);
    assert!(before.elapsed().as_secs() < 60, "{:?}", before.elapsed());
    // The last one in the file is the strongest here, and the others show nothing in its place.
    let r = block_of_numbers(&(many(most, "A1:J1000", &ENDS) + &grey("A1:J1000", &ENDS).replace(r#"priority="1""#, r#"priority="0""#)));
    assert!(filled(&r, &calibri_font_cache(), 1, 20).is_empty());
}

/// Of the numbers that are kept for the place of one among all there are fewer still.
#[test]
fn a_pass_keeps_only_so_many_numbers() {
    let most = (1 << 23) / 10_000;
    let middle = [("min", ""), ("percentile", "50")];
    let found = known(&block_of_numbers(&(many(most + 1, "A1:J1000", &middle) + &many(1, "A1:J1000", &ENDS))));
    assert_eq!((found.len(), found.iter().filter(|known| !**known).count()), (most + 2, 1), "the last one that keeps them");
}

/// The formulas of points count with those of the other rules, and a scale that lost some of
/// its areas has no points either.
#[test]
fn a_scale_past_the_limits_of_the_rules_is_not_known() {
    // Each takes 2,000 values and as many operations, but one.
    let long = "1+".repeat(1999) + "1";
    let most = (1 << 18) / 3999;
    let found = known(&block_of_numbers(&many(most + 5, "A1:J1000", &[("num", "0"), ("num", &long)])));
    assert_eq!(found.iter().take_while(|known| **known).count(), most);
    assert!(found[most..].iter().all(|known| !known));

    let areas = |count: usize| format!("A1:J500 {}A501:J1000", (2..count).map(|n| format!("L{n} ")).collect::<String>());
    let whole = known(&block_of_numbers(&grey(&areas(65_536), &ENDS)));
    let cut = known(&block_of_numbers(&grey(&areas(65_537), &ENDS)));
    assert_eq!((whole, cut), (vec![true], vec![false]));
    // All areas of a rule count in each of its cells, so none of them can be left out.
    let two = many(2, &areas(40_000), &ENDS);
    let r = block_of_numbers(&two);
    assert_eq!((known(&r), filled(&r, &calibri_font_cache(), 1, 1).len()), (vec![true], 10));
}
