//! Icon sets (§18.3.1.49) of both parts of the file: which icon a number gets, how they get on
//! with the other rules, where they stand beside the text, and how they are drawn.

use std::collections::HashSet;

use crate::cull::Rect;
use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::sml::grid::SheetPage;
use crate::sml::icons::{self, COLORS, SETS, SHAPES};
use crate::sml::SmlRenderer;

use super::calibri_font_cache;
use super::look_tests::{open, painted, views, Drawn};
use super::rule_tests::{ground, newer_rules, rule, text, GREEN, PAPER, RED};
use super::scale_tests::{numbers, sheet, workbook};

type Points<'a> = &'a [(&'a str, &'a str)];

/// 3 groups that begin at 0, 33 and 67.
const THIRDS: Points = &[("num", "0"), ("num", "33"), ("num", "67")];
const PERCENT: Points = &[("percent", "0"), ("percent", "33"), ("percent", "67")];

/// A rule of the main part. What stands after a `!` in the value of a point are attributes of it.
fn older(attributes: &str, points: Points) -> String {
    let point = |(kind, value): &(&str, &str)| {
        let (value, more) = value.split_once('!').unwrap_or((value, ""));
        format!(r#"<cfvo type="{kind}" val="{value}" {more}/>"#)
    };
    format!("<iconSet {attributes}>{}</iconSet>", points.iter().map(point).collect::<String>())
}

/// One of the newer part, which has the value of a point inside it, with icons of its own.
fn newer(attributes: &str, points: Points, own: &[(&str, u32)]) -> String {
    let point = |(kind, value): &(&str, &str)| format!(r#"<x14:cfvo type="{kind}"><xm:f>{value}</xm:f></x14:cfvo>"#);
    let icon = |(set, id): &(&str, u32)| format!(r#"<x14:cfIcon iconSet="{set}" iconId="{id}"/>"#);
    let inside = points.iter().map(point).chain(own.iter().map(icon)).collect::<String>();
    format!("<x14:iconSet {attributes}>{inside}</x14:iconSet>")
}

fn block(sqref: &str, priority: i32, inside: &str) -> String {
    format!(r#"<conditionalFormatting sqref="{sqref}"><cfRule type="iconSet" priority="{priority}">{inside}</cfRule></conditionalFormatting>"#)
}

fn newer_block(sqref: &str, priority: i32, inside: &str) -> String {
    newer_rules(&[(sqref, &format!(r#"<x14:cfRule type="iconSet" priority="{priority}">{inside}</x14:cfRule>"#))])
}

/// The first page of the first sheet, for the grid and for paper.
fn pages(r: &SmlRenderer) -> [SheetPage; 2] {
    let fc = calibri_font_cache();
    [r.window_page(0, &fc, 1, 50, 0.0).expect("a window"), r.paginate_all(&fc).swap_remove(0)]
}

/// The icons of the first cells of the first row with `contents`, nothing for none. The same on
/// the grid and on paper.
#[track_caller]
fn row(contents: &[Option<(&str, &str)>], more: &str) -> Vec<String> {
    let [grid, paper] = pages(&workbook(&[sheet(&[contents], more)])).map(|page| {
        let mut found = vec![String::new(); contents.len()];
        for cell in &page.cells {
            let icon = cell.visual.as_ref().and_then(|visual| visual.icon);
            found[usize::from(cell.ref_a1.as_bytes()[0] - b'A')] = icon.map_or(String::new(), |icon| icon.0.to_string());
        }
        found
    });
    assert_eq!(grid, paper);
    grid
}

/// "The first icon in the set must be shown if the cell's value is less than the 33rd
/// percentile. The second icon in the set must be shown if the cell's value is less than the 67th
/// percentile, and greater than or equal to the 33rd percentile."
#[test]
fn a_number_gets_the_icon_of_its_group() {
    let contents = numbers(["0", "32.9", "33", "66", "67", "100", "-5", "400"]);
    let look = |attributes: &str, points: Points| row(&contents, &block("A1:H1", 1, &older(attributes, points)));
    let (low, middle, high) = ("rd", "ys", "gu");
    let arrows = r#"iconSet="3Arrows""#;
    let groups = [low, low, middle, middle, high, high, low, high];
    assert_eq!(look(arrows, THIRDS), groups);
    assert_eq!(look(&format!(r#"{arrows} reverse="1""#), THIRDS), [high, high, middle, middle, low, low, high, low]);
    // "0 indicates 'greater than' is used instead of 'greater than or equal to'."
    assert_eq!(look(arrows, &[("num", "0"), ("num", r#"33!gte="0""#), ("num", r#"67!gte="1""#)]), [low, low, low, middle, high, high, low, high]);
    // Nobody asks where the first point is.
    for first in [("num", "50"), ("num", r#"0!gte="0""#), ("num", "1/0"), ("formula", "COUNT(A1:A9)")] {
        assert_eq!(look(arrows, &[first, THIRDS[1], THIRDS[2]]), groups, "{first:?}");
    }
    // By the other points, here of the numbers from -5 to 400, and of all eight by their places.
    assert_eq!(look(arrows, PERCENT), [low, low, low, low, low, low, low, high]);
    assert_eq!(look(arrows, &[("percentile", "0"), ("percentile", "33"), ("percentile", "90")]), [low, low, middle, middle, middle, middle, low, high]);
    assert_eq!(look(arrows, &[("min", ""), ("formula", "$C$1"), ("num", "$E$1")]), groups);
    // Points that are not in their order: the highest one that a number has passed.
    assert_eq!(look(arrows, &[("num", "0"), ("num", "67"), ("num", "33")]), [low, low, high, high, high, high, low, high]);
    // What Excel writes where a rule names no set.
    assert_eq!(look("", THIRDS)[..3], ["ro", "ro", "yo"]);
    // The same as in 15 digits.
    let near = numbers(["0.30000000000000004", "0.3", "0.3000000000001"]);
    let point = |or_at: &str| row(&near, &block("A1:C1", 1, &older(arrows, &[THIRDS[0], ("num", &format!("0.3{or_at}")), ("num", "9")])));
    assert_eq!(point(""), [middle; 3]);
    assert_eq!(point(r#"!gte="0""#), [low, low, middle]);
}

#[test]
fn only_a_number_has_an_icon() {
    let contents = [Some(("n", "5")), text("5"), Some(("b", "1")), Some(("e", "#N/A")), None, Some(("n", "")), Some(("n", "<f>A1</f>")), Some(("n", "<f>A1</f><v>70</v>"))];
    let points = block("A1:H1", 1, &older("", THIRDS));
    assert_eq!(row(&contents, &points), ["ro", "", "", "", "", "", "", "go"]);
    // A formula without a result can have any icon, so that of a weaker rule could be a wrong one.
    let weaker = block("A1:H1", 2, &older(r#"iconSet="3Flags""#, THIRDS));
    assert_eq!(row(&contents, &(points + &weaker))[6], "");
}

/// Of each set the icons from the lowest group to the highest, in both parts of the file. They
/// can be told apart, those of most sets by their shapes alone.
#[test]
fn each_set_has_an_icon_for_each_group() {
    let names: Vec<_> = SETS.iter().map(|(name, _)| *name).collect();
    assert_eq!(names.len(), 20);
    let by_color_alone = ["3Flags", "3TrafficLights1", "3TrafficLights2", "4RedToBlack", "4TrafficLights"];
    for (name, icons) in SETS {
        let icons: Vec<_> = icons.split(' ').collect();
        assert_eq!(icons.len(), usize::from(name.as_bytes()[0] - b'0'), "{name}");
        let of = |table: &[(u8, &str)], letter: u8| table.iter().find(|(name, _)| *name == letter).map(|(_, meant)| meant.to_string());
        // Without the colours, but for what of a rating or a star is filled.
        let shapes = |icon: &&str| {
            icon.as_bytes().chunks(2).map(|layer| (of(SHAPES, layer[1]).expect("a shape"), b"snw".contains(&layer[0]))).collect::<Vec<_>>()
        };
        let shapes: HashSet<_> = icons.iter().map(shapes).collect();
        assert_eq!(shapes.len(), if by_color_alone.contains(name) { 1 } else { icons.len() }, "{name}");
        assert!(icons.iter().all(|icon| icon.as_bytes().chunks(2).all(|layer| of(COLORS, layer[0]).is_some())), "{name}");
        assert_eq!(icons.iter().collect::<HashSet<_>>().len(), icons.len(), "{name}");

        let groups = ["1", "2", "3", "4", "5"];
        let contents = &numbers(groups)[..icons.len()];
        let points: Vec<_> = groups[..icons.len()].iter().map(|number| ("num", *number)).collect();
        let set = format!(r#"iconSet="{name}""#);
        assert_eq!(row(contents, &block("A1:E1", 1, &older(&set, &points))), icons);
        assert_eq!(row(contents, &newer_block("A1:E1", 1, &newer(&set, &points, &[]))), icons);
    }
    for (letter, shape) in SHAPES {
        assert!(shape.len() % 2 == 0 && shape.bytes().all(|place| (b'a'..=b'q').contains(&place)), "{}", *letter as char);
    }
}

/// A rule can take each icon from another set, or none.
#[test]
fn a_rule_can_choose_its_icons() {
    let contents = numbers(["5", "40", "90"]);
    let look = |attributes: &str, own: &[(&str, u32)], more: &str| {
        row(&contents, &(newer_block("A1:C1", 1, &newer(attributes, THIRDS, own)) + more))
    };
    let custom = r#"iconSet="3Arrows" custom="1""#;
    let own = [("3Signs", 0), ("NoIcons", 0), ("5Quarters", 4)];
    assert_eq!(look(custom, &own, ""), ["rq", "", "ko"]);
    // They have no other order that `reverse` could mean.
    assert_eq!(look(&format!(r#"{custom} reverse="1""#), &own, ""), ["rq", "", "ko"]);
    assert_eq!(look(r#"iconSet="3Arrows""#, &own, ""), ["rd", "ys", "gu"], "it has to say so");
    // None is what the stronger rule shows, so no other one does.
    let weaker = block("A1:C1", 2, &older(r#"iconSet="3Flags""#, THIRDS));
    assert_eq!(look(custom, &own, &weaker), ["rq", "", "ko"]);
}

/// The strongest icon set of several shows, and beside it the other rules do.
#[test]
fn icons_count_with_the_other_rules() {
    let contents = numbers(["5", "40", "90"]);
    let arrows = |priority| block("A1:C1", priority, &older(r#"iconSet="3Arrows""#, THIRDS));
    let flags = newer_block("A1:B1", 2, &newer(r#"iconSet="3Flags""#, THIRDS, &[]));
    assert_eq!(row(&contents, &(arrows(3) + &flags)), ["kprb", "kpyb", "gu"]);
    assert_eq!(row(&contents, &(arrows(1) + &flags)), ["rd", "ys", "gu"]);
    let stops = |priority: i32, more: &str| rule("B1", &format!(r#"type="cellIs" operator="equal" dxfId="0" priority="{priority}" {more}"#), &["40"]);
    assert_eq!(row(&contents, &(arrows(3) + &stops(1, r#"stopIfTrue="1""#))), ["rd", "", "gu"]);
    assert_eq!(row(&contents, &(arrows(3) + &stops(4, r#"stopIfTrue="1""#))), ["rd", "ys", "gu"], "a weaker one stops nothing");

    // A ground, a bar and an icon in one cell. The icon lies over the bar.
    let bar = r#"<dataBar><cfvo type="num" val="0"/><cfvo type="num" val="90"/><color rgb="FF638EC6"/></dataBar>"#;
    let bar = format!(r#"<conditionalFormatting sqref="A1:C1"><cfRule type="dataBar" priority="1">{bar}</cfRule></conditionalFormatting>"#);
    let r = workbook(&[sheet(&[&contents], &(arrows(3) + &stops(4, "") + &bar))]);
    let (cmds, _) = painted(&r, &calibri_font_cache());
    for cmds in cmds {
        let place = |is: &dyn Fn(&DrawCmd) -> bool| cmds.iter().position(is).expect("it is drawn");
        let color = |of: &str| place(&|cmd| matches!(cmd, DrawCmd::SetFillStyle(color) if color == of));
        let bar = place(&|cmd| matches!(cmd, DrawCmd::SetLinearGradient { .. }));
        assert!(color(RED) < bar && bar < color(meant(COLORS, b'y')));
        assert!(color(meant(COLORS, b'y')) < place(&|cmd| matches!(cmd, DrawCmd::FillText { text, .. } if text == "40")));
    }
}

/// A rule that lacks something or names what is not known shows nothing and harms nothing. One
/// whose points cannot be worked out keeps the weaker icons off, as they could be wrong.
#[test]
fn a_set_that_cannot_be_shown_keeps_off_only_what_could_be_wrong() {
    let contents = numbers(["5", "40", "90"]);
    let weaker = block("A1:C1", 2, &older("", THIRDS)) + &rule("A1:C1", r#"type="cellIs" operator="equal" dxfId="1" priority="3""#, &["5"]);
    let shown = |stronger: &str| {
        let r = workbook(&[sheet(&[&contents], &(stronger.to_string() + &weaker))]);
        for view in views(&r, &calibri_font_cache()) {
            assert_eq!([1, 2].map(|col| ground(&view, col, 1).to_string()), [GREEN, PAPER], "a format of a weaker rule shows");
            assert_eq!(view.texts.len(), 3, "and so do the numbers");
        }
        row(&contents, &(stronger.to_string() + &weaker))
    };
    let arrows = r#"iconSet="3Arrows""#;
    let four = [THIRDS, THIRDS].concat();
    let lacking = [
        block("A1:C1", 1, ""),
        block("A1:C1", 1, &older(arrows, &[])),
        block("A1:C1", 1, &older(arrows, &THIRDS[..2])),
        block("A1:C1", 1, &older(arrows, &four[..4])),
        block("A1:C1", 1, &older(r#"iconSet="3Somethings""#, THIRDS)),
        block("A1:C1", 1, &older(arrows, &[THIRDS[0], ("num", "1/0"), THIRDS[2]])),
        newer_block("A1:C1", 1, &newer(r#"iconSet="3Arrows" custom="1""#, THIRDS, &[("3Arrows", 0)])),
        newer_block("A1:C1", 1, &newer(r#"iconSet="3Arrows" custom="1""#, THIRDS, &[("3Arrows", 0), ("3Arrows", 3), ("3Arrows", 1)])),
        newer_block("A1:C1", 1, &newer(r#"iconSet="3Arrows" custom="1""#, &[], &[])),
    ];
    for stronger in lacking {
        assert_eq!(shown(&stronger), ["ro", "yo", "go"], "{stronger}");
    }
    for unknown in [("num", "COUNT(A1:A9)"), ("percent", "130"), ("something", "1")] {
        // The parser of the main part does not take a type that it does not know.
        let stronger = newer_block("A1:C1", 1, &newer(arrows, &[THIRDS[0], unknown, THIRDS[2]], &[]));
        assert_eq!(shown(&stronger), ["", "", ""], "{unknown:?}");
    }
}

fn meant(table: &'static [(u8, &'static str)], letter: u8) -> &'static str {
    table.iter().find(|(name, _)| *name == letter).expect("a letter").1
}

/// A sheet whose cells have the format of their row: whole numbers, a font of so many points and
/// what stands in an `<alignment>`. Each has a red light, but for the first column.
fn aligned(formats: &[(&str, &str)], cols: &str, attributes: &str, contents: &str) -> SmlRenderer {
    let fonts: String = formats.iter().map(|(size, _)| format!(r#"<font><sz val="{size}"/><name val="Calibri"/></font>"#)).collect();
    let xfs: String = (1..).zip(formats).map(|(n, (_, alignment))| format!(r#"<xf numFmtId="1" fontId="{n}"><alignment {alignment}/></xf>"#)).collect();
    let styles = format!(r#"<fonts><font><sz val="11"/><name val="Calibri"/></font>{fonts}</fonts><cellXfs><xf/>{xfs}</cellXfs>"#);
    open(&styles, &format!("{cols}<sheetData>{contents}</sheetData>{}", block("B1:Z99", 1, &older(attributes, &[("num", "0"), ("num", "1e9"), ("num", "1e9")]))))
}

/// The icons of a page: their left and upper edge and their size.
fn places(page: &SheetPage) -> Vec<(f64, f64, f64)> {
    page.cells.iter().filter_map(icons::place).collect()
}

#[track_caller]
fn placed(r: &SmlRenderer) -> Vec<(f64, f64, f64)> {
    let [grid, paper] = pages(r).map(|page| places(&page));
    assert_eq!(grid, paper);
    grid
}

/// An icon is as large as the font asks for, unless its cell is too small for that, and stands
/// where the text does: from above, at the left if the value shows and by its alignment if not.
#[test]
fn an_icon_stands_beside_the_text_or_in_its_place() {
    let formats = [("11", ""), ("22", ""), ("8", r#"vertical="top""#), ("11", r#"vertical="center" horizontal="center""#), ("11", r#"horizontal="right" vertical="top""#), ("400", "")];
    let row = |n: usize| format!(r#"<row r="{n}" ht="45" customHeight="1"><c r="A{n}"/><c r="B{n}" s="{n}"><v>5</v></c></row>"#);
    let rows: String = (1..=formats.len()).map(row).collect();
    let top = |n: usize| 60.0 * (n - 1) as f64;
    // The cells are 61 by 60 pixels, and an icon stays off their edges and the gridlines.
    let shown = placed(&aligned(&formats, "", "", &rows));
    let left = 61.0 + 2.0;
    assert_eq!(shown, [(left, 43.0, 16.0), (left, top(2) + 27.0, 32.0), (left, top(3) + 2.0, 12.0), (left, top(4) + 23.0, 16.0), (left, top(5) + 2.0, 16.0), (left, top(6) + 2.0, 57.0)]);
    let alone = placed(&aligned(&formats, "", r#"showValue="0""#, &rows));
    let mut expected = shown.clone();
    (expected[3].0, expected[4].0) = (61.0 + 23.0, 122.0 - 1.0 - 16.0);
    assert_eq!(alone, expected);

    // Of columns that get thinner, and in a low row.
    let thin = |width: &str, height: &str| {
        let cols = format!(r#"<cols><col min="2" max="2" width="{width}" customWidth="1"/></cols>"#);
        placed(&aligned(&formats[..1], &cols, "", &format!(r#"<row r="1" ht="{height}" customHeight="1"><c r="A1"/><c r="B1" s="1"><v>5</v></c></row>"#)))
    };
    assert_eq!(thin("9", "15"), [(63.0, 3.0, 16.0)]);
    assert_eq!(thin("1.5", "15").len(), 1);
    assert!(thin("1.5", "15")[0].2 < 16.0);
    assert_eq!(thin("0.5", "15"), []);
    assert_eq!(thin("9", "9"), [(63.0, 2.0, 9.0)]);
    assert_eq!(thin("9", "6"), []);

    // In the corner of a merged region that its alignment names.
    let merged = r#"<row r="1"><c r="A1"/></row><row r="2"><c r="B2" s="1"><v>5</v></c></row>"#;
    let r = aligned(&formats[..1], "", "", merged);
    let one = placed(&r);
    let sheet = format!(r#"<sheetData>{merged}</sheetData><mergeCells><mergeCell ref="B2:C4"/></mergeCells>{}"#, block("B2", 1, &older("", THIRDS)));
    assert_eq!(placed(&workbook(&[sheet])), [(one[0].0, one[0].1 + 40.0, 16.0)]);
}

/// A number has what an icon leaves of its cell. One that has no room there shows pound signs,
/// as it does in any cell that is too small.
#[test]
fn a_number_stands_beside_its_icon() {
    let formats = [("11", ""), ("11", r#"horizontal="left""#), ("11", r#"horizontal="center""#), ("11", r#"horizontal="right" indent="1""#)];
    let row = |n: usize, number: &str| format!(r#"<row r="{n}"><c r="A{n}" s="{n}"><v>{number}</v></c><c r="B{n}" s="{n}"><v>{number}</v></c></row>"#);
    let look = |number: &str, attributes: &str| {
        let rows: String = (1..=formats.len()).map(|n| row(n, number)).collect();
        let [grid, paper] = views(&aligned(&formats, "", attributes, &rows), &calibri_font_cache()).map(|view: Drawn| {
            view.texts.into_iter().filter(|text| text.x < 122.0 && text.y < 80.0).map(|text| (text.text, text.x)).collect::<Vec<_>>()
        });
        assert_eq!(grid, paper);
        grid
    };
    let found = look("123", "");
    let x = |place: usize| found[place].1;
    assert!(found.iter().all(|(text, _)| text == "123"));
    // Each number in column A, and the one beside its icon, which ends 18 pixels into its cell.
    let moved: Vec<_> = (0..4).map(|row| ((x(2 * row + 1) - x(2 * row) - 61.0) * 100.0).round() / 100.0).collect();
    assert_eq!(moved, [0.0, 18.0, 9.0, 0.0]);
    assert_eq!(look("123", r#"showValue="0""#).len(), 4, "without their numbers");

    let found = look("1234567", "");
    for (text, x) in found.iter().filter(|(_, x)| *x > 61.0) {
        assert!(text.starts_with('#') && *x >= 61.0 + 18.0, "{text} at {x}");
    }
    assert_eq!(found.iter().filter(|(text, _)| text == "1234567").count(), 4, "they have room without an icon");
}

/// What a page draws for its icons.
fn drawing(contents: &[&[Option<(&str, &str)>]], inside: &str) -> Vec<DrawCmd> {
    let [grid, _] = pages(&workbook(&[sheet(contents, &block("A1:Z99", 1, inside))]));
    let p = RecordingPainter::new();
    icons::paint_icons(&p, &grid.cells.iter().collect::<Vec<_>>(), Rect { x0: 0.0, y0: 0.0, x1: 1e4, y1: 1e4 }, (7.0, 3.0));
    p.take()
}

/// An icon is made of a few shapes, and those of one colour on a page are one drawing.
#[test]
fn icons_that_look_alike_are_drawn_together() {
    let contents = numbers(["5", "5", "90"]);
    let cmds = drawing(&vec![&contents[..]; 20], &older(r#"iconSet="3TrafficLights2""#, THIRDS));
    let count = |is: &dyn Fn(&DrawCmd) -> bool| cmds.iter().filter(|cmd| is(cmd)).count();
    assert_eq!(count(&|cmd| matches!(cmd, DrawCmd::SetFillStyle(_))), 4, "a case and a light, green or red");
    assert_eq!(count(&|cmd| matches!(cmd, DrawCmd::FillOnPixels { .. })), 60);
    assert_eq!(cmds.len(), 60 + 2 * 60 + 3 * 4, "a box and a disc each");
}

/// The corners of a few icons, from the corner of their box, which is 16 pixels wide.
#[test]
fn an_icon_is_drawn_from_its_table() {
    let of = |set: &str, number: &str| {
        let corner = (7.0 + 2.0, 3.0 + 3.0);
        let cmds = drawing(&[&[Some(("n", number))]], &older(&format!(r#"iconSet="{set}""#), THIRDS));
        let write = |cmd: &DrawCmd| match cmd {
            DrawCmd::SetFillStyle(color) => color.clone(),
            DrawCmd::MoveTo { x, y } => format!("from {} {}", x - corner.0, y - corner.1),
            DrawCmd::LineTo { x, y } => format!("{} {}", x - corner.0, y - corner.1),
            DrawCmd::Arc { x, y, radius, start, end } => format!("round {} {} by {radius}, {} to {}", x - corner.0, y - corner.1, start.to_degrees().round(), end.to_degrees().round()),
            DrawCmd::FillOnPixels { x0, y0, x1, y1, .. } => format!("box {} {} {} {}", x0 - corner.0, y0 - corner.1, x1 - corner.0, y1 - corner.1),
            _ => String::new(),
        };
        cmds.iter().map(write).filter(|text| !text.is_empty()).collect::<Vec<_>>().join(", ")
    };
    assert_eq!(of("3Triangles", "90"), "#42AD60, from 8 4, 14 11, 2 11");
    assert_eq!(of("3Triangles", "40"), "#F5B400, box 1 6 15 10");
    assert_eq!(of("3TrafficLights1", "5"), "#D13438, from 8 1, round 8 8 by 7, -90 to 270");
    let quarters = older(r#"iconSet="5Quarters""#, &[THIRDS[0], ("num", "1"), ("num", "2"), ("num", "3"), ("num", "4")]);
    let arcs = |number: &str| {
        let cmds = drawing(&[&[Some(("n", number))]], &quarters);
        cmds.iter().filter_map(|cmd| if let DrawCmd::Arc { radius, end, .. } = cmd { Some((*radius, end.to_degrees().round())) } else { None }).collect::<Vec<_>>()
    };
    assert_eq!(arcs("0"), [(7.0, 270.0), (6.0, 270.0)]);
    assert_eq!(arcs("3"), [(7.0, 270.0), (6.0, 270.0), (7.0, 180.0)]);
    assert_eq!(arcs("4"), [(7.0, 270.0)]);
}
