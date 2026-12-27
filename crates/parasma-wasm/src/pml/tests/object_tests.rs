//! The objects of a slide together: which lies over which, what groups do to each kind of
//! them, and what stands for an embedded object.

use super::deck_tests::{drawn, shape, slide, with_background, Parts, MAP};
use super::{calibri_font_cache, CHART_PART};
use crate::engine::displaylist::{corners_of_each_rect, landed, transform_at_each_cmd, DrawCmd};
use crate::engine::fonts::FontCache;
use crate::engine::selected::SelectedObject;
use crate::engine::transform::tests::{assert_points, quarter_turned};
use crate::engine::transform::Xywh;
use crate::pml::links::link_at;
use crate::pml::select::{hit_test, hit_test_object, PmlTarget};
use crate::pml::shape::SlidePage;
use crate::{LoadedDoc, SearchOpts, Viewer};

/// A box on a slide, in px, as an `xfrm` with the attributes `turn`.
fn xfrm(prefix: &str, (x, y, w, h): (i64, i64, i64, i64), turn: &str) -> String {
    let [x, y, w, h] = [x, y, w, h].map(|px| px * 9525);
    format!(r#"<{prefix}:xfrm {turn}><a:off x="{x}" y="{y}"/><a:ext cx="{w}" cy="{h}"/></{prefix}:xfrm>"#)
}

/// A shape in `at` with the fill `fill`, a colour or none, and the text `text`.
pub(super) fn sp(at: (i64, i64, i64, i64), fill: &str, text: &str) -> String {
    let fill = if fill.is_empty() { String::new() } else { format!(r#"<a:solidFill><a:srgbClr val="{fill}"/></a:solidFill>"#) };
    let body = if text.is_empty() { String::new() } else { format!(r#"<p:txBody><a:bodyPr lIns="0" tIns="0" rIns="0" bIns="0"/><a:p><a:r><a:rPr sz="1200"/><a:t>{text}</a:t></a:r></a:p></p:txBody>"#) };
    format!(r#"<p:sp><p:spPr>{}<a:prstGeom prst="rect"/>{fill}</p:spPr>{body}</p:sp>"#, xfrm("a", at, ""))
}

pub(super) fn pic(at: (i64, i64, i64, i64), turn: &str) -> String {
    format!(r#"<p:pic><p:blipFill><a:blip r:embed="i"/></p:blipFill><p:spPr>{}</p:spPr></p:pic>"#, xfrm("a", at, turn))
}

fn line(at: (i64, i64, i64, i64), turn: &str) -> String {
    format!(r#"<p:cxnSp><p:spPr>{}<a:prstGeom prst="line"/><a:ln w="9525"><a:solidFill><a:srgbClr val="00FF00"/></a:solidFill></a:ln></p:spPr></p:cxnSp>"#, xfrm("a", at, turn))
}

pub(super) fn frame(at: (i64, i64, i64, i64), data: &str) -> String {
    format!(r#"<p:graphicFrame>{}<a:graphic><a:graphicData>{data}</a:graphicData></a:graphic></p:graphicFrame>"#, xfrm("p", at, ""))
}

/// A table of one cell, 100 by 50 px, with the fill `fill` and the text `text`.
pub(super) fn table(at: (i64, i64), fill: &str, text: &str) -> String {
    let fill = if fill.is_empty() { String::new() } else { format!(r#"<a:solidFill><a:srgbClr val="{fill}"/></a:solidFill>"#) };
    let cell = format!(r#"<a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:rPr sz="1200"/><a:t>{text}</a:t></a:r></a:p></a:txBody><a:tcPr marL="0" marT="0">{fill}</a:tcPr></a:tc>"#);
    frame((at.0, at.1, 100, 50), &format!(r#"<a:tbl><a:tblPr/><a:tblGrid><a:gridCol w="952500"/></a:tblGrid><a:tr h="476250">{cell}</a:tr></a:tbl>"#))
}

/// `members` in a group whose box is `at` and that turns by `turn`.
pub(super) fn group(at: (i64, i64, i64, i64), turn: &str, members: &str) -> String {
    let xfrm = xfrm("a", at, turn);
    let child = xfrm.replace("a:off", "a:chOff").replace("a:ext", "a:chExt");
    let child = &child[child.find("<a:chOff").expect("a box")..];
    format!("<p:grpSp><p:grpSpPr>{}{child}</p:grpSpPr>{members}</p:grpSp>", xfrm.trim_end_matches("</a:xfrm>"))
}

/// A deck of one slide with `objects`, whose picture `i` is the file `name`, and whose chart
/// is `c`.
fn deck_with((name, picture): (&str, &str), xml: &str) -> Parts {
    let target = format!("../media/{name}");
    Parts::default()
        .presentation(&["slide1"], &["slide1"])
        .master(1, "112233", MAP, "")
        .part("ppt/slides/slide1.xml", xml, &[("l", "slideLayout", "../slideLayouts/slideLayout1.xml"), ("i", "image", &target), ("c", "chart", "../charts/chart1.xml"), ("h", "hyperlink", "https://a.test/")])
        .part(&format!("ppt/media/{name}"), picture, &[])
        .part("ppt/charts/chart1.xml", CHART_PART, &[])
}

pub(super) fn deck(objects: &str) -> Parts {
    deck_with(("image1.png", "a picture"), &slide(objects, ""))
}

fn page(objects: &str) -> (SlidePage, FontCache) {
    let fonts = calibri_font_cache();
    let page = deck(objects).load().build_pages_for_test(&fonts).remove(0);
    (page, fonts)
}

/// What `cmds` draw, in one word each: the colour of a fill or a line, the name of a picture,
/// a text.
pub(super) fn marks(cmds: &[DrawCmd]) -> Vec<String> {
    let (mut fill, mut pen, mut out): (_, _, Vec<String>) = (String::new(), String::new(), Vec::new());
    for cmd in cmds {
        match cmd {
            DrawCmd::SetFillStyle(css) => fill.clone_from(css),
            DrawCmd::SetStrokeStyle(css) => pen.clone_from(css),
            DrawCmd::Fill | DrawCmd::FillRect { .. } => out.push(fill.clone()),
            DrawCmd::Stroke | DrawCmd::StrokeRect { .. } => out.push(pen.clone()),
            DrawCmd::DrawImage { key, .. } => out.push(key.clone()),
            DrawCmd::FillText { text, .. } => out.push(text.clone()),
            _ => {}
        }
    }
    out
}

pub(super) const PICTURE: &str = "pml::0::i";

// ─── Order ──────────────────────────────────────────────────────────────────

/// §19.3.1.45: the objects of a slide lie over each other as they follow in the file, of
/// whatever kind they are, and those of a group where the group is.
#[test]
fn each_object_lies_over_those_before_it() {
    let at = (0, 0, 100, 50);
    let objects = [
        sp(at, "110000", ""),
        table((0, 0), "220000", "cell"),
        group(at, "", &(sp(at, "330000", "") + &pic(at, ""))),
        line(at, ""),
        sp(at, "440000", "top"),
    ];
    let shown = |objects: &[String]| marks(&drawn(&deck(&objects.concat()))[0])[1..].to_vec();
    assert_eq!(shown(&objects), ["#110000", "#220000", "cell", "#330000", PICTURE, "#00ff00", "#440000", "top"]);
    let turned: Vec<String> = objects.iter().rev().cloned().collect();
    assert_eq!(shown(&turned), ["#440000", "top", "#00ff00", "#330000", PICTURE, "#220000", "cell", "#110000"]);
}

/// The labels of a chart are aligned in their own way. A text after it begins where it is
/// laid, on the line that it is laid on.
#[test]
fn a_text_after_a_chart_stands_where_it_would_without() {
    let chart = frame((0, 0, 400, 300), r#"<c:chart xmlns:c="c" r:id="c"/>"#);
    let cmds = &drawn(&deck(&(chart + &sp((0, 0, 100, 50), "", "after"))))[0];
    let (mut state, mut saved, mut found) = (("start", "alphabetic"), Vec::new(), None);
    for cmd in cmds {
        match cmd {
            DrawCmd::Save => saved.push(state),
            DrawCmd::Restore => state = saved.pop().expect("a saved state"),
            DrawCmd::SetTextAlign(align) => state.0 = align,
            DrawCmd::SetTextBaseline(baseline) => state.1 = baseline,
            DrawCmd::FillText { text, .. } if text == "after" => found = Some(state),
            _ => {}
        }
    }
    assert!(cmds.iter().any(|cmd| matches!(cmd, DrawCmd::SetTextAlign(align) if align != "start")), "the chart has labels");
    assert_eq!(found, Some(("start", "alphabetic")));
}

/// §20.1.2.2.8 `@hidden`.
#[test]
fn a_hidden_object_is_not_there() {
    let at = (0, 0, 100, 50);
    let named = |object: String, tag: &str, hidden: &str| object.replacen(&format!("<p:{tag}>"), &format!(r#"<p:{tag}><p:nvX><p:cNvPr id="2" name="N" hidden="{hidden}"/></p:nvX>"#), 1);
    let all = |hidden: &str| {
        [
            named(sp(at, "110000", "x"), "sp", hidden),
            named(pic(at, ""), "pic", hidden),
            named(line(at, ""), "cxnSp", hidden),
            named(table((0, 0), "220000", "x"), "graphicFrame", hidden),
            named(group(at, "", &sp(at, "330000", "x")), "grpSp", hidden),
        ]
        .concat()
    };
    assert_eq!(page(&all("0")).0.objects.len(), 5);
    assert_eq!(page(&all("1")).0.objects.len(), 0);
}

// ─── Groups ─────────────────────────────────────────────────────────────────

/// Where the corners of the picture and the ends of the line in `objects` land.
fn landed_members(objects: &str) -> (Vec<(f64, f64)>, Vec<(f64, f64)>) {
    let cmds = &drawn(&deck(objects))[0];
    let picture = corners_of_each_rect(cmds).into_iter().find(|(cmd, _)| matches!(cmd, DrawCmd::DrawImage { .. })).expect("a picture").1;
    let ends = transform_at_each_cmd(cmds).into_iter().filter_map(|(cmd, m)| match *cmd {
        DrawCmd::MoveTo { x, y } | DrawCmd::LineTo { x, y } => Some(landed(&m, (x, y))),
        _ => None,
    });
    (picture.to_vec(), ends.collect())
}

/// §20.1.7.5: a group turns and mirrors what is in it as a whole, pictures and lines too.
#[test]
fn a_group_places_its_pictures_and_lines() {
    let members = pic((100, 100, 80, 40), "") + &line((100, 200, 80, 40), "");
    let on_slide = ((100.0, 100.0, 80.0, 40.0), [(100.0, 200.0), (180.0, 240.0)]);
    // The group is 200 by 200 px, and its centre is at (200, 200).
    let at = (100, 100, 200, 200);
    let corners = |(x, y, w, h): Xywh| [(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
    let turn = |(x, y): (f64, f64)| (200.0 - (y - 200.0), 200.0 + (x - 200.0));
    let mirror = |(x, y): (f64, f64)| (400.0 - x, y);
    for (attrs, to) in [
        ("", &(|p| p) as &dyn Fn((f64, f64)) -> (f64, f64)),
        (r#"rot="5400000""#, &turn),
        (r#"flipH="1""#, &mirror),
        (r#"rot="5400000" flipH="1""#, &|p| turn(mirror(p))),
    ] {
        let (picture, ends) = landed_members(&group(at, attrs, &members));
        assert_points(&picture, &corners(on_slide.0).map(to), attrs);
        assert_points(&ends, &on_slide.1.map(to), attrs);
    }
    // One in a group of its own that turns is turned twice.
    let inner = group(at, r#"rot="5400000""#, &members);
    let (picture, _) = landed_members(&group(at, r#"rot="5400000""#, &inner));
    assert_points(&picture, &corners(on_slide.0).map(|p| turn(turn(p))), "a group in a group");
}

/// A group also scales what is in it. A picture that turns by itself is turned further.
#[test]
fn a_group_scales_and_turns_a_turned_picture() {
    let members = pic((0, 0, 100, 50), r#"rot="5400000""#);
    let scaled = group((0, 0, 100, 100), "", &members).replacen(r#"<a:ext cx="952500" cy="952500"/>"#, r#"<a:ext cx="1905000" cy="1905000"/>"#, 1);
    assert_points(&landed_members_of_picture(&scaled), &quarter_turned((0.0, 0.0, 200.0, 100.0)), "twice as large");
}

fn landed_members_of_picture(objects: &str) -> Vec<(f64, f64)> {
    landed_members(objects).0
}

/// Tables stay upright in a group that turns, and a chart turns with it.
#[test]
fn a_group_takes_its_tables_and_charts_with_it() {
    let chart = frame((100, 100, 100, 50), r#"<c:chart xmlns:c="c" r:id="c"/>"#);
    let (page, _) = page(&group((100, 100, 200, 200), r#"rot="10800000""#, &(table((100, 100), "", "x") + &chart)));
    let cell = &page.tables()[0].cells[0];
    assert_eq!((cell.x, cell.y, cell.w, cell.h), (200.0, 250.0, 100.0, 50.0));
    let chart = page.charts()[0].clone();
    assert_points(&[chart.transform.apply(100.0, 100.0)], &[(300.0, 300.0)], "the corner of the chart");
}

// ─── Embedded objects ───────────────────────────────────────────────────────

/// §19.3.2.4: an embedded object shows the picture in it, in the place of its frame. Programs
/// write it twice, first for those that know only the older drawings.
#[test]
fn an_embedded_object_shows_its_picture() {
    let old = r#"<p:oleObj spid="_x0000_s1026" name="Equation" r:id="o"/>"#;
    let new = format!(r#"<p:oleObj name="Equation" r:id="o"><p:embed/>{}</p:oleObj>"#, pic((0, 0, 10, 10), ""));
    let both = format!(r#"<mc:AlternateContent xmlns:mc="mc"><mc:Choice Requires="v">{old}</mc:Choice><mc:Fallback>{new}</mc:Fallback></mc:AlternateContent>"#);
    for data in [&new, &both] {
        let (page, _) = page(&group((0, 0, 400, 400), "", &frame((40, 50, 60, 70), data)));
        let shown: Vec<_> = page.pictures().into_iter().map(|pic| (pic.image_key.as_str(), pic.frame())).collect();
        assert_eq!(shown, [(PICTURE, (40.0, 50.0, 60.0, 70.0))]);
    }
    assert!(page(&frame((40, 50, 60, 70), old)).0.objects.is_empty(), "there is no picture");
}

// ─── Metafiles ──────────────────────────────────────────────────────────────

pub(super) fn viewer(deck: &Parts) -> Viewer {
    let mut viewer = Viewer::new().expect("a viewer");
    viewer.font_cache = calibri_font_cache();
    viewer.load_pptx(deck.bytes()).expect("a deck");
    let LoadedDoc::Pml(slides) = &viewer.loaded else { panic!("no deck") };
    let pages = slides.build_pages_for_test(&viewer.font_cache);
    *viewer.pml_pages.borrow_mut() = pages;
    viewer
}

/// A metafile shows as a picture, as the fill of a shape and as the background. The page draws
/// it once it is told how large, and has the result under the name that the slide asks for.
/// One that cannot be drawn has a placeholder only where it is a picture of its own: in a
/// fill, that would hide what lies under the shape.
#[cfg(feature = "emf")]
#[test]
fn a_metafile_is_a_picture_a_fill_and_a_background() {
    use crate::emf::{records, take_requests, tests::emf_with};
    let mut metafile = emf_with(records::EMR_LINETO, &[5, 0, 0, 0, 5, 0, 0, 0]);
    // The parts of a file are text here, so the sizes of its screen are small numbers.
    metafile[72..88].copy_from_slice(&[100, 0, 0, 0].repeat(4));
    let metafile = String::from_utf8(metafile).expect("only small numbers");
    let fill = r#"<a:blipFill><a:blip r:embed="i"/><a:stretch/></a:blipFill>"#;
    let objects = shape(&format!(r#"<a:prstGeom prst="rect"/>{fill}"#), "") + &pic((0, 0, 60, 40), "");
    let xml = with_background(&slide(&objects, ""), &format!("<p:bg><p:bgPr>{fill}</p:bgPr></p:bg>"));

    let sizes = [(960.0, 720.0), (96.0, 96.0), (60.0, 40.0)];
    for (name, picture, key) in [("a.emf", metafile.as_str(), "emf-pic:pml::0::i"), ("a.png", "a picture", PICTURE)] {
        let cmds = viewer(&deck_with((name, picture), &xml)).record_page(0, None).expect("a page");
        let drawn: Vec<_> = cmds.iter().filter_map(|cmd| if let DrawCmd::DrawImage { key, dw, dh, .. } = cmd { Some((key.as_str(), (*dw, *dh))) } else { None }).collect();
        assert_eq!(drawn, sizes.map(|size| (key, size)));
        let mut leaves_missing = false;
        let mut placeholders = Vec::new();
        for cmd in &cmds {
            match cmd {
                DrawCmd::LeaveMissingImages(on) => leaves_missing = *on,
                DrawCmd::DrawImage { .. } => placeholders.push(!leaves_missing),
                _ => {}
            }
        }
        assert_eq!(placeholders, [false, false, true]);
        let asked: Vec<_> = take_requests().into_iter().map(|(_, w, h)| (w, h)).collect();
        assert_eq!(asked, if name == "a.emf" { sizes.to_vec() } else { Vec::new() });
    }
}

/// A slide can show one picture several times. The one that was clicked is outlined, and no
/// other.
#[test]
fn the_picture_that_was_clicked_is_outlined_and_no_other() {
    let pictures = pic((0, 0, 60, 40), "") + &pic((100, 0, 60, 40), "");
    let viewer = viewer(&deck_with(("a.png", "a picture"), &slide(&pictures, "")));
    let lines = || -> Vec<Xywh> {
        let cmds = viewer.record_page(0, None).expect("the slide");
        cmds.iter().filter_map(|cmd| if let DrawCmd::StrokeRect { x, y, w, h } = *cmd { Some((x, y, w, h)) } else { None }).collect()
    };
    assert_eq!(lines(), []);
    for at in [0.0, 100.0] {
        let hit = hit_test_object(&viewer.pml_pages.borrow()[0], at + 30.0, 20.0).expect("a picture");
        viewer.doc_set_selected_object_core(Some(SelectedObject { surface: 0, key: hit.key, index: hit.index }));
        assert_eq!(lines(), [(at, 0.0, 60.0, 40.0)]);
    }
}

/// A copy of a picture has what the slide shows of it, where its file does not: of a metafile, and
/// of the one in grey where the same file is there twice.
#[cfg(feature = "emf")]
#[test]
fn a_copy_of_a_picture_is_what_the_slide_shows() {
    use crate::engine::displaylist::recolor_of_each_image;
    use crate::pml::select::hit_test_object;
    let copies = |name: &str, bytes: &str| -> Vec<Option<(Vec<DrawCmd>, (f64, f64))>> {
        let grey = pic((100, 0, 60, 40), "").replace(r#"r:embed="i"/>"#, r#"r:embed="i"><a:grayscl/></a:blip>"#);
        let viewer = viewer(&deck_with((name, bytes), &slide(&(pic((0, 0, 60, 40), "") + &grey), "")));
        [30.0, 130.0].map(|x| {
            let hit = hit_test_object(&viewer.pml_pages.borrow()[0], x, 20.0).expect("a picture");
            viewer.picture_as_shown(0, &hit.key, hit.index)
        }).into()
    };
    let shown = copies("a.png", "a picture");
    let [None, Some((grey, (60.0, 40.0)))] = &shown[..] else { panic!("{shown:?}") };
    assert_eq!(recolor_of_each_image(grey), [r#"{"gray":true}"#]);

    let metafile = String::from_utf8(crate::emf::tests::emf_in_fonts(&[("Georgia", 0), ("System", 0)])).expect("ASCII");
    let shown = copies("a.emf", &metafile);
    let [Some((plain, _)), Some((grey, _))] = &shown[..] else { panic!("{shown:?}") };
    assert!(matches!(&plain[..], [DrawCmd::DrawImage { key, .. }] if key == "emf-pic:pml::0::i"), "{plain:?}");
    assert!(matches!(&grey[..], [DrawCmd::DrawImageRecolored { key, .. }] if key == "emf-pic:pml::0::i"), "{grey:?}");
}

#[cfg(feature = "emf")]
#[test]
fn the_fonts_of_a_metafile_are_among_those_to_load() {
    let metafile = String::from_utf8(crate::emf::tests::emf_in_fonts(&[("Georgia", 0), ("System", 0)])).expect("ASCII");
    let plan = viewer(&deck_with(("a.emf", &metafile), &slide(&pic((0, 0, 60, 40), ""), ""))).families_used_native();
    assert!(plan.iter().any(|family| family == "Georgia"), "{plan:?}");
}

// ─── Diagrams ───────────────────────────────────────────────────────────────

/// A shape of a diagram has a box for its text (`dsp:txXfrm`), which moves and scales with it.
/// Where the shape is turned, that says how much of the turn the text does not take.
#[test]
fn a_text_of_a_diagram_stands_in_its_own_box() {
    let sp = |turn: &str, text_turn: &str| {
        let text = xfrm("p", (100, 200, 200, 100), text_turn).replace("p:xfrm", "p:txXfrm");
        let shape = sp((0, 0, 400, 400), "112233", "text").replacen("<a:xfrm ", &format!("<a:xfrm {turn} "), 1);
        shape.replace("</p:sp>", &format!("{text}</p:sp>"))
    };
    // The frame of the diagram is 96 px at (96, 0), so it is a quarter of a shape of 400 px.
    let laid = |turn: &str, text_turn: &str| {
        let page = super::deck_tests::diagram(&["slide1"], 1, &sp(turn, text_turn)).pages().remove(0);
        let shape = page.shapes()[0].clone();
        let (x, y, w, h) = shape.room.frame;
        [(x, y), (x + w, y + h)].map(|(x, y)| shape.text_transform.apply(x, y))
    };
    let to = |x: f64, y: f64| (96.0 + x * 0.24, y * 0.24);
    let upright = [to(100.0, 200.0), to(300.0, 300.0)];
    assert_points(&laid("", ""), &upright, "upright");
    assert_points(&laid(r#"rot="5400000""#, r#"rot="-5400000""#), &upright, "a turned shape with an upright text");
    assert_points(&laid(r#"rot="10800000""#, ""), &[upright[1], upright[0]], "a text that turns with its shape");
}

// ─── What a click is on ─────────────────────────────────────────────────────

/// What a click at a point of a slide with `objects` takes hold of: the picture, or the
/// shape or cell by its place among the objects.
fn on_top(objects: &str, (x, y): (f64, f64)) -> Option<Result<PmlTarget, &'static str>> {
    let (page, fonts) = page(objects);
    let text = hit_test(&page, 0, x, y, None, &fonts).map(|hit| Ok(hit.target));
    let picture = hit_test_object(&page, x, y).map(|hit| {
        assert_eq!(hit.key, PICTURE);
        Err("picture")
    });
    assert!(text.is_none() || picture.is_none(), "one of them");
    text.or(picture)
}

#[test]
fn a_click_is_on_what_lies_on_top() {
    let (at, on_words, beside) = ((0, 0, 200, 100), (5.0, 8.0), (150.0, 80.0));
    let (picture, words, filled) = (pic(at, ""), sp(at, "", "words"), sp(at, "112233", "words"));
    let shape = |at| Some(Ok(PmlTarget::Shape(at)));
    let is_picture = Some(Err("picture"));

    let over = |objects: &[&String]| [on_words, beside].map(|point| on_top(&objects.iter().map(|object| object.as_str()).collect::<String>(), point));
    assert_eq!(over(&[&words, &picture]), [is_picture; 2], "a picture over a text");
    assert_eq!(over(&[&picture, &words]), [shape(1), is_picture], "a text box over a picture has its words");
    assert_eq!(over(&[&picture, &filled]), [shape(1); 2], "a filled one has all of its box");
    assert_eq!(over(&[&filled, &words]), [shape(1); 2]);
    assert_eq!(over(&[&words, &sp(at, "112233", "")]), [None; 2], "a filled shape without a text covers one");
    assert_eq!(over(&[&words, &sp(at, "", ""), &line(at, "")]), [shape(0); 2], "a frame and a line cover nothing");
    assert_eq!(over(&[&picture, &frame(at, r#"<c:chart xmlns:c="c" r:id="c"/>"#)]), [None; 2], "a chart covers a picture");

    let cell = |fill: &str| table((0, 0), fill, "cell");
    let in_table = |table| Some(Ok(PmlTarget::TableCell { table, cell: 0 }));
    let points = [(5.0, 8.0), (90.0, 45.0)];
    assert_eq!(points.map(|point| on_top(&(picture.clone() + &cell("")), point)), [in_table(1), is_picture]);
    assert_eq!(points.map(|point| on_top(&(picture.clone() + &cell("112233")), point)), [in_table(1); 2]);
    assert_eq!(points.map(|point| on_top(&(cell("112233") + &picture), point)), [is_picture; 2]);
}

/// What is in a turned group is clicked where it is drawn, and its words are found there.
#[test]
fn a_click_finds_the_members_of_a_turned_group() {
    let at = (100, 100, 200, 200);
    let objects = group(at, r#"rot="10800000""#, &(pic((100, 100, 100, 50), "") + &sp((100, 250, 100, 50), "112233", "words")));
    // The first lies at the upper left before the group is turned half round.
    assert_eq!(on_top(&objects, (250.0, 275.0)), Some(Err("picture")));
    assert_eq!(on_top(&objects, (150.0, 125.0)), None);
    assert_eq!(on_top(&objects, (250.0, 125.0)), Some(Ok(PmlTarget::Shape(1))));
    let (page, fonts) = page(&objects);
    // The text runs from right to left now, and its line is at the foot.
    let byte = |x| hit_test(&page, 0, x, 142.0, None, &fonts).map(|hit| hit.byte);
    assert_eq!([byte(299.0), byte(205.0)], [Some(0), Some(5)]);
}

/// A link on something that lies under a picture is not followed.
#[test]
fn a_picture_covers_the_link_under_it() {
    let linked = sp((0, 0, 200, 100), "112233", "").replace("<p:spPr>", r#"<p:nvSpPr><p:cNvPr id="2" name="S"><a:hlinkClick r:id="h"/></p:cNvPr></p:nvSpPr><p:spPr>"#);
    let picture = pic((0, 0, 100, 100), "");
    let links = |objects: &str| {
        let (page, fonts) = page(objects);
        [50.0, 150.0].map(|x| link_at(&page, (x, 50.0), &fonts).map(|link| link.to_string()))
    };
    let link = Some("url:https://a.test/".to_string());
    assert_eq!(links(&(linked.clone() + &picture)), [None, link.clone()]);
    assert_eq!(links(&(picture + &linked)), [link.clone(), link]);
}

/// The matches of a search are numbered through the objects in their order, and the one with a
/// number is the one that is marked.
#[test]
fn a_search_goes_through_the_objects_in_their_order() {
    let objects = table((0, 0), "", "word") + &sp((0, 100, 100, 50), "", "word word") + &pic((0, 200, 10, 10), "") + &table((0, 300), "", "word");
    let viewer = viewer(&deck(&objects));
    *viewer.search_query.borrow_mut() = "word".to_string();
    let tops: Vec<f64> = viewer.search_pml_slide(0, &viewer.pml_pages.borrow()[0], "word", SearchOpts::default()).iter().map(|found| found.y).collect();
    assert_eq!(tops, [0.0, 100.0, 100.0, 300.0]);
    for (n, top) in tops.into_iter().enumerate() {
        viewer.search_active.set(Some((0, n)));
        let cmds = viewer.record_page(0, None).expect("a page");
        let mut fill = "";
        let marked: Vec<f64> = cmds
            .iter()
            .filter_map(|cmd| match cmd {
                DrawCmd::SetFillStyle(css) => {
                    fill = css;
                    None
                }
                DrawCmd::FillRect { y, .. } if fill == crate::SEARCH_ACTIVE_COLOR => Some(*y),
                _ => None,
            })
            .collect();
        assert_eq!(marked.len(), 1);
        assert!((top..top + 50.0).contains(&marked[0]), "number {n} at {marked:?}");
    }
}
