//! Text that a cell breaks into lines (§18.8.1 `@wrapText`), on the grid and on
//! paper.

use crate::engine::displaylist::DrawCmd;
use crate::engine::fonts::{FaceCache, FontCache};
use crate::engine::numfmt::MAX_CELL_CHARS;
use crate::sml::render::FULL_TEXT;
use crate::sml::wrap::{lines, Ends, Ruler};
use crate::sml::SmlRenderer;

use super::calibri_font_cache;
use super::look_tests::{open, views, Text};
use super::pane_tests::paint_ops;

/// The width of a column and the height of a row that says nothing.
const COLUMN: f64 = 61.0;
/// A line of the test font at 11 points.
const LINE: f64 = 16.865;
/// How far such lines are apart where the cell has the room.
const PITCH: f64 = 19.0;

/// A sheet with `cells` in its first row, 90 pixels high. Each of `alignments` is
/// a format, from 1 on.
fn sheet(alignments: &[&str], cells: &str, rest: &str) -> SmlRenderer {
    let xfs: String = alignments.iter().map(|a| format!("<xf><alignment {a}/></xf>")).collect();
    let styles = format!(r#"<fonts><font><sz val="11"/><name val="Calibri"/></font></fonts><cellXfs><xf/>{xfs}</cellXfs>"#);
    open(&styles, &format!(r#"<sheetData><row r="1" ht="67.5" customHeight="1">{cells}</row></sheetData>{rest}"#))
}

/// A cell with a text of its own.
fn text(at: &str, format: usize, text: &str) -> String {
    format!(r#"<c r="{at}" s="{format}" t="inlineStr"><is><t xml:space="preserve">{text}</t></is></c>"#)
}

/// What each line drawn between `left` and `right` says.
fn said(texts: &[Text], left: f64, right: f64) -> Vec<&str> {
    texts.iter().filter(|t| (left..right).contains(&t.x)).map(|t| t.text.as_str()).collect()
}

fn width(text: &str) -> f64 {
    let fc = calibri_font_cache();
    let faces = FaceCache::new();
    let ruler = Ruler { font: fc.resolve("Calibri", 400, false), font_pt: 11.0, faces: &faces, scale: 1.0, foot: 0.0 };
    lines(text, Ends::Never, &ruler)[0].advance
}

/// The lines of `text` in Calibri 11 where they have `room` pixels.
fn broken(text: &str, room: f64) -> Vec<&str> {
    let fc = calibri_font_cache();
    let faces = FaceCache::new();
    let ruler = Ruler { font: fc.resolve("Calibri", 400, false), font_pt: 11.0, faces: &faces, scale: 1.0, foot: 0.0 };
    lines(text, Ends::At(room), &ruler).into_iter().map(|line| &text[line.text]).collect()
}

/// Letters that move together do not make room for one more word.
#[test]
fn a_line_ends_where_it_does_without_kerning() {
    let single: f64 = "AVAVAV".chars().map(|c| width(c.encode_utf8(&mut [0; 4]))).sum();
    assert!(width("AVAVAV") < single - 1.0, "the font kerns");
    let room = |word: f64| 2.0 * word + width(" ");
    assert_eq!(broken("AVAVAV AVAVAV", room(width("AVAVAV")) + 1.0), ["AVAVAV"; 2]);
    assert_eq!(broken("AVAVAV AVAVAV", room(single)), ["AVAVAV AVAVAV"]);
}

#[test]
fn a_text_that_wraps_stays_inside_its_cell() {
    let words = "one two three four five";
    let cells = text("A1", 1, words) + &text("C1", 0, words);
    for view in views(&sheet(&[r#"wrapText="1" vertical="top""#], &cells, ""), &calibri_font_cache()) {
        let said = said(&view.texts, 0.0, COLUMN);
        assert_eq!(said, ["one two", "three", "four five"]);
        let lines = &view.texts[..3];
        for line in lines {
            assert!(line.x == 3.0 && line.x + width(&line.text) <= COLUMN, "{line:?}");
        }
        let steps = [lines[0].y, lines[1].y - lines[0].y, lines[2].y - lines[1].y];
        assert!((steps[1] - PITCH).abs() < 0.1 && (steps[2] - steps[1]).abs() < 1e-6 && steps[0] < LINE, "{steps:?}");
        assert_eq!(view.texts[3].text, words, "a cell that does not wrap has one line");
    }
}

#[test]
fn a_line_break_ends_a_line_only_in_a_cell_that_wraps() {
    let cells = text("A1", 1, "one\ntwo_x000D__x000A_\nsix") + &text("C1", 2, "one_x000d_\ntwo") + &text("E1", 2, "one two");
    let r = sheet(&[r#"wrapText="1" vertical="top""#, r#"horizontal="right""#], &cells, "");
    for view in views(&r, &calibri_font_cache()) {
        assert_eq!(said(&view.texts, 0.0, COLUMN), ["one", "two", "six"]);
        assert!((view.texts[2].y - view.texts[1].y - 2.0 * PITCH).abs() < 0.1, "a line is left empty");
        // A break, of one character or two, is drawn as a space.
        let [broken, spaced] = &view.texts[3..] else { panic!("{:?}", view.texts) };
        assert!(broken.text == "one two" && (spaced.x - broken.x - 2.0 * COLUMN).abs() < 1e-6, "{broken:?} {spaced:?}");
    }
}

#[test]
fn each_line_stands_where_the_alignment_puts_it() {
    let formats: Vec<String> = ["top", "center", "bottom"]
        .iter()
        .zip(["left", "center", "right"])
        .map(|(v, h)| format!(r#"wrapText="1" vertical="{v}" horizontal="{h}""#))
        .collect();
    let formats: Vec<&str> = formats.iter().map(String::as_str).collect();
    let cells: String = ["A1", "B1", "C1"].iter().enumerate().map(|(i, at)| text(at, i + 1, "one\nthree")).collect();
    for view in views(&sheet(&formats, &cells, ""), &calibri_font_cache()) {
        let spare = 90.0 - PITCH - LINE;
        let first = view.texts[0].y;
        for (i, lines) in view.texts.chunks(2).enumerate() {
            let left = COLUMN * i as f64;
            for line in lines {
                let from = [3.0, (COLUMN - width(&line.text)) / 2.0, COLUMN - 3.0 - width(&line.text)][i];
                assert!((line.x - left - from).abs() < 0.01, "{line:?}");
            }
            assert!((lines[0].y - first - spare * i as f64 / 2.0).abs() < 0.2, "{lines:?}");
        }
    }
}

#[test]
fn what_spreads_the_lines_of_a_text_wraps_it() {
    let formats = [r#"horizontal="justify""#, r#"horizontal="distributed""#, r#"vertical="justify""#, r#"vertical="distributed""#];
    let cells: String = ["A1", "B1", "C1", "D1"].iter().enumerate().map(|(i, at)| text(at, i + 1, "one two three")).collect();
    for view in views(&sheet(&formats, &cells, ""), &calibri_font_cache()) {
        let lines: Vec<_> = view.texts.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(lines, ["one two", "three"].repeat(4));
        let step = |i: usize| view.texts[2 * i + 1].y - view.texts[2 * i].y;
        assert!((step(0) - PITCH).abs() < 0.1);
        assert!((step(2) - (90.0 - LINE)).abs() < 0.1, "from the top of the cell to its foot");
    }
}

#[test]
fn a_merged_cell_wraps_at_its_own_width() {
    let cells = text("A1", 1, "one two three four five six seven") + r#"<c r="D1"><v>1</v></c>"#;
    let merge = r#"<mergeCells><mergeCell ref="A1:B1"/></mergeCells>"#;
    for view in views(&sheet(&[r#"wrapText="1""#], &cells, merge), &calibri_font_cache()) {
        assert_eq!(said(&view.texts, 0.0, COLUMN), ["one two three", "four five six", "seven"]);
    }
}

#[test]
fn only_text_wraps() {
    let cells = r#"<c r="A1" s="1"><v>123456789.123</v></c><c r="C1" s="1" t="b"><v>1</v></c><c r="E1" s="1" t="str"><v>123456789 123</v></c>"#;
    for view in views(&sheet(&[r#"wrapText="1" horizontal="left""#], cells, ""), &calibri_font_cache()) {
        let texts: Vec<_> = view.texts.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, ["1.23E+08", "TRUE", "123456", "789 123"]);
    }
}

/// The boxes that the texts of a window are cut off at, and the texts.
fn cut(r: &SmlRenderer) -> (Vec<(f64, f64)>, Vec<String>) {
    let (mut rect, mut cuts, mut texts) = ((0.0, 0.0), Vec::new(), Vec::new());
    for cmd in paint_ops(r, &calibri_font_cache(), 0.0, 0.0, 700.0, 500.0, None) {
        match cmd {
            DrawCmd::Rect { w, h, .. } => rect = (w, h),
            DrawCmd::Clip => cuts.push(rect),
            DrawCmd::FillText { text, .. } if text.contains(' ') => texts.push(text),
            _ => {}
        }
    }
    (cuts, texts)
}

#[test]
fn lines_without_room_are_cut_off_at_the_cell() {
    let text_of = |n: usize| (0..n).map(|i| format!("n {i}")).collect::<Vec<_>>().join("\n");
    let shown = |v: &str, lines: usize| {
        let r = sheet(&[&format!(r#"wrapText="1" vertical="{v}""#)], &text("A1", 1, &text_of(lines)), "");
        let (cuts, texts) = cut(&r);
        (cuts.contains(&(COLUMN, 90.0)), texts)
    };
    assert_eq!(shown("top", 5), (false, (0..5).map(|i| format!("n {i}")).collect()), "they have room");
    let (cut, texts) = shown("top", 40);
    assert!(cut && texts.first().unwrap() == "n 0" && texts.last().unwrap() == "n 5", "{texts:?}");
    let (cut, texts) = shown("bottom", 40);
    assert!(cut && texts.first().unwrap() == "n 34" && texts.last().unwrap() == "n 39", "{texts:?}");
    let (cut, texts) = shown("center", 40);
    assert!(cut && texts.first().unwrap() == "n 17" && texts.last().unwrap() == "n 22", "{texts:?}");
}

#[test]
fn a_line_ends_between_words_or_in_one_that_has_no_room() {
    assert_eq!(broken("", 50.0), [""]);
    assert_eq!(broken("one two", width("one two")), ["one two"], "as wide as the text is enough");
    assert_eq!(broken("one two", width("one two") - 0.1), ["one", "two"]);
    assert_eq!(broken("one    two  ", width("one")), ["one", "two"], "blanks at the end do not count");
    assert_eq!(broken("one\r\ntwo\n", 50.0), ["one", "two", ""], "a break at the end opens a line");
    assert_eq!(broken("a\u{a0}b c", width("a\u{a0}b")), ["a\u{a0}b", "c"]);

    let word = "incomprehensibilities";
    let parts = broken(word, 50.0);
    assert!(parts.len() == 3 && parts.concat() == word, "{parts:?}");
    assert!(parts.iter().all(|part| width(part) <= 50.0), "{parts:?}");
    assert_eq!(broken(&format!("is {word}"), 50.0)[0], "is", "a word that is cut begins on its own line");
    assert_eq!(broken("wide", 0.0), ["w", "i", "d", "e"], "a line has at least a character");
}

/// The test font has no Chinese characters, and a browser draws them from another
/// font, about as wide as they are high.
#[test]
fn a_character_that_the_font_lacks_does_not_hide_the_width_of_the_others() {
    let em = 11.0 * 4.0 / 3.0;
    assert!((width("illi中") - width("illi") - em).abs() < 0.5);
    assert_eq!(broken("中文中文中", 2.5 * em), ["中文", "中文", "中"]);
}

/// The lines are kept from one view to the next. The font often comes in between.
#[test]
fn the_lines_change_with_the_font() {
    let wrap = r#"wrapText="1" vertical="top""#;
    let shown = |r: &SmlRenderer, fc: &FontCache| said(&views(r, fc)[0].texts, 0.0, COLUMN).join("|");
    let cells = text("A1", 1, "will it still fill in");
    let r = sheet(&[wrap], &cells, "");
    let guessed = shown(&r, &FontCache::new());
    let measured = shown(&r, &calibri_font_cache());
    assert_ne!(guessed, measured);
    assert_eq!(measured, shown(&sheet(&[wrap], &cells, ""), &calibri_font_cache()), "as if it was there from the start");
}

/// Ten cells with the longest text there is are more than one paint reads in
/// full. The last ones show the same as the first ones.
#[test]
fn a_very_long_text_shows_the_same_lines_where_only_a_part_is_read() {
    let mut long: String = (0..).map(|i| format!("{i} ")).take(8000).collect();
    long.truncate(MAX_CELL_CHARS);
    let long = long.trim_end();
    let columns = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"];
    assert!(9 * long.len() > FULL_TEXT, "the tenth is over the limit");
    for v in ["top", "bottom"] {
        let cells: String = columns.iter().map(|c| text(&format!("{c}1"), 1, long)).collect();
        let r = sheet(&[&format!(r#"wrapText="1" vertical="{v}""#)], &cells, "");
        let [view, _] = views(&r, &calibri_font_cache());
        let column = |i: usize| said(&view.texts, COLUMN * i as f64, COLUMN * (i + 1) as f64);
        assert_eq!(column(0).len(), 6);
        assert_eq!(column(9), column(0));
        assert_eq!(if v == "top" { column(9)[0].starts_with("0 1 ") } else { long.ends_with(column(9)[5]) }, true);
    }
}
