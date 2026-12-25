//! Where a value stands across its cell, and what shares it (§18.8.1, §18.18.40), on
//! the grid and on paper.

use std::collections::HashMap;

use crate::engine::displaylist::RecordingPainter;
use crate::engine::fonts::FontCache;
use crate::sml::SmlRenderer;

use super::fit_tests::fonts;
use super::look_tests::{drawn, open, views};
use super::part_tests::{cell, near, said, sheet, texts, wide};

/// A step of an indent in Calibri 11.
fn step(fc: &FontCache) -> f64 {
    3.0 * wide(" ", fc).round()
}

const GENERAL: &str = "General";

/// Cells that have a format and nothing in them.
fn empty(ats: &[&str], format: usize) -> String {
    ats.iter().map(|at| format!(r#"<c r="{at}" s="{format}"/>"#)).collect()
}

/// The middle of the first text of a view.
fn middle(r: &SmlRenderer, fc: &FontCache) -> f64 {
    let first = &texts(r, fc)[0];
    first.x + wide(&first.text, fc) / 2.0
}

/// "An integer value, where an increment of 1 represents 3 spaces."
#[test]
fn an_indent_moves_a_value_from_its_side() {
    let fc = fonts();
    let step = step(&fc);
    let formats = [
        (GENERAL, r#"horizontal="left" indent="1""#),
        (GENERAL, r#"horizontal="right" indent="2""#),
        (GENERAL, r#"indent="1""#),
        (GENERAL, r#"horizontal="center" indent="3""#),
        (GENERAL, r#"horizontal="distributed" indent="1""#),
    ];
    let cells = [
        cell("A1", 1, "a"),
        cell("B1", 1, "5"),
        cell("C1", 2, "b"),
        cell("D1", 3, "c"),
        cell("E1", 3, "6"),
        cell("F1", 4, "d"),
        cell("G1", 5, "e"),
    ];
    let texts = texts(&sheet(100.0, &formats, &cells.concat(), ""), &fc);
    assert_eq!(said(&texts), ["a", "5", "b", "c", "6", "d", "e"]);
    let left = |i: usize| texts[i].x - 100.0 * i as f64;
    let right = |i: usize| 100.0 - left(i) - wide(&texts[i].text, &fc);
    assert!([0, 1, 3, 6].iter().all(|&i| near(left(i), 3.0 + step)), "{texts:?}");
    assert!(near(right(2), 3.0 + 2.0 * step), "{texts:?}");
    assert!(near(right(4), 3.0 + step), "a number in General from the right: {texts:?}");
    assert!(near(left(5), right(5)), "a centred text has no side: {texts:?}");
}

#[test]
fn an_indent_takes_its_room_from_a_number_and_a_filling() {
    let fc = fonts();
    let need = wide("1234.50", &fc).ceil() + 5.0 + 7.0;
    let shows = |width: f64, indent: usize| {
        let alignment = format!(r#"horizontal="right" indent="{indent}""#);
        texts(&sheet(width, &[("0.00", &alignment)], &cell("A1", 1, "1234.5"), ""), &fc).remove(0)
    };
    assert_eq!(shows(need, 0).text, "1234.50");
    assert_eq!(shows(need + step(&fc), 1).text, "1234.50");
    let pounds = shows(need, 2);
    assert!(pounds.text.starts_with("##"), "{pounds:?}");
    assert!(pounds.x > 0.0 && pounds.x + wide(&pounds.text, &fc) < need, "{pounds:?}");
    assert_eq!(pounds.text, shows(need, 100).text, "they go across the whole cell");

    let dots = |alignment: &str| texts(&sheet(100.0, &[("0*.", alignment)], &cell("A1", 1, "1"), ""), &fc)[1].text.len();
    let less = (step(&fc) / wide(".", &fc)) as usize;
    let (all, indented) = (dots(""), dots(r#"horizontal="right" indent="1""#));
    assert!((less..=less + 1).contains(&(all - indented)), "{all} dots, {indented} of them beside an indent");
}

#[test]
fn an_indented_text_wraps_sooner_and_its_row_is_as_high() {
    let fc = fonts();
    let views = |alignment: &str| {
        let styles = format!(
            r#"<fonts><font><sz val="11"/><name val="Calibri"/></font></fonts><cellXfs><xf><alignment wrapText="1" {alignment}/></xf><xf/></cellXfs>"#
        );
        let width = (wide("one two", &fc).ceil() + 6.0) / 7.0;
        let rows = r#"<row r="1"><c r="A1" t="str"><v>one two</v></c></row><row r="2"><c r="B2" s="1"><v>7</v></c></row>"#;
        let cols = format!(r#"<cols><col min="1" max="1" width="{width}" customWidth="1"/></cols>"#);
        let texts = texts(&open(&styles, &format!("{cols}<sheetData>{rows}</sheetData>")), &fc);
        (said(&texts).join("|"), texts.last().expect("a number").y)
    };
    let ((level, y), (indented, lower)) = (views(""), views(r#"horizontal="left" indent="1""#));
    assert_eq!((level.as_str(), indented.as_str()), ("one two|7", "one|two|7"));
    assert!(lower > y + 10.0, "the second row begins below both lines: {y} and {lower}");
}

const ACROSS: &str = r#"horizontal="centerContinuous""#;

/// "The value of the cell is centered over the selected cells", "each empty cell in the
/// alignment" with "the same style".
#[test]
fn a_text_is_centred_over_the_empty_cells_that_share_its_alignment() {
    let fc = fonts();
    let over = |cells: &str, rest: &str| middle(&sheet(60.0, &[(GENERAL, ACROSS), (GENERAL, "")], cells, rest), &fc);
    let title = cell("A1", 1, "a title");
    assert!(near(over(&title, ""), 30.0), "alone");
    assert!(near(over(&(title.clone() + &empty(&["B1", "C1", "D1"], 1)), ""), 120.0));
    assert!(near(over(&(title.clone() + &empty(&["B1", "D1"], 1)), ""), 60.0), "C1 is not written");
    assert!(near(over(&(title.clone() + &empty(&["B1"], 1) + &empty(&["C1"], 2) + &empty(&["D1"], 1)), ""), 60.0), "C1 differs");
    assert!(near(over(&(title.clone() + &empty(&["B1"], 1) + &cell("C1", 1, "x")), ""), 60.0), "C1 has a text");
    assert!(near(over(&(title.clone() + &empty(&["B1"], 1) + &cell("C1", 1, "") + &empty(&["D1"], 1)), ""), 60.0), "C1 has an empty one");
    let merged = r#"<mergeCells count="1"><mergeCell ref="C1:D1"/></mergeCells>"#;
    assert!(near(over(&(title.clone() + &empty(&["B1", "C1", "D1"], 1)), merged), 60.0), "C1 is merged");
    let number = cell("A1", 1, "12345678") + &empty(&["B1", "C1"], 1);
    assert!(near(over(&number, ""), 90.0), "a number too");
    let wraps = r#"horizontal="centerContinuous" wrapText="1""#;
    let wraps = sheet(60.0, &[(GENERAL, wraps)], &(cell("A1", 1, "a") + &empty(&["B1"], 1)), "");
    assert!(near(middle(&wraps, &fc), 30.0), "a text that wraps has its own cell");
}

#[test]
fn no_gridline_stands_between_cells_that_share_a_text() {
    let fc = fonts();
    let r = sheet(60.0, &[(GENERAL, ACROSS)], &(cell("A1", 1, "hi") + &empty(&["B1", "C1"], 1) + &cell("E1", 0, "x")), "");
    for view in views(&r, &fc) {
        let grey: Vec<_> = (1..=5).map(|i| view.at(60.0 * f64::from(i) + 0.5, 10.0) == "#d4d4d4").collect();
        assert_eq!(grey, [false, false, true, true, true]);
        assert!((0..300).all(|x| view.at(f64::from(x) + 0.5, 20.5) == "#d4d4d4"), "the one below all of them stays");
    }
}

/// Seen in Excel for Mac: an empty text stops a text that runs over the cells beside it,
/// and a format alone does not. By inference so does a value that does not show, and a
/// formula whose result the file does not have.
#[test]
fn a_text_ends_at_the_next_cell_that_has_a_value() {
    let fc = fonts();
    let long = "a text that is much longer than its column";
    let beside = [
        ("", false),
        (r#"s="4"/>"#, false),
        (r#"s="4" t="str"/>"#, false),
        (r#"t="str"><v></v></c>"#, true),
        (r#"t="str"><f>A9&amp;""</f><v/></c>"#, true),
        (r#"t="inlineStr"><is><t></t></is></c>"#, true),
        (r#"t="s"><v>2</v></c>"#, true),
        (r#"><f>A9</f></c>"#, true),
        (r#"s="4"><v>5</v></c>"#, true),
    ];
    let formats = [(GENERAL, r#"horizontal="left""#), (GENERAL, r#"horizontal="right""#), (GENERAL, r#"horizontal="center""#), (";;;", "")];
    for (format, [left, right]) in [(1, [false, true]), (2, [true, false]), (3, [true, true])] {
        for (neighbour, stops) in beside {
            let next = |at: &str| if neighbour.is_empty() { String::new() } else { format!(r#"<c r="{at}" {neighbour}"#) };
            let r = sheet(60.0, &formats, &[cell("A1", 0, "x"), next("C1"), cell("D1", format, long), next("E1"), cell("H1", 0, "x")].concat(), "");
            for view in views(&r, &fc) {
                let ends = [180.5, 240.5].map(|x| view.at(x, 10.0) == "#d4d4d4");
                assert_eq!(ends, [stops || !left, stops || !right], "format {format} beside {neighbour}");
            }
        }
    }
}

/// The run begins left of what the window shows.
#[test]
fn a_shared_text_stands_still_while_its_first_cell_scrolls_away() {
    let fc = fonts();
    let cells = cell("A1", 1, "a title in the middle") + &empty(&["B1", "C1", "D1", "E1", "F1"], 1);
    let r = sheet(100.0, &[(GENERAL, ACROSS)], &cells, "");
    let at = |scroll: f64| {
        let list = RecordingPainter::new();
        r.paint_grid_into(&list, 0, scroll, 0.0, 400.0, 300.0, 1.0, &fc, &HashMap::new(), None, None, None).expect("grid");
        drawn(list.take(), (0.0, 0.0)).texts.iter().find(|t| t.text.starts_with("a title")).expect("the title").x + scroll
    };
    assert!(near(at(0.0), at(150.0)) && near(at(0.0), at(230.0)));
}

/// The cells of a run are not kept one by one, and one text goes over all of them.
#[test]
fn a_run_as_long_as_a_row_is_one_text() {
    let fc = fonts();
    let mut cells = cell("A1", 1, "far away");
    (2..=16_384).for_each(|col| cells += &empty(&[&format!("{}1", crate::sml::grid::col_letters(col))], 1));
    let r = sheet(60.0, &[(GENERAL, ACROSS)], &cells, "");
    let texts = views(&r, &fc).map(|view| view.texts.into_iter().filter(|t| t.text == "far away").collect::<Vec<_>>());
    let [[on_grid], [on_paper]] = [&texts[0][..], &texts[1][..]] else { panic!("one text: {texts:?}") };
    assert!(near(on_grid.x + wide("far away", &fc) / 2.0, (8.0 * 60.0 + 16_376.0 * 61.0) / 2.0), "{on_grid:?}");
    assert!(on_paper.x < 816.0, "a page has its own part of the cells: {on_paper:?}");
}

/// "The value of the cell should be filled across the entire width of the cell. If
/// blank cells to the right also have the fill alignment, they are also filled."
#[test]
fn a_filling_value_repeats_as_often_as_it_fits() {
    let fc = fonts();
    let fills = |value: &str, more: &[&str]| {
        let cells = cell("A1", 1, value) + &empty(more, 1);
        texts(&sheet(100.0, &[(GENERAL, r#"horizontal="fill""#)], &cells, ""), &fc).remove(0)
    };
    let times = |width: f64, one: &str| ((width - 6.0) / wide(one, &fc)) as usize;
    assert_eq!(fills("ab", &[]).text, "ab".repeat(times(100.0, "ab")));
    assert_eq!(fills("ab", &["B1", "C1"]).text, "ab".repeat(times(300.0, "ab")));
    assert_eq!(fills("12", &["B1"]).text, "12".repeat(times(200.0, "12")));
    assert_eq!(fills("ab", &[]).x, 3.0);
    let long = "too long for its cell";
    assert_eq!(fills(long, &[]).text, long, "at least once");
}
