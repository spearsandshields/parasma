//! The signs in front of the items of a pivot table (§18.10.1.73 `@showDrill`): which cells have
//! one, how far the label is moved for it, and what else goes by that.

use crate::engine::displaylist::DrawCmd;
use crate::sml::grid::geometry_hash;
use crate::sml::SmlRenderer;

use super::calibri_font_cache;
use super::look_tests::{drawn, painted, Drawn, Text};
use super::pivot_tests::{pivot, COMPACT, OUTLINE, TABULAR};
use super::table_tests::open_related;

const SIGN: &str = "#3d4e7c";

/// A box: its left and upper edge from the corner of the first cell, and `-` or `+`.
type Placed = (f64, f64, char);

/// The boxes among what a view draws: of each the lines of its sign.
fn boxes(view: &Drawn) -> Vec<Placed> {
    let mut boxes: Vec<Placed> = Vec::new();
    for (_, (x, y, w, h)) in view.marks.iter().filter(|(color, _)| color == SIGN) {
        match (*w, *h) {
            (5.0, 1.0) => boxes.push((x - 2.0, y - 4.0, '-')),
            (1.0, 5.0) => boxes.last_mut().expect("a line across before the one down").2 = '+',
            size => panic!("{size:?}"),
        }
    }
    boxes
}

/// What the grid and what paper draw, each with its boxes.
fn views(r: &SmlRenderer) -> [(Drawn, Vec<Placed>); 2] {
    let (views, corner) = painted(r, &calibri_font_cache());
    // The places of the boxes are exact, and not on whole pixels yet.
    views.map(|cmds: Vec<DrawCmd>| drawn(cmds, corner)).map(|view| {
        let boxes = boxes(&view);
        (view, boxes)
    })
}

