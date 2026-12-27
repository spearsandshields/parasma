//! Sparklines: which cells have one, the numbers that it goes by, its scale, its colours, and
//! where in the cell it is drawn.

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::sml::SmlRenderer;
use crate::test_clock::processor_seconds;

use super::calibri_font_cache;
use super::look_tests::{painted, views, Drawn};
use super::scale_tests::{numbers, sheet, workbook};

/// Where the cell in the first column of the first row has its sparkline, by the left edge, the
/// top, the width and the height: inside its gridlines, and as far from them as a sparkline is.
const ROOM: (f64, f64, f64, f64) = (4.0, 4.0, 54.0, 13.0);
const SERIES: &str = "#0000A1";
const NEGATIVE: &str = "#0000A2";
const AXIS: &str = "#0000A3";
const MARKERS: &str = "#0000A4";
const FIRST: &str = "#0000A5";
const LAST: &str = "#0000A6";
const HIGH: &str = "#0000A7";
const LOW: &str = "#0000A8";

/// The extensions of a sheet with these groups.
fn extensions(groups: &str) -> String {
    format!(
        r#"<extLst><ext uri="{{05C60535-1F16-4fd2-B633-F4F36F0B64E0}}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:sparklineGroups xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main">{groups}</x14:sparklineGroups></ext></extLst>"#
    )
}

