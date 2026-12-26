//! Data bars (§18.3.1.28) of both parts of the file: how long they are and where they begin,
//! their colours, and how they get on with the other rules, with the text and with the shape of
//! a cell.

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::engine::paint::on_pixels;
use crate::engine::transform::Mat;
use crate::sml::select::CellRange;
use crate::sml::SmlRenderer;
use crate::SearchOpts;

use super::calibri_font_cache;
use super::look_tests::{drawn, painted, views};
use super::rule_tests::{newer_rules, rule, text, GREEN, RED};
use super::scale_tests::{numbers, sheet, workbook};

/// Columns in which a bar has 100 pixels.
const WIDE: f64 = 103.0;
pub(super) const COLS: &str = r#"<cols><col min="1" max="30" width="14.7109375" customWidth="1"/></cols>"#;
const HIGH: f64 = 20.0;

const BLUE: &str = "#638EC6";

/// The points of a bar in the main part.
fn points(points: [(&str, &str); 2]) -> String {
    points.map(|(kind, value)| format!(r#"<cfvo type="{kind}" val="{value}"/>"#)).concat()
}

/// Those in the newer part, which has the value of a point inside it.
fn newer_points(points: [(&str, &str); 2]) -> String {
    points.map(|(kind, value)| if value.is_empty() { format!(r#"<x14:cfvo type="{kind}"/>"#) } else { format!(r#"<x14:cfvo type="{kind}"><xm:f>{value}</xm:f></x14:cfvo>"#) }).concat()
}

const ENDS: [(&str, &str); 2] = [("min", "0"), ("max", "0")];
const AUTO: [(&str, &str); 2] = [("autoMin", ""), ("autoMax", "")];

/// A block of the main part with one blue bar, `more` in its rule after it.
pub(super) fn older(sqref: &str, priority: i32, attributes: &str, ends: [(&str, &str); 2], more: &str) -> String {
    format!(
        r#"<conditionalFormatting sqref="{sqref}"><cfRule type="dataBar" priority="{priority}"><dataBar {attributes}>{}<color rgb="FF{}"/></dataBar>{more}</cfRule></conditionalFormatting>"#,
        points(ends),
        &BLUE[1..]
    )
}

/// The link of a bar of the main part to the newer one.
fn link(id: &str) -> String {
    format!(r#"<extLst><ext><x14:id>{id}</x14:id></ext></extLst>"#)
}

/// A bar for the newer part, with colours by the names of their elements.
fn newer(attributes: &str, ends: [(&str, &str); 2], colors: &[(&str, &str)]) -> String {
    let colors: String = colors.iter().map(|(name, color)| format!(r#"<x14:{name} rgb="FF{}"/>"#, &color[1..])).collect();
    format!("<x14:dataBar {attributes}>{}{colors}</x14:dataBar>", newer_points(ends))
}

/// A rule around it.
fn with(attributes: &str, bar: &str) -> String {
    format!(r#"<x14:cfRule type="dataBar" {attributes}>{bar}</x14:cfRule>"#)
}

/// A sheet with one row that has bars of the newer part alone.
fn alone(contents: &[Option<(&str, &str)>], attributes: &str, ends: [(&str, &str); 2], colors: &[(&str, &str)]) -> Vec<String> {
    let mut all = vec![("fillColor", BLUE)];
    all.extend(colors);
    row(contents, &newer_rules(&[("A1:K1", &with(r#"priority="1""#, &newer(attributes, ends, &all)))]))
}

/// The bars that some commands draw, by the row and the column of their cells: from where to
/// where they go in percent of their room, their colour with a `~` if it fades, and the colours
/// of the border and of the axis with its place. A cell can have an axis alone.
fn bars(cmds: &[DrawCmd], corner: (f64, f64)) -> Vec<((u32, u32), String)> {
    let mut found: Vec<((u32, u32), String)> = Vec::new();
    let (mut fill, mut stroke, mut fades) = (String::new(), String::new(), false);
    let place = |x: f64, y: f64| {
        let (x, y) = (x - corner.0, y - corner.1);
        let (col, row) = ((x / WIDE).floor(), (y / HIGH).floor());
        ((row as u32 + 1, col as u32 + 1), (x - col * WIDE - 2.0).round())
    };
    for cmd in cmds {
        match cmd {
            DrawCmd::SetFillStyle(color) => (fill, fades) = (color.clone(), false),
            DrawCmd::SetStrokeStyle(color) => stroke = color.clone(),
            DrawCmd::SetLinearGradient { x0, x1, stops, .. } => {
                let start = if x0 < x1 { "" } else { "<" };
                (fill, fades) = (format!("{start}{}", stops[0].1), true);
            }
            DrawCmd::FillOnPixels { x0, y0, x1, y1, width: 0.0, ends: 0.0 } if y1 - y0 == HIGH - 4.0 => {
                let (cell, from) = place(*x0, *y0);
                found.push((cell, format!("{from}-{}{}{fill}", place(*x1, *y0).1, if fades { " ~" } else { " " })));
            }
            // The left line of a frame.
            DrawCmd::FillOnPixels { x0, y0, x1, y1, width: 1.0, ends: 1.0 } if x0 == x1 && y1 - y0 == HIGH - 5.0 => {
                let cell = place(*x0, *y0).0;
                let bar = found.iter_mut().rfind(|(at, _)| *at == cell).expect("a frame is around a bar");
                if !bar.1.contains('[') {
                    bar.1 += &format!(" [{fill}]");
                }
            }
            DrawCmd::DashOnPixels { x0, y0, .. } => {
                let (cell, at) = place(*x0, *y0);
                let axis = format!("|{at} {stroke}");
                match found.iter_mut().rfind(|(other, _)| *other == cell) {
                    Some(bar) => bar.1 += &format!(" {axis}"),
                    None => found.push((cell, axis)),
                }
            }
            _ => {}
        }
    }
    found.sort();
    found
}

/// The bars of the first sheet by row and column, the same on the grid and on paper.
#[track_caller]
pub(super) fn all(r: &SmlRenderer) -> Vec<((u32, u32), String)> {
    let (views, corner) = painted(r, &calibri_font_cache());
    let [grid, paper] = views.map(|cmds| bars(&cmds, corner));
    assert_eq!(grid, paper);
    grid
}

fn wide(rows: &[&[Option<(&str, &str)>]], more: &str) -> SmlRenderer {
    workbook(&[format!("{COLS}{}", sheet(rows, more))])
}

/// The bars in the first row with `contents`, and what stands for none.
#[track_caller]
fn row(contents: &[Option<(&str, &str)>], more: &str) -> Vec<String> {
    let mut found = vec![String::new(); contents.len()];
    for ((_, col), bar) in all(&wide(&[contents], more)) {
        found[col as usize - 1] = bar;
    }
    found
}

/// Without the colours: where the bars go.
fn places(bars: Vec<String>) -> Vec<String> {
    bars.iter().map(|bar| bar.split(' ').next().unwrap_or("").to_string()).collect()
}

/// Without what is said of their axis.
fn without_axis(bars: Vec<String>) -> Vec<String> {
    bars.iter().map(|bar| bar.split(" |").next().unwrap_or("").to_string()).collect()
}

/// "minLength + (cell value - minimum value in the range) / (maximum value in the range -
/// minimum value in the range) * (maxLength - minLength)", by default from 10 to 90 percent.
/// Numbers past a point have the bar of one at it.
#[test]
fn a_bar_is_as_long_as_its_number_is_far_between_the_points() {
    let contents = numbers(["0", "25", "50", "100", "-30", "400"]);
    let hundred = [("num", "0"), ("num", "100")];
    let look = |attributes: &str, ends| places(row(&contents, &older("A1:F1", 1, attributes, ends, "")));
    assert_eq!(look("", hundred), ["0-10", "0-30", "0-50", "0-90", "0-10", "0-90"]);
    assert_eq!(look(r#"minLength="0" maxLength="100""#, hundred), ["", "0-25", "0-50", "0-100", "", "0-100"]);
    assert_eq!(look(r#"minLength="20" maxLength="80""#, hundred), ["0-20", "0-35", "0-50", "0-80", "0-20", "0-80"]);
    // The same in the newer part, for numbers of one sign.
    assert_eq!(places(alone(&contents[..4], "", hundred, &[])), ["0-10", "0-30", "0-50", "0-90"]);
    // The other points, and in the wrong order.
    assert_eq!(look("", [("num", "100"), ("num", "0")]), look("", hundred));
    assert_eq!(look("", [("formula", "$A$1"), ("num", "$D$1")]), look("", hundred));
    assert_eq!(look("", [("num", "MIN($A$1:$C$1)"), ("formula", "SUM($B$1:$C$1,$B$1)")]), look("", hundred));
    assert_eq!(look("", [("num", "50"), ("percent", "30")]), ["0-10", "0-10", "0-10", "0-90", "0-10", "0-90"], "99 is at 30 percent");
    assert_eq!(look("", [("percentile", "20"), ("percentile", "80")]), ["0-10", "0-30", "0-50", "0-90", "0-10", "0-90"]);
    // Lengths past the whole width are as long as that.
    assert_eq!(look(r#"minLength="50" maxLength="4000000000""#, hundred)[3], "0-100");
}

/// 0 counts with the numbers where Excel chooses the points itself.
#[test]
fn points_that_excel_chooses_go_as_far_as_0() {
    let look = |contents: [&str; 3], ends| places(alone(&numbers(contents), r#"minLength="0" maxLength="100""#, ends, &[]));
    assert_eq!(look(["50", "75", "100"], AUTO), ["0-50", "0-75", "0-100"]);
    assert_eq!(look(["50", "75", "100"], ENDS), ["", "0-50", "0-100"]);
    assert_eq!(look(["-50", "-75", "-100"], AUTO), ["50-100", "25-100", "0-100"]);
    assert_eq!(look(["-50", "0", "150"], AUTO), ["0-25", "|25", "25-100"]);
}

/// The newer part has an axis at 0, from which the bars go both ways, each side as far as the
/// numbers of its sign do.
#[test]
fn bars_of_both_signs_go_from_an_axis() {
    let whole = r#"minLength="0" maxLength="100" gradient="0" "#;
    let look = |contents: &[&str], more: &str| {
        let contents: Vec<_> = contents.iter().map(|number| Some(("n", *number))).collect();
        alone(&contents, &format!("{whole}{more}"), AUTO, &[("negativeFillColor", RED), ("axisColor", GREEN)])
    };
    let axis = |at: u32| format!("|{at} {GREEN}");
    assert_eq!(look(&["-25", "0", "75", "-10", "30"], ""), [format!("0-25 {RED} {}", axis(25)), axis(25), format!("25-100 {BLUE} {}", axis(25)), format!("15-25 {RED} {}", axis(25)), format!("25-55 {BLUE} {}", axis(25))]);
    // In the middle each side has half of the cell for itself, whatever the numbers.
    assert_eq!(look(&["-25", "0", "75", "-10"], r#"axisPosition="middle""#), [format!("0-50 {RED} {}", axis(50)), axis(50), format!("50-100 {BLUE} {}", axis(50)), format!("30-50 {RED} {}", axis(50))]);
    assert_eq!(look(&["25", "75"], r#"axisPosition="middle""#), [format!("50-67 {BLUE} {}", axis(50)), format!("50-100 {BLUE} {}", axis(50))]);
    // Without one all begin at the side, and the least number is the shortest.
    assert_eq!(look(&["-25", "0", "75"], r#"axisPosition="none""#), [String::new(), format!("0-25 {BLUE}"), format!("0-100 {BLUE}")]);
    // One that is at a side of the cell does not show, and nothing does where all are 0.
    assert_eq!(look(&["-25", "-100"], ""), [format!("75-100 {RED}"), format!("0-100 {RED}")]);
    assert_eq!(look(&["25", "100"], ""), [format!("0-25 {BLUE}"), format!("0-100 {BLUE}")]);
    assert_eq!(look(&["0", "0"], ""), ["", ""]);
    // The lengths are parts of the side: by default from a tenth of it to nine.
    let default = |contents| places(alone(&numbers(contents), "", AUTO, &[]));
    assert_eq!(default(["-100", "0", "100"]), ["5-50", "50-55", "50-95"]);
}

/// A scale gives numbers that are all equal its last colour in Excel, so a bar is as long as it
/// can be.
#[test]
fn numbers_that_are_all_equal_have_the_longest_bar() {
    let sevens = numbers(["7", "7"]);
    assert_eq!(places(row(&sevens, &older("A1:B1", 1, "", ENDS, ""))), ["0-90", "0-90"]);
    assert_eq!(places(alone(&sevens, "", ENDS, &[])), ["0-90", "0-90"]);
    assert_eq!(places(alone(&numbers(["-7", "-7"]), "", ENDS, &[])), ["10-100", "10-100"]);
    let far = places(row(&numbers(["-1.7e308", "0", "1.7e308"]), &older("A1:C1", 1, "", ENDS, "")));
    assert_eq!(far, ["0-10", "0-50", "0-90"], "so far apart that no number says how far");
}

/// The main part has one colour, which fades. The newer one says if it does, and can name a
/// border and other colours for the numbers below 0.
#[test]
fn a_bar_has_the_colours_that_the_file_gives_it() {
    let both = numbers(["-50", "50"]);
    assert_eq!(row(&both, &older("A1:B1", 1, "", ENDS, "")), [format!("0-10 ~{BLUE}"), format!("0-90 ~{BLUE}")]);
    let look = |attributes: &str, colors: &[(&str, &str)]| {
        let attributes = format!(r#"minLength="0" maxLength="100" {attributes}"#);
        without_axis(alone(&both, &attributes, AUTO, colors))
    };
    let (red, green) = (("negativeFillColor", RED), ("borderColor", GREEN));
    let grey = ("negativeBorderColor", "#808080");
    assert_eq!(look("", &[red]), [format!("0-50 ~<{RED}"), format!("50-100 ~{BLUE}")]);
    assert_eq!(look(r#"gradient="0""#, &[red]), [format!("0-50 {RED}"), format!("50-100 {BLUE}")]);
    assert_eq!(look(r#"gradient="0""#, &[]), [format!("0-50 {BLUE}"), format!("50-100 {BLUE}")]);
    assert_eq!(look(r#"gradient="0" negativeBarColorSameAsPositive="1""#, &[red]), [format!("0-50 {BLUE}"), format!("50-100 {BLUE}")]);
    // A border is there if the file says so, and one colour is for all until it says otherwise.
    assert_eq!(look(r#"gradient="0""#, &[green, grey]), [format!("0-50 {BLUE}"), format!("50-100 {BLUE}")]);
    assert_eq!(look(r#"gradient="0" border="1""#, &[green, grey]), [format!("0-50 {BLUE} [{GREEN}]"), format!("50-100 {BLUE} [{GREEN}]")]);
    let other = r#"gradient="0" border="1" negativeBarBorderColorSameAsPositive="0""#;
    assert_eq!(look(other, &[green, grey]), [format!("0-50 {BLUE} [#808080]"), format!("50-100 {BLUE} [{GREEN}]")]);
    assert_eq!(look(other, &[]), [format!("0-50 {BLUE} [{BLUE}]"), format!("50-100 {BLUE} [{BLUE}]")]);
    // An axis without a colour is black.
    assert_eq!(alone(&both, "", AUTO, &[])[0].split('|').nth(1), Some("50 #000000"));
}

/// A bar begins at the side that the file says, or at the one where the columns of its sheet do.
#[test]
fn a_bar_can_begin_at_the_right() {
    let contents = numbers(["-25", "75"]);
    let whole = r#"minLength="0" maxLength="100" gradient="0""#;
    let look = |view: &str, direction: &str| {
        let bar = with(r#"priority="1""#, &newer(&format!("{whole} {direction}"), AUTO, &[("fillColor", BLUE)]));
        let r = workbook(&[format!("{view}{COLS}{}", sheet(&[&contents], &newer_rules(&[("A1:B1", &bar)])))]);
        places(all(&r).into_iter().map(|(_, bar)| bar).collect())
    };
    let turned = r#"<sheetViews><sheetView rightToLeft="1" workbookViewId="0"/><sheetView workbookViewId="1"/></sheetViews>"#;
    let (left, right) = (["0-25", "25-100"], ["75-100", "0-75"]);
    for view in ["", r#"<sheetViews><sheetView workbookViewId="0"/><sheetView rightToLeft="1" workbookViewId="1"/></sheetViews>"#] {
        assert_eq!(look(view, ""), left);
        assert_eq!(look(view, r#"direction="context""#), left);
        assert_eq!(look(view, r#"direction="rightToLeft""#), right);
    }
    assert_eq!(look(turned, ""), right);
    assert_eq!(look(turned, r#"direction="leftToRight""#), left);
    // So it does in the main part, and the light end is where the bar ends.
    let r = workbook(&[format!("{turned}{COLS}{}", sheet(&[&contents], &older("A1:B1", 1, "", ENDS, "")))]);
    assert_eq!(all(&r)[1].1, format!("10-100 ~<{BLUE}"));
}

/// What the newer part says of a bar takes the place of what the main part does, and the colour
/// that it leaves out is that of the main part. The priority stays.
#[test]
fn a_newer_bar_takes_the_place_of_the_one_with_its_id() {
    let contents = numbers(["0", "50", "100"]);
    let whole = r#"minLength="0" maxLength="100" gradient="0""#;
    let look = |main: &str, blocks: &[(&str, &str)]| row(&contents, &format!("{main}{}", newer_rules(blocks)));
    let main = older("A1:C1", 1, "", ENDS, &link("{A}"));
    let plain = row(&contents, &main);
    assert_eq!(plain, [format!("0-10 ~{BLUE}"), format!("0-50 ~{BLUE}"), format!("0-90 ~{BLUE}")]);
    let bar = |id: &str, colors: &[(&str, &str)]| with(&format!(r#"id="{id}""#), &newer(whole, ENDS, colors));
    let changed = [String::new(), format!("0-50 {BLUE}"), format!("0-100 {BLUE}")];
    assert_eq!(look(&main, &[("A1:C1", &bar("{A}", &[]))]), changed);
    // Its own cells and colour count, also where the main part has others.
    assert_eq!(look(&main, &[("B1:C1", &bar("{A}", &[("fillColor", RED)]))]), ["", "", &format!("0-100 {RED}")]);
    // With its place among the others.
    let (stronger, weaker) = (older("A1:C1", 0, r#"maxLength="50""#, ENDS, ""), older("A1:C1", 2, r#"maxLength="50""#, ENDS, ""));
    assert_eq!(look(&(weaker + &main), &[("A1:C1", &bar("{A}", &[]))]), changed);
    assert_eq!(places(look(&(stronger + &main), &[("A1:C1", &bar("{A}", &[]))])), ["0-10", "0-30", "0-50"]);
    // The first of two with one id. The other stands alone, without a priority the weakest.
    let red = [("fillColor", RED)];
    assert_eq!(look(&main, &[("A1:C1", &bar("{A}", &[])), ("A1:C1", &bar("{A}", &red))]), changed);
    // Of two in the main part with one id the last one is meant.
    let twice = older("A1:A1", 1, "", [("num", "0"), ("num", "1")], &link("{A}")) + &older("B1:C1", 2, "", ENDS, &link("{A}"));
    assert_eq!(look(&twice, &[("B1:C1", &bar("{A}", &red))]), [format!("0-10 ~{BLUE}"), String::new(), format!("0-100 {RED}")]);
}

/// A newer bar whose id leads nowhere, or that has none, is one of its own if it has a colour.
#[test]
fn a_newer_bar_can_stand_alone() {
    let contents = numbers(["50", "100"]);
    let whole = r#"minLength="0" maxLength="100" gradient="0""#;
    let look = |main: &str, attributes: &str, colors: &[(&str, &str)]| {
        row(&contents, &format!("{main}{}", newer_rules(&[("A1:B1", &with(attributes, &newer(whole, AUTO, colors)))])))
    };
    let red = [("fillColor", RED)];
    let own = [format!("0-50 {RED}"), format!("0-100 {RED}")];
    for attributes in ["", r#"priority="4""#, r#"id="{B}""#, r#"id="{B}" priority="4""#] {
        assert_eq!(look("", attributes, &red), own, "{attributes}");
        assert_eq!(look("", attributes, &[]), ["", ""], "no colour: {attributes}");
        // One in the main part with another id stays as it is, and is stronger.
        let main = older("A1:B1", 3, "", ENDS, &link("{A}"));
        assert_eq!(look(&main, attributes, &red), row(&contents, &main), "{attributes}");
    }
    // Ids that stand where none belongs, in the newer part and in the main one.
    let bar = with(r#"id="{A}" priority="4""#, &(newer(whole, AUTO, &red) + "<x14:id>{A}</x14:id>"));
    let main = older("A1:B1", 3, "", ENDS, &link("{A}"));
    let three = newer_rules(&[("A1:B1", &bar), ("A1:B1", &bar), ("A1:B1", &bar)]);
    assert_eq!(row(&contents, &(main.clone() + &three)), own);
    let twice = main.replace("priority", r#"id="{A}" priority"#);
    assert_eq!(row(&contents, &(main.clone() + &twice.replace(&BLUE[1..], "FF0000"))), row(&contents, &main));
    // A rule that is no bar has no id to add to.
    let other = rule("A1:B1", r#"type="cellIs" operator="equal" dxfId="0" priority="1" id="{A}""#, &["0"]);
    assert_eq!(look(&other, r#"id="{A}""#, &red), own);
}

/// A newer bar without the values of its points has those of the main part, and one that lacks
/// a point changes nothing.
#[test]
fn a_newer_bar_that_is_not_whole_leaves_the_main_part_its_say() {
    let contents = numbers(["0", "50", "100"]);
    let main = older("A1:C1", 1, "", [("num", "0"), ("num", "50")], &link("{A}"));
    let look = |inside: &str| row(&contents, &format!("{main}{}", newer_rules(&[("A1:C1", &with(r#"id="{A}""#, &format!(r#"<x14:dataBar gradient="0">{inside}</x14:dataBar>"#)))])));
    let without = r#"<x14:cfvo type="num" value="0"/><x14:cfvo type="num" value="50"/><x14:axisColor rgb="FF000000"/>"#;
    assert_eq!(look(without), [format!("0-10 {BLUE}"), format!("0-90 {BLUE}"), format!("0-90 {BLUE}")]);
    assert_eq!(look(r#"<x14:cfvo type="min"/>"#), row(&contents, &main));
}

/// A bar is no fill: that of the cell and of weaker rules shows behind it, and it takes no part
/// of a look. Of two bars the stronger shows, where it says something.
#[test]
fn a_bar_counts_with_the_other_rules() {
    let is = |priority: i32, more: &str| rule("A1:C1", &format!(r#"type="cellIs" operator="greaterThan" dxfId="1" priority="{priority}" {more}"#), &["1"]);
    let contents = [Some(("n", "0")), Some(("n", "5")), text("z")];
    let whole = r#"minLength="50" maxLength="100""#;
    let bar = |priority: i32| older("A1:C1", priority, whole, ENDS, "");
    let look = |blocks: &str| {
        let r = wide(&[&contents], blocks);
        let page = r.paginate_all(&calibri_font_cache()).swap_remove(0);
        let grounds: Vec<_> = page.cells.iter().map(|cell| cell.look.fill.is_some()).collect();
        let shown: Vec<_> = all(&r).into_iter().map(|((_, col), bar)| format!("{col}: {}", bar.split(' ').next().unwrap())).collect();
        (grounds, shown)
    };
    let both = ["1: 0-50", "2: 0-100"].map(String::from).to_vec();
    assert_eq!(look(&(bar(1) + &is(2, ""))), (vec![false, true, true], both.clone()));
    assert_eq!(look(&(bar(3) + &is(2, ""))), (vec![false, true, true], both.clone()));
    // A stronger rule that is met and says to stop holds it back.
    assert_eq!(look(&(bar(3) + &is(2, r#"stopIfTrue="1""#))), (vec![false, true, true], both[..1].to_vec()));
    // It cannot stop any itself.
    assert_eq!(look(&(bar(1).replace("priority", r#"stopIfTrue="1" priority"#) + &is(2, ""))), (vec![false, true, true], both.clone()));
    // A scale behind it.
    let scale = |priority: i32| format!(r#"<conditionalFormatting sqref="A1:C1"><cfRule type="colorScale" priority="{priority}"><colorScale><cfvo type="min"/><cfvo type="max"/><color rgb="FFFF0000"/><color rgb="FF00FF00"/></colorScale></cfRule></conditionalFormatting>"#);
    for (first, second) in [(1, 2), (2, 1)] {
        assert_eq!(look(&(bar(first) + &scale(second))), (vec![true, true, false], both.clone()));
    }
    // Two bars.
    let short = older("A1:A1", 1, r#"minLength="20" maxLength="20""#, ENDS, "");
    assert_eq!(look(&(bar(2) + &short)).1, ["1: 0-20", "2: 0-100"]);
}

/// Only numbers have a bar. One whose points are not known draws nothing, and nor does a weaker
/// one in its place, while an error at a point says nothing.
#[test]
fn a_bar_that_cannot_be_worked_out_shows_nothing() {
    let contents = [Some(("n", "0")), Some(("n", "100")), text("50"), Some(("b", "1")), Some(("e", "#DIV/0!")), None];
    let weaker = older("A1:F1", 2, "", ENDS, "");
    let blank = [""; 4];
    assert_eq!(places(row(&contents, &weaker)), [&["0-10", "0-90"][..], &blank].concat());
    let hidden = r#"showValue="0""#;
    let look = |point: (&str, &str)| {
        let r = wide(&[&contents], &(older("A1:F1", 1, hidden, [("min", "0"), point], "") + &weaker));
        let texts = views(&r, &calibri_font_cache()).map(|view| view.texts.len());
        (all(&r).len(), texts)
    };
    for unknown in [("num", "Total"), ("formula", "COUNT($A$1:$B$1)"), ("formula", "SUM($A:$B)"), ("percent", "101"), ("num", "")] {
        assert_eq!(look(unknown), (0, [5, 5]), "no bar, and the numbers show: {unknown:?}");
    }
    assert_eq!(look(("formula", "1/0")), (2, [5, 5]), "the weaker one");
    assert_eq!(look(("max", "0")), (2, [3, 3]), "the bar without its numbers");
    // One that lacks a point or its colour is none.
    let plain = row(&contents, &weaker);
    let whole = newer(r#"maxLength="50""#, ENDS, &[("fillColor", BLUE)]);
    for part in [r#"<x14:cfvo type="max"><xm:f>0</xm:f></x14:cfvo>"#, r#"<x14:fillColor rgb="FF638EC6"/>"#] {
        assert!(whole.contains(part));
        let broken = newer_rules(&[("A1:F1", &with(r#"priority="1""#, &whole.replace(part, "")))]);
        assert_eq!(row(&contents, &format!("{weaker}{broken}")), plain, "without {part}");
    }
}

/// A number that its bar hides is there all the same: for the other rules, for a search, for a
/// copy, for the formula bar, and for the text beside it, which stops at it.
#[test]
fn a_hidden_number_is_still_there() {
    let long = "a text that is far too long for its cell";
    let contents = [text(long), Some(("n", "5")), Some(("n", "7"))];
    let hidden = older("B1:C1", 1, r#"showValue="0""#, ENDS, "");
    let fc = calibri_font_cache();
    let open = |more: &str| wide(&[&contents], more);
    let (plain, bare) = (open(""), open(&hidden));
    let texts = |r: &SmlRenderer| views(r, &fc).map(|view| view.texts.iter().map(|text| text.text.clone()).collect::<Vec<_>>());
    assert_eq!(texts(&bare), [vec![long.to_string()], vec![long.to_string()]]);
    assert_eq!(texts(&plain)[0], [long, "5", "7"]);
    let clip = |r: &SmlRenderer| {
        let (views, _) = painted(r, &fc);
        views.map(|cmds| cmds.iter().filter(|cmd| matches!(cmd, DrawCmd::Rect { .. })).map(|cmd| format!("{cmd:?}")).collect::<Vec<_>>())
    };
    let [grid, paper] = clip(&bare);
    for (bare, plain) in [grid, paper].iter().zip(clip(&plain)) {
        assert!(bare.iter().all(|clip| plain.contains(clip)), "{bare:?} of {plain:?}");
    }
    let bar = |r: &SmlRenderer| r.grid_cell_at(0, WIDE + 60.0, 30.0, 0.0, 0.0, &fc);
    assert_eq!(bar(&bare).expect("a cell"), ("B1".into(), "5".into(), "5".into()));
    let copied = bare.extract_cell_range(0, CellRange::new(1, 1, 1, 3), &fc).expect("a range");
    assert_eq!(copied.rows[0].iter().map(|cell| &*cell.display).collect::<Vec<_>>(), [long, "5", "7"]);
    let any_case = SearchOpts { case_sensitive: false, whole_word: false, workbook: false };
    assert_eq!([&bare, &plain].map(|r| r.search_sheet(0, "5", any_case, &fc).len()), [1, 1]);
    // Either part can hide it, as Excel leaves out of the newer one what the main one says.
    let main = older("B1:C1", 1, r#"showValue="0""#, ENDS, &link("{A}"));
    let bar = |attributes: &str| newer_rules(&[("B1:C1", &with(r#"id="{A}""#, &newer(attributes, ENDS, &[])))]);
    assert_eq!(texts(&open(&(main + &bar("")))), texts(&bare));
    assert_eq!(texts(&open(&(older("B1:C1", 1, "", ENDS, &link("{A}")) + &bar(r#"showValue="0""#)))), texts(&bare));
}

/// The box of every bar of the first sheet, from the corner of the first cell.
fn boxes(r: &SmlRenderer) -> [Vec<(f64, f64, f64, f64)>; 2] {
    let (views, corner) = painted(r, &calibri_font_cache());
    views.map(|cmds| drawn(cmds, corner).marks.into_iter().filter(|(color, _)| color == BLUE).map(|(_, mark)| mark).collect())
}

/// A bar lies in the whole of a merged region, a tall row and a wide column, a pixel from its
/// edges and from the gridlines at its left and its top. It takes no more than a cell has.
#[test]
fn a_bar_fills_the_shape_of_its_cell() {
    let whole = with(r#"priority="1""#, &newer(r#"minLength="100" maxLength="100" gradient="0""#, AUTO, &[("fillColor", BLUE)]));
    let of = |cols: &str, rows: &str, more: &str| {
        let r = workbook(&[format!("<cols>{cols}</cols><sheetData>{rows}</sheetData>{more}{}", newer_rules(&[("A1:D9", &whole)]))]);
        let [grid, paper] = boxes(&r);
        assert_eq!(grid, paper);
        grid
    };
    let thin = r#"<col min="2" max="2" width="0.43" customWidth="1"/><col min="3" max="3" width="0" hidden="1" customWidth="1"/>"#;
    let row = |n: u32, attributes: &str| format!(r#"<row r="{n}" {attributes}><c r="A{n}"><v>5</v></c><c r="B{n}"><v>5</v></c><c r="C{n}"><v>5</v></c></row>"#);
    // The second column is 3 pixels wide, which leaves nothing of it, and the third is hidden.
    let rows = row(1, "") + &row(2, r#"ht="60" customHeight="1""#) + &row(3, r#"hidden="1""#) + &row(4, r#"ht="2.25" customHeight="1""#) + &row(5, "");
    assert_eq!(of(thin, &rows, ""), [(2.0, 2.0, 58.0, 16.0), (2.0, 22.0, 58.0, 76.0), (2.0, 105.0, 58.0, 16.0)]);
    let merged = of(r#"<col min="9" max="9" width="9"/>"#, &(row(1, "") + &row(2, "")), r#"<mergeCells><mergeCell ref="A1:B2"/></mergeCells>"#);
    assert_eq!(merged, [(2.0, 2.0, 119.0, 36.0), (124.0, 2.0, 58.0, 16.0), (124.0, 22.0, 58.0, 16.0)]);
}

/// On paper a merged region that goes on over the edge of a page has its bar where its text is,
/// on the page with the first cell alone.
#[test]
fn a_region_over_two_pages_has_one_bar() {
    let r = workbook(&[format!(
        r#"<sheetData><row r="1"><c r="A1"><v>5</v></c></row><row r="80"><c r="B80"><v>5</v></c></row></sheetData><mergeCells><mergeCell ref="A1:A80"/></mergeCells>{}"#,
        older("A1:B80", 1, "", ENDS, "")
    )]);
    let pages = r.paginate_all(&calibri_font_cache());
    let with_bars = |page: &crate::sml::grid::SheetPage| page.cells.iter().filter(|cell| cell.visual.is_some()).map(|cell| cell.ref_a1.clone()).collect::<Vec<_>>();
    assert_eq!(pages.iter().map(with_bars).collect::<Vec<_>>(), [["A1"], ["B80"]]);
}

/// Edges lie on whole pixels at each zoom, and the dashes of an axis go on from cell to cell
/// however far the grid is scrolled.
#[test]
fn a_bar_is_sharp_at_each_zoom() {
    let contents = numbers(["-33", "41", "100"]);
    let rows: Vec<&[_]> = vec![&contents; 9];
    let bar = with(r#"priority="1""#, &newer(r#"border="1" gradient="0""#, AUTO, &[("fillColor", BLUE), ("borderColor", RED)]));
    let r = wide(&rows, &newer_rules(&[("A1:C9", &bar)]));
    let fc = calibri_font_cache();
    let page = r.window_page(0, &fc, 1, 9, 0.0).expect("a window");
    for zoom in [0.5, 1.0, 1.1, 1.75, 4.0] {
        let p = RecordingPainter::new();
        crate::sml::bar::paint_bars(&p, &page, &page.cells.iter().collect::<Vec<_>>(), crate::cull::Rect { x0: 0.0, y0: 0.0, x1: 1e4, y1: 1e4 }, (7.0, 3.0));
        let (mut filled, mut axes) = (Vec::new(), Vec::new());
        for cmd in p.take() {
            match cmd {
                DrawCmd::FillOnPixels { x0, y0, x1, y1, width, ends } => {
                    let (x, y, w, h) = on_pixels(Some(Mat::scale_translate(zoom, zoom, 0.0, 0.0)), x0, y0, x1, y1, width, ends);
                    for edge in [x * zoom, y * zoom, (x + w) * zoom, (y + h) * zoom] {
                        assert!((edge - edge.round()).abs() < 1e-6, "{edge} at {zoom}");
                    }
                    filled.push((x, y, w, h));
                }
                DrawCmd::DashOnPixels { start, .. } => axes.push(start),
                _ => {}
            }
        }
        assert_eq!((filled.len(), axes), (27 * 5, vec![3.0; 27]), "27 bars, each with a border, at {zoom}");
    }
    // Paper goes by the same page.
    assert_eq!(all(&r).len(), 27);
}

/// Over the fill of the cell and the gridlines, and under borders and texts.
#[test]
fn a_bar_lies_between_the_fill_and_the_text() {
    let r = workbook(&[format!(
        r#"{COLS}<sheetData><row r="1"><c r="A1" s="1"><v>5</v></c><c r="B1" s="2"><v>5</v></c></row></sheetData>{}"#,
        older("A1:B1", 1, "", ENDS, "")
    )]);
    let fc = calibri_font_cache();
    let (views, _) = painted(&r, &fc);
    for cmds in views {
        let place = |is: &dyn Fn(&DrawCmd) -> bool| cmds.iter().position(is).expect("it is drawn");
        let bar = place(&|cmd| matches!(cmd, DrawCmd::SetLinearGradient { .. }));
        assert!(place(&|cmd| matches!(cmd, DrawCmd::SetFillStyle(color) if color == "#FFFF00")) < bar);
        assert!(bar < place(&|cmd| matches!(cmd, DrawCmd::SetFillStyle(color) if color == "#0000FF")), "the border of the cell");
        assert!(bar < place(&|cmd| matches!(cmd, DrawCmd::FillText { text, .. } if text == "5")));
    }
}

/// Bars of one length in a column share what they fade by.
#[test]
fn bars_that_look_alike_share_a_gradient() {
    let contents = numbers(["5", "5", "9"]);
    let rows: Vec<&[_]> = vec![&contents; 20];
    let r = wide(&rows, &older("A1:C20", 1, "", [("num", "0"), ("num", "9")], ""));
    let count = |cmds: &[DrawCmd]| cmds.iter().filter(|cmd| matches!(cmd, DrawCmd::SetLinearGradient { .. })).count();
    // One for each column.
    let (views, _) = painted(&r, &calibri_font_cache());
    assert_eq!(views.map(|cmds| count(&cmds)), [3, 3]);
}
