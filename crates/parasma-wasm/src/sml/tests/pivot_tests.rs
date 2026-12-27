//! Pivot tables (§18.10.1.73): which cells each element of their style shows in, in each form
//! that a pivot table can have.

use std::collections::HashMap;

use crate::engine::displaylist::RecordingPainter;
use crate::sml::{grid, render, SmlRenderer};

use super::calibri_font_cache;
use super::filter_tests::cells;
use super::look_tests::{drawn, views, Drawn, NS};
use super::rule_tests::{ground, PAPER, YELLOW};
use super::table_tests::{edges, open_related, table, FAR, LIGHT, PALE};

/// The elements that a style can have for a pivot table (§18.18.77), each with the letter that
/// stands for it here. The later goes over the earlier (§18.8.41).
const ELEMENTS: [(char, &str); 25] = [
    ('w', "wholeTable"),
    ('p', "pageFieldLabels"),
    ('v', "pageFieldValues"),
    ('m', "firstColumnStripe"),
    ('n', "secondColumnStripe"),
    ('r', "firstRowStripe"),
    ('s', "secondRowStripe"),
    ('f', "firstColumn"),
    ('H', "headerRow"),
    ('h', "firstHeaderCell"),
    ('x', "firstSubtotalColumn"),
    ('y', "secondSubtotalColumn"),
    ('z', "thirdSubtotalColumn"),
    ('_', "blankRow"),
    ('a', "firstSubtotalRow"),
    ('b', "secondSubtotalRow"),
    ('c', "thirdSubtotalRow"),
    ('A', "firstColumnSubheading"),
    ('B', "secondColumnSubheading"),
    ('C', "thirdColumnSubheading"),
    ('1', "firstRowSubheading"),
    ('2', "secondRowSubheading"),
    ('3', "thirdRowSubheading"),
    ('L', "lastColumn"),
    ('T', "totalRow"),
];

pub(super) const COMPACT: &str = "";
pub(super) const OUTLINE: &str = r#" compact="0""#;
pub(super) const TABULAR: &str = r#" compact="0" outline="0""#;
const ALL: &str = r#"showRowHeaders="1" showColHeaders="1" showLastColumn="1""#;

