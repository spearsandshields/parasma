//! How a deck is put together: which slides it has, what each is made from, and what is
//! left of it when something cannot be read or is far too much.

use std::cell::RefCell;

use super::{build_pptx, CHART_PART, CONTENT_TYPES, TINY_PNG};
use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::engine::fonts::FontCache;
use crate::engine::shape::ShapeFill;
use crate::pml::deck::{Deck, MAX_SLIDES};
use crate::pml::shape::{chart_key, slide_of_chart, SlidePage};
use crate::pml::tree::MAX_OBJECTS;
use crate::pml::PmlRenderer;

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const NAMES: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

/// The parts of a package, each with its relationships.
#[derive(Default)]
struct Parts(Vec<(String, String)>);

impl Parts {
    /// The part `path`, and where the relationships of it lead: the id, the kind, the target.
    fn part(mut self, path: &str, xml: &str, rels: &[(&str, &str, &str)]) -> Parts {
        let rel = |(id, kind, target): &(&str, &str, &str)| {
            let kind = if kind.contains(':') { kind.to_string() } else { format!("{REL}/{kind}") };
            format!(r#"<Relationship Id="{id}" Type="{kind}" Target="{target}"/>"#)
        };
        let rels: String = rels.iter().map(rel).collect();
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        self.0.push((format!("{folder}/_rels/{name}.rels").trim_start_matches('/').to_string(), format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>"#)));
        if !path.is_empty() {
            self.0.push((path.to_string(), xml.to_string()));
        }
        self
    }

    /// The presentation whose slides are the parts `slides`, listed as `list`.
    fn presentation(self, slides: &[&str], list: &[&str]) -> Parts {
        let targets: Vec<String> = slides.iter().map(|slide| format!("slides/{slide}.xml")).collect();
        let rels: Vec<_> = slides.iter().zip(&targets).map(|(slide, target)| (*slide, "slide", target.as_str())).collect();
        let list: String = list.iter().enumerate().map(|(i, id)| format!(r#"<p:sldId id="{}" r:id="{id}"/>"#, 256 + i)).collect();
        let xml = format!(r#"<p:presentation {NAMES}><p:sldIdLst>{list}</p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/></p:presentation>"#);
        self.part("", "", &[("rId1", "officeDocument", "ppt/presentation.xml")]).part("ppt/presentation.xml", &xml, &rels)
    }

    /// The master `n` and its theme, whose first accent is `accent`, with the attributes
    /// `map` of its `p:clrMap`, and the layout `n` of it, which has `layout` in it.
    fn master(self, n: usize, accent: &str, map: &str, layout: &str) -> Parts {
        let theme = super::THEME1.replace("4472C4", accent);
        let master = format!(r#"<p:sldMaster {NAMES}><p:cSld><p:spTree/></p:cSld><p:clrMap {map}/></p:sldMaster>"#);
        self.part(&format!("ppt/theme/theme{n}.xml"), &theme, &[])
            .part(&format!("ppt/slideMasters/slideMaster{n}.xml"), &master, &[("t", "theme", &format!("../theme/theme{n}.xml"))])
            .part(&format!("ppt/slideLayouts/slideLayout{n}.xml"), &format!("<p:sldLayout {NAMES}>{layout}</p:sldLayout>"), &[("m", "slideMaster", &format!("../slideMasters/slideMaster{n}.xml"))])
    }

    /// The slide `name` with `objects`, made from the layout `layout`.
    fn slide(self, name: &str, layout: usize, objects: &str) -> Parts {
        self.part(&format!("ppt/slides/{name}.xml"), &slide(objects, ""), &[("l", "slideLayout", &format!("../slideLayouts/slideLayout{layout}.xml"))])
    }

    fn bytes(&self) -> Vec<u8> {
        let parts: Vec<(&str, &str)> = self.0.iter().map(|(name, xml)| (name.as_str(), xml.as_str())).collect();
        build_pptx(&[&[("[Content_Types].xml", CONTENT_TYPES)], &*parts].concat())
    }

    fn load(&self) -> PmlRenderer {
        PmlRenderer::from_pptx(self.bytes()).expect("a deck")
    }

    fn pages(&self) -> Vec<SlidePage> {
        self.load().build_pages_for_test(&FontCache::new())
    }
}

const MAP: &str = r#"bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2""#;
const DARK: &str = r#"bg1="dk1" tx1="lt1" bg2="dk2" tx2="lt2" accent1="accent2" accent2="accent1""#;

fn slide(objects: &str, after: &str) -> String {
    format!(r#"<p:sld {NAMES}><p:cSld><p:spTree>{objects}</p:spTree></p:cSld>{after}</p:sld>"#)
}

fn scheme(name: &str) -> String {
    format!(r#"<a:solidFill><a:schemeClr val="{name}"/></a:solidFill>"#)
}

/// A shape with the shape properties `props` after its box and the text `text`.
fn shape(props: &str, text: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="S"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="914400"/></a:xfrm>{props}</p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>"#
    )
}

fn fills(page: &SlidePage) -> Vec<Option<&str>> {
    page.shapes.iter().map(|shape| shape.paint.solid_fill_hex()).collect()
}

/// The texts of each slide of the deck.
fn texts(pages: &[SlidePage]) -> Vec<String> {
    let text = |page: &SlidePage| page.shapes.iter().flat_map(|shape| &shape.paragraphs).flat_map(|p| &p.runs).map(|run| run.text.as_str()).collect();
    pages.iter().map(text).collect()
}

/// What each slide of the deck draws.
fn drawn(parts: &Parts) -> Vec<Vec<DrawCmd>> {
    let mut deck = parts.load();
    let (fonts, charts) = (FontCache::new(), RefCell::new(deck.take_charts().into_iter().collect()));
    let pages = RefCell::new(deck.build_pages_for_test(&fonts));
    let count = pages.borrow().len();
    let page = |i| {
        let painter = RecordingPainter::new();
        deck.render_page_clipped(i, &pages, &fonts, &charts, &painter, None, None, None, None).expect("a page");
        painter.take()
    };
    (0..count).map(page).collect()
}

/// Two slides with the same objects, on two masters with a theme and a mapping each.
fn two_masters(objects: &str) -> Parts {
    let parts = Parts::default().presentation(&["slide1", "slide2"], &["slide1", "slide2"]);
    parts.master(1, "112233", MAP, "").master(2, "445566", DARK, "").slide("slide1", 1, objects).slide("slide2", 2, objects)
}

// ─── What a slide is made from ──────────────────────────────────────────────

/// §13.3.8 to §13.3.10: a slide has the theme of its own master, and the same one each time.
#[test]
fn each_slide_has_the_theme_of_its_own_master() {
    let objects = [scheme("accent1"), scheme("accent2"), scheme("bg1")].map(|fill| shape(&fill, "x")).concat();
    let deck = two_masters(&objects);
    let pages = deck.pages();
    assert_eq!(fills(&pages[0]), [Some("#112233"), Some("#ed7d31"), Some("#ffffff")]);
    assert_eq!(fills(&pages[1]), [Some("#ed7d31"), Some("#445566"), Some("#000000")]);
    let first = drawn(&deck);
    assert!((0..20).all(|_| drawn(&deck) == first), "a deck looks the same each time");
}

/// §19.3.1.7: a slide or a layout maps the names of colours anew.
#[test]
fn a_slide_and_a_layout_have_colour_maps_of_their_own() {
    let anew = |map: &str| format!("<p:clrMapOvr><a:overrideClrMapping {map}/></p:clrMapOvr>");
    let of_the_master = "<p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>";
    let with = |on_layout: &str, on_slide: &str| {
        let deck = Parts::default().presentation(&["slide1"], &["slide1"]).master(1, "112233", MAP, on_layout);
        let xml = slide(&shape(&scheme("bg1"), "x"), on_slide).replace("<p:spTree>", &format!("<p:bg><p:bgPr>{}</p:bgPr></p:bg><p:spTree>", scheme("tx1")));
        let page = deck.part("ppt/slides/slide1.xml", &xml, &[("l", "slideLayout", "../slideLayouts/slideLayout1.xml")]).pages().remove(0);
        (page.bg.clone(), page.shapes[0].paint.solid_fill_hex().map(str::to_owned))
    };
    let dark = (Some(ShapeFill::Solid("#ffffff".to_string())), Some("#000000".to_string()));
    let light = (Some(ShapeFill::Solid("#000000".to_string())), Some("#ffffff".to_string()));
    assert_eq!(with("", of_the_master), light);
    assert_eq!(with("", &anew(DARK)), dark);
    assert_eq!(with(&anew(DARK), ""), dark);
    assert_eq!(with(&anew(DARK), of_the_master), dark);
    assert_eq!(with(&anew(DARK), &anew(MAP)), light);
}

/// A slide without a layout, one whose layout is missing or has no master, and one whose
/// layout is broken all show their objects.
#[test]
fn a_slide_shows_its_objects_whatever_it_is_made_from() {
    let own = shape(r#"<a:solidFill><a:srgbClr val="00FF00"/></a:solidFill>"#, "own");
    let deck = Parts::default()
        .presentation(&["none", "lost", "alone", "broken"], &["none", "lost", "alone", "broken"])
        .master(4, "112233", MAP, "<p:cSld>")
        .part("ppt/slideLayouts/slideLayout3.xml", &format!("<p:sldLayout {NAMES}/>"), &[])
        .part("ppt/slides/none.xml", &slide(&own, ""), &[])
        .slide("lost", 9, &own)
        .slide("alone", 3, &own)
        .slide("broken", 4, &(own.clone() + &shape(&scheme("accent1"), "")));
    let pages = deck.pages();
    assert!(pages.iter().all(|page| fills(page)[0] == Some("#00ff00")));
    assert_eq!(fills(&pages[3])[1], Some("#112233"), "a broken layout still leads to its master");
}

/// A chart takes the colours of the slide that it is on.
#[test]
fn a_chart_has_the_theme_of_its_slide() {
    let chart = r#"<p:graphicFrame><p:xfrm><a:off x="0" y="0"/><a:ext cx="5486400" cy="3200400"/></p:xfrm><a:graphic><a:graphicData><c:chart xmlns:c="c" r:id="c"/></a:graphicData></a:graphic></p:graphicFrame>"#;
    let on = |n: usize| [("l", format!("../slideLayouts/slideLayout{n}.xml")), ("c", "../charts/chart1.xml".to_string())];
    let mut deck = two_masters("").part("ppt/charts/chart1.xml", CHART_PART, &[]);
    for n in [1, 2] {
        let [layout, part] = on(n);
        deck.0.retain(|(name, _)| !name.contains(&format!("slides/slide{n}.xml")) && !name.contains(&format!("slides/_rels/slide{n}.xml")));
        deck = deck.part(&format!("ppt/slides/slide{n}.xml"), &slide(chart, ""), &[("l", "slideLayout", &layout.1), ("c", "chart", &part.1)]);
    }
    let slides = drawn(&deck);
    let has = |slide: usize, color: &str| slides[slide].iter().any(|cmd| matches!(cmd, DrawCmd::SetFillStyle(css) if css.eq_ignore_ascii_case(color)));
    assert_eq!([has(0, "#112233"), has(0, "#ed7d31")], [true, false]);
    assert_eq!([has(1, "#445566"), has(1, "#ed7d31")], [false, true], "through the mapping of its master");
    assert_eq!((slide_of_chart(&chart_key(12, "rId3")), slide_of_chart("chart::rId3")), (Some(12), None));
}

// ─── Which slides there are ─────────────────────────────────────────────────

/// A deck of slides that say their names, listed as `list`.
fn listed(slides: &[&str], list: &[&str]) -> Parts {
    let deck = Parts::default().presentation(slides, list).master(1, "112233", MAP, "");
    slides.iter().fold(deck, |deck, name| deck.slide(name, 1, &shape("", name)))
}

/// §19.2.1.34, and what the standard leaves open.
#[test]
fn the_slides_are_those_of_the_list() {
    let slides = ["slide10", "slide2", "slide1"];
    let shown = |list: &[&str]| texts(&listed(&slides, list).pages());
    assert_eq!(shown(&["slide2", "slide10"]), ["slide2", "slide10"], "the order of the list");
    assert_eq!(shown(&["slide2", "none", "slide1"]), ["slide2", "slide1"], "an id without a slide");
    assert_eq!(shown(&["slide1", "slide2", "slide1"]), ["slide1", "slide2", "slide1"], "a slide twice");
    assert_eq!(shown(&[]), ["slide1", "slide2", "slide10"], "no list");
    assert_eq!(shown(&["none"]), ["slide1", "slide2", "slide10"], "a list without a slide");
}

/// A slide that cannot be read is blank, and those after it keep their numbers.
#[test]
fn a_slide_that_cannot_be_read_is_blank() {
    let mut deck = listed(&["slide1", "slide2", "slide3", "slide4"], &["slide1", "slide2", "slide3", "slide4"]);
    let two = deck.0.iter_mut().find(|(name, _)| name == "ppt/slides/slide2.xml").expect("a slide");
    two.1 = two.1.replace("</p:spTree>", "");
    deck.0.retain(|(name, _)| name != "ppt/slides/slide3.xml");
    assert_eq!(texts(&deck.pages()), ["slide1", "", "", "slide4"]);
    assert_eq!(Deck::read(&deck.bytes()).expect("a deck").unread, [1, 2]);
}

/// An object that does not parse is left out alone.
#[test]
fn an_object_that_cannot_be_read_is_left_out() {
    let objects = [
        shape("", "before"),
        shape(r#"<a:prstGeom prst="nothing like this"/>"#, "within"),
        r#"<p:sp><p:spPr><a:xfrm><a:off x="much" y="0"/></a:xfrm></p:spPr></p:sp><p:pic/><p:cxnSp/><p:graphicFrame/><p:grpSp/><p:none/>"#.to_string(),
        shape("", "after"),
    ];
    let deck = Parts::default().presentation(&["slide1"], &["slide1"]).master(1, "112233", MAP, "").slide("slide1", 1, &objects.concat());
    let text = texts(&deck.pages()).remove(0);
    assert!(text.starts_with("before") && text.ends_with("after"), "{text}");
}

#[test]
fn what_is_no_deck_is_none() {
    assert!(Deck::read(&[1, 2, 3, 4, 5]).is_none());
    assert!(Deck::read(&build_pptx(&[("[Content_Types].xml", CONTENT_TYPES)])).is_none());
}

/// A deck of the Strict class (§2.1) opens as the Transitional one does.
#[test]
fn a_strict_deck_opens() {
    let deck = two_masters(&shape(&scheme("accent1"), "x"));
    let strict = Parts(
        deck.0
            .iter()
            .map(|(name, xml)| {
                let xml = xml
                    .replace("http://schemas.openxmlformats.org/drawingml/2006/", "http://purl.oclc.org/ooxml/drawingml/")
                    .replace("http://schemas.openxmlformats.org/presentationml/2006/", "http://purl.oclc.org/ooxml/presentationml/")
                    .replace("http://schemas.openxmlformats.org/officeDocument/2006/", "http://purl.oclc.org/ooxml/officeDocument/");
                (name.clone(), xml)
            })
            .collect(),
    );
    assert!(strict.0.iter().any(|(_, xml)| xml.contains("purl.oclc.org")));
    assert_eq!(drawn(&strict), drawn(&deck));
}

// ─── Fills and fonts ────────────────────────────────────────────────────────

/// A picture in a shape and in a background is the one of the slide, and fills all of it.
#[test]
fn a_picture_fills_a_shape_and_a_background() {
    let fill = r#"<a:blipFill><a:blip r:embed="i"/><a:stretch><a:fillRect/></a:stretch></a:blipFill>"#;
    let xml = slide(&shape(&format!(r#"<a:prstGeom prst="rect"/>{fill}"#), ""), "").replace("<p:spTree>", &format!("<p:bg><p:bgPr>{fill}</p:bgPr></p:bg><p:spTree>"));
    let deck = Parts::default()
        .presentation(&["slide1"], &["slide1"])
        .part("ppt/slides/slide1.xml", &xml, &[("i", "image", "../media/image1.png")])
        .part("ppt/media/image1.png", "", &[]);
    let boxes: Vec<_> = drawn(&deck)[0]
        .iter()
        .filter_map(|cmd| match cmd {
            DrawCmd::DrawImage { key, dx, dy, dw, dh } => Some((key.clone(), *dx, *dy, *dw, *dh)),
            _ => None,
        })
        .collect();
    let key = "pml::0::i".to_string();
    assert_eq!(boxes, [(key.clone(), 0.0, 0.0, 960.0, 720.0), (key, 0.0, 0.0, 96.0, 96.0)]);
}

/// §20.1.8.35: the members of a group share its fill, which spans the group.
#[test]
fn a_group_fills_its_members() {
    let member = |x: i64, fill: &str| shape(fill, "").replace(r#"<a:off x="0""#, &format!(r#"<a:off x="{x}""#));
    let objects = format!(
        r#"<p:grpSp><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1828800" cy="914400"/><a:chOff x="0" y="0"/><a:chExt cx="1828800" cy="914400"/></a:xfrm>{}</p:grpSpPr>{}{}</p:grpSp>"#,
        scheme("accent1"),
        member(0, "<a:grpFill/>"),
        member(914_400, "")
    );
    let deck = Parts::default().presentation(&["slide1"], &["slide1"]).master(1, "112233", MAP, "").slide("slide1", 1, &objects);
    assert_eq!(fills(&deck.pages()[0]), [Some("#112233")], "a member without a fill draws nothing");
}

/// The fonts of the words in tables are asked for, too.
#[test]
fn the_fonts_of_a_table_are_loaded() {
    let table = r#"<p:graphicFrame><p:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="914400"/></p:xfrm><a:graphic><a:graphicData><a:tbl><a:tblPr/><a:tblGrid><a:gridCol w="914400"/></a:tblGrid><a:tr h="914400"><a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:rPr><a:latin typeface="Georgia"/></a:rPr><a:t>x</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#;
    let deck = Parts::default().presentation(&["slide1"], &["slide1"]).master(1, "112233", MAP, "").slide("slide1", 1, table);
    assert_eq!(deck.load().font_families(), ["Georgia"]);
}

// ─── Diagrams ───────────────────────────────────────────────────────────────

/// A deck whose slides have `frames` times the diagram whose drawing has `shapes`.
fn diagram(slides: &[&str], frames: usize, shapes: &str) -> Parts {
    let frame = r#"<p:graphicFrame><p:xfrm><a:off x="914400" y="0"/><a:ext cx="914400" cy="914400"/></p:xfrm><a:graphic><a:graphicData><dgm:relIds xmlns:dgm="d" r:dm="data"/></a:graphicData></a:graphic></p:graphicFrame>"#;
    let drawing = format!(r#"<dsp:drawing xmlns:dsp="s" {NAMES}><dsp:spTree>{}</dsp:spTree></dsp:drawing>"#, shapes.replace("p:", "dsp:"));
    let deck = Parts::default()
        .presentation(slides, slides)
        .part("ppt/diagrams/data1.xml", r#"<dgm:dataModel xmlns:dgm="d" xmlns:dsp="s"><dsp:dataModelExt relId="drawing"/></dgm:dataModel>"#, &[])
        .part("ppt/diagrams/drawing1.xml", &drawing, &[("i", "image", "../media/image2.png"), ("h", "hyperlink", "https://a.test/"), ("s", "slide", "../slides/slide1.xml")])
        .part("ppt/media/image2.png", "", &[]);
    let rels = [("data", "diagramData", "../diagrams/data1.xml"), ("drawing", "http://schemas.microsoft.com/office/2007/relationships/diagramDrawing", "../diagrams/drawing1.xml"), ("i", "image", "../media/none.png")];
    slides.iter().fold(deck, |deck, name| deck.part(&format!("ppt/slides/{name}.xml"), &slide(&frame.repeat(frames), ""), &rels))
}

/// The ids in the drawing of a diagram are those of the relationships of the drawing.
#[test]
fn the_pictures_and_links_of_a_diagram_are_its_own() {
    let filled = shape(r#"<a:blipFill><a:blip r:embed="i"/></a:blipFill>"#, "");
    let linked = |id: &str| shape(&scheme("accent1"), "x").replace(r#"name="S"/>"#, &format!(r#"name="S"><a:hlinkClick r:id="{id}"/></p:cNvPr>"#));
    let deck = diagram(&["slide1"], 1, &(filled + &linked("h") + &linked("s")));
    let mut loaded = deck.load();
    let images: Vec<String> = loaded.take_images().into_iter().map(|(key, _)| key).collect();
    assert_eq!(images, ["pml::ppt/diagrams/drawing1.xml::i"]);
    let page = loaded.build_pages_for_test(&FontCache::new()).remove(0);
    assert!(matches!(&page.shapes[0].paint.fill, Some(ShapeFill::Picture(_))));
    assert_eq!(page.shapes[0].x, 96.0, "in the frame of the diagram");
    let links: Vec<_> = page.shapes.iter().map(|shape| shape.link.as_deref()).collect();
    assert_eq!(links, [None, Some("url:https://a.test/"), Some("anchor:slide:1")]);
}

// ─── Far too much ───────────────────────────────────────────────────────────

#[test]
fn a_deck_has_so_many_slides_at_most() {
    let deck = listed(&["slide1"], &vec!["slide1"; MAX_SLIDES + 1]);
    assert_eq!(deck.load().slide_count(), MAX_SLIDES);
}

/// A slide that is listed very many times is blank past a number of bytes, and so is the
/// drawing of a diagram that many frames show.
#[test]
fn a_part_is_not_read_again_and_again() {
    let megabyte = " ".repeat(1 << 20);
    let mut deck = listed(&["slide1", "slide2"], &[&["slide1"; 12][..], &["slide2"]].concat());
    deck.0.iter_mut().find(|(name, _)| name == "ppt/slides/slide1.xml").expect("a slide").1 += &megabyte;
    let read = Deck::read(&deck.bytes()).expect("a deck");
    assert_eq!(read.unread, [8, 9, 10, 11], "once, and seven times again");
    assert_eq!(texts(&deck.pages())[12], "slide2", "one that is new is read");

    let deck = diagram(&["slide1"], 12, &(shape("", "x") + &megabyte));
    assert_eq!(deck.pages()[0].shapes.len(), 8);
}

/// The objects past the most that a deck has are left out, on any slide.
#[test]
fn a_deck_has_so_many_objects_at_most() {
    let shown = |others: usize| {
        let deck = Parts::default().presentation(&["slide1", "slide2"], &["slide1", "slide2"]).master(1, "112233", MAP, "");
        texts(&deck.slide("slide1", 1, &"<p:grpSp/>".repeat(others)).slide("slide2", 1, &shape("", "last")).pages()).remove(1)
    };
    assert_eq!([MAX_OBJECTS - 1, MAX_OBJECTS].map(shown), ["last", ""]);
}

/// The file of a picture that many slides show is held once.
#[test]
fn a_picture_that_many_slides_name_is_held_once() {
    let picture = r#"<p:pic><p:blipFill><a:blip r:embed="i"/></p:blipFill><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="914400"/></a:xfrm></p:spPr></p:pic>"#;
    let slides = ["slide1", "slide2"];
    let deck = Parts::default().presentation(&slides, &slides).part("ppt/media/image1.png", &TINY_PNG.escape_ascii().to_string(), &[]);
    let deck = slides.iter().fold(deck, |deck, name| deck.part(&format!("ppt/slides/{name}.xml"), &slide(&picture.repeat(2), ""), &[("i", "image", "../media/image1.png")]));
    let images = deck.load().take_images();
    assert_eq!(images.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(), ["pml::0::i", "pml::1::i"]);
    assert!(std::rc::Rc::ptr_eq(&images[0].1.data, &images[1].1.data));
}
