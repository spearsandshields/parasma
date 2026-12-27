//! Text whose parts have fonts of their own (§18.4.4 `r`, §18.4.7 `rPr`), on the grid and on
//! paper.

use crate::engine::displaylist::DrawCmd;
use crate::engine::fonts::{font_metrics, FaceCache};
use crate::engine::numfmt::MAX_CELL_CHARS;
use crate::engine::paint::SCRIPT_SCALE;
use crate::sml::select::CellRange;
use crate::sml::SmlRenderer;
use crate::SearchOpts;

use super::look_tests::{painted, views, Text, NS};
use super::rule_tests::rule;
use super::turn_tests::seen;
use super::{build_xlsx, calibri_font_cache, CONTENT_TYPES, ROOT_RELS, WORKBOOK, WORKBOOK_RELS};

/// Formats: 1 is Arial 14, bold and red; 2 is Calibri 22; then 0 with an alignment or a number
/// format each.
const STYLES: &str = r#"<numFmts><numFmt numFmtId="170" formatCode="0;0;0;&quot;a &quot;@"/><numFmt numFmtId="171" formatCode="0;0;0;[Red]@"/></numFmts><fonts><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="14"/><color rgb="FFFF0000"/><name val="Arial"/></font><font><sz val="22"/><name val="Calibri"/></font></fonts><cellXfs><xf/><xf fontId="1"/><xf fontId="2"/><xf><alignment wrapText="1" vertical="top"/></xf><xf><alignment shrinkToFit="1"/></xf><xf><alignment horizontal="fill"/></xf><xf numFmtId="170"/><xf numFmtId="171"/><xf numFmtId="49"/><xf><alignment horizontal="right"/></xf><xf><alignment textRotation="90"/></xf><xf><alignment textRotation="45"/></xf><xf><alignment textRotation="255"/></xf><xf fontId="2"><alignment wrapText="1" vertical="top"/></xf></cellXfs><dxfs><dxf><font><b/><color rgb="FF00FF00"/></font></dxf></dxfs>"#;
const LARGE: usize = 2;
const WRAPS: usize = 3;
const SHRINKS: usize = 4;
const FILLS: usize = 5;
const WORDED: usize = 6;
const RED: usize = 7;
const AS_TEXT: usize = 8;
const RIGHT: usize = 9;
const UP: usize = 10;
const SLANTED: usize = 11;
const STACKED: usize = 12;
const LARGE_WRAPS: usize = 13;

