//! Shapes, groups, pictures and charts on a sheet (§20.5): where they lie, in which
//! order, and which of them the grid and paper show.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::engine::displaylist::{corners_of_each_rect, landed, objects_with_effects, recolor_of_each_image, transform_at_each_cmd, DrawCmd, Matrix, RecordingPainter};
use crate::engine::fonts::FontCache;
use crate::engine::selected::{ObjectHit, SelectedObject};
use crate::engine::units::EMU_PER_PX;
use crate::sml::grid::{gutter_dims, SheetPage};
use crate::sml::objects::{Member, Placed, PlacedShape, What, MAX_IN_VIEW, MAX_OBJECTS};
use crate::sml::{render, SmlRenderer};
use crate::{LoadedDoc, Viewer};

use super::look_tests::NS;
use super::{calibri_font_cache, chart_tests::CHART_PART, tab_tests::package, window_tests::poll_ready, STYLES};

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
pub(super) const THEME: &str = r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:themeElements><a:clrScheme name="T"><a:dk1><a:srgbClr val="000000"/></a:dk1><a:lt1><a:srgbClr val="FFFFFF"/></a:lt1><a:accent1><a:srgbClr val="4472C4"/></a:accent1><a:accent2><a:srgbClr val="ED7D31"/></a:accent2></a:clrScheme><a:fontScheme name="T"><a:majorFont><a:latin typeface="Major"/></a:majorFont><a:minorFont><a:latin typeface="Minor"/><a:ea typeface="East"/><a:cs typeface="Complex"/></a:minorFont></a:fontScheme><a:fmtScheme name="T"><a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w="19050"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln></a:lnStyleLst></a:fmtScheme></a:themeElements></a:theme>"#;

pub(super) const RED: &str = "ff0000";
const GREEN: &str = "00ff00";
const BLUE: &str = "0000ff";

/// Columns are 61 px wide and rows 20 px high in these sheets.
pub(super) const COL: i64 = 61;
pub(super) const ROW: i64 = 20;

pub(super) fn drawn(data: &str, anchors: &str) -> SmlRenderer {
    SmlRenderer::from_xlsx(workbook(data, anchors)).expect("from_xlsx")
}

/// A workbook of one sheet with `data` in it, on which `anchors` are drawn. `rId1` is a
/// picture and `rId2` a chart.
pub(super) fn workbook(data: &str, anchors: &str) -> Vec<u8> {
    workbook_with(("image1.png", "a picture"), data, anchors)
}

