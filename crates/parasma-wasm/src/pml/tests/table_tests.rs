//! Tables on slides (§21.1.3): where the cells stand, how rows grow, and what the style of a
//! table (§20.1.4.2) and its cells say of fills, lines and texts.

use super::deck_tests::{drawn, styled, Parts, STYLES};
use super::object_tests::{deck, frame, marks, viewer, PICTURE};
use super::{calibri_font_cache, solid};
use crate::engine::displaylist::DrawCmd;
use crate::engine::shape::ShapeFill;
use crate::engine::text_lines::lay;
use crate::pml::links::link_at;
use crate::pml::select::{hit_test, selection_rects, PmlPos, PmlSelection, PmlTarget};
use crate::pml::table::SlideTable;
use crate::pml::tree::{MAX_LETTERS, MAX_OBJECTS};
use crate::SearchOpts;

const PX: i64 = 9525;

/// A cell with the attributes `marks`, lines of 12 points, which are 19.2 px high, and the
/// properties `pr`, which begin with their attributes.
fn cell(marks: &str, text: &str, pr: &str) -> String {
    let line = |line: &str| format!(r#"<a:p><a:pPr/><a:r><a:rPr sz="1200"/><a:t>{line}</a:t></a:r></a:p>"#);
    let text: String = text.split('|').map(line).collect();
    let (attrs, inner) = pr.split_once('|').unwrap_or((pr, ""));
    format!("<a:tc {marks}><a:txBody><a:bodyPr/><a:lstStyle/>{text}</a:txBody><a:tcPr {attrs}>{inner}</a:tcPr></a:tc>")
}

/// A table at (10, 20) with the properties `pr`, columns of the widths `cols` and `rows`, each a
/// height and its cells, px.
fn table(pr: &str, cols: &[i64], rows: &[(i64, &[String])]) -> String {
    let cols: String = cols.iter().map(|w| format!(r#"<a:gridCol w="{}"/>"#, w * PX)).collect();
    let rows: String = rows.iter().map(|(h, cells)| format!(r#"<a:tr h="{}">{}</a:tr>"#, h * PX, cells.concat())).collect();
    frame((10, 20, 1, 1), &format!("<a:tbl>{pr}<a:tblGrid>{cols}</a:tblGrid>{rows}</a:tbl>"))
}

fn first(deck: &Parts) -> SlideTable {
    deck.load().build_pages_for_test(&calibri_font_cache()).remove(0).tables()[0].clone()
}

fn built(table: &str) -> SlideTable {
    first(&deck(table))
}

/// The box of each cell, px.
fn boxes(table: &SlideTable) -> Vec<(i64, i64, i64, i64)> {
    let px = |own: f64| own.round() as i64;
    table.cells.iter().map(|cell| (px(cell.x), px(cell.y), px(cell.w), px(cell.h))).collect()
}

/// The lines of the table, each as `color x0,y0 x1,y1`.
fn lines(table: &SlideTable) -> Vec<String> {
    let mut lines: Vec<_> = table.lines.iter().map(|l| format!("{} {:.0},{:.0} {:.0},{:.0}", l.line.color.to_lowercase(), l.from.0, l.from.1, l.to.0, l.to.1)).collect();
    lines.sort();
    lines
}

fn color(hex: &str) -> String {
    format!(r#"<a:solidFill><a:srgbClr val="{hex}"/></a:solidFill>"#)
}

// ─── Rows and merged cells ──────────────────────────────────────────────────

/// §21.1.3.18 with what PowerPoint does: `@h` is the least height of a row, which grows until
/// each of its texts has room, and those below move down.
#[test]
fn a_row_grows_to_its_tallest_cell() {
    let plain = |text: &str| cell("", text, "");
    let rows = |tall: String| built(&table("", &[100, 100], &[(20, &[tall, plain("b")]), (50, &[plain("c"), plain("d")])]));
    // Three lines of 19.2 px and margins of 4.8 px above and below them.
    let grown = rows(plain("1|2|3"));
    assert_eq!(boxes(&grown), [(10, 20, 100, 67), (110, 20, 100, 67), (10, 87, 100, 50), (110, 87, 100, 50)]);
    assert_eq!(grown.frame.3.round(), 117.0);
    // One that wraps, one with margins of its own, and one that needs less than the height.
    assert_eq!(boxes(&rows(plain("a text that is wider than its cell")))[2].1, 87);
    assert_eq!(boxes(&rows(cell("", "1", r#"marT="0" marB="381000""#)))[2].1, 20 + 59);
    assert_eq!(boxes(&built(&table("", &[100], &[(80, &[plain("1|2|3")]), (10, &[plain("")])])))[1].1, 100);
}

/// A blank cell has the height of a line of its size, and one without a text none.
#[test]
fn a_blank_cell_has_the_height_of_its_line() {
    let height = |cell: &str| built(&table("", &[100], &[(10, &[cell.to_string()])])).cells[0].h.round();
    let blank = |end: &str| format!("<a:tc><a:txBody><a:bodyPr/><a:p>{end}</a:p></a:txBody><a:tcPr/></a:tc>");
    assert_eq!(height(&blank(r#"<a:endParaRPr sz="3000"/>"#)), 48.0 + 10.0);
    assert_eq!(height(&blank("")), 38.0, "a line of 18 points is 28.8 px high");
    assert_eq!(height("<a:tc><a:tcPr/></a:tc>"), 10.0);
}

/// §21.1.3.17 `@anchor`: a text is held in the grown cell.
#[test]
fn a_text_is_held_in_the_grown_cell() {
    let tops = |anchor: &str| {
        let t = built(&table("", &[100, 100], &[(20, &[cell("", "1|2|3", ""), cell("", "x", anchor)])]));
        t.cells[1].covers.1.round() - 20.0
    };
    assert_eq!([r#"anchor="t""#, r#"anchor="ctr""#, r#"anchor="b""#].map(tops), [5.0, 24.0, 43.0]);
}

/// §21.1.3.16: a merged cell takes the places of those that are merged into it, and the cells
/// after it stand in their own columns, whether the file has the merged ones or not.
#[test]
fn a_merged_cell_takes_the_places_of_the_others() {
    let [a, b] = ["a", "b"].map(|text| cell("", text, ""));
    let wide = cell(r#"gridSpan="2""#, "wide", "");
    let gone = cell(r#"hMerge="1""#, "", "");
    let under = cell(r#"vMerge="1""#, "", "");
    let of = |rows: &[(i64, &[String])]| boxes(&built(&table("", &[100, 50, 70], rows)));
    let want = [(10, 20, 150, 40), (160, 20, 70, 40)];
    assert_eq!(of(&[(40, &[wide.clone(), gone.clone(), b.clone()])]), want);
    assert_eq!(of(&[(40, &[wide.clone(), b.clone()])]), want, "the merged one is left out");
    // Over rows and columns, with a cell beside it in each row.
    let both = cell(r#"gridSpan="2" rowSpan="2""#, "both", "");
    let below = [cell(r#"gridSpan="2" vMerge="1""#, "", ""), cell(r#"hMerge="1" vMerge="1""#, "", ""), a.clone()];
    assert_eq!(of(&[(40, &[both, gone.clone(), b.clone()]), (30, &below)]), [(10, 20, 150, 70), (160, 20, 70, 40), (160, 60, 70, 30)]);
    // Spans past the edges, marks with nothing before them, and cells past the last column.
    let huge = cell(r#"gridSpan="2147483647" rowSpan="2147483647""#, "x", "");
    assert_eq!(of(&[(40, &[a.clone(), huge, b.clone()])]), [(10, 20, 100, 40), (110, 20, 120, 40)]);
    assert_eq!(of(&[(40, &[gone, under, a, b])]), [(10, 20, 100, 40), (110, 20, 50, 40), (160, 20, 70, 40)]);
}

/// What a cell over two rows needs more than both have, the second one gets.
#[test]
fn the_last_row_of_a_merged_cell_grows_for_it() {
    let tall = cell(r#"rowSpan="2""#, "1|2|3|4", "");
    let rows = [(20, vec![tall, cell("", "b", "")]), (20, vec![cell(r#"vMerge="1""#, "", ""), cell("", "d", "")])];
    let of = |rows: &[(i64, Vec<String>)]| boxes(&built(&table("", &[100, 100], &rows.iter().map(|(h, cells)| (*h, &cells[..])).collect::<Vec<_>>())));
    // Four lines and two margins are 86 px high, and `b` needs 29 of them.
    assert_eq!(of(&rows), [(10, 20, 100, 86), (110, 20, 100, 29), (110, 49, 100, 58)]);
}

/// §21.1.3.15 `@rtl`: the first column is the right one.
#[test]
fn a_table_from_right_to_left_is_mirrored() {
    let red = format!("|<a:lnL>{}</a:lnL>", color("FF0000"));
    let of = |rtl: &str| built(&table(&format!(r#"<a:tblPr rtl="{rtl}"/>"#), &[100, 50], &[(40, &[cell("", "a", &red), cell("", "b", "")])]));
    assert_eq!(boxes(&of("0")), [(10, 20, 100, 40), (110, 20, 50, 40)]);
    assert_eq!(boxes(&of("1")), [(60, 20, 100, 40), (10, 20, 50, 40)]);
    assert_eq!([lines(&of("0")), lines(&of("1"))], [["#ff0000 10,20 10,60"], ["#ff0000 160,20 160,60"]]);
}

/// The cells of tables are objects of the deck as well.
#[test]
fn a_deck_has_so_many_cells_at_most() {
    let rows = ["<a:tc/>".repeat(MAX_OBJECTS - 2), "<a:tc/>".repeat(3)].map(|cells| format!(r#"<a:tr h="1">{cells}</a:tr>"#)).concat();
    let grid = r#"<a:gridCol w="1"/>"#.repeat(MAX_OBJECTS);
    let page = deck(&frame((0, 0, 1, 1), &format!("<a:tbl><a:tblGrid>{grid}</a:tblGrid>{rows}</a:tbl>"))).pages().remove(0);
    assert_eq!(page.tables()[0].cells.len(), MAX_OBJECTS - 1, "the table is one, too");
}

/// Their texts have letters of the slide.
#[test]
fn the_cells_of_a_slide_have_so_many_letters_at_most() {
    let cells = [cell("", &"x".repeat(MAX_LETTERS - 3), ""), cell("", "abcd", ""), cell("", "none", "")];
    let table = first(&deck(&table("", &[100; 3], &[(40, &cells)])));
    let texts: Vec<String> = table.cells.iter().map(|cell| cell.paragraphs.iter().flat_map(|p| &p.runs).map(|run| run.text.as_str()).collect()).collect();
    assert_eq!((texts[0].len(), texts[1].as_str(), texts[2].as_str()), (MAX_LETTERS - 3, "a", ""));
}

// ─── Fills and lines of cells ───────────────────────────────────────────────

/// §21.1.3.17: a cell has any fill that a shape has.
#[test]
fn a_cell_has_any_fill() {
    let stops = r#"<a:gsLst><a:gs pos="0"><a:srgbClr val="FF0000"/></a:gs><a:gs pos="100000"><a:srgbClr val="0000FF"/></a:gs></a:gsLst>"#;
    let fills = [
        format!(r#"<a:gradFill>{stops}<a:lin ang="0"/></a:gradFill>"#),
        format!(r#"<a:pattFill prst="pct50"><a:fgClr>{0}</a:fgClr><a:bgClr>{0}</a:bgClr></a:pattFill>"#, r#"<a:srgbClr val="FF0000"/>"#),
        r#"<a:blipFill><a:blip r:embed="i"/><a:stretch/></a:blipFill>"#.to_string(),
        r#"<a:blipFill><a:blip r:embed="lost"/><a:stretch/></a:blipFill>"#.to_string(),
    ];
    let cells = fills.map(|fill| cell("", "x", &format!("|{fill}")));
    let cmds = &drawn(&deck(&table("", &[100; 4], &[(40, &cells)])))[0];
    assert!(cmds.iter().any(|cmd| matches!(cmd, DrawCmd::SetLinearGradient { x0, x1, .. } if (*x0, *x1) == (10.0, 110.0))), "{cmds:?}");
    assert!(cmds.iter().any(|cmd| matches!(cmd, DrawCmd::SetPatternFill { .. })));
    let pictures: Vec<_> = cmds.iter().filter_map(|cmd| match cmd { DrawCmd::DrawImage { key, .. } => Some(key.as_str()), _ => None }).collect();
    assert_eq!(pictures, [PICTURE], "one that is not there leaves its cell empty");
}

/// The lines lie over the fills of the cells on both of their sides, and the texts over all.
#[test]
fn the_lines_lie_over_all_fills() {
    let of = |text: &str, fill: &str| cell("", text, &format!(r#"|<a:lnR w="38100">{}</a:lnR>{}"#, color("00FF00"), color(fill)));
    let cmds = &drawn(&deck(&table("", &[100, 100], &[(40, &[of("a", "110000"), of("b", "220000")])])))[0];
    assert_eq!(marks(cmds)[1..], ["#110000", "#220000", "#00ff00", "#00ff00", "a", "b"]);
}

/// §21.1.3.5 to §21.1.3.10: the edges and the diagonals of a cell, in their widths and dashes,
/// and as parallel strokes (§20.1.10.15).
#[test]
fn a_cell_has_edges_and_diagonals() {
    let red = color("FF0000");
    let pr = format!(r#"|<a:lnB w="57150" cmpd="dbl">{red}</a:lnB><a:lnTlToBr w="9525">{red}<a:prstDash val="dash"/></a:lnTlToBr><a:lnBlToTr>{red}</a:lnBlToTr>"#);
    let deck = deck(&table("", &[100], &[(40, &[cell("", "x", &pr)])]));
    let table = first(&deck);
    assert_eq!(lines(&table), ["#ff0000 10,20 110,60", "#ff0000 10,60 110,20", "#ff0000 10,60 110,60"]);
    // Two strokes of 2 px with 2 px between them, which are the 6 px of the line.
    let ys: Vec<_> = drawn(&deck)[0].iter().filter_map(|cmd| match cmd { DrawCmd::MoveTo { x: 10.0, y } => Some(*y), _ => None }).collect();
    assert_eq!(ys, [58.0, 62.0, 20.0, 60.0]);
    assert!(drawn(&deck)[0].iter().any(|cmd| matches!(cmd, DrawCmd::SetLineDash(_))));
}

/// An edge between two cells is one line. A line of its own goes over what the style says and
/// over that there is none, and of two the one of the later cell.
#[test]
fn an_edge_has_the_line_of_one_cell() {
    let line = |side: &str, fill: &str| format!("<a:{side}>{fill}</a:{side}>");
    let none = "<a:noFill/>";
    let of = |above: &str, below: &str| {
        let style = style(&part("wholeTbl", "", &["insideH"].map(|side| (side, "00FF00")), ""));
        let rows = [[cell("", "a", &format!("|{above}"))], [cell("", "b", &format!("|{below}"))]];
        lines(&first(&deck(&table(NAMED, &[100], &[(40, &rows[0]), (40, &rows[1])])).part(STYLE_PART, &style, &[])))
    };
    let (red, blue) = (color("FF0000"), color("0000FF"));
    assert_eq!(of("", ""), ["#00ff00 10,60 110,60"]);
    assert_eq!(of(&line("lnB", &red), ""), ["#ff0000 10,60 110,60"]);
    assert_eq!(of("", &line("lnT", none)), [""; 0]);
    assert_eq!(of(&line("lnB", &red), &line("lnT", none)), ["#ff0000 10,60 110,60"]);
    assert_eq!(of(&line("lnB", none), &line("lnT", &blue)), ["#0000ff 10,60 110,60"]);
    assert_eq!(of(&line("lnB", &red), &line("lnT", &blue)), ["#0000ff 10,60 110,60"]);
    assert_eq!(of("", &line("lnT", "")), ["#00ff00 10,60 110,60"], "a line without a fill says nothing");
}

/// The edges of a merged cell are said by the cells that are there, and it has none inside.
#[test]
fn a_merged_cell_has_the_edges_of_its_places() {
    let line = |side: &str, hex: &str| format!("<a:{side}>{}</a:{side}>", color(hex));
    let cells = [cell(r#"gridSpan="2""#, "a", &format!("|{}", line("lnL", "FF0000"))), cell(r#"hMerge="1""#, "", &format!("|{}{}", line("lnL", "00FF00"), line("lnR", "0000FF")))];
    assert_eq!(lines(&built(&table("", &[100, 50], &[(40, &cells)]))), ["#0000ff 160,20 160,60", "#ff0000 10,20 10,60"]);
}

// ─── Table styles ───────────────────────────────────────────────────────────

const STYLE_PART: &str = "ppt/tableStyles.xml";
const NAMED: &str = "<a:tblPr><a:tableStyleId>{A}</a:tableStyleId></a:tblPr>";

/// The part of a deck with the style `{A}`, whose parts are `parts`.
fn style(parts: &str) -> String {
    format!(r#"<a:tblStyleLst xmlns:a="a" def=""><a:tblStyle styleId="{{A}}" styleName="A">{parts}</a:tblStyle></a:tblStyleLst>"#)
}

/// A part of a style: what it says of the text, of lines by their colours, and of the fill.
fn part(name: &str, text: &str, lines: &[(&str, &str)], fill: &str) -> String {
    let lines: String = lines.iter().map(|(side, hex)| format!("<a:{side}><a:ln>{}</a:ln></a:{side}>", if hex.is_empty() { "<a:noFill/>".to_string() } else { color(hex) })).collect();
    format!("<a:{name}>{text}<a:tcStyle><a:tcBdr>{lines}</a:tcBdr>{fill}</a:tcStyle></a:{name}>")
}

/// A table of four by four cells with the switches `on` and the style `parts`.
fn four_by_four(on: &str, parts: &str) -> SlideTable {
    let row = [0; 4].map(|_| cell("", "x", ""));
    let pr = NAMED.replace("<a:tblPr", &format!("<a:tblPr {on}"));
    first(&deck(&table(&pr, &[100; 4], &[(40, &row[..]); 4])).part(STYLE_PART, &style(parts), &[]))
}

/// §20.1.4.2.1 to §20.1.4.2.34: which cells each part of a style is for, which of them wins, and
/// that each but the whole table has a switch in the table (§21.1.3.15).
#[test]
fn each_part_of_a_style_has_its_cells() {
    let names = ["wholeTbl", "band1H", "band2H", "band1V", "band2V", "lastCol", "firstCol", "lastRow", "seCell", "swCell", "firstRow", "neCell", "nwCell"];
    let parts: String = names.iter().zip("0123456789ABC".chars()).map(|(name, n)| part(name, "", &[], &format!("<a:fill>{}</a:fill>", color(&n.to_string().repeat(6))))).collect();
    let shown = |on: &[&str]| {
        let on: String = on.iter().map(|on| format!(r#"{on}="1" "#)).collect();
        let cells = four_by_four(&on, &parts).cells;
        let marks: Vec<String> = cells.iter().map(|cell| solid(cell).map_or("-".into(), |css| css[1..2].to_uppercase())).collect();
        marks.chunks(4).map(|row| row.concat()).collect::<Vec<_>>().join(" ")
    };
    assert_eq!(shown(&[]), "0000 0000 0000 0000");
    assert_eq!(shown(&["bandRow"]), "1111 2222 1111 2222");
    assert_eq!(shown(&["bandCol"]), "3434 3434 3434 3434");
    assert_eq!(shown(&["firstRow", "bandRow"]), "AAAA 1111 2222 1111", "the first band is the one after the first row");
    assert_eq!(shown(&["firstCol", "lastCol", "bandCol"]), "6345 6345 6345 6345");
    assert_eq!(shown(&["firstRow", "lastRow", "firstCol", "lastCol"]), "CAAB 6005 6005 9778");
    assert_eq!(shown(&["firstRow", "lastRow", "firstCol", "lastCol", "bandRow", "bandCol"]), "CAAB 6345 6345 9778");
}

/// §20.1.4.2.28: `left`, `right`, `top` and `bottom` are the edges of the cells of a part
/// together, and `insideH` and `insideV` those between them.
#[test]
fn a_part_has_lines_round_it_and_in_it() {
    let whole = part("wholeTbl", "", &[("left", "110000"), ("right", "220000"), ("top", "330000"), ("bottom", "440000"), ("insideH", "550000"), ("insideV", "660000")], "");
    let edges = |more: &[&str]| {
        let mut all = vec!["#110000 10,20 10,180", "#220000 410,20 410,180", "#330000 10,20 410,20", "#440000 10,180 410,180"];
        all.extend(more);
        all.sort_unstable();
        all.into_iter().map(str::to_owned).collect::<Vec<_>>()
    };
    let inside = ["#550000 10,100 410,100", "#550000 10,140 410,140", "#660000 110,20 110,180", "#660000 210,20 210,180", "#660000 310,20 310,180"];
    assert_eq!(lines(&four_by_four("", &whole)), edges(&[&inside[..], &["#550000 10,60 410,60"]].concat()));
    // The line under the first row is the one that this has, and in it there are none.
    let head = part("firstRow", "", &[("bottom", "770000"), ("insideV", "")], "");
    let below = ["#550000 10,100 410,100", "#550000 10,140 410,140", "#660000 110,60 110,180", "#660000 210,60 210,180", "#660000 310,60 310,180", "#770000 10,60 410,60"];
    assert_eq!(lines(&four_by_four(r#"firstRow="1""#, &(whole + &head))), edges(&below));
}

/// §20.1.4.2.30 and §20.1.4.1.17: a style names a face, a colour, bold and italic for the texts
/// of its cells. What a stronger part leaves open a weaker one says, and what the text has of
/// its own goes over both.
#[test]
fn a_style_says_how_the_text_of_a_cell_looks() {
    let whole = r#"<a:tcTxStyle b="on" i="on"><a:font><a:latin typeface="Own Face"/><a:ea typeface=""/><a:cs typeface=""/></a:font><a:srgbClr val="110000"/></a:tcTxStyle>"#;
    let head = r#"<a:tcTxStyle b="off"><a:fontRef idx="major"><a:srgbClr val="990000"/></a:fontRef><a:srgbClr val="220000"/></a:tcTxStyle>"#;
    let parts = style(&(part("wholeTbl", whole, &[], "") + &part("firstRow", head, &[], "")));
    let own = r#"<a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:rPr b="0"><a:solidFill><a:srgbClr val="330000"/></a:solidFill></a:rPr><a:t>x</a:t></a:r></a:p></a:txBody></a:tc>"#;
    let rows = [[cell("", "a", "")], [cell("", "b", "")], [own.to_string()]];
    let deck = deck(&table(&NAMED.replace("<a:tblPr", r#"<a:tblPr firstRow="1""#), &[100], &rows.each_ref().map(|row| (40, &row[..])))).part(STYLE_PART, &parts, &[]);
    let runs: Vec<_> = first(&deck).cells.iter().map(|cell| cell.paragraphs[0].runs[0].clone()).collect();
    let look: Vec<_> = runs.iter().map(|run| (run.color.as_str(), run.bold, run.italic)).collect();
    assert_eq!(look, [("#220000", false, true), ("#110000", true, true), ("#330000", false, true)]);
    assert!(deck.load().font_families().contains(&"Own Face".to_string()));
}

/// §20.1.4.2.25 and §21.1.3.15: a table has a background, which shows where a cell says that it
/// has no fill. One of its own goes over that of its style.
#[test]
fn a_table_has_a_background_behind_its_cells() {
    let bg = r#"<a:tblBg><a:fillRef idx="2"><a:schemeClr val="accent1"/></a:fillRef><a:effectRef idx="2"><a:schemeClr val="accent2"/></a:effectRef></a:tblBg>"#;
    let style = style(&(bg.to_string() + &part("wholeTbl", "", &[], &format!("<a:fill>{}</a:fill>", color("550000")))));
    let cells = [cell("", "a", "|<a:noFill/>"), cell("", "b", "")];
    let of = |own: &str| styled(deck(&table(&NAMED.replace("<a:tableStyleId", &format!("{own}<a:tableStyleId")), &[100, 100], &[(40, &cells)])).part(STYLE_PART, &style, &[]), STYLES);
    let shown = first(&of(""));
    assert_eq!(shown.frame, (10.0, 20.0, 200.0, 40.0));
    assert!(matches!(&shown.behind.fill, Some(ShapeFill::Gradient { stops, .. }) if stops[0].1 == "#112233"), "the second fill of the theme");
    assert!(shown.behind.effects.shadow.is_some(), "and its second effect");
    assert_eq!([solid(&shown.cells[0]), solid(&shown.cells[1])], [None, Some("#550000")]);
    assert_eq!(marks(&drawn(&of(&color("660000")))[0])[1..], ["#660000", "#550000", "a", "b"]);
}

/// §20.1.4.2.10 and §20.1.4.2.19: a part names a fill and lines of the theme, in its colour.
#[test]
fn a_part_takes_fills_and_lines_of_the_theme() {
    let whole = r#"<a:wholeTbl><a:tcStyle><a:tcBdr><a:bottom><a:lnRef idx="2"><a:schemeClr val="accent2"/></a:lnRef></a:bottom><a:top><a:lnRef idx="0"/></a:top></a:tcBdr><a:fillRef idx="1"><a:schemeClr val="accent1"/></a:fillRef></a:tcStyle></a:wholeTbl>"#;
    let deck = deck(&table(NAMED, &[100], &[(40, &[cell("", "a", "")])])).part(STYLE_PART, &style(whole), &[]);
    let shown = first(&styled(deck, STYLES));
    assert_eq!(solid(&shown.cells[0]), Some("#112233"));
    assert_eq!((lines(&shown), shown.lines[0].line.width_px), (vec!["#ed7d31 10,60 110,60".to_string()], 2.0));
}

// ─── Built-in styles ────────────────────────────────────────────────────────

/// The table of three rows and columns with a first row and bands that names the style `id`.
fn built_in(id: &str, styles: &str) -> SlideTable {
    let pr = format!(r#"<a:tblPr firstRow="1" bandRow="1"><a:tableStyleId>{id}</a:tableStyleId></a:tblPr>"#);
    let row = [0; 3].map(|_| cell("", "x", ""));
    first(&deck(&table(&pr, &[100; 3], &[(40, &row[..]); 3])).part(STYLE_PART, styles, &[]))
}

const MEDIUM_2: &str = "{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}";
const UNDEFINED: &str = r#"<a:tblStyleLst xmlns:a="a" def="{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}"/>"#;

/// Programs that write decks name the styles that PowerPoint has built in and do not define
/// them. The look is the one that PowerPoint defines in decks of its own.
#[test]
fn a_built_in_style_needs_no_definition() {
    let shown = built_in(MEDIUM_2, UNDEFINED);
    let fills: Vec<_> = shown.cells.iter().step_by(3).filter_map(solid).collect();
    // The first accent, and 40 and 20 percent of its light with white for the rest.
    assert_eq!(fills, ["#112233", "#CCCCCD", "#E7E8E8"]);
    let looks: Vec<_> = shown.cells.iter().step_by(3).map(|cell| (cell.paragraphs[0].runs[0].color.as_str(), cell.paragraphs[0].runs[0].bold)).collect();
    assert_eq!(looks, [("#ffffff", true), ("#000000", false), ("#000000", false)]);
    // White lines of a point, and one of three points under the first row.
    assert!(shown.lines.iter().all(|line| line.line.color == "#ffffff"));
    let under: Vec<_> = shown.lines.iter().filter(|line| line.from.1 == 60.0 && line.to.1 == 60.0).map(|line| line.line.width_px).collect();
    assert_eq!(under, [4.0]);
}

/// Its members differ in their accent. One that the deck defines is as it says there, and an id
/// that nobody knows leaves the table plain.
#[test]
fn a_built_in_style_has_the_accent_of_its_id() {
    let head = |id: &str, styles: &str| solid(&built_in(id, styles).cells[0]).map(str::to_owned);
    assert_eq!(head("{21E4AEA4-8DFA-4A89-87EB-49C32662AFE0}", UNDEFINED).as_deref(), Some("#ed7d31"));
    let own = style(&part("wholeTbl", "", &[], &format!("<a:fill>{}</a:fill>", color("770000")))).replace("{A}", MEDIUM_2);
    assert_eq!(head(MEDIUM_2, &own).as_deref(), Some("#770000"));
    let plain = built_in("{00000000-0000-0000-0000-000000000000}", UNDEFINED);
    assert!(plain.lines.is_empty() && plain.cells.iter().all(|cell| cell.fill.is_none()));
}

/// The families differ in what they draw with: Light Style 2 has two lines over the last row,
/// Themed Style 1 a background of the theme, and "No Style, Table Grid" lines alone.
#[test]
fn each_family_of_built_in_styles_has_its_look() {
    let light = built_in("{69012ECD-51FC-41F1-AA8D-1B2483CD663E}", UNDEFINED);
    assert_eq!([solid(&light.cells[0]), solid(&light.cells[3])], [Some("#112233"), None]);
    assert!(lines(&light).contains(&"#112233 10,100 310,100".to_string()) && !lines(&light).iter().any(|line| line.contains("110,")), "{:?}", lines(&light));
    let themed = built_in("{3C2FFA5D-87B4-456A-9821-1D502468CF0F}", UNDEFINED);
    assert!(themed.behind.fill.is_some());
    let grid = built_in("{5940675A-B579-460E-94D1-54222C63F5DA}", UNDEFINED);
    assert_eq!((grid.lines.len(), solid(&grid.cells[0])), (8, None));
}

// ─── Texts in cells ─────────────────────────────────────────────────────────

/// §21.1.3.17 `@vert`: the text of a cell stands on its end, down its right side or up its left
/// one. A click finds its letters there, and a search the box that it has then.
#[test]
fn a_text_stands_on_its_end_in_its_cell() {
    let of = |vert: &str| {
        let deck = deck(&table("", &[60], &[(200, &[cell("", "down", &format!(r#"vert="{vert}""#))])]));
        let viewer = viewer(&deck);
        let page = viewer.pml_pages.borrow()[0].clone();
        let (x, y, w, h) = page.tables()[0].cells[0].turn.bounds(page.tables()[0].cells[0].covers);
        let at = |x: f64, y: f64| hit_test(&page, 0, x, y, None, &viewer.font_cache).map(|at| at.byte);
        let ends = [at(x + w / 2.0, y + 1.0), at(x + w / 2.0, y + h - 1.0)];
        let found = viewer.search_pml_slide(0, &page, "down", SearchOpts::default())[0].rects[0].clone();
        ((x.round(), y.round(), w.round()), ends, (found.w.round(), found.h.round()), page.tables()[0].cells[0].h)
    };
    // The box is from (10, 20) to (70, 220), its margins 4.8 px above and 9.6 px at its sides.
    let ((x, y, w), ends, found, high) = of("vert");
    assert_eq!((x, y, w, ends, found, high), (41.0, 25.0, 19.0, [Some(0), Some(4)], (41.0, 190.0), 200.0));
    let ((x, _, w), ends, ..) = of("vert270");
    assert_eq!((x, w, ends), (20.0, 19.0, [Some(4), Some(0)]));
    // Letters below each other, each with 1.2 times its size: here the first line is at the left.
    let ((x, y, _), ends, _, high) = of("wordArtVert");
    assert_eq!((x, y, ends, high), (20.0, 25.0, [Some(0), Some(4)], 200.0));
}

/// A row is as high as its lines, whichever way they run and however they are spread.
#[test]
fn a_text_in_a_cell_is_laid_as_one_in_a_shape() {
    let own = |props: &str, text: &str| cell("", text, "").replace("<a:pPr/>", &format!("<a:pPr {props}/>"));
    let deck = deck(&table("", &[100, 100], &[(10, &[own(r#"algn="just""#, "ab cd ef gh ij kl"), own(r#"algn="r" rtl="1""#, "אב גד הו זח טי כל")])]));
    let page = deck.load().build_pages_for_test(&calibri_font_cache()).remove(0);
    let [left, right] = &page.tables()[0].cells[..] else { panic!("two cells") };
    let lines = |own: &crate::pml::table::TableCell| lay(&own.paragraphs, &own.room, &calibri_font_cache()).paragraphs[0].lines.len() as f64;
    assert!(lines(left) > 1.0 && lines(right) > 1.0);
    assert_eq!(left.h.round(), (lines(left).max(lines(right)) * 19.2 + 9.6).round());

    // The first line goes from side to side, and the first letter of the other text is at the right.
    let fonts = calibri_font_cache();
    let letter = |cell, byte| {
        let target = PmlTarget::TableCell { table: 0, cell };
        let at = PmlSelection { slide: 0, target, start_para: 0, start_byte: byte, end_para: 0, end_byte: byte + 1 };
        selection_rects(&page, &at, &fonts).remove(0)
    };
    assert!((letter(0, 0).x - (10.0 + 9.6)).abs() < 1e-6);
    let first = lay(&left.paragraphs, &left.room, &fonts).paragraphs[0].lines[0].pieces.iter().map(|piece| piece.x1).fold(0.0, f64::max);
    assert!((first - (110.0 - 9.6)).abs() < 1e-6, "{first}");
    let alef = letter(1, 0);
    assert!((alef.x + alef.w - (210.0 - 9.6)).abs() < 1e-6, "{} {}", alef.x, alef.w);
}

/// What a click hits, what is selected, which link is followed and what a search finds is where
/// the grown rows have it.
#[test]
fn a_grown_row_is_where_a_click_finds_it() {
    let link = r#"<a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:rPr sz="1200"><a:hlinkClick r:id="h"/></a:rPr><a:t>MMMM</a:t></a:r></a:p></a:txBody><a:tcPr/></a:tc>"#;
    let wide = [cell(r#"gridSpan="2""#, "1|2|3", ""), cell(r#"hMerge="1""#, "", "")];
    let deck = deck(&table("", &[100, 100], &[(20, &wide), (20, &[cell("", "left", ""), link.to_string()])]));
    let viewer = viewer(&deck);
    let page = &viewer.pml_pages.borrow()[0];
    let fonts = &viewer.font_cache;
    // The second row begins at 87 px, and its text 4.8 px below that.
    let at = |x, y| hit_test(page, 0, x, y, None, fonts).map(|at| (at.target, at.para));
    let target = |cell| PmlTarget::TableCell { table: 0, cell };
    assert_eq!([at(25.0, 75.0), at(25.0, 100.0), at(125.0, 100.0)], [Some((target(0), 2)), Some((target(1), 0)), Some((target(2), 0))]);
    assert_eq!(link_at(page, (125.0, 100.0), fonts).as_deref(), Some("url:https://a.test/"));
    assert_eq!(link_at(page, (125.0, 60.0), fonts), None);
    let PmlPos { slide, target, .. } = hit_test(page, 0, 25.0, 100.0, None, fonts).expect("a text");
    let rects = selection_rects(page, &PmlSelection { slide, target, start_para: 0, start_byte: 0, end_para: 0, end_byte: 4 }, fonts);
    assert_eq!((rects.len(), rects[0].y.round(), rects[0].h.round()), (1, 92.0, 19.0));
    let found = viewer.search_pml_slide(0, page, "left", SearchOpts::default());
    assert_eq!((found.len(), found[0].rects[0].y.round()), (1, 92.0));
}
