//! Chart model tests: each builds chart XML inline and checks the model or
//! the recorded paint.

use super::read::{chart_bool, chart_pct, ChartType, LegendPos, DEFAULT_COLORS, MAX_POINTS};
use super::scale::Scale;
use super::*;
use crate::engine::displaylist::{landed, transform_at_each_cmd, DrawCmd, RecordingPainter};
use crate::engine::images::MediaParts;
use crate::engine::shape::ShapeFill;

/// A chart part around `plot` (the chart group(s) and axes) and `chart_tail`
/// (legend, dispBlanksAs) inside c:chart.
fn chart_xml(plot: &str, chart_tail: &str) -> Vec<u8> {
    format!(
        r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><c:chart><c:plotArea>{plot}</c:plotArea>{chart_tail}</c:chart></c:chartSpace>"#
    )
    .into_bytes()
}

/// A series: `idx`/`order`, optional `tx`, categories and values as
/// `(idx, value)` points with `count` points in all.
fn ser(idx: u32, order: u32, tx: &str, cats: &str, pts: &[(u32, &str)], count: u32) -> String {
    let pts: String = pts.iter().map(|(i, v)| format!(r#"<c:pt idx="{i}"><c:v>{v}</c:v></c:pt>"#)).collect();
    format!(r#"<c:ser><c:idx val="{idx}"/><c:order val="{order}"/>{tx}{cats}<c:val><c:numRef><c:f>S!B1</c:f><c:numCache><c:formatCode>General</c:formatCode><c:ptCount val="{count}"/>{pts}</c:numCache></c:numRef></c:val></c:ser>"#)
}

fn str_cats(names: &[&str]) -> String {
    let pts: String = names.iter().enumerate().map(|(i, n)| format!(r#"<c:pt idx="{i}"><c:v>{n}</c:v></c:pt>"#)).collect();
    format!(r#"<c:cat><c:strRef><c:f>S!A1</c:f><c:strCache><c:ptCount val="{}"/>{pts}</c:strCache></c:strRef></c:cat>"#, names.len())
}

fn model(xml: &[u8]) -> Chart {
    themed(xml, &BodyTheme::default())
}

fn themed(xml: &[u8], theme: &BodyTheme) -> Chart {
    Chart::read(&read::parse(xml).expect("parses"), Colors { theme, on_slide: false }).expect("a chart")
}

fn group(chart: &Chart) -> &read::Group {
    &chart.planes[0].groups[0]
}

/// The colour that fills what looks like `look`.
fn color(look: &marks::Look) -> &str {
    match &look.fill {
        Some(ShapeFill::Solid(color)) => color,
        _ => "none",
    }
}

/// The scale of the values in a chart with room for all of its steps.
fn scale(chart: &Chart) -> Scale {
    let (fonts, theme) = (fonts(), BodyTheme::default());
    let room = Room { size: (1e4, 1e4), colors: Colors { theme: &theme, on_slide: false }, fonts: &fonts };
    let plane = &chart.planes[0];
    let labels = axes::ValueLabels::new(&plane.val, None, plane.is_percent(), axes::Reading { blanks: chart.blanks, date1904: false }, &room);
    plane.scale(1e4, &labels, chart.blanks).0
}

/// The label that the values' axis of a chart has at `v`.
fn value_label(chart: &Chart, v: f64) -> String {
    let plane = &chart.planes[0];
    plane.val.value_label(v, plane.value_format(), false, chart.date1904)
}

const AXES: &str = r#"<c:catAx><c:axId val="1"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="0"/><c:axPos val="b"/><c:crossAx val="2"/></c:catAx><c:valAx><c:axId val="2"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="0"/><c:axPos val="l"/><c:majorGridlines/><c:crossAx val="1"/></c:valAx>"#;

fn bar(dir: &str, grouping: &str, series: &str, extra: &str) -> String {
    format!(r#"<c:barChart><c:barDir val="{dir}"/><c:grouping val="{grouping}"/>{series}{extra}<c:axId val="1"/><c:axId val="2"/></c:barChart>{AXES}"#)
}

#[test]
fn value_reading_rules() {
    let present = ooxml_dml::types::CTBoolean { value: None, ..Default::default() };
    assert_eq!(chart_bool(Some(&present)), Some(true), "<c:delete/> deletes");
    assert_eq!(chart_bool(None), None);
    assert_eq!(chart_pct(Some("150")), Some(1.5));
    assert_eq!(chart_pct(Some("-27%")), Some(-0.27));
}

/// §21.2.2.150: a cache omits blank cells; each point keeps its index.
#[test]
fn sparse_caches_keep_each_point_at_its_index() {
    let s = ser(0, 0, "", &str_cats(&["Q1", "Q2", "Q3"]), &[(0, "1"), (2, "3")], 3);
    let m = model(&chart_xml(&bar("col", "clustered", &s, ""), ""));
    assert_eq!(group(&m).series[0].values, vec![Some(1.0), None, Some(3.0)]);
    assert_eq!(m.planes[0].categories, vec!["Q1", "Q2", "Q3"]);
}

/// A point count is a claim, and a series is no longer than a sheet.
#[test]
fn a_claimed_point_count_has_a_limit() {
    let s = ser(0, 0, "", &str_cats(&["Q1"]), &[(0, "1"), (1_400_000, "2")], 1_500_000);
    let m = model(&chart_xml(&bar("col", "clustered", &s, ""), ""));
    assert_eq!(group(&m).series[0].values.len(), MAX_POINTS);
    assert_eq!(group(&m).series[0].values.iter().flatten().count(), 1, "a point past the limit is left out");
}

/// Names from a literal or "SeriesN", colours by c:idx, plotted by c:order.
#[test]
fn series_identity() {
    let lit = r#"<c:tx><c:v>Literal</c:v></c:tx>"#;
    let a = ser(3, 1, lit, "", &[(0, "1")], 1);
    let b = ser(5, 0, "", "", &[(0, "2")], 1);
    let m = model(&chart_xml(&bar("col", "clustered", &format!("{a}{b}"), ""), ""));
    assert_eq!(group(&m).series[0].name, "Series6", "order 0 first; no tx is SeriesN from idx");
    assert_eq!(group(&m).series[1].name, "Literal");
    assert_eq!(color(&group(&m).series[1].look), DEFAULT_COLORS[3], "colour by idx, not position");
}

/// Categories given as numbers keep their labels; none at all number 1..N.
#[test]
fn categories_from_numbers_or_none() {
    let years = r#"<c:cat><c:numRef><c:f>S!A1</c:f><c:numCache><c:formatCode>General</c:formatCode><c:ptCount val="2"/><c:pt idx="0"><c:v>2023</c:v></c:pt><c:pt idx="1"><c:v>2024</c:v></c:pt></c:numCache></c:numRef></c:cat>"#;
    let m = model(&chart_xml(&bar("col", "clustered", &ser(0, 0, "", years, &[(0, "1"), (1, "2")], 2), ""), ""));
    assert_eq!(m.planes[0].categories, vec!["2023", "2024"]);
    let m = model(&chart_xml(&bar("col", "clustered", &ser(0, 0, "", "", &[(0, "1"), (1, "2"), (2, "3")], 3), ""), ""));
    assert_eq!(m.planes[0].categories, vec!["1", "2", "3"]);
}

/// §21.2.2.93: no c:legend, no legend; legendPos and deleted entries.
/// The slices of a pie in a ring are those of the ring, so the legend names them once. A line
/// over columns has the names of the series.
#[test]
fn a_pie_in_a_ring_has_its_slices_in_the_legend() {
    let s = |n| ser(n, n, "", &str_cats(&["a", "b", "c"]), &[(0, "1"), (1, "2"), (2, "3")], 3);
    let names = |plot: &str| model(&chart_xml(plot, "<c:legend/>")).legend_entries().map(|entry| entry.name.to_owned()).collect::<Vec<_>>();
    let both = format!("<c:doughnutChart>{}</c:doughnutChart><c:pieChart>{}</c:pieChart>", s(0), s(1));
    assert_eq!(names(&both), ["a", "b", "c"]);
    let line = format!(r#"<c:lineChart><c:grouping val="standard"/>{}<c:axId val="1"/><c:axId val="2"/></c:lineChart>"#, s(1));
    assert_eq!(names(&(line + &bar("col", "clustered", &s(0), r#"<c:varyColors val="1"/>"#))).len(), 2);
}

#[test]
fn legend_presence_position_and_deleted_entries() {
    let two = format!("{}{}", ser(0, 0, "", "", &[(0, "1")], 1), ser(1, 1, "", "", &[(0, "2")], 1));
    let m = model(&chart_xml(&bar("col", "clustered", &two, ""), ""));
    assert!(m.legend.is_none());
    let lg = r#"<c:legend><c:legendPos val="b"/><c:legendEntry><c:idx val="1"/><c:delete val="1"/></c:legendEntry><c:overlay val="0"/></c:legend>"#;
    let m = model(&chart_xml(&bar("col", "clustered", &two, ""), lg));
    assert_eq!(m.legend.as_ref().map(|l| l.pos), Some(LegendPos::Bottom));
    assert_eq!(m.legend_entries().count(), 1, "the deleted entry is gone");
}

/// gapWidth and overlap are read; a stacked chart overlaps fully.
#[test]
fn bar_gap_and_overlap() {
    let s = ser(0, 0, "", "", &[(0, "1")], 1);
    let m = model(&chart_xml(&bar("col", "clustered", &s, r#"<c:gapWidth val="219"/><c:overlap val="-27"/>"#), ""));
    assert!((group(&m).gap_width - 2.19).abs() < 1e-9 && (group(&m).overlap + 0.27).abs() < 1e-9);
    let m = model(&chart_xml(&bar("col", "stacked", &s, r#"<c:overlap val="0"/>"#), ""));
    assert_eq!(group(&m).overlap, 1.0);
}

/// Stacked series sit on the ones before; a 100 % stack sums to 1.
#[test]
fn stacking() {
    let two = format!("{}{}", ser(0, 0, "", "", &[(0, "1")], 1), ser(1, 1, "", "", &[(0, "3")], 1));
    let m = model(&chart_xml(&bar("col", "stacked", &two, ""), ""));
    assert_eq!(group(&m).plotted(0, m.blanks), vec![Some((0.0, 1.0)), Some((1.0, 4.0))]);
    let m = model(&chart_xml(&bar("col", "percentStacked", &two, ""), ""));
    assert_eq!(group(&m).plotted(0, m.blanks), vec![Some((0.0, 0.25)), Some((0.25, 1.0))]);
}

/// What a chart 400 by 300 px large draws in the font Carlito.
fn painted(xml: &[u8]) -> Vec<DrawCmd> {
    painted_with(xml, &BodyTheme::default(), false)
}

fn painted_with(xml: &[u8], theme: &BodyTheme, on_slide: bool) -> Vec<DrawCmd> {
    let mut charts = Charts::default();
    charts.insert("a".to_owned(), part(xml));
    let rec = RecordingPainter::new();
    assert!(ChartPaint { charts: &charts, fonts: &fonts(), theme, on_slide }.paint(&rec, "a", (0.0, 0.0, 400.0, 300.0)));
    rec.take()
}

/// `xml` as a part of a package.
fn part(xml: &[u8]) -> PartBytes {
    MediaParts::default().part("chart1.xml", "a", &mut || Some(xml.to_vec())).expect("a part")
}

/// The texts of a chart as they are painted: the words, where the first letter stands on its
/// baseline, their font and the angle that they turn by, degrees.
struct Shown {
    text: String,
    x: f64,
    y: f64,
    font: String,
    turn: f64,
}

fn texts(cmds: &[DrawCmd]) -> Vec<Shown> {
    let mut font = String::new();
    let mut all: Vec<Shown> = Vec::new();
    for (cmd, m) in transform_at_each_cmd(cmds) {
        match cmd {
            DrawCmd::SetFont(own) => font = own.clone(),
            // The words of a line are painted one after the other.
            DrawCmd::FillText { text, .. } if all.last().is_some_and(|before| before.text.ends_with(' ')) => {
                all.last_mut().expect("there is one").text += text;
            }
            DrawCmd::FillText { text, x, y } => {
                let at = landed(&m, (*x, *y));
                all.push(Shown { text: text.clone(), x: at.0, y: at.1, font: font.clone(), turn: m[1].atan2(m[0]).to_degrees().round() });
            }
            _ => {}
        }
    }
    all
}

/// The text `text` among those of a chart.
fn shown<'a>(texts: &'a [Shown], text: &str) -> &'a Shown {
    let all = || texts.iter().map(|own| own.text.as_str()).collect::<Vec<_>>();
    texts.iter().find(|own| own.text == text).unwrap_or_else(|| panic!("no {text} in {:?}", all()))
}

fn fonts() -> FontCache {
    let mut fonts = FontCache::new();
    let carlito = include_bytes!("../../test-fonts/Carlito-Regular.ttf");
    fonts.insert("Calibri", carlito.to_vec(), 400, false).expect("the test font parses");
    fonts
}

/// barDir="bar" draws horizontal bars: their widths carry the values.
#[test]
fn horizontal_bars() {
    let s = ser(0, 0, "", "", &[(0, "1"), (1, "4")], 2);
    let rects: Vec<(f64, f64)> = painted(&chart_xml(&bar("bar", "clustered", &s, ""), ""))
        .into_iter()
        .filter_map(|c| match c { DrawCmd::FillRect { w, h, .. } => Some((w, h)), _ => None })
        .skip(1) // the chart-area ground
        .collect();
    assert_eq!(rects.len(), 2, "{rects:?}");
    assert!((rects[0].1 - rects[1].1).abs() < 1e-6, "same thickness");
    assert!(rects[1].0 > rects[0].0 * 3.0, "length follows the value: {rects:?}");
}

/// Horizontal bars go up from the axis: the first category and in it the first series lie at the
/// bottom. A legend beside bars or a stack lists the series as they stand there.
#[test]
fn horizontal_bars_and_stacks_go_upwards() {
    let two = format!("{}{}", named("One", &ser(0, 0, "", "", &[(0, "1")], 1)), named("Two", &ser(1, 1, "", "", &[(0, "2")], 1)));
    let drawn = |plot: &str, legend: &str| {
        let cmds = painted(&chart_xml(plot, legend));
        let bars: Vec<f64> = cmds.iter().filter_map(|c| match c { DrawCmd::FillRect { y, h, w, .. } if *h > 20.0 && *w < 400.0 => Some(*y), _ => None }).collect();
        let all = texts(&cmds);
        (bars, shown(&all, "One").y, shown(&all, "Two").y)
    };
    let beside = r#"<c:legend><c:legendPos val="r"/></c:legend>"#;
    let (bars, one, two_) = drawn(&bar("bar", "clustered", &two, ""), beside);
    assert!(bars[0] > bars[1], "the first series is the lower one: {bars:?}");
    assert!(one > two_, "in the legend as well");
    let (_, one, two_) = drawn(&bar("col", "stacked", &two, ""), beside);
    assert!(one > two_, "a stack has its first series at the bottom");
    let (_, one, two_) = drawn(&bar("col", "clustered", &two, ""), beside);
    assert!(one < two_, "columns stand side by side");
    // An axis that runs down has them the other way round.
    let down = bar("bar", "clustered", &two, "").replacen("minMax", "maxMin", 1);
    let (bars, one, two_) = drawn(&down, beside);
    assert!(bars[0] < bars[1] && one < two_, "{bars:?}");
}

/// Axis settings: pinned min/max, deleted axes draw no labels, log scale.
#[test]
fn axis_scaling_and_visibility() {
    let s = ser(0, 0, "", "", &[(0, "85"), (1, "95")], 2);
    let pinned = bar("col", "clustered", &s, "").replace(
        r#"<c:valAx><c:axId val="2"/><c:scaling><c:orientation val="minMax"/></c:scaling>"#,
        r#"<c:valAx><c:axId val="2"/><c:scaling><c:orientation val="minMax"/><c:max val="100"/><c:min val="80"/></c:scaling>"#,
    );
    let sc = scale(&model(&chart_xml(&pinned, "")));
    assert_eq!((sc.min, sc.max), (80.0, 100.0));

    let deleted = bar("col", "clustered", &s, "").replace(r#"<c:delete val="0"/>"#, r#"<c:delete/>"#);
    let texts = painted(&chart_xml(&deleted, "")).into_iter().filter(|c| matches!(c, DrawCmd::FillText { .. })).count();
    assert_eq!(texts, 0, "both axes deleted: no labels");

    let log = bar("col", "clustered", &ser(0, 0, "", "", &[(0, "10"), (1, "1000")], 2), "").replace(
        r#"<c:valAx><c:axId val="2"/><c:scaling>"#,
        r#"<c:valAx><c:axId val="2"/><c:scaling><c:logBase val="10"/>"#,
    );
    assert_eq!(scale(&model(&chart_xml(&log, ""))).ticks(), vec![10.0, 100.0, 1000.0]);
}

fn line(series: &str, extra: &str) -> String {
    format!(r#"<c:lineChart><c:grouping val="standard"/>{series}{extra}<c:axId val="1"/><c:axId val="2"/></c:lineChart>{AXES}"#)
}

/// Line markers: symbol none draws none; smooth lines are curves.
#[test]
fn line_markers_and_smoothing() {
    let pts = [(0, "1"), (1, "3"), (2, "2")];
    let plain = ser(0, 0, "", "", &pts, 3).replace("</c:ser>", r#"<c:marker><c:symbol val="none"/></c:marker></c:ser>"#);
    let cmds = painted(&chart_xml(&line(&plain, ""), ""));
    assert!(!cmds.iter().any(|c| matches!(c, DrawCmd::Ellipse { .. })), "no markers");
    let smooth = ser(0, 0, "", "", &pts, 3).replace("</c:ser>", r#"<c:marker><c:symbol val="none"/></c:marker><c:smooth val="1"/></c:ser>"#);
    assert!(painted(&chart_xml(&line(&smooth, ""), "")).iter().any(|c| matches!(c, DrawCmd::BezierCurveTo { .. })));
    // A blank point breaks the line (dispBlanksAs gap, the default).
    let gappy = ser(0, 0, "", "", &[(0, "1"), (1, "2"), (3, "3"), (4, "4")], 5)
        .replace("</c:ser>", r#"<c:marker><c:symbol val="none"/></c:marker></c:ser>"#);
    let moves = painted(&chart_xml(&line(&gappy, ""), "")).iter().filter(|c| matches!(c, DrawCmd::MoveTo { .. })).count();
    assert!(moves >= 2, "two runs of line");
}

/// The lines of a 3-D chart are ribbons: Excel writes their colour as a fill, and `a:ln` without
/// a fill for the line round them.
#[test]
fn the_ribbons_of_a_3d_line_chart_are_lines_in_their_fill() {
    let line_color = |fill: &str| {
        let look = format!("<c:spPr>{fill}<a:ln><a:noFill/></a:ln></c:spPr>");
        let s = ser(0, 0, &look, "", &[(0, "1"), (1, "2")], 2);
        let m = model(&chart_xml(&format!(r#"<c:line3DChart><c:grouping val="standard"/>{s}<c:axId val="1"/><c:axId val="2"/></c:line3DChart>{AXES}"#), ""));
        group(&m).series[0].line.line.as_ref().map(|line| line.color.clone())
    };
    assert_eq!(line_color(r#"<a:solidFill><a:srgbClr val="FF0000"/></a:solidFill>"#).as_deref(), Some("#ff0000"));
    let stop = |at: u32, color: &str| format!(r#"<a:gs pos="{at}"><a:srgbClr val="{color}"/></a:gs>"#);
    let shades = format!("<a:gradFill><a:gsLst>{}{}{}</a:gsLst></a:gradFill>", stop(0, "111111"), stop(50000, "00FF00"), stop(100_000, "333333"));
    assert_eq!(line_color(&shades).as_deref(), Some("#00ff00"));
}

/// 3-D bar charts are drawn as flat bar charts.
#[test]
fn three_d_bars_draw_flat() {
    let s = ser(0, 0, "", "", &[(0, "1")], 1);
    let xml = chart_xml(&format!(r#"<c:bar3DChart><c:barDir val="col"/><c:grouping val="clustered"/>{s}<c:axId val="1"/><c:axId val="2"/></c:bar3DChart>{AXES}"#), "");
    assert_eq!(group(&model(&xml)).kind, ChartType::Bar);
}

/// Theme colours come from the host's theme; automatic colours cycle its
/// accents; a dPt colours one bar; the chart area is white unless set.
#[test]
fn theme_point_and_ground_colours() {
    let theme = theme();
    let themed_series = ser(0, 0, "", "", &[(0, "1"), (1, "2")], 2).replace(
        "<c:val>",
        r#"<c:spPr><a:solidFill><a:schemeClr val="accent2"/></a:solidFill></c:spPr><c:dPt><c:idx val="1"/><c:spPr><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></c:spPr></c:dPt><c:val>"#,
    );
    let xml = chart_xml(&bar("col", "clustered", &themed_series, ""), "");
    let m = themed(&xml, &theme);
    let colors = Colors { theme: &theme, on_slide: false };
    assert_eq!(color(&group(&m).series[0].look), "#445566");
    assert_eq!(color(&group(&m).point_look(0, 1, colors)), "#ff0000", "the dPt colours its bar");
    assert_eq!(color(&group(&m).point_look(0, 0, colors)), "#445566");
    assert_eq!(colors.palette(0), "#112233", "automatic colours from the theme");
    assert_eq!(color(&m.ground), "#ffffff");
    assert!(m.ground.line.is_some(), "a frame round it");

    let bare = String::from_utf8(chart_xml(&bar("col", "clustered", &ser(0, 0, "", "", &[(0, "1")], 1), ""), "")).unwrap();
    let no_fill = bare.replace("</c:chart>", r#"</c:chart><c:spPr><a:noFill/></c:spPr>"#);
    assert_eq!(color(&model(no_fill.as_bytes()).ground), "none", "noFill: no ground");
    let grounds = |on_slide| {
        let cmds = painted_with(bare.as_bytes(), &theme, on_slide);
        cmds.iter().filter(|cmd| matches!(cmd, DrawCmd::FillRect { w: 400.0, h: 300.0, .. })).count()
    };
    assert_eq!((grounds(false), grounds(true)), (1, 0), "a slide shows through a chart without a ground of its own");
}

/// A theme with the first two accents and the fonts Calibri and Cambria.
fn theme() -> BodyTheme {
    BodyTheme::read(r#"<a:theme xmlns:a="x"><a:themeElements><a:clrScheme name="t"><a:lt1><a:srgbClr val="FFFFFF"/></a:lt1><a:accent1><a:srgbClr val="112233"/></a:accent1><a:accent2><a:srgbClr val="445566"/></a:accent2></a:clrScheme><a:fontScheme name="t"><a:majorFont><a:latin typeface="Cambria"/></a:majorFont><a:minorFont><a:latin typeface="Calibri"/></a:minorFont></a:fontScheme></a:themeElements></a:theme>"#)
}

/// varyColors=0 on a pie draws every slice in the series colour.
#[test]
fn a_pie_without_varied_colours_is_one_colour() {
    let s = ser(0, 0, "", &str_cats(&["a", "b"]), &[(0, "1"), (1, "1")], 2);
    let plain = Colors { theme: &BodyTheme::default(), on_slide: false };
    let xml = chart_xml(&format!(r#"<c:pieChart><c:varyColors val="0"/>{s}</c:pieChart>"#), "");
    let m = model(&xml);
    assert_eq!(color(&group(&m).point_look(0, 0, plain)), color(&group(&m).point_look(0, 1, plain)));
    let xml = chart_xml(&format!(r#"<c:pieChart><c:varyColors val="1"/>{s}</c:pieChart>"#), "");
    let m = model(&xml);
    assert_ne!(color(&group(&m).point_look(0, 0, plain)), color(&group(&m).point_look(0, 1, plain)));
}

/// §21.2.2.121 numFmt: axis labels use the axis format, or the data's when
/// source-linked; display units divide them; date categories show as dates.
#[test]
fn axis_and_category_label_formats() {
    let s = ser(0, 0, "", "", &[(0, "0.25"), (1, "0.5")], 2);
    let with_fmt = |fmt: &str| bar("col", "clustered", &s, "").replace(
        r#"<c:majorGridlines/>"#,
        &format!(r#"<c:majorGridlines/><c:numFmt formatCode="{fmt}" sourceLinked="0"/>"#),
    );
    let m = model(&chart_xml(&with_fmt("0%"), ""));
    assert_eq!(value_label(&m, 0.5), "50%");
    let m = model(&chart_xml(&with_fmt("&quot;$&quot;#,##0_);(&quot;$&quot;#,##0)"), ""));
    assert_eq!(value_label(&m, -1500.0), "($1,500)");

    let money = ser(0, 0, "", "", &[(0, "1500000")], 1).replace("<c:formatCode>General</c:formatCode>", r##"<c:formatCode>&quot;$&quot;#,##0</c:formatCode>"##);
    let m = model(&chart_xml(&bar("col", "clustered", &money, ""), ""));
    assert_eq!(value_label(&m, 1_500_000.0), "$1,500,000", "no axis format: the data's");

    let millions = bar("col", "clustered", &money, "").replace(
        r#"<c:majorGridlines/>"#,
        r#"<c:majorGridlines/><c:numFmt formatCode="0.0" sourceLinked="0"/><c:dispUnits><c:builtInUnit val="millions"/><c:dispUnitsLbl/></c:dispUnits>"#,
    );
    let m = model(&chart_xml(&millions, ""));
    assert_eq!(value_label(&m, 1_500_000.0), "1.5");
    assert_eq!(m.planes[0].val.unit, Some((1e6, Some("Millions"))));

    // Date serials as categories, in the cache's date format.
    let dates = r#"<c:cat><c:numRef><c:f>S!A1</c:f><c:numCache><c:formatCode>mmm-yy</c:formatCode><c:ptCount val="1"/><c:pt idx="0"><c:v>45292</c:v></c:pt></c:numCache></c:numRef></c:cat>"#;
    let m = model(&chart_xml(&bar("col", "clustered", &ser(0, 0, "", dates, &[(0, "1")], 1), ""), ""));
    assert_eq!(m.planes[0].categories, vec!["Jan-24"]);
}

/// §21.2.2.38: a chart says itself where the dates of its cache count from, and an
/// element without a value says 1904.
#[test]
fn dates_of_a_chart_count_from_1904_if_it_says_so() {
    let dates = r#"<c:cat><c:numRef><c:f>S!A1</c:f><c:numCache><c:formatCode>mmm-yy</c:formatCode><c:ptCount val="1"/><c:pt idx="0"><c:v>43830</c:v></c:pt></c:numCache></c:numRef></c:cat>"#;
    let plot = bar("col", "clustered", &ser(0, 0, "", dates, &[(0, "43830")], 1), "")
        .replace("<c:majorGridlines/>", r#"<c:majorGridlines/><c:numFmt formatCode="yyyy" sourceLinked="0"/>"#);
    let xml = String::from_utf8(chart_xml(&plot, "")).unwrap();
    for (element, category, value) in [
        (r#"<c:date1904 val="1"/>"#, "Jan-24", "2024"),
        ("<c:date1904/>", "Jan-24", "2024"),
        (r#"<c:date1904 val="0"/>"#, "Dec-19", "2019"),
        ("", "Dec-19", "2019"),
    ] {
        let m = model(xml.replace("<c:chart>", &format!("{element}<c:chart>")).as_bytes());
        assert_eq!((&*m.planes[0].categories[0], &*value_label(&m, 43830.0)), (category, value), "{element}");
    }
}

/// §21.2.2.68 firstSliceAng, §21.2.2.82 holeSize, §21.2.2.61 explosion.
#[test]
fn pie_and_doughnut_geometry() {
    let s = ser(0, 0, "", &str_cats(&["a", "b"]), &[(0, "1"), (1, "1")], 2);
    let m = model(&chart_xml(&format!(r#"<c:doughnutChart><c:varyColors val="1"/>{s}<c:firstSliceAng val="90"/><c:holeSize val="75"/></c:doughnutChart>"#), ""));
    assert_eq!((group(&m).first_slice_deg, group(&m).hole), (90.0, 0.75));

    // The first slice starts at 3 o'clock after a 90° turn: its outer arc
    // begins at angle 0.
    let arcs: Vec<(f64, f64)> = painted(&chart_xml(&format!(r#"<c:pieChart><c:varyColors val="1"/>{s}<c:firstSliceAng val="90"/></c:pieChart>"#), ""))
        .into_iter()
        .filter_map(|c| match c { DrawCmd::Ellipse { start, end, .. } => Some((start, end)), _ => None })
        .collect();
    assert!(arcs[0].0.abs() < 1e-9, "starts at 3 o'clock: {arcs:?}");

    // An exploded point is pulled out of the centre.
    let exploded = s.replace("<c:val>", r#"<c:dPt><c:idx val="0"/><c:explosion val="25"/></c:dPt><c:val>"#);
    let centres: Vec<(f64, f64)> = painted(&chart_xml(&format!(r#"<c:pieChart><c:varyColors val="1"/>{exploded}</c:pieChart>"#), ""))
        .into_iter()
        .filter_map(|c| match c { DrawCmd::Ellipse { x, y, .. } => Some((x, y)), _ => None })
        .collect();
    assert!((centres[0].0 - centres[1].0).abs() > 1.0, "the first slice's centre moved: {centres:?}");
}

/// Pie-of-pie, stock and bubble charts draw as a pie, lines and a scatter.
#[test]
fn more_chart_types_draw_as_their_nearest() {
    let s = ser(0, 0, "", &str_cats(&["a", "b"]), &[(0, "1"), (1, "2")], 2);
    let of_pie = chart_xml(&format!(r#"<c:ofPieChart><c:ofPieType val="pie"/><c:varyColors val="1"/>{s}</c:ofPieChart>"#), "");
    assert_eq!(group(&model(&of_pie)).kind, ChartType::Pie);
    let stock = chart_xml(&format!(r#"<c:stockChart>{s}<c:axId val="1"/><c:axId val="2"/></c:stockChart>{AXES}"#), "");
    assert_eq!(group(&model(&stock)).kind, ChartType::Line);
    let bubble_ser = r#"<c:ser><c:idx val="0"/><c:order val="0"/><c:yVal><c:numLit><c:ptCount val="1"/><c:pt idx="0"><c:v>3</c:v></c:pt></c:numLit></c:yVal></c:ser>"#;
    let bubble = chart_xml(&format!(r#"<c:bubbleChart>{bubble_ser}<c:axId val="1"/><c:axId val="2"/></c:bubbleChart>{AXES}"#), "");
    assert_eq!(group(&model(&bubble)).kind, ChartType::Bubble);
}

// ─── Titles, letters, places ────────────────────────────────────────────────

fn named(name: &str, series: &str) -> String {
    series.replace("<c:val>", &format!("<c:tx><c:v>{name}</c:v></c:tx><c:val>"))
}

fn rich(text: &str) -> String {
    format!("<c:tx><c:rich><a:bodyPr/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></c:rich></c:tx>")
}

/// §21.2.2.210: the title of the chart stands over the plot, the title of the axis at the
/// bottom under its labels, and that of the axis at the side turned beside its labels.
#[test]
fn titles_stand_round_the_plot() {
    let s = ser(0, 0, "", &str_cats(&["North", "South"]), &[(0, "1"), (1, "2")], 2);
    let plot = bar("col", "clustered", &s, "")
        .replace(r#"<c:axPos val="b"/>"#, &format!(r#"<c:axPos val="b"/><c:title>{}</c:title>"#, rich("Region")))
        .replace("<c:majorGridlines/>", &format!("<c:majorGridlines/><c:title>{}</c:title>", rich("Tons")));
    let xml = String::from_utf8(chart_xml(&plot, "")).unwrap().replace("<c:plotArea>", &format!("<c:title>{}</c:title><c:plotArea>", rich("Harvest")));
    let all = texts(&painted(xml.as_bytes()));
    let (title, region, tons, north) = (shown(&all, "Harvest"), shown(&all, "Region"), shown(&all, "Tons"), shown(&all, "North"));
    let most = shown(&all, "2.5");
    assert!(title.y < most.y && north.y < region.y && region.y < 300.0, "{} {} {} {}", title.y, most.y, north.y, region.y);
    assert!((title.x + 30.0 - 200.0).abs() < 12.0, "in the middle of the chart: {}", title.x);
    assert_eq!((title.turn, region.turn, tons.turn), (0.0, 0.0, -90.0));
    assert!(tons.x < most.x, "beside the labels: {} {}", tons.x, most.x);
    assert!(title.font.contains("bold") && title.font.contains("18pt"), "{}", title.font);
    assert!(region.font.contains("bold") && north.font.contains("10pt"), "{} {}", region.font, north.font);
}

/// §21.2.2.7: a chart of one series that says nothing of a title has the name of the series.
#[test]
fn the_only_series_gives_a_chart_its_title() {
    let one = named("Rain", &ser(0, 0, "", "", &[(0, "1")], 1));
    let two = format!("{one}{}", named("Snow", &ser(1, 1, "", "", &[(0, "2")], 1)));
    let title = |series: &str, head: &str| {
        let xml = String::from_utf8(chart_xml(&bar("col", "clustered", series, ""), "")).unwrap().replace("<c:plotArea>", &format!("{head}<c:plotArea>"));
        texts(&painted(xml.as_bytes())).into_iter().find(|text| text.font.contains("bold")).map(|text| text.text)
    };
    assert_eq!(title(&one, "").as_deref(), Some("Rain"));
    assert_eq!(title(&one, "<c:title/>").as_deref(), Some("Rain"));
    assert_eq!(title(&one, r#"<c:autoTitleDeleted val="1"/>"#), None);
    assert_eq!(title(&two, ""), None, "of two series neither");
    assert_eq!(title(&two, "<c:title/>").as_deref(), Some("Chart Title"));
    let cell = r#"<c:title><c:tx><c:strRef><c:f>S!A1</c:f><c:strCache><c:ptCount val="1"/><c:pt idx="0"><c:v>Of a cell</c:v></c:pt></c:strCache></c:strRef></c:tx></c:title>"#;
    assert_eq!(title(&two, cell).as_deref(), Some("Of a cell"));
}

/// §21.2.2.216: the letters of a part look as it says, else as the chart says. The first
/// paragraph of a title has its look in `a:defRPr`.
#[test]
fn letters_look_as_the_file_has_them() {
    let s = ser(0, 0, "", &str_cats(&["North"]), &[(0, "1")], 1);
    let props = |size: u32, more: &str| format!(r#"<c:txPr><a:bodyPr/><a:p><a:pPr><a:defRPr sz="{size}">{more}</a:defRPr></a:pPr></a:p></c:txPr>"#);
    let red = r#"<a:solidFill><a:srgbClr val="FF0000"/></a:solidFill>"#;
    let plot = bar("col", "clustered", &s, "").replace(r#"<c:axPos val="b"/>"#, &format!(r#"<c:axPos val="b"/>{}"#, props(1500, red)));
    let title = r#"<c:title><c:tx><c:rich><a:bodyPr/><a:p><a:pPr><a:defRPr sz="1200" b="0"/></a:pPr><a:r><a:t>Small</a:t></a:r></a:p></c:rich></c:tx></c:title><c:plotArea>"#;
    let xml = String::from_utf8(chart_xml(&plot, "")).unwrap().replace("<c:plotArea>", title).replace("</c:chart>", &format!("</c:chart>{}", props(1200, "")));
    let cmds = painted(xml.as_bytes());
    let all = texts(&cmds);
    let font = |text: &str| shown(&all, text).font.clone();
    assert!(font("North").contains("15pt"), "{}", font("North"));
    assert!(font("0").contains("12pt"), "{}", font("0"));
    assert!(font("Small").contains("12pt") && !font("Small").contains("bold"), "{}", font("Small"));
    assert!(cmds.iter().any(|cmd| matches!(cmd, DrawCmd::SetFillStyle(color) if color.eq_ignore_ascii_case("#ff0000"))));
}

/// §21.2.2.104: a part stands where the file has it.
#[test]
fn a_manual_layout_places_the_plot_the_title_and_the_legend() {
    let at = |inner: &str, x: f64, y: f64, w: f64, h: f64| format!(
        r#"<c:layout><c:manualLayout>{inner}<c:xMode val="edge"/><c:yMode val="edge"/><c:x val="{x}"/><c:y val="{y}"/><c:w val="{w}"/><c:h val="{h}"/></c:manualLayout></c:layout>"#
    );
    let s = named("Rain", &ser(0, 0, "", "", &[(0, "1")], 1));
    let ground = r#"<c:spPr><a:solidFill><a:srgbClr val="ABCDEF"/></a:solidFill></c:spPr>"#;
    let plot = format!("{}{}{ground}", at(r#"<c:layoutTarget val="inner"/>"#, 0.25, 0.5, 0.5, 0.25), bar("col", "clustered", &s, ""));
    let legend = format!(r#"<c:legend><c:legendPos val="r"/>{}</c:legend>"#, at("", 0.75, 0.1, 0.2, 0.1));
    let title = format!("<c:title>{}{}</c:title><c:plotArea>", rich("Here"), at("", 0.1, 0.2, 0.0, 0.0));
    let xml = String::from_utf8(chart_xml(&plot, &legend)).unwrap().replace("<c:plotArea>", &title);
    let cmds = painted(xml.as_bytes());
    assert!(
        cmds.iter().any(|cmd| matches!(cmd, DrawCmd::FillRect { x, y, w, h } if [x - 100.0, y - 150.0, w - 200.0, h - 75.0].iter().all(|d| d.abs() < 1e-6))),
        "the plot has the box of the file"
    );
    let all = texts(&cmds);
    let (title, rain) = (shown(&all, "Here"), shown(&all, "Rain"));
    assert!((title.x - 40.0).abs() < 2.0 && (60.0..90.0).contains(&title.y), "{} {}", title.x, title.y);
    assert!((300.0..380.0).contains(&rain.x) && (30.0..60.0).contains(&rain.y), "{} {}", rain.x, rain.y);
}

/// Names of categories that have no room side by side turn, and none is lost in the next one.
#[test]
fn long_names_of_categories_turn() {
    let names = ["Mississippi", "Massachusetts", "Pennsylvania", "Connecticut", "Washington", "Minnesota", "Louisiana", "California"];
    let pts: Vec<(u32, &str)> = (0..8).map(|i| (i, "1")).collect();
    let turned = |names: &[&str]| {
        let s = ser(0, 0, "", &str_cats(names), &pts, 8);
        let all = texts(&painted(&chart_xml(&bar("col", "clustered", &s, ""), "")));
        names.iter().map(|name| shown(&all, name).turn).collect::<Vec<_>>()
    };
    assert_eq!(turned(&names), [-45.0; 8]);
    assert_eq!(turned(&["a", "b", "c", "d", "e", "f", "g", "h"]), [0.0; 8]);
}

/// The fonts that a document asks for have those of its charts among them.
#[test]
fn the_fonts_of_charts_are_asked_for() {
    let s = ser(0, 0, "", &str_cats(&["Nord"]), &[(0, "1")], 1);
    let title = r#"<c:title><c:tx><c:rich><a:bodyPr/><a:p><a:r><a:rPr><a:latin typeface="Georgia"/><a:ea typeface="Batang"/></a:rPr><a:t>One</a:t></a:r><a:r><a:rPr><a:latin typeface="+mj-lt"/></a:rPr><a:t>two</a:t></a:r></a:p></c:rich></c:tx></c:title><c:plotArea>"#;
    let xml = String::from_utf8(chart_xml(&bar("col", "clustered", &s, ""), "")).unwrap().replace("<c:plotArea>", title);
    let families = |xml: &str| {
        let mut charts = Charts::default();
        charts.insert("a".to_owned(), part(xml.as_bytes()));
        charts.font_families(&theme())
    };
    assert_eq!(families(&xml), ["Georgia", "Cambria", "Calibri"]);
    for north in ["北", "&#x5317;", "<![CDATA[北]]>"] {
        assert!(families(&xml.replace("Nord", north)).contains(&"Batang".to_owned()), "{north}");
    }
    assert_eq!(families(&xml.replace("Georgia", "Ge&#111;rgia &amp; Co"))[0], "Georgia & Co");
}

/// A chart that is painted again is not laid out again, unless its frame or the fonts changed.
#[test]
fn a_chart_is_laid_out_once_for_its_size() {
    let mut charts = Charts::default();
    charts.insert("a".to_owned(), part(&chart_xml(&bar("col", "clustered", &ser(0, 0, "", "", &[(0, "1")], 1), ""), "")));
    let (fonts, theme) = (fonts(), BodyTheme::default());
    let with = ChartPaint { charts: &charts, fonts: &fonts, theme: &theme, on_slide: false };
    let laid = |size| with.drawn("a", size).expect("a chart");
    let first = laid((400.0, 300.0));
    assert!(Rc::ptr_eq(&first, &laid((400.0, 300.0))));
    assert!(!Rc::ptr_eq(&first, &laid((200.0, 300.0))));
    let first = laid((400.0, 300.0));
    charts.forget_layouts();
    assert!(!Rc::ptr_eq(&first, &laid((400.0, 300.0))));
}

// ─── Charts of any size ─────────────────────────────────────────────────────

/// How many marks a chart draws.
fn marks_of(plot: &str, head: &str) -> usize {
    let xml = String::from_utf8(chart_xml(plot, "<c:legend/>")).unwrap().replace("<c:plotArea>", &format!("{head}<c:plotArea>"));
    let (fonts, theme) = (fonts(), BodyTheme::default());
    let with = ChartPaint { charts: &Charts::default(), fonts: &fonts, theme: &theme, on_slide: false };
    draw(xml.as_bytes(), (400.0, 300.0), &with).map_or(0, |drawn| drawn.marks.len())
}

/// However many points, series and letters a chart has, it draws no more than can be seen.
#[test]
fn a_chart_of_any_size_is_drawn_in_bounds() {
    let many: Vec<(u32, String)> = (0..100_000).map(|i| (i, (i % 977).to_string())).collect();
    let many: Vec<(u32, &str)> = many.iter().map(|(i, v)| (*i, v.as_str())).collect();
    let long = ser(0, 0, "", "", &many, 100_000);
    assert!(marks_of(&bar("col", "clustered", &long, ""), "") < 2_000);
    assert!(marks_of(&line(&long, ""), "") < 10_000);
    let crowd: String = (0..5_000).map(|i| ser(i, i, "", "", &[(0, "1"), (1, "2")], 2)).collect();
    assert!(marks_of(&bar("col", "clustered", &crowd, ""), "") <= marks::MAX_MARKS);
    let title = format!("<c:title>{}</c:title>", rich(&"word ".repeat(200_000)));
    assert!(marks_of(&bar("col", "clustered", &ser(0, 0, "", "", &[(0, "1")], 1), ""), &title) > 0);
}

/// Limits, units and values that no axis can have leave a chart that can be drawn.
#[test]
fn an_axis_of_any_numbers_is_drawn() {
    for value in ["1e-300", "1e300", "NaN", "INF", "-1e308", "0"] {
        for own in ["", r#"<c:max val="1e-300"/>"#, r#"<c:max val="-5"/><c:min val="5"/>"#, r#"<c:logBase val="10"/>"#, r#"<c:logBase val="1.0000001"/>"#, r#"<c:min val="NaN"/>"#] {
            for unit in ["", r#"<c:majorUnit val="1e-300"/>"#, r#"<c:majorUnit val="0"/>"#] {
                let s = ser(0, 0, "", "", &[(0, value), (1, "1")], 2);
                let plot = bar("col", "clustered", &s, "").replace(r#"<c:valAx><c:axId val="2"/><c:scaling>"#, &format!(r#"<c:valAx><c:axId val="2"/><c:scaling>{own}"#)).replace(r#"<c:crossAx val="1"/></c:valAx>"#, &format!(r#"<c:crossAx val="1"/>{unit}</c:valAx>"#));
                let marks = marks_of(&plot, "");
                assert!((1..5_000).contains(&marks), "{value} {own} {unit}: {marks}");
            }
        }
    }
}

// ─── Data labels ────────────────────────────────────────────────────────────

/// `series` with data labels, `labels` being what `c:dLbls` holds.
fn labelled(series: &str, labels: &str) -> String {
    series.replacen("<c:val>", &format!("<c:dLbls>{labels}</c:dLbls><c:val>"), 1)
}

fn pie(series: &str) -> Vec<u8> {
    chart_xml(&format!(r#"<c:pieChart><c:varyColors val="1"/>{series}</c:pieChart>"#), "")
}

/// The words of all texts of a chart in one line each.
fn words(xml: &[u8]) -> Vec<String> {
    texts(&painted(xml)).into_iter().map(|text| text.text).collect()
}

/// §21.2.2.47, §21.2.2.49: a label says what its flags ask for, in this order, with the file's
/// separator, and a point can have none, another one or words of its own.
#[test]
fn labels_say_what_the_file_asks_for() {
    let s = named("Rain", &ser(0, 0, "", &str_cats(&["Mon", "Tue"]), &[(0, "1.5"), (1, "4.5")], 2));
    let on = |names: &[&str], more: &str| labelled(&s, &(names.iter().map(|name| format!(r#"<c:{name} val="1"/>"#)).collect::<String>() + more));
    let has = |series: &str, wanted: &[&str]| {
        let all = words(&pie(series));
        assert!(wanted.iter().all(|text| all.iter().any(|own| own == text)), "{wanted:?} in {all:?}");
    };
    has(&on(&["showVal"], ""), &["1.5", "4.5"]);
    has(&on(&["showSerName", "showCatName", "showVal", "showPercent"], ""), &["Rain, Mon, 1.5, 25%", "Rain, Tue, 4.5, 75%"]);
    has(&on(&["showCatName", "showVal"], "<c:separator>; </c:separator>"), &["Mon; 1.5"]);
    has(&on(&["showCatName", "showPercent"], ""), &["Mon", "25%", "Tue", "75%"]);
    has(&on(&["showVal"], r#"<c:numFmt formatCode="0.00" sourceLinked="0"/>"#), &["1.50", "4.50"]);
    has(&on(&["showPercent"], r#"<c:numFmt formatCode="0.0%" sourceLinked="0"/>"#), &["25.0%", "75.0%"]);
    let own = |label: &str| format!(r#"<c:dLbl><c:idx val="1"/>{label}</c:dLbl><c:showVal val="1"/>"#);
    let gone = words(&pie(&labelled(&s, &own("<c:delete/>"))));
    assert!(gone.contains(&"1.5".to_owned()) && !gone.contains(&"4.5".to_owned()), "{gone:?}");
    has(&labelled(&s, &own(r#"<c:showVal val="0"/><c:showCatName val="1"/>"#)), &["1.5", "Tue"]);
    has(&labelled(&s, &own(&rich("Wet"))), &["1.5", "Wet"]);
    let field = r#"<c:tx><c:rich><a:bodyPr/><a:p><a:fld id="{0}" type="CATEGORYNAME"><a:t>[CATEGORY NAME]</a:t></a:fld><a:r><a:t>!</a:t></a:r></a:p></c:rich></c:tx>"#;
    let all = words(&pie(&labelled(&s, &own(field)))).concat();
    assert!(all.contains("Tue!") && !all.contains('['), "{all}");
    assert_eq!(words(&pie(&labelled(&s, r#"<c:showVal val="0"/>"#))).iter().filter(|text| *text == "1.5").count(), 0);
    // The labels of the group are those of a series without its own.
    let of_group = chart_xml(&format!(r#"<c:pieChart>{s}<c:dLbls><c:showVal val="1"/></c:dLbls></c:pieChart>"#), "");
    assert!(words(&of_group).contains(&"4.5".to_owned()));
}

/// §21.2.3.11: where a label stands by its bar, by its point and by its slice.
#[test]
fn labels_stand_by_their_points() {
    let s = ser(0, 0, "", "", &[(0, "7.25"), (1, "-7.5")], 2);
    let at = |plot: &str, text: &str| {
        let all = texts(&painted(&chart_xml(plot, "")));
        let own = shown(&all, text);
        (own.x, own.y)
    };
    let with = |at: &str| labelled(&s, &format!(r#"{at}<c:showVal val="1"/>"#));
    let place = |name: &str| with(&format!(r#"<c:dLblPos val="{name}"/>"#));
    // Columns: past the end by itself, then within, in the middle, at the foot.
    let column = |series: &str, text: &str| at(&bar("col", "clustered", series, ""), text).1;
    let heights = [with(""), place("outEnd"), place("inEnd"), place("ctr"), place("inBase")].map(|series| column(&series, "7.25"));
    assert!(heights[0] == heights[1] && heights[1] < heights[2] && heights[2] < heights[3] && heights[3] < heights[4], "{heights:?}");
    assert!(column(&place("outEnd"), "-7.5") > column(&place("inEnd"), "-7.5"), "under a bar that goes down");
    assert_eq!(at(&bar("col", "stacked", &with(""), ""), "7.25"), at(&bar("col", "stacked", &place("ctr"), ""), "7.25"));
    // Horizontal bars: to the right.
    let across = [place("outEnd"), place("inEnd"), place("inBase")].map(|series| at(&bar("bar", "clustered", &series, ""), "7.25").0);
    assert!(across[0] > across[1] && across[1] > across[2], "{across:?}");
    // Points of a line: right of them by itself.
    let point = |name: &str| at(&line(&place(name), ""), "7.25");
    let [l, r, t, b, ctr] = ["l", "r", "t", "b", "ctr"].map(point);
    assert!(l.0 < ctr.0 && ctr.0 < r.0 && t.1 < ctr.1 && ctr.1 < b.1, "{l:?} {r:?} {t:?} {b:?}");
    assert_eq!(at(&line(&with(""), ""), "7.25"), r);
}

/// Labels round a pie have room beside it, and those of thin slices do not lie on each other.
#[test]
fn labels_of_a_pie_have_room() {
    let values: Vec<(u32, &str)> = [(0, "970")].into_iter().chain((1..11).map(|i| (i, "3"))).collect();
    let s = ser(0, 0, "", &str_cats(&["Most", "b1", "b2", "b3", "b4", "b5", "b6", "b7", "b8", "b9", "b10"]), &values, 11);
    let all = texts(&painted(&pie(&labelled(&s, r#"<c:dLblPos val="bestFit"/><c:showCatName val="1"/>"#))));
    let mut heights: Vec<f64> = (1..11).map(|i| shown(&all, &format!("b{i}")).y).collect();
    heights.sort_by(f64::total_cmp);
    assert!(heights.windows(2).all(|pair| pair[1] - pair[0] > 12.0), "{heights:?}");
    assert!(all.iter().all(|text| (0.0..400.0).contains(&text.x) && (0.0..=300.0).contains(&text.y)));
    let radius = |series: &str| painted(&pie(series)).iter().fold(0.0, |most: f64, cmd| match cmd {
        DrawCmd::Ellipse { rx, .. } => most.max(*rx),
        _ => most,
    });
    let two = ser(0, 0, "", &str_cats(&["a", "b"]), &[(0, "1"), (1, "1")], 2);
    let round = labelled(&two, r#"<c:dLblPos val="outEnd"/><c:showVal val="1"/>"#);
    assert!(radius(&round) <= radius(&two));
    // A label that the file has moved stands so far from its own place.
    let moved = |x: f64| {
        let own = format!(r#"<c:dLbl><c:idx val="0"/><c:layout><c:manualLayout><c:x val="{x}"/><c:y val="0"/></c:manualLayout></c:layout><c:showCatName val="1"/></c:dLbl><c:showCatName val="1"/>"#);
        shown(&texts(&painted(&pie(&labelled(&two, &own)))), "a").x
    };
    assert!((moved(-0.25) - moved(0.0) + 100.0).abs() < 1e-6);
}

/// A chart draws a number of labels that can be read, however many points it has.
#[test]
fn a_chart_has_a_limit_of_labels() {
    let many: Vec<(u32, String)> = (0..100_000).map(|i| (i, (i % 977 + 1).to_string())).collect();
    let many: Vec<(u32, &str)> = many.iter().map(|(i, v)| (*i, v.as_str())).collect();
    let s = labelled(&ser(0, 0, "", "", &many, 100_000), r#"<c:showVal val="1"/>"#);
    assert!((2_000..12_000).contains(&marks_of(&line(&s, ""), "")));
    let slices = format!("<c:pieChart>{s}</c:pieChart>");
    assert!(marks_of(&slices, "") < 20_000);
}

// ─── Several groups, axes ───────────────────────────────────────────────────

/// An axis: its element, its number, what it holds beside the usual, and the axis it crosses.
fn axis(kind: &str, id: u32, inner: &str, other: u32) -> String {
    format!(r#"<c:{kind}><c:axId val="{id}"/><c:scaling/><c:axPos val="b"/>{inner}<c:crossAx val="{other}"/></c:{kind}>"#)
}

/// A group of `kind` on the axes `ids`.
fn group_on(kind: &str, head: &str, series: &str, ids: [u32; 2]) -> String {
    format!(r#"<c:{kind}>{head}{series}<c:axId val="{}"/><c:axId val="{}"/></c:{kind}>"#, ids[0], ids[1])
}

/// §21.2.2.145: a plot shows all of its groups, and each on its own axes. The second axis of the
/// values stands at the right, where `c:crosses` has it, with its own scale and its title beyond
/// its labels.
#[test]
fn groups_are_drawn_on_their_own_axes() {
    let bars = named("Rain", &ser(0, 0, "", &str_cats(&["Jan", "Feb"]), &[(0, "10"), (1, "40")], 2));
    let points = named("Heat", &ser(1, 1, "", &str_cats(&["Jan", "Feb"]), &[(0, "1000"), (1, "4000")], 2));
    let head = r#"<c:barDir val="col"/><c:grouping val="clustered"/>"#;
    let title = format!("<c:title>{}</c:title>", rich("Degrees"));
    let plot = [
        group_on("barChart", head, &bars, [1, 2]),
        group_on("lineChart", r#"<c:grouping val="standard"/>"#, &points, [3, 4]),
        axis("catAx", 1, "", 2),
        axis("valAx", 2, "", 1),
        axis("valAx", 4, &format!(r#"{title}<c:crosses val="max"/>"#), 3),
        axis("catAx", 3, r#"<c:delete val="1"/>"#, 4),
    ].concat();
    let cmds = painted(&chart_xml(&plot, "<c:legend/>"));
    let all = texts(&cmds);
    let (own, second) = (shown(&all, "40"), shown(&all, "4000"));
    assert!(own.x < 40.0 && second.x > 200.0, "{} {}", own.x, second.x);
    assert_eq!(all.iter().filter(|text| text.text == "Jan").count(), 1, "the other axis of the categories is deleted");
    assert!(shown(&all, "Degrees").x > second.x);
    assert!(shown(&all, "Rain").y < shown(&all, "Heat").y, "both are in the legend");
    // The point of 4000 is as high as the bar of 40.
    let top = cmds.iter().filter_map(|cmd| match cmd { DrawCmd::FillRect { y, w, h, .. } if *w < 200.0 && *h > 20.0 => Some(*y), _ => None }).fold(300.0, f64::min);
    let marker = cmds.iter().filter_map(|cmd| match cmd { DrawCmd::Ellipse { y, .. } => Some(*y), _ => None }).fold(300.0, f64::min);
    assert!((top - marker).abs() < 0.01, "{top} {marker}");
    // The copy has the series of both.
    let copied = copy_data(&chart_xml(&plot, "")).expect("data");
    assert_eq!(copied.series.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["Rain", "Heat"]);
}

/// §21.2.2.33, §21.2.2.34, §21.2.2.207: an axis stands where it crosses the other one, and its
/// labels beside it or at the side that the file names.
#[test]
fn axes_and_their_labels_stand_where_the_file_has_them() {
    let s = ser(0, 0, "", &str_cats(&["Jan", "Feb", "Mar"]), &[(0, "-10"), (1, "10"), (2, "10")], 3);
    let at = |cat: &str, val: &str| {
        let plot = group_on("barChart", r#"<c:barDir val="col"/>"#, &s, [1, 2]) + &axis("catAx", 1, cat, 2) + &axis("valAx", 2, val, 1);
        let all = texts(&painted(&chart_xml(&plot, "")));
        let (jan, feb, zero, least, most) = (shown(&all, "Jan"), shown(&all, "Feb"), shown(&all, "0"), shown(&all, "-15"), shown(&all, "15"));
        ((jan.y, least.y, zero.y, most.y), (zero.x, jan.x, feb.x))
    };
    let ((names, least, zero, _), (values, first, _)) = at("", "");
    assert!(names > zero && names < least && values < first, "under the line of 0");
    let ((names, least, ..), _) = at(r#"<c:tickLblPos val="low"/>"#, "");
    assert!(names > least);
    let ((names, _, _, most), _) = at(r#"<c:tickLblPos val="high"/>"#, "");
    assert!(names < most);
    let ((names, _, _, most), _) = at(r#"<c:crosses val="max"/>"#, "");
    assert!(names < most);
    let ((names, least, zero, _), _) = at(r#"<c:crossesAt val="-5"/>"#, "");
    assert!(names > zero && names < least);
    let (_, (values, first, second)) = at("", r#"<c:crossesAt val="2"/>"#);
    assert!(first < values && values < second, "between the first category and the second: {first} {values} {second}");
    let (_, (values, _, second)) = at("", r#"<c:crosses val="max"/>"#);
    assert!(values > second);
}

/// §21.2.2.101, §21.2.2.32: the steps of an axis have marks, by themselves outside of the plot.
/// Those of the categories stand between them, or on them if the values cross there.
#[test]
fn axes_have_marks_at_their_steps() {
    let s = ser(0, 0, "", "", &[(0, "1"), (1, "2"), (2, "3")], 3);
    // The short upright lines, by where they are across.
    let marks = |cat: &str, val: &str| -> Vec<f64> {
        let plot = group_on("lineChart", "", &s, [1, 2]) + &axis("catAx", 1, cat, 2) + &axis("valAx", 2, val, 1);
        let cmds = painted(&chart_xml(&plot, ""));
        cmds.windows(2).filter_map(|pair| match pair {
            [DrawCmd::MoveTo { x, y }, DrawCmd::LineTo { x: to, y: down }] if x == to && (down - y).abs() < 10.0 => Some(*x),
            _ => None,
        }).collect()
    };
    let between = marks("", "");
    assert_eq!(between.len(), 4, "{between:?}");
    let on = marks("", r#"<c:crossBetween val="midCat"/>"#);
    assert_eq!(on.len(), 3, "{on:?}");
    assert!(marks(r#"<c:majorTickMark val="none"/>"#, "").is_empty());
    assert_eq!(marks(r#"<c:tickMarkSkip val="3"/>"#, "").len(), 2);
}

fn days(serials: &[u32]) -> String {
    let pts: String = serials.iter().enumerate().map(|(i, v)| format!(r#"<c:pt idx="{i}"><c:v>{v}</c:v></c:pt>"#)).collect();
    format!(r#"<c:cat><c:numRef><c:f>S!A1</c:f><c:numCache><c:formatCode>m/d/yyyy</c:formatCode><c:ptCount val="{}"/>{pts}</c:numCache></c:numRef></c:cat>"#, serials.len())
}

/// §21.2.2.39: the points of an axis of dates stand as far from each other as their dates are, and
/// its labels are dates at even steps.
#[test]
fn an_axis_of_dates_has_room_for_the_days_between() {
    let drawn = |serials: &[u32], inner: &str| {
        let values: Vec<(u32, &str)> = (0..serials.len() as u32).map(|i| (i, "1")).collect();
        let s = ser(0, 0, "", &days(serials), &values, serials.len() as u32);
        let plot = group_on("lineChart", r#"<c:marker val="1"/>"#, &s, [1, 2]) + &axis("dateAx", 1, "", 2).replace("</c:dateAx>", &format!("{inner}</c:dateAx>")) + &axis("valAx", 2, "", 1);
        let cmds = painted(&chart_xml(&plot, ""));
        let points: Vec<f64> = cmds.iter().filter_map(|cmd| match cmd { DrawCmd::Ellipse { x, .. } => Some(*x), _ => None }).collect();
        (points, texts(&cmds).into_iter().map(|text| text.text).collect::<Vec<_>>())
    };
    // The 1st, the 2nd and the 5th of January 2024.
    let (points, names) = drawn(&[45292, 45293, 45296], "");
    assert!(((points[2] - points[1]) / (points[1] - points[0]) - 3.0).abs() < 1e-6, "{points:?}");
    assert!(names.contains(&"1/3/2024".to_owned()), "a day without a point: {names:?}");
    // The first of four months stand evenly, though the months are not as long.
    let (points, names) = drawn(&[45292, 45323, 45352, 45383], "");
    assert!((points[1] - points[0] - points[2] + points[1]).abs() < 1e-6, "{points:?}");
    assert!(names.contains(&"3/1/2024".to_owned()), "{names:?}");
    let (_, names) = drawn(&[45292, 45323, 45352, 45383], r#"<c:majorUnit val="2"/><c:majorTimeUnit val="months"/>"#);
    assert!(names.contains(&"3/1/2024".to_owned()) && !names.contains(&"2/1/2024".to_owned()), "{names:?}");
}

/// The values of a radar chart stand beside its first spoke, and its style fills it or marks it.
#[test]
fn a_radar_has_values_and_its_style() {
    let s = ser(0, 0, "", &str_cats(&["a", "b", "c"]), &[(0, "1"), (1, "2"), (2, "3")], 3);
    let radar = |style: &str| painted(&chart_xml(&(group_on("radarChart", &format!(r#"<c:radarStyle val="{style}"/>"#), &s, [1, 2]) + AXES), ""));
    let marked = radar("marker");
    let all = texts(&marked);
    assert!(shown(&all, "3").x < 200.0);
    let count = |cmds: &[DrawCmd], is: fn(&DrawCmd) -> bool| cmds.iter().filter(|cmd| is(cmd)).count();
    let is_marker = |cmd: &DrawCmd| matches!(cmd, DrawCmd::Ellipse { .. });
    assert_eq!((count(&marked, is_marker), count(&radar("standard"), is_marker)), (3, 0));
    let is_fill = |cmd: &DrawCmd| matches!(cmd, DrawCmd::Fill);
    assert!(count(&radar("filled"), is_fill) > count(&radar("standard"), is_fill));
}

/// Dates and axes of any numbers leave a chart that can be drawn.
#[test]
fn dates_and_crossings_of_any_numbers_are_drawn() {
    for serials in [vec![0, 2_958_465], vec![60, 60], vec![4_000_000_000, 1], vec![45292]] {
        let values: Vec<(u32, &str)> = (0..serials.len() as u32).map(|i| (i, "1")).collect();
        let s = ser(0, 0, "", &days(&serials), &values, serials.len() as u32);
        for unit in ["", r#"<c:majorUnit val="1"/><c:majorTimeUnit val="days"/>"#, r#"<c:baseTimeUnit val="years"/><c:majorUnit val="1e9"/>"#, r#"<c:majorUnit val="999999"/><c:majorTimeUnit val="years"/>"#] {
            for at in ["1e300", "-1e300", "NaN", "0"] {
                let plot = group_on("barChart", r#"<c:barDir val="col"/>"#, &s, [1, 2])
                    + &axis("dateAx", 1, &format!(r#"<c:crossesAt val="{at}"/>"#), 2).replace("</c:dateAx>", &format!("{unit}</c:dateAx>"))
                    + &axis("valAx", 2, &format!(r#"<c:crossesAt val="{at}"/>"#), 1);
                let marks = marks_of(&plot, "");
                assert!((1..10_000).contains(&marks), "{serials:?} {unit} {at}: {marks}");
            }
        }
    }
    // As many groups as there can be, each with axes of its own.
    let many: String = (0..2_000).map(|i| group_on("lineChart", "", &ser(i, i, "", "", &[(0, "1")], 1), [2 * i, 2 * i + 1]) + &axis("catAx", 2 * i, "", 2 * i + 1) + &axis("valAx", 2 * i + 1, "", 2 * i)).collect();
    assert!(marks_of(&many, "") < 50_000);
}

// ─── Points and bubbles ─────────────────────────────────────────────────────

fn literal(tag: &str, values: &[&str]) -> String {
    let pts: String = values.iter().enumerate().map(|(i, v)| format!(r#"<c:pt idx="{i}"><c:v>{v}</c:v></c:pt>"#)).collect();
    format!(r#"<c:{tag}><c:numLit><c:formatCode>General</c:formatCode><c:ptCount val="{}"/>{pts}</c:numLit></c:{tag}>"#, values.len())
}

/// A scatter or bubble chart of one series, which has `values`, with `inner` in its axis across.
fn points(kind: &str, head: &str, values: &str, tail: &str, inner: &str) -> Vec<DrawCmd> {
    let s = format!(r#"<c:ser><c:idx val="0"/><c:order val="0"/>{values}</c:ser>{tail}"#);
    let upright = axis("valAx", 2, "", 1).replace(r#"val="b""#, r#"val="l""#);
    painted(&chart_xml(&(group_on(kind, head, &s, [1, 2]) + &axis("valAx", 1, "", 2).replace("<c:scaling/>", inner) + &upright), ""))
}

/// The circles of a chart: where their middles are across, and how wide they are.
fn circles(cmds: &[DrawCmd]) -> Vec<(f64, f64)> {
    cmds.iter().filter_map(|cmd| match cmd { DrawCmd::Ellipse { x, rx, .. } => Some((*x, *rx)), _ => None }).collect()
}

/// A point of a scatter chart stands at its two values, on a scale each.
#[test]
fn points_stand_at_their_first_values() {
    let drawn = |xs: &[&str], scaling: &str| {
        let values = literal("xVal", xs) + &literal("yVal", &["1", "2", "3"]);
        points("scatterChart", r#"<c:scatterStyle val="lineMarker"/>"#, &values, "", &format!("<c:scaling>{scaling}</c:scaling>"))
    };
    let ratio = |xs: &[&str], scaling: &str| {
        let at: Vec<f64> = circles(&drawn(xs, scaling)).iter().map(|(x, _)| *x).collect();
        (at[2] - at[1]) / (at[1] - at[0])
    };
    assert!((ratio(&["1", "2", "10"], "") - 8.0).abs() < 1e-6);
    let all = texts(&drawn(&["1", "2", "10"], ""));
    assert!(shown(&all, "12").x > shown(&all, "0").x + 200.0, "even steps from 0 to 12");
    assert!((ratio(&["1", "10", "1000"], r#"<c:logBase val="10"/>"#) - 2.0).abs() < 1e-6);
    let down = circles(&drawn(&["1", "2", "10"], r#"<c:orientation val="maxMin"/>"#));
    assert!(down[0].0 > down[2].0);
    // First values that are no numbers count from 1.
    assert!((ratio(&["a", "b", "c"], "") - 1.0).abs() < 1e-6);
    // One that is missing costs its own point.
    assert_eq!(circles(&drawn(&["1", "", "3"], "")).len(), 2);
}

/// §21.2.2.162: the style of a scatter chart says what a series has that says nothing itself.
#[test]
fn a_scatter_chart_has_lines_and_markers_by_its_style() {
    let of = |style: &str, own: &str| {
        let values = own.to_owned() + &literal("xVal", &["1", "2", "3"]) + &literal("yVal", &["1", "3", "2"]);
        let cmds = points("scatterChart", &format!(r#"<c:scatterStyle val="{style}"/>"#), &values, "", "<c:scaling/>");
        // The line of a series is 2.25 points wide.
        let has_line = cmds.iter().any(|cmd| matches!(cmd, DrawCmd::SetLineWidth(3.0)));
        (has_line, cmds.iter().any(|cmd| matches!(cmd, DrawCmd::BezierCurveTo { .. })), circles(&cmds).len())
    };
    assert_eq!(of("lineMarker", ""), (true, false, 3));
    assert_eq!(of("marker", ""), (false, false, 3));
    assert_eq!(of("line", ""), (true, false, 0));
    assert_eq!(of("smoothMarker", ""), (true, true, 3));
    let own = r#"<c:spPr><a:ln w="28575"><a:solidFill><a:srgbClr val="00FF00"/></a:solidFill></a:ln></c:spPr>"#;
    assert_eq!(of("marker", own), (true, false, 3), "a line of its own");
}

/// §21.2.2.20: bubbles are as large as their sizes, by area or by width. Those below 0 show only
/// where the file says so.
#[test]
fn bubbles_have_their_sizes() {
    let drawn = |tail: &str| {
        let values = literal("xVal", &["1", "2", "3"]) + &literal("yVal", &["1", "3", "2"]) + &literal("bubbleSize", &["4", "1", "-1"]);
        points("bubbleChart", "", &format!(r#"<c:dLbls><c:showBubbleSize val="1"/></c:dLbls>{values}"#), tail, "<c:scaling/>")
    };
    let sizes = |tail: &str| circles(&drawn(tail)).iter().map(|(_, r)| *r).collect::<Vec<_>>();
    let by_area = sizes("");
    assert_eq!(by_area.len(), 2);
    assert!((by_area[0] / by_area[1] - 2.0).abs() < 1e-6, "{by_area:?}");
    let by_width = sizes(r#"<c:sizeRepresents val="w"/>"#);
    assert!((by_width[0] / by_width[1] - 4.0).abs() < 1e-6, "{by_width:?}");
    let half = sizes(r#"<c:bubbleScale val="50"/>"#);
    assert!((by_area[0] / half[0] - 2.0).abs() < 1e-6, "{half:?}");
    assert_eq!(sizes(r#"<c:showNegBubbles val="1"/>"#).len(), 3);
    assert!(texts(&drawn("")).iter().any(|text| text.text == "4"), "the label of the largest one");
}

/// First values of any numbers leave a chart that can be drawn.
#[test]
fn points_of_any_numbers_are_drawn() {
    for xs in [["1e-300", "1e300", "NaN"], ["INF", "-INF", "NaN"], ["0", "0", "0"], ["-1e308", "1e308", "1"]] {
        for own in ["", r#"<c:logBase val="10"/>"#, r#"<c:max val="1e-300"/>"#, r#"<c:min val="1e300"/>"#] {
            for kind in ["scatterChart", "bubbleChart"] {
                let values = literal("xVal", &xs) + &literal("yVal", &["1", "3", "2"]) + if kind == "bubbleChart" { literal("bubbleSize", &xs) } else { String::new() }.as_str();
                let count = points(kind, "", &values, "", &format!("<c:scaling>{own}</c:scaling>")).len();
                assert!((1..50_000).contains(&count), "{xs:?} {own}: {count}");
            }
        }
    }
}

// ─── Trend lines, error bars, lines between points ──────────────────────────

/// The words of a text that are in one line, as far as `texts` has them apart.
fn said(cmds: &[DrawCmd]) -> String {
    texts(cmds).iter().map(|text| text.text.as_str()).collect::<Vec<_>>().concat()
}

/// A scatter chart of one series, with `more` in it.
fn with_trend(xs: &[&str], ys: &[&str], more: &str) -> Vec<DrawCmd> {
    points("scatterChart", r#"<c:scatterStyle val="marker"/>"#, &(more.to_owned() + &literal("xVal", xs) + &literal("yVal", ys)), "<c:x/>", "<c:scaling/>")
}

fn trend(kind: &str, more: &str) -> String {
    format!(r#"<c:trendline><c:spPr><a:ln w="38100"><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></a:ln></c:spPr><c:trendlineType val="{kind}"/>{more}</c:trendline>"#)
}

const EQUATION: &str = r#"<c:dispRSqr val="1"/><c:dispEq val="1"/>"#;

/// §21.2.2.211: each kind of trend line is the curve that the points lie on, and says so.
#[test]
fn trend_lines_find_the_curve_of_their_points() {
    let of = |kind: &str, more: &str, ys: &[&str]| said(&with_trend(&["1", "2", "3", "4"], ys, &trend(kind, &(more.to_owned() + EQUATION))));
    let has = |text: String, equation: &str| assert!(text.contains(&format!("{equation}R2 = 1")), "{equation}: {text}");
    has(of("linear", "", &["5", "7", "9", "11"]), "y = 2x + 3");
    has(of("linear", "", &["-1", "-3.5", "-6", "-8.5"]), "y = -2.5x + 1.5");
    has(of("poly", r#"<c:order val="2"/>"#, &["2", "3", "6", "11"]), "y = x2 - 2x + 3");
    has(of("poly", r#"<c:order val="3"/>"#, &["1", "8", "27", "64"]), "y = x3");
    has(of("log", "", &["3", "4.3862943611", "5.1972245773", "5.7725887222"]), "y = 2ln(x) + 3");
    has(of("exp", "", &["5.4365636569", "14.7781121979", "40.1710738464", "109.196300066"]), "y = 2ex");
    has(of("power", "", &["3", "12", "27", "48"]), "y = 3x2");
    // One that does not go through its points, and one that has to go through a value at 0.
    let near = of("linear", "", &["1", "2", "2", "4"]);
    assert!(near.contains("y = 0.9xR2 = 0.8526"), "{near}");
    let through = of("linear", r#"<c:intercept val="1"/>"#, &["1", "2", "2", "4"]);
    assert!(through.contains("y = 0.5667x + 1"), "{through}");
    // The format that the file has for its numbers.
    let own = r#"<c:dispEq val="1"/><c:trendlineLbl><c:numFmt formatCode="0.00" sourceLinked="0"/></c:trendlineLbl>"#;
    assert!(said(&with_trend(&["1", "2"], &["5", "7"], &trend("linear", own))).contains("y = 2.00x + 3.00"));
}

/// The path that is drawn in red, from its first point to its last one.
fn red_line(cmds: &[DrawCmd]) -> Vec<(f64, f64)> {
    let red = cmds.iter().position(|cmd| matches!(cmd, DrawCmd::SetStrokeStyle(own) if own == "#ff0000")).expect("a red line");
    let from = cmds[..red].iter().rposition(|cmd| matches!(cmd, DrawCmd::BeginPath)).expect("its path");
    cmds[from..red].iter().filter_map(|cmd| match cmd { DrawCmd::MoveTo { x, y } | DrawCmd::LineTo { x, y } => Some((*x, *y)), _ => None }).collect()
}

/// A trend line goes as far past its points as the file says, and the chart makes room for it.
#[test]
fn trend_lines_go_on_past_their_points() {
    let ys = ["10", "20", "30"];
    let scatter = |more: &str| {
        let cmds = with_trend(&["1", "2", "3"], &ys, &trend("linear", more));
        let line = red_line(&cmds);
        let at: Vec<f64> = circles(&cmds).iter().map(|(x, _)| *x).collect();
        let step = at[1] - at[0];
        (((line[0].0 - at[0]) / step * 100.0).round(), ((line.last().expect("an end").0 - at[2]) / step * 100.0).round())
    };
    assert_eq!(scatter(""), (0.0, 0.0));
    assert_eq!(scatter(r#"<c:forward val="2"/><c:backward val="0.5"/>"#), (-50.0, 200.0));
    // Over categories there is room for two more.
    let s = ser(0, 0, "", &str_cats(&["Q1", "Q2", "Q3"]), &[(0, "10"), (1, "20"), (2, "30")], 3);
    let bars = |more: &str| {
        let s = s.replace("<c:val>", &(trend("linear", more) + "<c:val>"));
        let cmds = painted(&chart_xml(&bar("col", "clustered", &s, ""), ""));
        let all = texts(&cmds);
        (shown(&all, "Q2").x - shown(&all, "Q1").x, red_line(&cmds))
    };
    let ((wide, short), (narrow, long)) = (bars(""), bars(r#"<c:forward val="2"/>"#));
    assert!((wide / narrow - 5.0 / 3.0).abs() < 0.01, "{wide} {narrow}");
    let across = |line: &[(f64, f64)]| line.last().expect("an end").0 - line[0].0;
    assert!((across(&short) / wide - 2.0).abs() < 0.01 && (across(&long) / narrow - 4.0).abs() < 0.01);
}

/// The mean of the last points stands at the last of them.
#[test]
fn a_moving_average_begins_after_its_first_points() {
    let cmds = with_trend(&["1", "2", "3", "4"], &["10", "20", "60", "40"], &trend("movingAvg", r#"<c:period val="3"/>"#));
    let line = red_line(&cmds);
    assert_eq!(line.len(), 2);
    let last = cmds.iter().filter_map(|cmd| match cmd { DrawCmd::Ellipse { x, y, .. } => Some((*x, *y)), _ => None }).next_back().expect("the point at 40");
    assert!((line[1].0 - last.0).abs() < 1e-6 && (line[1].1 - last.1).abs() < 1e-6, "the mean of 20, 60 and 40: {line:?} {last:?}");
    let straight = red_line(&with_trend(&["1", "2", "3", "4"], &["0", "0", "30", "40"], &trend("linear", "")));
    assert!(line[0].0 > straight[0].0 + 50.0);
}

/// The legend names the trend lines after the series, by their kind or as the file does.
#[test]
fn the_legend_names_trend_lines() {
    let of = |own: &str| {
        let s = named("Sales", &ser(0, 0, "", "", &[(0, "1"), (1, "2"), (2, "4")], 3)).replace("<c:val>", &(own.to_owned() + "<c:val>"));
        texts(&painted(&chart_xml(&bar("col", "clustered", &(s + &named("Costs", &ser(1, 1, "", "", &[(0, "1")], 1))), ""), "<c:legend/>"))).into_iter().map(|text| text.text).collect::<Vec<_>>().join("|")
    };
    assert!(of(&trend("linear", "")).contains("Sales|Costs|Linear (Sales)"));
    assert!(of(&trend("movingAvg", "")).contains("2 per. Mov. Avg. (Sales)"));
    assert!(of(&trend("poly", "").replace("<c:trendline>", "<c:trendline><c:name>Outlook</c:name>")).contains("Costs|Outlook"));
}

/// §21.2.2.55: how long error bars are, by each way to say so, and on which side.
#[test]
fn error_bars_have_their_lengths() {
    let ends = |inner: &str| -> Vec<(f64, f64)> {
        let line = r#"<c:spPr><a:ln><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></a:ln></c:spPr>"#;
        let own = format!(r#"<c:errBars>{inner}{line}</c:errBars>"#);
        let s = ser(0, 0, "", "", &[(0, "10"), (1, "20"), (2, "30")], 3).replace("<c:val>", &(own + "<c:val>"));
        // An axis from 0 to 100, so that what is measured are values.
        let own = axis("valAx", 2, r#"<c:majorGridlines/>"#, 1).replace("<c:scaling/>", r#"<c:scaling><c:max val="100"/><c:min val="0"/></c:scaling>"#);
        let cmds = painted(&chart_xml(&(group_on("barChart", r#"<c:barDir val="col"/>"#, &s, [1, 2]) + &axis("catAx", 1, "", 2) + &own), ""));
        let all = texts(&cmds);
        let (low, high) = (shown(&all, "0").y, shown(&all, "100").y);
        let base = cmds.iter().filter_map(|cmd| match cmd { DrawCmd::FillRect { y, w, h, .. } if *w < 200.0 && *h > 5.0 => Some(y + h), _ => None }).fold(0.0, f64::max);
        let value = |y: f64| ((base - y) / (low - high) * 1_000.0).round() / 10.0;
        red_line(&cmds).chunks(2).filter(|pair| pair[0].0 == pair[1].0).map(|pair| (value(pair[0].1), value(pair[1].1))).collect()
    };
    let of = |kind: &str, side: &str, val: &str| ends(&format!(r#"<c:errBarType val="{side}"/><c:errValType val="{kind}"/>{val}"#));
    assert_eq!(of("fixedVal", "both", r#"<c:val val="4"/>"#), [(6.0, 14.0), (16.0, 24.0), (26.0, 34.0)]);
    assert_eq!(of("percentage", "plus", r#"<c:val val="10"/>"#), [(10.0, 11.0), (20.0, 22.0), (30.0, 33.0)]);
    assert_eq!(of("stdDev", "both", r#"<c:val val="1"/>"#), [(10.0, 30.0); 3], "round the mean");
    assert_eq!(of("stdErr", "minus", ""), [(4.2, 10.0), (14.2, 20.0), (24.2, 30.0)]);
    let own = literal("plus", &["1", "2"]) + &literal("minus", &["3", "", "5"]);
    assert_eq!(of("cust", "both", &own), [(7.0, 11.0), (20.0, 22.0), (25.0, 30.0)]);
}

/// Lines from the points to the axis and between the series, and the bars from the first series
/// to the last one, which look otherwise where that is lower.
#[test]
fn stock_charts_join_the_points_of_a_day() {
    let s = |i: u32, values: [&str; 2]| ser(i, i, "", &str_cats(&["a", "b"]), &[(0, values[0]), (1, values[1])], 2);
    let all = [s(0, ["20", "40"]), s(1, ["50", "50"]), s(2, ["10", "10"]), s(3, ["40", "20"])].concat();
    let red = r#"<c:spPr><a:ln><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></a:ln></c:spPr>"#;
    let drawn = |more: &str| painted(&chart_xml(&(group_on("stockChart", "", &(all.clone() + more), [1, 2]) + AXES), ""));
    let spans = red_line(&drawn(&format!("<c:hiLowLines>{red}</c:hiLowLines>")));
    let drops = red_line(&drawn(&format!("<c:dropLines>{red}</c:dropLines>")));
    assert_eq!((spans.len(), drops.len()), (4, 4), "one for each day");
    assert!((spans[0].1 - drops[0].1).abs() > 20.0 && spans[1] == drops[1], "both from the highest point: {spans:?} {drops:?}");
    let fill = |color: &str| format!(r#"<c:spPr><a:solidFill><a:srgbClr val="{color}"/></a:solidFill></c:spPr>"#);
    let bars = drawn(&format!("<c:upDownBars><c:upBars>{}</c:upBars><c:downBars>{}</c:downBars></c:upDownBars>", fill("00FF00"), fill("FF00FF")));
    let of = |color: &str| {
        let at = bars.iter().position(|cmd| matches!(cmd, DrawCmd::SetFillStyle(own) if own == color)).expect(color);
        bars[at..].iter().find_map(|cmd| match cmd { DrawCmd::FillRect { x, y, h, .. } => Some((*x, *y, *h)), _ => None }).expect("a bar")
    };
    let (up, down) = (of("#00ff00"), of("#ff00ff"));
    assert!(up.0 < down.0 && (up.1 - down.1).abs() < 1e-6 && (up.2 - down.2).abs() < 1e-6, "{up:?} {down:?}");
}

/// §21.2.2.54: a table under the plot has a column for each category under its place, with the
/// values of each series in a row of its own.
#[test]
fn a_table_has_the_values_under_their_categories() {
    let s = named("Sales", &ser(0, 0, "", &str_cats(&["Jan", "Feb"]), &[(0, "7.25"), (1, "9.5")], 2)) + &named("Costs", &ser(1, 1, "", &str_cats(&["Jan", "Feb"]), &[(1, "3.75")], 2));
    let drawn = |table: &str| painted(&chart_xml(&(bar("col", "clustered", &s, "") + table), ""));
    let all = texts(&drawn(r#"<c:dTable><c:showHorzBorder val="1"/><c:showVertBorder val="1"/><c:showOutline val="1"/><c:showKeys val="1"/></c:dTable>"#));
    let at = |text: &str| shown(&all, text);
    assert!(at("Jan").y < at("7.25").y && at("7.25").y < at("3.75").y);
    assert!((at("Sales").y - at("7.25").y).abs() < 1e-6 && (at("Costs").y - at("3.75").y).abs() < 1e-6);
    assert!(at("Sales").x < at("7.25").x && at("7.25").x < at("9.5").x);
    assert!((at("Feb").x - at("9.5").x).abs() < 20.0 && (at("9.5").x - at("3.75").x).abs() < 10.0);
    assert_eq!(all.iter().filter(|text| text.text == "Jan").count(), 1, "in place of the labels of the axis");
    let lines = |table: &str| drawn(table).iter().filter(|cmd| matches!(cmd, DrawCmd::LineTo { .. })).count();
    assert!(lines(r#"<c:dTable><c:showVertBorder val="1"/></c:dTable>"#) > lines("<c:dTable/>"));
}

/// Trend lines and error bars of any numbers leave a chart that can be drawn.
#[test]
fn trends_and_errors_of_any_numbers_are_drawn() {
    let kinds = ["linear", "log", "exp", "power", "movingAvg", "poly"];
    let many: String = kinds.iter().flat_map(|kind| [trend(kind, EQUATION), trend(kind, r#"<c:order val="6"/><c:period val="4000000000"/><c:forward val="1e300"/><c:backward val="1e300"/><c:intercept val="1e300"/>"#)]).collect();
    let errors: String = ["fixedVal", "percentage", "stdDev", "stdErr"].iter().flat_map(|kind| ["1e300", "-1", "NaN"].map(|v| format!(r#"<c:errBars><c:errDir val="x"/><c:errBarType val="both"/><c:errValType val="{kind}"/><c:val val="{v}"/></c:errBars>"#))).collect();
    for xs in [["1e-300", "1e300", "NaN"], ["0", "0", "0"], ["-1e308", "1e308", "1"], ["45000", "45001", "45002"], ["1", "", ""]] {
        for ys in [["1", "3", "2"], ["1e300", "-1e300", "0"], ["1e-300", "2e-300", "NaN"]] {
            let count = with_trend(&xs, &ys, &(many.clone() + &errors)).len();
            assert!((1..50_000).contains(&count), "{xs:?} {ys:?}: {count}");
            let s = ser(0, 0, "", &str_cats(&["a", "b", "c"]), &[(0, ys[0]), (1, ys[1]), (2, ys[2])], 3).replace("<c:val>", &(many.clone() + "<c:val>"));
            assert!((1..50_000).contains(&marks_of(&bar("bar", "clustered", &s, ""), "<c:legend/>")));
        }
    }
}

/// Points in no order cannot be left out for each other. The first ones show, and are not too many.
#[test]
fn a_cloud_of_points_is_drawn_as_far_as_there_is_room() {
    let values = |tag: &str, by: u64| {
        let pts: String = (0..500_000u64).map(|i| format!(r#"<c:pt idx="{i}"><c:v>{}</c:v></c:pt>"#, i * by % 9973)).collect();
        format!(r#"<c:{tag}><c:numLit><c:ptCount val="500000"/>{pts}</c:numLit></c:{tag}>"#)
    };
    let cmds = points("scatterChart", r#"<c:scatterStyle val="lineMarker"/>"#, &(values("xVal", 4_801) + &values("yVal", 7_919)), "", "<c:scaling/>");
    assert!((100_000..200_000).contains(&circles(&cmds).len()), "{}", circles(&cmds).len());
    assert!(cmds.len() < 2_000_000, "{}", cmds.len());
}

/// A chart has a limit of trend lines, over all of its series.
#[test]
fn a_chart_has_a_limit_of_trend_lines() {
    let s = ser(0, 0, "", "", &[(0, "1"), (1, "2")], 2).replace("<c:val>", &(trend("linear", "").repeat(40) + "<c:val>"));
    assert_eq!(group(&model(&chart_xml(&bar("col", "clustered", &s.repeat(20), ""), ""))).trends().count(), 100);
}

#[test]
fn a_series_with_the_largest_index_has_a_name() {
    let plot = format!(r#"<c:barChart><c:barDir val="col"/>{}</c:barChart>"#, ser(u32::MAX, 0, "", "", &[(0, "1")], 1));
    assert_eq!(group(&model(&chart_xml(&plot, ""))).series[0].name, "Series4294967295");
}