/// A run in Calibri 11, but for what `properties` say.
fn run(properties: &str, text: &str) -> String {
    let size = if properties.contains("<sz") { "" } else { r#"<sz val="11"/>"# };
    format!(r#"<r><rPr>{properties}{size}<rFont val="Calibri"/></rPr><t xml:space="preserve">{text}</t></r>"#)
}

/// A run that has nothing of its own.
fn plain(text: &str) -> String {
    format!(r#"<r><t xml:space="preserve">{text}</t></r>"#)
}

const BLUE: &str = r#"<color rgb="FF0000FF"/>"#;

fn cell(at: &str, format: usize, runs: &str) -> String {
    format!(r#"<c r="{at}" s="{format}" t="inlineStr"><is>{runs}</is></c>"#)
}

/// A workbook with `strings` in its table, each by its runs, and a theme with the fonts Cambria
/// and Corbel.
fn book(strings: &[String], sheet: &str) -> SmlRenderer {
    let strings = strings.iter().map(|runs| format!("<si>{runs}</si>")).collect::<String>();
    let face = |name: &str, face: &str| format!(r#"<a:{name}><a:latin typeface="{face}"/><a:ea typeface=""/><a:font script="Jpan" typeface="Meiryo"/></a:{name}>"#);
    SmlRenderer::from_xlsx(build_xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("xl/workbook.xml", WORKBOOK),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS),
        ("xl/styles.xml", &format!(r#"<styleSheet xmlns="{NS}">{STYLES}</styleSheet>"#)),
        ("xl/theme/theme1.xml", &format!("<a:theme><a:fontScheme>{}{}</a:fontScheme></a:theme>", face("majorFont", "Cambria"), face("minorFont", "Corbel"))),
        ("xl/sharedStrings.xml", &format!(r#"<sst xmlns="{NS}">{strings}</sst>"#)),
        ("xl/worksheets/sheet1.xml", &format!(r#"<worksheet xmlns="{NS}">{sheet}</worksheet>"#)),
    ]))
    .map(super::as_on_screen)
    .expect("from_xlsx")
}

/// A sheet with `cells` in its first row, 90 pixels high.
fn row(cells: &str) -> SmlRenderer {
    book(&[], &format!(r#"<sheetData><row r="1" ht="67.5" customHeight="1">{cells}</row></sheetData>"#))
}

/// What is said, and in which size and family, bold or not, and colour.
fn look(text: &Text) -> (&str, String, &str) {
    let family = text.font.split('"').nth(1).expect("a family");
    let size = text.font.split_whitespace().find(|part| part.ends_with("pt")).expect("a size");
    let marks = ["italic", "bold"].iter().filter(|mark| text.font.contains(**mark)).map(|mark| format!(" {mark}"));
    (&text.text, format!("{family} {size}{}", marks.collect::<String>()), &text.color)
}

fn looks(texts: &[Text]) -> Vec<(&str, String, &str)> {
    texts.iter().map(look).collect()
}

fn said(texts: &[Text]) -> Vec<&str> {
    texts.iter().map(|text| text.text.as_str()).collect()
}

/// How wide a text is in the test font of a size.
fn wide(text: &str, pt: f64) -> f64 {
    let fc = calibri_font_cache();
    let font = fc.resolve("Calibri", 400, false).expect("the font");
    FaceCache::new().shape(text, font, pt).expect("a run").total_advance
}

/// How far the test font goes above the baseline and below it.
fn line(pt: f64) -> (f64, f64) {
    let fc = calibri_font_cache();
    let m = font_metrics(fc.resolve("Calibri", 400, false).expect("the font"), pt);
    (m.line_gap + m.ascent, m.descent)
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.02
}

#[test]
fn each_word_has_its_own_font() {
    let marks = ["", r#"<color rgb="FFFF0000"/>"#, "<b/>", "<i/>", r#"<sz val="16"/>"#, r#"<vertAlign val="superscript"/>"#, r#"<vertAlign val="subscript"/>"#];
    let runs: String = marks.iter().map(|marks| run(marks, "word ")).collect();
    let r = row(&cell("A1", 0, &runs));
    for view in views(&r, &calibri_font_cache()) {
        let (small, texts) = (11.0 * SCRIPT_SCALE, &view.texts);
        let expected = [
            ("Calibri 11pt".to_string(), "#000000"),
            ("Calibri 11pt".to_string(), "#FF0000"),
            ("Calibri 11pt bold".to_string(), "#000000"),
            ("Calibri 11pt italic".to_string(), "#000000"),
            ("Calibri 16pt".to_string(), "#000000"),
            (format!("Calibri {small}pt"), "#000000"),
        ];
        let expected: Vec<_> = expected.into_iter().map(|(font, color)| ("word ", font, color)).collect();
        assert_eq!(looks(&texts[..6]), expected);
        assert_eq!(texts.len(), 7);
        // One after another on one baseline, but for the last two.
        let mut x = 3.0;
        for text in texts {
            assert!(near(text.x, x), "{text:?} should begin at {x}");
            x += wide("word ", look(text).1.split(&[' ', 'p']).nth(1).unwrap().parse().unwrap());
        }
        assert!(texts[..5].iter().all(|text| near(text.y, 90.0 - line(16.0).1)), "{texts:?}");
        assert!(texts[5].y < texts[0].y - 4.0 && texts[6].y > texts[0].y + 1.0);
    }
}

/// Measured in Excel for Mac: a run has nothing of the font of its cell, unless it has no
/// properties at all.
#[test]
fn what_a_run_leaves_out_is_as_in_the_normal_style() {
    let own = |properties: &str| format!("<r><rPr>{properties}</rPr><t>x</t></r>");
    let runs = plain("x") + &own("<i/>") + &own(r#"<b val="0"/><sz val="20"/>"#) + &own(r#"<rFont val="Arial"/>"#);
    for view in views(&row(&cell("A1", 1, &runs)), &calibri_font_cache()) {
        // Arial is not loaded, and the other font stands in for it.
        let fonts: Vec<_> = looks(&view.texts).into_iter().map(|(_, font, color)| (font, color)).collect();
        let [cell, italic, large, arial] = &fonts[..] else { panic!("{fonts:?}") };
        assert!(cell.0.ends_with("14pt bold") && cell.1 == "#FF0000", "{cell:?}");
        assert_eq!((italic.0.as_str(), italic.1), ("Calibri 11pt italic", "#000000"));
        assert_eq!((large.0.as_str(), large.1), ("Calibri 20pt", "#000000"));
        assert!(arial.0.ends_with("11pt") && arial.1 == "#000000", "{arial:?}");
    }
}

#[test]
fn a_string_of_the_table_looks_like_one_in_its_cell() {
    let runs = plain("one ") + &run(BLUE, "two ") + &run("<b/>", "three");
    let shared = book(std::slice::from_ref(&runs), r#"<sheetData><row r="1" ht="67.5"><c r="A1" s="1" t="s"><v>0</v></c></row></sheetData>"#);
    let fc = calibri_font_cache();
    let [there, here] = [shared, row(&cell("A1", 1, &runs))].map(|r| views(&r, &fc));
    assert_eq!(there[0].texts.len(), 3);
    assert!(there.iter().zip(&here).all(|(there, here)| there.texts == here.texts && there.marks == here.marks));
}

/// The fonts are loaded before anything is drawn, so all of them have to be asked for: those of
/// strings in the table and in cells, and with a `scheme` (§18.8.35) that of the theme, as
/// measured in Excel for Mac. The name that the theme has for another script stays.
#[test]
fn the_page_asks_for_the_fonts_of_runs() {
    let named = |name: &str, scheme: &str| format!(r#"<r><rPr><rFont val="{name}"/>{scheme}</rPr><t>x</t></r>"#);
    let [major, minor, none] = ["major", "minor", "none"].map(|scheme| format!(r#"<scheme val="{scheme}"/>"#));
    let table = [named("Georgia", "") + &named("Verdana", &major)];
    let cells = [named("Tahoma", ""), named("Courier New", &minor), named("Meiryo", &minor), named("Impact", &none), named("B&amp;W &#x53;ans", "")];
    let r = |cells: &[String]| {
        let cells: String = cells.iter().zip('A'..).map(|(runs, col)| cell(&format!("{col}1"), 0, runs)).collect();
        book(&table, &format!(r#"<sheetData><row r="1">{cells}</row></sheetData>"#))
    };
    let own = ["Calibri", "Arial"];
    assert_eq!(r(&[]).font_families(), [&own[..], &["Cambria", "Georgia"]].concat());
    let mut asked = r(&cells).font_families();
    asked.sort();
    asked.retain(|name| name != "Courier New");
    assert_eq!(asked, ["Arial", "B&W Sans", "Calibri", "Cambria", "Corbel", "Georgia", "Impact", "Meiryo", "Tahoma"]);
}

/// Seen in Excel for Mac: a word with a colour of its own keeps it under a rule.
#[test]
fn the_font_of_a_rule_reaches_what_has_none_of_its_own() {
    let runs = plain("one ") + &run(BLUE, "two");
    let rule = rule("A1", r#"type="expression" dxfId="0" priority="1""#, &["TRUE"]);
    let r = book(&[], &format!(r#"<sheetData><row r="1">{}</row></sheetData>{rule}"#, cell("A1", 0, &runs)));
    for view in views(&r, &calibri_font_cache()) {
        let looks = looks(&view.texts);
        assert_eq!(looks, [("one ", "Calibri 11pt bold".into(), "#00FF00"), ("two", "Calibri 11pt".into(), "#0000FF")]);
    }
}

/// Seen in Excel for Mac.
#[test]
fn a_line_under_a_word_ends_with_it_and_has_its_colour() {
    for (mark, count) in [("<u/>", 1), ("<strike/>", 1), (r#"<u val="double"/>"#, 2), (r#"<u val="singleAccounting"/>"#, 1)] {
        let runs = run("", "one ") + &run(&format!("{mark}{BLUE}"), "two") + &run("", " three");
        for view in views(&row(&cell("A1", 0, &runs)), &calibri_font_cache()) {
            let lines: Vec<_> = view.marks.iter().filter(|(color, _)| color == "#0000FF").map(|mark| mark.1).collect();
            assert_eq!(lines.len(), count, "{mark}");
            assert!(view.marks.iter().all(|(color, _)| color != "#000000"));
            let two = &view.texts[1];
            for (x, _, w, _) in lines {
                assert!((x - two.x).abs() <= 0.5 && (w - wide("two", 11.0)).abs() <= 1.0, "{mark}: {x} {w} under {two:?}");
            }
        }
    }
}

/// Seen in Excel for Mac, but for the format that writes a text as it is.
#[test]
fn a_text_that_fills_its_cell_or_is_worded_by_its_format_has_one_font() {
    let runs = run("", "one ") + &run(BLUE, "two");
    for (format, in_one) in [(FILLS, true), (WORDED, true), (RED, true), (AS_TEXT, false)] {
        for view in views(&row(&cell("A1", format, &runs)), &calibri_font_cache()) {
            assert_eq!(view.texts.iter().all(|text| text.color != "#0000FF"), in_one, "{format}: {:?}", view.texts);
        }
    }
}

/// Seen in Excel for Mac.
#[test]
fn a_text_that_shrinks_keeps_the_proportion_of_its_sizes() {
    let runs = run("", "one two ") + &run(r#"<sz val="22"/>"#, "three four");
    for view in views(&row(&cell("A1", SHRINKS, &runs)), &calibri_font_cache()) {
        let [one, two] = &view.texts[..] else { panic!("{:?}", view.texts) };
        let size = |text: &Text| look(text).1.split(&[' ', 'p']).nth(1).unwrap().parse::<f64>().unwrap();
        assert!(near(size(two), 2.0 * size(one)) && size(one) < 11.0, "{:?}", view.texts);
        let end = two.x + wide("three four", size(two));
        assert!(end < 60.0 && end > 57.0, "it has all of the cell: {end}");
    }
}

/// Seen in Excel for Mac: Hebrew goes from right to left over its words, whatever their fonts.
/// Each part is drawn where it stands, with marks that say how it reads: a bracket would face the
/// other way without them.
#[test]
fn words_that_read_from_the_right_stand_in_visual_order() {
    let runs = run("", "a ") + &run(BLUE, "\u{5d0}\u{5d1} (") + &run("<b/>", "\u{5d2}\u{5d3}) 12") + &run("", " b");
    let bare = |text: &Text| text.text.chars().filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{200e}' | '\u{200f}')).collect::<String>();
    for view in views(&row(&cell("A1", 0, &runs)), &calibri_font_cache()) {
        assert!(view.texts.windows(2).all(|two| two[0].x < two[1].x), "{:?}", view.texts);
        let words: Vec<_> = view.texts.iter().map(bare).collect();
        assert_eq!(words, ["a ", "12", "\u{5d2}\u{5d3}) ", "\u{5d0}\u{5d1} (", " b"]);
        assert!(view.texts[2].text.starts_with('\u{202e}') && view.texts[1].text.starts_with('\u{202d}'), "{:?}", view.texts);
        let colors: Vec<_> = view.texts.iter().map(|text| (text.color.as_str(), text.font.contains("bold"))).collect();
        assert_eq!(colors[1..4], [("#000000", true), ("#000000", true), ("#0000FF", false)]);
    }
}

#[test]
fn a_mixed_text_runs_over_empty_cells_and_ends_at_the_next_text() {
    let runs = run("", "a text for ") + &run(BLUE, "more than one cell");
    let fc = calibri_font_cache();
    for (next, room) in [("G1", 6.0 * 61.0), ("B1", 61.0)] {
        let (views, _) = painted(&row(&(cell("A1", 0, &runs) + &cell(next, 0, &plain("x")))), &fc);
        for cmds in views {
            assert!(cmds.iter().any(|cmd| matches!(cmd, DrawCmd::Rect { w, h, .. } if (*w, *h) == (room, 90.0))), "{next}: {cmds:?}");
        }
    }
}

/// A line ends where it would in one font, and is as high as the highest font in it.
#[test]
fn lines_of_several_fonts_break_between_words_and_have_their_own_heights() {
    let runs = run("", "three on") + &run("<b/>", "c") + &run(r#"<sz val="22"/>"#, "e two");
    for view in views(&row(&cell("A1", WRAPS, &runs)), &calibri_font_cache()) {
        let texts = &view.texts;
        assert_eq!(said(texts), ["three", "on", "c", "e", "two"], "no word is broken where its font changes");
        assert!(texts[1].y == texts[2].y && texts[2].y == texts[3].y, "{texts:?}");
        let ((above, below), (large_above, large_below)) = (line(11.0), line(22.0));
        assert!(near(texts[0].y, above), "{texts:?}");
        let steps = [texts[1].y - texts[0].y, texts[4].y - texts[1].y];
        assert!((below + large_above..below + large_above + 2.6).contains(&steps[0]), "{steps:?}");
        assert!((large_below + large_above..large_below + large_above + 2.6).contains(&steps[1]), "{steps:?}");
    }
}

/// The same string in two cells whose own fonts differ: it is broken for each.
#[test]
fn a_string_in_cells_of_different_fonts_is_broken_for_each() {
    let runs = run(BLUE, "one ") + &plain("two three");
    let shared = |at: &str, format: usize| format!(r#"<c r="{at}" s="{format}" t="s"><v>0</v></c>"#);
    let cells = shared("A1", WRAPS) + &shared("C1", LARGE_WRAPS) + &shared("E1", WRAPS);
    let r = book(&[runs], &format!(r#"<sheetData><row r="1" ht="90">{cells}</row></sheetData>"#));
    for view in views(&r, &calibri_font_cache()) {
        let of = |left: f64| view.texts.iter().filter(|text| (left..left + 61.0).contains(&text.x)).map(|text| text.text.as_str()).collect::<Vec<_>>();
        assert_eq!(of(0.0), ["one ", "two", "three"]);
        assert_eq!(of(122.0), ["one", "two", "thre", "e"], "{:?}", view.texts);
        assert_eq!(of(244.0), of(0.0));
    }
}

#[test]
fn turned_and_stacked_text_keeps_its_fonts() {
    let runs = run("", "ab") + &run(&format!(r#"{BLUE}<sz val="22"/>"#), "cd");
    let fc = calibri_font_cache();
    let cells = cell("A1", UP, &runs) + &cell("C1", SLANTED, &runs) + &cell("F1", STACKED, &runs);
    let r = row(&cells);
    for view in seen(&r) {
        // The first two are a line each, the last one a letter each.
        assert_eq!(view.len(), 8, "{view:?}");
        let up: Vec<_> = view.iter().map(|line| line.up.round()).collect();
        assert_eq!(up, [90.0, 90.0, 45.0, 45.0, 0.0, 0.0, 0.0, 0.0]);
        // What comes later in a line is further up, and in a column further down.
        assert!(view[1].around.1 < view[0].around.1 && view[3].around.1 < view[2].around.1, "{view:?}");
    }
    let paper = &views(&r, &fc)[1].texts;
    let stacked = &paper[paper.len() - 4..];
    let fonts: Vec<_> = looks(stacked).into_iter().map(|(text, font, color)| (text.to_string(), font, color.to_string())).collect();
    let black = |text: &str| (text.to_string(), "Calibri 11pt".to_string(), "#000000".to_string());
    let blue = |text: &str| (text.to_string(), "Calibri 22pt".to_string(), "#0000FF".to_string());
    assert_eq!(fonts, [black("a"), black("b"), blue("c"), blue("d")]);
    let steps: Vec<_> = stacked.windows(2).map(|two| two[1].y - two[0].y).collect();
    assert!(steps[0] < steps[1] && steps[1] < steps[2], "{steps:?}");
    // They stand below each other in the middle of the cell.
    for letter in stacked {
        let size = if letter.color == "#0000FF" { 22.0 } else { 11.0 };
        assert!((letter.x + wide(&letter.text, size) / 2.0 - 5.5 * 61.0).abs() < 0.1, "{letter:?}");
    }
}

/// An accent belongs to its letter, and an emoji of several characters is one letter.
#[test]
fn a_font_begins_with_a_letter() {
    let accent = ("e", "\u{301}t", ["e\u{301}", "t"]);
    let family = ("a\u{1f468}\u{200d}", "\u{1f469}b", ["a\u{1f468}\u{200d}\u{1f469}", "b"]);
    for (first, second, drawn) in [accent, family] {
        for view in views(&row(&cell("A1", 0, &(run("", first) + &run(BLUE, second)))), &calibri_font_cache()) {
            assert_eq!(said(&view.texts), drawn);
        }
    }
}

/// Programs write a run for each word, also where all are alike.
#[test]
fn runs_that_are_alike_are_one_text() {
    let fc = calibri_font_cache();
    let one = views(&row(&cell("A1", 0, "<t>one two three</t>")), &fc);
    for runs in [
        plain("one ") + &plain("two ") + &plain("three"),
        run("", "one ") + &run("", "two ") + &run("", "three"),
        // In the font of its cell, whether it says so or not.
        plain("one ") + &run("", "two ") + &plain("three"),
        run("", "one two ") + &run("<b/>", "") + &run("", "three") + &run(BLUE, "") + "<r><rPr/><t/></r>",
    ] {
        let there = views(&row(&cell("A1", 0, &runs)), &fc);
        assert!(there.iter().zip(&one).all(|(there, one)| there.texts == one.texts), "{runs}");
    }
}

/// A search, a copy and the bar above the sheet have the letters, as before.
#[test]
fn fonts_are_no_part_of_the_text() {
    let fc = calibri_font_cache();
    let runs = run("", "one tw") + &run(BLUE, "o three");
    let rows = [runs, "<t>one two three</t>".to_string(), "<t>else</t>".to_string()];
    let rows: String = rows.iter().zip(1..).map(|(runs, r)| format!(r#"<row r="{r}">{}</row>"#, cell(&format!("A{r}"), 0, runs))).collect();
    let double = rule("A1:A3", r#"type="duplicateValues" dxfId="0" priority="1""#, &[]);
    let r = book(&[], &format!("<sheetData>{rows}</sheetData>{double}"));
    let found = r.search_sheet(0, "two", SearchOpts::default(), &fc);
    assert_eq!(found.len(), 2, "over the end of a run");
    let range = CellRange { r0: 1, c0: 1, r1: 3, c1: 1 };
    let copied = r.extract_cell_range(0, range, &fc).expect("a copy");
    let texts: Vec<_> = copied.rows.iter().map(|row| row[0].display.to_string()).collect();
    assert_eq!(texts, ["one two three", "one two three", "else"]);
    let marked = views(&r, &fc)[0].texts.iter().filter(|text| text.color == "#00FF00").count();
    assert_eq!(marked, 1, "a rule sees two equal texts, of which one has fonts of its own");
}

/// A file can ask for more fonts than there is time to draw with. Its texts show all the same,
/// the last ones in the fonts of their cells.
#[test]
fn many_runs_have_an_end() {
    let colors = [BLUE, "<b/>"];
    let of_letters = |count: usize| (0..count).map(|i| run(colors[i % 2], "x")).collect::<String>();
    let fc = calibri_font_cache();
    let one = views(&row(&cell("A1", 0, &of_letters(1000))), &fc);
    assert_eq!(one[1].texts.len(), 1000);
    let full = views(&row(&cell("A1", 0, &of_letters(MAX_CELL_CHARS))), &fc);
    assert!(full.iter().all(|view| view.texts.len() == 1 && view.texts[0].color == "#000000"), "in the font of its cell");

    let many = [of_letters(1000)];
    let rows: String = (1..=30).map(|r| format!(r#"<row r="{r}"><c r="A{r}" t="s"><v>0</v></c></row>"#)).collect();
    let r = book(&many, &format!("<sheetData>{rows}</sheetData>"));
    for view in views(&r, &fc) {
        let drawn = view.texts.len();
        assert!((8000..9000).contains(&drawn), "{drawn}");
        assert!(view.texts.iter().any(|text| text.text.len() == 1000), "the last ones are in one font");
    }
}

/// Of a long text only the end shows here, in the font that it has there.
#[test]
fn the_end_of_a_long_text_has_its_own_font() {
    let runs = run("", &"word ".repeat(5000)) + &run(BLUE, &"last ".repeat(400));
    let rows: String = (1..=20).map(|r| format!(r#"<row r="{r}"><c r="A{r}"><v>1</v></c><c r="D{r}" s="{RIGHT}" t="s"><v>0</v></c></row>"#)).collect();
    let r = book(&[runs], &format!("<sheetData>{rows}</sheetData>"));
    let (views, corner) = painted(&r, &calibri_font_cache());
    for cmds in views {
        let (mut color, mut ends) = (String::new(), Vec::new());
        for cmd in cmds {
            match cmd {
                DrawCmd::SetFillStyle(fill) => color = fill,
                DrawCmd::FillText { text, x, .. } if color == "#0000FF" => ends.push((text, x)),
                _ => {}
            }
        }
        assert!(ends.len() == 20 && ends.iter().any(|(text, _)| text.len() < 2000), "one in each row, and not all in full");
        for (text, x) in ends {
            assert!(text.trim().split(' ').all(|word| "last".ends_with(word)), "{text:?}");
            assert!((x + wide(&text, 11.0) - (corner.0 + 4.0 * 61.0 - 3.0)).abs() < 0.1, "at the right of its cell: {x}");
        }
    }
}

/// All stand on one baseline, as seen in Excel for Mac.
#[test]
fn a_large_cell_with_a_small_word_has_both() {
    let runs = plain("Total") + &run("", " in euros");
    for view in views(&row(&cell("A1", LARGE, &runs)), &calibri_font_cache()) {
        let looks = looks(&view.texts);
        assert_eq!(looks, [("Total", "Calibri 22pt".into(), "#000000"), (" in euros", "Calibri 11pt".into(), "#000000")]);
        assert!(near(view.texts[1].x, 3.0 + wide("Total", 22.0)) && view.texts[0].y == view.texts[1].y);
    }
}

/// How many pixels a row with `cells` has that the file gives no height, the same on the grid and
/// on paper. `strings` are those of the table, and `rest` comes after the rows.
fn height(strings: &[String], cells: &str, rest: &str) -> f64 {
    let end = |cells: &str| {
        let rows = format!(r#"<row r="1">{cells}</row><row r="2">{}</row>"#, cell("H2", 0, &plain("end")));
        let r = book(strings, &format!("<sheetData>{rows}</sheetData>{rest}"));
        views(&r, &calibri_font_cache()).map(|view| view.texts.iter().find(|text| text.text == "end").expect("end").y)
    };
    let ([there, paper], [alone, blank]) = (end(cells), end(""));
    assert!(near(there - alone, paper - blank), "{} on the grid, {} on paper", there - alone, paper - blank);
    (there - alone).round() + ROW
}

/// The default, and a row of one line in the test font at 11 and at 22 points.
const ROW: f64 = 20.0;
const SMALL_LINE: f64 = 19.0;
const LARGE_LINE: f64 = 36.0;

/// Measured in Excel for Mac, but for a cell that wraps in a larger font, and for merged ones.
#[test]
fn a_large_word_makes_its_row_higher() {
    let large = |text: &str| run(r#"<sz val="22"/>"#, text);
    let one = |format: usize, runs: &str| height(&[], &cell("A1", format, runs), "");
    let mixed = run("", "aa ") + &large("BB");
    assert_eq!(one(0, &mixed), LARGE_LINE);
    assert_eq!(height(&[mixed.clone()], r#"<c r="A1" t="s"><v>0</v></c>"#, ""), LARGE_LINE, "a string of the table too");
    assert_eq!(one(0, &large("all of it")), LARGE_LINE);
    assert_eq!(one(LARGE, &run("", "all of it")), LARGE_LINE, "the font of the cell counts beside its runs");
    assert_eq!(one(LARGE_WRAPS, &run("", "all of it")), LARGE_LINE, "also where it wraps");
    assert_eq!(one(0, &(run("", "aa\n") + &large("BB") + &run("", "\ncc"))), LARGE_LINE, "a break makes no line here");
    assert_eq!(one(0, &(run("<b/>", "aa ") + &run(r#"<sz val="8"/>"#, "bb"))), ROW);
    assert_eq!(one(FILLS, &mixed), ROW, "it is drawn in one font");

    let two = cell("A1", 0, &mixed) + &cell("B1", 0, &run(r#"<sz val="30"/>"#, "higher"));
    assert!(height(&[], &two, "") > LARGE_LINE + 10.0, "the highest cell counts");
    let merged = |area: &str| height(&[], &cell("A1", 0, &mixed), &format!(r#"<mergeCells><mergeCell ref="{area}"/></mergeCells>"#));
    assert_eq!(merged("A1:B1"), ROW);
    assert_eq!(merged("A1:A2"), ROW);
}

/// Measured in Excel for Mac: a raised or lowered word needs more than its line. One that is all
/// of the text does not here, which is declared.
#[test]
fn a_raised_word_makes_its_row_higher() {
    for script in ["superscript", "subscript"] {
        let raised = |size: usize, text: &str| run(&format!(r#"<sz val="{size}"/><vertAlign val="{script}"/>"#), text);
        let one = |format: usize, size: usize| height(&[], &cell("A1", format, &(plain("aa") + &raised(size, "1"))), "");
        assert_eq!(one(0, 11), ROW + 2.0);
        assert_eq!(one(LARGE, 22), LARGE_LINE + 5.0);
        assert_eq!(height(&[], &cell("A1", 0, &raised(11, "1")), ""), ROW);
    }
}

/// Measured in Excel for Mac. All of them show then.
#[test]
fn each_line_has_the_height_of_its_own_runs() {
    let runs = run("", "aa\n") + &run(r#"<sz val="22"/>"#, "BB") + &run("", "\ncc");
    assert_eq!(height(&[], &cell("A1", WRAPS, &runs), ""), 2.0 * SMALL_LINE + LARGE_LINE);
    let r = book(&[], &format!(r#"<sheetData><row r="1">{}</row></sheetData>"#, cell("A1", WRAPS, &runs)));
    for view in views(&r, &calibri_font_cache()) {
        let y: Vec<_> = view.texts.iter().map(|text| text.y).collect();
        let tops = [0.0, SMALL_LINE, SMALL_LINE + LARGE_LINE];
        let expected = [11.0, 22.0, 11.0].iter().zip(tops).map(|(size, top)| top + line(*size).0);
        assert!(expected.zip(&y).all(|(expected, y)| (expected - y).abs() < 0.6), "{y:?}");
    }
    // By words: in 22 points one has room in the column, in 11 points two.
    let words = "abc abc abc abc";
    assert_eq!(height(&[], &cell("A1", WRAPS, &run(r#"<sz val="22"/>"#, words)), ""), 4.0 * LARGE_LINE);
    assert_eq!(height(&[], &cell("A1", WRAPS, &run("", words)), ""), 2.0 * SMALL_LINE);
}

#[test]
fn turned_and_stacked_runs_have_room_in_their_row() {
    let runs = |size: usize| run("", "ab") + &run(&format!(r#"<sz val="{size}"/>"#), "cd");
    let of = |format: usize, size: usize| height(&[], &cell("A1", format, &runs(size)), "");
    let long = |size: f64| wide("ab", 11.0) + wide("cd", size);
    assert!((of(UP, 22) - of(UP, 11) - (long(22.0) - long(11.0))).abs() <= 1.0);
    assert!(of(SLANTED, 22) > of(SLANTED, 11) + 15.0);
    assert!((of(STACKED, 22) - of(STACKED, 11) - 2.0 * (LARGE_LINE - SMALL_LINE)).abs() <= 1.0);
}
