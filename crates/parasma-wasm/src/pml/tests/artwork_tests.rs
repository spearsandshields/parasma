//! What the template of a slide draws on it.

use std::cell::{Cell, RefCell};

use super::calibri_font_cache;
use super::deck_tests::{drawn, Parts, DARK, MAP, NAMES};
use super::object_tests::{group, marks, pic, sp, table, viewer};
use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::pml::artwork::Artwork;
use crate::pml::links::link_at;
use crate::pml::select::{hit_test, hit_test_object};
use crate::SearchOpts;

const AT: (i64, i64, i64, i64) = (0, 0, 100, 50);

/// The slides `slides`, each its attributes, its objects and what follows them, on a layout
/// with the attributes and the objects `layout`, on a master with the objects `master`.
fn deck(master: &str, layout: (&str, &str), slides: &[(&str, &str, &str)]) -> Parts {
    let tree = |objects: &str| format!("<p:cSld><p:spTree>{objects}</p:spTree></p:cSld>");
    let names: Vec<String> = (1..=slides.len()).map(|n| format!("slide{n}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let picture = ("i", "image", "../media/image1.png");
    let link = ("h", "hyperlink", "https://a.test/");
    let mut deck = Parts::default()
        .presentation(&names, &names)
        .part("ppt/theme/theme1.xml", super::THEME1, &[])
        .part("ppt/media/image1.png", "a picture", &[])
        .part("ppt/slideMasters/slideMaster1.xml", &format!("<p:sldMaster {NAMES}>{}<p:clrMap {MAP}/></p:sldMaster>", tree(master)), &[("t", "theme", "../theme/theme1.xml"), picture, link])
        .part("ppt/slideLayouts/slideLayout1.xml", &format!("<p:sldLayout {NAMES} {}>{}</p:sldLayout>", layout.0, tree(layout.1)), &[("m", "slideMaster", "../slideMasters/slideMaster1.xml"), picture]);
    for (name, (attrs, objects, after)) in names.iter().zip(slides) {
        let xml = format!("<p:sld {NAMES} {attrs}>{}{after}</p:sld>", tree(objects));
        deck = deck.part(&format!("ppt/slides/{name}.xml"), &xml, &[("l", "slideLayout", "../slideLayouts/slideLayout1.xml"), picture]);
    }
    deck
}

/// What each slide of the deck draws over its background.
fn shown(deck: &Parts) -> Vec<Vec<String>> {
    drawn(deck).iter().map(|cmds| marks(cmds)[1..].to_vec()).collect()
}

const HIDES: &str = r#"showMasterSp="0""#;

/// §19.3.1.42, §19.3.1.39: the objects of the master lie under those of the layout, and both
/// under those of the slide, with the pictures of the part that each is in.
#[test]
fn a_slide_lies_over_its_layout_and_that_over_its_master() {
    let art = |colour: &str| sp(AT, colour, "") + &group(AT, "", &pic(AT, ""));
    let own = |colour: &str| art(colour);
    let slides = shown(&deck(&art("110000"), ("", &art("220000")), &[("", &own("330000"), ""), ("", &own("440000"), "")]));
    let template = ["#110000", "pml::ppt/slideMasters/slideMaster1.xml::i", "#220000", "pml::ppt/slideLayouts/slideLayout1.xml::i"];
    assert_eq!(slides[0], [&template[..], &["#330000", "pml::0::i"]].concat());
    assert_eq!(slides[1], [&template[..], &["#440000", "pml::1::i"]].concat());
}

/// §19.3.1.38, §19.3.1.39 `@showMasterSp`.
#[test]
fn a_slide_and_a_layout_can_hide_what_is_under_them() {
    let (master, layout, own) = (sp(AT, "110000", ""), sp(AT, "220000", ""), sp(AT, "330000", ""));
    let slides = [("", &*own, ""), (HIDES, &*own, ""), (r#"showMasterSp="1""#, &*own, "")];
    let all = ["#110000", "#220000", "#330000"];
    assert_eq!(shown(&deck(&master, ("", &layout), &slides)), [&all[..], &all[2..], &all]);
    assert_eq!(shown(&deck(&master, (HIDES, &layout), &slides)), [&all[1..], &all[2..], &all[1..]]);
}

/// A placeholder of a template shows where that of a slide is, and nothing else: none of its
/// own text, nor a footer that the slide does not have. One that is hidden there, or in a
/// group, says so as well.
#[test]
fn a_placeholder_of_a_template_draws_nothing() {
    let ph = |object: &str, attrs: &str, kind: &str| object.replacen("<p:sp>", &format!(r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="N" {attrs}/><p:cNvSpPr/><p:nvPr><p:ph type="{kind}"/></p:nvPr></p:nvSpPr>"#), 1);
    let there = |x| sp((x, 100, 100, 50), "", "Click to edit");
    let on_layout = ph(&there(200), "", "title") + &ph(&there(300), r#"hidden="1""#, "dt") + &group((100, 100, 200, 200), "", &ph(&there(100), "", "sldNum")).replacen("<a:ext cx=\"1905000\" cy=\"1905000\"/>", "<a:ext cx=\"3810000\" cy=\"3810000\"/>", 1) + &ph(&there(500), "", "ftr");
    let own = ["title", "dt", "sldNum"].map(|kind| ph(r#"<p:sp><p:spPr/><p:txBody><a:bodyPr lIns="0"/><a:p><a:r><a:t>own</a:t></a:r></a:p></p:txBody></p:sp>"#, "", kind)).concat();
    let deck = deck(&ph(&there(600), "", "ftr"), ("", &on_layout), &[("", &own, "")]);
    assert_eq!(shown(&deck), [["own"; 3]]);
    let boxes: Vec<_> = deck.pages()[0].shapes().into_iter().map(|shape| (shape.x, shape.w)).collect();
    assert_eq!(boxes, [(200.0, 100.0), (300.0, 100.0), (100.0, 200.0)]);
}

/// A template has the colours that a slide on it maps its names to, on each slide its own.
#[test]
fn a_template_has_the_colours_of_the_slide() {
    let band = sp(AT, "", "").replace("</p:spPr>", r#"<a:solidFill><a:schemeClr val="bg1"/></a:solidFill></p:spPr>"#);
    let dark = format!("<p:clrMapOvr><a:overrideClrMapping {DARK}/></p:clrMapOvr>");
    assert_eq!(shown(&deck(&band, ("", ""), &[("", "", ""), ("", "", &dark), ("", "", "")])), [["#ffffff"], ["#000000"], ["#ffffff"]]);
}

/// A number of the slide in a text or a table of the template is that of the slide which shows
/// it (§21.1.2.2.4), and the rest is the same on each.
#[test]
fn a_template_shows_the_number_of_each_slide() {
    let field = r#"<a:fld id="{0}" type="slidenum"><a:t>#</a:t></a:fld>"#;
    let numbered = |object: String| object.replace("</a:p>", &format!("{field}</a:p>"));
    let master = numbered(sp(AT, "", "page ")) + &sp(AT, "110000", "") + &numbered(table((0, 100), "", "of ")) + &sp(AT, "", "end");
    let page = |n: &str| ["page ", n, "#110000", "of ", n, "end"].map(str::to_owned);
    assert_eq!(shown(&deck(&master, ("", ""), &[("", "", ""), ("", "", ""), ("", "", "")])), [page("1"), page("2"), page("3")]);
}

/// A picture of a template that cannot be drawn leaves its place empty. On a slide a
/// placeholder tells of it.
#[test]
fn a_picture_that_a_template_lacks_leaves_no_trace() {
    let cmds = &drawn(&deck(&pic(AT, ""), ("", &pic(AT, "")), &[("", &pic(AT, ""), "")]))[0];
    let mut leaves_missing = false;
    let has_placeholder = cmds.iter().filter_map(|cmd| match cmd {
        DrawCmd::LeaveMissingImages(on) => {
            leaves_missing = *on;
            None
        }
        DrawCmd::DrawImage { .. } => Some(!leaves_missing),
        _ => None,
    });
    assert_eq!(has_placeholder.collect::<Vec<_>>(), [false, false, true]);
}

#[test]
fn the_fonts_of_a_template_are_loaded() {
    let text = sp(AT, "", "x").replace(r#"sz="1200"/>"#, r#"sz="1200"><a:latin typeface="Georgia"/></a:rPr>"#);
    let loads = |deck: Parts| deck.load().font_families().iter().any(|face| face == "Georgia");
    assert!(loads(deck(&text, ("", ""), &[("", "", ""), ("", "", "")])));
    assert!(loads(deck("", ("", &text), &[("", "", "")])));
    assert!(!loads(deck(&text, ("", ""), &[(HIDES, "", "")])), "nothing shows it");
}

/// What a template draws belongs to no slide: a click goes to what the slide has there, and a
/// search does not find its words.
#[test]
fn a_template_is_only_looked_at() {
    let linked = sp(AT, "112233", "word").replace("<p:spPr>", r#"<p:nvSpPr><p:cNvPr id="2" name="S"><a:hlinkClick r:id="h"/></p:cNvPr></p:nvSpPr><p:spPr>"#);
    let viewer = viewer(&deck(&(linked + &pic((0, 100, 100, 50), "")), ("", ""), &[("", &sp((0, 200, 100, 50), "", "word"), "")]));
    let (pages, fonts) = (viewer.pml_pages.borrow(), calibri_font_cache());
    for y in [8.0, 120.0] {
        assert!(hit_test(&pages[0], 0, 5.0, y, None, &fonts).is_none() && hit_test_object(&pages[0], 5.0, y).is_none() && link_at(&pages[0], (5.0, y), &fonts).is_none());
    }
    *viewer.search_query.borrow_mut() = "word".to_string();
    assert_eq!(viewer.search_pml_slide(0, &pages[0], "word", SearchOpts::default()).len(), 1);
    let cmds = viewer.record_page(0, None).expect("a page");
    let marked = marks(&cmds).into_iter().filter(|mark| mark == crate::SEARCH_FILL_COLOR).count();
    assert_eq!(marked, 1, "that of the slide");
}

/// A window of a slide has only what is in it of the template, too.
#[test]
fn a_window_shows_its_part_of_a_template() {
    let deck = deck(&(sp(AT, "110000", "") + &sp((0, 400, 100, 50), "220000", "")), ("", ""), &[("", "", "")]).load();
    let (fonts, charts) = (calibri_font_cache(), RefCell::default());
    let pages = RefCell::new(deck.build_pages_for_test(&fonts));
    let painter = RecordingPainter::new();
    let window = crate::cull::Rect { x0: 0.0, y0: 300.0, x1: 960.0, y1: 720.0 };
    deck.render_page_clipped(0, &pages, &fonts, &charts, &painter, Some(&window), None, None, None).expect("a page");
    assert_eq!(marks(&painter.take())[1..], ["#220000"]);
}

/// The slides that share a template and its colours share how it is laid out, until the fonts
/// change.
#[test]
fn a_template_is_laid_out_once() {
    let deck = deck(&sp(AT, "110000", "x"), ("", ""), &[("", "", ""), ("", "", "")]).load();
    let (artwork, laid) = (Artwork::default(), Cell::new(0));
    let build = |_: &_| {
        laid.set(laid.get() + 1);
        None
    };
    let paint = || deck.slides.iter().for_each(|slide| drop(artwork.of(slide.artwork()[0], &slide.theme, &build)));
    paint();
    paint();
    assert_eq!(laid.get(), 1);
    artwork.clear();
    paint();
    assert_eq!(laid.get(), 2);
}