/// The same with the picture `picture`, its name and what it is.
fn workbook_with(picture: (&str, &str), data: &str, anchors: &str) -> Vec<u8> {
    let sheet = format!(r#"<worksheet xmlns="{NS}" xmlns:r="{REL}">{data}<drawing r:id="rId1"/></worksheet>"#);
    let book = format!(r#"<workbook xmlns="{NS}" xmlns:r="{REL}"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#);
    let drawing = format!(
        r#"<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="{REL}" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">{anchors}</xdr:wsDr>"#
    );
    let rels = |all: &[(&str, &str)]| {
        let all: String = (all.iter().zip(1..))
            .map(|((kind, target), n)| format!(r#"<Relationship Id="rId{n}" Type="{REL}/{kind}" Target="{target}"/>"#))
            .collect();
        format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{all}</Relationships>"#)
    };
    let parts = [
        ("xl/theme/theme1.xml", THEME),
        ("xl/worksheets/_rels/sheet1.xml.rels", &rels(&[("drawing", "../drawings/drawing1.xml")])),
        ("xl/drawings/drawing1.xml", &drawing),
        ("xl/drawings/_rels/drawing1.xml.rels", &rels(&[("image", &format!("../media/{}", picture.0)), ("chart", "../charts/chart1.xml")])),
        (&*format!("xl/media/{}", picture.0), picture.1),
        ("xl/charts/chart1.xml", CHART_PART),
    ];
    package(&book, STYLES, &[sheet], &parts)
}

/// The cells A1 and `last`, with a number in each.
pub(super) fn cells(last: &str) -> String {
    let row = last.trim_start_matches(char::is_alphabetic);
    let first = if row == "1" { "" } else { r#"<row r="1"><c r="A1"><v>1</v></c></row>"# };
    format!(r#"<sheetData>{first}<row r="{row}"><c r="{last}"><v>1</v></c></row></sheetData>"#)
}

pub(super) fn point(name: &str, (col, col_px, row, row_px): (u32, i64, u32, i64)) -> String {
    let emu = |px: i64| px * EMU_PER_PX as i64;
    format!("<xdr:{name}><xdr:col>{col}</xdr:col><xdr:colOff>{}</xdr:colOff><xdr:row>{row}</xdr:row><xdr:rowOff>{}</xdr:rowOff></xdr:{name}>", emu(col_px), emu(row_px))
}

/// `what` from a cell to another, both by their column and row from 0.
pub(super) fn between((c0, r0): (u32, u32), (c1, r1): (u32, u32), what: &str) -> String {
    let (from, to) = (point("from", (c0, 0, r0, 0)), point("to", (c1, 0, r1, 0)));
    format!("<xdr:twoCellAnchor>{from}{to}{what}<xdr:clientData/></xdr:twoCellAnchor>")
}

pub(super) fn emu_box(x: i64, y: i64, w: i64, h: i64) -> String {
    let [x, y, w, h] = [x, y, w, h].map(|px| px * EMU_PER_PX as i64);
    format!(r#"<a:off x="{x}" y="{y}"/><a:ext cx="{w}" cy="{h}"/>"#)
}

pub(super) fn solid(hex: &str) -> String {
    format!(r#"<a:solidFill><a:srgbClr val="{hex}"/></a:solidFill>"#)
}

/// A shape whose properties are `props`, with `rest` after them.
pub(super) fn shape(props: &str, rest: &str) -> String {
    format!(r#"<xdr:sp macro="" textlink=""><xdr:nvSpPr><xdr:cNvPr id="2" name="S"/><xdr:cNvSpPr/></xdr:nvSpPr><xdr:spPr>{props}</xdr:spPr>{rest}</xdr:sp>"#)
}

pub(super) const RECT: &str = r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom>"#;

/// A rectangle that is filled with `hex`.
pub(super) fn rect(hex: &str) -> String {
    shape(&format!("{RECT}{}", solid(hex)), "")
}

/// The same in a group, as large as `own` has it and turned by `turn` degrees.
fn rect_in(own: (i64, i64, i64, i64), turn: i64, hex: &str) -> String {
    let (x, y, w, h) = own;
    shape(&format!(r#"<a:xfrm rot="{}">{}</a:xfrm>{RECT}{}"#, turn * 60_000, emu_box(x, y, w, h), solid(hex)), "")
}

/// A group that lies at `own`, with its members in the space `child`.
pub(super) fn group(own: (i64, i64, i64, i64), turn: i64, child: (i64, i64, i64, i64), fill: &str, members: &str) -> String {
    let own = emu_box(own.0, own.1, own.2, own.3);
    let child = emu_box(child.0, child.1, child.2, child.3).replace("a:off", "a:chOff").replace("a:ext", "a:chExt");
    format!(
        r#"<xdr:grpSp><xdr:nvGrpSpPr><xdr:cNvPr id="1" name="G"/><xdr:cNvGrpSpPr/></xdr:nvGrpSpPr><xdr:grpSpPr><a:xfrm rot="{}">{own}{child}</a:xfrm>{fill}</xdr:grpSpPr>{members}</xdr:grpSp>"#,
        turn * 60_000
    )
}

const PICTURE: &str = r#"<xdr:pic><xdr:nvPicPr><xdr:cNvPr id="3" name="P"/><xdr:cNvPicPr/></xdr:nvPicPr><xdr:blipFill><a:blip r:embed="rId1"/></xdr:blipFill><xdr:spPr/></xdr:pic>"#;
pub(super) const CHART: &str = r#"<xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="4" name="C"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></xdr:xfrm><a:graphic><a:graphicData uri="chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="rId2"/></a:graphicData></a:graphic></xdr:graphicFrame>"#;

/// What is drawn on a sheet and the upright box that it covers: `fill` or `line` and a
/// colour, `picture`, or `chart` for the frame of a chart.
pub(super) type Mark = (String, [i64; 4]);

/// The colour of the frame that a chart has by itself.
const CHART_FRAME: &str = "#898989";

fn mark(what: &str, at: [i64; 4]) -> Mark {
    (what.to_string(), at)
}

/// Every mark in `cmds`, the lowest first, from the corner of the content.
pub(super) fn marks(cmds: &[DrawCmd], corner: (f64, f64)) -> Vec<Mark> {
    let (mut fill, mut line, mut saved) = (String::new(), String::new(), Vec::new());
    let mut path: Vec<(f64, f64)> = Vec::new();
    let mut out = Vec::new();
    let boxed = |points: &[(f64, f64)]| {
        let least = |of: fn(&(f64, f64)) -> f64| points.iter().map(of).fold(f64::MAX, f64::min);
        let most = |of: fn(&(f64, f64)) -> f64| points.iter().map(of).fold(f64::MIN, f64::max);
        let (x, y) = (least(|p| p.0), least(|p| p.1));
        [x - corner.0, y - corner.1, most(|p| p.0) - x, most(|p| p.1) - y].map(|px| px.round() as i64)
    };
    let ends = |m: &Matrix, x: f64, y: f64, w: f64, h: f64| [(x, y), (x + w, y), (x, y + h), (x + w, y + h)].map(|at| landed(m, at));
    for (cmd, m) in transform_at_each_cmd(cmds) {
        match cmd {
            DrawCmd::Save => saved.push((fill.clone(), line.clone())),
            DrawCmd::Restore => (fill, line) = saved.pop().unwrap_or_default(),
            DrawCmd::SetFillStyle(style) => fill.clone_from(style),
            DrawCmd::SetStrokeStyle(style) => line.clone_from(style),
            DrawCmd::BeginPath => path.clear(),
            DrawCmd::MoveTo { x, y } | DrawCmd::LineTo { x, y } | DrawCmd::BezierCurveTo { x, y, .. } => path.push(landed(&m, (*x, *y))),
            DrawCmd::Rect { x, y, w, h } => path.extend(ends(&m, *x, *y, *w, *h)),
            DrawCmd::Fill => out.push((format!("fill {fill}"), boxed(&path))),
            DrawCmd::Stroke => out.push((format!("line {line}"), boxed(&path))),
            DrawCmd::StrokeRect { x, y, w, h } if line == CHART_FRAME => {
                out.push(("chart".to_string(), boxed(&ends(&m, *x, *y, *w, *h))));
            }
            DrawCmd::DrawImage { dx, dy, dw, dh, .. } => out.push(("picture".to_string(), boxed(&ends(&m, *dx, *dy, *dw, *dh)))),
            _ => {}
        }
    }
    out
}

/// How the part of the grid is drawn that begins at `scroll` and is `size` large, and
/// where the corner of its content is.
pub(super) fn grid_cmds(r: &mut SmlRenderer, scroll: (f64, f64), size: (f64, f64), fc: &FontCache) -> (Vec<DrawCmd>, (f64, f64)) {
    let charts = r.take_charts().into_iter().collect();
    let gutters = r.ensure_geom(0, fc).expect("geometry").geom.gutters();
    let rec = RecordingPainter::new();
    let (w, h) = (gutters.0 + size.0, gutters.1 + size.1);
    r.paint_grid_into(&rec, 0, scroll.0, scroll.1, w, h, 1.0, fc, &charts, None, None, None).expect("paint");
    (rec.take(), (gutters.0 - scroll.0, gutters.1 - scroll.1))
}

/// The marks of that part.
fn grid_from(r: &mut SmlRenderer, scroll: (f64, f64), size: (f64, f64)) -> Vec<Mark> {
    let (cmds, corner) = grid_cmds(r, scroll, size, &calibri_font_cache());
    marks(&cmds, corner)
}

/// The marks of the grid from its corner on.
fn on_grid(data: &str, anchors: &str) -> Vec<Mark> {
    grid_from(&mut drawn(data, anchors), (0.0, 0.0), (1600.0, 900.0))
}

/// How each page is drawn, and where the corner of its content is.
pub(super) fn paper_cmds(data: &str, anchors: &str, fc: &FontCache) -> Vec<(Vec<DrawCmd>, (f64, f64))> {
    let mut r = drawn(data, anchors);
    let charts = r.take_charts().into_iter().collect();
    let paint = |page: &SheetPage| {
        let rec = RecordingPainter::new();
        render::paint_sheet_page(&rec, page, 0.0, 0.0, 816.0, 1056.0, fc, &HashMap::new(), &r.chart_paint(&charts, fc), None).expect("paint");
        (rec.take(), gutter_dims(page))
    };
    r.paginate_all(fc).iter().map(paint).collect()
}

/// The marks of each page, from the corner of its content.
fn on_paper(data: &str, anchors: &str) -> Vec<Vec<Mark>> {
    paper_cmds(data, anchors, &calibri_font_cache()).iter().map(|(cmds, corner)| marks(cmds, *corner)).collect()
}

/// Each kind of anchor (§20.5.2.1, §20.5.2.24, §20.5.2.33), on the grid and on paper.
#[test]
fn a_shape_lies_where_its_anchor_puts_it() {
    let (from, to) = (point("from", (1, 5, 1, 2)), point("to", (3, 0, 4, 10)));
    let two = format!("<xdr:twoCellAnchor>{from}{to}{}<xdr:clientData/></xdr:twoCellAnchor>", rect(RED));
    let one = format!(r#"<xdr:oneCellAnchor>{from}<xdr:ext cx="952500" cy="476250"/>{}<xdr:clientData/></xdr:oneCellAnchor>"#, rect(GREEN));
    let at = format!(
        r#"<xdr:absoluteAnchor><xdr:pos x="952500" y="1905000"/><xdr:ext cx="476250" cy="95250"/>{}<xdr:clientData/></xdr:absoluteAnchor>"#,
        rect(BLUE)
    );
    let lie = [
        mark("fill #ff0000", [COL + 5, ROW + 2, 2 * COL - 5, 3 * ROW + 8]),
        mark("fill #00ff00", [COL + 5, ROW + 2, 100, 50]),
        mark("fill #0000ff", [100, 200, 50, 10]),
    ];
    let anchors = [two, one, at].concat();
    // Both begin at A1, wherever the first cell is: here it is to the right of them all.
    let data = r#"<sheetData><row r="19"><c r="F19"><v>1</v></c></row><row r="20"><c r="H20"><v>1</v></c></row></sheetData>"#;
    assert_eq!(on_grid(data, &anchors), lie);
    assert_eq!(on_paper(data, &anchors), [lie]);
}

/// `what` from a point in a cell to another.
fn from_to(from: (u32, i64, u32, i64), to: (u32, i64, u32, i64), what: &str) -> String {
    format!("<xdr:twoCellAnchor>{}{}{what}<xdr:clientData/></xdr:twoCellAnchor>", point("from", from), point("to", to))
}

/// An offset ends at the edge of its column or row, for all kinds of objects. One before
/// the cell counts.
/// The numbers of an anchor are text, which can stand there in any way (XML 1.0 §4.1, §2.7).
#[test]
fn an_anchor_can_be_written_in_any_way() {
    let plain = from_to((1, 5, 1, 2), (3, 0, 4, 10), &rect(RED));
    let lies = on_grid(&cells("A1"), &plain);
    assert_eq!(lies.len(), 1);
    for (digit, written) in [("1", "<![CDATA[1]]>"), ("1", "&#49;"), ("3", " <!-- -->3")] {
        let changed = plain.replace(&format!("<xdr:col>{digit}</xdr:col>"), &format!("<xdr:col>{written}</xdr:col>"));
        assert_ne!(changed, plain);
        assert_eq!(on_grid(&cells("A1"), &changed), lies, "{written}");
    }
}

#[test]
fn an_offset_does_not_leave_its_cell() {
    let anchors = [
        from_to((1, 90, 1, 25), (3, 500, 4, 100), &rect(RED)),
        from_to((1, 90, 1, 25), (3, 500, 4, 100), PICTURE),
        from_to((2, -20, 2, -5), (3, -1, 3, -2), &rect(GREEN)),
    ];
    let clamped = [2 * COL, 2 * ROW, 2 * COL, 3 * ROW];
    let back = [2 * COL - 20, 2 * ROW - 5, COL + 19, ROW + 3];
    let lie = [mark("fill #ff0000", clamped), mark("picture", clamped), mark("fill #00ff00", back)];
    assert_eq!(on_grid(&cells("H20"), &anchors.concat()), lie);
    assert_eq!(on_paper(&cells("H20"), &anchors.concat()), [lie]);
}

/// The two cells count, and not the size that the object says it has.
#[test]
fn an_anchor_counts_more_than_the_size_of_its_object() {
    let sized = shape(&format!("<a:xfrm>{}</a:xfrm>{RECT}{}", emu_box(500, 500, 9, 9), solid(RED)), "");
    assert_eq!(on_grid(&cells("H20"), &between((1, 1), (3, 3), &sized)), [mark("fill #ff0000", [COL, ROW, 2 * COL, 2 * ROW])]);
}

#[test]
fn a_line_can_be_flat_and_a_picture_cannot() {
    let line = format!(r#"<a:xfrm><a:off x="0" y="0"/><a:ext cx="1162050" cy="0"/></a:xfrm><a:prstGeom prst="line"/><a:ln w="9525">{}</a:ln>"#, solid(RED));
    let line = shape(&line, "").replace("xdr:sp>", "xdr:cxnSp>").replace("<xdr:sp ", "<xdr:cxnSp ");
    let anchors = [between((1, 3), (3, 3), &line), between((1, 5), (3, 5), PICTURE)].concat();
    assert_eq!(on_grid(&cells("H20"), &anchors), [mark("line #ff0000", [COL, 3 * ROW, 2 * COL, 0])]);
}

/// The last object of the file is on top, whatever kind it is.
#[test]
fn objects_lie_on_each_other_in_the_order_of_the_file() {
    let all = |whats: [&str; 4]| whats.map(|what| between((1, 1), (4, 9), what)).concat();
    let kinds = |marks: Vec<Mark>| -> Vec<String> {
        let ours = |what: &str| ["fill #ff0000", "fill #00ff00", "picture", "chart"].contains(&what);
        marks.into_iter().map(|(what, _)| what).filter(|what| ours(what)).collect()
    };
    let (red, green) = (rect(RED), rect(GREEN));
    let first = ["fill #ff0000", "picture", "fill #00ff00", "chart"];
    let second = ["chart", "fill #00ff00", "picture", "fill #ff0000"];
    let anchors = all([&red, PICTURE, &green, CHART]);
    assert_eq!(kinds(on_grid(&cells("H20"), &anchors)), first);
    assert_eq!(kinds(on_paper(&cells("H20"), &anchors).remove(0)), first);
    let anchors = all([CHART, &green, PICTURE, &red]);
    assert_eq!(kinds(on_grid(&cells("H20"), &anchors)), second);
    assert_eq!(kinds(on_paper(&cells("H20"), &anchors).remove(0)), second);
}

/// `a:chOff` and `a:chExt` (§20.1.7.2, §20.1.7.1) scale the members of a group to its
/// frame, and a group in a group again.
#[test]
fn the_members_of_a_group_lie_in_its_frame() {
    let inner = group((100, 0, 100, 100), 0, (0, 0, 10, 10), "", &rect_in((5, 0, 5, 5), 0, GREEN));
    let picture = PICTURE.replace("<xdr:spPr/>", &format!("<xdr:spPr><a:xfrm>{}</a:xfrm></xdr:spPr>", emu_box(0, 50, 100, 50)));
    let members = [rect_in((0, 0, 100, 50), 0, RED), inner, picture].concat();
    // 200 x 100 of the file's pixels become 4 columns and 5 rows.
    let own = (0, 0, 200, 100);
    let anchors = between((1, 1), (5, 6), &group(own, 0, own, "", &members));
    let (x, y) = (COL, ROW);
    let lie = [
        mark("fill #ff0000", [x, y, 2 * COL, 50]),
        mark("fill #00ff00", [x + 3 * COL, y, COL, 50]),
        mark("picture", [x, y + 50, 2 * COL, 50]),
    ];
    assert_eq!(on_grid(&cells("H20"), &anchors), lie);
    assert_eq!(on_paper(&cells("H20"), &anchors), [lie]);
}

/// Its members turn about the middle of a group (§20.1.7.6), and a chart stays level.
#[test]
fn the_members_of_a_turned_group_turn_with_it() {
    let members = [rect_in((0, 0, 50, 20), 0, RED), CHART.replace(r#"cx="0" cy="0""#, r#"cx="190500" cy="190500""#)].concat();
    let own = (0, 0, 100, 100);
    let at = format!(
        r#"<xdr:absoluteAnchor><xdr:pos x="1905000" y="1905000"/><xdr:ext cx="952500" cy="952500"/>{}<xdr:clientData/></xdr:absoluteAnchor>"#,
        group(own, 90, own, "", &members)
    );
    let seen: Vec<_> = on_grid(&cells("H20"), &at).into_iter().filter(|(what, _)| what == "fill #ff0000" || what == "chart").collect();
    assert_eq!(seen, [mark("fill #ff0000", [280, 200, 20, 50]), mark("chart", [280, 200, 20, 20])]);
}

/// The anchor of a shape on its side is the box that it takes there.
#[test]
fn a_shape_on_its_side_fills_its_anchor() {
    let turned = shape(&format!(r#"<a:xfrm rot="5400000">{}</a:xfrm>{RECT}{}"#, emu_box(0, 0, 60, 122), solid(RED)), "");
    let anchors = between((1, 1), (3, 4), &turned);
    assert_eq!(on_grid(&cells("H20"), &anchors), [mark("fill #ff0000", [COL, ROW, 2 * COL, 3 * ROW])]);
}

/// `@hidden` (§20.1.2.2.8) on an object, a group or a member of it.
#[test]
fn a_hidden_object_is_not_shown() {
    let hide = |what: &str| what.replacen("<xdr:cNvPr ", r#"<xdr:cNvPr hidden="1" "#, 1);
    let own = (0, 0, 10, 10);
    let in_group = |members: &str| group(own, 0, own, "", members);
    let whats = [
        hide(&rect(RED)),
        hide(PICTURE),
        hide(CHART),
        hide(&in_group(&rect_in(own, 0, RED))),
        in_group(&[hide(&rect_in(own, 0, RED)), rect_in(own, 0, GREEN)].concat()),
    ];
    let anchors = whats.map(|what| between((1, 1), (2, 2), &what)).concat();
    let shown = [mark("fill #00ff00", [COL, ROW, COL, ROW])];
    assert_eq!(on_grid(&cells("H20"), &anchors), shown);
    // Nor does one make more pages.
    let anchors = [anchors, between((1, 1), (2, 200), &hide(&rect(RED)))].concat();
    assert_eq!(on_paper(&cells("H20"), &anchors), [shown]);
}

/// `xdr:clientData@fPrintsWithSheet` (§20.5.2.3).
#[test]
fn an_object_that_does_not_print_is_on_the_grid_only() {
    let unprinted = |to, what: &str| between((1, 1), to, what).replace("<xdr:clientData/>", r#"<xdr:clientData fPrintsWithSheet="0"/>"#);
    let anchors = [unprinted((3, 3), &rect(RED)), unprinted((3, 3), PICTURE), between((1, 1), (3, 3), &rect(GREEN)), unprinted((9, 200), &rect(BLUE))].concat();
    let at = [COL, ROW, 2 * COL, 2 * ROW];
    let shown = on_grid(&cells("C3"), &anchors);
    assert_eq!(shown[..3], [mark("fill #ff0000", at), mark("picture", at), mark("fill #00ff00", at)]);
    assert_eq!(shown.len(), 4);
    // It does not make more pages either.
    assert_eq!(on_paper(&cells("C3"), &anchors), [[mark("fill #00ff00", at)]]);
}

#[test]
fn a_shape_past_the_cells_makes_the_printed_area_larger() {
    let marks = |data: &str, row| -> Vec<usize> { on_paper(data, &between((1, row), (3, row + 2), &rect(RED))).iter().map(Vec::len).collect() };
    assert_eq!(marks(&cells("C3"), 60), [0, 1]);
    assert_eq!(marks("<sheetData/>", 60), [0, 1]);
    assert_eq!(marks("<sheetData/>", 1_000_000), [1], "not after 19,000 empty pages");
}

/// A shape that a page break or the edge of a pane cuts has its whole frame on both sides.
#[test]
fn a_cut_shape_goes_on_after_the_cut() {
    let anchors = between((1, 40), (3, 60), &rect(RED));
    let pages = on_paper(&cells("C70"), &anchors);
    let tops: Vec<_> = pages.iter().map(|marks| (marks.len(), marks[0].1[3])).collect();
    assert_eq!(tops, [(1, 20 * ROW), (1, 20 * ROW)]);
    assert!(pages[0][0].1[1] > 0 && pages[1][0].1[1] < 0, "{pages:?}");

    let frozen = format!(
        r#"<sheetViews><sheetView workbookViewId="0"><pane ySplit="2" topLeftCell="A3" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews>{}"#,
        cells("C70")
    );
    let mut r = drawn(&frozen, &between((1, 1), (3, 9), &rect(RED)));
    let seen = grid_from(&mut r, (0.0, 60.0), (800.0, 400.0));
    // Over the rows that stay it lies as if nothing was scrolled.
    let mut tops: Vec<_> = seen.iter().map(|mark| mark.1[1]).collect();
    tops.sort_unstable();
    assert_eq!(tops, [ROW, ROW + 60], "{seen:?}");
}

/// A part of a drawing that needs an extension has a stand-in (Part 3 §9.3).
#[test]
fn the_fallback_of_an_unknown_object_is_shown() {
    let either = |choice: &str, fallback: &str| {
        format!(r#"<mc:AlternateContent><mc:Choice Requires="sle15">{choice}</mc:Choice><mc:Fallback>{fallback}</mc:Fallback></mc:AlternateContent>"#)
    };
    let at = |row: u32, what: &str| between((1, row), (3, row + 2), what);
    let anchors = [
        at(1, &either(&rect(BLUE), &rect(RED))),
        either(&at(4, &rect(BLUE)), &at(4, &rect(GREEN))),
        either(&at(7, &rect(BLUE)), ""),
    ];
    let lie = [mark("fill #ff0000", [COL, ROW, 2 * COL, 2 * ROW]), mark("fill #00ff00", [COL, 4 * ROW, 2 * COL, 2 * ROW])];
    assert_eq!(on_grid(&cells("H20"), &anchors.concat()), lie);
}

/// A theme colour (§20.1.2.3.29), and the fill and line that a style takes from the theme
/// (§20.1.2.2.37).
#[test]
fn a_shape_has_the_colours_of_the_theme() {
    let own = shape(&format!(r#"{RECT}<a:solidFill><a:schemeClr val="accent2"/></a:solidFill>"#), "");
    let style = r#"<xdr:style><a:lnRef idx="1"><a:schemeClr val="accent2"/></a:lnRef><a:fillRef idx="1"><a:schemeClr val="accent1"/></a:fillRef><a:effectRef idx="0"><a:schemeClr val="accent1"/></a:effectRef><a:fontRef idx="minor"/></xdr:style>"#;
    let anchors = [between((1, 1), (3, 3), &own), between((1, 4), (3, 6), &shape(RECT, style))].concat();
    let (first, second) = ([COL, ROW, 2 * COL, 2 * ROW], [COL, 4 * ROW, 2 * COL, 2 * ROW]);
    assert_eq!(on_grid(&cells("H20"), &anchors), [mark("fill #ED7D31", first), mark("fill #4472C4", second), mark("line #ED7D31", second)]);
}

/// `a:grpFill` (§20.1.8.35), also through a group that passes it on.
#[test]
fn a_member_has_the_fill_of_its_group() {
    let own = (0, 0, 10, 10);
    let asks = shape(&format!("<a:xfrm>{}</a:xfrm>{RECT}<a:grpFill/>", emu_box(0, 0, 10, 10)), "");
    let inner = group(own, 0, own, "<a:grpFill/>", &asks);
    let anchors = between((1, 1), (2, 2), &group(own, 0, own, &solid(RED), &inner));
    assert_eq!(on_grid(&cells("H20"), &anchors), [mark("fill #ff0000", [COL, ROW, COL, ROW])]);
}

const PICTURE_FILL: &str = r#"<a:blipFill><a:blip r:embed="rId1"/><a:stretch><a:fillRect/></a:stretch></a:blipFill>"#;

#[test]
fn a_member_has_the_picture_that_fills_its_group() {
    let own = (0, 0, 10, 10);
    let asks = shape(&format!("<a:xfrm>{}</a:xfrm>{RECT}<a:grpFill/>", emu_box(0, 0, 10, 10)), "");
    let anchors = between((1, 1), (2, 2), &group(own, 0, own, PICTURE_FILL, &asks));
    let mut r = drawn(&cells("H20"), &anchors);
    assert_eq!(r.take_images().iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(), ["sml::0::rId1"]);
    assert_eq!(grid_from(&mut r, (0.0, 0.0), (800.0, 400.0)), [mark("picture", [COL, ROW, COL, ROW])]);
}

#[test]
fn a_shape_that_a_picture_fills_shows_the_picture() {
    let filled = shape(&format!("{RECT}{PICTURE_FILL}"), "");
    let mut r = drawn(&cells("H20"), &between((1, 1), (3, 3), &filled));
    let [(key, _)] = &r.take_images()[..] else { panic!("one picture") };
    assert_eq!(key, "sml::0::rId1");
    assert_eq!(grid_from(&mut r, (0.0, 0.0), (800.0, 400.0)), [mark("picture", [COL, ROW, 2 * COL, 2 * ROW])]);
}

/// §12.3.8 has one drawing for a sheet. Where a file has two, their ids can be the same for
/// other parts.
#[test]
fn a_second_drawing_of_a_sheet_keeps_its_own_picture() {
    let sheet = format!(r#"<worksheet xmlns="{NS}">{}</worksheet>"#, cells("H20"));
    let book = format!(r#"<workbook xmlns="{NS}" xmlns:r="{REL}"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#);
    let rel = |id: &str, kind: &str, target: &str| format!(r#"<Relationship Id="{id}" Type="{REL}/{kind}" Target="{target}"/>"#);
    let rels = |all: String| format!("<Relationships>{all}</Relationships>");
    let drawing = |row| format!("<xdr:wsDr>{}</xdr:wsDr>", between((1, row), (2, row + 1), PICTURE));
    let parts = [
        ("xl/worksheets/_rels/sheet1.xml.rels", rels(["1", "2"].map(|n| rel(n, "drawing", &format!("../drawings/drawing{n}.xml"))).concat())),
        ("xl/drawings/drawing1.xml", drawing(1)),
        ("xl/drawings/_rels/drawing1.xml.rels", rels(rel("rId1", "image", "../media/1.png"))),
        ("xl/drawings/drawing2.xml", drawing(4)),
        ("xl/drawings/_rels/drawing2.xml.rels", rels(rel("rId1", "image", "../media/2.png"))),
        ("xl/media/1.png", "a picture".into()),
        ("xl/media/2.png", "another picture".into()),
    ];
    let parts = parts.each_ref().map(|(name, xml)| (*name, xml.as_str()));
    let mut r = SmlRenderer::from_xlsx(package(&book, STYLES, &[sheet], &parts)).expect("from_xlsx");
    let images: HashMap<_, _> = r.take_images().into_iter().collect();
    let shown = |cmd: &DrawCmd| if let DrawCmd::DrawImage { key, .. } = cmd { Some(images[key].data.to_vec()) } else { None };
    let (cmds, _) = grid_cmds(&mut r, (0.0, 0.0), (800.0, 400.0), &calibri_font_cache());
    assert_eq!(cmds.iter().filter_map(shown).collect::<Vec<_>>(), [&b"a picture"[..], b"another picture"]);
}

/// Rows that are hidden take a shape with them, and an offset in one is 0.
#[test]
fn a_shape_in_hidden_rows_is_hidden() {
    let hidden: String = (3..=5).map(|row| format!(r#"<row r="{row}" hidden="1"/>"#)).collect();
    let data = format!(r#"<sheetData><row r="1"><c r="A1"><v>1</v></c></row>{hidden}<row r="20"><c r="H20"><v>1</v></c></row></sheetData>"#);
    let tall = shape(&format!("<a:xfrm>{}</a:xfrm>{RECT}{}", emu_box(0, 0, 50, 50), solid(RED)), "");
    let anchors = [
        between((1, 2), (3, 4), &tall),
        from_to((1, 0, 3, 7), (3, 0, 5, 0), &tall),
        between((1, 1), (3, 6), &rect(GREEN)),
        from_to((1, 0, 1, 0), (3, 0, 3, 15), &rect(BLUE)),
    ];
    let anchors = anchors.concat();
    let lie = [mark("fill #00ff00", [COL, ROW, 2 * COL, 2 * ROW]), mark("fill #0000ff", [COL, ROW, 2 * COL, ROW])];
    assert_eq!(on_grid(&data, &anchors), lie);
    assert_eq!(on_paper(&data, &anchors), [lie]);
}

/// Markup that cannot be read costs only the object that it is in.
#[test]
fn an_object_that_cannot_be_read_leaves_the_others() {
    let deep = |n: usize| format!("{}{}{}", "<xdr:grpSp>".repeat(n), rect(BLUE), "</xdr:grpSp>".repeat(n));
    let at = |row: u32, what: &str| between((1, row), (3, row + 1), what);
    let anchors = [
        at(1, &rect(RED)),
        at(2, &deep(5000)),
        at(3, &shape(r#"<a:prstGeom prst="no such outline"/><a:ln w="much"/>"#, "")),
        at(4, &rect(GREEN)),
        at(5, &rect(BLUE)).replace("<xdr:row>5</xdr:row>", "<xdr:row>five</xdr:row>"),
        at(7, "<xdr:unknown/>"),
        at(9, PICTURE),
    ];
    let lie = [mark("fill #ff0000", [COL, ROW, 2 * COL, ROW]), mark("fill #00ff00", [COL, 4 * ROW, 2 * COL, ROW]), mark("picture", [COL, 9 * ROW, 2 * COL, ROW])];
    assert_eq!(on_grid(&cells("H20"), &anchors.concat()), lie);
}

/// What a click selects at a point of the grid, by its columns and rows from the corner.
fn clicked(r: &SmlRenderer, (cols, rows): (f64, f64)) -> Option<ObjectHit> {
    let fc = calibri_font_cache();
    let (gut_w, gut_h) = r.ensure_geom(0, &fc).expect("geometry").geom.gutters();
    r.grid_object_hit(0, gut_w + cols * COL as f64, gut_h + rows * ROW as f64, 0.0, 0.0, &fc)
}

#[test]
fn a_click_selects_the_picture_or_the_chart_that_is_seen_there() {
    let at = |what: &str| between((1, 1), (4, 9), what);
    let clicked = |anchors: &str| clicked(&drawn(&cells("H20"), anchors), (2.5, 5.0)).map(|hit| (hit.kind, hit.key));
    let chart = Some(("chart", "chart::sml::0::rId2".to_string()));
    let picture = Some(("picture", "sml::0::rId1".to_string()));
    let framed = shape(&format!(r#"{RECT}<a:noFill/><a:ln w="9525">{}</a:ln>"#, solid(RED)), "");
    assert_eq!(clicked(&[at(&rect(RED)), at(CHART)].concat()), chart);
    assert_eq!(clicked(&[at(CHART), at(&rect(RED))].concat()), None);
    assert_eq!(clicked(&[at(CHART), at(PICTURE)].concat()), picture);
    assert_eq!(clicked(&[at(PICTURE), at(CHART)].concat()), chart);
    assert_eq!(clicked(&[at(PICTURE), at(&rect(RED))].concat()), None);
    assert_eq!(clicked(&[at(CHART), at(&framed)].concat()), chart, "a frame around it");
    assert_eq!(clicked(&at(&rect(RED))), None);
}

/// A sheet can show one picture several times. The click tells which is selected, one that
/// is turned and one in a group among them, and only that is outlined.
#[test]
fn the_picture_that_was_clicked_is_outlined_and_no_other() {
    let own = |rot: i64| PICTURE.replace("<xdr:spPr/>", &format!(r#"<xdr:spPr><a:xfrm rot="{rot}">{}</a:xfrm></xdr:spPr>"#, emu_box(0, 0, 122, 40)));
    let grouped = group((0, 0, 122, 40), 0, (0, 0, 122, 40), "", &own(0));
    let at = |col: u32, row: u32, what: &str| between((col, row), (col + 2, row + 2), what);
    let anchors = [at(1, 1, PICTURE), at(4, 1, &own(1_800_000)), at(1, 6, &grouped)].concat();
    let mut viewer = Viewer::new().expect("a viewer");
    viewer.load_xlsx(workbook(&cells("H20"), &anchors)).expect("a workbook");
    let drawn = |viewer: &Viewer| viewer.record_grid(0, 0.0, 0.0, 900.0, 600.0, 1.0).expect("grid");
    let plain = drawn(&viewer);
    let is_picture = |cmd: &DrawCmd| matches!(cmd, DrawCmd::DrawImage { .. });
    let pictures: Vec<_> = corners_of_each_rect(&plain).into_iter().filter(|(cmd, _)| is_picture(cmd)).map(|(_, corners)| corners).collect();
    assert_eq!(pictures.len(), 3);
    for (nth, middle) in [(2.0, 2.0), (5.0, 2.0), (2.0, 7.0)].into_iter().enumerate() {
        let LoadedDoc::Sml(sheets) = &viewer.loaded else { panic!("a workbook") };
        let hit = clicked(sheets, middle).expect("a picture");
        assert_eq!((&*hit.key, hit.index), ("sml::0::rId1", nth));
        viewer.doc_set_selected_object_core(Some(SelectedObject { surface: 0, key: hit.key, index: hit.index }));
        let selected = drawn(&viewer);
        let lines = corners_of_each_rect(&selected).into_iter().filter(|(cmd, _)| matches!(cmd, DrawCmd::StrokeRect { .. }));
        assert_eq!(lines.map(|(_, corners)| corners).collect::<Vec<_>>(), [pictures[nth]]);
        viewer.doc_set_selected_object_core(None);
        assert_eq!(drawn(&viewer), plain);
    }
}

/// The pages of a sheet name an object as the grid does, though they have no object that does
/// not print, and each has only those that lie on it. So one that goes on on the next page is
/// one object, with a line around it on both.
#[test]
fn a_picture_on_a_page_is_the_one_of_the_grid() {
    is_the_one_of_the_grid("");
    is_the_one_of_the_grid(r#"<printOptions horizontalCentered="1"/><pageSetup scale="80"/>"#);
}

fn is_the_one_of_the_grid(setup: &str) {
    let unprinted = between((1, 1), (3, 3), PICTURE).replace("<xdr:clientData/>", r#"<xdr:clientData fPrintsWithSheet="0"/>"#);
    // The last picture begins on the first page and ends on the second.
    let anchors = [unprinted, between((1, 5), (3, 7), PICTURE), between((1, 40), (3, 60), PICTURE), between((4, 5), (6, 9), CHART)].concat();
    let mut viewer = Viewer::new().expect("a viewer");
    viewer.load_xlsx(workbook(&(cells("H70") + setup), &anchors)).expect("a workbook");
    let LoadedDoc::Sml(book) = &viewer.loaded else { panic!("a workbook") };
    poll_ready(book.run_layout(&viewer.sml_pages, &Cell::new(0), &viewer.font_cache, |_| Ok(()))).expect("layout");
    let drawn = |page: u32| viewer.record_page(page, None).expect("a page");
    let plain = [0, 1].map(drawn);
    let boxes = |cmds: &[DrawCmd], is: fn(&DrawCmd) -> bool| -> Vec<_> {
        corners_of_each_rect(cmds).into_iter().filter(|(cmd, _)| is(cmd)).map(|(_, corners)| (corners[0], corners[2])).collect()
    };
    let pictures = [0, 1].map(|page: usize| boxes(&plain[page], |cmd| matches!(cmd, DrawCmd::DrawImage { .. })));
    assert_eq!(pictures.each_ref().map(Vec::len), [2, 1]);

    let hit = |page: usize, x: f64, y: f64| book.page_object_hit(page, &viewer.sml_pages, (x, y));
    for (page, nth, index) in [(0, 0, 1), (0, 1, 2), (1, 0, 2)] {
        let ((left, top), (right, bottom)) = pictures[page][nth];
        // What the page has of it.
        let y = if page == 0 { top + 5.0 } else { bottom - 5.0 };
        let (sheet, ObjectHit { kind, key, index: found, rect }) = hit(page, left + 5.0, y).expect("a picture");
        assert_eq!((sheet, kind, &*key, found), (0, "picture", "sml::0::rId1", index));
        let near = |a: f64, b: f64| (a - b).abs() < 1e-6;
        assert!(near(rect.x, left) && near(rect.y, top) && near(rect.x + rect.w, right) && near(rect.y + rect.h, bottom), "{rect:?}");
        assert_eq!(hit(page, left - 5.0, y), None);

        viewer.doc_set_selected_object_core(Some(SelectedObject { surface: sheet, key, index: found }));
        // The chart has a frame of its own.
        let lines = [0, 1].map(|page| {
            let [with, without] = [&drawn(page), &plain[page as usize]].map(|cmds| boxes(cmds, |cmd| matches!(cmd, DrawCmd::StrokeRect { .. })));
            with.into_iter().filter(|line| !without.contains(line)).collect::<Vec<_>>()
        });
        let around = |page: usize, nth: usize| vec![pictures[page][nth]];
        assert_eq!(lines, if index == 1 { [around(0, 0), vec![]] } else { [around(0, 1), around(1, 0)] });
        viewer.doc_set_selected_object_core(None);
        assert_eq!([0, 1].map(drawn), plain);
    }
}

/// A copy of a picture has what the sheet shows of it, where its file does not.
#[test]
fn a_copy_of_a_picture_is_what_the_sheet_shows() {
    let grey = PICTURE.replace(r#"r:embed="rId1"/>"#, r#"r:embed="rId1"><a:grayscl/></a:blip>"#);
    let mut viewer = Viewer::new().expect("a viewer");
    viewer.load_xlsx(workbook(&cells("H20"), &[between((1, 1), (3, 3), PICTURE), between((4, 1), (6, 3), &grey)].concat())).expect("a workbook");
    let copy = |index| viewer.picture_as_shown(0, "sml::0::rId1", index);
    assert_eq!(copy(0), None, "its file shows it");
    let (cmds, size) = copy(1).expect("a drawing");
    assert_eq!((recolor_of_each_image(&cmds), size), (vec![r#"{"gray":true}"#], (2.0 * COL as f64, 2.0 * ROW as f64)));
}

/// What a shape draws past its frame shows even if the frame does not.
#[test]
fn a_shape_shows_as_far_as_its_line_reaches() {
    let thick = shape(&format!(r#"{RECT}<a:ln w="381000">{}</a:ln>"#, solid(RED)), "");
    let mut r = drawn(&cells("H20"), &between((1, 1), (3, 3), &thick));
    // The frame ends at 183 and 60, and half of the line is 20 px.
    let mut shows = |x: i64, y: i64| !grid_from(&mut r, (x as f64, y as f64), (100.0, 100.0)).is_empty();
    assert!(shows(3 * COL + 15, 0));
    assert!(shows(0, 3 * ROW + 15));
    assert!(!shows(3 * COL + 45, 0));
    assert!(!shows(0, 3 * ROW + 45));
}

/// The reflection of a large shape shows far from its frame, and so does that of a picture.
#[test]
fn a_reflection_shows_where_the_frame_does_not() {
    let below = r#"<a:effectLst><a:reflection dir="5400000" sy="-100000"/></a:effectLst>"#;
    let picture = PICTURE.replace("<xdr:spPr/>", &format!("<xdr:spPr>{RECT}{below}</xdr:spPr>"));
    let styled = |effects: &str| shape(&format!("{RECT}{}{effects}", solid(RED)), "");
    for (what, object, want) in [("shape", styled(below), 1), ("picture", picture, 1), ("plain", styled(""), 0)] {
        // The frame ends at 800, and the reflection at 1580.
        let mut r = drawn(&cells("H90"), &between((1, 1), (9, 40), &object));
        let (cmds, _) = grid_cmds(&mut r, (0.0, 1300.0), (100.0, 100.0), &calibri_font_cache());
        assert_eq!(objects_with_effects(&cmds).len(), want, "{what}");
    }
}

/// All parts of the grid, frames and pages have one shape, which is made ready once.
#[test]
fn a_shape_is_made_ready_once() {
    let r = drawn(&cells("C120"), &between((1, 1), (3, 100), &rect(RED)));
    let fc = calibri_font_cache();
    let shape_of = |page: &SheetPage| match &page.objects[0].what {
        Placed::Shape(shape) => shape.clone(),
        _ => panic!("a shape"),
    };
    let same = |shapes: [Rc<PlacedShape>; 2]| Rc::ptr_eq(&shapes[0], &shapes[1]);
    let window = |r0, r1| shape_of(&r.window_page(0, &fc, r0, r1, 800.0).expect("a window"));
    assert!(same([window(1, 20), window(40, 60)]), "two views");
    let pages = r.paginate_all(&fc);
    assert!(same([shape_of(&pages[0]), shape_of(&pages[1])]), "two pages");
}

// ─── Limits ──────────────────────────────────────────────────────────────────

#[test]
fn a_sheet_has_at_most_so_many_objects() {
    let own = (0, 0, 10, 10);
    let members = "<xdr:sp/>".repeat(1000);
    let anchors = between((1, 1), (2, 2), &group(own, 0, own, "", &members)).repeat(MAX_OBJECTS / 1000 + 1);
    let r = drawn(&cells("A1"), &anchors);
    fn count(member: &Member) -> usize {
        match &member.what {
            What::Group { members, .. } => 1 + members.iter().map(count).sum::<usize>(),
            _ => 1,
        }
    }
    assert_eq!(r.drawings["S"].iter().map(|object| count(&object.what)).sum::<usize>(), MAX_OBJECTS);
}

#[test]
fn a_view_draws_at_most_so_many_objects_the_topmost() {
    let pile = [between((1, 1), (3, 3), &rect(BLUE)), between((1, 1), (3, 3), &rect(RED)).repeat(MAX_IN_VIEW)].concat();
    let elsewhere = between((1, 50), (3, 53), &rect(GREEN));
    let seen = grid_from(&mut drawn(&cells("H60"), &[&elsewhere, &pile, &elsewhere].map(String::as_str).concat()), (0.0, 0.0), (800.0, 400.0));
    assert_eq!(seen.len(), MAX_IN_VIEW);
    assert!(seen.iter().all(|mark| mark.0 == "fill #ff0000"), "the one under them all is left out");
}

/// The names under which the pictures of a file are drawn on the grid and on its first page.
#[cfg(feature = "emf")]
fn pictures(viewer: &mut Viewer, picture: (&str, &str)) -> [Vec<String>; 2] {
    viewer.load_xlsx(workbook_with(picture, &cells("H30"), &between((1, 3), (3, 5), PICTURE))).expect("a workbook");
    let LoadedDoc::Sml(sml) = &viewer.loaded else { panic!("no spreadsheet") };
    *viewer.sml_pages.borrow_mut() = sml.paginate_all(&viewer.font_cache);
    let names = |list: &[DrawCmd]| list.iter().filter_map(|cmd| if let DrawCmd::DrawImage { key, .. } = cmd { Some(key.clone()) } else { None }).collect();
    [names(&viewer.record_grid(0, 0.0, 0.0, 900.0, 600.0, 1.0).expect("grid")), names(&viewer.record_page(0, None).expect("page"))]
}

#[cfg(feature = "emf")]
#[test]
fn the_fonts_of_a_metafile_are_among_those_to_load() {
    let mut viewer = Viewer::new().expect("a viewer");
    viewer.font_cache = calibri_font_cache();
    let metafile = crate::emf::tests::emf_in_fonts(&[("Georgia", 0), ("System", 0)]);
    pictures(&mut viewer, ("image1.emf", &String::from_utf8(metafile).expect("ASCII")));
    let plan = viewer.families_used_native();
    assert!(plan.iter().any(|family| family == "Georgia"), "{plan:?}");
    assert!(plan.iter().all(|family| family != "System"), "{plan:?}");
}

/// The page draws the metafile itself when it is told how large, and has the result under that
/// name. A picture of the next file with the same name is not one.
#[cfg(feature = "emf")]
#[test]
fn a_metafile_is_drawn_from_what_it_says() {
    use crate::emf::{records, take_requests, tests::emf_with};
    let mut viewer = Viewer::new().expect("a viewer");
    viewer.font_cache = calibri_font_cache();
    let mut metafile = emf_with(records::EMR_LINETO, &[5, 0, 0, 0, 5, 0, 0, 0]);
    // The parts of a file are text here, so the sizes of its screen are small numbers.
    metafile[72..88].copy_from_slice(&[100, 0, 0, 0].repeat(4));
    let metafile = String::from_utf8(metafile).expect("only small numbers");
    let [grid, page] = pictures(&mut viewer, ("image1.emf", &metafile));
    assert_eq!(grid.len(), 1);
    assert!(grid[0].starts_with("emf-pic:"), "{grid:?}");
    assert_eq!(grid, page);
    assert_eq!(take_requests(), [(grid[0].clone(), 2.0 * COL as f64, 2.0 * ROW as f64)]);
    let [grid, page] = pictures(&mut viewer, ("image1.png", "a picture"));
    assert!(grid.len() == 1 && !grid[0].contains("emf"), "{grid:?}");
    assert_eq!(grid, page);
}