/// A group with these attributes and what it has before its sparklines, each of which has a range
/// and a cell. All its colours differ.
fn group_with(attributes: &str, more: &str, sparks: &[(&str, &str)]) -> String {
    let colors = [("Series", SERIES), ("Negative", NEGATIVE), ("Axis", AXIS), ("Markers", MARKERS), ("First", FIRST), ("Last", LAST), ("High", HIGH), ("Low", LOW)];
    let colors: String = colors.iter().map(|(name, color)| format!(r#"<x14:color{name} rgb="FF{}"/>"#, &color[1..])).collect();
    let sparks: String = sparks.iter().map(|(data, cell)| format!("<x14:sparkline><xm:f>{data}</xm:f><xm:sqref>{cell}</xm:sqref></x14:sparkline>")).collect();
    format!("<x14:sparklineGroup {attributes}>{colors}{more}<x14:sparklines>{sparks}</x14:sparklines></x14:sparklineGroup>")
}

fn group(attributes: &str, sparks: &[(&str, &str)]) -> String {
    group_with(attributes, "", sparks)
}

/// A mark with its colour and its box, from the corner of the cell's room.
type Mark = (String, (f64, f64, f64, f64));

/// The columns and the axis in the cell in a column and a row, both from 1.
fn columns(view: &Drawn, (col, row): (u32, u32)) -> Vec<Mark> {
    let (left, top) = (61.0 * f64::from(col - 1), 20.0 * f64::from(row - 1));
    let is_there = |(x, y): (f64, f64)| x > left && x < left + 61.0 && y > top && y < top + 20.0;
    let marks = view.marks.iter().filter(|(color, (x, y, w, h))| color.starts_with("#0000A") && is_there((x + w / 2.0, y + h / 2.0)));
    marks.map(|(color, (x, y, w, h))| (color.clone(), (x - left - ROOM.0, y - top - ROOM.1, *w, *h))).collect()
}

/// The same of the cell B2 on the first sheet, which looks alike on the grid and on paper.
#[track_caller]
fn b2(r: &SmlRenderer) -> Vec<Mark> {
    let [grid, paper] = views(r, &calibri_font_cache()).map(|view| columns(&view, (2, 2)));
    assert_eq!(grid, paper);
    grid
}

/// How high each column in B2 is that stands on `base`, below 0 for one that hangs from it.
#[track_caller]
fn heights(r: &SmlRenderer, base: f64) -> Vec<f64> {
    let height = |(_, (_, y, _, h)): Mark| if y + h == base { h } else { assert_eq!(y, base); -h };
    b2(r).into_iter().map(height).collect()
}

/// The colours of the columns in B2.
#[track_caller]
fn colors(r: &SmlRenderer) -> Vec<String> {
    b2(r).into_iter().map(|(color, _)| color).collect()
}

/// A sheet with these cells in the first row, and a sparkline of them in B2.
fn first_row(contents: &[Option<(&str, &str)>], attributes: &str) -> SmlRenderer {
    let last = char::from(b'A' + contents.len() as u8 - 1);
    workbook(&[sheet(&[contents], &extensions(&group(attributes, &[(&format!("S1!A1:{last}1"), "B2")])))])
}

/// The same, and what stands after the rows and a sparkline of `data` in B2.
fn with_spark(rows: &[&[Option<(&str, &str)>]], attributes: &str, data: &str) -> String {
    sheet(rows, &extensions(&group(attributes, &[(data, "B2")])))
}

/// The pieces of the line, the dots with their radius and their colours, from the corner of the
/// room of B2, on the grid and on paper alike.
#[derive(Debug, PartialEq, Default)]
struct Line {
    pieces: Vec<[(f64, f64); 2]>,
    dots: Vec<(String, (f64, f64), f64)>,
}

fn line_of(cmds: &[DrawCmd], (left, top): (f64, f64)) -> Line {
    let (mut line, mut fill, mut from, mut arcs) = (Line::default(), "", (0.0, 0.0), Vec::new());
    let round = |x: f64, y: f64| (((x - left) * 10.0).round() / 10.0, ((y - top) * 10.0).round() / 10.0);
    for cmd in cmds {
        match cmd {
            DrawCmd::SetFillStyle(color) => fill = color,
            DrawCmd::BeginPath => arcs.clear(),
            DrawCmd::MoveTo { x, y } => from = round(*x, *y),
            DrawCmd::LineTo { x, y } => line.pieces.push([from, round(*x, *y)]),
            DrawCmd::Arc { x, y, radius, .. } => arcs.push((round(*x, *y), *radius)),
            DrawCmd::Fill => line.dots.extend(arcs.drain(..).map(|(at, radius)| (fill.to_string(), at, radius))),
            _ => {}
        }
    }
    line
}

#[track_caller]
fn line(r: &SmlRenderer) -> Line {
    let (views, corner) = painted(r, &calibri_font_cache());
    let [grid, paper] = views.map(|cmds| line_of(&cmds, (corner.0 + 61.0 + ROOM.0, corner.1 + 20.0 + ROOM.1)));
    assert_eq!(grid, paper);
    grid
}

/// The points that the pieces of a line go through.
fn through(line: &Line) -> Vec<(f64, f64)> {
    let firsts = line.pieces.first().map(|piece| piece[0]);
    firsts.into_iter().chain(line.pieces.iter().map(|piece| piece[1])).collect()
}


const COLUMN: &str = r#"type="column""#;

#[test]
fn columns_stand_on_0_and_hang_from_it() {
    let r = first_row(&numbers(["4", "2", "-2", "0"]), r#"type="column" negative="1" displayXAxis="1""#);
    let mark = |color: &str, x, y, w, h| (color.to_string(), (x, y, w, h));
    assert_eq!(
        b2(&r),
        [mark(SERIES, 2.0, 0.0, 10.0, 9.0), mark(SERIES, 15.0, 4.0, 10.0, 5.0), mark(NEGATIVE, 29.0, 9.0, 10.0, 4.0), mark(AXIS, 0.0, 9.0, 54.0, 1.0)],
        "the fourth has its place and nothing in it"
    );
}

/// Which numbers a scale begins and ends at.
#[test]
fn a_scale_is_of_the_numbers_themselves_or_as_the_file_says() {
    let of = |attributes: &str| heights(&first_row(&numbers(["2", "3", "6"]), &format!("{COLUMN} {attributes}")), 13.0);
    assert_eq!(of(""), [1.0, 3.0, 13.0], "the least is seen all the same");
    assert_eq!(of(r#"minAxisType="custom" manualMin="0""#), [4.0, 6.0, 13.0]);
    assert_eq!(of(r#"minAxisType="custom" manualMin="0" maxAxisType="custom" manualMax="12""#), [2.0, 3.0, 6.0]);
    assert_eq!(of(r#"minAxisType="custom" manualMin="0" maxAxisType="custom" manualMax="3""#), [9.0, 13.0, 13.0], "it ends at the top");
    assert_eq!(of(r#"minAxisType="custom" maxAxisType="custom" manualMax="NaN""#), [1.0, 3.0, 13.0], "no numbers");
    assert_eq!(of(r#"manualMin="0""#), [1.0, 3.0, 13.0], "a number that does not count");
}

#[test]
fn a_group_can_share_a_scale() {
    let rows: [&[_]; 2] = [&numbers(["2", "4"]), &numbers(["0", "8"])];
    let of = |attributes: &str, more: &str| {
        let more = more.to_string() + &group(&format!("{COLUMN} {attributes}"), &[("S1!A1:B1", "B2"), ("S1!A2:B2", "C2")]);
        heights(&workbook(&[sheet(&rows, &extensions(&more))]), 13.0)
    };
    assert_eq!(of("", ""), [1.0, 13.0]);
    assert_eq!(of(r#"minAxisType="group" maxAxisType="group""#, ""), [3.0, 6.0]);
    assert_eq!(of(r#"minAxisType="group""#, ""), [6.0, 13.0]);
    let other = group(r#"minAxisType="group" maxAxisType="group""#, &[("S1!A1:B2", "D4")]);
    assert_eq!(of(r#"maxAxisType="group""#, &other), [1.0, 4.0], "with its own group only");
}

#[test]
fn numbers_that_are_all_the_same() {
    let columns = |number: &str, base: f64| heights(&first_row(&numbers([number, number]), COLUMN), base);
    assert_eq!(columns("5", 13.0), [13.0, 13.0]);
    assert_eq!(columns("-5", 0.0), [-13.0, -13.0]);
    assert_eq!(columns("0", 0.0), [0.0; 0]);
    assert_eq!(through(&line(&first_row(&numbers(["5", "5"]), ""))), [(0.0, 6.5), (54.0, 6.5)]);
}

#[test]
fn a_win_goes_up_and_a_loss_down() {
    let r = first_row(&numbers(["9", "-0.5", "0", "1"]), r#"type="stacked" negative="1""#);
    assert_eq!(heights(&r, 7.0), [7.0, -6.0, 7.0]);
    assert_eq!(colors(&r), [SERIES, NEGATIVE, SERIES]);
    let r = first_row(&numbers(["1", "2"]), r#"type="stacked" displayXAxis="1""#);
    assert_eq!(b2(&r)[2], (AXIS.to_string(), (0.0, 7.0, 54.0, 1.0)), "also where all are wins");
}

#[test]
fn the_axis_shows_where_0_is_on_the_scale() {
    let axis = |numbers: &[_], attributes: &str| {
        let marks = b2(&first_row(numbers, &format!(r#"displayXAxis="1" {attributes}"#)));
        marks.into_iter().filter(|(color, _)| color == AXIS).map(|(_, (_, y, ..))| y).collect::<Vec<_>>()
    };
    assert_eq!(axis(&numbers(["1", "-1"]), ""), [7.0]);
    assert_eq!(axis(&numbers(["1", "2"]), ""), [0.0; 0]);
    assert_eq!(axis(&numbers(["1", "2"]), r#"minAxisType="custom" manualMin="-2""#), [7.0]);
}

/// A point has one colour, that of the first of these that it is and that shows.
#[test]
fn points_are_marked() {
    let of = |attributes: &str| colors(&first_row(&numbers(["-3", "1", "-1", "5", "5", "2"]), &format!("{COLUMN} {attributes}")));
    assert_eq!(of(""), [SERIES; 6]);
    assert_eq!(of(r#"negative="1" markers="1""#), [NEGATIVE, SERIES, NEGATIVE, SERIES, SERIES, SERIES], "no dots on columns");
    assert_eq!(of(r#"negative="1" first="1" last="1""#), [FIRST, SERIES, NEGATIVE, SERIES, SERIES, LAST]);
    assert_eq!(of(r#"negative="1" first="1" low="1" high="1""#), [LOW, SERIES, NEGATIVE, HIGH, HIGH, SERIES]);
}

#[test]
fn a_line_goes_from_point_to_point() {
    let r = first_row(&numbers(["4", "2", "-2", "0"]), r#"high="1" markers="1""#);
    let dot = |color: &str, x, y| (color.to_string(), (x, y), 2.0);
    assert_eq!(
        line(&r),
        Line {
            pieces: vec![[(0.0, 0.0), (18.0, 4.3)], [(18.0, 4.3), (36.0, 13.0)], [(36.0, 13.0), (54.0, 8.7)]],
            dots: vec![dot(HIGH, 0.0, 0.0), dot(MARKERS, 18.0, 4.3), dot(MARKERS, 36.0, 13.0), dot(MARKERS, 54.0, 8.7)],
        }
    );
    let one = line(&first_row(&numbers(["4"]), r#"last="1""#));
    assert_eq!((one.pieces.len(), one.dots), (0, vec![dot(LAST, 27.0, 6.5)]));
    assert_eq!(line(&first_row(&numbers(["4"]), "")), Line::default());
}

/// It is as wide as the file says, in points, and round where two pieces of a wide one meet.
#[test]
fn a_line_has_its_weight() {
    let of = |weight: &str| {
        let r = first_row(&numbers(["1", "2", "1"]), &format!(r#"lineWeight="{weight}" last="1""#));
        let ([grid, _], _) = painted(&r, &calibri_font_cache());
        let wide = grid.iter().find_map(|cmd| if let DrawCmd::SetLineWidth(wide) = cmd { Some(*wide) } else { None }).expect("a line");
        (wide, line(&r).dots.into_iter().map(|(color, _, radius)| (color, radius)).collect::<Vec<_>>())
    };
    let (series, last) = (SERIES.to_string(), LAST.to_string());
    assert_eq!(of("0.75"), (1.0, vec![(last.clone(), 2.0)]));
    assert_eq!(of("3"), (4.0, vec![(series.clone(), 2.0), (series.clone(), 2.0), (last.clone(), 3.5)]));
    for weight in ["NaN", "inf", "thick", ""] {
        assert_eq!(of(weight).0, 1.0, "{weight}");
    }
    assert_eq!((of("-1").0, of("1e300").0), (0.25, 100.0));
}

/// A line stays in its cell, whatever the ends of its scale.
#[test]
fn a_line_off_its_scale_is_cut_at_the_cell() {
    let r = first_row(&numbers(["0", "1e300"]), r#"maxAxisType="custom" manualMax="1e-300""#);
    let far = line(&r).pieces[0][1];
    assert_eq!(far.0, 54.0);
    assert!((-14_000.0..-10_000.0).contains(&far.1), "{far:?}");
    let ([grid, _], corner) = painted(&r, &calibri_font_cache());
    let clip = grid.windows(2).find_map(|cmds| match cmds {
        [DrawCmd::Rect { x, y, w, h }, DrawCmd::Clip] if *w < 61.0 => Some((x - corner.0, y - corner.1, *w, *h)),
        _ => None,
    });
    assert_eq!(clip, Some((62.0, 21.0, 60.0, 19.0)));
    // The least numbers that there are, whose halves are the same.
    assert_eq!(line(&first_row(&numbers(["0", "5e-324", "1"]), "")).pieces.len(), 2);
    assert_eq!(line(&first_row(&numbers(["0", "5e-324"]), "")).pieces.len(), 1);
}

const NOTHING: Option<(&str, &str)> = None;

#[test]
fn a_cell_that_holds_no_number() {
    let n = |number| Some(("n", number));
    let columns = |third: Option<(&str, &str)>, empty: &str| {
        let r = first_row(&[n("1"), n("2"), third, n("4")], &format!(r#"type="column" minAxisType="custom" manualMin="-4" {empty}"#));
        b2(&r).into_iter().map(|(_, (x, ..))| x).collect::<Vec<_>>()
    };
    let (three, four) = ([2.0, 15.0, 42.0], [2.0, 15.0, 29.0, 42.0]);
    let through = |third: Option<(&str, &str)>, empty: &str| through(&line(&first_row(&[n("1"), n("2"), third, n("5")], empty)));
    let at_0 = [(0.0, 10.4), (18.0, 7.8), (36.0, 13.0), (54.0, 0.0)];

    assert_eq!(through(NOTHING, ""), at_0, "an empty cell is a 0 if the file does not say more");
    assert_eq!(through(NOTHING, r#"displayEmptyCellsAs="zero""#), at_0);
    let (gap, span) = (r#"displayEmptyCellsAs="gap""#, r#"displayEmptyCellsAs="span""#);
    // The least number is another one now.
    assert_eq!(through(NOTHING, gap), [(0.0, 13.0), (18.0, 9.8)], "the last point has no other beside it");
    assert_eq!(through(NOTHING, span), [(0.0, 13.0), (18.0, 9.8), (54.0, 0.0)]);
    assert_eq!((columns(NOTHING, gap), columns(NOTHING, span)), (three.to_vec(), three.to_vec()));

    for (held, name) in [(Some(("str", "text")), "a text"), (Some(("str", "")), "an empty text"), (Some(("b", "1")), "a truth value")] {
        assert_eq!(through(held, gap), at_0, "{name} is a 0");
    }
    assert_eq!(through(Some(("e", "#N/A")), gap), [(0.0, 13.0), (18.0, 9.8), (54.0, 0.0)], "a line goes on across an error");
    assert_eq!(columns(Some(("e", "#N/A")), ""), three);
    assert_eq!(columns(n("3"), ""), four);
    assert_eq!(through(Some(("n", "<f>A1+B1</f>")), gap), [], "it is not known what a formula gives");
}

#[test]
fn one_formula_that_is_not_known_hides_all_that_share_its_scale() {
    let rows: [&[_]; 2] = [&numbers(["2", "4"]), &[Some(("n", "1")), Some(("n", "<f>1+1</f>"))]];
    let shows = |attributes: &str| {
        let group = group(&format!("{COLUMN} {attributes}"), &[("S1!A1:B1", "B2"), ("S1!A2:B2", "C2")]);
        b2(&workbook(&[sheet(&rows, &extensions(&group))])).len()
    };
    assert_eq!([shows(""), shows(r#"minAxisType="group""#), shows(r#"maxAxisType="group""#)], [2, 0, 0]);
}

/// Hidden rows and columns, those of a filter among them, are no part of a range unless the file
/// says so.
#[test]
fn hidden_cells() {
    let rows = r#"<sheetData><row r="1"><c r="A1"><v>1</v></c><c r="C1"><v>8</v></c><c r="D1"><v>2</v></c></row><row r="5" hidden="1"><c r="D5"><v>16</v></c></row><row r="6"><c r="D6"><v>4</v></c></row></sheetData>"#;
    let of = |attributes: &str, data: &str| {
        let more = extensions(&group(&format!(r#"type="column" minAxisType="custom" manualMin="0" displayEmptyCellsAs="gap" {attributes}"#), &[(data, "B2")]));
        b2(&workbook(&[format!(r#"<cols><col min="3" max="3" width="9" hidden="1" customWidth="1"/></cols>{rows}{more}"#)]))
            .into_iter().map(|(_, (x, _, w, h))| (x, w, h)).collect::<Vec<_>>()
    };
    assert_eq!(of("", "S1!A1:D1"), [(2.0, 14.0, 6.0), (38.0, 14.0, 13.0)], "three places");
    assert_eq!(of(r#"displayHidden="1""#, "S1!A1:D1"), [(2.0, 10.0, 2.0), (29.0, 10.0, 13.0), (42.0, 10.0, 3.0)]);
    assert_eq!(of("", "S1!D5:D6"), [(7.0, 41.0, 13.0)]);
    assert_eq!(of(r#"displayHidden="1""#, "S1!D5:D6").len(), 2);
}

/// Points are placed by the days that the group has a range for, whatever their order.
#[test]
fn points_can_have_days() {
    let n = |number| Some(("n", number));
    let rows: [&[_]; 2] = [&numbers(["1", "2", "3", "4"]), &[n("43831"), n("43834.9"), n("43832.5"), Some(("str", "soon"))]];
    let of = |attributes: &str, days: &str| {
        let days = format!("<xm:f>{days}</xm:f>");
        workbook(&[sheet(&rows, &extensions(&group_with(&format!(r#"dateAxis="1" {attributes}"#), &days, &[("S1!A1:D1", "B2")])))])
    };
    let by_day = [(0.0, 13.0), (18.0, 0.0), (54.0, 6.5)];
    assert_eq!(through(&line(&of("", "S1!A2:D2"))), by_day);
    assert_eq!(through(&line(&of(r#"rightToLeft="1""#, "S1!A2:D2"))), by_day.map(|(x, y)| (54.0 - x, y)));
    let marks = b2(&of(COLUMN, "S1!A2:D2"));
    assert_eq!(marks.iter().map(|(_, (x, _, w, _))| (*x, *w)).collect::<Vec<_>>(), [(2.0, 10.0), (15.0, 10.0), (42.0, 10.0)], "as wide as a day");
    assert_eq!(through(&line(&of("", ""))).len(), 4, "none are named");
    assert_eq!(through(&line(&of("", "#REF!"))).len(), 4);
    assert_eq!(line(&of("", "[1]S1!A2:D2")), Line::default());
    assert_eq!(line(&of("", "S1!A3:D3")), Line::default(), "no point has a day");
}

#[test]
fn from_right_to_left() {
    let r = first_row(&numbers(["1", "2", "4"]), r#"type="column" rightToLeft="1" first="1" minAxisType="custom" manualMin="0""#);
    let marks: Vec<_> = b2(&r).into_iter().map(|(color, (x, _, _, h))| (color, x, h)).collect();
    assert_eq!(marks, [(FIRST.to_string(), 38.0, 3.0), (SERIES.to_string(), 20.0, 6.0), (SERIES.to_string(), 2.0, 13.0)]);
}

/// A range is on any sheet, a hidden one too, and is written as in a formula.
#[test]
fn where_the_numbers_come_from() {
    let own = with_spark(&[&numbers(["1", "1", "1"])], COLUMN, "S2!$A$1:$C$1");
    let other = sheet(&[&numbers(["1", "3", "2"])], "");
    let of = |data: &str| heights(&workbook(&[own.replace("S2!$A$1:$C$1", data), other.clone()]), 13.0);
    assert_eq!(of("S2!$A$1:$C$1"), [1.0, 13.0, 6.0]);
    assert_eq!(of("'S2'!A1:C1"), [1.0, 13.0, 6.0]);
    assert_eq!(of("A1:C1"), [13.0; 3], "on the sheet itself");
    assert_eq!(of("S2!1:1"), [1.0, 13.0, 6.0], "a whole row ends with its last cell");
    assert_eq!(of("S2!B:B"), [13.0]);
    assert_eq!(of("S2!B1"), [13.0]);
    for none in ["", "S2!#REF!", "#REF!", "S3!A1:C1", "[1]S2!A1:C1", "OFFSET(S2!A1,0,0,1,3)", "Nobody", "A0:C1", "XFE1", "A1:A1048577"] {
        assert_eq!(of(none), [0.0; 0], "{none}");
    }

    let names = r#"<definedNames><definedName name="Numbers">S2!$A$1:$C$1</definedName><definedName name="Numbers" localSheetId="1">S2!$A$1</definedName><definedName name="Moved">OFFSET(S2!A1,0,0,1,3)</definedName></definedNames>"#;
    // The names stand after the sheets.
    let named = |data: &str| {
        let mut r = workbook(&[own.replace("S2!$A$1:$C$1", data), other.clone()]);
        r.book.after_sheets = names.as_bytes().into();
        heights(&r, 13.0)
    };
    assert_eq!(named("Numbers"), [1.0, 13.0, 6.0]);
    assert_eq!(named("S2!Numbers"), [13.0]);
    assert_eq!(named("Moved"), [0.0; 0]);
}

/// A sparkline without a range, as Excel leaves one whose cells were deleted.
#[test]
fn a_sparkline_without_a_range() {
    let more = r#"<x14:sparklineGroup><x14:colorSeries theme="4"/><x14:sparklines><x14:sparkline><xm:sqref>B2</xm:sqref></x14:sparkline></x14:sparklines></x14:sparklineGroup>"#;
    assert_eq!(line(&workbook(&[sheet(&[&numbers(["1", "2"])], &extensions(more))])), Line::default());
}

/// The file can write its elements with other prefixes or with none, and a colour as an element
/// with an end tag, and its texts in any way (XML 1.0 §4.1, §2.7). The first of two sparklines in a cell counts, and what lacks a cell or a group
/// is none.
#[test]
fn how_the_file_is_written() {
    let row: &[_] = &numbers(["1", "2"]);
    let plain = extensions(&group(COLUMN, &[("S1!A1:B1", "$B$2")]));
    let bare = plain.replace("x14:", "").replace("xm:", "");
    let open = plain.replace(&format!(r#"rgb="FF{}"/>"#, &SERIES[1..]), &format!(r#"rgb="FF{}"></x14:colorSeries>"#, &SERIES[1..]));
    assert_ne!(open, plain);
    let twice = extensions(&(group(COLUMN, &[("S1!A1:B1", "B2"), ("S1!A1", "B2")]) + &group("", &[("S1!A1:B1", "B2")])));
    let odd = extensions(&("<x14:sparkline><xm:f>S1!A1</xm:f><xm:sqref>B2</xm:sqref></x14:sparkline>".to_string() + &group(COLUMN, &[("S1!A1", ""), ("S1!A1", "XFE1"), ("S1!A1:B1", "B2")])));
    let beside_rules = r#"<conditionalFormatting sqref="A1"><cfRule type="colorScale" priority="1"><colorScale><cfvo type="min"/><cfvo type="max"/><color rgb="FFFFFFFF"/><color rgb="FF00FF00"/></colorScale></cfRule></conditionalFormatting>"#.to_string() + &plain;
    let escaped = plain.replace("S1!A1:B1", "&#83;1!<![CDATA[A1:B1]]>").replace("$B$2", "<![CDATA[$B]]>&#x24;2");
    assert_ne!(escaped, plain);
    for more in [&plain, &bare, &open, &twice, &odd, &beside_rules, &escaped] {
        let r = workbook(&[sheet(&[row], more)]);
        assert_eq!((heights(&r, 13.0), colors(&r)), (vec![1.0, 13.0], vec![SERIES.to_string(); 2]), "{more}");
    }
}

/// Excel writes no cell under a sparkline and does not count it in the size of the sheet.
#[test]
fn a_sheet_reaches_to_its_last_sparkline() {
    let r = workbook(&[sheet(&[&numbers(["1", "2"])], &extensions(&group(COLUMN, &[("S1!A1:B1", "E30")])))]);
    assert_eq!(r.indexes[0].effective_range(), (1, 1, 30, 5));
    let fc = calibri_font_cache();
    let page = &r.paginate_all(&fc)[0];
    assert_eq!((page.row_numbers.len(), page.col_rails.len()), (30, 6));
    for view in views(&r, &fc) {
        assert_eq!(columns(&view, (5, 30)).len(), 2);
    }

    let r = workbook(&["<sheetData/>".to_string() + &extensions(&group(COLUMN, &[("S2!A1:B1", "C4")])), sheet(&[&numbers(["1", "2"])], "")]);
    for view in views(&r, &fc) {
        assert_eq!(columns(&view, (3, 4)).len(), 2, "without a row");
    }
}

/// What the grid draws of sparklines in a window, by the boxes from the corner of the window.
fn in_window(r: &SmlRenderer, scroll: (f64, f64), size: (f64, f64)) -> Vec<(f64, f64, f64, f64)> {
    let grid = RecordingPainter::new();
    r.paint_grid_into(&grid, 0, scroll.0, scroll.1, size.0, size.1, 1.0, &calibri_font_cache(), &Default::default(), None, None, None).expect("grid");
    let cmds = grid.take();
    let mut color = "";
    let mut boxes = Vec::new();
    for cmd in &cmds {
        match cmd {
            DrawCmd::SetFillStyle(fill) => color = fill,
            DrawCmd::FillOnPixels { x0, y0, y1, width, .. } if color == SERIES => boxes.push((*x0, *y0, *width, y1 - y0)),
            _ => {}
        }
    }
    boxes
}

#[test]
fn a_merged_region_is_one_cell() {
    let more = r#"<mergeCells><mergeCell ref="B2:C4"/></mergeCells>"#.to_string();
    let of = |cell: &str| workbook(&[sheet(&[&numbers(["1"])], &(more.clone() + &extensions(&group(COLUMN, &[("S1!A1", cell)]))))]);
    let r = of("B2");
    let marks = |r: &SmlRenderer| {
        let [grid, paper] = views(r, &calibri_font_cache()).map(|view| view.marks.into_iter().filter(|(color, _)| color == SERIES).map(|(_, at)| at).collect::<Vec<_>>());
        assert_eq!(grid, paper);
        grid
    };
    // The room is 115 wide and 53 high, and the one column has three quarters of it.
    assert_eq!(marks(&r), [(61.0 + 4.0 + 14.0, 24.0, 86.0, 53.0)]);
    assert_eq!(marks(&of("C3")), [], "a cell under it is not seen");

    let whole = in_window(&r, (0.0, 0.0), (400.0, 200.0));
    let scrolled = in_window(&r, (0.0, 50.0), (400.0, 200.0));
    let moved: Vec<_> = whole.iter().map(|&(x, y, w, h)| (x, y - 50.0, w, h)).collect();
    assert_eq!((scrolled, whole.len()), (moved, 1), "its first row is above the window");
}

/// On paper the page with its first cell has it, in the part of the region that lies there.
#[test]
fn a_merged_region_over_two_pages() {
    let more = r#"<mergeCells><mergeCell ref="A50:A60"/></mergeCells>"#.to_string() + &extensions(&group(COLUMN, &[("S1!A1", "A50")]));
    let r = workbook(&[sheet(&[&numbers(["1"])], &more)]);
    let pages = r.paginate_all(&calibri_font_cache());
    let boxes: Vec<_> = pages.iter().map(|page| page.spark_boxes.iter().map(|(_, (_, y, _, h))| y + h == page.content_h).collect::<Vec<_>>()).collect();
    assert_eq!(boxes, [vec![true], vec![]]);
}

#[test]
fn frozen_rows_keep_their_sparklines() {
    let pane = r#"<sheetViews><sheetView workbookViewId="0"><pane ySplit="2" topLeftCell="A3" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews>"#;
    let rows = with_spark(&[&numbers(["1"])], COLUMN, "S1!A1").replace("</sheetData>", r#"<row r="400"><c r="A400"><v>1</v></c></row></sheetData>"#);
    let r = workbook(&[pane.to_string() + &rows]);
    let (still, scrolled) = (in_window(&r, (0.0, 0.0), (400.0, 200.0)), in_window(&r, (0.0, 300.0), (400.0, 200.0)));
    assert_eq!((&still, still.len()), (&scrolled, 1));
}

/// A hidden row and a hidden column have no room for one, and a low row only for a small one.
#[test]
fn small_cells() {
    let of = |row: &str| {
        let rows = format!(r#"<sheetData><row r="1"><c r="A1"><v>1</v></c></row><row r="2" {row}/></sheetData>"#);
        let r = workbook(&[rows + &extensions(&group(COLUMN, &[("S1!A1", "B2")]))]);
        in_window(&r, (0.0, 0.0), (400.0, 200.0)).into_iter().map(|(.., h)| h).collect::<Vec<_>>()
    };
    assert_eq!(of(r#"hidden="1""#), []);
    assert_eq!(of(r#"ht="2.25" customHeight="1""#), [], "3 pixels");
    assert_eq!(of(r#"ht="5.25" customHeight="1""#), [4.0], "7 pixels, one of them the gridline's");
    assert_eq!(of(r#"ht="75" customHeight="1""#), [93.0], "100 pixels");
}

/// A sheet reads the numbers once a page of it shows a sparkline, and all of them at once.
#[test]
fn numbers_are_read_when_they_are_seen() {
    let more = extensions(&group(COLUMN, &[("S1!A1", "B200")]));
    let r = workbook(&[sheet(&[&numbers(["1"])], &more), sheet(&[&numbers(["1"])], &more)]);
    let known = || r.indexes.iter().map(|index| index.sparks.is_drawn()).collect::<Vec<_>>();
    assert_eq!(known(), [false, false]);
    in_window(&r, (0.0, 0.0), (400.0, 200.0));
    assert_eq!(known(), [false, false], "none is in the window");
    in_window(&r, (0.0, 3900.0), (400.0, 200.0));
    assert_eq!(known(), [true, false]);
}

/// Of very many numbers the greatest and the least of each stretch are drawn, and the ends.
#[test]
fn a_long_range() {
    let rows: String = (1..=50_000).map(|row| format!(r#"<row r="{row}"><c r="A{row}"><v>{}</v></c></row>"#, if row == 31_000 { 9 } else { row % 2 })).collect();
    let r = workbook(&[format!("<sheetData>{rows}</sheetData>") + &extensions(&group(r#"high="1" first="1" last="1""#, &[("S1!A:A", "B2")]))]);
    // The numbers of its rows take more room on the grid than on the first page.
    let ([_, paper], corner) = painted(&r, &calibri_font_cache());
    let line = line_of(&paper, (corner.0 + 61.0 + ROOM.0, corner.1 + 20.0 + ROOM.1));
    // Two stretches to a pixel, and two numbers of each.
    assert!((210..220).contains(&line.pieces.len()), "{}", line.pieces.len());
    let dots: Vec<_> = line.dots.iter().map(|(color, at, _)| (color.as_str(), *at)).collect();
    assert_eq!(dots, [(FIRST, (0.0, 11.6)), (HIGH, (33.5, 0.0)), (LAST, (54.0, 13.0))]);
}

/// A view draws so many points, and leaves out the sparklines that have no room among them.
#[test]
fn a_view_with_too_many_points() {
    let rows: String = (1..=6000).map(|row| format!(r#"<row r="{row}"><c r="A{row}"><v>1</v></c></row>"#)).collect();
    let cells: Vec<_> = (1..=100).map(|row| format!("B{row}")).collect();
    let sparks: Vec<_> = cells.iter().map(|cell| ("S1!A1:A6000", &**cell)).collect();
    let wide = r#"<cols><col min="2" max="2" width="250" customWidth="1"/></cols>"#;
    let r = workbook(&[format!("{wide}<sheetData>{rows}</sheetData>") + &extensions(&group(COLUMN, &sparks))]);
    let of = |scroll: f64, height: f64| in_window(&r, (0.0, scroll), (2000.0, height)).len();
    assert_eq!(of(0.0, 110.0), 5 * 6000);
    assert_eq!(of(0.0, 2200.0), (1 << 19) / 6000 * 6000);
    assert_eq!(of(95.0 * 20.0, 200.0), 5 * 6000, "the last show when the others are out of sight");
}

/// Sheets that are made to take all of a program's time and memory.
#[test]
fn a_sheet_with_too_many() {
    let start = processor_seconds();
    let row = numbers(["1", "2"]);
    let group_of = |attributes: &str, sparks: &[(&str, String)]| group(attributes, &sparks.iter().map(|(data, cell)| (*data, &**cell)).collect::<Vec<_>>());
    let small = || ("S1!A1:B1", "B2".to_string());
    // On paper: the numbers of so many rows take more room on the grid than on the first page.
    let b2_of = |groups: &str| {
        let r = workbook(&[sheet(&[&row], &extensions(groups))]);
        columns(&views(&r, &calibri_font_cache())[1], (2, 2)).len()
    };

    let sparks: Vec<_> = (0..100_000).map(|n| ("S1!A1:B1", format!("{}{}", ["B", "C", "D"][n % 3], n / 3 + 2))).collect();
    assert_eq!(b2_of(&group_of(COLUMN, &sparks)), 2);
    let large = |count: usize| (0..count).map(|n| ("S1!A1:XFD1048576", format!("C{}", n + 2))).chain([small()]).collect::<Vec<_>>();
    assert_eq!(b2_of(&group_of(COLUMN, &large(33_000))), 0, "past the last that is read");
    assert_eq!(b2_of(&group_of(COLUMN, &large(10_000))), 2, "the others have no room and this one has");
    let last = group_of(COLUMN, &[small()]);
    assert_eq!(b2_of(&(format!("<x14:sparklineGroup {COLUMN}/>").repeat(50_000) + &last)), 2);
    let groups: String = (0..10_000).map(|n| group_with(r#"dateAxis="1""#, "<xm:f>S1!A:B</xm:f>", &[("S1!A:B", &format!("C{}", n + 2))])).collect();
    assert_eq!(b2_of(&(groups + &last)), 2);

    // Each looks for a name among a hundred thousand.
    let sparks: Vec<_> = [small()].into_iter().chain((0..10_000).map(|n| ("Nobody", format!("C{}", n + 2)))).collect();
    let mut r = workbook(&[sheet(&[&row], &extensions(&group_of(COLUMN, &sparks)))]);
    let names: String = (0..20_000).map(|n| format!(r#"<definedName name="Name{n}">S1!$A$1</definedName>"#)).collect();
    r.book.after_sheets = format!("<definedNames>{names}</definedNames>").into_bytes().into();
    assert_eq!(columns(&views(&r, &calibri_font_cache())[1], (2, 2)).len(), 2);
    let took = processor_seconds() - start;
    assert!(took < 30.0, "{took} s");
}