/// The lines of one axis: `i` for an item, `s` for a subtotal, `b` for a blank line and `g` for
/// a grand total, then how many fields it takes from the line before and how many it names.
fn lines(name: &str, lines: &str) -> String {
    let line = |line: &str| {
        let kind = match &line[..1] { "s" => r#" t="default""#, "b" => r#" t="blank""#, "g" => r#" t="grand""#, _ => "" };
        let (same, named) = (line.get(1..2).unwrap_or("0"), line.get(2..3).map_or(1, |n| n.parse().expect("a digit")));
        format!(r#"<i{kind} r="{same}">{}</i>"#, r#"<x v="1"/>"#.repeat(named))
    };
    format!("<{name}>{}</{name}>", lines.split(' ').map(line).collect::<String>())
}

/// The part of a pivot table: its place, the form of all its fields, the fields of each axis with
/// its lines, and what follows them. Field -2 is that of the values.
pub(super) fn pivot(location: &str, form: &str, rows: (&[i32], &str), cols: (&[i32], &str), more: &str) -> String {
    let axis = |name: &str, (of, items): (&[i32], &str)| {
        let of: String = of.iter().map(|field| format!(r#"<field x="{field}"/>"#)).collect();
        format!("<{name}Fields>{of}</{name}Fields>{}", lines(&format!("{name}Items"), items))
    };
    let of_values = if form == COMPACT { r#" outlineData="1""# } else { r#" compactData="0""# };
    let fields = format!(r#"<pivotField{form}><items><item x="0"/><item t="default"/></items></pivotField>"#).repeat(6);
    format!(
        r#"<pivotTableDefinition xmlns="{NS}" name="P"{of_values}><location {location}/><pivotFields>{fields}</pivotFields>{}{}{more}</pivotTableDefinition>"#,
        axis("row", rows),
        axis("col", cols),
    )
}

fn style(shows: &str) -> String {
    format!(r#"<pivotTableStyleInfo name="Look" {shows}/>"#)
}

/// One with two fields on rows and one on columns, at B2:E10.
fn usual(more: &str) -> String {
    pivot(r#"ref="B2:E10" firstHeaderRow="1" firstDataRow="2" firstDataCol="1""#, COMPACT, (&[0, 1], "i01 i11 i11 i01 i11 i11 g"), (&[2], "i01 i01 g"), more)
}

/// A workbook with parts of these kinds, whose style Look gives a colour to each of the `letters`.
fn open(letters: &str, sheet: &str, related: &[(&str, &str)]) -> SmlRenderer {
    let of_style = || (0..).zip(ELEMENTS).filter(|(_, (letter, _))| letters.contains(*letter));
    let looks: String = of_style().map(|(n, _)| format!(r#"<dxf><fill><patternFill><bgColor rgb="FF0000{:02X}"/></patternFill></fill></dxf>"#, n + 1)).collect();
    // The workbook has two other formats of this kind.
    let elements: String = of_style().zip(2..).map(|((_, (_, name)), id)| format!(r#"<tableStyleElement type="{name}" dxfId="{id}"/>"#)).collect();
    let more = format!(r#"{looks}</dxfs><tableStyles><tableStyle name="Look">{elements}</tableStyle></tableStyles>"#);
    open_related(&more, sheet, related)
}

/// What a workbook says for a style Look that has a thin green line on each side of an element.
fn boxed(element: &str) -> String {
    let sides = ["left", "right", "top", "bottom"].map(|side| format!(r#"<{side} style="thin"><color rgb="FF00AA00"/></{side}>"#)).concat();
    format!(r#"<dxf><border>{sides}</border></dxf></dxfs><tableStyles><tableStyle name="Look"><tableStyleElement type="{element}" dxfId="2"/></tableStyle></tableStyles>"#)
}

/// The letter of the element whose colour shows in each cell of the first `rows` rows and `cols`
/// columns, on the grid and on paper. A dot is for none, and an `o` for the cell's own fill.
fn seen(r: &SmlRenderer, rows: u32, cols: u32) -> Vec<String> {
    let [on_grid, on_paper] = views(r, &calibri_font_cache()).map(|view| {
        let letter = |color: &str| match color {
            PAPER => '.',
            YELLOW => 'o',
            _ => u8::from_str_radix(&color[5..], 16).ok().and_then(|n| ELEMENTS.get(usize::from(n) - 1)).map_or('?', |(letter, _)| *letter),
        };
        (1..=rows).map(|row| (1..=cols).map(|col| letter(ground(&view, col, row))).collect()).collect::<Vec<String>>()
    });
    assert_eq!(on_grid, on_paper, "the grid and paper");
    on_grid
}

#[track_caller]
fn check(part: &str, letters: &str, expected: &[&str]) {
    let r = open(letters, FAR, &[("pivotTable", part)]);
    assert_eq!(seen(&r, expected.len() as u32, expected[0].len() as u32), expected);
}

/// All but the stripes and those that lie below others everywhere.
const STRONG: &str = "wfHhxyz_abcABC123LT";

#[test]
fn a_compact_pivot_table_has_subheadings_and_totals() {
    check(&usual(&style(ALL)), STRONG, &[
        "......",
        ".hHHH.",
        ".HAAL.",
        ".111L.",
        ".fwwL.",
        ".fwwL.",
        ".111L.",
        ".fwwL.",
        ".fwwL.",
        ".TTTT.",
        "......",
    ]);
}

/// In the first the labels of both fields are in one row, and in the second each has its own.
/// The subtotals are below their items.
#[test]
fn fields_with_columns_of_their_own_begin_there() {
    let at = r#"ref="B2:F11" firstHeaderRow="1" firstDataRow="2" firstDataCol="3""#;
    let cols: (&[i32], &str) = (&[3], "i01 g");
    for form in [TABULAR, r#" outline="0""#] {
        check(&pivot(at, form, (&[0, 1, 2], "i03 i21 s11 i12 s11 s01 b01 g"), cols, &style(ALL)), STRONG, &[
            ".......",
            ".hhhHH.",
            ".HHHAL.",
            ".12fwL.",
            ".12fwL.",
            ".1bbbL.",
            ".12fwL.",
            ".1bbbL.",
            ".aaaaL.",
            ".____L.",
            ".TTTTT.",
            ".......",
        ]);
    }
    check(&pivot(at, OUTLINE, (&[0, 1, 2], "i01 i11 i21 i21 s11 s01 b01 g"), cols, &style(ALL)), STRONG, &[
        ".......",
        ".hhhHH.",
        ".HHHAL.",
        ".1111L.",
        ".f222L.",
        ".fffwL.",
        ".fffwL.",
        ".fbbbL.",
        ".aaaaL.",
        ".____L.",
        ".TTTTT.",
        ".......",
    ]);
}

/// In the tabular form the empty cells below an item look like it, down to its end. A field in
/// another form has its own look, also next to one in this form.
#[test]
fn a_subheading_in_the_tabular_form_goes_on_below_its_item() {
    let at = r#"ref="B2:E8" firstHeaderRow="1" firstDataRow="1" firstDataCol="3""#;
    let lines = "i03 b11 i12 i21 s01 g";
    let part = |forms: [&str; 2], lines: &str, shows: &str| {
        let part = pivot(at, COMPACT, (&[0, 1, 2], lines), (&[], "i00"), &style(shows));
        forms.iter().fold(part, |part, form| part.replacen("<pivotField>", &format!("<pivotField{form}>"), 1))
    };
    let cases = [
        ("tabular", part([TABULAR; 2], lines, ALL), [".HHHH.", ".12fw.", ".1___.", ".12fw.", ".12fw.", ".aaaa.", ".TTTT."]),
        ("without subheadings", part([TABULAR; 2], lines, ""), [".wwww.", ".wwww.", ".____.", ".wwww.", ".wwww.", ".aaaa.", ".TTTT."]),
        ("tabular, then outline", part([TABULAR, OUTLINE], "i02 i21 i21 i11 i21 g", ALL), [".HHHH.", ".1222.", ".1ffw.", ".1ffw.", ".1222.", ".1ffw.", ".TTTT."]),
        ("outline, then tabular", part([OUTLINE, TABULAR], "i01 i12 i21 i12 s11 g", ALL), [".HHHH.", ".1111.", ".f2fw.", ".f2fw.", ".f2fw.", ".fbbb.", ".TTTT."]),
    ];
    for (name, part, expected) in cases {
        assert_eq!(seen(&open(STRONG, FAR, &[("pivotTable", &part)]), 8, 6)[1..], expected, "{name}");
    }
    // A total has no items, however many its line names.
    let total = part([TABULAR; 2], "i03 i21 i12 i21 s01 g03", ALL);
    assert_eq!(seen(&open("12", FAR, &[("pivotTable", &total)]), 8, 6)[5..], [".12...", "......", "......"]);

    // Its lines are around all of these cells.
    for view in views(&open_related(&boxed("firstRowSubheading"), FAR, &[("pivotTable", &part([TABULAR; 2], "i03 i21 i03 i12 s01 g", ALL))]), &calibri_font_cache()) {
        assert_eq!(lines_of("#00AA00", &view, (3, 8)), [".+|.....", ".||.....", ".+|.....", ".||.....", "._......", "........"]);
    }
}

#[test]
fn a_level_after_the_third_has_the_look_of_the_second_or_the_third() {
    let at = r#"ref="B2:C12" firstHeaderRow="1" firstDataRow="1" firstDataCol="1""#;
    let part = pivot(at, COMPACT, (&[0, 1, 2, 3, 4, 5], "i01 i11 i21 i31 i41 i51 s41 s31 s21 s01"), (&[], "i00"), &style(ALL));
    check(&part, STRONG, &["....", ".HH.", ".11.", ".22.", ".33.", ".22.", ".33.", ".fw.", ".cc.", ".bb.", ".cc.", ".aa.", "...."]);
}

/// A subtotal begins in the row of its caption, and the caption is a subheading.
#[test]
fn columns_have_subheadings_and_subtotals_too() {
    let at = r#"ref="B2:I7" firstHeaderRow="1" firstDataRow="3" firstDataCol="1""#;
    let part = pivot(at, COMPACT, (&[0], "i01 i01 g"), (&[1, 2], "i02 i11 s01 i02 i11 s01 g"), &style(ALL));
    check(&part, STRONG, &["..........", ".hHHHHHHH.", ".hAAAAAAL.", ".HBBABBAL.", ".fwwxwwxL.", ".fwwxwwxL.", ".TTTTTTTT.", ".........."]);
    // Without the subheadings the subtotals show up to their captions.
    check(&part, "Hxy", &["..........", ".HHHHHHHH.", ".HHHxHHxH.", ".HHHxHHxH.", "....x..x..", "....x..x..", "....x..x..", ".........."]);
}

#[test]
fn several_values_have_captions_on_columns_or_on_rows() {
    let on_cols = pivot(r#"ref="B2:D5" firstHeaderRow="0" firstDataRow="1" firstDataCol="1""#, COMPACT, (&[0], "i01 i01 g"), (&[-2], "i01 i01"), &style(ALL));
    check(&on_cols, STRONG, &[".....", ".HAA.", ".fww.", ".fww.", ".TTT.", "....."]);
    // The field of the values has the first column alone, or shares it with those after it.
    let compact = pivot(r#"ref="B2:D7" firstHeaderRow="1" firstDataRow="1" firstDataCol="2""#, COMPACT, (&[-2, 0, 1], "i01 i11 i21 i11 i21"), (&[], "i00"), &style(ALL));
    check(&compact, STRONG, &[".....", ".HHH.", ".111.", ".222.", ".ffw.", ".222.", ".ffw.", "....."]);
    let tabular = pivot(r#"ref="B2:E6" firstHeaderRow="1" firstDataRow="1" firstDataCol="3""#, TABULAR, (&[-2, 0, 1], "i03 i21 i12 i21"), (&[], "i00"), &style(ALL));
    check(&tabular, STRONG, &["......", ".HHHH.", ".12fw.", ".12fw.", ".12fw.", ".12fw.", "......"]);
}

/// The five switches (§18.10.1.74), each off where the four others are on, and then on alone.
#[test]
fn each_switch_takes_its_elements_away() {
    let names = ["showRowHeaders", "showColHeaders", "showLastColumn", "showRowStripes", "showColStripes"];
    let shown = |is_on: &dyn Fn(usize) -> bool| {
        let shows: String = (names.iter().enumerate()).map(|(n, name)| format!(r#"{name}="{}" "#, u32::from(is_on(n)))).collect();
        let r = open("mnrsfHhA1LT", FAR, &[("pivotTable", &usual(&style(&shows)))]);
        seen(&r, 10, 5).into_iter().skip(1).map(|row| row[1..].to_string()).collect::<Vec<_>>()
    };
    let expected: [(&str, [&str; 9]); 5] = [
        ("showRowHeaders", ["HHHH", "HAAL", "rrrL", "sssL", "rrrL", "sssL", "rrrL", "sssL", "TTTT"]),
        ("showColHeaders", ["f...", "f..L", "111L", "fssL", "frrL", "111L", "frrL", "fssL", "TTTT"]),
        ("showLastColumn", ["hHHH", "HAAH", "1111", "fsss", "frrr", "1111", "frrr", "fsss", "TTTT"]),
        ("showRowStripes", ["hHHH", "HAAL", "111L", "fmnL", "fmnL", "111L", "fmnL", "fmnL", "TTTT"]),
        ("showColStripes", ["hHHH", "HAAL", "111L", "fssL", "frrL", "111L", "frrL", "fssL", "TTTT"]),
    ];
    for (n, (name, cells)) in expected.into_iter().enumerate() {
        assert_eq!(shown(&|switch| switch != n), cells, "{name} off");
    }
    assert_eq!(shown(&|switch| switch == 4), ["....", "....", ".mnm", ".mnm", ".mnm", ".mnm", ".mnm", ".mnm", "TTTT"], "column stripes alone");
}

/// One empty row is between them and the table.
#[test]
fn page_fields_stand_above_their_table() {
    let part = |rows: u32, cols: u32, count: usize, attributes: &str, at: &str| {
        let location = format!(r#"ref="{at}" firstHeaderRow="1" firstDataRow="1" firstDataCol="1" rowPageCount="{rows}" colPageCount="{cols}""#);
        let fields = r#"<pageField fld="4" hier="-1"/>"#.repeat(count);
        let part = pivot(&location, COMPACT, (&[0], "i01 g"), (&[], "i00"), &format!("<pageFields>{fields}</pageFields>{}", style(ALL)));
        part.replacen("<pivotTableDefinition", &format!("<pivotTableDefinition {attributes}"), 1)
    };
    let table = [".HH......", ".fw......", ".TT......"];
    let cases: [(String, &[&str]); 6] = [
        (part(1, 1, 1, "", "B6:C8"), &[".........", ".........", ".........", ".pv......", "........."]),
        (part(2, 2, 3, "", "B6:C8"), &[".........", ".........", ".pv.pv...", ".pv......", "........."]),
        (part(2, 2, 3, r#"pageOverThenDown="1""#, "B6:C8"), &[".........", ".........", ".pv.pv...", ".pv......", "........."]),
        (part(3, 2, 4, "", "B6:C8"), &[".........", ".pv.pv...", ".pv......", ".pv......", "........."]),
        (part(3, 2, 4, r#"pageOverThenDown="1""#, "B6:C8"), &[".........", ".pv.pv...", ".pv.pv...", ".........", "........."]),
        // There is no room for them.
        (part(5, 1, 5, "", "B6:C8"), &["........."; 5]),
    ];
    for (n, (part, above)) in cases.iter().enumerate() {
        let r = open("wfHhT1pv", FAR, &[("pivotTable", part)]);
        assert_eq!(seen(&r, 8, 9), [*above, &table].concat(), "case {n}");
    }
}

#[test]
fn what_a_cell_has_of_its_own_goes_before_its_pivot_table() {
    let sheet = r#"<sheetData><row r="1"><c r="A1"/></row><row r="4"><c r="B4" s="1"/><c r="C4"/></row><row r="14"><c r="I14"><f>1</f></c></row></sheetData>"#;
    let r = open(STRONG, sheet, &[("pivotTable", &usual(&style(ALL)))]);
    assert_eq!(seen(&r, 5, 5)[2..], [".HAAL", ".o11L", ".fwwL"][..]);
}

/// A part that says less than it should shows what is known, and one that says more no more than
/// its cells.
#[test]
fn a_part_that_does_not_fit_its_cells_shows_what_it_can() {
    let at = r#"ref="B2:C4" firstHeaderRow="1" firstDataRow="1" firstDataCol="1""#;
    let plain = [".....", ".HH..", ".fw..", ".fw..", "....."];
    let with = |rows: &str| pivot(at, COMPACT, (&[0], "i01"), (&[], "i00"), &style(ALL)).replacen(&lines("rowItems", "i01"), rows, 1);
    let more = lines("rowItems", "i01 g i01 g g").replace("</rowItems>", r#"<i t="grand"><x/><x/></i></rowItems>"#);
    let cases = [
        ("no lines", with(""), plain),
        ("an empty list of them", with("<rowItems/>"), plain),
        ("too few", with(&lines("rowItems", "g")), [".....", ".HH..", ".TT..", ".fw..", "....."]),
        ("too many", with(&more), [".....", ".HH..", ".fw..", ".TT..", "....."]),
        ("a header higher than the table", usual(&style(ALL)).replace(r#"ref="B2:E10""#, r#"ref="B2:C3""#).replace(r#"DataRow="2""#, r#"DataRow="9""#), [".....", ".hH..", ".HA..", ".....", "....."]),
        ("numbers that are none", with(&more).replace(r#"r="0""#, r#"r="x""#), [".....", ".HH..", ".fw..", ".TT..", "....."]),
        ("one cell, which is yet to be filled", with("").replace("B2:C4", "B2:B2"), ["....."; 5]),
        ("no place", with("").replace("ref=", "is="), ["....."; 5]),
        ("no size of its header", with("").replace("firstDataRow=", "is="), ["....."; 5]),
        ("the end of the file too early", with("")[..200].into(), ["....."; 5]),
    ];
    for (name, part, expected) in cases {
        assert_eq!(seen(&open(STRONG, FAR, &[("pivotTable", &part)]), 5, 5), expected, "{name}");
    }
}

/// Newer programs add parts of the same names, which are not for older ones.
#[test]
fn what_an_extension_says_is_not_taken_for_the_table() {
    let newer = r#"<extLst><ext uri="{a}" xmlns:x14="b"><x14:pivotTableDefinition compactData="0" pageOverThenDown="1"/><x14:pivotField compact="0"/></ext></extLst>"#;
    let at = r#"ref="B2:D6" firstHeaderRow="1" firstDataRow="1" firstDataCol="2""#;
    let form = |n: usize| if n == 0 { OUTLINE } else { COMPACT };
    let field = |n: usize| format!(r#"<pivotField{}><items><item x="0"/></items>{newer}</pivotField>"#, form(n));
    let part = pivot(at, COMPACT, (&[0, 1, 2, 3], "i01 i11 i21 i31"), (&[], "i00"), &format!("{newer}{}{newer}", style(ALL)));
    let from = part.find("<pivotFields>").expect("fields");
    let to = part.find("</pivotFields>").expect("their end");
    let part = format!("{}<pivotFields>{}{}", &part[..from], (0..4).map(field).collect::<String>(), &part[to..]);
    // The first field alone has a column of its own.
    check(&part, STRONG, &[".....", ".HHH.", ".111.", ".f22.", ".f33.", ".ffw.", "....."]);
}

#[test]
fn a_pivot_table_shows_only_where_no_other_table_is() {
    let below = table(r#"ref="D4:F6""#, r#"name="Look""#);
    let part = |at: &str| usual(&style(ALL)).replace("B2:E10", at);
    let r = open(STRONG, FAR, &[("pivotTable", &part("B2:E10")), ("table", &below), ("pivotTable", &part("G4:I5")), ("pivotTable", &part("H5:I9"))]);
    assert_eq!(seen(&r, 6, 9), [".........", ".........", ".........", "...HHHhHH", "...wwwHAA", "...www..."]);
}

/// One part is read once for a sheet, however many relationships lead to it.
#[test]
fn a_sheet_can_lead_to_one_part_many_times() {
    let first = usual(&style(ALL));
    let last = first.replace("B2:E10", "G2:I10");
    let mut parts = vec![("pivotTable", &*first); 5000];
    parts.push(("pivotTable", &last));
    assert_eq!(seen(&open(STRONG, FAR, &parts), 3, 9), [".........", ".hHHH.hHH", ".HAAL.HAA"]);
}

/// Each page field takes as much of what a workbook can have as a table does. Sixteen tables with
/// 255 of them take all of it.
#[test]
fn page_fields_count_as_tables_of_the_workbook() {
    let last = usual(&style(ALL));
    let pages = format!("<pageFields>{}</pageFields>", r#"<pageField fld="4"/>"#.repeat(255));
    let part = |n: u8| {
        let col = char::from(b'A' + n);
        let location = format!(r#"ref="{col}{0}300:{col}{1}302" firstHeaderRow="1" firstDataRow="1" firstDataCol="1" rowPageCount="255" colPageCount="1""#, 'A', 'B');
        pivot(&location, COMPACT, (&[0], "i01 g"), (&[], "i00"), &pages)
    };
    let shown_after = |count: u8| {
        let before: Vec<String> = (0..count).map(part).collect();
        let parts: Vec<(&str, &str)> = before.iter().chain([&last]).map(|part| ("pivotTable", part.as_str())).collect();
        seen(&open(STRONG, FAR, &parts), 3, 5)
    };
    assert_eq!(shown_after(15), [".....", ".hHHH", ".HAAL"]);
    assert_eq!(shown_after(16), ["....."; 3]);
}

/// As in a table.
#[test]
fn the_rows_that_do_not_show_do_not_count_in_the_stripes() {
    let sheet = r#"<sheetData><row r="1"><c r="A1"/></row><row r="5" hidden="1"/><row r="14"><c r="I14"><v>1</v></c></row></sheetData>"#;
    let r = open("rs", sheet, &[("pivotTable", &usual(&style(r#"showRowStripes="1""#)))]);
    let expected = [".....", ".....", ".....", ".rrrr", ".ssss", ".rrrr", ".ssss"];
    assert_eq!(seen(&r, 7, 5), expected, "the rows 1 to 4 and 6 to 8");
}

/// The style of most files, which the standard has in a picture (§18.18.77). A name that nobody
/// knows gives none.
#[test]
fn a_pivot_table_has_the_look_of_its_built_in_style() {
    let cell = |name: &str| format!(r#"<c r="{name}" t="str"><v>{name}</v></c>"#);
    let row = |n: u32| format!(r#"<row r="{n}">{}</row>"#, ["B", "C", "E"].map(|col| cell(&format!("{col}{n}"))).concat());
    let sheet = format!(r#"<sheetData><row r="1"><c r="A1"/></row>{}<row r="14"><c r="I14"><f>1</f></c></row></sheetData>"#, (2..=10).map(row).collect::<String>());
    let named = |name: &str| usual(&style(ALL)).replace("Look", name);
    for view in views(&open("", &sheet, &[("pivotTable", &named("PivotStyleLight16"))]), &calibri_font_cache()) {
        let filled = [2, 3, 10];
        for row in 2..=10 {
            assert_eq!(ground(&view, 3, row), if filled.contains(&row) { PALE } else { PAPER }, "row {row}");
        }
        assert_eq!([4, 5, 10].map(|row| edges(&view, 3, row)[0]), [LIGHT; 3], "the lines below the header and a subheading and above the total");
        let bold: Vec<_> = view.texts.iter().filter(|text| text.font.contains("bold")).map(|text| &*text.text).collect();
        assert_eq!(bold, ["B2", "C2", "E2", "B3", "C3", "E3", "B4", "C4", "E4", "B7", "C7", "E7", "B10", "C10", "E10"]);
    }
    for name in ["PivotStyleLight29", ""] {
        let r = open(STRONG, &sheet, &[("pivotTable", &named(name))]);
        assert_eq!(seen(&r, 10, 5), ["....."; 10], "{name}");
    }
}

const GRIDLINE: &str = "#d4d4d4";

/// The cells from column A to H in the rows from the first to the last of `rows`: `|` where a
/// line of a colour shows at the left of one, `_` above it, `+` for both and a dot for none.
fn lines_of(color: &str, view: &Drawn, rows: (u32, u32)) -> Vec<String> {
    let cell = |col, row| match edges(view, col, row).map(|shown| shown == color) {
        [true, true] => '+',
        [true, false] => '_',
        [false, true] => '|',
        [false, false] => '.',
    };
    (rows.0..=rows.1).map(|row| (1..=8).map(|col| cell(col, row)).collect()).collect()
}

fn gridlines(view: &Drawn, rows: (u32, u32)) -> Vec<String> {
    lines_of(GRIDLINE, view, rows)
}

/// The lines around the captions of the first column field: one box for the columns of an item,
/// and one down to the end of the header for a subtotal.
#[test]
fn a_column_subheading_has_its_lines_around_it() {
    let at = r#"ref="A2:H7" firstHeaderRow="1" firstDataRow="3" firstDataCol="1""#;
    let part = pivot(at, COMPACT, (&[0], "i01 i01 g"), (&[1, 2], "i02 i11 s01 i02 i11 s01 g"), &style(ALL));
    for view in views(&open_related(&boxed("firstColumnSubheading"), FAR, &[("pivotTable", &part)]), &calibri_font_cache()) {
        assert_eq!(lines_of("#00AA00", &view, (2, 5)), ["........", ".+_++_+|", ".__|+_||", "..._.._."]);
    }
}

/// A pivot table without a style at C4:F6, with a page field above it, in a sheet that prints
/// its gridlines.
fn plain(view: &str, rows: &str, after: &str) -> SmlRenderer {
    let at = r#"ref="C4:F6" firstHeaderRow="1" firstDataRow="1" firstDataCol="1" rowPageCount="1" colPageCount="1""#;
    let part = pivot(at, COMPACT, (&[0], "i01 g"), (&[], "i00"), r#"<pageFields><pageField fld="4" hier="-1"/></pageFields>"#);
    let sheet = format!(r#"{view}<sheetData><row r="1"><c r="A1"/></row>{rows}<row r="14"><c r="I14"><f>1</f></c></row></sheetData>{after}<printOptions gridLines="1"/><pageMargins left="1" right="1" top="1" bottom="1" header="0.3" footer="0.3"/>"#);
    open("", &sheet, &[("pivotTable", &part)])
}

/// In the compact form, as in the pictures of the built-in styles (§18.18.77), they end at its
/// edges, and are round its page fields.
#[test]
fn no_gridlines_are_inside_a_compact_pivot_table() {
    let inside = ["++++++++", "++++++++", "+++___++", "++|...++", "++|...++", "++++++++"];
    let row = |cell: &str| format!(r#"<row r="5"><c r="{cell}" t="str"><v>as long as two of the cells are</v></c></row>"#);
    let cases = [
        ("no cells", plain("", "", ""), inside),
        ("a text that runs over the next cell", plain("", &row("C5"), ""), inside),
        ("merged cells", plain("", "", r#"<mergeCells><mergeCell ref="D5:E6"/></mergeCells>"#), inside),
        // The edge goes from under it.
        ("a text from the left", plain("", &row("B5"), ""), ["++++++++", "++++++++", "+++___++", "++....++", "++|...++", "++++++++"]),
    ];
    for (name, r, expected) in cases {
        for view in views(&r, &calibri_font_cache()) {
            assert_eq!(gridlines(&view, (2, 7)), expected, "{name}");
        }
    }
    let none = plain(r#"<sheetViews><sheetView showGridLines="0" workbookViewId="0"/></sheetViews>"#, "", "");
    assert_eq!(gridlines(&views(&none, &calibri_font_cache())[0], (3, 7)), ["|......."; 5], "only the edge of the headings");
}

/// In the tabular form of a field on rows they go through it. What the table says of itself is
/// for new fields.
#[test]
fn gridlines_go_through_a_pivot_table_in_the_tabular_form() {
    let at = r#"ref="C4:F6" firstHeaderRow="1" firstDataRow="1" firstDataCol="2""#;
    let part = |form: &str, rows: &[i32]| pivot(at, form, (rows, "i02 g"), (&[2], "i01 g"), &style(ALL));
    // Its field number `n` alone is in the tabular form.
    let one = |n: usize| {
        let compact = part(COMPACT, &[0, 1]);
        let (from, name) = compact.match_indices("<pivotField>").nth(n).expect("a field");
        format!(r#"{}<pivotField outline="0">{}"#, &compact[..from], &compact[from + name.len()..])
    };
    let says = |part: String, outline: &str| part.replacen(r#" name="P""#, &format!(r#" name="P" outline="{outline}""#), 1);
    let cases = [
        ("compact", part(COMPACT, &[0, 1]), false),
        ("outline", part(OUTLINE, &[0, 1]), false),
        ("tabular", part(TABULAR, &[0, 1]), true),
        ("the first field on rows", one(0), true),
        ("the last field on rows", one(1), true),
        ("the field on columns", one(2), false),
        ("compact, and new fields tabular", says(part(COMPACT, &[0, 1]), "0"), false),
        ("tabular, and new fields not", says(part(TABULAR, &[0, 1]), "1"), true),
        ("the field of the values", part(COMPACT, &[-2, 0]), false),
        ("the same, tabular", part(COMPACT, &[-2, 0]).replace(r#"outlineData="1""#, ""), true),
        ("no field on rows", part(TABULAR, &[]), false),
    ];
    let sheet = format!(r#"{FAR}<printOptions gridLines="1"/>"#);
    for (name, part, go_through) in cases {
        for view in views(&open("", &sheet, &[("pivotTable", &part)]), &calibri_font_cache()) {
            let expected = if go_through { ["++++++++"; 5] } else { ["++++++++", "+++___++", "++|...++", "++|...++", "++++++++"] };
            assert_eq!(gridlines(&view, (3, 7)), expected, "{name}");
        }
    }
}

/// Where the edges do not show, no line is in their place.
#[test]
fn a_pivot_table_that_begins_out_of_view_has_no_gridline_there() {
    let fc = calibri_font_cache();
    let scrolled = |r: &SmlRenderer, (x, y): (f64, f64)| {
        let rec = RecordingPainter::new();
        r.paint_grid_into(&rec, 0, x, y, 1200.0, 600.0, 1.0, &fc, &Default::default(), None, None, None).expect("grid");
        drawn(rec.take(), r.ensure_geom(0, &fc).expect("a grid").geom.gutters())
    };
    // D5 is the first cell in view, and lies under the edges of the headings.
    let view = scrolled(&plain("", "", ""), (3.0 * 61.0, 4.0 * 20.0));
    assert_eq!(gridlines(&view, (1, 3)), ["+__+++++", "|..+++++", "++++++++"]);
    // Rows 1 to 4 stay, and the next one in view is row 6, below the line that parts them.
    let frozen = r#"<sheetViews><sheetView workbookViewId="0"><pane ySplit="4" topLeftCell="A5" state="frozen"/></sheetView></sheetViews>"#;
    let view = scrolled(&plain(frozen, "", ""), (0.0, 20.0));
    assert_eq!(gridlines(&view, (3, 6)), ["++++++++", "+++___++", "|||...||", "++++++++"]);
}

/// The page of paper that begins at D5, in the middle of the pivot table. The rows above it and
/// the columns before it fill the others.
#[test]
fn a_page_that_begins_inside_a_pivot_table_has_no_gridline_there() {
    let tall = (2..=4).map(|n| format!(r#"<row r="{n}" ht="206" customHeight="1"/>"#)).collect::<String>();
    let r = plain(r#"<cols><col min="1" max="3" width="28" customWidth="1"/></cols>"#, &tall, "");
    let fc = calibri_font_cache();
    let pages = r.paginate_all(&fc);
    let page = pages.iter().find(|page| (page.first_col, page.row_numbers[0]) == (4, 5)).expect("a page from D5 on");
    let rec = RecordingPainter::new();
    render::paint_sheet_page(&rec, page, 0.0, 0.0, 816.0, 1056.0, &fc, &HashMap::new(), &Default::default(), None).expect("paper");
    let view = drawn(rec.take(), grid::gutter_dims(page));
    // The columns D to F of the table, G to I beside it, and the end of the sheet.
    assert_eq!(gridlines(&view, (1, 3)), ["...+++|.", "...+++|.", "++++++|."]);
}

/// The captions of the row fields are in the last row of the header, and those of the column
/// fields above the items of the first. Those in the compact form share one.
#[test]
fn each_caption_of_a_field_has_a_button() {
    let three = r#"ref="B2:F11" firstHeaderRow="1" firstDataRow="2" firstDataCol="3""#;
    let wide = r#"ref="B2:I7" firstHeaderRow="1" firstDataRow="3" firstDataCol="1""#;
    let at = |labels: u32, first: u32| format!(r#"ref="B2:D8" firstHeaderRow="{first}" firstDataRow="1" firstDataCol="{labels}""#);
    let cases = [
        ("compact", usual(""), "C2 B3"),
        ("tabular", pivot(three, TABULAR, (&[0, 1, 2], "g"), (&[3], "g"), ""), "E2 B3 C3 D3"),
        ("outline", pivot(three, OUTLINE, (&[0, 1, 2], "g"), (&[3], "g"), ""), "E2 B3 C3 D3"),
        ("two fields on columns", pivot(wide, OUTLINE, (&[0], "g"), (&[1, 2], "g"), ""), "C2 D2 B4"),
        ("the same, compact", pivot(wide, COMPACT, (&[0], "g"), (&[1, 2], "g"), ""), "C2 B4"),
        // The field of the values has none, and neither has the caption of a lone one, `Sum of a`.
        ("values on columns", pivot(&at(1, 0), COMPACT, (&[0], "g"), (&[-2], "i01 i01"), ""), "B2"),
        ("values and a field on columns", pivot(wide, OUTLINE, (&[0], "g"), (&[-2, 1], "g"), ""), "D2 B4"),
        ("values on rows", pivot(&at(2, 1), TABULAR, (&[-2, 0], "g"), (&[], "i00"), ""), "C2"),
        ("no fields but values", pivot(&at(1, 1), COMPACT, (&[], "g"), (&[], "i00"), ""), ""),
        // There are more fields than columns.
        ("a table too narrow", pivot(&three.replace("F11", "D11"), OUTLINE, (&[0, 1, 2, 3, 4], "g"), (&[3], "g"), ""), "B3 C3 D3"),
        ("one cell", usual("").replace("B2:E10", "B2"), ""),
    ];
    for (name, part, expected) in cases {
        let r = open("", FAR, &[("pivotTable", &part)]);
        assert_eq!(cells(&r), expected, "{name}");
        assert!(views(&r, &calibri_font_cache())[1].marks.iter().all(|(color, _)| color != "#fafafa"), "{name}, on paper");
    }
    // Where a table is, a pivot table does not show, nor its button.
    let above = table(r#"ref="B2:C3" headerRowCount="0""#, r#"name="TableStyleLight1""#);
    assert_eq!(cells(&open("", FAR, &[("table", &above), ("pivotTable", &usual(""))])), "");
}

#[test]
fn the_button_of_a_field_says_whether_a_filter_is_set() {
    let paged = |attributes: &str, page: &str| {
        let part = usual(&format!(r#"<pageFields><pageField fld="4"{page}/><pageField fld="5"/></pageFields>"#));
        let part = part.replace("B2:E10", "B6:E14").replace("firstDataCol", r#"rowPageCount="1" colPageCount="2" firstDataCol"#);
        part.replacen("<pivotTableDefinition", &format!("<pivotTableDefinition{attributes}"), 1)
    };
    // The fields 0 and 1 are on rows and share a button, 2 is on columns, and 4 and 5 are above.
    let hides = |part: &str, field: usize| {
        let (at, item) = part.match_indices(r#"<item x="0"/>"#).nth(field).expect("a field");
        format!(r#"{}<item h="1" x="0"/>{}"#, &part[..at], &part[at + item.len()..])
    };
    let none = paged("", "");
    let cases = [
        ("none", none.clone(), "C4 F4 C6 B7"),
        ("an item of the second field that does not show", hides(&none, 1), "C4 F4 C6 B7*"),
        ("one of the field on columns", hides(&none, 2), "C4 F4 C6* B7"),
        ("a filter of the values of a field", none.replace("</pivotTableDefinition>", r#"<filters><filter fld="0" type="count"><autoFilter ref="A1"><filterColumn colId="0"><filters><filter val="5"/></filters></filterColumn></autoFilter></filter></filters></pivotTableDefinition>"#), "C4 F4 C6 B7*"),
        ("one item chosen above", paged("", r#" item="0""#), "C4* F4 C6 B7"),
        ("some items chosen above", hides(&none, 5), "C4 F4* C6 B7"),
        ("no captions", paged(r#" showHeaders="0""#, r#" item="0""#), "C4* F4"),
    ];
    for (name, part, expected) in cases {
        assert_eq!(cells(&open("", FAR, &[("pivotTable", &part)])), expected, "{name}");
    }
}