/// A sheet with `rows` and the pivot table `part`.
fn open(rows: &str, part: &str) -> SmlRenderer {
    open_related("</dxfs>", &format!(r#"<sheetData><row r="1"><c r="A1"/></row>{rows}<row r="14"><c r="I14"><v>1</v></c></row></sheetData>"#), &[("pivotTable", part)])
}

/// The table `part` without signs.
fn without(part: &str) -> String {
    part.replacen("<pivotTableDefinition", r#"<pivotTableDefinition showDrill="0""#, 1)
}

/// The table `part` with its signs on paper too.
fn printed(part: &str) -> String {
    part.replacen("<pivotTableDefinition", r#"<pivotTableDefinition printDrill="1""#, 1)
}

/// The cells of columns B to F in the rows 2 to 9, each with its name as its text.
fn named() -> String {
    let cell = |col: char, row: u32| format!(r#"<c r="{col}{row}" t="str"><v>{col}{row}</v></c>"#);
    let cells = |row: u32| ('B'..='F').map(|col| cell(col, row)).collect::<String>();
    (2..=9).map(|row| format!(r#"<row r="{row}">{}</row>"#, cells(row))).collect()
}

/// The cells of [`named`] whose text is moved for a sign: their name, by how many pixels, and the
/// sign, if there is a box. On the grid and on paper.
fn moved(part: &str) -> [String; 2] {
    let [with, without] = [part.to_string(), without(part)].map(|part| views(&open(&named(), &part)));
    let one = |((with, boxes), (without, none)): ((Drawn, Vec<Placed>), (Drawn, Vec<Placed>))| {
        assert_eq!(none, []);
        assert_eq!(with.texts.len(), without.texts.len());
        let mut found = Vec::new();
        for (text, before) in with.texts.iter().zip(&without.texts) {
            let by = (text.x - before.x).round();
            // One line of a font of 11 points: a box is a little above its foot.
            let is_its = |(x, y, _): &&Placed| ((text.x - 13.0 - x).abs() < 1.0) && ((text.y - 10.0 - y).abs() < 1.0);
            match boxes.iter().find(is_its) {
                Some((.., sign)) => found.push(format!("{}{sign}{by}", text.text)),
                None if by != 0.0 => found.push(format!("{} {by}", text.text)),
                None => {}
            }
        }
        assert_eq!(found.iter().filter(|cell| !cell.contains(' ')).count(), boxes.len(), "each box has its text");
        found.join(", ")
    };
    let [[grid, paper], [plain_grid, plain_paper]] = [with, without];
    [one((grid, plain_grid)), one((paper, plain_paper))]
}

#[test]
fn an_item_with_others_inside_has_a_sign() {
    let labels = |count: u32| format!(r#"ref="B2:F9" firstHeaderRow="1" firstDataRow="1" firstDataCol="{count}""#);
    let on_cols = r#"ref="B2:F9" firstHeaderRow="1" firstDataRow="3" firstDataCol="1""#;
    let none: (&[i32], &str) = (&[], "i00");
    let cases = [
        // The field without others inside moves with those in its column.
        ("compact", pivot(&labels(1), COMPACT, (&[0, 1, 2], "i01 i11 i21 i11 s11 i01 s01 g"), none, ""), "B3-16, B4-20, B5 24, B6+20, B8+16"),
        ("outline", pivot(&labels(3), OUTLINE, (&[0, 1, 2], "i01 i11 i21 i11 s11 i01 s01 g"), none, ""), "B3-16, C4-16, C6+16, B8+16"),
        ("tabular", pivot(&labels(3), TABULAR, (&[0, 1, 2], "i03 i21 i12 s11 i11 i01 s01 g"), none, ""), "B3-16, C3-16, C5-16, C7+16, B8+16"),
        ("one field", pivot(&labels(1), COMPACT, (&[0], "i01 i01 i01 g"), none, ""), ""),
        ("two on columns", pivot(on_cols, COMPACT, (&[0], "i01 g"), (&[1, 2], "i02 i11 s01 i01"), ""), "C3-16, F3+16"),
        ("the values inside", pivot(&labels(1), COMPACT, (&[0, -2], "i01 i11 i11 g"), none, ""), ""),
        ("the values in the middle", pivot(&labels(1), COMPACT, (&[0, -2, 1], "i01 i11 i21 i11 i21 g"), none, ""), "B3-16, B4 20, B5 24, B6 20, B7 24"),
        ("the values inside on columns", pivot(on_cols, COMPACT, (&[0], "i01 g"), (&[1, -2], "i02 i11 i02 i11"), ""), ""),
        // There is nothing to go by.
        ("no lines", pivot(&labels(1), COMPACT, (&[0, 1], "g"), none, "").replace(r#"<i t="grand" r="0"><x v="1"/></i>"#, ""), ""),
        ("more fields than columns", pivot(r#"ref="B2:C9" firstHeaderRow="1" firstDataRow="1" firstDataCol="1""#, TABULAR, (&[0, 1, 2, 3], "i04 i31 g"), none, ""), "B3-16"),
    ];
    for (name, part, expected) in cases {
        assert_eq!(moved(&part), [expected, ""], "{name}");
        assert_eq!(moved(&printed(&part)), [expected; 2], "{name}, printed");
    }
}

/// Three fields on rows in B3:B5, with a row for an item of each. What it draws with these
/// `cells` and with `more` before the rows, after a `change` of the part of the table.
fn sheet(cells: [&str; 3], more: &str, change: impl Fn(&str) -> String) -> [(Drawn, Vec<Placed>); 2] {
    let at = r#"ref="B2:C6" firstHeaderRow="1" firstDataRow="1" firstDataCol="1""#;
    let part = change(&printed(&pivot(at, COMPACT, (&[0, 1, 2], "i01 i11 i21 g"), (&[], "i00"), "")));
    let rows: String = (3..).zip(cells).map(|(n, cell)| format!(r#"<row r="{n}"><c r="B{n}" {cell}</c></row>"#)).collect();
    let sheet = format!(r#"{more}<sheetData><row r="1"><c r="A1"/></row>{rows}<row r="14"><c r="I14" t="str"><v>end</v></c></row></sheetData>"#);
    views(&open_related("</dxfs>", &sheet, &[("pivotTable", &part)]))
}

fn text<'a>(view: &'a Drawn, start: &str) -> &'a Text {
    view.texts.iter().find(|text| text.text.starts_with(start)).unwrap_or_else(|| panic!("{start} in {:?}", view.texts))
}

fn as_it_is(part: &str) -> String {
    part.to_string()
}

/// Where column B begins.
const LEFT: f64 = 61.0;

/// In Excel for Mac the levels begin 19, 32 and 45 pixels from the edge of their cell, with an
/// indent for each. That is 9 pixels in Calibri, and 12 in the font here.
#[test]
fn the_levels_of_a_compact_table_stand_as_in_excel() {
    let cells = [r#"t="str"><v>year</v>"#, r#"s="7" t="str"><v>month</v>"#, r#"s="8" t="str"><v>day</v>"#];
    for (view, boxes) in sheet(cells, "", as_it_is) {
        let at = ["year", "month", "day"].map(|name| text(&view, name).x - LEFT);
        assert_eq!(at, [19.0, 32.0 + 3.0, 45.0 + 6.0]);
        let boxes: Vec<_> = boxes.iter().map(|(x, _, sign)| (x - LEFT, *sign)).collect();
        assert_eq!(boxes, [(6.0, '-'), (19.0 + 3.0, '-')], "13 before the text");
    }
}

/// It stays at the right of its cell and the box is before it. One that fills its cell needs no
/// more room than without a sign, and then there is no box.
#[test]
fn a_number_stays_where_it_is() {
    let cells = [r#"><v>2024</v>"#, r#"><v>12345678</v>"#, r#"><v>1</v>"#];
    for ((with, boxes), (without, _)) in sheet(cells, "", as_it_is).into_iter().zip(sheet(cells, "", without)) {
        assert_eq!(with.texts, without.texts);
        assert_eq!(boxes.len(), 1);
        let year = text(&with, "2024");
        assert!((year.x - 13.0 - boxes[0].0).abs() < 1.0 && year.x > LEFT + 20.0, "{boxes:?} before {year:?}");
    }
}

/// A label that wraps has less room, and its row is as high as it needs with that. The box is
/// before its first line.
#[test]
fn a_label_that_wraps_goes_round_its_sign() {
    let [cells, centred] = [r#"s="9" t="str"><v>one two three</v>"#, r#"s="11" t="str"><v>one two three</v>"#]
        .map(|label| [label, r#"t="str"><v>x</v>"#, r#"t="str"><v>y</v>"#]);
    let lines = |view: &Drawn| view.texts.iter().take_while(|text| text.text != "x").map(|text| text.text.clone()).collect::<Vec<_>>();
    for ((with, boxes), (without, _)) in sheet(cells, "", as_it_is).into_iter().zip(sheet(cells, "", without)) {
        assert_eq!([lines(&with), lines(&without)], [vec!["one", "two", "three"], vec!["one two", "three"]]);
        assert_eq!(text(&with, "x").y - text(&without, "x").y, 19.0, "one line more");
        assert!(with.texts[..3].iter().all(|line| line.x == LEFT + 19.0));
        let first = &with.texts[0];
        assert!((first.y - 10.0 - boxes[0].1).abs() < 1.0, "{boxes:?} before {first:?}");
    }
    for (view, boxes) in sheet(centred, "", as_it_is) {
        assert!((view.texts[0].x - 13.0 - boxes[0].0).abs() < 1.0, "{boxes:?} before the first line, not the longest: {:?}", view.texts);
    }
}

/// The rows are as high as that in each table of a sheet, whichever the file has first.
#[test]
fn labels_wrap_alike_in_two_tables() {
    let part = |rows: [u32; 2]| {
        let at = format!(r#"ref="B{}:C{}" firstHeaderRow="1" firstDataRow="1" firstDataCol="1""#, rows[0], rows[1]);
        pivot(&at, COMPACT, (&[0, 1], "i01 i11 g"), (&[], "i00"), "")
    };
    let row = |n: u32| format!(r#"<row r="{n}"><c r="B{n}" s="9" t="str"><v>one two three</v></c></row>"#);
    let sheet = format!("<sheetData>{}{}{}</sheetData>", row(3), row(10), row(14));
    let r = open_related("</dxfs>", &sheet, &[("pivotTable", &part([9, 12])), ("pivotTable", &part([2, 5]))]);
    let rails = r.window_page(0, &calibri_font_cache(), 1, 14, 0.0).expect("a window").row_rails;
    let height = |row: usize| rails[row] - rails[row - 1];
    assert_eq!([3, 10, 14].map(|row| height(row) - height(14)), [19.0, 19.0, 0.0], "one line more than in no table");
}

#[test]
fn a_page_with_signs_is_another_one_for_the_golden_hash() {
    let part = pivot(r#"ref="B2:C6" firstHeaderRow="1" firstDataRow="1" firstDataCol="1""#, COMPACT, (&[0, 1], "i01 i11 i01 g"), (&[], "i00"), "");
    let hash = |part: &str| geometry_hash(&open(&named(), part).paginate_all(&calibri_font_cache()));
    assert_eq!(hash(&part), hash(&without(&part)));
    assert_ne!(hash(&printed(&part)), hash(&part));
}

/// The label goes on over the next cells as before.
#[test]
fn a_box_lies_in_its_own_cell_or_does_not_show() {
    let cells = [r#"t="str"><v>a label</v>"#, r#"t="str"><v>x</v>"#, r#"t="str"><v>y</v>"#];
    let width = |pixels: f64| format!(r#"<cols><col min="2" max="2" width="{}" customWidth="1"/></cols>"#, pixels / 7.0);
    let count = |width: String, cells: [&str; 3]| {
        let [grid, paper] = sheet(cells, &width, as_it_is);
        assert!(grid.0.texts.iter().chain(&paper.0.texts).filter(|text| text.text == "a label").all(|text| text.x == LEFT + 19.0));
        [grid.1.len(), paper.1.len()]
    };
    assert_eq!(count(width(16.0), cells), [1; 2], "the second one has no room");
    assert_eq!(count(width(14.0), cells), [0; 2], "nor has the first");
    let of_rows = |points: f64| format!(r#"<sheetFormatPr defaultRowHeight="{points}" customHeight="1"/>"#);
    assert_eq!(count(of_rows(9.0), cells), [2; 2], "rows of 12 pixels");
    assert_eq!(count(of_rows(6.0), cells), [0; 2], "and of 8");
    let wrapped = |format: &'static str| [format, r#"t="str"><v>x</v>"#, r#"t="str"><v>y</v>"#];
    assert_eq!(count(of_rows(9.0), wrapped(r#"s="9" t="str"><v>one two three</v>"#)), [1; 2], "its first line goes on below the row");
    assert_eq!(count(of_rows(9.0), wrapped(r#"s="11" t="str"><v>one two three</v>"#)), [1; 2], "its first line is above the row");
}

#[test]
fn more_fields_than_a_line_can_name_are_no_panic() {
    let part = pivot(r#"ref="B2:D9" firstHeaderRow="1" firstDataRow="1" firstDataCol="1""#, COMPACT, (&[0; 300], "i i1 i i1"), (&[], "i"), "");
    let [(_, boxes), _] = views(&open(&named(), &part));
    assert_eq!(boxes.len(), 4);
}

/// A merged label is one cell, with its text at the foot.
#[test]
fn a_merged_label_has_one_sign() {
    let cells = [r#"t="str"><v>year</v>"#, r#"t="str"><v>x</v>"#, r#"t="str"><v>y</v>"#];
    let merged = |part: &str| part.replace("<pivotField", r#"<pivotField outline="0""#);
    let at = r#"ref="B2:E6" firstHeaderRow="1" firstDataRow="1" firstDataCol="3""#;
    let part = merged(&printed(&pivot(at, COMPACT, (&[0, 1, 2], "i03 i21 i21 g"), (&[], "i00"), "")));
    let rows: String = (3..).zip(cells).map(|(n, cell)| format!(r#"<row r="{n}"><c r="B{n}" {cell}</c></row>"#)).collect();
    let sheet = format!(r#"<sheetData><row r="1"><c r="A1"/></row>{rows}<row r="14"><c r="I14"><f>1</f></c></row></sheetData><mergeCells><mergeCell ref="B3:B5"/></mergeCells>"#);
    for (view, boxes) in views(&open_related("</dxfs>", &sheet, &[("pivotTable", &part)])) {
        let label = text(&view, "year");
        assert_eq!((view.texts.len(), label.x, boxes.len()), (1, LEFT + 19.0, 1));
        assert!(label.y > 80.0 && (label.y - 10.0 - boxes[0].1).abs() < 1.0, "{boxes:?} before {label:?}");
    }
}

/// On paper it can go on over the edge of a page, and has its sign where its text is.
#[test]
fn a_merged_label_over_two_pages_has_one_sign() {
    let at = r#"ref="B2:E80" firstHeaderRow="1" firstDataRow="1" firstDataCol="3""#;
    let lines = format!("i03{}", " i21".repeat(77));
    let part = printed(&pivot(at, TABULAR, (&[0, 1, 2], &lines), (&[], "i00"), ""));
    let sheet = r#"<sheetData><row r="3"><c r="B3"><v>5</v></c></row><row r="80"><c r="I80"/></row></sheetData><mergeCells><mergeCell ref="B3:B80"/></mergeCells>"#;
    let pages = open_related("</dxfs>", sheet, &[("pivotTable", &part)]).paginate_all(&calibri_font_cache());
    let labels = pages.iter().map(|page| page.cells.iter().filter(|cell| cell.ref_a1 == "B3").map(|cell| cell.sign.is_some()).collect::<Vec<_>>());
    assert_eq!(labels.collect::<Vec<_>>(), [[true], [false]]);
}

/// The box is in the middle of its height.
#[test]
fn a_turned_label_stands_beside_its_sign() {
    let cells = [r#"s="10" t="str"><v>year</v>"#, r#"t="str"><v>x</v>"#, r#"t="str"><v>y</v>"#];
    let [(view, boxes), (_, on_paper)] = sheet(cells, "", as_it_is);
    assert_eq!(boxes[0].0, LEFT + 6.0);
    assert_eq!(boxes.len(), on_paper.len());
    let next = text(&view, "x").y - 16.0;
    assert!((boxes[0].1 + 4.5 - (40.0 + next) / 2.0).abs() <= 1.0, "{boxes:?} in the middle of the row from 40 to {next}");
}

/// A rounded box of nine pixels, with a sign of five.
#[test]
fn a_sign_is_a_small_box() {
    let cells = [r#"t="str"><v>year</v>"#, r#"t="str"><v>x</v>"#, r#"t="str"><v>y</v>"#];
    let closed = |part: &str| part.replacen(r#"r="1""#, r#"r="0""#, 1);
    let pictures = [sheet(cells, "", as_it_is), sheet(cells, "", closed)].map(|[(view, boxes), _]| {
        let (x, y, _) = boxes[0];
        let pixel = |(col, row): (u32, u32)| match view.at(x + f64::from(col) + 0.5, y + f64::from(row) + 0.5) {
            "#e3e8f0" => ' ',
            "#8a9ebf" => 'o',
            SIGN => '#',
            _ => '.',
        };
        (0..9).map(|row| (0..9).map(|col| pixel((col, row))).collect::<String>()).collect::<Vec<_>>()
    });
    let [side, edge, blank] = ["o       o", ".ooooooo.", "o   #   o"];
    assert_eq!(pictures[0], [edge, side, side, side, "o ##### o", side, side, side, edge]);
    assert_eq!(pictures[1], [edge, side, blank, blank, "o ##### o", blank, blank, side, edge]);
}
